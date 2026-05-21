use std::sync::Arc;

use ryo_value::protocol::{DatabaseDriver, DatabaseMethod};
use ryo_value::value::Value;

use super::HtmlNode;

/// Selects behaviour for `execute_stream_stmt_unified`.
/// `Collect` just pushes emitted values; `Piped` applies `self.pipeline_ops` first.
#[derive(Clone, Debug)]
pub(super) enum StreamMode {
    Collect,
    Piped,
    /// Per-emit HTML rendering: rather than collecting items into a Vec, each
    /// emitted stream value is immediately rendered into the @for body template
    /// and flushed as a browser-injectable HTML chunk.
    Render {
        body: Arc<Vec<HtmlNode>>,
        variable: Arc<str>,
        var_slot: Option<u16>,
        frame_base: Option<usize>,
        for_id: usize,
    },
}

#[derive(Clone)]
pub(super) struct CachedDbPlan {
    pub driver: DatabaseDriver,
    pub method: DatabaseMethod,
    pub config_name: String,
    pub sql: Arc<str>,
    pub mysql_sql: Option<Arc<str>>,
    pub sqlite_path: Option<Arc<str>>,
    pub sqlite_query_timeout_ms: Option<f64>,
    pub svc: ryo_value::config_registry::ConfigService,
}

/// Serializable event data for async dispatch (Send-safe).
#[derive(Clone, Debug)]
pub enum SendValue {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Map(Vec<(SendValue, SendValue)>),
    List(Vec<SendValue>),
    Struct {
        type_name: String,
        fields: Vec<(String, SendValue)>,
    },
}

/// A pending event queued for async background dispatch.
#[derive(Clone, Debug)]
pub struct PendingEvent {
    pub event_name: String,
    pub fields: Vec<(String, SendValue)>,
}

/// Deferred work queued for out-of-order streaming.
/// Instead of executing inline (which blocks sibling content), we insert
/// a placeholder and replay the work after the page shell is flushed.
pub(super) enum DeferredWork {
    /// A deferred component invocation (`<@Component />`).
    Component {
        /// Unique placeholder id (maps to `<div id="ryo-d-N">`).
        id: usize,
        /// Index into the FunctionRegistry.
        fn_idx: usize,
        /// Pre-evaluated arguments (including children).
        args: Vec<Value>,
    },
    /// A deferred `@for` loop — rows stream after the shell.
    ForIn {
        /// Unique id for this deferred work item.
        id: usize,
        /// Resolved local slot for the loop variable.
        var_slot: Option<u16>,
        /// Loop variable name (fallback when slot is None).
        variable: String,
        /// Pre-evaluated iterable value (stream, lazy stream, or list).
        iterable: Value,
        /// Cloned body nodes to render per row.
        body: Vec<HtmlNode>,
        /// Frame base of the enclosing html function.
        outer_frame_base: Option<usize>,
    },
}

/// A cookie queued by a `cookies { }` block to be written into Set-Cookie response headers.
#[derive(Clone, Debug)]
pub struct PendingCookie {
    pub name: String,
    pub value: String,
    pub http_only: Option<bool>,
    pub secure: Option<bool>,
    pub same_site: Option<String>,
    pub max_age: Option<i64>,
    pub path: Option<String>,
    pub domain: Option<String>,
}
