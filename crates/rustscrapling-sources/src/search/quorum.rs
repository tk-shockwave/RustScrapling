//! Racing several engines until enough of them have answered.

use super::*;

/// Default hedge delay before speculatively launching backup built-in search
/// engines when the primary engine has not yet met candidate quorum (#386).
pub const DEFAULT_SEARCH_HEDGE_DELAY: Duration = Duration::from_millis(100);

/// Default grace window after candidate quorum is reached to let fast sibling
/// providers finish contributing diverse results before cancelling stragglers (#386).
pub const DEFAULT_SEARCH_QUORUM_GRACE: Duration = Duration::from_millis(80);

/// Default per-provider deadline budget for built-in search engines (#386).
pub const DEFAULT_SEARCH_PROVIDER_TIMEOUT: Duration = Duration::from_secs(5);

/// Speculative parallel search policy with quorum early-completion and
/// per-provider deadline budgets (#386).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SearchQuorumPolicy {
    /// Minimum number of unique canonical candidate URLs required before
    /// triggering early quorum completion. Clamped to `1..=limit`.
    pub min_unique_hits: usize,
    /// Grace window after quorum is reached to let other fast in-flight
    /// providers finish before cancelling slow/stalling stragglers.
    pub quorum_grace: Duration,
    /// Hard per-provider deadline budget. When quorum is unmet, slower healthy
    /// providers are still awaited up to this full budget so success rate never
    /// drops on empty/failing fast providers.
    pub provider_timeout: Duration,
    /// Delay before speculatively launching secondary providers if the primary
    /// has not yet completed with quorum. If the primary fails or returns fewer
    /// unique hits than `min_unique_hits`, secondary providers launch immediately.
    pub hedge_delay: Duration,
}

impl SearchQuorumPolicy {
    pub fn for_limit(limit: usize, overall_timeout: Duration) -> Self {
        let min_unique_hits = limit.clamp(1, 8);
        let provider_timeout = if overall_timeout.is_zero() {
            DEFAULT_SEARCH_PROVIDER_TIMEOUT
        } else {
            overall_timeout
                .min(DEFAULT_SEARCH_PROVIDER_TIMEOUT)
                .max(Duration::from_secs(1))
        };
        Self {
            min_unique_hits,
            quorum_grace: DEFAULT_SEARCH_QUORUM_GRACE,
            provider_timeout,
            hedge_delay: DEFAULT_SEARCH_HEDGE_DELAY,
        }
    }
}

pub(super) struct SingleEngineOutcome {
    pub(super) engine: BuiltinSearchEngine,
    pub(super) hits: Vec<SearchHit>,
    pub(super) attempt: SearchAttempt,
}

