use super::tests::fixture;
use super::*;

async fn next(
    service: &Service,
    scan: &mut [String],
    index: usize,
    owned: &BTreeSet<String>,
    wait: &mut ScanWait,
) -> Option<String> {
    service
        .claim_next(scan, index, owned, wait)
        .await
        .unwrap()
        .map(|(id, _)| id)
}

async fn submit_search(service: &Arc<Service>, scope: &Scope, id: &str) {
    service
        .submit_retrieval(
            id.into(),
            crate::retrieval::Request::Search {
                query: "needle".into(),
                scope: scope.clone(),
            },
        )
        .await
        .unwrap();
}

#[tokio::test]
async fn capture_transitions_reuse_only_published_job_and_active_heads() {
    use crate::storage::crash_tests::TRANSACTION_BEGINS;

    let (root, service, binding) =
        fixture("published-heads", "[runtime]\nmax_concurrent_jobs=1").await;
    let id = "capture";
    let path = root.0.join("capture.jsonl");
    let frame = json!({"schema_version":1,"event":{
        "event_id":id,"source_version":"1","runtime_instance":"test","branch":"main",
        "parent":null,"fork_cutoff":null,"event_time_ms":null,"observed_time_ms":1,
        "visibility":"tool","kind":{"kind":"execution"},"text":"x".repeat(4096)
    },"raw_hex":"78".repeat(4096)});
    std::fs::write(&path, format!("{frame}\n")).unwrap();
    let storage = &service.storage;
    let poll = |state: &str| {
        let rows = TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            let rows = [job_key(id), active_key()]
                .map(|key| storage.current_for_poll(&key).unwrap().unwrap());
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 0, "{state}");
            rows
        });
        for row in &rows {
            assert_eq!(storage.current(&row.key).unwrap().as_ref(), Some(row));
        }
        assert_eq!(Service::decode_job(id, &rows[0]).unwrap().state, state);
        rows
    };
    let before = storage.sequence().unwrap();
    service.submit(id.into(), binding, path).await.unwrap();
    let [queued, active] = poll("queued");
    assert!(service.claim(id, 0).await.unwrap());
    let [running, unchanged] = poll("running");
    assert_eq!(unchanged, active);
    service.clone().execute_job(id.into()).await.unwrap();
    let [done, empty] = poll("succeeded");
    assert_eq!(empty.content, "[]");
    assert_eq!(done.commit_seq, before + 8);
    for row in [&queued, &active, &running] {
        assert_eq!(
            storage.at(&row.key, row.commit_seq).unwrap().as_ref(),
            Some(row)
        );
    }

    // Replaying the original storage request must not republish either old head.
    service
        .save_job(
            &Service::decode_job(id, &queued).unwrap(),
            None,
            vec![Change {
                key: active.key,
                expected_revision: active.previous,
                content: active.content,
            }],
        )
        .await
        .unwrap();
    assert_eq!(storage.sequence().unwrap(), done.commit_seq);
    assert_eq!(poll("succeeded"), [done, empty]);
    storage.close().await.unwrap();
}

