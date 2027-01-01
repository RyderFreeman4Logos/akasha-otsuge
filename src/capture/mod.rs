//! Shared capture components. Real host parsers supply verified source identities.
mod file;
mod read;
mod schema;
pub use schema::*;

use crate::domain::{Ingress, Scope, SourceDraft, SourceSpan, source_change};
use crate::storage::{
    Change, CommitPlan, CommitReceipt, CommitRequest, EVIDENCE_BATCH, RecordKey, RecordKind,
    Result, RevisionRef, Storage, StorageError, hash,
};
use serde::{Deserialize, Serialize};

const MAX_RAW: usize = 4 * 1024 * 1024;
const MAX_TEXT: usize = 1024 * 1024;
const RAW_CHUNK: usize = 32 * 1024;
const TEXT_CHUNK: usize = 16 * 1024;

fn error(code: &'static str) -> StorageError {
    StorageError::new(code)
}
fn id(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 256
}
fn digest<T: Serialize>(v: &T) -> Result<String> {
    Ok(hash(&serde_json::to_vec(v)?))
}
fn key(kind: RecordKind, prefix: &str, suffix: &str) -> RecordKey {
    RecordKey {
        kind,
        id: format!("{prefix}/{suffix}"),
    }
}
fn event_key(r: &EventRef) -> Result<RecordKey> {
    Ok(key(RecordKind::Evidence, "capture-event", &digest(r)?))
}
fn valid_source(s: &SourceIdentity) -> bool {
    [&s.adapter, &s.profile, &s.session, &s.thread, &s.agent]
        .into_iter()
        .all(|v| id(v))
}
fn valid_ref(r: &EventRef) -> bool {
    valid_source(&r.source) && id(&r.event_id)
}

pub struct CaptureBinding {
    source: SourceIdentity,
    scope: Scope,
    stream: String,
    coverage: CoverageLevel,
}

impl CaptureBinding {
    /// A server assertion, not an authenticator; never infer these IDs from cwd.
    pub fn from_source(
        source: SourceIdentity,
        scope: Scope,
        stream: &str,
        coverage: CoverageLevel,
    ) -> Result<Self> {
        if !valid_source(&source) || !scope.contains(&scope) || !id(stream) {
            return Err(error("INVALID_CAPTURE_BINDING"));
        }
        Ok(Self {
            source,
            scope,
            stream: stream.into(),
            coverage,
        })
    }
    fn checkpoint_key(&self) -> Result<RecordKey> {
        Ok(key(
            RecordKind::State,
            "capture-checkpoint",
            &digest(&(&self.source, &self.scope, &self.stream))?,
        ))
    }
    fn message_key(&self, message: &str) -> Result<RecordKey> {
        if !id(message) {
            return Err(error("INVALID_CAPTURE_EVENT"));
        }
        Ok(key(
            RecordKind::State,
            "capture-message",
            &digest(&(&self.source, message))?,
        ))
    }
}

#[derive(Clone, Serialize, Deserialize)]
struct Intent {
    schema_version: u32,
    reference: EventRef,
    metadata: EventDraft,
    fingerprint: String,
    config_generation: u64,
}

#[derive(Serialize, Deserialize)]
struct MessageState {
    schema_version: u32,
    scope: Scope,
    branch: String,
    parent: Option<EventRef>,
    fork_cutoff: Option<EventRef>,
    visibility: Visibility,
    view: MessageView,
    final_sha256: Option<String>,
}

struct Payload<'a> {
    raw: &'a [u8],
    text: &'a str,
    raw_sha256: String,
    text_sha256: String,
}

pub struct Capture<'a> {
    storage: &'a Storage,
}
impl<'a> Capture<'a> {
    pub fn new(storage: &'a Storage) -> Self {
        Self { storage }
    }

    fn receipt(&self, request: &str) -> Result<CommitReceipt> {
        self.storage
            .receipt(request)?
            .ok_or_else(|| error("CAPTURE_CORRUPT"))
    }

