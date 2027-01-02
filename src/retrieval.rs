//! Rebuildable disk search; authority remains in Storage and Domain.
mod batch;
mod keyword;
mod lexical;
mod ranking;
#[cfg(test)]
mod tests;
mod vector;
use batch::NativeBatch;
pub(crate) use batch::SyncMode;
use std::sync::Arc;
pub use vector::VectorStatus;
pub(crate) use vector::model_error;
pub(crate) use vector::{activate_vector, active_vector};

use arrow_array::{Array, RecordBatch, RecordBatchIterator, StringArray, UInt64Array};
use arrow_schema::{DataType, Field, Schema};
use futures::TryStreamExt;
use lance::cache::{LanceCache, QuickCacheBackend};
use lance::deps::datafusion::arrow::buffer::BooleanBuffer;
use lancedb::{
    Connection, ObjectStoreRegistry, Session, Table,
    index::{
        Index as NativeIndex,
        scalar::{BTreeIndexBuilder, FtsIndexBuilder},
    },
    query::{ExecutableQuery, QueryBase, Select},
};
use serde::{Deserialize, Serialize};

use crate::config::ResolvedConfig;
use crate::domain::{Domain, Scope};
use crate::storage::{
    Change, CommitRequest, ReadPoint, RecordKey, RecordKind, Result, Storage, StorageError, hash,
};

const GENERATION: &str = "lexical-icu-v1";
const TABLE: &str = "memory_lexical_v1";
const MAX_LEXICAL_SEGMENTS: usize = 4;
const COMPLETION_RANGE: usize = 2048;
const NATIVE_BATCH_ROWS: usize = 256;
fn error(code: &'static str) -> StorageError {
    StorageError::new(code)
}
fn index_error<E>(_: E) -> StorageError {
    error("INDEX_IO")
}

async fn native_row_count(table: &Table) -> Result<usize> {
    let Some(wrapper) = table.dataset() else {
        return table.count_rows(None).await.map_err(index_error);
    };
    let dataset = wrapper.get().await.map_err(index_error)?;
    match dataset
        .manifest_row_count()
        .map_err(|_| error("INDEX_CORRUPT"))?
    {
        Some(rows) => Ok(rows),
        None => dataset.count_rows(None).await.map_err(index_error),
    }
}

// LanceDB replaces the Dataset even on a no-op. Keep exact-snapshot rankings
// only while this native operation leaves the original manifest untouched.
async fn maintain_dataset<T>(
    table: &Table,
    update: impl AsyncFnOnce(&mut lance::Dataset) -> lance::Result<T>,
) -> Result<()> {
    let wrapper = table.dataset().ok_or_else(|| error("INDEX_MISSING"))?;
    wrapper.ensure_mutable().map_err(index_error)?;
    let current = wrapper.get().await.map_err(index_error)?;
    let mut next = (*current).clone();
    update(&mut next).await.map_err(index_error)?;
    if !Arc::ptr_eq(&current.manifest, &next.manifest) {
        wrapper.update(next);
    }
    Ok(())
}

fn state_key() -> RecordKey {
    RecordKey {
        kind: RecordKind::State,
        id: "search/lexical-v1".into(),
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Sync,
    Rebuild,
    Search { query: String, scope: Scope },
}
impl Request {
    pub fn validate(&self) -> Result<()> {
        if let Self::Search { query, scope } = self
            && (query.trim().is_empty() || query.len() > 2048 || !scope.contains(scope))
        {
            return Err(error("INVALID_SEARCH"));
        }
        Ok(())
    }

    pub fn workflow_budget(
        &self,
        config: &ResolvedConfig,
        vector_config: &ResolvedConfig,
        pending: u64,
    ) -> Result<std::time::Duration> {
        if config.config().timeouts.workflow != "auto" {
            return Ok(config.timeouts().workflow);
        }
        let batches = if matches!(self, Self::Sync | Self::Rebuild) {
            pending.div_ceil(32).max(1)
        } else {
            1
        };
        let mut budget = std::time::Duration::from_millis(
            u64::try_from(
                config
                    .timeouts()
                    .tools
                    .as_millis()
                    .checked_mul(batches as u128)
                    .ok_or_else(|| error("CONFIG_INVALID"))?,
            )
            .map_err(|_| error("CONFIG_INVALID"))?,
        );
        let embedding_calls = match self {
            Self::Search { .. } => 1,
            // Each authority transaction has at most64 changes; a32KiB claim has at most9 UTF-8 chunks.
            Self::Sync | Self::Rebuild => pending
                .checked_mul(64 * 9)
                .ok_or_else(|| error("CONFIG_INVALID"))?,
        };
        let rerank_calls = if matches!(self, Self::Search { .. }) {
            config.config().retrieval.max_candidates as u64
        } else {
            0
        };
        for (model_config, profile, calls) in [
            (
                vector_config,
                &vector_config.config().retrieval.embedding,
                embedding_calls,
            ),
            (config, &config.config().retrieval.reranker, rerank_calls),
        ] {
            if let Some(profile) = profile {
                let milliseconds = model_config.timeouts().providers[profile]
                    .as_millis()
                    .checked_add(model_config.timeouts().queue.as_millis())
                    .and_then(|v| v.checked_mul(calls as u128))
                    .and_then(|v| u64::try_from(v).ok())
                    .ok_or_else(|| error("CONFIG_INVALID"))?;
                budget = budget
                    .checked_add(std::time::Duration::from_millis(milliseconds))
                    .ok_or_else(|| error("CONFIG_INVALID"))?;
            }
        }
        Ok(budget)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub generation: String,
    pub lexical_watermark: u64,
    pub indexed_rows: usize,
    #[serde(default)]
    pub vector: Option<VectorStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    candidate_vector: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) discarding: bool,
}

fn publication_key(generation: &str) -> RecordKey {
    RecordKey {
        kind: RecordKind::State,
        id: format!("search/native-publication/{}", hash(generation.as_bytes())),
    }
}

type NativePublication = std::collections::BTreeMap<String, (u64, String)>;

pub(crate) fn publication(
    storage: &Storage,
    generation: &str,
) -> Result<Option<NativePublication>> {
    match storage.current(&publication_key(generation))? {
        Some(row) if storage.locally_written(row.commit_seq)? => {
            Ok(Some(serde_json::from_str(&row.content)?))
        }
        _ => Ok(None),
    }
}

fn pending_key() -> RecordKey {
    RecordKey {
        kind: RecordKind::State,
        id: "search/lexical-rebuild".into(),
    }
}

fn empty_progress(generation: String) -> Status {
    Status {
        generation,
        lexical_watermark: 0,
        indexed_rows: 0,
        vector: None,
        candidate_vector: None,
        discarding: false,
    }
}

fn validate_progress(storage: &Storage, progress: &Status) -> Result<()> {
    validate_progress_at(progress, || storage.sequence())
}

fn validate_progress_at(progress: &Status, sequence: impl FnOnce() -> Result<u64>) -> Result<()> {
    if !valid_generation(&progress.generation) || progress.lexical_watermark > sequence()? {
        return Err(error("INDEX_CORRUPT"));
    }
    Ok(())
}

pub fn status(storage: &Storage) -> Result<Status> {
    status_at(&storage.latest_read_point()?)
}

fn status_at(point: &ReadPoint) -> Result<Status> {
    let progress = point
        .get(&state_key())?
        .map(|row| serde_json::from_str::<Status>(&row.content))
        .transpose()?
        .unwrap_or_else(|| empty_progress(GENERATION.into()));
    validate_progress_at(&progress, || Ok(point.validated_at_seq))?;
    Ok(progress)
}

pub(crate) fn pending_rebuild(storage: &Storage) -> Result<Option<Status>> {
    let Some(row) = storage.current(&pending_key())? else {
        return Ok(None);
    };
    if !storage.locally_written(row.commit_seq)? {
        return Ok(None);
    }
    let pending = serde_json::from_str::<Option<Status>>(&row.content)?;
    if let Some(progress) = &pending {
        validate_progress(storage, progress)?;
        if progress
            .candidate_vector
            .as_ref()
            .is_some_and(|id| id.len() != 64 || !id.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(error("INDEX_CORRUPT"));
        }
    }
    Ok(pending)
}

fn valid_generation(generation: &str) -> bool {
    generation == GENERATION
        || generation
            .strip_prefix(&format!("{GENERATION}-"))
            .is_some_and(|v| v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit()))
}

