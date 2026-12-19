//! Pure JSON-RPC 2.0 wire framing, message builders, frame classification,
//! and history payload parsers for `hermes tui --gateway`.
//!
//! No process spawning, SSH, or host I/O lives here; callers drive their own
//! transport over stdin/stdout NDJSON lines using these pure codecs and
//! reducers.

use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use serde_json::{json, Map, Value};
use std::fmt;

/// CLI arguments for launching the local Hermes TUI Gateway over stdio.
pub const LAUNCH_ARGS: &[&str] = &["tui", "--gateway"];

/// Python module arguments for launching the Hermes TUI Gateway over remote stdio.
pub const REMOTE_MODULE_ARGS: &[&str] = &["-u", "-m", "tui_gateway.entry"];

/// Runtime protocol identifier reported for the Hermes TUI Gateway lane.
pub const RUNTIME_PROTOCOL: &str = "hermes-tui-gateway-stdio-jsonrpc";

/// Published wire format identifier for the Hermes TUI Gateway lane.
pub const PROTOCOL_FORMAT: &str = "hermes.tui-gateway.v1";

/// JSON-RPC version string required on all Hermes TUI Gateway frames.
pub const JSON_RPC_VERSION: &str = "2.0";

/// Default maximum byte length for one NDJSON protocol message.
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 1024 * 1024;

/// Maximum byte length for one raw NDJSON line including trailing CRLF.
pub const MAX_JSON_LINE_BYTES: usize = DEFAULT_MAX_MESSAGE_BYTES + 2;

/// Maximum byte length for Hermes Gateway session identifiers.
pub const MAX_IDENTIFIER_BYTES: usize = 512;

/// Default maximum number of sessions requested/projected per page.
pub const MAX_PAGE_LIMIT: usize = 500;

/// Event types emitted by Hermes TUI Gateway that require explicit user interaction.
pub const INTERACTION_EVENT_TYPES: &[&str] = &[
    "approval.request",
    "clarify.request",
    "sudo.request",
    "secret.request",
    "terminal.read.request",
];

/// Wire error code categories for Hermes TUI Gateway protocol and transport errors.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayFailureKind {
    Start,
    Pipe,
    Write,
    Timeout,
    InvalidJson,
    InvalidMessage,
    OutputLimit,
    Read,
    Exited,
    Rpc,
    Interaction,
    Cleanup,
}

impl GatewayFailureKind {
    /// Canonical wire error code string for this failure kind.
    pub const fn code(self) -> &'static str {
        match self {
            Self::Start => "hermes_gateway_process_start_failed",
            Self::Pipe => "hermes_gateway_process_pipe_failed",
            Self::Write => "hermes_gateway_protocol_write_failed",
            Self::Timeout => "hermes_gateway_protocol_timeout",
            Self::InvalidJson => "hermes_gateway_protocol_invalid_json",
            Self::InvalidMessage => "hermes_gateway_protocol_invalid_message",
            Self::OutputLimit => "hermes_gateway_protocol_output_limit",
            Self::Read => "hermes_gateway_protocol_read_failed",
            Self::Exited => "hermes_gateway_process_exited",
            Self::Rpc => "hermes_gateway_rpc_failed",
            Self::Interaction => "hermes_gateway_user_interaction_required",
            Self::Cleanup => "hermes_gateway_process_cleanup_failed",
        }
    }
}

/// Wire-level error produced while encoding, decoding, or parsing Hermes Gateway payloads.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayWireError {
    pub code: &'static str,
    pub message: &'static str,
    pub stage: &'static str,
}

impl GatewayWireError {
    /// Construct a wire error with a canonical code, static message, and stage.
    pub const fn new(code: &'static str, message: &'static str, stage: &'static str) -> Self {
        Self {
            code,
            message,
            stage,
        }
    }

    /// Convert this error into a terminal [`WireStep::Failed`] step.
    pub fn to_wire_step(&self) -> WireStep {
        WireStep::Failed {
            code: self.code.to_owned(),
            stage: self.stage.to_owned(),
            message: self.message.to_owned(),
        }
    }
}

impl fmt::Display for GatewayWireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.code)
    }
}

impl std::error::Error for GatewayWireError {}

/// Encode one JSON-RPC object as a bounded newline-delimited JSON frame.
pub fn encode_json_line(message: &Value) -> Result<Vec<u8>, GatewayWireError> {
    if !message.is_object() {
        return Err(GatewayWireError::new(
            GatewayFailureKind::InvalidMessage.code(),
            "Hermes Gateway messages must be JSON objects.",
            "protocol/write",
        ));
    }
    let mut bytes = serde_json::to_vec(message).map_err(|_| {
        GatewayWireError::new(
            GatewayFailureKind::InvalidJson.code(),
            "Hermes Gateway message could not be serialized as JSON.",
            "protocol/write",
        )
    })?;
    if bytes.len() > DEFAULT_MAX_MESSAGE_BYTES {
        return Err(GatewayWireError::new(
            GatewayFailureKind::OutputLimit.code(),
            "Hermes Gateway message exceeded the configured protocol limit.",
            "protocol/write",
        ));
    }
    bytes.push(b'\n');
    Ok(bytes)
}

