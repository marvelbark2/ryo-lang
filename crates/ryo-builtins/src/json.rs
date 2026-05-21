use std::cell::RefCell;

use ryo_value::value::{RyoMap, Value, ValueKind};

thread_local! {
    // Pooled cycle-detection stack — taken at the start of each top-level
    // to_json / write_json call and returned (with capacity preserved) when done.
    // This costs exactly 2 TLS with() + 2 borrow_mut() per call rather than
    // 3 × (push + contains + pop) per container node.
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

#[inline]
fn map_key_to_string(key: &Value) -> String {
    key.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| key.stringify())
}

#[inline]
fn escape_json_key_to(key: &Value, buf: &mut String) {
    if let Some(text) = key.as_str_val() {
        escape_json_to(text, buf);
    } else {
        let rendered = key.stringify();
        escape_json_to(&rendered, buf);
    }
}

/// Serialize a Value to a JSON string.
pub fn to_json(v: &Value) -> Result<String, String> {
    // Use a fixed initial capacity (128 B — fits most small API responses in a
    // single jemalloc bin, no estimate_json_size traversal needed).
    let mut buf = String::with_capacity(128);
    let mut visited = JSON_VISITED.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    let result = write_json_inner(v, &mut buf, &mut visited);
    JSON_VISITED.with(|cell| {
        let mut slot = cell.borrow_mut();
        visited.clear();
        *slot = visited;
    });
    result?;
    Ok(buf)
}

/// Serialize a Value directly into an existing String buffer (zero intermediate allocations).
pub fn write_json(v: &Value, buf: &mut String) -> Result<(), String> {
    let mut visited = JSON_VISITED.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
    let result = write_json_inner(v, buf, &mut visited);
    JSON_VISITED.with(|cell| {
        let mut slot = cell.borrow_mut();
        visited.clear();
        *slot = visited;
    });
    result
}

/// Serialize a `RyoMap` directly to a JSON object string, bypassing `Value` wrapping.
///
/// This is the fast path for `json({...})` route handlers:
/// skips `Value::map_no_gc(map)` (Arc::new ~20ns) + `Builtin::from_name` dispatch (~5ns).
/// Also skips JSON_VISITED cycle detection entirely: the map was just constructed
/// with no reference cycles (literals + user-fn results only).
#[inline]
pub fn to_json_from_map(map: &RyoMap) -> Result<String, String> {
    let mut buf = String::with_capacity(128);
    write_map_no_cycle(map, &mut buf)?;
    Ok(buf)
}

/// Write a RyoMap as a JSON object, skipping cycle detection.
/// SAFETY: caller must guarantee this map has no reference cycles.
fn write_map_no_cycle(map: &RyoMap, buf: &mut String) -> Result<(), String> {
    buf.push('{');
    let mut iter = map.iter();
    if let Some((k, val)) = iter.next() {
        buf.push('"');
        escape_json_key_to(k, buf);
        buf.push_str("\":");
        write_value_no_cycle(val, buf)?;
        for (k, val) in iter {
            buf.push(',');
            buf.push('"');
            escape_json_key_to(k, buf);
            buf.push_str("\":");
            write_value_no_cycle(val, buf)?;
        }
    }
    buf.push('}');
    Ok(())
}

/// Serialize a Value without cycle detection.
/// SAFETY: caller must guarantee this value contains no reference cycles.
/// Write a single list item (no comma prefix). Uses number fast path.
#[inline]
fn write_list_item_no_cycle(it: &Value, buf: &mut String) -> Result<(), String> {
    if it.is_number() {
        let n = unsafe { it.as_number_unchecked() };
        if !n.is_finite() {
            buf.push_str("null");
        } else {
            let i = n as i64;
            if (i as f64) == n {
                if i >= 0 && i < 10 {
                    // SAFETY: b'0'..=b'9' are valid single-byte UTF-8.
                    unsafe { buf.as_mut_vec().push(b'0' + i as u8) };
                } else {
                    write_i64_fast(i, buf);
                }
            } else {
                let mut b = ryu::Buffer::new();
                buf.push_str(b.format(n));
            }
        }
    } else {
        write_value_no_cycle(it, buf)?;
    }
    Ok(())
}

