//! Inbound notification reducer (`item/started`, `item/completed`,
//! `item/agentMessage/delta`, `turn/completed`) and `codexErrorInfo` mappings.

use super::helpers::{
    final_agent_message, matches_current_ids, mcp_tool_application_error, mcp_tool_name,
};
use super::limits::{METHOD_TEXT_DELTA, METHOD_TEXT_UPDATED, METHOD_TURN_COMPLETED};
use super::model::{
    CodexStreamEvent, ProtocolEffect, ProtocolFailure, ProtocolOutcome, ProtocolPhase,
};
use super::parser::CodexParser;
use a4aa::proto::wire_step::{WireStage, WireStep};
use a4aa::FailureClass;
use serde_json::Value;

impl CodexParser {
    pub(super) fn handle_notification(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        match message.get("method").and_then(Value::as_str) {
            Some("item/started") => {
                self.observe_processing_item(message);
                Vec::new()
            }
            Some("item/completed") => {
                self.capture_completed_item(message);
                Vec::new()
            }
            Some(method) if method == METHOD_TEXT_DELTA || method == METHOD_TEXT_UPDATED => {
                self.emit_agent_message_delta(message);
                Vec::new()
            }
            Some(METHOD_TURN_COMPLETED) => self.handle_turn_completed(message),
            _ => Vec::new(),
        }
    }

    fn capture_completed_item(&mut self, message: &Value) {
        if self.phase != ProtocolPhase::AwaitTurnCompleted {
            return;
        }
        let Some(params) = message.get("params") else {
            return;
        };
        if !matches_current_ids(params, self.thread_id.as_deref(), self.turn_id.as_deref()) {
            return;
        }
        if let Some(item) = params.get("item") {
            self.emit_processing_item_once(item, false);
            self.emit_mcp_tool_error(item);
            self.completed_items.push(item.clone());
            if item.get("type").and_then(Value::as_str) == Some("agentMessage") {
                if let Some(text) = item.get("text").and_then(Value::as_str) {
                    self.advance_stage(WireStage::Responding);
                    self.stream_events.push(CodexStreamEvent::MessageCompleted {
                        thread_id: self.thread_id.clone().unwrap_or_default(),
                        turn_id: self.turn_id.clone().unwrap_or_default(),
                        text: text.to_owned(),
                    });
                }
            }
        }
    }

    fn observe_processing_item(&mut self, message: &Value) {
        if self.phase != ProtocolPhase::AwaitTurnCompleted {
            return;
        }
        let Some(params) = message.get("params") else {
            return;
        };
        if !matches_current_ids(params, self.thread_id.as_deref(), self.turn_id.as_deref()) {
            return;
        }
        if let Some(item) = params.get("item") {
            self.emit_processing_item_once(item, true);
        }
    }

    fn emit_processing_item_once(&mut self, item: &Value, emit_without_identity: bool) {
        let item_id = item.get("id").and_then(Value::as_str).unwrap_or_default();
        if item_id.is_empty() {
            if emit_without_identity {
                self.unidentified_processing_items += 1;
            } else if self.unidentified_processing_items > 0 {
                self.unidentified_processing_items -= 1;
                return;
            }
        } else if !self.observed_processing_items.insert(item_id.to_owned()) {
            return;
        }
        self.emit_processing_item(item);
    }

    fn emit_processing_item(&mut self, item: &Value) {
        let item_type = item.get("type").and_then(Value::as_str).unwrap_or_default();
        if item_type == "agentMessage" {
            return;
        }
        let evidence_kind = if item_type.contains("reason") {
            "reasoning"
        } else if item_type.contains("plan") {
            "plan"
        } else if item_type.contains("command")
            || item_type.contains("tool")
            || item_type.contains("mcp")
        {
            "tool"
        } else {
            "activity"
        };
        self.advance_stage(WireStage::Processing);
        self.stream_events.push(CodexStreamEvent::Processing {
            thread_id: self.thread_id.clone().unwrap_or_default(),
            turn_id: self.turn_id.clone().unwrap_or_default(),
            evidence_kind,
            tool_name: mcp_tool_name(item).map(str::to_owned),
        });
    }

    fn emit_mcp_tool_error(&mut self, item: &Value) {
        let Some((tool_name, error_code)) = mcp_tool_application_error(item) else {
            return;
        };
        self.stream_events.push(CodexStreamEvent::ToolError {
            thread_id: self.thread_id.clone().unwrap_or_default(),
            turn_id: self.turn_id.clone().unwrap_or_default(),
            tool_name: tool_name.to_owned(),
            error_code,
        });
    }

