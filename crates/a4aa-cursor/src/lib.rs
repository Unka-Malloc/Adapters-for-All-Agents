//! `a4aa-cursor` — the `cursor` dialect descriptor for a4aa's mechanism
//! adaptation engine.
//!
//! One agent, one crate: this package owns only the `cursor` mechanism
//! surface (hook store, skills/commands/subagents locations, permission and
//! MCP config shapes). It depends on `a4aa` core for the descriptor
//! vocabulary and the shared [`Dialect::adapt`] engine; it depends on no
//! other agent adapter. Install it alone when `cursor` is the only agent a
//! host drives.
//!
//! [`Dialect::adapt`]: a4aa::Dialect::adapt

mod native;

use a4aa::card::{
    AgentCard, AgentSurface, AttachmentSupport, CliSurface, DetectSurface, FeatureSurface,
    HistoryRoot, InstructionChannel, LiveUsage, ModelCatalog, OsPath, StoreKind, UsageSurface,
};
use a4aa::dialect::{
    CommandSurface, McpSurface, PermissionSurface, PluginSurface, SubagentSurface, Target,
};
use a4aa::{AdaptationPlan, AgentSpec, ArtifactScope, Dialect, MechanismSet};
use a4aa::{PromptChannel, StreamMode};

/// Native hook evidence and wire adaptation for this card.
pub fn hook_ops() -> &'static dyn a4aa::hooks::HookOps {
    &a4aa::hooks::harnesses::CURSOR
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
    surface: a4aa::hooks::harnesses::CURSOR.surface,
    config_path: a4aa::hooks::harnesses::CURSOR.config_path,
    native_status: a4aa::hooks::harnesses::CURSOR.native_status,
    native_note: a4aa::hooks::harnesses::CURSOR.native_note,
    native_events: &[
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::SessionStart, "sessionStart"),
        a4aa::hooks::native_hook_event(
            a4aa::hooks::HookEvent::UserPromptSubmit,
            "beforeSubmitPrompt",
        ),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PreToolUse, "preToolUse"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PostToolUse, "postToolUse"),
        a4aa::hooks::native_hook_event(
            a4aa::hooks::HookEvent::PostToolUseFailure,
            "postToolUseFailure",
        ),
        a4aa::hooks::native_hook_event(
            a4aa::hooks::HookEvent::PreShellExec,
            "beforeShellExecution",
        ),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PreMcpExec, "beforeMCPExecution"),
        a4aa::hooks::native_hook_event(
            a4aa::hooks::HookEvent::PostAgentResponse,
            "afterAgentResponse",
        ),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::Stop, "stop"),
    ],
    response: a4aa::hooks::HookResponseFormat::FLAT_JSON,
};

/// The raw hook surface, matching the crate's `dialect()`/`card()`/`native()` accessors.
pub const fn hooks() -> a4aa::hooks::RawHookSurface {
    HOOKS
}

/// The `cursor` dialect: Cursor flat hooks.json, .mdc rules, skills, commands, subagents, cli-config permissions, mcp.json.
pub const DIALECT: Dialect = Dialect {
    id: "cursor",
    hooks: HOOKS.surface,
    rules: Some(Target {
        scope: ArtifactScope::Project,
        path: ".cursor/rules/a4aa.mdc",
    }),
    skills_dir: Some(".cursor/skills"),
    commands: CommandSurface::MarkdownDir(".cursor/commands"),
    subagents: SubagentSurface::MarkdownDir(".cursor/agents"),
    plugins: PluginSurface::None,
    permissions: PermissionSurface::JsonMerge {
        file: ".cursor/cli-config.json",
        at: "permissions",
        mode_key: None,
    },
    mcp: McpSurface::JsonMerge {
        file: ".cursor/mcp.json",
        scope: ArtifactScope::UserHome,
        key: "mcpServers",
        adapted: false,
    },
    native_profiles: false,
};

/// Adapt semantic declarations into the `cursor` artifact plan. Equivalent to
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

