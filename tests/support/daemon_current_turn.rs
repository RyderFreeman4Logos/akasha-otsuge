use super::*;

fn native(daemon: &Daemon, host: &str, event: Value) -> Value {
    let mut stream = daemon.connect();
    assert_eq!(receive(&mut stream)["protocol_version"], 1);
    send(
        &mut stream,
        &json!({"protocol_version":1,"request_id":"turn-read","command":{"op":host,"event":event}}),
    );
    receive(&mut stream)
}

fn lines(fixture: &str) -> Vec<Value> {
    fixture
        .split_terminator('\n')
        .map(|s| serde_json::from_str(s).unwrap())
        .collect()
}

fn write_rows(path: &std::path::Path, rows: &[Value]) {
    std::fs::write(
        path,
        rows.iter().map(|v| format!("{v}\n")).collect::<String>(),
    )
    .unwrap();
}

const TEXT: &str = "先读这段。\n第二行\n  café  ";
fn current_event(daemon: &Daemon, host: &str, parts: [&str; 2]) -> Value {
    let content = |kind: &str| json!([{"type":kind,"text":parts[0]},{"type":kind,"text":parts[1]}]);
    let home = &daemon.root;
    let binary = home.join(host);
    let path = home.join(format!("{host}.jsonl"));
    let (session, call, version) = match host {
        "pi" => {
            let mut rows = lines(include_str!("../fixtures/pi/1.4.0/root-before.jsonl"));
            rows[0]["cwd"] = json!(home);
            let user = rows
                .iter_mut()
                .find(|v| v["message"]["role"] == "user")
                .unwrap();
            user["message"]["content"] = content("text");
            let row = rows
                .iter_mut()
                .find(|v| v["message"]["role"] == "assistant")
                .unwrap();
            row["message"]["content"][2]["name"] = json!("akasha_current_turn");
            row["message"]["content"][2]["arguments"] = json!({});
            let turn = row["id"].clone();
            let session = rows[0]["id"].clone();
            write_rows(&path, &rows);
            (
                session.clone(),
                json!({"session_id":session,"leaf_id":turn,"turn_id":turn,"tool_call_id":"call_fixture","agent_dir":home,"transcript":path,"cwd":home}),
                "1.4.0",
            )
        }
        "codex" => {
            let fixture = include_str!("../fixtures/codex/0.164.0/exec-root.jsonl")
                .replace("/fixture/workspace", home.to_str().unwrap());
            let mut rows = lines(&fixture);
            let user = &mut rows[7]["payload"];
            user["content"] = content("input_text");
            user["internal_chat_message_metadata_passthrough"]["content_item_kinds"] =
                json!(["user.text", "user.text"]);
            rows[9]["payload"]["arguments"] = json!(r#"{"cmd":"akasha-otsuge current-turn"}"#);
            write_rows(&path, &rows);
            let session = &rows[0]["payload"]["id"];
            (
                session.clone(),
                json!({"session_id":session,"agent_id":null,"turn_id":rows[9]["payload"]["internal_chat_message_metadata_passthrough"]["turn_id"],"tool_call_id":"call_fixture","cwd":home}),
                "codex-cli 0.164.0",
            )
        }
        "claude" => {
            let mut rows = lines(include_str!(
                "../fixtures/claude/2.1.311/native-root-resume-compact.jsonl"
            ));
            let mut user = rows.remove(2);
            user["message"]["content"] = content("text");
            let session = user["sessionId"].clone();
            let tip = "77777777-7777-4777-8777-777777777777";
            let reply = json!({"type":"assistant","uuid":tip,"parentUuid":user["uuid"],"sessionId":session,"version":"2.1.311","timestamp":user["timestamp"],"message":{"role":"assistant","content":[{"type":"tool_use","name":"mcp__akasha-otsuge__current_turn","input":{},"id":"read-original"}]}});
            write_rows(&path, &[user, reply]);
            (
                session.clone(),
                json!({"session_id":session,"agent_id":null,"turn_id":"native-turn","tool_call_id":"read-original","cursor":2,"tip":tip}),
                "2.1.311 (Claude Code)",
            )
        }
        "hermes" => {
            let mut export: Value =
                serde_json::from_str(include_str!("../fixtures/hermes/0.22.5/root-before.jsonl"))
                    .unwrap();
            export["cwd"] = json!(home);
            export["messages"][0]["content"] = content("text");
            let call = &mut export["messages"][2]["tool_calls"][0]["function"];
            call["name"] = json!("akasha_current_turn");
            call["arguments"] = json!("{}");
            export["messages"].as_array_mut().unwrap().remove(1);
            std::fs::write(&path, serde_json::to_vec(&export).unwrap()).unwrap();
            executable::write(
                &binary,
                "#!/bin/sh\nif [ \"$1\" = --version ]; then echo 'Hermes Agent v0.22.5'; else exec /bin/cat \"$HERMES_HOME/hermes.jsonl\"; fi\n",
            );
            return json!({"op":"current_turn","binary":binary,"home":home,"call":{"session_id":export["id"],"task_id":"task","turn_id":"native-turn","tool_call_id":"call_alpha","profile_home":home,"cwd":home}});
        }
        _ => unreachable!(),
    };
    executable::write(
        &binary,
        &format!("#!/bin/sh\n[ \"$1\" = --version ] || exit 79\nprintf '%s\\n' '{version}'\n"),
    );
    let mut register = json!({"op":"register","binary":binary,"session_id":session,"cwd":home,"transcript_path":path});
    match host {
        "pi" => register["agent_dir"] = json!(home),
        "claude" => {
            register["native_home"] = json!(home);
            register["start_kind"] = json!("startup");
        }
        _ => register["native_home"] = json!(home),
    }
    let response = native(daemon, host, register);
    let token = response["data"]["registration"]
        .as_str()
        .unwrap_or_else(|| panic!("{host}: {response}"));
    let mut event = json!({"op":"current_turn","call":call});
    if host == "claude" {
        event["call"]["registration"] = json!(token);
    } else {
        event["registration"] = json!(token);
    }
    event
}

#[test]
fn current_turn_reads_four_native_captures_without_creating_a_job() {
    let mut daemon = Daemon::new();
    daemon.configure(&format!("[access]\nread_roots=[{:?}]\n", daemon.root));
    daemon.start();
    let jobs = daemon.cli(&["job", "list"])["data"].clone();
    let mut requests = Vec::new();
    for host in ["pi", "codex", "claude", "hermes"] {
        let event = current_event(&daemon, host, ["先读这段。\n第二行", "  café  "]);
        let response = native(&daemon, host, event.clone());
        let turn = &response["data"];
        assert_eq!(turn["text"], TEXT, "{host}: {response}");
        assert!(
            turn["invocation_id"]
                .as_str()
                .unwrap()
                .starts_with("current-turn/")
        );
        let spans = turn["sources"].as_array().unwrap();
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0]["start"], 0);
        assert_eq!(spans[0]["end"], TEXT.len());
        assert_eq!(
            spans[0]["content_sha256"],
            "30d43e1b1f0e21dc2d7ff17e728c0300a01c2839a104dec98ded85155ce6bb79"
        );
        let span = &spans[0];
        let bytes = daemon.cli(&[
            "show",
            span["event_id"].as_str().unwrap(),
            "--revision",
            &span["revision"].to_string(),
            "--range",
            &span["start"].to_string(),
            &span["end"].to_string(),
        ]);
        assert_eq!(bytes["data"]["output"], TEXT);
        assert_eq!(bytes["data"]["truncated"], false);
        assert_eq!(native(&daemon, host, event.clone())["data"], *turn);
        requests.push((host, event));
    }
    assert_eq!(daemon.cli(&["job", "list"])["data"], jobs);
    daemon.cli(&["access", "revoke"]);
    for (host, event) in requests {
        assert_eq!(
            native(&daemon, host, event)["error"]["code"],
            "READ_DENIED",
            "{host}"
        );
    }
}

