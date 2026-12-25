//! Execute model catalog routes without guessing a vendor's output format.

pub mod files;

use crate::{
    env, sync_bridge, Adapter, AgentSpec, CommandSpec, IoPlan, LaneSession, LaneSpec, ModelCatalog,
    NoSecrets, SessionRequest, StdioKind, SupervisedChild,
};
pub use serde_json::Value;
use std::{collections::BTreeMap, io, path::Path, time::Duration};
use tokio::{
    io::AsyncReadExt,
    sync::mpsc,
    time::{sleep, timeout_at, Instant},
};

/// A fresh argv probe never retains more than this many stdout bytes.
pub const MAX_PROBE_OUTPUT_BYTES: usize = 2 * 1024 * 1024;

/// One observed, selectable model. No provider or display name is inferred.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CatalogModelRow {
    pub id: String,
    pub display_name: Option<String>,
    pub provider_id: Option<String>,
    pub reasoning_efforts: Vec<String>,
}

/// A flat catalog plus separately selectable lead/sidekick combinations.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct ParsedModelCatalog {
    pub models: Vec<CatalogModelRow>,
    pub fusion_sidekicks: BTreeMap<String, Vec<String>>,
}

/// Trim a reported model name and discard non-model cache metadata.
pub fn model_name(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let timestamp = s.contains('T')
        && s.contains(':')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-:.+".contains(&b));
    let version = s.contains('.') && s.bytes().all(|b| b.is_ascii_digit() || b == b'.');
    (!s.is_empty()
        && s.len() <= 160
        && !s.chars().any(char::is_control)
        && !s.starts_with(['{', '[', '$'])
        && !s.starts_with("http://")
        && !s.starts_with("https://")
        && !s.starts_with("W/\"")
        && !s.to_ascii_lowercase().contains("api_key")
        && !timestamp
        && !version)
        .then_some(s)
}

/// What a declared route actually returned; failed or incomplete probes
/// are absent, never a partial catalog presented as complete.
#[derive(Clone, Debug, PartialEq)]
pub enum ModelProbe {
    Absent,
    Session(Value),
    Output(String),
}

/// Read a declared route in `cwd` under the supplied environment policy.
/// ACP exposes its four optional catalog surfaces at establishment. An
/// RPC passthrough returns the method's native JSON (which need not use
/// the ACP field names).
pub async fn probe_model_catalog(
    mut spec: AgentSpec,
    route: &ModelCatalog,
    cwd: &Path,
    budget: Duration,
) -> ModelProbe {
    if *route == ModelCatalog::None || budget.is_zero() {
        return ModelProbe::Absent;
    }
    let deadline = sleep(budget).deadline();
    let Ok(Ok(env)) = timeout_at(deadline, spec.command.env.for_local_launch()).await else {
        return ModelProbe::Absent;
    };
    spec.command.env = env;
    match route {
        ModelCatalog::None => ModelProbe::Absent,
        ModelCatalog::CliArgs(args) => {
            spec.command.args = args.iter().map(|arg| (*arg).to_owned()).collect();
            cli_probe(spec.command, cwd, deadline)
                .await
                .map(ModelProbe::Output)
                .unwrap_or(ModelProbe::Absent)
        }
        ModelCatalog::RpcMethod(method) => {
            // Includes session setup and graceful close. If either hangs,
            // dropping the session releases the supervised tree.
            timeout_at(deadline, session_probe(spec, method, cwd))
                .await
                .ok()
                .flatten()
                .map(ModelProbe::Session)
                .unwrap_or(ModelProbe::Absent)
        }
    }
}

async fn cli_probe(command: CommandSpec, cwd: &Path, deadline: Instant) -> Option<String> {
    let env = env::resolve(&command.env, &BTreeMap::new(), &NoSecrets)
        .await
        .ok()?;
    let mut child = SupervisedChild::spawn(
        &mut SupervisedChild::command(&command, &env, Some(cwd)),
        IoPlan {
            stdin: StdioKind::Null,
            stdout: StdioKind::Piped,
            stderr: StdioKind::Null,
        },
    )
    .ok()?;
    let stdout = child.stdout()?;
    let read = async {
        let mut bytes = Vec::new();
        stdout
            .take(MAX_PROBE_OUTPUT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .await?;
        if bytes.len() > MAX_PROBE_OUTPUT_BYTES {
            return Err(io::Error::other("catalog exceeds output budget"));
        }
        Ok(bytes)
    };
    let wait = async {
        if child.wait().await?.success() {
            Ok(())
        } else {
            Err(io::Error::other("catalog command failed"))
        }
    };
    match timeout_at(deadline, async { tokio::try_join!(read, wait) }).await {
        Ok(Ok((bytes, ()))) => Some(String::from_utf8_lossy(&bytes).into_owned()),
        _ => {
            let _ = child.terminate().await;
            None
        }
    }
}

async fn session_probe(spec: AgentSpec, method: &str, cwd: &Path) -> Option<Value> {
    if !(matches!(spec.lane, LaneSpec::Rpc(_))
        || (matches!(spec.lane, LaneSpec::Acp { .. }) && method == "session/new"))
    {
        return None;
    }
    let (events, inbox) = mpsc::unbounded_channel();
    drop(inbox); // No turns and no event backlog for a probe.
    let session = Adapter::new(spec)
        .open_session(
            SessionRequest {
                cwd: Some(cwd.into()),
                ..Default::default()
            },
            events,
        )
        .await
        .ok()?;
    let state = match session.lane() {
        LaneSession::Acp(acp) => Some(acp.session_state()),
        LaneSession::Rpc(rpc) => rpc
            .call_passthrough(method, serde_json::json!({}))
            .await
            .ok(),
        _ => None,
    };
    session.close().await.ok()?;
    state
}

/// Synchronous entry. Inside a current-thread runtime use the async entry
/// instead: blocking that executor fails closed.
pub fn probe_model_catalog_blocking(
    spec: AgentSpec,
    route: &ModelCatalog,
    cwd: &Path,
    timeout: Duration,
) -> ModelProbe {
    sync_bridge::drive(probe_model_catalog(spec, route, cwd, timeout)).unwrap_or(ModelProbe::Absent)
}
