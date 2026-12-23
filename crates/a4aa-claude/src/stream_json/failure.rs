//! Structured, redacted protocol failure types for Claude Code `stream-json`.

use a4aa::FailureClass;
use std::fmt;
use std::ops::{Deref, DerefMut};

/// One reported protocol failure from the Claude Code `stream-json` reducer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailure(Box<ProtocolFailurePayload>);

/// Fields carried by a [`ProtocolFailure`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailurePayload {
    pub code: &'static str,
    pub message: &'static str,
    pub stage: &'static str,
    pub failure_class: Option<FailureClass>,
    pub user_interaction_required: bool,
    pub request_method: Option<String>,
    pub session_id: Option<String>,
    pub thread_id: Option<String>,
    pub turn_id: Option<String>,
    pub turn_status: Option<String>,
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

impl ProtocolFailure {
    /// Unwrap the boxed payload by value.
    pub fn into_payload(self) -> ProtocolFailurePayload {
        *self.0
    }

    /// Construct a failure with no bound conversation or turn identifiers.
    pub fn new(code: &'static str, message: &'static str, stage: &'static str) -> Self {
        Self(Box::new(ProtocolFailurePayload {
            code,
            message,
            stage,
            failure_class: None,
            user_interaction_required: false,
            request_method: None,
            session_id: None,
            thread_id: None,
            turn_id: None,
            turn_status: None,
        }))
    }

    /// Attach a cross-vendor refusal classification.
    pub fn with_failure_class(mut self, failure_class: FailureClass) -> Self {
        self.failure_class = Some(failure_class);
        self
    }

    /// Bind the native conversation identifier.
    pub fn with_session(mut self, session_id: Option<&str>) -> Self {
        self.session_id = session_id
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        self.thread_id = self.session_id.clone();
        self
    }

    /// Bind the turn identifier.
    pub fn with_turn(mut self, turn_id: &str) -> Self {
        self.turn_id = (!turn_id.is_empty()).then(|| turn_id.to_string());
        self
    }
}
