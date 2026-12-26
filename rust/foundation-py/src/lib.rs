//! `cadbuildr_foundation_core`: Foundation nodes as Python objects backed by
//! `foundation-core`.
//!
//! Every Foundation object is an instance of a Python class deriving from
//! [`Node`]; the node's fields live in its Rust [`NodeCell`]. The generated
//! Python layer (`cadbuildr.foundation.gen.models`, `fdn py`) declares one class
//! per schema type and registers it with [`register`], which installs a [`Field`]
//! descriptor per schema field. Construction, field reads (lazy `derive`
//! fields), writes, `==`, expansion, methods and the DAG conversion run in Rust;
//! externs not ported to Rust call the Python implementation (registered in
//! `cadbuildr.foundation.runtime`) with the very same objects.
//!
//! Ownership: a node holds strong references to the Python objects in its
//! fields (other nodes, Python lists, opaque values). `__traverse__` /
//! `__clear__` expose them to the garbage collector, so reference cycles (a
//! sketch and its elements) are collected like any Python cycle. Reading a
//! field returns the object that was stored: a user subclass instance keeps its
//! class and attributes, a list field is the live Python list.

use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::c_void;
use std::rc::Rc;
use std::sync::{Arc, Mutex, OnceLock};

use foundation_core::ckey;
use foundation_core::convert::{convert_raw, OutNode};
use foundation_core::externs;
use foundation_core::gen;
use foundation_core::handle::{self, Hooks, Obj};
use foundation_core::json::Json;
use foundation_core::node::SourceMeta;
use foundation_core::ops;
use foundation_core::rt;
use foundation_core::schema::{
    enum_info, extern_info, type_by_name, type_info, Base, CastKind, EnumId, ExternId, ExternKind, FieldIdx, MethodBody, TypeId,
};
use foundation_core::value::{HostObj, List};
use foundation_core::{convert, ConvertOptions, Ctx, Error, ErrorKind, Host, NodeCell, NodeRef, Value, R};
use pyo3::exceptions::{
    PyAttributeError, PyIndexError, PyKeyError, PyNameError, PyOverflowError, PyRecursionError, PyRuntimeError, PyTypeError,
    PyValueError, PyZeroDivisionError,
};
use pyo3::ffi;
use pyo3::gc::PyVisit;
use pyo3::impl_::pyclass_init::PyObjectInit;
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyString, PyTuple, PyType};
use pyo3::{AsPyPointer, PyTraverseError};

mod dag_handle;

// ------------------------------------------------------------------ the node class

/// Base class of every Foundation node type.
#[pyclass(name = "Node", module = "cadbuildr_foundation_core", subclass, dict, weakref, frozen)]
pub struct Node {
    cell: NodeCell,
}

/// Schema type and DAG class name of a Python class deriving from `Node`.
#[derive(Clone)]
struct ClassInfo {
    ty: TypeId,
    /// The class name when the class is a user subclass (written to the DAG).
    class: Option<Arc<str>>,
    /// Fields the subclass declares (class annotations), in pydantic order.
    extra: Arc<[Arc<str>]>,
    /// The class defines `model_post_init` (called after `__init__`).
    post_init: bool,
}

#[derive(Default)]
struct Registry {
    /// Generated class of each schema type.
    classes: Vec<Option<Py<PyType>>>,
    /// Type object pointer → info (the class is kept alive: the key stays valid).
    by_type: HashMap<usize, (Py<PyType>, ClassInfo)>,
    /// Enum classes and their members (by value index).
    enums: Vec<Option<(Py<PyType>, Vec<Py<PyAny>>)>>,
    enum_by_type: HashMap<usize, EnumId>,
    /// `cadbuildr.foundation.runtime`: Python externs.
    runtime: Option<Py<PyAny>>,
    /// The runtime's own `invoke` (Python externs), replaced by [`invoke`].
    py_invoke: Option<Py<PyAny>>,
}

fn reg() -> std::sync::MutexGuard<'static, Registry> {
    static REG: OnceLock<Mutex<Registry>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(Registry::default())).lock().unwrap()
}

static NODE_TYPE: OnceLock<usize> = OnceLock::new();

fn node_type_ptr() -> *mut ffi::PyTypeObject {
    *NODE_TYPE.get().expect("cadbuildr_foundation_core not initialized") as *mut ffi::PyTypeObject
}

fn is_node(o: &Bound<'_, PyAny>) -> bool {
    unsafe { ffi::PyType_IsSubtype(ffi::Py_TYPE(o.as_ptr()), node_type_ptr()) != 0 }
}

/// The node of a Python object deriving from `Node`.
fn node_ref(o: &Bound<'_, PyAny>) -> PyResult<NodeRef> {
    if !is_node(o) {
        return Err(PyTypeError::new_err(format!("expected a Foundation node, got {}", o.get_type().name()?)));
    }
    Ok(unsafe { NodeRef::from_obj(Obj::from_borrowed(o.as_ptr() as *mut c_void)) })
}

fn node_obj<'py>(py: Python<'py>, n: &NodeRef) -> Bound<'py, PyAny> {
    unsafe { Bound::from_borrowed_ptr(py, n.obj().as_ptr() as *mut ffi::PyObject) }
}

fn obj_bound<'py>(py: Python<'py>, o: &Obj) -> Bound<'py, PyAny> {
    unsafe { Bound::from_borrowed_ptr(py, o.as_ptr() as *mut ffi::PyObject) }
}

fn class_info(py: Python<'_>, cls: &Bound<'_, PyType>) -> PyResult<ClassInfo> {
    let key = cls.as_ptr() as usize;
    if let Some((_, ci)) = reg().by_type.get(&key) {
        return Ok(ci.clone());
    }
    // A user subclass: the first registered class in its MRO gives the type.
    let mut base: Option<TypeId> = None;
    for c in cls.mro().iter() {
        if let Some((_, ci)) = reg().by_type.get(&(c.as_ptr() as usize)) {
            if ci.class.is_none() {
                base = Some(ci.ty);
                break;
            }
        }
    }
    let Some(ty) = base else {
        return Err(PyTypeError::new_err(format!(
            "{} is not a Foundation node type (no schema class in its bases)",
            cls.name()?
        )));
    };
    let mut extra: Vec<Arc<str>> = Vec::new();
    if let Ok(names) = cls.getattr("__fdn_extra__") {
        for n in names.try_iter()? {
            let n: String = n?.extract()?;
            extra.push(Arc::from(n.as_str()));
        }
    }
    let post_init = cls.getattr("__fdn_post_init__").map(|v| v.is_truthy().unwrap_or(false)).unwrap_or(false);
    let name: String = cls.name()?.extract()?;
    let ci = ClassInfo { ty, class: Some(Arc::from(name.as_str())), extra: Arc::from(extra), post_init };
    reg().by_type.insert(key, (cls.clone().unbind(), ci.clone()));
    let _ = py;
    Ok(ci)
}

