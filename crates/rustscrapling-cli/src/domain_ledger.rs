//! Domain-adaptive backend selection.
//!
//! Tracks per-domain, per-backend (`Http`, `Tier15Ssr`, `NativeChrome`)
//! effective yield (meaningful non-bot-wall content, not merely HTTP 200), EWMA
//! latency, and consecutive failure streaks.
//!
//! A deterministic UCB1 score picks the backend of a domain that is still being
//! explored. A domain graduates to one backend once that backend has succeeded
//! often enough, and returns to exploration after consecutive bot-wall,
//! soft-404, or thin-content regressions.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{OnceLock, RwLock};

/// Execution backend arms evaluated per domain, lightest first.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[repr(u8)]
pub enum FetchBackend {
    /// Direct HTTP/2/3 client without browser launch.
    Http = 0,
    /// Tier 1.5 zero-browser SSR hydration (`__NEXT_DATA__`, `__NUXT__`, JSON-LD, etc.).
    Tier15Ssr = 1,
    /// Native Chrome / Chromium via direct CDP.
    NativeChrome = 2,
}

impl FetchBackend {
    pub const COUNT: usize = 3;
    pub const ALL: [FetchBackend; Self::COUNT] = [Self::Http, Self::Tier15Ssr, Self::NativeChrome];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    /// Relative resource/operational cost weight used as a gentle tie-breaker
    /// favoring lighter tiers over the browser.
    #[inline]
    pub const fn base_cost_weight(self) -> f64 {
        match self {
            Self::Http => 0.0,
            Self::Tier15Ssr => 0.05,
            Self::NativeChrome => 0.25,
        }
    }
}

/// Quality classification of a fetch attempt.
///
/// Effective yield only counts `EffectiveSuccess` (meaningful non-bot-wall content),
/// never a hollow HTTP 200 JS shell or soft-404 challenge page.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum OutcomeKind {
    /// Meaningful non-bot-wall content extracted (effective yield = 1.0).
    EffectiveSuccess,
    /// Thin content, empty body, or unhydrated JS shell (effective yield = 0.0).
    ThinContent,
    /// Explicit bot-wall, WAF challenge, or soft-404 bot wall (effective yield = 0.0).
    BotWallOrSoft404,
    /// Network timeout, connection reset, or browser crash (effective yield = 0.0).
    TransportError,
}

impl OutcomeKind {
    #[inline]
    pub const fn is_effective_success(self) -> bool {
        matches!(self, Self::EffectiveSuccess)
    }

    /// Whether this failure represents a bot-wall, soft-404, or thin-content
    /// regression that ends a graduation.
    #[inline]
    pub const fn is_content_regression(self) -> bool {
        matches!(self, Self::ThinContent | Self::BotWallOrSoft404)
    }

    #[inline]
    pub const fn effective_reward(self) -> f64 {
        if self.is_effective_success() {
            1.0
        } else {
            0.0
        }
    }
}

/// Single observed fetch outcome recorded into the domain ledger.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct BackendObservation {
    pub backend: FetchBackend,
    pub outcome: OutcomeKind,
    pub latency_ms: u64,
    pub meaningful_chars: usize,
    pub timestamp_secs: u64,
}

/// Per-backend rolling statistics for a single domain.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct BackendArmStats {
    pub observations: u64,
    pub effective_successes: u64,
    pub bot_wall_hits: u64,
    pub thin_content_hits: u64,
    pub transport_errors: u64,
    pub consecutive_failures: u32,
    pub consecutive_successes: u32,
    pub ewma_yield: f64,
    pub ewma_latency_ms: f64,
    pub last_updated_secs: u64,
    pub last_failure_secs: u64,
    pub last_success_secs: u64,
}

impl BackendArmStats {
    /// Empirical effective yield across all observations on this arm.
    #[inline]
    pub fn raw_yield(&self) -> f64 {
        if self.observations == 0 {
            0.0
        } else {
            self.effective_successes as f64 / self.observations as f64
        }
    }

    /// Blended effective yield combining long-run empirical yield and recent EWMA
    /// yield so regressions appear quickly while avoiding single-sample noise.
    #[inline]
    pub fn blended_yield(&self) -> f64 {
        if self.observations == 0 {
            0.0
        } else {
            0.5 * self.raw_yield() + 0.5 * self.ewma_yield
        }
    }

    /// Record a new observation in O(1) time with zero allocations.
    #[inline]
    pub fn record(&mut self, obs: BackendObservation, alpha: f64) {
        let a = alpha.clamp(0.01, 1.0);
        let reward = obs.outcome.effective_reward();
        let lat = obs.latency_ms as f64;

        if self.observations == 0 {
            self.ewma_yield = reward;
            self.ewma_latency_ms = lat;
        } else {
            self.ewma_yield = a * reward + (1.0 - a) * self.ewma_yield;
            self.ewma_latency_ms = a * lat + (1.0 - a) * self.ewma_latency_ms;
        }

        self.observations = self.observations.saturating_add(1);
        self.last_updated_secs = self.last_updated_secs.max(obs.timestamp_secs);

        match obs.outcome {
            OutcomeKind::EffectiveSuccess => {
                self.effective_successes = self.effective_successes.saturating_add(1);
                self.consecutive_failures = 0;
                self.consecutive_successes = self.consecutive_successes.saturating_add(1);
                self.last_success_secs = self.last_success_secs.max(obs.timestamp_secs);
            }
            OutcomeKind::BotWallOrSoft404 => {
                self.bot_wall_hits = self.bot_wall_hits.saturating_add(1);
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.consecutive_successes = 0;
                self.last_failure_secs = self.last_failure_secs.max(obs.timestamp_secs);
            }
            OutcomeKind::ThinContent => {
                self.thin_content_hits = self.thin_content_hits.saturating_add(1);
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.consecutive_successes = 0;
                self.last_failure_secs = self.last_failure_secs.max(obs.timestamp_secs);
            }
            OutcomeKind::TransportError => {
                self.transport_errors = self.transport_errors.saturating_add(1);
                self.consecutive_failures = self.consecutive_failures.saturating_add(1);
                self.consecutive_successes = 0;
                self.last_failure_secs = self.last_failure_secs.max(obs.timestamp_secs);
            }
        }
    }

