use hyper::http::Method;
use serde::Serialize;
use serde_json::{Map, Value as JsonValue, json};

use crate::query;

/// Maximum number of operations allowed in a single batched POST. Sized to
/// match Apollo's documented ceiling and prevent trivial amplification DoS.
pub const MAX_BATCH_SIZE: usize = 25;

/// Maximum bytes accepted for the GraphQL request body (POST).
pub const MAX_BODY_BYTES: usize = 1 * 1024 * 1024; // 1 MiB

/// Maximum length of a `query` query-string parameter (GET).
pub const MAX_GET_QUERY_BYTES: usize = 8 * 1024; // 8 KiB

/// Maximum length of a `variables` query-string parameter (GET).
pub const MAX_GET_VARIABLES_BYTES: usize = 8 * 1024; // 8 KiB

/// Maximum nesting depth allowed for a request JSON body.
pub const MAX_JSON_DEPTH: usize = 32;

#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct GraphqlHttpLimits {
    pub max_batch_size: Option<usize>,
    pub max_body_bytes: Option<usize>,
    pub max_get_query_bytes: Option<usize>,
    pub max_get_variables_bytes: Option<usize>,
    pub max_json_depth: Option<usize>,
}

impl GraphqlHttpLimits {
    pub fn legacy_defaults() -> Self {
        Self {
            max_batch_size: Some(MAX_BATCH_SIZE),
            max_body_bytes: Some(MAX_BODY_BYTES),
            max_get_query_bytes: Some(MAX_GET_QUERY_BYTES),
            max_get_variables_bytes: Some(MAX_GET_VARIABLES_BYTES),
            max_json_depth: Some(MAX_JSON_DEPTH),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphqlHttpRequest {
    pub query: String,
    pub operation_name: Option<String>,
    pub variables: Option<Map<String, JsonValue>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct GraphqlHttpError {
    pub status: u16,
    pub code: &'static str,
    pub message: String,
}

impl GraphqlHttpError {
    fn parse_failed(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            code: "GRAPHQL_PARSE_FAILED",
            message: message.into(),
        }
    }

    fn validation_failed(message: impl Into<String>) -> Self {
        Self {
            status: 400,
            code: "GRAPHQL_VALIDATION_FAILED",
            message: message.into(),
        }
    }

    fn method_not_allowed(message: impl Into<String>) -> Self {
        Self {
            status: 405,
            code: "GRAPHQL_PARSE_FAILED",
            message: message.into(),
        }
    }

    fn payload_too_large(message: impl Into<String>) -> Self {
        Self {
            status: 413,
            code: "GRAPHQL_PARSE_FAILED",
            message: message.into(),
        }
    }

    fn unsupported_media_type(message: impl Into<String>) -> Self {
        Self {
            status: 415,
            code: "GRAPHQL_PARSE_FAILED",
            message: message.into(),
        }
    }
}

/// Negotiated response media type per the current GraphQL-over-HTTP spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResponseMediaType {
    /// `application/json` — legacy. Status code is always 200; errors are in body.
    Json,
    /// `application/graphql-response+json` — current spec. Status code is meaningful.
    GraphqlResponseJson,
}

impl ResponseMediaType {
    pub fn content_type(self) -> &'static str {
        match self {
            ResponseMediaType::Json => "application/json; charset=utf-8",
            ResponseMediaType::GraphqlResponseJson => {
                "application/graphql-response+json; charset=utf-8"
            }
        }
    }
}

/// Pick the response media type the client asked for, defaulting to legacy
/// `application/json` when no `Accept` header is sent or the value matches
/// `*/*`. Per spec, when `application/graphql-response+json` is explicitly
/// requested, the response status code carries semantic weight (400 for parse
/// errors, 200 for execution errors).
pub fn negotiate_response_media_type(accept: Option<&str>) -> ResponseMediaType {
    let Some(accept) = accept else {
        return ResponseMediaType::Json;
    };
    let lowered = accept.to_ascii_lowercase();
    let mut prefers_graphql_response = false;
    let mut prefers_json = false;
    for part in lowered.split(',') {
        let media = part.split(';').next().unwrap_or("").trim();
        match media {
            "application/graphql-response+json" => prefers_graphql_response = true,
            "application/json" => prefers_json = true,
            _ => {}
        }
    }
    if prefers_graphql_response && !prefers_json {
        ResponseMediaType::GraphqlResponseJson
    } else {
        ResponseMediaType::Json
    }
}

pub fn parse_http_requests(
    method: &Method,
    query_string: Option<&str>,
    content_type: Option<&str>,
    body_bytes: &[u8],
) -> Result<Vec<GraphqlHttpRequest>, GraphqlHttpError> {
    parse_http_requests_with_limits(
        method,
        query_string,
        content_type,
        body_bytes,
        &GraphqlHttpLimits::default(),
    )
}

pub fn parse_http_requests_with_limits(
    method: &Method,
    query_string: Option<&str>,
    content_type: Option<&str>,
    body_bytes: &[u8],
    limits: &GraphqlHttpLimits,
) -> Result<Vec<GraphqlHttpRequest>, GraphqlHttpError> {
    if *method == Method::GET {
        return parse_get_request(query_string, limits);
    }

    if *method != Method::POST {
        return Err(GraphqlHttpError::method_not_allowed(
            "GraphQL endpoint accepts only GET, POST, and OPTIONS",
        ));
    }

    if let Some(max_body_bytes) = limits.max_body_bytes
        && body_bytes.len() > max_body_bytes
    {
        return Err(GraphqlHttpError::payload_too_large(format!(
            "GraphQL request body exceeds {} bytes",
            max_body_bytes
        )));
    }

    if let Some(ct) = content_type {
        if !is_acceptable_request_content_type(ct) {
            return Err(GraphqlHttpError::unsupported_media_type(
                "GraphQL POST requires Content-Type: application/json or application/graphql-response+json",
            ));
        }
    } else {
        return Err(GraphqlHttpError::unsupported_media_type(
            "GraphQL POST requires a Content-Type header",
        ));
    }

    if body_bytes.is_empty() {
        return Err(GraphqlHttpError::parse_failed(
            "GraphQL request body is empty",
        ));
    }

    let body: JsonValue = serde_json::from_slice(body_bytes)
        .map_err(|e| GraphqlHttpError::parse_failed(format!("Invalid JSON body: {e}")))?;

    if let Some(max_json_depth) = limits.max_json_depth
        && json_depth(&body) > max_json_depth
    {
        return Err(GraphqlHttpError::parse_failed(format!(
            "GraphQL JSON body exceeds maximum depth of {}",
            max_json_depth
        )));
    }

    match body {
        JsonValue::Object(map) => Ok(vec![parse_single_request_map(map)?]),
        JsonValue::Array(items) => {
            if items.is_empty() {
                return Err(GraphqlHttpError::parse_failed(
                    "GraphQL batch request cannot be empty",
                ));
            }
            if let Some(max_batch_size) = limits.max_batch_size
                && items.len() > max_batch_size
            {
                return Err(GraphqlHttpError::payload_too_large(format!(
                    "GraphQL batch request exceeds maximum size of {}",
                    max_batch_size
                )));
            }
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let map = item.as_object().cloned().ok_or_else(|| {
                    GraphqlHttpError::parse_failed("GraphQL batch entries must be JSON objects")
                })?;
                out.push(parse_single_request_map(map)?);
            }
            Ok(out)
        }
        _ => Err(GraphqlHttpError::parse_failed(
            "GraphQL body must be an object or an array of objects",
        )),
    }
}

