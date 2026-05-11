use hyper::Response;
use std::cell::RefCell;

use super::body::HttpBody;
use super::config::*;
use crate::routes::RouteMatch;

thread_local! {
    static REQUEST_ID_HEADER_NAME_CACHE: RefCell<Option<
        (
            *const ServerRequestIdConfig,
            hyper::header::HeaderName,
        ),
    >> = const { RefCell::new(None) };
}

fn request_id_header_name_cached(
    request_id: &ServerRequestIdConfig,
) -> Option<hyper::header::HeaderName> {
    let ptr = request_id as *const ServerRequestIdConfig;
    REQUEST_ID_HEADER_NAME_CACHE.with(|cell| {
        let mut cell = cell.borrow_mut();
        if let Some((cached_ptr, name)) = cell.as_ref()
            && *cached_ptr == ptr
        {
            return Some(name.clone());
        }
        let parsed =
            hyper::header::HeaderName::from_bytes(request_id.header_name.as_bytes()).ok()?;
        *cell = Some((ptr, parsed.clone()));
        Some(parsed)
    })
}

// ── CORS response header injection (#21) ────────────────────────
pub fn insert_header_if_valid(response: &mut Response<HttpBody>, name: &str, value: &str) {
    if let (Ok(header_name), Ok(header_value)) = (
        hyper::header::HeaderName::from_bytes(name.as_bytes()),
        hyper::header::HeaderValue::from_str(value),
    ) {
        response.headers_mut().insert(header_name, header_value);
    }
}

pub fn apply_request_id_header(
    response: &mut Response<HttpBody>,
    request_id: &ServerRequestIdConfig,
    req_id: Option<&str>,
) {
    if request_id.enabled
        && let Some(req_id) = req_id
    {
        if let (Some(name), Ok(value)) = (
            request_id_header_name_cached(request_id),
            hyper::header::HeaderValue::from_str(req_id),
        ) {
            response.headers_mut().insert(name, value);
        }
    }
}

pub fn append_vary_header(response: &mut Response<HttpBody>, value: &str) {
    let already_present = response
        .headers()
        .get_all(hyper::header::VARY)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(','))
        .any(|existing| existing.trim().eq_ignore_ascii_case(value));
    if already_present {
        return;
    }

    if let Ok(header_value) = hyper::header::HeaderValue::from_str(value) {
        response
            .headers_mut()
            .append(hyper::header::VARY, header_value);
    }
}

pub fn resolve_cors_response_origin(
    origins: &[String],
    request_origin: Option<&str>,
) -> Option<String> {
    if origins.is_empty() {
        return None;
    }
    if origins.iter().any(|origin| origin == "*") {
        return Some("*".to_string());
    }

    let request_origin = request_origin
        .map(str::trim)
        .filter(|origin| !origin.is_empty());
    if let Some(request_origin) = request_origin {
        return origins
            .iter()
            .find(|origin| origin.as_str() == request_origin)
            .cloned();
    }

    if origins.len() == 1 {
        Some(origins[0].clone())
    } else {
        None
    }
}

pub fn apply_cors_headers(
    response: &mut Response<HttpBody>,
    cors: &ServerCorsConfig,
    request_id: &ServerRequestIdConfig,
    route: Option<&RouteMatch>,
    request_origin: Option<&str>,
) {
    let configured_origins = route
        .and_then(|rm| rm.route.cors_origins.as_deref())
        .or_else(|| cors.enabled.then_some(cors.allow_origins.as_slice()));
    let Some(origin) = configured_origins
        .and_then(|origins| resolve_cors_response_origin(origins, request_origin))
    else {
        return;
    };

    insert_header_if_valid(response, "access-control-allow-origin", &origin);
    if origin != "*" {
        append_vary_header(response, "Origin");
    }
    if !cors.expose_headers.is_empty() {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &cors.expose_headers.join(", "),
        );
    } else if request_id.enabled {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &request_id.header_name,
        );
    }
    if cors.allow_credentials {
        insert_header_if_valid(response, "access-control-allow-credentials", "true");
    }
}

pub fn apply_cors_preflight_headers(
    response: &mut Response<HttpBody>,
    cors: &ServerCorsConfig,
    request_id: &ServerRequestIdConfig,
    route_origins: Option<&[String]>,
    request_origin: Option<&str>,
) {
    let configured_origins =
        route_origins.or_else(|| cors.enabled.then_some(cors.allow_origins.as_slice()));
    let Some(origin) = configured_origins
        .and_then(|origins| resolve_cors_response_origin(origins, request_origin))
    else {
        return;
    };

    insert_header_if_valid(response, "access-control-allow-origin", &origin);
    if origin != "*" {
        append_vary_header(response, "Origin");
    }
    insert_header_if_valid(
        response,
        "access-control-allow-methods",
        &cors.allow_methods.join(", "),
    );
    insert_header_if_valid(
        response,
        "access-control-allow-headers",
        &cors.allow_headers.join(", "),
    );
    // V2 §5.1 rule 5: preflight echoes Vary for the request-negotiation headers.
    append_vary_header(response, "Access-Control-Request-Method");
    append_vary_header(response, "Access-Control-Request-Headers");
    if cors.max_age_ms > 0 {
        insert_header_if_valid(
            response,
            "access-control-max-age",
            &(cors.max_age_ms / 1000).to_string(),
        );
    }
    if !cors.expose_headers.is_empty() {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &cors.expose_headers.join(", "),
        );
    } else if request_id.enabled {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &request_id.header_name,
        );
    }
    if cors.allow_credentials {
        insert_header_if_valid(response, "access-control-allow-credentials", "true");
    }
}
