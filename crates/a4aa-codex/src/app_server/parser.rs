//! Stateful Codex App Server JSON-RPC line reducer and outbound control
//! request builders.

use super::config::ProtocolConfig;
use super::helpers::request_id_matches;
use super::limits::{
    ACCOUNT_RATE_LIMITS_REQUEST_ID, INITIALIZE_REQUEST_ID, METHOD_INITIALIZE,
    METHOD_TURN_INTERRUPT, METHOD_TURN_STEER, THREAD_REQUEST_ID, THREAD_UNARCHIVE_REQUEST_ID,
    TURN_REQUEST_ID,
};
use super::model::{
    CodexEffect, CodexStreamEvent, EffectiveSettings, ProtocolEffect, ProtocolFailure,
    ProtocolPhase,
};
use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_CONTROL_SEQ: AtomicU64 = AtomicU64::new(1);

const STEER_ID_PREFIX: &str = "a4aa-steer-";
const INTERRUPT_ID_PREFIX: &str = "a4aa-interrupt-";

/// Build normalized lifecycle transitions for a completed turn outside a live
/// parser instance.
pub fn completed_transitions(output: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Responding);
    if !output.is_empty() {
        transitions.push(WireStep::Text {
            unit_id: "codex:reply".to_owned(),
            text: output.to_owned(),
        });
    }
    transitions.extend(reducer.advance(WireStage::Completed));
    transitions
}

/// Build normalized lifecycle transitions for a failed turn outside a live
/// parser instance.
pub fn failure_transitions(code: &str, stage: &str, message: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Submitted);
    if let Some(failure) = reducer.fail(code, stage, message) {
        transitions.push(failure);
    }
    transitions
}

/// Decode a single JSON-RPC response line matching `expected_id`.
#[allow(clippy::result_unit_err)]
pub fn parse_response_line(line: &[u8], expected_id: i64) -> Result<Option<Value>, ()> {
    let message: Value = serde_json::from_slice(line).map_err(|_| ())?;
    if message.get("id").and_then(Value::as_i64) != Some(expected_id) {
        return Ok(None);
    }
    message.get("result").cloned().map(Some).ok_or(())
}

/// Serialize one JSON-RPC frame terminated with a single newline.
pub fn encode_message(message: &Value) -> io::Result<Vec<u8>> {
    let mut bytes = serde_json::to_vec(message).map_err(io::Error::other)?;
    bytes.push(b'\n');
    Ok(bytes)
}

/// Build an outbound `turn/steer` JSON-RPC request and return `(request_id, frame)`.
pub fn steer_request(thread_id: &str, turn_id: &str, text: &str) -> (String, Value) {
    let seq = NEXT_CONTROL_SEQ.fetch_add(1, Ordering::Relaxed);
    let request_id = format!("{STEER_ID_PREFIX}{seq}");
    let message = json!({
        "id": request_id,
        "method": METHOD_TURN_STEER,
        "params": {
            "threadId": thread_id,
            "expectedTurnId": turn_id,
            "input": [{"type": "text", "text": text}]
        }
    });
    (request_id, message)
}

/// Build an outbound `turn/interrupt` JSON-RPC request and return `(request_id, frame)`.
pub fn interrupt_request(thread_id: &str, turn_id: &str) -> (String, Value) {
    let seq = NEXT_CONTROL_SEQ.fetch_add(1, Ordering::Relaxed);
    let request_id = format!("{INTERRUPT_ID_PREFIX}{seq}");
    let message = json!({
        "id": request_id,
        "method": METHOD_TURN_INTERRUPT,
        "params": {
            "threadId": thread_id,
            "turnId": turn_id
        }
    });
    (request_id, message)
}

/// Pure stateful reducer for one `codex app-server --stdio` JSON-RPC session
/// turn.
#[derive(Debug)]
pub struct CodexParser {
    pub(super) config: ProtocolConfig,
    pub(super) phase: ProtocolPhase,
    pub(super) session_id: Option<String>,
    pub(super) thread_id: Option<String>,
    pub(super) turn_id: Option<String>,
    pub(super) effective: EffectiveSettings,
    pub(super) completed_items: Vec<Value>,
    pub(super) observed_processing_items: HashSet<String>,
    pub(super) unidentified_processing_items: usize,
    pub(super) unarchive_attempted: bool,
    pub(super) rate_limits_fallback_attempted: bool,
    pub(super) turn_model_override: Option<String>,
    pub(super) reducer: WireStepReducer,
    pub(super) transitions: Vec<WireStep>,
    pub(super) stream_events: Vec<CodexStreamEvent>,
    pub(super) saw_text_delta: bool,
}

impl CodexParser {
    /// Construct a new parser starting at [`ProtocolPhase::AwaitInitialize`].
    pub fn new(config: ProtocolConfig) -> Self {
        Self {
            config,
            phase: ProtocolPhase::AwaitInitialize,
            session_id: None,
            thread_id: None,
            turn_id: None,
            effective: EffectiveSettings::default(),
            completed_items: Vec::new(),
            observed_processing_items: HashSet::new(),
            unidentified_processing_items: 0,
            unarchive_attempted: false,
            rate_limits_fallback_attempted: false,
            turn_model_override: None,
            reducer: WireStepReducer::default(),
            transitions: Vec::new(),
            stream_events: Vec::new(),
            saw_text_delta: false,
        }
    }

