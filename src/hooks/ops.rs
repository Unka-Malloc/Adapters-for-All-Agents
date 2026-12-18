//! Native hook operators. Domain policy and state belong to the caller.
use super::runtime::{self, caps::HarnessCaps, Response};
use super::{
    adapt, harnesses, HookDecl, HookEvent, HookIntent, HookSurface, InstallationPlan, Support,
    WriteMode,
};
use serde_json::Value;
use std::path::Path;

pub type HookDescriptor = harnesses::Harness;

pub trait HookOps: Send + Sync {
    fn descriptor(&self) -> &HookDescriptor;
    fn capabilities(&self) -> Option<HarnessCaps> {
        runtime::caps::capabilities(self.descriptor().id)
    }
    fn lower(&self, declarations: &[HookDecl]) -> InstallationPlan {
        adapt(&self.descriptor().surface, declarations)
    }
    fn native_key(&self, event: HookEvent) -> Option<&'static str> {
        native_key(&self.descriptor().surface, event)
    }
    fn support(&self, event: HookEvent, intent: HookIntent) -> Support {
        surface_support(&self.descriptor().surface, event, intent)
    }
    fn destination(&self, relative: &Path) -> Option<WriteMode> {
        use HookSurface::*;
        match &self.descriptor().surface {
            Claude { file, at, .. } if relative == Path::new(file) => {
                Some(WriteMode::JsonMerge { at: (*at).into() })
            }
            NamedBundle { file, .. } | Flat { file, .. } if relative == Path::new(file) => {
                Some(WriteMode::JsonMerge { at: String::new() })
            }
            Extension { file, .. } if relative == Path::new(file) => Some(WriteMode::Create),
            ClaudeBundle { dir, .. } | FlatBundle { dir, .. }
                if relative.parent() == Some(Path::new(dir))
                    && relative.extension().is_some_and(|ext| ext == "json") =>
            {
                Some(WriteMode::Create)
            }
            _ => Option::None,
        }
    }
    fn normalize(&self, event: HookEvent, payload: &Value) -> Result<Value, &'static str> {
        let mut fields = payload.as_object().ok_or("invalid hook payload")?.clone();
        // Preserve the original vocabulary alongside normalized aliases. A
        // conflicting event must not be evaluated under another event's policy.
        for declared in ["hook_event_name", "hookEventName"]
            .iter()
            .filter_map(|name| fields.get(*name))
        {
            let declared = declared.as_str().ok_or("invalid hook event")?;
            let runtime: runtime::HookEvent = event.into();
            if self.native_key(event) != Some(declared)
                && declared != runtime.dsl_name()
                && declared != runtime.pascal_name()
                && self
                    .capabilities()
                    .is_none_or(|caps| caps.event_name(runtime) != declared)
            {
                return Err("hook event mismatch");
            }
        }
        for (name, aliases) in [
            ("session_id", &["sessionId"][..]),
            ("tool_name", &["toolName"][..]),
            ("tool_input", &["toolInput"][..]),
        ] {
            for alias in aliases {
                if let Some(value) = fields.get(*alias).cloned() {
                    if fields.get(name).is_some_and(|prior| prior != &value) {
                        return Err("ambiguous hook payload");
                    }
                    fields.insert(name.into(), value);
                }
            }
        }
        Ok(Value::Object(fields))
    }
    fn encode(&self, event: runtime::HookEvent, response: &Response) -> Result<Value, Vec<String>> {
        let caps = self
            .capabilities()
            .ok_or_else(|| vec![format!("unknown harness {}", self.descriptor().id)])?;
        runtime::emit::encode(self.descriptor().id, &caps, event, response)
    }
    fn bound_contract(&self, intent: HookIntent, contract: &mut Value) {
        bound_contract(intent, contract);
    }
    fn establishes_decision(&self, event: HookEvent, contract: &Value) -> bool {
        establishes_decision(self.capabilities().as_ref(), event, contract)
    }
    fn contract_verdict(&self, event: HookEvent, contract: &Value) -> &'static str {
        contract_verdict(self.capabilities().as_ref(), event, contract)
    }
    fn denies(&self, event: HookEvent, contract: &Value) -> bool {
        contract_denies(self.capabilities().as_ref(), event, contract)
    }
}

impl HookOps for HookDescriptor {
    fn descriptor(&self) -> &HookDescriptor {
        self
    }
}

pub fn operator(name: &str) -> Option<&'static dyn HookOps> {
    harnesses::lookup(name).map(|descriptor| descriptor as &dyn HookOps)
}

pub fn operators() -> impl Iterator<Item = &'static dyn HookOps> {
    harnesses::NAMES.iter().filter_map(|name| operator(name))
}

