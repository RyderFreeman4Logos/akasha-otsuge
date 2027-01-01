use super::{BindingLevel, CallerProof, FenceCoverage, Invocation};
use crate::capture::{Capture, CoverageLevel, EventKind, MessagePhase, Visibility};
use crate::config::Host;
use crate::domain::Domain;
use crate::storage::{Result as StorageResult, Storage, StorageError};
use serde_json::{Value, json};
pub(crate) fn read_current_turn(
    store: &Storage,
    invocation: &Invocation,
    grill_start: Option<&Invocation>,
) -> StorageResult<(Value, Option<super::CallerDecision>)> {
    invocation.ensure_local(store)?;
    let bound = invocation.diagnostic();
    let host = bound.capability.host;
    let version = match host {
        Host::Pi => super::pi::SOURCE_VERSION,
        Host::Codex => super::codex::SOURCE_VERSION,
        Host::Hermes => super::hermes::SOURCE_VERSION,
        Host::ClaudeCode => bound
            .capability
            .version
            .as_deref()
            .ok_or_else(|| StorageError::new("ADAPTER_UNSUPPORTED"))?,
    };
    let unavailable = || StorageError::new("BINDING_UNAVAILABLE");
    let gap = || StorageError::new("HISTORY_GAP");
    let limit = || StorageError::new("OUTPUT_LIMIT");
    let turn = bound.turn_id.as_deref().ok_or_else(unavailable)?;
    let call = bound.tool_call_id.as_deref().ok_or_else(unavailable)?;
    for anchor in std::iter::once(invocation).chain(grill_start) {
        let bound = anchor.diagnostic();
        if !matches!(bound.proof, CallerProof::RegisteredRoot { .. })
            || bound.binding_level() != BindingLevel::ExactTurn
            || bound.capability.binding != BindingLevel::ExactTurn
            || anchor.coverage() != FenceCoverage::CompleteToFence
        {
            return Err(unavailable());
        }
    }
    let binding = invocation.capture_binding()?;
    let context = invocation.read_context()?;
    let capture = Capture::new(store);
    let mut next = bound.tip.clone().ok_or_else(gap)?;
    let mut grill_action = None;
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
        let read_raw = host != Host::Codex || meta.visibility == Visibility::User;
        if read_raw {
            raw_budget = raw_budget.checked_sub(event.raw_bytes).ok_or_else(limit)?;
            let raw: Value = serde_json::from_slice(&capture.raw(&view)?)?;
            if meta.visibility == Visibility::User {
                let text = capture.text(&view)?;
                if text.is_empty()
                    || plain_user_text(host, &raw, turn).as_deref() != Some(text.as_str())
                {
                    return Err(unavailable());
                }
                if grill_start.is_some() && grill_action.is_none() {
                    return Err(unavailable());
                }
                return Ok((
                    json!({"invocation_id":invocation.id(),"text":text,"sources":event.normalized}),
                    grill_action,
                ));
            }
            let tool_name = if invocation.id().starts_with("current-turn/decision/") {
                "akasha_decision"
            } else if invocation.id().starts_with("current-turn/") {
                "akasha_current_turn"
            } else {
                "akasha_consult"
            };
            let tip = (depth == 0).then_some((call, tool_name));
            if depth == 0 && tool_name == "akasha_decision" {
                verify_recorded_action(host, &raw, call, invocation.id())?;
            }
            // Pi assigns a new turn ID to each assistant entry. Follow the actual parent chain.
            if depth > 0
                && let Some(start) = grill_start
                && start.diagnostic().tip.as_ref() == Some(&next)
            {
                let id = start
                    .diagnostic()
                    .tool_call_id
                    .as_deref()
                    .ok_or_else(unavailable)?;
                grill_action = Some(verify_recorded_action(host, &raw, id, start.id())?);
            }
            if !continuation(host, &raw, meta.visibility, turn, tip) {
                return Err(unavailable());
            }
        } else if !matches!(meta.kind, EventKind::Execution | EventKind::Message { .. }) {
            return Err(unavailable());
        }
        next = meta.parent.clone().ok_or_else(gap)?;
    }
    Err(limit())
}

fn plain_user_text(host: Host, raw: &Value, turn: &str) -> Option<String> {
    let (content, kind) = match host {
        Host::Pi if raw["type"] == "message" && raw["message"]["role"] == "user" => {
            (&raw["message"]["content"], "text")
        }
        Host::ClaudeCode
            if raw["type"] == "user"
                && raw["message"]["role"] == "user"
                && raw.get("forkedFrom").is_none()
                && raw["isMeta"] != true
                && raw["isCompactSummary"] != true
                && raw["isVisibleInTranscriptOnly"] != true =>
        {
            (&raw["message"]["content"], "text")
        }
        Host::Hermes if raw["role"] == "user" && raw["summary"] == false => {
            let text = raw["content"].as_str()?;
            return (!text.contains("[attachment payload unavailable]")).then(|| text.to_owned());
        }
        Host::Codex => {
            let item = &raw["payload"];
            let native = &item["internal_chat_message_metadata_passthrough"];
            let kinds = native["content_item_kinds"].as_array()?;
            if raw["type"] != "response_item"
                || item["type"] != "message"
                || item["role"] != "user"
                || native["turn_id"].as_str() != Some(turn)
                || kinds.len() != item["content"].as_array()?.len()
                || kinds.is_empty()
                || !kinds.iter().all(|kind| kind == "user.text")
            {
                return None;
            }
            (&item["content"], "input_text")
        }
        _ => return None,
    };
    if host != Host::Codex
        && let Some(text) = content.as_str()
    {
        return Some(text.to_owned());
    }
    let blocks = content.as_array()?;
    if blocks.is_empty() {
        return None;
    }
    blocks
        .iter()
        .map(|b| (b["type"] == kind).then(|| b["text"].as_str()).flatten())
        .collect::<Option<Vec<_>>>()
        .map(|texts| texts.join("\n"))
}

