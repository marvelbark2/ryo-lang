use base64::{Engine as _, engine::general_purpose};
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use ryo_value::value::Value;
use std::collections::HashMap;
use std::sync::Arc;

fn map_key_to_string(key: &Value) -> String {
    key.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| key.stringify())
}

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // ── Base64 standard ─────────────────────────────────────────────
        "__encoding_b64_encode" => {
            let s = match get_str(args, 0, "__encoding_b64_encode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::str(
                general_purpose::STANDARD.encode(s.as_bytes()),
            )))
        }

        "__encoding_b64_decode" => {
            let s = match get_str(args, 0, "__encoding_b64_decode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(
                general_purpose::STANDARD
                    .decode(s.as_bytes())
                    .map_err(|e| format!("base64_decode: {e}"))
                    .and_then(|bytes| {
                        String::from_utf8(bytes)
                            .map(|s| Value::str(s))
                            .map_err(|e| format!("base64_decode: non-UTF-8: {e}"))
                    }),
            )
        }

        // ── Base64 URL-safe (no padding) ────────────────────────────────
        "__encoding_b64url_encode" => {
            let s = match get_str(args, 0, "__encoding_b64url_encode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::str(
                general_purpose::URL_SAFE_NO_PAD.encode(s.as_bytes()),
            )))
        }

        "__encoding_b64url_decode" => {
            let s = match get_str(args, 0, "__encoding_b64url_decode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(
                general_purpose::URL_SAFE_NO_PAD
                    .decode(s.as_bytes())
                    .map_err(|e| format!("base64url_decode: {e}"))
                    .and_then(|bytes| {
                        String::from_utf8(bytes)
                            .map(|s| Value::str(s))
                            .map_err(|e| format!("base64url_decode: non-UTF-8: {e}"))
                    }),
            )
        }

        // ── Hex ─────────────────────────────────────────────────────────
        "__encoding_hex_encode" => {
            let s = match get_str(args, 0, "__encoding_hex_encode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::str(hex::encode(s.as_bytes()))))
        }

        "__encoding_hex_decode" => {
            let s = match get_str(args, 0, "__encoding_hex_decode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(
                hex::decode(s.as_str())
                    .map_err(|e| format!("hex_decode: {e}"))
                    .and_then(|bytes| {
                        String::from_utf8(bytes)
                            .map(|s| Value::str(s))
                            .map_err(|e| format!("hex_decode: non-UTF-8: {e}"))
                    }),
            )
        }

        // ── JWT sign ────────────────────────────────────────────────────
        // __encoding_jwt_sign(payload_map, secret, expires_in_secs?)
        "__encoding_jwt_sign" => {
            if args.len() < 2 {
                return Some(Err(
                    "jwt_sign(payload, secret, expires_in?) expects at least 2 args".into(),
                ));
            }
            let secret = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("jwt_sign: secret must be a string".into())),
            };
            let expires_in = args
                .get(2)
                .and_then(|v| v.as_number())
                .map(|n| n as u64)
                .unwrap_or(3600);

            let mut claims = match ryo_to_json_map(&args[0]) {
                Ok(m) => m,
                Err(e) => return Some(Err(format!("jwt_sign: payload must be a map: {e}"))),
            };

            // Inject standard `exp` claim
            let exp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs()
                + expires_in;
            claims.insert("exp".to_string(), serde_json::Value::Number(exp.into()));

            let key = EncodingKey::from_secret(secret.as_bytes());
            Some(match encode(&Header::default(), &claims, &key) {
                Ok(token) => Ok(Value::str(token)),
                Err(e) => Err(format!("jwt_sign: {e}")),
            })
        }

        // ── JWT verify ──────────────────────────────────────────────────
        // __encoding_jwt_verify(token, secret) → map of claims or error
        "__encoding_jwt_verify" => {
            if args.len() < 2 {
                return Some(Err("jwt_verify(token, secret) expects 2 args".into()));
            }
            let token = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("jwt_verify: token must be a string".into())),
            };
            let secret = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("jwt_verify: secret must be a string".into())),
            };
            let key = DecodingKey::from_secret(secret.as_bytes());
            let mut validation = Validation::new(Algorithm::HS256);
            validation.validate_exp = true;
            Some(
                match decode::<serde_json::Map<String, serde_json::Value>>(
                    &token,
                    &key,
                    &validation,
                ) {
                    Ok(data) => Ok(json_map_to_ryo(&data.claims)),
                    Err(e) => Err(format!("jwt_verify: {e}")),
                },
            )
        }

        // ── JWT decode (no signature verification) ───────────────────────
        // __encoding_jwt_decode(token) → { header, payload }
        "__encoding_jwt_decode" => {
            let token = match get_str(args, 0, "__encoding_jwt_decode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let parts: Vec<&str> = token.as_str().splitn(3, '.').collect();
            if parts.len() < 2 {
                return Some(Err("jwt_decode: invalid JWT format".into()));
            }
            let decode_part = |part: &str| -> Result<serde_json::Value, String> {
                let bytes = general_purpose::URL_SAFE_NO_PAD
                    .decode(part)
                    .map_err(|e| format!("jwt_decode: base64 error: {e}"))?;
                serde_json::from_slice(&bytes).map_err(|e| format!("jwt_decode: JSON error: {e}"))
            };
            Some(decode_part(parts[0]).and_then(|header| {
                decode_part(parts[1]).map(|payload| {
                    let mut map: HashMap<Arc<str>, Value> = HashMap::new();
                    map.insert(Arc::from("header"), json_value_to_ryo(&header));
                    map.insert(Arc::from("payload"), json_value_to_ryo(&payload));
                    Value::map(map)
                })
            }))
        }

        // ── JWT claims (payload only, no sig check) ──────────────────────
        // __encoding_jwt_claims(token) → payload map
        "__encoding_jwt_claims" => {
            let token = match get_str(args, 0, "__encoding_jwt_claims") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let parts: Vec<&str> = token.as_str().splitn(3, '.').collect();
            if parts.len() < 2 {
                return Some(Err("jwt_claims: invalid JWT format".into()));
            }
            Some(
                general_purpose::URL_SAFE_NO_PAD
                    .decode(parts[1])
                    .map_err(|e| format!("jwt_claims: base64 error: {e}"))
                    .and_then(|bytes| {
                        serde_json::from_slice::<serde_json::Value>(&bytes)
                            .map_err(|e| format!("jwt_claims: JSON error: {e}"))
                    })
                    .map(|v| json_value_to_ryo(&v)),
            )
        }

        // ── JWT exp_in — seconds remaining until expiry ──────────────────
        // __encoding_jwt_exp_in(token) → number of seconds (negative = expired)
        "__encoding_jwt_exp_in" => {
            let token = match get_str(args, 0, "__encoding_jwt_exp_in") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let parts: Vec<&str> = token.as_str().splitn(3, '.').collect();
            if parts.len() < 2 {
                return Some(Err("jwt_exp_in: invalid JWT format".into()));
            }
            Some(
                general_purpose::URL_SAFE_NO_PAD
                    .decode(parts[1])
                    .map_err(|e| format!("jwt_exp_in: base64 error: {e}"))
                    .and_then(|bytes| {
                        serde_json::from_slice::<serde_json::Map<String, serde_json::Value>>(&bytes)
                            .map_err(|e| format!("jwt_exp_in: JSON error: {e}"))
                    })
                    .map(|claims| {
                        let now = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .unwrap()
                            .as_secs();
                        let exp = claims.get("exp").and_then(|v| v.as_u64()).unwrap_or(0);
                        Value::number(exp as f64 - now as f64)
                    }),
            )
        }

        // ── JSON encode/decode ───────────────────────────────────────────
        // __encoding_json_encode(value) → JSON string
        "__encoding_json_encode" => {
            if args.is_empty() {
                return Some(Err("json_encode(value) expects 1 arg".into()));
            }
            Some(crate::json::to_json(&args[0]).map(|s| Value::str(s)))
        }

        // __encoding_json_decode(s) → Ryo value
        //
        // Enforces the same 32-level depth cap as the server body parser
        // (roadmap #62). This is the only JSON-from-string entry point users
        // can reach directly, and deeply nested input that walks the AST is a
        // cheap way to burn CPU / blow the stack in downstream handlers.
        "__encoding_json_decode" => {
            const MAX_JSON_DECODE_DEPTH: usize = 32;
            let s = match get_str(args, 0, "__encoding_json_decode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(
                serde_json::from_str::<serde_json::Value>(&s)
                    .map_err(|e| format!("json_decode: {e}"))
                    .and_then(|v| {
                        if json_value_depth(&v) > MAX_JSON_DECODE_DEPTH {
                            Err(format!(
                                "json_decode: nesting exceeds {MAX_JSON_DECODE_DEPTH} levels"
                            ))
                        } else {
                            Ok(json_value_to_ryo(&v))
                        }
                    }),
            )
        }

        // ── Percent encoding (URL query/path segment encoding) ───────────
        // __encoding_percent_encode(s) → percent-encoded string
        "__encoding_percent_encode" => {
            let s = match get_str(args, 0, "__encoding_percent_encode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            // Encode everything except unreserved chars (RFC 3986)
            let encoded: String = s
                .bytes()
                .flat_map(|b| match b {
                    b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                        vec![b as char]
                    }
                    _ => format!("%{b:02X}").chars().collect(),
                })
                .collect();
            Some(Ok(Value::str(encoded)))
        }

        // __encoding_percent_decode(s) → decoded string
        "__encoding_percent_decode" => {
            let s = match get_str(args, 0, "__encoding_percent_decode") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut out = Vec::with_capacity(s.len());
            let bytes = s.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                if bytes[i] == b'%' && i + 2 < bytes.len() {
                    let hi = bytes[i + 1];
                    let lo = bytes[i + 2];
                    let decode_hex = |c: u8| match c {
                        b'0'..=b'9' => Some(c - b'0'),
                        b'a'..=b'f' => Some(c - b'a' + 10),
                        b'A'..=b'F' => Some(c - b'A' + 10),
                        _ => None,
                    };
                    if let (Some(h), Some(l)) = (decode_hex(hi), decode_hex(lo)) {
                        out.push((h << 4) | l);
                        i += 3;
                        continue;
                    }
                } else if bytes[i] == b'+' {
                    out.push(b' ');
                    i += 1;
                    continue;
                }
                out.push(bytes[i]);
                i += 1;
            }
            Some(
                String::from_utf8(out)
                    .map(|s| Value::str(s))
                    .map_err(|e| format!("percent_decode: non-UTF-8 sequence: {e}")),
            )
        }

        _ => None,
    }
}

