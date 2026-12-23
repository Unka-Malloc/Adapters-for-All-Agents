pub use acop_usage_core::SqliteUsageSpec;
use serde::{Deserialize, Serialize};
/// A declared native artifact store.
#[derive(Clone, Copy, Debug)]
pub struct HistoryRoot {
    /// `{home}`-relative path template.
    pub path: &'static str,
    /// Stable kind label the descriptor reports
    /// (`"claude-project-transcripts"`, `"codex-session-store"`, …).
    pub kind: &'static str,
    pub store: StoreKind,
}

/// How a history root is physically stored.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StoreKind {
    JsonlFile,
    JsonlDir,
    SqliteDb,
    MarkdownFile,
    Directory,
    Other,
}

/// Whether a counter reading is the change over its window or a running
/// total since the series origin — the declaration a store owes so a
/// consumer never has to guess which shape a field is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsageTemporality {
    /// The record reports the usage of its own turn/message.
    Delta,
    /// The record reports a running total inside one series.
    Cumulative,
}

/// Token-accounting locations inside persisted records — the artifact
/// half of a4aa's `UsageSurface` (live-wire and hosted counters stay
/// there). Declared facts only: a counter the agent does not report
/// stays absent. A usage consumer reads sessions through `decode` plus
/// this spec — it never needs a parallel store adapter.
#[derive(Clone, Copy, Debug)]
pub struct TranscriptUsage {
    /// `HistoryRoot::kind` holding token records.
    pub root: &'static str,
    /// Record discriminator `(dotted path, equals value)` — only matching
    /// records carry counters. `None`: any record bearing `container` is a
    /// usage record (for stores that mark usage by presence, not type).
    pub record: Option<(&'static str, &'static str)>,
    /// Dotted path to the counter object inside a matching record.
    pub container: &'static str,
    /// Field names read as input/prompt tokens; first present wins.
    pub input: &'static [&'static str],
    /// Field names read as cached input tokens.
    pub cached: &'static [&'static str],
    /// Field names read as output/completion tokens.
    pub output: &'static [&'static str],
    /// Field names read as a reported total; empty where the store has
    /// none — the consumer sums, the declaration never invents a total.
    pub total: &'static [&'static str],
    /// Whether the counters are per-record deltas or a running series —
    /// a fact the store declares, never something the consumer infers.
    pub temporality: UsageTemporality,
}

use crate::AgentCard;
use acop_usage_core::ReportedTokens;
use rusqlite::{Connection, MAIN_DB};
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    io::{BufRead, BufReader, Read},
    path::Path,
};

#[derive(Debug, Clone, Copy)]
pub struct ReadBounds {
    pub max_bytes: usize,
    pub max_row_bytes: usize,
    pub max_records: usize,
}

impl Default for ReadBounds {
    fn default() -> Self {
        Self {
            max_bytes: 8 << 20,
            max_row_bytes: 256 << 10,
            max_records: 2048,
        }
    }
}

