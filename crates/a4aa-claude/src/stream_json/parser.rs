//! Byte-line parser and outbound control frame builders for Claude Code
//! bidirectional `stream-json`.

use super::control::PermissionRequestDetails;
use super::failure::ProtocolFailure;
use super::launch::LaunchIdentity;
use super::params::DriverConfig;
use super::state::{ClaudeCodeStateMachine, ClaudeStreamEvent, ProtocolFinishReport};
use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use serde_json::{json, Value};
use std::io;
use uuid::Uuid;

/// Serialize one `stream-json` frame terminated with a single newline.
pub fn encode_message(message: &Value) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(message).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Build the initial `user` message frame carrying `prompt`.
pub fn user_message_frame(prompt: &str) -> Value {
    json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{"type": "text", "text": prompt}]
        }
    })
}

/// Build a steering `user` message frame, or `None` when `text` is blank.
pub fn steer_user_frame(text: &str) -> Option<Value> {
    (!text.trim().is_empty()).then(|| user_message_frame(text))
}

/// Build an outbound `control_request` with `subtype: "interrupt"`.
pub fn interrupt_control_request() -> Value {
    json!({
        "type": "control_request",
        "request_id": Uuid::new_v4().to_string(),
        "request": {"subtype": "interrupt"}
    })
}

/// Build an outbound `control_response` allowing a `can_use_tool` /
/// `permission_request` prompt, forwarding `updatedInput` when provided.
pub fn permission_allow_response(request_id: &str, updated_input: Option<&Value>) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {
                "behavior": "allow",
                "updatedInput": updated_input.cloned().unwrap_or_else(|| json!({})),
            }
        }
    })
}

/// Build an outbound `control_response` denying a `can_use_tool` /
/// `permission_request` prompt.
pub fn permission_deny_response(request_id: &str, message: Option<&str>) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "success",
            "request_id": request_id,
            "response": {
                "behavior": "deny",
                "message": message.unwrap_or("Permission denied by client.")
            }
        }
    })
}

/// Build a legacy `permission_response` control frame (`allow` / `deny`).
pub fn permission_response(request_id: &str, tool_use_id: Option<&str>, allow: bool) -> Value {
    let mut response = serde_json::Map::new();
    response.insert("subtype".to_owned(), json!("permission_response"));
    response.insert("request_id".to_owned(), json!(request_id));
    if let Some(tool_use_id) = tool_use_id {
        response.insert("tool_use_id".to_owned(), json!(tool_use_id));
    }
    response.insert(
        "response".to_owned(),
        json!(if allow { "allow" } else { "deny" }),
    );
    json!({"type": "control_response", "response": response})
}

/// Build an error `control_response` refusing an unsupported `control_request`.
pub fn denied_control_response(request_id: &str) -> Value {
    json!({
        "type": "control_response",
        "response": {
            "subtype": "error",
            "request_id": request_id,
            "error": "Client interaction is unavailable."
        }
    })
}

/// Extract permission prompt details from a `control_request` frame (`can_use_tool`
/// or `permission_request`), returning `None` for other control subtypes.
pub fn permission_request_details(message: &Value) -> Option<PermissionRequestDetails> {
    let request_id = message.get("request_id").and_then(Value::as_str)?;
    let request = message.get("request")?;
    let subtype = request
        .get("subtype")
        .or_else(|| request.get("type"))
        .and_then(Value::as_str)?;
    if !matches!(subtype, "permission_request" | "can_use_tool") {
        return None;
    }
    let tool_use = request.get("toolUse").or_else(|| request.get("tool_use"));
    let tool_use_id = request
        .get("tool_use_id")
        .or_else(|| request.get("toolUseId"))
        .or_else(|| tool_use.and_then(|value| value.get("id")))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let tool_name = request
        .get("tool_name")
        .or_else(|| request.get("toolName"))
        .or_else(|| tool_use.and_then(|value| value.get("name")))
        .and_then(Value::as_str)
        .map(|name| name.chars().take(64).collect::<String>());
    let raw_input = request
        .get("input")
        .or_else(|| tool_use.and_then(|value| value.get("input")))
        .cloned();
    let prompt = request
        .get("prompt")
        .or_else(|| request.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let summary = prompt
        .or_else(|| {
            tool_name
                .as_ref()
                .map(|name| format!("Claude Code requests permission for: {name}"))
        })
        .unwrap_or_else(|| "Claude Code requests permission to continue.".to_owned());
    Some(PermissionRequestDetails {
        request_id: request_id.to_owned(),
        tool_use_id,
        tool_name,
        summary,
        raw_input,
    })
}

/// Build normalized lifecycle transitions for a completed turn.
pub fn completed_transitions(output: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Responding);
    if !output.is_empty() {
        transitions.push(WireStep::Text {
            unit_id: "claude:reply".to_owned(),
            text: output.to_owned(),
        });
    }
    transitions.extend(reducer.advance(WireStage::Completed));
    transitions
}

