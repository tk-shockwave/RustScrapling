use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use rustscrapling_http::HttpClient;
use serde_json::{json, Map, Value};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;
use url::Url;

use super::http_and_nitter::*;
use super::parsers::*;
use super::yahoo_realtime::*;
use super::*;
use crate::common::{
    atomic_write_bytes, global_mirror_breaker, now_unix_secs as now_epoch_secs, typed_error,
    SourceErrorKind,
};

mod comments;
mod profile;
mod ranking;
mod read;
mod search;
mod trends;

pub(super) use comments::*;
pub(super) use profile::*;
pub use ranking::*;
pub use read::*;
pub use search::*;
pub(super) use trends::*;

const HYDRATION_CONCURRENCY: usize = 10;
const STATUS_CACHE_TTL_SECS: u64 = 30 * 60; // 30 minutes
const STATUS_CACHE_MAX_ENTRIES: usize = 500;

pub(super) fn pick_aggregate_error_kind(attempts: &[ChannelAttempt]) -> &'static str {
    let mut saw_bot_wall = false;
    let mut saw_rate_limited = false;
    let mut saw_forbidden = false;
    let mut saw_schema_drift = false;
    let mut saw_not_found = false;
    let mut saw_transport = false;
    let mut saw_empty = false;

    for a in attempts {
        match a.error_kind.as_deref() {
            Some("bot_wall") | Some("redirect_blocked") => saw_bot_wall = true,
            Some("rate_limited") => saw_rate_limited = true,
            Some("forbidden") => saw_forbidden = true,
            Some("schema_drift") | Some("parse_error") => saw_schema_drift = true,
            Some("not_found") => saw_not_found = true,
            Some("transport") | Some("upstream_error") => saw_transport = true,
            Some("empty") => saw_empty = true,
            _ => {}
        }
    }

    if saw_bot_wall {
        ChannelFailureKind::BotWall.cli_error_kind()
    } else if saw_rate_limited {
        ChannelFailureKind::RateLimited.cli_error_kind()
    } else if saw_forbidden {
        ChannelFailureKind::Forbidden.cli_error_kind()
    } else if saw_schema_drift {
        ChannelFailureKind::SchemaDrift.cli_error_kind()
    } else if saw_transport {
        ChannelFailureKind::Transport.cli_error_kind()
    } else if saw_not_found {
        ChannelFailureKind::NotFound.cli_error_kind()
    } else if saw_empty {
        SourceErrorKind::Empty.as_str()
    } else {
        "transport"
    }
}
