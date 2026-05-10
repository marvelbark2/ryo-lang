use std::cell::RefCell;

use ryo_value::value::{Value, ValueKind};

thread_local! {
    static JSON_VISITED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

/// Fast integer-to-string: writes an i64 directly into a String buffer,
/// bypassing the `fmt::Formatter` machinery used by `write!()`.
#[inline]
fn write_i64_fast(n: i64, buf: &mut String) {
    if n == 0 {
        buf.push('0');
        return;
    }
    let neg = n < 0;
    let mut val = if neg {
        // Handle i64::MIN correctly: negate as u64 to avoid overflow
        (n as u64).wrapping_neg()
    } else {
        n as u64
    };
    let mut tmp = [0u8; 20]; // max digits for u64
    let mut pos = 20;
    while val > 0 {
        pos -= 1;
        tmp[pos] = b'0' + (val % 10) as u8;
        val /= 10;
    }
    if neg {
        buf.push('-');
    }
    // SAFETY: all bytes are ASCII digits (0x30–0x39)
    buf.push_str(unsafe { std::str::from_utf8_unchecked(&tmp[pos..]) });
}

fn estimate_json_size(v: &Value) -> usize {
    match v.kind() {
        ValueKind::Null => 4,
        ValueKind::Bool(_) => 5,
        ValueKind::Number(_) => 8,
        ValueKind::Str(s) => s.len() + 2,
        ValueKind::List(items) => {
            if items.is_empty() {
                return 2;
            }
            let per_item = estimate_json_size(&items[0]);
            2 + items.len() * (per_item + 1)
        }
        ValueKind::Map(map) => 2 + map.len() * 24,
        ValueKind::StructInstance(si) => {
            let fields = si.fields.lock().unwrap();
            2 + fields.len() * 24
        }
        _ => 64,
    }
}

/// Serialize a Value to a JSON string.
pub fn to_json(v: &Value) -> Result<String, String> {
    let mut buf = String::with_capacity(estimate_json_size(v));
    JSON_VISITED.with(|visited| {
        let result = write_json_inner(v, &mut buf, visited);
        visited.borrow_mut().clear();
        result
    })?;
    Ok(buf)
}

/// Serialize a Value directly into an existing String buffer (zero intermediate allocations).
pub fn write_json(v: &Value, buf: &mut String) -> Result<(), String> {
    JSON_VISITED.with(|visited| {
        let result = write_json_inner(v, buf, visited);
        visited.borrow_mut().clear();
        result
    })
}

fn write_json_inner(
    v: &Value,
    buf: &mut String,
    visited: &RefCell<Vec<usize>>,
) -> Result<(), String> {
    match v.kind() {
        ValueKind::Null => buf.push_str("null"),
        ValueKind::Bool(true) => buf.push_str("true"),
        ValueKind::Bool(false) => buf.push_str("false"),
        ValueKind::Number(n) => {
            if !n.is_finite() {
                buf.push_str("null");
            } else {
                let i = n as i64;
                if (i as f64) == n {
                    write_i64_fast(i, buf);
                } else {
                    let mut b = ryu::Buffer::new();
                    buf.push_str(b.format(n));
                }
            }
        }
        ValueKind::Str(s) => {
            buf.push('"');
            escape_json_to(s, buf);
            buf.push('"');
        }
        ValueKind::List(items) => {
            if v.is_heap() {
                let ptr = v.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    buf.push_str("null");
                    return Ok(());
                }
                visited.borrow_mut().push(ptr);
            }
            buf.push('[');
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    buf.push(',');
                }
                write_json_inner(it, buf, visited)?;
            }
            buf.push(']');
            if v.is_heap() {
                visited.borrow_mut().pop();
            }
        }
        ValueKind::Map(map) => {
            if v.is_heap() {
                let ptr = v.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    buf.push_str("null");
                    return Ok(());
                }
                visited.borrow_mut().push(ptr);
            }
            buf.push('{');
            let mut first = true;
            for (k, val) in map.iter() {
                if !first {
                    buf.push(',');
                }
                first = false;
                buf.push('"');
                escape_json_to(k, buf);
                buf.push_str("\":");
                write_json_inner(val, buf, visited)?;
            }
            buf.push('}');
            if v.is_heap() {
                visited.borrow_mut().pop();
            }
        }
        ValueKind::StructInstance(si) => {
            if v.is_heap() {
                let ptr = v.raw_heap_ptr();
                if visited.borrow().contains(&ptr) {
                    buf.push_str("null");
                    return Ok(());
                }
                visited.borrow_mut().push(ptr);
            }
            let fields = si.fields.lock().unwrap();
            buf.push('{');
            let mut first = true;
            for (k, val) in fields.iter() {
                if !first {
                    buf.push(',');
                }
                first = false;
                buf.push('"');
                escape_json_to(k, buf);
                buf.push_str("\":");
                write_json_inner(val, buf, visited)?;
            }
            buf.push('}');
            if v.is_heap() {
                visited.borrow_mut().pop();
            }
        }
        ValueKind::Html(s) => {
            buf.push('"');
            escape_json_to(s, buf);
            buf.push('"');
        }
        ValueKind::Module(n) => {
            buf.push_str("\"<module ");
            escape_json_to(&n.name, buf);
            buf.push_str(">\"");
        }
        ValueKind::Resource(r) => {
            buf.push_str("\"<resource ");
            escape_json_to(r.kind.as_str(), buf);
            buf.push_str(">\"");
        }
        ValueKind::Response(_) => return Err("json() cannot serialize Response".into()),
        ValueKind::Stream(_) => return Err("json() cannot serialize Stream".into()),
        ValueKind::Lambda(_) => return Err("json() cannot serialize Lambda".into()),
        ValueKind::Store(_) => return Err("json() cannot serialize Store".into()),
        ValueKind::ShellResult(r) => {
            // Serialize as { ok, code, stdout, stderr }
            buf.push_str("{\"ok\":");
            buf.push_str(if r.ok { "true" } else { "false" });
            buf.push_str(",\"code\":");
            write_i64_fast(r.code as i64, buf);
            buf.push_str(",\"stdout\":\"");
            escape_json_to(&r.stdout, buf);
            buf.push_str("\",\"stderr\":\"");
            escape_json_to(&r.stderr, buf);
            buf.push_str("\"}");
        }
        ValueKind::LazyStream(ls) => {
            if let Some(items) = ls.source.as_list() {
                buf.push('[');
                for (i, item) in items.iter().enumerate() {
                    if i > 0 {
                        buf.push(',');
                    }
                    write_json_inner(item, buf, visited)?;
                }
                buf.push(']');
            } else {
                return Err("json() cannot serialize LazyStream with non-list source".into());
            }
        }
        ValueKind::Bytes(b) => {
            // Serialize bytes as a hex string (safe, lossless, JSON-compatible)
            buf.push('"');
            buf.push_str(&hex::encode(b));
            buf.push('"');
        }
        ValueKind::Upload(u) => {
            // Serialize upload metadata as JSON object
            buf.push_str("{\"filename\":\"");
            escape_json_to(&u.filename, buf);
            buf.push_str("\",\"content_type\":\"");
            escape_json_to(&u.content_type, buf);
            buf.push_str("\",\"size\":");
            write_i64_fast(u.size as i64, buf);
            buf.push('}');
        }
        ValueKind::Duration(n) => {
            buf.push('"');
            let s = ryo_value::value::format_duration(n);
            escape_json_to(&s, buf);
            buf.push('"');
        }
    }
    Ok(())
}

