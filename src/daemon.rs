use std::fs::{self, File, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{Mutex, Notify, Semaphore};
use tokio::task::JoinSet;

use crate::config::ResolvedConfig;
use crate::ipc::{self, Command, Error, Request, Result};
use crate::storage::Storage;
mod claude;
mod codex;
mod configuration;
mod editor;
mod hermes;
mod jobs;
mod notifier;
mod pi;
mod resources;
mod review;

const MAX_IPC_CLIENTS: usize = 100;
const MAX_ACTIVE_EXCHANGES: usize = 16;
const IPC_SLOT_WAIT: Duration = Duration::from_secs(1);
const IPC_ACTIVE_SLOT_WAIT: Duration = Duration::from_secs(4);

struct ActiveCommand<'a>(&'a AtomicUsize);

impl<'a> ActiveCommand<'a> {
    fn start(count: &'a AtomicUsize) -> Self {
        count.fetch_add(1, Ordering::Relaxed);
        Self(count)
    }
}

impl Drop for ActiveCommand<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

async fn exchange_slot<'a>(
    slots: &'a Semaphore,
    accepted_at: tokio::time::Instant,
    executing: &AtomicUsize,
) -> std::result::Result<tokio::sync::SemaphorePermit<'a>, &'static str> {
    use tokio::time::{Instant, timeout_at};
    // Extending the same acquisition preserves FIFO order.
    let mut queued = std::pin::pin!(slots.acquire());
    let mut deadline = accepted_at + IPC_SLOT_WAIT;
    let mut result = timeout_at(deadline, &mut queued).await;
    if Instant::now() >= deadline && executing.load(Ordering::Relaxed) != 0 {
        deadline = accepted_at + IPC_ACTIVE_SLOT_WAIT;
        if result.is_err() {
            result = timeout_at(deadline, queued).await;
        }
    }
    // A ready permit can win a timeout before the runtime services its timers.
    match result {
        Ok(Ok(permit)) if Instant::now() < deadline => Ok(permit),
        Ok(Err(_)) => Err("service_transition"),
        _ => Err("slot_timeout"),
    }
}

