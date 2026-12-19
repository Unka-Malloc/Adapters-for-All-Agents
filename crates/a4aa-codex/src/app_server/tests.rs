use super::*;
use a4aa::proto::wire_step::{WireStage, WireStep};
use a4aa::FailureClass;
use serde_json::{json, Value};
use std::fs;
use std::path::Path;

fn config(params: Value, prompt: &str, session_id: &str) -> ProtocolConfig {
    ProtocolConfig::from_params(
        &params,
        prompt,
        session_id,
        Some(Path::new("/workspace/project")),
    )
    .unwrap()
}

fn initialize_response() -> Value {
    json!({
        "id": INITIALIZE_REQUEST_ID,
        "result": {
            "userAgent": "codex-test",
            "platformFamily": "test",
            "platformOs": "test",
            "codexHome": "/redacted"
        }
    })
}

fn sent_messages(effects: Vec<ProtocolEffect>) -> Vec<Value> {
    effects
        .into_iter()
        .filter_map(|effect| match effect {
            ProtocolEffect::Send(message) => Some(message),
            ProtocolEffect::Complete(_) | ProtocolEffect::Fail(_) => None,
        })
        .collect()
}

fn initialize(parser: &mut CodexParser) -> Vec<ProtocolEffect> {
    let mut effects = parser.handle_message(initialize_response());
    effects.extend(parser.handle_message(json!({
        "id": ACCOUNT_RATE_LIMITS_REQUEST_ID,
        "result": {"rateLimits": {"primary": {"usedPercent": 0.0}}}
    })));
    effects.retain(|effect| match effect {
        ProtocolEffect::Send(msg) => {
            msg.get("method").and_then(Value::as_str) != Some("account/rateLimits/read")
        }
        _ => true,
    });
    effects
}

fn open_thread(parser: &mut CodexParser) -> Vec<ProtocolEffect> {
    parser.handle_message(json!({
        "id": THREAD_REQUEST_ID,
        "result": {
            "thread": {"id": "thread-1", "cwd": "/workspace/project"},
            "cwd": "/workspace/project",
            "sandbox": {"type": "workspaceWrite", "writableRoots": []},
            "approvalPolicy": "on-request"
        }
    }))
}

fn start_turn(parser: &mut CodexParser) {
    let effects = parser.handle_message(json!({
        "id": TURN_REQUEST_ID,
        "result": {
            "turn": {"id": "turn-1", "status": "inProgress", "items": []}
        }
    }));
    assert!(effects.is_empty());
}

