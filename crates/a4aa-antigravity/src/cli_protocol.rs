//! Pure Antigravity CLI PTY + Stop-hook wire protocol reducer.
//!
//! Antigravity's interactive/print CLI delivers turn facts across three pure
//! surfaces rather than a single line-oriented JSON stream:
//!
//! 1. **Stop-hook receipt** — JSON payload carrying `conversationId` (or an
//!    accepted alias), parsed by [`parse_hook_receipt`].
//! 2. **PTY stdout lane** — [`PtyOutputParser`] strips ANSI CSI/OSC/DCS
//!    control sequences incrementally without corrupting multi-byte UTF-8.
//! 3. **Terminal classification** — [`classify_terminal`] combines the
//!    requested session, receipt session, stripped output, timeout, and exit
//!    status into [`TerminalSuccess`] (with normalized [`WireStep`]
//!    transitions) or [`ProtocolFailure`].

use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use serde_json::Value;
use std::fmt;
use std::path::Path;

/// Wire framing identifier for Antigravity's PTY + Stop-hook channel.
pub const FRAMING: &str = "pty-ansi-hook";

/// Failure code emitted when the Antigravity CLI requires Google sign-in.
pub const AUTH_REQUIRED_CODE: &str = "antigravity_auth_required";

/// Default permission mode flag passed for headless non-interactive turns.
pub const DANGEROUS_SKIP_MODE: &str = "dangerously-skip-permissions";

/// Prompt passed during explicit user-consented CLI authorization.
pub const AUTHORIZE_PROMPT: &str = "Confirm the Antigravity sign-in by replying with exactly: OK";

/// Argv passed to `agy` when running explicit user-consented OAuth sign-in.
pub const AUTHORIZE_ARGS: &[&str] = &[
    "--print=Confirm the Antigravity sign-in by replying with exactly: OK",
    "--dangerously-skip-permissions",
];

const MIN_SESSION_ID_LEN: usize = 8;
const MAX_SESSION_ID_LEN: usize = 128;

/// Check whether `raw` is an admissible Antigravity conversation identifier.
pub fn valid_session_id(raw: &str) -> bool {
    let len = raw.len();
    (MIN_SESSION_ID_LEN..=MAX_SESSION_ID_LEN).contains(&len)
        && raw
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-'))
}