    fn emit_agent_message_delta(&mut self, message: &Value) {
        if self.phase != ProtocolPhase::AwaitTurnCompleted {
            return;
        }
        let Some(params) = message.get("params") else {
            return;
        };
        if !matches_current_ids(params, self.thread_id.as_deref(), self.turn_id.as_deref()) {
            return;
        }
        let text = params
            .get("delta")
            .and_then(Value::as_str)
            .or_else(|| params.get("text").and_then(Value::as_str))
            .or_else(|| {
                params
                    .get("item")
                    .and_then(|item| item.get("text"))
                    .and_then(Value::as_str)
            })
            .unwrap_or_default();
        if !text.is_empty() {
            self.advance_stage(WireStage::Responding);
            self.saw_text_delta = true;
            let turn_id = self.turn_id.clone().unwrap_or_default();
            self.transitions.push(WireStep::Text {
                unit_id: if turn_id.is_empty() {
                    "codex:reply".to_owned()
                } else {
                    turn_id.clone()
                },
                text: text.to_owned(),
            });
            self.stream_events.push(CodexStreamEvent::MessageChunk {
                thread_id: self.thread_id.clone().unwrap_or_default(),
                turn_id,
                text: text.to_owned(),
            });
        }
    }

    fn handle_turn_completed(&mut self, message: &Value) -> Vec<ProtocolEffect> {
        if self.phase != ProtocolPhase::AwaitTurnCompleted {
            return Vec::new();
        }
        let Some(params) = message.get("params") else {
            return Vec::new();
        };
        let Some(turn) = params.get("turn") else {
            return Vec::new();
        };
        let thread_matches = params
            .get("threadId")
            .and_then(Value::as_str)
            .zip(self.thread_id.as_deref())
            .is_some_and(|(actual, expected)| actual == expected);
        let turn_matches = turn
            .get("id")
            .and_then(Value::as_str)
            .zip(self.turn_id.as_deref())
            .is_some_and(|(actual, expected)| actual == expected);
        if !thread_matches || !turn_matches {
            return Vec::new();
        }

        let status = turn
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or("failed")
            .to_string();
        let final_message = turn
            .get("items")
            .and_then(Value::as_array)
            .and_then(|items| final_agent_message(items))
            .or_else(|| final_agent_message(&self.completed_items));

        self.phase = ProtocolPhase::Finished;
        if status != "completed" {
            let class = closed_codex_error_class(turn);
            let (code, message) = turn_failure(status.as_str(), class);
            let turn_status = if status == "interrupted" {
                "cancelled".to_owned()
            } else {
                turn_status_token(status.as_str(), class)
            };
            self.stream_events.push(CodexStreamEvent::TurnFailed {
                thread_id: self.thread_id.clone().unwrap_or_default(),
                turn_id: self.turn_id.clone().unwrap_or_default(),
                turn_status: turn_status.clone(),
                code,
            });
            let mut failure = ProtocolFailure::new(code, message, METHOD_TURN_COMPLETED);
            if code == "codex_usage_limit_exceeded" {
                failure = failure.with_resolution(
                    "native_cli",
                    false,
                    "select_available_model_or_wait_for_quota_reset",
                );
            }
            if let Some(failure_class) = failure_class_for_codex_error(class) {
                failure = failure.with_failure_class(failure_class);
            }
            let mut failure = self.contextualize(failure);
            failure.turn_status = Some(turn_status);
            self.record_failure_transition(&failure);
            return vec![ProtocolEffect::Fail(failure)];
        }
        let Some(output) = final_message else {
            self.stream_events.push(CodexStreamEvent::TurnFailed {
                thread_id: self.thread_id.clone().unwrap_or_default(),
                turn_id: self.turn_id.clone().unwrap_or_default(),
                turn_status: status.clone(),
                code: "codex_final_message_missing",
            });
            let mut failure = self.contextualize(ProtocolFailure::new(
                "codex_final_message_missing",
                "Codex completed the turn without a final agent message.",
                METHOD_TURN_COMPLETED,
            ));
            failure.turn_status = Some(status);
            self.record_failure_transition(&failure);
            return vec![ProtocolEffect::Fail(failure)];
        };

        self.advance_stage(WireStage::Responding);
        if !self.saw_text_delta && !output.is_empty() {
            let unit_id = self
                .turn_id
                .clone()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| "codex:reply".to_owned());
            self.transitions.push(WireStep::Text {
                unit_id,
                text: output.clone(),
            });
        }
        self.advance_stage(WireStage::Completed);
        self.stream_events.push(CodexStreamEvent::TurnCompleted {
            thread_id: self.thread_id.clone().unwrap_or_default(),
            turn_id: self.turn_id.clone().unwrap_or_default(),
            turn_status: status.clone(),
        });

        vec![ProtocolEffect::Complete(Box::new(ProtocolOutcome {
            output,
            session_id: self.session_id.clone().unwrap_or_default(),
            thread_id: self.thread_id.clone().unwrap_or_default(),
            turn_id: self.turn_id.clone().unwrap_or_default(),
            turn_status: status,
            effective: self.effective.clone(),
            transitions: self.transitions.clone(),
        }))]
    }
}

/// Extract the canonical `codexErrorInfo` class token from a `turn` payload.
pub fn closed_codex_error_class(turn: &Value) -> Option<&'static str> {
    let error = turn.get("error")?;
    let info = error
        .get("codexErrorInfo")
        .or_else(|| error.get("codex_error_info"))?;
    if let Some(class) = info
        .as_str()
        .or_else(|| info.get("type").and_then(Value::as_str))
        .and_then(canonical_codex_error_class)
    {
        return Some(class);
    }
    info.as_object()?
        .keys()
        .find_map(|key| canonical_codex_error_class(key))
}

