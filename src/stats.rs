//! Native usage and statistics declarations owned by the agent adapters.
//!
//! This module is deliberately one-way: A4AA publishes where an external
//! agent reports counters and how those raw records are shaped. Analytics
//! consumers (including Metera) read those declarations and execute the
//! read-only query plans derived from them; A4AA depends on no analytics
//! crate. A missing counter is absent data, never a zero invented by the
//! adapter.

use crate::context::ContextSurface;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// Token counters an agent reported for a turn or event. Every field is
/// optional: an absent counter is absent data, never a zero.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenUsage {
    pub input: Option<u64>,
    #[serde(default)]
    pub cached_input: Option<u64>,
    #[serde(default)]
    pub cached_write: Option<u64>,
    #[serde(default)]
    pub output: Option<u64>,
    #[serde(default)]
    pub thought: Option<u64>,
    #[serde(default)]
    pub total: Option<u64>,
}

/// Token counters as they appear inside one persisted artifact record.
/// Unlike [`TokenUsage`], which is the lane-facing normalized shape, this
/// record keeps the store-oriented cache-read/cache-write names artifact
/// consumers already use. Every field stays optional for the same reason:
/// absent data is never rewritten as zero.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReportedTokens {
    #[serde(default)]
    pub input: Option<u64>,
    #[serde(default)]
    pub output: Option<u64>,
    #[serde(default)]
    pub cache_read: Option<u64>,
    #[serde(default)]
    pub cache_write: Option<u64>,
    /// A total explicitly reported by the store. This stays distinct from a
    /// consumer-computed sum; absent when the store reports no total.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

impl From<ReportedTokens> for TokenUsage {
    fn from(tokens: ReportedTokens) -> Self {
        Self {
            input: tokens.input,
            cached_input: tokens.cache_read,
            cached_write: tokens.cache_write,
            output: tokens.output,
            thought: None,
            total: tokens.total,
        }
    }
}

/// Extract token counters from a usage object. Field aliases cover the
/// vendor spellings (`input_tokens`, `promptTokens`, `cache_read…`, pi's
/// bare `input`/`cacheRead`); an absent counter stays absent.
pub fn token_usage_from_aliases(value: &Value) -> Option<TokenUsage> {
    let object = value.as_object()?;
    let pick = |names: &[&str]| names.iter().find_map(|name| object.get(*name)?.as_u64());
    let usage = TokenUsage {
        input: pick(&[
            "input",
            "input_tokens",
            "inputTokens",
            "prompt_tokens",
            "promptTokens",
        ]),
        cached_input: pick(&[
            "cacheRead",
            "cached_input_tokens",
            "cachedInputTokens",
            "cache_read_input_tokens",
            "cacheReadInputTokens",
            "cache_read_tokens",
        ]),
        cached_write: pick(&[
            "cacheWrite",
            "cached_write_tokens",
            "cachedWriteTokens",
            "cache_write_tokens",
            "cache_creation_input_tokens",
            "cacheCreationInputTokens",
            "cache_creation_tokens",
            "cacheCreationTokens",
        ]),
        output: pick(&[
            "output",
            "output_tokens",
            "outputTokens",
            "completion_tokens",
            "completionTokens",
        ]),
        thought: pick(&["thought_tokens", "thoughtTokens", "reasoning_tokens"]),
        total: pick(&["total_tokens", "totalTokens"]),
    };
    (usage.input.is_some()
        || usage.cached_input.is_some()
        || usage.cached_write.is_some()
        || usage.output.is_some()
        || usage.thought.is_some()
        || usage.total.is_some())
    .then_some(usage)
}

/// Extract OpenCode's nested token shape (`input`, `output`, `reasoning`,
/// and `cache.{read,write}`). Missing members stay absent.
pub fn token_usage_from_opencode(value: &Value) -> Option<TokenUsage> {
    value.as_object()?;
    let usage = TokenUsage {
        input: value["input"].as_u64(),
        cached_input: value["cache"]["read"].as_u64(),
        cached_write: value["cache"]["write"].as_u64(),
        output: value["output"].as_u64(),
        thought: value["reasoning"].as_u64(),
        total: None,
    };
    (usage.input.is_some()
        || usage.cached_input.is_some()
        || usage.cached_write.is_some()
        || usage.output.is_some()
        || usage.thought.is_some())
    .then_some(usage)
}

/// Read the declared token counters from one persisted transcript record.
/// The record discriminator and dotted container path come from
/// [`TranscriptUsage`]; first present alias wins within each counter. A
/// matching container with no declared counters is absent data, not a row
/// of zeroes.
pub fn transcript_token_usage(spec: TranscriptUsage, row: &Value) -> Option<ReportedTokens> {
    let get = |path: &str| path.split('.').try_fold(row, |value, key| value.get(key));
    if let Some((path, expected)) = spec.record {
        if get(path)?.as_str() != Some(expected) {
            return None;
        }
    }
    let data = get(spec.container)?;
    let counter = |keys: &[&str]| keys.iter().find_map(|key| data.get(key)?.as_u64());
    let usage = ReportedTokens {
        input: counter(spec.input),
        output: counter(spec.output),
        cache_read: counter(spec.cached),
        cache_write: counter(spec.cached_write),
        total: counter(spec.total),
    };
    (usage.input.is_some()
        || usage.output.is_some()
        || usage.cache_read.is_some()
        || usage.cache_write.is_some()
        || usage.total.is_some())
    .then_some(usage)
}

/// Whether a counter reading is the change over its window or a running
/// total since the series origin.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UsageTemporality {
    /// The record reports the usage of its own turn/message.
    Delta,
    /// The record reports a running total inside one series.
    Cumulative,
}

