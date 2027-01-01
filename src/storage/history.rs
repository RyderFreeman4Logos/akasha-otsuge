use super::{
    RecordKey, RecordKind, Result, Revision, SEQUENCE, Storage, StorageError, check_id, number,
    read_revision, sequence,
};
use std::collections::BTreeMap;
use surrealkv::{LSMIterator, Transaction};
use tokio::sync::MutexGuard;

#[derive(Default)]
pub(crate) struct ReadState {
    empty: EmptyStateRanges,
    members: StateMembers,
    rules: RuleFreePages,
    pub(crate) verified_spans: crate::domain::VerifiedSpans,
    heads: BTreeMap<RecordKey, Revision>,
    empty_state_heads: Vec<RecordKey>,
    empty_head_range: Option<(RecordKey, RecordKey)>,
    pub(super) invalidations: u64,
    #[cfg(test)]
    head_hits: usize,
    #[cfg(test)]
    job_bytes_cloned: usize,
    bytes: usize,
    times: BTreeMap<u64, u64>,
}

impl ReadState {
    fn cached_head_ref(&mut self, key: &RecordKey, seq: Option<u64>) -> Option<&Revision> {
        let row = self.heads.get(key)?;
        if seq.is_some_and(|seq| seq != row.commit_seq) {
            return None;
        }
        #[cfg(test)]
        {
            self.head_hits += 1;
        }
        Some(row)
    }

    fn cached_head(&mut self, key: &RecordKey, seq: Option<u64>) -> Option<Revision> {
        let row = self.cached_head_ref(key, seq)?.clone();
        #[cfg(test)]
        if key.kind == RecordKind::Job {
            self.job_bytes_cloned += row.content.len();
        }
        Some(row)
    }

    pub(crate) fn cached_revision(&mut self, key: &RecordKey, seq: u64) -> Option<Revision> {
        self.cached_head(key, Some(seq))
    }

    fn charge(row: &Revision) -> usize {
        // Include both copies of the key, the digest and tree/allocator overhead.
        512 + row.key.id.len() + row.key.id.capacity() + row.content.capacity()
    }

    fn remember(&mut self, row: Revision, cap: usize) {
        let charge = Self::charge(&row);
        if charge > cap {
            return;
        }
        if self.bytes + charge > cap {
            self.heads.clear();
            self.bytes = 0;
        }
        self.heads.insert(row.key.clone(), row);
        self.bytes += charge;
    }

    fn remember_poll(&mut self, row: Revision, cap: usize, before: u64) {
        // Another writer or poll may have won while publication or a cold read was finishing.
        if before != u64::MAX && before == self.invalidations && !self.heads.contains_key(&row.key)
        {
            self.remember(row, cap);
        }
    }

    fn remember_empty_state(&mut self, key: &RecordKey, before: u64) {
        if before != u64::MAX
            && before == self.invalidations
            && !self.empty_state_heads.contains(key)
        {
            // Two misses cover alternating polls of the active job and incident lists.
            if self.empty_state_heads.len() == 2 {
                self.empty_state_heads.remove(0);
            }
            self.empty_state_heads.push(key.clone());
        }
    }

    fn remember_empty_head_range(&mut self, start: &RecordKey, end: &RecordKey, before: u64) {
        if before != u64::MAX && before == self.invalidations {
            self.empty_head_range = Some((start.clone(), end.clone()));
        }
    }

    pub(super) fn invalidate(&mut self, key: &RecordKey) {
        self.rules.invalidate(key);
        self.empty_state_heads.retain(|head| head != key);
        self.invalidations = self.invalidations.saturating_add(1);
        // Head keys sort by kind and byte length before the identifier.
        if let Some((start, end)) = &self.empty_head_range
            && key.kind == start.kind
            && key.id.len() == start.id.len()
            && start.id <= key.id
            && key.id < end.id
        {
            self.empty_head_range = None;
        }
        if let Some(old) = self.heads.remove(key) {
            self.bytes -= Self::charge(&old);
        }
    }
}

/// A store-local view valid only while the writer is excluded.
pub(crate) struct CurrentRead<'a> {
    store: &'a Storage,
    state: &'a mut ReadState,
    live: Option<super::RevisionSnapshot>,
    latest: Option<ReadPoint>,
}

