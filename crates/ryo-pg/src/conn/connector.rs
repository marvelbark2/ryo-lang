//! Opening connections.

use std::cell::Cell;
use std::fmt;
use std::future::Future;
use std::io;
use std::sync::Arc;
use std::time::{Duration, Instant};

use postgres_protocol::message::frontend;
use rustls::ClientConfig;
use rustls::pki_types::ServerName;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_rustls::TlsConnector;

use super::channel::{Channel, Counted, Peer};
use super::error::{ConnectError, Stage};
use super::settings::{Address, Settings, Tls};
use super::wire::Wire;
use super::{Conn, auth, tls};
use crate::api::Deadline;

/// Opens connections with one set of settings.
///
/// Made once, when the program starts: it reads the trusted certificates and
/// finds the operating system's user, so that opening a connection reads no
/// file. A clone shares both.
#[derive(Clone)]
pub struct Connector {
    shared: Arc<Shared>,
}

struct Shared {
    settings: Settings,
    user: Box<str>,
    tls: Option<TlsSettings>,
}

struct TlsSettings {
    config: Arc<ClientConfig>,
    name: ServerName<'static>,
}

impl Connector {
    /// Prepares to connect with `settings`. For a TCP address without
    /// `sslmode=disable` this reads the trusted certificates, from the file
    /// that `sslrootcert` names. Without that parameter `SSL_CERT_FILE` names
    /// it; without both it is a bundle at one of the places where Linux
    /// distributions and macOS keep one. Blocking; opens no connection.
    pub fn new(settings: Settings) -> Result<Connector, ConnectError> {
        let user = match settings.user() {
            Some(user) => user.into(),
            None => super::user::current().ok_or(ConnectError::NoUser)?,
        };
        let tls = match (settings.address(), settings.tls()) {
            (Address::Tcp { host, .. }, Tls::Verified) => {
                let name = ServerName::try_from(host.to_string()).map_err(|_| {
                    ConnectError::TlsSettings(
                        "the host of the database URL is not a name that a certificate can carry"
                            .into(),
                    )
                })?;
                Some(TlsSettings {
                    config: tls::client_config(settings.root_cert())?,
                    name,
                })
            }
            _ => None,
        };
        Ok(Connector {
            shared: Arc::new(Shared {
                settings,
                user,
                tls,
            }),
        })
    }

    /// The settings.
    pub fn settings(&self) -> &Settings {
        &self.shared.settings
    }

    /// The user the connections log in as.
    pub fn user(&self) -> &str {
        &self.shared.user
    }

    /// Opens a connection: the socket, TLS, authentication and the startup
    /// exchange, then the check of what the server reports about the session
    /// ([`Conn::check_session`]).
    ///
    /// All of it ends by `deadline` or after the settings' `connect_timeout`,
    /// whichever comes first. Dropping the future closes the socket. Needs a
    /// Tokio runtime with its I/O and time drivers.
    pub async fn connect(&self, deadline: Deadline) -> Result<Conn, ConnectError> {
        self.within(deadline, async |stage, end| {
            let (channel, peer) = self.open_channel(None, stage, end).await?;
            stage.set(Stage::Startup);
            let mut wire = Wire::new(channel);
            let session = auth::log_in(&mut wire, &self.shared.settings, &self.shared.user).await?;
            session.reported.check()?;
            Ok(Conn::new(wire, peer, session))
        })
        .await
    }

    /// Opens a stream to `peer`, the very address another connection was made
    /// to ([`Conn::peer`]), protected as that one is, and stops before the
    /// startup message. This is what a cancel request needs, which is a
    /// message on a connection of its own. Time as for
    /// [`Connector::connect`].
    pub async fn dial(&self, peer: &Peer, deadline: Deadline) -> Result<Channel, ConnectError> {
        self.within(deadline, async |stage, end| {
            let (channel, _) = self.open_channel(Some(peer), stage, end).await?;
            Ok(channel)
        })
        .await
    }

    /// Runs `open` until the deadline.
    async fn within<T>(
        &self,
        deadline: Deadline,
        open: impl AsyncFnOnce(&Cell<Stage>, Instant) -> Result<T, ConnectError>,
    ) -> Result<T, ConnectError> {
        let start = Instant::now();
        let timeout = self.shared.settings.connect_timeout();
        let limit = Deadline::after(start, timeout).min(deadline);
        let end = limit.instant().unwrap_or(start);
        let stage = Cell::new(Stage::Resolving);
        let timed_out = |stage: &Cell<Stage>| ConnectError::TimedOut {
            stage: stage.get(),
            after: end.saturating_duration_since(start),
        };
        if limit.has_passed(start) {
            return Err(timed_out(&stage));
        }
        match tokio::time::timeout_at(end.into(), open(&stage, end)).await {
            Ok(outcome) => outcome,
            Err(_) => Err(timed_out(&stage)),
        }
    }

