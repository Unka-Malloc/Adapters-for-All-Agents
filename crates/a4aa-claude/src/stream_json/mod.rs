//! Pure wire protocol reducer for Claude Code bidirectional `stream-json`
//! (`--input-format stream-json --output-format stream-json`).
//!
//! Owns CLI argument assembly (`LaunchIdentity`), validated turn parameters
//! (`DriverConfig`), stateful NDJSON frame reduction with `stream_event` +
//! `assistant` snapshot deduplication (`ClaudeCodeParser`), progressive stream
//! notifications (`ClaudeStreamEvent`), `WireStep` lifecycle transitions, and
//! outbound control/permission frame builders.

pub mod control;
pub mod events;
pub mod failure;
pub mod launch;
pub mod params;
pub mod parser;
pub mod settings;
pub mod state;
#[cfg(test)]
mod tests;

pub use control::{PermissionRequest, PermissionRequestDetails};
pub use events::{
    partial_text_delta, processing_evidence_kind, processing_tool_name, transcript_event,
};
pub use failure::{ProtocolFailure, ProtocolFailurePayload};
pub use launch::{LaunchIdentity, DEFAULT_PERMISSION_MODE, FIXED_STREAM_ARGS};
pub use params::{normalize_permission_mode, DriverConfig, MAX_ALLOWED_TOOLS};
pub use parser::{
    completed_transitions, denied_control_response, encode_message, failure_transitions,
    interrupt_control_request, permission_allow_response, permission_deny_response,
    permission_request_details, permission_response, steer_user_frame, user_message_frame,
    ClaudeCodeParser, ClaudeEffect,
};
pub use settings::{CapabilityProbe, EffectiveSettings};
pub use state::{ClaudeCodeStateMachine, ClaudeStreamEvent, ProtocolFinishReport};

/// Published format identity for the Claude Code `stream-json` wire.
pub const PROTOCOL_FORMAT: &str = "claude-code.stream-json.v1";

/// Runtime protocol identifier for the Claude Code `stream-json` lane.
pub const RUNTIME_PROTOCOL: &str = "claude-code-cli-stream-json";
