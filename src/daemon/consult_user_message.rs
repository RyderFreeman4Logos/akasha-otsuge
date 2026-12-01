use super::*;
use crate::adapter::{BindingLevel, FenceCoverage};
use crate::capture::{Capture, CoverageLevel, EventKind, MessagePhase, Visibility};
use crate::storage::{Result as StorageResult, StorageError};

impl Service {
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
        let workspace = &invocation.diagnostic().workspace;
        if self.allowed_path(workspace).as_ref().ok() != Some(workspace)
            || self.authorize_native(&plan.native).is_err()
        {
            return Err(Error("READ_DENIED"));
        }
        Ok(self
            .storage
            .serialized_read(|| read_user_message(&self.storage, &invocation, id))
            .await?)
    }
}

fn read_user_message(store: &Storage, invocation: &Invocation, job: &str) -> StorageResult<Value> {
    invocation.ensure_local(store)?;
    let bound = invocation.diagnostic();
    let host = bound.capability.host;
    let version = match host {
        Host::Pi => "pi-session-v3",
        Host::Codex => "0.164.0",
        _ => return Err(StorageError::new("ADAPTER_UNSUPPORTED")),
    };
    let unavailable = || StorageError::new("BINDING_UNAVAILABLE");
    let gap = || StorageError::new("HISTORY_GAP");
    let limit = || StorageError::new("OUTPUT_LIMIT");
    let turn = bound.turn_id.as_deref().ok_or_else(unavailable)?;
    let call = bound.tool_call_id.as_deref().ok_or_else(unavailable)?;
    if bound.binding_level() != BindingLevel::ExactTurn
        || bound.capability.binding != BindingLevel::ExactTurn
        || invocation.coverage() != FenceCoverage::CompleteToFence
    {
        return Err(unavailable());
    }
    let binding = invocation.capture_binding()?;
    let context = invocation.read_context()?;
    let capture = Capture::new(store);
    let mut next = bound.tip.clone().ok_or_else(gap)?;
    let mut raw_budget = 64 * 1024_usize;
    for depth in 0..64 {
        let view = capture
            .event(&binding, &next, bound.capture_seq)?
            .ok_or_else(gap)?;
        let event = &view.event;
        let meta = &event.metadata;
        if next.source != bound.caller
            || meta.branch != bound.branch
            || meta.runtime_instance != bound.runtime_instance
            || meta.source_version != version
            || event.coverage != CoverageLevel::VisibleText
            || meta.fork_cutoff.is_some()
            || !store.locally_written(view.revision)?
        {
            return Err(gap());
        }
        Domain::new(store).permission(&context, Some(&event.scope))?;
        if meta.visibility == Visibility::User {
            if depth == 0
                || !matches!(
                    meta.kind,
                    EventKind::Message {
                        phase: MessagePhase::Final,
                        ..
                    }
                )
            {
                return Err(unavailable());
            }
            if event.text_bytes > 4096 {
                return Err(limit());
            }
        }
        // The Pi assistant tip is the authenticated tool call. Earlier assistant
        // entries may bridge tool calls only while that same user turn is open.
        // Codex instead records a native turn ID on the user response item.
        let read_raw = host == Host::Pi || meta.visibility == Visibility::User;
        if read_raw {
            raw_budget = raw_budget.checked_sub(event.raw_bytes).ok_or_else(limit)?;
            let raw: Value = serde_json::from_slice(&capture.raw(&view)?)?;
            if meta.visibility == Visibility::User {
                let text = capture.text(&view)?;
                if text.is_empty() || plain_user_text(host, &raw, turn) != Some(text.as_str()) {
                    return Err(unavailable());
                }
                return Ok(json!({"job_id":job,"text":text,"sources":event.normalized}));
            }
            if depth == 0 && raw["id"].as_str() != Some(turn) {
                return Err(unavailable());
            }
            if !pi_continuation(&raw, meta.visibility, (depth == 0).then_some(call)) {
                return Err(unavailable());
            }
        } else if !matches!(meta.kind, EventKind::Execution | EventKind::Message { .. }) {
            return Err(unavailable());
        }
        next = meta.parent.clone().ok_or_else(gap)?;
    }
    Err(limit())
}

