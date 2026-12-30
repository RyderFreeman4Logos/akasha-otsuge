use super::*;

fn settings(endpoint: &str, projects: Option<&[&str]>) -> String {
    let selection = projects.map_or_else(String::new, |projects| {
        let scopes = projects
            .iter()
            .map(|project| format!("{{user={:?},project={project:?}}}", scope(project).user))
            .collect::<Vec<_>>()
            .join(",");
        format!("embedding_scopes=[{scopes}]\n")
    });
    format!(
        "[retrieval]\nembedding='embed'\n{selection}[models.embed]\nkind='embedding'\nendpoint={endpoint:?}\nmodel='vectors-2'\ndimension=2\nlocal=true\ntimeout='2s'"
    )
}

#[test]
fn vector_scope_selection_preserves_lexical_coverage_and_skips_provider_calls() {
    let endpoint = super::super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    seed(&daemon);
    daemon.configure(&settings(&endpoint.address, Some(&["unused", "alpha"])));
    daemon.start();
    daemon.cli(&[
        "index",
        "sync",
        "--idempotency-key",
        "selected-vector-build",
    ]);
    let built = finished(&daemon, "selected-vector-build");
    assert_eq!(built["state"], "succeeded", "{built}");
    assert_eq!(built["result"]["indexed_rows"], 3, "{built}");
    assert_eq!(built["result"]["vector"]["indexed_rows"], 2, "{built}");
    assert_eq!(
        built["result"]["vector"]["embedding_scopes"],
        json!([scope("unused"), scope("alpha")])
    );
    assert!(
        endpoint
            .requests
            .lock()
            .unwrap()
            .iter()
            .all(|(_, body)| { body["input"][0] != "离线私有检索 private search" }),
        "excluded memory reached the embedding provider"
    );
    let before = endpoint.requests.lock().unwrap().len();
    let scope_file = daemon.root.join("scope.json");
    std::fs::write(&scope_file, serde_json::to_vec(&scope("beta")).unwrap()).unwrap();
    daemon.cli(&[
        "search",
        "private",
        "--scope",
        scope_file.to_str().unwrap(),
        "--idempotency-key",
        "excluded-vector-search",
    ]);
    let job = finished(&daemon, "excluded-vector-search");
    assert_eq!(job["state"], "succeeded", "{job}");
    let output: Value = serde_json::from_str(job["result"]["output"].as_str().unwrap()).unwrap();
    assert_eq!(output["mode"], "keyword", "{output}");
    assert_eq!(
        output["items"][0]["memory"]["revision"]["key"]["id"],
        "private"
    );
    assert!(
        output["coverage"]["gaps"]
            .as_array()
            .unwrap()
            .iter()
            .any(|gap| gap == "vector_scope_excluded"),
        "{output}"
    );
    assert_eq!(endpoint.requests.lock().unwrap().len(), before);
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

fn build(daemon: &Daemon, id: &str) -> Value {
    daemon.cli(&["index", "sync", "--idempotency-key", id]);
    let job = finished(daemon, id);
    assert_eq!(job["state"], "succeeded", "{job}");
    job["result"].clone()
}

fn start_search(daemon: &Daemon, project: &str, id: &str) {
    let file = daemon.root.join("scope.json");
    std::fs::write(&file, serde_json::to_vec(&scope(project)).unwrap()).unwrap();
    daemon.cli(&[
        "search",
        "offline",
        "--scope",
        file.to_str().unwrap(),
        "--idempotency-key",
        id,
    ]);
}

fn search_output(daemon: &Daemon, id: &str) -> Value {
    let job = finished(daemon, id);
    assert_eq!(job["state"], "succeeded", "{job}");
    serde_json::from_str(job["result"]["output"].as_str().unwrap()).unwrap()
}

pub(super) fn search(daemon: &Daemon, project: &str, id: &str) -> Value {
    start_search(daemon, project, id);
    search_output(daemon, id)
}

#[test]
fn top_one_skips_expired_hits_and_allows_the_reranker_to_promote_the_tail() {
    let mut daemon = Daemon::new();
    // Four-token bodies contain the query four times, twice and once.
    // The reranker sees only claims and prefers the last valid document.
    seed_records_with(
        &daemon,
        &[
            ("expired", Some("alpha"), "offline offline offline offline"),
            ("first", Some("alpha"), "local mode"),
            ("last", Some("alpha"), "offline without a connection"),
        ],
        1,
        |draft| {
            draft.rationale.clear();
            if draft.claim == "local mode" {
                draft.rationale = "offline offline".into();
            } else if draft.claim.starts_with("offline offline") {
                draft.valid_until_ms = Some(1);
            }
        },
    );
    daemon.configure("[retrieval]\ntop_k=1\nmax_candidates=1");
    daemon.start();
    assert_eq!(build(&daemon, "rank-build")["indexed_rows"], 3);
    let limited = search(&daemon, "alpha", "rank-first-only");
    assert_eq!(limited["items"], json!([]), "{limited}");

    daemon.configure("[retrieval]\ntop_k=1");
    daemon.cli(&["config", "reload"]);
    let plain = search(&daemon, "alpha", "rank-first-valid");
    assert_eq!(plain["coverage"]["complete"], true, "{plain}");
    assert_eq!(plain["items"].as_array().unwrap().len(), 1, "{plain}");
    assert_eq!(
        plain["items"][0]["memory"]["revision"]["key"]["id"],
        "first"
    );

    let endpoint = super::super::model_tests::Endpoint::retrieval();
    daemon.configure(&format!(
        "[retrieval]\ntop_k=1\nreranker='rank'\n[models.rank]\nkind='reranker'\nendpoint={:?}\nmodel='ranking'\nlocal=true\ntimeout='2s'",
        endpoint.address
    ));
    daemon.cli(&["config", "reload"]);
    let ranked = search(&daemon, "alpha", "rank-promoted");
    assert_eq!(ranked["mode"], "keyword_reranked", "{ranked}");
    assert_eq!(ranked["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        ranked["items"][0]["memory"]["revision"]["key"]["id"],
        "last"
    );
    let calls = endpoint.requests.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "/v1/rerank");
    assert_eq!(
        calls[0].1["documents"],
        json!(["local mode", "offline without a connection"])
    );
    drop(calls);
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[test]
fn scope_changes_pin_the_old_selection_until_activation_and_restore_all_claims() {
    use sha2::Digest;

    let endpoint = super::super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    seed(&daemon);
    daemon.configure(&settings(&endpoint.address, None));
    daemon.start();
    let all = build(&daemon, "all");
    assert_eq!(all["vector"]["indexed_rows"], 3);
    assert!(all["vector"].get("embedding_scopes").is_none());
    let legacy: akasha_otsuge::retrieval::VectorStatus =
        serde_json::from_value(all["vector"].clone()).unwrap();
    assert_eq!(serde_json::to_value(legacy).unwrap(), all["vector"]);
    let old_identity = sha2::Sha256::digest(
        serde_json::to_vec(&(
            "claim-4096-byte-mean-cosine-v1",
            &all["vector"]["model_identity"],
        ))
        .unwrap(),
    )
    .iter()
    .map(|byte| format!("{byte:02x}"))
    .collect::<String>();
    assert_eq!(all["vector"]["generation"], old_identity);

    daemon.configure(&settings(&endpoint.address, Some(&["alpha"])));
    daemon.cli(&["config", "reload"]);
    let alpha = build(&daemon, "alpha");
    assert_eq!(alpha["vector"]["indexed_rows"], 2);
    assert_ne!(alpha["vector"]["generation"], all["vector"]["generation"]);

    daemon.configure(&format!(
        "[runtime]\nmemory_budget_mib=2048\n{}",
        settings(&endpoint.address, Some(&["beta"]))
    ));
    daemon.cli(&["config", "reload"]);
    super::super::wait_for_storage_budget(&daemon, 2048);
    let during = search(&daemon, "alpha", "old-selected");
    assert_eq!(during["mode"], "hybrid", "{during}");
    assert_eq!(
        during["index"]["vector"]["generation"],
        alpha["vector"]["generation"]
    );
    assert!(
        during["coverage"]["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("generation_pending"))
    );
    assert!(
        !during["coverage"]["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("vector_scope_excluded"))
    );
    let before = endpoint.requests.lock().unwrap().len();
    let excluded = search(&daemon, "beta", "old-excluded");
    assert_eq!(excluded["mode"], "keyword", "{excluded}");
    assert!(
        excluded["coverage"]["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("vector_scope_excluded"))
    );
    assert_eq!(endpoint.requests.lock().unwrap().len(), before);

    let beta = build(&daemon, "beta");
    assert_eq!(beta["vector"]["indexed_rows"], 1);
    assert_ne!(beta["vector"]["generation"], alpha["vector"]["generation"]);
    assert_eq!(
        beta["vector"]["model_identity"],
        alpha["vector"]["model_identity"]
    );
    let excluded = search(&daemon, "alpha", "new-excluded");
    assert_eq!(excluded["mode"], "keyword", "{excluded}");
    assert_eq!(
        excluded["index"]["vector"]["generation"],
        beta["vector"]["generation"]
    );

    daemon.configure(&settings(&endpoint.address, None));
    daemon.cli(&["config", "reload"]);
    super::super::wait_for_storage_budget(&daemon, 512);
    let restored = build(&daemon, "all-again");
    assert_eq!(
        restored["vector"]["generation"],
        all["vector"]["generation"]
    );
    assert_eq!(restored["vector"]["indexed_rows"], 3);
    assert!(restored["vector"].get("embedding_scopes").is_none());
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
    daemon.start();
    let restarted = daemon.cli(&["index", "status"]);
    assert_eq!(
        restarted["data"]["vector"]["generation"],
        all["vector"]["generation"]
    );
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[test]
fn interrupted_hybrid_searches_publish_no_recall_receipt() {
    use sha2::{Digest, Sha256};

    let endpoint = super::super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    seed(&daemon);
    let config = settings(&endpoint.address, None);
    daemon.configure(&config);
    daemon.start();
    build(&daemon, "ready");
    let file = daemon.root.join("scope.json");
    std::fs::write(&file, serde_json::to_vec(&scope("alpha")).unwrap()).unwrap();

    for (id, code) in [
        ("cancel-search", "CANCELLED"),
        ("expire-search", "WORKFLOW_TIMEOUT"),
    ] {
        if code == "WORKFLOW_TIMEOUT" {
            daemon.configure(&format!(
                "{config}\n[timeouts]\nrunner='1ms'\nstartup='1ms'\ncleanup='1ms'\ntools='1ms'\nsummary='1ms'\nworkflow='1s'\n"
            ));
            daemon.cli(&["config", "reload"]);
        }
        endpoint.pause();
        let before = endpoint.requests.lock().unwrap().len();
        daemon.cli(&[
            "search",
            "offline",
            "--scope",
            file.to_str().unwrap(),
            "--idempotency-key",
            id,
        ]);
        if code == "CANCELLED" {
            let until = Instant::now() + Duration::from_secs(10);
            while endpoint.requests.lock().unwrap().len() == before {
                assert!(
                    Instant::now() < until,
                    "hybrid search did not start embedding"
                );
                std::thread::sleep(Duration::from_millis(10));
            }
            daemon.cli(&["job", "cancel", id]);
        }
        let job = finished(&daemon, id);
        endpoint.resume();
        assert_eq!(job["error"], code, "{job}");
        assert!(job["result"]["receipt_id"].is_null());
        let key: String = Sha256::digest(id.as_bytes())
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let receipt = format!("search/{key}");
        let missing = daemon
            .command()
            .args(["receipt", "show", &receipt])
            .output()
            .unwrap();
        assert!(!missing.status.success());
        assert_eq!(
            serde_json::from_slice::<Value>(&missing.stderr).unwrap()["error"]["code"],
            "RECEIPT_NOT_FOUND"
        );
    }
}

#[test]
fn all_excluded_records_complete_the_prefix_without_embedding_calls() {
    let endpoint = super::super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    let target = seed(&daemon);
    daemon.configure(&settings(&endpoint.address, Some(&["unused"])));
    daemon.start();
    let built = build(&daemon, "none-selected");
    assert_eq!(built["indexed_rows"], 3);
    assert_eq!(built["vector"]["indexed_rows"], 0);
    assert!(built["vector"]["watermark"].as_u64().unwrap() >= target);
    assert!(endpoint.requests.lock().unwrap().is_empty());
    let output = search(&daemon, "alpha", "text-only");
    assert_eq!(output["mode"], "keyword", "{output}");
    assert_eq!(
        output["items"][0]["memory"]["revision"]["key"]["id"],
        "offline"
    );
    assert!(endpoint.requests.lock().unwrap().is_empty());
    let empty = search(&daemon, "unused", "selected-but-empty");
    assert_eq!(empty["mode"], "hybrid", "{empty}");
    assert!(empty["items"].as_array().unwrap().is_empty());
    assert_eq!(endpoint.requests.lock().unwrap().len(), 1);
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();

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
            let generation = built["vector"]["generation"].as_str().unwrap();
            let watermark = built["vector"]["watermark"].as_u64().unwrap();
            let mut excluded = 0;
            for seq in 1..=watermark {
                let completion = store
                    .current(&akasha_otsuge::storage::RecordKey {
                        kind: akasha_otsuge::storage::RecordKind::State,
                        id: format!("search/completion/{generation}/{seq:020}"),
                    })
                    .unwrap()
                    .expect("vector prefix has a completion gap");
                let value: Value = serde_json::from_str(&completion.content).unwrap();
                for record in value["records"].as_array().unwrap() {
                    assert_eq!(record["outcome"], "scope_excluded", "{value}");
                    excluded += 1;
                }
            }
            assert_eq!(excluded, 3);
            store.close().await.unwrap();
        });
}

#[test]
fn paused_reranking_allows_retirement_and_keeps_the_searched_generation() {
    let rank = super::super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    seed(&daemon);
    daemon.configure(&format!(
        "[runtime]\nmax_concurrent_jobs=2\n[retrieval]\nreranker='rank'\n[models.rank]\nkind='reranker'\nendpoint={:?}\nmodel='ranking'\nlocal=true\ntimeout='60s'",
        rank.address
    ));
    daemon.start();
    let old = build(&daemon, "initial");
    let table = daemon.root.join("data/search/memory_lexical_v1.lance");
    assert!(table.is_dir());

    rank.pause();
    start_search(&daemon, "alpha", "held");
    let until = Instant::now() + Duration::from_secs(10);
    while rank.requests.lock().unwrap().is_empty() {
        assert!(Instant::now() < until, "search did not reach reranking");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(rank.requests.lock().unwrap()[0].0, "/v1/rerank");
    daemon.cli(&["index", "rebuild", "--idempotency-key", "replacement"]);
    let rebuilt = finished(&daemon, "replacement");
    let held = daemon.cli(&["job", "show", "held"]);
    let retired = !table.try_exists().unwrap();
    rank.resume();
    let output = search_output(&daemon, "held");
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();

    assert_eq!(held["data"]["state"], "running", "{held}");
    assert_eq!(rebuilt["state"], "succeeded", "{rebuilt}");
    assert_ne!(rebuilt["result"]["generation"], old["generation"]);
    assert!(retired, "reranking pinned the old native table");
    assert_eq!(output["mode"], "keyword_reranked");
    assert_eq!(output["index"]["generation"], old["generation"]);
    assert_eq!(
        output["items"][0]["memory"]["revision"]["key"]["id"],
        "offline"
    );
    assert!(
        output["coverage"]["gaps"]
            .as_array()
            .unwrap()
            .contains(&json!("index_building"))
    );
}

#[test]
fn failed_explicit_rebuild_keeps_published_search_and_resumes_after_restart() {
    let endpoint = super::super::model_tests::Endpoint::retrieval();
    let mut daemon = Daemon::new();
    seed(&daemon);
    let retrieval =
        settings(&endpoint.address, Some(&["beta"])).replace("timeout='2s'", "timeout='30s'");
    daemon.configure(&format!("[runtime]\nmax_concurrent_jobs=2\n{retrieval}"));
    daemon.start();
    let old = build(&daemon, "published");
    let count = endpoint.requests.lock().unwrap().len();
    endpoint.pause();
    daemon.cli(&["index", "rebuild", "--idempotency-key", "replacement"]);
    let until = Instant::now() + Duration::from_secs(10);
    while endpoint.requests.lock().unwrap().len() == count {
        assert!(Instant::now() < until, "candidate did not reach embedding");
        std::thread::sleep(Duration::from_millis(10));
    }
    let building = daemon.cli(&["index", "status"])["data"].clone();
    assert_eq!(building["generation"], old["generation"]);
    assert_eq!(building["rebuild"]["phase"], "building");
    assert_ne!(building["rebuild"]["generation"], old["generation"]);
    assert_eq!(
        building["vector"]["generation"],
        old["vector"]["generation"]
    );
    let during = search(&daemon, "alpha", "during");
    assert_eq!(
        during["items"][0]["memory"]["revision"]["key"]["id"],
        "offline"
    );
    daemon.cli(&["job", "cancel", "replacement"]);
    endpoint.resume();
    let cancelled = finished(&daemon, "replacement");
    assert_ne!(cancelled["state"], "succeeded", "{cancelled}");
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
    daemon.start();
    let original = search(&daemon, "alpha", "after-restart");
    assert_eq!(original["items"], during["items"]);
    let replacement = build(&daemon, "resume");
    assert_eq!(replacement["generation"], building["rebuild"]["generation"]);
    assert_ne!(replacement["generation"], old["generation"]);
    assert_ne!(
        replacement["vector"]["generation"],
        old["vector"]["generation"]
    );
    assert_eq!(replacement["vector"]["indexed_rows"], 1);
    let active = daemon.cli(&["index", "status"])["data"].clone();
    assert_eq!(
        active["active_vector"]["generation"],
        replacement["vector"]["generation"]
    );
    assert!(active.get("rebuild").is_none());
    let final_result = search(&daemon, "alpha", "after-publication");
    assert_eq!(final_result["items"], during["items"]);
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}

#[test]
fn failed_rebuilds_with_new_keys_reuse_one_native_candidate() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let mut daemon = Daemon::new();
    seed(&daemon);
    daemon.start();
    let published = build(&daemon, "first");
    let settings = settings(
        &format!("http://{}/v1", listener.local_addr().unwrap()),
        None,
    )
    .replace("timeout='2s'", "timeout='100ms'");
    daemon.configure(&settings);
    daemon.cli(&["config", "reload"]);
    let mut candidate = None;
    for id in ["attempt-a", "attempt-b", "attempt-c"] {
        daemon.cli(&["index", "rebuild", "--idempotency-key", id]);
        let job = finished(&daemon, id);
        assert_eq!(job["state"], "failed", "{job}");
        assert_eq!(job["error"], "PROVIDER_TIMEOUT", "{job}");
        let status = daemon.cli(&["index", "status"])["data"].clone();
        assert_eq!(status["generation"], published["generation"]);
        let tables: std::collections::BTreeSet<_> =
            std::fs::read_dir(daemon.root.join("data/search"))
                .unwrap()
                .map(|entry| entry.unwrap().path())
                .filter(|path| path.extension().is_some_and(|ext| ext == "lance"))
                .collect();
        assert_eq!(tables.len(), 3);
        let current = (status["rebuild"]["generation"].clone(), tables);
        assert_eq!(candidate.get_or_insert_with(|| current.clone()), &current);
    }
    daemon.configure("");
    daemon.cli(&["config", "reload"]);
    let resumed = build(&daemon, "resume");
    assert_eq!(resumed["generation"], candidate.unwrap().0);
    assert_eq!(resumed["indexed_rows"], published["indexed_rows"]);
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
}
