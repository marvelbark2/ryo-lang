use std::collections::HashMap;
use std::sync::Arc;

use super::{
    BinOp, Expr, ExprKind, GcCell, RuntimeControl, RyoMap, SendValue, StructInstance, Value,
};

// ── Duration method dispatch ─────────────────────────────────────────────────

pub(super) fn dispatch_duration_method(
    nanos: i64,
    method: &str,
    args: &[Value],
) -> Result<Value, RuntimeControl> {
    use ryo_value::value::format_duration;
    match method {
        "is_zero" => Ok(Value::bool_(nanos == 0)),
        "is_positive" => Ok(Value::bool_(nanos > 0)),
        "is_negative" => Ok(Value::bool_(nanos < 0)),
        "sign" => Ok(Value::number(nanos.signum() as f64)),
        "abs" => Ok(Value::duration(nanos.abs())),
        "in_nanoseconds" => Ok(Value::number(nanos as f64)),
        "in_microseconds" => Ok(Value::number(nanos as f64 / 1_000.0)),
        "in_milliseconds" => Ok(Value::number(nanos as f64 / 1_000_000.0)),
        "in_seconds" => Ok(Value::number(nanos as f64 / 1_000_000_000.0)),
        "in_minutes" => Ok(Value::number(nanos as f64 / 60_000_000_000.0)),
        "in_hours" => Ok(Value::number(nanos as f64 / 3_600_000_000_000.0)),
        "in_days" => Ok(Value::number(nanos as f64 / 86_400_000_000_000.0)),
        "whole_nanoseconds" => Ok(Value::number(nanos as f64)),
        "whole_microseconds" => Ok(Value::number((nanos / 1_000) as f64)),
        "whole_milliseconds" => Ok(Value::number((nanos / 1_000_000) as f64)),
        "whole_seconds" => Ok(Value::number((nanos / 1_000_000_000) as f64)),
        "whole_minutes" => Ok(Value::number((nanos / 60_000_000_000) as f64)),
        "whole_hours" => Ok(Value::number((nanos / 3_600_000_000_000) as f64)),
        "whole_days" => Ok(Value::number((nanos / 86_400_000_000_000) as f64)),
        "nanoseconds_part" => Ok(Value::number((nanos.abs() % 1_000) as f64)),
        "microseconds_part" => Ok(Value::number(((nanos.abs() % 1_000_000) / 1_000) as f64)),
        "milliseconds_part" => Ok(Value::number(
            ((nanos.abs() % 1_000_000_000) / 1_000_000) as f64,
        )),
        "seconds_part" => Ok(Value::number(
            ((nanos.abs() % 60_000_000_000) / 1_000_000_000) as f64,
        )),
        "minutes_part" => Ok(Value::number(
            ((nanos.abs() % 3_600_000_000_000) / 60_000_000_000) as f64,
        )),
        "hours_part" => Ok(Value::number(
            ((nanos.abs() % 86_400_000_000_000) / 3_600_000_000_000) as f64,
        )),
        "round" | "floor" | "ceil" | "trunc" => {
            let unit = args
                .first()
                .and_then(|v| v.as_duration_nanos())
                .unwrap_or(1_000_000_000);
            if unit == 0 {
                return Err(RuntimeControl::Error(
                    "duration.round: unit must be non-zero".into(),
                ));
            }
            let result = match method {
                "floor" => {
                    let q = nanos.div_euclid(unit);
                    q * unit
                }
                "ceil" => {
                    let q = nanos.div_euclid(unit);
                    let rem = nanos.rem_euclid(unit);
                    if rem == 0 { q * unit } else { (q + 1) * unit }
                }
                "trunc" => (nanos / unit) * unit,
                _ => {
                    let q = nanos / unit;
                    let rem = nanos % unit;
                    if rem.abs() * 2 >= unit.abs() {
                        (q + rem.signum()) * unit
                    } else {
                        q * unit
                    }
                }
            };
            Ok(Value::duration(result))
        }
        "clamp" => {
            let min_ns = args
                .first()
                .and_then(|v| v.as_duration_nanos())
                .ok_or_else(|| {
                    RuntimeControl::Error("duration.clamp: first arg must be duration (min)".into())
                })?;
            let max_ns = args
                .get(1)
                .and_then(|v| v.as_duration_nanos())
                .ok_or_else(|| {
                    RuntimeControl::Error(
                        "duration.clamp: second arg must be duration (max)".into(),
                    )
                })?;
            Ok(Value::duration(nanos.clamp(min_ns, max_ns)))
        }
        "to_string" => Ok(Value::str(format_duration(nanos))),
        other => Err(RuntimeControl::Error(format!(
            "duration has no method '{other}'"
        ))),
    }
}