fn write_value_no_cycle(v: &Value, buf: &mut String) -> Result<(), String> {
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
            buf.push('[');
            let mut iter = items.iter();
            if let Some(first_item) = iter.next() {
                write_list_item_no_cycle(first_item, buf)?;
                for it in iter {
                    buf.push(',');
                    write_list_item_no_cycle(it, buf)?;
                }
            }
            buf.push(']');
        }
        ValueKind::Map(map) => write_map_no_cycle(&*map, buf)?,
        _ => {
            // Fall back to full cycle-detection path for complex/rare types.
            let mut visited = JSON_VISITED.with(|cell| std::mem::take(&mut *cell.borrow_mut()));
            let result = write_json_inner(v, buf, &mut visited);
            JSON_VISITED.with(|cell| {
                let mut slot = cell.borrow_mut();
                visited.clear();
                *slot = visited;
            });
            result?;
        }
    }
    Ok(())
}

fn write_json_inner(v: &Value, buf: &mut String, visited: &mut Vec<usize>) -> Result<(), String> {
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
                if visited.contains(&ptr) {
                    buf.push_str("null");
                    return Ok(());
                }
                visited.push(ptr);
            }
            buf.push('[');
            let mut first = true;
            for it in items.iter() {
                if !first {
                    buf.push(',');
                }
                first = false;
                // Inline number serialization to avoid recursive call overhead
                // for the common case of integer-range lists (saves ~3 ns/item).
                if it.is_number() {
                    let n = unsafe { it.as_number_unchecked() };
                    if !n.is_finite() {
                        buf.push_str("null");
                    } else {
                        let i = n as i64;
                        if (i as f64) == n {
                            // Single ASCII digit fast path (covers range(0..9) — ~2 ns/item).
                            if i >= 0 && i < 10 {
                                // SAFETY: b'0'..=b'9' are valid single-byte UTF-8.
                                unsafe { buf.as_mut_vec().push(b'0' + i as u8) };
                            } else {
                                write_i64_fast(i, buf);
                            }
                        } else {
                            let mut b = ryu::Buffer::new();
                            buf.push_str(b.format(n));
                        }
                    }
                } else {
                    write_json_inner(it, buf, visited)?;
                }
            }
            buf.push(']');
            if v.is_heap() {
                visited.pop();
            }
        }
        ValueKind::Map(map) => {
            if v.is_heap() {
                let ptr = v.raw_heap_ptr();
                if visited.contains(&ptr) {
                    buf.push_str("null");
                    return Ok(());
                }
                visited.push(ptr);
            }
            buf.push('{');
            let mut first = true;
            for (k, val) in map.iter() {
                if !first {
                    buf.push(',');
                }
                first = false;
                buf.push('"');
                escape_json_key_to(k, buf);
                buf.push_str("\":");
                write_json_inner(val, buf, visited)?;
            }
            buf.push('}');
            if v.is_heap() {
                visited.pop();
            }
        }
        ValueKind::StructInstance(si) => {
            if v.is_heap() {
                let ptr = v.raw_heap_ptr();
                if visited.contains(&ptr) {
                    buf.push_str("null");
                    return Ok(());
                }
                visited.push(ptr);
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
                escape_json_key_to(k, buf);
                buf.push_str("\":");
                write_json_inner(val, buf, visited)?;
            }
            buf.push('}');
            if v.is_heap() {
                visited.pop();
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
            buf.push_str(&hex::encode(b.as_ref()));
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
                obj.insert(map_key_to_string(k), value_to_json_value(val)?);
            }
            Ok(JV::Object(obj))
        }
        ValueKind::StructInstance(si) => {
            let fields = si.fields.lock().unwrap();
            let mut obj = serde_json::Map::with_capacity(fields.len());
            for (k, val) in fields.iter() {
                obj.insert(map_key_to_string(k), value_to_json_value(val)?);
            }
            Ok(JV::Object(obj))
        }
        ValueKind::Html(s) => Ok(JV::String(s.to_string())),
        ValueKind::Bytes(b) => Ok(JV::String(hex::encode(b.as_ref()))),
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
