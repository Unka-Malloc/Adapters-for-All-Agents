//! `a4aa-antigravity` — the `antigravity` dialect descriptor for a4aa's mechanism
//! adaptation engine.
//!
//! One agent, one crate: this package owns only the `antigravity` mechanism
//! surface (hook store, skills/commands/subagents locations, permission and
//! MCP config shapes). It depends on `a4aa` core for the descriptor
//! vocabulary and the shared [`Dialect::adapt`] engine; it depends on no
//! other agent adapter. Install it alone when `antigravity` is the only agent a
//! host drives.
//!
//! [`Dialect::adapt`]: a4aa::Dialect::adapt

pub mod cli_protocol;
mod native;

use a4aa::card::{
    AgentCard, AgentSurface, AttachmentSupport, CliSurface, DetectSurface, FeatureSurface,
    HistoryRoot, InstructionChannel, LiveUsage, ModelCatalog, RuntimeSource, SourceKind, StoreKind,
    UsageSurface,
};
use a4aa::dialect::{
    CommandSurface, McpSurface, PermissionSurface, PluginSurface, SubagentSurface, Target,
};
use a4aa::{AdaptationPlan, AgentSpec, ArtifactScope, Dialect, MechanismSet};
use a4aa::{PromptChannel, StreamMode};

/// Native hook evidence and wire adaptation for this card.
pub fn hook_ops() -> &'static dyn a4aa::hooks::HookOps {
    &a4aa::hooks::harnesses::ANTIGRAVITY
}

/// Bounded reads over a caller-authorized artifact.
pub fn artifact_ops() -> &'static dyn a4aa::artifact::ArtifactOps {
    card()
}

/// Restricted fresh, tool-disabled launch evidence.
pub fn review_ops() -> &'static dyn a4aa::review::ReviewOps {
    card()
}

pub use native::{native, NATIVE};

/// The raw hook surface owned by this external agent: configuration
/// location, native event table and response packet shape.
pub const HOOKS: a4aa::hooks::RawHookSurface = a4aa::hooks::RawHookSurface {
    surface: a4aa::hooks::harnesses::ANTIGRAVITY.surface,
    config_path: a4aa::hooks::harnesses::ANTIGRAVITY.config_path,
    native_status: a4aa::hooks::harnesses::ANTIGRAVITY.native_status,
    native_note: a4aa::hooks::harnesses::ANTIGRAVITY.native_note,
    native_events: &[
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::SessionStart, "SessionStart"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PreToolUse, "PreToolUse"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PostToolUse, "PostToolUse"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::UserPromptSubmit, "PreInvocation"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PostAgentResponse, "PostInvocation"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::Stop, "Stop"),
    ],
    response: a4aa::hooks::HookResponseFormat::NAMED_BUNDLE_JSON,
};

/// The raw hook surface, matching the crate's `dialect()`/`card()`/`native()` accessors.
pub const fn hooks() -> a4aa::hooks::RawHookSurface {
    HOOKS
}

/// The Antigravity CLI's managed customization surfaces.
pub const DIALECT: Dialect = Dialect {
    id: "antigravity",
    hooks: HOOKS.surface,
    rules: Some(Target {
        scope: ArtifactScope::Project,
        path: "GEMINI.md",
    }),
    skills_dir: Some(".gemini/antigravity-cli/skills"),
    commands: CommandSurface::MarkdownDir(".gemini/config/workflows"),
    subagents: SubagentSurface::MarkdownDir(".gemini/config/agents"),
    plugins: PluginSurface::None,
    permissions: PermissionSurface::None,
    mcp: McpSurface::JsonMerge {
        file: ".gemini/config/mcp_config.json",
        scope: ArtifactScope::UserHome,
        key: "mcpServers",
        adapted: true,
    },
    native_profiles: false,
};

/// Adapt semantic declarations into the `antigravity` artifact plan. Equivalent to
/// `a4aa::adapt(&DIALECT, set)` — this free function is the entire public
/// surface most hosts need.
pub fn adapt(set: &MechanismSet) -> AdaptationPlan {
    DIALECT.adapt(set)
}

/// The descriptor itself, for hosts that compose over `&'static Dialect`
/// (registries, `a4aa-dialects`-style lookup tables).
pub const fn dialect() -> &'static Dialect {
    &DIALECT
}

