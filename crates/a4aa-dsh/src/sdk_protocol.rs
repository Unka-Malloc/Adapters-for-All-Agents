//! Pure DeepSeek Harness SDK (`dsh --profile sdk`) JSON-RPC stdio wire
//! protocol reducer.
//!
//! Frames arrive as one JSON object per line on stdout (`jsonl-stdio`).
//! [`FrameParser`] decodes bounded lines into opaque [`ProtocolFrame`] values,
//! and [`TurnParser`] attributes a turn's prompt acknowledgement, inbox splice
//! receipt (`agent/inbox/spliced`), assistant messages (`assistant/message`), and
//! terminal idle status (`session.status` `"idle"`) into [`CompletedTurn`]
//! with normalized [`WireStep`] transitions.

use a4aa::proto::wire_step::{WireStage, WireStep, WireStepReducer};
use serde_json::{json, Value};

/// Wire framing identifier for DeepSeek Harness SDK over stdio.
pub const FRAMING: &str = "jsonl-stdio";

/// Maximum bounded byte length accepted for a single wire JSONL frame.
pub const MAX_WIRE_FRAME_BYTES: usize = a4aa::framing::MAX_FRAME_BYTES_LIMIT;

/// JSON-RPC method used for SDK runtime initialization.
pub const UPSTREAM_INITIALIZE_METHOD: &str = "initialize";

/// JSON-RPC method used to submit a prompt to a session.
pub const UPSTREAM_PROMPT_METHOD: &str = "session/prompt";

/// JSON-RPC method used to cancel an active session turn.
pub const UPSTREAM_CANCEL_METHOD: &str = "session/cancel";

/// JSON-RPC method used to shut down the SDK process cleanly.
pub const UPSTREAM_SHUTDOWN_METHOD: &str = "shutdown";

/// Notification method carrying session events.
pub const UPSTREAM_TEXT_EVENT_METHOD: &str = "session.event";

/// Notification method carrying session status transitions.
pub const UPSTREAM_COMPLETION_METHOD: &str = "session.status";

/// Status string denoting an idle/completed turn.
pub const UPSTREAM_COMPLETION_STATUS: &str = "idle";

/// JSON pointer to assistant message content blocks inside `session.event`.
pub const UPSTREAM_TEXT_POINTER: &str = "/params/event/data/message/content";

/// Wire-level framing error returned by [`FrameParser`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameError {
    InvalidJson,
    OutputLimit,
}

impl FrameError {
    /// Canonical wire error string representation.
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::InvalidJson => "invalid_json",
            Self::OutputLimit => "output_limit",
        }
    }
}

/// Decoded JSON-RPC frame along with its raw wire byte count.
#[derive(Clone, Debug, PartialEq)]
pub struct ProtocolFrame {
    value: Value,
    wire_bytes: usize,
}

impl ProtocolFrame {
    /// Byte size of the raw wire line (including newline terminator).
    pub fn wire_bytes(&self) -> usize {
        self.wire_bytes
    }

    /// Borrow the underlying JSON value.
    pub fn value(&self) -> &Value {
        &self.value
    }

    /// Consume this frame and return the underlying JSON value.
    pub fn into_value(self) -> Value {
        self.value
    }
}

/// Byte-line JSONL ingress parser bounded by [`MAX_WIRE_FRAME_BYTES`].
#[derive(Clone, Debug)]
pub struct FrameParser {
    max_bytes: usize,
}

impl Default for FrameParser {
    fn default() -> Self {
        Self::new()
    }
}

impl FrameParser {
    /// Construct a parser bounded by [`MAX_WIRE_FRAME_BYTES`].
    pub fn new() -> Self {
        Self {
            max_bytes: MAX_WIRE_FRAME_BYTES,
        }
    }

    /// Construct a parser with an explicit per-frame byte cap.
    pub fn with_max_bytes(max_bytes: usize) -> Self {
        Self { max_bytes }
    }