pub(super) fn dispatch_duration_ns_method(
    method: &str,
    args: &[Value],
) -> Result<Value, RuntimeControl> {
    fn require_num(args: &[Value], method: &str) -> Result<f64, RuntimeControl> {
        args.first().and_then(|v| v.as_number()).ok_or_else(|| {
            RuntimeControl::Error(format!("duration.{method}: expected a number argument"))
        })
    }
    match method {
        "from_nanoseconds" => Ok(Value::duration(require_num(args, method)? as i64)),
        "from_microseconds" => Ok(Value::duration(
            (require_num(args, method)? * 1_000.0) as i64,
        )),
        "from_milliseconds" => Ok(Value::duration(
            (require_num(args, method)? * 1_000_000.0) as i64,
        )),
        "from_seconds" => Ok(Value::duration(
            (require_num(args, method)? * 1_000_000_000.0) as i64,
        )),
        "from_minutes" => Ok(Value::duration(
            (require_num(args, method)? * 60_000_000_000.0) as i64,
        )),
        "from_hours" => Ok(Value::duration(
            (require_num(args, method)? * 3_600_000_000_000.0) as i64,
        )),
        "from_days" => Ok(Value::duration(
            (require_num(args, method)? * 86_400_000_000_000.0) as i64,
        )),
        "parse" => {
            let s = args
                .first()
                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                .ok_or_else(|| {
                    RuntimeControl::Error("duration.parse: expected a string argument".into())
                })?;
            parse_duration_str(&s)
        }
        other => Err(RuntimeControl::Error(format!(
            "duration.{other}: no such constructor"
        ))),
    }
}

fn parse_duration_str(s: &str) -> Result<Value, RuntimeControl> {
    let s = s.trim();
    let (s, sign) = if let Some(rest) = s.strip_prefix('-') {
        (rest, -1i64)
    } else {
        (s, 1i64)
    };
    let mut total: i64 = 0;
    let mut rem = s;
    if rem.is_empty() {
        return Err(RuntimeControl::Error("duration.parse: empty string".into()));
    }
    while !rem.is_empty() {
        let num_end = rem.find(|c: char| c.is_alphabetic()).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "duration.parse: expected unit after number in {s:?}"
            ))
        })?;
        let num_str = &rem[..num_end];
        let value: f64 = num_str.parse().map_err(|_| {
            RuntimeControl::Error(format!("duration.parse: invalid number {num_str:?}"))
        })?;
        rem = &rem[num_end..];
        let unit_end = rem.find(|c: char| c.is_ascii_digit()).unwrap_or(rem.len());
        let unit = &rem[..unit_end];
        rem = &rem[unit_end..];
        let ns = match unit {
            "ns" => value as i64,
            "us" => (value * 1_000.0) as i64,
            "ms" => (value * 1_000_000.0) as i64,
            "s" => (value * 1_000_000_000.0) as i64,
            "m" => (value * 60_000_000_000.0) as i64,
            "h" => (value * 3_600_000_000_000.0) as i64,
            "d" => (value * 86_400_000_000_000.0) as i64,
            other => {
                return Err(RuntimeControl::Error(format!(
                    "duration.parse: unknown unit {other:?}"
                )));
            }
        };
        total += ns;
    }
    Ok(Value::duration(sign * total))
}

