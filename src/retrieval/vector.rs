pub(super) mod segments;
use super::*;
use crate::config::deadline::Deadline;
use crate::provider::{Call, Client, Input};
use arrow_array::{FixedSizeListArray, types::Float32Type};
use lancedb::{DistanceType, index::vector::IvfFlatIndexBuilder};

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VectorStatus {
    pub generation: String,
    pub model_identity: String,
    pub dimension: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub embedding_scopes: Option<Vec<Scope>>,
    pub watermark: u64,
    pub indexed_rows: usize,
    pub last_call: Option<serde_json::Value>,
}

fn key(generation: &str) -> RecordKey {
    RecordKey {
        kind: RecordKind::State,
        id: format!("search/vector/{generation}"),
    }
}

pub fn status(
    storage: &Storage,
    config: &ResolvedConfig,
    lexical: &str,
) -> Result<Option<VectorStatus>> {
    status_with(config, lexical, || storage.latest_read_point())
}

pub(super) fn status_with(
    config: &ResolvedConfig,
    lexical: &str,
    read: impl FnOnce() -> Result<ReadPoint>,
) -> Result<Option<VectorStatus>> {
    let Some(profile) = &config.config().retrieval.embedding else {
        return Ok(None);
    };
    let identity = crate::provider::model_identity(config, profile).map_err(|e| error(e.0))?;
    let dimension = config.config().models[profile]
        .dimension
        .ok_or_else(|| error("CONFIG_INVALID"))?;
    let mut generation = hash(&serde_json::to_vec(&(
        "claim-4096-byte-mean-cosine-v1",
        &identity,
    ))?);
    let scopes = &config.config().retrieval.embedding_scopes;
    if let Some(scopes) = scopes {
        generation = hash(&serde_json::to_vec(&(
            "embedding-scopes-v1",
            &generation,
            scopes,
        ))?);
    }
    if lexical != GENERATION {
        generation = hash(&serde_json::to_vec(&(&generation, lexical))?);
    }
    let point = read()?;
    let progress = point
        .get(&key(&generation))?
        .map(|r| serde_json::from_str::<VectorStatus>(&r.content))
        .transpose()?;
    let progress = progress.unwrap_or(VectorStatus {
        generation: generation.clone(),
        model_identity: identity.clone(),
        dimension,
        embedding_scopes: scopes.clone(),
        watermark: 0,
        indexed_rows: 0,
        last_call: None,
    });
    if progress.generation != generation
        || progress.model_identity != identity
        || progress.dimension != dimension
        || progress.embedding_scopes.as_ref() != scopes.as_ref()
        || progress.watermark > point.validated_at_seq
    {
        return Err(error("INDEX_CORRUPT"));
    }
    Ok(Some(progress))
}

pub(crate) struct VectorIndex {
    #[cfg(test)]
    pub(super) ordinary_scans: std::sync::atomic::AtomicUsize,
    #[cfg(test)]
    pub(super) projections: std::sync::atomic::AtomicUsize,
    lexical_generation: String,
    pub generation: String,
    pub(super) table: Table,
    rankings: LanceCache,
    group_search: bool,
    checkpoint_rows: usize,
    schema: Arc<Schema>,
    opened_version: u64,
    pub(super) maintained_version: std::sync::atomic::AtomicU64,
}

struct EmbeddingRow {
    first_revision: bool,
    key: String,
    id: String,
    revision: u64,
    scope: String,
    text: String,
}

impl EmbeddingRow {
    fn check_revision(&self, domain: &Domain<'_>) -> Result<()> {
        if domain
            .active(&self.id)?
            .is_some_and(|view| view.revision.commit_seq == self.revision)
        {
            return Ok(());
        }
        Err(error("INDEX_INPUT_CHANGED"))
    }
}

