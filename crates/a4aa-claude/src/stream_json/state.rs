//! Stateful protocol reducer for one Claude Code `stream-json` turn.
//!
//! Binds the native `session_id`, deduplicates `stream_event` text deltas
//! against Claude 2.x whole-`assistant` snapshots, tracks redacted transcript
//! evidence and `WireStep` lifecycle transitions, buffers progressive
//! [`ClaudeStreamEvent`] notifications, and classifies terminal `result` frames.

use super::events::{
    partial_text_delta, processing_evidence_kind, processing_tool_name, transcript_event,
};
use super::failure::ProtocolFailure;
use super::launch::LaunchIdentity;
use super::params::DriverConfig;
use super::settings::EffectiveSettings;
use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use a4aa::FailureClass;
use serde_json::Value;

/// Terminal report emitted when a `result` frame completes the turn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFinishReport {
    pub output: String,
    pub session_id: String,
    pub turn_id: String,
    pub effective: EffectiveSettings,
    pub events: Vec<Value>,
    pub transitions: Vec<WireStep>,
}

/// Progressive stream notifications buffered during parsing and drained via
/// [`super::ClaudeCodeParser::drain_stream_events`] without global callbacks.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ClaudeStreamEvent {
    TurnAccepted {
        session_id: String,
        turn_id: String,
    },
    MessageChunk {
        session_id: String,
        turn_id: String,
        message_unit: String,
        text: String,
    },
    MessageCompleted {
        session_id: String,
        turn_id: String,
        message_unit: String,
        text: String,
    },
    Processing {
        session_id: String,
        turn_id: String,
        evidence_kind: &'static str,
        tool_name: Option<String>,
    },
    PermissionDenied {
        session_id: String,
        turn_id: String,
        tool_name: Option<String>,
        tool_use_id: Option<String>,
    },
    UnsupportedControl {
        session_id: String,
        turn_id: String,
        request_method: String,
    },
    TurnCompleted {
        session_id: String,
        turn_id: String,
        output: String,
    },
}

/// One Claude Code turn's protocol state machine.
pub struct ClaudeCodeStateMachine {
    pub(crate) config: DriverConfig,
    /// Native session identity expected by the launch, when resuming.
    pub expected_session_id: Option<String>,
    /// Native session identity observed from inbound frames.
    pub observed_session_id: Option<String>,
    effective: EffectiveSettings,
    started_emitted: bool,
    next_message_unit: u64,
    pending_native_message_id: String,
    active_message: Option<ClaudeMessageUnit>,
    visible_text: String,
    transcript_events: Vec<Value>,
    reducer: WireStepReducer,
    transitions: Vec<WireStep>,
    stream_events: Vec<ClaudeStreamEvent>,
    cancel_requested: bool,
}

struct ClaudeMessageUnit {
    unit: String,
    native_id: String,
    snapshot: String,
    visible: String,
    from_stream: bool,
    assistant_snapshot_seen: bool,
}

impl ClaudeCodeStateMachine {
    /// Construct a state machine for one turn.
    pub fn new(
        config: impl Into<DriverConfig>,
        identity: &LaunchIdentity,
        known_session: Option<String>,
    ) -> Self {
        let mut reducer = WireStepReducer::default();
        let transitions = reducer.advance(WireStage::Submitted);
        Self {
            config: config.into(),
            expected_session_id: known_session,
            observed_session_id: None,
            effective: identity.effective(),
            started_emitted: false,
            next_message_unit: 0,
            pending_native_message_id: String::new(),
            active_message: None,
            visible_text: String::new(),
            transcript_events: Vec::new(),
            reducer,
            transitions,
            stream_events: Vec::new(),
            cancel_requested: false,
        }
    }

    /// Drain progressive stream events accumulated since the last drain.
    pub fn drain_stream_events(&mut self) -> Vec<ClaudeStreamEvent> {
        std::mem::take(&mut self.stream_events)
    }

    /// Lifecycle and text transitions recorded so far.
    pub fn transitions(&self) -> &[WireStep] {
        &self.transitions
    }

