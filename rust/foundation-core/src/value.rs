//! Values with Python data-model semantics (see `ops` for the operators).

#[cfg(not(feature = "pyobj"))]
use std::any::Any;
use std::fmt;
use std::sync::Arc;
#[cfg(not(feature = "pyobj"))]
use std::sync::RwLock;

use crate::node::NodeRef;
use crate::schema::{enum_info, EnumId};

/// A field or expression value.
#[derive(Clone)]
pub enum Value {
    None,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Arc<str>),
    /// Enum member (`EnumId`, index of the value).
    Enum(EnumId, u16),
    Node(NodeRef),
    /// A mutable list shared by reference, like a Python list.
    List(List),
    /// A string-keyed mapping in insertion order (params such as `Material.options`).
    Dict(Dict),
    /// An opaque value owned by the host (e.g. a Python object of an `Any` field).
    Host(HostObj),
}

/// A mutable list shared by reference, like a Python list.
#[cfg(not(feature = "pyobj"))]
#[derive(Clone, Default)]
pub struct List(pub Arc<RwLock<Vec<Value>>>);

#[cfg(not(feature = "pyobj"))]
impl List {
    pub fn new(items: Vec<Value>) -> List {
        List(Arc::new(RwLock::new(items)))
    }
    pub fn len(&self) -> usize {
        self.0.read().unwrap().len()
    }
    pub fn get(&self, i: usize) -> Option<Value> {
        self.0.read().unwrap().get(i).cloned()
    }
    pub fn items(&self) -> Vec<Value> {
        self.0.read().unwrap().clone()
    }
    pub fn push(&self, v: Value) {
        self.0.write().unwrap().push(v)
    }
    pub fn ptr(&self) -> usize {
        Arc::as_ptr(&self.0) as *const () as usize
    }
}

/// A host list (a Python `list`): reads and writes go to the host object.
#[cfg(feature = "pyobj")]
#[derive(Clone)]
pub struct List(pub crate::handle::Obj);

#[cfg(feature = "pyobj")]
impl List {
    pub fn new(items: Vec<Value>) -> List {
        List((crate::handle::hooks().list_new)(items))
    }
    pub fn len(&self) -> usize {
        (crate::handle::hooks().list_len)(&self.0)
    }
    pub fn get(&self, i: usize) -> Option<Value> {
        (crate::handle::hooks().list_get)(&self.0, i)
    }
    pub fn items(&self) -> Vec<Value> {
        let h = crate::handle::hooks();
        let n = (h.list_len)(&self.0);
        (0..n).filter_map(|i| (h.list_get)(&self.0, i)).collect()
    }
    pub fn push(&self, v: Value) {
        (crate::handle::hooks().list_push)(&self.0, v)
    }
    pub fn ptr(&self) -> usize {
        self.0.as_ptr() as usize
    }
}

impl List {
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Clone, Default)]
pub struct Dict(pub Arc<Vec<(Arc<str>, Value)>>);

impl Dict {
    pub fn iter(&self) -> std::slice::Iter<'_, (Arc<str>, Value)> {
        self.0.iter()
    }
    pub fn get(&self, k: &str) -> Option<&Value> {
        self.0.iter().find(|(key, _)| &**key == k).map(|(_, v)| v)
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

/// A host-owned value; identity is the object pointer.
#[cfg(not(feature = "pyobj"))]
#[derive(Clone)]
pub struct HostObj(pub Arc<dyn Any + Send + Sync>);

#[cfg(not(feature = "pyobj"))]
impl HostObj {
    pub fn ptr(&self) -> usize {
        Arc::as_ptr(&self.0) as *const () as usize
    }
}

/// A host-owned value (any Python object the runtime does not model).
#[cfg(feature = "pyobj")]
#[derive(Clone)]
pub struct HostObj(pub crate::handle::Obj);

#[cfg(feature = "pyobj")]
impl HostObj {
    pub fn ptr(&self) -> usize {
        self.0.as_ptr() as usize
    }
}

impl fmt::Debug for HostObj {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "<host object {:#x}>", self.ptr())
    }
}

impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(Arc::from(s))
    }
    pub fn list(items: Vec<Value>) -> Value {
        Value::List(List::new(items))
    }
    pub fn dict(items: Vec<(Arc<str>, Value)>) -> Value {
        Value::Dict(Dict(Arc::new(items)))
    }
    pub fn is_none(&self) -> bool {
        matches!(self, Value::None)
    }
    pub fn as_node(&self) -> Option<&NodeRef> {
        match self {
            Value::Node(n) => Some(n),
            _ => None,
        }
    }
    pub fn as_list(&self) -> Option<&List> {
        match self {
            Value::List(l) => Some(l),
            _ => None,
        }
    }
    /// A number as f64 (`bool` and `int` included), like `PyFloat_AsDouble`.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::Bool(b) => Some(*b as i64 as f64),
            Value::Int(i) => Some(*i as f64),
            Value::Float(f) => Some(*f),
            _ => None,
        }
    }
    /// The enum member's value text (`"BLIND"`); enums are `str` enums.
    pub fn enum_text(e: EnumId, i: u16) -> &'static str {
        enum_info(e).values[i as usize]
    }
    /// Python type name, for messages.
    pub fn type_name(&self) -> String {
        match self {
            Value::None => "NoneType".into(),
            Value::Bool(_) => "bool".into(),
            Value::Int(_) => "int".into(),
            Value::Float(_) => "float".into(),
            Value::Str(_) => "str".into(),
            Value::Enum(e, _) => enum_info(*e).name.into(),
            Value::Node(n) => n.class_name().to_string(),
            Value::List(_) => "list".into(),
            Value::Dict(_) => "dict".into(),
            Value::Host(_) => "object".into(),
        }
    }
}

impl fmt::Debug for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Value::None => write!(f, "None"),
            Value::Bool(b) => write!(f, "{}", if *b { "True" } else { "False" }),
            Value::Int(i) => write!(f, "{i}"),
            Value::Float(x) => write!(f, "{}", crate::json::py_float_repr(*x)),
            Value::Str(s) => write!(f, "{s:?}"),
            Value::Enum(e, i) => write!(f, "{}.{}", enum_info(*e).name, Value::enum_text(*e, *i)),
            Value::Node(n) => write!(f, "<{} {:x}>", n.class_name(), n.ptr()),
            Value::List(l) => f.debug_list().entries(l.items().iter()).finish(),
            Value::Dict(d) => f.debug_map().entries(d.0.iter().map(|(k, v)| (k, v))).finish(),
            Value::Host(h) => write!(f, "<host {:x}>", h.ptr()),
        }
    }
}
