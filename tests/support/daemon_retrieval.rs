use super::*;
use akasha_otsuge::config::{Paths, ReviewMode, resolve};
use akasha_otsuge::domain::*;
use akasha_otsuge::storage::Storage;

#[path = "retrieval_regressions.rs"]
mod regressions;

#[path = "retrieval_maintenance.rs"]
mod maintenance;

#[path = "retrieval_coverage.rs"]
mod coverage;

fn scope(project: &str) -> Scope {
    Scope {
        user: format!("uid:{}", rustix::process::geteuid().as_raw()),
        project: Some(project.into()),
        branch_or_version: None,
        session: None,
    }
}

fn seed(daemon: &Daemon) -> u64 {
    seed_records(
        daemon,
        &[
            (
                "offline",
                Some("alpha"),
                "离线时仍支持关键词检索 offline keyword search",
            ),
            ("private", Some("beta"), "离线私有检索 private search"),
            ("weather", Some("alpha"), "Tomorrow the weather is sunny"),
        ],
        1,
    )
}
pub(super) fn seed_records(
    daemon: &Daemon,
    records: &[(&str, Option<&str>, &str)],
    span_parts: usize,
) -> u64 {
    seed_records_with(daemon, records, span_parts, |_| {})
}

pub(super) fn seed_records_with(
    daemon: &Daemon,
    records: &[(&str, Option<&str>, &str)],
    span_parts: usize,
    customize: impl Fn(&mut MemoryDraft),
) -> u64 {
    let config = resolve(
        "",
        None,
        "",
        &Paths {
            data_dir: daemon.root.join("data"),
            socket_path: daemon.socket(),
        },
    )
    .unwrap();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let store = Storage::open(&config).await.unwrap();
            let domain = Domain::new(&store);
            for &(id, project, text) in records {
                let scope = Scope {
                    project: project.map(Into::into),
                    ..scope("")
                };
                let ingress = Ingress::tool("fixture", "fixture", scope.clone()).unwrap();
                let source = SourceDraft {
                    event_id: id.into(),
                    scope: scope.clone(),
                    text: text.into(),
                    reported_role: None,
                    event_time_ms: None,
                    observed_time_ms: 1,
                };
                let receipt = domain
                    .record_source(&format!("source-{id}"), &source, &ingress, 1)
                    .await
                    .unwrap();
                let span = SourceSpan {
                    event_id: id.into(),
                    revision: receipt.commit_seq,
                    content_sha256: domain
                        .source(id, receipt.commit_seq)
                        .unwrap()
                        .content_sha256,
                    start: 0,
                    end: text.len(),
                };
                let mut draft = MemoryDraft {
                    kind: MemoryKind::Fact,
                    scope: scope.clone(),
                    claim: text.into(),
                    rationale: "Synthetic retrieval fixture".into(),
                    conditions: vec![],
                    assumptions: vec![],
                    source_spans: if span_parts == 1 {
                        vec![span]
                    } else {
                        (0..span_parts)
                            .map(|i| SourceSpan {
                                start: i,
                                end: i + 1,
                                ..span.clone()
                            })
                            .collect()
                    },
                    valid_from_ms: None,
                    valid_until_ms: None,
                };
                customize(&mut draft);
                let policy = Policy {
                    revision: "fixture".into(),
                    config_generation: 1,
                    mode: ReviewMode::Automatic,
                    scope,
                    adopt_explicit_decisions: false,
                };
                domain
                    .propose(
                        &MemoryWrite {
                            request_id: format!("write-{id}"),
                            memory_id: id.into(),
                            expected_revision: None,
                            draft,
                        },
                        &ingress,
                        &policy,
                    )
                    .await
                    .unwrap();
            }
            let seq = store.sequence().unwrap();
            store.close().await.unwrap();
            seq
        })
}

