//! Dual-ID session continuity tracking (`protocol_session_id` vs `_meta.sessionKey`).

use super::acp_wire::{self, AcpSessionMethod, AcpSessionOptions, AcpSessionUpdate};
use super::errors::ProtocolFailure;
use super::params::ProtocolConfig;
use super::protocol::SESSION_REQUEST_ID;
use serde_json::Value;
use std::path::Path;

/// Tracks both the process-local ACP `sessionId` and the resumable Gateway `sessionKey`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionBinding {
    protocol_session_id: Option<String>,
    native_session_id: Option<String>,
}

impl SessionBinding {
    /// Seed continuity state from the validated [`ProtocolConfig`].
    pub fn new(config: &ProtocolConfig) -> Self {
        Self {
            protocol_session_id: None,
            native_session_id: config.native_session_key.clone(),
        }
    }

    /// Process-local ACP protocol `sessionId` once established.
    pub fn protocol_id(&self) -> Option<&str> {
        self.protocol_session_id.as_deref()
    }

    /// Resumable Gateway `sessionKey` once known.
    pub fn native_id(&self) -> Option<&str> {
        self.native_session_id.as_deref()
    }

    /// Expected protocol `sessionId` used to validate incoming `session/update` frames.
    pub fn expected_protocol_id<'a>(&'a self, config: &'a ProtocolConfig) -> Option<&'a str> {
        self.protocol_id().or_else(|| {
            config
                .is_resume()
                .then_some(config.requested_session_id.as_str())
        })
    }

    /// Capture an opening or `session_info_update` frame, binding the protocol `sessionId`
    /// if unset and updating the native Gateway `sessionKey` from `/_meta/sessionKey`.
    pub fn capture_opening_update(&mut self, update: &AcpSessionUpdate) {
        if self.protocol_session_id.is_none() {
            self.protocol_session_id = Some(update.session_id.clone());
        }
        if let Some(key) = update
            .payload()
            .pointer("/_meta/sessionKey")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            self.native_session_id = Some(key.to_owned());
        }
    }

    /// Reconcile the `session/new` or `session/load` response against prior updates and config.
    pub fn reconcile_open_response(
        &mut self,
        config: &ProtocolConfig,
        returned_session_id: Option<String>,
        stage: &'static str,
    ) -> Result<(), ProtocolFailure> {
        let session_id = returned_session_id
            .filter(|value| !value.trim().is_empty())
            .ok_or_else(|| {
                ProtocolFailure::new(
                    "openclaw_acp_session_id_missing",
                    "OpenClaw ACP did not return a native conversation identifier.",
                    stage,
                )
            })?;
        if config.is_resume() && session_id != config.requested_session_id {
            return Err(ProtocolFailure::new(
                "openclaw_acp_session_mismatch",
                "OpenClaw ACP returned a different conversation than requested.",
                stage,
            ));
        }
        if self
            .protocol_session_id
            .as_deref()
            .is_some_and(|pending| pending != session_id)
        {
            return Err(ProtocolFailure::new(
                "openclaw_acp_session_mismatch",
                "OpenClaw ACP associated updates with a different conversation.",
                stage,
            ));
        }
        self.protocol_session_id = Some(session_id);
        if self.native_session_id.is_none() {
            return Err(ProtocolFailure::new(
                "openclaw_acp_native_session_id_missing",
                "OpenClaw ACP did not expose a resumable Gateway conversation identifier.",
                "session/open",
            ));
        }
        Ok(())
    }

    /// Best-effort session identifier attached to failure payloads.
    pub fn failure_session_id(&self, config: &ProtocolConfig) -> Option<String> {
        self.native_session_id.clone().or_else(|| {
            (!config.requested_session_id.is_empty()).then(|| config.requested_session_id.clone())
        })
    }
}

/// Choose `session/load` when resuming or `session/new` when creating a fresh session.
pub fn session_method(config: &ProtocolConfig) -> AcpSessionMethod<'_> {
    if config.is_resume() {
        AcpSessionMethod::Load(&config.requested_session_id)
    } else {
        AcpSessionMethod::New
    }
}

/// Build the `session/new` or `session/load` JSON-RPC request carrying `_meta.sessionKey`.
pub fn session_request(config: &ProtocolConfig) -> Result<Value, ProtocolFailure> {
    let method = session_method(config);
    let stage = method.method_name();
    let mut options = AcpSessionOptions::new(Path::new(&config.cwd));
    if let Some(meta) = config.session_meta() {
        options = options.meta(meta);
    }
    options = options.mcp_servers(&config.mcp_servers);
    acp_wire::session_request(SESSION_REQUEST_ID, method, options)
        .map_err(|error| ProtocolFailure::from_acp(error, stage))
}
