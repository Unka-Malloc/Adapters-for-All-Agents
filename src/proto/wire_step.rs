//! Arrival-ordered wire lifecycle & transition reducer shared across vendor
//! wire protocol decoders (`Submitted -> Accepted -> Processing -> Responding -> Completed`).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Prefix-ordered lifecycle stages of one agent turn on the wire.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WireStage {
    Submitted,
    Accepted,
    Processing,
    Responding,
    Completed,
}

impl WireStage {
    /// Wire spelling of this lifecycle stage.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Submitted => "submitted",
            Self::Accepted => "accepted",
            Self::Processing => "processing",
            Self::Responding => "responding",
            Self::Completed => "completed",
        }
    }

    const fn next(self) -> Option<Self> {
        match self {
            Self::Submitted => Some(Self::Accepted),
            Self::Accepted => Some(Self::Processing),
            Self::Processing => Some(Self::Responding),
            Self::Responding => Some(Self::Completed),
            Self::Completed => None,
        }
    }

    const fn is_terminal(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// Typed wire step emitted by a vendor wire protocol reducer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WireStep {
    Lifecycle(WireStage),
    Text {
        unit_id: String,
        text: String,
    },
    Control {
        method: String,
        summary: String,
    },
    Failed {
        code: String,
        stage: String,
        message: String,
    },
}

impl WireStep {
    /// Canonical JSON projection of this wire step.
    pub fn to_json(&self) -> Value {
        match self {
            Self::Lifecycle(stage) => json!({
                "kind": "lifecycle",
                "stage": stage.as_str(),
            }),
            Self::Text { unit_id, text } => json!({
                "kind": "text",
                "unitId": unit_id,
                "text": text,
            }),
            Self::Control { method, summary } => json!({
                "kind": "control",
                "method": method,
                "summary": summary,
            }),
            Self::Failed {
                code,
                stage,
                message,
            } => json!({
                "kind": "failed",
                "code": code,
                "stage": stage,
                "message": message,
            }),
        }
    }
}

/// Arrival-ordered lifecycle and write-once failure reducer.
#[derive(Clone, Debug, Default)]
pub struct WireStepReducer {
    highest: Option<WireStage>,
    failure: Option<WireStep>,
}

impl WireStepReducer {
    /// Advance through every unvisited prefix stage up to `target`.
    pub fn advance(&mut self, target: WireStage) -> Vec<WireStep> {
        if self.failure.is_some() || self.highest.is_some_and(|curr| curr >= target) {
            return Vec::new();
        }
        let mut emitted = Vec::new();
        let mut current = match self.highest {
            Some(curr) => curr,
            None => {
                emitted.push(WireStep::Lifecycle(WireStage::Submitted));
                WireStage::Submitted
            }
        };
        while current != target {
            let next = current
                .next()
                .expect("prefix-ordered WireStage must reach target");
            current = next;
            emitted.push(WireStep::Lifecycle(current));
        }
        self.highest = Some(current);
        emitted
    }

    /// Record the first terminal failure if the turn has not already failed or completed.
    pub fn fail(
        &mut self,
        code: impl Into<String>,
        stage: impl Into<String>,
        message: impl Into<String>,
    ) -> Option<WireStep> {
        if self.failure.is_some() || self.highest.is_some_and(WireStage::is_terminal) {
            return None;
        }
        let step = WireStep::Failed {
            code: code.into(),
            stage: stage.into(),
            message: message.into(),
        };
        self.failure = Some(step.clone());
        Some(step)
    }
}
