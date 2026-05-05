// ─── Value Methods ──────────────────────────────────────────────────────────
//
// Central dispatch for `receiver.method(args…)` calls on Ryo values.
//
// Method metadata (names, arity, docs, signatures) lives in `method.rs`.
// This file contains only the execution logic.
//
// To add a new method:
//   1. Add a variant + metadata in method.rs (the enum table).
//   2. Add the execution arm in the right `exec_*` function below.
//   That's it — resolver + LSP pick it up automatically.
// ────────────────────────────────────────────────────────────────────────────

use super::method::{self, BytesMethod, ListMethod, MapMethod, NumberMethod, StrMethod};
use super::value::{RyoMap, Value};
use base64::{Engine as _, engine::general_purpose};
use std::sync::Arc;

/// Call `method` on `receiver` with the given `args`.
///
/// Returns `Ok(value)` on success, `Err(message)` on failure.
/// Mutating methods modify the receiver in place and return Null.
pub fn call_method(receiver: &Value, method_name: &str, args: &[Value]) -> Result<Value, String> {
    // ── Mutating list methods (in-place) ────────────────────────────────
    if let Some(m) = ListMethod::from_name(method_name) {
        if m.is_mutating() {
            // Use checked accessor: fails on frozen (server state) values
            if let Some(check) = receiver.as_list_mut_checked() {
                match check {
                    Ok(mut list) => {
                        let result = exec_list_mut(&mut list, m, args);
                        if needs_gc_promotion_list(m, args) {
                            drop(list);
                            receiver.gc_promote();
                        }
                        return result;
                    }
                    Err(_frozen) => {
                        return Err(format!(
                            "Cannot call '.{method_name}()': value belongs to immutable server state. Use a Store for mutable shared data"
                        ));
                    }
                }
            }
        }
    }

    // ── Mutating map methods (in-place) ─────────────────────────────────
    if let Some(m) = MapMethod::from_name(method_name) {
        if m.is_mutating() {
            // Use checked accessor: fails on frozen (server state) values
            if let Some(check) = receiver.as_map_mut_checked() {
                match check {
                    Ok(mut map) => {
                        let result = exec_map_mut(&mut map, m, args);
                        if needs_gc_promotion_map(m, args) {
                            drop(map);
                            receiver.gc_promote();
                        }
                        return result;
                    }
                    Err(_frozen) => {
                        return Err(format!(
                            "Cannot call '.{method_name}()': value belongs to immutable server state. Use a Store for mutable shared data"
                        ));
                    }
                }
            }
        }
    }

    // ── String methods ──────────────────────────────────────────────────
    if let Some(s) = receiver.as_str_val() {
        return match StrMethod::from_name(method_name) {
            Some(m) => exec_str(s, m, args),
            None => Err(format!("No method '{method_name}' on String")),
        };
    }

    // ── List methods (read-only) ────────────────────────────────────────
    if let Some(list) = receiver.as_list() {
        return match ListMethod::from_name(method_name) {
            Some(m) => exec_list(&list, m, args),
            None => Err(format!("No method '{method_name}' on List")),
        };
    }

    // ── Map methods (read-only) ─────────────────────────────────────────
    if let Some(map) = receiver.as_map() {
        return match MapMethod::from_name(method_name) {
            Some(m) => exec_map(&map, m, args),
            None => Err(format!("No method '{method_name}' on Map")),
        };
    }

    // ── Number methods ──────────────────────────────────────────────────
    if let Some(n) = receiver.as_number() {
        return match NumberMethod::from_name(method_name) {
            Some(m) => exec_number(n, m, args),
            None => Err(format!("No method '{method_name}' on Number")),
        };
    }

    // ── Bytes methods ────────────────────────────────────────────────────
    if let Some(b) = receiver.as_bytes_val() {
        return match BytesMethod::from_name(method_name) {
            Some(m) => exec_bytes(b, m, args),
            None => Err(format!("No method '{method_name}' on Bytes")),
        };
    }

    Err(format!("No method '{method_name}' on value {:?}", receiver))
}

// ─── GC promotion checks ───────────────────────────────────────────────────

fn needs_gc_promotion_list(m: ListMethod, args: &[Value]) -> bool {
    match m {
        ListMethod::Push => args.first().is_some_and(|v| v.is_gc_container_value()),
        ListMethod::Set => args.get(1).is_some_and(|v| v.is_gc_container_value()),
        _ => false,
    }
}

