//! Pure `serde_json` ACP v1 wire encoding, request builders, and validation
//! primitives used by the OpenClaw Gateway ACP state machine.

use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::fmt;
use std::path::Path;

pub const JSON_RPC_VERSION: &str = "2.0";
pub const PROTOCOL_VERSION: u16 = 1;
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 1024 * 1024;
pub const MAX_JSON_LINE_BYTES: usize = DEFAULT_MAX_MESSAGE_BYTES + 2;
pub const MAX_ADDITIONAL_DIRECTORIES: usize = 64;
pub const MAX_MCP_SERVERS: usize = 32;

pub const INITIALIZE_METHOD: &str = "initialize";
pub const SESSION_NEW_METHOD: &str = "session/new";
pub const SESSION_LOAD_METHOD: &str = "session/load";
pub const SESSION_RESUME_METHOD: &str = "session/resume";
pub const SESSION_PROMPT_METHOD: &str = "session/prompt";
pub const SESSION_UPDATE_METHOD: &str = "session/update";
pub const SESSION_SET_MODE_METHOD: &str = "session/set_mode";

const MAX_ID_BYTES: usize = 128;
const MAX_IMPLEMENTATION_NAME_BYTES: usize = 128;
const MAX_IMPLEMENTATION_TITLE_BYTES: usize = 256;
const MAX_IMPLEMENTATION_VERSION_BYTES: usize = 128;
const MAX_SESSION_ID_BYTES: usize = 1024;
const MAX_DISPLAY_TEXT_BYTES: usize = 8192;
const MAX_MCP_SERVER_NAME_BYTES: usize = 256;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AcpError {
    RequestIdInvalid,
    ImplementationInvalid,
    WorkingDirectoryInvalid,
    AdditionalDirectoryInvalid,
    AdditionalDirectoryLimitExceeded,
    McpServerInvalid,
    McpServerLimitExceeded,
    SessionIdInvalid,
    PromptInvalid,
    MessageTooLarge,
    JsonLineInvalid,
    ResponseEnvelopeInvalid,
    NotificationEnvelopeInvalid,
    NotificationMethodInvalid,
    JsonRpcVersionInvalid,
    ResponseIdInvalid,
    ResponseIdMismatch,
    ResponseOutcomeInvalid,
    RemoteError { code: i64 },
    ResultInvalid,
    ProtocolVersionInvalid,
    UnsupportedProtocolVersion { received: u16 },
    CapabilityInvalid,
    SessionResponseInvalid,
    SessionUpdateInvalid,
    SessionMismatch,
    PromptResponseInvalid,
    StopReasonInvalid,
}

impl AcpError {
    pub const fn code(&self) -> &'static str {
        match self {
            Self::RequestIdInvalid => "acp_request_id_invalid",
            Self::ImplementationInvalid => "acp_implementation_invalid",
            Self::WorkingDirectoryInvalid => "acp_working_directory_invalid",
            Self::AdditionalDirectoryInvalid => "acp_additional_directory_invalid",
            Self::AdditionalDirectoryLimitExceeded => "acp_additional_directory_limit_exceeded",
            Self::McpServerInvalid => "acp_mcp_server_invalid",
            Self::McpServerLimitExceeded => "acp_mcp_server_limit_exceeded",
            Self::SessionIdInvalid => "acp_session_id_invalid",
            Self::PromptInvalid => "acp_prompt_invalid",
            Self::MessageTooLarge => "acp_message_too_large",
            Self::JsonLineInvalid => "acp_json_line_invalid",
            Self::ResponseEnvelopeInvalid => "acp_response_envelope_invalid",
            Self::NotificationEnvelopeInvalid => "acp_notification_envelope_invalid",
            Self::NotificationMethodInvalid => "acp_notification_method_invalid",
            Self::JsonRpcVersionInvalid => "acp_jsonrpc_version_invalid",
            Self::ResponseIdInvalid => "acp_response_id_invalid",
            Self::ResponseIdMismatch => "acp_response_id_mismatch",
            Self::ResponseOutcomeInvalid => "acp_response_outcome_invalid",
            Self::RemoteError { .. } => "acp_remote_error",
            Self::ResultInvalid => "acp_result_invalid",
            Self::ProtocolVersionInvalid => "acp_protocol_version_invalid",
            Self::UnsupportedProtocolVersion { .. } => "acp_protocol_version_unsupported",
            Self::CapabilityInvalid => "acp_capability_invalid",
            Self::SessionResponseInvalid => "acp_session_response_invalid",
            Self::SessionUpdateInvalid => "acp_session_update_invalid",
            Self::SessionMismatch => "acp_session_mismatch",
            Self::PromptResponseInvalid => "acp_prompt_response_invalid",
            Self::StopReasonInvalid => "acp_stop_reason_invalid",
        }
    }

    pub const fn is_remote_error(&self) -> bool {
        matches!(self, Self::RemoteError { .. })
    }
}

impl fmt::Display for AcpError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.code())
    }
}

impl std::error::Error for AcpError {}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub enum AcpRequestId {
    Number(i64),
    Text(String),
}

impl AcpRequestId {
    fn validate(&self) -> Result<(), AcpError> {
        if let Self::Text(value) = self {
            normalized_text(value, MAX_ID_BYTES, AcpError::RequestIdInvalid)?;
        }
        Ok(())
    }