pub(super) fn eval_binary(op: &BinOp, l: Value, r: Value) -> Result<Value, RuntimeControl> {
    use BinOp::*;
    if let (Some(a), Some(b)) = (l.as_duration_nanos(), r.as_duration_nanos()) {
        return match op {
            Add => Ok(Value::duration(a + b)),
            Sub => Ok(Value::duration(a - b)),
            Mul => Err(RuntimeControl::Error(
                "Cannot multiply two durations; use duration * number".into(),
            )),
            Div => {
                if b == 0 {
                    return Err(RuntimeControl::Error(
                        "Division by zero (duration / duration)".into(),
                    ));
                }
                Ok(Value::number(a as f64 / b as f64))
            }
            Mod => {
                if b == 0 {
                    return Err(RuntimeControl::Error(
                        "Division by zero (duration % duration)".into(),
                    ));
                }
                Ok(Value::duration(a % b))
            }
            Eq => Ok(Value::bool_(a == b)),
            Ne => Ok(Value::bool_(a != b)),
            Lt => Ok(Value::bool_(a < b)),
            Lte => Ok(Value::bool_(a <= b)),
            Gt => Ok(Value::bool_(a > b)),
            Gte => Ok(Value::bool_(a >= b)),
            And | Or => Err(RuntimeControl::Error(
                "Logical operators not valid for duration".into(),
            )),
        };
    }
    if let (Some(a), Some(b)) = (l.as_duration_nanos(), r.as_number()) {
        return match op {
            Mul => Ok(Value::duration((a as f64 * b) as i64)),
            Div => {
                if b == 0.0 {
                    return Err(RuntimeControl::Error(
                        "Division by zero (duration / number)".into(),
                    ));
                }
                Ok(Value::duration((a as f64 / b) as i64))
            }
            _ => Err(RuntimeControl::Error(format!(
                "Operator '{op:?}' not supported between duration and number"
            ))),
        };
    }
    if let (Some(a), Some(b)) = (l.as_number(), r.as_duration_nanos()) {
        return match op {
            Mul => Ok(Value::duration((a * b as f64) as i64)),
            _ => Err(RuntimeControl::Error(format!(
                "Operator '{op:?}' not supported between number and duration"
            ))),
        };
    }
    match op {
        Add => {
            if let (Some(a), Some(b)) = (l.as_number(), r.as_number()) {
                Ok(Value::number(a + b))
            } else if let (Some(a), Some(b)) = (l.as_str_val(), r.as_str_val()) {
                Ok(Value::str(format!("{}{}", a, b)))
            } else {
                Err(RuntimeControl::Error("Invalid + operands".into()))
            }
        }
        Sub => num_bin(l, r, |a, b| a - b),
        Mul => num_bin(l, r, |a, b| a * b),
        Div => {
            if r.as_number() == Some(0.0) {
                return Err(RuntimeControl::Error("Division by zero".into()));
            }
            num_bin(l, r, |a, b| a / b)
        }
        Mod => num_bin(l, r, |a, b| a % b),
        Eq => Ok(Value::bool_(eq_val(&l, &r))),
        Ne => Ok(Value::bool_(!eq_val(&l, &r))),
        Lt => num_cmp(l, r, |a, b| a < b),
        Lte => num_cmp(l, r, |a, b| a <= b),
        Gt => num_cmp(l, r, |a, b| a > b),
        Gte => num_cmp(l, r, |a, b| a >= b),
        And => Ok(Value::bool_(truthy(&l) && truthy(&r))),
        Or => {
            if truthy(&l) {
                Ok(l)
            } else {
                Ok(r)
            }
        }
    }
}

fn num_bin(l: Value, r: Value, f: fn(f64, f64) -> f64) -> Result<Value, RuntimeControl> {
    match (l.as_number(), r.as_number()) {
        (Some(a), Some(b)) => Ok(Value::number(f(a, b))),
        _ => Err(RuntimeControl::Error(
            "Numeric operator expects numbers".into(),
        )),
    }
}

fn num_cmp(l: Value, r: Value, f: fn(f64, f64) -> bool) -> Result<Value, RuntimeControl> {
    match (l.as_number(), r.as_number()) {
        (Some(a), Some(b)) => Ok(Value::bool_(f(a, b))),
        _ => Err(RuntimeControl::Error("Comparison expects numbers".into())),
    }
}

fn eq_val(a: &Value, b: &Value) -> bool {
    a == b
}

pub(super) fn deep_copy_value(v: &Value) -> Value {
    if let Some(list) = v.as_list() {
        let copied: Vec<Value> = list.iter().map(deep_copy_value).collect();
        Value::list(copied)
    } else if let Some(map) = v.as_map() {
        let mut copied = RyoMap::with_capacity(map.len());
        for (k, val) in map.iter() {
            copied.insert_new_value(k.clone(), deep_copy_value(val));
        }
        Value::map(copied)
    } else if let Some(s) = v.as_str_val() {
        Value::str(s)
    } else {
        v.clone()
    }
}

pub(super) fn truthy(v: &Value) -> bool {
    if v.is_null() {
        return false;
    }
    v.as_bool().unwrap_or(true)
}

pub(super) fn map_key_to_string(key: &Value) -> String {
    key.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| key.stringify())
}

pub(super) fn send_key_to_string(key: &SendValue) -> String {
    match key {
        SendValue::Str(text) => text.clone(),
        _ => send_to_value(key).stringify(),
    }
}

