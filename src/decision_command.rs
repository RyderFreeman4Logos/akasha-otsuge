use super::*;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) async fn finish(
    socket: &std::path::Path,
    command: &[&str],
    mut response: Value,
    timeout: Duration,
) -> Result<(Value, u8)> {
    let outcome = |reply: Value| {
        let exit = response_exit_code(&reply);
        Ok((reply, exit))
    };
    let resume = matches!(command, ["decision", "result", _]);
    if response.get("error").is_some() {
        if resume && response.get("data").is_some() {
            return Err(Error("PROTOCOL_INVALID"));
        }
        return outcome(response);
    }
    let (id_field, checked, grill) = match command {
        ["decision", "recall" | "result", ..] => ("id", true, false),
        ["decision", "correct", ..] => ("sync_job_id", false, false),
        ["grill", "answers", ..] => ("job_id", false, true),
        _ => return outcome(response),
    };
    if id_field == "sync_job_id" && response["data"].get("sync_error").is_some() {
        response["error"] = json!({"code":response["data"]["sync_error"]});
        return outcome(response);
    }
    let id = response["data"][id_field]
        .as_str()
        .ok_or(Error("PROTOCOL_INVALID"))?
        .to_owned();
    if resume && id != command[2] {
        return Err(Error("PROTOCOL_INVALID"));
    }
    let follow = |kind: &'static str, command| async move {
        let now = ipc::now_ms()?;
        ipc::call(
            socket,
            &Request {
                protocol_version: ipc::VERSION,
                request_id: format!("{kind}/{}/{now}", std::process::id()),
                deadline_ms: Some(now + ipc::TRANSPORT_TIMEOUT.as_millis() as u64),
                command,
            },
        )
        .await
    };
    let poll = || {
        let id = id.clone();
        follow(
            "follow",
            if grill {
                Command::GrillAnswers { job_id: id }
            } else {
                Command::JobShow {
                    id,
                    check_selected: checked,
                }
            },
        )
    };
    // Only GrillAnswers and a checked JobShow can satisfy the first read.
    // Recall admission needs a checked JobShow even for a completed job.
    let read = if (grill || resume)
        && matches!(
            response["data"]["state"].as_str(),
            Some("succeeded" | "failed" | "cancelled")
        ) {
        if grill {
            Ok(response.take())
        } else {
            let mut reply = json!({});
            reply["data"] = response["data"].take();
            Ok(reply)
        }
    } else {
        if checked || grill {
            response["data"] = json!({"job_id":id});
        }
        ipc::wait_job(timeout, poll).await
    };
    let code = match &read {
        Ok(reply) => reply["error"]["code"].as_str(),
        Err(error) => Some(error.0),
    };
    if code.is_some_and(|code| code.ends_with("_DENIED") || code == "AUTH_REQUIRED") {
        return read.and_then(outcome);
    }
    if id_field == "sync_job_id" {
        // Sync is owner-scoped. Its read grant cannot vouch for the original turn.
        let ["decision", "correct", invocation, ..] = command else {
            return Err(Error("INVALID_ARGUMENT"));
        };
        let patch_id = response["data"]["patch_id"]
            .as_str()
            .ok_or(Error("PROTOCOL_INVALID"))?;
        let check = follow(
            "correction-check",
            Command::DecisionCorrectionCheck {
                invocation_id: (*invocation).into(),
                patch_id: patch_id.into(),
                grill_job_id: response["data"]["grill_job_id"].as_str().map(str::to_owned),
            },
        )
        .await?;
        if check.get("error").is_some() {
            return outcome(check);
        }
        if check["data"] != true {
            return Err(Error("PROTOCOL_INVALID"));
        }
        ipc::update_correction_sync(&mut response["data"], read);
        if let Some(code) = response["data"].get("sync_error") {
            response["error"] = json!({"code":code});
        }
        return outcome(response);
    }
    let read = match read {
        Ok(read) => read,
        Err(error) => {
            response["error"] = error.value();
            return Ok((response, error.exit_code()));
        }
    };
    if read["data"]["state"].is_null() {
        response["error"] = read
            .get("error")
            .cloned()
            .ok_or(Error("PROTOCOL_INVALID"))?;
        return outcome(response);
    }
    let job = &read["data"];
    let state = job["state"].as_str().ok_or(Error("PROTOCOL_INVALID"))?;
    if grill {
        response = read.clone();
    } else if checked {
        if resume && job["id"] != id {
            return Err(Error("PROTOCOL_INVALID"));
        }
        response["data"] = json!({"job_id":id,"state":state});
        if state == "succeeded" {
            response["data"]["result"] = ipc::checked_decision_result(&job["result"])?;
        }
    }
    if let Some(error) = read.get("error") {
        response["error"] = error.clone();
    } else if matches!(state, "failed" | "cancelled") {
        response["error"] = json!({"code":job["error"].as_str().unwrap_or("JOB_FAILED")});
        if checked && response["error"]["code"] == "INDEX_NOT_READY" {
            response["error"]["message"] = json!(ipc::INDEX_NOT_READY_HELP);
        }
    }
    if let ["grill", "answers", job, "--correction-group", question] = command
        && response.get("error").is_none()
    {
        return Ok((
            select_correction_group(&response["data"], job, question)?,
            0,
        ));
    }
    outcome(response)
}

