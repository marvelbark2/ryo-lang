use std::cell::{Ref, RefCell, RefMut};
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::Arc;

use crate::compiler::ast::Block;
use crate::runtime::env::Env;

/// Shared reference-counted string, used as map keys.
pub type RcStr = Rc<str>;

// NaN-boxing bit layout
//
// IEEE-754 double:  [sign:1][exponent:11][mantissa:52]
//
// A quiet NaN has exponent = 0x7FF and mantissa bit 51 set.
// We use the QNAN sentinel (bits 51 and 50 set) so that any
// u64 whose top 16 bits satisfy (bits & QNAN) == QNAN is one of
// our tagged values.  Everything else is a plain f64 number.
//
// Singleton tags (no heap allocation):
//   TAG_NULL  = QNAN | 1
//   TAG_FALSE = QNAN | 2
//   TAG_TRUE  = QNAN | 3
//
// Heap objects (Rc<Heap>, pointer in lower 48 bits):
//   HEAP_BITS = QNAN | SIGN_BIT

const QNAN: u64 = 0x7FFC_0000_0000_0000;
const SIGN_BIT: u64 = 0x8000_0000_0000_0000;

const TAG_NULL: u64 = QNAN | 1;
const TAG_FALSE: u64 = QNAN | 2;
const TAG_TRUE: u64 = QNAN | 3;

const HEAP_BITS: u64 = QNAN | SIGN_BIT;
const PTR_MASK: u64 = 0x0000_FFFF_FFFF_FFFF;

// Heap object behind a single Rc<Heap>

#[derive(Debug, Clone)]
pub enum Heap {
    Str(String),
    List(RefCell<Vec<Value>>),
    Map(HashMap<RcStr, Value>),
    Response(Response),
    Stream(StreamDef),
    Lambda(LambdaDef),
    LazyStream(LazyStreamDef),
}

/// A lazy stream definition: captures the AST block and the environment snapshot.
/// When iterated, the block is re-executed, and `emit` yields values one at a time.
#[derive(Clone)]
pub struct StreamDef {
    pub body: Arc<Block>,
    pub env_snapshot: Env,
    /// Snapshot of the enclosing function's local slots (params + lets).
    /// Needed so the stream body can reference outer locals when executed later.
    pub locals_snapshot: Vec<Value>,
}

impl fmt::Debug for StreamDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "StreamDef(<block>)")
    }
}

/// A captured lambda/closure: parameter names + body expression + snapshot
/// of the lexical environment at the point of creation.
#[derive(Clone)]
pub struct LambdaDef {
    pub params: Vec<String>,
    pub body: Arc<crate::compiler::ast::Expr>,
    pub env_snapshot: Env,
    pub locals_snapshot: Vec<Value>,
}

impl fmt::Debug for LambdaDef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Lambda({} params)", self.params.len())
    }
}

/// A single operation in a lazy stream pipeline.
#[derive(Clone, Debug)]
pub enum LazyOp {
    Map(LambdaDef),
    Filter(LambdaDef),
}

/// A lazy stream pipeline: a source value + a chain of map/filter operations.
/// Nothing is computed until materialised by `take`, `collect`, `reduce`, etc.
#[derive(Clone, Debug)]
pub struct LazyStreamDef {
    pub source: Value,
    pub ops: Vec<LazyOp>,
}

// The NaN-boxed Value (exactly 8 bytes)

#[repr(transparent)]
pub struct Value(u64);

// Constructors

impl Value {
    #[inline(always)]
    pub fn null() -> Self {
        Value(TAG_NULL)
    }

    #[inline(always)]
    pub fn bool_(b: bool) -> Self {
        Value(if b { TAG_TRUE } else { TAG_FALSE })
    }

    #[inline(always)]
    pub fn number(n: f64) -> Self {
        let bits = n.to_bits();
        if (bits & QNAN) == QNAN {
            Value(f64::NAN.to_bits())
        } else {
            Value(bits)
        }
    }

    #[inline]
    pub fn str<S: AsRef<str>>(s: S) -> Self {
        Self::from_heap(Heap::Str(s.as_ref().to_owned()))
    }

    #[inline]
    pub fn list(v: Vec<Value>) -> Self {
        Self::from_heap(Heap::List(RefCell::new(v)))
    }

    #[inline]
    pub fn map(m: HashMap<RcStr, Value>) -> Self {
        Self::from_heap(Heap::Map(m))
    }

    #[inline]
    pub fn response(r: Response) -> Self {
        Self::from_heap(Heap::Response(r))
    }

    #[inline]
    pub fn stream(def: StreamDef) -> Self {
        Self::from_heap(Heap::Stream(def))
    }

    #[inline]
    pub fn lambda(def: LambdaDef) -> Self {
        Self::from_heap(Heap::Lambda(def))
    }

    #[inline]
    pub fn lazy_stream(def: LazyStreamDef) -> Self {
        Self::from_heap(Heap::LazyStream(def))
    }