#[test]
fn bound_correction_is_idempotent_and_scoped_and_recall_reads_the_synced_revision() {
    use akasha_otsuge::{config::ReviewMode, domain::MemoryKind};
    let mut daemon = Daemon::new();
    let before = super::review_tests::seed_memory(
        &daemon,
        ReviewMode::Automatic,
        "format",
        MemoryKind::Decision,
        super::extraction_tests::scope(),
        "Use JSON for the spreadsheet.",
    );
    let settings = format!(
        "[access]\nread_roots=[{:?}]\n[review]\nmode='automatic'\n",
        daemon.root
    );
    daemon.configure(&settings);
    daemon.start();
    let event = current_event(
        &daemon,
        "pi",
        ["Use TSV for the spreadsheet.", "Keep JSON for clients."],
    );
    let captured = native(&daemon, "pi", event);
    let id = captured["data"]["invocation_id"].as_str().unwrap();
    let before = before.to_string();
    let args = [
        "decision",
        "correct",
        id,
        "format",
        "--revision",
        &before,
        "--claim",
        "Use TSV for the spreadsheet and JSON for clients.",
        "--idempotency-key",
        "correct-format",
    ];
    daemon.configure(&format!("{settings}[runtime]\npaused=true\n"));
    daemon.cli(&["config", "reload"]);
    let paused = daemon.command().args(args).output().unwrap();
    assert!(!paused.status.success());
    let partial: Value = serde_json::from_slice(&paused.stderr).unwrap();
    assert_eq!(partial["error"]["code"], "RESOURCE_BUSY");
    assert_eq!(partial["data"]["sync_state"], "not_queued");
    assert!(partial["data"]["revision"].is_u64());
    daemon.configure(&settings);
    daemon.cli(&["config", "reload"]);
    let corrected = daemon.cli(&args)["data"].clone();
    assert_eq!(corrected["revision"], partial["data"]["revision"]);
    assert_eq!(corrected["sync_state"], "succeeded");
    assert_eq!(corrected["authority"], "delegated_approved");
    assert_eq!(daemon.cli(&args)["data"], corrected);
    let mut conflict = args;
    conflict[9] = "different-key";
    let failed = daemon.command().args(conflict).output().unwrap();
    assert!(!failed.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&failed.stderr).unwrap()["error"]["code"],
        "REVISION_CONFLICT"
    );
    let recall = daemon.cli(&[
        "decision",
        "recall",
        "spreadsheet",
        "--project",
        "alpha",
        "--idempotency-key",
        "read-format",
    ]);
    let result = &recall["data"]["result"];
    let selected = ["items", "rules"]
        .into_iter()
        .flat_map(|name| result[name].as_array().unwrap())
        .find(|item| item["memory_id"] == "format")
        .unwrap();
    assert_eq!(selected["revision"], corrected["revision"]);
    assert_eq!(selected["conditions"], json!(["Linux"]));
    assert_eq!(selected["claim"], args[7]);
    assert_eq!(selected["origin"], "memory_edit");
    assert_eq!(selected["lifecycle"], "active");
    let scope_path = daemon.root.join("scope.json");
    let mut scope = extraction_tests::scope();
    let scoped_read = [
        "decision",
        "recall",
        "spreadsheet",
        "--scope",
        scope_path.to_str().unwrap(),
        "--idempotency-key",
        "file-format",
    ];
    std::fs::write(&scope_path, serde_json::to_vec(&scope).unwrap()).unwrap();
    let file_read = daemon.cli(&scoped_read);
    let checked = &file_read["data"]["result"];
    assert!(checked["checked_at_seq"].is_u64());
    assert!(
        ["items", "rules"]
            .into_iter()
            .flat_map(|k| checked[k].as_array().unwrap())
            .any(|item| item["memory_id"] == "format" && item["revision"] == corrected["revision"])
    );
    scope.branch_or_version = Some("release".into());
    scope.session = Some("s1".into());
    std::fs::write(&scope_path, serde_json::to_vec(&scope).unwrap()).unwrap();
    let mut narrow = scoped_read;
    narrow[6] = "narrow-format";
    daemon.cli(&narrow);
    assert_eq!(
        daemon.cli(&["job", "show", "narrow-format"])["data"]["retrieval_plan"]["scope"],
        json!(scope)
    );
    scope.project = None;
    std::fs::write(&scope_path, serde_json::to_vec(&scope).unwrap()).unwrap();
    assert_eq!(command_error(&daemon, &narrow), "INVALID_ARGUMENT");
    assert_eq!(
        selected["previous_revision"],
        before.parse::<u64>().unwrap()
    );
    for span in captured["data"]["sources"].as_array().unwrap() {
        assert!(selected["source_spans"].as_array().unwrap().contains(span));
    }
    // Reproduce a terminal outcome first observed after a caller stopped waiting.
    use akasha_otsuge::storage::{Change, CommitRequest, RecordKey, RecordKind, Storage};
    use sha2::{Digest, Sha256};
    let hash = |id: &str| akasha_otsuge::capture::encode_hex(&Sha256::digest(id.as_bytes()));
    let sync = corrected["sync_job_id"].as_str().unwrap();
    let retry = format!("decision-sync/retry/{}", hash(sync));
    let seed_outcome = |daemon: &mut Daemon, target: &str, stale: bool| {
        daemon.cli(&["daemon", "stop"]);
        daemon.wait();
        extraction_tests::runtime().block_on(async {
            let store = Storage::open(&extraction_tests::storage_config(daemon))
                .await
                .unwrap();
            let key = RecordKey {
                kind: RecordKind::Job,
                id: format!("daemon-job/{}", hash(target)),
            };
            let first = store.current(&key).unwrap().unwrap();
            let mut job: Value = serde_json::from_str(&first.content).unwrap();
            if stale {
                job["retrieval_target_seq"] = json!(0);
            } else {
                job["state"] = json!("failed");
                job["error"] = json!("INDEX_UNAVAILABLE");
                job["result"] = Value::Null;
            }
            store
                .commit(&CommitRequest {
                    request_id: format!("seed-terminal-sync/{stale}/{}", hash(target)),
                    config_generation: 1,
                    policy_revision: None,
                    changes: vec![Change {
                        key,
                        expected_revision: Some(first.commit_seq),
                        content: job.to_string(),
                    }],
                })
                .await
                .unwrap();
            store.close().await.unwrap();
        });
        daemon.start();
    };
    seed_outcome(&mut daemon, sync, true);
    let replacement = daemon.cli(&args)["data"].clone();
    assert_eq!(replacement["revision"], corrected["revision"]);
    assert_eq!(replacement["sync_job_id"], retry);
    assert_eq!(replacement["sync_state"], "succeeded");
    assert_eq!(daemon.cli(&args)["data"], replacement);
    seed_outcome(&mut daemon, &retry, false);
    let exhausted = daemon.command().args(args).output().unwrap();
    assert!(!exhausted.status.success());
    let exhausted: Value = serde_json::from_slice(&exhausted.stderr).unwrap();
    assert_eq!(exhausted["error"]["code"], "INDEX_UNAVAILABLE");
    assert_eq!(exhausted["data"]["sync_recovery"], "new_index_sync");
    assert_eq!(exhausted["data"]["sync_job_id"], retry);
    assert_eq!(exhausted["data"]["revision"], corrected["revision"]);
    let check =
        json!({"op":"decision_correction_check","invocation_id":id,"patch_id":"correct-format"});
    assert_eq!(
        crate::notifier_tests::rpc(&daemon, check.clone())["data"],
        true
    );
    let mut wrong_job = check.clone();
    wrong_job["grill_job_id"] = json!("unrelated");
    assert_eq!(
        crate::notifier_tests::rpc(&daemon, wrong_job)["error"]["code"],
        "BINDING_CONFLICT"
    );
    let old_op = json!({"op":"decision_correct","invocation_id":id,"memory_id":"format",
        "expected_revision":before.parse::<u64>().unwrap(),"claim":args[7],"idempotency_key":"correct-format"});
    let wire: akasha_otsuge::ipc::Command = serde_json::from_value(old_op).unwrap();
    assert_eq!(
        serde_json::to_value(wire).unwrap()["op"],
        "decision_correct_checked"
    );

    // A generic patch with identical evidence and reason is not a correction.
    let audit = daemon.cli(&["patch", "show", "correct-format"]);
    let mut generic = audit["data"]["patch"].clone();
    generic["changes"][0]["expected_revision"] = corrected["revision"].clone();
    let claim = "Keep TSV for the spreadsheet.";
    generic["changes"][0]["draft"]["claim"] = json!(claim);
    let file = daemon.root.join("generic.json");
    std::fs::write(&file, serde_json::to_vec(&generic).unwrap()).unwrap();
    let patch = [
        "memory",
        "patch",
        file.to_str().unwrap(),
        "--idempotency-key",
        "generic",
    ];
    let saved = daemon.cli(&patch);
    assert_eq!(daemon.cli(&patch)["data"], saved["data"]);
    let mut generic_check = check.clone();
    generic_check["patch_id"] = json!("generic");
    let denied = crate::notifier_tests::rpc(&daemon, generic_check);
    assert_eq!(denied["error"]["code"], "BINDING_CONFLICT");
    let revision = corrected["revision"].to_string();
    let mut replay = args;
    replay[5] = &revision;
    replay[7] = claim;
    replay[9] = "generic";
    assert_eq!(command_error(&daemon, &replay), "IDEMPOTENCY_CONFLICT");
    let other = daemon.root.join("other");
    std::fs::create_dir(&other).unwrap();
    daemon.configure(&format!(
        "[access]\nread_roots=[{other:?}]\n[review]\nmode='automatic'\n"
    ));
    daemon.cli(&["config", "reload"]);
    assert_eq!(
        daemon.cli(&["job", "show", &retry])["data"]["state"],
        "failed"
    );
    let denied = crate::notifier_tests::rpc(&daemon, check);
    assert_eq!(denied["error"]["code"], "READ_DENIED");
    assert!(denied.get("data").is_none());
    daemon.configure(&settings);
    daemon.cli(&["config", "reload"]);
    daemon.cli(&["access", "revoke"]);
    let denied = daemon.command().args(args).output().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&denied.stderr).unwrap()["error"]["code"],
        "READ_DENIED"
    );
}

