//! The cancel request, for a connection that one turn has to itself. Private
//! to the pool until T-PG-04's canceller takes its place.

use std::future::Future;
use std::io::ErrorKind;
use std::pin::Pin;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::worker::Worker;
use crate::api::Deadline;
use crate::conn::Conn;

/// A cancel request under way. It has a life of its own, so that it can go
/// on when the `send` that began it is dropped: a request whose end nobody
/// has seen could stop a later statement.
///
/// Gives whether the request is over, with the server's word for it: the
/// server closes the second connection once it has passed the request on.
pub(super) type Cancelling = Pin<Box<dyn Future<Output = bool>>>;

/// Asks the server to stop what `conn` is running.
pub(super) fn cancel(worker: &Worker, conn: &Conn, within: Duration) -> Cancelling {
    worker.link.counts.cancels.add(1);
    let connector = worker.shared.connector.clone();
    let peer = conn.peer().clone();
    let key = conn.backend_key();
    Box::pin(async move {
        // Behind a pooler that gives none, nothing can be cancelled.
        let Some(key) = key else { return false };
        let limit = Deadline::after(Instant::now(), within);
        let request = async {
            let mut channel = connector.dial(&peer, limit).await.ok()?;
            channel.write_all(&key.cancel_request()).await.ok()?;
            channel.flush().await.ok()?;
            match channel.read(&mut [0]).await {
                Ok(0) => Some(()),
                // Over TLS: the server closes the socket without more words.
                Err(error) if error.kind() == ErrorKind::UnexpectedEof => Some(()),
                _ => None,
            }
        };
        matches!(tokio::time::timeout(within, request).await, Ok(Some(())))
    })
}
