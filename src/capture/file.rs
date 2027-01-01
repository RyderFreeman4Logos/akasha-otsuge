use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom};
use std::os::unix::fs::{FileExt, MetadataExt, OpenOptionsExt};
use std::path::Path;

use super::*;

const MAX_FRAME: usize = 16 * 1024 * 1024;
const ANCHOR: u64 = 4096;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct FileCursor {
    schema_version: u32,
    device: u64,
    inode: u64,
    generation: u64,
    offset: u64,
    prefix_sha256: String,
    tail_sha256: String,
}

fn open_source(path: &Path) -> std::io::Result<File> {
    // Linux O_NONBLOCK prevents a FIFO from hanging before the regular-file check.
    OpenOptions::new()
        .read(true)
        .custom_flags(0o4000)
        .open(path)
}

fn resume_loss(
    file: &File,
    metadata: &std::fs::Metadata,
    cursor: &FileCursor,
) -> Result<Option<LossReason>> {
    if cursor.device != metadata.dev() || cursor.inode != metadata.ino() {
        return Ok(Some(LossReason::Rotation));
    }
    if metadata.len() < cursor.offset {
        return Ok(Some(LossReason::Truncation));
    }
    let (first, last) = anchor(file, cursor.offset)?;
    Ok(
        (first != cursor.prefix_sha256 || last != cursor.tail_sha256)
            .then_some(LossReason::Truncation),
    )
}

fn confirmed_eof(path: &Path, checkpoint: &Checkpoint) -> Result<bool> {
    // A different path must go through the daemon's next authorization check.
    if path.canonicalize()? != path {
        return Ok(false);
    }
    let cursor: FileCursor = serde_json::from_str(&checkpoint.cursor)?;
    let file = open_source(path)?;
    let metadata = file.metadata()?;
    Ok(metadata.is_file()
        && metadata.len() == cursor.offset
        && resume_loss(&file, &metadata, &cursor)?.is_none()
        && file.read_at(&mut [0], cursor.offset)? == 0)
}

fn anchor_bytes(file: &File, offset: u64) -> Result<(Vec<u8>, Vec<u8>)> {
    let size = offset.min(ANCHOR) as usize;
    let mut first = vec![0; size];
    file.read_exact_at(&mut first, 0)?;
    let mut last = vec![0; size];
    file.read_exact_at(&mut last, offset - size as u64)?;
    Ok((first, last))
}

fn anchor(file: &File, offset: u64) -> Result<(String, String)> {
    let (first, last) = anchor_bytes(file, offset)?;
    Ok((hash(&first), hash(&last)))
}

fn next_anchor(file: &File, cursor: &FileCursor, line: &[u8]) -> Result<(String, String)> {
    let (mut first, mut last) = anchor_bytes(file, cursor.offset)?;
    if hash(&first) != cursor.prefix_sha256 || hash(&last) != cursor.tail_sha256 {
        return Err(error("CAPTURE_SOURCE_CHANGED"));
    }
    // The new boundary must describe the accepted frame, not a later file generation.
    first.extend_from_slice(&line[..line.len().min(ANCHOR as usize - first.len())]);
    if line.len() >= ANCHOR as usize {
        last.clear();
        last.extend_from_slice(&line[line.len() - ANCHOR as usize..]);
    } else {
        last.extend_from_slice(line);
    }
    Ok((
        hash(&first),
        hash(&last[last.len().saturating_sub(ANCHOR as usize)..]),
    ))
}

fn verify_frame(file: &File, mut offset: u64, line: &[u8]) -> Result<()> {
    const BLOCK: usize = 64 * 1024;
    let mut buf = vec![0; line.len().min(BLOCK)];
    for part in line.chunks(BLOCK) {
        let bytes = &mut buf[..part.len()];
        file.read_exact_at(bytes, offset)?;
        if bytes != part {
            return Err(error("CAPTURE_SOURCE_CHANGED"));
        }
        offset += part.len() as u64;
    }
    Ok(())
}

