//! `AgentCard` — the complete per-agent descriptor an `a4aa-<agent>` crate
//! exports.
//!
//! A [`Dialect`] describes where a host may *write* (hooks, rules, skills,
//! MCP config). The card carries everything else a host needs to know about
//! an agent as data:
//!
//! - [`DetectSurface`] — how to find the agent on a machine: binary and
//!   process names, bundled-binary directories, config markers, desktop
//!   bundles.
//! - [`AgentSurface`] — how to reach it: the lane-family declaration from
//!   which [`AgentCard::spec`] materializes a runtime [`AgentSpec`].
//! - [`FeatureSurface`] — what it natively supports: instruction channel,
//!   execution/permission modes, attachments, steering, model catalog.
//! - [`UsageSurface`] — where token accounting appears, live on the wire
//!   and in persisted session stores.
//! - [`HistoryRoot`] — where its conversation/session history lives.
//!
//! Cards are `const` data: a host reads them, a lane honors the declared
//! surface, and no secret or user path is ever stored in one (`{home}` and
//! `{sessionId}` are placeholders the consumer expands).

use std::collections::BTreeMap;

use crate::dialect::Dialect;
use crate::env::{EnvPolicy, EnvSource};
use crate::model::{
    AgentSpec, BindingReceiptShape, CliLaneSpec, CommandSpec, LaneSpec, PromptChannel, RpcCallSpec,
    RpcCompletionSpec, RpcEnvelopeSpec, RpcLaneSpec, RpcMcpConfig, RpcMcpToolApproval,
    RpcTransport, SessionScope, StreamMode,
};

/// The complete descriptor for one agent.
pub struct AgentCard {
    /// Catalog id — identical to `dialect.id`.
    pub id: &'static str,
    /// Display name.
    pub label: &'static str,
    /// Mechanism write surfaces (hooks, rules, skills, …).
    pub dialect: &'static Dialect,
    /// How to reach the agent.
    pub surface: AgentSurface,
    /// Further native interaction forms, in preference order after the
    /// primary `surface` — a verified ACP endpoint ahead of a stream-json
    /// CLI, and so on. `AgentCard::specs` materializes primary first,
    /// alternates in declaration order, for a host's lane fallback chain.
    pub alternates: &'static [AlternateLane],
    /// Machine-discovery facts.
    pub detect: DetectSurface,
    /// Natively supported features.
    pub features: FeatureSurface,
    /// Token-accounting locations.
    pub usage: UsageSurface,
    /// Session-store and history locations.
    pub history: &'static [HistoryRoot],
}

impl AgentCard {
    /// Materialize the runtime spec for this agent.
    ///
    /// `command.program` carries the canonical binary name; a host that
    /// resolved an absolute path during detection substitutes it before
    /// spawning. Session resume is request-driven: a host holding a binding
    /// sets `SessionRequest::resume` and the lane applies the declared
    /// `sessionResume`/`resumeArgs` surface — a spec that cannot express
    /// resume fails closed at open.
    pub fn spec(&self) -> AgentSpec {
        self.spec_for(&self.surface, self.detect.binaries.first().copied(), false)
    }

    /// The primary spec plus each declared alternate, in order — the
    /// launch chain a host walks when the preferred native form cannot
    /// establish or finish a turn.
    pub fn specs(&self) -> Vec<AgentSpec> {
        std::iter::once(self.spec())
            .chain(self.alternates.iter().map(|alternate| {
                self.spec_for(
                    &alternate.surface,
                    alternate
                        .binary
                        .or_else(|| self.detect.binaries.first().copied()),
                    false,
                )
            }))
            .collect()
    }

    /// The materialized spec plus the card's `trusted_workspace_args`.
    /// Call only when the workspace this host will dispatch is one it is
    /// willing to grant: those arguments mark the dispatched directory
    /// trusted (for example cursor's `--trust`). `spec()` never includes
    /// them — trusting a workspace is the host's explicit decision, not
    /// the card's default.
    pub fn spec_trusting_workspace(&self) -> AgentSpec {
        self.spec_for(&self.surface, self.detect.binaries.first().copied(), true)
    }

    /// `spec_trusting_workspace()` plus each alternate.
    pub fn specs_trusting_workspace(&self) -> Vec<AgentSpec> {
        std::iter::once(self.spec_trusting_workspace())
            .chain(self.alternates.iter().map(|alternate| {
                self.spec_for(
                    &alternate.surface,
                    alternate
                        .binary
                        .or_else(|| self.detect.binaries.first().copied()),
                    true,
                )
            }))
            .collect()
    }