fn native_decision(daemon: &Daemon, host: &str, action: &Value) -> Value {
    native_decision_with_text(
        daemon,
        host,
        action,
        ["Use TSV for the spreadsheet.", "Keep JSON for clients."],
    )
}

fn native_decision_with_text(
    daemon: &Daemon,
    host: &str,
    action: &Value,
    text: [&str; 2],
) -> Value {
    let mut event = current_event(daemon, host, text);
    let path = daemon.root.join(format!("{host}.jsonl"));
    let text = std::fs::read_to_string(&path).unwrap();
    if host == "hermes" {
        let mut export: Value = serde_json::from_str(&text).unwrap();
        let function = export["messages"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .filter_map(|m| m.get_mut("tool_calls")?.as_array_mut())
            .flatten()
            .find(|call| call["id"] == "call_alpha")
            .unwrap();
        function["function"]["name"] = json!("akasha_decision");
        function["function"]["arguments"] = json!(action.to_string());
        std::fs::write(&path, export.to_string()).unwrap();
    } else {
        let mut rows = lines(&text);
        let block = rows
            .iter_mut()
            .filter_map(|r| r.get_mut("message")?.get_mut("content")?.as_array_mut())
            .flatten()
            .find(|block| {
                matches!(
                    block["name"].as_str(),
                    Some("akasha_current_turn" | "mcp__akasha-otsuge__current_turn")
                )
            })
            .unwrap();
        if host == "pi" {
            block["name"] = json!("akasha_decision");
            block["arguments"] = action.clone();
        } else {
            block["name"] = json!("mcp__akasha-otsuge__decision");
            block["input"] = action.clone();
        }
        write_rows(&path, &rows);
    }
    event["op"] = json!("decision");
    event["action"] = action.clone();
    event
}

#[test]
fn native_decision_recall_returns_the_checked_project_choice_without_starting_a_grill() {
    use akasha_otsuge::{config::ReviewMode, domain::MemoryKind};
    for host in ["pi", "hermes", "claude"] {
        let mut daemon = Daemon::new();
        let revision = super::review_tests::seed_memory(
            &daemon,
            ReviewMode::Automatic,
            "format",
            MemoryKind::Decision,
            extraction_tests::scope(),
            "Use TSV for operations.",
        );
        daemon.configure(&format!("[access]\nread_roots=[{:?}]\n", daemon.root));
        daemon.start();
        daemon.cli(&["index", "sync", "--idempotency-key", "seed-sync"]);
        assert_eq!(
            extraction_tests::finished(&daemon, "seed-sync")["state"],
            "succeeded"
        );
        let action = json!({"action":"recall","project":"alpha","query":"operations"});
        let event = native_decision(&daemon, host, &action);
        let mut changed = event.clone();
        changed["action"]["project"] = json!("other");
        assert_eq!(
            native(&daemon, host, changed)["error"]["code"],
            "BINDING_CONFLICT"
        );
        let mut read = native(&daemon, host, event.clone());
        let id = read["data"]["job_id"].as_str().unwrap().to_owned();
        let command = ["decision", "result", id.as_str()];
        let resumed = daemon.cli(&command);
        if let Some(resume) = read["data"].get("resume_command") {
            assert_eq!(resume, &json!(["akasha-otsuge", "decision", "result", id]));
            read = native(&daemon, host, event.clone());
        }
        assert_eq!(read["data"]["state"], "succeeded", "{host}: {read}");
        assert_eq!(resumed["data"]["job_id"], id);
        assert_eq!(resumed["data"]["state"], "succeeded");
        assert!(resumed["data"].get("retrieval_plan").is_none());
        let result = &read["data"]["result"];
        let checked = &resumed["data"]["result"];
        assert!(checked.get("output").is_none());
        assert!(checked["checked_at_seq"].is_u64());
        for field in ["items", "rules", "receipt_id", "search_read_seq"] {
            assert_eq!(checked[field], result[field]);
        }
        assert!(result["checked_at_seq"].is_u64());
        let selected = ["items", "rules"]
            .into_iter()
            .flat_map(|k| result[k].as_array().unwrap())
            .find(|r| r["memory_id"] == "format")
            .unwrap();
        assert_eq!(selected["revision"], revision);
        assert_eq!(selected["claim"], "Use TSV for operations.");
        let jobs = daemon.cli(&["job", "list"]);
        assert!(
            jobs["data"]["items"]
                .as_array()
                .unwrap()
                .iter()
                .all(|j| j["grill_plan"].is_null() && j["consult_plan"].is_null())
        );
        assert_eq!(
            command_error(&daemon, &["decision", "result", "seed-sync"]),
            "INVALID_ARGUMENT"
        );
        daemon.cli(&["access", "revoke"]);
        assert_eq!(command_error(&daemon, &command), "READ_DENIED");
        assert_eq!(native(&daemon, host, event)["error"]["code"], "READ_DENIED");
    }
}

#[test]
fn native_decisions_check_recorded_arguments_and_return_a_fresh_revision() {
    use akasha_otsuge::{config::ReviewMode, domain::MemoryKind};
    for host in ["pi", "hermes", "claude"] {
        let mut daemon = Daemon::new();
        let before = super::review_tests::seed_memory(
            &daemon,
            ReviewMode::Automatic,
            "format",
            MemoryKind::Decision,
            super::extraction_tests::scope(),
            "Use JSON for the spreadsheet.",
        );
        daemon.configure(&format!(
            "[access]\nread_roots=[{:?}]\n[review]\nmode='automatic'\n",
            daemon.root
        ));
        daemon.start();
        let action = json!({"action":"correct","memory_id":"format","revision":before,"claim":"Use TSV for the spreadsheet and JSON for clients."});
        let event = native_decision(&daemon, host, &action);
        let mut other = event.clone();
        other["action"]["claim"] = json!("Use YAML instead.");
        let denied = native(&daemon, host, other);
        assert_eq!(
            denied["error"]["code"], "BINDING_CONFLICT",
            "{host}: {denied}"
        );
        assert_eq!(
            daemon.cli(&["memory", "export", "format"])["data"]["revision"]["commit_seq"],
            before
        );
        let accepted = native(&daemon, host, event.clone());
        let receipt = accepted["data"].clone();
        let old_id = accepted["data"]["invocation_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{host}: {accepted}"));
        let original_key = accepted["data"]["patch_id"].as_str().unwrap();
        let expected_rev = before.to_string();
        let args = [
            "decision",
            "correct",
            old_id,
            "format",
            "--revision",
            &expected_rev,
            "--claim",
            action["claim"].as_str().unwrap(),
            "--idempotency-key",
            original_key,
        ];
        assert_eq!(daemon.cli(&args)["data"]["revision"], receipt["revision"]);
        let mut other_key = args;
        other_key[9] = "different-key";
        assert_eq!(command_error(&daemon, &other_key), "BINDING_CONFLICT");
        let mut changed_claim = args;
        changed_claim[7] = "Silently change a second decision.";
        assert_eq!(command_error(&daemon, &changed_claim), "BINDING_CONFLICT");
        assert_eq!(
            command_error(
                &daemon,
                &["grill", "start", old_id, "--idempotency-key", original_key]
            ),
            "BINDING_CONFLICT"
        );

        assert_eq!(
            receipt["authority"], "delegated_approved",
            "{host}: {accepted}"
        );
        if receipt["sync_pending"] == true {
            let id = receipt["sync_job_id"].as_str().unwrap();
            assert_eq!(
                receipt["resume_command"],
                json!(["akasha-otsuge", "job", "show", id])
            );
            assert_eq!(
                extraction_tests::finished(&daemon, id)["state"],
                "succeeded"
            );
        } else {
            assert_eq!(receipt["sync_state"], "succeeded", "{host}: {receipt}");
        }
        let fresh = daemon.cli(&[
            "decision",
            "recall",
            "spreadsheet",
            "--project",
            "alpha",
            "--idempotency-key",
            "fresh-format",
        ]);
        let result = &fresh["data"]["result"];
        let selected = ["items", "rules"]
            .into_iter()
            .flat_map(|kind| result[kind].as_array().unwrap())
            .find(|r| r["memory_id"] == "format")
            .unwrap();
        assert_eq!(selected["revision"], receipt["revision"]);
        assert_eq!(selected["claim"], action["claim"]);
        assert_eq!(
            native(&daemon, host, event.clone())["data"]["revision"],
            receipt["revision"]
        );
        let different_root = daemon.root.join("other");
        std::fs::create_dir(&different_root).unwrap();
        daemon.configure(&format!(
            "[access]\nread_roots=[{different_root:?}]\n[review]\nmode='automatic'\n"
        ));
        daemon.cli(&["config", "reload"]);
        assert_eq!(command_error(&daemon, &args), "READ_DENIED");
        daemon.cli(&["access", "revoke"]);
        assert_eq!(native(&daemon, host, event)["error"]["code"], "READ_DENIED");
    }
}