fn needs_gc_promotion_map(m: MapMethod, args: &[Value]) -> bool {
    match m {
        MapMethod::Insert => args.get(1).is_some_and(|v| v.is_gc_container_value()),
        _ => false,
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// String method execution
// ═══════════════════════════════════════════════════════════════════════════

fn exec_str(s: &str, m: StrMethod, args: &[Value]) -> Result<Value, String> {
    ck(m.name(), m.arity(), args)?;
    match m {
        StrMethod::Len => Ok(Value::number(s.chars().count() as f64)),
        StrMethod::IsEmpty => Ok(Value::bool_(s.is_empty())),
        StrMethod::Contains => Ok(Value::bool_(s.contains(require_str(m.name(), &args[0])?))),
        StrMethod::StartsWith => Ok(Value::bool_(
            s.starts_with(require_str(m.name(), &args[0])?),
        )),
        StrMethod::EndsWith => Ok(Value::bool_(s.ends_with(require_str(m.name(), &args[0])?))),
        StrMethod::Trim => Ok(Value::str(s.trim())),
        StrMethod::ToUpper => Ok(Value::str(s.to_uppercase())),
        StrMethod::ToLower => Ok(Value::str(s.to_lowercase())),
        StrMethod::Split => {
            let delim = require_str(m.name(), &args[0])?;
            Ok(Value::list(s.split(delim).map(Value::str).collect()))
        }
        StrMethod::Replace => {
            let from = require_str(m.name(), &args[0])?;
            let to = require_str(m.name(), &args[1])?;
            Ok(Value::str(s.replace(from, to)))
        }
        StrMethod::Slice => {
            let start = require_usize(m.name(), &args[0])?;
            let chars: Vec<char> = s.chars().collect();
            let end = if args.len() == 2 {
                require_usize(m.name(), &args[1])?.min(chars.len())
            } else {
                chars.len()
            };
            if start > end || start > chars.len() {
                return Ok(Value::str(""));
            }
            Ok(Value::str(chars[start..end].iter().collect::<String>()))
        }
        StrMethod::IndexOf => {
            let sub = require_str(m.name(), &args[0])?;
            match s.find(sub) {
                Some(byte_pos) => Ok(Value::number(s[..byte_pos].chars().count() as f64)),
                None => Ok(Value::null()),
            }
        }
        StrMethod::ToInt => s
            .parse::<i64>()
            .map(|n| Value::number(n as f64))
            .map_err(|_| "Cannot convert string to integer".into()),
        StrMethod::ToFloat => s
            .parse::<f64>()
            .map(Value::number)
            .map_err(|_| "Cannot convert string to float".into()),
        StrMethod::Chars => Ok(Value::list(
            s.chars().map(|c| Value::str(c.to_string())).collect(),
        )),
        StrMethod::Lt => Ok(Value::bool_(s < require_str(m.name(), &args[0])?)),
        StrMethod::Lte => Ok(Value::bool_(s <= require_str(m.name(), &args[0])?)),
        StrMethod::Gt => Ok(Value::bool_(s > require_str(m.name(), &args[0])?)),
        StrMethod::Gte => Ok(Value::bool_(s >= require_str(m.name(), &args[0])?)),
        StrMethod::Eq => Ok(Value::bool_(s == require_str(m.name(), &args[0])?)),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// List method execution (read-only)
// ═══════════════════════════════════════════════════════════════════════════

fn exec_list(list: &[Value], m: ListMethod, args: &[Value]) -> Result<Value, String> {
    ck(m.name(), m.arity(), args)?;
    match m {
        ListMethod::Len => Ok(Value::number(list.len() as f64)),
        ListMethod::IsEmpty => Ok(Value::bool_(list.is_empty())),
        ListMethod::First => Ok(list.first().cloned().unwrap_or(Value::null())),
        ListMethod::Last => Ok(list.last().cloned().unwrap_or(Value::null())),
        ListMethod::Contains => Ok(Value::bool_(list.contains(&args[0]))),
        ListMethod::Reverse => {
            let mut rev = list.to_vec();
            rev.reverse();
            Ok(Value::list(rev))
        }
        ListMethod::Slice => {
            let start = require_usize(m.name(), &args[0])?;
            let end = if args.len() == 2 {
                require_usize(m.name(), &args[1])?.min(list.len())
            } else {
                list.len()
            };
            if start > end || start > list.len() {
                return Ok(Value::list(vec![]));
            }
            Ok(Value::list(list[start..end].to_vec()))
        }
        ListMethod::Join => {
            let sep = require_str(m.name(), &args[0])?;
            let parts: Vec<String> = list.iter().map(|v| v.stringify()).collect();
            Ok(Value::str(parts.join(sep)))
        }
        ListMethod::IndexOf => match list.iter().position(|v| v == &args[0]) {
            Some(i) => Ok(Value::number(i as f64)),
            None => Ok(Value::null()),
        },
        ListMethod::Flat => {
            let mut out = Vec::new();
            for item in list {
                if let Some(inner) = item.as_list() {
                    out.extend(inner.iter().cloned());
                } else {
                    out.push(item.clone());
                }
            }
            Ok(Value::list(out))
        }
        ListMethod::Remove => {
            let out: Vec<Value> = list.iter().filter(|v| *v != &args[0]).cloned().collect();
            Ok(Value::list(out))
        }
        ListMethod::Pop => {
            if let Some((last, rest)) = list.split_last() {
                Ok(Value::list(vec![Value::list(rest.to_vec()), last.clone()]))
            } else {
                Ok(Value::list(vec![Value::list(vec![]), Value::null()]))
            }
        }
        // Mutating variants handled by exec_list_mut; unreachable here.
        ListMethod::Push | ListMethod::Set | ListMethod::Clear => {
            Err(format!("'{name}' requires a mutable list", name = m.name()))
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// List method execution (mutating — modify in place, return Null)
// ═══════════════════════════════════════════════════════════════════════════

fn exec_list_mut(list: &mut Vec<Value>, m: ListMethod, args: &[Value]) -> Result<Value, String> {
    ck(m.name(), m.arity(), args)?;
    match m {
        ListMethod::Push => {
            list.push(args[0].clone());
            Ok(Value::null())
        }
        ListMethod::Set => {
            let index = require_usize(m.name(), &args[0])?;
            if index >= list.len() {
                list.resize(index + 1, Value::null());
            }
            list[index] = args[1].clone();
            Ok(Value::null())
        }
        ListMethod::Clear => {
            list.clear();
            Ok(Value::null())
        }
        _ => Err(format!("No mutating method '{}' on List", m.name())),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Map method execution (read-only)
// ═══════════════════════════════════════════════════════════════════════════

fn exec_map(map: &RyoMap, m: MapMethod, args: &[Value]) -> Result<Value, String> {
    ck(m.name(), m.arity(), args)?;
    match m {
        MapMethod::Len => Ok(Value::number(map.len() as f64)),
        MapMethod::IsEmpty => Ok(Value::bool_(map.is_empty())),
        MapMethod::Keys => Ok(Value::list(
            map.keys()
                .map(|k: &Arc<str>| Value::str(k.as_ref()))
                .collect(),
        )),
        MapMethod::Values => Ok(Value::list(map.values().cloned().collect())),
        MapMethod::Has => {
            let key = require_str(m.name(), &args[0])?;
            Ok(Value::bool_(map.contains_key(key)))
        }
        MapMethod::GetKey => {
            let key = require_str(m.name(), &args[0])?;
            let default = args.get(1).cloned().unwrap_or(Value::null());
            Ok(map.get(key).cloned().unwrap_or(default))
        }
        MapMethod::Entries => Ok(Value::list(
            map.iter()
                .map(|(k, v): (&Arc<str>, &Value)| {
                    Value::list(vec![Value::str(k.as_ref()), v.clone()])
                })
                .collect(),
        )),
        // Mutating variants handled by exec_map_mut; unreachable here.
        MapMethod::Insert | MapMethod::Remove => {
            Err(format!("'{name}' requires a mutable map", name = m.name()))
        }
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Map method execution (mutating)
// ═══════════════════════════════════════════════════════════════════════════

fn exec_map_mut(map: &mut RyoMap, m: MapMethod, args: &[Value]) -> Result<Value, String> {
    ck(m.name(), m.arity(), args)?;
    match m {
        MapMethod::Insert => {
            let key = require_str(m.name(), &args[0])?;
            map.insert(Arc::from(key), args[1].clone());
            Ok(Value::null())
        }
        MapMethod::Remove => {
            let key = require_str(m.name(), &args[0])?;
            map.remove(key);
            Ok(Value::null())
        }
        _ => Err(format!("No mutating method '{}' on Map", m.name())),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Number method execution
// ═══════════════════════════════════════════════════════════════════════════

fn exec_number(n: f64, m: NumberMethod, args: &[Value]) -> Result<Value, String> {
    ck(m.name(), m.arity(), args)?;
    match m {
        NumberMethod::Abs => Ok(Value::number(n.abs())),
        NumberMethod::Floor => Ok(Value::number(n.floor())),
        NumberMethod::Ceil => Ok(Value::number(n.ceil())),
        NumberMethod::Round => Ok(Value::number(n.round())),
        NumberMethod::ToStr => Ok(Value::str(n.to_string())),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Bytes method execution
// ═══════════════════════════════════════════════════════════════════════════

fn exec_bytes(b: &[u8], m: BytesMethod, args: &[Value]) -> Result<Value, String> {
    ck(m.name(), m.arity(), args)?;
    match m {
        BytesMethod::Len => Ok(Value::number(b.len() as f64)),

        BytesMethod::IsEmpty => Ok(Value::bool_(b.is_empty())),

        BytesMethod::At => {
            let len = b.len() as isize;
            let i = args[0].as_number().map(|n| n as isize).unwrap_or(0);
            let idx = if i < 0 {
                (len + i).max(0) as usize
            } else {
                i as usize
            };
            Ok(match b.get(idx) {
                Some(&byte) => Value::number(byte as f64),
                None => Value::null(),
            })
        }

        BytesMethod::Slice => {
            let len = b.len() as isize;
            let start = args[0].as_number().map(|n| n as isize).unwrap_or(0);
            let end = args
                .get(1)
                .and_then(|v| v.as_number())
                .map(|n| n as isize)
                .unwrap_or(len);
            let start = clamp_idx(start, len);
            let end = clamp_idx(end, len).max(start);
            Ok(Value::bytes(b[start..end].to_vec()))
        }

        BytesMethod::Concat => {
            let other = args[0]
                .as_bytes_val()
                .ok_or_else(|| "concat() expects a bytes argument".to_string())?;
            let mut out = b.to_vec();
            out.extend_from_slice(other);
            Ok(Value::bytes(out))
        }

        BytesMethod::StartsWith => {
            let prefix = args[0]
                .as_bytes_val()
                .ok_or_else(|| "starts_with() expects a bytes argument".to_string())?;
            Ok(Value::bool_(b.starts_with(prefix)))
        }

        BytesMethod::EndsWith => {
            let suffix = args[0]
                .as_bytes_val()
                .ok_or_else(|| "ends_with() expects a bytes argument".to_string())?;
            Ok(Value::bool_(b.ends_with(suffix)))
        }

        BytesMethod::Eq => {
            let other = args[0]
                .as_bytes_val()
                .ok_or_else(|| "eq() expects a bytes argument".to_string())?;
            if b.len() != other.len() {
                return Ok(Value::bool_(false));
            }
            // Constant-time comparison
            let diff = b
                .iter()
                .zip(other.iter())
                .fold(0u8, |acc, (x, y)| acc | (x ^ y));
            Ok(Value::bool_(diff == 0))
        }

        BytesMethod::ToHex => Ok(Value::str(hex::encode(b))),

        BytesMethod::ToB64 => Ok(Value::str(general_purpose::STANDARD.encode(b))),

        BytesMethod::ToB64Url => Ok(Value::str(general_purpose::URL_SAFE_NO_PAD.encode(b))),

        BytesMethod::ToStr => std::str::from_utf8(b)
            .map(|s| Value::str(s))
            .map_err(|e| format!("to_str(): not valid UTF-8: {e}")),

        BytesMethod::ToList => Ok(Value::list(
            b.iter().map(|&byte| Value::number(byte as f64)).collect(),
        )),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════════

/// Validate argument count using the enum's arity.
fn ck(name: &str, arity: (usize, usize), args: &[Value]) -> Result<(), String> {
    method::check_arity(name, arity, args.len())
}

/// Extract a &str from a Value, or error.
fn require_str<'a>(method: &str, val: &'a Value) -> Result<&'a str, String> {
    val.as_str_val()
        .ok_or_else(|| format!("{method}() expects a string argument"))
}

/// Extract a usize (from a number) from a Value, or error.
fn require_usize(method: &str, val: &Value) -> Result<usize, String> {
    val.as_number()
        .map(|n| n as usize)
        .ok_or_else(|| format!("{method}() expects a number argument"))
}

/// Clamp a possibly-negative slice index into `[0, len]`.
#[inline]
fn clamp_idx(i: isize, len: isize) -> usize {
    if i < 0 {
        (len + i).max(0) as usize
    } else {
        i.min(len) as usize
    }
}