    /// The materialized spec with `EnvPolicy::InheritAll` — the fidelity
    /// path. `spec()` sanitizes the child environment; this opt-in hands
    /// the spawned agent every ambient host variable, so call it only
    /// from a custody path that deliberately trusts the launched agent
    /// (`va serve`'s local chain, AwP presets). Materializing a card is
    /// never, by itself, a reason to expose host credentials.
    pub fn spec_inheriting_host_env(&self) -> AgentSpec {
        let mut spec = self.spec();
        spec.command.env = EnvPolicy::InheritAll {
            set: BTreeMap::new(),
        };
        spec
    }

    /// `spec_inheriting_host_env()` plus each alternate.
    pub fn specs_inheriting_host_env(&self) -> Vec<AgentSpec> {
        self.specs()
            .into_iter()
            .map(|mut spec| {
                spec.command.env = EnvPolicy::InheritAll {
                    set: BTreeMap::new(),
                };
                spec
            })
            .collect()
    }

    pub(crate) fn spec_for(
        &self,
        surface: &AgentSurface,
        binary: Option<&'static str>,
        trust_workspace: bool,
    ) -> AgentSpec {
        let lane = match surface {
            AgentSurface::Acp {
                prefer_load,
                auth_key,
                ..
            } => LaneSpec::Acp {
                mcp_servers: Vec::new(),
                prefer_load: *prefer_load,
                auth_key: auth_key.map(AcpAuthKey::source),
                enforced_permission: None,
            },
            AgentSurface::Cli(cli) => LaneSpec::Cli(Box::new(CliLaneSpec {
                args: {
                    let mut args: Vec<String> =
                        cli.args.iter().map(|arg| (*arg).to_owned()).collect();
                    if trust_workspace {
                        args.extend(
                            cli.trusted_workspace_args
                                .iter()
                                .map(|arg| (*arg).to_owned()),
                        );
                    }
                    args
                },
                prompt_channel: cli.prompt_channel,
                stream: cli.stream,
                resume_args: cli
                    .resume_args
                    .iter()
                    .map(|arg| (*arg).to_owned())
                    .collect(),
                resume_spawn_args: cli
                    .resume_spawn_args
                    .iter()
                    .map(|arg| (*arg).to_owned())
                    .collect(),
                stdin_template: cli.stdin_template.map(|text| {
                    serde_json::from_str(text).expect("a4aa card stdin template is json")
                }),
                json_lines: cli.json_lines,
                session_id_path: cli.session_id_path.map(str::to_owned),
                usage_path: cli
                    .usage_path
                    .map(str::to_owned)
                    .or_else(|| self.usage.live.as_ref().map(|usage| usage.path.to_owned())),
                open_args: cli.open_args.iter().map(|arg| (*arg).to_owned()).collect(),
                binding_file_env: cli.binding_file_env.map(str::to_owned),
                binding_receipt_shape: cli.binding_receipt_shape,
                result_selector: cli.result_selector.map(str::to_owned),
                result_selector_field: cli.result_selector_field.map(str::to_owned),
                result_path: cli.result_path.map(str::to_owned),
                execution_modes: self
                    .features
                    .execution_modes
                    .iter()
                    .map(|mode| (*mode).to_owned())
                    .collect(),
                permission_modes: self
                    .features
                    .permission_modes
                    .iter()
                    .map(|mode| (*mode).to_owned())
                    .collect(),
                effort_model_suffixes: cli
                    .effort_model_suffixes
                    .iter()
                    .map(|level| (*level).to_owned())
                    .collect(),
                mcp_servers: Vec::new(),
            })),
            AgentSurface::Rpc(rpc) => LaneSpec::Rpc(Box::new(RpcLaneSpec {
                initialize: rpc.initialize.map(RpcCallDecl::call),
                initialized: rpc.initialized.map(str::to_owned),
                session_open: rpc.session_open.map(RpcCallDecl::call),
                session_resume: rpc.session_resume.map(RpcCallDecl::call),
                prompt: rpc.prompt.call(),
                completion: rpc.completion.map(|done| RpcCompletionSpec {
                    method: done.method.to_owned(),
                    turn_id_path: done.turn_id_path.map(str::to_owned),
                    status_path: done.status_path.map(str::to_owned),
                    status_value: done.status_value.map(str::to_owned),
                }),
                cancel: rpc.cancel.map(RpcCallDecl::call),
                session_close: rpc.session_close.map(RpcCallDecl::call),
                text_event_method: rpc.text_event_method.map(str::to_owned),
                text_path: rpc.text_path.map(str::to_owned),
                result_text_path: rpc.result_text_path.map(str::to_owned),
                pre_turn: rpc.pre_turn.iter().map(|decl| decl.call()).collect(),
                session_scope: rpc.session_scope,
                kill_on_cancel: rpc.kill_on_cancel,
                envelope: rpc.envelope.map(|envelope| RpcEnvelopeSpec {
                    method_field: envelope.method_field.to_owned(),
                    string_ids: envelope.string_ids,
                    params_inline: envelope.params_inline,
                    response_method: envelope.response_method.map(str::to_owned),
                    data_field: envelope.data_field.map(str::to_owned),
                    result_field: envelope.result_field.map(str::to_owned),
                    error_field: envelope.error_field.map(str::to_owned),
                    success_field: envelope.success_field.map(str::to_owned),
                    command_field: envelope.command_field.map(str::to_owned),
                    discriminant_field: envelope.discriminant_field.map(str::to_owned),
                    request_marker: envelope.request_marker.map(str::to_owned),
                    notification_marker: envelope.notification_marker.map(str::to_owned),
                    const_fields: envelope
                        .const_fields
                        .iter()
                        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                        .collect(),
                }),
                passthrough: rpc
                    .passthrough
                    .iter()
                    .map(|method| (*method).to_owned())
                    .collect(),
                transport: match rpc.transport {
                    RpcTransportDecl::Stdio => RpcTransport::Stdio,
                    RpcTransportDecl::WebSocket(announce) => RpcTransport::WebSocket {
                        announce: announce.to_owned(),
                    },
                },
                max_frame_bytes: rpc.max_frame_bytes,
                usage_path: rpc.usage_path.map(str::to_owned),
                failure_path: rpc.failure_path.map(str::to_owned),
                failure_value: rpc.failure_value.map(str::to_owned),
                failure_message_path: rpc.failure_message_path.map(str::to_owned),
                mcp_servers: Vec::new(),
                mcp_config: rpc.mcp.map(|mcp| RpcMcpConfig {
                    flag: mcp.flag.to_owned(),
                    root: mcp.root.to_owned(),
                    env_vars_key: mcp.env_vars_key.to_owned(),
                    tools_approval: match (mcp.tools_approval_key, mcp.tools_approval_value) {
                        (Some(key), Some(value)) => Some(RpcMcpToolApproval {
                            key: key.to_owned(),
                            value: value.to_owned(),
                        }),
                        _ => None,
                    },
                    // The card declares the mechanism only. Naming the
                    // trusted servers is host configuration (`mcpConfig`),
                    // so a published card never carries a private service
                    // name and no server is pre-approved by default.
                    tools_approval_servers: Vec::new(),
                }),
            })),
            AgentSurface::Serve { .. } => LaneSpec::Serve {
                mcp_servers: Vec::new(),
            },
        };
        AgentSpec {
            id: self.id.to_owned(),
            client_name: None,
            lane,
            command: CommandSpec {
                program: binary.unwrap_or(self.id).to_owned(),
                args: Self::surface_spawn_args(surface)
                    .iter()
                    .map(|arg| (*arg).to_owned())
                    .collect(),
                cwd: None,
                env: EnvPolicy::default(),
            },
            max_output_bytes: None,
            seatbelted_permission: self.features.seatbelted_permission.map(str::to_owned),
        }
    }

