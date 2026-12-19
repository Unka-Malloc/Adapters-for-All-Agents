//! Typed adapter failures.
//!
//! Every failure carries a stable machine-readable `code` and the pipeline
//! `stage` that produced it. `retryable` marks failures that may succeed on a
//! fresh attempt; `uncertain_effect` marks failures where the agent may have
//! already observed the request (a prompt dispatch that lost its response is
//! uncertain — retrying could re-bill or duplicate work).
//!
//! Refusals additionally carry a [`FailureClass`] and, when the provider
//! printed one, a `Retry-After` delay in milliseconds. Hosts consume those
//! through the `failureClass` / `retryAfterMs` fields of `a4aa.v1` error
//! data, so recovery policy never depends on vendor wording.

use std::fmt;

/// The structured reason a provider or agent refused a turn.
///
/// This is the stable cross-vendor vocabulary behind the `failureClass`
/// field of `a4aa.v1` error data: a host picks a recovery policy (fail
/// over, refresh credentials, wait for the advertised retry window)
/// without matching the vendor's message text.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub enum FailureClass {
    /// The account or plan has no quota left (usage, spend or billing cap).
    QuotaExhausted,
    /// A short-term request limit is in force (HTTP 429, throttling).
    RateLimited,
    /// The model or service is overloaded or unavailable (HTTP 503/529).
    ModelOverloaded,
    /// Credentials are missing, invalid or expired (HTTP 401).
    AuthExpired,
}

impl FailureClass {
    /// The wire spelling used by `a4aa.v1` error data.
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::QuotaExhausted => "quota_exhausted",
            Self::RateLimited => "rate_limited",
            Self::ModelOverloaded => "model_overloaded",
            Self::AuthExpired => "auth_expired",
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct AdapterError {
    pub code: &'static str,
    pub stage: &'static str,
    pub retryable: bool,
    pub uncertain_effect: bool,
    pub detail: Option<String>,
    /// Structured refusal class, when the failure is a provider refusal.
    pub failure_class: Option<FailureClass>,
    /// Delay the provider asked the caller to wait, in milliseconds.
    pub retry_after_ms: Option<u64>,
}

impl AdapterError {
    pub const fn permanent(code: &'static str, stage: &'static str) -> Self {
        Self {
            code,
            stage,
            retryable: false,
            uncertain_effect: false,
            detail: None,
            failure_class: None,
            retry_after_ms: None,
        }
    }

    pub const fn retryable(code: &'static str, stage: &'static str) -> Self {
        Self {
            code,
            stage,
            retryable: true,
            uncertain_effect: false,
            detail: None,
            failure_class: None,
            retry_after_ms: None,
        }
    }

    pub const fn uncertain(code: &'static str, stage: &'static str) -> Self {
        Self {
            code,
            stage,
            retryable: true,
            uncertain_effect: true,
            detail: None,
            failure_class: None,
            retry_after_ms: None,
        }
    }

    pub fn with_detail(mut self, detail: impl Into<String>) -> Self {
        self.detail = Some(detail.into());
        self
    }

    /// Attach the structured refusal class a host maps to a recovery policy.
    pub fn with_failure_class(mut self, failure_class: FailureClass) -> Self {
        self.failure_class = Some(failure_class);
        self
    }

    /// Attach how long the provider asked the caller to wait before retrying.
    pub fn with_retry_after_ms(mut self, retry_after_ms: u64) -> Self {
        self.retry_after_ms = Some(retry_after_ms);
        self
    }

    /// Classify `text` and attach the resulting refusal class and retry
    /// delay. Text naming no refusal leaves the error unchanged.
    pub fn with_refusal(mut self, text: &str) -> Self {
        if let Some((failure_class, retry_after_ms)) = classify_refusal(text) {
            self.failure_class = Some(failure_class);
            self.retry_after_ms = retry_after_ms;
        }
        self
    }

    pub(crate) fn io(code: &'static str, stage: &'static str, error: std::io::Error) -> Self {
        let kind = error.kind();
        let mut failure = match kind {
            std::io::ErrorKind::NotFound => Self::permanent(code, stage),
            std::io::ErrorKind::PermissionDenied => Self::permanent(code, stage),
            std::io::ErrorKind::TimedOut => Self::retryable(code, stage),
            _ => Self::uncertain(code, stage),
        };
        failure.detail = Some(error.to_string());
        failure
    }
}

impl fmt::Display for AdapterError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.detail {
            Some(detail) => write!(formatter, "{} [{}]: {}", self.code, self.stage, detail),
            None => write!(formatter, "{} [{}]", self.code, self.stage),
        }
    }
}

