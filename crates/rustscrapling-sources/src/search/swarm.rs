//! All engines at once, with a time limit for each.

use super::*;

/// Configuration for concurrent Multi-Engine Swarm fan-out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwarmPolicy {
    /// Strict per-leg HTTP timeout budget.
    pub per_leg_timeout: Duration,
    /// Minimum unique canonical URLs required before triggering early-return quorum.
    pub min_unique_hits: usize,
    /// Minimum unique primary/academic URLs desired before early-return quorum.
    pub min_primary_hits: usize,
    /// Grace window after quorum is reached to let fast sibling legs finish.
    pub quorum_grace: Duration,
    /// Hard overall wall-clock budget for the entire swarm stage.
    pub overall_timeout: Duration,
}

impl SwarmPolicy {
    pub fn for_limit(limit: usize, overall_timeout: Duration) -> Self {
        let per_leg_timeout = if overall_timeout.is_zero() {
            DEFAULT_SWARM_LEG_TIMEOUT
        } else {
            overall_timeout
                .min(DEFAULT_SWARM_LEG_TIMEOUT)
                .max(Duration::from_millis(800))
        };
        Self {
            per_leg_timeout,
            min_unique_hits: limit.clamp(2, 10),
            min_primary_hits: (limit / 2).clamp(2, 4),
            quorum_grace: DEFAULT_SWARM_QUORUM_GRACE,
            overall_timeout: overall_timeout
                .min(Duration::from_millis(3500))
                .max(per_leg_timeout),
        }
    }
}

/// Compute an adaptive per-leg timeout budget for a Swarm leg so one slow
/// engine/domain never starves sibling legs or consumes the entire stage budget.
pub fn adaptive_swarm_leg_timeout(
    engine: BuiltinSearchEngine,
    base_per_leg: Duration,
    overall_budget: Duration,
    total_legs: usize,
) -> Duration {
    if overall_budget.is_zero() {
        return base_per_leg;
    }
    if total_legs <= 1 {
        return base_per_leg.min(overall_budget);
    }
    // Weight structured APIs slightly tighter than XML/HTML legs so a stalling
    // JSON API fails fast and yields to sibling legs while keeping enough
    // headroom for arXiv XML and HTML engines.
    let share_pct: u32 = match engine {
        BuiltinSearchEngine::HackerNews
        | BuiltinSearchEngine::Wikipedia
        | BuiltinSearchEngine::OpenAlex
        | BuiltinSearchEngine::CrossRef => 65,
        BuiltinSearchEngine::Ddg | BuiltinSearchEngine::Mojeek | BuiltinSearchEngine::Bing => 70,
        BuiltinSearchEngine::Arxiv => 75,
    };
    let proportional = overall_budget.saturating_mul(share_pct) / 100;
    let floor = overall_budget.min(Duration::from_millis(600));
    base_per_leg
        .min(proportional.max(floor))
        .min(overall_budget)
}

/// Incremental update streamed as each swarm leg completes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmLegUpdate {
    pub engine: BuiltinSearchEngine,
    pub hits: Vec<SearchHit>,
    pub attempt: SearchAttempt,
}

