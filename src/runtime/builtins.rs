use super::value::{Response, Value, ValueKind};

pub fn call_builtin(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "clock" => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            Some(Ok(Value::number(now.as_secs_f64())))
        }
        "print" => {
            for arg in args {
                print!("{} ", arg.stringify());
            }
            println!();
            Some(Ok(Value::null()))
        }
        "dprint" => {
            for arg in args {
                print!("{:?} ", arg);
            }
            println!();
            Some(Ok(Value::null()))
        }
        "text" => {
            if let Some(s) = args.first().and_then(|v| v.as_str_val()) {
                return Some(Ok(Value::response(Response::text(s))));
            }
            Some(Err("text() expects string".into()))
        }
        "json" => {
            if let Some(v) = args.first() {
                let body = to_json(v).unwrap_or_else(|e| format!("{{\"error\": \"{}\"}}", e));
                return Some(Ok(Value::response(Response::json(body))));
            }
            Some(Err("json() expects value".into()))
        }
        "to_number" => {
            if let Some(s) = args.first().and_then(|v| v.as_str_val()) {
                match s.parse::<f64>() {
                    Ok(n) => return Some(Ok(Value::number(n))),
                    Err(_) => return Some(Err("to_number() invalid number".into())),
                }
            } else if args.first().map_or(false, |v| v.is_null()) {
                return Some(Ok(Value::null()));
            }
            Some(Err("to_number() expects string".into()))
        }
        "range" => {
            if args.is_empty() || args.len() > 3 {
                return Some(Err("range() expects 1, 2, or 3 arguments".into()));
            }

            let to_i64 = |v: &Value| -> Result<i64, String> {
                match v.as_number() {
                    Some(n) => {
                        if !n.is_finite() {
                            return Err("range() expects finite numbers".into());
                        }
                        if n.fract() != 0.0 {
                            return Err("range() expects integer arguments".into());
                        }
                        Ok(n as i64)
                    }
                    None => Err("range() expects number arguments".into()),
                }
            };

            let (start, end, step) = match args.len() {
                1 => {
                    let end = match to_i64(&args[0]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e)),
                    };
                    (0i64, end, 1i64)
                }
                2 => {
                    let start = match to_i64(&args[0]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e)),
                    };
                    let end = match to_i64(&args[1]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e)),
                    };
                    (start, end, 1i64)
                }
                3 => {
                    let start = match to_i64(&args[0]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e)),
                    };
                    let end = match to_i64(&args[1]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e)),
                    };
                    let step = match to_i64(&args[2]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e)),
                    };
                    if step == 0 {
                        return Some(Err("range() step must not be 0".into()));
                    }
                    (start, end, step)
                }
                _ => unreachable!(),
            };

            let mut out = Vec::new();

            if step > 0 {
                let mut i = start;
                while i < end {
                    out.push(Value::number(i as f64));
                    i += step;
                }
            } else {
                let mut i = start;
                while i > end {
                    out.push(Value::number(i as f64));
                    i += step;
                }
            }

            Some(Ok(Value::list(out)))
        }
        _ => None,
    }
}

fn to_json(v: &Value) -> Result<String, String> {
    Ok(match v.kind() {
        ValueKind::Null => "null".into(),
        ValueKind::Bool(b) => b.to_string(),
        ValueKind::Number(n) => n.to_string(),
        ValueKind::Str(s) => format!("\"{}\"", escape_json(s)),
        ValueKind::List(items) => {
            let mut out = String::from("[");
            for (i, it) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&to_json(it)?);
            }
            out.push(']');
            out
        }
        ValueKind::Map(map) => {
            let mut out = String::from("{");
            let mut first = true;
            for (k, val) in map.iter() {
                if !first {
                    out.push(',');
                }
                first = false;
                out.push_str(&format!("\"{}\":{}", escape_json(k), to_json(val)?));
            }
            out.push('}');
            out
        }
        ValueKind::Response(_) => return Err("json() cannot serialize Response".into()),
        ValueKind::Stream(_) => return Err("json() cannot serialize Stream".into()),
        ValueKind::Lambda(_) => return Err("json() cannot serialize Lambda".into()),
        ValueKind::LazyStream(_) => return Err("json() cannot serialize LazyStream".into()),
    })
}

fn escape_json(s: &str) -> String {
    let mut out = String::new();
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

pub fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "text"
            | "json"
            | "clock"
            | "print"
            | "dprint"
            | "range"
            | "to_number"
            | "take"
            | "map"
            | "filter"
            | "collect"
            | "reduce"
            | "sum"
            | "count"
    )
}

/// Builtins that must never be used as variable names (assignment targets).
/// Pipeline builtins like `sum`, `count`, `map`, `filter` are not included
/// because they share names with common user variables.
pub fn is_reserved_builtin(name: &str) -> bool {
    matches!(
        name,
        "text" | "json" | "clock" | "print" | "dprint" | "range" | "to_number"
    )
}