fn select_correction_group(data: &Value, job: &str, question: &str) -> Result<Value> {
    let groups = data["correction_groups"]
        .as_array()
        .ok_or(Error("PROTOCOL_INVALID"))?;
    let mut matches = groups.iter().filter(|g| g["question_id"] == question);
    let value = matches.next().ok_or(Error("GRILL_ANSWER_NOT_FOUND"))?;
    let group: akasha_otsuge::grill::CorrectionGroup =
        serde_json::from_value(value.clone()).map_err(|_| Error("PROTOCOL_INVALID"))?;
    if matches.next().is_some() || group.job_id != job || !(2..=3).contains(&group.targets.len()) {
        return Err(Error("PROTOCOL_INVALID"));
    }
    if serde_json::to_value(group)? != *value {
        return Err(Error("PROTOCOL_INVALID"));
    }
    Ok(value.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn completed_grill_projects_the_authorized_reply_without_reopening_the_socket() {
        let group = json!({"job_id":"job","question_id":"q","targets":[
            {"role":"expert","memory_id":"a","revision":1,"claim":"x"},
            {"role":"reviewer","memory_id":"b","revision":2,"claim":"y"}
        ]});
        let socket = std::path::Path::new("/dev/null/missing.sock");
        let command = ["grill", "answers", "job", "--correction-group", "q"];
        let ready =
            json!({"data":{"state":"succeeded","job_id":"job","correction_groups":[group]}});
        assert_eq!(
            finish(socket, &command, ready, Duration::ZERO)
                .await
                .unwrap(),
            (group, 0)
        );
        let failed = json!({"data":{"state":"failed","job_id":"job","error":"LEASE_LOST"}});
        let (reply, exit) = finish(socket, &command, failed, Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(exit, 1);
        assert_eq!(reply["error"]["code"], "LEASE_LOST");
    }

    #[test]
    fn projection_rejects_malformed_or_duplicate_groups() {
        let target = json!({"role":"expert","memory_id":"m","revision":1,"claim":"x"});
        let group = json!({"job_id":"job","question_id":"q","targets":[target,target]});
        for invalid in [
            json!([group, group]),
            json!([{"job_id":"job","question_id":"q","targets":{}}]),
            json!([{"job_id":"job","question_id":"q","targets":[["expert","m",1,"x"],target]}]),
        ] {
            assert_eq!(
                select_correction_group(&json!({"correction_groups":invalid}), "job", "q")
                    .unwrap_err()
                    .0,
                "PROTOCOL_INVALID"
            );
        }
    }

    #[test]
    fn busy_exit_distinguishes_admission_from_a_terminal_job() {
        let busy = json!({"code":"RESOURCE_BUSY"});
        assert_eq!(response_exit_code(&json!({"error":busy})), 4);
        assert_eq!(
            response_exit_code(&json!({"data":{"sync_state":"not_queued"},"error":busy})),
            4
        );
        for field in ["state", "sync_state"] {
            for state in ["failed", "cancelled"] {
                assert_eq!(
                    response_exit_code(&json!({"data":{(field):state},"error":busy})),
                    1
                );
            }
        }
    }

    #[tokio::test]
    async fn decision_result_projects_a_checked_job_without_another_read() {
        let socket = std::path::Path::new("/dev/null/missing.sock");
        let command = ["decision", "result", "search"];
        let mut ready = json!({"request_id":"request","data":{
            "id":"search","state":"succeeded","retrieval_plan":{"query":"private"},
            "result":{"retrieval_mode":"checked_selection","checked_at_seq":12,
                "output":r#"{"items":[],"rules":[],"status":"no_hit","query":"private"}"#}
        }});
        let compact = ipc::checked_decision_result(&ready["data"]["result"]).unwrap();
        let (reply, exit) = finish(socket, &command, ready.clone(), Duration::ZERO)
            .await
            .unwrap();
        assert_eq!(exit, 0);
        assert_eq!(
            reply,
            json!({"request_id":"request","data":{
                "job_id":"search","state":"succeeded","result":compact
            }})
        );
        ready["data"]["result"]["retrieval_mode"] = json!("receipt_replay");
        assert_eq!(
            finish(socket, &command, ready, Duration::ZERO)
                .await
                .unwrap_err()
                .0,
            "PROTOCOL_INVALID"
        );
    }

    #[tokio::test]
    async fn decision_result_keeps_raw_jobs_out_of_errors() {
        for (state, code) in [
            ("running", "WAIT_TIMEOUT"),
            ("failed", "INDEX_NOT_READY"),
            ("cancelled", "CANCELLED"),
        ] {
            let (reply, exit) = finish(
                std::path::Path::new("/dev/null/missing.sock"),
                &["decision", "result", "search"],
                json!({"data":{"id":"search","state":state,"error":code,"result":"private","retrieval_plan":{"query":"private"}}}),
                Duration::ZERO,
            ).await.unwrap();
            assert_eq!(exit, 1);
            assert_eq!(reply["error"]["code"], code);
            assert_eq!(reply["data"]["job_id"], "search");
            assert!(!reply.to_string().contains("private"));
        }
    }

    #[tokio::test]
    async fn recall_keeps_the_admitted_id_if_the_daemon_disconnects() {
        let (response, exit) = finish(
            std::path::Path::new("/dev/null/missing.sock"),
            &["decision", "recall"],
            json!({"data":{"id":"already-admitted"}}),
            Duration::from_secs(1),
        )
        .await
        .unwrap();
        assert_eq!(exit, Error("DAEMON_UNAVAILABLE").exit_code());
        assert_eq!(response["data"], json!({"job_id":"already-admitted"}));
        assert_eq!(response["error"]["code"], "DAEMON_UNAVAILABLE");
    }

    #[test]
    fn correction_follow_errors_preserve_the_receipt_and_last_known_state() {
        for (read, code) in [
            (Err(Error("IO_ERROR")), "IO_ERROR"),
            (
                Ok(json!({"error":{"code":"JOB_NOT_FOUND"}})),
                "JOB_NOT_FOUND",
            ),
            (Ok(json!({"data":{}})), "PROTOCOL_INVALID"),
        ] {
            let mut receipt = json!({"revision":12,"sync_state":"queued"});
            ipc::update_correction_sync(&mut receipt, read);
            assert_eq!(
                receipt,
                json!({"revision":12,"sync_state":"queued","sync_error":code})
            );
        }
    }

    #[test]
    fn active_recall_requires_checked_selection_even_for_a_cached_job() {
        let mut result = json!({"retrieval_mode":"receipt_replay","checked_at_seq":12,
            "output":r#"{"items":[{"memory":{"revision":{"key":{"id":"d"},"commit_seq":8},"record":{"draft":{"claim":"Use TSV"}}}}],"rules":[],"status":"complete"}"#});
        assert!(ipc::checked_decision_result(&result).is_err());
        result["retrieval_mode"] = json!("checked_selection");
        assert_eq!(
            ipc::checked_decision_result(&result).unwrap()["items"][0]["revision"],
            8
        );
        result["checked_at_seq"] = Value::Null;
        assert!(ipc::checked_decision_result(&result).is_err());
    }
}
