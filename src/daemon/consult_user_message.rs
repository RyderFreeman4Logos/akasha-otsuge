use super::*;

fn native_recall_result(key: &str, read: &Value) -> Result<Value> {
    let job = &read["data"];
    let mut result = json!({"job_id":key});
    if let Some(state) = job["state"].as_str() {
        result["state"] = json!(state);
    }
    if job["state"] == "succeeded" {
        result["result"] = ipc::checked_decision_result(&job["result"])?;
    } else if read["error"]["code"] == "WAIT_TIMEOUT" {
        result["resume_command"] = json!(["akasha-otsuge", "job", "show", key, "--check-selected"]);
    } else {
        result["error"] = json!(job["error"].as_str().unwrap_or("JOB_FAILED"));
        if result["error"] == "INDEX_NOT_READY" {
            result["message"] = json!(ipc::INDEX_NOT_READY_HELP);
        }
    }
    Ok(result)
}

impl Service {
    pub(in crate::daemon) async fn run_caller_decision(
        self: &Arc<Self>,
        invocation: &str,
        action: crate::adapter::CallerDecision,
    ) -> Result<Value> {
        action.verify_action(invocation)?;
        let key = crate::adapter::CallerDecision::key(invocation);
        let mut data = match action {
            crate::adapter::CallerDecision::Recall { project, query } => {
                let (scope, _) = self.current_turn_project(invocation, Some(project)).await?;
                self.submit_retrieval(
                    key.clone(),
                    crate::retrieval::Request::Search { query, scope },
                )
                .await?;
                let read = ipc::wait_job(Duration::from_secs(2), || {
                    let service = Arc::clone(self);
                    let id = key.clone();
                    async move { Ok(json!({"data":service.show_job(&id, true).await?})) }
                })
                .await?;
                self.current_turn_by_id(invocation).await?;
                native_recall_result(&key, &read)
            }
            crate::adapter::CallerDecision::Grill { project, query } => {
                self.start_bound_grill(invocation, project, query, key)
                    .await
            }
            crate::adapter::CallerDecision::Correct(correction) => {
                let mut receipt = self
                    .correct_decision(invocation.to_owned(), correction.clone(), key.clone())
                    .await?;
                let crate::adapter::DecisionCorrection {
                    memory_id,
                    revision,
                    claim,
                    qualifiers,
                    grill_group,
                } = correction;
                if let Some(sync) = receipt["sync_job_id"]
                    .as_str()
                    .filter(|_| receipt.get("sync_error").is_none())
                {
                    let read = ipc::wait_job(Duration::from_secs(2), || {
                        let service = Arc::clone(self);
                        let sync = sync.to_owned();
                        async move {
                            let data = service.show_job(&sync, false).await?;
                            Ok(json!({"data": data}))
                        }
                    })
                    .await;
                    ipc::update_correction_sync(&mut receipt, read);
                    if receipt.get("sync_error").is_some() {
                        self.authorize_correction_receipt(invocation, &key).await?;
                    }
                }
                if receipt["sync_recovery"] == "new_index_sync" {
                    let repair = format!("index-repair/{}/{}", receipt["revision"], ipc::now_ms()?);
                    receipt["resume_command"] = json!([
                        "akasha-otsuge",
                        "index",
                        "sync",
                        "--idempotency-key",
                        repair
                    ]);
                } else if receipt["sync_state"] != "succeeded" {
                    let mut command = vec![
                        "akasha-otsuge".into(),
                        "decision".into(),
                        "correct".into(),
                        invocation.into(),
                        memory_id,
                        "--revision".into(),
                        revision.to_string(),
                        "--claim".into(),
                        claim,
                    ];
                    if let Some(qualifiers) = qualifiers {
                        command
                            .extend(["--qualifiers".into(), serde_json::to_string(&qualifiers)?]);
                    }
                    if let Some(group) = grill_group {
                        command.extend(["--grill-group".into(), serde_json::to_string(&group)?]);
                    }
                    command.extend(["--idempotency-key".into(), key]);
                    receipt["resume_command"] = json!(command);
                }
                Ok(receipt)
            }
        }?;
        data["invocation_id"] = json!(invocation);
        Ok(data)
    }
    pub(in crate::daemon) async fn current_turn_project(
        &self,
        invocation_id: &str,
        project: Option<String>,
    ) -> Result<(crate::domain::Scope, Value)> {
        let (mut scope, turn) = self.current_turn_by_id(invocation_id).await?;
        if let Some(project) = project {
            if scope
                .project
                .as_ref()
                .is_some_and(|bound| bound != &project)
            {
                return Err(Error("SCOPE_DENIED"));
            }
            scope.project = Some(project);
        }
        Ok((scope, turn))
    }

    pub(in crate::daemon) async fn current_turn_by_id(
        &self,
        id: &str,
    ) -> Result<(crate::domain::Scope, Value)> {
        if !id.starts_with("current-turn/") {
            return Err(Error("BINDING_UNAVAILABLE"));
        }
        let invocation = Invocation::load(&self.storage, id, &jobs::owner_scope().user).await?;
        if invocation.native_paths.is_empty() {
            return Err(Error("BINDING_UNAVAILABLE"));
        }
        let data = self.current_user_message(&invocation).await?;
        Ok((invocation.diagnostic().scope.clone(), data))
    }

    pub(in crate::daemon) async fn current_user_message(
        &self,
        invocation: &Invocation,
    ) -> Result<Value> {
        for path in
            std::iter::once(&invocation.diagnostic().workspace).chain(&invocation.native_paths)
        {
            if self.allowed_path(path).as_ref().ok() != Some(path) {
                return Err(Error("READ_DENIED"));
            }
        }
        Ok(self
            .storage
            .serialized_read(|| crate::adapter::read_current_turn(&self.storage, invocation))
            .await?)
    }

    pub(in crate::daemon) async fn consult_user_message(&self, id: &str) -> Result<Value> {
        let _guard = self.admission.lock().await;
        self.require_local_job(id)?;
        let job = self.consult_job(id)?;
        let plan = job
            .consult_plan
            .as_ref()
            .filter(|plan| !plan.is_editor())
            .ok_or(Error("INVALID_ARGUMENT"))?;
        let invocation = self.consult_invocation(plan)?;
        if self.authorize_native(&plan.native).is_err() {
            return Err(Error("READ_DENIED"));
        }
        let mut result = self.current_user_message(&invocation).await?;
        let data = result.as_object_mut().ok_or(Error("PROTOCOL_INVALID"))?;
        data.remove("invocation_id");
        data.insert("job_id".into(), json!(id));
        Ok(result)
    }
}

#[cfg(test)]
mod recall_tests {
    use super::*;

    #[test]
    fn timeout_before_the_first_job_observation_only_returns_a_resume_handle() {
        let read = json!({"error":{"code":"WAIT_TIMEOUT"}});
        let result = native_recall_result("accepted", &read).unwrap();
        assert_eq!(
            result,
            json!({"job_id":"accepted","resume_command":["akasha-otsuge","job","show","accepted","--check-selected"]})
        );
    }
}
