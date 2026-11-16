//! Environment fidelity boundary over the real sidecar: `Sanitized` is
//! allowlist-only, and `InheritAll` crosses only when the launcher opted in
//! with `--trust-host-env`. The spawned agent is the observable — these tests
//! assert what the child process actually received, not only the admission
//! predicate.
#![cfg(unix)]

#[path = "support/settings.rs"]
mod test_settings;

use a4aa::rpc::{CallFailure, JsonRpcPeer, RpcDelegate};
use a4aa::{AgentSpec, CliLaneSpec, CommandSpec, EnvPolicy, LaneSpec, PromptChannel, StreamMode};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

const FIXTURE: &str = env!("CARGO_BIN_EXE_a4aa");

struct Noop;
#[async_trait::async_trait]
impl RpcDelegate for Noop {}

fn scratch_dir(label: &str) -> PathBuf {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    std::env::temp_dir().join(format!(
        "a4aa-{label}-{}-{}",
        std::process::id(),
        stamp.subsec_nanos()
    ))
}

/// A CLI-lane child that writes the environment it actually received to
/// `output`, one variable per line, with `<unset>` marking an absent name.
fn env_probe_spec(policy: EnvPolicy, output: &Path) -> AgentSpec {
    let script = format!(
        "printf '%s\\n' \"${{PATH:-<unset>}}\" \"${{HTTP_PROXY:-<unset>}}\" \
         \"${{http_proxy:-<unset>}}\" \"${{NO_PROXY:-<unset>}}\" > '{}'",
        output.display()
    );
    AgentSpec {
        id: "env-probe".into(),
        client_name: None,
        seatbelted_permission: None,
        lane: LaneSpec::Cli(Box::new(CliLaneSpec {
            args: vec!["-c".into(), script],
            prompt_channel: PromptChannel::Stdin,
            stream: StreamMode::Stdio,
            ..Default::default()
        })),
        command: CommandSpec {
            program: "/bin/sh".into(),
            args: Vec::new(),
            cwd: None,
            env: policy,
        },
        max_output_bytes: None,
    }
}

struct Serve {
    child: tokio::process::Child,
    peer: Arc<JsonRpcPeer>,
}

impl Serve {
    async fn close(mut self) {
        self.peer.close().await;
        let _ = self.child.kill().await;
    }
}

async fn start_serve(trust: bool, envs: &[(&str, &str)]) -> Serve {
    let mut command = tokio::process::Command::new(FIXTURE);
    command
        .arg("serve")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    if trust {
        command.arg("--trust-host-env");
    }
    for (key, value) in envs {
        command.env(key, value);
    }
    let mut child = command.spawn().expect("spawn a4aa serve");
    let peer = JsonRpcPeer::spawn(
        child.stdout.take().unwrap(),
        child.stdin.take().unwrap(),
        Arc::new(Noop),
        a4aa::observe::none(),
        a4aa::framing::DEFAULT_MAX_MESSAGE_BYTES,
    );
    Serve { child, peer }
}

async fn run_probe(peer: &JsonRpcPeer, spec: AgentSpec, output: &Path) -> Value {
    let opened = peer
        .call(
            "session/open",
            json!({"spec": serde_json::to_value(&spec).unwrap()}),
        )
        .await
        .expect("session/open");
    let session_id = opened["sessionId"].as_str().unwrap().to_owned();
    let outcome = peer
        .call(
            "session/prompt",
            json!({"sessionId": session_id, "text": "probe"}),
        )
        .await
        .expect("session/prompt");
    peer.call("session/close", json!({"sessionId": session_id}))
        .await
        .expect("session/close");
    assert!(
        output.is_file(),
        "the agent child did not write its environment probe"
    );
    outcome
}

