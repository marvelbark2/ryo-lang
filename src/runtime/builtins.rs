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
    matches!(name, "text" | "json" | "clock" | "print" | "dprint")
}
