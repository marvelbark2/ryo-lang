use std::collections::HashMap;
use std::sync::Arc;

use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use tokio::sync::{Mutex, broadcast, mpsc};
use tokio_tungstenite::tungstenite::{
    self,
    protocol::{CloseFrame, frame::coding::CloseCode},
};

use crate::compiler::ast::{WsEventKind, WsRouteDecl};
use crate::runtime::exec::{Executor, WsAction};
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::Value;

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

pub struct WsSharedState {
    pub rooms: Mutex<HashMap<String, broadcast::Sender<BroadcastMsg>>>,
}

impl Default for WsSharedState {
    fn default() -> Self {
        Self::new()
    }
}

impl WsSharedState {
    pub fn new() -> Self {
        Self {
            rooms: Mutex::new(HashMap::new()),
        }
    }
}

#[derive(Clone, Debug)]
pub struct BroadcastMsg {
    pub sender_id: u64,
    pub text: String,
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

pub async fn handle_ws_upgrade(
    req: hyper::Request<hyper::body::Incoming>,
    route: Arc<WsRouteDecl>,
    path_params: HashMap<String, String>,
    query: Option<String>,
    funcs: Arc<FunctionRegistry>,
    resolutions: Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    shared: Arc<WsSharedState>,
    server_state: Option<HashMap<String, Value>>,
    module_bindings: Vec<(String, Vec<String>)>,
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
                    module_bindings,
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
        .unwrap()
}

fn accept_key(key: &str) -> String {
    tungstenite::handshake::derive_accept_key(key.as_bytes())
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
    res: Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_res: Arc<[Option<usize>]>,
    shared: Arc<WsSharedState>,
    srv_state: Option<HashMap<String, Value>>,
    mod_bind: Vec<(String, Vec<String>)>,
) {
    let (tx, mut rx) = ws.split();
    let tx = Arc::new(Mutex::new(tx));
    let qm = crate::server::query::parse_query(&query.unwrap_or_default());
    let rooms: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    // Per-connection channel: broadcast forwarder tasks write here; drive() reads and sends to WS.
    let (conn_tx, mut conn_rx) = mpsc::unbounded_channel::<String>();

    // ── Upgrade block ──
    if route.upgrade.is_some()
        && let Some((_code, reason)) = run_block_upgrade(
            &route, cid, &pp, &qm, &funcs, &res, &call_res, &srv_state, &mod_bind,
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
        &mod_bind,
        &conn_tx,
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
                            &rooms, &srv_state, &mod_bind, &conn_tx,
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
                            &mod_bind,
                            &conn_tx,
                        )
                        .await;
                        break;
                    }
                    None => break,
                }
            }
            // Drain broadcast messages forwarded by room-subscription tasks
            Some(text) = conn_rx.recv() => {
                let mut sink = tx.lock().await;
                let _ = sink.send(tungstenite::Message::Text(text.into())).await;
            }
        }
    }

    // ── Cleanup block ──
    if route.cleanup.is_some() {
        run_block_cleanup(
            &route, cid, &pp, &qm, &funcs, &res, &call_res, &srv_state, &mod_bind,
        )
        .await;
    }

    // Leave all rooms
    let my_rooms = rooms.lock().await;
    let mut room_map = shared.rooms.lock().await;
    for r in my_rooms.iter() {
        if let Some(s) = room_map.get(r)
            && s.receiver_count() == 0 {
                room_map.remove(r);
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
    res: &Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    tx: &Arc<Mutex<Sink>>,
    shared: &Arc<WsSharedState>,
    rooms: &Arc<Mutex<Vec<String>>>,
    srv: &Option<HashMap<String, Value>>,
    mb: &[(String, Vec<String>)],
    conn_tx: &mpsc::UnboundedSender<String>,
) -> bool {
    match msg {
        tungstenite::Message::Text(t) => {
            let s = t.to_string();
            if let Ok(j) = serde_json::from_str::<serde_json::Value>(&s) {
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
                    mb,
                    conn_tx,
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
                mb,
                conn_tx,
            )
            .await;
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
                mb,
                conn_tx,
            )
            .await;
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
                mb,
                conn_tx,
            )
            .await;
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
                mb,
                conn_tx,
            )
            .await;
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
                mb,
                conn_tx,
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
                mb,
                conn_tx,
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
                mb,
                conn_tx,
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
    res: &Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    srv: &Option<HashMap<String, Value>>,
    mb: &[(String, Vec<String>)],
    pp: &HashMap<String, String>,
    qm: &HashMap<String, String>,
) -> Executor {
    let mut e = Executor::new_fast(funcs.clone(), res.clone(), call_res.clone());
    e.define_module_bindings(mb);
    if let Some(st) = srv {
        e.inject_state(st);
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
    res: &Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    srv: &Option<HashMap<String, Value>>,
    mb: &[(String, Vec<String>)],
) -> Option<(u16, String)> {
    let (route, pp, qm, funcs, res, call_res, srv, mb) = (
        route.clone(),
        pp.clone(),
        qm.clone(),
        funcs.clone(),
        res.clone(),
        call_res.clone(),
        srv.clone(),
        mb.to_vec(),
    );

    let handle = tokio::runtime::Handle::current();
    tokio::task::spawn_blocking(move || {
        let mut exec = mk_exec(&funcs, &res, &call_res, &srv, &mb, &pp, &qm);
        if let Some(ref name) = route.ctx_param {
            exec.env_set(name, ctx_val(cid, &pp, &qm));
        }
        let up = route.upgrade.as_ref().unwrap();
        match handle.block_on(exec.execute_block_pub(&up.body)) {
            Ok(v) => {
                if let Some(r) = v.as_response()
                    && r.status >= 400 {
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
    res: &Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    srv: &Option<HashMap<String, Value>>,
    mb: &[(String, Vec<String>)],
) {
    let (route, pp, qm, funcs, res, call_res, srv, mb) = (
        route.clone(),
        pp.clone(),
        qm.clone(),
        funcs.clone(),
        res.clone(),
        call_res.clone(),
        srv.clone(),
        mb.to_vec(),
    );

    let handle = tokio::runtime::Handle::current();
    let _ = tokio::task::spawn_blocking(move || {
        let mut exec = mk_exec(&funcs, &res, &call_res, &srv, &mb, &pp, &qm);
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
    res: &Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_res: &Arc<[Option<usize>]>,
    tx: &Arc<Mutex<Sink>>,
    shared: &Arc<WsSharedState>,
    rooms: &Arc<Mutex<Vec<String>>>,
    srv: &Option<HashMap<String, Value>>,
    mb: &[(String, Vec<String>)],
    conn_tx: &mpsc::UnboundedSender<String>,
) {
    let handlers: Vec<_> = route.handlers.iter().filter(|h| h.event == event).collect();
    if handlers.is_empty() {
        return;
    }

    for h in handlers {
        let (funcs, res, call_res) = (funcs.clone(), res.clone(), call_res.clone());
        let (pp, qm, srv, mb) = (pp.clone(), qm.clone(), srv.clone(), mb.to_vec());
        let (ctx_name, h_param, h_body) =
            (route.ctx_param.clone(), h.param.clone(), h.body.clone());
        let param = param.clone();

        let handle = tokio::runtime::Handle::current();
        let result = tokio::task::spawn_blocking(move || {
            let mut exec = mk_exec(&funcs, &res, &call_res, &srv, &mb, &pp, &qm);
            exec.env_set("socket", socket_val(cid));
            if let Some(ref n) = ctx_name {
                exec.env_set(n, ctx_val(cid, &pp, &qm));
            }
            if let Some(ref n) = h_param {
                exec.env_set(n, param);
            }
            match handle.block_on(exec.execute_block_pub(&h_body)) {
                Ok(_) => Ok(exec.take_ws_actions()),
                Err(e) => Err(e),
            }
        })
        .await;

        match result {
            Ok(Ok(actions)) => apply_actions(actions, cid, tx, shared, rooms, conn_tx).await,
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
    rooms: &Arc<Mutex<Vec<String>>>,
    conn_tx: &mpsc::UnboundedSender<String>,
) {
    for a in actions {
        match a {
            WsAction::Send(t) => {
                let mut s = tx.lock().await;
                let _ = s.send(tungstenite::Message::Text(t.into())).await;
            }
            WsAction::SendJson(j) => {
                let mut s = tx.lock().await;
                let _ = s.send(tungstenite::Message::Text(j.into())).await;
            }
            WsAction::Close(code, reason) => {
                let mut s = tx.lock().await;
                let _ = s
                    .send(tungstenite::Message::Close(Some(CloseFrame {
                        code: CloseCode::from(code),
                        reason: reason.into(),
                    })))
                    .await;
            }
            WsAction::Join(room) => {
                // Get-or-create the broadcast sender and subscribe immediately.
                // Dropping the receiver (as before) means nobody ever receives — fix: keep it.
                let receiver = {
                    let mut rm = shared.rooms.lock().await;
                    let sender = rm.entry(room.clone()).or_insert_with(|| {
                        let (tx, _) = broadcast::channel(256);
                        tx
                    });
                    sender.subscribe()
                };
                {
                    let mut r = rooms.lock().await;
                    if !r.contains(&room) {
                        r.push(room.clone());
                    }
                }
                // Spawn a forwarder: reads from broadcast, writes to this connection's mpsc.
                // Self-terminates when conn_tx is dropped (connection closed) or channel closes.
                let fwd_tx = conn_tx.clone();
                tokio::spawn(async move {
                    let mut recv = receiver;
                    loop {
                        match recv.recv().await {
                            Ok(msg) if msg.sender_id != cid => {
                                if fwd_tx.send(msg.text).is_err() {
                                    break; // Connection closed
                                }
                            }
                            Ok(_) => {} // Skip own messages
                            Err(broadcast::error::RecvError::Closed) => break,
                            Err(broadcast::error::RecvError::Lagged(_)) => {} // Skip lagged
                        }
                    }
                });
            }
            WsAction::Leave(room) => {
                rooms.lock().await.retain(|r| r != &room);
            }
            WsAction::Broadcast(room, msg) => {
                let rm = shared.rooms.lock().await;

                if let Some(s) = rm.get(&room) {
                    let _ = s.send(BroadcastMsg {
                        sender_id: cid,
                        text: msg,
                    });
                } else {
                    eprintln!("ws broadcast error: no such room '{room}'");
                }
            }
            WsAction::Pong(d) => {
                let mut s = tx.lock().await;
                let _ = s
                    .send(tungstenite::Message::Pong(d.into_bytes().into()))
                    .await;
            }
        }
    }
}

// ── Value builders ────────────────────────────────────────────

fn ctx_val(cid: u64, pp: &HashMap<String, String>, qm: &HashMap<String, String>) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::<str>::from("socket"), socket_val(cid));
    let mut req = HashMap::new();
    let mut q = HashMap::new();
    for (k, v) in qm {
        q.insert(Arc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    req.insert(Arc::<str>::from("query"), Value::map(q));
    m.insert(Arc::<str>::from("req"), Value::map(req));
    m.insert(Arc::<str>::from("state"), Value::map(HashMap::new()));
    for (k, v) in pp {
        m.insert(Arc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    Value::map(m)
}

fn socket_val(cid: u64) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::<str>::from("id"), Value::number(cid as f64));
    Value::map(m)
}

fn msg_val(text: &str, kind: &str) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::<str>::from("kind"), Value::str(kind));
    m.insert(Arc::<str>::from("text"), Value::str(text));
    m.insert(Arc::<str>::from("raw"), Value::str(text));
    if let Ok(j) = serde_json::from_str::<serde_json::Value>(text) {
        m.insert(Arc::<str>::from("json"), json_to_ryo(&j));
        m.insert(Arc::<str>::from("kind"), Value::str("json"));
    } else {
        m.insert(Arc::<str>::from("json"), Value::null());
    }
    Value::map(m)
}

fn bin_msg_val(len: usize) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::<str>::from("kind"), Value::str("binary"));
    m.insert(Arc::<str>::from("length"), Value::number(len as f64));
    m.insert(Arc::<str>::from("text"), Value::null());
    m.insert(Arc::<str>::from("json"), Value::null());
    Value::map(m)
}

fn close_val(f: Option<&CloseFrame>) -> Value {
    let mut m = HashMap::new();
    if let Some(f) = f {
        m.insert(
            Arc::<str>::from("code"),
            Value::number(u16::from(f.code) as f64),
        );
        m.insert(
            Arc::<str>::from("reason"),
            Value::str::<&str>(f.reason.as_ref()),
        );
        m.insert(Arc::<str>::from("clean"), Value::bool_(true));
    } else {
        m.insert(Arc::<str>::from("code"), Value::number(1005.0));
        m.insert(Arc::<str>::from("reason"), Value::str(""));
        m.insert(Arc::<str>::from("clean"), Value::bool_(false));
    }
    Value::map(m)
}

fn err_val(message: &str) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::<str>::from("message"), Value::str(message));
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