    /// Time-decayed consecutive failure penalty in `[0.0, +inf)`.
    #[inline]
    pub fn decayed_failure_penalty(&self, now_secs: u64, half_life_secs: u64) -> f64 {
        if self.consecutive_failures == 0 {
            return 0.0;
        }
        let age = now_secs.saturating_sub(self.last_failure_secs);
        let base = (self.consecutive_failures as f64) * 0.45;
        if age == 0 {
            return base;
        }
        let hl = half_life_secs.max(1);
        if age >= hl.saturating_mul(16) {
            return 0.0;
        }
        let decay = (-(age as f64) / (hl as f64)).exp2();
        base * decay
    }
}

/// Whether a domain has settled on one backend.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum GraduationStage {
    /// Cold start or exploratory bandit stage.
    #[default]
    Exploring,
    /// The backend keeps returning usable pages for this domain.
    Graduated(FetchBackend),
}

/// Deterministic configuration parameters for the UCB bandit and graduation.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GraduationConfig {
    /// EWMA smoothing factor for yield and latency (`0.25` default).
    pub ewma_alpha: f64,
    /// UCB1 exploration weight (`0.65` default).
    pub ucb_exploration_c: f64,
    /// Normalization scale in milliseconds for latency penalty (`2000.0` default).
    pub latency_penalty_scale_ms: f64,
    /// Weight of normalized latency penalty (`0.15` default).
    pub latency_penalty_weight: f64,
    /// Minimum observations required before a backend graduates (`4` default).
    pub min_graduation_observations: u64,
    /// [`Self::min_graduation_observations`] for `NativeChrome` on domains where
    /// `Http` has already regressed (`2` default).
    pub min_native_browser_graduation_observations: u64,
    /// Minimum effective yield of a graduating backend (`0.80` default).
    pub graduation_yield_floor: f64,
    /// Consecutive bot-wall/soft-404/thin-content regressions that end a graduation (`2` default).
    pub demotion_consecutive_failures: u32,
    /// Half-life in seconds for decaying consecutive failure penalties (`600` default = 10 min).
    pub failure_decay_half_life_secs: u64,
}

impl Default for GraduationConfig {
    fn default() -> Self {
        Self {
            ewma_alpha: 0.25,
            ucb_exploration_c: 0.65,
            latency_penalty_scale_ms: 2_000.0,
            latency_penalty_weight: 0.15,
            min_graduation_observations: 4,
            min_native_browser_graduation_observations: 2,
            graduation_yield_floor: 0.80,
            demotion_consecutive_failures: 2,
            failure_decay_half_life_secs: 600,
        }
    }
}

/// Result of evaluating a domain's graduation status.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct GraduationDecision {
    pub stage: GraduationStage,
    pub recommended_backend: FetchBackend,
}

/// Backend choice returned by [`choose_optimal_backend`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct BackendSelection {
    pub primary: FetchBackend,
    pub ucb_scores: [f64; FetchBackend::COUNT],
    pub graduation: GraduationDecision,
}

/// Per-domain state stored inside [`DomainLedger`].
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct DomainBanditState {
    pub arms: [BackendArmStats; FetchBackend::COUNT],
    pub stage: GraduationStage,
    pub total_observations: u64,
}

impl DomainBanditState {
    /// Record an observation and advance the graduation state.
    pub fn record_observation(
        &mut self,
        obs: BackendObservation,
        cfg: &GraduationConfig,
    ) -> GraduationDecision {
        self.arms[obs.backend.index()].record(obs, cfg.ewma_alpha);
        self.total_observations = self.total_observations.saturating_add(1);

        let regressed = |b: FetchBackend| {
            self.arms[b.index()].consecutive_failures >= cfg.demotion_consecutive_failures
        };
        let ends_graduation = obs.outcome.is_content_regression()
            && regressed(obs.backend)
            && (self.stage == GraduationStage::Graduated(obs.backend)
                || obs.backend == FetchBackend::NativeChrome
                || FetchBackend::ALL.into_iter().all(regressed));
        let decision = if ends_graduation {
            GraduationDecision {
                stage: GraduationStage::Exploring,
                recommended_backend: FetchBackend::NativeChrome,
            }
        } else {
            evaluate_graduation(self, cfg)
        };
        self.stage = decision.stage;
        decision
    }
}

/// Evaluate whether a domain should graduate to one backend.
pub fn evaluate_graduation(
    state: &DomainBanditState,
    cfg: &GraduationConfig,
) -> GraduationDecision {
    // 1. A backend graduates with enough observations, no current failure and a
    //    yield above the floor. Chrome needs fewer on domains where Http failed.
    let http_regressed = state.arms[FetchBackend::Http.index()].consecutive_failures > 0;
    let mut best_grad: Option<(FetchBackend, f64, f64)> = None;
    for b in FetchBackend::ALL {
        let arm = state.arms[b.index()];
        let required_obs = if b == FetchBackend::NativeChrome && http_regressed {
            cfg.min_native_browser_graduation_observations
                .min(cfg.min_graduation_observations)
                .max(1)
        } else {
            cfg.min_graduation_observations
        };
        let arm_yield = arm.blended_yield();
        if arm.observations < required_obs
            || arm.consecutive_failures > 0
            || arm_yield < cfg.graduation_yield_floor
        {
            continue;
        }
        // Prefer higher yield, then lower latency, then the lighter tier.
        let replace = match best_grad {
            None => true,
            Some((_, prev_y, _)) if (arm_yield - prev_y).abs() > 1e-6 => arm_yield > prev_y,
            Some((_, _, prev_lat)) => arm.ewma_latency_ms < prev_lat - 1.0,
        };
        if replace {
            best_grad = Some((b, arm_yield, arm.ewma_latency_ms));
        }
    }
    if let Some((winner, _, _)) = best_grad {
        return GraduationDecision {
            stage: GraduationStage::Graduated(winner),
            recommended_backend: winner,
        };
    }

    let failing = |b: FetchBackend| {
        state.arms[b.index()].consecutive_failures >= cfg.demotion_consecutive_failures
    };
    // 2. A single transient failure does not end a graduation.
    if let GraduationStage::Graduated(backend) = state.stage {
        if !failing(backend) {
            return GraduationDecision {
                stage: state.stage,
                recommended_backend: backend,
            };
        }
    }

    // 3. Exploring: the lightest tier that is not failing, or Chrome.
    GraduationDecision {
        stage: GraduationStage::Exploring,
        recommended_backend: FetchBackend::ALL
            .into_iter()
            .find(|&b| !failing(b))
            .unwrap_or(FetchBackend::NativeChrome),
    }
}

