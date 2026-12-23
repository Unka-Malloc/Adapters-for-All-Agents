//! Restricted fresh, tool-disabled launch operator.
//!
//! A pure review turn must not continue an existing agent session and must not
//! execute tools. Only a card whose CLI surface declares verified native argv
//! for both properties is supported; every other card reports an unsupported
//! capability and materializes no launch spec, so callers defer instead of
//! guessing flags.

use serde::{Deserialize, Serialize};

use crate::card::{AgentCard, AgentSurface, CliReview};
use crate::model::{AgentSpec, BindingReceiptShape, LaneKind, LaneSpec};

/// Evidence-backed capability of one card's launch chain.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewCapability {
    /// The card can launch with every tool surface disabled.
    pub tools_disabled: bool,
    /// The launch starts fresh, cannot resume, and does not persist a session.
    pub fresh_session: bool,
    /// The lane family carrying the verified restrictions, when supported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lane: Option<LaneKind>,
}

impl ReviewCapability {
    /// Both restrictions must be proven before a review may be forwarded.
    pub const fn supported(&self) -> bool {
        self.tools_disabled && self.fresh_session
    }
}

/// Restricted launch operator over published cards.
pub trait ReviewOps: Send + Sync {
    fn card(&self) -> &AgentCard;
    /// Per-card capability evidence.
    fn capability(&self) -> ReviewCapability;
    /// Materialize the restricted fresh, tool-disabled launch spec when the
    /// card declares verified flags for both properties.
    fn launch(&self) -> Option<AgentSpec>;
    /// Short evidence describing the verified flags (or their absence).
    fn evidence(&self) -> &'static str;
}

impl ReviewOps for AgentCard {
    fn card(&self) -> &AgentCard {
        self
    }

    fn capability(&self) -> ReviewCapability {
        match candidate(self) {
            Some(_) => ReviewCapability {
                tools_disabled: true,
                fresh_session: true,
                lane: Some(LaneKind::Cli),
            },
            None => ReviewCapability::default(),
        }
    }

    fn launch(&self) -> Option<AgentSpec> {
        let (surface, binary, review) = candidate(self)?;
        let mut spec = self.spec_for(surface, binary, false);
        let LaneSpec::Cli(lane) = &mut spec.lane else {
            return None;
        };
        let mut restricted: Vec<String> =
            Vec::with_capacity(review.tool_disable_args.len() + review.fresh_session_args.len());
        restricted.extend(review.tool_disable_args.iter().map(|arg| (*arg).to_owned()));
        restricted.extend(
            review
                .fresh_session_args
                .iter()
                .map(|arg| (*arg).to_owned()),
        );
        restricted.append(&mut lane.args);
        lane.args = restricted;
        lane.resume_args.clear();
        lane.resume_spawn_args.clear();
        lane.open_args.clear();
        lane.binding_file_env = None;
        lane.binding_receipt_shape = BindingReceiptShape::default();
        Some(spec)
    }

    fn evidence(&self) -> &'static str {
        match candidate(self) {
            Some((_, _, review)) => review.note,
            None => "no verified tool-disable and fresh non-resuming CLI flags",
        }
    }
}

fn candidate(card: &AgentCard) -> Option<(&AgentSurface, Option<&'static str>, &CliReview)> {
    let primary_binary = card.detect.binaries.first().copied();
    let candidates = std::iter::once((&card.surface, primary_binary)).chain(
        card.alternates
            .iter()
            .map(move |alternate| (&alternate.surface, alternate.binary.or(primary_binary))),
    );
    for (surface, binary) in candidates {
        let AgentSurface::Cli(cli) = surface else {
            continue;
        };
        if cli.review.supported() && !cli.args.iter().any(|arg| arg.contains("{sessionId}")) {
            return Some((surface, binary, &cli.review));
        }
    }
    None
}