fn table_name(generation: &str) -> String {
    if generation == GENERATION {
        TABLE.into()
    } else {
        format!("{TABLE}_{}", hash(generation.as_bytes()))
    }
}

pub(crate) struct IndexOwner {
    budget_mib: u32,
    connection: Connection,
    search_cache: LanceCache,
    term_rows: LanceCache,
}

#[derive(Default)]
pub(crate) struct IndexCache {
    pub(crate) published: Option<Arc<Index>>,
    owner: std::sync::Weak<IndexOwner>,
}

impl IndexCache {
    pub(crate) fn open_budget_mib(&self) -> Option<u32> {
        self.owner.upgrade().map(|owner| owner.budget_mib)
    }

    pub(crate) async fn owner(&mut self, config: &ResolvedConfig) -> Result<Arc<IndexOwner>> {
        let budget = config.config().runtime.memory_budget_mib;
        if let Some(owner) = self.owner.upgrade() {
            if owner.budget_mib == budget {
                return Ok(owner);
            }
            if self
                .published
                .as_ref()
                .is_some_and(|index| Arc::strong_count(index) > 1)
            {
                return Err(error("RESOURCE_BUSY"));
            }
            self.published = None;
            if Arc::strong_count(&owner) > 1 {
                return Err(error("RESOURCE_BUSY"));
            }
        }
        let owner = Arc::new(IndexOwner::open(config).await?);
        self.owner = Arc::downgrade(&owner);
        Ok(owner)
    }
}

pub struct Index {
    pub budget_mib: u32,
    pub(crate) owner: Arc<IndexOwner>,
    generation: String,
    pending: bool,
    table: Table,
    schema: Arc<Schema>,
    maintained_version: std::sync::atomic::AtomicU64,
    deferred_prune: tokio::sync::Mutex<Option<DeferredPrune>>,
    vector: tokio::sync::Mutex<VectorHandles>,
}

struct DeferredPrune {
    config_generation: u64,
    versions: [Option<(String, u64)>; 2],
}

#[derive(Default)]
struct VectorHandles {
    current: Option<Arc<vector::VectorIndex>>,
    // Switching models must not fork a live writer's snapshot or pin unused tables.
    live: Vec<std::sync::Weak<vector::VectorIndex>>,
}

impl IndexOwner {
    async fn manifest(
        table: &Table,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<(u64, String)> {
        use sha2::{Digest, Sha256};
        let dataset = table
            .dataset()
            .ok_or_else(|| error("INDEX_CORRUPT"))?
            .get()
            .await
            .map_err(index_error)?;
        let location = dataset.manifest_location();
        let store = dataset.object_store(None).await.map_err(index_error)?;
        let reader = store.open(&location.path).await.map_err(index_error)?;
        let size = reader.size().await.map_err(index_error)?;
        let mut digest = Sha256::new();
        for start in (0..size).step_by(65536) {
            authorize()?;
            digest.update(
                reader
                    .get_range(start..start.saturating_add(65536).min(size))
                    .await
                    .map_err(index_error)?,
            );
        }
        Ok((
            location.version,
            digest
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect(),
        ))
    }

    // The daemon holds exclusive cache ownership before discarding any old native table.
    pub(crate) async fn finish_retirement(
        &self,
        storage: &Storage,
        config_generation: u64,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        let row = storage
            .current(&state_key())?
            .ok_or_else(|| error("INDEX_NOT_READY"))?;
        let published: Status = serde_json::from_str(&row.content)?;
        validate_progress(storage, &published)?;
        if !storage.locally_written(row.commit_seq)?
            || pending_rebuild(storage)?.is_none_or(|p| p.generation != published.generation)
        {
            return Err(error("INDEX_NOT_READY"));
        }
        let current = table_name(&published.generation);
        let vector = active_vector(storage)?;
        let vector_table = vector
            .as_ref()
            .map(|v| format!("memory_vector_{}", v.generation));
        let proof =
            publication(storage, &published.generation)?.ok_or_else(|| error("INDEX_NOT_READY"))?;
        if proof.len() != 1 + usize::from(vector_table.is_some()) {
            return Err(error("INDEX_CORRUPT"));
        }
        let names = self
            .connection
            .table_names()
            .execute()
            .await
            .map_err(index_error)?;
        // Recovery may follow an unclean stop long after the pre-publication file check.
        for name in std::iter::once(&current).chain(&vector_table) {
            authorize()?;
            if !names.contains(name) {
                return Err(error("INDEX_MISSING"));
            }
            let table = self
                .connection
                .open_table(name)
                .execute()
                .await
                .map_err(index_error)?;
            if proof.get(name) != Some(&Self::manifest(&table, authorize).await?) {
                return Err(error("INDEX_CORRUPT"));
            }
            let expected = match &vector {
                Some(active) if name != &current => {
                    vector::published_rows(storage, &active.generation)?
                }
                _ => published.indexed_rows,
            };
            if table.count_rows(None).await.map_err(index_error)? != expected {
                return Err(error("INDEX_CORRUPT"));
            }
            Index::check_table_files(&table, authorize).await?;
        }
        for name in names {
            let derived = name == TABLE
                || [format!("{TABLE}_"), "memory_vector_".into()]
                    .iter()
                    .any(|prefix| {
                        name.strip_prefix(prefix).is_some_and(|v| {
                            v.len() == 64 && v.bytes().all(|b| b.is_ascii_hexdigit())
                        })
                    });
            if derived && name != current && Some(&name) != vector_table.as_ref() {
                authorize()?;
                // INDEX_IO would let a rebuild replace the verified generation on a cleanup error.
                self.connection
                    .drop_table(&name, &[])
                    .await
                    .map_err(|_| error("INDEX_PRUNE_INCOMPLETE"))?;
            }
        }
        save_pending(storage, config_generation, None, authorize).await
    }

    async fn open(config: &ResolvedConfig) -> Result<Self> {
        let root = config.config().paths.data_dir.join("search");
        crate::daemon::private_dir(&root).map_err(|e| error(e.0))?;
        let bytes = config.config().runtime.memory_budget_mib as usize * 1024 * 1024;
        let metadata_bytes = bytes / 64;
        // Keep scope bits and FST page hashes together without growing the metadata budget.
        let search_bytes = (metadata_bytes / 3).min(3 << 20);
        let search_cache =
            LanceCache::with_backend(Arc::new(QuickCacheBackend::with_capacity(search_bytes)));
        // Scope and vector scans otherwise evict the postings before the next snapshot.
        let index_bytes = bytes / 32;
        let term_bytes = (index_bytes / 2).min(16 << 20);
        let term_rows =
            LanceCache::with_backend(Arc::new(QuickCacheBackend::with_capacity(term_bytes)));
        let session = Session::new(
            index_bytes - term_bytes,
            metadata_bytes - search_bytes,
            Arc::new(ObjectStoreRegistry::default()),
        )
        .with_local_data_cleanup()
        .with_spill_store(Arc::new(
            lance_io::spill::LocalSpillStore::with_cap((bytes / 8) as u64).map_err(index_error)?,
        ));
        let connection = lancedb::connect(root.to_str().ok_or_else(|| error("INVALID_PATH"))?)
            .session(Arc::new(session))
            .execute()
            .await
            .map_err(index_error)?;
        Ok(Self {
            budget_mib: config.config().runtime.memory_budget_mib,
            connection,
            search_cache,
            term_rows,
        })
    }
}

impl Index {
    pub(crate) fn is_pending(&self) -> bool {
        self.pending
    }

