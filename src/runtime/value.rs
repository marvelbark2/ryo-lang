use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    rc::Rc,
};

pub type RcStr = Rc<str>;
pub type RcList = Rc<Vec<Value>>;
pub type RcMap = Rc<HashMap<RcStr, Value>>;
pub type RcResponse = Rc<Response>;

#[derive(Debug, Clone)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),

    Str(RcStr),
    List(RcList),
    Map(RcMap),

    Response(RcResponse),
}

impl Value {
    pub fn stringify(&self) -> String {
        match self {
            Value::Null => "null".into(),
            Value::Bool(b) => b.to_string(),
            Value::Number(n) => n.to_string(),

            Value::Str(s) => s.to_string(),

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

    // Helpers so your parser/executor can build Values ergonomically
    pub fn str<S: AsRef<str>>(s: S) -> Self {
        Value::Str(Rc::<str>::from(s.as_ref()))
    }

    pub fn list(v: Vec<Value>) -> Self {
        Value::List(Rc::new(v))
    }

    pub fn map(m: HashMap<RcStr, Value>) -> Self {
        Value::Map(Rc::new(m))
    }

    pub fn response(r: Response) -> Self {
        Value::Response(Rc::new(r))
    }

    pub fn number(n: f64) -> Self {
        Value::Number(n)
    }
}

// ---- Hash + Eq for memoization cache keys ----

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Value::Null, Value::Null) => true,
            (Value::Bool(a), Value::Bool(b)) => a == b,
            (Value::Number(a), Value::Number(b)) => a.to_bits() == b.to_bits(),
            (Value::Str(a), Value::Str(b)) => a == b,
            (Value::List(a), Value::List(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

impl Hash for Value {
    fn hash<H: Hasher>(&self, state: &mut H) {
        std::mem::discriminant(self).hash(state);
        match self {
            Value::Null => {}
            Value::Bool(b) => b.hash(state),
            Value::Number(n) => n.to_bits().hash(state),
            Value::Str(s) => s.hash(state),
            Value::List(list) => {
                list.len().hash(state);
                for v in list.iter() {
                    v.hash(state);
                }
            }
            Value::Map(_) => {} // maps not hashable — rare in memo keys
            Value::Response(_) => {}
        }
    }
}

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: RcStr,
    pub content_type: RcStr,
}

impl Response {
    pub fn text<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: Rc::<str>::from(body.as_ref()),
            content_type: Rc::<str>::from("text/plain"),
        }
    }

    pub fn json<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: Rc::<str>::from(body.as_ref()),
            content_type: Rc::<str>::from("application/json"),
        }
    }
}
