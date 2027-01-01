use super::*;
#[cfg(test)]
use crate::capture::ReconcileReport;
use crate::capture::{Capture, PendingReason};
use crate::domain::{Domain, ReadContext, Scope};
use crate::ipc::CaptureInput;
use crate::storage::{
    Change, CommitRequest, MAX_RECORD_CONTENT_BYTES, RecordKey, RecordKind, hash,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
#[path = "consult.rs"]
pub(super) mod consult;
#[path = "extraction.rs"]
mod extraction;
#[cfg(test)]
#[path = "extraction_tests.rs"]
mod extraction_tests;
#[path = "grill.rs"]
mod grill;
#[path = "grill_choice.rs"]
mod grill_choice;
#[cfg(test)]
#[path = "grill_tests.rs"]
mod grill_tests;
#[cfg(test)]
#[path = "import_tests.rs"]
mod import_tests;
#[path = "incident.rs"]
mod incident;
#[path = "models.rs"]
mod models;
#[path = "outcome.rs"]
mod outcome;
// Compile the isolated offline observer against the scheduler in local test builds.
#[cfg(test)]
#[allow(dead_code)]
mod reference_check {
    include!("../../scripts/evaluation/reference_service.rs");
}
#[path = "retrieval.rs"]
mod retrieval;

enum JobInput {
    Capture(CaptureInput, PathBuf),
    Model(crate::provider::Plan),
    Retrieval(crate::retrieval::Request),
    Consult(consult::Plan),
    Extraction(crate::extraction::Plan),
    Grill(crate::grill::Plan),
}

const MAX_ACTIVE: usize = 256;
pub(super) const MAX_RUNNING: usize = 16;
const MAX_ATTEMPTS: u32 = 3;

#[cfg(test)]
#[path = "job_admission_tests.rs"]
mod admission_tests;

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        pub(super) static PATH_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        pub(super) static JOB_ORIGINS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    pub(super) struct Fixture(pub(super) PathBuf);
    impl Drop for Fixture {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).unwrap();
        }
    }
    pub(super) async fn fixture(name: &str, extra: &str) -> (Fixture, Arc<Service>, CaptureInput) {
        let fixture =
            Fixture(std::env::temp_dir().join(format!("akasha-job-{name}-{}", std::process::id())));
        let (service, binding) = service_at(&fixture.0, extra).await;
        (fixture, service, binding)
    }
    pub(super) async fn service_at(
        root: &std::path::Path,
        extra: &str,
    ) -> (Arc<Service>, CaptureInput) {
        private_dir(root).unwrap();
        let input = format!("[access]\nread_roots=[{root:?}]\n{extra}");
        std::fs::write(root.join("config.toml"), &input).unwrap();
        let initial = crate::config::resolve(
            &input,
            None,
            "",
            &crate::config::Paths {
                data_dir: root.join("data"),
                socket_path: root.join("run/socket"),
            },
        )
        .unwrap();
        let storage = Arc::new(Storage::open(&initial).await.unwrap());
        let manager = configuration::open(&storage, initial).await.unwrap();
        let service = Arc::new(Service {
            storage,
            resources: Arc::new(resources::Resources::fixture()),
            config: manager,
            config_path: root.join("config.toml"),
            profile: None,
            admission: Mutex::default(),
            executing: AtomicUsize::new(0),
            operations: Mutex::new(JoinSet::new()),
            last_config: Mutex::new(None),
            stop: Notify::new(),
            scheduler_wake: Notify::new(),
            job_changed: Notify::new(),
            stopping: std::sync::atomic::AtomicBool::new(false),
            reopen_ready: std::sync::atomic::AtomicBool::new(false),
            instance: "new-daemon".into(),
            providers: crate::provider::Client::new().unwrap(),
            native_index_slots: Arc::new(Semaphore::new(MAX_RUNNING)),
            runner_slots: Arc::new(Semaphore::new(16)),
            notification_slots: Arc::new(Semaphore::new(1)),
            search_index: Mutex::default(),
            index_builder: Mutex::new(()),
            index_epoch: std::sync::atomic::AtomicU64::new(0),
            batch_gate: Mutex::new(None),
            outcome_payload_reads: std::sync::atomic::AtomicU64::new(0),
        });
        let scope = owner_scope();
        Domain::new(&service.storage)
            .ensure_local_reader(&scope.user, &scope, service.config.pin().generation())
            .await
            .unwrap();
        let binding: CaptureInput = serde_json::from_value(json!({
            "source":{"adapter":"fixture","profile":"test","session":"session","thread":"thread","agent":"agent"},
            "scope":scope,"stream":"stream","coverage":"available_payloads"
        })).unwrap();
        (service, binding)
    }

    #[test]
    fn later_captures_cannot_extend_the_wait_of_an_older_search() {
        let names = |items: &[&str]| items.iter().map(|s| s.to_string()).collect::<BTreeSet<_>>();
        let occupied = names(&["running"]);
        let admitted = Arc::new(MixedQueue {
            captures: names(&["first"]),
            searches: names(&["running", "waiting"]),
        });
        let mut turn = CaptureTurns::new();
        let mut ids = ["waiting".to_string(), "first".to_string()];
        admitted
            .choose(&mut ids, 0, &occupied, 2, &mut turn, || unreachable!())
            .unwrap();
        assert_eq!(ids, ["first", "waiting"]);

        let arrivals = Arc::new(MixedQueue {
            captures: names(&["later", "newest"]),
            searches: names(&["running", "waiting"]),
        });
        let mut ids = [
            "waiting".to_string(),
            "later".to_string(),
            "newest".to_string(),
        ];
        arrivals
            .choose(&mut ids, 0, &occupied, 2, &mut turn, || unreachable!())
            .unwrap();
        assert_eq!(ids, ["waiting", "later", "newest"]);

        let mut turn = CaptureTurns::new();
        let full = names(&["running", "first"]);
        let mut ids = ["waiting".to_string(), "first".to_string()];
        admitted
            .choose(&mut ids, 0, &full, 2, &mut turn, || unreachable!())
            .unwrap();
        let mut ids = ["waiting".to_string(), "later".to_string()];
        arrivals
            .choose(&mut ids, 0, &occupied, 2, &mut turn, || unreachable!())
            .unwrap();
        assert_eq!(ids, ["waiting", "later"]);

        let mut ids = [
            "waiting".to_string(),
            "maintenance".to_string(),
            "first".to_string(),
        ];
        admitted
            .choose(&mut ids, 0, &occupied, 2, &mut CaptureTurns::new(), || {
                Ok(vec!["maintenance".into()])
            })
            .unwrap();
        assert_eq!(ids, ["waiting", "maintenance", "first"]);
        // Freeze the search's cohort on a full queue without reading the active
        // list to decide a promotion that cannot run yet.
        let full = names(&["running", "other"]);
        admitted
            .choose(
                &mut ids,
                0,
                &full,
                2,
                &mut CaptureTurns::new(),
                || unreachable!(),
            )
            .unwrap();
        assert_eq!(ids, ["waiting", "maintenance", "first"]);
        let mut ids = ["waiting".to_string(), "first".to_string()];
        admitted
            .choose(
                &mut ids,
                0,
                &occupied,
                1,
                &mut CaptureTurns::new(),
                || unreachable!(),
            )
            .unwrap();
        assert_eq!(ids, ["waiting", "first"]);
    }

    #[tokio::test]
    async fn notification_admission_rechecks_memory_after_waiting() {
        let (_root, service, _) = fixture("limit-repair", "").await;
        let admission = service.admission.lock().await;
        let mut scan = 0;
        let mut after = None;
        {
            let mut pending =
                std::pin::pin!(service.advance_notifications(&mut scan, &mut after, true, true));
            assert!(futures::poll!(&mut pending).is_pending());
            service
                .resources
                .set_fixture_sample(Some((512 * 1024 * 1024, 0)));
            drop(admission);
            assert!(matches!(pending.await, Ok((false, None))));
        }
        assert_eq!(scan, 0);
        assert_eq!(service.resources.status()["sample_count"], 1);
        service.resources.set_fixture_sample(Some((1024 * 1024, 0)));
        assert!(
            service
                .advance_notifications(&mut scan, &mut after, true, true)
                .await
                .unwrap()
                .0
        );
        assert_eq!(service.resources.status()["sample_count"], 2);
        service.close(Ok(())).await.unwrap();
    }

    #[tokio::test]
    async fn a_search_can_first_wait_for_a_slot_without_any_capture() {
        for (cap, running, pressure) in [(2, 2, false), (2, 1, true), (3, 1, true), (2, 1, false)] {
            let config = format!("[runtime]\nmax_concurrent_jobs={cap}\n");
            let (root, service, binding) = fixture("empty-capture-cohort", &config).await;
            for id in ["running", "waiting"] {
                service
                    .submit_retrieval(
                        id.into(),
                        crate::retrieval::Request::Search {
                            query: "needle".into(),
                            scope: binding.scope.clone(),
                        },
                    )
                    .await
                    .unwrap();
            }
            assert!(service.claim("running", 0).await.unwrap());
            let owned = BTreeSet::from(["running".to_string()]);
            let mut occupied = owned.clone();
            if running == 2 {
                occupied.insert("other".into());
            }
            if pressure {
                service
                    .resources
                    .set_fixture_sample(Some((512 * 1024 * 1024, 0)));
                assert!(!service.memory_available().await);
            }
            let mut ids = service.active().unwrap().1;
            let claimed = service
                .claim_next(&mut ids, 1, &occupied, &mut ScanWait::Clear)
                .await
                .unwrap();
            if running < cap && !pressure {
                assert_eq!(claimed, Some(("waiting".into(), false)));
                assert!(service.admission.lock().await.turns.is_empty());
                service.storage.close().await.unwrap();
                continue;
            }
            assert!(claimed.is_none());
            assert_eq!(
                service.admission.lock().await.turns.contains_key("waiting"),
                running + 1 >= cap
            );
            assert!(service.job("waiting").unwrap().1.started_at_ms.is_none());

            service.resources.set_fixture_sample(Some((1024 * 1024, 0)));
            service
                .submit("later".into(), binding, root.0.join("file"))
                .await
                .unwrap();
            let mut ids = service.active().unwrap().1;
            assert_eq!(
                service
                    .claim_next(&mut ids, 1, &owned, &mut ScanWait::Clear)
                    .await
                    .unwrap(),
                Some(("waiting".into(), false))
            );
            assert!(service.job("later").unwrap().1.started_at_ms.is_none());
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn retiring_the_oldest_search_releases_its_turn_within_the_scan() {
        for cancelled in [true, false] {
            let (root, service, binding) =
                fixture("retired-search", "[runtime]\nmax_concurrent_jobs=2\n").await;
            for id in ["running", "finishing", "oldest", "successor"] {
                service
                    .submit_retrieval(
                        id.into(),
                        crate::retrieval::Request::Search {
                            query: "needle".into(),
                            scope: binding.scope.clone(),
                        },
                    )
                    .await
                    .unwrap();
            }
            assert!(service.claim("running", 0).await.unwrap());
            assert!(service.claim("finishing", 1).await.unwrap());
            let full = BTreeSet::from(["running".into(), "finishing".into()]);
            let mut ids = service.active().unwrap().1;
            let mut earlier = ScanWait::Clear;
            assert!(
                service
                    .claim_next(&mut ids, 2, &full, &mut earlier)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(service.admission.lock().await.turns.contains_key("oldest"));
            if cancelled {
                service.cancel_job("oldest".into()).await.unwrap();
            } else {
                let (revision, mut old) = service.job("oldest").unwrap();
                old.queue_deadline_ms = ipc::now_ms().unwrap().saturating_sub(1);
                service
                    .save_job(&old, Some(revision), vec![])
                    .await
                    .unwrap();
                assert!(
                    service
                        .claim_next(&mut ids, 2, &full, &mut earlier)
                        .await
                        .unwrap()
                        .is_none()
                );
                assert_eq!(
                    service.job("oldest").unwrap().1.error.as_deref(),
                    Some("QUEUE_TIMEOUT")
                );
            }
            assert_eq!(
                service.active().unwrap().1,
                ["running", "finishing", "successor"]
            );
            assert!(
                service
                    .claim_next(&mut ids, 3, &full, &mut earlier)
                    .await
                    .unwrap()
                    .is_none()
            );
            service
                .submit("later".into(), binding, root.0.join("file"))
                .await
                .unwrap();
            {
                let _guard = service.admission.lock().await;
                let (revision, job) = service.job("finishing").unwrap();
                service
                    .finish_job(job, revision, "succeeded", None)
                    .await
                    .unwrap();
            }
            let owned = BTreeSet::from(["running".into()]);
            let mut ids = service.active().unwrap().1;
            assert_eq!(
                service
                    .claim_next(&mut ids, 1, &owned, &mut ScanWait::Clear)
                    .await
                    .unwrap(),
                Some(("successor".into(), false))
            );
            assert!(service.job("later").unwrap().1.started_at_ms.is_none());
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_capture_admitted_after_the_scan_is_visible_for_the_last_slot() {
        for maintenance in [false, true] {
            let (root, service, binding) =
                fixture("capture-after-scan", "[runtime]\nmax_concurrent_jobs=2\n").await;
            for id in ["running", "waiting"] {
                service
                    .submit_retrieval(
                        id.into(),
                        crate::retrieval::Request::Search {
                            query: "needle".into(),
                            scope: binding.scope.clone(),
                        },
                    )
                    .await
                    .unwrap();
            }
            assert!(service.claim("running", 0).await.unwrap());
            let owned = BTreeSet::from(["running".into()]);
            let mut scan = service.active().unwrap().1;
            if maintenance {
                service
                    .submit_retrieval("earlier".into(), crate::retrieval::Request::Sync)
                    .await
                    .unwrap();
            }
            service
                .submit("fresh".into(), binding.clone(), root.0.join("file"))
                .await
                .unwrap();
            let mut blocked = ScanWait::Clear;
            assert!(
                service
                    .claim_next(&mut scan, 1, &owned, &mut blocked)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(matches!(blocked, ScanWait::Rescan));
            assert!(!service.should_scan_jobs(owned.len(), false, &blocked));
            assert!(service.should_scan_jobs(owned.len(), true, &blocked));
            assert!(service.job("waiting").unwrap().1.started_at_ms.is_none());
            let mut scan = service.active().unwrap().1;
            service
                .submit("later".into(), binding.clone(), root.0.join("file"))
                .await
                .unwrap();
            let first = service
                .claim_next(&mut scan, 1, &owned, &mut ScanWait::Clear)
                .await
                .unwrap();
            if maintenance {
                assert_eq!(first, Some(("waiting".into(), false)));
                assert!(service.job("fresh").unwrap().1.started_at_ms.is_none());
            } else {
                assert_eq!(first, Some(("fresh".into(), false)));
                {
                    let _guard = service.admission.lock().await;
                    let (revision, job) = service.job("fresh").unwrap();
                    service
                        .finish_job(job, revision, "succeeded", None)
                        .await
                        .unwrap();
                }
                let mut scan = service.active().unwrap().1;
                service
                    .submit("newest".into(), binding, root.0.join("file"))
                    .await
                    .unwrap();
                assert_eq!(
                    service
                        .claim_next(&mut scan, 1, &owned, &mut ScanWait::Clear)
                        .await
                        .unwrap(),
                    Some(("waiting".into(), false))
                );
            }
            assert!(service.job("later").unwrap().1.started_at_ms.is_none());
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_freed_slot_revisits_an_earlier_mixed_waiter() {
        let (root, service, binding) =
            fixture("earlier-mixed-waiter", "[runtime]\nmax_concurrent_jobs=2\n").await;
        service
            .submit_retrieval("maintenance".into(), crate::retrieval::Request::Sync)
            .await
            .unwrap();
        service
            .submit("later".into(), binding, root.0.join("file"))
            .await
            .unwrap();
        let mut earlier_waiter = ScanWait::Clear;
        let full = BTreeSet::from(["one".into(), "two".into()]);
        let mut ids = ["maintenance".into(), "later".into()];
        assert!(
            service
                .claim_next(&mut ids, 0, &full, &mut earlier_waiter)
                .await
                .unwrap()
                .is_none()
        );
        assert!(matches!(earlier_waiter, ScanWait::Waiting(_)));
        assert!(service.should_scan_jobs(full.len(), false, &ScanWait::Clear));
        assert!(!service.should_scan_jobs(full.len(), false, &earlier_waiter));
        assert!(service.should_scan_jobs(full.len(), true, &earlier_waiter));
        let one = BTreeSet::from(["one".into()]);
        assert!(service.should_scan_jobs(one.len(), false, &earlier_waiter));
        assert!(
            service
                .claim_next(&mut ids, 1, &one, &mut earlier_waiter)
                .await
                .unwrap()
                .is_none()
        );
        assert!(service.job("later").unwrap().1.started_at_ms.is_none());
        assert!(service.claim("maintenance", 1).await.unwrap());
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn an_unready_capture_does_not_hide_another_eligible_capture() {
        for expires in [false, true] {
            let (root, service, binding) =
                fixture("unready-capture", "[runtime]\nmax_concurrent_jobs=2\n").await;
            for id in ["running", "waiting"] {
                service
                    .submit_retrieval(
                        id.into(),
                        crate::retrieval::Request::Search {
                            query: "needle".into(),
                            scope: binding.scope.clone(),
                        },
                    )
                    .await
                    .unwrap();
            }
            for id in ["unready", "ready"] {
                service
                    .submit(id.into(), binding.clone(), root.0.join("file"))
                    .await
                    .unwrap();
            }
            assert!(service.claim("running", 0).await.unwrap());
            let (revision, mut job) = service.job("unready").unwrap();
            let now = ipc::now_ms().unwrap();
            if expires {
                job.queue_deadline_ms = now.saturating_sub(1);
            } else {
                job.retry_at_ms = now + 60_000;
            }
            service
                .save_job(&job, Some(revision), vec![])
                .await
                .unwrap();
            let mut ids = ["waiting".into(), "unready".into(), "ready".into()];
            let owned = BTreeSet::from(["running".into()]);
            let mut earlier = ScanWait::Clear;
            assert!(
                service
                    .claim_next(&mut ids, 0, &owned, &mut earlier)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(
                service
                    .claim_next(&mut ids, 1, &owned, &mut earlier)
                    .await
                    .unwrap(),
                Some(("ready".into(), false))
            );
            assert!(service.job("waiting").unwrap().1.started_at_ms.is_none());
            let unready = service.job("unready").unwrap().1;
            assert_eq!(unready.state, if expires { "failed" } else { "queued" });
            if expires {
                assert_eq!(unready.error.as_deref(), Some("QUEUE_TIMEOUT"));
            }
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn last_slot_selection_uses_the_cap_after_waiting_for_admission() {
        let (root, service, binding) =
            fixture("cap-chooser", "[runtime]\nmax_concurrent_jobs=2\n").await;
        for id in ["running", "waiting"] {
            service
                .submit_retrieval(
                    id.into(),
                    crate::retrieval::Request::Search {
                        query: "needle".into(),
                        scope: binding.scope.clone(),
                    },
                )
                .await
                .unwrap();
        }
        service
            .submit("capture".into(), binding, root.0.join("file"))
            .await
            .unwrap();
        assert!(service.claim("running", 0).await.unwrap());
        let guard = service.admission.lock().await;
        let mut ids = ["waiting".into(), "capture".into()];
        let owned = BTreeSet::from(["running".into()]);
        let mut earlier = ScanWait::Clear;
        let mut claimant = Box::pin(service.claim_next(&mut ids, 0, &owned, &mut earlier));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(claimant.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        let config = format!(
            "[access]\nread_roots=[{:?}]\n[runtime]\nmax_concurrent_jobs=3\n",
            root.0
        );
        service.config.reload(&config, None, |_| Ok(())).unwrap();
        configuration::save(&service.storage, &service.config.checkpoint().unwrap())
            .await
            .unwrap();
        drop(guard);
        assert_eq!(claimant.await.unwrap(), Some(("waiting".into(), false)));
        assert!(service.job("capture").unwrap().1.started_at_ms.is_none());
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_removed_job_in_a_scan_does_not_hide_an_eligible_capture() {
        for (capture, refresh) in [(true, true), (false, true), (false, false)] {
            let (root, service, binding) =
                fixture("removed-scan-job", "[runtime]\nmax_concurrent_jobs=2\n").await;
            for id in ["running", "waiting"] {
                service
                    .submit_retrieval(
                        id.into(),
                        crate::retrieval::Request::Search {
                            query: "needle".into(),
                            scope: binding.scope.clone(),
                        },
                    )
                    .await
                    .unwrap();
            }
            if capture {
                service
                    .submit("removed".into(), binding.clone(), root.0.join("file"))
                    .await
                    .unwrap();
            } else {
                service
                    .submit_retrieval("removed".into(), crate::retrieval::Request::Sync)
                    .await
                    .unwrap();
            }
            service
                .submit("ready".into(), binding.clone(), root.0.join("file"))
                .await
                .unwrap();
            assert!(service.claim("running", 0).await.unwrap());
            let mut ids = service.active().unwrap().1;
            assert_eq!(ids, ["running", "waiting", "removed", "ready"]);
            let full = BTreeSet::from(["running".into(), "finishing".into()]);
            assert!(
                service
                    .claim_next(&mut ids.clone(), 1, &full, &mut ScanWait::Clear)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(service.admission.lock().await.turns.contains_key("waiting"));
            service.cancel_job("removed".into()).await.unwrap();
            if refresh {
                service
                    .submit("later".into(), binding, root.0.join("file"))
                    .await
                    .unwrap();
            }
            let one = BTreeSet::from(["running".into()]);
            assert_eq!(
                service
                    .claim_next(&mut ids, 1, &one, &mut ScanWait::Clear)
                    .await
                    .unwrap(),
                Some(("ready".into(), false))
            );
            assert!(service.job("waiting").unwrap().1.started_at_ms.is_none());
            assert_eq!(service.job("removed").unwrap().1.state, "cancelled");
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_busy_serial_worker_still_expires_queued_jobs() {
        assert_queue_expiry("serial-expiry", &["busy"], &[]).await;
    }

    #[tokio::test]
    async fn a_deadline_sweep_visits_the_tail_after_a_rescan() {
        // The first waiter fills ScanWait::Waiting, the second forces Rescan.
        assert_queue_expiry("rescan-expiry", &["one", "two"], &["first", "second"]).await;
    }

    async fn assert_queue_expiry(name: &str, busy: &[&str], ahead: &[&str]) {
        let config = format!("[runtime]\nmax_concurrent_jobs={}\n", busy.len());
        let (_fixture, service, _) = fixture(name, &config).await;
        let builder = service.index_builder.lock().await;
        for &id in busy {
            service
                .submit_retrieval(id.into(), crate::retrieval::Request::Sync)
                .await
                .unwrap();
        }
        let scheduler = tokio::spawn(service.clone().jobs());
        tokio::time::timeout(Duration::from_secs(5), async {
            while busy
                .iter()
                .any(|id| service.job(id).unwrap().1.state != "running")
            {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            for &id in ahead {
                service
                    .submit_retrieval(id.into(), crate::retrieval::Request::Sync)
                    .await
                    .unwrap();
            }
            service
                .submit_retrieval("waiting".into(), crate::retrieval::Request::Sync)
                .await
                .unwrap();
            {
                let _guard = service.admission.lock().await;
                let (revision, mut job) = service.job("waiting").unwrap();
                job.queue_deadline_ms = ipc::now_ms().unwrap() + 100;
                service
                    .save_job(&job, Some(revision), vec![])
                    .await
                    .unwrap();
            }
            while !service.job("waiting").unwrap().1.terminal() {
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
        })
        .await
        .expect("queued job did not expire while all slots were occupied");
        let waiting = service.job("waiting").unwrap().1;
        assert_eq!(waiting.error.as_deref(), Some("QUEUE_TIMEOUT"));
        assert_eq!(waiting.attempt, 0);
        assert!(waiting.started_at_ms.is_none());
        for &id in ahead {
            assert_eq!(service.job(id).unwrap().1.state, "queued");
            service.cancel_job(id.into()).await.unwrap();
        }
        for &id in busy {
            assert_eq!(service.job(id).unwrap().1.state, "running");
            service.cancel_job(id.into()).await.unwrap();
        }
        drop(builder);
        service
            .stopping
            .store(true, std::sync::atomic::Ordering::Release);
        service.wake_jobs();
        scheduler.await.unwrap().unwrap();
        service.close(Ok(())).await.unwrap();
    }

    #[tokio::test]
    async fn raising_a_serial_cap_revisits_an_older_mixed_waiter() {
        let (root, service, binding) =
            fixture("raise-serial-cap", "[runtime]\nmax_concurrent_jobs=1\n").await;
        service
            .submit_retrieval(
                "running".into(),
                crate::retrieval::Request::Search {
                    query: "needle".into(),
                    scope: binding.scope.clone(),
                },
            )
            .await
            .unwrap();
        service
            .submit_retrieval("maintenance".into(), crate::retrieval::Request::Sync)
            .await
            .unwrap();
        service
            .submit("capture".into(), binding, root.0.join("file"))
            .await
            .unwrap();
        assert!(service.claim("running", 0).await.unwrap());
        let owned = BTreeSet::from(["running".into()]);
        assert!(!service.should_scan_jobs(owned.len(), false, &ScanWait::Clear));
        assert!(service.should_scan_jobs(owned.len(), true, &ScanWait::Clear));
        assert!(service.should_scan_jobs(0, false, &ScanWait::Clear));
        let mut ids = service.active().unwrap().1;
        let mut earlier = ScanWait::Clear;
        assert!(
            service
                .claim_next(&mut ids, 1, &owned, &mut earlier)
                .await
                .unwrap()
                .is_none()
        );

        let candidate = format!(
            "[access]\nread_roots=[{:?}]\n[runtime]\nmax_concurrent_jobs=2\n",
            root.0
        );
        std::fs::write(&service.config_path, candidate).unwrap();
        assert_eq!(service.reload().await.unwrap()["status"], "applied");
        assert!(service.should_scan_jobs(owned.len(), false, &earlier));

        assert!(
            service
                .claim_next(&mut ids, 2, &owned, &mut earlier)
                .await
                .unwrap()
                .is_none()
        );
        assert!(service.job("capture").unwrap().1.started_at_ms.is_none());
        let mut fresh = service.active().unwrap().1;
        assert_eq!(
            service
                .claim_next(&mut fresh, 1, &owned, &mut ScanWait::Clear)
                .await
                .unwrap(),
            Some(("maintenance".into(), true))
        );
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn a_declined_older_job_keeps_its_place_until_it_leaves_the_queue() {
        for cancel in [false, true] {
            let (root, service, binding) =
                fixture("older-declined-job", "[runtime]\nmax_concurrent_jobs=2\n").await;
            let search = || crate::retrieval::Request::Search {
                query: "needle".into(),
                scope: binding.scope.clone(),
            };
            service
                .submit_retrieval("running".into(), search())
                .await
                .unwrap();
            service
                .submit_retrieval("older".into(), crate::retrieval::Request::Sync)
                .await
                .unwrap();
            service
                .submit_retrieval("waiting".into(), search())
                .await
                .unwrap();
            service
                .submit("capture".into(), binding, root.0.join("file"))
                .await
                .unwrap();
            assert!(service.claim("running", 0).await.unwrap());
            let owned = BTreeSet::from(["running".into()]);
            let mut ids = service.active().unwrap().1;
            assert_eq!(ids, ["running", "older", "waiting", "capture"]);
            let mut earlier = ScanWait::Clear;
            service
                .resources
                .set_fixture_sample(Some((512 * 1024 * 1024, 0)));
            assert!(!service.memory_available().await);
            assert!(
                service
                    .claim_next(&mut ids, 1, &owned, &mut earlier)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert_eq!(service.job("older").unwrap().1.state, "queued");
            service.resources.set_fixture_sample(Some((1024 * 1024, 0)));
            assert!(service.memory_available().await);
            if cancel {
                service.cancel_job("older".into()).await.unwrap();
            }
            let expected = if cancel { "capture" } else { "waiting" };
            assert_eq!(
                service
                    .claim_next(&mut ids, 2, &owned, &mut earlier)
                    .await
                    .unwrap(),
                Some((expected.into(), false))
            );
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_busy_serial_slot_needs_no_enqueue_wakeup_but_cancellation_still_wakes() {
        use futures::FutureExt;
        let (root, service, binding) =
            fixture("busy-wakeup", "[runtime]\nmax_concurrent_jobs=1").await;
        let submit = |id: &str| service.submit(id.into(), binding.clone(), root.0.join(id));
        let wake = || service.scheduler_wake.notified().now_or_never();
        submit("first").await.unwrap();
        assert!(wake().is_some());
        assert!(service.claim("first", 0).await.unwrap());
        let changed = service.job_changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        submit("waiting").await.unwrap();
        assert!(wake().is_none());
        assert!(changed.as_mut().now_or_never().is_none());
        service.cancel_job("first".into()).await.unwrap();
        assert!(wake().is_some());
        assert!(changed.as_mut().now_or_never().is_some());
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn full_capture_slots_still_wake_for_search_turns() {
        use futures::FutureExt;
        let (root, service, binding) =
            fixture("full-wakeup", "[runtime]\nmax_concurrent_jobs=2").await;
        let submit = |id: &str| service.submit(id.into(), binding.clone(), root.0.join(id));
        let wake = || service.scheduler_wake.notified().now_or_never();
        for (running, id) in ["first", "second"].into_iter().enumerate() {
            submit(id).await.unwrap();
            assert!(wake().is_some());
            assert!(service.claim(id, running).await.unwrap());
        }
        submit("waiting").await.unwrap();
        assert!(wake().is_none());
        service
            .submit_retrieval(
                "search".into(),
                crate::retrieval::Request::Search {
                    query: "needle".into(),
                    scope: binding.scope.clone(),
                },
            )
            .await
            .unwrap();
        assert!(wake().is_some());
        submit("later").await.unwrap();
        assert!(wake().is_some());
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn capture_completion_wakes_observers_and_relies_on_the_join() {
        use futures::FutureExt;
        for cap in [1, 2] {
            let (root, service, binding) = fixture(
                "joined-capture",
                &format!("[runtime]\nmax_concurrent_jobs={cap}"),
            )
            .await;
            let path = root.0.join("capture.jsonl");
            std::fs::write(&path, resume_frame("capture")).unwrap();
            service
                .submit("capture".into(), binding, path)
                .await
                .unwrap();
            let wake = || service.scheduler_wake.notified().now_or_never();
            assert!(wake().is_some());
            assert!(service.claim("capture", 0).await.unwrap());
            let changed = service.job_changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            let mut running = JoinSet::new();
            if cap == 2 {
                running.spawn(std::future::pending());
            }
            running.spawn(service.clone().execute_job("capture".into()));
            running.join_next().await.unwrap().unwrap().unwrap();
            assert_eq!(running.len(), cap - 1);
            assert_eq!(service.job("capture").unwrap().1.state, "succeeded");
            assert!(changed.as_mut().now_or_never().is_some());
            assert!(wake().is_none());
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn a_read_observer_cannot_consume_the_schedulers_pending_wakeup() {
        let (_root, service, binding) = fixture("scheduler-wakeup", "").await;
        service
            .submit_retrieval(
                "observed".into(),
                crate::retrieval::Request::Search {
                    query: "needle".into(),
                    scope: binding.scope,
                },
            )
            .await
            .unwrap();
        // Submission signalled work before the scheduler began waiting.
        use futures::FutureExt;
        assert!(service.model_cancelled("observed").now_or_never().is_none());
        assert!(
            service.scheduler_wake.notified().now_or_never().is_some(),
            "scheduler wake was lost"
        );
    }

    async fn wait_for_reload(service: &Service) {
        // Admission is locked until the test releases it.
        tokio::time::timeout(Duration::from_secs(5), async {
            while service.operations.lock().await.is_empty() {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("reload not submitted");
    }

    #[tokio::test(start_paused = true)]
    async fn slot_wait_keeps_fifo_and_bounds_from_accept() {
        use tokio::time::{Instant, advance};
        let slots = Semaphore::new(0);
        let count = AtomicUsize::new(0);
        let start = Instant::now();
        assert_eq!(
            exchange_slot(&slots, start, &count).await.unwrap_err(),
            "slot_timeout"
        );
        assert_eq!(start.elapsed(), Duration::from_secs(1));

        let active = ActiveCommand::start(&count);
        let first = Instant::now();
        let mut a = std::pin::pin!(exchange_slot(&slots, first, &count));
        assert!(futures::poll!(&mut a).is_pending());
        advance(Duration::from_millis(500)).await;
        let second = Instant::now();
        let mut b = std::pin::pin!(exchange_slot(&slots, second, &count));
        assert!(futures::poll!(&mut b).is_pending());
        advance(Duration::from_secs(2)).await;
        assert!(futures::poll!(&mut a).is_pending());
        assert!(futures::poll!(&mut b).is_pending());
        slots.add_permits(1);
        assert!(futures::poll!(&mut b).is_pending());
        let _held = a.await.unwrap();
        assert_eq!(b.await.unwrap_err(), "slot_timeout");
        assert_eq!(second.elapsed(), Duration::from_secs(4));
        drop(active);
        assert_eq!(count.load(Ordering::Relaxed), 0);
        slots.close();
        assert_eq!(
            exchange_slot(&slots, Instant::now(), &count)
                .await
                .unwrap_err(),
            "service_transition"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn delayed_poll_never_admits_an_expired_waiter() {
        use tokio::time::{Instant, advance};
        for (active, lag) in [(0, false), (1, false), (0, true), (1, true)] {
            let slots = Semaphore::new(0);
            let count = AtomicUsize::new(active);
            let mut queued = std::pin::pin!(exchange_slot(&slots, Instant::now(), &count));
            assert!(futures::poll!(&mut queued).is_pending());
            let delay = if active != 0 {
                advance(Duration::from_millis(1100)).await;
                assert!(futures::poll!(&mut queued).is_pending());
                Duration::from_secs(3)
            } else {
                Duration::from_millis(1100)
            };
            if lag {
                // Move time past the deadline before the timer driver can run.
                assert!(futures::poll!(std::pin::pin!(advance(delay))).is_pending());
            } else {
                advance(delay).await;
            }
            slots.add_permits(1);
            assert_eq!(queued.await.unwrap_err(), "slot_timeout");
            assert_eq!(slots.available_permits(), 1);
        }
    }

    #[tokio::test]
    async fn slot_wait_survives_a_slow_command() {
        let (fixture, service, _) = fixture("slow-command", "").await;
        let socket = fixture.0.join("run/socket");
        let (listener, _owner) = listen(&socket).unwrap();
        let admission = service.admission.lock().await;
        let worker = service.clone();
        let serving = tokio::spawn(async move { serve(worker, || listener.accept()).await });
        let mut held = Vec::new();
        for _ in 0..MAX_ACTIVE_EXCHANGES {
            let mut stream = UnixStream::connect(&socket).await.unwrap();
            let greeting: Value = ipc::read(&mut stream).await.unwrap();
            assert_eq!(greeting, ipc::hello());
            held.push(stream);
        }
        ipc::write(
            held.last_mut().unwrap(),
            &Request {
                protocol_version: ipc::VERSION,
                request_id: "slow-reload".into(),
                deadline_ms: None,
                command: Command::ConfigReload,
            },
        )
        .await
        .unwrap();
        wait_for_reload(&service).await;
        let mut queued = UnixStream::connect(&socket).await.unwrap();
        tokio::time::sleep(Duration::from_millis(1500)).await;
        drop(held);
        let reply: Value = tokio::time::timeout(Duration::from_secs(2), ipc::read(&mut queued))
            .await
            .unwrap()
            .unwrap();
        drop(queued);
        drop(admission);
        service.stop.notify_one();
        serving.await.unwrap().unwrap();
        assert_eq!(reply, ipc::hello());
    }

    #[tokio::test]
    async fn automatic_reload_rechecks_stability_after_waiting_for_admission() {
        let (_fixture, service, _) = fixture("config-stability", "").await;
        let admission = service.admission.lock().await;
        std::fs::write(&service.config_path, "[runtime]\nmemory_budget_mib=512\n").unwrap();
        let first = service.clone().observe_config(None).await;
        let queued = tokio::spawn(service.clone().observe_config(first));
        wait_for_reload(&service).await;
        std::fs::write(&service.config_path, "[runtime]\nmemory_budget_mib=2048\n").unwrap();
        drop(admission);
        let prior = queued.await.unwrap();
        assert_eq!(service.config.pin().generation(), 1);
        let current = service.clone().observe_config(prior).await;
        assert_eq!(service.config.pin().generation(), 1);
        service.clone().observe_config(current).await;
        assert_eq!(service.config.pin().generation(), 2);
        service.close(Ok(())).await.unwrap();
    }

    #[tokio::test]
    async fn automatic_reload_waiting_for_admission_keeps_accepting_status() {
        let (fixture, service, _) = fixture("config-accept", "").await;
        let socket = fixture.0.join("run/socket");
        let (listener, _owner) = listen(&socket).unwrap();
        let admission = service.admission.lock().await;
        std::fs::write(&service.config_path, "[runtime]\nmemory_budget_mib=512\n").unwrap();
        let worker = service.clone();
        let serving = tokio::spawn(async move { serve(worker, || listener.accept()).await });
        wait_for_reload(&service).await;
        let status = tokio::time::timeout(
            Duration::from_secs(2),
            ipc::call(
                &socket,
                &Request {
                    protocol_version: ipc::VERSION,
                    request_id: "watcher-status".into(),
                    deadline_ms: None,
                    command: Command::Status,
                },
            ),
        )
        .await;
        drop(admission);
        service.stop.notify_one();
        serving.await.unwrap().unwrap();
        assert_eq!(service.config.pin().generation(), 2);
        assert_eq!(
            status.expect("reload blocked the listener").unwrap()["data"]["state"],
            "running"
        );
    }

    #[tokio::test]
    async fn config_reads_during_admission_and_durable_reload() {
        let (fixture, service, _) = fixture("config-readback", "").await;
        let socket = fixture.0.join("run/socket");
        let (listener, _owner) = listen(&socket).unwrap();
        let call = async |command| {
            let request = Request {
                protocol_version: ipc::VERSION,
                request_id: "config-read".into(),
                deadline_ms: None,
                command,
            };
            let handle = async {
                let (mut stream, _) = listener.accept().await.unwrap();
                let service = service.clone();
                // Serve on a separate task, as the daemon does for each accepted connection.
                tokio::spawn(async move { service.connection(&mut stream).await })
                    .await
                    .unwrap()
                    .unwrap();
            };
            tokio::time::timeout(Duration::from_secs(2), async {
                tokio::join!(handle, ipc::call(&socket, &request))
                    .1
                    .unwrap()
            })
            .await
            .expect("config read stalled")
        };

        let original = call(Command::ConfigStatus).await["data"].clone();
        assert_eq!(original["active_generation"], 1);
        {
            let _maintenance = service.admission.lock().await;
            assert_eq!(call(Command::ConfigStatus).await["data"], original);
            assert_eq!(
                call(Command::ConfigShow).await["data"],
                original["effective"]
            );
        }

        for (input, succeeds) in [
            ("[timeouts]\nrunner='2100s'", false),
            ("[paths]\ndata_dir='/test/restart'", true),
        ] {
            let (entered, committing) = tokio::sync::oneshot::channel();
            let (release, hold) = std::sync::mpsc::channel();
            let worker = service.clone();
            let reload = tokio::task::spawn_blocking(move || {
                worker.config.reload_committing(
                    input,
                    None,
                    |_| Ok(()),
                    |_| {
                        entered.send(()).unwrap();
                        hold.recv_timeout(Duration::from_secs(5)).unwrap();
                        succeeds.then_some(()).ok_or(())
                    },
                )
            });
            committing.await.unwrap();
            let during = call(Command::ConfigStatus).await;
            let effective = call(Command::ConfigShow).await;
            release.send(()).unwrap();
            let result = reload.await.unwrap();
            assert_eq!(during["data"], original, "{during}");
            assert_eq!(effective["data"], original["effective"]);
            let after = call(Command::ConfigStatus).await;
            if succeeds {
                let report = result.unwrap();
                assert_eq!(after["data"]["active_generation"], 1);
                assert_eq!(after["data"]["pending"]["generation"], 2);
                assert_eq!(after["data"]["revision_log"], json!([report]));
            } else {
                assert_eq!(result.unwrap_err().field, "commit");
                assert_eq!(after["data"], original);
            }
        }
    }

    #[tokio::test]
    async fn budget_transition_keeps_busy_replies_during_native_open() {
        let (fixture, service, _) =
            fixture("reopen-native-hold", "[runtime]\nmemory_budget_mib=2048\n").await;
        let socket = service
            .config
            .pin()
            .resolved()
            .config()
            .paths
            .socket_path
            .clone();
        let (listener, _owner) = listen(&socket).unwrap();
        std::fs::write(&service.config_path, "[runtime]\nmemory_budget_mib=512\n").unwrap();
        assert_eq!(service.reload().await.unwrap()["status"], "applied");
        let mut gate =
            crate::storage::crash_tests::native_open::Gate::new(&fixture.0.join("data/authority"));
        let probe_socket = socket.clone();
        let probe = std::thread::spawn(move || {
            gate.reached.recv_timeout(Duration::from_secs(5)).unwrap();
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            let response = runtime.block_on(async {
                tokio::time::timeout(
                    Duration::from_secs(2),
                    ipc::call(
                        &probe_socket,
                        &Request {
                            protocol_version: ipc::VERSION,
                            request_id: "held-open-status".into(),
                            deadline_ms: None,
                            command: Command::Status,
                        },
                    ),
                )
                .await
            });
            let _ = gate.release.take().unwrap().send(());
            response
        });
        let serving = tokio::spawn(async move { serve(service, || listener.accept()).await });
        let observed = tokio::task::spawn_blocking(move || probe.join().unwrap())
            .await
            .unwrap();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let response = ipc::call(
                    &socket,
                    &Request {
                        protocol_version: ipc::VERSION,
                        request_id: "stop-after-open".into(),
                        deadline_ms: None,
                        command: Command::Stop,
                    },
                )
                .await
                .unwrap();
                if response.get("error").is_none() {
                    break;
                }
                assert_eq!(response["error"]["code"], "RESOURCE_BUSY");
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
        serving.await.unwrap().unwrap();
        let response = observed
            .expect("native initialization blocked the listener")
            .unwrap();
        assert_eq!(response["error"]["code"], "RESOURCE_BUSY");
        assert_eq!(response["request_id"], "held-open-status");
        assert_eq!(response["error"]["admission"], "service_transition");
    }

    #[tokio::test]
    async fn budget_transition_accept_error_survives_a_later_owner_failure() {
        for first in ["accept", "scheduler", "owner"] {
            let (_fixture, service, _) = fixture(
                &format!("reopen-error-order-{first}"),
                "[runtime]\nmemory_budget_mib=2048\n",
            )
            .await;
            if first == "scheduler" {
                service
                    .storage
                    .commit(&CommitRequest {
                        request_id: "corrupt-active".into(),
                        config_generation: 1,
                        policy_revision: None,
                        changes: vec![Change {
                            key: active_key(),
                            expected_revision: None,
                            content: "[\"missing\"]".into(),
                        }],
                    })
                    .await
                    .unwrap();
            } else {
                std::fs::write(&service.config_path, "[runtime]\nmemory_budget_mib=512\n").unwrap();
                service.reload().await.unwrap();
            }
            if first == "owner" {
                let failed = service.operations.lock().await.spawn(async {
                    panic!("controlled earlier owner failure");
                });
                tokio::time::timeout(Duration::from_secs(5), async {
                    while !failed.is_finished() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                })
                .await
                .unwrap();
            }
            let (release, held) = tokio::sync::oneshot::channel();
            service.operations.lock().await.spawn(async move {
                held.await.unwrap();
                if first != "owner" {
                    panic!("controlled later owner failure");
                }
            });
            let release = Arc::new(std::sync::Mutex::new(Some(release)));
            let error = serve(service.clone(), || {
                let service = service.clone();
                let release = release.clone();
                async move {
                    while !service.stopping.load(std::sync::atomic::Ordering::Acquire) {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    if let Some(release) = release.lock().unwrap().take() {
                        let _ = release.send(());
                    }
                    Err(std::io::Error::other("first transition accept failure"))
                }
            })
            .await
            .unwrap_err();
            assert!(service.operations.lock().await.is_empty());
            assert_eq!(
                error.0,
                match first {
                    "scheduler" => "JOB_NOT_FOUND",
                    "owner" => "JOB_ERROR",
                    _ => "IO_ERROR",
                }
            );
            assert!(
                service
                    .storage
                    .commit(&CommitRequest {
                        request_id: "after-transition-error".into(),
                        config_generation: 1,
                        policy_revision: None,
                        changes: vec![Change {
                            key: job_key("after-transition-error"),
                            expected_revision: None,
                            content: "closed".into()
                        }],
                    })
                    .await
                    .is_err()
            );
        }
    }

    #[tokio::test]
    async fn serve_accept_error_stops_and_closes_storage() {
        let (_fixture, service, _) = fixture("accept-error", "").await;
        let error = serve(service.clone(), || async {
            Err(std::io::Error::other("accept failure"))
        })
        .await
        .unwrap_err();
        let stopped = service.stopping.load(std::sync::atomic::Ordering::Acquire);
        let write_after_return = service
            .storage
            .commit(&CommitRequest {
                request_id: "after-return".into(),
                config_generation: 1,
                policy_revision: None,
                changes: vec![Change {
                    key: job_key("after-return"),
                    expected_revision: None,
                    content: "probe".into(),
                }],
            })
            .await;
        // Collect the old detached scheduler even when the RED assertion below fails.
        service
            .stopping
            .store(true, std::sync::atomic::Ordering::Release);
        service.wake_jobs();
        tokio::time::timeout(Duration::from_secs(2), async {
            while Arc::strong_count(&service) > 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let _ = service.storage.close().await;
        assert_eq!(error.0, "IO_ERROR");
        assert!(stopped, "accept error bypassed daemon drain");
        assert!(
            write_after_return.is_err(),
            "Storage was still writable after run returned"
        );
    }

    #[tokio::test]
    async fn disconnected_mutation_owners_are_bounded_and_drained() {
        let (fixture, service, binding) = fixture("owner-cap", "").await;
        let guard = service.admission.lock().await;
        for n in 0..16 {
            let mut request = Box::pin(service.submit(
                format!("owner-{n}"),
                binding.clone(),
                fixture.0.join("missing.jsonl"),
            ));
            std::future::poll_fn(|cx| {
                assert!(std::future::Future::poll(request.as_mut(), cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            drop(request);
        }
        assert_eq!(
            service
                .submit("over-cap".into(), binding, fixture.0.join("missing.jsonl"))
                .await
                .unwrap_err()
                .0,
            "RESOURCE_BUSY"
        );
        let mut closing = Box::pin(service.close(Ok(())));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(closing.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        drop(guard);
        closing.await.unwrap();
        assert!(service.operations.lock().await.is_empty());
    }

    #[tokio::test]
    async fn empty_incident_scan_does_not_wait_for_job_admission() {
        use futures::FutureExt;

        use crate::storage::crash_tests::TRANSACTION_BEGINS;
        let (_dir, service, _) = fixture("idle-incidents", "").await;
        let guard = service.admission.lock().await;
        let scan = || {
            assert_eq!(service.active().unwrap(), (None, vec![]));
            service.advance_incidents().now_or_never().unwrap().unwrap();
        };
        scan();
        TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            scan();
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 0);
        });
        drop(guard);
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn archived_config_reads_pointer_and_chunks_in_one_snapshot() {
        use crate::storage::crash_tests::TRANSACTION_BEGINS;

        let (_dir, service, _) = fixture("archived-config", "").await;
        let archived = json!({"generation": 2, "data": "x".repeat(16384)});
        configuration::save(&service.storage, &archived)
            .await
            .unwrap();
        configuration::save(&service.storage, &json!({"generation": 3}))
            .await
            .unwrap();
        let key = format!("daemon/config-generation/{:020}", 2);
        TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            assert_eq!(
                configuration::load(&service.storage, &key).unwrap(),
                Some(archived)
            );
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 1);
        });
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn shutdown_drains_a_disconnected_owner_that_submits_follow_up_work() {
        use futures::FutureExt;

        let (_fixture, service, _) = fixture("owner-follow-up", "").await;
        let (resume, paused) = tokio::sync::oneshot::channel();
        let worker = service.clone();
        let request = service.operation(async move {
            paused.await.unwrap();
            let result = worker.operation(async { Ok(json!(null)) }).await;
            assert_eq!(result.unwrap_err().0, "RESOURCE_BUSY");
            Ok(json!(null))
        });
        assert!(request.now_or_never().is_none());
        let mut closing = std::pin::pin!(service.close(Ok(())));
        assert!(closing.as_mut().now_or_never().is_none());
        resume.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(5), closing)
            .await
            .expect("shutdown blocked the nested submission")
            .unwrap();
    }

    #[tokio::test]
    async fn queued_reload_leaves_owner_failures_for_shutdown() {
        use futures::FutureExt;

        let (_fixture, service, _) = fixture("reload-error-order", "").await;
        let mut owners = service.operations.lock().await;
        let failed = owners.spawn(async { panic!("controlled earlier owner failure") });
        while !failed.is_finished() {
            tokio::task::yield_now().await;
        }
        let mut reload = std::pin::pin!(service.reload());
        let mut closing = std::pin::pin!(service.close(Ok(())));
        // Queue both in order before allowing either to collect the failed owner.
        assert!(reload.as_mut().now_or_never().is_none());
        assert!(closing.as_mut().now_or_never().is_none());
        assert!(service.stopping.load(std::sync::atomic::Ordering::Acquire));
        drop(owners);
        let (reload, closed) = tokio::join!(reload, closing);
        assert_eq!(closed.unwrap_err().0, "JOB_ERROR");
        assert_eq!(reload.unwrap_err().0, "RESOURCE_BUSY");
    }

    #[tokio::test]
    async fn shutdown_collects_reload_after_its_client_timeout() {
        let (fixture, service, _) = fixture("reload-owner", "").await;
        std::fs::write(
            &service.config_path,
            format!(
                "[access]\nread_roots=[{:?}]\n[timeouts]\nrunner='2200s'\n",
                fixture.0
            ),
        )
        .unwrap();
        let guard = service.admission.lock().await;
        assert!(
            tokio::time::timeout(Duration::from_millis(10), service.reload())
                .await
                .is_err()
        );
        let mut closing = Box::pin(service.close(Err(Error("PRIMARY_ERROR"))));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(closing.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert_eq!(service.config.pin().generation(), 1);
        assert!(service.stopping.load(std::sync::atomic::Ordering::Acquire));
        drop(guard);
        assert_eq!(closing.await.unwrap_err().0, "PRIMARY_ERROR");
        assert!(service.operation(async { Ok(json!(null)) }).await.is_err());
        assert_eq!(service.config.pin().generation(), 2);
        let initial = service.config.pin().resolved().clone();
        drop(service);
        let storage = Storage::open(&initial).await.unwrap();
        let saved = configuration::load(&storage, "daemon/config")
            .unwrap()
            .unwrap();
        assert_eq!(saved["generation"], 2);
        let restored = crate::config::ConfigManager::restore(saved, |_| Ok(())).unwrap();
        assert_eq!(
            restored.pin().resolved().timeouts().runner,
            Duration::from_secs(2200)
        );
        storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn committed_job_status_remains_readable_during_admission_and_checks_the_live_grant() {
        use crate::storage::crash_tests::TRANSACTION_BEGINS;
        use futures::FutureExt;

        let (fixture, service, binding) = fixture("job-observation", "").await;
        service
            .submit("capture".into(), binding, fixture.0.join("input.jsonl"))
            .await
            .unwrap();
        let poll = || service.show_job("capture", false);
        assert_eq!(poll().await.unwrap()["state"], "queued");
        let hits = service.storage.head_hits().await;
        assert_eq!(poll().await.unwrap()["state"], "queued");
        // The job and the grant both have unchanged heads.
        assert_eq!(service.storage.head_hits().await, hits + 2);
        assert!(service.claim("capture", 0).await.unwrap());
        service
            .storage
            .serialized_read(|| {
                TRANSACTION_BEGINS.sync_scope(Default::default(), || {
                    let job = poll()
                        .now_or_never()
                        .expect("poll waited for writer")
                        .unwrap();
                    assert_eq!(job["state"], "running");
                    // Read the job first, then the live grant and import boundary together.
                    assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 2);
                });
                Ok(())
            })
            .await
            .unwrap();
        assert_eq!(poll().await.unwrap()["state"], "running");
        service
            .submit_retrieval(
                "search".into(),
                crate::retrieval::Request::Search {
                    query: "saved".into(),
                    scope: owner_scope(),
                },
            )
            .await
            .unwrap();
        let observe = |id: &str, check_selected| {
            service.dispatch(
                "observe",
                Command::JobShow {
                    id: id.into(),
                    check_selected,
                },
            )
        };
        let guard = service.admission.lock().await;
        for (id, state, checked) in [
            ("capture", "running", false),
            ("search", "queued", false),
            ("search", "queued", true),
        ] {
            let observed = tokio::time::timeout(Duration::from_millis(250), observe(id, checked))
                .await
                .expect("a committed job status can be read during a physical batch")
                .unwrap();
            assert_eq!(observed["state"], state);
            assert_eq!(observed["id"], id);
        }
        assert_eq!(
            observe("capture", true).await.unwrap_err().0,
            "INVALID_ARGUMENT"
        );
        drop(guard);
        service
            .dispatch("revoke", Command::AccessSet { scope: None })
            .await
            .unwrap();
        for id in ["capture", "search"] {
            assert_eq!(observe(id, false).await.unwrap_err().0, "READ_DENIED");
        }
        assert_eq!(observe("search", true).await.unwrap_err().0, "READ_DENIED");
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn unrelated_notification_tail_replays_after_reopen_with_bounded_cursor_writes() {
        use crate::storage::crash_tests::TRANSACTION_BEGINS;

        let (directory, mut service, _) = fixture("notification-tail", "").await;
        let cursor = RecordKey {
            kind: RecordKind::State,
            id: "notification/cursor".into(),
        };
        let first = service.storage.sequence().unwrap();
        let mut scan = 0;
        let mut last_source = 0;
        let mut tail_replayed = false;
        for i in 0..72 {
            if i == 12 {
                tail_replayed = service.storage.current(&cursor).unwrap().is_none();
                service.storage.close().await.unwrap();
                drop(service);
                (service, _) = service_at(&directory.0, "").await;
                scan = 0;
            }
            let committed = service
                .storage
                .commit(&CommitRequest {
                    request_id: format!("unrelated/{i}"),
                    config_generation: 1,
                    policy_revision: None,
                    changes: vec![Change {
                        key: RecordKey {
                            kind: RecordKind::State,
                            id: format!("unrelated/{i}"),
                        },
                        expected_revision: None,
                        content: "{}".into(),
                    }],
                })
                .await
                .unwrap();
            last_source = committed.commit_seq;
            TRANSACTION_BEGINS
                .scope(Default::default(), async {
                    service
                        .advance_notifications(&mut scan, &mut None, true, true)
                        .await
                        .unwrap();
                    if i == 12 {
                        // Replay all 13 unrelated commits in one snapshot, then scan inbox keys.
                        assert_eq!(last_source, first + 13);
                        assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 2);
                    } else if i == 13 {
                        // An unrelated commit only requires projecting the new outbox entry.
                        assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 1);
                    }
                })
                .await;
            assert!(scan >= last_source);
        }
        let writes = (first + 1..=service.storage.sequence().unwrap())
            .map(|seq| service.storage.outbox(seq).unwrap().unwrap())
            .filter(|entry| entry.revisions.len() == 1 && entry.revisions[0].key == cursor)
            .count();
        assert_eq!(writes, 2);
        assert!(tail_replayed);
        let durable: u64 =
            serde_json::from_str(&service.storage.current(&cursor).unwrap().unwrap().content)
                .unwrap();
        assert!(durable < last_source && last_source - durable < 32);
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn scheduler_error_collects_a_sibling_physical_batch() {
        let (fixture, service, binding) = fixture("sibling-owner", "").await;
        let path = fixture.0.join("capture.jsonl");
        std::fs::write(&path, "").unwrap();
        service
            .submit("physical".into(), binding, path)
            .await
            .unwrap();
        assert!(service.claim("physical", 0).await.unwrap());
        let (reached, ready) = tokio::sync::oneshot::channel();
        let (resume, release) = tokio::sync::oneshot::channel();
        *service.batch_gate.lock().await = Some(BatchGate {
            reached,
            resume: release,
        });
        let mut running = JoinSet::new();
        let worker = service.clone();
        running.spawn(async move {
            (
                "physical".into(),
                worker.execute_job("physical".into()).await,
            )
        });
        ready.await.unwrap();
        running.spawn(async { ("failed".into(), Err(Error("PRIMARY_ERROR"))) });
        let (_, failure) = running.join_next().await.unwrap().unwrap();
        running.spawn(async { ("another".into(), Err(Error("SECONDARY_ERROR"))) });
        let mut draining = Box::pin(service.drain_jobs(running, failure));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(draining.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert_eq!(service.job("physical").unwrap().1.state, "running");
        resume.send(()).unwrap();
        assert_eq!(draining.await.unwrap_err().0, "PRIMARY_ERROR");
        let terminal = service.job("physical").unwrap().1;
        assert_eq!(terminal.state, "succeeded");
        assert!(terminal.lease_owner.is_none());
        assert!(terminal.result.is_some());
        assert!(service.active().unwrap().1.is_empty());
        service.close(Ok(())).await.unwrap();
    }

    #[tokio::test]
    async fn completed_scheduler_error_is_collected_before_storage_close() {
        let (_fixture, service, _) = fixture("scheduler-error", "").await;
        service
            .storage
            .commit(&CommitRequest {
                request_id: "corrupt-active".into(),
                config_generation: 1,
                policy_revision: None,
                changes: vec![Change {
                    key: active_key(),
                    expected_revision: None,
                    content: "[\"missing\"]".into(),
                }],
            })
            .await
            .unwrap();
        let error = serve(service.clone(), std::future::pending)
            .await
            .unwrap_err();
        assert_eq!(error.0, "JOB_NOT_FOUND");
        assert!(service.stopping.load(std::sync::atomic::Ordering::Acquire));
        assert!(
            service
                .storage
                .commit(&CommitRequest {
                    request_id: "after-close".into(),
                    config_generation: 1,
                    policy_revision: None,
                    changes: vec![Change {
                        key: job_key("after-close"),
                        expected_revision: None,
                        content: "probe".into()
                    }],
                })
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn queue_bytes_concurrent_recoverable_jobs_keep_their_reservation() {
        let config = "[runtime]\nmemory_budget_mib=8\nmax_queued_jobs=2";
        let (fixture, service, binding) = fixture("queue-bytes-restart", config).await;
        let path = fixture.0.join("transcript.jsonl");
        let (a, b) = tokio::join!(
            service.submit("a".into(), binding.clone(), path.clone()),
            service.submit("b".into(), binding.clone(), path.clone())
        );
        let (winner, loser, failure) = match (a, b) {
            (Ok(_), Err(error)) => ("a", "b", error),
            (Err(error), Ok(_)) => ("b", "a", error),
            _ => panic!("one recoverable reservation should fit in 128 KiB"),
        };
        assert_eq!(failure.0, "RESOURCE_BUSY");
        assert!(service.claim(winner, 0).await.unwrap());
        assert_eq!(
            service
                .submit(loser.into(), binding.clone(), path.clone())
                .await
                .unwrap_err()
                .0,
            "RESOURCE_BUSY"
        );
        let replay = service
            .submit(winner.into(), binding.clone(), path.clone())
            .await
            .unwrap();
        assert_eq!(replay["state"], "running");
        service.storage.close().await.unwrap();
        drop(service);
        let (service, binding) = service_at(&fixture.0, config).await;
        service.recover().await.unwrap();
        assert_eq!(service.job(winner).unwrap().1.state, "queued");
        assert_eq!(
            service
                .submit(loser.into(), binding.clone(), path.clone())
                .await
                .unwrap_err()
                .0,
            "RESOURCE_BUSY"
        );
        assert_eq!(service.job(loser).err().unwrap().0, "JOB_NOT_FOUND");
        assert_eq!(
            service.cancel_job(winner.into()).await.unwrap()["state"],
            "cancelled"
        );
        assert_eq!(
            service.submit(loser.into(), binding, path).await.unwrap()["state"],
            "queued"
        );
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn queue_bytes_charge_serialized_models_and_release_on_claim() {
        let (_fixture, service, _) = fixture(
            "queue-bytes-model",
            "[runtime]\nmemory_budget_mib=8\nmax_queued_jobs=10\n[models.text]\nkind='text'\nendpoint='http://127.0.0.1:1/v1'\nmodel='fixture'\nlocal=true",
        ).await;
        let plan = crate::provider::Plan {
            calls: vec![crate::provider::Call {
                profile: "text".into(),
                input: crate::provider::Input::Text {
                    prompt: "sample ".repeat(2143),
                    max_output_tokens: 1,
                },
            }],
        };
        let mut bytes = 0;
        for n in 0..8 {
            let id = format!("model-{n}");
            service
                .submit_model(id.clone(), plan.clone())
                .await
                .unwrap();
            bytes += service
                .storage
                .current(&job_key(&id))
                .unwrap()
                .unwrap()
                .content
                .len();
        }
        assert!(bytes <= 128 * 1024 && bytes + bytes / 8 > 128 * 1024);
        assert!(
            matches!(
                service.submit_model("model-8".into(), plan.clone()).await,
                Err(Error("RESOURCE_BUSY"))
            ),
            "a ninth model fits the item limit but exceeds 128 KiB of queued bytes"
        );
        // Each existing model was decoded once across all admission scans.
        assert_eq!(service.admission.lock().await.summary_decodes, 8);
        assert_eq!(service.job("model-8").err().unwrap().0, "JOB_NOT_FOUND");
        // First confirm that reading each cached revision copies the complete payload.
        let before = service.storage.job_bytes_cloned().await;
        for n in 0..8 {
            service.job_revision(&format!("model-{n}")).unwrap();
        }
        let copied = service.storage.job_bytes_cloned().await;
        assert_eq!(copied - before, bytes);
        // The same full queue still rejects a ninth job without copying those inputs.
        assert!(matches!(
            service.submit_model("model-8".into(), plan.clone()).await,
            Err(Error("RESOURCE_BUSY"))
        ));
        assert_eq!(service.storage.job_bytes_cloned().await - copied, 0);
        assert_eq!(
            service
                .submit_retrieval("small".into(), crate::retrieval::Request::Sync)
                .await
                .unwrap()["state"],
            "queued"
        );
        assert_eq!(service.admission.lock().await.summary_decodes, 8);
        assert!(service.claim("model-0", 0).await.unwrap());
        service.submit_model("model-8".into(), plan).await.unwrap();
        // Only the new sync and the changed model need fresh validation.
        assert_eq!(service.admission.lock().await.summary_decodes, 10);
        // Running model work leaves its waiting slot available. Cap counts waiters.
        service
            .submit_retrieval("last".into(), crate::retrieval::Request::Sync)
            .await
            .unwrap();
        assert!(matches!(
            service
                .submit_retrieval("count".into(), crate::retrieval::Request::Sync)
                .await,
            Err(Error("RESOURCE_BUSY"))
        ));
        // A matching sequence alone cannot identify a revision across restores.
        let mut restored = service.job_revision("model-2").unwrap();
        restored.content = "{}".into();
        restored.content_sha256 = hash(restored.content.as_bytes());
        assert!(!service.storage.cached_poll_matches(
            &restored.key,
            restored.commit_seq,
            &restored.content_sha256
        ));
        assert!(
            service
                .admission
                .lock()
                .await
                .take_summary("model-2", restored)
                .is_err()
        );
        // A changed, invalid row still fails validation before the queue cap.
        let (revision, mut job) = service.job("model-1").unwrap();
        job.attempt = MAX_ATTEMPTS + 1;
        service
            .save_job(&job, Some(revision), vec![])
            .await
            .unwrap();
        assert!(matches!(
            service
                .submit_retrieval("count".into(), crate::retrieval::Request::Sync)
                .await,
            Err(Error("JOB_CORRUPT"))
        ));
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn memory_pressure_preserves_replay_and_queued_deadlines() {
        let (fixture, service, binding) = fixture("memory-pressure", "").await;
        let path = fixture.0.join("missing.jsonl");
        for id in ["expire", "recover"] {
            service
                .submit(id.into(), binding.clone(), path.clone())
                .await
                .unwrap();
        }
        let original = service.job("recover").unwrap().1;
        for measured in [
            Some((512 * 1024 * 1024, 0)),
            Some((1, 2048 * 1024 * 1024)),
            None,
        ] {
            service.resources.set_fixture_sample(measured);
            assert_eq!(service.resource_status().await["draining"], true);
            service
                .submit("recover".into(), binding.clone(), path.clone())
                .await
                .unwrap();
            let error = service
                .submit("refused".into(), binding.clone(), path.clone())
                .await
                .unwrap_err();
            assert_eq!(error.0, "RESOURCE_BUSY");
            assert_eq!(service.job("refused").err().unwrap().0, "JOB_NOT_FOUND");
            assert!(!service.claim("recover", 0).await.unwrap());
            let job = service.job("recover").unwrap().1;
            assert_eq!(job.state, "queued");
            assert_eq!(job.attempt, original.attempt);
            assert_eq!(job.queue_deadline_ms, original.queue_deadline_ms);
            assert_eq!(job.config_generation, original.config_generation);
            assert_eq!(job.config_digest, original.config_digest);
            assert!(job.started_at_ms.is_none());
        }
        let (revision, mut job) = service.job("expire").unwrap();
        job.queue_deadline_ms = ipc::now_ms().unwrap().saturating_sub(1);
        service
            .save_job(&job, Some(revision), vec![])
            .await
            .unwrap();
        assert!(!service.claim("expire", 0).await.unwrap());
        assert_eq!(service.job("expire").unwrap().1.state, "failed");
        assert_eq!(
            service.job("expire").unwrap().1.error.as_deref(),
            Some("QUEUE_TIMEOUT")
        );
        service.resources.set_fixture_sample(Some((1024 * 1024, 0)));
        assert_eq!(service.resource_status().await["draining"], false);
        assert!(service.claim("recover", 0).await.unwrap());
        let (revision, job) = service.job("recover").unwrap();
        service
            .finish_job(job, revision, "cancelled", Some("CANCELLED"))
            .await
            .unwrap();
        service.storage.close().await.unwrap();
    }

    async fn stop_during_space_probe<T>(
        fixture: &Fixture,
        service: &Arc<Service>,
        operation: impl Future<Output = T>,
    ) -> T {
        let gate = crate::storage::crash_tests::native_open::Gate::new(
            &fixture.0.join("data/authority/kv"),
        );
        let (entered, ready) = tokio::sync::oneshot::channel();
        let (resume, done) = std::sync::mpsc::channel();
        let observer = tokio::task::spawn_blocking(move || {
            gate.reached.recv_timeout(Duration::from_secs(5)).unwrap();
            entered.send(()).unwrap();
            let stopped = done.recv_timeout(Duration::from_secs(5));
            drop(gate);
            stopped
        });
        let (result, ()) = tokio::join!(operation, async {
            ready.await.unwrap();
            service.dispatch("stop", Command::Stop).await.unwrap();
            let _ = resume.send(());
        });
        observer.await.unwrap().unwrap();
        result
    }

    #[tokio::test]
    async fn stop_during_index_space_probe_prevents_admission() {
        let (fixture, service, _) = fixture("stop-index-probe", "").await;
        let submit = service.submit_retrieval("waiting".into(), crate::retrieval::Request::Sync);
        let result = stop_during_space_probe(&fixture, &service, submit).await;
        assert_eq!(result.unwrap_err().0, "RESOURCE_BUSY");
        assert_eq!(service.job("waiting").err().unwrap().0, "JOB_NOT_FOUND");
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn stop_during_capture_space_probe_preserves_last_attempt() {
        let (fixture, service, binding) = fixture("stop-probe", "").await;
        service
            .submit("waiting".into(), binding, fixture.0.join("missing.jsonl"))
            .await
            .unwrap();
        let (revision, mut job) = service.job("waiting").unwrap();
        job.attempt = MAX_ATTEMPTS - 1;
        service
            .save_job(&job, Some(revision), vec![])
            .await
            .unwrap();
        let before = service.job("waiting").unwrap().0;
        let claimed =
            stop_during_space_probe(&fixture, &service, service.claim("waiting", 0)).await;
        assert!(!claimed.unwrap());
        let (revision, job) = service.job("waiting").unwrap();
        assert_eq!(revision, before);
        assert_eq!(job.state, "queued");
        assert_eq!(job.attempt, MAX_ATTEMPTS - 1);
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn claim_checks_reloaded_cap_after_waiting_for_admission() {
        let (fixture, service, binding) =
            fixture("cap", "[runtime]\nmax_concurrent_jobs=2\n").await;
        for id in ["owned", "waiting"] {
            service
                .submit(id.into(), binding.clone(), fixture.0.join("missing.jsonl"))
                .await
                .unwrap();
        }
        assert!(service.claim("owned", 0).await.unwrap());
        let guard = service.admission.lock().await;
        let old_permission = 1 < service
            .config
            .pin()
            .resolved()
            .config()
            .runtime
            .max_concurrent_jobs;
        assert!(old_permission);
        let mut claimant = Box::pin(service.claim("waiting", 1));
        std::future::poll_fn(|cx| {
            assert!(std::future::Future::poll(claimant.as_mut(), cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        let candidate = format!(
            "[access]\nread_roots=[{:?}]\n[runtime]\nmax_concurrent_jobs=1\n",
            fixture.0
        );
        service.config.reload(&candidate, None, |_| Ok(())).unwrap();
        configuration::save(&service.storage, &service.config.checkpoint().unwrap())
            .await
            .unwrap();
        drop(guard);
        assert!(
            !claimant.await.unwrap(),
            "claim used the old concurrency cap"
        );
        let waiting = service.job("waiting").unwrap().1;
        assert_eq!(waiting.state, "queued");
        assert!(waiting.started_at_ms.is_none());
        assert_eq!(waiting.config_generation, 1);
        let (revision, owned) = service.job("owned").unwrap();
        service
            .finish_job(owned, revision, "cancelled", Some("CANCELLED"))
            .await
            .unwrap();
        assert!(service.claim("waiting", 0).await.unwrap());
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn recovered_jobs_keep_retry_exhaustion_and_original_deadlines() {
        let (fixture, service, binding) = fixture("recovery", "").await;
        for (id, expected) in [("attempts", "RETRY_EXHAUSTED"), ("deadline", "JOB_TIMEOUT")] {
            service
                .submit(id.into(), binding.clone(), fixture.0.join("missing.jsonl"))
                .await
                .unwrap();
            assert!(service.claim(id, 0).await.unwrap());
            let (revision, mut interrupted) = service.job(id).unwrap();
            if id == "attempts" {
                interrupted.attempt = MAX_ATTEMPTS;
            } else {
                interrupted.started_at_ms = Some(1);
                interrupted.execution_deadline_ms = Some(1 + interrupted.execution_budget_ms);
            }
            interrupted.lease_owner = Some("previous-daemon".into());
            service
                .save_job(&interrupted, Some(revision), vec![])
                .await
                .unwrap();
            service.recover().await.unwrap();
            let recovered = service.job(id).unwrap().1;
            assert_eq!(recovered.attempt, interrupted.attempt);
            assert_eq!(
                recovered.execution_deadline_ms,
                interrupted.execution_deadline_ms
            );
            assert_eq!(recovered.started_at_ms, interrupted.started_at_ms);
            assert!(recovered.lease_owner.is_none());
            assert!(!service.claim(id, 0).await.unwrap());
            let terminal = service.job(id).unwrap().1;
            assert_eq!(terminal.state, "failed");
            assert_eq!(terminal.error.as_deref(), Some(expected));
            assert!(service.active().unwrap().1.is_empty());
        }
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn admission_reuses_a_busy_snapshot_without_filling_the_poll_cache() {
        use crate::storage::crash_tests::TRANSACTION_BEGINS;

        let (dir, service, binding) = fixture("admission-poll", "").await;
        let id = "waiting";
        service
            .submit(id.into(), binding, dir.0.join("capture.jsonl"))
            .await
            .unwrap();
        // A reopened store has neither of the original writer's cached heads.
        service.close(Ok(())).await.unwrap();
        drop(service);
        let (service, _) = service_at(&dir.0, "").await;
        let mut poll = service.storage.poll_heads();
        let mut scan = |expected, state| {
            TRANSACTION_BEGINS.sync_scope(Default::default(), || {
                let (_, ids) = Service::decode_active(poll(&active_key()).unwrap()).unwrap();
                assert_eq!(ids, [id]);
                let row = poll(&job_key(id)).unwrap().unwrap();
                assert_eq!(Service::decode_job(id, &row).unwrap().state, state);
                assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), expected);
            });
        };
        // Busy scans check both heads in one snapshot. Only idle scans fill the cache.
        for (busy_hits, idle_begins) in [(0, 2), (2, 0)] {
            let hits = service.storage.head_hits().await;
            service
                .storage
                .serialized_read(|| {
                    scan(1, "queued");
                    Ok(())
                })
                .await
                .unwrap();
            assert_eq!(service.storage.head_hits().await, hits + busy_hits);
            scan(idle_begins, "queued");
        }
        assert!(service.claim(id, 0).await.unwrap());
        let hits = service.storage.head_hits().await;
        service
            .storage
            .serialized_read(|| {
                scan(1, "running");
                Ok(())
            })
            .await
            .unwrap();
        // The claim replaced the cached job and retained the active list.
        assert_eq!(service.storage.head_hits().await, hits + 2);
        scan(0, "running");
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn index_queue_observation_preserves_its_point_across_claim_and_cancellation() {
        let (dir, service, binding) = fixture("queue-observation-history", "").await;
        let empty = service.storage.sequence().unwrap();
        let id = "changes-state";
        service
            .submit(id.into(), binding, dir.0.join("capture.jsonl"))
            .await
            .unwrap();
        let queued = service.storage.sequence().unwrap();
        service.active().unwrap();
        let bytes = service
            .storage
            .current_for_poll(&job_key(id))
            .unwrap()
            .unwrap()
            .content
            .len();
        let hits = service.storage.head_hits().await;
        use crate::storage::crash_tests::TRANSACTION_BEGINS;
        TRANSACTION_BEGINS.sync_scope(Default::default(), || {
            let (_, active) = crate::retrieval::Index::status_report(
                &service.storage,
                service.config.pin().resolved(),
            )
            .unwrap();
            assert!(active.is_none());
            // Published state and sequence share one snapshot. Pending rebuild and active vector read separately.
            assert_eq!(TRANSACTION_BEGINS.with(|n| n.replace(0)), 3);
            assert_eq!(
                service.queue_observation(None).unwrap(),
                json!({
                    "storage_seq":queued, "queued":1, "running":0, "queued_json_bytes":bytes
                })
            );
            assert_eq!(TRANSACTION_BEGINS.with(std::cell::Cell::get), 1);
        });
        assert_eq!(service.storage.head_hits().await, hits + 2);
        assert!(service.claim(id, 0).await.unwrap());
        let running = service.storage.sequence().unwrap();
        assert_eq!(service.job(id).unwrap().1.state, "running");
        assert_eq!(
            service.queue_observation(Some(queued)).unwrap()["queued"],
            1
        );
        service.cancel_job(id.into()).await.unwrap();
        service.clone().execute_job(id.into()).await.unwrap();
        let cancelled = service.storage.sequence().unwrap();
        assert_eq!(service.job(id).unwrap().1.state, "cancelled");
        for (at, queued, running, size) in [
            (empty, 0, 0, 0),
            (queued, 1, 0, bytes),
            (running, 0, 1, 0),
            (cancelled, 0, 0, 0),
        ] {
            assert_eq!(
                service.queue_observation(Some(at)).unwrap(),
                json!({"storage_seq":at, "queued":queued, "running":running, "queued_json_bytes":size})
            );
        }
        assert_eq!(
            service
                .queue_observation(Some(cancelled + 1))
                .unwrap_err()
                .0,
            "INVALID_READ_POINT"
        );
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn index_queue_observation_rejects_broken_active_rows() {
        let (dir, service, binding) = fixture("queue-observation-corrupt", "").await;
        let id = "listed";
        service
            .submit(id.into(), binding, dir.0.join("capture.jsonl"))
            .await
            .unwrap();
        for (case, (key, content)) in [
            (job_key(id), json!({"id":"wrong","state":"queued"})),
            (job_key(id), json!({"id":id,"state":"succeeded"})),
            (active_key(), json!(["missing"])),
            (active_key(), json!([id, id])),
        ]
        .into_iter()
        .enumerate()
        {
            let previous = service.storage.current(&key).unwrap().unwrap().commit_seq;
            let receipt = service
                .storage
                .commit(&CommitRequest {
                    request_id: format!("break-queue-{case}"),
                    config_generation: 1,
                    policy_revision: None,
                    changes: vec![Change {
                        key,
                        expected_revision: Some(previous),
                        content: content.to_string(),
                    }],
                })
                .await
                .unwrap();
            assert_eq!(
                service
                    .queue_observation(Some(receipt.commit_seq))
                    .unwrap_err()
                    .0,
                "JOB_CORRUPT"
            );
        }
        service.storage.close().await.unwrap();
    }

    #[tokio::test]
    async fn index_status_discards_raced_results_and_rechecks_the_grant() {
        for (failed, restore) in [(false, false), (true, false), (true, true)] {
            let (_dir, service, _) = fixture("index-status-grant", "").await;
            let (started, mut ready) = tokio::sync::mpsc::channel(1);
            let (resume, paused) = std::sync::mpsc::channel();
            let reader = service.clone();
            let observation = tokio::task::spawn_blocking(move || {
                let first = std::cell::Cell::new(true);
                tokio::runtime::Handle::current().block_on(reader.read_index_status(|| {
                    if !first.replace(false) {
                        return Ok(json!("fresh"));
                    }
                    started.try_send(()).unwrap();
                    paused.recv_timeout(Duration::from_secs(10)).unwrap();
                    if failed {
                        Err(crate::storage::StorageError::new("INDEX_CORRUPT"))
                    } else {
                        Ok(json!("stale"))
                    }
                }))
            });
            ready.recv().await.unwrap();
            service
                .dispatch("revoke", Command::AccessSet { scope: None })
                .await
                .unwrap();
            if restore {
                service
                    .dispatch(
                        "restore",
                        Command::AccessSet {
                            scope: Some(owner_scope()),
                        },
                    )
                    .await
                    .unwrap();
            }
            resume.send(()).unwrap();
            let result = observation.await.unwrap();
            if restore {
                assert_eq!(result.unwrap(), json!("fresh"));
            } else {
                assert_eq!(result.unwrap_err().0, "READ_DENIED");
            }
            service.storage.close().await.unwrap();
        }
    }

    #[tokio::test]
    async fn capture_resolves_paths_off_the_ipc_thread_and_rechecks_each_page() {
        let (fixture, service, binding) = fixture("capture-path-worker", "").await;
        let parent = fixture.0.join("source");
        std::fs::create_dir(&parent).unwrap();
        let path = parent.join("capture.jsonl");
        std::fs::write(&path, resume_frame("first") + &resume_frame("second")).unwrap();
        use crate::storage::crash_tests::AUTHORITY_PROBES;
        let probes = AUTHORITY_PROBES.get();
        let before = PATH_LOOKUPS.get();
        let origins = JOB_ORIGINS.get();
        service
            .submit("capture".into(), binding.clone(), path)
            .await
            .unwrap();
        assert_eq!(JOB_ORIGINS.get(), origins);
        assert!(service.claim("capture", 0).await.unwrap());
        let (reached, ready) = tokio::sync::oneshot::channel();
        let (resume, release) = tokio::sync::oneshot::channel();
        *service.batch_gate.lock().await = Some(BatchGate {
            reached,
            resume: release,
        });
        let worker = tokio::spawn(service.clone().execute_job("capture".into()));
        ready.await.unwrap();
        std::fs::rename(parent, fixture.0.join("moved")).unwrap();
        resume.send(()).unwrap();
        worker.await.unwrap().unwrap();
        let job = service.job("capture").unwrap().1;
        assert_eq!(job.state, "failed");
        assert_eq!(job.error.as_deref(), Some("IO_ERROR"));
        assert_eq!(job.attempt, 1);
        let report: ReconcileReport = serde_json::from_value(job.result.unwrap()).unwrap();
        assert_eq!(report.processed, 1);
        assert_eq!(
            report.checkpoint.checkpoint.pending,
            Some(PendingReason::Backlog)
        );
        assert_eq!(
            Capture::new(&service.storage)
                .checkpoint(&binding.binding().unwrap())
                .unwrap(),
            Some(report.checkpoint)
        );
        assert_eq!(PATH_LOOKUPS.get(), before);
        assert_eq!(AUTHORITY_PROBES.get(), probes);
        service.close(Ok(())).await.unwrap();
    }

    #[tokio::test]
    async fn index_queue_observation_returns_during_an_active_capture_page() {
        use futures::FutureExt;

        let (fixture, service, binding) = fixture("queue-observation-batch", "").await;
        let path = fixture.0.join("capture.jsonl");
        std::fs::write(&path, "").unwrap();
        for id in ["working", "waiting"] {
            service
                .submit(id.into(), binding.clone(), path.clone())
                .await
                .unwrap();
        }
        assert!(service.claim("working", 0).await.unwrap());
        let (reached, ready) = tokio::sync::oneshot::channel();
        let (resume, release) = tokio::sync::oneshot::channel();
        *service.batch_gate.lock().await = Some(BatchGate {
            reached,
            resume: release,
        });
        let guard = service.admission.lock().await;
        let mut execution = Box::pin(service.clone().execute_job("working".into()));
        let mut next = Box::pin(service.admission.lock());
        assert!(futures::poll!(&mut execution).is_pending());
        assert!(futures::poll!(&mut next).is_pending());
        drop(guard);
        assert!(futures::poll!(&mut execution).is_pending());
        // The first page must not requeue behind a later admission.
        assert!(futures::poll!(&mut next).is_pending());
        drop(next);
        let worker = tokio::spawn(execution);
        ready.await.unwrap();
        let point = service.storage.sequence().unwrap();
        let waiting_bytes = service
            .storage
            .current(&job_key("waiting"))
            .unwrap()
            .unwrap()
            .content
            .len();
        let request = service.dispatch(
            "queue-read",
            Command::IndexStatus {
                include_queue: true,
                include_build_epoch: true,
            },
        );
        let result = service
            .storage
            .serialized_read(|| Ok(request.now_or_never()))
            .await
            .unwrap();
        resume.send(()).unwrap();
        worker.await.unwrap().unwrap();
        service.cancel_job("waiting".into()).await.unwrap();
        service.storage.close().await.unwrap();
        let result = result
            .expect("queue observation waited for the writer or capture page")
            .unwrap();
        assert_eq!(result["build_epoch"], 0);
        assert_eq!(
            result["queue"],
            json!({"storage_seq":point,"running":1,"queued":1,"queued_json_bytes":waiting_bytes})
        );
    }

    fn resume_frame(id: &str) -> String {
        let row = json!({"schema_version":1,"event":{
            "event_id":id,"source_version":"1","runtime_instance":"test","branch":"main",
            "parent":null,"fork_cutoff":null,"event_time_ms":null,"observed_time_ms":1,
            "visibility":"user","kind":{"kind":"resume"},"text":"original"
        },"raw_hex":"726177"});
        format!("{row}\n")
    }

    #[tokio::test(start_paused = true)]
    async fn final_physical_batch_obeys_the_original_execution_deadline() {
        let (fixture, service, binding) = fixture("final-deadline", "").await;
        let path = fixture.0.join("capture.jsonl");
        for (id, expired, frame) in [
            ("before", false, false),
            ("after", true, false),
            ("frame-before", false, true),
            ("frame-after", true, true),
        ] {
            let input = if frame {
                resume_frame(id)
            } else {
                String::new()
            };
            std::fs::write(&path, input).unwrap();
            let mut binding = binding.clone();
            binding.stream = id.into();
            service
                .submit(id.into(), binding.clone(), path.clone())
                .await
                .unwrap();
            assert!(service.claim(id, 0).await.unwrap());
            let (claimed, original) = service.job(id).unwrap();
            let (reached, ready) = tokio::sync::oneshot::channel();
            let (resume, release) = tokio::sync::oneshot::channel();
            *service.batch_gate.lock().await = Some(BatchGate {
                reached,
                resume: release,
            });
            let worker = tokio::spawn(service.clone().execute_job(id.into()));
            let end = ready.await.unwrap();
            let until_end = end.saturating_duration_since(tokio::time::Instant::now());
            assert!(until_end > Duration::from_millis(1));
            tokio::time::advance(if expired {
                until_end + Duration::from_millis(1)
            } else {
                until_end - Duration::from_millis(1)
            })
            .await;
            assert!(!worker.is_finished());
            resume.send(()).unwrap();
            worker.await.unwrap().unwrap();
            // The final batch needs no intermediate running-job write.
            let row = service.storage.current(&job_key(id)).unwrap().unwrap();
            assert_eq!(row.previous, Some(claimed));
            let terminal = service.job(id).unwrap().1;
            assert_eq!(terminal.state, if expired { "failed" } else { "succeeded" });
            assert_eq!(terminal.error.as_deref(), expired.then_some("JOB_TIMEOUT"));
            assert_eq!(
                terminal.execution_deadline_ms,
                original.execution_deadline_ms
            );
            assert_eq!(terminal.started_at_ms, original.started_at_ms);
            let report: ReconcileReport = serde_json::from_value(terminal.result.unwrap()).unwrap();
            assert_eq!(report.processed, usize::from(frame));
            assert_ne!(
                report.checkpoint.checkpoint.pending,
                Some(PendingReason::Backlog)
            );
            assert_eq!(
                Capture::new(&service.storage)
                    .checkpoint(&binding.binding().unwrap())
                    .unwrap()
                    .unwrap()
                    .revision,
                report.checkpoint.revision
            );
            assert!(service.active().unwrap().1.is_empty());
        }
        service.storage.close().await.unwrap();
    }
    #[tokio::test]
    async fn model_workflow_keeps_its_original_clock_through_restore_wait() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt};
        let mut observed = Vec::new();
        for (name, advance_s, already_expired) in [
            ("before", 1, false),
            ("after", 11, false),
            ("expired", 0, true),
        ] {
            let endpoint = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = endpoint.local_addr().unwrap();
            let sends = Arc::new(AtomicUsize::new(0));
            let counted = sends.clone();
            let server = tokio::spawn(async move {
                let (stream, _) = endpoint.accept().await.unwrap();
                let mut stream = tokio::io::BufReader::new(stream);
                let mut length = None;
                for _ in 0..32 {
                    let mut line = String::new();
                    assert!(stream.read_line(&mut line).await.unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':')
                        && name.eq_ignore_ascii_case("content-length")
                    {
                        length = Some(value.trim().parse::<usize>().unwrap());
                    }
                }
                let length = length.unwrap();
                assert!(length < 4096);
                stream.read_exact(&mut vec![0; length]).await.unwrap();
                counted.fetch_add(1, Ordering::SeqCst);
                let body = r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"ok"},"finish_reason":"stop"}]}"#;
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = stream.get_mut().write_all(response.as_bytes()).await;
            });
            let extra = format!(
                "[timeouts]\nworkflow='10s'\nrunner='1s'\nstartup='1ms'\ncleanup='1ms'\ntools='1ms'\nsummary='1ms'\n[models.text]\nkind='text'\nendpoint='http://{address}/v1'\nmodel='fixture'\nlocal=true\n"
            );
            let (_fixture, service, _) = fixture(&format!("model-clock-{name}"), &extra).await;
            let plan = serde_json::from_value(json!({"calls":[{"profile":"text","input":{"kind":"text","prompt":"hello","max_output_tokens":32}}]})).unwrap();
            service.submit_model(name.into(), plan).await.unwrap();
            assert!(service.claim(name, 0).await.unwrap());
            if already_expired {
                let (revision, mut job) = service.job(name).unwrap();
                let started = ipc::now_ms().unwrap() - 20_000;
                job.started_at_ms = Some(started);
                job.execution_deadline_ms = Some(started + job.execution_budget_ms);
                service
                    .save_job(&job, Some(revision), vec![])
                    .await
                    .unwrap();
            }
            let original = service.job(name).unwrap().1;
            let first = service.admission.lock().await;
            let mut execution = Box::pin(service.clone().execute_job(name.into()));
            std::future::poll_fn(|cx| {
                assert!(std::future::Future::poll(execution.as_mut(), cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            let mut blocker = Box::pin(service.admission.lock());
            std::future::poll_fn(|cx| {
                assert!(std::future::Future::poll(blocker.as_mut(), cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            drop(first);
            std::future::poll_fn(|cx| {
                assert!(std::future::Future::poll(execution.as_mut(), cx).is_pending());
                std::task::Poll::Ready(())
            })
            .await;
            let second = blocker.await;
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(advance_s)).await;
            tokio::time::resume();
            drop(second);
            let outcome = tokio::time::timeout(Duration::from_secs(5), execution).await;
            server.abort();
            let _ = server.await;
            let terminal = service.show_job(name, false).await.unwrap();
            let physical_sends = sends.load(Ordering::SeqCst);
            service.storage.close().await.unwrap();
            outcome.unwrap().unwrap();
            observed.push((name, original, terminal, physical_sends));
        }
        for (name, _, terminal, sends) in &observed {
            eprintln!(
                "clock-case {name}: state={} error={} sends={sends}",
                terminal["state"], terminal["error"]
            );
        }
        observed.sort_by_key(|(name, _, _, _)| *name);
        for (name, original, terminal, sends) in observed {
            assert_eq!(terminal["started_at_ms"], original.started_at_ms.unwrap());
            assert_eq!(
                terminal["execution_deadline_ms"],
                original.execution_deadline_ms.unwrap()
            );
            if name == "before" {
                assert_eq!(terminal["state"], "succeeded");
                assert_eq!(sends, 1);
                let trace = &terminal["result"]["calls"][0]["trace"]["workflow"];
                assert_eq!(trace["configured_ms"], original.execution_budget_ms);
                assert_eq!(trace["started_at_unix_ms"], original.started_at_ms.unwrap());
            } else {
                assert_eq!(terminal["state"], "failed", "{name}: {terminal}");
                assert_eq!(terminal["error"], "WORKFLOW_TIMEOUT", "{name}: {terminal}");
                assert_eq!(sends, 0, "{name}: an exhausted workflow sent a request");
            }
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Job {
    schema_version: u32,
    id: String,
    request_sha256: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding: Option<CaptureInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_plan: Option<crate::provider::Plan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extraction_plan: Option<crate::extraction::Plan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extraction_native: Option<consult::NativeExecutor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extraction_review_mode: Option<crate::config::ReviewMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    grill_plan: Option<crate::grill::Plan>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    grill_natives: std::collections::BTreeMap<String, consult::NativeExecutor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    consult_plan: Option<consult::Plan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retrieval_plan: Option<crate::retrieval::Request>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retrieval_target_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    retrieval_vector_config_generation: Option<u64>,
    config_generation: u64,
    config_digest: String,
    accepted_at_ms: u64,
    queue_deadline_ms: u64,
    execution_budget_ms: u64,
    started_at_ms: Option<u64>,
    execution_deadline_ms: Option<u64>,
    attempt: u32,
    retry_at_ms: u64,
    lease_owner: Option<String>,
    lease_until_ms: Option<u64>,
    state: String,
    cancel_requested: bool,
    error: Option<String>,
    result: Option<Value>,
}
type CaptureTurns = BTreeMap<String, Arc<MixedQueue>>;

// Claims later in a scan must revisit an earlier ready job if a global
// admission condition changes. A cancelled waiter releases the next cursor.
enum ScanWait {
    Clear,
    Waiting(String),
    // An earlier maintenance job deferred under pressure. Ordinary searches may
    // retry in queue order; captures cannot overtake this job on the same scan.
    Maintenance(String),
    Rescan,
}

#[derive(Default)]
pub(super) struct JobAdmission {
    kinds: Arc<MixedQueue>,
    turns: CaptureTurns,
    capture_since_scan: bool,
    // Only the last admission scan (at most MAX_ACTIVE validated revisions).
    summaries: BTreeMap<String, AdmissionSummary>,
    #[cfg(test)]
    summary_decodes: usize,
}

struct AdmissionSummary {
    key: RecordKey,
    commit_seq: u64,
    content_sha256: String,
    kind: QueueKind,
    queued: bool,
    reserved_bytes: usize,
}

impl JobAdmission {
    fn take_cached_summary(
        &mut self,
        id: &str,
        storage: &Storage,
    ) -> Option<(String, AdmissionSummary)> {
        let cached = self.summaries.get(id)?;
        if !storage.cached_poll_matches(&cached.key, cached.commit_seq, &cached.content_sha256) {
            return None;
        }
        self.summaries.remove_entry(id)
    }

    fn take_summary(
        &mut self,
        id: &str,
        revision: crate::storage::Revision,
    ) -> Result<(String, AdmissionSummary)> {
        if let Some((key, cached)) = self.summaries.remove_entry(id)
            && cached.commit_seq == revision.commit_seq
            && cached.content_sha256 == revision.content_sha256
        {
            return Ok((key, cached));
        }
        #[cfg(test)]
        {
            self.summary_decodes += 1;
        }
        let job = Service::decode_job(id, &revision)?;
        let summary = AdmissionSummary {
            key: revision.key,
            commit_seq: revision.commit_seq,
            content_sha256: revision.content_sha256,
            kind: job.queue_kind(),
            queued: job.state == "queued",
            reserved_bytes: job.queue_reservation(revision.content.len()),
        };
        Ok((job.id, summary))
    }
}

#[derive(Clone, Copy)]
enum QueueKind {
    Capture,
    Search,
    Sync,
    Rebuild,
    Other,
}

#[derive(Clone, Default)]
struct MixedQueue {
    captures: BTreeSet<String>,
    searches: BTreeSet<String>,
}

impl MixedQueue {
    fn observe(&mut self, id: &str, kind: QueueKind) {
        match kind {
            QueueKind::Capture => {
                self.captures.insert(id.to_owned());
            }
            QueueKind::Search => {
                self.searches.insert(id.to_owned());
            }
            _ => {}
        }
    }

    // Return whether this is the first opportunity to yield the last slot
    // and how many jobs a serial capture would pass if its claim succeeds.
    fn choose(
        self: &Arc<Self>,
        scan: &mut [String],
        index: usize,
        owned: &BTreeSet<String>,
        cap: usize,
        turns: &mut CaptureTurns,
        active_ids: impl FnOnce() -> Result<Vec<String>>,
    ) -> Result<(bool, usize)> {
        let (inspected, ids) = scan.split_at_mut(index);
        let serial = cap == 1 && owned.is_empty();
        if (!serial && cap < 2) || owned.len() + 1 < cap || owned.contains(&ids[0]) {
            return Ok((false, 0));
        }
        // A serial slot is free for each individual attempt, even when a
        // previous running record would not fit above the disk reserve.
        let first_turn = !turns.contains_key(&ids[0]);
        if first_turn && (serial || !inspected.iter().any(|id| turns.contains_key(id))) {
            turns.insert(ids[0].clone(), Arc::clone(self));
        }
        if self.captures.is_empty()
            || owned.len() >= cap
            || (!serial && owned.is_disjoint(&self.searches))
            || !owned.is_disjoint(&self.captures)
        {
            return Ok((false, 0));
        }
        // Never promote a capture past an older model, maintenance or other job.
        let Some(next) =
            (1..ids.len()).find(|&i| !owned.contains(&ids[i]) && self.captures.contains(&ids[i]))
        else {
            return Ok((first_turn, 0));
        };
        let mut serial_passed = 0;
        if turns
            .get(&ids[0])
            .unwrap_or(self)
            .captures
            .contains(&ids[next])
        {
            let mut others = inspected.iter().chain(&ids[1..next]).filter(|id| {
                !id.is_empty()
                    && !owned.contains(*id)
                    && !self.searches.contains(*id)
                    && !self.captures.contains(*id)
            });
            if let Some(first) = others.next() {
                // A cancellation followed by admission can remove an id from
                // the hints after this scan copied its queue. Only live jobs
                // before this capture can block its turn.
                let active = active_ids()?;
                if active.contains(first) || others.any(|id| active.contains(id)) {
                    return Ok((false, 0));
                }
            }
            // A previously protected search keeps its turn across a cap change.
            if ids[1..next].iter().any(|id| {
                turns
                    .get(id)
                    .is_some_and(|turn| !turn.captures.contains(&ids[next]))
            }) {
                return Ok((false, 0));
            }
            if serial {
                serial_passed = next;
            }
            // A later search takes its own turn only when it actually yields
            // to a capture. A scan of blocked searches must not freeze all of
            // them ahead of future arrivals.
            if first_turn {
                turns
                    .entry(ids[0].clone())
                    .or_insert_with(|| Arc::clone(self));
            }
            ids[..=next].rotate_right(1);
        }
        Ok((first_turn, serial_passed))
    }
}

impl Job {
    fn terminal_reason(&self, now: u64) -> Option<(&'static str, &'static str)> {
        if self.cancel_requested {
            Some(("cancelled", "CANCELLED"))
        } else if let Some(reason) = self.expired_at(now) {
            Some(("failed", reason))
        } else if self.attempt >= MAX_ATTEMPTS {
            Some(("failed", "RETRY_EXHAUSTED"))
        } else {
            None
        }
    }

    fn expired_at(&self, now: u64) -> Option<&'static str> {
        if self.started_at_ms.is_none() && now >= self.queue_deadline_ms {
            Some("QUEUE_TIMEOUT")
        } else if self
            .execution_deadline_ms
            .is_some_and(|deadline| now >= deadline)
        {
            Some("JOB_TIMEOUT")
        } else {
            None
        }
    }

    fn queue_kind(&self) -> QueueKind {
        match self.retrieval_plan {
            Some(crate::retrieval::Request::Search { .. }) => QueueKind::Search,
            Some(crate::retrieval::Request::Sync) => QueueKind::Sync,
            Some(crate::retrieval::Request::Rebuild) => QueueKind::Rebuild,
            None if self.binding.is_some() => QueueKind::Capture,
            None => QueueKind::Other,
        }
    }

    fn is_search(&self) -> bool {
        matches!(self.queue_kind(), QueueKind::Search)
    }

    fn can_requeue(&self) -> bool {
        self.model_plan.is_none()
            && self.retrieval_plan.is_none()
            && self
                .consult_plan
                .as_ref()
                .is_none_or(consult::Plan::is_editor)
    }

    fn queue_reservation(&self, content_bytes: usize) -> usize {
        // A resumable job can requeue with a larger durable checkpoint.
        if self.can_requeue() {
            MAX_RECORD_CONTENT_BYTES
        } else if self.state == "queued" {
            content_bytes
        } else {
            0
        }
    }

    fn terminal(&self) -> bool {
        matches!(self.state.as_str(), "succeeded" | "failed" | "cancelled")
    }
}
fn job_key(id: &str) -> RecordKey {
    RecordKey {
        kind: RecordKind::Job,
        id: format!("daemon-job/{}", hash(id.as_bytes())),
    }
}
fn active_key() -> RecordKey {
    RecordKey {
        kind: RecordKind::State,
        id: "daemon/active-jobs".into(),
    }
}
fn principal() -> String {
    format!("uid:{}", rustix::process::geteuid().as_raw())
}
pub(super) fn context() -> Result<ReadContext> {
    Ok(ReadContext::from_verified_binding(
        &principal(),
        "local-management",
        "local-management",
    )?)
}
pub(super) fn owner_scope() -> Scope {
    Scope {
        user: principal(),
        project: None,
        branch_or_version: None,
        session: None,
    }
}

impl Service {
    fn require_local_job(&self, id: &str) -> Result<()> {
        #[cfg(test)]
        tests::JOB_ORIGINS.set(tests::JOB_ORIGINS.get() + 1);
        if !self.storage.locally_created(&job_key(id))? {
            return Err(Error("IMPORTED_RUNTIME_AUTHORITY"));
        }
        Ok(())
    }

    fn local_job(&self, id: &str) -> Result<(u64, Job)> {
        self.require_local_job(id)?;
        self.job(id)
    }

    fn job(&self, id: &str) -> Result<(u64, Job)> {
        let revision = self.job_revision(id)?;
        Ok((revision.commit_seq, Self::decode_job(id, &revision)?))
    }

    fn job_revision(&self, id: &str) -> Result<crate::storage::Revision> {
        if !ipc::identifier(id) {
            return Err(Error("INVALID_REQUEST"));
        }
        self.storage
            .current_for_poll(&job_key(id))?
            .ok_or(Error("JOB_NOT_FOUND"))
    }

    fn decode_job(id: &str, revision: &crate::storage::Revision) -> Result<Job> {
        let job: Job = serde_json::from_str(&revision.content)?;
        if job.schema_version != 1
            || job.id != id
            || job.attempt > MAX_ATTEMPTS
            || (!job.grill_natives.is_empty() && job.grill_plan.is_none())
            || (job.extraction_native.is_some() && job.extraction_plan.is_none())
            || !matches!(
                (
                    &job.binding,
                    &job.path,
                    &job.model_plan,
                    &job.retrieval_plan,
                    &job.consult_plan,
                    &job.extraction_plan,
                    &job.grill_plan,
                ),
                (Some(_), Some(_), None, None, None, None, None)
                    | (None, None, Some(_), None, None, None, None)
                    | (None, None, None, Some(_), None, None, None)
                    | (None, None, None, None, Some(_), None, None)
                    | (None, None, None, None, None, Some(_), None)
                    | (None, None, None, None, None, None, Some(_))
            )
            || (matches!(
                job.retrieval_plan,
                Some(crate::retrieval::Request::Sync | crate::retrieval::Request::Rebuild)
            ) != job.retrieval_target_seq.is_some())
            || job
                .retrieval_target_seq
                .is_some_and(|seq| seq > revision.commit_seq)
            || job
                .retrieval_vector_config_generation
                .is_some_and(|generation| {
                    generation == 0
                        || generation > job.config_generation
                        || !matches!(
                            job.retrieval_plan,
                            Some(crate::retrieval::Request::Search { .. })
                        )
                })
            || !["queued", "running", "succeeded", "failed", "cancelled"]
                .contains(&job.state.as_str())
        {
            return Err(Error("JOB_CORRUPT"));
        }
        Ok(job)
    }

    fn active(&self) -> Result<(Option<u64>, Vec<String>)> {
        Self::decode_active(self.storage.current_for_poll(&active_key())?)
    }

    fn decode_active(row: Option<crate::storage::Revision>) -> Result<(Option<u64>, Vec<String>)> {
        let Some(revision) = row else {
            return Ok((None, Vec::new()));
        };
        let ids: Vec<String> = serde_json::from_str(&revision.content)?;
        if ids.len() > MAX_ACTIVE
            || ids.iter().any(|s| !ipc::identifier(s))
            || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
        {
            return Err(Error("JOB_CORRUPT"));
        }
        Ok((Some(revision.commit_seq), ids))
    }
    async fn save_job(&self, job: &Job, previous: Option<u64>, changes: Vec<Change>) -> Result<()> {
        self.save_encoded_job(job, previous, changes, serde_json::to_string(job)?)
            .await
    }

    async fn save_encoded_job(
        &self,
        job: &Job,
        previous: Option<u64>,
        mut changes: Vec<Change>,
        content: String,
    ) -> Result<()> {
        changes.push(Change {
            key: job_key(&job.id),
            expected_revision: previous,
            content,
        });
        let request = CommitRequest {
            request_id: format!("job/{}/{}", hash(job.id.as_bytes()), previous.unwrap_or(0)),
            config_generation: job.config_generation,
            policy_revision: None,
            changes,
        };
        let reserved =
            previous.is_some() && (job.terminal() || job.cancel_requested || job.state == "queued");
        self.storage.commit_job(request, reserved).await?;
        Ok(())
    }
    fn authorize_job(&self, job: &Job) -> Result<()> {
        if let Some(plan) = &job.grill_plan {
            plan.sources(&self.storage, &context()?)?;
            let snapshot = self.retrieval_snapshot(job.config_generation)?;
            for role in [
                crate::grill::Role::Interviewer,
                crate::grill::Role::Expert,
                crate::grill::Role::Reviewer,
            ] {
                let profile = role.profile(&snapshot.resolved().config().grill)?;
                self.authorize_executor(
                    profile,
                    job.grill_natives.get(profile).ok_or(Error("JOB_CORRUPT"))?,
                )?;
            }
            return Ok(());
        }
        if let Some(plan) = &job.extraction_plan {
            plan.sources(&self.storage, &context()?)?;
            if let Some(native) = &job.extraction_native {
                let snapshot = self.retrieval_snapshot(job.config_generation)?;
                let profile = snapshot
                    .resolved()
                    .config()
                    .retrieval
                    .extraction
                    .as_deref()
                    .and_then(|s| s.strip_prefix("executor:"))
                    .ok_or(Error("JOB_CORRUPT"))?;
                self.authorize_executor(profile, native)?;
            }
            return Ok(());
        }
        if let Some(plan) = &job.consult_plan {
            self.consult_invocation(plan)?;
            self.authorize_editor(plan)?;
            if plan.config_generation != job.config_generation {
                return Err(Error("JOB_CORRUPT"));
            }
            return Ok(());
        }
        let scope = job
            .binding
            .as_ref()
            .map(|b| b.scope.clone())
            .or_else(|| match &job.retrieval_plan {
                Some(crate::retrieval::Request::Search { scope, .. }) => Some(scope.clone()),
                _ => None,
            })
            .unwrap_or_else(owner_scope);
        Domain::new(&self.storage).permission(&context()?, Some(&scope))?;
        Ok(())
    }
    pub(super) fn allowed_path(&self, path: &Path) -> Result<PathBuf> {
        #[cfg(test)]
        tests::PATH_LOOKUPS.set(tests::PATH_LOOKUPS.get() + 1);
        if !path.is_absolute() {
            return Err(Error("PATH_DENIED"));
        }
        let canonical = match path.canonicalize() {
            Ok(p) => p,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => path
                .parent()
                .ok_or(Error("PATH_DENIED"))?
                .canonicalize()?
                .join(path.file_name().ok_or(Error("PATH_DENIED"))?),
            Err(_) => return Err(Error("PATH_DENIED")),
        };
        let snapshot = self.config.pin();
        if !snapshot
            .resolved()
            .config()
            .access
            .read_roots
            .iter()
            .filter_map(|p| p.canonicalize().ok())
            .any(|root| canonical.starts_with(root))
        {
            return Err(Error("PATH_DENIED"));
        }
        Ok(canonical)
    }
    async fn check_capture_space(&self) -> Result<()> {
        let storage = self.storage.clone();
        tokio::task::spawn_blocking(move || storage.check_authority_space())
            .await
            .map_err(|_| Error("JOB_ERROR"))?
            .map_err(Into::into)
    }

    async fn check_index_space(&self, config: &crate::config::Snapshot<()>) -> Result<()> {
        let storage = self.storage.clone();
        let data_dir = config.resolved().config().paths.data_dir.clone();
        tokio::task::spawn_blocking(move || storage.check_index_space(&data_dir))
            .await
            .map_err(|_| Error("JOB_ERROR"))?
            .map_err(Into::into)
    }

    pub(super) async fn submit(
        self: &Arc<Self>,
        id: String,
        binding: CaptureInput,
        path: PathBuf,
    ) -> Result<Value> {
        self.submit_job(id, JobInput::Capture(binding, path)).await
    }
    pub(super) async fn submit_model(
        self: &Arc<Self>,
        id: String,
        plan: crate::provider::Plan,
    ) -> Result<Value> {
        self.submit_job(id, JobInput::Model(plan)).await
    }
    async fn submit_job(self: &Arc<Self>, id: String, input: JobInput) -> Result<Value> {
        let (binding, path, model_plan, retrieval_plan, consult_plan, extraction_plan, grill_plan) =
            match input {
                JobInput::Capture(binding, path) => {
                    (Some(binding), Some(path), None, None, None, None, None)
                }
                JobInput::Model(plan) => (None, None, Some(plan), None, None, None, None),
                JobInput::Retrieval(plan) => (None, None, None, Some(plan), None, None, None),
                JobInput::Consult(plan) => (None, None, None, None, Some(plan), None, None),
                JobInput::Extraction(plan) => (None, None, None, None, None, Some(plan), None),
                JobInput::Grill(plan) => (None, None, None, None, None, None, Some(plan)),
            };
        let service = self.clone();
        self.operation(async move {
            let mut admission = service.admission.lock().await;
            if !ipc::identifier(&id) {
                return Err(Error("INVALID_REQUEST"));
            }
            // Check the import boundary before resolving any capture path. Both can block.
            let resolve = move |service: &Service| {
                service.require_local_job(&id)?;
                let path = path.map(|p| service.allowed_path(&p)).transpose()?;
                Ok::<_, Error>((id, path))
            };
            let (id, path) = if binding.is_some() {
                let resolver = service.clone();
                tokio::task::spawn_blocking(move || resolve(&resolver))
                    .await
                    .map_err(|_| Error("JOB_ERROR"))??
            } else {
                resolve(&service)?
            };
            if let Some(binding) = &binding {
                binding.binding()?;
            }
            let scope = binding
                .as_ref()
                .map(|b| b.scope.clone())
                .or_else(|| match &retrieval_plan {
                    Some(crate::retrieval::Request::Search { scope, .. }) => Some(scope.clone()),
                    _ => None,
                })
                .unwrap_or_else(owner_scope);
            if let Some(plan) = &grill_plan {
                plan.sources(&service.storage, &context()?)?;
                service.initial_grill(plan)?;
            } else if let Some(plan) = &extraction_plan {
                plan.sources(&service.storage, &context()?)?;
            } else if let Some(plan) = &consult_plan {
                service
                    .consult_invocation(plan)?
                    .ensure_local(&service.storage)?;
            } else {
                Domain::new(&service.storage).permission(&context()?, Some(&scope))?;
            }
            let fingerprint = if let Some(plan) = &grill_plan {
                hash(&serde_json::to_vec(&("grill", plan))?)
            } else if let Some(plan) = &extraction_plan {
                hash(&serde_json::to_vec(&("extraction", plan))?)
            } else if let Some(plan) = &consult_plan {
                hash(&serde_json::to_vec(&("consult", plan))?)
            } else if let Some(plan) = &retrieval_plan {
                hash(&serde_json::to_vec(&("retrieval", plan))?)
            } else if let Some(plan) = &model_plan {
                hash(&serde_json::to_vec(&("model", plan))?)
            } else {
                hash(&serde_json::to_vec(&(&binding, &path))?)
            };
            if let Some(revision) = service.storage.current(&job_key(&id))? {
                let job = Self::decode_job(&id, &revision)?;
                if job.request_sha256 != fingerprint {
                    return Err(Error("IDEMPOTENCY_CONFLICT"));
                }
                service.authorize_job(&job)?;
                return Ok(serde_json::to_value(job)?);
            }
            // Even a small reconciliation can generate many sub-threshold commits.
            if binding.is_some() {
                service.check_capture_space().await?;
            }
            let live = service.config.pin();
            let snapshot = match &consult_plan {
                Some(plan) => service.retrieval_snapshot(plan.config_generation)?,
                None => live.clone(),
            };
            let runtime = &live.resolved().config().runtime;
            let mut poll = service.storage.poll_heads();
            let (previous, mut ids) = Self::decode_active(poll(&active_key())?)?;
            // Claims change individual jobs without changing the active list.
            // Read every head and reuse only facts from the same validated revision.
            let mut summaries = BTreeMap::new();
            let mixed = binding.is_some() || !admission.kinds.captures.is_empty();
            let mut kinds = MixedQueue::default();
            let mut queued = 0;
            let mut reserved_bytes = 0;
            let mut rebuild_admitted = false;
            let mut sync_admitted = false;
            for id in &ids {
                let (key, summary) = match admission.take_cached_summary(id, &service.storage) {
                    Some(entry) => entry,
                    None => {
                        let revision = poll(&job_key(id))?.ok_or(Error("JOB_NOT_FOUND"))?;
                        admission.take_summary(id, revision)?
                    }
                };
                sync_admitted |= matches!(summary.kind, QueueKind::Sync);
                rebuild_admitted |= matches!(summary.kind, QueueKind::Rebuild);
                queued += usize::from(summary.queued);
                reserved_bytes += summary.reserved_bytes;
                if mixed {
                    kinds.observe(id, summary.kind);
                }
                summaries.insert(key, summary);
            }
            drop(poll);
            admission.summaries = summaries;
            if service.stopping.load(std::sync::atomic::Ordering::Acquire)
                || service.storage_reopen_required()
                || runtime.paused
                || ids.len() >= MAX_ACTIVE
                || queued >= runtime.max_queued_jobs
                || !service.memory_available().await
            {
                return Err(Error("RESOURCE_BUSY"));
            }
            let now = ipc::now_ms()?;
            let queue_ms = u64::try_from(snapshot.resolved().timeouts().queue.as_millis())
                .map_err(|_| Error("CONFIG_INVALID"))?;
            let retrieval_target_seq = if matches!(
                retrieval_plan,
                Some(crate::retrieval::Request::Sync | crate::retrieval::Request::Rebuild)
            ) {
                service.check_index_space(&snapshot).await?;
                // Stop can arrive without taking admission while the probe is pending.
                if service.stopping.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(Error("RESOURCE_BUSY"));
                }
                Some(service.storage.sequence()?)
            } else {
                None
            };
            let vector_snapshot = if matches!(
                retrieval_plan,
                Some(crate::retrieval::Request::Search { .. })
            ) {
                service.query_vector_snapshot(&snapshot)?
            } else {
                snapshot.clone()
            };
            let retrieval_vector_config_generation = matches!(
                retrieval_plan,
                Some(crate::retrieval::Request::Search { .. })
            )
            .then_some(vector_snapshot.generation());
            let pending = if let Some(target) = retrieval_target_seq {
                if matches!(retrieval_plan, Some(crate::retrieval::Request::Rebuild))
                    || rebuild_admitted
                {
                    // A queued replacement can begin from zero before this job gets the builder.
                    target
                } else {
                    crate::retrieval::Index::remaining_sync(
                        &service.storage,
                        snapshot.resolved(),
                        target,
                        sync_admitted,
                    )?
                }
            } else {
                0
            };
            let extraction_native = if extraction_plan.is_some() {
                snapshot
                    .resolved()
                    .config()
                    .retrieval
                    .extraction
                    .as_deref()
                    .and_then(|s| s.strip_prefix("executor:"))
                    .map(|profile| {
                        let executor = snapshot
                            .resolved()
                            .config()
                            .executors
                            .get(profile)
                            .ok_or(Error("CONFIG_CORRUPT"))?;
                        let native = consult::NativeExecutor::from_profile(executor, None)?;
                        service.authorize_executor(profile, &native)?;
                        Ok::<_, Error>(native)
                    })
                    .transpose()?
            } else {
                None
            };
            let mut grill_natives = std::collections::BTreeMap::new();
            if grill_plan.is_some() {
                for role in [
                    crate::grill::Role::Interviewer,
                    crate::grill::Role::Expert,
                    crate::grill::Role::Reviewer,
                ] {
                    let profile = role.profile(&snapshot.resolved().config().grill)?;
                    let executor = snapshot
                        .resolved()
                        .config()
                        .executors
                        .get(profile)
                        .ok_or(Error("CONFIG_CORRUPT"))?;
                    let native = consult::NativeExecutor::from_profile(executor, None)?;
                    service.authorize_executor(profile, &native)?;
                    grill_natives.insert(profile.to_owned(), native);
                }
            }
            let budget = match (&model_plan, &retrieval_plan) {
                (Some(plan), _) => plan.validate(snapshot.resolved()).map_err(|e| Error(e.0))?,
                (_, Some(plan)) => {
                    plan.workflow_budget(snapshot.resolved(), vector_snapshot.resolved(), pending)?
                }
                _ if grill_plan.is_some() => snapshot.resolved().timeouts().workflow,
                _ if extraction_native.is_some() => snapshot.resolved().timeouts().workflow,
                _ if extraction_plan.is_some() => {
                    let call = service
                        .extraction_call(extraction_plan.as_ref().unwrap(), snapshot.resolved())?;
                    crate::provider::Plan { calls: vec![call] }
                        .validate(snapshot.resolved())
                        .map_err(|e| Error(e.0))?
                }
                _ if consult_plan.is_some() => snapshot.resolved().timeouts().workflow,
                _ => snapshot.resolved().timeouts().tools,
            };
            let execution_budget_ms =
                u64::try_from(budget.as_millis()).map_err(|_| Error("CONFIG_INVALID"))?;
            let accepted_at_ms = match consult_plan.as_ref().and_then(|p| p.incident.as_deref()) {
                Some(id) => service.incident_record(id)?.1.first_report_at_ms,
                None => now,
            };
            let job = Job {
                schema_version: 1,
                id: id.clone(),
                request_sha256: fingerprint,
                binding,
                path,
                model_plan,
                extraction_review_mode: extraction_plan
                    .as_ref()
                    .map(|_| snapshot.resolved().config().review.mode),
                extraction_plan,
                extraction_native,
                grill_plan,
                grill_natives,
                consult_plan,
                retrieval_plan,
                retrieval_target_seq,
                retrieval_vector_config_generation,
                config_generation: snapshot.generation(),
                config_digest: snapshot.resolved().digest().into(),
                accepted_at_ms,
                queue_deadline_ms: accepted_at_ms
                    .checked_add(queue_ms)
                    .ok_or(Error("CONFIG_INVALID"))?,
                execution_budget_ms,
                started_at_ms: None,
                execution_deadline_ms: None,
                attempt: 0,
                retry_at_ms: now,
                lease_owner: None,
                lease_until_ms: None,
                state: "queued".into(),
                cancel_requested: false,
                error: None,
                result: None,
            };
            let byte_limit = (runtime.memory_budget_mib as usize * (1024 * 1024 / 64))
                .max(MAX_RECORD_CONTENT_BYTES);
            let content = serde_json::to_string(&job)?;
            if reserved_bytes + job.queue_reservation(content.len()) > byte_limit {
                return Err(Error("RESOURCE_BUSY"));
            }
            // Completion wakes a full pool. A mixed queue may need to freeze a search turn now.
            let cap = runtime.max_concurrent_jobs.min(MAX_RUNNING);
            let wake_scheduler = ids.len() - queued < cap
                || (cap > 1 && (job.binding.is_none() || !kinds.searches.is_empty()));
            ids.push(id);
            service
                .save_encoded_job(
                    &job,
                    None,
                    vec![Change {
                        key: active_key(),
                        expected_revision: previous,
                        content: serde_json::to_string(&ids)?,
                    }],
                    content,
                )
                .await?;
            if mixed {
                admission.capture_since_scan |= job.binding.is_some();
                kinds.observe(&job.id, job.queue_kind());
                admission.kinds = if kinds.captures.is_empty() {
                    Arc::default()
                } else {
                    Arc::new(kinds)
                };
            }
            if wake_scheduler {
                service.scheduler_wake.notify_one();
            }
            Ok(serde_json::to_value(job)?)
        })
        .await
    }
    pub(super) async fn show_job(&self, id: &str, check_selected: bool) -> Result<Value> {
        let authorize = |job: &Job| {
            self.authorize_job(job)?;
            if check_selected && !job.is_search() {
                return Err(Error("INVALID_ARGUMENT"));
            }
            Ok(())
        };
        // Capture and pending retrieval jobs carry their complete visible state in one
        // committed revision. Check the live grant before returning that revision.
        match self.job(id) {
            Ok((_, job))
                if job.binding.is_some()
                    || (job.retrieval_plan.is_some()
                        && job.result.is_none()
                        && job.state != "succeeded") =>
            {
                authorize(&job)?;
                return Ok(serde_json::to_value(job)?);
            }
            Ok(_) | Err(Error("JOB_NOT_FOUND")) => {}
            Err(error) => return Err(error),
        }
        // Other responses can join trace, model or archived receipt data. Re-read
        // under admission so their existing multi-record checks remain serialized.
        let _guard = self.admission.lock().await;
        let (revision, job) = self.job(id)?;
        authorize(&job)?;
        let mut value = serde_json::to_value(&job)?;
        if job.grill_plan.is_some() {
            self.report_partial_grill(&job, revision, &mut value["result"])?;
        }
        if check_selected && job.state != "succeeded" {
            value["result"] = Value::Null;
            return Ok(value);
        }
        if job.consult_plan.is_some()
            && let Some(trace) = &job.result
        {
            if job.state == "succeeded" {
                self.authorize_consult_result(trace)?;
            }
            value["run_trace"] =
                json!({"usage":trace["usage"],"deadline":trace["deadline"],"runs":trace["runs"]});
            if let Some(diagnostics) = trace.get("diagnostics") {
                value["run_trace"]["diagnostics"] = diagnostics.clone();
            }
            if job.state != "succeeded" {
                value["result"] = Value::Null;
            }
        }
        if job.model_plan.is_some()
            && let Some(result) = &job.result
        {
            value["result"] = models::load_result(&self.storage, result, revision)?;
        }
        let receipt = job.result.as_ref().and_then(|r| r["receipt_id"].as_str());
        if check_selected && receipt.is_none() {
            return Err(Error("JOB_CORRUPT"));
        }
        if (job.is_search() || job.consult_plan.is_some() && job.state == "succeeded")
            && let Some(receipt) = receipt
        {
            let read = Domain::new(&self.storage)
                .read_recall_receipt(&self.job_read_context(&job)?, receipt, check_selected)
                .await?;
            let mode = if check_selected {
                "checked_selection"
            } else {
                "receipt_replay"
            };
            value["result"] = json!({
                "receipt_id": receipt, "output": null,
                "output_sha256": read.data.record.output_sha256, "retrieval_mode": mode
            });
            value["result"]["output"] = Value::String(read.data.output);
            if check_selected {
                value["result"]["search_read_seq"] = json!(read.read_seq);
                value["result"]["checked_at_seq"] = json!(read.validated_at_seq);
            }
        }
        Ok(value)
    }
    pub(super) fn queue_observation(&self, at: Option<u64>) -> Result<Value> {
        #[derive(Deserialize)]
        struct State<'a> {
            id: String,
            state: &'a str,
        }

        let (at, get) = self.storage.poll_heads_at(at)?;
        let (_, ids) = Self::decode_active(get(&active_key())?)?;
        let mut queued = 0;
        let mut queued_bytes = 0;
        let mut running = 0;
        for id in ids {
            let row = get(&job_key(&id))?.ok_or(Error("JOB_CORRUPT"))?;
            let job: State = serde_json::from_str(&row.content)?;
            if job.id != id {
                return Err(Error("JOB_CORRUPT"));
            }
            match job.state {
                "queued" => {
                    queued += 1;
                    queued_bytes += row.content.len();
                }
                "running" => running += 1,
                _ => return Err(Error("JOB_CORRUPT")),
            }
        }
        Ok(json!({"storage_seq":at, "queued":queued,
                  "running":running, "queued_json_bytes":queued_bytes}))
    }

    pub(super) async fn list_jobs(&self, after: Option<&str>) -> Result<Value> {
        let _guard = self.admission.lock().await;
        let keys = self.storage.head_keys(
            &RecordKey {
                kind: RecordKind::Job,
                id: format!("daemon-job/{}", "0".repeat(64)),
            },
            &RecordKey {
                kind: RecordKind::Job,
                id: format!("daemon-job/{}", "g".repeat(64)),
            },
            after,
            32,
        )?;
        let mut jobs = Vec::new();
        for key in keys.iter().take(32) {
            let row = self.storage.current(key)?.ok_or(Error("JOB_CORRUPT"))?;
            let job: Job = serde_json::from_str(&row.content)?;
            self.authorize_job(&job)?;
            jobs.push(job);
        }
        Ok(json!({"items":jobs,"next":if keys.len()>32 {Some(&keys[31].id)}else{None}}))
    }
    pub(super) async fn cancel_job(self: &Arc<Self>, id: String) -> Result<Value> {
        let service = self.clone();
        self.operation(async move {
            let mut admission = service.admission.lock().await;
            let (revision, mut job) = service.job(&id)?;
            service.authorize_job(&job)?;
            if !job.terminal() && !job.cancel_requested {
                job.cancel_requested = true;
                if job.state == "queued" {
                    service
                        .finish_job(job, revision, "cancelled", Some("CANCELLED"))
                        .await?;
                    admission.turns.remove(&id);
                    // A scan copied before cancellation must not restore this turn.
                    if admission.kinds.searches.contains(&id) {
                        Arc::make_mut(&mut admission.kinds).searches.remove(&id);
                    }
                    job = service.job(&id)?.1;
                } else {
                    service.save_job(&job, Some(revision), vec![]).await?;
                }
                service.wake_jobs();
            }
            Ok(serde_json::to_value(job)?)
        })
        .await
    }
    async fn finish_job(
        &self,
        job: Job,
        revision: u64,
        state: &str,
        error: Option<&str>,
    ) -> Result<()> {
        self.finish_and_notify_observers(job, revision, state, error)
            .await?;
        self.scheduler_wake.notify_one();
        Ok(())
    }
    async fn finish_and_notify_observers(
        &self,
        mut job: Job,
        revision: u64,
        state: &str,
        error: Option<&str>,
    ) -> Result<()> {
        job.state = state.into();
        job.error = error.map(str::to_owned);
        if job.consult_plan.is_some()
            && let Some(runs) = job.result.as_mut().and_then(|r| r["runs"].as_array_mut())
        {
            for run in runs {
                if run["state"] == "running" {
                    run["state"] = json!("failed");
                    run["error"] = json!(error.unwrap_or("RUNNER_INTERRUPTED"));
                }
            }
        }
        job.lease_owner = None;
        job.lease_until_ms = None;
        let (previous, mut ids) = self.active()?;
        ids.retain(|id| id != &job.id);
        self.save_job(
            &job,
            Some(revision),
            vec![Change {
                key: active_key(),
                expected_revision: previous,
                content: serde_json::to_string(&ids)?,
            }],
        )
        .await?;
        self.job_changed.notify_waiters();
        Ok(())
    }
    pub(super) async fn recover(&self) -> Result<()> {
        let mut admission = self.admission.lock().await;
        let mut kinds = MixedQueue::default();
        for id in self.active()?.1 {
            self.require_local_job(&id)?;
            let (revision, mut job) = self.job(&id)?;
            if job.terminal() {
                return Err(Error("JOB_CORRUPT"));
            }
            let checkpoint = configuration::load(
                &self.storage,
                &format!("daemon/config-generation/{:020}", job.config_generation),
            )?
            .ok_or(Error("CONFIG_CORRUPT"))?;
            let config = crate::config::ConfigManager::restore(checkpoint, |_| Ok(()))?;
            if config.pin().resolved().digest() != job.config_digest {
                return Err(Error("CONFIG_CORRUPT"));
            }
            if job.grill_plan.is_some() && (job.state == "running" || job.result.is_some()) {
                // The runner's final checkpoint can outlive the process that finishes the job.
                let saved = self.grill_checkpoint(&job, revision);
                let failure = match &saved {
                    Err(error) if grill::access_failure(error) || error.0 == "JOB_CORRUPT" => {
                        Some(error.0)
                    }
                    Err(error) => return Err(Error(error.0)),
                    Ok(state) if state.inflight.is_some() => Some("RUNNER_INTERRUPTED"),
                    Ok(state) => match state.stop_reason.as_deref() {
                        None
                        | Some(
                            "resolved" | "no_new_evidence" | "round_limit" | "runner_budget"
                            | "token_budget" | "resource_budget",
                        ) => None,
                        code => code,
                    },
                };
                if let Some(code) = failure {
                    if job.cancel_requested {
                        self.finish_job(job, revision, "cancelled", Some("CANCELLED"))
                            .await?;
                    } else {
                        self.finish_job(job, revision, "failed", Some(code)).await?;
                    }
                    continue;
                }
            }
            if job.state == "running" {
                if !job.can_requeue()
                    || job.consult_plan.is_some() && !self.editor_checkpoint(&job)
                    || (job.extraction_plan.is_some()
                        && job
                            .result
                            .as_ref()
                            .and_then(|v| v.get("checkpoint"))
                            .is_none())
                {
                    let code = if job.consult_plan.is_some() || job.extraction_native.is_some() {
                        "RUNNER_INTERRUPTED"
                    } else {
                        "PROVIDER_INTERRUPTED"
                    };
                    self.finish_job(job, revision, "failed", Some(code)).await?;
                    continue;
                }
                job.state = "queued".into();
                job.lease_owner = None;
                job.lease_until_ms = None;
                self.save_job(&job, Some(revision), vec![]).await?;
            }
            kinds.observe(&job.id, job.queue_kind());
        }
        // Same-process storage reopen carries turns across a budget change.
        admission.turns.retain(|id, _| kinds.searches.contains(id));
        admission.capture_since_scan = false;
        admission.kinds = if kinds.captures.is_empty() {
            Arc::default()
        } else {
            Arc::new(kinds)
        };
        Ok(())
    }
    #[cfg(test)]
    async fn claim(&self, id: &str, running: usize) -> Result<bool> {
        let mut admission = self.admission.lock().await;
        self.claim_locked(
            self.local_job(id)?,
            running,
            &mut admission,
            &self.config.pin(),
            &mut ScanWait::Clear,
            ipc::now_ms()?,
        )
        .await
    }

    async fn claim_next(
        &self,
        ids: &mut [String],
        index: usize,
        owned: &BTreeSet<String>,
        earlier_waiter: &mut ScanWait,
    ) -> Result<Option<(String, bool)>> {
        if owned.contains(&ids[index]) {
            return Ok(None);
        }
        let mut admission = self.admission.lock().await;
        let snapshot = self.config.pin();
        let cap = snapshot
            .resolved()
            .config()
            .runtime
            .max_concurrent_jobs
            .min(MAX_RUNNING);
        let JobAdmission {
            kinds,
            turns,
            capture_since_scan,
            ..
        } = &mut *admission;
        let mut row = self.local_job(&ids[index])?;
        let now = ipc::now_ms()?;
        let ready = row.1.state == "queued"
            && row.1.terminal_reason(now).is_none()
            && now >= row.1.retry_at_ms;
        if ready {
            match earlier_waiter {
                ScanWait::Waiting(id) | ScanWait::Maintenance(id)
                    if id == &row.1.id || self.job(id)?.1.state != "queued" =>
                {
                    *earlier_waiter = ScanWait::Clear;
                }
                ScanWait::Waiting(_) => *earlier_waiter = ScanWait::Rescan,
                ScanWait::Maintenance(_) if !row.1.is_search() => return Ok(None),
                _ => {}
            }
        }
        let (first_turn, serial_passed) = if ready
            && row.1.is_search()
            && matches!(earlier_waiter, ScanWait::Clear | ScanWait::Maintenance(_))
        {
            kinds.choose(ids, index, owned, cap, turns, || Ok(self.active()?.1))?
        } else {
            (false, 0)
        };
        if first_turn
            && *capture_since_scan
            && ids.iter().filter(|id| kinds.captures.contains(*id)).count() < kinds.captures.len()
        {
            // Revisit this frozen set once with the full queue, including any older
            // maintenance jobs submitted before the capture missing from this scan.
            if kinds.searches.contains(&ids[index]) {
                turns
                    .entry(ids[index].clone())
                    .or_insert_with(|| Arc::clone(kinds));
            }
            *earlier_waiter = ScanWait::Rescan;
            self.scheduler_wake.notify_one();
        }
        if ids[index] != row.1.id {
            row = self.local_job(&ids[index])?;
        }
        let maintenance = row.1.retrieval_target_seq.is_some();
        let started = self
            .claim_locked(
                row,
                owned.len(),
                &mut admission,
                &snapshot,
                earlier_waiter,
                now,
            )
            .await?;
        if started && serial_passed > 1 {
            // Only a successful promotion used the slot. After rotation the
            // original head already has a turn and sits just behind the capture.
            let JobAdmission { kinds, turns, .. } = &mut *admission;
            for id in &ids[index + 2..=index + serial_passed] {
                if kinds.searches.contains(id) && !turns.contains_key(id) {
                    turns.insert(id.clone(), Arc::clone(kinds));
                }
            }
        }
        // Keep an unclaimed id in the scan so a later promotion still sees it.
        Ok(started.then(|| (std::mem::take(&mut ids[index]), maintenance)))
    }

    async fn claim_locked(
        &self,
        (revision, mut job): (u64, Job),
        running: usize,
        admission: &mut JobAdmission,
        snapshot: &crate::config::Snapshot<()>,
        earlier_waiter: &mut ScanWait,
        inspected_at_ms: u64,
    ) -> Result<bool> {
        let id = job.id.clone();
        if job.state != "queued" {
            admission.turns.remove(&id);
            return Ok(false);
        }
        if let Some((state, reason)) = job.terminal_reason(inspected_at_ms) {
            self.finish_job(job, revision, state, Some(reason)).await?;
            admission.turns.remove(&id);
            return Ok(false);
        }
        if matches!(earlier_waiter, ScanWait::Waiting(_) | ScanWait::Rescan)
            || inspected_at_ms < job.retry_at_ms
        {
            return Ok(false);
        }
        let runtime = &snapshot.resolved().config().runtime;
        let cap = runtime.max_concurrent_jobs.min(MAX_RUNNING);
        if running >= cap
            || runtime.paused
            || self.storage_reopen_required()
            || self.stopping.load(std::sync::atomic::Ordering::Acquire)
            || !self.memory_available().await
        {
            *earlier_waiter = if running >= cap || job.is_search() || job.binding.is_some() {
                ScanWait::Waiting(id)
            } else {
                ScanWait::Maintenance(id)
            };
            return Ok(false);
        }
        if job.binding.is_some()
            && let Err(error) = self.check_capture_space().await
        {
            // A fixed host job ID must remain resumable without spending an attempt.
            if error.0 == "RESOURCE_BUSY" {
                return Ok(false);
            }
            return Err(error);
        }
        if job.grill_plan.is_some()
            && let Err(error) = self.authorize_job(&job)
        {
            if !grill::access_failure(&error) {
                return Err(error);
            }
            self.finish_job(job, revision, "failed", Some(error.0))
                .await?;
            admission.turns.remove(&id);
            return Ok(false);
        }
        let now = ipc::now_ms()?;
        if let Some(reason) = job.expired_at(now) {
            self.finish_job(job, revision, "failed", Some(reason))
                .await?;
            admission.turns.remove(&id);
            return Ok(false);
        }
        // Stop can arrive without taking admission while a resource probe is pending.
        if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
            return Ok(false);
        }
        job.state = "running".into();
        job.attempt += 1;
        if job.started_at_ms.is_none() {
            job.started_at_ms = Some(now);
            job.execution_deadline_ms = Some(
                now.checked_add(job.execution_budget_ms)
                    .ok_or(Error("CONFIG_INVALID"))?,
            );
        }
        job.lease_owner = Some(self.instance.clone());
        job.lease_until_ms = Some(now.saturating_add(30_000));
        match self.save_job(&job, Some(revision), vec![]).await {
            Ok(()) => {
                admission.turns.remove(&id);
                Ok(true)
            }
            // This claim can exceed the disk reserve while a later, smaller one fits.
            Err(Error("RESOURCE_BUSY")) => Ok(false),
            Err(error) => Err(error),
        }
    }
    async fn finish_pressured_job(&self, id: &str) -> Result<()> {
        let _guard = self.admission.lock().await;
        let (revision, job) = self.job(id)?;
        if job.state == "running" && job.lease_owner.as_deref() == Some(self.instance.as_str()) {
            self.finish_job(job, revision, "failed", Some("RESOURCE_BUSY"))
                .await?;
        }
        Ok(())
    }
    async fn execute_job(self: Arc<Self>, id: String) -> Result<()> {
        self.require_local_job(&id)?;
        let mut guard = self.admission.lock().await;
        let (mut revision, mut job) = self.job(&id)?;
        let deadline = job.execution_deadline_ms.ok_or(Error("JOB_CORRUPT"))?;
        if job.model_plan.is_some()
            || job.retrieval_plan.is_some()
            || job.consult_plan.is_some()
            || job.extraction_plan.is_some()
            || job.grill_plan.is_some()
        {
            drop(guard);
            let started = job.started_at_ms.ok_or(Error("JOB_CORRUPT"))?;
            if started.checked_add(job.execution_budget_ms) != Some(deadline) {
                return Err(Error("JOB_CORRUPT"));
            }
            let workflow = crate::config::deadline::Deadline::resume(
                crate::config::deadline::Layer::Workflow,
                Duration::from_millis(job.execution_budget_ms),
                started,
            )?;
            return if job.grill_plan.is_some() {
                self.execute_grill(id, workflow).await
            } else if job.extraction_plan.is_some() {
                self.execute_extraction(id, workflow).await
            } else if job.consult_plan.is_some() {
                self.execute_consult(id, workflow).await
            } else if job.retrieval_target_seq.is_some() {
                // Index pages make synchronous probes and also await Tokio's blocking pool.
                let runtime = tokio::runtime::Handle::current();
                let (done, wait) = tokio::sync::oneshot::channel();
                let worker = std::thread::Builder::new()
                    .name("akasha-index".into())
                    .spawn(move || {
                        let result = runtime.block_on(self.execute_retrieval(id, workflow));
                        let _ = done.send(());
                        result
                    })
                    .map_err(|_| Error("RESOURCE_BUSY"))?;
                let _ = wait.await;
                worker.join().map_err(|_| Error("JOB_ERROR"))?
            } else if job.retrieval_plan.is_some() {
                self.execute_retrieval(id, workflow).await
            } else {
                self.execute_model(id, workflow).await
            };
        }
        let remaining = Duration::from_millis(deadline.saturating_sub(ipc::now_ms()?));
        let end = tokio::time::Instant::now() + remaining;
        loop {
            if job.state != "running" || job.lease_owner.as_deref() != Some(&self.instance) {
                return Err(Error("LEASE_LOST"));
            }
            if job.cancel_requested {
                return self
                    .finish_job(job, revision, "cancelled", Some("CANCELLED"))
                    .await;
            }
            if tokio::time::Instant::now() >= end {
                return self
                    .finish_job(job, revision, "failed", Some("JOB_TIMEOUT"))
                    .await;
            }
            if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                job.state = "queued".into();
                job.lease_owner = None;
                job.lease_until_ms = None;
                return self.save_job(&job, Some(revision), vec![]).await;
            }
            if let Err(error) = self.authorize_job(&job) {
                return self
                    .finish_job(job, revision, "failed", Some(error.0))
                    .await;
            }
            let service = self.clone();
            let input = job.binding.as_ref().ok_or(Error("JOB_CORRUPT"))?.clone();
            let binding = input.binding()?;
            let path = job.path.clone().ok_or(Error("JOB_CORRUPT"))?;
            let generation = job.config_generation;
            let runtime = tokio::runtime::Handle::current();
            #[cfg(test)]
            let gate = self.batch_gate.lock().await.take();
            let result = tokio::task::spawn_blocking(move || {
                service
                    .allowed_path(&path)
                    .map_err(|e| crate::storage::StorageError::new(e.0))?;
                let storage = &service.storage;
                storage.check_authority_space()?;
                let capture = Capture::new(storage);
                let result = if input.host == Some(crate::config::Host::Codex) {
                    runtime.block_on(crate::adapter::codex::reconcile_transcript(
                        storage,
                        &input.source,
                        input.scope.clone(),
                        &path,
                        1,
                        generation,
                    ))
                } else if input.host == Some(crate::config::Host::Pi) {
                    runtime.block_on(crate::adapter::pi::reconcile_transcript(
                        storage,
                        &input.source,
                        input.scope.clone(),
                        &path,
                        1,
                        generation,
                    ))
                } else if input.host == Some(crate::config::Host::ClaudeCode) {
                    runtime.block_on(capture.reconcile_decoded(
                        &binding,
                        &path,
                        1,
                        generation,
                        |line| {
                            crate::adapter::claude::transcript_frame(
                                storage,
                                &binding,
                                &input.source,
                                line,
                            )
                        },
                        |_| {},
                    ))
                } else {
                    runtime.block_on(capture.reconcile_jsonl(&binding, &path, 1, generation))
                };
                #[cfg(test)]
                if let Some(gate) = gate {
                    gate.reached.send(end).unwrap();
                    gate.resume.blocking_recv().unwrap();
                }
                result.and_then(|report| {
                    let reached = match input.until_event {
                        Some(event_id) => capture
                            .current_event(
                                &binding,
                                &crate::capture::EventRef {
                                    source: input.source,
                                    event_id,
                                },
                            )?
                            .is_some(),
                        None => true,
                    };
                    Ok((report, reached))
                })
            })
            .await
            .map_err(|_| Error("JOB_ERROR"))?;
            match result {
                Ok((report, reached)) => {
                    let pending = report.checkpoint.checkpoint.pending.clone();
                    let more = pending == Some(PendingReason::Backlog) || !reached;
                    let result = Some(serde_json::to_value(report)?);
                    let changed = job.result != result;
                    job.result = result;
                    if tokio::time::Instant::now() >= end {
                        return self
                            .finish_job(job, revision, "failed", Some("JOB_TIMEOUT"))
                            .await;
                    }
                    if !more {
                        // Joining this worker wakes the scheduler even if another slot is busy.
                        return self
                            .finish_and_notify_observers(job, revision, "succeeded", None)
                            .await;
                    }
                    if !reached
                        && !matches!(
                            pending,
                            None | Some(
                                PendingReason::Backlog
                                    | PendingReason::PartialTail
                                    | PendingReason::SourceMissing
                            )
                        )
                    {
                        return self
                            .finish_job(job, revision, "failed", Some("HISTORY_GAP"))
                            .await;
                    }
                    let now = ipc::now_ms()?;
                    if changed
                        || job
                            .lease_until_ms
                            .is_none_or(|lease| lease <= now.saturating_add(10_000))
                    {
                        job.lease_until_ms = Some(now.saturating_add(30_000));
                        self.save_job(&job, Some(revision), vec![]).await?;
                    }
                    drop(guard);
                    if !reached && pending != Some(PendingReason::Backlog) {
                        tokio::time::sleep(Duration::from_millis(25)).await;
                    }
                    guard = self.admission.lock().await;
                    (revision, job) = self.job(&id)?;
                }
                Err(error)
                    if matches!(
                        error.code,
                        "CAPTURE_SOURCE_CHANGED" | "REVISION_CONFLICT" | "RESOURCE_BUSY"
                    ) && job.attempt < MAX_ATTEMPTS =>
                {
                    job.state = "queued".into();
                    job.retry_at_ms = ipc::now_ms()?.saturating_add(100 * (1 << job.attempt));
                    job.lease_owner = None;
                    job.lease_until_ms = None;
                    self.save_job(&job, Some(revision), vec![]).await?;
                    self.wake_jobs();
                    return Ok(());
                }
                Err(error) => {
                    return self
                        .finish_job(job, revision, "failed", Some(error.code))
                        .await;
                }
            }
        }
    }
    fn should_scan_jobs(&self, running: usize, sweep: bool, earlier: &ScanWait) -> bool {
        // No later job can start on this scan. Deadline sweeps must still visit the tail.
        if matches!(earlier, ScanWait::Rescan) {
            return sweep;
        }
        if sweep || running == 0 {
            return true;
        }
        let cap = self
            .config
            .pin()
            .resolved()
            .config()
            .runtime
            .max_concurrent_jobs
            .min(MAX_RUNNING);
        // A full pool can still freeze the first waiting search's turn. Later jobs must wait.
        running < cap || (cap > 1 && !matches!(earlier, ScanWait::Waiting(_)))
    }

    pub(super) async fn jobs(self: Arc<Self>) -> Result<()> {
        let mut running = JoinSet::new();
        let mut owned = BTreeSet::new();
        let mut notification_after = None;
        let mut notification_scan = 0;
        let mut notifications = JoinSet::new();
        let mut retirement = JoinSet::new();
        let pause_retirement = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut checked_retirement_epoch = None;
        let mut retirement_retry = tokio::time::Instant::now();
        let mut tick = tokio::time::interval(Duration::from_secs(1));
        // One sweep checks deadlines against the current time after a stall.
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut sweep = true;
        let outcome = async {
        loop {
            if !self.stopping.load(std::sync::atomic::Ordering::Acquire) && !self.storage_reopen_required() {
                let (memory_available, dispatch) = self.advance_notifications(
                    &mut notification_scan, &mut notification_after, running.is_empty(), notifications.is_empty(),
                ).await?;
                if let Some(dispatch) = dispatch {
                    let service = self.clone();
                    notifications.spawn(async move { service.deliver_notification(dispatch).await });
                }
                if memory_available {
                    self.advance_incidents().await?;
                }
                let mut ids = {
                    let mut admission = self.admission.lock().await;
                    let ids = self.active()?.1;
                    admission.capture_since_scan = false;
                    if !admission.kinds.captures.is_empty() && !ids.iter().any(|id| admission.kinds.captures.contains(id)) {
                        admission.kinds = Arc::default();
                    }
                    admission.turns.retain(|search, _| ids.contains(search));
                    ids
                };
                let idle = ids.is_empty() && running.is_empty() && notifications.is_empty() && memory_available;
                pause_retirement.store(!idle, std::sync::atomic::Ordering::Release);
                if idle && retirement.is_empty() && tokio::time::Instant::now() >= retirement_retry {
                    let epoch = (self.index_epoch.load(std::sync::atomic::Ordering::Acquire), self.config.pin().generation());
                    if checked_retirement_epoch != Some(epoch) {
                        // Register before dispatch so completion cannot undo a later invalidation.
                        checked_retirement_epoch = Some(epoch);
                        let service = self.clone();
                        let pause = pause_retirement.clone();
                        retirement.spawn(async move { service.resume_index_retirement(&pause).await });
                    }
                }
                let mut earlier_waiter = ScanWait::Clear;
                let check_deadlines = std::mem::take(&mut sweep);
                for index in 0..ids.len() {
                    while let Some(result) = running.try_join_next() {
                        let (id, result) = result.map_err(|_| Error("JOB_ERROR"))?;
                        owned.remove(&id);
                        // A previous cursor may have waited on this slot. The
                        // worker's completion wake can precede its JoinSet exit.
                        self.scheduler_wake.notify_one();
                        result?;
                    }
                    if !self.should_scan_jobs(owned.len(), check_deadlines, &earlier_waiter) {
                        break;
                    }
                    if let Some((id, maintenance)) = self.claim_next(&mut ids, index, &owned, &mut earlier_waiter).await? {
                        // Opening a candidate may record a discard before the first build window.
                        if maintenance {
                            checked_retirement_epoch = None;
                        }
                        owned.insert(id.clone());
                        let service = self.clone();
                        running.spawn(async move {
                            let result = match service.clone().execute_job(id.clone()).await {
                                Err(Error("RESOURCE_BUSY")) => service.finish_pressured_job(&id).await,
                                result => result,
                            };
                            (id, result)
                        });
                    }
                }
            } else if running.is_empty() && notifications.is_empty() && retirement.is_empty() {
                self.reopen_ready.store(!self.stopping.load(std::sync::atomic::Ordering::Acquire), std::sync::atomic::Ordering::Release);
                break;
            }
            tokio::select! {
                Some(result)=retirement.join_next(),if !retirement.is_empty()=>{
                    if let Err(error) = result.map_err(|_| Error("JOB_ERROR"))? {
                        checked_retirement_epoch = None;
                        if error.0 == "RESOURCE_BUSY" {
                            retirement_retry = tokio::time::Instant::now() + Duration::from_secs(1);
                        } else {
                            eprintln!("index retirement deferred: {}", error.0);
                            retirement_retry = tokio::time::Instant::now() + Duration::from_secs(60);
                        }
                    }
                },
                Some(result)=notifications.join_next(),if !notifications.is_empty()=>{result.map_err(|_|Error("JOB_ERROR"))??;},
                Some(result)=running.join_next(),if !running.is_empty()=>{let (id,result)=result.map_err(|_|Error("JOB_ERROR"))?;owned.remove(&id);result?;},
                _=self.scheduler_wake.notified()=>{},
                _=tick.tick()=>sweep=true,
            }
        }
        Ok(())
        }.await;
        let mut outcome = self.drain_jobs(running, outcome).await;
        while let Some(result) = retirement.join_next().await {
            outcome = outcome.and(result.map(|_| ()).map_err(|_| Error("JOB_ERROR")));
        }
        while let Some(result) = notifications.join_next().await {
            outcome = outcome.and(result.map_err(|_| Error("JOB_ERROR")).and_then(|r| r));
        }
        outcome
    }

    async fn drain_jobs(
        &self,
        mut running: JoinSet<(String, Result<()>)>,
        mut outcome: Result<()>,
    ) -> Result<()> {
        if outcome.is_err() {
            self.stopping
                .store(true, std::sync::atomic::Ordering::Release);
            self.stop.notify_one();
            self.wake_jobs();
        }
        while let Some(result) = running.join_next().await {
            let result = result
                .map_err(|_| Error("JOB_ERROR"))
                .and_then(|(_, result)| result);
            outcome = outcome.and(result);
        }
        outcome
    }
}