pub(crate) fn private_dir(path: &Path) -> Result<()> {
    if !path.is_absolute()
        || path
            .components()
            .any(|p| matches!(p, std::path::Component::ParentDir))
    {
        return Err(Error("UNSAFE_PATH"));
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_dir()
        || meta.file_type().is_symlink()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o777 != 0o700
    {
        return Err(Error("UNSAFE_PATH"));
    }
    Ok(())
}

struct SocketOwner {
    path: PathBuf,
    dev: u64,
    ino: u64,
    _lock: File,
}
impl Drop for SocketOwner {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.path)
            .is_ok_and(|m| m.dev() == self.dev && m.ino() == self.ino)
        {
            let _ = fs::remove_file(&self.path);
        }
    }
}
fn listen(path: &Path) -> Result<(UnixListener, SocketOwner)> {
    let parent = path.parent().ok_or(Error("UNSAFE_PATH"))?;
    private_dir(parent)?;
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(parent.join("daemon.lock"))?;
    let meta = lock.metadata()?;
    if !meta.is_file()
        || meta.uid() != rustix::process::geteuid().as_raw()
        || meta.mode() & 0o777 != 0o600
        || meta.nlink() != 1
    {
        return Err(Error("UNSAFE_PATH"));
    }
    lock.try_lock()
        .map_err(|_| Error("DAEMON_ALREADY_RUNNING"))?;
    match fs::symlink_metadata(path) {
        Ok(meta)
            if meta.file_type().is_socket()
                && meta.uid() == rustix::process::geteuid().as_raw() =>
        {
            fs::remove_file(path)?
        }
        Ok(_) => return Err(Error("UNSAFE_PATH")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
        Err(e) => return Err(e.into()),
    }
    let listener = UnixListener::bind(path)?;
    let meta = fs::symlink_metadata(path)?;
    let owner = SocketOwner {
        path: path.into(),
        dev: meta.dev(),
        ino: meta.ino(),
        _lock: lock,
    };
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok((listener, owner))
}

#[cfg(test)]
struct BatchGate {
    reached: tokio::sync::oneshot::Sender<tokio::time::Instant>,
    resume: tokio::sync::oneshot::Receiver<()>,
}

struct Service {
    storage: Arc<Storage>,
    resources: Arc<resources::Resources>,
    config: crate::config::ConfigManager<()>,
    config_path: PathBuf,
    profile: Option<String>,
    admission: Mutex<jobs::JobAdmission>,
    executing: AtomicUsize,
    operations: Mutex<JoinSet<()>>,
    last_config: Mutex<Option<(String, serde_json::Value)>>,
    stop: Notify,
    scheduler_wake: Notify,
    job_changed: Notify,
    stopping: std::sync::atomic::AtomicBool,
    reopen_ready: std::sync::atomic::AtomicBool,
    instance: String,
    providers: crate::provider::Client,
    native_index_slots: Arc<Semaphore>,
    runner_slots: Arc<Semaphore>,
    notification_slots: Arc<Semaphore>,
    search_index: Mutex<crate::retrieval::IndexCache>,
    index_builder: Mutex<()>,
    index_epoch: std::sync::atomic::AtomicU64,
    #[cfg(test)]
    batch_gate: Mutex<Option<BatchGate>>,
    #[cfg(test)]
    outcome_payload_reads: std::sync::atomic::AtomicU64,
}
impl Service {
    fn wake_jobs(&self) {
        self.job_changed.notify_waiters();
        self.scheduler_wake.notify_one();
    }
    async fn operation(
        &self,
        future: impl std::future::Future<Output = Result<serde_json::Value>> + Send + 'static,
    ) -> Result<serde_json::Value> {
        let (send, receive) = tokio::sync::oneshot::channel();
        {
            let mut owners = self.operations.lock().await;
            // Once shutdown starts, close_recording must collect earlier failures.
            if self.stopping.load(std::sync::atomic::Ordering::Acquire) {
                return Err(Error("RESOURCE_BUSY"));
            }
            while let Some(result) = owners.try_join_next() {
                result.map_err(|_| Error("JOB_ERROR"))?;
            }
            if owners.len() >= 16 {
                return Err(Error("RESOURCE_BUSY"));
            }
            owners.spawn(async move {
                let _ = send.send(future.await);
            });
        }
        receive.await.map_err(|_| Error("JOB_ERROR"))?
    }

    async fn close(&self, outcome: Result<()>) -> Result<()> {
        self.close_recording(&std::sync::Mutex::new(outcome.err()))
            .await
    }

    async fn close_recording(&self, first_error: &std::sync::Mutex<Option<Error>>) -> Result<()> {
        self.stopping
            .store(true, std::sync::atomic::Ordering::Release);
        self.wake_jobs();
        // A disconnected operation may still need this lock to see that follow-up work is refused.
        let mut owners = std::mem::take(&mut *self.operations.lock().await);
        while let Some(result) = owners.join_next().await {
            if result.is_err() {
                first_error
                    .lock()
                    .unwrap()
                    .get_or_insert(Error("JOB_ERROR"));
            }
        }
        // Cancelled clients may already have left their native reads to finish.
        let _drained = self
            .native_index_slots
            .acquire_many(jobs::MAX_RUNNING as u32)
            .await
            .expect("the native index semaphore stays open");
        self.search_index.lock().await.published.take();
        if let Err(error) = self.storage.close().await {
            first_error.lock().unwrap().get_or_insert(error.into());
        }
        first_error.lock().unwrap().map_or(Ok(()), Err)
    }

    async fn read_index_status(
        &self,
        read: impl Fn() -> crate::storage::Result<serde_json::Value>,
    ) -> Result<serde_json::Value> {
        let context = jobs::context()?;
        let observe = || {
            crate::domain::Domain::new(&self.storage)
                .permission(&context, Some(&jobs::owner_scope()))?;
            read()
        };
        // An unchanged sequence covers all heads. Retry a raced observation, including errors.
        let before = self.storage.sequence()?;
        let first = observe();
        if self.storage.sequence()? == before {
            return Ok(first?);
        }
        drop(first);
        Ok(self.storage.serialized_read(observe).await?)
    }

    async fn dispatch(
        self: &Arc<Self>,
        request_id: &str,
        command: Command,
    ) -> Result<serde_json::Value> {
        match command {
            Command::IncidentShow { id, after } => self.show_incident(&id, after.as_deref()).await,
            Command::IncidentList { scope, after } => {
                self.list_incidents(&scope, after.as_deref()).await
            }
            Command::IncidentUpdate {
                update,
                idempotency_key,
            } => self.update_incident(idempotency_key, update).await,
            Command::OutcomeContext { invocation_id } => self.outcome_context(&invocation_id).await,
            Command::OutcomeLogWrite { chunk } => self.write_outcome_log(chunk).await,
            Command::OutcomeLog { id, index, start } => self.outcome_log(&id, index, start).await,
            Command::OutcomeSubmit { event } => self.submit_outcome(event).await,
            Command::OutcomeShow { id } => self.show_outcome(&id).await,
            Command::EditorRun {
                feedback,
                idempotency_key,
            } => self.submit_editor(idempotency_key, feedback).await,
            Command::PatchApply {
                patch,
                idempotency_key,
            } => self.apply_patch(patch, idempotency_key).await,
            Command::PatchShow { id } => Ok(crate::domain::Domain::new(&self.storage)
                .show_patch(&jobs::context()?, &id)
                .await?),
            Command::MemoryExport { id } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .export_memory(&jobs::context()?, &id)
                    .await?,
            )?),
            Command::ReviewPreview {
                decision,
                idempotency_key,
            } => self.review_preview(&decision, &idempotency_key).await,
            Command::ReviewApply { .. } => Err(Error("REVIEW_OPERATOR_REQUIRED")),
            Command::GrillStart {
                invocation_id,
                project,
                question,
                idempotency_key,
            } => {
                self.start_bound_grill(&invocation_id, project, question, idempotency_key)
                    .await
            }
            Command::GrillAnswers { job_id } => self.grill_answers(&job_id).await,
            Command::DecisionCorrectionCheck {
                invocation_id,
                patch_id,
                grill_job_id,
            } => {
                self.authorize_correction_receipt(
                    &invocation_id,
                    &patch_id,
                    grill_job_id.as_deref(),
                )
                .await?;
                Ok(serde_json::Value::Bool(true))
            }
            Command::DecisionCorrect {
                invocation_id,
                memory_id,
                expected_revision,
                claim,
                qualifiers,
                grill_group,
                idempotency_key,
            } => {
                self.correct_decision(
                    invocation_id,
                    crate::adapter::DecisionCorrection {
                        memory_id,
                        revision: expected_revision,
                        claim,
                        qualifiers,
                        grill_group,
                    },
                    idempotency_key,
                )
                .await
            }
            Command::GrillRun {
                plan,
                idempotency_key,
            } => self.submit_grill(idempotency_key, plan).await,
            Command::GrillChoose {
                choice,
                idempotency_key,
            } => self.choose_grill(choice, idempotency_key).await,
            Command::GrillResume {
                job_id,
                idempotency_key,
            } => self.resume_grill(idempotency_key, job_id).await,
            Command::Pi { event } => self.pi(event).await,
            Command::Hermes { event } => self.hermes(event).await,
            Command::Codex { event } => self.codex(event).await,
            Command::Status => Ok(json!({"state":"running","pid":std::process::id(),
                "storage_seq":self.storage.sequence()?,"resources":self.resource_status().await})),
            Command::Doctor => Ok(
                json!({"transport":"unix","peer_uid":rustix::process::geteuid().as_raw(),"storage_seq":self.storage.sequence()?,"local_long_timeout_verified":false}),
            ),
            Command::Stop => {
                self.reopen_ready
                    .store(false, std::sync::atomic::Ordering::Release);
                self.stopping
                    .store(true, std::sync::atomic::Ordering::Release);
                self.stop.notify_one();
                Ok(json!({"state":"draining"}))
            }
            Command::ConfigStatus => {
                let service = self.clone();
                Ok(tokio::task::spawn_blocking(move || service.config.status())
                    .await
                    .map_err(|_| Error("JOB_ERROR"))??)
            }
            Command::ConfigShow => Ok(self.config.pin().resolved().diagnostic()),
            Command::Claude { event } => self.claude(event).await,
            Command::ConfigValidate => self.validate(),
            Command::ConfigReload => self.reload().await,
            Command::Reconcile {
                binding,
                path,
                idempotency_key,
            } => self.submit(idempotency_key, binding, path).await,
            Command::ModelRun {
                plan,
                idempotency_key,
            } => self.submit_model(idempotency_key, plan).await,
            Command::ExtractionRun {
                plan,
                idempotency_key,
            } => self.submit_extraction(idempotency_key, plan).await,
            Command::RetrievalRun {
                plan,
                idempotency_key,
            } => self.submit_retrieval(idempotency_key, plan).await,
            Command::OriginalShow { range } => {
                let service = self.clone();
                let request_id = request_id.to_owned();
                self.operation(async move {
                    let _guard = service.admission.lock().await;
                    let config = service.config.pin();
                    Ok(serde_json::to_value(
                        crate::domain::Domain::new(&service.storage)
                            .original_range(
                                &jobs::context()?,
                                &range,
                                &request_id,
                                config.resolved().config().retrieval.max_original_chars,
                                config.generation(),
                            )
                            .await?,
                    )?)
                })
                .await
            }
            Command::IndexStatus {
                include_queue,
                include_build_epoch,
            } => {
                let snapshot = self.config.pin();
                let mut value = self
                    .read_index_status(|| {
                        let (mut value, active) = crate::retrieval::Index::status_report(
                            &self.storage,
                            snapshot.resolved(),
                        )?;
                        if include_queue && let Some(active) = &active {
                            value["active_vector_watermark"] = if value["vector"]["generation"]
                                .as_str()
                                == Some(&active.generation)
                            {
                                value["vector"]["watermark"].clone()
                            } else {
                                let snapshot = self
                                    .retrieval_snapshot(active.config_generation)
                                    .map_err(|e| crate::storage::StorageError::new(e.0))?;
                                let previous = crate::retrieval::Index::status(
                                    &self.storage,
                                    snapshot.resolved(),
                                )?;
                                json!(
                                    previous
                                        .vector
                                        .filter(|v| v.generation == active.generation)
                                        .map(|v| v.watermark)
                                )
                            };
                        }
                        value["active_vector"] = serde_json::to_value(active)?;
                        Ok(value)
                    })
                    .await?;
                let epoch = self.index_epoch.load(std::sync::atomic::Ordering::Acquire);
                if include_build_epoch {
                    value["build_epoch"] = json!(epoch);
                }
                value["building"] = json!(epoch % 2 == 1);
                if include_queue {
                    value["queue"] = self.queue_observation(None)?;
                }
                value["searched_content"] = json!("active_memories");
                Ok(value)
            }
            Command::JobShow { id, check_selected } => self.show_job(&id, check_selected).await,
            Command::ConsultShow { id, answer_fields } => {
                self.show_consult(&id, answer_fields).await
            }
            Command::ConsultUserMessage { id } => self.consult_user_message(&id).await,
            Command::ConsultReceipt { id, full } => self.consult_receipt(&id, full).await,
            Command::ConsultOriginal { id, source, start } => {
                let service = self.clone();
                let request_id = request_id.to_owned();
                self.operation(async move {
                    service
                        .consult_original(&id, source, start, &request_id)
                        .await
                })
                .await
            }
            Command::JobCancel { id } => self.cancel_job(id).await,
            Command::JobList { after } => self.list_jobs(after.as_deref()).await,
            Command::MemoryShow { id, at } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .get(&jobs::context()?, &id, at)
                    .await?,
            )?),
            Command::NotifyList { scope, after } => {
                self.list_notifications(&scope, after.as_deref()).await
            }
            Command::NotifyShow { id } => self.show_notification(&id).await,
            Command::NotifyAck {
                id,
                generation,
                idempotency_key,
            } => {
                let service = self.clone();
                self.operation(async move {
                    service
                        .ack_notification(&id, generation, &idempotency_key)
                        .await
                })
                .await
            }
            Command::ReviewList { scope, after } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .review_list(&jobs::context()?, &scope, after.as_deref())
                    .await?,
            )?),
            Command::ReviewOpen {
                memory_id,
                expected_revision,
                reason,
                idempotency_key,
            } => {
                let service = self.clone();
                self.operation(async move {
                    let _guard = service.admission.lock().await;
                    Ok(serde_json::to_value(
                        crate::domain::Domain::new(&service.storage)
                            .review_open(
                                &jobs::context()?,
                                &idempotency_key,
                                &crate::domain::ReviewOpen {
                                    memory_id,
                                    expected_revision,
                                    reason,
                                },
                                service.config.pin().generation(),
                            )
                            .await?,
                    )?)
                })
                .await
            }
            Command::ReviewShow { id, at } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .review_show(&jobs::context()?, &id, at)
                    .await?,
            )?),
            Command::ReviewState {
                id,
                expected_revision,
                state,
                reason,
                idempotency_key,
            } => {
                let service = self.clone();
                self.operation(async move {
                    let _guard = service.admission.lock().await;
                    Ok(serde_json::to_value(
                        crate::domain::Domain::new(&service.storage)
                            .review_update(
                                &jobs::context()?,
                                &idempotency_key,
                                &crate::domain::ReviewUpdate {
                                    id,
                                    expected_revision,
                                    state,
                                    reason,
                                },
                                service.config.pin().generation(),
                            )
                            .await?,
                    )?)
                })
                .await
            }
            Command::MemoryHistory {
                id,
                from,
                to,
                cursor,
            } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .history(
                        &jobs::context()?,
                        &id,
                        from..=to.unwrap_or(self.storage.sequence()?),
                        cursor.as_ref(),
                        read_budget(),
                    )
                    .await?,
            )?),
            Command::StateShow { scope, at, cursor } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .state(
                        &jobs::context()?,
                        &scope,
                        at,
                        cursor.as_ref(),
                        read_budget(),
                    )
                    .await?,
            )?),
            Command::StateDiff {
                scope,
                from,
                to,
                cursor,
            } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .diff(
                        &jobs::context()?,
                        &scope,
                        from,
                        to,
                        cursor.as_ref(),
                        read_budget(),
                    )
                    .await?,
            )?),
            Command::ReceiptShow { id } => Ok(serde_json::to_value(
                crate::domain::Domain::new(&self.storage)
                    .recall_receipt(&jobs::context()?, &id)
                    .await?,
            )?),
            Command::ReceiptReplay { id } => {
                let receipt = crate::domain::Domain::new(&self.storage)
                    .recall_receipt(&jobs::context()?, &id)
                    .await?
                    .data;
                Ok(
                    json!({"receipt_id":id,"output":receipt.output,"output_sha256":receipt.record.output_sha256,"already_delivered":matches!(receipt.record.delivery,crate::domain::DeliveryPhase::Delivered {..})}),
                )
            }
            Command::AccessSet { scope } => {
                let service = self.clone();
                let request_id = request_id.to_owned();
                self.operation(async move {
                    let _guard = service.admission.lock().await;
                    if scope
                        .as_ref()
                        .is_some_and(|scope| !jobs::owner_scope().contains(scope))
                    {
                        Err(Error("SCOPE_DENIED"))
                    } else {
                        let changed = serde_json::to_value(
                            crate::domain::Domain::new(&service.storage)
                                .change_local_reader(
                                    &request_id,
                                    &jobs::owner_scope().user,
                                    scope.as_ref(),
                                    service.config.pin().generation(),
                                )
                                .await?,
                        )?;
                        service.wake_jobs();
                        Ok(changed)
                    }
                })
                .await
            }
        }
    }
    async fn connection(self: &Arc<Self>, stream: &mut UnixStream) -> Result<()> {
        if stream.peer_cred()?.uid() != rustix::process::geteuid().as_raw() {
            return Err(Error("PEER_DENIED"));
        }
        ipc::write(stream, &ipc::hello()).await?;
        let request: Request = match ipc::read(stream).await {
            Ok(r) => r,
            Err(e) => {
                ipc::write(stream, &ipc::response(None, Err(e))).await?;
                return Ok(());
            }
        };
        let replay = match &request.command {
            Command::ReceiptReplay { id } => Some(id.clone()),
            _ => None,
        };
        let result = if request.protocol_version != ipc::VERSION {
            Err(Error("PROTOCOL_VERSION"))
        } else if !ipc::identifier(&request.request_id) {
            Err(Error("INVALID_REQUEST"))
        } else if request
            .deadline_ms
            .is_some_and(|d| ipc::now_ms().map_or(true, |now| d <= now))
        {
            Err(Error("REQUEST_EXPIRED"))
        } else {
            let _command = ActiveCommand::start(&self.executing);
            match request.command {
                Command::ReviewApply {
                    decision,
                    idempotency_key,
                    preview_sha256,
                } => match review::operator_binding(stream) {
                    Ok(binding) => {
                        self.review_apply(decision, idempotency_key, preview_sha256, binding)
                            .await
                    }
                    Err(error) => Err(error),
                },
                command => self.dispatch(&request.request_id, command).await,
            }
        };
        let reply = ipc::response(Some(&request.request_id), result);
        match ipc::write(stream, &reply).await {
            Err(Error("RESULT_TOO_LARGE")) => {
                return ipc::write(
                    stream,
                    &ipc::response(Some(&request.request_id), Err(Error("RESULT_TOO_LARGE"))),
                )
                .await;
            }
            result => result?,
        }
        if let Some(receipt_id) = replay
            && reply.get("error").is_none()
        {
            let delivered = async {
                let ack: ipc::DeliveryAck = ipc::read(stream).await?;
                if ack.protocol_version != ipc::VERSION
                    || ack.receipt_id != receipt_id
                    || reply["data"]["output_sha256"] != ack.output_sha256
                {
                    return Err(Error("DELIVERY_HASH_MISMATCH"));
                }
                let service = self.clone();
                let delivered = reply["data"]["already_delivered"] == true;
                self.operation(async move {
                    let _guard = service.admission.lock().await;
                    if !delivered {
                        crate::domain::Domain::new(&service.storage)
                            .record_delivery(
                                &jobs::context()?,
                                &receipt_id,
                                &format!(
                                    "ipc-delivery/{}",
                                    crate::storage::hash(receipt_id.as_bytes())
                                ),
                                &ack.output_sha256,
                            )
                            .await?;
                    }
                    Ok(json!({"receipt_id":receipt_id,"phase":"delivered"}))
                })
                .await
            }
            .await;
            let mut acknowledgement = ipc::response(Some(&request.request_id), delivered);
            acknowledgement["sequence"] = json!(2);
            ipc::write(stream, &acknowledgement).await?;
        }
        Ok(())
    }
}