impl CurrentRead<'_> {
    pub(crate) fn latest(&mut self) -> Result<&ReadPoint> {
        Ok(match &mut self.latest {
            Some(point) => point,
            slot @ None => slot.insert(self.store.begin_read_point(None, self.live.take())?),
        })
    }

    pub(crate) fn current(&mut self, key: &RecordKey) -> Result<Option<Revision>> {
        self.cached_head(key, |read, key| read.latest()?.get(key))
    }

    pub(crate) fn live_head(
        &mut self,
        key: &RecordKey,
    ) -> Result<(Option<Revision>, &super::RevisionSnapshot)> {
        let snapshot = self.store.revision_snapshot()?;
        let row = self.cached_head(key, |_, key| snapshot.current(key))?;
        Ok((row, self.live.insert(snapshot)))
    }

    pub(crate) fn state_point(&mut self, at: u64) -> Result<ReadPoint> {
        self.store.begin_read_point(Some(at), self.live.take())
    }

    fn cached_head(
        &mut self,
        key: &RecordKey,
        load: impl FnOnce(&mut Self, &RecordKey) -> Result<Option<Revision>>,
    ) -> Result<Option<Revision>> {
        if let Some(row) = self.state.cached_head(key, None) {
            return Ok(Some(row));
        }
        let Some(row) = load(self, key)? else {
            return Ok(None);
        };
        let cap = super::head_cache_mib(self.store.budget_mib()) * super::MIB;
        self.state.remember(row.clone(), cap);
        Ok(Some(row))
    }

    pub(crate) fn state_ranges(
        &mut self,
    ) -> (&mut EmptyStateRanges, &mut StateMembers, &mut RuleFreePages) {
        (
            &mut self.state.empty,
            &mut self.state.members,
            &mut self.state.rules,
        )
    }

    pub(crate) fn recorded_at_ms(&mut self, seq: u64) -> Result<u64> {
        if let Some(time) = self.state.times.get(&seq) {
            return Ok(*time);
        }
        let time = self.latest()?.recorded_at_ms(seq)?;
        if self.state.times.len() >= 2048 {
            self.state.times.clear();
        }
        self.state.times.insert(seq, time);
        Ok(time)
    }
}

/// The first verified page per scope. No memory contents or grants are retained.
#[derive(Default)]
pub(crate) struct RuleFreePages {
    pub(crate) since: Option<u64>,
    pages: BTreeMap<String, RuleFreePage>,
}

struct RuleFreePage {
    budget: (usize, usize),
    keys: Vec<String>,
    examined: usize,
    more: bool,
}

impl RuleFreePages {
    fn invalidate(&mut self, key: &RecordKey) {
        if key.kind == RecordKind::State && key.id.starts_with(RecordKey::SCOPE_PREFIX) {
            // A new member can sort before the first checked key.
            self.pages.retain(|prefix, _| !key.id.starts_with(prefix));
        } else {
            let digest;
            let member = if key.kind == RecordKind::Memory {
                digest = super::hash(key.id.as_bytes());
                digest.as_str()
            } else if key.kind == RecordKind::State
                && let Some(id) = key.id.strip_prefix(RecordKey::ADOPTION_PREFIX)
            {
                id
            } else {
                return;
            };
            self.pages
                .retain(|_, page| !page.keys.iter().any(|id| id.ends_with(member)));
        }
        self.since = None;
    }

    pub(crate) fn page(
        &self,
        prefix: &str,
        budget: (usize, usize),
    ) -> Option<(usize, Option<&str>)> {
        let page = self
            .pages
            .get(prefix)
            .filter(|page| page.budget == budget)?;
        Some((
            page.examined,
            if page.more {
                Some(page.keys.get(..page.examined)?.last()?.as_str())
            } else {
                None
            },
        ))
    }

    pub(crate) fn record(
        &mut self,
        prefix: String,
        budget: (usize, usize),
        keys: &[(RecordKey, bool)],
        examined: usize,
    ) {
        if self.pages.len() >= 16 && !self.pages.contains_key(&prefix) {
            self.pages.pop_first();
        }
        let more = examined < keys.len();
        // Watch the first member that exceeded the byte budget without advancing past it.
        let keys = keys
            .iter()
            .take((examined + 1).min(budget.0))
            .map(|(key, _)| key.id.clone())
            .collect();
        self.pages.insert(
            prefix,
            RuleFreePage {
                budget,
                keys,
                examined,
                more,
            },
        );
    }
}

