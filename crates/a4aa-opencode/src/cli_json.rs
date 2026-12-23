//! OpenCode v2 (`opencode run --format json`) NDJSON turn reducer and launch argv.
//!
//! OpenCode v2 replaced the unauthenticated v1 loopback `/global/health` serve
//! surface with an authenticated v2 server and a first-class `opencode run
//! --format json` NDJSON execution lane. This module encapsulates v2 version
//! recognition, CLI flag construction, and NDJSON frame reduction (`text`,
//! `error`, `step_finish`).

use serde_json::{json, Value};

/// Whether `--version` identifies a CLI with the NDJSON execution lane.
pub fn supports_ndjson_run(stdout: &str) -> bool {
    let trimmed = stdout.trim();
    crate::contract::NDJSON_VERSION_PREFIXES
        .iter()
        .any(|prefix| trimmed.starts_with(prefix))
}

/// Whether turn parameters request autonomous (`--auto`) execution in OpenCode v2.
pub fn is_automatic_permission(allow_all: bool, permission_mode: Option<&str>) -> bool {
    allow_all
        || matches!(
            permission_mode,
            Some("auto" | "autonomous" | "bypass" | "workspace-write")
        )
}

/// Build the argv passed to `opencode` for a v2 NDJSON turn.
pub fn build_run_args(
    allow_all: bool,
    model: Option<&str>,
    prior_session_id: Option<&str>,
) -> Vec<String> {
    let mut args = vec!["run".to_owned(), "--format".to_owned(), "json".to_owned()];
    if allow_all {
        args.push("--auto".to_owned());
    }
    if let Some(m) = model.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-m".to_owned());
        args.push(m.to_owned());
    }
    if let Some(sid) = prior_session_id.map(str::trim).filter(|s| !s.is_empty()) {
        args.push("-s".to_owned());
        args.push(sid.to_owned());
    }
    args
}

/// Static capability facts reported by OpenCode v2 (`opencode run --format json`).
pub fn capability_probe_document() -> Value {
    json!({
        "available": true,
        "supported": true,
        "protocolVersion": 2,
        "newSession": true,
        "loadSession": true,
        "resumeSession": true,
        "closeSession": false,
        "listSessions": false,
        "deleteSession": false,
        "imagePrompts": false,
        "audioPrompts": false,
        "embeddedContext": true,
        "structuredStream": true,
        "errorCode": Value::Null,
    })
}

/// Stateful NDJSON turn reducer for `opencode run --format json`.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct CliJsonTurn {
    pub session: String,
    pub output: String,
    pub error_message: Option<String>,
    pub raw_error_detail: Option<String>,
    pub category: Option<String>,
    pub retryable: Option<bool>,
    pub retry_after_ms: Option<u64>,
    pub http_status: Option<i32>,
    pub failed: bool,
    pub done: bool,
}

impl CliJsonTurn {
    /// Start a reducer pre-seeded with `prior_session_id` (if resuming).
    pub fn new(prior_session_id: &str) -> Self {
        Self {
            session: prior_session_id.trim().to_owned(),
            ..Self::default()
        }
    }

