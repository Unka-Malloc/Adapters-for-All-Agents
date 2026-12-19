//! OpenClaw Gateway-attached ACP state machine and pure step outputs.

use super::acp_wire::{
    self, AcpClientCapabilities, AcpError, AcpImplementation, AcpSessionUpdate,
    AcpSessionUpdateKind,
};
use super::completed_transitions;
use super::continuity::{session_method, session_request, SessionBinding};
use super::errors::ProtocolFailure;
use super::params::{EffectiveSettings, ProtocolConfig};
use a4aa::proto::wire_step::WireStep;
use serde_json::{json, Value};

pub const INITIALIZE_REQUEST_ID: i64 = 1;
pub const SESSION_REQUEST_ID: i64 = 2;
pub const MODE_REQUEST_ID: i64 = 3;
pub const PROMPT_REQUEST_ID: i64 = 4;

/// Completed turn outcome produced when `session/prompt` finishes normally.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolOutcome {
    pub output: String,
    pub session_id: String,
    pub turn_id: String,
    pub turn_status: String,
    pub effective: EffectiveSettings,
    pub transitions: Vec<WireStep>,
}

/// Action emitted by [`OpenClawProtocol`] in response to an inbound frame.
#[derive(Clone, Debug, PartialEq)]
pub enum ProtocolEffect {
    Send(Value),
    Complete(Box<ProtocolOutcome>),
    Fail(ProtocolFailure),
}

/// Progressive stream updates extracted from inbound `session/update` notifications
/// so host drivers do not need process-global callbacks.
#[derive(Clone, Debug, PartialEq)]
pub enum StreamUpdate {
    TextChunk {
        session_id: String,
        text: String,
    },
    Processing {
        session_id: String,
        evidence_kind: &'static str,
    },
    ProjectedEvent(Value),
}

/// Combined effects and progressive stream updates produced by handling one wire frame.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StepResult {
    pub effects: Vec<ProtocolEffect>,
    pub updates: Vec<StreamUpdate>,
    pub text_chunks: Vec<String>,
    pub projected_events: Vec<Value>,
}

impl StepResult {
    fn from_effects(effects: Vec<ProtocolEffect>) -> Self {
        Self {
            effects,
            ..Self::default()
        }
    }
}

/// Lifecycle phase of the OpenClaw Gateway ACP handshake and turn loop.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolPhase {
    AwaitInitialize,
    AwaitSession,
    AwaitMode,
    AwaitPrompt,
    Finished,
}

/// Pure, sans-I/O OpenClaw Gateway ACP protocol state machine.
#[derive(Debug)]
pub struct OpenClawProtocol {
    pub config: ProtocolConfig,
    pub phase: ProtocolPhase,
    pub binding: SessionBinding,
    pub output: String,
    pub events: Vec<Value>,
    pub effective: EffectiveSettings,
}

impl OpenClawProtocol {
    /// Construct a new protocol state machine in [`ProtocolPhase::AwaitInitialize`].
    pub fn new(config: ProtocolConfig) -> Self {
        let effective = EffectiveSettings {
            cwd: Some(config.cwd.clone()),
            reasoning_effort: config.reasoning_effort.clone(),
            ..EffectiveSettings::default()
        };
        let binding = SessionBinding::new(&config);
        Self {
            config,
            phase: ProtocolPhase::AwaitInitialize,
            binding,
            output: String::new(),
            events: Vec::new(),
            effective,
        }
    }

    /// Build the initial JSON-RPC `initialize` request for this turn's client identity.
    pub fn initial_request(&self) -> Result<Value, ProtocolFailure> {
        let mut client =
            AcpImplementation::new(&self.config.client_name, &self.config.client_version);
        if let Some(title) = self.config.client_title.as_deref() {
            client = client.title(title);
        }
        acp_wire::initialize_request(
            INITIALIZE_REQUEST_ID,
            &client,
            AcpClientCapabilities::default(),
        )
        .map_err(|error| ProtocolFailure::from_acp(error, acp_wire::INITIALIZE_METHOD))
    }

