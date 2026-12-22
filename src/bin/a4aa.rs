//! `a4aa` — Adapter-For-All-Agents sidecar.
//!
//! `a4aa serve` runs an NDJSON JSON-RPC 2.0 service on its own stdio so
//! hosts in any language reuse this crate's adapters verbatim:
//!
//! - `session/open`   `{spec: AgentSpec, cwd?, env?, resume?, options?}`
//!   → `{sessionId, nativeSessionId, capabilities, agentInfo?, sessionState?}`
//!   where `options` is `{model?, mode?, effort?, permission?, instructions?, provider?}`.
//! - `session/prompt` `{sessionId, text, model?, effort?, includeNativeSessionId?}`
//!   returns `TurnOutcome`, extended with `nativeSessionId` only on request.
//! - `session/cancel` `{sessionId}` → `{}`
//! - `session/close`  `{sessionId}` → `{}`
//! - `ping`           `{}` → `{protocol: "a4aa.v1", version}`
//!
//! Errors carry `{code, stage, retryable, uncertainEffect}` in `data` so
//! hosts distinguish recovery-required transport failures from permanent
//! configuration errors without parsing message text. A classified refusal
//! additionally carries `failureClass` (`quota_exhausted`, `rate_limited`,
//! `model_overloaded` or `auth_expired`) and, when the provider printed
//! one, `retryAfterMs`.
//!
//! During a prompt the server streams `session/event` notifications
//! `{sessionId, event}` and may call `permission/request` (client→answer
//! `{cancelled: true}` or `{selected: "<optionId>"}`).
//!
//! `a4aa fixture-agent` is a minimal deterministic ACP agent used by this
//! crate's tests and available to host integration tests: it echoes
//! prompts back as `agent_message_chunk` updates, exercises permission and
//! cancel paths on magic words, and never touches the network.

use a4aa::{
    Adapter, AdapterError, AgentEvent, AgentSession, AgentSpec, JsonRpcPeer, PermissionDecision,
    PermissionHandler, PermissionPrompt, RpcDelegate, RpcErrorObject, SessionRequest, TurnRequest,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::sync::Arc;
use tokio::sync::{mpsc, Mutex};

const PROTOCOL: &str = "a4aa.v1";
const VERSION: &str = env!("CARGO_PKG_VERSION");

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mode = std::env::args().nth(1).unwrap_or_default();
    let code = match mode.as_str() {
        "serve" => {
            // `--trust-host-env` declares the launcher's callers trusted:
            // only then may a spec's `InheritAll` env policy cross the
            // sidecar boundary. Without it the wire carries sanitized
            // policies and literals only.
            let trust_host_env = std::env::args()
                .skip(2)
                .any(|arg| arg == "--trust-host-env");
            serve(trust_host_env).await
        }
        "fixture-agent" => fixture_agent(),
        _ => {
            eprintln!("usage: a4aa serve [--trust-host-env] | a4aa fixture-agent");
            2
        }
    };
    std::process::exit(code);
}

// ------------------------------ serve ------------------------------

struct Sessions {
    inner: Mutex<HashMap<String, Arc<AgentSession>>>,
    next: std::sync::atomic::AtomicU64,
    /// Set once host shutdown begins: `session/open` stops admitting new
    /// establishments, and shutdown drains the ones still in flight below.
    closing: std::sync::atomic::AtomicBool,
    /// In-flight `session/open` establishments. Shutdown aborts the ones
    /// whose open future is still running (dropping it terminates the
    /// spawned agent tree) and awaits the ones past open; an entry leaves
    /// the map once its session has landed in `inner`.
    establishing: Mutex<HashMap<u64, Establishment>>,
    establish_next: std::sync::atomic::AtomicU64,
    /// A session that lost its shutdown race failed to close cleanly —
    /// surfaced in the exit code.
    cleanup_failed: std::sync::atomic::AtomicBool,
}

/// One in-flight `session/open` establishment.
struct Establishment {
    /// Set once `open_session` returned: from that moment the task owns a
    /// live session through the handoff (map insert or close), so shutdown
    /// must await it rather than abort it.
    handoff: Arc<std::sync::atomic::AtomicBool>,
    task: tokio::task::JoinHandle<()>,
}

