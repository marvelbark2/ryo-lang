//! Listeners: one socket for each worker thread, the accept loop that feeds
//! the worker's connections, and the operational listener ([`ops`]).
//!
//! # How a server listens
//!
//! [`Listeners::bind`] opens the sockets for `server.listen` (§25.2) before
//! any worker starts, so that an address already in use is reported at
//! once. Each [`WorkerListener`] then moves to its worker thread, which runs
//! a single-threaded executor (D5), and runs [`WorkerListener::accept_loop`]
//! beside its [`WorkerShutdown`](crate::shutdown::WorkerShutdown):
//!
//! ```no_run
//! use std::num::NonZeroUsize;
//! use ryo_http::listen::{ListenConfig, Listeners};
//! use ryo_http::shutdown::{Shutdown, ShutdownConfig};
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let config = ListenConfig::new("0.0.0.0:8080".parse()?, NonZeroUsize::new(4).unwrap());
//! let shutdown = Shutdown::new(ShutdownConfig::default());
//! let mut threads = Vec::new();
//! for listener in Listeners::bind(&config)?.into_workers() {
//!     let shutdown = shutdown.clone();
//!     threads.push(std::thread::spawn(move || {
//!         let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build()?;
//!         let local = tokio::task::LocalSet::new();
//!         local.block_on(&runtime, async move {
//!             let worker = shutdown.worker();
//!             let drain = worker.drain();
//!             tokio::task::spawn_local(listener.accept_loop(drain, |accepted| {
//!                 // hand `accepted` to a connection driver (tls, h1, h2)
//!                 drop(accepted);
//!             }));
//!             std::io::Result::Ok(worker.run().await)
//!         })
//!     }));
//! }
//! # Ok(()) }
//! ```
//!
//! Each accepted connection carries its [`ConnectionInfo`] (a process-wide
//! id, the peer, the local address, the scheme), the worker's
//! [`TrustedProxies`] for [`RequestHead::new`](crate::api::RequestHead::new)
//! (which applies the rules of §25.2; nothing here reads a forwarding
//! header) and a [`ConnectionGuard`] that counts it for the shutdown.
//!
//! # Decisions, and the alternatives rejected
//!
//! 1. **One `SO_REUSEPORT` socket per worker** ([`Distribution::PerWorker`],
//!    the default on Linux): the kernel spreads new connections over the
//!    workers' sockets by their addresses, each worker accepts from its own
//!    queue, and no lock or channel is shared. Rejected: one acceptor
//!    thread handing sockets to workers over channels (a hop and a wake-up
//!    per connection, and 0.1's version dropped connections when a channel
//!    was full); one socket whose clones every worker accepts from (all
//!    workers woken for each connection on some kernels).
//! 2. **One shared socket where `SO_REUSEPORT` does not spread load**
//!    ([`Distribution::Shared`], the default on macOS and the BSDs, where
//!    the last socket bound takes every connection): every worker accepts
//!    from clones of one socket, so the kernel's queue is the back-pressure
//!    and nothing is dropped.
//! 3. **Back-pressure, never accept-and-close.** With
//!    [`ListenConfig::max_connections`], a worker at its limit stops polling
//!    its socket until a connection ends; new connections wait in the
//!    kernel's queue (`backlog`), and past it the kernel's own handling
//!    (SYN retries) applies. Accepting a connection only to close it (0.1's
//!    connection tracker over its limit) was rejected: the client sees a
//!    reset instead of a delay. The limit is per worker: a process-wide
//!    count would need an atomic on every accept and close (D5). §25.2 has
//!    no key for it (SFI-15), so it is set only through this interface.
//! 4. **Accept errors never end the loop.** A pending connection's network
//!    error is skipped; anything else (out of descriptors above all) pauses
//!    the loop for a moment, so it neither spins nor stops serving.
//! 5. **Sockets through rustix.** Setting `SO_REUSEPORT` before `bind`
//!    needs a socket the standard library does not offer. rustix's safe
//!    wrappers open it as an `OwnedFd`, which becomes a
//!    `std::net::TcpListener` without `unsafe` (0.1 called libc directly in
//!    `unsafe` blocks). tokio's `TcpSocket` was rejected: its `listen`
//!    needs the runtime of the thread that calls it, and the sockets are
//!    opened before the workers start.
//! 6. **tokio types in the signatures here.** The transport interface
//!    ([`crate::api`]) names no tokio type; the listener and the TLS
//!    acceptor are the drivers' side of the boundary, where the stream type
//!    is what the protocol drivers read and write.
//! 7. **The operational listener is a separate, single socket** ([`ops`]),
//!    bound to the loopback address unless configured, and served only
//!    behind a token: 0.1's admin listener on every interface without
//!    authentication is closed by default.

