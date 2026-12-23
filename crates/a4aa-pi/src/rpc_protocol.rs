//! Pure Pi (`pi --mode rpc`) JSONL wire protocol reducer.
//!
//! Frames use a flat `{type, id, ...}` JSONL envelope over stdio (`jsonl-stdio`).
//! This module owns request/response sequencing (`switch_session` ->
//! `get_state` -> `set_model` / `get_available_models` -> `set_thinking_level`
//! -> `prompt` -> `agent_settled` -> `get_last_assistant_text` -> `get_state`),
//! progressive delta buffering, extension UI dialog extraction, steer/abort
//! helpers, and session-file header discovery. It performs no process spawning
//! or global callback dispatch.

use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use serde_json::{json, Value};
use std::env;
use std::fmt;
use std::fs;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use uuid::Uuid;

/// Wire framing identifier for Pi RPC over stdio.
pub const FRAMING: &str = "jsonl-stdio";

const MAX_SESSION_HEADER_BYTES: usize = 64 * 1024;

/// Structured protocol failure payload emitted by the Pi RPC reducer.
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

/// Boxed structured protocol failure emitted by the Pi RPC reducer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailure(Box<ProtocolFailurePayload>);

impl std::ops::Deref for ProtocolFailure {
    type Target = ProtocolFailurePayload;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ProtocolFailure {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl ProtocolFailure {
    /// Unbox this failure into its [`ProtocolFailurePayload`].
    pub fn into_payload(self) -> ProtocolFailurePayload {
        *self.0
    }

    /// Construct a failure with a stable wire code, message, and stage.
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

    /// Attach a non-empty session identifier to this failure.
    pub fn with_session(mut self, session_id: Option<&str>) -> Self {
        let session_id = session_id.map(str::trim).filter(|value| !value.is_empty());
        self.session_id = session_id.map(str::to_string);
        self
    }

    /// Attach a non-empty turn identifier to this failure.
    pub fn with_turn(mut self, turn_id: &str) -> Self {
        if !turn_id.is_empty() {
            self.turn_id = Some(turn_id.to_string());
        }
        self
    }

    /// Project this failure onto normalized [`WireStep`] transitions.
    pub fn failed_transitions(&self) -> Vec<WireStep> {
        failed_transitions(self)
    }
}

impl fmt::Display for ProtocolFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.code, self.stage, self.message)
    }
}

impl std::error::Error for ProtocolFailure {}

/// Effective runtime settings observed across a Pi RPC turn.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EffectiveSettings {
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_mode: Option<String>,
    pub sandbox: Option<Value>,
    pub approval_policy: Option<Value>,
}

/// Validated configuration for one Pi RPC turn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolConfig {
    pub prompt: String,
    pub requested_session_id: String,
    pub resume_session_path: Option<PathBuf>,
    pub cwd: String,
    pub model: Option<String>,
    pub model_provider: Option<String>,
    pub model_id: Option<String>,
    pub thinking_level: Option<String>,
    pub turn_id: String,
}

impl ProtocolConfig {
    /// Validate caller parameters and build a [`ProtocolConfig`].
    ///
    /// When `session_id` is non-empty, `params["resumeSessionPath"]` (or
    /// `params["sessionPath"]`) is used if provided; otherwise the local Pi
    /// session store is searched for a matching session header.
    pub fn from_params(
        params: &Value,
        prompt: &str,
        session_id: &str,
        cwd: Option<&Path>,
    ) -> Result<Self, ProtocolFailure> {
        let open_new = text_param(params, &["openMode"]).as_deref() == Some("new");
        if prompt.trim().is_empty() && session_id.trim().is_empty() && !open_new {
            return Err(ProtocolFailure::new(
                "pi_empty_prompt",
                "Pi Agent requires a non-empty message.",
                "request/validate",
            ));
        }
        if explicit_value(params, &["sandbox", "sandboxMode"]).is_some() {
            return Err(ProtocolFailure::new(
                "pi_sandbox_override_unsupported",
                "Pi RPC does not expose a per-turn sandbox override.",
                "capability/sandbox",
            ));
        }
        if explicit_value(params, &["approvalPolicy", "approval_policy"]).is_some() {
            return Err(ProtocolFailure::new(
                "pi_approval_override_unsupported",
                "Pi RPC approvals require an explicit client UI response.",
                "capability/approval",
            ));
        }
        if text_param(params, &["privateInstructions", "private_instructions"]).is_some() {
            return Err(ProtocolFailure::new(
                "pi_private_instructions_unsupported",
                "Pi RPC does not expose a separate private instruction channel.",
                "capability/instructions",
            ));
        }
        let thinking_level =
            text_param(params, &["reasoningEffort", "reasoning_effort", "thinking"]);
        if thinking_level.as_deref().is_some_and(|value| {
            !matches!(
                value,
                "off" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
            )
        }) {
            return Err(ProtocolFailure::new(
                "pi_invalid_thinking_level",
                "Pi Agent does not support the requested thinking level.",
                "request/validate",
            ));
        }
        let cwd = cwd
            .filter(|path| path.is_absolute())
            .map(|path| path.to_string_lossy().to_string())
            .ok_or_else(|| {
                ProtocolFailure::new(
                    "pi_absolute_cwd_required",
                    "Pi Agent requires an absolute working directory.",
                    "request/validate",
                )
            })?;
        let requested_session_id = session_id.trim().to_string();
        let explicit_resume_path =
            text_param(params, &["resumeSessionPath", "sessionPath"]).map(PathBuf::from);
        let resume_session_path = if requested_session_id.is_empty() {
            None
        } else if let Some(path) = explicit_resume_path {
            Some(path)
        } else {
            Some(resolve_session_path(&requested_session_id)?)
        };
        let model = text_param(params, &["model", "modelId"]);
        let (model_provider, model_id) = match model.as_deref() {
            Some(value) => {
                if let Some((provider, model_id)) = value.split_once('/') {
                    if provider.trim().is_empty() || model_id.trim().is_empty() {
                        return Err(ProtocolFailure::new(
                            "pi_model_provider_required",
                            "Pi RPC model overrides require provider/model identity.",
                            "capability/model",
                        ));
                    }
                    (
                        Some(provider.trim().to_string()),
                        Some(model_id.trim().to_string()),
                    )
                } else {
                    // Pi's CLI accepts a bare model selector, while its RPC
                    // set_model command requires provider + modelId. Resolve
                    // the selector against Pi's own available model list after
                    // the RPC process starts.
                    (None, Some(value.to_string()))
                }
            }
            None => (None, None),
        };
        Ok(Self {
            prompt: prompt.to_string(),
            requested_session_id,
            resume_session_path,
            cwd,
            model,
            model_provider,
            model_id,
            thinking_level,
            turn_id: Uuid::new_v4().to_string(),
        })
    }

