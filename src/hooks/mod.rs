use serde::{Deserialize, Serialize};
use std::path::{Component, Path, PathBuf};

pub mod harnesses;
mod ops;
pub mod runtime;
pub use runtime::caps;
use serde_json::Value;
pub fn session_key(p: &Value) -> String {
    [
        "session_id",
        "sessionId",
        "conversation_id",
        "conversationId",
        "thread_id",
        "threadId",
        "chat_id",
        "chatId",
        "id",
    ]
    .iter()
    .find_map(|k| p.get(k).and_then(Value::as_str).filter(|s| !s.is_empty()))
    .map(str::to_string)
    .or_else(|| {
        ["session", "conversation", "thread", "chat"]
            .iter()
            .find_map(|k| {
                p.get(k).and_then(|sub| {
                    sub.get("id")
                        .or_else(|| sub.get("session_id"))
                        .and_then(Value::as_str)
                })
            })
            .map(str::to_string)
    })
    .unwrap_or_else(|| "default".into())
}
pub use harnesses::{Harness, NativeStatus};
pub use ops::{native_key, operator, operators, HookDescriptor, HookOps};

// ------------------------- semantic declarations -------------------------

/// Semantic lifecycle event a hook attaches to. Hosts write these names;
/// each dialect emitter maps them onto the agent's native event names or
/// reports the item unsupported.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HookEvent {
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    PostToolUseFailure,
    PermissionRequest,
    /// Turn end — once per turn, not once per session (Claude `Stop`,
    /// Cursor `stop`, Copilot `agentStop`).
    Stop,
    StopFailure,
    SubagentStart,
    SubagentStop,
    Notification,
    /// Before context compaction (Claude `PreCompact`).
    PreCompaction,
    /// After context compaction completes (Devin `PostCompaction`).
    PostCompaction,
    /// Session went idle (opencode `session.idle`).
    Idle,
    /// A teammate/subagent went idle (Claude `TeammateIdle`).
    TeammateIdle,
    /// Cursor's shell-command pre-gate (`beforeShellExecution`).
    PreShellExec,
    /// Cursor's MCP-call pre-gate (`beforeMCPExecution`).
    PreMcpExec,
    /// Fires after each agent response (Cursor `afterAgentResponse`,
    /// Antigravity `PostInvocation`).
    PostAgentResponse,
}

impl HookEvent {
    /// Every installable lifecycle event, in declaration order — the same
    /// union [`runtime::HookEvent::ALL`] carries at runtime, so a binding can
    /// name any point the DSL knows.
    pub const ALL: &'static [HookEvent] = &[
        HookEvent::SessionStart,
        HookEvent::SessionEnd,
        HookEvent::UserPromptSubmit,
        HookEvent::PreToolUse,
        HookEvent::PostToolUse,
        HookEvent::PostToolUseFailure,
        HookEvent::PermissionRequest,
        HookEvent::Stop,
        HookEvent::StopFailure,
        HookEvent::SubagentStart,
        HookEvent::SubagentStop,
        HookEvent::Notification,
        HookEvent::PreCompaction,
        HookEvent::PostCompaction,
        HookEvent::Idle,
        HookEvent::TeammateIdle,
        HookEvent::PreShellExec,
        HookEvent::PreMcpExec,
        HookEvent::PostAgentResponse,
    ];
}

impl From<HookEvent> for runtime::HookEvent {
    /// The install and runtime enums carry the same lifecycle union; the
    /// kebab-case install spelling and the snake_case DSL spelling are two
    /// names for one event.
    fn from(event: HookEvent) -> runtime::HookEvent {
        use runtime::HookEvent as Dsl;
        match event {
            HookEvent::SessionStart => Dsl::SessionStart,
            HookEvent::SessionEnd => Dsl::SessionEnd,
            HookEvent::UserPromptSubmit => Dsl::UserPromptSubmit,
            HookEvent::PreToolUse => Dsl::PreToolUse,
            HookEvent::PostToolUse => Dsl::PostToolUse,
            HookEvent::PostToolUseFailure => Dsl::PostToolUseFailure,
            HookEvent::PermissionRequest => Dsl::PermissionRequest,
            HookEvent::Stop => Dsl::Stop,
            HookEvent::StopFailure => Dsl::StopFailure,
            HookEvent::SubagentStart => Dsl::SubagentStart,
            HookEvent::SubagentStop => Dsl::SubagentStop,
            HookEvent::Notification => Dsl::Notification,
            HookEvent::PreCompaction => Dsl::PreCompaction,
            HookEvent::PostCompaction => Dsl::PostCompaction,
            HookEvent::Idle => Dsl::Idle,
            HookEvent::TeammateIdle => Dsl::TeammateIdle,
            HookEvent::PreShellExec => Dsl::PreShellExec,
            HookEvent::PreMcpExec => Dsl::PreMcpExec,
            HookEvent::PostAgentResponse => Dsl::PostAgentResponse,
        }
    }
}

