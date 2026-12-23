use super::*;
use a4aa::proto::wire_step::{WireStage, WireStep};
use a4aa::FailureClass;
use serde_json::{json, Value};
use std::path::Path;

fn config(params: Value, prompt: &str, session_id: &str) -> DriverConfig {
    DriverConfig::from_params(
        &params,
        prompt,
        session_id,
        Some(Path::new("/workspace/project")),
    )
    .unwrap()
}

#[test]
fn launch_identity_builds_expected_argv_and_normalizes_permission_aliases() {
    let cfg = config(
        json!({
            "model": "claude-sonnet-4-5",
            "reasoningEffort": "high",
            "permissionMode": "on-request",
            "allowedTools": ["Bash", "Read"],
            "privateInstructions": "stay concise"
        }),
        "secret prompt must stay off argv",
        "sess-1",
    );
    let identity = LaunchIdentity::new("claude", &cfg, Some(Path::new("/workspace/project")));
    let args = identity.args();

    assert_eq!(
        &args[..9],
        &[
            "--print",
            "--verbose",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--permission-prompt-tool",
            "stdio",
        ]
    );
    assert!(args.windows(2).any(|w| w == ["--resume", "sess-1"]));
    assert!(args
        .windows(2)
        .any(|w| w == ["--model", "claude-sonnet-4-5"]));
    assert!(args.windows(2).any(|w| w == ["--effort", "high"]));
    assert!(args
        .windows(2)
        .any(|w| w == ["--permission-mode", "default"]));
    assert!(args
        .windows(2)
        .any(|w| w == ["--allowedTools", "Bash,Read"]));
    assert!(args
        .windows(2)
        .any(|w| w == ["--append-system-prompt", "stay concise"]));
    assert!(!args.iter().any(|arg| arg.contains("secret prompt")));

    let never_cfg = config(json!({"permissionMode": "never"}), "hello", "");
    assert_eq!(never_cfg.permission_mode.as_deref(), Some("dontAsk"));

    let manual_cfg = config(json!({"permissionMode": "manual"}), "hello", "");
    assert_eq!(manual_cfg.permission_mode.as_deref(), Some("manual"));
}

