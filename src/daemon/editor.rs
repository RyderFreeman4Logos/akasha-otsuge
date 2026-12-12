use super::*;
use crate::domain::{
    Domain, Generator, Ingress, MemoryEdit, MemoryKind, MemoryPatch, Origin, Policy, SourceSpan,
};

fn correction_prefix(patch: &str, invocation: &str, grill_job: Option<&str>) -> Result<String> {
    let fields = serde_json::to_vec(&(patch, invocation, grill_job))?;
    Ok(format!("correction/{}/", crate::storage::hash(&fields)))
}

impl Service {
    pub(super) async fn apply_patch(
        self: &Arc<Self>,
        patch: MemoryPatch,
        id: String,
    ) -> Result<serde_json::Value> {
        let service = self.clone();
        self.operation(async move {
            let _guard = service.admission.lock().await;
            Ok(serde_json::to_value(
                service.apply_patch_locked(&patch, &id, None).await?,
            )?)
        })
        .await
    }

    async fn apply_patch_locked(
        &self,
        patch: &MemoryPatch,
        id: &str,
        correction_binding: Option<String>,
    ) -> Result<crate::storage::CommitReceipt> {
        let binding = correction_binding
            .unwrap_or_else(|| format!("patch-cli-v2/{}", crate::storage::hash(id.as_bytes())));
        let config = self.config.pin();
        let ingress = Ingress::agent(
            "external-editor",
            &binding,
            patch.scope.clone(),
            Origin::MemoryEdit,
            Generator {
                runner: "external-cli".into(),
                model: "unspecified".into(),
                prompt_version: "memory-patch-v1".into(),
            },
        )?;
        let policy = Policy {
            revision: format!("memory-patch/{}", config.resolved().digest()),
            config_generation: config.generation(),
            mode: config.resolved().config().review.mode,
            scope: patch.scope.clone(),
            adopt_explicit_decisions: false,
        };
        let receipt = Domain::new(&self.storage)
            .apply_patch(
                &jobs::context()?,
                id,
                patch,
                &ingress,
                &policy,
                ipc::now_ms()?,
            )
            .await?;
        self.wake_jobs();
        Ok(receipt)
    }