/// Recover the native conversation identifier from a Stop-hook receipt JSON
/// payload.
pub fn parse_hook_receipt(payload: &str) -> Option<String> {
    let envelope: Value = serde_json::from_str(payload).ok()?;
    let wrapped = envelope
        .get("hookPayload")
        .and_then(Value::as_str)
        .and_then(|raw| serde_json::from_str::<Value>(raw).ok());
    let resolved = [
        conversation_identifier(&envelope),
        wrapped.as_ref().and_then(conversation_identifier),
        envelope
            .get("environmentConversationId")
            .and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .find(|value| valid_session_id(value))
    .map(str::to_owned);
    resolved
}

fn conversation_identifier(value: &Value) -> Option<&str> {
    [
        "conversationId",
        "conversation_id",
        "sessionId",
        "session_id",
    ]
    .into_iter()
    .find_map(|key| value.get(key).and_then(Value::as_str))
}

/// Incremental ANSI escape-sequence stripper.
struct AnsiStripper {
    state: StripState,
    out: Vec<u8>,
    flushed: usize,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum StripState {
    Ground,
    Escape,
    Csi,
    Osc,
    Dcs,
    Other,
}

impl AnsiStripper {
    fn new() -> Self {
        Self {
            state: StripState::Ground,
            out: Vec::new(),
            flushed: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) -> String {
        for &byte in bytes {
            self.step(byte);
        }
        let cut = self.utf8_cut();
        let text = String::from_utf8_lossy(&self.out[self.flushed..cut]).into_owned();
        self.flushed = cut;
        text
    }

    fn finish(&mut self) -> String {
        self.state = StripState::Ground;
        let text = String::from_utf8_lossy(&self.out[self.flushed..]).into_owned();
        self.flushed = self.out.len();
        text
    }

    fn step(&mut self, byte: u8) {
        match self.state {
            StripState::Ground => match byte {
                0x1B => self.state = StripState::Escape,
                0x0D => {} // drop CR
                _ => self.out.push(byte),
            },
            StripState::Escape => match byte {
                b'[' => self.state = StripState::Csi,
                b']' => self.state = StripState::Osc,
                b'P' | b'^' | b'_' => self.state = StripState::Dcs,
                b'\\' => self.state = StripState::Ground,
                0x20..=0x2F => self.state = StripState::Other,
                _ => self.state = StripState::Ground,
            },
            StripState::Csi => {
                if (0x40..=0x7E).contains(&byte) {
                    self.state = StripState::Ground;
                }
            }
            StripState::Osc => match byte {
                0x07 => self.state = StripState::Ground,
                0x1B => self.state = StripState::Escape,
                _ => {}
            },
            StripState::Dcs => {
                if byte == 0x1B {
                    self.state = StripState::Escape;
                }
            }
            StripState::Other => {
                if (0x30..=0x7E).contains(&byte) {
                    self.state = StripState::Ground;
                }
            }
        }
    }

    fn utf8_cut(&self) -> usize {
        let len = self.out.len();
        if len == self.flushed {
            return len;
        }
        let mut end = len;
        while end > self.flushed && (0x80..=0xBF).contains(&self.out[end - 1]) {
            end -= 1;
        }
        if end == self.flushed {
            return len;
        }
        let lead = self.out[end - 1];
        let expected = match lead {
            0x00..=0x7F => 1,
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return len,
        };
        let trailing = len - end;
        if trailing + 1 >= expected {
            len
        } else {
            end - 1
        }
    }
}

/// PTY stdout parser that strips ANSI control sequences and accumulates the
/// turn's visible output.
pub struct PtyOutputParser {
    stripper: AnsiStripper,
    output: String,
}

impl Default for PtyOutputParser {
    fn default() -> Self {
        Self::new()
    }
}

impl PtyOutputParser {
    /// Construct a fresh parser for one turn's PTY stdout stream.
    pub fn new() -> Self {
        Self {
            stripper: AnsiStripper::new(),
            output: String::new(),
        }
    }

    /// Feed one stdout byte slice and return any newly decoded visible text.
    pub fn push(&mut self, bytes: &[u8]) -> Option<String> {
        let text = self.stripper.push(bytes);
        if text.is_empty() {
            None
        } else {
            self.output.push_str(&text);
            Some(text)
        }
    }

    /// Finish the stream, returning `(trimmed_output, optional_trailing_chunk)`.
    pub fn finish(mut self) -> (String, Option<String>) {
        let tail = self.stripper.finish();
        let effect = (!tail.is_empty()).then(|| tail.clone());
        self.output.push_str(&tail);
        (self.output.trim().to_owned(), effect)
    }
}

/// Collected turn outcome facts passed to [`classify_terminal`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalFacts<'a> {
    pub requested_session: &'a str,
    pub receipt_session: Option<&'a str>,
    pub output: &'a str,
    pub timed_out: bool,
    pub exit_success: bool,
}

/// Structured failure payload produced when classifying an Antigravity CLI turn
/// or launch parameter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailurePayload {
    pub code: &'static str,
    pub message: &'static str,
    pub stage: &'static str,
    pub user_interaction_required: bool,
    pub request_method: Option<String>,
    pub session_id: String,
    pub thread_id: String,
    pub turn_id: Option<String>,
    pub turn_status: Option<String>,
}

/// Boxed structured failure produced when classifying an Antigravity CLI turn
/// or launch parameter.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProtocolFailure(Box<ProtocolFailurePayload>);

impl std::ops::Deref for ProtocolFailure {
    type Target = ProtocolFailurePayload;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for ProtocolFailure {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl ProtocolFailure {
    /// Unbox this failure into its [`ProtocolFailurePayload`].
    pub fn into_payload(self) -> ProtocolFailurePayload {
        *self.0
    }

    /// Construct a new failure with a stable code, message, and stage.
    pub fn new(code: &'static str, message: &'static str, stage: &'static str) -> Self {
        Self(Box::new(ProtocolFailurePayload {
            code,
            message,
            stage,
            user_interaction_required: false,
            request_method: None,
            session_id: String::new(),
            thread_id: String::new(),
            turn_id: None,
            turn_status: None,
        }))
    }

    /// Attach a non-empty session identifier to this failure.
    pub fn with_session(mut self, session_id: Option<&str>) -> Self {
        let Some(session_id) = session_id.map(str::trim).filter(|value| !value.is_empty()) else {
            return self;
        };
        self.session_id = session_id.to_string();
        self.thread_id = session_id.to_string();
        self
    }

    /// Mark this failure as requiring user interaction (for example OAuth sign-in).
    pub fn with_user_interaction(mut self) -> Self {
        self.user_interaction_required = true;
        self
    }

    /// Attach a terminal turn status label.
    pub fn with_turn_status(mut self, turn_status: &str) -> Self {
        self.turn_status = Some(turn_status.to_string());
        self
    }

    /// Project this failure onto normalized [`WireStep`] transitions.
    pub fn failed_transitions(&self) -> Vec<WireStep> {
        failure_transitions(self.code, self.stage, self.message)
    }
}

impl fmt::Display for ProtocolFailure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} ({}): {}", self.code, self.stage, self.message)
    }
}