impl Sessions {
    fn new() -> Self {
        Self {
            inner: Mutex::new(HashMap::new()),
            next: std::sync::atomic::AtomicU64::new(1),
            closing: std::sync::atomic::AtomicBool::new(false),
            establishing: Mutex::new(HashMap::new()),
            establish_next: std::sync::atomic::AtomicU64::new(1),
            cleanup_failed: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

/// Typed refusal once shutdown has begun: a new open is rejected, never
/// admitted into a draining sidecar.
fn sidecar_closing() -> RpcErrorObject {
    adapter_error(&AdapterError::permanent("sidecar_closing", "session/open"))
}

struct SidecarDelegate {
    sessions: Arc<Sessions>,
    peer: Arc<std::sync::OnceLock<Arc<JsonRpcPeer>>>,
    peer_ready: Arc<tokio::sync::Notify>,
    closed: Arc<tokio::sync::Notify>,
    /// Whether the launcher's callers are trusted to submit `InheritAll`
    /// env policies: set by `--trust-host-env` at spawn.
    trust_host_env: bool,
}

/// Waits for the shared peer cell; installed immediately after spawn.
async fn wait_peer(
    cell: &Arc<std::sync::OnceLock<Arc<JsonRpcPeer>>>,
    ready: &Arc<tokio::sync::Notify>,
) -> Arc<JsonRpcPeer> {
    loop {
        if let Some(peer) = cell.get() {
            return peer.clone();
        }
        ready.notified().await;
    }
}

impl SidecarDelegate {
    async fn peer(&self) -> Arc<JsonRpcPeer> {
        wait_peer(&self.peer, &self.peer_ready).await
    }

    /// Forward one turn's events as `session/event` notifications.
    async fn forwarder(&self, session_id: String) -> mpsc::UnboundedSender<AgentEvent> {
        let (tx, mut rx) = mpsc::unbounded_channel::<AgentEvent>();
        let peer = self.peer().await;
        tokio::spawn(async move {
            while let Some(event) = rx.recv().await {
                let _ = peer.notify(
                    "session/event",
                    json!({
                        "sessionId": session_id,
                        "event": serde_json::to_value(&event).unwrap_or(Value::Null),
                    }),
                );
            }
        });
        tx
    }
}

/// Permission bridge: relay the ACP permission prompt to the sidecar's
/// client and await its decision. The host knows sessions by the id
/// `session/open` returned, so the agent-native session id is translated
/// to that sidecar id; the native one stays reachable under `raw`.
struct RemotePermission {
    peer: Arc<std::sync::OnceLock<Arc<JsonRpcPeer>>>,
    peer_ready: Arc<tokio::sync::Notify>,
    session_id: String,
}

#[async_trait::async_trait]
impl PermissionHandler for RemotePermission {
    async fn decide(&self, prompt: PermissionPrompt) -> PermissionDecision {
        let peer = wait_peer(&self.peer, &self.peer_ready).await;
        let params = json!({
            "sessionId": self.session_id,
            "toolCallId": prompt.tool_call_id,
            "title": prompt.title,
            "kind": prompt.kind,
            "contentTexts": prompt.content_texts,
            "options": prompt.options,
            "raw": prompt.raw,
        });
        let reply = peer.call("permission/request", params).await;
        match reply {
            Ok(value) => {
                if value.get("cancelled").and_then(Value::as_bool) == Some(true) {
                    return PermissionDecision::Cancelled;
                }
                match value.get("selected").and_then(Value::as_str) {
                    Some(option) => PermissionDecision::Selected(option.to_owned()),
                    None => PermissionDecision::Cancelled,
                }
            }
            Err(_) => PermissionDecision::Cancelled,
        }
    }
}

#[async_trait::async_trait]
impl RpcDelegate for SidecarDelegate {
    async fn on_request(&self, method: &str, params: Value) -> Result<Value, RpcErrorObject> {
        match method {
            "ping" => Ok(json!({"protocol": PROTOCOL, "version": VERSION})),
            "session/open" => self.session_open(params).await,
            "session/prompt" => self.session_prompt(params).await,
            "session/cancel" => self.session_cancel(params).await,
            "session/close" => self.session_close(params).await,
            _ => Err(RpcErrorObject::method_not_found(method)),
        }
    }

    async fn on_protocol_error(&self, error: String) {
        // Malformed/oversized inbound lines are diagnosed on stderr — the
        // protocol channel (stdout) must stay clean.
        eprintln!("a4aa: protocol error from host: {error}");
    }

    async fn on_notification(&self, method: &str, _params: Value) {
        // session/cancel is a request: its outcome (including an unknown
        // session) must be acknowledged. A notification-form cancel would
        // be dropped by convention — that failure must be visible, since a
        // host could otherwise believe the turn was cancelled.
        if method == "session/cancel" {
            eprintln!(
                "a4aa: notification-style session/cancel ignored; \
                 send it as an id-bearing request so the outcome is acknowledged"
            );
        }
    }

    async fn on_closed(&self) {
        self.closed.notify_waiters();
    }
}

/// The sidecar-visible form of a typed `AdapterError`: the host reads
/// `data.code`/`data.stage` to decide recovery policy instead of parsing
/// message text. A structured refusal adds `failureClass` and, when known,
/// `retryAfterMs`; the original fields stay present for older hosts.
fn adapter_error(error: &AdapterError) -> RpcErrorObject {
    let mut data = json!({
        "code": error.code,
        "stage": error.stage,
        "retryable": error.retryable,
        "uncertainEffect": error.uncertain_effect,
    });
    if let Some(failure_class) = error.failure_class {
        data["failureClass"] = json!(failure_class.as_str());
    }
    if let Some(retry_after_ms) = error.retry_after_ms {
        data["retryAfterMs"] = json!(retry_after_ms);
    }
    RpcErrorObject {
        code: -32603,
        message: error.to_string(),
        data: Some(data),
    }
}

impl SidecarDelegate {
    async fn session_open(&self, params: Value) -> Result<Value, RpcErrorObject> {
        let spec: AgentSpec = serde_json::from_value(
            params.get("spec").cloned().unwrap_or(Value::Null),
        )
        .map_err(|error| RpcErrorObject {
            code: -32602,
            message: format!("invalid spec: {error}"),
            data: None,
        })?;
        // A remote sidecar client may not read arbitrary host variables by
        // name: per-name `inherit` on a sanitized policy or `hostEnv`
        // indirections are confined to the inert allowlist, and secret
        // references must be resolved to literals at the custody boundary
        // before crossing the wire. `InheritAll` lets a caller-chosen child
        // read every ambient credential, so it crosses only when the
        // launcher declared its callers trusted (`--trust-host-env`).
        if !env_admitted_over_sidecar(&spec.command.env, self.trust_host_env) {
            return Err(RpcErrorObject {
                code: -32602,
                message: "env policy not admitted over the sidecar: \
                          non-allowlisted inherit names, hostEnv outside the allowlist, \
                          secret references, and InheritAll without --trust-host-env \
                          are refused"
                    .into(),
                data: None,
            });
        }
        // A caller-chosen frame bound is an allocation request: the wire
        // never admits one above the hard ceiling, however trusted the
        // caller. Card-declared surfaces stay under it by construction.
        if let a4aa::model::LaneSpec::Rpc(rpc) = &spec.lane {
            if rpc
                .max_frame_bytes
                .is_some_and(|bytes| bytes > a4aa::framing::MAX_FRAME_BYTES_LIMIT)
            {
                return Err(RpcErrorObject {
                    code: -32602,
                    message: "max_frame_bytes above the global limit".into(),
                    data: None,
                });
            }
        }
        // The ACP lane's auth_key is another client-named EnvSource — hold
        // it to the same policy unless its hostEnv variable is already
        // supplied as a literal in the spec's own env set.
        if let a4aa::model::LaneSpec::Acp {
            auth_key: Some(source),
            ..
        } = &spec.lane
        {
            if !auth_key_admitted_over_sidecar(source, &spec.command.env) {
                return Err(RpcErrorObject {
                    code: -32602,
                    message: "lane auth_key not admitted over the sidecar: hostEnv \
                              outside the allowlist and secret references are refused"
                        .into(),
                    data: None,
                });
            }
        }
        let mut request = SessionRequest::default();
        if let Some(cwd) = params.get("cwd").and_then(Value::as_str) {
            request.cwd = Some(cwd.into());
        }
        if let Some(env) = params.get("env").and_then(Value::as_object) {
            request.env = env
                .iter()
                .filter_map(|(key, value)| value.as_str().map(|v| (key.clone(), v.to_owned())))
                .collect();
        }
        if let Some(resume) = params.get("resume").and_then(Value::as_str) {
            request.resume = Some(resume.to_owned());
        }
        if let Some(options) = params.get("options").and_then(Value::as_object) {
            request.config.model = options
                .get("model")
                .and_then(Value::as_str)
                .map(str::to_owned);
            request.config.mode = options
                .get("mode")
                .and_then(Value::as_str)
                .map(str::to_owned);
            request.config.effort = options
                .get("effort")
                .and_then(Value::as_str)
                .map(str::to_owned);
            request.config.permission = options
                .get("permission")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let nonblank = |key: &str| {
                options
                    .get(key)
                    .and_then(Value::as_str)
                    .filter(|value| !value.trim().is_empty())
                    .map(str::to_owned)
            };
            request.config.instructions = nonblank("instructions");
            request.config.provider = nonblank("provider");
        }

        let id = format!(
            "a4aa-{}",
            self.sessions
                .next
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        // Backpressure: pause admitting new work while the outbound backlog
        // is saturated; control paths (cancel/close/permission answers) are
        // never gated, and no queued frame is ever dropped. A closed peer
        // releases the wait; the establishment gate below still fails closed.
        self.peer().await.outbound_headroom().await;
        let events = self.forwarder(id.clone()).await;
        let adapter = Adapter::new(spec).permission(Arc::new(RemotePermission {
            peer: self.peer.clone(),
            peer_ready: self.peer_ready.clone(),
            session_id: id.clone(),
        }));
        let adapter_capabilities = adapter.capabilities();
        // Establishment runs on its own task, which owns the session through
        // the handoff: once open completes, the same task atomically inserts
        // the session into the map or — if shutdown began meanwhile — closes
        // it. The handler only ever receives the rendered response, so a
        // dropped handler can never strand a live unregistered session.
        let (reply, outcome) = tokio::sync::oneshot::channel::<Result<Value, AdapterError>>();
        let sessions = self.sessions.clone();
        let handoff = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let task_handoff = handoff.clone();
        let open_id = id.clone();
        let establishment = tokio::spawn(async move {
            let session = match adapter.open_session(request, events).await {
                Ok(session) => session,
                Err(error) => {
                    let _ = reply.send(Err(error));
                    return;
                }
            };
            // No yield between the completed open and this flag: shutdown
            // never aborts a task that already owns a live session.
            task_handoff.store(true, std::sync::atomic::Ordering::Release);
            let capabilities = serde_json::to_value(match session.lane() {
                a4aa::LaneSession::Acp(session) => session.capabilities().clone(),
                a4aa::LaneSession::Rpc(session) => session.capabilities(),
                a4aa::LaneSession::Cli(_) | a4aa::LaneSession::Serve(_) => adapter_capabilities,
            })
            .unwrap_or(Value::Null);
            let (agent_info, session_state) = match session.lane() {
                a4aa::LaneSession::Acp(session) => (
                    session
                        .agent_info()
                        .map(|info| json!({"name": info.name, "version": info.version})),
                    Some(session.session_state()),
                ),
                _ => (None, None),
            };
            let response = json!({
                "sessionId": open_id,
                "nativeSessionId": session.session_id(),
                "capabilities": capabilities,
                "agentInfo": agent_info.unwrap_or(Value::Null),
                "sessionState": session_state.unwrap_or(Value::Null),
            });
            let mut sessions_map = sessions.inner.lock().await;
            if sessions.closing.load(std::sync::atomic::Ordering::Acquire) {
                drop(sessions_map);
                if session.close().await.is_err() {
                    sessions
                        .cleanup_failed
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                }
                let _ = reply.send(Err(AdapterError::permanent(
                    "sidecar_closing",
                    "session/open",
                )));
                return;
            }
            sessions_map.insert(open_id, Arc::new(session));
            drop(sessions_map);
            let _ = reply.send(Ok(response));
        });
        let key = self
            .sessions
            .establish_next
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        {
            // Admission and shutdown's drain share this lock: once shutdown
            // begins, no new establishment can register behind it.
            let mut establishing = self.sessions.establishing.lock().await;
            if self
                .sessions
                .closing
                .load(std::sync::atomic::Ordering::Acquire)
            {
                drop(establishing);
                establishment.abort();
                let _ = establishment.await;
                return Err(sidecar_closing());
            }
            establishing.insert(
                key,
                Establishment {
                    handoff,
                    task: establishment,
                },
            );
        }
        let response = match outcome.await {
            Ok(Ok(response)) => response,
            Ok(Err(error)) => {
                self.sessions.establishing.lock().await.remove(&key);
                return Err(adapter_error(&error));
            }
            // Aborted by shutdown: the reply sender dropped with the task.
            Err(_) => return Err(sidecar_closing()),
        };
        self.sessions.establishing.lock().await.remove(&key);
        Ok(response)
    }

    async fn session_prompt(&self, params: Value) -> Result<Value, RpcErrorObject> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .ok_or_else(|| RpcErrorObject {
                code: -32602,
                message: "sessionId required".into(),
                data: None,
            })?;
        let text = params
            .get("text")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let session = {
            let sessions = self.sessions.inner.lock().await;
            sessions.get(session_id).cloned()
        }
        .ok_or_else(|| RpcErrorObject {
            code: -32602,
            message: format!("unknown session: {session_id}"),
            data: None,
        })?;
        // Backpressure: pause starting the turn while the outbound backlog
        // is saturated. Waiting starts no work and starts no dispatch;
        // cancel/close and in-flight control traffic keep flowing.
        self.peer().await.outbound_headroom().await;
        let outcome = session
            .prompt(TurnRequest {
                text,
                model: params
                    .get("model")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
                effort: params
                    .get("effort")
                    .and_then(Value::as_str)
                    .map(str::to_owned),
            })
            .await
            .map_err(|error| adapter_error(&error))?;
        let mut result = serde_json::to_value(outcome).unwrap_or(Value::Null);
        // TurnOutcome readers reject unknown fields. Only opted-in clients
        // receive an id that the lane may have learned during this turn.
        if params.get("includeNativeSessionId") == Some(&Value::Bool(true)) {
            result["nativeSessionId"] = json!(session.session_id());
        }
        Ok(result)
    }

    async fn session_cancel(&self, params: Value) -> Result<Value, RpcErrorObject> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let session = {
            let sessions = self.sessions.inner.lock().await;
            sessions.get(session_id).cloned()
        };
        match session {
            Some(session) => {
                session
                    .cancel()
                    .await
                    .map_err(|error| adapter_error(&error))?;
                Ok(json!({}))
            }
            None => Err(RpcErrorObject {
                code: -32602,
                message: format!("unknown session: {session_id}"),
                data: None,
            }),
        }
    }

    async fn session_close(&self, params: Value) -> Result<Value, RpcErrorObject> {
        let session_id = params
            .get("sessionId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let session = self.sessions.inner.lock().await.get(&session_id).cloned();
        match session {
            Some(session) => {
                session
                    .close()
                    .await
                    .map_err(|error| adapter_error(&error))?;
                self.sessions.inner.lock().await.remove(&session_id);
                Ok(json!({}))
            }
            None => Ok(json!({})),
        }
    }
}

async fn serve(trust_host_env: bool) -> i32 {
    let closed = Arc::new(tokio::sync::Notify::new());
    let delegate = Arc::new(SidecarDelegate {
        sessions: Arc::new(Sessions::new()),
        peer: Arc::new(std::sync::OnceLock::new()),
        peer_ready: Arc::new(tokio::sync::Notify::new()),
        closed: closed.clone(),
        trust_host_env,
    });
    // Ingress stays at the default bound: host→sidecar requests are small
    // control frames (a 64 MiB request would be a paid-prompt blowup). The
    // wide bound belongs to the egress direction only — large agent events
    // flow sidecar→host, bounded by the host's own read limit.
    let peer = JsonRpcPeer::spawn(
        tokio::io::stdin(),
        tokio::io::stdout(),
        delegate.clone(),
        a4aa::observe::none(),
        a4aa::framing::DEFAULT_MAX_MESSAGE_BYTES,
    );
    let _ = delegate.peer.set(peer);
    delegate.peer_ready.notify_waiters();
    closed.notified().await;

    // stdin closed: stop admitting session/opens, terminate establishments
    // still in flight, then close every live session.
    delegate
        .sessions
        .closing
        .store(true, std::sync::atomic::Ordering::Release);
    let establishing: Vec<Establishment> = {
        let mut establishing = delegate.sessions.establishing.lock().await;
        establishing.drain().map(|(_, entry)| entry).collect()
    };
    for entry in establishing {
        // A task still inside `open_session` is aborted: dropping the open
        // future terminates the spawned agent tree. A task past open owns a
        // live session and finishes its close-or-insert instead.
        if !entry.handoff.load(std::sync::atomic::Ordering::Acquire) {
            entry.task.abort();
        }
        if entry.task.await.is_err() && entry.handoff.load(std::sync::atomic::Ordering::Acquire) {
            // The task owned a live session but never finished its
            // close-or-insert (aborted at the boundary, or panicked): the
            // drop killed the tree, but no clean close ran.
            delegate
                .sessions
                .cleanup_failed
                .store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
    let sessions: Vec<Arc<AgentSession>> = {
        let mut sessions = delegate.sessions.inner.lock().await;
        sessions.drain().map(|(_, session)| session).collect()
    };
    let mut exit = 0;
    for session in sessions {
        if let Err(error) = session.close().await {
            eprintln!("session shutdown failed: {error}");
            exit = 1;
        }
    }
    if delegate
        .sessions
        .cleanup_failed
        .load(std::sync::atomic::Ordering::Relaxed)
    {
        exit = 1;
    }
    exit
}

// --------------------------- fixture-agent ---------------------------

/// Minimal ACP agent for deterministic tests. Protocol: ACP v1 over NDJSON.
///
/// Behaviors:
/// - `initialize` → protocolVersion 1, loadSession true.
/// - `session/new|load|resume` → fixed/echoed session id plus the fixture's
///   configuration surfaces: `configOptions` (select lists for `model`,
///   `mode`, `thought_level`, `permissions`) and legacy `modes`/`models`
///   states. `A4AA_FIXTURE_LEGACY` drops the `model`/`mode` configOptions
///   so only the legacy surfaces carry those slots.
///   `A4AA_FIXTURE_NO_PERMISSIONS` drops the `permissions` configOption:
///   the fixture then advertises no permission selector at all, like an
///   agent whose posture is locked by its launch configuration.
/// - `session/set_config_option`, `session/set_mode`, `session/set_model`
///   update the fixture's advertised state and echo it back.
/// - `A4AA_FIXTURE_AUTH` advertises auth method `fixture-auth` and fails
///   session establishment until `authenticate` succeeds for it.
/// - `session/prompt` → two `agent_message_chunk` updates echoing the text,
///   then `{"stopReason":"end_turn"}`. Magic words:
///   - `config-check` → echoes the current selections as
///     `config:model=X,mode=Y,effort=Z,permission=W`.
///   - contains `permission` → first issues `session/request_permission`
///     (option `allow`/`deny`); `deny` selection ends with `refusal`.
///   - contains `wait-for-cancel` → streams chunks until `session/cancel`,
///     then `{"stopReason":"cancelled"}`.
fn fixture_agent() -> i32 {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let legacy = std::env::var_os("A4AA_FIXTURE_LEGACY").is_some();
    let no_permissions = std::env::var_os("A4AA_FIXTURE_NO_PERMISSIONS").is_some();
    let restore_unknown = std::env::var_os("A4AA_FIXTURE_RESTORE_UNKNOWN").is_some();
    let model_reply = std::env::var("A4AA_FIXTURE_MODEL_REPLY").unwrap_or_default();
    let require_auth = std::env::var_os("A4AA_FIXTURE_AUTH").is_some();
    let mut authenticated = !require_auth;
    // Current session configuration selections, keyed by slot.
    let mut selections = std::collections::BTreeMap::<String, String>::from([
        ("model".to_owned(), "fixture-small".to_owned()),
        ("mode".to_owned(), "code".to_owned()),
        ("thought_level".to_owned(), "low".to_owned()),
        ("permissions".to_owned(), "safe".to_owned()),
    ]);
    let option_id = |slot: &str| format!("cfg-{slot}");
    let option_values = |slot: &str| -> Vec<(&str, &str)> {
        match slot {
            "model" => vec![
                ("fixture-small", "Fixture Small"),
                ("fixture-large", "Fixture Large"),
            ],
            "mode" => vec![("code", "Code"), ("ask", "Ask")],
            "thought_level" => vec![("low", "Low"), ("high", "High")],
            "permissions" => vec![("safe", "Safe"), ("open", "Open")],
            _ => vec![],
        }
    };
    let config_options = |selections: &std::collections::BTreeMap<String, String>, legacy: bool| {
        let mut options = Vec::new();
        for slot in ["model", "mode", "thought_level", "permissions"] {
            if legacy && (slot == "model" || slot == "mode") {
                continue;
            }
            if no_permissions && slot == "permissions" {
                continue;
            }
            let values = option_values(slot)
                .into_iter()
                .map(|(value, name)| json!({"value": value, "name": name}))
                .collect::<Vec<_>>();
            options.push(json!({
                "id": option_id(slot),
                "name": slot,
                "category": slot,
                "type": "select",
                "currentValue": selections.get(slot).cloned().unwrap_or_default(),
                "options": values,
            }));
        }
        Value::Array(options)
    };
    let modes_state = |selections: &std::collections::BTreeMap<String, String>| {
        json!({
            "currentModeId": selections.get("mode").cloned().unwrap_or_default(),
            "availableModes": [
                {"id": "code", "name": "Code"},
                {"id": "ask", "name": "Ask"}
            ]
        })
    };
    let models_state = |selections: &std::collections::BTreeMap<String, String>| {
        json!({
            "currentModelId": selections.get("model").cloned().unwrap_or_default(),
            "availableModels": [
                {"modelId": "fixture-small", "name": "Fixture Small"},
                {"modelId": "fixture-large", "name": "Fixture Large"}
            ]
        })
    };
    let session_state = |session_id: Value,
                         selections: &std::collections::BTreeMap<String, String>,
                         legacy: bool| {
        json!({
            "sessionId": session_id,
            "configOptions": config_options(selections, legacy),
            "modes": modes_state(selections),
            "models": models_state(selections),
        })
    };
    // A prompt that streams until `session/cancel` arrives: the response is
    // deferred and answered with `cancelled`.
    let mut deferred_prompt: Option<(Value, String)> = None;
    // A prompt blocked on a permission reply: (prompt id, text, session id).
    // Resolved by the response frame with id 9000.
    let mut pending_permission: Option<(Value, String, String)> = None;

    let write = |stdout: &std::io::Stdout, value: Value| {
        let mut out = stdout.lock();
        let _ = out.write_all(value.to_string().as_bytes());
        let _ = out.write_all(b"\n");
        let _ = out.flush();
    };

    // Finish a prompt: echo chunks then the final response.
    fn finish_prompt(
        stdout: &std::io::Stdout,
        prompt_id: Value,
        session_id: &str,
        text: &str,
        granted: bool,
    ) {
        let write = |value: Value| {
            let mut out = stdout.lock();
            let _ = out.write_all(value.to_string().as_bytes());
            let _ = out.write_all(b"\n");
            let _ = out.flush();
        };
        let chunk = if granted {
            format!("granted: {text}")
        } else {
            format!("echo: {text}")
        };
        let mut mid = chunk.len() / 2;
        while !chunk.is_char_boundary(mid) {
            mid -= 1;
        }
        for piece in [&chunk[..mid], &chunk[mid..]] {
            write(json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "sessionId": session_id,
                    "update": {"sessionUpdate": "agent_message_chunk",
                               "content": {"type": "text", "text": piece}}
                }
            }));
        }
        write(json!({
            "jsonrpc": "2.0", "id": prompt_id,
            "result": {
                "stopReason": if text.contains("permission") && !granted {
                    "refusal"
                } else {
                    "end_turn"
                }
            }
        }));
    }

    for line in stdin.lock().lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(frame) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Request ids are arbitrary JSON values — echo them back verbatim.
        let id = frame.get("id").cloned();
        let method = frame.get("method").and_then(Value::as_str).unwrap_or("");
        let params = frame.get("params").cloned().unwrap_or(Value::Null);

        // Our own outbound request (permission) answers arrive as plain
        // response frames — finish the deferred prompt.
        if method.is_empty() && id == Some(json!(9_000)) {
            if let Some((prompt_id, text, session_id)) = pending_permission.take() {
                // Response shape: {"result": {"outcome": {"outcome":
                // "selected", "optionId": "allow"}}} — the internally-tagged
                // enum nests under the response's own `outcome` field.
                let result = frame.get("result").cloned().unwrap_or(Value::Null);
                let outcome = result.get("outcome").cloned().unwrap_or(Value::Null);
                let granted = outcome
                    .get("outcome")
                    .and_then(Value::as_str)
                    .is_some_and(|kind| kind == "selected")
                    && outcome.get("optionId").and_then(Value::as_str) == Some("allow");
                finish_prompt(&stdout, prompt_id, &session_id, &text, granted);
            }
            continue;
        }

        match method {
            "initialize" => write(
                &stdout,
                json!({
                    "jsonrpc": "2.0", "id": id,
                    "result": {
                        "protocolVersion": 1,
                        "agentCapabilities": {
                            "loadSession": true,
                            "promptCapabilities": {"image": false, "audio": false, "embeddedContext": true},
                            "mcpCapabilities": {"http": false, "sse": false}
                        },
                        "agentInfo": {"name": "a4aa-fixture", "version": VERSION},
                        "authMethods": if require_auth {
                            json!([{"id": "fixture-auth", "name": "Fixture Auth"}])
                        } else {
                            json!([])
                        }
                    }
                }),
            ),
            "authenticate" => {
                let ok = params.get("methodId").and_then(Value::as_str) == Some("fixture-auth");
                if ok {
                    authenticated = true;
                }
                write(
                    &stdout,
                    json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": {}
                    }),
                );
            }
            "session/new" => {
                if !authenticated {
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0", "id": id,
                            "error": {"code": -32000, "message": "authentication required"}
                        }),
                    );
                    continue;
                }
                write(
                    &stdout,
                    json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": session_state(json!("fixture-session-1"), &selections, legacy)
                    }),
                );
            }
            "session/load" | "session/resume" => {
                if !authenticated {
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0", "id": id,
                            "error": {"code": -32000, "message": "authentication required"}
                        }),
                    );
                    continue;
                }
                write(
                    &stdout,
                    json!({
                        "jsonrpc": "2.0", "id": id,
                        "result": if restore_unknown { json!({}) } else { session_state(
                            params.get("sessionId").cloned().unwrap_or(json!("fixture-resumed")),
                            &selections, legacy) }
                    }),
                );
            }
            "session/set_config_option" => {
                let config_id = params.get("configId").and_then(Value::as_str).unwrap_or("");
                let value = params.get("value").and_then(Value::as_str).unwrap_or("");
                let slot = config_id.strip_prefix("cfg-").unwrap_or("");
                if option_values(slot).iter().any(|(v, _)| *v == value) {
                    selections.insert(slot.to_owned(), value.to_owned());
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0", "id": id,
                            "result": {"configOptions": config_options(&selections, legacy)}
                        }),
                    );
                } else {
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0", "id": id,
                            "error": {"code": -32602, "message": format!("unknown option value: {config_id}")}
                        }),
                    );
                }
            }
            "session/set_mode" => {
                let mode = params.get("modeId").and_then(Value::as_str).unwrap_or("");
                if option_values("mode").iter().any(|(v, _)| *v == mode) {
                    selections.insert("mode".to_owned(), mode.to_owned());
                    write(&stdout, json!({"jsonrpc": "2.0", "id": id, "result": {}}));
                } else {
                    write(
                        &stdout,
                        json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32602, "message": format!("unknown mode: {mode}")}}),
                    );
                }
            }
            "session/set_model" => {
                let model = params.get("modelId").and_then(Value::as_str).unwrap_or("");
                if option_values("model").iter().any(|(v, _)| *v == model) {
                    selections.insert("model".to_owned(), model.to_owned());
                    let response = match model_reply.as_str() {
                        "empty" => json!({}),
                        "mismatch" => {
                            selections.insert("model".to_owned(), "fixture-small".to_owned());
                            json!({"models":models_state(&selections)})
                        }
                        "malformed" => json!({"models":{"currentModelId":42}}),
                        _ => json!({"models":models_state(&selections)}),
                    };
                    write(
                        &stdout,
                        json!({"jsonrpc": "2.0", "id": id,
                            "result": response}),
                    );
                } else {
                    write(
                        &stdout,
                        json!({"jsonrpc": "2.0", "id": id,
                        "error": {"code": -32602, "message": format!("unknown model: {model}")}}),
                    );
                }
            }
            "session/cancel" => {
                if let Some((prompt_id, _)) = deferred_prompt.take() {
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0", "id": prompt_id,
                            "result": {"stopReason": "cancelled"}
                        }),
                    );
                }
            }
            "session/prompt" => {
                let prompt_text = params
                    .get("prompt")
                    .and_then(Value::as_array)
                    .and_then(|blocks| blocks.first())
                    .and_then(|b| b.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                let session_id = params
                    .get("sessionId")
                    .and_then(Value::as_str)
                    .unwrap_or("fixture-session-1")
                    .to_owned();

                if prompt_text.contains("config-check") {
                    finish_prompt(
                        &stdout,
                        id.unwrap_or(Value::Null),
                        &session_id,
                        &format!(
                            "config:model={},mode={},effort={},perm={}",
                            selections.get("model").cloned().unwrap_or_default(),
                            selections.get("mode").cloned().unwrap_or_default(),
                            selections.get("thought_level").cloned().unwrap_or_default(),
                            selections.get("permissions").cloned().unwrap_or_default(),
                        ),
                        false,
                    );
                    continue;
                }

                if prompt_text.contains("permission") {
                    // Issue a permission request; the response frame arrives
                    // on a later loop iteration (matched by id 9000 above).
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0", "id": 9000,
                            "method": "session/request_permission",
                            "params": {
                                "sessionId": session_id,
                                "toolCall": {
                                    "toolCallId": "fixture-call-1",
                                    "title": "Fixture tool call",
                                    "kind": "execute",
                                    "content": [],
                                    "locations": []
                                },
                                "options": [
                                    {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
                                    {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
                                ]
                            }
                        }),
                    );
                    pending_permission = Some((id.unwrap_or(Value::Null), prompt_text, session_id));
                    continue;
                }

                if prompt_text.contains("usage-report") {
                    // A mid-turn usage record rides a notification, the
                    // same carrier pi uses (`params.message.usage`).
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0",
                            "method": "session/update",
                            "params": {
                                "sessionId": session_id,
                                "message": {"usage": {"input": 7, "output": 3,
                                                      "cacheRead": 5, "totalTokens": 10}}
                            }
                        }),
                    );
                    finish_prompt(
                        &stdout,
                        id.unwrap_or(Value::Null),
                        &session_id,
                        &prompt_text,
                        false,
                    );
                    continue;
                }

                if prompt_text.contains("wait-for-cancel") {
                    // Stream a burst of chunks, then defer the response until
                    // `session/cancel` arrives (handled above).
                    for index in 0..3 {
                        write(
                            &stdout,
                            json!({
                                "jsonrpc": "2.0",
                                "method": "session/update",
                                "params": {
                                    "sessionId": session_id,
                                    "update": {"sessionUpdate": "agent_message_chunk",
                                               "content": {"type": "text", "text": format!("tick-{index} ")}}
                                }
                            }),
                        );
                    }
                    deferred_prompt = Some((id.unwrap_or(Value::Null), session_id));
                    continue;
                }
                finish_prompt(
                    &stdout,
                    id.unwrap_or(Value::Null),
                    &session_id,
                    &prompt_text,
                    false,
                );
            }
            _ => {
                // Notifications carry no id — never answer them.
                if let Some(id) = id {
                    write(
                        &stdout,
                        json!({
                            "jsonrpc": "2.0", "id": id,
                            "error": {"code": -32601, "message": "method not found"}
                        }),
                    );
                }
            }
        }
    }
    0
}

