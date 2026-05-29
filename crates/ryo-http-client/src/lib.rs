//! HTTP Client runtime for Ryo's declarative client traits.
//!
//! Handles executing HTTP requests for both contract endpoints
//! (`StripeAPI.getCustomer({ params: { id: "123" } })`) and
//! dynamic verb methods (`StripeAPI.get("/path", { ... })`).

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use ryo_value::value::{RcStr, Value};

// ── Client registry ─────────────────────────────────────────

/// Pre-evaluated metadata for a declared HTTP client.
#[derive(Clone, Debug)]
pub struct HttpClientMeta {
    pub base_url: String,
    pub headers: Vec<(String, String)>,
    pub endpoints: HashMap<String, EndpointMeta>,
}

/// Pre-evaluated metadata for a single client endpoint.
#[derive(Clone, Debug)]
pub struct EndpointMeta {
    pub method: String,
    pub path: String,
    pub path_params: Vec<String>,
}

static REGISTRY: OnceLock<Arc<Mutex<HashMap<String, HttpClientMeta>>>> = OnceLock::new();

fn registry() -> &'static Arc<Mutex<HashMap<String, HttpClientMeta>>> {
    REGISTRY.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

/// Register an HTTP client. Called during server startup.
pub fn register_client(name: impl Into<String>, meta: HttpClientMeta) {
    registry().lock().unwrap().insert(name.into(), meta);
}

/// Look up a registered HTTP client by name.
pub fn get_client(name: &str) -> Option<HttpClientMeta> {
    registry().lock().unwrap().get(name).cloned()
}

/// Return true if `name` is a registered HTTP client.
pub fn is_client(name: &str) -> bool {
    registry().lock().unwrap().contains_key(name)
}

/// Clear all registered clients (useful for tests).
pub fn clear_clients() {
    registry().lock().unwrap().clear();
}

// ── Shared reqwest client ───────────────────────────────────

static HTTP_CLIENT: std::sync::LazyLock<reqwest::Client> = std::sync::LazyLock::new(|| {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .build()
        .expect("failed to build HTTP client")
});

// ── Public API ──────────────────────────────────────────────

/// Execute a named endpoint call: `StripeAPI.getCustomer({ params: { id: "123" } })`
pub async fn call_endpoint(
    meta: &HttpClientMeta,
    method_name: &str,
    args: &[Value],
) -> Result<Value, String> {
    let ep = meta
        .endpoints
        .get(method_name)
        .ok_or_else(|| format!("HttpClient: no endpoint '{}' defined", method_name))?;

    // Extract the user's options map (first arg, optional)
    let opts_val = args.first().cloned().unwrap_or_else(Value::null);

    // Build URL with path parameter substitution
    let path = substitute_path_params(&ep.path, &opts_val)?;
    let url = format!("{}{}", meta.base_url.trim_end_matches('/'), path);

    // Extract sections from the user's options
    let query_params = extract_section_pairs(&opts_val, "query");
    let body_data = extract_section_json(&opts_val, "body");
    let form_data = extract_section_pairs(&opts_val, "form");
    let extra_headers = extract_section_pairs(&opts_val, "headers");

    execute_request(
        &ep.method,
        &url,
        &meta.headers,
        &extra_headers,
        &query_params,
        body_data.as_ref(),
        &form_data,
    )
    .await
}

/// Execute a dynamic verb method call: `Client.get("/path", { ... })`
pub async fn call_dynamic_verb(
    meta: &HttpClientMeta,
    verb: &str,
    args: &[Value],
) -> Result<Value, String> {
    // args[0] = path string, args[1] = options map (optional)
    let path = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("HttpClient: dynamic verb call requires path string as first argument")?;

    let opts_val = args.get(1).cloned().unwrap_or_else(Value::null);

    let url = format!("{}{}", meta.base_url.trim_end_matches('/'), path);

    let query_params = extract_section_pairs(&opts_val, "query");
    let body_data = extract_section_json(&opts_val, "body");
    let form_data = extract_section_pairs(&opts_val, "form");
    let extra_headers = extract_section_pairs(&opts_val, "headers");

    execute_request(
        &verb.to_uppercase(),
        &url,
        &meta.headers,
        &extra_headers,
        &query_params,
        body_data.as_ref(),
        &form_data,
    )
    .await
}