    pub(super) async fn correct_decision(
        self: &Arc<Self>,
        invocation_id: String,
        correction: crate::adapter::DecisionCorrection,
        id: String,
    ) -> Result<serde_json::Value> {
        crate::adapter::CallerDecision::Correct(correction.clone())
            .authorize_write(&invocation_id, &id)?;
        let service = self.clone();
        self.operation(async move {
            let memory_id = &correction.memory_id;
            let expected_revision = correction.revision;
            let grill_group = correction.grill_group.as_ref();
            let grill_job = grill_group.map(|group| group.job_id.as_str());
            let (saved, changed) = {
                let _guard = service.admission.lock().await;
                let (caller_scope, turn) = service.current_turn_by_id(&invocation_id).await?;
                let evidence: Vec<SourceSpan> = serde_json::from_value(turn["sources"].clone())?;
                let context = jobs::context()?;
                let domain = Domain::new(&service.storage);
                domain.permission(&context, None)?;
                let replay = service.storage.receipt(&id)?.is_some();
                let mut reason = format!("Conversational correction from {invocation_id}");
                let mut grill_binding = None;
                let targets = if let Some(group) = grill_group {
                    service.check_grill_correction(group, replay)?;
                    if !group.targets.iter().any(|target| {
                        target.memory_id == *memory_id && target.revision == expected_revision
                    }) {
                        return Err(Error("REVISION_CONFLICT"));
                    }
                    let identity = serde_json::to_vec(&(memory_id, expected_revision, group))?;
                    grill_binding = Some(crate::storage::hash(&identity));
                    reason.push_str(&format!(" (Grill {} question {})", group.job_id, group.question_id));
                    group.targets.iter()
                        .map(|target| (target.memory_id.as_str(), target.revision))
                        .collect()
                } else {
                    vec![(memory_id.as_str(), expected_revision)]
                };
                let changes: Vec<_> = targets.into_iter()
                    .map(|target| correction_edit(&domain, &context, &caller_scope, &evidence, &correction, target))
                    .collect::<Result<_>>()?;
                // Retrying an already committed patch must reproduce its original digest.
                let mut binding = correction_prefix(&id, &invocation_id, grill_job)?;
                binding.push_str(grill_binding.as_deref().unwrap_or("single"));
                let expires_at_ms = if replay {
                    let (original, saved_binding) = domain.local_edit(&context, &id).await
                        .map_err(|error| if error.code == "PATCH_NOT_FOUND" { Error("IDEMPOTENCY_CONFLICT") } else { error.into() })?;
                    // Rebuild the pre-upgrade provenance for the domain digest check.
                    if saved_binding != binding {
                        let key = crate::storage::hash(id.as_bytes());
                        binding = match grill_binding {
                            Some(anchor) => format!("grill-correction/{key}/{anchor}"),
                            None => format!("patch-cli/{key}"),
                        };
                        if saved_binding != binding {
                            return Err(Error("IDEMPOTENCY_CONFLICT"));
                        }
                    }
                    original.expires_at_ms
                } else {
                    ipc::now_ms()?.saturating_add(3_600_000)
                };
                let patch = MemoryPatch {
                    scope: changes[0].draft.scope.clone(),
                    changes,
                    reason,
                    evidence,
                    expires_at_ms,
                };
                let receipt = service.apply_patch_locked(&patch, &id, Some(binding)).await?;
                let saved = domain.revision(memory_id, receipt.commit_seq)?.ok_or(Error("DOMAIN_CORRUPT"))?;
                let mut changed = Vec::new();
                if let Some(group) = grill_group {
                    for target in &group.targets {
                        let view = domain.revision(&target.memory_id, receipt.commit_seq)?
                            .ok_or(Error("DOMAIN_CORRUPT"))?;
                        changed.push(json!({
                            "role": target.role, "memory_id": target.memory_id, "previous_revision": target.revision,
                            "revision": receipt.commit_seq, "authority": view.record.authority, "lifecycle": view.record.lifecycle
                        }));
                    }
                }
                (saved, changed)
            };
            let revision = saved.revision.commit_seq;
            let mut receipt = json!({"memory_id":memory_id,"revision":revision,"authority":saved.record.authority,
                "lifecycle":saved.record.lifecycle,"patch_id":id});
            if let Some(job_id) = grill_job {
                receipt["grill_job_id"] = json!(job_id);
                receipt["targets"] = json!(changed);
            }
            let sync_id = format!("decision-sync/{}/{}", crate::storage::hash(id.as_bytes()), revision);
            let retry_id = format!("{}{}", ipc::CORRECTION_RETRY_PREFIX, crate::storage::hash(sync_id.as_bytes()));
            for (attempt, job_id) in [sync_id, retry_id].into_iter().enumerate() {
                match service.submit_retrieval(job_id.clone(), crate::retrieval::Request::Sync).await {
                    Ok(job) => {
                        let state = job["state"].as_str().unwrap_or("unknown");
                        let error = match (state, job["retrieval_target_seq"].as_u64()) {
                            ("failed" | "cancelled", _) => Some(job["error"].as_str().unwrap_or("JOB_FAILED")),
                            ("queued" | "running" | "succeeded", Some(target)) if target >= revision => None,
                            ("queued" | "running" | "succeeded", Some(_)) => Some("INDEX_TARGET_STALE"),
                            _ => Some("JOB_CORRUPT"),
                        };
                        if error.is_some() && attempt == 0 { continue; }
                        receipt["sync_job_id"] = json!(job_id);
                        receipt["sync_state"] = json!(state);
                        if let Some(code) = error {
                            receipt["sync_error"] = json!(code);
                            receipt["sync_recovery"] = json!("new_index_sync");
                        }
                    }
                    Err(error) => {
                        receipt["sync_state"] = json!("not_queued");
                        receipt["sync_error"] = json!(error.0);
                    }
                }
                break;
            }
            service.authorize_correction_receipt(&invocation_id, &id, grill_job).await?;
            Ok(receipt)
        }).await
    }