fn finished(daemon: &Daemon, id: &str) -> Value {
    let end = Instant::now() + Duration::from_secs(30);
    loop {
        let job = daemon.cli(&["job", "show", id])["data"].clone();
        if matches!(
            job["state"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        ) {
            return job;
        }
        assert!(Instant::now() < end, "{job}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn memory_pressure_refuses_new_work_and_recovers_after_budget_raise() {
    let mut daemon = Daemon::new();
    daemon.configure("[runtime]\nmemory_budget_mib=1\n");
    let mut command = daemon.command();
    command.env(
        "DBUS_SESSION_BUS_ADDRESS",
        format!(
            "unix:path={}",
            daemon.root.join("absent-user-bus").display()
        ),
    );
    daemon.start_command(command);
    let before = daemon.cli(&["daemon", "status"])["data"].clone();
    assert_eq!(before["resources"]["measurement"]["complete"], true);
    assert!(
        before["resources"]["measurement"]["daemon_group"]["rss_bytes"]
            .as_u64()
            .unwrap()
            > 1024 * 1024
    );
    let args = ["index", "sync", "--idempotency-key", "pressure-build"];
    let busy = daemon.command().args(args).output().unwrap();
    assert_eq!(busy.status.code(), Some(4), "{busy:?}");
    assert!(String::from_utf8_lossy(&busy.stderr).contains("RESOURCE_BUSY"));
    let absent = daemon
        .command()
        .args(["job", "show", "pressure-build"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&absent.stderr).contains("JOB_NOT_FOUND"));
    let pressured = daemon.cli(&["daemon", "status"])["data"].clone();
    assert_eq!(pressured["resources"]["draining"], true);
    assert_eq!(
        pressured["resources"]["enforcement"]["software_memory_admission"],
        true
    );
    assert_eq!(
        pressured["resources"]["enforcement"]["managed_cgroup_limits"],
        false
    );
    daemon.configure("[runtime]\nmemory_budget_mib=512\n");
    daemon.cli(&["config", "reload"]);
    let after = wait_for_storage_budget(&daemon, 512);
    assert_eq!(after["pid"], before["pid"]);
    let accepted = daemon.cli(&args)["data"].clone();
    let complete = finished(&daemon, "pressure-build");
    assert_eq!(complete["state"], "succeeded", "{complete}");
    let repeated = daemon.cli(&args)["data"].clone();
    for field in ["id", "request_sha256", "config_generation", "config_digest"] {
        assert_eq!(repeated[field], accepted[field], "{field}");
    }
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[test]
fn empty_library_returns_no_hit_with_an_explicit_memory_only_boundary() {
    let mut daemon = Daemon::new();
    let scope_file = daemon.root.join("scope.json");
    std::fs::write(&scope_file, serde_json::to_vec(&scope("alpha")).unwrap()).unwrap();
    daemon.start();
    daemon.cli(&["index", "sync", "--idempotency-key", "empty-build"]);
    let build = finished(&daemon, "empty-build");
    assert_eq!(build["state"], "succeeded", "{build}");
    daemon.cli(&[
        "search",
        "missing",
        "--scope",
        scope_file.to_str().unwrap(),
        "--idempotency-key",
        "empty-search",
    ]);
    let job = finished(&daemon, "empty-search");
    assert_eq!(job["state"], "succeeded", "{job}");
    let output: Value = serde_json::from_str(job["result"]["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["status"], "no_hit");
    assert_eq!(output["searched_content"], "active_memories");
    assert_eq!(output["index"]["indexed_rows"], 0);
    assert!(output["items"].as_array().unwrap().is_empty());
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
    seed_records(&daemon, &[("new-match", Some("alpha"), "missing entry")], 1);
    daemon.start();
    daemon.cli(&["index", "sync", "--idempotency-key", "latest-build"]);
    assert_eq!(finished(&daemon, "latest-build")["state"], "succeeded");
    let checked =
        &daemon.cli(&["job", "show", "empty-search", "--check-selected"])["data"]["result"];
    assert_eq!(checked["output"], job["result"]["output"]);
    assert_eq!(checked["retrieval_mode"], "checked_selection");
    assert!(
        checked["search_read_seq"].as_u64().unwrap() < checked["checked_at_seq"].as_u64().unwrap()
    );
    daemon.cli(&[
        "search",
        "missing",
        "--scope",
        scope_file.to_str().unwrap(),
        "--idempotency-key",
        "new-search",
    ]);
    let fresh = finished(&daemon, "new-search");
    let output: Value = serde_json::from_str(fresh["result"]["output"].as_str().unwrap()).unwrap();
    assert_eq!(
        output["items"][0]["memory"]["revision"]["key"]["id"],
        "new-match"
    );
}

#[test]
fn keyword_search_is_scoped_persistent_and_archives_exact_output() {
    let mut daemon = Daemon::new();
    let seed_seq = seed(&daemon);
    let scope_file = daemon.root.join("scope.json");
    std::fs::write(&scope_file, serde_json::to_vec(&scope("alpha")).unwrap()).unwrap();
    daemon.start();
    let hello = receive(&mut daemon.connect());
    for capability in ["retrieval_jobs", "index_status", "original_range"] {
        assert!(
            hello["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|c| c == capability),
            "missing {capability}"
        );
    }
    daemon.cli(&["index", "sync", "--idempotency-key", "build"]);
    let built = finished(&daemon, "build");
    assert_eq!(built["state"], "succeeded", "{built}");
    for id in ["search-before", "search-after"] {
        daemon.cli(&[
            "search",
            "离线",
            "--scope",
            scope_file.to_str().unwrap(),
            "--idempotency-key",
            id,
        ]);
        let job = finished(&daemon, id);
        assert_eq!(job["state"], "succeeded", "{job}");
        let receipt = job["result"]["receipt_id"].as_str().unwrap();
        let replay = daemon
            .command()
            .args(["receipt", "replay", receipt])
            .output()
            .unwrap();
        assert!(
            replay.status.success(),
            "{}",
            String::from_utf8_lossy(&replay.stderr)
        );
        assert_eq!(
            replay.stdout,
            job["result"]["output"].as_str().unwrap().as_bytes()
        );
        let result: Value = serde_json::from_slice(&replay.stdout).unwrap();
        assert_eq!(result["items"].as_array().unwrap().len(), 1, "{result}");
        assert_eq!(
            result["items"][0]["memory"]["revision"]["key"]["id"],
            "offline"
        );
        assert!(result["index"]["lexical_watermark"].as_u64().unwrap() >= seed_seq);
        assert_eq!(result["mode"], "keyword");
        let archived = daemon.cli(&["receipt", "show", receipt]);
        assert_eq!(archived["data"]["data"]["output"], job["result"]["output"]);
        assert_eq!(
            archived["data"]["data"]["record"]["delivery"]["phase"],
            "delivered"
        );
        daemon.cli(&["daemon", "stop"]);
        daemon.wait();
        if id == "search-before" {
            daemon.start();
        }
    }
}

#[test]
fn lost_original_show_response_identifies_the_authorized_replay() {
    let mut daemon = Daemon::new();
    seed_records(&daemon, &[("original", Some("alpha"), "A中Z")], 1);
    daemon.start();
    let memory = daemon.cli(&["memory", "export", "original"]);
    let revision = memory["data"]["record"]["draft"]["source_spans"][0]["revision"].to_string();
    let args = [
        "show",
        "original",
        "--revision",
        &revision,
        "--range",
        "1",
        "4",
    ];
    let invoke = |proxy: &std::path::Path| {
        daemon
            .command()
            .arg("--socket")
            .arg(proxy)
            .args(args)
            .output()
            .unwrap()
    };
    let socket = daemon.socket();
    let proxy = daemon.root.join("write-fails.sock");
    let listener = std::os::unix::net::UnixListener::bind(&proxy).unwrap();
    let greeting_only = std::thread::spawn(move || {
        let (mut client, _) = listener.accept().unwrap();
        // Reject the first client write, but deliver the authentic greeting.
        client.shutdown(std::net::Shutdown::Read).unwrap();
        let mut service = UnixStream::connect(socket).unwrap();
        send(&mut client, &receive(&mut service));
    });
    let before_send = invoke(&proxy);
    greeting_only.join().unwrap();
    assert_eq!(before_send.status.code(), Some(1));
    assert!(before_send.stdout.is_empty());
    let failure: Value = serde_json::from_slice(&before_send.stderr).unwrap();
    assert_eq!(failure["error"]["code"], "IO_ERROR");
    assert!(failure["error"].get("recovery").is_none());

    let interrupt = |prepared| {
        let proxy = daemon.root.join(format!("proxy-{prepared}.sock"));
        let listener = std::os::unix::net::UnixListener::bind(&proxy).unwrap();
        let socket = daemon.socket();
        let dropped = std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let mut service = UnixStream::connect(socket).unwrap();
            send(&mut client, &receive(&mut service));
            let request = receive(&mut client);
            if prepared {
                send(&mut service, &request);
                let reply = receive(&mut service);
                assert_eq!(reply["data"]["receipt_id"], request["request_id"]);
                assert_eq!(reply["data"]["output"], "中");
            }
            // Discard the response before any bytes reach the CLI.
            request["request_id"].as_str().unwrap().to_owned()
        });
        let output = invoke(&proxy);
        let sent_id = dropped.join().unwrap();
        assert_eq!(output.status.code(), Some(1));
        assert!(output.stdout.is_empty());
        let failure: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(failure["error"]["code"], "IO_ERROR");
        assert_eq!(failure["request_id"], sent_id);
        assert_eq!(failure["error"]["recovery"]["commit_status"], "unconfirmed");
        let receipt = failure["error"]["recovery"]["receipt_id"].as_str().unwrap();
        assert_eq!(receipt, sent_id);
        assert_eq!(
            failure["error"]["recovery"]["command"],
            json!(["receipt", "replay", receipt])
        );
        receipt.to_owned()
    };
    let replay = |receipt: &str| {
        daemon
            .command()
            .args(["receipt", "replay", receipt])
            .output()
            .unwrap()
    };
    let prepared = interrupt(true);
    let recovered = replay(&prepared);
    assert!(recovered.status.success());
    assert_eq!(recovered.stdout, "中".as_bytes());
    assert!(recovered.stderr.is_empty());

    let missing = replay(&interrupt(false));
    assert_eq!(missing.status.code(), Some(1));
    assert!(missing.stdout.is_empty());
    let error: Value = serde_json::from_slice(&missing.stderr).unwrap();
    assert_eq!(error["error"]["code"], "RECEIPT_NOT_FOUND");

    let grant = daemon.root.join("other-scope.json");
    std::fs::write(&grant, serde_json::to_vec(&scope("beta")).unwrap()).unwrap();
    daemon.cli(&["access", "grant", grant.to_str().unwrap()]);
    let denied = replay(&prepared);
    assert_eq!(denied.status.code(), Some(1));
    assert!(denied.stdout.is_empty());
    let error: Value = serde_json::from_slice(&denied.stderr).unwrap();
    assert_eq!(error["error"]["code"], "READ_DENIED");
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[test]
fn original_ranges_preserve_utf8_budget_receipt_and_live_permission() {
    let mut daemon = Daemon::new();
    daemon.configure("[retrieval]\nmax_original_chars=1");
    let config = resolve(
        "",
        None,
        "",
        &Paths {
            data_dir: daemon.root.join("data"),
            socket_path: daemon.socket(),
        },
    )
    .unwrap();
    let text = format!("A{}", "中😀".repeat(8000));
    let revision = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let store = Storage::open(&config).await.unwrap();
            let domain = Domain::new(&store);
            let source = SourceDraft {
                event_id: "long-original".into(),
                scope: scope("alpha"),
                text: text.clone(),
                reported_role: None,
                event_time_ms: None,
                observed_time_ms: 1,
            };
            let ingress = Ingress::tool("fixture", "fixture", scope("alpha")).unwrap();
            let seq = domain
                .record_source("long-source", &source, &ingress, 1)
                .await
                .unwrap()
                .commit_seq;
            store.close().await.unwrap();
            seq
        });
    daemon.start();
    let show = daemon.cli(&[
        "show",
        "long-original",
        "--revision",
        &revision.to_string(),
        "--range",
        "1",
        "8",
    ])["data"]
        .clone();
    assert_eq!(show["output"], "中");
    assert_eq!(show["start"], 1);
    assert_eq!(show["end"], 4);
    assert_eq!(show["requested_end"], 8);
    assert_eq!(show["total_bytes"], text.len());
    assert_eq!(show["truncated"], true);
    let receipt = show["receipt_id"].as_str().unwrap();
    let archived = daemon.cli(&["receipt", "show", receipt])["data"]["data"].clone();
    assert_eq!(archived["output"], show["output"]);
    assert_eq!(archived["record"]["sources"][0]["start"], 1);
    assert_eq!(archived["record"]["sources"][0]["end"], 4);
    assert_eq!(archived["record"]["truncation"]["original_bytes"], 7);
    assert_eq!(archived["record"]["status"], "incomplete");
    let replay = daemon
        .command()
        .args(["receipt", "replay", receipt])
        .output()
        .unwrap();
    assert!(replay.status.success());
    assert_eq!(replay.stdout, "中".as_bytes());
    for (start, end) in [("2", "8"), ("1", "3"), ("8", "1"), ("1", "99999999")] {
        let output = daemon
            .command()
            .args([
                "show",
                "long-original",
                "--revision",
                &revision.to_string(),
                "--range",
                start,
                end,
            ])
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["code"], "INVALID_RANGE");
    }
    let narrower = daemon.root.join("other-scope.json");
    std::fs::write(&narrower, serde_json::to_vec(&scope("beta")).unwrap()).unwrap();
    daemon.cli(&["access", "grant", narrower.to_str().unwrap()]);
    for args in [
        vec![
            "show",
            "long-original",
            "--revision",
            "1",
            "--range",
            "1",
            "8",
        ],
        vec!["receipt", "replay", receipt],
    ] {
        let output = daemon.command().args(args).output().unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        let error: Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(error["error"]["code"], "READ_DENIED");
    }
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[path = "retrieval_rules.rs"]
mod rules;

#[test]
fn vector_sync_bounds_native_versions_for_one_authority_batch() {
    vector_sync_batch(false, false);
}

#[test]
fn vector_sync_batches_utf8_chunks_within_the_json_wire_budget() {
    vector_sync_batch(true, false);
}

#[test]
fn vector_batches_stop_at_excluded_superseded_and_retracted_memories() {
    let endpoint = super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    let records = [
        ("first", Some("alpha"), "first"),
        ("excluded", Some("beta"), "excluded"),
        ("second", Some("alpha"), "second"),
        ("approved", Some("alpha"), "approved"),
        ("third", Some("alpha"), "third"),
        ("retired", Some("alpha"), "retired"),
        ("fourth", Some("alpha"), "fourth"),
    ];
    assert_eq!(seed_records(&daemon, &records, 1), 14);
    super::extraction_tests::review_extracted(&daemon, "approved", ReviewAction::Approve);
    super::extraction_tests::review_extracted(&daemon, "retired", ReviewAction::Reject);
    daemon.configure(&format!(
        "[retrieval]\nembedding='embed'\nembedding_scopes=[{{user={:?},project='alpha'}}]\n[models.embed]\nkind='embedding'\nendpoint={:?}\nmodel='vectors-2'\ndimension=2\nlocal=true\ntimeout='2s'",
        scope("alpha").user, endpoint.address,
    ));
    daemon.start();
    daemon.cli(&["index", "sync", "--idempotency-key", "barrier-build"]);
    let built = finished(&daemon, "barrier-build");
    assert_eq!(built["state"], "succeeded", "{built}");
    assert_eq!(built["result"]["vector"]["indexed_rows"], 5);
    {
        let requests = endpoint.requests.lock().unwrap();
        let calls: Vec<_> = requests.iter().map(|(_, body)| &body["input"]).collect();
        assert_eq!(
            serde_json::json!(calls),
            serde_json::json!([["first"], ["second"], ["third"], ["fourth", "approved"]])
        );
    }
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[test]
fn vector_sync_groups_alternating_scopes_in_authority_order() {
    vector_sync_batch(false, true);
}

fn vector_sync_batch(wide: bool, alternating: bool) {
    let endpoint = super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    let names = (0..16).map(|i| format!("batch-{i}")).collect::<Vec<_>>();
    let bodies = (0..16)
        .map(|i| {
            if wide {
                format!(
                    "offline {}界{} private-{i}",
                    "中".repeat(1362),
                    "\"".repeat(4000)
                )
            } else {
                format!(
                    "nativebatch {} item-{i}",
                    if i % 2 == 0 { "offline" } else { "private" }
                )
            }
        })
        .collect::<Vec<_>>();
    let records = names
        .iter()
        .zip(&bodies)
        .enumerate()
        .map(|(i, (id, body))| {
            let scope = if alternating && i % 2 == 1 {
                "beta"
            } else {
                "alpha"
            };
            (id.as_str(), Some(scope), body.as_str())
        })
        .collect::<Vec<_>>();
    assert_eq!(seed_records(&daemon, &records, 1), 32);
    daemon.configure(&format!(
        "[retrieval]\nembedding='embed'\n[models.embed]\nkind='embedding'\nendpoint={:?}\nmodel='{}'\ndimension=2\nlocal=true\ntimeout='2s'",
        endpoint.address, if alternating { "vectors-id" } else { "vectors-2" },
    ));
    daemon.start();
    daemon.cli(&["index", "sync", "--idempotency-key", "batch-build"]);
    let built = finished(&daemon, "batch-build");
    assert_eq!(built["state"], "succeeded", "{built}");
    assert_eq!(built["result"]["vector"]["indexed_rows"], 16);
    {
        let requests = endpoint.requests.lock().unwrap();
        let actual = requests
            .iter()
            .flat_map(|(_, body)| {
                body["input"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|text| text.as_str().unwrap().to_owned())
            })
            .collect::<Vec<_>>();
        for (path, body) in requests.iter() {
            assert_eq!(path, "/v1/embeddings");
            assert!(serde_json::to_vec(body).unwrap().len() <= 32 * 1024);
            let input = body["input"].as_array().unwrap();
            assert!(!input.is_empty() && input.len() <= 8);
            assert!(
                input
                    .iter()
                    .all(|text| text.as_str().unwrap().len() <= 4096)
            );
        }
        if wide {
            assert!(requests.len() > 4 && requests.len() < 16);
            let expected = bodies
                .iter()
                .flat_map(|text| {
                    assert!(text.is_char_boundary(4094) && !text.is_char_boundary(4096));
                    assert!(text.len() - 4094 <= 4096);
                    [text[..4094].to_owned(), text[4094..].to_owned()]
                })
                .collect::<Vec<_>>();
            assert_eq!(actual, expected);
        } else {
            assert_eq!(
                requests.len(),
                2,
                "sixteen memories must use two bounded embedding requests"
            );
            assert!(
                requests
                    .iter()
                    .all(|(_, body)| body["input"].as_array().unwrap().len() == 8)
            );
            if alternating {
                // Provider audit order is first-seen scope, then original revision order in each scope.
                let expected = (0..2)
                    .flat_map(|parity| bodies.iter().skip(parity).step_by(2).cloned())
                    .collect::<Vec<_>>();
                assert_eq!(actual, expected);
            } else {
                assert_eq!(actual, bodies);
            }
        }
    }
    let generation = built["result"]["vector"]["generation"]
        .as_str()
        .unwrap()
        .to_owned();
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            if alternating {
                use akasha_otsuge::storage::{RecordKey, RecordKind};
                let config = super::extraction_tests::storage_config(&daemon);
                let store = Storage::open(&config).await.unwrap();
                assert!(built["result"]["vector"]["watermark"].as_u64().unwrap() >= 32);
                let completion = |kind: &str, seq: u64| {
                    store
                        .current(&RecordKey {
                            kind: RecordKind::State,
                            id: format!("search/{kind}/{generation}/{seq:020}"),
                        })
                        .unwrap()
                };
                let record = completion("completion-range", 1).unwrap();
                let range: Value = serde_json::from_str(&record.content).unwrap();
                assert_eq!(range["generation"], generation);
                assert_eq!(range["first"], 1);
                assert_eq!(range["last"], 32);
                assert_eq!(range["empty"], "not_required");
                let outcomes = range["outcomes_by_outbox_memory_order"].as_array().unwrap();
                assert_eq!(outcomes.len(), 32);
                for (offset, outcome) in outcomes.iter().enumerate() {
                    let seq = offset as u64 + 1;
                    assert!(completion("completion", seq).is_none());
                    if seq > 1 {
                        assert!(completion("completion-range", seq).is_none());
                    }
                    let entry = store.outbox(seq).unwrap().unwrap();
                    assert_eq!(entry.commit_seq, seq);
                    let mut memories = entry
                        .revisions
                        .iter()
                        .filter(|r| r.key.kind == RecordKind::Memory);
                    if seq.is_multiple_of(2) {
                        let revision = memories.next().unwrap();
                        assert_eq!(revision.key.id, names[offset / 2]);
                        assert_eq!(revision.commit_seq, seq);
                        assert_eq!(outcome, &json!(["indexed"]));
                    } else {
                        assert_eq!(outcome, &json!([]));
                    }
                    assert!(memories.next().is_none());
                }
                store.close().await.unwrap();
            }
            let root = daemon.root.join("data/search");
            let connection = lancedb::connect(root.to_str().unwrap())
                .execute()
                .await
                .unwrap();
            let table = connection
                .open_table(format!("memory_vector_{generation}"))
                .execute()
                .await
                .unwrap();
            assert_eq!(table.count_rows(None).await.unwrap(), 16);
            use arrow_array::{FixedSizeListArray, Float32Array, StringArray, UInt64Array};
            use futures::TryStreamExt;
            use lancedb::query::{ExecutableQuery, QueryBase, Select};
            let batches: Vec<_> = table
                .query()
                .select(Select::Columns(vec![
                    "id".into(),
                    "revision".into(),
                    "vector".into(),
                ]))
                .execute()
                .await
                .unwrap()
                .try_collect()
                .await
                .unwrap();
            let mut seen = std::collections::BTreeSet::new();
            for batch in batches {
                let ids = batch
                    .column_by_name("id")
                    .unwrap()
                    .as_any()
                    .downcast_ref::<StringArray>()
                    .unwrap();
                let revisions = batch
                    .column_by_name("revision")
                    .unwrap()
                    .as_any()
                    .downcast_ref::<UInt64Array>()
                    .unwrap();
                let vectors = batch
                    .column_by_name("vector")
                    .unwrap()
                    .as_any()
                    .downcast_ref::<FixedSizeListArray>()
                    .unwrap();
                for row in 0..batch.num_rows() {
                    let id: usize = ids
                        .value(row)
                        .strip_prefix("batch-")
                        .unwrap()
                        .parse()
                        .unwrap();
                    assert!(id < 16 && seen.insert(id));
                    assert_eq!(revisions.value(row), (id as u64 + 1) * 2);
                    let vector = vectors.value(row);
                    let vector = vector.as_any().downcast_ref::<Float32Array>().unwrap();
                    let expected = if wide {
                        [0.5, 0.5]
                    } else if alternating {
                        [id as f32 + 1.0, -0.0]
                    } else if id.is_multiple_of(2) {
                        [1.0, 0.0]
                    } else {
                        [0.0, 1.0]
                    };
                    assert_eq!(
                        [vector.value(0), vector.value(1)].map(f32::to_bits),
                        expected.map(f32::to_bits)
                    );
                }
            }
            assert_eq!(seen.len(), 16);
            let versions = table.version().await.unwrap() - 1;
            assert!(
                versions <= 8,
                "one bounded authority batch created {versions} native vector versions"
            );
        });
}

#[test]
fn real_vector_and_rerank_paths_are_scoped_versioned_and_degrade_when_offline() {
    let endpoint = super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    seed(&daemon);
    let settings = |dimension| {
        format!(
            "[retrieval]\nembedding='embed'\nreranker='rank'\n[models.embed]\nkind='embedding'\nendpoint={:?}\nmodel='vectors-{dimension}'\ndimension={dimension}\nlocal=true\ntimeout='2s'\n[models.rank]\nkind='reranker'\nendpoint={:?}\nmodel='ranking'\nlocal=true\ntimeout='2s'",
            endpoint.address, endpoint.address
        )
    };
    daemon.configure(&settings(2));
    let scope_file = daemon.root.join("scope.json");
    std::fs::write(&scope_file, serde_json::to_vec(&scope("alpha")).unwrap()).unwrap();
    daemon.start();
    daemon.cli(&["index", "sync", "--idempotency-key", "vector-build"]);
    let built = finished(&daemon, "vector-build");
    assert_eq!(built["state"], "succeeded", "{built}");
    assert!(
        built["result"]["vector"]["watermark"]
            .as_u64()
            .is_some_and(|n| n > 0),
        "{built}"
    );
    let generation = built["result"]["vector"]["generation"].clone();
    daemon.cli(&[
        "search",
        "without network",
        "--scope",
        scope_file.to_str().unwrap(),
        "--idempotency-key",
        "semantic",
    ]);
    let job = finished(&daemon, "semantic");
    assert_eq!(job["state"], "succeeded", "{job}");
    let output: Value = serde_json::from_str(job["result"]["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["mode"], "hybrid_reranked", "{output}");
    assert_eq!(
        output["items"][0]["memory"]["revision"]["key"]["id"],
        "offline"
    );
    assert!(
        !output["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["memory"]["revision"]["key"]["id"] == "private")
    );
    assert_eq!(output["index"]["vector"]["generation"], generation);
    let receipt = daemon.cli(&[
        "receipt",
        "show",
        job["result"]["receipt_id"].as_str().unwrap(),
    ]);
    assert!(
        receipt["data"]["data"]["record"]["index_generation"]
            .as_str()
            .unwrap()
            .contains(generation.as_str().unwrap()),
        "receipt omitted the vector generation"
    );
    assert!(
        endpoint
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|(path, body)| path == "/v1/rerank"
                && !body["documents"].as_array().unwrap().is_empty())
    );
    daemon.configure(&settings(3));
    daemon.cli(&["config", "reload"]);
    daemon.cli(&["index", "sync", "--idempotency-key", "vector-three"]);
    let rebuilt = finished(&daemon, "vector-three");
    assert_eq!(rebuilt["state"], "succeeded", "{rebuilt}");
    assert_ne!(rebuilt["result"]["vector"]["generation"], generation);
    assert_eq!(rebuilt["result"]["vector"]["dimension"], 3);
    drop(endpoint);
    daemon.cli(&[
        "search",
        "离线",
        "--scope",
        scope_file.to_str().unwrap(),
        "--idempotency-key",
        "offline-search",
    ]);
    let job = finished(&daemon, "offline-search");
    assert_eq!(job["state"], "succeeded", "{job}");
    let output: Value = serde_json::from_str(job["result"]["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["mode"], "keyword");
    assert_eq!(output["status"], "incomplete");
    assert_eq!(output["coverage"]["complete"], false);
    assert_eq!(
        output["items"][0]["memory"]["revision"]["key"]["id"],
        "offline"
    );
    assert!(
        output["model_calls"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["error"].is_string())
    );
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[test]
fn search_character_budget_returns_a_truthful_partial_receipt() {
    let mut daemon = Daemon::new();
    seed(&daemon);
    daemon.configure("[retrieval]\nmax_original_chars=1");
    let scope_file = daemon.root.join("scope.json");
    std::fs::write(&scope_file, serde_json::to_vec(&scope("alpha")).unwrap()).unwrap();
    daemon.start();
    daemon.cli(&["index", "sync", "--idempotency-key", "budget-build"]);
    assert_eq!(finished(&daemon, "budget-build")["state"], "succeeded");
    daemon.cli(&[
        "search",
        "离线",
        "--scope",
        scope_file.to_str().unwrap(),
        "--idempotency-key",
        "bounded-search",
    ]);
    let job = finished(&daemon, "bounded-search");
    assert_eq!(job["state"], "succeeded", "{job}");
    let output: Value = serde_json::from_str(job["result"]["output"].as_str().unwrap()).unwrap();
    assert!(output["items"].as_array().unwrap().is_empty(), "{output}");
    assert_eq!(output["status"], "incomplete");
    assert!(
        output["coverage"]["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|g| g == "character_budget")
    );
    let receipt = job["result"]["receipt_id"].as_str().unwrap();
    let saved = daemon.cli(&["receipt", "show", receipt]);
    assert_eq!(saved["data"]["data"]["output"], job["result"]["output"]);
    assert_eq!(saved["data"]["data"]["record"]["status"], "incomplete");
    assert!(
        saved["data"]["data"]["record"]["truncation"]["original_bytes"]
            .as_u64()
            .unwrap()
            > job["result"]["output"].as_str().unwrap().len() as u64
    );
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[path = "retrieval_lifecycle.rs"]
mod lifecycle;
