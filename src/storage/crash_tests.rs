use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use super::*;
use crate::config::{Paths, resolve};

mod incremental;
pub(crate) mod native_open;

thread_local! {
    pub(crate) static AUTHORITY_PROBES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(super) static BEFORE_WAL_SEQUENCE_READ: std::cell::Cell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::Cell::new(None) };
}

tokio::task_local! {
    pub(crate) static TRANSACTION_BEGINS: std::cell::Cell<usize>;
    pub(crate) static OUTBOX_GETS: std::cell::Cell<usize>;
}

pub(crate) fn checkpoint(phase: &str) {
    if std::env::var("AKASHA_TEST_CRASH_PHASE").as_deref() != Ok(phase) {
        return;
    }
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    // Publish the phase and readiness together; create alone can expose an empty marker.
    std::fs::write(root.join("reached.pending"), phase).unwrap();
    std::fs::rename(root.join("reached.pending"), root.join("reached")).unwrap();
    loop {
        std::thread::park();
    }
}

pub(super) async fn observe_commit(
    runtime: &tokio::runtime::Handle,
    mut tx: Transaction,
    on_pending: impl FnOnce(),
) -> std::result::Result<(), surrealkv::Error> {
    // Poll on the single-threaded native runtime so the flusher cannot race this observation.
    let (first, commit) = runtime
        .spawn(async move {
            let mut commit = Box::pin(async move { tx.commit().await });
            (futures::poll!(&mut commit), commit)
        })
        .await
        .unwrap();
    if let std::task::Poll::Ready(result) = first {
        return result;
    }
    on_pending();
    commit.await
}

#[tokio::test]
async fn commit_observation_distinguishes_ready_errors_and_pending_writes() {
    let root =
        std::env::temp_dir().join(format!("akasha-commit-observation-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let fixture = OwnedFixture(root);
    let store = Storage::open(&config(&fixture.0)).await.unwrap();
    let runtime = &store.tree.runtime;
    let unexpected = || panic!("a ready commit was reported as pending");
    observe_commit(runtime, store.tree.begin().unwrap(), unexpected)
        .await
        .unwrap();
    let read_only = store
        .tree
        .begin_with_mode(surrealkv::Mode::ReadOnly)
        .unwrap();
    assert!(matches!(
        observe_commit(runtime, read_only, unexpected).await,
        Err(surrealkv::Error::TransactionReadOnly)
    ));
    let mut tx = store.tree.begin().unwrap();
    tx.set(b"probe", b"written").unwrap();
    let mut pending = false;
    observe_commit(runtime, tx, || pending = true)
        .await
        .unwrap();
    assert!(pending);
    assert_eq!(
        store.tree.begin().unwrap().get(b"probe").unwrap().unwrap(),
        b"written"
    );
    store.close().await.unwrap();
}

fn config(root: &Path) -> ResolvedConfig {
    resolve(
        "",
        None,
        "",
        &Paths {
            data_dir: root.join("data"),
            socket_path: root.join("daemon.sock"),
        },
    )
    .unwrap()
}

fn request(id: &str) -> CommitRequest {
    CommitRequest {
        request_id: id.into(),
        config_generation: 1,
        policy_revision: Some("policy-1".into()),
        changes: [
            RecordKind::Evidence,
            RecordKind::Memory,
            RecordKind::State,
            RecordKind::Job,
        ]
        .into_iter()
        .map(|kind| Change {
            key: RecordKey {
                kind,
                id: id.into(),
            },
            expected_revision: None,
            content: "real atomic content\n".repeat(1024),
        })
        .collect(),
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}

#[test]
fn native_handle_keeps_its_directory_after_storage_owner_is_dropped() {
    let root = std::env::temp_dir().join(format!("akasha-native-owner-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        store.commit(&request("retained")).await.unwrap();
        let tree = store.tree.clone();
        let backup = root.join("native-backup");
        drop(store);
        let (tree, checkpoint) = tokio::task::spawn_blocking(move || {
            let checkpoint = tree.create_checkpoint(backup);
            (tree, checkpoint)
        })
        .await
        .unwrap();
        tree.close().await.unwrap();
        assert!(
            checkpoint.is_ok(),
            "native checkpoint lost its retained directory: {checkpoint:?}"
        );
    });
}

#[test]
#[ignore = "launched only by the final-drop supervisor with isolated descriptor numbers"]
fn native_final_drop_child() {
    use std::os::fd::AsRawFd;
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        store.commit(&request("drop")).await.unwrap();
        store.checkpoint(&root.join("backup")).await.unwrap();
        let authority = root.join("data/authority");
        let descriptors: Vec<i32> = std::fs::read_dir("/proc/self/fd")
            .unwrap()
            .filter_map(|entry| {
                let entry = entry.ok()?;
                (std::fs::read_link(entry.path()).ok()? == authority)
                    .then(|| entry.file_name().to_str()?.parse().ok())?
            })
            .collect();
        assert_eq!(descriptors.len(), 1);
        let fd = descriptors[0];
        let foreign = root.join("foreign");
        std::fs::create_dir_all(foreign.join("kv/wal")).unwrap();
        let victim = foreign.join("kv/wal/00000000000000000000.wal");
        std::fs::write(&victim, b"foreign WAL").unwrap();
        let foreign = std::fs::File::open(foreign).unwrap();
        drop(store);
        let deadline = Instant::now() + Duration::from_secs(5);
        while PathBuf::from(format!("/proc/self/fd/{fd}")).exists() {
            assert!(
                Instant::now() < deadline,
                "native close retained its directory indefinitely"
            );
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        // Duplicate only into a free number; never replace a live owner's descriptor.
        let reused = rustix::io::fcntl_dupfd_cloexec(&foreign, fd).unwrap();
        assert_eq!(reused.as_raw_fd(), fd);
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(
            std::fs::read(victim).ok().as_deref(),
            Some(b"foreign WAL".as_slice())
        );
    });
}

#[test]
fn final_native_drop_cannot_redirect_cleanup_after_descriptor_reuse() {
    let root = std::env::temp_dir().join(format!("akasha-final-drop-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let log = std::fs::File::create(root.join("child.log")).unwrap();
    let mut child = OwnedChild(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "storage::crash_tests::native_final_drop_child",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("AKASHA_TEST_CRASH_ROOT", &root)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(15);
    let status = loop {
        if let Some(status) = child.0.try_wait().unwrap() {
            break status;
        }
        assert!(Instant::now() < deadline, "final-drop child timed out");
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        status.success(),
        "{}",
        std::fs::read_to_string(root.join("child.log")).unwrap()
    );
}

#[test]
#[ignore = "launched only by the crash supervisor with an isolated database"]
fn crash_child() {
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        let receipt = store.commit(&request("crash")).await.unwrap();
        assert_eq!(receipt.commit_seq, 2);
        checkpoint("after-reply");
        panic!("requested crash checkpoint was not reached");
    });
}

struct OwnedFixture(PathBuf);

impl Drop for OwnedFixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}

struct OwnedChild(Child);

impl Drop for OwnedChild {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

#[test]
fn killed_transactions_recover_whole_batches_and_retry_exactly_once() {
    for phase in [
        "before-stage",
        "partial-stage",
        "before-commit",
        "commit-pending",
        "after-commit",
        "after-reply",
    ] {
        let root =
            std::env::temp_dir().join(format!("akasha-crash-{}-{phase}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _fixture = OwnedFixture(root.clone());
        let config = config(&root);
        runtime().block_on(async {
            let store = Storage::open(&config).await.unwrap();
            store.commit(&request("baseline")).await.unwrap();
            store.close().await.unwrap();
        });
        kill_at(&root, phase, "storage::crash_tests::crash_child");
        runtime().block_on(async {
            let store = Storage::open(&config).await.unwrap();
            let receipt = store.receipt("crash").unwrap();
            let seq = store.sequence().unwrap();
            let committed = receipt.is_some();
            assert_eq!(seq, if committed { 2 } else { 1 }, "{phase}");
            if phase.starts_with("after-") {
                assert!(committed, "lost acknowledged commit at {phase}");
            }
            if ["before-stage", "partial-stage", "before-commit"].contains(&phase) {
                assert!(!committed, "{phase}");
            }
            assert_eq!(store.outbox(2).unwrap().is_some(), committed);
            for change in &request("crash").changes {
                let current = store.current(&change.key).unwrap();
                assert_eq!(current.is_some(), committed, "{phase}");
                assert_eq!(store.revision(&change.key, 2).unwrap(), current);
                if let Some(revision) = current {
                    assert_eq!(revision.content, change.content);
                    assert_eq!(revision.content_sha256, hash(change.content.as_bytes()));
                    assert_eq!(revision.previous, None);
                }
            }
            let recovered = store.commit(&request("crash")).await.unwrap();
            if let Some(receipt) = receipt {
                assert_eq!(recovered, receipt);
            }
            assert_eq!(recovered.commit_seq, 2);
            assert_eq!(store.commit(&request("crash")).await.unwrap(), recovered);
            assert_eq!(store.sequence().unwrap(), 2);
            assert!(store.outbox(3).unwrap().is_none());
            for change in &request("baseline").changes {
                assert_eq!(
                    store.current(&change.key).unwrap().unwrap().content,
                    change.content
                );
            }
            store.close().await.unwrap();
            println!(
                "crash checkpoint={phase} recovered_seq={seq} retry_seq=2 all_records_atomic=true"
            );
        });
    }
}

#[tokio::test]
async fn empty_head_poll_rechecks_busy_reads_and_new_members() -> Result<()> {
    let root = std::env::temp_dir().join(format!("akasha-empty-poll-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await?;
    let key = |id: &str| RecordKey {
        kind: RecordKind::State,
        id: id.into(),
    };
    let (start, end) = (key("a"), key("g"));
    let poll = |after: Option<&str>, begins| {
        TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            let rows = store.poll_head_keys(&start, &end, after, 32).unwrap();
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), begins);
            rows
        })
    };

    let head = |begins| {
        TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            let value = store.current_for_poll(&start).unwrap();
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), begins);
            value
        })
    };
    {
        let _writer = store.writer.lock().await;
        assert!(poll(None, 1).is_empty());
        assert!(head(1).is_none());
    }
    assert!(head(1).is_none());
    assert!(head(0).is_none());
    assert!(poll(None, 1).is_empty());
    assert!(poll(None, 0).is_empty());
    {
        let _writer = store.writer.lock().await;
        assert!(poll(None, 1).is_empty());
        assert!(head(1).is_none());
    }
    assert!(poll(Some("c"), 1).is_empty());
    assert_eq!(
        store
            .poll_head_keys(&start, &end, None, 0)
            .unwrap_err()
            .code,
        "INVALID_PAGE"
    );
    // An unresolved WAL intent must bypass even a previously verified empty range.
    store.tree.arm_commit(1)?;
    assert!(poll(None, 1).is_empty());
    assert!(head(1).is_none());
    store.tree.finish_commit()?;
    store.commit(&request("g")).await?;
    assert!(poll(None, 0).is_empty());
    assert!(head(0).is_none());
    store.commit(&request("a")).await?;
    assert_eq!(head(1).unwrap().key, start);
    assert!(poll(Some("c"), 1).is_empty());
    assert_eq!(poll(None, 1), [key("a")]);
    store.commit(&request("d")).await?;
    assert_eq!(poll(None, 1), [key("a"), key("d")]);
    store.close().await
}