    /// Whether this configuration resumes an existing session file.
    pub fn is_resume(&self) -> bool {
        self.resume_session_path.is_some()
    }
}

fn explicit_value<'a>(params: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter()
        .find_map(|key| params.get(*key))
        .filter(|value| !value.is_null())
}

fn text_param(params: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| params.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// Completed Pi RPC turn outcome.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolOutcome {
    pub output: String,
    pub session_id: String,
    pub turn_id: String,
    pub turn_status: String,
    pub effective: EffectiveSettings,
    pub transitions: Vec<WireStep>,
}

/// Extension UI request captured from a Pi `extension_ui_request` frame.
#[derive(Clone, Debug, PartialEq)]
pub struct PendingInteraction {
    pub id: Value,
    pub method: String,
    pub title: Option<String>,
    pub message: Option<String>,
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub prefill: Option<String>,
    pub raw_request: Value,
}

impl PendingInteraction {
    /// Encode a client response for this extension UI interaction as a native
    /// `extension_ui_response` frame.
    pub fn encode_extension_ui_response(&self, response: &Value) -> Result<Value, ProtocolFailure> {
        encode_extension_ui_response(&self.id, &self.method, response)
    }

    /// Encode a cancellation response for this extension UI interaction.
    pub fn encode_extension_ui_cancel(&self) -> Value {
        encode_extension_ui_cancel(&self.id)
    }
}

/// Encode a client response for an extension UI request (`select`, `confirm`,
/// `input`, or `editor`).
pub fn encode_extension_ui_response(
    request_id: &Value,
    method: &str,
    response: &Value,
) -> Result<Value, ProtocolFailure> {
    if request_id.is_null() {
        return Err(ProtocolFailure::new(
            "pi_extension_ui_request_invalid",
            "Pi Agent returned an interaction request without an identity.",
            "extension-ui/request",
        ));
    }
    let mut native = json!({
        "type": "extension_ui_response",
        "id": request_id,
    });
    match method {
        "select" => {
            native["value"] = response
                .get("selected")
                .or_else(|| response.get("value"))
                .cloned()
                .unwrap_or(Value::Null);
        }
        "confirm" => {
            native["confirmed"] = response
                .get("confirmed")
                .or_else(|| response.get("allow"))
                .cloned()
                .unwrap_or(Value::Bool(false));
        }
        "input" | "editor" => {
            native["value"] = response
                .get("text")
                .or_else(|| response.get("value"))
                .cloned()
                .unwrap_or(Value::Null);
        }
        _ => {
            return Err(ProtocolFailure::new(
                "pi_extension_ui_method_unsupported",
                "Pi Agent requested an unsupported interaction method.",
                "extension-ui/request",
            ));
        }
    }
    Ok(native)
}

/// Encode a cancellation frame for an extension UI request.
pub fn encode_extension_ui_cancel(request_id: &Value) -> Value {
    json!({
        "type": "extension_ui_response",
        "id": request_id,
        "cancelled": true,
    })
}

/// Effect produced by advancing [`PiProtocol`] with an inbound wire frame.
#[derive(Clone, Debug, PartialEq)]
pub enum ProtocolEffect {
    Send(Value),
    Interact(PendingInteraction),
    Complete(ProtocolOutcome),
    Fail(ProtocolFailure),
}

/// Protocol state machine phase.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtocolPhase {
    AwaitSwitch,
    AwaitInitialState,
    AwaitAvailableModels,
    AwaitModel,
    AwaitThinking,
    AwaitPromptAccept,
    AwaitSettled,
    AwaitAssistantText,
    AwaitState,
    Finished,
}

/// Pure JSONL wire protocol reducer for `pi --mode rpc`.
#[derive(Debug)]
pub struct PiProtocol {
    pub config: ProtocolConfig,
    pub phase: ProtocolPhase,
    pub session_id: Option<String>,
    pub output: String,
    pub events: Vec<Value>,
    pub effective: EffectiveSettings,
    pub pending_request: Option<&'static str>,
    request_id_prefix: String,
    pending_text_deltas: Vec<String>,
    turn_error: Option<String>,
}

impl PiProtocol {
    /// Construct a new protocol state machine from validated configuration.
    pub fn new(config: ProtocolConfig) -> Self {
        let effective = EffectiveSettings {
            cwd: Some(config.cwd.clone()),
            model: config.model.clone(),
            reasoning_effort: config.thinking_level.clone(),
            ..EffectiveSettings::default()
        };
        let phase = if config.is_resume() {
            ProtocolPhase::AwaitSwitch
        } else {
            ProtocolPhase::AwaitInitialState
        };
        Self {
            config,
            phase,
            session_id: None,
            output: String::new(),
            events: Vec::new(),
            effective,
            pending_request: None,
            request_id_prefix: "pi".to_owned(),
            pending_text_deltas: Vec::new(),
            turn_error: None,
        }
    }