/// Build a single GraphQL error envelope, optionally tagged with `request_id`
/// and `trace_id` extensions for client correlation.
pub fn error_body(
    err: &GraphqlHttpError,
    request_id: Option<&str>,
    trace_id: Option<&str>,
) -> String {
    let mut extensions = Map::new();
    extensions.insert("code".to_string(), JsonValue::String(err.code.to_string()));
    if let Some(id) = request_id {
        extensions.insert("request_id".to_string(), JsonValue::String(id.to_string()));
    }
    if let Some(id) = trace_id {
        extensions.insert("trace_id".to_string(), JsonValue::String(id.to_string()));
    }

    json!({
        "data": JsonValue::Null,
        "errors": [
            {
                "message": err.message,
                "path": [],
                "extensions": JsonValue::Object(extensions)
            }
        ]
    })
    .to_string()
}

/// Build a GraphQL response body announcing that schema execution is not
/// implemented yet. Honours batch shape (single object vs array). Includes
/// `request_id`/`trace_id` extensions when supplied.
/// GQ9.9: HTML page that loads GraphiQL from a CDN, pointed at the given
/// endpoint path. Served on `GET … Accept: text/html` so engineers can
/// explore the API without installing a separate client. Gated behind
/// `introspection.enabled` at the call site.
pub fn graphiql_page(endpoint_path: &str) -> String {
    // Single-file GraphiQL via UMD bundles. No build step; CDN handles caching.
    // The page serializes the endpoint path so multi-mount deployments keep
    // working (one /graphql per server, one /graphql/admin, etc.).
    let escaped = endpoint_path.replace('\\', "\\\\").replace('"', "\\\"");
    format!(
        r#"<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8" />
  <title>GraphiQL — {endpoint_path}</title>
  <link rel="stylesheet" href="https://unpkg.com/graphiql@3/graphiql.min.css" />
  <style>html,body,#root{{height:100%;margin:0}}</style>
</head>
<body>
  <div id="root">Loading GraphiQL…</div>
  <script crossorigin src="https://unpkg.com/react@18/umd/react.production.min.js"></script>
  <script crossorigin src="https://unpkg.com/react-dom@18/umd/react-dom.production.min.js"></script>
  <script crossorigin src="https://unpkg.com/graphiql@3/graphiql.min.js"></script>
  <script>
    const fetcher = GraphiQL.createFetcher({{ url: "{escaped_endpoint}" }});
    ReactDOM.createRoot(document.getElementById("root"))
      .render(React.createElement(GraphiQL, {{ fetcher }}));
  </script>
</body>
</html>
"#,
        endpoint_path = endpoint_path,
        escaped_endpoint = escaped,
    )
}