/// Concurrent Multi-Engine Swarm fan-out across Web + Academic & Primary Knowledge
/// legs using `tokio::task::JoinSet`, strict per-leg timeout budgets, streaming
/// callbacks, and early-return quorum cancellation.
pub async fn search_swarm_engines_streaming<F>(
    http: &HttpClient,
    specs: &[BuiltinEngineSpec],
    query: &str,
    language: Option<&str>,
    limit: usize,
    policy: SwarmPolicy,
    mut on_leg_complete: F,
) -> Result<BuiltinSearchResult, BuiltinSearchError>
where
    F: FnMut(&SwarmLegUpdate),
{
    if specs.is_empty() {
        return Err(BuiltinSearchError {
            attempts: Vec::new(),
        });
    }

    let effective_limit = limit.max(1);
    let per_leg_limit = (effective_limit / 2).clamp(4, 12);
    let accept_lang = language
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("en-US,en;q=0.9")
        .to_string();

    let mut join_set: JoinSet<(usize, SingleEngineOutcome)> = JoinSet::new();
    let mut in_flight: HashMap<usize, (BuiltinSearchEngine, Instant)> =
        HashMap::with_capacity(specs.len());

    // Launch ALL swarm legs concurrently right away (no sequential hedge delay)
    // with adaptive per-leg timeout budgets so one slow engine never starves siblings.
    let total_legs = specs.len();
    for (idx, spec) in specs.iter().enumerate() {
        let spec_clone = spec.clone();
        let client = http.clone();
        let q = query.to_string();
        let lang = accept_lang.clone();
        let leg_timeout = adaptive_swarm_leg_timeout(
            spec.engine,
            policy.per_leg_timeout,
            policy.overall_timeout,
            total_legs,
        );
        in_flight.insert(idx, (spec.engine, Instant::now()));
        join_set.spawn(async move {
            (
                idx,
                query_single_builtin_engine(
                    client,
                    spec_clone,
                    q,
                    lang,
                    per_leg_limit,
                    leg_timeout,
                )
                .await,
            )
        });
    }

    let mut completed: Vec<(usize, SingleEngineOutcome, Vec<String>)> =
        Vec::with_capacity(specs.len());
    let mut unique_urls: HashSet<String> = HashSet::with_capacity(effective_limit * 2);
    let mut primary_urls: HashSet<String> = HashSet::with_capacity(effective_limit);

    let overall_deadline = tokio::time::Instant::now() + policy.overall_timeout;
    let mut quorum_deadline: Option<tokio::time::Instant> = None;

    let has_knowledge_legs = specs.iter().any(|s| s.engine.is_knowledge_leg());
    let primary_target = if has_knowledge_legs {
        policy.min_primary_hits
    } else {
        0
    };

    enum SwarmEvent {
        Joined(Option<Result<(usize, SingleEngineOutcome), tokio::task::JoinError>>),
        GraceExpired,
        OverallExpired,
    }

    while !join_set.is_empty() {
        let event = match quorum_deadline {
            Some(q_dl) => {
                let effective_dl = q_dl.min(overall_deadline);
                tokio::select! {
                    joined = join_set.join_next() => SwarmEvent::Joined(joined),
                    _ = tokio::time::sleep_until(effective_dl) => {
                        if effective_dl == q_dl {
                            SwarmEvent::GraceExpired
                        } else {
                            SwarmEvent::OverallExpired
                        }
                    }
                }
            }
            None => tokio::select! {
                joined = join_set.join_next() => SwarmEvent::Joined(joined),
                _ = tokio::time::sleep_until(overall_deadline) => SwarmEvent::OverallExpired,
            },
        };

        match event {
            SwarmEvent::GraceExpired | SwarmEvent::OverallExpired => {
                let is_quorum = matches!(event, SwarmEvent::GraceExpired);
                join_set.abort_all();
                for (rem_idx, (engine, started)) in in_flight.drain() {
                    let (outcome, reason) = if is_quorum {
                        (
                            SearchAttemptOutcome::CancelledQuorum,
                            "cancelled after swarm quorum reached".to_string(),
                        )
                    } else {
                        (
                            SearchAttemptOutcome::Timeout,
                            format!(
                                "swarm overall budget exceeded ({}ms)",
                                policy.overall_timeout.as_millis()
                            ),
                        )
                    };
                    completed.push((
                        rem_idx,
                        SingleEngineOutcome {
                            engine,
                            hits: Vec::new(),
                            attempt: SearchAttempt {
                                engine: engine.as_str().to_string(),
                                outcome,
                                status: None,
                                hits: 0,
                                reason: Some(reason),
                                elapsed_ms: started.elapsed().as_millis() as u64,
                            },
                        },
                        Vec::new(),
                    ));
                }
                break;
            }
            SwarmEvent::Joined(Some(Ok((idx, outcome)))) => {
                in_flight.remove(&idx);
                let update = SwarmLegUpdate {
                    engine: outcome.engine,
                    hits: outcome.hits.clone(),
                    attempt: outcome.attempt.clone(),
                };
                on_leg_complete(&update);

                let mut canons = Vec::with_capacity(outcome.hits.len());
                for hit in &outcome.hits {
                    let c = canonicalize_url(&hit.url);
                    if rustscrapling_extract::classify_primary_source_tier(
                        &hit.url,
                        Some(&hit.title),
                        None,
                    )
                    .is_primary()
                    {
                        primary_urls.insert(c.clone());
                    }
                    unique_urls.insert(c.clone());
                    canons.push(c);
                }
                completed.push((idx, outcome, canons));

                if unique_urls.len() >= policy.min_unique_hits
                    && primary_urls.len() >= primary_target
                {
                    if join_set.is_empty() {
                        break;
                    }
                    if quorum_deadline.is_none() {
                        if policy.quorum_grace.is_zero() {
                            join_set.abort_all();
                            for (rem_idx, (engine, started)) in in_flight.drain() {
                                completed.push((
                                    rem_idx,
                                    SingleEngineOutcome {
                                        engine,
                                        hits: Vec::new(),
                                        attempt: SearchAttempt {
                                            engine: engine.as_str().to_string(),
                                            outcome: SearchAttemptOutcome::CancelledQuorum,
                                            status: None,
                                            hits: 0,
                                            reason: Some(
                                                "cancelled after swarm quorum reached".to_string(),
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
                }
            }
            SwarmEvent::Joined(Some(Err(_))) => {}
            SwarmEvent::Joined(None) => break,
        }
    }

    completed.sort_by_key(|(idx, _, _)| *idx);

    let mut attempts = Vec::with_capacity(completed.len());
    let mut winning_engine: Option<BuiltinSearchEngine> = None;
    let mut leg_queues: Vec<std::collections::VecDeque<(SearchHit, String)>> = Vec::new();

    for (_, outcome, canons) in completed {
        attempts.push(outcome.attempt);
        if !outcome.hits.is_empty() {
            if winning_engine.is_none() {
                winning_engine = Some(outcome.engine);
            }
            leg_queues.push(outcome.hits.into_iter().zip(canons).collect());
        }
    }

    // Domain-diverse round-robin interleave across legs:
    // Pass 1 prioritizes unseen hosts across legs so >= 4 unique primary domains
    // surface immediately; Pass 2 backfills remaining unique URLs in leg order.
    let mut merged_hits: Vec<SearchHit> = Vec::with_capacity(effective_limit);
    let mut seen_merged: HashSet<String> = HashSet::with_capacity(effective_limit);
    let mut seen_hosts: HashSet<String> = HashSet::with_capacity(effective_limit);
    let mut overflow: Vec<(SearchHit, String)> = Vec::new();
    loop {
        let mut progressed = false;
        for q in &mut leg_queues {
            while let Some((hit, canon)) = q.pop_front() {
                if !seen_merged.insert(canon.clone()) {
                    continue;
                }
                let host = host_from_canonical(&canon)
                    .map(str::to_owned)
                    .unwrap_or_else(|| host_of_url(&hit.url));
                if seen_hosts.insert(host) {
                    merged_hits.push(hit);
                    progressed = true;
                    break;
                } else {
                    overflow.push((hit, canon));
                }
            }
            if merged_hits.len() >= effective_limit {
                break;
            }
        }
        if !progressed || merged_hits.len() >= effective_limit {
            break;
        }
    }
    if merged_hits.len() < effective_limit {
        for (hit, _) in overflow {
            merged_hits.push(hit);
            if merged_hits.len() >= effective_limit {
                break;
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

/// Convenience wrapper for [`search_swarm_engines_streaming`] without a streaming callback.
pub async fn search_swarm_engines(
    http: &HttpClient,
    specs: &[BuiltinEngineSpec],
    query: &str,
    language: Option<&str>,
    limit: usize,
    policy: SwarmPolicy,
) -> Result<BuiltinSearchResult, BuiltinSearchError> {
    search_swarm_engines_streaming(http, specs, query, language, limit, policy, |_| {}).await
}