fn read_budget() -> crate::domain::PageBudget {
    crate::domain::PageBudget {
        limit: 32,
        max_bytes: 1024 * 1024,
    }
}

/// Explicit lifecycle command. GNU nohup preserves the daemon when its CLI exits.
pub async fn start(
    config: &ResolvedConfig,
    args: &[std::ffi::OsString],
) -> Result<serde_json::Value> {
    use std::os::unix::process::CommandExt;
    use std::process::{Command as Process, Stdio};
    let path = &config.config().paths.socket_path;
    let parent = path.parent().ok_or(Error("UNSAFE_PATH"))?;
    private_dir(parent)?;
    let request = Request {
        protocol_version: ipc::VERSION,
        request_id: format!("start/{}/{}", std::process::id(), ipc::now_ms()?),
        deadline_ms: None,
        command: Command::Status,
    };
    if let Ok(response) = ipc::call(path, &request).await {
        if response.get("error").is_some() {
            return Err(Error("RESOURCE_BUSY"));
        }
        return Ok(response);
    }
    let log = OpenOptions::new()
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(parent.join("daemon.log"))?;
    let metadata = log.metadata()?;
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(Error("UNSAFE_PATH"));
    }
    let mut child_args = args.to_vec();
    *child_args.last_mut().ok_or(Error("INVALID_ARGUMENT"))? = "run".into();
    let mut child = Process::new("/usr/bin/nohup")
        .arg("--")
        .arg(std::env::current_exe()?)
        .args(child_args)
        .stdin(Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        .process_group(0)
        .spawn()?;
    let end = tokio::time::Instant::now() + config.timeouts().startup;
    loop {
        if child.try_wait()?.is_some() {
            return Err(Error("DAEMON_START_FAILED"));
        }
        if let Ok(response) = ipc::call(path, &request).await
            && response["data"]["pid"] == child.id()
        {
            return Ok(response);
        }
        if tokio::time::Instant::now() >= end {
            let _ = child.kill();
            let _ = child.wait();
            return Err(Error("STARTUP_TIMEOUT"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

pub async fn run(
    config: ResolvedConfig,
    config_path: PathBuf,
    profile: Option<String>,
) -> Result<()> {
    private_dir(&config.config().paths.data_dir)?;
    let (listener, _owner) = listen(&config.config().paths.socket_path)?;
    let resources = Arc::new(
        resources::Resources::open()
            .await
            .map_err(|_| Error("CGROUP_ENROLLMENT_UNCONFIRMED"))?,
    );
    let service = open_service(
        config,
        config_path,
        profile,
        None,
        resources,
        0,
        jobs::JobAdmission::default(),
    )
    .await?;
    serve(service, || listener.accept()).await
}

async fn open_service(
    config: ResolvedConfig,
    config_path: PathBuf,
    profile: Option<String>,
    last_config: Option<(String, serde_json::Value)>,
    resources: Arc<resources::Resources>,
    index_epoch: u64,
    admission: jobs::JobAdmission,
) -> Result<Arc<Service>> {
    let reconcile_input = last_config.is_none();
    resources
        .apply_kernel(config.config().runtime.memory_limits(), true)
        .await;
    let providers = crate::provider::Client::new().map_err(|e| Error(e.0))?;
    let storage = Arc::new(Storage::open(&config).await?);
    let manager = match configuration::open(&storage, config).await {
        Ok(manager) => manager,
        Err(error) => {
            let _ = storage.close().await;
            return Err(error);
        }
    };
    let instance = match ipc::now_ms() {
        Ok(now) => format!("{}/{now}", std::process::id()),
        Err(error) => {
            let _ = storage.close().await;
            return Err(error);
        }
    };
    let service = Arc::new(Service {
        storage,
        resources,
        config: manager,
        config_path,
        profile,
        admission: Mutex::new(admission),
        executing: AtomicUsize::new(0),
        operations: Mutex::new(JoinSet::new()),
        last_config: Mutex::new(last_config),
        stop: Notify::new(),
        scheduler_wake: Notify::new(),
        job_changed: Notify::new(),
        stopping: std::sync::atomic::AtomicBool::new(false),
        reopen_ready: std::sync::atomic::AtomicBool::new(false),
        instance,
        providers,
        native_index_slots: Arc::new(Semaphore::new(jobs::MAX_RUNNING)),
        runner_slots: Arc::new(Semaphore::new(16)),
        notification_slots: Arc::new(Semaphore::new(1)),
        search_index: Mutex::default(),
        index_builder: Mutex::new(()),
        index_epoch: std::sync::atomic::AtomicU64::new(index_epoch),
        #[cfg(test)]
        batch_gate: Mutex::new(None),
        #[cfg(test)]
        outcome_payload_reads: std::sync::atomic::AtomicU64::new(0),
    });
    let initialized = async {
    // Reconcile startup input through the same pipeline, without resetting durable generations.
    if reconcile_input && let Ok(input) = crate::config::read_file(&service.config_path) {
        let active = service.config.pin();
        let candidate = crate::config::resolve(
            &input,
            service.profile.as_deref(),
            "",
            active.resolved().base_paths(),
        )?;
        if candidate.digest() == active.resolved().digest() {
            *service.last_config.lock().await = Some((
                crate::storage::hash(input.as_bytes()),
                json!({"status":"applied","active_generation":active.generation(),"unchanged":true}),
            ));
        } else {
            service.reload().await?;
        }
    }
    let scope = jobs::owner_scope();
    crate::domain::Domain::new(&service.storage)
        .ensure_local_reader(&scope.user, &scope, service.config.pin().generation())
        .await?;
    service.recover().await?;
    Ok(())
    }.await;
    if let Err(error) = initialized {
        service.close(Err(error)).await?;
    }
    Ok(service)
}

async fn reopen_service(service: Arc<Service>) -> Result<Arc<Service>> {
    let config = service.config.pin().resolved().clone();
    let path = service.config_path.clone();
    let profile = service.profile.clone();
    let last_config = service.last_config.lock().await.clone();
    let resources = service.resources.clone();
    let index_epoch = service
        .index_epoch
        .load(std::sync::atomic::Ordering::Acquire);
    let admission = std::mem::take(&mut *service.admission.lock().await);
    drop(service);
    // Native initialization and filesystem sync must not block the listener runtime.
    let runtime = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        runtime.block_on(open_service(
            config,
            path,
            profile,
            last_config,
            resources,
            index_epoch,
            admission,
        ))
    })
    .await
    .map_err(|_| Error("JOB_ERROR"))?
}

async fn serve<A, F>(mut service: Arc<Service>, mut accept: A) -> Result<()>
where
    A: FnMut() -> F,
    F: std::future::Future<Output = std::io::Result<(UnixStream, tokio::net::unix::SocketAddr)>>,
{
    let signals = (|| -> std::io::Result<_> {
        Ok((
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?,
        ))
    })();
    let (mut terminate, mut interrupt) = match signals {
        Ok(signals) => signals,
        Err(error) => return service.close(Err(error.into())).await,
    };
    loop {
        // Keep the signal receivers and socket owner across a controlled storage reopen.
        tokio::select! {
            biased;
            _ = terminate.recv() => return service.close(Ok(())).await,
            _ = interrupt.recv() => return service.close(Ok(())).await,
            _ = std::future::ready(()) => {},
        }
        let mut scheduler = tokio::spawn(service.clone().jobs());
        let mut scheduler_collected = false;
        let mut reopen = false;
        let slots = Arc::new(Semaphore::new(MAX_ACTIVE_EXCHANGES));
        let mut tasks = JoinSet::new();
        let mut watcher = tokio::time::interval(Duration::from_millis(500));
        watcher.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        let mut config_checks = JoinSet::new();
        let mut observed = None;
        let mut outcome = loop {
            tokio::select! {
                biased;
                _ = service.stop.notified() => break Ok(()),
                _ = terminate.recv() => break Ok(()),
                _ = interrupt.recv() => break Ok(()),
                result = &mut scheduler => {
                    scheduler_collected = true;
                    reopen = service.reopen_ready.load(std::sync::atomic::Ordering::Acquire);
                    break result.map_err(|_| Error("JOB_ERROR")).and_then(|r|r);
                },
                Some(result) = config_checks.join_next(), if !config_checks.is_empty() => {
                    observed = match result {
                        Ok(digest) => digest,
                        Err(_) => break Err(Error("JOB_ERROR")),
                    };
                },
                _ = watcher.tick(), if config_checks.is_empty() => {
                    // A slow config read or queued reload must not hold up accept().
                    config_checks.spawn(service.clone().observe_config(observed.take()));
                },
                Some(_) = tasks.join_next(), if !tasks.is_empty() => {},
                accepted = accept() => {
                    let (mut stream, _) = match accepted {
                        Ok(connection) => connection,
                        Err(error) => break Err(error.into()),
                    };
                    if !stream.peer_cred().is_ok_and(|peer| peer.uid() == rustix::process::geteuid().as_raw()) { continue; }
                    if tasks.len() >= MAX_IPC_CLIENTS {
                        reject_busy(stream, "client_limit").await;
                        continue;
                    }
                    let service = service.clone();
                    let slots = slots.clone();
                    let accepted_at = tokio::time::Instant::now();
                    tasks.spawn(async move {
                        // Waiting clients hold a socket only. Frame reads start after admission.
                        let _permit = match exchange_slot(&slots, accepted_at, &service.executing).await {
                            Ok(permit) => permit,
                            Err(reason) => return reject_busy(stream, reason).await,
                        };
                        let _ = tokio::time::timeout_at(
                            accepted_at + ipc::TRANSPORT_TIMEOUT, service.connection(&mut stream),
                        ).await;
                    });
                }
            }
        };
        slots.close();
        let first_error = std::sync::Mutex::new(outcome.as_ref().err().copied());
        let transition_error = &first_error;
        let transition = async move {
            service
                .stopping
                .store(true, std::sync::atomic::Ordering::Release);
            service.wake_jobs();
            while tasks.join_next().await.is_some() {}
            if !scheduler_collected {
                let drained = scheduler
                    .await
                    .map_err(|_| Error("JOB_ERROR"))
                    .and_then(|r| r);
                outcome = outcome.and(drained);
            }
            if let Err(error) = outcome {
                transition_error.lock().unwrap().get_or_insert(error);
            }
            // Record earlier scheduler and owner failures before waiting for file I/O.
            // Shutdown blocks new admissions and close_recording drains accepted reloads.
            let closed = service.close_recording(transition_error).await;
            let checked = config_checks.join_next().await;
            closed?;
            if let Some(result) = checked {
                result.map_err(|_| Error("JOB_ERROR"))?;
            }
            if !reopen
                || !service
                    .reopen_ready
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return Ok(None);
            }
            reopen_service(service).await.map(Some)
        };
        tokio::pin!(transition);
        let (next, accepting) = loop {
            tokio::select! {
                biased;
                result = &mut transition => break (result, Ok(())),
                accepted = accept() => match accepted {
                    Ok((stream, _)) => reject_busy(stream, "service_transition").await,
                    Err(error) => {
                        let error = Error::from(error);
                        first_error.lock().unwrap().get_or_insert(error);
                        break (transition.await, Err(error));
                    },
                },
            }
        };
        if let Err(error) = accepting {
            let error = first_error.lock().unwrap().unwrap_or(error);
            return match next {
                Ok(Some(service)) => service.close(Err(error)).await,
                _ => Err(error),
            };
        }
        let Some(next) = next? else {
            return Ok(());
        };
        service = next;
    }
}

async fn reject_busy(mut stream: UnixStream, admission: &'static str) {
    if !stream
        .peer_cred()
        .is_ok_and(|peer| peer.uid() == rustix::process::geteuid().as_raw())
    {
        return;
    }
    let _ = tokio::time::timeout(Duration::from_millis(100), async {
        let mut hello = ipc::hello();
        hello["error"] = Error("RESOURCE_BUSY").value();
        hello["error"]["admission"] = json!(admission);
        ipc::write(&mut stream, &hello).await
    })
    .await;
}