    #[inline]
    fn from_heap(h: Heap) -> Self {
        let rc = Rc::new(h);
        let ptr = Rc::into_raw(rc) as u64;
        debug_assert_eq!(ptr & !PTR_MASK, 0, "heap pointer exceeds 48 bits");
        Value(HEAP_BITS | ptr)
    }
}

// Type predicates

impl Value {
    #[inline(always)]
    pub fn is_null(&self) -> bool {
        self.0 == TAG_NULL
    }

    #[inline(always)]
    pub fn is_number(&self) -> bool {
        (self.0 & QNAN) != QNAN
    }

    #[inline(always)]
    pub fn is_bool(&self) -> bool {
        self.0 == TAG_TRUE || self.0 == TAG_FALSE
    }

    #[inline(always)]
    pub fn is_heap(&self) -> bool {
        (self.0 & HEAP_BITS) == HEAP_BITS
    }
}

// Safe extractors

impl Value {
    #[inline(always)]
    pub fn as_number(&self) -> Option<f64> {
        if self.is_number() {
            Some(f64::from_bits(self.0))
        } else {
            None
        }
    }

    #[inline(always)]
    pub unsafe fn as_number_unchecked(&self) -> f64 {
        f64::from_bits(self.0)
    }

    #[inline(always)]
    pub fn as_bool(&self) -> Option<bool> {
        match self.0 {
            TAG_TRUE => Some(true),
            TAG_FALSE => Some(false),
            _ => None,
        }
    }

    #[inline(always)]
    fn heap_ref(&self) -> &Heap {
        debug_assert!(self.is_heap(), "heap_ref on non-heap value");
        let ptr = (self.0 & PTR_MASK) as *const Heap;
        unsafe { &*ptr }
    }

    #[inline]
    pub fn as_str_val(&self) -> Option<&str> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_list(&self) -> Option<Ref<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(cell) => Some(cell.borrow()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_list_mut(&self) -> Option<RefMut<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(cell) => Some(cell.borrow_mut()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_map(&self) -> Option<&HashMap<RcStr, Value>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Map(m) => Some(m),
            _ => None,
        }
    }

    #[inline]
    pub fn as_response(&self) -> Option<&Response> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Response(r) => Some(r),
            _ => None,
        }
    }

    #[inline]
    pub fn as_stream(&self) -> Option<&StreamDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Stream(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub fn as_lambda(&self) -> Option<&LambdaDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Lambda(l) => Some(l),
            _ => None,
        }
    }

    #[inline]
    pub fn as_lazy_stream(&self) -> Option<&LazyStreamDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::LazyStream(ls) => Some(ls),
            _ => None,
        }
    }
}

// ValueKind for ergonomic pattern matching

pub enum ValueKind<'a> {
    Null,
    Bool(bool),
    Number(f64),
    Str(&'a str),
    List(Ref<'a, Vec<Value>>),
    Map(&'a HashMap<RcStr, Value>),
    Response(&'a Response),
    Stream(&'a StreamDef),
    Lambda(&'a LambdaDef),
    LazyStream(&'a LazyStreamDef),
}

impl Value {
    #[inline]
    pub fn kind(&self) -> ValueKind<'_> {
        if self.is_number() {
            return ValueKind::Number(unsafe { self.as_number_unchecked() });
        }
        match self.0 {
            TAG_NULL => ValueKind::Null,
            TAG_TRUE => ValueKind::Bool(true),
            TAG_FALSE => ValueKind::Bool(false),
            _ => match self.heap_ref() {
                Heap::Str(s) => ValueKind::Str(s.as_str()),
                Heap::List(l) => ValueKind::List(l.borrow()),
                Heap::Map(m) => ValueKind::Map(m),
                Heap::Response(r) => ValueKind::Response(r),
                Heap::Stream(s) => ValueKind::Stream(s),
                Heap::Lambda(l) => ValueKind::Lambda(l),
                Heap::LazyStream(ls) => ValueKind::LazyStream(ls),
            },
        }
    }
}

// Stringify

impl Value {
    pub fn stringify(&self) -> String {
        match self.kind() {
            ValueKind::Null => "null".into(),
            ValueKind::Bool(b) => b.to_string(),
            ValueKind::Number(n) => n.to_string(),
            ValueKind::Str(s) => s.to_string(),
            ValueKind::List(list) => {
                let items: Vec<String> = list.iter().map(|v| v.stringify()).collect();
                format!("[{}]", items.join(", "))
            }
            ValueKind::Map(map) => {
                let items: Vec<String> = map
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.stringify()))
                    .collect();
                format!("{{{}}}", items.join(", "))
            }
            ValueKind::Response(_) => "<response>".into(),
            ValueKind::Stream(_) => "<stream>".into(),
            ValueKind::Lambda(_) => "<lambda>".into(),
            ValueKind::LazyStream(_) => "<lazy_stream>".into(),
        }
    }

    pub fn type_name(&self) -> &'static str {
        match self.kind() {
            ValueKind::Null => "null",
            ValueKind::Bool(_) => "bool",
            ValueKind::Number(_) => "num",
            ValueKind::Str(_) => "str",
            ValueKind::List(_) => "list",
            ValueKind::Map(_) => "map",
            ValueKind::Response(_) => "response",
            ValueKind::Stream(_) => "stream",
            ValueKind::Lambda(_) => "lambda",
            ValueKind::LazyStream(_) => "lazy_stream",
        }
    }
}

// Clone (manual)

impl Clone for Value {
    #[inline]
    fn clone(&self) -> Self {
        if self.is_heap() {
            let ptr = (self.0 & PTR_MASK) as *const Heap;
            unsafe {
                Rc::increment_strong_count(ptr);
            }
        }
        Value(self.0)
    }
}

// Drop (manual)

impl Drop for Value {
    #[inline]
    fn drop(&mut self) {
        if self.is_heap() {
            let ptr = (self.0 & PTR_MASK) as *const Heap;
            unsafe {
                drop(Rc::from_raw(ptr));
            }
        }
    }
}

// Debug

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.kind() {
            ValueKind::Null => write!(f, "Null"),
            ValueKind::Bool(b) => write!(f, "Bool({b})"),
            ValueKind::Number(n) => write!(f, "Number({n})"),
            ValueKind::Str(s) => write!(f, "Str({s:?})"),
            ValueKind::List(l) => write!(f, "List({l:?})"),
            ValueKind::Map(m) => write!(f, "Map({m:?})"),
            ValueKind::Response(r) => write!(f, "Response({r:?})"),
            ValueKind::Stream(_) => write!(f, "Stream(<...>)"),
            ValueKind::Lambda(_) => write!(f, "Lambda(<...>)"),
            ValueKind::LazyStream(_) => write!(f, "LazyStream(<...>)"),
        }
    }
}

