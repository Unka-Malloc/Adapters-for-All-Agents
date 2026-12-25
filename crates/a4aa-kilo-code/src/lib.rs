//! `a4aa-kilo-code` — the `kilocode` dialect descriptor for a4aa's mechanism
//! adaptation engine.
//!
//! One agent, one crate: this package owns only the Kilo Code mechanism
//! surface (plugin hooks, skills/commands/agents locations, permission and
//! MCP config shapes). It depends on `a4aa` core for the descriptor
//! vocabulary and the shared [`Dialect::adapt`] engine; it depends on no
//! other agent adapter. Install it alone when `kilocode` is the only agent a
//! host drives.
//!
//! Kilo Code's CLI is built on OpenCode, so its surface mirrors the
//! `opencode` dialect with `kilo`-scoped paths: plugins auto-register from
//! `~/.config/kilo/plugin/`, agents/commands/skills live under
//! `~/.config/kilo/` and `.kilo/`, and `kilo.json` merges `mcp` objects.
//!
//! Permissions are deliberately NOT adapted: OpenCode's native
//! `permission` config object maps tool names to actions
//! (`{"edit": "ask", "bash": {"*": "ask", "git status": "allow"}}` — see
//! <https://opencode.ai/docs/permissions/>). The generic `PermissionDecl`
//! allow/deny rule lists have no expressible shape in that schema: merging
//! `{allow, deny}` arrays under `permission` would write keys the runtime
//! never reads — a config that looks constraining but is not enforced.
//! So the surface is declared absent and permission declarations report
//! `Unsupported` (fail closed), exactly like other inexpressible semantics.
//!
//! [`Dialect::adapt`]: a4aa::Dialect::adapt

mod contract;
mod native;

use a4aa::proto::openagent_serve::{ServeErrorCodes, ServeFlavor, ServePolicy};

/// Reserved ports that Kilo Code `serve` avoids so peer local daemons never collide.
pub const RESERVED_PORTS: &[u16] = &[
    3000, 4096, 5173, 7228, 8080, 8443, 17328, 17329, 18765, 18789, 19001, 24173, 24174, 24175,
    24176, 24177, 24178, 24179, 24180, 24181, 24182, 24183, 24184, 24185, 24186, 24187, 24188,
    24189, 58627,
];

/// Operator environment overrides for the Kilo Code executable path.
pub const EXECUTABLE_ENVIRONMENT: &[&str] = &["KILO_BIN", "KILO_PATH", "KILOCODE_PATH"];

/// Kilo Code loopback HTTP + SSE `serve` endpoint policy.
pub const SERVE_SPEC: ServePolicy = ServePolicy {
    identity: "kilo_code_serve",
    flavor: ServeFlavor::KiloCode,
    default_port: 4097,
    port_range_span: 19,
    default_host: "127.0.0.1",
    health_path: "/global/health",
    session_probe_path: "/session",
    config_path: "/config",
    provider_path: "/provider",
    state_dir: "kilo-code-serve",
    state_schema_version: contract::SERVE_STATE,
    default_health_timeout_ms: 45_000,
    reserved_ports: RESERVED_PORTS,
    executable_environment: EXECUTABLE_ENVIRONMENT,
    default_executable: "kilo",
    errors: ServeErrorCodes {
        executable_missing: "kilo_executable_missing",
        port_exhausted: "kilo_code_serve_port_exhausted",
        start_failed: "kilo_code_serve_start_failed",
        health_failed: "kilo_code_serve_health_failed",
        attach_probe_failed: "kilo_code_serve_attach_probe_failed",
        not_found: "kilo_code_serve_not_found",
        request_failed: "kilo_code_serve_request_failed",
        invalid_json: "kilo_code_serve_invalid_json",
        invalid_state: "kilo_code_serve_state_invalid",
        stop_failed: "kilo_code_serve_stop_failed",
    },
};

use a4aa::card::{
    AgentCard, AgentSurface, AttachmentSupport, DetectSurface, FeatureSurface, HistoryRoot,
    InstructionChannel, LiveUsage, ModelCatalog, OsPath, RuntimeSource, SourceKind, StoreKind,
    UsageSurface,
};
use a4aa::dialect::{
    CommandSurface, McpSurface, PermissionSurface, PluginSurface, SubagentSurface, Target,
};
use a4aa::{AdaptationPlan, AgentSpec, ArtifactScope, Dialect, MechanismSet};