pub(super) async fn query_single_builtin_engine(
    http: HttpClient,
    spec: BuiltinEngineSpec,
    query: String,
    accept_lang: String,
    limit: usize,
    provider_timeout: Duration,
) -> SingleEngineOutcome {
    let attempt_started = Instant::now();
    let engine_name = spec.engine.as_str().to_string();
    let search_url = match build_swarm_leg_url(
        spec.engine,
        &spec.endpoint,
        &query,
        Some(accept_lang.as_str()),
        limit.max(1),
    ) {
        Ok(u) => u,
        Err(e) => {
            return SingleEngineOutcome {
                engine: spec.engine,
                hits: Vec::new(),
                attempt: SearchAttempt {
                    engine: engine_name,
                    outcome: SearchAttemptOutcome::ParseError,
                    status: None,
                    hits: 0,
                    reason: Some(e),
                    elapsed_ms: attempt_started.elapsed().as_millis() as u64,
                },
            };
        }
    };

    let accept_header = match spec.engine {
        BuiltinSearchEngine::Arxiv => "application/atom+xml, application/xml;q=0.9, */*;q=0.8",
        BuiltinSearchEngine::OpenAlex
        | BuiltinSearchEngine::CrossRef
        | BuiltinSearchEngine::Wikipedia
        | BuiltinSearchEngine::HackerNews => "application/json, */*;q=0.8",
        BuiltinSearchEngine::Ddg | BuiltinSearchEngine::Mojeek | BuiltinSearchEngine::Bing => {
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8"
        }
    };

    let req = HttpRequest::get(search_url)
        .header("Accept", accept_header)
        .header("Accept-Language", &accept_lang);

    let resp = match tokio::time::timeout(provider_timeout, http.request(req)).await {
        Ok(Ok(r)) => r,
        Ok(Err(e)) => {
            return SingleEngineOutcome {
                engine: spec.engine,
                hits: Vec::new(),
                attempt: SearchAttempt {
                    engine: engine_name,
                    outcome: SearchAttemptOutcome::NetworkError,
                    status: None,
                    hits: 0,
                    reason: Some(e.to_string()),
                    elapsed_ms: attempt_started.elapsed().as_millis() as u64,
                },
            };
        }
        Err(_) => {
            return SingleEngineOutcome {
                engine: spec.engine,
                hits: Vec::new(),
                attempt: SearchAttempt {
                    engine: engine_name,
                    outcome: SearchAttemptOutcome::Timeout,
                    status: None,
                    hits: 0,
                    reason: Some(format!(
                        "provider timed out after {}ms",
                        provider_timeout.as_millis()
                    )),
                    elapsed_ms: attempt_started.elapsed().as_millis() as u64,
                },
            };
        }
    };

    if resp.status == 403 || resp.status == 429 {
        return SingleEngineOutcome {
            engine: spec.engine,
            hits: Vec::new(),
            attempt: SearchAttempt {
                engine: engine_name,
                outcome: SearchAttemptOutcome::Blocked,
                status: Some(resp.status),
                hits: 0,
                reason: Some(format!("HTTP {} (blocked or rate-limited)", resp.status)),
                elapsed_ms: attempt_started.elapsed().as_millis() as u64,
            },
        };
    }

    if !(200..300).contains(&resp.status) {
        return SingleEngineOutcome {
            engine: spec.engine,
            hits: Vec::new(),
            attempt: SearchAttempt {
                engine: engine_name,
                outcome: SearchAttemptOutcome::HttpStatus,
                status: Some(resp.status),
                hits: 0,
                reason: Some(format!("HTTP {}", resp.status)),
                elapsed_ms: attempt_started.elapsed().as_millis() as u64,
            },
        };
    }

    let html = match ContentInput::from(&resp).decode_source() {
        Ok(s) => s,
        Err(e) => {
            return SingleEngineOutcome {
                engine: spec.engine,
                hits: Vec::new(),
                attempt: SearchAttempt {
                    engine: engine_name,
                    outcome: SearchAttemptOutcome::DecodeError,
                    status: Some(resp.status),
                    hits: 0,
                    reason: Some(e.message),
                    elapsed_ms: attempt_started.elapsed().as_millis() as u64,
                },
            };
        }
    };

    let hits = match parse_builtin_search_response(spec.engine, &html, limit.max(1)) {
        Ok(h) => h,
        Err(e) => {
            return SingleEngineOutcome {
                engine: spec.engine,
                hits: Vec::new(),
                attempt: SearchAttempt {
                    engine: engine_name,
                    outcome: SearchAttemptOutcome::ParseError,
                    status: Some(resp.status),
                    hits: 0,
                    reason: Some(e),
                    elapsed_ms: attempt_started.elapsed().as_millis() as u64,
                },
            };
        }
    };

    if !hits.is_empty() {
        return SingleEngineOutcome {
            engine: spec.engine,
            attempt: SearchAttempt {
                engine: engine_name,
                outcome: SearchAttemptOutcome::Ok,
                status: Some(resp.status),
                hits: hits.len(),
                reason: None,
                elapsed_ms: attempt_started.elapsed().as_millis() as u64,
            },
            hits,
        };
    }

    let (outcome, reason) = if let Some(block_reason) = detect_block_reason(resp.status, &html) {
        (SearchAttemptOutcome::Blocked, block_reason)
    } else {
        (
            SearchAttemptOutcome::EmptyResults,
            "no search results extracted".to_string(),
        )
    };
    SingleEngineOutcome {
        engine: spec.engine,
        hits: Vec::new(),
        attempt: SearchAttempt {
            engine: engine_name,
            outcome,
            status: Some(resp.status),
            hits: 0,
            reason: Some(reason),
            elapsed_ms: attempt_started.elapsed().as_millis() as u64,
        },
    }
}

enum BuiltinQuorumEvent {
    Joined(Option<Result<(usize, SingleEngineOutcome), tokio::task::JoinError>>),
    HedgeTimerFired,
    QuorumGraceExpired,
}

