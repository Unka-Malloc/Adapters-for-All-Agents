pub mod caps;
pub mod emit;
pub mod freshness;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// Lifecycle events the engine knows about — the union of what observed
/// harnesses fire. A harness declares the subset it supports and records the
/// rest as [`Support::Unsupported`] or [`Support::Unknown`], never silently
/// dropping them. Harness-unique events become vocabulary too (the universal-
/// primitive rule), e.g. [`HookEvent::Idle`] from opencode's `session.idle`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HookEvent {
    SessionStart,
    SessionEnd,
    UserPromptSubmit,
    PreToolUse,
    PostToolUse,
    /// Tool call finished with a failure (Kimi/Claude `PostToolUseFailure`,
    /// Cursor `postToolUseFailure`). On harnesses without the dedicated event,
    /// programs express it as `on post_tool_use` + a payload-failure guard —
    /// that is the program-level idiom, not an engine lowering.
    PostToolUseFailure,
    PermissionRequest,
    /// Fires when the agent wants to finish a turn. On every observed harness
    /// this is once per turn, not once per session — consumers needing
    /// end-of-session state must checkpoint per turn (e.g. by `prompt_id`).
    Stop,
    /// Turn ended abnormally (Kimi/Claude `StopFailure`).
    StopFailure,
    SubagentStart,
    SubagentStop,
    /// Before context compaction (Claude's `PreCompact`).
    PreCompaction,
    /// After context compaction (Devin `PostCompaction`, Claude `PostCompact`).
    PostCompaction,
    /// Host-side notification event (Claude's `Notification`).
    Notification,
    /// Host reports the session went idle (opencode `session.idle`).
    Idle,
    /// A teammate/subagent went idle (Claude `TeammateIdle`).
    TeammateIdle,
    /// Cursor's pre-gate for shell commands (`beforeShellExecution`).
    PreShellExec,
    /// Cursor's pre-gate for MCP calls (`beforeMCPExecution`).
    PreMcpExec,
    /// Cursor fires after each agent response (`afterAgentResponse`).
    PostAgentResponse,
}

impl HookEvent {
    /// Every DSL lifecycle event, in declaration order. Freshness checks
    /// iterate this to prove each event has an upstream observation.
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
        HookEvent::PreCompaction,
        HookEvent::PostCompaction,
        HookEvent::Notification,
        HookEvent::Idle,
        HookEvent::TeammateIdle,
        HookEvent::PreShellExec,
        HookEvent::PreMcpExec,
        HookEvent::PostAgentResponse,
    ];

    /// The DSL spelling — the same snake_case string serde uses for the
    /// `on` key. Kept explicit rather than allocating through serde on every
    /// program step; a test pins the two spellings together.
    pub fn dsl_name(self) -> &'static str {
        use HookEvent as E;
        match self {
            E::SessionStart => "session_start",
            E::SessionEnd => "session_end",
            E::UserPromptSubmit => "user_prompt_submit",
            E::PreToolUse => "pre_tool_use",
            E::PostToolUse => "post_tool_use",
            E::PostToolUseFailure => "post_tool_use_failure",
            E::PermissionRequest => "permission_request",
            E::Stop => "stop",
            E::StopFailure => "stop_failure",
            E::SubagentStart => "subagent_start",
            E::SubagentStop => "subagent_stop",
            E::PreCompaction => "pre_compaction",
            E::PostCompaction => "post_compaction",
            E::Notification => "notification",
            E::Idle => "idle",
            E::TeammateIdle => "teammate_idle",
            E::PreShellExec => "pre_shell_exec",
            E::PreMcpExec => "pre_mcp_exec",
            E::PostAgentResponse => "post_agent_response",
        }
    }

    /// The default host spelling on the generic (Claude-dialect) family.
    /// Harnesses whose wire key diverges record an override in
    /// [`caps::HarnessCaps::event_names`]; the freshness sheet is the
    /// cross-check that neither side drifts from upstream.
    pub fn pascal_name(self) -> &'static str {
        use HookEvent as E;
        match self {
            E::SessionStart => "SessionStart",
            E::SessionEnd => "SessionEnd",
            E::UserPromptSubmit => "UserPromptSubmit",
            E::PreToolUse => "PreToolUse",
            E::PostToolUse => "PostToolUse",
            E::PostToolUseFailure => "PostToolUseFailure",
            E::PermissionRequest => "PermissionRequest",
            E::Stop => "Stop",
            E::StopFailure => "StopFailure",
            E::SubagentStart => "SubagentStart",
            E::SubagentStop => "SubagentStop",
            E::PreCompaction => "PreCompact",
            E::PostCompaction => "PostCompact",
            E::Notification => "Notification",
            E::Idle => "Idle",
            E::TeammateIdle => "TeammateIdle",
            E::PreShellExec => "PreShellExec",
            E::PreMcpExec => "PreMcpExec",
            E::PostAgentResponse => "PostAgentResponse",
        }
    }
}

