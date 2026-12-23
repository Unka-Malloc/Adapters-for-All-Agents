//! Pure OpenClaw Gateway + ACP wire protocol, endpoint policy, dual-ID
//! continuity, and turn state machine.
//!
//! No process spawning, socket binding, or host global callbacks live here;
//! host drivers feed raw NDJSON lines into [`OpenClawProtocol::handle_frame`]
//! and execute the returned [`StepResult`] effects and progressive updates.

pub mod acp_wire;
pub mod continuity;
pub mod errors;
pub mod params;
pub mod protocol;

pub use acp_wire::{decode_json_line, encode_json_line, AcpError, PROTOCOL_VERSION};
pub use continuity::{session_method, session_request, SessionBinding};
pub use errors::{ProtocolFailure, ProtocolFailurePayload};
pub use params::{
    explicit_value, normalize_agent_id, text_param, EffectiveSettings, ProtocolConfig,
    DEFAULT_CLIENT_NAME,
};
pub use protocol::{
    projected_event, request_id_matches, response_is_error, OpenClawProtocol, ProtocolEffect,
    ProtocolOutcome, ProtocolPhase, StepResult, StreamUpdate, INITIALIZE_REQUEST_ID,
    MODE_REQUEST_ID, PROMPT_REQUEST_ID, SESSION_REQUEST_ID,
};

use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};

/// The port OpenClaw's own Gateway listens on by default.
pub const VENDOR_DEFAULT_PORT: u16 = 18_789;

/// The loopback port preferred for a host-managed OpenClaw Gateway.
pub const DEFAULT_PORT: u16 = 24_189;

/// Operator environment overrides for the OpenClaw executable path.
pub const EXECUTABLE_ENVIRONMENT: &[&str] = &["OPENCLAW_BIN"];

/// Published wire format identity of OpenClaw's Gateway-attached ACP lane.
pub const PROTOCOL_FORMAT: &str = "openclaw.gateway-acp.v1";

/// Runtime protocol identifier reported for OpenClaw ACP over stdio JSON-RPC.
pub const RUNTIME_PROTOCOL: &str = "openclaw-acp-stdio-jsonrpc";

/// Wire unit identifier for normalized OpenClaw assistant reply text steps.
pub const REPLY_UNIT_ID: &str = "openclaw:reply";

/// Paired HTTP and WebSocket endpoints identifying one OpenClaw Gateway service.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GatewayEndpoint {
    pub host: String,
    pub port: u16,
    pub attach_url: String,
    pub ws_url: String,
}

impl GatewayEndpoint {
    /// Construct the paired HTTP attach URL and WebSocket ACP URL for `host` and `port`.
    pub fn new(host: impl Into<String>, port: u16) -> Self {
        let host = host.into();
        Self {
            attach_url: format!("http://{host}:{port}"),
            ws_url: format!("ws://{host}:{port}"),
            host,
            port,
        }
    }
}

/// Classify whether `port` attaches to the vendor's default Gateway port or a managed/reused one.
pub fn attach_mode(port: u16) -> &'static str {
    if port == VENDOR_DEFAULT_PORT {
        "vendor-default"
    } else {
        "managed-or-reused"
    }
}

/// CLI arguments passed to `openclaw` to attach ACP stdio onto a running Gateway WebSocket.
pub fn acp_attach_args(ws_url: &str) -> Vec<String> {
    vec!["acp".to_owned(), "--url".to_owned(), ws_url.to_owned()]
}

/// CLI arguments passed to `openclaw` to launch an unauthenticated loopback Gateway daemon.
pub fn gateway_daemon_args(port: u16) -> Vec<String> {
    vec![
        "gateway".to_owned(),
        "--port".to_owned(),
        port.to_string(),
        "--bind".to_owned(),
        "loopback".to_owned(),
        "--allow-unconfigured".to_owned(),
        "--auth".to_owned(),
        "none".to_owned(),
        "run".to_owned(),
    ]
}

/// Build normalized lifecycle + reply [`WireStep`] transitions for a completed OpenClaw turn.
pub fn completed_transitions(output: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Accepted);
    transitions.extend(reducer.advance(WireStage::Processing));
    transitions.extend(reducer.advance(WireStage::Responding));
    transitions.push(WireStep::Text {
        unit_id: REPLY_UNIT_ID.to_owned(),
        text: output.to_owned(),
    });
    transitions.extend(reducer.advance(WireStage::Completed));
    transitions
}

