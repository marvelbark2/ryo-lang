use std::collections::HashMap;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll};

use tokio::io::{AsyncRead, AsyncWrite, ReadBuf};
use tokio::net::TcpStream;

#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};

#[cfg(unix)]
fn duplicate_tcp_stream(stream: &TcpStream) -> std::io::Result<std::net::TcpStream> {
    let fd = unsafe { libc::dup(stream.as_raw_fd()) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }

    let std_stream = unsafe { std::net::TcpStream::from_raw_fd(fd) };
    std_stream.set_nonblocking(true)?;
    Ok(std_stream)
}

#[cfg(unix)]
#[derive(Clone, Debug)]
pub struct DisconnectWatcher {
    stream: Arc<std::net::TcpStream>,
}

#[cfg(not(unix))]
#[derive(Clone, Debug)]
pub struct DisconnectWatcher;

pub struct ActiveDisconnectWatch {
    done: Arc<AtomicBool>,
}

impl Drop for ActiveDisconnectWatch {
    fn drop(&mut self) {
        self.done.store(true, Ordering::Relaxed);
    }
}

/// Wraps the dup'd socket so it can be registered with tokio's reactor via
/// `AsyncFd` (which needs an `AsRawFd`). Holds the `Arc` alive for the watch task.
#[cfg(unix)]
struct FdHolder(Arc<std::net::TcpStream>);

#[cfg(unix)]
impl AsRawFd for FdHolder {
    fn as_raw_fd(&self) -> std::os::fd::RawFd {
        self.0.as_raw_fd()
    }
}

impl DisconnectWatcher {
    #[cfg(unix)]
    pub fn from_stream(stream: &TcpStream) -> Option<Self> {
        duplicate_tcp_stream(stream).ok().map(|stream| Self {
            stream: Arc::new(stream),
        })
    }

    #[cfg(not(unix))]
    pub fn from_stream(_stream: &TcpStream) -> Option<Self> {
        None
    }

    #[cfg(unix)]
    pub fn watch_until_drop(&self, closed: Arc<AtomicBool>) -> ActiveDisconnectWatch {
        let done = Arc::new(AtomicBool::new(false));
        let done_for_task = done.clone();
        let stream = self.stream.clone();

        // Async, reactor-driven disconnect watch — no blocking thread, no polling
        // spin. The dup'd fd is registered with tokio's reactor; a peer close (EOF)
        // makes it readable and wakes the task immediately. One lightweight task
        // per active watch instead of one parked OS thread per connection.
        tokio::spawn(async move {
            let async_fd = match tokio::io::unix::AsyncFd::with_interest(
                FdHolder(stream),
                tokio::io::Interest::READABLE,
            ) {
                Ok(fd) => fd,
                Err(_) => return,
            };
            loop {
                if done_for_task.load(Ordering::Relaxed) || closed.load(Ordering::Relaxed) {
                    return;
                }
                let mut guard = match async_fd.readable().await {
                    Ok(guard) => guard,
                    Err(_) => {
                        closed.store(true, Ordering::Relaxed);
                        return;
                    }
                };
                let fd = async_fd.get_ref().0.as_raw_fd();
                let mut buf = [0u8; 1];
                let n = unsafe {
                    libc::recv(
                        fd,
                        buf.as_mut_ptr().cast(),
                        buf.len(),
                        libc::MSG_PEEK | libc::MSG_DONTWAIT,
                    )
                };
                if n == 0 {
                    // Peer closed (EOF).
                    closed.store(true, Ordering::Relaxed);
                    return;
                } else if n > 0 {
                    // Unconsumed inbound data (e.g. a pipelined request) keeps the fd
                    // readable; back off asynchronously to avoid a busy loop. A later
                    // EOF still wakes us via readability.
                    guard.clear_ready();
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                } else {
                    // EWOULDBLOCK / EINTR: spurious readiness; clear and re-arm.
                    guard.clear_ready();
                }
            }
        });

        ActiveDisconnectWatch { done }
    }

    #[cfg(not(unix))]
    pub fn watch_until_drop(&self, _closed: Arc<AtomicBool>) -> ActiveDisconnectWatch {
        ActiveDisconnectWatch {
            done: Arc::new(AtomicBool::new(true)),
        }
    }
}