#[test]
fn bound_corrections_replace_only_explicit_qualifiers_on_fresh_recall() {
    use akasha_otsuge::{config::ReviewMode, domain::MemoryKind};
    let mut daemon = Daemon::new();
    let scope = extraction_tests::scope();
    let mut revision = super::review_tests::seed_memory(
        &daemon,
        ReviewMode::Automatic,
        "format",
        MemoryKind::Decision,
        scope.clone(),
        "Use JSON for the spreadsheet.",
    );
    let settings = format!(
        "[access]\nread_roots=[{:?}]\n[review]\nmode='automatic'\n",
        daemon.root
    );
    daemon.configure(&settings);
    daemon.start();
    let mut old_spans = Vec::new();
    let claim = "Use TSV for the spreadsheet. Keep JSON for clients.";
    let conditions = json!(["Spreadsheet exports use TSV", "Clients use JSON"]);
    let assumptions = json!(["There are separate spreadsheet and client outputs"]);
    for (host, instruction, qualifiers, expected_conditions, expected_assumptions) in [
        (
            "pi",
            "Record that the spreadsheet and client outputs are separate. Keep Linux as a condition.",
            json!({"assumptions":assumptions}),
            json!(["Linux"]),
            assumptions.clone(),
        ),
        (
            "claude",
            "Replace Linux with the two format conditions. Keep the existing assumption.",
            json!({"conditions":conditions}),
            conditions.clone(),
            assumptions,
        ),
        (
            "hermes",
            "Clear the separate-output assumption. Keep both format conditions.",
            json!({"assumptions":[]}),
            conditions,
            json!([]),
        ),
    ] {
        let action = json!({"action":"correct","memory_id":"format","revision":revision,
            "claim":claim,"qualifiers":qualifiers});
        let event = native_decision_with_text(&daemon, host, &action, [claim, instruction]);
        if host == "pi" {
            daemon.configure(&format!("{settings}[runtime]\npaused=true\n"));
            daemon.cli(&["config", "reload"]);
        }
        let response = native(&daemon, host, event.clone());
        let receipt = &response["data"];
        let invocation = receipt["invocation_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{host}: {response}"));
        let key = receipt["patch_id"].as_str().unwrap();
        let expected_revision = revision.to_string();
        let encoded = qualifiers.to_string();
        let mut args = [
            "decision",
            "correct",
            invocation,
            "format",
            "--revision",
            &expected_revision,
            "--claim",
            claim,
            "--qualifiers",
            &encoded,
            "--idempotency-key",
            key,
        ];
        if host == "pi" {
            let command = receipt["resume_command"].as_array().unwrap();
            assert_eq!(command[0], "akasha-otsuge");
            assert_eq!(command[1..], json!(args).as_array().unwrap()[..]);
            daemon.configure(&settings);
            daemon.cli(&["config", "reload"]);
        }
        assert_eq!(daemon.cli(&args)["data"]["revision"], receipt["revision"]);
        args[9] = r#"{"conditions":["For everything"]}"#;
        assert_eq!(command_error(&daemon, &args), "BINDING_CONFLICT");
        assert_eq!(
            native(&daemon, host, event)["data"]["revision"],
            receipt["revision"]
        );

        let fresh = daemon.cli(&[
            "decision",
            "recall",
            "spreadsheet",
            "--project",
            "alpha",
            "--idempotency-key",
            &format!("recall-{host}"),
        ]);
        let result = &fresh["data"]["result"];
        let selected = ["items", "rules"]
            .into_iter()
            .flat_map(|kind| result[kind].as_array().unwrap())
            .find(|row| row["memory_id"] == "format")
            .unwrap();
        assert_eq!(selected["revision"], receipt["revision"]);
        assert_eq!(selected["previous_revision"], revision);
        revision = receipt["revision"].as_u64().unwrap();
        assert!(result["checked_at_seq"].as_u64().unwrap() >= revision);
        assert_eq!(selected["conditions"], expected_conditions);
        assert_eq!(selected["assumptions"], expected_assumptions);
        assert_eq!(selected["claim"], claim);
        assert_eq!(selected["scope"], json!(scope));
        assert_eq!(selected["authority"], "delegated_approved");
        let exported = daemon.cli(&["memory", "export", "format"]);
        assert_eq!(
            exported["data"]["record"]["draft"]["rationale"],
            "native build receipt"
        );
        let spans = selected["source_spans"].as_array().unwrap();
        assert!(spans.iter().any(|span| span["event_id"] == "source-format"));
        assert!(old_spans.iter().all(|span| spans.contains(span)));
        let source = spans
            .iter()
            .find(|span| span["event_id"] != "source-format" && !old_spans.contains(span))
            .unwrap();
        let original = daemon.cli(&[
            "show",
            source["event_id"].as_str().unwrap(),
            "--revision",
            &source["revision"].to_string(),
            "--range",
            &source["start"].to_string(),
            &source["end"].to_string(),
        ]);
        assert_eq!(
            original["data"]["output"],
            format!("{claim}\n{instruction}")
        );
        old_spans = spans.clone();
    }
}