mod accept;
pub mod ops;
mod socket;

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::net::TcpStream;

use crate::api::{ConnectionInfo, IpRangeError, Scheme, TrustedProxies};
use crate::shutdown::{ConnectionGuard, Drain};

pub use accept::AcceptReport;

/// The listen backlog asked for: the kernel's queue of connections not yet
/// accepted. Kernels cap it (Linux at `net.core.somaxconn`, 4096 by
/// default); 0.1 asked for the same.
pub const DEFAULT_BACKLOG: u32 = 8192;

/// The configuration key [`trusted_proxies`] reads (§25.2).
pub const TRUSTED_PROXIES_KEY: &str = "server.trusted_proxies";

/// How new connections reach the workers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Distribution {
    /// A socket for each worker, all bound to one address with
    /// `SO_REUSEPORT`; the kernel spreads connections over them.
    PerWorker,
    /// One socket, cloned for each worker; every worker accepts from its one
    /// queue.
    Shared,
}

impl Distribution {
    /// The default for this platform: [`Distribution::PerWorker`] where the
    /// kernel spreads connections over `SO_REUSEPORT` sockets (Linux,
    /// Android), [`Distribution::Shared`] elsewhere.
    pub fn native() -> Distribution {
        if cfg!(any(target_os = "linux", target_os = "android")) {
            Distribution::PerWorker
        } else {
            Distribution::Shared
        }
    }
}

/// How a server listens.
///
/// Fields are public and the struct is `#[non_exhaustive]`: start from
/// [`ListenConfig::new`] and assign.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ListenConfig {
    /// `server.listen` (§25.2). Port 0 asks the system for a free port,
    /// shared by every worker's socket.
    pub addr: SocketAddr,
    /// Worker threads: one socket (or clone) for each.
    pub workers: NonZeroUsize,
    /// How connections reach the workers.
    pub distribution: Distribution,
    /// The listen backlog asked for.
    pub backlog: u32,
    /// Most connections open on one worker; at the limit the worker stops
    /// accepting until one ends (back-pressure). `None`: no limit but the
    /// process's descriptors.
    pub max_connections: Option<NonZeroUsize>,
    /// Whether accepted connections send small writes at once
    /// (`TCP_NODELAY`).
    pub nodelay: bool,
    /// `https` when the connections are handed to a TLS acceptor.
    pub scheme: Scheme,
    /// `server.trusted_proxies` (§25.2), as [`trusted_proxies`] reads it.
    pub proxies: TrustedProxies,
}

impl ListenConfig {
    /// Listening on `addr` with `workers` workers, clear text, and the
    /// defaults: the platform's distribution, [`DEFAULT_BACKLOG`], no
    /// connection limit, `TCP_NODELAY`, no trusted proxy.
    pub fn new(addr: SocketAddr, workers: NonZeroUsize) -> ListenConfig {
        ListenConfig {
            addr,
            workers,
            distribution: Distribution::native(),
            backlog: DEFAULT_BACKLOG,
            max_connections: None,
            nodelay: true,
            scheme: Scheme::Http,
            proxies: TrustedProxies::none(),
        }
    }
}

/// `server.trusted_proxies` could not be read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProxiesError {
    /// The position of the first entry that is not a range, from 0.
    pub index: usize,
    /// Why it is not.
    pub error: IpRangeError,
}