    async fn open_channel(
        &self,
        peer: Option<&Peer>,
        stage: &Cell<Stage>,
        end: Instant,
    ) -> Result<(Channel, Peer), ConnectError> {
        let address = self.shared.settings.address();
        let unreachable = |error| ConnectError::Unreachable {
            address: address.clone(),
            error,
        };
        let stream = match (address, peer) {
            (_, Some(Peer::Socket(file))) => return connect_socket(file, stage, unreachable).await,
            (Address::Socket { .. }, None) => {
                let file = address.socket_file().unwrap_or_default();
                return connect_socket(&file, stage, unreachable).await;
            }
            (_, Some(Peer::Tcp(peer))) => {
                stage.set(Stage::Connecting);
                TcpStream::connect(peer).await.map_err(unreachable)?
            }
            (Address::Tcp { host, port }, None) => connect_host(host, *port, stage, end)
                .await
                .map_err(unreachable)?,
        };
        let peer = Peer::Tcp(stream.peer_addr().map_err(unreachable)?);
        set_options(&stream).map_err(unreachable)?;
        let stream = Counted::new(stream);
        let channel = match &self.shared.tls {
            None => Channel::tcp(stream),
            Some(tls) => {
                stage.set(Stage::Tls);
                start_tls(stream, tls).await?
            }
        };
        Ok((channel, peer))
    }
}

impl fmt::Debug for Connector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connector")
            .field("settings", &self.shared.settings)
            .field("user", &self.shared.user)
            .finish_non_exhaustive()
    }
}

/// Connects to the first address of `host` that answers. An address that
/// does not answer gets its share of the time left, so that one that is
/// silent does not use up the time of the others. The last one has all of it
/// and no limit of its own: the deadline of the opening ends the wait, and
/// says so.
async fn connect_host(
    host: &str,
    port: u16,
    stage: &Cell<Stage>,
    end: Instant,
) -> io::Result<TcpStream> {
    stage.set(Stage::Resolving);
    let addresses: Vec<_> = tokio::net::lookup_host((host, port)).await?.collect();
    stage.set(Stage::Connecting);
    let mut last = io::Error::new(io::ErrorKind::NotFound, "the host name has no address");
    let count = addresses.len();
    for (tried, address) in addresses.into_iter().enumerate() {
        let connecting = TcpStream::connect(address);
        let outcome = match shares_left(count, tried) {
            1 => connecting.await,
            shares => {
                let left = end.saturating_duration_since(Instant::now());
                in_time(left / shares, connecting).await
            }
        };
        last = match outcome {
            Ok(stream) => return Ok(stream),
            Err(error) => error,
        };
    }
    Err(last)
}

fn shares_left(count: usize, tried: usize) -> u32 {
    u32::try_from(count.saturating_sub(tried).max(1)).unwrap_or(u32::MAX)
}

async fn in_time<T>(
    share: Duration,
    connecting: impl Future<Output = io::Result<T>>,
) -> io::Result<T> {
    match tokio::time::timeout(share, connecting).await {
        Ok(outcome) => outcome,
        Err(_) => Err(io::Error::new(io::ErrorKind::TimedOut, "no answer in time")),
    }
}

#[cfg(unix)]
async fn connect_socket(
    file: &std::path::Path,
    stage: &Cell<Stage>,
    unreachable: impl Fn(io::Error) -> ConnectError,
) -> Result<(Channel, Peer), ConnectError> {
    stage.set(Stage::Connecting);
    let stream = tokio::net::UnixStream::connect(file)
        .await
        .map_err(unreachable)?;
    Ok((Channel::unix(stream), Peer::Socket(file.to_owned())))
}

#[cfg(not(unix))]
async fn connect_socket(
    _: &std::path::Path,
    _: &Cell<Stage>,
    _: impl Fn(io::Error) -> ConnectError,
) -> Result<(Channel, Peer), ConnectError> {
    Err(ConnectError::NoUnixSockets)
}

/// The options of a TCP socket.
fn set_options(stream: &TcpStream) -> io::Result<()> {
    // What is written ends with a whole flight and wants to leave at once.
    stream.set_nodelay(true)?;
    // A commit is awaited without a deadline (§11.5(5)); if the server's
    // machine disappears, keepalive, with the system's times, is what ends
    // the wait.
    keep_alive(stream)
}

