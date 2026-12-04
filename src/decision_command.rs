use super::*;
use serde_json::{Value, json};
use std::time::Duration;

pub(super) async fn finish(
    socket: &std::path::Path,
    command: &[&str],
    mut response: Value,
    timeout: Duration,
) -> Result<Value> {
    if response.get("error").is_some() {
        return Ok(response);
    }
    let (id_field, checked, grill) = match command {
        ["decision", "recall", ..] => ("id", true, false),
        ["decision", "correct", ..] => ("sync_job_id", false, false),
        ["grill", "answers", ..] => ("job_id", false, true),
        _ => return Ok(response),
    };
    if response["data"].get("sync_error").is_some() {
        response["error"] = json!({"code":response["data"]["sync_error"]});
        return Ok(response);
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
    if let Ok(reply) = &read
        && matches!(
            reply["error"]["code"].as_str(),
            Some("READ_DENIED" | "SCOPE_DENIED")
        )
    {
        return Ok(reply.clone());
    }
    if id_field == "sync_job_id" {
        ipc::update_correction_sync(&mut response["data"], read);
        if let Some(code) = response["data"].get("sync_error") {
            response["error"] = json!({"code":code});
        }
        return Ok(response);
    }
    let read = read?;
    if read["data"]["state"].is_null() {
        response["error"] = read
            .get("error")
            .cloned()
            .ok_or(Error("PROTOCOL_INVALID"))?;
        return Ok(response);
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
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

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