/// IO wrapper that flips a shared flag when the peer closes or the socket errors.
/// Route execution can poll the same flag and stop CPU/file work early.
pub struct CancelOnDisconnectIo<S> {
    inner: S,
    closed: Arc<AtomicBool>,
}

impl<S> CancelOnDisconnectIo<S> {
    pub fn new(inner: S, closed: Arc<AtomicBool>) -> Self {
        Self { inner, closed }
    }

    #[inline]
    fn mark_closed(&self) {
        self.closed.store(true, Ordering::Relaxed);
    }
}

impl<S: AsyncRead + Unpin> AsyncRead for CancelOnDisconnectIo<S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        match Pin::new(&mut self.inner).poll_read(cx, buf) {
            Poll::Ready(Ok(())) => {
                if buf.filled().len() == before && buf.remaining() > 0 {
                    self.mark_closed();
                }
                Poll::Ready(Ok(()))
            }
            Poll::Ready(Err(err)) => {
                self.mark_closed();
                Poll::Ready(Err(err))
            }
            Poll::Pending => Poll::Pending,
        }
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for CancelOnDisconnectIo<S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        match Pin::new(&mut self.inner).poll_write(cx, buf) {
            Poll::Ready(Ok(0)) => {
                self.mark_closed();
                Poll::Ready(Ok(0))
            }
            Poll::Ready(Ok(n)) => Poll::Ready(Ok(n)),
            Poll::Ready(Err(err)) => {
                self.mark_closed();
                Poll::Ready(Err(err))
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match Pin::new(&mut self.inner).poll_flush(cx) {
            Poll::Ready(Err(err)) => {
                self.mark_closed();
                Poll::Ready(Err(err))
            }
            other => other,
        }
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        match Pin::new(&mut self.inner).poll_shutdown(cx) {
            Poll::Ready(Err(err)) => {
                self.mark_closed();
                Poll::Ready(Err(err))
            }
            other => other,
        }
    }
}

// ── Rate limiter ──────────────────────────────────────────────

/// Simple in-memory per-IP token-bucket rate limiter.
pub struct RateLimiter {
    pub buckets: std::sync::Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>,
    pub max_requests: u32,
    pub window: std::time::Duration,
}

impl RateLimiter {
    pub fn new(max_requests: u32, window: std::time::Duration) -> Self {
        Self {
            buckets: std::sync::Mutex::new(HashMap::new()),
            max_requests,
            window,
        }
    }

    /// Returns `true` if the request is allowed, `false` if rate-limited.
    pub fn check(&self, ip: std::net::IpAddr) -> bool {
        let now = std::time::Instant::now();
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let entry = buckets.entry(ip).or_insert((0, now));
        if now.duration_since(entry.1) >= self.window {
            // Window expired — reset.
            entry.0 = 1;
            entry.1 = now;
            true
        } else if entry.0 < self.max_requests {
            entry.0 += 1;
            true
        } else {
            false
        }
    }

    /// Remove stale entries older than 2× window.
    pub fn cleanup(&self) {
        let cutoff = std::time::Instant::now() - self.window * 2;
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        buckets.retain(|_, (_, ts)| *ts > cutoff);
        // Release backing allocation so peak-burst capacity doesn't inflate RSS.
        buckets.shrink_to_fit();
    }
}

// ── Connection tracker ────────────────────────────────────────

/// Tracks active connections globally and per-IP for back-pressure.
pub struct ConnectionTracker {
    pub total: std::sync::atomic::AtomicUsize,
    pub per_ip: Option<std::sync::Mutex<HashMap<std::net::IpAddr, usize>>>,
    pub max_total: Option<usize>,
    pub max_per_ip: Option<usize>,
}

impl ConnectionTracker {
    pub fn new(max_total: Option<usize>, max_per_ip: Option<usize>) -> Self {
        Self {
            total: std::sync::atomic::AtomicUsize::new(0),
            per_ip: max_per_ip.map(|_| std::sync::Mutex::new(HashMap::new())),
            max_total,
            max_per_ip,
        }
    }