/// Compute deterministic UCB1 + latency/cost/failure-decayed scores for all backends.
#[inline]
pub fn compute_ucb_scores(
    state: &DomainBanditState,
    now_secs: u64,
    cfg: &GraduationConfig,
) -> [f64; FetchBackend::COUNT] {
    let log_total = (state.total_observations.max(1) as f64).ln() + 1.0;
    let cold_base = 1.0 + cfg.ucb_exploration_c;
    let inv_lat_scale = 1.0 / cfg.latency_penalty_scale_ms.max(1.0);

    FetchBackend::ALL.map(|b| {
        let arm = state.arms[b.index()];
        if arm.observations == 0 {
            // Optimistic prior ordered Http > Tier15Ssr > NativeChrome.
            return cold_base - b.base_cost_weight() * 0.35;
        }
        let explore = cfg.ucb_exploration_c * (log_total / arm.observations as f64).sqrt();
        let latency_pen =
            cfg.latency_penalty_weight * (arm.ewma_latency_ms * inv_lat_scale).min(2.0);
        let cost_pen = b.base_cost_weight() * 0.15;
        let failure_pen = arm.decayed_failure_penalty(now_secs, cfg.failure_decay_half_life_secs);
        arm.blended_yield() + explore - latency_pen - cost_pen - failure_pen
    })
}

/// Deterministic UCB / graduation backend selector.
///
/// Selects from `available`, or from [`FetchBackend::ALL`] when it is empty,
/// with zero heap allocations.
pub fn choose_optimal_backend(
    state: &DomainBanditState,
    available: &[FetchBackend],
    now_secs: u64,
    cfg: &GraduationConfig,
) -> BackendSelection {
    let candidates = if available.is_empty() {
        &FetchBackend::ALL[..]
    } else {
        available
    };
    let graduation = evaluate_graduation(state, cfg);
    let ucb_scores = compute_ucb_scores(state, now_secs, cfg);
    let select = |primary| BackendSelection {
        primary,
        ucb_scores,
        graduation,
    };
    if let GraduationStage::Graduated(backend) = graduation.stage {
        if candidates.contains(&backend) {
            return select(backend);
        }
    }

    // Exploratory UCB selection: skip arms in an active failure streak until the
    // penalty decays, unless every candidate is failing. Ties go to the lighter
    // tier.
    let best_of = |skip_failing: bool| {
        let mut best: Option<(FetchBackend, f64)> = None;
        for &b in candidates {
            let arm = state.arms[b.index()];
            if skip_failing
                && arm.consecutive_failures >= cfg.demotion_consecutive_failures
                && arm.decayed_failure_penalty(now_secs, cfg.failure_decay_half_life_secs) >= 0.45
            {
                continue;
            }
            let score = ucb_scores[b.index()];
            let take = best.is_none_or(|(prev, prev_score)| {
                if (score - prev_score).abs() > 1e-12 {
                    score > prev_score
                } else {
                    b < prev
                }
            });
            if take {
                best = Some((b, score));
            }
        }
        best.map(|(b, _)| b)
    };
    select(
        best_of(true)
            .or_else(|| best_of(false))
            .unwrap_or(FetchBackend::NativeChrome),
    )
}

/// Normalize a URL or host string to a lowercase domain key without port.
/// Returns `Cow::Borrowed` on already-normalized lowercase domains (zero allocation).
#[inline]
pub fn normalize_domain(domain_or_url: &str) -> Cow<'_, str> {
    let (host, _) = extract_host_and_first_segment(domain_or_url);
    host
}

/// Maximum byte length retained for a first path segment key in [`RenderingTypePredictor`].
const MAX_FIRST_SEGMENT_BYTES: usize = 64;

/// Extract `(normalized_host, first_path_segment)` from a URL or host string.
///
/// Returns `Cow::Borrowed` for already-lowercase hosts and a borrowed `&str`
/// slice for the first non-empty path segment (e.g. `docs.rs/tokio/latest` ->
/// `("docs.rs", "tokio")`, `github.com/issues/123` -> `("github.com", "issues")`,
/// `example.com/` -> `("example.com", "")`). **Zero heap allocations** on
/// already-lowercase URLs.
#[inline]
pub fn extract_host_and_first_segment(domain_or_url: &str) -> (Cow<'_, str>, &str) {
    let trimmed = domain_or_url.trim();
    let bytes = trimmed.as_bytes();
    let without_scheme = if bytes.len() > 8 && bytes[..8].eq_ignore_ascii_case(b"https://") {
        &trimmed[8..]
    } else if bytes.len() > 7 && bytes[..7].eq_ignore_ascii_case(b"http://") {
        &trimmed[7..]
    } else {
        trimmed
    };

    let ws_bytes = without_scheme.as_bytes();
    let authority_end = ws_bytes
        .iter()
        .position(|&b| b == b'/' || b == b'?' || b == b'#')
        .unwrap_or(ws_bytes.len());
    let authority = &without_scheme[..authority_end];
    let auth_bytes = authority.as_bytes();
    let after_userinfo = match auth_bytes.iter().rposition(|&b| b == b'@') {
        Some(pos) => &authority[pos + 1..],
        None => authority,
    };
    let ui_bytes = after_userinfo.as_bytes();
    let host = if ui_bytes.first() == Some(&b'[') {
        after_userinfo
    } else {
        match ui_bytes.iter().rposition(|&b| b == b':') {
            Some(colon) => &after_userinfo[..colon],
            None => after_userinfo,
        }
    };
    let host = host.trim_end_matches('.');
    let host_cow = if host.bytes().any(|b| b.is_ascii_uppercase()) {
        Cow::Owned(host.to_ascii_lowercase())
    } else {
        Cow::Borrowed(host)
    };

    let mut first_segment = "";
    if authority_end < ws_bytes.len() && ws_bytes[authority_end] == b'/' {
        let after_slash = &without_scheme[authority_end + 1..];
        let trimmed_path = after_slash.trim_start_matches('/');
        let seg_end = trimmed_path
            .as_bytes()
            .iter()
            .position(|&b| b == b'/' || b == b'?' || b == b'#')
            .unwrap_or(trimmed_path.len());
        let raw_seg = &trimmed_path[..seg_end];
        if raw_seg.len() <= MAX_FIRST_SEGMENT_BYTES {
            first_segment = raw_seg;
        } else {
            let mut cut = MAX_FIRST_SEGMENT_BYTES;
            while cut > 0 && !raw_seg.is_char_boundary(cut) {
                cut -= 1;
            }
            first_segment = &raw_seg[..cut];
        }
    }

    (host_cow, first_segment)
}

