use super::*;

impl Service {
    pub(in crate::daemon) async fn run_caller_decision(
        self: &Arc<Self>,
        invocation: &str,
        action: crate::adapter::CallerDecision,
    ) -> Result<Value> {
        let key = format!(
            "caller-decision/{}",
            crate::storage::hash(invocation.as_bytes())
        );
        match action {
            crate::adapter::CallerDecision::Grill { project } => {
                self.start_bound_grill(invocation, project, None, key).await
            }
            crate::adapter::CallerDecision::Correct {
                memory_id,
                revision,
                claim,
            } => {
                self.correct_decision(invocation.to_owned(), memory_id, revision, claim, key)
                    .await
            }
        }
    }
    pub(in crate::daemon) async fn current_turn_by_id(
        &self,
        id: &str,
    ) -> Result<(crate::domain::Scope, Value)> {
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