fn verify_recorded_action(
    host: Host,
    raw: &Value,
    call: &str,
    invocation: &str,
) -> StorageResult<super::CallerDecision> {
    let unavailable = || StorageError::new("BINDING_UNAVAILABLE");
    let blocks = match host {
        Host::Hermes => &raw["tool_calls"],
        Host::Pi | Host::ClaudeCode => &raw["message"]["content"],
        Host::Codex => return Err(unavailable()),
    };
    let mut matches = blocks
        .as_array()
        .ok_or_else(unavailable)?
        .iter()
        .filter(|block| block["id"].as_str() == Some(call));
    let block = matches.next().ok_or_else(unavailable)?;
    if matches.next().is_some() {
        return Err(StorageError::new("CALLER_AMBIGUOUS"));
    }
    let action: super::CallerDecision = match host {
        Host::Pi if block["type"] == "toolCall" && block["name"] == "akasha_decision" => {
            serde_json::from_value(block["arguments"].clone())
        }
        Host::ClaudeCode
            if block["type"] == "tool_use" && block["name"] == "mcp__akasha-otsuge__decision" =>
        {
            serde_json::from_value(block["input"].clone())
        }
        Host::Hermes
            if block["type"] == "function" && block["function"]["name"] == "akasha_decision" =>
        {
            serde_json::from_str(
                block["function"]["arguments"]
                    .as_str()
                    .ok_or_else(unavailable)?,
            )
        }
        _ => return Err(unavailable()),
    }
    .map_err(|_| unavailable())?;
    action
        .verify_action(invocation)
        .map_err(|_| StorageError::new("BINDING_CONFLICT"))?;
    Ok(action)
}