    async fn stage_chunks(
        &self,
        changes: &mut Vec<Change>,
        config: u64,
        seqs: &mut Vec<u64>,
    ) -> Result<()> {
        let committed = self
            .storage
            .commit_evidence(changes, config)
            .await
            .map_err(|e| match e.code {
                "IMMUTABLE_EVIDENCE" => error("CAPTURE_IDENTITY_CONFLICT"),
                "INVALID_EVIDENCE_RECEIPT" => error("CAPTURE_CORRUPT"),
                _ => e,
            })?;
        seqs.extend(committed);
        #[cfg(test)]
        for change in changes.iter() {
            crate::storage::crash_tests::checkpoint(
                if change.key.id.starts_with("capture-intent/") {
                    "capture-small"
                } else if change.key.id.starts_with("capture-blob/") {
                    "capture-raw"
                } else {
                    "capture-source"
                },
            );
        }
        changes.clear();
        Ok(())
    }

    pub async fn ingest(
        &self,
        binding: &CaptureBinding,
        draft: &EventDraft,
        raw: &[u8],
        ingress: &Ingress,
        advance: Option<&Advance>,
        config: u64,
    ) -> Result<EventView> {
        let (metadata, payload) = validate(draft, raw, config)?;
        let reference = self
            .publish_validated(binding, metadata, payload, ingress, advance, config)
            .await?;
        self.current_event(binding, &reference)?
            .ok_or_else(|| error("CAPTURE_CORRUPT"))
    }

    async fn publish_validated(
        &self,
        binding: &CaptureBinding,
        metadata: EventDraft,
        payload: Payload<'_>,
        ingress: &Ingress,
        advance: Option<&Advance>,
        config: u64,
    ) -> Result<EventRef> {
        ingress.check_scope(&binding.scope)?;
        if let Some(a) = advance {
            validate_advance(binding, a)?;
        }
        let reference = EventRef {
            source: binding.source.clone(),
            event_id: metadata.event_id.clone(),
        };
        if metadata.parent.as_ref() == Some(&reference) {
            return Err(error("INVALID_CAPTURE_EVENT"));
        }
        let mut stable = metadata.clone();
        stable.observed_time_ms = 0;
        stable.source_version.clear();
        let fingerprint = digest(&(
            &reference,
            &binding.scope,
            binding.coverage,
            &stable,
            &payload.raw_sha256,
            &payload.text_sha256,
            ingress,
        ))?;
        let candidate = Intent {
            schema_version: 1,
            reference: reference.clone(),
            metadata,
            fingerprint,
            config_generation: config,
        };
        let stage = |group| self.stage_event(binding, &candidate, &payload, ingress, group);
        // A single raw chunk, source and intent fit in one evidence transaction.
        // Retry only an immutable-content conflict: the first observer may have
        // won with another timestamp or generation. Never retry a failed sync.
        let (mut record, generation) =
            if payload.raw.len() <= RAW_CHUNK && payload.text.len() <= TEXT_CHUNK {
                match stage(true).await {
                    Err(e) if e.code == "CAPTURE_IDENTITY_CONFLICT" => stage(false).await?,
                    result => result?,
                }
            } else {
                stage(false).await?
            };
        let event_key = event_key(&reference)?;
        let checkpoint_key = binding.checkpoint_key()?;
        let request = format!(
            "capture-publish/{}",
            digest(&(&record.fingerprint, advance.map(|a| (&checkpoint_key, a))))?
        );
        record.publication_request_id = request.clone();
        self.storage
            .commit_capture(&request, |point| {
                let existing = Self::event_with(binding, &reference, |key| point.get(key))?;
                let mut changes = Vec::new();
                if let Some(old) = existing {
                    if old.event.fingerprint != record.fingerprint {
                        return Err(error("CAPTURE_IDENTITY_CONFLICT"));
                    }
                    if advance.is_none() {
                        return Ok(CommitPlan::Reuse(
                            self.receipt(&old.event.publication_request_id)?,
                        ));
                    }
                } else {
                    Self::message_changes(point, binding, &record, &mut changes)?;
                    changes.push(Change {
                        key: event_key.clone(),
                        expected_revision: None,
                        content: serde_json::to_string(&record)?,
                    });
                }
                if let Some(a) = advance {
                    changes.push(Change {
                        key: binding.checkpoint_key()?,
                        expected_revision: a.expected_revision,
                        content: serde_json::to_string(&a.checkpoint)?,
                    });
                }
                Ok(CommitPlan::Write(CommitRequest {
                    request_id: request.clone(),
                    config_generation: generation,
                    policy_revision: None,
                    changes,
                }))
            })
            .await?;
        #[cfg(test)]
        crate::storage::crash_tests::checkpoint("capture-published");
        Ok(reference)
    }