fn class_info_of_node(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<ClassInfo> {
    class_info(py, &obj.get_type())
}

// ------------------------------------------------------------------ values <-> Python

fn host_obj(o: &Bound<'_, PyAny>) -> HostObj {
    HostObj(unsafe { Obj::from_borrowed(o.as_ptr() as *mut c_void) })
}

/// A Python value as a runtime value. Nodes, lists and other objects are kept
/// by reference; tuples become lists, dicts are copied.
fn lower(py: Python<'_>, v: &Bound<'_, PyAny>) -> R<Value> {
    if v.is_none() {
        return Ok(Value::None);
    }
    if let Ok(b) = v.downcast_exact::<PyBool>() {
        return Ok(Value::Bool(b.is_true()));
    }
    if v.is_exact_instance_of::<PyFloat>() {
        return Ok(Value::Float(unsafe { ffi::PyFloat_AsDouble(v.as_ptr()) }));
    }
    if let Ok(s) = v.downcast_exact::<PyString>() {
        return Ok(Value::str(&s.to_cow().rt(py)?));
    }
    if v.is_exact_instance_of::<PyInt>() {
        return Ok(match v.extract::<i64>() {
            Ok(i) => Value::Int(i),
            Err(_) => Value::Host(host_obj(v)),
        });
    }
    if is_node(v) {
        return Ok(Value::Node(unsafe { NodeRef::from_obj(Obj::from_borrowed(v.as_ptr() as *mut c_void)) }));
    }
    if v.is_instance_of::<PyList>() {
        return Ok(Value::List(List(unsafe { Obj::from_borrowed(v.as_ptr() as *mut c_void) })));
    }
    let tkey = v.get_type().as_ptr() as usize;
    let en = reg().enum_by_type.get(&tkey).copied();
    if let Some(e) = en {
        let text: String = v.getattr("value").and_then(|x| x.extract()).rt(py)?;
        return Ok(match enum_info(e).values.iter().position(|x| *x == text) {
            Some(i) => Value::Enum(e, i as u16),
            None => Value::Host(host_obj(v)),
        });
    }
    if v.is_instance_of::<PyFloat>() {
        return Ok(Value::Float(v.extract::<f64>().rt(py)?));
    }
    if v.is_instance_of::<PyBool>() {
        return Ok(Value::Bool(v.is_truthy().rt(py)?));
    }
    if v.is_instance_of::<PyInt>() {
        return Ok(v.extract::<i64>().map(Value::Int).unwrap_or_else(|_| Value::Host(host_obj(v))));
    }
    if let Ok(s) = v.downcast::<PyString>() {
        return Ok(Value::str(&s.to_cow().rt(py)?));
    }
    if let Ok(t) = v.downcast::<PyTuple>() {
        let l = PyList::new(py, t.iter()).rt(py)?;
        return Ok(Value::List(List(unsafe { Obj::from_owned(l.into_ptr() as *mut c_void) })));
    }
    if let Ok(d) = v.downcast::<PyDict>() {
        let mut items = Vec::with_capacity(d.len());
        for (k, x) in d.iter() {
            let Ok(k) = k.downcast::<PyString>() else {
                return Ok(Value::Host(host_obj(v)));
            };
            items.push((Arc::from(&*k.to_cow().rt(py)?), lower(py, &x)?));
        }
        return Ok(Value::dict(items));
    }
    Ok(Value::Host(host_obj(v)))
}

/// [`lower`], but a `dict` stays the host object (attributes and host call
/// results are shared objects, not values to copy).
fn lower_shared(py: Python<'_>, v: &Bound<'_, PyAny>) -> R<Value> {
    if v.is_instance_of::<PyDict>() {
        return Ok(Value::Host(host_obj(v)));
    }
    lower(py, v)
}

fn enum_member(py: Python<'_>, e: EnumId, i: u16) -> PyResult<PyObject> {
    if let Some(Some((_, members))) = reg().enums.get(e as usize) {
        if let Some(m) = members.get(i as usize) {
            return Ok(m.clone_ref(py));
        }
    }
    Ok(PyString::new(py, Value::enum_text(e, i)).into_any().unbind())
}

/// A runtime value as a Python object.
fn raise(py: Python<'_>, v: &Value) -> PyResult<PyObject> {
    Ok(match v {
        Value::None => py.None(),
        Value::Bool(b) => PyBool::new(py, *b).to_owned().into_any().unbind(),
        Value::Int(i) => i.into_pyobject(py)?.into_any().unbind(),
        Value::Float(f) => PyFloat::new(py, *f).into_any().unbind(),
        Value::Str(s) => PyString::new(py, s).into_any().unbind(),
        Value::Enum(e, i) => enum_member(py, *e, *i)?,
        Value::Node(n) => node_obj(py, n).unbind(),
        Value::List(l) => obj_bound(py, &l.0).unbind(),
        Value::Host(h) => obj_bound(py, &h.0).unbind(),
        Value::Dict(d) => {
            let out = PyDict::new(py);
            for (k, x) in d.iter() {
                out.set_item(&**k, raise(py, x)?)?;
            }
            out.into_any().unbind()
        }
    })
}

// ------------------------------------------------------------------ errors

fn from_pyerr(py: Python<'_>, e: PyErr) -> Error {
    let kind = if e.is_instance_of::<PyValueError>(py) {
        ErrorKind::Value
    } else if e.is_instance_of::<PyAttributeError>(py) {
        ErrorKind::Attribute
    } else if e.is_instance_of::<PyKeyError>(py) {
        ErrorKind::Key
    } else if e.is_instance_of::<PyTypeError>(py) {
        ErrorKind::Type
    } else if e.is_instance_of::<PyIndexError>(py) {
        ErrorKind::Index
    } else if e.is_instance_of::<PyZeroDivisionError>(py) {
        ErrorKind::ZeroDivision
    } else if e.is_instance_of::<PyOverflowError>(py) {
        ErrorKind::Overflow
    } else if e.is_instance_of::<PyRecursionError>(py) {
        ErrorKind::Recursion
    } else if e.is_instance_of::<PyNameError>(py) {
        ErrorKind::Name
    } else {
        ErrorKind::Other
    };
    let value = e.value(py).clone();
    let msg = value.str().map(|s| s.to_string()).unwrap_or_default();
    Error { kind, msg, host: Some(host_obj(value.as_any())) }
}

fn to_pyerr(py: Python<'_>, e: Error) -> PyErr {
    if let Some(h) = &e.host {
        return PyErr::from_value(obj_bound(py, &h.0));
    }
    let m = e.msg;
    match e.kind {
        ErrorKind::Value => PyValueError::new_err(m),
        ErrorKind::Attribute => PyAttributeError::new_err(m),
        ErrorKind::Key => PyKeyError::new_err(m),
        ErrorKind::Type => PyTypeError::new_err(m),
        ErrorKind::Index => PyIndexError::new_err(m),
        ErrorKind::ZeroDivision => PyZeroDivisionError::new_err(m),
        ErrorKind::Overflow => PyOverflowError::new_err(m),
        ErrorKind::Name => PyNameError::new_err(m),
        ErrorKind::Recursion => PyRecursionError::new_err(m),
        ErrorKind::Other | ErrorKind::Unsupported => PyRuntimeError::new_err(m),
    }
}

trait PyR<T> {
    fn rt(self, py: Python<'_>) -> R<T>;
}

impl<T> PyR<T> for PyResult<T> {
    fn rt(self, py: Python<'_>) -> R<T> {
        self.map_err(|e| from_pyerr(py, e))
    }
}

trait RtR<T> {
    fn py(self, py: Python<'_>) -> PyResult<T>;
}

impl<T> RtR<T> for R<T> {
    fn py(self, py: Python<'_>) -> PyResult<T> {
        self.map_err(|e| to_pyerr(py, e))
    }
}

// ------------------------------------------------------------------ hooks

unsafe fn incref(p: *mut c_void) {
    ffi::Py_IncRef(p as *mut ffi::PyObject)
}

unsafe fn decref(p: *mut c_void) {
    ffi::Py_DecRef(p as *mut ffi::PyObject)
}

fn gil() -> Python<'static> {
    // Every call into the runtime comes from Python with the GIL held.
    unsafe { Python::assume_gil_acquired() }
}

fn hook_new_node(ty: TypeId) -> NodeRef {
    let py = gil();
    let cls = reg().classes.get(ty as usize).and_then(|c| c.as_ref().map(|c| c.clone_ref(py)));
    let subtype = match &cls {
        Some(c) => c.as_ptr() as *mut ffi::PyTypeObject,
        None => node_type_ptr(),
    };
    let init = PyClassInitializer::from(Node { cell: NodeCell::blank(ty, None, true) });
    let p = unsafe { init.into_new_object(py, subtype) }.expect("allocating a Foundation node");
    unsafe { NodeRef::from_obj(Obj::from_owned(p as *mut c_void)) }
}

fn hook_list_new(items: Vec<Value>) -> Obj {
    let py = gil();
    let objs: Vec<PyObject> = items.iter().map(|v| raise(py, v)).collect::<PyResult<_>>().expect("list item");
    let l = PyList::new(py, objs).expect("new list");
    unsafe { Obj::from_owned(l.into_ptr() as *mut c_void) }
}

fn hook_list_len(l: &Obj) -> usize {
    let n = unsafe { ffi::PyList_Size(l.as_ptr() as *mut ffi::PyObject) };
    if n < 0 {
        unsafe { ffi::PyErr_Clear() };
        return 0;
    }
    n as usize
}

fn hook_list_get(l: &Obj, i: usize) -> Option<Value> {
    let py = gil();
    let p = unsafe { ffi::PyList_GetItem(l.as_ptr() as *mut ffi::PyObject, i as ffi::Py_ssize_t) };
    if p.is_null() {
        unsafe { ffi::PyErr_Clear() };
        return None;
    }
    let item = unsafe { Bound::from_borrowed_ptr(py, p) };
    Some(lower(py, &item).unwrap_or_else(|_| Value::Host(host_obj(&item))))
}

fn hook_list_push(l: &Obj, v: Value) {
    let py = gil();
    if let Ok(o) = raise(py, &v) {
        unsafe { ffi::PyList_Append(l.as_ptr() as *mut ffi::PyObject, o.as_ptr()) };
    }
}

fn cell_obj<'py>(py: Python<'py>, cell: &NodeCell) -> Bound<'py, PyAny> {
    let off = handle::hooks().cell_offset;
    let p = unsafe { (cell as *const NodeCell as *const u8).sub(off) } as *mut ffi::PyObject;
    unsafe { Bound::from_borrowed_ptr(py, p) }
}

