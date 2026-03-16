use super::json::to_json;
use crate::runtime::value::{Response, Value};

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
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

        "redirect" => {
            if let Some(s) = args.first().and_then(|v| v.as_str_val()) {
                println!("[Parser] Redirecting to {}", s);
                return Some(Ok(Value::response(Response::redirect(s))));
            }
            Some(Err("redirect() expects string".into()))
        }
        "json" => {
            if let Some(v) = args.first() {
                if v.as_lazy_stream().is_some() || v.as_stream().is_some() {
                    return Some(Ok(v.clone()));
                }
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
            } else if args.first().is_some_and(|v| v.is_null()) {
                return Some(Ok(Value::null()));
            }
            Some(Err("to_number() expects string".into()))
        }
        "range" => call_range(args),
        // "sleep" is handled asynchronously in builtins/mod.rs via tokio::time::sleep.
        "raw" => {
            if let Some(s) = args.first() {
                return Some(Ok(Value::html(s.stringify())));
            }
            Some(Err("raw() expects a value".into()))
        }
        "gc" => {
            let collected = crate::runtime::gc::collect_cycles();
            Some(Ok(Value::number(collected as f64)))
        }
        "gc_count" => {
            let count = crate::runtime::gc::container_count();
            Some(Ok(Value::number(count as f64)))
        }
        _ => None,
    }
}

fn call_range(args: &[Value]) -> Option<Result<Value, String>> {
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