    pub(crate) async fn mark_damaged_candidate(
        &self,
        storage: &Storage,
        generation: u64,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<bool> {
        if let Some(mut candidate) = pending_rebuild(storage)?
            && self.generation == candidate.generation
            && candidate.generation != status(storage)?.generation
            && !candidate.discarding
        {
            candidate.discarding = true;
            save_pending(storage, generation, Some(&candidate), authorize).await?;
            return Ok(true);
        }
        Ok(false)
    }

    // Validate the current native manifests before making this generation readable.
    // A cached schema, row count or FTS index can survive the loss of a data file.
    pub(crate) async fn check_candidate_files(
        &self,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        let vector = self.vector.lock().await.current.clone();
        for table in std::iter::once(&self.table).chain(vector.as_ref().map(|v| &v.table)) {
            Self::check_table_files(table, authorize).await?;
        }
        Ok(())
    }

    async fn check_table_files(
        table: &Table,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        use lance::index::DatasetIndexExt;
        authorize()?;
        let dataset = table
            .dataset()
            .ok_or_else(|| error("INDEX_CORRUPT"))?
            .get()
            .await
            .map_err(index_error)?;
        let store = dataset.object_store(None).await.map_err(index_error)?;
        for fragment in dataset.iter_fragments() {
            authorize()?;
            if fragment.deletion_file.is_some()
                || fragment
                    .referenced_lance_files()
                    .any(|f| f.base_id.is_some())
            {
                let fragment = dataset
                    .get_fragment(fragment.id as usize)
                    .ok_or_else(|| error("INDEX_CORRUPT"))?;
                fragment.validate().await.map_err(index_error)?;
            }
            for file in fragment
                .referenced_lance_files()
                .filter(|f| f.base_id.is_none())
            {
                authorize()?;
                let size = store
                    .size(&dataset.data_dir().join(file.path.as_str()))
                    .await
                    .map_err(index_error)?;
                if file.file_size_bytes.get().is_some_and(|n| n.get() != size) {
                    return Err(error("INDEX_CORRUPT"));
                }
            }
        }
        for segment in dataset.load_indices().await.map_err(index_error)?.iter() {
            authorize()?;
            let files = segment
                .files
                .as_ref()
                .ok_or_else(|| error("INDEX_CORRUPT"))?;
            if segment.base_id.is_some() {
                return Err(error("INDEX_CORRUPT"));
            }
            let directory = dataset.indices_dir().join(segment.uuid.to_string());
            for file in files {
                authorize()?;
                let size = store
                    .size(&directory.clone().join(file.path.as_str()))
                    .await
                    .map_err(index_error)?;
                if size != file.size_bytes {
                    return Err(error("INDEX_CORRUPT"));
                }
            }
        }
        Ok(())
    }

    pub async fn open(config: &ResolvedConfig, storage: &Storage) -> Result<Self> {
        Self::open_generation(
            Arc::new(IndexOwner::open(config).await?),
            status(storage)?,
            false,
        )
        .await
    }

    pub(crate) async fn open_generation(
        owner: Arc<IndexOwner>,
        progress: Status,
        pending: bool,
    ) -> Result<Self> {
        let name = table_name(&progress.generation);
        let connection = &owner.connection;
        let schema = Arc::new(Schema::new(vec![
            Field::new("key", DataType::Utf8, false),
            Field::new("id", DataType::Utf8, false),
            Field::new("revision", DataType::UInt64, false),
            Field::new("scope", DataType::Utf8, false),
            Field::new("body", DataType::Utf8, false),
        ]));
        let table = if connection
            .table_names()
            .execute()
            .await
            .map_err(index_error)?
            .iter()
            .any(|n| n == &name)
        {
            connection
                .open_table(&name)
                .execute()
                .await
                .map_err(index_error)?
        } else {
            if progress.lexical_watermark > 0 {
                return Err(error("INDEX_MISSING"));
            }
            let batch = RecordBatch::new_empty(schema.clone());
            connection
                .create_table(
                    &name,
                    Box::new(RecordBatchIterator::new(vec![Ok(batch)], schema.clone()))
                        as Box<dyn arrow_array::RecordBatchReader + Send>,
                )
                .execute()
                .await
                .map_err(index_error)?
        };
        if table.schema().await.map_err(index_error)? != schema {
            return Err(error("INDEX_CORRUPT"));
        }
        Ok(Self {
            budget_mib: owner.budget_mib,
            owner,
            generation: progress.generation,
            pending,
            table,
            schema,
            maintained_version: std::sync::atomic::AtomicU64::new(0),
            deferred_prune: Default::default(),
            vector: Default::default(),
        })
    }

    pub(crate) async fn start_rebuild(
        storage: &Storage,
        id: &str,
        config_generation: u64,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<Status> {
        let published = status(storage)?.generation;
        if let Some(pending) = pending_rebuild(storage)? {
            if pending.generation == published {
                return Err(error("INDEX_NOT_READY"));
            }
            return Ok(pending);
        }
        Self::fresh_rebuild(storage, id, config_generation, authorize).await
    }

    pub(crate) async fn fresh_rebuild(
        storage: &Storage,
        id: &str,
        config_generation: u64,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<Status> {
        let published = status(storage)?.generation;
        let suffix = hash(&serde_json::to_vec(&("rebuild", published, id))?);
        let progress = empty_progress(format!("{GENERATION}-{suffix}"));
        save_pending(storage, config_generation, Some(&progress), authorize).await?;
        Ok(progress)
    }

    // The service holds the sole builder throughout this operation. A candidate cannot
    // acquire search readers until its generation becomes the published one.
    pub(crate) async fn open_candidate(
        storage: &Storage,
        owner: &Arc<IndexOwner>,
        config: &crate::config::Snapshot<()>,
        mut pending: Status,
        job: &str,
        mut repair: bool,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<Self> {
        loop {
            if pending.generation == status(storage)?.generation {
                return Err(error("INDEX_GENERATION_MISMATCH"));
            }
            let vector = vector::status(storage, config.resolved(), &pending.generation)?
                .map(|v| v.generation);
            let changed = matches!((&pending.candidate_vector, &vector), (Some(owned), Some(wanted)) if owned != wanted);
            if !pending.discarding && !changed {
                if pending.candidate_vector.is_none() && vector.is_some() {
                    // Record ownership before opening or creating this native vector table.
                    pending.candidate_vector.clone_from(&vector);
                    save_pending(storage, config.generation(), Some(&pending), authorize).await?;
                }
                authorize()?;
                let opened = async {
                    let index = Self::open_generation(owner.clone(), pending.clone(), true).await?;
                    if vector.is_some() {
                        index.vector_index(storage, config.resolved()).await?;
                    }
                    Ok(index)
                }
                .await;
                match opened {
                    Err(StorageError {
                        code: "INDEX_MISSING" | "INDEX_CORRUPT" | "INDEX_IO",
                        ..
                    }) if repair => (),
                    result => return result,
                }
            }
            Self::discard_candidate(storage, owner, config.generation(), &mut pending, authorize)
                .await?;
            let next = hash(&serde_json::to_vec(&("repair", &pending.generation, job))?);
            pending = empty_progress(format!("{GENERATION}-{next}"));
            save_pending(storage, config.generation(), Some(&pending), authorize).await?;
            // A newly created table failing to open must surface the real storage error.
            repair = false;
        }
    }

    // A model switch records the discard under the new config, immediately after
    // the old config's candidate. Require both local receipts and the exact transition.
    fn switched_candidate_owner(
        storage: &Storage,
        pending: &Status,
        current: u64,
    ) -> Result<Option<(u64, u64)>> {
        let key = pending_key();
        let Some(marker) = storage.current(&key)? else {
            return Ok(None);
        };
        let Some(seq) = marker.previous else {
            return Ok(None);
        };
        let Some(before) = storage.revision(&key, seq)? else {
            return Ok(None);
        };
        let mut building = pending.clone();
        building.discarding = false;
        if !storage.locally_written(seq)?
            || marker.content != serde_json::to_string(pending)?
            || before.content != serde_json::to_string(&building)?
        {
            return Ok(None);
        }
        let generation = |row: &crate::storage::Revision| -> Result<Option<u64>> {
            let id = progress_request_id(&key, row.previous, &row.content);
            Ok(storage
                .receipt(&id)?
                .filter(|r| {
                    r.request_id == id
                        && r.commit_seq == row.commit_seq
                        && r.revisions
                            .iter()
                            .any(|v| v.key == key && v.commit_seq == row.commit_seq)
                })
                .map(|r| r.config_generation))
        };
        if generation(&marker)? != Some(current) {
            return Ok(None);
        }
        Ok(generation(&before)?
            .filter(|&g| g > 0 && g < current)
            .map(|g| (g, seq)))
    }

    pub(crate) async fn resume_discard(
        storage: &Storage,
        owner: &Arc<IndexOwner>,
        config: &crate::config::Snapshot<()>,
        prior_config: impl FnOnce(u64, u64) -> Result<Option<Arc<crate::config::Snapshot<()>>>>,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        // Recheck ownership after the builder and native readers have been excluded.
        let Some(mut pending) = pending_rebuild(storage)? else {
            return Ok(());
        };
        if !pending.discarding
            || pending.generation == GENERATION
            || storage
                .current(&publication_key(&pending.generation))?
                .is_some()
        {
            return Ok(());
        }
        let Some(row) = storage.current(&state_key())? else {
            return Ok(());
        };
        if !storage.locally_written(row.commit_seq)? {
            return Ok(());
        }
        let published: Status = serde_json::from_str(&row.content)?;
        validate_progress(storage, &published)?;
        if published.generation == pending.generation
            || published.discarding
            || published.candidate_vector.is_some()
        {
            return Ok(());
        }
        if let Some(owned) = &pending.candidate_vector {
            let Some(wanted) = vector::status(storage, config.resolved(), &pending.generation)?
            else {
                return Ok(());
            };
            if wanted.generation != *owned {
                let Some((generation, seq)) =
                    Self::switched_candidate_owner(storage, &pending, config.generation())?
                else {
                    return Ok(());
                };
                let Some(prior) = prior_config(generation, seq)? else {
                    return Ok(());
                };
                if prior.generation() != generation
                    || vector::status(storage, prior.resolved(), &pending.generation)?
                        .is_none_or(|v| v.generation != *owned)
                {
                    return Ok(());
                }
            }
        }
        // Keep the intent so the next admitted sync can create its replacement.
        Self::discard_candidate(storage, owner, config.generation(), &mut pending, authorize).await
    }

    async fn discard_candidate(
        storage: &Storage,
        owner: &Arc<IndexOwner>,
        generation: u64,
        pending: &mut Status,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        // The marker survives a crash after either drop. Retrying the cleanup can only
        // address this candidate's recorded tables and never requires opening a damaged table.
        if let Some(active) = active_vector(storage)?
            && pending.candidate_vector.as_ref() == Some(&active.generation)
        {
            return Err(error("INDEX_GENERATION_MISMATCH"));
        }
        if !pending.discarding {
            pending.discarding = true;
            save_pending(storage, generation, Some(pending), authorize).await?;
        }
        let connection = &owner.connection;
        let vector_table = pending
            .candidate_vector
            .as_ref()
            .map(|id| format!("memory_vector_{id}"));
        for name in vector_table
            .into_iter()
            .chain([table_name(&pending.generation)])
        {
            authorize()?;
            match connection.drop_table(&name, &[]).await {
                Ok(()) | Err(lancedb::Error::TableNotFound { .. }) => (),
                Err(e) => return Err(index_error(e)),
            }
        }
        Ok(())
    }

    pub(crate) async fn reset_imported_generation(
        storage: &Storage,
        archive: &str,
        config_generation: u64,
    ) -> Result<()> {
        let generation = format!(
            "{GENERATION}-{}",
            hash(format!("import/{archive}").as_bytes())
        );
        publish_progress(
            storage,
            state_key(),
            config_generation,
            &empty_progress(generation),
            vec![],
            &|| Ok(()),
        )
        .await
    }

    pub(crate) async fn publish_rebuild(
        owner: &IndexOwner,
        storage: &Storage,
        progress: &Status,
        config_generation: u64,
        target: u64,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        let mut pending = pending_rebuild(storage)?.ok_or_else(|| error("INDEX_NOT_READY"))?;
        if pending.generation != progress.generation
            || pending.discarding
            || pending.lexical_watermark < target
            || progress
                .vector
                .as_ref()
                .is_some_and(|v| v.watermark < target)
        {
            return Err(error("INDEX_NOT_READY"));
        }
        let mut proof = std::collections::BTreeMap::new();
        let lexical = table_name(&pending.generation);
        let vector = vector::active_vector_for(storage, &pending.generation)?
            .map(|v| format!("memory_vector_{}", v.generation));
        for name in std::iter::once(lexical).chain(vector) {
            authorize()?;
            let table = owner
                .connection
                .open_table(&name)
                .execute()
                .await
                .map_err(index_error)?;
            proof.insert(name, IndexOwner::manifest(&table, authorize).await?);
        }
        let key = publication_key(&pending.generation);
        let witness = Change {
            expected_revision: storage.current(&key)?.map(|r| r.commit_seq),
            key,
            content: serde_json::to_string(&proof)?,
        };
        pending.candidate_vector = None;
        #[cfg(test)]
        crate::storage::crash_tests::checkpoint("rebuild-before-activation");
        publish_progress(
            storage,
            state_key(),
            config_generation,
            &pending,
            vec![witness],
            authorize,
        )
        .await?;
        #[cfg(test)]
        crate::storage::crash_tests::checkpoint("rebuild-after-activation");
        Ok(())
    }

    // This is a placement hint. Native optimization still validates and handles older manifests.
    async fn lexical_merge_count(&self) -> Option<usize> {
        use lance::index::DatasetIndexExt;
        let dataset = self.table.dataset()?.get().await.ok()?;
        let indices = dataset.load_indices().await.ok()?;
        if indices.len() > 3 * MAX_LEXICAL_SEGMENTS {
            return None;
        }
        let coverage = |name: &'static str| {
            indices
                .iter()
                .filter(move |s| s.name == name)
                .map(|s| s.fragment_bitmap.as_ref())
        };
        let segments = coverage("body_idx").collect::<Option<Vec<_>>>()?;
        if segments.is_empty()
            || indices.len() != segments.len().checked_mul(3)?
            || ["scope_idx", "key_idx"]
                .into_iter()
                .any(|name| !coverage(name).eq(segments.iter().copied().map(Some)))
        {
            return None;
        }

        let mut sizes = vec![0usize; segments.len()];
        let mut unmatched = segments
            .iter()
            .try_fold(0u64, |n, s| n.checked_add(s.len()))?;
        let mut incoming = 0usize;
        let mut has_deletions = false;
        for fragment in dataset.iter_fragments() {
            has_deletions |= fragment.deletion_file.is_some();
            let id = u32::try_from(fragment.id).ok()?;
            let rows = fragment.physical_rows?;
            if let Some(i) = segments.iter().position(|s| s.contains(id)) {
                sizes[i] = sizes[i].checked_add(rows)?;
                unmatched = unmatched.checked_sub(1)?;
            } else {
                incoming = incoming.checked_add(rows)?;
            }
        }
        // Each claimed fragment must match exactly one live fragment across all segments.
        if unmatched != 0
            || (has_deletions && (incoming == 0 || dataset.manifest().uses_stable_row_ids()))
        {
            return None;
        }
        let mut count = 0;
        // Lance merges a trailing suffix. Retain a large clean segment until enough rows arrive.
        if incoming == 0 {
            return Some(0);
        }
        let minimum = (sizes.len() + 1).saturating_sub(MAX_LEXICAL_SEGMENTS);
        for size in sizes.into_iter().rev() {
            if count >= minimum && size > incoming {
                break;
            }
            incoming = incoming.checked_add(size)?;
            count += 1;
        }
        // A separate tail can rely on the row-address deletion mask without rewriting old segments.
        (!has_deletions || count == 0).then_some(count)
    }

    // Native searches include newly appended rows until the next maintenance window.
    pub(crate) async fn maintain_tables(
        &self,
        vector: Option<&vector::VectorIndex>,
        bulk: bool,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        let buffer_mib = (self.budget_mib / 64).clamp(1, 8) as usize;
        use lance::index::DatasetIndexExt;
        use lancedb::table::OptimizeOptions;
        // A vector partition split can reload every existing delta under the daemon's memory limit.
        let lexical = (&self.table, &self.maintained_version, None);
        let vector = vector.map(|v| (&v.table, &v.maintained_version, Some(v)));
        for (table, maintained, vector) in std::iter::once(lexical).chain(vector) {
            authorize()?;
            let version = table.version().await.map_err(index_error)?;
            if maintained.load(std::sync::atomic::Ordering::Relaxed) == version {
                continue;
            }
            let max_fragments = 64;
            let max_rows = if bulk { 16384 } else { 1024 };
            let excluded_fragment_ids = match vector {
                None => lexical::compaction_exclusions(table, max_fragments, max_rows).await?,
                Some(v) => v.compaction_exclusions(version).await?,
            };
            let options = lancedb::table::CompactionOptions {
                target_rows_per_fragment: if bulk { 8192 } else { 512 },
                max_rows_per_group: if bulk { 512 } else { 128 },
                max_bytes_per_file: Some(
                    (self.budget_mib as usize / 16).clamp(1, 32) * 1024 * 1024,
                ),
                num_threads: Some(1),
                batch_size: Some(buffer_mib * 2),
                io_buffer_size: Some((buffer_mib * 1024 * 1024) as u64),
                max_source_fragments: Some(max_fragments),
                max_source_rows: Some(max_rows),
                excluded_fragment_ids,
                // Cover valid wide rows without increasing the scan buffer.
                max_source_bytes: Some(256 * 1024 * 1024),
                ..Default::default()
            };
            maintain_dataset(table, async move |dataset| {
                lance::dataset::optimize::compact_files(dataset, options, None).await
            })
            .await?;
            authorize()?;
            let options = if let Some(vector) = vector {
                vector
                    .cover_large_tail(native_row_count(table).await?, authorize)
                    .await?;
                OptimizeOptions::append()
            } else if let Some(count) = self.lexical_merge_count().await {
                OptimizeOptions::merge(count)
            } else {
                lexical::extend_segmented_tail(table, self.budget_mib, authorize).await?;
                authorize()?;
                OptimizeOptions::default()
            };
            maintain_dataset(table, async |dataset| {
                dataset.optimize_indices(&options).await
            })
            .await?;
            // The daemon serializes native writers; metadata-only outbox work needs no repeat scan.
            maintained.store(
                table.version().await.map_err(index_error)?,
                std::sync::atomic::Ordering::Relaxed,
            );
        }
        Ok(())
    }

    fn record_prune(
        previous: &mut Option<(String, u64)>,
        name: &str,
        version: u64,
        stats: Option<lance::dataset::cleanup::RemovalStats>,
    ) -> Result<()> {
        if stats.is_none_or(|s| s.failed_deletes != 0) {
            // INDEX_IO would mark a healthy rebuild as damaged and discard it.
            return Err(error("INDEX_PRUNE_INCOMPLETE"));
        }
        *previous = Some((name.to_owned(), version));
        Ok(())
    }

    // The daemon holds the cache lock and proves no query owns this index before pruning.
    pub(crate) async fn prune_versions(
        &self,
        vector: Option<&vector::VectorIndex>,
        pruned_versions: &mut [Option<(String, u64)>; 2],
        complete: bool,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        let tables = std::iter::once(&self.table).chain(vector.map(|v| &v.table));
        for (table, previous) in tables.zip(pruned_versions) {
            authorize()?;
            let version = table.version().await.map_err(index_error)?;
            // The final sweep also reclaims files that aged into eligibility during this job.
            if !complete
                && previous
                    .as_ref()
                    .is_some_and(|(name, v)| name == table.name() && *v == version)
            {
                continue;
            }
            // Reading the version awaited I/O; check the lease at the deletion boundary.
            authorize()?;
            let stats = table
                .optimize(lancedb::table::OptimizeAction::Prune {
                    older_than: Some(chrono::Duration::zero()),
                    delete_unverified: Some(false),
                    error_if_tagged_old_versions: Some(true),
                })
                .await
                .map_err(index_error)?;
            Self::record_prune(previous, table.name(), version, stats.prune)?;
        }
        Ok(())
    }

    pub(crate) async fn set_deferred_prune(&self, generation: Option<u64>) {
        *self.deferred_prune.lock().await = generation.map(|config_generation| DeferredPrune {
            config_generation,
            versions: [None, None],
        });
    }

    pub(crate) async fn prune_deferred(
        &self,
        storage: &Storage,
        snapshot: &crate::config::Snapshot<()>,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<()> {
        let mut pending = self.deferred_prune.lock().await;
        let Some(work) = pending
            .as_mut()
            .filter(|p| p.config_generation == snapshot.generation())
        else {
            return Ok(());
        };
        let config = snapshot.resolved();
        let progress = Self::status(storage, config)?;
        if progress.generation != self.generation {
            return Err(error("INDEX_INTERRUPTED"));
        }
        // An older reader can replace the cached vector after the writer finishes.
        let vector = if let Some(requested) = progress.vector
            && requested.watermark > 0
            && active_vector(storage)?
                .is_some_and(|active| active.generation == requested.generation)
        {
            authorize()?;
            Some(self.vector_index(storage, config).await?)
        } else {
            None
        };
        // A pause after the lexical sweep must not starve the vector sweep.
        self.prune_versions(vector.as_deref(), &mut work.versions, false, authorize)
            .await?;
        *pending = None;
        Ok(())
    }

    pub(crate) async fn vector_index(
        &self,
        storage: &Storage,
        config: &ResolvedConfig,
    ) -> Result<Arc<vector::VectorIndex>> {
        let progress = vector::status(storage, config, &self.generation)?
            .ok_or_else(|| error("MODEL_NOT_CONFIGURED"))?;
        let mut handles = self.vector.lock().await;
        if let Some(current) = &handles.current
            && current.generation == progress.generation
        {
            return Ok(current.clone());
        }
        handles.live.retain(|v| v.strong_count() != 0);
        let index = if let Some(live) = handles
            .live
            .iter()
            .filter_map(std::sync::Weak::upgrade)
            .find(|v| v.generation == progress.generation)
        {
            live
        } else {
            let opened = Arc::new(
                vector::VectorIndex::open(&self.owner, &progress, &self.generation).await?,
            );
            handles.live.push(Arc::downgrade(&opened));
            opened
        };
        handles.current = Some(index.clone());
        Ok(index)
    }

    pub fn status(storage: &Storage, config: &ResolvedConfig) -> Result<Status> {
        // The vector key depends on the lexical generation. Observe both at one commit.
        let point = storage.latest_read_point()?;
        let mut progress = status_at(&point)?;
        progress.vector = vector::status_with(config, &progress.generation, || Ok(point))?;
        Ok(progress)
    }

    pub(crate) fn remaining_sync(
        storage: &Storage,
        config: &ResolvedConfig,
        target: u64,
        another_sync: bool,
    ) -> Result<u64> {
        let progress = match pending_rebuild(storage)? {
            Some(candidate) if candidate.generation != status(storage)?.generation => {
                // Another admitted sync may retire this candidate for its own pinned model.
                if another_sync {
                    return Ok(target);
                }
                candidate
            }
            _ => status(storage)?,
        };
        let vector = vector::status(storage, config, &progress.generation)?;
        if progress.discarding
            || matches!((&progress.candidate_vector, &vector), (Some(owned), Some(wanted)) if owned != &wanted.generation)
        {
            return Ok(target);
        }
        let watermark = vector.map_or(progress.lexical_watermark, |v| {
            v.watermark.min(progress.lexical_watermark)
        });
        Ok(target.saturating_sub(watermark))
    }

    pub(crate) fn status_report(
        storage: &Storage,
        config: &ResolvedConfig,
    ) -> Result<(serde_json::Value, Option<vector::ActiveVector>)> {
        let published = Self::status(storage, config)?;
        let mut value = serde_json::to_value(&published)?;
        if let Some(mut pending) = pending_rebuild(storage)? {
            pending.vector = vector::status(storage, config, &pending.generation)?;
            value["rebuild"] = serde_json::to_value(&pending)?;
            value["rebuild"]["phase"] = if pending.generation == published.generation {
                if publication(storage, &pending.generation)?.is_none() {
                    value["rebuild"]["requires_verified_rebuild"] = true.into();
                }
                "retiring"
            } else if pending.discarding {
                "discarding"
            } else {
                "building"
            }
            .into();
        }
        let active = vector::active_vector_for(storage, &published.generation)?;
        Ok((value, active))
    }

    /// Publish one contiguous window after applying its native changes.
    pub async fn sync_batch(
        &self,
        storage: &Storage,
        target: u64,
        config_generation: u64,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<Status> {
        self.sync_window(
            storage,
            target,
            config_generation,
            &mut SyncMode::Incremental(&|| Ok(())),
            authorize,
        )
        .await
        .map(|(progress, _)| progress)
    }

    pub(crate) async fn sync_window<'a>(
        &self,
        storage: &'a Storage,
        target: u64,
        config_generation: u64,
        mode: &mut SyncMode<'_>,
        authorize: &(impl Fn() -> Result<()> + Sync),
    ) -> Result<(Status, Option<OutboxWindow<'a>>)> {
        let mut progress = storage
            .serialized_read(|| {
                authorize()?;
                if self.pending {
                    pending_rebuild(storage)?.ok_or_else(|| error("INDEX_NOT_READY"))
                } else {
                    status(storage)
                }
            })
            .await?;
        let before = progress.lexical_watermark;
        if progress.generation != self.generation {
            return Err(error("INDEX_GENERATION_MISMATCH"));
        }
        if before >= target {
            return Ok((progress, None));
        }
        let (end, mut completions) = mode.window(before, target);
        let mut changed = false;
        let mut pending = NativeBatch::new(self.owner.budget_mib);
        let mut memory_outbox = storage.memory_outbox_prefix();
        let mut page = (before, Vec::new());
        for seq in before + 1..=end {
            let offset = (seq - before) % 32;
            if offset == 0 {
                mode.check()?;
            }
            if seq > page.0 {
                // The check itself can cancel, and this same row can close the ledger.
                let last = if mode.bulk() && offset != 0 {
                    end.min(seq.saturating_add(31 - offset))
                } else {
                    seq
                };
                page = memory_outbox(seq, last)?;
            }
            let mut records = Vec::new();
            let references = if seq == page.0 {
                page.1.as_slice()
            } else {
                &[]
            };
            for reference in references {
                let key = hash(reference.key.id.as_bytes());
                let memory = storage
                    .serialized_read(|| {
                        authorize()?;
                        Domain::new(storage).active(&reference.key.id)
                    })
                    .await?;
                let outcome = completion_outcome(reference, memory.as_ref());
                records.push(Completion {
                    key_hash: key.clone(),
                    revision: reference.commit_seq,
                    outcome,
                });
                if outcome == "superseded" {
                    continue;
                }
                if !changed {
                    mode.prepare_batch(
                        &mut pending,
                        &self.table,
                        before,
                        memory.as_ref().is_some_and(|m| m.previous.is_none()),
                        authorize,
                    )
                    .await?;
                }
                if let Some(memory) = memory {
                    pending.append_only &= memory.previous.is_none();
                    let body = format!(
                        "{}\n{}\n{}\n{}",
                        memory.record.draft.claim,
                        memory.record.draft.rationale,
                        memory.record.draft.conditions.join("\n"),
                        memory.record.draft.assumptions.join("\n")
                    );
                    let scope = hash(&serde_json::to_vec(&memory.record.draft.scope)?);
                    let batch = RecordBatch::try_new(
                        self.schema.clone(),
                        vec![
                            Arc::new(StringArray::from(vec![key.as_str()])),
                            Arc::new(StringArray::from(vec![reference.key.id.as_str()])),
                            Arc::new(UInt64Array::from(vec![memory.revision.commit_seq])),
                            Arc::new(StringArray::from(vec![scope.as_str()])),
                            Arc::new(StringArray::from(vec![body.as_str()])),
                        ],
                    )
                    .map_err(index_error)?;
                    pending.push(&self.table, key, Some(batch)).await?;
                } else {
                    pending.push(&self.table, key, None).await?;
                }
                changed = true;
            }
            progress.lexical_watermark = seq;
            if completions.record(&progress.generation, seq, records)? {
                break;
            }
            // Sparse windows may otherwise scan thousands of entries without awaiting.
            if mode.bulk() && seq.is_multiple_of(32) && seq < end {
                memory_outbox = storage.memory_outbox_prefix();
                tokio::task::yield_now().await;
            }
        }
        drop(memory_outbox);
        mode.check()?;
        pending.flush(&self.table).await?;
        if progress.lexical_watermark == target
            || (!mode.bulk() && (changed || before == 0))
            || (!self.pending && before == 0)
        {
            lexical::ensure_indexes(
                &self.table,
                self.owner.budget_mib,
                self.pending,
                progress.lexical_watermark == target,
                &|| {
                    mode.check()?;
                    authorize()
                },
            )
            .await?;
        }
        progress.indexed_rows = native_row_count(&self.table).await?;
        #[cfg(test)]
        crate::storage::crash_tests::checkpoint("index-before-progress");
        // A superseded revision still has a ledger entry. Only an empty entry
        // proves that the vector pass can skip this sequence's outbox read.
        let window = match &completions {
            CompletionLedger::Range { outcomes, .. } if progress.lexical_watermark == end => {
                Some(OutboxWindow {
                    storage,
                    target,
                    before,
                    empty: BooleanBuffer::collect_bool(outcomes.len(), |i| outcomes[i].is_empty()),
                })
            }
            _ => None,
        };
        publish_progress(
            storage,
            if self.pending {
                pending_key()
            } else {
                state_key()
            },
            config_generation,
            &progress,
            completions.finish(&progress.generation, before + 1)?,
            &|| {
                mode.check()?;
                authorize()
            },
        )
        .await?;
        mode.published(&pending, progress.lexical_watermark);
        #[cfg(test)]
        crate::storage::crash_tests::checkpoint("index-after-progress");
        Ok((progress, window))
    }

    pub async fn keyword(
        &self,
        query: &str,
        scope: &Scope,
        limit: usize,
    ) -> Result<Vec<(String, u64)>> {
        Ok(self.keyword_page(query, scope, limit, limit).await?.rows)
    }

    pub(crate) async fn keyword_page(
        &self,
        query: &str,
        scope: &Scope,
        limit: usize,
        first: usize,
    ) -> Result<keyword::Page> {
        if !(1..=100).contains(&limit) || !(1..=limit).contains(&first) {
            return Err(error("INVALID_SEARCH_BUDGET"));
        }
        let scope_key = hash(&serde_json::to_vec(scope)?);
        if let Some(page) = keyword::segmented_page(self, query, &scope_key, limit, first).await? {
            return Ok(page);
        }
        let filter = format!("scope = '{scope_key}'");
        let batches = self
            .table
            .query()
            .only_if(filter)
            .select(Select::Columns(vec!["id".into(), "revision".into()]))
            .limit(limit)
            .full_text_search(
                lance_index::scalar::FullTextSearchQuery::new(query.into())
                    .with_column("body".into())
                    .map_err(index_error)?,
            )
            .execute()
            .await
            .map_err(index_error)?;
        Ok(keyword::Page {
            rows: candidates(batches, limit, || Ok(()), None).await?,
            tail: None,
        })
    }
}

// A stream can yield Pending repeatedly while one batch is being fetched.
async fn next_batch(
    stream: &mut (impl futures::TryStream<Ok = RecordBatch> + Unpin),
    authorize: &impl Fn() -> Result<()>,
) -> Result<Option<RecordBatch>> {
    std::future::poll_fn(|cx| {
        authorize()?;
        let item = std::task::ready!(std::pin::Pin::new(&mut *stream).try_poll_next(cx));
        authorize()?;
        std::task::Poll::Ready(item.transpose().map_err(index_error))
    })
    .await
}

async fn candidates(
    mut batches: lancedb::arrow::SendableRecordBatchStream,
    limit: usize,
    authorize: impl Fn() -> Result<()>,
    mut row_ids: Option<&mut Vec<u64>>,
) -> Result<Vec<(String, u64)>> {
    let mut result = Vec::new();
    while let Some(batch) = next_batch(&mut batches, &authorize).await? {
        collect_candidates(&batch, limit, &mut result)?;
        if let Some(ids) = &mut row_ids {
            let rows = batch
                .column_by_name("_rowid")
                .and_then(|a| a.as_any().downcast_ref::<UInt64Array>())
                .filter(|a| a.null_count() == 0)
                .ok_or_else(|| error("INDEX_CORRUPT"))?;
            ids.extend_from_slice(rows.values());
        }
    }
    Ok(result)
}

fn collect_candidates(
    batch: &RecordBatch,
    limit: usize,
    result: &mut Vec<(String, u64)>,
) -> Result<()> {
    let ids = batch
        .column_by_name("id")
        .and_then(|a| a.as_any().downcast_ref::<StringArray>())
        .ok_or_else(|| error("INDEX_CORRUPT"))?;
    let revisions = batch
        .column_by_name("revision")
        .and_then(|a| a.as_any().downcast_ref::<UInt64Array>())
        .ok_or_else(|| error("INDEX_CORRUPT"))?;
    for row in 0..batch.num_rows() {
        if ids.is_null(row) || revisions.is_null(row) || result.len() == limit {
            return Err(error("INDEX_CORRUPT"));
        }
        result.push((ids.value(row).to_owned(), revisions.value(row)));
    }
    Ok(())
}

fn completion_outcome(
    reference: &crate::storage::RevisionRef,
    memory: Option<&crate::domain::MemoryView>,
) -> &'static str {
    match memory {
        Some(memory) if memory.revision != *reference => "superseded",
        Some(_) => "indexed",
        None => "inactive",
    }
}
#[derive(Serialize)]
struct Completion {
    key_hash: String,
    revision: u64,
    outcome: &'static str,
}

/// Consumed by the paired vector sync in this iteration. The committed outbox
/// prefix is immutable, and the borrow binds the proof to its open store.
pub(crate) struct OutboxWindow<'a> {
    storage: &'a Storage,
    target: u64,
    before: u64,
    // One bit per sequence starting at before + 1 (at most 1 KiB).
    empty: BooleanBuffer,
}

impl OutboxWindow<'_> {
    fn matches(&self, storage: &Storage, target: u64, before: u64, end: u64) -> bool {
        std::ptr::eq(self.storage, storage)
            && self.target == target
            && self.before == before
            && end.checked_sub(before) == Some(self.empty.len() as u64)
    }
}

enum CompletionLedger {
    Singles(Vec<Change>),
    Range {
        outcomes: Vec<Vec<&'static str>>,
        records: usize,
    },
}

impl CompletionLedger {
    fn new(range: bool) -> Self {
        if range {
            Self::Range {
                outcomes: Vec::new(),
                records: 0,
            }
        } else {
            Self::Singles(Vec::new())
        }
    }