    pub(super) async fn authorize_correction_receipt(
        &self,
        invocation: &str,
        patch: &str,
        grill_job: Option<&str>,
    ) -> Result<()> {
        let _guard = self.admission.lock().await;
        let (scope, turn) = self.current_turn_by_id(invocation).await?;
        let domain = Domain::new(&self.storage);
        let (edit, binding) = domain.local_edit(&jobs::context()?, patch).await?;
        let key = crate::storage::hash(patch.as_bytes());
        if !scope.contains(&edit.scope)
            || serde_json::to_value(&edit.evidence)? != turn["sources"]
            || (invocation.starts_with("current-turn/decision/")
                && crate::adapter::CallerDecision::key(invocation) != patch)
        {
            return Err(Error("BINDING_CONFLICT"));
        }
        if binding.starts_with(&correction_prefix(patch, invocation, grill_job)?) {
            if let Some(id) = grill_job {
                self.correction_job(id)?;
            }
        } else if binding.starts_with(&format!("grill-correction/{key}/")) {
            // Group corrections always put an original proposal first, even for a
            // reviewer anchor. Later edits can replace the live record's provenance.
            let first = edit.changes.first().ok_or(Error("DOMAIN_CORRUPT"))?;
            let original = self
                .storage
                .receipt(&first.memory_id)?
                .ok_or(Error("DOMAIN_CORRUPT"))?;
            let proposal = domain
                .revision(&first.memory_id, original.commit_seq)?
                .ok_or(Error("DOMAIN_CORRUPT"))?;
            let source = &proposal.record.provenance;
            if source.origin != Origin::AutoGrill
                || source.actor != crate::domain::Actor::Agent("auto-grill".into())
                || proposal.previous.is_some()
                || !original.revisions.contains(&proposal.revision)
                || !self.storage.locally_written(original.commit_seq)?
            {
                return Err(Error("DOMAIN_CORRUPT"));
            }
            if grill_job != Some(source.binding.as_str()) {
                return Err(Error("BINDING_CONFLICT"));
            }
            let (revision, job) = self.correction_job(&source.binding)?;
            if !self
                .grill_checkpoint(&job, revision)?
                .questions
                .iter()
                .any(|question| {
                    edit.reason
                        == format!(
                            "Conversational correction from {invocation} (Grill {} question {})",
                            source.binding, question.id
                        )
                })
            {
                return Err(Error("BINDING_CONFLICT"));
            }
        } else {
            let [change] = edit.changes.as_slice() else {
                return Err(Error("BINDING_CONFLICT"));
            };
            if grill_job.is_some()
                || binding != format!("patch-cli/{key}")
                || edit.scope != change.draft.scope
                || edit.reason != format!("Conversational correction from {invocation}")
            {
                return Err(Error("BINDING_CONFLICT"));
            }
            // Old generic patches shared this binding. Require an edit that the
            // bound action could actually have made from the original revision.
            let context = jobs::context()?;
            let valid = legacy_actions(change)
                .find(|action| {
                    !invocation.starts_with("current-turn/decision/")
                        || crate::adapter::CallerDecision::Correct(action.clone())
                            .verify_action(invocation)
                            .is_ok()
                })
                .ok_or(Error("BINDING_CONFLICT"))?;
            let rebuilt = correction_edit(
                &domain,
                &context,
                &scope,
                &edit.evidence,
                &valid,
                (&change.memory_id, change.expected_revision),
            )?;
            if rebuilt.draft != change.draft {
                return Err(Error("BINDING_CONFLICT"));
            }
        }
        Ok(())
    }
}

// A native action hashes omitted and explicitly unchanged qualifiers differently.
// The audit stores the resulting draft, so only five encodings are possible.
fn legacy_actions(change: &MemoryEdit) -> impl Iterator<Item = crate::adapter::DecisionCorrection> {
    use crate::adapter::{DecisionCorrection, DecisionQualifiers};
    [
        Some((true, true)),
        None,
        Some((true, false)),
        Some((false, true)),
        Some((false, false)),
    ]
    .into_iter()
    .map(move |fields| DecisionCorrection {
        memory_id: change.memory_id.clone(),
        revision: change.expected_revision,
        claim: change.draft.claim.clone(),
        qualifiers: fields.map(|(conditions, assumptions)| DecisionQualifiers {
            conditions: conditions.then(|| change.draft.conditions.clone()),
            assumptions: assumptions.then(|| change.draft.assumptions.clone()),
        }),
        grill_group: None,
    })
}

fn correction_edit(
    domain: &Domain<'_>,
    context: &crate::domain::ReadContext,
    caller_scope: &crate::domain::Scope,
    evidence: &[SourceSpan],
    correction: &crate::adapter::DecisionCorrection,
    (target, revision): (&str, u64),
) -> Result<MemoryEdit> {
    let old = domain
        .revision(target, revision)?
        .ok_or(Error("REVISION_CONFLICT"))?;
    let mut draft = old.record.draft;
    domain.permission(context, Some(&draft.scope))?;
    if !caller_scope.contains(&draft.scope) {
        return Err(Error("SCOPE_DENIED"));
    }
    if draft.kind != MemoryKind::Decision {
        return Err(Error("INVALID_MEMORY"));
    }
    for span in evidence {
        let source = domain.source(&span.event_id, span.revision)?;
        if !source.payload.scope.contains(&draft.scope) {
            return Err(Error("SCOPE_DENIED"));
        }
        if !draft.source_spans.contains(span) {
            draft.source_spans.push(span.clone());
        }
    }
    correction.claim.clone_into(&mut draft.claim);
    if let Some(qualifiers) = &correction.qualifiers {
        if let Some(conditions) = &qualifiers.conditions {
            draft.conditions.clone_from(conditions);
        }
        if let Some(assumptions) = &qualifiers.assumptions {
            draft.assumptions.clone_from(assumptions);
        }
    }
    Ok(MemoryEdit {
        memory_id: target.to_owned(),
        expected_revision: revision,
        draft,
    })
}
