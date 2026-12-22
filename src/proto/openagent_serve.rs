//! Shared wire codec and endpoint policy for OpenCode-family HTTP + SSE `serve`
//! endpoints (`opencode serve` v1 and `kilo serve`).
//!
//! Unlike OpenCode v2's authenticated `/api/*` surface (handled by [`super::serve`]),
//! OpenCode v1 and Kilo Code expose the loopback `/global/health`, `/session`,
//! `/config`, `/provider`, and `/event` JSON/SSE documents. This module parses
//! those wire documents once, keeping vendor field spellings and flavor differences
//! inside `a4aa`.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashSet;

/// Wire flavor for an OpenCode-compatible `serve` endpoint.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServeFlavor {
    /// OpenCode v1 (`?directory=<cwd>` query routing; `provider/model` splitting).
    OpenCodeDirectoryQuery,
    /// Kilo Code (`{"directory": "<cwd>"}` session body; `kilo` gateway free-route
    /// preservation and `variant` reasoning effort).
    KiloCode,
}

/// Stable failure codes declared by a `serve` endpoint descriptor.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServeErrorCodes {
    pub executable_missing: &'static str,
    pub port_exhausted: &'static str,
    pub start_failed: &'static str,
    pub health_failed: &'static str,
    pub attach_probe_failed: &'static str,
    pub not_found: &'static str,
    pub request_failed: &'static str,
    pub invalid_json: &'static str,
    pub invalid_state: &'static str,
    pub stop_failed: &'static str,
}

/// Declarative endpoint policy for an OpenCode-compatible `serve` daemon.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ServePolicy {
    pub identity: &'static str,
    pub flavor: ServeFlavor,
    pub default_port: u16,
    pub port_range_span: u16,
    pub default_host: &'static str,
    pub health_path: &'static str,
    pub session_probe_path: &'static str,
    pub config_path: &'static str,
    pub provider_path: &'static str,
    pub state_dir: &'static str,
    pub state_schema_version: &'static str,
    pub default_health_timeout_ms: u64,
    pub reserved_ports: &'static [u16],
    pub executable_environment: &'static [&'static str],
    pub default_executable: &'static str,
    pub errors: ServeErrorCodes,
}

/// Join a base attach URL and a document path without doubling `/` separators.
pub fn endpoint_url(attach_url: &str, path: &str) -> String {
    format!("{}{}", attach_url.trim_end_matches('/'), path)
}

/// One selectable model advertised by `/provider`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServeModel {
    pub provider_id: String,
    pub model_id: String,
}

impl ServeModel {
    /// Canonical `provider/model` selector string.
    pub fn selector(&self) -> String {
        format!("{}/{}", self.provider_id, self.model_id)
    }
}

/// Provider catalog and resolved default model advertised by a ready `serve` endpoint.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServeModelCatalog {
    pub current: ServeModel,
    pub models: Vec<ServeModel>,
}

impl ServeModelCatalog {
    /// Resolve an optional caller selector against the advertised catalog.
    pub fn resolve(&self, requested: Option<&str>) -> Option<ServeModel> {
        let Some(requested) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
            return Some(self.current.clone());
        };
        if let Some(exact) = self.models.iter().find(|m| m.selector() == requested) {
            return Some(exact.clone());
        }
        let by_id: Vec<&ServeModel> = self
            .models
            .iter()
            .filter(|m| m.model_id == requested)
            .collect();
        if by_id.len() == 1 {
            return Some(by_id[0].clone());
        }
        if let Some(curr) = by_id
            .iter()
            .find(|m| m.provider_id == self.current.provider_id)
        {
            return Some((*curr).clone());
        }
        None
    }
}

/// Full readiness snapshot derived from `/global/health`, `/session`, `/config`, and `/provider`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ServeReadiness {
    pub version: String,
    pub catalog: ServeModelCatalog,
    pub health: Value,
}

/// Why one SSE `data:` frame could not be decoded.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServeEventFailure {
    /// The SSE payload was not valid JSON.
    InvalidJson,
}

/// Why a resumed `GET /session/<id>` response did not match the requested session.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ServeSessionLoadError {
    NotFound,
    IdentityMismatch,
}

/// Native tool interaction reported in a completed `serve` message document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServeToolCall {
    /// Bounded tool method/name (at most 64 chars).
    pub method: String,
}

/// Completed turn message reduced from `POST /session/<id>/message`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ServeMessage {
    pub output: String,
    pub tool_calls: Vec<ServeToolCall>,
}