    /// Decode one raw NDJSON frame line and advance the state machine.
    pub fn handle_frame(&mut self, line: &[u8]) -> StepResult {
        let message = match acp_wire::decode_json_line(line) {
            Ok(message) => message,
            Err(AcpError::MessageTooLarge) => {
                self.phase = ProtocolPhase::Finished;
                return StepResult::from_effects(vec![ProtocolEffect::Fail(
                    self.failure_with_ids(
                        "openclaw_acp_output_limit",
                        "OpenClaw ACP exceeded the configured protocol output limit.",
                        "protocol/read",
                    ),
                )]);
            }
            Err(_) => {
                self.phase = ProtocolPhase::Finished;
                return StepResult::from_effects(vec![ProtocolEffect::Fail(
                    self.failure_with_ids(
                        "openclaw_acp_invalid_json",
                        "OpenClaw ACP returned an invalid protocol message.",
                        "protocol/read",
                    ),
                )]);
            }
        };
        self.handle_message(message)
    }

    /// Advance the state machine with one already-decoded JSON-RPC frame.
    pub fn handle_message(&mut self, message: Value) -> StepResult {
        if let Some(effects) = self.handle_server_request(&message) {
            self.phase = ProtocolPhase::Finished;
            return StepResult::from_effects(effects);
        }
        if message.get("method").is_some() {
            return self.handle_notification(message);
        }
        let effects = match self.phase {
            ProtocolPhase::AwaitInitialize
                if request_id_matches(&message, INITIALIZE_REQUEST_ID) =>
            {
                self.handle_initialize_response(&message)
            }
            ProtocolPhase::AwaitSession if request_id_matches(&message, SESSION_REQUEST_ID) => {
                self.handle_session_response(&message)
            }
            ProtocolPhase::AwaitMode if request_id_matches(&message, MODE_REQUEST_ID) => {
                self.handle_mode_response(&message)
            }
            ProtocolPhase::AwaitPrompt if request_id_matches(&message, PROMPT_REQUEST_ID) => {
                self.handle_prompt_response(&message)
            }
            _ => Vec::new(),
        };
        StepResult::from_effects(effects)
    }