fn hook_node_extra(cell: &NodeCell) -> Vec<(Arc<str>, Value)> {
    let py = gil();
    let obj = cell_obj(py, cell);
    let Ok(ci) = class_info_of_node(py, &obj) else { return Vec::new() };
    let mut out = Vec::with_capacity(ci.extra.len());
    for k in ci.extra.iter() {
        // A field never set (no default, no super().__init__) reads as None.
        let v = match obj.getattr(&**k) {
            Ok(v) => lower(py, &v).unwrap_or(Value::None),
            Err(_) => Value::None,
        };
        out.push((k.clone(), v));
    }
    out
}

const SOURCE_ATTR: &str = "_dag_source";

fn hook_node_source(cell: &NodeCell) -> Option<Arc<SourceMeta>> {
    let py = gil();
    let obj = cell_obj(py, cell);
    let d = obj.getattr("__dict__").ok()?;
    let d = d.downcast::<PyDict>().ok()?;
    let meta = d.get_item(SOURCE_ATTR).ok()??;
    let meta = meta.downcast::<PyDict>().ok()?;
    let src = meta.get_item("src").ok()??;
    if !src.is_truthy().unwrap_or(false) {
        return None;
    }
    let mut field_src = Vec::new();
    if let Some(fs) = meta.get_item("fieldSrc").ok()? {
        if let Ok(fs) = fs.downcast::<PyDict>() {
            for (k, v) in fs.iter() {
                let k: String = k.extract().ok()?;
                field_src.push((Arc::from(k.as_str()), Value::Host(host_obj(&v))));
            }
        }
    }
    Some(Arc::new(SourceMeta { src: Value::Host(host_obj(&src)), field_src }))
}

// ------------------------------------------------------------------ the host (Python externs)

struct PyHost;