    /// Process argv prefix before the lane's own arguments (`app-server`
    /// for a `codex app-server` launch). Empty for agents whose argv is the
    /// lane template itself.
    fn surface_spawn_args(surface: &AgentSurface) -> &'static [&'static str] {
        match surface {
            AgentSurface::Acp { spawn_args, .. }
            | AgentSurface::Cli(CliSurface { spawn_args, .. })
            | AgentSurface::Serve { spawn_args } => spawn_args,
            AgentSurface::Rpc(rpc) => rpc.spawn_args,
        }
    }
}

/// The lane family plus its agent-specific surface.
// Cards are `const` static data, so the CLI surface stays inline; boxing it
// would require a non-const allocation in every card descriptor.
#[allow(clippy::large_enum_variant)]
pub enum AgentSurface {
    /// Agent Client Protocol: the protocol supplies session semantics, so
    /// the only agent knowledge is the launch argv and `session/load`
    /// preference.
    Acp {
        prefer_load: bool,
        spawn_args: &'static [&'static str],
        /// Credential source for the `authenticate` retry: when session
        /// establishment is refused with auth-required, the lane sends the
        /// resolved value as `_meta.api_key` alongside the advertised
        /// method id (Devin's contract). `None` keeps the stock
        /// method-id-only attempt.
        auth_key: Option<AcpAuthKey>,
    },
    /// Argv/stdin CLI, one process per turn.
    Cli(CliSurface),
    /// Host-declared JSON-RPC methods over stdio. Cards are `const`, so the
    /// surface rides by reference — `Box` cannot be built in const context.
    Rpc(&'static RpcSurface),
    /// The agent's own first-party HTTP server (its `serve` family
    /// subcommand): spawned per session, discovered on stdout, driven over
    /// loopback REST. Preferred transport where the agent offers one.
    Serve { spawn_args: &'static [&'static str] },
}