    fn from_value(value: &Value) -> Result<Self, AcpError> {
        match value {
            Value::Number(value) => value
                .as_i64()
                .map(Self::Number)
                .ok_or(AcpError::RequestIdInvalid),
            Value::String(value) => {
                let id = Self::Text(value.clone());
                id.validate()?;
                Ok(id)
            }
            _ => Err(AcpError::RequestIdInvalid),
        }
    }

    fn to_value(&self) -> Value {
        match self {
            Self::Number(value) => Value::from(*value),
            Self::Text(value) => Value::String(value.clone()),
        }
    }
}

impl From<i64> for AcpRequestId {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<String> for AcpRequestId {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for AcpRequestId {
    fn from(value: &str) -> Self {
        Self::Text(value.to_owned())
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcpImplementation {
    name: String,
    title: Option<String>,
    version: String,
}

impl AcpImplementation {
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            title: None,
            version: version.into(),
        }
    }

    pub fn title(mut self, title: impl Into<String>) -> Self {
        self.title = Some(title.into());
        self
    }

    fn to_value(&self) -> Result<Value, AcpError> {
        normalized_text(
            &self.name,
            MAX_IMPLEMENTATION_NAME_BYTES,
            AcpError::ImplementationInvalid,
        )?;
        normalized_text(
            &self.version,
            MAX_IMPLEMENTATION_VERSION_BYTES,
            AcpError::ImplementationInvalid,
        )?;
        if let Some(title) = &self.title {
            normalized_text(
                title,
                MAX_IMPLEMENTATION_TITLE_BYTES,
                AcpError::ImplementationInvalid,
            )?;
        }
        let mut value = Map::new();
        value.insert("name".into(), Value::String(self.name.clone()));
        if let Some(title) = &self.title {
            value.insert("title".into(), Value::String(title.clone()));
        }
        value.insert("version".into(), Value::String(self.version.clone()));
        Ok(Value::Object(value))
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct AcpClientCapabilities {
    pub read_text_file: bool,
    pub write_text_file: bool,
    pub terminal: bool,
}

impl AcpClientCapabilities {
    fn to_value(self) -> Value {
        json!({
            "fs": {
                "readTextFile": self.read_text_file,
                "writeTextFile": self.write_text_file
            },
            "terminal": self.terminal
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcpSessionMethod<'a> {
    New,
    Load(&'a str),
    Resume(&'a str),
}

impl AcpSessionMethod<'_> {
    pub const fn method_name(&self) -> &'static str {
        match self {
            Self::New => SESSION_NEW_METHOD,
            Self::Load(_) => SESSION_LOAD_METHOD,
            Self::Resume(_) => SESSION_RESUME_METHOD,
        }
    }

    fn requested_session_id(&self) -> Option<&str> {
        match self {
            Self::New => None,
            Self::Load(session_id) | Self::Resume(session_id) => Some(session_id),
        }
    }
}

#[derive(Clone, Debug)]
pub struct AcpSessionOptions<'a> {
    cwd: &'a Path,
    additional_directories: &'a [std::path::PathBuf],
    mcp_servers: &'a [Value],
    meta: Option<Map<String, Value>>,
}

impl<'a> AcpSessionOptions<'a> {
    pub fn new(cwd: &'a Path) -> Self {
        Self {
            cwd,
            additional_directories: &[],
            mcp_servers: &[],
            meta: None,
        }
    }

    pub fn mcp_servers(mut self, servers: &'a [Value]) -> Self {
        self.mcp_servers = servers;
        self
    }

    pub fn meta(mut self, meta: Map<String, Value>) -> Self {
        self.meta = Some(meta);
        self
    }
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct AcpAgentCapabilities {
    pub load_session: bool,
    pub resume_session: bool,
    pub close_session: bool,
    pub list_sessions: bool,
    pub delete_session: bool,
    pub additional_directories: bool,
    pub image_prompts: bool,
    pub audio_prompts: bool,
    pub embedded_context: bool,
    pub mcp_http: bool,
    pub mcp_sse: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AcpInitializeResponse {
    pub protocol_version: u16,
    pub capabilities: AcpAgentCapabilities,
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcpSessionResponse {
    pub session_id: Option<String>,
    pub modes: Option<Value>,
    pub config_options: Vec<Value>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcpStopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
}

impl AcpStopReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::EndTurn => "end_turn",
            Self::MaxTokens => "max_tokens",
            Self::MaxTurnRequests => "max_turn_requests",
            Self::Refusal => "refusal",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcpPromptResponse {
    pub stop_reason: AcpStopReason,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcpSessionUpdateKind {
    UserMessageChunk,
    AgentMessageChunk,
    AgentThoughtChunk,
    ToolCall,
    ToolCallUpdate,
    Plan,
    AvailableCommandsUpdate,
    CurrentModeUpdate,
    ConfigOptionUpdate,
    SessionInfoUpdate,
    UsageUpdate,
}

impl AcpSessionUpdateKind {
    pub const fn processing_evidence_kind(self) -> Option<&'static str> {
        match self {
            Self::AgentThoughtChunk => Some("reasoning"),
            Self::ToolCall | Self::ToolCallUpdate => Some("tool"),
            Self::Plan => Some("plan"),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AcpSessionUpdate {
    pub session_id: String,
    pub kind: AcpSessionUpdateKind,
    update: Value,
}

impl AcpSessionUpdate {
    pub const fn kind(&self) -> AcpSessionUpdateKind {
        self.kind
    }

    pub fn payload(&self) -> &Value {
        &self.update
    }

    pub fn agent_message_text(&self) -> Option<&str> {
        (self.kind == AcpSessionUpdateKind::AgentMessageChunk)
            .then(|| self.update.pointer("/content/text").and_then(Value::as_str))
            .flatten()
    }

    pub fn current_mode_id(&self) -> Option<&str> {
        (self.kind == AcpSessionUpdateKind::CurrentModeUpdate)
            .then(|| self.update.get("currentModeId").and_then(Value::as_str))
            .flatten()
    }
}

pub fn encode_json_line(message: &Value) -> Result<Vec<u8>, AcpError> {
    if !message.is_object() {
        return Err(AcpError::JsonLineInvalid);
    }
    ensure_message_limit(message)?;
    let mut bytes = serde_json::to_vec(message).map_err(|_| AcpError::JsonLineInvalid)?;
    bytes.push(b'\n');
    Ok(bytes)
}

pub fn decode_json_line(line: &[u8]) -> Result<Value, AcpError> {
    if line.len() > MAX_JSON_LINE_BYTES {
        return Err(AcpError::MessageTooLarge);
    }
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    if line.is_empty() || line.contains(&b'\n') || line.contains(&b'\r') {
        return Err(AcpError::JsonLineInvalid);
    }
    let message = serde_json::from_slice::<Value>(line).map_err(|_| AcpError::JsonLineInvalid)?;
    if !message.is_object() {
        return Err(AcpError::JsonLineInvalid);
    }
    ensure_message_limit(&message)?;
    Ok(message)
}

pub fn initialize_request(
    id: impl Into<AcpRequestId>,
    client: &AcpImplementation,
    capabilities: AcpClientCapabilities,
) -> Result<Value, AcpError> {
    let params = json!({
        "protocolVersion": PROTOCOL_VERSION,
        "clientCapabilities": capabilities.to_value(),
        "clientInfo": client.to_value()?
    });
    request_envelope(id.into(), INITIALIZE_METHOD, params)
}

pub fn session_request(
    id: impl Into<AcpRequestId>,
    method: AcpSessionMethod<'_>,
    options: AcpSessionOptions<'_>,
) -> Result<Value, AcpError> {
    let cwd = absolute_path_text(options.cwd, AcpError::WorkingDirectoryInvalid)?;
    if options.additional_directories.len() > MAX_ADDITIONAL_DIRECTORIES {
        return Err(AcpError::AdditionalDirectoryLimitExceeded);
    }
    let mut seen_directories = HashSet::with_capacity(options.additional_directories.len());
    let mut additional_directories = Vec::with_capacity(options.additional_directories.len());
    for directory in options.additional_directories {
        let path = absolute_path_text(directory, AcpError::AdditionalDirectoryInvalid)?;
        if !seen_directories.insert(path.clone()) {
            return Err(AcpError::AdditionalDirectoryInvalid);
        }
        additional_directories.push(Value::String(path));
    }
    validate_mcp_servers(options.mcp_servers)?;

    let mut params = Map::new();
    params.insert("cwd".into(), Value::String(cwd));
    if !additional_directories.is_empty() {
        params.insert(
            "additionalDirectories".into(),
            Value::Array(additional_directories),
        );
    }
    params.insert(
        "mcpServers".into(),
        Value::Array(options.mcp_servers.to_vec()),
    );
    if let Some(session_id) = method.requested_session_id() {
        params.insert(
            "sessionId".into(),
            Value::String(validated_session_id(session_id)?.to_owned()),
        );
    }
    if let Some(meta) = options.meta {
        params.insert("_meta".into(), Value::Object(meta));
    }
    request_envelope(id.into(), method.method_name(), Value::Object(params))
}

pub fn text_prompt_request(
    id: impl Into<AcpRequestId>,
    session_id: &str,
    prompt: &str,
) -> Result<Value, AcpError> {
    if prompt.is_empty() {
        return Err(AcpError::PromptInvalid);
    }
    let params = json!({
        "sessionId": validated_session_id(session_id)?,
        "prompt": [{"type": "text", "text": prompt}]
    });
    request_envelope(id.into(), SESSION_PROMPT_METHOD, params)
}

pub fn validate_initialize_response(
    message: &Value,
    expected_id: impl Into<AcpRequestId>,
) -> Result<AcpInitializeResponse, AcpError> {
    let result = validated_result(message, expected_id.into())?
        .as_object()
        .ok_or(AcpError::ResultInvalid)?;
    let protocol_version = result
        .get("protocolVersion")
        .and_then(Value::as_u64)
        .and_then(|version| u16::try_from(version).ok())
        .ok_or(AcpError::ProtocolVersionInvalid)?;
    if protocol_version != PROTOCOL_VERSION {
        return Err(AcpError::UnsupportedProtocolVersion {
            received: protocol_version,
        });
    }
    if result
        .get("authMethods")
        .is_some_and(|auth_methods| !auth_methods.is_array())
    {
        return Err(AcpError::CapabilityInvalid);
    }
    if let Some(agent_info) = result.get("agentInfo").filter(|info| !info.is_null()) {
        validate_implementation_value(agent_info)?;
    }

    let empty_capabilities = Map::new();
    let capabilities =
        optional_object(result.get("agentCapabilities"), AcpError::CapabilityInvalid)?
            .unwrap_or(&empty_capabilities);
    let empty_session_capabilities = Map::new();
    let session_capabilities = optional_object(
        capabilities.get("sessionCapabilities"),
        AcpError::CapabilityInvalid,
    )?
    .unwrap_or(&empty_session_capabilities);
    let empty_prompt_capabilities = Map::new();
    let prompt_capabilities = optional_object(
        capabilities.get("promptCapabilities"),
        AcpError::CapabilityInvalid,
    )?
    .unwrap_or(&empty_prompt_capabilities);
    let empty_mcp_capabilities = Map::new();
    let mcp_capabilities = optional_object(
        capabilities.get("mcpCapabilities"),
        AcpError::CapabilityInvalid,
    )?
    .unwrap_or(&empty_mcp_capabilities);

    Ok(AcpInitializeResponse {
        protocol_version,
        capabilities: AcpAgentCapabilities {
            load_session: optional_bool(capabilities, "loadSession")?,
            resume_session: capability_marker(session_capabilities, "resume")?,
            close_session: capability_marker(session_capabilities, "close")?,
            list_sessions: capability_marker(session_capabilities, "list")?,
            delete_session: capability_marker(session_capabilities, "delete")?,
            additional_directories: capability_marker(
                session_capabilities,
                "additionalDirectories",
            )?,
            image_prompts: optional_bool(prompt_capabilities, "image")?,
            audio_prompts: optional_bool(prompt_capabilities, "audio")?,
            embedded_context: optional_bool(prompt_capabilities, "embeddedContext")?,
            mcp_http: optional_bool(mcp_capabilities, "http")?,
            mcp_sse: optional_bool(mcp_capabilities, "sse")?,
        },
    })
}

pub fn validate_session_response(
    message: &Value,
    expected_id: impl Into<AcpRequestId>,
    method: AcpSessionMethod<'_>,
) -> Result<AcpSessionResponse, AcpError> {
    let result = validated_result(message, expected_id.into())?;
    match method {
        AcpSessionMethod::Load(requested) => {
            validated_session_id(requested)?;
            if result.is_null() {
                return Ok(AcpSessionResponse {
                    session_id: None,
                    modes: None,
                    config_options: Vec::new(),
                });
            }
        }
        AcpSessionMethod::Resume(requested) => {
            validated_session_id(requested)?;
        }
        AcpSessionMethod::New => {}
    }
    let result = result.as_object().ok_or(AcpError::SessionResponseInvalid)?;
    let session_id = result
        .get("sessionId")
        .map(|value| {
            value
                .as_str()
                .ok_or(AcpError::SessionResponseInvalid)
                .and_then(validated_session_id)
                .map(str::to_owned)
        })
        .transpose()?;
    if matches!(method, AcpSessionMethod::New) && session_id.is_none() {
        return Err(AcpError::SessionResponseInvalid);
    }
    let modes = match result.get("modes") {
        None | Some(Value::Null) => None,
        Some(value @ Value::Object(_)) => {
            validate_session_modes(value)?;
            Some(value.clone())
        }
        Some(_) => return Err(AcpError::SessionResponseInvalid),
    };
    let config_options = match result.get("configOptions") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::Array(options)) => {
            validate_config_options(options, AcpError::SessionResponseInvalid)?;
            options.clone()
        }
        Some(_) => return Err(AcpError::SessionResponseInvalid),
    };
    Ok(AcpSessionResponse {
        session_id,
        modes,
        config_options,
    })
}

pub fn validate_prompt_response(
    message: &Value,
    expected_id: impl Into<AcpRequestId>,
) -> Result<AcpPromptResponse, AcpError> {
    let result = validated_result(message, expected_id.into())?
        .as_object()
        .ok_or(AcpError::ResultInvalid)?;
    let stop_reason = match result.get("stopReason").and_then(Value::as_str) {
        Some("end_turn") => AcpStopReason::EndTurn,
        Some("max_tokens") => AcpStopReason::MaxTokens,
        Some("max_turn_requests") => AcpStopReason::MaxTurnRequests,
        Some("refusal") => AcpStopReason::Refusal,
        Some("cancelled") => AcpStopReason::Cancelled,
        Some(_) => return Err(AcpError::StopReasonInvalid),
        None => return Err(AcpError::PromptResponseInvalid),
    };
    Ok(AcpPromptResponse { stop_reason })
}

pub fn validate_session_update(
    message: &Value,
    expected_session_id: Option<&str>,
) -> Result<AcpSessionUpdate, AcpError> {
    ensure_message_limit(message)?;
    let envelope = message
        .as_object()
        .ok_or(AcpError::NotificationEnvelopeInvalid)?;
    if !envelope
        .keys()
        .all(|key| matches!(key.as_str(), "jsonrpc" | "method" | "params"))
    {
        return Err(AcpError::NotificationEnvelopeInvalid);
    }
    if envelope.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION) {
        return Err(AcpError::JsonRpcVersionInvalid);
    }
    if envelope.get("method").and_then(Value::as_str) != Some(SESSION_UPDATE_METHOD) {
        return Err(AcpError::NotificationMethodInvalid);
    }
    let params = envelope
        .get("params")
        .and_then(Value::as_object)
        .ok_or(AcpError::SessionUpdateInvalid)?;
    if !params
        .keys()
        .all(|key| matches!(key.as_str(), "sessionId" | "update" | "_meta"))
    {
        return Err(AcpError::SessionUpdateInvalid);
    }
    validate_optional_meta(params.get("_meta"), AcpError::SessionUpdateInvalid)?;
    let session_id = params
        .get("sessionId")
        .and_then(Value::as_str)
        .ok_or(AcpError::SessionUpdateInvalid)
        .and_then(validated_session_id)?;
    if let Some(expected_session_id) = expected_session_id {
        validated_session_id(expected_session_id)?;
        if session_id != expected_session_id {
            return Err(AcpError::SessionMismatch);
        }
    }
    let update = params
        .get("update")
        .and_then(Value::as_object)
        .ok_or(AcpError::SessionUpdateInvalid)?;
    let kind = match update.get("sessionUpdate").and_then(Value::as_str) {
        Some("user_message_chunk") => AcpSessionUpdateKind::UserMessageChunk,
        Some("agent_message_chunk") => AcpSessionUpdateKind::AgentMessageChunk,
        Some("agent_thought_chunk") => AcpSessionUpdateKind::AgentThoughtChunk,
        Some("tool_call") => AcpSessionUpdateKind::ToolCall,
        Some("tool_call_update") => AcpSessionUpdateKind::ToolCallUpdate,
        Some("plan") => AcpSessionUpdateKind::Plan,
        Some("available_commands_update") => AcpSessionUpdateKind::AvailableCommandsUpdate,
        Some("current_mode_update") => AcpSessionUpdateKind::CurrentModeUpdate,
        Some("config_option_update") => AcpSessionUpdateKind::ConfigOptionUpdate,
        Some("session_info_update") => AcpSessionUpdateKind::SessionInfoUpdate,
        Some("usage_update") => AcpSessionUpdateKind::UsageUpdate,
        _ => return Err(AcpError::SessionUpdateInvalid),
    };
    validate_optional_meta(update.get("_meta"), AcpError::SessionUpdateInvalid)?;
    match kind {
        AcpSessionUpdateKind::UserMessageChunk
        | AcpSessionUpdateKind::AgentMessageChunk
        | AcpSessionUpdateKind::AgentThoughtChunk => validate_content_block(
            update
                .get("content")
                .ok_or(AcpError::SessionUpdateInvalid)?,
        )?,
        AcpSessionUpdateKind::ToolCall => validate_tool_call(update, true)?,
        AcpSessionUpdateKind::ToolCallUpdate => validate_tool_call(update, false)?,
        AcpSessionUpdateKind::Plan => validate_plan_update(update)?,
        AcpSessionUpdateKind::AvailableCommandsUpdate => {
            validate_available_commands_update(update)?;
        }
        AcpSessionUpdateKind::CurrentModeUpdate => {
            validate_required_text(update, "currentModeId", AcpError::SessionUpdateInvalid)?;
        }
        AcpSessionUpdateKind::ConfigOptionUpdate => {
            let options = update
                .get("configOptions")
                .and_then(Value::as_array)
                .ok_or(AcpError::SessionUpdateInvalid)?;
            validate_config_options(options, AcpError::SessionUpdateInvalid)?;
        }
        AcpSessionUpdateKind::SessionInfoUpdate => validate_session_info_update(update)?,
        AcpSessionUpdateKind::UsageUpdate => validate_usage_update(update)?,
    }
    Ok(AcpSessionUpdate {
        session_id: session_id.to_owned(),
        kind,
        update: Value::Object(update.clone()),
    })
}

fn request_envelope(
    id: AcpRequestId,
    method: &'static str,
    params: Value,
) -> Result<Value, AcpError> {
    id.validate()?;
    let message = json!({
        "jsonrpc": JSON_RPC_VERSION,
        "id": id.to_value(),
        "method": method,
        "params": params
    });
    ensure_message_limit(&message)?;
    Ok(message)
}

fn validated_result(message: &Value, expected_id: AcpRequestId) -> Result<&Value, AcpError> {
    expected_id.validate()?;
    ensure_message_limit(message)?;
    let envelope = message
        .as_object()
        .ok_or(AcpError::ResponseEnvelopeInvalid)?;
    if !envelope
        .keys()
        .all(|key| matches!(key.as_str(), "jsonrpc" | "id" | "result" | "error"))
    {
        return Err(AcpError::ResponseEnvelopeInvalid);
    }
    if envelope.get("jsonrpc").and_then(Value::as_str) != Some(JSON_RPC_VERSION) {
        return Err(AcpError::JsonRpcVersionInvalid);
    }
    let response_id = envelope
        .get("id")
        .ok_or(AcpError::ResponseIdInvalid)
        .and_then(AcpRequestId::from_value)?;
    if response_id != expected_id {
        return Err(AcpError::ResponseIdMismatch);
    }
    let has_result = envelope.contains_key("result");
    let has_error = envelope.contains_key("error");
    if has_result == has_error {
        return Err(AcpError::ResponseOutcomeInvalid);
    }
    if let Some(error) = envelope.get("error") {
        let error = error.as_object().ok_or(AcpError::ResponseOutcomeInvalid)?;
        if !error
            .keys()
            .all(|key| matches!(key.as_str(), "code" | "message" | "data"))
        {
            return Err(AcpError::ResponseOutcomeInvalid);
        }
        let code = error
            .get("code")
            .and_then(Value::as_i64)
            .ok_or(AcpError::ResponseOutcomeInvalid)?;
        let message = error
            .get("message")
            .and_then(Value::as_str)
            .ok_or(AcpError::ResponseOutcomeInvalid)?;
        normalized_text(
            message,
            DEFAULT_MAX_MESSAGE_BYTES,
            AcpError::ResponseOutcomeInvalid,
        )?;
        return Err(AcpError::RemoteError { code });
    }
    envelope.get("result").ok_or(AcpError::ResultInvalid)
}

fn validate_mcp_servers(servers: &[Value]) -> Result<(), AcpError> {
    if servers.len() > MAX_MCP_SERVERS {
        return Err(AcpError::McpServerLimitExceeded);
    }
    let mut names = HashSet::with_capacity(servers.len());
    for server in servers {
        let server_object = server.as_object().ok_or(AcpError::McpServerInvalid)?;
        let name = server_object
            .get("name")
            .and_then(Value::as_str)
            .ok_or(AcpError::McpServerInvalid)?;
        normalized_text(name, MAX_MCP_SERVER_NAME_BYTES, AcpError::McpServerInvalid)?;
        if !names.insert(name) {
            return Err(AcpError::McpServerInvalid);
        }
        if server_object
            .get("type")
            .is_some_and(|kind| !matches!(kind.as_str(), Some("http" | "sse")))
        {
            return Err(AcpError::McpServerInvalid);
        }
    }
    Ok(())
}

fn absolute_path_text(path: &Path, error: AcpError) -> Result<String, AcpError> {
    let text = path.to_str().ok_or_else(|| error.clone())?;
    if text.starts_with('/') || Path::new(text).is_absolute() {
        normalized_text(text, DEFAULT_MAX_MESSAGE_BYTES, error)?;
        Ok(text.to_owned())
    } else {
        Err(error)
    }
}

fn validated_session_id(session_id: &str) -> Result<&str, AcpError> {
    normalized_text(session_id, MAX_SESSION_ID_BYTES, AcpError::SessionIdInvalid)?;
    Ok(session_id)
}

fn normalized_text(value: &str, max_bytes: usize, error: AcpError) -> Result<(), AcpError> {
    if value.is_empty() || value.len() > max_bytes || value.trim() != value {
        return Err(error);
    }
    Ok(())
}

fn ensure_message_limit(message: &Value) -> Result<(), AcpError> {
    let bytes = serde_json::to_vec(message).map_err(|_| AcpError::ResponseEnvelopeInvalid)?;
    if bytes.len() > DEFAULT_MAX_MESSAGE_BYTES {
        return Err(AcpError::MessageTooLarge);
    }
    Ok(())
}

fn validate_optional_meta(value: Option<&Value>, error: AcpError) -> Result<(), AcpError> {
    match value {
        None | Some(Value::Null) | Some(Value::Object(_)) => Ok(()),
        Some(_) => Err(error),
    }
}

fn optional_object(
    value: Option<&Value>,
    error: AcpError,
) -> Result<Option<&Map<String, Value>>, AcpError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Object(value)) => Ok(Some(value)),
        Some(_) => Err(error),
    }
}

fn optional_bool(object: &Map<String, Value>, key: &str) -> Result<bool, AcpError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(value)) => Ok(*value),
        Some(_) => Err(AcpError::CapabilityInvalid),
    }
}

fn capability_marker(object: &Map<String, Value>, key: &str) -> Result<bool, AcpError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Object(_)) => Ok(true),
        Some(_) => Err(AcpError::CapabilityInvalid),
    }
}