/// Session-bound SSE event reducer that emits assistant text chunks only after
/// the owning message id has been announced with `"role": "assistant"` on the
/// bound session.
pub struct ServeEventParser {
    session_id: String,
    assistant_messages: HashSet<String>,
}

impl ServeEventParser {
    /// Bind a new SSE event reducer to `session_id`.
    pub fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            assistant_messages: HashSet::new(),
        }
    }

    /// Bound native session identifier.
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    /// Observe one SSE `data:` payload in arrival order.
    pub fn observe(&mut self, frame: &str) -> Result<Option<String>, ServeEventFailure> {
        let event =
            serde_json::from_str::<Value>(frame).map_err(|_| ServeEventFailure::InvalidJson)?;
        let Some(event_type) = event.get("type").and_then(Value::as_str) else {
            return Ok(None);
        };
        let Some(properties) = event.get("properties") else {
            return Ok(None);
        };
        if event_type == "message.updated" {
            if let Some(info) = properties.get("info") {
                if session_id(info) == Some(self.session_id.as_str())
                    && info.get("role").and_then(Value::as_str) == Some("assistant")
                {
                    if let Some(id) = info.get("id").and_then(Value::as_str) {
                        self.assistant_messages.insert(id.to_owned());
                    }
                }
            }
            return Ok(None);
        }
        if event_type != "message.part.updated"
            || session_id(properties) != Some(self.session_id.as_str())
        {
            return Ok(None);
        }
        let Some(part) = properties.get("part") else {
            return Ok(None);
        };
        if part.get("type").and_then(Value::as_str) != Some("text") {
            return Ok(None);
        }
        let Some(msg_id) = message_id(part) else {
            return Ok(None);
        };
        if !self.assistant_messages.contains(msg_id) {
            return Ok(None);
        }
        Ok(part
            .get("text")
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned))
    }
}

/// Whether `/global/health` reports `{"healthy": true}`.
pub fn health_ready(frame: &Value) -> bool {
    frame.get("healthy").and_then(Value::as_bool) == Some(true)
}