/// One additional native form on a card — the surface plus the launch
/// program when it differs from `detect.binaries[0]` (an ACP server bundle
/// ahead of the general CLI binary, for example).
pub struct AlternateLane {
    /// The lane declaration for this form.
    pub surface: AgentSurface,
    /// Launch program override; `None` reuses the card's first binary.
    pub binary: Option<&'static str>,
}

/// Const-declared `api_key` source for the acp `authenticate` retry;
/// materializes to an [`EnvSource`] on the spec so secret resolution
/// stays host-side.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AcpAuthKey {
    /// Read this host environment variable at session open.
    HostEnv(&'static str),
    /// Resolve this reference through the host's `SecretResolver`.
    Secret(&'static str),
}

/// Vendor-native launch flags and process environment contract for an ACP
/// server binary (`--acp`, `acp`, `exec --output-format acp`).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AcpLaunchProfile {
    /// Base ACP subcommand / arguments.
    pub spawn_args: &'static [&'static str],
    /// Whether CLI settings (`model_arg`, `allow_all_arg`, `mode_arg`) must
    /// appear after `spawn_args` (subcommand options) rather than before.
    pub settings_after_spawn_args: bool,
    /// Optional launch-time model CLI flag (`Some("--model")`). `None` when
    /// model selection must travel exclusively over ACP `session/set_config_option`.
    pub model_arg: Option<&'static str>,
    /// Optional process environment variable carrying thinking/reasoning effort
    /// (`Some("KIMI_MODEL_THINKING_EFFORT")`).
    pub thinking_effort_env: Option<&'static str>,
    /// Closed vocabulary accepted by `thinking_effort_env`, when constrained.
    pub supported_thinking_efforts: &'static [&'static str],
    /// Optional non-interactive full-permission CLI flag (`--auto`, `--skip-permissions-unsafe`).
    pub allow_all_arg: Option<&'static str>,
    /// Optional CLI flag carrying autonomy/permission mode (`--auto`).
    pub mode_arg: Option<&'static str>,
    /// Optional process environment variable carrying permission mode (`DEVIN_PERMISSION_MODE`).
    pub mode_env: Option<&'static str>,
    /// Mode values representing the runtime's default baseline that should not be emitted.
    pub ignored_modes: &'static [&'static str],
    /// Optional CLI self-check arguments (`Some(&["acp", "--check"])`) and expected stdout marker.
    pub readiness_check: Option<(&'static [&'static str], &'static str)>,
}

impl AcpLaunchProfile {
    pub const fn new(spawn_args: &'static [&'static str]) -> Self {
        Self {
            spawn_args,
            settings_after_spawn_args: false,
            model_arg: None,
            thinking_effort_env: None,
            supported_thinking_efforts: &[],
            allow_all_arg: None,
            mode_arg: None,
            mode_env: None,
            ignored_modes: &[],
            readiness_check: None,
        }
    }
}

impl AcpAuthKey {
    fn source(self) -> EnvSource {
        match self {
            Self::HostEnv(name) => EnvSource::HostEnv {
                host_env: name.to_owned(),
            },
            Self::Secret(reference) => EnvSource::Secret {
                secret: reference.to_owned(),
            },
        }
    }
}