impl Capture<'_> {
    /// Reconcile only the explicit akasha-capture-v1 JSONL interchange format.
    /// The path is supplied by a trusted server; this does not discover a host session.
    pub async fn reconcile_jsonl(
        &self,
        binding: &CaptureBinding,
        path: &Path,
        limit: usize,
        config: u64,
    ) -> Result<ReconcileReport> {
        self.reconcile_file(binding, path, limit, config, |_| {})
            .await
    }

    async fn reconcile_file(
        &self,
        binding: &CaptureBinding,
        path: &Path,
        limit: usize,
        config: u64,
        boundary: impl FnMut(&'static str),
    ) -> Result<ReconcileReport> {
        let mut report = self
            .reconcile_decoded(
                binding,
                path,
                limit,
                config,
                |line| {
                    serde_json::from_slice::<CaptureFrame>(line)
                        .map(Some)
                        .map_err(|_| error("INVALID_CAPTURE_FRAME"))
                },
                boundary,
            )
            .await?;
        // Single-frame JSONL jobs can confirm EOF in this batch. Publication still
        // records backlog first. An inconclusive probe leaves normal resume in charge.
        if limit == 1
            && report.processed == 1
            && matches!(confirmed_eof(path, &report.checkpoint.checkpoint), Ok(true))
        {
            let mut checkpoint = report.checkpoint.checkpoint;
            checkpoint.pending = None;
            report.checkpoint = self
                .advance_checkpoint(
                    binding,
                    &Advance {
                        expected_revision: Some(report.checkpoint.revision),
                        checkpoint,
                    },
                    config,
                )
                .await?;
        }
        Ok(report)
    }

    pub(crate) async fn reconcile_decoded(
        &self,
        binding: &CaptureBinding,
        path: &Path,
        limit: usize,
        config: u64,
        mut decode: impl FnMut(&[u8]) -> Result<Option<CaptureFrame>>,
        mut boundary: impl FnMut(&'static str),
    ) -> Result<ReconcileReport> {
        if limit == 0 || limit > 64 || config == 0 {
            return Err(error("INVALID_CAPTURE_PAGE"));
        }
        let mut saved = self.checkpoint(binding)?;
        let mut checkpoint = saved
            .as_ref()
            .map(|v| v.checkpoint.clone())
            .unwrap_or(Checkpoint {
                cursor: String::new(),
                coverage: binding.coverage,
                loss: Vec::new(),
                pending: Some(PendingReason::Backlog),
            });
        let mut file = match open_source(path) {
            Ok(file) => file,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                checkpoint.pending = Some(PendingReason::SourceMissing);
                return Ok(ReconcileReport {
                    processed: 0,
                    deduplicated: 0,
                    checkpoint: self
                        .advance_checkpoint(
                            binding,
                            &Advance {
                                expected_revision: saved.map(|v| v.revision),
                                checkpoint,
                            },
                            config,
                        )
                        .await?,
                });
            }
            Err(e) => return Err(e.into()),
        };
        let metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(error("INVALID_CAPTURE_FILE"));
        }
        let empty = hash(b"");
        let mut cursor = if checkpoint.cursor.is_empty() {
            FileCursor {
                schema_version: 1,
                device: metadata.dev(),
                inode: metadata.ino(),
                generation: 0,
                offset: 0,
                prefix_sha256: empty.clone(),
                tail_sha256: empty,
            }
        } else {
            serde_json::from_str::<FileCursor>(&checkpoint.cursor)
                .map_err(|_| error("INVALID_CAPTURE_CHECKPOINT"))?
        };
        if cursor.schema_version != 1 {
            return Err(error("INVALID_CAPTURE_CHECKPOINT"));
        }
        let changed = resume_loss(&file, &metadata, &cursor)?;
        boundary("resume-validated");
        if let Some(loss) = changed {
            if !checkpoint.loss.contains(&loss) {
                checkpoint.loss.push(loss);
            }
            cursor.generation = cursor
                .generation
                .checked_add(1)
                .ok_or_else(|| error("CAPTURE_LIMIT"))?;
            cursor.device = metadata.dev();
            cursor.inode = metadata.ino();
            cursor.offset = 0;
            cursor.prefix_sha256 = hash(b"");
            cursor.tail_sha256 = cursor.prefix_sha256.clone();
        }
        checkpoint.cursor = serde_json::to_string(&cursor)?;
        checkpoint.pending = Some(PendingReason::Backlog);
        let ingress = Ingress::unverified(
            "capture-interchange",
            &digest(&binding.source)?,
            binding.scope.clone(),
        )?;
        let mut report = ReconcileReport {
            processed: 0,
            deduplicated: 0,
            checkpoint: CheckpointView {
                revision: 0,
                checkpoint: checkpoint.clone(),
            },
        };
        loop {
            file.seek(SeekFrom::Start(cursor.offset))?;
            let mut line = Vec::new();
            BufReader::new((&mut file).take((MAX_FRAME + 1) as u64))
                .read_until(b'\n', &mut line)?;
            if line.is_empty() {
                checkpoint.pending = None;
                break;
            }
            if line.len() > MAX_FRAME {
                checkpoint.pending = Some(PendingReason::OversizedFrame);
                break;
            }
            if line.last() != Some(&b'\n') {
                checkpoint.pending = Some(PendingReason::PartialTail);
                break;
            }
            let decoded = match decode(&line) {
                Ok(Some(v)) if v.schema_version == 1 => {
                    decode_hex(&v.raw_hex, MAX_RAW).map(|raw| Some((v.event, raw)))
                }
                Ok(None) => Ok(None),
                _ => Err(error("INVALID_CAPTURE_FRAME")),
            };
            let validated = match &decoded {
                Ok(Some((draft, raw))) => validate(draft, raw, config).map(Some),
                Ok(None) => Ok(None),
                Err(_) => Err(error("INVALID_CAPTURE_FRAME")),
            };
            let Ok(frame) = validated else {
                checkpoint.pending = Some(PendingReason::InvalidFrame);
                break;
            };
            // Detect concurrent changes to the consumed boundary before publishing a cursor.
            let current = file.metadata()?;
            if current.len() < cursor.offset + line.len() as u64
                || anchor(&file, cursor.offset)?
                    != (cursor.prefix_sha256.clone(), cursor.tail_sha256.clone())
            {
                return Err(error("CAPTURE_SOURCE_CHANGED"));
            }
            verify_frame(&file, cursor.offset, &line)?;
            boundary("frame-validated");
            let mut next = cursor.clone();
            next.offset = next
                .offset
                .checked_add(line.len() as u64)
                .ok_or_else(|| error("CAPTURE_LIMIT"))?;
            let (first, last) = next_anchor(&file, &cursor, &line)?;
            drop(line);
            next.prefix_sha256 = first;
            next.tail_sha256 = last;
            let mut next_checkpoint = checkpoint.clone();
            next_checkpoint.cursor = serde_json::to_string(&next)?;
            let duplicate = if let Some((event, _)) = &frame {
                self.current_event(
                    binding,
                    &EventRef {
                        source: binding.source.clone(),
                        event_id: event.event_id.clone(),
                    },
                )?
                .is_some()
            } else {
                false
            };
            let advance = Advance {
                expected_revision: saved.as_ref().map(|v| v.revision),
                checkpoint: next_checkpoint.clone(),
            };
            let result = if let Some((event, payload)) = frame {
                self.publish_validated(binding, event, payload, &ingress, Some(&advance), config)
                    .await
                    .map(Some)
            } else {
                self.advance_checkpoint(binding, &advance, config)
                    .await
                    .map(|_| None)
            };
            let published = match result {
                Ok(reference) => reference,
                Err(e)
                    if matches!(
                        e.code,
                        "CAPTURE_IDENTITY_CONFLICT" | "CAPTURE_MESSAGE_CONFLICT"
                    ) =>
                {
                    checkpoint.pending = Some(PendingReason::Conflict);
                    break;
                }
                Err(e) => return Err(e),
            };
            let committed = self
                .checkpoint_after(binding, published.as_ref())?
                .filter(|v| v.checkpoint == next_checkpoint)
                .ok_or_else(|| error("REVISION_CONFLICT"))?;
            report.processed += 1;
            report.deduplicated += usize::from(duplicate);
            if report.processed == limit {
                // The last frame already published the full page's backlog cursor.
                report.checkpoint = committed;
                return Ok(report);
            }
            saved = Some(committed);
            checkpoint = next_checkpoint;
            cursor = next;
        }
        report.checkpoint = self
            .advance_checkpoint(
                binding,
                &Advance {
                    expected_revision: saved.map(|v| v.revision),
                    checkpoint,
                },
                config,
            )
            .await?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let root = std::env::temp_dir().join(format!(
                "akasha-anchor-{}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir(&root).unwrap();
            Self(root)
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn frame_verification_checks_every_block_and_the_short_tail() {
        let fixture = Fixture::new();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(fixture.0.join("source"))
            .unwrap();
        let line = vec![b'a'; 128 * 1024 + 1];
        file.write_all_at(&line, 7).unwrap();
        verify_frame(&file, 7, &line).unwrap();
        for i in [0, 64 * 1024, line.len() - 1] {
            let offset = 7 + i as u64;
            file.write_all_at(b"b", offset).unwrap();
            assert_eq!(
                verify_frame(&file, 7, &line).unwrap_err().code,
                "CAPTURE_SOURCE_CHANGED"
            );
            file.write_all_at(b"a", offset).unwrap();
        }
        file.set_len(7 + line.len() as u64 - 1).unwrap();
        assert!(verify_frame(&file, 7, &line).is_err());
    }

    #[test]
    fn checkpoint_anchors_use_the_accepted_frame_after_a_concurrent_rewrite() {
        let fixture = Fixture::new();
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .open(fixture.0.join("source"))
            .unwrap();
        for (before, size) in [
            (0, 1),
            (0, 4096),
            (1, 1),
            (1, 9000),
            (4095, 200),
            (4096, 1),
            (7000, 9000),
        ] {
            let prefix = vec![b'p'; before];
            let line = vec![b'a'; size];
            file.set_len(0).unwrap();
            file.rewind().unwrap();
            file.write_all(&prefix).unwrap();
            // The line was validated as A; a same-inode writer now replaces it with B.
            file.write_all(&vec![b'b'; size]).unwrap();
            let cursor = FileCursor {
                schema_version: 1,
                device: 0,
                inode: 0,
                generation: 0,
                offset: before as u64,
                prefix_sha256: hash(&prefix[..before.min(ANCHOR as usize)]),
                tail_sha256: hash(&prefix[before.saturating_sub(ANCHOR as usize)..]),
            };
            let accepted = [prefix, line.clone()].concat();
            let expected = (
                hash(&accepted[..accepted.len().min(ANCHOR as usize)]),
                hash(&accepted[accepted.len().saturating_sub(ANCHOR as usize)..]),
            );
            assert_eq!(next_anchor(&file, &cursor, &line).unwrap(), expected);
            assert_eq!(file.stream_position().unwrap(), (before + size) as u64);
            if before > 0 {
                file.rewind().unwrap();
                file.write_all(b"changed prefix").unwrap();
                assert_eq!(
                    next_anchor(&file, &cursor, &line).unwrap_err().code,
                    "CAPTURE_SOURCE_CHANGED"
                );
            }
        }
    }

    fn frame(id: &str) -> Vec<u8> {
        let mut bytes = serde_json::to_vec(&serde_json::json!({
            "schema_version": 1,
            "event": {
                "event_id": id, "source_version": "1", "runtime_instance": "runtime",
                "branch": "main", "parent": null, "fork_cutoff": null,
                "event_time_ms": 10, "observed_time_ms": 20, "visibility": "user",
                "kind": {"kind": "message", "message_id": id, "phase": {"phase": "final"}},
                "text": id
            },
            "raw_hex": "00ff"
        }))
        .unwrap();
        bytes.push(b'\n');
        bytes
    }

    #[test]
    fn validated_payload_borrows_the_original_bytes_without_retaining_text_in_metadata() {
        let mut draft = serde_json::from_slice::<CaptureFrame>(&frame("old"))
            .unwrap()
            .event;
        draft.text = "a".repeat(MAX_TEXT);
        let raw = [0, 255];
        let (metadata, payload) = validate(&draft, &raw, 1).unwrap();
        assert_eq!(metadata.text.capacity(), 0);
        assert!(std::ptr::eq(payload.text, draft.text.as_str()));
        assert!(std::ptr::eq(payload.raw, raw.as_slice()));
        assert_eq!(payload.raw_sha256, hash(&raw));
        assert_eq!(payload.text_sha256, hash(draft.text.as_bytes()));
        draft.text.clear();
        assert_eq!(metadata, draft);
    }

    #[tokio::test]
    async fn reconcile_never_adopts_replacement_anchors_at_resume_or_frame_boundaries() {
        use crate::config::{Paths, resolve};
        for (stage, limit) in [
            ("resume-validated", 64),
            ("frame-validated", 64),
            ("append", 64),
            ("frame-validated", 1),
            ("append", 1),
            ("rotation", 1),
        ] {
            let f = Fixture::new();
            let store = Storage::open(
                &resolve(
                    "",
                    None,
                    "",
                    &Paths {
                        data_dir: f.0.join("data"),
                        socket_path: f.0.join("unused.sock"),
                    },
                )
                .unwrap(),
            )
            .await
            .unwrap();
            let binding = CaptureBinding::from_source(
                SourceIdentity {
                    adapter: "fixture".into(),
                    profile: "profile".into(),
                    session: "session".into(),
                    thread: "thread".into(),
                    agent: "agent".into(),
                },
                Scope {
                    user: "user".into(),
                    project: None,
                    branch_or_version: None,
                    session: None,
                },
                "live",
                CoverageLevel::AvailablePayloads,
            )
            .unwrap();
            let path = f.0.join("events.jsonl");
            let old = frame("old");
            // A rotated file can have exactly the same bytes.
            let next_id = if stage == "rotation" { "old" } else { "new" };
            let new = frame(next_id);
            assert_eq!(old.len(), new.len());
            std::fs::write(&path, &old).unwrap();
            let capture = Capture::new(&store);
            if stage == "resume-validated" {
                assert_eq!(
                    capture
                        .reconcile_jsonl(&binding, &path, 64, 1)
                        .await
                        .unwrap()
                        .processed,
                    1
                );
            }
            let boundary = if stage == "resume-validated" {
                stage
            } else {
                "frame-validated"
            };
            let mut changed = false;
            let report = capture
                .reconcile_file(&binding, &path, limit, 1, |at| {
                    if !changed && at == boundary {
                        if stage == "rotation" {
                            std::fs::rename(&path, f.0.join("rotated")).unwrap();
                        }
                        if stage == "append" {
                            OpenOptions::new()
                                .append(true)
                                .open(&path)
                                .unwrap()
                                .write_all(&new)
                                .unwrap();
                        } else {
                            std::fs::write(&path, &new).unwrap();
                        }
                        changed = true;
                    }
                })
                .await
                .unwrap();
            assert!(changed);
            if limit == 1 {
                assert_eq!(report.processed, 1);
                assert_eq!(
                    report.checkpoint.checkpoint.pending,
                    Some(PendingReason::Backlog),
                    "{stage}"
                );
            }
            let original = capture
                .event(
                    &binding,
                    &EventRef {
                        source: binding.source.clone(),
                        event_id: "old".into(),
                    },
                    store.sequence().unwrap(),
                )
                .unwrap()
                .unwrap();
            assert_eq!(capture.text(&original).unwrap(), "old");
            if stage != "append" {
                let cursor: FileCursor =
                    serde_json::from_str(&report.checkpoint.checkpoint.cursor).unwrap();
                assert_eq!(cursor.prefix_sha256, hash(&old), "{stage}");
                assert_eq!(cursor.tail_sha256, hash(&old), "{stage}");
            }
            let recovered = capture
                .reconcile_jsonl(&binding, &path, 64, 1)
                .await
                .unwrap();
            if stage == "append" {
                assert_eq!(report.processed, limit.min(2));
                assert_eq!(recovered.processed, 2 - report.processed);
                assert!(recovered.checkpoint.checkpoint.loss.is_empty());
            } else if stage == "rotation" {
                assert_eq!((recovered.processed, recovered.deduplicated), (1, 1));
                assert_eq!(recovered.checkpoint.checkpoint.loss, [LossReason::Rotation]);
            } else {
                assert_eq!(recovered.processed, 1, "{stage}");
                assert_eq!(
                    recovered.checkpoint.checkpoint.loss,
                    [LossReason::Truncation]
                );
            }
            assert!(
                capture
                    .message(&binding, next_id)
                    .unwrap()
                    .unwrap()
                    .final_event
                    .is_some()
            );
            store.close().await.unwrap();
        }
    }
}