fn validate_implementation_value(value: &Value) -> Result<(), AcpError> {
    let implementation = value.as_object().ok_or(AcpError::CapabilityInvalid)?;
    let name = implementation
        .get("name")
        .and_then(Value::as_str)
        .ok_or(AcpError::CapabilityInvalid)?;
    let version = implementation
        .get("version")
        .and_then(Value::as_str)
        .ok_or(AcpError::CapabilityInvalid)?;
    normalized_text(
        name,
        MAX_IMPLEMENTATION_NAME_BYTES,
        AcpError::CapabilityInvalid,
    )?;
    normalized_text(
        version,
        MAX_IMPLEMENTATION_VERSION_BYTES,
        AcpError::CapabilityInvalid,
    )?;
    if let Some(title) = implementation.get("title").filter(|title| !title.is_null()) {
        let title = title.as_str().ok_or(AcpError::CapabilityInvalid)?;
        normalized_text(
            title,
            MAX_IMPLEMENTATION_TITLE_BYTES,
            AcpError::CapabilityInvalid,
        )?;
    }
    Ok(())
}

fn validate_session_modes(value: &Value) -> Result<(), AcpError> {
    let modes = value.as_object().ok_or(AcpError::SessionResponseInvalid)?;
    validate_required_text(modes, "currentModeId", AcpError::SessionResponseInvalid)?;
    validate_optional_meta(modes.get("_meta"), AcpError::SessionResponseInvalid)?;
    let available_modes = modes
        .get("availableModes")
        .and_then(Value::as_array)
        .ok_or(AcpError::SessionResponseInvalid)?;
    for mode in available_modes {
        let mode = mode.as_object().ok_or(AcpError::SessionResponseInvalid)?;
        validate_required_text(mode, "id", AcpError::SessionResponseInvalid)?;
        validate_required_text(mode, "name", AcpError::SessionResponseInvalid)?;
        validate_optional_text(mode, "description", AcpError::SessionResponseInvalid)?;
        validate_optional_meta(mode.get("_meta"), AcpError::SessionResponseInvalid)?;
    }
    Ok(())
}

