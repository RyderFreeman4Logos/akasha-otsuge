use super::*;
use serde_json::{Value, json};
use std::time::Duration;
use tokio::time::Instant;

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
    let id = response["data"][id_field]
        .as_str()
        .ok_or(Error("PROTOCOL_INVALID"))?
        .to_owned();
    if checked {
        response["data"] = json!({"job_id":id});
    }
    let deadline = Instant::now() + timeout;
    let mut delay = Duration::from_millis(100);
    loop {
        let now = ipc::now_ms()?;
        let read = ipc::call(
            socket,
            &Request {
                protocol_version: ipc::VERSION,
                request_id: format!("follow/{}/{now}", std::process::id()),
                deadline_ms: Some(now + ipc::TRANSPORT_TIMEOUT.as_millis() as u64),
                command: if grill {
                    Command::GrillAnswers { job_id: id.clone() }
                } else {
                    Command::JobShow {
                        id: id.clone(),
                        check_selected: checked,
                    }
                },
            },
        )
        .await?;
        if let Some(error) = read.get("error") {
            response["error"] = error.clone();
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
        } else {
            response["data"]["sync_state"] = json!(state);
        }
        match state {
            "succeeded" => return Ok(response),
            "failed" | "cancelled" => {
                response["error"] = json!({"code": job["error"].as_str().unwrap_or("JOB_FAILED")});
                return Ok(response);
            }
            "queued" | "running" => (),
            _ => return Err(Error("PROTOCOL_INVALID")),
        }
        if Instant::now() >= deadline {
            response["error"] = json!({"code":"WAIT_TIMEOUT"});
            return Ok(response);
        }
        tokio::time::sleep_until(deadline.min(Instant::now() + delay)).await;
        delay = (delay * 2).min(Duration::from_secs(2));
    }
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
                "authority":record["authority"],"conditions":draft["conditions"],"assumptions":draft["assumptions"],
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
