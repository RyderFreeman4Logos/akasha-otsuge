use super::*;
use std::path::{Path, PathBuf};

struct Fixture(PathBuf);
impl Drop for Fixture {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).unwrap();
    }
}
fn config(root: &Path) -> crate::config::ResolvedConfig {
    crate::config::resolve(
        "",
        None,
        "",
        &crate::config::Paths {
            data_dir: root.join("data"),
            socket_path: root.join("run/socket"),
        },
    )
    .unwrap()
}
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
}
fn scope() -> Scope {
    Scope {
        user: "operator".into(),
        project: None,
        branch_or_version: None,
        session: None,
    }
}
fn context() -> ReadContext {
    ReadContext::from_verified_binding("operator", "fixture-control", "fixture-control").unwrap()
}
fn policy() -> Policy {
    Policy {
        revision: "controlled-review".into(),
        config_generation: 1,
        mode: ReviewMode::Manual,
        scope: scope(),
        adopt_explicit_decisions: false,
    }
}

async fn seed(store: &Storage) -> ReviewDecision {
    let domain = Domain::new(store);
    domain
        .set_read_grant("grant", "operator", Some(&scope()), None, 1)
        .await
        .unwrap();
    let ingress = Ingress::tool("compiler", "controlled-fixture", scope()).unwrap();
    let original = SourceDraft {
        event_id: "original".into(),
        scope: scope(),
        text: "The controlled build passed".into(),
        reported_role: None,
        event_time_ms: None,
        observed_time_ms: 1,
    };
    let source = domain
        .record_source("source", &original, &ingress, 1)
        .await
        .unwrap();
    domain
        .propose(
            &MemoryWrite {
                request_id: "proposal".into(),
                memory_id: "memory".into(),
                expected_revision: None,
                draft: MemoryDraft {
                    kind: MemoryKind::Fact,
                    scope: scope(),
                    claim: original.text.clone(),
                    rationale: "build receipt".into(),
                    conditions: vec![],
                    assumptions: vec![],
                    source_spans: vec![SourceSpan {
                        event_id: original.event_id,
                        revision: source.commit_seq,
                        content_sha256: hash(original.text.as_bytes()),
                        start: 0,
                        end: original.text.len(),
                    }],
                    valid_from_ms: None,
                    valid_until_ms: None,
                },
            },
            &ingress,
            &policy(),
        )
        .await
        .unwrap();
    let page = domain
        .review_list(&context(), &scope(), None)
        .await
        .unwrap();
    ReviewDecision {
        id: page.items[0].id.clone(),
        expected_revision: page.items[0].revision,
        action: ReviewAction::Approve,
        draft: None,
        reason: "Synthetic exact operator decision".into(),
    }
}