/// Decode one bounded NDJSON line into a JSON object frame.
pub fn decode_json_line(line: &[u8]) -> Result<Value, GatewayWireError> {
    if line.len() > MAX_JSON_LINE_BYTES {
        return Err(GatewayWireError::new(
            GatewayFailureKind::OutputLimit.code(),
            "Hermes Gateway exceeded the configured protocol output limit.",
            "protocol/read",
        ));
    }
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() || line.contains(&b'\n') || line.contains(&b'\r') {
        return Err(GatewayWireError::new(
            GatewayFailureKind::InvalidJson.code(),
            "Hermes Gateway returned an invalid protocol line.",
            "protocol/read",
        ));
    }
    let value = serde_json::from_slice::<Value>(line).map_err(|_| {
        GatewayWireError::new(
            GatewayFailureKind::InvalidJson.code(),
            "Hermes Gateway returned malformed JSON.",
            "protocol/read",
        )
    })?;
    if !value.is_object() {
        return Err(GatewayWireError::new(
            GatewayFailureKind::InvalidMessage.code(),
            "Hermes Gateway returned a non-object protocol message.",
            "protocol/read",
        ));
    }
    Ok(value)
}

/// Build a JSON-RPC 2.0 request envelope.
pub fn jsonrpc_request(id: i64, method: &str, params: Value) -> Value {
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id,
        "method": method,
        "params": params,
    })
}

/// Build a JSON-RPC 2.0 result response envelope.
pub fn jsonrpc_result_response(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id,
        "result": result,
    })
}

/// Build a `session.create` JSON-RPC 2.0 request.
pub fn session_create_request(
    id: i64,
    cwd: &str,
    source: &str,
    model: Option<&str>,
    close_on_disconnect: bool,
) -> Value {
    let mut params = Map::from_iter([
        ("cwd".to_owned(), json!(cwd)),
        ("source".to_owned(), json!(source)),
        ("close_on_disconnect".to_owned(), json!(close_on_disconnect)),
    ]);
    if let Some(model) = model.map(str::trim).filter(|m| !m.is_empty()) {
        params.insert("model".to_owned(), json!(model));
    }
    jsonrpc_request(id, "session.create", Value::Object(params))
}

/// Build a `session.resume` JSON-RPC 2.0 request.
pub fn session_resume_request(
    id: i64,
    session_id: &str,
    source: &str,
    lazy: bool,
    close_on_disconnect: bool,
) -> Value {
    let mut params = Map::from_iter([
        ("session_id".to_owned(), json!(session_id)),
        ("source".to_owned(), json!(source)),
    ]);
    if lazy {
        params.insert("lazy".to_owned(), json!(true));
    }
    if close_on_disconnect {
        params.insert("close_on_disconnect".to_owned(), json!(true));
    }
    jsonrpc_request(id, "session.resume", Value::Object(params))
}

/// Build a `session.list` JSON-RPC 2.0 request.
pub fn session_list_request(id: i64, limit: usize) -> Value {
    jsonrpc_request(id, "session.list", json!({ "limit": limit }))
}

/// Build a `session.get` JSON-RPC 2.0 request.
pub fn session_get_request(id: i64, session_id: &str) -> Value {
    jsonrpc_request(id, "session.get", json!({ "session_id": session_id }))
}

/// Build a `session.messages` JSON-RPC 2.0 request.
pub fn session_messages_request(
    id: i64,
    session_id: &str,
    limit: Option<usize>,
    before: Option<&str>,
) -> Value {
    let mut params = Map::from_iter([("session_id".to_owned(), json!(session_id))]);
    if let Some(limit) = limit {
        params.insert("limit".to_owned(), json!(limit));
    }
    if let Some(before) = before.map(str::trim).filter(|b| !b.is_empty()) {
        params.insert("before".to_owned(), json!(before));
    }
    jsonrpc_request(id, "session.messages", Value::Object(params))
}

/// Build a `prompt.submit` JSON-RPC 2.0 request.
pub fn prompt_submit_request(id: i64, session_id: &str, text: &str) -> Value {
    jsonrpc_request(
        id,
        "prompt.submit",
        json!({
            "session_id": session_id,
            "text": text,
        }),
    )
}

/// Build a `session.close` JSON-RPC 2.0 request.
pub fn session_close_request(id: i64, session_id: &str) -> Value {
    jsonrpc_request(id, "session.close", json!({ "session_id": session_id }))
}