/// The kind of an action step — the capability-matrix key, since the
/// action payload differs per program but support is declared per kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    InjectContext,
    Block,
    Approve,
    /// Suspend-with-resume verdict (`defer` step / scope ruling).
    Defer,
    /// External-validator escalation verdict (`forward` step / scope ruling).
    Forward,
    RewriteInput,
    Spawn,
    Journal,
    Followup,
    /// Host-facing user message (`systemMessage` family).
    SystemMessage,
    // Engine-internal kinds (run/checkpoint/counter/list/when/once) have no
    // matrix cells: they execute inside the engine or the shim identically
    // on every harness, so a per-host capability would be dead data.
}

/// Whether a harness can express an event or action. `Unsupported` and
/// `Unknown` are different recorded facts — an unprobed harness is not a
/// deficient one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Support {
    Supported,
    /// Expressible only through an indirection (e.g. a block-reason used as
    /// the instruction channel where no first-class inject exists).
    Partial,
    Unsupported,
    /// Not yet probed — never conflate with Unsupported.
    Unknown,
}

/// Join order is significant: `Block` outranks `Forward`, which outranks
/// `Defer`, which outranks `Approve`. Deny stays absorbing; an external
/// escalation outranks a local suspension because the validator can still
/// deny, and either non-final verdict outranks an explicit permit.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    #[default]
    None,
    Approve,
    /// Suspend the pending action; resume payloads ride [`Response::defers`].
    Defer,
    /// Escalate to an external validator; targets ride [`Response::forwards`].
    Forward,
    Block,
}

/// One external-validator escalation — a `forward` ruling's target. The
/// validator string is opaque to AHE (a command, URI or service name);
/// `context` is the caller's payload handed to that validator verbatim.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ForwardTarget {
    pub validator: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context: Option<Value>,
}

/// The response monoid `(Rsp, ⊕, ∅)` — merge is associative, `∅` the
/// identity, and `Block` absorbing in `decision` (spec Lemma 1–2).
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Response {
    pub decision: Decision,
    pub reasons: Vec<String>,
    pub contexts: Vec<String>,
    /// `rewrite` patches, shallow-merged in step order.
    pub patch: Map<String, Value>,
    pub spawns: Vec<Vec<String>>,
    pub followups: Vec<String>,
    /// (sink, record) intents — the host shim appends the JSONL lines.
    pub journal: Vec<(String, Map<String, Value>)>,
    /// Ill-typed evaluations and failed `run` children — observable, never
    /// silently swallowed. A well-typed program produces none (Theorem 2).
    pub violations: Vec<String>,
    /// Host-facing user messages (`systemMessage` family).
    pub system: Vec<String>,
    /// Opaque host-resume payloads contributed by `defer` rulings, in step
    /// order. The engine carries them verbatim; the host interprets them on
    /// resumption. A payload stays recorded even when a stronger verdict
    /// outranks the defer that produced it.
    pub defers: Vec<Value>,
    /// External-validator escalations contributed by `forward` rulings, in
    /// step order — returned intents, like spawns: the host dispatches them.
    pub forwards: Vec<ForwardTarget>,
    /// Raw stdout JSON of a `run` child — transient carrier for `capture`
    /// mode; not part of the monoid (merge ignores it).
    pub captured: Option<Value>,
    /// The invocation's wall-clock budget expired before the fold completed.
    /// A timed-out response is not authoritative: the CLI emits fail-open
    /// `{}`, commits no state and performs no returned effects. Merge keeps
    /// the flag once any branch has set it.
    pub timed_out: bool,
}

impl Response {
    /// `⊕` — append in order; `decision` joins by `max` (Block > Approve).
    pub fn merge(mut self, o: Response) -> Response {
        self.decision = self.decision.max(o.decision);
        self.reasons.extend(o.reasons);
        self.contexts.extend(o.contexts);
        self.patch.extend(o.patch);
        self.spawns.extend(o.spawns);
        self.followups.extend(o.followups);
        self.journal.extend(o.journal);
        self.violations.extend(o.violations);
        self.system.extend(o.system);
        self.defers.extend(o.defers);
        self.forwards.extend(o.forwards);
        self.timed_out |= o.timed_out;
        self
    }
}

impl Decision {
    /// The host-neutral spelling used by the verdict document. The DSL's
    /// explicit allow is `approve` (matching the wire field), not `allow`.
    pub fn as_str(self) -> &'static str {
        match self {
            Decision::None => "none",
            Decision::Approve => "approve",
            Decision::Defer => "defer",
            Decision::Forward => "forward",
            Decision::Block => "block",
        }
    }
}