use serde_json::Map;
pub fn native_key(surface: &HookSurface, event: HookEvent) -> Option<&'static str> {
    match surface {
        HookSurface::None => None,
        HookSurface::Claude { events, .. } | HookSurface::ClaudeBundle { events, .. } => {
            events.contains(&event).then(|| event.claude_name())
        }
        HookSurface::NamedBundle { map, .. }
        | HookSurface::Flat { map, .. }
        | HookSurface::FlatBundle { map, .. }
        | HookSurface::Extension { map, .. } => map
            .iter()
            .find(|(mapped, _)| *mapped == event)
            .map(|(_, native)| *native),
    }
}

/// Whether a binding's reaction is admissible on this surface: generated
/// extension observers can only observe — an `Enforce`/`Inject`/`Rewrite`
/// intent honestly reports unsupported there.
fn surface_support(surface: &HookSurface, event: HookEvent, intent: HookIntent) -> Support {
    let Some(_) = native_key(surface, event) else {
        return Support::Unsupported;
    };
    if matches!(surface, HookSurface::Extension { .. }) && intent != HookIntent::Notify {
        return Support::Unsupported;
    }
    match surface {
        HookSurface::Claude { .. } | HookSurface::ClaudeBundle { .. } => Support::Native,
        _ => Support::Adapted,
    }
}

fn bound_contract(intent: HookIntent, contract: &mut Value) {
    if intent == HookIntent::Enforce {
        return;
    }
    let Some(map) = contract.as_object_mut() else {
        return;
    };
    // Decision and suspension vocabulary — observation may not speak it.
    for key in [
        "decision",
        "continue",
        "terminationBehavior",
        "resume",
        "validator",
        "forwards",
        "systemMessage",
    ] {
        map.remove(key);
    }
    if intent != HookIntent::Rewrite {
        for key in ["overwrite", "updatedInput"] {
            map.remove(key);
        }
    }
    if let Some(hso) = map
        .get_mut("hookSpecificOutput")
        .and_then(Value::as_object_mut)
    {
        for key in [
            "permissionDecision",
            "permissionDecisionReason",
            // The nested PermissionRequest verdict object — a Notify
            // binding must not smuggle an allow/deny through it either.
            "decision",
            "resume",
            "validator",
            "forwards",
        ] {
            hso.remove(key);
        }
        if intent != HookIntent::Rewrite {
            hso.remove("updatedInput");
        }
    }
}

/// Events carrying a pending action the host can hold for review — the
/// only surface where the generic dialect's `permissionDecision` slot has
/// a native channel. It is the same set `emit` lets a `forward` lower
/// onto: a review verdict on any other event is a contract the host
/// does not read. `PermissionRequest` is absent on purpose — its native
/// verdict is `hookSpecificOutput.decision.behavior`, a different channel
/// the classification arms below handle separately.
fn permission_shaped(event: HookEvent) -> bool {
    matches!(
        event,
        HookEvent::PreToolUse | HookEvent::PreShellExec | HookEvent::PreMcpExec
    )
}

/// The native PermissionRequest verdict `hookSpecificOutput.decision`
/// carries — `behavior` answers the pending permission question with
/// `allow` or `deny`; the event reads neither the top-level `decision`
/// member nor the `permissionDecision` slot other permission-shaped
/// events consult.
fn permission_request_decision(contract: &Value) -> Option<&Map<String, Value>> {
    contract
        .get("hookSpecificOutput")
        .and_then(Value::as_object)
        .and_then(|hso| hso.get("decision"))
        .and_then(Value::as_object)
}

