//! `a4aa-dsh` — the `dsh` dialect descriptor for a4aa's mechanism
//! adaptation engine.
//!
//! One agent, one crate: this package owns only the `dsh` mechanism
//! surface (hook store, skills/commands/subagents locations, permission and
//! MCP config shapes). It depends on `a4aa` core for the descriptor
//! vocabulary and the shared [`Dialect::adapt`] engine; it depends on no
//! other agent adapter. Install it alone when `dsh` is the only agent a
//! host drives.
//!
//! [`Dialect::adapt`]: a4aa::Dialect::adapt

mod command_code;
pub mod models;
mod native;
pub mod sdk_protocol;

use a4aa::card::{
    AgentCard, AgentSurface, AlternateLane, AttachmentSupport, CompletionDecl, DetectSurface,
    FeatureSurface, HistoryRoot, InstructionChannel, LiveUsage, ModelCatalog, OsPath, RpcCallDecl,
    RpcSurface, RpcTransportDecl, RuntimeSource, SourceKind, StoreKind, TranscriptUsage,
    UsageSurface, UsageTemporality,
};
use a4aa::dialect::{
    CommandSurface, McpSurface, PermissionSurface, PluginSurface, SubagentSurface,
};
use a4aa::{AdaptationPlan, AgentSpec, Dialect, MechanismSet, SessionScope};

pub use command_code::{
    command_code_patch, command_code_patch_endpoint, credential_ref_names, has_command_code_key,
    mount_command_code, providers_from_config_options, AdvertisedModel, AdvertisedProvider,
    CommandCodeModel, CommandCodeMountError, MountPolicy, MountedCommandCode, ACP_PROFILE_PATCH,
    COMMAND_CODE_API_KEY_ENV, COMMAND_CODE_BASE_URL, COMMAND_CODE_PROVIDER, DSH_CREDENTIALS,
    DSH_PROFILE_PATCH, PI_AI_PATCH_ID, PI_AI_PLUGIN,
};

/// Native hook evidence and wire adaptation for this card.
pub fn hook_ops() -> &'static dyn a4aa::hooks::HookOps {
    &a4aa::hooks::harnesses::DSH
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
    surface: a4aa::hooks::harnesses::DSH.surface,
    config_path: a4aa::hooks::harnesses::DSH.config_path,
    native_status: a4aa::hooks::harnesses::DSH.native_status,
    native_note: a4aa::hooks::harnesses::DSH.native_note,
    native_events: &[],
    response: a4aa::hooks::HookResponseFormat::NONE,
};

/// The raw hook surface, matching the crate's `dialect()`/`card()`/`native()` accessors.
pub const fn hooks() -> a4aa::hooks::RawHookSurface {
    HOOKS
}

/// The `dsh` dialect: DeepSeek Harness layered native profiles (cordis), skills.
pub const DIALECT: Dialect = Dialect {
    id: "dsh",
    hooks: HOOKS.surface,
    rules: None,
    skills_dir: Some(".dsh/skills"),
    commands: CommandSurface::None,
    subagents: SubagentSurface::None,
    plugins: PluginSurface::None,
    permissions: PermissionSurface::None,
    mcp: McpSurface::None,
    native_profiles: true,
};

/// Adapt semantic declarations into the `dsh` artifact plan. Equivalent to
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

