// ─── Value Methods ──────────────────────────────────────────────────────────
//
// Central dispatch for `receiver.method(args…)` calls on Ryo values.
//
// To add a new method:
//   1. Pick the right section (string / list / map / number).
//   2. Add a match arm with the method name.
//   3. Validate arity, extract args, return Ok(Value) or Err(String).
//
// The dispatcher is used by both the tree-walk executor and the bytecode VM,
// so any method added here is available everywhere automatically.
// ────────────────────────────────────────────────────────────────────────────

use super::value::{RyoMap, Value};
use std::sync::Arc;

/// Call `method` on `receiver` with the given `args`.
///
/// Returns `Ok(value)` on success, `Err(message)` on failure.
/// Mutating list methods (push, set) modify the list in place and return Null.
pub fn call_method(receiver: &Value, method: &str, args: &[Value]) -> Result<Value, String> {
    // ── Mutating list methods (in-place) ────────────────────────────────
    if is_mutating_list_method(method)
        && let Some(mut list) = receiver.as_list_mut()
    {
        let result = call_list_method_mut(&mut list, method, args);
        // Tier 1 promotion: if we pushed/set a gc-container, register the parent.
        if needs_promotion_list(method, args) {
            drop(list);
            receiver.gc_promote();
        }
        return result;
    }

    // ── Mutating map methods (in-place) ─────────────────────────────────
    if is_mutating_map_method(method)
        && let Some(mut map) = receiver.as_map_mut()
    {
        let result = call_map_method_mut(&mut map, method, args);
        // Tier 1 promotion: if we inserted a gc-container, register the parent.
        if needs_promotion_map(method, args) {
            drop(map);
            receiver.gc_promote();
        }
        return result;
    }

    // ── String methods ──────────────────────────────────────────────────
    if let Some(s) = receiver.as_str_val() {
        return call_str_method(s, method, args);
    }

    // ── List methods (read-only) ────────────────────────────────────────
    if let Some(list) = receiver.as_list() {
        return call_list_method(&list, method, args);
    }

    // ── Map methods ─────────────────────────────────────────────────────
    if let Some(map) = receiver.as_map() {
        return call_map_method(&map, method, args);
    }

    // ── Number methods ──────────────────────────────────────────────────
    if let Some(n) = receiver.as_number() {
        return call_number_method(n, method, args);
    }

    Err(format!("No method '{method}' on value {:?}", receiver))
}

fn is_mutating_list_method(method: &str) -> bool {
    matches!(method, "push" | "set")
}

fn is_mutating_map_method(method: &str) -> bool {
    matches!(method, "insert")
}

/// Check if a list mutation just inserted a gc-container value.
fn needs_promotion_list(method: &str, args: &[Value]) -> bool {
    match method {
        "push" => args.first().is_some_and(|v| v.is_gc_container_value()),
        "set" => args.get(1).is_some_and(|v| v.is_gc_container_value()),
        _ => false,
    }
}

/// Check if a map mutation just inserted a gc-container value.
fn needs_promotion_map(_method: &str, args: &[Value]) -> bool {
    // "insert" takes (key, value) — check the value (args[1])
    args.get(1).is_some_and(|v| v.is_gc_container_value())
}