    /// Build the outbound `initialize` JSON-RPC request for this session.
    pub fn initial_request(&self) -> Value {
        let (client_name, client_version) = self.config.resolved_client_info();
        json!({
            "id": INITIALIZE_REQUEST_ID,
            "method": METHOD_INITIALIZE,
            "params": {
                "clientInfo": {
                    "name": client_name,
                    "version": client_version
                },
                "capabilities": {"experimentalApi": self.config.session_path.is_some()}
            }
        })
    }

    /// Drain progressive stream events accumulated during `parse_line` /
    /// `handle_message` calls without global callbacks.
    pub fn drain_stream_events(&mut self) -> Vec<CodexStreamEvent> {
        std::mem::take(&mut self.stream_events)
    }

    /// Wire lifecycle and text transitions observed so far.
    pub fn transitions(&self) -> &[WireStep] {
        &self.transitions
    }

    /// Current protocol phase.
    pub fn phase(&self) -> ProtocolPhase {
        self.phase
    }

    /// Reduce one already-parsed JSON-RPC message into protocol effects.
    pub fn handle_message(&mut self, message: Value) -> Vec<ProtocolEffect> {
        if let Some(effects) = self.reject_server_request(&message) {
            return effects;
        }
        if message.get("method").is_some() {
            return self.handle_notification(&message);
        }
        match self.phase {
            ProtocolPhase::AwaitInitialize
                if request_id_matches(&message, INITIALIZE_REQUEST_ID) =>
            {
                self.handle_initialize_response(&message)
            }
            ProtocolPhase::AwaitRateLimits
                if request_id_matches(&message, ACCOUNT_RATE_LIMITS_REQUEST_ID) =>
            {
                self.handle_rate_limits_response(&message)
            }
            ProtocolPhase::AwaitThread if request_id_matches(&message, THREAD_REQUEST_ID) => {
                self.handle_thread_response(&message)
            }
            ProtocolPhase::AwaitThreadUnarchive
                if request_id_matches(&message, THREAD_UNARCHIVE_REQUEST_ID) =>
            {
                self.handle_thread_unarchive_response(&message)
            }
            ProtocolPhase::AwaitTurnStart if request_id_matches(&message, TURN_REQUEST_ID) => {
                self.handle_turn_start_response(&message)
            }
            _ => Vec::new(),
        }
    }

    /// Attach known session/thread/turn identifiers to a failure.
    pub fn contextualize(&self, mut failure: ProtocolFailure) -> ProtocolFailure {
        if failure.session_id.is_none() {
            failure.session_id = self.session_id.clone();
        }
        if failure.thread_id.is_none() {
            failure.thread_id = self.thread_id.clone();
        }
        if failure.turn_id.is_none() {
            failure.turn_id = self.turn_id.clone();
        }
        failure
    }

    /// Active `(thread_id, turn_id)` pair while a turn is executing.
    pub fn active_turn_binding(&self) -> Option<(&str, &str)> {
        (self.phase == ProtocolPhase::AwaitTurnCompleted)
            .then_some((self.thread_id.as_deref()?, self.turn_id.as_deref()?))
    }

    /// Parse one NDJSON wire line from `codex app-server --stdio`.
    pub fn parse_line(&mut self, line: &[u8]) -> Result<Vec<CodexEffect>, ProtocolFailure> {
        if line.iter().all(|byte| byte.is_ascii_whitespace()) {
            return Ok(Vec::new());
        }
        let message: Value = serde_json::from_slice(line).map_err(|_| {
            let failure = self.contextualize(ProtocolFailure::new(
                "codex_app_server_invalid_json",
                "Codex app-server returned an invalid protocol message.",
                "protocol/read",
            ));
            self.record_failure_transition(&failure);
            failure
        })?;
        if let Some(request_id) = message
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| id.starts_with(STEER_ID_PREFIX) || id.starts_with(INTERRUPT_ID_PREFIX))
        {
            return Ok(vec![CodexEffect::SteerResponse {
                request_id: request_id.to_owned(),
                accepted: message.get("error").is_none() && message.get("result").is_some(),
            }]);
        }
        Ok(self
            .handle_message(message)
            .into_iter()
            .map(CodexEffect::Protocol)
            .collect())
    }

    pub(super) fn advance_stage(&mut self, stage: WireStage) {
        self.transitions.extend(self.reducer.advance(stage));
    }

    pub(super) fn record_failure_transition(&mut self, failure: &ProtocolFailure) {
        self.advance_stage(WireStage::Submitted);
        if let Some(step) = self
            .reducer
            .fail(failure.code, failure.stage, failure.message)
        {
            self.transitions.push(step);
        }
    }
}