    async fn stage_event(
        &self,
        binding: &CaptureBinding,
        candidate: &Intent,
        payload: &Payload<'_>,
        ingress: &Ingress,
        together: bool,
    ) -> Result<(EventRecord, u64)> {
        let (raw, text) = (payload.raw, payload.text);
        let token = digest(&candidate.reference)?;
        let change = Change {
            key: key(RecordKind::Evidence, "capture-intent", &token),
            expected_revision: None,
            content: serde_json::to_string(candidate)?,
        };
        let mut changes = Vec::with_capacity(EVIDENCE_BATCH);
        let intent = if together {
            changes.push(change);
            candidate.clone()
        } else {
            self.ensure_intent(candidate, &change).await?
        };
        let mut record = EventRecord {
            schema_version: 1,
            reference: intent.reference,
            scope: binding.scope.clone(),
            metadata: intent.metadata,
            fingerprint: intent.fingerprint,
            raw_bytes: raw.len(),
            raw_sha256: payload.raw_sha256.clone(),
            text_bytes: text.len(),
            text_sha256: payload.text_sha256.clone(),
            raw: Vec::new(),
            normalized: Vec::new(),
            coverage: binding.coverage,
            publication_request_id: String::new(),
        };
        let mut seqs = Vec::new();
        for part in raw.chunks(RAW_CHUNK) {
            let sha256 = if part.len() == raw.len() {
                record.raw_sha256.clone()
            } else {
                hash(part)
            };
            let key = key(RecordKind::Evidence, "capture-blob", &sha256);
            changes.push(Change {
                key: key.clone(),
                expected_revision: None,
                content: encode_hex(part),
            });
            record.raw.push(BlobPart {
                revision: RevisionRef { key, commit_seq: 0 },
                bytes: part.len(),
                sha256,
            });
            if changes.len() == EVIDENCE_BATCH {
                self.stage_chunks(&mut changes, intent.config_generation, &mut seqs)
                    .await?;
            }
        }
        let mut start = 0;
        while start < text.len() {
            let mut end = (start + TEXT_CHUNK).min(text.len());
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            let text = &text[start..end];
            let event_id = format!("capture/{token}/{:04x}", record.normalized.len());
            let change = source_change(
                &SourceDraft {
                    event_id: event_id.clone(),
                    scope: binding.scope.clone(),
                    text: text.into(),
                    reported_role: Some(
                        match record.metadata.visibility {
                            Visibility::User => "user",
                            Visibility::Assistant => "assistant",
                            Visibility::Tool => "tool",
                            Visibility::Session => "session",
                        }
                        .into(),
                    ),
                    event_time_ms: record.metadata.event_time_ms,
                    observed_time_ms: record.metadata.observed_time_ms,
                },
                ingress,
            )?;
            changes.push(change);
            record.normalized.push(SourceSpan {
                event_id,
                revision: 0,
                content_sha256: if text.len() == record.text_bytes {
                    record.text_sha256.clone()
                } else {
                    hash(text.as_bytes())
                },
                start: 0,
                end: text.len(),
            });
            start = end;
            if changes.len() == EVIDENCE_BATCH {
                self.stage_chunks(&mut changes, intent.config_generation, &mut seqs)
                    .await?;
            }
        }
        if !changes.is_empty() {
            self.stage_chunks(&mut changes, intent.config_generation, &mut seqs)
                .await?;
        }
        let mut seqs = seqs.into_iter();
        if together {
            seqs.next().ok_or_else(|| error("CAPTURE_CORRUPT"))?;
        }
        // Only publish a manifest after every referenced chunk is durable.
        if seqs.len() != record.raw.len() + record.normalized.len() {
            return Err(error("CAPTURE_CORRUPT"));
        }
        let revisions = record
            .raw
            .iter_mut()
            .map(|p| &mut p.revision.commit_seq)
            .chain(record.normalized.iter_mut().map(|s| &mut s.revision));
        for (revision, seq) in revisions.zip(seqs) {
            *revision = seq;
        }
        Ok((record, intent.config_generation))
    }

