//! Bounded, one-request-per-connection local management protocol.
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixStream;

pub const VERSION: u32 = 1;
pub const INDEX_NOT_READY_HELP: &str = "The index is unavailable. To retrieve existing choices, run index sync with a fresh idempotency key, wait for its job, then retry the search with a new key. To make a new decision, use grillme with an optional query for the question.";
pub const MAX_MESSAGE: usize = 2 * 1024 * 1024;
pub const TRANSPORT_TIMEOUT: Duration = Duration::from_secs(10);

/// Follow an authorized job read with bounded backoff. Preserve the last state on timeout.
pub async fn wait_job<F: Future<Output = Result<Value>> + Send>(
    timeout: Duration,
    mut read: impl FnMut() -> F + Send,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + timeout;
    let mut delay = Duration::from_millis(100);
    let mut last_pending = json!({});
    while tokio::time::Instant::now() < deadline {
        let Ok(result) = tokio::time::timeout_at(deadline, read()).await else {
            break;
        };
        match result {
            Ok(response) => match (response.get("error"), response["data"]["state"].as_str()) {
                (Some(error), _) if error["code"] == "RESOURCE_BUSY" => (),
                (Some(_), _) | (None, Some("succeeded" | "failed" | "cancelled")) => {
                    return Ok(response);
                }
                (None, Some("queued" | "running")) => last_pending = response,
                _ => return Err(Error("PROTOCOL_INVALID")),
            },
            // A follow-up read can be repeated after its own transport deadline.
            Err(Error("IPC_TIMEOUT" | "RESOURCE_BUSY")) => (),
            Err(error) => return Err(error),
        }
        let now = tokio::time::Instant::now();
        // Leave time for another read when a full backoff would consume the deadline.
        let remaining = deadline.saturating_duration_since(now);
        let sleep = delay.min((remaining / 2).max(Duration::from_millis(1)));
        tokio::time::sleep_until(deadline.min(now + sleep)).await;
        delay = (delay * 2).min(Duration::from_secs(2));
    }
    last_pending["error"] = json!({"code":"WAIT_TIMEOUT"});
    Ok(last_pending)
}

/// Project a grant-checked search onto the fields used by decision clients.
pub fn checked_decision_result(result: &Value) -> Result<Value> {
    if result["retrieval_mode"] != "checked_selection" || !result["checked_at_seq"].is_u64() {
        return Err(Error("PROTOCOL_INVALID"));
    }
    let raw = result["output"].as_str().ok_or(Error("PROTOCOL_INVALID"))?;
    let output: Value = serde_json::from_str(raw).map_err(|_| Error("PROTOCOL_INVALID"))?;
    let selections = |name: &str| -> Result<Vec<Value>> {
        let rows = output[name].as_array().ok_or(Error("PROTOCOL_INVALID"))?;
        rows.iter().map(|item| {
            let memory = &item["memory"];
            let revision = &memory["revision"];
            let record = &memory["record"];
            let draft = &record["draft"];
            let id = revision["key"]["id"].as_str().ok_or(Error("PROTOCOL_INVALID"))?;
            let seq = revision["commit_seq"].as_u64().ok_or(Error("PROTOCOL_INVALID"))?;
            Ok(json!({
                "memory_id": id, "revision": seq, "kind": draft["kind"], "claim": draft["claim"],
                "authority": record["authority"], "lifecycle": record["lifecycle"],
                "origin": record["provenance"]["origin"], "previous_revision": memory["previous"],
                "source_spans": draft["source_spans"], "conditions": draft["conditions"],
                "assumptions": draft["assumptions"], "scope": draft["scope"],
                "valid_from_ms": draft["valid_from_ms"], "valid_until_ms": draft["valid_until_ms"]
            }))
        }).collect()
    };
    Ok(json!({
        "receipt_id": result["receipt_id"], "checked_at_seq": result["checked_at_seq"],
        "search_read_seq": result["search_read_seq"], "status": output["status"],
        "coverage": output["coverage"], "items": selections("items")?, "rules": selections("rules")?
    }))
}

const CORRECTION_RETRY_PREFIX: &str = "decision-sync/retry/";

