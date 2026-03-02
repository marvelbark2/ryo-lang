use std::collections::HashMap;

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),

    List(Vec<Value>),
    Map(HashMap<String, Value>),

    Response(Response),
}

impl Value {
    pub fn stringify(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),
            Value::Str(s) => s.clone(),
            Value::List(list) => {
                let items: Vec<String> = list.iter().map(|v| v.stringify()).collect();
                format!("[{}]", items.join(", "))
            }
            Value::Map(map) => {
                let items: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.stringify()))
                    .collect();
                format!("{{{}}}", items.join(", "))
            }
            Value::Response(_) => "<response>".into(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub content_type: String,
}

impl Response {
    pub fn text(body: String) -> Self {
        Self {
            status: 200,
            body,
            content_type: "text/plain".into(),
        }
    }

    pub fn json(body: String) -> Self {
        Self {
            status: 200,
            body,
            content_type: "application/json".into(),
        }
    }
}
