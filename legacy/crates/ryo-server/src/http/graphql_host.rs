use super::context::TlsRequestInfo;
use crate::routes::{ERR_INVALID_HOST, ERR_UNKNOWN_HOST};

pub fn is_tls_host_mismatch(
    headers: &hyper::HeaderMap,
    tls_request_info: Option<&TlsRequestInfo>,
) -> Result<bool, &'static str> {
    let Some(tls_request_info) = tls_request_info else {
        return Ok(false);
    };
    if !tls_request_info.reject_sni_host_mismatch {
        return Ok(false);
    }
    let Some(sni) = tls_request_info.sni.as_deref() else {
        return Ok(false);
    };
    let Some(host_header) = headers
        .get(hyper::header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(false);
    };
    let host = crate::routes::normalize_request_host(host_header).map_err(|_| ERR_INVALID_HOST)?;
    Ok(host != sni)
}

pub fn wildcard_graphql_host_match_len(pattern: &str, host: &str) -> Option<usize> {
    let suffix = pattern.strip_prefix("*.")?;
    let want = format!(".{suffix}");
    if host.ends_with(&want) {
        let prefix = &host[..host.len() - want.len()];
        if !prefix.is_empty() {
            return Some(suffix.len());
        }
    }
    None
}

pub fn score_graphql_host_match(
    endpoint: &ryo_compiler::ast::GraphqlDecl,
    host: &str,
) -> Option<(u8, usize)> {
    let mut best: Option<(u8, usize)> = None;
    for raw in &endpoint.host_targets {
        let Ok(target) = crate::routes::normalize_declared_host(raw) else {
            continue;
        };
        if target.starts_with("*.") {
            if let Some(suffix_len) = wildcard_graphql_host_match_len(&target, host) {
                let cand = (1u8, suffix_len);
                if best.map(|b| cand > b).unwrap_or(true) {
                    best = Some(cand);
                }
            }
        } else if target == host {
            let cand = (2u8, target.len());
            if best.map(|b| cand > b).unwrap_or(true) {
                best = Some(cand);
            }
        }
    }
    best
}

pub fn find_graphql_endpoint_for_request<'a>(
    endpoints: &'a [ryo_compiler::ast::GraphqlDecl],
    path: &str,
    host_header: Option<&str>,
) -> Result<Option<&'a ryo_compiler::ast::GraphqlDecl>, &'static str> {
    let candidates: Vec<&ryo_compiler::ast::GraphqlDecl> =
        endpoints.iter().filter(|e| e.path == path).collect();
    if candidates.is_empty() {
        return Ok(None);
    }

    let Some(host_header) = host_header else {
        return Ok(candidates.first().copied());
    };

    let host = crate::routes::normalize_request_host(host_header).map_err(|_| ERR_INVALID_HOST)?;

    let mut best: Option<((u8, usize), &ryo_compiler::ast::GraphqlDecl)> = None;
    let mut fallback: Option<&ryo_compiler::ast::GraphqlDecl> = None;

    for endpoint in candidates {
        if endpoint.fallback_host {
            if fallback.is_none() {
                fallback = Some(endpoint);
            }
            continue;
        }
        if let Some(score) = score_graphql_host_match(endpoint, &host) {
            match &best {
                Some((best_score, _)) if score <= *best_score => {}
                _ => best = Some((score, endpoint)),
            }
        }
    }

    if let Some((_, endpoint)) = best {
        return Ok(Some(endpoint));
    }
    if let Some(endpoint) = fallback {
        return Ok(Some(endpoint));
    }

    Err(ERR_UNKNOWN_HOST)
}