impl std::error::Error for AdapterError {}

/// Classify provider, CLI or protocol error text into the four structured
/// refusal classes, extracting a printed `Retry-After` delay when present.
///
/// A refusal is failover-eligible but not a proven non-effect — text
/// matching cannot tell whether billable work ran before the refusal
/// surfaced — so callers still map it with `AdapterError::uncertain` when
/// output may have been produced. The needles match the wording vendors
/// actually print. Status codes are matched as whole digit groups, so a
/// longer request count cannot masquerade as an HTTP status.
pub fn classify_refusal(text: &str) -> Option<(FailureClass, Option<u64>)> {
    let text = text.to_lowercase();
    let failure_class = if has_any(&text, QUOTA_NEEDLES) {
        FailureClass::QuotaExhausted
    } else if has_any(&text, RATE_LIMIT_NEEDLES) || has_status_token(&text, "429") {
        FailureClass::RateLimited
    } else if has_any(&text, MODEL_OVERLOADED_NEEDLES)
        || has_status_token(&text, "503")
        || has_status_token(&text, "529")
    {
        FailureClass::ModelOverloaded
    } else if has_any(&text, AUTH_EXPIRED_NEEDLES) || has_status_token(&text, "401") {
        FailureClass::AuthExpired
    } else {
        return None;
    };
    Some((failure_class, retry_after_ms(&text)))
}

/// Build the typed failure a lane reports for a classified refusal.
///
/// Every lane maps provider refusals through this one function, so a
/// refusal can never reach a host without its [`FailureClass`] and the
/// provider's printed `Retry-After` delay. `capacity_code` names quota,
/// rate-limit and model-overload refusals; `auth_code` names credential
/// refusals.
///
/// `served` carries the turn's own evidence: an explicit refusal arriving
/// before any output is an admission rejection — nothing ran, so custody
/// may replay the request on the next candidate. A refusal after streamed
/// work cannot prove nothing billable ran, so it stays uncertain-effect.
/// Returns `None` when the text names no structured refusal.
pub(crate) fn refusal_failure(
    text: &str,
    stage: &'static str,
    capacity_code: &'static str,
    auth_code: &'static str,
    served: bool,
) -> Option<AdapterError> {
    let (failure_class, retry_after_ms) = classify_refusal(text)?;
    let code = match failure_class {
        FailureClass::AuthExpired => auth_code,
        _ => capacity_code,
    };
    let mut failure = if served {
        AdapterError::uncertain(code, stage)
    } else {
        AdapterError::retryable(code, stage)
    };
    failure.failure_class = Some(failure_class);
    failure.retry_after_ms = retry_after_ms;
    Some(failure)
}

/// Whether agent output or a protocol error names a quota, capacity or
/// model-availability refusal. A refusal is failover-eligible but not a
/// proven non-effect — text matching cannot tell whether billable work
/// ran before the refusal surfaced — so callers map it with
/// `AdapterError::uncertain`, never as a certain replay. Equivalent to a
/// [`classify_refusal`] match outside [`FailureClass::AuthExpired`], which
/// keeps the historical quota/capacity matcher semantics.
pub(crate) fn quota_or_capacity_refusal(text: &str) -> bool {
    matches!(
        classify_refusal(text),
        Some((
            FailureClass::QuotaExhausted
                | FailureClass::RateLimited
                | FailureClass::ModelOverloaded,
            _
        ))
    )
}

/// Quota, usage and billing exhaustions: the account has no allowance
/// left rather than a transient per-request limit.
const QUOTA_NEEDLES: &[&str] = &[
    "insufficient_quota",
    "insufficient quota",
    "quota",
    "usage limit",
    "usage_limit",
    "spend limit",
    "spend_limit",
    "resource_exhausted",
    "resource exhausted",
    "billing",
    "credit balance",
    "out of credits",
    "credits exhausted",
    "payment required",
];

/// Short-term request limits: the same request may succeed later.
const RATE_LIMIT_NEEDLES: &[&str] = &[
    "rate limit",
    "rate_limit",
    "ratelimit",
    "rate-limit",
    "too many requests",
    "too_many_requests",
    "throttl",
    "slow down",
];