    /// Try to admit a connection. Returns false if limits exceeded.
    pub fn try_admit(&self, ip: std::net::IpAddr) -> bool {
        // Fast path: when per-IP limiting is disabled, avoid the mutex and
        // HashMap entirely. If no global cap is configured, just track count.
        if self.max_per_ip.is_none() {
            let Some(max_total) = self.max_total else {
                self.total
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                return true;
            };
            return self
                .total
                .fetch_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |current| (current < max_total).then_some(current + 1),
                )
                .is_ok();
        }

        let mut per_ip = self
            .per_ip
            .as_ref()
            .expect("per-IP tracker missing while max_conns_per_ip is enabled")
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let current = self.total.load(std::sync::atomic::Ordering::Relaxed);
        if let Some(max_total) = self.max_total
            && current >= max_total
        {
            return false;
        }
        let count = per_ip.entry(ip).or_insert(0);
        if let Some(max_per_ip) = self.max_per_ip
            && *count >= max_per_ip
        {
            return false;
        }
        *count += 1;
        self.total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    }

    /// Release a connection slot.
    pub fn release(&self, ip: std::net::IpAddr) {
        self.total
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        let Some(per_ip) = &self.per_ip else {
            return;
        };
        let mut per_ip = per_ip.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = per_ip.get_mut(&ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                per_ip.remove(&ip);
                // Reclaim capacity after connection bursts.
                per_ip.shrink_to_fit();
            }
        }
    }
}

/// Generate a short request ID (16 hex chars) for X-Request-Id.
pub fn generate_request_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{:08x}{:08x}", (ts >> 16) as u32, seq as u32)
}

const LISTEN_BACKLOG: libc::c_int = 8192;

/// Raise the process file-descriptor limit as high as the OS allows.
/// Similar to what Bun / Node do at startup.
pub fn raise_fd_limit(verbose: bool) {
    #[cfg(unix)]
    {
        use std::io;
        // libc::getrlimit / setrlimit
        let mut rlim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim) == 0 {
                let target = rlim.rlim_max.min(1 << 16); // cap at 65 536
                if rlim.rlim_cur < target {
                    rlim.rlim_cur = target;
                    if libc::setrlimit(libc::RLIMIT_NOFILE, &rlim) == 0 {
                        if verbose {
                            println!("fd limit raised to {target}");
                        }
                    } else {
                        let e = io::Error::last_os_error();
                        eprintln!("warning: could not raise fd limit: {e}");
                    }
                }
            }
        }
    }
}

#[allow(dead_code)]
pub fn bind_worker_listeners(
    addr: SocketAddr,
    num_workers: usize,
    verbose: bool,
) -> std::io::Result<Vec<std::net::TcpListener>> {
    if num_workers == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "num_workers must be > 0",
        ));
    }

    #[cfg(unix)]
    {
        match bind_reuseport_listeners(addr, num_workers) {
            Ok(listeners) => {
                if verbose {
                    eprintln!("[server] SO_REUSEPORT enabled ({num_workers} listeners)");
                }
                return Ok(listeners);
            }
            Err(e) => {
                if verbose {
                    eprintln!(
                        "[server] SO_REUSEPORT unavailable ({e}); falling back to shared listener clones"
                    );
                }
            }
        }
    }

    bind_cloned_listeners(addr, num_workers)
}

pub fn bind_cloned_listeners(
    addr: SocketAddr,
    num_workers: usize,
) -> std::io::Result<Vec<std::net::TcpListener>> {
    let base = bind_listener(addr)?;

    let mut listeners = Vec::with_capacity(num_workers);
    for _ in 1..num_workers {
        listeners.push(base.try_clone()?);
    }
    listeners.push(base);
    Ok(listeners)
}