/// Process-per-turn CLI contract.
pub struct CliSurface {
    /// Fixed argv template; `{prompt}`/`{model}`/`{effort}`/`{mode}`/
    /// `{permission}`/`{instructions}` placeholders substitute per turn.
    pub args: &'static [&'static str],
    /// argv materialized only through `spec_trusting_workspace()` — flags
    /// that grant the dispatched workspace elevated trust (cursor's
    /// `--trust`). A card declares them separately so adopting the card
    /// never silently grants workspace trust; the custody host opts in
    /// for the workspace it dispatches.
    pub trusted_workspace_args: &'static [&'static str],
    pub prompt_channel: PromptChannel,
    pub stream: StreamMode,
    /// argv appended when a session binding exists (`{sessionId}`
    /// substitutes it). Empty: the CLI has no persisted-session resume.
    pub resume_args: &'static [&'static str],
    /// argv replacing `spawn_args` entirely when a session binding exists —
    /// for CLIs whose resume shape reorders argv (`codex exec resume <id>`).
    /// Empty: spawn args stay constant.
    pub resume_spawn_args: &'static [&'static str],
    /// stdin payload template as static JSON text; replaces the bare prompt
    /// line when the prompt channel resolves to stdin. A leaf exactly
    /// `{prompt}` receives the prompt as a JSON string.
    pub stdin_template: Option<&'static str>,
    /// stdout is newline-delimited JSON events.
    pub json_lines: bool,
    /// Dotted path to the session id on a stdout line.
    pub session_id_path: Option<&'static str>,
    /// argv run once at open when no resume binding exists; the first
    /// non-empty stdout line becomes the session binding.
    pub open_args: &'static [&'static str],
    /// Environment variable the lane fills with a per-turn scratch file
    /// path; the agent's installed hook writes the session receipt there
    /// and the lane reads `conversationId`-family keys after the turn.
    pub binding_file_env: Option<&'static str>,
    /// What the receipt may carry beyond the session id.
    pub binding_receipt_shape: BindingReceiptShape,
    /// On a `json_lines` stream, the discriminator value of the record
    /// carrying the turn's authoritative text.
    pub result_selector: Option<&'static str>,
    /// Discriminator field for `result_selector`; defaults to `type`.
    pub result_selector_field: Option<&'static str>,
    /// Dotted path to the final text inside the `result_selector` record.
    pub result_path: Option<&'static str>,
    /// Dotted path to token counters on a stdout JSON line for this lane.
    /// `None` inherits the card's `usage.live` path; set it when the
    /// lane's stream records usage under a different shape (an ACP
    /// primary reports `session/update`, a CLI alternate `result.usage`).
    pub usage_path: Option<&'static str>,
    /// argv prefix before the lane args (for example a subcommand).
    pub spawn_args: &'static [&'static str],
    /// Model ids encode reasoning effort as a `-<level>` suffix: a
    /// requested `effort` rewrites that segment of the effective model
    /// value (`cursor-grok-4.6` + `high` → `cursor-grok-4.6-high`). Lists
    /// the vocabulary's levels; empty means effort needs its own
    /// placeholder in `args`.
    pub effort_model_suffixes: &'static [&'static str],
    /// Verified restricted fresh, tool-disabled launch evidence. Empty
    /// fragments keep this surface unsupported; flags are never guessed.
    pub review: CliReview,
}

/// Native argv evidence for a fresh, tool-disabled CLI launch.
#[derive(Clone, Copy, Debug)]
pub struct CliReview {
    /// Native argv that disables tools and the tool-carrying surfaces a
    /// CLI would otherwise expose (MCP servers, extensions, customizations).
    /// Empty: unproven.
    pub tool_disable_args: &'static [&'static str],
    /// Native argv that guarantees this invocation starts fresh, cannot
    /// resume a prior session, and does not persist one. Empty: unproven.
    pub fresh_session_args: &'static [&'static str],
    /// Short evidence naming the verified flags and their observed behavior.
    pub note: &'static str,
}

impl CliReview {
    /// No verified restricted-launch evidence.
    pub const UNSUPPORTED: Self = Self {
        tool_disable_args: &[],
        fresh_session_args: &[],
        note: "",
    };

    /// Whether both restrictions are backed by declared argv and evidence.
    pub const fn supported(&self) -> bool {
        !self.tool_disable_args.is_empty()
            && !self.fresh_session_args.is_empty()
            && !self.note.is_empty()
    }
}

