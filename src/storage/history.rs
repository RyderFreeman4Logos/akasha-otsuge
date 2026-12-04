use super::{
    RecordKey, Result, Revision, SEQUENCE, Storage, StorageError, check_id, number, read_revision,
    sequence,
};
use surrealkv::LSMIterator;

/// Fully examined (exclusive lower, inclusive upper] ranges containing no active
/// membership at one immutable scope/read point. The empty lower key means start.
#[derive(Default)]
pub(crate) struct EmptyStateRanges {
    query: String,
    spans: Vec<(String, String)>,
}

impl EmptyStateRanges {
    pub(crate) fn through(&self, query: &str, after: Option<&str>) -> Option<&str> {
        if self.query != query {
            return None;
        }
        let after = after.unwrap_or_default();
        let index = self.spans.partition_point(|(_, end)| end.as_str() <= after);
        let (start, end) = self.spans.get(index)?;
        (start.as_str() <= after).then_some(end)
    }

    pub(crate) fn record(&mut self, query: &str, after: Option<&str>, through: &str) {
        // State membership IDs have a fixed length. One store retains at most 128 pairs.
        const MAX_SPANS: usize = 128;
        if self.query != query {
            query.clone_into(&mut self.query);
            self.spans.clear();
        }
        let lower = after.unwrap_or_default();
        let left = self.spans.partition_point(|(_, end)| end.as_str() < lower);
        let right = self
            .spans
            .partition_point(|(start, _)| start.as_str() <= through);
        if left == right && self.spans.len() == MAX_SPANS {
            return;
        }
        let range = if left == right {
            (lower.to_owned(), through.to_owned())
        } else {
            (
                lower.min(&self.spans[left].0).to_owned(),
                through.max(&self.spans[right - 1].1).to_owned(),
            )
        };
        self.spans.splice(left..right, [range]);
    }
}

impl RecordKey {
    pub(crate) fn check_head_cursor(&self, end: &Self, after: &str) -> Result<()> {
        if after.len() != self.id.len() || after < self.id.as_str() || after >= end.id.as_str() {
            return Err(StorageError::new("INVALID_CURSOR"));
        }
        Ok(())
    }
}

impl Storage {
    pub(crate) async fn read_state_ranges<T>(
        &self,
        read: impl FnOnce(&mut EmptyStateRanges) -> Result<T>,
    ) -> Result<T> {
        let mut ranges = self.writer.lock().await;
        read(&mut ranges)
    }

