//! One generic turn on the CLI lane, without a card or a persistent session.

use crate::{
    proto::cli::CliLane, sync_bridge, AdapterError, AgentEvent, CliLaneSpec, CommandSpec,
    EnvPolicy, NoSecrets, SessionConfig, SessionRequest, SharedObserver, StreamMode,
};
use std::{path::PathBuf, sync::Arc, time::Duration};
use tokio::sync::{mpsc, watch};

/// The executable and turn facts. Defaults to sanitized stdio, no deadline
/// and the lane's native output policy.
#[derive(Default)]
pub struct CliTurn {
    pub program: String,
    /// `{prompt}`, `{model}`, `{effort}`, `{mode}` and `{permission}` bind
    /// per turn; if no argument carries the prompt, it travels on stdin.
    pub args: Vec<String>,
    pub prompt: String,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub mode: Option<String>,
    pub permission: Option<String>,
    pub cwd: Option<PathBuf>,
    pub env: EnvPolicy,
    pub stream: StreamMode,
    /// Zero disables the caller deadline.
    pub timeout: Duration,
    /// `None` is unbounded; `Some(0)` drains without retaining text.
    pub max_output_bytes: Option<usize>,
    pub observer: SharedObserver,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CliTurnOutcome {
    pub stop_reason: String,
    pub text: String,
    pub truncated: bool,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
}

/// Run a turn and forward its events in order. The callback should return
/// promptly. A deadline cancels the lane, then waits for tree cleanup; it
/// never detaches a still-running turn.
pub async fn run_cli_turn_async(
    turn: CliTurn,
    mut emit: impl FnMut(&AgentEvent) + Send,
) -> Result<CliTurnOutcome, AdapterError> {
    let (cancel, subscription) = watch::channel(());
    let cancel = Arc::new(cancel);
    let (events, mut inbox) = mpsc::unbounded_channel();
    let deadline = (!turn.timeout.is_zero()).then(|| tokio::time::sleep(turn.timeout).deadline());
    let env = turn.env.for_local_launch();
    let env = match deadline {
        None => env.await?,
        Some(end) => match tokio::time::timeout_at(end, env).await {
            Ok(policy) => policy?,
            Err(_) => {
                return Ok(CliTurnOutcome {
                    stop_reason: "cancelled".into(),
                    text: String::new(),
                    exit_code: None,
                    truncated: false,
                    timed_out: true,
                })
            }
        },
    };
    let run = async {
        let lane = CliLane {
            command: CommandSpec {
                program: turn.program,
                args: Vec::new(),
                cwd: turn.cwd,
                env,
            },
            lane: CliLaneSpec {
                args: turn.args,
                stream: turn.stream,
                ..Default::default()
            },
            secrets: Arc::new(NoSecrets),
            observer: turn.observer,
            max_output_bytes: turn.max_output_bytes,
            cancelled: cancel.clone(),
            observed: Default::default(),
            cleanup_failure: Default::default(),
        };
        let request = SessionRequest {
            config: SessionConfig {
                model: turn.model,
                effort: turn.effort,
                mode: turn.mode,
                permission: turn.permission,
                ..Default::default()
            },
            ..Default::default()
        };
        lane.run_turn_subscribed(&request, &turn.prompt, None, None, events, subscription)
            .await
    };
    let collect = async {
        let mut run = std::pin::pin!(run);
        if let Some(end) = deadline {
            match tokio::time::timeout_at(end, &mut run).await {
                Ok(result) => return result,
                Err(_) => {
                    let _ = cancel.send(());
                }
            }
        }
        run.await
    };
    let forward = async {
        while let Some(event) = inbox.recv().await {
            emit(&event);
        }
    };
    let (outcome, ()) = tokio::join!(collect, forward);
    let outcome = outcome?;
    Ok(CliTurnOutcome {
        timed_out: outcome.stop_reason == "cancelled",
        stop_reason: outcome.stop_reason,
        text: outcome.text,
        exit_code: outcome.exit_code,
        truncated: outcome.truncated,
    })
}

/// Synchronous entry for a standalone caller or an ambient multi-threaded
/// runtime. Current-thread runtime callers must use [`run_cli_turn_async`].
pub fn run_cli_turn(
    turn: CliTurn,
    emit: impl FnMut(&AgentEvent) + Send,
) -> Result<CliTurnOutcome, AdapterError> {
    sync_bridge::drive(run_cli_turn_async(turn, emit)).unwrap_or_else(|| {
        Err(AdapterError::permanent(
            "agent_runtime_unavailable",
            "cli/lane",
        ))
    })
}