/// The Antigravity agent card. `agy --print --output-format stream-json`
/// is the native headless lane: `--model`, `--effort`, `--mode` on argv,
/// `--conversation {sessionId}` resumes, `conversation_id` binds the
/// session, `result`/`result.usage` select the turn. The former
/// `agy_acp_server.par` ACP bundle is an external plugin binary and is
/// not a card surface.
pub const AGENT: AgentCard = AgentCard {
    id: "antigravity",
    label: "Antigravity",
    dialect: &DIALECT,
    surface: AgentSurface::Cli(CliSurface {
        review: a4aa::CliReview::UNSUPPORTED,
        args: &[
            "--print",
            "{prompt}",
            "--output-format",
            "stream-json",
            "--model",
            "{model}",
            "--effort",
            "{effort}",
            "--mode",
            "{mode}",
        ],
        trusted_workspace_args: &["--add-dir", "{cwd}"],
        prompt_channel: PromptChannel::ArgOnly,
        stream: StreamMode::Stdio,
        resume_spawn_args: &[],
        resume_args: &["--conversation", "{sessionId}"],
        stdin_template: None,
        json_lines: true,
        session_id_path: Some("conversation_id"),
        open_args: &[],
        binding_file_env: None,
        binding_receipt_shape: a4aa::BindingReceiptShape::SessionId,
        result_selector: Some("result"),
        result_selector_field: Some("event"),
        result_path: Some("result.response"),
        usage_path: Some("result.usage"),
        spawn_args: &[],
        effort_model_suffixes: &[],
    }),
    alternates: &[],
    detect: DetectSurface {
        binaries: &["agy"],
        processes: &["agy.exe", "agy"],
        binary_dirs: &[],
        config: &[
            "{home}/.gemini/antigravity-cli/settings.json",
            "{home}/.gemini/config/hooks.json",
            "{home}/.gemini/config/mcp_config.json",
        ],
        detection: &["{home}/.gemini/antigravity-cli"],
        apps: &[],
        // One drivable channel: the standalone `agy` CLI. The desktop
        // bundle ships only IDE helpers (`agy-desktop-*`,
        // `language_server`) and no lane-drivable CLI runtime, so it is
        // a detection marker, not a declared runtime source.
        sources: &[RuntimeSource {
            id: "cli",
            kind: SourceKind::Cli,
            label: "AGY CLI",
            path_binaries: &["agy"],
            binaries: &["agy"],
            binary_dirs: &[],
            apps: &[],
        }],
    },
    features: FeatureSurface {
        instructions: InstructionChannel::Compose,
        execution_modes: &["accept-edits", "auto", "plan"],
        // Headless approval is governed by the user's settings. The CLI
        // cannot accept a per-request permission preset except by globally
        // approving every tool with `--dangerously-skip-permissions`.
        permission_modes: &[],
        permission_default: None,
        seatbelted_permission: None,
        attachments: AttachmentSupport::None,
        effort: true,
        steer: false,
        models: ModelCatalog::CliArgs(&["models"]),
    },
    usage: UsageSurface {
        live: Some(LiveUsage {
            event: "result",
            path: "result.usage",
        }),
        transcript: None,
        hosted: None,
    },
    history: &[HistoryRoot {
        path: "{home}/.gemini/antigravity-cli",
        kind: "antigravity-cli-session-store",
        store: StoreKind::Directory,
    }],
};
/// The raw context-store surface published by this agent.
pub const CONTEXT: a4aa::context::ContextSurface = a4aa::context::ContextSurface {
    roots: AGENT.history,
};

/// Locate and read primitive context artifacts through this agent's raw surface.
pub const fn context() -> a4aa::context::ContextSurface {
    CONTEXT
}

/// The native statistics surface published for one-way analytics readers.
pub const STATISTICS: a4aa::stats::StatisticsSurface =
    a4aa::stats::StatisticsSurface::from_usage(AGENT.usage);

/// The native statistics surface, matching the crate's other descriptor accessors.
pub const fn statistics() -> a4aa::stats::StatisticsSurface {
    STATISTICS
}

/// The full card, for hosts that compose over `&'static AgentCard`.
pub const fn card() -> &'static AgentCard {
    &AGENT
}