    async fn ensure_intent(&self, candidate: &Intent, change: &Change) -> Result<Intent> {
        self.storage
            .commit_or_reuse(|| {
                if let Some(old) = self.storage.current(&change.key)? {
                    let old: Intent = serde_json::from_str(&old.content)?;
                    if old.schema_version != 1
                        || old.reference != candidate.reference
                        || old.fingerprint != candidate.fingerprint
                    {
                        return Err(error("CAPTURE_IDENTITY_CONFLICT"));
                    }
                    return Ok(CommitPlan::Reuse(self.receipt(&change.key.id)?));
                }
                Ok(CommitPlan::Write(CommitRequest {
                    request_id: change.key.id.clone(),
                    config_generation: candidate.config_generation,
                    policy_revision: None,
                    changes: vec![change.clone()],
                }))
            })
            .await?;
        let intent = serde_json::from_str(
            &self
                .storage
                .current(&change.key)?
                .ok_or_else(|| error("CAPTURE_CORRUPT"))?
                .content,
        )?;
        #[cfg(test)]
        crate::storage::crash_tests::checkpoint("capture-intent");
        Ok(intent)
    }

    fn message_changes(
        point: &crate::storage::ReadPoint,
        binding: &CaptureBinding,
        event: &EventRecord,
        changes: &mut Vec<Change>,
    ) -> Result<()> {
        let EventKind::Message { message_id, phase } = &event.metadata.kind else {
            return Ok(());
        };
        let message_key = binding.message_key(message_id)?;
        let previous = point.get(&message_key)?;
        let mut state = match &previous {
            Some(v) => serde_json::from_str::<MessageState>(&v.content)?,
            None => MessageState {
                schema_version: 1,
                scope: binding.scope.clone(),
                branch: event.metadata.branch.clone(),
                parent: event.metadata.parent.clone(),
                fork_cutoff: event.metadata.fork_cutoff.clone(),
                visibility: event.metadata.visibility,
                view: MessageView {
                    final_event: None,
                    delta_count: 0,
                },
                final_sha256: None,
            },
        };
        if state.schema_version != 1
            || state.scope != event.scope
            || state.branch != event.metadata.branch
            || state.parent != event.metadata.parent
            || state.fork_cutoff != event.metadata.fork_cutoff
            || state.visibility != event.metadata.visibility
        {
            return Err(error("CAPTURE_MESSAGE_CONFLICT"));
        }
        match phase {
            MessagePhase::Final => {
                if state
                    .final_sha256
                    .as_ref()
                    .is_some_and(|v| v != &event.text_sha256)
                {
                    return Err(error("CAPTURE_MESSAGE_CONFLICT"));
                }
                if state.view.final_event.is_some() {
                    return Ok(());
                }
                state.view.final_event = Some(event.reference.clone());
                state.final_sha256 = Some(event.text_sha256.clone());
            }
            MessagePhase::Delta { index } => {
                let slot = key(
                    RecordKind::Evidence,
                    "capture-delta",
                    &digest(&(&binding.source, message_id, index))?,
                );
                if let Some(old) = point.get(&slot)? {
                    if old.content != event.text_sha256 {
                        return Err(error("CAPTURE_MESSAGE_CONFLICT"));
                    }
                    return Ok(());
                }
                changes.push(Change {
                    key: slot,
                    expected_revision: None,
                    content: event.text_sha256.clone(),
                });
                state.view.delta_count = state
                    .view
                    .delta_count
                    .checked_add(1)
                    .ok_or_else(|| error("CAPTURE_LIMIT"))?;
            }
        }
        changes.push(Change {
            key: message_key,
            expected_revision: previous.map(|v| v.commit_seq),
            content: serde_json::to_string(&state)?,
        });
        Ok(())
    }