fn call_map_method_mut(map: &mut RyoMap, method: &str, args: &[Value]) -> Result<Value, String> {
    match method {
        "insert" => {
            arity(method, 2, args)?;
            let key = require_str("insert", &args[0])?;
            map.insert(Arc::from(key), args[1].clone());
            Ok(Value::null())
        }
        _ => Err(format!("No mutating method '{method}' on Map")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// String methods
// ═══════════════════════════════════════════════════════════════════════════

fn call_str_method(s: &str, method: &str, args: &[Value]) -> Result<Value, String> {
    match method {
        // ── str.len() → number ──────────────────────────────────────────
        "len" => {
            arity(method, 0, args)?;
            Ok(Value::number(s.chars().count() as f64))
        }

        // ── str.is_empty() → bool ──────────────────────────────────────
        "is_empty" => {
            arity(method, 0, args)?;
            Ok(Value::bool_(s.is_empty()))
        }

        // ── str.contains(sub) → bool ───────────────────────────────────
        "contains" => {
            arity(method, 1, args)?;
            let sub = require_str("contains", &args[0])?;
            Ok(Value::bool_(s.contains(sub)))
        }

        // ── str.starts_with(prefix) → bool ─────────────────────────────
        "starts_with" => {
            arity(method, 1, args)?;
            let pfx = require_str("starts_with", &args[0])?;
            Ok(Value::bool_(s.starts_with(pfx)))
        }

        // ── str.ends_with(suffix) → bool ───────────────────────────────
        "ends_with" => {
            arity(method, 1, args)?;
            let sfx = require_str("ends_with", &args[0])?;
            Ok(Value::bool_(s.ends_with(sfx)))
        }

        // ── str.trim() → string ────────────────────────────────────────
        "trim" => {
            arity(method, 0, args)?;
            Ok(Value::str(s.trim()))
        }

        // ── str.to_upper() → string ────────────────────────────────────
        "to_upper" => {
            arity(method, 0, args)?;
            Ok(Value::str(s.to_uppercase()))
        }

        // ── str.to_lower() → string ────────────────────────────────────
        "to_lower" => {
            arity(method, 0, args)?;
            Ok(Value::str(s.to_lowercase()))
        }

        // ── str.split(delim) → [string] ────────────────────────────────
        "split" => {
            arity(method, 1, args)?;
            let delim = require_str("split", &args[0])?;
            let parts: Vec<Value> = s.split(delim).map(Value::str).collect();
            Ok(Value::list(parts))
        }

        // ── str.replace(from, to) → string ─────────────────────────────
        "replace" => {
            arity(method, 2, args)?;
            let from = require_str("replace", &args[0])?;
            let to = require_str("replace", &args[1])?;
            Ok(Value::str(s.replace(from, to)))
        }

        // ── str.slice(start, end?) → string ────────────────────────────
        "slice" => {
            if args.is_empty() || args.len() > 2 {
                return Err("slice() expects 1 or 2 arguments".into());
            }
            let start = require_usize("slice", &args[0])?;
            let chars: Vec<char> = s.chars().collect();
            let end = if args.len() == 2 {
                require_usize("slice", &args[1])?.min(chars.len())
            } else {
                chars.len()
            };
            if start > end || start > chars.len() {
                return Ok(Value::str(""));
            }
            let result: String = chars[start..end].iter().collect();
            Ok(Value::str(result))
        }

        // ── str.index_of(sub) → number | null ──────────────────────────
        "index_of" => {
            arity(method, 1, args)?;
            let sub = require_str("index_of", &args[0])?;
            match s.find(sub) {
                Some(byte_pos) => {
                    let char_pos = s[..byte_pos].chars().count();
                    Ok(Value::number(char_pos as f64))
                }
                None => Ok(Value::null()),
            }
        }

        // ── str.to_int() → number ──────────────────────────────────────
        "to_int" => {
            arity(method, 0, args)?;
            s.parse::<i64>()
                .map(|n| Value::number(n as f64))
                .map_err(|_| "Cannot convert string to integer".into())
        }

        // ── str.to_float() → number ────────────────────────────────────
        "to_float" => {
            arity(method, 0, args)?;
            s.parse::<f64>()
                .map(Value::number)
                .map_err(|_| "Cannot convert string to float".into())
        }

        // ── str.chars() → [string] ─────────────────────────────────────
        "chars" => {
            arity(method, 0, args)?;
            let chars: Vec<Value> = s.chars().map(|c| Value::str(c.to_string())).collect();
            Ok(Value::list(chars))
        }

        _ => Err(format!("No method '{method}' on String")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// List methods
// ═══════════════════════════════════════════════════════════════════════════

fn call_list_method(list: &[Value], method: &str, args: &[Value]) -> Result<Value, String> {
    match method {
        // ── list.len() → number ─────────────────────────────────────────
        "len" => {
            arity(method, 0, args)?;
            Ok(Value::number(list.len() as f64))
        }

        // ── list.is_empty() → bool ─────────────────────────────────────
        "is_empty" => {
            arity(method, 0, args)?;
            Ok(Value::bool_(list.is_empty()))
        }

        // ── list.first() → value | null ─────────────────────────────────
        "first" => {
            arity(method, 0, args)?;
            Ok(list.first().cloned().unwrap_or(Value::null()))
        }

        // ── list.last() → value | null ──────────────────────────────────
        "last" => {
            arity(method, 0, args)?;
            Ok(list.last().cloned().unwrap_or(Value::null()))
        }

        // ── list.contains(value) → bool ─────────────────────────────────
        "contains" => {
            arity(method, 1, args)?;
            Ok(Value::bool_(list.contains(&args[0])))
        }

        // ── list.reverse() → [value] ───────────────────────────────────
        "reverse" => {
            arity(method, 0, args)?;
            let mut rev = list.to_vec();
            rev.reverse();
            Ok(Value::list(rev))
        }

        // ── list.slice(start, end?) → [value] ──────────────────────────
        "slice" => {
            if args.is_empty() || args.len() > 2 {
                return Err("slice() expects 1 or 2 arguments".into());
            }
            let start = require_usize("slice", &args[0])?;
            let end = if args.len() == 2 {
                require_usize("slice", &args[1])?.min(list.len())
            } else {
                list.len()
            };
            if start > end || start > list.len() {
                return Ok(Value::list(vec![]));
            }
            Ok(Value::list(list[start..end].to_vec()))
        }

        // ── list.join(sep) → string ────────────────────────────────────
        "join" => {
            arity(method, 1, args)?;
            let sep = require_str("join", &args[0])?;
            let parts: Vec<String> = list.iter().map(|v| v.stringify()).collect();
            Ok(Value::str(parts.join(sep)))
        }

        // ── list.index_of(value) → number | null ───────────────────────
        "index_of" => {
            arity(method, 1, args)?;
            match list.iter().position(|v| v == &args[0]) {
                Some(i) => Ok(Value::number(i as f64)),
                None => Ok(Value::null()),
            }
        }

        // ── list.flat() → [value] ─────────────────────────────────────
        "flat" => {
            arity(method, 0, args)?;
            let mut out = Vec::new();
            for item in list.iter() {
                if let Some(inner) = item.as_list() {
                    out.extend(inner.iter().cloned());
                } else {
                    out.push(item.clone());
                }
            }
            Ok(Value::list(out))
        }

        "remove" => {
            arity(method, 1, args)?;
            let mut out = Vec::new();
            for item in list.iter() {
                if item != &args[0] {
                    out.push(item.clone());
                }
            }
            Ok(Value::list(out))
        }

        "pop" => {
            arity(method, 0, args)?;
            if let Some((last, rest)) = list.split_last() {
                Ok(Value::list(vec![Value::list(rest.to_vec()), last.clone()]))
            } else {
                Ok(Value::list(vec![Value::list(vec![]), Value::null()]))
            }
        }
        _ => Err(format!("No method '{method}' on List")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// List methods (mutating — modify in place, return Null)
// ═══════════════════════════════════════════════════════════════════════════

fn call_list_method_mut(
    list: &mut Vec<Value>,
    method: &str,
    args: &[Value],
) -> Result<Value, String> {
    match method {
        // ── list.push(value) → null (appends in place) ──────────────────
        "push" => {
            arity(method, 1, args)?;
            list.push(args[0].clone());
            Ok(Value::null())
        }

        // ── list.set(index, value) → null (sets/extends in place) ───────
        "set" => {
            arity(method, 2, args)?;
            let index = require_usize("set", &args[0])?;
            // Extend with nulls if needed
            if index >= list.len() {
                list.resize(index + 1, Value::null());
            }
            list[index] = args[1].clone();
            Ok(Value::null())
        }

        _ => Err(format!("No mutating method '{method}' on List")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Map methods
// ═══════════════════════════════════════════════════════════════════════════

fn call_map_method(map: &RyoMap, method: &str, args: &[Value]) -> Result<Value, String> {
    match method {
        // ── map.len() → number ──────────────────────────────────────────
        "len" => {
            arity(method, 0, args)?;
            Ok(Value::number(map.len() as f64))
        }

        // ── map.is_empty() → bool ──────────────────────────────────────
        "is_empty" => {
            arity(method, 0, args)?;
            Ok(Value::bool_(map.is_empty()))
        }

        // ── map.keys() → [string] ──────────────────────────────────────
        "keys" => {
            arity(method, 0, args)?;
            let keys: Vec<Value> = map
                .keys()
                .map(|k: &Arc<str>| Value::str(k.as_ref()))
                .collect();
            Ok(Value::list(keys))
        }

        // ── map.values() → [value] ─────────────────────────────────────
        "values" => {
            arity(method, 0, args)?;
            let vals: Vec<Value> = map.values().cloned().collect();
            Ok(Value::list(vals))
        }

        // ── map.has(key) → bool ─────────────────────────────────────────
        "has" => {
            arity(method, 1, args)?;
            let key = require_str("has", &args[0])?;
            Ok(Value::bool_(map.contains_key(key)))
        }

        // ── map.get(key, default?) → value ──────────────────────────────
        "get_key" => {
            if args.is_empty() || args.len() > 2 {
                return Err("get() expects 1 or 2 arguments".into());
            }
            let key = require_str("get_key", &args[0])?;
            let default = args.get(1).cloned().unwrap_or(Value::null());
            Ok(map.get(key).cloned().unwrap_or(default))
        }

        // ── map.entries() → [[key, value]] ──────────────────────────────
        "entries" => {
            arity(method, 0, args)?;
            let entries: Vec<Value> = map
                .iter()
                .map(|(k, v): (&Arc<str>, &Value)| {
                    Value::list(vec![Value::str(k.as_ref()), v.clone()])
                })
                .collect();
            Ok(Value::list(entries))
        }

        _ => Err(format!("No method '{method}' on Map")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Number methods
// ═══════════════════════════════════════════════════════════════════════════

fn call_number_method(n: f64, method: &str, args: &[Value]) -> Result<Value, String> {
    match method {
        // ── num.abs() → number ──────────────────────────────────────────
        "abs" => {
            arity(method, 0, args)?;
            Ok(Value::number(n.abs()))
        }

        // ── num.floor() → number ────────────────────────────────────────
        "floor" => {
            arity(method, 0, args)?;
            Ok(Value::number(n.floor()))
        }

        // ── num.ceil() → number ─────────────────────────────────────────
        "ceil" => {
            arity(method, 0, args)?;
            Ok(Value::number(n.ceil()))
        }

        // ── num.round() → number ────────────────────────────────────────
        "round" => {
            arity(method, 0, args)?;
            Ok(Value::number(n.round()))
        }

        // ── num.to_str() → string ──────────────────────────────────────
        "to_str" => {
            arity(method, 0, args)?;
            Ok(Value::str(n.to_string()))
        }

        _ => Err(format!("No method '{method}' on Number")),
    }
}

// ═══════════════════════════════════════════════════════════════════════════
// Helpers
// ═══════════════════════════════════════════════════════════════════════════

/// Validate exact argument count.
fn arity(method: &str, expected: usize, args: &[Value]) -> Result<(), String> {
    if args.len() != expected {
        Err(format!(
            "{method}() expects {expected} argument(s), got {}",
            args.len()
        ))
    } else {
        Ok(())
    }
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