fn plain_user_text<'a>(host: Host, raw: &'a Value, turn: &str) -> Option<&'a str> {
    let (blocks, kind) = match host {
        Host::Pi if raw["type"] == "message" && raw["message"]["role"] == "user" => {
            let content = &raw["message"]["content"];
            if let Some(text) = content.as_str() {
                return Some(text);
            }
            (content, "text")
        }
        Host::Codex => {
            let item = &raw["payload"];
            let native = &item["internal_chat_message_metadata_passthrough"];
            if raw["type"] != "response_item"
                || item["type"] != "message"
                || item["role"] != "user"
                || native["turn_id"].as_str() != Some(turn)
                || native["content_item_kinds"] != json!(["user.text"])
            {
                return None;
            }
            (&item["content"], "input_text")
        }
        _ => return None,
    };
    let [block] = blocks.as_array()?.as_slice() else {
        return None;
    };
    if block["type"] == kind {
        block["text"].as_str()
    } else {
        None
    }
}

fn pi_continuation(raw: &Value, visibility: Visibility, tip_call: Option<&str>) -> bool {
    if raw["type"] != "message" {
        return false;
    }
    let message = &raw["message"];
    match visibility {
        Visibility::Assistant if message["role"] == "assistant" => {
            (tip_call.is_some() || message["stopReason"] == "toolUse")
                && message["content"].as_array().is_some_and(|blocks| {
                    blocks.iter().any(|block| {
                        block["type"] == "toolCall"
                            && tip_call.is_none_or(|call| {
                                block["id"].as_str() == Some(call)
                                    && block["name"] == "akasha_consult"
                            })
                    })
                })
        }
        Visibility::Tool => tip_call.is_none() && message["role"] == "toolResult",
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pi_user_originals_require_single_plain_text_and_contiguous_tool_calls() {
        let mut user = json!({"type":"message", "message":{"role":"user","content":[{"type":"text","text":"same bytes"}]}});
        assert_eq!(plain_user_text(Host::Pi, &user, "tip"), Some("same bytes"));
        user["message"]["role"] = json!("toolResult");
        assert_eq!(plain_user_text(Host::Pi, &user, "tip"), None);
        user["message"]["role"] = json!("user");
        user["message"]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"image"}));
        assert_eq!(plain_user_text(Host::Pi, &user, "tip"), None);

        let mut reply = json!({"type":"message", "message":{"role":"assistant", "stopReason":"toolUse",
            "content":[{"type":"toolCall","name":"akasha_consult","id":"native-call"}]}});
        assert!(pi_continuation(
            &reply,
            Visibility::Assistant,
            Some("native-call")
        ));
        assert!(!pi_continuation(
            &reply,
            Visibility::Assistant,
            Some("other-call")
        ));
        assert!(pi_continuation(&reply, Visibility::Assistant, None));
        reply["message"]["stopReason"] = json!("stop");
        assert!(!pi_continuation(&reply, Visibility::Assistant, None));
        assert!(!pi_continuation(
            &json!({"type":"compaction","summary":"same bytes"}),
            Visibility::Session,
            None
        ));
    }

    #[test]
    fn codex_requires_the_native_user_text_kind_and_turn() {
        let mut user = json!({"type":"response_item","payload":{"type":"message","role":"user",
            "internal_chat_message_metadata_passthrough":{"turn_id":"current","content_item_kinds":["user.text"]},
            "content":[{"type":"input_text","text":"same bytes"}]}});
        assert_eq!(
            plain_user_text(Host::Codex, &user, "current"),
            Some("same bytes")
        );
        assert_eq!(plain_user_text(Host::Codex, &user, "other"), None);
        user["payload"]["internal_chat_message_metadata_passthrough"]["content_item_kinds"] =
            json!(["environments.environment_context"]);
        assert_eq!(plain_user_text(Host::Codex, &user, "current"), None);
    }
}
