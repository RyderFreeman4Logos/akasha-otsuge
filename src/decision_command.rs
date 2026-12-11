use super::*;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) fn parse_correction_group(input: &str) -> Result<akasha_otsuge::grill::CorrectionGroup> {
    // Serde also accepts positional arrays for structs; the CLI accepts JSON objects.
    if !input.trim_start().starts_with('{') {
        return Err(Error("INVALID_ARGUMENT"));
    }
    if let Ok(group) = serde_json::from_str(input) {
        return Ok(group);
    }
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Reply {
        schema_version: u32,
        request_id: String,
        sequence: u64,
        data: akasha_otsuge::grill::CorrectionGroup,
    }
    let reply: Reply = serde_json::from_str(input).map_err(|_| Error("INVALID_ARGUMENT"))?;
    if reply.schema_version != ipc::VERSION || reply.sequence != 1 || reply.request_id.is_empty() {
        return Err(Error("INVALID_ARGUMENT"));
    }
    Ok(reply.data)
}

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
    if response.get("error").is_some() {
        return outcome(response);
    }
    let (id_field, checked, grill) = match command {
        ["decision", "recall", ..] => ("id", true, false),
        ["decision", "correct", ..] => ("sync_job_id", false, false),
        ["grill", "answers", ..] => ("job_id", false, true),
        _ => return outcome(response),
    };
    if response["data"].get("sync_error").is_some() {
        response["error"] = json!({"code":response["data"]["sync_error"]});
        return outcome(response);
    }
    let id = response["data"][id_field]
        .as_str()
        .ok_or(Error("PROTOCOL_INVALID"))?
        .to_owned();
    if checked || grill {
        response["data"] = json!({"job_id":id});
    }
    let read = ipc::wait_job(timeout, || {
        let id = id.clone();
        async move {
            let now = ipc::now_ms()?;
            ipc::call(
                socket,
                &Request {
                    protocol_version: ipc::VERSION,
                    request_id: format!("follow/{}/{now}", std::process::id()),
                    deadline_ms: Some(now + ipc::TRANSPORT_TIMEOUT.as_millis() as u64),
                    command: if grill {
                        Command::GrillAnswers { job_id: id }
                    } else {
                        Command::JobShow {
                            id,
                            check_selected: checked,
                        }
                    },
                },
            )
            .await
        }
    })
    .await;
    let code = match &read {
        Ok(reply) => reply["error"]["code"].as_str(),
        Err(error) => Some(error.0),
    };
    if code.is_some_and(|code| code.ends_with("_DENIED") || code == "AUTH_REQUIRED") {
        return read.and_then(outcome);
    }
    if id_field == "sync_job_id" {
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
        response["data"] = select_correction_group(&response["data"], job, question)?;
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
    Ok(serde_json::to_value(group)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn malformed_reply_cannot_be_used_as_a_correction_group() {
        let group = json!({"job_id":"job","question_id":"q","targets":[]});
        let mut reply =
            json!({"schema_version":ipc::VERSION,"request_id":"read","sequence":1,"data":group});
        assert!(parse_correction_group(&reply.to_string()).is_ok());
        assert!(
            parse_correction_group(&json!([ipc::VERSION, "read", 1, group]).to_string()).is_err()
        );
        assert!(
            select_correction_group(
                &json!({"correction_groups":[{"job_id":"job","question_id":"q","targets":{}}]}),
                "job",
                "q"
            )
            .is_err()
        );
        reply["error"] = json!({"code":"READ_DENIED"});
        assert!(parse_correction_group(&reply.to_string()).is_err());
        assert!(
            parse_correction_group(r#"{"job_id":"a","job_id":"b","question_id":"q","targets":[]}"#)
                .is_err()
        );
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
