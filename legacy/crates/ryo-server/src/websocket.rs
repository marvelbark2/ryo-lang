use std::collections::HashMap;
use std::sync::{Arc, LazyLock};

// Interned constant `Arc<str>` keys for the per-event Value maps below.
// Every WS event used to allocate fresh `Arc<str>` for "kind"/"text"/etc.;
// at ~50k events/sec that's ~300k unnecessary allocations.  These are now
// shared refcounts on a single backing buffer.
macro_rules! key {
    ($name:ident, $s:literal) => {
        static $name: LazyLock<Arc<str>> = LazyLock::new(|| Arc::<str>::from($s));
    };
}
key!(K_SOCKET, "socket");
key!(K_REQ, "req");
key!(K_QUERY, "query");
key!(K_STATE, "state");
key!(K_ID, "id");
key!(K_KIND, "kind");
key!(K_TEXT, "text");
key!(K_RAW, "raw");
key!(K_JSON, "json");
key!(K_LENGTH, "length");
key!(K_CODE, "code");
key!(K_REASON, "reason");
key!(K_CLEAN, "clean");
key!(K_MESSAGE, "message");

use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use tokio::sync::{Mutex, mpsc};
use tokio_tungstenite::tungstenite::{
    self,
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use ryo_compiler::ast::{WsEventKind, WsRouteDecl};
use ryo_runtime::exec::{Executor, WsAction, send_fields_to_value};
use ryo_value::functions::FunctionRegistry;
use ryo_value::value::Value;

use crate::jit_support::{acquire_jit_context, release_jit_context};

#[derive(Clone)]
pub enum WsOutboundTx {
    Bounded(mpsc::Sender<tungstenite::Utf8Bytes>),
    Unbounded(mpsc::UnboundedSender<tungstenite::Utf8Bytes>),
}

enum WsOutboundRx {
    Bounded(mpsc::Receiver<tungstenite::Utf8Bytes>),
    Unbounded(mpsc::UnboundedReceiver<tungstenite::Utf8Bytes>),
}

impl WsOutboundTx {
    /// Non-blocking dispatch for the broadcast hot-path. A bounded channel
    /// caps per-connection memory; on overflow the message is dropped rather
    /// than awaited, so a slow consumer can never stall the fan-out loop or
    /// the fast peers that share it. Mirrors uWebSockets' `maxBackpressure`
    /// behavior — slow clients lose frames instead of holding the publisher
    /// hostage. Operators who need lossless delivery can opt into an unbounded
    /// channel via `server.config.websocket.conn_channel_size: 0`.
    fn dispatch(&self, text: tungstenite::Utf8Bytes) {
        match self {
            Self::Bounded(tx) => {
                let _ = tx.try_send(text);
            }
            Self::Unbounded(tx) => {
                let _ = tx.send(text);
            }
        }
    }
}

impl WsOutboundRx {
    async fn recv(&mut self) -> Option<tungstenite::Utf8Bytes> {
        match self {
            Self::Bounded(rx) => rx.recv().await,
            Self::Unbounded(rx) => rx.recv().await,
        }
    }

    fn try_recv(&mut self) -> Result<tungstenite::Utf8Bytes, mpsc::error::TryRecvError> {
        match self {
            Self::Bounded(rx) => rx.try_recv(),
            Self::Unbounded(rx) => rx.try_recv(),
        }
    }
}

fn ws_outbound_channel(size: Option<usize>) -> (WsOutboundTx, WsOutboundRx) {
    if let Some(size) = size {
        let (tx, rx) = mpsc::channel(size);
        (WsOutboundTx::Bounded(tx), WsOutboundRx::Bounded(rx))
    } else {
        let (tx, rx) = mpsc::unbounded_channel();
        (WsOutboundTx::Unbounded(tx), WsOutboundRx::Unbounded(rx))
    }
}

#[derive(Clone)]
enum WsEventTx {
    Bounded(mpsc::Sender<ryo_runtime::exec::PendingEvent>),
    Unbounded(mpsc::UnboundedSender<ryo_runtime::exec::PendingEvent>),
}

enum WsEventRx {
    Bounded(mpsc::Receiver<ryo_runtime::exec::PendingEvent>),
    Unbounded(mpsc::UnboundedReceiver<ryo_runtime::exec::PendingEvent>),
}

impl WsEventTx {
    async fn send(&self, event: ryo_runtime::exec::PendingEvent) -> bool {
        match self {
            Self::Bounded(tx) => tx.send(event).await.is_ok(),
            Self::Unbounded(tx) => tx.send(event).is_ok(),
        }
    }
}

impl WsEventRx {
    async fn recv(&mut self) -> Option<ryo_runtime::exec::PendingEvent> {
        match self {
            Self::Bounded(rx) => rx.recv().await,
            Self::Unbounded(rx) => rx.recv().await,
        }
    }
}

fn ws_event_channel(size: Option<usize>) -> (WsEventTx, WsEventRx) {
    if let Some(size) = size {
        let (tx, rx) = mpsc::channel(size);
        (WsEventTx::Bounded(tx), WsEventRx::Bounded(rx))
    } else {
        let (tx, rx) = mpsc::unbounded_channel();
        (WsEventTx::Unbounded(tx), WsEventRx::Unbounded(rx))
    }
}

// ── WS Router ─────────────────────────────────────────────────

#[derive(Clone)]
pub struct WsRouter {
    routes: Vec<Arc<WsRouteDecl>>,
}

impl WsRouter {
    pub fn compile(ws_routes: &[WsRouteDecl]) -> Self {
        let routes = ws_routes.iter().map(|r| Arc::new(r.clone())).collect();
        Self { routes }
    }

    pub fn find(&self, path: &str) -> Option<(Arc<WsRouteDecl>, HashMap<String, String>)> {
        for route in &self.routes {
            if let Some(params) = match_ws_path(&route.path, path) {
                return Some((route.clone(), params));
            }
        }
        None
    }
}

fn match_ws_path(pattern: &str, path: &str) -> Option<HashMap<String, String>> {
    let pat: Vec<&str> = pattern.split('/').collect();
    let seg: Vec<&str> = path.split('/').collect();
    if pat.len() != seg.len() {
        return None;
    }
    let mut params = HashMap::new();
    for (p, s) in pat.iter().zip(seg.iter()) {
        if p.starts_with('{') && p.ends_with('}') {
            params.insert(p[1..p.len() - 1].to_string(), s.to_string());
        } else if p != s {
            return None;
        }
    }
    Some(params)
}

// ── Shared State ──────────────────────────────────────────────

/// Capacity of the per-room broadcast ring (slots × payload).  All subscribers
/// share a single ring instead of each holding their own queue — this is the
/// uWebSockets-equivalent topic model.  Slow consumers `Lagged` (drop oldest)
/// rather than growing memory linearly in receiver count.
const ROOM_BUS_CAP: usize = 16384;

/// Payload published into a room's shared ring.  Carries the originating
/// connection id and the per-publish `publish_self` flag so each receiver's
/// forwarder can locally decide whether to forward to its own sink.  Cheap
/// to clone (`Utf8Bytes` is refcounted).
#[derive(Clone)]
pub struct BroadcastFrame {
    pub sender_cid: u64,
    pub publish_self: bool,
    pub payload: tungstenite::Utf8Bytes,
}

/// A room is a single shared broadcast ring plus a member set.  Each member
/// has a per-connection forwarder task that drains the ring into the
/// connection's outbound mpsc.  Memory is `O(ROOM_BUS_CAP × payload)` per
/// room, not `O(members × bound × payload)`.
pub struct RoomBus {
    pub bus: tokio::sync::broadcast::Sender<BroadcastFrame>,
    /// `cid → JoinHandle` for the forwarder task draining the ring into
    /// that connection's outbound channel.  Aborting the handle is the only
    /// way to stop forwarding without dropping the entire room.
    pub members: HashMap<u64, tokio::task::JoinHandle<()>>,
}

pub struct WsSharedState {
    /// RwLock: broadcasts hold a shared read lock and can run concurrently;
    /// joins/leaves take exclusive write.  parking_lot's RwLock is ~2× faster
    /// uncontended and avoids `std::sync::Mutex` poisoning ceremony.  The
    /// broadcast hot path used to serialize all 32 workers on a single
    /// `std::sync::Mutex` → this was the biggest source of per-window
    /// throughput variance.
    pub rooms: parking_lot::RwLock<HashMap<String, RoomBus>>,
    shutdown_tx: tokio::sync::watch::Sender<bool>,
    shutdown_rx: tokio::sync::watch::Receiver<bool>,
}

impl Default for WsSharedState {
    fn default() -> Self {
        Self::new()
    }
}

impl WsSharedState {
    pub fn new() -> Self {
        let (tx, rx) = tokio::sync::watch::channel(false);
        Self {
            rooms: parking_lot::RwLock::new(HashMap::new()),
            shutdown_tx: tx,
            shutdown_rx: rx,
        }
    }

    /// Signal all active WebSocket connections to send close frames.
    pub fn signal_shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Clone a receiver to watch for shutdown inside a connection loop.
    pub fn subscribe_shutdown(&self) -> tokio::sync::watch::Receiver<bool> {
        self.shutdown_rx.clone()
    }
}

// ── Connection IDs ────────────────────────────────────────────

static NEXT_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_conn_id() -> u64 {
    NEXT_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

// ── Upgrade detection ─────────────────────────────────────────

pub fn is_ws_upgrade(req: &hyper::Request<hyper::body::Incoming>) -> bool {
    req.headers()
        .get(hyper::header::UPGRADE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("websocket"))
}

// ── Upgrade handler ───────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
pub async fn handle_ws_upgrade(
    req: hyper::Request<hyper::body::Incoming>,
    route: Arc<WsRouteDecl>,
    path_params: HashMap<String, String>,
    query: Option<String>,
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<ryo_runtime::exec::VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    shared: Arc<WsSharedState>,
    server_state: Option<Arc<HashMap<String, Value>>>,
    server_state_value: Option<Value>,
    module_bindings: Vec<(String, Vec<String>)>,
    jit_cache: Option<Arc<ryo_jit::JitCache>>,
    event_bus: Option<ryo_runtime::event_bus::EventBus>,
    ws_config: crate::http::ServerWebSocketConfig,
) -> hyper::Response<http_body_util::combinators::BoxBody<bytes::Bytes, std::convert::Infallible>> {
    use hyper::header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE};

    let key = req
        .headers()
        .get(SEC_WEBSOCKET_KEY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let accept = accept_key(&key);
    let on_upgrade = hyper::upgrade::on(req);
    let cid = next_conn_id();

    tokio::spawn(async move {
        match on_upgrade.await {
            Ok(upgraded) => {
                let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
                    hyper_util::rt::TokioIo::new(upgraded),
                    tungstenite::protocol::Role::Server,
                    None,
                )
                .await;
                drive(
                    ws,
                    cid,
                    route,
                    path_params,
                    query,
                    funcs,
                    resolutions,
                    call_resolutions,
                    shared,
                    server_state,
                    server_state_value,
                    module_bindings,
                    jit_cache,
                    event_bus,
                    ws_config,
                )
                .await;
            }
            Err(e) => eprintln!("ws upgrade error: {e}"),
        }
    });

    hyper::Response::builder()
        .status(hyper::StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header(SEC_WEBSOCKET_ACCEPT, accept)
        .body(
            http_body_util::Full::new(bytes::Bytes::new())
                .map_err(|n| match n {})
                .boxed(),
        )
        .unwrap_or_else(|_| {
            hyper::Response::builder()
                .status(hyper::StatusCode::INTERNAL_SERVER_ERROR)
                .body(
                    http_body_util::Full::new(bytes::Bytes::from("WebSocket upgrade failed"))
                        .map_err(|n| match n {})
                        .boxed(),
                )
                .expect("fallback response")
        })
}

fn accept_key(key: &str) -> String {
    tungstenite::handshake::derive_accept_key(key.as_bytes())
}

// ── GQ9.6: graphql-ws (graphql-transport-ws) upgrade handler ────────────────

/// Handle a WebSocket upgrade for a GraphQL endpoint using the
/// graphql-transport-ws protocol (graphql-ws).
pub async fn handle_graphql_ws_upgrade(
    req: hyper::Request<hyper::body::Incoming>,
    decl: ryo_compiler::ast::GraphqlDecl,
    init_timeout_ms: Option<u64>,
) -> hyper::Response<http_body_util::combinators::BoxBody<bytes::Bytes, std::convert::Infallible>> {
    use hyper::header::{CONNECTION, SEC_WEBSOCKET_ACCEPT, SEC_WEBSOCKET_KEY, UPGRADE};

    let ws_protocol = req
        .headers()
        .get("sec-websocket-protocol")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let key = req
        .headers()
        .get(SEC_WEBSOCKET_KEY)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let accept = accept_key(&key);
    let on_upgrade = hyper::upgrade::on(req);
    let decl = Arc::new(decl);

    tokio::spawn({
        let decl = decl.clone();
        async move {
            match on_upgrade.await {
                Ok(upgraded) => {
                    let ws = tokio_tungstenite::WebSocketStream::from_raw_socket(
                        hyper_util::rt::TokioIo::new(upgraded),
                        tungstenite::protocol::Role::Server,
                        None,
                    )
                    .await;
                    drive_graphql_ws(ws, decl, init_timeout_ms).await;
                }
                Err(e) => eprintln!("[graphql-ws] upgrade error: {e}"),
            }
        }
    });

    let mut builder = hyper::Response::builder()
        .status(hyper::StatusCode::SWITCHING_PROTOCOLS)
        .header(UPGRADE, "websocket")
        .header(CONNECTION, "Upgrade")
        .header(SEC_WEBSOCKET_ACCEPT, accept);
    if ws_protocol.contains("graphql-transport-ws") {
        builder = builder.header("sec-websocket-protocol", "graphql-transport-ws");
    }
    builder
        .body(
            http_body_util::Full::new(bytes::Bytes::new())
                .map_err(|n| match n {})
                .boxed(),
        )
        .unwrap_or_else(|_| {
            hyper::Response::builder()
                .status(hyper::StatusCode::INTERNAL_SERVER_ERROR)
                .body(
                    http_body_util::Full::new(bytes::Bytes::from("graphql-ws upgrade failed"))
                        .map_err(|n| match n {})
                        .boxed(),
                )
                .unwrap()
        })
}

/// Main connection loop for graphql-transport-ws.
/// Uses `execute_request` (sync) via `spawn_blocking` to avoid Send issues
/// with the async executor.
async fn drive_graphql_ws(
    ws: tokio_tungstenite::WebSocketStream<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>,
    decl: Arc<ryo_compiler::ast::GraphqlDecl>,
    init_timeout_ms: Option<u64>,
) {
    use crate::graphql_exec;
    let (mut sink, mut stream) = ws.split();
    let wait_for_init = async {
        while let Some(msg) = stream.next().await {
            match msg {
                Ok(tungstenite::Message::Text(text)) => {
                    if let Ok(graphql_exec::GraphqlWsMessage::ConnectionInit { .. }) =
                        graphql_exec::parse_graphql_ws_message(&text)
                    {
                        return true;
                    }
                }
                Ok(tungstenite::Message::Close(_)) | Err(_) => return false,
                _ => {}
            }
        }
        false
    };

    let init_ok = if let Some(ms) = init_timeout_ms {
        tokio::time::timeout(tokio::time::Duration::from_millis(ms), wait_for_init)
            .await
            .unwrap_or(false)
    } else {
        wait_for_init.await
    };

    match init_ok {
        true => {
            let ack = graphql_exec::graphql_ws_connection_ack();
            let _ = sink.send(tungstenite::Message::Text(ack.into())).await;
        }
        false => {
            let _ = sink
                .send(tungstenite::Message::Close(Some(CloseFrame {
                    code: CloseCode::Protocol,
                    reason: "Connection initialization failed".into(),
                })))
                .await;
            return;
        }
    }

    while let Some(msg) = stream.next().await {
        match msg {
            Ok(tungstenite::Message::Text(text)) => {
                match graphql_exec::parse_graphql_ws_message(&text) {
                    Ok(graphql_exec::GraphqlWsMessage::Subscribe {
                        id,
                        query,
                        variables,
                        operation_name,
                    }) => {
                        let decl_ref = decl.clone();
                        let frames = tokio::task::spawn_blocking(move || {
                            let _drain_gc = ryo_value::gc::DrainGcOnDrop;
                            graphql_ws_subscribe_sync(
                                &decl_ref,
                                &id,
                                &query,
                                variables.as_ref(),
                                operation_name.as_deref(),
                            )
                        })
                        .await
                        .unwrap_or_default();
                        for frame in frames {
                            if sink
                                .send(tungstenite::Message::Text(frame.into()))
                                .await
                                .is_err()
                            {
                                return;
                            }
                        }
                    }
                    Ok(graphql_exec::GraphqlWsMessage::Complete { .. }) => {}
                    Ok(graphql_exec::GraphqlWsMessage::Ping { payload }) => {
                        let pong = graphql_exec::graphql_ws_pong(payload.as_ref());
                        let _ = sink.send(tungstenite::Message::Text(pong.into())).await;
                    }
                    Ok(graphql_exec::GraphqlWsMessage::Pong { .. }) => {}
                    Ok(graphql_exec::GraphqlWsMessage::ConnectionInit { .. }) => {
                        let _ = sink
                            .send(tungstenite::Message::Close(Some(CloseFrame {
                                code: CloseCode::Protocol,
                                reason: "Too many initialisation requests".into(),
                            })))
                            .await;
                        return;
                    }
                    Err(e) => {
                        eprintln!("[graphql-ws] bad message: {}", e);
                    }
                }
            }
            Ok(tungstenite::Message::Close(_)) | Err(_) => break,
            Ok(tungstenite::Message::Ping(data)) => {
                let _ = sink.send(tungstenite::Message::Pong(data)).await;
            }
            _ => {}
        }
    }
}

/// Sync helper for graphql-ws subscribe — runs `execute_request` (no async executor needed).
fn graphql_ws_subscribe_sync(
    decl: &ryo_compiler::ast::GraphqlDecl,
    id: &str,
    query: &str,
    variables: Option<&serde_json::Map<String, serde_json::Value>>,
    operation_name: Option<&str>,
) -> Vec<String> {
    use crate::graphql_exec;
    let request = crate::graphql::GraphqlHttpRequest {
        query: query.to_string(),
        operation_name: operation_name.map(|s| s.to_string()),
        variables: variables.cloned(),
    };
    let result = graphql_exec::execute_request(decl, &request);

    let has_errors = result
        .get("errors")
        .and_then(|e| e.as_array())
        .is_some_and(|a| !a.is_empty());
    let has_data = result.get("data").is_some();

    if has_errors && !has_data {
        let errors = result
            .get("errors")
            .and_then(|e| e.as_array())
            .cloned()
            .unwrap_or_default();
        vec![graphql_exec::graphql_ws_error(id, &errors)]
    } else {
        vec![
            graphql_exec::graphql_ws_next(id, &result),
            graphql_exec::graphql_ws_complete(id),
        ]
    }
}

// ── Sink type alias ───────────────────────────────────────────

type Sink = futures_util::stream::SplitSink<
    tokio_tungstenite::WebSocketStream<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>,
    tungstenite::Message,
>;

// ── Main connection loop ──────────────────────────────────────

async fn drive(
    ws: tokio_tungstenite::WebSocketStream<hyper_util::rt::TokioIo<hyper::upgrade::Upgraded>>,
    cid: u64,
    route: Arc<WsRouteDecl>,
    pp: HashMap<String, String>,
    query: Option<String>,
    funcs: Arc<FunctionRegistry>,
    res: Arc<[Option<ryo_runtime::exec::VarRef>]>,
    call_res: Arc<[Option<usize>]>,
    shared: Arc<WsSharedState>,
    srv_state: Option<Arc<HashMap<String, Value>>>,
    srv_state_value: Option<Value>,
    mod_bind: Vec<(String, Vec<String>)>,
    jit_cache: Option<Arc<ryo_jit::JitCache>>,
    event_bus: Option<ryo_runtime::event_bus::EventBus>,
    ws_config: crate::http::ServerWebSocketConfig,
) {
    let (tx, mut rx) = ws.split();
    let tx = Arc::new(Mutex::new(tx));
    let qm = crate::query::parse_query(&query.unwrap_or_default());
    let rooms: Arc<std::sync::Mutex<Vec<String>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
    // Per-connection channel: broadcast forwarder tasks write here; drive() reads and sends to WS.
    let (conn_tx, mut conn_rx) = ws_outbound_channel(ws_config.conn_channel_size);
    let mut shutdown_rx = shared.subscribe_shutdown();

    // ── Event bus subscriptions for `on EventName(e)` handlers ──
    // Collect all distinct event names from Subscribe handlers, subscribe to
    // the event bus, and merge into a single receiver for the select loop.
    let mut event_rx: Option<WsEventRx> = None;
    if let Some(ref bus) = event_bus {
        let mut subscribed: std::collections::HashSet<String> = std::collections::HashSet::new();
        for h in &route.handlers {
            if let WsEventKind::Subscribe(ref name) = h.event {
                subscribed.insert(name.clone());
            }
        }
        if !subscribed.is_empty() {
            let (merged_tx, merged_rx) = ws_event_channel(ws_config.event_channel_size);
            for name in &subscribed {
                let mut sub_rx = bus.subscribe(name.as_str());
                let fwd_tx = merged_tx.clone();
                tokio::spawn(async move {
                    while let Some(ev) = sub_rx.recv().await {
                        if !fwd_tx.send(ev).await {
                            break;
                        }
                    }
                });
            }
            // Drop the original merged_tx so the merged_rx closes when all forwarders stop.
            drop(merged_tx);
            event_rx = Some(merged_rx);
        }
    }

    // ── Upgrade block ──
    if route.upgrade.is_some()
        && let Some((_code, reason)) = run_block_upgrade(
            &route,
            cid,
            &pp,
            &qm,
            &funcs,
            &res,
            &call_res,
            &srv_state,
            &srv_state_value,
            &mod_bind,
        )
        .await
    {
        eprintln!("ws rejected: {reason}");
        let mut sink = tx.lock().await;
        let _ = sink
            .send(tungstenite::Message::Close(Some(CloseFrame {
                code: CloseCode::Policy,
                reason: reason.into(),
            })))
            .await;
        return;
    }

    // ── on open ──
    fire(
        &route,
        WsEventKind::Open,
        Value::null(),
        cid,
        &pp,
        &qm,
        &funcs,
        &res,
        &call_res,
        &tx,
        &shared,
        &rooms,
        &srv_state,
        &srv_state_value,
        &mod_bind,
        &conn_tx,
        &jit_cache,
    )
    .await;

    // ── Message loop ──
    loop {
        tokio::select! {
            biased;
            result = rx.next() => {
                match result {
                    Some(Ok(msg)) => {
                        if !on_msg(
                            msg, &route, cid, &pp, &qm, &funcs, &res, &call_res, &tx, &shared,
                            &rooms, &srv_state, &srv_state_value, &mod_bind, &conn_tx, &jit_cache,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    Some(Err(e)) => {
                        fire(
                            &route,
                            WsEventKind::Error,
                            err_val(&e.to_string()),
                            cid,
                            &pp,
                            &qm,
                            &funcs,
                            &res,
                            &call_res,
                            &tx,
                            &shared,
                            &rooms,
                            &srv_state,
                            &srv_state_value,
                            &mod_bind,
                            &conn_tx,
                            &jit_cache,
                        )
                        .await;
                        break;
                    }
                    None => break,
                }
            }
            // Drain broadcast messages — batch feed + single flush
            Some(text) = conn_rx.recv() => {
                let mut sink = tx.lock().await;
                let _ = sink.feed(tungstenite::Message::Text(text)).await;
                // Drain any additional queued messages without waiting
                while let Ok(more) = conn_rx.try_recv() {
                    let _ = sink.feed(tungstenite::Message::Text(more)).await;
                }
                let _ = sink.flush().await;
            }
            // Dispatch events from the event bus to `on EventName(e)` handlers
            Some(pending) = async {
                match event_rx.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending::<Option<ryo_runtime::exec::PendingEvent>>().await,
                }
            } => {
                let event_name = pending.event_name.clone();
                let event_val = send_fields_to_value(&pending.fields);
                fire(
                    &route,
                    WsEventKind::Subscribe(event_name),
                    event_val,
                    cid,
                    &pp,
                    &qm,
                    &funcs,
                    &res,
                    &call_res,
                    &tx,
                    &shared,
                    &rooms,
                    &srv_state,
                    &srv_state_value,
                    &mod_bind,
                    &conn_tx,
                    &jit_cache,
                )
                .await;
            }
            // Server shutdown — send close frame and exit
            _ = shutdown_rx.changed() => {
                let mut sink = tx.lock().await;
                let _ = sink.send(tungstenite::Message::Close(Some(CloseFrame {
                    code: CloseCode::Away,
                    reason: "server shutting down".into(),
                }))).await;
                break;
            }
        }

        // Drive the cycle collector from the connection loop. Every message
        // handler (`on_msg`/`fire`) allocates GC containers (the `msg`/event
        // maps + whatever the user block builds) into this worker thread's
        // thread-local GEN0. With thread-per-core (`new_current_thread` +
        // SO_REUSEPORT), a WS connection is pinned to one worker that never
        // runs the HTTP dispatch path, so `collect_if_needed` is otherwise
        // never called here. Without this, each message leaks its container's
        // `Arc` backing block (the GEN0 `Weak` pins the allocation even after
        // strong refs drop) → unbounded RSS that plateaus after the load ends.
        // Threshold-gated (~2ns under threshold); mirrors the parallel-worker
        // drive in `exec/iter.rs`.
        ryo_value::gc::collect_if_needed();
    }

    // Flush the final sub-threshold batch so a quiet connection doesn't leave
    // its registry uncollected for the life of the (pooled) worker thread.
    ryo_value::gc::collect_cycles();

    // ── Cleanup block ──
    if route.cleanup.is_some() {
        run_block_cleanup(
            &route,
            cid,
            &pp,
            &qm,
            &funcs,
            &res,
            &call_res,
            &srv_state,
            &srv_state_value,
            &mod_bind,
        )
        .await;
    }

    // Leave all rooms — abort this connection's forwarder in each room and
    // drop the room entirely when no members remain (closes the broadcast
    // Sender, any in-flight forwarders see RecvError::Closed and exit).
    let my_rooms = rooms.lock().unwrap();
    let mut room_map = shared.rooms.write();
    for r in my_rooms.iter() {
        if let Some(bus_entry) = room_map.get_mut(r) {
            if let Some(handle) = bus_entry.members.remove(&cid) {
                handle.abort();
            }
            if bus_entry.members.is_empty() {
                room_map.remove(r);
            }
        }
    }
}

// ── Message dispatch ──────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn on_msg(
    msg: tungstenite::Message,
    route: &Arc<WsRouteDecl>,
    cid: u64,
    pp: &HashMap<String, String>,
    qm: &HashMap<String, String>,
    funcs: &Arc<FunctionRegistry>,
    res: &Arc<[Option<ryo_runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    tx: &Arc<Mutex<Sink>>,
    shared: &Arc<WsSharedState>,
    rooms: &Arc<std::sync::Mutex<Vec<String>>>,
    srv: &Option<Arc<HashMap<String, Value>>>,
    srv_state_value: &Option<Value>,
    mb: &[(String, Vec<String>)],
    conn_tx: &WsOutboundTx,
    jit_cache: &Option<Arc<ryo_jit::JitCache>>,
) -> bool {
    match msg {
        tungstenite::Message::Text(t) => {
            let s = t.to_string();
            if route.handlers.iter().any(|h| h.event == WsEventKind::Json)
                && let Ok(j) = serde_json::from_str::<serde_json::Value>(&s)
            {
                fire(
                    route,
                    WsEventKind::Json,
                    json_to_ryo(&j),
                    cid,
                    pp,
                    qm,
                    funcs,
                    res,
                    call_res,
                    tx,
                    shared,
                    rooms,
                    srv,
                    srv_state_value,
                    mb,
                    conn_tx,
                    jit_cache,
                )
                .await;
            }
            fire(
                route,
                WsEventKind::Text,
                Value::str(&s),
                cid,
                pp,
                qm,
                funcs,
                res,
                call_res,
                tx,
                shared,
                rooms,
                srv,
                srv_state_value,
                mb,
                conn_tx,
                jit_cache,
            )
            .await;
            if route
                .handlers
                .iter()
                .any(|h| h.event == WsEventKind::Message)
            {
                fire(
                    route,
                    WsEventKind::Message,
                    msg_val(&s, "text"),
                    cid,
                    pp,
                    qm,
                    funcs,
                    res,
                    call_res,
                    tx,
                    shared,
                    rooms,
                    srv,
                    srv_state_value,
                    mb,
                    conn_tx,
                    jit_cache,
                )
                .await;
            }
            true
        }
        tungstenite::Message::Binary(d) => {
            let v = bin_msg_val(d.len());
            fire(
                route,
                WsEventKind::Binary,
                v.clone(),
                cid,
                pp,
                qm,
                funcs,
                res,
                call_res,
                tx,
                shared,
                rooms,
                srv,
                srv_state_value,
                mb,
                conn_tx,
                jit_cache,
            )
            .await;
            if route
                .handlers
                .iter()
                .any(|h| h.event == WsEventKind::Message)
            {
                fire(
                    route,
                    WsEventKind::Message,
                    v,
                    cid,
                    pp,
                    qm,
                    funcs,
                    res,
                    call_res,
                    tx,
                    shared,
                    rooms,
                    srv,
                    srv_state_value,
                    mb,
                    conn_tx,
                    jit_cache,
                )
                .await;
            }
            true
        }
        tungstenite::Message::Ping(d) => {
            {
                let mut s = tx.lock().await;
                let _ = s.send(tungstenite::Message::Pong(d.clone())).await;
            }
            fire(
                route,
                WsEventKind::Ping,
                Value::str(String::from_utf8_lossy(&d)),
                cid,
                pp,
                qm,
                funcs,
                res,
                call_res,
                tx,
                shared,
                rooms,
                srv,
                srv_state_value,
                mb,
                conn_tx,
                jit_cache,
            )
            .await;
            true
        }
        tungstenite::Message::Pong(d) => {
            fire(
                route,
                WsEventKind::Pong,
                Value::str(String::from_utf8_lossy(&d)),
                cid,
                pp,
                qm,
                funcs,
                res,
                call_res,
                tx,
                shared,
                rooms,
                srv,
                srv_state_value,
                mb,
                conn_tx,
                jit_cache,
            )
            .await;
            true
        }
        tungstenite::Message::Close(f) => {
            fire(
                route,
                WsEventKind::Close,
                close_val(f.as_ref()),
                cid,
                pp,
                qm,
                funcs,
                res,
                call_res,
                tx,
                shared,
                rooms,
                srv,
                srv_state_value,
                mb,
                conn_tx,
                jit_cache,
            )
            .await;
            false
        }
        _ => true,
    }
}

// ── Block runners ─────────────────────────────────────────────

fn mk_exec(
    funcs: &Arc<FunctionRegistry>,
    res: &Arc<[Option<ryo_runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    srv: &Option<Arc<HashMap<String, Value>>>,
    srv_state_value: &Option<Value>,
    mb: &[(String, Vec<String>)],
    pp: &HashMap<String, String>,
    qm: &HashMap<String, String>,
) -> Executor {
    let mut e = Executor::new_fast(funcs.clone(), res.clone(), call_res.clone());
    e.define_module_bindings(mb);
    if let Some(st) = srv {
        if let Some(state_val) = srv_state_value {
            e.inject_state_fast(st.as_ref(), state_val);
        } else {
            e.inject_state(st.as_ref());
        }
    }
    for (k, v) in pp {
        e.env_set(k, Value::str(v.as_str()));
    }
    for (k, v) in qm {
        e.env_set(k, Value::str(v.as_str()));
    }
    e
}

#[allow(clippy::too_many_arguments)]
async fn run_block_upgrade(
    route: &Arc<WsRouteDecl>,
    cid: u64,
    pp: &HashMap<String, String>,
    qm: &HashMap<String, String>,
    funcs: &Arc<FunctionRegistry>,
    res: &Arc<[Option<ryo_runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    srv: &Option<Arc<HashMap<String, Value>>>,
    srv_state_value: &Option<Value>,
    mb: &[(String, Vec<String>)],
) -> Option<(u16, String)> {
    let (route, pp, qm, funcs, res, call_res, srv, srv_state_value, mb) = (
        route.clone(),
        pp.clone(),
        qm.clone(),
        funcs.clone(),
        res.clone(),
        call_res.clone(),
        srv.clone(),
        srv_state_value.clone(),
        mb.to_vec(),
    );

    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        // Drain this blocking thread's GC registry on task end — see DrainGcOnDrop.
        let _drain_gc = ryo_value::gc::DrainGcOnDrop;
        let mut exec = mk_exec(
            &funcs,
            &res,
            &call_res,
            &srv,
            &srv_state_value,
            &mb,
            &pp,
            &qm,
        );
        if let Some(ref name) = route.ctx_param {
            exec.env_set(name, ctx_val(cid, &pp, &qm));
        }
        let up = route.upgrade.as_ref().unwrap();
        match handle.block_on(exec.execute_block_pub(&up.body)) {
            Ok(v) => {
                if let Some(r) = v.as_response()
                    && r.status >= 400
                {
                    return Some((r.status, r.body.clone()));
                }
                None
            }
            Err(msg) => {
                if msg.starts_with("ws_reject:") {
                    let p: Vec<&str> = msg.splitn(3, ':').collect();
                    let code: u16 = p.get(1).and_then(|s| s.parse().ok()).unwrap_or(403);
                    let reason = p.get(2).unwrap_or(&"Rejected").to_string();
                    Some((code, reason))
                } else {
                    eprintln!("ws upgrade error: {msg}");
                    Some((500, "Internal error".into()))
                }
            }
        }
    })
    .await
    .unwrap_or(None)
}

#[allow(clippy::too_many_arguments)]
async fn run_block_cleanup(
    route: &Arc<WsRouteDecl>,
    cid: u64,
    pp: &HashMap<String, String>,
    qm: &HashMap<String, String>,
    funcs: &Arc<FunctionRegistry>,
    res: &Arc<[Option<ryo_runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    srv: &Option<Arc<HashMap<String, Value>>>,
    srv_state_value: &Option<Value>,
    mb: &[(String, Vec<String>)],
) {
    let (route, pp, qm, funcs, res, call_res, srv, srv_state_value, mb) = (
        route.clone(),
        pp.clone(),
        qm.clone(),
        funcs.clone(),
        res.clone(),
        call_res.clone(),
        srv.clone(),
        srv_state_value.clone(),
        mb.to_vec(),
    );

    let handle = tokio::runtime::Handle::current();
    let _ = tokio::task::spawn_blocking(move || {
        // Drain this blocking thread's GC registry on task end — see DrainGcOnDrop.
        let _drain_gc = ryo_value::gc::DrainGcOnDrop;
        let mut exec = mk_exec(
            &funcs,
            &res,
            &call_res,
            &srv,
            &srv_state_value,
            &mb,
            &pp,
            &qm,
        );
        if let Some(ref name) = route.ctx_param {
            exec.env_set(name, ctx_val(cid, &pp, &qm));
        }
        let blk = route.cleanup.as_ref().unwrap();
        if let Err(e) = handle.block_on(exec.execute_block_pub(blk)) {
            eprintln!("ws cleanup error: {e}");
        }
    })
    .await;
}

// ── Fire event handler ────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
async fn fire(
    route: &WsRouteDecl,
    event: WsEventKind,
    param: Value,
    cid: u64,
    pp: &HashMap<String, String>,
    qm: &HashMap<String, String>,
    funcs: &Arc<FunctionRegistry>,
    res: &Arc<[Option<ryo_runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    tx: &Arc<Mutex<Sink>>,
    shared: &Arc<WsSharedState>,
    rooms: &Arc<std::sync::Mutex<Vec<String>>>,
    srv: &Option<Arc<HashMap<String, Value>>>,
    srv_state_value: &Option<Value>,
    mb: &[(String, Vec<String>)],
    conn_tx: &WsOutboundTx,
    jit_cache: &Option<Arc<ryo_jit::JitCache>>,
) {
    let handlers: Vec<_> = route.handlers.iter().filter(|h| h.event == event).collect();
    if handlers.is_empty() {
        return;
    }

    // Event-bus events (Subscribe) are external — broadcast should include
    // the processing connection since the event didn't originate from it.
    let is_event_bus = matches!(event, WsEventKind::Subscribe(_));

    for h in handlers {
        // Build room_size callback once per handler dispatch
        let shared_for_cb = shared.clone();
        let room_size_fn: Arc<dyn Fn(&str) -> usize + Send + Sync> = Arc::new(move |room: &str| {
            shared_for_cb
                .rooms
                .try_read()
                .and_then(|rooms| rooms.get(room).map(|bus| bus.members.len()))
                .unwrap_or(0)
        });

        // ── JIT fast path (inline — no spawn_blocking overhead) ──
        let jit_fn = jit_cache.as_ref().and_then(|cache| {
            let key = (h.span.start, h.span.end);
            cache.ws_handler_fns.get(&key).copied()
        });

        if let Some(fn_ptr) = jit_fn {
            // Hot WS-message path. Use the worker-pooled JIT context recycler so
            // we don't pay for `memo_fn_ptrs.clone()` + `path_params`/`query_params`
            // HashMap rebuilds on every message — the pool re-points
            // program-constant fields only when the program changes and otherwise
            // just clears + refills the retained maps via `reset_request_state`.
            let (has_memo_fns, memo_fn_ptrs_slice) = jit_cache
                .as_ref()
                .map(|cache| (cache.has_memo_fns, cache.memo_fn_ptrs.as_slice()))
                .unwrap_or((false, &[][..]));
            let ptg = jit_cache
                .as_ref()
                .map(|c| c.parallel_task_groups.clone())
                .unwrap_or_default();
            let cq = jit_cache
                .as_ref()
                .map(|c| c.compiled_queries.clone())
                .unwrap_or_default();
            let mut jit_ctx = acquire_jit_context(
                funcs,
                res,
                call_res,
                pp.iter().map(|(k, v)| (k.clone(), v.clone())),
                qm.iter().map(|(k, v)| (k.clone(), v.clone())),
                Value::null(),
                None,
                has_memo_fns,
                memo_fn_ptrs_slice,
                Some(room_size_fn.clone()),
                &ptg,
                &cq,
                jit_cache,
            );

            let mut arg_values: Vec<Value> = Vec::with_capacity(3);
            arg_values.push(socket_val(cid));
            if route.ctx_param.is_some() {
                arg_values.push(ctx_val(cid, pp, qm));
            }
            if !param.is_null() || h.param.is_some() {
                arg_values.push(param.clone());
            }
            let args: Vec<u64> = arg_values.iter().map(Value::to_bits).collect();

            unsafe {
                fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), args.len() as u32);
            }

            let mut actions = std::mem::take(&mut jit_ctx.ws_actions);
            release_jit_context(jit_ctx);
            if is_event_bus {
                for a in &mut actions {
                    if let WsAction::Broadcast(_, _, ps) = a {
                        *ps = true;
                    }
                }
            }
            apply_actions(actions, cid, tx, shared, rooms, conn_tx).await;
            continue;
        }

        // ── Executor fallback ──
        let (funcs, res, call_res) = (funcs.clone(), res.clone(), call_res.clone());
        let (pp, qm, srv, srv_state_value, mb) = (
            pp.clone(),
            qm.clone(),
            srv.clone(),
            srv_state_value.clone(),
            mb.to_vec(),
        );
        let (ctx_name, h_param, h_body, h_guard) = (
            route.ctx_param.clone(),
            h.param.clone(),
            h.body.clone(),
            h.guard.clone(),
        );
        let param = param.clone();
        let room_size_fn = room_size_fn.clone();

        let handle = tokio::runtime::Handle::current();
        let result = tokio::task::spawn_blocking(move || {
            let _drain = ryo_value::gc::DrainGcOnDrop;
            let mut exec = mk_exec(
                &funcs,
                &res,
                &call_res,
                &srv,
                &srv_state_value,
                &mb,
                &pp,
                &qm,
            );
            exec.room_size_fn = Some(room_size_fn);
            exec.env_set("socket", socket_val(cid));
            if let Some(ref n) = ctx_name {
                exec.env_set(n, ctx_val(cid, &pp, &qm));
            }
            if let Some(ref n) = h_param {
                exec.env_set(n, param);
            }
            // Evaluate where guard (if present) before executing body
            if let Some(ref guard_expr) = h_guard
                && !handle.block_on(exec.eval_guard(guard_expr))
            {
                return Ok(Vec::new()); // Guard failed — skip handler
            }
            match handle.block_on(exec.execute_block_pub(&h_body)) {
                Ok(_) => Ok(exec.take_ws_actions()),
                Err(e) => Err(e),
            }
        })
        .await;

        match result {
            Ok(Ok(mut actions)) => {
                if is_event_bus {
                    for a in &mut actions {
                        if let WsAction::Broadcast(_, _, ps) = a {
                            *ps = true;
                        }
                    }
                }
                apply_actions(actions, cid, tx, shared, rooms, conn_tx).await;
            }
            Ok(Err(e)) => eprintln!("ws handler error ({event}): {e}"),
            Err(e) => eprintln!("ws handler panic ({event}): {e}"),
        }
    }
}

// ── Apply queued actions ──────────────────────────────────────

async fn apply_actions(
    actions: Vec<WsAction>,
    cid: u64,
    tx: &Arc<Mutex<Sink>>,
    shared: &Arc<WsSharedState>,
    rooms: &Arc<std::sync::Mutex<Vec<String>>>,
    conn_tx: &WsOutboundTx,
) {
    let mut needs_flush = false;
    let mut sink: Option<tokio::sync::MutexGuard<'_, Sink>> = None;

    for a in actions {
        match a {
            WsAction::Send(t) => {
                let s = match sink.as_mut() {
                    Some(s) => s,
                    None => sink.insert(tx.lock().await),
                };
                let _ = s.feed(tungstenite::Message::Text(t.into())).await;
                needs_flush = true;
            }
            WsAction::SendJson(j) => {
                let s = match sink.as_mut() {
                    Some(s) => s,
                    None => sink.insert(tx.lock().await),
                };
                let _ = s.feed(tungstenite::Message::Text(j.into())).await;
                needs_flush = true;
            }
            WsAction::Close(code, reason) => {
                let s = match sink.as_mut() {
                    Some(s) => s,
                    None => sink.insert(tx.lock().await),
                };
                let _ = s
                    .send(tungstenite::Message::Close(Some(CloseFrame {
                        code: CloseCode::from(code),
                        reason: reason.into(),
                    })))
                    .await;
            }
            WsAction::Join(room) => {
                let mut rm = shared.rooms.write();
                let bus_entry = rm.entry(room.clone()).or_insert_with(|| RoomBus {
                    bus: tokio::sync::broadcast::channel(ROOM_BUS_CAP).0,
                    members: HashMap::new(),
                });
                if let std::collections::hash_map::Entry::Vacant(e) =
                    bus_entry.members.entry(cid)
                {
                    // Subscribe to the room's shared ring and spawn a forwarder
                    // that drains it into this connection's outbound channel.
                    // Slow consumers see Lagged (drop oldest) — uWS semantics.
                    let mut rx = bus_entry.bus.subscribe();
                    let conn_tx_for_fwd = conn_tx.clone();
                    let my_cid = cid;
                    let handle = tokio::spawn(async move {
                        use tokio::sync::broadcast::error::RecvError;
                        loop {
                            match rx.recv().await {
                                Ok(frame) => {
                                    // Honor `publish_self`: skip frames the
                                    // current connection originated when the
                                    // publisher didn't ask to include itself.
                                    if !frame.publish_self && frame.sender_cid == my_cid {
                                        continue;
                                    }
                                    conn_tx_for_fwd.dispatch(frame.payload);
                                }
                                Err(RecvError::Lagged(_)) => continue,
                                Err(RecvError::Closed) => break,
                            }
                        }
                    });
                    e.insert(handle);
                }
                drop(rm);
                let mut r = rooms.lock().unwrap();
                if !r.contains(&room) {
                    r.push(room);
                }
            }
            WsAction::Leave(room) => {
                {
                    let mut rm = shared.rooms.write();
                    if let Some(bus_entry) = rm.get_mut(&room) {
                        if let Some(handle) = bus_entry.members.remove(&cid) {
                            handle.abort();
                        }
                        if bus_entry.members.is_empty() {
                            rm.remove(&room);
                        }
                    }
                }
                rooms.lock().unwrap().retain(|r| r != &room);
            }
            WsAction::Broadcast(room, msg, publish_self) => {
                // Single send into the room's shared ring.  Every subscribed
                // connection has its own forwarder task that picks up the
                // frame and decides (via `publish_self` + `sender_cid`)
                // whether to forward to its sink.  No per-recipient fan-out
                // here, no per-recipient queue clones — that's the memory win.
                let payload: tungstenite::Utf8Bytes = msg.into();
                let bus = shared
                    .rooms
                    .read()
                    .get(&room)
                    .map(|b| b.bus.clone());
                if let Some(bus) = bus {
                    let _ = bus.send(BroadcastFrame {
                        sender_cid: cid,
                        publish_self,
                        payload,
                    });
                }
            }
            WsAction::Pong(d) => {
                let s = match sink.as_mut() {
                    Some(s) => s,
                    None => sink.insert(tx.lock().await),
                };
                let _ = s
                    .send(tungstenite::Message::Pong(d.into_bytes().into()))
                    .await;
            }
            WsAction::RoomSize(_room) => {}
        }
    }

    // Single flush for all batched send/sendJson frames
    if needs_flush && let Some(ref mut s) = sink {
        let _ = s.flush().await;
    }
}

// ── Value builders ────────────────────────────────────────────

fn ctx_val(cid: u64, pp: &HashMap<String, String>, qm: &HashMap<String, String>) -> Value {
    let mut m = HashMap::new();
    m.insert(K_SOCKET.clone(), socket_val(cid));
    let mut req = HashMap::new();
    let mut q = HashMap::new();
    for (k, v) in qm {
        q.insert(Arc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    req.insert(K_QUERY.clone(), Value::map(q));
    m.insert(K_REQ.clone(), Value::map(req));
    m.insert(K_STATE.clone(), Value::map(ryo_value::value::RyoMap::new()));
    for (k, v) in pp {
        m.insert(Arc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    Value::map(m)
}

fn socket_val(cid: u64) -> Value {
    let mut m = HashMap::new();
    m.insert(K_ID.clone(), Value::number(cid as f64));
    Value::map(m)
}

fn msg_val(text: &str, kind: &str) -> Value {
    let mut m = HashMap::new();
    m.insert(K_KIND.clone(), Value::str(kind));
    m.insert(K_TEXT.clone(), Value::str(text));
    m.insert(K_RAW.clone(), Value::str(text));
    if let Ok(j) = serde_json::from_str::<serde_json::Value>(text) {
        m.insert(K_JSON.clone(), json_to_ryo(&j));
        m.insert(K_KIND.clone(), Value::str("json"));
    } else {
        m.insert(K_JSON.clone(), Value::null());
    }
    Value::map(m)
}

fn bin_msg_val(len: usize) -> Value {
    let mut m = HashMap::new();
    m.insert(K_KIND.clone(), Value::str("binary"));
    m.insert(K_LENGTH.clone(), Value::number(len as f64));
    m.insert(K_TEXT.clone(), Value::null());
    m.insert(K_JSON.clone(), Value::null());
    Value::map(m)
}

fn close_val(f: Option<&CloseFrame>) -> Value {
    let mut m = HashMap::new();
    if let Some(f) = f {
        m.insert(K_CODE.clone(), Value::number(u16::from(f.code) as f64));
        m.insert(
            K_REASON.clone(),
            Value::str::<&str>(f.reason.as_ref()),
        );
        m.insert(K_CLEAN.clone(), Value::bool_(true));
    } else {
        m.insert(K_CODE.clone(), Value::number(1005.0));
        m.insert(K_REASON.clone(), Value::str(""));
        m.insert(K_CLEAN.clone(), Value::bool_(false));
    }
    Value::map(m)
}

fn err_val(message: &str) -> Value {
    let mut m = HashMap::new();
    m.insert(K_MESSAGE.clone(), Value::str(message));
    Value::map(m)
}

fn json_to_ryo(j: &serde_json::Value) -> Value {
    match j {
        serde_json::Value::Null => Value::null(),
        serde_json::Value::Bool(b) => Value::bool_(*b),
        serde_json::Value::Number(n) => Value::number(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::str(s.as_str()),
        serde_json::Value::Array(a) => Value::list(a.iter().map(json_to_ryo).collect()),
        serde_json::Value::Object(o) => {
            let mut m = HashMap::new();
            for (k, v) in o {
                m.insert(Arc::<str>::from(k.as_str()), json_to_ryo(v));
            }
            Value::map(m)
        }
    }
}