    /// Consume one already-decoded JSON frame.
    pub fn handle(
        &mut self,
        message: Value,
    ) -> Result<Option<ProtocolFinishReport>, ProtocolFailure> {
        if let Some(session_id) = message
            .get("session_id")
            .or_else(|| message.get("sessionId"))
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
        {
            self.record_session(session_id)?;
        }
        if let Some(event) = transcript_event(&message) {
            self.transcript_events.push(event);
        }
        if message.get("type").and_then(Value::as_str) == Some("system")
            && message.get("subtype").and_then(Value::as_str) == Some("permission_denied")
        {
            self.stream_events
                .push(ClaudeStreamEvent::PermissionDenied {
                    session_id: self.active_session_id().to_owned(),
                    turn_id: self.config.turn_id.clone(),
                    tool_name: None,
                    tool_use_id: None,
                });
        }
        if message.get("type").and_then(Value::as_str) == Some("system")
            && message.get("subtype").and_then(Value::as_str) == Some("init")
        {
            self.effective.cwd = message
                .get("cwd")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(self.effective.cwd.take());
            self.effective.model = message
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(self.effective.model.take());
            self.effective.permission_mode = message
                .get("permissionMode")
                .or_else(|| message.get("permission_mode"))
                .and_then(Value::as_str)
                .map(str::to_string)
                .or(self.effective.permission_mode.take());
            self.effective.approval_policy =
                self.effective.permission_mode.clone().map(Value::String);
        }
        if message.pointer("/event/type").and_then(Value::as_str) == Some("message_start") {
            self.pending_native_message_id = message
                .pointer("/event/message/id")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
        }
        if let Some(text) = partial_text_delta(&message) {
            let (message_unit, suffix) = self.observe_text_delta(text);
            if !suffix.is_empty() {
                self.advance_stage(WireStage::Responding);
                self.transitions.push(WireStep::Text {
                    unit_id: message_unit.clone(),
                    text: suffix.clone(),
                });
                self.stream_events.push(ClaudeStreamEvent::MessageChunk {
                    session_id: self.active_session_id().to_owned(),
                    turn_id: self.config.turn_id.clone(),
                    message_unit,
                    text: suffix,
                });
            }
        }
        // Claude 2.x print streams can deliver whole `assistant` messages
        // instead of (or alongside) `content_block_delta` stream events.
        if message.get("type").and_then(Value::as_str) == Some("assistant") {
            if let Some(snapshot) = assistant_text_snapshot(&message) {
                if let Some((message_unit, suffix)) =
                    self.observe_assistant_snapshot(&message, &snapshot)
                {
                    self.advance_stage(WireStage::Responding);
                    self.transitions.push(WireStep::Text {
                        unit_id: message_unit.clone(),
                        text: suffix.clone(),
                    });
                    self.stream_events.push(ClaudeStreamEvent::MessageChunk {
                        session_id: self.active_session_id().to_owned(),
                        turn_id: self.config.turn_id.clone(),
                        message_unit,
                        text: suffix,
                    });
                }
            }
        }
        if let Some(evidence_kind) = processing_evidence_kind(&message) {
            if matches!(evidence_kind, "tool" | "reasoning") {
                self.advance_stage(WireStage::Processing);
            }
            self.stream_events.push(ClaudeStreamEvent::Processing {
                session_id: self.active_session_id().to_owned(),
                turn_id: self.config.turn_id.clone(),
                evidence_kind,
                tool_name: processing_tool_name(&message).map(str::to_owned),
            });
        }
        if message.get("type").and_then(Value::as_str) != Some("result") {
            return Ok(None);
        }
        self.finish(message).map(Some)
    }

    pub(crate) fn push_unsupported_control(&mut self, request_method: String) {
        self.stream_events
            .push(ClaudeStreamEvent::UnsupportedControl {
                session_id: self.active_session_id().to_owned(),
                turn_id: self.config.turn_id.clone(),
                request_method,
            });
    }

    /// Bind and validate the native session identity reported by a frame.
    pub(crate) fn record_session(&mut self, value: &str) -> Result<(), ProtocolFailure> {
        if value.len() > 512 || value.chars().any(char::is_control) {
            let failure = self.failure(
                "claude_code_session_id_invalid",
                "Claude Code returned an invalid native conversation identifier.",
                "session/open",
            );
            self.record_failure_transition(&failure);
            return Err(failure);
        }
        if self
            .expected_session_id
            .as_deref()
            .is_some_and(|expected| expected != value)
            || self
                .observed_session_id
                .as_deref()
                .is_some_and(|observed| observed != value)
        {
            let failure = self.failure(
                "claude_code_session_mismatch",
                "Claude Code returned a different conversation than requested.",
                "session/resume",
            );
            self.record_failure_transition(&failure);
            return Err(failure);
        }
        self.observed_session_id = Some(value.to_string());
        self.advance_stage(WireStage::Accepted);
        if !self.started_emitted {
            self.stream_events.push(ClaudeStreamEvent::TurnAccepted {
                session_id: value.to_owned(),
                turn_id: self.config.turn_id.clone(),
            });
            self.started_emitted = true;
        }
        Ok(())
    }