/// Build an `interaction.respond` JSON-RPC 2.0 request answering an interaction event.
pub fn interaction_response(id: i64, session_id: &str, request_id: &str, response: Value) -> Value {
    jsonrpc_request(
        id,
        "interaction.respond",
        json!({
            "session_id": session_id,
            "request_id": request_id,
            "response": response,
        }),
    )
}

/// Extract `/params/type` from a JSON-RPC 2.0 `method: "event"` notification.
pub fn event_type(message: &Value) -> Option<&str> {
    (message.get("jsonrpc").and_then(Value::as_str) == Some(JSON_RPC_VERSION)
        && message.get("method").and_then(Value::as_str) == Some("event"))
    .then(|| message.pointer("/params/type").and_then(Value::as_str))
    .flatten()
}

/// Extract a trimmed non-empty `/params/session_id` from a notification.
pub fn event_session_id(message: &Value) -> Option<&str> {
    message
        .pointer("/params/session_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
}

/// Extract `/params/payload` from a notification.
pub fn event_payload(message: &Value) -> Option<&Value> {
    message.pointer("/params/payload")
}

/// Whether `event` is one of Hermes Gateway's interactive user-input requests.
pub fn is_interaction_event(event: &str) -> bool {
    INTERACTION_EVENT_TYPES.contains(&event)
}

/// Classified Hermes TUI Gateway JSON-RPC 2.0 frame.
#[derive(Clone, Debug, PartialEq)]
pub enum GatewayFrame {
    /// Initial handshake notification `{method: "event", params: {type: "gateway.ready"}}`.
    GatewayReady,
    /// JSON-RPC 2.0 success response carrying `id` and `result`.
    Response { id: Value, result: Value },
    /// JSON-RPC 2.0 error response carrying `id` and error details.
    RpcError {
        id: Value,
        code: Option<i64>,
        message: Option<String>,
        data: Option<Value>,
    },
    /// Streamed `event` notification for a turn or session.
    Event(GatewayEvent),
}

/// Classified `method: "event"` payload from Hermes TUI Gateway.
#[derive(Clone, Debug, PartialEq)]
pub enum GatewayEvent {
    /// Streaming assistant text chunk (`message.delta`).
    MessageDelta {
        session_id: Option<String>,
        text: String,
    },
    /// Turn completion notification (`message.complete`).
    MessageComplete {
        session_id: Option<String>,
        text: Option<String>,
        status: Option<String>,
    },
    /// Asynchronous turn error notification (`error`).
    TurnError {
        session_id: Option<String>,
        code: Option<String>,
        message: Option<String>,
    },
    /// Interactive approval, clarification, sudo, secret, or terminal read request.
    InteractionRequest {
        session_id: Option<String>,
        kind: String,
        request_id: Option<String>,
        payload: Value,
    },
    /// Session metadata update (`session.info`).
    SessionInfo {
        session_id: Option<String>,
        model: Option<String>,
        payload: Value,
    },
    /// Tool execution lifecycle notification (`tool.start`, `tool.progress`, `tool.complete`).
    ToolEvent {
        session_id: Option<String>,
        kind: String,
        tool_name: String,
        tool_call_id: String,
        is_error: Option<bool>,
    },
    /// Any other recognized `event` notification preserving type and payload.
    Other {
        session_id: Option<String>,
        event_type: String,
        payload: Value,
    },
}

/// Classify one parsed JSON-RPC 2.0 message from Hermes TUI Gateway.
pub fn classify_frame(message: &Value) -> Result<GatewayFrame, GatewayWireError> {
    if message.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION) {
        return Err(GatewayWireError::new(
            GatewayFailureKind::InvalidMessage.code(),
            "Hermes Gateway returned a message without jsonrpc 2.0.",
            "protocol/read",
        ));
    }

    if let Some(id) = message.get("id").filter(|id| !id.is_null()) {
        if message.get("method").is_some() {
            return Err(GatewayWireError::new(
                GatewayFailureKind::InvalidMessage.code(),
                "Hermes Gateway returned a mixed request/response envelope.",
                "protocol/read",
            ));
        }
        let has_result = message.get("result").is_some();
        let has_error = message.get("error").is_some();
        if has_result == has_error {
            return Err(GatewayWireError::new(
                GatewayFailureKind::InvalidMessage.code(),
                "Hermes Gateway response must contain either result or error.",
                "protocol/read",
            ));
        }
        if let Some(error) = message.get("error") {
            let obj = error.as_object().ok_or_else(|| {
                GatewayWireError::new(
                    GatewayFailureKind::InvalidMessage.code(),
                    "Hermes Gateway response error must be an object.",
                    "protocol/read",
                )
            })?;
            return Ok(GatewayFrame::RpcError {
                id: id.clone(),
                code: obj.get("code").and_then(Value::as_i64),
                message: obj
                    .get("message")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                data: obj.get("data").cloned(),
            });
        }
        return Ok(GatewayFrame::Response {
            id: id.clone(),
            result: message.get("result").cloned().unwrap_or(Value::Null),
        });
    }

    let kind = event_type(message)
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .ok_or_else(|| {
            GatewayWireError::new(
                GatewayFailureKind::InvalidMessage.code(),
                "Hermes Gateway returned an unrecognized protocol frame.",
                "protocol/read",
            )
        })?;
    let session_id = event_session_id(message).map(str::to_owned);
    if kind == "gateway.ready" {
        if session_id.is_some() {
            return Err(GatewayWireError::new(
                GatewayFailureKind::InvalidMessage.code(),
                "Hermes Gateway ready notification must not carry a session_id.",
                "protocol/read",
            ));
        }
        return Ok(GatewayFrame::GatewayReady);
    }

    let payload = event_payload(message).cloned().unwrap_or(Value::Null);
    if is_interaction_event(kind) {
        let request_id = payload
            .get("request_id")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned);
        return Ok(GatewayFrame::Event(GatewayEvent::InteractionRequest {
            session_id,
            kind: kind.to_owned(),
            request_id,
            payload,
        }));
    }

    let event = match kind {
        "message.delta" => GatewayEvent::MessageDelta {
            session_id,
            text: payload
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
        },
        "message.complete" => GatewayEvent::MessageComplete {
            session_id,
            text: payload
                .get("text")
                .and_then(Value::as_str)
                .map(str::to_owned),
            status: payload
                .get("status")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        "error" => GatewayEvent::TurnError {
            session_id,
            code: payload
                .get("code")
                .and_then(Value::as_str)
                .map(str::to_owned),
            message: payload
                .get("message")
                .and_then(Value::as_str)
                .map(str::to_owned),
        },
        "session.info" => GatewayEvent::SessionInfo {
            session_id,
            model: payload
                .get("model")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned),
            payload,
        },
        "tool.start" | "tool.progress" | "tool.complete" => GatewayEvent::ToolEvent {
            session_id,
            kind: kind.to_owned(),
            tool_name: payload
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            tool_call_id: payload
                .get("tool_id")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            is_error: payload.get("is_error").and_then(Value::as_bool),
        },
        _ => GatewayEvent::Other {
            session_id,
            event_type: kind.to_owned(),
            payload,
        },
    };
    Ok(GatewayFrame::Event(event))
}