/// Active keys in a contiguous prefix of one fixed scope and commit.
#[derive(Default)]
pub(crate) struct StateMembers {
    query: String,
    next: Option<String>,
    keys: Vec<RecordKey>,
}

impl StateMembers {
    pub(crate) fn page(
        &self,
        query: &str,
        after: Option<&str>,
        limit: usize,
    ) -> Option<Vec<RecordKey>> {
        if self.query != query {
            return None;
        }
        let start = self
            .keys
            .partition_point(|key| key.id.as_str() <= after.unwrap_or_default());
        let remaining = &self.keys[start..];
        // Without lookahead an unfinished scan would report a false end.
        if self.next.is_some() && remaining.len() <= limit {
            return None;
        }
        Some(remaining.iter().take(limit + 1).cloned().collect())
    }

    pub(crate) fn record(
        &mut self,
        query: &str,
        after: Option<&str>,
        mut active: &[&RecordKey],
        next: Option<&str>,
    ) {
        if self.query == query {
            let Some(through) = self.next.as_deref() else {
                return;
            };
            // Only a page spanning the last examined key can extend the prefix.
            if after.is_some_and(|id| id > through) || next.is_some_and(|id| id <= through) {
                return;
            }
            active = &active[active.partition_point(|key| key.id.as_str() <= through)..];
        } else if after.is_none() {
            query.clone_into(&mut self.query);
            self.keys.clear();
        } else {
            return;
        }
        if self.keys.len() + active.len() > 128 {
            *self = Self::default();
            return;
        }
        self.keys.extend(active.iter().copied().cloned());
        self.next = next.map(str::to_owned);
    }
}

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
    pub(crate) const SCOPE_PREFIX: &str = "scope/";
    pub(crate) const ADOPTION_PREFIX: &str = "adoption/";

    fn head_range(&self, end: &Self, after: Option<&str>) -> Result<(Vec<u8>, Vec<u8>)> {
        check_id(&self.id)?;
        check_id(&end.id)?;
        if self.kind != end.kind || self.id.len() != end.id.len() || self.id >= end.id {
            return Err(StorageError::new("INVALID_PAGE"));
        }
        let lower = if let Some(after) = after {
            self.check_head_cursor(end, after)?;
            let mut bytes = RecordKey {
                kind: self.kind.clone(),
                id: after.into(),
            }
            .head()
            .into_bytes();
            bytes.push(0);
            bytes
        } else {
            self.head().into_bytes()
        };
        Ok((lower, end.head().into_bytes()))
    }

    fn decode_head(&self, key: &[u8], prefix_len: usize) -> Result<Self> {
        let suffix = key
            .get(prefix_len..)
            .ok_or_else(|| StorageError::new("STORAGE_CORRUPT"))?;
        let id = std::str::from_utf8(suffix).map_err(|_| StorageError::new("STORAGE_CORRUPT"))?;
        if id.len() != self.id.len() {
            return Err(StorageError::new("STORAGE_CORRUPT"));
        }
        Ok(Self {
            kind: self.kind.clone(),
            id: id.into(),
        })
    }

    pub(crate) fn check_head_cursor(&self, end: &Self, after: &str) -> Result<()> {
        if after.len() != self.id.len() || after < self.id.as_str() || after >= end.id.as_str() {
            return Err(StorageError::new("INVALID_CURSOR"));
        }
        Ok(())
    }
}

type HeadResult = Result<Option<Revision>>;

impl Storage {
    #[cfg(test)]
    pub(crate) async fn head_hits(&self) -> usize {
        self.read_state.lock().await.head_hits
    }

    #[cfg(test)]
    pub(crate) async fn job_bytes_cloned(&self) -> usize {
        self.read_state.lock().await.job_bytes_cloned
    }

    fn try_poll_state(&self) -> Option<(MutexGuard<'_, ()>, MutexGuard<'_, ReadState>)> {
        let lease = self.writer.try_lock().ok()?;
        let state = self.read_state.try_lock().ok()?;
        self.tree.can_cache_poll().then_some((lease, state))
    }

    fn poll_revision(&self, tx: &Transaction, key: &RecordKey, seq: u64) -> HeadResult {
        if seq != 0
            && let Ok(mut state) = self.read_state.try_lock()
            && let Some(row) = state.cached_revision(key, seq)
        {
            return Ok(Some(row));
        }
        Self::current_in(tx, key, seq)
    }