fn runtime(py: Python<'_>) -> R<Bound<'_, PyAny>> {
    match &reg().runtime {
        Some(r) => Ok(r.bind(py).clone()),
        None => Err(Error::value("cadbuildr.foundation.runtime is not installed (import cadbuildr.foundation)")),
    }
}

/// Called with `(node, {field: value})` for every node the core builds while
/// set (Python's source capture: the location a Python constructor records).
static CONSTRUCT_HOOK: std::sync::RwLock<Option<Py<PyAny>>> = std::sync::RwLock::new(None);

/// The named colors (`[(name, [r, g, b])]`): Python's `DEFAULT_COLORS`.
#[pyfunction]
fn default_colors(py: Python<'_>) -> PyResult<Vec<(&'static str, PyObject)>> {
    externs::ops::default_colors().into_iter().map(|(n, c)| Ok((n, raise(py, &c)?))).collect()
}

/// Install (or clear, with None) the hook nodes built by the core report to.
#[pyfunction]
#[pyo3(signature = (hook=None))]
fn set_construct_hook(hook: Option<Py<PyAny>>) {
    *CONSTRUCT_HOOK.write().unwrap() = hook;
}

impl Host for PyHost {
    fn load(&self, _ctx: &Ctx, _node: &NodeRef) -> R<()> {
        Ok(())
    }

    fn call_derive(&self, _ctx: &Ctx, ext: ExternId, this: &NodeRef, field: FieldIdx) -> R<Value> {
        let py = gil();
        let obj = node_obj(py, this);
        let name = this.info().field(field).name;
        let r = runtime(py)?.call_method1("call_compute", (extern_info(ext).name, obj, name)).rt(py)?;
        lower(py, &r)
    }

    fn call_method(&self, _ctx: &Ctx, ext: ExternId, this: Option<&NodeRef>, args: &[(&'static str, Value)]) -> R<Value> {
        let py = gil();
        let obj = match this {
            Some(n) => node_obj(py, n).unbind(),
            None => py.None(),
        };
        let kwargs = PyDict::new(py);
        for (k, v) in args {
            kwargs.set_item(*k, raise(py, v).rt(py)?).rt(py)?;
        }
        let r = runtime(py)?.call_method1("invoke", (extern_info(ext).name, obj, kwargs)).rt(py)?;
        lower(py, &r)
    }

    fn call_cast(&self, _ctx: &Ctx, ext: ExternId, value: &Value) -> R<Value> {
        let py = gil();
        let v = raise(py, value).rt(py)?;
        let r = runtime(py)?.call_method1("call_cast", (extern_info(ext).name, v)).rt(py)?;
        lower(py, &r)
    }

    fn host_eq(&self, a: &HostObj, b: &HostObj) -> bool {
        let py = gil();
        obj_bound(py, &a.0).eq(obj_bound(py, &b.0)).unwrap_or(false)
    }

    fn wants_construct(&self) -> bool {
        CONSTRUCT_HOOK.read().map(|h| h.is_some()).unwrap_or(false)
    }

    fn on_construct(&self, _ctx: &Ctx, node: &NodeRef, args: &[(FieldIdx, Value)]) -> R<()> {
        let py = gil();
        let Some(hook) = CONSTRUCT_HOOK.read().ok().and_then(|h| h.as_ref().map(|h| h.clone_ref(py))) else {
            return Ok(());
        };
        let kwargs = PyDict::new(py);
        for (f, v) in args {
            kwargs.set_item(node.info().field(*f).name, raise(py, v).rt(py)?).rt(py)?;
        }
        hook.call1(py, (node_obj(py, node), kwargs)).rt(py)?;
        Ok(())
    }

    fn warn(&self, msg: &str) {
        let py = gil();
        if let Ok(print) = py.import("builtins").and_then(|b| b.getattr("print")) {
            let _ = print.call1((msg,));
        }
    }

    /// `getattr(obj, name, None)`: instance `__dict__` first, as Python reads it.
    fn get_attr(&self, _ctx: &Ctx, node: &NodeRef, name: &str) -> R<Option<Value>> {
        let py = gil();
        let obj = node_obj(py, node);
        match obj.getattr(name) {
            Ok(v) => Ok(Some(lower_shared(py, &v)?)),
            Err(e) if e.is_instance_of::<PyAttributeError>(py) => Ok(None),
            Err(e) => Err(from_pyerr(py, e)),
        }
    }

    /// `object.__setattr__(obj, name, v)`.
    fn set_attr(&self, _ctx: &Ctx, node: &NodeRef, name: &str, v: Value) -> R<()> {
        let py = gil();
        let obj = node_obj(py, node);
        let v = raise(py, &v).rt(py)?;
        let key = PyString::new(py, name);
        let rc = unsafe { ffi::PyObject_GenericSetAttr(obj.as_ptr(), key.as_ptr(), v.as_ptr()) };
        if rc < 0 {
            return Err(from_pyerr(py, PyErr::fetch(py)));
        }
        Ok(())
    }

    /// `obj.__dict__.pop(name, None)`.
    fn del_attr(&self, _ctx: &Ctx, node: &NodeRef, name: &str) -> R<bool> {
        let py = gil();
        let obj = node_obj(py, node);
        let d = obj.getattr("__dict__").rt(py)?;
        let d = d.downcast::<PyDict>().map_err(|_| Error::type_error("__dict__ is not a dict"))?;
        if d.contains(name).rt(py)? {
            d.del_item(name).rt(py)?;
            return Ok(true);
        }
        Ok(false)
    }

    /// `copy.deepcopy(values, {id(p): p for p in pinned})`.
    fn deep_copy(&self, _ctx: &Ctx, values: &[Value], pinned: &[Value]) -> R<Vec<Value>> {
        let py = gil();
        let memo = PyDict::new(py);
        for p in pinned {
            let o = raise(py, p).rt(py)?;
            memo.set_item(o.as_ptr() as usize, o).rt(py)?;
        }
        let mut copier = DeepCopier::new(py, memo).rt(py)?;
        values
            .iter()
            .map(|v| {
                let o = raise(py, v).rt(py)?;
                let c = copier.copy(o.bind(py)).rt(py)?;
                lower(py, &c)
            })
            .collect()
    }

    fn call(&self, _ctx: &Ctx, callee: rt::Callee<'_>, args: Vec<Value>, kwargs: Vec<(&str, Value)>) -> R<Value> {
        let py = gil();
        let f = match callee {
            rt::Callee::Method(recv, name) => raise(py, recv).rt(py)?.bind(py).getattr(name).rt(py)?,
            rt::Callee::Global(module, name) => py.import(module).and_then(|m| m.getattr(name)).rt(py)?,
            rt::Callee::TypeOf(v) => raise(py, v).rt(py)?.bind(py).get_type().into_any(),
        };
        let a: Vec<PyObject> = args.iter().map(|v| raise(py, v)).collect::<PyResult<_>>().rt(py)?;
        let a = PyTuple::new(py, a).rt(py)?;
        let kw = PyDict::new(py);
        for (k, v) in kwargs {
            kw.set_item(k, raise(py, &v).rt(py)?).rt(py)?;
        }
        let r = f.call(a, Some(&kw)).rt(py)?;
        lower_shared(py, &r)
    }
}

thread_local! {
    static CTX: Ctx = Ctx::new(Some(Rc::new(PyHost) as Rc<dyn Host>));
}

fn with_ctx<T>(f: impl FnOnce(&Ctx) -> T) -> T {
    CTX.with(f)
}

// ------------------------------------------------------------------ construction

/// Positional arguments of `T(a, b, …)` as Python's generated constructors
/// mapped them (`_init_with_cast`): the `node T(a, b)` order, single items
/// wrapped for list fields, extra arguments to the remaining fields in order.
fn map_positional(
    py: Python<'_>,
    ty: TypeId,
    args: &Bound<'_, PyTuple>,
    kwargs_empty: bool,
    given: &mut [Option<Value>],
    extras: &mut Vec<(String, PyObject)>,
) -> PyResult<()> {
    let info = type_info(ty);
    if args.is_empty() {
        return Ok(());
    }
    let wrap = |f: FieldIdx, a: &Bound<'_, PyAny>| -> PyResult<Value> {
        if info.field(f).ty.list && !a.is_instance_of::<PyList>() {
            let l = PyList::new(py, [a])?;
            return lower(py, l.as_any()).py(py);
        }
        lower(py, a).py(py)
    };
    if !info.positional.is_empty() {
        let n = args.len();
        if n == 1 {
            let f = info.positional[0];
            given[f as usize] = Some(wrap(f, &args.get_item(0)?)?);
            return Ok(());
        }
        let rest: Vec<FieldIdx> =
            (0..info.fields.len() as FieldIdx).filter(|f| !info.positional.contains(f)).collect();
        for (i, a) in args.iter().enumerate() {
            if i < info.positional.len() {
                let f = info.positional[i];
                given[f as usize] = Some(wrap(f, &a)?);
            } else if let Some(&f) = rest.get(i - info.positional.len()) {
                given[f as usize] = Some(lower(py, &a).py(py)?);
            }
        }
        return Ok(());
    }
    let Some(cast) = info.cast.as_ref() else {
        return Err(PyTypeError::new_err(format!(
            "{}.__init__() takes 1 positional argument but {} were given",
            info.name,
            args.len() + 1
        )));
    };
    if !kwargs_empty {
        return Err(PyTypeError::new_err(format!(
            "{}.__init__() takes 1 positional argument but {} were given",
            info.name,
            args.len() + 1
        )));
    }
    // `T(v)` on a @cast type: `T._cast(v)`.
    let a = args.get_item(0)?;
    if is_node(&a) {
        let other = node_ref(&a)?;
        if other.ty == ty {
            // An instance: its field values (pydantic copied its dump).
            with_ctx(|ctx| -> R<()> {
                rt::ensure_loaded(ctx, &other)?;
                for (i, slot) in given.iter_mut().enumerate() {
                    let v = other.raw(i as FieldIdx);
                    if !v.is_none() {
                        *slot = Some(v);
                    }
                }
                Ok(())
            })
            .py(py)?;
            return Ok(());
        }
    }
    if let Ok(d) = a.downcast::<PyDict>() {
        for (k, v) in d.iter() {
            let k: String = k.extract()?;
            match info.field_index(&k) {
                Some(f) => given[f as usize] = Some(lower(py, &v).py(py)?),
                None => extras.push((k, v.unbind())),
            }
        }
        return Ok(());
    }
    let v = lower(py, &a).py(py)?;
    let casted = with_ctx(|ctx| cast_value(ctx, ty, &v)).map_err(|e| {
        if e.kind == ErrorKind::Type && e.host.is_none() {
            PyTypeError::new_err(e.msg)
        } else {
            to_pyerr(py, e)
        }
    })?;
    match casted {
        Value::Dict(d) => {
            for (k, v) in d.iter() {
                match info.field_index(k) {
                    Some(f) => given[f as usize] = Some(v.clone()),
                    None => extras.push((k.to_string(), raise(py, v)?)),
                }
            }
        }
        v => given[cast.field as usize] = Some(v),
    }
    Ok(())
}

/// The value a @cast type's `_cast(v)` gives for its cast field (or a dict of
/// field values).
fn cast_value(ctx: &Ctx, ty: TypeId, v: &Value) -> R<Value> {
    let info = type_info(ty);
    let cast = info.cast.as_ref().ok_or_else(|| Error::type_error(format!("{}: no cast info available", info.name)))?;
    let field = info.field(cast.field);
    let fail = |_| Error::type_error(format!("{}: cannot cast {}", info.name, repr_value(v)));
    match &cast.kind {
        CastKind::Generic => match field.ty.base {
            Base::Str => foundation_core::builtins::py_str(v).map_err(fail),
            Base::Int => foundation_core::builtins::int(&[v.clone()]).map_err(fail),
            Base::Bool => ops::truthy(v).map(Value::Bool).map_err(fail),
            _ => foundation_core::builtins::float(&[v.clone()]).map_err(fail),
        },
        CastKind::Expr(f) => f(ctx, v).map_err(fail),
        CastKind::Extern(x) => match rt::call_cast_extern(ctx, *x, v) {
            Ok(r) => Ok(r),
            Err(e) if e.kind == ErrorKind::Value && e.msg.contains("not registered") => foundation_core::builtins::py_str(v),
            Err(e) => Err(e),
        },
    }
}

fn repr_value(v: &Value) -> String {
    let py = gil();
    raise(py, v)
        .and_then(|o| o.bind(py).repr().map(|r| r.to_string()))
        .unwrap_or_else(|_| format!("{v:?}"))
}

#[pymethods]
impl Node {
    #[new]
    #[classmethod]
    #[pyo3(signature = (*_args, **_kwargs))]
    fn py_new(cls: &Bound<'_, PyType>, _args: &Bound<'_, PyTuple>, _kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<Self> {
        let ci = class_info(cls.py(), cls)?;
        // Unloaded: the eager defaults apply on first access unless `__init__`
        // sets every field first.
        Ok(Node { cell: NodeCell::blank(ci.ty, ci.class, false) })
    }

    #[pyo3(signature = (*args, **kwargs))]
    fn __init__(slf: &Bound<'_, Self>, args: &Bound<'_, PyTuple>, kwargs: Option<&Bound<'_, PyDict>>) -> PyResult<()> {
        let py = slf.py();
        let node = node_ref(slf.as_any())?;
        let ty = node.ty;
        let info = type_info(ty);
        let mut given: Vec<Option<Value>> = vec![None; info.fields.len()];
        let mut extras: Vec<(String, PyObject)> = Vec::new();
        let kwargs_empty = kwargs.map(|k| k.is_empty()).unwrap_or(true);
        if let Some(kw) = kwargs {
            for (k, v) in kw.iter() {
                let k: String = k.extract()?;
                match info.field_index(&k) {
                    Some(f) => given[f as usize] = Some(lower(py, &v).py(py)?),
                    None => extras.push((k, v.unbind())),
                }
            }
        }
        map_positional(py, ty, args, kwargs_empty, &mut given, &mut extras)?;
        with_ctx(|ctx| rt::init(ctx, &node, given)).py(py)?;
        let any = slf.as_any();
        for (k, v) in extras {
            any.setattr(k.as_str(), v)?;
        }
        let ci = class_info_of_node(py, any)?;
        if ci.post_init {
            any.call_method1("model_post_init", (py.None(),))?;
        }
        Ok(())
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.cell.visit_values(&mut |v| visit_value(&visit, v)).map(|_| ())
    }

    fn __clear__(&self) {
        self.cell.clear();
    }

    fn __eq__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> PyResult<PyObject> {
        let py = slf.py();
        if !is_node(other) {
            return Ok(py.NotImplemented());
        }
        if slf.as_ptr() == other.as_ptr() {
            return Ok(true.into_pyobject(py)?.to_owned().into_any().unbind());
        }
        if !slf.get_type().is(&other.get_type()) {
            return Ok(false.into_pyobject(py)?.to_owned().into_any().unbind());
        }
        let (a, b) = (node_ref(slf.as_any())?, node_ref(other)?);
        let same = with_ctx(|ctx| ops::eq(ctx, &Value::Node(a), &Value::Node(b))).py(py)?;
        // pydantic also compares the extra attributes (`self.x = …` on a model
        // that allows them); private (`_x`) attributes never count.
        let same = same && public_attrs(slf.as_any())?.eq(public_attrs(other)?)?;
        Ok(same.into_pyobject(py)?.to_owned().into_any().unbind())
    }

    fn __ne__(slf: &Bound<'_, Self>, other: &Bound<'_, PyAny>) -> PyResult<PyObject> {
        let py = slf.py();
        let r = Node::__eq__(slf, other)?;
        if r.is(&py.NotImplemented()) {
            return Ok(r);
        }
        Ok((!r.bind(py).is_truthy()?).into_pyobject(py)?.to_owned().into_any().unbind())
    }

    fn __repr__(slf: &Bound<'_, Self>) -> PyResult<String> {
        let py = slf.py();
        let ptr = slf.as_ptr();
        let entered = unsafe { ffi::Py_ReprEnter(ptr) };
        let name: String = slf.get_type().name()?.extract()?;
        if entered != 0 {
            return Ok(format!("{name}(...)"));
        }
        let r = (|| -> PyResult<String> {
            let node = node_ref(slf.as_any())?;
            with_ctx(|ctx| rt::ensure_loaded(ctx, &node)).py(py)?;
            let mut parts = Vec::new();
            for (i, fi) in node.info().fields.iter().enumerate() {
                let v = raise(py, &node.raw(i as FieldIdx))?;
                parts.push(format!("{}={}", fi.name, v.bind(py).repr()?));
            }
            Ok(format!("{name}({})", parts.join(", ")))
        })();
        unsafe { ffi::Py_ReprLeave(ptr) };
        r
    }

    /// `pickle` / `copy`: rebuilt by `_rebuild(cls)` then `__setstate__`.
    fn __reduce__(slf: &Bound<'_, Self>) -> PyResult<PyObject> {
        let py = slf.py();
        let node = node_ref(slf.as_any())?;
        with_ctx(|ctx| rt::ensure_loaded(ctx, &node)).py(py)?;
        let fields = PyDict::new(py);
        for (i, fi) in node.info().fields.iter().enumerate() {
            fields.set_item(fi.name, raise(py, &node.raw(i as FieldIdx))?)?;
        }
        let attrs = slf.getattr("__dict__")?;
        let rebuild = py.import("cadbuildr_foundation_core")?.getattr("_rebuild")?;
        let state = PyTuple::new(py, [fields.into_any(), attrs])?;
        Ok(PyTuple::new(py, [rebuild, PyTuple::new(py, [slf.get_type().into_any()])?.into_any(), state.into_any()])?
            .into_any()
            .unbind())
    }

    fn __setstate__(slf: &Bound<'_, Self>, state: &Bound<'_, PyTuple>) -> PyResult<()> {
        let py = slf.py();
        let node = node_ref(slf.as_any())?;
        let fields = state.get_item(0)?;
        let fields = fields.downcast::<PyDict>()?;
        let info = node.info();
        let mut values = vec![Value::None; info.fields.len()];
        for (k, v) in fields.iter() {
            let k: String = k.extract()?;
            if let Some(f) = info.field_index(&k) {
                values[f as usize] = lower(py, &v).py(py)?;
            }
        }
        node.set_loaded(values, None);
        let attrs = state.get_item(1)?;
        if let Ok(attrs) = attrs.downcast::<PyDict>() {
            let d = slf.getattr("__dict__")?;
            d.call_method1("update", (attrs,))?;
        }
        Ok(())
    }
}

/// `copy.deepcopy` for node graphs, without a Python call per node.
///
/// The memo is `copy`'s own dict (`id(original)` → copy), so an object this
/// does not know (a numpy array, a user class) goes through `copy.deepcopy`
/// with the same memo, and nodes shared between both sides are copied once.
struct DeepCopier<'py> {
    memo: Bound<'py, PyDict>,
    deepcopy: Bound<'py, PyAny>,
    /// `Model.__deepcopy__`: a class that overrides it is asked for its copy.
    plain: Bound<'py, PyAny>,
    /// Type object pointer → its nodes are copied here (not overridden).
    native: HashMap<usize, bool>,
    /// Temporaries whose address is in the memo.
    alive: Vec<Bound<'py, PyAny>>,
    /// Nested copies in progress, against running out of native stack.
    depth: usize,
}

/// Deeper than this, `copy.deepcopy` takes over: its frames count against
/// Python's recursion limit, which raises instead of overflowing the stack.
const MAX_NATIVE_COPY_DEPTH: usize = 400;

impl<'py> DeepCopier<'py> {
    fn new(py: Python<'py>, memo: Bound<'py, PyDict>) -> PyResult<Self> {
        Ok(DeepCopier {
            memo,
            deepcopy: py.import("copy")?.getattr("deepcopy")?,
            plain: py.import("cadbuildr.foundation._core")?.getattr("Model")?.getattr("__deepcopy__")?,
            native: HashMap::new(),
            alive: Vec::new(),
            depth: 0,
        })
    }

    fn copies_natively(&mut self, cls: &Bound<'py, PyType>) -> PyResult<bool> {
        let key = cls.as_ptr() as usize;
        if let Some(&n) = self.native.get(&key) {
            return Ok(n);
        }
        let n = cls.getattr("__deepcopy__")?.is(&self.plain)
            && cls.getattr("__reduce__")?.is(&cls.py().get_type::<Node>().getattr("__reduce__")?)
            && cls.getattr("__setstate__")?.is(&cls.py().get_type::<Node>().getattr("__setstate__")?);
        self.native.insert(key, n);
        Ok(n)
    }

    fn copy(&mut self, o: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyAny>> {
        if o.is_none()
            || o.is_exact_instance_of::<PyString>()
            || o.is_exact_instance_of::<PyFloat>()
            || o.is_exact_instance_of::<PyInt>()
            || o.is_exact_instance_of::<PyBool>()
        {
            return Ok(o.clone());
        }
        let id = o.as_ptr() as usize;
        if let Some(done) = self.memo.get_item(id)? {
            return Ok(done);
        }
        if self.depth >= MAX_NATIVE_COPY_DEPTH {
            return self.deepcopy.call1((o, &self.memo));
        }
        self.depth += 1;
        let r = self.copy_new(o, id);
        self.depth -= 1;
        r
    }

    fn copy_new(&mut self, o: &Bound<'py, PyAny>, id: usize) -> PyResult<Bound<'py, PyAny>> {
        let py = o.py();
        if is_node(o) && self.copies_natively(&o.get_type())? {
            let node = node_ref(o)?;
            with_ctx(|ctx| rt::ensure_loaded(ctx, &node)).py(py)?;
            let new = _rebuild(&o.get_type())?.into_bound(py);
            self.memo.set_item(id, &new)?;
            let mut values = Vec::with_capacity(node.info().fields.len());
            for i in 0..node.info().fields.len() {
                let v = node.raw(i as FieldIdx);
                values.push(match &v {
                    Value::Node(_) | Value::List(_) | Value::Host(_) | Value::Dict(_) => {
                        let field = raise(py, &v)?.into_bound(py);
                        if matches!(v, Value::Dict(_)) {
                            // built here: the memo knows it by address, so it
                            // must outlive the copy
                            self.alive.push(field.clone());
                        }
                        let c = self.copy(&field)?;
                        lower(py, &c).py(py)?
                    }
                    _ => v.clone(),
                });
            }
            node_ref(&new)?.set_loaded(values, None);
            let attrs = o.getattr("__dict__")?;
            let attrs = attrs.downcast::<PyDict>()?;
            if !attrs.is_empty() {
                let into = new.getattr("__dict__")?;
                let into = into.downcast::<PyDict>()?;
                for (k, v) in attrs.iter() {
                    into.set_item(k, self.copy(&v)?)?;
                }
            }
            return Ok(new);
        }
        if o.is_exact_instance_of::<PyList>() {
            let new = PyList::empty(py);
            self.memo.set_item(id, &new)?;
            for v in o.downcast::<PyList>()?.iter() {
                new.append(self.copy(&v)?)?;
            }
            return Ok(new.into_any());
        }
        if o.is_exact_instance_of::<PyDict>() {
            let new = PyDict::new(py);
            self.memo.set_item(id, &new)?;
            for (k, v) in o.downcast::<PyDict>()?.iter() {
                new.set_item(self.copy(&k)?, self.copy(&v)?)?;
            }
            return Ok(new.into_any());
        }
        self.deepcopy.call1((o, &self.memo))
    }
}

/// `copy.deepcopy(node, memo)` for a copy that starts at `node`: see [`DeepCopier`].
#[pyfunction]
fn deep_copy_node<'py>(node: &Bound<'py, PyAny>, memo: &Bound<'py, PyDict>) -> PyResult<Bound<'py, PyAny>> {
    DeepCopier::new(node.py(), memo.clone())?.copy(node)
}

/// The instance attributes pydantic compares (`__pydantic_extra__`): public ones.
fn public_attrs<'py>(o: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let py = o.py();
    let out = PyDict::new(py);
    if let Ok(d) = o.getattr("__dict__") {
        if let Ok(d) = d.downcast::<PyDict>() {
            for (k, v) in d.iter() {
                if let Ok(s) = k.downcast::<PyString>() {
                    if s.to_cow()?.starts_with('_') {
                        continue;
                    }
                }
                out.set_item(k, v)?;
            }
        }
    }
    Ok(out)
}

struct Ptr(*mut ffi::PyObject);

unsafe impl AsPyPointer for Ptr {
    fn as_ptr(&self) -> *mut ffi::PyObject {
        self.0
    }
}

fn visit_value(visit: &PyVisit<'_>, v: &Value) -> Result<(), PyTraverseError> {
    match v {
        Value::Node(n) => visit.call(&Ptr(n.obj().as_ptr() as *mut ffi::PyObject)),
        Value::List(l) => visit.call(&Ptr(l.0.as_ptr() as *mut ffi::PyObject)),
        Value::Host(h) => visit.call(&Ptr(h.0.as_ptr() as *mut ffi::PyObject)),
        // A dict value may be shared (Arc) by several nodes: its items are not
        // visited (never more visits than references).
        _ => Ok(()),
    }
}

// ------------------------------------------------------------------ fields

/// The descriptor of one schema field on a node class.
#[pyclass(module = "cadbuildr_foundation_core", frozen)]
struct Field {
    ty: TypeId,
    f: FieldIdx,
}

impl Field {
    fn node(&self, obj: &Bound<'_, PyAny>) -> PyResult<NodeRef> {
        let n = node_ref(obj)?;
        if n.ty != self.ty {
            let fi = type_info(self.ty).field(self.f);
            return Err(PyAttributeError::new_err(format!(
                "field {}.{} read on a {}",
                type_info(self.ty).name,
                fi.name,
                n.class_name()
            )));
        }
        Ok(n)
    }
}

#[pymethods]
impl Field {
    fn __get__(slf: &Bound<'_, Self>, obj: Option<&Bound<'_, PyAny>>, _cls: Option<&Bound<'_, PyAny>>) -> PyResult<PyObject> {
        let py = slf.py();
        let Some(obj) = obj.filter(|o| !o.is_none()) else {
            return Ok(slf.clone().into_any().unbind());
        };
        let me = slf.get();
        let n = me.node(obj)?;
        let v = with_ctx(|ctx| rt::getattr(ctx, &n, me.f)).py(py)?;
        raise(py, &v)
    }

    fn __set__(&self, obj: &Bound<'_, PyAny>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = obj.py();
        let n = self.node(obj)?;
        let v = lower(py, value).py(py)?;
        with_ctx(|ctx| rt::setattr(ctx, &n, self.f, v)).py(py)
    }

    fn __delete__(&self, obj: &Bound<'_, PyAny>) -> PyResult<()> {
        let py = obj.py();
        let n = self.node(obj)?;
        with_ctx(|ctx| rt::store(ctx, &n, self.f, Value::None)).py(py)
    }

    #[getter(name)]
    fn get_name(&self) -> &'static str {
        type_info(self.ty).field(self.f).name
    }

    fn __repr__(&self) -> String {
        format!("<field {}.{}>", type_info(self.ty).name, type_info(self.ty).field(self.f).name)
    }
}

// ------------------------------------------------------------------ module functions

/// Register the generated class of schema type `name` (type id `ty`, checked):
/// installs the field descriptors and records the class.
#[pyfunction]
fn register(cls: &Bound<'_, PyType>, name: &str, ty: TypeId, methods: Vec<String>) -> PyResult<()> {
    let py = cls.py();
    let t = type_by_name(name).ok_or_else(|| PyValueError::new_err(format!("unknown Foundation type {name}")))?;
    if t != ty {
        return Err(PyRuntimeError::new_err(format!(
            "generated Python models and the Rust core disagree on {name} (type {ty} vs {t}): regenerate both (scripts/generate.sh foundation foundation-rs)"
        )));
    }
    let info = type_info(t);
    let mine: Vec<&str> = info.methods.iter().map(|m| m.name).collect();
    if mine != methods.iter().map(|s| s.as_str()).collect::<Vec<_>>() {
        return Err(PyRuntimeError::new_err(format!(
            "generated Python models and the Rust core disagree on the methods of {name}: regenerate both"
        )));
    }
    for (i, fi) in info.fields.iter().enumerate() {
        let d = Py::new(py, Field { ty: t, f: i as FieldIdx })?;
        cls.setattr(fi.name, d)?;
    }
    let positional: Vec<&str> = info.positional.iter().map(|f| info.field(*f).name).collect();
    cls.setattr("__positional_fields__", positional)?;
    cls.setattr("__fdn_type__", t)?;
    let mut r = reg();
    if r.classes.len() < gen::TYPES.len() {
        r.classes.resize_with(gen::TYPES.len(), || None);
    }
    r.classes[t as usize] = Some(cls.clone().unbind());
    let ci = ClassInfo { ty: t, class: None, extra: Arc::from(Vec::new()), post_init: false };
    r.by_type.insert(cls.as_ptr() as usize, (cls.clone().unbind(), ci));
    Ok(())
}

/// Register a schema enum's Python class (members in schema order).
#[pyfunction]
fn register_enum(cls: &Bound<'_, PyType>, name: &str) -> PyResult<()> {
    let py = cls.py();
    let e = foundation_core::schema::enum_by_name(name).ok_or_else(|| PyValueError::new_err(format!("unknown enum {name}")))?;
    let mut members = Vec::new();
    for v in enum_info(e).values.iter() {
        members.push(cls.call1((*v,))?.unbind());
    }
    let mut r = reg();
    if r.enums.len() < gen::ENUMS.len() {
        r.enums.resize_with(gen::ENUMS.len(), || None);
    }
    r.enums[e as usize] = Some((cls.clone().unbind(), members));
    r.enum_by_type.insert(cls.as_ptr() as usize, e);
    let _ = py;
    Ok(())
}

/// The Python module holding the extern registries (`call_compute`, `invoke`,
/// `call_cast`).
///
/// The runtime's `invoke` (also reached by `run_method`, which the Python
/// wrappers `Assembly.add_component` / `ground` / `add_connection` call with
/// keywords the schema methods do not declare) is replaced by [`invoke`]: an
/// extern ported to Rust runs there, any other one in the original Python
/// `invoke`.
#[pyfunction]
fn install_runtime(module: &Bound<'_, PyAny>) -> PyResult<()> {
    let py = module.py();
    let mut r = reg();
    r.runtime = Some(module.clone().unbind());
    if r.py_invoke.is_none() {
        r.py_invoke = Some(module.getattr("invoke")?.unbind());
    }
    drop(r);
    let native = py.import("cadbuildr_foundation_core")?.getattr("invoke")?;
    module.setattr("invoke", native)?;
    Ok(())
}

/// `runtime.invoke(fn_name, inst, kwargs)`: a method extern by name, with the
/// keywords as given (ported → Rust, else the Python implementation).
#[pyfunction]
#[pyo3(signature = (fn_name, inst, kwargs=None))]
fn invoke(py: Python<'_>, fn_name: &str, inst: &Bound<'_, PyAny>, kwargs: Option<&Bound<'_, PyAny>>) -> PyResult<PyObject> {
    if let Some(x) = gen::EXTERNS.iter().position(|e| e.name == fn_name) {
        if let Some(externs::ExternImpl::MethodNamed(fun)) = externs::implementation(x as ExternId) {
            let this = if inst.is_none() { None } else { Some(node_ref(inst)?) };
            let mut names: Vec<String> = Vec::new();
            let mut vals: Vec<Value> = Vec::new();
            if let Some(kw) = kwargs.filter(|k| !k.is_none()) {
                let kw = kw.downcast::<PyDict>()?;
                for (k, v) in kw.iter() {
                    names.push(k.extract()?);
                    vals.push(lower(py, &v).py(py)?);
                }
            }
            let named: Vec<(&str, Value)> = names.iter().map(|s| s.as_str()).zip(vals).collect();
            let r = with_ctx(|ctx| {
                ctx.count(x as ExternId, false);
                fun(ctx, this.as_ref(), &named)
            })
            .py(py)?;
            return raise(py, &r);
        }
    }
    let orig = reg().py_invoke.as_ref().map(|f| f.clone_ref(py));
    match orig {
        Some(f) => Ok(f.bind(py).call1((fn_name, inst, kwargs))?.unbind()),
        None => Err(PyRuntimeError::new_err("cadbuildr.foundation.runtime is not installed")),
    }
}

/// `T.method(*args)` / `obj.method(*args)` for a schema method: run in Rust
/// (expression bodies, ported externs) or by the Python extern, which gets the
/// arguments as given.
#[pyfunction]
#[pyo3(signature = (obj, ty, method, args))]
fn call(py: Python<'_>, obj: &Bound<'_, PyAny>, ty: TypeId, method: usize, args: &Bound<'_, PyTuple>) -> PyResult<PyObject> {
    let info = type_info(ty);
    let m = info.methods.get(method).ok_or_else(|| PyAttributeError::new_err(format!("{}: no method #{method}", info.name)))?;
    let this = if obj.is_none() { None } else { Some(node_ref(obj)?) };
    if let MethodBody::Extern(x) = m.body {
        if externs::implementation(x).is_none() {
            let kwargs = PyDict::new(py);
            for (p, a) in m.params.iter().zip(args.iter()) {
                kwargs.set_item(p.name, a)?;
            }
            let rt_mod = runtime(py).py(py)?;
            with_ctx(|ctx| ctx.calls.borrow_mut().entry(x).or_insert((0, 0)).1 += 1);
            return Ok(rt_mod.call_method1("invoke", (extern_info(x).name, obj, kwargs))?.unbind());
        }
    }
    let mut named = Vec::with_capacity(m.params.len());
    for (p, a) in m.params.iter().zip(args.iter()) {
        named.push((p.name, lower(py, &a).py(py)?));
    }
    let v = with_ctx(|ctx| match &this {
        Some(n) => rt::call_method(ctx, &Value::Node(n.clone()), m.name, named),
        None => rt::call_static(ctx, ty, m.name, named),
    })
    .py(py)?;
    raise(py, &v)
}

/// `obj.compute(field)`.
#[pyfunction]
fn compute(py: Python<'_>, obj: &Bound<'_, PyAny>, field: &str) -> PyResult<PyObject> {
    let n = node_ref(obj)?;
    let f = n.info().field_index(field).ok_or_else(|| {
        PyValueError::new_err(format!("Field '{field}' not found in model {}.", n.class_name()))
    })?;
    let v = with_ctx(|ctx| rt::compute(ctx, &n, f)).py(py)?;
    raise(py, &v)
}

/// `obj.expand()`.
#[pyfunction]
fn expand(py: Python<'_>, obj: &Bound<'_, PyAny>) -> PyResult<PyObject> {
    let n = node_ref(obj)?;
    let v = with_ctx(|ctx| rt::expand(ctx, &n)).py(py)?;
    raise(py, &v)
}

/// The stored field values of a node (`obj.__dict__` of the pydantic models):
/// derived fields not computed yet read None; nothing is computed.
#[pyfunction]
fn raw_fields<'py>(py: Python<'py>, obj: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let node = node_ref(obj)?;
    with_ctx(|ctx| rt::ensure_loaded(ctx, &node)).py(py)?;
    let out = PyDict::new(py);
    for (i, fi) in node.info().fields.iter().enumerate() {
        out.set_item(fi.name, raise(py, &node.raw(i as FieldIdx))?)?;
    }
    Ok(out)
}

/// A fresh node of `cls` for `pickle` / `copy` (filled by `__setstate__`).
#[pyfunction]
fn _rebuild(cls: &Bound<'_, PyType>) -> PyResult<PyObject> {
    let new = cls.getattr("__new__")?;
    Ok(new.call1((cls,))?.unbind())
}

/// Python-semantics `==` of two values (nodes compare field by field).
#[pyfunction]
fn values_equal(py: Python<'_>, a: &Bound<'_, PyAny>, b: &Bound<'_, PyAny>) -> PyResult<bool> {
    let (x, y) = (lower(py, a).py(py)?, lower(py, b).py(py)?);
    with_ctx(|ctx| ops::eq(ctx, &x, &y)).py(py)
}

fn json_to_py(py: Python<'_>, j: &Json) -> PyResult<PyObject> {
    Ok(match j {
        Json::Null => py.None(),
        Json::Bool(b) => PyBool::new(py, *b).to_owned().into_any().unbind(),
        Json::Int(i) => i.into_pyobject(py)?.into_any().unbind(),
        Json::Float(f) => PyFloat::new(py, *f).into_any().unbind(),
        Json::Str(s) => PyString::new(py, s).into_any().unbind(),
        Json::Enum(e, i) => enum_member(py, *e, *i)?,
        Json::List(items) => {
            let v: Vec<PyObject> = items.iter().map(|x| json_to_py(py, x)).collect::<PyResult<_>>()?;
            PyList::new(py, v)?.into_any().unbind()
        }
        Json::Dict(items) => json_dict(py, items)?.into_any().unbind(),
        Json::Host(h) => obj_bound(py, &h.0).unbind(),
    })
}

fn json_dict<'py>(py: Python<'py>, items: &[(Arc<str>, Json)]) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    for (k, v) in items {
        d.set_item(&**k, json_to_py(py, v)?)?;
    }
    Ok(d)
}