/// Query built-in keyless HTML search engines using speculative hedged parallel
/// fanout with quorum early-completion and per-provider deadline budgets (#386).
///
/// - Launches the primary engine immediately and speculatively fans out
///   secondary engines after `policy.hedge_delay` (or immediately if the
///   primary fails or returns fewer unique hits than `policy.min_unique_hits`).
/// - Once at least `quorum_target` unique canonical URLs are collected, waits
///   up to `policy.quorum_grace` for fast sibling providers to contribute, then
///   cancels slow/stalled stragglers so a single hanging provider cannot block
///   the search stage.
/// - Never gives up early with empty or sub-quorum results: if fast providers
///   fail or return empty, slower healthy providers are awaited up to their
///   full `policy.provider_timeout`.
pub async fn search_builtin_engines_with_policy(
    http: &HttpClient,
    specs: &[BuiltinEngineSpec],
    query: &str,
    language: Option<&str>,
    limit: usize,
    policy: SearchQuorumPolicy,
) -> Result<BuiltinSearchResult, BuiltinSearchError> {
    if specs.is_empty() {
        return Err(BuiltinSearchError {
            attempts: Vec::new(),
        });
    }

    let effective_limit = limit.max(1);
    let quorum_target = policy.min_unique_hits.clamp(1, effective_limit);
    let accept_lang = language
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("en-US,en;q=0.9")
        .to_string();

    let mut join_set: JoinSet<(usize, SingleEngineOutcome)> = JoinSet::new();
    let mut in_flight: HashMap<usize, (String, Instant)> = HashMap::with_capacity(specs.len());
    let mut completed: Vec<(usize, SingleEngineOutcome, Vec<String>)> =
        Vec::with_capacity(specs.len());
    let mut unique_urls: HashSet<String> = HashSet::with_capacity(effective_limit);

    let spawn_spec = |idx: usize,
                      join_set: &mut JoinSet<(usize, SingleEngineOutcome)>,
                      in_flight: &mut HashMap<usize, (String, Instant)>| {
        let spec = specs[idx].clone();
        let client = http.clone();
        let q = query.to_string();
        let lang = accept_lang.clone();
        let timeout = policy.provider_timeout;
        in_flight.insert(idx, (spec.engine.as_str().to_string(), Instant::now()));
        join_set.spawn(async move {
            (
                idx,
                query_single_builtin_engine(client, spec, q, lang, effective_limit, timeout).await,
            )
        });
    };

    // Launch primary engine immediately.
    spawn_spec(0, &mut join_set, &mut in_flight);
    let mut secondaries_spawned = specs.len() <= 1;
    if !secondaries_spawned && policy.hedge_delay.is_zero() {
        for idx in 1..specs.len() {
            spawn_spec(idx, &mut join_set, &mut in_flight);
        }
        secondaries_spawned = true;
    }

    let hedge_deadline =
        (!secondaries_spawned).then(|| tokio::time::Instant::now() + policy.hedge_delay);
    let mut quorum_deadline: Option<tokio::time::Instant> = None;

    while !join_set.is_empty() {
        let active_hedge = if secondaries_spawned {
            None
        } else {
            hedge_deadline
        };
        let event = match (quorum_deadline, active_hedge) {
            (Some(q_dl), _) => tokio::select! {
                joined = join_set.join_next() => BuiltinQuorumEvent::Joined(joined),
                _ = tokio::time::sleep_until(q_dl) => BuiltinQuorumEvent::QuorumGraceExpired,
            },
            (None, Some(h_dl)) => tokio::select! {
                joined = join_set.join_next() => BuiltinQuorumEvent::Joined(joined),
                _ = tokio::time::sleep_until(h_dl) => BuiltinQuorumEvent::HedgeTimerFired,
            },
            (None, None) => BuiltinQuorumEvent::Joined(join_set.join_next().await),
        };

        match event {
            BuiltinQuorumEvent::HedgeTimerFired => {
                if !secondaries_spawned {
                    for idx in 1..specs.len() {
                        spawn_spec(idx, &mut join_set, &mut in_flight);
                    }
                    secondaries_spawned = true;
                }
            }
            BuiltinQuorumEvent::QuorumGraceExpired => {
                join_set.abort_all();
                for (rem_idx, (engine_name, started)) in in_flight.drain() {
                    completed.push((
                        rem_idx,
                        SingleEngineOutcome {
                            engine: specs[rem_idx].engine,
                            hits: Vec::new(),
                            attempt: SearchAttempt {
                                engine: engine_name,
                                outcome: SearchAttemptOutcome::CancelledQuorum,
                                status: None,
                                hits: 0,
                                reason: Some(
                                    "cancelled after candidate quorum reached".to_string(),
                                ),
                                elapsed_ms: started.elapsed().as_millis() as u64,
                            },
                        },
                        Vec::new(),
                    ));
                }
                break;
            }
            BuiltinQuorumEvent::Joined(Some(Ok((idx, outcome)))) => {
                in_flight.remove(&idx);
                let mut canons = Vec::with_capacity(outcome.hits.len());
                for hit in &outcome.hits {
                    let c = canonicalize_url(&hit.url);
                    unique_urls.insert(c.clone());
                    canons.push(c);
                }
                completed.push((idx, outcome, canons));

                if unique_urls.len() >= quorum_target {
                    if join_set.is_empty() {
                        break;
                    }
                    if quorum_deadline.is_none() {
                        if policy.quorum_grace.is_zero() {
                            join_set.abort_all();
                            for (rem_idx, (engine_name, started)) in in_flight.drain() {
                                completed.push((
                                    rem_idx,
                                    SingleEngineOutcome {
                                        engine: specs[rem_idx].engine,
                                        hits: Vec::new(),
                                        attempt: SearchAttempt {
                                            engine: engine_name,
                                            outcome: SearchAttemptOutcome::CancelledQuorum,
                                            status: None,
                                            hits: 0,
                                            reason: Some(
                                                "cancelled after candidate quorum reached"
                                                    .to_string(),
                                            ),
                                            elapsed_ms: started.elapsed().as_millis() as u64,
                                        },
                                    },
                                    Vec::new(),
                                ));
                            }
                            break;
                        }
                        quorum_deadline = Some(tokio::time::Instant::now() + policy.quorum_grace);
                    }
                } else if !secondaries_spawned {
                    // Primary finished without reaching quorum: immediately launch
                    // backup engines without waiting for hedge_delay.
                    for next_idx in 1..specs.len() {
                        spawn_spec(next_idx, &mut join_set, &mut in_flight);
                    }
                    secondaries_spawned = true;
                }
            }
            BuiltinQuorumEvent::Joined(Some(Err(_))) => {}
            BuiltinQuorumEvent::Joined(None) => break,
        }
    }

    completed.sort_by_key(|(idx, _, _)| *idx);

    let mut attempts = Vec::with_capacity(completed.len());
    let mut winning_engine: Option<BuiltinSearchEngine> = None;
    let mut merged_hits: Vec<SearchHit> = Vec::with_capacity(effective_limit);
    let mut seen_merged: HashSet<String> = HashSet::with_capacity(effective_limit);

    for (_, outcome, canons) in completed {
        attempts.push(outcome.attempt);
        if !outcome.hits.is_empty() {
            if winning_engine.is_none() {
                winning_engine = Some(outcome.engine);
            }
            for (hit, canon) in outcome.hits.into_iter().zip(canons) {
                if merged_hits.len() >= effective_limit {
                    break;
                }
                if seen_merged.insert(canon) {
                    merged_hits.push(hit);
                }
            }
        }
    }

    if let Some(engine) = winning_engine {
        if !merged_hits.is_empty() {
            return Ok(BuiltinSearchResult {
                engine,
                hits: merged_hits,
                attempts,
            });
        }
    }

    Err(BuiltinSearchError { attempts })
}