fn probe_lines(output: &Path) -> Vec<String> {
    std::fs::read_to_string(output)
        .expect("environment probe output")
        .lines()
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn untrusted_sidecar_refuses_inherit_all_and_sanitized_drops_proxies() {
    tokio::time::timeout(test_settings::WAIT_BUDGET * 2, async {
        let dir = scratch_dir("env-policy-untrusted");
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("environment.txt");
        let serve = start_serve(
            false,
            &[
                ("PATH", "/opt/a4aa-t5/bin:/usr/bin:/bin"),
                ("HTTP_PROXY", "http://127.0.0.1:7890"),
                ("http_proxy", "http://127.0.0.1:7891"),
            ],
        )
        .await;

        // An untrusted wire caller may not hand a child the ambient
        // environment, even with an empty `set`: full inheritance is the
        // launcher's explicit grant, not a caller's choice.
        let refused = serve
            .peer
            .call(
                "session/open",
                json!({"spec": serde_json::to_value(env_probe_spec(
                    EnvPolicy::InheritAll { set: BTreeMap::new() },
                    &output,
                ))
                .unwrap()}),
            )
            .await;
        match refused {
            Err(CallFailure::Remote(error)) => {
                assert_eq!(error.code, -32602);
                assert!(
                    error
                        .message
                        .contains("InheritAll without --trust-host-env"),
                    "unexpected refusal: {}",
                    error.message
                );
            }
            other => panic!("untrusted InheritAll was not refused: {other:?}"),
        }
        assert!(
            !output.exists(),
            "a refused spec must be rejected before the child spawns"
        );

        // An untrusted caller cannot widen its own allowlist either: the
        // proxy names are not inert, so an explicit `inherit` of one is
        // refused at the boundary rather than resolved from the host.
        let refused = serve
            .peer
            .call(
                "session/open",
                json!({"spec": serde_json::to_value(env_probe_spec(
                    EnvPolicy::Sanitized {
                        inherit: vec!["HTTP_PROXY".to_owned()],
                        set: BTreeMap::new(),
                    },
                    &output,
                ))
                .unwrap()}),
            )
            .await;
        match refused {
            Err(CallFailure::Remote(error)) => {
                assert_eq!(error.code, -32602);
                assert!(
                    error.message.contains("non-allowlisted inherit names"),
                    "unexpected refusal: {}",
                    error.message
                );
            }
            other => panic!("non-allowlisted inherit was not refused: {other:?}"),
        }
        assert!(!output.exists(), "a refused spec must not spawn a child");

        // The sanitized default is still admitted: the allowlisted PATH
        // crosses, while the proxy spellings never leave the host.
        let outcome = run_probe(
            &serve.peer,
            env_probe_spec(EnvPolicy::default(), &output),
            &output,
        )
        .await;
        assert_eq!(outcome["stopReason"], "end_turn");
        let lines = probe_lines(&output);
        assert_eq!(
            lines,
            vec![
                "/opt/a4aa-t5/bin:/usr/bin:/bin".to_owned(),
                "<unset>".to_owned(),
                "<unset>".to_owned(),
                "<unset>".to_owned(),
            ]
        );

        serve.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .expect("untrusted environment policy test timed out");
}

#[tokio::test]
async fn trusted_sidecar_inherit_all_carries_custom_path_and_proxies() {
    tokio::time::timeout(test_settings::WAIT_BUDGET * 2, async {
        let dir = scratch_dir("env-policy-trusted");
        std::fs::create_dir_all(&dir).unwrap();
        let output = dir.join("environment.txt");
        let serve = start_serve(
            true,
            &[
                ("PATH", "/opt/a4aa-t5/bin:/usr/bin:/bin"),
                ("HTTP_PROXY", "http://127.0.0.1:7890"),
                ("http_proxy", "http://127.0.0.1:7891"),
                ("NO_PROXY", "localhost,127.0.0.1,.internal"),
            ],
        )
        .await;

        let outcome = run_probe(
            &serve.peer,
            env_probe_spec(
                EnvPolicy::InheritAll {
                    set: BTreeMap::new(),
                },
                &output,
            ),
            &output,
        )
        .await;
        assert_eq!(outcome["stopReason"], "end_turn");
        let lines = probe_lines(&output);
        assert_eq!(
            lines,
            vec![
                "/opt/a4aa-t5/bin:/usr/bin:/bin".to_owned(),
                "http://127.0.0.1:7890".to_owned(),
                "http://127.0.0.1:7891".to_owned(),
                "localhost,127.0.0.1,.internal".to_owned(),
            ]
        );

        serve.close().await;
        let _ = std::fs::remove_dir_all(&dir);
    })
    .await
    .expect("trusted environment policy test timed out");
}