/// High-level rendering tier predicted by [`RenderingTypePredictor`] (L7-05).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RenderingType {
    /// Direct HTTP response without JS execution.
    Http = 0,
    /// Tier 1.5 zero-browser SSR hydration (`__NEXT_DATA__`, JSON-LD, etc.).
    Tier15 = 1,
    /// Full browser rendering (Native Chrome / CDP).
    Browser = 2,
}

impl RenderingType {
    pub const COUNT: usize = 3;
    pub const ALL: [Self; Self::COUNT] = [Self::Http, Self::Tier15, Self::Browser];

    #[inline]
    pub const fn index(self) -> usize {
        self as usize
    }

    #[inline]
    pub const fn from_fetch_backend(backend: FetchBackend) -> Self {
        match backend {
            FetchBackend::Http => Self::Http,
            FetchBackend::Tier15Ssr => Self::Tier15,
            FetchBackend::NativeChrome => Self::Browser,
        }
    }

    #[allow(dead_code)]
    #[inline]
    pub const fn to_fetch_backend(self) -> FetchBackend {
        match self {
            Self::Http => FetchBackend::Http,
            Self::Tier15 => FetchBackend::Tier15Ssr,
            Self::Browser => FetchBackend::NativeChrome,
        }
    }

    #[allow(dead_code)]
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Tier15 => "tier15",
            Self::Browser => "browser",
        }
    }
}

/// Configuration for the domain + first-path-segment [`RenderingTypePredictor`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PredictorConfig {
    /// EWMA smoothing factor (`0.40` default).
    pub ewma_alpha: f64,
    /// Initial confidence assigned on the first observed success (`0.75` default)
    /// so 2nd+ pages on the same `(host, first_path_segment)` skip wasted tier fallbacks.
    pub initial_success_score: f64,
    /// Minimum time-decayed EWMA confidence required to emit a prediction (`0.65` default).
    pub min_confidence: f64,
    /// Exponential half-life in seconds for decaying stale entries (`1800` = 30 min default).
    pub stale_half_life_secs: u64,
    /// Hard TTL in seconds after which stale entries return `None` (`86_400` = 24h default).
    pub max_ttl_secs: u64,
    /// Bounded entry capacity (`8_192` default).
    pub max_entries: usize,
}

impl Default for PredictorConfig {
    fn default() -> Self {
        Self {
            ewma_alpha: 0.40,
            initial_success_score: 0.75,
            min_confidence: 0.65,
            stale_half_life_secs: 1_800,
            max_ttl_secs: 86_400,
            max_entries: 8_192,
        }
    }
}

/// Per-`(host, first_path_segment)` EWMA confidence state.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct RenderingTypeEntry {
    pub scores: [f64; RenderingType::COUNT],
    pub observations: u64,
    pub last_updated_secs: u64,
}

/// Actionable rendering-tier prediction returned by [`RenderingTypePredictor::predict`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct RenderingPrediction {
    pub rendering_type: RenderingType,
    pub confidence: f64,
    pub observations: u64,
    pub matched_segment: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PredictorKey {
    host: String,
    segment: String,
}

trait PredictorKeyLookup {
    fn key_parts(&self) -> (&str, &str);
}

impl PredictorKeyLookup for PredictorKey {
    #[inline]
    fn key_parts(&self) -> (&str, &str) {
        (self.host.as_str(), self.segment.as_str())
    }
}

struct PredictorKeyRef<'a> {
    host: &'a str,
    segment: &'a str,
}

impl PredictorKeyLookup for PredictorKeyRef<'_> {
    #[inline]
    fn key_parts(&self) -> (&str, &str) {
        (self.host, self.segment)
    }
}

impl PartialEq for dyn PredictorKeyLookup + '_ {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        let (ah, as_) = self.key_parts();
        let (bh, bs) = other.key_parts();
        as_ == bs && ah == bh
    }
}

impl Eq for dyn PredictorKeyLookup + '_ {}

impl std::hash::Hash for dyn PredictorKeyLookup + '_ {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let (h, s) = self.key_parts();
        state.write(h.as_bytes());
        state.write_u8(0xff);
        state.write(s.as_bytes());
    }
}

impl std::hash::Hash for PredictorKey {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        (self as &dyn PredictorKeyLookup).hash(state);
    }
}

impl<'a> std::borrow::Borrow<dyn PredictorKeyLookup + 'a> for PredictorKey {
    #[inline]
    fn borrow(&self) -> &(dyn PredictorKeyLookup + 'a) {
        self
    }
}

/// Lightweight, zero-allocation-lookup rendering-tier predictor keyed by
/// `(host, first_path_segment)` (e.g. `docs.rs/tokio` vs `github.com/issues`)
/// using EWMA confidence with exponential stale-entry decay (L7-05).
#[derive(Clone, Debug)]
pub struct RenderingTypePredictor {
    entries: HashMap<PredictorKey, RenderingTypeEntry>,
    pub config: PredictorConfig,
}

impl Default for RenderingTypePredictor {
    fn default() -> Self {
        Self::new(PredictorConfig::default())
    }
}

impl RenderingTypePredictor {
    pub fn new(config: PredictorConfig) -> Self {
        Self {
            entries: HashMap::new(),
            config,
        }
    }

    #[allow(dead_code)]
    #[inline]
    pub(crate) fn entry_count(&self) -> usize {
        self.entries.len()
    }

