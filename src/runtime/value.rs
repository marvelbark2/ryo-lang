use std::any::Any;
use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard};

use super::gc;
use crate::compiler::ast::Block;
use crate::runtime::env::Env;

/// Shared reference-counted string, used as map keys.
pub type RcStr = Arc<str>;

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

// Heap object behind a single Arc<Heap>

#[derive(Debug)]
pub enum Heap {
    Str(String),
    List(Mutex<Vec<Value>>),
    Map(Mutex<HashMap<RcStr, Value>>),
    Response(Response),
    Stream(StreamDef),
    Lambda(LambdaDef),
    LazyStream(LazyStreamDef),
    StructInstance(StructInstance),
    Module(ModuleDef),
    Html(String),
    Resource(ResourceDef),
    VmClosure(VmClosure),
}

impl Clone for Heap {
    fn clone(&self) -> Self {
        match self {
            Heap::List(m) => Heap::List(Mutex::new(m.lock().unwrap().clone())),
            Heap::Map(m) => Heap::Map(Mutex::new(m.lock().unwrap().clone())),
            Heap::StructInstance(si) => Heap::StructInstance(si.clone()),
            Heap::Resource(r) => Heap::Resource(r.clone()),
            Heap::Str(s) => Heap::Str(s.clone()),
            Heap::Response(r) => Heap::Response(r.clone()),
            Heap::Stream(s) => Heap::Stream(s.clone()),
            Heap::Lambda(l) => Heap::Lambda(l.clone()),
            Heap::LazyStream(ls) => Heap::LazyStream(ls.clone()),
            Heap::Module(m) => Heap::Module(m.clone()),
            Heap::Html(s) => Heap::Html(s.clone()),
            Heap::VmClosure(c) => Heap::VmClosure(c.clone()),
        }
    }
}

// ── Cycle-collector helpers ─────────────────────────────────────────

impl Heap {
    /// Container types can hold `Value` references and thus participate in cycles.
    #[inline]
    pub fn is_gc_container(&self) -> bool {
        matches!(
            self,
            Heap::List(_) | Heap::Map(_) | Heap::StructInstance(_) | Heap::Resource(_)
        )
    }

    /// Visit every `Value` reachable from this container (one level deep).
    pub fn trace_gc_refs(&self, visitor: &mut dyn FnMut(&Value)) {
        match self {
            Heap::List(m) => {
                let list = m.lock().unwrap();
                for v in list.iter() {
                    visitor(v);
                }
            }
            Heap::Map(m) => {
                let map = m.lock().unwrap();
                for v in map.values() {
                    visitor(v);
                }
            }
            Heap::StructInstance(s) => {
                let fields = s.fields.lock().unwrap();
                for v in fields.values() {
                    visitor(v);
                }
            }
            Heap::Resource(r) => {
                let fields = r.fields.lock().unwrap();
                for v in fields.values() {
                    visitor(v);
                }
            }
            _ => {}
        }
    }

    /// Clear all `Value` references inside this container, breaking any cycles.
    pub fn clear_gc_refs(&self) {
        match self {
            Heap::List(m) => {
                m.lock().unwrap().clear();
            }
            Heap::Map(m) => {
                m.lock().unwrap().clear();
            }
            Heap::StructInstance(s) => {
                s.fields.lock().unwrap().clear();
            }
            Heap::Resource(r) => {
                r.fields.lock().unwrap().clear();
            }
            _ => {}
        }
    }
}

/// A struct instance: type name + mutable fields.
#[derive(Debug)]
pub struct StructInstance {
    pub type_name: String,
    pub fields: Mutex<HashMap<RcStr, Value>>,
}

impl Clone for StructInstance {
    fn clone(&self) -> Self {
        StructInstance {
            type_name: self.type_name.clone(),
            fields: Mutex::new(self.fields.lock().unwrap().clone()),
        }
    }
}

#[derive(Debug)]
pub struct ResourceDef {
    pub type_name: String,                               // "Socket", "File", etc.
    pub fields: Mutex<HashMap<RcStr, Value>>,            // host, port, connected...
    pub handle: Arc<Mutex<Option<Box<dyn Any + Send>>>>, // the actual OS resource
}

impl Clone for ResourceDef {
    fn clone(&self) -> Self {
        ResourceDef {
            type_name: self.type_name.clone(),
            fields: Mutex::new(self.fields.lock().unwrap().clone()),
            handle: Arc::clone(&self.handle), // share the underlying resource
        }
    }
}

