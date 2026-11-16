//! The serve lane has no silent MCP fallback: a malformed host declaration is
//! refused at `session/open`, before the server process exists.
#![cfg(unix)]

use a4aa::rpc::{CallFailure, JsonRpcPeer, RpcDelegate};
use a4aa::{AgentSpec, CommandSpec, EnvPolicy, LaneSpec};
use serde_json::{json, Value};
use std::sync::Arc;

const FIXTURE: &str = env!("CARGO_BIN_EXE_a4aa");

struct Noop;
#[async_trait::async_trait]
impl RpcDelegate for Noop {}

fn spec(marker: &std::path::Path, servers: Vec<Value>) -> AgentSpec {
    AgentSpec {
        id: "serve-mcp".into(),
        client_name: None,
        seatbelted_permission: None,
        lane: LaneSpec::Serve {
            mcp_servers: servers,
        },
        command: CommandSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), format!(": > '{}'; sleep 60", marker.display())],
            cwd: None,
            env: EnvPolicy::default(),
        },
        max_output_bytes: None,
    }
}

#[tokio::test]
async fn sidecar_refuses_a_nameless_serve_mcp_server_before_spawn() {
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("spawned");
    let mut child = tokio::process::Command::new(FIXTURE)
        .arg("serve")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn a4aa serve");
    let peer = JsonRpcPeer::spawn(
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        Arc::new(Noop),
        a4aa::observe::none(),
        a4aa::framing::DEFAULT_MAX_MESSAGE_BYTES,
    );

    let spec = spec(&marker, vec![json!({"command": "/bin/tool"})]);
    let failure = match peer
        .call(
            "session/open",
            json!({"spec": serde_json::to_value(&spec).unwrap()}),
        )
        .await
    {
        Ok(_) => panic!("a nameless MCP server must be refused"),
        Err(failure) => failure,
    };
    let CallFailure::Remote(error) = failure else {
        panic!("expected a typed remote refusal, got {failure:?}");
    };
    assert_eq!(
        error.data.as_ref().and_then(|data| data["code"].as_str()),
        Some("agent_mcp_server_invalid"),
        "{error:?}"
    );
    assert!(
        error.message.contains("name"),
        "the refusal must name the missing field: {error:?}"
    );
    assert!(
        !marker.exists(),
        "validation must fail before the server process is spawned"
    );

    peer.close().await;
    let _ = child.kill().await;
}

#[tokio::test]
async fn sidecar_refuses_a_local_entry_without_a_command_before_spawn() {
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("spawned");
    let mut child = tokio::process::Command::new(FIXTURE)
        .arg("serve")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn a4aa serve");
    let peer = JsonRpcPeer::spawn(
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        Arc::new(Noop),
        a4aa::observe::none(),
        a4aa::framing::DEFAULT_MAX_MESSAGE_BYTES,
    );

    let spec = spec(
        &marker,
        vec![json!({"name": "audit", "type": "local", "command": []})],
    );
    let failure = match peer
        .call(
            "session/open",
            json!({"spec": serde_json::to_value(&spec).unwrap()}),
        )
        .await
    {
        Ok(_) => panic!("an empty command must be refused"),
        Err(failure) => failure,
    };
    let CallFailure::Remote(error) = failure else {
        panic!("expected a typed remote refusal, got {failure:?}");
    };
    assert_eq!(
        error.data.as_ref().and_then(|data| data["code"].as_str()),
        Some("agent_mcp_server_invalid"),
        "{error:?}"
    );
    assert!(
        error.message.contains("command"),
        "the refusal must name the empty command: {error:?}"
    );
    assert!(
        !marker.exists(),
        "validation must fail before the server process is spawned"
    );

    peer.close().await;
    let _ = child.kill().await;
}

#[tokio::test]
async fn serve_without_mcp_servers_is_not_affected_by_validation() {
    let directory = tempfile::tempdir().unwrap();
    let marker = directory.path().join("spawned");
    let mut child = tokio::process::Command::new(FIXTURE)
        .arg("serve")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn a4aa serve");
    let peer = JsonRpcPeer::spawn(
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        Arc::new(Noop),
        a4aa::observe::none(),
        a4aa::framing::DEFAULT_MAX_MESSAGE_BYTES,
    );

    // No server exists behind this command: the open must still reach the
    // discovery failure (process spawned) rather than an MCP refusal. The
    // fixture exits immediately instead of pretending to be a server.
    let mut spec = spec(&marker, Vec::new());
    spec.command.args[1] = format!(": > '{}'", marker.display());
    let failure = match peer
        .call(
            "session/open",
            json!({"spec": serde_json::to_value(&spec).unwrap()}),
        )
        .await
    {
        Ok(_) => panic!("the fixture is not a server"),
        Err(failure) => failure,
    };
    let CallFailure::Remote(error) = failure else {
        panic!("expected a remote refusal, got {failure:?}");
    };
    assert_eq!(
        error.data.as_ref().and_then(|data| data["code"].as_str()),
        Some("agent_protocol_failed"),
        "{error:?}"
    );
    assert!(
        marker.exists(),
        "without an MCP list the lane must spawn the declared server"
    );

    peer.close().await;
    let _ = child.kill().await;
}
