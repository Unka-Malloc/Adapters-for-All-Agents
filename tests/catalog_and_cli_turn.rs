//! Exercise the public helpers with the bundled protocol fixture and local
//! throwaway commands. No installed agents or provider accounts are used.

#[path = "support/settings.rs"]
mod test_settings;

use a4aa::{
    probe_model_catalog, probe_model_catalog_blocking, run_cli_turn, run_cli_turn_async,
    AgentEvent, AgentSpec, CliTurn, CommandSpec, EnvPolicy, LaneSpec, ModelCatalog, ModelProbe,
    RpcCallSpec, RpcLaneSpec,
};
use std::{path::Path, time::Duration};
use test_settings::WAIT_BUDGET;

fn spec(program: &str) -> AgentSpec {
    AgentSpec {
        id: "fixture".into(),
        client_name: None,
        seatbelted_permission: None,
        command: CommandSpec {
            program: program.into(),
            args: vec!["fixture-agent".into()],
            cwd: None,
            env: EnvPolicy::default(),
        },
        lane: LaneSpec::Acp {
            mcp_servers: vec![],
            prefer_load: false,
            auth_key: None,
            enforced_permission: None,
        },
        max_output_bytes: Some(8192),
    }
}

#[tokio::test]
async fn acp_establishment_returns_reported_surfaces_only() {
    let dir = tempfile::tempdir().unwrap();
    let probe = probe_model_catalog(
        spec(env!("CARGO_BIN_EXE_a4aa")),
        &ModelCatalog::RpcMethod("session/new"),
        dir.path(),
        WAIT_BUDGET,
    )
    .await;
    let ModelProbe::Session(value) = probe else {
        panic!("missing fixture response")
    };
    assert!(value["configOptions"].is_array());
    assert!(value["modes"].is_object());
    assert_eq!(
        value["models"]["availableModels"][0]["modelId"],
        "fixture-small"
    );
    assert!(value.get("sessionId").is_none());
    assert!(value.get("_meta").is_none());
}

#[tokio::test]
async fn rpc_probe_uses_admitted_method_and_graceful_close() {
    let dir = tempfile::tempdir().unwrap();
    let mut spec = spec("python3");
    spec.command.args = vec!["-c".into(), r#"
import json, sys
for line in sys.stdin:
    request = json.loads(line)
    if request["method"] == "finish":
        open("closed", "w").close()
    print(json.dumps({"jsonrpc":"2.0", "id":request["id"], "result":{"data":["fixture"], "method":request["method"]}}), flush=True)
"#.into()];
    spec.lane = LaneSpec::Rpc(Box::new(RpcLaneSpec {
        passthrough: vec!["list".into()],
        session_close: Some(RpcCallSpec {
            method: "finish".into(),
            ..Default::default()
        }),
        ..Default::default()
    }));
    assert_eq!(
        probe_model_catalog(
            spec.clone(),
            &ModelCatalog::RpcMethod("list"),
            dir.path(),
            WAIT_BUDGET
        )
        .await,
        ModelProbe::Session(serde_json::json!({"data":["fixture"],"method":"list"}))
    );
    assert!(dir.path().join("closed").is_file());
    assert_eq!(
        probe_model_catalog(
            spec,
            &ModelCatalog::RpcMethod("not-admitted"),
            dir.path(),
            WAIT_BUDGET
        )
        .await,
        ModelProbe::Absent
    );
}

#[tokio::test]
async fn no_route_no_binary_and_stalled_handshake_are_absent() {
    let dir = tempfile::tempdir().unwrap();
    let mut fixture = spec("python3");
    fixture.command.args = vec!["-c".into(), "import time; time.sleep(30)".into()];
    assert_eq!(
        probe_model_catalog(
            fixture.clone(),
            &ModelCatalog::None,
            dir.path(),
            WAIT_BUDGET
        )
        .await,
        ModelProbe::Absent
    );
    assert_eq!(
        probe_model_catalog(
            fixture,
            &ModelCatalog::RpcMethod("session/new"),
            dir.path(),
            Duration::from_millis(150)
        )
        .await,
        ModelProbe::Absent
    );
    assert_eq!(
        probe_model_catalog(
            spec("no-such-fixture-command"),
            &ModelCatalog::CliArgs(&[]),
            dir.path(),
            WAIT_BUDGET
        )
        .await,
        ModelProbe::Absent
    );
}

fn blocking_args(route: &'static [&'static str], cwd: &Path) -> ModelProbe {
    probe_model_catalog_blocking(
        spec("python3"),
        &ModelCatalog::CliArgs(route),
        cwd,
        WAIT_BUDGET,
    )
}