/// A loaded module's exported functions: name → fn_index in the FunctionRegistry.
#[derive(Debug, Clone)]
pub struct ModuleDef {
    pub name: String,
    pub members: HashMap<String, usize>,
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

/// A compiled VM closure: bytecode chunk + captured upvalue snapshot.
/// Created by `MakeLambda` in the VM; called by pipeline builtins inline.
#[derive(Debug, Clone)]
pub struct VmClosure {
    pub chunk: Arc<crate::runtime::vm::chunk::Chunk>,
    pub upvalues: Vec<Value>,
}

/// A single operation in a lazy stream pipeline.
#[derive(Clone, Debug)]
pub enum LazyOp {
    Map(LambdaDef),
    Filter(LambdaDef),
    Each(LambdaDef),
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
        Self::from_heap(Heap::List(Mutex::new(v)))
    }

    #[inline]
    pub fn map(m: HashMap<RcStr, Value>) -> Self {
        Self::from_heap(Heap::Map(Mutex::new(m)))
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
    pub fn vm_closure(chunk: Arc<crate::runtime::vm::chunk::Chunk>, upvalues: Vec<Value>) -> Self {
        Self::from_heap(Heap::VmClosure(VmClosure { chunk, upvalues }))
    }

    #[inline]
    pub fn lazy_stream(def: LazyStreamDef) -> Self {
        Self::from_heap(Heap::LazyStream(def))
    }

    #[inline]
    pub fn struct_instance(inst: StructInstance) -> Self {
        Self::from_heap(Heap::StructInstance(inst))
    }

    #[inline]
    pub fn module(def: ModuleDef) -> Self {
        Self::from_heap(Heap::Module(def))
    }

    #[inline]
    pub fn html<S: AsRef<str>>(s: S) -> Self {
        Self::from_heap(Heap::Html(s.as_ref().to_owned()))
    }

    #[inline]
    pub fn resource(def: ResourceDef) -> Self {
        Self::from_heap(Heap::Resource(def))
    }

    #[inline]
    pub fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        match (self.kind(), other.kind()) {
            (ValueKind::Null, ValueKind::Null) => Some(std::cmp::Ordering::Equal),
            (ValueKind::Bool(a), ValueKind::Bool(b)) => a.partial_cmp(&b),
            (ValueKind::Number(a), ValueKind::Number(b)) => a.partial_cmp(&b),
            (ValueKind::Str(a), ValueKind::Str(b)) => a.partial_cmp(b),
            _ => None,
        }
    }

    #[inline]
    fn from_heap(h: Heap) -> Self {
        let arc = Arc::new(h);
        if arc.is_gc_container() {
            gc::register(Arc::downgrade(&arc));
        }
        let ptr = Arc::into_raw(arc) as u64;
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

    /// Raw pointer to the underlying `Heap` allocation (for the cycle collector).
    #[inline(always)]
    pub fn raw_heap_ptr(&self) -> usize {
        debug_assert!(self.is_heap());
        (self.0 & PTR_MASK) as usize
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
    pub fn as_list(&self) -> Option<MutexGuard<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_list_mut(&self) -> Option<MutexGuard<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_map(&self) -> Option<MutexGuard<'_, HashMap<RcStr, Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Map(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_map_mut(&self) -> Option<MutexGuard<'_, HashMap<RcStr, Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Map(m) => Some(m.lock().unwrap()),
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

    pub fn as_vm_closure(&self) -> Option<&VmClosure> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::VmClosure(c) => Some(c),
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

    #[inline]
    pub fn as_struct_instance(&self) -> Option<&StructInstance> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::StructInstance(s) => Some(s),
            _ => None,
        }
    }

