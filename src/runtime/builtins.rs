use super::value::{Response, Value};

pub fn call_builtin(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "clock" => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            Some(Ok(Value::Number(now.as_secs_f64())))
        }
        "print" => {
            for arg in args {
                print!("{} ", arg.stringify());
            }
            println!();
            Some(Ok(Value::Null))
        }
        "dprint" => {
            for arg in args {
                print!("{:?} ", arg);
            }
            println!();
            Some(Ok(Value::Null))
        }
        "text" => {
            if let Some(Value::Str(s)) = args.get(0) {
                return Some(Ok(Value::Response(Response::text(s.clone()))));
            }
            Some(Err("text() expects string".into()))
        }
        "json" => {
            if let Some(v) = args.get(0) {
                let body = to_json(v).unwrap_or_else(|e| format!("{{\"error\": \"{}\"}}", e));
                return Some(Ok(Value::Response(Response::json(body))));
            }
            Some(Err("json() expects value".into()))
        }
        "to_number" => {
            if let Some(Value::Str(s)) = args.get(0) {
                match s.parse::<f64>() {
                    Ok(n) => return Some(Ok(Value::Number(n))),
                    Err(_) => return Some(Err("to_number() invalid number".into())),
                }
            } else if let Some(Value::Null) = args.get(0) {
                return Some(Ok(Value::Null));
            }
            Some(Err("to_number() expects string".into()))
        }
        "range" => {
            // range(end) | range(start, end) | range(start, end, step)
            if args.is_empty() || args.len() > 3 {
                return Some(Err("range() expects 1, 2, or 3 arguments".into()));
            }

            // helper to extract an integer from Value::Number (no floats like 1.5)
            let to_i64 = |v: &Value| -> Result<i64, String> {
                match v {
                    Value::Number(n) => {
                        if !n.is_finite() {
                            return Err("range() expects finite numbers".into());
                        }
                        // Require integer-like numbers (e.g., 10.0 ok, 10.5 not)
                        if n.fract() != 0.0 {
                            return Err("range() expects integer arguments".into());
                        }
                        Ok(*n as i64)
                    }
                    _ => Err("range() expects number arguments".into()),
                }
            };

            let (start, end, step) = match args.len() {
                1 => {
                    let end = match to_i64(&args[0]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e.into())),
                    };
                    (0i64, end, 1i64)
                }
                2 => {
                    let start = match to_i64(&args[0]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e.into())),
                    };
                    let end = match to_i64(&args[1]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e.into())),
                    };
                    (start, end, 1i64)
                }
                3 => {
                    let start = match to_i64(&args[0]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e.into())),
                    };
                    let end = match to_i64(&args[1]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e.into())),
                    };
                    let step = match to_i64(&args[2]) {
                        Ok(v) => v,
                        Err(e) => return Some(Err(e.into())),
                    };
                    if step == 0 {
                        return Some(Err("range() step must not be 0".into()));
                    }
                    (start, end, step)
                }
                _ => unreachable!(),
            };

            // Make empty ranges legal (like Python/Rust). No error needed.
            // range(0) => []
            // range(10, 0) => []
            // range(0, 10, -1) => []
            let mut out = Vec::new();

            if step > 0 {
                let mut i = start;
                while i < end {
                    out.push(Value::Number(i as f64));
                    i += step;
                }
            } else {
                let mut i = start;
                while i > end {
                    out.push(Value::Number(i as f64));
                    i += step; // step is negative
                }
            }

            Some(Ok(Value::List(out)))
        }
        _ => None,
    }
}

fn to_json(v: &Value) -> Result<String, String> {
    Ok(match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => {
            // keep it simple for v0.1; Rust prints 1.0 as "1"
            let s = n.to_string();
            s
        }
        Value::Str(s) => format!("\"{}\"", escape_json(s)),
        Value::List(items) => {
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
        Value::Map(map) => {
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
        Value::Response(_) => return Err("json() cannot serialize Response".into()),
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
        "text" | "json" | "clock" | "print" | "dprint" | "range" | "to_number"
    )
}