#[test]
fn system_init_binds_session_and_rejects_session_mismatch() {
    let cfg = config(json!({}), "hello", "");
    let identity = LaunchIdentity::new("claude", &cfg, None);
    let mut parser = ClaudeCodeParser::new(&cfg, &identity, None);

    let init = parser
        .parse_line(
            br#"{"type":"system","subtype":"init","session_id":"fresh-session","cwd":"/workspace/project","model":"claude-model","permissionMode":"plan"}"#,
        )
        .unwrap();
    assert_eq!(
        init,
        Some(ClaudeEffect::Progress {
            session_id: "fresh-session".to_owned(),
        })
    );
    assert_eq!(parser.observed_session_id(), Some("fresh-session"));

    let mismatch = parser
        .parse_line(br#"{"type":"assistant","session_id":"other-session","message":{"content":[{"type":"text","text":"hi"}]}}"#)
        .unwrap_err();
    assert_eq!(mismatch.code, "claude_code_session_mismatch");
    assert_eq!(mismatch.stage, "session/resume");

    let expected_cfg = config(json!({}), "hello", "expected-session");
    let expected_identity = LaunchIdentity::new("claude", &expected_cfg, None);
    let mut resume_parser = ClaudeCodeParser::new(
        &expected_cfg,
        &expected_identity,
        Some("expected-session".to_owned()),
    );
    let err = resume_parser
        .parse_line(br#"{"type":"system","subtype":"init","session_id":"wrong-session"}"#)
        .unwrap_err();
    assert_eq!(err.code, "claude_code_session_mismatch");
}

#[test]
fn stream_event_and_assistant_snapshot_dedup_prevents_duplicate_text() {
    let cfg = config(json!({}), "hello", "sess-1");
    let identity = LaunchIdentity::new("claude", &cfg, None);
    let mut parser = ClaudeCodeParser::new(&cfg, &identity, Some("sess-1".to_owned()));

    // Streamed message_start + content_block_delta
    parser
        .parse_line(
            br#"{"type":"stream_event","session_id":"sess-1","event":{"type":"message_start","message":{"id":"msg_1"}}}"#,
        )
        .unwrap();
    parser
        .parse_line(
            br#"{"type":"stream_event","session_id":"sess-1","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hello "}}}"#,
        )
        .unwrap();
    parser
        .parse_line(
            br#"{"type":"stream_event","session_id":"sess-1","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"world"}}}"#,
        )
        .unwrap();

    // Whole-assistant echo for the same message (should not re-emit "Hello world", only suffix if any)
    parser
        .parse_line(
            br#"{"type":"assistant","session_id":"sess-1","message":{"id":"msg_1","content":[{"type":"text","text":"Hello world"}]}}"#,
        )
        .unwrap();

    // Subsequent Claude 2.x cumulative snapshot on a new message id
    parser
        .parse_line(
            br#"{"type":"assistant","session_id":"sess-1","uuid":"msg_2","message":{"content":[{"type":"text","text":"Hello world!"}]}}"#,
        )
        .unwrap();

    let finished = parser
        .parse_line(
            br#"{"type":"result","subtype":"success","is_error":false,"session_id":"sess-1","result":"Hello world!"}"#,
        )
        .unwrap();
    let Some(ClaudeEffect::ProtocolFinished(report)) = finished else {
        panic!("expected protocol finish");
    };
    assert_eq!(report.output, "Hello world!");
    assert_eq!(report.session_id, "sess-1");
    assert!(report
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Submitted)));
    assert!(report
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Accepted)));
    assert!(report
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Responding)));
    assert!(report
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Completed)));

    let chunks = parser
        .drain_stream_events()
        .into_iter()
        .filter_map(|ev| match ev {
            ClaudeStreamEvent::MessageChunk { text, .. } => Some(text),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(chunks, vec!["Hello ", "world", "!"]);
}

#[test]
fn control_request_permission_prompt_and_allow_deny_responses() {
    let cfg = config(json!({}), "hello", "sess-1");
    let identity = LaunchIdentity::new("claude", &cfg, None);
    let mut parser = ClaudeCodeParser::new(&cfg, &identity, Some("sess-1".to_owned()));

    let effect = parser
        .parse_line(
            br#"{"type":"control_request","request_id":"req-1","session_id":"sess-1","request":{"subtype":"can_use_tool","tool_name":"Bash","tool_use_id":"toolu_1","input":{"command":"ls -la"}}}"#,
        )
        .unwrap();

    let Some(ClaudeEffect::Permission(details)) = effect else {
        panic!("expected permission effect");
    };
    assert_eq!(details.request_id, "req-1");
    assert_eq!(details.tool_use_id.as_deref(), Some("toolu_1"));
    assert_eq!(details.tool_name.as_deref(), Some("Bash"));
    assert_eq!(details.raw_input, Some(json!({"command": "ls -la"})));
    assert!(details.summary.contains("Bash"));

    let allow = permission_allow_response(&details.request_id, details.raw_input.as_ref());
    assert_eq!(allow["type"], "control_response");
    assert_eq!(allow["response"]["subtype"], "success");
    assert_eq!(allow["response"]["request_id"], "req-1");
    assert_eq!(allow["response"]["response"]["behavior"], "allow");
    assert_eq!(
        allow["response"]["response"]["updatedInput"],
        json!({"command": "ls -la"})
    );

    let deny = permission_deny_response(&details.request_id, Some("Not permitted"));
    assert_eq!(deny["type"], "control_response");
    assert_eq!(deny["response"]["request_id"], "req-1");
    assert_eq!(deny["response"]["response"]["behavior"], "deny");
    assert_eq!(deny["response"]["response"]["message"], "Not permitted");

    // Unsupported control request is declined in-band without failing the turn.
    let unsupported = parser
        .parse_line(
            br#"{"type":"control_request","request_id":"req-2","session_id":"sess-1","request":{"subtype":"hook_callback","input":{"secret":"hidden"}}}"#,
        )
        .unwrap();
    let Some(ClaudeEffect::Control { response }) = unsupported else {
        panic!("expected control refusal");
    };
    assert_eq!(response["response"]["subtype"], "error");
    assert_eq!(response["response"]["request_id"], "req-2");
    assert!(!response.to_string().contains("hidden"));
}

#[test]
fn interrupt_and_steer_frames_and_terminal_failure_classifications() {
    let user = user_message_frame("initial prompt");
    assert_eq!(
        user,
        json!({
            "type": "user",
            "message": {"role": "user", "content": [{"type": "text", "text": "initial prompt"}]}
        })
    );

    assert!(steer_user_frame("   \n").is_none());
    let steer = steer_user_frame("redirect task").unwrap();
    assert_eq!(steer["type"], "user");
    assert_eq!(steer["message"]["content"][0]["text"], "redirect task");

    let interrupt = interrupt_control_request();
    assert_eq!(interrupt["type"], "control_request");
    assert_eq!(interrupt["request"]["subtype"], "interrupt");
    assert!(interrupt["request_id"]
        .as_str()
        .is_some_and(|s| !s.is_empty()));

    let cfg = config(json!({}), "hello", "sess-1");
    let identity = LaunchIdentity::new("claude", &cfg, None);

    // Cancelled turn when mark_cancel_requested was set.
    let mut cancelled_parser = ClaudeCodeParser::new(&cfg, &identity, Some("sess-1".to_owned()));
    cancelled_parser.mark_cancel_requested();
    let cancelled = cancelled_parser
        .parse_line(
            br#"{"type":"result","subtype":"error_during_execution","is_error":true,"session_id":"sess-1"}"#,
        )
        .unwrap_err();
    assert_eq!(cancelled.code, "claude_code_turn_cancelled");
    assert_eq!(cancelled.turn_status.as_deref(), Some("cancelled"));

    // Terminal failure classification table.
    let cases = [
        (
            json!({"type":"result","subtype":"authentication_required","is_error":true,"session_id":"sess-1","errors":["private secret"]}),
            "claude_code_authentication_required",
            Some(FailureClass::AuthExpired),
        ),
        (
            json!({"type":"result","subtype":"rate_limit","is_error":true,"session_id":"sess-1"}),
            "claude_code_rate_limited",
            Some(FailureClass::RateLimited),
        ),
        (
            json!({"type":"result","subtype":"billing_error","is_error":true,"session_id":"sess-1"}),
            "claude_code_billing_error",
            Some(FailureClass::QuotaExhausted),
        ),
        (
            json!({"type":"result","subtype":"error_max_turns","is_error":true,"session_id":"sess-1"}),
            "claude_code_max_turns_exceeded",
            None,
        ),
    ];
    for (frame, expected_code, expected_class) in cases {
        let mut p = ClaudeCodeParser::new(&cfg, &identity, Some("sess-1".to_owned()));
        let err = p.handle(frame).unwrap_err();
        assert_eq!(err.code, expected_code);
        assert_eq!(err.failure_class, expected_class);
        assert!(!err.message.contains("private secret"));
    }
}
