//! Effective settings and capability probe descriptors for Claude Code.

use serde_json::Value;

/// Effective settings reported by `system`/`init` or derived from launch config.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct EffectiveSettings {
    pub cwd: Option<String>,
    pub model: Option<String>,
    pub reasoning_effort: Option<String>,
    pub permission_mode: Option<String>,
    pub sandbox: Option<Value>,
    pub approval_policy: Option<Value>,
}

/// Capabilities reported by a Claude Code CLI probe.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CapabilityProbe {
    pub available: bool,
    pub version_command_ok: bool,
    pub help_command_ok: bool,
    pub stdin_prompt: bool,
    pub structured_stream: bool,
    pub new_session: bool,
    pub resume_session: bool,
    pub model: bool,
    pub reasoning_effort: bool,
    pub permission_mode: bool,
    pub interactive_approval_events: bool,
}

impl CapabilityProbe {
    /// Standard capability facts for a live `stream-json` CLI binary.
    pub fn official(version_command_ok: bool, help_command_ok: bool) -> Self {
        Self {
            available: version_command_ok || help_command_ok,
            version_command_ok,
            help_command_ok,
            stdin_prompt: true,
            structured_stream: true,
            new_session: true,
            resume_session: true,
            model: true,
            reasoning_effort: true,
            permission_mode: true,
            interactive_approval_events: false,
        }
    }
}
