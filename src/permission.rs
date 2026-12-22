//! Normalized permission requests and one-shot selection over ACP frames.
//!
//! An ACP permission question (`session/request_permission`) mixes one-shot
//! and persistent grant options. A host that routes approval through an
//! external broker must answer with an exact `allow_once` option id or cancel;
//! it must never select a persistent `allow_always` option by accident.
//!
//! [`PermissionOps::project`] turns one raw JSON-RPC frame into the structural
//! facts an approval decision needs: a validated typed request id, the session
//! identity, the single unambiguous `allow_once` option id, a bounded and
//! argument-free summary, and a deterministic digest of the frame. Free-form
//! tool titles, content, locations and raw arguments are never copied into the
//! projection, so a secret carried in tool arguments cannot reach an approval
//! display or broker comparison unchanged.

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

/// The ACP method name a permission question carries.
pub const PERMISSION_METHOD: &str = "session/request_permission";

const ALLOW_ONCE_KIND: &str = "allow_once";
const MAX_ID_BYTES: usize = 256;
const MAX_SUMMARY_BYTES: usize = 1024;
const MAX_TOOL_NAME_BYTES: usize = 128;
const MAX_TOOLS: usize = 16;

/// Normalized facts for one permission request frame.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionRequest {
    /// Validated JSON-RPC request id: an integer or a non-empty bounded string.
    pub request_id: Value,
    /// Always [`PERMISSION_METHOD`].
    pub method: &'static str,
    /// Session the question belongs to, when the frame names a valid one.
    pub session_id: Option<String>,
    /// Structural approval summary built only from validated identifiers.
    pub display_summary: String,
    /// Exactly one unambiguous offered `allow_once` option id; `None` when the
    /// frame offers no usable one-shot grant.
    pub option_id: Option<String>,
    /// Validated, deduplicated programmatic tool names named by the frame.
    pub requested_tools: Vec<String>,
    /// SHA-256 of the canonical compact JSON serialization of the frame.
    pub action_digest: [u8; 32],
}

impl PermissionRequest {
    /// Whether the question offers an unambiguous one-shot approval option.
    pub fn has_one_shot(&self) -> bool {
        self.option_id.is_some()
    }
}

/// ACP permission operator over raw JSON-RPC frames.
pub trait PermissionOps: Send + Sync {
    /// Project one frame, or return `None` when the frame is not a well-formed
    /// permission request. Callers fail closed instead of guessing.
    fn project(&self, frame: &Value) -> Option<PermissionRequest>;

    /// Encode the JSON-RPC response frame. `allow_once` is honored only when
    /// the projection found an unambiguous one-shot option; every other choice
    /// is a cancellation, never a persistent grant.
    fn encode(&self, request: &PermissionRequest, allow_once: bool) -> Value;
}

/// Stateless permission operator.
#[derive(Clone, Copy, Debug, Default)]
pub struct PermissionOperator;

static OPERATOR: PermissionOperator = PermissionOperator;

/// The shared ACP permission operator.
pub fn operator() -> &'static dyn PermissionOps {
    &OPERATOR
}

/// Project one raw JSON-RPC frame with the shared operator.
pub fn project(frame: &Value) -> Option<PermissionRequest> {
    OPERATOR.project(frame)
}

/// Encode the JSON-RPC response for one projected permission request.
pub fn encode(request: &PermissionRequest, allow_once: bool) -> Value {
    OPERATOR.encode(request, allow_once)
}

impl PermissionOps for PermissionOperator {
    fn project(&self, frame: &Value) -> Option<PermissionRequest> {
        let object = frame.as_object()?;
        if object.contains_key("result") || object.contains_key("error") {
            return None;
        }
        if object.get("method").and_then(Value::as_str) != Some(PERMISSION_METHOD) {
            return None;
        }
        let request_id = object.get("id")?.clone();
        if !valid_request_id(&request_id) {
            return None;
        }
        let params = object.get("params").and_then(Value::as_object);
        let session_id = params
            .and_then(|params| params.get("sessionId").or_else(|| params.get("session_id")))
            .and_then(Value::as_str)
            .filter(|session| valid_session_id(session))
            .map(str::to_owned);
        let calls = tool_calls(params);
        let requested_tools = requested_tools(&calls);
        let kind = calls.iter().find_map(|call| call_kind(call));
        let option_id = one_shot_option(params);
        let display_summary = summary(&requested_tools, kind);
        let bytes = serde_json::to_vec(frame).expect("a JSON value always serializes");
        let action_digest: [u8; 32] = Sha256::digest(&bytes).into();
        Some(PermissionRequest {
            request_id,
            method: PERMISSION_METHOD,
            session_id,
            display_summary,
            option_id,
            requested_tools,
            action_digest,
        })
    }