/// Extract the native session id across `sessionID`, `sessionId`, and `id` spellings.
pub fn session_id(frame: &Value) -> Option<&str> {
    frame
        .get("sessionID")
        .or_else(|| frame.get("sessionId"))
        .or_else(|| frame.get("id"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// Verify that a loaded session document matches `requested`.
pub fn loaded_session_id<'a>(
    identity: Option<&'a str>,
    requested: &str,
) -> Result<&'a str, ServeSessionLoadError> {
    match identity {
        Some(id) if id == requested => Ok(id),
        Some(_) => Err(ServeSessionLoadError::IdentityMismatch),
        None => Err(ServeSessionLoadError::NotFound),
    }
}

/// Whether `/session` returned a JSON array collection.
pub fn session_collection(frame: &Value) -> bool {
    frame.as_array().is_some()
}

/// Reduce the 4 probe documents (`health`, `sessions`, `config`, `providers`)
/// into [`ServeReadiness`], or `None` when any requirement is unmet.
pub fn readiness(
    health: &Value,
    sessions: &Value,
    config: &Value,
    providers: &Value,
) -> Option<ServeReadiness> {
    if !health_ready(health) || !session_collection(sessions) {
        return None;
    }
    let version = health.get("version")?.as_str()?.trim();
    if version.is_empty() {
        return None;
    }
    let provider_rows = providers
        .get("all")
        .or_else(|| providers.get("providers"))?
        .as_array()?;
    let mut models = Vec::<ServeModel>::new();
    let mut provider_order = Vec::<String>::new();
    for provider in provider_rows {
        let Some(provider_id) = provider
            .get("id")
            .or_else(|| provider.get("providerID"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        else {
            continue;
        };
        provider_order.push(provider_id.to_string());
        if let Some(rows) = provider.get("models").and_then(Value::as_object) {
            for model_id in rows.keys().map(String::as_str) {
                push_model(&mut models, provider_id, model_id);
            }
        } else if let Some(rows) = provider.get("models").and_then(Value::as_array) {
            for row in rows {
                if let Some(model_id) = row
                    .get("id")
                    .or_else(|| row.get("modelID"))
                    .and_then(Value::as_str)
                {
                    push_model(&mut models, provider_id, model_id);
                }
            }
        }
    }
    let defaults = providers.get("default").and_then(Value::as_object);
    let configured = configured_model(config, &models, &provider_order);
    let current = configured.or_else(|| {
        provider_order.iter().find_map(|provider_id| {
            let model_id = defaults?.get(provider_id)?.as_str()?.trim();
            (!model_id.is_empty()).then(|| ServeModel {
                provider_id: provider_id.clone(),
                model_id: model_id.to_string(),
            })
        })
    })?;
    push_model(&mut models, &current.provider_id, &current.model_id);
    Some(ServeReadiness {
        version: version.to_string(),
        catalog: ServeModelCatalog { current, models },
        health: json!({"healthy": true, "version": version}),
    })
}

fn configured_model(
    config: &Value,
    models: &[ServeModel],
    provider_order: &[String],
) -> Option<ServeModel> {
    let value = config.get("model")?;
    if let Some(object) = value.as_object() {
        let provider_id = object
            .get("providerID")
            .or_else(|| object.get("providerId"))?
            .as_str()?
            .trim();
        let model_id = object
            .get("modelID")
            .or_else(|| object.get("modelId"))?
            .as_str()?
            .trim();
        return (!provider_id.is_empty() && !model_id.is_empty()).then(|| ServeModel {
            provider_id: provider_id.to_string(),
            model_id: model_id.to_string(),
        });
    }
    let selector = value.as_str()?.trim();
    if let Some(exact) = models.iter().find(|model| model.selector() == selector) {
        return Some(exact.clone());
    }
    let model_id_matches: Vec<&ServeModel> = models
        .iter()
        .filter(|model| model.model_id == selector)
        .collect();
    if model_id_matches.len() == 1 {
        return Some(model_id_matches[0].clone());
    }
    if let Some(current_provider_match) = provider_order.iter().find_map(|provider| {
        model_id_matches
            .iter()
            .find(|model| model.provider_id == *provider)
            .copied()
    }) {
        return Some(current_provider_match.clone());
    }
    if let Some((provider_id, model_id)) = selector.split_once('/') {
        return (!provider_id.is_empty() && !model_id.is_empty()).then(|| ServeModel {
            provider_id: provider_id.to_string(),
            model_id: model_id.to_string(),
        });
    }
    None
}

fn push_model(models: &mut Vec<ServeModel>, provider_id: &str, model_id: &str) {
    let provider_id = provider_id.trim();
    let model_id = model_id.trim();
    if provider_id.is_empty() || model_id.is_empty() {
        return;
    }
    if !models
        .iter()
        .any(|model| model.provider_id == provider_id && model.model_id == model_id)
    {
        models.push(ServeModel {
            provider_id: provider_id.to_string(),
            model_id: model_id.to_string(),
        });
    }
}

/// Reduce a completed message response document into assistant text + native tool calls.
pub fn message(frame: &Value) -> Option<ServeMessage> {
    let output = assistant_text(frame);
    if output.is_empty() {
        return None;
    }
    let tool_calls = extract_tool_calls(frame);
    Some(ServeMessage { output, tool_calls })
}

/// Build the `POST /session/<id>/message` JSON payload according to `flavor`.
pub fn build_message_body(
    flavor: ServeFlavor,
    prompt: &str,
    model: Option<&str>,
    runtime_agent: Option<&str>,
    reasoning_effort: Option<&str>,
    system_instructions: Option<&str>,
) -> Value {
    let mut body = json!({
        "parts": [{"type": "text", "text": prompt}]
    });
    if let Some(model) = model.map(str::trim).filter(|s| !s.is_empty()) {
        match flavor {
            ServeFlavor::KiloCode if model == "kilo-auto/free" || model.ends_with(":free") => {
                body["model"] = json!({
                    "providerID": "kilo",
                    "modelID": model
                });
            }
            ServeFlavor::OpenCodeDirectoryQuery | ServeFlavor::KiloCode => {
                if let Some((provider, model_id)) = model.split_once('/') {
                    if !provider.is_empty() && !model_id.is_empty() {
                        body["model"] = json!({
                            "providerID": provider,
                            "modelID": model_id
                        });
                    }
                }
            }
        }
    }
    if let Some(agent) = runtime_agent.map(str::trim).filter(|s| !s.is_empty()) {
        body["agent"] = json!(agent);
    }
    if flavor == ServeFlavor::KiloCode {
        if let Some(effort) = reasoning_effort.map(str::trim).filter(|s| !s.is_empty()) {
            body["variant"] = json!(effort);
        }
    }
    if let Some(instructions) = system_instructions.map(str::trim).filter(|s| !s.is_empty()) {
        body["system"] = json!(instructions);
    }
    body
}

/// Build the `POST /session` request body for `flavor`.
pub fn build_create_session_body(flavor: ServeFlavor, cwd: &str) -> Value {
    match flavor {
        ServeFlavor::OpenCodeDirectoryQuery => json!({}),
        ServeFlavor::KiloCode => {
            if cwd.trim().is_empty() {
                json!({})
            } else {
                json!({ "directory": cwd })
            }
        }
    }
}

fn message_id(value: &Value) -> Option<&str> {
    value
        .get("messageID")
        .or_else(|| value.get("messageId"))
        .and_then(Value::as_str)
}

fn assistant_text(response: &Value) -> String {
    let mut chunks = Vec::new();
    if let Some(parts) = response.get("parts").and_then(Value::as_array) {
        append_text_parts(parts, &mut chunks);
    }
    if chunks.is_empty() {
        if let Some(items) = response.as_array() {
            for item in items {
                if let Some(parts) = item.get("parts").and_then(Value::as_array) {
                    append_text_parts(parts, &mut chunks);
                }
            }
        }
    }
    chunks.concat()
}

fn append_text_parts(parts: &[Value], chunks: &mut Vec<String>) {
    for part in parts {
        if part.get("type").and_then(Value::as_str) == Some("text") {
            if let Some(text) = part.get("text").and_then(Value::as_str) {
                chunks.push(text.to_owned());
            }
        }
    }
}

fn extract_tool_calls(response: &Value) -> Vec<ServeToolCall> {
    let mut calls = Vec::new();
    if let Some(parts) = response.get("parts").and_then(Value::as_array) {
        append_tool_calls(parts, &mut calls);
    }
    if let Some(items) = response.as_array() {
        for item in items {
            if let Some(parts) = item.get("parts").and_then(Value::as_array) {
                append_tool_calls(parts, &mut calls);
            }
        }
    }
    calls
}

fn append_tool_calls(parts: &[Value], calls: &mut Vec<ServeToolCall>) {
    for part in parts {
        if part.get("type").and_then(Value::as_str) != Some("tool") {
            continue;
        }
        let method = part
            .get("tool")
            .or_else(|| part.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("native_tool")
            .chars()
            .take(64)
            .collect();
        calls.push(ServeToolCall { method });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_parser_isolates_bound_session_assistant_text() {
        let mut parser = ServeEventParser::new("sess-1");
        assert_eq!(parser.session_id(), "sess-1");
        let announced = json!({
            "type": "message.updated",
            "properties": {"info": {"id": "msg-a", "role": "assistant", "sessionID": "sess-1"}}
        });
        assert_eq!(parser.observe(&announced.to_string()), Ok(None));
        let delta = json!({
            "type": "message.part.updated",
            "properties": {
                "sessionID": "sess-1",
                "part": {"messageID": "msg-a", "type": "text", "text": "hello"}
            }
        });
        assert_eq!(parser.observe(&delta.to_string()), Ok(Some("hello".into())));
        let reasoning = json!({
            "type": "message.part.updated",
            "properties": {
                "sessionID": "sess-1",
                "part": {"messageID": "msg-a", "type": "reasoning", "text": "secret"}
            }
        });
        assert_eq!(parser.observe(&reasoning.to_string()), Ok(None));
        assert_eq!(parser.observe("{"), Err(ServeEventFailure::InvalidJson));
    }

    #[test]
    fn readiness_and_message_body_respect_flavor_rules() {
        let ready = readiness(
            &json!({"healthy": true, "version": "1.2.3"}),
            &json!([{"id": "old"}]),
            &json!({"model": "kilo-auto/free"}),
            &json!({
                "all": [{"id": "kilo", "models": {"kilo-auto/free": {}}}],
                "default": {"kilo": "kilo-auto/free"}
            }),
        )
        .expect("ready");
        assert_eq!(ready.version, "1.2.3");
        assert_eq!(ready.catalog.current.selector(), "kilo/kilo-auto/free");

        let kilo_body = build_message_body(
            ServeFlavor::KiloCode,
            "hi",
            Some("kilo-auto/free"),
            Some("build"),
            Some("high"),
            Some("be brief"),
        );
        assert_eq!(
            kilo_body["model"],
            json!({"providerID": "kilo", "modelID": "kilo-auto/free"})
        );
        assert_eq!(kilo_body["variant"], "high");
        assert_eq!(kilo_body["system"], "be brief");

        let opencode_body = build_message_body(
            ServeFlavor::OpenCodeDirectoryQuery,
            "hi",
            Some("anthropic/claude-sonnet-4"),
            None,
            Some("high"),
            None,
        );
        assert_eq!(
            opencode_body["model"],
            json!({"providerID": "anthropic", "modelID": "claude-sonnet-4"})
        );
        assert!(opencode_body.get("variant").is_none());
    }
}
