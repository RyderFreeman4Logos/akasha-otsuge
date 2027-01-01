//! The sole authority store. Domain authorization belongs to its callers.

mod archive;
mod backup;
#[cfg(test)]
pub(crate) mod crash_tests;
mod disk;
mod history;
mod import;
mod import_publish;
mod interrupted;
mod layout;
mod mempal;
mod native;

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use surrealkv::{
    CompressionType, Durability, Options, Transaction, VLogChecksumLevel, WalRecoveryMode,
};
use tokio::sync::Mutex;
use zstd::zstd_safe;

use crate::config::ResolvedConfig;

pub use archive::ArchiveManifest;
pub(crate) use history::{CurrentRead, ReadPoint, ReadState};
pub use mempal::{MempalArchive, migrate_mempal, migrate_mempal_previous};
use native::PinnedTree;

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    Evidence,
    Memory,
    State,
    Job,
}

#[derive(Clone, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RecordKey {
    pub kind: RecordKind,
    pub id: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub key: RecordKey,
    pub expected_revision: Option<u64>,
    pub content: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommitRequest {
    pub request_id: String,
    pub config_generation: u64,
    pub policy_revision: Option<String>,
    pub changes: Vec<Change>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RevisionRef {
    pub key: RecordKey,
    pub commit_seq: u64,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    pub key: RecordKey,
    pub commit_seq: u64,
    pub previous: Option<u64>,
    pub content: String,
    pub content_sha256: String,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CommitReceipt {
    pub request_id: String,
    pub request_sha256: String,
    pub commit_seq: u64,
    pub revisions: Vec<RevisionRef>,
    pub config_generation: u64,
    pub policy_revision: Option<String>,
}

pub(crate) enum CommitPlan {
    Write(CommitRequest),
    WriteJob(CommitRequest),
    Reuse(CommitReceipt),
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct OutboxEntry {
    pub commit_seq: u64,
    pub revisions: Vec<RevisionRef>,
}

pub struct StorageError {
    pub code: &'static str,
    source: Option<Box<dyn std::error::Error + Send + Sync>>,
}

impl StorageError {
    pub(crate) fn new(code: &'static str) -> Self {
        Self { code, source: None }
    }
}

impl fmt::Debug for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StorageError")
            .field("code", &self.code)
            .finish_non_exhaustive()
    }
}

impl fmt::Display for StorageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for StorageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        self.source.as_deref().map(|source| source as _)
    }
}

impl From<surrealkv::Error> for StorageError {
    fn from(source: surrealkv::Error) -> Self {
        Self {
            code: "STORAGE_ERROR",
            source: Some(Box::new(source)),
        }
    }
}

impl From<std::io::Error> for StorageError {
    fn from(source: std::io::Error) -> Self {
        Self {
            code: "STORAGE_IO",
            source: Some(Box::new(source)),
        }
    }
}

impl From<serde_json::Error> for StorageError {
    fn from(source: serde_json::Error) -> Self {
        Self {
            code: "STORAGE_CORRUPT",
            source: Some(Box::new(source)),
        }
    }
}

pub type Result<T> = std::result::Result<T, StorageError>;

const SEQUENCE: &[u8] = b"meta/commit_seq";
const SCHEMA: &[u8] = b"meta/schema_version";
pub const FORMAT_VERSION: u8 = 2;
pub(crate) const EVIDENCE_BATCH: usize = 4;
pub(crate) const MAX_RECORD_CONTENT_BYTES: usize = 128 * 1024;
const MIB: usize = 1024 * 1024;
const VLOG_THRESHOLD: usize = 8192;

fn head_cache_mib(budget_mib: u32) -> usize {
    if budget_mib >= 2048 { 16 } else { 2 }
}