fn continuation(
    host: Host,
    raw: &Value,
    visibility: Visibility,
    turn: &str,
    tip: Option<(&str, &str)>,
) -> bool {
    if host == Host::Pi
        && (raw["type"] != "message" || (tip.is_some() && raw["id"].as_str() != Some(turn)))
    {
        return false;
    }
    if host == Host::ClaudeCode && raw.get("forkedFrom").is_some() {
        return false;
    }
    if tip.is_none() && visibility == Visibility::Session {
        // Claude inserts attachment notifications between the human input and assistant response.
        return host == Host::ClaudeCode && raw["type"] == "attachment";
    }
    let message = if host == Host::Hermes {
        raw
    } else {
        &raw["message"]
    };
    if visibility == Visibility::Tool && tip.is_none() {
        return match host {
            Host::Pi => message["role"] == "toolResult",
            Host::ClaudeCode => {
                message["role"] == "user"
                    && message["content"].as_array().is_some_and(|blocks| {
                        !blocks.is_empty() && blocks.iter().all(|b| b["type"] == "tool_result")
                    })
            }
            Host::Hermes => message["role"] == "tool" && message["tool_call_id"].is_string(),
            _ => false,
        };
    }
    if visibility != Visibility::Assistant || message["role"] != "assistant" {
        return false;
    }
    let blocks = if host == Host::Hermes {
        &message["tool_calls"]
    } else {
        &message["content"]
    };
    blocks.as_array().is_some_and(|blocks| {
        blocks.iter().any(|block| {
            let name = match host {
                Host::Pi
                    if block["type"] == "toolCall"
                        && (tip.is_some() || message["stopReason"] == "toolUse") =>
                {
                    block["name"].as_str()
                }
                Host::ClaudeCode if block["type"] == "tool_use" => block["name"].as_str(),
                Host::Hermes if block["type"] == "function" => block["function"]["name"].as_str(),
                _ => None,
            };
            name.is_some_and(|name| {
                tip.is_none_or(|(id, expected)| {
                    block["id"].as_str() == Some(id)
                        && match host {
                            Host::ClaudeCode => {
                                name == if expected == "akasha_consult" {
                                    "mcp__akasha-otsuge__consult"
                                } else if expected == "akasha_decision" {
                                    "mcp__akasha-otsuge__decision"
                                } else {
                                    "mcp__akasha-otsuge__current_turn"
                                }
                            }
                            _ => name == expected,
                        }
                })
            })
        })
    })
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_decision_ids_reject_changed_arguments_in_each_native_format() {
        use crate::adapter::CallerDecision;
        let original =
            json!({"action":"correct","memory_id":"format","revision":2,"claim":"Use TSV"});
        let action: CallerDecision = serde_json::from_value(original.clone()).unwrap();
        let operation = action.operation().unwrap();
        let mut edited = original.clone();
        edited["claim"] = json!("Use CSV");
        for (host, native_host) in [
            (Host::Pi, "pi"),
            (Host::Hermes, "hermes"),
            (Host::ClaudeCode, "claude"),
        ] {
            let invocation = operation.invocation_id(format!("{native_host}/historical-call"));
            let message = |args: &Value| match host {
                Host::Pi => {
                    json!({"message":{"content":[{"type":"toolCall","id":"call","name":"akasha_decision","arguments":args}]}})
                }
                Host::Hermes => {
                    json!({"tool_calls":[{"type":"function","id":"call","function":{"name":"akasha_decision","arguments":args.to_string()}}]})
                }
                Host::ClaudeCode => {
                    json!({"message":{"content":[{"type":"tool_use","id":"call","name":"mcp__akasha-otsuge__decision","input":args}]}})
                }
                Host::Codex => unreachable!(),
            };
            verify_recorded_action(host, &message(&original), "call", &invocation).unwrap();
            assert_eq!(
                verify_recorded_action(host, &message(&edited), "call", &invocation)
                    .unwrap_err()
                    .code,
                "BINDING_CONFLICT"
            );
        }
    }

    #[test]
    fn pi_user_originals_require_plain_text_and_contiguous_tool_calls() {
        let mut user = json!({"type":"message", "message":{"role":"user","content":[{"type":"text","text":"same bytes"}]}});
        assert_eq!(
            plain_user_text(Host::Pi, &user, "tip"),
            Some("same bytes".into())
        );
        user["message"]["role"] = json!("toolResult");
        assert_eq!(plain_user_text(Host::Pi, &user, "tip"), None);
        user["message"]["role"] = json!("user");
        user["message"]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"image"}));
        assert_eq!(plain_user_text(Host::Pi, &user, "tip"), None);

        let mut reply = json!({"type":"message","id":"tip", "message":{"role":"assistant", "stopReason":"toolUse",
            "content":[{"type":"toolCall","name":"akasha_consult","id":"native-call"}]}});
        assert!(continuation(
            Host::Pi,
            &reply,
            Visibility::Assistant,
            "tip",
            Some(("native-call", "akasha_consult"))
        ));
        assert!(!continuation(
            Host::Pi,
            &reply,
            Visibility::Assistant,
            "tip",
            Some(("other-call", "akasha_consult"))
        ));
        assert!(continuation(
            Host::Pi,
            &reply,
            Visibility::Assistant,
            "tip",
            None
        ));
        reply["message"]["stopReason"] = json!("stop");
        assert!(!continuation(
            Host::Pi,
            &reply,
            Visibility::Assistant,
            "tip",
            None
        ));
        assert!(!continuation(
            Host::Pi,
            &json!({"type":"compaction","summary":"same bytes"}),
            Visibility::Session,
            "tip",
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
            Some("same bytes".into())
        );
        assert_eq!(plain_user_text(Host::Codex, &user, "other"), None);
        user["payload"]["content"]
            .as_array_mut()
            .unwrap()
            .push(json!({"type":"input_text","text":"unclassified"}));
        assert_eq!(plain_user_text(Host::Codex, &user, "current"), None);
        user["payload"]["content"].as_array_mut().unwrap().pop();
        user["payload"]["internal_chat_message_metadata_passthrough"]["content_item_kinds"] =
            json!(["user.text", "user.text"]);
        assert_eq!(plain_user_text(Host::Codex, &user, "current"), None);

        user["payload"]["internal_chat_message_metadata_passthrough"]["content_item_kinds"] =
            json!(["environments.environment_context"]);
        assert_eq!(plain_user_text(Host::Codex, &user, "current"), None);
    }

    #[test]
    fn four_hosts_preserve_multiline_multiblock_utf8_bytes() {
        let blocks =
            json!([{"type":"text","text":"第一行\n第二行"},{"type":"text","text":"  café  "}]);
        let codex_blocks = json!([{"type":"input_text","text":"第一行\n第二行"},{"type":"input_text","text":"  café  "}]);
        let text = "第一行\n第二行\n  café  ";
        for (host, raw) in [
            (
                Host::Pi,
                json!({"type":"message","message":{"role":"user","content":blocks}}),
            ),
            (
                Host::ClaudeCode,
                json!({"type":"user","message":{"role":"user","content":blocks}}),
            ),
            (
                Host::Hermes,
                json!({"role":"user","summary":false,"content":text}),
            ),
            (
                Host::Codex,
                json!({"type":"response_item","payload":{"type":"message","role":"user","internal_chat_message_metadata_passthrough":{"turn_id":"turn","content_item_kinds":["user.text","user.text"]},"content":codex_blocks}}),
            ),
        ] {
            assert_eq!(plain_user_text(host, &raw, "turn").as_deref(), Some(text));
        }
    }
}
