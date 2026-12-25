//! `a4aa-opencode` — the `opencode` dialect descriptor for a4aa's mechanism
//! adaptation engine.
//!
//! One agent, one crate: this package owns only the `opencode` mechanism
//! surface (hook store, skills/commands/subagents locations, permission and
//! MCP config shapes). It depends on `a4aa` core for the descriptor
//! vocabulary and the shared [`Dialect::adapt`] engine; it depends on no
//! other agent adapter. Install it alone when `opencode` is the only agent a
//! host drives.
//!
//! [`Dialect::adapt`]: a4aa::Dialect::adapt

pub mod cli_json;
mod contract;
mod native;

use a4aa::proto::openagent_serve::{ServeErrorCodes, ServeFlavor, ServePolicy};

/// Reserved ports that OpenCode v1 `serve` avoids so peer local daemons never collide.
pub const RESERVED_PORTS: &[u16] = &[
    3000, 4096, 5173, 5494, 7228, 8080, 8443, 17328, 17329, 18765, 18789, 19001, 24189, 58627,
];

/// Operator environment overrides for the OpenCode executable path.
pub const EXECUTABLE_ENVIRONMENT: &[&str] = &["OPENCODE_BIN"];

/// OpenCode v1 loopback HTTP + SSE `serve` endpoint policy.
pub const SERVE_SPEC: ServePolicy = ServePolicy {
    identity: "opencode_serve",
    flavor: ServeFlavor::OpenCodeDirectoryQuery,
    default_port: 24173,
    port_range_span: 16,
    default_host: "127.0.0.1",
    health_path: "/global/health",
    session_probe_path: "/session",
    config_path: "/config",
    provider_path: "/provider",
    state_dir: "opencode-serve",
    state_schema_version: contract::SERVE_STATE,
    default_health_timeout_ms: 45_000,
    reserved_ports: RESERVED_PORTS,
    executable_environment: EXECUTABLE_ENVIRONMENT,
    default_executable: "opencode",
    errors: ServeErrorCodes {
        executable_missing: "opencode_executable_missing",
        port_exhausted: "opencode_serve_port_exhausted",
        start_failed: "opencode_serve_start_failed",
        health_failed: "opencode_serve_health_failed",
        attach_probe_failed: "opencode_serve_attach_probe_failed",
        not_found: "opencode_serve_not_found",
        request_failed: "opencode_serve_request_failed",
        invalid_json: "opencode_serve_invalid_json",
        invalid_state: "opencode_serve_state_invalid",
        stop_failed: "opencode_serve_stop_failed",
    },
};

use a4aa::card::{
    AgentCard, AgentSurface, AlternateLane, AttachmentSupport, DetectSurface, FeatureSurface,
    HistoryRoot, InstructionChannel, ModelCatalog, OsPath, StoreKind, UsageSurface,
};
use a4aa::dialect::{
    CommandSurface, McpSurface, PermissionSurface, PluginSurface, SubagentSurface, Target,
};
use a4aa::{AdaptationPlan, AgentSpec, ArtifactScope, Dialect, MechanismSet};

/// Native hook evidence and wire adaptation for this card.
pub fn hook_ops() -> &'static dyn a4aa::hooks::HookOps {
    &a4aa::hooks::harnesses::OPENCODE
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
    surface: a4aa::hooks::harnesses::OPENCODE.surface,
    config_path: a4aa::hooks::harnesses::OPENCODE.config_path,
    native_status: a4aa::hooks::harnesses::OPENCODE.native_status,
    native_note: a4aa::hooks::harnesses::OPENCODE.native_note,
    native_events: &[
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::SessionStart, "session.created"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PreToolUse, "tool.execute.before"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::PostToolUse, "tool.execute.after"),
        a4aa::hooks::native_hook_event(a4aa::hooks::HookEvent::Idle, "session.idle"),
    ],
    response: a4aa::hooks::HookResponseFormat::OBSERVER_LOG,
};

/// The raw hook surface, matching the crate's `dialect()`/`card()`/`native()` accessors.
pub const fn hooks() -> a4aa::hooks::RawHookSurface {
    HOOKS
}

/// OpenCode's own `error.type` for an exhausted quota or usage allowance.
///
/// The server maps `AI.Error.QuotaExceeded` onto `provider.quota` in its
/// execution-error classifier, so this class — not the wording of the
/// message — decides that a refused turn must surface as
/// `agent_quota_exhausted` and let custody fail over.
///
/// The classification is a terminal label, not a retry: the provider has
/// already refused the turn for exhaustion, and the adapter sends no
/// second request to it. `uncertain_effect` stays set so a caller cannot
/// blind-replay work while the first attempt's effect is unresolved.
pub const QUOTA_REFUSAL_ERROR_TYPES: &[&str] = &["provider.quota"];