/// Model or service availability failures.
const MODEL_OVERLOADED_NEEDLES: &[&str] = &[
    "overloaded",
    "at capacity",
    "capacity exceeded",
    "capacity exhausted",
    "capacity_exceeded",
    "capacity_exhausted",
    "model unavailable",
    "model_unavailable",
    "model not found",
    "model_not_found",
    "model-not-found",
    "no such model",
    "model does not exist",
    "unsupported model",
    "service unavailable",
    "temporarily unavailable",
    "server busy",
];

/// Missing, invalid or expired credentials.
const AUTH_EXPIRED_NEEDLES: &[&str] = &[
    "unauthorized",
    "unauthorised",
    "invalid api key",
    "invalid_api_key",
    "invalid api-key",
    "invalid-api-key",
    "api key invalid",
    "api key expired",
    "invalid token",
    "invalid_token",
    "authentication failed",
    "authentication_failed",
    "authentication required",
    "auth failed",
    "auth_failed",
    "auth required",
    "token expired",
    "token_expired",
    "expired token",
    "auth expired",
    "auth_expired",
    "key has expired",
    "token has expired",
    "not authenticated",
    "unauthenticated",
    "login required",
    "not logged in",
];

fn has_any(text: &str, needles: &[&str]) -> bool {
    needles.iter().any(|needle| text.contains(needle))
}

/// Match an HTTP status as a whole token. Substring matching would treat a
/// token count or a byte offset containing `429` as a rate-limit status.
fn has_status_token(text: &str, status: &str) -> bool {
    text.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| token == status)
}

/// Markers that introduce a retry delay, ordered so millisecond forms win
/// over their second-denominated prefixes (`retry-after-ms` before
/// `retry-after`). The value is the default multiplier when the text prints
/// no unit: millisecond markers default to milliseconds, every other marker
/// to seconds (the HTTP `Retry-After` contract).
const RETRY_AFTER_MARKERS: &[(&str, u64)] = &[
    ("retry-after-ms", 1),
    ("retry-after_ms", 1),
    ("retry_after_ms", 1),
    ("retryafterms", 1),
    ("retry after ms", 1),
    ("retry-after", 1_000),
    ("retry_after", 1_000),
    ("retryafter", 1_000),
    ("retry after", 1_000),
    ("retry in", 1_000),
    ("try again in", 1_000),
];

/// Extract a `Retry-After` delay as milliseconds. Supports the header form
/// (`retry-after: 30`), explicit millisecond fields (`retry_after_ms:
/// 2500`), prose (`retry after 1.5 seconds`, `try again in 20s`) and
/// minute/hour units.
fn retry_after_ms(text: &str) -> Option<u64> {
    for &(marker, default_multiplier) in RETRY_AFTER_MARKERS {
        if let Some((amount, unit)) = amount_after(text, marker) {
            let multiplier = unit_multiplier(unit).unwrap_or(default_multiplier);
            let millis = amount * multiplier as f64;
            if millis.is_finite() && millis >= 0.0 {
                return Some(millis.round() as u64);
            }
        }
    }
    None
}

/// The number and trailing unit directly after `marker`. At most twelve
/// characters of separators may sit between the marker and the numeral, so
/// an unrelated number later in the sentence is not read as a delay.
fn amount_after<'a>(text: &'a str, marker: &str) -> Option<(f64, &'a str)> {
    for (position, _) in text.match_indices(marker) {
        let rest = &text[position + marker.len()..];
        let Some(digits) = rest.find(|c: char| c.is_ascii_digit()) else {
            continue;
        };
        if digits > 12
            || !rest[..digits]
                .chars()
                .all(|c| c.is_whitespace() || matches!(c, ':' | '=' | '-' | '"' | '\'' | ','))
        {
            continue;
        }
        let tail = &rest[digits..];
        let mut end = 0;
        let mut dot = false;
        for (index, c) in tail.char_indices() {
            if c.is_ascii_digit() {
                end = index + 1;
            } else if c == '.' && !dot {
                dot = true;
                end = index + 1;
            } else {
                break;
            }
        }
        let Ok(amount) = tail[..end].parse::<f64>() else {
            continue;
        };
        return Some((amount, &tail[end..]));
    }
    None
}