/// Escape a JSON string directly into a buffer (zero allocation for the common
/// case of ASCII-only keys and values with no special chars).
#[inline]
pub fn escape_json_to(s: &str, buf: &mut String) {
    // Fast path: if no escaping needed, bulk-append.
    if !s.bytes().any(|b| b == b'"' || b == b'\\' || b < 0x20) {
        buf.push_str(s);
        return;
    }
    // Slow path: escape character by character.
    for ch in s.chars() {
        match ch {
            '"' => buf.push_str("\\\""),
            '\\' => buf.push_str("\\\\"),
            '\n' => buf.push_str("\\n"),
            '\r' => buf.push_str("\\r"),
            '\t' => buf.push_str("\\t"),
            c if c.is_control() => {
                buf.push_str("\\u");
                // Write 4 hex digits directly
                let code = c as u32;
                for &shift in &[12, 8, 4, 0] {
                    let nibble = ((code >> shift) & 0xF) as u8;
                    buf.push(if nibble < 10 {
                        (b'0' + nibble) as char
                    } else {
                        (b'a' + nibble - 10) as char
                    });
                }
            }
            c => buf.push(c),
        }
    }
}

/// Legacy wrapper for callers that still need a standalone escaped String.
pub fn escape_json(s: &str) -> String {
    let mut buf = String::with_capacity(s.len());
    escape_json_to(s, &mut buf);
    buf
}