#[cfg(unix)]
fn bind_listener(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    use std::os::fd::FromRawFd;

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }

    let domain = match addr {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    let fd = unsafe { libc::socket(domain, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let guard = FdGuard(fd);

    let one: libc::c_int = 1;
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            (&one as *const libc::c_int).cast::<libc::c_void>(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }

    bind_sockaddr(fd, addr)?;

    let rc = unsafe { libc::listen(fd, LISTEN_BACKLOG) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }

    let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
    std::mem::forget(guard);
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[cfg(not(unix))]
fn bind_listener(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    let l = std::net::TcpListener::bind(addr)?;
    l.set_nonblocking(true)?;
    Ok(l)
}

#[cfg(unix)]
fn bind_sockaddr(fd: libc::c_int, addr: SocketAddr) -> std::io::Result<()> {
    match addr {
        SocketAddr::V4(addr4) => {
            let mut raw: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            raw.sin_family = libc::AF_INET as libc::sa_family_t;
            set_sockaddr_in_len(&mut raw);
            raw.sin_port = addr4.port().to_be();
            raw.sin_addr = libc::in_addr {
                s_addr: u32::from_ne_bytes(addr4.ip().octets()),
            };
            let rc = unsafe {
                libc::bind(
                    fd,
                    (&raw as *const libc::sockaddr_in).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        SocketAddr::V6(addr6) => {
            let mut raw: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
            raw.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            set_sockaddr_in6_len(&mut raw);
            raw.sin6_port = addr6.port().to_be();
            raw.sin6_flowinfo = addr6.flowinfo();
            raw.sin6_scope_id = addr6.scope_id();
            raw.sin6_addr = libc::in6_addr {
                s6_addr: addr6.ip().octets(),
            };
            let rc = unsafe {
                libc::bind(
                    fd,
                    (&raw as *const libc::sockaddr_in6).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }
    Ok(())
}

#[cfg(unix)]
#[allow(dead_code)]
pub fn bind_reuseport_listeners(
    addr: SocketAddr,
    num_workers: usize,
) -> std::io::Result<Vec<std::net::TcpListener>> {
    let mut listeners = Vec::with_capacity(num_workers);
    for _ in 0..num_workers {
        listeners.push(bind_one_reuseport_listener(addr)?);
    }
    Ok(listeners)
}

/// Bind ONE socket with SO_REUSEPORT + SO_REUSEADDR, then clone it for all
/// workers.  Used on macOS where N separate SO_REUSEPORT sockets all route to
/// the last-bound one.  The single shared accept queue gives even distribution
/// while the reuseport flag avoids EADDRINUSE on quick restarts.
#[cfg(unix)]
#[allow(dead_code)]
pub fn bind_reuseport_shared(
    addr: SocketAddr,
    num_workers: usize,
) -> std::io::Result<Vec<std::net::TcpListener>> {
    let base = bind_one_reuseport_listener(addr)?;
    let mut listeners = Vec::with_capacity(num_workers);
    for _ in 1..num_workers {
        listeners.push(base.try_clone()?);
    }
    listeners.push(base);
    Ok(listeners)
}

#[cfg(unix)]
#[allow(dead_code)]
pub fn bind_one_reuseport_listener(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    use std::os::fd::FromRawFd;

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }

    let domain = match addr {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    let fd = unsafe { libc::socket(domain, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let guard = FdGuard(fd);

    let one: libc::c_int = 1;
    let set_opt = |level: libc::c_int, name: libc::c_int| -> std::io::Result<()> {
        let rc = unsafe {
            libc::setsockopt(
                fd,
                level,
                name,
                (&one as *const libc::c_int).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    };

    set_opt(libc::SOL_SOCKET, libc::SO_REUSEADDR)?;
    set_opt(libc::SOL_SOCKET, libc::SO_REUSEPORT)?;

    bind_sockaddr(fd, addr)?;

    let rc = unsafe { libc::listen(fd, LISTEN_BACKLOG) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }

    let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
    std::mem::forget(guard);
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
pub fn set_sockaddr_in_len(addr: &mut libc::sockaddr_in) {
    addr.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
)))]
pub fn set_sockaddr_in_len(_: &mut libc::sockaddr_in) {}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
pub fn set_sockaddr_in6_len(addr: &mut libc::sockaddr_in6) {
    addr.sin6_len = std::mem::size_of::<libc::sockaddr_in6>() as u8;
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
)))]
pub fn set_sockaddr_in6_len(_: &mut libc::sockaddr_in6) {}

// ── Accept source (dispatch vs direct) ───────────────────────

#[allow(dead_code)]
pub enum AcceptSource {
    Listener(tokio::net::TcpListener),
    Channel(tokio::sync::mpsc::Receiver<(std::net::TcpStream, SocketAddr)>),
    Triage {
        input: tokio::sync::mpsc::Receiver<(std::net::TcpStream, SocketAddr)>,
        pool_senders: Vec<tokio::sync::mpsc::Sender<(std::net::TcpStream, SocketAddr)>>,
        prefixes: Vec<Box<[u8]>>,
        next_pool: std::cell::Cell<usize>,
    },
}

impl AcceptSource {
    pub async fn accept(&mut self) -> std::io::Result<(TcpStream, SocketAddr)> {
        match self {
            AcceptSource::Listener(l) => l.accept().await,
            AcceptSource::Channel(rx) => {
                let (std_stream, addr) = rx.recv().await.ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::BrokenPipe, "acceptor closed")
                })?;
                let stream = TcpStream::from_std(std_stream)?;
                Ok((stream, addr))
            }
            AcceptSource::Triage {
                input,
                pool_senders,
                prefixes,
                next_pool,
            } => loop {
                let (std_stream, addr) = input.recv().await.ok_or_else(|| {
                    std::io::Error::new(std::io::ErrorKind::BrokenPipe, "acceptor closed")
                })?;
                let stream = TcpStream::from_std(std_stream)?;
                let _ = stream.set_nodelay(true);

                let mut peek_buf = [0u8; 128];
                let is_prebuilt = match stream.peek(&mut peek_buf).await {
                    Ok(n) if n > 0 => {
                        let end = peek_buf[..n]
                            .iter()
                            .position(|&b| b == b'\r')
                            .unwrap_or(n);
                        prefixes.iter().any(|p| peek_buf[..end].starts_with(p))
                    }
                    _ => false,
                };

                if is_prebuilt {
                    return Ok((stream, addr));
                }

                let std_stream = stream.into_std()?;
                let idx = next_pool.get();
                let _ = pool_senders[idx].try_send((std_stream, addr));
                let n = pool_senders.len();
                next_pool.set((idx + 1) % n);
            },
        }
    }
}

/// Bind a blocking SO_REUSEADDR listener for the dispatch acceptor thread.
/// Only called on macOS (the single-acceptor dispatch path); on other Unix
/// targets the per-worker `bind_worker_listeners` is used instead, so this is
/// dead there — mirror the `allow` its sibling already carries.
#[cfg(unix)]
#[allow(dead_code)]
pub fn bind_blocking_listener(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }

    let domain = match addr {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    let fd = unsafe { libc::socket(domain, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let guard = FdGuard(fd);

    let one: libc::c_int = 1;
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_REUSEADDR,
            (&one as *const libc::c_int).cast::<libc::c_void>(),
            std::mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }

    bind_sockaddr(fd, addr)?;

    let rc = unsafe { libc::listen(fd, LISTEN_BACKLOG) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }

    let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
    std::mem::forget(guard);
    // Stays blocking — used by the dedicated acceptor thread
    Ok(listener)
}

/// Drive a hyper connection (HTTP/1.1 or HTTP/2, plain or TLS) to completion.
///
/// When `lifetime_timeout` is `Some`, the connection is dropped after that
/// duration regardless of in-flight requests.  This prevents long-lived
/// keep-alive connections from holding worker slots indefinitely.
///
/// Connection errors are filtered through `should_log_connection_error` so
/// benign peer disconnects (keep-alive socket closed mid-parse, incomplete
/// message) are silently discarded while real transport errors are printed.
pub async fn drive_connection<C>(
    conn: C,
    lifetime_timeout: Option<std::time::Duration>,
    peer_ip: std::net::IpAddr,
    proto: &str,
) where
    C: std::future::Future<Output = Result<(), hyper::Error>>,
{
    let result = if let Some(timeout) = lifetime_timeout {
        match tokio::time::timeout(timeout, conn).await {
            Ok(r) => r,
            Err(_elapsed) => return, // lifetime cap fired — socket dropped
        }
    } else {
        conn.await
    };

    if let Err(e) = result {
        if super::context::should_log_connection_error(&e) {
            eprintln!("[{proto}] connection error from {peer_ip}: {e}");
        }
    }
}
