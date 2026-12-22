//! Hosts whose WAF keeps refusing the headed window (D-069, D-071).

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// How long a refusal counts, and so how long a resting host gets no window.
pub(crate) const HEADED_REST: Duration = Duration::from_secs(120);

/// A site that mostly serves the window refuses it now and then, so one
/// refusal does not rest the host.
const MAX_REFUSALS: u32 = 2;

#[derive(Default)]
pub(crate) struct HeadedRefusals(Mutex<HashMap<String, (u32, Instant)>>);

impl HeadedRefusals {
    pub(crate) fn refused(&self, host: String) {
        let mut hosts = self.recent();
        let (count, last) = hosts.entry(host).or_insert((0, Instant::now()));
        *count += 1;
        *last = Instant::now();
    }

    pub(crate) fn served(&self, host: &str) {
        self.recent().remove(host);
    }

    pub(crate) fn resting(&self, host: &str) -> bool {
        self.recent()
            .get(host)
            .is_some_and(|(count, _)| *count >= MAX_REFUSALS)
    }

    fn recent(&self) -> MutexGuard<'_, HashMap<String, (u32, Instant)>> {
        let mut hosts = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        hosts.retain(|_, (_, last)| last.elapsed() < HEADED_REST);
        hosts
    }
}

#[cfg(test)]
mod tests {
    use super::HeadedRefusals;

    #[test]
    fn a_host_rests_after_two_refusals_with_no_page_served_between() {
        let refusals = HeadedRefusals::default();
        refusals.refused("a.example".into());
        assert!(!refusals.resting("a.example"));

        refusals.served("a.example");
        refusals.refused("a.example".into());
        assert!(!refusals.resting("a.example"));

        refusals.refused("a.example".into());
        assert!(refusals.resting("a.example"));
        assert!(!refusals.resting("b.example"));
    }
}