/// Declared JSON-RPC method surface over stdio.
pub struct RpcSurface {
    /// Handshake before any session call; `initialized` names the
    /// notification sent once it resolves.
    pub initialize: Option<RpcCallDecl>,
    pub initialized: Option<&'static str>,
    /// Opens the session when the agent is session-oriented.
    pub session_open: Option<RpcCallDecl>,
    /// Opens by resuming an existing binding (`{sessionId}`).
    pub session_resume: Option<RpcCallDecl>,
    /// Per-turn call; its result ends the turn unless `completion` names
    /// a notification that does.
    pub prompt: RpcCallDecl,
    /// Notification sent on explicit user cancellation.
    pub cancel: Option<RpcCallDecl>,
    /// Teardown call, where the agent has one.
    pub session_close: Option<RpcCallDecl>,
    /// Notification method carrying streamed text.
    pub text_event_method: Option<&'static str>,
    /// Dotted path inside that notification to the text payload — a string
    /// leaf or an array of `{type,text}` blocks whose text concatenates
    /// (supports `[field=value]` guards on segments).
    pub text_path: Option<&'static str>,
    /// Async turn completion when `prompt` only acknowledges the turn.
    pub completion: Option<CompletionDecl>,
    /// Dotted path to the text inside a prompt result.
    pub result_text_path: Option<&'static str>,
    /// Per-turn configuration calls issued before every `prompt` (for
    /// example model/thinking-level selection on flat-envelope agents). A
    /// call whose params resolve to an empty object is skipped that turn.
    pub pre_turn: &'static [RpcCallDecl],
    /// Whether a resume binding maps verbatim or seeds a fresh
    /// process-scoped wire id.
    pub session_scope: SessionScope,
    /// Explicit cancellation kills the process rather than issuing a
    /// `cancel` call — for agents whose only cancel semantic is teardown.
    pub kill_on_cancel: bool,
    /// Non-stock framing conventions (flat `{type,id,…}` envelopes);
    /// `None` is plain JSON-RPC 2.0.
    pub envelope: Option<&'static EnvelopeDecl>,
    /// Methods a consumer may invoke verbatim through the lane.
    pub passthrough: &'static [&'static str],
    /// argv prefix before the lane args (for example a subcommand).
    /// A `WebSocket` transport substitutes `{port}` with a free loopback
    /// port the lane picks (for example `daemon --port {port}`).
    pub spawn_args: &'static [&'static str],
    /// Byte transport the protocol rides; `Stdio` is the process's own
    /// stdin/stdout, `WebSocket` spawns a first-party daemon and connects
    /// to its announced endpoint.
    pub transport: RpcTransportDecl,
    /// Largest inbound frame the lane accepts; `None` uses the shared
    /// default. Declare the agent's real frame size when its terminal
    /// events embed large payloads.
    pub max_frame_bytes: Option<usize>,
    /// Dotted path inside a notification's params to a token-usage
    /// object; each observation is retained and the last lands on
    /// `TurnOutcome::usage`. `None` scans the conventional carriers
    /// (`params.usage`, `params.message.usage`).
    pub usage_path: Option<&'static str>,
    /// Dotted path on any notification's params marking a failed turn —
    /// for agents that report an errored turn as a normal completion
    /// record (for example pi's `message.stopReason`). `None` disables
    /// stream-level failure detection.
    pub failure_path: Option<&'static str>,
    /// Marker value `failure_path` reports for a failed turn; `None`
    /// treats any extracted marker as failure.
    pub failure_value: Option<&'static str>,
    /// Dotted path to the failure's detail text, landed on the error.
    pub failure_message_path: Option<&'static str>,
    /// Native MCP registration surface; `None` means this rpc lane cannot
    /// install servers and must refuse a non-empty server list.
    pub mcp: Option<&'static RpcMcpDecl>,
}

/// Card-level MCP registration declaration for a dotted `key=value`
/// config-override surface (for example `codex app-server -c …`).
#[derive(Clone, Copy)]
pub struct RpcMcpDecl {
    /// Argv flag introducing one override (`-c`).
    pub flag: &'static str,
    /// Dotted config root under which servers are named (`mcp_servers`).
    pub root: &'static str,
    /// Config key that forwards environment variable names (`env_vars`).
    pub env_vars_key: &'static str,
    /// Optional key installed per server to pre-approve tool calls
    /// (`default_tools_approval_mode`). Which servers receive it is host
    /// configuration (`mcpConfig.toolsApprovalServers`), never a blanket
    /// card-wide default.
    pub tools_approval_key: Option<&'static str>,
    /// Value installed for `tools_approval_key` (`approve`).
    pub tools_approval_value: Option<&'static str>,
}