/// What a hook is for. Dialects that cannot implement the requested intent
/// report `Unsupported`; generated extension observers accept only `Notify`.
/// An observation-only callback must never claim to enforce or rewrite.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HookIntent {
    /// Block or veto (e.g. deny a tool call, keep the agent working).
    #[default]
    Enforce,
    /// Feed hook output back into the agent's context.
    Inject,
    /// Rewrite what the model sees after the event.
    Rewrite,
    /// Observe only; never affects the run.
    Notify,
}

/// One lifecycle hook: a shell command the agent's hook store invokes.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct HookDecl {
    pub event: HookEvent,
    /// Shell command executed by the agent's hook runner.
    pub command: String,
    #[serde(default)]
    pub intent: HookIntent,
    /// Tool-name/pattern filter where the dialect supports matchers.
    #[serde(default)]
    pub matcher: Option<String>,
    /// Seconds the agent should allow the hook to run. Generated code
    /// observers pass it to the spawned process as a millisecond kill
    /// timer; `None` leaves the run unbounded — no engine-imposed bound.
    #[serde(default)]
    pub timeout: Option<u64>,
}

impl HookEvent {
    /// Kebab-case name — the report item suffix and the wire form. Derived
    /// from the serde `kebab-case` rename so the two can never drift.
    pub fn kebab_name(self) -> String {
        match serde_json::to_value(self) {
            Ok(serde_json::Value::String(name)) => name,
            _ => unreachable!("unit variant serializes to its rename string"),
        }
    }

    /// Native key in the Claude-dialect hook store (Claude Code, Codex,
    /// Devin, Command Code, Grok). Exposed so the freshness audit can check
    /// the installation key against the upstream sheet, not just the JSON
    /// rendering. Where the dialect renames an event per host this returns
    /// the Claude spelling; Devin's `PostCompaction` divergence is carried
    /// by its own descriptor, which never declares [`HookEvent::PreCompaction`]
    /// or shares Claude's `PostCompact` row.
    pub fn claude_name(self) -> &'static str {
        match self {
            HookEvent::SessionStart => "SessionStart",
            HookEvent::SessionEnd => "SessionEnd",
            HookEvent::UserPromptSubmit => "UserPromptSubmit",
            HookEvent::PreToolUse => "PreToolUse",
            HookEvent::PostToolUse => "PostToolUse",
            HookEvent::PostToolUseFailure => "PostToolUseFailure",
            HookEvent::PermissionRequest => "PermissionRequest",
            HookEvent::Stop => "Stop",
            HookEvent::StopFailure => "StopFailure",
            HookEvent::SubagentStart => "SubagentStart",
            HookEvent::SubagentStop => "SubagentStop",
            HookEvent::Notification => "Notification",
            HookEvent::PreCompaction => "PreCompact",
            // Devin's store uses the full name; Claude's uses PostCompact —
            // the listed surface cannot spell both, so the declaration
            // keeps the reviewed Devin key and Claude's compaction hooks
            // stay undeclared rather than drifting.
            HookEvent::PostCompaction => "PostCompaction",
            HookEvent::Idle => "Idle",
            HookEvent::TeammateIdle => "TeammateIdle",
            HookEvent::PreShellExec => "PreShellExec",
            HookEvent::PreMcpExec => "PreMcpExec",
            HookEvent::PostAgentResponse => "PostAgentResponse",
        }
    }
}

pub fn merge(base: &mut Vec<HookDecl>, overlay: Vec<HookDecl>) {
    for hook in overlay {
        if !base.iter().any(|h| {
            h.event == hook.event && h.command == hook.command && h.matcher == hook.matcher
        }) {
            base.push(hook);
        }
    }
}

pub fn validate(hooks: &[HookDecl]) -> Result<(), &'static str> {
    for hook in hooks {
        if hook.command.trim().is_empty() {
            return Err("hook requires a non-empty command");
        }
    }
    Ok(())
}

// ----------------------------- descriptor ---------------------------------