pub fn not_implemented_body(
    requests: &[GraphqlHttpRequest],
    request_id: Option<&str>,
    trace_id: Option<&str>,
) -> String {
    let single = json!({
        "data": JsonValue::Null,
        "errors": [
            {
                "message": "GraphQL execution is not implemented yet",
                "path": [],
                "extensions": build_not_implemented_extensions(request_id, trace_id),
            }
        ]
    });

    if requests.len() == 1 {
        return single.to_string();
    }

    JsonValue::Array((0..requests.len()).map(|_| single.clone()).collect()).to_string()
}

fn build_not_implemented_extensions(request_id: Option<&str>, trace_id: Option<&str>) -> JsonValue {
    let mut extensions = Map::new();
    extensions.insert(
        "code".to_string(),
        JsonValue::String("GRAPHQL_NOT_IMPLEMENTED".to_string()),
    );
    if let Some(id) = request_id {
        extensions.insert("request_id".to_string(), JsonValue::String(id.to_string()));
    }
    if let Some(id) = trace_id {
        extensions.insert("trace_id".to_string(), JsonValue::String(id.to_string()));
    }
    JsonValue::Object(extensions)
}

fn parse_get_request(
    query_string: Option<&str>,
    limits: &GraphqlHttpLimits,
) -> Result<Vec<GraphqlHttpRequest>, GraphqlHttpError> {
    let raw_qs = query_string.unwrap_or_default();
    if let (Some(max_query), Some(max_variables)) =
        (limits.max_get_query_bytes, limits.max_get_variables_bytes)
        && raw_qs.len() > max_query + max_variables + 256
    {
        return Err(GraphqlHttpError::payload_too_large(
            "GraphQL GET query string is too large",
        ));
    }

    // Reject parameter pollution explicitly: `?query=A&query=B` is ambiguous.
    if count_param(raw_qs, "query") > 1 {
        return Err(GraphqlHttpError::validation_failed(
            "GraphQL GET request must specify exactly one 'query' parameter",
        ));
    }

    let params = query::parse_query(raw_qs);
    let query = params.get("query").map(String::as_str).unwrap_or("").trim();

    if query.is_empty() {
        return Err(GraphqlHttpError::parse_failed(
            "GraphQL GET requires query parameter 'query'",
        ));
    }

    if let Some(max_query) = limits.max_get_query_bytes
        && query.len() > max_query
    {
        return Err(GraphqlHttpError::payload_too_large(format!(
            "GraphQL GET 'query' exceeds {} bytes",
            max_query
        )));
    }

    if document_contains_mutation(query) {
        return Err(GraphqlHttpError::method_not_allowed(
            "GraphQL GET must not execute mutation operations",
        ));
    }

    let operation_name = params
        .get("operationName")
        .map(String::as_str)
        .filter(|v| !v.trim().is_empty())
        .map(str::to_string);

    let variables_raw = params.get("variables").map(String::as_str);
    if let Some(v) = variables_raw {
        if let Some(max_variables) = limits.max_get_variables_bytes
            && v.len() > max_variables
        {
            return Err(GraphqlHttpError::payload_too_large(format!(
                "GraphQL GET 'variables' exceeds {} bytes",
                max_variables
            )));
        }
    }
    let variables = parse_variables_from_query_param(variables_raw, limits)?;

    Ok(vec![GraphqlHttpRequest {
        query: query.to_string(),
        operation_name,
        variables,
    }])
}