fn out_node<'py>(py: Python<'py>, n: &OutNode) -> PyResult<Bound<'py, PyDict>> {
    let d = PyDict::new(py);
    d.set_item("type", n.type_id)?;
    d.set_item("params", json_dict(py, &n.params)?)?;
    d.set_item("deps", json_dict(py, &n.deps)?)?;
    if let Some(src) = &n.src {
        d.set_item("src", raise(py, src)?)?;
        if let Some(fs) = &n.field_src {
            let f = PyDict::new(py);
            for (k, v) in fs {
                f.set_item(&**k, raise(py, v)?)?;
            }
            d.set_item("fieldSrc", f)?;
        }
    }
    Ok(d)
}

fn registry_vec(registry: &Bound<'_, PyDict>) -> PyResult<Vec<(String, i64)>> {
    let mut reg = Vec::with_capacity(registry.len());
    for (k, v) in registry.iter() {
        reg.push((k.extract::<String>()?, v.extract::<i64>()?));
    }
    Ok(reg)
}

/// The DAG of a Foundation object (`format_dag` output); `registry` (type name →
/// id) grows with the types met.
#[pyfunction]
#[pyo3(signature = (obj, registry, with_source))]
fn to_dag(py: Python<'_>, obj: &Bound<'_, PyAny>, registry: &Bound<'_, PyDict>, with_source: bool) -> PyResult<PyObject> {
    let root = node_ref(obj)?;
    let reg = registry_vec(registry)?;
    let dag = with_ctx(|ctx| convert(ctx, &root, ConvertOptions { registry: reg, with_source })).py(py)?;
    let nodes = PyDict::new(py);
    for (id, n) in &dag.nodes {
        nodes.set_item(id, out_node(py, n)?)?;
    }
    for (name, id) in &dag.registry {
        registry.set_item(name, id)?;
    }
    let out = PyDict::new(py);
    out.set_item("version", dag.version)?;
    out.set_item("rootNodeId", &dag.root)?;
    out.set_item("DAG", nodes)?;
    out.set_item("serializableNodes", registry)?;
    Ok(out.into_any().unbind())
}