    #[inline]
    pub fn as_module(&self) -> Option<&ModuleDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Module(m) => Some(m),
            _ => None,
        }
    }

    #[inline]
    pub fn as_html(&self) -> Option<&str> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Html(s) => Some(s.as_str()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_resource(&self) -> Option<&ResourceDef> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::Resource(r) => Some(r),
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
    List(MutexGuard<'a, Vec<Value>>),
    Map(MutexGuard<'a, HashMap<RcStr, Value>>),
    Response(&'a Response),
    Stream(&'a StreamDef),
    Lambda(&'a LambdaDef),
    LazyStream(&'a LazyStreamDef),
    StructInstance(&'a StructInstance),
    Module(&'a ModuleDef),
    Html(&'a str),
    Resource(&'a ResourceDef),
    VmClosure(&'a VmClosure),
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
                Heap::List(l) => ValueKind::List(l.lock().unwrap()),
                Heap::Map(m) => ValueKind::Map(m.lock().unwrap()),
                Heap::Response(r) => ValueKind::Response(r),
                Heap::Stream(s) => ValueKind::Stream(s),
                Heap::Lambda(l) => ValueKind::Lambda(l),
                Heap::LazyStream(ls) => ValueKind::LazyStream(ls),
                Heap::StructInstance(si) => ValueKind::StructInstance(si),
                Heap::Module(m) => ValueKind::Module(m),
                Heap::Html(s) => ValueKind::Html(s.as_str()),
                Heap::Resource(r) => ValueKind::Resource(r),
                Heap::VmClosure(c) => ValueKind::VmClosure(c),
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
            ValueKind::StructInstance(s) => {
                let fields: Vec<String> = s
                    .fields
                    .lock()
                    .unwrap()
                    .iter()
                    .map(|(k, v)| format!("{}: {}", k, v.stringify()))
                    .collect();
                format!("{} {{{}}}", s.type_name, fields.join(", "))
            }
            ValueKind::Module(m) => format!("<module {}>", m.name),
            ValueKind::Html(s) => s.to_string(),
            ValueKind::Resource(r) => format!("<resource {}>", r.type_name),
            ValueKind::VmClosure(_) => "<closure>".into(),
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
            ValueKind::StructInstance(s) => {
                // Return a static str for the base type; callers can use as_struct_instance
                // for the specific type name.
                let _ = s;
                "struct"
            }
            ValueKind::Module(_) => "module",
            ValueKind::Html(_) => "html",
            ValueKind::Resource(_) => "resource",
            ValueKind::VmClosure(_) => "closure",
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
                Arc::increment_strong_count(ptr);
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
                drop(Arc::from_raw(ptr));
            }
        }
    }
}

// SAFETY: Value's heap storage uses Arc (atomic refcount) with Mutex-protected
// interior mutability. All shared heap objects are protected by Mutex, making
// concurrent access from multiple threads safe.
unsafe impl Send for Value {}
unsafe impl Sync for Value {}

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
            ValueKind::StructInstance(s) => {
                write!(f, "{}({:?})", s.type_name, s.fields)
            }
            ValueKind::Module(m) => write!(f, "Module({})", m.name),
            ValueKind::Html(s) => write!(f, "Html({s:?})"),
            ValueKind::Resource(r) => write!(f, "Resource({})", r.type_name),
            ValueKind::VmClosure(_) => write!(f, "VmClosure(<...>)"),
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
            (ValueKind::VmClosure(_), ValueKind::VmClosure(_)) => false,
            (ValueKind::StructInstance(a), ValueKind::StructInstance(b)) => {
                a.type_name == b.type_name && *a.fields.lock().unwrap() == *b.fields.lock().unwrap()
            }
            (ValueKind::Html(a), ValueKind::Html(b)) => a == b,
            (ValueKind::Module(a), ValueKind::Module(b)) => a.name == b.name,
            (ValueKind::Resource(a), ValueKind::Resource(b)) => a.type_name == b.type_name,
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
            ValueKind::StructInstance(s) => {
                10u8.hash(state);
                s.type_name.hash(state);
            }
            ValueKind::Resource(r) => {
                11u8.hash(state);
                r.type_name.hash(state);
            }
            ValueKind::Html(s) => {
                12u8.hash(state);
                s.hash(state);
            }
            ValueKind::Module(m) => {
                13u8.hash(state);
                m.name.hash(state);
            }
            ValueKind::VmClosure(_) => 14u8.hash(state),
        }
    }
}

// Response

#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    pub body: String,
    pub content_type: String,
    pub redirect_location: Option<String>,
}

impl Response {
    pub fn text<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: "text/plain".to_owned(),
            redirect_location: None,
        }
    }

    pub fn json<S: AsRef<str>>(body: S) -> Self {
        Self {
            status: 200,
            body: body.as_ref().to_owned(),
            content_type: "application/json".to_owned(),
            redirect_location: None,
        }
    }

    pub fn redirect<S: AsRef<str>>(location: S) -> Self {
        Self {
            status: 302,
            body: String::new(),
            content_type: "text/plain".to_owned(),
            redirect_location: Some(location.as_ref().to_owned()),
        }
    }

    pub fn not_found() -> Self {
        Self {
            status: 404,
            body: "Not found".to_owned(),
            content_type: "text/plain".to_owned(),
            redirect_location: None,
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
        TypeAnnotation::Array(inner) => {
            if let Some(list) = val.as_list() {
                list.iter()
                    .all(|item| check_type(item, inner, param_name).is_ok())
            } else {
                false
            }
        }
        TypeAnnotation::List => val.as_list().is_some(),
        TypeAnnotation::Map => val.as_map().is_some(),
        TypeAnnotation::Type(_) => val.as_map().is_some(),
        TypeAnnotation::Struct(expected_name) => {
            if let Some(inst) = val.as_struct_instance() {
                inst.type_name == *expected_name
            } else {
                false
            }
        }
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