    fn finish(&mut self, terminal: Value) -> Result<ProtocolFinishReport, ProtocolFailure> {
        let session_id = self
            .observed_session_id
            .clone()
            .or_else(|| self.expected_session_id.clone())
            .ok_or_else(|| {
                let failure = self.failure(
                    "claude_code_session_id_missing",
                    "Claude Code did not return the native conversation identifier.",
                    "session/open",
                );
                self.record_failure_transition(&failure);
                failure
            })?;

        if let Some(denials) = terminal
            .get("permission_denials")
            .and_then(Value::as_array)
            .filter(|values| !values.is_empty())
        {
            for denial in denials {
                let tool_name = denial
                    .get("tool_name")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let tool_use_id = denial
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.stream_events
                    .push(ClaudeStreamEvent::PermissionDenied {
                        session_id: session_id.clone(),
                        turn_id: self.config.turn_id.clone(),
                        tool_name,
                        tool_use_id,
                    });
            }
        }

        let deferred = terminal.get("deferred_tool_use").is_some()
            || terminal
                .get("terminal_reason")
                .or_else(|| terminal.get("stop_reason"))
                .and_then(Value::as_str)
                == Some("tool_deferred");
        if deferred {
            let mut failure = self.failure(
                "claude_code_user_interaction_required",
                "Claude Code requires user interaction before this turn can continue.",
                "permission/request",
            );
            failure.user_interaction_required = true;
            failure.request_method = Some("can_use_tool".to_string());
            failure.turn_status = Some("userInteractionRequired".to_string());
            let failure = failure.with_session(Some(&session_id));
            self.record_failure_transition(&failure);
            return Err(failure);
        }

        let subtype = terminal
            .get("subtype")
            .and_then(Value::as_str)
            .unwrap_or("failed");
        let error_kind = terminal.get("error").and_then(Value::as_str);
        let is_error = terminal
            .get("is_error")
            .and_then(Value::as_bool)
            .unwrap_or(subtype == "failed");

        if is_error {
            let failure = self.classify_terminal_error(subtype, error_kind, &session_id);
            self.record_failure_transition(&failure);
            return Err(failure);
        }

        let output = match terminal.get("result").and_then(Value::as_str) {
            Some(text) => text,
            None => {
                let failure = match subtype {
                    "error_max_turns" => self
                        .failure(
                            "claude_code_max_turns_exceeded",
                            "Claude Code reached the maximum number of turns.",
                            "turn/completed",
                        )
                        .with_session(Some(&session_id)),
                    "error_max_budget_usd" => self
                        .failure(
                            "claude_code_max_budget_exceeded",
                            "Claude Code reached the configured budget limit.",
                            "turn/completed",
                        )
                        .with_failure_class(FailureClass::QuotaExhausted)
                        .with_session(Some(&session_id)),
                    _ => self
                        .failure(
                            "claude_code_final_message_missing",
                            "Claude Code completed without a final assistant message.",
                            "turn/completed",
                        )
                        .with_session(Some(&session_id)),
                };
                self.record_failure_transition(&failure);
                return Err(failure);
            }
        };

        let (message_unit, visible_output, trailing_suffix) = self.complete_message(output);
        self.advance_stage(WireStage::Responding);
        if !trailing_suffix.is_empty() {
            self.transitions.push(WireStep::Text {
                unit_id: message_unit.clone(),
                text: trailing_suffix,
            });
        }
        self.advance_stage(WireStage::Completed);
        self.stream_events
            .push(ClaudeStreamEvent::MessageCompleted {
                session_id: session_id.clone(),
                turn_id: self.config.turn_id.clone(),
                message_unit,
                text: visible_output,
            });
        self.stream_events.push(ClaudeStreamEvent::TurnCompleted {
            session_id: session_id.clone(),
            turn_id: self.config.turn_id.clone(),
            output: output.to_string(),
        });

        Ok(ProtocolFinishReport {
            output: output.to_string(),
            session_id,
            turn_id: self.config.turn_id.clone(),
            effective: self.effective.clone(),
            events: std::mem::take(&mut self.transcript_events),
            transitions: self.transitions.clone(),
        })
    }