fn validate_config_options(options: &[Value], error: AcpError) -> Result<(), AcpError> {
    for option in options {
        validate_config_option(option, error.clone())?;
    }
    Ok(())
}

fn validate_config_option(option: &Value, error: AcpError) -> Result<(), AcpError> {
    let option = option.as_object().ok_or_else(|| error.clone())?;
    validate_required_text(option, "id", error.clone())?;
    validate_required_text(option, "name", error.clone())?;
    validate_optional_text(option, "description", error.clone())?;
    validate_optional_text(option, "category", error.clone())?;
    validate_optional_meta(option.get("_meta"), error.clone())?;
    match option.get("type").and_then(Value::as_str) {
        Some("boolean") if matches!(option.get("currentValue"), Some(Value::Bool(_))) => Ok(()),
        Some("select") => {
            validate_config_select_current_value(option, error.clone())?;
            let values = option
                .get("options")
                .and_then(Value::as_array)
                .ok_or_else(|| error.clone())?;
            let grouped = values.iter().any(|value| {
                value
                    .as_object()
                    .is_some_and(|value| value.contains_key("group"))
            });
            for value in values {
                if grouped {
                    validate_config_select_group(value, error.clone())?;
                } else {
                    validate_config_select_value(value, error.clone())?;
                }
            }
            Ok(())
        }
        _ => Err(error),
    }
}