/// How an agent stores lifecycle hooks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookSurface {
    /// No hook store — every hook reports unsupported.
    None,
    /// Claude dialect: a JSON document deep-merged at `at` with
    /// `{"Event":[{matcher?,hooks:[{type:command,command,timeout}]}]}`.
    /// `events` are the semantic events the store accepts (native names
    /// match 1:1). Used by Claude Code, Codex, Devin and Command Code.
    Claude {
        file: &'static str,
        at: &'static str,
        events: &'static [HookEvent],
    },
    /// Grok's variant: one whole file per hook owner in `dir`, containing
    /// the same Claude-shape fragment.
    ClaudeBundle {
        dir: &'static str,
        events: &'static [HookEvent],
    },
    /// Gemini/Antigravity named bundles merged into one document:
    /// `{"a4aa":{"Event":[{command,timeout,type}],"enabled":true}}`.
    /// `map` translates semantic events to native names.
    NamedBundle {
        file: &'static str,
        map: &'static [(HookEvent, &'static str)],
    },
    /// Cursor's flat store: `{version:1,hooks:{<event>:[{command}]}}`
    /// merged at the document root. `map` translates event names.
    Flat {
        file: &'static str,
        map: &'static [(HookEvent, &'static str)],
    },
    /// Copilot's bundle dialect: the same versioned flat document as
    /// [`HookSurface::Flat`], but one owner file per bundle under `dir`
    /// (`<dir>/<owner>.json`) and command entries spelled the host's way —
    /// `{type:"command",bash,matcher?,timeoutSec?}`. An entry is emitted as
    /// `bash` only: `powershell` is a parallel native field the declaration
    /// language does not carry, so Windows-only scripts stay a host-side
    /// concern, not an invented translation. `map` translates event names.
    FlatBundle {
        dir: &'static str,
        map: &'static [(HookEvent, &'static str)],
    },
    /// Code-extension agents: hooks are generated code units (Pi
    /// extensions, OpenCode plugins), not config.
    Extension {
        file: &'static str,
        kind: ExtensionKind,
        map: &'static [(HookEvent, &'static str)],
    },
}

/// Generated-code dialects for [`HookSurface::Extension`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExtensionKind {
    /// `~/.pi/agent/extensions/*.ts`: `pi.on('<event>', …)`.
    Pi,
    /// `~/.config/opencode/plugins/*.js`: plugin event handlers.
    OpenCode,
}

// ------------------------- raw hook surface -------------------------------

/// Whether the external agent natively offers the hook mechanism A4AA
/// describes. This is a fact about the external surface, not a verdict on a
/// semantic declaration.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookNativeStatus {
    Native,
    NotOffered,
    Unadapted,
    NonNative,
}

/// One row in the agent's native hook-event table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct NativeHookEvent {
    /// A4AA's semantic event vocabulary.
    pub event: HookEvent,
    /// The exact event spelling or object key the external agent uses.
    pub native_name: &'static str,
}

/// Build one native-event table row in a `const` item.
pub const fn native_hook_event(event: HookEvent, native_name: &'static str) -> NativeHookEvent {
    NativeHookEvent { event, native_name }
}

/// Channel through which a hook returns its result to the agent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HookResponseChannel {
    /// No response channel exists; observers only run.
    None,
    /// The hook writes one JSON object on stdout.
    StdoutJson,
    /// The generated observer reports failures to the host diagnostic log;
    /// it has no veto or injection channel.
    HostDiagnosticLog,
    /// The external agent has a hook shape whose response contract has not
    /// been carded yet.
    Unspecified,
}

/// Structured description of a native hook response packet. The schema text
/// is deliberately declarative; exact per-event acceptance remains the
/// external agent's runtime contract.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct HookResponseFormat {
    pub channel: HookResponseChannel,
    pub schema: &'static str,
    pub decision_field: Option<&'static str>,
    pub reason_field: Option<&'static str>,
    pub context_field: Option<&'static str>,
    pub rewrite_field: Option<&'static str>,
}

impl HookResponseFormat {
    pub const NONE: Self = Self {
        channel: HookResponseChannel::None,
        schema: "no hook response channel",
        decision_field: None,
        reason_field: None,
        context_field: None,
        rewrite_field: None,
    };

    pub const CLAUDE_JSON: Self = Self {
        channel: HookResponseChannel::StdoutJson,
        schema: "stdout JSON object: decision?, reason?, systemMessage?, followup_message?, hookSpecificOutput.{hookEventName,additionalContext?,updatedInput?}",
        decision_field: Some("decision"),
        reason_field: Some("reason"),
        context_field: Some("hookSpecificOutput.additionalContext"),
        rewrite_field: Some("hookSpecificOutput.updatedInput"),
    };

    pub const NAMED_BUNDLE_JSON: Self = Self {
        channel: HookResponseChannel::StdoutJson,
        schema: "stdout JSON object keyed by native event: decision/reason/overwrite or injectSteps/terminationBehavior",
        decision_field: Some("decision"),
        reason_field: Some("reason"),
        context_field: Some("injectSteps[].ephemeralMessage"),
        rewrite_field: Some("overwrite"),
    };