/// The `cursor` agent card. `cursor-agent` does not expose an ACP subcommand;
/// `cursor-agent --print --output-format stream-json` is the verified headless
/// lane, streaming NDJSON events over stdout while `create-chat` initializes
/// new sessions.
pub const AGENT: AgentCard = AgentCard {
    id: "cursor",
    label: "Cursor",
    dialect: &DIALECT,
    surface: AgentSurface::Cli(CliSurface {
        review: a4aa::CliReview::UNSUPPORTED,
        spawn_args: &[],
        args: &[
            "--print",
            "--output-format",
            "stream-json",
            "--stream-partial-output",
            "--workspace",
            "{cwd}",
            "--resume",
            "{sessionId}",
            "{prompt}",
            "--model",
            "{model}",
        ],
        // cursor refuses an untrusted workspace, so `--trust` is not in
        // the default argv: hosts opt in through
        // `spec_trusting_workspace()` for the directory they dispatch
        // (`--workspace {cwd}` binds the grant to that directory only).
        trusted_workspace_args: &["--trust"],
        prompt_channel: PromptChannel::ArgOnly,
        stream: StreamMode::Pty,
        resume_spawn_args: &[],
        resume_args: &[],
        stdin_template: None,
        json_lines: true,
        session_id_path: Some("session_id"),
        usage_path: None,
        open_args: &["create-chat"],
        binding_file_env: None,
        binding_receipt_shape: a4aa::BindingReceiptShape::SessionId,
        result_selector: Some("result"),
        result_selector_field: None,
        result_path: Some("result"),
        // Reasoning effort lives inside the model id (`cursor-grok-4.6-high`);
        // `--model` is effort's carrier on this CLI.
        effort_model_suffixes: &[
            "minimal",
            "none",
            "low",
            "medium",
            "high",
            "extra-high",
            "xhigh",
            "max",
        ],
    }),
    alternates: &[],
    detect: DetectSurface {
        binaries: &["cursor-agent", "cursor"],
        processes: &["cursor-agent.exe", "cursor-agent", "cursor.exe", "cursor"],
        binary_dirs: &[
            OsPath {
                path: "/Applications/Cursor.app/Contents/Resources/app/bin",
                oses: &["macos"],
            },
            OsPath {
                path: "{home}/Applications/Cursor.app/Contents/Resources/app/bin",
                oses: &["macos"],
            },
            OsPath {
                path: "{home}/.local/share/cursor-agent",
                oses: &[],
            },
        ],
        config: &[
            "{home}/Library/Application Support/Cursor/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json",
            "{appdata}/Cursor/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json",
            "{xdg_config}/Cursor/User/globalStorage/saoudrizwan.claude-dev/settings/cline_mcp_settings.json",
        ],
        detection: &[
            "{home}/Library/Application Support/Cursor",
            "{appdata}/Cursor",
            "{xdg_config}/Cursor",
        ],
        apps: &[
            OsPath {
                path: "/Applications/Cursor.app/Contents/MacOS/Cursor",
                oses: &["macos"],
            },
            OsPath {
                path: "{home}/Applications/Cursor.app/Contents/MacOS/Cursor",
                oses: &["macos"],
            },
        ],
        sources: &[],
    },
    features: FeatureSurface {
        instructions: InstructionChannel::Compose,
        execution_modes: &[],
        permission_modes: &[],
        permission_default: None,
        seatbelted_permission: None,
        attachments: AttachmentSupport::None,
        effort: true,
        steer: false,
        models: ModelCatalog::None,
    },
    usage: UsageSurface {
        // The ACP surface streams `usage_update` session updates; local
        // chat stores carry no counters and the hosted usage-events feed
        // remains the accounting ledger.
        live: Some(LiveUsage {
            event: "session/update",
            path: "usage",
        }),
        transcript: None,
        hosted: Some("https://cursor.com/api/dashboard/get-filtered-usage-events"),
    },
    history: &[
        HistoryRoot {
            path: "{home}/.cursor/agents",
            kind: "cursor-agents",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{home}/.cursor/chats",
            kind: "cursor-cli-chats",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{home}/.cursor/projects",
            kind: "cursor-cli-projects",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{home}/Library/Application Support/Cursor/User/workspaceStorage",
            kind: "cursor-workspace-storage",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{home}/Library/Application Support/Cursor/User/globalStorage",
            kind: "cursor-global-storage",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{appdata}/Cursor/User/workspaceStorage",
            kind: "cursor-workspace-storage",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{appdata}/Cursor/User/globalStorage",
            kind: "cursor-global-storage",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{xdg_config}/Cursor/User/workspaceStorage",
            kind: "cursor-workspace-storage",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{xdg_config}/Cursor/User/globalStorage",
            kind: "cursor-global-storage",
            store: StoreKind::Directory,
        },
    ],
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
        assert_eq!(plan.dialect, "cursor");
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
        assert_eq!(spec.command.program, "cursor-agent");
        let a4aa::LaneSpec::Cli(cli) = spec.lane else {
            panic!("cursor drives the cli lane")
        };
        assert!(cli.args.iter().any(|arg| arg == "--print"));
        assert_eq!(cli.open_args, vec!["create-chat"]);
        assert!(cli.json_lines);
        assert_eq!(cli.session_id_path.as_deref(), Some("session_id"));
        assert!(cli.capabilities().session_resume);
        assert!(cli.capabilities().cancellation);
    }

    #[test]
    fn history_declares_the_ide_stores_under_every_platform_home() {
        for kind in ["cursor-workspace-storage", "cursor-global-storage"] {
            let homes: Vec<_> = AGENT
                .history
                .iter()
                .filter(|root| root.kind == kind)
                .map(|root| root.path.split('/').next().unwrap())
                .collect();
            assert_eq!(homes, ["{home}", "{appdata}", "{xdg_config}"], "{kind}");
        }
    }

    #[test]
    fn usage_points_at_the_hosted_ledger() {
        assert!(AGENT.usage.transcript.is_none());
        assert_eq!(
            AGENT.usage.hosted,
            Some("https://cursor.com/api/dashboard/get-filtered-usage-events")
        );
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