impl ReadBounds {
    fn validate(self) -> Result<(), ArtifactError> {
        let max = Self::default();
        if !(1..=max.max_bytes).contains(&self.max_bytes)
            || !(1..=max.max_row_bytes).contains(&self.max_row_bytes)
            || !(1..=max.max_records).contains(&self.max_records)
        {
            return Err(ArtifactError::Budget);
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum ArtifactError {
    #[error("artifact budget exhausted")]
    Budget,
    #[error("artifact identity mismatch")]
    Identity,
    #[error("artifact unavailable or incomplete")]
    Unavailable,
    #[error("unsupported artifact surface")]
    Unsupported,
}

impl From<rusqlite::Error> for ArtifactError {
    fn from(_: rusqlite::Error) -> Self {
        Self::Unavailable
    }
}

/// The host supplies an already-authorized snapshot, never a request-supplied
/// filename. The relative locator is evidence only, never opened by this API.
pub enum ArtifactSource<'a> {
    Transcript {
        reader: &'a mut dyn Read,
        size: u64,
        relative: &'a Path,
    },
    Database(&'a mut Connection),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ArtifactKind {
    User,
    Assistant,
    ToolCall,
    ToolResult,
}

#[derive(Clone)]
pub struct ArtifactRecord {
    pub kind: ArtifactKind,
    pub body: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeEvidence {
    ThreadSpawn,
    DelegatedTranscript,
    SessionParent,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentEdge {
    pub parent: String,
    pub evidence: EdgeEvidence,
}

/// Raw native projection. This is not a wire DTO: redact before display.
pub struct ArtifactPage {
    pub session: String,
    pub parent: Option<ParentEdge>,
    pub records: Vec<ArtifactRecord>,
    pub usage: Vec<ReportedTokens>,
    pub bytes_read: usize,
}

pub trait ArtifactOps: Send + Sync {
    fn card(&self) -> &AgentCard;
    fn read(
        &self,
        session: &str,
        source: ArtifactSource<'_>,
        bounds: ReadBounds,
    ) -> Result<ArtifactPage, ArtifactError>;
}

impl ArtifactOps for AgentCard {
    fn card(&self) -> &AgentCard {
        self
    }

    fn read(
        &self,
        session: &str,
        source: ArtifactSource<'_>,
        bounds: ReadBounds,
    ) -> Result<ArtifactPage, ArtifactError> {
        bounds.validate()?;
        if !valid_id(session) {
            return Err(ArtifactError::Identity);
        }
        let mut scan = Scan {
            page: ArtifactPage {
                session: session.into(),
                parent: None,
                records: Vec::new(),
                usage: Vec::new(),
                bytes_read: 0,
            },
            bounds,
            rows: 0,
        };
        match (self.id, source) {
            (
                "codex" | "claude" | "factory",
                ArtifactSource::Transcript {
                    reader,
                    size,
                    relative,
                },
            ) => scan.transcript(self, reader, size, relative)?,
            ("opencode" | "devin", ArtifactSource::Database(db)) => {
                if !db.is_readonly(MAIN_DB)? {
                    return Err(ArtifactError::Unavailable);
                }
                let tx = db.transaction()?;
                if self.id == "devin" {
                    scan.devin(&tx)?;
                } else {
                    scan.opencode(&tx)?;
                }
            }
            _ => return Err(ArtifactError::Unsupported),
        }
        Ok(scan.page)
    }
}

fn valid_id(s: &str) -> bool {
    !s.trim().is_empty() && s.len() <= 256 && !s.chars().any(char::is_control)
}

struct Scan {
    page: ArtifactPage,
    bounds: ReadBounds,
    rows: usize,
}

impl Scan {
    fn edge(&mut self, parent: &str, evidence: EdgeEvidence) -> Result<(), ArtifactError> {
        if !valid_id(parent)
            || parent == self.page.session
            || self
                .page
                .parent
                .as_ref()
                .is_some_and(|e| e.parent != parent)
        {
            return Err(ArtifactError::Identity);
        }
        self.page.parent = Some(ParentEdge {
            parent: parent.into(),
            evidence,
        });
        Ok(())
    }

    fn charge(&mut self, bytes: usize) -> Result<(), ArtifactError> {
        if bytes > self.bounds.max_row_bytes
            || bytes > self.bounds.max_bytes - self.page.bytes_read
            || self.rows == self.bounds.max_records
        {
            return Err(ArtifactError::Budget);
        }
        self.page.bytes_read += bytes;
        self.rows += 1;
        Ok(())
    }

    fn push(&mut self, kind: ArtifactKind, body: Value) -> Result<(), ArtifactError> {
        if self.page.records.len() == self.bounds.max_records {
            return Err(ArtifactError::Budget);
        }
        self.page.records.push(ArtifactRecord { kind, body });
        Ok(())
    }

    fn message(&mut self, msg: &Value) -> Result<(), ArtifactError> {
        use ArtifactKind::*;
        if msg["visibility"] == "hidden" || msg["hidden"] == true {
            return Ok(());
        }
        let kind = match msg["role"].as_str() {
            Some("user" | "human") => User,
            Some("assistant") => Assistant,
            Some("tool") => return self.push(ToolResult, msg["content"].clone()),
            _ => return Ok(()),
        };
        let c = &msg["content"];
        for p in c
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_else(|| std::slice::from_ref(c))
        {
            match p["type"].as_str() {
                Some("text"|"input_text"|"output_text") if p["text"].is_string() => self.push(kind,p["text"].clone())?,
                Some("tool_use"|"tool_call") => self.push(ToolCall,json!({"name":p["name"], "arguments":p.get("input").unwrap_or(&p["arguments"])}))?,
                Some("tool_result") => self.push(ToolResult,p["content"].clone())?,
                Some("tool") => {
                    self.push(ToolCall,json!({"name":p["tool"],"arguments":p["state"]["input"]}))?;
                    if let Some(result)=p["state"].get("output").or_else(|| p["state"].get("error")) {
                        self.push(ToolResult,result.clone())?;
                    }
                }
                _ if p.is_string() => self.push(kind,p.clone())?,
                _ => {}
            }
        }
        if let Some(calls) = msg["tool_calls"].as_array() {
            for call in calls {
                if let Some(function) = call.get("function") {
                    self.push(
                        ToolCall,
                        json!({"name":function["name"],"arguments":function["arguments"]}),
                    )?;
                }
            }
        }
        Ok(())
    }

    fn transcript(
        &mut self,
        card: &AgentCard,
        reader: &mut dyn Read,
        size: u64,
        relative: &Path,
    ) -> Result<(), ArtifactError> {
        if size > self.bounds.max_bytes as u64 {
            return Err(ArtifactError::Budget);
        }
        if relative
            .components()
            .any(|part| !matches!(part, std::path::Component::Normal(_)))
        {
            return Err(ArtifactError::Identity);
        }
        let mut declared = false;
        let expected = if card.id == "claude" {
            if let Some(dir) = relative
                .ancestors()
                .find(|p| p.file_name().is_some_and(|n| n == "subagents"))
            {
                let owner = dir
                    .parent()
                    .and_then(|p| p.file_name())
                    .and_then(|n| n.to_str())
                    .ok_or(ArtifactError::Identity)?;
                if !self.page.session.starts_with("agent-")
                    || relative.file_stem().and_then(|n| n.to_str()) != Some(&self.page.session)
                {
                    return Err(ArtifactError::Identity);
                }
                self.edge(owner, EdgeEvidence::DelegatedTranscript)?;
                owner.to_string()
            } else {
                self.page.session.clone()
            }
        } else {
            self.page.session.clone()
        };
        let mut input = BufReader::new(reader.take(size));
        let mut line = Vec::new();
        while self.page.bytes_read < size as usize {
            line.clear();
            let bytes = input
                .by_ref()
                .take((self.bounds.max_row_bytes + 1) as u64)
                .read_until(b'\n', &mut line)
                .map_err(|_| ArtifactError::Unavailable)?;
            if bytes == 0 {
                return Err(ArtifactError::Unavailable);
            }
            self.charge(bytes)?;
            if line.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            let row: Value =
                serde_json::from_slice(&line).map_err(|_| ArtifactError::Unavailable)?;
            let ty = row["type"].as_str().unwrap_or_default();
            let id = match (card.id, ty) {
                ("claude", _) => row.get("sessionId"),
                ("codex", "session_meta") => row.pointer("/payload/id"),
                ("factory", "session_start") => row.get("id"),
                _ => None,
            };
            if let Some(id) = id {
                if id.as_str() != Some(expected.as_str()) {
                    return Err(ArtifactError::Identity);
                }
                declared = true;
            }
            match (card.id, ty) {
                ("codex", "session_meta") => {
                    let source = &row["payload"]["source"]["subagent"];
                    for spawn in [source.get("thread_spawn"), source.get("threadSpawn")]
                        .into_iter()
                        .flatten()
                    {
                        for key in [
                            "parent_thread_id",
                            "parentThreadId",
                            "parent_session_id",
                            "parentSessionId",
                        ] {
                            if let Some(id) = spawn.get(key) {
                                self.edge(
                                    id.as_str().ok_or(ArtifactError::Identity)?,
                                    EdgeEvidence::ThreadSpawn,
                                )?;
                            }
                        }
                    }
                }
                ("codex", "response_item") => {
                    let p = &row["payload"];
                    match p["type"].as_str() {
                        Some("message")=> self.message(p)?,
                        Some("function_call"|"custom_tool_call")=>self.push(ArtifactKind::ToolCall,json!({"name":p["name"],"arguments":p.get("arguments").unwrap_or(&p["input"])}))?,
                        Some("function_call_output"|"custom_tool_call_output")=>self.push(ArtifactKind::ToolResult,p["output"].clone())?,
                        _=>{}
                    }
                }
                ("factory", "message") if row.get("hookEventName").is_none() => {
                    self.message(&row["message"])?
                }
                ("claude", "user" | "assistant")
                    if row["isCompactSummary"] != true && row["isMeta"] != true =>
                {
                    self.message(&row["message"])?
                }
                _ => {}
            }
            if let Some(t) = card.usage.transcript.and_then(|spec| tokens(spec, &row)) {
                self.page.usage.push(t);
            }
        }
        if !declared {
            return Err(ArtifactError::Identity);
        }
        Ok(())
    }

    fn devin(&mut self, db: &Connection) -> Result<(), ArtifactError> {
        let mut next: Option<i64> = db.query_row(
            "SELECT main_chain_id FROM sessions WHERE id=?1 AND hidden=0",
            [&self.page.session],
            |r| r.get(0),
        )?;
        let mut seen = HashSet::new();
        let mut messages = Vec::new();
        let mut stmt=db.prepare("SELECT parent_node_id,substr(CAST(chat_message AS BLOB),1,?3) FROM message_nodes WHERE session_id=?1 AND node_id=?2 ORDER BY rowid DESC LIMIT 1")?;
        while let Some(id) = next {
            if !seen.insert(id) {
                return Err(ArtifactError::Identity);
            }
            let mut rows = stmt.query(rusqlite::params![
                self.page.session,
                id,
                self.next_limit() as i64
            ])?;
            let row = rows.next()?.ok_or(ArtifactError::Unavailable)?;
            next = row.get(0)?;
            let bytes = row
                .get_ref(1)?
                .as_bytes()
                .map_err(|_| ArtifactError::Unavailable)?;
            self.charge(bytes.len())?;
            messages.push(
                serde_json::from_slice::<Value>(bytes).map_err(|_| ArtifactError::Unavailable)?,
            );
        }
        for msg in messages.iter().rev() {
            self.message(msg)?;
        }
        Ok(())
    }

    fn next_limit(&self) -> usize {
        self.bounds
            .max_row_bytes
            .min(self.bounds.max_bytes - self.page.bytes_read)
            + 1
    }

    fn opencode(&mut self, db: &Connection) -> Result<(), ArtifactError> {
        let parent: Option<String> = db.query_row(
            "SELECT substr(parent_id,1,257) FROM session WHERE id=?1",
            [&self.page.session],
            |r| r.get(0),
        )?;
        if let Some(id) = parent {
            self.edge(&id, EdgeEvidence::SessionParent)?;
        }
        let mut stmt=db.prepare("SELECT substr(CAST(m.data AS BLOB),1,?2),substr(CAST(p.data AS BLOB),1,?2) FROM message m JOIN part p ON p.message_id=m.id AND p.session_id=m.session_id WHERE m.session_id=?1 ORDER BY m.time_created,m.id,p.time_created,p.id LIMIT ?3")?;
        let mut rows = stmt.query(rusqlite::params![
            self.page.session,
            self.next_limit() as i64,
            self.bounds.max_records as i64 + 1
        ])?;
        while let Some(row) = rows.next()? {
            let msg = row
                .get_ref(0)?
                .as_bytes()
                .map_err(|_| ArtifactError::Unavailable)?;
            let part = row
                .get_ref(1)?
                .as_bytes()
                .map_err(|_| ArtifactError::Unavailable)?;
            self.charge(msg.len() + part.len())?;
            let mut msg: Value =
                serde_json::from_slice(msg).map_err(|_| ArtifactError::Unavailable)?;
            if !msg.is_object() {
                return Err(ArtifactError::Unavailable);
            }
            msg["content"] =
                serde_json::from_slice(part).map_err(|_| ArtifactError::Unavailable)?;
            self.message(&msg)?;
        }
        Ok(())
    }
}

fn tokens(spec: TranscriptUsage, row: &Value) -> Option<ReportedTokens> {
    let get = |path: &str| path.split('.').try_fold(row, |v, k| v.get(k));
    if let Some((path, expected)) = spec.record {
        if get(path)?.as_str() != Some(expected) {
            return None;
        }
    }
    let data = get(spec.container)?;
    let counter = |keys: &[&str]| keys.iter().find_map(|key| data.get(key)?.as_u64());
    Some(ReportedTokens {
        input: counter(spec.input),
        output: counter(spec.output),
        cache_read: counter(spec.cached),
        cache_write: None,
    })
}