fn parse_single_request_map(
    mut map: Map<String, JsonValue>,
) -> Result<GraphqlHttpRequest, GraphqlHttpError> {
    let query = map
        .remove("query")
        .ok_or_else(|| GraphqlHttpError::parse_failed("Missing required field: query"))?
        .as_str()
        .map(str::to_string)
        .ok_or_else(|| GraphqlHttpError::parse_failed("Field 'query' must be a string"))?;

    if query.trim().is_empty() {
        return Err(GraphqlHttpError::parse_failed(
            "Field 'query' must not be empty",
        ));
    }

    let operation_name = match map.remove("operationName") {
        Some(JsonValue::String(v)) if !v.trim().is_empty() => Some(v),
        Some(JsonValue::Null) | None => None,
        Some(_) => {
            return Err(GraphqlHttpError::parse_failed(
                "Field 'operationName' must be a string or null",
            ));
        }
    };

    let variables = match map.remove("variables") {
        Some(JsonValue::Object(obj)) => Some(obj),
        Some(JsonValue::Null) | None => None,
        Some(_) => {
            return Err(GraphqlHttpError::parse_failed(
                "Field 'variables' must be an object or null",
            ));
        }
    };

    Ok(GraphqlHttpRequest {
        query,
        operation_name,
        variables,
    })
}

fn parse_variables_from_query_param(
    raw: Option<&str>,
    limits: &GraphqlHttpLimits,
) -> Result<Option<Map<String, JsonValue>>, GraphqlHttpError> {
    let Some(raw) = raw else {
        return Ok(None);
    };

    if raw.trim().is_empty() {
        return Ok(None);
    }

    let parsed: JsonValue = serde_json::from_str(raw).map_err(|e| {
        GraphqlHttpError::parse_failed(format!("Invalid variables JSON in query string: {e}"))
    })?;

    if let Some(max_json_depth) = limits.max_json_depth
        && json_depth(&parsed) > max_json_depth
    {
        return Err(GraphqlHttpError::parse_failed(format!(
            "GraphQL GET 'variables' exceeds maximum JSON depth of {}",
            max_json_depth
        )));
    }

    match parsed {
        JsonValue::Object(obj) => Ok(Some(obj)),
        JsonValue::Null => Ok(None),
        _ => Err(GraphqlHttpError::parse_failed(
            "Query parameter 'variables' must decode to a JSON object or null",
        )),
    }
}