/// Query built-in keyless HTML search engines with speculative hedged parallel
/// fanout and quorum early-completion, falling back on blocks, HTTP/network/parse
/// errors, timeouts, or empty results. Never returns empty results as success.
pub async fn search_builtin_engines(
    http: &HttpClient,
    specs: &[BuiltinEngineSpec],
    query: &str,
    language: Option<&str>,
    limit: usize,
) -> Result<BuiltinSearchResult, BuiltinSearchError> {
    let policy = SearchQuorumPolicy::for_limit(limit, DEFAULT_SEARCH_PROVIDER_TIMEOUT);
    search_builtin_engines_with_policy(http, specs, query, language, limit, policy).await
}

pub fn build_search_endpoint_url(
    endpoint: &str,
    query: &str,
    categories: Option<&str>,
    language: Option<&str>,
) -> Result<String, String> {
    let mut parsed =
        Url::parse(endpoint).map_err(|e| format!("invalid provider_url '{endpoint}': {e}"))?;
    {
        let mut pairs = parsed.query_pairs_mut();
        pairs.append_pair("q", query);
        if !endpoint.contains("format=") {
            pairs.append_pair("format", "json");
        }
        if let Some(cats) = categories {
            if !cats.is_empty() {
                pairs.append_pair("categories", cats);
            }
        }
        if let Some(lang) = language {
            if !lang.is_empty() {
                pairs.append_pair("language", lang);
            }
        }
    }
    Ok(parsed.into())
}
