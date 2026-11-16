//! Cross-channel refusal fidelity.
//!
//! Every lane routes a provider refusal through the same classifier, so a
//! host must be able to read `failureClass` and `retryAfterMs` regardless of
//! whether the agent was driven over CLI, ACP or RPC. These fixtures print
//! the same refusal text on all three channels and assert the typed fields
//! survive each lane's own error mapping.

#![cfg(unix)]

#[path = "support/settings.rs"]
mod test_settings;

use a4aa::{
    Adapter, AgentSpec, CliLaneSpec, CommandSpec, EnvPolicy, FailureClass, LaneSpec, PromptChannel,
    RpcCallSpec, RpcLaneSpec, SessionRequest, StreamMode, TurnRequest,
};
use serde_json::json;
use tokio::sync::mpsc;

/// One CLI turn: write the refusal to stderr and exit non-zero.
fn cli_refusal(message: &str) -> AgentSpec {
    AgentSpec {
        id: "refusal-cli".into(),
        client_name: None,
        max_output_bytes: None,
        seatbelted_permission: None,
        command: CommandSpec {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                "printf '%s\n' \"$1\" >&2; exit 1".into(),
                "sh".into(),
                message.into(),
            ],
            cwd: None,
            env: EnvPolicy::default(),
        },
        lane: LaneSpec::Cli(Box::new(CliLaneSpec {
            stream: StreamMode::Stdio,
            args: vec![],
            prompt_channel: PromptChannel::Stdin,
            ..Default::default()
        })),
    }
}

/// Answer the ACP handshake, then refuse the prompt with the given text.
const ACP_FIXTURE: &str = r#"
import json,sys
message=sys.argv[1]
def send(value):
    sys.stdout.write(json.dumps(value)+'\n')
    sys.stdout.flush()
for line in sys.stdin:
    try:
        frame=json.loads(line)
    except Exception:
        continue
    method=frame.get('method')
    if method=='initialize':
        result={'protocolVersion':1,'agentCapabilities':{}}
    elif method in ('session/new','session/load','session/resume'):
        result={'sessionId':'refusal-session'}
    elif method=='session/prompt':
        send({'jsonrpc':'2.0','id':frame['id'],'error':{'code':-32000,'message':message}})
        continue
    else:
        result={}
    if 'id' in frame:
        send({'jsonrpc':'2.0','id':frame['id'],'result':result})
"#;

fn acp_refusal(message: &str) -> AgentSpec {
    AgentSpec {
        id: "refusal-acp".into(),
        client_name: None,
        max_output_bytes: None,
        seatbelted_permission: None,
        command: CommandSpec {
            program: "python3".into(),
            args: vec!["-u".into(), "-c".into(), ACP_FIXTURE.into(), message.into()],
            cwd: None,
            env: EnvPolicy::default(),
        },
        lane: LaneSpec::Acp {
            mcp_servers: vec![],
            prefer_load: false,
            auth_key: None,
            enforced_permission: None,
        },
    }
}

/// Answer the prompt call with a JSON-RPC error carrying the refusal text.
const RPC_FIXTURE: &str = r#"
import json,sys
message=sys.argv[1]
def send(value):
    sys.stdout.write(json.dumps(value)+'\n')
    sys.stdout.flush()
for line in sys.stdin:
    try:
        frame=json.loads(line)
    except Exception:
        continue
    if frame.get('method')=='prompt':
        send({'jsonrpc':'2.0','id':frame['id'],'error':{'code':-32000,'message':message}})
"#;

fn rpc_refusal(message: &str) -> AgentSpec {
    AgentSpec {
        id: "refusal-rpc".into(),
        client_name: None,
        max_output_bytes: None,
        seatbelted_permission: None,
        command: CommandSpec {
            program: "python3".into(),
            args: vec!["-u".into(), "-c".into(), RPC_FIXTURE.into(), message.into()],
            cwd: None,
            env: EnvPolicy::default(),
        },
        lane: LaneSpec::Rpc(Box::new(RpcLaneSpec {
            prompt: RpcCallSpec {
                method: "prompt".into(),
                params: json!({"text": "{prompt}"}),
            },
            ..Default::default()
        })),
    }
}

async fn refusal_error(spec: AgentSpec) -> a4aa::AdapterError {
    let channel = spec.id.clone();
    let (tx, _rx) = mpsc::unbounded_channel();
    let session = Adapter::new(spec)
        .open_session(SessionRequest::default(), tx)
        .await
        .unwrap_or_else(|error| panic!("{channel} open failed: {error}"));
    let outcome = tokio::time::timeout(
        test_settings::WAIT_BUDGET,
        session.prompt(TurnRequest {
            text: "probe".into(),
            ..Default::default()
        }),
    )
    .await
    .unwrap_or_else(|_| panic!("{channel} prompt timed out"));
    let _ = session.close().await;
    match outcome {
        Err(error) => error,
        Ok(outcome) => panic!("{channel} did not refuse the turn: {outcome:?}"),
    }
}

#[tokio::test]
async fn every_channel_carries_failure_class_and_retry_after() {
    let cases = [
        (
            "429 Too Many Requests; retry-after: 12",
            FailureClass::RateLimited,
            Some(12_000),
        ),
        ("insufficient_quota", FailureClass::QuotaExhausted, None),
        (
            "503 Service Unavailable",
            FailureClass::ModelOverloaded,
            None,
        ),
        (
            "401 Unauthorized: invalid api key",
            FailureClass::AuthExpired,
            None,
        ),
    ];
    for (message, expected_class, expected_retry_after_ms) in cases {
        for spec in [
            cli_refusal(message),
            acp_refusal(message),
            rpc_refusal(message),
        ] {
            let channel = spec.id.clone();
            let error = refusal_error(spec).await;
            assert_eq!(
                error.failure_class,
                Some(expected_class),
                "{channel} lost failureClass for {message:?}: {error}"
            );
            assert_eq!(
                error.retry_after_ms, expected_retry_after_ms,
                "{channel} lost retryAfterMs for {message:?}: {error}"
            );
        }
    }
}