    pub const FLAT_JSON: Self = Self {
        channel: HookResponseChannel::StdoutJson,
        schema: "stdout JSON object: continue?, followup_message?, additional_context?",
        decision_field: Some("continue"),
        reason_field: None,
        context_field: Some("additional_context"),
        rewrite_field: None,
    };

    pub const FLAT_BUNDLE_JSON: Self = Self {
        channel: HookResponseChannel::StdoutJson,
        schema: "stdout JSON object with top-level additionalContext?; the remaining Copilot verdict contract is unprobed",
        decision_field: None,
        reason_field: None,
        context_field: Some("additionalContext"),
        rewrite_field: None,
    };

    pub const OBSERVER_LOG: Self = Self {
        channel: HookResponseChannel::HostDiagnosticLog,
        schema: "no structured response; observer failures are diagnostic records with event, command and reason",
        decision_field: None,
        reason_field: Some("reason"),
        context_field: None,
        rewrite_field: None,
    };
}

/// The raw hook contract owned by one external agent adapter: where the
/// hook configuration lives, which native events exist, how response
/// packets are shaped, and the storage descriptor A4AA uses when asked to
/// materialize semantic hooks.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct RawHookSurface {
    pub surface: HookSurface,
    pub config_path: &'static str,
    pub native_status: HookNativeStatus,
    pub native_note: &'static str,
    pub native_events: &'static [NativeHookEvent],
    pub response: HookResponseFormat,
}

impl RawHookSurface {
    /// `true` when the raw event table exactly covers the events the
    /// storage lowering surface can adapt. Unadapted external shapes may
    /// have an empty table while their shape remains uncarded.
    pub fn table_matches_storage(&self) -> bool {
        let expected: Vec<(HookEvent, &'static str)> = match self.surface {
            HookSurface::None => Vec::new(),
            HookSurface::Claude { events, .. } | HookSurface::ClaudeBundle { events, .. } => events
                .iter()
                .copied()
                .map(|event| (event, event.claude_name()))
                .collect(),
            HookSurface::NamedBundle { map, .. }
            | HookSurface::Flat { map, .. }
            | HookSurface::FlatBundle { map, .. }
            | HookSurface::Extension { map, .. } => map.to_vec(),
        };
        let actual: Vec<(HookEvent, &'static str)> = self
            .native_events
            .iter()
            .map(|event| (event.event, event.native_name))
            .collect();
        expected == actual
    }
}

/// Validate the structural coherence of an adapter-owned raw hook surface.
pub fn validate_raw_hook_surface(surface: &RawHookSurface) -> Result<(), &'static str> {
    if !surface.table_matches_storage() {
        return Err("raw hook native event table does not match its storage surface");
    }
    if surface.native_note.trim().is_empty() {
        return Err("raw hook native note is empty");
    }
    for (index, event) in surface.native_events.iter().enumerate() {
        if event.native_name.trim().is_empty() {
            return Err("raw hook native event name is empty");
        }
        if surface.native_events[..index]
            .iter()
            .any(|prior| prior.event == event.event)
        {
            return Err("raw hook native event table duplicates a semantic event");
        }
        if surface.native_events[..index]
            .iter()
            .any(|prior| prior.native_name == event.native_name)
        {
            return Err("raw hook native event table duplicates a native event name");
        }
    }
    match surface.native_status {
        HookNativeStatus::NotOffered
            if surface.surface != HookSurface::None || !surface.native_events.is_empty() =>
        {
            return Err("not-offered hook surface must have no storage or event table");
        }
        HookNativeStatus::Native | HookNativeStatus::NonNative
            if surface.surface == HookSurface::None || surface.native_events.is_empty() =>
        {
            return Err("offered hook surface requires storage and a native event table");
        }
        _ => {}
    }
    if matches!(
        surface.native_status,
        HookNativeStatus::Native | HookNativeStatus::NonNative
    ) && surface.config_path.trim().is_empty()
    {
        return Err("native hook surface requires a config path description");
    }
    if surface.response.schema.trim().is_empty() {
        return Err("raw hook response schema is empty");
    }
    Ok(())
}

#[cfg(test)]
mod raw_surface_validation_tests {
    use super::*;

    const EVENTS: &[NativeHookEvent] = &[
        native_hook_event(HookEvent::SessionStart, "SessionStart"),
        native_hook_event(HookEvent::PreToolUse, "PreToolUse"),
    ];
    const STORAGE_EVENTS: &[HookEvent] = &[HookEvent::SessionStart, HookEvent::PreToolUse];

