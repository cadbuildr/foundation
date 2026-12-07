//! Nodes: one `NodeCell` per Foundation object.
//!
//! Fields sit behind an `RwLock`; no lock is held while a field is computed, so
//! formulas may read (and fill) any node, including the one being computed.
//!
//! - Without the `pyobj` feature a node is an `Arc<NodeCell>`. A node may be
//!   backed by a host object: its fields are then read from the host on first
//!   access (`rt::Host::load`).
//! - With `pyobj` the cell lives inside a host (Python) object and [`NodeRef`]
//!   is a strong reference to that object (see [`crate::handle`]). A node made
//!   by the host's `__new__` starts unloaded: its eager defaults are applied on
//!   first access, so a subclass whose `__init__` never initializes the base
//!   still gets them.

use std::sync::{Arc, RwLock};

use crate::schema::{type_info, FieldIdx, TypeId, TypeInfo};
use crate::value::{HostObj, Value};

#[cfg(not(feature = "pyobj"))]
pub type NodeRef = Arc<NodeCell>;

/// A strong reference to a node object of the host.
#[cfg(feature = "pyobj")]
#[repr(transparent)]
#[derive(Clone)]
pub struct NodeRef(crate::handle::Obj);

#[cfg(feature = "pyobj")]
impl NodeRef {
    /// # Safety
    /// `obj` is a node object of the host (its cell at `Hooks::cell_offset`).
    pub unsafe fn from_obj(obj: crate::handle::Obj) -> NodeRef {
        NodeRef(obj)
    }
    pub fn obj(&self) -> &crate::handle::Obj {
        &self.0
    }
    pub fn into_obj(self) -> crate::handle::Obj {
        self.0
    }
}

#[cfg(feature = "pyobj")]
impl std::ops::Deref for NodeRef {
    type Target = NodeCell;
    #[inline]
    fn deref(&self) -> &NodeCell {
        let off = crate::handle::hooks().cell_offset;
        unsafe { &*((self.0.as_ptr() as *const u8).add(off) as *const NodeCell) }
    }
}

/// Where a node was built in user code (`_dag_source` in Python): written on
/// the DAG node as `src` / `fieldSrc`, after hashing.
pub struct SourceMeta {
    pub src: Value,
    pub field_src: Vec<(Arc<str>, Value)>,
}

pub struct NodeState {
    pub fields: Vec<Value>,
    /// Host-backed nodes start unloaded.
    pub loaded: bool,
    /// One bit per field being computed (re-entrancy guard of Python `Computable`).
    pub computing: u64,
    pub host: Option<HostObj>,
    pub source: Option<Arc<SourceMeta>>,
    /// Fields a host subclass declares beyond the schema (pydantic `model_fields`
    /// of a user subclass), in declaration order. Written to the DAG after the
    /// schema fields, like `pydantic_to_dag` does; no formulas apply to them.
    pub extra: Vec<(Arc<str>, Value)>,
    /// Membership index of a sketch's `elements` (see `externs::sketch`).
    pub index: Option<Box<crate::externs::sketch::ElementIndex>>,
    /// Attributes outside the schema (`rt::get_extra`) when there is no host
    /// (with the Python host they live in the object's `__dict__`).
    pub attrs: Vec<(Arc<str>, Value)>,
}

pub struct NodeCell {
    pub ty: TypeId,
    /// Host class name when it is not the schema name (a user subclass).
    class: Option<Arc<str>>,
    state: RwLock<NodeState>,
}

impl NodeCell {
    /// A cell with every field unset.
    pub fn blank(ty: TypeId, class: Option<Arc<str>>, loaded: bool) -> NodeCell {
        let n = type_info(ty).fields.len();
        NodeCell {
            ty,
            class,
            state: RwLock::new(NodeState {
                fields: vec![Value::None; n],
                loaded,
                computing: 0,
                host: None,
                source: None,
                extra: Vec::new(),
                index: None,
                attrs: Vec::new(),
            }),
        }
    }

    #[cfg(not(feature = "pyobj"))]
    pub fn new(ty: TypeId) -> NodeRef {
        Arc::new(NodeCell::blank(ty, None, true))
    }

    /// A new node object of the host's class for `ty`.
    #[cfg(feature = "pyobj")]
    pub fn new(ty: TypeId) -> NodeRef {
        (crate::handle::hooks().new_node)(ty)
    }

    /// A node mirroring a host object; its fields load on first access.
    #[cfg(not(feature = "pyobj"))]
    pub fn new_host(ty: TypeId, class: Option<Arc<str>>, host: HostObj) -> NodeRef {
        let cell = NodeCell::blank(ty, class, false);
        cell.state.write().unwrap().host = Some(host);
        Arc::new(cell)
    }

