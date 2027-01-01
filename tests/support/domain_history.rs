use super::*;

#[tokio::test]
async fn diff_pages_keep_retirements_and_bind_cursors_to_both_points() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    for name in ["first", "second"] {
        let request = fact(&domain, name, name).await;
        domain
            .propose(
                &request,
                &agent(Origin::Extraction),
                &policy(ReviewMode::Automatic),
            )
            .await
            .unwrap();
    }
    let before = store.sequence().unwrap();
    let after = review_action(&domain, "first", ReviewAction::Reject, "retire-for-diff").await;
    let retired = domain
        .diff(&reader(), &scope(), before, after, None, budget(8))
        .await
        .unwrap();
    assert_eq!(retired.data.items.len(), 1);
    let change = &retired.data.items[0];
    assert_eq!(
        change.before.as_ref().unwrap().memory.record.lifecycle,
        Lifecycle::Active
    );
    assert_eq!(
        change.after.as_ref().unwrap().memory.record.lifecycle,
        Lifecycle::Retired
    );
    assert_eq!(
        change.after.as_ref().unwrap().memory.record.draft.claim,
        "first"
    );
    let first = domain
        .diff(&reader(), &scope(), 0, after, None, budget(1))
        .await
        .unwrap();
    assert_eq!(first.data.examined, 1);
    assert_eq!(first.data.items.len(), 1);
    let cursor = first.data.next.unwrap();
    let second = domain
        .diff(&reader(), &scope(), 0, after, Some(&cursor), budget(1))
        .await
        .unwrap();
    assert_eq!(second.data.items.len(), 1);
    assert!(second.data.next.is_none());
    assert_ne!(
        first.data.items[0]
            .after
            .as_ref()
            .unwrap()
            .memory
            .revision
            .key,
        second.data.items[0]
            .after
            .as_ref()
            .unwrap()
            .memory
            .revision
            .key
    );
    for (from, to) in [(1, after), (0, before)] {
        assert_eq!(
            domain
                .diff(&reader(), &scope(), from, to, Some(&cursor), budget(1))
                .await
                .unwrap_err()
                .code,
            "INVALID_CURSOR"
        );
    }
    assert_eq!(
        domain
            .state(&reader(), &scope(), after, Some(&cursor), budget(1))
            .await
            .unwrap_err()
            .code,
        "INVALID_CURSOR"
    );
    assert_eq!(
        domain
            .diff(
                &reader(),
                &scope(),
                0,
                after,
                None,
                PageBudget {
                    limit: 1,
                    max_bytes: 1
                }
            )
            .await
            .unwrap_err()
            .code,
        "RESULT_TOO_LARGE"
    );
    let empty = domain
        .diff(&reader(), &scope(), 0, 0, None, budget(1))
        .await
        .unwrap();
    assert!(empty.data.items.is_empty());
    assert!(empty.data.next.is_some());
    assert!(
        domain
            .diff(
                &reader(),
                &scope(),
                0,
                0,
                empty.data.next.as_ref(),
                budget(1)
            )
            .await
            .unwrap()
            .data
            .next
            .is_none()
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn incomplete_outputs_and_empty_pages_cannot_claim_complete_coverage() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    for name in ["one", "two"] {
        let request = fact(&domain, name, name).await;
        domain
            .propose(
                &request,
                &agent(Origin::Extraction),
                &policy(ReviewMode::Automatic),
            )
            .await
            .unwrap();
    }
    let first = domain
        .state(&reader(), &scope(), 0, None, budget(1))
        .await
        .unwrap();
    assert!(first.data.items.is_empty());
    assert!(first.data.next.is_some());
    let second = domain
        .state(&reader(), &scope(), 0, first.data.next.as_ref(), budget(1))
        .await
        .unwrap();
    assert!(second.data.items.is_empty());
    assert!(second.data.next.is_none());
    let mut cursor = serde_json::to_value(first.data.next.unwrap()).unwrap();
    cursor["after"] = json!("outside-range");
    let cursor: StateCursor = serde_json::from_value(cursor).unwrap();
    assert_eq!(
        domain
            .state(&reader(), &scope(), 0, Some(&cursor), budget(1))
            .await
            .unwrap_err()
            .code,
        "INVALID_CURSOR"
    );
    let mut draft = recall(
        &domain.active("one").unwrap().unwrap(),
        store.sequence().unwrap(),
    );
    draft.truncation = Some(Truncation {
        original_bytes: 1000,
        reason: "response budget".into(),
    });
    let before = store.sequence().unwrap();
    assert_eq!(
        domain
            .prepare_recall(&reader(), &draft)
            .await
            .unwrap_err()
            .code,
        "INVALID_RECALL"
    );
    draft.status = RecallStatus::Incomplete;
    draft.coverage.complete = false;
    let mut malformed = draft.clone();
    malformed.sources = vec![SourceSpan {
        event_id: "too-long-hash".into(),
        revision: 1,
        content_sha256: "a".repeat(65536),
        start: 0,
        end: 1,
    }];
    assert_eq!(
        domain
            .prepare_recall(&reader(), &malformed)
            .await
            .unwrap_err()
            .code,
        "INVALID_RECALL"
    );
    assert_eq!(store.sequence().unwrap(), before);
    domain.prepare_recall(&reader(), &draft).await.unwrap();
    let saved = domain
        .recall_receipt(&reader(), &draft.request_id)
        .await
        .unwrap();
    assert_eq!(saved.data.record.truncation, draft.truncation);
    assert_eq!(saved.data.record.status, RecallStatus::Incomplete);
    assert!(!saved.data.record.coverage.complete);
    let no_hit = RecallDraft {
        request_id: "no-hit".into(),
        output: "No result within the declared scope".into(),
        selected: vec![],
        status: RecallStatus::NoHit,
        coverage: Coverage {
            complete: true,
            gaps: vec![],
        },
        truncation: None,
        index_generation: None,
        ..draft
    };
    domain.prepare_recall(&reader(), &no_hit).await.unwrap();
    assert_eq!(
        domain
            .recall_receipt(&reader(), "no-hit")
            .await
            .unwrap()
            .data
            .record
            .index_generation,
        None
    );
    store.close().await.unwrap();
}

fn reader() -> ReadContext {
    ReadContext::from_verified_binding("reader", "runtime/thread/call", "run-1").unwrap()
}

fn budget(limit: usize) -> PageBudget {
    PageBudget {
        limit,
        max_bytes: 128 * 1024,
    }
}

async fn grant(domain: &Domain<'_>) -> u64 {
    domain
        .set_read_grant(
            "grant",
            "reader",
            Some(&policy(ReviewMode::Manual).scope),
            None,
            1,
        )
        .await
        .unwrap()
        .commit_seq
}