#[inline(always)]
pub(super) fn is_async_discard_pattern(expr: &Expr) -> bool {
    if let ExprKind::Call(callee, args) = &expr.kind {
        let n = args.len();
        match &callee.kind {
            ExprKind::Ident(name) if name == "async" && (n == 2 || n == 3) => return true,
            ExprKind::Member(_, method) if method.as_str() == "async" && (n == 1 || n == 2) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

pub(super) fn member_target_hint(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Ident(name) => format!(" on variable '{}'", name),
        _ => String::new(),
    }
}

const SEND_VALUE_MAX_DEPTH: usize = 128;

pub fn value_to_send(v: &Value) -> SendValue {
    value_to_send_with_depth(v, 0)
}

fn value_to_send_with_depth(v: &Value, depth: usize) -> SendValue {
    if depth >= SEND_VALUE_MAX_DEPTH {
        return SendValue::Str(v.stringify());
    }

    if v.is_null() {
        SendValue::Null
    } else if let Some(b) = v.as_bool() {
        SendValue::Bool(b)
    } else if let Some(n) = v.as_number() {
        SendValue::Number(n)
    } else if let Some(s) = v.as_str_val() {
        SendValue::Str(s.to_string())
    } else if let Some(m) = v.as_map() {
        let pairs = m
            .iter()
            .map(|(k, val)| {
                (
                    value_to_send_with_depth(k, depth + 1),
                    value_to_send_with_depth(val, depth + 1),
                )
            })
            .collect();
        SendValue::Map(pairs)
    } else if let Some(list) = v.as_list() {
        let items = list
            .iter()
            .map(|item| value_to_send_with_depth(item, depth + 1))
            .collect();
        SendValue::List(items)
    } else if let Some(inst) = v.as_struct_instance() {
        let fields = inst
            .fields
            .lock()
            .unwrap()
            .iter()
            .map(|(k, val)| {
                (
                    map_key_to_string(k),
                    value_to_send_with_depth(val, depth + 1),
                )
            })
            .collect();
        SendValue::Struct {
            type_name: inst.type_name.to_string(),
            fields,
        }
    } else {
        SendValue::Str(v.stringify())
    }
}

pub fn send_to_value(sv: &SendValue) -> Value {
    send_to_value_with_depth(sv, 0)
}

fn send_to_value_with_depth(sv: &SendValue, depth: usize) -> Value {
    if depth >= SEND_VALUE_MAX_DEPTH {
        return Value::str("<max-depth>");
    }

    match sv {
        SendValue::Null => Value::null(),
        SendValue::Bool(b) => Value::bool_(*b),
        SendValue::Number(n) => Value::number(*n),
        SendValue::Str(s) => Value::str(s.as_str()),
        SendValue::Map(pairs) => {
            let mut map = RyoMap::with_capacity(pairs.len());
            for (k, v) in pairs {
                map.insert_new_value(
                    send_to_value_with_depth(k, depth + 1),
                    send_to_value_with_depth(v, depth + 1),
                );
            }
            Value::map(map)
        }
        SendValue::List(items) => {
            let list: Vec<Value> = items
                .iter()
                .map(|item| send_to_value_with_depth(item, depth + 1))
                .collect();
            Value::list(list)
        }
        SendValue::Struct { type_name, fields } => {
            let mut map = RyoMap::with_capacity(fields.len());
            for (k, v) in fields {
                map.insert_new(
                    Arc::<str>::from(k.as_str()),
                    send_to_value_with_depth(v, depth + 1),
                );
            }
            Value::struct_instance(StructInstance {
                type_name: type_name.as_str().into(),
                fields: GcCell::new(map.into()),
            })
        }
    }
}

pub fn send_fields_to_value(fields: &[(String, SendValue)]) -> Value {
    let mut map = HashMap::new();
    for (k, v) in fields {
        map.insert(Arc::<str>::from(k.as_str()), send_to_value(v));
    }
    Value::map(map)
}

pub(super) fn format_sse_frame(val: &Value) -> String {
    let mut frame = String::new();

    let map = match val.as_map() {
        Some(m) => m,
        None => {
            frame.push_str("data: ");
            frame.push_str(&val.stringify());
            frame.push_str("\n\n");
            return frame;
        }
    };

    if let Some(event_val) = map.get("event") {
        let s = event_val.stringify();
        if !s.is_empty() && s != "null" {
            frame.push_str("event: ");
            frame.push_str(&s);
            frame.push('\n');
        }
    }

    if let Some(id_val) = map.get("id") {
        let s = id_val.stringify();
        if !s.is_empty() && s != "null" {
            frame.push_str("id: ");
            frame.push_str(&s);
            frame.push('\n');
        }
    }

    if let Some(retry_val) = map.get("retry")
        && let Some(n) = retry_val.as_number() {
            frame.push_str("retry: ");
            frame.push_str(&(n as u64).to_string());
            frame.push('\n');
        }

    if let Some(data_val) = map.get("data") {
        let data_str = if data_val.as_map().is_some()
            || data_val.as_list().is_some()
            || data_val.as_struct_instance().is_some()
        {
            ryo_builtins::json::to_json(data_val).unwrap_or_else(|_| "null".into())
        } else {
            data_val.stringify()
        };
        for line in data_str.split('\n') {
            frame.push_str("data: ");
            frame.push_str(line);
            frame.push('\n');
        }
    }

    frame.push('\n');
    frame
}