    fn valid() -> RawHookSurface {
        RawHookSurface {
            surface: HookSurface::Claude {
                file: ".agent/settings.json",
                at: "hooks",
                events: STORAGE_EVENTS,
            },
            config_path: "{home}/.agent/settings.json hooks",
            native_status: HookNativeStatus::Native,
            native_note: "native hooks",
            native_events: EVENTS,
            response: HookResponseFormat::CLAUDE_JSON,
        }
    }

    #[test]
    fn validation_accepts_a_coherent_surface_and_rejects_empty_or_duplicate_events() {
        validate_raw_hook_surface(&valid()).unwrap();
        const EMPTY_NAME: &[NativeHookEvent] = &[native_hook_event(HookEvent::SessionStart, "")];
        let empty_name = RawHookSurface {
            native_events: EMPTY_NAME,
            ..valid()
        };
        assert!(validate_raw_hook_surface(&empty_name).is_err());

        const DUPLICATE_EVENTS: &[NativeHookEvent] = &[
            native_hook_event(HookEvent::SessionStart, "SessionStart"),
            native_hook_event(HookEvent::SessionStart, "Again"),
        ];
        const DUPLICATE_STORAGE: &[HookEvent] = &[HookEvent::SessionStart, HookEvent::SessionStart];
        let duplicate = RawHookSurface {
            surface: HookSurface::Claude {
                file: ".agent/settings.json",
                at: "hooks",
                events: DUPLICATE_STORAGE,
            },
            native_events: DUPLICATE_EVENTS,
            ..valid()
        };
        assert!(validate_raw_hook_surface(&duplicate).is_err());
    }

    #[test]
    fn validation_keeps_offer_status_storage_and_event_table_coherent() {
        let not_offered = RawHookSurface {
            surface: HookSurface::None,
            config_path: "",
            native_status: HookNativeStatus::NotOffered,
            native_events: &[],
            ..valid()
        };
        validate_raw_hook_surface(&not_offered).unwrap();
        let inconsistent = RawHookSurface {
            native_status: HookNativeStatus::NotOffered,
            ..valid()
        };
        assert!(validate_raw_hook_surface(&inconsistent).is_err());
        let missing_table = RawHookSurface {
            native_events: &[],
            surface: HookSurface::None,
            ..valid()
        };
        assert!(validate_raw_hook_surface(&missing_table).is_err());
    }
}

// ----------------------------- plan types ---------------------------------

#[derive(Clone, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WriteMode {
    Create,
    JsonMerge { at: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", try_from = "ArtifactWire")]
pub struct Artifact {
    /// Write target, confined to the home-relative scope — deserialization
    /// holds the same line `InstallationPlan::push` holds at build time.
    pub path: PathBuf,
    pub content: String,
    pub mode: WriteMode,
}

/// The deserialization boundary for [`Artifact`]: a host loading a plan
/// from an untrusted file or IPC message gets the same scope check `push`
/// applies — `..`, absolute, empty and backslash paths never materialize
/// into an `Artifact` at all.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ArtifactWire {
    path: PathBuf,
    content: String,
    mode: WriteMode,
}

impl TryFrom<ArtifactWire> for Artifact {
    type Error = &'static str;