fn validate_config_select_current_value(
    option: &Map<String, Value>,
    error: AcpError,
) -> Result<(), AcpError> {
    let value = option
        .get("currentValue")
        .and_then(Value::as_str)
        .ok_or_else(|| error.clone())?;
    if value.len() > MAX_SESSION_ID_BYTES || value.trim() != value {
        return Err(error);
    }
    Ok(())
}

fn validate_config_select_value(value: &Value, error: AcpError) -> Result<(), AcpError> {
    let value = value.as_object().ok_or_else(|| error.clone())?;
    if value
        .get("value")
        .and_then(Value::as_str)
        .is_none_or(|text| text.len() > MAX_SESSION_ID_BYTES || text.trim() != text)
    {
        return Err(error);
    }
    validate_required_text(value, "name", error.clone())?;
    validate_optional_text(value, "description", error.clone())?;
    validate_optional_meta(value.get("_meta"), error)
}

fn validate_config_select_group(value: &Value, error: AcpError) -> Result<(), AcpError> {
    let value = value.as_object().ok_or_else(|| error.clone())?;
    validate_required_text(value, "group", error.clone())?;
    validate_required_text(value, "name", error.clone())?;
    validate_optional_meta(value.get("_meta"), error.clone())?;
    let options = value
        .get("options")
        .and_then(Value::as_array)
        .ok_or_else(|| error.clone())?;
    for option in options {
        validate_config_select_value(option, error.clone())?;
    }
    Ok(())
}

