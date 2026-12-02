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
            service.apply_patch_locked(&patch, &id).await
        })
        .await
    }

    async fn apply_patch_locked(&self, patch: &MemoryPatch, id: &str) -> Result<serde_json::Value> {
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
        Ok(serde_json::to_value(receipt)?)
    }

    pub(super) async fn correct_decision(
        self: &Arc<Self>,
        invocation_id: String,
        memory_id: String,
        expected_revision: u64,
        claim: String,
        id: String,
    ) -> Result<serde_json::Value> {
        let service = self.clone();
        self.operation(async move {
            let (revision, authority, lifecycle) = {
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
                let revision = receipt["commit_seq"].as_u64().ok_or(Error("DOMAIN_CORRUPT"))?;
                let saved = domain.revision(&memory_id, revision)?.ok_or(Error("DOMAIN_CORRUPT"))?;
                (revision, saved.record.authority, saved.record.lifecycle)
            };
            let sync_id = format!("decision-sync/{}/{}", crate::storage::hash(id.as_bytes()), revision);
            let sync = service.submit_retrieval(sync_id.clone(), crate::retrieval::Request::Sync).await?;
            Ok(json!({"memory_id": memory_id, "revision": revision, "authority":authority,
                "lifecycle":lifecycle,"patch_id": id, "sync_job_id":sync_id, "sync_state":sync["state"]}))
        }).await
    }
}
