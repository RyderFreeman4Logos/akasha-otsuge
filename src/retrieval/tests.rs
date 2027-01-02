use super::*;
use crate::config::{Paths, ReviewMode, resolve};
use crate::domain::*;
use std::path::PathBuf;

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let root = std::env::temp_dir().join(format!(
            "akasha-index-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        ));
        crate::daemon::private_dir(&root).unwrap();
        Self(root)
    }
    fn config(&self) -> ResolvedConfig {
        resolve(
            "",
            None,
            "",
            &Paths {
                data_dir: self.0.join("data"),
                socket_path: self.0.join("run/socket"),
            },
        )
        .unwrap()
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn scope() -> Scope {
    Scope {
        user: "fixture".into(),
        project: Some("alpha".into()),
        branch_or_version: None,
        session: None,
    }
}
async fn memory(store: &Storage, id: &str, claim: &str, previous: Option<u64>) -> u64 {
    scoped_memory(store, id, claim, previous, scope()).await
}
async fn scoped_memory(
    store: &Storage,
    id: &str,
    claim: &str,
    previous: Option<u64>,
    scope: Scope,
) -> u64 {
    let domain = Domain::new(store);
    let ingress = Ingress::tool("fixture", "fixture", scope.clone()).unwrap();
    let source_id = format!("{id}/{}", hash(claim.as_bytes()));
    let receipt = domain
        .record_source(
            &format!("source/{source_id}"),
            &SourceDraft {
                event_id: source_id.clone(),
                scope: scope.clone(),
                text: claim.into(),
                reported_role: None,
                event_time_ms: None,
                observed_time_ms: 1,
            },
            &ingress,
            1,
        )
        .await
        .unwrap();
    let source = domain.source(&source_id, receipt.commit_seq).unwrap();
    let draft = MemoryDraft {
        kind: MemoryKind::Fact,
        scope: scope.clone(),
        claim: claim.into(),
        rationale: "fixture".into(),
        conditions: vec![],
        assumptions: vec![],
        source_spans: vec![SourceSpan {
            event_id: source_id.clone(),
            revision: receipt.commit_seq,
            content_sha256: source.content_sha256,
            start: 0,
            end: claim.len(),
        }],
        valid_from_ms: None,
        valid_until_ms: None,
    };
    domain
        .propose(
            &MemoryWrite {
                request_id: format!("write/{source_id}"),
                memory_id: id.into(),
                expected_revision: previous,
                draft,
            },
            &ingress,
            &Policy {
                revision: "fixture".into(),
                config_generation: 1,
                mode: ReviewMode::Automatic,
                scope,
                adopt_explicit_decisions: false,
            },
        )
        .await
        .unwrap()
        .commit_seq
}
async fn sync(index: &Index, store: &Storage, target: u64) -> Status {
    loop {
        let status = index
            .sync_batch(store, target, 1, &|| Ok(()))
            .await
            .unwrap();
        if status.lexical_watermark >= target {
            return status;
        }
    }
}

#[tokio::test]
async fn lexical_sync_rechecks_each_read_and_progress_publication() {
    for deny_at in [3, 4] {
        let fixture = Fixture::new();
        let config = fixture.config();
        let store = Storage::open(&config).await.unwrap();
        memory(&store, "first", "first keyword", None).await;
        let target = memory(&store, "second", "second keyword", None).await;
        let index = Index::open(&config, &store).await.unwrap();
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let authorize = || {
            if checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1 >= deny_at {
                Err(error("READ_DENIED"))
            } else {
                Ok(())
            }
        };
        let result = index.sync_batch(&store, target, 1, &authorize).await;
        assert!(matches!(result, Err(e) if e.code == "READ_DENIED"));
        assert_eq!(status(&store).unwrap().lexical_watermark, 0);
        let progress = sync(&index, &store, target).await;
        assert_eq!(progress.indexed_rows, 2);
        drop(index);
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn one_authority_batch_bounds_native_versions_and_keeps_every_lexical_row() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let mut expected = std::collections::BTreeSet::new();
    for i in 0..16 {
        let id = format!("batch-{i}");
        let seq = memory(&store, &id, "nativebatch searchable body", None).await;
        expected.insert((id, seq));
    }
    let target = store.sequence().unwrap();
    assert_eq!(target, 32);
    let index = Index::open(&config, &store).await.unwrap();
    let before = index.table.version().await.unwrap();
    let progress = index
        .sync_batch(&store, target, 1, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(progress.lexical_watermark, target);
    assert_eq!(progress.indexed_rows, expected.len());
    assert_eq!(
        index
            .keyword("nativebatch", &scope(), 100)
            .await
            .unwrap()
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>(),
        expected
    );
    let versions = index.table.version().await.unwrap() - before;
    // Includes native-index initialization.
    assert!(
        versions <= 8,
        "one bounded authority batch created {versions} native versions"
    );
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn a_small_lexical_increment_preserves_a_large_index_segment_across_reopen() {
    use lance::index::DatasetIndexExt;

    async fn body_segments(index: &Index) -> Vec<String> {
        let dataset = index.table.dataset().unwrap().get().await.unwrap();
        dataset
            .load_indices()
            .await
            .unwrap()
            .iter()
            .filter(|segment| segment.name == "body_idx")
            .map(|segment| segment.uuid.to_string())
            .collect()
    }

    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let old = memory(&store, "seed-0", "original sequoia", None).await;
    let mut target = old;
    for i in 1..512 {
        target = memory(&store, &format!("seed-{i}"), "base cypress", None).await;
    }
    sync(&index, &store, target).await;
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    drop(index);
    // The first 16 rows were indexed before the remaining 496. Compact their now-common coverage.
    let index = Index::open(&config, &store).await.unwrap();
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    let fragment_rows: Vec<_> = dataset.iter_fragments().map(|f| f.physical_rows).collect();
    assert_eq!(fragment_rows, [Some(512)]);
    drop(dataset);
    let base = body_segments(&index).await;
    assert_eq!(base.len(), 1);
    drop(index);

    let index = Index::open(&config, &store).await.unwrap();
    let fresh = memory(&store, "increment", "amethyst orchard", None).await;
    sync(&index, &store, fresh).await;
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    let segments = body_segments(&index).await;
    assert!(segments.contains(&base[0]));
    assert_eq!(segments.len(), 2);
    assert_eq!(
        index.keyword("amethyst", &scope(), 20).await.unwrap(),
        vec![("increment".into(), fresh)]
    );
    let other = Scope {
        project: Some("other".into()),
        ..scope()
    };
    assert!(
        index
            .keyword("amethyst", &other, 20)
            .await
            .unwrap()
            .is_empty()
    );
    for count in [64, 32, 16, 8, 4, 2, 1] {
        for i in 0..count {
            target = memory(&store, &format!("delta-{count}-{i}"), "cypress", None).await;
        }
        sync(&index, &store, target).await;
        index
            .maintain_tables(None, false, &|| Ok(()))
            .await
            .unwrap();
        let segments = body_segments(&index).await;
        assert!(segments.len() <= 4, "{segments:?}");
        assert!(segments.contains(&base[0]));
    }
    assert_eq!(
        index.keyword("sequoia", &scope(), 20).await.unwrap(),
        vec![("seed-0".into(), old)]
    );
    let updated = memory(&store, "seed-0", "copper meadow", Some(old)).await;
    sync(&index, &store, updated).await;
    let mut removals = NativeBatch::new(index.owner.budget_mib);
    removals
        .push(&index.table, hash(b"increment"), None)
        .await
        .unwrap();
    removals.flush(&index.table).await.unwrap();
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    assert!(
        index
            .keyword("amethyst", &scope(), 20)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        index
            .keyword("sequoia", &scope(), 20)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        index.keyword("copper", &scope(), 20).await.unwrap(),
        vec![("seed-0".into(), updated)]
    );
    assert!(
        index
            .keyword("copper", &other, 20)
            .await
            .unwrap()
            .is_empty()
    );
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn native_batches_keep_last_operations_and_flush_bounded_buffers() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let row = |id: &str, body: &str| {
        RecordBatch::try_new(
            index.schema.clone(),
            vec![
                Arc::new(StringArray::from(vec![hash(id.as_bytes())])),
                Arc::new(StringArray::from(vec![id])),
                Arc::new(UInt64Array::from(vec![1u64])),
                Arc::new(StringArray::from(vec!["scope"])),
                Arc::new(StringArray::from(vec![body])),
            ],
        )
        .unwrap()
    };
    let first = hash(b"first");
    let second = hash(b"second");
    let mut pending = NativeBatch::new(512);
    pending
        .push(&index.table, first.clone(), Some(row("first", "old")))
        .await
        .unwrap();
    pending.push(&index.table, first, None).await.unwrap();
    pending
        .push(&index.table, second.clone(), None)
        .await
        .unwrap();
    pending
        .push(&index.table, second.clone(), Some(row("second", "latest")))
        .await
        .unwrap();
    pending.flush(&index.table).await.unwrap();
    let stored: Vec<RecordBatch> = index
        .table
        .query()
        .execute()
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    assert_eq!(stored.iter().map(RecordBatch::num_rows).sum::<usize>(), 1);
    let body = stored[0]
        .column_by_name("body")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert_eq!(body.value(0), "latest");
    index
        .table
        .create_index(&["key"], NativeIndex::BTree(BTreeIndexBuilder::default()))
        .execute()
        .await
        .unwrap();
    // Insert and replace in one indexed merge, then replay the same keys.
    for _ in 0..2 {
        for (id, body) in [("second", "stale"), ("first", "new"), ("second", "updated")] {
            pending
                .push(&index.table, hash(id.as_bytes()), Some(row(id, body)))
                .await
                .unwrap();
        }
        pending.flush(&index.table).await.unwrap();
        assert_eq!(index.table.count_rows(None).await.unwrap(), 2);
        for (id, body) in [("first", "new"), ("second", "updated")] {
            let filter = format!("id = '{id}' AND body = '{body}'");
            assert_eq!(index.table.count_rows(Some(filter)).await.unwrap(), 1);
        }
    }
    pending
        .push(&index.table, hash(b"first"), None)
        .await
        .unwrap();
    pending.push(&index.table, second, None).await.unwrap();
    pending.flush(&index.table).await.unwrap();
    assert_eq!(index.table.count_rows(None).await.unwrap(), 0);

    let mut pending = NativeBatch::new(4);
    let large = "x".repeat(96 * 1024);
    pending
        .push(&index.table, hash(b"large-1"), Some(row("large-1", &large)))
        .await
        .unwrap();
    assert_eq!(index.table.count_rows(None).await.unwrap(), 0);
    pending
        .push(&index.table, hash(b"large-2"), Some(row("large-2", &large)))
        .await
        .unwrap();
    assert_eq!(index.table.count_rows(None).await.unwrap(), 2);
    index.table.delete("true").await.unwrap();

    let observer = index
        .owner
        .connection
        .open_table(table_name(&index.generation))
        .execute()
        .await
        .unwrap();
    let mut pending = NativeBatch::new(512);
    for i in 0..255 {
        let id = format!("tiny-{i}");
        pending
            .push(&index.table, hash(id.as_bytes()), Some(row(&id, "tiny")))
            .await
            .unwrap();
    }
    assert_eq!(index.table.count_rows(None).await.unwrap(), 0);
    pending
        .push(
            &index.table,
            hash(b"tiny-255"),
            Some(row("tiny-255", "tiny")),
        )
        .await
        .unwrap();
    assert_eq!(index.table.count_rows(None).await.unwrap(), 256);
    pending.flush(&index.table).await.unwrap();
    assert_eq!(index.table.count_rows(None).await.unwrap(), 256);
    // A lazy handle must observe the other's append even on an empty deletion.
    let version = index.table.version().await.unwrap();
    assert!(observer.version().await.unwrap() < version);
    pending
        .push(&observer, hash(b"missing"), None)
        .await
        .unwrap();
    pending.flush(&observer).await.unwrap();
    assert_eq!(observer.version().await.unwrap(), version);
    assert_eq!(observer.count_rows(None).await.unwrap(), 256);
    pending
        .push(&observer, hash(b"tiny-0"), None)
        .await
        .unwrap();
    pending.flush(&observer).await.unwrap();
    assert_eq!(observer.count_rows(None).await.unwrap(), 255);
    drop(observer);
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn native_row_count_includes_deletions_and_checks_incomplete_manifests() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let table = &index.table;
    assert_eq!(native_row_count(table).await.unwrap(), 0);
    append_lexical_range(&index, 1..4, &scope()).await;
    append_lexical_range(&index, 4..6, &scope()).await;
    assert_eq!(native_row_count(table).await.unwrap(), 5);
    table.delete("revision = 2").await.unwrap();
    let wrapper = table.dataset().unwrap();
    let current = wrapper.get().await.unwrap();
    let expected = current.count_rows(None).await.unwrap();
    assert_eq!(expected, 4);
    assert_eq!(current.manifest_row_count().unwrap(), Some(expected));
    assert_eq!(native_row_count(table).await.unwrap(), expected);

    // Change only the private snapshot's metadata, keeping the real data and deletion files.
    let edit = |change: fn(&mut lance::table::format::Manifest)| {
        let mut copy = (*current).clone();
        change(Arc::make_mut(&mut copy.manifest));
        wrapper.update(copy);
    };
    edit(|m| {
        m.writer_version = None;
        Arc::make_mut(&mut m.fragments)[0].physical_rows = Some(99);
    });
    assert_eq!(native_row_count(table).await.unwrap(), expected);
    edit(|m| Arc::make_mut(&mut m.fragments)[0].physical_rows = None);
    assert_eq!(native_row_count(table).await.unwrap(), expected);
    edit(|m| {
        let fragment = &mut Arc::make_mut(&mut m.fragments)[0];
        fragment.deletion_file.as_mut().unwrap().num_deleted_rows = None;
    });
    assert_eq!(native_row_count(table).await.unwrap(), expected);
    edit(|m| Arc::make_mut(&mut m.fragments)[0].files.clear());
    assert_eq!(native_row_count(table).await.unwrap_err().code, "INDEX_IO");
    edit(|m| Arc::make_mut(&mut m.fragments)[0].physical_rows = Some(0));
    assert_eq!(
        native_row_count(table).await.unwrap_err().code,
        "INDEX_CORRUPT"
    );
    edit(|m| Arc::make_mut(&mut m.fragments)[1].physical_rows = Some(usize::MAX));
    assert_eq!(
        native_row_count(table).await.unwrap_err().code,
        "INDEX_CORRUPT"
    );
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn contiguous_prefix_records_superseded_and_not_required_completions() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let old = memory(&store, "setting", "old setting", None).await;
    let new = memory(&store, "setting", "new setting", Some(old)).await;
    let index = Index::open(&config, &store).await.unwrap();
    assert_eq!(sync(&index, &store, new).await.lexical_watermark, new);
    for (seq, reason) in [(1, "not_required"), (old, "superseded"), (new, "indexed")] {
        let key = RecordKey {
            kind: RecordKind::State,
            id: format!("search/completion/{GENERATION}/{seq:020}"),
        };
        let record = store
            .current(&key)
            .unwrap()
            .expect("watermark requires durable completion reasons for every covered sequence");
        let value: serde_json::Value = serde_json::from_str(&record.content).unwrap();
        assert_eq!(value["seq"], seq);
        if reason == "not_required" {
            assert_eq!(value["reason"], reason);
        } else {
            assert_eq!(value["records"][0]["outcome"], reason);
        }
    }
    assert_eq!(
        index.keyword("new", &scope(), 20).await.unwrap(),
        vec![("setting".into(), new)]
    );
    assert!(index.keyword("old", &scope(), 20).await.unwrap().is_empty());
    drop(index);
    store.close().await.unwrap();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    assert_eq!(status(&store).unwrap().lexical_watermark, new);
    assert_eq!(
        index.keyword("new", &scope(), 20).await.unwrap(),
        vec![("setting".into(), new)]
    );
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn incremental_completion_ranges_reopen_between_single_records() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let first = memory(&store, "setting", "original", None).await;
    sync(&index, &store, first).await;
    // The preceding checkpoint and 16 source/memory pairs span 32 entries plus one.
    let mut last = first;
    for i in 0..16 {
        last = memory(&store, "setting", &format!("revision {i}"), Some(last)).await;
    }
    assert_eq!(last, first + 33);
    let full = index.sync_batch(&store, last, 1, &|| Ok(())).await.unwrap();
    assert_eq!(full.lexical_watermark, last - 1);
    drop(index);
    store.close().await.unwrap();

    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    assert_eq!(sync(&index, &store, last).await.lexical_watermark, last);
    let committed = store.sequence().unwrap();
    sync(&index, &store, last).await;
    assert_eq!(store.sequence().unwrap(), committed);
    let read = |suffix: &str, seq: u64| {
        store
            .current(&RecordKey {
                kind: RecordKind::State,
                id: format!("search/completion{suffix}/{GENERATION}/{seq:020}"),
            })
            .unwrap()
    };
    let range = read("-range", first + 1).unwrap();
    let value: serde_json::Value = serde_json::from_str(&range.content).unwrap();
    assert_eq!(value["first"], first + 1);
    assert_eq!(value["last"], last - 1);
    let rows = value["outcomes_by_outbox_memory_order"].as_array().unwrap();
    assert_eq!(rows.len(), 32);
    for seq in first..=last {
        assert_eq!(read("", seq).is_some(), seq == first || seq == last);
        assert_eq!(read("-range", seq).is_some(), seq == first + 1);
    }
    for (i, row) in rows.iter().enumerate() {
        let expected = if i > 0 && i % 2 == 0 {
            serde_json::json!(["superseded"])
        } else {
            serde_json::json!([])
        };
        assert_eq!(*row, expected);
    }
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn appended_index_retains_mixed_language_symbols_and_versions_after_reopen() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    memory(
        &store,
        "first",
        "离线 offline query load_config v2.3.1",
        None,
    )
    .await;
    let index = Index::open(&config, &store).await.unwrap();
    sync(&index, &store, store.sequence().unwrap()).await;
    memory(
        &store,
        "second",
        "在线 online publish send_message v3.4.2",
        None,
    )
    .await;
    sync(&index, &store, store.sequence().unwrap()).await;
    drop(index);
    store.close().await.unwrap();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    for (query, expected) in [
        ("离线", "first"),
        ("offline", "first"),
        ("load_config", "first"),
        ("v2.3.1", "first"),
        ("在线", "second"),
        ("send_message", "second"),
        ("v3.4.2", "second"),
    ] {
        let found = index.keyword(query, &scope(), 20).await.unwrap();
        assert!(
            found.first().is_some_and(|(id, _)| id == expected),
            "{query}: {found:?}"
        );
    }
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
#[ignore = "launched only by the crash supervisor with an isolated database"]
async fn crash_child() {
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    let fixture = std::mem::ManuallyDrop::new(Fixture(root));
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    if fixture.0.join("bulk").exists() {
        index
            .sync_window(
                &store,
                store.sequence().unwrap(),
                1,
                &mut SyncMode::for_backlog(2048, false, &|| Ok(())),
                &|| Ok(()),
            )
            .await
            .unwrap();
    } else {
        sync(&index, &store, store.sequence().unwrap()).await;
    }
    panic!("index crash checkpoint not reached");
}

#[tokio::test]
async fn bulk_crash_replays_appends_and_publishes_sparse_ranges_atomically() {
    let fixture = Fixture::new();
    std::fs::write(fixture.0.join("bulk"), []).unwrap();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let domain = Domain::new(&store);
    for seq in 1..=2046 {
        let name = format!("metadata-{seq}");
        domain
            .set_read_grant(&name, &name, None, None, 1)
            .await
            .unwrap();
    }
    // Put one edit on each side of the existing ledger boundary.
    let original = memory(&store, "setting", "old setting", None).await;
    assert_eq!(original, 2048);
    let target = memory(&store, "other", "durable other", None).await;
    store.close().await.unwrap();
    crate::storage::crash_tests::kill_at(
        &fixture.0,
        "index-before-progress",
        "retrieval::tests::crash_child",
    );

    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    assert_eq!(index.table.count_rows(None).await.unwrap(), 2);
    assert_eq!(status(&store).unwrap().lexical_watermark, 0);
    let range = |first| RecordKey {
        kind: RecordKind::State,
        id: format!("search/completion-range/{GENERATION}/{first:020}"),
    };
    assert!(store.current(&range(1)).unwrap().is_none());
    assert!(store.current(&range(2049)).unwrap().is_none());
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let ran = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let check = || {
        use std::sync::atomic::Ordering::Relaxed;
        match checks.fetch_add(1, Relaxed) {
            0 => {
                let ran = ran.clone();
                tokio::spawn(async move { ran.store(true, Relaxed) });
            }
            8 => assert!(ran.load(Relaxed), "sparse scan starved the IPC thread"),
            64 => return Err(error("LEASE_LOST")),
            _ => {}
        }
        Ok(())
    };
    // A known ceiling avoids extra lease checks while scanning native rows.
    // After 64 checks through seq 2048 the next check guards the tail flush.
    let mode = &mut SyncMode::Bulk {
        native_ceiling: Some(target),
        check: &check,
    };
    assert!(
        matches!(index.sync_window(&store, target, 1, mode, &|| Ok(())).await,
        Err(e) if e.code == "LEASE_LOST")
    );
    assert_eq!(status(&store).unwrap().lexical_watermark, 0);
    assert!(store.current(&range(1)).unwrap().is_none());
    assert!(store.current(&range(2049)).unwrap().is_none());
    let mode = &mut SyncMode::for_backlog(target, false, &|| Ok(()));
    use crate::storage::crash_tests::OUTBOX_GETS;
    let (progress, window) = OUTBOX_GETS
        .scope(Default::default(), async {
            let result = index
                .sync_window(&store, target, 1, mode, &|| Ok(()))
                .await
                .unwrap();
            let gets = OUTBOX_GETS.with(std::cell::Cell::get);
            assert!(
                gets <= 256,
                "{gets} point reads for a sparse 2,050-entry window"
            );
            result
        })
        .await;
    let window = window.unwrap();
    assert!(window.matches(&store, target, 0, target));
    assert_eq!(window.empty.count_set_bits(), target as usize - 2);
    assert!(!window.empty.value(original as usize - 1));
    assert!(!window.empty.value(target as usize - 1));
    assert_eq!(
        (progress.lexical_watermark, progress.indexed_rows),
        (target, 2)
    );
    let record = store.current(&range(1)).unwrap().unwrap();
    let first: serde_json::Value = serde_json::from_str(&record.content).unwrap();
    assert_eq!(first["generation"], GENERATION);
    assert_eq!(first["first"], 1);
    assert_eq!(first["last"], 2048);
    assert_eq!(first["empty"], "not_required");
    let tail = store.current(&range(2049)).unwrap().unwrap();
    assert_eq!(record.commit_seq, tail.commit_seq);
    assert_eq!(
        record.commit_seq,
        store.current(&state_key()).unwrap().unwrap().commit_seq
    );
    let second: serde_json::Value = serde_json::from_str(&tail.content).unwrap();
    assert_eq!(second["first"], 2049);
    assert_eq!(second["last"], target);
    let rows = first["outcomes_by_outbox_memory_order"].as_array().unwrap();
    assert_eq!(rows.len(), 2048);
    assert!(
        rows[..2047]
            .iter()
            .all(|r| r.as_array().unwrap().is_empty())
    );
    assert_eq!(rows[2047], serde_json::json!(["indexed"]));
    assert_eq!(
        second["outcomes_by_outbox_memory_order"],
        serde_json::json!([[], ["indexed"]])
    );
    let interim = memory(&store, "setting", "superseded setting", Some(original)).await;
    let final_seq = memory(&store, "setting", "updated setting", Some(interim)).await;
    let (update, _) = index
        .sync_window(&store, final_seq, 1, mode, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(
        (update.lexical_watermark, update.indexed_rows),
        (final_seq, 2)
    );
    let next: serde_json::Value =
        serde_json::from_str(&store.current(&range(target + 1)).unwrap().unwrap().content).unwrap();
    for (seq, outcome) in [(interim, "superseded"), (final_seq, "indexed")] {
        let revisions = store.outbox(seq).unwrap().unwrap().revisions;
        let reference = revisions
            .iter()
            .find(|r| r.key.kind == RecordKind::Memory)
            .unwrap();
        assert_eq!(reference.key.id, "setting");
        assert_eq!(reference.commit_seq, seq);
        assert_eq!(
            next["outcomes_by_outbox_memory_order"][(seq - target - 1) as usize],
            serde_json::json!([outcome])
        );
    }
    assert!(index.keyword("old", &scope(), 10).await.unwrap().is_empty());
    assert_eq!(
        index.keyword("updated", &scope(), 10).await.unwrap(),
        vec![("setting".to_owned(), final_seq)]
    );
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn bulk_rechecks_the_lease_at_publication_and_recovers_in_the_same_writer() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let target = memory(&store, "partial", "partial native append", None).await;
    let index = Index::open(&config, &store).await.unwrap();
    let checks = AtomicUsize::new(0);
    let check = || {
        if checks.fetch_add(1, Ordering::Relaxed) == 1 {
            Err(error("LEASE_LOST"))
        } else {
            Ok(())
        }
    };
    let mut mode = SyncMode::for_backlog(2048, false, &check);
    assert!(
        matches!(index.sync_window(&store, target, 1, &mut mode, &|| Ok(())).await,
                     Err(e) if e.code == "LEASE_LOST")
    );
    assert_eq!(status(&store).unwrap().lexical_watermark, 0);
    assert_eq!(index.table.count_rows(None).await.unwrap(), 1);
    // The source-only prefix cannot certify the unpublished native row as safe to append.
    let (prefix, window) = index
        .sync_window(&store, target - 1, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    let empty = window.unwrap().empty;
    assert_eq!(empty.count_set_bits(), empty.len());
    assert_eq!(prefix.lexical_watermark, target - 1);
    assert!(matches!(
        mode,
        SyncMode::Bulk {
            native_ceiling: None,
            ..
        }
    ));
    let (progress, _) = index
        .sync_window(&store, target, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(
        (progress.lexical_watermark, progress.indexed_rows),
        (target, 1)
    );
    // A short published range (also possible at the Memory-outcome limit) must
    // permit subsequent disjoint appends at its true watermark.
    let mut batch = NativeBatch::new(index.budget_mib);
    mode.prepare_batch(&mut batch, &index.table, target, true, &|| Ok(()))
        .await
        .unwrap();
    assert!(batch.append_only);

    let old = memory(&store, "partial", "old update", Some(target)).await;
    let updated = memory(&store, "partial", "new update", Some(old)).await;
    let mut mode = SyncMode::for_backlog(2048, false, &|| Ok(()));
    let (skipped, window) = index
        .sync_window(&store, old, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    let window = window.unwrap();
    assert!(window.matches(&store, old, target, old));
    assert!(!window.empty.value((old - target - 1) as usize));
    assert_eq!(skipped.lexical_watermark, old);
    assert!(matches!(
        mode,
        SyncMode::Bulk {
            native_ceiling: None,
            ..
        }
    ));
    // A replacement forces a keyed merge, including first revisions that follow in this batch.
    let extra = memory(&store, "extra", "fresh addition", None).await;
    let (merged, _) = index
        .sync_window(&store, extra, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!((merged.lexical_watermark, merged.indexed_rows), (extra, 2));
    assert!(matches!(
        mode,
        SyncMode::Bulk {
            native_ceiling: None,
            ..
        }
    ));
    assert_eq!(
        index.keyword("update", &scope(), 10).await.unwrap(),
        vec![("partial".into(), updated)]
    );
    let last = memory(&store, "last", "another addition", None).await;
    let (appended, _) = index
        .sync_window(&store, last, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(appended.indexed_rows, 3);
    assert!(matches!(mode, SyncMode::Bulk { native_ceiling: Some(high), .. } if high == last));
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn dense_bulk_ranges_append_after_an_early_checkpoint_and_defer_candidate_indexes() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let original = memory(&store, "original", "early original", None).await;
    let mut record = Domain::new(&store)
        .active("original")
        .unwrap()
        .unwrap()
        .record;
    for seq in 0..257 {
        let mut changes = Vec::new();
        for n in 0..16 {
            let id = format!("dense-{seq}-{n}");
            record.semantic_sha256 = semantic_hash(&id, &record.draft, &record.provenance).unwrap();
            changes.push(Change {
                key: RecordKey {
                    kind: RecordKind::Memory,
                    id: id.clone(),
                },
                expected_revision: None,
                content: serde_json::to_string(&record).unwrap(),
            });
            changes.push(Change {
                key: RecordKey {kind: RecordKind::State, id: format!("adoption/{}", hash(id.as_bytes()))},
                expected_revision: None, content: serde_json::json!({"schema_version":1,"memory_id":id,"scope":scope(),"active":true}).to_string(),
            });
        }
        store
            .commit(&CommitRequest {
                request_id: format!("dense-seq-{seq}"),
                config_generation: 1,
                policy_revision: None,
                changes,
            })
            .await
            .unwrap();
    }
    let target = store.sequence().unwrap();
    let pending = Index::start_rebuild(&store, "dense", 1, &|| Ok(()))
        .await
        .unwrap();
    let index = Index::open_generation(
        Arc::new(IndexOwner::open(&config).await.unwrap()),
        pending,
        true,
    )
    .await
    .unwrap();
    let mut mode = SyncMode::for_backlog(target, true, &|| Ok(()));
    let (first, window) = index
        .sync_window(&store, target, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    assert!(window.is_none());
    assert_eq!(first.indexed_rows, 4097);
    assert_eq!(first.lexical_watermark, target - 1);
    assert!(index.table.list_indices().await.unwrap().is_empty());
    assert!(
        matches!(mode, SyncMode::Bulk { native_ceiling: Some(high), .. } if high == first.lexical_watermark)
    );
    let version = index.table.version().await.unwrap();
    let (last, _) = index
        .sync_window(&store, target, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(last.indexed_rows, 4113);
    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    assert_eq!(
        dataset
            .read_transaction_by_version(version + 1)
            .await
            .unwrap()
            .unwrap()
            .operation
            .name(),
        "Append"
    );
    assert!(
        index
            .table
            .list_indices()
            .await
            .unwrap()
            .iter()
            .any(|i| i.columns == ["body"])
    );
    let new = memory(&store, "original", "replacement phrase", Some(original)).await;
    let (updated, _) = index
        .sync_window(&store, new, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(updated.indexed_rows, last.indexed_rows);
    assert_eq!(
        index.keyword("replacement", &scope(), 10).await.unwrap(),
        [("original".into(), new)]
    );
    drop(dataset);
    drop(index);
    store.close().await.unwrap();
}

#[test]
fn sparse_bulk_windows_preserve_complete_ranges_and_stop_after_one_row_batch() {
    let mode = SyncMode::for_backlog(10_000, false, &|| Ok(()));
    let before = 235;
    let (end, _) = mode.window(before, u64::MAX);
    assert_eq!(end - before, 8192);
    for (step, through) in [(2048_u64, 8192_u64), (9, 2304), (8, 2048)] {
        let (_, mut ledger) = mode.window(before, end);
        for offset in 1_u64..=through {
            let entries = offset.is_multiple_of(step).then_some(Completion {
                key_hash: String::new(),
                revision: before + offset,
                outcome: "indexed",
            });
            let stop = ledger
                .record(GENERATION, before + offset, entries.into_iter().collect())
                .unwrap();
            assert_eq!(stop, step <= 9 && offset == through);
        }
        let mut next = before + 1;
        for change in ledger.finish(GENERATION, next).unwrap() {
            assert_eq!(
                change.key.id,
                format!("search/completion-range/{GENERATION}/{next:020}")
            );
            let packed: serde_json::Value = serde_json::from_str(&change.content).unwrap();
            assert_eq!(packed["first"], next);
            next += 2048.min(before + through + 1 - next);
            assert_eq!(packed["last"], next - 1);
        }
        assert_eq!(next, before + through + 1);
    }
}

#[test]
fn bulk_range_fits_an_authority_record_at_both_limits() {
    let mut ledger = CompletionLedger::new(true);
    for seq in 1..=1983 {
        assert!(!ledger.record(GENERATION, seq, vec![]).unwrap());
    }
    for offset in 0..65 {
        let count = if offset == 0 { 63 } else { 64 };
        let outcomes = (0..count)
            .map(|_| Completion {
                key_hash: hash(b"fixture"),
                revision: 1984 + offset,
                outcome: "scope_excluded",
            })
            .collect();
        assert_eq!(
            ledger.record(GENERATION, 1984 + offset, outcomes).unwrap(),
            offset == 64
        );
    }
    let changes = ledger.finish(GENERATION, 1).unwrap();
    assert_eq!(changes.len(), 1);
    assert!(changes[0].content.len() < 128 * 1024);
    let packed: serde_json::Value = serde_json::from_str(&changes[0].content).unwrap();
    assert_eq!(packed["last"], 2048);
    assert_eq!(
        packed["outcomes_by_outbox_memory_order"]
            .as_array()
            .unwrap()
            .len(),
        2048
    );
}

#[tokio::test]
async fn killed_index_updates_replay_without_duplicates_or_prefix_holes() {
    for phase in ["index-before-progress", "index-after-progress"] {
        let fixture = Fixture::new();
        let config = fixture.config();
        let store = Storage::open(&config).await.unwrap();
        let target = memory(&store, "durable", "durable searchable text", None).await;
        store.close().await.unwrap();
        crate::storage::crash_tests::kill_at(&fixture.0, phase, "retrieval::tests::crash_child");
        let store = Storage::open(&config).await.unwrap();
        let index = Index::open(&config, &store).await.unwrap();
        let published = phase == "index-after-progress";
        assert_eq!(
            status(&store).unwrap().lexical_watermark,
            if published { target } else { 0 }
        );
        assert_eq!(index.table.count_rows(None).await.unwrap(), 1);
        let version = index.table.version().await.unwrap();
        let seq = store.sequence().unwrap();
        let progress = sync(&index, &store, target).await;
        assert_eq!(progress.lexical_watermark, target);
        assert_eq!(progress.indexed_rows, 1);
        assert_eq!(
            index.keyword("durable", &scope(), 20).await.unwrap(),
            vec![("durable".into(), target)]
        );
        for seq in 1..=target {
            assert!(
                store
                    .current(&RecordKey {
                        kind: RecordKind::State,
                        id: format!("search/completion/{GENERATION}/{seq:020}"),
                    })
                    .unwrap()
                    .is_some()
            );
        }
        if published {
            assert_eq!(store.sequence().unwrap(), seq);
            assert_eq!(index.table.version().await.unwrap(), version);
        }
        drop(index);
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn missing_native_index_does_not_reuse_a_completed_watermark() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let target = memory(&store, "durable", "durable searchable text", None).await;
    let index = Index::open(&config, &store).await.unwrap();
    sync(&index, &store, target).await;
    index.owner.connection.drop_table(TABLE, &[]).await.unwrap();
    drop(index);
    assert!(matches!(Index::open(&config, &store).await, Err(e) if e.code == "INDEX_MISSING"));
    store.close().await.unwrap();
}

#[tokio::test]
#[ignore = "launched only by the crash supervisor with an isolated database"]
async fn rebuild_activation_child() {
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    let fixture = std::mem::ManuallyDrop::new(Fixture(root));
    let store = Storage::open(&fixture.config()).await.unwrap();
    let pending = pending_rebuild(&store).unwrap().unwrap();
    Index::publish_rebuild(
        &IndexOwner::open(&fixture.config()).await.unwrap(),
        &store,
        &pending,
        1,
        pending.lexical_watermark,
        &|| Ok(()),
    )
    .await
    .unwrap();
    panic!("rebuild activation checkpoint not reached");
}

#[tokio::test]
async fn interrupted_rebuild_preserves_complete_generation_on_each_side_of_publication() {
    for phase in ["rebuild-before-activation", "rebuild-after-activation"] {
        let fixture = Fixture::new();
        let config = fixture.config();
        let store = Storage::open(&config).await.unwrap();
        let orig = memory(&store, "original", "marmalade original", None).await;
        let active = Index::open(&config, &store).await.unwrap();
        sync(&active, &store, orig).await;
        let added = memory(&store, "later", "watercress later", None).await;
        let pending = Index::start_rebuild(&store, "replacement", 1, &|| Ok(()))
            .await
            .unwrap();
        assert_eq!(status(&store).unwrap().generation, GENERATION);
        assert_eq!(
            Index::remaining_sync(&store, &config, added, false).unwrap(),
            added
        );
        assert_eq!(
            Index::publish_rebuild(&active.owner, &store, &pending, 1, added, &|| Ok(()))
                .await
                .unwrap_err()
                .code,
            "INDEX_NOT_READY"
        );
        let candidate = Index::open_generation(
            Arc::new(IndexOwner::open(&config).await.unwrap()),
            pending,
            true,
        )
        .await
        .unwrap();
        let ready = sync(&candidate, &store, added).await;
        assert_eq!(
            Index::remaining_sync(&store, &config, added, true).unwrap(),
            added
        );
        assert_eq!(
            Index::remaining_sync(&store, &config, added, false).unwrap(),
            0
        );
        assert_eq!(
            active.keyword("marmalade", &scope(), 10).await.unwrap(),
            [("original".into(), orig)]
        );
        assert!(
            active
                .keyword("watercress", &scope(), 10)
                .await
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            candidate.keyword("watercress", &scope(), 10).await.unwrap(),
            [("later".into(), added)]
        );
        drop((active, candidate));
        store.close().await.unwrap();
        crate::storage::crash_tests::kill_at(
            &fixture.0,
            phase,
            "retrieval::tests::rebuild_activation_child",
        );
        let store = Storage::open(&config).await.unwrap();
        let published = phase == "rebuild-after-activation";
        let active = Index::open(&config, &store).await.unwrap();
        assert_eq!(active.generation == ready.generation, published);
        assert_eq!(
            active.keyword("marmalade", &scope(), 10).await.unwrap(),
            [("original".into(), orig)]
        );
        assert_eq!(
            active
                .keyword("watercress", &scope(), 10)
                .await
                .unwrap()
                .len(),
            usize::from(published)
        );
        assert_eq!(
            active
                .owner
                .connection
                .table_names()
                .execute()
                .await
                .unwrap()
                .len(),
            2
        );
        drop(active);
        if !published {
            let resumed = pending_rebuild(&store).unwrap().unwrap();
            assert_eq!(resumed.lexical_watermark, added);
            Index::publish_rebuild(
                &IndexOwner::open(&config).await.unwrap(),
                &store,
                &resumed,
                1,
                added,
                &|| Ok(()),
            )
            .await
            .unwrap();
        }
        let active = Index::open(&config, &store).await.unwrap();
        let retry =
            Index::start_rebuild(&store, "fresh-key-before-retirement", 1, &|| Ok(())).await;
        assert!(matches!(retry, Err(e) if e.code == "INDEX_NOT_READY"));
        active
            .owner
            .finish_retirement(&store, 1, &|| Ok(()))
            .await
            .unwrap();
        assert!(pending_rebuild(&store).unwrap().is_none());
        assert_eq!(
            active
                .owner
                .connection
                .table_names()
                .execute()
                .await
                .unwrap(),
            [table_name(&ready.generation)]
        );
        assert_eq!(
            active.keyword("watercress", &scope(), 10).await.unwrap(),
            [("later".into(), added)]
        );
        assert_eq!(
            Domain::new(&store)
                .memory("original")
                .unwrap()
                .unwrap()
                .revision
                .commit_seq,
            orig
        );
        drop(active);
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn retirement_keeps_old_tables_until_the_published_files_are_present() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let old = Index::open(&config, &store).await.unwrap();
    let target = memory(&store, "kept", "published fixture", None).await;
    sync(&old, &store, target).await;
    let pending = Index::start_rebuild(&store, "new", 1, &|| Ok(()))
        .await
        .unwrap();
    let new = Index::open_generation(old.owner.clone(), pending, true)
        .await
        .unwrap();
    let empty_version = new.table.version().await.unwrap();
    let progress = sync(&new, &store, target).await;
    Index::publish_rebuild(&new.owner, &store, &progress, 1, target, &|| Ok(()))
        .await
        .unwrap();
    let path = config
        .config()
        .paths
        .data_dir
        .join("search")
        .join(format!("{}.lance", table_name(&progress.generation)));
    let data_file = std::fs::read_dir(path.join("data"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for entry in [&data_file, &path] {
        let saved = fixture.0.join("withheld");
        std::fs::rename(entry, &saved).unwrap();
        assert!(
            old.owner
                .finish_retirement(&store, 1, &|| Ok(()))
                .await
                .is_err()
        );
        assert!(pending_rebuild(&store).unwrap().is_some());
        assert_eq!(
            old.keyword("published", &scope(), 10).await.unwrap(),
            [("kept".into(), target)]
        );
        assert!(
            config
                .config()
                .paths
                .data_dir
                .join("search/memory_lexical_v1.lance")
                .is_dir()
        );
        std::fs::rename(&saved, entry).unwrap();
    }
    let durable_version = new.table.version().await.unwrap();
    new.table.checkout(empty_version).await.unwrap();
    new.table.restore().await.unwrap();
    let owner = IndexOwner::open(&config).await.unwrap();
    assert_eq!(
        owner
            .finish_retirement(&store, 1, &|| Ok(()))
            .await
            .unwrap_err()
            .code,
        "INDEX_CORRUPT"
    );
    assert!(pending_rebuild(&store).unwrap().is_some());
    assert!(
        config
            .config()
            .paths
            .data_dir
            .join("search/memory_lexical_v1.lance")
            .is_dir()
    );
    new.table.checkout(durable_version).await.unwrap();
    new.table.restore().await.unwrap();
    assert_eq!(
        new.table.count_rows(None).await.unwrap(),
        progress.indexed_rows
    );
    assert_eq!(
        owner
            .finish_retirement(&store, 1, &|| Ok(()))
            .await
            .unwrap_err()
            .code,
        "INDEX_CORRUPT"
    );
    assert!(pending_rebuild(&store).unwrap().is_some());
    drop(new);
    drop(old);
    store.close().await.unwrap();
}

#[tokio::test]
async fn idle_discard_never_drops_a_building_default_active_or_witnessed_generation() -> Result<()>
{
    let fixture = Fixture::new();
    let config = fixture.config();
    let snapshot = crate::config::ConfigManager::new(1, config.clone(), |_| Ok(()))
        .unwrap()
        .pin();
    let store = Storage::open(&config).await?;
    let owner = Arc::new(IndexOwner::open(&config).await?);
    let base = status(&store)?;
    let next = Index::start_rebuild(&store, "next", 1, &|| Ok(())).await?;
    for progress in [&base, &next] {
        drop(Index::open_generation(owner.clone(), progress.clone(), false).await?);
    }
    for (active, candidate, discarding, witnessed) in [
        (&base, &next, false, false),
        (&next, &base, true, false),
        (&next, &next, true, false),
        (&base, &next, true, true),
    ] {
        let mut candidate = candidate.clone();
        candidate.discarding = discarding;
        save_pending(&store, 1, Some(&candidate), &|| Ok(())).await?;
        let mut changes = Vec::new();
        if witnessed {
            changes.push(Change {
                key: publication_key(&candidate.generation),
                expected_revision: None,
                content: "{}".into(),
            });
        }
        publish_progress(&store, state_key(), 1, active, changes, &|| Ok(())).await?;
        Index::resume_discard(&store, &owner, &snapshot, |_, _| unreachable!(), &|| Ok(())).await?;
        let names = owner.connection.table_names().execute().await.unwrap();
        assert_eq!(names.len(), 2);
    }
    drop(owner);
    store.close().await
}

#[tokio::test]
async fn damaged_candidate_cleanup_resumes_without_touching_the_published_table() {
    for damaged in ["missing lexical", "corrupt lexical", "corrupt vector"] {
        let fixture = Fixture::new();
        let paths = Paths {
            data_dir: fixture.0.join("data"),
            socket_path: fixture.0.join("socket"),
        };
        let config = resolve("[retrieval]\nembedding='e'\n[models.e]\nkind='embedding'\nmodel='fixture'\nendpoint='http://127.0.0.1:1/v1'\ndimension=2\nlocal=true", None, "", &paths).unwrap();
        let snapshot = crate::config::ConfigManager::new(1, config.clone(), |_| Ok(()))
            .unwrap()
            .pin();
        let store = Storage::open(&config).await.unwrap();
        let at = memory(&store, "original", "marmalade published", None).await;
        let active = Index::open(&config, &store).await.unwrap();
        sync(&active, &store, at).await;
        let pending = Index::start_rebuild(&store, "first", 1, &|| Ok(()))
            .await
            .unwrap();
        let old = pending.generation.clone();
        let candidate = Index::open_candidate(
            &store,
            &active.owner,
            &snapshot,
            pending,
            "first",
            true,
            &|| Ok(()),
        )
        .await
        .unwrap();
        sync(&candidate, &store, at).await;
        drop(candidate);
        let pending = Index::start_rebuild(&store, "another-key", 1, &|| Ok(()))
            .await
            .unwrap();
        assert_eq!(pending.generation, old);
        assert_eq!(pending.lexical_watermark, at);
        let name = if damaged == "corrupt vector" {
            format!(
                "memory_vector_{}",
                pending.candidate_vector.as_ref().unwrap()
            )
        } else {
            table_name(&old)
        };
        active
            .owner
            .connection
            .drop_table(&name, &[])
            .await
            .unwrap();
        if damaged != "missing lexical" {
            let schema = Arc::new(Schema::new(vec![Field::new(
                "wrong",
                DataType::UInt64,
                false,
            )]));
            let batches =
                RecordBatchIterator::new(vec![Ok(RecordBatch::new_empty(schema.clone()))], schema);
            active
                .owner
                .connection
                .create_table(
                    &name,
                    Box::new(batches) as Box<dyn arrow_array::RecordBatchReader + Send>,
                )
                .execute()
                .await
                .unwrap();
        }
        let err = Index::open_candidate(
            &store,
            &active.owner,
            &snapshot,
            pending.clone(),
            "sync",
            false,
            &|| Ok(()),
        )
        .await
        .err()
        .unwrap();
        assert_eq!(
            err.code,
            if damaged == "missing lexical" {
                "INDEX_MISSING"
            } else {
                "INDEX_CORRUPT"
            }
        );
        // Interrupt after the first candidate table is dropped, before replacement publication.
        let drops = std::sync::atomic::AtomicUsize::new(0);
        let interrupted = || {
            if pending_rebuild(&store)?.is_some_and(|p| p.discarding)
                && drops.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 1
            {
                return Err(error("CANCELLED"));
            }
            Ok(())
        };
        let err = Index::open_candidate(
            &store,
            &active.owner,
            &snapshot,
            pending,
            "repair",
            true,
            &interrupted,
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err.code, "CANCELLED");
        assert_eq!(
            active.keyword("marmalade", &scope(), 20).await.unwrap(),
            [("original".into(), at)]
        );
        drop(active);
        store.close().await.unwrap();
        let store = Storage::open(&config).await.unwrap();
        let pending = pending_rebuild(&store).unwrap().unwrap();
        assert!(pending.discarding);
        let owner = Arc::new(IndexOwner::open(&config).await.unwrap());
        if damaged == "corrupt vector" {
            let disabled = crate::config::ConfigManager::new(2, fixture.config(), |_| Ok(()))
                .unwrap()
                .pin();
            Index::resume_discard(&store, &owner, &disabled, |_, _| unreachable!(), &|| Ok(()))
                .await
                .unwrap();
            // A marker must not authorize dropping a vector claimed by the published generation.
            let mut active = status(&store).unwrap();
            active.vector = vector::status(&store, &config, &old).unwrap();
            activate_vector(&store, &active, &snapshot, 0, &|| Ok(()))
                .await
                .unwrap();
            let denied =
                Index::resume_discard(&store, &owner, &snapshot, |_, _| unreachable!(), &|| Ok(()))
                    .await;
            assert_eq!(denied.unwrap_err().code, "INDEX_GENERATION_MISMATCH");
            active.vector = vector::status(&store, &config, &active.generation).unwrap();
            activate_vector(&store, &active, &snapshot, 0, &|| Ok(()))
                .await
                .unwrap();
            assert!(
                owner
                    .connection
                    .table_names()
                    .execute()
                    .await
                    .unwrap()
                    .contains(&table_name(&old))
            );
            let before = store.sequence().unwrap();
            Index::resume_discard(&store, &owner, &snapshot, |_, _| unreachable!(), &|| Ok(()))
                .await
                .unwrap();
            assert_eq!(
                owner.connection.table_names().execute().await.unwrap(),
                [TABLE]
            );
            assert_eq!(store.sequence().unwrap(), before);
        }
        let replacement = Index::open_candidate(
            &store,
            &owner,
            &snapshot,
            pending_rebuild(&store).unwrap().unwrap(),
            "reopen",
            false,
            &|| Ok(()),
        )
        .await
        .unwrap();
        assert_ne!(replacement.generation, old);
        let new_vector = vector::status(&store, &config, &replacement.generation)
            .unwrap()
            .unwrap();
        let names: std::collections::BTreeSet<_> = replacement
            .owner
            .connection
            .table_names()
            .execute()
            .await
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(
            names,
            [
                TABLE.to_owned(),
                table_name(&replacement.generation),
                format!("memory_vector_{}", new_vector.generation)
            ]
            .into_iter()
            .collect()
        );
        assert_eq!(status(&store).unwrap().generation, GENERATION);
        drop(replacement);
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn candidate_manifest_detects_missing_data_and_truncated_index_files() {
    use lance::index::DatasetIndexExt;
    for damage_index in [false, true] {
        let fixture = Fixture::new();
        let config = fixture.config();
        let store = Storage::open(&config).await.unwrap();
        let at = memory(&store, "first", "purple orchard", None).await;
        let pending = Index::start_rebuild(&store, "candidate", 1, &|| Ok(()))
            .await
            .unwrap();
        let table = table_name(&pending.generation);
        let index = Index::open_generation(
            Arc::new(IndexOwner::open(&config).await.unwrap()),
            pending,
            true,
        )
        .await
        .unwrap();
        sync(&index, &store, at).await;
        index.check_candidate_files(&|| Ok(())).await.unwrap();
        let root = config
            .config()
            .paths
            .data_dir
            .join("search")
            .join(format!("{table}.lance"));
        let dataset = index.table.dataset().unwrap().get().await.unwrap();
        if damage_index {
            let indices = dataset.load_indices().await.unwrap();
            let segment = &indices[0];
            let file = &segment.files.as_ref().unwrap()[0];
            assert!(file.size_bytes > 1);
            std::fs::OpenOptions::new()
                .write(true)
                .open(
                    root.join("_indices")
                        .join(segment.uuid.to_string())
                        .join(&file.path),
                )
                .unwrap()
                .set_len(1)
                .unwrap();
        } else {
            let file = &dataset.iter_fragments().next().unwrap().files[0];
            std::fs::remove_file(root.join("data").join(&file.path)).unwrap();
        }
        assert!(index.check_candidate_files(&|| Ok(())).await.is_err());
        assert_eq!(status(&store).unwrap().generation, GENERATION);
        drop(index);
        store.close().await.unwrap();
    }
}

#[tokio::test]
async fn segmented_keyword_keeps_postings_separate_across_generations() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let published = Index::open(&config, &store).await.unwrap();
    let pending = Index::start_rebuild(&store, "replacement", 1, &|| Ok(()))
        .await
        .unwrap();
    let candidate = Index::open_generation(published.owner.clone(), pending, true)
        .await
        .unwrap();
    let scope = scope();
    let key = hash(&serde_json::to_vec(&scope).unwrap());
    for (index, hit) in [(&published, 7), (&candidate, 513)] {
        for range in [0..512, 512..1024] {
            let text = range
                .clone()
                .map(|row| if row == hit { "juniper" } else { "alder" }.into());
            append_lexical_texts(index, range, &scope, text).await;
        }
        lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
            .await
            .unwrap();
    }
    for (index, hit) in [(&published, 7), (&candidate, 513), (&published, 7)] {
        assert_eq!(
            keyword::segmented(index, "juniper", &key, 2).await.unwrap(),
            Some(vec![(format!("member-{hit}"), hit)])
        );
    }
    drop((candidate, published));
    store.close().await.unwrap();
}

#[tokio::test]
async fn published_and_candidate_share_one_native_session_across_budget_changes() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let mut cache = IndexCache::default();
    let published = Arc::new(
        Index::open_generation(
            cache.owner(&config).await.unwrap(),
            status(&store).unwrap(),
            false,
        )
        .await
        .unwrap(),
    );
    cache.published = Some(published.clone());
    let pending = Index::start_rebuild(&store, "candidate", 1, &|| Ok(()))
        .await
        .unwrap();
    let candidate = Index::open_generation(cache.owner(&config).await.unwrap(), pending, true)
        .await
        .unwrap();
    assert!(Arc::ptr_eq(&published.owner, &candidate.owner));
    let session =
        |table: Table| async move { table.dataset().unwrap().get().await.unwrap().session() };
    assert!(Arc::ptr_eq(
        &session(published.table.clone()).await,
        &session(candidate.table.clone()).await
    ));
    let search = published.owner.search_cache.capacity_bytes().unwrap();
    let files = session(published.table.clone())
        .await
        .file_metadata_cache()
        .capacity_bytes()
        .unwrap();
    let metadata = published.budget_mib as usize * 1024 * 1024 / 64;
    assert_eq!(search + files, metadata);
    assert_eq!(search, (metadata / 3).min(3 << 20));
    let new_budget = if published.budget_mib == 512 {
        1024
    } else {
        512
    };
    let changed = resolve(
        &format!("[runtime]\nmemory_budget_mib={new_budget}"),
        None,
        "",
        &config.config().paths,
    )
    .unwrap();
    assert_eq!(
        cache.owner(&changed).await.err().unwrap().code,
        "RESOURCE_BUSY"
    );
    drop(published);
    assert_eq!(
        cache.owner(&changed).await.err().unwrap().code,
        "RESOURCE_BUSY"
    );
    assert_eq!(cache.open_budget_mib(), Some(candidate.budget_mib));
    drop(candidate);
    let owner = cache.owner(&changed).await.unwrap();
    assert_eq!(owner.budget_mib, new_budget);
    store.close().await.unwrap();
}

#[tokio::test]
async fn maintenance_keeps_unindexed_reads_and_authority_progress() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let mut last = None;
    for i in 0..128 {
        let id = format!("maintenance-{i}");
        let seq = memory(&store, &id, &format!("windowtoken{i}"), None).await;
        last = Some((id, seq));
    }
    let target = store.sequence().unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let progress = sync(&index, &store, target).await;
    let authority_seq = store.sequence().unwrap();
    let expected = vec![last.unwrap()];
    assert_eq!(
        index.keyword("windowtoken127", &scope(), 20).await.unwrap(),
        expected
    );
    let fragments = index
        .table
        .as_native()
        .unwrap()
        .count_fragments()
        .await
        .unwrap();
    assert!(fragments > 2);
    let version = index.table.version().await.unwrap();
    let previous = index
        .owner
        .connection
        .open_table(table_name(&index.generation))
        .execute()
        .await
        .unwrap();
    previous.checkout(version).await.unwrap();
    let denied = index
        .maintain_tables(None, false, &|| Err(error("READ_DENIED")))
        .await;
    assert!(matches!(denied, Err(e) if e.code == "READ_DENIED"));
    assert_eq!(index.table.version().await.unwrap(), version);
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    assert!(
        index
            .table
            .as_native()
            .unwrap()
            .count_fragments()
            .await
            .unwrap()
            < fragments
    );
    assert_eq!(store.sequence().unwrap(), authority_seq);
    let old_batches: Vec<_> = previous
        .query()
        .select(Select::Columns(vec!["id".into()]))
        .execute()
        .await
        .unwrap()
        .try_collect()
        .await
        .unwrap();
    let old_ids: std::collections::BTreeSet<_> = old_batches
        .iter()
        .flat_map(|batch| {
            let ids = batch
                .column_by_name("id")
                .unwrap()
                .as_any()
                .downcast_ref::<StringArray>()
                .unwrap();
            (0..batch.num_rows())
                .map(|i| ids.value(i).to_owned())
                .collect::<Vec<_>>()
        })
        .collect();
    assert_eq!(
        old_ids,
        (0..128).map(|i| format!("maintenance-{i}")).collect()
    );
    drop(previous);
    let maintained_version = index.table.version().await.unwrap();
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(index.table.version().await.unwrap(), maintained_version);
    assert_eq!(
        serde_json::to_value(status(&store).unwrap()).unwrap(),
        serde_json::to_value(progress).unwrap()
    );
    assert_eq!(
        index.keyword("windowtoken127", &scope(), 20).await.unwrap(),
        expected
    );
    drop(index);
    store.close().await.unwrap();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    assert_eq!(status(&store).unwrap().lexical_watermark, target);
    assert_eq!(
        index.keyword("windowtoken127", &scope(), 20).await.unwrap(),
        expected
    );
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn final_prune_rechecks_untracked_files_without_a_version_change() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    append_lexical_fragment(&index, 1, &scope()).await;
    let mut pruned = [None, None];
    let version = index.table.version().await.unwrap();
    let mut sweep = async || {
        index
            .prune_versions(None, &mut pruned, true, &|| Ok(()))
            .await
            .unwrap()
    };
    sweep().await;
    let orphan = fixture
        .0
        .join("data/search")
        .join(format!("{}.lance/data/orphan.lance", index.table.name()));
    std::fs::write(&orphan, []).unwrap();
    sweep().await;
    assert!(orphan.is_file());
    std::fs::File::options()
        .write(true)
        .open(&orphan)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(8 * 86400))
        .unwrap();
    sweep().await;
    assert!(!orphan.try_exists().unwrap());
    assert_eq!(pruned[0], Some((index.table.name().to_owned(), version)));
    assert_eq!(index.table.count_rows(None).await.unwrap(), 1);
    drop(index);
    store.close().await.unwrap();
}

#[test]
fn incomplete_prune_preserves_the_last_successful_version() {
    use lance::dataset::cleanup::RemovalStats;

    let mut previous = Some((TABLE.to_owned(), 3));
    let partial = RemovalStats {
        old_versions: 1,
        failed_deletes: 1,
        ..Default::default()
    };
    for stats in [None, Some(partial)] {
        let error = Index::record_prune(&mut previous, TABLE, 4, stats).unwrap_err();
        assert_eq!(error.code, "INDEX_PRUNE_INCOMPLETE");
        assert_eq!(previous, Some((TABLE.to_owned(), 3)));
    }
    Index::record_prune(&mut previous, TABLE, 4, Some(RemovalStats::default())).unwrap();
    assert_eq!(previous, Some((TABLE.to_owned(), 4)));
}

#[tokio::test]
async fn maintenance_keeps_the_writer_generation_when_a_reader_replaces_the_cache() {
    use arrow_array::{FixedSizeListArray, types::Float32Type};
    use lancedb::{DistanceType, index::vector::IvfFlatIndexBuilder};

    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let configs = ["reader", "writer"].map(|model| {
        resolve(
            &format!("[retrieval]\nembedding='embed'\n[models.embed]\nkind='embedding'\nendpoint='http://127.0.0.1:1/v1'\nmodel='{model}'\ndimension=2\nlocal=true\ntimeout='2s'"),
            None,
            "",
            &Paths { data_dir: fixture.0.join("data"), socket_path: fixture.0.join("run/socket") },
        ).unwrap()
    });
    for config in &configs {
        let vector = index.vector_index(&store, config).await.unwrap();
        let schema = vector.table.schema().await.unwrap();
        for wave in 0..4 {
            let ids = (wave * 16..(wave + 1) * 16)
                .map(|i| format!("vector-{i}"))
                .collect::<Vec<_>>();
            let batch = RecordBatch::try_new(
                schema.clone(),
                vec![
                    Arc::new(StringArray::from(
                        ids.iter().map(|id| hash(id.as_bytes())).collect::<Vec<_>>(),
                    )),
                    Arc::new(StringArray::from(ids)),
                    Arc::new(UInt64Array::from(vec![1u64; 16])),
                    Arc::new(StringArray::from(vec![
                        hash(
                            &serde_json::to_vec(&scope()).unwrap()
                        );
                        16
                    ])),
                    Arc::new(
                        FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                            (wave * 16..(wave + 1) * 16)
                                .map(|i| Some(vec![Some(1.0), Some(i as f32 / 64.0)])),
                            2,
                        ),
                    ),
                ],
            )
            .unwrap();
            vector
                .table
                .add(
                    Box::new(RecordBatchIterator::new(vec![Ok(batch)], schema.clone()))
                        as Box<dyn arrow_array::RecordBatchReader + Send>,
                )
                .execute()
                .await
                .unwrap();
            if wave == 0 {
                vector
                    .table
                    .create_index(
                        &["vector"],
                        NativeIndex::IvfFlat(
                            IvfFlatIndexBuilder::default()
                                .distance_type(DistanceType::Cosine)
                                // Later waves concentrate above the original training range.
                                .target_partition_size(8)
                                .sample_rate(8),
                        ),
                    )
                    .execute()
                    .await
                    .unwrap();
            }
        }
    }
    let mut pruned = [None, None];
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let denied = index
        .prune_versions(None, &mut pruned, false, &|| {
            if checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0 {
                Ok(())
            } else {
                Err(error("LEASE_LOST"))
            }
        })
        .await;
    assert!(matches!(denied, Err(e) if e.code == "LEASE_LOST"));
    assert_eq!(pruned, [None, None]);

    let writer = index.vector_index(&store, &configs[1]).await.unwrap();
    let reader = index.vector_index(&store, &configs[0]).await.unwrap();
    assert_ne!(writer.generation, reader.generation);
    assert!(Arc::ptr_eq(
        index.vector.lock().await.current.as_ref().unwrap(),
        &reader
    ));
    let reader_version = reader.table.version().await.unwrap();
    assert_eq!(writer.table.version().await.unwrap(), reader_version);
    index
        .prune_versions(None, &mut pruned, true, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(pruned[1], None);
    // The cached reader must retain its history until its own sweep at the same version.
    for vector in [&writer, &reader] {
        assert!(vector.table.list_versions().await.unwrap().len() > 1);
        index
            .prune_versions(Some(vector), &mut pruned, false, &|| Ok(()))
            .await
            .unwrap();
        assert_eq!(vector.table.list_versions().await.unwrap().len(), 1);
        assert!(Arc::ptr_eq(
            index.vector.lock().await.current.as_ref().unwrap(),
            &reader
        ));
    }
    let returning = index.vector_index(&store, &configs[1]).await.unwrap();
    assert_eq!(returning.table.version().await.unwrap(), reader_version);
    let native_index = writer.table.list_indices().await.unwrap()[0].name.clone();
    let before = writer
        .table
        .index_stats(&native_index)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(before.num_unindexed_rows, 48);
    index
        .maintain_tables(Some(writer.as_ref()), false, &|| Ok(()))
        .await
        .unwrap();
    let live_version = writer.table.version().await.unwrap();
    assert!(live_version > reader_version);
    // Readers can delay a sweep, so the new version must already be visible.
    assert_eq!(returning.table.version().await.unwrap(), live_version);
    assert!(Arc::ptr_eq(&writer, &returning));
    drop(returning);
    assert!(writer.table.list_versions().await.unwrap().len() > 1);
    index
        .prune_versions(Some(&writer), &mut pruned, true, &|| Ok(()))
        .await
        .unwrap();
    let current = index.vector_index(&store, &configs[1]).await.unwrap();
    assert!(Arc::ptr_eq(&writer, &current));
    assert_eq!(current.table.version().await.unwrap(), live_version);
    assert_eq!(current.table.list_versions().await.unwrap().len(), 1);
    let after = writer
        .table
        .index_stats(&native_index)
        .await
        .unwrap()
        .unwrap();
    let reader_after = reader.table.version().await.unwrap();
    let reader_rows = reader
        .search(&[1.0, 0.0], &scope(), 64, || Ok(()))
        .await
        .unwrap()
        .len();
    let writer_rows = current
        .search(&[1.0, 0.0], &scope(), 64, || Ok(()))
        .await
        .unwrap()
        .len();
    let sequence = store.sequence().unwrap();
    drop(current);
    drop(writer);
    let displaced = Arc::downgrade(&reader);
    drop(reader);
    assert!(displaced.upgrade().is_none());
    drop(index);
    store.close().await.unwrap();
    assert_eq!(
        after.num_unindexed_rows, 0,
        "writer generation missed maintenance"
    );
    assert_eq!(after.num_indexed_rows, 64);
    assert_eq!(before.num_indices, Some(1));
    assert_eq!(
        after.num_indices,
        Some(2),
        "crossing the IVF split threshold must preserve the base segment"
    );
    assert_eq!(
        reader_after, reader_version,
        "reader generation was maintained instead"
    );
    assert_eq!((reader_rows, writer_rows, sequence), (64, 64, 0));
}

#[tokio::test]
async fn candidate_read_stops_before_decoding_a_revoked_batch_or_polling_again() {
    use std::sync::atomic::{AtomicBool, Ordering};
    // Revoke on a malformed batch, after decoding a valid batch, or during a yield.
    for (allow_decode, pending) in [(false, false), (true, false), (false, true)] {
        let polled = Arc::new(AtomicBool::new(false));
        let seen = polled.clone();
        let schema = Arc::new(if allow_decode {
            Schema::new(vec![
                Field::new("id", DataType::Utf8, false),
                Field::new("revision", DataType::UInt64, false),
            ])
        } else {
            Schema::empty()
        });
        let can_decode = std::cell::Cell::new(allow_decode);
        let batch = RecordBatch::new_empty(schema.clone());
        let stream = futures::stream::poll_fn(move |cx| {
            assert!(!seen.swap(true, Ordering::Relaxed), "read after revocation");
            if pending {
                cx.waker().wake_by_ref();
                return std::task::Poll::Pending;
            }
            std::task::Poll::Ready(Some(Ok(batch.clone())))
        });
        let reader = lancedb::arrow::SimpleRecordBatchStream::new(stream, schema);
        let blocked = candidates(
            Box::pin(reader),
            8,
            || {
                if polled.load(Ordering::Relaxed) && !can_decode.take() {
                    Err(error("READ_DENIED"))
                } else {
                    Ok(())
                }
            },
            None,
        )
        .await
        .unwrap_err();
        assert_eq!(blocked.code, "READ_DENIED");
    }
}

fn scoped_vector_config(fixture: &Fixture) -> ResolvedConfig {
    let paths = Paths {
        data_dir: fixture.0.join("data"),
        socket_path: fixture.0.join("socket"),
    };
    resolve(
        "[retrieval]\nembedding='e'\nembedding_scopes=[{user='fixture',project='beta'}]\n\
         [models.e]\nkind='embedding'\nmodel='fixture'\nendpoint='http://127.0.0.1:1/v1'\ndimension=2\nlocal=true",
        None, "", &paths,
    ).unwrap()
}

#[tokio::test]
async fn idle_prune_resumes_after_the_lexical_table_without_repeating_it() -> Result<()> {
    use crate::config::deadline::{Deadline, Layer};
    use std::sync::atomic::{AtomicUsize, Ordering};

    let fixture = Fixture::new();
    let config = scoped_vector_config(&fixture);
    let snapshot = crate::config::ConfigManager::new(1, config.clone(), |_| Ok(()))
        .unwrap()
        .pin();
    let store = Storage::open(&config).await?;
    let index = Index::open(&config, &store).await?;
    let target = memory(&store, "excluded", "outside beta", None).await;
    let vector = index.vector_index(&store, &config).await?;
    let clock = Deadline::start(Layer::Workflow, std::time::Duration::from_secs(30), None).unwrap();
    vector
        .sync_batch(
            &store,
            target,
            None,
            &snapshot,
            &crate::provider::Client::new().unwrap(),
            &mut SyncMode::Incremental(&|| Ok(())),
            &clock,
            std::future::pending,
            &|| Ok(()),
        )
        .await?;
    drop(vector);
    activate_vector(
        &store,
        &Index::status(&store, &config)?,
        &snapshot,
        0,
        &|| Ok(()),
    )
    .await?;
    index.set_deferred_prune(Some(1)).await;

    // Open vector, read lexical version, prune lexical. Pause before vector.
    let checks = AtomicUsize::new(0);
    let pause = || {
        if checks.fetch_add(1, Ordering::Relaxed) == 3 {
            return Err(error("RESOURCE_BUSY"));
        }
        Ok(())
    };
    assert_eq!(
        index
            .prune_deferred(&store, &snapshot, &pause)
            .await
            .unwrap_err()
            .code,
        "RESOURCE_BUSY"
    );
    {
        let guard = index.deferred_prune.lock().await;
        let done = &guard.as_ref().unwrap().versions;
        assert!(done[0].is_some() && done[1].is_none());
    }
    // The retry still checks the lexical version, but skips its deletion boundary.
    checks.store(0, Ordering::Relaxed);
    index
        .prune_deferred(&store, &snapshot, &|| {
            checks.fetch_add(1, Ordering::Relaxed);
            Ok(())
        })
        .await?;
    assert_eq!(checks.load(Ordering::Relaxed), 4);
    assert!(index.deferred_prune.lock().await.is_none());
    store.close().await
}

#[tokio::test]
async fn index_status_reads_both_watermarks_in_one_snapshot() -> Result<()> {
    use crate::storage::crash_tests::TRANSACTION_BEGINS;

    let fixture = Fixture::new();
    let plain = fixture.config();
    let embedded = scoped_vector_config(&fixture);
    let store = Storage::open(&plain).await?;
    let read = |config: &ResolvedConfig| {
        TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            let result = Index::status(&store, config);
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 1);
            result
        })
    };
    TRANSACTION_BEGINS.sync_scope(Default::default(), || {
        assert!(
            vector::status(&store, &plain, GENERATION)
                .unwrap()
                .is_none()
        );
        assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 0);
    });
    let mut lexical = read(&plain)?;
    let mut vector = read(&embedded)?.vector.unwrap();
    let key = RecordKey {
        kind: RecordKind::State,
        id: format!("search/vector/{}", vector.generation),
    };
    vector.watermark = u64::MAX;
    publish_progress(&store, key, 1, &vector, vec![], &|| Ok(())).await?;
    assert!(matches!(read(&embedded), Err(e) if e.code == "INDEX_CORRUPT"));
    assert!(read(&plain)?.vector.is_none());
    lexical.lexical_watermark = u64::MAX;
    publish_progress(&store, state_key(), 1, &lexical, vec![], &|| Ok(())).await?;
    assert!(matches!(read(&plain), Err(e) if e.code == "INDEX_CORRUPT"));
    store.close().await
}

#[tokio::test]
async fn vector_reuses_only_the_paired_empty_outbox_and_rereads_after_cancellation() -> Result<()> {
    use crate::config::deadline::{Deadline, Layer};
    use crate::storage::crash_tests::TRANSACTION_BEGINS;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let fixture = Fixture::new();
    let config = scoped_vector_config(&fixture);
    let snapshot = crate::config::ConfigManager::new(1, config.clone(), |_| Ok(()))
        .unwrap()
        .pin();
    let store = Storage::open(&config).await?;
    let other_fixture = Fixture::new();
    let other = Storage::open(&other_fixture.config()).await?;
    let metadata = async |range: std::ops::RangeInclusive<u64>| {
        for seq in range {
            let name = format!("metadata-{seq}");
            Domain::new(&store)
                .set_read_grant(&name, &name, None, None, 1)
                .await
                .unwrap();
        }
    };
    metadata(1..=128).await;
    let old = memory(&store, "edited", "first", None).await;
    let current = memory(&store, "edited", "second", Some(old)).await;
    metadata(133..=190).await;
    let excluded = memory(&store, "excluded", "outside beta", None).await;
    assert_eq!((old, current, excluded), (130, 132, 192));
    let owner = Index::open(&config, &store).await?;
    let vector = owner.vector_index(&store, &config).await?;
    let client = crate::provider::Client::new().unwrap();
    let clock = Deadline::start(Layer::Workflow, std::time::Duration::from_secs(30), None).unwrap();
    for (target, reuse, cancel) in [
        (64, true, true),
        (64, false, false),
        (128, true, false),
        (192, true, false),
    ] {
        let mut lexical = SyncMode::for_backlog(2048, false, &|| Ok(()));
        let (_, window) = owner
            .sync_window(&store, target, 1, &mut lexical, &|| Ok(()))
            .await?;
        assert_eq!(window.is_some(), reuse);
        let before = target - 64;
        if let Some(window) = &window {
            assert!(window.matches(&store, target, before, target));
            assert!(!window.matches(&other, target, before, target));
            assert!(!window.matches(&store, target + 1, before, target));
            assert!(!window.matches(&store, target, before + 1, target));
            assert!(!window.matches(&store, target, before, target - 1));
        }
        if target == excluded {
            // The lexical pass saw the second revision as current. The vector
            // pass must read it again and record the new outcome.
            memory(&store, "edited", "third", Some(current)).await;
        }
        let checks = AtomicUsize::new(0);
        let check = || {
            // Between checks at offsets 32 and 64 the ordinary reader opens
            // one snapshot at offset 33. The paired window opens none.
            let begins = TRANSACTION_BEGINS.with(|n| n.replace(0));
            if checks.fetch_add(1, Ordering::Relaxed) == 1 {
                assert_eq!(begins, usize::from(!reuse));
                if cancel {
                    return Err(error("CANCELLED"));
                }
            }
            Ok(())
        };
        let mut mode = SyncMode::for_backlog(2048, false, &check);
        let result = TRANSACTION_BEGINS
            .scope(
                Default::default(),
                vector.sync_batch(
                    &store,
                    target,
                    window,
                    &snapshot,
                    &client,
                    &mut mode,
                    &clock,
                    std::future::pending,
                    &|| Ok(()),
                ),
            )
            .await;
        let key = RecordKey {
            kind: RecordKind::State,
            id: format!(
                "search/completion-range/{}/{:020}",
                vector.generation,
                before + 1
            ),
        };
        if cancel {
            assert!(matches!(result, Err(e) if e.code == "CANCELLED"));
            assert_eq!(checks.load(Ordering::Relaxed), 2);
            assert!(store.current(&key)?.is_none());
            let status = vector::status(&store, &config, GENERATION)?.unwrap();
            assert_eq!(status.watermark, before);
            continue;
        }
        assert_eq!(result?.watermark, target);
        // Two periodic checks plus the flush and publication guards.
        assert!(checks.load(Ordering::Relaxed) >= 4);
        let row: serde_json::Value = serde_json::from_str(&store.current(&key)?.unwrap().content)?;
        assert_eq!(row["first"], before + 1);
        assert_eq!(row["last"], target);
        let mut expected = vec![Vec::new(); 64];
        if target == excluded {
            expected[1].push("superseded");
            expected[3].push("superseded");
            expected[63].push("scope_excluded");
        }
        assert_eq!(
            row["outcomes_by_outbox_memory_order"],
            serde_json::json!(expected)
        );
    }
    drop(vector);
    drop(owner);
    other.close().await?;
    store.close().await
}

#[tokio::test]
async fn excluded_vector_revisions_preserve_only_unchanged_rankings() {
    for bulk in [false, true] {
        check_excluded_vector_revisions(bulk).await;
    }
}

async fn check_excluded_vector_revisions(bulk: bool) {
    use crate::config::deadline::{Deadline, Layer};
    use arrow_array::{FixedSizeListArray, types::Float32Type};
    use std::sync::atomic::Ordering;

    let fixture = Fixture::new();
    let config = scoped_vector_config(&fixture);
    let snapshot = crate::config::ConfigManager::new(1, config.clone(), |_| Ok(()))
        .unwrap()
        .pin();
    let store = Storage::open(&config).await.unwrap();
    let owner = Index::open(&config, &store).await.unwrap();
    let index = owner.vector_index(&store, &config).await.unwrap();
    let table = &index.table;
    let beta = Scope {
        project: Some("beta".into()),
        ..scope()
    };
    let scope_key = hash(&serde_json::to_vec(&beta).unwrap());
    let schema = table.schema().await.unwrap();
    let rows = |ids: &[&str], revision: u64| {
        let data = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(StringArray::from_iter_values(
                    ids.iter().map(|id| hash(id.as_bytes())),
                )),
                Arc::new(StringArray::from(ids.to_vec())),
                Arc::new(UInt64Array::from(vec![revision; ids.len()])),
                Arc::new(StringArray::from(vec![scope_key.as_str(); ids.len()])),
                Arc::new(
                    FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                        (0..ids.len()).map(|i| Some(vec![Some(1.0), Some(i as f32)])),
                        2,
                    ),
                ),
            ],
        )
        .unwrap();
        Box::new(RecordBatchIterator::new(vec![Ok(data)], schema.clone()))
            as Box<dyn arrow_array::RecordBatchReader + Send>
    };
    let client = crate::provider::Client::new().unwrap();
    let clock = Deadline::start(Layer::Workflow, std::time::Duration::from_secs(30), None).unwrap();
    let advance = async |target| {
        let mut mode = if bulk {
            SyncMode::Bulk {
                native_ceiling: None,
                check: &|| Ok(()),
            }
        } else {
            SyncMode::Incremental(&|| Ok(()))
        };
        let status = index
            .sync_batch(
                &store,
                target,
                None,
                &snapshot,
                &client,
                &mut mode,
                &clock,
                std::future::pending,
                &|| Ok(()),
            )
            .await
            .unwrap();
        assert_eq!(status.watermark, target);
        assert!(status.last_call.is_none());
        owner
            .maintain_tables(Some(&index), bulk, &|| Ok(()))
            .await
            .unwrap();
        owner
            .prune_versions(Some(&index), &mut [None, None], true, &|| Ok(()))
            .await
            .unwrap();
        status.indexed_rows
    };
    table
        .add(rows(&["keep", "stale"], 1))
        .execute()
        .await
        .unwrap();
    let previous = memory(&store, "excluded", "old", None).await;
    assert_eq!(advance(previous).await, 2);
    let search = async || {
        index
            .search(&[1.0, 0.0], &beta, 8, || Ok(()))
            .await
            .unwrap()
    };
    let current = async || table.dataset().unwrap().get().await.unwrap();
    let scans = || index.ordinary_scans.load(Ordering::Relaxed);
    let before = current().await;
    let hits = search().await;
    assert_eq!(hits.len(), 2);
    assert_eq!(scans(), 1);

    // A correction and a first revision outside beta still need durable completions.
    let updated = memory(&store, "excluded", "corrected", Some(previous)).await;
    let first = memory(&store, "fresh", "new", None).await;
    assert_eq!(advance(first).await, 2);
    if bulk {
        let start = previous + 1;
        let key = RecordKey {
            kind: RecordKind::State,
            id: format!("search/completion-range/{}/{start:020}", index.generation),
        };
        let record = store.current(&key).unwrap().unwrap();
        let value: serde_json::Value = serde_json::from_str(&record.content).unwrap();
        assert_eq!(value["first"], start);
        assert_eq!(value["last"], first);
        for seq in [updated, first] {
            assert_eq!(
                value["outcomes_by_outbox_memory_order"][(seq - start) as usize],
                serde_json::json!(["scope_excluded"])
            );
        }
    } else {
        for seq in [updated, first] {
            let key = completion_change(&index.generation, seq, vec![])
                .unwrap()
                .key;
            let record = store.current(&key).unwrap().unwrap();
            let value: serde_json::Value = serde_json::from_str(&record.content).unwrap();
            assert_eq!(value["records"][0]["outcome"], "scope_excluded");
        }
    }
    assert!(Arc::ptr_eq(&before, &current().await));
    assert_eq!(search().await, hits);
    assert_eq!(scans(), 1);
    assert_eq!(index.projections.load(Ordering::Relaxed), 0);

    // A stale native write can be in either the indexed prefix or an unindexed tail.
    memory(&store, "stale", "out of scope", None).await;
    let tail = memory(&store, "tail", "also excluded", None).await;
    // Model an interrupted native write ahead of the published watermark.
    table.add(rows(&["tail"], tail)).execute().await.unwrap();
    let stats = table.index_stats("key_idx").await.unwrap().unwrap();
    assert_eq!(stats.num_unindexed_rows, 1);
    let pending = current().await;
    assert_eq!(search().await.len(), 3);
    let before_delete = scans();
    assert_eq!(advance(tail).await, 1);
    assert!(!Arc::ptr_eq(&pending, &current().await));
    assert_eq!(search().await, [("keep".into(), 1)]);
    assert_eq!(scans(), before_delete + 1);

    // A synthetic native ID larger than the entire page allowance forces a physical read.
    let oversized = "x".repeat(1 << 16);
    table.add(rows(&[&oversized], 1)).execute().await.unwrap();
    let expected = search().await;
    assert!(expected.iter().any(|(id, _)| id == &oversized));
    let projections = || index.projections.load(Ordering::Relaxed);
    let stopped = index
        .search(&[1.0, 0.0], &beta, 8, || {
            if projections() > 0 {
                Err(error("CANCELLED"))
            } else {
                Ok(())
            }
        })
        .await
        .unwrap_err();
    assert_eq!(stopped.code, "CANCELLED");
    assert_eq!(projections(), 1);
    assert_eq!(search().await, expected);
    assert_eq!(projections(), 2);
    store.close().await.unwrap();
}

#[tokio::test]
async fn constrained_wide_ann_routes_only_fully_indexed_sparse_scopes() {
    use arrow_array::{FixedSizeListArray, types::Float32Type};
    use lancedb::{
        DistanceType,
        index::vector::IvfFlatIndexBuilder,
        table::{OptimizeAction, OptimizeOptions},
    };

    const DIM: usize = 1024;
    const WAVE: usize = 64;
    const ROWS: usize = 8 * WAVE;
    let mut other = scope();
    other.project = Some("beta".into());
    let first = hash(&serde_json::to_vec(&scope()).unwrap());
    let second = hash(&serde_json::to_vec(&other).unwrap());
    let mut query = vec![0.; DIM];
    query[0] = 1.;

    for (budget, all_one_scope) in [(512, true), (512, false), (2048, false)] {
        let f = Fixture::new();
        let cfg = resolve(
            &format!("[runtime]\nmemory_budget_mib={budget}\n[retrieval]\nembedding='model'\n[models.model]\nkind='embedding'\nendpoint='http://127.0.0.1:1/v1'\nmodel='m'\ndimension={DIM}\nlocal=true"),
            None, "", &Paths {data_dir:f.0.join("data"),socket_path:f.0.join("socket")}).unwrap();
        let storage = Storage::open(&cfg).await.unwrap();
        let owner = Index::open(&cfg, &storage).await.unwrap();
        let index = owner.vector_index(&storage, &cfg).await.unwrap();
        let table = &index.table;
        let schema = table.schema().await.unwrap();
        let in_first = |i: usize| all_one_scope || i.is_multiple_of(8);
        let batch = |range: std::ops::Range<usize>| {
            let ids = StringArray::from_iter_values(range.clone().map(|i| format!("r{i:04}")));
            let vectors = range.clone().map(|i| {
                let mut values = vec![Some(0.0); DIM];
                values[0] = Some(1.0);
                values[1] = Some(2.0 - i as f32 / ROWS as f32);
                Some(values)
            });
            RecordBatch::try_new(
                schema.clone(),
                vec![
                    Arc::new(ids.clone()),
                    Arc::new(ids),
                    Arc::new(UInt64Array::from_iter_values(
                        range.clone().map(|i| i as u64 + 1),
                    )),
                    Arc::new(StringArray::from_iter_values(
                        range.map(|i| if in_first(i) { &first } else { &second }),
                    )),
                    Arc::new(
                        FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                            vectors, DIM as i32,
                        ),
                    ),
                ],
            )
            .unwrap()
        };
        for wave in 0..8 {
            table
                .add(batch(wave * WAVE..(wave + 1) * WAVE))
                .execute()
                .await
                .unwrap();
            if wave == 0 {
                table
                    .create_index(&["scope"], NativeIndex::BTree(BTreeIndexBuilder::default()))
                    .execute()
                    .await
                    .unwrap();
                table
                    .create_index(
                        &["vector"],
                        NativeIndex::IvfFlat(
                            IvfFlatIndexBuilder::default()
                                .distance_type(DistanceType::Cosine)
                                .num_partitions(1),
                        ),
                    )
                    .execute()
                    .await
                    .unwrap();
            } else {
                table
                    .optimize(OptimizeAction::Index(OptimizeOptions::append()))
                    .await
                    .unwrap();
            }
        }
        let pinned = table.query_snapshot().await.unwrap();
        let old = pinned.dataset().unwrap().get().await.unwrap();
        let version = old.version().version;
        let oracle = |n: usize, first_scope: bool| {
            (0..n)
                .rev()
                .filter(|&i| in_first(i) == first_scope)
                .take(8)
                .map(|i| (format!("r{i:04}"), i as u64 + 1))
                .collect::<Vec<_>>()
        };
        for (is_first, requested, key) in [(true, scope(), &first), (false, other.clone(), &second)]
        {
            let filter = format!("scope = '{key}'");
            let grouped =
                vector::segments::search(&old, &query, &filter, 8, &mut Vec::new(), &|| Ok(()))
                    .await
                    .unwrap();
            let sparse = (0..ROWS).filter(|&i| in_first(i) == is_first).count() <= ROWS / 4;
            assert_eq!(
                grouped.is_none(),
                sparse,
                "unexpected route for sparse={sparse}, all_one={all_one_scope}"
            );
            assert_eq!(
                index
                    .search(&query, &requested, 8, || Ok(()))
                    .await
                    .unwrap(),
                oracle(ROWS, is_first)
            );
        }
        if all_one_scope {
            continue;
        }
        let projections = || index.projections.load(std::sync::atomic::Ordering::Relaxed);
        assert_eq!(projections(), 0);
        let calls = std::cell::Cell::new(0);
        let stopped = index
            .search(&query, &scope(), 8, || {
                calls.set(calls.get() + 1);
                if calls.get() == 5 {
                    Err(error("CANCELLED"))
                } else {
                    Ok(())
                }
            })
            .await
            .unwrap_err();
        assert_eq!(stopped.code, "CANCELLED");
        assert_eq!(projections(), 0);
        table.add(batch(ROWS..ROWS + 1)).execute().await.unwrap();
        let scans = || {
            index
                .ordinary_scans
                .load(std::sync::atomic::Ordering::Relaxed)
        };
        let before_append_read = scans();
        let filter = format!("scope = '{first}'");
        let current = table.dataset().unwrap().get().await.unwrap();
        assert_eq!(
            vector::segments::search(&current, &query, &filter, 8, &mut Vec::new(), &|| Ok(()))
                .await
                .unwrap()
                .unwrap(),
            oracle(ROWS + 1, true)
        );
        assert_eq!(
            index.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
            oracle(ROWS + 1, true)
        );
        // Both the ordinary scan and the grouped scan cache the final snapshot ranking.
        current.session().file_metadata_cache().clear().await;
        #[cfg(target_os = "linux")]
        let reads = {
            let data =
                f.0.join("data/search")
                    .join(format!("{}.lance/data", table.name()));
            reader_counts(
                current
                    .iter_fragments()
                    .map(|fragment| data.join(&fragment.files[0].path))
                    .collect(),
            )
        };
        for _ in 0..2 {
            assert_eq!(scans(), before_append_read + usize::from(budget == 2048));
            assert_eq!(
                index.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
                oracle(ROWS + 1, true)
            );
        }
        assert_eq!(scans(), before_append_read + usize::from(budget == 2048));
        assert_eq!(projections(), 0);
        #[cfg(target_os = "linux")]
        assert_eq!(reads(), (0, 0, current.count_fragments()));
        assert!(
            vector::segments::search(&old, &query, &filter, 8, &mut Vec::new(), &|| Ok(()))
                .await
                .unwrap()
                .is_none()
        );
        table.checkout(version).await.unwrap();
        table.restore().await.unwrap();
        let before_restore_read = scans();
        for _ in 0..2 {
            assert_eq!(
                index.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
                oracle(ROWS, true)
            );
            assert_eq!(scans(), before_restore_read + 1);
        }
    }
}

#[tokio::test]
async fn segmented_ann_preserves_unindexed_rows_and_snapshot_during_native_updates() {
    use arrow_array::{FixedSizeListArray, types::Float32Type};
    use lancedb::{
        DistanceType,
        index::vector::IvfFlatIndexBuilder,
        table::{CompactionOptions, OptimizeAction, OptimizeOptions},
    };

    let fixture = Fixture::new();
    let config = |budget| {
        resolve(
            &format!("[runtime]\nmemory_budget_mib={budget}\n[retrieval]\nembedding='embed'\n[models.embed]\nkind='embedding'\nendpoint='http://127.0.0.1:1/v1'\nmodel='s'\ndimension=2\nlocal=true"),
            None, "", &Paths { data_dir: fixture.0.join("data"), socket_path: fixture.0.join("run/socket") },
        ).unwrap()
    };
    let cfg = config(512);
    let storage = Storage::open(&cfg).await.unwrap();
    let owner = Index::open(&cfg, &storage).await.unwrap();
    let index = owner.vector_index(&storage, &cfg).await.unwrap();
    let table = &index.table;
    let schema = table.schema().await.unwrap();
    let key = hash(&serde_json::to_vec(&scope()).unwrap());
    let mut other = scope();
    other.project = Some("beta".into());
    let beta = hash(&serde_json::to_vec(&other).unwrap());
    let query = [1.0, 0.0];
    let records = |start: usize, end: usize| {
        let ids: Vec<_> = (start..end).map(|i| format!("r{i:03}")).collect();
        let data = RecordBatch::try_new(
            schema.clone(),
            vec![
                Arc::new(StringArray::from(ids.clone())),
                Arc::new(StringArray::from(ids)),
                Arc::new(UInt64Array::from(
                    (start..end).map(|i| i as u64 + 1).collect::<Vec<_>>(),
                )),
                Arc::new(StringArray::from(
                    (start..end)
                        .map(|i| {
                            if i % 2 == 0 {
                                key.as_str()
                            } else {
                                beta.as_str()
                            }
                        })
                        .collect::<Vec<_>>(),
                )),
                Arc::new(
                    FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
                        (start..end).map(|i| Some(vec![Some(1.0), Some((321 - i) as f32 / 100.0)])),
                        2,
                    ),
                ),
            ],
        )
        .unwrap();
        Box::new(RecordBatchIterator::new(vec![Ok(data)], schema.clone()))
            as Box<dyn arrow_array::RecordBatchReader + Send>
    };
    let hits = |end: usize, excluded: &[usize]| {
        (0..end)
            .rev()
            .filter(|i| i % 2 == 0 && !excluded.contains(i))
            .take(8)
            .map(|i| (format!("r{i:03}"), i as u64 + 1))
            .collect::<Vec<_>>()
    };
    table.add(records(0, 16)).execute().await.unwrap();
    table.add(records(16, 32)).execute().await.unwrap();
    assert_eq!(
        index.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
        hits(32, &[])
    );
    table
        .create_index(&["scope"], NativeIndex::BTree(BTreeIndexBuilder::default()))
        .execute()
        .await
        .unwrap();
    table
        .create_index(
            &["vector"],
            NativeIndex::IvfFlat(
                IvfFlatIndexBuilder::default()
                    .distance_type(DistanceType::Cosine)
                    .num_partitions(3),
            ),
        )
        .execute()
        .await
        .unwrap();
    // A metadata-only sync after reopening should preserve the two indexed fragments.
    {
        let reopened = Index::open(&cfg, &storage).await.unwrap();
        let vector = reopened.vector_index(&storage, &cfg).await.unwrap();
        let native = vector.table.dataset().unwrap();
        let before = native.get().await.unwrap();
        assert_eq!(before.count_fragments(), 2);
        let results = vector.search(&query, &scope(), 8, || Ok(())).await.unwrap();
        reopened
            .maintain_tables(Some(&vector), true, &|| Ok(()))
            .await
            .unwrap();
        assert!(Arc::ptr_eq(&before, &native.get().await.unwrap()));
        assert_eq!(
            vector.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
            results
        );
        assert_eq!(
            vector
                .projections
                .load(std::sync::atomic::Ordering::Relaxed),
            0
        );
    }
    for wave in 1..9 {
        table
            .add(records(32 * wave, 32 * (wave + 1)))
            .execute()
            .await
            .unwrap();
        table
            .optimize(OptimizeAction::Index(OptimizeOptions::append()))
            .await
            .unwrap();
    }
    let s = table.index_stats("vector_idx").await.unwrap().unwrap();
    assert_eq!(
        (s.num_indices, s.num_indexed_rows, s.num_unindexed_rows),
        (Some(9), 288, 0)
    );
    table.add(records(288, 294)).execute().await.unwrap();
    let s = table.index_stats("vector_idx").await.unwrap().unwrap();
    assert_eq!(s.num_unindexed_rows, 6);
    let snapshot = table.query_snapshot().await.unwrap();
    let previous = snapshot.dataset().unwrap().get().await.unwrap();
    let previous_version = previous.version().version;
    let filter = format!("scope = '{key}'");
    // Three ANN groups, tail discovery, one flat group, then the final row fetch.
    let checkpoints = std::cell::Cell::new(0);
    let grouped = vector::segments::search(&previous, &query, &filter, 8, &mut Vec::new(), &|| {
        checkpoints.set(checkpoints.get() + 1);
        Ok(())
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(grouped, hits(294, &[]));
    // Each group checks its admission, stream creation and at least one poll.
    assert!(checkpoints.get() >= 4 * 3 + 3);
    for (stop, code) in [(2, "CANCELLED"), (5, "WORKFLOW_TIMEOUT")] {
        let calls = std::cell::Cell::new(0);
        let stopped =
            vector::segments::search(&previous, &query, &filter, 8, &mut Vec::new(), &|| {
                calls.set(calls.get() + 1);
                if calls.get() == stop {
                    Err(error(code))
                } else {
                    Ok(())
                }
            })
            .await
            .unwrap_err();
        assert_eq!(stopped.code, code);
        assert_eq!(calls.get(), stop);
    }
    // Repeated reads can yield Pending a different number of times. Observe
    // the final projection in this search instead of counting polls in another.
    use vector::segments::PROJECTED_ROWS;
    let after_projection = || {
        let count = PROJECTED_ROWS.with(std::cell::Cell::get);
        if count == 0 {
            return Ok(());
        }
        assert_eq!(count, grouped.len());
        Err(error("READ_DENIED"))
    };
    let stopped = PROJECTED_ROWS
        .scope(
            std::cell::Cell::new(0),
            vector::segments::search(
                &previous,
                &query,
                &filter,
                8,
                &mut Vec::new(),
                &after_projection,
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(stopped.code, "READ_DENIED");

    // A reopened index uses the live owner budget even when reading an old model generation.
    let high = Index::open(&config(2048), &storage).await.unwrap();
    let old_generation = high.vector_index(&storage, &cfg).await.unwrap();
    assert_eq!(old_generation.generation, index.generation);
    let scans = || {
        old_generation
            .ordinary_scans
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    let run = async |q: [f32; 2], scope: Scope, limit| {
        old_generation
            .search(&q, &scope, limit, || Ok(()))
            .await
            .unwrap()
    };
    let native_hits = run(query, scope(), 8).await;
    assert_eq!(native_hits, hits(294, &[]));
    assert_eq!(scans(), 1, "ample budget should dispatch the ordinary scan");
    assert_eq!(run(query, scope(), 8).await, native_hits);
    assert_eq!(scans(), 1, "a warm lookup must reuse the ranking");
    assert_eq!(run(query, scope(), 3).await, native_hits[..3]);
    let alternate = [0., 1.];
    let first_eight = (0..16)
        .step_by(2)
        .map(|i| (format!("r{i:03}"), i + 1))
        .collect::<Vec<_>>();
    assert_eq!(run(alternate, scope(), 8).await, first_eight);
    let others = (279..294)
        .rev()
        .step_by(2)
        .map(|i| (format!("r{i:03}"), i + 1))
        .collect::<Vec<_>>();
    assert_eq!(run(query, other, 8).await, others);
    assert_eq!(scans(), 4);
    // Refuse after lookup, after a cache hit, after execute and after the first batch.
    for (limit, stop, expected) in [(8, 4, 4), (7, 4, 4), (8, 5, 4), (7, 5, 5), (7, 6, 6)] {
        let calls = std::cell::Cell::new(0);
        let denied = old_generation
            .search(&query, &scope(), limit, || {
                calls.set(calls.get() + 1);
                if calls.get() == stop {
                    Err(error("READ_DENIED"))
                } else {
                    Ok(())
                }
            })
            .await
            .unwrap_err();
        assert_eq!(denied.code, "READ_DENIED");
        assert_eq!(scans(), expected);
    }
    assert_eq!(run(query, scope(), 7).await, native_hits[..7]);
    assert_eq!(scans(), 7, "denial before insertion must prevent a fill");
    // Replacing a dataset can preserve its URI and version. The old ranking must miss.
    let wrapper = old_generation.table.dataset().unwrap();
    let prior = wrapper.get().await.unwrap();
    wrapper.update((*prior).clone());
    for _ in 0..2 {
        assert_eq!(run(query, scope(), 8).await, native_hits);
        assert_eq!(scans(), 8);
    }
    drop(old_generation);
    drop(high);
    let old_query = async {
        vector::segments::search(&previous, &query, &filter, 8, &mut Vec::new(), &|| Ok(()))
            .await
            .unwrap()
            .unwrap()
    };
    let change = async {
        // Remove a winner from each of the indexed and unindexed inputs.
        table.delete("id IN ('r286','r292')").await.unwrap();
        table.add(records(294, 300)).execute().await.unwrap();
        let version = table.version().await.unwrap();
        assert!(
            index
                .compaction_exclusions(version)
                .await
                .unwrap()
                .is_empty()
        );
        let reopened = Index::open(&cfg, &storage).await.unwrap();
        let vector = reopened.vector_index(&storage, &cfg).await.unwrap();
        let keep = vector.compaction_exclusions(version).await.unwrap();
        // Leave the last indexed fragment with a deletion and both unindexed tails eligible.
        assert_eq!(keep.len(), 9);
        let current = vector.table.dataset().unwrap().get().await.unwrap();
        for (i, f) in current.iter_fragments().enumerate() {
            assert_eq!(keep.contains(&(f.id as u32)), i < 9);
        }
        table
            .optimize(OptimizeAction::Compact {
                options: CompactionOptions {
                    target_rows_per_fragment: 128,
                    ..Default::default()
                },
                remap_options: None,
            })
            .await
            .unwrap();
    };
    let (old, ()) = tokio::join!(old_query, change);
    assert_eq!(old, hits(294, &[]));
    assert!(table.version().await.unwrap() > previous_version);
    assert_eq!(
        vector::segments::search(&previous, &query, &filter, 8, &mut Vec::new(), &|| Ok(()))
            .await
            .unwrap()
            .unwrap(),
        old
    );
    assert_eq!(
        index.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
        hits(300, &[286, 292])
    );
    table
        .optimize(OptimizeAction::Index(OptimizeOptions::append()))
        .await
        .unwrap();
    assert_eq!(
        index.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
        hits(300, &[286, 292])
    );
    // An unrelated scalar index whose segments name different columns cannot be
    // described. The scoped vector scan itself can still use its healthy indices.
    use lance::{Dataset, dataset::transaction::Operation, index::DatasetIndexExt};
    for column in ["id", "key"] {
        table
            .create_index(&[column], NativeIndex::BTree(BTreeIndexBuilder::default()))
            .execute()
            .await
            .unwrap();
    }
    let native = table.dataset().unwrap();
    let current = native.get().await.unwrap();
    let metadata = current.load_indices().await.unwrap();
    let id = metadata.iter().find(|i| i.name == "id_idx").unwrap();
    let key = metadata.iter().find(|i| i.name == "key_idx").unwrap();
    let mut mixed = key.clone();
    mixed.name.clone_from(&id.name);
    let legacy = Dataset::commit(
        current.uri(),
        Operation::CreateIndex {
            new_indices: vec![id.clone(), mixed],
            removed_indices: vec![id.clone(), key.clone()],
        },
        Some(current.version().version),
        None,
        None,
        current.session(),
        false,
    )
    .await
    .unwrap();
    assert!(
        legacy
            .describe_indices(None)
            .await
            .err()
            .unwrap()
            .to_string()
            .contains("Index fields")
    );
    native.update(legacy);
    assert_eq!(
        index.search(&query, &scope(), 8, || Ok(())).await.unwrap(),
        hits(300, &[286, 292])
    );
    assert_eq!(
        index
            .search(&[1.0, 0.0, 0.0], &scope(), 8, || Ok(()))
            .await
            .unwrap_err()
            .code,
        "INDEX_IO"
    );
    drop(index);
    drop(owner);
    storage.close().await.unwrap();
}

#[tokio::test]
async fn bulk_legacy_vector_tail_resumes_from_committed_fragment_groups() {
    use arrow_array::{FixedSizeListArray, types::Float32Type};
    use std::sync::atomic::{AtomicUsize, Ordering};
    let fixture = Fixture::new();
    let uri = fixture.0.to_str().unwrap();
    let db = lancedb::connect(uri).execute().await.unwrap();
    let batch = |start| {
        let values = FixedSizeListArray::from_iter_primitive::<Float32Type, _, _>(
            (start..start + 16).map(|i| Some(vec![Some(1.0), Some(i as f32 / 64.0)])),
            2,
        );
        let data =
            RecordBatch::try_from_iter([("vector", Arc::new(values) as arrow_array::ArrayRef)])
                .unwrap();
        let schema = data.schema();
        Box::new(RecordBatchIterator::new(vec![Ok(data)], schema))
            as Box<dyn arrow_array::RecordBatchReader + Send>
    };
    let table = db
        .create_table("vectors", batch(0))
        .execute()
        .await
        .unwrap();
    for start in [16, 32, 48] {
        table.add(batch(start)).execute().await.unwrap();
    }
    let checks = AtomicUsize::new(0);
    let error = vector::segments::cover_fragments(&table, 16, &|| {
        if checks.fetch_add(1, Ordering::Relaxed) == 2 {
            return Err(error("PERMISSION_DENIED"));
        }
        Ok(())
    })
    .await
    .unwrap_err();
    assert_eq!(error.code, "PERMISSION_DENIED");
    drop(table);
    drop(db);
    let db = lancedb::connect(uri).execute().await.unwrap();
    let reopened = db.open_table("vectors").execute().await.unwrap();
    let stats = reopened.index_stats("vector_idx").await.unwrap().unwrap();
    assert_eq!((stats.num_indexed_rows, stats.num_unindexed_rows), (16, 48));
    vector::segments::cover_fragments(&reopened, 16, &|| Ok(()))
        .await
        .unwrap();
    let stats = reopened.index_stats("vector_idx").await.unwrap().unwrap();
    assert_eq!(
        (
            stats.num_indexed_rows,
            stats.num_unindexed_rows,
            stats.num_indices
        ),
        (64, 0, Some(4))
    );
    // Native optimization rejects independently trained IVF centroids across adjacent segments.
    reopened
        .optimize(lancedb::table::OptimizeAction::Index(
            lancedb::table::OptimizeOptions::merge(4),
        ))
        .await
        .unwrap();
}

#[tokio::test]
async fn fragmented_lexical_build_resumes_each_column_before_final_maintenance() {
    use lance::index::DatasetIndexExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    const ROWS: u64 = 72;
    let fixture = Fixture::new();
    let config = resolve(
        "[runtime]\nmemory_budget_mib = 4",
        None,
        "",
        fixture.config().base_paths(),
    )
    .unwrap();
    let store = Storage::open(&config).await.unwrap();
    let mut pending = Index::start_rebuild(&store, "fragmented", 1, &|| Ok(()))
        .await
        .unwrap();
    let open = || async {
        Index::open_generation(
            Arc::new(IndexOwner::open(&config).await.unwrap()),
            pending_rebuild(&store).unwrap().unwrap(),
            true,
        )
        .await
        .unwrap()
    };
    let index = open().await;
    let scope_for = |n: u64| Scope {
        project: Some(format!("project{}", n % 2)),
        ..scope()
    };

    for n in 0..ROWS {
        append_lexical_fragment(&index, n, &scope_for(n)).await;
    }
    pending.indexed_rows = ROWS as usize;
    pending.lexical_watermark = store.sequence().unwrap();
    save_pending(&store, 1, Some(&pending), &|| Ok(()))
        .await
        .unwrap();
    let target = store.sequence().unwrap();
    let backlog = target - pending.lexical_watermark;
    let checks = AtomicUsize::new(0);
    let check = || {
        // Cancel after training group two but before committing it.
        if checks.fetch_add(1, Ordering::Relaxed) == 4 {
            return Err(error("CANCELLED"));
        }
        Ok(())
    };
    let mut mode = SyncMode::for_backlog(backlog, false, &check);
    assert!(!mode.bulk());
    let refused = index
        .sync_window(&store, target, 1, &mut mode, &|| Ok(()))
        .await;
    assert!(matches!(refused, Err(e) if e.code == "CANCELLED"));
    drop(index);
    assert_eq!(
        pending_rebuild(&store).unwrap().unwrap().lexical_watermark,
        pending.lexical_watermark
    );
    assert_eq!(status(&store).unwrap().lexical_watermark, 0);
    let index = open().await;
    let stats = index.table.index_stats("key_idx").await.unwrap().unwrap();
    assert_eq!(
        (stats.num_indexed_rows, stats.num_unindexed_rows),
        (8, ROWS as usize - 8)
    );
    let mut mode = SyncMode::for_backlog(backlog, false, &|| Ok(()));
    let (resumed, _) = index
        .sync_window(&store, target, 1, &mut mode, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(resumed.lexical_watermark, target);
    assert_eq!(status(&store).unwrap().lexical_watermark, 0);
    assert!(index.lexical_merge_count().await.is_none());
    let original = index
        .table
        .dataset()
        .unwrap()
        .get()
        .await
        .unwrap()
        .load_indices()
        .await
        .unwrap();
    index.maintain_tables(None, true, &|| Ok(())).await.unwrap();
    drop(index);
    let index = open().await;
    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    let current = dataset.load_indices().await.unwrap();
    // Compaction can rewrite at most 64 of these 72 fragments. A complete
    // rebuild would replace the untouched segments as well.
    assert!(dataset.count_fragments() < ROWS as usize);

    for name in ["key_idx", "scope_idx", "body_idx"] {
        assert!(
            original.iter().filter(|s| s.name == name).any(|old| current
                .iter()
                .any(|s| s.name == name
                    && s.uuid == old.uuid
                    && s.fragment_bitmap == old.fragment_bitmap))
        );
        let stats = index.table.index_stats(name).await.unwrap().unwrap();
        assert_eq!(
            (stats.num_indexed_rows, stats.num_unindexed_rows),
            (ROWS as usize, 0)
        );
    }
    for n in 0..ROWS {
        let id = format!("member-{n}");
        assert_eq!(
            index
                .table
                .count_rows(Some(format!("key = '{}'", hash(id.as_bytes()))))
                .await
                .unwrap(),
            1
        );
        assert_eq!(
            index
                .keyword(&format!("distinctword{}", n / 2), &scope_for(n), 10)
                .await
                .unwrap(),
            vec![(id, n)]
        );
    }
    drop(index);
    store.close().await.unwrap();
}

async fn append_lexical_fragment(index: &Index, n: u64, scope: &Scope) {
    append_lexical_range(index, n..n + 1, scope).await;
}

async fn append_lexical_range(index: &Index, rows: std::ops::Range<u64>, scope: &Scope) {
    let texts = rows.clone().map(|n| format!("distinctword{}", n / 2));
    append_lexical_texts(index, rows, scope, texts).await;
}

async fn append_lexical_texts(
    index: &Index,
    rows: std::ops::Range<u64>,
    scope: &Scope,
    texts: impl Iterator<Item = String>,
) {
    let ids: Vec<_> = rows.clone().map(|n| format!("member-{n}")).collect();
    let scope_key = hash(&serde_json::to_vec(scope).unwrap());
    let row = RecordBatch::try_new(
        index.schema.clone(),
        vec![
            Arc::new(StringArray::from_iter_values(
                ids.iter().map(|id| hash(id.as_bytes())),
            )),
            Arc::new(StringArray::from(ids)),
            Arc::new(UInt64Array::from_iter_values(rows.clone())),
            Arc::new(StringArray::from_iter_values(
                rows.clone().map(|_| scope_key.as_str()),
            )),
            Arc::new(StringArray::from_iter_values(texts)),
        ],
    )
    .unwrap();
    let rows: Box<dyn arrow_array::RecordBatchReader + Send> = Box::new(RecordBatchIterator::new(
        [Ok(row)].into_iter(),
        index.schema.clone(),
    ));
    index.table.add(rows).execute().await.unwrap();
}

#[tokio::test]
async fn lexical_append_preserves_a_large_segment_with_deleted_row_addresses() {
    use lance::index::DatasetIndexExt;

    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let own = scope();
    // Exceed the 1024-row incremental compaction budget and give each hit a distinct score.
    let texts = (0..2048).map(|row| {
        match row {
            0 => "cedar cedar cedar cedar",
            1 => "cedar cedar oak oak",
            2 => "cedar oak oak oak",
            _ => "oak oak oak oak",
        }
        .to_owned()
    });
    append_lexical_texts(&index, 0..2048, &own, texts).await;
    lexical::ensure_indexes(&index.table, index.budget_mib, false, true, &|| Ok(()))
        .await
        .unwrap();
    let original = {
        let dataset = index.table.dataset().unwrap().get().await.unwrap();
        assert!(!dataset.manifest().uses_stable_row_ids());
        dataset.load_indices().await.unwrap()
    };
    assert_eq!(original.len(), 3);
    index.table.delete("revision = 0").await.unwrap();
    assert_eq!(index.lexical_merge_count().await, None);
    append_lexical_texts(
        &index,
        2048..2049,
        &own,
        ["cedar cedar cedar oak".into()].into_iter(),
    )
    .await;
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    drop(index);

    let index = Index::open(&config, &store).await.unwrap();
    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    let segments = dataset.load_indices().await.unwrap();
    for old in original.iter() {
        assert!(
            segments.iter().any(|s| s.uuid == old.uuid),
            "rewrote {}",
            old.name
        );
        let stats = index.table.index_stats(&old.name).await.unwrap().unwrap();
        assert_eq!((stats.num_indices, stats.num_unindexed_rows), (Some(2), 0));
    }
    let key = hash(&serde_json::to_vec(&own).unwrap());
    let hits = keyword::segmented(&index, "cedar", &key, 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        hits,
        vec![("member-2048".into(), 2048), ("member-1".into(), 1)]
    );
    assert_native_bm25(&index, "cedar", &key, &hits).await;
    // Another single row would merge with the previous tail. Leave that to Lance.
    append_lexical_fragment(&index, 2049, &own).await;
    assert_eq!(index.lexical_merge_count().await, None);
    drop(index);
    store.close().await.unwrap();
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn segmented_lexical_tail_does_not_read_unrelated_postings() {
    use lance::index::DatasetIndexExt;
    use rustix::fs::inotify::{self, CreateFlags, WatchFlags};
    use std::collections::BTreeSet;

    let fixture = Fixture::new();
    let config = resolve(
        "[runtime]\nmemory_budget_mib = 4",
        None,
        "",
        fixture.config().base_paths(),
    )
    .unwrap();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    // Adjacent 256-row fragments can compact, but remapping their entire index exceeds 1024 rows.
    for i in 0..6 {
        append_lexical_range(&index, i * 256..(i + 1) * 256, &scope()).await;
    }
    lexical::ensure_indexes(&index.table, 4, true, true, &|| Ok(()))
        .await
        .unwrap();
    // Five more segments, each with a single fragment.
    for start in (1536..3072).step_by(320) {
        append_lexical_range(&index, start..(start + 320).min(3072), &scope()).await;
    }
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    let segments = dataset.load_indices().await.unwrap();
    assert_eq!(segments.len(), 18);
    assert!(
        segments
            .iter()
            .any(|s| s.name == "body_idx" && s.fragment_bitmap.as_ref().unwrap().len() == 6)
    );
    let root = fixture
        .0
        .join("data/search")
        .join(format!("{}.lance", index.table.name()))
        .join("_indices");
    let watches = inotify::init(CreateFlags::NONBLOCK).unwrap();
    for segment in segments.iter().filter(|s| s.name == "body_idx") {
        inotify::add_watch(
            &watches,
            root.join(segment.uuid.to_string()),
            WatchFlags::OPEN,
        )
        .unwrap();
    }
    let opened_postings = || {
        let mut buf = [std::mem::MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(&watches, &mut buf);
        let mut segments = BTreeSet::new();
        loop {
            match reader.next() {
                Ok(e)
                    if e.file_name()
                        .is_some_and(|p| p.to_bytes().starts_with(b"part_")) =>
                {
                    segments.insert(e.wd());
                }
                Ok(_) => (),
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => panic!("inotify: {e}"),
            }
        }
        segments
    };
    drop(dataset);
    let other = Scope {
        project: Some("other".into()),
        ..scope()
    };
    append_lexical_fragment(&index, 3072, &other).await;
    drop(index);
    // Stop after Compact and before Index to attribute physical reads to a phase.
    let index = Index::open(&config, &store).await.unwrap();
    let calls = std::sync::atomic::AtomicUsize::new(0);
    let stop = || {
        if calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
            return Err(error("CANCELLED"));
        }
        Ok(())
    };
    assert_eq!(
        index
            .maintain_tables(None, false, &stop)
            .await
            .unwrap_err()
            .code,
        "CANCELLED"
    );
    assert!(
        opened_postings().is_empty(),
        "Compact read an existing FTS segment"
    );
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    let reads = opened_postings();
    assert!(
        reads.is_empty(),
        "Index opened postings in {} unrelated segments: {reads:?}",
        reads.len()
    );
    assert_eq!(
        index.keyword("distinctword1536", &other, 5).await.unwrap(),
        vec![("member-3072".into(), 3072)]
    );
    let revision = memory(&store, "new-authority", "distinctword1536", None).await;
    assert_eq!(
        sync(&index, &store, revision).await.lexical_watermark,
        revision
    );
    // Lose the lease after training all three columns, just before publication.
    let version = index.table.version().await.unwrap();
    let checks = std::sync::atomic::AtomicUsize::new(0);
    let stop = || {
        if checks.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 3 {
            return Err(error("CANCELLED"));
        }
        Ok(())
    };
    assert_eq!(
        lexical::extend_segmented_tail(&index.table, 4, &stop)
            .await
            .unwrap_err()
            .code,
        "CANCELLED"
    );
    assert_eq!(status(&store).unwrap().lexical_watermark, revision);
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    assert_eq!(index.table.version().await.unwrap(), version);
    for name in ["key_idx", "scope_idx", "body_idx"] {
        assert_eq!(
            index
                .table
                .index_stats(name)
                .await
                .unwrap()
                .unwrap()
                .num_unindexed_rows,
            1
        );
    }
    assert_eq!(
        index
            .keyword("distinctword1536", &scope(), 5)
            .await
            .unwrap(),
        vec![("new-authority".into(), revision)]
    );
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(index.table.version().await.unwrap(), version + 1);
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    for name in ["key_idx", "scope_idx", "body_idx"] {
        let stats = index.table.index_stats(name).await.unwrap().unwrap();
        assert_eq!(
            (stats.num_indexed_rows, stats.num_unindexed_rows),
            (3074, 0)
        );
        assert_eq!(
            stats.num_indices,
            Some(7),
            "two tail fragments share a segment"
        );
    }
    for (scope, id, rev) in [
        (scope(), "new-authority", revision),
        (other, "member-3072", 3072),
    ] {
        assert_eq!(
            index.keyword("distinctword1536", &scope, 5).await.unwrap(),
            vec![(id.into(), rev)]
        );
    }
    index
        .table
        .delete(&format!("key = '{}'", hash(b"member-0")))
        .await
        .unwrap();
    append_lexical_fragment(&index, 3074, &scope()).await;
    // Older writers could stop after publishing only the key column.
    {
        use lance::index::DatasetIndexInternalExt;
        use lance_index::scalar::{BuiltinIndexType, ScalarIndexParams};
        let mut dataset = (*index.table.dataset().unwrap().get().await.unwrap()).clone();
        let tail = dataset.unindexed_fragments("key_idx").await.unwrap();
        assert_eq!(tail.len(), 1);
        let id = u32::try_from(tail[0].id).unwrap();
        let params = ScalarIndexParams::for_builtin(BuiltinIndexType::BTree);
        let segment = dataset
            .create_index_builder(&["key"], lance_index::IndexType::BTree, &params)
            .name("key_idx".to_owned())
            .replace(true)
            .fragments(vec![id])
            .execute_uncommitted()
            .await
            .unwrap();
        dataset
            .commit_existing_index_segments("key_idx", "key", vec![segment])
            .await
            .unwrap();
    }
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    for (name, missing) in [("key_idx", 0), ("scope_idx", 1), ("body_idx", 1)] {
        assert_eq!(
            index
                .table
                .index_stats(name)
                .await
                .unwrap()
                .unwrap()
                .num_unindexed_rows,
            missing
        );
    }
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    for name in ["key_idx", "scope_idx", "body_idx"] {
        assert_eq!(
            index
                .table
                .index_stats(name)
                .await
                .unwrap()
                .unwrap()
                .num_unindexed_rows,
            0
        );
    }
    for (term, id) in [("distinctword0", 1), ("distinctword1537", 3074)] {
        assert_eq!(
            index.keyword(term, &scope(), 5).await.unwrap(),
            vec![(format!("member-{id}"), id)]
        );
    }
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn readable_legacy_lexical_segments_recover_without_publishing_partial_replacements() {
    use lance::index::DatasetIndexExt;
    use lance::table::format::{MAGIC, MAJOR_VERSION, MINOR_VERSION, pb};
    use lance_io::traits::WriteExt;
    use std::sync::atomic::{AtomicUsize, Ordering};

    for (missing, stable) in [
        ("key_idx", false),
        ("body_idx", false),
        ("key_idx", true),
        ("both", true),
    ] {
        let fixture = Fixture::new();
        let config = fixture.config();
        let store = Storage::open(&config).await.unwrap();
        let at = memory(&store, "authority", "oracletree", None).await;
        let published = Index::open(&config, &store).await.unwrap();
        sync(&published, &store, at).await;
        let pending = Index::start_rebuild(&store, "legacy", 1, &|| Ok(()))
            .await
            .unwrap();
        let open = || async {
            Index::open_generation(
                Arc::new(IndexOwner::open(&config).await.unwrap()),
                pending.clone(),
                true,
            )
            .await
            .unwrap()
        };
        let index = open().await;
        if stable {
            let native = index.table.dataset().unwrap();
            let mut ds = (*native.get().await.unwrap()).clone();
            ds.migrate_to_stable_row_ids().await.unwrap();
            native.update(ds);
        }
        for n in 0..12 {
            append_lexical_fragment(&index, n, &scope()).await;
            if n == 1 {
                lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
                    .await
                    .unwrap();
            }
        }
        // Encode the legacy optional-field layout into this isolated fixture. The
        // real index/data files and their row addresses remain exactly as written.
        let dataset = index.table.dataset().unwrap().get().await.unwrap();
        let old = dataset.load_indices().await.unwrap();
        let target = if missing == "both" {
            "key_idx"
        } else {
            missing
        };
        let uuid = old.iter().find(|s| s.name == target).unwrap().uuid;
        let (manifest, location) = dataset.latest_manifest().await.unwrap();
        let mut manifest = (*manifest).clone();
        for fragment in Arc::make_mut(&mut manifest.fragments) {
            fragment.physical_rows = None;
        }
        let section = pb::IndexSection {
            indices: old
                .iter()
                .map(|s| {
                    let mut meta = pb::IndexMetadata::from(s);
                    if meta.name == target || (missing == "both" && meta.name == "scope_idx") {
                        meta.fragment_bitmap.clear();
                    }
                    meta
                })
                .collect(),
        };
        let file = fixture
            .0
            .join("data/search")
            .join(format!("{}.lance", table_name(&pending.generation)))
            .join("_versions")
            .join(location.path.filename().unwrap());
        let mut writer = tokio::fs::File::create(file).await.unwrap();
        manifest.index_section = Some(writer.write_protobuf(&section).await.unwrap());
        manifest.transaction_section = None;
        let start = writer.write_struct(&manifest).await.unwrap();
        writer
            .write_magics(start, MAJOR_VERSION, MINOR_VERSION, MAGIC)
            .await
            .unwrap();
        writer.sync_all().await.unwrap();
        drop((writer, dataset, index));
        let mut index = open().await;
        let ds = index.table.dataset().unwrap().get().await.unwrap();
        assert!(ds.iter_fragments().all(|f| f.physical_rows.is_none()));
        assert!(
            ds.load_indices_by_name(target).await.unwrap()[0]
                .fragment_bitmap
                .is_none()
        );
        assert!(index.table.list_indices().await.is_err());
        let version = ds.version().version;
        drop(ds);
        if missing == "both" {
            let result = lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(())).await;
            assert!(matches!(result, Err(e) if e.code=="INDEX_CORRUPT"));
            assert_eq!(index.table.version().await.unwrap(), version);
            assert!(
                index
                    .mark_damaged_candidate(&store, 1, &|| Ok(()))
                    .await
                    .unwrap()
            );
            drop(index);
            let snapshot = crate::config::ConfigManager::new(1, config.clone(), |_| Ok(()))
                .unwrap()
                .pin();
            let replacement = Index::open_candidate(
                &store,
                &published.owner,
                &snapshot,
                pending_rebuild(&store).unwrap().unwrap(),
                "rebuild",
                true,
                &|| Ok(()),
            )
            .await
            .unwrap();
            assert_ne!(replacement.generation, pending.generation);
            sync(&replacement, &store, at).await;
            for serving in [&published, &replacement] {
                assert_eq!(
                    serving.keyword("oracletree", &scope(), 4).await.unwrap(),
                    [("authority".into(), at)]
                );
            }
            drop((replacement, published));
            store.close().await.unwrap();
            continue;
        }
        if missing == "body_idx" {
            // Read twelve row counts, train two groups, then cancel before the
            // second group could be registered. The original FTS remains intact.
            let checks = AtomicUsize::new(0);
            let check = || {
                if checks.fetch_add(1, Ordering::Relaxed) == 15 {
                    Err(error("CANCELLED"))
                } else {
                    Ok(())
                }
            };
            let result = lexical::ensure_indexes(&index.table, 1, true, true, &check).await;
            assert!(
                matches!(&result, Err(e) if e.code=="CANCELLED"),
                "{result:?} after {} checks",
                checks.load(Ordering::Relaxed)
            );
            drop(index);
            index = open().await;
            let ds = index.table.dataset().unwrap().get().await.unwrap();
            let retained = ds.load_indices_by_name(target).await.unwrap();
            assert_eq!(retained.len(), 1);
            assert_eq!(retained[0].uuid, uuid);
            assert!(retained[0].fragment_bitmap.is_none());
        }
        lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
            .await
            .unwrap();
        drop(index);
        let index = open().await;
        let ds = index.table.dataset().unwrap().get().await.unwrap();
        let recovered = ds.load_indices_by_name(target).await.unwrap();
        assert_eq!(recovered.len(), 6);
        assert_eq!(
            recovered.iter().any(|s| s.uuid == uuid),
            missing == "key_idx" && !stable
        );
        for name in ["key_idx", "scope_idx", "body_idx"] {
            let stats = index.table.index_stats(name).await.unwrap().unwrap();
            assert_eq!((stats.num_indexed_rows, stats.num_unindexed_rows), (12, 0));
        }
        assert_eq!(
            index
                .keyword("distinctword5", &scope(), 2)
                .await
                .unwrap()
                .len(),
            2
        );
        drop((index, published));
        store.close().await.unwrap();
    }
}

#[cfg(target_os = "linux")]
async fn watch_body_readers(
    index: &Index,
    root: &std::path::Path,
    suffix: &[u8],
) -> impl FnOnce() -> usize {
    let counts = body_reader_counts(index, root, suffix).await;
    move || {
        let (opens, visited, watched) = counts();
        if opens != 0 {
            assert_eq!(visited, watched, "cold query skipped an FTS segment");
        }
        opens
    }
}

#[cfg(target_os = "linux")]
async fn body_reader_counts(
    index: &Index,
    root: &std::path::Path,
    suffix: &[u8],
) -> impl FnOnce() -> (usize, usize, usize) {
    use lance::index::DatasetIndexExt;
    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    let segments = dataset.load_indices().await.unwrap();
    let files = segments
        .iter()
        .filter(|s| s.name == "body_idx")
        .map(|segment| {
            let directory = root
                .join("data/search")
                .join(format!("{}.lance", index.table.name()))
                .join("_indices")
                .join(segment.uuid.to_string());
            std::fs::read_dir(directory)
                .unwrap()
                .map(|f| f.unwrap().path())
                .find(|f| f.file_name().unwrap().as_encoded_bytes().ends_with(suffix))
                .unwrap()
        });
    reader_counts(files.collect())
}

#[cfg(target_os = "linux")]
fn reader_counts(files: Vec<std::path::PathBuf>) -> impl FnOnce() -> (usize, usize, usize) {
    use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
    use std::collections::HashSet;
    let watches = inotify::init(CreateFlags::NONBLOCK).unwrap();
    let mut watched = HashSet::new();
    for file in files {
        watched.insert(
            inotify::add_watch(&watches, file, WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE)
                .unwrap(),
        );
    }
    move || {
        let mut buf = [std::mem::MaybeUninit::uninit(); 4096];
        let mut reader = inotify::Reader::new(&watches, &mut buf);
        let mut live = HashSet::new();
        let mut visited = HashSet::new();
        let mut opens = 0;
        loop {
            match reader.next() {
                Ok(e) if e.events().contains(ReadFlags::OPEN) => {
                    opens += 1;
                    live.insert(e.wd());
                    visited.insert(e.wd());
                    assert_eq!(
                        live.len(),
                        1,
                        "cold query retained multiple FTS segment readers"
                    );
                }
                Ok(e) if e.events().contains(ReadFlags::CLOSE_NOWRITE) => {
                    live.remove(&e.wd());
                }
                Ok(_) => (),
                Err(rustix::io::Errno::AGAIN) => break,
                Err(e) => panic!("inotify: {e}"),
            }
        }
        assert!(live.is_empty(), "cold query retained FTS segment readers");
        assert!(visited.is_subset(&watched));
        (opens, visited.len(), watched.len())
    }
}

impl Index {
    pub(crate) async fn seed_stale_keyword_prefix(&self, store: &Storage, scope: &Scope) {
        let target = scoped_memory(store, "live", "pine oak oak", None, scope.clone()).await;
        sync(self, store, target).await;
        for id in 1..=2 {
            append_lexical_texts(
                self,
                id..id + 1,
                scope,
                std::iter::once("pine pine pine".into()),
            )
            .await;
        }
        lexical::ensure_indexes(&self.table, 1, true, true, &|| Ok(()))
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn segmented_keyword_defers_only_verified_unique_rows() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let own = scope();
    for (id, text) in [(1, "pine pine pine"), (2, "pine pine oak")] {
        append_lexical_texts(&index, id..id + 1, &own, std::iter::once(text.into())).await;
    }
    append_lexical_texts(
        &index,
        3..5,
        &own,
        ["pine oak oak".into(), "oak oak oak".into()].into_iter(),
    )
    .await;
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    let expected = vec![
        ("member-1".into(), 1),
        ("member-2".into(), 2),
        ("member-3".into(), 3),
    ];
    let cold = index.keyword_page("pine", &own, 3, 1).await.unwrap();
    assert_eq!(cold.rows, expected);
    assert!(cold.tail.is_none());
    // A request wider than the cached first page must still project the full ranking.
    assert_eq!(index.keyword("pine", &own, 3).await.unwrap(), expected);
    let smaller = index.keyword_page("pine", &own, 2, 2).await.unwrap();
    assert_eq!(smaller.rows, expected[..2]);
    assert!(smaller.tail.is_none());
    let wrapper = index.table.dataset().unwrap();
    let saved = wrapper.get().await.unwrap();
    #[cfg(target_os = "linux")]
    let old_files = {
        let data = fixture
            .0
            .join("data/search")
            .join(format!("{}.lance/data", index.table.name()));
        saved.session().file_metadata_cache().clear().await;
        saved
            .iter_fragments()
            .map(|f| data.join(&f.files[0].path))
            .collect::<Vec<_>>()
    };
    #[cfg(target_os = "linux")]
    let data_reads = reader_counts(old_files.clone());
    // The smaller ranking already has both pages cached.
    let narrow = index.keyword_page("pine", &own, 2, 1).await.unwrap();
    assert_eq!(narrow.rows, expected[..1]);
    assert_eq!(
        narrow.tail.unwrap().project().await.unwrap(),
        expected[1..2]
    );
    let warm = index.keyword_page("pine", &own, 3, 1).await.unwrap();
    assert_eq!(warm.rows, expected[..1]);
    #[cfg(target_os = "linux")]
    assert_eq!(data_reads(), (0, 0, 3));
    // Replacing the snapshot at the same URI and version invalidates the prefix too.
    wrapper.update((*saved).clone());
    drop(saved);
    let replaced = index.keyword_page("pine", &own, 3, 1).await.unwrap();
    assert_eq!(replaced.rows, expected);
    assert!(replaced.tail.is_none());

    // Re-score after an unrelated append, but do not project unchanged winners again.
    append_lexical_texts(&index, 5..6, &own, std::iter::once("oak".into())).await;
    #[cfg(target_os = "linux")]
    let appended_reads = reader_counts(old_files);
    let appended = index.keyword_page("pine", &own, 3, 1).await.unwrap();
    assert_eq!(appended.rows, expected[..1]);
    #[cfg(target_os = "linux")]
    assert_eq!(appended_reads(), (0, 0, 3));
    assert_eq!(
        appended.tail.unwrap().project().await.unwrap(),
        expected[1..]
    );
    // The winning addresses stay fixed, but a winning fragment has a new deletion file.
    index.table.delete("revision = 4").await.unwrap();
    let masked = index.keyword_page("pine", &own, 3, 1).await.unwrap();
    assert_eq!(masked.rows, expected);
    assert!(masked.tail.is_none());
    index.table.delete("revision = 3").await.unwrap();
    assert_eq!(warm.tail.unwrap().project().await.unwrap(), expected[1..]);
    let changed = index.keyword_page("pine", &own, 3, 1).await.unwrap();
    assert_eq!(changed.rows, expected[..2]);
    assert!(changed.tail.is_none());

    // The repeated first key now has the last lexical rank. Never defer it.
    append_lexical_texts(&index, 1..2, &own, std::iter::once("pine oak oak".into())).await;
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    for _ in 0..2 {
        let duplicate = index.keyword_page("pine", &own, 3, 1).await.unwrap();
        assert_eq!(
            duplicate.rows,
            [
                expected[0].clone(),
                expected[1].clone(),
                expected[0].clone()
            ]
        );
        assert!(duplicate.tail.is_none());
    }
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn segmented_keyword_reuses_only_absent_terms_across_updates() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let scope = scope();
    let key = hash(&serde_json::to_vec(&scope).unwrap());
    for rows in [0..2, 2..4, 4..6] {
        append_lexical_range(&index, rows, &scope).await;
    }
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(
        keyword::segmented(&index, "topaz quartz quartz", &key, 5)
            .await
            .unwrap(),
        Some(vec![])
    );
    let search = || keyword::segmented(&index, "quartz topaz", &key, 5);
    assert_eq!(
        index
            .keyword("quartz distinctword0", &scope, 5)
            .await
            .unwrap()
            .len(),
        2
    );
    append_lexical_texts(
        &index,
        6..8,
        &scope,
        ["quartz".into(), "topaz".into()].into_iter(),
    )
    .await;
    #[cfg(target_os = "linux")]
    let old = watch_body_readers(&index, &fixture.0, b"_invert.lance").await;
    assert_eq!(search().await.unwrap().unwrap().len(), 2);
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    index.table.delete("revision = 6").await.unwrap();
    assert_eq!(search().await.unwrap(), Some(vec![("member-7".into(), 7)]));
    #[cfg(target_os = "linux")]
    assert_eq!(old(), 0, "reopened unchanged negative segments");
    let other = Scope {
        project: Some("new".into()),
        ..scope
    };
    SCOPE_LOOKUPS
        .scope(std::cell::Cell::new(0), async {
            assert!(index.keyword("quartz", &other, 5).await.unwrap().is_empty());
            assert!(SCOPE_LOOKUPS.with(|n| n.replace(0)) > 1);
            append_lexical_texts(&index, 8..9, &other, ["quartz".into()].into_iter()).await;
            assert_eq!(
                index.keyword("quartz", &other, 5).await.unwrap(),
                vec![("member-8".into(), 8)]
            );
            lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
                .await
                .unwrap();
            assert_eq!(
                index.keyword("quartz", &other, 5).await.unwrap(),
                vec![("member-8".into(), 8)]
            );
            assert_eq!(
                SCOPE_LOOKUPS.with(std::cell::Cell::get),
                1,
                "only the new scope segment needs a lookup"
            );
        })
        .await;
    drop(index);
    store.close().await.unwrap();
}

tokio::task_local! {
    pub(super) static TAIL_SCANS: std::cell::Cell<usize>;
}

tokio::task_local! {
    pub(super) static SCOPE_LOOKUPS: std::cell::Cell<usize>;
}

#[tokio::test]
async fn single_term_reuses_only_complete_paired_scope_intersections() {
    use lance::index::DatasetIndexExt;

    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let own = scope();
    let foreign = Scope {
        project: Some("private".into()),
        ..scope()
    };
    // Two fragments per segment. Only the first segment contains both scopes.
    for (start, scope) in [(0, &own), (2, &foreign), (4, &own), (6, &own)] {
        let rows = start..start + 2;
        let texts = rows.clone().map(|n| match n {
            4 => "spruce spruce cedar cedar".into(),
            7 => "cedar".into(),
            _ => format!("spruce{}", " cedar".repeat(n as usize)),
        });
        append_lexical_texts(&index, rows, scope, texts).await;
    }
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    let search = async |scope: &Scope, limit, lookups: usize| {
        SCOPE_LOOKUPS
            .scope(std::cell::Cell::new(0), async {
                let hits = index.keyword("spruce", scope, limit).await.unwrap();
                assert_eq!(SCOPE_LOOKUPS.with(std::cell::Cell::get), lookups);
                hits
            })
            .await
    };
    let native = async || {
        let mut cold = Index::open(&config, &store).await.unwrap();
        Arc::get_mut(&mut cold.owner).unwrap().term_rows = LanceCache::no_cache();
        cold.keyword("spruce", &own, 7).await.unwrap()
    };
    assert_eq!(search(&own, 1, 2).await[0].1, 0);
    let all = search(&own, 7, 0).await;
    assert_eq!(all.len(), 5);
    assert_eq!(all, native().await);
    let cedar = index.keyword("cedar", &own, 7).await.unwrap();
    assert!(cedar.iter().any(|(_, rev)| *rev == 7));
    assert_eq!(search(&foreign, 1, 2).await[0].1, 2);
    assert_eq!(
        search(&foreign, 2, 0).await,
        [("member-2".into(), 2), ("member-3".into(), 3)]
    );
    assert_eq!(search(&own, 8, 2).await, all);
    assert_eq!(search(&own, 9, 0).await, all);
    index.owner.term_rows.clear().await;
    assert_eq!(search(&own, 10, 2).await, all);

    // Increasing the corpus mean length reverses the order of rows 0 and 4.
    let tail = [format!("spruce{}", " cedar".repeat(80)), "alder".into()];
    append_lexical_texts(&index, 8..10, &own, tail.into_iter()).await;
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    let added = search(&own, 7, 1).await;
    assert_eq!(added[0].1, 4);
    assert_eq!(added, native().await);
    index.table.delete("revision = 4").await.unwrap();
    let live = search(&own, 7, 0).await;
    assert!(!live.contains(&added[0]));
    assert_eq!(live, native().await);

    // An empty scope never needs the FTS reader, even on a cold cache.
    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    let root = fixture
        .0
        .join("data/search")
        .join(format!("{}.lance/_indices", index.table.name()));
    for s in dataset.load_indices_by_name("body_idx").await.unwrap() {
        std::fs::rename(
            root.join(s.uuid.to_string()),
            root.join(format!("{}.away", s.uuid)),
        )
        .unwrap();
    }
    let cold = Index::open(&config, &store).await.unwrap();
    let absent = Scope {
        project: Some("absent".into()),
        ..scope()
    };
    assert!(cold.keyword("spruce", &absent, 7).await.unwrap().is_empty());
    assert_eq!(
        cold.keyword("spruce", &own, 7).await.unwrap_err().code,
        "INDEX_IO"
    );
    drop(cold);
    drop(index);
    store.close().await.unwrap();
}

async fn count_tail_scans<T>(query: impl Future<Output = T>) -> (T, usize) {
    TAIL_SCANS
        .scope(std::cell::Cell::new(0), async {
            (query.await, TAIL_SCANS.with(std::cell::Cell::get))
        })
        .await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn long_keyword_rescore_opens_each_partition_document_file_once() {
    use lance::index::DatasetIndexExt;

    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let own = scope();
    let key = hash(&serde_json::to_vec(&own).unwrap());
    for rows in [0..512u64, 512..1024] {
        let texts = rows.clone().map(|row| {
            let mut text = match row % 512 {
                0 => "alder",
                1..=5 => "maple spruce",
                _ => "maple",
            }
            .to_owned();
            // Force multiple partitions within each 512-row segment.
            for n in 0..40 {
                text.push(' ');
                text.push_str(&hash(&(row * 40 + n).to_le_bytes())[..24]);
            }
            text
        });
        append_lexical_texts(&index, rows, &own, texts).await;
    }
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    // Warm the detached term IDs, then change the limit to force fresh scoring.
    let query = format!("maple {}", "spruce ".repeat(16));
    let warm = keyword::segmented(&index, &query, &key, 20)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(warm.len(), 20);

    let dataset = index.table.dataset().unwrap().get().await.unwrap();
    // Evict file metadata and row IDs, keeping detached term IDs warm.
    dataset.session().file_metadata_cache().clear().await;
    let segments = dataset.load_indices_by_name("body_idx").await.unwrap();
    assert_eq!(segments.len(), 2);
    let root = fixture
        .0
        .join("data/search")
        .join(format!("{}.lance/_indices", index.table.name()));
    let mut readers = Vec::new();
    for segment in segments {
        let before = readers.len();
        for file in std::fs::read_dir(root.join(segment.uuid.to_string())).unwrap() {
            let file = file.unwrap();
            let name = file.file_name();
            if name.as_encoded_bytes().ends_with(b"_docs.lance") {
                // Readers within a segment may overlap. Count each file separately.
                readers.push((name, reader_counts(vec![file.path()])));
            }
        }
        assert!((2..=16).contains(&(readers.len() - before)));
    }
    let got = keyword::segmented(&index, &query, &key, 21)
        .await
        .unwrap()
        .unwrap();
    for (name, counts) in readers {
        assert_eq!(counts(), (1, 1, 1), "{name:?}");
    }
    assert_eq!(got.len(), 21);
    assert_native_bm25(&index, &query, &key, &got).await;
    drop(index);
    store.close().await.unwrap();
}

#[tokio::test]
async fn cold_scoped_keyword_matches_native_global_bm25_across_segments() {
    let fixture = Fixture::new();
    let config = fixture.config();
    let store = Storage::open(&config).await.unwrap();
    let index = Index::open(&config, &store).await.unwrap();
    let own = scope();
    let foreign = Scope {
        project: Some("private".into()),
        ..scope()
    };
    let query = "maple spruce";
    for group in 0..6u64 {
        let range = group * 512..(group + 1) * 512;
        let texts = range.clone().map(|row| {
            let mut text = match row % 512 {
                0..=5 => format!(
                    "{} {}",
                    "maple ".repeat(1 + group as usize),
                    "spruce ".repeat(6 - group as usize)
                ),
                6..=9 => "spruce".into(),
                _ if group.is_multiple_of(2) => "maple meadow".into(),
                _ => "ordinary meadow".into(),
            };
            // Small dictionaries fit into Lance's cached file footer.
            for n in 0..8 {
                text.push(' ');
                text.push_str(&hash(&(row * 8 + n).to_le_bytes())[..24]);
            }
            text
        });
        append_lexical_texts(
            &index,
            range,
            if group == 2 { &foreign } else { &own },
            texts,
        )
        .await;
    }
    lexical::ensure_indexes(&index.table, 1, true, true, &|| Ok(()))
        .await
        .unwrap();
    assert_eq!(
        index
            .table
            .index_stats("body_idx")
            .await
            .unwrap()
            .unwrap()
            .num_indices,
        Some(6)
    );
    index.table.delete("revision = 0").await.unwrap();
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    let key = hash(&serde_json::to_vec(&own).unwrap());
    // Force the bounded path even if a future eligibility change would send this fixture to the scanner.
    #[cfg(target_os = "linux")]
    let verify_readers = watch_body_readers(&index, &fixture.0, b"_invert.lance").await;
    #[cfg(target_os = "linux")]
    let dictionaries = watch_body_readers(&index, &fixture.0, b"_tokens.lance").await;
    let got = keyword::segmented(&index, query, &key, 20)
        .await
        .unwrap()
        .unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(
        verify_readers(),
        11,
        "six statistics readers and five in-scope scoring readers"
    );
    #[cfg(target_os = "linux")]
    assert_eq!(dictionaries(), 6, "read each term dictionary once");
    #[cfg(target_os = "linux")]
    let repeat = watch_body_readers(&index, &fixture.0, b"_invert.lance").await;
    assert_eq!(index.keyword(query, &own, 20).await.unwrap(), got);
    #[cfg(target_os = "linux")]
    assert_eq!(repeat(), 0, "same snapshot reopened postings");
    let wrapper = index.table.dataset().unwrap();
    let saved = wrapper.get().await.unwrap();
    index
        .maintain_tables(None, false, &|| Ok(()))
        .await
        .unwrap();
    let maintained = wrapper.get().await.unwrap();
    assert_eq!(saved.version().version, maintained.version().version);
    assert!(
        Arc::ptr_eq(&saved, &maintained),
        "no-op maintenance replaced the snapshot"
    );
    #[cfg(target_os = "linux")]
    let unchanged = watch_body_readers(&index, &fixture.0, b"_invert.lance").await;
    assert_eq!(index.keyword(query, &own, 20).await.unwrap(), got);
    #[cfg(target_os = "linux")]
    assert_eq!(unchanged(), 0, "no-op maintenance reopened postings");
    wrapper.update((*saved).clone());
    #[cfg(target_os = "linux")]
    let replacement = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    assert_eq!(index.keyword(query, &own, 20).await.unwrap(), got);
    #[cfg(target_os = "linux")]
    assert_eq!(
        replacement(),
        (5, 5, 6),
        "a new snapshot must rescore only the five matching segments"
    );
    #[cfg(target_os = "linux")]
    let switched_readers = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let switched = index.keyword(query, &foreign, 20).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(switched_readers(), (1, 1, 6));
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    #[cfg(target_os = "linux")]
    let verify_readers = watch_body_readers(&index, &fixture.0, b"_invert.lance").await;
    let foreign_hits = index.keyword(query, &foreign, 20).await.unwrap();
    assert_eq!(switched, foreign_hits);
    #[cfg(target_os = "linux")]
    assert_eq!(
        verify_readers(),
        7,
        "six statistics readers and one in-scope scoring reader"
    );
    assert!(!foreign_hits.is_empty() && foreign_hits.iter().all(|r| !got.contains(r)));
    assert_eq!(index.keyword(query, &own, 2).await.unwrap().len(), 2);
    assert_eq!(got.len(), 20);
    assert_native_bm25(&index, query, &key, &got).await;
    // Reading the scope tree and native postings must not consume the term cache.
    assert_eq!(index.owner.term_rows.size_bytes().await, 0);
    // A new limit must rescore the same physical rows without reopening postings.
    let single = index.keyword("spruce", &own, 20).await.unwrap();
    assert_eq!(single.len(), 20);
    assert!(index.owner.term_rows.size_bytes().await > 0);
    #[cfg(target_os = "linux")]
    let counted = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let wider = index.keyword("spruce", &own, 21).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(
        counted(),
        (0, 0, 6),
        "the five matching segments already have complete term rows"
    );
    assert_eq!(wider.len(), 21);
    assert_native_bm25(&index, "spruce", &key, &wider).await;
    // The first sorted term is absent. Reuse the counts across order and multiplicity
    // changes, but score the new token sequence with its own limit.
    let initial = index
        .keyword("absent maple spruce", &own, 20)
        .await
        .unwrap();
    assert_eq!(initial.len(), 20);
    let reordered = "spruce absent maple spruce";
    #[cfg(target_os = "linux")]
    let counted = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let repeated = index.keyword(reordered, &own, 21).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(counted(), (5, 5, 6));
    assert_eq!(repeated.len(), 21);
    assert_native_bm25(&index, reordered, &key, &repeated).await;
    // The native sparse lookup limit counts repeated tokens too.
    let oversized = format!("absent maple {}", "spruce ".repeat(15));
    #[cfg(target_os = "linux")]
    let fallback = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let large = index.keyword(&oversized, &own, 21).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(fallback(), (5, 5, 6), "reuse counts when ordered IDs miss");
    assert_eq!(large.len(), 21);
    assert_native_bm25(&index, &oversized, &key, &large).await;
    let changed_order = format!("{}maple absent", "spruce ".repeat(15));
    // Same frequencies, different positions. The first lookup still needs the dictionaries.
    #[cfg(target_os = "linux")]
    let order = body_reader_counts(&index, &fixture.0, b"_tokens.lance").await;
    let changed = index.keyword(&changed_order, &own, 20).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(order(), (5, 5, 6));
    assert_eq!(changed.len(), 20);
    assert_native_bm25(&index, &changed_order, &key, &changed).await;
    let outside = index.keyword(&oversized, &foreign, 20).await.unwrap();
    assert_eq!(outside.len(), 20);
    assert!(outside.iter().all(|(_, rev)| rev / 512 == 2));
    let wrapper = index.table.dataset().unwrap();
    let saved = wrapper.get().await.unwrap();
    wrapper.update((*saved).clone());
    #[cfg(target_os = "linux")]
    let dicts = body_reader_counts(&index, &fixture.0, b"_tokens.lance").await;
    #[cfg(target_os = "linux")]
    let postings = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let again = index.keyword(&oversized, &own, 22).await.unwrap();
    #[cfg(target_os = "linux")]
    {
        assert_eq!(dicts(), (0, 0, 6));
        assert_eq!(postings(), (5, 5, 6));
    }
    assert_eq!(again.len(), 22);
    assert_native_bm25(&index, &oversized, &key, &again).await;
    let other = index.keyword("spruce", &foreign, 20).await.unwrap();
    assert_eq!(other.len(), 10);
    assert!(other.iter().all(|(_, rev)| rev / 512 == 2));
    assert!(
        index
            .keyword("unknownword", &own, 20)
            .await
            .unwrap()
            .is_empty()
    );
    let none = Scope {
        project: Some("empty".into()),
        ..scope()
    };
    assert!(index.keyword(query, &none, 20).await.unwrap().is_empty());
    // These two wide queries share the statistics key, but not the ranking key.
    let prior = index.keyword(&changed_order, &own, 61).await.unwrap();
    assert_eq!(prior.len(), 61);
    append_lexical_texts(
        &index,
        3072..3073,
        &own,
        ["unindexedtoken".into()].into_iter(),
    )
    .await;
    #[cfg(target_os = "linux")]
    let readers = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let ordered = index.keyword(&oversized, &own, 61).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(readers(), (5, 5, 6), "reused scores across token orders");
    assert_native_bm25(&index, &oversized, &key, &ordered).await;
    drop(index);
    let index = Index::open(&config, &store).await.unwrap();
    #[cfg(target_os = "linux")]
    let verify_readers = watch_body_readers(&index, &fixture.0, b"_invert.lance").await;
    assert_eq!(
        keyword::segmented(&index, "unindexedtoken", &key, 5)
            .await
            .unwrap()
            .expect("bounded mixed search"),
        vec![("member-3072".into(), 3072)]
    );
    #[cfg(target_os = "linux")]
    assert!(verify_readers() > 0);
    let before_tail = index.keyword(&oversized, &own, 65).await.unwrap();
    let range = 3073..3230;
    let texts = range.clone().map(|n| {
        let text = match n % 5 {
            0 => "maple spruce spruce spruce",
            1 => "spruce spruce spruce spruce spruce spruce spruce",
            _ if n == 3229 => "lasttailword",
            _ => "alder",
        };
        // Vary document length within each group so the top 20 spans distinct native scores.
        format!("{text}{}", " alder".repeat((n / 5 % 4) as usize))
    });
    append_lexical_texts(&index, range, &own, texts).await;
    #[cfg(target_os = "linux")]
    let readers = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let with_tail = index.keyword(&oversized, &own, 65).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(readers(), (0, 0, 6), "rescored an unchanged indexed prefix");
    assert!(with_tail.iter().any(|(_, rev)| *rev >= 3073));
    let removed = with_tail
        .iter()
        .find(|row| before_tail.contains(row))
        .unwrap();
    let cold = Index::open(&config, &store).await.unwrap();
    assert_eq!(cold.keyword(&oversized, &own, 65).await.unwrap(), with_tail);
    drop(cold);
    append_lexical_texts(
        &index,
        3230..3240,
        &foreign,
        (3230..3240).map(|_| "spruce unindexedtoken".into()),
    )
    .await;
    index
        .table
        .delete(&format!(
            "revision = 3073 OR revision = 3081 OR revision = {}",
            removed.1
        ))
        .await
        .unwrap();
    #[cfg(target_os = "linux")]
    let readers = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let fresh = index.keyword(&oversized, &own, 65).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(readers(), (5, 5, 6), "ignored a changed deletion mask");
    assert!(!fresh.contains(removed));
    let cold = Index::open(&config, &store).await.unwrap();
    assert_eq!(cold.keyword(&oversized, &own, 65).await.unwrap(), fresh);
    drop(cold);
    #[cfg(target_os = "linux")]
    let tail_reads = {
        let dataset = index.table.dataset().unwrap().get().await.unwrap();
        let tail = dataset
            .iter_fragments()
            .find(|f| f.physical_rows == Some(3230 - 3073))
            .unwrap();
        let path = fixture
            .0
            .join("data/search")
            .join(format!("{}.lance/data", index.table.name()))
            .join(&tail.files[0].path);
        reader_counts(vec![path])
    };
    let (indexed, scans) = count_tail_scans(keyword::segmented(&index, "meadow", &key, 20)).await;
    let indexed = indexed.unwrap().unwrap();
    assert_eq!(indexed.len(), 20);
    assert!(indexed.iter().all(|(_, rev)| *rev < 3072));
    assert_eq!(scans, 1, "rescanned an unmatched tail");
    // A filtered scan can open the same data file multiple times.
    #[cfg(target_os = "linux")]
    assert!(matches!(tail_reads(), (1.., 1, 1)));
    assert_eq!(
        index.keyword("lasttailword", &own, 5).await.unwrap(),
        vec![("member-3229".into(), 3229)]
    );
    let (mixed, scans) = count_tail_scans(keyword::segmented(&index, query, &key, 65)).await;
    let mixed = mixed.unwrap().unwrap();
    assert_eq!(scans, 2, "expected statistics and scoring passes");
    assert!(mixed.iter().any(|(_, r)| *r >= 3073));
    assert!(mixed.iter().any(|(_, r)| *r < 3072));
    assert!(
        mixed
            .iter()
            .all(|(_, r)| *r < 3230 && ![3073, 3081].contains(r))
    );
    assert_native_bm25(&index, query, &key, &mixed).await;
    assert_eq!(
        index.keyword("unindexedtoken", &own, 5).await.unwrap(),
        vec![("member-3072".into(), 3072)]
    );
    // Simulate independently published columns. Postings now cover the new rows,
    // while their scope values are still present only in the data fragments.
    {
        use lance::index::{DatasetIndexExt, DatasetIndexInternalExt};
        let wrapper = index.table.dataset().unwrap();
        let mut dataset = (*wrapper.get().await.unwrap()).clone();
        let fragments = dataset
            .unindexed_fragments("body_idx")
            .await
            .unwrap()
            .iter()
            .map(|f| u32::try_from(f.id).unwrap())
            .collect();
        let old = dataset.load_indices_by_name("body_idx").await.unwrap();
        let details = old[0]
            .index_details
            .as_ref()
            .unwrap()
            .to_msg::<lance_index::pbold::InvertedIndexDetails>()
            .unwrap();
        let params = FtsIndexBuilder::try_from(&details).unwrap().num_workers(1);
        let segment = dataset
            .create_index_builder(&["body"], lance_index::IndexType::Inverted, &params)
            .name("body_idx".to_owned())
            .replace(true)
            .fragments(fragments)
            .execute_uncommitted()
            .await
            .unwrap();
        dataset
            .commit_existing_index_segments("body_idx", "body", vec![segment])
            .await
            .unwrap();
        wrapper.update(dataset);
    }
    assert_eq!(
        index
            .table
            .index_stats("body_idx")
            .await
            .unwrap()
            .unwrap()
            .num_unindexed_rows,
        0
    );
    assert!(
        index
            .table
            .index_stats("scope_idx")
            .await
            .unwrap()
            .unwrap()
            .num_unindexed_rows
            > 0
    );
    assert_eq!(
        keyword::segmented(&index, "unindexedtoken", &key, 5)
            .await
            .unwrap()
            .unwrap(),
        vec![("member-3072".into(), 3072)]
    );
    let previous = index.keyword(query, &own, 20).await.unwrap();
    let retracted = &previous[0];
    index
        .table
        .delete(&format!("revision = {}", retracted.1))
        .await
        .unwrap();
    #[cfg(target_os = "linux")]
    let after_delete = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let current = index.keyword(query, &own, 20).await.unwrap();
    #[cfg(target_os = "linux")]
    {
        // The small tail can be scored from cached pages without an OS open.
        let (opens, visited, total) = after_delete();
        assert_eq!((opens, total), (visited, 7));
        assert!((5..=6).contains(&visited));
    }
    assert_eq!(current.len(), 20);
    assert!(current.iter().any(|(_, rev)| *rev >= 3072));
    assert!(!current.contains(retracted));
    assert_native_bm25(&index, query, &key, &current).await;
    let warm = index.keyword("spruce", &own, 20).await.unwrap();
    index
        .table
        .delete(&format!("revision = {}", warm[0].1))
        .await
        .unwrap();
    #[cfg(target_os = "linux")]
    let after_delete = body_reader_counts(&index, &fixture.0, b"_invert.lance").await;
    let rescored = index.keyword("spruce", &own, 20).await.unwrap();
    #[cfg(target_os = "linux")]
    assert_eq!(
        after_delete(),
        (0, 0, 7),
        "reopened immutable postings after deletion"
    );
    assert_eq!(rescored.len(), 20);
    assert!(!rescored.contains(&warm[0]));
    assert_native_bm25(&index, "spruce", &key, &rescored).await;
    for native in [false, true] {
        let mut cold = Index::open(&config, &store).await.unwrap();
        if native {
            Arc::get_mut(&mut cold.owner).unwrap().term_rows = LanceCache::no_cache();
        }
        assert_eq!(
            cold.keyword("spruce", &own, 20).await.unwrap(),
            rescored,
            "cold search must retain the same ordered IDs at the cutoff (native={native})"
        );
    }
    // A legacy table without scope index details keeps the normal native query path.
    index.table.drop_index("scope_idx").await.unwrap();
    assert!(
        keyword::segmented(&index, "unindexedtoken", &key, 5)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        index.keyword("unindexedtoken", &own, 5).await.unwrap(),
        vec![("member-3072".into(), 3072)]
    );
    drop(index);
    store.close().await.unwrap();
}

async fn assert_native_bm25(index: &Index, query: &str, key: &str, got: &[(String, u64)]) {
    let mut oracle = index
        .table
        .query()
        .only_if(format!("scope = '{key}'"))
        .select(Select::Columns(vec!["revision".into(), "_score".into()]))
        .full_text_search(
            lance_index::scalar::FullTextSearchQuery::new(query.into())
                .with_column("body".into())
                .unwrap(),
        )
        .limit(4096)
        .execute()
        .await
        .unwrap();
    let mut ranked = Vec::new();
    let mut scores = std::collections::HashMap::new();
    while let Some(batch) = oracle.try_next().await.unwrap() {
        let rev = batch
            .column_by_name("revision")
            .unwrap()
            .as_any()
            .downcast_ref::<UInt64Array>()
            .unwrap();
        let score = batch
            .column_by_name("_score")
            .unwrap()
            .as_any()
            .downcast_ref::<arrow_array::Float32Array>()
            .unwrap();
        for i in 0..batch.num_rows() {
            ranked.push(score.value(i).to_bits());
            scores.insert(rev.value(i), score.value(i).to_bits());
        }
    }
    assert!(ranked.len() > got.len() && ranked[0] != ranked[got.len() - 1]);
    assert!(!scores.contains_key(&0));
    assert!(scores.keys().all(|r| r / 512 != 2));
    let actual: Vec<_> = got
        .iter()
        .map(|(id, rev)| {
            assert_eq!(id, &format!("member-{rev}"));
            scores[rev]
        })
        .collect();
    assert_eq!(
        actual,
        ranked[..got.len()],
        "native BM25 score and order, including ties"
    );
}