    pub async fn advance_checkpoint(
        &self,
        binding: &CaptureBinding,
        advance: &Advance,
        config: u64,
    ) -> Result<CheckpointView> {
        validate_advance(binding, advance)?;
        if config == 0 {
            return Err(error("INVALID_CAPTURE_EVENT"));
        }
        let key = binding.checkpoint_key()?;
        let request = format!("capture-advance/{}", digest(&(&key, advance))?);
        if let Some(old) = self.checkpoint(binding)?
            && Some(old.revision) == advance.expected_revision
            && old.checkpoint == advance.checkpoint
        {
            return Ok(old);
        }
        let receipt = self
            .storage
            .commit_capture(&request, |_| {
                Ok(CommitPlan::Write(CommitRequest {
                    request_id: request.clone(),
                    config_generation: config,
                    policy_revision: None,
                    changes: vec![Change {
                        key,
                        expected_revision: advance.expected_revision,
                        content: serde_json::to_string(&advance.checkpoint)?,
                    }],
                }))
            })
            .await?;
        Ok(CheckpointView {
            revision: receipt.commit_seq,
            checkpoint: advance.checkpoint.clone(),
        })
    }
}

fn validate<'a>(
    d: &'a EventDraft,
    raw: &'a [u8],
    config: u64,
) -> Result<(EventDraft, Payload<'a>)> {
    let reference_ok = d.parent.iter().chain(&d.fork_cutoff).all(valid_ref);
    if config == 0
        || ![
            &d.event_id,
            &d.source_version,
            &d.runtime_instance,
            &d.branch,
        ]
        .into_iter()
        .all(|v| id(v))
        || raw.len() > MAX_RAW
        || d.text.len() > MAX_TEXT
        || !reference_ok
        || d.fork_cutoff.is_some() && d.fork_cutoff != d.parent
    {
        return Err(error("INVALID_CAPTURE_EVENT"));
    }
    match &d.kind {
        EventKind::Message { message_id, .. } if !id(message_id) => {
            return Err(error("INVALID_CAPTURE_EVENT"));
        }
        EventKind::Compaction {
            first,
            last,
            originals,
        } if !valid_ref(first)
            || !valid_ref(last)
            || originals.is_empty()
            || originals.len() > 64
            || !originals.iter().all(valid_ref) =>
        {
            return Err(error("INVALID_CAPTURE_EVENT"));
        }
        _ => {}
    }
    // Metadata is bounded separately. Never clone the body just to clear it.
    let metadata = EventDraft {
        event_id: d.event_id.clone(),
        source_version: d.source_version.clone(),
        runtime_instance: d.runtime_instance.clone(),
        branch: d.branch.clone(),
        parent: d.parent.clone(),
        fork_cutoff: d.fork_cutoff.clone(),
        event_time_ms: d.event_time_ms,
        observed_time_ms: d.observed_time_ms,
        visibility: d.visibility,
        kind: d.kind.clone(),
        text: String::new(),
    };
    if serde_json::to_vec(&metadata)?.len() > 32 * 1024 {
        return Err(error("INVALID_CAPTURE_EVENT"));
    }
    Ok((
        metadata,
        Payload {
            raw,
            text: &d.text,
            raw_sha256: hash(raw),
            text_sha256: hash(d.text.as_bytes()),
        },
    ))
}
fn validate_advance(binding: &CaptureBinding, a: &Advance) -> Result<()> {
    if a.expected_revision == Some(0)
        || a.checkpoint.cursor.len() > 4096
        || a.checkpoint.coverage != binding.coverage
        || a.checkpoint.loss.len() > 2
    {
        return Err(error("INVALID_CAPTURE_CHECKPOINT"));
    }
    Ok(())
}
pub fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 15) as usize] as char);
    }
    out
}
pub(crate) fn decode_hex(text: &str, max: usize) -> Result<Vec<u8>> {
    if text.len() > max * 2 || !text.len().is_multiple_of(2) {
        return Err(error("INVALID_CAPTURE_FRAME"));
    }
    text.as_bytes()
        .as_chunks::<2>()
        .0
        .iter()
        .map(|p| {
            let a = (p[0] as char)
                .to_digit(16)
                .ok_or_else(|| error("INVALID_CAPTURE_FRAME"))?;
            let b = (p[1] as char)
                .to_digit(16)
                .ok_or_else(|| error("INVALID_CAPTURE_FRAME"))?;
            Ok(((a << 4) | b) as u8)
        })
        .collect()
}