/// Whether a produced contract actually establishes a decision the
/// selected harness can act on for the bound event — not merely whether
/// some member looks decision-shaped. The accepted vocabulary is per
/// wire-contract family *and* bound event, taken from the same
/// capability table `emit` lowers through: the generic (claude)
/// dialect's `decision` verdicts and its `permissionDecision` review
/// slot (which exists only where a pending action does), cursor's
/// `continue` flag, antigravity's closed per-event domains. A decision
/// member whose *value* the host does not consult for this event — a
/// made-up verdict string, an `{}` answer, a Stop-shaped verdict on
/// PreToolUse — establishes nothing; an applicable enforcement binding
/// then owes the host a denial, not an abstention.
fn establishes_decision(caps: Option<&HarnessCaps>, event: HookEvent, contract: &Value) -> bool {
    let Some(map) = contract.as_object() else {
        return false;
    };
    let family = caps.map(|c| c.family).unwrap_or_default();
    match family {
        "cursor" => map.get("continue").is_some_and(Value::is_boolean),
        // Antigravity's domain is closed *and* per-event: PreToolUse
        // reads {allow, deny}, Stop reads {continue, stop}, and
        // PostInvocation's held verdict rides `terminationBehavior`.
        // Every other event documents no decision channel at all.
        "antigravity" => match event {
            HookEvent::PreToolUse => matches!(
                map.get("decision").and_then(Value::as_str),
                Some("allow" | "deny")
            ),
            HookEvent::Stop => matches!(
                map.get("decision").and_then(Value::as_str),
                Some("continue" | "stop")
            ),
            HookEvent::PostAgentResponse => {
                map.get("terminationBehavior").and_then(Value::as_str) == Some("force_continue")
            }
            _ => false,
        },
        _ => {
            if event == HookEvent::PermissionRequest {
                // The event's own verdict channel exists only where the
                // matrix records it: a `behavior` member on a host
                // without the channel — or on an observation-only event
                // like kimi's — establishes nothing the host applies.
                // An absent entry means the host lowers PermissionRequest
                // onto its generic `decision` slot, checked below.
                return match caps
                    .map(|c| c.verdict_support(event.into()))
                    .unwrap_or(runtime::Support::Unknown)
                {
                    runtime::Support::Supported => permission_request_decision(contract)
                        .is_some_and(|d| {
                            matches!(
                                d.get("behavior").and_then(Value::as_str),
                                Some("allow" | "deny")
                            )
                        }),
                    runtime::Support::Unsupported => false,
                    _ => {
                        matches!(
                            map.get("decision").and_then(Value::as_str),
                            Some("block" | "deny" | "approve" | "allow" | "defer" | "ask")
                        ) || map.get("continue").is_some_and(Value::is_boolean)
                    }
                };
            }
            matches!(
                map.get("decision").and_then(Value::as_str),
                Some(
                    "block"
                        | "deny"
                        | "approve"
                        | "allow"
                        | "defer"
                        | "ask"
                        | "forward"
                        | "escalate"
                )
            ) || map.get("continue").is_some_and(Value::is_boolean)
                || (permission_shaped(event)
                    && map
                        .get("hookSpecificOutput")
                        .and_then(Value::as_object)
                        .is_some_and(|hso| {
                            matches!(
                                hso.get("permissionDecision").and_then(Value::as_str),
                                Some("allow" | "deny" | "ask")
                            )
                        }))
        }
    }
}

/// Whether the contract's decision is a host-observable denial for the
/// bound event, per the same family vocabulary — the verdict a held
/// token records so a later guarded delivery can replay the applicable
/// outcome.
fn contract_denies(caps: Option<&HarnessCaps>, event: HookEvent, contract: &Value) -> bool {
    let Some(map) = contract.as_object() else {
        return false;
    };
    let family = caps.map(|c| c.family).unwrap_or_default();
    let top = map.get("decision").and_then(Value::as_str);
    match family {
        "cursor" => map.get("continue") == Some(&Value::Bool(false)),
        "antigravity" => match event {
            HookEvent::PreToolUse => top == Some("deny"),
            // Block lowers to `continue` on Stop — the held verdict
            // refuses the pending transition.
            HookEvent::Stop => top == Some("continue"),
            HookEvent::PostAgentResponse => {
                map.get("terminationBehavior").and_then(Value::as_str) == Some("force_continue")
            }
            _ => false,
        },
        _ => {
            if event == HookEvent::PermissionRequest {
                // Same channel boundary as `establishes_decision`: a
                // `behavior: deny` on a host that never reads it cannot
                // be counted as a delivered veto.
                return match caps
                    .map(|c| c.verdict_support(event.into()))
                    .unwrap_or(runtime::Support::Unknown)
                {
                    runtime::Support::Supported => {
                        permission_request_decision(contract)
                            .and_then(|d| d.get("behavior"))
                            .and_then(Value::as_str)
                            == Some("deny")
                    }
                    runtime::Support::Unsupported => false,
                    _ => {
                        matches!(top, Some("block") | Some("deny"))
                            || map.get("continue") == Some(&Value::Bool(false))
                    }
                };
            }
            matches!(top, Some("block") | Some("deny"))
                || map.get("continue") == Some(&Value::Bool(false))
                || (permission_shaped(event)
                    && map
                        .get("hookSpecificOutput")
                        .and_then(Value::as_object)
                        .and_then(|hso| hso.get("permissionDecision"))
                        .and_then(Value::as_str)
                        == Some("deny"))
        }
    }
}

/// The verdict label a confirmed dispatch leaves on its token: `deny`
/// when the delivered contract vetoes, `escalate` when it defers or
/// forwards for review (a guarded replay cannot reproduce a review, so
/// it denies rather than abstaining), `pass` otherwise. A bare legacy
/// `confirmed` line carries no verdict and reads as unresolved.
fn contract_verdict(
    caps: Option<&HarnessCaps>,
    event: HookEvent,
    contract: &Value,
) -> &'static str {
    if contract_denies(caps, event, contract) {
        return "deny";
    }
    let escalated = match contract.get("decision").and_then(Value::as_str) {
        Some("ask") => permission_shaped(event),
        Some(d) => matches!(d, "defer" | "forward" | "escalate"),
        None => false,
    } || (permission_shaped(event)
        && contract
            .get("hookSpecificOutput")
            .and_then(Value::as_object)
            .and_then(|hso| hso.get("permissionDecision"))
            .and_then(Value::as_str)
            == Some("ask"));
    if escalated {
        "escalate"
    } else {
        "pass"
    }
}
