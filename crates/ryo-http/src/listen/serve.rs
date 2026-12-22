//! From an accepted connection to its protocol driver: TLS when there is an
//! acceptor, then HTTP/2 or HTTP/1.1, on the worker's drain.

use std::future::{Future, poll_fn};
use std::pin::pin;
use std::task::Poll;

use super::Accepted;
use crate::api::{Handler, Scheme};
use crate::limits::ConnectionEnd;
use crate::shutdown::last_look;
use crate::tls::{HandshakeError, Protocol, TlsAcceptor};
use crate::{h1, h2};

/// Serves one accepted connection until it ends, and says why it ended:
/// what an accept loop's `on_accept` spawns for each connection.
///
/// With `tls`, the handshake comes first, within its own timeout, and ALPN
/// picks the driver; requests are then `https` whatever the listener was
/// configured with. A handshake that fails is the error. Without `tls`, the
/// first bytes tell HTTP/2 with prior knowledge from HTTP/1.1.
///
/// Limits and trusted proxies are those the listener was configured with
/// ([`Accepted::config`]). The connection's guard is held until the future
/// completes, so the worker's shutdown waits for it, and reaches it as
/// [`crate::shutdown`] says. A connection still in its handshake when
/// stopping begins is closed at once, unless the rest of the handshake had
/// already arrived: a request may have come right behind it, and is then
/// served.
///
/// ```no_run
/// use std::rc::Rc;
/// use ryo_http::api::Handler;
/// use ryo_http::listen::{WorkerListener, serve};
/// use ryo_http::shutdown::Drain;
/// use ryo_http::tls::TlsAcceptor;
///
/// async fn accept<H: Handler + 'static>(
///     listener: WorkerListener,
///     drain: Drain,
///     tls: Option<TlsAcceptor>,
///     handler: Rc<H>,
/// ) -> std::io::Result<()> {
///     let accept = listener.accept_loop(drain, |accepted| {
///         let (tls, handler) = (tls.clone(), handler.clone());
///         tokio::task::spawn_local(async move {
///             if let Err(e) = serve(accepted, tls.as_ref(), &*handler).await {
///                 eprintln!("{e}");
///             }
///         });
///     });
///     accept.await.map(drop)
/// }
/// ```
pub async fn serve<H: Handler>(
    accepted: Accepted,
    tls: Option<&TlsAcceptor>,
    handler: &H,
) -> Result<ConnectionEnd, HandshakeError> {
    match tls {
        // Boxed: a TLS stream is some hundreds of bytes that a clear-text
        // connection, whose driver runs in place, should not be sized by.
        Some(tls) => Box::pin(serve_tls(accepted, tls, handler)).await,
        None => {
            let Accepted {
                stream,
                info,
                config,
                guard,
            } = accepted;
            Ok(h2::serve_cleartext_drained(stream, &info, &config, handler, guard).await)
        }
    }
}

async fn serve_tls<H: Handler>(
    accepted: Accepted,
    tls: &TlsAcceptor,
    handler: &H,
) -> Result<ConnectionEnd, HandshakeError> {
    let Accepted {
        stream,
        mut info,
        config,
        guard,
    } = accepted;
    info.scheme = Scheme::Https;
    let shaken = {
        let mut stopping = pin!(guard.drain().stopping());
        // Boxed, so that its state is freed before the connection is served.
        let mut handshake = Box::pin(tls.accept(stream));
        let raced = poll_fn(|cx| {
            if stopping.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            handshake.as_mut().poll(cx).map(Some)
        });
        match raced.await {
            Some(shaken) => Some(shaken),
            // The driver looks for the request itself.
            None => last_look(guard.drain(), |cx| handshake.as_mut().poll(cx)).await,
        }
    };
    let Some(shaken) = shaken else {
        return Ok(ConnectionEnd::Shutdown);
    };
    let connection = shaken?;
    let stream = connection.stream;
    Ok(match connection.protocol {
        Protocol::Http2 => h2::serve_drained(stream, &info, &config, handler, guard).await,
        Protocol::Http11 => h1::serve_drained(stream, &info, &config, handler, guard).await,
    })
}
