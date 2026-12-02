use super::*;
use crate::domain::{
    Authority, Generator, Ingress, Lifecycle, MemoryKind, MemoryWrite, Origin, Policy,
};
use crate::grill::{Choice, Role};

impl Service {
    pub(in crate::daemon) async fn grill_answers(&self, id: &str) -> Result<Value> {
        let _guard = self.admission.lock().await;
        let (revision, job) = self.job(id)?;
        self.require_local_job(id)?;
        self.authorize_job(&job)?;
        let plan = job.grill_plan.as_ref().ok_or(Error("INVALID_REQUEST"))?;
        let mut result = json!({"job_id":id,"state":job.state,"error":job.error});
        if job.state == "succeeded" {
            let discussion = self.grill_checkpoint(&job, revision)?;
            result["questions"] = json!(discussion.questions);
            result["sources"] = json!(plan.sources);
            for role in [Role::Expert, Role::Reviewer] {
                if let Some(step) = discussion.latest(role) {
                    let key = if role == Role::Expert {
                        "expert"
                    } else {
                        "reviewer"
                    };
                    result[key] = json!(step.report.answers);
                }
            }
        }
        Ok(result)
    }

    pub(in crate::daemon) async fn choose_grill(
        self: &Arc<Self>,
        choice: Choice,
        id: String,
    ) -> Result<Value> {
        let service = self.clone();
        self.operation(async move { service.record_grill_choice(choice, id).await })
            .await
    }

    async fn record_grill_choice(&self, choice: Choice, id: String) -> Result<Value> {
        let _guard = self.admission.lock().await;
        if !ipc::identifier(&id) || choice.reason.trim().is_empty() || choice.reason.len() > 4096 {
            return Err(Error("INVALID_REQUEST"));
        }
        let selected_role = match choice.role.as_str() {
            "expert" => Role::Expert,
            "reviewer" => Role::Reviewer,
            _ => return Err(Error("INVALID_REQUEST")),
        };
        let (revision, job) = self.job(&choice.job_id)?;
        self.require_local_job(&choice.job_id)?;
        self.authorize_job(&job)?;
        let plan = job.grill_plan.as_ref().ok_or(Error("INVALID_REQUEST"))?;
        if job.state != "succeeded" {
            return Err(Error("GRILL_NOT_COMPLETE"));
        }
        let discussion = self.grill_checkpoint(&job, revision)?;
        let question = discussion
            .questions
            .iter()
            .find(|q| q.id == choice.question_id)
            .ok_or(Error("GRILL_ANSWER_NOT_FOUND"))?;
        let domain = Domain::new(&self.storage);
        // A resumed discussion inherits its original scope, question graph and inputs.
        let memory_id = format!(
            "grill-choice/{}",
            hash(&serde_json::to_vec(&(
                &plan.scope,
                &plan.sources,
                &plan.question,
                question
            ))?)
        );
        let binding = format!("grill-choice/{}", hash(&serde_json::to_vec(&choice)?));
        if let Some(receipt) = self.storage.receipt(&id)? {
            let saved = domain
                .revision(&memory_id, receipt.commit_seq)?
                .ok_or(Error("IDEMPOTENCY_CONFLICT"))?;
            if saved.record.provenance.binding != binding {
                return Err(Error("IDEMPOTENCY_CONFLICT"));
            }
            return Ok(
                json!({"memory_id":memory_id,"revision":receipt.commit_seq,"authority":saved.record.authority}),
            );
        }
        let candidates = job
            .result
            .as_ref()
            .and_then(|r| r["candidates"].as_array())
            .ok_or(Error("JOB_CORRUPT"))?;
        let answers = [Role::Expert, Role::Reviewer]
            .into_iter()
            .filter_map(|role| discussion.latest(role).map(|step| (role, step)))
            .flat_map(|(role, step)| step.report.answers.iter().map(move |answer| (role, answer)));
        let mut selected = None;
        for (index, (role, answer)) in answers
            .enumerate()
            .filter(|(_, (_, a))| a.question == choice.question_id)
        {
            let candidate = candidates.get(index).ok_or(Error("JOB_CORRUPT"))?;
            let candidate_id = candidate["memory_id"]
                .as_str()
                .ok_or(Error("JOB_CORRUPT"))?;
            if role != selected_role {
                if domain
                    .active(candidate_id)?
                    .is_some_and(|m| m.record.draft.kind == MemoryKind::Decision)
                {
                    return Err(Error("GRILL_DECISION_ALREADY_ADOPTED"));
                }
                continue;
            }
            let saved = domain.memory(candidate_id)?.ok_or(Error("JOB_CORRUPT"))?;
            if Some(saved.revision.commit_seq) != candidate["revision"].as_u64()
                || saved.record.authority != Authority::Candidate
                || saved.record.lifecycle != Lifecycle::Candidate
            {
                return Err(Error("GRILL_CANDIDATE_ALREADY_REVIEWED"));
            }
            if answer.kind == MemoryKind::Decision && !answer.sources.is_empty() {
                selected = Some(saved);
            }
        }
        let selected = selected.ok_or(Error("GRILL_DECISION_NOT_AVAILABLE"))?;
        let mut draft = selected.record.draft;
        draft.kind = MemoryKind::Decision;
        draft.rationale = format!(
            "Working choice from {} at revision {} ({}): {}\n{}",
            selected.revision.key.id,
            selected.revision.commit_seq,
            choice.role,
            choice.reason,
            draft.rationale
        );
        let ingress = Ingress::agent(
            "grill-choose",
            &binding,
            plan.scope.clone(),
            Origin::AutoGrill,
            Generator {
                runner: "external-cli".into(),
                model: "unspecified".into(),
                prompt_version: "grill-choice-v1".into(),
            },
        )?;
        let config = self.config.pin();
        let policy = Policy {
            revision: format!("grill-choice/{}", config.resolved().digest()),
            config_generation: config.generation(),
            mode: config.resolved().config().review.mode,
            scope: plan.scope.clone(),
            adopt_explicit_decisions: false,
        };
        let receipt = domain
            .propose(
                &MemoryWrite {
                    request_id: id,
                    memory_id: memory_id.clone(),
                    expected_revision: None,
                    draft,
                },
                &ingress,
                &policy,
            )
            .await?;
        let saved = domain
            .revision(&memory_id, receipt.commit_seq)?
            .ok_or(Error("DOMAIN_CORRUPT"))?;
        self.wake_jobs();
        Ok(
            json!({"memory_id":memory_id,"revision":receipt.commit_seq,"authority":saved.record.authority}),
        )
    }
}