    /// Zero-allocation lookup predicting the best [`RenderingType`] for `url_or_host`
    /// at `now_secs`, applying exponential stale-entry decay.
    #[inline]
    pub fn predict(&self, url_or_host: &str, now_secs: u64) -> Option<RenderingPrediction> {
        if self.entries.is_empty() {
            return None;
        }
        let (host, segment) = extract_host_and_first_segment(url_or_host);
        if host.is_empty() {
            return None;
        }
        let lookup = PredictorKeyRef {
            host: host.as_ref(),
            segment,
        };
        let entry = self.entries.get(&lookup as &dyn PredictorKeyLookup)?;
        let age = now_secs.saturating_sub(entry.last_updated_secs);
        if age >= self.config.max_ttl_secs {
            return None;
        }
        let decay = if age == 0 {
            1.0
        } else {
            let hl = self.config.stale_half_life_secs.max(1) as f64;
            (-(age as f64) / hl).exp2()
        };

        let mut best_type = RenderingType::Http;
        let mut raw_best = 0.0f64;
        for rt in RenderingType::ALL {
            let s = entry.scores[rt.index()];
            if s > raw_best {
                raw_best = s;
                best_type = rt;
            }
        }
        let best_score = raw_best * decay;
        if best_score >= self.config.min_confidence {
            Some(RenderingPrediction {
                rendering_type: best_type,
                confidence: best_score,
                observations: entry.observations,
                matched_segment: !segment.is_empty(),
            })
        } else {
            None
        }
    }

    /// Record an observed rendering outcome for `(host, first_path_segment)`,
    /// decaying any prior stale EWMA scores before applying the new sample.
    pub fn record(
        &mut self,
        url_or_host: &str,
        rendering_type: RenderingType,
        success: bool,
        now_secs: u64,
    ) {
        let (host, segment) = extract_host_and_first_segment(url_or_host);
        if host.is_empty() {
            return;
        }
        let alpha = self.config.ewma_alpha.clamp(0.05, 1.0);
        let init_score = self.config.initial_success_score.clamp(0.1, 1.0);
        let hl = self.config.stale_half_life_secs.max(1) as f64;
        let max_ttl = self.config.max_ttl_secs;

        let apply_update = |entry: &mut RenderingTypeEntry| {
            let age = now_secs.saturating_sub(entry.last_updated_secs);
            if entry.observations > 0 {
                if age >= max_ttl {
                    entry.scores = [0.0; RenderingType::COUNT];
                } else if age > 0 {
                    let decay = (-(age as f64) / hl).exp2();
                    for s in &mut entry.scores {
                        *s *= decay;
                    }
                }
            }
            let idx = rendering_type.index();
            if success {
                if entry.observations == 0 || entry.scores[idx] < 1e-6 {
                    entry.scores[idx] = init_score;
                } else {
                    entry.scores[idx] = alpha * 1.0 + (1.0 - alpha) * entry.scores[idx];
                }
                // Dampen competing tiers slightly so a newly winning tier takes over cleanly.
                for (i, s) in entry.scores.iter_mut().enumerate() {
                    if i != idx {
                        *s *= 1.0 - alpha * 0.5;
                    }
                }
            } else {
                entry.scores[idx] *= 1.0 - alpha;
            }
            entry.observations = entry.observations.saturating_add(1);
            entry.last_updated_secs = entry.last_updated_secs.max(now_secs);
        };

        let lookup = PredictorKeyRef {
            host: host.as_ref(),
            segment,
        };
        if let Some(existing) = self.entries.get_mut(&lookup as &dyn PredictorKeyLookup) {
            apply_update(existing);
            return;
        }
        if self.entries.len() >= self.config.max_entries.max(1) {
            self.evict_oldest();
        }
        let mut entry = RenderingTypeEntry::default();
        apply_update(&mut entry);
        self.entries.insert(
            PredictorKey {
                host: host.into_owned(),
                segment: segment.to_owned(),
            },
            entry,
        );
    }

    /// Remove entries whose age exceeds `max_ttl_secs`. Returns the number pruned.
    #[allow(dead_code)]
    pub fn prune_stale(&mut self, now_secs: u64) -> usize {
        let before = self.entries.len();
        let max_ttl = self.config.max_ttl_secs;
        self.entries
            .retain(|_, entry| now_secs.saturating_sub(entry.last_updated_secs) < max_ttl);
        before - self.entries.len()
    }

    fn evict_oldest(&mut self) {
        let oldest = self
            .entries
            .iter()
            .min_by_key(|(_, entry)| entry.last_updated_secs)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            self.entries.remove(&k);
        }
    }
}

/// Multi-domain adaptive backend ledger with bounded capacity.
#[derive(Clone, Debug)]
pub struct DomainLedger {
    domains: HashMap<String, DomainBanditState>,
    pub predictor: RenderingTypePredictor,
    pub config: GraduationConfig,
    pub max_domains: usize,
}

impl Default for DomainLedger {
    fn default() -> Self {
        Self::new(GraduationConfig::default())
    }
}

impl DomainLedger {
    pub const DEFAULT_MAX_DOMAINS: usize = 4_096;

    pub fn new(config: GraduationConfig) -> Self {
        Self {
            domains: HashMap::new(),
            predictor: RenderingTypePredictor::default(),
            config,
            max_domains: Self::DEFAULT_MAX_DOMAINS,
        }
    }

    /// Zero-allocation `(host, first_path_segment)` rendering-type prediction.
    #[inline]
    pub fn predict_rendering_type(
        &self,
        url_or_host: &str,
        now_secs: u64,
    ) -> Option<RenderingPrediction> {
        self.predictor.predict(url_or_host, now_secs)
    }

    /// Record a rendering outcome into the `(host, first_path_segment)` predictor.
    #[allow(dead_code)]
    #[inline]
    pub fn record_rendering_outcome(
        &mut self,
        url_or_host: &str,
        rendering_type: RenderingType,
        success: bool,
        now_secs: u64,
    ) {
        self.predictor
            .record(url_or_host, rendering_type, success, now_secs);
    }

    #[allow(dead_code)]
    #[inline]
    pub fn len(&self) -> usize {
        self.domains.len()
    }