/// Native hook evidence and wire adaptation for this card.
pub fn hook_ops() -> &'static dyn a4aa::hooks::HookOps {
    &a4aa::hooks::harnesses::KILO_CODE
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
    surface: a4aa::hooks::harnesses::KILO_CODE.surface,
    config_path: a4aa::hooks::harnesses::KILO_CODE.config_path,
    native_status: a4aa::hooks::harnesses::KILO_CODE.native_status,
    native_note: a4aa::hooks::harnesses::KILO_CODE.native_note,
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

/// The `kilocode` dialect: Kilo plugin hooks, AGENTS.md, skills, command/agent dirs, kilo.json MCP.
/// No permission surface: see the crate-level note on OpenCode's per-tool
/// `permission` schema — the generic allow/deny lists are not expressible
/// in any form the runtime enforces.
pub const DIALECT: Dialect = Dialect {
    id: "kilocode",
    hooks: HOOKS.surface,
    rules: Some(Target {
        scope: ArtifactScope::Project,
        path: "AGENTS.md",
    }),
    skills_dir: Some(".kilo/skills"),
    commands: CommandSurface::MarkdownDir(".config/kilo/command"),
    subagents: SubagentSurface::MarkdownDir(".config/kilo/agents"),
    plugins: PluginSurface::ManifestFile {
        dir: ".config/kilo/plugin",
        extension: ".ts",
    },
    permissions: PermissionSurface::None,
    mcp: McpSurface::JsonMerge {
        file: ".config/kilo/kilo.json",
        scope: ArtifactScope::UserHome,
        key: "mcp",
        adapted: false,
    },
    native_profiles: false,
};

/// Adapt semantic declarations into the `kilocode` artifact plan. Equivalent
/// to `a4aa::adapt(&DIALECT, set)` — this free function is the entire public
/// surface most hosts need.
pub fn adapt(set: &MechanismSet) -> AdaptationPlan {
    DIALECT.adapt(set)
}

/// The descriptor itself, for hosts that compose over `&'static Dialect`
/// (registries, `a4aa-dialects`-style lookup tables).
pub const fn dialect() -> &'static Dialect {
    &DIALECT
}