fn unit_multiplier(unit: &str) -> Option<u64> {
    let unit = unit.trim_start_matches(|c: char| c.is_whitespace() || c == '"' || c == '\'');
    if unit.starts_with("ms") || unit.starts_with("msec") || unit.starts_with("millisecond") {
        Some(1)
    } else if unit.starts_with('m') {
        Some(60_000)
    } else if unit.starts_with('h') {
        Some(3_600_000)
    } else if unit.starts_with('s') {
        Some(1_000)
    } else {
        None
    }
}

/// Whether agent output or a protocol error names a missing or stale
/// session binding — the durable id the host resumed against no longer
/// exists in the agent's session store. A stale binding is a definitive
/// non-effect: nothing ran, and the remedy is a fresh open rather than
/// another candidate, so callers map it with `AdapterError::permanent`.
/// The needles match the refusal text vendors actually print for unknown
/// or expired session ids.
pub(crate) fn session_not_found_refusal(text: &str) -> bool {
    let text = text.to_lowercase();
    [
        "session not found",
        "session_not_found",
        "no such session",
        "unknown session",
        "unknown_session",
        "session does not exist",
        "stale session",
        "session expired",
        "thread not found",
        "conversation not found",
        "trajectory not found",
    ]
    .iter()
    .any(|needle| text.contains(needle))
}