#[test]
fn handshake_normal_turn_emits_stream_events_and_transitions() {
    let mut parser = CodexParser::new(config(json!({}), "synthetic-user-prompt", ""));

    let init = parser.initial_request();
    assert_eq!(init["id"], INITIALIZE_REQUEST_ID);
    assert_eq!(init["method"], "initialize");
    assert_eq!(init["params"]["clientInfo"]["name"], "a4aa");
    assert_eq!(
        init["params"]["clientInfo"]["version"],
        env!("CARGO_PKG_VERSION")
    );

    let custom = ProtocolConfig::from_params(&json!({}), "hi", "", None)
        .unwrap()
        .with_client_info("custom-host", "2.0.0");
    let custom_init = CodexParser::new(custom).initial_request();
    assert_eq!(custom_init["params"]["clientInfo"]["name"], "custom-host");
    assert_eq!(custom_init["params"]["clientInfo"]["version"], "2.0.0");

    let step1 = parser
        .parse_line(
            serde_json::to_string(&initialize_response())
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
    assert_eq!(step1.len(), 2);
    assert!(matches!(
        &step1[0],
        CodexEffect::Protocol(ProtocolEffect::Send(msg)) if msg["method"] == "initialized"
    ));
    assert!(matches!(
        &step1[1],
        CodexEffect::Protocol(ProtocolEffect::Send(msg))
            if msg["method"] == "account/rateLimits/read"
                && msg["params"]["supportsLunaReserve"] == true
    ));

    let step2 = parser
        .parse_line(br#"{"id":4,"result":{"rateLimits":{"primary":{"usedPercent":0}}}}"#)
        .unwrap();
    assert!(matches!(
        &step2[0],
        CodexEffect::Protocol(ProtocolEffect::Send(msg)) if msg["method"] == "thread/start"
    ));

    let step3 = open_thread(&mut parser);
    let sent = sent_messages(step3);
    assert_eq!(sent[0]["method"], "turn/start");
    assert_eq!(sent[0]["params"]["threadId"], "thread-1");
    assert_eq!(
        sent[0]["params"]["input"],
        json!([{"type": "text", "text": "synthetic-user-prompt"}])
    );

    start_turn(&mut parser);
    assert_eq!(parser.active_turn_binding(), Some(("thread-1", "turn-1")));

    parser
        .parse_line(
            br#"{"method":"item/started","params":{"threadId":"thread-1","turnId":"turn-1","item":{"id":"reason-1","type":"reasoning"}}}"#,
        )
        .unwrap();
    parser
        .parse_line(
            br#"{"method":"item/agentMessage/delta","params":{"threadId":"thread-1","turnId":"turn-1","delta":"synthetic reply"}}"#,
        )
        .unwrap();

    let completed = parser
        .parse_line(
            br#"{"method":"turn/completed","params":{"threadId":"thread-1","turn":{"id":"turn-1","status":"completed","items":[{"id":"agent-1","type":"agentMessage","text":"synthetic reply"}]}}}"#,
        )
        .unwrap();
    let CodexEffect::Protocol(ProtocolEffect::Complete(outcome)) = &completed[0] else {
        panic!("expected completed outcome");
    };
    assert_eq!(outcome.output, "synthetic reply");
    assert_eq!(outcome.session_id, "thread-1");
    assert_eq!(outcome.thread_id, "thread-1");
    assert_eq!(outcome.turn_id, "turn-1");
    assert_eq!(outcome.turn_status, "completed");
    assert!(outcome
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Submitted)));
    assert!(outcome
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Accepted)));
    assert!(outcome
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Processing)));
    assert!(outcome
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Responding)));
    assert!(outcome
        .transitions
        .contains(&WireStep::Lifecycle(WireStage::Completed)));

    let stream = parser.drain_stream_events();
    assert!(stream.contains(&CodexStreamEvent::TurnBound {
        thread_id: "thread-1".to_owned(),
        turn_id: "turn-1".to_owned(),
    }));
    assert!(stream.contains(&CodexStreamEvent::Processing {
        thread_id: "thread-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        evidence_kind: "reasoning",
        tool_name: None,
    }));
    assert!(stream.contains(&CodexStreamEvent::MessageChunk {
        thread_id: "thread-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        text: "synthetic reply".to_owned(),
    }));
    assert!(stream.contains(&CodexStreamEvent::TurnCompleted {
        thread_id: "thread-1".to_owned(),
        turn_id: "turn-1".to_owned(),
        turn_status: "completed".to_owned(),
    }));
    assert!(parser.drain_stream_events().is_empty());
}

#[test]
fn thread_resume_identity_mismatch_fails_closed() {
    let mut parser = CodexParser::new(config(json!({}), "hello", "requested-thread-id"));
    let messages = sent_messages(initialize(&mut parser));
    assert_eq!(messages[1]["method"], "thread/resume");
    assert_eq!(messages[1]["params"]["threadId"], "requested-thread-id");

    let effects = parser.handle_message(json!({
        "id": THREAD_REQUEST_ID,
        "result": {
            "thread": {"id": "different-thread-id", "cwd": "/workspace/project"},
            "cwd": "/workspace/project"
        }
    }));
    assert_eq!(effects.len(), 1);
    let ProtocolEffect::Fail(failure) = &effects[0] else {
        panic!("expected failure");
    };
    assert_eq!(failure.code, "codex_thread_resume_identity_mismatch");
    assert_eq!(failure.stage, "thread/resume");
    assert_eq!(failure.session_id.as_deref(), Some("requested-thread-id"));
    assert_eq!(failure.thread_id.as_deref(), Some("requested-thread-id"));
}