impl std::error::Error for ProtocolFailure {}

/// Completed Antigravity CLI turn result.
#[derive(Clone, Debug, PartialEq)]
pub struct TerminalSuccess {
    pub session_id: String,
    pub output: String,
    pub transitions: Vec<WireStep>,
}

/// Classify a completed Antigravity CLI turn from [`TerminalFacts`].
pub fn classify_terminal(facts: TerminalFacts<'_>) -> Result<TerminalSuccess, ProtocolFailure> {
    classify_terminal_with_stderr(facts, "")
}

/// Classify a completed Antigravity CLI turn from [`TerminalFacts`] plus a
/// bounded stderr excerpt.
pub fn classify_terminal_with_stderr(
    facts: TerminalFacts<'_>,
    stderr_excerpt: &str,
) -> Result<TerminalSuccess, ProtocolFailure> {
    if facts.timed_out {
        return Err(ProtocolFailure::new(
            "antigravity_cli_timeout",
            "Antigravity CLI timed out before completing the turn.",
            "turn/execute",
        )
        .with_session(Some(facts.requested_session)));
    }
    if !facts.exit_success
        && (output_indicates_auth_required(facts.output)
            || output_indicates_auth_required(stderr_excerpt))
    {
        return Err(ProtocolFailure::new(
            AUTH_REQUIRED_CODE,
            "Antigravity requires Google account authorization before sending.",
            "session/auth",
        )
        .with_session(Some(facts.requested_session))
        .with_user_interaction());
    }
    let receipt = facts.receipt_session.unwrap_or_default();
    let native_session = if facts.requested_session.is_empty() {
        receipt
    } else {
        facts.requested_session
    };
    if !valid_session_id(native_session) {
        return Err(ProtocolFailure::new(
            "antigravity_hook_receipt_missing",
            "Antigravity hook bridge did not return a native conversation identifier.",
            "session/new",
        )
        .with_session(Some(facts.requested_session)));
    }
    if !facts.requested_session.is_empty()
        && !receipt.is_empty()
        && receipt != facts.requested_session
    {
        return Err(ProtocolFailure::new(
            "antigravity_cli_session_drift",
            "Antigravity CLI resumed a different native conversation than requested.",
            "session/resume",
        )
        .with_session(Some(facts.requested_session)));
    }
    if !facts.exit_success {
        let missing_cli_trajectory = !facts.requested_session.is_empty()
            && (is_missing_cli_trajectory(stderr_excerpt)
                || is_missing_cli_trajectory(facts.output));
        let message = if missing_cli_trajectory {
            "This conversation cannot be resumed by Antigravity CLI (Desktop-only or missing CLI trajectory). Start a new Antigravity conversation instead."
        } else {
            "Antigravity CLI exited without a successful turn."
        };
        return Err(
            ProtocolFailure::new("antigravity_cli_turn_failed", message, "turn/execute")
                .with_session(Some(native_session)),
        );
    }
    if facts.output.is_empty() {
        return Err(ProtocolFailure::new(
            "antigravity_cli_empty_output",
            "Antigravity CLI returned an empty final response.",
            "turn/execute",
        )
        .with_session(Some(native_session)));
    }
    Ok(TerminalSuccess {
        session_id: native_session.to_owned(),
        output: facts.output.to_owned(),
        transitions: completed_transitions(facts.output),
    })
}