pub type Result<T> = std::result::Result<T, AdapterError>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_refusal_class_has_its_wire_spelling() {
        assert_eq!(FailureClass::QuotaExhausted.as_str(), "quota_exhausted");
        assert_eq!(FailureClass::RateLimited.as_str(), "rate_limited");
        assert_eq!(FailureClass::ModelOverloaded.as_str(), "model_overloaded");
        assert_eq!(FailureClass::AuthExpired.as_str(), "auth_expired");
    }

    #[test]
    fn quota_wording_classifies_as_quota_exhausted() {
        for text in [
            "insufficient_quota",
            "You exceeded your current quota, please check your plan and billing details.",
            "Free usage limit reached.",
            "Monthly spend limit reached.",
            "RESOURCE_EXHAUSTED",
            "credit balance is too low",
        ] {
            assert_eq!(
                classify_refusal(text).map(|(class, _)| class),
                Some(FailureClass::QuotaExhausted),
                "{text}"
            );
        }
    }

    #[test]
    fn rate_limit_wording_classifies_as_rate_limited() {
        for text in [
            "Rate limit exceeded",
            "ratelimit error",
            "429 Too Many Requests",
            "too many requests",
            "too_many_requests",
            "request throttled",
        ] {
            assert_eq!(
                classify_refusal(text).map(|(class, _)| class),
                Some(FailureClass::RateLimited),
                "{text}"
            );
        }
    }

    #[test]
    fn model_overload_wording_classifies_as_model_overloaded() {
        for text in [
            "model overloaded",
            "The model is at capacity",
            "capacity exhausted",
            "capacity_exhausted",
            "model unavailable",
            "model_unavailable",
            "model not found",
            "HTTP 503 Service Unavailable",
            "529 overloaded",
        ] {
            assert_eq!(
                classify_refusal(text).map(|(class, _)| class),
                Some(FailureClass::ModelOverloaded),
                "{text}"
            );
        }
    }

    #[test]
    fn auth_wording_classifies_as_auth_expired() {
        for text in [
            "401 Unauthorized",
            "invalid api key",
            "invalid_api_key",
            "invalid-api-key",
            "authentication failed",
            "token expired",
            "auth expired",
            "This API key has expired.",
        ] {
            assert_eq!(
                classify_refusal(text).map(|(class, _)| class),
                Some(FailureClass::AuthExpired),
                "{text}"
            );
        }
    }

    #[test]
    fn unclassified_text_is_not_a_refusal() {
        assert_eq!(classify_refusal("the agent answered normally"), None);
        assert_eq!(classify_refusal(""), None);
        // A digit sequence containing 429 is not an HTTP status.
        assert_eq!(classify_refusal("processed 4291 tokens"), None);
        assert_eq!(classify_refusal("session not found"), None);
    }

    #[test]
    fn quota_precedes_a_shared_status_code() {
        assert_eq!(
            classify_refusal("insufficient_quota (HTTP 429)"),
            Some((FailureClass::QuotaExhausted, None))
        );
    }

    #[test]
    fn retry_after_seconds_and_milliseconds_are_extracted() {
        assert_eq!(
            classify_refusal("429 Too Many Requests; retry-after: 30"),
            Some((FailureClass::RateLimited, Some(30_000)))
        );
        assert_eq!(
            classify_refusal("Rate limit exceeded. Please retry after 1.5 seconds."),
            Some((FailureClass::RateLimited, Some(1_500)))
        );
        assert_eq!(
            classify_refusal("rate limit reached, retry_after_ms=2500"),
            Some((FailureClass::RateLimited, Some(2_500)))
        );
        assert_eq!(
            classify_refusal("rate limit reached; retry after 1500ms"),
            Some((FailureClass::RateLimited, Some(1_500)))
        );
        assert_eq!(
            classify_refusal("rate limit reached; try again in 20s"),
            Some((FailureClass::RateLimited, Some(20_000)))
        );
        assert_eq!(
            classify_refusal("rate limit reached"),
            Some((FailureClass::RateLimited, None))
        );
    }

    #[test]
    fn constructors_default_the_structured_fields_to_none() {
        for error in [
            AdapterError::permanent("x", "stage"),
            AdapterError::retryable("x", "stage"),
            AdapterError::uncertain("x", "stage"),
        ] {
            assert_eq!(error.failure_class, None);
            assert_eq!(error.retry_after_ms, None);
        }
    }

    #[test]
    fn builders_attach_the_class_and_delay_without_touching_the_rest() {
        let error = AdapterError::retryable("agent_quota_exhausted", "session/prompt")
            .with_detail("quota exhausted")
            .with_failure_class(FailureClass::QuotaExhausted)
            .with_retry_after_ms(12_000);
        assert_eq!(error.failure_class, Some(FailureClass::QuotaExhausted));
        assert_eq!(error.retry_after_ms, Some(12_000));
        assert!(error.retryable);
        assert_eq!(error.detail.as_deref(), Some("quota exhausted"));
    }

    #[test]
    fn with_refusal_classifies_and_parses_the_delay() {
        let error = AdapterError::retryable("agent_quota_exhausted", "session/prompt")
            .with_refusal("Rate limit reached; retry after 7 seconds");
        assert_eq!(error.failure_class, Some(FailureClass::RateLimited));
        assert_eq!(error.retry_after_ms, Some(7_000));

        let untouched = AdapterError::permanent("agent_protocol_failed", "session/prompt")
            .with_refusal("unclassified protocol failure");
        assert_eq!(untouched.failure_class, None);
        assert_eq!(untouched.retry_after_ms, None);
    }

    #[test]
    fn refusal_failure_attaches_class_and_delay_every_time() {
        let error = refusal_failure(
            "429 Too Many Requests; retry-after: 30",
            "lane/turn",
            "lane_capacity",
            "lane_auth",
            false,
        )
        .expect("rate limit is a refusal");
        assert_eq!(error.code, "lane_capacity");
        assert_eq!(error.failure_class, Some(FailureClass::RateLimited));
        assert_eq!(error.retry_after_ms, Some(30_000));
        assert!(error.retryable);
        assert!(!error.uncertain_effect);

        let served = refusal_failure(
            "quota exceeded",
            "lane/turn",
            "lane_capacity",
            "lane_auth",
            true,
        )
        .expect("quota is a refusal");
        assert_eq!(served.code, "lane_capacity");
        assert_eq!(served.failure_class, Some(FailureClass::QuotaExhausted));
        assert!(served.retryable);
        assert!(served.uncertain_effect);

        let auth = refusal_failure(
            "invalid api key",
            "lane/turn",
            "lane_capacity",
            "lane_auth",
            false,
        )
        .expect("auth failure is a refusal");
        assert_eq!(auth.code, "lane_auth");
        assert_eq!(auth.failure_class, Some(FailureClass::AuthExpired));

        assert_eq!(
            refusal_failure(
                "the agent answered normally",
                "lane/turn",
                "lane_capacity",
                "lane_auth",
                false,
            ),
            None
        );
    }

    #[test]
    fn quota_or_capacity_refusal_keeps_its_existing_meaning() {
        assert!(quota_or_capacity_refusal("insufficient_quota"));
        assert!(quota_or_capacity_refusal("429 Too Many Requests"));
        assert!(quota_or_capacity_refusal("503 Service Unavailable"));
        assert!(!quota_or_capacity_refusal("401 Unauthorized"));
        assert!(!quota_or_capacity_refusal("session not found"));
    }
}