/// Official SDK JSON-RPC stdio (`dsh --profile sdk` / `dsh sdk`).
///
/// `initialize` carries cwd/provider/model and optional `reasoningEffort`.
/// Turns are `session/prompt` with a caller-created `{sessionId}` — the
/// SDK records session ids durably and refuses re-admission after a
/// respawn, so the lane mints a process-scoped id. Completion is
/// `session.status` `idle`; assistant text arrives on `session.event`
/// `assistant/message` (no live deltas). There is no cancel method.
static SDK_RPC: RpcSurface = RpcSurface {
    initialize: Some(RpcCallDecl {
        method: "initialize",
        params: r#"{
            "cwd": "{cwd}",
            "provider": "{modelProvider}",
            "model": "{modelId}",
            "reasoningEffort": "{effort}"
        }"#,
    }),
    initialized: None,
    session_open: None,
    session_resume: None,
    prompt: RpcCallDecl {
        method: "session/prompt",
        params: r#"{
            "sessionId": "{sessionId}",
            "contentBlocks": [{"type": "text", "text": "{prompt}"}]
        }"#,
    },
    cancel: None,
    session_close: Some(RpcCallDecl {
        method: "shutdown",
        params: "{}",
    }),
    text_event_method: Some("session.event"),
    text_path: Some("event[type=assistant/message].data.message.content"),
    completion: Some(CompletionDecl {
        method: "session.status",
        turn_id_path: None,
        status_path: Some("status"),
        status_value: Some("idle"),
    }),
    result_text_path: None,
    pre_turn: &[],
    session_scope: SessionScope::Process,
    kill_on_cancel: true,
    envelope: None,
    passthrough: &[],
    spawn_args: &["--profile", "sdk"],
    transport: RpcTransportDecl::Stdio,
    max_frame_bytes: None,
    usage_path: None,
    failure_path: None,
    failure_value: None,
    failure_message_path: None,
    mcp: None,
};