// ── Internal helpers ─────────────────────────────────────────────────────────

fn get_str(args: &[Value], idx: usize, fn_name: &str) -> Result<String, String> {
    args.get(idx)
        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
        .ok_or_else(|| format!("{fn_name}: arg {idx} must be a string"))
}

fn ryo_to_json_map(v: &Value) -> Result<serde_json::Map<String, serde_json::Value>, String> {
    match ryo_to_json(v) {
        serde_json::Value::Object(m) => Ok(m),
        _ => Err("expected a map".into()),
    }
}

fn ryo_to_json(v: &Value) -> serde_json::Value {
    use ryo_value::value::ValueKind;
    match v.kind() {
        ValueKind::Null => serde_json::Value::Null,
        ValueKind::Bool(b) => serde_json::Value::Bool(b),
        ValueKind::Number(n) => {
            let i = n as i64;
            if i as f64 == n {
                serde_json::Value::Number(i.into())
            } else {
                serde_json::Number::from_f64(n)
                    .map(serde_json::Value::Number)
                    .unwrap_or(serde_json::Value::Null)
            }
        }
        ValueKind::Str(s) => serde_json::Value::String(s.to_string()),
        ValueKind::List(items) => serde_json::Value::Array(items.iter().map(ryo_to_json).collect()),
        ValueKind::Map(m) => {
            let obj: serde_json::Map<String, serde_json::Value> = m
                .iter()
                .map(|(k, v)| (map_key_to_string(k), ryo_to_json(v)))
                .collect();
            serde_json::Value::Object(obj)
        }
        _ => serde_json::Value::Null,
    }
}

fn json_map_to_ryo(map: &serde_json::Map<String, serde_json::Value>) -> Value {
    let mut out: HashMap<Arc<str>, Value> = HashMap::new();
    for (k, v) in map {
        out.insert(Arc::from(k.as_str()), json_value_to_ryo(v));
    }
    Value::map(out)
}

fn json_value_to_ryo(v: &serde_json::Value) -> Value {
    match v {
        serde_json::Value::Null => Value::null(),
        serde_json::Value::Bool(b) => Value::bool_(*b),
        serde_json::Value::Number(n) => Value::number(n.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(s) => Value::str(s),
        serde_json::Value::Array(arr) => Value::list(arr.iter().map(json_value_to_ryo).collect()),
        serde_json::Value::Object(obj) => json_map_to_ryo(obj),
    }
}

/// Nesting depth of a parsed JSON value (scalar = 0).
fn json_value_depth(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Array(a) => 1 + a.iter().map(json_value_depth).max().unwrap_or(0),
        serde_json::Value::Object(o) => 1 + o.values().map(json_value_depth).max().unwrap_or(0),
        _ => 0,
    }
}