#[test]
fn pi_grill_answers_and_choice_are_bound_to_the_original_user_message() {
    let (daemon, _) = grill_tests::fixture_with_source(
        "max_rounds=1\n[review]\nmode='manual'",
        review_tests::tool_original,
    );
    allow_grill_correction_turn(&daemon);
    let event = current_event(
        &daemon,
        "pi",
        ["Compare search strategies.", "Only offline."],
    );
    let path = daemon.root.join("pi.jsonl");
    let user = lines(&std::fs::read_to_string(&path).unwrap())
        .into_iter()
        .find(|row| row["message"]["role"] == "user")
        .unwrap();
    let file = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    let append = |id: &str, parent: &str, message: Value| {
        let row = json!({"type":"message","id":id,"parentId":parent,"message":message});
        writeln!(&file, "{row}").unwrap();
    };
    let decide = |id: &str, parent: &str, action: Value| {
        append(
            id,
            parent,
            json!({"role":"assistant","stopReason":"toolUse","content":[
            {"type":"toolCall","id":id,"name":"akasha_decision","arguments":action}]}),
        );
        let mut call = event.clone();
        call["op"] = json!("decision");
        call["action"] = action;
        for field in ["turn_id", "leaf_id", "tool_call_id"] {
            call["call"][field] = json!(id);
        }
        let response = native(&daemon, "pi", call.clone());
        append(
            &format!("{id}-result"),
            id,
            json!({"role":"toolResult","toolCallId":id,
            "toolName":"akasha_decision","content":response.to_string()}),
        );
        (call, response)
    };
    let (_, start) = decide(
        "start",
        user["id"].as_str().unwrap(),
        json!({"action":"grillme","project":"alpha"}),
    );
    let invocation = &start["data"]["invocation_id"];
    let resume = &start["data"]["resume_action"];
    assert_eq!(
        resume,
        &json!({"action":"answers","grill_invocation":invocation}),
        "{start}"
    );
    let job = start["data"]["job_id"].as_str().unwrap();
    let expected = daemon.cli(&["grill", "answers", job]);
    let (_, answers) = decide("answers", "start-result", resume.clone());
    for field in ["job_id", "questions", "expert", "reviewer", "sources"] {
        assert_eq!(answers["data"][field], expected["data"][field], "{answers}");
    }
    let expert = &answers["data"]["expert"][0]["claim"];
    assert_ne!(expert, &answers["data"]["reviewer"][0]["claim"]);
    let choice = json!({"action":"choose","grill_invocation":invocation,
        "question_id":"q1","role":"expert","reason":"Prefer the offline option."});
    let mut unsupported = choice.clone();
    unsupported["question_id"] = json!("q2");
    let (_, rejected) = decide("unsupported", "answers-result", unsupported);
    assert_eq!(rejected["error"]["code"], "GRILL_DECISION_NOT_AVAILABLE");

    // Test the sibling turn before adoption so a duplicate choice cannot mask an authorization bug.
    append("repeat", "answers-result", user["message"].clone());
    let (_, denied) = decide("late-answers", "repeat", resume.clone());
    assert!(
        denied["error"].is_object() && denied["data"].is_null(),
        "{denied}"
    );
    let (_, denied) = decide("late-choice", "late-answers-result", choice.clone());
    assert!(
        denied["error"].is_object() && denied["data"].is_null(),
        "{denied}"
    );

    let (call, selected) = decide("choose", "answers-result", choice);
    let receipt = &selected["data"];
    assert_eq!(receipt["authority"], "candidate", "{selected}");
    assert!(receipt["invocation_id"].is_string());
    assert_eq!(&native(&daemon, "pi", call.clone())["data"], receipt);
    let saved = daemon.cli(&["memory", "export", receipt["memory_id"].as_str().unwrap()]);
    assert_eq!(saved["data"]["revision"]["commit_seq"], receipt["revision"]);
    let record = &saved["data"]["record"];
    assert_eq!(&record["draft"]["claim"], expert);
    assert_eq!(record["draft"]["scope"]["project"], "alpha");
    assert_eq!(record["provenance"]["actor"]["kind"], "agent");
    assert_eq!(
        record["provenance"]["generator"]["runner"],
        "native-decision"
    );
    daemon.cli(&["access", "revoke"]);
    let denied = native(&daemon, "pi", call);
    assert_eq!(denied["error"]["code"], "READ_DENIED", "{denied}");
    assert!(denied["data"].is_null());
}

