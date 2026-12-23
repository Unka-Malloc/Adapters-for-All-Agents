//! Wire-level constants for the Codex App Server JSON-RPC lane.

/// Request ID used for the `initialize` handshake.
pub const INITIALIZE_REQUEST_ID: i64 = 1;
/// Request ID used for `thread/start` and `thread/resume`.
pub const THREAD_REQUEST_ID: i64 = 2;
/// Request ID used for `turn/start`.
pub const TURN_REQUEST_ID: i64 = 3;
/// Request ID used for `account/rateLimits/read`.
pub const ACCOUNT_RATE_LIMITS_REQUEST_ID: i64 = 4;
/// Request ID used for `thread/unarchive`.
pub const THREAD_UNARCHIVE_REQUEST_ID: i64 = 5;

pub(crate) const METHOD_INITIALIZE: &str = "initialize";
pub(crate) const METHOD_INITIALIZED: &str = "initialized";
pub(crate) const METHOD_THREAD_START: &str = "thread/start";
pub(crate) const METHOD_THREAD_RESUME: &str = "thread/resume";
pub(crate) const METHOD_THREAD_UNARCHIVE: &str = "thread/unarchive";
pub(crate) const METHOD_TURN_START: &str = "turn/start";
pub(crate) const METHOD_TURN_INTERRUPT: &str = "turn/interrupt";
pub(crate) const METHOD_TURN_STEER: &str = "turn/steer";
pub(crate) const METHOD_TURN_COMPLETED: &str = "turn/completed";
pub(crate) const METHOD_TEXT_DELTA: &str = "item/agentMessage/delta";
pub(crate) const METHOD_TEXT_UPDATED: &str = "item/agentMessage/updated";
pub(crate) const METHOD_RATE_LIMITS_READ: &str = "account/rateLimits/read";
pub(crate) const METHOD_MODEL_LIST: &str = "model/list";

/// Default `clientInfo.name` sent on `initialize` when the caller does not
/// supply a custom client identity.
pub const DEFAULT_CLIENT_NAME: &str = "a4aa";
/// Default `clientInfo.version` sent on `initialize`.
pub const DEFAULT_CLIENT_VERSION: &str = env!("CARGO_PKG_VERSION");
