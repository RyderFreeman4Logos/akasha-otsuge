use super::*;
use crate::domain::{OriginalRange, ReadResult, RecallReceipt};

fn add_if_fits(body: &mut Value, key: &str, command: String, limit: usize) {
    body[key] = json!(command);
    if body.to_string().chars().count() > limit {
        body.as_object_mut()
            .expect("public Consult object")
            .remove(key);
    }
}

pub(super) fn compact_result(
    mut full: Value,
    mut handle: Value,
    id: &str,
    gaps: &[String],
    original_count: Option<usize>,
    limit: usize,
) -> String {
    let minimum = handle.clone();
    handle["gaps"] = json!(gaps);
    if handle.to_string().chars().count() > limit {
        handle = minimum;
    }
    if let Some(count) = original_count {
        // Keep every qualification in the full result, including future fields.
        full.as_object_mut()
            .expect("public Consult object")
            .remove("evidence");
        full["status"] = json!("incomplete");
        full["receipt_id"] = handle["receipt_id"].clone();
        full["detail_receipt_id"] = handle["detail_receipt_id"].clone();
        full["gaps"] = json!(gaps);
        full["available_original_count"] = json!(count);
        if full.to_string().chars().count() <= limit {
            handle = full;
            add_if_fits(
                &mut handle,
                "read_first_original",
                format!("akasha-otsuge consult original {id} 0"),
                limit,
            );
        }
    }
    add_if_fits(
        &mut handle,
        "read_answer_fields",
        format!("akasha-otsuge consult show {id} --answer-fields"),
        limit,
    );
    handle.to_string()
}

#[cfg(test)]
#[test]
fn the_smallest_scoped_handle_still_fits_its_exact_budget() {
    let bare = json!({"status":"incomplete","job_id":"j","receipt_id":"r","scope":{"user":"测试"},
                      "gaps":["result_budget"],"detail_receipt_id":"r/full"});
    let limit = bare.to_string().chars().count();
    let full = json!({"answer":"x".repeat(limit),"evidence":[]});
    let output = compact_result(
        full,
        bare.clone(),
        "j",
        &["other_gap".into(), "result_budget".into()],
        Some(12),
        limit,
    );
    assert_eq!(output, bare.to_string());
}

impl Service {
    pub(super) fn consult_job(&self, id: &str) -> Result<Job> {
        let (_, job) = self.job(id)?;
        if job.consult_plan.is_none() {
            return Err(Error("INVALID_ARGUMENT"));
        }
        self.authorize_job(&job)?;
        Ok(job)
    }

    async fn read_consult_receipt(
        &self,
        job: &Job,
        full: bool,
    ) -> Result<ReadResult<RecallReceipt>> {
        if job.state != "succeeded" {
            return Err(Error("RESULT_UNAVAILABLE"));
        }
        let trace = job.result.as_ref().ok_or(Error("JOB_CORRUPT"))?;
        self.authorize_consult_result(trace)?;
        let receipt = if full && !trace["detail_receipt_id"].is_null() {
            &trace["detail_receipt_id"]
        } else {
            &trace["receipt_id"]
        }
        .as_str()
        .ok_or(Error("JOB_CORRUPT"))?;
        Ok(Domain::new(&self.storage)
            .recall_receipt(&self.job_read_context(job)?, receipt)
            .await?)
    }

    pub(in crate::daemon) async fn show_consult(
        &self,
        id: &str,
        answer_fields: bool,
    ) -> Result<Value> {
        let _guard = self.admission.lock().await;
        let job = self.consult_job(id)?;
        if answer_fields && job.state != "succeeded" {
            return Err(Error("RESULT_UNAVAILABLE"));
        }
        if !job.terminal() {
            return Ok(json!({"status":"pending","job_id":id,"receipt_id":null}));
        }
        if job.state != "succeeded" {
            let code = job.error.as_deref().ok_or(Error("JOB_CORRUPT"))?;
            let mut result =
                json!({"status":"error","job_id":id,"receipt_id":null,"error":{"code":code}});
            if job.state == "failed"
                && matches!(
                    code,
                    "PROTOCOL_INVALID" | "RUNNER_FAILED" | "RUNNER_INCOMPLETE" | "RUNNER_TIMEOUT"
                )
            {
                result["search_fallback"] = json!({
                    "instructions":"From an authorized shell on the same daemon, search active memories with a scope file limited to the original task. Choose a fresh key and read the returned search job ID.",
                    "search":"akasha-otsuge search QUERY --scope /absolute/scope.json --idempotency-key NEW_ID",
                    "read_result":"akasha-otsuge job show SEARCH_JOB_ID"
                });
            }
            return Ok(result);
        }
        let receipt = self.read_consult_receipt(&job, answer_fields).await?;
        let context = self.job_read_context(&job)?;
        let domain = Domain::new(&self.storage);
        let now = i64::try_from(ipc::now_ms()?).map_err(|_| Error("CLOCK_INVALID"))?;
        for reference in &receipt.data.record.selected {
            let crate::domain::MemoryState::Active(current) =
                domain.get(&context, &reference.key.id, None).await?.data
            else {
                return Err(Error("STALE_RECALL"));
            };
            if current.memory.revision != *reference || !current.memory.record.draft.valid_at(now) {
                return Err(Error("STALE_RECALL"));
            }
        }
        for proposal in &receipt.data.record.proposals {
            domain
                .current_candidate(&context, &receipt.data.record.scope, proposal)
                .await?;
        }
        let mut result: Value = serde_json::from_str(&receipt.data.output)?;
        if answer_fields {
            if !result["answer"].is_string() {
                return Err(Error("RESULT_UNAVAILABLE"));
            }
            result
                .as_object_mut()
                .ok_or(Error("JOB_CORRUPT"))?
                .retain(|field, _| {
                    matches!(
                        field.as_str(),
                        "status" | "answer" | "scope" | "conditions" | "conflicts" | "gaps"
                    )
                });
        }
        Ok(result)
    }

    pub(in crate::daemon) async fn consult_receipt(&self, id: &str, full: bool) -> Result<Value> {
        let _guard = self.admission.lock().await;
        let job = self.consult_job(id)?;
        Ok(serde_json::to_value(
            self.read_consult_receipt(&job, full).await?,
        )?)
    }

    pub(in crate::daemon) async fn consult_original(
        &self,
        id: &str,
        source: usize,
        start: usize,
        request_id: &str,
    ) -> Result<Value> {
        let _guard = self.admission.lock().await;
        let job = self.consult_job(id)?;
        let receipt = self.read_consult_receipt(&job, false).await?;
        let span = receipt
            .data
            .record
            .sources
            .get(source)
            .ok_or(Error("INVALID_RANGE"))?;
        let start = span
            .start
            .checked_add(start)
            .filter(|s| *s < span.end)
            .ok_or(Error("INVALID_RANGE"))?;
        let config = self.retrieval_snapshot(job.config_generation)?;
        let original = Domain::new(&self.storage)
            .original_range(
                &self.job_read_context(&job)?,
                &OriginalRange {
                    event_id: span.event_id.clone(),
                    revision: span.revision,
                    start,
                    end: span.end,
                },
                &format!(
                    "consult-expand/{}",
                    hash(&serde_json::to_vec(&(id, source, start, request_id))?)
                ),
                config.resolved().config().retrieval.max_original_chars,
                config.generation(),
            )
            .await?;
        if original.reference.content_sha256 != span.content_sha256 {
            return Err(Error("SOURCE_CHANGED"));
        }
        Ok(serde_json::to_value(original)?)
    }
}