/// Card-level transport declaration — `&'static` friendly counterpart of
/// [`crate::model::RpcTransport`].
#[derive(Clone, Copy)]
pub enum RpcTransportDecl {
    /// The agent process speaks the protocol on its own stdio.
    Stdio,
    /// Spawn a first-party daemon; its stdout announces the `ws://`
    /// endpoint after this prefix (for example `WebSocket endpoint: `).
    WebSocket(&'static str),
}

/// Wire conventions for an rpc lane that is not stock JSON-RPC 2.0 — see
/// [`crate::model::RpcEnvelopeSpec`] for field semantics.
#[derive(Clone, Copy)]
pub struct EnvelopeDecl {
    pub method_field: &'static str,
    pub string_ids: bool,
    pub params_inline: bool,
    pub response_method: Option<&'static str>,
    pub data_field: Option<&'static str>,
    pub result_field: Option<&'static str>,
    pub error_field: Option<&'static str>,
    pub success_field: Option<&'static str>,
    pub command_field: Option<&'static str>,
    /// Field that classifies inbound frames by value; absent:
    /// `method_field` doubles as the classifier.
    pub discriminant_field: Option<&'static str>,
    /// Discriminant value stamped on outbound requests (for example
    /// `"request"`) — only with `discriminant_field`.
    pub request_marker: Option<&'static str>,
    /// Discriminant value stamped on outbound notifications (for example
    /// `"notification"`) — only with `discriminant_field`.
    pub notification_marker: Option<&'static str>,
    /// Constant members merged into every outbound frame — protocol
    /// identity tags only; frame-kind tagging uses the markers.
    pub const_fields: &'static [(&'static str, &'static str)],
}

/// One declared call: method plus a static-JSON params template.
#[derive(Clone, Copy)]
pub struct RpcCallDecl {
    pub method: &'static str,
    /// JSON text; string leaves may carry `{prompt}`/`{sessionId}`/
    /// `{turnId}`/`{model}`/`{effort}`/`{instructions}`/`{cwd}`
    /// placeholders, substituted at call time.
    pub params: &'static str,
}

impl RpcCallDecl {
    fn call(self) -> RpcCallSpec {
        RpcCallSpec {
            method: self.method.to_owned(),
            params: serde_json::from_str(self.params).expect("a4aa card rpc params are json"),
        }
    }
}

/// Async turn completion: the prompt call is an acknowledgement and the
/// named notification ends the turn.
#[derive(Clone, Copy)]
pub struct CompletionDecl {
    pub method: &'static str,
    /// Dotted path to the turn id inside the notification params.
    pub turn_id_path: Option<&'static str>,
    /// Dotted path to the terminal status string; becomes the outcome's
    /// `stopReason` verbatim.
    pub status_path: Option<&'static str>,
    /// Only a notification whose `status_path` equals this value ends the
    /// turn.
    pub status_value: Option<&'static str>,
}

/// Machine-discovery facts for hosts that scan for installed agents. Path
/// templates are `{home}`-relative; `oses` limits a path to the listed
/// platforms (`macos`, `linux`, `windows`), and an empty list means all.
pub struct DetectSurface {
    /// Executable names to resolve on `PATH`.
    pub binaries: &'static [&'static str],
    /// Process image names observed while the agent runs.
    pub processes: &'static [&'static str],
    /// Directories hosting a bundled executable outside `PATH`.
    pub binary_dirs: &'static [OsPath],
    /// Configuration files whose presence marks the agent configured.
    pub config: &'static [&'static str],
    /// Marker paths proving prior use.
    pub detection: &'static [&'static str],
    /// Desktop application executables that bundle this agent.
    pub apps: &'static [OsPath],
    /// The ordered runtime install channels this agent offers, in priority
    /// order — the surface a host's per-binding source selection reads.
    /// Empty: the agent publishes no multi-source surface and a host keeps
    /// its single-runtime resolution (`binaries`/`binary_dirs`/`apps`
    /// remain the detection truth for that case).
    pub sources: &'static [RuntimeSource],
}

/// The install channel category one [`RuntimeSource`] declares.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SourceKind {
    /// A vendor desktop application bundle shipping the runtime binary
    /// (ChatGPT.app's `codex`, Factory.app's `droid`).
    DesktopApp,
    /// A standalone command-line installation resolved on the host's
    /// `PATH` (a package-manager or curl-installed binary).
    Cli,
    /// An editor/IDE extension directory bundling the runtime binary
    /// (a VS Code marketplace install).
    Extension,
    /// A hosted web surface. No local binary exists, so a host renders it
    /// as a selection target without a launchable runtime.
    Web,
}

impl SourceKind {
    /// The channel category's stable manifest spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::DesktopApp => "desktop-app",
            Self::Cli => "cli",
            Self::Extension => "extension",
            Self::Web => "web",
        }
    }
}