    #[allow(dead_code)]
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.domains.is_empty()
    }

    #[inline]
    pub fn domain_state(&self, domain_or_url: &str) -> Option<&DomainBanditState> {
        let key = normalize_domain(domain_or_url);
        if key.is_empty() {
            return None;
        }
        self.domains.get(key.as_ref())
    }

    /// Choose the backend for a domain (zero allocation on known lowercase or unknown domains).
    #[inline]
    pub fn choose_optimal_backend(
        &self,
        domain_or_url: &str,
        available: &[FetchBackend],
        now_secs: u64,
    ) -> BackendSelection {
        let unseen = DomainBanditState::default();
        let state = self.domain_state(domain_or_url).unwrap_or(&unseen);
        choose_optimal_backend(state, available, now_secs, &self.config)
    }

    /// Record a fetch observation for `domain_or_url` and update its state
    /// as well as the `(host, first_path_segment)` [`RenderingTypePredictor`].
    pub fn record_observation(
        &mut self,
        domain_or_url: &str,
        obs: BackendObservation,
    ) -> GraduationDecision {
        self.predictor.record(
            domain_or_url,
            RenderingType::from_fetch_backend(obs.backend),
            obs.outcome.is_effective_success(),
            obs.timestamp_secs,
        );
        let key = normalize_domain(domain_or_url);
        if key.is_empty() {
            let mut empty = DomainBanditState::default();
            return empty.record_observation(obs, &self.config);
        }
        if let Some(state) = self.domains.get_mut(key.as_ref()) {
            return state.record_observation(obs, &self.config);
        }
        if self.domains.len() >= self.max_domains.max(1) {
            self.evict_oldest_domain();
        }
        let mut state = DomainBanditState::default();
        let decision = state.record_observation(obs, &self.config);
        self.domains.insert(key.into_owned(), state);
        decision
    }

    fn evict_oldest_domain(&mut self) {
        let oldest = self
            .domains
            .iter()
            .min_by_key(|(_, st)| {
                st.arms
                    .iter()
                    .map(|a| a.last_updated_secs)
                    .max()
                    .unwrap_or(0)
            })
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            self.domains.remove(&k);
        }
    }
}

/// Process-wide lightweight in-memory domain ledger used by `network/` fetch planning.
///
/// Zero disk I/O and zero startup cost: initialized lazily on first access.
static GLOBAL_DOMAIN_LEDGER: OnceLock<RwLock<DomainLedger>> = OnceLock::new();

#[inline]
pub(crate) fn global_ledger() -> &'static RwLock<DomainLedger> {
    GLOBAL_DOMAIN_LEDGER.get_or_init(RwLock::default)
}