fn validate_content_block(content: &Value) -> Result<(), AcpError> {
    let content = content.as_object().ok_or(AcpError::SessionUpdateInvalid)?;
    validate_optional_meta(content.get("_meta"), AcpError::SessionUpdateInvalid)?;
    match content.get("type").and_then(Value::as_str) {
        Some("text") if content.get("text").is_some_and(Value::is_string) => Ok(()),
        Some("image") | Some("audio")
            if content.get("data").is_some_and(Value::is_string)
                && content.get("mimeType").is_some_and(Value::is_string) =>
        {
            Ok(())
        }
        Some("resource_link")
            if content.get("uri").is_some_and(Value::is_string)
                && content.get("name").is_some_and(Value::is_string) =>
        {
            Ok(())
        }
        Some("resource") => {
            let resource = content
                .get("resource")
                .and_then(Value::as_object)
                .ok_or(AcpError::SessionUpdateInvalid)?;
            validate_optional_meta(resource.get("_meta"), AcpError::SessionUpdateInvalid)?;
            if !resource.get("uri").is_some_and(Value::is_string)
                || !(resource.get("text").is_some_and(Value::is_string)
                    || resource.get("blob").is_some_and(Value::is_string))
            {
                return Err(AcpError::SessionUpdateInvalid);
            }
            Ok(())
        }
        _ => Err(AcpError::SessionUpdateInvalid),
    }
}

