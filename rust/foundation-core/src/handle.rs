//! Host-owned objects (feature `pyobj`).
//!
//! With the Python binding every node, list and opaque value is a Python object:
//! a node is a `Node` instance whose payload is its [`NodeCell`](crate::node::NodeCell),
//! a list is a Python `list`. Rust keeps strong references ([`Obj`]: clone =
//! incref, drop = decref), so every edge between nodes is a real reference that
//! the Python garbage collector sees (`__traverse__`), and reading a field gives
//! back the very object that was stored.
//!
//! The host installs [`Hooks`] once, before any node exists. Every call into the
//! runtime happens with the GIL held.

use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::{Arc, OnceLock};

use crate::node::{NodeCell, NodeRef, SourceMeta};
use crate::schema::TypeId;
use crate::value::Value;

/// A strong reference to a host object.
#[repr(transparent)]
pub struct Obj(NonNull<c_void>);

// The host serializes every access (the GIL).
unsafe impl Send for Obj {}
unsafe impl Sync for Obj {}

impl Obj {
    /// Take over a reference the caller owns.
    ///
    /// # Safety
    /// `p` is a live host object and the caller gives up one reference to it.
    pub unsafe fn from_owned(p: *mut c_void) -> Obj {
        Obj(NonNull::new(p).expect("null host object"))
    }

    /// A new reference to a borrowed object.
    ///
    /// # Safety
    /// `p` is a live host object.
    pub unsafe fn from_borrowed(p: *mut c_void) -> Obj {
        (hooks().incref)(p);
        Obj::from_owned(p)
    }

    #[inline]
    pub fn as_ptr(&self) -> *mut c_void {
        self.0.as_ptr()
    }

    /// Give the reference back to the caller.
    pub fn into_ptr(self) -> *mut c_void {
        let p = self.0.as_ptr();
        std::mem::forget(self);
        p
    }
}

impl Clone for Obj {
    #[inline]
    fn clone(&self) -> Obj {
        unsafe { (hooks().incref)(self.0.as_ptr()) };
        Obj(self.0)
    }
}

impl Drop for Obj {
    #[inline]
    fn drop(&mut self) {
        unsafe { (hooks().decref)(self.0.as_ptr()) }
    }
}

/// What the runtime needs from the host to own its objects.
pub struct Hooks {
    pub incref: unsafe fn(*mut c_void),
    pub decref: unsafe fn(*mut c_void),
    /// Byte offset of the `NodeCell` inside a node object.
    pub cell_offset: usize,
    /// A new node object of type `ty` (the host class registered for it) whose
    /// cell is `NodeCell::blank(ty, None, true)`.
    pub new_node: fn(TypeId) -> NodeRef,
    pub list_new: fn(Vec<Value>) -> Obj,
    pub list_len: fn(&Obj) -> usize,
    pub list_get: fn(&Obj, usize) -> Option<Value>,
    pub list_push: fn(&Obj, Value),
    /// Fields a host subclass declares beyond the schema, with their values.
    pub node_extra: fn(&NodeCell) -> Vec<(Arc<str>, Value)>,
    /// The source location recorded on the host object, if any.
    pub node_source: fn(&NodeCell) -> Option<Arc<SourceMeta>>,
}

static HOOKS: OnceLock<Hooks> = OnceLock::new();

/// Install the host hooks (once; later calls are ignored).
pub fn install(h: Hooks) {
    let _ = HOOKS.set(h);
}

#[inline]
pub fn hooks() -> &'static Hooks {
    match HOOKS.get() {
        Some(h) => h,
        None => panic!("foundation-core: host hooks not installed"),
    }
}
