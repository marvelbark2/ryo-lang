use std::collections::HashMap;

/// Parse query string like "a=1&b=hello%20world" into a HashMap.
/// Minimal percent-decoding (enough for v0.1 DX).
pub fn parse_query(q: &str) -> HashMap<String, String> {
    if q.is_empty() {
        return HashMap::new();
    }

    // Pre-allocate: typical queries have 1-4 params.
    let estimated = q.as_bytes().iter().filter(|&&b| b == b'&').count() + 1;
    let mut out = HashMap::with_capacity(estimated.min(8));

    for part in q.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v) = match part.split_once('=') {
            Some((k, v)) => (k, v),
            None => (part, ""),
        };
        out.insert(decode(k), decode(v));
    }

    out
}

fn decode(s: &str) -> String {
    if !s.as_bytes().iter().any(|&b| b == b'+' || b == b'%') {
        return s.to_string();
    }

    // - '+' => space
    // - '%xx' hex decoding
    let mut bytes = Vec::with_capacity(s.len());
    let b = s.as_bytes();
    let mut i = 0;

    while i < b.len() {
        match b[i] {
            b'+' => {
                bytes.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < b.len() => {
                let hi = from_hex(b[i + 1]);
                let lo = from_hex(b[i + 2]);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    bytes.push((hi << 4) | lo);
                    i += 3;
                } else {
                    // keep '%' literal if invalid
                    bytes.push(b'%');
                    i += 1;
                }
            }
            other => {
                bytes.push(other);
                i += 1;
            }
        }
    }

    String::from_utf8_lossy(&bytes).to_string()
}

fn from_hex(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

pub fn extract_path_params(route_path: &str, actual_path: &str) -> HashMap<String, String> {
    let mut params = HashMap::new();
    let route_parts: Vec<&str> = route_path.split('/').collect();
    let actual_parts: Vec<&str> = actual_path.split('/').collect();

    for (r, a) in route_parts.iter().zip(actual_parts.iter()) {
        if r.starts_with('{') && r.ends_with('}') {
            let key = &r[1..r.len() - 1];
            params.insert(key.to_string(), a.to_string());
        }
    }

    params
}
