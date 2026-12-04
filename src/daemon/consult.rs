use super::*;
use crate::adapter::{BudgetLimits, CapturedContext, ConsultArgs, Invocation, RunBudget};
use crate::config::{Host, deadline::Deadline};
use crate::domain::{Coverage, RecallDraft, RecallStatus, RetrievalMode};
use std::collections::BTreeMap;
#[path = "consult_delivery.rs"]
mod delivery;
#[path = "editor_workflow.rs"]
mod editor;
#[cfg(test)]
#[path = "editor_tests.rs"]
mod editor_tests;
#[path = "consult_research.rs"]
mod research;
#[path = "consult_user_message.rs"]
mod user_message;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::daemon) struct NativeExecutor {
    pub host: Host,
    pub binary: PathBuf,
    pub home: PathBuf,
}

impl NativeExecutor {
    pub(super) fn options(
        &self,
        config: &crate::config::ResolvedConfig,
        profile: &str,
    ) -> Result<(crate::adapter::NativeOptions, Duration)> {
        let executor = config.config().executors.get(profile);
        let model_name = executor.and_then(|e| e.model.as_ref());
        let model = model_name.and_then(|name| config.config().models.get(name));
        let native_options = crate::adapter::NativeOptions::new(
            self.host,
            executor.map_or(&[], |e| e.args.as_slice()),
            model,
        )?;
        let mut runner_timeout = config
            .timeouts()
            .executors
            .get(profile)
            .copied()
            .unwrap_or(config.timeouts().runner);
        if let Some(name) = model_name.filter(|_| model.is_some_and(|m| m.timeout.is_some())) {
            runner_timeout = runner_timeout.min(config.timeouts().providers[name]);
        }
        Ok((native_options, runner_timeout))
    }
    pub(super) async fn runner(
        &self,
        directory: &std::path::Path,
        instructions: &str,
    ) -> Result<Box<dyn crate::adapter::AgentRunner>> {
        Ok(match self.host {
            Host::Codex => Box::new(
                crate::adapter::codex::CodexRunner::new(
                    &self.binary,
                    &self.home,
                    directory,
                    instructions,
                )
                .await?,
            ),
            Host::Hermes => Box::new(
                crate::adapter::hermes::HermesRunner::new(
                    &self.binary,
                    &self.home,
                    directory,
                    instructions,
                )
                .await?,
            ),
            Host::Pi => Box::new(
                crate::adapter::pi::PiRunner::new(
                    &self.binary,
                    &self.home,
                    directory,
                    instructions,
                )
                .await?,
            ),
            Host::ClaudeCode => Box::new(
                crate::adapter::claude::ClaudeRunner::with_profile(
                    &self.binary,
                    &std::env::current_exe()?,
                    &self.home,
                    directory,
                    instructions,
                )
                .await?,
            ),
        })
    }
    pub(super) fn from_profile(
        executor: &crate::config::Executor,
        inherited: Option<&Self>,
    ) -> Result<Self> {
        let home = if let Some(home) = &executor.native_home {
            home.clone()
        } else if inherited.is_some_and(|native| executor.kind == native.host) {
            inherited.unwrap().home.clone()
        } else {
            let (variable, relative) = match executor.kind {
                Host::Codex => ("CODEX_HOME", ".codex"),
                Host::ClaudeCode => ("CLAUDE_CONFIG_DIR", ".claude"),
                Host::Hermes => ("HERMES_HOME", ".hermes"),
                Host::Pi => ("PI_CODING_AGENT_DIR", ".pi/agent"),
            };
            std::env::var_os(variable)
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("HOME").map(|root| PathBuf::from(root).join(relative)))
                .ok_or(Error("EXECUTOR_UNAVAILABLE"))?
        };
        if !home.is_absolute() {
            return Err(Error("CONFIG_INVALID"));
        }
        // Pin an existing profile's canonical location before the job can queue.
        let home = home.canonicalize().unwrap_or(home);
        Ok(Self {
            host: executor.kind,
            binary: executor.binary.clone(),
            home,
        })
    }
    fn named(&self, config: &crate::config::Config, first: &str) -> Result<BTreeMap<String, Self>> {
        let mut routes = BTreeMap::new();
        let mut pending = vec![first.to_owned()];
        while let Some(name) = pending.pop() {
            if name == "caller" || routes.contains_key(&name) {
                continue;
            }
            let executor = config.executors.get(&name).ok_or(Error("CONFIG_CORRUPT"))?;
            routes.insert(name, Self::from_profile(executor, Some(self))?);
            pending.extend(executor.fallback.iter().cloned());
        }
        Ok(routes)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Plan {
    invocation_id: String,
    principal: String,
    invocation_revision: u64,
    fence: String,
    pub(super) config_generation: u64,
    native: NativeExecutor,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    executors: BTreeMap<String, NativeExecutor>,
    args: ConsultArgs,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    editor: Option<crate::editor::Feedback>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(in crate::daemon::jobs) incident: Option<String>,
}

impl Plan {
    pub(super) fn is_editor(&self) -> bool {
        self.editor.is_some()
    }
}

impl Service {
    pub(super) fn authorize_consult_result(&self, trace: &Value) -> Result<()> {
        if !trace["workspace"].is_null() {
            let proof: crate::adapter::WorkspaceProof =
                serde_json::from_value(trace["workspace"].clone())
                    .map_err(|_| Error("JOB_CORRUPT"))?;
            proof.authorize(&self.config)?;
        }
        Ok(())
    }
    fn authorize_native(&self, native: &NativeExecutor) -> Result<()> {
        if self.allowed_path(&native.home)? != native.home || !native.home.is_dir() {
            return Err(Error("READ_DENIED"));
        }
        Ok(())
    }
    pub(super) fn authorize_executor(&self, profile: &str, native: &NativeExecutor) -> Result<()> {
        if profile != "caller" && !self.config.executor_allowed(profile) {
            return Err(Error("EXECUTOR_UNAVAILABLE"));
        }
        self.authorize_native(native)
    }
    pub(in crate::daemon) async fn submit_consult(
        self: &Arc<Self>,
        invocation: Invocation,
        native: NativeExecutor,
        args: ConsultArgs,
    ) -> Result<Value> {
        invocation.ensure_local(&self.storage)?;
        let id = format!("consult/{}", hash(invocation.id().as_bytes()));
        let config = self.retrieval_snapshot(invocation.diagnostic().config_generation)?;
        let executors = native.named(
            config.resolved().config(),
            &config.resolved().config().consult.executor,
        )?;
        let plan = Plan {
            invocation_id: invocation.id().into(),
            principal: invocation.diagnostic().principal.clone(),
            invocation_revision: invocation.revision(),
            fence: invocation.fence_hash(),
            config_generation: invocation.diagnostic().config_generation,
            native,
            executors,
            args: ConsultArgs::new(args.hint)?,
            editor: None,
            incident: None,
        };
        self.submit_job(id, JobInput::Consult(plan)).await
    }

    pub(super) fn consult_invocation(&self, plan: &Plan) -> Result<Invocation> {
        let invocation =
            Invocation::load_verified(&self.storage, &plan.invocation_id, &plan.principal)?;
        if invocation.revision() != plan.invocation_revision
            || invocation.fence_hash() != plan.fence
            || !plan.is_editor()
                && invocation.diagnostic().config_generation != plan.config_generation
        {
            return Err(Error("BINDING_CONFLICT"));
        }
        Ok(invocation)
    }

    pub(super) fn job_read_context(&self, job: &Job) -> Result<ReadContext> {
        match &job.consult_plan {
            Some(plan) => {
                let invocation = self.consult_invocation(plan)?;
                Ok(ReadContext::from_verified_binding(
                    &invocation.diagnostic().principal,
                    invocation.id(),
                    &job.id,
                )?)
            }
            None => context(),
        }
    }

    async fn consult_result(self: &Arc<Self>, id: &str, workflow: &Deadline) -> Result<Value> {
        if self
            .job(id)?
            .1
            .consult_plan
            .as_ref()
            .is_some_and(Plan::is_editor)
        {
            return self.editor_result(id, workflow).await;
        }
        let (plan, config, invocation) = {
            let _guard = self.admission.lock().await;
            let (_, job) = self.job(id)?;
            self.authorize_job(&job)?;
            let config = self.retrieval_snapshot(job.config_generation)?;
            if config.resolved().digest() != job.config_digest {
                return Err(Error("CONFIG_CORRUPT"));
            }
            let plan = job.consult_plan.ok_or(Error("JOB_CORRUPT"))?;
            self.authorize_native(&plan.native)?;
            let invocation = self.consult_invocation(&plan)?;
            (plan, config, invocation)
        };
        let settings = &config.resolved().config().consult;
        let budget = RunBudget::new(
            invocation.id(),
            &invocation.fence_hash(),
            self.runner_slots.clone(),
            BudgetLimits {
                starts: settings.max_runner_starts,
                depth: settings.max_delegation_depth,
                ..BudgetLimits::default()
            },
            workflow.clone(),
        )?;
        let lease = {
            let _guard = self.admission.lock().await;
            let max = self
                .config
                .pin()
                .resolved()
                .config()
                .runtime
                .max_concurrent_jobs
                .min(MAX_RUNNING);
            if MAX_RUNNING - self.runner_slots.available_permits() >= max {
                return Err(Error("DELEGATION_UNAVAILABLE"));
            }
            budget.start()?
        };
        let args = plan.args.clone();
        let mut context = research::Research::new(
            self,
            id,
            invocation.clone(),
            config.clone(),
            workflow,
            plan,
            budget.clone(),
        )?;
        let outcome = context.run(lease, args).await;
        if outcome.is_err() {
            budget.cancel();
        }
        let answer = outcome?;
        let selected = context.selected_memories(&answer)?;
        let mut trace = context.trace()?;
        let sources = selected.sources;
        let gaps = context.coverage_gaps(&answer)?;
        let status = if gaps.is_empty() {
            answer.status
        } else {
            RecallStatus::Incomplete
        };
        let code: Vec<_> = context
            .code
            .into_iter()
            .filter(|observation| {
                serde_json::from_value::<crate::domain::SourceSpan>(observation["source"].clone())
                    .is_ok_and(|span| sources.contains(&span))
            })
            .collect();
        let scope = invocation.diagnostic().scope.clone();
        let receipt_id = format!("consult-result/{}", hash(id.as_bytes()));
        let output = serde_json::to_string(&json!({
            "status":status,"job_id":id,"receipt_id":receipt_id,"answer":answer.answer,"scope":scope,
            "evidence":sources,"memories":selected.details,"code":code,"conditions":answer.conditions,
            "conflicts":answer.conflicts,"gaps":gaps,
        }))?;
        let _guard = self.admission.lock().await;
        let (_, job) = self.job(id)?;
        self.authorize_job(&job)?;
        if job.cancel_requested {
            return Err(Error("CANCELLED"));
        }
        if workflow.expired().is_some() {
            return Err(Error("WORKFLOW_TIMEOUT"));
        }
        self.authorize_consult_result(&trace)?;
        let domain = Domain::new(&self.storage);
        let read_context = self.job_read_context(&job)?;
        let mut draft = RecallDraft {
            request_id: receipt_id.clone(),
            output,
            scope,
            read_seq: context.read_seq,
            retrieval_mode: RetrievalMode::CurrentState,
            selected: selected.adopted,
            sources,
            status,
            coverage: Coverage {
                complete: gaps.is_empty(),
                gaps,
            },
            truncation: None,
            config_generation: config.generation(),
            index_generation: context.index_generation,
        };
        if draft.output.chars().count() > settings.max_result_chars {
            let mut full = draft.clone();
            full.request_id = format!("{receipt_id}/full");
            let mut value: Value = serde_json::from_str(&full.output)?;
            value["receipt_id"] = json!(full.request_id);
            full.output = serde_json::to_string(&value)?;
            let handle = json!({
                "status":"incomplete", "job_id":id, "receipt_id":receipt_id,
                "scope":draft.scope, "gaps":["result_budget"], "detail_receipt_id":full.request_id,
            });
            if handle.to_string().chars().count() > settings.max_result_chars
                || full.output.len() > crate::adapter::MAX_FRAME_BYTES
            {
                return Err(Error("OUTPUT_LIMIT"));
            }
            domain
                .prepare_consult_recall(&read_context, &full, &selected.proposals)
                .await?;
            let count = if !draft.sources.is_empty()
                && answer.answer.chars().count() <= settings.max_result_chars
            {
                // Receipts also include the originals of selected adopted memories.
                let receipt = domain
                    .recall_receipt(&read_context, &full.request_id)
                    .await?;
                Some(receipt.data.record.sources.len())
            } else {
                None
            };
            let mut gaps = draft.coverage.gaps;
            if !gaps.iter().any(|g| g == "result_budget") {
                gaps.push("result_budget".into());
            }
            draft.output = delivery::compact_result(
                value,
                handle,
                id,
                &gaps,
                count,
                settings.max_result_chars,
            );
            trace["detail_receipt_id"] = json!(full.request_id);
            draft.status = RecallStatus::Incomplete;
            // A full 32-entry coverage list keeps every original gap. The truncation
            // below still records result_budget even if it is the 33rd public gap.
            gaps.truncate(32);
            draft.coverage = Coverage {
                complete: false,
                gaps,
            };
            draft.truncation = Some(crate::domain::Truncation {
                original_bytes: full.output.len() as u64,
                reason: "result_budget".into(),
            });
        }
        domain
            .prepare_consult_recall(&read_context, &draft, &selected.proposals)
            .await?;
        trace["receipt_id"] = json!(receipt_id);
        Ok(trace)
    }

    pub(super) async fn execute_consult(
        self: &Arc<Self>,
        id: String,
        workflow: Deadline,
    ) -> Result<()> {
        let outcome = self.consult_result(&id, &workflow).await;
        let _guard = self.admission.lock().await;
        let (revision, mut job) = self.job(&id)?;
        if job.state != "running" || job.lease_owner.as_deref() != Some(&self.instance) {
            return Err(Error("LEASE_LOST"));
        }
        if job.cancel_requested {
            return self
                .finish_job(job, revision, "cancelled", Some("CANCELLED"))
                .await;
        }
        if let Err(error) = self.authorize_job(&job) {
            return self
                .finish_job(job, revision, "failed", Some(error.0))
                .await;
        }
        match outcome {
            Ok(value) if workflow.expired().is_none() => {
                job.result = Some(value);
                self.finish_job(job, revision, "succeeded", None).await
            }
            Ok(_) => {
                self.finish_job(job, revision, "failed", Some("WORKFLOW_TIMEOUT"))
                    .await
            }
            Err(error) => {
                self.finish_job(job, revision, "failed", Some(error.0))
                    .await
            }
        }
    }
}
