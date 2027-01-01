use super::*;
use crate::domain::{
    Actor, Authority, Generator, Ingress, Lifecycle, MemoryKind, MemoryWrite, Origin, Policy,
};
use crate::grill::{Choice, CorrectionGroup, CorrectionTarget, Discussion, Plan, Question, Role};

fn choice_id(plan: &Plan, question: &Question) -> Result<String> {
    Ok(format!(
        "grill-choice/{}",
        hash(&serde_json::to_vec(&(
            &plan.scope,
            &plan.sources,
            &plan.question,
            question
        ))?)
    ))
}

fn native_answers(mut data: Value, id: &str, start: &str) -> Result<Value> {
    // Leave room in both the host reply and the next tool call's 64 KiB history window.
    if serde_json::to_vec(&data)?.len() > 16 * 1024 {
        return Ok(
            json!({"job_id":id,"state":data["state"],"output_limited":true,
                "resume_command":["akasha-otsuge","grill","answers",id]}),
        );
    }
    if matches!(data["state"].as_str(), Some("queued" | "running")) {
        data["resume_action"] = json!({"action":"answers","grill_invocation":start});
    }
    Ok(data)
}

impl Service {
    pub(in crate::daemon) async fn native_grill_answers(
        &self,
        invocation: &str,
        start: &str,
    ) -> Result<Value> {
        let id = crate::adapter::CallerDecision::key(start);
        let caller = Some((invocation, start));
        let mut read = ipc::wait_job(Duration::from_secs(2), || async {
            Ok(json!({"data": self.grill_answers_for(&id, caller).await?}))
        })
        .await?;
        let data = if read["error"]["code"] == "WAIT_TIMEOUT" {
            self.grill_answers_for(&id, caller).await?
        } else {
            read["data"].take()
        };
        native_answers(data, &id, start)
    }

    pub(in crate::daemon) async fn grill_answers(&self, id: &str) -> Result<Value> {
        self.grill_answers_for(id, None).await
    }