#[test]
fn native_grillme_binds_its_question_and_keeps_the_original_source() {
    const ORIGINAL: &str = "Use TSV for the spreadsheet.\nKeep JSON for clients.";
    for query in [None, Some("How should we format the report?")] {
        let mut daemon = Daemon::new();
        let binary = daemon.root.join("codex");
        executable::write(
            &binary,
            include_str!("../fixtures/codex/0.164.0/runner_host.py"),
        );
        std::fs::write(daemon.root.join("scenario"), "grill").unwrap();
        daemon.configure(&format!("[access]\nread_roots=[{root:?}]\n[executors.design]\nkind='codex'\nbinary={binary:?}\nnative_home={root:?}\n[grill]\ninterviewer='design'\nexpert='design'\nreviewer='design'\nmax_runner_starts=1\n",root=daemon.root));
        daemon.start();
        let mut action = json!({"action":"grillme","project":"alpha"});
        if let Some(question) = query {
            action["query"] = json!(question);
        }
        let event = native_decision(&daemon, "pi", &action);
        let response = native(&daemon, "pi", event.clone());
        let id = response["data"]["job_id"]
            .as_str()
            .unwrap_or_else(|| panic!("{response}"));
        assert_eq!(native(&daemon, "pi", event)["data"]["job_id"], id);
        assert_eq!(
            response["data"]["resume_command"],
            json!(["akasha-otsuge", "grill", "answers", id])
        );
        let job = daemon.cli(&["job", "show", id]);
        let plan = &job["data"]["grill_plan"];
        assert_eq!(plan["question"], query.unwrap_or(ORIGINAL));
        let sources = plan["sources"].as_array().unwrap();
        assert_eq!(sources.len(), 1);
        let source = &sources[0];
        assert_eq!(source["start"], 0);
        assert_eq!(source["end"], ORIGINAL.len());
        let bytes = daemon.cli(&[
            "show",
            source["event_id"].as_str().unwrap(),
            "--revision",
            &source["revision"].to_string(),
            "--range",
            "0",
            &source["end"].to_string(),
        ]);
        assert_eq!(bytes["data"]["output"], ORIGINAL);
        let invocation = response["data"]["invocation_id"].as_str().unwrap();
        assert_eq!(
            command_error(
                &daemon,
                &[
                    "grill",
                    "start",
                    invocation,
                    "--project",
                    "alpha",
                    "--question",
                    "A different question",
                    "--idempotency-key",
                    id
                ]
            ),
            "BINDING_CONFLICT"
        );
    }
}

#[test]
fn recall_on_a_fresh_index_explains_how_to_retry() {
    let mut daemon = Daemon::new();
    daemon.configure(&format!("[access]\nread_roots=[{:?}]\n", daemon.root));
    daemon.start();
    let action = json!({"action":"recall","project":"alpha","query":"format"});
    let event = native_decision(&daemon, "pi", &action);
    let mut read = native(&daemon, "pi", event.clone());
    if read["data"]["resume_command"].is_array() {
        extraction_tests::finished(&daemon, read["data"]["job_id"].as_str().unwrap());
        read = native(&daemon, "pi", event);
    }
    assert_eq!(read["data"]["error"], "INDEX_NOT_READY", "{read}");
    assert_eq!(
        read["data"]["message"],
        akasha_otsuge::ipc::INDEX_NOT_READY_HELP
    );
    let output = daemon
        .command()
        .args([
            "decision",
            "recall",
            "format",
            "--project",
            "alpha",
            "--idempotency-key",
            "new-search",
        ])
        .output()
        .unwrap();
    let failed: Value = serde_json::from_slice(&output.stderr).unwrap();
    assert!(!output.status.success());
    assert_eq!(failed["error"]["code"], "INDEX_NOT_READY");
    assert_eq!(failed["error"]["message"], read["data"]["message"]);
}

fn command_error(daemon: &Daemon, args: &[&str]) -> String {
    let result = daemon.command().args(args).output().unwrap();
    assert!(!result.status.success(), "{args:?}");
    serde_json::from_slice::<Value>(&result.stderr).unwrap()["error"]["code"]
        .as_str()
        .unwrap()
        .into()
}

#[test]
fn a_persisted_consult_binding_cannot_authorize_a_current_turn_action() {
    let mut daemon = Daemon::new();
    daemon.configure(&format!("[access]\nread_roots=[{:?}]\n", daemon.root));
    daemon.start();
    let mut event = current_event(&daemon, "pi", ["Original", "source"]);
    let path = daemon.root.join("pi.jsonl");
    let native_rows = std::fs::read_to_string(&path)
        .unwrap()
        .replace("akasha_current_turn", "akasha_consult");
    std::fs::write(path, native_rows).unwrap();
    event["op"] = json!("bind");
    let result = native(&daemon, "pi", event);
    let id = result["data"]["invocation_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{result}"));
    assert!(id.starts_with("pi/"));
    assert_eq!(
        command_error(
            &daemon,
            &["grill", "start", id, "--idempotency-key", "legacy-action"]
        ),
        "BINDING_UNAVAILABLE"
    );
}

#[test]
fn consult_job_original_keeps_the_four_registered_native_anchors() {
    for host in ["pi", "codex", "claude", "hermes"] {
        let mut daemon = Daemon::new();
        daemon.configure(&format!("[access]\nread_roots=[{:?}]\n", daemon.root));
        daemon.start();
        let mut event = current_event(&daemon, host, ["先读这段。\n第二行", "  café  "]);
        let path = daemon.root.join(format!("{host}.jsonl"));
        let native_call = std::fs::read_to_string(&path)
            .unwrap()
            .replace("akasha_current_turn", "akasha_consult")
            .replace(
                "mcp__akasha-otsuge__current_turn",
                "mcp__akasha-otsuge__consult",
            )
            .replace("akasha-otsuge current-turn", "akasha-otsuge consult");
        std::fs::write(path, native_call).unwrap();
        event["op"] = json!("consult");
        event["args"] = json!({});
        let response = native(&daemon, host, event);
        let data = &response["data"];
        let id = data["job_id"]
            .as_str()
            .or_else(|| data["id"].as_str())
            .unwrap_or_else(|| panic!("{host}: {response}"));
        let original = daemon.cli(&["consult", "user-message", id]);
        assert_eq!(original["data"]["text"], TEXT, "{host}: {original}");
        assert_eq!(original["data"]["job_id"], id);
        assert_eq!(original["data"]["sources"][0]["end"], TEXT.len());
    }
}

