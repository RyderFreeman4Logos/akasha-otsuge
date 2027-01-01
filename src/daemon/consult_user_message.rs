use super::*;
use crate::adapter::CallerDecision;

fn native_recall_result(key: &str, read: &Value) -> Result<Value> {
    let job = &read["data"];
    let mut result = json!({"job_id":key});
    if let Some(state) = job["state"].as_str() {
        result["state"] = json!(state);
    }
    if job["state"] == "succeeded" {
        result["result"] = ipc::checked_decision_result(&job["result"])?;
    } else if read["error"]["code"] == "WAIT_TIMEOUT" {
        result["resume_command"] = json!(["akasha-otsuge", "decision", "result", key]);
    } else {
        result["error"] = json!(job["error"].as_str().unwrap_or("JOB_FAILED"));
        if result["error"] == "INDEX_NOT_READY" {
            result["message"] = json!(ipc::INDEX_NOT_READY_HELP);
        }
    }
    Ok(result)
}

fn sync_continuation(receipt: &Value) -> Option<Value> {
    let sync = receipt["sync_job_id"].as_str()?;
    if receipt["sync_recovery"] == "new_index_sync" {
        let repair = format!("index-repair/{}", crate::storage::hash(sync.as_bytes()));
        Some(json!([
            "akasha-otsuge",
            "index",
            "sync",
            "--idempotency-key",
            repair
        ]))
    } else if receipt["sync_pending"] == true {
        Some(json!(["akasha-otsuge", "job", "show", sync]))
    } else {
        None
    }
}

fn correction_commands(
    receipt: &mut Value,
    invocation: &str,
    key: String,
    correction: crate::adapter::DecisionCorrection,
) -> Result<()> {
    let field = if let Some(command) = sync_continuation(receipt) {
        receipt["resume_command"] = command;
        if receipt["sync_pending"] != true || correction.grill_group.is_none() {
            return Ok(());
        }
        // Group-only CLI syntax would replay the first target even for a reviewer anchor.
        "replay_command"
    } else if receipt["sync_state"] != "succeeded" {
        "resume_command"
    } else {
        return Ok(());
    };
    let crate::adapter::DecisionCorrection {
        memory_id,
        revision,
        claim,
        qualifiers,
        grill_group,
    } = correction;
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
        command.extend(["--qualifiers".into(), serde_json::to_string(&qualifiers)?]);
    }
    if let Some(group) = grill_group {
        command.extend(["--grill-group".into(), serde_json::to_string(&group)?]);
    }
    command.extend(["--idempotency-key".into(), key]);
    receipt[field] = json!(command);
    Ok(())
}