pub(crate) fn correction_sync_ids(patch: &str, revision: u64) -> [String; 2] {
    use crate::storage::hash;
    let sync = format!("decision-sync/{}/{revision}", hash(patch.as_bytes()));
    let retry = format!("{CORRECTION_RETRY_PREFIX}{}", hash(sync.as_bytes()));
    [sync, retry]
}

/// Only for the initial reply from `correct_decision`. It checked the sync target
/// and reauthorized the turn and patch immediately before returning.
pub fn completed_correction(
    receipt: &Value,
    patch: &str,
    memory: &str,
    previous: u64,
    group: Option<&crate::grill::CorrectionGroup>,
) -> bool {
    let Some(revision) = receipt["revision"].as_u64() else {
        return false;
    };
    if receipt["sync_state"] != "succeeded"
        || receipt.get("error").is_some()
        || receipt.get("sync_error").is_some()
        || receipt.get("sync_pending").is_some()
        || receipt.get("sync_recovery").is_some()
        || receipt["patch_id"] != patch
        || receipt["memory_id"] != memory
        || revision <= previous
        || !correction_sync_ids(patch, revision)
            .iter()
            .any(|id| receipt["sync_job_id"] == *id)
    {
        return false;
    }
    let Some(group) = group else {
        return receipt.get("grill_job_id").is_none() && receipt.get("targets").is_none();
    };
    receipt["grill_job_id"] == group.job_id
        && receipt["targets"].as_array().is_some_and(|rows| {
            rows.len() == group.targets.len()
                && rows.iter().zip(&group.targets).all(|(row, target)| {
                    row["role"] == target.role
                        && row["memory_id"] == target.memory_id
                        && row["previous_revision"] == target.revision
                        && row["revision"] == revision
                })
        })
}