/// Whether a spec's env policy may cross the sidecar boundary.
///
/// Caller-supplied `set` mappings and `Sanitized.inherit` names are checked so
/// a remote peer cannot remap an arbitrary host variable into a different env
/// key or request an unresolved `secret` reference without supplying a literal.
/// `InheritAll` additionally requires the launcher's trusted-caller opt-in:
/// Environment Fidelity applies to trusted local launches, while an untrusted
/// wire caller may only name allowlisted inherits and resolved literals.
fn env_admitted_over_sidecar(env: &a4aa::EnvPolicy, trusted: bool) -> bool {
    let allowed = |name: &str| a4aa::env::INHERITED_ENV.contains(&name);
    let set_admitted = |set: &std::collections::BTreeMap<String, a4aa::EnvValue>| {
        set.values().all(|value| match value {
            a4aa::EnvValue::Literal(_) => true,
            a4aa::EnvValue::Source(source) => env_source_admitted_over_sidecar(source),
        })
    };
    match env {
        a4aa::EnvPolicy::InheritAll { set } => trusted && set_admitted(set),
        a4aa::EnvPolicy::Sanitized { inherit, set } => {
            inherit.iter().all(|name| allowed(name)) && set_admitted(set)
        }
    }
}

/// Whether `acp.auth_key` may cross the sidecar boundary. The admitted
/// spec must carry its own usable value in the resolved environment —
/// either a non-empty caller literal, or an allowlisted name the env
/// policy itself inherits — so the resolver never has to fall back on the
/// ambient host variable for a wire-supplied spec. A present-but-empty
/// literal is not proof of possession: it only shadows the host value
/// while leaving the fallback to refill it.
fn auth_key_admitted_over_sidecar(source: &a4aa::EnvSource, env: &a4aa::EnvPolicy) -> bool {
    let a4aa::EnvSource::HostEnv { host_env } = source else {
        return env_source_admitted_over_sidecar(source);
    };
    let (inherit, set) = match env {
        a4aa::EnvPolicy::InheritAll { set } => (None, set),
        a4aa::EnvPolicy::Sanitized { inherit, set } => (Some(inherit), set),
    };
    match set.get(host_env) {
        Some(a4aa::EnvValue::Literal(value)) => !value.is_empty(),
        Some(a4aa::EnvValue::Source(_)) => false,
        None => match env {
            a4aa::EnvPolicy::InheritAll { .. } => true,
            a4aa::EnvPolicy::Sanitized { .. } => {
                env_source_admitted_over_sidecar(source)
                    && inherit.is_some_and(|names| names.iter().any(|n| n == host_env))
            }
        },
    }
}