/// Token-accounting locations inside persisted records. Declared facts
/// only: a counter the agent does not report stays absent.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TranscriptUsage {
    /// `HistoryRoot::kind` holding token records.
    pub root: &'static str,
    /// Record discriminator `(dotted path, equals value)` — only matching
    /// records carry counters. `None`: any record bearing `container` is a
    /// usage record.
    pub record: Option<(&'static str, &'static str)>,
    /// Dotted path to the counter object inside a matching record.
    pub container: &'static str,
    /// Field names read as input/prompt tokens; first present wins.
    pub input: &'static [&'static str],
    /// Field names read as cached input tokens.
    pub cached: &'static [&'static str],
    /// Field names read as cache-write/cache-creation tokens. Cache writes
    /// are not cached input hits and never fold into `cached`.
    pub cached_write: &'static [&'static str],
    /// Field names read as output/completion tokens.
    pub output: &'static [&'static str],
    /// Field names read as a reported total; empty where the store has
    /// none — the consumer sums, the declaration never invents a total.
    pub total: &'static [&'static str],
    /// Whether the counters are per-record deltas or a running series.
    pub temporality: UsageTemporality,
}

/// Usage on the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LiveUsage {
    /// Event discriminator — a notification method on an rpc lane, or the
    /// value a stdout line's event/type field carries on a `jsonLines` cli
    /// lane.
    pub event: &'static str,
    /// Dotted path to the counter object inside the event.
    pub path: &'static str,
}

/// Token-accounting locations. Declared facts only — a counter the agent
/// does not report stays absent everywhere downstream.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct UsageSurface {
    /// Live stream: which event carries a usage object and where inside it.
    pub live: Option<LiveUsage>,
    /// Session store: how token counters appear in persisted records.
    pub transcript: Option<TranscriptUsage>,
    /// Vendors whose only token accounting is a hosted API: the canonical
    /// endpoint. The credential and request shape stay the consumer's —
    /// the card records where the authoritative numbers live.
    pub hosted: Option<&'static str>,
}

/// The native statistics surface an adapter publishes for one-way readers.
/// `sqlite_usage` is a JSON declaration of a SQLite schema where the agent
/// keeps counters outside transcript records; consumers parse it with
/// [`SqliteUsageSpec::from_json`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StatisticsSurface {
    pub live: Option<LiveUsage>,
    pub transcript: Option<TranscriptUsage>,
    pub hosted: Option<&'static str>,
    pub sqlite_usage: Option<&'static str>,
}

impl StatisticsSurface {
    /// Project the card's usage surface into the one-way statistics surface.
    pub const fn from_usage(usage: UsageSurface) -> Self {
        Self {
            live: usage.live,
            transcript: usage.transcript,
            hosted: usage.hosted,
            sqlite_usage: None,
        }
    }

    /// Attach a SQLite usage declaration. The declaration remains text here
    /// so the raw surface is `const`; readers parse it into the structured
    /// [`SqliteUsageSpec`] at the boundary.
    pub const fn with_sqlite_usage(mut self, declaration: &'static str) -> Self {
        self.sqlite_usage = Some(declaration);
        self
    }

    /// Parse the SQLite declaration when one is present.
    pub fn sqlite_usage_spec(&self) -> Option<Result<SqliteUsageSpec, UsageReadFailure>> {
        self.sqlite_usage.map(SqliteUsageSpec::from_json)
    }
}

/// Validate the structural coherence of a native statistics surface against
/// the raw context stores it references. This checks declarative shape only;
/// it never opens a store or invents missing counters.
pub fn validate_statistics_surface(
    surface: &StatisticsSurface,
    context: &ContextSurface,
) -> Result<(), &'static str> {
    if let Some(live) = surface.live {
        if live.event.trim().is_empty() {
            return Err("statistics live event is empty");
        }
        if live.path.trim().is_empty() {
            return Err("statistics live counter path is empty");
        }
    }
    if surface
        .hosted
        .is_some_and(|endpoint| endpoint.trim().is_empty())
    {
        return Err("statistics hosted endpoint is empty");
    }
    if let Some(transcript) = surface.transcript {
        if transcript.root.trim().is_empty() {
            return Err("statistics transcript root is empty");
        }
        if !context
            .roots
            .iter()
            .any(|root| root.kind == transcript.root)
        {
            return Err("statistics transcript root is absent from the context surface");
        }
        if let Some((path, value)) = transcript.record {
            if path.trim().is_empty() || value.trim().is_empty() {
                return Err("statistics transcript record discriminator is empty");
            }
        }
        if transcript.container.trim().is_empty() {
            return Err("statistics transcript counter container is empty");
        }
        if transcript.input.is_empty()
            && transcript.cached.is_empty()
            && transcript.cached_write.is_empty()
            && transcript.output.is_empty()
            && transcript.total.is_empty()
        {
            return Err("statistics transcript declares no counters");
        }
        let counter_classes = [
            transcript.input,
            transcript.cached,
            transcript.cached_write,
            transcript.output,
            transcript.total,
        ];
        for (index, keys) in counter_classes.iter().enumerate() {
            for other in counter_classes.iter().skip(index + 1) {
                if keys.iter().any(|key| other.contains(key)) {
                    return Err("statistics transcript counter aliases overlap");
                }
            }
        }
    }
    if let Some(declaration) = surface.sqlite_usage {
        let spec = SqliteUsageSpec::from_json(declaration)
            .map_err(|_| "statistics sqlite usage declaration is invalid")?;
        schema_plan(&spec).map_err(|_| "statistics sqlite usage declaration is invalid")?;
        if spec.root.trim().is_empty() || !context.roots.iter().any(|root| root.kind == spec.root) {
            return Err("statistics sqlite root is absent from the context surface");
        }
        if spec.file_names.is_empty() || spec.file_names.iter().any(|name| name.trim().is_empty()) {
            return Err("statistics sqlite file names are empty");
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TokenColumns {
    pub input: String,
    pub output: String,
    pub cache_read: Option<String>,
    pub cache_write: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionTable {
    pub table: String,
    pub id: String,
    pub model: String,
    pub started_at: String,
    pub ended_at: String,
    pub requests: Option<String>,
    pub tokens: TokenColumns,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DetailTable {
    pub table: String,
    pub session: String,
    pub model: String,
    pub task: String,
    pub first_seen: String,
    pub last_seen: String,
    pub requests: Option<String>,
    pub tokens: TokenColumns,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ActivityTable {
    pub table: String,
    pub session: String,
    pub timestamp: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum InputAccounting {
    ExcludesCache,
    IncludesCache,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TaskCoverage {
    pub included: Vec<String>,
    pub additional: Vec<String>,
}

/// Structured declaration of a SQLite-native usage store. The declaration
/// drives read-only schema and data query plans; A4AA neither opens the
/// database itself nor aggregates charges.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SqliteUsageSpec {
    pub root: String,
    pub file_names: Vec<String>,
    pub sessions: SessionTable,
    pub details: DetailTable,
    pub activity: ActivityTable,
    pub input_accounting: InputAccounting,
    pub coverage: TaskCoverage,
    pub unknown_models: Vec<String>,
}

impl SqliteUsageSpec {
    pub fn from_json(input: &str) -> Result<Self, UsageReadFailure> {
        serde_json::from_str(input).map_err(|_| UsageReadFailure::InvalidDeclaration)
    }
}

/// How a generated SQLite read query returns its rows.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum QueryOutput {
    /// Ordinary rows, captured by column name.
    Rows,
    /// One JSON-encoded record per row.
    JsonRecords,
}

/// One read-only SQLite query in a usage-read plan.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadQuery {
    pub id: String,
    pub sql: String,
    pub output: QueryOutput,
}

/// An ordered set of read-only SQLite queries. Consumers execute these
/// against a database they have already located and opened read-only.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ReadPlan {
    pub queries: Vec<ReadQuery>,
}

/// Schema rows captured for [`data_plan`], keyed by schema-query id and
/// then by column name.
pub type SchemaCapture = BTreeMap<String, Vec<BTreeMap<String, Value>>>;

/// Whether one usage detail belongs to the declared billable traffic, is
/// declared auxiliary traffic, or is undeclared.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Coverage {
    Included,
    Additional,
    Unknown,
}

/// One decoded per-task usage detail. `key` is a stable opaque hash of the
/// database detail identity; the raw identity never crosses the statistics
/// boundary.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageDetail {
    pub key: String,
    pub model: Option<String>,
    pub task: String,
    pub first_seen: f64,
    pub last_seen: f64,
    pub time_inferred: bool,
    pub tokens: ReportedTokens,
    pub requests: Option<u64>,
    pub coverage: Coverage,
}

/// One decoded usage session and its detail rows.
#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UsageSession {
    pub id: String,
    pub model: Option<String>,
    pub started_at: f64,
    pub last_activity_at: f64,
    pub tokens: ReportedTokens,
    pub requests: Option<u64>,
    pub details: Vec<UsageDetail>,
}