/// The `opencode` dialect: OpenCode JS plugin hooks, AGENTS.md, skills, commands, subagents, opencode.json MCP.
pub const DIALECT: Dialect = Dialect {
    id: "opencode",
    hooks: HOOKS.surface,
    rules: Some(Target {
        scope: ArtifactScope::Project,
        path: "AGENTS.md",
    }),
    skills_dir: Some(".opencode/skills"),
    commands: CommandSurface::MarkdownDir(".config/opencode/commands"),
    subagents: SubagentSurface::MarkdownDir(".config/opencode/agents"),
    plugins: PluginSurface::None,
    permissions: PermissionSurface::None,
    mcp: McpSurface::JsonMerge {
        file: ".config/opencode/opencode.json",
        scope: ArtifactScope::UserHome,
        key: "mcp",
        adapted: true,
    },
    native_profiles: false,
};

/// Adapt semantic declarations into the `opencode` artifact plan. Equivalent to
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

/// The `opencode` agent card: the official `opencode acp` NDJSON-stdio
/// surface.
///
/// Surfaces: the agent's own `opencode serve` HTTP server is the primary
/// lane — sessions, prompts and streaming ride its loopback REST API. When
/// the server cannot establish or complete transport, the ordered
/// alternate drops to `opencode acp` (Agent Client Protocol over stdio:
/// `session/new`, `session/load`, `session/prompt`, `session/update`
/// streaming, permission requests, `session/cancel`).
pub const AGENT: AgentCard = AgentCard {
    id: "opencode",
    label: "OpenCode",
    dialect: &DIALECT,
    surface: AgentSurface::Serve {
        // `serve --port 0` binds a free loopback port and announces the
        // endpoint and password on stdout for the lane to discover.
        spawn_args: &["serve", "--port", "0"],
    },
    alternates: &[AlternateLane {
        surface: AgentSurface::Acp {
            // `session/load` is the canonical resume path for an ACP server
            // that already persists sessions; prefer it over re-prompting.
            prefer_load: true,
            spawn_args: &["acp"],
            auth_key: None,
        },
        binary: None,
    }],
    detect: DetectSurface {
        binaries: &["opencode"],
        processes: &["opencode.exe", "opencode"],
        binary_dirs: &[OsPath {
            path: "{home}/.opencode/bin",
            oses: &[],
        }],
        config: &[
            "{xdg_config}/opencode/opencode.jsonc",
            "{home}/.config/opencode/opencode.jsonc",
            "{appdata}/opencode/opencode.jsonc",
        ],
        detection: &[
            "{home}/.config/opencode",
            "{home}/.local/share/opencode",
            "{xdg_config}/opencode",
            "{xdg_data}/opencode",
            "{appdata}/opencode",
        ],
        apps: &[],
        sources: &[],
    },
    features: FeatureSurface {
        // ACP `session/prompt` system guidance arrives through the
        // composed prompt; permission requests are protocol-native.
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
        // ACP `session/update` frames carry the live counter object when
        // the agent reports one.
        live: Some(a4aa::card::LiveUsage {
            event: "session/update",
            path: "usage",
        }),
        transcript: None,
        hosted: None,
    },
    history: &[
        HistoryRoot {
            path: "{home}/.local/share/opencode",
            kind: "opencode-data-store",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{home}/.config/opencode",
            kind: "opencode-config",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{xdg_data}/opencode",
            kind: "opencode-data-store",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{xdg_config}/opencode",
            kind: "opencode-config",
            store: StoreKind::Directory,
        },
        HistoryRoot {
            path: "{appdata}/opencode",
            kind: "opencode-data-store",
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
        assert_eq!(plan.dialect, "opencode");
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
    fn spec_materializes_serve_first_then_acp() {
        let spec = spec();
        assert_eq!(spec.command.program, "opencode");
        assert_eq!(spec.command.args, vec!["serve", "--port", "0"]);
        assert!(matches!(spec.lane, a4aa::LaneSpec::Serve { .. }));
        let fallback = AGENT
            .specs()
            .into_iter()
            .nth(1)
            .expect("opencode declares the acp alternate");
        assert_eq!(fallback.command.args, vec!["acp".to_string()]);
        let a4aa::LaneSpec::Acp { prefer_load, .. } = fallback.lane else {
            panic!("opencode's alternate drives the acp lane")
        };
        assert!(prefer_load);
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