/// The `dsh` agent card: capability ordering ranks Serve, then SDK, then
/// ACP or RPC, then CLI, so the auto-lane policy materializes the official
/// SDK JSON-RPC stdio profile (`dsh --profile sdk`) as primary. The ACP
/// profile (`dsh acp`) is the ordered alternate: it carries the richer
/// session lifecycle — durable `session/resume`, `session/cancel`, live
/// `session/update` streaming and the `session/new` catalog — but that is
/// an alternate capability, never a reason to select a lower-ranked lane.
/// Both profiles are first-party DSH (`~/.dsh/profiles/acp` and
/// `~/.dsh/profiles/sdk`); neither is an external plugin.
///
/// SDK protocol: `dsh --profile sdk` is the official library-style stdio
/// carrier a host drives in-process: model and reasoning effort on
/// `initialize`, caller-created session ids on `session/prompt`, no live
/// deltas and no cancel.
///
/// ACP alternate: `dsh <name>` abbreviates `dsh --profile <name>`, so
/// `dsh acp` boots the shipped ACP profile — a headless, non-interactive
/// stdio server that holds stdout for NDJSON JSON-RPC until disconnect. No
/// extra flags: `--help` is the profile app's own help and would exit
/// without serving. `initialize` advertises ACP v1 plus `session/list`,
/// `session/resume`, `session/close`; `session/load` is unsupported, so
/// resume uses `session/resume`. `session/new` returns the live catalog as
/// grouped `configOptions` (provider/model choices plus
/// `reasoning_effort` when the exact model declares one). Authentication is
/// a no-op; DSH resolves credentials itself.
///
/// Command Code is a hand-declared `@deepseek-ai/dsh-llm-pi-ai` route, not a
/// shipped catalog entry. Hosts provision it once with `a4aa-dsh mount`
/// ([`mount_command_code`]): the command reads only the
/// `COMMAND_CODE_API_KEY` reference name from `$DSH_HOME/.credentials.yaml`,
/// installs the route patch, and the next ACP `session/new` advertises the
/// `command-code` provider alongside the shipped ones.
///
/// Distributions: the npm CLI and the Electron desktop app ship the same
/// harness — the macOS `DeepSeek Harness.app` bundles a full `dsh` CLI at
/// `Contents/Resources/runtime/cli/bin/dsh` (an Electron-as-Node shim) that
/// boots the same `~/.dsh` profiles and speaks the same protocol, so
/// detection distinguishes the install forms (`binary_dirs`/`apps`) while
/// the lanes stay shared. The desktop's GUI-level state lives in the
/// Electron userData directory `Application Support/@deepseek-ai/dsh-desktop`,
/// not in `$DSH_HOME`.
pub const AGENT: AgentCard = AgentCard {
    id: "dsh",
    label: "DeepSeek Harness",
    dialect: &DIALECT,
    surface: AgentSurface::Rpc(&SDK_RPC),
    alternates: &[AlternateLane {
        surface: AgentSurface::Acp {
            prefer_load: false,
            spawn_args: &["acp"],
            auth_key: None,
        },
        binary: None,
    }],
    detect: DetectSurface {
        binaries: &["dsh"],
        // The bundled CLI shim execs the app binary with
        // `ELECTRON_RUN_AS_NODE`, so a running desktop-bundled `dsh` reports
        // the Electron process name.
        processes: &["dsh.exe", "dsh", "DeepSeek Harness"],
        binary_dirs: &[
            OsPath {
                path: "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin",
                oses: &["macos"],
            },
            OsPath {
                path: "{home}/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin",
                oses: &["macos"],
            },
        ],
        config: &[
            "{home}/.dsh/.credentials.yaml",
            "{home}/.dsh/profiles/acp/cordis.patch.yml",
            // Desktop GUI prefs: Electron userData, separate from `$DSH_HOME`.
            "{home}/Library/Application Support/@deepseek-ai/dsh-desktop/desktop/settings.json",
        ],
        detection: &["{home}/.dsh/sessions"],
        apps: &[
            OsPath {
                path: "/Applications/DeepSeek Harness.app/Contents/MacOS/DeepSeek Harness",
                oses: &["macos"],
            },
            OsPath {
                path: "{home}/Applications/DeepSeek Harness.app/Contents/MacOS/DeepSeek Harness",
                oses: &["macos"],
            },
        ],
        sources: &[
            RuntimeSource {
                id: "desktop-app",
                kind: SourceKind::DesktopApp,
                label: "Desktop App",
                // The bundled launcher script (an Electron-as-Node shim)
                // resolves only inside the app bundle; a PATH `dsh` shim
                // delegating to the npm global install is the separate cli
                // channel below, never merged into this one.
                path_binaries: &[],
                binaries: &["dsh"],
                binary_dirs: &[
                    OsPath {
                        path: "/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin",
                        oses: &["macos"],
                    },
                    OsPath {
                        path: "{home}/Applications/DeepSeek Harness.app/Contents/Resources/runtime/cli/bin",
                        oses: &["macos"],
                    },
                ],
                apps: &[
                    OsPath {
                        path: "/Applications/DeepSeek Harness.app/Contents/MacOS/DeepSeek Harness",
                        oses: &["macos"],
                    },
                    OsPath {
                        path: "{home}/Applications/DeepSeek Harness.app/Contents/MacOS/DeepSeek Harness",
                        oses: &["macos"],
                    },
                ],
            },
            RuntimeSource {
                id: "cli",
                kind: SourceKind::Cli,
                label: "DSH CLI",
                // The npm `@deepseek-ai/dsh` install: its PATH shim execs
                // the global node_modules entry, outside every declared
                // bundle, so it stays a standalone source.
                path_binaries: &["dsh"],
                binaries: &["dsh"],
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
        effort: true,
        steer: false,
        // DSH ACP advertises the live LLM catalog as `configOptions` on
        // `session/new` — grouped by registered provider, including a
        // Command Code route mounted through `@deepseek-ai/dsh-llm-pi-ai`.
        models: ModelCatalog::RpcMethod("session/new"),
    },
    usage: UsageSurface {
        live: Some(LiveUsage {
            event: "session/update",
            path: "usage",
        }),
        // `~/.dsh/sessions` message samples carry disjoint counter
        // buckets; reasoning rides inside `outputTokens` and the prompt
        // side is `total - output` — the host derives, the card names.
        transcript: Some(TranscriptUsage {
            root: "deepseek-harness-session-store",
            record: None,
            container: "usage",
            input: &["inputTokens"],
            cached: &["cacheReadTokens"],
            cached_write: &[],
            output: &["outputTokens"],
            total: &["totalTokens"],
            temporality: UsageTemporality::Delta,
        }),
        hosted: None,
    },
    history: &[HistoryRoot {
        path: "{home}/.dsh/sessions",
        kind: "deepseek-harness-session-store",
        store: StoreKind::JsonlDir,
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
        assert_eq!(plan.dialect, "dsh");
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
    fn spec_materializes_the_sdk_rpc_lane() {
        let spec = spec();
        assert_eq!(spec.command.program, "dsh");
        // Capability order puts SDK above ACP, so the auto-lane primary is
        // the official SDK stdio profile.
        assert_eq!(
            spec.command.args,
            vec!["--profile".to_owned(), "sdk".to_owned()]
        );
        let a4aa::LaneSpec::Rpc(rpc) = &spec.lane else {
            panic!("dsh's primary is the sdk rpc lane")
        };
        assert_eq!(rpc.initialize.as_ref().unwrap().method, "initialize");
        assert_eq!(rpc.prompt.method, "session/prompt");
        assert_eq!(rpc.completion.as_ref().unwrap().method, "session.status");
        assert_eq!(rpc.session_scope, a4aa::SessionScope::Process);
        assert!(rpc.kill_on_cancel);
        assert!(rpc.cancel.is_none());
        // The ACP alternate still names the catalog and streaming surface;
        // the SDK carrier receives model/effort on initialize.
        assert_eq!(
            AGENT.features.models,
            a4aa::ModelCatalog::RpcMethod("session/new")
        );
        assert_eq!(
            AGENT.usage.live.as_ref().map(|usage| usage.event),
            Some("session/update")
        );
    }

    #[test]
    fn detect_covers_the_desktop_distribution() {
        assert!(AGENT
            .detect
            .binary_dirs
            .iter()
            .any(|dir| dir.path.ends_with("runtime/cli/bin") && dir.oses.contains(&"macos")));
        assert!(AGENT
            .detect
            .apps
            .iter()
            .any(|app| app.path.ends_with("Contents/MacOS/DeepSeek Harness")));
        // The bundled shim runs under Electron-as-Node: its process image
        // is the app executable name.
        assert!(AGENT.detect.processes.contains(&"DeepSeek Harness"));
        assert!(AGENT
            .detect
            .config
            .iter()
            .any(|path| path.contains("Application Support/@deepseek-ai/dsh-desktop")));
    }

    #[test]
    fn native_table_records_both_first_party_surfaces() {
        assert_eq!(NATIVE.last_verified, "2026-10-26");
        assert_eq!(NATIVE.surfaces.acp.status, a4aa::NativeStatus::Native);
        assert_eq!(NATIVE.surfaces.sdk.status, a4aa::NativeStatus::Native);
        assert_eq!(NATIVE.surfaces.rpc.status, a4aa::NativeStatus::Native);
        assert_eq!(NATIVE.surfaces.serve.status, a4aa::NativeStatus::NotOffered);
    }

    #[test]
    fn spec_materializes_the_acp_alternate() {
        let specs = AGENT.specs();
        assert_eq!(specs.len(), 2);
        // `dsh acp` expands to `dsh --profile acp`: headless ACP stdio,
        // no extra flags.
        assert_eq!(specs[1].command.program, "dsh");
        assert_eq!(specs[1].command.args, vec!["acp".to_string()]);
        let a4aa::LaneSpec::Acp {
            prefer_load,
            auth_key,
            ..
        } = &specs[1].lane
        else {
            panic!("dsh's alternate is the acp lane")
        };
        assert!(!prefer_load);
        assert!(auth_key.is_none());
    }

    #[test]
    fn transcript_usage_names_the_session_store_counters() {
        let usage = AGENT.usage.transcript.as_ref().unwrap();
        assert_eq!(usage.root, "deepseek-harness-session-store");
        assert_eq!(usage.input, &["inputTokens"]);
        assert_eq!(usage.cached, &["cacheReadTokens"]);
        assert_eq!(usage.output, &["outputTokens"]);
        assert_eq!(usage.total, &["totalTokens"]);
    }

    #[test]
    fn sources_declare_the_app_bundle_before_the_npm_cli() {
        let [desktop, cli] = AGENT.detect.sources else {
            panic!("dsh declares a desktop-app and a cli channel")
        };
        assert_eq!(desktop.id, "desktop-app");
        assert_eq!(desktop.kind, a4aa::SourceKind::DesktopApp);
        assert!(desktop.path_binaries.is_empty());
        assert!(desktop
            .binary_dirs
            .iter()
            .all(|dir| dir.path.contains("DeepSeek Harness.app")));
        // The npm global install stays its own channel: its PATH shim
        // execs the node_modules entry, outside every declared bundle.
        assert_eq!(cli.id, "cli");
        assert_eq!(cli.kind, a4aa::SourceKind::Cli);
        assert_eq!(cli.path_binaries, ["dsh"]);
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