#[test]
fn resolved_grill_question_correction_keeps_sibling_roles_in_scope() {
    let (daemon, plan) = super::grill_tests::fixture_with_source(
        "max_rounds=1\n[review]\nmode='automatic'",
        super::review_tests::tool_original,
    );
    std::fs::write(daemon.root.join("scenario"), "grill_resolved").unwrap();
    let file = daemon.root.join("plan.json");
    std::fs::write(&file, serde_json::to_vec(&plan).unwrap()).unwrap();
    daemon.cli(&[
        "grill",
        "run",
        file.to_str().unwrap(),
        "--idempotency-key",
        "discussion",
    ]);
    let answers = daemon.cli(&["grill", "answers", "discussion"]);
    let job = daemon.cli(&["job", "show", "discussion"])["data"].clone();
    assert_eq!(job["result"]["stop_reason"], "resolved", "{job}");
    let refs = job["result"]["candidates"].as_array().unwrap();
    assert_eq!(refs.len(), 4);
    let target = |n: usize| refs[n]["memory_id"].as_str().unwrap();
    let rev = |n: usize| refs[n]["revision"].as_u64().unwrap();
    for n in 0..4 {
        let record = daemon.cli(&["memory", "show", target(n)])["data"]["data"].clone();
        assert_eq!(record["state"], "active", "{record}");
        assert_eq!(
            record["revision"]["memory"]["revision"]["commit_seq"],
            rev(n)
        );
    }
    allow_grill_correction_turn(&daemon);
    let event = current_event(
        &daemon,
        "pi",
        [
            "Use hybrid search for offline reports.",
            "Correct the shared answer to q1.",
        ],
    );
    let captured = native(&daemon, "pi", event);
    let turn = captured["data"]["invocation_id"].as_str().unwrap();
    let receipt = daemon.cli(&[
        "decision",
        "correct",
        turn,
        target(0),
        "--revision",
        &rev(0).to_string(),
        "--claim",
        "Use hybrid search for offline reports.",
        "--idempotency-key",
        "one-role",
    ])["data"]
        .clone();
    assert_eq!(receipt["sync_state"], "succeeded", "{receipt}");
    let recall = daemon.cli(&[
        "decision",
        "recall",
        "offline reports",
        "--project",
        "alpha",
        "--idempotency-key",
        "after-single",
    ]);
    let result = &recall["data"]["result"];
    let selected: Vec<_> = ["items", "rules"]
        .iter()
        .flat_map(|k| result[*k].as_array().unwrap())
        .collect();
    for (n, claim) in [
        (0, "Use hybrid search for offline reports."),
        (2, "Use keyword search for offline reports."),
    ] {
        assert!(
            selected
                .iter()
                .any(|row| row["memory_id"] == target(n) && row["claim"] == claim),
            "{result}"
        );
    }
    eprintln!(
        "resolved automatic q1 retained both roles after single correction; both exact current claims returned by checked recall; unrelated q2 has identical text"
    );
    let original = &answers["data"]["correction_groups"][0];
    assert_eq!(original["targets"].as_array().unwrap().len(), 2);
    for role in ["expert", "reviewer"] {
        let error = command_error(
            &daemon,
            &[
                "grill",
                "choose",
                "discussion",
                "q1",
                role,
                "--reason",
                "test",
                "--idempotency-key",
                role,
            ],
        );
        assert!(matches!(
            error.as_str(),
            "GRILL_CANDIDATE_ALREADY_REVIEWED" | "GRILL_DECISION_ALREADY_ADOPTED"
        ));
    }

    let current = daemon.cli(&["grill", "answers", "discussion"]);
    let group = &current["data"]["correction_groups"][0];
    let projected = daemon.cli(&["grill", "answers", "discussion", "--correction-group", "q1"]);
    assert_eq!(&projected, group);
    assert_eq!(
        command_error(
            &daemon,
            &[
                "grill",
                "answers",
                "discussion",
                "--correction-group",
                "missing"
            ]
        ),
        "GRILL_ANSWER_NOT_FOUND"
    );
    assert_eq!(group["question_id"], "q1");
    assert_eq!(group["targets"][0]["revision"], receipt["revision"]);
    assert_eq!(group["targets"][1]["revision"], rev(2));
    let anchor = receipt["revision"].to_string();
    let group_claim = "Use hybrid search for every offline report.";
    let correct_group = |g: &Value, key: &str| {
        let mut cmd = daemon.command();
        cmd.args([
            "decision",
            "correct",
            turn,
            target(0),
            "--revision",
            &anchor,
            "--claim",
            group_claim,
            "--grill-group",
            &g.to_string(),
            "--idempotency-key",
            key,
        ]);
        let out = cmd.output().unwrap();
        serde_json::from_slice::<Value>(if out.status.success() {
            &out.stdout
        } else {
            &out.stderr
        })
        .unwrap()
    };
    assert_eq!(
        correct_group(original, "stale")["error"]["code"],
        "REVISION_CONFLICT"
    );
    let mut other = group.clone();
    other["targets"][1] = current["data"]["correction_groups"][1]["targets"][1].clone();
    assert_eq!(
        correct_group(&other, "other-question")["error"]["code"],
        "REVISION_CONFLICT"
    );
    let applied = daemon.cli(&[
        "decision",
        "correct",
        turn,
        "--grill-group",
        &projected.to_string(),
        "--claim",
        group_claim,
        "--idempotency-key",
        "group-q1",
    ]);
    let saved = &applied["data"];
    assert_eq!(saved["sync_state"], "succeeded", "{applied}");
    assert_eq!(saved["targets"].as_array().unwrap().len(), 2);
    for n in 0..4 {
        let m = daemon.cli(&["memory", "show", target(n)])["data"]["data"]["revision"]["memory"]
            .clone();
        assert_eq!(
            m["revision"]["commit_seq"],
            if n % 2 == 0 {
                saved["revision"].clone()
            } else {
                json!(rev(n))
            }
        );
        assert_eq!(
            m["record"]["draft"]["claim"],
            if n % 2 == 0 {
                group_claim
            } else {
                "Use keyword search for offline reports."
            }
        );
    }
    let recalled = daemon.cli(&[
        "decision",
        "recall",
        "offline reports",
        "--project",
        "alpha",
        "--idempotency-key",
        "after-group",
    ]);
    let selected: Vec<_> = ["items", "rules"]
        .iter()
        .flat_map(|k| recalled["data"]["result"][*k].as_array().unwrap())
        .collect();
    for n in [0, 2] {
        assert!(selected.iter().any(|r| r["memory_id"] == target(n)
            && r["claim"] == group_claim
            && r["revision"] == saved["revision"]));
        let old = daemon.cli(&["memory", "show", target(n), "--at", &rev(n).to_string()]);
        assert_eq!(
            old["data"]["data"]["revision"]["memory"]["record"]["draft"]["claim"],
            "Use keyword search for offline reports."
        );
    }
    assert_eq!(correct_group(group, "group-q1")["data"], *saved);
    let mut forged = group.clone();
    forged["targets"][1]["claim"] = json!("different");
    assert_eq!(
        correct_group(&forged, "group-q1")["error"]["code"],
        "IDEMPOTENCY_CONFLICT"
    );
    // Even a byte-for-byte copy of a group patch cannot manufacture a group receipt.
    let fresh =
        daemon.cli(&["grill", "answers", "discussion"])["data"]["correction_groups"][0].clone();
    let mut copied = daemon.cli(&["patch", "show", "group-q1"])["data"]["patch"].clone();
    for edit in copied["changes"].as_array_mut().unwrap() {
        edit["expected_revision"] = saved["revision"].clone();
    }
    let raw = daemon.root.join("copied.json");
    std::fs::write(&raw, serde_json::to_vec(&copied).unwrap()).unwrap();
    daemon.cli(&[
        "memory",
        "patch",
        raw.to_str().unwrap(),
        "--idempotency-key",
        "raw-copy",
    ]);
    assert_eq!(
        command_error(
            &daemon,
            &[
                "decision",
                "correct",
                turn,
                "--grill-group",
                &fresh.to_string(),
                "--claim",
                group_claim,
                "--idempotency-key",
                "raw-copy"
            ]
        ),
        "IDEMPOTENCY_CONFLICT"
    );

    daemon.cli(&["access", "revoke"]);
    assert_eq!(
        command_error(
            &daemon,
            &["grill", "answers", "discussion", "--correction-group", "q1"]
        ),
        "READ_DENIED"
    );
    assert_eq!(
        correct_group(group, "group-q1")["error"]["code"],
        "READ_DENIED"
    );
}

fn allow_grill_correction_turn(daemon: &Daemon) {
    let path = daemon.root.join("config.toml");
    let original = std::fs::read_to_string(&path).unwrap();
    let updated = original.replace(
        &format!("read_roots=[{:?}]", daemon.root.join("native-home")),
        &format!("read_roots=[{:?}]", daemon.root),
    );
    assert_ne!(original, updated);
    std::fs::write(path, updated).unwrap();
    daemon.cli(&["config", "reload"]);
}

#[test]
fn resolved_resume_includes_its_existing_working_choice_in_the_bound_correction() {
    replay_resolved_correction(false);
}

#[test]
fn resolved_resume_replays_the_reviewers_explicit_anchor() {
    replay_resolved_correction(true);
}