async fn fact(domain: &Domain<'_>, name: &str, claim: &str) -> MemoryWrite {
    let ingress = agent(Origin::Extraction);
    let span = evidence(domain, &ingress, &format!("source-{name}"), claim, scope()).await;
    let mut request = write(name, span, MemoryKind::Fact);
    request.draft.claim = claim.into();
    request
}

fn active(result: &ReadResult<MemoryState>) -> &TimedMemory {
    match &result.data {
        MemoryState::Active(memory) => memory,
        state => panic!("expected active, got {state:?}"),
    }
}

async fn advance_to(store: &Storage, target: u64) {
    use akasha_otsuge::storage::{Change, CommitRequest, RecordKey, RecordKind};
    while store.sequence().unwrap() < target {
        let n = store.sequence().unwrap() + 1;
        store
            .commit(&CommitRequest {
                request_id: format!("padding-{n}"),
                config_generation: 1,
                policy_revision: None,
                changes: vec![Change {
                    key: RecordKey {
                        kind: RecordKind::Job,
                        id: format!("padding-{n}"),
                    },
                    expected_revision: None,
                    content: "{}".into(),
                }],
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn as_of_separates_known_state_from_reality_time_and_pending_proposals() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    let mut request = fact(&domain, "choice", "A").await;
    let ingress = agent(Origin::Extraction);
    let auto = policy(ReviewMode::Automatic);
    advance_to(&store, 9).await;
    let a = domain
        .propose(&request, &ingress, &auto)
        .await
        .unwrap()
        .commit_seq;
    assert_eq!(a, 10);
    let first = domain.get(&reader(), "choice", None).await.unwrap();
    assert_eq!(active(&first).memory.revision.commit_seq, a);
    assert_eq!(first, domain.get(&reader(), "choice", None).await.unwrap());
    assert!(matches!(
        domain
            .get(&reader(), "choice", Some(a - 1))
            .await
            .unwrap()
            .data,
        MemoryState::Absent
    ));
    request.request_id = "replace-b".into();
    request.expected_revision = Some(a);
    request.draft.claim = "B".into();
    request.draft.valid_from_ms = Some(-100_000);
    advance_to(&store, 19).await;
    let padded = domain.get(&reader(), "choice", None).await.unwrap();
    assert_eq!(padded.data, first.data);
    assert_eq!((padded.read_seq, padded.validated_at_seq), (19, 19));
    // Lose the reply after admission. The retry must see the committed head exactly once.
    use futures::FutureExt;
    if let Some(result) = domain.propose(&request, &ingress, &auto).now_or_never() {
        assert_eq!(result.unwrap().commit_seq, 20);
    }
    let admitted = domain.get(&reader(), "choice", None).await.unwrap();
    assert_eq!(active(&admitted).memory.record.draft.claim, "B");
    let b = domain
        .propose(&request, &ingress, &auto)
        .await
        .unwrap()
        .commit_seq;
    assert_eq!(b, 20);
    assert_eq!(active(&admitted).memory.revision.commit_seq, b);
    let old = domain.get(&reader(), "choice", Some(a)).await.unwrap();
    assert_eq!(active(&old).memory.record.draft.claim, "A");
    assert!(active(&old).recorded_at_ms > 1_000_000);
    assert_eq!(
        (old.read_seq, old.validated_at_seq, old.retrieval_mode),
        (a, b, RetrievalMode::HistoricalState)
    );
    let now = domain.get(&reader(), "choice", None).await.unwrap();
    assert_eq!(active(&now).memory.record.draft.claim, "B");
    assert_eq!(now.retrieval_mode, RetrievalMode::CurrentState);
    request.request_id = "pending-c".into();
    request.expected_revision = Some(b);
    request.draft.claim = "C".into();
    let c = domain
        .propose(&request, &ingress, &policy(ReviewMode::Manual))
        .await
        .unwrap()
        .commit_seq;
    assert_eq!(
        active(&domain.get(&reader(), "choice", Some(c)).await.unwrap())
            .memory
            .revision
            .commit_seq,
        b
    );
    let pending = domain.memory("choice").unwrap().unwrap();
    assert_eq!(pending.revision.commit_seq, c);
    assert_eq!(
        active(&domain.get(&reader(), "choice", None).await.unwrap()),
        active(&now)
    );
    assert_eq!(
        domain
            .prepare_recall(&reader(), &recall(&pending, c))
            .await
            .unwrap_err()
            .code,
        "STALE_RECALL"
    );
    domain
        .prepare_recall(&reader(), &recall(&active(&now).memory, c))
        .await
        .unwrap();
    let history = domain
        .history(&reader(), "choice", 1..=c, None, budget(8))
        .await
        .unwrap();
    assert_eq!(
        history
            .data
            .items
            .iter()
            .map(|v| v.status)
            .collect::<Vec<_>>(),
        [
            HistoricalStatus::Superseded,
            HistoricalStatus::Active,
            HistoricalStatus::Candidate
        ]
    );
    assert_eq!(
        history.data.items[1]
            .revision
            .memory
            .record
            .previous_adoption,
        Some(a)
    );
    assert_eq!(
        history.data.items[1]
            .revision
            .memory
            .record
            .draft
            .valid_from_ms,
        Some(-100_000)
    );
    store.close().await.unwrap();
    let reopened = fixture.open().await;
    let domain = Domain::new(&reopened);
    assert_eq!(
        active(&domain.get(&reader(), "choice", Some(a)).await.unwrap()),
        active(&old)
    );
    assert_eq!(
        domain
            .history(&reader(), "choice", 1..=c, None, budget(8))
            .await
            .unwrap()
            .data,
        history.data
    );
    reopened.close().await.unwrap();
}

fn recall(memory: &MemoryView, at: u64) -> RecallDraft {
    RecallDraft {
        request_id: "recall-1".into(),
        output: "实际返回：A\n保留空格 \0".into(),
        scope: scope(),
        read_seq: at,
        retrieval_mode: RetrievalMode::CurrentState,
        selected: vec![memory.revision.clone()],
        sources: vec![],
        status: RecallStatus::Found,
        coverage: Coverage {
            complete: true,
            gaps: vec![],
        },
        truncation: None,
        config_generation: 1,
        index_generation: Some("fixture-index-generation-1".into()),
    }
}

#[test]
fn proposal_spans_need_contiguous_reads_of_the_same_original_revision() {
    let span = SourceSpan {
        event_id: "original".into(),
        revision: 3,
        content_sha256: "a".repeat(64),
        start: 4,
        end: 12,
    };
    let left = SourceSpan {
        start: 0,
        end: 8,
        ..span.clone()
    };
    let right = SourceSpan {
        start: 8,
        end: 14,
        ..span.clone()
    };
    assert!(span.covered_by(&[right.clone(), left.clone()]));
    for mismatch in [
        SourceSpan {
            start: 9,
            ..right.clone()
        },
        SourceSpan {
            event_id: "other".into(),
            ..right.clone()
        },
        SourceSpan {
            revision: 4,
            ..right.clone()
        },
        SourceSpan {
            content_sha256: "b".repeat(64),
            ..right
        },
    ] {
        assert!(!span.covered_by(&[left.clone(), mismatch]));
    }
}

#[tokio::test]
async fn proposal_recall_requires_actual_reads_and_rechecks_open_review_at_commit() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    let grant = grant(&domain).await;
    let write = fact(&domain, "proposal", "Text with a condition").await;
    let agent = agent(Origin::Extraction);
    domain
        .propose(&write, &agent, &policy(ReviewMode::Manual))
        .await
        .unwrap();
    let item = domain
        .review_list(&reader(), &scope(), None)
        .await
        .unwrap()
        .items
        .pop()
        .unwrap();
    let view = domain.memory("proposal").unwrap().unwrap();
    let evidence = CandidateEvidence {
        review_id: item.id.clone(),
        revision: view.revision.clone(),
    };
    assert_eq!(
        domain
            .current_candidate(&reader(), &scope(), &evidence)
            .await
            .unwrap(),
        view
    );
    assert_eq!(
        domain
            .current_candidate(&reader(), &policy(ReviewMode::Manual).scope, &evidence)
            .await
            .unwrap(),
        view
    );
    let sibling = Scope {
        project: Some("unrelated".into()),
        ..scope()
    };
    assert_eq!(
        domain
            .current_candidate(&reader(), &sibling, &evidence)
            .await
            .unwrap_err()
            .code,
        "SCOPE_DENIED"
    );

    let active = MemoryWrite {
        memory_id: "adopted".into(),
        request_id: "adopted-write".into(),
        ..write.clone()
    };
    domain
        .propose(&active, &agent, &policy(ReviewMode::Automatic))
        .await
        .unwrap();
    let mut draft = recall(
        &domain.active("adopted").unwrap().unwrap(),
        store.sequence().unwrap(),
    );
    let proposed = std::slice::from_ref(&evidence);
    assert_eq!(
        domain
            .prepare_consult_recall(&reader(), &draft, proposed)
            .await
            .unwrap_err()
            .code,
        "INSUFFICIENT_EVIDENCE"
    );
    let span = &write.draft.source_spans[0];
    draft.selected.clear();
    draft.sources = vec![
        SourceSpan {
            end: 4,
            ..span.clone()
        },
        SourceSpan {
            start: 5,
            ..span.clone()
        },
    ];
    assert_eq!(
        domain
            .prepare_consult_recall(&reader(), &draft, proposed)
            .await
            .unwrap_err()
            .code,
        "INSUFFICIENT_EVIDENCE"
    );
    draft.sources[1].start = 4;

    let prepared = domain
        .prepare_consult_recall(&reader(), &draft, proposed)
        .await
        .unwrap();
    assert_eq!(
        domain
            .prepare_consult_recall(&reader(), &draft, proposed)
            .await
            .unwrap(),
        prepared
    );
    assert_eq!(
        domain
            .prepare_recall(&reader(), &draft)
            .await
            .unwrap_err()
            .code,
        "IDEMPOTENCY_CONFLICT"
    );
    let saved = domain
        .recall_receipt(&reader(), &draft.request_id)
        .await
        .unwrap()
        .data;
    assert!(saved.record.selected.is_empty());
    assert_eq!(saved.record.proposals, proposed);
    assert_eq!(saved.record.sources, draft.sources);
    let mut ordinary = draft.clone();
    ordinary.request_id = "old-format".into();
    let old = domain.prepare_recall(&reader(), &ordinary).await.unwrap();
    assert_eq!(
        domain
            .prepare_consult_recall(&reader(), &ordinary, &[])
            .await
            .unwrap(),
        old
    );
    let old = domain
        .recall_receipt(&reader(), &ordinary.request_id)
        .await
        .unwrap()
        .data
        .record;
    let bytes = serde_json::to_value(&old).unwrap();
    assert!(bytes.get("proposals").is_none());
    assert_eq!(serde_json::from_value::<RecallRecord>(bytes).unwrap(), old);
    use sha2::{Digest, Sha256};
    assert_eq!(
        old.request_sha256,
        Sha256::digest(serde_json::to_vec(&(reader(), &ordinary)).unwrap())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect::<String>()
    );

    domain
        .review_update(
            &reader(),
            "dismiss",
            &ReviewUpdate {
                id: item.id,
                expected_revision: item.revision,
                state: ReviewState::Dismissed,
                reason: "Closed".into(),
            },
            1,
        )
        .await
        .unwrap();
    assert_eq!(
        domain
            .current_candidate(&reader(), &scope(), &evidence)
            .await
            .unwrap_err()
            .code,
        "STALE_RECALL"
    );
    draft.request_id = "closed-at-commit".into();
    assert_eq!(
        domain
            .prepare_consult_recall(&reader(), &draft, proposed)
            .await
            .unwrap_err()
            .code,
        "STALE_RECALL"
    );
    assert_eq!(
        domain
            .recall_receipt(&reader(), &saved.record.receipt_id)
            .await
            .unwrap()
            .data,
        saved
    );
    domain
        .set_read_grant("revoke-reader", "reader", None, Some(grant), 1)
        .await
        .unwrap();
    assert_eq!(
        domain
            .recall_receipt(&reader(), &saved.record.receipt_id)
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    assert_eq!(
        domain
            .current_candidate(&reader(), &scope(), &evidence)
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn current_proposal_refuses_superseded_and_expired_candidates() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    let mut write = fact(&domain, "proposal", "Scoped proposal").await;
    let agent = agent(Origin::Extraction);
    let manual = policy(ReviewMode::Manual);
    domain.propose(&write, &agent, &manual).await.unwrap();
    let old = domain.memory("proposal").unwrap().unwrap().revision;
    write.request_id = "outdated".into();
    write.expected_revision = Some(old.commit_seq);
    write.draft.valid_until_ms = Some(10);
    domain.propose(&write, &agent, &manual).await.unwrap();
    let latest = domain.memory("proposal").unwrap().unwrap().revision;
    let page = domain.review_list(&reader(), &scope(), None).await.unwrap();
    assert_eq!(page.items.len(), 2);
    for item in page.items {
        let revision = if item.proposal_revision == old.commit_seq {
            &old
        } else {
            &latest
        };
        let evidence = CandidateEvidence {
            review_id: item.id,
            revision: revision.clone(),
        };
        assert_eq!(
            domain
                .current_candidate(&reader(), &scope(), &evidence)
                .await
                .unwrap_err()
                .code,
            "STALE_RECALL"
        );
    }
    store.close().await.unwrap();
}

async fn review_action(domain: &Domain<'_>, memory: &str, action: ReviewAction, name: &str) -> u64 {
    let current = domain.memory(memory).unwrap().unwrap();
    let target = ReviewTarget {
        memory_id: memory.into(),
        proposal_revision: current.revision.commit_seq,
        semantic_sha256: current.record.semantic_sha256.clone(),
        action,
    };
    let ingress =
        Ingress::from_verified_review_channel("user-1", name, scope(), target.clone()).unwrap();
    let span = evidence(
        domain,
        &ingress,
        name,
        "Review this exact revision",
        scope(),
    )
    .await;
    domain
        .review(
            &ReviewRequest {
                write: MemoryWrite {
                    request_id: format!("review-{name}"),
                    memory_id: memory.into(),
                    expected_revision: Some(current.revision.commit_seq),
                    draft: current.record.draft,
                },
                semantic_sha256: target.semantic_sha256,
                source: span,
                reason: "explicit review".into(),
                action,
            },
            &ingress,
            &policy(ReviewMode::Manual),
        )
        .await
        .unwrap()
        .commit_seq
}

#[tokio::test]
async fn retired_and_rejected_history_is_bounded_and_keeps_approval_sources() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    let request = fact(&domain, "reviewed", "A").await;
    let proposed = domain
        .propose(
            &request,
            &agent(Origin::Extraction),
            &policy(ReviewMode::Manual),
        )
        .await
        .unwrap()
        .commit_seq;
    let approved = review_action(&domain, "reviewed", ReviewAction::Approve, "approve").await;
    let view = domain.active("reviewed").unwrap().unwrap();
    let draft = recall(&view, approved);
    domain.prepare_recall(&reader(), &draft).await.unwrap();
    let receipt = domain
        .recall_receipt(&reader(), &draft.request_id)
        .await
        .unwrap();
    assert!(
        receipt
            .data
            .record
            .sources
            .contains(&view.record.approval.unwrap().source)
    );
    assert_eq!(
        active(&domain.get(&reader(), "reviewed", None).await.unwrap())
            .memory
            .revision
            .commit_seq,
        approved
    );
    let retired = review_action(&domain, "reviewed", ReviewAction::Reject, "retire").await;
    assert!(matches!(
        domain.get(&reader(), "reviewed", None).await.unwrap().data,
        MemoryState::Retired(_)
    ));
    assert!(matches!(
        domain
            .get(&reader(), "reviewed", Some(retired))
            .await
            .unwrap()
            .data,
        MemoryState::Retired(_)
    ));
    assert_eq!(
        active(
            &domain
                .get(&reader(), "reviewed", Some(approved))
                .await
                .unwrap()
        )
        .memory
        .revision
        .commit_seq,
        approved
    );
    assert!(
        domain
            .state(&reader(), &scope(), retired, None, budget(8))
            .await
            .unwrap()
            .data
            .items
            .is_empty()
    );
    let first = domain
        .history(&reader(), "reviewed", 1..=retired, None, budget(1))
        .await
        .unwrap();
    assert_eq!(
        first.data.items[0].revision.memory.revision.commit_seq,
        proposed
    );
    let next = first.data.next.unwrap();
    assert_eq!(
        domain
            .history(
                &reader(),
                "reviewed",
                approved..=retired,
                Some(&next),
                budget(1)
            )
            .await
            .unwrap_err()
            .code,
        "INVALID_CURSOR"
    );
    let second = domain
        .history(&reader(), "reviewed", 1..=retired, Some(&next), budget(1))
        .await
        .unwrap();
    assert_eq!(second.data.items[0].status, HistoricalStatus::Superseded);
    let third = domain
        .history(
            &reader(),
            "reviewed",
            1..=retired,
            second.data.next.as_ref(),
            budget(1),
        )
        .await
        .unwrap();
    assert_eq!(third.data.items[0].status, HistoricalStatus::Retired);
    assert!(third.data.next.is_none());
    let tiny = PageBudget {
        limit: 8,
        max_bytes: 1,
    };
    assert_eq!(
        domain
            .history(&reader(), "reviewed", 1..=retired, None, tiny)
            .await
            .unwrap_err()
            .code,
        "RESULT_TOO_LARGE"
    );
    assert_eq!(
        domain
            .state(&reader(), &scope(), approved, None, tiny)
            .await
            .unwrap_err()
            .code,
        "RESULT_TOO_LARGE"
    );
    let historical = RecallDraft {
        request_id: "historical".into(),
        retrieval_mode: RetrievalMode::HistoricalState,
        ..draft.clone()
    };
    domain.prepare_recall(&reader(), &historical).await.unwrap();
    let unsupported = RecallDraft {
        request_id: "unsupported".into(),
        retrieval_mode: RetrievalMode::HistoricalSemantic,
        ..draft
    };
    assert_eq!(
        domain
            .prepare_recall(&reader(), &unsupported)
            .await
            .unwrap_err()
            .code,
        "HISTORICAL_SEMANTIC_UNSUPPORTED"
    );
    let mut pending = request;
    pending.request_id = "new-candidate".into();
    pending.expected_revision = Some(retired);
    domain
        .propose(
            &pending,
            &agent(Origin::Extraction),
            &policy(ReviewMode::Manual),
        )
        .await
        .unwrap();
    let rejected = review_action(&domain, "reviewed", ReviewAction::Reject, "reject-pending").await;
    assert!(matches!(
        domain
            .get(&reader(), "reviewed", Some(rejected))
            .await
            .unwrap()
            .data,
        MemoryState::Retired(_)
    ));
    let last = domain
        .history(&reader(), "reviewed", rejected..=rejected, None, budget(1))
        .await
        .unwrap();
    assert_eq!(last.data.items[0].status, HistoricalStatus::Rejected);
    store.close().await.unwrap();
}

#[tokio::test]
async fn queued_reads_and_receipt_preparation_observe_permission_shrink() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    let permission = grant(&domain).await;
    let request = fact(&domain, "choice", "A").await;
    let at = domain
        .propose(
            &request,
            &agent(Origin::Extraction),
            &policy(ReviewMode::Automatic),
        )
        .await
        .unwrap()
        .commit_seq;
    let draft = recall(&domain.active("choice").unwrap().unwrap(), at);
    let context = reader();
    assert_eq!(
        active(&domain.get(&context, "choice", None).await.unwrap())
            .memory
            .revision
            .commit_seq,
        at
    );
    let narrower = Scope {
        project: Some("other-project".into()),
        ..scope()
    };
    let (shrink, read, prepare) = tokio::join!(biased;
        domain.set_read_grant("shrink", "reader", Some(&narrower), Some(permission), 2),
        domain.get(&context, "choice", Some(at)),
        domain.prepare_recall(&context, &draft),
    );
    assert_eq!(shrink.unwrap().commit_seq, at + 1);
    assert_eq!(read.unwrap_err().code, "READ_DENIED");
    assert_eq!(prepare.unwrap_err().code, "READ_DENIED");
    assert_eq!(
        domain.get(&context, "choice", None).await.unwrap_err().code,
        "READ_DENIED"
    );
    assert_eq!(store.sequence().unwrap(), at + 1);
    assert!(store.receipt(&draft.request_id).unwrap().is_none());
    store.close().await.unwrap();
}

#[tokio::test]
async fn recall_replays_known_format_two_engines_only() {
    use akasha_otsuge::storage::{Change, CommitRequest, RecordKey, RecordKind};
    use sha2::{Digest, Sha256};

    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    let request = fact(&domain, "choice", "A").await;
    let at = domain
        .propose(
            &request,
            &agent(Origin::Extraction),
            &policy(ReviewMode::Automatic),
        )
        .await
        .unwrap()
        .commit_seq;
    let mut draft = recall(&domain.active("choice").unwrap().unwrap(), at);
    domain.prepare_recall(&reader(), &draft).await.unwrap();
    let mut record = domain
        .recall_receipt(&reader(), &draft.request_id)
        .await
        .unwrap()
        .data
        .record;

    for (revision, known) in [
        ("ab449414f63c7701e2aae6c9395ccfe6371ea14b", true),
        ("2f8f82008ec1f2bdbe0d22d7fa9d58bbcafb1763", true),
        ("76b0cde949584ab6961ca20d1398d71715226a4a", true),
        ("6c9ce307739b9d6eb2e11e0f67448277d4909863", true),
        ("164e86c4fce1b6264a79bcf95c62262bb1367e45", true),
        ("4338a790c8edc56ef5ea1e46157427af4815be3c", true),
        ("44b0e6c7e864866ce97714283abf1d4fdabb6c01", true),
        ("1f8ed2f7d89a9edd57876aaf98d5d7de15e938e2", true),
        ("a543ffc8e966158b91dc1b616eb0706b5926850a", true),
        ("44b0e6c7e864866ce97714283abf1d4fdabb6c00", false),
    ] {
        // Recreate a prepared pair using the historical writer's engine stamp.
        draft.request_id = format!("legacy-{revision}");
        record.receipt_id = draft.request_id.clone();
        record.storage_engine = format!("surrealkv-1.0.0@{revision}");
        record.validated_at_seq = store.sequence().unwrap();
        record.prepared_seq = record.validated_at_seq + 1;
        let digest = |bytes: &[u8]| akasha_otsuge::capture::encode_hex(&Sha256::digest(bytes));
        record.request_sha256 = digest(&serde_json::to_vec(&(reader(), &draft)).unwrap());
        let suffix = digest(draft.request_id.as_bytes());
        let prepared = store
            .commit(&CommitRequest {
                request_id: draft.request_id.clone(),
                config_generation: draft.config_generation,
                policy_revision: None,
                changes: vec![
                    Change {
                        key: RecordKey {
                            kind: RecordKind::Evidence,
                            id: format!("recall-body/{suffix}"),
                        },
                        expected_revision: None,
                        content: draft.output.clone(),
                    },
                    Change {
                        key: RecordKey {
                            kind: RecordKind::State,
                            id: format!("recall/{suffix}"),
                        },
                        expected_revision: None,
                        content: serde_json::to_string(&record).unwrap(),
                    },
                ],
            })
            .await
            .unwrap();
        let replay = domain.prepare_recall(&reader(), &draft).await;
        if known {
            assert_eq!(replay.unwrap(), prepared);
        } else {
            assert_eq!(replay.unwrap_err().code, "RECALL_CORRUPT");
        }
        assert_eq!(store.sequence().unwrap(), prepared.commit_seq);
    }
    store.close().await.unwrap();
}

#[tokio::test]
async fn receipt_phase_updates_cannot_rewrite_the_original_retrieval_metadata() {
    use akasha_otsuge::storage::{Change, CommitRequest};
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    let request = fact(&domain, "choice", "A").await;
    let at = domain
        .propose(
            &request,
            &agent(Origin::Extraction),
            &policy(ReviewMode::Automatic),
        )
        .await
        .unwrap()
        .commit_seq;
    let draft = recall(&domain.active("choice").unwrap().unwrap(), at);
    let prepared = domain.prepare_recall(&reader(), &draft).await.unwrap();
    let mut record = domain
        .recall_receipt(&reader(), &draft.request_id)
        .await
        .unwrap()
        .data
        .record;
    record.index_generation = Some("rewritten-history".into());
    record.delivery = DeliveryPhase::Delivered {
        request_id: "injected-delivery".into(),
    };
    let key = prepared
        .revisions
        .iter()
        .find(|v| v.key.kind == akasha_otsuge::storage::RecordKind::State)
        .unwrap()
        .key
        .clone();
    store
        .commit(&CommitRequest {
            request_id: "injected-delivery".into(),
            config_generation: 1,
            policy_revision: None,
            changes: vec![Change {
                key,
                expected_revision: Some(prepared.commit_seq),
                content: serde_json::to_string(&record).unwrap(),
            }],
        })
        .await
        .unwrap();
    assert_eq!(
        domain
            .recall_receipt(&reader(), &draft.request_id)
            .await
            .unwrap_err()
            .code,
        "RECALL_CORRUPT"
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn receipt_replays_exact_bytes_after_replacement_index_switch_and_reopen() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    let permission = grant(&domain).await;
    let mut request = fact(&domain, "choice", "A").await;
    let ingress = agent(Origin::Extraction);
    let p = policy(ReviewMode::Automatic);
    let a = domain
        .propose(&request, &ingress, &p)
        .await
        .unwrap()
        .commit_seq;
    let draft = recall(&domain.active("choice").unwrap().unwrap(), a);
    let prepared = domain.prepare_recall(&reader(), &draft).await.unwrap();
    assert_eq!(
        domain.prepare_recall(&reader(), &draft).await.unwrap(),
        prepared
    );
    let first = domain
        .recall_receipt(&reader(), &draft.request_id)
        .await
        .unwrap();
    assert_eq!(first.data.output.as_bytes(), draft.output.as_bytes());
    assert_eq!(first.data.record.output_bytes, draft.output.len());
    assert_eq!(first.data.record.delivery, DeliveryPhase::Prepared);
    assert_eq!(first.data.record.sources, request.draft.source_spans);
    assert_eq!(first.data.record.permission_revision, permission);
    assert_eq!(
        (
            first.data.record.read_seq,
            first.data.record.validated_at_seq
        ),
        (a, a)
    );
    assert_eq!(first.data.record.storage_format, 2);
    let manifest: toml::Value = toml::from_str(include_str!("../../Cargo.toml")).unwrap();
    let revision = manifest["dependencies"]["surrealkv"]["rev"]
        .as_str()
        .unwrap();
    assert_eq!(
        first.data.record.storage_engine,
        format!("surrealkv-1.0.0@{revision}")
    );
    assert_eq!(first.retrieval_mode, RetrievalMode::ReceiptReplay);
    let mut conflicting = draft.clone();
    conflicting.output.push('!');
    let before = store.sequence().unwrap();
    assert_eq!(
        domain
            .prepare_recall(&reader(), &conflicting)
            .await
            .unwrap_err()
            .code,
        "IDEMPOTENCY_CONFLICT"
    );
    assert_eq!(
        domain
            .record_delivery(&reader(), &draft.request_id, "bad-hash", &"0".repeat(64))
            .await
            .unwrap_err()
            .code,
        "DELIVERY_HASH_MISMATCH"
    );
    assert_eq!(store.sequence().unwrap(), before);
    let delivered = domain
        .record_delivery(
            &reader(),
            &draft.request_id,
            "delivered-1",
            &first.data.record.output_sha256,
        )
        .await
        .unwrap();
    assert_eq!(
        domain
            .record_delivery(
                &reader(),
                &draft.request_id,
                "delivered-1",
                &first.data.record.output_sha256
            )
            .await
            .unwrap(),
        delivered
    );
    let receipt = domain
        .recall_receipt(&reader(), &draft.request_id)
        .await
        .unwrap()
        .data;
    assert_eq!(
        receipt.record.delivery,
        DeliveryPhase::Delivered {
            request_id: "delivered-1".into()
        }
    );
    request.request_id = "replace".into();
    request.expected_revision = Some(a);
    request.draft.claim = "B".into();
    domain.propose(&request, &ingress, &p).await.unwrap();
    let mut new_draft = recall(
        &domain.active("choice").unwrap().unwrap(),
        store.sequence().unwrap(),
    );
    new_draft.request_id = "recall-2".into();
    new_draft.output = "B".into();
    new_draft.index_generation = Some("fixture-index-generation-2".into());
    new_draft.config_generation = 2;
    domain.prepare_recall(&reader(), &new_draft).await.unwrap();
    assert_eq!(
        domain
            .prepare_recall(&reader(), &draft)
            .await
            .unwrap_err()
            .code,
        "STALE_RECALL"
    );
    let backup = fixture.0.join("receipt-backup");
    store.checkpoint(&backup).await.unwrap();
    store.close().await.unwrap();
    let restored_config = resolve(
        "",
        None,
        "",
        &Paths {
            data_dir: fixture.0.join("restored"),
            socket_path: fixture.0.join("restored.sock"),
        },
    )
    .unwrap();
    let restored = Storage::restore(&restored_config, &backup).await.unwrap();
    assert_eq!(
        Domain::new(&restored)
            .recall_receipt(&reader(), &draft.request_id)
            .await
            .unwrap()
            .data,
        receipt
    );
    assert_eq!(
        active(
            &Domain::new(&restored)
                .get(&reader(), "choice", Some(a))
                .await
                .unwrap()
        )
        .memory
        .record
        .draft
        .claim,
        "A"
    );
    restored.close().await.unwrap();
    let reopened = fixture.open().await;
    let domain = Domain::new(&reopened);
    assert_eq!(
        domain
            .recall_receipt(&reader(), &draft.request_id)
            .await
            .unwrap()
            .data,
        receipt
    );
    let other = ReadContext::from_verified_binding("reader", "other-call", "run-1").unwrap();
    assert_eq!(
        domain
            .recall_receipt(&other, &draft.request_id)
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    domain
        .set_read_grant("revoke", "reader", None, Some(permission), 3)
        .await
        .unwrap();
    assert_eq!(
        domain
            .recall_receipt(&reader(), &draft.request_id)
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn scope_pages_bind_the_point_and_permission_revocation_remains_live() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    let permission = grant(&domain).await;
    let ingress = agent(Origin::Extraction);
    for name in ["one", "two", "three"] {
        let request = fact(&domain, name, name).await;
        domain
            .propose(&request, &ingress, &policy(ReviewMode::Automatic))
            .await
            .unwrap();
    }
    let at = store.sequence().unwrap();
    let first = domain
        .state(&reader(), &scope(), at, None, budget(1))
        .await
        .unwrap();
    assert_eq!(first.data.items.len(), 1);
    let cursor = first.data.next.clone().unwrap();
    let later = fact(&domain, "four", "four").await;
    domain
        .propose(&later, &ingress, &policy(ReviewMode::Automatic))
        .await
        .unwrap();
    assert_eq!(
        domain
            .state(&reader(), &scope(), at + 1, Some(&cursor), budget(1))
            .await
            .unwrap_err()
            .code,
        "INVALID_CURSOR"
    );
    assert_eq!(
        domain
            .state(
                &reader(),
                &policy(ReviewMode::Manual).scope,
                at,
                Some(&cursor),
                budget(1)
            )
            .await
            .unwrap_err()
            .code,
        "INVALID_CURSOR"
    );
    store.close().await.unwrap();
    let reopened = fixture.open().await;
    let domain = Domain::new(&reopened);
    let mut ids = vec![first.data.items[0].memory.revision.key.id.clone()];
    let mut next = Some(cursor);
    while let Some(cursor) = next {
        let page = domain
            .state(&reader(), &scope(), at, Some(&cursor), budget(1))
            .await
            .unwrap();
        assert_eq!(page.read_seq, at);
        assert!(page.data.examined <= 1);
        ids.extend(
            page.data
                .items
                .iter()
                .map(|v| v.memory.revision.key.id.clone()),
        );
        next = page.data.next;
    }
    ids.sort();
    assert_eq!(ids, ["one", "three", "two"]);
    domain
        .set_read_grant("revoke", "reader", None, Some(permission), 2)
        .await
        .unwrap();
    assert_eq!(
        domain
            .get(&reader(), "one", Some(at))
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    assert_eq!(
        domain
            .state(&reader(), &scope(), at, None, budget(4))
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    assert_eq!(
        domain
            .history(&reader(), "one", 1..=at, None, budget(4))
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    reopened.close().await.unwrap();
}

#[tokio::test]
async fn current_receipt_rechecks_wall_clock_validity_but_history_remains_readable() {
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    let mut request = fact(&domain, "expired", "time bounded decision").await;
    request.draft.valid_until_ms = Some(1);
    domain
        .propose(
            &request,
            &agent(Origin::Extraction),
            &policy(ReviewMode::Automatic),
        )
        .await
        .unwrap();
    let at = store.sequence().unwrap();
    let view = domain.active("expired").unwrap().unwrap();
    let draft = recall(&view, at);
    assert_eq!(
        domain
            .prepare_recall(&reader(), &draft)
            .await
            .unwrap_err()
            .code,
        "STALE_RECALL"
    );
    let mut historical = draft;
    historical.retrieval_mode = RetrievalMode::HistoricalState;
    historical.request_id = "expired-history".into();
    domain.prepare_recall(&reader(), &historical).await.unwrap();
    store.close().await.unwrap();
}

#[tokio::test]
async fn rule_prefix_preserves_row_and_byte_truncation_across_metadata_writes() {
    use sha2::{Digest, Sha256};
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    domain
        .set_read_grant("grant", "reader", Some(&scope()), None, 1)
        .await
        .unwrap();
    let mut names = ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"];
    names.sort_by_key(|name| Sha256::digest(name.as_bytes()));
    let rule = names[9];
    let worker = agent(Origin::Extraction);
    let auto = policy(ReviewMode::Automatic);
    let mut preference = fact(&domain, rule, "prefer A").await;
    preference.draft.kind = MemoryKind::Preference;
    domain.propose(&preference, &worker, &auto).await.unwrap();
    review_action(&domain, rule, ReviewAction::Approve, "confirmed").await;
    let scan = async |limit| {
        domain
            .applicable_rules(&reader(), &scope(), store.sequence().unwrap(), 0, limit)
            .await
            .unwrap()
    };
    for (i, &name) in names[..9].iter().enumerate() {
        let mut request = fact(&domain, name, name).await;
        request.draft.claim = "x".repeat(32 * 1024);
        domain.propose(&request, &worker, &auto).await.unwrap();
        if i == 0 || i == 8 {
            // One row exceeds the count budget, nine wide facts exceed 256 KiB.
            let limit = if i == 0 { 1 } else { 16 };
            assert_eq!(scan(limit).await, (vec![], false));
            advance_to(&store, store.sequence().unwrap() + 1).await;
            assert_eq!(scan(limit).await, (vec![], false));
            if i == 0 {
                let (rules, complete) = scan(2).await;
                assert!(complete);
                assert_eq!(rules.len(), 1);
                assert_eq!(rules[0].memory.revision.key.id, rule);
            }
        }
    }
    // Even the first record beyond the byte limit must have a valid adoption.
    use akasha_otsuge::storage::{Change, CommitRequest, RecordKey, RecordKind};
    let at = store.sequence().unwrap();
    let page = domain
        .state(
            &reader(),
            &scope(),
            at,
            None,
            PageBudget {
                limit: 16,
                max_bytes: 256 * 1024,
            },
        )
        .await
        .unwrap()
        .data;
    assert!(page.next.is_some() && page.examined < 9);
    let key = RecordKey {
        kind: RecordKind::State,
        id: format!(
            "adoption/{}",
            akasha_otsuge::capture::encode_hex(&Sha256::digest(names[page.examined].as_bytes()))
        ),
    };
    let adoption = store.current(&key).unwrap().unwrap();
    let changed = store
        .commit(&CommitRequest {
            request_id: "rewrite-overflow-adoption".into(),
            config_generation: 1,
            policy_revision: None,
            changes: vec![Change {
                key,
                expected_revision: Some(adoption.commit_seq),
                content: adoption.content,
            }],
        })
        .await
        .unwrap();
    assert_eq!(
        domain
            .applicable_rules(&reader(), &scope(), changed.commit_seq, 0, 16)
            .await
            .unwrap_err()
            .code,
        "DOMAIN_CORRUPT"
    );
    store.close().await.unwrap();
}

#[tokio::test]
async fn overlapping_state_readers_keep_the_cursor_when_a_prefix_hits_the_byte_limit() {
    use sha2::{Digest, Sha256};
    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    grant(&domain).await;
    let mut names = ["a", "b", "c", "d", "e"];
    names.sort_by_key(|name| Sha256::digest(name.as_bytes()));
    let mut at = 0;
    // Write the lowest key last so a fresh range scan starts with a future member.
    for &name in names.iter().rev() {
        let request = fact(&domain, name, name).await;
        domain
            .propose(
                &request,
                &agent(Origin::Extraction),
                &policy(ReviewMode::Automatic),
            )
            .await
            .unwrap();
        if name == names[1] {
            at = store.sequence().unwrap();
        }
    }
    let page = async |cursor, limit| {
        domain
            .state(&reader(), &scope(), at, cursor, limit)
            .await
            .unwrap()
            .data
    };
    let prefix = page(None, budget(4)).await;
    assert_eq!((prefix.examined, prefix.items.len()), (4, 3));
    for item in &prefix.items {
        assert_eq!(
            item.recorded_at_ms,
            store
                .recorded_at_ms(item.memory.revision.commit_seq)
                .unwrap()
        );
    }
    assert!(prefix.next.is_some());
    let mut small = budget(2);
    small.max_bytes = serde_json::to_vec(&prefix.items[0]).unwrap().len();
    let second = page(None, small).await;
    assert_eq!(second.examined, 1);
    assert_eq!(second.items, prefix.items[..1]);
    let rest = page(Some(second.next.as_ref().unwrap()), budget(4)).await;
    assert!(rest.next.is_none());
    assert_eq!(rest.items[..2], prefix.items[1..]);
    assert_eq!(rest.items[2].memory.revision.key.id, names[4]);
    store.close().await.unwrap();
}

#[tokio::test]
async fn sparse_state_reuses_empty_pages_at_one_read_point() {
    async fn scan(
        domain: &Domain<'_>,
        at: u64,
        mut cursor: Option<StateCursor>,
    ) -> (Vec<(String, u64)>, usize, usize, Option<StateCursor>) {
        let mut rows = Vec::new();
        let mut pages = 0;
        let mut examined = 0;
        let mut first_next = None;
        loop {
            let page = domain
                .state(&reader(), &scope(), at, cursor.as_ref(), budget(4))
                .await
                .unwrap();
            assert_eq!(page.read_seq, at);
            assert!(page.data.items.len() <= page.data.examined && page.data.examined <= 4);
            assert!(page.data.examined > 0 || page.data.next.is_none());
            examined += page.data.examined;
            pages += 1;
            for item in page.data.items {
                let revision = item.memory.revision;
                assert_eq!(item.memory.record.draft.scope, scope());
                assert_eq!(item.memory.record.lifecycle, Lifecycle::Active);
                rows.push((revision.key.id, revision.commit_seq));
            }
            if pages == 1 {
                first_next = page.data.next.clone();
            }
            if page.data.next.is_none() {
                break;
            }
            assert_ne!(page.data.next, cursor);
            cursor = page.data.next;
        }
        (rows, pages, examined, first_next)
    }

    let fixture = Fixture::new();
    let store = fixture.open().await;
    let domain = Domain::new(&store);
    let permission = grant(&domain).await;
    let mut expected = Vec::new();
    for name in ["then-a", "then-b", "then-retired"] {
        let request = fact(&domain, name, name).await;
        domain
            .propose(
                &request,
                &agent(Origin::Extraction),
                &policy(ReviewMode::Automatic),
            )
            .await
            .unwrap();
        if name != "then-retired" {
            expected.push((name.to_string(), store.sequence().unwrap()));
        }
    }
    let at = review_action(
        &domain,
        "then-retired",
        ReviewAction::Reject,
        "historical-retirement",
    )
    .await;
    for index in 0..120 {
        let name = format!("later-{index:03}");
        let req = fact(&domain, &name, &name).await;
        domain
            .propose(
                &req,
                &agent(Origin::Extraction),
                &policy(ReviewMode::Automatic),
            )
            .await
            .unwrap();
    }
    use sha2::{Digest, Sha256};
    expected.sort_by_key(|(name, _)| Sha256::digest(name.as_bytes()));
    let (cold, cold_pages, cold_keys, old_cursor) = scan(&domain, at, None).await;
    assert_eq!(cold, expected);
    assert_eq!((cold_pages, cold_keys), (31, 123));
    let cursor = old_cursor.unwrap();

    // A search at a later read point must not displace the historical traversal.
    domain
        .applicable_rules(&reader(), &scope(), store.sequence().unwrap(), 0, 4)
        .await
        .unwrap();
    let (warm, warm_pages, warm_keys, _) = scan(&domain, at, None).await;
    assert_eq!(warm, expected);
    eprintln!(
        "sparse state cold pages={cold_pages} keys={cold_keys}, warm pages={warm_pages} keys={warm_keys}"
    );
    assert_eq!((warm_pages, warm_keys), (1, 2));
    let first = domain
        .state(&reader(), &scope(), at, None, budget(1))
        .await
        .unwrap()
        .data;
    assert_eq!((first.items.len(), first.examined), (1, 1));
    assert_eq!(first.items[0].memory.revision.key.id, expected[0].0);
    let mut bytes = budget(4);
    bytes.max_bytes = serde_json::to_vec(&first.items[0]).unwrap().len();
    assert_eq!(
        domain
            .state(&reader(), &scope(), at, None, bytes)
            .await
            .unwrap()
            .data,
        first
    );
    bytes.max_bytes -= 1;
    assert_eq!(
        domain
            .state(&reader(), &scope(), at, None, bytes)
            .await
            .unwrap_err()
            .code,
        "RESULT_TOO_LARGE"
    );
    let after_first = first.next.unwrap();
    assert_eq!(
        scan(&domain, at, Some(after_first.clone())).await.0,
        expected[1..]
    );
    let continued = scan(&domain, at, Some(cursor.clone())).await.0;
    // The first cold page contained only future keys. Insert another ID strictly
    // inside that particular proven range while the store and its cache stay open.
    let new_id = "after-cache-015";
    let position = serde_json::to_value(&cursor).unwrap();
    let upper = position["after"]
        .as_str()
        .unwrap()
        .rsplit('/')
        .next()
        .unwrap();
    let upper_byte = u8::from_str_radix(&upper[..2], 16).unwrap();
    assert!(Sha256::digest(new_id.as_bytes())[0] < upper_byte);
    assert!(
        expected
            .iter()
            .all(|(id, _)| Sha256::digest(id.as_bytes())[0] > upper_byte)
    );

    // A malformed cursor sorts inside the proven prefix but still fails admission.
    let mut forged = position.clone();
    forged["after"] = json!(position["after"].as_str().unwrap().trim_end_matches(upper));
    let forged: StateCursor = serde_json::from_value(forged).unwrap();
    assert_eq!(
        domain
            .state(&reader(), &scope(), at, Some(&forged), budget(4))
            .await
            .unwrap_err()
            .code,
        "INVALID_CURSOR"
    );
    for future in [store.sequence().unwrap() + 1, u64::MAX] {
        assert_eq!(
            domain
                .state(&reader(), &scope(), future, None, budget(4))
                .await
                .unwrap_err()
                .code,
            "INVALID_READ_POINT"
        );
    }
    let later = fact(&domain, new_id, new_id).await;
    domain
        .propose(
            &later,
            &agent(Origin::Extraction),
            &policy(ReviewMode::Automatic),
        )
        .await
        .unwrap();
    let after_insert = scan(&domain, at, None).await;
    assert_eq!(after_insert.0, expected);
    assert_eq!((after_insert.1, after_insert.2), (warm_pages, warm_keys));
    let backup = fixture.0.join("state-checkpoint");
    store.checkpoint(&backup).await.unwrap();
    store.close().await.unwrap();

    let reopened = fixture.open().await;
    let domain = Domain::new(&reopened);
    // Reading only the suffix on a fresh store cannot prove the prefix empty.
    assert_eq!(scan(&domain, at, Some(after_first)).await.0, expected[1..]);
    assert_eq!(scan(&domain, at, None).await.0, expected);
    assert_eq!(scan(&domain, at, Some(cursor.clone())).await.0, continued);
    let now = reopened.sequence().unwrap();
    let current = scan(&domain, now, None).await.0;
    assert_eq!(current.len(), 123);
    assert!(
        current
            .iter()
            .any(|(id, revision)| id == new_id && *revision == now)
    );
    assert_eq!(scan(&domain, at, None).await.0, expected);
    domain
        .set_read_grant("revoke", "reader", None, Some(permission), 3)
        .await
        .unwrap();
    assert_eq!(
        domain
            .state(&reader(), &scope(), at, None, budget(4))
            .await
            .unwrap_err()
            .code,
        "READ_DENIED"
    );
    reopened.close().await.unwrap();
    let config = resolve(
        "",
        None,
        "",
        &Paths {
            data_dir: fixture.0.join("restored"),
            socket_path: fixture.0.join("restored.sock"),
        },
    )
    .unwrap();
    let restored = Storage::restore(&config, &backup).await.unwrap();
    let domain = Domain::new(&restored);
    let (restored_rows, pages, keys, _) = scan(&domain, at, None).await;
    assert_eq!(restored_rows, expected);
    assert_eq!((pages, keys), (31, 124));
    assert_eq!(scan(&domain, at, Some(cursor)).await.0, continued);
    restored.close().await.unwrap();
}