    async fn grill_answers_for(&self, id: &str, caller: Option<(&str, &str)>) -> Result<Value> {
        let _guard = self.admission.lock().await;
        let (revision, job) = self.job(id)?;
        self.require_local_job(id)?;
        self.authorize_job(&job)?;
        let plan = job.grill_plan.as_ref().ok_or(Error("INVALID_REQUEST"))?;
        if let Some((invocation, start)) = caller {
            self.check_grill_turn(invocation, start, plan).await?;
        }
        let mut result = json!({"job_id":id,"state":job.state,"error":job.error});
        if let Some(parent) = &plan.resume_from {
            result["parent_job_id"] = json!(parent);
        }
        if job.state == "succeeded" {
            let discussion = self.grill_checkpoint(&job, revision)?;
            result["questions"] = json!(discussion.questions);
            result["sources"] = json!(plan.sources);
            let mut groups = Vec::new();
            for question in &discussion.questions {
                if let Some(group) = self.grill_correction_group(id, &job, &discussion, question)? {
                    groups.push(group);
                }
            }
            result["correction_groups"] = json!(groups);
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
        self.report_partial_grill(&job, revision, &mut result)?;
        Ok(result)
    }

    // A process can die between a proposal commit and recording the final list.
    // Only expose original, locally committed slots of this authorized discussion.
    pub(super) fn report_partial_grill(
        &self,
        job: &Job,
        revision: u64,
        result: &mut Value,
    ) -> Result<()> {
        let interrupted = matches!(job.state.as_str(), "failed" | "cancelled");
        if let Some(fields) = result.as_object_mut() {
            if interrupted {
                fields.remove("candidates");
            }
            fields.remove("committed_candidates");
            fields.remove("candidate_inspection_error");
        }
        if !interrupted
            || job.result.is_none()
            || !self.storage.locally_created(&job_key(&job.id))?
        {
            return Ok(());
        }
        // JobShow passes a copy of the saved result, which may itself be malformed.
        // Keep the stored checkpoint intact for inspection.
        if !result.is_object() {
            *result = json!({});
        }
        let mut committed = vec![];
        if let Err(err) = self.inspect_grill_candidates(job, revision, &mut committed) {
            if grill::access_failure(&err) {
                return Err(err);
            }
            result["candidate_inspection_error"] = json!(err.0);
        }
        if !committed.is_empty() {
            result["committed_candidates"] = Value::Array(committed);
        }
        Ok(())
    }

    fn inspect_grill_candidates(
        &self,
        job: &Job,
        revision: u64,
        committed: &mut Vec<Value>,
    ) -> Result<()> {
        let plan = job.grill_plan.as_ref().ok_or(Error("JOB_CORRUPT"))?;
        let discussion = self.grill_checkpoint(job, revision)?;
        if discussion.stop_reason.is_none() {
            return Ok(());
        }
        let records = plan.sources(&self.storage, &context()?)?;
        let domain = Domain::new(&self.storage);
        for (slot, (draft, generator)) in discussion.drafts(plan, &records)?.into_iter().enumerate()
        {
            let id = grill::candidate_id(&job.id, slot);
            let Some(receipt) = self.storage.receipt(&id)? else {
                break;
            };
            let seq = receipt.commit_seq;
            if seq >= revision || !self.storage.locally_written(seq)? {
                return Err(Error("JOB_CORRUPT"));
            }
            let original = domain.revision(&id, seq)?.ok_or(Error("JOB_CORRUPT"))?;
            let record = original.record;
            if original.previous.is_some()
                || !receipt.revisions.contains(&original.revision)
                || record.provenance.origin != Origin::AutoGrill
                || record.provenance.actor != Actor::Agent("auto-grill".into())
                || record.provenance.binding != job.id
                || record.provenance.generator != Some(generator)
                || record.config_generation != job.config_generation
                || record.policy_revision
                    != format!("{}/{}", crate::grill::PROMPT_VERSION, job.config_generation)
                || record.draft != draft
            {
                return Err(Error("JOB_CORRUPT"));
            }
            committed.push(json!({"memory_id":id, "revision":seq,
                "authority_at_publication":record.authority, "lifecycle_at_publication":record.lifecycle}));
        }
        Ok(())
    }

    /// The publisher numbers the checkpoint's expert answers first, then its reviewer
    /// answers. The original receipt and immutable revision bind each slot to this job.
    fn grill_correction_group(
        &self,
        id: &str,
        job: &Job,
        discussion: &Discussion,
        question: &Question,
    ) -> Result<Option<CorrectionGroup>> {
        if !discussion.resolved(&question.id) {
            return Ok(None);
        }
        let plan = job.grill_plan.as_ref().ok_or(Error("JOB_CORRUPT"))?;
        let candidates = job
            .result
            .as_ref()
            .and_then(|r| r["candidates"].as_array())
            .ok_or(Error("JOB_CORRUPT"))?;
        let domain = Domain::new(&self.storage);
        let mut targets = Vec::new();
        for (slot, (role, _)) in discussion
            .published_answers()
            .enumerate()
            .filter(|(_, (_, answer))| answer.question == question.id)
        {
            let memory_id = grill::candidate_id(id, slot);
            let entry = candidates.get(slot).ok_or(Error("JOB_CORRUPT"))?;
            let seq = entry["revision"].as_u64().ok_or(Error("JOB_CORRUPT"))?;
            if entry["memory_id"].as_str() != Some(&memory_id)
                || self.storage.receipt(&memory_id)?.map(|r| r.commit_seq) != Some(seq)
                || !self.storage.locally_written(seq)?
            {
                return Err(Error("JOB_CORRUPT"));
            }
            let original = domain
                .revision(&memory_id, seq)?
                .ok_or(Error("JOB_CORRUPT"))?;
            if original.record.provenance.origin != Origin::AutoGrill
                || original.record.provenance.actor != Actor::Agent("auto-grill".into())
                || original.record.provenance.binding != id
                || original.record.draft.scope != plan.scope
            {
                return Err(Error("JOB_CORRUPT"));
            }
            if original.record.draft.kind != MemoryKind::Decision
                || original.record.authority != Authority::DelegatedApproved
                || original.record.lifecycle != Lifecycle::Active
            {
                return Ok(None);
            }
            let label = if role == Role::Expert {
                "expert"
            } else {
                "reviewer"
            };
            let Some(target) = current_target(&domain, &plan.scope, label, &memory_id)? else {
                return Ok(None);
            };
            targets.push(target);
        }
        if targets.len() != 2 {
            return Err(Error("JOB_CORRUPT"));
        }
        let choice = choice_id(plan, question)?;
        if let Some(active) = domain.active(&choice)? {
            // A stable ID alone cannot establish that this record was a chosen decision.
            let first = self.storage.revision_seqs(
                &active.revision.key,
                1,
                active.revision.commit_seq,
                None,
                1,
            )?;
            let first = *first.first().ok_or(Error("DOMAIN_CORRUPT"))?;
            let original = domain
                .revision(&choice, first)?
                .ok_or(Error("DOMAIN_CORRUPT"))?;
            if !self.storage.locally_written(first)?
                || original.record.provenance.origin != Origin::AutoGrill
                || original.record.provenance.actor != Actor::Agent("grill-choose".into())
                || original.record.draft.scope != plan.scope
            {
                return Ok(None);
            }
            let Some(target) = current_target(&domain, &plan.scope, "working_choice", &choice)?
            else {
                return Ok(None);
            };
            targets.push(target);
        }
        Ok(Some(CorrectionGroup {
            job_id: id.to_owned(),
            question_id: question.id.clone(),
            targets,
        }))
    }

    pub(in crate::daemon) fn correction_job(&self, id: &str) -> Result<(u64, Job)> {
        let (revision, job) = self.local_job(id)?;
        self.authorize_job(&job)?;
        if job.state != "succeeded" || job.grill_plan.is_none() {
            return Err(Error("GRILL_NOT_COMPLETE"));
        }
        Ok((revision, job))
    }

    pub(in crate::daemon) fn check_grill_correction(
        &self,
        group: &CorrectionGroup,
        replay: bool,
    ) -> Result<()> {
        if !(2..=3).contains(&group.targets.len())
            || !ipc::identifier(&group.job_id)
            || !ipc::identifier(&group.question_id)
        {
            return Err(Error("INVALID_REQUEST"));
        }
        let (revision, job) = self.correction_job(&group.job_id)?;
        // A committed group may have moved on. The patch audit checks the original
        // group and anchor through a binding a generic memory patch cannot produce.
        if !replay {
            let discussion = self.grill_checkpoint(&job, revision)?;
            let question = discussion
                .questions
                .iter()
                .find(|q| q.id == group.question_id)
                .ok_or(Error("GRILL_ANSWER_NOT_FOUND"))?;
            let current =
                self.grill_correction_group(&group.job_id, &job, &discussion, question)?;
            if current.as_ref() != Some(group) {
                return Err(Error("REVISION_CONFLICT"));
            }
        }
        Ok(())
    }

    pub(in crate::daemon) async fn choose_grill(
        self: &Arc<Self>,
        choice: Choice,
        id: String,
    ) -> Result<Value> {
        let service = self.clone();
        self.operation(async move { service.record_grill_choice(choice, id, None).await })
            .await
    }

    pub(in crate::daemon) async fn record_grill_choice(
        self: &Arc<Self>,
        choice: Choice,
        id: String,
        caller: Option<(&str, &str)>,
    ) -> Result<Value> {
        let guard = self.admission.lock().await;
        let saved = self.commit_grill_choice(&choice, id, caller).await?;
        let memory = &saved.revision.key.id;
        let revision = saved.revision.commit_seq;
        let mut receipt =
            json!({"memory_id":memory,"revision":revision,"authority":saved.record.authority});
        if saved.record.authority != Authority::DelegatedApproved
            || saved.record.lifecycle != Lifecycle::Active
        {
            return Ok(receipt);
        }
        let sync = format!("grill-sync/{memory}/{revision}");
        // Replaying a superseded choice can recover an existing job, never start a new one.
        if Domain::new(&self.storage)
            .active(memory)?
            .is_none_or(|v| v.revision.commit_seq != revision)
            && self.storage.current(&job_key(&sync))?.is_none()
        {
            return Ok(receipt);
        }
        drop(guard);
        let queued = self
            .submit_retrieval(sync.clone(), crate::retrieval::Request::Sync)
            .await;
        let _guard = self.admission.lock().await;
        let (_, job) = self.correction_job(&choice.job_id)?;
        if let Some((invocation, start)) = caller {
            self.check_grill_turn(
                invocation,
                start,
                job.grill_plan.as_ref().ok_or(Error("JOB_CORRUPT"))?,
            )
            .await?;
        }
        // Report the stable job ID. Its live state belongs to job show.
        match queued {
            Ok(job)
                if job["retrieval_target_seq"]
                    .as_u64()
                    .is_some_and(|seq| seq >= revision) =>
            {
                receipt["sync_job_id"] = json!(sync);
                receipt["resume_command"] = json!(["akasha-otsuge", "job", "show", sync]);
            }
            Ok(_) => receipt["sync_error"] = json!("INDEX_TARGET_STALE"),
            Err(error) => receipt["sync_error"] = json!(error.0),
        }
        Ok(receipt)
    }

    async fn commit_grill_choice(
        &self,
        choice: &Choice,
        id: String,
        caller: Option<(&str, &str)>,
    ) -> Result<crate::domain::MemoryView> {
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
        if let Some((invocation, start)) = caller {
            self.check_grill_turn(invocation, start, plan).await?;
        }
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
        let memory_id = choice_id(plan, question)?;
        let binding = match caller {
            Some((invocation, _)) => format!(
                "grill-choice/{}",
                hash(&serde_json::to_vec(&(invocation, choice))?)
            ),
            None => format!("grill-choice/{}", hash(&serde_json::to_vec(choice)?)),
        };
        if let Some(receipt) = self.storage.receipt(&id)? {
            let saved = domain
                .revision(&memory_id, receipt.commit_seq)?
                .ok_or(Error("IDEMPOTENCY_CONFLICT"))?;
            if saved.record.provenance.binding != binding {
                return Err(Error("IDEMPOTENCY_CONFLICT"));
            }
            return Ok(saved);
        }
        let candidates = job
            .result
            .as_ref()
            .and_then(|r| r["candidates"].as_array())
            .ok_or(Error("JOB_CORRUPT"))?;
        let mut selected = None;
        for (index, (role, answer)) in discussion
            .published_answers()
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
                runner: if caller.is_some() {
                    "native-decision"
                } else {
                    "external-cli"
                }
                .into(),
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
        Ok(saved)
    }
}

fn current_target(
    domain: &Domain<'_>,
    scope: &crate::domain::Scope,
    role: &str,
    id: &str,
) -> Result<Option<CorrectionTarget>> {
    let Some(active) = domain.active(id)? else {
        return Ok(None);
    };
    if active.record.draft.scope != *scope
        || active.record.draft.kind != MemoryKind::Decision
        || domain.memory(id)?.as_ref().map(|m| &m.revision) != Some(&active.revision)
    {
        return Ok(None);
    }
    Ok(Some(CorrectionTarget {
        role: role.to_owned(),
        memory_id: id.to_owned(),
        revision: active.revision.commit_seq,
        claim: active.record.draft.claim,
    }))
}

#[test]
fn native_answers_resume_the_same_grill_without_sending_a_partial_report() {
    let pending = native_answers(json!({"state":"running"}), "job", "start").unwrap();
    assert_eq!(
        pending["resume_action"],
        json!({"action":"answers","grill_invocation":"start"})
    );
    let large = json!({"state":"succeeded","expert":"x".repeat(16384)});
    assert_eq!(
        native_answers(large, "job", "start").unwrap(),
        json!({
            "job_id":"job","state":"succeeded","output_limited":true,
            "resume_command":["akasha-otsuge","grill","answers","job"]
        })
    );
}