#[tokio::test]
async fn admission_reuses_queued_heads_until_claim() {
    let (root, service, binding) = fixture("hot-queue", "[runtime]\nmax_queued_jobs=1").await;
    let submit = |id: &str| service.submit(id.into(), binding.clone(), root.0.join(id));
    submit("first").await.unwrap();
    assert_eq!(submit("second").await.unwrap_err().0, "RESOURCE_BUSY");
    let hits = service.storage.head_hits().await;
    assert_eq!(submit("second").await.unwrap_err().0, "RESOURCE_BUSY");
    // Admission also reuses the active list. Claim only changes the job itself.
    assert_eq!(service.storage.head_hits().await, hits + 3);
    assert!(service.claim("first", 0).await.unwrap());
    assert_eq!(service.storage.head_hits().await, hits + 4);
    assert_eq!(service.active().unwrap().1, ["first"]);
    assert_eq!(service.storage.head_hits().await, hits + 5);
    assert_eq!(service.job("first").unwrap().1.state, "running");
    assert_eq!(submit("second").await.unwrap()["state"], "queued");
    assert_eq!(service.active().unwrap().1, ["first", "second"]);
    service.cancel_job("first".into()).await.unwrap();
    assert!(service.job("first").unwrap().1.cancel_requested);
    service.cancel_job("second".into()).await.unwrap();
    assert_eq!(service.active().unwrap().1, ["first"]);
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn serial_search_yields_only_to_its_waiting_captures() {
    check_serial_searches("serial-captures", &["search"]).await;
}

#[tokio::test]
async fn serial_capture_preserves_every_search_it_passes_across_reopen() {
    check_serial_searches("serial-crossed", &["search", "successor"]).await;
}

async fn check_serial_searches(name: &str, searches: &[&str]) {
    let (root, mut service, binding) = fixture(name, "[runtime]\nmax_concurrent_jobs=1").await;
    for id in searches {
        submit_search(&service, &binding.scope, id).await;
    }
    for id in ["first", "second"] {
        service
            .submit(id.into(), binding.clone(), root.0.join(id))
            .await
            .unwrap();
    }
    for expected in ["first", "second"]
        .into_iter()
        .chain(searches.iter().copied())
        .chain(["late"])
    {
        let mut scan = service.active().unwrap().1;
        let mut wait = ScanWait::Clear;
        let started = next(&service, &mut scan, 0, &BTreeSet::new(), &mut wait).await;
        assert_eq!(started.as_deref(), Some(expected));
        if expected == "first" {
            service
                .submit("late".into(), binding.clone(), root.0.join("late"))
                .await
                .unwrap();
        }
        let occupied = BTreeSet::from([expected.to_string()]);
        for i in 1..scan.len() {
            assert!(
                next(&service, &mut scan, i, &occupied, &mut wait)
                    .await
                    .is_none()
            );
        }
        let (revision, job) = service.job(expected).unwrap();
        service
            .finish_job(job, revision, "succeeded", None)
            .await
            .unwrap();
        if expected == "first" {
            service.close(Ok(())).await.unwrap();
            service = reopen_service(service).await.unwrap();
        }
    }
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn serial_capture_only_protects_searches_it_actually_passes() {
    let (root, service, binding) =
        fixture("serial-delayed", "[runtime]\nmax_concurrent_jobs=1").await;
    for id in ["oldest", "cancelled", "next"] {
        submit_search(&service, &binding.scope, id).await;
    }
    for id in ["retry", "ready"] {
        service
            .submit(id.into(), binding.clone(), root.0.join(id))
            .await
            .unwrap();
    }
    submit_search(&service, &binding.scope, "trailing").await;
    let (revision, mut retry) = service.job("retry").unwrap();
    retry.retry_at_ms = ipc::now_ms().unwrap() + 60_000;
    service
        .save_job(&retry, Some(revision), vec![])
        .await
        .unwrap();
    let mut scan = service.active().unwrap().1;
    service.cancel_job("cancelled".into()).await.unwrap();
    let mut wait = ScanWait::Clear;
    let owned = BTreeSet::new();
    assert!(
        next(&service, &mut scan, 0, &owned, &mut wait)
            .await
            .is_none()
    );
    assert_eq!(scan[0], "retry");
    assert_eq!(service.admission.lock().await.turns.len(), 1);
    assert_eq!(
        next(&service, &mut scan, 1, &owned, &mut wait)
            .await
            .as_deref(),
        Some("ready")
    );
    {
        let admission = service.admission.lock().await;
        assert_eq!(admission.turns.len(), 2);
        assert!(Arc::ptr_eq(
            &admission.turns["oldest"],
            &admission.turns["next"]
        ));
    }
    service.storage.close().await.unwrap();
}

#[test]
fn serial_capture_respects_intervening_turns_and_maintenance() {
    let arrivals = Arc::new(MixedQueue {
        searches: BTreeSet::from(["older".into(), "waiting".into()]),
        captures: BTreeSet::from(["late".into()]),
    });
    let mut turns = CaptureTurns::from([("waiting".into(), Arc::default())]);
    let mut scan = ["older".into(), "waiting".into(), "late".into()];
    arrivals
        .choose(
            &mut scan,
            0,
            &BTreeSet::new(),
            1,
            &mut turns,
            || unreachable!(),
        )
        .unwrap();
    assert_eq!(scan, ["older", "waiting", "late"]);

    let mut turns = CaptureTurns::new();
    let mut scan = [
        "older".into(),
        "waiting".into(),
        "maintenance".into(),
        "late".into(),
    ];
    arrivals
        .choose(&mut scan, 0, &BTreeSet::new(), 1, &mut turns, || {
            Ok(vec!["maintenance".into()])
        })
        .unwrap();
    assert_eq!(scan, ["older", "waiting", "maintenance", "late"]);
    assert!(!turns.contains_key("waiting"));
}

#[test]
fn a_free_serial_slot_protects_each_search_that_individually_declines() {
    let mut turns = CaptureTurns::new();
    let empty = Arc::new(MixedQueue::default());
    let mut scan = ["older".into(), "waiting".into()];
    // Both running records exceed the remaining disk reserve, leaving the slot free.
    for i in 0..scan.len() {
        empty
            .choose(
                &mut scan,
                i,
                &BTreeSet::new(),
                1,
                &mut turns,
                || unreachable!(),
            )
            .unwrap();
    }
    turns.remove("older");
    let arrivals = Arc::new(MixedQueue {
        searches: BTreeSet::from(["waiting".into()]),
        captures: BTreeSet::from(["late".into()]),
    });
    let mut scan = ["waiting".into(), "late".into()];
    arrivals
        .choose(
            &mut scan,
            0,
            &BTreeSet::new(),
            1,
            &mut turns,
            || unreachable!(),
        )
        .unwrap();
    assert_eq!(scan[0], "waiting");
}

#[tokio::test]
async fn mixed_scan_reconsiders_the_oldest_search_after_a_cap_raise() {
    check_cap_change(1, "mixed-cap-raise").await;
}

#[tokio::test]
async fn mixed_scan_reconsiders_the_oldest_search_after_a_cap_drop() {
    check_cap_change(3, "mixed-cap-drop").await;
}

async fn check_cap_change(initial: usize, name: &str) {
    let config = format!("[runtime]\nmax_concurrent_jobs={initial}\n");
    let (root, service, binding) = fixture(name, &config).await;
    for id in ["running", "oldest", "successor"] {
        submit_search(&service, &binding.scope, id).await;
    }
    service
        .submit("capture".into(), binding, root.0.join("file"))
        .await
        .unwrap();
    assert!(service.claim("running", 0).await.unwrap());
    let owned = BTreeSet::from(["running".into()]);
    let mut scan = service.active().unwrap().1;
    let mut earlier = ScanWait::Clear;
    service.resources.set_fixture_sample(Some((512 << 20, 0)));
    assert!(
        next(&service, &mut scan, 1, &owned, &mut earlier)
            .await
            .is_none()
    );
    std::fs::write(
        &service.config_path,
        format!(
            "[access]\nread_roots=[{:?}]\n[runtime]\nmax_concurrent_jobs=2\n",
            root.0
        ),
    )
    .unwrap();
    assert_eq!(service.reload().await.unwrap()["status"], "applied");
    assert!(
        next(&service, &mut scan, 2, &owned, &mut earlier)
            .await
            .is_none()
    );
    service.resources.set_fixture_sample(Some((1 << 20, 0)));
    let mut scan = service.active().unwrap().1;
    assert_eq!(
        next(&service, &mut scan, 1, &owned, &mut ScanWait::Clear)
            .await
            .as_deref(),
        Some("capture"),
        "initial cap {initial}"
    );
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn mixed_scan_can_share_with_a_capture_after_an_older_search_declines() {
    let (root, service, binding) = fixture(
        "mixed-pressure-searches",
        "[runtime]\nmax_concurrent_jobs=2\n",
    )
    .await;
    for id in ["running", "oldest", "successor"] {
        submit_search(&service, &binding.scope, id).await;
    }
    assert!(service.claim("running", 0).await.unwrap());
    let owned = BTreeSet::from(["running".into()]);
    service.resources.set_fixture_sample(Some((512 << 20, 0)));
    let mut scan = service.active().unwrap().1;
    assert!(
        next(&service, &mut scan, 1, &owned, &mut ScanWait::Clear)
            .await
            .is_none()
    );
    service.resources.set_fixture_sample(Some((1 << 20, 0)));
    service
        .submit("capture".into(), binding, root.0.join("file"))
        .await
        .unwrap();
    service.resources.set_fixture_sample(Some((512 << 20, 0)));
    let mut scan = service.active().unwrap().1;
    let mut earlier = ScanWait::Clear;
    assert!(
        next(&service, &mut scan, 1, &owned, &mut earlier)
            .await
            .is_none()
    );
    service.resources.set_fixture_sample(Some((1 << 20, 0)));
    assert!(
        next(&service, &mut scan, 2, &owned, &mut earlier)
            .await
            .is_none()
    );
    let mut fresh = service.active().unwrap().1;
    assert_eq!(
        next(&service, &mut fresh, 1, &owned, &mut ScanWait::Clear)
            .await
            .as_deref(),
        Some("oldest")
    );
    let (revision, old) = service.job("oldest").unwrap();
    service
        .finish_job(old, revision, "succeeded", None)
        .await
        .unwrap();
    let mut fresh = service.active().unwrap().1;
    assert_eq!(
        next(&service, &mut fresh, 1, &owned, &mut ScanWait::Clear)
            .await
            .as_deref(),
        Some("capture")
    );
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn mixed_scan_capacity_change_preserves_the_first_pure_search() {
    let (root, service, binding) =
        fixture("pure-cap-change", "[runtime]\nmax_concurrent_jobs=1").await;
    for id in ["running", "oldest", "second", "third"] {
        submit_search(&service, &binding.scope, id).await;
    }
    assert!(service.claim("running", 0).await.unwrap());
    let mut owned = BTreeSet::from(["running".into()]);
    let mut scan = service.active().unwrap().1;
    let mut earlier = ScanWait::Clear;
    assert!(
        next(&service, &mut scan, 1, &owned, &mut earlier)
            .await
            .is_none()
    );
    std::fs::write(
        &service.config_path,
        format!(
            "[access]\nread_roots=[{:?}]\n[runtime]\nmax_concurrent_jobs=2\n",
            root.0
        ),
    )
    .unwrap();
    service.reload().await.unwrap();
    for i in 2..scan.len() {
        if let Some(started) = next(&service, &mut scan, i, &owned, &mut earlier).await {
            owned.insert(started);
        }
    }
    assert_eq!(owned, BTreeSet::from(["running".into()]));
    let mut fresh = service.active().unwrap().1;
    assert_eq!(
        next(&service, &mut fresh, 1, &owned, &mut ScanWait::Clear)
            .await
            .as_deref(),
        Some("oldest")
    );
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn mixed_scan_does_not_promote_a_late_capture_for_a_cancelled_search() {
    let (root, service, binding) =
        fixture("retired-search-cursor", "[runtime]\nmax_concurrent_jobs=2").await;
    for id in ["running", "retired", "waiting"] {
        submit_search(&service, &binding.scope, id).await;
    }
    assert!(service.claim("running", 0).await.unwrap());
    service
        .submit("late".into(), binding, root.0.join("file"))
        .await
        .unwrap();
    let mut scan = service.active().unwrap().1;
    service.cancel_job("retired".into()).await.unwrap();
    let owned = BTreeSet::from(["running".into()]);
    assert!(
        next(&service, &mut scan, 1, &owned, &mut ScanWait::Clear)
            .await
            .is_none()
    );
    assert_eq!(
        next(&service, &mut scan, 2, &owned, &mut ScanWait::Clear)
            .await
            .as_deref(),
        Some("late")
    );
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn mixed_scan_revisits_a_capture_after_global_pressure_clears() {
    for promoted in [false, true] {
        let (root, service, binding) =
            fixture("capture-pressure", "[runtime]\nmax_concurrent_jobs=2").await;
        submit_search(&service, &binding.scope, "running").await;
        if promoted {
            submit_search(&service, &binding.scope, "waiting").await;
        }
        service
            .submit("capture".into(), binding.clone(), root.0.join("file"))
            .await
            .unwrap();
        if !promoted {
            submit_search(&service, &binding.scope, "waiting").await;
        }
        assert!(service.claim("running", 0).await.unwrap());
        let owned = BTreeSet::from(["running".into()]);
        let mut scan = service.active().unwrap().1;
        let mut earlier = ScanWait::Clear;
        service.resources.set_fixture_sample(Some((512 << 20, 0)));
        assert!(
            next(&service, &mut scan, 1, &owned, &mut earlier)
                .await
                .is_none()
        );
        service.resources.set_fixture_sample(Some((1 << 20, 0)));
        assert!(
            next(&service, &mut scan, 2, &owned, &mut earlier)
                .await
                .is_none()
        );
        let mut fresh = service.active().unwrap().1;
        assert_eq!(
            next(&service, &mut fresh, 1, &owned, &mut ScanWait::Clear)
                .await
                .as_deref(),
            Some("capture")
        );
        service.storage.close().await.unwrap();
    }
}

#[tokio::test]
async fn mixed_scan_retires_a_search_expiring_during_admission() {
    let (_root, service, binding) = fixture("mixed-late-expiry", "").await;
    service
        .submit_retrieval(
            "oldest".into(),
            crate::retrieval::Request::Search {
                query: "needle".into(),
                scope: binding.scope,
            },
        )
        .await
        .unwrap();
    let (revision, mut oldest) = service.local_job("oldest").unwrap();
    // The save and submission can share a millisecond. Make the job ready at inspection.
    let inspected_at_ms = ipc::now_ms().unwrap() - 1;
    oldest.accepted_at_ms = inspected_at_ms;
    oldest.retry_at_ms = inspected_at_ms;
    oldest.queue_deadline_ms = inspected_at_ms + 1;
    service
        .save_job(&oldest, Some(revision), vec![])
        .await
        .unwrap();
    let mut admission = service.admission.lock().await;
    assert!(
        !service
            .claim_locked(
                service.local_job("oldest").unwrap(),
                0,
                &mut admission,
                &service.config.pin(),
                &mut ScanWait::Clear,
                inspected_at_ms
            )
            .await
            .unwrap()
    );
    assert_eq!(
        service.job("oldest").unwrap().1.error.as_deref(),
        Some("QUEUE_TIMEOUT")
    );
    assert!(!service.active().unwrap().1.iter().any(|id| id == "oldest"));
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn mixed_scan_full_of_searches_only_protects_the_oldest_before_a_capture_arrives() {
    let (root, service, binding) = fixture(
        "mixed-pure-backlog",
        "[runtime]\nmax_concurrent_jobs=2\nmax_queued_jobs=256",
    )
    .await;
    let searches = (0..200).map(|i| format!("search{i}")).collect::<Vec<_>>();
    for id in &searches {
        submit_search(&service, &binding.scope, id).await;
    }
    for id in &searches[..2] {
        assert!(service.claim(id, 0).await.unwrap());
    }
    let mut owned = BTreeSet::from([searches[0].clone(), searches[1].clone()]);
    let mut scan = service.active().unwrap().1;
    let mut earlier = ScanWait::Clear;
    for i in 2..scan.len() {
        assert!(
            next(&service, &mut scan, i, &owned, &mut earlier)
                .await
                .is_none()
        );
    }
    assert_eq!(
        service
            .admission
            .lock()
            .await
            .turns
            .keys()
            .collect::<Vec<_>>(),
        [&searches[2]],
    );
    service
        .submit("late".into(), binding, root.0.join("file"))
        .await
        .unwrap();
    for (index, expected) in [(1, searches[2].as_str()), (2, "late")] {
        let done = &searches[index];
        let (revision, job) = service.job(done).unwrap();
        service
            .finish_job(job, revision, "succeeded", None)
            .await
            .unwrap();
        owned.remove(done);
        let mut fresh = service.active().unwrap().1;
        if index == 1 {
            service.resources.set_fixture_sample(Some((512 << 20, 0)));
            let mut pressure_scan = fresh.clone();
            let mut blocked = ScanWait::Clear;
            for i in 1..pressure_scan.len() {
                assert!(
                    next(&service, &mut pressure_scan, i, &owned, &mut blocked)
                        .await
                        .is_none()
                );
            }
            // A change in global pressure will revisit the same oldest search.
            assert_eq!(service.admission.lock().await.turns.len(), 1);
            service.resources.set_fixture_sample(Some((1 << 20, 0)));
        }
        let started = next(&service, &mut fresh, 1, &owned, &mut ScanWait::Clear)
            .await
            .unwrap();
        assert_eq!(started, expected);
        owned.insert(started);
    }
    service.storage.close().await.unwrap();
}

#[test]
fn a_younger_turn_does_not_hide_the_oldest_search_on_a_later_scan() {
    let mut turns = CaptureTurns::new();
    let running = BTreeSet::from(["running".into()]);
    let with_early = Arc::new(MixedQueue {
        searches: BTreeSet::from(["running".into(), "oldest".into(), "next".into()]),
        captures: BTreeSet::from(["early".into()]),
    });
    // The older claim failed individually when two slots were free; then the cap dropped.
    let mut scan = ["oldest".into(), "next".into(), "early".into()];
    with_early
        .choose(&mut scan, 1, &running, 2, &mut turns, || unreachable!())
        .unwrap();
    assert_eq!(scan[1], "early");
    assert!(turns.contains_key("next"));

    // The previously blocked oldest search cannot let a new capture pass next.
    let with_late = Arc::new(MixedQueue {
        searches: with_early.searches.clone(),
        captures: BTreeSet::from(["late".into()]),
    });
    let mut scan = [
        "running".into(),
        "oldest".into(),
        "next".into(),
        "late".into(),
    ];
    with_late
        .choose(
            &mut scan,
            1,
            &running,
            2,
            &mut turns.clone(),
            || unreachable!(),
        )
        .unwrap();
    assert_eq!(scan, ["running", "oldest", "next", "late"]);

    // Early completed; the still oversized oldest search encounters the last slot on its own.
    let mut scan = ["running".into(), "oldest".into(), "next".into()];
    Arc::new(MixedQueue::default())
        .choose(&mut scan, 1, &running, 2, &mut turns, || unreachable!())
        .unwrap();
    turns.remove("next");
    let mut scan = ["running".into(), "oldest".into(), "late".into()];
    with_late
        .choose(&mut scan, 1, &running, 2, &mut turns, || unreachable!())
        .unwrap();
    assert_eq!(scan[1], "oldest");
}

#[tokio::test]
async fn a_capture_cannot_take_an_earlier_maintenance_slot_after_pressure_clears() {
    let (root, service, binding) =
        fixture("maintenance-pressure", "[runtime]\nmax_concurrent_jobs=2").await;
    service
        .submit_retrieval("maintenance".into(), crate::retrieval::Request::Sync)
        .await
        .unwrap();
    service
        .submit("capture".into(), binding, root.0.join("file"))
        .await
        .unwrap();
    let owned = BTreeSet::from(["running".into()]);
    let mut scan = service.active().unwrap().1;
    let mut earlier = ScanWait::Clear;
    service.resources.set_fixture_sample(Some((512 << 20, 0)));
    assert!(
        next(&service, &mut scan, 0, &owned, &mut earlier)
            .await
            .is_none()
    );
    service.resources.set_fixture_sample(Some((1 << 20, 0)));
    assert!(
        next(&service, &mut scan, 1, &owned, &mut earlier)
            .await
            .is_none()
    );
    let mut fresh = service.active().unwrap().1;
    assert_eq!(
        next(&service, &mut fresh, 0, &owned, &mut ScanWait::Clear)
            .await
            .as_deref(),
        Some("maintenance")
    );
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn reaching_a_retry_boundary_cannot_release_a_shared_scan_waiter() {
    let (root, service, binding) = fixture("retry-scan-boundary", "").await;
    submit_search(&service, &binding.scope, "older").await;
    service
        .submit("retry".into(), binding, root.0.join("file"))
        .await
        .unwrap();
    let (revision, mut job) = service.local_job("retry").unwrap();
    let now = ipc::now_ms().unwrap();
    job.retry_at_ms = now;
    let mut admission = service.admission.lock().await;
    assert!(
        !service
            .claim_locked(
                (revision, job),
                0,
                &mut admission,
                &service.config.pin(),
                &mut ScanWait::Waiting("older".into()),
                now,
            )
            .await
            .unwrap()
    );
    assert_eq!(service.job("retry").unwrap().1.attempt, 0);
    drop(admission);
    service.storage.close().await.unwrap();
}

#[tokio::test]
async fn cancelling_deferred_maintenance_preserves_the_search_that_followed_it() {
    let (root, service, binding) = fixture(
        "maintenance-search-turn",
        "[runtime]\nmax_concurrent_jobs=2",
    )
    .await;
    submit_search(&service, &binding.scope, "running").await;
    assert!(service.claim("running", 0).await.unwrap());
    service
        .submit_retrieval("maintenance".into(), crate::retrieval::Request::Sync)
        .await
        .unwrap();
    submit_search(&service, &binding.scope, "waiting").await;
    let mut scan = service.active().unwrap().1;
    let owned = BTreeSet::from(["running".into()]);
    let mut wait = ScanWait::Clear;
    service.resources.set_fixture_sample(Some((512 << 20, 0)));
    for index in 1..scan.len() {
        assert!(
            next(&service, &mut scan, index, &owned, &mut wait)
                .await
                .is_none()
        );
    }
    service.cancel_job("maintenance".into()).await.unwrap();
    service.resources.set_fixture_sample(Some((1 << 20, 0)));
    service
        .submit("late".into(), binding, root.0.join("file"))
        .await
        .unwrap();
    let mut fresh = service.active().unwrap().1;
    assert_eq!(
        next(&service, &mut fresh, 1, &owned, &mut ScanWait::Clear)
            .await
            .as_deref(),
        Some("waiting")
    );
    service.storage.close().await.unwrap();
}
