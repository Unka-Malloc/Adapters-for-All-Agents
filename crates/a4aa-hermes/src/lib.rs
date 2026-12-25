//! `a4aa-hermes` — the `hermes` dialect descriptor for a4aa's mechanism
//! adaptation engine.
//!
//! One agent, one crate: this package owns only the `hermes` mechanism
//! surface (hook store, skills/commands/subagents locations, permission and
//! MCP config shapes). It depends on `a4aa` core for the descriptor
//! vocabulary and the shared [`Dialect::adapt`] engine; it depends on no
//! other agent adapter. Install it alone when `hermes` is the only agent a
//! host drives.
//!
//! [`Dialect::adapt`]: a4aa::Dialect::adapt

mod native;
pub mod tui_gateway;

use a4aa::card::{
    AgentCard, AgentSurface, AttachmentSupport, DetectSurface, FeatureSurface, HistoryRoot,
    InstructionChannel, LiveUsage, ModelCatalog, StoreKind, UsageSurface,
};
use a4aa::dialect::{
    CommandSurface, McpSurface, PermissionSurface, PluginSurface, SubagentSurface,
};
use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use a4aa::{AdaptationPlan, AgentSpec, Dialect, MechanismSet};
use serde_json::Value;

/// Driver identifier for Hermes persistent ACP sessions.
pub const DRIVER_ID: &str = "hermes-acp";

/// Published wire format identifier for the Hermes ACP lane.
pub const PROTOCOL_FORMAT: &str = "hermes.acp.v1";

/// Runtime protocol identifier reported for Hermes ACP over stdio JSON-RPC.
pub const RUNTIME_PROTOCOL: &str = "hermes-acp-stdio-jsonrpc";

/// Wire unit identifier for normalized Hermes assistant reply text steps.
pub const REPLY_UNIT_ID: &str = "hermes:reply";

/// Canonical error code when Hermes ACP returns a different session identity than requested.
pub const SESSION_MISMATCH_CODE: &str = "hermes_acp_session_mismatch";

/// Canonical error code when Hermes ACP times out waiting for a protocol reply.
pub const TIMEOUT_CODE: &str = "hermes_acp_timeout";

/// Canonical error code when the Hermes ACP child process fails.
pub const PROCESS_FAILED_CODE: &str = "hermes_acp_process_failed";

/// Build normalized lifecycle + reply [`WireStep`] transitions for a completed Hermes turn.
pub fn completed_wire_steps(output: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut steps = reducer.advance(WireStage::Accepted);
    steps.extend(reducer.advance(WireStage::Processing));
    steps.extend(reducer.advance(WireStage::Responding));
    steps.push(WireStep::Text {
        unit_id: REPLY_UNIT_ID.to_owned(),
        text: output.to_owned(),
    });
    steps.extend(reducer.advance(WireStage::Completed));
    steps
}

/// Build normalized lifecycle + failure [`WireStep`] transitions for a failed Hermes turn.
pub fn failed_wire_steps(code: &str, stage: &str, message: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut steps = reducer.advance(WireStage::Accepted);
    if let Some(failure) = reducer.fail(code, stage, message) {
        steps.push(failure);
    }
    steps
}

/// One permission question Hermes asks the client to answer over ACP.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PermissionRequest {
    /// The JSON request id this question must be answered on.
    pub id: Value,
    /// The ACP method Hermes asked the client to answer.
    pub method: String,
    /// The session the question belongs to, when the frame names one.
    pub session_id: Option<String>,
    /// The redacted summary shown to the user.
    pub display_summary: String,
    /// The single option id the frame offers for a one-time approval.
    pub option_id: Option<String>,
    /// Bounded list of requested tool names.
    pub requested_tools: Vec<String>,
}

