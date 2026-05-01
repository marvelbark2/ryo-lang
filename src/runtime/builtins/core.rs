use super::Builtin;
use super::json::to_json;
use crate::runtime::value::{Response, Value};

pub fn call(b: Builtin, args: &[Value]) -> Option<Result<Value, String>> {
    match b {
        Builtin::Clock => {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            Some(Ok(Value::number(now.as_secs_f64())))
        }
        Builtin::Print => {
            for arg in args {
                print!("{} ", arg.stringify());
            }
            println!();
            Some(Ok(Value::null()))
        }
        Builtin::Dprint => {
            for arg in args {
                print!("{:?} ", arg);
            }
            println!();
            Some(Ok(Value::null()))
        }
        Builtin::Text => {
            if let Some(s) = args.first().and_then(|v| v.as_str_val()) {
                let mut resp = Response::text(s);
                if let Some(code) = args.get(1).and_then(|v| v.as_number()) {
                    resp = resp.with_status(code as u16);
                }
                return Some(Ok(Value::response(resp)));
            }
            Some(Err("text() expects string".into()))
        }

        Builtin::Redirect => {
            if let Some(s) = args.first().and_then(|v| v.as_str_val()) {
                println!("[Parser] Redirecting to {}", s);
                let mut resp = Response::redirect(s);
                if let Some(code) = args.get(1).and_then(|v| v.as_number()) {
                    resp = resp.with_status(code as u16);
                }
                return Some(Ok(Value::response(resp)));
            }
            Some(Err("redirect() expects string".into()))
        }
        Builtin::Json => {
            if let Some(v) = args.first() {
                if v.as_stream().is_some() {
                    // True streams (generator-based) need streaming serialization
                    return Some(Ok(v.clone()));
                }
                // LazyStream: materialize to list, then serialize eagerly.
                // This avoids arena use-after-free when stream_json spawns
                // an async task that reads values after arena_reset().
                let body = to_json(v).unwrap_or_else(|e| format!("{{\"error\": \"{}\"}}", e));
                let mut resp = Response::json_owned(body);
                if let Some(code) = args.get(1).and_then(|v| v.as_number()) {
                    resp = resp.with_status(code as u16);
                }
                return Some(Ok(Value::response(resp)));
            }
            Some(Err("json() expects value".into()))
        }
        Builtin::ToNumber => {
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
        Builtin::Range => call_range(args),
        Builtin::Raw => {
            if let Some(s) = args.first() {
                return Some(Ok(Value::html(s.stringify())));
            }
            Some(Err("raw() expects a value".into()))
        }
        Builtin::Gc => {
            let collected = crate::runtime::gc::collect_cycles();
            Some(Ok(Value::number(collected as f64)))
        }
        Builtin::GcCount => {
            let count = crate::runtime::gc::container_count();
            Some(Ok(Value::number(count as f64)))
        }
        Builtin::Env => {
            let key = match args.first().and_then(|v| v.as_str_val()) {
                Some(k) => k.to_string(),
                None => return Some(Err("env() expects a string key".into())),
            };
            match std::env::var(&key) {
                Ok(val) => Some(Ok(Value::str(&val))),
                Err(_) => {
                    // Check fallback argument
                    if let Some(fallback) = args.get(1) {
                        Some(Ok(fallback.clone()))
                    } else {
                        Some(Ok(Value::null()))
                    }
                }
            }
        }
        Builtin::Secret => {
            // Resolution order (roadmap #85):
            //   1. env var `<KEY>`                 — plain 12-factor
            //   2. env var `<KEY>_FILE` → read file — Docker / k8s secrets
            //   3. null
            //
            // The trailing newline of `<KEY>_FILE` contents is stripped so
            // `printf 'x\n' > secret` yields the value `"x"`, which matches
            // how Docker secrets land on disk.
            let key = match args.first().and_then(|v| v.as_str_val()) {
                Some(k) => k.to_string(),
                None => return Some(Err("secret() expects a string key".into())),
            };
            if let Ok(val) = std::env::var(&key) {
                return Some(Ok(Value::str(&val)));
            }
            let file_key = format!("{key}_FILE");
            if let Ok(path) = std::env::var(&file_key) {
                match std::fs::read_to_string(&path) {
                    Ok(mut contents) => {
                        if contents.ends_with('\n') {
                            contents.pop();
                            if contents.ends_with('\r') {
                                contents.pop();
                            }
                        }
                        return Some(Ok(Value::str(&contents)));
                    }
                    Err(e) => {
                        return Some(Err(format!(
                            "secret('{key}'): cannot read {file_key}={path:?}: {e}"
                        )));
                    }
                }
            }
            Some(Ok(Value::null()))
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
