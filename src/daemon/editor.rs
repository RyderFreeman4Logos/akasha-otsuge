use super::*;
use crate::domain::{
    Domain, Generator, Ingress, MemoryEdit, MemoryKind, MemoryPatch, Origin, Policy, SourceSpan,
};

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
                service.apply_patch_locked(&patch, &id).await?,
            )?)
        })
        .await
    }

    async fn apply_patch_locked(
        &self,
        patch: &MemoryPatch,
        id: &str,
    ) -> Result<crate::storage::CommitReceipt> {
        let config = self.config.pin();
        let ingress = Ingress::agent(
            "external-editor",
            &format!("patch-cli/{}", crate::storage::hash(id.as_bytes())),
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
        memory_id: String,
        expected_revision: u64,
        claim: String,
        qualifiers: Option<crate::adapter::DecisionQualifiers>,
        id: String,
    ) -> Result<serde_json::Value> {
        crate::adapter::CallerDecision::Correct {
            memory_id: memory_id.clone(),
            revision: expected_revision,
            claim: claim.clone(),
            qualifiers: qualifiers.clone(),
        }
        .authorize_write(&invocation_id, &id)?;
        let service = self.clone();
        self.operation(async move {
            let saved = {
                let _guard = service.admission.lock().await;
                let (caller_scope, turn) = service.current_turn_by_id(&invocation_id).await?;
                let evidence: Vec<SourceSpan> = serde_json::from_value(turn["sources"].clone())?;
                let context = jobs::context()?;
                let domain = Domain::new(&service.storage);
                domain.permission(&context, None)?;
                let old = domain.revision(&memory_id, expected_revision)?.ok_or(Error("REVISION_CONFLICT"))?;
                let mut draft = old.record.draft;
                domain.permission(&context, Some(&draft.scope))?;
                if !caller_scope.contains(&draft.scope) {
                    return Err(Error("SCOPE_DENIED"));
                }
                if draft.kind != MemoryKind::Decision {
                    return Err(Error("INVALID_MEMORY"));
                }
                for span in &evidence {
                    let source = domain.source(&span.event_id, span.revision)?;
                    if !source.payload.scope.contains(&draft.scope) {
                        return Err(Error("SCOPE_DENIED"));
                    }
                    if !draft.source_spans.contains(span) {
                        draft.source_spans.push(span.clone());
                    }
                }
                draft.claim = claim;
                if let Some(qualifiers) = qualifiers {
                    if let Some(conditions) = qualifiers.conditions {
                        draft.conditions = conditions;
                    }
                    if let Some(assumptions) = qualifiers.assumptions {
                        draft.assumptions = assumptions;
                    }
                }
                // Retrying an already committed patch must reproduce its original digest.
                let expires_at_ms = if service.storage.receipt(&id)?.is_some() {
                    domain.show_patch(&context, &id).await
                        .map_err(|error| if error.code == "PATCH_NOT_FOUND" { Error("IDEMPOTENCY_CONFLICT") } else { error.into() })?
                        ["patch"]["expires_at_ms"].as_u64().ok_or(Error("DOMAIN_CORRUPT"))?
                } else {
                    ipc::now_ms()?.saturating_add(3_600_000)
                };
                let patch = MemoryPatch {
                    scope: draft.scope.clone(),
                    changes: vec![MemoryEdit { memory_id: memory_id.clone(), expected_revision, draft }],
                    reason: format!("Conversational correction from {invocation_id}"),
                    evidence,
                    expires_at_ms,
                };
                let receipt = service.apply_patch_locked(&patch, &id).await?;
                domain.revision(&memory_id, receipt.commit_seq)?.ok_or(Error("DOMAIN_CORRUPT"))?
            };
            let revision = saved.revision.commit_seq;
            let mut receipt = json!({"memory_id":memory_id,"revision":revision,"authority":saved.record.authority,
                "lifecycle":saved.record.lifecycle,"patch_id":id});
            let sync_id = format!("decision-sync/{}/{}", crate::storage::hash(id.as_bytes()), revision);
            let retry_id = format!("decision-sync/retry/{}", crate::storage::hash(sync_id.as_bytes()));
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
            if receipt.get("sync_error").is_some() {
                service.authorize_correction_receipt(&invocation_id, &id).await?;
            }
            Ok(receipt)
        }).await
    }

    pub(super) async fn authorize_correction_receipt(
        &self,
        invocation: &str,
        patch: &str,
    ) -> Result<()> {
        let _guard = self.admission.lock().await;
        self.current_turn_by_id(invocation).await?;
        Domain::new(&self.storage)
            .show_patch(&jobs::context()?, patch)
            .await?;
        Ok(())
    }
}