impl VectorIndex {
    pub async fn open(
        owner: &IndexOwner,
        progress: &VectorStatus,
        lexical_generation: &str,
    ) -> Result<Self> {
        let connection = &owner.connection;
        let dimension =
            i32::try_from(progress.dimension).map_err(|_| error("INVALID_DIMENSION"))?;
        let schema = Arc::new(Schema::new(vec![
            Field::new("key", DataType::Utf8, false),
            Field::new("id", DataType::Utf8, false),
            Field::new("revision", DataType::UInt64, false),
            Field::new("scope", DataType::Utf8, false),
            Field::new(
                "vector",
                DataType::FixedSizeList(
                    Arc::new(Field::new("item", DataType::Float32, true)),
                    dimension,
                ),
                false,
            ),
        ]));
        let name = format!("memory_vector_{}", progress.generation);
        let table = if connection
            .table_names()
            .execute()
            .await
            .map_err(index_error)?
            .contains(&name)
        {
            connection
                .open_table(&name)
                .execute()
                .await
                .map_err(index_error)?
        } else {
            if progress.watermark != 0 {
                return Err(error("INDEX_MISSING"));
            }
            connection
                .create_table(
                    &name,
                    Box::new(RecordBatchIterator::new(
                        vec![Ok(RecordBatch::new_empty(schema.clone()))],
                        schema.clone(),
                    )) as Box<dyn arrow_array::RecordBatchReader + Send>,
                )
                .execute()
                .await
                .map_err(index_error)?
        };
        if table.schema().await.map_err(index_error)? != schema {
            return Err(error("INDEX_CORRUPT"));
        }
        Ok(Self {
            #[cfg(test)]
            ordinary_scans: Default::default(),
            #[cfg(test)]
            projections: Default::default(),
            generation: progress.generation.clone(),
            lexical_generation: lexical_generation.into(),
            opened_version: table.version().await.map_err(index_error)?,
            table,
            schema,
            rankings: owner.search_cache.with_key_prefix("akasha-ann-cosine-16"),
            // Only the constrained (512 MiB) profile demonstrated a benefit from serial groups.
            group_search: owner.budget_mib <= 512,
            checkpoint_rows: ((owner.budget_mib as usize * 1024 * 1024 / 16)
                / (progress.dimension as usize * std::mem::size_of::<f32>()))
            .max(1),
            maintained_version: std::sync::atomic::AtomicU64::new(0),
        })
    }

    pub(super) async fn compaction_exclusions(&self, version: u64) -> Result<Vec<u32>> {
        use lance::index::DatasetIndexExt;

        if version != self.opened_version {
            return Ok(Vec::new());
        }
        // Reopening a clean fragment need not remap its entire IVF segment.
        let dataset = self
            .table
            .dataset()
            .ok_or_else(|| error("INDEX_MISSING"))?
            .get()
            .await
            .map_err(index_error)?;
        let indices = dataset.load_indices().await.map_err(index_error)?;
        let mut coverage = indices
            .iter()
            .filter(|s| s.name == "vector_idx")
            .filter_map(|s| s.fragment_bitmap.as_ref());
        let Some(mut covered) = coverage.next().cloned() else {
            return Ok(Vec::new());
        };
        for ids in coverage {
            covered |= ids;
        }
        Ok(dataset
            .iter_fragments()
            .filter(|f| f.deletion_file.is_none() && f.overlays.is_empty() && f.files.len() == 1)
            .filter_map(|f| u32::try_from(f.id).ok())
            .filter(|id| covered.contains(*id))
            .collect())
    }