    /// Override the prefix used for outbound request `id` fields.
    pub fn with_request_id_prefix(mut self, prefix: impl Into<String>) -> Self {
        let prefix = prefix.into();
        if !prefix.trim().is_empty() {
            self.request_id_prefix = prefix;
        }
        self
    }

    fn req_id(&self, suffix: &str) -> String {
        format!("{}-{suffix}", self.request_id_prefix)
    }

    /// Build the initial outbound request (`switch_session` for resume, or
    /// `get_state` for a fresh turn).
    pub fn initial_request(&mut self) -> Value {
        if let Some(path) = self.config.resume_session_path.clone() {
            self.pending_request = Some("switch_session");
            return json!({
                "id": self.req_id("switch"),
                "type": "switch_session",
                "sessionPath": path.to_string_lossy()
            });
        }
        self.state_request("initial-state", ProtocolPhase::AwaitInitialState)
    }

    /// Drain newly received `message_update` `text_delta` chunks since the last
    /// drain call so host drivers can emit live stream chunks.
    pub fn drain_text_deltas(&mut self) -> Vec<String> {
        std::mem::take(&mut self.pending_text_deltas)
    }

    fn prompt_request(&mut self) -> Value {
        self.pending_request = Some("prompt");
        self.phase = ProtocolPhase::AwaitPromptAccept;
        json!({
            "id": self.req_id("prompt"),
            "type": "prompt",
            "message": self.config.prompt
        })
    }

    fn thinking_request(&mut self) -> Option<Value> {
        let level = self.config.thinking_level.clone()?;
        self.pending_request = Some("set_thinking_level");
        self.phase = ProtocolPhase::AwaitThinking;
        Some(json!({
            "id": self.req_id("thinking"),
            "type": "set_thinking_level",
            "level": level
        }))
    }

    fn state_request(&mut self, suffix: &str, phase: ProtocolPhase) -> Value {
        self.pending_request = Some("get_state");
        self.phase = phase;
        json!({
            "id": self.req_id(suffix),
            "type": "get_state"
        })
    }

    fn model_request(&mut self) -> Option<Value> {
        let provider = self.config.model_provider.clone()?;
        let model_id = self.config.model_id.clone()?;
        self.pending_request = Some("set_model");
        self.phase = ProtocolPhase::AwaitModel;
        Some(json!({
            "id": self.req_id("model"),
            "type": "set_model",
            "provider": provider,
            "modelId": model_id
        }))
    }

    fn available_models_request(&mut self) -> Value {
        self.pending_request = Some("get_available_models");
        self.phase = ProtocolPhase::AwaitAvailableModels;
        json!({
            "id": self.req_id("available-models"),
            "type": "get_available_models"
        })
    }

    fn next_configuration_request(&mut self) -> Value {
        if let Some(request) = self.model_request() {
            return request;
        }
        if self.config.model_id.is_some() {
            return self.available_models_request();
        }
        if let Some(request) = self.thinking_request() {
            return request;
        }
        self.prompt_request()
    }

    fn capture_state(&mut self, message: &Value) {
        if let Some(session_id) = message.pointer("/data/sessionId").and_then(Value::as_str) {
            self.session_id = Some(session_id.to_string());
        }
        if let Some(level) = message
            .pointer("/data/thinkingLevel")
            .and_then(Value::as_str)
        {
            self.effective.reasoning_effort = Some(level.to_string());
        }
        if let Some(model) = message.pointer("/data/model") {
            let provider = model.get("provider").and_then(Value::as_str);
            let model_id = model
                .get("id")
                .or_else(|| model.get("modelId"))
                .and_then(Value::as_str);
            if let (Some(provider), Some(model_id)) = (provider, model_id) {
                self.effective.model = Some(format!("{provider}/{model_id}"));
            }
        }
    }

    /// Build a [`ProtocolFailure`] tagged with the active session and turn ids.
    pub fn failure_with_ids(
        &self,
        code: &'static str,
        message: &'static str,
        stage: &'static str,
    ) -> ProtocolFailure {
        ProtocolFailure::new(code, message, stage)
            .with_session(
                self.session_id
                    .as_deref()
                    .or(Some(self.config.requested_session_id.as_str())),
            )
            .with_turn(&self.config.turn_id)
    }

    /// Active `(session_id, turn_id)` binding when the turn is in flight and
    /// ready to accept `steer` guidance.
    pub fn active_turn_binding(&self) -> Option<(&str, &str)> {
        if self.phase != ProtocolPhase::AwaitSettled {
            return None;
        }
        Some((self.session_id.as_deref()?, &self.config.turn_id))
    }

