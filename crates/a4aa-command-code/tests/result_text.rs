//! End-to-end card test for the Command Code JSONL surface: the final
//! `{"type":"result",…}` record's `finalText` is the turn's reply, not the
//! accumulated raw `--output-format json` lines.

use a4aa::{Adapter, CommandSpec, EnvPolicy, SessionRequest, TurnRequest};
use tokio::sync::mpsc;

fn fixture_spec() -> a4aa::AgentSpec {
    let script = r#"
printf '%s\n' \
  '{"type":"run_start","sessionId":"cmd-1"}' \
  '{"type":"event","event":{"type":"assistant_delta","text":"partial"}}' \
  '{"type":"result","subtype":"success","sessionId":"cmd-1","stopReason":"end_turn","usage":{"inputTokens":9,"outputTokens":4,"cacheReadTokens":1,"cacheWriteTokens":0},"durationMs":5,"finalText":"the reply"}'
"#;
    let mut spec = a4aa_command_code::spec();
    spec.command = CommandSpec {
        program: "sh".into(),
        args: vec!["-c".into(), script.to_owned(), "sh".into()],
        cwd: None,
        env: EnvPolicy::default(),
    };
    spec
}

#[tokio::test]
async fn result_record_reply_is_the_turn_text() {
    let (tx, _events) = mpsc::unbounded_channel();
    let session = Adapter::new(fixture_spec())
        .open_session(SessionRequest::default(), tx)
        .await
        .expect("open command-code fixture");
    let outcome = session
        .prompt(TurnRequest {
            text: "hello".into(),
            model: None,
            effort: None,
        })
        .await
        .expect("prompt");
    assert_eq!(outcome.stop_reason, "end_turn");
    assert_eq!(
        outcome.text, "the reply",
        "the result record's finalText must win over accumulated raw NDJSON"
    );
    assert_eq!(session.session_id(), "cmd-1");
    session.close().await.expect("close");
}
