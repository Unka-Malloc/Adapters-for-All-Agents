//! Server-initiated request auto-decline handling for unattended Codex turns.

use super::model::ProtocolEffect;
use super::parser::CodexParser;
use serde_json::{json, Value};

impl CodexParser {
    pub(super) fn reject_server_request(&self, message: &Value) -> Option<Vec<ProtocolEffect>> {
        let request_id = message.get("id")?;
        let method = message.get("method")?.as_str()?;
        if message.get("result").is_some() || message.get("error").is_some() {
            return None;
        }

        Some(vec![ProtocolEffect::Send(decline_server_request(
            request_id, method,
        ))])
    }
}

/// Unattended turns have no interactive approval UI. Decline the server
/// request in-band and let the turn continue instead of aborting the session.
pub fn decline_server_request(request_id: &Value, method: &str) -> Value {
    match method {
        "item/commandExecution/requestApproval" | "item/fileChange/requestApproval" => json!({
            "id": request_id,
            "result": { "decision": "decline" }
        }),
        "item/permissions/requestApproval" => json!({
            "id": request_id,
            "result": { "permissions": [] }
        }),
        "mcpServer/elicitation/request" => json!({
            "id": request_id,
            "result": { "action": "decline", "content": null }
        }),
        "item/tool/requestUserInput" | "tool/requestUserInput" => json!({
            "id": request_id,
            "result": { "decision": "decline" }
        }),
        "item/tool/call" => json!({
            "id": request_id,
            "result": { "success": false, "contentItems": [] }
        }),
        _ => json!({
            "id": request_id,
            "error": {
                "code": -32001,
                "message": "User interaction is required and was not approved by this client."
            }
        }),
    }
}
