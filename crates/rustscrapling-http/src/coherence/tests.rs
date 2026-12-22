
use super::*;

fn hdrs(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

#[test]
fn coherent_desktop_and_mobile_headers_pass() {
    let win_chrome = hdrs(&[
            (
                "User-Agent",
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36",
            ),
            (
                "Sec-CH-UA",
                "\"Chromium\";v=\"149\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"149\"",
            ),
            ("Sec-CH-UA-Platform", "\"Windows\""),
            ("Sec-CH-UA-Mobile", "?0"),
            ("Accept-Language", "en-US,en;q=0.9"),
        ]);
    let r = validate_header_coherence(&win_chrome, Some("en-US"), Some(false));
    assert!(r.ok, "unexpected issues: {:?}", r.issues);

    let android_chrome = hdrs(&[
            (
                "User-Agent",
                "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Mobile Safari/537.36",
            ),
            (
                "Sec-CH-UA",
                "\"Chromium\";v=\"149\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"149\"",
            ),
            ("Sec-CH-UA-Platform", "\"Android\""),
            ("Sec-CH-UA-Mobile", "?1"),
            ("Accept-Language", "ja-JP,ja;q=0.9,en-US;q=0.8,en;q=0.7"),
        ]);
    let r = validate_header_coherence(&android_chrome, Some("ja-JP"), Some(true));
    assert!(r.ok, "unexpected issues: {:?}", r.issues);
}

#[test]
fn catches_version_platform_mobile_and_locale_drift() {
    let drifted = hdrs(&[
            (
                "User-Agent",
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/149.0.0.0 Safari/537.36",
            ),
            (
                "Sec-CH-UA",
                "\"Chromium\";v=\"131\", \"Not:A-Brand\";v=\"24\", \"Google Chrome\";v=\"131\"",
            ),
            ("Sec-CH-UA-Platform", "\"Windows\""),
            ("Sec-CH-UA-Mobile", "?1"),
            ("Accept-Language", "en-US,en;q=0.9"),
        ]);
    let r = validate_header_coherence(&drifted, Some("en-GB"), Some(false));
    assert!(!r.ok);
    assert!(r.has_issue("sec_ch_ua_version_mismatch"));
    assert!(r.has_issue("sec_ch_ua_platform_mismatch"));
    assert!(r.has_issue("sec_ch_ua_mobile_ua_mismatch"));
    assert!(r.has_issue("sec_ch_ua_mobile_viewport_mismatch"));
    assert!(r.has_issue("accept_language_region_mismatch"));
}

#[test]
fn catches_client_hints_leaked_on_firefox_and_safari() {
    let firefox = hdrs(&[
        (
            "User-Agent",
            "Mozilla/5.0 (X11; Linux x86_64; rv:151.0) Gecko/20100101 Firefox/151.0",
        ),
        ("Sec-CH-UA", "\"Chromium\";v=\"149\""),
        ("Accept-Language", "en-US,en;q=0.9"),
    ]);
    let r = validate_header_coherence(&firefox, Some("en-US"), Some(false));
    assert!(!r.ok);
    assert!(r.has_issue("sec_ch_ua_on_non_chromium"));
}

#[test]
fn coherent_profile_derives_matching_headers_for_all_builtin_families() {
    for name in ["chrome", "edge", "firefox", "safari", "opera"] {
        let profile = CoherentFingerprintProfile::from_impersonate(name).unwrap();
        let pairs = profile.to_header_pairs();
        assert!(
            profile
                .check_headers_zero_alloc(pairs.iter().copied())
                .is_ok(),
            "derived profile '{name}' failed self-coherence check: {profile:?}"
        );
        if profile.family.is_chromium() {
            assert!(profile.sec_ch_ua.is_some());
            assert!(profile.sec_ch_ua_platform.is_some());
            assert!(profile.sec_ch_ua_mobile.is_some());
        } else {
            assert!(profile.sec_ch_ua.is_none());
            assert!(profile.sec_ch_ua_platform.is_none());
            assert!(profile.sec_ch_ua_mobile.is_none());
        }
    }
}

#[test]
fn parse_http_date_handles_imf_fixdate() {
    let ts = parse_http_date_unix_secs("Wed, 21 Oct 2026 07:28:00 GMT").unwrap();
    assert_eq!(ts, 1_792_567_680);
}
