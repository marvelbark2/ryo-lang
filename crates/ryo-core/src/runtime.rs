use std::sync::Arc;

/// WebSocket action queued during handler execution.
#[derive(Clone, Debug)]
pub enum WsAction {
    Send(String),
    SendJson(String),
    Close(u16, String),
    Join(String),
    Leave(String),
    Broadcast(String, String, bool),
    RoomSize(String),
    Pong(String),
}

/// Callback to query the number of clients in a WebSocket room.
pub type RoomSizeFn = Arc<dyn Fn(&str) -> usize + Send + Sync>;