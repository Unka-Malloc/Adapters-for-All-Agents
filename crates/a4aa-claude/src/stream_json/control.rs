//! Control-channel request details for Claude Code bidirectional `stream-json`.

use serde_json::Value;

/// One permission prompt (`control_request` with `permission_request` or
/// `can_use_tool`) waiting on the client's decision.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionRequestDetails {
    /// Correlation identifier echoed in the `control_response`.
    pub request_id: String,
    /// Vendor tool-call identifier, when provided.
    pub tool_use_id: Option<String>,
    /// Tool name bounded to 64 characters, when provided.
    pub tool_name: Option<String>,
    /// Redacted one-line summary suitable for display.
    pub summary: String,
    /// Raw tool input payload from the control request, when present.
    pub raw_input: Option<Value>,
}

/// Alias for callers migrating from `PermissionRequest`.
pub type PermissionRequest = PermissionRequestDetails;