    /// Advance the protocol state machine with one decoded Pi JSONL frame.
    pub fn handle_message(&mut self, message: Value) -> Vec<ProtocolEffect> {
        let message_type = message.get("type").and_then(Value::as_str).unwrap_or("");
        if message_type == "extension_ui_request" {
            let Some(method) = message
                .get("method")
                .and_then(Value::as_str)
                .filter(|method| !method.trim().is_empty())
            else {
                self.phase = ProtocolPhase::Finished;
                return vec![ProtocolEffect::Fail(self.failure_with_ids(
                    "pi_extension_ui_method_missing",
                    "Pi Agent returned an interaction request without a method.",
                    "extension-ui/request",
                ))];
            };
            return match method {
                "select" | "confirm" | "input" | "editor" => {
                    match self.build_interaction(message) {
                        Ok(pending) => vec![ProtocolEffect::Interact(pending)],
                        Err(failure) => {
                            self.phase = ProtocolPhase::Finished;
                            vec![ProtocolEffect::Fail(failure)]
                        }
                    }
                }
                "notify" | "setStatus" | "setWidget" | "setTitle" | "set_editor_text" => {
                    self.events.push(json!({
                        "type": "extension_ui_event",
                        "method": method,
                    }));
                    Vec::new()
                }
                _ => {
                    self.phase = ProtocolPhase::Finished;
                    vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_extension_ui_method_unsupported",
                        "Pi Agent requested an unsupported interaction method.",
                        "extension-ui/request",
                    ))]
                }
            };
        }
        if message_type == "response" {
            return self.handle_response(&message);
        }
        self.handle_event(&message)
    }

    fn build_interaction(&self, request: Value) -> Result<PendingInteraction, ProtocolFailure> {
        let method = request
            .get("method")
            .and_then(Value::as_str)
            .ok_or_else(|| {
                self.failure_with_ids(
                    "pi_extension_ui_method_missing",
                    "Pi Agent returned an interaction request without a method.",
                    "extension-ui/request",
                )
            })?
            .to_owned();
        if !matches!(method.as_str(), "select" | "confirm" | "input" | "editor") {
            return Err(self.failure_with_ids(
                "pi_extension_ui_method_unsupported",
                "Pi Agent requested an unsupported interaction method.",
                "extension-ui/request",
            ));
        }
        let id = request
            .get("id")
            .or_else(|| request.get("requestId"))
            .filter(|value| !value.is_null())
            .cloned()
            .ok_or_else(|| {
                self.failure_with_ids(
                    "pi_extension_ui_request_invalid",
                    "Pi Agent returned an interaction request without an identity.",
                    "extension-ui/request",
                )
            })?;
        let title = request
            .get("title")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let message = request
            .get("message")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let placeholder = request
            .get("placeholder")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let prefill = request
            .get("prefill")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let options = request
            .get("options")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|option| {
                option
                    .as_str()
                    .or_else(|| option.get("label").and_then(Value::as_str))
            })
            .take(32)
            .map(|option| option.chars().take(128).collect())
            .collect::<Vec<String>>();
        Ok(PendingInteraction {
            id,
            method,
            title,
            message,
            options,
            placeholder,
            prefill,
            raw_request: request,
        })
    }

    fn handle_response(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        let command = message
            .get("command")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let success = message
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        match self.phase {
            ProtocolPhase::AwaitSwitch if command == "switch_session" => {
                let cancelled = message.pointer("/data/cancelled").and_then(Value::as_bool);
                if !success || cancelled.is_none() {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_session_switch_failed",
                        "Pi Agent could not switch to the requested session.",
                        "session/switch",
                    ))];
                }
                if cancelled == Some(true) {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_session_switch_cancelled",
                        "Pi Agent cancelled the session switch.",
                        "session/switch",
                    ))];
                }
                vec![ProtocolEffect::Send(self.state_request(
                    "switched-state",
                    ProtocolPhase::AwaitInitialState,
                ))]
            }
            ProtocolPhase::AwaitInitialState if command == "get_state" => {
                if !success {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_session_state_failed",
                        "Pi Agent did not expose the active session state.",
                        "session/state",
                    ))];
                }
                self.capture_state(message);
                let Some(active_session_id) = self.session_id.as_deref() else {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_session_id_missing",
                        "Pi Agent did not return a session identifier.",
                        "session/state",
                    ))];
                };
                if !self.config.requested_session_id.is_empty()
                    && active_session_id != self.config.requested_session_id
                {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_session_identity_mismatch",
                        "Pi Agent switched to a different session than requested.",
                        "session/switch",
                    ))];
                }
                if self.config.prompt.trim().is_empty() {
                    let session_id = active_session_id.to_owned();
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Complete(ProtocolOutcome {
                        output: String::new(),
                        session_id,
                        turn_id: self.config.turn_id.clone(),
                        turn_status: if self.config.is_resume() {
                            "resumed".to_owned()
                        } else {
                            "started".to_owned()
                        },
                        effective: self.effective.clone(),
                        transitions: completed_transitions(""),
                    })];
                }
                vec![ProtocolEffect::Send(self.next_configuration_request())]
            }
            ProtocolPhase::AwaitAvailableModels if command == "get_available_models" => {
                if !success {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_model_override_failed",
                        "Pi Agent could not resolve the requested model.",
                        "capability/model",
                    ))];
                }
                let requested_model = self.config.model_id.as_deref().unwrap_or_default();
                let mut matches = message
                    .pointer("/data/models")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(|model| {
                        let provider = model.get("provider").and_then(Value::as_str)?.trim();
                        let model_id = model
                            .get("id")
                            .or_else(|| model.get("modelId"))
                            .and_then(Value::as_str)?
                            .trim();
                        (model_id == requested_model
                            && !provider.is_empty()
                            && !model_id.is_empty())
                        .then(|| (provider.to_string(), model_id.to_string()))
                    })
                    .collect::<Vec<_>>();
                matches.sort();
                matches.dedup();
                if matches.len() != 1 {
                    self.phase = ProtocolPhase::Finished;
                    let (code, message) = if matches.is_empty() {
                        (
                            "pi_model_override_failed",
                            "Pi Agent could not resolve the requested model.",
                        )
                    } else {
                        (
                            "pi_model_provider_required",
                            "Pi Agent found the requested model under more than one provider.",
                        )
                    };
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        code,
                        message,
                        "capability/model",
                    ))];
                }
                let Some((provider, model_id)) = matches.pop() else {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_model_override_failed",
                        "Pi Agent could not resolve the requested model.",
                        "capability/model",
                    ))];
                };
                self.config.model_provider = Some(provider);
                self.config.model_id = Some(model_id);
                let Some(request) = self.model_request() else {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_model_override_failed",
                        "Pi Agent could not resolve the requested model.",
                        "capability/model",
                    ))];
                };
                vec![ProtocolEffect::Send(request)]
            }
            ProtocolPhase::AwaitModel if command == "set_model" => {
                if !success {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_model_override_failed",
                        "Pi Agent could not apply the requested model.",
                        "capability/model",
                    ))];
                }
                if let Some(model) = message.get("data") {
                    let provider = model.get("provider").and_then(Value::as_str);
                    let model_id = model
                        .get("id")
                        .or_else(|| model.get("modelId"))
                        .and_then(Value::as_str);
                    if let (Some(provider), Some(model_id)) = (provider, model_id) {
                        self.effective.model = Some(format!("{provider}/{model_id}"));
                    }
                }
                if let Some(request) = self.thinking_request() {
                    return vec![ProtocolEffect::Send(request)];
                }
                vec![ProtocolEffect::Send(self.prompt_request())]
            }
            ProtocolPhase::AwaitThinking if command == "set_thinking_level" => {
                if !success {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_thinking_override_failed",
                        "Pi Agent could not apply the requested thinking level.",
                        "capability/thinking",
                    ))];
                }
                vec![ProtocolEffect::Send(self.prompt_request())]
            }
            ProtocolPhase::AwaitPromptAccept if command == "prompt" => {
                if !success {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_prompt_rejected",
                        "Pi Agent rejected the prompt before acceptance.",
                        "prompt",
                    ))];
                }
                self.phase = ProtocolPhase::AwaitSettled;
                self.pending_request = None;
                Vec::new()
            }
            ProtocolPhase::AwaitAssistantText if command == "get_last_assistant_text" => {
                if success {
                    // Pi returns {"text": null} when the last assistant turn has
                    // no text (for example a provider error). Never wipe streamed
                    // deltas with an empty/null snapshot.
                    if let Some(text) = message.pointer("/data/text").and_then(Value::as_str) {
                        if !text.trim().is_empty() {
                            self.output = text.to_string();
                        }
                    }
                }
                vec![ProtocolEffect::Send(
                    self.state_request("state", ProtocolPhase::AwaitState),
                )]
            }
            ProtocolPhase::AwaitState if command == "get_state" => {
                if success {
                    self.capture_state(message);
                }
                if self.output.trim().is_empty() {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.empty_final_failure())];
                }
                let session_id = self
                    .session_id
                    .clone()
                    .filter(|value| !value.is_empty())
                    .or_else(|| {
                        (!self.config.requested_session_id.is_empty())
                            .then(|| self.config.requested_session_id.clone())
                    })
                    .unwrap_or_default();
                if session_id.is_empty() {
                    self.phase = ProtocolPhase::Finished;
                    return vec![ProtocolEffect::Fail(self.failure_with_ids(
                        "pi_session_id_missing",
                        "Pi Agent did not return a session identifier.",
                        "session/state",
                    ))];
                }
                self.session_id = Some(session_id.clone());
                self.phase = ProtocolPhase::Finished;
                let transitions = completed_transitions(&self.output);
                vec![ProtocolEffect::Complete(ProtocolOutcome {
                    output: self.output.clone(),
                    session_id,
                    turn_id: self.config.turn_id.clone(),
                    turn_status: "end_turn".to_string(),
                    effective: self.effective.clone(),
                    transitions,
                })]
            }
            _ => Vec::new(),
        }
    }

    fn handle_event(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        let message_type = message.get("type").and_then(Value::as_str).unwrap_or("");
        if self.phase == ProtocolPhase::AwaitSettled {
            if let Some(event) = sanitized_event(message) {
                self.events.push(event);
            }
            self.capture_turn_error(message);
            self.capture_assistant_text_event(message);
            if message_type == "agent_settled" {
                self.pending_request = Some("get_last_assistant_text");
                self.phase = ProtocolPhase::AwaitAssistantText;
                return vec![ProtocolEffect::Send(json!({
                    "id": self.req_id("assistant"),
                    "type": "get_last_assistant_text"
                }))];
            }
        }
        Vec::new()
    }

    fn capture_assistant_text_event(&mut self, message: &Value) {
        let Some(event) = message.get("assistantMessageEvent") else {
            return;
        };
        let event_type = event.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "text_delta" => {
                if let Some(delta) = event.get("delta").and_then(Value::as_str) {
                    self.output.push_str(delta);
                    if !delta.is_empty() {
                        self.pending_text_deltas.push(delta.to_owned());
                    }
                }
            }
            "text_end" => {
                // Authoritative block text when deltas were missed.
                if self.output.trim().is_empty() {
                    if let Some(content) = event.get("content").and_then(Value::as_str) {
                        if !content.trim().is_empty() {
                            self.output = content.to_owned();
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn capture_turn_error(&mut self, message: &Value) {
        let message_type = message.get("type").and_then(Value::as_str).unwrap_or("");
        match message_type {
            "message_end" => {
                let Some(assistant) = message.get("message") else {
                    return;
                };
                if assistant.get("role").and_then(Value::as_str) != Some("assistant") {
                    return;
                }
                let stop = assistant
                    .get("stopReason")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(error) = assistant
                    .get("errorMessage")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    self.turn_error = Some(error.to_owned());
                } else if stop == "error" {
                    self.turn_error =
                        Some("assistant stopReason=error without errorMessage".to_owned());
                }
            }
            "auto_retry_end" => {
                if message.get("success").and_then(Value::as_bool) == Some(false) {
                    if let Some(error) = message
                        .get("finalError")
                        .or_else(|| message.get("errorMessage"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|value| !value.is_empty())
                    {
                        self.turn_error = Some(error.to_owned());
                    }
                }
            }
            "extension_error" => {
                if let Some(error) = message
                    .get("errorMessage")
                    .or_else(|| message.get("message"))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                {
                    self.turn_error = Some(error.to_owned());
                }
            }
            _ => {}
        }
    }

    fn empty_final_failure(&self) -> ProtocolFailure {
        let detail = self.turn_error.as_deref().unwrap_or("");
        if detail.contains("gateway_credential_unavailable") {
            return self.failure_with_ids(
                "pi_gateway_credentials_unavailable",
                "Pi Agent could not call the model because the LLM Gateway has no authorized API keys.",
                "prompt/complete",
            );
        }
        if !detail.is_empty() {
            return self.failure_with_ids(
                "pi_provider_turn_failed",
                "Pi Agent finished the turn without an assistant reply after a model or provider error.",
                "prompt/complete",
            );
        }
        self.failure_with_ids(
            "pi_final_message_missing",
            "Pi Agent completed without a final assistant message.",
            "prompt/complete",
        )
    }
}

/// Decode one JSONL line into an optional JSON value.
///
/// Returns `Ok(None)` on blank lines and `Err("invalid_json")` when a non-empty
/// line fails JSON parsing.
pub fn decode_jsonl_line(line: &str) -> Result<Option<Value>, &'static str> {
    let line = line.strip_suffix('\n').unwrap_or(line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    if line.is_empty() {
        return Ok(None);
    }
    serde_json::from_str(line)
        .map(Some)
        .map_err(|_| "invalid_json")
}

/// Encode an outbound `steer` command frame.
pub fn encode_steer(request_id: &str, message: &str) -> Value {
    json!({
        "id": request_id,
        "type": "steer",
        "message": message,
    })
}

/// Encode an outbound `abort` command frame.
pub fn encode_abort(request_id: &str) -> Value {
    json!({
        "id": request_id,
        "type": "abort",
    })
}

/// Classify an inbound response frame against an expected `steer` request id.
///
/// Returns `None` if the frame is not a `response` matching `expected_id`,
/// `Some(Ok(()))` when `success: true`, or `Some(Err(reason))` otherwise.
pub fn classify_steer_response(frame: &Value, expected_id: &str) -> Option<Result<(), String>> {
    if frame.get("type").and_then(Value::as_str) != Some("response") {
        return None;
    }
    if frame.get("id").and_then(Value::as_str) != Some(expected_id) {
        return None;
    }
    if frame.get("success").and_then(Value::as_bool) == Some(true) {
        Some(Ok(()))
    } else {
        let message = frame
            .get("error")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("steer_rejected")
            .to_owned();
        Some(Err(message))
    }
}

/// Sanitize a Pi event frame to structural fields safe for audit logs.
pub fn sanitized_event(message: &Value) -> Option<Value> {
    let event_type = message.get("type").and_then(Value::as_str)?;
    match event_type {
        "agent_start" | "agent_end" | "agent_settled" | "turn_start" | "turn_end"
        | "message_start" | "message_end" | "queue_update" | "compaction_start"
        | "compaction_end" | "auto_retry_start" | "auto_retry_end" | "extension_error" => {
            Some(json!({ "type": event_type }))
        }
        "message_update" => Some(json!({
            "type": event_type,
            "deltaType": message.pointer("/assistantMessageEvent/type").and_then(Value::as_str).unwrap_or("")
        })),
        "tool_execution_start" | "tool_execution_update" | "tool_execution_end" => Some(json!({
            "type": event_type,
            "toolCallId": message.get("toolCallId").and_then(Value::as_str).unwrap_or(""),
            "toolName": message.get("toolName").and_then(Value::as_str).unwrap_or(""),
            "isError": message.get("isError").and_then(Value::as_bool)
        })),
        _ => None,
    }
}

/// Classify a Pi event frame into an optional processing-evidence kind.
pub fn processing_evidence_kind(message: &Value) -> Option<&'static str> {
    match message.get("type").and_then(Value::as_str)? {
        "tool_execution_start" => Some("tool"),
        "agent_start" | "turn_start" | "message_start" | "compaction_start"
        | "auto_retry_start" | "queue_update" => Some("progress"),
        "message_update"
            if message
                .pointer("/assistantMessageEvent/type")
                .and_then(Value::as_str)
                == Some("thinking_start") =>
        {
            Some("reasoning")
        }
        _ => None,
    }
}

/// Normalized lifecycle transitions for a completed Pi turn.
pub fn completed_transitions(output: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Accepted);
    transitions.extend(reducer.advance(WireStage::Processing));
    transitions.extend(reducer.advance(WireStage::Responding));
    transitions.push(WireStep::Text {
        unit_id: "pi:reply".to_string(),
        text: output.to_string(),
    });
    transitions.extend(reducer.advance(WireStage::Completed));
    transitions
}

/// Normalized lifecycle transitions for a failed Pi turn.
pub fn failed_transitions(failure: &ProtocolFailure) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Accepted);
    if let Some(failed) = reducer.fail(failure.code, failure.stage, failure.message) {
        transitions.push(failed);
    }
    transitions
}