fn canonical_codex_error_class(raw: &str) -> Option<&'static str> {
    match raw {
        "Unauthorized" | "unauthorized" => Some("Unauthorized"),
        "UsageLimitExceeded" | "usageLimitExceeded" => Some("UsageLimitExceeded"),
        "UsageNotIncluded" | "usageNotIncluded" => Some("UsageNotIncluded"),
        "RateLimitExceeded" | "rateLimitExceeded" => Some("RateLimitExceeded"),
        "ContextWindowExceeded" | "contextWindowExceeded" => Some("ContextWindowExceeded"),
        "BadRequest" | "badRequest" => Some("BadRequest"),
        "SandboxError" | "sandboxError" => Some("SandboxError"),
        "InternalServerError" | "internalServerError" => Some("InternalServerError"),
        "ServerOverloaded" | "serverOverloaded" => Some("ServerOverloaded"),
        "SessionBudgetExceeded" | "sessionBudgetExceeded" => Some("SessionBudgetExceeded"),
        "CyberPolicy" | "cyberPolicy" => Some("CyberPolicy"),
        "MisalignmentPolicyViolation" | "misalignmentPolicyViolation" => {
            Some("MisalignmentPolicyViolation")
        }
        "ThreadRollbackFailed" | "threadRollbackFailed" => Some("ThreadRollbackFailed"),
        "ResponseStreamConnectionError"
        | "responseStreamConnectionError"
        | "ResponseStreamConnectionFailed"
        | "responseStreamConnectionFailed" => Some("ResponseStreamConnectionFailed"),
        "ResponseTooManyFailedAttempts" | "responseTooManyFailedAttempts" => {
            Some("ResponseTooManyFailedAttempts")
        }
        "ResponseStreamInterrupted"
        | "responseStreamInterrupted"
        | "ResponseStreamDisconnected"
        | "responseStreamDisconnected" => Some("ResponseStreamDisconnected"),
        "HttpConnectionFailed" | "httpConnectionFailed" => Some("HttpConnectionFailed"),
        "ActiveTurnNotSteerable" | "activeTurnNotSteerable" => Some("ActiveTurnNotSteerable"),
        "Other" | "other" => Some("Other"),
        _ => None,
    }
}

fn failure_class_for_codex_error(class: Option<&str>) -> Option<FailureClass> {
    match class? {
        "Unauthorized" => Some(FailureClass::AuthExpired),
        "UsageLimitExceeded" | "UsageNotIncluded" | "SessionBudgetExceeded" => {
            Some(FailureClass::QuotaExhausted)
        }
        "RateLimitExceeded" => Some(FailureClass::RateLimited),
        "ServerOverloaded" => Some(FailureClass::ModelOverloaded),
        _ => None,
    }
}

fn turn_failure(status: &str, class: Option<&str>) -> (&'static str, &'static str) {
    let message = match (status, class) {
        ("interrupted", _) => "Codex interrupted the requested turn.",
        (_, Some("Unauthorized")) => "Codex rejected the turn as unauthorized.",
        (_, Some("UsageLimitExceeded")) => "Codex usage limit exceeded.",
        (_, Some("UsageNotIncluded")) => "Codex usage is not included for this account.",
        (_, Some("RateLimitExceeded")) => "Codex rate limit exceeded.",
        (_, Some("ContextWindowExceeded")) => "Codex context window was exceeded.",
        (_, Some("BadRequest")) => "Codex rejected the turn as a bad request.",
        (_, Some("SandboxError")) => "Codex sandbox rejected the turn.",
        (_, Some("InternalServerError")) => "Codex reported an internal server error.",
        (_, Some("ServerOverloaded")) => "Codex is temporarily overloaded.",
        (_, Some("SessionBudgetExceeded")) => "Codex session budget was exceeded.",
        (_, Some("CyberPolicy" | "MisalignmentPolicyViolation")) => {
            "Codex rejected the turn under its policy."
        }
        (_, Some("ThreadRollbackFailed")) => "Codex could not roll back the thread.",
        (_, Some("ResponseStreamConnectionFailed")) => {
            "Codex could not establish the response stream."
        }
        (_, Some("ResponseTooManyFailedAttempts")) => {
            "Codex stopped after too many failed attempts."
        }
        (_, Some("ResponseStreamDisconnected")) => "Codex response stream disconnected.",
        (_, Some("HttpConnectionFailed")) => "Codex HTTP connection failed.",
        (_, Some("ActiveTurnNotSteerable")) => "Codex could not steer the active turn.",
        _ => "Codex did not complete the requested turn.",
    };
    let code = if status == "interrupted" {
        "codex_turn_cancelled"
    } else {
        match class {
            Some("UsageLimitExceeded") => "codex_usage_limit_exceeded",
            _ => "codex_turn_not_completed",
        }
    };
    (code, message)
}

fn turn_status_token(status: &str, class: Option<&str>) -> String {
    match class {
        Some(class) if status == "failed" => format!("{status}/{class}"),
        _ => status.to_string(),
    }
}
