use super::*;
use crate::config::deadline::Deadline;
use crate::retrieval::{Index, Request as RetrievalRequest};
use std::sync::atomic::{AtomicU64, Ordering};

#[path = "retrieval/search.rs"]
mod search;

struct IndexBuild<'a>(&'a AtomicU64);
impl Drop for IndexBuild<'_> {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::Release);
    }
}

impl Service {
    pub(in crate::daemon) async fn submit_retrieval(
        self: &Arc<Self>,
        id: String,
        plan: RetrievalRequest,
    ) -> Result<Value> {
        plan.validate()?;
        self.submit_job(id, JobInput::Retrieval(plan)).await
    }

    pub(in crate::daemon) fn retrieval_snapshot(
        &self,
        generation: u64,
    ) -> Result<Arc<crate::config::Snapshot<()>>> {
        let checkpoint = configuration::load(
            &self.storage,
            &format!("daemon/config-generation/{generation:020}"),
        )?
        .ok_or(Error("CONFIG_CORRUPT"))?;
        Ok(crate::config::ConfigManager::restore(checkpoint, |_| Ok(()))?.pin())
    }
    pub(super) fn query_vector_snapshot(
        &self,
        requested: &Arc<crate::config::Snapshot<()>>,
    ) -> Result<Arc<crate::config::Snapshot<()>>> {
        if let Some(vector) = Index::status(&self.storage, requested.resolved())?.vector
            && let Some(active) = crate::retrieval::active_vector(&self.storage)?
            && active.generation != vector.generation
            && active.config_generation <= requested.generation()
        {
            let previous = self.retrieval_snapshot(active.config_generation)?;
            let vector = Index::status(&self.storage, previous.resolved())?
                .vector
                .ok_or(Error("INDEX_CORRUPT"))?;
            if vector.generation != active.generation {
                return Err(Error("INDEX_CORRUPT"));
            }
            return Ok(previous);
        }
        Ok(requested.clone())
    }

