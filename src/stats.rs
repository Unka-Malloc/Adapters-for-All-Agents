//! Native usage and statistics declarations owned by the agent adapters.
//!
//! This module is deliberately one-way: A4AA publishes where an external
//! agent reports counters and how those raw records are shaped. Analytics
//! consumers (including Metera) read those declarations; A4AA depends on no
//! analytics crate. A missing counter is absent data, never a zero invented
//! by the adapter.

use serde::{Deserialize, Serialize};
use serde_json::Value;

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
}

impl From<ReportedTokens> for TokenUsage {
    fn from(tokens: ReportedTokens) -> Self {
        Self {
            input: tokens.input,
            cached_input: tokens.cache_read,
            cached_write: tokens.cache_write,
            output: tokens.output,
            thought: None,
            total: None,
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

/// Structured declaration of a SQLite-native usage store. This is schema
/// knowledge only: A4AA does not open the database or aggregate charges.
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

#[cfg(test)]
mod tests {
    use super::*;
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
}