fn is_missing_cli_trajectory(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("trajectory not found")
        || (lower.contains("conversation") && lower.contains("not found"))
}

/// Detect whether CLI stdout/stderr output indicates missing Google account
/// authorization.
pub fn output_indicates_auth_required(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    lowered.contains("please sign in") || lowered.contains("not logged into antigravity")
}

/// Classify a bounded `agy models` probe outcome into `Ok(())` or an
/// auth-required [`ProtocolFailure`].
///
/// An inconclusive non-auth failure does not block execution so the turn lane
/// can emit its own bounded failure.
pub fn classify_auth_probe(success: bool, output: &str) -> Result<(), ProtocolFailure> {
    if success || !output_indicates_auth_required(output) {
        return Ok(());
    }
    Err(ProtocolFailure::new(
        AUTH_REQUIRED_CODE,
        "Antigravity requires Google account authorization before sending.",
        "session/auth",
    )
    .with_user_interaction())
}

/// Build the argv vector for one Antigravity CLI turn.
pub fn chat_turn_args(
    prompt: &str,
    model: Option<&str>,
    resume_session: Option<&str>,
    workspace_dir: Option<&Path>,
    mode: Option<&str>,
) -> Vec<String> {
    chat_turn_args_with_options(
        prompt,
        model,
        None,
        resume_session,
        workspace_dir,
        mode,
        false,
    )
}

/// Build the argv vector for one Antigravity CLI turn including optional
/// effort and sandbox flags.
pub fn chat_turn_args_with_options(
    prompt: &str,
    model: Option<&str>,
    effort: Option<&str>,
    resume_session: Option<&str>,
    workspace_dir: Option<&Path>,
    mode: Option<&str>,
    sandbox: bool,
) -> Vec<String> {
    let permission_flag = mode
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or(DANGEROUS_SKIP_MODE);
    let mut args = vec![format!("--print={prompt}"), format!("--{permission_flag}")];
    if let Some(session) = resume_session.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(format!("--conversation={session}"));
    }
    if let Some(model) = model.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(format!("--model={model}"));
    }
    if let Some(effort) = effort.map(str::trim).filter(|s| !s.is_empty()) {
        args.push(format!("--effort={effort}"));
    }
    if sandbox {
        args.push("--sandbox".to_owned());
    }
    if let Some(dir) = workspace_dir {
        args.push(format!("--add-dir={}", dir.display()));
    }
    args
}

/// Normalized [`WireStep`] transitions for a completed Antigravity turn.
pub fn completed_transitions(output: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Processing);
    transitions.extend(reducer.advance(WireStage::Responding));
    transitions.push(WireStep::Text {
        unit_id: "antigravity:reply".to_owned(),
        text: output.to_owned(),
    });
    transitions.extend(reducer.advance(WireStage::Completed));
    transitions
}

/// Normalized [`WireStep`] transitions for a failed Antigravity turn.
pub fn failure_transitions(code: &str, stage: &str, message: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Accepted);
    if let Some(failure) = reducer.fail(code, stage, message) {
        transitions.push(failure);
    }
    transitions
}

#[cfg(test)]
mod tests {
    use super::*;

    const RECEIPT_ID: &str = "11111111-2222-3333-4444-555555555555";
    const OTHER_ID: &str = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";

