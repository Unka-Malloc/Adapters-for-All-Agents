//! Core data types, effects, stream notifications, and failure shapes for the
//! Codex App Server protocol reducer.

use a4aa::proto::wire_step::WireStep;
use a4aa::FailureClass;
use serde_json::Value;
use std::fmt;
use std::ops::{Deref, DerefMut};

/// Effective runtime settings reported by the server when opening or resuming
/// a thread and starting a turn.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EffectiveSettings {
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub sandbox: Option<Value>,
    pub approval_policy: Option<Value>,
}

/// A structured, redacted protocol failure from the Codex App Server reducer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailure(Box<ProtocolFailurePayload>);

/// Fields carried by a [`ProtocolFailure`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailurePayload {
    pub code: &'static str,
    pub message: &'static str,
    pub stage: &'static str,
    pub component: Option<&'static str>,
    pub retryable: Option<bool>,
    pub recovery: Option<&'static str>,
    pub failure_class: Option<FailureClass>,
    pub user_interaction_required: bool,
    pub request_method: Option<String>,
    pub session_id: Option<String>,
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    pub turn_status: Option<String>,
}

impl ProtocolFailure {
    /// Construct a failure with no resolution hint or bound conversation ids.
    pub fn new(code: &'static str, message: &'static str, stage: &'static str) -> Self {
        Self::from_payload(ProtocolFailurePayload {
            code,
            message,
            stage,
            component: None,
            retryable: None,
            recovery: None,
            failure_class: None,
            user_interaction_required: false,
            request_method: None,
            session_id: None,
            thread_id: None,
            turn_id: None,
            turn_status: None,
        })
    }

    /// Attach recovery guidance for hosts handling this failure.
    pub fn with_resolution(
        mut self,
        component: &'static str,
        retryable: bool,
        recovery: &'static str,
    ) -> Self {
        self.component = Some(component);
        self.retryable = Some(retryable);
        self.recovery = Some(recovery);
        self
    }

    /// Attach a cross-vendor refusal classification.
    pub fn with_failure_class(mut self, failure_class: FailureClass) -> Self {
        self.failure_class = Some(failure_class);
        self
    }

    /// Unwrap the boxed payload by value.
    pub fn into_payload(self) -> ProtocolFailurePayload {
        *self.0
    }

    pub(crate) fn from_payload(payload: ProtocolFailurePayload) -> Self {
        Self(Box::new(payload))
    }
}

impl Deref for ProtocolFailure {
    type Target = ProtocolFailurePayload;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl DerefMut for ProtocolFailure {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl fmt::Display for ProtocolFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.code, self.stage, self.message)
    }
}

impl std::error::Error for ProtocolFailure {}

/// Terminal outcome of a completed Codex App Server turn or thread open/resume.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolOutcome {
    pub output: String,
    pub session_id: String,
    pub thread_id: String,
    pub turn_id: String,
    pub turn_status: String,
    pub effective: EffectiveSettings,
    pub transitions: Vec<WireStep>,
}

/// Action requested or reported by the Codex App Server state machine.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProtocolEffect {
    Send(Value),
    Complete(Box<ProtocolOutcome>),
    Fail(ProtocolFailure),
}

/// Top-level effect returned by [`crate::app_server::CodexParser::parse_line`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodexEffect {
    Protocol(ProtocolEffect),
    SteerResponse { request_id: String, accepted: bool },
}

/// Progressive stream notifications buffered during parsing and drained by
/// host drivers via [`crate::app_server::CodexParser::drain_stream_events`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum CodexStreamEvent {
    TurnBound {
        thread_id: String,
        turn_id: String,
    },
    MessageChunk {
        thread_id: String,
        turn_id: String,
        text: String,
    },
    MessageCompleted {
        thread_id: String,
        turn_id: String,
        text: String,
    },
    Processing {
        thread_id: String,
        turn_id: String,
        evidence_kind: &'static str,
        tool_name: Option<String>,
    },
    ToolError {
        thread_id: String,
        turn_id: String,
        tool_name: String,
        error_code: &'static str,
    },
    TurnFailed {
        thread_id: String,
        turn_id: String,
        turn_status: String,
        code: &'static str,
    },
    TurnCompleted {
        thread_id: String,
        turn_id: String,
        turn_status: String,
    },
}

/// Protocol state-machine phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolPhase {
    AwaitInitialize,
    AwaitRateLimits,
    AwaitThread,
    AwaitThreadUnarchive,
    AwaitTurnStart,
    AwaitTurnCompleted,
    Finished,
}