    // A store from an interrupted older build can already have an entire unindexed vector table.
    // The normal create/optimize path would index all these rows in one call.
    pub(super) async fn cover_large_tail(
        &self,
        rows: usize,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        if rows <= self.checkpoint_rows.saturating_mul(2) {
            return Ok(());
        }
        let stats = self
            .table
            .index_stats("vector_idx")
            .await
            .map_err(index_error)?;
        let missing = stats.map_or(rows, |s| s.num_unindexed_rows);
        if missing > self.checkpoint_rows.saturating_mul(2) {
            segments::cover_fragments(&self.table, self.checkpoint_rows, authorize).await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn sync_batch<F, C>(
        &self,
        storage: &Storage,
        target: u64,
        window: Option<OutboxWindow<'_>>,
        snapshot: &crate::config::Snapshot<()>,
        client: &Client,
        mode: &mut SyncMode<'_>,
        workflow: &Deadline,
        cancel: C,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<VectorStatus>
    where
        F: std::future::Future<Output = &'static str>,
        C: Fn() -> F,
    {
        let config = snapshot.resolved();
        let mut progress = storage
            .serialized_read(|| {
                authorize()?;
                status(storage, config, &self.lexical_generation)?
                    .ok_or_else(|| error("MODEL_NOT_CONFIGURED"))
            })
            .await?;
        if progress.generation != self.generation {
            return Err(error("INDEX_GENERATION_MISMATCH"));
        }
        let before = progress.watermark;
        if before >= target {
            return Ok(progress);
        }
        let (end, mut completions) = mode.window(before, target);
        let mut changed = false;
        let mut pending = NativeBatch::new(config.config().runtime.memory_budget_mib);
        let lookahead = if mode.bulk() {
            let bytes = config.config().runtime.memory_budget_mib as usize * 1024 * 1024 / 64;
            (bytes / (progress.dimension as usize * 4)).clamp(1, 256)
        } else {
            32
        };
        let mut through = before;
        let mut embedding_rows = Vec::new();
        let window = window.filter(|w| w.matches(storage, target, before, end));
        let mut memory_outbox = storage.memory_outbox();
        for (offset, seq) in (before + 1..=end).enumerate() {
            if (seq - before).is_multiple_of(32) {
                mode.check()?;
            }
            let mut records = Vec::new();
            let references = if window.as_ref().is_some_and(|w| w.empty.value(offset)) {
                Vec::new()
            } else {
                memory_outbox(seq)?
            };
            for reference in &references {
                let row_key = hash(reference.key.id.as_bytes());
                let memory = storage
                    .serialized_read(|| {
                        authorize()?;
                        Domain::new(storage).active(&reference.key.id)
                    })
                    .await?;
                let required = memory.as_ref().is_some_and(|memory| {
                    config
                        .config()
                        .retrieval
                        .embeds_scope(&memory.record.draft.scope)
                });
                let outcome = match completion_outcome(reference, memory.as_ref()) {
                    "indexed" if !required => "scope_excluded",
                    outcome => outcome,
                };
                records.push(Completion {
                    key_hash: row_key.clone(),
                    revision: reference.commit_seq,
                    outcome,
                });
                let first_revision = memory.as_ref().is_some_and(|m| m.previous.is_none());
                if !changed && outcome != "superseded" {
                    mode.prepare_batch(
                        &mut pending,
                        &self.table,
                        before,
                        first_revision,
                        authorize,
                    )
                    .await?;
                }
                if outcome == "scope_excluded" && pending.append_only && first_revision {
                    continue;
                }
                if let Some(memory) = memory.filter(|_| outcome == "indexed") {
                    let scope = hash(&serde_json::to_vec(&memory.record.draft.scope)?);
                    // Transactions can contain many Memory revisions. Bound lookahead independently.
                    let buffered_bytes: usize = embedding_rows
                        .iter()
                        .map(|row: &EmbeddingRow| row.text.len())
                        .sum();
                    if embedding_rows.len() >= lookahead
                        || buffered_bytes + memory.record.draft.claim.len() > 128 * 1024
                        || embedding_rows.iter().any(|row| row.key == row_key)
                    {
                        self.flush_embedding_rows(
                            &mut embedding_rows,
                            storage,
                            snapshot,
                            client,
                            workflow,
                            &cancel,
                            authorize,
                            &mut progress,
                            &mut pending,
                            mode.bulk(),
                        )
                        .await?;
                    }
                    embedding_rows.push(EmbeddingRow {
                        key: row_key,
                        id: reference.key.id.clone(),
                        revision: memory.revision.commit_seq,
                        first_revision,
                        scope,
                        text: memory.record.draft.claim.clone(),
                    });
                } else {
                    self.flush_embedding_rows(
                        &mut embedding_rows,
                        storage,
                        snapshot,
                        client,
                        workflow,
                        &cancel,
                        authorize,
                        &mut progress,
                        &mut pending,
                        mode.bulk(),
                    )
                    .await?;
                    if outcome == "superseded" {
                        continue;
                    }
                    pending.push(&self.table, row_key, None).await?;
                }
                changed = true;
            }
            through = seq;
            if completions.record(&progress.generation, seq, records)? {
                break;
            }
            // Sparse windows may otherwise scan thousands of entries without awaiting.
            if mode.bulk() && seq.is_multiple_of(32) && seq < end {
                memory_outbox = storage.memory_outbox();
                tokio::task::yield_now().await;
            }
        }
        drop(memory_outbox);
        self.flush_embedding_rows(
            &mut embedding_rows,
            storage,
            snapshot,
            client,
            workflow,
            &cancel,
            authorize,
            &mut progress,
            &mut pending,
            mode.bulk(),
        )
        .await?;
        mode.check()?;
        pending.flush(&self.table).await?;
        progress.watermark = through;
        progress.indexed_rows = native_row_count(&self.table).await?;
        // Training/shuffling all vectors at the end can stall a constrained daemon for minutes.
        // Trigger a coarse native pass after a memory-sized prefix, then bound each unindexed tail.
        let checkpoint_rows = self.checkpoint_rows;
        let bulk_checkpoint = mode.bulk() && changed && progress.indexed_rows >= checkpoint_rows;
        if progress.indexed_rows > 0
            && (bulk_checkpoint || (!mode.bulk() && changed) || progress.watermark == target)
        {
            self.cover_large_tail(progress.indexed_rows, &|| {
                mode.check()?;
                authorize()
            })
            .await?;
            let indices = self.table.list_indices().await.map_err(index_error)?;
            for column in ["key", "scope"] {
                if !indices.iter().any(|i| i.columns == [column]) {
                    self.table
                        .create_index(&[column], NativeIndex::BTree(BTreeIndexBuilder::default()))
                        .execute()
                        .await
                        .map_err(index_error)?;
                }
            }
            let existing = indices.iter().find(|index| index.columns == ["vector"]);
            if let Some(index) = existing {
                if bulk_checkpoint
                    && self
                        .table
                        .index_stats(&index.name)
                        .await
                        .map_err(index_error)?
                        .is_some_and(|stats| stats.num_unindexed_rows >= checkpoint_rows)
                {
                    mode.check()?;
                    self.table
                        .optimize(lancedb::table::OptimizeAction::Index(
                            lancedb::table::OptimizeOptions::append(),
                        ))
                        .await
                        .map_err(index_error)?;
                }
            } else {
                mode.check()?;
                // Trained centroids and their samples share the native checkpoint budget.
                let partitions = ((progress.indexed_rows as f64).sqrt() as usize)
                    .clamp(1, 1024)
                    .min((checkpoint_rows / 16).max(1));
                self.table
                    .create_index(
                        &["vector"],
                        NativeIndex::IvfFlat(
                            IvfFlatIndexBuilder::default()
                                .distance_type(DistanceType::Cosine)
                                .num_partitions(partitions as u32)
                                .sample_rate(16)
                                .max_iterations(20),
                        ),
                    )
                    .execute()
                    .await
                    .map_err(index_error)?;
            }
        }
        publish_progress(
            storage,
            key(&progress.generation),
            snapshot.generation(),
            &progress,
            completions.finish(&progress.generation, before + 1)?,
            &|| {
                mode.check()?;
                authorize()
            },
        )
        .await?;
        mode.published(&pending, through);
        Ok(progress)
    }

    #[allow(clippy::too_many_arguments)]
    async fn flush_embedding_rows<F, C>(
        &self,
        rows: &mut Vec<EmbeddingRow>,
        storage: &Storage,
        snapshot: &crate::config::Snapshot<()>,
        client: &Client,
        workflow: &Deadline,
        cancel: &C,
        authorize: &(impl Fn() -> Result<()> + Sync),
        progress: &mut VectorStatus,
        pending: &mut NativeBatch,
        bulk: bool,
    ) -> Result<()>
    where
        F: std::future::Future<Output = &'static str>,
        C: Fn() -> F,
    {
        if rows.is_empty() {
            return Ok(());
        }
        let config = snapshot.resolved();
        let embedded = async {
            // Starting with -0.0 also preserves a provider's -0.0 for a single chunk.
            let mut vectors = vec![vec![-0.0f32; progress.dimension as usize]; rows.len()];
            let mut chunks = Vec::new();
            // Provider calls follow first-seen scope order. Keep the original row index for
            // accumulation and native writes, including when response indices arrive out of order.
            let mut row_order: Vec<_> = (0..rows.len()).collect();
            row_order
                .sort_by_cached_key(|&row| rows.iter().position(|r| r.scope == rows[row].scope));
            for row in row_order {
                let item = &rows[row];
                if item.text.is_empty() {
                    return Err(error("PROVIDER_OUTPUT_INVALID"));
                }
                let mut start = 0;
                while start < item.text.len() {
                    let mut end = (start + 4096).min(item.text.len());
                    while !item.text.is_char_boundary(end) {
                        end -= 1;
                    }
                    chunks.push((row, &item.text[start..end], end == item.text.len()));
                    start = end;
                }
            }
            // Keep response headroom as dimensions grow; the provider still enforces its byte cap.
            let limit = (crate::provider::MAX_RESPONSE_BYTES
                / (progress.dimension as usize * 32 + 256))
                .clamp(
                    1,
                    if bulk {
                        crate::provider::MAX_EMBEDDING_BATCH
                    } else {
                        8
                    },
                );
            let mut offset = 0;
            let mut parts = 0;
            while offset < chunks.len() {
                let scope = &rows[chunks[offset].0].scope;
                let count = chunks[offset..]
                    .iter()
                    .take(limit)
                    .take_while(|(row, ..)| &rows[*row].scope == scope)
                    .count();
                let mut end = offset + count;
                let mut call = Call {
                    profile: config.config().retrieval.embedding.clone().unwrap(),
                    input: Input::Embedding { texts: Vec::new() },
                };
                loop {
                    call.input = Input::Embedding {
                        texts: chunks[offset..end]
                            .iter()
                            .map(|(_, text, _)| (*text).into())
                            .collect(),
                    };
                    if call.request(config).is_ok() || end == offset + 1 {
                        break;
                    }
                    end -= 1;
                }
                let outcome = client
                    .call_guarded(config, &call, workflow, cancel(), async {
                        storage
                            .serialized_read(|| {
                                authorize()?;
                                let domain = Domain::new(storage);
                                for (row, ..) in &chunks[offset..end] {
                                    rows[*row].check_revision(&domain)?;
                                }
                                Ok(())
                            })
                            .await
                            .map_err(|e| crate::provider::Error(e.code))
                    })
                    .await;
                if outcome.error.as_deref() == Some("INDEX_INPUT_CHANGED") {
                    return Err(error("INDEX_INPUT_CHANGED"));
                }
                progress.last_call = Some(serde_json::json!({
                    "profile":outcome.profile,"identity":outcome.identity,
                    "error":outcome.error,"trace":outcome.trace
                }));
                if let Some(code) = outcome.error {
                    return Err(error(model_error(&code)));
                }
                let output = outcome
                    .output
                    .ok_or_else(|| error("PROVIDER_OUTPUT_INVALID"))?;
                let returned = output["vectors"]
                    .as_array()
                    .filter(|items| items.len() == end - offset)
                    .ok_or_else(|| error("PROVIDER_OUTPUT_INVALID"))?;
                for (&(row, _, last_chunk), values) in chunks[offset..end].iter().zip(returned) {
                    let values = values
                        .as_array()
                        .filter(|values| values.len() == progress.dimension as usize)
                        .ok_or_else(|| error("PROVIDER_OUTPUT_INVALID"))?;
                    let vector = &mut vectors[row];
                    for (sum, value) in vector.iter_mut().zip(values) {
                        let value = value
                            .as_f64()
                            .ok_or_else(|| error("PROVIDER_OUTPUT_INVALID"))?
                            as f32;
                        if !value.is_finite() {
                            return Err(error("PROVIDER_OUTPUT_INVALID"));
                        }
                        *sum += value;
                    }
                    parts += 1;
                    if last_chunk {
                        for value in vector.iter_mut() {
                            *value /= parts as f32;
                        }
                        validate_vector(vector, progress.dimension)?;
                        parts = 0;
                    }
                }
                offset = end;
            }
            Ok(vectors)
        }
        .await;
        let vectors = match embedded {
            Ok(vectors) => vectors,
            Err(error) if error.code == "INDEX_INPUT_CHANGED" => return Err(error),
            Err(error) => {
                if let Some(call) = &mut progress.last_call
                    && call["error"].is_null()
                {
                    call["error"] = serde_json::json!(error.code);
                }
                publish_progress(
                    storage,
                    key(&progress.generation),
                    snapshot.generation(),
                    progress,
                    vec![],
                    authorize,
                )
                .await?;
                return Err(error);
            }
        };
        for (row, vector) in std::mem::take(rows).into_iter().zip(vectors) {
            storage
                .serialized_read(|| {
                    authorize()?;
                    row.check_revision(&Domain::new(storage))
                })
                .await?;
            let batch = RecordBatch::try_new(
                self.schema.clone(),
                vec![
                    Arc::new(StringArray::from(vec![row.key.as_str()])),
                    Arc::new(StringArray::from(vec![row.id.as_str()])),
                    Arc::new(UInt64Array::from(vec![row.revision])),
                    Arc::new(StringArray::from(vec![row.scope.as_str()])),
                    Arc::new(
                        FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                            [Some(vector.into_iter().map(Some))],
                            progress.dimension as i32,
                        ),
                    ),
                ],
            )
            .map_err(index_error)?;
            pending.append_only &= row.first_revision;
            pending.push(&self.table, row.key, Some(batch)).await?;
        }
        Ok(())
    }

    pub async fn search(
        &self,
        vector: &[f32],
        scope: &Scope,
        limit: usize,
        authorize: impl Fn() -> Result<()>,
    ) -> Result<Vec<(String, u64)>> {
        use super::ranking::{Ranking, RankingKey, bounded_prefix, project};
        use sha2::{Digest, Sha256};

        let filter = format!("scope = '{}'", hash(&serde_json::to_vec(scope)?));
        let nearest = |table: &Table| {
            table
                .query()
                .only_if(filter.clone())
                .select(Select::Columns(vec!["id".into(), "revision".into()]))
                .limit(limit)
                .nearest_to(vector)
                .map(|query| query.distance_type(DistanceType::Cosine).nprobes(16))
                .map_err(index_error)
        };
        authorize()?;
        if self.table.dataset().is_none() {
            let stream = nearest(&self.table)?.execute().await;
            authorize()?;
            return candidates(stream.map_err(index_error)?, limit, authorize, None).await;
        }
        // Plan, scan and project against the same native version across appends and restores.
        let table = self.table.query_snapshot().await;
        authorize()?;
        let table = table.map_err(index_error)?;
        let native = table.dataset().ok_or_else(|| error("INDEX_MISSING"))?;
        let dataset = native.get().await;
        authorize()?;
        let dataset = dataset.map_err(index_error)?;
        let cache = self.rankings.with_key_prefix(dataset.uri());
        let mut digest = Sha256::new();
        for component in vector {
            digest.update(component.to_le_bytes());
        }
        let digest: String = digest
            .finalize()
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let key = RankingKey(format!("{filter}:{limit}:{digest}"));
        let snapshot = Arc::downgrade(&dataset);
        let cached = cache.get_with_key(&key).await;
        authorize()?;
        if let Some(hit) = cached
            && hit.snapshot.ptr_eq(&snapshot)
        {
            let result = if hit.prefix.len() == hit.ids.len() {
                Ok(hit.prefix.to_vec())
            } else {
                let rows = project(&dataset, &hit.ids, limit).await;
                #[cfg(test)]
                self.projections
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                rows
            };
            authorize()?;
            return result;
        }
        let mut ids = Vec::new();
        let result = if self.group_search
            && let Some(rows) =
                segments::search(&dataset, vector, &filter, limit, &mut ids, &authorize).await?
        {
            rows
        } else {
            #[cfg(test)]
            self.ordinary_scans
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let stream = nearest(&table)?.with_row_id().execute().await;
            authorize()?;
            candidates(
                stream.map_err(index_error)?,
                limit,
                &authorize,
                Some(&mut ids),
            )
            .await?
        };
        if !ids.is_empty() {
            cache
                .insert_with_key(
                    &key,
                    Arc::new(Ranking {
                        projection: None,
                        snapshot,
                        ids: ids.into_boxed_slice(),
                        prefix: bounded_prefix(
                            &result,
                            result.len(),
                            cache.capacity_bytes().unwrap_or(0) / 32,
                        ),
                    }),
                )
                .await;
            authorize()?;
        }
        Ok(result)
    }
}

pub(super) fn validate_vector(vector: &[f32], dimension: u32) -> Result<()> {
    if vector.len() != dimension as usize
        || vector.iter().any(|v| !v.is_finite())
        || !vector.iter().any(|v| *v != 0.0)
    {
        return Err(error("PROVIDER_OUTPUT_INVALID"));
    }
    Ok(())
}

pub(crate) fn model_error(code: &str) -> &'static str {
    match code {
        "READ_DENIED" => "READ_DENIED",
        "CANCELLED" => "CANCELLED",
        "PROVIDER_INTERRUPTED" => "PROVIDER_INTERRUPTED",
        "WORKFLOW_TIMEOUT" => "WORKFLOW_TIMEOUT",
        "QUEUE_TIMEOUT" => "QUEUE_TIMEOUT",
        "PROVIDER_TIMEOUT" => "PROVIDER_TIMEOUT",
        "PROVIDER_OUTPUT_INVALID" => "PROVIDER_OUTPUT_INVALID",
        "PROVIDER_RATE_LIMITED" => "PROVIDER_RATE_LIMITED",
        _ => "MODEL_UNAVAILABLE",
    }
}

#[derive(Deserialize, Serialize, Eq, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ActiveVector {
    pub generation: String,
    pub config_generation: u64,
}
fn active_key(generation: &str) -> RecordKey {
    RecordKey {
        kind: RecordKind::State,
        id: if generation == GENERATION {
            "search/vector-active".into()
        } else {
            format!("search/vector-active/{}", hash(generation.as_bytes()))
        },
    }
}
pub(crate) fn active_vector(storage: &Storage) -> Result<Option<ActiveVector>> {
    active_vector_for(storage, &super::status(storage)?.generation)
}
pub(super) fn published_rows(storage: &Storage, generation: &str) -> Result<usize> {
    let row = storage
        .current(&key(generation))?
        .ok_or_else(|| error("INDEX_NOT_READY"))?;
    let progress: VectorStatus = serde_json::from_str(&row.content)?;
    if !storage.locally_written(row.commit_seq)?
        || progress.generation != generation
        || progress.watermark > storage.sequence()?
    {
        return Err(error("INDEX_CORRUPT"));
    }
    Ok(progress.indexed_rows)
}
pub(super) fn active_vector_for(storage: &Storage, lexical: &str) -> Result<Option<ActiveVector>> {
    let active = match storage.current(&active_key(lexical))? {
        Some(row) if storage.locally_written(row.commit_seq)? => {
            Some(serde_json::from_str::<ActiveVector>(&row.content)?)
        }
        _ => None,
    };
    if active.as_ref().is_some_and(|v| {
        v.config_generation == 0
            || v.generation.len() != 64
            || !v.generation.bytes().all(|b| b.is_ascii_hexdigit())
    }) {
        return Err(error("INDEX_CORRUPT"));
    }
    Ok(active)
}
pub(crate) async fn activate_vector(
    storage: &Storage,
    progress: &Status,
    snapshot: &crate::config::Snapshot<()>,
    target: u64,
    authorize: &(impl Fn() -> Result<()> + Sync),
) -> Result<()> {
    let Some(vector) = &progress.vector else {
        return Ok(());
    };
    if vector.watermark < target || progress.lexical_watermark < target {
        return Err(error("INDEX_NOT_READY"));
    }
    let candidate = ActiveVector {
        generation: vector.generation.clone(),
        config_generation: snapshot.generation(),
    };
    if active_vector_for(storage, &progress.generation)?
        .is_some_and(|v| v == candidate || v.config_generation > candidate.config_generation)
    {
        return Ok(());
    }
    let active_key = active_key(&progress.generation);
    let current = storage.current(&active_key)?;
    storage
        .commit_checked(|| {
            authorize()?;
            Ok(CommitRequest {
                request_id: format!(
                    "vector-active/{}/{}",
                    candidate.config_generation, candidate.generation
                ),
                config_generation: snapshot.generation(),
                policy_revision: None,
                changes: vec![Change {
                    key: active_key,
                    expected_revision: current.map(|r| r.commit_seq),
                    content: serde_json::to_string(&candidate)?,
                }],
            })
        })
        .await?;
    Ok(())
}