fn validate_tool_call(update: &Map<String, Value>, title_required: bool) -> Result<(), AcpError> {
    validate_required_text(update, "toolCallId", AcpError::SessionUpdateInvalid)?;
    if title_required {
        validate_required_text(update, "title", AcpError::SessionUpdateInvalid)?;
    } else {
        validate_optional_text(update, "title", AcpError::SessionUpdateInvalid)?;
    }
    validate_optional_enum(
        update,
        "kind",
        &[
            "read",
            "edit",
            "delete",
            "move",
            "search",
            "execute",
            "think",
            "fetch",
            "switch_mode",
            "other",
        ],
    )?;
    validate_optional_enum(
        update,
        "status",
        &["pending", "in_progress", "completed", "failed"],
    )?;
    if let Some(content) = update.get("content") {
        let content = content.as_array().ok_or(AcpError::SessionUpdateInvalid)?;
        for item in content {
            validate_tool_call_content(item)?;
        }
    }
    if let Some(locations) = update.get("locations") {
        let locations = locations.as_array().ok_or(AcpError::SessionUpdateInvalid)?;
        for location in locations {
            validate_tool_call_location(location)?;
        }
    }
    Ok(())
}

fn validate_tool_call_content(value: &Value) -> Result<(), AcpError> {
    let value = value.as_object().ok_or(AcpError::SessionUpdateInvalid)?;
    validate_optional_meta(value.get("_meta"), AcpError::SessionUpdateInvalid)?;
    match value.get("type").and_then(Value::as_str) {
        Some("content") => {
            validate_content_block(value.get("content").ok_or(AcpError::SessionUpdateInvalid)?)
        }
        Some("terminal") => {
            validate_required_text(value, "terminalId", AcpError::SessionUpdateInvalid)
        }
        Some("diff") => {
            validate_required_text(value, "path", AcpError::SessionUpdateInvalid)?;
            if !value.get("newText").is_some_and(Value::is_string) {
                return Err(AcpError::SessionUpdateInvalid);
            }
            match value.get("oldText") {
                None | Some(Value::Null) | Some(Value::String(_)) => Ok(()),
                Some(_) => Err(AcpError::SessionUpdateInvalid),
            }
        }
        _ => Err(AcpError::SessionUpdateInvalid),
    }
}

