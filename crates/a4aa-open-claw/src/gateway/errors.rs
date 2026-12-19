//! Wire failure vocabulary for OpenClaw Gateway ACP turns.

use super::acp_wire::AcpError;
use std::ops::{Deref, DerefMut};

/// Boxed OpenClaw ACP protocol failure carrying exact wire codes and turn correlation IDs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailure(Box<ProtocolFailurePayload>);

/// Structured payload inside [`ProtocolFailure`].
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailurePayload {
    pub code: &'static str,
    pub message: &'static str,
    pub stage: &'static str,
    pub user_interaction_required: bool,
    pub request_method: Option<String>,
    pub session_id: Option<String>,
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

impl ProtocolFailure {
    /// Unbox the underlying failure payload.
    pub fn into_payload(self) -> ProtocolFailurePayload {
        *self.0
    }

    /// Construct a new protocol failure with canonical code, message, and stage.
    pub fn new(code: &'static str, message: &'static str, stage: &'static str) -> Self {
        Self(Box::new(ProtocolFailurePayload {
            code,
            message,
            stage,
            user_interaction_required: false,
            request_method: None,
            session_id: None,
            turn_id: None,
            turn_status: None,
        }))
    }

    /// Construct a failure requiring explicit user interaction for a server-initiated request.
    pub fn user_interaction(method: &str, session_id: Option<&str>, turn_id: Option<&str>) -> Self {
        Self(Box::new(ProtocolFailurePayload {
            code: "openclaw_user_interaction_required",
            message: "OpenClaw requires explicit user interaction before this turn can continue.",
            stage: "server/request",
            user_interaction_required: true,
            request_method: Some(method.to_owned()),
            session_id: session_id.map(str::to_owned),
            turn_id: turn_id.map(str::to_owned),
            turn_status: None,
        }))
    }

    /// Map an underlying [`AcpError`] into an OpenClaw [`ProtocolFailure`] preserving its exact code.
    pub fn from_acp(error: AcpError, stage: &'static str) -> Self {
        Self::new(
            error.code(),
            "The OpenClaw ACP protocol message could not be processed safely.",
            stage,
        )
    }

    /// Attach non-empty session and turn correlation IDs to this failure.
    pub fn with_ids(mut self, session_id: Option<String>, turn_id: &str) -> Self {
        self.session_id = session_id.filter(|value| !value.is_empty());
        self.turn_id = (!turn_id.is_empty()).then(|| turn_id.to_owned());
        self
    }
}