/// Check whether a Pi session JSONL header line names `expected_id`.
pub fn session_header_has_id(line: &str, expected_id: &str) -> bool {
    serde_json::from_str::<Value>(line.trim_end_matches('\r'))
        .ok()
        .is_some_and(|header| {
            header.get("type").and_then(Value::as_str) == Some("session")
                && header.get("id").and_then(Value::as_str) == Some(expected_id)
        })
}

/// Resolve the unique Pi session JSONL file for `session_id` under the default
/// session roots.
pub fn resolve_session_path(session_id: &str) -> Result<PathBuf, ProtocolFailure> {
    resolve_session_path_in_roots(session_id, &session_roots())
}

/// Resolve the unique Pi session JSONL file for `session_id` under `roots`.
pub fn resolve_session_path_in_roots(
    session_id: &str,
    roots: &[PathBuf],
) -> Result<PathBuf, ProtocolFailure> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return Err(ProtocolFailure::new(
            "pi_session_id_missing",
            "Pi Agent resume requires a native session identifier.",
            "session/resume",
        ));
    }
    let mut matches = Vec::new();
    for root in roots {
        find_session_files(root, trimmed, &mut matches)?;
        if matches.len() > 1 {
            break;
        }
    }
    if matches.len() > 1 {
        return Err(ProtocolFailure::new(
            "pi_session_identity_ambiguous",
            "Pi Agent found more than one session with the requested identity.",
            "session/resume",
        )
        .with_session(Some(trimmed)));
    }
    if let Some(path) = matches.pop() {
        return Ok(path);
    }
    Err(ProtocolFailure::new(
        "pi_session_not_found",
        "Pi Agent could not resolve the requested session without placing identity on argv.",
        "session/resume",
    )
    .with_session(Some(trimmed)))
}