fn validate_tool_call_location(value: &Value) -> Result<(), AcpError> {
    let value = value.as_object().ok_or(AcpError::SessionUpdateInvalid)?;
    validate_required_text(value, "path", AcpError::SessionUpdateInvalid)?;
    validate_optional_meta(value.get("_meta"), AcpError::SessionUpdateInvalid)?;
    match value.get("line") {
        None | Some(Value::Null) => Ok(()),
        Some(line)
            if line
                .as_u64()
                .is_some_and(|line| u32::try_from(line).is_ok()) =>
        {
            Ok(())
        }
        Some(_) => Err(AcpError::SessionUpdateInvalid),
    }
}

fn validate_plan_update(update: &Map<String, Value>) -> Result<(), AcpError> {
    let entries = update
        .get("entries")
        .and_then(Value::as_array)
        .ok_or(AcpError::SessionUpdateInvalid)?;
    for entry in entries {
        let entry = entry.as_object().ok_or(AcpError::SessionUpdateInvalid)?;
        validate_required_text(entry, "content", AcpError::SessionUpdateInvalid)?;
        validate_required_enum(
            entry,
            "priority",
            &["high", "medium", "low"],
            AcpError::SessionUpdateInvalid,
        )?;
        validate_required_enum(
            entry,
            "status",
            &["pending", "in_progress", "completed"],
            AcpError::SessionUpdateInvalid,
        )?;
        validate_optional_meta(entry.get("_meta"), AcpError::SessionUpdateInvalid)?;
    }
    Ok(())
}

fn validate_available_commands_update(update: &Map<String, Value>) -> Result<(), AcpError> {
    let commands = update
        .get("availableCommands")
        .and_then(Value::as_array)
        .ok_or(AcpError::SessionUpdateInvalid)?;
    for command in commands {
        let command = command.as_object().ok_or(AcpError::SessionUpdateInvalid)?;
        validate_required_display_text(command, "name")?;
        validate_required_display_text(command, "description")?;
        validate_optional_meta(command.get("_meta"), AcpError::SessionUpdateInvalid)?;
        if let Some(input) = command.get("input").filter(|input| !input.is_null()) {
            let input = input.as_object().ok_or(AcpError::SessionUpdateInvalid)?;
            validate_required_display_text(input, "hint")?;
            validate_optional_meta(input.get("_meta"), AcpError::SessionUpdateInvalid)?;
        }
    }
    Ok(())
}

fn validate_required_display_text(object: &Map<String, Value>, key: &str) -> Result<(), AcpError> {
    let value = object
        .get(key)
        .and_then(Value::as_str)
        .ok_or(AcpError::SessionUpdateInvalid)?;
    if value.trim().is_empty() || value.len() > MAX_DISPLAY_TEXT_BYTES {
        return Err(AcpError::SessionUpdateInvalid);
    }
    Ok(())
}

fn validate_session_info_update(update: &Map<String, Value>) -> Result<(), AcpError> {
    validate_optional_text(update, "title", AcpError::SessionUpdateInvalid)?;
    validate_optional_text(update, "updatedAt", AcpError::SessionUpdateInvalid)
}

fn validate_usage_update(update: &Map<String, Value>) -> Result<(), AcpError> {
    if update.get("used").and_then(Value::as_u64).is_none()
        || update.get("size").and_then(Value::as_u64).is_none()
    {
        return Err(AcpError::SessionUpdateInvalid);
    }
    if let Some(cost) = update.get("cost").filter(|cost| !cost.is_null()) {
        let cost = cost.as_object().ok_or(AcpError::SessionUpdateInvalid)?;
        cost.get("amount")
            .and_then(Value::as_f64)
            .filter(|amount| amount.is_finite() && *amount >= 0.0)
            .ok_or(AcpError::SessionUpdateInvalid)?;
        validate_required_text(cost, "currency", AcpError::SessionUpdateInvalid)?;
        validate_optional_meta(cost.get("_meta"), AcpError::SessionUpdateInvalid)?;
    }
    Ok(())
}

fn validate_required_text(
    object: &Map<String, Value>,
    key: &str,
    error: AcpError,
) -> Result<(), AcpError> {
    let value = object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| error.clone())?;
    normalized_text(value, MAX_SESSION_ID_BYTES, error)
}

fn validate_optional_text(
    object: &Map<String, Value>,
    key: &str,
    error: AcpError,
) -> Result<(), AcpError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(value)) => normalized_text(value, MAX_SESSION_ID_BYTES, error),
        Some(_) => Err(error),
    }
}

fn validate_required_enum(
    object: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
    error: AcpError,
) -> Result<(), AcpError> {
    let value = object
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| error.clone())?;
    if allowed.contains(&value) {
        Ok(())
    } else {
        Err(error)
    }
}

fn validate_optional_enum(
    object: &Map<String, Value>,
    key: &str,
    allowed: &[&str],
) -> Result<(), AcpError> {
    match object.get(key) {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(value)) if allowed.contains(&value.as_str()) => Ok(()),
        Some(_) => Err(AcpError::SessionUpdateInvalid),
    }
}