/// Read failures a usage consumer must surface without converting absent
/// or invalid data into zero.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsageReadFailure {
    InvalidDeclaration,
    UnsupportedSchema,
    InvalidRecord,
    OrphanDetail,
}

impl std::fmt::Display for UsageReadFailure {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(match self {
            Self::InvalidDeclaration => "usage_declaration_invalid",
            Self::UnsupportedSchema => "usage_schema_unsupported",
            Self::InvalidRecord => "usage_record_invalid",
            Self::OrphanDetail => "usage_detail_session_missing",
        })
    }
}

impl std::error::Error for UsageReadFailure {}

type UsageKernelResult<T> = std::result::Result<T, UsageReadFailure>;

fn identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn literal(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

fn field(alias: &str, name: &str) -> String {
    format!("{alias}.{}", identifier(name))
}

fn optional_field(alias: &str, name: &Option<String>) -> String {
    name.as_ref()
        .map(|name| field(alias, name))
        .unwrap_or_else(|| "NULL".to_owned())
}

fn counter_columns(tokens: &TokenColumns) -> Vec<&str> {
    let mut fields = vec![tokens.input.as_str(), tokens.output.as_str()];
    fields.extend(tokens.cache_read.as_deref());
    fields.extend(tokens.cache_write.as_deref());
    fields
}

fn requirements(spec: &SqliteUsageSpec) -> Vec<(&str, &str, Vec<&str>)> {
    let sessions = &spec.sessions;
    let details = &spec.details;
    let activity = &spec.activity;
    let mut session_fields = vec![
        sessions.id.as_str(),
        sessions.model.as_str(),
        sessions.started_at.as_str(),
        sessions.ended_at.as_str(),
    ];
    session_fields.extend(counter_columns(&sessions.tokens));
    session_fields.extend(sessions.requests.as_deref());
    let mut detail_fields = vec![
        details.session.as_str(),
        details.model.as_str(),
        details.task.as_str(),
        details.first_seen.as_str(),
        details.last_seen.as_str(),
    ];
    detail_fields.extend(counter_columns(&details.tokens));
    detail_fields.extend(details.requests.as_deref());
    vec![
        ("sessions", &sessions.table, session_fields),
        ("details", &details.table, detail_fields),
        (
            "activity",
            &activity.table,
            vec![&activity.session, &activity.timestamp],
        ),
    ]
}

fn validate(spec: &SqliteUsageSpec) -> UsageKernelResult<()> {
    if spec.root.is_empty()
        || spec.sessions.requests.is_some() != spec.details.requests.is_some()
        || spec.file_names.is_empty()
        || spec.file_names.iter().any(|name| {
            name.is_empty() || name.contains(['\0', '/', '\\']) || name == "." || name == ".."
        })
        || requirements(spec).iter().any(|(_, table, columns)| {
            table.is_empty()
                || table.contains('\0')
                || columns
                    .iter()
                    .any(|column| column.is_empty() || column.contains('\0'))
        })
    {
        return Err(UsageReadFailure::InvalidDeclaration);
    }
    let names = spec
        .coverage
        .included
        .iter()
        .chain(&spec.coverage.additional)
        .collect::<Vec<_>>();
    if names.iter().copied().collect::<BTreeSet<_>>().len() != names.len() {
        return Err(UsageReadFailure::InvalidDeclaration);
    }
    for columns in [&spec.sessions.tokens, &spec.details.tokens] {
        if columns.input == columns.output
            || columns
                .cache_read
                .as_ref()
                .is_some_and(|read| columns.cache_write.as_ref() == Some(read))
            || (spec.input_accounting == InputAccounting::ExcludesCache
                && counter_columns(columns)
                    .iter()
                    .copied()
                    .collect::<BTreeSet<_>>()
                    .len()
                    != counter_columns(columns).len())
        {
            return Err(UsageReadFailure::InvalidDeclaration);
        }
    }
    Ok(())
}

/// Build the read-only schema-inspection plan for a declared SQLite usage store.
pub fn schema_plan(spec: &SqliteUsageSpec) -> UsageKernelResult<ReadPlan> {
    validate(spec)?;
    let mut queries = requirements(spec)
        .into_iter()
        .map(|(id, table, _)| ReadQuery {
            id: id.to_owned(),
            sql: format!("PRAGMA table_info({})", identifier(table)),
            output: QueryOutput::Rows,
        })
        .collect::<Vec<_>>();
    queries.push(ReadQuery {
        id: "activity-indexes".to_owned(),
        sql: format!(
            "SELECT il.partial, ii.seqno, ii.name \
             FROM pragma_index_list({}) AS il \
             JOIN pragma_index_info(il.name) AS ii",
            literal(&spec.activity.table)
        ),
        output: QueryOutput::Rows,
    });
    Ok(ReadPlan { queries })
}

fn token_object(alias: &str, tokens: &TokenColumns) -> String {
    format!(
        "'input', {}, 'output', {}, 'cacheRead', {}, 'cacheWrite', {}",
        field(alias, &tokens.input),
        field(alias, &tokens.output),
        optional_field(alias, &tokens.cache_read),
        optional_field(alias, &tokens.cache_write)
    )
}

/// Build the read-only JSON-record query plan after schema capture proves support.
pub fn data_plan(spec: &SqliteUsageSpec, schema: &SchemaCapture) -> UsageKernelResult<ReadPlan> {
    validate(spec)?;
    for (id, _, required) in requirements(spec) {
        let rows = schema.get(id).ok_or(UsageReadFailure::UnsupportedSchema)?;
        let present = rows
            .iter()
            .filter_map(|row| row.get("name").and_then(Value::as_str))
            .collect::<BTreeSet<_>>();
        if required.iter().any(|name| !present.contains(name)) {
            return Err(UsageReadFailure::UnsupportedSchema);
        }
    }
    let primary = schema["sessions"]
        .iter()
        .filter(|row| row.get("pk").and_then(Value::as_u64).unwrap_or(0) > 0)
        .collect::<Vec<_>>();
    if primary.len() != 1
        || primary[0].get("name").and_then(Value::as_str) != Some(spec.sessions.id.as_str())
    {
        return Err(UsageReadFailure::UnsupportedSchema);
    }
    let mut detail_key = schema["details"]
        .iter()
        .filter_map(|row| {
            let position = row.get("pk")?.as_u64()?;
            let name = row.get("name")?.as_str()?;
            (position > 0).then_some((position, name))
        })
        .collect::<Vec<_>>();
    detail_key.sort_unstable_by_key(|(position, _)| *position);
    if detail_key.is_empty() {
        return Err(UsageReadFailure::UnsupportedSchema);
    }
    let identity = detail_key
        .iter()
        .map(|(_, name)| field("d", name))
        .collect::<Vec<_>>()
        .join(", ");
    let activity_indexes = schema
        .get("activity-indexes")
        .ok_or(UsageReadFailure::UnsupportedSchema)?;
    let indexed_activity = activity_indexes.iter().any(|row| {
        row.get("partial").and_then(Value::as_u64) == Some(0)
            && row.get("seqno").and_then(Value::as_u64) == Some(0)
            && row.get("name").and_then(Value::as_str) == Some(spec.activity.session.as_str())
    });
    let sessions = &spec.sessions;
    let details = &spec.details;
    let activity = &spec.activity;
    let detail_object = format!(
        "json_object('identity', json_array({identity}), 'model', {}, 'task', {}, 'firstSeen', {}, 'lastSeen', {}, 'requests', {}, {})",
        field("d", &details.model),
        field("d", &details.task),
        field("d", &details.first_seen),
        field("d", &details.last_seen),
        optional_field("d", &details.requests),
        token_object("d", &details.tokens)
    );
    let mut ctes = format!(
        "usage_details AS (SELECT {} AS owner, json_group_array({detail_object}) AS entries \
         FROM {} AS d GROUP BY {})",
        field("d", &details.session),
        identifier(&details.table),
        field("d", &details.session)
    );
    let (last_message, activity_join) = if indexed_activity {
        (
            format!(
                "(SELECT MAX({}) FROM {} AS m WHERE {} = {})",
                field("m", &activity.timestamp),
                identifier(&activity.table),
                field("m", &activity.session),
                field("s", &sessions.id)
            ),
            String::new(),
        )
    } else {
        ctes.push_str(&format!(
            ", usage_activity AS (SELECT {} AS owner, MAX({}) AS latest \
             FROM {} AS m GROUP BY {})",
            field("m", &activity.session),
            field("m", &activity.timestamp),
            identifier(&activity.table),
            field("m", &activity.session)
        ));
        (
            "a.latest".to_owned(),
            format!(
                " LEFT JOIN usage_activity AS a ON a.owner = {}",
                field("s", &sessions.id)
            ),
        )
    };
    let sql = format!(
        "WITH {ctes} \
         SELECT '{{\"issue\":\"orphan-detail\"}}' AS record WHERE EXISTS \
         (SELECT 1 FROM usage_details AS u \
          LEFT JOIN {} AS s ON {} = u.owner WHERE {} IS NULL) \
         UNION ALL \
         SELECT json_object('id', {}, 'model', {}, 'startedAt', {}, 'endedAt', {}, \
         'lastMessageAt', {last_message}, 'requests', {}, {}, 'details', json(COALESCE(u.entries, '[]'))) \
         AS record FROM {} AS s LEFT JOIN usage_details AS u ON u.owner = {}{activity_join}",
        identifier(&sessions.table),
        field("s", &sessions.id),
        field("s", &sessions.id),
        field("s", &sessions.id),
        field("s", &sessions.model),
        field("s", &sessions.started_at),
        field("s", &sessions.ended_at),
        optional_field("s", &sessions.requests),
        token_object("s", &sessions.tokens),
        identifier(&sessions.table),
        field("s", &sessions.id)
    );
    Ok(ReadPlan {
        queries: vec![ReadQuery {
            id: "records".to_owned(),
            sql,
            output: QueryOutput::JsonRecords,
        }],
    })
}

fn member<'a>(value: &'a Value, key: &str) -> UsageKernelResult<&'a Value> {
    value
        .as_object()
        .and_then(|object| object.get(key))
        .ok_or(UsageReadFailure::InvalidRecord)
}