    async fn index_cache(
        &self,
        id: &str,
        workflow: &Deadline,
    ) -> Result<tokio::sync::MutexGuard<'_, crate::retrieval::IndexCache>> {
        tokio::select! {
            guard=self.search_index.lock()=>Ok(guard),
            code=self.model_cancelled(id)=>Err(Error(code)),
            _=tokio::time::sleep(workflow.remaining())=>Err(Error("WORKFLOW_TIMEOUT")),
        }
    }

    async fn index_owner(
        &self,
        id: &str,
        workflow: &Deadline,
    ) -> Result<Arc<crate::retrieval::IndexOwner>> {
        let mut cache = self.index_cache(id, workflow).await?;
        Ok(cache.owner(self.config.pin().resolved()).await?)
    }

    pub(super) async fn retrieval_index(
        &self,
        id: &str,
        workflow: &Deadline,
    ) -> Result<Arc<Index>> {
        let mut cache = self.index_cache(id, workflow).await?;
        let owner = cache.owner(self.config.pin().resolved()).await?;
        if let Some(index) = &cache.published {
            return Ok(index.clone());
        }
        let index = Arc::new(
            Index::open_generation(owner, crate::retrieval::status(&self.storage)?, false).await?,
        );
        cache.published = Some(index.clone());
        Ok(index)
    }

    fn authorize_index_work(&self, id: &str, workflow: &Deadline) -> crate::storage::Result<()> {
        let (_, job) = self
            .job(id)
            .map_err(|e| crate::storage::StorageError::new(e.0))?;
        if job.state != "running" || job.lease_owner.as_deref() != Some(&self.instance) {
            return Err(crate::storage::StorageError::new("LEASE_LOST"));
        }
        self.authorize_job(&job)
            .map_err(|e| crate::storage::StorageError::new(e.0))?;
        let code = if job.cancel_requested {
            Some("CANCELLED")
        } else if self.stopping.load(Ordering::Acquire) {
            Some("INDEX_INTERRUPTED")
        } else if workflow.expired().is_some() {
            Some("WORKFLOW_TIMEOUT")
        } else {
            None
        };
        code.map_or(Ok(()), |code| Err(crate::storage::StorageError::new(code)))
    }

    async fn native_index_slot(
        &self,
        id: &str,
        workflow: &Deadline,
    ) -> Result<tokio::sync::OwnedSemaphorePermit> {
        let _guard = self.admission.lock().await;
        self.authorize_index_work(id, workflow)?;
        let config = self.config.pin();
        let max = config.resolved().config().runtime.max_concurrent_jobs;
        if MAX_RUNNING - self.native_index_slots.available_permits() >= max {
            return Err(Error("RESOURCE_BUSY"));
        }
        self.native_index_slots
            .clone()
            .try_acquire_owned()
            .map_err(|_| Error("RESOURCE_BUSY"))
    }

    async fn finish_rebuild(
        &self,
        id: &str,
        workflow: &Deadline,
        index: &Arc<Index>,
        progress: &crate::retrieval::Status,
        generation: u64,
        target: u64,
    ) -> Result<()> {
        let mut owned = self.index_cache(id, workflow).await?;
        let authorize = || self.authorize_index_work(id, workflow);
        // Existing reads own their Arc until their last native query completes.
        while owned.published.as_ref().is_some_and(|cached| {
            Arc::strong_count(cached) > 1 + usize::from(Arc::ptr_eq(index, cached))
        }) {
            authorize()?;
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        if index.is_pending() {
            // Publication can commit before reporting an error. Reopen the durable winner.
            owned.published = None;
            Index::publish_rebuild(
                &index.owner,
                &self.storage,
                progress,
                generation,
                target,
                &authorize,
            )
            .await?;
        }
        index
            .owner
            .finish_retirement(&self.storage, generation, &authorize)
            .await?;
        Ok(())
    }

    pub(super) async fn resume_index_retirement(
        &self,
        pause: &std::sync::atomic::AtomicBool,
    ) -> Result<()> {
        let pending = crate::retrieval::pending_rebuild(&self.storage)?;
        if let Some(pending) = &pending
            && !pending.discarding
            && (pending.generation != crate::retrieval::status(&self.storage)?.generation
                || crate::retrieval::publication(&self.storage, &pending.generation)?.is_none())
        {
            return Ok(());
        }
        let _builder = self
            .index_builder
            .try_lock()
            .map_err(|_| Error("RESOURCE_BUSY"))?;
        let config = self.config.pin();
        let authorize = || {
            if self.stopping.load(Ordering::Acquire) || self.storage_reopen_required() {
                return Err(crate::storage::StorageError::new("INDEX_INTERRUPTED"));
            }
            if pause.load(Ordering::Acquire)
                || (pending.as_ref().is_none_or(|p| p.discarding)
                    && self.config.pin().generation() != config.generation())
            {
                return Err(crate::storage::StorageError::new("RESOURCE_BUSY"));
            }
            Ok(())
        };
        authorize()?;
        let owner = {
            let mut cache = self
                .search_index
                .try_lock()
                .map_err(|_| Error("RESOURCE_BUSY"))?;
            if cache
                .published
                .as_ref()
                .is_some_and(|index| Arc::strong_count(index) > 1)
            {
                return Err(Error("RESOURCE_BUSY"));
            }
            // Exclude detached old reads at the handover. All later readers open the
            // published generation; the builder guards it until the sweep has finished.
            let _slots = self
                .native_index_slots
                .clone()
                .try_acquire_many_owned(MAX_RUNNING as u32)
                .map_err(|_| Error("RESOURCE_BUSY"))?;
            let Some(pending) = &pending else {
                if let Some(index) = &cache.published {
                    let context = context()?;
                    let scope = owner_scope();
                    index
                        .prune_deferred(&self.storage, &config, &|| {
                            authorize()?;
                            Domain::new(&self.storage)
                                .permission(&context, Some(&scope))
                                .map(|_| ())
                        })
                        .await?;
                }
                return Ok(());
            };
            let owner = cache.owner(config.resolved()).await?;
            if pending.discarding {
                let prior_config = |generation, before| {
                    let key = RecordKey {
                        kind: RecordKind::State,
                        id: format!("daemon/config-generation/{generation:020}"),
                    };
                    let Some(row) = self.storage.current(&key)? else {
                        return Ok(None);
                    };
                    if row.previous.is_some()
                        || row.commit_seq >= before
                        || !self.storage.locally_written(row.commit_seq)?
                    {
                        return Ok(None);
                    }
                    self.retrieval_snapshot(generation)
                        .map(Some)
                        .map_err(|e| crate::storage::StorageError::new(e.0))
                };
                Index::resume_discard(&self.storage, &owner, &config, prior_config, &authorize)
                    .await?;
                return Ok(());
            }
            cache.published = None;
            owner
        };
        owner
            .finish_retirement(&self.storage, config.generation(), &authorize)
            .await?;
        Ok(())
    }

    async fn retrieval_result(self: &Arc<Self>, id: &str, workflow: &Deadline) -> Result<Value> {
        let (plan, config, target, vector_generation) = {
            let _guard = self.admission.lock().await;
            let (_, job) = self.job(id)?;
            self.authorize_job(&job)?;
            let restored = self.retrieval_snapshot(job.config_generation)?;
            if restored.resolved().digest() != job.config_digest {
                return Err(Error("CONFIG_CORRUPT"));
            }
            (
                job.retrieval_plan.ok_or(Error("JOB_CORRUPT"))?,
                restored,
                job.retrieval_target_seq,
                job.retrieval_vector_config_generation,
            )
        };
        let maintenance = if matches!(plan, RetrievalRequest::Sync | RetrievalRequest::Rebuild) {
            let acquire = async {
                let builder = self.index_builder.lock().await;
                let slot = self.native_index_slot(id, workflow).await?;
                self.check_index_space(&config).await?;
                self.authorize_index_work(id, workflow)?;
                Ok::<_, Error>((builder, slot))
            };
            Some(tokio::select! {
                guards=acquire=>guards?,
                code=self.model_cancelled(id)=>return Err(Error(code)),
                _=tokio::time::sleep(workflow.remaining())=>return Err(Error("WORKFLOW_TIMEOUT")),
            })
        } else {
            None
        };
        let pending = if maintenance.is_some() {
            let mut prior = crate::retrieval::pending_rebuild(&self.storage)?;
            let published = crate::retrieval::status(&self.storage)?.generation;
            let activated = prior.as_ref().is_some_and(|p| p.generation == published);
            let sealed =
                activated && crate::retrieval::publication(&self.storage, &published)?.is_some();
            // A legacy Sync can keep its readable generation; only a new verified
            // Rebuild can retire the tables of a publication with no native witness.
            let mut replace = activated && !sealed;
            if activated {
                prior = None;
            }
            if matches!(plan, RetrievalRequest::Rebuild) || sealed {
                let mut cache = self
                    .search_index
                    .try_lock()
                    .map_err(|_| Error("RESOURCE_BUSY"))?;
                if cache
                    .published
                    .as_ref()
                    .is_some_and(|index| Arc::strong_count(index) > 1)
                {
                    return Err(Error("RESOURCE_BUSY"));
                }
                if sealed {
                    let owner = cache.owner(self.config.pin().resolved()).await?;
                    let authorize = || self.authorize_index_work(id, workflow);
                    match owner
                        .finish_retirement(&self.storage, config.generation(), &authorize)
                        .await
                    {
                        Ok(()) => (),
                        Err(error)
                            if matches!(plan, RetrievalRequest::Rebuild)
                                && matches!(
                                    error.code,
                                    "INDEX_CORRUPT" | "INDEX_MISSING" | "INDEX_IO"
                                ) =>
                        {
                            replace = true
                        }
                        Err(error) => return Err(error.into()),
                    }
                }
            }
            if matches!(plan, RetrievalRequest::Rebuild) {
                let authorize = || self.authorize_index_work(id, workflow);
                Some(if replace {
                    Index::fresh_rebuild(&self.storage, id, config.generation(), &authorize).await?
                } else {
                    Index::start_rebuild(&self.storage, id, config.generation(), &authorize).await?
                })
            } else {
                prior
            }
        } else {
            None
        };
        let needs_retirement = pending.is_some();
        let index = match pending {
            Some(progress)
                if progress.generation != crate::retrieval::status(&self.storage)?.generation =>
            {
                let owner = self.index_owner(id, workflow).await?;
                Arc::new(
                    Index::open_candidate(
                        &self.storage,
                        &owner,
                        &config,
                        progress,
                        id,
                        matches!(plan, RetrievalRequest::Rebuild),
                        &|| self.authorize_index_work(id, workflow),
                    )
                    .await?,
                )
            }
            _ => self.retrieval_index(id, workflow).await?,
        };
        if workflow.expired().is_some() {
            return Err(Error("WORKFLOW_TIMEOUT"));
        }
        match plan {
            RetrievalRequest::Sync | RetrievalRequest::Rebuild => {
                let target = target.ok_or(Error("JOB_CORRUPT"))?;
                let mut candidate = index;
                let mut retry = matches!(plan, RetrievalRequest::Rebuild);
                loop {
                    let result = self
                        .maintain_index(id, workflow, &candidate, &config, target, needs_retirement)
                        .await;
                    if !candidate.is_pending()
                        || !matches!(
                            &result,
                            Err(Error("INDEX_IO" | "INDEX_CORRUPT" | "INDEX_MISSING"))
                        )
                    {
                        return result;
                    }
                    let authorize = || self.authorize_index_work(id, workflow);
                    if !candidate
                        .mark_damaged_candidate(&self.storage, config.generation(), &authorize)
                        .await?
                        || !retry
                    {
                        return result;
                    }
                    retry = false;
                    let damaged = crate::retrieval::pending_rebuild(&self.storage)?
                        .ok_or(Error("INDEX_NOT_READY"))?;
                    let owner = self.index_owner(id, workflow).await?;
                    drop(candidate);
                    candidate = Arc::new(
                        Index::open_candidate(
                            &self.storage,
                            &owner,
                            &config,
                            damaged,
                            id,
                            false,
                            &authorize,
                        )
                        .await?,
                    );
                }
            }
            plan @ RetrievalRequest::Search { .. } => {
                self.search(id, workflow, index, config, vector_generation, plan)
                    .await
            }
        }
    }

    async fn maintain_index(
        &self,
        id: &str,
        workflow: &Deadline,
        index: &Arc<Index>,
        config: &crate::config::Snapshot<()>,
        target: u64,
        needs_retirement: bool,
    ) -> Result<Value> {
        let context = context()?;
        let scope = owner_scope();
        let authorize = || {
            Domain::new(&self.storage)
                .permission(&context, Some(&scope))
                .map(|_| ())
        };
        self.index_epoch.fetch_add(1, Ordering::Release);
        let _epoch = IndexBuild(&self.index_epoch);
        index.set_deferred_prune(None).await;
        let backlog = Index::remaining_sync(&self.storage, config.resolved(), target, false)?;
        let check = || {
            self.authorize_index_work(id, workflow)?;
            self.storage
                .check_index_space(&config.resolved().config().paths.data_dir)
        };
        let mut lexical_mode =
            crate::retrieval::SyncMode::for_backlog(backlog, backlog == target, &check);
        let mut vector_mode =
            crate::retrieval::SyncMode::for_backlog(backlog, backlog == target, &check);
        let bulk = lexical_mode.bulk();
        let mut windows_since_maintenance = 0u8;
        let mut pruned_versions = [None, None];
        loop {
            {
                let _guard = self.admission.lock().await;
                let (_, job) = self.job(id)?;
                self.authorize_job(&job)?;
                if job.cancel_requested {
                    return Err(Error("CANCELLED"));
                }
                if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                    return Err(Error("INDEX_INTERRUPTED"));
                }
                if workflow.expired().is_some() {
                    return Err(Error("WORKFLOW_TIMEOUT"));
                }
            }
            self.check_index_space(config).await?;
            self.authorize_index_work(id, workflow)?;
            let (mut progress, window) = index
                .sync_window(
                    &self.storage,
                    target,
                    config.generation(),
                    &mut lexical_mode,
                    &authorize,
                )
                .await?;
            // Keep the writer's pinned vector even if a search opens another generation.
            let vector = if config.resolved().config().retrieval.embedding.is_some() {
                Some(index.vector_index(&self.storage, config.resolved()).await?)
            } else {
                None
            };
            if let Some(vector) = &vector {
                progress.vector = Some(
                    match vector
                        .sync_batch(
                            &self.storage,
                            target,
                            window,
                            config,
                            &self.providers,
                            &mut vector_mode,
                            workflow,
                            || self.model_cancelled(id),
                            &authorize,
                        )
                        .await
                    {
                        Ok(progress) => progress,
                        Err(err) if err.code == "INDEX_INPUT_CHANGED" => continue,
                        Err(err) => return Err(err.into()),
                    },
                );
            }
            let complete = progress.lexical_watermark >= target
                && progress
                    .vector
                    .as_ref()
                    .is_none_or(|v| v.watermark >= target);
            windows_since_maintenance = windows_since_maintenance.saturating_add(1);
            let mut deferred = false;
            if complete || windows_since_maintenance >= 32 {
                let authorize_native = || {
                    authorize()?;
                    self.authorize_index_work(id, workflow)
                };
                let vector = vector.as_deref();
                index
                    .maintain_tables(vector, bulk, &authorize_native)
                    .await?;
                windows_since_maintenance = 0;
                if index.is_pending() {
                    index
                        .prune_versions(vector, &mut pruned_versions, complete, &authorize_native)
                        .await?;
                } else if let Ok(owned) = self.search_index.try_lock()
                    && owned.published.as_ref().is_some_and(|cached| {
                        Arc::ptr_eq(cached, index) && Arc::strong_count(cached) == 2
                    })
                {
                    // New readers wait for native pruning behind this cache lock.
                    index
                        .prune_versions(vector, &mut pruned_versions, complete, &authorize_native)
                        .await?;
                } else {
                    deferred = complete;
                }
            }
            if complete {
                if index.is_pending() {
                    index
                        .check_candidate_files(&|| self.authorize_index_work(id, workflow))
                        .await?;
                }
                crate::retrieval::activate_vector(
                    &self.storage,
                    &progress,
                    config,
                    target,
                    &|| {
                        authorize()?;
                        self.authorize_index_work(id, workflow)
                    },
                )
                .await?;
                if needs_retirement {
                    self.finish_rebuild(
                        id,
                        workflow,
                        index,
                        &progress,
                        config.generation(),
                        target,
                    )
                    .await?;
                    progress = Index::status(&self.storage, config.resolved())?;
                }
                if deferred {
                    index.set_deferred_prune(Some(config.generation())).await;
                }
                return Ok(serde_json::to_value(progress)?);
            }
        }
    }

    pub(super) async fn execute_retrieval(
        self: &Arc<Self>,
        id: String,
        workflow: Deadline,
    ) -> Result<()> {
        let outcome = self.retrieval_result(&id, &workflow).await;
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
            Ok(value) => {
                job.result = Some(value);
                if workflow.expired().is_some() {
                    self.finish_job(job, revision, "failed", Some("WORKFLOW_TIMEOUT"))
                        .await
                } else {
                    // Joining this worker already wakes the scheduler.
                    self.finish_and_notify_observers(job, revision, "succeeded", None)
                        .await
                }
            }
            Err(error) => {
                self.finish_job(job, revision, "failed", Some(error.0))
                    .await
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::{fixture, service_at};
    use super::*;

    const EMBEDDING: &str = "[retrieval]\nembedding='e'\n[models.e]\nkind='embedding'\nmodel='fixture'\nendpoint='http://127.0.0.1:1/v1'\ndimension=2\nlocal=true";

    #[tokio::test]
    async fn idle_discard_finishes_interrupted_embedding_switch_after_restart() -> Result<()> {
        let switched = EMBEDDING.replace("model='fixture'", "model='replacement'");
        for after_vector_drop in [false, true] {
            let (fixture, service, _) = fixture("discard-switch", EMBEDDING).await;
            let a = service.config.pin();
            let store = &service.storage;
            let owner = service
                .search_index
                .lock()
                .await
                .owner(a.resolved())
                .await?;
            let active =
                Index::open_generation(owner.clone(), crate::retrieval::status(store)?, false)
                    .await?;
            active
                .sync_batch(store, store.sequence()?, a.generation(), &|| Ok(()))
                .await?;
            let published = Index::status(store, a.resolved())?;
            let active_vector = active.vector_index(store, a.resolved()).await?;
            crate::retrieval::activate_vector(store, &published, &a, 0, &|| Ok(())).await?;
            let search = fixture.0.join("data/search");
            let active_lexical = search.join("memory_lexical_v1.lance");
            let vector_path = |id: &str| search.join(format!("memory_vector_{id}.lance"));
            let active_vector_path = vector_path(&active_vector.generation);
            drop((active, active_vector));

            let pending =
                Index::start_rebuild(store, "candidate", a.generation(), &|| Ok(())).await?;
            let lexical = search.join(format!(
                "memory_lexical_v1_{}.lance",
                hash(pending.generation.as_bytes())
            ));
            let candidate =
                Index::open_candidate(store, &owner, &a, pending, "candidate", true, &|| Ok(()))
                    .await?;
            let vector = vector_path(
                &candidate
                    .vector_index(store, a.resolved())
                    .await?
                    .generation,
            );
            candidate
                .sync_batch(store, store.sequence()?, a.generation(), &|| Ok(()))
                .await?;
            drop(candidate);
            assert!(lexical.is_dir() && vector.is_dir());

            let input = std::fs::read_to_string(&service.config_path)?;
            std::fs::write(&service.config_path, input.replace(EMBEDDING, &switched))?;
            assert_eq!(service.reload().await?["status"], "applied");
            let b = service.config.pin();
            let pending = crate::retrieval::pending_rebuild(store)?.unwrap();
            let interrupted =
                Index::open_candidate(store, &owner, &b, pending, "switch", false, &|| {
                    if crate::retrieval::pending_rebuild(store)?.is_some_and(|p| p.discarding)
                        && (!after_vector_drop || !vector.exists())
                    {
                        return Err(crate::storage::StorageError::new("CANCELLED"));
                    }
                    Ok(())
                })
                .await;
            assert_eq!(interrupted.err().unwrap().code, "CANCELLED");
            assert!(lexical.is_dir());
            assert_eq!(vector.is_dir(), !after_vector_drop);
            // A matching generation number alone cannot establish vector ownership.
            let wrong = crate::config::ConfigManager::new(
                a.generation(),
                b.resolved().clone(),
                |_| Ok(()),
            )?
            .pin();
            for prior in [None, Some(wrong)] {
                Index::resume_discard(store, &owner, &b, |_, _| Ok(prior), &|| Ok(())).await?;
                assert!(lexical.is_dir());
                assert_eq!(vector.is_dir(), !after_vector_drop);
            }
            drop(owner);
            service.close(Ok(())).await?;
            drop(service);

            let (reopened, _) = service_at(&fixture.0, &switched).await;
            assert_eq!(reopened.config.pin().generation(), b.generation());
            let pause = std::sync::atomic::AtomicBool::new(false);
            let reader = reopened.native_index_slots.acquire().await.unwrap();
            assert_eq!(
                reopened
                    .resume_index_retirement(&pause)
                    .await
                    .unwrap_err()
                    .0,
                "RESOURCE_BUSY"
            );
            assert!(lexical.is_dir());
            drop(reader);
            let before = reopened.storage.sequence()?;
            for _ in 0..2 {
                reopened.resume_index_retirement(&pause).await?;
                assert!(!lexical.exists() && !vector.exists());
                assert!(active_lexical.is_dir() && active_vector_path.is_dir());
                assert_eq!(reopened.storage.sequence()?, before);
                assert!(
                    crate::retrieval::pending_rebuild(&reopened.storage)?
                        .unwrap()
                        .discarding
                );
                assert_eq!(
                    crate::retrieval::status(&reopened.storage)?.generation,
                    published.generation
                );
            }

            let id = "resume";
            reopened
                .submit_retrieval(id.into(), RetrievalRequest::Sync)
                .await?;
            assert!(reopened.claim(id, 0).await?);
            reopened.clone().execute_job(id.into()).await?;
            let job = reopened.job(id)?.1;
            assert_eq!(job.state, "succeeded", "{:?}", job.error);
            assert!(crate::retrieval::pending_rebuild(&reopened.storage)?.is_none());
            assert_ne!(
                crate::retrieval::status(&reopened.storage)?.generation,
                published.generation
            );
            assert!(!active_lexical.exists() && !active_vector_path.exists());
            reopened.close(Ok(())).await?;
        }
        Ok(())
    }

    #[tokio::test]
    async fn idle_discard_retries_after_reloading_the_original_embedding() -> Result<()> {
        let (fixture, service, _) = fixture("discard-reload", EMBEDDING).await;
        let config = service.config.pin();
        let store = &service.storage;
        let owner = service
            .search_index
            .lock()
            .await
            .owner(config.resolved())
            .await?;
        let active =
            Index::open_generation(owner.clone(), crate::retrieval::status(store)?, false).await?;
        active
            .sync_batch(store, store.sequence()?, config.generation(), &|| Ok(()))
            .await?;
        drop(active);
        let pending = Index::start_rebuild(store, "bad", config.generation(), &|| Ok(())).await?;
        let path = fixture.0.join("data/search").join(format!(
            "memory_lexical_v1_{}.lance",
            hash(pending.generation.as_bytes())
        ));
        let candidate =
            Index::open_candidate(store, &owner, &config, pending, "bad", false, &|| Ok(()))
                .await?;
        assert!(
            candidate
                .mark_damaged_candidate(store, config.generation(), &|| Ok(()))
                .await?
        );
        drop(candidate);
        let input = std::fs::read_to_string(&service.config_path)?;
        // A later model change cannot retroactively authorize an earlier damage marker.
        std::fs::write(
            &service.config_path,
            input.replace("model='fixture'", "model='other'"),
        )?;
        assert_eq!(service.reload().await?["status"], "applied");
        service
            .resume_index_retirement(&std::sync::atomic::AtomicBool::new(false))
            .await?;
        assert!(path.is_dir());
        std::fs::write(&service.config_path, input.replace("embedding='e'", ""))?;
        assert_eq!(service.reload().await?["status"], "applied");
        let epoch = service.index_epoch.load(Ordering::Acquire);
        // Let the idle scheduler cache the disabled configuration before restoring it.
        tokio::time::pause();
        let scheduler = tokio::spawn(service.clone().jobs());
        tokio::time::sleep(Duration::from_secs(2)).await;
        tokio::time::resume();
        assert!(path.is_dir());
        std::fs::write(&service.config_path, input)?;
        assert_eq!(service.reload().await?["status"], "applied");
        let retired = tokio::time::timeout(Duration::from_secs(5), async {
            while path.exists() {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        service.stopping.store(true, Ordering::Release);
        service.wake_jobs();
        scheduler.await.unwrap()?;
        assert!(retired.is_ok());
        assert_eq!(service.index_epoch.load(Ordering::Acquire), epoch);
        service.close(Ok(())).await
    }

    #[tokio::test]
    async fn idle_discard_requires_published_state_and_no_readers_and_keeps_intent() -> Result<()> {
        let (fixture, service, _) = fixture("idle-discard", "").await;
        let config = service.config.pin();
        let store = &service.storage;
        let owner = service
            .search_index
            .lock()
            .await
            .owner(config.resolved())
            .await?;
        let active =
            Index::open_generation(owner.clone(), crate::retrieval::status(store)?, false).await?;
        let pending =
            Index::start_rebuild(store, "damaged", config.generation(), &|| Ok(())).await?;
        let search = fixture.0.join("data/search");
        let path = search.join(format!(
            "memory_lexical_v1_{}.lance",
            hash(pending.generation.as_bytes())
        ));
        let candidate = Index::open_generation(owner, pending, true).await?;
        assert!(
            candidate
                .mark_damaged_candidate(store, config.generation(), &|| Ok(()))
                .await?
        );
        drop(candidate);
        let pause = std::sync::atomic::AtomicBool::new(false);
        // The synthetic default returned for a missing state is not proof of publication.
        service.resume_index_retirement(&pause).await?;
        assert!(path.is_dir());
        active
            .sync_batch(store, store.sequence()?, config.generation(), &|| Ok(()))
            .await?;
        drop(active);
        let before = store.sequence()?;
        let reader = service.native_index_slots.acquire().await.unwrap();
        assert_eq!(
            service.resume_index_retirement(&pause).await.unwrap_err().0,
            "RESOURCE_BUSY"
        );
        drop(reader);
        pause.store(true, Ordering::Release);
        assert_eq!(
            service.resume_index_retirement(&pause).await.unwrap_err().0,
            "RESOURCE_BUSY"
        );
        assert!(path.is_dir());
        pause.store(false, Ordering::Release);
        for _ in 0..2 {
            service.resume_index_retirement(&pause).await?;
            assert!(!path.exists());
            assert!(search.join("memory_lexical_v1.lance").is_dir());
            assert!(
                crate::retrieval::pending_rebuild(store)?
                    .unwrap()
                    .discarding
            );
            assert_eq!(store.sequence()?, before);
        }
        service.close(Ok(())).await
    }

    #[tokio::test]
    async fn failed_publication_drops_the_cached_generation_before_retry() -> Result<()> {
        let (_fixture, service, _) = fixture("retry-publication", "").await;
        let id = "publish";
        service
            .submit_retrieval(id.into(), RetrievalRequest::Rebuild)
            .await?;
        assert!(service.claim(id, 0).await?);
        let workflow = Deadline::start(
            crate::config::deadline::Layer::Workflow,
            Duration::from_secs(30),
            None,
        )
        .unwrap();
        let generation = service.config.pin().generation();
        let owner = service.retrieval_index(id, &workflow).await?.owner.clone();
        let pending = Index::start_rebuild(&service.storage, id, generation, &|| Ok(())).await?;
        let candidate = Arc::new(Index::open_generation(owner, pending.clone(), true).await?);
        assert!(service.search_index.lock().await.published.is_some());
        // A failed attempt must force a fresh lookup even if the durable winner changes.
        let result = service
            .finish_rebuild(id, &workflow, &candidate, &pending, generation, 1)
            .await;
        assert_eq!(result.unwrap_err().0, "INDEX_NOT_READY");
        assert!(service.search_index.lock().await.published.is_none());
        Index::publish_rebuild(
            &candidate.owner,
            &service.storage,
            &pending,
            generation,
            0,
            &|| Ok(()),
        )
        .await?;
        drop(candidate);
        let reopened = service.retrieval_index(id, &workflow).await?;
        assert_eq!(
            reopened
                .sync_batch(&service.storage, 0, generation, &|| Ok(()))
                .await?
                .generation,
            pending.generation
        );
        drop(reopened);
        service.close(Ok(())).await
    }

    #[tokio::test]
    async fn idle_daemon_retires_an_activated_generation_after_reopen() {
        let (fixture, service, _) = fixture("resume-retirement", "").await;
        let config = service.config.pin();
        let owner = service
            .search_index
            .lock()
            .await
            .owner(config.resolved())
            .await
            .unwrap();
        let old = crate::retrieval::status(&service.storage).unwrap();
        drop(
            Index::open_generation(owner.clone(), old, false)
                .await
                .unwrap(),
        );
        let pending =
            Index::start_rebuild(&service.storage, "new", config.generation(), &|| Ok(()))
                .await
                .unwrap();
        drop(
            Index::open_generation(owner.clone(), pending.clone(), true)
                .await
                .unwrap(),
        );
        let tables = || {
            std::fs::read_dir(fixture.0.join("data/search"))
                .unwrap()
                .flatten()
                .filter(|e| e.path().extension().is_some_and(|v| v == "lance"))
                .count()
        };
        let old_table = fixture.0.join("data/search/memory_lexical_v1.lance");
        let pause = std::sync::atomic::AtomicBool::new(false);
        service.resume_index_retirement(&pause).await.unwrap();
        assert!(old_table.is_dir());
        assert_eq!(tables(), 2);
        Index::publish_rebuild(
            &owner,
            &service.storage,
            &pending,
            config.generation(),
            0,
            &|| Ok(()),
        )
        .await
        .unwrap();
        drop(owner);
        let reader = service.native_index_slots.acquire().await.unwrap();
        let (report, _) = Index::status_report(&service.storage, config.resolved()).unwrap();
        assert_eq!(report["rebuild"]["phase"], "retiring");
        assert!(report["rebuild"].get("requires_verified_rebuild").is_none());
        assert_eq!(
            service.resume_index_retirement(&pause).await.unwrap_err().0,
            "RESOURCE_BUSY"
        );
        assert_eq!(tables(), 2);
        drop(reader);
        // A regular file is listed as a table but cannot be removed as a directory.
        let saved = fixture.0.join("old-table");
        std::fs::rename(&old_table, &saved).unwrap();
        std::fs::write(&old_table, b"blocked").unwrap();
        let retry = "retry-retirement";
        service
            .submit_retrieval(retry.into(), RetrievalRequest::Rebuild)
            .await
            .unwrap();
        assert!(service.claim(retry, 0).await.unwrap());
        service.clone().execute_job(retry.into()).await.unwrap();
        assert_eq!(
            crate::retrieval::status(&service.storage)
                .unwrap()
                .generation,
            pending.generation
        );
        assert_eq!(
            crate::retrieval::pending_rebuild(&service.storage)
                .unwrap()
                .unwrap()
                .generation,
            pending.generation
        );
        assert_eq!(tables(), 2);
        assert_eq!(
            service.job(retry).unwrap().1.error.as_deref(),
            Some("INDEX_PRUNE_INCOMPLETE")
        );
        std::fs::remove_file(&old_table).unwrap();
        std::fs::rename(saved, &old_table).unwrap();
        service.close(Ok(())).await.unwrap();
        drop(service);

        let (reopened, binding) = service_at(&fixture.0, "").await;
        assert_eq!(
            crate::retrieval::status(&reopened.storage)
                .unwrap()
                .generation,
            pending.generation
        );
        assert!(
            crate::retrieval::pending_rebuild(&reopened.storage)
                .unwrap()
                .is_some()
        );
        let source = fixture.0.join("empty.jsonl");
        std::fs::write(&source, "").unwrap();
        reopened
            .submit("capture-before-retirement".into(), binding, source)
            .await
            .unwrap();
        let cache = reopened.search_index.lock().await;
        let scheduler = tokio::spawn(reopened.clone().jobs());
        tokio::time::timeout(Duration::from_secs(5), async {
            while reopened.job("capture-before-retirement").unwrap().1.state != "succeeded" {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await
        .expect("an accepted capture must run while index retirement waits");
        assert!(
            crate::retrieval::pending_rebuild(&reopened.storage)
                .unwrap()
                .is_some()
        );
        drop(cache);
        let retired = tokio::time::timeout(Duration::from_secs(10), async {
            while crate::retrieval::pending_rebuild(&reopened.storage)
                .unwrap()
                .is_some()
            {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        })
        .await;
        reopened.stopping.store(true, Ordering::Release);
        reopened.wake_jobs();
        scheduler.await.unwrap().unwrap();
        assert!(
            retired.is_ok(),
            "published generation was not retired after restart"
        );
        assert_eq!(tables(), 1);
        assert!(!old_table.exists());
        assert_eq!(
            crate::retrieval::status(&reopened.storage)
                .unwrap()
                .generation,
            pending.generation
        );
        reopened.close(Ok(())).await.unwrap();
    }

    #[tokio::test]
    async fn legacy_published_sync_shares_the_active_reader_and_rebuild_can_retire_it() {
        use futures::FutureExt;

        let (_fixture, service, _) = fixture("legacy-retirement", "").await;
        let config = service.config.pin();
        let owner = service
            .search_index
            .lock()
            .await
            .owner(config.resolved())
            .await
            .unwrap();
        drop(
            Index::open(config.resolved(), &service.storage)
                .await
                .unwrap(),
        );
        let pending =
            Index::start_rebuild(&service.storage, "legacy", config.generation(), &|| Ok(()))
                .await
                .unwrap();
        // Previous releases only committed the active progress and the pending record.
        service
            .storage
            .commit(&CommitRequest {
                request_id: "legacy-publish".into(),
                config_generation: config.generation(),
                policy_revision: None,
                changes: vec![Change {
                    key: RecordKey {
                        kind: RecordKind::State,
                        id: "search/lexical-v1".into(),
                    },
                    expected_revision: None,
                    content: serde_json::to_string(&pending).unwrap(),
                }],
            })
            .await
            .unwrap();
        let report = || {
            Index::status_report(&service.storage, config.resolved())
                .unwrap()
                .0
        };
        assert_eq!(report()["rebuild"]["phase"], "retiring");
        assert_eq!(report()["rebuild"]["requires_verified_rebuild"], true);
        let reader = Arc::new(
            Index::open_generation(owner, pending.clone(), false)
                .await
                .unwrap(),
        );
        service.search_index.lock().await.published = Some(reader.clone());
        service
            .submit_retrieval("legacy-sync".into(), RetrievalRequest::Sync)
            .await
            .unwrap();
        let wake = || service.scheduler_wake.notified().now_or_never();
        assert!(wake().is_some());
        assert!(service.claim("legacy-sync", 0).await.unwrap());
        let changed = service.job_changed.notified();
        tokio::pin!(changed);
        changed.as_mut().enable();
        service
            .clone()
            .execute_job("legacy-sync".into())
            .await
            .unwrap();
        assert_eq!(service.job("legacy-sync").unwrap().1.state, "succeeded");
        assert_eq!(report()["rebuild"]["requires_verified_rebuild"], true);
        assert!(changed.as_mut().now_or_never().is_some());
        assert!(wake().is_none());
        assert!(
            crate::retrieval::pending_rebuild(&service.storage)
                .unwrap()
                .is_some()
        );
        drop(reader);

        service
            .submit_retrieval("verified-rebuild".into(), RetrievalRequest::Rebuild)
            .await
            .unwrap();
        assert!(service.claim("verified-rebuild", 0).await.unwrap());
        service
            .clone()
            .execute_job("verified-rebuild".into())
            .await
            .unwrap();
        assert_eq!(
            service.job("verified-rebuild").unwrap().1.state,
            "succeeded"
        );
        assert!(report().get("rebuild").is_none());
        assert!(
            crate::retrieval::pending_rebuild(&service.storage)
                .unwrap()
                .is_none()
        );
        assert_ne!(
            crate::retrieval::status(&service.storage)
                .unwrap()
                .generation,
            pending.generation
        );
        service.close(Ok(())).await.unwrap();
    }

    async fn versions(table: &lancedb::Table) -> Vec<u64> {
        let mut versions = table
            .list_versions()
            .await
            .unwrap()
            .into_iter()
            .map(|v| v.version)
            .collect::<Vec<_>>();
        versions.sort_unstable();
        versions
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn metadata_only_windows_prune_at_the_incremental_or_bulk_cadence() {
        use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

        let (fixture, service, _) = fixture("idle-pruning", "").await;
        for (entries, expected_visits) in [(2050, 1), (1050, 2)] {
            for i in 0..entries {
                let id = format!("metadata-{entries}-{i}");
                service
                    .storage
                    .commit(&CommitRequest {
                        request_id: id.clone(),
                        config_generation: 1,
                        policy_revision: None,
                        changes: vec![Change {
                            key: RecordKey {
                                kind: RecordKind::State,
                                id,
                            },
                            expected_revision: None,
                            content: "metadata".into(),
                        }],
                    })
                    .await
                    .unwrap();
            }
            let id = if entries == 2050 {
                "bulk-sync"
            } else {
                "online-sync"
            };
            service
                .submit_retrieval(id.into(), RetrievalRequest::Sync)
                .await
                .unwrap();
            assert!(service.claim(id, 0).await.unwrap());
            let workflow = Deadline::start(
                crate::config::deadline::Layer::Workflow,
                Duration::from_secs(30),
                None,
            )
            .unwrap();
            drop(service.retrieval_index(id, &workflow).await.unwrap());

            // Only Lance's recursive prune visits this fresh, unreferenced directory.
            let probe = fixture
                .0
                .join("data/search/memory_lexical_v1.lance/data/idle-probe");
            fs::create_dir_all(&probe).unwrap();
            let fd = inotify::init(CreateFlags::NONBLOCK).unwrap();
            inotify::add_watch(&fd, &probe, WatchFlags::OPEN | WatchFlags::CLOSE_NOWRITE).unwrap();
            let result = service.retrieval_result(id, &workflow).await.unwrap();
            assert!(result["lexical_watermark"].as_u64().unwrap() >= entries);
            let mut buf = [std::mem::MaybeUninit::uninit(); 256];
            let mut events = inotify::Reader::new(fd, &mut buf);
            let mut visits = 0;
            loop {
                match events.next() {
                    Ok(event) => {
                        visits +=
                            usize::from(event.events().contains(ReadFlags::OPEN | ReadFlags::ISDIR))
                    }
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(error) => panic!("inotify read failed: {error}"),
                }
            }
            assert_eq!(visits, expected_visits);
        }
        service.close(Ok(())).await.unwrap();
    }

    #[test]
    fn index_space_probes_run_off_the_ipc_thread() -> Result<()> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .max_blocking_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let result = runtime.block_on(async {
            tokio::time::timeout(Duration::from_secs(15), sync_backlog()).await
        });
        runtime.shutdown_timeout(Duration::from_secs(2));
        result.expect("index task must leave the only blocking thread free for filesystem work")
    }

    async fn sync_backlog() -> Result<()> {
        use crate::storage::crash_tests::AUTHORITY_PROBES;

        let (_fixture, service, _) = fixture("index-space-worker", "").await;
        let probes = AUTHORITY_PROBES.get();
        let id = "index-space";
        service
            .submit_retrieval(id.into(), RetrievalRequest::Sync)
            .await?;
        assert!(service.claim(id, 0).await?);
        let target = service.job(id)?.1.retrieval_target_seq.unwrap();
        assert!(crate::retrieval::status(&service.storage)?.lexical_watermark < target);
        service.clone().execute_job(id.into()).await?;
        let job = service.job(id)?.1;
        assert_eq!(job.state, "succeeded", "{:?}", job.error);
        assert!(crate::retrieval::status(&service.storage)?.lexical_watermark >= target);
        service.close(Ok(())).await?;
        assert_eq!(AUTHORITY_PROBES.get(), probes);
        Ok(())
    }

    #[tokio::test]
    async fn native_pruning_requires_running_job_and_current_lease_owner() {
        let mut observations = Vec::new();
        for (state, own_lease) in [("queued", true), ("running", false)] {
            let (fixture, service, _) = fixture(&format!("prune-lease-{state}"), "").await;
            let id = "lease-index";
            service
                .submit_retrieval(id.into(), RetrievalRequest::Sync)
                .await
                .unwrap();
            assert!(service.claim(id, 0).await.unwrap());
            let workflow = Deadline::start(
                crate::config::deadline::Layer::Workflow,
                Duration::from_secs(30),
                None,
            )
            .unwrap();
            let index = service.retrieval_index(id, &workflow).await.unwrap();
            let target = service.storage.sequence().unwrap();
            let progress = index
                .sync_batch(
                    &service.storage,
                    target,
                    service.config.pin().generation(),
                    &|| Ok(()),
                )
                .await
                .unwrap();
            assert!(progress.lexical_watermark >= target);
            drop(index);
            let connection = lancedb::connect(fixture.0.join("data/search").to_str().unwrap())
                .execute()
                .await
                .unwrap();
            let table = connection
                .open_table("memory_lexical_v1")
                .execute()
                .await
                .unwrap();
            let before = versions(&table).await;
            assert!(before.len() > 1, "fixture needs obsolete native versions");
            let (revision, mut job) = service.job(id).unwrap();
            job.state = state.into();
            job.lease_owner = Some(if own_lease {
                service.instance.clone()
            } else {
                "another-daemon".into()
            });
            service
                .save_job(&job, Some(revision), vec![])
                .await
                .unwrap();
            let denied = service
                .retrieval_result(id, &workflow)
                .await
                .map(|_| ())
                .map_err(|e| e.0);
            let after_denial = versions(&table).await;
            let (revision, mut job) = service.job(id).unwrap();
            job.state = "running".into();
            job.lease_owner = Some(service.instance.clone());
            service
                .save_job(&job, Some(revision), vec![])
                .await
                .unwrap();
            let allowed = service
                .retrieval_result(id, &workflow)
                .await
                .map(|_| ())
                .map_err(|e| e.0);
            let after_allowed = versions(&table).await;
            drop(table);
            drop(connection);
            service.close(Ok(())).await.unwrap();
            observations.push((state, denied, before, after_denial, allowed, after_allowed));
        }
        for (state, denied, before, after_denial, allowed, after_allowed) in observations {
            assert_eq!(
                denied,
                Err("LEASE_LOST"),
                "{state}: {before:?} -> {after_denial:?}"
            );
            assert_eq!(
                after_denial, before,
                "{state}: denied maintenance removed native versions"
            );
            assert_eq!(allowed, Ok(()));
            assert_eq!(after_allowed, vec![*before.last().unwrap()]);
        }
    }
}