#[inline]
pub(crate) fn now_unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::hint::black_box;
    use std::time::Instant;

    const SITE: &str = "https://site.example.com/page";
    const T0: u64 = 1_700_000_000;

    fn observe(
        ledger: &mut DomainLedger,
        backend: FetchBackend,
        outcome: OutcomeKind,
        latency_ms: u64,
        at: u64,
    ) -> GraduationDecision {
        ledger.record_observation(
            SITE,
            BackendObservation {
                backend,
                outcome,
                latency_ms,
                meaningful_chars: if outcome.is_effective_success() {
                    4_000
                } else {
                    0
                },
                timestamp_secs: T0 + at,
            },
        )
    }

    fn primary(ledger: &DomainLedger, at: u64) -> FetchBackend {
        ledger
            .choose_optimal_backend(SITE, &FetchBackend::ALL, T0 + at)
            .primary
    }

    #[test]
    fn cold_start_prefers_the_lightest_available_backend() {
        let ledger = DomainLedger::default();
        let all = ledger.choose_optimal_backend(SITE, &FetchBackend::ALL, T0);
        assert_eq!(all.primary, FetchBackend::Http);
        assert_eq!(all.graduation.stage, GraduationStage::Exploring);
        assert_eq!(all, ledger.choose_optimal_backend(SITE, &[], T0));
        let [http, ssr, chrome] = all.ucb_scores;
        assert!(http > ssr && ssr > chrome, "{:?}", all.ucb_scores);
        let pinned = ledger.choose_optimal_backend(SITE, &[FetchBackend::NativeChrome], T0);
        assert_eq!(pinned.primary, FetchBackend::NativeChrome);
    }

    #[test]
    fn chrome_graduates_after_two_successes_only_where_http_failed() {
        use FetchBackend::NativeChrome;
        use OutcomeKind::{BotWallOrSoft404, EffectiveSuccess};
        let mut walled = DomainLedger::default();
        observe(&mut walled, FetchBackend::Http, BotWallOrSoft404, 90, 0);
        let first = observe(&mut walled, NativeChrome, EffectiveSuccess, 420, 1);
        assert_eq!(first.stage, GraduationStage::Exploring);
        let second = observe(&mut walled, NativeChrome, EffectiveSuccess, 390, 2);
        assert_eq!(second.stage, GraduationStage::Graduated(NativeChrome));
        assert_eq!(primary(&walled, 5), NativeChrome);

        let mut open = DomainLedger::default();
        for at in 0..3 {
            let decision = observe(&mut open, NativeChrome, EffectiveSuccess, 400, at);
            assert_eq!(decision.stage, GraduationStage::Exploring);
        }
        let fourth = observe(&mut open, NativeChrome, EffectiveSuccess, 400, 3);
        assert_eq!(fourth.stage, GraduationStage::Graduated(NativeChrome));
    }

    #[test]
    fn among_equal_yields_the_faster_backend_graduates() {
        use OutcomeKind::EffectiveSuccess;
        let mut ledger = DomainLedger::default();
        for at in 0..4 {
            observe(&mut ledger, FetchBackend::Http, EffectiveSuccess, 900, at);
            observe(
                &mut ledger,
                FetchBackend::Tier15Ssr,
                EffectiveSuccess,
                120,
                at,
            );
        }
        assert_eq!(primary(&ledger, 10), FetchBackend::Tier15Ssr);
    }

    #[test]
    fn a_graduation_survives_one_failure_and_ends_after_two() {
        use FetchBackend::NativeChrome;
        use OutcomeKind::{BotWallOrSoft404, EffectiveSuccess};
        let mut ledger = DomainLedger::default();
        for at in 0..4 {
            observe(&mut ledger, NativeChrome, EffectiveSuccess, 400, at);
        }
        let first = observe(&mut ledger, NativeChrome, BotWallOrSoft404, 350, 10);
        assert_eq!(first.stage, GraduationStage::Graduated(NativeChrome));
        let second = observe(&mut ledger, NativeChrome, BotWallOrSoft404, 350, 11);
        assert_eq!(second.stage, GraduationStage::Exploring);
        assert_eq!(second.recommended_backend, NativeChrome);
        assert_eq!(primary(&ledger, 20), FetchBackend::Http);
        // Chrome is still the answer when it is the only engine allowed.
        assert_eq!(
            ledger
                .choose_optimal_backend(SITE, &[NativeChrome], T0 + 20)
                .primary,
            NativeChrome
        );
    }

    #[test]
    fn a_domain_whose_every_tier_fails_recommends_chrome() {
        let mut ledger = DomainLedger::default();
        let mut last = None;
        for backend in FetchBackend::ALL {
            for at in 0..2 {
                last = Some(observe(
                    &mut ledger,
                    backend,
                    OutcomeKind::ThinContent,
                    200,
                    at,
                ));
            }
        }
        let decision = last.unwrap();
        assert_eq!(decision.stage, GraduationStage::Exploring);
        assert_eq!(decision.recommended_backend, FetchBackend::NativeChrome);
    }

    #[test]
    fn normalize_domain_handles_urls_ports_and_case() {
        assert_eq!(normalize_domain("example.com"), "example.com");
        assert_eq!(
            normalize_domain("https://Docs.Rust-Lang.org:443/std"),
            "docs.rust-lang.org"
        );
        assert_eq!(
            normalize_domain("http://user@Sub.Example.Test:8080/a?b=1"),
            "sub.example.test"
        );
        assert!(matches!(normalize_domain("example.com"), Cow::Borrowed(_)));
    }

    /// Release micro-benchmark: 100,000 backend selections + 100,000 ledger updates
    /// across 256 domains.
    ///
    /// Run with:
    /// `CARGO_SAFE_JOBS=2 ./scripts/cargo-safe test --release -p rustscrapling-cli --bin rustscrapling -- domain_ledger::tests::bench_domain_ledger_100k --ignored --nocapture`
    #[test]
    #[ignore]
    fn bench_domain_ledger_100k() {
        const N: usize = 100_000;
        let domains: Vec<String> = (0..256).map(|i| format!("site-{i}.example.test")).collect();
        let mut ledger = DomainLedger::default();
        let t0 = 1_700_000_000u64;

        // Seed 256 domains with realistic mixed history.
        for (i, d) in domains.iter().enumerate() {
            for k in 0..4u64 {
                let outcome = if i % 7 == 0 && k >= 2 {
                    OutcomeKind::BotWallOrSoft404
                } else {
                    OutcomeKind::EffectiveSuccess
                };
                ledger.record_observation(
                    d,
                    BackendObservation {
                        backend: FetchBackend::ALL[(i + k as usize) % FetchBackend::COUNT],
                        outcome,
                        latency_ms: 80 + ((i as u64 * 37) % 1_500),
                        meaningful_chars: if outcome.is_effective_success() {
                            3_500
                        } else {
                            0
                        },
                        timestamp_secs: t0 + k,
                    },
                );
            }
        }

        // 1. 100,000 backend selections (known domains)
        let t_sel = Instant::now();
        let mut sel_acc = 0usize;
        for i in 0..N {
            let d = &domains[i & 255];
            let s =
                ledger.choose_optimal_backend(d, &FetchBackend::ALL, t0 + 100 + (i as u64 % 500));
            sel_acc = sel_acc.wrapping_add(s.primary.index());
        }
        black_box(sel_acc);
        let sel_elapsed = t_sel.elapsed();

        // 2. 100,000 cold-start selections (unknown domains, zero-alloc hot path)
        let t_cold = Instant::now();
        let mut cold_acc = 0usize;
        for i in 0..N {
            let s = ledger.choose_optimal_backend(
                "unknown-hotpath.example.org",
                &FetchBackend::ALL,
                t0 + i as u64,
            );
            cold_acc = cold_acc.wrapping_add(s.primary.index());
        }
        black_box(cold_acc);
        let cold_elapsed = t_cold.elapsed();

        // 3. 100,000 ledger updates (record_observation + state transitions)
        let t_upd = Instant::now();
        let mut upd_acc = 0usize;
        for i in 0..N {
            let d = &domains[i & 255];
            let backend = FetchBackend::ALL[i % FetchBackend::COUNT];
            let outcome = if i % 19 == 0 {
                OutcomeKind::BotWallOrSoft404
            } else if i % 23 == 0 {
                OutcomeKind::ThinContent
            } else {
                OutcomeKind::EffectiveSuccess
            };
            let dec = ledger.record_observation(
                d,
                BackendObservation {
                    backend,
                    outcome,
                    latency_ms: 100 + ((i as u64 * 17) % 1_600),
                    meaningful_chars: if outcome.is_effective_success() {
                        4_000
                    } else {
                        0
                    },
                    timestamp_secs: t0 + 1_000 + (i as u64 / 16),
                },
            );
            upd_acc = upd_acc.wrapping_add(dec.recommended_backend.index());
        }
        black_box(upd_acc);
        let upd_elapsed = t_upd.elapsed();

        let sel_ms = sel_elapsed.as_secs_f64() * 1_000.0;
        let cold_ms = cold_elapsed.as_secs_f64() * 1_000.0;
        let upd_ms = upd_elapsed.as_secs_f64() * 1_000.0;

        println!("\n| Benchmark (N = 100,000) | Total (ms) | ns / op | Ops / sec |");
        println!("|---|---:|---:|---:|");
        println!(
            "| `choose_optimal_backend` (256 warm domains) | {:.3} | {:.1} | {:.0} |",
            sel_ms,
            sel_elapsed.as_nanos() as f64 / N as f64,
            N as f64 / sel_elapsed.as_secs_f64()
        );
        println!(
            "| `choose_optimal_backend` (cold-start unknown) | {:.3} | {:.1} | {:.0} |",
            cold_ms,
            cold_elapsed.as_nanos() as f64 / N as f64,
            N as f64 / cold_elapsed.as_secs_f64()
        );
        println!(
            "| `record_observation` (ledger + state machine) | {:.3} | {:.1} | {:.0} |",
            upd_ms,
            upd_elapsed.as_nanos() as f64 / N as f64,
            N as f64 / upd_elapsed.as_secs_f64()
        );
    }

    #[test]
    fn l7_05_rendering_type_predictor_keys_by_host_and_first_path_segment_with_decay() {
        assert_eq!(
            extract_host_and_first_segment("https://docs.rs/tokio/latest/tokio/"),
            (Cow::Borrowed("docs.rs"), "tokio")
        );
        assert_eq!(
            extract_host_and_first_segment("https://github.com/issues/464?sort=new#top"),
            (Cow::Borrowed("github.com"), "issues")
        );
        assert_eq!(
            extract_host_and_first_segment("https://EXAMPLE.COM:443/"),
            (Cow::Owned("example.com".to_owned()), "")
        );

        let mut pred = RenderingTypePredictor::default();
        let t0 = 1_700_000_000u64;

        // Same host, two distinct path segments: /docs works on HTTP, /app needs Browser.
        pred.record(
            "https://site.example/docs/intro",
            RenderingType::Http,
            true,
            t0,
        );
        pred.record(
            "https://site.example/app/home",
            RenderingType::Http,
            false,
            t0,
        );
        pred.record(
            "https://site.example/app/home",
            RenderingType::Browser,
            true,
            t0,
        );

        // 2nd page on /docs predicts Http; 2nd page on /app predicts Browser!
        let p_docs = pred
            .predict("https://site.example/docs/getting-started", t0 + 5)
            .expect("docs segment prediction");
        assert_eq!(p_docs.rendering_type, RenderingType::Http);
        assert!(p_docs.matched_segment);
        assert!(p_docs.confidence >= pred.config.min_confidence);

        let p_app = pred
            .predict("https://site.example/app/settings", t0 + 5)
            .expect("app segment prediction");
        assert_eq!(p_app.rendering_type, RenderingType::Browser);
        assert!(p_app.matched_segment);
        assert!(p_app.confidence >= pred.config.min_confidence);

        // Unseen segment on the same host returns None (no cross-segment pollution).
        assert!(pred
            .predict("https://site.example/pricing/enterprise", t0 + 5)
            .is_none());

        // Tier15 outcome is tracked independently.
        pred.record(
            "https://shop.example/products/123",
            RenderingType::Tier15,
            true,
            t0,
        );
        let p_shop = pred
            .predict("https://shop.example/products/456", t0 + 1)
            .expect("tier15 prediction");
        assert_eq!(p_shop.rendering_type, RenderingType::Tier15);

        // Stale entries decay cleanly below min_confidence after ~1 half-life (1800s)
        // and expire completely at max_ttl_secs.
        assert!(pred
            .predict("https://site.example/app/settings", t0 + 3_600)
            .is_none());
        assert_eq!(pred.prune_stale(t0 + 90_000), 3);
        assert_eq!(pred.entry_count(), 0);
    }

    #[test]
    #[ignore]
    fn bench_l7_05_rendering_type_predictor() {
        const N: usize = 100_000;
        let t0 = 1_700_000_000u64;
        let urls: Vec<String> = (0..256)
            .map(|i| {
                format!(
                    "https://site-{}.example.test/seg-{}/page-{}",
                    i % 32,
                    i % 8,
                    i
                )
            })
            .collect();

        // Build zero-alloc RenderingTypePredictor AND a baseline allocating HashMap<(String, String), RenderingTypeEntry>.
        let mut pred = RenderingTypePredictor::default();
        let mut naive_map: HashMap<(String, String), RenderingTypeEntry> = HashMap::new();
        for (i, u) in urls.iter().enumerate() {
            let rt = RenderingType::ALL[i % RenderingType::COUNT];
            pred.record(u, rt, true, t0);
            let (h, s) = extract_host_and_first_segment(u);
            let mut entry = RenderingTypeEntry::default();
            entry.scores[rt.index()] = 0.75;
            entry.observations = 1;
            entry.last_updated_secs = t0;
            naive_map.insert((h.into_owned(), s.to_owned()), entry);
        }

        // Before (allocating tuple key lookup + identical decay & best-tier scoring)
        let hl = pred.config.stale_half_life_secs.max(1) as f64;
        let t_before = Instant::now();
        let mut acc_before = 0usize;
        for i in 0..N {
            let u = &urls[i & 255];
            let now = t0 + (i as u64 % 30);
            let (h, s) = extract_host_and_first_segment(u);
            if let Some(entry) = naive_map.get(&(h.into_owned(), s.to_owned())) {
                let age = now.saturating_sub(entry.last_updated_secs);
                let decay = if age == 0 {
                    1.0
                } else {
                    (-(age as f64) / hl).exp2()
                };
                let mut best_idx = 0usize;
                let mut raw_best = 0.0f64;
                for rt in RenderingType::ALL {
                    let score = entry.scores[rt.index()];
                    if score > raw_best {
                        raw_best = score;
                        best_idx = rt.index();
                    }
                }
                if raw_best * decay >= pred.config.min_confidence {
                    acc_before = acc_before.wrapping_add(best_idx);
                }
            }
        }
        black_box(acc_before);
        let before_elapsed = t_before.elapsed();

        // After (zero-alloc RenderingTypePredictor::predict)
        let t_after = Instant::now();
        let mut acc_after = 0usize;
        for i in 0..N {
            let u = &urls[i & 255];
            if let Some(p) = pred.predict(u, t0 + (i as u64 % 30)) {
                acc_after = acc_after.wrapping_add(p.rendering_type.index());
            }
        }
        black_box(acc_after);
        let after_elapsed = t_after.elapsed();

        let before_ns = before_elapsed.as_nanos() as f64 / N as f64;
        let after_ns = after_elapsed.as_nanos() as f64 / N as f64;
        println!(
            "\nBENCH RenderingTypePredictor (N = {N}): before(alloc) = {:.1} ns/op ({:.3} ms) | after(zero-alloc) = {:.1} ns/op ({:.3} ms) | speedup = {:.2}x",
            before_ns,
            before_elapsed.as_secs_f64() * 1_000.0,
            after_ns,
            after_elapsed.as_secs_f64() * 1_000.0,
            before_ns / after_ns.max(0.1),
        );
    }
}