/// Default Pi session roots derived from environment variables.
pub fn session_roots() -> Vec<PathBuf> {
    let session_dir = env::var("PI_CODING_AGENT_SESSION_DIR").ok();
    let agent_dir = env::var("PI_CODING_AGENT_DIR").ok();
    let home = env::var_os("HOME")
        .or_else(|| env::var_os("USERPROFILE"))
        .map(PathBuf::from);
    session_roots_from_sources(session_dir.as_deref(), agent_dir.as_deref(), home)
}

/// Resolve Pi session roots from explicit directory inputs.
pub fn session_roots_from_sources(
    session_dir: Option<&str>,
    agent_dir: Option<&str>,
    home: Option<PathBuf>,
) -> Vec<PathBuf> {
    if let Some(dir) = session_dir {
        let path = PathBuf::from(dir.trim());
        if !path.as_os_str().is_empty() {
            return vec![path];
        }
    }
    if let Some(dir) = agent_dir {
        let path = PathBuf::from(dir.trim()).join("sessions");
        if !dir.trim().is_empty() {
            return vec![path];
        }
    }
    if let Some(home) = home.filter(|path| !path.as_os_str().is_empty()) {
        return vec![home.join(".pi").join("agent").join("sessions")];
    }
    Vec::new()
}

fn find_session_files(
    root: &Path,
    session_id: &str,
    matches: &mut Vec<PathBuf>,
) -> Result<(), ProtocolFailure> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if matches.len() > 1 {
            return Ok(());
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            if !file_type.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|value| value.to_str()) else {
                continue;
            };
            if !name.ends_with(".jsonl") {
                continue;
            }
            if session_header_matches(&path, session_id)? {
                matches.push(path);
                if matches.len() > 1 {
                    return Ok(());
                }
            }
        }
    }
    Ok(())
}