/// Dual-ID session binding returned by `session.create` or `session.resume`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct OpenedSession {
    pub live_session_id: String,
    pub durable_session_id: String,
    pub model: Option<String>,
}

/// Validate and extract the live + durable session binding from `session.create` or `session.resume`.
pub fn parse_open_response(
    requested_session_id: Option<&str>,
    result: &Value,
) -> Result<OpenedSession, GatewayWireError> {
    let requested = requested_session_id
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let live_session_id = bounded_identifier(result.get("session_id")).ok_or_else(|| {
        GatewayWireError::new(
            "hermes_gateway_live_session_id_missing",
            "Hermes Gateway returned an invalid conversation binding.",
            "session/open",
        )
    })?;
    let durable_session_id = match requested {
        None => bounded_identifier(result.get("stored_session_id")).ok_or_else(|| {
            GatewayWireError::new(
                "hermes_gateway_durable_session_id_missing",
                "Hermes Gateway returned an invalid conversation binding.",
                "session/open",
            )
        })?,
        Some(expected) => {
            let resumed =
                bounded_identifier(result.get("resumed").or_else(|| result.get("session_key")))
                    .ok_or_else(|| {
                        GatewayWireError::new(
                            "hermes_gateway_resume_identity_missing",
                            "Hermes Gateway returned an invalid conversation binding.",
                            "session/open",
                        )
                    })?;
            if resumed != expected {
                return Err(GatewayWireError::new(
                    "hermes_gateway_session_identity_mismatch",
                    "Hermes Gateway returned a different conversation than requested.",
                    "session/open",
                ));
            }
            resumed
        }
    };
    let model = result
        .pointer("/info/model")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    Ok(OpenedSession {
        live_session_id,
        durable_session_id,
        model,
    })
}

/// Validate `prompt.submit` response status (`"streaming"` or `"queued"`).
pub fn parse_prompt_submit_status(result: &Value) -> Result<&str, GatewayWireError> {
    let status = result
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if matches!(status, "streaming" | "queued") {
        Ok(status)
    } else {
        Err(GatewayWireError::new(
            "hermes_gateway_prompt_rejected",
            "Hermes Gateway rejected the prompt before acceptance.",
            "prompt/submit",
        ))
    }
}

/// Validate `session.close` response (`{"closed": true}`).
pub fn parse_session_close_result(result: &Value) -> Result<(), GatewayWireError> {
    if result.get("closed").and_then(Value::as_bool) == Some(true) {
        Ok(())
    } else {
        Err(GatewayWireError::new(
            "hermes_gateway_session_close_failed",
            "Hermes Gateway could not finalize the completed conversation safely.",
            "session/close",
        ))
    }
}