/// The materialized runtime spec — `Adapter::new(spec())` is the entire
/// launch path for hosts that keep no spec table of their own.
pub fn spec() -> AgentSpec {
    AGENT.spec()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialect_reports_identity() {
        let set = MechanismSet::default();
        let plan = adapt(&set);
        assert_eq!(plan.dialect, "antigravity");
        assert!(plan.artifacts.is_empty());
    }
}

#[cfg(test)]
mod card_tests {
    use super::*;

    #[test]
    fn card_matches_dialect_identity() {
        assert_eq!(AGENT.id, DIALECT.id);
        assert!(std::ptr::eq(AGENT.dialect, &DIALECT));
    }

    #[test]
    fn spec_materializes_the_stream_json_cli() {
        let spec = spec();
        assert_eq!(spec.command.program, "agy");
        let a4aa::LaneSpec::Cli(cli) = spec.lane else {
            panic!("antigravity drives the cli lane")
        };
        assert!(cli.args.iter().any(|arg| arg == "--print"));
        assert!(cli.args.iter().any(|arg| arg == "stream-json"));
        assert!(cli.args.iter().any(|arg| arg == "--effort"));
        assert!(cli.args.iter().any(|arg| arg == "{effort}"));
        assert_eq!(
            cli.resume_args,
            vec!["--conversation".to_owned(), "{sessionId}".to_owned()]
        );
        assert_eq!(cli.session_id_path.as_deref(), Some("conversation_id"));
        assert_eq!(AGENT.detect.binaries, &["agy"]);
        assert!(AGENT.alternates.is_empty());
    }

    #[test]
    fn profile_capabilities_are_truthful_and_paths_are_current() {
        assert_eq!(DIALECT.skills_dir, Some(".gemini/antigravity-cli/skills"));
        assert!(matches!(
            DIALECT.commands,
            CommandSurface::MarkdownDir(".gemini/config/workflows")
        ));
        assert!(matches!(
            DIALECT.subagents,
            SubagentSurface::MarkdownDir(".gemini/config/agents")
        ));
        assert!(matches!(DIALECT.permissions, PermissionSurface::None));
        assert_eq!(
            AGENT.features.execution_modes,
            &["accept-edits", "auto", "plan"]
        );
        assert!(AGENT.features.permission_modes.is_empty());
        assert_eq!(AGENT.features.permission_default, None);
        assert_eq!(AGENT.features.models, ModelCatalog::CliArgs(&["models"]));
        assert_eq!(AGENT.detect.binaries, &["agy"]);
        assert!(AGENT
            .detect
            .config
            .contains(&"{home}/.gemini/config/mcp_config.json"));
    }

    #[test]
    fn the_standalone_cli_is_the_only_runtime_source() {
        let [cli] = AGENT.detect.sources else {
            panic!("antigravity declares exactly the cli channel")
        };
        assert_eq!(cli.id, "cli");
        assert_eq!(cli.kind, a4aa::SourceKind::Cli);
        assert_eq!(cli.path_binaries, ["agy"]);
        // The desktop bundle ships no lane-drivable CLI runtime, so no
        // desktop-app source is declared.
        assert!(cli.binary_dirs.is_empty());
        assert!(cli.apps.is_empty());
    }
}

#[cfg(test)]
mod raw_surface_contract_tests {
    use super::*;

    #[test]
    fn raw_surfaces_are_structured_and_project_the_agent_card() {
        assert_eq!(context().roots, AGENT.history);
        assert!(!context().roots.is_empty());
        let home = if cfg!(windows) {
            std::path::Path::new(r"C:\a4aa-test-home")
        } else {
            std::path::Path::new("/a4aa-test-home")
        };
        for located in context().locate(home) {
            let path = located.path.to_string_lossy();
            assert!(located.path.is_absolute(), "unresolved context root {path}");
            assert!(!path.contains('{'), "unexpanded root token in {path}");
        }
        a4aa::hooks::validate_raw_hook_surface(&hooks()).unwrap();
        a4aa::stats::validate_statistics_surface(&statistics(), &context()).unwrap();
        assert_eq!(statistics().live, AGENT.usage.live);
        assert_eq!(statistics().transcript, AGENT.usage.transcript);
        assert_eq!(statistics().hosted, AGENT.usage.hosted);
        if let Some(spec) = statistics().sqlite_usage_spec() {
            let spec = spec.expect("sqlite usage declaration parses");
            assert!(context().roots.iter().any(|root| root.kind == spec.root));
        }
    }
}