    fn encode(&self, request: &PermissionRequest, allow_once: bool) -> Value {
        let outcome = match (allow_once, request.option_id.as_deref()) {
            (true, Some(option_id)) => {
                json!({"outcome": "selected", "optionId": option_id})
            }
            _ => json!({"outcome": "cancelled"}),
        };
        json!({
            "jsonrpc": "2.0",
            "id": request.request_id,
            "result": {"outcome": outcome},
        })
    }
}

fn valid_request_id(id: &Value) -> bool {
    match id {
        Value::Number(number) => number.as_i64().is_some() || number.as_u64().is_some(),
        Value::String(text) => !text.is_empty() && valid_bounded_text(text),
        _ => false,
    }
}

fn valid_bounded_text(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= MAX_ID_BYTES && !text.contains('\0')
}

fn valid_session_id(text: &str) -> bool {
    !text.trim().is_empty() && text.len() <= 1024 && !text.contains('\0')
}

fn valid_tool_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_TOOL_NAME_BYTES
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.:-".contains(&byte))
}

fn tool_calls(params: Option<&Map<String, Value>>) -> Vec<&Map<String, Value>> {
    let Some(params) = params else {
        return Vec::new();
    };
    let mut calls = Vec::new();
    if let Some(call) = params.get("toolCall").and_then(Value::as_object) {
        calls.push(call);
    }
    if let Some(list) = params.get("toolCalls").and_then(Value::as_array) {
        calls.extend(list.iter().filter_map(Value::as_object));
    }
    calls
}

fn nested_tool_call(call: &Map<String, Value>) -> Option<&Map<String, Value>> {
    call.get("toolCall")
        .or_else(|| call.get("tool_call"))
        .and_then(Value::as_object)
}

fn call_field<'a>(call: &'a Map<String, Value>, names: &[&str]) -> Option<&'a str> {
    names
        .iter()
        .find_map(|name| call.get(*name).and_then(Value::as_str))
        .or_else(|| {
            nested_tool_call(call).and_then(|nested| {
                names
                    .iter()
                    .find_map(|name| nested.get(*name).and_then(Value::as_str))
            })
        })
}

fn call_kind(call: &Map<String, Value>) -> Option<&str> {
    call_field(call, &["kind"])
        .map(str::trim)
        .filter(|kind| valid_tool_name(kind))
}

fn requested_tools(calls: &[&Map<String, Value>]) -> Vec<String> {
    let mut tools = Vec::new();
    for call in calls {
        let Some(name) = call_field(call, &["name", "toolName", "title"])
            .map(str::trim)
            .filter(|candidate| valid_tool_name(candidate))
            .or_else(|| {
                call_field(call, &["kind"])
                    .map(str::trim)
                    .filter(|candidate| valid_tool_name(candidate))
            })
        else {
            continue;
        };
        if !tools.iter().any(|tool| tool == name) {
            tools.push(name.to_owned());
            if tools.len() == MAX_TOOLS {
                break;
            }
        }
    }
    tools
}

fn one_shot_option(params: Option<&Map<String, Value>>) -> Option<String> {
    let options = params?.get("options")?.as_array()?;
    let mut occurrences = BTreeMap::<&str, usize>::new();
    for option in options.iter().filter_map(Value::as_object) {
        if let Some(id) = option.get("optionId").and_then(Value::as_str) {
            *occurrences.entry(id).or_default() += 1;
        }
    }
    let mut found: Option<&str> = None;
    for option in options.iter().filter_map(Value::as_object) {
        if option.get("kind").and_then(Value::as_str) != Some(ALLOW_ONCE_KIND) {
            continue;
        }
        // A second `allow_once` option makes the grant ambiguous.
        if found.is_some() {
            return None;
        }
        let id = option.get("optionId").and_then(Value::as_str)?;
        if !valid_bounded_text(id) || occurrences.get(id).copied() != Some(1) {
            return None;
        }
        found = Some(id);
    }
    found.map(str::to_owned)
}

