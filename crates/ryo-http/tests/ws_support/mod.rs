//! What the WebSocket and disconnect tests share: in `memory` a transport
//! without a network and frames written and read by hand, in `net` a server
//! on real sockets.

#![allow(dead_code, unused_imports, reason = "each test file uses a part of it")]

pub mod memory;
pub mod net;

use std::future::Future;
use std::time::Duration;

use bytes::Bytes;
use ryo_http::ws::{self, Config, Connection, Message, Socket, Text};

pub use memory::*;

/// Runs a test on one thread, with its local tasks, as a worker does.
pub fn run<F: Future>(f: F) -> F::Output {
    execute(false, f)
}

/// The same with a paused clock, which jumps to the next timer whenever
/// nothing else can run: a minute takes no time, and nothing is ever late.
pub fn paused<F: Future>(f: F) -> F::Output {
    execute(true, f)
}

fn execute<F: Future>(paused: bool, f: F) -> F::Output {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(paused)
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        // Hours of a paused clock; a minute of a real one.
        let limit = Duration::from_secs(if paused { 24 * 3600 } else { 60 });
        tokio::time::timeout(limit, f)
            .await
            .expect("the test does not end")
    })
}

pub fn secs(n: u64) -> Duration {
    Duration::from_secs(n)
}

/// Lets every task that can run do so, taking no time.
pub async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

pub fn text(s: &str) -> Message {
    Message::Text(Text::from(s.to_owned()))
}

pub fn binary(b: impl Into<Vec<u8>>) -> Message {
    Message::Binary(Bytes::from(b.into()))
}

/// A connection on a transport made of memory.
pub fn open(config: Config) -> (Client, Socket, Connection) {
    let (client, io, events) = Client::new();
    let (socket, connection) = ws::open(io, events, config);
    (client, socket, connection)
}

/// The same, with its future running in a task of its own.
pub fn start(config: Config) -> (Client, Socket, tokio::task::JoinHandle<ws::Finished>) {
    let (client, socket, connection) = open(config);
    (client, socket, tokio::task::spawn_local(connection))
}
