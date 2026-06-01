use std::convert::Infallible;

use bytes::Bytes;
use http_body_util::{Full, combinators::BoxBody};
use hyper::{body::Frame, header::HeaderValue};
use ryo_builtins::telemetry::AutoSpanEntry;

// Thread-local storage for auto-telemetry span entries within a single request.
thread_local! {
    pub static TELEMETRY_ENTRIES: std::cell::RefCell<Vec<AutoSpanEntry>> =
        const { std::cell::RefCell::new(Vec::new()) };
    /// Per-request trace ID (128-bit hex string) for trace-correlated logging.
    pub static TELEMETRY_TRACE_ID: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    /// Per-request unique identifier (injected as X-Request-Id).
    pub static REQUEST_ID: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
    pub static CACHED_DATE: std::cell::RefCell<(std::time::Instant, HeaderValue)> =
        std::cell::RefCell::new((
            std::time::Instant::now(),
            format_http_date(std::time::SystemTime::now()),
        ));
}

pub enum HttpBody {
    Full(Full<Bytes>),
    Boxed(BoxBody<Bytes, Infallible>),
}

impl hyper::body::Body for HttpBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            HttpBody::Full(inner) => std::pin::Pin::new(inner).poll_frame(cx),
            HttpBody::Boxed(inner) => std::pin::Pin::new(inner).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            HttpBody::Full(inner) => inner.is_end_stream(),
            HttpBody::Boxed(inner) => inner.is_end_stream(),
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            HttpBody::Full(inner) => inner.size_hint(),
            HttpBody::Boxed(inner) => inner.size_hint(),
        }
    }
}

#[cfg(unix)]
fn format_http_date(time: std::time::SystemTime) -> HeaderValue {
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let time_t = secs as libc::time_t;
    unsafe { libc::gmtime_r(&time_t, &mut tm) };

    static DAY: [&[u8; 3]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];
    static MON: [&[u8; 3]; 12] = [
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun", b"Jul", b"Aug", b"Sep", b"Oct", b"Nov",
        b"Dec",
    ];

    let mut buf = [0u8; 29];
    buf[0..3].copy_from_slice(DAY[tm.tm_wday as usize]);
    buf[3..5].copy_from_slice(b", ");
    buf[5] = b'0' + (tm.tm_mday / 10) as u8;
    buf[6] = b'0' + (tm.tm_mday % 10) as u8;
    buf[7] = b' ';
    buf[8..11].copy_from_slice(MON[tm.tm_mon as usize]);
    buf[11] = b' ';
    let year = (tm.tm_year + 1900) as u32;
    buf[12] = b'0' + (year / 1000) as u8;
    buf[13] = b'0' + ((year / 100) % 10) as u8;
    buf[14] = b'0' + ((year / 10) % 10) as u8;
    buf[15] = b'0' + (year % 10) as u8;
    buf[16] = b' ';
    buf[17] = b'0' + (tm.tm_hour / 10) as u8;
    buf[18] = b'0' + (tm.tm_hour % 10) as u8;
    buf[19] = b':';
    buf[20] = b'0' + (tm.tm_min / 10) as u8;
    buf[21] = b'0' + (tm.tm_min % 10) as u8;
    buf[22] = b':';
    buf[23] = b'0' + (tm.tm_sec / 10) as u8;
    buf[24] = b'0' + (tm.tm_sec % 10) as u8;
    buf[25..29].copy_from_slice(b" GMT");
    HeaderValue::from_bytes(&buf).unwrap()
}

#[cfg(not(unix))]
fn format_http_date(time: std::time::SystemTime) -> HeaderValue {
    HeaderValue::from_str(&format!("{:?}", time))
        .unwrap_or_else(|_| HeaderValue::from_static("Thu, 01 Jan 1970 00:00:00 GMT"))
}

pub fn get_date_header_value() -> HeaderValue {
    CACHED_DATE.with(|cell| {
        let mut cached = cell.borrow_mut();
        if cached.0.elapsed() >= std::time::Duration::from_secs(1) {
            cached.1 = format_http_date(std::time::SystemTime::now());
            cached.0 = std::time::Instant::now();
        }
        cached.1.clone()
    })
}

pub fn get_raw_date_bytes() -> [u8; 29] {
    CACHED_DATE.with(|cell| {
        let mut cached = cell.borrow_mut();
        if cached.0.elapsed() >= std::time::Duration::from_secs(1) {
            cached.1 = format_http_date(std::time::SystemTime::now());
            cached.0 = std::time::Instant::now();
        }
        let src = cached.1.as_bytes();
        let mut out = [b' '; 29];
        let len = src.len().min(29);
        out[..len].copy_from_slice(&src[..len]);
        out
    })
}

pub fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    if buf.len() < 4 {
        return None;
    }
    for i in 0..buf.len() - 3 {
        if buf[i] == b'\r' && buf[i + 1] == b'\n' && buf[i + 2] == b'\r' && buf[i + 3] == b'\n' {
            return Some(i + 4);
        }
    }
    None
}
