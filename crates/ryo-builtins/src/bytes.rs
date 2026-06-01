use base64::{Engine as _, engine::general_purpose};
use ryo_value::value::{RyoBytes, Value};

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // ── Construction ─────────────────────────────────────────────────
        // __bytes_from_hex(s) → bytes
        "__bytes_from_hex" => {
            let s = match get_str(args, 0, "__bytes_from_hex") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(
                hex::decode(s.as_str())
                    .map(Value::bytes)
                    .map_err(|e| format!("bytes.from_hex: {e}")),
            )
        }

        // __bytes_from_b64(s) → bytes  (standard Base64)
        "__bytes_from_b64" => {
            let s = match get_str(args, 0, "__bytes_from_b64") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(
                general_purpose::STANDARD
                    .decode(s.as_bytes())
                    .map(Value::bytes)
                    .map_err(|e| format!("bytes.from_b64: {e}")),
            )
        }

        // __bytes_from_b64url(s) → bytes  (URL-safe Base64, padding optional)
        "__bytes_from_b64url" => {
            let s = match get_str(args, 0, "__bytes_from_b64url") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(
                general_purpose::URL_SAFE_NO_PAD
                    .decode(s.as_bytes())
                    .map(Value::bytes)
                    .map_err(|e| format!("bytes.from_b64url: {e}")),
            )
        }

        // __bytes_from_str(s) → bytes  (UTF-8 encode — str → its raw bytes)
        "__bytes_from_str" => {
            let s = match get_str(args, 0, "__bytes_from_str") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::bytes(s.into_bytes())))
        }

        // __bytes_from_list(list) → bytes  (list of 0–255 numbers)
        "__bytes_from_list" => {
            let list = match args.first().and_then(|v| v.as_list()) {
                Some(l) => l,
                None => return Some(Err("bytes.from_list: expects a list".into())),
            };
            let mut out = Vec::with_capacity(list.len());
            for (i, v) in list.iter().enumerate() {
                match v.as_number() {
                    Some(n) if (0.0..=255.0).contains(&n) => out.push(n as u8),
                    Some(n) => {
                        return Some(Err(format!(
                            "bytes.from_list: element {i} out of range 0–255: {n}"
                        )));
                    }
                    None => {
                        return Some(Err(format!("bytes.from_list: element {i} is not a number")));
                    }
                }
            }
            Some(Ok(Value::bytes(out)))
        }

        // ── Encoding / decoding ──────────────────────────────────────────
        // __bytes_to_hex(b) → str
        "__bytes_to_hex" => {
            let b = match get_bytes(args, 0, "__bytes_to_hex") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::str(hex::encode(b.as_ref()))))
        }

        // __bytes_to_b64(b) → str  (standard Base64)
        "__bytes_to_b64" => {
            let b = match get_bytes(args, 0, "__bytes_to_b64") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::str(general_purpose::STANDARD.encode(b.as_ref()))))
        }

        // __bytes_to_b64url(b) → str  (URL-safe, no padding)
        "__bytes_to_b64url" => {
            let b = match get_bytes(args, 0, "__bytes_to_b64url") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::str(
                general_purpose::URL_SAFE_NO_PAD.encode(b.as_ref()),
            )))
        }

        // __bytes_to_str(b) → str  (UTF-8 checked — errors if not valid UTF-8)
        "__bytes_to_str" => {
            let b = match get_bytes(args, 0, "__bytes_to_str") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(
                std::str::from_utf8(b.as_ref())
                    .map(Value::str)
                    .map_err(|e| format!("bytes.to_str: not valid UTF-8: {e}")),
            )
        }

        // __bytes_to_list(b) → list of numbers (0–255)
        "__bytes_to_list" => {
            let b = match get_bytes(args, 0, "__bytes_to_list") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let vals: Vec<Value> = b.iter().map(|&byte| Value::number(byte as f64)).collect();
            Some(Ok(Value::list(vals)))
        }

        // ── Inspection ───────────────────────────────────────────────────
        // __bytes_len(b) → number
        "__bytes_len" => {
            let b = match get_bytes(args, 0, "__bytes_len") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::number(b.len() as f64)))
        }

        // __bytes_at(b, i) → number (0–255) or null if out of bounds
        "__bytes_at" => {
            let b = match get_bytes(args, 0, "__bytes_at") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let i = args
                .get(1)
                .and_then(|v| v.as_number())
                .map(|n| n as isize)
                .unwrap_or(0);
            let idx = if i < 0 {
                b.len().checked_sub((-i) as usize)
            } else {
                Some(i as usize)
            };
            Some(Ok(match idx.and_then(|j| b.get(j)) {
                Some(&byte) => Value::number(byte as f64),
                None => Value::null(),
            }))
        }

        // __bytes_slice(b, start, end?) → bytes
        // Negative indices count from the end. end defaults to len.
        "__bytes_slice" => {
            let b = match get_bytes_buf(args, 0, "__bytes_slice") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let len = b.len() as isize;
            let start = args
                .get(1)
                .and_then(|v| v.as_number())
                .map(|n| n as isize)
                .unwrap_or(0);
            let end = args
                .get(2)
                .and_then(|v| v.as_number())
                .map(|n| n as isize)
                .unwrap_or(len);

            let start = clamp_index(start, len);
            let end = clamp_index(end, len);
            let end = end.max(start);

            Some(Ok(Value::bytes(b.slice(start..end))))
        }

        // __bytes_concat(a, b) → bytes
        "__bytes_concat" => {
            let a = match get_bytes(args, 0, "__bytes_concat") {
                Ok(b) => b.to_vec(),
                Err(e) => return Some(Err(e)),
            };
            let b = match get_bytes(args, 1, "__bytes_concat") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let mut out = a;
            out.extend_from_slice(b.as_ref());
            Some(Ok(Value::bytes(out)))
        }

        // __bytes_eq(a, b) → bool  (constant-time comparison)
        "__bytes_eq" => {
            let a = match get_bytes(args, 0, "__bytes_eq") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let b = match get_bytes(args, 1, "__bytes_eq") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            if a.len() != b.len() {
                return Some(Ok(Value::bool_(false)));
            }
            let diff = a
                .iter()
                .zip(b.iter())
                .fold(0u8, |acc, (x, y)| acc | (x ^ y));
            Some(Ok(Value::bool_(diff == 0)))
        }

        // __bytes_is_empty(b) → bool
        "__bytes_is_empty" => {
            let b = match get_bytes(args, 0, "__bytes_is_empty") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::bool_(b.is_empty())))
        }

        // __bytes_starts_with(b, prefix) → bool
        "__bytes_starts_with" => {
            let b = match get_bytes(args, 0, "__bytes_starts_with") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let prefix = match get_bytes(args, 1, "__bytes_starts_with") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::bool_(b.starts_with(prefix.as_ref()))))
        }

        // __bytes_ends_with(b, suffix) → bool
        "__bytes_ends_with" => {
            let b = match get_bytes(args, 0, "__bytes_ends_with") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            let suffix = match get_bytes(args, 1, "__bytes_ends_with") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::bool_(b.ends_with(suffix.as_ref()))))
        }

        // __bytes_copy_of(b) → bytes  (explicit copy — useful when you want a fresh allocation)
        "__bytes_copy_of" => {
            let b = match get_bytes(args, 0, "__bytes_copy_of") {
                Ok(b) => b,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::bytes_copy(b.as_ref())))
        }

        _ => None,
    }
}