/// Pure lifecycle reducer for one Hermes TUI Gateway turn.
#[derive(Clone, Debug, Default)]
pub struct GatewayTurnReducer {
    pub output: String,
    pub model: Option<String>,
    pub steps: Vec<WireStep>,
    pub completed: bool,
    pub failed: Option<GatewayWireError>,
    reducer: WireStepReducer,
}

impl GatewayTurnReducer {
    /// Create a new turn reducer initialized with an optional session model.
    pub fn new(model: Option<String>) -> Self {
        Self {
            model,
            ..Self::default()
        }
    }

    /// Record prompt acceptance and advance lifecycle to `Accepted`.
    pub fn accept(&mut self) {
        self.steps.extend(self.reducer.advance(WireStage::Accepted));
    }

    /// Apply one classified [`GatewayEvent`] belonging to this turn.
    pub fn observe_event(&mut self, event: &GatewayEvent) -> Result<(), GatewayWireError> {
        match event {
            GatewayEvent::MessageDelta { text, .. } => {
                self.steps
                    .extend(self.reducer.advance(WireStage::Responding));
                self.output.push_str(text);
                Ok(())
            }
            GatewayEvent::MessageComplete { text, status, .. } => {
                if status.as_deref() == Some("error") {
                    let err = GatewayWireError::new(
                        GatewayFailureKind::Rpc.code(),
                        "Hermes Gateway could not complete the requested operation.",
                        "prompt/complete",
                    );
                    self.record_failure(&err);
                    return Err(err);
                }
                self.steps
                    .extend(self.reducer.advance(WireStage::Responding));
                if let Some(final_text) = text.as_deref().filter(|t| !t.is_empty()) {
                    self.output = final_text.to_owned();
                }
                self.steps.push(WireStep::Text {
                    unit_id: crate::REPLY_UNIT_ID.to_owned(),
                    text: self.output.clone(),
                });
                self.steps
                    .extend(self.reducer.advance(WireStage::Completed));
                self.completed = true;
                Ok(())
            }
            GatewayEvent::TurnError { message, .. } => {
                let err = GatewayWireError::new(
                    GatewayFailureKind::Rpc.code(),
                    "Hermes Gateway could not complete the requested operation.",
                    "protocol/rpc",
                );
                if let Some(step) = self.reducer.fail(
                    err.code,
                    err.stage,
                    message.as_deref().unwrap_or(err.message),
                ) {
                    self.steps.push(step);
                }
                self.failed = Some(err.clone());
                Err(err)
            }
            GatewayEvent::InteractionRequest { .. } => {
                let err = GatewayWireError::new(
                    GatewayFailureKind::Interaction.code(),
                    "Hermes Agent requires explicit user interaction before this turn can continue.",
                    "server/request",
                );
                self.record_failure(&err);
                Err(err)
            }
            GatewayEvent::SessionInfo { model, .. } => {
                if let Some(m) = model {
                    self.model = Some(m.clone());
                }
                Ok(())
            }
            GatewayEvent::ToolEvent { kind, .. } => {
                self.steps
                    .extend(self.reducer.advance(WireStage::Processing));
                self.steps.push(WireStep::Control {
                    method: kind.clone(),
                    summary: kind.clone(),
                });
                Ok(())
            }
            GatewayEvent::Other { .. } => Ok(()),
        }
    }

    fn record_failure(&mut self, err: &GatewayWireError) {
        if let Some(step) = self.reducer.fail(err.code, err.stage, err.message) {
            self.steps.push(step);
        }
        self.failed = Some(err.clone());
    }
}

/// Summary row parsed from a `session.list` gateway response.
#[derive(Clone, Debug, PartialEq)]
pub struct GatewaySessionSummary {
    pub id: String,
    pub title: String,
    pub started_at_unix: Option<f64>,
    pub message_count: usize,
}

/// Normalized user or assistant history message parsed from gateway session details.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayHistoryMessage {
    pub id: String,
    pub role: String,
    pub text: String,
}

/// Paginated slice of normalized history messages.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayMessagePage {
    pub messages: Vec<GatewayHistoryMessage>,
    pub total: usize,
    pub start: usize,
    pub end: usize,
    pub has_earlier: bool,
    pub next_before: Option<String>,
}

/// Session metadata and paginated message history parsed from `session.resume` or `session.get`.
#[derive(Clone, Debug, PartialEq)]
pub struct GatewaySessionDetail {
    pub session_id: String,
    pub title: String,
    pub cwd: Option<String>,
    pub started_at_unix: Option<f64>,
    pub page: GatewayMessagePage,
}

