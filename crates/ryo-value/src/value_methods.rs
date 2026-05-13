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

use crate::method::{self, BytesMethod, ListMethod, MapMethod, NumberMethod, StrMethod};
use crate::value::{RyoMap, Value};
use base64::{Engine as _, engine::general_purpose};
use memchr::{memchr, memchr_iter, memmem};
use rustc_hash::FxHashMap;
use std::sync::Arc;

#[derive(Clone, Copy)]
struct NumericAgg {
    min: f64,
    max: f64,
    sum: f64,
    count: u64,
}

impl NumericAgg {
    #[inline]
    fn new(value: f64) -> Self {
        Self {
            min: value,
            max: value,
            sum: value,
            count: 1,
        }
    }

    #[inline]
    fn add(&mut self, value: f64) {
        if value < self.min {
            self.min = value;
        }
        if value > self.max {
            self.max = value;
        }
        self.sum += value;
        self.count += 1;
    }
}

#[derive(Clone, Copy)]
enum NumericParseMode {
    Int,
    Float,
    FixedDecimal { scale: i64, output_scaled: bool },
}

struct DelimitedStatsOptions {
    field_sep: u8,
    record_sep: u8,
    group_by: usize,
    value_col: usize,
    parse_mode: NumericParseMode,
    strict: bool,
    trim_cr: bool,
    skip_header: bool,
    groups_hint: usize,
}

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
        StrMethod::SplitOnce => {
            let delim = require_str(m.name(), &args[0])?;
            Ok(s.split_once(delim)
                .map(|(left, right)| Value::list(vec![Value::str(left), Value::str(right)]))
                .unwrap_or_else(Value::null))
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

        BytesMethod::IndexOf => {
            let start = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(b.len())
            } else {
                0
            };
            let haystack = &b[start..];

            if let Some(byte) = args[0].as_number() {
                if !byte.is_finite() || byte.fract() != 0.0 || !(0.0..=255.0).contains(&byte) {
                    return Err(
                        "index_of() expects a byte number in the range 0..255 or a bytes needle"
                            .into(),
                    );
                }

                return Ok(match memchr(byte as u8, haystack) {
                    Some(pos) => Value::number((start + pos) as f64),
                    None => Value::null(),
                });
            }

            let needle = args[0].as_bytes_val().ok_or_else(|| {
                "index_of() expects a byte number in the range 0..255 or a bytes needle".to_string()
            })?;

            if needle.is_empty() {
                return Ok(Value::number(start as f64));
            }

            Ok(match memmem::find(haystack, needle) {
                Some(pos) => Value::number((start + pos) as f64),
                None => Value::null(),
            })
        }

        BytesMethod::DelimitedStats => {
            let options = args[0]
                .as_map()
                .ok_or_else(|| "delimited_stats() expects an options map".to_string())?;
            let options = parse_delimited_stats_options(m.name(), &options)?;
            delimited_stats(b, &options)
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

fn require_byte(method: &str, val: &Value) -> Result<u8, String> {
    match val.as_number() {
        Some(n) if n.is_finite() && n.fract() == 0.0 && (0.0..=255.0).contains(&n) => Ok(n as u8),
        _ => Err(format!(
            "{method}() expects a byte number in the range 0..255"
        )),
    }
}

fn parse_delimited_stats_options(
    method: &str,
    options: &RyoMap,
) -> Result<DelimitedStatsOptions, String> {
    let field_sep = option_byte(method, options, "field_sep")?
        .or(option_byte(method, options, "separator")?)
        .ok_or_else(|| format!("{method}() requires field_sep"))?;
    let record_sep = option_byte(method, options, "record_sep")?
        .or(option_byte(method, options, "line_end")?)
        .unwrap_or(b'\n');
    let group_by = option_usize(method, options, "group_by")?
        .or(option_usize(method, options, "key")?)
        .unwrap_or(0);
    let value_col = option_usize(method, options, "value")?
        .or(option_usize(method, options, "value_col")?)
        .unwrap_or(1);
    let value_type = option_str(options, "value_type").unwrap_or("float");
    let output_scaled = option_str(options, "output") == Some("scaled");
    let parse_mode = match value_type {
        "int" | "integer" => NumericParseMode::Int,
        "float" | "number" => NumericParseMode::Float,
        "fixed" | "fixed_decimal" | "decimal" => {
            let scale = option_i64(method, options, "scale")?
                .ok_or_else(|| format!("{method}(): fixed_decimal requires scale"))?;
            if scale <= 0 {
                return Err(format!("{method}(): scale must be greater than zero"));
            }
            NumericParseMode::FixedDecimal {
                scale,
                output_scaled,
            }
        }
        other => {
            return Err(format!(
                "{method}(): value_type must be int, float, or fixed_decimal, got {other:?}"
            ));
        }
    };

    Ok(DelimitedStatsOptions {
        field_sep,
        record_sep,
        group_by,
        value_col,
        parse_mode,
        strict: option_bool(options, "strict").unwrap_or(false),
        trim_cr: option_bool(options, "trim_cr").unwrap_or(record_sep == b'\n'),
        skip_header: option_bool(options, "skip_header").unwrap_or(false),
        groups_hint: option_usize(method, options, "groups_hint")?.unwrap_or(1024),
    })
}

fn delimited_stats(bytes: &[u8], options: &DelimitedStatsOptions) -> Result<Value, String> {
    let mut stats: FxHashMap<Vec<u8>, NumericAgg> =
        FxHashMap::with_capacity_and_hasher(options.groups_hint, Default::default());
    let mut record_start = 0usize;
    let mut record_index = 0usize;

    for record_end in memchr_iter(options.record_sep, bytes).chain(std::iter::once(bytes.len())) {
        if record_end > record_start {
            let mut end = record_end;
            if options.trim_cr && end > record_start && bytes[end - 1] == b'\r' {
                end -= 1;
            }
            if !options.skip_header || record_index > 0 {
                scan_delimited_record(&bytes[record_start..end], options, &mut stats)?;
            }
        }

        record_index += 1;
        record_start = record_end.saturating_add(1);
    }

    let mut out = RyoMap::with_capacity(stats.len());
    for (key, agg) in stats {
        let key = String::from_utf8(key)
            .map_err(|e| format!("delimited_stats(): group key is not valid UTF-8: {e}"))?;

        let mut entry = RyoMap::with_capacity(4);
        entry.insert_new(Arc::<str>::from("min"), Value::number(agg.min));
        entry.insert_new(Arc::<str>::from("max"), Value::number(agg.max));
        entry.insert_new(Arc::<str>::from("sum"), Value::number(agg.sum));
        entry.insert_new(Arc::<str>::from("count"), Value::number(agg.count as f64));

        out.insert(Arc::<str>::from(key), Value::map(entry));
    }

    Ok(Value::map(out))
}

fn scan_delimited_record(
    record: &[u8],
    options: &DelimitedStatsOptions,
    stats: &mut FxHashMap<Vec<u8>, NumericAgg>,
) -> Result<(), String> {
    let Some((key, value_bytes)) = select_delimited_fields(
        record,
        options.field_sep,
        options.group_by,
        options.value_col,
    ) else {
        return if options.strict {
            Err("delimited_stats(): record is missing required fields".into())
        } else {
            Ok(())
        };
    };

    let Some(value) = parse_numeric_field(value_bytes, options.parse_mode) else {
        return if options.strict {
            Err("delimited_stats(): numeric field is invalid".into())
        } else {
            Ok(())
        };
    };

    match stats.get_mut(key) {
        Some(agg) => agg.add(value),
        None => {
            stats.insert(key.to_vec(), NumericAgg::new(value));
        }
    }

    Ok(())
}

fn select_delimited_fields<'a>(
    record: &'a [u8],
    field_sep: u8,
    group_by: usize,
    value_col: usize,
) -> Option<(&'a [u8], &'a [u8])> {
    let mut group = None;
    let mut value = None;
    let mut field_index = 0usize;
    let mut field_start = 0usize;

    loop {
        let field_end = memchr(field_sep, &record[field_start..])
            .map(|pos| field_start + pos)
            .unwrap_or(record.len());
        let field = &record[field_start..field_end];

        if field_index == group_by {
            group = Some(field);
        }
        if field_index == value_col {
            value = Some(field);
        }
        if group.is_some() && value.is_some() {
            return Some((group?, value?));
        }
        if field_end == record.len() {
            return None;
        }

        field_index += 1;
        field_start = field_end + 1;
    }
}