/// Execute a `.fetch("/path", { method: "PURGE", ... })` call.
pub async fn call_fetch(meta: &HttpClientMeta, args: &[Value]) -> Result<Value, String> {
    // args[0] = path string, args[1] = options map
    let path = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("HttpClient: fetch() requires path string as first argument")?;

    let opts_val = args.get(1).cloned().unwrap_or_else(Value::null);

    let method = extract_str_field(&opts_val, "method").unwrap_or_else(|| "GET".to_string());
    let url = format!("{}{}", meta.base_url.trim_end_matches('/'), path);

    let query_params = extract_section_pairs(&opts_val, "query");
    let body_data = extract_section_json(&opts_val, "body");
    let form_data = extract_section_pairs(&opts_val, "form");
    let extra_headers = extract_section_pairs(&opts_val, "headers");

    execute_request(
        &method,
        &url,
        &meta.headers,
        &extra_headers,
        &query_params,
        body_data.as_ref(),
        &form_data,
    )
    .await
}

// ── Internal helpers ──────────────────────────────────────────

/// Extract a string field from a Value (if it's a map).
fn extract_str_field(val: &Value, key: &str) -> Option<String> {
    val.as_map().and_then(|m| {
        m.get(key)
            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
    })
}

/// Substitute `{param}` placeholders in a path template.
fn substitute_path_params(template: &str, opts_val: &Value) -> Result<String, String> {
    let mut path = template.to_string();
    if let Some(map) = opts_val.as_map() {
        if let Some(params_val) = map.get("params") {
            if let Some(params_map) = params_val.as_map() {
                for (key, val) in params_map.iter() {
                    let placeholder = format!("{{{}}}", map_key_to_string(key));
                    path = path.replace(&placeholder, &val.stringify());
                }
            }
        }
    }
    if path.contains('{') {
        return Err(format!(
            "HttpClient: unresolved path parameters in '{}'",
            path
        ));
    }
    Ok(path)
}

/// Extract a sub-map as key-value string pairs (for query, form, headers).
fn extract_section_pairs(opts_val: &Value, key: &str) -> Vec<(String, String)> {
    if let Some(map) = opts_val.as_map() {
        if let Some(section_val) = map.get(key) {
            if let Some(section_map) = section_val.as_map() {
                return section_map
                    .iter()
                    .map(|(k, v)| (map_key_to_string(k), v.stringify()))
                    .collect();
            }
        }
    }
    Vec::new()
}

/// Extract a sub-map as a JSON value (for body serialization).
fn extract_section_json(opts_val: &Value, key: &str) -> Option<serde_json::Value> {
    if let Some(map) = opts_val.as_map() {
        if let Some(section_val) = map.get(key) {
            return Some(value_to_json(section_val));
        }
    }
    None
}

fn value_to_json(val: &Value) -> serde_json::Value {
    if val.is_null() {
        serde_json::Value::Null
    } else if let Some(b) = val.as_bool() {
        serde_json::Value::Bool(b)
    } else if let Some(n) = val.as_number() {
        serde_json::json!(n)
    } else if let Some(s) = val.as_str_val() {
        serde_json::Value::String(s.to_string())
    } else if let Some(list) = val.as_list() {
        serde_json::Value::Array(list.iter().map(value_to_json).collect())
    } else if let Some(map) = val.as_map() {
        let obj: serde_json::Map<String, serde_json::Value> = map
            .iter()
            .map(|(k, v)| (map_key_to_string(k), value_to_json(v)))
            .collect();
        serde_json::Value::Object(obj)
    } else {
        serde_json::Value::String(val.stringify())
    }
}

