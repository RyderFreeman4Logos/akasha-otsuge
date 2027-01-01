use super::*;

/// Server-authenticated identity, never decoded from a worker payload.
#[derive(Clone, Debug, Serialize)]
pub struct ReadContext {
    pub(super) principal: String,
    pub(super) binding: String,
    pub(super) run_id: String,
}

impl ReadContext {
    pub fn from_verified_binding(principal: &str, binding: &str, run_id: &str) -> Result<Self> {
        if ![principal, binding, run_id].into_iter().all(id) {
            return Err(error("INVALID_READ_CONTEXT"));
        }
        Ok(Self {
            principal: principal.into(),
            binding: binding.into(),
            run_id: run_id.into(),
        })
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RetrievalMode {
    CurrentState,
    HistoricalState,
    RevisionHistory,
    ReceiptReplay,
    HistoricalSemantic,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct ReadResult<T> {
    pub data: T,
    pub read_seq: u64,
    pub validated_at_seq: u64,
    pub retrieval_mode: RetrievalMode,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct TimedMemory {
    pub memory: MemoryView,
    pub recorded_at_ms: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "state", content = "revision", rename_all = "snake_case")]
pub enum MemoryState {
    Absent,
    Active(TimedMemory),
    Retired(TimedMemory),
}

#[derive(Clone, Copy, Debug)]
pub struct PageBudget {
    pub limit: usize,
    pub max_bytes: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct StateCursor {
    query_sha256: String,
    after: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StatePage {
    pub items: Vec<TimedMemory>,
    pub next: Option<StateCursor>,
    pub examined: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MemoryDifference {
    pub before: Option<TimedMemory>,
    pub after: Option<TimedMemory>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct StateDifference {
    pub from: u64,
    pub to: u64,
    pub items: Vec<MemoryDifference>,
    pub next: Option<StateCursor>,
    pub examined: usize,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryCursor {
    query_sha256: String,
    after: u64,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoricalStatus {
    Candidate,
    Withdrawn,
    Active,
    Rejected,
    Retired,
    Superseded,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HistoryEntry {
    pub revision: TimedMemory,
    pub status: HistoricalStatus,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct HistoryPage {
    pub items: Vec<HistoryEntry>,
    pub next: Option<HistoryCursor>,
}

impl PageBudget {
    fn validate(self) -> Result<()> {
        if self.limit == 0 || self.limit > 64 || self.max_bytes == 0 || self.max_bytes > 1024 * 1024
        {
            return Err(error("INVALID_PAGE"));
        }
        Ok(())
    }
}

enum StateRead {
    Listing,
    Rules,
}

fn scope_prefix(scope: &Scope) -> Result<String> {
    Ok(format!(
        "{}{}/",
        RecordKey::SCOPE_PREFIX,
        hash(&serde_json::to_vec(scope)?)
    ))
}

pub(super) fn scope_key(scope: &Scope, memory: &str) -> Result<RecordKey> {
    Ok(RecordKey {
        kind: RecordKind::State,
        id: format!("{}{}", scope_prefix(scope)?, hash(memory.as_bytes())),
    })
}

fn grant_key(principal: &str) -> RecordKey {
    RecordKey {
        kind: RecordKind::State,
        id: format!("read-grant/{}", hash(principal.as_bytes())),
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadGrant {
    schema_version: u32,
    principal: String,
    scope: Option<Scope>,
}

#[cfg(test)]
tokio::task_local! {
    pub(super) static SCOPE_VISITS: std::cell::Cell<usize>;
    pub(super) static GRANT_READS: std::cell::Cell<usize>;
}

/// Reuse only inside one synchronous callback holding the writer lease.
pub(super) struct ReadPermission {
    allowed: Scope,
    revision: u64,
}

impl ReadPermission {
    pub(super) fn check(&self, scope: Option<&Scope>) -> Result<u64> {
        if scope.is_some_and(|scope| !self.allowed.contains(scope)) {
            return Err(error("READ_DENIED"));
        }
        Ok(self.revision)
    }

    pub(super) fn check_memory(&self, current: Option<MemoryView>) -> Result<Option<MemoryView>> {
        self.check(current.as_ref().map(|v| &v.record.draft.scope))?;
        Ok(current)
    }
}

impl Domain<'_> {
    /// Administrative server operation; the caller must authenticate the grant change.
    pub async fn set_read_grant(
        &self,
        request: &str,
        principal: &str,
        scope: Option<&Scope>,
        expected: Option<u64>,
        config: u64,
    ) -> Result<CommitReceipt> {
        if !id(principal) {
            return Err(error("INVALID_READ_CONTEXT"));
        }
        if let Some(scope) = scope {
            scope.validate()?;
        }
        self.storage
            .commit(&CommitRequest {
                request_id: request.into(),
                config_generation: config,
                policy_revision: None,
                changes: vec![Change {
                    key: grant_key(principal),
                    expected_revision: expected,
                    content: serde_json::to_string(&ReadGrant {
                        schema_version: 1,
                        principal: principal.into(),
                        scope: scope.cloned(),
                    })?,
                }],
            })
            .await
    }

    pub(crate) fn permission(&self, context: &ReadContext, scope: Option<&Scope>) -> Result<u64> {
        self.read_permission(context)?.check(scope)
    }

    pub(super) fn read_permission(&self, context: &ReadContext) -> Result<ReadPermission> {
        self.read_permission_with(context, None)
    }

    fn read_permission_with(
        &self,
        context: &ReadContext,
        read: Option<&mut crate::storage::CurrentRead<'_>>,
    ) -> Result<ReadPermission> {
        #[cfg(test)]
        let _ = GRANT_READS.try_with(|n| n.set(n.get() + 1));
        let key = grant_key(&context.principal);
        let denied = || error("READ_DENIED");
        let owned;
        let (revision, snapshot) = if let Some(read) = read {
            let (row, snapshot) = read.live_head(&key)?;
            (row.ok_or_else(denied)?, snapshot)
        } else {
            let (row, snapshot) = self.storage.poll_with_snapshot(&key)?;
            let revision = row.ok_or_else(denied)?;
            owned = match snapshot {
                Some(read) => read,
                None => self.storage.revision_snapshot()?,
            };
            (revision, &owned)
        };
        if !snapshot.locally_written(revision.commit_seq)? {
            return Err(error("READ_DENIED"));
        }
        let grant: ReadGrant = serde_json::from_str(&revision.content)?;
        if grant.schema_version != 1
            || grant.principal != context.principal
            || grant.scope.as_ref().is_some_and(|s| s.validate().is_err())
        {
            return Err(error("DOMAIN_CORRUPT"));
        }
        Ok(ReadPermission {
            allowed: grant.scope.ok_or_else(|| error("READ_DENIED"))?,
            revision: revision.commit_seq,
        })
    }

    pub(crate) async fn ensure_local_reader(
        &self,
        principal: &str,
        scope: &Scope,
        config: u64,
    ) -> Result<()> {
        let current = self.storage.current(&grant_key(principal))?;
        if !self
            .storage
            .locally_written(current.as_ref().map_or(0, |r| r.commit_seq))?
        {
            let token = self.storage.runtime_token(&hash(principal.as_bytes()))?;
            self.set_read_grant(
                &format!("local-reader/{token}"),
                principal,
                Some(scope),
                current.map(|r| r.commit_seq),
                config,
            )
            .await?;
            #[cfg(test)]
            if self.storage.import_identity()?.is_some() {
                crate::storage::crash_tests::checkpoint("import-runtime-grant");
            }
        }
        Ok(())
    }

    pub(crate) async fn change_local_reader(
        &self,
        request: &str,
        principal: &str,
        scope: Option<&Scope>,
        config: u64,
    ) -> Result<CommitReceipt> {
        let previous = self
            .storage
            .current(&grant_key(principal))?
            .map(|r| r.commit_seq);
        self.set_read_grant(request, principal, scope, previous, config)
            .await
    }

    fn timed(&self, memory: MemoryView) -> Result<TimedMemory> {
        Ok(TimedMemory {
            recorded_at_ms: self.storage.recorded_at_ms(memory.revision.commit_seq)?,
            memory,
        })
    }

    pub(super) fn resolve_adoption(
        &self,
        state: Revision,
        memory_id: &str,
        loaded: Option<MemoryView>,
    ) -> Result<MemoryView> {
        self.resolve_adoption_with(state, memory_id, loaded, |key, seq| {
            self.storage.revision(key, seq)
        })
    }

    pub(super) fn resolve_adoption_with(
        &self,
        state: Revision,
        memory_id: &str,
        loaded: Option<MemoryView>,
        read: impl FnOnce(&RecordKey, u64) -> Result<Option<Revision>>,
    ) -> Result<MemoryView> {
        let head: AdoptionHead = serde_json::from_str(&state.content)?;
        let key = memory_key(memory_id);
        // A newer proposal may be pending. Only reuse the exact revision read in this operation.
        let memory = match loaded {
            Some(view)
                if view.revision.commit_seq == state.commit_seq && view.revision.key == key =>
            {
                view
            }
            _ => self.read_memory(
                read(&key, state.commit_seq)?.ok_or_else(|| error("DOMAIN_CORRUPT"))?,
            )?,
        };
        Self::check_adoption(&state, &head, memory)
    }

    fn check_adoption(
        state: &Revision,
        head: &AdoptionHead,
        memory: MemoryView,
    ) -> Result<MemoryView> {
        if head.schema_version != 1
            || head.memory_id != memory.revision.key.id
            || state.commit_seq != memory.revision.commit_seq
            || head.scope != memory.record.draft.scope
            || head.active != (memory.record.lifecycle == Lifecycle::Active)
            || state.previous != memory.record.previous_adoption
            || matches!(
                memory.record.lifecycle,
                Lifecycle::Candidate | Lifecycle::Rejected | Lifecycle::Withdrawn
            )
        {
            return Err(error("DOMAIN_CORRUPT"));
        }
        Ok(memory)
    }

    pub(super) fn adopted_at(
        &self,
        memory: &str,
        at: u64,
        loaded: Option<MemoryView>,
    ) -> Result<Option<MemoryView>> {
        self.storage
            .at(&adoption_key(memory), at)?
            .map(|state| self.resolve_adoption(state, memory, loaded))
            .transpose()
    }

    fn memory_permission(
        &self,
        context: &ReadContext,
        memory: &str,
        read: Option<&mut crate::storage::CurrentRead<'_>>,
    ) -> Result<ReadPermission> {
        if !id(memory) {
            return Err(error("INVALID_MEMORY"));
        }
        self.read_permission_with(context, read)
    }

    pub(super) fn granted_memory(
        &self,
        permission: &ReadPermission,
        memory: &str,
    ) -> Result<Option<MemoryView>> {
        permission.check_memory(self.memory(memory)?)
    }

    pub async fn get(
        &self,
        context: &ReadContext,
        memory: &str,
        at: Option<u64>,
    ) -> Result<ReadResult<MemoryState>> {
        self.storage
            .read_current(|mut read| {
                let permission = self.memory_permission(context, memory, Some(&mut read))?;
                self.get_locked(&mut read, &permission, memory, at)
            })
            .await
    }

    fn get_locked(
        &self,
        read: &mut crate::storage::CurrentRead<'_>,
        permission: &ReadPermission,
        memory: &str,
        at: Option<u64>,
    ) -> Result<ReadResult<MemoryState>> {
        let current = read
            .current(&memory_key(memory))?
            .map(|row| self.read_memory(row))
            .transpose()?;
        let current = permission.check_memory(current)?;
        let validated = read.latest()?.validated_at_seq;
        let read_seq = at.unwrap_or(validated);
        let key = adoption_key(memory);
        let state = match at {
            Some(point) => read.latest()?.get_at(&key, point)?,
            None => read.current(&key)?,
        };
        let adopted = state
            .map(|state| {
                self.resolve_adoption_with(state, memory, current, |key, seq| {
                    read.latest()?.revision(key, seq)
                })
            })
            .transpose()?;
        let data = match adopted {
            None => MemoryState::Absent,
            Some(memory) => {
                let timed = TimedMemory {
                    recorded_at_ms: read.recorded_at_ms(memory.revision.commit_seq)?,
                    memory,
                };
                if timed.memory.record.lifecycle == Lifecycle::Active {
                    MemoryState::Active(timed)
                } else {
                    MemoryState::Retired(timed)
                }
            }
        };
        Ok(ReadResult {
            data,
            read_seq,
            validated_at_seq: validated,
            retrieval_mode: if at.is_some() {
                RetrievalMode::HistoricalState
            } else {
                RetrievalMode::CurrentState
            },
        })
    }

    /// Stop on the first accepted prefix. Release the writer every eight candidates.
    pub(crate) async fn visit_ranked(
        &self,
        context: &ReadContext,
        mut ranked: impl Iterator<Item = (String, u64)>,
        mut finished: impl FnMut(TimedMemory) -> bool,
    ) -> Result<()> {
        while let Some(first) = ranked.next() {
            let stop = self
                .storage
                .read_current(|mut read| {
                    let permission = self.memory_permission(context, &first.0, Some(&mut read))?;
                    for (memory, revision) in std::iter::once(first).chain(&mut ranked).take(8) {
                        if !id(&memory) {
                            return Err(error("INVALID_MEMORY"));
                        }
                        let result = self.get_locked(&mut read, &permission, &memory, None)?;
                        if let MemoryState::Active(item) = result.data
                            && item.memory.revision.commit_seq == revision
                            && finished(item)
                        {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                })
                .await?;
            if stop {
                break;
            }
        }
        Ok(())
    }

    fn scoped_memory_at(
        &self,
        key: &RecordKey,
        scope: &Scope,
        point: &crate::storage::ReadPoint,
    ) -> Result<Option<TimedMemory>> {
        #[cfg(test)]
        let _ = SCOPE_VISITS.try_with(|n| n.set(n.get() + 1));
        let Some(state) = point.get(key)? else {
            return Ok(None);
        };
        let head: AdoptionHead = serde_json::from_str(&state.content)?;
        if head.scope != *scope || scope_key(&head.scope, &head.memory_id)? != *key {
            return Err(error("DOMAIN_CORRUPT"));
        }
        let seq = state.commit_seq;
        let revision = point
            .revision(&memory_key(&head.memory_id), seq)?
            .ok_or_else(|| error("DOMAIN_CORRUPT"))?;
        let memory = Self::check_adoption(&state, &head, self.read_memory(revision)?)?;
        if point
            .get(&adoption_key(&head.memory_id))?
            .map(|v| v.commit_seq)
            != Some(seq)
        {
            return Err(error("DOMAIN_CORRUPT"));
        }
        Ok(Some(TimedMemory {
            memory,
            recorded_at_ms: point.recorded_at_ms(seq)?,
        }))
    }

    /// Exact scope equality; process at most `limit` memberships plus one key of lookahead.
    pub async fn state(
        &self,
        context: &ReadContext,
        scope: &Scope,
        at: u64,
        cursor: Option<&StateCursor>,
        budget: PageBudget,
    ) -> Result<ReadResult<StatePage>> {
        self.state_page(context, scope, at, cursor, budget, StateRead::Listing)
            .await
    }

    async fn state_page(
        &self,
        context: &ReadContext,
        scope: &Scope,
        at: u64,
        cursor: Option<&StateCursor>,
        budget: PageBudget,
        purpose: StateRead,
    ) -> Result<ReadResult<StatePage>> {
        budget.validate()?;
        scope.validate()?;
        let query = hash(&serde_json::to_vec(&(1, "state", scope, at))?);
        if cursor.is_some_and(|c| c.query_sha256 != query) {
            return Err(error("INVALID_CURSOR"));
        }
        self.storage
            .read_current(|mut read| {
                // Reuse only the live revision under the writer lease, never a permission.
                self.read_permission_with(context, Some(&mut read))?
                    .check(Some(scope))?;
                let point = read.state_point(at)?;
                let (empty, members, rules) = read.state_ranges();
                let prefix = scope_prefix(scope)?;
                let start = RecordKey {
                    kind: RecordKind::State,
                    id: format!("{prefix}{}", "0".repeat(64)),
                };
                let end = RecordKey {
                    kind: RecordKind::State,
                    id: format!("{prefix}{}", "g".repeat(64)),
                };
                let after = cursor.map(|c| c.after.as_str());
                if let Some(after) = after {
                    start.check_head_cursor(&end, after)?;
                }
                let finish = |items, examined, next: Option<&str>, query| {
                    let next = next.map(|id| StateCursor {
                        query_sha256: query,
                        after: id.to_owned(),
                    });
                    Ok(ReadResult {
                        data: StatePage {
                            items,
                            next,
                            examined,
                        },
                        read_seq: at,
                        validated_at_seq: point.validated_at_seq,
                        retrieval_mode: RetrievalMode::HistoricalState,
                    })
                };
                // A page predating the first observed clock may have different membership.
                let page_budget = (budget.limit, budget.max_bytes);
                let rule_prefix = matches!(purpose, StateRead::Rules)
                    && after.is_none()
                    && empty.through(&query, after).is_none()
                    && at >= *rules.since.get_or_insert(point.validated_at_seq);
                if rule_prefix && let Some((examined, next)) = rules.page(&prefix, page_budget) {
                    return finish(Vec::new(), examined, next, query);
                }
                let remember_members = matches!(purpose, StateRead::Listing);
                let cached = if remember_members {
                    members.page(&query, after, budget.limit)
                } else {
                    None
                };
                let remember_members = remember_members && cached.is_none();
                let keys = match cached {
                    Some(keys) => keys.into_iter().map(|key| (key, true)).collect(),
                    None => point.head_keys_at(
                        &start,
                        &end,
                        empty.through(&query, after).or(after),
                        budget.limit,
                    )?,
                };
                let mut active = Vec::new();
                let mut items = Vec::new();
                let mut examined = 0;
                let mut bytes = 0;
                let mut encoded = Vec::new();
                let mut active_count = 0;
                // Future heads still spend the page budget and advance the cursor.
                for (key, possible) in keys.iter().take(budget.limit) {
                    if *possible
                        && let Some(timed) = self.scoped_memory_at(key, scope, &point)?
                        && timed.memory.record.lifecycle == Lifecycle::Active
                    {
                        encoded.clear();
                        serde_json::to_writer(&mut encoded, &timed)?;
                        let size = encoded.len();
                        if bytes + size > budget.max_bytes {
                            if examined == 0 {
                                return Err(error("RESULT_TOO_LARGE"));
                            }
                            break;
                        }
                        bytes += size;
                        if remember_members {
                            active.push(key);
                        }
                        active_count += 1;
                        if matches!(purpose, StateRead::Listing) || timed.memory.record.is_rule() {
                            items.push(timed);
                        }
                    }
                    examined += 1;
                }
                let next = (examined < keys.len()).then(|| keys[examined - 1].0.id.as_str());
                if active_count == 0 && examined > 0 {
                    empty.record(&query, after, &keys[examined - 1].0.id);
                }
                // A byte-limited page validated an extra member outside the retained prefix.
                if rule_prefix
                    && examined > 0
                    && examined == keys.len().min(budget.limit)
                    && active_count == examined
                    && items.is_empty()
                {
                    rules.record(prefix, page_budget, &keys[..examined], next.is_some());
                }
                if remember_members {
                    members.record(&query, after, &active, next);
                }
                finish(items, examined, next, query)
            })
            .await
    }

    /// Read applicable confirmed rules independently of semantic or keyword scores.
    pub async fn applicable_rules(
        &self,
        context: &ReadContext,
        scope: &Scope,
        at: u64,
        now_ms: i64,
        limit: usize,
    ) -> Result<(Vec<TimedMemory>, bool)> {
        let scopes = self
            .storage
            .read_current(|mut read| {
                let permission = self.read_permission_with(context, Some(&mut read))?;
                permission.check(Some(scope))?;
                let mut scopes = vec![scope.clone()];
                for mask in 1..8 {
                    let ancestor = Scope {
                        user: scope.user.clone(),
                        project: if mask & 1 == 0 {
                            scope.project.clone()
                        } else {
                            None
                        },
                        branch_or_version: if mask & 2 == 0 {
                            scope.branch_or_version.clone()
                        } else {
                            None
                        },
                        session: if mask & 4 == 0 {
                            scope.session.clone()
                        } else {
                            None
                        },
                    };
                    if ancestor.contains(scope) && !scopes.contains(&ancestor) {
                        match permission.check(Some(&ancestor)) {
                            Ok(_) => scopes.push(ancestor),
                            Err(e) if e.code == "READ_DENIED" => (),
                            Err(e) => return Err(e),
                        }
                    }
                }
                Ok(scopes)
            })
            .await?;
        let mut items = Vec::new();
        let mut examined = 0;
        let mut complete = true;
        for scope in scopes {
            if examined == limit {
                complete = false;
                break;
            }
            let page = self
                .state_page(
                    context,
                    &scope,
                    at,
                    None,
                    PageBudget {
                        limit: (limit - examined).min(64),
                        // A legal 128 KiB record also needs its bounded revision envelope.
                        max_bytes: 256 * 1024,
                    },
                    StateRead::Rules,
                )
                .await?
                .data;
            examined += page.examined;
            complete &= page.next.is_none();
            items.extend(
                page.items
                    .into_iter()
                    .filter(|item| item.memory.record.draft.valid_at(now_ms)),
            );
        }
        Ok((items, complete))
    }

    pub async fn diff(
        &self,
        context: &ReadContext,
        scope: &Scope,
        from: u64,
        to: u64,
        cursor: Option<&StateCursor>,
        budget: PageBudget,
    ) -> Result<ReadResult<StateDifference>> {
        budget.validate()?;
        scope.validate()?;
        let query = hash(&serde_json::to_vec(&(1, "diff", scope, from, to))?);
        if cursor.is_some_and(|c| c.query_sha256 != query) {
            return Err(error("INVALID_CURSOR"));
        }
        self.storage
            .serialized_read(|| {
                self.permission(context, Some(scope))?;
                let before_point = self.storage.read_point(from)?;
                let after_point = self.storage.read_point(to)?;
                let prefix = scope_prefix(scope)?;
                let keys = self.storage.head_keys(
                    &RecordKey {
                        kind: RecordKind::State,
                        id: format!("{prefix}{}", "0".repeat(64)),
                    },
                    &RecordKey {
                        kind: RecordKind::State,
                        id: format!("{prefix}{}", "g".repeat(64)),
                    },
                    cursor.map(|c| c.after.as_str()),
                    budget.limit,
                )?;
                let mut items = Vec::new();
                let mut examined = 0;
                let mut bytes = 0;
                for key in keys.iter().take(budget.limit) {
                    let before = self.scoped_memory_at(key, scope, &before_point)?;
                    let after = self.scoped_memory_at(key, scope, &after_point)?;
                    if before != after {
                        let item = MemoryDifference { before, after };
                        let size = serde_json::to_vec(&item)?.len();
                        if bytes + size > budget.max_bytes {
                            if examined == 0 {
                                return Err(error("RESULT_TOO_LARGE"));
                            }
                            break;
                        }
                        bytes += size;
                        items.push(item);
                    }
                    examined += 1;
                }
                let next = (examined < keys.len()).then(|| StateCursor {
                    query_sha256: query,
                    after: keys[examined - 1].id.clone(),
                });
                Ok(ReadResult {
                    data: StateDifference {
                        from,
                        to,
                        items,
                        next,
                        examined,
                    },
                    read_seq: to,
                    validated_at_seq: self.storage.sequence()?,
                    retrieval_mode: RetrievalMode::HistoricalState,
                })
            })
            .await
    }

    pub async fn history(
        &self,
        context: &ReadContext,
        memory: &str,
        range: std::ops::RangeInclusive<u64>,
        cursor: Option<&HistoryCursor>,
        budget: PageBudget,
    ) -> Result<ReadResult<HistoryPage>> {
        budget.validate()?;
        let (from, to) = (*range.start(), *range.end());
        let query = hash(&serde_json::to_vec(&(1, "history", memory, from, to))?);
        if cursor.is_some_and(|c| c.query_sha256 != query) {
            return Err(error("INVALID_CURSOR"));
        }
        self.storage
            .serialized_read(|| {
                let permission = self.memory_permission(context, memory, None)?;
                let current = self.granted_memory(&permission, memory)?;
                let seqs = self.storage.revision_seqs(
                    &memory_key(memory),
                    from,
                    to,
                    cursor.map(|c| c.after),
                    budget.limit,
                )?;
                let adopted = self.adopted_at(memory, to, current)?;
                let mut items = Vec::new();
                let mut bytes = 0;
                for seq in seqs.iter().take(budget.limit) {
                    let revision = self
                        .revision(memory, *seq)?
                        .ok_or_else(|| error("DOMAIN_CORRUPT"))?;
                    let status = match revision.record.lifecycle {
                        Lifecycle::Candidate => HistoricalStatus::Candidate,
                        Lifecycle::Withdrawn => HistoricalStatus::Withdrawn,
                        Lifecycle::Rejected => HistoricalStatus::Rejected,
                        Lifecycle::Retired => HistoricalStatus::Retired,
                        Lifecycle::Active
                            if adopted
                                .as_ref()
                                .is_some_and(|v| v.revision.commit_seq == *seq) =>
                        {
                            HistoricalStatus::Active
                        }
                        Lifecycle::Active => HistoricalStatus::Superseded,
                    };
                    let entry = HistoryEntry {
                        revision: self.timed(revision)?,
                        status,
                    };
                    let size = serde_json::to_vec(&entry)?.len();
                    if bytes + size > budget.max_bytes {
                        if items.is_empty() {
                            return Err(error("RESULT_TOO_LARGE"));
                        }
                        break;
                    }
                    bytes += size;
                    items.push(entry);
                }
                let next = (items.len() < seqs.len()).then(|| HistoryCursor {
                    query_sha256: query,
                    after: seqs[items.len() - 1],
                });
                Ok(ReadResult {
                    data: HistoryPage { items, next },
                    read_seq: to,
                    validated_at_seq: self.storage.sequence()?,
                    retrieval_mode: RetrievalMode::RevisionHistory,
                })
            })
            .await
    }
}