#[test]
fn standalone_probe_honors_cwd_discards_stderr_and_decodes_stdout_lossily() {
    let cwd = tempfile::tempdir().unwrap();
    std::fs::write(cwd.path().join("selected"), b"fixture\xff").unwrap();
    assert_eq!(blocking_args(&["-c", "import sys; sys.stderr.write('x'*300000); sys.stdout.buffer.write(open('selected','rb').read())"], cwd.path()), ModelProbe::Output("fixture\u{fffd}".into()));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn multithreaded_blocking_probe_checks_exact_limit_and_exit_status() {
    use a4aa::catalog::MAX_PROBE_OUTPUT_BYTES;
    let cwd = tempfile::tempdir().unwrap();
    let exact = blocking_args(
        &["-c", "import sys; sys.stdout.write('a'*(2*1024*1024))"],
        cwd.path(),
    );
    assert!(matches!(exact, ModelProbe::Output(s) if s.len() == MAX_PROBE_OUTPUT_BYTES));
    assert_eq!(
        blocking_args(
            &["-c", "import sys; sys.stdout.write('a'*(2*1024*1024+1))"],
            cwd.path()
        ),
        ModelProbe::Absent
    );
    assert_eq!(
        blocking_args(&["-c", "print('partial'); raise SystemExit(9)"], cwd.path()),
        ModelProbe::Absent
    );
}

fn turn(script: &str) -> CliTurn {
    CliTurn {
        program: "python3".into(),
        args: vec!["-c".into(), script.into()],
        prompt: "fixture prompt".into(),
        ..Default::default()
    }
}

#[tokio::test]
async fn blocking_helpers_refuse_current_thread_executor() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        blocking_args(&["-c", "open('spawned','w').close()"], dir.path()),
        ModelProbe::Absent
    );
    let mut turn = turn("open('spawned','w').close()");
    turn.cwd = Some(dir.path().into());
    assert_eq!(
        run_cli_turn(turn, |_| {}).unwrap_err().code,
        "agent_runtime_unavailable"
    );
    assert!(!dir.path().join("spawned").exists());
}

