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
    daemon.configure(&format!(
        "[access]\nread_roots=[{:?}]\n[review]\nmode='automatic'\n",
        daemon.root
    ));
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
    let corrected = daemon.cli(&args)["data"].clone();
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
    daemon.cli(&["access", "revoke"]);
    let denied = daemon.command().args(args).output().unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&denied.stderr).unwrap()["error"]["code"],
        "READ_DENIED"
    );
}