    fn classify_terminal_error(
        &self,
        subtype: &str,
        error_kind: Option<&str>,
        session_id: &str,
    ) -> ProtocolFailure {
        if matches!(subtype, "authentication_required" | "authentication_failed")
            || error_kind == Some("authentication_failed")
        {
            return self
                .failure(
                    "claude_code_authentication_required",
                    "Claude Code authentication is required before this turn can continue.",
                    "authentication/runtime",
                )
                .with_failure_class(FailureClass::AuthExpired)
                .with_session(Some(session_id));
        }
        if self.cancel_requested {
            let mut failure = self.failure(
                "claude_code_turn_cancelled",
                "Claude Code turn was cancelled by the user.",
                "turn/cancelled",
            );
            failure.turn_status = Some("cancelled".to_string());
            return failure.with_session(Some(session_id));
        }
        if matches!(subtype, "rate_limit" | "rate_limited" | "error_rate_limit")
            || error_kind == Some("rate_limit")
        {
            let mut failure = self
                .failure(
                    "claude_code_rate_limited",
                    "Claude Code rate limit exceeded.",
                    "turn/completed",
                )
                .with_failure_class(FailureClass::RateLimited);
            failure.turn_status = Some(subtype.to_string());
            return failure.with_session(Some(session_id));
        }
        if matches!(
            subtype,
            "billing_error" | "quota_exceeded" | "usage_limit_exceeded" | "insufficient_credits"
        ) || error_kind == Some("billing_error")
        {
            let mut failure = self
                .failure(
                    "claude_code_billing_error",
                    "Claude Code billing or quota limit exceeded.",
                    "turn/completed",
                )
                .with_failure_class(FailureClass::QuotaExhausted);
            failure.turn_status = Some(subtype.to_string());
            return failure.with_session(Some(session_id));
        }
        if subtype == "error_max_turns" {
            let mut failure = self.failure(
                "claude_code_max_turns_exceeded",
                "Claude Code reached the maximum number of turns.",
                "turn/completed",
            );
            failure.turn_status = Some(subtype.to_string());
            return failure.with_session(Some(session_id));
        }
        if subtype == "error_max_budget_usd" {
            let mut failure = self
                .failure(
                    "claude_code_max_budget_exceeded",
                    "Claude Code reached the configured budget limit.",
                    "turn/completed",
                )
                .with_failure_class(FailureClass::QuotaExhausted);
            failure.turn_status = Some(subtype.to_string());
            return failure.with_session(Some(session_id));
        }
        let mut failure = self.failure(
            "claude_code_turn_failed",
            "Claude Code reported that the requested turn failed.",
            "turn/completed",
        );
        if error_kind == Some("server_error") {
            failure = failure.with_failure_class(FailureClass::ModelOverloaded);
        }
        failure.turn_status = Some(subtype.to_string());
        failure.with_session(Some(session_id))
    }

    fn observe_text_delta(&mut self, text: &str) -> (String, String) {
        let start_new = self.active_message.as_ref().is_none_or(|active| {
            !self.pending_native_message_id.is_empty()
                && active.native_id != self.pending_native_message_id
        });
        if start_new {
            let native_id = std::mem::take(&mut self.pending_native_message_id);
            let unit = self.allocate_message_unit();
            self.active_message = Some(ClaudeMessageUnit {
                unit,
                native_id,
                snapshot: String::new(),
                visible: String::new(),
                from_stream: true,
                assistant_snapshot_seen: false,
            });
        }
        let active = self.active_message.as_mut().expect("message unit exists");
        active.snapshot.push_str(text);
        active.visible.push_str(text);
        self.visible_text.push_str(text);
        (active.unit.clone(), text.to_owned())
    }

    fn observe_assistant_snapshot(
        &mut self,
        message: &Value,
        snapshot: &str,
    ) -> Option<(String, String)> {
        let native_id = assistant_message_identity(message);
        let continues_active = self.active_message.as_ref().is_some_and(|active| {
            (!native_id.is_empty() && active.native_id == native_id)
                || (active.from_stream && !active.assistant_snapshot_seen)
        });
        if continues_active {
            let active = self.active_message.as_mut().expect("message unit exists");
            active.assistant_snapshot_seen = true;
            if active.native_id.is_empty() {
                active.native_id = native_id;
            }
            if snapshot.starts_with(&active.snapshot) {
                let suffix = snapshot[active.snapshot.len()..].to_owned();
                active.snapshot.clear();
                active.snapshot.push_str(snapshot);
                active.visible.push_str(&suffix);
                self.visible_text.push_str(&suffix);
                return (!suffix.is_empty()).then(|| (active.unit.clone(), suffix));
            }
            if active.snapshot.starts_with(snapshot) {
                return None;
            }
            return None;
        }

        let suffix = novel_text_suffix(&self.visible_text, snapshot).to_owned();
        let unit = self.allocate_message_unit();
        self.active_message = Some(ClaudeMessageUnit {
            unit: unit.clone(),
            native_id,
            snapshot: snapshot.to_owned(),
            visible: suffix.clone(),
            from_stream: false,
            assistant_snapshot_seen: true,
        });
        self.visible_text.push_str(&suffix);
        (!suffix.is_empty()).then_some((unit, suffix))
    }

