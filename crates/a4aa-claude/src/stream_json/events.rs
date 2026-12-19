//! Stream event and transcript evidence extraction helpers for Claude Code
//! `stream-json` frames.

use serde_json::{json, Value};

/// Extract streamed text from a `stream_event` `content_block_delta` frame.
pub fn partial_text_delta(message: &Value) -> Option<&str> {
    (message.get("type").and_then(Value::as_str) == Some("stream_event"))
        .then(|| message.pointer("/event/delta/text").and_then(Value::as_str))
        .flatten()
}

/// Classify a frame's processing evidence kind (`"tool"`, `"reasoning"`, or
/// `"progress"`), omitting private reasoning text or tool arguments.
pub fn processing_evidence_kind(message: &Value) -> Option<&'static str> {
    let message_type = message.get("type").and_then(Value::as_str)?;
    if message_type == "assistant" {
        let blocks = message
            .pointer("/message/content")
            .and_then(Value::as_array)?;
        if blocks.iter().any(|block| {
            matches!(
                block.get("type").and_then(Value::as_str),
                Some("tool_use" | "server_tool_use")
            )
        }) {
            return Some("tool");
        }
        if blocks.iter().any(|block| {
            matches!(
                block.get("type").and_then(Value::as_str),
                Some("thinking" | "redacted_thinking")
            )
        }) {
            return Some("reasoning");
        }
    }
    if message_type == "stream_event" {
        let event_type = message.pointer("/event/type").and_then(Value::as_str);
        let block_type = message
            .pointer("/event/content_block/type")
            .and_then(Value::as_str);
        if event_type == Some("content_block_start")
            && matches!(block_type, Some("tool_use" | "server_tool_use"))
        {
            return Some("tool");
        }
        if event_type == Some("content_block_start")
            && matches!(block_type, Some("thinking" | "redacted_thinking"))
        {
            return Some("reasoning");
        }
        if matches!(event_type, Some("message_start" | "content_block_start")) {
            return Some("progress");
        }
    }
    None
}

/// Extract the first `tool_use` / `server_tool_use` name from an `assistant`
/// message or `content_block_start` stream event without exposing tool input.
pub fn processing_tool_name(message: &Value) -> Option<&str> {
    if message.get("type").and_then(Value::as_str) == Some("stream_event")
        && message.pointer("/event/type").and_then(Value::as_str) == Some("content_block_start")
    {
        let block = message.pointer("/event/content_block")?;
        if matches!(
            block.get("type").and_then(Value::as_str),
            Some("tool_use" | "server_tool_use")
        ) {
            let name = block.get("name").and_then(Value::as_str)?.trim();
            if !name.is_empty() {
                return Some(name);
            }
        }
        return None;
    }

    let blocks = message
        .pointer("/message/content")
        .and_then(Value::as_array)?;
    for block in blocks {
        if matches!(
            block.get("type").and_then(Value::as_str),
            Some("tool_use" | "server_tool_use")
        ) {
            let name = block.get("name").and_then(Value::as_str)?;
            if !name.trim().is_empty() {
                return Some(name);
            }
        }
    }
    None
}

/// Retain only the structured, redacted evidence needed to summarize a turn.
pub fn transcript_event(message: &Value) -> Option<Value> {
    if message.get("type").and_then(Value::as_str) == Some("system")
        && message.get("subtype").and_then(Value::as_str) == Some("permission_denied")
    {
        return Some(json!({"kind": "permissionDenied"}));
    }
    let evidence_kind = processing_evidence_kind(message)?;
    let mut event = json!({
        "kind": "processing",
        "evidenceKind": evidence_kind,
    });
    if let Some(tool_name) = processing_tool_name(message) {
        if let Some(object) = event.as_object_mut() {
            object.insert("toolName".to_string(), json!(tool_name));
        }
    }
    Some(event)
}
