use hyper::Response;
use std::{cell::RefCell, sync::Arc};

use super::body::HttpBody;
use super::config::*;
use super::connection::*;

thread_local! {
    static SECURITY_HEADERS_CACHE: RefCell<Option<
        (
            *const ServerSecurityHeadersConfig,
            Arc<[(hyper::header::HeaderName, hyper::header::HeaderValue)]>,
        ),
    >> = const { RefCell::new(None) };
}

fn build_security_headers(
    security: &ServerSecurityHeadersConfig,
) -> Arc<[(hyper::header::HeaderName, hyper::header::HeaderValue)]> {
    let mut out: Vec<(hyper::header::HeaderName, hyper::header::HeaderValue)> = Vec::new();

    if let Some(value) = &security.x_content_type_options
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        out.push((hyper::header::X_CONTENT_TYPE_OPTIONS, header_value));
    }
    if let Some(value) = &security.x_frame_options
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        out.push((hyper::header::X_FRAME_OPTIONS, header_value));
    }
    if let Some(value) = &security.referrer_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        out.push((
            hyper::header::HeaderName::from_static("referrer-policy"),
            header_value,
        ));
    }
    if let Some(value) = &security.cross_origin_opener_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        out.push((
            hyper::header::HeaderName::from_static("cross-origin-opener-policy"),
            header_value,
        ));
    }
    if let Some(value) = &security.content_security_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        out.push((
            hyper::header::HeaderName::from_static("content-security-policy"),
            header_value,
        ));
    }
    if let Some(value) = &security.permissions_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        out.push((
            hyper::header::HeaderName::from_static("permissions-policy"),
            header_value,
        ));
    }

    out.into()
}

// ── Security response headers (#22) ─────────────────────────────
pub fn apply_security_headers(
    response: &mut Response<HttpBody>,
    security: &ServerSecurityHeadersConfig,
) {
    if !security.enabled {
        return;
    }

    let security_ptr = security as *const ServerSecurityHeadersConfig;
    let parsed = SECURITY_HEADERS_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        match cache.as_ref() {
            Some((cached_ptr, parsed)) if *cached_ptr == security_ptr => parsed.clone(),
            _ => {
                let parsed = build_security_headers(security);
                *cache = Some((security_ptr, parsed.clone()));
                parsed
            }
        }
    });

    let headers = response.headers_mut();
    for (name, value) in parsed.iter() {
        headers.entry(name.clone()).or_insert(value.clone());
    }
}

pub fn maybe_bootstrap_csrf_cookie(
    response: &mut Response<HttpBody>,
    csrf: &ServerCsrfConfig,
    has_csrf_cookie: bool,
) {
    if !csrf.enabled || has_csrf_cookie {
        return;
    }
    let csrf_token = generate_request_id();
    let mut cookie_val = format!(
        "{}={}; Path=/; HttpOnly; SameSite={}",
        csrf.cookie_name, csrf_token, csrf.same_site
    );
    if csrf.secure {
        cookie_val.push_str("; Secure");
    }
    if let Ok(hv) = hyper::header::HeaderValue::from_str(&cookie_val) {
        response.headers_mut().append(hyper::header::SET_COOKIE, hv);
    }
}

/// Compact ISO-8601 timestamp for structured log lines (no external crate).
pub fn chrono_now_iso() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs();
    // Seconds since epoch → broken-down UTC (manual, no libc).
    let days = secs / 86400;
    let time_of_day = secs % 86400;
    let h = time_of_day / 3600;
    let m = (time_of_day % 3600) / 60;
    let s = time_of_day % 60;
    // Day count → year/month/day using the civil-from-days algorithm.
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mon = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mon <= 2 { y + 1 } else { y };
    format!("{yr:04}-{mon:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}