impl fmt::Display for ProxiesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "`{TRUSTED_PROXIES_KEY}`, entry {}: {}",
            self.index + 1,
            self.error
        )
    }
}

impl std::error::Error for ProxiesError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.error)
    }
}

/// Reads `server.trusted_proxies` (§25.2) with the transport interface's
/// own parser ([`TrustedProxies::parse`]), naming the first bad entry.
/// The rules that use the ranges run in
/// [`RequestHead::new`](crate::api::RequestHead::new), once per request.
pub fn trusted_proxies<S: AsRef<str>>(
    entries: impl IntoIterator<Item = S>,
) -> Result<TrustedProxies, ProxiesError> {
    let entries: Vec<S> = entries.into_iter().collect();
    TrustedProxies::parse(entries.iter().map(AsRef::as_ref)).map_err(|error| {
        // `parse` stops at the first bad entry; find which it was.
        let index = entries
            .iter()
            .position(|e| e.as_ref().parse::<crate::api::IpRange>().is_err())
            .unwrap_or(0);
        ProxiesError { index, error }
    })
}

/// A socket could not be opened on an address.
#[derive(Debug)]
pub struct BindError {
    /// The address.
    pub addr: SocketAddr,
    /// What the system said.
    pub source: io::Error,
}

impl fmt::Display for BindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "cannot listen on {}: {}", self.addr, self.source)
    }
}

impl std::error::Error for BindError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.source)
    }
}

static NEXT_CONNECTION: AtomicU64 = AtomicU64::new(1);

/// A connection id unique in the process ([`ConnectionInfo::id`]), shared by
/// every listener and by any other driver that makes connections (an HTTP/3
/// endpoint). Never 0.
pub fn next_connection_id() -> u64 {
    NEXT_CONNECTION.fetch_add(1, Ordering::Relaxed)
}

/// What every worker's socket shares.
#[derive(Debug)]
struct Settings {
    local: SocketAddr,
    max_connections: Option<NonZeroUsize>,
    nodelay: bool,
    scheme: Scheme,
    proxies: TrustedProxies,
}

/// The sockets of one server, one for each worker.
#[derive(Debug)]
pub struct Listeners {
    workers: Vec<WorkerListener>,
    local: SocketAddr,
}

impl Listeners {
    /// Opens the sockets for `config`: with [`Distribution::PerWorker`], one
    /// `SO_REUSEPORT` socket per worker on one address (the first decides
    /// the port when `addr` asks for port 0); with
    /// [`Distribution::Shared`], one socket and a clone per worker.
    pub fn bind(config: &ListenConfig) -> Result<Listeners, BindError> {
        let err = |addr, source| BindError { addr, source };
        let reuse_port = config.distribution == Distribution::PerWorker;
        let first = socket::bind(config.addr, config.backlog, reuse_port)
            .map_err(|e| err(config.addr, e))?;
        let local = first.local_addr().map_err(|e| err(config.addr, e))?;
        let n = config.workers.get();
        let mut sockets = Vec::with_capacity(n);
        sockets.push(first);
        for _ in 1..n {
            let next = match config.distribution {
                Distribution::PerWorker => socket::bind(local, config.backlog, true),
                Distribution::Shared => sockets[0].try_clone(),
            };
            sockets.push(next.map_err(|e| err(local, e))?);
        }
        let settings = Arc::new(Settings {
            local,
            max_connections: config.max_connections,
            nodelay: config.nodelay,
            scheme: config.scheme,
            proxies: config.proxies.clone(),
        });
        let workers = sockets
            .into_iter()
            .enumerate()
            .map(|(worker, socket)| WorkerListener {
                socket,
                worker,
                settings: settings.clone(),
            })
            .collect();
        Ok(Listeners { workers, local })
    }

    /// The address every socket listens on (with the port the system chose,
    /// if `addr` asked for port 0).
    pub fn local_addr(&self) -> SocketAddr {
        self.local
    }