/// `pydantic_to_dag`: fills `memo` (full id → node) and returns the root id.
#[pyfunction]
#[pyo3(signature = (obj, memo, registry, with_source))]
fn to_dag_raw(
    py: Python<'_>,
    obj: &Bound<'_, PyAny>,
    memo: &Bound<'_, PyDict>,
    registry: &Bound<'_, PyDict>,
    with_source: bool,
) -> PyResult<String> {
    let root = node_ref(obj)?;
    let reg = registry_vec(registry)?;
    let raw = with_ctx(|ctx| convert_raw(ctx, &root, ConvertOptions { registry: reg, with_source })).py(py)?;
    for (id, n) in &raw.memo {
        if !memo.contains(id)? {
            memo.set_item(id, out_node(py, n)?)?;
        }
    }
    for (name, id) in &raw.registry {
        registry.set_item(name, id)?;
    }
    Ok(raw.root)
}

// ------------------------------------------------------------------ revision ids

/// The revision id (`ck1:<sha-256>`) of a Foundation object's DAG: equal for
/// two DAGs exactly when they are the same model for the viewer's sync check.
#[pyfunction]
fn dag_rev(py: Python<'_>, obj: &Bound<'_, PyAny>, registry: &Bound<'_, PyDict>) -> PyResult<String> {
    let root = node_ref(obj)?;
    let reg = registry_vec(registry)?;
    let raw = with_ctx(|ctx| convert_raw(ctx, &root, ConvertOptions { registry: reg, with_source: false })).py(py)?;
    ckey::rev(&ckey::DagView::from_raw(&raw)).py(py)
}

