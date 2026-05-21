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
use crate::value::{LazyOp, LazyStreamDef, RyoBytes, RyoMap, Value, ValueKind};
use base64::{Engine as _, engine::general_purpose};
use bytes::BytesMut;
use memchr::{memchr, memchr_iter, memmem};

/// Call `method` on `receiver` with the given `args`.
///
/// Returns `Ok(value)` on success, `Err(message)` on failure.
/// Mutating methods modify the receiver in place and return Null.
pub fn call_method(receiver: &Value, method_name: &str, args: &[Value]) -> Result<Value, String> {
    match receiver.kind() {
        ValueKind::Bytes(b) => match BytesMethod::from_name(method_name) {
            Some(m) => exec_bytes(receiver, &b, m, args),
            None => Err(format!("No method '{method_name}' on Bytes")),
        },

        ValueKind::Str(s) => match StrMethod::from_name(method_name) {
            Some(m) => exec_str(s, m, args),
            None => Err(format!("No method '{method_name}' on String")),
        },

        ValueKind::Number(n) => match NumberMethod::from_name(method_name) {
            Some(m) => exec_number(n, m, args),
            None => Err(format!("No method '{method_name}' on Number")),
        },

        ValueKind::Html(s) => match StrMethod::from_name(method_name) {
            Some(m) => exec_str(s, m, args),
            None => Err(format!("No method '{method_name}' on Html")),
        },

        ValueKind::List(_) => {
            // mutating path first
            if let Some(m) = ListMethod::from_name(method_name) {
                if m.is_mutating() {
                    if let Some(check) = receiver.as_list_mut_checked() {
                        return match check {
                            Ok(mut list) => {
                                let result = exec_list_mut(&mut list, m, args);
                                if needs_gc_promotion_list(m, args) {
                                    drop(list);
                                    receiver.gc_promote();
                                }
                                result
                            }
                            Err(_frozen) => Err(format!(
                                "Cannot call '.{method_name}()': value belongs to immutable server state. Use a Store for mutable shared data"
                            )),
                        };
                    }
                }
                // read-only path
                let list = receiver.as_list().unwrap();
                return exec_list(&list, m, args);
            }
            Err(format!("No method '{method_name}' on List"))
        }

        ValueKind::Map(_) => {
            // mutating path first
            if let Some(m) = MapMethod::from_name(method_name) {
                if m.is_mutating() {
                    if let Some(check) = receiver.as_map_mut_checked() {
                        return match check {
                            Ok(mut map) => {
                                let result = exec_map_mut(&mut map, m, args);
                                if needs_gc_promotion_map(m, args) {
                                    drop(map);
                                    receiver.gc_promote();
                                }
                                result
                            }
                            Err(_frozen) => Err(format!(
                                "Cannot call '.{method_name}()': value belongs to immutable server state. Use a Store for mutable shared data"
                            )),
                        };
                    }
                }
                // read-only path
                let map = receiver.as_map().unwrap();
                return exec_map(&map, m, args);
            }
            Err(format!("No method '{method_name}' on Map"))
        }

        ValueKind::StructInstance(inst) => {
            // struct field access via map methods
            match MapMethod::from_name(method_name) {
                Some(m) => {
                    let map = receiver.as_map().unwrap();
                    exec_map(&map, m, args)
                }
                None => Err(format!("No method '{method_name}' on {}", inst.type_name)),
            }
        }

        kind => Err(format!("No method '{method_name}' on {:?}", kind)),
    }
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
        ListMethod::Stream => Ok(Value::lazy_stream(LazyStreamDef {
            source: Value::list(list.to_vec()),
            ops: Vec::new(),
        })),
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
        MapMethod::Keys => Ok(Value::list(map.keys().cloned().collect())),
        MapMethod::Values => Ok(Value::list(map.values().cloned().collect())),
        MapMethod::Has => Ok(Value::bool_(map.contains_value_key(&args[0]))),
        MapMethod::GetKey => {
            let default = args.get(1).cloned().unwrap_or(Value::null());
            Ok(map.get_value(&args[0]).cloned().unwrap_or(default))
        }
        MapMethod::Entries => Ok(Value::list(
            map.iter()
                .map(|(k, v)| Value::list(vec![k.clone(), v.clone()]))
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
            map.insert_value(args[0].clone(), args[1].clone());
            Ok(Value::null())
        }
        MapMethod::Remove => {
            map.remove_value(&args[0]);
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

fn exec_bytes(
    receiver: &Value,
    b: &RyoBytes,
    m: BytesMethod,
    args: &[Value],
) -> Result<Value, String> {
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
            Ok(match b.byte_at(idx)? {
                Some(byte) => Value::number(byte as f64),
                None => Value::null(),
            })
        }

        BytesMethod::IndexOf => {
            let start = args
                .get(1)
                .map(|arg| require_usize(m.name(), arg))
                .transpose()?
                .unwrap_or(0)
                .min(b.len());

            let arg0 = &args[0];

            // Fast byte path
            if let Some(byte) = arg0.as_number() {
                if byte.is_finite() && byte.fract() == 0.0 && (0.0..=255.0).contains(&byte) {
                    return Ok(match b.index_of_byte(byte as u8, start)? {
                        Some(pos) => Value::number(pos as f64),
                        None => Value::null(),
                    });
                }

                return Err(
                    "index_of() expects a byte number in the range 0..255 or a bytes needle".into(),
                );
            }

            // Bytes needle path
            let needle = arg0.as_bytes_buf().ok_or_else(|| {
                "index_of() expects a byte number in the range 0..255 or a bytes needle".to_string()
            })?;

            if needle.is_empty() {
                return Ok(Value::number(start as f64));
            }

            Ok(match b.index_of_bytes(needle.as_ref(), start)? {
                Some(pos) => Value::number(pos as f64),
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

            let sliced = b.slice(start..end);

            let val = Value::bytes(sliced);

            Ok(val)
        }

        BytesMethod::Concat => {
            let other = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "concat() expects a bytes argument".to_string())?;

            let mut buf = BytesMut::with_capacity(b.len() + 1);

            buf.extend_from_slice(b.as_ref());
            buf.extend_from_slice(other.as_ref());

            let out = buf.freeze();
            Ok(Value::bytes(out))
        }

        BytesMethod::StartsWith => {
            let prefix = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "starts_with() expects a bytes argument".to_string())?;
            Ok(Value::bool_(b.starts_with(prefix.as_ref())))
        }

        BytesMethod::EndsWith => {
            let suffix = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "ends_with() expects a bytes argument".to_string())?;
            Ok(Value::bool_(b.ends_with(suffix.as_ref())))
        }

        BytesMethod::Eq => {
            let other = args[0]
                .as_bytes_buf()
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

        BytesMethod::ToStr => {
            let start = if let Some(arg) = args.get(0) {
                require_usize(m.name(), arg)?.min(b.len())
            } else {
                0
            };

            let end = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(b.len())
            } else {
                b.len()
            };

            if start > end {
                return Ok(Value::str(""));
            }

            let decoded = b.with_window(start..end, |window| {
                std::str::from_utf8(window).map(str::to_owned)
            })?;
            match decoded {
                Ok(s) => Ok(Value::str(s)),
                Err(_) => Err("Invalid UTF-8 sequence in bytes".into()),
            }
        }

        BytesMethod::ToList => Ok(Value::list(
            b.iter().map(|&byte| Value::number(byte as f64)).collect(),
        )),

        BytesMethod::ToFixedDecimal => {
            let (start, end, scale_arg) = match args.len() {
                1 => (0, b.len(), &args[0]),
                3 => {
                    let start = require_usize(m.name(), &args[0])?.min(b.len());
                    let end = require_usize(m.name(), &args[1])?.min(b.len());
                    (start, end, &args[2])
                }
                _ => {
                    return Err("to_fixed_decimal() expects scale or start, end, scale".into());
                }
            };

            if start > end {
                return Ok(Value::null());
            }

            let scale = require_i64(m.name(), "scale", scale_arg)?;
            if scale <= 0 {
                return Err("to_fixed_decimal(): scale must be greater than zero".into());
            }

            Ok(
                match b.with_window(start..end, |window| {
                    to_fixed_decimal(window, 0, window.len(), scale as u32)
                })? {
                    Some(value) => Value::number(value as f64 / POW10[scale as usize] as f64),
                    None => Value::null(),
                },
            )
        }

        BytesMethod::Split => {
            let delim = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "split() expects a bytes argument".to_string())?;
            if delim.is_empty() {
                return Err("split() delimiter cannot be empty".into());
            }
            let mut out = Vec::new();
            let mut start = 0usize;
            for pos in memmem::find_iter(b, delim.as_ref()) {
                out.push(Value::bytes(b.slice(start..pos)));
                start = pos + delim.len();
            }
            out.push(Value::bytes(b.slice(start..b.len())));
            Ok(Value::list(out))
        }

        BytesMethod::IndexOfAny => {
            let needles = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "index_of_any() expects a bytes argument".to_string())?;
            if needles.is_empty() {
                return Err("index_of_any() needles cannot be empty".into());
            }

            let start = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(b.len())
            } else {
                0
            };

            let hay = &b[start..];

            let found = match needles.len() {
                1 => memchr::memchr(needles[0], hay),
                2 => memchr::memchr2(needles[0], needles[1], hay),
                3 => memchr::memchr3(needles[0], needles[1], needles[2], hay),
                _ => {
                    let mut table = [false; 256];
                    for &n in needles.iter() {
                        table[n as usize] = true;
                    }
                    hay.iter().position(|&x| table[x as usize])
                }
            };

            Ok(match found {
                Some(pos) => Value::number((start + pos) as f64),
                None => Value::null(),
            })
        }

        BytesMethod::FindByte => {
            // returns all indexes of the given byte in the bytes value
            let byte = require_byte(m.name(), &args[0])?;
            let start = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(b.len())
            } else {
                0
            };
            let haystack = &b[start..];
            let out = memchr_iter(byte, haystack)
                .map(|pos| Value::number((start + pos) as f64))
                .collect();
            Ok(Value::list(out))
        }
        BytesMethod::ToInt => {
            let len = b.len();
            let start = if let Some(arg) = args.get(0) {
                require_usize(m.name(), arg)?.min(len)
            } else {
                0
            };
            let end = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(len)
            } else {
                len
            };
            if start >= end {
                return Ok(Value::null());
            }
            let parsed = b.with_window(start..end, |slice| {
                let (neg, digits) = match slice.first() {
                    Some(b'-') => (true, &slice[1..]),
                    Some(b'+') => (false, &slice[1..]),
                    _ => (false, slice),
                };
                if digits.is_empty() {
                    return None;
                }
                let mut val: i64 = 0;
                for &c in digits {
                    let d = (c.wrapping_sub(b'0')) as i64;
                    if d > 9 {
                        return None;
                    }
                    val = val.checked_mul(10).and_then(|v| v.checked_add(d))?;
                }
                Some(if neg { val.wrapping_neg() } else { val })
            })?;
            Ok(match parsed {
                Some(value) => Value::number(value as f64),
                None => Value::null(),
            })
        }

        BytesMethod::ToFloat => {
            let len = b.len();
            let start = if let Some(arg) = args.get(0) {
                require_usize(m.name(), arg)?.min(len)
            } else {
                0
            };
            let end = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(len)
            } else {
                len
            };
            if start >= end {
                return Ok(Value::null());
            }
            let parsed = b.with_window(start..end, |slice| {
                std::str::from_utf8(slice)
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
            })?;
            match parsed {
                Some(f) if f.is_finite() => Ok(Value::number(f)),
                _ => Ok(Value::null()),
            }
        }

        BytesMethod::CopyTo => {
            // copy_to(dest, dest_offset?, src_start?, src_end?)
            // Copies self[src_start..src_end] into a mutable clone of dest at dest_offset.
            // Returns the number of bytes written.
            // NOTE: dest is an Arc<Bytes> in the value layer; the write goes into a local
            // BytesMut copy. Full in-place mutation requires a dedicated mutable-bytes type.
            let dest = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "copy_to() expects a bytes argument for dest".to_string())?;
            let dest_len = dest.len();
            let dest_offset = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(dest_len)
            } else {
                0
            };
            let src_len = b.len();
            let src_start = if let Some(arg) = args.get(2) {
                require_usize(m.name(), arg)?.min(src_len)
            } else {
                0
            };
            let src_end = if let Some(arg) = args.get(3) {
                require_usize(m.name(), arg)?.min(src_len)
            } else {
                src_len
            };
            let src_end = src_end.max(src_start);
            let src_slice = &b[src_start..src_end];
            let write_len = src_slice.len().min(dest_len.saturating_sub(dest_offset));
            let mut buf = BytesMut::from(dest.as_ref());
            buf[dest_offset..dest_offset + write_len].copy_from_slice(&src_slice[..write_len]);
            Ok(Value::number(write_len as f64))
        }

        BytesMethod::EqWindow => {
            // eq_window(other, start, end) — compare b[start..end] against other bytes
            let other = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "eq_window() expects a bytes argument for other".to_string())?;
            let len = b.len();
            let start = require_usize(m.name(), &args[1])?.min(len);
            let end = require_usize(m.name(), &args[2])?.min(len).max(start);
            Ok(Value::bool_(&b[start..end] == other.as_ref()))
        }

        BytesMethod::NextLine => {
            // next_line(start) → [line_start, line_end, next_start] | null
            // line_end excludes the \n (and the \r of CRLF). next_start points past the \n.
            // Returns null when start >= buffer length (EOF).
            let len = b.len();
            let start = require_usize(m.name(), &args[0])?;
            if start >= len {
                return Ok(Value::null());
            }
            match b.index_of_byte(b'\n', start)? {
                Some(nl_pos) => {
                    let line_end = if nl_pos > start && b.byte_at(nl_pos - 1)? == Some(b'\r') {
                        nl_pos - 1
                    } else {
                        nl_pos
                    };
                    Ok(Value::list(vec![
                        Value::number(start as f64),
                        Value::number(line_end as f64),
                        Value::number((nl_pos + 1) as f64),
                    ]))
                }
                None => {
                    // Last line with no trailing newline
                    Ok(Value::list(vec![
                        Value::number(start as f64),
                        Value::number(len as f64),
                        Value::number(len as f64),
                    ]))
                }
            }
        }

        BytesMethod::NextField => {
            // next_field(delim, start) → [field_start, field_end, next_start] | null
            // Returns null when start >= buffer length.
            // When no delimiter is found the last field runs to end of buffer;
            // next_start == len signals the caller to stop iterating.
            let delim = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "next_field() expects a bytes argument for delim".to_string())?;
            if delim.is_empty() {
                return Err("next_field() delimiter cannot be empty".into());
            }
            let len = b.len();
            let start = require_usize(m.name(), &args[1])?;
            if start >= len {
                return Ok(Value::null());
            }
            match memmem::find(&b[start..], delim.as_ref()) {
                Some(rel) => {
                    let field_end = start + rel;
                    let next_start = field_end + delim.len();
                    Ok(Value::list(vec![
                        Value::number(start as f64),
                        Value::number(field_end as f64),
                        Value::number(next_start as f64),
                    ]))
                }
                None => {
                    // Last field — no delimiter found; runs to end of buffer
                    Ok(Value::list(vec![
                        Value::number(start as f64),
                        Value::number(len as f64),
                        Value::number(len as f64),
                    ]))
                }
            }
        }

        BytesMethod::SplitOffsets => {
            // split_offsets(delim, start?) → flat [s0,e0, s1,e1, ...] numbers
            // Zero-allocation split: emits start/end offset pairs for every field.
            let delim = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "split_offsets() expects a bytes argument for delim".to_string())?;
            if delim.is_empty() {
                return Err("split_offsets() delimiter cannot be empty".into());
            }
            let len = b.len();
            let base = if let Some(arg) = args.get(1) {
                require_usize(m.name(), arg)?.min(len)
            } else {
                0
            };
            let mut out = Vec::new();
            let mut field_start = base;
            for rel in memmem::find_iter(&b[base..], delim.as_ref()) {
                let field_end = base + rel;
                out.push(Value::number(field_start as f64));
                out.push(Value::number(field_end as f64));
                field_start = field_end + delim.len();
            }
            // Final field (may be empty if buffer ends with delimiter)
            out.push(Value::number(field_start as f64));
            out.push(Value::number(len as f64));
            Ok(Value::list(out))
        }

        BytesMethod::NextDelim => {
            // next_delim(needles, start) -> [idx, matched_byte] | null
            // - needles: bytes of delimiter bytes to match (must be non-empty)
            // - start: search start offset
            //
            // Example:
            //   next_delim(bytes(";\n"), 100) -> [137, 59] or [144, 10] or null

            let needles = args[0]
                .as_bytes_buf()
                .ok_or_else(|| "next_delim() expects a bytes argument for needles".to_string())?;
            if needles.is_empty() {
                return Err("next_delim() needles cannot be empty".into());
            }

            let len = b.len();
            let start = require_usize(m.name(), &args[1])?;
            if start >= len {
                return Ok(Value::null());
            }

            let hay = &b[start..];

            // Find relative position of first matching delimiter byte
            let rel = match needles.len() {
                1 => memchr::memchr(needles[0], hay),
                2 => memchr::memchr2(needles[0], needles[1], hay),
                3 => memchr::memchr3(needles[0], needles[1], needles[2], hay),
                _ => {
                    let mut table = [false; 256];
                    for &n in needles.iter() {
                        table[n as usize] = true;
                    }
                    hay.iter().position(|&x| table[x as usize])
                }
            };

            match rel {
                Some(r) => {
                    let idx = start + r;
                    let matched = b[idx];
                    Ok(Value::list(vec![
                        Value::number(idx as f64),
                        Value::number(matched as f64),
                    ]))
                }
                None => Ok(Value::null()),
            }
        }

        BytesMethod::NextByte => {
            // next_byte(byte, start) -> next_idx | null
            let byte = require_byte(m.name(), &args[0])?;
            let len = b.len();
            let start = require_usize(m.name(), &args[1])?;
            if start >= len {
                return Ok(Value::null());
            }

            let vals = match b.index_of_byte(byte, start)? {
                Some(line_end) => {
                    let line_start = start;
                    let next_start = line_end + 1;
                    Value::list(vec![
                        Value::number(line_start as f64),
                        Value::number(line_end as f64),
                        Value::number(next_start as f64),
                    ])
                }
                None => {
                    // Reached end of file without newline
                    Value::null()
                }
            };

            Ok(vals)
        }

        BytesMethod::Iter => {
            // iter(byte?) → lazy_stream
            //
            // Without argument: yields every byte as a number, O(1) space.
            // With argument:   encodes a FilterByte(needle) op so the for-in
            //                  driver can use SIMD memchr to skip directly to
            //                  each matching byte — O(n/W) per match, O(1) space.
            let ops = if let Some(byte_arg) = args.first() {
                let n = byte_arg
                    .as_number()
                    .ok_or_else(|| "iter() byte argument must be a number".to_string())?;
                if n.fract() != 0.0 || !(0.0..=255.0).contains(&n) {
                    return Err("iter() byte argument must be an integer in 0–255".into());
                }
                vec![LazyOp::SplitByte(n as u8)]
            } else {
                vec![]
            };
            Ok(Value::lazy_stream(LazyStreamDef {
                source: receiver.clone(),
                ops,
            }))
        }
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