#[tokio::test]
async fn pending_wal_write_does_not_block_old_snapshot_reads() {
    let root = std::env::temp_dir().join(format!("akasha-arm-wal-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let first = store.commit(&request("first")).await.unwrap();
    let marker = root.join("data/authority/.pending-wal");
    let gate = native_open::Gate::new(&marker);
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (observed, progress) = std::sync::mpsc::channel();
    // An independent timeout releases the gate even if the caller runtime stalls.
    let probe = tokio::task::spawn_blocking(move || {
        let timeout = Duration::from_secs(5);
        gate.reached.recv_timeout(timeout).unwrap();
        entered.send(()).unwrap();
        let result = progress.recv_timeout(timeout);
        drop(gate);
        result
    });
    let mut next = request("second");
    next.changes
        .retain(|change| matches!(change.key.kind, RecordKind::Job | RecordKind::State));
    let mut submission = Box::pin(store.commit_job(next.clone(), false));
    assert!(futures::poll!(&mut submission).is_pending());
    paused.await.unwrap();
    drop(submission);
    assert!(store.writer.try_lock().is_err());
    assert_eq!(store.sequence().unwrap(), first.commit_seq);
    assert_eq!(store.receipt("first").unwrap().unwrap(), first);
    let key = &first.revisions[0].key;
    let row = store
        .poll_after_check(key, |point| {
            assert!(point.get(&next.changes[0].key)?.is_none());
            Ok(())
        })
        .unwrap()
        .unwrap();
    assert_eq!(row.commit_seq, first.commit_seq);
    assert!(
        store
            .read_state
            .lock()
            .await
            .cached_revision(key, row.commit_seq)
            .is_none()
    );
    assert!(futures::poll!(std::pin::pin!(store.close())).is_pending());
    assert!(futures::poll!(std::pin::pin!(store.commit(&next))).is_pending());
    let backup = root.join("backup");
    let mut checkpoint = std::pin::pin!(store.checkpoint(&backup));
    assert!(futures::poll!(&mut checkpoint).is_pending());
    assert!(!backup.exists());
    observed
        .send(())
        .expect("snapshot read blocked by WAL intent");
    probe.await.unwrap().unwrap();
    assert_eq!(checkpoint.await.unwrap(), first.commit_seq + 1);
    let receipt = store.receipt("second").unwrap().unwrap();
    assert_eq!(receipt.commit_seq, first.commit_seq + 1);
    assert_eq!(store.commit(&next).await.unwrap(), receipt);
    // A detached publication and its replay must leave both heads cold.
    assert_eq!(store.commit_job(next, false).await.unwrap(), receipt);
    TRANSACTION_BEGINS.sync_scope(Default::default(), || {
        for revision in &receipt.revisions {
            let row = store.current_for_poll(&revision.key).unwrap().unwrap();
            assert_eq!(row.commit_seq, receipt.commit_seq);
        }
        assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 2);
    });
    assert_eq!(marker.metadata().unwrap().len(), 0);
    store.close().await.unwrap();
}

#[tokio::test]
async fn slow_wal_observer_does_not_block_publication_or_clear_the_next_intent() {
    let root = std::env::temp_dir().join(format!("akasha-wal-observer-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Arc::new(Storage::open(&config(&root)).await.unwrap());
    let marker = root.join("data/authority/.pending-wal");

    // Stop between native publication and the writer clearing its first intent.
    let writer = store.writer.lock().await;
    let mut tx = store.tree.begin().unwrap();
    tx.set_durability(Durability::Immediate);
    tx.replace(SEQUENCE, &1u64.to_be_bytes()).unwrap();
    store.tree.arm_commit(1).unwrap();
    tx.commit().await.unwrap();

    let reader = store.clone();
    let (entered, paused) = tokio::sync::oneshot::channel();
    let (resume, release) = std::sync::mpsc::channel();
    let timeout = Duration::from_secs(5);
    let observer = tokio::task::spawn_blocking(move || {
        BEFORE_WAL_SEQUENCE_READ.set(Some(Box::new(move || {
            entered.send(()).unwrap();
            // Release even if the writer is stuck on the caller's single runtime thread.
            let _ = release.recv_timeout(timeout);
        })));
        reader.latest_read_point().unwrap().validated_at_seq
    });
    tokio::time::timeout(timeout, paused)
        .await
        .unwrap()
        .unwrap();
    store.tree.finish_commit().unwrap();
    drop(writer);
    assert_eq!(
        store.commit(&request("second")).await.unwrap().commit_seq,
        2
    );

    // A second reader must see the new snapshot while the old read is still paused.
    let writer = store.writer.lock().await;
    store.tree.arm_commit(3).unwrap();
    assert_eq!(store.sequence().unwrap(), 2);
    resume
        .send(())
        .expect("WAL observer blocked the writer or another reader");
    assert_eq!(observer.await.unwrap(), 1);
    assert_eq!(marker.metadata().unwrap().len(), 64);
    assert_eq!(
        store.tree.ready_for_commit().unwrap_err().code,
        "COMMIT_RESULT_UNKNOWN"
    );
    store.tree.finish_commit().unwrap();
    drop(writer);
    store.close().await.unwrap();
}

#[test]
fn published_sequence_clears_intent_before_reads_and_receipt_reuse() {
    let root = std::env::temp_dir().join(format!("akasha-published-wal-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let marker = root.join("data/authority/.pending-wal");
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        let first = store.commit(&request("first")).await.unwrap();
        let job = first
            .revisions
            .iter()
            .find(|r| r.key.kind == RecordKind::Job)
            .unwrap();
        let poll = || {
            store
                .current_for_poll(&job.key)
                .unwrap()
                .unwrap()
                .commit_seq
        };
        for seq in 2u64..=3 {
            // The native transaction publishes, but the original caller has
            // not disarmed its intent. Both observation paths must do so.
            let mut tx = store.tree.begin().unwrap();
            tx.set_durability(Durability::Immediate);
            tx.replace(SEQUENCE, &seq.to_be_bytes()).unwrap();
            store.tree.arm_commit(seq).unwrap();
            assert_eq!(store.sequence().unwrap(), seq - 1);
            // A detached native commit could still publish after an ordinary read.
            assert_eq!(
                store.read_current(|_| Ok(())).await.unwrap_err().code,
                "COMMIT_RESULT_UNKNOWN"
            );
            assert!(
                store
                    .read_with_heads(|heads| Ok(heads.is_none()))
                    .await
                    .unwrap()
            );
            assert_eq!(poll(), first.commit_seq);
            assert_eq!(marker.metadata().unwrap().len(), 64);
            tx.commit().await.unwrap();
            if seq == 2 {
                assert_eq!(store.sequence().unwrap(), seq);
            } else {
                let reused = store
                    .commit_or_reuse(|| Ok(CommitPlan::Reuse(first.clone())))
                    .await;
                assert_eq!(reused.unwrap(), first);
            }
            assert_eq!(marker.metadata().unwrap().len(), 0);
            store.tree.finish_commit().unwrap();
        }
        assert_eq!(poll(), first.commit_seq);
        assert_eq!(store.head_hits().await, 0);

        let head = store.current_for_poll(&job.key).unwrap().unwrap();
        let matches = || store.cached_poll_matches(&job.key, head.commit_seq, &head.content_sha256);
        assert!(matches());
        let writer = store.writer.lock().await;
        assert!(!matches());
        store.tree.arm_commit(4).unwrap();
        drop(writer);
        assert!(!matches());
        store.tree.finish_commit().unwrap();
        assert!(matches());
        assert_eq!(store.commit(&request("next")).await.unwrap().commit_seq, 4);
        store.close().await.unwrap();
    });
}

#[test]
fn legacy_opener_invalidates_an_interrupted_writer_before_acknowledging_data() {
    let root = std::env::temp_dir().join(format!("akasha-legacy-wal-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let config = config(&root);
    let authority = root.join("data/authority");
    runtime().block_on(async {
        let store = Storage::open(&config).await.unwrap();
        store.commit(&request("baseline")).await.unwrap();
        store.close().await.unwrap();
    });
    kill_at(&root, "before-commit", "storage::crash_tests::crash_child");
    let (old_segment, _, _) = interrupted::latest(&authority).unwrap();
    runtime().block_on(async {
        // Both format-2 engines rotate before serving any reads or writes.
        // Open the native tree directly, leaving the prior intent in place.
        let admission = layout::Admission::acquire(&root.join("data"), false).unwrap();
        let (dir, _) = layout::open_root(&admission).unwrap();
        let tree = Storage::open_tree(&config, &dir).unwrap();
        let (segment, wal, meta) = interrupted::latest(&authority).unwrap();
        assert!(segment > old_segment);
        let before = meta.len();
        let mut tx = tree.begin().unwrap();
        tx.set_durability(Durability::Immediate);
        tx.set(b"legacy-data", &[0x33; 1024]).unwrap();
        tx.commit().await.unwrap();
        tree.close().await.unwrap();
        drop(admission);
        let committed = wal.metadata().unwrap().len();
        assert!(committed > before + 8);
        let damaged = committed - 1;
        wal.set_len(damaged).unwrap();
        assert!(Storage::open(&config).await.is_err());
        assert_eq!(wal.metadata().unwrap().len(), damaged);
    });
}

#[test]
fn killed_writer_recovers_only_its_unfinished_wal_append() {
    use std::os::unix::fs::FileExt;

    let root = std::env::temp_dir().join(format!("akasha-short-wal-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let config = config(&root);
    let authority = root.join("data/authority");
    let baseline = runtime().block_on(async {
        let store = Storage::open(&config).await.unwrap();
        let receipt = store.commit(&request("baseline")).await.unwrap();
        store.close().await.unwrap();
        receipt
    });
    kill_at(&root, "before-commit", "storage::crash_tests::crash_child");
    // Reproduce the observed 3,876-byte Full record missing 1,409 bytes.
    let (segment, wal, meta) = interrupted::latest(&authority).unwrap();
    let before = meta.len();
    let mut short = vec![0x52; 7 + 3876 - 1409];
    short[4..6].copy_from_slice(&3876_u16.to_be_bytes());
    short[6] = 1;
    // The length field itself is outside the native checksum. An intact
    // payload with a damaged length must fail even with a matching intent.
    let crc = crc32fast::hash(&short[6..]);
    short[..4].copy_from_slice(&crc.to_be_bytes());
    wal.write_all_at(&short, before).unwrap();
    let (current, _, grown) = interrupted::latest(&authority).unwrap();
    assert_eq!(
        (current, grown.len()),
        (segment, before + short.len() as u64)
    );
    runtime().block_on(async {
        assert!(Storage::open(&config).await.is_err());
    });
    assert_eq!(wal.metadata().unwrap().len(), before + short.len() as u64);
    let mut complete = short[6..].to_vec();
    complete.resize(1 + 3876, 0x52);
    short[..4].copy_from_slice(&crc32fast::hash(&complete).to_be_bytes());
    wal.write_all_at(&short, before).unwrap();
    wal.sync_all().unwrap();
    drop(wal);
    runtime().block_on(async {
        let store = Storage::open(&config).await.unwrap();
        assert_eq!(store.sequence().unwrap(), 1);
        assert_eq!(store.receipt("baseline").unwrap().unwrap(), baseline);
        assert!(store.recorded_at_ms(1).unwrap() > 0);
        assert!(store.outbox(1).unwrap().is_some());
        assert!(store.receipt("crash").unwrap().is_none());
        assert!(store.outbox(2).unwrap().is_none());
        for change in request("baseline").changes {
            assert_eq!(
                store.current(&change.key).unwrap().unwrap().content,
                change.content
            );
        }
        let saved = std::fs::read_dir(&authority)
            .unwrap()
            .flatten()
            .find(|e| {
                e.file_name()
                    .as_encoded_bytes()
                    .starts_with(b"interrupted-")
            })
            .unwrap();
        assert_eq!(std::fs::read(saved.path()).unwrap(), short);
        let retry = store.commit(&request("crash")).await.unwrap();
        assert_eq!(retry.commit_seq, 2);
        store.close().await.unwrap();
        drop(store);
        let reopened = Storage::open(&config).await.unwrap();
        assert_eq!(reopened.commit(&request("crash")).await.unwrap(), retry);
        assert_eq!(reopened.sequence().unwrap(), 2);
        reopened.close().await.unwrap();
    });
}

pub(crate) fn kill_at(root: &Path, phase: &str, test: &str) {
    kill_at_with(root, phase, test, || ());
}

fn kill_at_with(root: &Path, phase: &str, test: &str, before_kill: impl FnOnce()) {
    let log = std::fs::File::create(root.join("child.log")).unwrap();
    let mut child = OwnedChild(
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                test,
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env("AKASHA_TEST_CRASH_ROOT", root)
            .env("AKASHA_TEST_CRASH_PHASE", phase)
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while !root.join("reached").exists() {
        assert!(
            child.0.try_wait().unwrap().is_none(),
            "child exited before {phase}: {}",
            std::fs::read_to_string(root.join("child.log")).unwrap()
        );
        assert!(Instant::now() < deadline, "child did not reach {phase}");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        std::fs::read_to_string(root.join("reached")).unwrap(),
        phase
    );
    before_kill();
    child.0.kill().unwrap();
    let status = child.0.wait().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        assert_eq!(status.signal(), Some(9));
    }
    assert!(!status.success());
}

#[test]
#[ignore = "launched only by the import crash supervisor"]
fn import_crash_child() {
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    runtime().block_on(async {
        Storage::import_archive(&config(&root), &root.join("archive"))
            .await
            .unwrap();
        panic!("requested import checkpoint was not reached");
    });
}

#[test]
fn import_runtime_boundary_rejects_invalid_metadata() {
    let root = std::env::temp_dir().join(format!("akasha-import-boundary-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        assert!(store.import_identity().unwrap().is_none());
        for value in [
            serde_json::json!({"archive_sha256":"a".repeat(64),"commit_seq":1}),
            serde_json::json!({"archive_sha256":"z".repeat(64),"commit_seq":0}),
            serde_json::json!({"archive_sha256":"a".repeat(64),"commit_seq":0,"extra":true}),
            serde_json::json!({"commit_seq":0}),
        ] {
            let mut tx = store.tree.begin().unwrap();
            tx.set(b"meta/archive_import", serde_json::to_vec(&value).unwrap())
                .unwrap();
            tx.commit().await.unwrap();
            assert!(
                matches!(store.import_identity(), Err(error) if error.code == "INVALID_ARCHIVE")
            );
            assert!(matches!(
                store.locally_created(&request("job").changes[3].key),
                Err(error) if error.code == "INVALID_ARCHIVE"
            ));
        }
        store.close().await.unwrap();
    });
}

fn assert_only_current_sequence(store: &Storage, expected: u64) {
    use surrealkv::LSMIterator;
    let tx = store.tree.begin().unwrap();
    let mut versions = tx.history(SEQUENCE, b"meta/commit_seq\0").unwrap();
    assert!(versions.seek_first().unwrap());
    assert_eq!(versions.value().unwrap(), expected.to_be_bytes());
    assert!(
        !versions.next().unwrap(),
        "obsolete counter version retained"
    );
}

#[test]
fn commit_replaces_legacy_counter_history_and_preserves_active_readers() {
    let root = std::env::temp_dir().join(format!("akasha-legacy-counter-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    runtime().block_on(async {
        let config = config(&root);
        let store = Storage::open(&config).await.unwrap();
        let original = request("legacy");
        let first = store.commit(&original).await.unwrap();
        let mut legacy = store.tree.begin().unwrap();
        legacy
            .set(SEQUENCE, &first.commit_seq.to_be_bytes())
            .unwrap();
        legacy.commit().await.unwrap();
        drop(legacy);
        store.close().await.unwrap();
        let store = Storage::open(&config).await.unwrap();
        let snapshot = store.tree.begin().unwrap();
        let mut update = request("update");
        let point = store.read_point(1).unwrap();
        let memory = original.changes[1].key.clone();
        update.changes.truncate(1);
        update.changes.push(Change {
            key: memory.clone(),
            expected_revision: Some(1),
            content: "revised".into(),
        });
        assert_eq!(store.commit(&update).await.unwrap().commit_seq, 2);
        let new_key = &update.changes[0].key;
        assert_eq!(point.get(&memory).unwrap().unwrap().commit_seq, 1);
        assert!(point.get(new_key).unwrap().is_none());
        drop(point);
        assert!(store.at(new_key, 1).unwrap().is_none());
        assert_eq!(store.at(new_key, 2).unwrap().unwrap().commit_seq, 2);
        assert_eq!(sequence(snapshot.get(SEQUENCE).unwrap()).unwrap(), 1);
        drop(snapshot);
        assert_only_current_sequence(&store, 2);
        assert_eq!(
            store.at(&memory, 1).unwrap().unwrap().content,
            original.changes[1].content
        );
        assert_eq!(store.at(&memory, 2).unwrap().unwrap().content, "revised");
        assert_eq!(store.commit(&original).await.unwrap(), first);
        store.close().await.unwrap();
    });
}

#[test]
fn default_budget_batches_more_writes_without_growing_the_cache_or_ssts() {
    assert_eq!(tree_sizes_mib(511), (8, 32, 8));
    assert_eq!(tree_sizes_mib(512), (16, 32, 8));
    assert_eq!(tree_sizes_mib(2047), (16, 32, 8));
    assert_eq!(tree_sizes_mib(2048), (64, 128, 64));
}

#[test]
fn each_storage_profile_bounds_cached_value_log_readers() {
    for budget in [511, 512, 2047, 2048] {
        assert_eq!(Storage::tree_options(budget).vlog_read_handle_capacity, 512);
    }
}

#[test]
fn inline_revision_drops_unused_compression_capacity() {
    let mut change = request("inline").changes.remove(0);
    change.content = "\0".repeat(MAX_RECORD_CONTENT_BYTES);
    let (encoded, digest) = change.compressed_revision(42).unwrap();
    assert!(encoded.len() <= VLOG_THRESHOLD);
    assert!((encoded.len() + 10..=2 * encoded.len()).contains(&encoded.capacity()));
    let stored: Revision = serde_json::from_slice(&decompress_revision(&encoded).unwrap()).unwrap();
    assert_eq!(stored.key, change.key);
    assert_eq!(stored.content, change.content);
    assert_eq!(stored.commit_seq, 42);
    assert_eq!(stored.content_sha256, digest);
    assert_eq!(stored.content_sha256, hash(change.content.as_bytes()));
}

#[test]
fn revision_buffers_use_single_frame_sizes_and_preserve_the_decode_limit() {
    let frame = zstd::bulk::compress(b"ab", 1).unwrap();
    let bytes = decompress_revision(&frame).unwrap();
    assert_eq!(bytes, b"ab");
    assert_eq!(bytes.capacity(), bytes.len());

    let stream = zstd::stream::encode_all(&b"cd"[..], 1).unwrap();
    assert_eq!(zstd_safe::get_frame_content_size(&stream).unwrap(), None);
    assert_eq!(decompress_revision(&stream).unwrap(), b"cd");
    assert_eq!(
        decompress_revision(&[&frame[..], &stream].concat()).unwrap(),
        b"abcd"
    );

    let full = zstd::bulk::compress(&vec![0; MIB], 1).unwrap();
    assert_eq!(decompress_revision(&full).unwrap().len(), MIB);
    let oversized = zstd::bulk::compress(&vec![0; MIB + 1], 1).unwrap();
    for invalid in [&oversized[..], &frame[..frame.len() - 1]] {
        assert_eq!(
            decompress_revision(invalid).unwrap_err().code,
            "STORAGE_CORRUPT"
        );
    }
}

#[tokio::test]
async fn read_point_bounds_revision_and_clock_to_the_same_snapshot() {
    let root = std::env::temp_dir().join(format!("akasha-point-clock-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let changes = chunks();
    store.commit_evidence(&changes, 1).await.unwrap();
    let key = &changes[0].key;
    let point = store.read_point(1).unwrap();
    assert_eq!(point.validated_at_seq, 2);
    for seq in [0, 2] {
        assert_eq!(
            point.revision(key, seq).unwrap_err().code,
            "INVALID_READ_POINT"
        );
        assert_eq!(
            point.recorded_at_ms(seq).unwrap_err().code,
            "INVALID_READ_POINT"
        );
    }
    let clock = store.recorded_at_ms(1).unwrap();
    let mut tx = store.tree.begin().unwrap();
    tx.set(key.revision(1).as_bytes(), b"broken").unwrap();
    tx.delete(b"clock/00000000000000000001").unwrap();
    tx.set(b"clock/00000000000000000002", b"broken").unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    assert_eq!(point.recorded_at_ms(1).unwrap(), clock);
    assert_eq!(
        point.revision(key, 1).unwrap().unwrap().content,
        changes[0].content
    );
    drop(point);
    for seq in [1, 2] {
        assert_eq!(
            store.recorded_at_ms(seq).unwrap_err().code,
            "STORAGE_CORRUPT"
        );
    }
    assert_eq!(
        store
            .read_point(1)
            .unwrap()
            .revision(key, 1)
            .unwrap_err()
            .code,
        "STORAGE_CORRUPT"
    );
    store.close().await.unwrap();
}

fn chunks() -> [Change; 2] {
    ["raw", "source"].map(|id| request(id).changes.remove(0))
}

#[test]
#[ignore = "crash supervisor child"]
fn chunk_child() {
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        store.commit_evidence(&chunks(), 1).await.unwrap();
        panic!("requested crash checkpoint was not reached");
    });
}

#[test]
fn evidence_group_recovers_and_exports_individual_commit_points() {
    for phase in ["before-commit", "commit-pending", "after-commit"] {
        let root =
            std::env::temp_dir().join(format!("akasha-chunks-{}-{phase}", std::process::id()));
        std::fs::create_dir(&root).unwrap();
        let _fixture = OwnedFixture(root.clone());
        kill_at(&root, phase, "storage::crash_tests::chunk_child");
        runtime().block_on(async {
            let source = config(&root);
            let store = Storage::open(&source).await.unwrap();
            let n = store.sequence().unwrap();
            assert!(n == 0 || n == 2);
            if phase != "commit-pending" {
                assert_eq!(n == 2, phase == "after-commit");
            }
            let changes = chunks();
            for c in &changes {
                assert_eq!(store.receipt(&c.key.id).unwrap().is_some(), n == 2);
                assert_eq!(store.current(&c.key).unwrap().is_some(), n == 2);
            }
            assert_eq!(store.commit_evidence(&changes, 1).await.unwrap(), [1, 2]);
            store.close().await.unwrap();
            let archive = root.join("archive");
            let target = config(&root.join("restored"));
            Storage::export_archive(&source, &archive).await.unwrap();
            Storage::import_archive(&target, &archive).await.unwrap();
            let store = Storage::open(&target).await.unwrap();
            assert_eq!(store.commit_evidence(&changes, 2).await.unwrap(), [1, 2]);
            {
                let point = store.read_point(1).unwrap();
                assert!(point.get(&changes[1].key).unwrap().is_none());
                assert_eq!(
                    point.get(&changes[0].key).unwrap().unwrap().content,
                    changes[0].content
                );
                let mut invalid = changes[0].key.clone();
                invalid.id.clear();
                assert_eq!(
                    point.get(&invalid).unwrap_err().code,
                    "INVALID_STORAGE_REQUEST"
                );
            }
            for (seq, c) in (1..).zip(changes) {
                assert!(store.at(&c.key, seq - 1).unwrap().is_none());
                assert_eq!(store.at(&c.key, seq).unwrap().unwrap().content, c.content);
                assert_eq!(store.receipt(&c.key.id).unwrap().unwrap().commit_seq, seq);
            }
            store.close().await.unwrap();
        });
    }
}

#[tokio::test]
async fn evidence_conflict_rolls_back_every_staged_chunk() {
    let root = std::env::temp_dir().join(format!("akasha-chunk-conflict-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let [a, b] = chunks();
    let mut bad = b.clone();
    bad.content.push('!');
    for batch in [
        vec![a.clone(), b.clone(), bad.clone()],
        vec![a.clone(), bad],
    ] {
        let before = store.sequence().unwrap();
        assert_eq!(
            store.commit_evidence(&batch, 1).await.unwrap_err().code,
            "IMMUTABLE_EVIDENCE"
        );
        assert_eq!(store.sequence().unwrap(), before);
        assert!(store.receipt(&a.key.id).unwrap().is_none());
        assert!(store.current(&a.key).unwrap().is_none());
        assert!(store.outbox(before + 1).unwrap().is_none());
        // An existing chunk can belong to a multi-key commit under its own ID.
        assert_eq!(
            store.commit(&request("source")).await.unwrap().commit_seq,
            1
        );
    }
    let mut ordinary = request("ordinary");
    ordinary.changes = vec![a.clone()];
    assert_eq!(
        store.commit_evidence(&[a.clone(), b, a], 2).await.unwrap(),
        [2, 1, 2]
    );
    assert_eq!(
        store.commit(&ordinary).await.unwrap_err().code,
        "REVISION_CONFLICT"
    );
    assert_eq!(store.sequence().unwrap(), 2);
    assert!(store.receipt("ordinary").unwrap().is_none());
    store.close().await.unwrap();
}

#[tokio::test]
async fn invalid_evidence_receipt_rolls_back_the_preceding_chunk() {
    let root = std::env::temp_dir().join(format!("akasha-chunk-receipt-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let batch = chunks();
    let [a, b] = &batch;
    for (missing, key) in [
        ("receipt", format!("receipt/{}", b.key.id)),
        ("head", b.key.head()),
    ] {
        let store = Storage::open(&config(&root.join(missing))).await.unwrap();
        assert_eq!(store.commit_evidence(&batch[1..], 1).await.unwrap(), [1]);
        let mut tx = store.tree.begin().unwrap();
        tx.delete(key.as_bytes()).unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(store.current(&b.key).unwrap().is_none(), missing == "head");
        assert_eq!(
            store.receipt(&b.key.id).unwrap().is_none(),
            missing == "receipt"
        );

        assert_eq!(
            store.commit_evidence(&batch, 1).await.unwrap_err().code,
            "INVALID_EVIDENCE_RECEIPT"
        );
        assert_eq!(store.sequence().unwrap(), 1);
        assert!(store.current(&a.key).unwrap().is_none());
        assert!(store.revision(&a.key, 2).unwrap().is_none());
        assert!(store.receipt(&a.key.id).unwrap().is_none());
        assert!(store.outbox(2).unwrap().is_none());
        let tx = store.tree.begin().unwrap();
        assert!(tx.get(b"clock/00000000000000000002").unwrap().is_none());
        drop(tx);
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn memory_outbox_keeps_order_and_releases_its_snapshot_before_memory_work() {
    let root = std::env::temp_dir().join(format!("akasha-memory-outbox-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let mut mixed = request("mixed");
    mixed.changes.push(request("before").changes.remove(1));
    store.commit_evidence(&chunks(), 1).await.unwrap();
    store.commit(&mixed).await.unwrap();
    let mut read = store.memory_outbox();
    assert!(read(1).unwrap().is_empty());
    assert!(read(2).unwrap().is_empty());
    let ids: Vec<_> = read(3).unwrap().into_iter().map(|r| r.key.id).collect();
    assert_eq!(ids, ["before", "mixed"]);
    store.commit(&request("after")).await.unwrap();
    assert_eq!(read(4).unwrap()[0].key.id, "after");
    assert_eq!(read(5).unwrap_err().code, "OUTBOX_GAP");
    drop(read);

    let mut tx = store.tree.begin().unwrap();
    let mut wrong = store.outbox(4).unwrap().unwrap();
    for seq in [5, 6] {
        if seq == 6 {
            wrong.commit_seq = seq;
        }
        tx.set(
            format!("outbox/{seq:020}").as_bytes(),
            serde_json::to_vec(&wrong).unwrap(),
        )
        .unwrap();
    }
    tx.commit().await.unwrap();
    drop(tx);
    for seq in [5, 6] {
        assert_eq!(
            store.memory_outbox()(seq).unwrap_err().code,
            "STORAGE_CORRUPT"
        );
    }
    store.close().await.unwrap();
}

#[tokio::test]
async fn sparse_outbox_prefix_stops_at_memory_boundaries_and_rejects_bad_rows() {
    let root = std::env::temp_dir().join(format!("akasha-outbox-prefix-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let mut tx = store.tree.begin().unwrap();
    for seq in (5..=63).filter(|&n| n != 14 && n != 39) {
        let reference = |kind, id: &str| RevisionRef {
            key: RecordKey {
                kind,
                id: id.to_owned(),
            },
            commit_seq: seq,
        };
        let mut entry = OutboxEntry {
            commit_seq: seq,
            revisions: vec![reference(RecordKind::Job, "metadata")],
        };
        if seq == 13 {
            entry.revisions.push(reference(RecordKind::Memory, "z"));
            entry.revisions.push(reference(RecordKind::Memory, "a"));
        }
        if seq == 48 {
            entry.commit_seq -= 1;
        }
        if seq == 57 {
            entry.revisions[0].commit_seq -= 1;
        }
        tx.set(
            format!("outbox/{seq:020}").as_bytes(),
            serde_json::to_vec(&entry).unwrap(),
        )
        .unwrap();
    }
    tx.commit().await.unwrap();
    drop(tx);

    let scan = |first, last| {
        let mut read = store.memory_outbox_prefix();
        for seq in [first, first + 1] {
            assert_eq!(read(seq, last).unwrap(), (seq, Vec::new()));
        }
        read(first + 2, last)
    };
    let (through, rows) = scan(5, 31).unwrap();
    assert_eq!(through, 13);
    assert_eq!(
        rows.iter().map(|r| r.key.id.as_str()).collect::<Vec<_>>(),
        ["z", "a"]
    );
    assert_eq!(scan(17, 25).unwrap(), (25, Vec::new()));
    assert_eq!(scan(17, 63).unwrap(), (32, Vec::new()));
    assert_eq!(scan(33, 63).unwrap_err().code, "OUTBOX_GAP");
    for first in [40, 49] {
        assert_eq!(scan(first, 63).unwrap_err().code, "STORAGE_CORRUPT");
    }
    store.close().await.unwrap();
}

#[tokio::test]
async fn compact_online_receipts_coexist_with_imported_objects() {
    let root = std::env::temp_dir().join(format!("akasha-receipts-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let source = config(&root.join("source"));
    let target = config(&root);
    let archive = root.join("archive");
    let original = request("a");
    let store = Storage::open(&source).await.unwrap();
    let first = store.commit(&original).await.unwrap();
    let outbox = store.outbox(1).unwrap().unwrap();
    let objects = [
        ("receipt/a", serde_json::to_vec(&first).unwrap()),
        (
            "outbox/00000000000000000001",
            serde_json::to_vec(&outbox).unwrap(),
        ),
    ];
    let raw = |store: &Storage, key: &str| {
        let tx = store.tree.begin().unwrap();
        tx.get(key.as_bytes()).unwrap().unwrap()
    };
    for (key, object) in &objects {
        let bytes = raw(&store, key);
        assert_eq!(bytes[0], b'[');
        assert_eq!(object[0], b'{');
        assert!(bytes.len() < object.len());
    }
    store.close().await.unwrap();
    Storage::export_archive(&source, &archive).await.unwrap();
    Storage::import_archive(&target, &archive).await.unwrap();
    let store = Storage::open(&target).await.unwrap();
    for (key, object) in objects {
        assert_eq!(raw(&store, key), object);
    }
    let mut local = request("b");
    local.policy_revision = None;
    let second = store.commit(&local).await.unwrap();
    for (job, created) in [(&original, false), (&local, true)] {
        TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            assert_eq!(store.locally_created(&job.changes[3].key).unwrap(), created);
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 1);
        });
    }
    assert_eq!(raw(&store, "receipt/b")[0], b'[');
    assert_eq!(store.commit(&original).await.unwrap(), first);
    assert_eq!(store.commit(&local).await.unwrap(), second);
    assert_eq!(store.outbox(1).unwrap().unwrap(), outbox);
    let local_outbox = store.outbox(2).unwrap().unwrap();
    assert_eq!(local_outbox.revisions, second.revisions);
    store.close().await.unwrap();
    Storage::import_archive(&target, &archive).await.unwrap();
    let mixed = root.join("mixed");
    Storage::export_archive(&target, &mixed).await.unwrap();
    let commits = std::fs::read(mixed.join("commits.jsonl")).unwrap();
    let prefix = std::fs::read(archive.join("commits.jsonl")).unwrap();
    let appended: serde_json::Value =
        serde_json::from_slice(commits.strip_prefix(prefix.as_slice()).unwrap()).unwrap();
    assert_eq!(appended["receipt"], serde_json::to_value(&second).unwrap());
}

#[test]
fn import_batches_disjoint_heads_without_splitting_a_commit() {
    let root = std::env::temp_dir().join(format!("akasha-import-batch-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let archive = root.join("archive");
    let key = |n: u64| RecordKey {
        kind: RecordKind::Memory,
        id: n.to_string(),
    };
    runtime().block_on(async {
        let source = config(&root.join("source"));
        let store = Storage::open(&source).await.unwrap();
        for (id, range) in [("z", 0..31), ("m", 31..63), ("a", 63..65)] {
            let mut batch = request(id);
            batch.changes = range
                .map(|n| Change {
                    key: key(n),
                    expected_revision: None,
                    content: id.into(),
                })
                .collect();
            store.commit(&batch).await.unwrap();
        }
        store.close().await.unwrap();
        Storage::export_archive(&source, &archive).await.unwrap();
    });
    let target = config(&root);
    for phase in ["import-staged", "import-head"] {
        kill_at(&root, phase, "storage::crash_tests::import_crash_child");
        std::fs::remove_file(root.join("reached")).unwrap();
        runtime().block_on(async {
            let admission = layout::Admission::acquire(&root.join("data"), true).unwrap();
            let stage = import_publish::Root::open(&admission, ".archive-import").unwrap();
            let tree = Storage::open_tree(&target, &stage).unwrap();
            let tx = tree.begin().unwrap();
            if phase == "import-staged" {
                // Archive order is a, m, z. Only the first two commits fit.
                assert!(tx.get(b"receipt/a").unwrap().is_some());
                assert!(tx.get(b"receipt/m").unwrap().is_some());
                assert!(tx.get(b"receipt/z").unwrap().is_none());
                assert_eq!(sequence(tx.get(SEQUENCE).unwrap()).unwrap(), 0);
            } else {
                assert_eq!(sequence(tx.get(SEQUENCE).unwrap()).unwrap(), 2);
            }
            assert!(tx.get(key(63).head().as_bytes()).unwrap().is_none());
            drop(tx);
            tree.close().await.unwrap();
        });
    }
    runtime().block_on(async {
        Storage::import_archive(&target, &archive).await.unwrap();
        let restored = Storage::open(&target).await.unwrap();
        assert_eq!(restored.sequence().unwrap(), 3);
        {
            // Compare imported keys at the commit boundary, including the lookahead slot.
            let point = restored.read_point(2).unwrap();
            assert_eq!(
                point.head_keys_at(&key(62), &key(65), None, 2).unwrap(),
                [(key(62), true), (key(63), false), (key(64), true)]
            );
            assert_eq!(
                point
                    .head_keys_at(&key(62), &key(65), Some("63"), 2)
                    .unwrap(),
                [(key(64), false)]
            );
        }
        for (n, seq) in [(0, 1), (62, 2), (63, 3), (64, 3)] {
            assert!(restored.at(&key(n), seq - 1).unwrap().is_none());
            assert_eq!(restored.at(&key(n), seq).unwrap().unwrap().commit_seq, seq);
        }
        restored.close().await.unwrap();
    });
}

#[test]
fn killed_archive_import_resumes_staging_heads_and_publication_without_duplicates() {
    for phase in [
        "import-staged",
        "import-head",
        "import-before-publish",
        "import-published",
    ] {
        let root = std::env::temp_dir().join(format!(
            "akasha-import-crash-{}-{phase}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let _fixture = OwnedFixture(root.clone());
        let original = request("z-original");
        let memory = original.changes[1].key.clone();
        let (receipts, clocks, views) = runtime().block_on(async {
            let source_config = config(&root.join("source"));
            let source = Storage::open(&source_config).await.unwrap();
            let mut receipts = vec![source.commit(&original).await.unwrap()];
            let mut change = original.clone();
            change.request_id = "a-amendment".into();
            change.changes.retain(|c| c.key.kind == RecordKind::Memory);
            change.changes[0].expected_revision = Some(1);
            change.changes[0].content = "corrected".into();
            receipts.push(source.commit(&change).await.unwrap());
            change.request_id = "m-retired".into();
            change.changes[0].expected_revision = Some(2);
            change.changes[0].content = "retired".into();
            receipts.push(source.commit(&change).await.unwrap());
            let clocks: Vec<_> = (1..=3).map(|s| source.recorded_at_ms(s).unwrap()).collect();
            let views: Vec<_> = (0..=3).map(|s| source.at(&memory, s).unwrap()).collect();
            source.close().await.unwrap();
            Storage::export_archive(&source_config, &root.join("archive"))
                .await
                .unwrap();
            (receipts, clocks, views)
        });
        kill_at(&root, phase, "storage::crash_tests::import_crash_child");
        assert_eq!(
            root.join("data/authority").exists(),
            phase == "import-published"
        );
        if phase != "import-published" {
            assert!(root.join("data/.archive-import/kv").is_dir());
        }
        runtime().block_on(async {
            let target = config(&root);
            if phase == "import-staged" {
                use std::os::unix::fs::PermissionsExt;
                let stage = root.join("data/.archive-import");
                std::fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o755)).unwrap();
                let error = Storage::import_archive(&target, &root.join("archive"))
                    .await
                    .err()
                    .expect("accepted public staging directory");
                assert_eq!(error.code, "UNSAFE_STORAGE_PATH");
                assert!(!root.join("data/authority").exists());
                std::fs::set_permissions(&stage, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            for _ in 0..2 {
                Storage::import_archive(&target, &root.join("archive"))
                    .await
                    .unwrap();
                let restored = Storage::open(&target).await.unwrap();
                assert_eq!(restored.sequence().unwrap(), 3);
                assert_only_current_sequence(&restored, 3);
                for (seq, view) in views.iter().enumerate() {
                    assert_eq!(&restored.at(&memory, seq as u64).unwrap(), view);
                }
                for (index, receipt) in receipts.iter().enumerate() {
                    assert_eq!(
                        restored.receipt(&receipt.request_id).unwrap().as_ref(),
                        Some(receipt)
                    );
                    assert_eq!(
                        restored.recorded_at_ms(receipt.commit_seq).unwrap(),
                        clocks[index]
                    );
                }
                assert_eq!(restored.commit(&original).await.unwrap(), receipts[0]);
                assert_eq!(restored.import_identity().unwrap().unwrap().commit_seq, 3);
                assert!(!restored.locally_created(&original.changes[0].key).unwrap());
                restored.close().await.unwrap();
            }
            assert!(!root.join("data/.archive-import").exists());
        });
        println!("import checkpoint={phase} signal=9 recovered_seq=3 duplicate_commits=0");
    }
}

fn capture_input() -> (
    crate::capture::CaptureBinding,
    crate::capture::EventDraft,
    crate::domain::Ingress,
    crate::capture::Advance,
) {
    use crate::capture::*;
    use crate::domain::{Ingress, Scope};
    let scope = Scope {
        user: "user".into(),
        project: None,
        branch_or_version: None,
        session: None,
    };
    let binding = CaptureBinding::from_source(
        SourceIdentity {
            adapter: "fixture".into(),
            profile: "p".into(),
            session: "s".into(),
            thread: "t".into(),
            agent: "a".into(),
        },
        scope.clone(),
        "log",
        CoverageLevel::AvailablePayloads,
    )
    .unwrap();
    let event = EventDraft {
        event_id: "original".into(),
        source_version: "1".into(),
        runtime_instance: "source-runtime".into(),
        branch: "main".into(),
        parent: None,
        fork_cutoff: None,
        event_time_ms: None,
        observed_time_ms: 1,
        visibility: Visibility::User,
        kind: EventKind::Message {
            message_id: "message".into(),
            phase: MessagePhase::Final,
        },
        text: "精确原文\0\n".repeat(15000),
    };
    let ingress = Ingress::unverified("fixture", "binding", scope).unwrap();
    let advance = Advance {
        expected_revision: None,
        checkpoint: Checkpoint {
            cursor: "source-offset-1".into(),
            coverage: CoverageLevel::AvailablePayloads,
            loss: vec![],
            pending: None,
        },
    };
    (binding, event, ingress, advance)
}

#[tokio::test]
async fn capture_receipt_probe_only_covers_its_own_request() {
    let root = std::env::temp_dir().join(format!("akasha-capture-receipt-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let mut write = request("published");
    let first = store.commit(&write).await.unwrap();
    assert_eq!(
        store
            .commit_capture("published", |_| panic!("replay prepared a write"))
            .await
            .unwrap(),
        first
    );
    assert_eq!(
        store
            .commit_capture("fresh", |_| Ok(CommitPlan::Write(request("other"))))
            .await
            .unwrap_err()
            .code,
        "INVALID_STORAGE_REQUEST"
    );
    write.config_generation += 1;
    assert_eq!(
        store.commit(&write).await.unwrap_err().code,
        "IDEMPOTENCY_CONFLICT"
    );
    write.request_id = "fresh".into();
    assert_eq!(
        store
            .commit_capture("fresh", |_| Ok(CommitPlan::Write(write)))
            .await
            .unwrap_err()
            .code,
        "REVISION_CONFLICT"
    );
    assert_eq!(store.sequence().unwrap(), first.commit_seq);
    assert!(store.receipt("fresh").unwrap().is_none());
    assert!(store.receipt("other").unwrap().is_none());
    store.close().await.unwrap();
}

#[tokio::test]
async fn single_frame_capture_reads_each_current_event_in_one_snapshot() {
    use crate::capture::{EventKind, MessagePhase};
    let message = |phase| EventKind::Message {
        message_id: "message".into(),
        phase,
    };
    for kind in [
        EventKind::Execution,
        message(MessagePhase::Delta { index: 0 }),
        message(MessagePhase::Final),
    ] {
        check_frame_transactions(kind).await;
    }
}

async fn check_frame_transactions(kind: crate::capture::EventKind) {
    use crate::capture::{Capture, CaptureFrame, Visibility, encode_hex};
    let root = std::env::temp_dir().join(format!("akasha-event-point-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let (binding, mut event, _, _) = capture_input();
    event.kind = kind;
    event.visibility = Visibility::Tool;
    event.text = "x".repeat(4096);
    let mut frame = serde_json::to_vec(&CaptureFrame {
        schema_version: 1,
        raw_hex: encode_hex(event.text.as_bytes()),
        event,
    })
    .unwrap();
    frame.push(b'\n');
    let path = root.canonicalize().unwrap().join("events.jsonl");
    std::fs::write(&path, frame).unwrap();
    TRANSACTION_BEGINS
        .scope(std::cell::Cell::new(0), async {
            let report = Capture::new(&store)
                .reconcile_jsonl(&binding, &path, 1, 1)
                .await
                .unwrap();
            assert_eq!((report.processed, report.deduplicated), (1, 0));
            assert_eq!(report.checkpoint.checkpoint.pending, None);
            // Two preflight reads, three writes and one event/checkpoint confirmation.
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 6);
            assert_eq!(store.head_hits().await, 1);
            assert_eq!(
                Capture::new(&store).checkpoint(&binding).unwrap().unwrap(),
                report.checkpoint
            );
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 7);
        })
        .await;
    store.close().await.unwrap();
}

#[tokio::test]
async fn capture_lineage_and_missing_references_each_use_one_fixed_snapshot() {
    use crate::capture::{Capture, EventDraft, EventKind, EventRef};
    let root = std::env::temp_dir().join(format!("akasha-lineage-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let (binding, mut event, ingress, _) = capture_input();
    let capture = Capture::new(&store);
    let ingest = async |event: &EventDraft| {
        capture
            .ingest(&binding, event, b"raw", &ingress, None, 1)
            .await
            .unwrap()
    };
    event.text.clear();
    event.kind = EventKind::Execution;
    let first = ingest(&event).await.event.reference;
    let late = EventRef {
        event_id: "late".into(),
        ..first.clone()
    };
    event.event_id = "middle".into();
    event.parent = Some(late.clone());
    let middle = ingest(&event).await;
    event.event_id = "tip".into();
    event.parent = Some(middle.event.reference.clone());
    event.kind = EventKind::Compaction {
        first: first.into(),
        last: late.clone().into(),
        originals: vec![late.clone()],
    };
    let tip = ingest(&event).await;

    // Backfill the missing parent, closing a cycle beyond the historical page.
    event.event_id = late.event_id.clone();
    event.kind = EventKind::Execution;
    let now = ingest(&event).await.revision;
    let page = |at, limit| capture.lineage(&binding, &tip.event.reference, at, limit);
    TRANSACTION_BEGINS
        .scope(std::cell::Cell::new(0), async {
            let old = page(tip.revision, 2).unwrap();
            assert_eq!(TRANSACTION_BEGINS.with(|n| n.replace(0)), 1);
            assert_eq!(old.events, [tip.clone(), middle.clone()]);
            assert_eq!(old.missing, Some(late.clone()));
            assert!(old.next.is_none());
            assert_eq!(
                capture
                    .missing_references(&binding, &tip, tip.revision)
                    .unwrap(),
                std::slice::from_ref(&late)
            );
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 1);
        })
        .await;
    assert_eq!(page(now, 2).unwrap().next, Some(late));
    assert_eq!(page(now, 3).unwrap().next, Some(middle.event.reference));
    assert_eq!(page(now, 4).unwrap_err().code, "CAPTURE_PARENT_CYCLE");
    store.close().await.unwrap();
}

#[test]
#[ignore = "launched only by the capture crash supervisor"]
fn capture_crash_child() {
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        let (binding, mut event, ingress, advance) = capture_input();
        let raw = if std::env::var("AKASHA_TEST_CRASH_PHASE").as_deref() == Ok("capture-small") {
            event.text = "x".repeat(4096);
            event.text.as_bytes().to_vec()
        } else {
            vec![0xff; 150000]
        };
        crate::capture::Capture::new(&store)
            .ingest(&binding, &event, &raw, &ingress, Some(&advance), 1)
            .await
            .unwrap();
        panic!("capture crash checkpoint not reached");
    });
}

#[test]
fn killed_small_capture_keeps_first_observation_and_all_evidence() {
    let root = std::env::temp_dir().join(format!("akasha-small-capture-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    kill_at(
        &root,
        "capture-small",
        "storage::crash_tests::capture_crash_child",
    );
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        let capture = crate::capture::Capture::new(&store);
        let (binding, mut event, ingress, advance) = capture_input();
        assert_eq!(store.sequence().unwrap(), 3);
        assert!(capture.checkpoint(&binding).unwrap().is_none());
        event.text = "x".repeat(4096);
        event.observed_time_ms = 17;
        event.source_version = "2".into();
        let raw = event.text.as_bytes();
        let accepted = capture
            .ingest(&binding, &event, raw, &ingress, Some(&advance), 2)
            .await
            .unwrap();
        assert_eq!(accepted.revision, 4);
        assert_eq!(accepted.event.metadata.observed_time_ms, 1);
        assert_eq!(accepted.event.metadata.source_version, "1");
        assert_eq!(capture.raw(&accepted).unwrap(), raw);
        assert_eq!(capture.text(&accepted).unwrap(), event.text);
        assert_eq!(capture.checkpoint(&binding).unwrap().unwrap().revision, 4);
        for seq in 1..=3 {
            let entry = store.outbox(seq).unwrap().unwrap();
            let receipt = store.receipt(&entry.revisions[0].key.id).unwrap().unwrap();
            assert_eq!((receipt.commit_seq, receipt.config_generation), (seq, 1));
        }
        assert_eq!(
            store
                .receipt(&accepted.event.publication_request_id)
                .unwrap()
                .unwrap()
                .config_generation,
            1
        );
        store.close().await.unwrap();
    });
}

#[test]
fn killed_capture_reuses_staged_chunks_and_publishes_checkpoint_atomically() {
    use crate::capture::{Capture, EventRef, SourceIdentity};
    for phase in [
        "capture-intent",
        "capture-raw",
        "capture-source",
        "capture-published",
    ] {
        let root = std::env::temp_dir().join(format!(
            "akasha-capture-crash-{}-{phase}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let _fixture = OwnedFixture(root.clone());
        kill_at(&root, phase, "storage::crash_tests::capture_crash_child");
        runtime().block_on(async {
            let store=Storage::open(&config(&root)).await.unwrap();let capture=Capture::new(&store);let (binding,event,ingress,advance)=capture_input();
            let reference=EventRef{source:SourceIdentity{adapter:"fixture".into(),profile:"p".into(),session:"s".into(),thread:"t".into(),agent:"a".into()},event_id:event.event_id.clone()};
            let before=capture.event(&binding,&reference,store.sequence().unwrap()).unwrap();let checkpoint=capture.checkpoint(&binding).unwrap();
            assert_eq!(before.is_some(),phase=="capture-published");assert_eq!(checkpoint.is_some(),before.is_some());
            if let (Some(event),Some(checkpoint))=(&before,&checkpoint) {assert_eq!(event.revision,checkpoint.revision);}
            let raw=vec![0xff;150000];let accepted=capture.ingest(&binding,&event,&raw,&ingress,Some(&advance),1).await.unwrap();
            assert_eq!(capture.checkpoint(&binding).unwrap().unwrap().revision,accepted.revision);
            assert_eq!(capture.raw(&accepted).unwrap(),raw);assert_eq!(capture.text(&accepted).unwrap(),event.text);
            let sequence=store.sequence().unwrap();assert_eq!(capture.ingest(&binding,&event,&raw,&ingress,Some(&advance),1).await.unwrap(),accepted);assert_eq!(store.sequence().unwrap(),sequence);
            store.close().await.unwrap();println!("capture checkpoint={phase} SIGKILL_recovered=true checkpoint_atomic=true retry_unchanged=true");
        });
    }
}

#[test]
fn import_publication_admission_excludes_open_and_restore_before_authority_creation() {
    use std::os::unix::fs::OpenOptionsExt;
    let root = std::env::temp_dir().join(format!("akasha-import-admission-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = OwnedFixture(root.clone());
    runtime().block_on(async {
        let source = Storage::open(&config(&root.join("source"))).await.unwrap();
        source.commit(&request("original")).await.unwrap();
        let backup = root.join("backup");
        source.checkpoint(&backup).await.unwrap();
        source.close().await.unwrap();
        let mut missed = Vec::new();
        for entry in ["open", "restore"] {
            let target = root.join(entry);
            let cfg = config(&target);
            let data = target.join("data");
            layout::private_dir(&data, true).unwrap();
            let guard = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(data.join(".archive-import.lock"))
                .unwrap();
            guard.try_lock().unwrap();
            let result = if entry == "open" {
                Storage::open(&cfg).await
            } else {
                Storage::restore(&cfg, &backup).await
            };
            let denied = match result {
                Ok(store) => {
                    store.close().await.unwrap();
                    false
                }
                Err(error) => error.code == "IMPORT_BUSY",
            };
            let untouched = !data.join("authority").exists();
            eprintln!("entry={entry} denied={denied} authority_untouched={untouched}");
            if !denied || !untouched {
                missed.push(entry);
            }
            guard.unlock().unwrap();
            if denied && untouched {
                let store = if entry == "open" {
                    Storage::open(&cfg).await
                } else {
                    Storage::restore(&cfg, &backup).await
                }
                .unwrap();
                store.close().await.unwrap();
            }
        }
        assert!(
            missed.is_empty(),
            "publication admission bypassed: {missed:?}"
        );
    });
}