/// A failed follow-up read cannot undo a committed correction.
pub fn update_correction_sync(receipt: &mut Value, read: Result<Value>) {
    let response = match read {
        Ok(response) => response,
        Err(error) => {
            receipt["sync_error"] = json!(error.0);
            return;
        }
    };
    let state = response["data"]["state"].as_str();
    if let Some(state) = state {
        receipt["sync_state"] = json!(state);
    }
    if let Some(code) = response["error"]["code"].as_str() {
        receipt["sync_error"] = json!(code);
        if code == "WAIT_TIMEOUT" {
            receipt["sync_pending"] = json!(true);
        }
    } else if matches!(state, Some("failed" | "cancelled")) {
        receipt["sync_error"] = json!(response["data"]["error"].as_str().unwrap_or("JOB_FAILED"));
        // A replacement can finish while the caller waits. Replaying the
        // correction now would only return this same terminal job.
        if receipt["sync_job_id"]
            .as_str()
            .is_some_and(|id| id.starts_with(CORRECTION_RETRY_PREFIX))
        {
            receipt["sync_recovery"] = json!("new_index_sync");
        }
    } else if state.is_none() {
        receipt["sync_error"] = json!("PROTOCOL_INVALID");
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Error(pub &'static str);
pub type Result<T> = std::result::Result<T, Error>;
impl From<std::io::Error> for Error {
    fn from(_: std::io::Error) -> Self {
        Self("IO_ERROR")
    }
}
impl From<serde_json::Error> for Error {
    fn from(_: serde_json::Error) -> Self {
        Self("INVALID_REQUEST")
    }
}
impl From<crate::storage::StorageError> for Error {
    fn from(error: crate::storage::StorageError) -> Self {
        Self(error.code)
    }
}
impl From<crate::config::ConfigError> for Error {
    fn from(error: crate::config::ConfigError) -> Self {
        Self(error.code)
    }
}
impl From<crate::adapter::AdapterError> for Error {
    fn from(error: crate::adapter::AdapterError) -> Self {
        use crate::adapter::ErrorCode::*;
        Self(match error.code {
            InvalidArgument => "INVALID_ARGUMENT",
            ProtocolInvalid => "PROTOCOL_INVALID",
            OutputLimit => "OUTPUT_LIMIT",
            BudgetExhausted => "BUDGET_EXHAUSTED",
            DelegationUnavailable => "DELEGATION_UNAVAILABLE",
            Cancelled => "CANCELLED",
            WorkflowTimeout => "WORKFLOW_TIMEOUT",
            QueueTimeout => "QUEUE_TIMEOUT",
            ProviderTimeout => "PROVIDER_TIMEOUT",
            RunnerTimeout => "RUNNER_TIMEOUT",
            ConfigInvalid => "CONFIG_INVALID",
            BindingUnavailable => "BINDING_UNAVAILABLE",
            CallerAmbiguous => "CALLER_AMBIGUOUS",
            AdapterUnsupported => "ADAPTER_UNSUPPORTED",
            HistoryGap => "HISTORY_GAP",
            ExecutorUnavailable => "EXECUTOR_UNAVAILABLE",
            AuthRequired => "AUTH_REQUIRED",
            RunnerIncomplete => "RUNNER_INCOMPLETE",
            RunnerFailed => "RUNNER_FAILED",
            ToolDenied => "TOOL_DENIED",
            ReadDenied => "READ_DENIED",
            SourceUnavailable => "SOURCE_UNAVAILABLE",
            BindingConflict => "BINDING_CONFLICT",
            SourceChanged => "SOURCE_CHANGED",
        })
    }
}
impl Error {
    pub fn exit_code(self) -> u8 {
        match self.0 {
            "INVALID_ARGUMENT" | "INVALID_REQUEST" | "CONFIG_INVALID" => 2,
            "DAEMON_UNAVAILABLE" => 3,
            "RESOURCE_BUSY" => 4,
            _ => 1,
        }
    }
    pub fn value(self) -> Value {
        let message = match self.0 {
            "RESOURCE_BUSY" => {
                return json!({
                    "code": self.0,
                    "message": "Wait for capacity, then retry the same request with its original idempotency key, if any.",
                    "retry_when": "capacity_available"
                });
            }
            "INVALID_ARGUMENT" => "Use --help for supported arguments",
            "IO_ERROR" => "Could not complete input or output",
            "DAEMON_UNAVAILABLE" => "The local daemon is unavailable",
            _ => "The operation could not be completed",
        };
        json!({"code":self.0,"message":message})
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub protocol_version: u32,
    pub request_id: String,
    #[serde(default)]
    pub deadline_ms: Option<u64>,
    pub command: Command,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    IncidentShow {
        id: String,
        after: Option<String>,
    },
    IncidentList {
        scope: crate::domain::Scope,
        after: Option<String>,
    },
    IncidentUpdate {
        update: crate::domain::ReviewUpdate,
        idempotency_key: String,
    },
    OutcomeContext {
        invocation_id: String,
    },
    OutcomeLogWrite {
        chunk: crate::outcome::LogChunk,
    },
    OutcomeLog {
        id: String,
        index: usize,
        start: usize,
    },
    OutcomeSubmit {
        event: crate::outcome::Event,
    },
    OutcomeShow {
        id: String,
    },
    Pi {
        event: crate::adapter::pi::NativeEvent,
    },
    Hermes {
        event: crate::adapter::hermes::NativeEvent,
    },
    Codex {
        event: crate::adapter::codex::NativeEvent,
    },
    Status,
    Doctor,
    Stop,
    ConfigValidate,
    ConfigReload,
    ConfigStatus,
    ConfigShow,
    Claude {
        event: crate::adapter::claude::NativeEvent,
    },
    Reconcile {
        binding: CaptureInput,
        path: std::path::PathBuf,
        idempotency_key: String,
    },
    ModelRun {
        plan: crate::provider::Plan,
        idempotency_key: String,
    },
    ExtractionRun {
        plan: crate::extraction::Plan,
        idempotency_key: String,
    },
    GrillStart {
        invocation_id: String,
        project: Option<String>,
        question: Option<String>,
        idempotency_key: String,
    },
    GrillAnswers {
        job_id: String,
    },
    DecisionCorrectionCheck {
        invocation_id: String,
        patch_id: String,
        grill_job_id: Option<String>,
    },
    // Older daemons must reject the write before a CLI needs the post-sync check.
    #[serde(rename = "decision_correct_checked", alias = "decision_correct")]
    DecisionCorrect {
        invocation_id: String,
        memory_id: String,
        expected_revision: u64,
        claim: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        qualifiers: Option<crate::adapter::DecisionQualifiers>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        grill_group: Option<crate::grill::CorrectionGroup>,
        idempotency_key: String,
    },
    GrillRun {
        plan: crate::grill::Plan,
        idempotency_key: String,
    },
    GrillChoose {
        choice: crate::grill::Choice,
        idempotency_key: String,
    },
    GrillResume {
        job_id: String,
        idempotency_key: String,
    },
    RetrievalRun {
        plan: crate::retrieval::Request,
        idempotency_key: String,
    },
    IndexStatus {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_queue: bool,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        include_build_epoch: bool,
    },
    OriginalShow {
        range: crate::domain::OriginalRange,
    },
    JobShow {
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        check_selected: bool,
    },
    ConsultShow {
        id: String,
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        answer_fields: bool,
    },
    ConsultUserMessage {
        id: String,
    },
    ConsultReceipt {
        id: String,
        #[serde(default)]
        full: bool,
    },
    ConsultOriginal {
        id: String,
        source: usize,
        #[serde(default)]
        start: usize,
    },
    JobCancel {
        id: String,
    },
    JobList {
        after: Option<String>,
    },
    MemoryShow {
        id: String,
        at: Option<u64>,
    },
    MemoryExport {
        id: String,
    },
    PatchApply {
        patch: crate::domain::MemoryPatch,
        idempotency_key: String,
    },
    PatchShow {
        id: String,
    },
    EditorRun {
        feedback: crate::editor::Feedback,
        idempotency_key: String,
    },
    NotifyList {
        scope: crate::domain::Scope,
        after: Option<String>,
    },
    NotifyShow {
        id: String,
    },
    NotifyAck {
        id: String,
        generation: u64,
        idempotency_key: String,
    },
    ReviewList {
        scope: crate::domain::Scope,
        after: Option<String>,
    },
    ReviewOpen {
        memory_id: String,
        expected_revision: u64,
        reason: String,
        idempotency_key: String,
    },
    ReviewShow {
        id: String,
        at: Option<u64>,
    },
    ReviewState {
        id: String,
        expected_revision: u64,
        state: crate::domain::ReviewState,
        reason: String,
        idempotency_key: String,
    },
    ReviewPreview {
        decision: crate::domain::ReviewDecision,
        idempotency_key: String,
    },
    ReviewApply {
        decision: crate::domain::ReviewDecision,
        idempotency_key: String,
        preview_sha256: String,
    },
    MemoryHistory {
        id: String,
        from: u64,
        to: Option<u64>,
        cursor: Option<crate::domain::HistoryCursor>,
    },
    StateShow {
        scope: crate::domain::Scope,
        at: u64,
        cursor: Option<crate::domain::StateCursor>,
    },
    StateDiff {
        scope: crate::domain::Scope,
        from: u64,
        to: u64,
        cursor: Option<crate::domain::StateCursor>,
    },
    ReceiptShow {
        id: String,
    },
    ReceiptReplay {
        id: String,
    },
    AccessSet {
        scope: Option<crate::domain::Scope>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CaptureInput {
    pub source: crate::capture::SourceIdentity,
    pub scope: crate::domain::Scope,
    pub stream: String,
    pub coverage: crate::capture::CoverageLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<crate::config::Host>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub until_event: Option<String>,
}
impl CaptureInput {
    pub(crate) fn binding(&self) -> Result<crate::capture::CaptureBinding> {
        if self
            .until_event
            .as_ref()
            .is_some_and(|id| !identifier(id) || self.host.is_none())
        {
            return Err(Error("INVALID_CAPTURE_BINDING"));
        }
        if let Some(host) = self.host {
            let host_valid = match host {
                crate::config::Host::Pi => {
                    self.source.adapter == "pi"
                        && self.source.agent == "main"
                        && self.stream == crate::adapter::pi::TRANSCRIPT_STREAM
                }
                crate::config::Host::Codex => {
                    self.source.adapter == "codex"
                        && self.source.agent == "main"
                        && self.stream == crate::adapter::codex::TRANSCRIPT_STREAM
                }
                crate::config::Host::Hermes => {
                    self.source.adapter == "hermes"
                        && (self.source.agent == "main" || self.source.agent == self.source.session)
                        && self.stream == crate::adapter::hermes::BACKGROUND_STREAM
                }
                crate::config::Host::ClaudeCode => {
                    self.source.adapter == "claude_code"
                        && self.source.thread
                            == if self.source.agent == "main" {
                                self.source.session.clone()
                            } else {
                                format!("{}/{}", self.source.session, self.source.agent)
                            }
                }
            };
            if !host_valid
                || (host != crate::config::Host::ClaudeCode
                    && self.source.session != self.source.thread)
                || self.coverage != crate::capture::CoverageLevel::VisibleText
            {
                return Err(Error("INVALID_CAPTURE_BINDING"));
            }
        }
        Ok(crate::capture::CaptureBinding::from_source(
            self.source.clone(),
            self.scope.clone(),
            &self.stream,
            self.coverage,
        )?)
    }
}

pub fn now_ms() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .ok_or(Error("CLOCK_ERROR"))
}

pub(crate) fn identifier(value: &str) -> bool {
    !value.trim().is_empty() && value.len() <= 256 && !value.chars().any(char::is_control)
}

pub(crate) fn hello() -> Value {
    json!({"protocol_version":VERSION,"capabilities":["daemon", "config", "capture_jobs", "model_jobs", "retrieval_jobs", "index_status", "original_range"],"max_message_bytes":MAX_MESSAGE})
}

pub(crate) fn response(request: Option<&str>, result: Result<Value>) -> Value {
    match result {
        Ok(data) => {
            // json! would copy the entire response, including nested receipt bodies.
            let mut reply =
                json!({"schema_version":VERSION,"request_id":request,"sequence":1,"data":null});
            reply["data"] = data;
            reply
        }
        Err(error) => {
            json!({"schema_version":VERSION,"request_id":request,"sequence":1,"error":error.value()})
        }
    }
}

pub(crate) async fn read<T: DeserializeOwned>(stream: &mut UnixStream) -> Result<T> {
    read_bounded(stream, MAX_MESSAGE).await
}
pub(crate) async fn read_bounded<T: DeserializeOwned>(
    stream: &mut UnixStream,
    limit: usize,
) -> Result<T> {
    let size = stream.read_u32().await? as usize;
    if size == 0 || size > limit {
        return Err(Error("MESSAGE_TOO_LARGE"));
    }
    let mut bytes = vec![0; size];
    stream.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub(crate) async fn write(stream: &mut UnixStream, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    if bytes.len() > MAX_MESSAGE {
        return Err(Error("RESULT_TOO_LARGE"));
    }
    stream.write_u32(bytes.len() as u32).await?;
    stream.write_all(&bytes).await?;
    Ok(())
}

async fn exchange(
    path: &Path,
    request: &Request,
    request_sent: &mut bool,
) -> Result<(UnixStream, Value)> {
    *request_sent = false;
    tokio::time::timeout(TRANSPORT_TIMEOUT, async {
        let mut stream = UnixStream::connect(path)
            .await
            .map_err(|_| Error("DAEMON_UNAVAILABLE"))?;
        if stream.peer_cred()?.uid() != rustix::process::geteuid().as_raw() {
            return Err(Error("PEER_DENIED"));
        }
        let greeting: Value = read(&mut stream).await?;
        if greeting["protocol_version"] != VERSION || greeting["max_message_bytes"] != MAX_MESSAGE {
            return Err(Error("PROTOCOL_VERSION"));
        }
        if greeting["error"]["code"] == "RESOURCE_BUSY" {
            let mut reply = response(Some(&request.request_id), Err(Error("RESOURCE_BUSY")));
            if let Some(reason @ ("client_limit" | "slot_timeout" | "service_transition")) =
                greeting["error"]["admission"].as_str()
            {
                reply["error"]["admission"] = json!(reason);
            }
            return Ok((stream, reply));
        }
        write(&mut stream, request).await?;
        *request_sent = true;
        let result: Value = read(&mut stream).await?;
        if result["schema_version"] != VERSION
            || result["request_id"].as_str() != Some(&request.request_id)
            || result["sequence"] != 1
        {
            return Err(Error("PROTOCOL_ERROR"));
        }
        Ok((stream, result))
    })
    .await
    .map_err(|_| Error("IPC_TIMEOUT"))?
}

pub async fn call(path: &Path, request: &Request) -> Result<Value> {
    call_tracking_send(path, request, &mut false).await
}

/// Record whether the entire request frame was sent before a transport failure.
pub async fn call_tracking_send(
    path: &Path,
    request: &Request,
    request_sent: &mut bool,
) -> Result<Value> {
    Ok(exchange(path, request, request_sent).await?.1)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DeliveryAck {
    pub protocol_version: u32,
    pub receipt_id: String,
    pub output_sha256: String,
}

pub async fn replay(
    path: &Path,
    request: &Request,
    emit: impl FnOnce(&[u8]) -> Result<()>,
) -> Result<Value> {
    let (mut stream, response) = exchange(path, request, &mut false).await?;
    if response.get("error").is_some() {
        return Ok(response);
    }
    let bytes = response["data"]["output"]
        .as_str()
        .ok_or(Error("PROTOCOL_ERROR"))?
        .as_bytes();
    let receipt_id = response["data"]["receipt_id"]
        .as_str()
        .ok_or(Error("PROTOCOL_ERROR"))?;
    let digest = crate::storage::hash(bytes);
    if response["data"]["output_sha256"] != digest {
        return Err(Error("PROTOCOL_ERROR"));
    }
    emit(bytes)?;
    tokio::time::timeout(TRANSPORT_TIMEOUT, async {
        write(
            &mut stream,
            &DeliveryAck {
                protocol_version: VERSION,
                receipt_id: receipt_id.into(),
                output_sha256: digest,
            },
        )
        .await?;
        let acknowledgement: Value = read(&mut stream).await?;
        if acknowledgement["schema_version"] != VERSION
            || acknowledgement["request_id"] != request.request_id
            || acknowledgement["sequence"] != 2
        {
            return Err(Error("PROTOCOL_ERROR"));
        }
        Ok(acknowledgement)
    })
    .await
    .map_err(|_| Error("IPC_TIMEOUT"))?
}

#[test]
fn completed_correction_checks_the_other_grill_target() {
    let group = serde_json::from_value(json!({"job_id":"job","question_id":"q","targets":[
        {"role":"expert","memory_id":"a","revision":2,"claim":"CSV"},
        {"role":"reviewer","memory_id":"b","revision":3,"claim":"CSV"}
    ]}))
    .unwrap();
    let mut receipt = json!({
        "patch_id":"p","memory_id":"b","revision":4,
        "sync_state":"succeeded","sync_job_id":correction_sync_ids("p", 4)[0],
        "grill_job_id":"job","targets":[
            {"role":"expert","memory_id":"a","previous_revision":2,"revision":4},
            {"role":"reviewer","memory_id":"b","previous_revision":3,"revision":4}
        ]
    });
    assert!(completed_correction(&receipt, "p", "b", 3, Some(&group)));
    receipt["targets"][0]["previous_revision"] = json!(1);
    assert!(!completed_correction(&receipt, "p", "b", 3, Some(&group)));
}

#[test]
fn response_moves_the_nested_body_without_changing_the_wire_format() {
    let data = json!({"result": {"output": "行\\\"\n".repeat(16384)}});
    let body = data["result"]["output"].as_str().unwrap().as_ptr();
    let expected = json!({"schema_version":VERSION,"request_id":"read","sequence":1,"data":data});
    let reply = response(Some("read"), Ok(data));
    assert_eq!(
        reply["data"]["result"]["output"].as_str().unwrap().as_ptr(),
        body
    );
    assert_eq!(
        serde_json::to_vec(&reply).unwrap(),
        serde_json::to_vec(&expected).unwrap()
    );
}