    #[test]
    fn ansi_stripping_removes_csi_osc_and_preserves_utf8() {
        let mut parser = PtyOutputParser::new();
        assert_eq!(
            parser.push(b"\x1b[32mhello\x1b[0m\r\n\x1b]0;title\x07world"),
            Some("hello\nworld".to_owned())
        );
        let bytes = "héllo".as_bytes();
        let p1 = parser.push(&bytes[..3]).unwrap_or_default();
        let p2 = parser.push(&bytes[3..]).unwrap_or_default();
        assert_eq!(format!("{p1}{p2}"), "héllo");
        assert!(!p1.contains('\u{FFFD}'));
        let (output, tail) = parser.finish();
        assert_eq!(output, "hello\nworldhéllo");
        assert_eq!(tail, None);
    }

    #[test]
    fn parse_hook_receipt_supports_direct_aliases_and_wrapped_payloads() {
        for key in [
            "conversationId",
            "conversation_id",
            "sessionId",
            "session_id",
        ] {
            let receipt = format!(r#"{{"{key}":"{RECEIPT_ID}"}}"#);
            assert_eq!(parse_hook_receipt(&receipt).as_deref(), Some(RECEIPT_ID));
        }
        let wrapped = format!(
            r#"{{"hookPayload":"{{\"conversationId\":\"{RECEIPT_ID}\"}}","environmentConversationId":"{OTHER_ID}"}}"#
        );
        assert_eq!(parse_hook_receipt(&wrapped).as_deref(), Some(RECEIPT_ID));
        let env_only = format!(r#"{{"hookPayload":"","environmentConversationId":"{OTHER_ID}"}}"#);
        assert_eq!(parse_hook_receipt(&env_only).as_deref(), Some(OTHER_ID));
        assert_eq!(parse_hook_receipt(r#"{"conversationId":"short"}"#), None);
        assert_eq!(parse_hook_receipt("not json"), None);
    }

    #[test]
    fn classify_terminal_detects_session_drift_and_auth_required() {
        let drift = classify_terminal(TerminalFacts {
            requested_session: OTHER_ID,
            receipt_session: Some(RECEIPT_ID),
            output: "reply",
            timed_out: false,
            exit_success: true,
        })
        .unwrap_err();
        assert_eq!(drift.code, "antigravity_cli_session_drift");
        assert_eq!(drift.stage, "session/resume");
        assert_eq!(drift.session_id, OTHER_ID);

        let auth = classify_terminal(TerminalFacts {
            requested_session: "",
            receipt_session: None,
            output: "Please sign in to continue",
            timed_out: false,
            exit_success: false,
        })
        .unwrap_err();
        assert_eq!(auth.code, AUTH_REQUIRED_CODE);
        assert_eq!(auth.stage, "session/auth");
        assert!(auth.user_interaction_required);

        assert!(output_indicates_auth_required(
            "Not logged into Antigravity"
        ));
        assert!(!output_indicates_auth_required("normal reply"));
        assert_eq!(
            classify_auth_probe(false, "Please sign in")
                .unwrap_err()
                .code,
            AUTH_REQUIRED_CODE
        );
        assert!(classify_auth_probe(true, "").is_ok());

        let ok = classify_terminal(TerminalFacts {
            requested_session: "",
            receipt_session: Some(RECEIPT_ID),
            output: "hello",
            timed_out: false,
            exit_success: true,
        })
        .unwrap();
        assert_eq!(ok.session_id, RECEIPT_ID);
        assert_eq!(ok.output, "hello");
        assert!(ok.transitions.iter().any(|step| matches!(
            step,
            WireStep::Text { unit_id, text } if unit_id == "antigravity:reply" && text == "hello"
        )));
    }

    #[test]
    fn argv_helpers_build_expected_flags() {
        assert_eq!(
            AUTHORIZE_ARGS,
            &[
                "--print=Confirm the Antigravity sign-in by replying with exactly: OK",
                "--dangerously-skip-permissions",
            ]
        );
        let args = chat_turn_args(
            "check repo",
            Some("gemini-pro"),
            Some(RECEIPT_ID),
            Some(Path::new("/workspace/demo")),
            None,
        );
        assert_eq!(
            args,
            vec![
                "--print=check repo",
                "--dangerously-skip-permissions",
                &format!("--conversation={RECEIPT_ID}"),
                "--model=gemini-pro",
                "--add-dir=/workspace/demo",
            ]
        );
    }
}