    fn handle_server_request(&self, message: &Value) -> Option<Vec<ProtocolEffect>> {
        let request_id = message.get("id")?;
        let method = message.get("method")?.as_str()?;
        if message.get("result").is_some() || message.get("error").is_some() {
            return None;
        }
        let response = if method == "session/request_permission" {
            json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "result": {"outcome": {"outcome": "cancelled"}}
            })
        } else {
            json!({
                "jsonrpc": "2.0",
                "id": request_id,
                "error": {"code": -32601, "message": "Client method is not available."}
            })
        };
        Some(vec![
            ProtocolEffect::Send(response),
            ProtocolEffect::Fail(ProtocolFailure::user_interaction(
                method,
                self.binding.native_id(),
                Some(&self.config.turn_id),
            )),
        ])
    }

    fn handle_initialize_response(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        let response = match acp_wire::validate_initialize_response(message, INITIALIZE_REQUEST_ID)
        {
            Ok(response) => response,
            Err(error) if error.is_remote_error() => {
                self.phase = ProtocolPhase::Finished;
                return vec![ProtocolEffect::Fail(ProtocolFailure::new(
                    "openclaw_acp_initialize_failed",
                    "OpenClaw ACP initialization failed.",
                    acp_wire::INITIALIZE_METHOD,
                ))];
            }
            Err(error) => {
                self.phase = ProtocolPhase::Finished;
                return vec![ProtocolEffect::Fail(ProtocolFailure::from_acp(
                    error,
                    acp_wire::INITIALIZE_METHOD,
                ))];
            }
        };
        if !response.capabilities.load_session {
            self.phase = ProtocolPhase::Finished;
            return vec![ProtocolEffect::Fail(ProtocolFailure::new(
                "openclaw_acp_capability_mismatch",
                "OpenClaw ACP does not expose the required conversation lifecycle.",
                "initialize/capabilities",
            ))];
        }
        self.phase = ProtocolPhase::AwaitSession;
        let request = session_request(&self.config);
        self.request_effect(request)
    }

    fn request_effect(&mut self, request: Result<Value, ProtocolFailure>) -> Vec<ProtocolEffect> {
        match request {
            Ok(request) => vec![ProtocolEffect::Send(request)],
            Err(mut failure) => {
                self.phase = ProtocolPhase::Finished;
                failure.session_id = self.binding.failure_session_id(&self.config);
                vec![ProtocolEffect::Fail(failure)]
            }
        }
    }

    fn handle_session_response(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        let method = session_method(&self.config);
        let response =
            match acp_wire::validate_session_response(message, SESSION_REQUEST_ID, method) {
                Ok(response) => response,
                Err(error) if error.is_remote_error() => {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "openclaw_acp_session_open_failed",
                        "OpenClaw ACP could not open the requested conversation.",
                        method.method_name(),
                    ))];
                }
                Err(error) => {
                    self.phase = ProtocolPhase::Finished;
                    let mut failure = ProtocolFailure::from_acp(error, method.method_name());
                    failure.session_id = self.binding.failure_session_id(&self.config);
                    return vec![ProtocolEffect::Fail(failure)];
                }
            };
        if let Err(mut failure) = self.binding.reconcile_open_response(
            &self.config,
            response.session_id,
            method.method_name(),
        ) {
            self.phase = ProtocolPhase::Finished;
            failure.session_id = self.binding.failure_session_id(&self.config);
            failure.turn_id = Some(self.config.turn_id.clone());
            return vec![ProtocolEffect::Fail(failure)];
        }
        self.capture_effective_controls(message.get("result"));
        if self.config.reasoning_effort.is_some() {
            self.phase = ProtocolPhase::AwaitMode;
            vec![ProtocolEffect::Send(self.mode_request())]
        } else {
            self.phase = ProtocolPhase::AwaitPrompt;
            let request = self.prompt_request();
            self.request_effect(request)
        }
    }

    fn mode_request(&self) -> Value {
        json!({
            "jsonrpc": "2.0",
            "id": MODE_REQUEST_ID,
            "method": acp_wire::SESSION_SET_MODE_METHOD,
            "params": {
                "sessionId": self.binding.protocol_id(),
                "modeId": self.config.reasoning_effort
            }
        })
    }

    fn handle_mode_response(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        if response_is_error(message) {
            self.phase = ProtocolPhase::Finished;
            return vec![ProtocolEffect::Fail(self.failure_with_ids(
                "openclaw_acp_thought_level_failed",
                "OpenClaw ACP could not apply the requested thought level.",
                acp_wire::SESSION_SET_MODE_METHOD,
            ))];
        }
        self.phase = ProtocolPhase::AwaitPrompt;
        let request = self.prompt_request();
        self.request_effect(request)
    }

    fn prompt_request(&self) -> Result<Value, ProtocolFailure> {
        let session_id = self.binding.protocol_id().ok_or_else(|| {
            ProtocolFailure::new(
                "openclaw_acp_session_id_missing",
                "OpenClaw ACP did not return a native conversation identifier.",
                acp_wire::SESSION_PROMPT_METHOD,
            )
        })?;
        acp_wire::text_prompt_request(PROMPT_REQUEST_ID, session_id, &self.config.prompt)
            .map_err(|error| ProtocolFailure::from_acp(error, acp_wire::SESSION_PROMPT_METHOD))
    }

    fn handle_prompt_response(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        let response = match acp_wire::validate_prompt_response(message, PROMPT_REQUEST_ID) {
            Ok(response) => response,
            Err(error) if error.is_remote_error() => {
                self.phase = ProtocolPhase::Finished;
                return vec![ProtocolEffect::Fail(self.failure_with_ids(
                    "openclaw_acp_prompt_failed",
                    "OpenClaw ACP could not complete the requested turn.",
                    acp_wire::SESSION_PROMPT_METHOD,
                ))];
            }
            Err(error) => {
                self.phase = ProtocolPhase::Finished;
                let mut failure = ProtocolFailure::from_acp(error, acp_wire::SESSION_PROMPT_METHOD);
                failure.session_id = self.binding.failure_session_id(&self.config);
                return vec![ProtocolEffect::Fail(failure)];
            }
        };
        let stop_reason = response.stop_reason.as_str().to_owned();
        self.phase = ProtocolPhase::Finished;
        if !matches!(
            stop_reason.as_str(),
            "end_turn" | "max_tokens" | "max_turn_requests"
        ) {
            let mut failure = self.failure_with_ids(
                "openclaw_acp_turn_not_completed",
                "OpenClaw ACP did not complete the requested turn.",
                "session/prompt",
            );
            failure.turn_status = Some(stop_reason);
            return vec![ProtocolEffect::Fail(failure)];
        }
        if self.output.is_empty() {
            let mut failure = self.failure_with_ids(
                "openclaw_acp_final_message_missing",
                "OpenClaw ACP completed the turn without a final agent message.",
                "session/prompt",
            );
            failure.turn_status = Some(stop_reason);
            return vec![ProtocolEffect::Fail(failure)];
        }
        vec![ProtocolEffect::Complete(Box::new(ProtocolOutcome {
            output: self.output.clone(),
            session_id: self.binding.native_id().unwrap_or_default().to_owned(),
            turn_id: self.config.turn_id.clone(),
            turn_status: stop_reason,
            effective: self.effective.clone(),
            transitions: completed_transitions(&self.output),
        }))]
    }

    fn handle_notification(&mut self, message: Value) -> StepResult {
        if message.get("method").and_then(Value::as_str) != Some(acp_wire::SESSION_UPDATE_METHOD) {
            return StepResult::default();
        }
        let expected_session_id = self
            .binding
            .expected_protocol_id(&self.config)
            .map(str::to_owned);
        if expected_session_id.is_none() && self.phase != ProtocolPhase::AwaitSession {
            self.phase = ProtocolPhase::Finished;
            return StepResult::from_effects(vec![ProtocolEffect::Fail(self.failure_with_ids(
                AcpError::SessionMismatch.code(),
                "OpenClaw ACP sent an update before establishing its conversation.",
                acp_wire::SESSION_UPDATE_METHOD,
            ))]);
        }
        let update =
            match acp_wire::validate_session_update(&message, expected_session_id.as_deref()) {
                Ok(update) => update,
                Err(error) => {
                    self.phase = ProtocolPhase::Finished;
                    let mut failure =
                        ProtocolFailure::from_acp(error, acp_wire::SESSION_UPDATE_METHOD);
                    failure.session_id = self.binding.failure_session_id(&self.config);
                    failure.turn_id = Some(self.config.turn_id.clone());
                    return StepResult::from_effects(vec![ProtocolEffect::Fail(failure)]);
                }
            };
        if self.phase == ProtocolPhase::AwaitSession {
            if expected_session_id.is_none()
                && update.kind != AcpSessionUpdateKind::SessionInfoUpdate
            {
                self.phase = ProtocolPhase::Finished;
                return StepResult::from_effects(vec![ProtocolEffect::Fail(
                    self.failure_with_ids(
                        AcpError::SessionMismatch.code(),
                        "OpenClaw ACP sent output before identifying its conversation.",
                        acp_wire::SESSION_UPDATE_METHOD,
                    ),
                )]);
            }
            self.binding.capture_opening_update(&update);
            return StepResult::default();
        }

        if update.kind == AcpSessionUpdateKind::SessionInfoUpdate {
            self.binding.capture_opening_update(&update);
        }

        let mut step = StepResult::default();
        let text = update.agent_message_text().map(str::to_owned);
        let current_mode = update.current_mode_id().map(str::to_owned);
        if self.phase == ProtocolPhase::AwaitPrompt {
            let session_for_emit = self
                .binding
                .native_id()
                .or(self.binding.protocol_id())
                .unwrap_or_default()
                .to_owned();
            if let Some(evidence_kind) = update.kind().processing_evidence_kind() {
                step.updates.push(StreamUpdate::Processing {
                    session_id: session_for_emit.clone(),
                    evidence_kind,
                });
            }
            if let Some(event) = projected_event(&update) {
                self.events.push(event.clone());
                step.updates
                    .push(StreamUpdate::ProjectedEvent(event.clone()));
                step.projected_events.push(event);
            }
            if let Some(text) = text {
                self.output.push_str(&text);
                step.updates.push(StreamUpdate::TextChunk {
                    session_id: session_for_emit,
                    text: text.clone(),
                });
                step.text_chunks.push(text);
            }
        }
        if let Some(level) = current_mode {
            self.effective.reasoning_effort = Some(level);
        }
        step
    }

    fn capture_effective_controls(&mut self, result: Option<&Value>) {
        let Some(result) = result else {
            return;
        };
        if let Some(level) = result
            .pointer("/modes/currentModeId")
            .and_then(Value::as_str)
        {
            self.effective.reasoning_effort = Some(level.to_owned());
        }
    }

    /// Build a [`ProtocolFailure`] tagged with the current session and turn IDs.
    pub fn failure_with_ids(
        &self,
        code: &'static str,
        message: &'static str,
        stage: &'static str,
    ) -> ProtocolFailure {
        ProtocolFailure::new(code, message, stage).with_ids(
            self.binding.failure_session_id(&self.config),
            &self.config.turn_id,
        )
    }
}