fn optional_model(spec: &SqliteUsageSpec, value: &Value) -> UsageKernelResult<Option<String>> {
    match value {
        Value::Null => Ok(None),
        Value::String(value) => {
            let value = value.trim();
            Ok(
                (!value.is_empty() && !spec.unknown_models.iter().any(|model| model == value))
                    .then(|| value.to_owned()),
            )
        }
        _ => Err(UsageReadFailure::InvalidRecord),
    }
}

fn counter(value: &Value) -> UsageKernelResult<Option<u64>> {
    if value.is_null() {
        Ok(None)
    } else {
        value
            .as_u64()
            .map(Some)
            .ok_or(UsageReadFailure::InvalidRecord)
    }
}

fn request_count(column: &Option<String>, value: &Value) -> UsageKernelResult<Option<u64>> {
    let value = counter(value)?;
    if column.is_none() && value.is_some() {
        return Err(UsageReadFailure::InvalidRecord);
    }
    Ok(value)
}

fn tokens(value: &Value) -> UsageKernelResult<ReportedTokens> {
    Ok(ReportedTokens {
        input: counter(member(value, "input")?)?,
        output: counter(member(value, "output")?)?,
        cache_read: counter(member(value, "cacheRead")?)?,
        cache_write: counter(member(value, "cacheWrite")?)?,
        total: None,
    })
}