// ── Helpers ──────────────────────────────────────────────────────────────────

fn get_str(args: &[Value], idx: usize, fn_name: &str) -> Result<String, String> {
    match args
        .get(idx)
        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
    {
        Some(s) => Ok(s),
        None => Err(format!("{fn_name}: argument {idx} must be a string")),
    }
}

fn get_bytes<'a>(args: &'a [Value], idx: usize, fn_name: &str) -> Result<&'a RyoBytes, String> {
    get_bytes_buf(args, idx, fn_name)
}

fn get_bytes_buf<'a>(args: &'a [Value], idx: usize, fn_name: &str) -> Result<&'a RyoBytes, String> {
    match args.get(idx).and_then(|v| v.as_bytes_buf()) {
        Some(b) => Ok(b),
        None => Err(format!("{fn_name}: argument {idx} must be a bytes value")),
    }
}

/// Clamp a signed index into [0, len], resolving negatives from the end.
#[inline]
fn clamp_index(i: isize, len: isize) -> usize {
    if i < 0 {
        (len + i).max(0) as usize
    } else {
        i.min(len) as usize
    }
}

// ─── Universal bytes() constructor ───────────────────────────────────────────

/// `bytes(value)` — convert any Ryo value to a bytes buffer.
///
/// | Input type | Result                                      |
/// |------------|---------------------------------------------|
/// | str        | UTF-8 encoded representation                |
/// | list       | Each element treated as 0–255 byte integer  |
/// | number n   | Zero-filled buffer of `n` bytes             |
/// | bytes      | Identity copy                               |
pub fn cast(args: &[Value]) -> Option<Result<Value, String>> {
    let v = match args.first() {
        Some(v) => v,
        None => return Some(Err("bytes() expects 1 argument".into())),
    };

    // bytes → identity copy
    if v.as_bytes_buf().is_some() {
        return Some(Ok(v.clone()));
    }

    // str → UTF-8 bytes
    if let Some(s) = v.as_str_val() {
        return Some(Ok(Value::bytes_copy(s.as_bytes())));
    }

    // number → zero-filled buffer of that length
    if let Some(n) = v.as_number() {
        if n < 0.0 || !n.is_finite() {
            return Some(Err(format!(
                "bytes(number): length must be a non-negative finite number, got {n}"
            )));
        }
        let len = n as usize;
        return Some(Ok(Value::bytes(vec![0u8; len])));
    }

    // list → each element is a byte (0–255)
    if let Some(list) = v.as_list() {
        let mut out = Vec::with_capacity(list.len());
        for (i, item) in list.iter().enumerate() {
            match item.as_number() {
                Some(n) if (0.0..=255.0).contains(&n) => out.push(n as u8),
                Some(n) => {
                    return Some(Err(format!(
                        "bytes(list): element {i} out of range 0–255: {n}"
                    )));
                }
                None => return Some(Err(format!("bytes(list): element {i} is not a number"))),
            }
        }
        return Some(Ok(Value::bytes(out)));
    }

    Some(Err(format!(
        "bytes() cannot convert type '{}' to bytes",
        v.type_name()
    )))
}