fn py_to_json(v: &Bound<'_, PyAny>) -> PyResult<Json> {
    if v.is_none() {
        return Ok(Json::Null);
    }
    if let Ok(b) = v.downcast::<PyBool>() {
        return Ok(Json::Bool(b.is_true()));
    }
    if v.is_instance_of::<PyInt>() {
        return Ok(match v.extract::<i64>() {
            Ok(i) => Json::Int(i),
            Err(_) => Json::Float(v.extract::<f64>()?),
        });
    }
    if let Ok(f) = v.downcast::<PyFloat>() {
        return Ok(Json::Float(f.value()));
    }
    if let Ok(s) = v.downcast::<PyString>() {
        return Ok(Json::Str(Arc::from(&*s.to_cow()?)));
    }
    if let Ok(l) = v.downcast::<PyList>() {
        return Ok(Json::List(l.iter().map(|x| py_to_json(&x)).collect::<PyResult<_>>()?));
    }
    if let Ok(t) = v.downcast::<PyTuple>() {
        return Ok(Json::List(t.iter().map(|x| py_to_json(&x)).collect::<PyResult<_>>()?));
    }
    if let Ok(d) = v.downcast::<PyDict>() {
        return Ok(Json::Dict(py_fields(d)?));
    }
    Err(PyTypeError::new_err(format!("a DAG holds JSON values only, got {}", v.get_type().name()?)))
}