/// The `kilo` agent card. `kilo acp` is a verified Agent Client Protocol
/// endpoint (the OpenCode-fork stock surface): `loadSession`, session
/// close/fork/list/resume, image and embedded-context prompts, MCP
/// http/sse. Its auth method is a terminal hint (`kilo auth login`), not a
/// key `authenticate` can carry.
pub const AGENT: AgentCard = AgentCard {
    id: "kilocode",
    label: "Kilo Code",
    dialect: &DIALECT,
    surface: AgentSurface::Acp {
        prefer_load: true,
        spawn_args: &["acp"],
        auth_key: None,
    },
    alternates: &[],
    detect: DetectSurface {
        binaries: &["kilo", "kilocode"],
        processes: &["kilo"],
        // The CLI ships inside the versioned VS Code extension
        // (`kilocode.kilo-code-<v>-<platform>/bin/kilo`); resolving the
        // latest extension directory is a host-side scan, not a literal
        // path a card may declare.
        binary_dirs: &[],
        config: &["{home}/.config/kilo/kilo.json"],
        detection: &["{home}/.config/kilo", "{home}/.local/share/kilo"],
        apps: &[],
        sources: &[
            // The marketplace install is the official channel: every
            // versioned extension directory matching the one-segment glob
            // is a candidate of this one channel, and the host ranks them
            // (its own newest-version policy) — discovery enumerates, it
            // does not pick a winner.
            RuntimeSource {
                id: "extension",
                kind: SourceKind::Extension,
                label: "VS Code Extension",
                path_binaries: &[],
                binaries: &["kilo"],
                binary_dirs: &[
                    OsPath {
                        path: "{home}/.vscode/extensions/kilocode.kilo-code-*/bin",
                        oses: &[],
                    },
                    OsPath {
                        path: "{home}/.vscode-insiders/extensions/kilocode.kilo-code-*/bin",
                        oses: &[],
                    },
                    OsPath {
                        path: "{home}/.vscodium/extensions/kilocode.kilo-code-*/bin",
                        oses: &[],
                    },
                ],
                apps: &[],
            },
            RuntimeSource {
                id: "cli",
                kind: SourceKind::Cli,
                label: "Kilo CLI",
                path_binaries: &["kilo", "kilocode"],
                binaries: &["kilo"],
                binary_dirs: &[],
                apps: &[],
            },
        ],
    },
    features: FeatureSurface {
        instructions: InstructionChannel::Compose,
        execution_modes: &[],
        permission_modes: &[],
        permission_default: None,
        seatbelted_permission: None,
        attachments: AttachmentSupport::None,
        // `--variant` carries reasoning effort.
        effort: true,
        steer: false,
        models: ModelCatalog::CliArgs(&["models"]),
    },
    usage: UsageSurface {
        live: Some(LiveUsage {
            event: "session/update",
            path: "usage",
        }),
        transcript: None,
        hosted: None,
    },
    history: &[
        HistoryRoot {
            path: "{home}/.local/share/kilo",
            kind: "kilo-session-store",
            store: StoreKind::SqliteDb,
        },
        HistoryRoot {
            path: "{home}/.config/kilo",
            kind: "kilo-config",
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
        assert_eq!(plan.dialect, "kilocode");
        assert!(plan.artifacts.is_empty());
    }

    /// Evidence for the tightened permission surface: OpenCode/Kilo's native
    /// `permission` object maps tool names to `allow`/`ask`/`deny` actions
    /// (per-pattern records for `bash`/`edit`), so generic allow/deny rule
    /// lists have no enforced shape. The plan must report `Unsupported` and
    /// emit no `kilo.json` permission fragment that would merely look
    /// constraining; the enforced MCP merge surface still renders.
    #[test]
    fn permissions_fail_closed_and_mcp_still_merges() {
        let plan = adapt(&MechanismSet {
            permissions: Some(a4aa::PermissionDecl {
                mode: None,
                allow: vec!["Shell(ls)".into()],
                deny: vec!["Shell(rm)".into()],
                ask: vec![],
            }),
            mcp_servers: [(
                "local".to_owned(),
                serde_json::json!({"command": "fixture-mcp"}),
            )]
            .into_iter()
            .collect(),
            ..Default::default()
        });
        let entry = plan
            .report
            .iter()
            .find(|entry| entry.item == "permissions")
            .expect("permissions verdict");
        assert_eq!(entry.support, a4aa::Support::Unsupported);
        assert_eq!(
            entry.note.as_deref(),
            Some("no declarative permission surface for this dialect")
        );
        assert!(plan
            .artifacts
            .iter()
            .all(|artifact| !artifact.content.contains("permission")));
        let mcp = plan
            .artifacts
            .iter()
            .find(|artifact| artifact.path.ends_with("kilo.json"))
            .expect("kilo.json mcp merge");
        assert!(mcp.content.contains("fixture-mcp"));
        assert_eq!(
            plan.report
                .iter()
                .find(|entry| entry.item == "mcp-servers")
                .map(|entry| entry.support),
            Some(a4aa::Support::Native)
        );
    }

    #[test]
    fn sources_declare_the_extension_before_the_cli() {
        let [extension, cli] = AGENT.detect.sources else {
            panic!("kilocode declares an extension and a cli channel")
        };
        assert_eq!(extension.id, "extension");
        assert_eq!(extension.kind, a4aa::SourceKind::Extension);
        assert!(extension.path_binaries.is_empty());
        // The versioned install directories ride a one-segment glob with a
        // literal `bin` tail: the card declares the marketplace roots,
        // discovery enumerates every matching child's bundled binary, the
        // host ranks.
        assert_eq!(extension.binary_dirs.len(), 3);
        assert!(extension
            .binary_dirs
            .iter()
            .all(|dir| { dir.path.ends_with("/kilocode.kilo-code-*/bin") }));
        assert_eq!(cli.id, "cli");
        assert_eq!(cli.kind, a4aa::SourceKind::Cli);
        assert_eq!(cli.path_binaries, ["kilo", "kilocode"]);
        assert!(cli.binary_dirs.is_empty());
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