/// Parse a `session.list` result into bounded session summaries and a `has_more` flag.
pub fn parse_session_list(
    result: &Value,
    offset: usize,
    limit: usize,
) -> Result<(Vec<GatewaySessionSummary>, bool), GatewayWireError> {
    let rows = result
        .get("sessions")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            GatewayWireError::new(
                "hermes_gateway_session_list_invalid",
                "Hermes Gateway returned an invalid session list.",
                "history/list",
            )
        })?;
    let mut items = rows
        .iter()
        .skip(offset)
        .take(limit.saturating_add(1))
        .map(parse_session_summary)
        .collect::<Result<Vec<_>, _>>()?;
    let has_more = items.len() > limit;
    if has_more {
        items.truncate(limit);
    }
    Ok((items, has_more))
}

fn parse_session_summary(row: &Value) -> Result<GatewaySessionSummary, GatewayWireError> {
    let id = bounded_required_text(row.get("id"), MAX_IDENTIFIER_BYTES).ok_or_else(|| {
        GatewayWireError::new(
            "hermes_gateway_session_list_invalid",
            "Hermes Gateway session list entry is missing a valid id.",
            "history/list",
        )
    })?;
    let title = bounded_optional_text(row.get("title"), 240)
        .filter(|value| !value.is_empty())
        .or_else(|| bounded_optional_text(row.get("preview"), 240))
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Hermes conversation".to_owned());
    let started_at_unix = row
        .get("started_at")
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_i64().map(|integer| integer as f64))
        })
        .filter(|value| value.is_finite() && *value >= 0.0);
    let message_count = row
        .get("message_count")
        .and_then(Value::as_u64)
        .and_then(|value| usize::try_from(value).ok())
        .unwrap_or(0);
    Ok(GatewaySessionSummary {
        id,
        title,
        started_at_unix,
        message_count,
    })
}

/// Parse a `session.resume` or `session.get` detail payload and paginate its messages.
pub fn parse_session_detail_messages(
    requested_session_id: &str,
    result: &Value,
    message_before: Option<&str>,
    message_limit: usize,
) -> Result<GatewaySessionDetail, GatewayWireError> {
    if !(1..=100).contains(&message_limit) {
        return Err(GatewayWireError::new(
            "native_history_message_limit_invalid",
            "Message page limit must be between 1 and 100.",
            "history/detail",
        ));
    }
    let resumed = bounded_optional_text(
        result
            .get("resumed")
            .or_else(|| result.get("session_key"))
            .or_else(|| result.get("session_id")),
        MAX_IDENTIFIER_BYTES,
    )
    .ok_or_else(|| {
        GatewayWireError::new(
            "hermes_gateway_session_resume_invalid",
            "Hermes Gateway session detail response is missing a session identity.",
            "history/detail",
        )
    })?;
    if resumed != requested_session_id {
        return Err(GatewayWireError::new(
            "hermes_gateway_session_identity_mismatch",
            "Hermes Gateway returned a different session than requested.",
            "history/detail",
        ));
    }
    let page = parse_message_rows(result.get("messages"), message_before, message_limit)?;
    let cwd = bounded_optional_text(result.pointer("/info/cwd"), 4096)
        .filter(|value| value.starts_with('/'));
    let started_at_unix = result
        .get("started_at")
        .and_then(|value| {
            value
                .as_f64()
                .or_else(|| value.as_i64().map(|integer| integer as f64))
        })
        .filter(|value| value.is_finite() && *value >= 0.0);
    let title = bounded_optional_text(result.pointer("/info/title"), 240)
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| "Hermes conversation".to_owned());
    Ok(GatewaySessionDetail {
        session_id: requested_session_id.to_owned(),
        title,
        cwd,
        started_at_unix,
        page,
    })
}

/// Filter, index, and paginate raw gateway `messages` array entries.
pub fn parse_message_rows(
    value: Option<&Value>,
    message_before: Option<&str>,
    message_limit: usize,
) -> Result<GatewayMessagePage, GatewayWireError> {
    let rows = value.and_then(Value::as_array).ok_or_else(|| {
        GatewayWireError::new(
            "hermes_gateway_session_history_invalid",
            "Hermes Gateway returned invalid session messages.",
            "history/messages",
        )
    })?;
    let mut all_messages = Vec::new();
    for row in rows {
        let Some(role) = row.get("role").and_then(Value::as_str) else {
            continue;
        };
        let role = match role {
            "user" => "user",
            "assistant" => "assistant",
            _ => continue,
        };
        let Some(text) = row.get("text").and_then(Value::as_str) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let index = all_messages.len();
        all_messages.push(GatewayHistoryMessage {
            id: format!("remote-hermes-message-{index}"),
            role: role.to_owned(),
            text: text.to_owned(),
        });
    }
    let total = all_messages.len();
    let end = match message_before.map(str::trim).filter(|a| !a.is_empty()) {
        Some(anchor) => parse_message_index(anchor)
            .filter(|index| *index < total)
            .ok_or_else(|| {
                GatewayWireError::new(
                    "native_history_message_anchor_stale",
                    "Requested message pagination anchor is stale.",
                    "history/messages",
                )
            })?,
        None => total,
    };
    let start = end.saturating_sub(message_limit);
    let messages = all_messages
        .into_iter()
        .skip(start)
        .take(end - start)
        .collect();
    let has_earlier = start > 0;
    let next_before = has_earlier.then(|| format!("remote-hermes-message-{start}"));
    Ok(GatewayMessagePage {
        messages,
        total,
        start,
        end,
        has_earlier,
        next_before,
    })
}