impl Service {
    pub(in crate::daemon) async fn run_caller_decision(
        self: &Arc<Self>,
        invocation: &str,
        action: CallerDecision,
    ) -> Result<Value> {
        action.verify_action(invocation)?;
        let key = CallerDecision::key(invocation);
        let mut data = match action {
            CallerDecision::Recall { project, query } => {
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
            CallerDecision::Grill { project, query } => {
                let mut start = self
                    .start_bound_grill(invocation, project, query, key)
                    .await?;
                start["resume_action"] = json!({"action":"answers","grill_invocation":invocation});
                Ok(start)
            }
            CallerDecision::Answers { grill_invocation } => {
                self.native_grill_answers(invocation, &grill_invocation)
                    .await
            }
            CallerDecision::Choose {
                grill_invocation,
                question_id,
                role,
                reason,
            } => {
                let choice = crate::grill::Choice {
                    job_id: CallerDecision::key(&grill_invocation),
                    question_id,
                    role,
                    reason,
                };
                self.record_grill_choice(choice, key, Some((invocation, &grill_invocation)))
                    .await
            }
            CallerDecision::Correct(correction) => {
                let mut receipt = self
                    .correct_decision(invocation.to_owned(), correction.clone(), key.clone())
                    .await?;
                if let Some(sync) = receipt["sync_job_id"].as_str()
                    && receipt.get("sync_error").is_none()
                    && !ipc::completed_correction(
                        &receipt,
                        &key,
                        &correction.memory_id,
                        correction.revision,
                        correction.grill_group.as_ref(),
                    )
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
                    self.authorize_correction_receipt(
                        invocation,
                        &key,
                        correction.grill_group.as_ref().map(|g| g.job_id.as_str()),
                    )
                    .await?;
                }
                correction_commands(&mut receipt, invocation, key, correction)?;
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
        let (scope, turn) = self.current_turn_by_id(invocation_id).await?;
        Ok((Self::turn_project(scope, project)?, turn))
    }

    fn turn_project(
        mut scope: crate::domain::Scope,
        project: Option<String>,
    ) -> Result<crate::domain::Scope> {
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
        Ok(scope)
    }

    pub(in crate::daemon) async fn check_grill_turn(
        &self,
        invocation: &str,
        grill_invocation: &str,
        plan: &crate::grill::Plan,
    ) -> Result<()> {
        let owner = jobs::owner_scope().user;
        let current = Invocation::load(&self.storage, invocation, &owner).await?;
        let start = Invocation::load(&self.storage, grill_invocation, &owner).await?;
        let bound = current.diagnostic();
        let original = start.diagnostic();
        if start.native_paths.is_empty()
            || current.native_paths.is_empty()
            || original.caller != bound.caller
            || original.runtime_instance != bound.runtime_instance
            || original.branch != bound.branch
            || original.scope != bound.scope
            || original.workspace != bound.workspace
        {
            return Err(Error("BINDING_UNAVAILABLE"));
        }
        let (turn, action) = self.read_bound_message(&current, Some(&start)).await?;
        let Some(CallerDecision::Grill { project, query }) = action else {
            return Err(Error("BINDING_CONFLICT"));
        };
        if plan.resume_from.is_some()
            || plan.scope != Self::turn_project(bound.scope.clone(), project)?
            || Some(plan.question.as_str()) != query.as_deref().or_else(|| turn["text"].as_str())
            || turn["sources"] != json!(plan.sources)
        {
            return Err(Error("BINDING_CONFLICT"));
        }
        Ok(())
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
        Ok(self.read_bound_message(invocation, None).await?.0)
    }

    async fn read_bound_message(
        &self,
        invocation: &Invocation,
        grill_start: Option<&Invocation>,
    ) -> Result<(Value, Option<CallerDecision>)> {
        for path in std::iter::once(&invocation.diagnostic().workspace)
            .chain(&invocation.native_paths)
            .chain(
                grill_start
                    .into_iter()
                    .flat_map(|start| &start.native_paths),
            )
        {
            if self.allowed_path(path).as_ref().ok() != Some(path) {
                return Err(Error("READ_DENIED"));
            }
        }
        Ok(self
            .storage
            .serialized_read(|| {
                crate::adapter::read_current_turn(&self.storage, invocation, grill_start)
            })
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
    fn only_terminal_replacement_failures_require_a_new_index_sync() {
        let retry = "decision-sync/retry/id";
        for state in ["failed", "cancelled"] {
            for id in ["decision-sync/id/1", retry] {
                let mut receipt = json!({"sync_job_id":id,"sync_state":"queued","revision":17});
                ipc::update_correction_sync(
                    &mut receipt,
                    Ok(json!({"data":{"state":state,"error":"INDEX_UNAVAILABLE"}})),
                );
                assert_eq!(receipt["revision"], 17);
                assert_eq!(receipt["sync_state"], state);
                assert_eq!(receipt["sync_error"], "INDEX_UNAVAILABLE");
                if id == retry {
                    assert_eq!(receipt["sync_recovery"], "new_index_sync");
                    let command = sync_continuation(&receipt).unwrap();
                    assert_eq!(command[1], "index");
                    assert_eq!(command[2], "sync");
                } else {
                    assert!(receipt.get("sync_recovery").is_none());
                    assert!(sync_continuation(&receipt).is_none());
                }
            }
        }
        for read in [
            Ok(json!({"data":{"state":"succeeded"}})),
            Ok(json!({"data":{"state":"running"},"error":{"code":"WAIT_TIMEOUT"}})),
            Err(Error("IO_ERROR")),
        ] {
            let mut receipt = json!({"sync_job_id":retry,"sync_state":"running"});
            ipc::update_correction_sync(&mut receipt, read);
            assert!(receipt.get("sync_recovery").is_none());
        }
    }

    #[test]
    fn correction_follows_an_admitted_sync_and_reuses_the_same_repair_key() {
        let mut pending = json!({"sync_job_id":"accepted","sync_state":"queued"});
        ipc::update_correction_sync(
            &mut pending,
            Ok(json!({"data":{"state":"running"},"error":{"code":"WAIT_TIMEOUT"}})),
        );
        assert_eq!(
            sync_continuation(&pending),
            Some(json!(["akasha-otsuge", "job", "show", "accepted"]))
        );
        let group = json!({"job_id":"original","question_id":"format","targets":[
            {"role":"expert","memory_id":"first","revision":2,"claim":"CSV"},
            {"role":"reviewer","memory_id":"second","revision":3,"claim":"CSV"}
        ]});
        let correction = serde_json::from_value(json!({"memory_id":"second","revision":3,
            "claim":"Use TSV", "grill_group":group,"qualifiers":{"conditions":["offline"]}}))
        .unwrap();
        correction_commands(&mut pending, "turn", "patch".into(), correction).unwrap();
        assert_eq!(
            pending["resume_command"],
            json!(["akasha-otsuge", "job", "show", "accepted"])
        );
        let retry = pending["replay_command"].as_array().unwrap();
        assert_eq!(
            retry[..8],
            [
                "akasha-otsuge",
                "decision",
                "correct",
                "turn",
                "second",
                "--revision",
                "3",
                "--claim"
            ]
        );
        assert_eq!(retry[8], "Use TSV");
        assert_eq!(retry[9], "--qualifiers");
        assert_eq!(
            serde_json::from_str::<Value>(retry[10].as_str().unwrap()).unwrap()["conditions"],
            json!(["offline"])
        );
        assert_eq!(retry[11], "--grill-group");
        assert_eq!(
            serde_json::from_str::<Value>(retry[12].as_str().unwrap()).unwrap(),
            group
        );
        assert_eq!(retry[13..], ["--idempotency-key", "patch"]);
        assert!(sync_continuation(&json!({"sync_state":"not_queued"})).is_none());
        let repair = |id| {
            sync_continuation(&json!({"sync_job_id":id,"sync_recovery":"new_index_sync"})).unwrap()
        };
        assert_eq!(repair("retry-a"), repair("retry-a"));
        assert_ne!(repair("retry-a"), repair("retry-b"));
        assert_eq!(repair("retry-a")[3], "--idempotency-key");
    }

    #[test]
    fn timeout_before_the_first_job_observation_only_returns_a_resume_handle() {
        let read = json!({"error":{"code":"WAIT_TIMEOUT"}});
        let result = native_recall_result("accepted", &read).unwrap();
        assert_eq!(
            result,
            json!({"job_id":"accepted","resume_command":["akasha-otsuge","decision","result","accepted"]})
        );
    }
}