    fn try_from(wire: ArtifactWire) -> Result<Self, Self::Error> {
        match wire.path.to_str() {
            Some(raw) if scope_relative(raw) => Ok(Artifact {
                path: wire.path,
                content: wire.content,
                mode: wire.mode,
            }),
            _ => Err("artifact path escapes its declared scope"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Support {
    Native,
    Adapted,
    Unsupported,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SupportEntry {
    pub item: String,
    pub support: Support,
    #[serde(default)]
    pub note: Option<String>,
}

pub fn scope_relative(path: &str) -> bool {
    if path.is_empty() || path.contains('\\') {
        return false;
    }
    let parsed = Path::new(path);
    !parsed.is_absolute()
        && parsed
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InstallationPlan {
    #[serde(default)]
    pub artifacts: Vec<Artifact>,
    #[serde(default)]
    pub report: Vec<SupportEntry>,
}

impl InstallationPlan {
    pub(crate) fn push(&mut self, path: &str, content: String, mode: WriteMode) {
        if !scope_relative(path) {
            self.report(
                path.to_owned(),
                Support::Unsupported,
                Some("artifact path escapes its declared scope"),
            );
            return;
        }
        self.artifacts.push(Artifact {
            path: PathBuf::from(path),
            content,
            mode,
        });
    }

    pub(crate) fn report(&mut self, item: impl Into<String>, support: Support, note: Option<&str>) {
        self.report.push(SupportEntry {
            item: item.into(),
            support,
            note: note.map(str::to_owned),
        });
    }
}

// ------------------------------- hooks ------------------------------------

pub fn adapt(surface: &HookSurface, hooks: &[HookDecl]) -> InstallationPlan {
    let mut plan = InstallationPlan::default();
    let item = |hook: &HookDecl| format!("hooks.{}", hook.event.kebab_name());
    match surface {
        HookSurface::None => {
            for hook in hooks {
                plan.report(
                    item(hook),
                    Support::Unsupported,
                    Some("no hook surface for this dialect"),
                );
            }
        }
        HookSurface::Claude { file, at, events } => {
            let (emit, missing): (Vec<_>, Vec<_>) =
                hooks.iter().partition(|h| events.contains(&h.event));
            for hook in missing {
                plan.report(
                    item(hook),
                    Support::Unsupported,
                    Some("event not exposed by this agent's hook store"),
                );
            }
            for hook in &emit {
                plan.report(item(hook), Support::Native, None);
            }
            if !emit.is_empty() {
                plan.push(
                    file,
                    serde_json::to_string_pretty(&claude_hook_fragment(&emit)["hooks"])
                        .unwrap_or_default(),
                    WriteMode::JsonMerge { at: at.to_string() },
                );
            }
        }
        HookSurface::ClaudeBundle { dir, events } => {
            let (emit, missing): (Vec<_>, Vec<_>) =
                hooks.iter().partition(|h| events.contains(&h.event));
            for hook in missing {
                plan.report(
                    item(hook),
                    Support::Unsupported,
                    Some("event not exposed by this agent's hook store"),
                );
            }
            for hook in &emit {
                plan.report(item(hook), Support::Native, None);
            }
            if !emit.is_empty() {
                plan.push(
                    &format!("{dir}/a4aa.json"),
                    serde_json::to_string_pretty(&claude_hook_fragment(&emit)).unwrap_or_default(),
                    WriteMode::Create,
                );
            }
        }
        HookSurface::NamedBundle { file, map } => {
            let mut bundle = serde_json::Map::new();
            let mut any = false;
            for hook in hooks {
                match map.iter().find(|(event, _)| *event == hook.event) {
                    Some((_, name)) => {
                        any = true;
                        let mut entry = serde_json::json!({
                            "command": hook.command,
                            "type": "command",
                        });
                        if let Some(timeout) = hook.timeout {
                            entry["timeout"] = serde_json::json!(timeout);
                        }
                        bundle
                            .entry(name.to_string())
                            .or_insert_with(|| serde_json::json!([]))
                            .as_array_mut()
                            .expect("bundle list")
                            .push(entry);
                        plan.report(item(hook), Support::Adapted, None);
                    }
                    None => plan.report(
                        item(hook),
                        Support::Unsupported,
                        Some("no bundle event equivalent"),
                    ),
                }
            }
            if any {
                bundle.insert("enabled".to_owned(), serde_json::json!(true));
                plan.push(
                    file,
                    serde_json::to_string_pretty(&serde_json::json!({"a4aa": bundle}))
                        .unwrap_or_default(),
                    WriteMode::JsonMerge { at: String::new() },
                );
            }
        }
        HookSurface::Flat { file, map } => {
            let mut hooks_map = serde_json::Map::new();
            let mut any = false;
            for hook in hooks {
                match map.iter().find(|(event, _)| *event == hook.event) {
                    Some((_, name)) => {
                        any = true;
                        hooks_map
                            .entry(name.to_string())
                            .or_insert_with(|| serde_json::json!([]))
                            .as_array_mut()
                            .expect("event list")
                            .push(serde_json::json!({ "command": hook.command }));
                        plan.report(item(hook), Support::Adapted, None);
                    }
                    None => plan.report(
                        item(hook),
                        Support::Unsupported,
                        Some("no flat-store event equivalent"),
                    ),
                }
            }
            if any {
                plan.push(
                    file,
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "version": 1, "hooks": hooks_map }),
                    )
                    .unwrap_or_default(),
                    WriteMode::JsonMerge { at: String::new() },
                );
            }
        }
        HookSurface::FlatBundle { dir, map } => {
            let mut hooks_map = serde_json::Map::new();
            let mut any = false;
            for hook in hooks {
                match map.iter().find(|(event, _)| *event == hook.event) {
                    Some((_, name)) => {
                        any = true;
                        let mut entry = serde_json::json!({
                            "type": "command",
                            "bash": hook.command,
                        });
                        if let Some(matcher) = &hook.matcher {
                            entry["matcher"] = serde_json::json!(matcher);
                        }
                        if let Some(timeout) = hook.timeout {
                            entry["timeoutSec"] = serde_json::json!(timeout);
                        }
                        hooks_map
                            .entry(name.to_string())
                            .or_insert_with(|| serde_json::json!([]))
                            .as_array_mut()
                            .expect("event list")
                            .push(entry);
                        plan.report(item(hook), Support::Adapted, None);
                    }
                    None => plan.report(
                        item(hook),
                        Support::Unsupported,
                        Some("no bundle event equivalent"),
                    ),
                }
            }
            if any {
                plan.push(
                    &format!("{dir}/a4aa.json"),
                    serde_json::to_string_pretty(
                        &serde_json::json!({ "version": 1, "hooks": hooks_map }),
                    )
                    .unwrap_or_default(),
                    WriteMode::Create,
                );
            }
        }
        HookSurface::Extension { file, kind, map } => {
            // One admission pass for generated-code observers: intent
            // support and event mapping are dialect-neutral policy with a
            // single authoritative implementation; only the rendering
            // format branches per extension kind.
            let (surface, adapted_note) = match kind {
                ExtensionKind::Pi => ("pi extension", "emitted as a generated pi extension"),
                ExtensionKind::OpenCode => (
                    "opencode plugin",
                    "emitted inside a generated opencode plugin",
                ),
            };
            let mut emitted = Vec::new();
            for hook in hooks {
                if hook.intent != HookIntent::Notify {
                    plan.report(item(hook), Support::Unsupported,
                        Some("generated event observers support Notify only; no veto or output injection"));
                    continue;
                }
                match map.iter().find(|(event, _)| *event == hook.event) {
                    Some((_, event)) => {
                        emitted.push((*event, hook));
                        plan.report(item(hook), Support::Adapted, Some(adapted_note));
                    }
                    None => plan.report(
                        item(hook),
                        Support::Unsupported,
                        Some(&format!("no {surface} event equivalent")),
                    ),
                }
            }
            if !emitted.is_empty() {
                let body = match kind {
                    ExtensionKind::Pi => pi_extension_body(&emitted),
                    ExtensionKind::OpenCode => opencode_plugin_body(&emitted),
                };
                plan.push(file, body, WriteMode::Create);
            }
        }
    }
    plan
}

/// Millisecond bound for one generated observer. The declared bound
/// ([`HookDecl::timeout`], seconds) is carried into the spawn in
/// milliseconds — a hung or slow observer is killed and reported instead
/// of stalling the host's event loop. `None` passes `null`: the
/// declaration carries no bound, so the generated code imposes none.
fn observer_timeout_ms(hook: &HookDecl) -> String {
    match hook.timeout {
        Some(seconds) => format!("{}", seconds.saturating_mul(1000)),
        None => "null".to_owned(),
    }
}

/// Shared observer runner emitted once per generated extension file.
/// `spawn` waits asynchronously so the host's event loop is never blocked;
/// stdout is discarded (`'ignore'`) because an unconsumed stream must never
/// kill an observer for output volume alone; stderr is kept as a bounded
/// excerpt for the failure diagnostic; and the promise resolves only after
/// the run finished so observers on one event still await in order.
/// Observers never veto — a failed run reports the event, command, reason
/// and stderr excerpt to the host log (`console.error`, the extension
/// host's diagnostic channel) once.
///
/// The serialized event reaches the child on stdin, normalized by
/// [`a4aaPayload`]: whichever spelling the host uses for its session id
/// becomes `session_id`, so an `ahe fire` shim (or any session-aware
/// observer) sees distinct sessions instead of one shared "default"
/// state and guard namespace.
///
/// An explicit bound owns the whole process tree: `detached` puts the
/// shell in its own process group and the timer group-kills it, so a
/// descendant that ignored SIGTERM or outlived the shell cannot keep
/// consuming resources after the deadline. The promise settles on `exit`
/// rather than `close` — a pipe-holding grandchild must not pin the
/// awaiting host event — and the diagnostic pipe is released on settle so
/// nothing keeps the event loop alive. An observer declared without a
/// bound runs unbounded exactly as before.
const OBSERVER_RUNNER: &str = "const a4aaPayload = (input) => {\n  const payload = (input && typeof input === 'object') ? { ...input } : {};\n  const props = (payload.properties && typeof payload.properties === 'object') ? payload.properties : {};\n  const session = payload.session_id ?? payload.sessionID ?? payload.sessionId\n    ?? props.session_id ?? props.sessionID ?? props.sessionId;\n  if (session != null && payload.session_id == null) payload.session_id = session;\n  return payload;\n};\nconst a4aaObserve = (command, timeoutMs, event, input) =>\n  new Promise((resolve) => {\n    const child = spawn(command, { shell: true, detached: true, stdio: ['pipe', 'ignore', 'pipe'] });\n    let stderr = '';\n    child.stderr.on('data', (chunk) => { if (stderr.length < 8192) stderr += chunk; });\n    const releasePipe = () => { try { child.stderr.destroy(); } catch {} };\n    const timer = timeoutMs == null ? null : setTimeout(() => {\n      try { process.kill(-child.pid, 'SIGKILL'); } catch { child.kill('SIGKILL'); }\n      releasePipe();\n    }, timeoutMs);\n    let reported = false;\n    const fail = (reason) => {\n      if (reported) return;\n      reported = true;\n      console.error('[a4aa] observer hook failed', { event, command, reason, stderr });\n    };\n    child.stdin.on('error', () => {});\n    child.stdin.end(JSON.stringify(a4aaPayload(input)));\n    child.once('error', (error) => {\n      if (timer) clearTimeout(timer);\n      releasePipe();\n      fail(`spawn: ${String(error)}`);\n      resolve();\n    });\n    child.once('exit', (code, signal) => {\n      if (timer) clearTimeout(timer);\n      releasePipe();\n      if (signal || code !== 0) fail(signal ? `killed by ${signal}` : `exit ${code}`);\n      resolve();\n    });\n  });\n";

/// Pi extension body: one `pi.on` observer per admitted hook, each awaiting
/// [`OBSERVER_RUNNER`].
fn pi_extension_body(emitted: &[(&str, &HookDecl)]) -> String {
    let mut body = String::from("// @a4aa-managed\nimport { spawn } from 'node:child_process';\n");
    body.push_str(OBSERVER_RUNNER);
    body.push_str("export default function (pi) {\n");
    for (event, hook) in emitted {
        let command = serde_json::to_string(&hook.command).unwrap_or_default();
        let timeout = observer_timeout_ms(hook);
        body.push_str(&format!(
            "  pi.on('{event}', async (input) => {{ await a4aaObserve({command}, {timeout}, '{event}', input) }})\n"
        ));
    }
    body.push_str("}\n");
    body
}

/// OpenCode plugin body: one event dispatcher per admitted hook, same
/// fail-open diagnostic contract as [`pi_extension_body`]. The
/// `tool.execute.*` points are not delivered through the generic `event`
/// callback — OpenCode V1 invokes them as top-level plugin callbacks
/// with their own `(input, output)` signature, so each is generated as
/// its own callback that forwards the merged tool payload.
fn opencode_plugin_body(emitted: &[(&str, &HookDecl)]) -> String {
    let mut body = String::from("// @a4aa-managed\nimport { spawn } from 'node:child_process';\n");
    body.push_str(OBSERVER_RUNNER);
    body.push_str("export const a4aaHooks = async () => ({\n  event: async ({ event }) => {\n");
    for (event, hook) in emitted {
        if event.starts_with("tool.execute.") {
            continue;
        }
        let command = serde_json::to_string(&hook.command).unwrap_or_default();
        let timeout = observer_timeout_ms(hook);
        body.push_str(&format!(
            "    if (event.type === '{event}') {{ await a4aaObserve({command}, {timeout}, '{event}', event) }}\n"
        ));
    }
    body.push_str("  },\n");
    for event in ["tool.execute.before", "tool.execute.after"] {
        let hooks: Vec<&&HookDecl> = emitted
            .iter()
            .filter(|(e, _)| *e == event)
            .map(|(_, hook)| hook)
            .collect();
        if hooks.is_empty() {
            continue;
        }
        body.push_str(&format!(
            "  '{event}': async (input, output) => {{\n    const a4aaInput = {{ ...(input ?? {{}}), ...(output ?? {{}}) }};\n"
        ));
        for hook in hooks {
            let command = serde_json::to_string(&hook.command).unwrap_or_default();
            let timeout = observer_timeout_ms(hook);
            body.push_str(&format!(
                "    await a4aaObserve({command}, {timeout}, '{event}', a4aaInput);\n"
            ));
        }
        body.push_str("  },\n");
    }
    body.push_str("})\n");
    body
}

/// Claude-dialect hook fragment: `{"hooks":{"Event":[{matcher?,hooks:
/// [{type:command,command,timeout}]}]}}` grouped per event.
fn claude_hook_fragment(hooks: &[&HookDecl]) -> serde_json::Value {
    let mut events = serde_json::Map::new();
    for hook in hooks {
        let mut command = serde_json::json!({
            "type": "command",
            "command": hook.command,
        });
        if let Some(timeout) = hook.timeout {
            command["timeout"] = serde_json::json!(timeout);
        }
        let mut entry = serde_json::json!({ "hooks": [command] });
        if let Some(matcher) = &hook.matcher {
            entry["matcher"] = serde_json::json!(matcher);
        }
        events
            .entry(hook.event.claude_name().to_owned())
            .or_insert_with(|| serde_json::json!([]))
            .as_array_mut()
            .expect("event list")
            .push(entry);
    }
    serde_json::json!({ "hooks": events })
}