const POW10: [i64; 19] = [
    1,
    10,
    100,
    1_000,
    10_000,
    100_000,
    1_000_000,
    10_000_000,
    100_000_000,
    1_000_000_000,
    10_000_000_000,
    100_000_000_000,
    1_000_000_000_000,
    10_000_000_000_000,
    100_000_000_000_000,
    1_000_000_000_000_000,
    10_000_000_000_000_000,
    100_000_000_000_000_000,
    1_000_000_000_000_000_000,
];

#[inline]
pub fn to_fixed_decimal(bytes: &[u8], start: usize, end: usize, scale: u32) -> Option<i64> {
    // cheap sanity
    if start >= end || (scale as usize) >= POW10.len() {
        return None;
    }

    let buf = &bytes[start..end]; // single bounds check
    let mut i = 0;
    let mut neg = false;

    // sign
    match buf.get(0)? {
        b'-' => {
            neg = true;
            i = 1;
        }
        b'+' => {
            i = 1;
        }
        _ => {}
    }
    if i == buf.len() {
        return None;
    }

    // locate '.' only once
    let dot_rel = memchr(b'.', &buf[i..]);
    let (int_slice, frac_slice) = match dot_rel {
        Some(pos) => (&buf[i..i + pos], &buf[i + pos + 1..]), // skip '.'
        None => (&buf[i..], &buf[i..i]),                      // empty frac
    };

    // ---------- parse integral part ----------
    let mut int_val: i64 = 0;
    for &c in int_slice {
        let d = (c.wrapping_sub(b'0')) as i64;
        if d > 9 {
            return None;
        } // non-digit
        // checked_mul / add
        int_val = int_val.checked_mul(10)?.checked_add(d)?;
    }

    // ---------- parse fractional part ----------
    let mut frac_val: i64 = 0;
    let mut frac_len = 0u32;
    for &c in frac_slice {
        let d = (c.wrapping_sub(b'0')) as i64;
        if d > 9 {
            return None;
        }
        if frac_len == scale {
            // too many digits → invalid
            return None;
        }
        frac_val = frac_val * 10 + d; // cannot overflow (≤1e18)
        frac_len += 1;
    }

    // ---------- scale adjustment ----------
    let scaled_int = int_val.checked_mul(POW10[scale as usize])?;
    let frac_adjust = POW10[(scale - frac_len) as usize] * frac_val;
    let mut total = scaled_int.checked_add(frac_adjust)?;

    if neg {
        total = -total;
    }
    Some(total)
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