    fn complete_message(&mut self, output: &str) -> (String, String, String) {
        let mut trailing_suffix = String::new();
        if self.active_message.is_none() {
            let suffix = novel_text_suffix(&self.visible_text, output).to_owned();
            let unit = self.allocate_message_unit();
            self.visible_text.push_str(&suffix);
            trailing_suffix.push_str(&suffix);
            self.active_message = Some(ClaudeMessageUnit {
                unit,
                native_id: String::new(),
                snapshot: output.to_owned(),
                visible: suffix,
                from_stream: false,
                assistant_snapshot_seen: true,
            });
        }
        let starts_active = self
            .active_message
            .as_ref()
            .is_some_and(|active| output.starts_with(&active.snapshot));
        let stale_active = self
            .active_message
            .as_ref()
            .is_some_and(|active| active.snapshot.starts_with(output));
        if !starts_active && !stale_active {
            let suffix = novel_text_suffix(&self.visible_text, output).to_owned();
            let unit = self.allocate_message_unit();
            self.visible_text.push_str(&suffix);
            trailing_suffix.push_str(&suffix);
            self.active_message = Some(ClaudeMessageUnit {
                unit,
                native_id: String::new(),
                snapshot: output.to_owned(),
                visible: suffix,
                from_stream: false,
                assistant_snapshot_seen: true,
            });
        }
        let active = self.active_message.as_mut().expect("message unit exists");
        if output.starts_with(&active.snapshot) {
            let suffix = &output[active.snapshot.len()..];
            active.snapshot.clear();
            active.snapshot.push_str(output);
            active.visible.push_str(suffix);
            self.visible_text.push_str(suffix);
            trailing_suffix.push_str(suffix);
        }
        (active.unit.clone(), active.visible.clone(), trailing_suffix)
    }

    fn allocate_message_unit(&mut self) -> String {
        self.next_message_unit += 1;
        self.next_message_unit.to_string()
    }

    fn active_session_id(&self) -> &str {
        self.observed_session_id
            .as_deref()
            .or(self.expected_session_id.as_deref())
            .unwrap_or_default()
    }

    fn advance_stage(&mut self, stage: WireStage) {
        self.transitions.extend(self.reducer.advance(stage));
    }

    pub(crate) fn record_failure_transition(&mut self, failure: &ProtocolFailure) {
        if let Some(step) = self
            .reducer
            .fail(failure.code, failure.stage, failure.message)
        {
            self.transitions.push(step);
        }
    }

    /// Record that the client wrote a user-initiated interrupt for this turn.
    pub fn mark_cancel_requested(&mut self) {
        self.cancel_requested = true;
    }

    /// Whether the client wrote a user-initiated interrupt for this turn.
    pub fn cancel_was_requested(&self) -> bool {
        self.cancel_requested
    }

    /// Build a failure carrying any bound session and turn identities.
    pub fn failure(
        &self,
        code: &'static str,
        message: &'static str,
        stage: &'static str,
    ) -> ProtocolFailure {
        ProtocolFailure::new(code, message, stage)
            .with_session(
                self.observed_session_id
                    .as_deref()
                    .or(self.expected_session_id.as_deref()),
            )
            .with_turn(&self.config.turn_id)
    }
}

fn assistant_text_snapshot(message: &Value) -> Option<String> {
    let text = message
        .pointer("/message/content")
        .and_then(Value::as_array)?
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect::<String>();
    (!text.trim().is_empty()).then_some(text)
}

fn assistant_message_identity(message: &Value) -> String {
    message
        .pointer("/message/id")
        .or_else(|| message.get("uuid"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn novel_text_suffix<'a>(observed: &str, incoming: &'a str) -> &'a str {
    if let Some(rest) = incoming.strip_prefix(observed) {
        return rest;
    }
    let max_overlap = observed.len().min(incoming.len());
    for overlap in (0..=max_overlap).rev() {
        if observed.is_char_boundary(observed.len() - overlap)
            && incoming.is_char_boundary(overlap)
            && incoming.starts_with(&observed[observed.len() - overlap..])
        {
            return &incoming[overlap..];
        }
    }
    incoming
}