/// Whether a single `EnvSource` may cross the sidecar boundary — the same
/// allowlist as spawn env: `hostEnv` must name an `INHERITED_ENV` member,
/// secret references are refused.
fn env_source_admitted_over_sidecar(source: &a4aa::EnvSource) -> bool {
    match source {
        a4aa::EnvSource::HostEnv { host_env } => {
            a4aa::env::INHERITED_ENV.contains(&host_env.as_str())
        }
        a4aa::EnvSource::Secret { .. } => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(name: &str) -> a4aa::EnvSource {
        a4aa::EnvSource::HostEnv {
            host_env: name.into(),
        }
    }

    #[test]
    fn sidecar_env_sources_follow_the_spawn_allowlist() {
        assert!(env_source_admitted_over_sidecar(&host("PATH")));
        assert!(env_source_admitted_over_sidecar(&host("HOME")));
        // Anything off the allowlist — credentials in particular — is refused
        // when requested as an unresolved HostEnv source.
        for name in ["OPENAI_API_KEY", "AWS_SECRET_ACCESS_KEY", "GH_TOKEN"] {
            assert!(
                !env_source_admitted_over_sidecar(&host(name)),
                "{name} must not cross the sidecar boundary as an unresolved HostEnv"
            );
        }
        assert!(!env_source_admitted_over_sidecar(
            &a4aa::EnvSource::Secret {
                secret: String::from("any-ref")
            }
        ));
    }

    #[test]
    fn sidecar_env_policy_matches_source_rules() {
        use std::collections::BTreeMap;
        let mut set = BTreeMap::new();
        set.insert("SAFE".to_owned(), a4aa::EnvValue::Literal("1".into()));
        set.insert("PATH".to_owned(), a4aa::EnvValue::Source(host("PATH")));
        assert!(env_admitted_over_sidecar(
            &a4aa::EnvPolicy::Sanitized {
                inherit: vec!["PATH".into()],
                set: set.clone(),
            },
            false
        ));
        // InheritAll crosses only when the launcher declared its callers
        // trusted: an untrusted wire caller gets refused even with an empty
        // set, or ambient credentials would leak to a caller-chosen child.
        assert!(env_admitted_over_sidecar(
            &a4aa::EnvPolicy::InheritAll { set: set.clone() },
            true
        ));
        assert!(!env_admitted_over_sidecar(
            &a4aa::EnvPolicy::InheritAll { set: set.clone() },
            false
        ));
        assert!(!env_admitted_over_sidecar(
            &a4aa::EnvPolicy::InheritAll {
                set: BTreeMap::new()
            },
            false
        ));
        let auth_env = a4aa::EnvPolicy::InheritAll {
            set: BTreeMap::from([(
                "DEVIN_API_KEY".to_owned(),
                a4aa::EnvValue::Literal("resolved-token".into()),
            )]),
        };
        assert!(auth_key_admitted_over_sidecar(
            &host("DEVIN_API_KEY"),
            &auth_env
        ));
        // InheritAll resolves the whole host environment into the child, so
        // the resolved env carries the key itself — the child already sees
        // the same value the authenticate request would send it.
        assert!(auth_key_admitted_over_sidecar(
            &host("DEVIN_API_KEY"),
            &a4aa::EnvPolicy::InheritAll {
                set: BTreeMap::new()
            }
        ));
        // A Sanitized caller must prove possession with a non-empty literal
        // for an off-allowlist name; an empty literal only shadows the host
        // value while the resolver's fallback would refill it.
        let empty_literal = a4aa::EnvPolicy::Sanitized {
            inherit: vec![],
            set: BTreeMap::from([(
                "DEVIN_API_KEY".to_owned(),
                a4aa::EnvValue::Literal(String::new()),
            )]),
        };
        assert!(!auth_key_admitted_over_sidecar(
            &host("DEVIN_API_KEY"),
            &empty_literal
        ));
        let resolved_literal = a4aa::EnvPolicy::Sanitized {
            inherit: vec![],
            set: BTreeMap::from([(
                "DEVIN_API_KEY".to_owned(),
                a4aa::EnvValue::Literal("caller-token".into()),
            )]),
        };
        assert!(auth_key_admitted_over_sidecar(
            &host("DEVIN_API_KEY"),
            &resolved_literal
        ));
        // An allowlisted name is fine when the policy itself inherits it —
        // the resolved env then carries a value the caller could pass
        // anyway — but never when the spec leaves it to the host fallback.
        assert!(auth_key_admitted_over_sidecar(
            &host("PATH"),
            &a4aa::EnvPolicy::Sanitized {
                inherit: vec!["PATH".to_owned()],
                set: BTreeMap::new(),
            }
        ));
        assert!(!auth_key_admitted_over_sidecar(
            &host("PATH"),
            &a4aa::EnvPolicy::Sanitized {
                inherit: vec![],
                set: BTreeMap::new(),
            }
        ));
        // An empty literal voids an otherwise-inherited allowlisted key.
        assert!(!auth_key_admitted_over_sidecar(
            &host("PATH"),
            &a4aa::EnvPolicy::Sanitized {
                inherit: vec!["PATH".to_owned()],
                set: BTreeMap::from([("PATH".to_owned(), a4aa::EnvValue::Literal(String::new()),)]),
            }
        ));
        set.insert(
            "LEAK".to_owned(),
            a4aa::EnvValue::Source(host("OPENAI_API_KEY")),
        );
        assert!(!env_admitted_over_sidecar(
            &a4aa::EnvPolicy::Sanitized {
                inherit: vec![],
                set: set.clone(),
            },
            true
        ));
        assert!(!env_admitted_over_sidecar(
            &a4aa::EnvPolicy::InheritAll { set },
            true
        ));
    }

    #[test]
    fn adapter_error_wire_data_carries_the_structured_refusal_fields() {
        let error = a4aa::AdapterError::retryable("agent_quota_exhausted", "session/prompt")
            .with_detail("rate limit reached")
            .with_failure_class(a4aa::FailureClass::RateLimited)
            .with_retry_after_ms(5_000);
        let rpc = adapter_error(&error);
        assert_eq!(rpc.code, -32603);
        assert_eq!(rpc.message, error.to_string());
        let data = rpc.data.expect("typed error data");
        assert_eq!(data["code"], json!("agent_quota_exhausted"));
        assert_eq!(data["stage"], json!("session/prompt"));
        assert_eq!(data["retryable"], json!(true));
        assert_eq!(data["uncertainEffect"], json!(false));
        assert_eq!(data["failureClass"], json!("rate_limited"));
        assert_eq!(data["retryAfterMs"], json!(5_000));
    }

    #[test]
    fn adapter_error_wire_data_omits_absent_structured_fields() {
        let error = a4aa::AdapterError::permanent("agent_protocol_failed", "session/open");
        let rpc = adapter_error(&error);
        let data = rpc.data.expect("typed error data");
        assert_eq!(data["code"], json!("agent_protocol_failed"));
        assert_eq!(data["retryable"], json!(false));
        assert_eq!(data["uncertainEffect"], json!(false));
        assert!(data.get("failureClass").is_none());
        assert!(data.get("retryAfterMs").is_none());
    }

    #[test]
    fn all_four_failure_classes_serialize_to_wire_spellings() {
        for (class, expected) in [
            (a4aa::FailureClass::QuotaExhausted, "quota_exhausted"),
            (a4aa::FailureClass::RateLimited, "rate_limited"),
            (a4aa::FailureClass::ModelOverloaded, "model_overloaded"),
            (a4aa::FailureClass::AuthExpired, "auth_expired"),
        ] {
            let error = a4aa::AdapterError::retryable("agent_quota_exhausted", "session/prompt")
                .with_failure_class(class);
            let data = adapter_error(&error).data.expect("typed error data");
            assert_eq!(data["failureClass"], json!(expected));
        }
    }
}