/// Project only privacy-safe fields needed by callers. OpenClaw metadata,
/// session keys, tool arguments, paths, thoughts, and user-message echoes remain private.
pub fn projected_event(update: &AcpSessionUpdate) -> Option<Value> {
    let event = match update.kind {
        AcpSessionUpdateKind::AgentMessageChunk => json!({
            "sessionUpdate": "agent_message_chunk",
            "content": {
                "type": "text",
                "text": update.agent_message_text().unwrap_or("")
            }
        }),
        AcpSessionUpdateKind::CurrentModeUpdate => json!({
            "sessionUpdate": "current_mode_update",
            "currentModeId": update.current_mode_id().unwrap_or("")
        }),
        AcpSessionUpdateKind::UsageUpdate => json!({
            "sessionUpdate": "usage_update",
            "used": update.payload().get("used").and_then(Value::as_u64),
            "size": update.payload().get("size").and_then(Value::as_u64)
        }),
        AcpSessionUpdateKind::UserMessageChunk => {
            json!({"sessionUpdate": "user_message_chunk"})
        }
        AcpSessionUpdateKind::AgentThoughtChunk => {
            json!({"sessionUpdate": "agent_thought_chunk"})
        }
        AcpSessionUpdateKind::ToolCall => json!({"sessionUpdate": "tool_call"}),
        AcpSessionUpdateKind::ToolCallUpdate => {
            json!({"sessionUpdate": "tool_call_update"})
        }
        AcpSessionUpdateKind::Plan => json!({"sessionUpdate": "plan"}),
        AcpSessionUpdateKind::AvailableCommandsUpdate => {
            json!({"sessionUpdate": "available_commands_update"})
        }
        AcpSessionUpdateKind::ConfigOptionUpdate => {
            json!({"sessionUpdate": "config_option_update"})
        }
        AcpSessionUpdateKind::SessionInfoUpdate => return None,
    };
    Some(event)
}

pub fn response_is_error(message: &Value) -> bool {
    message.get("error").is_some()
}

pub fn request_id_matches(message: &Value, expected: i64) -> bool {
    message.get("id").is_some_and(|id| {
        id.as_i64() == Some(expected)
            || id
                .as_str()
                .is_some_and(|value| value == expected.to_string())
    })
}