    /// Use a single snapshot even if a writer starts or finishes during the scan.
    pub(crate) fn poll_heads_at(
        &self,
        at: Option<u64>,
    ) -> Result<(u64, impl Fn(&RecordKey) -> HeadResult + '_)> {
        let point = self.begin_read_point(at, None)?;
        Ok((point.at, move |key: &RecordKey| {
            check_id(&key.id)?;
            self.poll_revision(&point.tx, key, point.head_seq(key)?)
        }))
    }

    pub(crate) fn current_for_poll(&self, key: &RecordKey) -> HeadResult {
        self.poll_heads()(key)
    }

    /// Check a publication and read its companion head at the same sequence.
    pub(crate) fn poll_after_check(
        &self,
        key: &RecordKey,
        check: impl FnOnce(&ReadPoint) -> Result<()>,
    ) -> HeadResult {
        let before = self.try_poll_state().map(|(_, state)| state.invalidations);
        let point = self.latest_read_point()?;
        check(&point)?;
        let row = point.get(key)?;
        if let Some(before) = before
            && row.is_some()
        {
            self.cache_poll(row.iter().cloned(), before);
        }
        Ok(row)
    }

    pub(super) fn cache_poll(&self, rows: impl Iterator<Item = Revision>, before: u64) {
        if let Some((_lease, mut state)) = self.try_poll_state() {
            let cap = super::head_cache_mib(self.budget_mib()) * super::MIB;
            for row in rows {
                state.remember_poll(row, cap, before);
            }
        }
    }

    // Only an idle writer permits comparing the current head without a snapshot.
    pub(crate) fn cached_poll_matches(&self, key: &RecordKey, seq: u64, digest: &str) -> bool {
        let Some((_lease, mut state)) = self.try_poll_state() else {
            return false;
        };
        state
            .cached_head_ref(key, Some(seq))
            .is_some_and(|row| row.content_sha256 == digest)
    }