    fn record(&mut self, generation: &str, seq: u64, entries: Vec<Completion>) -> Result<bool> {
        match self {
            Self::Singles(changes) => {
                changes.push(completion_change(generation, seq, entries)?);
                Ok(false)
            }
            Self::Range { outcomes, records } => {
                *records += entries.len();
                outcomes.push(entries.into_iter().map(|e| e.outcome).collect());
                // Coalesce sparse outbox ranges only while they fit one row batch.
                // Always finish the current transaction (at most 64 more outcomes).
                Ok(*records >= 4096
                    || (outcomes.len() >= COMPLETION_RANGE && *records >= NATIVE_BATCH_ROWS))
            }
        }
    }

    fn finish(self, generation: &str, first: u64) -> Result<Vec<Change>> {
        match self {
            Self::Singles(changes) => Ok(changes),
            Self::Range { outcomes, .. } => outcomes
                .chunks(COMPLETION_RANGE)
                .enumerate()
                .map(|(i, rows)| {
                    let first = first + (i * COMPLETION_RANGE) as u64;
                    Ok(Change {
                        key: RecordKey {
                            kind: RecordKind::State,
                            id: format!("search/completion-range/{generation}/{first:020}"),
                        },
                        expected_revision: None,
                        content: serde_json::to_string(&serde_json::json!({
                            "generation": generation, "first": first, "last": first + (rows.len() as u64 - 1),
                            "empty": "not_required", "outcomes_by_outbox_memory_order": rows,
                        }))?,
                    })
                })
                .collect(),
        }
    }
}

fn completion_change(generation: &str, seq: u64, records: Vec<Completion>) -> Result<Change> {
    let reason = if records.is_empty() {
        "not_required"
    } else {
        "processed"
    };
    Ok(Change {
        key: RecordKey {
            kind: RecordKind::State,
            id: format!("search/completion/{generation}/{seq:020}"),
        },
        expected_revision: None,
        content: serde_json::to_string(
            &serde_json::json!({"generation":generation,"seq":seq,"reason":reason,"records":records}),
        )?,
    })
}
async fn save_pending(
    storage: &Storage,
    config_generation: u64,
    progress: Option<&Status>,
    authorize: &(impl Fn() -> Result<()> + Sync),
) -> Result<()> {
    publish_progress(
        storage,
        pending_key(),
        config_generation,
        &progress,
        vec![],
        authorize,
    )
    .await
}

fn progress_request_id(key: &RecordKey, previous: Option<u64>, content: &str) -> String {
    format!(
        "index-progress/{}/{}/{}",
        hash(key.id.as_bytes()),
        previous.unwrap_or(0),
        hash(content.as_bytes())
    )
}

async fn publish_progress(
    storage: &Storage,
    key: RecordKey,
    config_generation: u64,
    progress: &impl Serialize,
    mut completions: Vec<Change>,
    authorize: &(impl Fn() -> Result<()> + Sync),
) -> Result<()> {
    let current = storage.current(&key)?.map(|r| r.commit_seq);
    let content = serde_json::to_string(progress)?;
    let request_id = progress_request_id(&key, current, &content);
    completions.push(Change {
        key,
        expected_revision: current,
        content,
    });
    storage
        .commit_checked(|| {
            authorize()?;
            Ok(CommitRequest {
                request_id,
                config_generation,
                policy_revision: None,
                changes: completions,
            })
        })
        .await?;
    Ok(())
}