    /// Consume one parsed NDJSON frame and return any newly streamed assistant text chunk.
    pub fn consume<'a>(&mut self, frame: &'a Value) -> Option<&'a str> {
        if let Some(session) = frame
            .get("sessionID")
            .or_else(|| frame.get("sessionId"))
            .and_then(Value::as_str)
            .filter(|s| {
                !s.is_empty()
                    && s.len() <= 256
                    && s.bytes().all(|b| {
                        b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.')
                    })
            })
        {
            self.session = session.to_owned();
        }
        match frame["type"].as_str() {
            Some("text") => {
                let chunk = frame["part"]["text"].as_str()?;
                self.output.push_str(chunk);
                return Some(chunk);
            }
            Some("error") => {
                self.failed = true;
                let error = &frame["error"];
                let status = error
                    .get("status")
                    .or_else(|| error.pointer("/data/statusCode"));
                self.http_status = status
                    .and_then(|v| {
                        v.as_i64()
                            .and_then(|s| i32::try_from(s).ok())
                            .or_else(|| v.as_str()?.parse().ok())
                    })
                    .filter(|s| (100..=599).contains(s));
                let category = error["type"]
                    .as_str()
                    .or_else(|| error["name"].as_str())
                    .filter(|name| {
                        name.len() <= 48
                            && name.split('.').all(|part| {
                                !part.is_empty()
                                    && part.len() <= 24
                                    && part.bytes().all(|b| b.is_ascii_alphabetic() || b == b'_')
                            })
                    })
                    .unwrap_or("OpenCode");
                self.category = Some(category.to_owned());
                self.retryable = error["isRetryable"]
                    .as_bool()
                    .or_else(|| error["data"]["isRetryable"].as_bool());
                self.retry_after_ms = error["retryAfterMs"]
                    .as_u64()
                    .or_else(|| error["data"]["retryAfterMs"].as_u64());
                self.raw_error_detail = error["message"]
                    .as_str()
                    .or_else(|| error["data"]["message"].as_str())
                    .map(str::to_owned);
                let status_suffix = self
                    .http_status
                    .map(|s| format!(" ({s})"))
                    .unwrap_or_default();
                let summary = self
                    .raw_error_detail
                    .as_deref()
                    .and_then(first_sentence_summary)
                    .unwrap_or(match self.http_status {
                        Some(401) => "Authentication required.",
                        Some(403) => "Access denied.",
                        Some(429) => "Rate limit exceeded.",
                        _ => "Turn failed.",
                    });
                self.error_message = Some(format!("{category}{status_suffix}: {summary}"));
            }
            Some("step_finish") => match frame["part"]["reason"].as_str() {
                Some("tool-calls") | None => {}
                Some("stop") => self.done = true,
                _ => self.failed = true,
            },
            _ => {}
        }
        None
    }
}

/// Extract a bounded single-sentence summary from a diagnostic message without
/// leaking multi-sentence private error payloads.
pub fn first_sentence_summary(raw: &str) -> Option<&str> {
    let line = raw.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut end = line.len().min(160);
    while !line.is_char_boundary(end) {
        end -= 1;
    }
    let slice = &line[..end];
    if let Some(dot) = slice.find(". ") {
        return Some(&slice[..=dot]);
    }
    Some(slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ndjson_keeps_text_across_tool_steps_and_classifies_http_errors() {
        assert!(supports_ndjson_run("opencode v2.1.0\n"));
        assert!(supports_ndjson_run("2.1.0\n"));
        assert!(!supports_ndjson_run("opencode v1.4.2\n"));
        assert!(!supports_ndjson_run("20.1.0"));
        let mut turn = CliJsonTurn::default();
        assert_eq!(
            turn.consume(&json!({"type":"text","sessionID":"sess-a","part":{"text":"one "}})),
            Some("one ")
        );
        assert_eq!(
            turn.consume(&json!({"type":"step_finish","part":{"reason":"tool-calls"}})),
            None
        );
        assert_eq!(
            turn.consume(&json!({"type":"text","part":{"text":"two"}})),
            Some("two")
        );
        turn.consume(&json!({"type":"step_finish","part":{"reason":"stop"}}));
        assert!(turn.done && !turn.failed);
        assert_eq!(turn.session, "sess-a");
        assert_eq!(turn.output, "one two");

        let mut err_turn = CliJsonTurn::default();
        err_turn.consume(&json!({
            "type":"error",
            "error":{
                "name":"RateLimit",
                "data":{
                    "message":"Rate limited. Additional private details",
                    "statusCode":429,
                    "retryAfterMs":123,
                    "isRetryable":true
                }
            }
        }));
        assert!(err_turn.failed);
        assert_eq!(err_turn.http_status, Some(429));
        assert_eq!(err_turn.retry_after_ms, Some(123));
        assert_eq!(err_turn.retryable, Some(true));
        assert_eq!(
            err_turn.error_message.as_deref(),
            Some("RateLimit (429): Rate limited.")
        );
    }
}