fn replay_resolved_correction(reviewer: bool) {
    let (mut daemon, plan) = super::grill_tests::fixture_with_source(
        "max_rounds=1\n[review]\nmode='automatic'\n[runtime]\nmax_concurrent_jobs=1",
        super::review_tests::tool_original,
    );
    let path = daemon.root.join("plan.json");
    std::fs::write(&path, serde_json::to_vec(&plan).unwrap()).unwrap();
    daemon.cli(&[
        "grill",
        "run",
        path.to_str().unwrap(),
        "--idempotency-key",
        "parent",
    ]);
    let parent = daemon.cli(&["grill", "answers", "parent"]);
    assert!(
        parent["data"]["correction_groups"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    let chosen = daemon.cli(&[
        "grill",
        "choose",
        "parent",
        "q1",
        "expert",
        "--reason",
        "test a reversible working decision",
        "--idempotency-key",
        "chosen",
    ]);
    assert_eq!(chosen["data"]["authority"], "delegated_approved");
    std::fs::write(daemon.root.join("scenario"), "grill_resolved").unwrap();
    daemon.cli(&["grill", "resume", "parent", "--idempotency-key", "resolved"]);
    let answers = daemon.cli(&["grill", "answers", "resolved"]);
    let group = &answers["data"]["correction_groups"][0];
    let targets = group["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 3, "{group}");
    assert_eq!(targets[2]["role"], "working_choice");
    assert_eq!(targets[2]["memory_id"], chosen["data"]["memory_id"]);
    assert_eq!(targets[2]["revision"], chosen["data"]["revision"]);
    daemon.cli(&["daemon", "stop"]);
    daemon.wait();
    daemon.start();
    assert_eq!(
        daemon.cli(&["grill", "answers", "resolved"])["data"]["correction_groups"][0],
        *group
    );
    allow_grill_correction_turn(&daemon);
    let claim = "Use hybrid search for offline reports.";
    let mut action = json!({"action":"correct","claim":claim,"grill_group":group});
    if reviewer {
        assert_eq!(targets[1]["role"], "reviewer");
        action["memory_id"] = targets[1]["memory_id"].clone();
        action["revision"] = targets[1]["revision"].clone();
    }
    let event = native_decision_with_text(
        &daemon,
        "pi",
        &action,
        [
            claim,
            "Apply this to the shared recommendations and the working choice.",
        ],
    );
    let mut forged = event.clone();
    forged["action"]["grill_group"]["targets"]
        .as_array_mut()
        .unwrap()
        .pop();
    assert_eq!(
        native(&daemon, "pi", forged)["error"]["code"],
        "BINDING_CONFLICT"
    );
    if reviewer {
        super::grill_tests::hold_expert(&daemon, "hold-sync", &plan);
    }
    let applied = native(&daemon, "pi", event);
    let receipt = &applied["data"];
    let turn = receipt["invocation_id"]
        .as_str()
        .unwrap_or_else(|| panic!("{applied}"));
    let key = receipt["patch_id"].as_str().unwrap();
    let final_receipt = if reviewer {
        assert_eq!(receipt["memory_id"], targets[1]["memory_id"]);
        assert_eq!(receipt["sync_pending"], true, "{receipt}");
        let id = receipt["sync_job_id"].as_str().unwrap();
        assert_eq!(
            receipt["resume_command"],
            json!(["akasha-otsuge", "job", "show", id])
        );
        let poll: Vec<_> = receipt["resume_command"].as_array().unwrap()[1..]
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(daemon.cli(&poll)["data"]["state"], "queued");
        for job in [id, "hold-sync"] {
            daemon.cli(&["job", "cancel", job]);
            assert_eq!(
                extraction_tests::finished(&daemon, job)["state"],
                "cancelled"
            );
        }
        let args: Vec<_> = receipt["replay_command"].as_array().unwrap()[1..]
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        let retried = daemon.cli(&args);
        assert_eq!(retried["data"]["memory_id"], targets[1]["memory_id"]);
        assert_ne!(retried["data"]["sync_job_id"], id);
        retried
    } else {
        daemon.cli(&[
            "decision",
            "correct",
            turn,
            "--grill-group",
            &group.to_string(),
            "--claim",
            claim,
            "--idempotency-key",
            key,
        ])
    };
    assert_eq!(final_receipt["data"]["patch_id"], receipt["patch_id"]);
    assert_eq!(final_receipt["data"]["grill_job_id"], "resolved");
    let check = json!({"op":"decision_correction_check","invocation_id":turn,
        "patch_id":key,"grill_job_id":"resolved"});
    for unrelated in [Value::Null, json!("parent")] {
        let mut mismatch = check.clone();
        mismatch["grill_job_id"] = unrelated;
        let refused = crate::notifier_tests::rpc(&daemon, mismatch);
        assert_eq!(refused["error"]["code"], "BINDING_CONFLICT");
        assert!(refused.get("data").is_none());
    }
    assert_eq!(
        crate::notifier_tests::rpc(&daemon, check.clone())["data"],
        true
    );
    let home = daemon.root.join("native-home");
    let offline = daemon.root.join("offline");
    std::fs::rename(&home, &offline).unwrap();
    let refused = crate::notifier_tests::rpc(&daemon, check);
    assert_eq!(refused["error"]["code"], "READ_DENIED");
    assert!(refused.get("data").is_none());
    std::fs::rename(offline, home).unwrap();
    assert_eq!(final_receipt["data"]["revision"], receipt["revision"]);
    assert_eq!(final_receipt["data"]["sync_state"], "succeeded");
    assert_eq!(
        final_receipt["data"]["targets"].as_array().unwrap().len(),
        3
    );
    let recall = daemon.cli(&[
        "decision",
        "recall",
        "offline reports",
        "--project",
        "alpha",
        "--idempotency-key",
        "three-updated",
    ]);
    let rows: Vec<_> = ["items", "rules"]
        .iter()
        .flat_map(|k| recall["data"]["result"][*k].as_array().unwrap())
        .collect();
    for t in targets {
        assert!(
            rows.iter().any(|r| r["memory_id"] == t["memory_id"]
                && r["claim"] == claim
                && r["revision"] == receipt["revision"]),
            "{recall}"
        );
    }
    let fresh =
        daemon.cli(&["grill", "answers", "resolved"])["data"]["correction_groups"][0].clone();
    let config = daemon.root.join("config.toml");
    let updated = std::fs::read_to_string(&config)
        .unwrap()
        .replace("mode='automatic'", "mode='manual'");
    std::fs::write(config, updated).unwrap();
    daemon.cli(&["config", "reload"]);
    let current = native(
        &daemon,
        "hermes",
        current_event(
            &daemon,
            "hermes",
            ["Propose another correction.", "Keep it in review."],
        ),
    );
    let manual = daemon.cli(&[
        "decision",
        "correct",
        current["data"]["invocation_id"].as_str().unwrap(),
        "--grill-group",
        &fresh.to_string(),
        "--claim",
        "Review the offline reports before changing search.",
        "--idempotency-key",
        "manual-group",
    ]);
    assert!(
        manual["data"]["targets"]
            .as_array()
            .unwrap()
            .iter()
            .all(|t| t["authority"] == "candidate" && t["lifecycle"] == "candidate")
    );
    let after = daemon.cli(&["grill", "answers", "resolved"]);
    assert!(
        after["data"]["correction_groups"]
            .as_array()
            .unwrap()
            .iter()
            .all(|g| g["question_id"] != "q1")
    );
    for t in targets {
        let shown = daemon.cli(&["memory", "show", t["memory_id"].as_str().unwrap()]);
        assert_eq!(
            shown["data"]["data"]["revision"]["memory"]["revision"]["commit_seq"],
            receipt["revision"]
        );
    }
    eprintln!(
        "resolved resume attested two role decisions and the parent's working choice; exact native caller accepted three updated checked-recall rows; manual policy retained all three previous adoptions"
    );
}