    /// Poll a bounded group of heads whose updates the caller excludes for this scan.
    /// Reuse a snapshot only while the writer is busy. Never cache those rows.
    pub(crate) fn poll_heads(&self) -> impl FnMut(&RecordKey) -> HeadResult + '_ {
        let mut snapshot = None;
        move |key| self.poll_head(key, &mut snapshot)
    }

    /// Never carry the snapshot of an earlier poll into a new permission check.
    pub(crate) fn poll_with_snapshot(
        &self,
        key: &RecordKey,
    ) -> Result<(Option<Revision>, Option<super::RevisionSnapshot>)> {
        let mut snapshot = None;
        let row = self.poll_head(key, &mut snapshot)?;
        Ok((row, snapshot))
    }

    fn poll_head(
        &self,
        key: &RecordKey,
        snapshot: &mut Option<super::RevisionSnapshot>,
    ) -> HeadResult {
        let before = {
            let Some((_lease, mut state)) = self.try_poll_state() else {
                let read = match snapshot {
                    Some(read) => read,
                    None => snapshot.insert(self.revision_snapshot()?),
                };
                return self.poll_revision(&read.0, key, read.head_seq(key)?);
            };
            *snapshot = None;
            if state.empty_state_heads.contains(key) {
                return Ok(None);
            }
            if let Some(row) = state.cached_head(key, None) {
                return Ok(Some(row));
            }
            state.invalidations
        };
        // A cold read must not hold up writers. Only cache it if no commit intervened.
        let row = self.current(key)?;
        if row.is_none()
            && key.kind == RecordKind::State
            && let Some((_lease, mut state)) = self.try_poll_state()
        {
            state.remember_empty_state(key, before);
        } else if row.is_some() {
            self.cache_poll(row.iter().cloned(), before);
        }
        Ok(row)
    }

    pub(crate) async fn read_current<T>(
        &self,
        read: impl FnOnce(CurrentRead<'_>) -> Result<T>,
    ) -> Result<T> {
        let _writer = self.writer.lock().await;
        let mut state = self.read_state.lock().await;
        // Do not populate a head before an interrupted commit has reconciled.
        self.tree.ready_for_commit()?;
        read(CurrentRead {
            store: self,
            state: &mut state,
            live: None,
            latest: None,
        })
    }

    pub(crate) fn check_point(&self, at: u64) -> Result<()> {
        if at > i64::MAX as u64 || at > self.sequence()? {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        Ok(())
    }

    pub fn recorded_at_ms(&self, seq: u64) -> Result<u64> {
        self.read_point(seq)?.recorded_at_ms(seq)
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
        let (lower, upper) = start.head_range(end, after)?;
        let prefix_len = start.head().len() - start.id.len();
        self.keys(lower, upper, limit)?
            .into_iter()
            .map(|key| start.decode_head(&key, prefix_len))
            .collect()
    }

    /// Reuse one proven empty range for repeated inbox polls. A cursor only
    /// proves its suffix empty, so always scan paginated requests normally.
    pub(crate) fn poll_head_keys(
        &self,
        start: &RecordKey,
        end: &RecordKey,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<RecordKey>> {
        let before = if after.is_none()
            && (1..=64).contains(&limit)
            && let Some((_lease, state)) = self.try_poll_state()
        {
            if let Some((lower, upper)) = &state.empty_head_range
                && lower == start
                && upper == end
            {
                return Ok(Vec::new());
            }
            Some(state.invalidations)
        } else {
            None
        };
        let keys = self.head_keys(start, end, after, limit)?;
        if keys.is_empty()
            && let Some(before) = before
            && let Some((_lease, mut state)) = self.try_poll_state()
        {
            state.remember_empty_head_range(start, end, before);
        }
        Ok(keys)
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
        self.read_point(at)?.lookup(key)
    }

    pub(crate) fn read_point(&self, at: u64) -> Result<ReadPoint> {
        self.begin_read_point(Some(at), None)
    }

    pub(crate) fn latest_read_point(&self) -> Result<ReadPoint> {
        self.begin_read_point(None, None)
    }

    fn begin_read_point(
        &self,
        at: Option<u64>,
        live: Option<super::RevisionSnapshot>,
    ) -> Result<ReadPoint> {
        if at.is_some_and(|seq| seq > i64::MAX as u64) {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        // Validate the requested point only after checking the live grant.
        let (tx, validated_at_seq) = if let Some(snapshot) = live {
            let seq = snapshot.sequence()?;
            (snapshot.0, seq)
        } else {
            self.tree.begin_with_sequence()?
        };
        ReadPoint::new(tx, validated_at_seq, at)
    }
}

/// One validated snapshot for a bounded read at a fixed commit point.
pub(crate) struct ReadPoint {
    tx: Transaction,
    at: u64,
    pub(crate) validated_at_seq: u64,
}

impl ReadPoint {
    pub(super) fn for_update(mut tx: Transaction) -> Result<Self> {
        let seq = sequence(tx.get_for_update(SEQUENCE)?)?;
        Self::new(tx, seq, None)
    }

    pub(super) fn new(tx: Transaction, validated_at_seq: u64, at: Option<u64>) -> Result<Self> {
        let at = at.unwrap_or(validated_at_seq);
        if at > validated_at_seq || at > i64::MAX as u64 {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        Ok(ReadPoint {
            tx,
            at,
            validated_at_seq,
        })
    }

    pub(super) fn into_transaction(self) -> Transaction {
        self.tx
    }

    fn check_seq(&self, seq: u64) -> Result<()> {
        if seq == 0 || seq > self.at {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        Ok(())
    }

    pub(crate) fn recorded_at_ms(&self, seq: u64) -> Result<u64> {
        self.check_seq(seq)?;
        sequence(self.tx.get(format!("clock/{seq:020}").as_bytes())?)
    }

    pub(crate) fn revision(&self, key: &RecordKey, seq: u64) -> Result<Option<Revision>> {
        check_id(&key.id)?;
        self.check_seq(seq)?;
        read_revision(&self.tx, key, seq)
    }

    pub(crate) fn head_keys_at(
        &self,
        start: &RecordKey,
        end: &RecordKey,
        after: Option<&str>,
        limit: usize,
    ) -> Result<Vec<(RecordKey, bool)>> {
        let (lower, upper) = start.head_range(end, after)?;
        if !(1..=64).contains(&limit) {
            return Err(StorageError::new("INVALID_PAGE"));
        }
        let prefix_len = start.head().len() - start.id.len();
        self.tx
            .range_key_hints_at(lower, upper, self.at + 1, limit + 1)?
            .into_iter()
            .map(|(key, possible)| Ok((start.decode_head(&key, prefix_len)?, possible)))
            .collect()
    }

    pub(crate) fn get(&self, key: &RecordKey) -> Result<Option<Revision>> {
        check_id(&key.id)?;
        self.lookup(key)
    }

    fn lookup(&self, key: &RecordKey) -> Result<Option<Revision>> {
        Storage::current_in(&self.tx, key, self.head_seq(key)?)
    }

    pub(crate) fn get_at(&self, key: &RecordKey, at: u64) -> Result<Option<Revision>> {
        check_id(&key.id)?;
        if at > self.at {
            return Err(StorageError::new("INVALID_READ_POINT"));
        }
        Storage::current_in(&self.tx, key, self.head_seq_at(key, at)?)
    }

    fn head_seq(&self, key: &RecordKey) -> Result<u64> {
        self.head_seq_at(key, self.at)
    }

    fn head_seq_at(&self, key: &RecordKey, at: u64) -> Result<u64> {
        let head = key.head();
        // The sequence and the head must come from the same transaction.
        let seq = number(if at == self.validated_at_seq {
            self.tx.get(head.as_bytes())?
        } else {
            self.tx.get_at(head.as_bytes(), at + 1)?
        })?;
        if seq > at {
            return Err(StorageError::new("STORAGE_CORRUPT"));
        }
        Ok(seq)
    }
}

#[cfg(test)]
mod tests {
    use super::{EmptyStateRanges, ReadState, StateMembers};
    use crate::storage::{RecordKey, RecordKind, Revision, head_cache_mib};

    #[test]
    fn bounded_heads_skip_oversize_and_release_invalidated_entries() {
        assert_eq!((head_cache_mib(2047), head_cache_mib(2048)), (2, 16));
        let mut state = ReadState::default();
        let mut row = Revision {
            key: RecordKey {
                kind: RecordKind::Memory,
                id: "a".into(),
            },
            commit_seq: 1,
            previous: None,
            content: "x".into(),
            content_sha256: "0".repeat(64),
        };
        let cap = ReadState::charge(&row);
        state.remember(row.clone(), cap);
        row.key.id = "long".into();
        state.remember(row.clone(), cap);
        assert_eq!(state.heads.keys().next().unwrap().id, "a");
        row.key.id = "b".into();
        state.remember(row.clone(), cap);
        assert_eq!(state.heads.len(), 1);
        assert_eq!(state.bytes, cap);
        assert!(
            state
                .cached_revision(&row.key, row.commit_seq + 1)
                .is_none()
        );
        state.invalidate(&row.key);
        assert!(state.heads.is_empty());
        assert_eq!(state.bytes, 0);

        // A moved job buffer may have considerably more capacity than its text.
        let mut spare = row.clone();
        spare.content.reserve(cap);
        state.remember_poll(spare, cap, state.invalidations);
        assert!(state.heads.is_empty());

        let before = state.invalidations;
        state.invalidate(&row.key);
        state.remember_poll(row.clone(), cap, before);
        assert!(
            state.heads.is_empty(),
            "a stale cold read repopulated the cache"
        );
        state.remember_poll(row.clone(), cap * 2, state.invalidations);
        state.remember_poll(row.clone(), cap * 2, state.invalidations);
        assert_eq!(state.bytes, cap);
        state.invalidations = u64::MAX;
        state.invalidate(&row.key);
        assert_eq!(state.invalidations, u64::MAX);
        state.remember_poll(row, cap, u64::MAX);
        assert!(state.heads.is_empty());
    }

    #[test]
    fn rule_pages_invalidate_individual_members_and_new_scope_keys() {
        let mut state = ReadState::default();
        let key = |id: String| RecordKey {
            kind: RecordKind::State,
            id,
        };
        let budget = (1, 2048);
        for i in 0..17 {
            let prefix = format!("scope/{i:02}/");
            let id = format!("{prefix}{}", crate::storage::hash(i.to_string().as_bytes()));
            state.rules.record(
                prefix,
                budget,
                &[(key(id), true), (key("next".into()), true)],
                1,
            );
        }
        assert_eq!(state.rules.pages.len(), 16);
        assert!(state.rules.pages.values().all(|page| page.keys.len() == 1));
        let prefix = "scope/16/";
        let digest = crate::storage::hash(b"16");
        let last = format!("{prefix}{digest}");
        state.invalidate(&key("scope/15/new".into()));
        assert!(state.rules.page("scope/15/", budget).is_none());
        assert_eq!(
            state.rules.page(prefix, budget),
            Some((1, Some(last.as_str())))
        );
        assert!(state.rules.page(prefix, (1, 2047)).is_none());
        state.invalidate(&key(format!("adoption/{digest}")));
        assert!(state.rules.page(prefix, budget).is_none());
        state.invalidate(&RecordKey {
            kind: RecordKind::Memory,
            id: "14".into(),
        });
        assert!(state.rules.page("scope/14/", budget).is_none());
        assert!(state.rules.page("scope/13/", budget).is_some());

        let budget = (64, 2048);
        let boundary = format!("{prefix}{}", crate::storage::hash(b"overflow"));
        let keys = [(key(last.clone()), true), (key(boundary), true)];
        state.rules.record(prefix.into(), budget, &keys, 1);
        assert_eq!(
            state.rules.page(prefix, budget),
            Some((1, Some(last.as_str())))
        );
        state.invalidate(&RecordKey {
            kind: RecordKind::Memory,
            id: "overflow".into(),
        });
        assert!(state.rules.page(prefix, budget).is_none());
    }

    #[test]
    fn state_members_keep_the_last_examined_key_when_a_sparse_scan_restarts() {
        let mut cache = StateMembers::default();
        let key = |id: &str| RecordKey {
            kind: RecordKind::State,
            id: id.into(),
        };
        let (first, last) = (key("b"), key("e"));
        cache.record("a", None, &[&first], Some("b"));
        cache.record("a", Some("b"), &[], Some("d"));
        cache.record("a", None, &[&first], Some("c"));
        cache.record("a", Some("d"), &[&last], None);
        assert_eq!(cache.page("a", None, 2), Some(vec![first, last]));
    }

    #[test]
    fn state_members_reuse_only_proven_prefixes_within_capacity() {
        let mut cache = StateMembers::default();
        let keys: Vec<_> = (0..129)
            .map(|i| RecordKey {
                kind: RecordKind::State,
                id: format!("{i:03}"),
            })
            .collect();
        let rows: Vec<_> = keys.iter().collect();
        cache.record("a", Some("063"), &rows[64..128], None);
        assert_eq!(cache.page("a", None, 1), None);
        cache.record("a", None, &rows[..64], Some("063"));
        cache.record("a", Some("064"), &rows[65..128], None);
        cache.record("b", Some("063"), &rows[64..128], None);
        assert_eq!(cache.page("a", None, 64), None);
        assert_eq!(cache.page("a", Some("062"), 1), None);
        assert_eq!(cache.page("a", Some("061"), 1).unwrap(), keys[62..64]);

        // Overlapping readers fill the 128 slots without counting any key twice.
        cache.record("a", Some("063"), &rows[64..96], Some("095"));
        cache.record("a", Some("063"), &rows[64..128], None);
        assert_eq!(cache.page("a", Some("062"), 64).unwrap(), keys[63..128]);
        assert_eq!(cache.page("b", None, 64), None);
        cache.record("b", None, &rows[..64], Some("063"));
        cache.record("b", Some("063"), &rows[64..128], Some("127"));
        assert_eq!(cache.page("a", None, 64), None);
        assert_eq!(cache.page("b", None, 64).unwrap(), keys[..65]);
        cache.record("b", Some("127"), &rows[128..], None);
        assert_eq!(cache.page("b", None, 64), None);
    }

    #[test]
    fn stale_empty_head_scans_cannot_hide_a_committed_key() {
        let mut state = ReadState::default();
        let key = |id: &str| RecordKey {
            kind: RecordKind::State,
            id: id.into(),
        };
        let (start, end) = (key("a"), key("g"));
        let before = state.invalidations;
        state.invalidate(&key("b"));
        state.remember_empty_head_range(&start, &end, before);
        state.remember_empty_state(&start, before);
        assert!(state.empty_head_range.is_none());
        assert!(state.empty_state_heads.is_empty());

        for id in ["a", "a", "b", "c"] {
            state.remember_empty_state(&key(id), state.invalidations);
        }
        assert_eq!(state.empty_state_heads, [key("b"), key("c")]);
        state.invalidate(&key("b"));
        state.invalidate(&key("c"));

        state.invalidations = u64::MAX;
        state.remember_empty_head_range(&start, &end, state.invalidations);
        state.remember_empty_state(&start, state.invalidations);
        assert!(state.empty_head_range.is_none());
        assert!(state.empty_state_heads.is_empty());
    }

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