fn map_key_to_string(key: &Value) -> String {
    key.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| key.stringify())
}

fn json_to_value(json: serde_json::Value) -> Value {
    match json {
        serde_json::Value::Null => Value::null(),
        serde_json::Value::Bool(b) => Value::bool_(b),
        serde_json::Value::Number(n) => Value::number(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::str(s),
        serde_json::Value::Array(arr) => Value::list(arr.into_iter().map(json_to_value).collect()),
        serde_json::Value::Object(obj) => {
            let map: HashMap<RcStr, Value> = obj
                .into_iter()
                .map(|(k, v)| (Arc::from(k.as_str()), json_to_value(v)))
                .collect();
            Value::map(map)
        }
    }
}

async fn execute_request(
    method: &str,
    url: &str,
    shared_headers: &[(String, String)],
    extra_headers: &[(String, String)],
    query_params: &[(String, String)],
    body_json: Option<&serde_json::Value>,
    form_data: &[(String, String)],
) -> Result<Value, String> {
    let method_upper = method.to_uppercase();
    let req_method = match method_upper.as_str() {
        "GET" => reqwest::Method::GET,
        "POST" => reqwest::Method::POST,
        "PUT" => reqwest::Method::PUT,
        "PATCH" => reqwest::Method::PATCH,
        "DELETE" => reqwest::Method::DELETE,
        "HEAD" => reqwest::Method::HEAD,
        "OPTIONS" => reqwest::Method::OPTIONS,
        other => other
            .parse::<reqwest::Method>()
            .map_err(|_| format!("HttpClient: unsupported HTTP method '{}'", other))?,
    };

    let mut builder = HTTP_CLIENT.request(req_method, url);

    // Add shared headers
    for (k, v) in shared_headers {
        builder = builder.header(k.as_str(), v.as_str());
    }
    // Add per-request headers (overrides shared)
    for (k, v) in extra_headers {
        builder = builder.header(k.as_str(), v.as_str());
    }

    // Add query params
    if !query_params.is_empty() {
        builder = builder.query(query_params);
    }

    // Add body (JSON)
    if let Some(json_val) = body_json {
        builder = builder
            .header("Content-Type", "application/json")
            .body(json_val.to_string());
    }

    // Add form data (URL-encoded)
    if !form_data.is_empty() {
        builder = builder.form(form_data);
    }

    let response = builder
        .send()
        .await
        .map_err(|e| format!("HttpClient: request failed: {}", e))?;

    let status = response.status().as_u16();
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();

    let body_text = response
        .text()
        .await
        .map_err(|e| format!("HttpClient: failed to read response body: {}", e))?;

    // If response is JSON, parse it and return as a Ryo value
    if content_type.contains("json") {
        match serde_json::from_str::<serde_json::Value>(&body_text) {
            Ok(json) => {
                let data = json_to_value(json);
                // On success (2xx), return parsed data directly for ergonomic access
                if status >= 200 && status < 300 {
                    return Ok(data);
                }
                // On error, wrap with status
                let mut result = HashMap::new();
                result.insert(Arc::from("status") as RcStr, Value::number(status as f64));
                result.insert(Arc::from("data") as RcStr, data);
                return Ok(Value::map(result));
            }
            Err(_) => {
                let mut result = HashMap::new();
                result.insert(Arc::from("status") as RcStr, Value::number(status as f64));
                result.insert(Arc::from("body") as RcStr, Value::str(&body_text));
                return Ok(Value::map(result));
            }
        }
    }

    // Non-JSON response
    let mut result = HashMap::new();
    result.insert(Arc::from("status") as RcStr, Value::number(status as f64));
    result.insert(Arc::from("body") as RcStr, Value::str(&body_text));
    Ok(Value::map(result))
}