/// Parse one permission question out of an inbound Hermes ACP JSON-RPC frame.
pub fn parse_permission_request(message: &Value) -> Option<PermissionRequest> {
    let id = message.get("id")?.clone();
    let method = message.get("method")?.as_str()?.to_owned();
    if message.get("result").is_some() || message.get("error").is_some() {
        return None;
    }
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let mut requested_tools = params
        .get("toolCalls")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|call| {
            call.get("title")
                .or_else(|| call.get("kind"))
                .or_else(|| call.pointer("/toolCall/title"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(|name| name.chars().take(64).collect::<String>())
        })
        .take(8)
        .collect::<Vec<_>>();
    requested_tools.shrink_to_fit();
    let option_id = params
        .get("options")
        .and_then(Value::as_array)
        .and_then(|options| {
            options
                .iter()
                .find(|option| {
                    matches!(
                        option.get("kind").and_then(Value::as_str),
                        Some("allow_once" | "allow_always" | "allow")
                    ) || option
                        .get("optionId")
                        .and_then(Value::as_str)
                        .is_some_and(|id| id.contains("allow"))
                })
                .or_else(|| options.first())
        })
        .and_then(|option| option.get("optionId"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let display_summary = if requested_tools.is_empty() {
        "Hermes Agent requests permission to continue.".to_owned()
    } else {
        format!(
            "Hermes Agent requests permission for: {}",
            requested_tools.join(", ")
        )
    };
    Some(PermissionRequest {
        id,
        method,
        session_id: params
            .get("sessionId")
            .and_then(Value::as_str)
            .map(str::to_owned),
        display_summary,
        option_id,
        requested_tools,
    })
}

/// Native hook evidence and wire adaptation for this card.
pub fn hook_ops() -> &'static dyn a4aa::hooks::HookOps {
    &a4aa::hooks::harnesses::HERMES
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
    surface: a4aa::hooks::harnesses::HERMES.surface,
    config_path: a4aa::hooks::harnesses::HERMES.config_path,
    native_status: a4aa::hooks::harnesses::HERMES.native_status,
    native_note: a4aa::hooks::harnesses::HERMES.native_note,
    native_events: &[],
    response: a4aa::hooks::HookResponseFormat::NONE,
};

/// The raw hook surface, matching the crate's `dialect()`/`card()`/`native()` accessors.
pub const fn hooks() -> a4aa::hooks::RawHookSurface {
    HOOKS
}

/// The `hermes` dialect: Hermes skills and plugin.yaml manifests (event-bus hooks unmapped).
pub const DIALECT: Dialect = Dialect {
    id: "hermes",
    hooks: HOOKS.surface,
    rules: None,
    skills_dir: Some(".hermes/skills"),
    commands: CommandSurface::None,
    subagents: SubagentSurface::None,
    plugins: PluginSurface::ManifestFile {
        dir: ".hermes/plugins",
        extension: ".yaml",
    },
    permissions: PermissionSurface::None,
    mcp: McpSurface::None,
    native_profiles: false,
};

/// Adapt semantic declarations into the `hermes` artifact plan. Equivalent to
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

/// The `hermes` agent card. `hermes acp` (also shipped as `hermes-acp`) is
/// a verified Agent Client Protocol endpoint answering `initialize` over
/// stdio. `loadSession` is not confirmed on this surface, so resume is
/// declared conservatively: an unresumable binding opens fresh rather than
/// guessing at Hermes's session naming. Authentication is terminal-side
/// (`hermes acp --setup`), never a key the host presents.
/// Hermes ACP launch contract, including its `hermes acp --check` readiness probe.
pub const ACP_LAUNCH: a4aa::AcpLaunchProfile = a4aa::AcpLaunchProfile {
    spawn_args: &["acp"],
    settings_after_spawn_args: false,
    model_arg: None,
    thinking_effort_env: None,
    supported_thinking_efforts: &[],
    allow_all_arg: None,
    mode_arg: None,
    mode_env: None,
    ignored_modes: &[],
    readiness_check: Some((&["acp", "--check"], "ACP check OK")),
};

pub const AGENT: AgentCard = AgentCard {
    id: "hermes",
    label: "Hermes Agent",
    dialect: &DIALECT,
    surface: AgentSurface::Acp {
        prefer_load: true,
        spawn_args: &["acp"],
        auth_key: None,
    },
    alternates: &[],
    detect: DetectSurface {
        binaries: &["hermes"],
        processes: &["hermes"],
        binary_dirs: &[],
        config: &["{home}/.hermes/config.yaml"],
        detection: &["{home}/.hermes"],
        apps: &[],
        sources: &[],
    },
    features: FeatureSurface {
        instructions: InstructionChannel::Compose,
        execution_modes: &[],
        permission_modes: &[],
        permission_default: None,
        seatbelted_permission: None,
        attachments: AttachmentSupport::None,
        // `--reasoning none|minimal|low|medium|high|xhigh|max|ultra`.
        effort: true,
        steer: false,
        models: ModelCatalog::None,
    },
    usage: UsageSurface {
        live: Some(LiveUsage {
            event: "session/update",
            path: "usage",
        }),
        transcript: None,
        hosted: None,
    },
    history: &[HistoryRoot {
        path: "{home}/.hermes",
        kind: "hermes-profile-store",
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
    a4aa::stats::StatisticsSurface::from_usage(AGENT.usage).with_sqlite_usage(STORED_USAGE_JSON);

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

/// The declared SQLite usage surface of the Hermes profile store
/// (`state.db`): table and column names for session and per-model
/// counters, kept separate from transcript records.
pub const STORED_USAGE_JSON: &str = include_str!("stored-usage.json");

/// [`STORED_USAGE_JSON`] parsed once into the shared A4AA usage spec.
pub fn stored_usage() -> &'static a4aa::card::SqliteUsageSpec {
    static SPEC: std::sync::OnceLock<a4aa::card::SqliteUsageSpec> = std::sync::OnceLock::new();
    SPEC.get_or_init(|| {
        a4aa::card::SqliteUsageSpec::from_json(STORED_USAGE_JSON)
            .expect("valid stored usage declaration")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialect_reports_identity() {
        let set = MechanismSet::default();
        let plan = adapt(&set);
        assert_eq!(plan.dialect, "hermes");
        assert!(plan.artifacts.is_empty());
    }

    #[test]
    fn spec_materializes_the_acp_lane() {
        let spec = spec();
        assert_eq!(spec.command.program, "hermes");
        assert_eq!(spec.command.args, vec!["acp"]);
        let a4aa::LaneSpec::Acp { prefer_load, .. } = spec.lane else {
            panic!("hermes drives the acp lane")
        };
        assert!(prefer_load);
    }

    #[test]
    fn stored_usage_is_declared_separately_from_transcript_records() {
        let usage = stored_usage();
        assert!(AGENT.history.iter().any(|root| root.kind == usage.root));
        assert_eq!(usage.file_names, ["state.db"]);
        assert_eq!(usage.sessions.requests.as_deref(), Some("api_call_count"));
        assert_eq!(usage.details.requests.as_deref(), Some("api_call_count"));
        assert!(usage
            .coverage
            .included
            .iter()
            .any(|task| task == "voice_chat"));
        assert!(usage
            .coverage
            .additional
            .iter()
            .any(|task| task == "compression"));
        assert!(!usage
            .coverage
            .additional
            .iter()
            .any(|task| task.starts_with("moa_")));
        assert!(AGENT.usage.transcript.is_none());
    }

    #[test]
    fn dialect_constants_and_wire_steps_match_hermes_contract() {
        assert_eq!(DRIVER_ID, "hermes-acp");
        assert_eq!(PROTOCOL_FORMAT, "hermes.acp.v1");
        assert_eq!(SESSION_MISMATCH_CODE, "hermes_acp_session_mismatch");
        assert_eq!(TIMEOUT_CODE, "hermes_acp_timeout");
        assert_eq!(PROCESS_FAILED_CODE, "hermes_acp_process_failed");

        let steps = completed_wire_steps("the recorded reply");
        assert_eq!(
            steps,
            vec![
                WireStep::Lifecycle(WireStage::Submitted),
                WireStep::Lifecycle(WireStage::Accepted),
                WireStep::Lifecycle(WireStage::Processing),
                WireStep::Lifecycle(WireStage::Responding),
                WireStep::Text {
                    unit_id: "hermes:reply".to_owned(),
                    text: "the recorded reply".to_owned(),
                },
                WireStep::Lifecycle(WireStage::Completed),
            ]
        );

        let failed = failed_wire_steps("hermes_acp_prompt_failed", "prompt", "rejected");
        assert_eq!(
            failed,
            vec![
                WireStep::Lifecycle(WireStage::Submitted),
                WireStep::Lifecycle(WireStage::Accepted),
                WireStep::Failed {
                    code: "hermes_acp_prompt_failed".to_owned(),
                    stage: "prompt".to_owned(),
                    message: "rejected".to_owned(),
                },
            ]
        );
    }

    #[test]
    fn permission_request_parses_tools_and_allow_option() {
        let question = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 9,
            "method": "session/request_permission",
            "params": {
                "sessionId": "native-session",
                "toolCalls": [
                    {"title": "  Write src/main.rs  "},
                    {"kind": "read"},
                    {"toolCall": {"title": "Bash"}},
                ],
                "options": [
                    {"optionId": "reject_once", "kind": "reject_once"},
                    {"optionId": "allow_once", "kind": "allow_once"},
                ],
            },
        });
        let request = parse_permission_request(&question).expect("permission question");
        assert_eq!(request.id, serde_json::json!(9));
        assert_eq!(request.session_id.as_deref(), Some("native-session"));
        assert_eq!(request.option_id.as_deref(), Some("allow_once"));
        assert_eq!(
            request.requested_tools,
            ["Write src/main.rs", "read", "Bash"]
        );
        assert!(parse_permission_request(&serde_json::json!({"id": 9, "result": {}})).is_none());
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