#[test]
fn rollout_record_identity_checks_file_content_over_filename() {
    let dir = std::env::temp_dir().join(format!("a4aa-codex-rollout-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("rollout-2026-01-01T00-00-00-wrongname.jsonl");
    fs::write(
        &path,
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"record-thread\"}}\n",
    )
    .unwrap();

    assert_eq!(rollout_record_identity(&path).unwrap(), "record-thread");
    let cfg =
        ProtocolConfig::from_params(&json!({"sessionPath": path}), "hello", "", None).unwrap();
    assert_eq!(cfg.requested_session_id, "record-thread");

    let err =
        ProtocolConfig::from_params(&json!({"sessionPath": path}), "hello", "other-thread", None)
            .unwrap_err();
    assert_eq!(err.code, "codex_resume_source_identity_mismatch");

    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn archived_thread_auto_unarchives_then_resumes() {
    let thread_id = "archived-thread-id";
    let mut parser = CodexParser::new(config(json!({}), "hello", thread_id));
    initialize(&mut parser);

    let archived_error = json!({
        "id": THREAD_REQUEST_ID,
        "error": {
            "code": -32600,
            "message": "session archived-thread-id is archived. Run `codex unarchive archived-thread-id` to unarchive it first."
        }
    });
    let unarchive = sent_messages(parser.handle_message(archived_error.clone()));
    assert_eq!(unarchive.len(), 1);
    assert_eq!(unarchive[0]["id"], THREAD_UNARCHIVE_REQUEST_ID);
    assert_eq!(unarchive[0]["method"], "thread/unarchive");
    assert_eq!(unarchive[0]["params"]["threadId"], thread_id);

    let resumed = sent_messages(parser.handle_message(json!({
        "id": THREAD_UNARCHIVE_REQUEST_ID,
        "result": {"thread": {"id": thread_id}}
    })));
    assert_eq!(resumed.len(), 1);
    assert_eq!(resumed[0]["method"], "thread/resume");
    assert_eq!(resumed[0]["params"]["threadId"], thread_id);

    // Unarchive recovery is only attempted once per turn.
    let second_fail = parser.handle_message(archived_error);
    assert!(matches!(
        &second_fail[0],
        ProtocolEffect::Fail(failure) if failure.code == "codex_thread_open_failed"
    ));
}

#[test]
fn server_approval_requests_are_auto_declined_without_aborting_turn() {
    let mut parser = CodexParser::new(config(json!({}), "hello", ""));
    initialize(&mut parser);
    open_thread(&mut parser);
    start_turn(&mut parser);

    let cmd = parser.handle_message(json!({
        "id": "approval-1",
        "method": "item/commandExecution/requestApproval",
        "params": {"threadId": "thread-1", "turnId": "turn-1"}
    }));
    assert_eq!(
        sent_messages(cmd),
        vec![json!({"id": "approval-1", "result": {"decision": "decline"}})]
    );

    let perms = parser.handle_message(json!({
        "id": "perm-1",
        "method": "item/permissions/requestApproval",
        "params": {"threadId": "thread-1", "turnId": "turn-1"}
    }));
    assert_eq!(
        sent_messages(perms),
        vec![json!({"id": "perm-1", "result": {"permissions": []}})]
    );

    let elicit = parser.handle_message(json!({
        "id": "elicit-1",
        "method": "mcpServer/elicitation/request",
        "params": {"threadId": "thread-1", "turnId": "turn-1"}
    }));
    assert_eq!(
        sent_messages(elicit),
        vec![json!({"id": "elicit-1", "result": {"action": "decline", "content": null}})]
    );

    let unknown = parser.handle_message(json!({
        "id": "unknown-1",
        "method": "account/chatgptAuthTokens/refresh",
        "params": {}
    }));
    assert_eq!(
        sent_messages(unknown),
        vec![json!({
            "id": "unknown-1",
            "error": {
                "code": -32001,
                "message": "User interaction is required and was not approved by this client."
            }
        })]
    );

    // Turn can still complete cleanly after declines.
    let done = parser.handle_message(json!({
        "method": "turn/completed",
        "params": {
            "threadId": "thread-1",
            "turn": {
                "id": "turn-1",
                "status": "completed",
                "items": [{"id": "agent-1", "type": "agentMessage", "text": "ok"}]
            }
        }
    }));
    assert!(matches!(
        &done[0],
        ProtocolEffect::Complete(outcome) if outcome.output == "ok"
    ));
}

#[test]
fn steer_and_interrupt_requests_correlate_responses() {
    let mut parser = CodexParser::new(config(json!({}), "hello", ""));
    initialize(&mut parser);
    open_thread(&mut parser);
    start_turn(&mut parser);

    let (steer_id, steer_msg) = steer_request("thread-1", "turn-1", "keep going");
    assert_eq!(steer_msg["method"], "turn/steer");
    assert_eq!(steer_msg["params"]["threadId"], "thread-1");
    assert_eq!(steer_msg["params"]["expectedTurnId"], "turn-1");
    assert_eq!(
        steer_msg["params"]["input"],
        json!([{"type": "text", "text": "keep going"}])
    );

    let ack = parser
        .parse_line(
            serde_json::to_string(&json!({"id": steer_id, "result": {}}))
                .unwrap()
                .as_bytes(),
        )
        .unwrap();
    assert_eq!(
        ack,
        vec![CodexEffect::SteerResponse {
            request_id: steer_id,
            accepted: true,
        }]
    );

    let (interrupt_id, interrupt_msg) = interrupt_request("thread-1", "turn-1");
    assert_eq!(interrupt_msg["method"], "turn/interrupt");
    assert_eq!(interrupt_msg["params"]["threadId"], "thread-1");
    assert_eq!(interrupt_msg["params"]["turnId"], "turn-1");

    let rejected = parser
        .parse_line(
            serde_json::to_string(&json!({
                "id": interrupt_id,
                "error": {"code": -32000, "message": "not active"}
            }))
            .unwrap()
            .as_bytes(),
        )
        .unwrap();
    assert_eq!(
        rejected,
        vec![CodexEffect::SteerResponse {
            request_id: interrupt_id,
            accepted: false,
        }]
    );
}

#[test]
fn luna_reserve_synthesizes_gpt_reserve_and_routes_eligible_turn() {
    let rate_limits = json!({
        "ordinaryUsageAllowed": false,
        "rateLimitsByLimitId": {
            "base_model_inference": {
                "limitId": "base_model_inference",
                "limitName": "gpt-reserve",
                "normalModelSlug": "gpt-5.6-luna"
            }
        },
        "rateLimitUpsell": {
            "banner_type": "luna_reserve",
            "blocked_model_slug": "gpt-5.6-luna"
        }
    });
    assert!(reserve_model_available(&rate_limits));
    assert_eq!(
        authorized_luna_reserve_model(&rate_limits, Some("gpt-5.6-luna")).as_deref(),
        Some("gpt-reserve")
    );

    let model_list = json!({
        "data": [
            {
                "model": "gpt-5.6-luna",
                "displayName": "GPT-5.6 Luna",
                "hidden": false,
                "isDefault": true,
                "supportedReasoningEfforts": [{"reasoningEffort": "medium"}]
            },
            {
                "model": "hidden-model",
                "displayName": "Hidden",
                "hidden": true
            }
        ]
    });

    let ordinary_rows = parse_model_list_response(&model_list, false).unwrap();
    assert_eq!(ordinary_rows.len(), 1);
    assert_eq!(ordinary_rows[0].id, "gpt-5.6-luna");

    let reserve_rows = parse_model_list_response(&model_list, true).unwrap();
    assert_eq!(reserve_rows.len(), 2);
    assert_eq!(reserve_rows[1].id, "gpt-reserve");
    assert_eq!(reserve_rows[1].display_name.as_deref(), Some("GPT Reserve"));

    let mut parser = CodexParser::new(config(json!({"model": "gpt-5.6-luna"}), "hello", ""));
    parser.handle_message(initialize_response());
    let thread_reqs = sent_messages(parser.handle_message(json!({
        "id": ACCOUNT_RATE_LIMITS_REQUEST_ID,
        "result": rate_limits
    })));
    assert_eq!(thread_reqs[0]["method"], "thread/start");
    let turn_reqs = sent_messages(open_thread(&mut parser));
    assert_eq!(turn_reqs[0]["params"]["model"], "gpt-reserve");
}

#[test]
fn codex_error_info_maps_to_closed_codes_and_failure_classes() {
    let cases = [
        (
            json!("Unauthorized"),
            "codex_turn_not_completed",
            "failed/Unauthorized",
            Some(FailureClass::AuthExpired),
        ),
        (
            json!({"usageLimitExceeded": {"resetAt": "later"}}),
            "codex_usage_limit_exceeded",
            "failed/UsageLimitExceeded",
            Some(FailureClass::QuotaExhausted),
        ),
        (
            json!("RateLimitExceeded"),
            "codex_turn_not_completed",
            "failed/RateLimitExceeded",
            Some(FailureClass::RateLimited),
        ),
        (
            json!("ContextWindowExceeded"),
            "codex_turn_not_completed",
            "failed/ContextWindowExceeded",
            None,
        ),
        (
            json!("ServerOverloaded"),
            "codex_turn_not_completed",
            "failed/ServerOverloaded",
            Some(FailureClass::ModelOverloaded),
        ),
    ];

    for (info, expected_code, expected_status, expected_class) in cases {
        let mut parser = CodexParser::new(config(json!({}), "hello", ""));
        initialize(&mut parser);
        open_thread(&mut parser);
        start_turn(&mut parser);

        let effects = parser.handle_message(json!({
            "method": "turn/completed",
            "params": {
                "threadId": "thread-1",
                "turn": {
                    "id": "turn-1",
                    "status": "failed",
                    "items": [],
                    "error": {
                        "message": "private error payload",
                        "codexErrorInfo": info
                    }
                }
            }
        }));
        let ProtocolEffect::Fail(failure) = &effects[0] else {
            panic!("expected failure");
        };
        assert_eq!(failure.code, expected_code);
        assert_eq!(failure.turn_status.as_deref(), Some(expected_status));
        assert_eq!(failure.failure_class, expected_class);
        assert!(!failure.message.contains("private error payload"));
    }
}

#[test]
fn spark_default_reasoning_effort_applies_only_when_unset() {
    assert_eq!(
        spark_default_reasoning_effort(Some("gpt-spark")),
        Some("low".to_owned())
    );
    assert_eq!(spark_default_reasoning_effort(Some("gpt-5")), None);
    let cfg = config(
        json!({"model": "gpt-spark", "reasoningEffort": "high"}),
        "hello",
        "",
    );
    assert_eq!(cfg.reasoning_effort.as_deref(), Some("high"));
}