#[tokio::test]
async fn state_pages_reuse_the_live_grant_head_and_recheck_local_authority() {
    let root = std::env::temp_dir().join(format!("akasha-state-grant-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let source = config(&root.join("source"));
    let target = config(&root);
    let archive = root.join("archive");
    let store = Storage::open(&source).await.unwrap();
    let scope = scope();
    let imported = Domain::new(&store)
        .set_read_grant("grant", "operator", Some(&scope), None, 1)
        .await
        .unwrap()
        .commit_seq;
    store.close().await.unwrap();
    Storage::export_archive(&source, &archive).await.unwrap();
    Storage::import_archive(&target, &archive).await.unwrap();

    let store = Storage::open(&target).await.unwrap();
    let domain = Domain::new(&store);
    let reader = context();
    let budget = PageBudget {
        limit: 1,
        max_bytes: 1024,
    };
    let state = |at| domain.state(&reader, &scope, at, None, budget);
    // Missing memory and adoption heads cannot contribute to the grant hit count.
    let get = || domain.get(&reader, "missing", None);
    let ranked = || {
        domain.visit_ranked(&reader, std::iter::once(("missing".into(), 1)), |_| {
            panic!("unexpected memory")
        })
    };
    let check_busy = || {
        store.serialized_read(|| Ok(domain.permission(&reader, Some(&scope)).map_err(|e| e.code)))
    };
    assert_eq!(check_busy().await.unwrap(), Err("READ_DENIED"));
    for _ in 0..2 {
        assert_eq!(state(imported).await.unwrap_err().code, "READ_DENIED");
        assert_eq!(get().await.unwrap_err().code, "READ_DENIED");
        assert_eq!(ranked().await.unwrap_err().code, "READ_DENIED");
    }
    let local = domain
        .set_read_grant("local", "operator", Some(&scope), Some(imported), 1)
        .await
        .unwrap()
        .commit_seq;
    assert_eq!(check_busy().await.unwrap(), Ok(local));
    use crate::storage::crash_tests::TRANSACTION_BEGINS;
    TRANSACTION_BEGINS
        .scope(Default::default(), async {
            let count = || TRANSACTION_BEGINS.with(|v| v.replace(0));
            let page = state(imported).await.unwrap();
            assert_eq!((page.read_seq, page.validated_at_seq), (imported, local));
            let hits = store.head_hits().await;
            let cold = count();
            assert_eq!(state(imported).await.unwrap(), page);
            let history = count();
            assert_eq!(store.head_hits().await, hits + 1);
            assert_eq!(get().await.unwrap().data, MemoryState::Absent);
            let current = count();
            assert_eq!(store.head_hits().await, hits + 2);
            ranked().await.unwrap();
            assert_eq!(store.head_hits().await, hits + 3);
            assert_eq!([cold, history, current, count()], [1; 4]);
        })
        .await;
    let unrelated = domain
        .set_read_grant("another", "reader", Some(&scope), None, 1)
        .await
        .unwrap()
        .commit_seq;
    let hits = store.head_hits().await;
    let page = state(imported).await.unwrap();
    assert_eq!(
        (page.read_seq, page.validated_at_seq),
        (imported, unrelated)
    );
    assert_eq!(store.head_hits().await, hits + 1);
    for at in [unrelated + 1, i64::MAX as u64, u64::MAX] {
        assert_eq!(state(at).await.unwrap_err().code, "INVALID_READ_POINT");
        assert_eq!(
            domain
                .get(&reader, "missing", Some(at))
                .await
                .unwrap_err()
                .code,
            "INVALID_READ_POINT"
        );
    }
    domain
        .set_read_grant("revoke", "operator", None, Some(local), 1)
        .await
        .unwrap();
    assert_eq!(check_busy().await.unwrap(), Err("READ_DENIED"));
    assert_eq!(state(imported).await.unwrap_err().code, "READ_DENIED");
    assert_eq!(state(u64::MAX).await.unwrap_err().code, "READ_DENIED");
    assert_eq!(get().await.unwrap_err().code, "READ_DENIED");
    assert_eq!(ranked().await.unwrap_err().code, "READ_DENIED");
    store.close().await.unwrap();
}

#[tokio::test]
async fn rule_selection_reads_one_grant_then_rechecks_each_allowed_scope() {
    use futures::FutureExt;
    use history::GRANT_READS;
    let root = std::env::temp_dir().join(format!("akasha-rule-grant-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let domain = Domain::new(&store);
    let reader = context();
    let project = Scope {
        project: Some("alpha".into()),
        ..scope()
    };
    let full = Scope {
        branch_or_version: Some("main".into()),
        session: Some("session".into()),
        ..project.clone()
    };
    let at = domain
        .set_read_grant("grant", "operator", Some(&scope()), None, 1)
        .await
        .unwrap()
        .commit_seq;
    let rules = || domain.applicable_rules(&reader, &full, at, 0, 8);
    let reads = || GRANT_READS.with(|n| n.replace(0));
    GRANT_READS
        .scope(std::cell::Cell::new(0), async {
            // A branch requires a project, so only six of the eight scopes are valid.
            assert_eq!(rules().await.unwrap(), (vec![], true));
            assert_eq!(reads(), 1 + 6);
            let narrow = domain
                .set_read_grant("narrow", "operator", Some(&project), Some(at), 1)
                .await
                .unwrap()
                .commit_seq;
            assert_eq!(rules().await.unwrap(), (vec![], true));
            assert_eq!(reads(), 1 + 4);
            domain
                .applicable_rules(&reader, &project, at, 0, 8)
                .await
                .unwrap();
            assert_eq!(reads(), 1 + 1);

            // Queue revocation between scope selection and the first page.
            let mut visit = std::pin::pin!(rules());
            let mut revoke =
                std::pin::pin!(domain.set_read_grant("revoke", "operator", None, Some(narrow), 1));
            store
                .serialized_read(|| {
                    assert!(visit.as_mut().now_or_never().is_none());
                    assert!(revoke.as_mut().now_or_never().is_none());
                    Ok(())
                })
                .await
                .unwrap();
            let (result, changed) = tokio::join!(visit, revoke);
            changed.unwrap();
            assert_eq!(result.unwrap_err().code, "READ_DENIED");
            assert_eq!(reads(), 2);
            assert_eq!(rules().await.unwrap_err().code, "READ_DENIED");
            assert_eq!(reads(), 1);
        })
        .await;
    store.close().await.unwrap();
}

#[tokio::test]
async fn rule_prefix_rechecks_grants_versions_and_time_without_skipping_state() {
    use history::SCOPE_VISITS;
    let root = std::env::temp_dir().join(format!("akasha-rule-prefix-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let domain = Domain::new(&store);
    let reader = context();
    let approve = async |request: &str, decision: ReviewDecision| {
        let preview = domain
            .preview_decision(&reader, request, &decision, &policy())
            .await
            .unwrap();
        domain
            .apply_decision(
                &reader,
                request,
                &decision,
                &preview.preview_sha256,
                "fixture-operator",
                &policy(),
            )
            .await
            .unwrap();
        store.sequence().unwrap()
    };
    let at = approve("fact", seed(&store).await).await;
    let scan = async |at, now, limit| {
        SCOPE_VISITS
            .scope(std::cell::Cell::new(0), async {
                let (items, complete) = domain
                    .applicable_rules(&reader, &scope(), at, now, limit)
                    .await
                    .unwrap();
                assert!(complete);
                (items.len(), SCOPE_VISITS.with(std::cell::Cell::get))
            })
            .await
    };
    assert_eq!(scan(at, 0, 8).await, (0, 1));
    let other = domain
        .set_read_grant("other", "other", Some(&scope()), None, 1)
        .await
        .unwrap()
        .commit_seq;
    assert_eq!(scan(other, 0, 8).await, (0, 0));
    assert_eq!(scan(other, 0, 1).await, (0, 1));
    let budget = PageBudget {
        limit: 1,
        max_bytes: 256 * 1024,
    };
    assert_eq!(
        domain
            .state(&reader, &scope(), other, None, budget)
            .await
            .unwrap()
            .data
            .items
            .len(),
        1
    );
    let grant = store.receipt("grant").unwrap().unwrap().commit_seq;
    let revoked = domain
        .set_read_grant("revoke", "operator", None, Some(grant), 1)
        .await
        .unwrap();
    assert_eq!(
        domain
            .applicable_rules(&reader, &scope(), other, 0, 1)
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    domain
        .set_read_grant(
            "renew",
            "operator",
            Some(&scope()),
            Some(revoked.commit_seq),
            1,
        )
        .await
        .unwrap();

    let mut draft = domain.memory("memory").unwrap().unwrap().record.draft;
    draft.kind = MemoryKind::Preference;
    draft.valid_from_ms = Some(1000);
    draft.valid_until_ms = Some(2000);
    let open = domain
        .propose(
            &MemoryWrite {
                request_id: "propose-preference".into(),
                memory_id: "preference".into(),
                expected_revision: None,
                draft,
            },
            &Ingress::tool("compiler", "controlled-fixture", scope()).unwrap(),
            &policy(),
        )
        .await
        .unwrap();
    assert_eq!(scan(open.commit_seq, 0, 8).await, (0, 1));
    assert_eq!(scan(open.commit_seq, 0, 8).await, (0, 0));
    let review = domain
        .review_list(&reader, &scope(), None)
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.revision == open.commit_seq)
        .unwrap();
    let changed = approve(
        "preference",
        ReviewDecision {
            id: review.id,
            expected_revision: review.revision,
            action: ReviewAction::Approve,
            draft: None,
            reason: "confirmed preference".into(),
        },
    )
    .await;
    // An old page must not repopulate the current prefix after invalidation.
    assert_eq!(scan(at, 0, 8).await.0, 0);
    assert_eq!(scan(changed, 0, 8).await, (0, 2));
    assert_eq!(scan(changed, 1000, 8).await, (1, 2));
    assert_eq!(scan(changed, 2000, 8).await, (0, 2));
    assert_eq!(scan(changed, 1999, 8).await, (1, 2));
    store.close().await.unwrap();
}

#[tokio::test]
async fn rule_free_page_reuses_the_byte_limited_prefix_without_claiming_completion() {
    use history::SCOPE_VISITS;
    let root = std::env::temp_dir().join(format!("akasha-rule-bytes-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    seed(&store).await;
    let domain = Domain::new(&store);
    let reader = context();
    let ingress = Ingress::tool("compiler", "controlled-fixture", scope()).unwrap();
    let automatic = Policy {
        mode: ReviewMode::Automatic,
        ..policy()
    };
    let mut draft = domain.memory("memory").unwrap().unwrap().record.draft;
    draft.claim = "x".repeat(24 * 1024);
    for i in 0..12 {
        let write = MemoryWrite {
            request_id: format!("propose-{i}"),
            memory_id: format!("fact-{i}"),
            expected_revision: None,
            draft: draft.clone(),
        };
        domain.propose(&write, &ingress, &automatic).await.unwrap();
    }
    let scan = async || {
        SCOPE_VISITS
            .scope(std::cell::Cell::new(0), async {
                let at = store.sequence().unwrap();
                let rules = domain
                    .applicable_rules(&reader, &scope(), at, 0, 100)
                    .await
                    .unwrap();
                assert_eq!(rules, (vec![], false));
                SCOPE_VISITS.with(std::cell::Cell::get)
            })
            .await
    };
    assert!((2..12).contains(&scan().await));
    assert_eq!(scan().await, 0);
    domain
        .set_read_grant("other", "other", Some(&scope()), None, 1)
        .await
        .unwrap();
    assert_eq!(scan().await, 0);
    store.close().await.unwrap();
}

#[tokio::test]
async fn recall_selection_shares_one_snapshot_without_changing_revision_checks() {
    use crate::storage::crash_tests::TRANSACTION_BEGINS;
    let root = std::env::temp_dir().join(format!("akasha-selection-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let domain = Domain::new(&store);
    let reader = context();
    let decision = seed(&store).await;
    let proposed = domain.memory("memory").unwrap().unwrap().revision;
    let preview = domain
        .preview_decision(&reader, "approve", &decision, &policy())
        .await
        .unwrap();
    domain
        .apply_decision(
            &reader,
            "approve",
            &decision,
            &preview.preview_sha256,
            "fixture-operator",
            &policy(),
        )
        .await
        .unwrap();
    let approved = domain.memory("memory").unwrap().unwrap();
    let mut draft = RecallDraft {
        request_id: "empty".into(),
        output: "fixture".into(),
        scope: scope(),
        read_seq: proposed.commit_seq,
        retrieval_mode: RetrievalMode::CurrentState,
        selected: vec![],
        sources: vec![],
        status: RecallStatus::NoHit,
        coverage: Coverage {
            complete: true,
            gaps: vec![],
        },
        truncation: None,
        config_generation: 1,
        index_generation: None,
    };
    let begins = async |draft: &RecallDraft| {
        TRANSACTION_BEGINS
            .scope(std::cell::Cell::new(0), async {
                domain.prepare_recall(&reader, draft).await.unwrap();
                TRANSACTION_BEGINS.with(std::cell::Cell::get)
            })
            .await
    };
    let empty = begins(&draft).await;
    assert!(empty > 0);
    // Current reads validate adoption at publication, even with an older read_seq.
    draft.request_id = "current".into();
    draft.selected.push(approved.revision.clone());
    draft.status = RecallStatus::Found;
    // A cold prepare and replay must not populate the live head cache.
    let hits = store.head_hits().await;
    assert_eq!(begins(&draft).await, empty);
    for _ in 0..2 {
        domain.recall_receipt(&reader, "current").await.unwrap();
    }
    assert_eq!(store.head_hits().await, hits);

    domain.get(&reader, "memory", None).await.unwrap();
    let hits = store.head_hits().await;
    draft.request_id = "warm".into();
    assert_eq!(begins(&draft).await, empty);
    // Selection reuses both the exact memory and its adoption head.
    assert_eq!(store.head_hits().await, hits + 2);
    let hits = store.head_hits().await;

    let error_code = async |draft: &RecallDraft| {
        domain
            .prepare_recall(&reader, draft)
            .await
            .unwrap_err()
            .code
    };
    draft.request_id = "historical".into();
    let mut missing = draft.clone();
    missing.selected[0].key.id = "missing".into();
    assert_eq!(error_code(&missing).await, "REVISION_NOT_FOUND");
    draft.retrieval_mode = RetrievalMode::HistoricalState;
    assert_eq!(error_code(&draft).await, "STALE_RECALL");
    draft.scope.project = Some("other".into());
    assert_eq!(error_code(&draft).await, "SCOPE_DENIED");
    draft.selected[0].commit_seq = u64::MAX;
    assert_eq!(error_code(&draft).await, "REVISION_NOT_FOUND");
    draft.retrieval_mode = RetrievalMode::CurrentState;
    draft.read_seq = store.sequence().unwrap() + 1;
    assert_eq!(error_code(&draft).await, "INVALID_READ_POINT");

    draft.scope = scope();
    draft.retrieval_mode = RetrievalMode::HistoricalState;
    draft.read_seq = proposed.commit_seq;
    draft.selected.clear();
    draft.sources.push(approved.record.approval.unwrap().source);
    assert_eq!(error_code(&draft).await, "STALE_RECALL");
    draft.sources[0].end = usize::MAX;
    assert_eq!(error_code(&draft).await, "INVALID_EVIDENCE");

    draft.read_seq = approved.revision.commit_seq;
    draft.selected = vec![proposed, approved.revision];
    draft.sources = approved.record.draft.source_spans.clone();
    assert_eq!(error_code(&draft).await, "STALE_RECALL");
    // Revision history may include an unadopted proposal and the later approval.
    draft.retrieval_mode = RetrievalMode::RevisionHistory;
    assert_eq!(begins(&draft).await, empty);
    assert_eq!(store.head_hits().await, hits);

    let replay = async |request: &str, check_selected| {
        TRANSACTION_BEGINS
            .scope(std::cell::Cell::new(0), async {
                domain
                    .read_recall_receipt(&reader, request, check_selected)
                    .await
                    .unwrap();
                TRANSACTION_BEGINS.with(std::cell::Cell::get)
            })
            .await
    };
    let baseline = replay("empty", false).await;
    assert_eq!(replay("historical", false).await, baseline);
    // Only the approval matches, not the earlier proposal with the same key.
    assert_eq!(store.head_hits().await, hits + 1);
    let checked = replay("current", true).await;
    // Only the live adoption read point is additional.
    assert_eq!(checked, baseline + 1);
    assert_eq!(
        domain
            .read_recall_receipt(&reader, "historical", true)
            .await
            .unwrap_err()
            .code,
        "STALE_RECALL"
    );

    // A newer pending proposal is the live head, but the receipt still selects the adoption.
    let pending = domain
        .propose(
            &MemoryWrite {
                request_id: "pending".into(),
                memory_id: "memory".into(),
                expected_revision: Some(draft.read_seq),
                draft: approved.record.draft,
            },
            &Ingress::tool("compiler", "controlled-fixture", scope()).unwrap(),
            &policy(),
        )
        .await
        .unwrap();
    let review = domain
        .review_list(&reader, &scope(), None)
        .await
        .unwrap()
        .items
        .into_iter()
        .find(|item| item.proposal_revision == pending.commit_seq)
        .unwrap();
    let evidence = CandidateEvidence {
        review_id: review.id.clone(),
        revision: domain.memory("memory").unwrap().unwrap().revision,
    };
    draft.selected.remove(0);
    draft.retrieval_mode = RetrievalMode::CurrentState;
    TRANSACTION_BEGINS
        .scope(Default::default(), async {
            let count = || TRANSACTION_BEGINS.with(|v| v.replace(0));
            let current = domain.get(&reader, "memory", None).await.unwrap();
            let now = count();
            let historical = domain
                .get(&reader, "memory", Some(draft.read_seq))
                .await
                .unwrap();
            let past = count();
            assert_eq!(current.data, historical.data);
            let MemoryState::Active(ref item) = current.data else {
                panic!("missing adoption")
            };
            assert_eq!(item.memory.revision, draft.selected[0]);
            assert_eq!(
                domain.get(&reader, "memory", Some(0)).await.unwrap().data,
                MemoryState::Absent
            );
            let zero = count();
            assert_eq!(
                domain.get(&reader, "memory", None).await.unwrap().data,
                current.data
            );
            assert_eq!([now, past, zero, count()], [1; 4]);
        })
        .await;
    let hits = store.head_hits().await;
    draft.request_id = "older".into();
    assert_eq!(begins(&draft).await, empty);
    assert_eq!(replay("current", false).await, baseline);
    // The pending proposal changed the memory head alone.
    assert_eq!(store.head_hits().await, hits + 1);
    draft.request_id = "mixed".into();
    domain
        .prepare_consult_recall(&reader, &draft, &[evidence])
        .await
        .unwrap();
    assert_eq!(replay("mixed", false).await, baseline);
    assert_eq!(replay("mixed", true).await, checked);

    let replacement = ReviewDecision {
        id: review.id,
        expected_revision: review.revision,
        ..decision
    };
    let preview = domain
        .preview_decision(&reader, "replace", &replacement, &policy())
        .await
        .unwrap();
    domain
        .apply_decision(
            &reader,
            "replace",
            &replacement,
            &preview.preview_sha256,
            "fixture-operator",
            &policy(),
        )
        .await
        .unwrap();
    // A historical adoption must neither reuse nor replace the cached current adoption.
    let current = domain.get(&reader, "memory", None).await.unwrap();
    let old = domain
        .get(&reader, "memory", Some(draft.read_seq))
        .await
        .unwrap();
    let MemoryState::Active(ref original) = old.data else {
        panic!("missing original adoption")
    };
    assert_eq!(original.memory.revision, draft.selected[0]);
    assert_ne!(current.data, old.data);
    assert_eq!(domain.get(&reader, "memory", None).await.unwrap(), current);
    draft.request_id = "superseded".into();
    assert_eq!(error_code(&draft).await, "STALE_RECALL");
    store.close().await.unwrap();
}

#[tokio::test]
async fn patch_reads_one_live_grant_and_reuses_only_matching_evidence() {
    use history::GRANT_READS;
    use std::cell::Cell;

    async fn reads<T>(spans: usize, operation: impl Future<Output = T>) -> T {
        let measured = async {
            let result = operation.await;
            let counts = (GRANT_READS.with(Cell::get), SPAN_READS.with(Cell::get));
            assert_eq!(counts, (1, spans));
            result
        };
        GRANT_READS
            .scope(Cell::new(0), SPAN_READS.scope(Cell::new(0), measured))
            .await
    }

    let root = std::env::temp_dir().join(format!("akasha-patch-reads-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    seed(&store).await;
    let domain = Domain::new(&store);
    let reader = context();
    let policy = policy();
    let ingress = Ingress::agent(
        "external-editor",
        "fixture-edit",
        scope(),
        Origin::MemoryEdit,
        Generator {
            runner: "fixture".into(),
            model: "controlled".into(),
            prompt_version: "v1".into(),
        },
    )
    .unwrap();
    let memory = domain.memory("memory").unwrap().unwrap();
    let mut draft = memory.record.draft;
    draft.claim = "The controlled build passed on Linux".into();
    let patch = MemoryPatch {
        scope: scope(),
        evidence: draft.source_spans.clone(),
        changes: vec![MemoryEdit {
            memory_id: "memory".into(),
            expected_revision: memory.revision.commit_seq,
            draft,
        }],
        reason: "Narrow the claim".into(),
        expires_at_ms: 2,
    };
    let apply = || domain.apply_patch(&reader, "edit", &patch, &ingress, &policy, 1);
    // The evidence check and proposal preparation each read the shared span once.
    let receipt = reads(2, apply()).await.unwrap();
    assert_eq!(reads(0, apply()).await.unwrap(), receipt);
    assert_eq!(store.sequence().unwrap(), receipt.commit_seq);
    reads(0, domain.export_memory(&reader, "memory"))
        .await
        .unwrap();
    reads(0, domain.show_patch(&reader, "edit")).await.unwrap();
    let (_, binding) = reads(0, domain.local_edit(&reader, "edit")).await.unwrap();
    assert_eq!(binding, "fixture-edit");

    // Identical bytes from another user's source still require permission.
    let mut extra = patch.evidence[0].clone();
    let mut source = domain.span(&extra).unwrap().payload;
    source.event_id = "other".into();
    source.scope.user = "other".into();
    let tool = Ingress::tool("compiler", "fixture", source.scope.clone()).unwrap();
    let saved = domain
        .record_source("other-source", &source, &tool, 1)
        .await
        .unwrap();
    extra.event_id = source.event_id;
    extra.revision = saved.commit_seq;
    let mut denied = patch.clone();
    denied.changes[0].expected_revision = receipt.commit_seq;
    denied.changes[0].draft.source_spans.push(extra);
    let attempt = domain.apply_patch(&reader, "denied", &denied, &ingress, &policy, 1);
    assert_eq!(reads(2, attempt).await.unwrap_err().code, "READ_DENIED");
    assert_eq!(store.sequence().unwrap(), saved.commit_seq);

    domain
        .change_local_reader("revoke", "operator", None, 1)
        .await
        .unwrap();
    assert_eq!(reads(0, apply()).await.unwrap_err().code, "READ_DENIED");
    store.close().await.unwrap();
}

#[tokio::test]
async fn recall_reuses_only_exact_current_spans_and_rechecks_source_permission() {
    async fn reads<T>(expected: usize, operation: impl Future<Output = T>) -> T {
        SPAN_READS
            .scope(std::cell::Cell::new(0), async {
                let result = operation.await;
                assert_eq!(SPAN_READS.with(std::cell::Cell::get), expected);
                result
            })
            .await
    }

    let root = std::env::temp_dir().join(format!("akasha-recall-span-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let domain = Domain::new(&store);
    let reader = context();
    seed(&store).await;
    let mut write = MemoryWrite {
        request_id: "project-fact".into(),
        memory_id: "fact".into(),
        expected_revision: None,
        draft: domain.memory("memory").unwrap().unwrap().record.draft,
    };
    // The fact is narrower than its source. Only the latter will lose permission.
    write.draft.scope.project = Some("project".into());
    let span = write.draft.source_spans[0].clone();
    let ingress = Ingress::tool("compiler", "controlled-fixture", scope()).unwrap();
    let automatic = Policy {
        mode: ReviewMode::Automatic,
        ..policy()
    };
    domain.propose(&write, &ingress, &automatic).await.unwrap();
    let fact = domain.active("fact").unwrap().unwrap();
    let mut draft = RecallDraft {
        request_id: "current".into(),
        output: "fixture".into(),
        scope: write.draft.scope.clone(),
        read_seq: fact.revision.commit_seq,
        retrieval_mode: RetrievalMode::CurrentState,
        selected: vec![fact.revision],
        sources: vec![],
        status: RecallStatus::Found,
        coverage: Coverage {
            complete: true,
            gaps: vec![],
        },
        truncation: None,
        config_generation: 1,
        index_generation: None,
    };
    let prepare = async |count, draft: &RecallDraft| {
        reads(count, domain.prepare_recall(&reader, draft)).await
    };
    prepare(1, &draft).await.unwrap();
    draft.request_id = "warm".into();
    prepare(0, &draft).await.unwrap();
    reads(0, domain.read_recall_receipt(&reader, "current", true))
        .await
        .unwrap();
    let mut history = draft.clone();
    history.request_id = "history".into();
    history.retrieval_mode = RetrievalMode::HistoricalState;
    prepare(1, &history).await.unwrap();
    reads(1, domain.recall_receipt(&reader, "history"))
        .await
        .unwrap();
    let mut explicit = draft.clone();
    explicit.request_id = "explicit".into();
    explicit.sources.push(span.clone());
    assert_eq!(
        prepare(1, &explicit).await.unwrap_err().code,
        "SCOPE_DENIED"
    );
    let source = reads(1, async { domain.span(&span) }).await.unwrap();
    assert_eq!(source.payload.text, write.draft.claim);

    // Persist internally consistent memory metadata with a broken evidence link.
    // Normal proposal admission would reject the link before recall could inspect it.
    for name in ["start", "end", "digest", "revision", "event"] {
        let mut bad = span.clone();
        match name {
            "start" => bad.start = span.end,
            "end" => bad.end += 1,
            "digest" => bad.content_sha256 = hash(b"other"),
            "revision" => bad.revision = draft.read_seq,
            "event" => bad.event_id = "absent".into(),
            _ => unreachable!(),
        }
        write.request_id = format!("write-{name}");
        write.memory_id = name.into();
        write.draft.source_spans[0] = bad;
        let mut record = fact.record.clone();
        record.draft = write.draft.clone();
        record.semantic_sha256 = semantic_hash(name, &record.draft, &record.provenance).unwrap();
        domain.persist(&write, record).await.unwrap();
        let mut invalid = draft.clone();
        invalid.request_id = format!("read-{name}");
        invalid.selected[0] = domain.active(name).unwrap().unwrap().revision;
        invalid.read_seq = invalid.selected[0].commit_seq;
        assert_eq!(
            prepare(1, &invalid).await.unwrap_err().code,
            "INVALID_EVIDENCE",
            "{name}"
        );
    }
    store.close().await.unwrap();
    drop(store);
    let store = Storage::open(&config(&root)).await.unwrap();
    let domain = Domain::new(&store);
    // A cold replay can verify an archived span but cannot populate the cache.
    for _ in 0..2 {
        reads(1, domain.recall_receipt(&reader, "current"))
            .await
            .unwrap();
    }
    history.request_id = "past".into();
    history.retrieval_mode = RetrievalMode::RevisionHistory;
    reads(1, domain.prepare_recall(&reader, &history))
        .await
        .unwrap();
    draft.request_id = "reopened".into();
    reads(1, domain.prepare_recall(&reader, &draft))
        .await
        .unwrap();
    reads(0, domain.recall_receipt(&reader, "current"))
        .await
        .unwrap();
    let grant = store.receipt("grant").unwrap().unwrap().commit_seq;
    domain
        .set_read_grant("shrink", "operator", Some(&draft.scope), Some(grant), 1)
        .await
        .unwrap();
    assert!(matches!(
        domain.get(&reader, "fact", None).await.unwrap().data,
        MemoryState::Active(_)
    ));
    draft.request_id = "denied".into();
    let denied = reads(0, domain.prepare_recall(&reader, &draft))
        .await
        .unwrap_err();
    assert_eq!(denied.code, "READ_DENIED");
    let denied = reads(0, domain.recall_receipt(&reader, "current"))
        .await
        .unwrap_err();
    assert_eq!(denied.code, "READ_DENIED");
    store.close().await.unwrap();
}

#[tokio::test]
async fn recall_loads_one_live_grant_per_serialized_operation() {
    use futures::FutureExt;
    use history::GRANT_READS;
    let root = std::env::temp_dir().join(format!("akasha-grant-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    let _fixture = Fixture(root.clone());
    let store = Storage::open(&config(&root)).await.unwrap();
    let domain = Domain::new(&store);
    let decision = seed(&store).await;
    let reader = context();
    let grant = store.receipt("grant").unwrap().unwrap().commit_seq;
    let evidence = CandidateEvidence {
        review_id: decision.id.clone(),
        revision: domain.memory("memory").unwrap().unwrap().revision,
    };
    let once = || GRANT_READS.with(|reads| assert_eq!(reads.replace(0), 1));
    GRANT_READS
        .scope(std::cell::Cell::new(0), async {
            domain
                .current_candidate(&reader, &scope(), &evidence)
                .await
                .unwrap();
            once();
        })
        .await;
    let preview = domain
        .preview_decision(&reader, "approve", &decision, &policy())
        .await
        .unwrap();
    domain
        .apply_decision(
            &reader,
            "approve",
            &decision,
            &preview.preview_sha256,
            "fixture-operator",
            &policy(),
        )
        .await
        .unwrap();
    GRANT_READS
        .scope(std::cell::Cell::new(0), async {
            let read = domain.get(&reader, "memory", None).await.unwrap();
            once();
            let MemoryState::Active(item) = read.data else {
                panic!("approved memory missing")
            };
            let hit = ("memory".to_owned(), item.memory.revision.commit_seq);
            let mut ranked = [
                ("missing".into(), 1),
                ("memory".into(), hit.1 - 1),
                hit.clone(),
                (" ".into(), 1),
            ]
            .into_iter();
            use crate::storage::crash_tests::TRANSACTION_BEGINS;
            TRANSACTION_BEGINS
                .scope(std::cell::Cell::new(0), async {
                    domain
                        .visit_ranked(&reader, &mut ranked, |found| {
                            assert_eq!(found, item);
                            true
                        })
                        .await
                        .unwrap();
                    // The live import check and all three candidates share a snapshot.
                    assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 1);
                })
                .await;
            assert_eq!(ranked.len(), 1, "read past the valid prefix");
            once();
            let draft = RecallDraft {
                request_id: "selection".into(),
                output: item.memory.record.draft.claim,
                scope: scope(),
                read_seq: read.read_seq,
                retrieval_mode: RetrievalMode::CurrentState,
                selected: vec![item.memory.revision],
                sources: vec![],
                status: RecallStatus::Found,
                coverage: Coverage {
                    complete: true,
                    gaps: vec![],
                },
                truncation: None,
                config_generation: 1,
                index_generation: None,
            };
            domain.prepare_recall(&reader, &draft).await.unwrap();
            once();
            let receipt = domain
                .read_recall_receipt(&reader, "selection", true)
                .await
                .unwrap();
            once();
            assert_eq!(receipt.data.record.permission_revision, grant);
            assert_eq!(receipt.data.record.sources.len(), 2);
            let narrow = Scope {
                project: Some("other".into()),
                ..scope()
            };
            let mut seen = 0;
            {
                let mut visit = std::pin::pin!(domain.visit_ranked(
                    &reader,
                    std::iter::repeat_n(hit.clone(), 9),
                    |_| {
                        seen += 1;
                        false
                    }
                ));
                let mut shrink = std::pin::pin!(domain.set_read_grant(
                    "shrink",
                    "operator",
                    Some(&narrow),
                    Some(grant),
                    1
                ));
                // Queue the grant change between the first and second batch.
                store
                    .serialized_read(|| {
                        assert!(visit.as_mut().now_or_never().is_none());
                        assert!(shrink.as_mut().now_or_never().is_none());
                        Ok(())
                    })
                    .await
                    .unwrap();
                let (result, changed) = tokio::join!(visit, shrink);
                changed.unwrap();
                assert_eq!(result.unwrap_err().code, "READ_DENIED");
            }
            assert_eq!(seen, 8);
            assert_eq!(GRANT_READS.with(|n| n.replace(0)), 2);
            let ranked = [("missing".into(), 1), hit].into_iter();
            assert_eq!(
                domain
                    .visit_ranked(&reader, ranked, |_| false)
                    .await
                    .unwrap_err()
                    .code,
                "READ_DENIED"
            );
            once();
            assert_eq!(
                domain.get(&reader, "memory", None).await.unwrap_err().code,
                "READ_DENIED"
            );
            once();
            assert_eq!(
                domain
                    .prepare_recall(&reader, &draft)
                    .await
                    .unwrap_err()
                    .code,
                "READ_DENIED"
            );
            once();
            assert_eq!(
                domain
                    .recall_receipt(&reader, "selection")
                    .await
                    .unwrap_err()
                    .code,
                "READ_DENIED"
            );
            once();
            assert_eq!(
                domain.get(&reader, " ", None).await.unwrap_err().code,
                "INVALID_MEMORY"
            );
            assert_eq!(GRANT_READS.with(std::cell::Cell::get), 0);
        })
        .await;
    store.close().await.unwrap();
}

#[test]
#[ignore = "launched only by the review crash supervisor"]
fn review_crash_child() {
    let root = PathBuf::from(std::env::var_os("AKASHA_TEST_CRASH_ROOT").unwrap());
    runtime().block_on(async {
        let store = Storage::open(&config(&root)).await.unwrap();
        let decision: ReviewDecision =
            serde_json::from_slice(&std::fs::read(root.join("decision.json")).unwrap()).unwrap();
        let domain = Domain::new(&store);
        let preview = domain
            .preview_decision(&context(), "approve", &decision, &policy())
            .await
            .unwrap();
        domain
            .apply_decision(
                &context(),
                "approve",
                &decision,
                &preview.preview_sha256,
                "fixture-operator",
                &policy(),
            )
            .await
            .unwrap();
        panic!("crash checkpoint not reached");
    });
}

#[test]
fn review_crash_keeps_evidence_memory_queue_and_outbox_atomic() {
    for phase in [
        "partial-stage",
        "before-commit",
        "commit-pending",
        "after-commit",
    ] {
        let root = std::env::temp_dir().join(format!(
            "akasha-review-crash-{}-{phase}",
            std::process::id()
        ));
        std::fs::create_dir(&root).unwrap();
        let _fixture = Fixture(root.clone());
        let (decision, before) = runtime().block_on(async {
            let store = Storage::open(&config(&root)).await.unwrap();
            let decision = seed(&store).await;
            let before = store.sequence().unwrap();
            store.close().await.unwrap();
            (decision, before)
        });
        std::fs::write(
            root.join("decision.json"),
            serde_json::to_vec(&decision).unwrap(),
        )
        .unwrap();
        crate::storage::crash_tests::kill_at(
            &root,
            phase,
            "domain::review_tests::review_crash_child",
        );
        runtime().block_on(async {
            let store = Storage::open(&config(&root)).await.unwrap_or_else(|error| {
                panic!(
                    "reopening review fixture after {phase} failed: {error}, source: {:?}",
                    std::error::Error::source(&error)
                )
            });
            let domain = Domain::new(&store);
            let receipt = store.receipt("approve").unwrap();
            let committed = receipt.is_some();
            if phase == "after-commit" {
                assert!(committed);
            }
            if matches!(phase, "partial-stage" | "before-commit") {
                assert!(!committed);
            }
            assert_eq!(store.sequence().unwrap(), before + u64::from(committed));
            let detail = domain
                .review_show(&context(), &decision.id, None)
                .await
                .unwrap();
            assert_eq!(
                detail.item.state,
                if committed {
                    ReviewState::Resolved
                } else {
                    ReviewState::Open
                }
            );
            assert_eq!(domain.active("memory").unwrap().is_some(), committed);
            assert_eq!(store.outbox(before + 1).unwrap().is_some(), committed);
            let source_id = format!("review-operation/{}", hash(b"approve"));
            assert_eq!(
                store.current(&source_key(&source_id)).unwrap().is_some(),
                committed
            );
            let preview = domain
                .preview_decision(&context(), "approve", &decision, &policy())
                .await
                .unwrap();
            assert_eq!(
                domain
                    .apply_decision(
                        &context(),
                        "approve",
                        &decision,
                        "wrong-hash",
                        "fixture-operator",
                        &policy()
                    )
                    .await
                    .unwrap_err()
                    .code,
                "REVIEW_PREVIEW_CHANGED"
            );
            let recovered = domain
                .apply_decision(
                    &context(),
                    "approve",
                    &decision,
                    &preview.preview_sha256,
                    "fixture-operator",
                    &policy(),
                )
                .await
                .unwrap();
            assert_eq!(recovered.commit_seq, before + 1);
            if let Some(receipt) = receipt {
                assert_eq!(recovered, receipt);
            }
            let memory = domain.active("memory").unwrap().unwrap();
            assert_eq!(
                memory.record.approval.unwrap().source.revision,
                recovered.commit_seq
            );
            assert_eq!(
                domain
                    .review_show(&context(), &decision.id, None)
                    .await
                    .unwrap()
                    .item
                    .revision,
                recovered.commit_seq
            );
            assert_eq!(store.sequence().unwrap(), recovered.commit_seq);
            store.close().await.unwrap();
        });
    }
}