fn timestamp(value: &Value) -> UsageKernelResult<Option<f64>> {
    if value.is_null() {
        Ok(None)
    } else {
        value
            .as_f64()
            .filter(|value| value.is_finite())
            .map(Some)
            .ok_or(UsageReadFailure::InvalidRecord)
    }
}

/// Decode one JSON usage record produced by the [`data_plan`] query.
pub fn decode_record(spec: &SqliteUsageSpec, record: &Value) -> UsageKernelResult<UsageSession> {
    validate(spec)?;
    if record.get("issue") == Some(&Value::String("orphan-detail".to_owned())) {
        return Err(UsageReadFailure::OrphanDetail);
    }
    let id = member(record, "id")?
        .as_str()
        .filter(|value| !value.is_empty())
        .ok_or(UsageReadFailure::InvalidRecord)?
        .to_owned();
    let started_at =
        timestamp(member(record, "startedAt")?)?.ok_or(UsageReadFailure::InvalidRecord)?;
    let ended_at = timestamp(member(record, "endedAt")?)?;
    let last_message = timestamp(member(record, "lastMessageAt")?)?;
    let session_activity_at = last_message.or(ended_at).unwrap_or(started_at);
    let mut last_activity_at = session_activity_at;
    let mut details = Vec::new();
    let mut keys = BTreeSet::new();
    for detail in member(record, "details")?
        .as_array()
        .ok_or(UsageReadFailure::InvalidRecord)?
    {
        let identity = member(detail, "identity")?
            .as_array()
            .filter(|values| {
                !values.is_empty()
                    && values.iter().all(|value| {
                        matches!(value, Value::String(_) | Value::Number(_) | Value::Null)
                    })
            })
            .ok_or(UsageReadFailure::InvalidRecord)?;
        let material = serde_json::to_vec(&(&spec.root, &id, identity))
            .map_err(|_| UsageReadFailure::InvalidRecord)?;
        let key = format!("detail:{:x}", Sha256::digest(material));
        if !keys.insert(key.clone()) {
            return Err(UsageReadFailure::InvalidRecord);
        }
        let task = member(detail, "task")?
            .as_str()
            .ok_or(UsageReadFailure::InvalidRecord)?
            .to_owned();
        let first_reported = timestamp(member(detail, "firstSeen")?)?;
        let last_reported = timestamp(member(detail, "lastSeen")?)?;
        let first_seen = first_reported.unwrap_or(started_at);
        let last_seen = last_reported.unwrap_or(session_activity_at);
        if first_seen > last_seen {
            return Err(UsageReadFailure::InvalidRecord);
        }
        let coverage = if spec.coverage.included.contains(&task) {
            Coverage::Included
        } else if spec.coverage.additional.contains(&task) {
            Coverage::Additional
        } else {
            Coverage::Unknown
        };
        details.push(UsageDetail {
            key,
            model: optional_model(spec, member(detail, "model")?)?,
            task,
            first_seen,
            last_seen,
            time_inferred: first_reported.is_none() || last_reported.is_none(),
            tokens: tokens(detail)?,
            requests: request_count(&spec.details.requests, member(detail, "requests")?)?,
            coverage,
        });
        last_activity_at = last_activity_at.max(last_seen);
    }
    if started_at > last_activity_at {
        return Err(UsageReadFailure::InvalidRecord);
    }
    Ok(UsageSession {
        id,
        model: optional_model(spec, member(record, "model")?)?,
        started_at,
        last_activity_at,
        tokens: tokens(record)?,
        requests: request_count(&spec.sessions.requests, member(record, "requests")?)?,
        details,
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::{types::ValueRef, Connection};
    use serde_json::json;

    #[test]
    fn aliases_preserve_absent_counters() {
        let usage = token_usage_from_aliases(&json!({
            "input_tokens": 10,
            "cache_read_input_tokens": 3,
            "outputTokens": 7,
            "reasoning_tokens": 2
        }))
        .unwrap();
        assert_eq!(usage.input, Some(10));
        assert_eq!(usage.cached_input, Some(3));
        assert_eq!(usage.output, Some(7));
        assert_eq!(usage.thought, Some(2));
        assert_eq!(usage.total, None);
        let cache_creation = token_usage_from_aliases(&json!({
            "cache_creation_input_tokens": 6
        }))
        .unwrap();
        assert_eq!(cache_creation.cached_write, Some(6));
        assert_eq!(cache_creation.cached_input, None);
        assert!(token_usage_from_aliases(&json!({})).is_none());
    }

    #[test]
    fn statistics_validation_links_transcripts_and_sqlite_declarations_to_context_roots() {
        let context = ContextSurface {
            roots: &[crate::context::HistoryRoot {
                path: "{home}/store",
                kind: "store",
                store: crate::context::StoreKind::JsonlDir,
            }],
        };
        let surface = StatisticsSurface {
            live: None,
            transcript: Some(TranscriptUsage {
                root: "store",
                record: None,
                container: "usage",
                input: &["input"],
                cached: &["cacheRead"],
                cached_write: &["cacheWrite"],
                output: &["output"],
                total: &[],
                temporality: UsageTemporality::Delta,
            }),
            hosted: None,
            sqlite_usage: None,
        };
        validate_statistics_surface(&surface, &context).unwrap();

        let wrong_root = StatisticsSurface {
            transcript: surface.transcript.map(|usage| TranscriptUsage {
                root: "missing",
                ..usage
            }),
            ..surface
        };
        assert!(validate_statistics_surface(&wrong_root, &context).is_err());

        let empty_live = StatisticsSurface {
            live: Some(LiveUsage {
                event: "",
                path: "usage",
            }),
            ..surface
        };
        assert!(validate_statistics_surface(&empty_live, &context).is_err());
        let overlapping = StatisticsSurface {
            transcript: surface.transcript.map(|usage| TranscriptUsage {
                cached_write: &["cacheRead"],
                ..usage
            }),
            ..surface
        };
        assert!(validate_statistics_surface(&overlapping, &context).is_err());

        let mut sqlite_spec = spec();
        sqlite_spec.root = "store".to_owned();
        let declaration: &'static str = Box::leak(
            serde_json::to_string(&sqlite_spec)
                .unwrap()
                .into_boxed_str(),
        );
        let sqlite_surface = StatisticsSurface {
            sqlite_usage: Some(declaration),
            ..surface
        };
        validate_statistics_surface(&sqlite_surface, &context).unwrap();
        sqlite_spec.coverage.additional.push(String::new());
        let invalid: &'static str = Box::leak(
            serde_json::to_string(&sqlite_spec)
                .unwrap()
                .into_boxed_str(),
        );
        let invalid_sqlite = StatisticsSurface {
            sqlite_usage: Some(invalid),
            ..surface
        };
        assert!(validate_statistics_surface(&invalid_sqlite, &context).is_err());
    }

    #[test]
    fn transcript_records_read_declared_cache_write_and_total_without_inventing_rows() {
        let spec = TranscriptUsage {
            root: "store",
            record: Some(("type", "assistant")),
            container: "message.usage",
            input: &["input_tokens"],
            cached: &["cache_read_input_tokens"],
            cached_write: &["cache_creation_input_tokens"],
            output: &["output_tokens"],
            total: &["totalTokens"],
            temporality: UsageTemporality::Delta,
        };
        let usage = transcript_token_usage(
            spec,
            &json!({
                "type": "assistant",
                "message": {"usage": {
                    "input_tokens": 10,
                    "cache_read_input_tokens": 2,
                    "cache_creation_input_tokens": 5,
                    "output_tokens": 7,
                    "totalTokens": 24
                }}
            }),
        )
        .unwrap();
        assert_eq!(usage.cache_read, Some(2));
        assert_eq!(usage.cache_write, Some(5));
        assert_eq!(usage.total, Some(24));
        assert!(
            transcript_token_usage(spec, &json!({"type":"assistant","message":{"usage":{}}}))
                .is_none()
        );
        assert!(transcript_token_usage(
            spec,
            &json!({"type":"user","message":{"usage":{"input_tokens":1}}})
        )
        .is_none());
    }

    #[test]
    fn opencode_shape_reads_nested_cache_counters() {
        let usage = token_usage_from_opencode(&json!({
            "input": 11,
            "output": 5,
            "reasoning": 2,
            "cache": {"read": 4, "write": 1}
        }))
        .unwrap();
        assert_eq!(usage.cached_input, Some(4));
        assert_eq!(usage.cached_write, Some(1));
        assert_eq!(usage.total, None);
        assert!(token_usage_from_opencode(&json!({})).is_none());
    }
    fn spec() -> SqliteUsageSpec {
        let tokens = TokenColumns {
            input: "prompt".to_owned(),
            output: "completion".to_owned(),
            cache_read: Some("read_cache".to_owned()),
            cache_write: Some("write_cache".to_owned()),
        };
        SqliteUsageSpec {
            root: "synthetic-usage-store".to_owned(),
            file_names: vec!["usage.sqlite".to_owned()],
            sessions: SessionTable {
                table: "runs".to_owned(),
                id: "id".to_owned(),
                model: "model".to_owned(),
                started_at: "started".to_owned(),
                ended_at: "ended".to_owned(),
                requests: None,
                tokens: tokens.clone(),
            },
            details: DetailTable {
                table: "parts".to_owned(),
                session: "run".to_owned(),
                model: "model".to_owned(),
                task: "task".to_owned(),
                first_seen: "first_seen".to_owned(),
                last_seen: "last_seen".to_owned(),
                requests: None,
                tokens,
            },
            activity: ActivityTable {
                table: "activity".to_owned(),
                session: "run".to_owned(),
                timestamp: "ts".to_owned(),
            },
            input_accounting: InputAccounting::ExcludesCache,
            coverage: TaskCoverage {
                included: vec![String::new(), "included-route".to_owned()],
                additional: vec!["auxiliary-task".to_owned()],
            },
            unknown_models: vec!["not-reported-model".to_owned()],
        }
    }

    fn database(indexed: bool) -> Connection {
        let connection = Connection::open_in_memory().unwrap();
        connection
        .execute_batch(
            "CREATE TABLE runs(id TEXT PRIMARY KEY, model TEXT, started REAL, ended REAL,
              prompt INTEGER, completion INTEGER, read_cache INTEGER, write_cache INTEGER);
             CREATE TABLE parts(counter_id INTEGER PRIMARY KEY, run TEXT, model TEXT, task TEXT, first_seen REAL, last_seen REAL,
              prompt INTEGER, completion INTEGER, read_cache INTEGER, write_cache INTEGER);
             CREATE TABLE activity(run TEXT, ts REAL);",
        )
        .unwrap();
        if indexed {
            connection
                .execute_batch("CREATE INDEX activity_by_run ON activity(run, ts);")
                .unwrap();
        }
        connection
    }

    fn scalar(value: ValueRef<'_>) -> Value {
        match value {
            ValueRef::Null => Value::Null,
            ValueRef::Integer(value) => json!(value),
            ValueRef::Real(value) => json!(value),
            ValueRef::Text(value) => json!(std::str::from_utf8(value).unwrap()),
            ValueRef::Blob(_) => panic!("synthetic metadata must not contain blobs"),
        }
    }

    fn capture(connection: &Connection, spec: &SqliteUsageSpec) -> SchemaCapture {
        let plan = schema_plan(spec).unwrap();
        assert_eq!(plan.queries.len(), 4);
        let mut result = SchemaCapture::new();
        for query in plan.queries {
            let mut statement = connection.prepare(&query.sql).unwrap();
            assert!(statement.readonly());
            assert_eq!(query.output, QueryOutput::Rows);
            let names = statement
                .column_names()
                .into_iter()
                .map(str::to_owned)
                .collect::<Vec<_>>();
            let rows = statement
                .query_map([], |row| {
                    names
                        .iter()
                        .enumerate()
                        .map(|(index, name)| Ok((name.clone(), scalar(row.get_ref(index)?))))
                        .collect::<rusqlite::Result<_>>()
                })
                .unwrap()
                .collect::<rusqlite::Result<Vec<_>>>()
                .unwrap();
            result.insert(query.id, rows);
        }
        result
    }

    fn records(connection: &Connection, spec: &SqliteUsageSpec) -> Vec<Value> {
        let plan = data_plan(spec, &capture(connection, spec)).unwrap();
        assert_eq!(plan.queries.len(), 1);
        assert_eq!(plan.queries[0].output, QueryOutput::JsonRecords);
        let mut statement = connection.prepare(&plan.queries[0].sql).unwrap();
        assert!(statement.readonly());
        statement
            .query_map([], |row| row.get::<_, String>(0))
            .unwrap()
            .map(|row| serde_json::from_str(&row.unwrap()).unwrap())
            .collect()
    }

    fn populate(connection: &Connection) {
        connection
        .execute_batch(
            "INSERT INTO runs VALUES('synthetic-run', 'selected-model', 100, NULL, 100, 10, 0, 0);
         INSERT INTO parts(run,model,task,first_seen,last_seen,prompt,completion,read_cache,write_cache) VALUES('synthetic-run','aux-model','auxiliary-task',110,130,20,5,0,0);
         INSERT INTO activity VALUES('synthetic-run',150);",
        )
        .unwrap();
    }

    #[test]
    fn indexed_and_unindexed_activity_produce_the_same_read_only_records() {
        let spec = spec();
        let indexed = database(true);
        let unindexed = database(false);
        populate(&indexed);
        populate(&unindexed);
        let indexed_records = records(&indexed, &spec);
        let unindexed_records = records(&unindexed, &spec);
        assert_eq!(indexed_records, unindexed_records);
        let result = decode_record(&spec, &indexed_records[0]).unwrap();
        assert_eq!(result.tokens.input, Some(100));
        assert_eq!(result.details[0].tokens.input, Some(20));
        assert_eq!(result.details[0].coverage, Coverage::Additional);
        assert_eq!(result.last_activity_at, 150.0);
    }

    #[test]
    fn valid_empty_store_and_unsupported_schema_are_distinct() {
        let spec = spec();
        assert!(records(&database(false), &spec).is_empty());
        let unsupported = Connection::open_in_memory().unwrap();
        assert_eq!(
            data_plan(&spec, &capture(&unsupported, &spec)),
            Err(UsageReadFailure::UnsupportedSchema)
        );
    }

    #[test]
    fn orphan_details_are_reported_instead_of_disappearing_in_a_join() {
        let spec = spec();
        let connection = database(false);
        connection.execute_batch(
        "INSERT INTO parts(run,model,task,first_seen,last_seen,prompt,completion,read_cache,write_cache) VALUES('missing-run','aux-model','auxiliary-task',110,130,20,5,0,0);",
    ).unwrap();
        let rows = records(&connection, &spec);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            decode_record(&spec, &rows[0]),
            Err(UsageReadFailure::OrphanDetail)
        );
    }

    #[test]
    fn missing_metrics_and_unknown_task_relations_remain_unknown() {
        let spec = spec();
        let connection = database(false);
        populate(&connection);
        connection
            .execute_batch(
                "UPDATE runs SET prompt=NULL;
         UPDATE parts SET task='not-declared';",
            )
            .unwrap();
        let result = decode_record(&spec, &records(&connection, &spec)[0]).unwrap();
        assert_eq!(result.tokens.input, None);
        assert_eq!(result.details[0].coverage, Coverage::Unknown);
    }

    #[test]
    fn invalid_numeric_storage_is_not_a_zero() {
        let spec = spec();
        for literal in ["-1", "0.5", "'invalid-number'"] {
            let connection = database(false);
            populate(&connection);
            connection
                .execute_batch(&format!("UPDATE runs SET prompt={literal};"))
                .unwrap();
            assert_eq!(
                decode_record(&spec, &records(&connection, &spec)[0]),
                Err(UsageReadFailure::InvalidRecord)
            );
        }
    }

    #[test]
    fn large_integer_readings_do_not_pass_through_a_float() {
        let spec = spec();
        let connection = database(false);
        populate(&connection);
        connection
            .execute_batch("UPDATE runs SET prompt=9007199254740993;")
            .unwrap();
        let result = decode_record(&spec, &records(&connection, &spec)[0]).unwrap();
        assert_eq!(result.tokens.input, Some(9_007_199_254_740_993));
    }

    #[test]
    fn coverage_declarations_cannot_place_a_task_in_both_sets() {
        let mut spec = spec();
        spec.coverage.additional.push("included-route".to_owned());
        assert_eq!(
            schema_plan(&spec),
            Err(UsageReadFailure::InvalidDeclaration)
        );
    }

    #[test]
    fn fallback_activity_does_not_depend_on_detail_order() {
        let spec = spec();
        let connection = database(false);
        populate(&connection);
        connection.execute_batch(
        "INSERT INTO parts(run,model,task,first_seen,last_seen,prompt,completion,read_cache,write_cache) VALUES('synthetic-run','late-model','auxiliary-task',110,200,5,1,0,0);
         INSERT INTO parts(run,model,task,first_seen,last_seen,prompt,completion,read_cache,write_cache) VALUES('synthetic-run','unknown-time-model','auxiliary-task',110,NULL,5,1,0,0);",
    ).unwrap();
        let mut record = records(&connection, &spec).remove(0);
        let first = decode_record(&spec, &record).unwrap();
        record["details"].as_array_mut().unwrap().reverse();
        let second = decode_record(&spec, &record).unwrap();
        let fallback = |session: &UsageSession| {
            session
                .details
                .iter()
                .find(|detail| detail.model.as_deref() == Some("unknown-time-model"))
                .unwrap()
                .last_seen
        };
        assert_eq!(fallback(&first), 150.0);
        assert_eq!(fallback(&second), 150.0);
        assert_eq!(first.last_activity_at, second.last_activity_at);
        assert!(
            first
                .details
                .iter()
                .find(|detail| detail.model.as_deref() == Some("unknown-time-model"))
                .unwrap()
                .time_inferred
        );
    }

    #[test]
    fn model_absence_uses_the_source_declaration_not_a_global_name_guess() {
        let spec = spec();
        let connection = database(false);
        populate(&connection);
        connection
            .execute_batch(
                "UPDATE runs SET model='not-reported-model';
             UPDATE parts SET model='unknown';",
            )
            .unwrap();
        let result = decode_record(&spec, &records(&connection, &spec)[0]).unwrap();
        assert_eq!(result.model, None);
        assert_eq!(result.details[0].model.as_deref(), Some("unknown"));
    }

    #[test]
    fn detail_counters_need_a_stable_declared_database_key() {
        let spec = spec();
        let mut schema = capture(&database(false), &spec);
        for column in schema.get_mut("details").unwrap() {
            column.insert("pk".to_owned(), json!(0));
        }
        assert_eq!(
            data_plan(&spec, &schema),
            Err(UsageReadFailure::UnsupportedSchema)
        );
    }

    #[test]
    fn decoded_counter_keys_are_stable_opaque_and_unique() {
        let spec = spec();
        let connection = database(false);
        populate(&connection);
        let mut record = records(&connection, &spec).remove(0);
        record["details"][0]["identity"] = json!(["synthetic-private-billing-route"]);
        let first = decode_record(&spec, &record).unwrap();
        let repeated = decode_record(&spec, &record).unwrap();
        assert_eq!(first.details[0].key, repeated.details[0].key);
        assert!(first.details[0].key.starts_with("detail:"));
        assert!(!serde_json::to_string(&first)
            .unwrap()
            .contains("synthetic-private-billing-route"));
        record["details"][0]["identity"] = json!(["another-synthetic-route"]);
        assert_ne!(
            first.details[0].key,
            decode_record(&spec, &record).unwrap().details[0].key
        );
        let duplicate = record["details"][0].clone();
        record["details"].as_array_mut().unwrap().push(duplicate);
        assert_eq!(
            decode_record(&spec, &record),
            Err(UsageReadFailure::InvalidRecord)
        );
    }

    #[test]
    fn request_counts_are_declared_values_not_row_counts() {
        let mut spec = spec();
        spec.sessions.requests = Some("calls".to_owned());
        spec.details.requests = Some("calls".to_owned());
        let connection = database(false);
        populate(&connection);
        connection
            .execute_batch(
                "ALTER TABLE runs ADD COLUMN calls INTEGER;
         ALTER TABLE parts ADD COLUMN calls INTEGER;
         UPDATE runs SET calls=4;
         UPDATE parts SET calls=1;",
            )
            .unwrap();
        let decoded = decode_record(&spec, &records(&connection, &spec)[0]).unwrap();
        assert_eq!(decoded.requests, Some(4));
        assert_eq!(decoded.details[0].requests, Some(1));
        connection
            .execute("UPDATE runs SET calls=NULL", [])
            .unwrap();
        assert_eq!(
            decode_record(&spec, &records(&connection, &spec)[0])
                .unwrap()
                .requests,
            None
        );
        connection.execute("UPDATE runs SET calls=-1", []).unwrap();
        assert_eq!(
            decode_record(&spec, &records(&connection, &spec)[0]),
            Err(UsageReadFailure::InvalidRecord)
        );
    }

    #[test]
    fn a_request_counter_needs_matching_coverage_on_both_tables() {
        let mut spec = spec();
        spec.sessions.requests = Some("calls".to_owned());
        assert_eq!(
            schema_plan(&spec),
            Err(UsageReadFailure::InvalidDeclaration)
        );
    }
}
