//! Turn request parameter parsing and validation for Claude Code `stream-json`.

use super::failure::ProtocolFailure;
use serde_json::Value;
use std::path::Path;
use uuid::Uuid;

pub const MAX_ALLOWED_TOOLS: usize = 64;

/// Normalized turn parameters for a Claude Code `stream-json` execution.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DriverConfig {
    pub prompt: String,
    pub requested_session_id: String,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_mode: Option<String>,
    pub allowed_tools: Option<String>,
    pub private_instructions: Option<String>,
    pub turn_id: String,
}

impl From<&DriverConfig> for DriverConfig {
    fn from(config: &DriverConfig) -> Self {
        config.clone()
    }
}

impl DriverConfig {
    /// Parse and validate turn parameters against the published `claude` card.
    pub fn from_params(
        params: &Value,
        prompt: &str,
        session_id: &str,
        _cwd: Option<&Path>,
    ) -> Result<Self, ProtocolFailure> {
        if prompt.trim().is_empty() {
            return Err(ProtocolFailure::new(
                "claude_code_empty_prompt",
                "Claude Code requires a non-empty message.",
                "request/validate",
            ));
        }
        let private_instructions = text_param(
            params,
            &[
                "privateInstructions",
                "private_instructions",
                "appendSystemPrompt",
            ],
        );
        let reasoning_effort = text_param(params, &["reasoningEffort", "reasoning_effort"]);
        if reasoning_effort.as_deref().is_some_and(|value| {
            !matches!(
                value,
                "low" | "medium" | "high" | "xhigh" | "max" | "ultracode"
            )
        }) {
            return Err(ProtocolFailure::new(
                "claude_code_invalid_effort",
                "Claude Code does not support the requested effort level.",
                "request/validate",
            ));
        }
        let permission_mode = text_param(
            params,
            &[
                "permissionMode",
                "permission_mode",
                "approvalPolicy",
                "approval_policy",
            ],
        )
        .map(|value| normalize_permission_mode(&value));

        let allowed_tools = params
            .get("allowedTools")
            .or_else(|| params.get("allowed-tools"))
            .and_then(Value::as_array)
            .map(|tools| {
                tools
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .collect::<Vec<_>>()
            })
            .filter(|values| !values.is_empty())
            .map(|values| {
                if values.len() > MAX_ALLOWED_TOOLS {
                    return Err(ProtocolFailure::new(
                        "claude_code_allowed_tools_unsupported",
                        "Claude Code accepts at most 64 allowed tools in one launch; the requested allowlist cannot be executed and is not reported as applied.",
                        "request/validate",
                    ));
                }
                Ok(values.join(","))
            })
            .transpose()?;

        if permission_mode
            .as_deref()
            .is_some_and(|value| !crate::AGENT.features.permission_modes.contains(&value))
        {
            return Err(ProtocolFailure::new(
                "claude_code_invalid_permission_mode",
                "Claude Code does not support the requested permission mode.",
                "request/validate",
            ));
        }

        Ok(Self {
            prompt: prompt.to_string(),
            requested_session_id: session_id.trim().to_string(),
            model: text_param(params, &["model", "modelId"]),
            reasoning_effort,
            permission_mode,
            allowed_tools,
            private_instructions,
            turn_id: Uuid::new_v4().to_string(),
        })
    }

    /// Outbound NDJSON `user` frame carrying this config's prompt.
    pub fn stdin_message(&self) -> Value {
        super::parser::user_message_frame(&self.prompt)
    }
}

/// Normalize cross-agent approval/permission aliases into Claude Code CLI
/// `--permission-mode` presets.
pub fn normalize_permission_mode(raw: &str) -> String {
    match raw {
        "manual" => "manual".to_string(),
        "on-request" => "default".to_string(),
        "never" => "dontAsk".to_string(),
        other => other.to_string(),
    }
}

fn text_param(params: &Value, keys: &[&str]) -> Option<String> {
    keys.iter()
        .find_map(|key| params.get(*key).and_then(Value::as_str))
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}