/// One ordered install channel an agent offers on this machine. Declaration
/// order across a card's `sources` slice is priority order: a host's default
/// source is the first channel with a healthy (launchable) runtime.
///
/// A channel's runtime is found in its own declared space only: bundled
/// binaries inside `binary_dirs` (probed with the `binaries` names), the
/// desktop bundle executables in `apps` as install markers, and — only where
/// the channel is PATH-native — `path_binaries` resolved through the host's
/// search dirs. A `binary_dirs` template may carry a one-segment `*` glob
/// in one path component (`{home}/.vscode/extensions/kilocode.kilo-code-*/bin`)
/// for versioned install directories: every matching child that hosts the
/// binary is a candidate of this one channel, and the host ranks them; the
/// glob's parent directory stays the admitted scan prefix.
pub struct RuntimeSource {
    /// Stable channel id a host persists per binding (`desktop-app`, `cli`,
    /// `extension`, `web`). Ids are unique within one agent's slice.
    pub id: &'static str,
    pub kind: SourceKind,
    /// Display suffix a host renders beside the agent name (`Desktop App`,
    /// `Droid CLI`) — the short label of a source switcher entry.
    pub label: &'static str,
    /// Executable names resolved on the host's `PATH` search dirs for this
    /// channel. A candidate found here is still re-classified first: a thin
    /// wrapper (`exec` script or symlink) delegating into another channel's
    /// declared bundle joins that channel instead of minting a second,
    /// equivalent source.
    pub path_binaries: &'static [&'static str],
    /// Executable names probed inside this channel's `binary_dirs`.
    pub binaries: &'static [&'static str],
    /// App-bundle directories hosting this channel's runtime binary.
    pub binary_dirs: &'static [OsPath],
    /// The desktop application bundle this channel ships inside. Install
    /// markers and wrapper-dedup roots; never themselves lane launchables.
    pub apps: &'static [OsPath],
}

/// A path valid only on the listed platforms; an empty `oses` means all.
pub struct OsPath {
    pub path: &'static str,
    pub oses: &'static [&'static str],
}

pub use crate::artifact::{
    HistoryRoot, SqliteUsageSpec, StoreKind, TranscriptUsage, UsageTemporality,
};

/// Token-accounting locations. Declared facts only — a counter the agent
/// does not report stays absent everywhere downstream.
pub struct UsageSurface {
    /// Live stream: which event carries a usage object and where inside it.
    pub live: Option<LiveUsage>,
    /// Session store: how token counters appear in persisted records.
    pub transcript: Option<TranscriptUsage>,
    /// Vendors whose only token accounting is a hosted API: the canonical
    /// endpoint. The credential and request shape stay the consumer's —
    /// the card records where the authoritative numbers live.
    pub hosted: Option<&'static str>,
}

/// Usage on the wire.
pub struct LiveUsage {
    /// Event discriminator — a notification method on an rpc lane, or the
    /// value a stdout line's event/type field carries on a `jsonLines` cli
    /// lane.
    pub event: &'static str,
    /// Dotted path to the counter object inside the event.
    pub path: &'static str,
}

/// Natively supported features — declared facts, not negotiated state.
/// Runtime-negotiated capabilities ride on [`crate::model::Capabilities`].
pub struct FeatureSurface {
    /// How session guidance reaches the agent.
    pub instructions: InstructionChannel,
    /// Accepted execution-mode selector values, distinct from permission
    /// presets (for example `plan` versus `request-review`).
    pub execution_modes: &'static [&'static str],
    /// Accepted permission/mode selector values.
    pub permission_modes: &'static [&'static str],
    /// Mode applied when the host selects none.
    pub permission_default: Option<&'static str>,
    /// The preset whose own confinement is "inherit the ambient sandbox"
    /// (for example codex's `danger-full-access`, which applies no seatbelt
    /// profile of its own). Inside an OS sandbox that refuses a nested
    /// apply, every other requested preset is refused as unenforceable and
    /// only an explicit request for this one launches. `None` where the
    /// agent's presets never self-sandbox.
    pub seatbelted_permission: Option<&'static str>,
    /// Prompt attachments the agent accepts.
    pub attachments: AttachmentSupport,
    /// Reasoning-effort selection is supported.
    pub effort: bool,
    /// Mid-turn steering: follow-up input without ending the turn.
    pub steer: bool,
    /// Model enumeration route; `None` where the agent has no catalog API.
    pub models: ModelCatalog,
}

/// The channel session guidance takes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InstructionChannel {
    /// Guidance composes into prompt text — the default for agents with no
    /// native channel.
    Compose,
    /// A session-open parameter carries it (for example
    /// `developerInstructions`); the surface's params template declares the
    /// `{instructions}` placeholder.
    Param(&'static str),
    /// An argv flag carries it (for example `--append-system-prompt`); the
    /// lane's args template declares the `{instructions}` placeholder.
    Flag(&'static str),
}

/// Prompt attachment forms the agent accepts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AttachmentSupport {
    None,
    /// Local file references (for example `localImage` input items).
    LocalImages,
}

/// How a host enumerates the agent's model list.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ModelCatalog {
    /// No catalog API — the host's own model knowledge applies.
    None,
    /// A JSON-RPC method lists models (rpc lane passthrough).
    RpcMethod(&'static str),
    /// argv prints the catalog.
    CliArgs(&'static [&'static str]),
}