fn parse_message_index(value: &str) -> Option<usize> {
    value
        .strip_prefix("remote-hermes-message-")
        .and_then(|index| index.parse().ok())
}

fn bounded_identifier(value: Option<&Value>) -> Option<String> {
    let value = value?.as_str()?;
    (!value.is_empty()
        && value.len() <= MAX_IDENTIFIER_BYTES
        && value.trim() == value
        && !value.bytes().any(|byte| byte.is_ascii_control()))
    .then(|| value.to_owned())
}

fn bounded_required_text(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let text = value?.as_str()?.trim();
    (!text.is_empty() && text.chars().count() <= max_chars).then(|| text.to_owned())
}

fn bounded_optional_text(value: Option<&Value>, max_chars: usize) -> Option<String> {
    let text = value?.as_str()?;
    Some(text.chars().take(max_chars).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn launch_args_and_request_builders_match_gateway_wire_format() {
        assert_eq!(LAUNCH_ARGS, ["tui", "--gateway"]);
        assert_eq!(RUNTIME_PROTOCOL, "hermes-tui-gateway-stdio-jsonrpc");

        let create = session_create_request(1, "/workspace", "desktop", Some("hermes-4"), true);
        assert_eq!(create["jsonrpc"], "2.0");
        assert_eq!(create["id"], 1);
        assert_eq!(create["method"], "session.create");
        assert_eq!(create["params"]["cwd"], "/workspace");
        assert_eq!(create["params"]["model"], "hermes-4");
        assert_eq!(create["params"]["close_on_disconnect"], true);

        let resume = session_resume_request(2, "durable-1", "desktop", true, false);
        assert_eq!(resume["method"], "session.resume");
        assert_eq!(resume["params"]["session_id"], "durable-1");
        assert_eq!(resume["params"]["lazy"], true);
        assert!(resume["params"].get("close_on_disconnect").is_none());

        let list = session_list_request(3, 50);
        assert_eq!(list["method"], "session.list");
        assert_eq!(list["params"]["limit"], 50);

        let get = session_get_request(4, "durable-1");
        assert_eq!(get["method"], "session.get");
        assert_eq!(get["params"]["session_id"], "durable-1");

        let msgs = session_messages_request(5, "durable-1", Some(25), Some("anchor-1"));
        assert_eq!(msgs["method"], "session.messages");
        assert_eq!(msgs["params"]["limit"], 25);
        assert_eq!(msgs["params"]["before"], "anchor-1");

        let submit = prompt_submit_request(6, "live-1", "hello");
        assert_eq!(submit["method"], "prompt.submit");
        assert_eq!(submit["params"]["session_id"], "live-1");
        assert_eq!(submit["params"]["text"], "hello");

        let close = session_close_request(7, "live-1");
        assert_eq!(close["method"], "session.close");
        assert_eq!(close["params"]["session_id"], "live-1");

        let respond = interaction_response(8, "live-1", "req-1", json!({"approved": true}));
        assert_eq!(respond["method"], "interaction.respond");
        assert_eq!(respond["params"]["request_id"], "req-1");
        assert_eq!(respond["params"]["response"]["approved"], true);
    }

    #[test]
    fn frame_classification_handles_gateway_ready_and_session_open() {
        let ready = decode_json_line(
            br#"{"jsonrpc":"2.0","method":"event","params":{"type":"gateway.ready"}}"#,
        )
        .unwrap();
        assert_eq!(classify_frame(&ready).unwrap(), GatewayFrame::GatewayReady);

        // gateway.ready carrying a session_id is invalid per protocol contract.
        let bad_ready = json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {"type": "gateway.ready", "session_id": "live-1"}
        });
        assert_eq!(
            classify_frame(&bad_ready).unwrap_err().code,
            GatewayFailureKind::InvalidMessage.code()
        );

        let created = parse_open_response(
            None,
            &json!({"session_id": "live-1", "stored_session_id": "durable-1", "info": {"model": "m1"}}),
        )
        .unwrap();
        assert_eq!(created.live_session_id, "live-1");
        assert_eq!(created.durable_session_id, "durable-1");
        assert_eq!(created.model.as_deref(), Some("m1"));

        let resumed = parse_open_response(
            Some("durable-1"),
            &json!({"session_id": "live-2", "resumed": "durable-1"}),
        )
        .unwrap();
        assert_eq!(resumed.live_session_id, "live-2");
        assert_eq!(resumed.durable_session_id, "durable-1");

        let mismatch = parse_open_response(
            Some("durable-1"),
            &json!({"session_id": "live-2", "resumed": "durable-2"}),
        )
        .unwrap_err();
        assert_eq!(mismatch.code, "hermes_gateway_session_identity_mismatch");
    }

    #[test]
    fn frame_classification_handles_streaming_deltas_completion_and_errors() {
        let mut turn = GatewayTurnReducer::default();
        turn.accept();

        let delta1 = classify_frame(&json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {"type": "message.delta", "session_id": "live-1", "payload": {"text": "hel"}}
        }))
        .unwrap();
        let GatewayFrame::Event(ev1) = delta1 else {
            panic!("expected event");
        };
        turn.observe_event(&ev1).unwrap();

        let delta2 = classify_frame(&json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {"type": "message.delta", "session_id": "live-1", "payload": {"text": "lo"}}
        }))
        .unwrap();
        let GatewayFrame::Event(ev2) = delta2 else {
            panic!("expected event");
        };
        turn.observe_event(&ev2).unwrap();

        let complete = classify_frame(&json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {"type": "message.complete", "session_id": "live-1", "payload": {"text": "hello", "status": "complete"}}
        }))
        .unwrap();
        let GatewayFrame::Event(ev3) = complete else {
            panic!("expected event");
        };
        turn.observe_event(&ev3).unwrap();
        assert!(turn.completed);
        assert_eq!(turn.output, "hello");
        assert!(turn.steps.contains(&WireStep::Text {
            unit_id: "hermes:reply".to_owned(),
            text: "hello".to_owned(),
        }));
        assert_eq!(
            turn.steps.last(),
            Some(&WireStep::Lifecycle(WireStage::Completed))
        );

        let rpc_err = classify_frame(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "error": {"code": -32000, "message": "boom"}
        }))
        .unwrap();
        assert!(matches!(
            rpc_err,
            GatewayFrame::RpcError {
                code: Some(-32000),
                message: Some(_),
                ..
            }
        ));

        let approval = classify_frame(&json!({
            "jsonrpc": "2.0",
            "method": "event",
            "params": {
                "type": "approval.request",
                "session_id": "live-1",
                "payload": {"request_id": "approval-1"}
            }
        }))
        .unwrap();
        assert!(matches!(
            approval,
            GatewayFrame::Event(GatewayEvent::InteractionRequest {
                request_id: Some(_),
                ..
            })
        ));
    }

    #[test]
    fn history_parsing_projects_session_list_and_paginates_messages() {
        let list_result = json!({
            "sessions": [
                {
                    "id": "durable-1",
                    "title": "Visible title",
                    "started_at": 1_700_000_000,
                    "message_count": 4
                },
                {
                    "id": "durable-2",
                    "preview": "Fallback preview",
                    "started_at": 1_700_000_100,
                    "message_count": 2
                }
            ]
        });
        let (summaries, has_more) = parse_session_list(&list_result, 0, 1).unwrap();
        assert!(has_more);
        assert_eq!(summaries.len(), 1);
        assert_eq!(summaries[0].id, "durable-1");
        assert_eq!(summaries[0].title, "Visible title");
        assert_eq!(summaries[0].message_count, 4);

        let detail_result = json!({
            "resumed": "durable-1",
            "started_at": 1_700_000_000,
            "info": {"cwd": "/workspace", "title": "Session Title"},
            "messages": [
                {"role": "system", "text": "hidden"},
                {"role": "user", "text": "q1"},
                {"role": "tool", "text": "ignored"},
                {"role": "assistant", "text": "a1"},
                {"role": "user", "text": "q2"},
                {"role": "assistant", "text": "a2"}
            ]
        });
        let newest = parse_session_detail_messages("durable-1", &detail_result, None, 2).unwrap();
        assert_eq!(newest.cwd.as_deref(), Some("/workspace"));
        assert_eq!(newest.title, "Session Title");
        assert_eq!(newest.page.total, 4);
        assert_eq!(newest.page.start, 2);
        assert_eq!(newest.page.end, 4);
        assert!(newest.page.has_earlier);
        assert_eq!(
            newest.page.next_before.as_deref(),
            Some("remote-hermes-message-2")
        );
        assert_eq!(newest.page.messages[0].text, "q2");
        assert_eq!(newest.page.messages[1].text, "a2");

        let earlier = parse_session_detail_messages(
            "durable-1",
            &detail_result,
            newest.page.next_before.as_deref(),
            2,
        )
        .unwrap();
        assert_eq!(earlier.page.start, 0);
        assert!(!earlier.page.has_earlier);
        assert_eq!(earlier.page.messages[0].text, "q1");

        let mismatch =
            parse_session_detail_messages("other", &detail_result, None, 10).unwrap_err();
        assert_eq!(mismatch.code, "hermes_gateway_session_identity_mismatch");
    }
}
