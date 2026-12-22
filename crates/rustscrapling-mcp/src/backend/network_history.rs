//! The network records a session keeps, within its limits.

use super::*;

pub(super) struct NetworkEntry {
    pub(super) id: u64,
    pub(super) record: NetworkRecord,
}

pub(super) struct NetworkHistory {
    pub(super) entries: VecDeque<NetworkEntry>,
    next_id: u64,
    pub(super) body_bytes: usize,
    pub(super) dropped_count: u64,
}

impl Default for NetworkHistory {
    fn default() -> Self {
        Self {
            entries: VecDeque::new(),
            next_id: 1,
            body_bytes: 0,
            dropped_count: 0,
        }
    }
}

impl NetworkHistory {
    pub(super) fn append(
        &mut self,
        records: impl IntoIterator<Item = NetworkRecord>,
    ) -> Result<(), BackendError> {
        for mut record in records {
            let id = self.next_id;
            if id > MAX_SAFE_NETWORK_ID {
                return Err(BackendError::new(
                    "network_id_exhausted",
                    "Network request IDs exhausted",
                ));
            }
            self.next_id += 1;
            // BrowserPage is the redaction boundary. Do not persist larger bodies
            // even if a future producer relaxes its own per-record limit.
            if record
                .body
                .as_ref()
                .is_some_and(|body| body.len() > MAX_NETWORK_BODY_BYTES)
            {
                record.body = None;
            }
            let bytes = record.body.as_ref().map_or(0, String::len);
            while self.entries.len() >= MAX_NETWORK_RECORDS
                || self.body_bytes.saturating_add(bytes) > MAX_NETWORK_TOTAL_BODY_BYTES
            {
                self.evict_oldest();
            }
            self.body_bytes += bytes;
            self.entries.push_back(NetworkEntry { id, record });
        }
        Ok(())
    }

    fn evict_oldest(&mut self) {
        if let Some(entry) = self.entries.pop_front() {
            self.body_bytes -= entry.record.body.as_ref().map_or(0, String::len);
            self.dropped_count += 1;
        }
    }

    pub(super) fn get(&self, id: u64) -> Option<&NetworkRecord> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| &entry.record)
    }
}