fn summary(tools: &[String], kind: Option<&str>) -> String {
    let mut summary = if !tools.is_empty() {
        format!("Permission requested for {}", tools.join(", "))
    } else if let Some(kind) = kind {
        format!("Permission requested ({kind})")
    } else {
        "Permission requested".to_owned()
    };
    if summary.len() > MAX_SUMMARY_BYTES {
        let mut end = MAX_SUMMARY_BYTES;
        while !summary.is_char_boundary(end) {
            end -= 1;
        }
        summary.truncate(end);
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project(frame: &Value) -> Option<PermissionRequest> {
        operator().project(frame)
    }

    #[test]
    fn canonical_frame_projects_structural_facts_without_free_text() {
        let frame = json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "session/request_permission",
            "params": {
                "sessionId": "native-session",
                "toolCall": {
                    "toolCallId": "call-1",
                    "name": "run_command",
                    "kind": "execute",
                    "title": "private-argument",
                    "rawInput": {"command": "curl -H 'Authorization: Bearer private-input-canary'"},
                },
                "options": [
                    {"optionId": "always", "kind": "allow_always", "name": "Always"},
                    {"optionId": "once", "kind": "allow_once", "name": "Once"},
                ],
            },
        });
        let request = project(&frame).unwrap();
        assert_eq!(request.request_id, json!(7));
        assert_eq!(request.method, "session/request_permission");
        assert_eq!(request.session_id.as_deref(), Some("native-session"));
        assert_eq!(request.requested_tools, vec!["run_command"]);
        assert_eq!(request.option_id.as_deref(), Some("once"));
        assert_eq!(
            request.display_summary,
            "Permission requested for run_command"
        );
        assert!(!request.display_summary.contains("private-argument"));
        assert!(!request.display_summary.contains("private-input-canary"));
        assert_eq!(
            request.action_digest,
            <[u8; 32]>::from(Sha256::digest(serde_json::to_vec(&frame).unwrap()))
        );
        assert_eq!(PermissionOperator.project(&frame), Some(request.clone()));
    }

    #[test]
    fn one_shot_selection_rejects_ambiguous_or_persistent_options() {
        let frame = |options: Value| {
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "session/request_permission",
                "params": {"sessionId": "s", "options": options},
            })
        };
        let invalid = [
            json!([{"optionId": "always", "kind": "allow_always"}]),
            json!([
                {"optionId": "same", "kind": "allow_once"},
                {"optionId": "same", "kind": "allow_always"},
            ]),
            json!([
                {"optionId": "a", "kind": "allow_once"},
                {"optionId": "b", "kind": "allow_once"},
            ]),
            json!([{"optionId": "  ", "kind": "allow_once"}]),
            json!([{"optionId": "x".repeat(257), "kind": "allow_once"}]),
            json!([{"optionId": "a\0b", "kind": "allow_once"}]),
        ];
        for options in invalid {
            let request = project(&frame(options)).unwrap();
            assert!(request.option_id.is_none());
            assert!(!request.display_summary.is_empty());
            assert_eq!(
                operator().encode(&request, true)["result"]["outcome"],
                json!({"outcome": "cancelled"})
            );
        }
        let request = project(&frame(json!([
            {"optionId": "once", "kind": "allow_once"}
        ])))
        .unwrap();
        assert!(request.has_one_shot());
        assert_eq!(
            operator().encode(&request, true)["result"]["outcome"],
            json!({"outcome": "selected", "optionId": "once"})
        );
        assert_eq!(
            operator().encode(&request, false)["result"]["outcome"],
            json!({"outcome": "cancelled"})
        );
    }

    #[test]
    fn invalid_ids_and_non_requests_are_absent() {
        for id in [
            json!(null),
            json!(true),
            json!(1.5),
            json!(""),
            json!("a\0b"),
            json!("x".repeat(257)),
            json!({}),
        ] {
            let frame = json!({"id": id, "method": "session/request_permission"});
            assert!(project(&frame).is_none());
        }
        for frame in [
            json!({"id": 1, "result": {}}),
            json!({"id": 1, "error": {"code": -1}}),
            json!({"method": "session/request_permission"}),
            json!({"id": 1, "method": "session/update"}),
        ] {
            assert!(project(&frame).is_none());
        }
        let string_id = json!({"id": "req-1", "method": "session/request_permission"});
        assert_eq!(project(&string_id).unwrap().request_id, json!("req-1"));
    }
}