fn py_fields(d: &Bound<'_, PyDict>) -> PyResult<Vec<(Arc<str>, Json)>> {
    let mut out = Vec::with_capacity(d.len());
    for (k, v) in d.iter() {
        out.push((Arc::from(&*k.downcast::<PyString>()?.to_cow()?), py_to_json(&v)?));
    }
    Ok(out)
}

/// The revision id of a DAG given as `show_dag` output (a dict).
#[pyfunction]
fn dag_rev_of_dict(py: Python<'_>, dag: &Bound<'_, PyDict>) -> PyResult<String> {
    let missing = |what: &str| PyValueError::new_err(format!("the DAG has no `{what}`"));
    let root: String = dag.get_item("rootNodeId")?.ok_or_else(|| missing("rootNodeId"))?.extract()?;
    let nodes_any = dag.get_item("DAG")?.ok_or_else(|| missing("DAG"))?;
    let nodes_dict = nodes_any.downcast::<PyDict>()?;
    let mut nodes: Vec<(String, OutNode)> = Vec::with_capacity(nodes_dict.len());
    for (id, n) in nodes_dict.iter() {
        let n = n.downcast::<PyDict>()?;
        let fields = |name: &str| -> PyResult<Vec<(Arc<str>, Json)>> {
            match n.get_item(name)? {
                Some(v) if !v.is_none() => py_fields(v.downcast::<PyDict>()?),
                _ => Ok(Vec::new()),
            }
        };
        let type_id: i64 = n.get_item("type")?.ok_or_else(|| missing("type"))?.extract()?;
        nodes.push((id.extract()?, OutNode { type_id, params: fields("params")?, deps: fields("deps")?, src: None, field_src: None }));
    }
    let registry = match dag.get_item("serializableNodes")? {
        Some(r) if !r.is_none() => registry_vec(r.downcast::<PyDict>()?)?,
        _ => Vec::new(),
    };
    let view = ckey::DagView::new(&root, nodes.iter().map(|(id, n)| (id.as_str(), n)), registry.iter().map(|(name, id)| (name.as_str(), *id)));
    ckey::rev(&view).py(py)
}

// ------------------------------------------------------------------ introspection

/// Every extern of the schema: (name, kind, ported to Rust).
#[pyfunction]
fn externs_table() -> Vec<(&'static str, &'static str, bool)> {
    gen::EXTERNS
        .iter()
        .enumerate()
        .map(|(i, e)| {
            let kind = match e.kind {
                ExternKind::Derive => "derive",
                ExternKind::Method => "method",
                ExternKind::Cast => "cast",
            };
            (e.name, kind, externs::implementation(i as ExternId).is_some())
        })
        .collect()
}

/// Extern calls since the last reset (this thread): name → (rust, python).
#[pyfunction]
fn extern_calls() -> HashMap<&'static str, (u64, u64)> {
    with_ctx(|ctx| ctx.calls.borrow().iter().map(|(x, c)| (gen::EXTERNS[*x as usize].name, *c)).collect())
}

#[pyfunction]
fn reset_extern_calls() {
    with_ctx(|ctx| ctx.calls.borrow_mut().clear());
}

/// Schema description for the Python layer: per type (name, fields, positional,
/// methods, computable, expandable).
#[pyfunction]
fn type_count() -> usize {
    foundation_core::schema::type_count()
}

/// Field names of a schema type (`model_fields` order).
#[pyfunction]
fn fields_of(name: &str) -> PyResult<Vec<(&'static str, String, bool, bool, &'static str)>> {
    let t = type_by_name(name).ok_or_else(|| PyValueError::new_err(format!("unknown Foundation type {name}")))?;
    Ok(type_info(t)
        .fields
        .iter()
        .map(|fi| {
            let base = match fi.ty.base {
                Base::Float => "float".to_string(),
                Base::Int => "int".to_string(),
                Base::Str => "str".to_string(),
                Base::Bool => "bool".to_string(),
                Base::Any => "Any".to_string(),
                Base::Node(t) => type_info(t).name.to_string(),
                Base::Union(u) => foundation_core::schema::union_info(u).name.to_string(),
                Base::Enum(e) => enum_info(e).name.to_string(),
            };
            let kind = match fi.value {
                foundation_core::schema::FieldValue::Plain => "plain",
                foundation_core::schema::FieldValue::Default { .. } => "default",
                foundation_core::schema::FieldValue::Derive { .. } => "derive",
                foundation_core::schema::FieldValue::DeriveExtern { .. } => "derive",
                foundation_core::schema::FieldValue::Expand { .. } => "expand",
            };
            (fi.name, base, fi.ty.list, fi.ty.optional, kind)
        })
        .collect())
}

#[pymodule]
fn cadbuildr_foundation_core(m: &Bound<'_, PyModule>) -> PyResult<()> {
    let py = m.py();
    m.add_class::<Node>()?;
    m.add_class::<Field>()?;
    let node_type = py.get_type::<Node>();
    let _ = NODE_TYPE.set(node_type.as_ptr() as usize);
    // Offset of the cell inside a node object, measured on a blank node.
    let probe = Py::new(py, Node { cell: NodeCell::blank(0, None, true) })?;
    let offset = (&probe.get().cell as *const NodeCell as usize) - (probe.as_ptr() as usize);
    drop(probe);
    handle::install(Hooks {
        incref,
        decref,
        cell_offset: offset,
        new_node: hook_new_node,
        list_new: hook_list_new,
        list_len: hook_list_len,
        list_get: hook_list_get,
        list_push: hook_list_push,
        node_extra: hook_node_extra,
        node_source: hook_node_source,
    });
    m.add_function(wrap_pyfunction!(register, m)?)?;
    m.add_function(wrap_pyfunction!(register_enum, m)?)?;
    m.add_function(wrap_pyfunction!(install_runtime, m)?)?;
    m.add_function(wrap_pyfunction!(invoke, m)?)?;
    m.add_function(wrap_pyfunction!(call, m)?)?;
    m.add_function(wrap_pyfunction!(compute, m)?)?;
    m.add_function(wrap_pyfunction!(expand, m)?)?;
    m.add_function(wrap_pyfunction!(_rebuild, m)?)?;
    m.add_function(wrap_pyfunction!(deep_copy_node, m)?)?;
    m.add_function(wrap_pyfunction!(raw_fields, m)?)?;
    m.add_function(wrap_pyfunction!(values_equal, m)?)?;
    m.add_function(wrap_pyfunction!(to_dag, m)?)?;
    m.add_function(wrap_pyfunction!(to_dag_raw, m)?)?;
    m.add_function(wrap_pyfunction!(dag_rev, m)?)?;
    m.add_function(wrap_pyfunction!(dag_rev_of_dict, m)?)?;
    dag_handle::register(m)?;
    m.add_function(wrap_pyfunction!(externs_table, m)?)?;
    m.add_function(wrap_pyfunction!(extern_calls, m)?)?;
    m.add_function(wrap_pyfunction!(set_construct_hook, m)?)?;
    m.add_function(wrap_pyfunction!(default_colors, m)?)?;
    m.add_function(wrap_pyfunction!(reset_extern_calls, m)?)?;
    m.add_function(wrap_pyfunction!(type_count, m)?)?;
    m.add_function(wrap_pyfunction!(fields_of, m)?)?;
    Ok(())
}

#[allow(dead_code)]
fn _unused(_: &RefCell<()>) {}
