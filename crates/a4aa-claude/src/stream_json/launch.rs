//! Launch identity and CLI argv builder for bidirectional `stream-json`.

use super::params::DriverConfig;
use super::settings::EffectiveSettings;
use serde_json::Value;
use std::path::{Path, PathBuf};

/// Fixed CLI argv prefix for bidirectional `stream-json` stdio turns.
pub const FIXED_STREAM_ARGS: &[&str] = &[
    "--print",
    "--verbose",
    "--input-format",
    "stream-json",
    "--output-format",
    "stream-json",
    "--include-partial-messages",
    "--permission-prompt-tool",
    "stdio",
];

pub const DEFAULT_PERMISSION_MODE: &str = "bypassPermissions";

/// Process-launch identity for one Claude Code `stream-json` invocation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LaunchIdentity {
    pub executable: String,
    pub cwd: Option<PathBuf>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_mode: Option<String>,
    pub allowed_tools: Option<String>,
    pub private_instructions: Option<String>,
    pub resume_session_id: Option<String>,
}

impl LaunchIdentity {
    /// Construct a launch identity from a validated [`DriverConfig`].
    ///
    /// Leaves `permission_mode` as `None` when the caller omitted one so
    /// `--permission-mode` is passed only on an explicit selection (matching
    /// the `claude` agent card); callers that want an explicit fallback default
    /// may chain [`Self::with_default_permission_mode`].
    pub fn new(executable: &str, config: &DriverConfig, cwd: Option<&Path>) -> Self {
        Self {
            executable: executable.to_string(),
            cwd: cwd.map(Path::to_path_buf),
            model: config.model.clone(),
            reasoning_effort: config.reasoning_effort.clone(),
            permission_mode: config.permission_mode.clone(),
            allowed_tools: config.allowed_tools.clone(),
            private_instructions: config.private_instructions.clone(),
            resume_session_id: (!config.requested_session_id.is_empty())
                .then(|| config.requested_session_id.clone()),
        }
    }

    /// Apply a fallback permission mode when `permission_mode` was omitted.
    pub fn with_default_permission_mode(mut self, default_mode: &str) -> Self {
        if self.permission_mode.is_none() {
            self.permission_mode = Some(default_mode.to_owned());
        }
        self
    }

    /// Whether an existing live process with this identity can serve `config`.
    pub fn compatible_with(
        &self,
        executable: &str,
        config: &DriverConfig,
        cwd: Option<&Path>,
    ) -> bool {
        self.executable == executable
            && self.cwd.as_deref() == cwd
            && config
                .model
                .as_ref()
                .is_none_or(|value| self.model.as_ref() == Some(value))
            && config
                .reasoning_effort
                .as_ref()
                .is_none_or(|value| self.reasoning_effort.as_ref() == Some(value))
            && config
                .permission_mode
                .as_ref()
                .is_none_or(|value| self.permission_mode.as_ref() == Some(value))
            && config
                .allowed_tools
                .as_ref()
                .is_none_or(|value| self.allowed_tools.as_ref() == Some(value))
            && self.private_instructions == config.private_instructions
    }

    /// Build the CLI argument vector (prompt is never placed on argv).
    pub fn args(&self) -> Vec<String> {
        let mut args = FIXED_STREAM_ARGS
            .iter()
            .map(|value| (*value).to_string())
            .collect::<Vec<_>>();
        if let Some(session_id) = self.resume_session_id.as_ref() {
            args.extend(["--resume".to_string(), session_id.clone()]);
        }
        if let Some(model) = self.model.as_ref() {
            args.extend(["--model".to_string(), model.clone()]);
        }
        if let Some(effort) = self.reasoning_effort.as_ref() {
            args.extend(["--effort".to_string(), effort.clone()]);
        }
        if let Some(permission_mode) = self.permission_mode.as_ref() {
            args.extend(["--permission-mode".to_string(), permission_mode.clone()]);
        }
        if let Some(allowed_tools) = self.allowed_tools.as_ref() {
            args.extend(["--allowedTools".to_string(), allowed_tools.clone()]);
        }
        if let Some(instructions) = self.private_instructions.as_ref() {
            args.extend(["--append-system-prompt".to_string(), instructions.clone()]);
        }
        args
    }

    /// Initial effective settings derived from the launch configuration.
    pub fn effective(&self) -> EffectiveSettings {
        EffectiveSettings {
            cwd: self
                .cwd
                .as_ref()
                .map(|path| path.to_string_lossy().to_string()),
            model: self.model.clone(),
            reasoning_effort: self.reasoning_effort.clone(),
            permission_mode: self.permission_mode.clone(),
            sandbox: None,
            approval_policy: self.permission_mode.clone().map(Value::String),
        }
    }
}
