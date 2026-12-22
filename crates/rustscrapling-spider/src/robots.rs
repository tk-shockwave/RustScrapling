//! `robots.txt` rules and rates.

use super::*;

#[derive(Clone, Debug)]
pub(super) struct RobotsRule {
    pub(super) pattern: String,
    pub(super) allow: bool,
}

#[derive(Default, Clone, Debug)]
pub(super) struct RobotsPolicy {
    pub(super) rules: Vec<RobotsRule>,
    pub(super) minimum_delay: Duration,
}

#[derive(Default)]
struct RobotsGroup {
    agents: Vec<String>,
    policy: RobotsPolicy,
}

/// Reject unbounded/non-finite robots pacing values rather than allowing
/// untrusted policy data to panic Duration conversion or stall a crawl.
pub(super) fn robots_seconds(value: &str) -> Option<Duration> {
    let seconds = value.trim().parse::<f64>().ok()?;
    (seconds.is_finite() && (0.0..=86_400.0).contains(&seconds))
        .then(|| Duration::from_secs_f64(seconds))
}

pub(super) fn robots_request_rate(value: &str) -> Option<Duration> {
    let (requests, seconds) = value.trim().split_once('/')?;
    let requests = requests.trim().parse::<u32>().ok()?;
    let period = robots_seconds(seconds)?;
    if requests == 0 {
        return None;
    }
    // Round up: rounding down would violate the server's stated rate.
    let nanos = period.as_nanos().div_ceil(u128::from(requests));
    Some(Duration::from_nanos(nanos.min(u64::MAX as u128) as u64))
}

/// Implements the common RFC 9309 path-prefix and `*`/`$` matching syntax.
/// Specific RustScrapling groups win over the generic `*` group.
pub(super) fn parse_robots_policy(source: &str) -> RobotsPolicy {
    let mut groups = Vec::<RobotsGroup>::new();
    let mut current = RobotsGroup::default();
    let mut agents = Vec::<String>::new();
    let mut group_has_directives = false;
    for raw in source.lines() {
        let line = raw.split('#').next().unwrap_or_default().trim();
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let key = name.trim().to_ascii_lowercase();
        let value = value.trim();
        if key == "user-agent" {
            if group_has_directives {
                current.agents = std::mem::take(&mut agents);
                groups.push(std::mem::take(&mut current));
                group_has_directives = false;
            }
            agents.push(value.to_ascii_lowercase());
        } else if !agents.is_empty() {
            match key.as_str() {
                "allow" | "disallow" => {
                    if !value.is_empty() {
                        current.policy.rules.push(RobotsRule {
                            pattern: value.to_owned(),
                            allow: key == "allow",
                        });
                    }
                }
                "crawl-delay" => {
                    if let Some(delay) = robots_seconds(value) {
                        current.policy.minimum_delay = current.policy.minimum_delay.max(delay);
                    }
                }
                "request-rate" => {
                    if let Some(delay) = robots_request_rate(value) {
                        current.policy.minimum_delay = current.policy.minimum_delay.max(delay);
                    }
                }
                _ => {}
            }
            // Unknown directives still terminate the current user-agent
            // header group before another User-agent declaration.
            group_has_directives = true;
        }
    }
    if !agents.is_empty() {
        current.agents = agents;
        groups.push(current);
    }
    let specific = groups
        .iter()
        .any(|group| group.agents.iter().any(|agent| agent == "rustscrapling"));
    let mut selected = RobotsPolicy::default();
    for group in groups {
        let matches = group.agents.iter().any(|agent| {
            if specific {
                agent == "rustscrapling"
            } else {
                agent == "*"
            }
        });
        if matches {
            selected.rules.extend(group.policy.rules);
            selected.minimum_delay = selected.minimum_delay.max(group.policy.minimum_delay);
        }
    }
    selected
}

#[cfg(test)]
pub(super) fn parse_robots(source: &str) -> Vec<RobotsRule> {
    parse_robots_policy(source).rules
}

pub(super) fn robots_rule_matches(pattern: &str, path: &str) -> bool {
    let anchored = pattern.ends_with('$');
    let pat = pattern.strip_suffix('$').unwrap_or(pattern).as_bytes();
    let text = path.as_bytes();

    let mut pi = 0;
    let mut ti = 0;
    let mut star_pi: Option<usize> = None;
    let mut star_ti = 0;

    while pi < pat.len() || (anchored && ti < text.len()) {
        if pi < pat.len() && pat[pi] == b'*' {
            while pi < pat.len() && pat[pi] == b'*' {
                pi += 1;
            }
            if pi == pat.len() {
                return true;
            }
            star_pi = Some(pi);
            star_ti = ti;
        } else if pi < pat.len() && ti < text.len() && pat[pi] == text[ti] {
            pi += 1;
            ti += 1;
        } else if let Some(sp) = star_pi {
            if star_ti < text.len() {
                star_ti += 1;
                ti = star_ti;
                pi = sp;
            } else {
                return false;
            }
        } else {
            return false;
        }
    }
    true
}

pub(super) fn robots_permitted(rules: &[RobotsRule], path: &str) -> bool {
    let matched = rules
        .iter()
        .filter(|r| robots_rule_matches(&r.pattern, path))
        .max_by_key(|r| (r.pattern.len(), r.allow));
    matched.is_none_or(|rule| rule.allow)
}

/// The robots.txt URL of `url`'s origin, without query or fragment.
pub(super) fn robots_url(url: &Url) -> Url {
    let mut robots = url.clone();
    robots.set_path("/robots.txt");
    robots.set_query(None);
    robots.set_fragment(None);
    robots
}

/// Fetch and parse one host's robots.txt.
///
/// If robot policy cannot be established while obedience is explicitly
/// requested, the answer is `None`, which fails closed instead of ignoring it.
pub(super) async fn robots_policy(
    robots: &str,
    fetcher: &Arc<dyn Fetcher>,
) -> Option<RobotsPolicy> {
    match fetcher.fetch(robots).await {
        Ok(page) if page.status == 404 => Some(RobotsPolicy::default()),
        Ok(page) if (200..300).contains(&page.status) => Some(parse_robots_policy(&page.body)),
        _ => None,
    }
}

/// Whether the cached robots policy of `url`'s origin permits the request.
///
/// RFC 9309 matches the request target, including any query component.
/// Checking only `url.path()` can accidentally bypass a query-specific rule.
fn robots_permitted_by(cache: &HashMap<String, Option<RobotsPolicy>>, url: &Url) -> bool {
    let mut path = url.path().to_owned();
    if let Some(query) = url.query() {
        path.push('?');
        path.push_str(query);
    }
    cache
        .get(&url.origin().ascii_serialization())
        .and_then(Option::as_ref)
        .is_some_and(|policy| robots_permitted(&policy.rules, &path))
}

pub(super) async fn robots_allowed(
    url: &Url,
    fetcher: &Arc<dyn Fetcher>,
    cache: &mut HashMap<String, Option<RobotsPolicy>>,
) -> bool {
    let host_key = url.origin().ascii_serialization();
    if !cache.contains_key(&host_key) {
        let policy = robots_policy(robots_url(url).as_str(), fetcher).await;
        cache.insert(host_key.clone(), policy);
    }
    robots_permitted_by(cache, url)
}