    /// Decode a single line of JSON bytes (without trailing newline) into a
    /// [`ProtocolFrame`].
    pub fn parse_line(&mut self, bytes: &[u8]) -> Result<ProtocolFrame, FrameError> {
        if bytes.len() > self.max_bytes {
            return Err(FrameError::OutputLimit);
        }
        let value = serde_json::from_slice(bytes).map_err(|_| FrameError::InvalidJson)?;
        Ok(ProtocolFrame {
            value,
            wire_bytes: bytes.len().saturating_add(1),
        })
    }
}

/// Encode an outbound JSON-RPC frame as a newline-terminated byte vector.
pub fn encode_request(value: &Value) -> Result<Vec<u8>, serde_json::Error> {
    let mut encoded = serde_json::to_vec(value)?;
    encoded.push(b'\n');
    Ok(encoded)
}

/// Build the outbound SDK `initialize` JSON-RPC request.
pub fn initialize_request(
    cwd: &str,
    provider: &str,
    model: &str,
    reasoning_effort: Option<&str>,
    max_tokens: Option<u64>,
) -> Value {
    let mut params = json!({
        "cwd": cwd,
        "provider": provider,
        "model": model,
    });
    if let Some(reasoning_effort) = reasoning_effort {
        params["reasoningEffort"] = json!(reasoning_effort);
    }
    if let Some(max_tokens) = max_tokens {
        params["maxTokens"] = json!(max_tokens);
    }
    json!({
        "jsonrpc": "2.0",
        "id": "initialize",
        "method": UPSTREAM_INITIALIZE_METHOD,
        "params": params,
    })
}

/// Classify whether a frame is the `initialize` response and whether it
/// advertised the expected `deepseek-harness-sdk-runtime` server info.
pub fn initialize_accepted(frame: &ProtocolFrame) -> Option<bool> {
    (frame.value.get("id").and_then(Value::as_str) == Some("initialize")).then(|| {
        frame
            .value
            .pointer("/result/serverInfo/name")
            .and_then(Value::as_str)
            == Some("deepseek-harness-sdk-runtime")
    })
}

/// Build an outbound `session/prompt` JSON-RPC request.
pub fn prompt_request(request_id: &str, session_id: &str, prompt: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": UPSTREAM_PROMPT_METHOD,
        "params": {
            "sessionId": session_id,
            "contentBlocks": [{"type": "text", "text": prompt}],
        }
    })
}

/// Build an outbound `session/cancel` JSON-RPC request.
pub fn cancel_request(request_id: &str, session_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": request_id,
        "method": UPSTREAM_CANCEL_METHOD,
        "params": {
            "sessionId": session_id,
        }
    })
}

/// Build an outbound `shutdown` JSON-RPC request.
pub fn shutdown_request() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": "shutdown",
        "method": UPSTREAM_SHUTDOWN_METHOD,
    })
}

/// Turn-level protocol parse error returned by [`TurnParser`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TurnParseError {
    Incomplete,
    PromptRejected,
    SessionMismatch,
}

impl TurnParseError {
    /// Canonical wire error string representation.
    pub const fn as_wire_str(self) -> &'static str {
        match self {
            Self::Incomplete => "incomplete",
            Self::PromptRejected => "prompt_rejected",
            Self::SessionMismatch => "session_mismatch",
        }
    }
}

/// Completed DeepSeek Harness SDK turn with normalized [`WireStep`] transitions.
#[derive(Clone, Debug, PartialEq)]
pub struct CompletedTurn {
    pub turn_id: String,
    pub output: String,
    pub transitions: Vec<WireStep>,
}

/// Incremental completed assistant message emitted after receipt admission.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompletedMessage {
    pub turn_id: String,
    pub unit_id: String,
    pub text: String,
}