#[test]
fn standalone_cli_turn_substitutes_literal_arguments_and_all_selectors() {
    let mut turn = turn("import json,sys; print(json.dumps(sys.argv[1:]))");
    turn.args.extend(
        [
            "{prompt}",
            "--model",
            "{model}",
            "--effort",
            "{effort}",
            "--mode",
            "{mode}",
            "--permission",
            "{permission}",
        ]
        .map(String::from),
    );
    turn.prompt = "spaces; $x \"quoted\"".into();
    turn.model = Some("model-a".into());
    turn.effort = Some("high".into());
    turn.mode = Some("plan".into());
    turn.permission = Some("ask".into());
    let mut streamed = String::new();
    let outcome = run_cli_turn(turn, |e| {
        if let AgentEvent::MessageChunk { text } = e {
            streamed.push_str(text);
        }
    })
    .unwrap();
    assert_eq!(
        serde_json::from_str::<Vec<String>>(&outcome.text).unwrap(),
        [
            "spaces; $x \"quoted\"",
            "--model",
            "model-a",
            "--effort",
            "high",
            "--mode",
            "plan",
            "--permission",
            "ask"
        ]
    );
    assert_eq!(streamed, outcome.text);
    assert_eq!(
        (
            outcome.stop_reason.as_str(),
            outcome.exit_code,
            outcome.timed_out
        ),
        ("end_turn", Some(0), false)
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cli_stdin_fallback_drops_missing_flags_and_bounds_stream_and_outcome() {
    let mut turn = turn("import sys; assert len(sys.argv)==1; print(sys.stdin.read(),end='')");
    turn.args
        .extend(["--model", "{model}", "--effort", "{effort}"].map(String::from));
    turn.prompt = "abcd界after".into();
    turn.max_output_bytes = Some(6);
    let mut truncated = 0;
    let mut chunks = String::new();
    let outcome = run_cli_turn(turn, |e| match e {
        AgentEvent::Truncated => truncated += 1,
        AgentEvent::MessageChunk { text } => chunks.push_str(text),
        _ => {}
    })
    .unwrap();
    assert_eq!(
        (chunks.as_str(), outcome.text.as_str(), truncated),
        ("abcd", "abcd", 1)
    );
    assert!(outcome.truncated && !outcome.timed_out);
}

#[tokio::test]
async fn events_stream_before_exit_and_missing_binary_returns_a_typed_error() {
    let cwd = tempfile::tempdir().unwrap();
    let mut request = turn(
        r#"
import os,time
print("ready",flush=True)
while not os.path.isfile("ack"):
    time.sleep(.01)
print("done")
"#,
    );
    request.cwd = Some(cwd.path().into());
    request.timeout = WAIT_BUDGET;
    let outcome = run_cli_turn_async(request, |e| {
        if let AgentEvent::MessageChunk { text } = e {
            if text.contains("ready") {
                std::fs::write(cwd.path().join("ack"), b"").unwrap();
            }
        }
    })
    .await
    .unwrap();
    assert_eq!(outcome.text, "ready\ndone\n");
    let mut missing = turn("");
    missing.program = "no-such-fixture-command".into();
    assert_eq!(
        run_cli_turn_async(missing, |_| {}).await.unwrap_err().code,
        "agent_process_start_failed"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn cli_turn_and_catalog_deadlines_terminate_descendants() {
    // Use a lock as a process-liveness witness: only the descendant holds
    // it; killing just the leader leaves the lock held.
    const SCRIPT: &str = r#"
import fcntl, os, time
if os.fork() == 0:
    f = open("lock", "w")
    fcntl.flock(f,fcntl.LOCK_EX)
    open("ready", "w").close()
time.sleep(30)
"#;
    const ARGS: &[&str] = &["-c", SCRIPT];
    for is_turn in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let budget = Duration::from_secs(1);
        if is_turn {
            let mut request = turn(SCRIPT);
            request.cwd = Some(dir.path().into());
            request.timeout = budget;
            let outcome = run_cli_turn_async(request, |_| {}).await.unwrap();
            assert!(outcome.timed_out);
            assert_eq!(outcome.stop_reason, "cancelled");
        } else {
            let probe = probe_model_catalog(
                spec("python3"),
                &ModelCatalog::CliArgs(ARGS),
                dir.path(),
                budget,
            )
            .await;
            assert_eq!(probe, ModelProbe::Absent);
        }
        assert!(dir.path().join("ready").is_file());
        let lock = std::fs::File::open(dir.path().join("lock")).unwrap();
        use std::os::fd::AsRawFd;
        tokio::time::timeout(WAIT_BUDGET, async {
            while unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
                tokio::time::sleep(test_settings::REAP_POLL_INTERVAL).await;
            }
        })
        .await
        .expect("descendant still holds lock");
    }
}

#[cfg(unix)]
#[test]
fn sanitized_and_explicit_fidelity_launches_observe_different_environments() {
    use a4aa::EnvValue;
    use std::os::unix::fs::PermissionsExt;
    const TEST: &str = "sanitized_and_explicit_fidelity_launches_observe_different_environments";
    if std::env::var_os("FIXTURE_CHILD").is_none() {
        let dir = tempfile::tempdir().unwrap();
        let shell = dir.path().join("fixture-shell");
        std::fs::write(&shell, "#!/bin/sh\nprintf '%s\\n' __A4AA_USER_SHELL_ENV_BEGIN_V1__ \"PATH=$PATH\" 'FIXTURE_ONLY=shell' 'FIXTURE_OVERRIDE=shell' __A4AA_USER_SHELL_ENV_END_V1__\n").unwrap();
        std::fs::set_permissions(&shell, std::fs::Permissions::from_mode(0o700)).unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", TEST])
            .env_clear()
            .env("FIXTURE_CHILD", "1")
            .env("SHELL", shell)
            .env("HOME", dir.path())
            .env("TMPDIR", dir.path())
            .env("PATH", std::env::var_os("PATH").unwrap())
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stdout)
        );
        return;
    }
    const SCRIPT: &str = "printf '%s/%s' \"$FIXTURE_ONLY\" \"$FIXTURE_OVERRIDE\"";
    for (env, expected) in [
        (EnvPolicy::default(), "/"),
        (
            EnvPolicy::InheritAll {
                set: [(
                    "FIXTURE_OVERRIDE".into(),
                    EnvValue::Literal("explicit".into()),
                )]
                .into(),
            },
            "shell/explicit",
        ),
    ] {
        let mut spec = spec("sh");
        spec.command.env = env.clone();
        assert_eq!(
            probe_model_catalog_blocking(
                spec,
                &ModelCatalog::CliArgs(&["-c", SCRIPT]),
                &std::env::temp_dir(),
                WAIT_BUDGET
            ),
            ModelProbe::Output(expected.into())
        );
        let result = run_cli_turn(
            CliTurn {
                program: "sh".into(),
                args: vec!["-c".into(), SCRIPT.into()],
                env,
                ..Default::default()
            },
            |_| {},
        )
        .unwrap();
        assert_eq!(result.text, expected);
    }
}