    pub(crate) fn check_point(&self, at: u64) -> Result<()> {
        if at > i64::MAX as u64 || at > self.sequence()? {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        Ok(())
    }

    pub fn recorded_at_ms(&self, seq: u64) -> Result<u64> {
        self.check_point(seq)?;
        if seq == 0 {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        sequence(
            self.tree
                .begin()?
                .get(format!("clock/{seq:020}").as_bytes())?,
        )
    }

    fn keys(&self, start: Vec<u8>, end: Vec<u8>, limit: usize) -> Result<Vec<Vec<u8>>> {
        if limit == 0 || limit > 64 || start >= end {
            return Err(StorageError::new("INVALID_PAGE"));
        }
        let tx = self.tree.begin()?;
        let mut iter = tx.range(start, end)?;
        iter.seek_first()?;
        let mut keys = Vec::new();
        while iter.valid() && keys.len() <= limit {
            keys.push(iter.key().user_key().to_vec());
            if keys.len() > limit {
                break;
            }
            iter.next()?;
        }
        Ok(keys)
    }

    pub(crate) fn head_keys(
        &self,
        start: &RecordKey,
        end: &RecordKey,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RecordKey>> {
        check_id(&start.id)?;
        check_id(&end.id)?;
        if start.kind != end.kind || start.id.len() != end.id.len() || start.id >= end.id {
            return Err(StorageError::new("INVALID_PAGE"));
        }
        let lower = if let Some(after) = after {
            start.check_head_cursor(end, after)?;
            let mut bytes = RecordKey {
                kind: start.kind.clone(),
                id: after.into(),
            }
            .head()
            .into_bytes();
            bytes.push(0);
            bytes
        } else {
            start.head().into_bytes()
        };
        let prefix_len = start.head().len() - start.id.len();
        self.keys(lower, end.head().into_bytes(), limit)?
            .into_iter()
            .map(|key| {
                let suffix = key
                    .get(prefix_len..)
                    .ok_or_else(|| StorageError::new("STORAGE_CORRUPT"))?;
                let id = std::str::from_utf8(suffix)
                    .map_err(|_| StorageError::new("STORAGE_CORRUPT"))?;
                if id.len() != start.id.len() {
                    return Err(StorageError::new("STORAGE_CORRUPT"));
                }
                Ok(RecordKey {
                    kind: start.kind.clone(),
                    id: id.into(),
                })
            })
            .collect()
    }

    pub(crate) fn revision_seqs(
        &self,
        key: &RecordKey,
        from: u64,
        to: u64,
        after: Option<u64>,
        limit: usize,
    ) -> Result<Vec<u64>> {
        check_id(&key.id)?;
        self.check_point(to)?;
        if from == 0 || from > to {
            return Err(StorageError::new("INVALID_PAGE"));
        }
        if after.is_some_and(|v| v < from || v >= to) {
            return Err(StorageError::new("INVALID_CURSOR"));
        }
        let start = after.map_or(from, |v| v + 1);
        let prefix_len = key.revision(0).len() - 20;
        self.keys(
            key.revision(start).into_bytes(),
            key.revision(to + 1).into_bytes(),
            limit,
        )?
        .into_iter()
        .map(|bytes| {
            let suffix = bytes
                .get(prefix_len..)
                .ok_or_else(|| StorageError::new("STORAGE_CORRUPT"))?;
            if suffix.len() != 20 || !suffix.iter().all(u8::is_ascii_digit) {
                return Err(StorageError::new("STORAGE_CORRUPT"));
            }
            std::str::from_utf8(suffix)
                .ok()
                .and_then(|v| v.parse().ok())
                .ok_or_else(|| StorageError::new("STORAGE_CORRUPT"))
        })
        .collect()
    }

    /// Read the version known at a durable application commit point, including after restart.
    pub fn at(&self, key: &RecordKey, at: u64) -> Result<Option<Revision>> {
        check_id(&key.id)?;
        let tx = self.tree.begin()?;
        if at > i64::MAX as u64 || at > sequence(tx.get(SEQUENCE)?)? {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        let seq = number(tx.get_at(key.head().as_bytes(), at + 1)?)?;
        if seq == 0 {
            return Ok(None);
        }
        if seq > at {
            return Err(StorageError::new("STORAGE_CORRUPT"));
        }
        read_revision(&tx, key, seq)?
            .map(Some)
            .ok_or_else(|| StorageError::new("STORAGE_CORRUPT"))
    }
}

#[cfg(test)]
mod tests {
    use super::EmptyStateRanges;

    #[test]
    fn empty_state_ranges_merge_only_proven_positions_and_stay_bounded() {
        let mut cache = EmptyStateRanges::default();
        cache.record("a", Some("b"), "f");
        cache.record("a", Some("h"), "m");
        assert_eq!(cache.through("a", None), None);
        assert_eq!(cache.through("a", Some("b")), Some("f"));
        assert_eq!(cache.through("a", Some("f")), None);
        assert_eq!(cache.through("a", Some("g")), None);
        assert_eq!(cache.through("b", Some("i")), None);
        cache.record("a", Some("e"), "h");
        assert_eq!(cache.through("a", Some("f")), Some("m"));
        assert_eq!(cache.through("a", Some("m")), None);

        for i in 0..129 {
            cache.record(
                "b",
                Some(&format!("{:04}", i * 2)),
                &format!("{:04}", i * 2 + 1),
            );
        }
        assert_eq!(cache.spans.len(), 128);
        assert_eq!(cache.through("a", Some("b")), None);
        assert_eq!(cache.through("b", Some("0256")), None);
        cache.record("b", None, "0257");
        assert_eq!(cache.spans.len(), 1);
        assert_eq!(cache.through("b", Some("0256")), Some("0257"));
    }
}