fn tree_sizes_mib(budget_mib: u32) -> (usize, usize, usize) {
    match budget_mib {
        2048.. => (64, 128, 64),
        // Retained buffers count toward the limit. Batch more writes before merging into L1.
        512.. => (16, 32, 8),
        _ => (8, 32, 8),
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 256
}

fn check_id(id: &str) -> Result<()> {
    if valid_id(id) {
        Ok(())
    } else {
        Err(StorageError::new("INVALID_STORAGE_REQUEST"))
    }
}

fn sequence(bytes: Option<Vec<u8>>) -> Result<u64> {
    number(Some(
        bytes.ok_or_else(|| StorageError::new("STORAGE_CORRUPT"))?,
    ))
}

impl CommitRequest {
    fn validate(&self) -> Result<()> {
        let mut keys = BTreeSet::new();
        if !valid_id(&self.request_id)
            || self.config_generation == 0
            || self
                .policy_revision
                .as_ref()
                .is_some_and(|id| !valid_id(id))
            || self.changes.is_empty()
            || self.changes.len() > 64
            || self.changes.iter().any(|change| {
                !valid_id(&change.key.id)
                    || change.expected_revision == Some(0)
                    || change.content.len() > MAX_RECORD_CONTENT_BYTES
                    || !keys.insert(&change.key)
            })
            || self
                .changes
                .iter()
                .map(|change| change.content.len())
                .sum::<usize>()
                > MIB
        {
            return Err(StorageError::new("INVALID_STORAGE_REQUEST"));
        }
        Ok(())
    }
}

pub struct Storage {
    tree: Arc<PinnedTree>,
    writer: Arc<Mutex<()>>,
    // Writers take the lease first. Busy readers may only try the cache by exact revision.
    read_state: Mutex<ReadState>,
    root: std::path::PathBuf,
    budget_mib: u32,
}

impl RecordKey {
    fn encoded(&self) -> String {
        let kind = match self.kind {
            RecordKind::Evidence => "evidence",
            RecordKind::Memory => "memory",
            RecordKind::State => "state",
            RecordKind::Job => "job",
        };
        format!("{kind}/{:04x}/{}", self.id.len(), self.id)
    }

    fn head(&self) -> String {
        format!("head/{}", self.encoded())
    }

    fn revision(&self, seq: u64) -> String {
        format!("revision/{}/{seq:020}", self.encoded())
    }
}

pub(crate) fn hash(bytes: &[u8]) -> String {
    crate::capture::encode_hex(&Sha256::digest(bytes))
}

impl Change {
    fn compressed_revision(&self, seq: u64) -> Result<(Vec<u8>, String)> {
        let content_sha256 = hash(self.content.as_bytes());
        // Format 2 readers accept both objects and sequences. Keep Revision and
        // RecordKey field order fixed for these on-disk sequences.
        let bytes = serde_json::to_vec(&(
            (&self.key.kind, &self.key.id),
            seq,
            self.expected_revision,
            &self.content,
            &content_sha256,
        ))?;
        let mut encoded = zstd::bulk::compress(&bytes, 1)?;
        // Inline values keep this allocation until flush. Leave space for the
        // engine's two-byte header and eight-byte version timestamp.
        if encoded.len() <= VLOG_THRESHOLD && encoded.capacity() > 2 * encoded.len() {
            encoded.shrink_to(encoded.len() + 10);
        }
        Ok((encoded, content_sha256))
    }
}

fn number(bytes: Option<Vec<u8>>) -> Result<u64> {
    match bytes {
        None => Ok(0),
        Some(bytes) => Ok(u64::from_be_bytes(
            bytes
                .try_into()
                .map_err(|_| StorageError::new("STORAGE_CORRUPT"))?,
        )),
    }
}

fn record<T: DeserializeOwned>(tx: &Transaction, key: &[u8]) -> Result<Option<T>> {
    tx.get(key)?
        .map(|bytes| serde_json::from_slice(&bytes).map_err(Into::into))
        .transpose()
}

fn decompress_revision(compressed: &[u8]) -> Result<Vec<u8>> {
    // The advertised length covers only the first frame of a concatenated stream.
    let capacity = match zstd_safe::get_frame_content_size(compressed) {
        Ok(Some(size))
            if zstd_safe::find_frame_compressed_size(compressed) == Ok(compressed.len()) =>
        {
            size.min(MIB as u64) as usize
        }
        _ => MIB,
    };
    zstd::bulk::decompress(compressed, capacity).map_err(|_| StorageError::new("STORAGE_CORRUPT"))
}

fn read_revision(tx: &Transaction, key: &RecordKey, seq: u64) -> Result<Option<Revision>> {
    tx.get(key.revision(seq).as_bytes())?
        .map(|compressed| {
            let bytes = decompress_revision(&compressed)?;
            let revision: Revision = serde_json::from_slice(&bytes)?;
            if revision.key != *key
                || revision.commit_seq != seq
                || revision.content.len() > MAX_RECORD_CONTENT_BYTES
                || revision
                    .previous
                    .is_some_and(|previous| previous == 0 || previous >= seq)
                || hash(revision.content.as_bytes()) != revision.content_sha256
            {
                return Err(StorageError::new("STORAGE_CORRUPT"));
            }
            Ok(revision)
        })
        .transpose()
}

/// Exact revisions and live heads from one snapshot, without a historical cutoff.
pub(crate) struct RevisionSnapshot(Transaction);

impl RevisionSnapshot {
    pub(crate) fn revision(&self, key: &RecordKey, seq: u64) -> Result<Option<Revision>> {
        check_id(&key.id)?;
        read_revision(&self.0, key, seq)
    }

    fn head_seq(&self, key: &RecordKey) -> Result<u64> {
        check_id(&key.id)?;
        number(self.0.get(key.head().as_bytes())?)
    }

    pub(crate) fn current(&self, key: &RecordKey) -> Result<Option<Revision>> {
        Storage::current_in(&self.0, key, self.head_seq(key)?)
    }

    pub(crate) fn sequence(&self) -> Result<u64> {
        sequence(self.0.get(SEQUENCE)?)
    }

    pub(crate) fn outbox(&self, seq: u64) -> Result<Option<OutboxEntry>> {
        Storage::outbox_in(&self.0, seq)
    }
}

impl Storage {
    pub(crate) fn revision_snapshot(&self) -> Result<RevisionSnapshot> {
        Ok(RevisionSnapshot(self.tree.begin()?))
    }

    pub(crate) fn budget_mib(&self) -> u32 {
        self.budget_mib
    }

    pub async fn open(config: &ResolvedConfig) -> Result<Self> {
        let admission = layout::Admission::acquire(&config.config().paths.data_dir, false)?;
        let replacement = import_publish::Replacement::load(&admission)?;
        // A visible exchange is not durable until its parent has been synchronized.
        admission.sync()?;
        let store = Self::open_admitted(config, &admission).await?;
        let admitted = (|| {
            let root = &store.tree.root;
            root.validate(&admission, "authority")?;
            if let Some(replacement) = &replacement {
                replacement.validate_open(&admission, root, store.import_identity()?.as_ref())?;
            }
            admission.sync()
        })();
        if let Err(error) = admitted {
            let _ = store.close().await;
            return Err(error);
        }
        Ok(store)
    }

    async fn open_admitted(config: &ResolvedConfig, admission: &layout::Admission) -> Result<Self> {
        let (root, created) = layout::open_root(admission)?;
        let store = Self {
            tree: match Self::open_tree(config, &root) {
                Err(error) if !created && interrupted::recover(&root.path(), &error)? => {
                    Self::open_tree(config, &root)?
                }
                result => result?,
            },
            writer: Default::default(),
            read_state: Default::default(),
            root: root.path(),
            budget_mib: config.config().runtime.memory_budget_mib,
        };
        let result = async {
            let mut tx = store.tree.begin()?;
            if created {
                tx.set_durability(Durability::Immediate);
                tx.set(SCHEMA, &[FORMAT_VERSION])?;
                tx.set(SEQUENCE, 0_u64.to_be_bytes().as_slice())?;
                tx.commit().await?;
                layout::write_new(&store.root.join("format.json"), layout::FORMAT)?;
                layout::sync_dir(&store.root)?;
            } else if tx.get(SCHEMA)?.as_deref() != Some(&[FORMAT_VERSION]) {
                return Err(StorageError::new("UNSUPPORTED_STORAGE_FORMAT"));
            }
            store.sequence()?;
            interrupted::clear_stale(&store.root)?;
            Ok(())
        }
        .await;
        if let Err(error) = result {
            let _ = store.close().await;
            return Err(error);
        }
        Ok(store)
    }

    fn open_tree(config: &ResolvedConfig, root: &import_publish::Root) -> Result<Arc<PinnedTree>> {
        let options = Self::tree_options(config.config().runtime.memory_budget_mib)
            .with_path(root.path().join("kv"));
        PinnedTree::open(options, root)
    }

    fn tree_options(budget: u32) -> Options {
        let (memtable, cache, sst) = tree_sizes_mib(budget);
        let reserved = head_cache_mib(budget) + 1;
        Options::new()
            .with_max_memtable_size(memtable * MIB)
            // Reserve part of the same read budget for validated heads and commit clocks.
            .with_block_cache_capacity(((cache - reserved) * MIB) as u64)
            .with_target_file_size((sst * MIB) as u64)
            .with_compression_per_level(vec![CompressionType::ZstdCompression])
            .with_enable_vlog(true)
            .with_vlog_value_threshold(VLOG_THRESHOLD)
            .with_vlog_max_file_size((16 * MIB) as u64)
            .with_vlog_read_handle_capacity(512)
            .with_vlog_checksum_verification(VLogChecksumLevel::Full)
            .with_memtable_stall_threshold(2)
            .with_versioning(true, 0)
            .with_wal_recovery_mode(WalRecoveryMode::AbsoluteConsistency)
            .with_flush_on_close(false)
    }

    pub async fn commit(&self, request: &CommitRequest) -> Result<CommitReceipt> {
        request.validate()?;
        self.commit_checked(|| Ok(request.clone())).await
    }

    pub(crate) async fn serialized_read<T>(&self, read: impl FnOnce() -> Result<T>) -> Result<T> {
        let _writer = self.writer.lock().await;
        read()
    }

    pub(crate) async fn read_with_heads<T>(
        &self,
        read: impl FnOnce(Option<&mut ReadState>) -> Result<T>,
    ) -> Result<T> {
        let _writer = self.writer.lock().await;
        let mut state = self.read_state.lock().await;
        // A replay may reconcile an interrupted commit. Preserve the uncached read path.
        read(self.tree.can_cache_poll().then_some(&mut *state))
    }

    pub(crate) async fn commit_checked(
        &self,
        prepare: impl FnOnce() -> Result<CommitRequest>,
    ) -> Result<CommitReceipt> {
        self.commit_with_heads(|_| prepare()).await
    }

    pub(crate) async fn commit_with_heads(
        &self,
        prepare: impl FnOnce(&mut ReadState) -> Result<CommitRequest>,
    ) -> Result<CommitReceipt> {
        self.commit_admitted(
            |heads, _| prepare(heads).map(CommitPlan::Write),
            false,
            None,
        )
        .await
    }

    pub(crate) async fn commit_or_reuse(
        &self,
        prepare: impl FnOnce() -> Result<CommitPlan>,
    ) -> Result<CommitReceipt> {
        self.commit_admitted(|_, _| prepare(), false, None).await
    }

    // Capture IDs bind the replay boundary even when a retry uses a new config generation.
    pub(crate) async fn commit_capture(
        &self,
        request_id: &str,
        prepare: impl FnOnce(&ReadPoint) -> Result<CommitPlan>,
    ) -> Result<CommitReceipt> {
        self.commit_admitted(
            |_, point| prepare(point.ok_or_else(|| StorageError::new("INVALID_STORAGE_REQUEST"))?),
            false,
            Some(request_id),
        )
        .await
    }

    /// Persist notification delivery receipts under disk pressure.
    pub(crate) async fn commit_with_reserved_space(
        &self,
        request: CommitRequest,
    ) -> Result<CommitReceipt> {
        self.commit_admitted(|_, _| Ok(CommitPlan::Write(request)), true, None)
            .await
    }

    pub(crate) async fn commit_job(
        &self,
        request: CommitRequest,
        use_reserved_space: bool,
    ) -> Result<CommitReceipt> {
        self.commit_admitted(
            |_, _| Ok(CommitPlan::WriteJob(request)),
            use_reserved_space,
            None,
        )
        .await
    }

    async fn commit_admitted(
        &self,
        prepare: impl FnOnce(&mut ReadState, Option<&ReadPoint>) -> Result<CommitPlan>,
        use_reserved_space: bool,
        replay_id: Option<&str>,
    ) -> Result<CommitReceipt> {
        let writer = self.writer.clone().lock_owned().await;
        let mut state = self.read_state.lock().await;
        self.tree.ready_for_commit()?;
        let mut point = None;
        let vacant_key = if let Some(id) = replay_id {
            check_id(id)?;
            let key = format!("receipt/{id}");
            let mut tx = self.tree.begin()?;
            if let Some(bytes) = tx.get_for_update(key.as_bytes())? {
                return Ok(serde_json::from_slice(&bytes)?);
            }
            point = Some(ReadPoint::for_update(tx)?);
            Some(key)
        } else {
            None
        };
        let mut job_heads = Vec::new();
        let (request, cache) = match prepare(&mut state, point.as_ref())? {
            CommitPlan::Write(request) => (request, None),
            CommitPlan::WriteJob(request) => (request, Some(&mut job_heads)),
            CommitPlan::Reuse(receipt) => return Ok(receipt),
        };
        request.validate()?;
        if replay_id.is_some_and(|id| id != request.request_id) {
            return Err(StorageError::new("INVALID_STORAGE_REQUEST"));
        }
        let mut pending = None;
        let mut tx = match point {
            Some(point) => {
                // The capture snapshot already read the sequence for update.
                pending = Some((point.validated_at_seq, 0));
                point.into_transaction()
            }
            None => self.tree.begin()?,
        };
        let receipt = self.stage(
            &mut tx,
            request,
            &mut pending,
            use_reserved_space,
            vacant_key.as_deref(),
            cache,
        )?;
        if let Some((last, _)) = pending {
            for revision in &receipt.revisions {
                state.invalidate(&revision.key);
            }
            let before = state.invalidations;
            drop(state);
            self.publish(tx, last, writer).await?;
            if !job_heads.is_empty() {
                self.cache_poll(job_heads.into_iter(), before);
            }
        }
        Ok(receipt)
    }

    // Immutable chunks retain separate request IDs and logical commit points.
    pub(crate) async fn commit_evidence(
        &self,
        changes: &[Change],
        config_generation: u64,
    ) -> Result<Vec<u64>> {
        if changes.is_empty() || changes.len() > EVIDENCE_BATCH || config_generation == 0 {
            return Err(StorageError::new("INVALID_STORAGE_REQUEST"));
        }
        let writer = self.writer.clone().lock_owned().await;
        let mut state = self.read_state.lock().await;
        self.tree.ready_for_commit()?;
        let mut tx = self.tree.begin()?;
        let mut pending = None;
        let mut seqs = Vec::with_capacity(changes.len());
        for (index, change) in changes.iter().enumerate() {
            if change.key.kind != RecordKind::Evidence || change.expected_revision.is_some() {
                return Err(StorageError::new("INVALID_STORAGE_REQUEST"));
            }
            // A transaction must never stage two versions of the same head.
            if let Some(i) = changes[..index].iter().position(|c| c.key == change.key) {
                if changes[i].content != change.content {
                    return Err(StorageError::new("IMMUTABLE_EVIDENCE"));
                }
                seqs.push(seqs[i]);
                continue;
            }
            check_id(&change.key.id)?;
            let head_key = change.key.head();
            let head = number(tx.get_for_update(head_key.as_bytes())?)?;
            if let Some(old) = Self::current_in(&tx, &change.key, head)? {
                if old.content != change.content {
                    return Err(StorageError::new("IMMUTABLE_EVIDENCE"));
                }
                let receipt = Self::receipt_in(&tx, &change.key.id)?;
                if !receipt.is_some_and(|r| {
                    r.request_id == change.key.id
                        && r.commit_seq == old.commit_seq
                        && r.revisions
                            .iter()
                            .any(|v| v.key == change.key && v.commit_seq == old.commit_seq)
                }) {
                    return Err(StorageError::new("INVALID_EVIDENCE_RECEIPT"));
                }
                seqs.push(old.commit_seq);
                continue;
            }
            let request = CommitRequest {
                request_id: change.key.id.clone(),
                config_generation,
                policy_revision: None,
                changes: vec![change.clone()],
            };
            request.validate()?;
            let before = pending;
            let receipt =
                self.stage(&mut tx, request, &mut pending, false, Some(&head_key), None)?;
            if pending == before {
                // An immutable head cannot disappear while its receipt survives.
                return Err(StorageError::new("INVALID_EVIDENCE_RECEIPT"));
            }
            seqs.push(receipt.commit_seq);
        }
        if let Some((last, _)) = pending {
            for change in changes {
                state.invalidate(&change.key);
            }
            drop(state);
            self.publish(tx, last, writer).await?;
        }
        Ok(seqs)
    }

    fn stage(
        &self,
        tx: &mut Transaction,
        mut request: CommitRequest,
        pending: &mut Option<(u64, usize)>,
        use_reserved_space: bool,
        // Exact receipt or evidence head already read for update in this transaction.
        vacant_key: Option<&str>,
        mut job_heads: Option<&mut Vec<Revision>>,
    ) -> Result<CommitReceipt> {
        request.changes.sort_by(|a, b| a.key.cmp(&b.key));
        let (request_hash, bytes) = {
            let encoded = serde_json::to_vec(&request)?;
            (hash(&encoded), encoded.len())
        };
        let receipt_key = format!("receipt/{}", request.request_id);
        if vacant_key != Some(receipt_key.as_str())
            && let Some(bytes) = tx.get_for_update(receipt_key.as_bytes())?
        {
            let receipt: CommitReceipt = serde_json::from_slice(&bytes)?;
            return if receipt.request_sha256 == request_hash {
                Ok(receipt)
            } else {
                Err(StorageError::new("IDEMPOTENCY_CONFLICT"))
            };
        }
        let (previous, total) = match *pending {
            Some(pair) => pair,
            None => (sequence(tx.get_for_update(SEQUENCE)?)?, 0),
        };
        let total = total + bytes;
        if !use_reserved_space {
            self.check_write_space(total)?;
        }
        let seq = previous
            .checked_add(1)
            .filter(|seq| *seq <= i64::MAX as u64)
            .ok_or_else(|| StorageError::new("SEQUENCE_EXHAUSTED"))?;
        let count = request.changes.len();
        let mut revisions = Vec::with_capacity(count);
        tx.set_durability(Durability::Immediate);
        #[cfg(test)]
        crash_tests::checkpoint("before-stage");
        for change in request.changes {
            let head_key = change.key.head();
            let previous = if count == 1
                && change.key.kind == RecordKind::Evidence
                && vacant_key == Some(head_key.as_str())
            {
                0
            } else {
                number(tx.get_for_update(head_key.as_bytes())?)?
            };
            if (previous != 0).then_some(previous) != change.expected_revision {
                return Err(StorageError::new("REVISION_CONFLICT"));
            }
            if change.key.kind == RecordKind::Evidence && previous != 0 {
                return Err(StorageError::new("IMMUTABLE_EVIDENCE"));
            }
            let (encoded, content_sha256) = change.compressed_revision(seq)?;
            tx.set(change.key.revision(seq).as_bytes(), encoded)?;
            #[cfg(test)]
            crash_tests::checkpoint("partial-stage");
            tx.set_at(head_key.as_bytes(), seq.to_be_bytes().as_slice(), seq + 1)?;
            revisions.push(RevisionRef {
                key: change.key.clone(),
                commit_seq: seq,
            });
            // A corrupt future head can pass CAS but would fail read_revision.
            if let Some(rows) = &mut job_heads
                && previous < seq
            {
                rows.push(Revision {
                    key: change.key,
                    commit_seq: seq,
                    previous: change.expected_revision,
                    content: change.content,
                    content_sha256,
                });
            }
        }
        let receipt = CommitReceipt {
            request_id: request.request_id,
            request_sha256: request_hash,
            commit_seq: seq,
            revisions,
            config_generation: request.config_generation,
            policy_revision: request.policy_revision,
        };
        // Format 2 sequences follow struct field order. Import resumes compare named objects byte-for-byte.
        let refs: Vec<_> = receipt
            .revisions
            .iter()
            .map(|r| ((&r.key.kind, &r.key.id), r.commit_seq))
            .collect();
        tx.set(
            receipt_key.as_bytes(),
            serde_json::to_vec(&(
                &receipt.request_id,
                &receipt.request_sha256,
                seq,
                &refs,
                receipt.config_generation,
                &receipt.policy_revision,
            ))?,
        )?;
        tx.set(
            format!("outbox/{seq:020}").as_bytes(),
            serde_json::to_vec(&(seq, refs))?,
        )?;
        let recorded_at_ms = u64::try_from(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_err(|_| StorageError::new("INVALID_SYSTEM_CLOCK"))?
                .as_millis(),
        )
        .map_err(|_| StorageError::new("INVALID_SYSTEM_CLOCK"))?;
        tx.set(
            format!("clock/{seq:020}").as_bytes(),
            recorded_at_ms.to_be_bytes().as_slice(),
        )?;
        *pending = Some((seq, total));
        Ok(receipt)
    }

    async fn publish(
        &self,
        mut tx: Transaction,
        seq: u64,
        writer: tokio::sync::OwnedMutexGuard<()>,
    ) -> Result<()> {
        // Only live snapshots need older counter values. Historical reads use timestamped record heads.
        tx.replace(SEQUENCE, seq.to_be_bytes().as_slice())?;
        let tree = self.tree.clone();
        // Keep blocking WAL metadata I/O off the caller. Publication and the
        // writer lease survive caller cancellation on the storage runtime.
        let publish = async move {
            let _writer = writer;
            tree.arm_commit(seq)?;
            #[cfg(test)]
            crash_tests::checkpoint("before-commit");
            #[cfg(test)]
            let result =
                if std::env::var("AKASHA_TEST_CRASH_PHASE").as_deref() == Ok("commit-pending") {
                    crash_tests::observe_commit(&tree.runtime, tx, || {
                        crash_tests::checkpoint("commit-pending");
                    })
                    .await
                } else {
                    tx.commit().await
                };
            #[cfg(not(test))]
            let result = tx.commit().await;
            tree.finish_commit()?;
            result?;
            #[cfg(test)]
            crash_tests::checkpoint("after-commit");
            Ok::<_, StorageError>(())
        };
        self.tree
            .runtime
            .spawn(publish)
            .await
            .map_err(|source| StorageError {
                code: "COMMIT_RESULT_UNKNOWN",
                source: Some(Box::new(source)),
            })??;
        Ok(())
    }

    pub fn sequence(&self) -> Result<u64> {
        Ok(self.tree.begin_with_sequence()?.1)
    }

    pub fn receipt(&self, request_id: &str) -> Result<Option<CommitReceipt>> {
        check_id(request_id)?;
        Self::receipt_in(&self.tree.begin()?, request_id)
    }

    fn receipt_in(tx: &Transaction, request_id: &str) -> Result<Option<CommitReceipt>> {
        record(tx, format!("receipt/{request_id}").as_bytes())
    }

    pub fn outbox(&self, seq: u64) -> Result<Option<OutboxEntry>> {
        Self::outbox_in(&self.tree.begin()?, seq)
    }

    fn outbox_in(tx: &Transaction, seq: u64) -> Result<Option<OutboxEntry>> {
        #[cfg(test)]
        let _ = crash_tests::OUTBOX_GETS.try_with(|n| n.set(n.get() + 1));
        record(tx, format!("outbox/{seq:020}").as_bytes())
    }

    // Point readers can skip sequences when they already have an empty-row proof.
    pub(crate) fn memory_outbox(&self) -> impl FnMut(u64) -> Result<Vec<RevisionRef>> + '_ {
        let mut read = self.memory_outbox_prefix();
        move |seq| read(seq, seq).map(|(_, references)| references)
    }

    // All rows before the returned sequence have no Memory references. Never
    // carry the native cursor or a snapshot containing Memory across an await.
    pub(crate) fn memory_outbox_prefix(
        &self,
    ) -> impl FnMut(u64, u64) -> Result<(u64, Vec<RevisionRef>)> + '_ {
        use surrealkv::LSMIterator;

        let mut snapshot = None;
        move |mut seq: u64, end: u64| {
            let (first, tx) = match &snapshot {
                Some(pair) => pair,
                None => snapshot.insert((seq, self.tree.begin()?)),
            };
            let last = end.min(seq.checked_next_multiple_of(32).unwrap_or(u64::MAX));
            // Avoid cursor setup on dense evidence/Memory pairs and short tails.
            let mut cursor = if seq.saturating_sub(*first) >= 2 && last.saturating_sub(seq) >= 3 {
                let mut rows = tx.range(
                    format!("outbox/{seq:020}").into_bytes(),
                    format!("outbox/{last:020}\0").into_bytes(),
                )?;
                rows.seek_first()?;
                Some(rows)
            } else {
                None
            };
            let references = loop {
                let mut entry: OutboxEntry = match &cursor {
                    Some(rows)
                        if rows.valid()
                            && rows.key().user_key() == format!("outbox/{seq:020}").as_bytes() =>
                    {
                        serde_json::from_slice(&rows.value()?)?
                    }
                    _ => {
                        Self::outbox_in(tx, seq)?.ok_or_else(|| StorageError::new("OUTBOX_GAP"))?
                    }
                };
                if entry.commit_seq != seq || entry.revisions.iter().any(|r| r.commit_seq != seq) {
                    return Err(StorageError::new("STORAGE_CORRUPT"));
                }
                entry.revisions.retain(|r| r.key.kind == RecordKind::Memory);
                if !entry.revisions.is_empty() || seq >= last {
                    break entry.revisions;
                }
                let Some(rows) = &mut cursor else {
                    break Vec::new();
                };
                rows.next()?;
                seq += 1;
            };
            drop(cursor);
            if !references.is_empty() || seq.is_multiple_of(32) {
                snapshot = None;
            }
            Ok((seq, references))
        }
    }

    pub fn current(&self, key: &RecordKey) -> Result<Option<Revision>> {
        check_id(&key.id)?;
        let tx = self.tree.begin()?;
        Self::current_in(&tx, key, number(tx.get(key.head().as_bytes())?)?)
    }

    fn current_in(tx: &Transaction, key: &RecordKey, seq: u64) -> Result<Option<Revision>> {
        if seq == 0 {
            return Ok(None);
        }
        read_revision(tx, key, seq)?
            .map(Some)
            .ok_or_else(|| StorageError::new("STORAGE_CORRUPT"))
    }

    pub fn revision(&self, key: &RecordKey, seq: u64) -> Result<Option<Revision>> {
        check_id(&key.id)?;
        read_revision(&self.tree.begin()?, key, seq)
    }

    pub async fn close(&self) -> Result<()> {
        let _writer = self.writer.lock().await;
        self.tree.close().await
    }
}