/// Convert a runtime Value directly to serde_json::Value without going
/// through an intermediate JSON string. Avoids the serialize → parse
/// round-trip that `to_json` + `serde_json::from_str` requires.
pub fn value_to_json_value(v: &Value) -> Result<serde_json::Value, String> {
    use serde_json::Value as JV;
    match v.kind() {
        ValueKind::Null => Ok(JV::Null),
        ValueKind::Bool(b) => Ok(JV::Bool(b)),
        ValueKind::Number(n) => {
            if !n.is_finite() {
                return Ok(JV::Null);
            }
            let i = n as i64;
            if (i as f64) == n {
                Ok(JV::Number(i.into()))
            } else {
                Ok(serde_json::Number::from_f64(n)
                    .map(JV::Number)
                    .unwrap_or(JV::Null))
            }
        }
        ValueKind::Str(s) => Ok(JV::String(s.to_string())),
        ValueKind::List(items) => {
            let mut arr = Vec::with_capacity(items.len());
            for item in items.iter() {
                arr.push(value_to_json_value(item)?);
            }
            Ok(JV::Array(arr))
        }
        ValueKind::Map(map) => {
            let mut obj = serde_json::Map::with_capacity(map.len());
            for (k, val) in map.iter() {
                obj.insert(k.to_string(), value_to_json_value(val)?);
            }
            Ok(JV::Object(obj))
        }
        ValueKind::StructInstance(si) => {
            let fields = si.fields.lock().unwrap();
            let mut obj = serde_json::Map::with_capacity(fields.len());
            for (k, val) in fields.iter() {
                obj.insert(k.to_string(), value_to_json_value(val)?);
            }
            Ok(JV::Object(obj))
        }
        ValueKind::Html(s) => Ok(JV::String(s.to_string())),
        ValueKind::Bytes(b) => Ok(JV::String(hex::encode(b))),
        ValueKind::Duration(n) => Ok(JV::String(ryo_value::value::format_duration(n))),
        ValueKind::ShellResult(r) => {
            let mut obj = serde_json::Map::with_capacity(4);
            obj.insert("ok".into(), JV::Bool(r.ok));
            obj.insert("code".into(), JV::Number(r.code.into()));
            obj.insert("stdout".into(), JV::String(r.stdout.clone()));
            obj.insert("stderr".into(), JV::String(r.stderr.clone()));
            Ok(JV::Object(obj))
        }
        ValueKind::LazyStream(ls) => {
            if let Some(items) = ls.source.as_list() {
                let mut arr = Vec::with_capacity(items.len());
                for item in items.iter() {
                    arr.push(value_to_json_value(item)?);
                }
                Ok(JV::Array(arr))
            } else {
                Err("value_to_json_value: cannot convert LazyStream with non-list source".into())
            }
        }
        ValueKind::Upload(u) => {
            let mut obj = serde_json::Map::with_capacity(3);
            obj.insert("filename".into(), JV::String(u.filename.clone()));
            obj.insert("content_type".into(), JV::String(u.content_type.clone()));
            obj.insert("size".into(), JV::Number(u.size.into()));
            Ok(JV::Object(obj))
        }
        ValueKind::Module(n) => Ok(JV::String(format!("<module {}>", n.name))),
        ValueKind::Resource(r) => Ok(JV::String(format!("<resource {}>", r.kind))),
        ValueKind::Response(_) => Err("value_to_json_value: cannot convert Response".into()),
        ValueKind::Stream(_) => Err("value_to_json_value: cannot convert Stream".into()),
        ValueKind::Lambda(_) => Err("value_to_json_value: cannot convert Lambda".into()),
        ValueKind::Store(_) => Err("value_to_json_value: cannot convert Store".into()),
    }
}