/// Stateful reducer for one DeepSeek Harness SDK turn.
pub struct TurnParser {
    request_id: String,
    expected_session_id: String,
    message_id: Option<String>,
    buffered: Vec<ProtocolFrame>,
    attributed: Vec<ProtocolFrame>,
    receipt_seen: bool,
    progress_cursor: usize,
    message_ordinal: usize,
}

impl TurnParser {
    /// Construct a turn parser bound to `request_id` and `expected_session_id`.
    pub fn new(request_id: &str, expected_session_id: &str) -> Self {
        Self {
            request_id: request_id.to_owned(),
            expected_session_id: expected_session_id.to_owned(),
            message_id: None,
            buffered: Vec::new(),
            attributed: Vec::new(),
            receipt_seen: false,
            progress_cursor: 0,
            message_ordinal: 0,
        }
    }

    /// Ingest one decoded [`ProtocolFrame`], returning `Ok(Some(CompletedTurn))`
    /// when the attributed turn reaches `session.status` `"idle"`.
    pub fn ingest(
        &mut self,
        frame: ProtocolFrame,
    ) -> Result<Option<CompletedTurn>, TurnParseError> {
        if frame.value.get("id").and_then(Value::as_str) == Some(self.request_id.as_str()) {
            if frame.value.get("error").is_some() {
                return Err(TurnParseError::PromptRejected);
            }
            let Some(message_id) = frame
                .value
                .pointer("/result/messageId")
                .and_then(Value::as_str)
                .map(str::to_owned)
            else {
                return Err(TurnParseError::Incomplete);
            };
            self.message_id = Some(message_id.clone());
            if let Some(index) = self
                .buffered
                .iter()
                .position(|frame| is_inbox_receipt(frame, &message_id))
            {
                self.receipt_seen = true;
                self.attributed.extend(self.buffered.drain(index..));
                if self.attributed.iter().skip(1).any(is_idle_status) {
                    return self.finish().map(Some);
                }
            }
            return Ok(None);
        }
        if !matches!(
            frame.value.get("method").and_then(Value::as_str),
            Some(method)
                if method == UPSTREAM_TEXT_EVENT_METHOD || method == UPSTREAM_COMPLETION_METHOD
        ) {
            return Ok(None);
        }
        if frame
            .value
            .pointer("/params/sessionId")
            .and_then(Value::as_str)
            != Some(self.expected_session_id.as_str())
        {
            return Err(TurnParseError::SessionMismatch);
        }
        if self.receipt_seen {
            let terminal = is_idle_status(&frame);
            self.attributed.push(frame);
            return if terminal {
                self.finish().map(Some)
            } else {
                Ok(None)
            };
        }
        if let Some(message_id) = self.message_id.as_deref() {
            if is_inbox_receipt(&frame, message_id) {
                self.receipt_seen = true;
                self.attributed.push(frame);
            }
        } else {
            self.buffered.push(frame);
        }
        Ok(None)
    }

    /// Drain newly completed assistant messages attributed to the acknowledged
    /// inbox receipt.
    pub fn take_completed_messages(&mut self) -> Vec<CompletedMessage> {
        let Some(turn_id) = self.message_id.as_ref().filter(|_| self.receipt_seen) else {
            return Vec::new();
        };
        let messages = self.attributed[self.progress_cursor..]
            .iter()
            .filter_map(assistant_response)
            .map(|text| {
                self.message_ordinal += 1;
                CompletedMessage {
                    turn_id: turn_id.clone(),
                    unit_id: message_unit(self.message_ordinal),
                    text,
                }
            })
            .collect();
        self.progress_cursor = self.attributed.len();
        messages
    }

    /// Drain any newly completed assistant text chunks since the previous drain
    /// call so host drivers can stream text incrementally.
    pub fn take_last_chunk(&mut self) -> Option<String> {
        let chunk: String = self
            .take_completed_messages()
            .into_iter()
            .map(|msg| msg.text)
            .collect();
        (!chunk.is_empty()).then_some(chunk)
    }