/// Build normalized lifecycle transitions for a failed turn.
pub fn failure_transitions(code: &str, stage: &str, message: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Submitted);
    if let Some(failure) = reducer.fail(code, stage, message) {
        transitions.push(failure);
    }
    transitions
}

/// Effect emitted by [`ClaudeCodeParser::parse_line`].
#[derive(Clone, Debug, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum ClaudeEffect {
    /// The CLI is waiting on a user permission decision (`can_use_tool` / `permission_request`).
    Permission(PermissionRequestDetails),
    /// The CLI sent a control request this parser declines in-band.
    Control { response: Value },
    /// Non-terminal progress frame.
    Progress { session_id: String },
    /// Terminal `result` report.
    ProtocolFinished(ProtocolFinishReport),
}

/// Pure stateful line parser for Claude Code `stream-json` stdout frames.
pub struct ClaudeCodeParser {
    state: ClaudeCodeStateMachine,
}

impl ClaudeCodeParser {
    /// Construct a parser for one turn bound to `config`, `identity`, and an
    /// optional expected `known_session`.
    pub fn new(
        config: impl Into<DriverConfig>,
        identity: &LaunchIdentity,
        known_session: Option<String>,
    ) -> Self {
        Self {
            state: ClaudeCodeStateMachine::new(config, identity, known_session),
        }
    }

    /// Borrow the underlying protocol state machine.
    pub fn state(&self) -> &ClaudeCodeStateMachine {
        &self.state
    }

    /// Mutably borrow the underlying protocol state machine.
    pub fn state_mut(&mut self) -> &mut ClaudeCodeStateMachine {
        &mut self.state
    }

    /// Drain progressive stream events accumulated during parsing.
    pub fn drain_stream_events(&mut self) -> Vec<ClaudeStreamEvent> {
        self.state.drain_stream_events()
    }

    /// Wire lifecycle and text transitions observed so far.
    pub fn transitions(&self) -> &[WireStep] {
        self.state.transitions()
    }

    /// Consume one already-decoded JSON frame.
    pub fn handle(
        &mut self,
        message: Value,
    ) -> Result<Option<ProtocolFinishReport>, ProtocolFailure> {
        self.state.handle(message)
    }

    /// Build a failure carrying any bound session and turn identities.
    pub fn failure(
        &self,
        code: &'static str,
        message: &'static str,
        stage: &'static str,
    ) -> ProtocolFailure {
        self.state.failure(code, message, stage)
    }

    /// Mark that the client sent a user-initiated interrupt for this turn.
    pub fn mark_cancel_requested(&mut self) {
        self.state.mark_cancel_requested();
    }

    /// Whether a user-initiated interrupt was sent for this turn.
    pub fn cancel_was_requested(&self) -> bool {
        self.state.cancel_was_requested()
    }

    /// Observed native session ID, once reported by an inbound frame.
    pub fn observed_session_id(&self) -> Option<&str> {
        self.state.observed_session_id.as_deref()
    }

    /// Parse one NDJSON stdout line from `claude --print --output-format stream-json`.
    pub fn parse_line(&mut self, line: &[u8]) -> Result<Option<ClaudeEffect>, ProtocolFailure> {
        let trimmed = line
            .iter()
            .copied()
            .skip_while(|byte| byte.is_ascii_whitespace())
            .collect::<Vec<_>>();
        if trimmed.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(None);
        }
        let message: Value = serde_json::from_slice(&trimmed).map_err(|_| {
            let failure = self.state.failure(
                "claude_code_invalid_json",
                "Claude Code returned an invalid stream event.",
                "protocol/read",
            );
            self.state.record_failure_transition(&failure);
            failure
        })?;
        if message.get("type").and_then(Value::as_str) == Some("control_request") {
            if let Some(session_id) = message
                .get("session_id")
                .or_else(|| message.get("sessionId"))
                .and_then(Value::as_str)
                .filter(|value| !value.is_empty())
            {
                self.state.record_session(session_id)?;
            }
            if let Some(permission) = permission_request_details(&message) {
                return Ok(Some(ClaudeEffect::Permission(permission)));
            }
            let request_method = message
                .pointer("/request/subtype")
                .or_else(|| message.pointer("/request/type"))
                .and_then(Value::as_str)
                .unwrap_or("control_request")
                .chars()
                .take(64)
                .collect::<String>();
            self.state.push_unsupported_control(request_method);
            let response = message
                .get("request_id")
                .and_then(Value::as_str)
                .map(denied_control_response)
                .unwrap_or(Value::Null);
            return Ok(Some(ClaudeEffect::Control { response }));
        }
        Ok(Some(match self.state.handle(message)? {
            Some(report) => ClaudeEffect::ProtocolFinished(report),
            None => ClaudeEffect::Progress {
                session_id: self.state.observed_session_id.clone().unwrap_or_default(),
            },
        }))
    }
}