/// Build normalized lifecycle + failure [`WireStep`] transitions for a failed OpenClaw turn.
pub fn failed_transitions(code: &str, stage: &str, message: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Accepted);
    if let Some(failure) = reducer.fail(code, stage, message) {
        transitions.push(failure);
    }
    transitions
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn test_config(params: Value, prompt: &str, session_id: &str) -> ProtocolConfig {
        ProtocolConfig::from_params_without_local_mcp(
            &params,
            prompt,
            session_id,
            Some(std::path::Path::new("/workspace/synthetic-project")),
        )
        .expect("synthetic request accepted")
        .with_turn_id("synthetic-turn")
    }

    fn init_ok(protocol: &mut OpenClawProtocol) -> StepResult {
        protocol.handle_frame(
            br#"{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true,"sessionCapabilities":{"resume":{}}},"agentInfo":{"name":"openclaw-acp","version":"test"}}}"#,
        )
    }

    #[test]
    fn endpoint_policy_and_cli_args_match_openclaw_contract() {
        assert_eq!(VENDOR_DEFAULT_PORT, 18_789);
        assert_eq!(DEFAULT_PORT, 24_189);
        assert_eq!(EXECUTABLE_ENVIRONMENT, ["OPENCLAW_BIN"]);
        assert_eq!(attach_mode(VENDOR_DEFAULT_PORT), "vendor-default");
        assert_eq!(attach_mode(DEFAULT_PORT), "managed-or-reused");

        let endpoint = GatewayEndpoint::new("127.0.0.1", DEFAULT_PORT);
        assert_eq!(endpoint.attach_url, "http://127.0.0.1:24189");
        assert_eq!(endpoint.ws_url, "ws://127.0.0.1:24189");
        assert_eq!(
            acp_attach_args(&endpoint.ws_url),
            ["acp", "--url", "ws://127.0.0.1:24189"]
        );
        assert_eq!(
            gateway_daemon_args(DEFAULT_PORT),
            [
                "gateway",
                "--port",
                "24189",
                "--bind",
                "loopback",
                "--allow-unconfigured",
                "--auth",
                "none",
                "run"
            ]
        );
    }

    #[test]
    fn client_info_defaults_to_a4aa_and_supports_caller_override() {
        let default_cfg = test_config(json!({"openclawAgentId": "ops"}), "hello", "");
        let default_proto = OpenClawProtocol::new(default_cfg);
        let init_default = default_proto.initial_request().unwrap();
        assert_eq!(init_default["params"]["clientInfo"]["name"], "a4aa");

        let custom_cfg = test_config(json!({"openclawAgentId": "ops"}), "hello", "")
            .with_client_info("custom-host", "1.2.3")
            .with_client_title("Custom Host");
        let custom_proto = OpenClawProtocol::new(custom_cfg);
        let init_custom = custom_proto.initial_request().unwrap();
        assert_eq!(init_custom["params"]["clientInfo"]["name"], "custom-host");
        assert_eq!(init_custom["params"]["clientInfo"]["version"], "1.2.3");
        assert_eq!(init_custom["params"]["clientInfo"]["title"], "Custom Host");
    }

    #[test]
    fn meta_session_key_dual_id_continuity_and_session_info_update_rebinding() {
        let mut protocol =
            OpenClawProtocol::new(test_config(json!({"openclawAgentId": "ops"}), "hello", ""));
        let init_step = init_ok(&mut protocol);
        let ProtocolEffect::Send(session_req) = &init_step.effects[0] else {
            panic!("expected session/new send effect");
        };
        assert_eq!(session_req["method"], "session/new");
        assert_eq!(session_req["params"]["_meta"]["requireExisting"], false);
        assert!(session_req["params"]["_meta"]["sessionKey"]
            .as_str()
            .unwrap()
            .starts_with("agent:ops:acp:"));

        // Opening SessionInfoUpdate binds process-local protocol sessionId and
        // rebinds native Gateway sessionKey from /_meta/sessionKey.
        let opening = protocol.handle_frame(
            br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"proc-local-1","update":{"sessionUpdate":"session_info_update","_meta":{"sessionKey":"agent:ops:acp:rebound-1"}}}}"#,
        );
        assert!(opening.effects.is_empty());
        assert_eq!(protocol.binding.protocol_id(), Some("proc-local-1"));
        assert_eq!(
            protocol.binding.native_id(),
            Some("agent:ops:acp:rebound-1")
        );

        let session_step = protocol
            .handle_frame(br#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"proc-local-1"}}"#);
        let ProtocolEffect::Send(prompt_req) = &session_step.effects[0] else {
            panic!("expected session/prompt send effect");
        };
        assert_eq!(prompt_req["method"], "session/prompt");
        assert_eq!(prompt_req["params"]["sessionId"], "proc-local-1");

        // Mid-turn SessionInfoUpdate also rebinds /_meta/sessionKey without leaking.
        let rebind = protocol.handle_frame(
            br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"proc-local-1","update":{"sessionUpdate":"session_info_update","_meta":{"sessionKey":"agent:ops:acp:rebound-2"}}}}"#,
        );
        assert!(rebind.effects.is_empty());
        assert!(rebind.projected_events.is_empty());
        assert_eq!(
            protocol.binding.native_id(),
            Some("agent:ops:acp:rebound-2")
        );

        let chunk = protocol.handle_frame(
            br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"proc-local-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"answer"}}}}"#,
        );
        assert_eq!(chunk.text_chunks, ["answer"]);

        let done = protocol
            .handle_frame(br#"{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}"#);
        let ProtocolEffect::Complete(outcome) = &done.effects[0] else {
            panic!("expected complete effect");
        };
        assert_eq!(outcome.session_id, "agent:ops:acp:rebound-2");
        assert_eq!(outcome.output, "answer");
        assert_eq!(
            outcome.transitions,
            vec![
                WireStep::Lifecycle(WireStage::Submitted),
                WireStep::Lifecycle(WireStage::Accepted),
                WireStep::Lifecycle(WireStage::Processing),
                WireStep::Lifecycle(WireStage::Responding),
                WireStep::Text {
                    unit_id: "openclaw:reply".to_owned(),
                    text: "answer".to_owned(),
                },
                WireStep::Lifecycle(WireStage::Completed),
            ]
        );
    }

    #[test]
    fn openclaw_acp_session_mismatch_rejects_mismatched_open_and_resume() {
        // 1. Fresh session where opening update bound proc-1, but session/new returned proc-2.
        let mut fresh =
            OpenClawProtocol::new(test_config(json!({"openclawAgentId": "ops"}), "hello", ""));
        init_ok(&mut fresh);
        fresh.handle_frame(
            br#"{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"proc-1","update":{"sessionUpdate":"session_info_update","_meta":{"sessionKey":"agent:ops:acp:k1"}}}}"#,
        );
        let mismatch =
            fresh.handle_frame(br#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"proc-2"}}"#);
        let ProtocolEffect::Fail(failure) = &mismatch.effects[0] else {
            panic!("expected session mismatch failure");
        };
        assert_eq!(failure.code, "openclaw_acp_session_mismatch");
        assert_eq!(fresh.phase, ProtocolPhase::Finished);

        // 2. Resume where session/load returns a different sessionId than requested.
        let mut resume = OpenClawProtocol::new(test_config(
            json!({}),
            "hello",
            "agent:main:acp:native-session",
        ));
        let init_step = init_ok(&mut resume);
        let ProtocolEffect::Send(load_req) = &init_step.effects[0] else {
            panic!("expected session/load");
        };
        assert_eq!(load_req["method"], "session/load");
        assert_eq!(load_req["params"]["_meta"]["requireExisting"], true);
        let resume_mismatch = resume.handle_frame(
            br#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"agent:main:acp:other"}}"#,
        );
        let ProtocolEffect::Fail(failure) = &resume_mismatch.effects[0] else {
            panic!("expected resume mismatch failure");
        };
        assert_eq!(failure.code, "openclaw_acp_session_mismatch");
        assert_eq!(resume.phase, ProtocolPhase::Finished);
    }

    #[test]
    fn session_set_mode_applies_reasoning_effort_before_prompt_and_fails_on_error() {
        let mut protocol = OpenClawProtocol::new(test_config(
            json!({"openclawAgentId": "ops", "reasoningEffort": "high"}),
            "hello",
            "",
        ));
        init_ok(&mut protocol);
        let session_step =
            protocol.handle_frame(br#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"proc-1"}}"#);
        let ProtocolEffect::Send(mode_req) = &session_step.effects[0] else {
            panic!("expected session/set_mode request");
        };
        assert_eq!(mode_req["id"], MODE_REQUEST_ID);
        assert_eq!(mode_req["method"], "session/set_mode");
        assert_eq!(mode_req["params"]["sessionId"], "proc-1");
        assert_eq!(mode_req["params"]["modeId"], "high");
        assert_eq!(protocol.phase, ProtocolPhase::AwaitMode);

        let mode_ok = protocol.handle_frame(br#"{"jsonrpc":"2.0","id":3,"result":{}}"#);
        let ProtocolEffect::Send(prompt_req) = &mode_ok.effects[0] else {
            panic!("expected session/prompt after session/set_mode");
        };
        assert_eq!(prompt_req["method"], "session/prompt");
        assert_eq!(protocol.phase, ProtocolPhase::AwaitPrompt);

        // Mode error fails closed before prompt.
        let mut failing = OpenClawProtocol::new(test_config(
            json!({"openclawAgentId": "ops", "reasoningEffort": "xhigh"}),
            "hello",
            "",
        ));
        init_ok(&mut failing);
        failing.handle_frame(br#"{"jsonrpc":"2.0","id":2,"result":{"sessionId":"proc-1"}}"#);
        let mode_err = failing.handle_frame(
            br#"{"jsonrpc":"2.0","id":3,"error":{"code":-32602,"message":"unsupported mode"}}"#,
        );
        let ProtocolEffect::Fail(failure) = &mode_err.effects[0] else {
            panic!("expected thought level failure");
        };
        assert_eq!(failure.code, "openclaw_acp_thought_level_failed");
        assert_eq!(failure.stage, "session/set_mode");
        assert_eq!(failing.phase, ProtocolPhase::Finished);
    }

    #[test]
    fn acp_working_directory_invalid_preserved_when_invalid_cwd_reaches_session_request() {
        let mut cfg = test_config(json!({"openclawAgentId": "ops"}), "hello", "");
        cfg.cwd = "relative/path".to_owned();
        let failure = session_request(&cfg).unwrap_err();
        assert_eq!(failure.code, "acp_working_directory_invalid");
    }
}