    pub fn info(&self) -> &'static TypeInfo {
        type_info(self.ty)
    }

    /// The class name the DAG uses (`obj.__class__.__name__`).
    pub fn class_name(&self) -> &str {
        match &self.class {
            Some(c) => c,
            None => self.info().name,
        }
    }

    /// Is this exactly the schema type (not a host subclass)?
    pub fn is_exact(&self) -> bool {
        self.class.is_none()
    }

    pub fn ptr(&self) -> usize {
        self as *const NodeCell as usize
    }

    pub fn is_loaded(&self) -> bool {
        self.state.read().unwrap().loaded
    }

    /// Field value as stored (no loading, no computing).
    pub fn raw(&self, f: FieldIdx) -> Value {
        self.state.read().unwrap().fields[f as usize].clone()
    }

    pub fn set_raw(&self, f: FieldIdx, v: Value) {
        // The old value is dropped after the lock is released: dropping it may
        // run host code that reads this node.
        let old = std::mem::replace(&mut self.state.write().unwrap().fields[f as usize], v);
        drop(old);
    }

    /// Fill all fields of a host-backed node (called by the host's loader).
    pub fn set_loaded(&self, fields: Vec<Value>, source: Option<Arc<SourceMeta>>) {
        let (old, old_source) = {
            let mut s = self.state.write().unwrap();
            debug_assert_eq!(fields.len(), s.fields.len());
            s.loaded = true;
            (std::mem::replace(&mut s.fields, fields), std::mem::replace(&mut s.source, source))
        };
        drop(old);
        drop(old_source);
    }

    /// The subclass-declared fields (see [`NodeState::extra`]).
    #[cfg(not(feature = "pyobj"))]
    pub fn extra(&self) -> Vec<(Arc<str>, Value)> {
        self.state.read().unwrap().extra.clone()
    }

    /// The subclass-declared fields, read from the host object.
    #[cfg(feature = "pyobj")]
    pub fn extra(&self) -> Vec<(Arc<str>, Value)> {
        if self.class.is_none() {
            return Vec::new();
        }
        (crate::handle::hooks().node_extra)(self)
    }

    pub fn set_extra(&self, extra: Vec<(Arc<str>, Value)>) {
        let old = std::mem::replace(&mut self.state.write().unwrap().extra, extra);
        drop(old);
    }

    /// A non-schema attribute of the node's own map (see `rt::get_extra`).
    pub fn attr(&self, name: &str) -> Option<Value> {
        self.state.read().unwrap().attrs.iter().find(|(k, _)| &**k == name).map(|(_, v)| v.clone())
    }

    pub fn set_attr(&self, name: &str, v: Value) {
        let old = {
            let mut s = self.state.write().unwrap();
            match s.attrs.iter_mut().find(|(k, _)| &**k == name) {
                Some(e) => Some(std::mem::replace(&mut e.1, v)),
                None => {
                    s.attrs.push((Arc::from(name), v));
                    None
                }
            }
        };
        drop(old);
    }

    /// Remove an attribute; true when it was set.
    pub fn del_attr(&self, name: &str) -> bool {
        let old = {
            let mut s = self.state.write().unwrap();
            let i = s.attrs.iter().position(|(k, _)| &**k == name);
            i.map(|i| s.attrs.remove(i))
        };
        old.is_some()
    }

    pub fn mark_loaded(&self) {
        self.state.write().unwrap().loaded = true;
    }

    pub fn computing(&self, f: FieldIdx) -> bool {
        self.state.read().unwrap().computing & (1 << f) != 0
    }

    pub fn set_computing(&self, f: FieldIdx, on: bool) {
        let mut s = self.state.write().unwrap();
        if on {
            s.computing |= 1 << f;
        } else {
            s.computing &= !(1 << f);
        }
    }

    pub fn host(&self) -> Option<HostObj> {
        self.state.read().unwrap().host.clone()
    }

    pub fn set_host(&self, h: HostObj) {
        self.state.write().unwrap().host = Some(h);
    }

    /// The source location: set by the runtime (an expansion inherits its
    /// origin's), else the one the host object carries.
    pub fn source(&self) -> Option<Arc<SourceMeta>> {
        let s = self.state.read().unwrap().source.clone();
        #[cfg(feature = "pyobj")]
        if s.is_none() {
            return (crate::handle::hooks().node_source)(self);
        }
        s
    }

    pub fn set_source(&self, s: Option<Arc<SourceMeta>>) {
        let old = std::mem::replace(&mut self.state.write().unwrap().source, s);
        drop(old);
    }

    /// Run `f` on the node state (short, no host calls inside).
    pub fn with_state<T>(&self, f: impl FnOnce(&mut NodeState) -> T) -> T {
        f(&mut self.state.write().unwrap())
    }

    /// Visit every value the node holds (fields, extra, source) without taking
    /// new references, for the host's garbage collector. Stops at the first
    /// error; `Ok(false)` when the state is locked (nothing visited).
    pub fn visit_values<E>(&self, f: &mut dyn FnMut(&Value) -> Result<(), E>) -> Result<bool, E> {
        let Ok(s) = self.state.try_read() else { return Ok(false) };
        for v in s.fields.iter().chain(s.extra.iter().map(|(_, v)| v)).chain(s.attrs.iter().map(|(_, v)| v)) {
            f(v)?;
        }
        if let Some(m) = &s.source {
            f(&m.src)?;
            for (_, v) in m.field_src.iter() {
                f(v)?;
            }
        }
        Ok(true)
    }

    /// Drop every field value (breaks reference cycles).
    pub fn clear(&self) {
        let (fields, extra, host, source, index, attrs) = {
            let mut s = self.state.write().unwrap();
            let n = s.fields.len();
            (
                std::mem::replace(&mut s.fields, vec![Value::None; n]),
                std::mem::take(&mut s.extra),
                s.host.take(),
                s.source.take(),
                s.index.take(),
                std::mem::take(&mut s.attrs),
            )
        };
        drop((fields, extra, host, source, index, attrs));
    }
}