    fn finish(&mut self) -> Result<CompletedTurn, TurnParseError> {
        let turn_id = self
            .message_id
            .clone()
            .filter(|_| self.receipt_seen)
            .ok_or(TurnParseError::Incomplete)?;
        let output = final_assistant_response(&self.attributed);
        Ok(CompletedTurn {
            turn_id,
            transitions: success_transitions(&output, &self.attributed),
            output,
        })
    }
}

fn success_transitions(output: &str, frames: &[ProtocolFrame]) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Processing);
    transitions.extend(frames.iter().filter_map(|frame| {
        let method = frame
            .value
            .pointer("/params/event/type")
            .and_then(Value::as_str)?;
        (method == "response.tool_call").then(|| WireStep::Control {
            method: method.to_owned(),
            summary: "Native agent interaction requires an explicit client response.".to_owned(),
        })
    }));
    if !output.is_empty() {
        transitions.extend(reducer.advance(WireStage::Responding));
        transitions.extend(
            frames
                .iter()
                .filter_map(assistant_response)
                .enumerate()
                .map(|(index, text)| WireStep::Text {
                    unit_id: message_unit(index + 1),
                    text,
                }),
        );
    }
    transitions.extend(reducer.advance(WireStage::Completed));
    transitions
}

/// Normalized [`WireStep`] transitions for a failed DeepSeek Harness turn.
pub fn failure_transitions(code: &str, stage: &str, message: &str) -> Vec<WireStep> {
    let mut reducer = WireStepReducer::default();
    let mut transitions = reducer.advance(WireStage::Accepted);
    if let Some(failure) = reducer.fail(code, stage, message) {
        transitions.push(failure);
    }
    transitions
}

fn is_inbox_receipt(frame: &ProtocolFrame, message_id: &str) -> bool {
    frame.value.get("method").and_then(Value::as_str) == Some(UPSTREAM_TEXT_EVENT_METHOD)
        && frame
            .value
            .pointer("/params/event/type")
            .and_then(Value::as_str)
            == Some("agent/inbox/spliced")
        && frame
            .value
            .pointer("/params/event/data/inserted")
            .and_then(Value::as_array)
            .is_some_and(|messages| {
                messages
                    .iter()
                    .any(|message| message.get("id").and_then(Value::as_str) == Some(message_id))
            })
}

fn is_idle_status(frame: &ProtocolFrame) -> bool {
    frame.value.get("method").and_then(Value::as_str) == Some(UPSTREAM_COMPLETION_METHOD)
        && frame
            .value
            .pointer("/params/status")
            .and_then(Value::as_str)
            == Some(UPSTREAM_COMPLETION_STATUS)
}

fn message_unit(ordinal: usize) -> String {
    format!("deepseek-harness:reply:{ordinal}")
}

fn assistant_response(frame: &ProtocolFrame) -> Option<String> {
    let event = frame.value.pointer("/params/event")?;
    if event.get("type").and_then(Value::as_str) != Some("assistant/message") {
        return None;
    }
    let text: String = frame
        .value
        .pointer(UPSTREAM_TEXT_POINTER)
        .or_else(|| event.pointer("/data/content"))
        .and_then(Value::as_array)?
        .iter()
        .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|block| block.get("text").and_then(Value::as_str))
        .collect();
    (!text.is_empty()).then_some(text)
}

