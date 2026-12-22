//! CLI HTTP acquisition and structured content output (Plan 6.1, 7.1).
//! Browser/auto commands use the separate fetch policy when it is connected;
//! this module never reports an unattempted browser or HTTP/3 connection.

mod daemon_bridge;
mod execute;
mod media_fastpath;

pub(crate) use daemon_bridge::daemon_compatible;
pub(crate) use execute::{
    fetch_request_document_with_rate_limiter, fetch_tier_document_with_rate_limiter,
};
pub use execute::{run_markdown, run_request, run_tier};

#[cfg(test)]
use execute::{
    auto_http_fast_path_eligible, available_backends_for_options, classify_auto_http_response,
    global_handoff_jar, handoff_jar_eligible, harvest_handoff_cookies, has_waf_or_bot_wall_markers,
    is_clearance_cookie_name, is_post_escalation_bot_wall, plan_backend_selection_with_ledger,
    select_browser_engine_order, AutoHttpEscalation, BrowserEngineOrder,
};
#[cfg(test)]
use rustscrapling_browser::InitScript;
#[cfg(test)]
use rustscrapling_extract::PdfError;
#[cfg(test)]
use rustscrapling_fetch::{FetchError, FetchErrorKind, FetchTier, Persona};
#[cfg(test)]
use rustscrapling_request::format::*;
#[cfg(test)]
use rustscrapling_request::options::*;
#[cfg(test)]
use rustscrapling_request::{OutputFormat, RequestOptions};
#[cfg(test)]
use serde_json::{json, Value};
#[cfg(test)]
use std::time::Duration;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod wiring_tests {
    use super::*;
    use clap::Parser;

    #[derive(Parser)]
    struct Wrapper {
        #[command(flatten)]
        opts: RequestOptions,
    }

    #[test]
    fn compose_browser_init_script_prepends_persona_before_user_script() {
        let persona = Persona::load("chrome_mac_ja").expect("builtin persona");
        let user = InitScript::from_source("window.__userMarker = 42;");

        let only_persona = compose_browser_init_script(Some(&persona), None)
            .expect("persona init script should be produced");
        assert!(only_persona.source().contains("navigator"));
        assert!(only_persona.source().contains("ja-JP"));

        let combined = compose_browser_init_script(Some(&persona), Some(user.clone()))
            .expect("combined init script");
        let persona_pos = combined
            .source()
            .find("Object.defineProperty(navigator, 'language'")
            .expect("persona override present");
        let user_pos = combined
            .source()
            .find("window.__userMarker = 42;")
            .expect("user script present");
        assert!(
            persona_pos < user_pos,
            "persona init script must run before user --init-script"
        );

        let only_user = compose_browser_init_script(None, Some(user))
            .expect("user script preserved without persona");
        assert_eq!(only_user.source(), "window.__userMarker = 42;");
        assert!(compose_browser_init_script(None, None).is_none());
    }

    #[test]
    fn browser_lane_fingerprint_activates_for_vault_resolved_persona() {
        let plain = Wrapper::parse_from(["test"]);
        let persona = Persona::load("chrome_mac_ja").expect("builtin persona");
        let fp = resolve_fingerprint_with_persona(&plain.opts, Some(&persona));

        // Without persona_active (and no CLI flags), no override is emitted.
        assert!(browser_lane_fingerprint_with_persona(&plain.opts, false, &fp).is_none());
        // With persona resolved via --vault-profile, CDP fingerprint override is populated.
        let resolved = browser_lane_fingerprint_with_persona(&plain.opts, true, &fp)
            .expect("vault-resolved persona must populate BrowserLaneOptions::fingerprint");
        assert_eq!(resolved.timezone, fp.timezone);
        assert_eq!(resolved.locale, fp.locale);
    }

    #[test]
    fn daemon_compatible_rejects_custom_distill_dir_flag_and_env() {
        let plain = Wrapper::parse_from(["test"]);
        let prev = std::env::var_os(rustscrapling_fetch::DISTILL_DIR_ENV);
        // SAFETY: serialized within this test; restored immediately after check.
        std::env::set_var(rustscrapling_fetch::DISTILL_DIR_ENV, "/tmp/custom-distill");
        let compat_with_env = daemon_compatible(&plain.opts);
        match prev {
            Some(v) => std::env::set_var(rustscrapling_fetch::DISTILL_DIR_ENV, v),
            None => std::env::remove_var(rustscrapling_fetch::DISTILL_DIR_ENV),
        }
        assert!(
            !compat_with_env,
            "RUSTSCRAPLING_DISTILL_DIR must bypass daemon routing"
        );

        let flagged = Wrapper::parse_from(["test", "--distill-dir", "/tmp/custom-distill"]);
        assert!(!daemon_compatible(&flagged.opts));
    }
}
