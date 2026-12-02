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
    if checked {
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
    if id_field == "sync_job_id" {
        if let Ok(reply) = &read
            && matches!(
                reply["error"]["code"].as_str(),
                Some("READ_DENIED" | "SCOPE_DENIED")
            )
        {
            return Ok(reply.clone());
        }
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
            response["data"]["result"] = checked_result(&job["result"])?;
        }
    }
    if let Some(error) = read.get("error") {
        response["error"] = error.clone();
    } else if matches!(state, "failed" | "cancelled") {
        response["error"] = json!({"code":job["error"].as_str().unwrap_or("JOB_FAILED")});
    }
    Ok(response)
}

fn checked_result(result: &Value) -> Result<Value> {
    if result["retrieval_mode"] != "checked_selection" || !result["checked_at_seq"].is_u64() {
        return Err(Error("PROTOCOL_INVALID"));
    }
    let output: Value =
        serde_json::from_str(result["output"].as_str().ok_or(Error("PROTOCOL_INVALID"))?)?;
    let selections = |name: &str| -> Result<Vec<Value>> {
        output[name].as_array().ok_or(Error("PROTOCOL_INVALID"))?.iter().map(|item| {
            let memory = &item["memory"];
            let record = &memory["record"];
            let draft = &record["draft"];
            let revision = memory["revision"]["commit_seq"].as_u64().ok_or(Error("PROTOCOL_INVALID"))?;
            let id = memory["revision"]["key"]["id"].as_str().ok_or(Error("PROTOCOL_INVALID"))?;
            Ok(json!({"memory_id":id,"revision":revision,"kind":draft["kind"],"claim":draft["claim"],
                "authority":record["authority"],"lifecycle":record["lifecycle"],"origin":record["provenance"]["origin"],
                "previous_revision":memory["previous"],"source_spans":draft["source_spans"],
                "conditions":draft["conditions"],"assumptions":draft["assumptions"],
                "scope":draft["scope"],"valid_from_ms":draft["valid_from_ms"],"valid_until_ms":draft["valid_until_ms"]}))
        }).collect()
    };
    Ok(
        json!({"receipt_id":result["receipt_id"],"checked_at_seq":result["checked_at_seq"],
        "search_read_seq":result["search_read_seq"],"status":output["status"],"coverage":output["coverage"],
        "items":selections("items")?,"rules":selections("rules")?}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert!(checked_result(&result).is_err());
        result["retrieval_mode"] = json!("checked_selection");
        assert_eq!(checked_result(&result).unwrap()["items"][0]["revision"], 8);
        result["checked_at_seq"] = Value::Null;
        assert!(checked_result(&result).is_err());
    }
}