fn final_assistant_response(frames: &[ProtocolFrame]) -> String {
    frames.iter().filter_map(assistant_response).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(value: Value) -> ProtocolFrame {
        FrameParser::new()
            .parse_line(value.to_string().as_bytes())
            .unwrap()
    }

    #[test]
    fn frame_parser_enforces_json_and_byte_limit() {
        let mut limited = FrameParser::with_max_bytes(16);
        assert_eq!(
            limited.parse_line(b"{\"too\":\"long_payload\"}"),
            Err(FrameError::OutputLimit)
        );
        assert_eq!(limited.parse_line(b"{bad"), Err(FrameError::InvalidJson));
        let ok = FrameParser::new().parse_line(b"{\"ok\":true}").unwrap();
        assert_eq!(ok.wire_bytes(), 12);
        assert_eq!(ok.value()["ok"], true);
    }

    #[test]
    fn request_builders_emit_expected_jsonrpc_shapes() {
        let init = initialize_request(
            "/work",
            "deepseek-official",
            "deepseek-v4",
            Some("max"),
            Some(2048),
        );
        assert_eq!(init["method"], "initialize");
        assert_eq!(init["params"]["reasoningEffort"], "max");
        assert_eq!(init["params"]["maxTokens"], 2048);

        let handshake = frame(json!({
            "jsonrpc": "2.0",
            "id": "initialize",
            "result": {"serverInfo": {"name": "deepseek-harness-sdk-runtime"}}
        }));
        assert_eq!(initialize_accepted(&handshake), Some(true));

        let prompt = prompt_request("prompt-1", "sess-1", "hello");
        assert_eq!(prompt["method"], "session/prompt");
        assert_eq!(prompt["params"]["sessionId"], "sess-1");

        let cancel = cancel_request("cancel-1", "sess-1");
        assert_eq!(cancel["method"], "session/cancel");
        assert_eq!(cancel["params"]["sessionId"], "sess-1");

        let shutdown = shutdown_request();
        assert_eq!(shutdown["method"], "shutdown");
    }

    #[test]
    fn turn_parser_streams_chunks_and_completes_on_idle() {
        let mut parser = TurnParser::new("prompt-1", "session-1");
        assert!(parser
            .ingest(frame(
                json!({"id": "prompt-1", "result": {"messageId": "msg-1"}})
            ))
            .unwrap()
            .is_none());
        assert!(parser
            .ingest(frame(json!({
                "method": "session.event",
                "params": {
                    "sessionId": "session-1",
                    "event": {"type": "agent/inbox/spliced", "data": {"inserted": [{"id": "msg-1"}]}}
                }
            })))
            .unwrap()
            .is_none());
        assert!(parser
            .ingest(frame(json!({
                "method": "session.event",
                "params": {
                    "sessionId": "session-1",
                    "event": {"type": "assistant/message", "data": {"message": {"content": [{"type": "text", "text": "part 1 "}]}}}
                }
            })))
            .unwrap()
            .is_none());
        assert_eq!(parser.take_last_chunk().as_deref(), Some("part 1 "));
        assert_eq!(parser.take_last_chunk(), None);

        let completed = parser
            .ingest(frame(json!({
                "method": "session.status",
                "params": {"sessionId": "session-1", "status": "idle"}
            })))
            .unwrap()
            .unwrap();
        assert_eq!(completed.turn_id, "msg-1");
        assert_eq!(completed.output, "part 1 ");
        assert_eq!(
            completed.transitions.last(),
            Some(&WireStep::Lifecycle(WireStage::Completed))
        );
    }

    #[test]
    fn turn_parser_rejects_session_mismatch_and_prompt_error() {
        let mut mismatch = TurnParser::new("prompt-1", "session-1");
        let err = mismatch
            .ingest(frame(json!({
                "method": "session.event",
                "params": {"sessionId": "other-session", "event": {"type": "assistant/message"}}
            })))
            .unwrap_err();
        assert_eq!(err, TurnParseError::SessionMismatch);
        assert_eq!(err.as_wire_str(), "session_mismatch");

        let mut rejected = TurnParser::new("prompt-1", "session-1");
        let err = rejected
            .ingest(frame(json!({"id": "prompt-1", "error": {"code": -32603}})))
            .unwrap_err();
        assert_eq!(err, TurnParseError::PromptRejected);
        assert_eq!(err.as_wire_str(), "prompt_rejected");
    }
}