/// Count duplicate occurrences of a parameter name in a raw query string.
/// Used to reject `?query=A&query=B` instead of silently last-wins.
fn count_param(raw_qs: &str, name: &str) -> usize {
    if raw_qs.is_empty() {
        return 0;
    }
    raw_qs
        .split('&')
        .filter(|part| {
            let key = match part.split_once('=') {
                Some((k, _)) => k,
                None => part,
            };
            key == name
        })
        .count()
}

/// Returns true when the document contains at least one top-level
/// `mutation` operation, anywhere in the document — not just at the start.
/// Walks past comments, whitespace, and brace-delimited operation bodies.
fn document_contains_mutation(query: &str) -> bool {
    let bytes = query.as_bytes();
    let mut i = 0usize;
    let mut depth: usize = 0;
    let mut in_string = false;
    let mut string_quote: u8 = b'"';

    while i < bytes.len() {
        let b = bytes[i];

        if in_string {
            if b == b'\\' && i + 1 < bytes.len() {
                i += 2;
                continue;
            }
            if b == string_quote {
                in_string = false;
            }
            i += 1;
            continue;
        }

        match b {
            b'#' => {
                i += 1;
                while i < bytes.len() && bytes[i] != b'\n' {
                    i += 1;
                }
            }
            b'"' => {
                in_string = true;
                string_quote = b'"';
                i += 1;
            }
            b'{' => {
                depth += 1;
                i += 1;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
            }
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => {
                let start = i;
                i += 1;
                while i < bytes.len()
                    && matches!(bytes[i], b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_')
                {
                    i += 1;
                }
                if depth == 0 {
                    let word = &query[start..i];
                    if word.eq_ignore_ascii_case("mutation") {
                        return true;
                    }
                }
            }
            _ => i += 1,
        }
    }

    false
}

fn json_depth(value: &JsonValue) -> usize {
    match value {
        JsonValue::Object(map) => 1 + map.values().map(json_depth).max().unwrap_or(0),
        JsonValue::Array(items) => 1 + items.iter().map(json_depth).max().unwrap_or(0),
        _ => 0,
    }
}

/// Per the current GraphQL-over-HTTP spec, the only acceptable POST request
/// content types are `application/json` and `application/graphql-response+json`.
/// We additionally allow the older `application/graphql+json` for backwards
/// compatibility with Apollo-era clients. Wildcard `*+json` is rejected — it
/// silently widens the CORS "simple request" surface.
fn is_acceptable_request_content_type(content_type: &str) -> bool {
    let ctype = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();

    matches!(
        ctype.as_str(),
        "application/json" | "application/graphql-response+json" | "application/graphql+json"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn parse_with_legacy_limits(
        method: &Method,
        query_string: Option<&str>,
        content_type: Option<&str>,
        body_bytes: &[u8],
    ) -> Result<Vec<GraphqlHttpRequest>, GraphqlHttpError> {
        parse_http_requests_with_limits(
            method,
            query_string,
            content_type,
            body_bytes,
            &GraphqlHttpLimits::legacy_defaults(),
        )
    }

    #[test]
    fn parse_post_single_request() {
        let body = json!({
            "query": "query Health { health }",
            "variables": { "id": 1 },
            "operationName": "Health"
        })
        .to_string();

        let parsed = parse_http_requests(
            &Method::POST,
            None,
            Some("application/json"),
            body.as_bytes(),
        )
        .expect("valid graphql request");

        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].operation_name.as_deref(), Some("Health"));
        assert!(parsed[0].variables.is_some());
    }

    #[test]
    fn parse_post_batch_requests() {
        let body = json!([
            {"query": "query A { a }"},
            {"query": "query B { b }", "variables": {"x": true}}
        ])
        .to_string();

        let parsed = parse_http_requests(
            &Method::POST,
            None,
            Some("application/json"),
            body.as_bytes(),
        )
        .expect("valid graphql batch");

        assert_eq!(parsed.len(), 2);
    }

    #[test]
    fn parse_post_rejects_non_json_content_type() {
        let body = json!({"query": "query A { a }"}).to_string();
        let err = parse_http_requests(&Method::POST, None, Some("text/plain"), body.as_bytes())
            .expect_err("should reject non-json content type");

        assert_eq!(err.status, 415);
        assert_eq!(err.code, "GRAPHQL_PARSE_FAILED");
    }

    #[test]
    fn parse_post_rejects_missing_content_type() {
        let body = json!({"query": "query A { a }"}).to_string();
        let err = parse_http_requests(&Method::POST, None, None, body.as_bytes())
            .expect_err("missing content-type must fail");
        assert_eq!(err.status, 415);
    }

    #[test]
    fn parse_post_accepts_charset_suffix() {
        let body = json!({"query": "query A { a }"}).to_string();
        let parsed = parse_http_requests(
            &Method::POST,
            None,
            Some("application/json; charset=utf-8"),
            body.as_bytes(),
        )
        .expect("charset suffix should be accepted");
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn parse_post_accepts_graphql_response_json_content_type() {
        let body = json!({"query": "query A { a }"}).to_string();
        let parsed = parse_http_requests(
            &Method::POST,
            None,
            Some("application/graphql-response+json"),
            body.as_bytes(),
        )
        .expect("graphql-response+json should be accepted");
        assert_eq!(parsed.len(), 1);
    }

    #[test]
    fn parse_post_rejects_wildcard_plus_json() {
        let body = json!({"query": "query A { a }"}).to_string();
        let err = parse_http_requests(
            &Method::POST,
            None,
            Some("application/vnd.attacker+json"),
            body.as_bytes(),
        )
        .expect_err("vendor +json must be rejected");
        assert_eq!(err.status, 415);
    }

    #[test]
    fn parse_post_rejects_oversized_batch() {
        let mut entries = Vec::with_capacity(MAX_BATCH_SIZE + 1);
        for _ in 0..(MAX_BATCH_SIZE + 1) {
            entries.push(json!({"query": "{a}"}));
        }
        let body = JsonValue::Array(entries).to_string();
        let err = parse_with_legacy_limits(
            &Method::POST,
            None,
            Some("application/json"),
            body.as_bytes(),
        )
        .expect_err("oversized batch must be rejected");
        assert_eq!(err.status, 413);
    }

    #[test]
    fn parse_post_rejects_oversized_body() {
        let big_query = "query { x".repeat(200_000) + "}";
        let body = json!({ "query": big_query }).to_string();
        let err = parse_with_legacy_limits(
            &Method::POST,
            None,
            Some("application/json"),
            body.as_bytes(),
        )
        .expect_err("oversized body must be rejected");
        assert_eq!(err.status, 413);
    }

    #[test]
    fn parse_post_rejects_deeply_nested_variables() {
        let mut deep: JsonValue = json!(0);
        for _ in 0..(MAX_JSON_DEPTH + 5) {
            deep = JsonValue::Array(vec![deep]);
        }
        let body = json!({ "query": "{a}", "variables": { "v": deep } }).to_string();
        let err = parse_with_legacy_limits(
            &Method::POST,
            None,
            Some("application/json"),
            body.as_bytes(),
        )
        .expect_err("deep nesting must be rejected");
        assert_eq!(err.status, 400);
    }

    #[test]
    fn parse_get_query_request() {
        let parsed = parse_http_requests(
            &Method::GET,
            Some("query=query%20Ping%20%7B%20ping%20%7D&variables=%7B%22id%22%3A1%7D"),
            None,
            &[],
        )
        .expect("valid graphql get request");

        assert_eq!(parsed.len(), 1);
        assert!(parsed[0].variables.is_some());
    }

    #[test]
    fn parse_get_rejects_mutation() {
        let err = parse_http_requests(
            &Method::GET,
            Some("query=mutation%20DoIt%20%7B%20do_it%20%7D"),
            None,
            &[],
        )
        .expect_err("mutation over get should be rejected");

        assert_eq!(err.status, 405);
    }

    #[test]
    fn parse_get_rejects_mixed_document_with_mutation() {
        // `query Q { x } mutation M { y }` URL-encoded
        let raw = "query=query%20Q%20%7B%20x%20%7D%20mutation%20M%20%7B%20y%20%7D";
        let err = parse_http_requests(&Method::GET, Some(raw), None, &[])
            .expect_err("mixed doc with mutation must be rejected over GET");
        assert_eq!(err.status, 405);
    }

    #[test]
    fn parse_get_rejects_parameter_pollution() {
        let err = parse_http_requests(&Method::GET, Some("query=%7Ba%7D&query=%7Bb%7D"), None, &[])
            .expect_err("duplicate query params must be rejected");
        assert_eq!(err.status, 400);
        assert_eq!(err.code, "GRAPHQL_VALIDATION_FAILED");
    }

    #[test]
    fn parse_get_invalid_variables_json() {
        let err = parse_http_requests(
            &Method::GET,
            Some("query=query%20X%20%7B%20x%20%7D&variables=not-json"),
            None,
            &[],
        )
        .expect_err("invalid variables must fail");

        assert_eq!(err.status, 400);
        assert_eq!(err.code, "GRAPHQL_PARSE_FAILED");
    }

    #[test]
    fn document_mutation_scan_handles_strings_and_comments() {
        // String literal containing the word `mutation` should NOT trip the scanner.
        assert!(!document_contains_mutation(
            r#"query Q { f(s: "mutation in a string") }"#
        ));
        // Comment containing `mutation` should NOT trip the scanner.
        assert!(!document_contains_mutation(
            "# mutation in a comment\nquery Q { x }"
        ));
        // Mutation nested in selection (not a top-level operation) — still inside
        // a brace-depth >0, so we don't treat it as a top-level op.
        assert!(!document_contains_mutation("query Q { mutation_field }"));
        // Real top-level mutation, even after a query.
        assert!(document_contains_mutation(
            "query Q { x }\n\nmutation M { y }"
        ));
    }

    #[test]
    fn negotiate_media_type_defaults_to_json() {
        assert_eq!(negotiate_response_media_type(None), ResponseMediaType::Json);
        assert_eq!(
            negotiate_response_media_type(Some("*/*")),
            ResponseMediaType::Json
        );
        assert_eq!(
            negotiate_response_media_type(Some("application/json")),
            ResponseMediaType::Json
        );
        assert_eq!(
            negotiate_response_media_type(Some("application/graphql-response+json")),
            ResponseMediaType::GraphqlResponseJson
        );
        // When both are listed, prefer the legacy default for compat.
        assert_eq!(
            negotiate_response_media_type(Some(
                "application/graphql-response+json, application/json"
            )),
            ResponseMediaType::Json
        );
    }

    #[test]
    fn error_body_includes_request_id_extension() {
        let err = GraphqlHttpError::parse_failed("boom");
        let body = error_body(&err, Some("req-123"), Some("trace-abc"));
        assert!(body.contains("\"request_id\":\"req-123\""));
        assert!(body.contains("\"trace_id\":\"trace-abc\""));
        assert!(body.contains("\"code\":\"GRAPHQL_PARSE_FAILED\""));
    }
}