    /// The workers' sockets, in worker order.
    pub fn workers(&self) -> &[WorkerListener] {
        &self.workers
    }

    /// The workers' sockets, to move each to its thread.
    pub fn into_workers(self) -> Vec<WorkerListener> {
        self.workers
    }
}

/// One worker's socket. `Send`: it is opened on the main thread and moved
/// to its worker, where [`WorkerListener::accept_loop`] runs.
#[derive(Debug)]
pub struct WorkerListener {
    socket: std::net::TcpListener,
    worker: usize,
    settings: Arc<Settings>,
}

impl WorkerListener {
    /// The worker's index, from 0.
    pub fn worker(&self) -> usize {
        self.worker
    }

    /// The address the socket listens on.
    pub fn local_addr(&self) -> SocketAddr {
        self.settings.local
    }

    /// Whether the socket has `SO_REUSEPORT` set.
    pub fn reuses_port(&self) -> io::Result<bool> {
        socket::reuses_port(&self.socket)
    }

    /// Accepts connections until the worker begins stopping (§11.8(1)), then
    /// closes the socket and returns what it did. Each connection is handed
    /// to `on_accept`, which starts its driver (typically a local task that
    /// owns the [`Accepted`]).
    ///
    /// Runs on the worker's thread, inside its tokio runtime (the socket is
    /// registered with that runtime's reactor; that failing is the only
    /// error). See [`AcceptReport`] for what an accept error does: none
    /// ends the loop.
    ///
    /// Per connection it costs an id from an atomic counter, the
    /// `TCP_NODELAY` call if configured, a `getsockname` call when the socket
    /// is bound to a wildcard address (the local address differs by
    /// interface), and no allocation.
    pub async fn accept_loop<F>(self, drain: Drain, mut on_accept: F) -> io::Result<AcceptReport>
    where
        F: FnMut(Accepted),
    {
        let mut listener = tokio::net::TcpListener::from_std(self.socket)?;
        let settings = self.settings;
        let proxies = Rc::new(settings.proxies.clone());
        let wildcard = settings.local.ip().is_unspecified();
        let report = accept::run(
            &mut listener,
            &drain,
            settings.max_connections,
            |stream: TcpStream, peer, guard| {
                if settings.nodelay {
                    // Fails only for a connection already gone, whose first
                    // read or write reports it.
                    let _ = stream.set_nodelay(true);
                }
                let local = if wildcard {
                    match stream.local_addr() {
                        Ok(local) => local,
                        // The connection is gone already: drop it.
                        Err(_) => return,
                    }
                } else {
                    settings.local
                };
                let info = ConnectionInfo::new(
                    next_connection_id(),
                    canonical(peer),
                    canonical(local),
                    settings.scheme,
                );
                on_accept(Accepted {
                    stream,
                    info,
                    proxies: proxies.clone(),
                    guard,
                });
            },
        )
        .await;
        Ok(report)
    }
}

/// An IPv4 client on a dual-stack IPv6 socket arrives as an IPv4-mapped
/// address; its socket address is given as IPv4, so that every part of the
/// server sees one form of it.
fn canonical(addr: SocketAddr) -> SocketAddr {
    match addr.ip() {
        IpAddr::V6(v6) => match v6.to_ipv4_mapped() {
            Some(v4) => SocketAddr::new(IpAddr::V4(v4), addr.port()),
            None => addr,
        },
        IpAddr::V4(_) => addr,
    }
}

/// An accepted connection, for its driver.
#[derive(Debug)]
#[non_exhaustive]
pub struct Accepted {
    /// The connection.
    pub stream: TcpStream,
    /// Its id, peer, local address and scheme.
    pub info: ConnectionInfo,
    /// `server.trusted_proxies`, for
    /// [`RequestHead::new`](crate::api::RequestHead::new). Shared by the
    /// worker's connections.
    pub proxies: Rc<TrustedProxies>,
    /// Counts the connection for the shutdown until dropped; the driver
    /// reaches the drain through it.
    pub guard: ConnectionGuard,
}