fn parse_numeric_field(bytes: &[u8], mode: NumericParseMode) -> Option<f64> {
    let bytes = trim_ascii(bytes);
    match mode {
        NumericParseMode::Int => parse_ascii_i64(bytes).map(|n| n as f64),
        NumericParseMode::Float => std::str::from_utf8(bytes).ok()?.parse::<f64>().ok(),
        NumericParseMode::FixedDecimal {
            scale,
            output_scaled,
        } => {
            let scaled = parse_fixed_decimal_scaled(bytes, scale)?;
            if output_scaled {
                Some(scaled as f64)
            } else {
                Some(scaled as f64 / scale as f64)
            }
        }
    }
}

fn parse_ascii_i64(bytes: &[u8]) -> Option<i64> {
    if bytes.is_empty() {
        return None;
    }

    let mut index = 0usize;
    let mut negative = false;
    if bytes[index] == b'-' {
        negative = true;
        index += 1;
    } else if bytes[index] == b'+' {
        index += 1;
    }

    let mut value = 0i64;
    let mut saw_digit = false;
    while index < bytes.len() {
        let byte = bytes[index];
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
        saw_digit = true;
        index += 1;
    }

    if !saw_digit {
        return None;
    }
    Some(if negative { -value } else { value })
}

fn parse_fixed_decimal_scaled(bytes: &[u8], scale: i64) -> Option<i64> {
    if bytes.is_empty() {
        return None;
    }

    let mut index = 0usize;
    let mut negative = false;
    if bytes[index] == b'-' {
        negative = true;
        index += 1;
    } else if bytes[index] == b'+' {
        index += 1;
    }

    let mut value = 0i64;
    let mut frac_scale = 1i64;
    let mut after_dot = false;
    let mut saw_digit = false;

    while index < bytes.len() {
        let byte = bytes[index];
        if byte == b'.' {
            if after_dot {
                return None;
            }
            after_dot = true;
            index += 1;
            continue;
        }
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(i64::from(byte - b'0'))?;
        if after_dot {
            frac_scale = frac_scale.checked_mul(10)?;
        }
        saw_digit = true;
        index += 1;
    }

    if !saw_digit {
        return None;
    }

    let scaled = if frac_scale == scale {
        value
    } else if frac_scale < scale && scale % frac_scale == 0 {
        value.checked_mul(scale / frac_scale)?
    } else if frac_scale > scale && frac_scale % scale == 0 {
        value / (frac_scale / scale)
    } else {
        return None;
    };

    Some(if negative { -scaled } else { scaled })
}

