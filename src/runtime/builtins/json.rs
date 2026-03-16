use crate::runtime::value::{Value, ValueKind};

pub fn to_json(v: &Value) -> Result<String, String> {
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
        ValueKind::StructInstance(si) => {
            let fields = si.fields.lock().unwrap();
            let mut out = String::from("{");
            let mut first = true;
            for (k, val) in fields.iter() {
                if !first {
                    out.push(',');
                }
                first = false;
                out.push_str(&format!("\"{}\":{}", escape_json(k), to_json(val)?));
            }
            out.push('}');
            out
        }
        ValueKind::Html(s) => format!("\"{}\"", escape_json(s)),
        ValueKind::Module(n) => format!("\"<module {}>\"", n.name),
        ValueKind::Resource(r) => format!("\"<resource {}>\"", r.type_name),
        ValueKind::Response(_) => return Err("json() cannot serialize Response".into()),
        ValueKind::Stream(_) => return Err("json() cannot serialize Stream".into()),
        ValueKind::Lambda(_) => return Err("json() cannot serialize Lambda".into()),
        ValueKind::LazyStream(_) => return Err("json() cannot serialize LazyStream".into()),
        ValueKind::VmClosure(_) => return Err("json() cannot serialize VmClosure".into()),
    })
}

pub fn escape_json(s: &str) -> String {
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