#[cfg(unix)]
fn keep_alive(stream: &TcpStream) -> io::Result<()> {
    rustix::net::sockopt::set_socket_keepalive(stream, true)?;
    #[cfg(target_os = "macos")]
    if is_to_this_machine(stream)? {
        rustix::net::sockopt::set_tcp_keepidle(stream, SILENCE_ON_THIS_MAC)?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn keep_alive(_: &TcpStream) -> io::Result<()> {
    Ok(())
}

/// How long a server on this Mac may be silent before the system asks
/// whether its end of the connection is still there. The shortest time that
/// can be set; the question and its answer do not leave the machine.
///
/// With the system's time, which is two hours, a reply could be awaited that
/// long from a server that is gone, for macOS can keep its end from the
/// client. A socket that is closed with something unread, by a server that
/// dies or a proxy that ends, resets the connection. The client does not take
/// that reset if it has yet to acknowledge the last bytes it was sent, which
/// it puts off for a tenth of a second once the connection has been used for
/// a while. And for some 200 ms the system mostly holds back another reset of
/// that connection (as measured; `net.inet.tcp.rst_rlc_bucket_ms` seems to be
/// the setting), so what the client then acknowledges can go unanswered.
/// After that nothing happens by itself: the client has nothing left to send,
/// and its socket stays open. Asked later, the system answers with a reset
/// that is taken.
///
/// It is the server's system that withholds it, so this is for connections
/// within one machine. Unix sockets do not have the fault.
#[cfg(target_os = "macos")]
const SILENCE_ON_THIS_MAC: Duration = Duration::from_secs(1);

/// By a loopback address or by one of its own.
#[cfg(target_os = "macos")]
fn is_to_this_machine(stream: &TcpStream) -> io::Result<bool> {
    let server = stream.peer_addr()?.ip();
    Ok(server.is_loopback() || server == stream.local_addr()?.ip())
}

/// Asks for TLS and runs the handshake.
async fn start_tls(
    mut stream: Counted<TcpStream>,
    tls: &TlsSettings,
) -> Result<Channel, ConnectError> {
    let lost = |error: io::Error| ConnectError::Lost(error.to_string().into());
    let mut request = bytes::BytesMut::new();
    frontend::ssl_request(&mut request);
    stream.write_all(&request).await.map_err(lost)?;
    // The answer is one byte, and an honest server sends nothing after it
    // until it has the client's part of the handshake. Reading more than one
    // byte here is how anything put after it is seen.
    let mut answer = [0; 16];
    let read = stream.read(&mut answer).await.map_err(lost)?;
    match answer[..read] {
        [] => {
            return Err(ConnectError::Lost(
                "the server closed the connection when it was asked for TLS".into(),
            ));
        }
        [b'S'] => {}
        [b'N'] => return Err(ConnectError::TlsRefused),
        [b'S' | b'N', ..] => return Err(ConnectError::BytesBeforeTls),
        // Such as an `ErrorResponse`, of a server that has no process left
        // for the connection. Its text has not come over TLS, so nobody
        // vouches for it and it is not shown.
        _ => {
            return Err(ConnectError::Lost(
                "the server did not say whether it offers TLS".into(),
            ));
        }
    }
    let connector = TlsConnector::from(Arc::clone(&tls.config));
    match connector
        .connect(tls.name.clone(), stream.begin_tls())
        .await
    {
        Ok(stream) => Ok(Channel::tls(stream)),
        Err(error) => Err(tls::handshake_error(&error)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[tokio::test]
    async fn a_socket_sends_at_once_and_notices_a_server_that_is_gone() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await;
        let address = listener.as_ref().unwrap().local_addr().unwrap();
        let stream = TcpStream::connect(address).await.unwrap();
        let alive = || rustix::net::sockopt::socket_keepalive(&stream).unwrap();
        assert!(!stream.nodelay().unwrap() && !alive());
        set_options(&stream).unwrap();
        assert!(stream.nodelay().unwrap() && alive());
        // Here the server is on the same machine.
        #[cfg(target_os = "macos")]
        assert_eq!(
            rustix::net::sockopt::tcp_keepidle(&stream).unwrap(),
            SILENCE_ON_THIS_MAC
        );
    }

    /// Every address of a host gets a part of the time that is left, and the
    /// last one all of it.
    #[test]
    fn the_time_is_shared_among_the_addresses() {
        let shares: Vec<u32> = (0..3).map(|tried| shares_left(3, tried)).collect();
        assert_eq!(shares, [3, 2, 1]);
    }
}