fn trim_ascii(mut bytes: &[u8]) -> &[u8] {
    while matches!(bytes.first(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        bytes = &bytes[1..];
    }
    while matches!(bytes.last(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
        bytes = &bytes[..bytes.len() - 1];
    }
    bytes
}

fn option_value<'a>(options: &'a RyoMap, key: &str) -> Option<&'a Value> {
    options.get(key)
}

fn option_str<'a>(options: &'a RyoMap, key: &str) -> Option<&'a str> {
    option_value(options, key).and_then(Value::as_str_val)
}

fn option_bool(options: &RyoMap, key: &str) -> Option<bool> {
    option_value(options, key).and_then(Value::as_bool)
}

fn option_byte(method: &str, options: &RyoMap, key: &str) -> Result<Option<u8>, String> {
    option_value(options, key)
        .map(|value| require_byte(method, value))
        .transpose()
}

fn option_usize(method: &str, options: &RyoMap, key: &str) -> Result<Option<usize>, String> {
    option_value(options, key)
        .map(|value| require_non_negative_usize(method, key, value))
        .transpose()
}

fn option_i64(method: &str, options: &RyoMap, key: &str) -> Result<Option<i64>, String> {
    option_value(options, key)
        .map(|value| require_i64(method, key, value))
        .transpose()
}

fn require_non_negative_usize(method: &str, key: &str, val: &Value) -> Result<usize, String> {
    match val.as_number() {
        Some(n) if n.is_finite() && n.fract() == 0.0 && n >= 0.0 => Ok(n as usize),
        _ => Err(format!(
            "{method}(): option {key} must be a non-negative integer"
        )),
    }
}

fn require_i64(method: &str, key: &str, val: &Value) -> Result<i64, String> {
    match val.as_number() {
        Some(n)
            if n.is_finite()
                && n.fract() == 0.0
                && n >= i64::MIN as f64
                && n <= i64::MAX as f64 =>
        {
            Ok(n as i64)
        }
        _ => Err(format!("{method}(): option {key} must be an integer")),
    }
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