// PartialEq / Eq / Hash (for memo cache keys)

impl PartialEq for Value {
    fn eq(&self, other: &Self) -> bool {
        if self.0 == other.0 {
            return true;
        }
        match (self.kind(), other.kind()) {
            (ValueKind::Null, ValueKind::Null) => true,
            (ValueKind::Bool(a), ValueKind::Bool(b)) => a == b,
            (ValueKind::Number(a), ValueKind::Number(b)) => a.to_bits() == b.to_bits(),
            (ValueKind::Str(a), ValueKind::Str(b)) => a == b,
            (ValueKind::List(a), ValueKind::List(b)) => *a == *b,
            (ValueKind::Lambda(_), ValueKind::Lambda(_)) => false,
            (ValueKind::LazyStream(_), ValueKind::LazyStream(_)) => false,
            _ => false,
        }
    }
}

impl Eq for Value {}

impl Hash for Value {
    fn hash<H: Hasher>(&self, state: &mut H) {
        match self.kind() {
            ValueKind::Null => 0u8.hash(state),
            ValueKind::Bool(b) => {
                1u8.hash(state);
                b.hash(state);
            }
            ValueKind::Number(n) => {
                2u8.hash(state);
                n.to_bits().hash(state);
            }
            ValueKind::Str(s) => {
                3u8.hash(state);
                s.hash(state);
            }
            ValueKind::List(list) => {
                4u8.hash(state);
                list.len().hash(state);
                for v in list.iter() {
                    v.hash(state);
                }
            }
            ValueKind::Map(_) => 5u8.hash(state),
            ValueKind::Response(_) => 6u8.hash(state),
            ValueKind::Stream(_) => 7u8.hash(state),
            ValueKind::Lambda(_) => 8u8.hash(state),
            ValueKind::LazyStream(_) => 9u8.hash(state),
        }
    }
}

// Response

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub content_type: String,
}

impl Response {
    pub fn text<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: "text/plain".to_owned(),
        }
    }

    pub fn json<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: "application/json".to_owned(),
        }
    }
}

/// Runtime type check for optional param annotations.
/// Returns `Ok(())` if the value matches the expected type, or `Err(message)`.
pub fn check_type(
    val: &Value,
    expected: &crate::compiler::ast::TypeAnnotation,
    param_name: &str,
) -> Result<(), String> {
    use crate::compiler::ast::TypeAnnotation;

    // null passes for any type (nullable by default)
    if val.is_null() {
        return Ok(());
    }

    let ok = match expected {
        TypeAnnotation::Any => true,
        TypeAnnotation::Str => val.as_str_val().is_some(),
        TypeAnnotation::Bool => val.is_bool(),
        TypeAnnotation::Int => {
            if let Some(n) = val.as_number() {
                n.fract() == 0.0
            } else {
                false
            }
        }
        TypeAnnotation::Float => {
            if let Some(n) = val.as_number() {
                n.fract() != 0.0
            } else {
                false
            }
        }
        TypeAnnotation::Num => val.as_number().is_some(),
        TypeAnnotation::List => val.as_list().is_some(),
        TypeAnnotation::Map => val.as_map().is_some(),
    };

    if ok {
        Ok(())
    } else {
        Err(format!(
            "Type error: parameter '{}' expected {}, got {}",
            param_name,
            expected,
            val.type_name()
        ))
    }
}