/// Check whether the bounded first header line of `path` matches `session_id`.
pub fn session_header_matches(path: &Path, session_id: &str) -> Result<bool, ProtocolFailure> {
    let Ok(file) = fs::File::open(path) else {
        return Ok(false);
    };
    let mut bytes = Vec::with_capacity(4096);
    let mut reader = BufReader::new(file).take((MAX_SESSION_HEADER_BYTES + 1) as u64);
    if reader.read_until(b'\n', &mut bytes).is_err() {
        return Ok(false);
    }
    if bytes.len() > MAX_SESSION_HEADER_BYTES {
        return Err(ProtocolFailure::new(
            "pi_session_header_line_too_large",
            "Pi Agent session header exceeds the supported line size.",
            "session/header",
        )
        .with_session(Some(session_id)));
    }
    if bytes.last() == Some(&b'\n') {
        bytes.pop();
        if bytes.last() == Some(&b'\r') {
            bytes.pop();
        }
    }
    let Ok(line) = std::str::from_utf8(&bytes) else {
        return Ok(false);
    };
    Ok(session_header_has_id(line, session_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_cwd() -> PathBuf {
        std::env::temp_dir()
    }

    #[test]
    fn fresh_prompt_flow_completes_with_transitions() {
        let config = ProtocolConfig::from_params(&json!({}), "hello pi", "", Some(&test_cwd()))
            .expect("config");
        let mut protocol = PiProtocol::new(config);
        let init = protocol.initial_request();
        assert_eq!(init["type"], "get_state");

        let effects = protocol.handle_message(json!({
            "type": "response",
            "command": "get_state",
            "success": true,
            "data": {"sessionId": "pi-sess-1"}
        }));
        assert_eq!(effects.len(), 1);
        let ProtocolEffect::Send(prompt_cmd) = &effects[0] else {
            panic!("expected prompt send");
        };
        assert_eq!(prompt_cmd["type"], "prompt");
        assert_eq!(prompt_cmd["message"], "hello pi");

        assert!(protocol
            .handle_message(json!({
                "type": "response",
                "command": "prompt",
                "success": true
            }))
            .is_empty());

        assert!(protocol
            .handle_message(json!({
                "type": "message_update",
                "assistantMessageEvent": {"type": "text_delta", "delta": "hi "}
            }))
            .is_empty());
        assert_eq!(protocol.drain_text_deltas(), vec!["hi ".to_string()]);
        assert!(protocol.drain_text_deltas().is_empty());

        let settled = protocol.handle_message(json!({"type": "agent_settled"}));
        assert!(matches!(
            settled.as_slice(),
            [ProtocolEffect::Send(req)] if req["type"] == "get_last_assistant_text"
        ));

        let state_req = protocol.handle_message(json!({
            "type": "response",
            "command": "get_last_assistant_text",
            "success": true,
            "data": {"text": "hi there"}
        }));
        assert!(matches!(
            state_req.as_slice(),
            [ProtocolEffect::Send(req)] if req["type"] == "get_state"
        ));

        let done = protocol.handle_message(json!({
            "type": "response",
            "command": "get_state",
            "success": true,
            "data": {"sessionId": "pi-sess-1"}
        }));
        let [ProtocolEffect::Complete(outcome)] = done.as_slice() else {
            panic!("expected completion");
        };
        assert_eq!(outcome.output, "hi there");
        assert_eq!(outcome.session_id, "pi-sess-1");
        assert_eq!(outcome.turn_status, "end_turn");
        assert_eq!(
            outcome.transitions.last(),
            Some(&WireStep::Lifecycle(WireStage::Completed))
        );
    }

    #[test]
    fn resumed_switch_session_sets_model_and_thinking_level_before_prompt() {
        let config = ProtocolConfig::from_params(
            &json!({
                "model": "anthropic/claude-sonnet",
                "reasoningEffort": "high",
                "resumeSessionPath": "/tmp/pi-resume.jsonl"
            }),
            "continue",
            "pi-resumed-1",
            Some(&test_cwd()),
        )
        .expect("resume config");
        let mut protocol = PiProtocol::new(config);

        let init = protocol.initial_request();
        assert_eq!(init["type"], "switch_session");
        assert_eq!(init["sessionPath"], "/tmp/pi-resume.jsonl");

        let after_switch = protocol.handle_message(json!({
            "type": "response",
            "command": "switch_session",
            "success": true,
            "data": {"cancelled": false}
        }));
        assert!(matches!(
            after_switch.as_slice(),
            [ProtocolEffect::Send(req)] if req["type"] == "get_state"
        ));

        let after_state = protocol.handle_message(json!({
            "type": "response",
            "command": "get_state",
            "success": true,
            "data": {"sessionId": "pi-resumed-1"}
        }));
        let [ProtocolEffect::Send(set_model)] = after_state.as_slice() else {
            panic!("expected set_model");
        };
        assert_eq!(set_model["type"], "set_model");
        assert_eq!(set_model["provider"], "anthropic");
        assert_eq!(set_model["modelId"], "claude-sonnet");

        let after_model = protocol.handle_message(json!({
            "type": "response",
            "command": "set_model",
            "success": true,
            "data": {"provider": "anthropic", "id": "claude-sonnet"}
        }));
        let [ProtocolEffect::Send(set_thinking)] = after_model.as_slice() else {
            panic!("expected set_thinking_level");
        };
        assert_eq!(set_thinking["type"], "set_thinking_level");
        assert_eq!(set_thinking["level"], "high");

        let after_thinking = protocol.handle_message(json!({
            "type": "response",
            "command": "set_thinking_level",
            "success": true
        }));
        let [ProtocolEffect::Send(prompt_cmd)] = after_thinking.as_slice() else {
            panic!("expected prompt");
        };
        assert_eq!(prompt_cmd["type"], "prompt");
        assert_eq!(prompt_cmd["message"], "continue");
    }

    #[test]
    fn text_delta_streams_while_thinking_delta_does_not_pollute_output() {
        let config =
            ProtocolConfig::from_params(&json!({}), "explain", "", Some(&test_cwd())).unwrap();
        let mut protocol = PiProtocol::new(config);
        let _ = protocol.initial_request();
        let _ = protocol.handle_message(json!({
            "type": "response",
            "command": "get_state",
            "success": true,
            "data": {"sessionId": "pi-delta-1"}
        }));
        let _ = protocol.handle_message(json!({
            "type": "response",
            "command": "prompt",
            "success": true
        }));
        assert!(protocol
            .handle_message(json!({
                "type": "message_update",
                "assistantMessageEvent": {"type": "thinking_start"}
            }))
            .is_empty());
        assert!(protocol
            .handle_message(json!({
                "type": "message_update",
                "assistantMessageEvent": {"type": "thinking_delta", "delta": "internal reasoning"}
            }))
            .is_empty());
        assert!(protocol.drain_text_deltas().is_empty());
        assert!(protocol.output.is_empty());

        let _ = protocol.handle_message(json!({
            "type": "message_update",
            "assistantMessageEvent": {"type": "text_delta", "delta": "visible answer"}
        }));
        assert_eq!(
            protocol.drain_text_deltas(),
            vec!["visible answer".to_string()]
        );
        assert_eq!(protocol.output, "visible answer");
    }

    #[test]
    fn extension_ui_request_encodes_response_and_cancel() {
        let config =
            ProtocolConfig::from_params(&json!({}), "hello", "", Some(&test_cwd())).unwrap();
        let mut protocol = PiProtocol::new(config);
        let effects = protocol.handle_message(json!({
            "type": "extension_ui_request",
            "id": "ui-1",
            "method": "select",
            "title": "Pick one",
            "message": "Choose option",
            "options": ["alpha", "beta"]
        }));
        let [ProtocolEffect::Interact(pending)] = effects.as_slice() else {
            panic!("expected Interact effect");
        };
        assert_eq!(pending.id, json!("ui-1"));
        assert_eq!(pending.method, "select");
        assert_eq!(pending.title.as_deref(), Some("Pick one"));
        assert_eq!(pending.message.as_deref(), Some("Choose option"));
        assert_eq!(pending.options, vec!["alpha", "beta"]);

        let reply = pending
            .encode_extension_ui_response(&json!({"selected": "beta"}))
            .unwrap();
        assert_eq!(
            reply,
            json!({
                "type": "extension_ui_response",
                "id": "ui-1",
                "value": "beta"
            })
        );
        assert_eq!(
            pending.encode_extension_ui_cancel(),
            json!({
                "type": "extension_ui_response",
                "id": "ui-1",
                "cancelled": true
            })
        );
    }

    #[test]
    fn steer_abort_and_jsonl_helpers_round_trip() {
        assert_eq!(decode_jsonl_line("  \n"), Err("invalid_json"));
        assert_eq!(decode_jsonl_line("\r\n"), Ok(None));
        assert_eq!(
            decode_jsonl_line("{\"type\":\"agent_settled\"}\r\n"),
            Ok(Some(json!({"type": "agent_settled"})))
        );

        let steer = encode_steer("steer-1", "focus on tests");
        assert_eq!(
            steer,
            json!({"id": "steer-1", "type": "steer", "message": "focus on tests"})
        );
        let abort = encode_abort("abort-1");
        assert_eq!(abort, json!({"id": "abort-1", "type": "abort"}));

        assert_eq!(
            classify_steer_response(
                &json!({"type": "response", "id": "steer-1", "command": "steer", "success": true}),
                "steer-1"
            ),
            Some(Ok(()))
        );
        assert_eq!(
            classify_steer_response(
                &json!({"type": "response", "id": "steer-1", "command": "steer", "success": false, "error": "busy"}),
                "steer-1"
            ),
            Some(Err("busy".to_string()))
        );
        assert_eq!(
            classify_steer_response(
                &json!({"type": "response", "id": "other", "success": true}),
                "steer-1"
            ),
            None
        );
    }
}
