//! Pure wire protocol reducer for `codex app-server --stdio` JSON-RPC.
//!
//! This module contains the stateless request builders, stateful JSON-RPC
//! handshake/turn reducer, `codexErrorInfo` failure classification, rollout
//! identity parser, and `model/list` + `supportsLunaReserve` catalog reducer
//! with zero process supervision or global callback dependencies.

pub mod catalog;
pub mod config;
mod control;
pub mod events;
mod helpers;
pub mod limits;
pub mod model;
pub mod parser;
pub mod reserve;
pub mod session;
#[cfg(test)]
mod tests;

pub use catalog::{
    model_list_request, parse_model_list_catalog, parse_model_list_response,
    project_model_list_response, rate_limits_request, CodexModelCatalog, CodexModelDescriptor,
    MAX_MODELS,
};
pub use config::{
    spark_default_reasoning_effort, LocalImageInput, ProtocolConfig, MAX_IMAGE_ATTACHMENTS,
    SUPPORTED_IMAGE_MEDIA_TYPES,
};
pub use control::decline_server_request;
pub use events::closed_codex_error_class;
pub use limits::{
    ACCOUNT_RATE_LIMITS_REQUEST_ID, DEFAULT_CLIENT_NAME, DEFAULT_CLIENT_VERSION,
    INITIALIZE_REQUEST_ID, THREAD_REQUEST_ID, THREAD_UNARCHIVE_REQUEST_ID, TURN_REQUEST_ID,
};
pub use model::{
    CodexEffect, CodexStreamEvent, EffectiveSettings, ProtocolEffect, ProtocolFailure,
    ProtocolFailurePayload, ProtocolOutcome, ProtocolPhase,
};
pub use parser::{
    completed_transitions, encode_message, failure_transitions, interrupt_request,
    parse_response_line, steer_request, CodexParser,
};
pub use reserve::{
    authorized_luna_reserve_model, is_luna_model, reserve_model_available, LUNA_RESERVE_MODEL,
};
pub use session::{rollout_record_identity, RolloutIdentityError};

/// Runtime wire protocol identifier for Codex App Server stdio JSON-RPC.
pub const RUNTIME_PROTOCOL: &str = "codex-app-server-stdio-jsonrpc";

/// Published format identity for the Codex App Server wire.
pub const PROTOCOL_FORMAT: &str = "codex.app-server.v1";
