//! The runtime behind the generated formulas: field access with lazy derived
//! values, construction, expansion and method / extern dispatch.
//!
//! Each function reproduces one piece of the Python runtime the schema was
//! written for (`gen/runtime/{computable,expandable,helpers}.py`, pydantic
//! validation, `SketchElementMixin`), including which errors each step swallows,
//! because the DAG must come out byte-identical.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::rc::Rc;

use crate::externs::{self, ExternImpl};
use crate::node::{NodeCell, NodeRef};
use crate::ops;
use crate::schema::*;
use crate::value::{HostObj, Value};

pub type R<T> = Result<T, Error>;

/// Python exception classes, as far as the runtime tells them apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorKind {
    Value,
    Attribute,
    Key,
    Type,
    Index,
    ZeroDivision,
    Overflow,
    Name,
    Recursion,
    /// Any other exception (from a host extern).
    Other,
    /// Something the Rust runtime cannot do: the caller must use the Python path.
    Unsupported,
}

#[derive(Clone)]
pub struct Error {
    pub kind: ErrorKind,
    pub msg: String,
    /// The original host exception, re-raised unchanged by the host.
    pub host: Option<HostObj>,
}

impl fmt::Debug for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}: {}", self.kind, self.msg)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.msg)
    }
}

impl std::error::Error for Error {}

impl Error {
    pub fn new(kind: ErrorKind, msg: impl Into<String>) -> Error {
        Error { kind, msg: msg.into(), host: None }
    }
    pub fn value(msg: impl Into<String>) -> Error {
        Error::new(ErrorKind::Value, msg)
    }
    pub fn attribute(msg: impl Into<String>) -> Error {
        Error::new(ErrorKind::Attribute, msg)
    }
    pub fn type_error(msg: impl Into<String>) -> Error {
        Error::new(ErrorKind::Type, msg)
    }
    pub fn unsupported(msg: impl Into<String>) -> Error {
        Error::new(ErrorKind::Unsupported, msg)
    }
    /// `except (ValueError, AttributeError)`.
    pub fn is_value_or_attribute(&self) -> bool {
        matches!(self.kind, ErrorKind::Value | ErrorKind::Attribute)
    }
    /// `except (AttributeError, ValueError, KeyError)` (`Computable.__getattribute__`).
    pub fn is_lookup(&self) -> bool {
        matches!(self.kind, ErrorKind::Value | ErrorKind::Attribute | ErrorKind::Key)
    }
    /// Re-raised as `ValueError` (keeps `Unsupported`).
    pub fn into_value(self, msg: impl FnOnce(&Error) -> String) -> Error {
        if self.kind == ErrorKind::Unsupported {
            return self;
        }
        let m = msg(&self);
        Error { kind: ErrorKind::Value, msg: m, host: None }
    }
}

pub fn value_error(msg: &str) -> Error {
    Error::value(msg)
}

pub fn name_error(name: &str) -> Error {
    Error::new(ErrorKind::Name, format!("name '{name}' is not defined"))
}

/// What the runtime needs from the program embedding it (the Python runtime in
/// `foundation-py`): node data it owns, and the externs not ported to Rust.
pub trait Host {
    /// Fill the fields of a host-backed node (`NodeCell::set_loaded`).
    fn load(&self, ctx: &Ctx, node: &NodeRef) -> R<()>;
    /// `derive extern` field computed by the host.
    fn call_derive(&self, ctx: &Ctx, ext: ExternId, this: &NodeRef, field: FieldIdx) -> R<Value>;
    /// Extern method run by the host (`args` in parameter order).
    fn call_method(&self, ctx: &Ctx, ext: ExternId, this: Option<&NodeRef>, args: &[(&'static str, Value)]) -> R<Value>;
    /// `@cast(fn: …)` run by the host.
    fn call_cast(&self, ctx: &Ctx, ext: ExternId, value: &Value) -> R<Value>;
    /// `a == b` for two host values.
    fn host_eq(&self, a: &HostObj, b: &HostObj) -> bool {
        a.ptr() == b.ptr()
    }
    /// Whether [`Host::on_construct`] wants to hear about nodes the core builds
    /// (Python: source capture is on). Checked before copying the arguments.
    fn wants_construct(&self) -> bool {
        false
    }
    /// A node the core built with `args` (field, value), after its init: the
    /// host records what its own constructor would (Python: source location).
    fn on_construct(&self, _ctx: &Ctx, _node: &NodeRef, _args: &[(FieldIdx, Value)]) -> R<()> {
        Ok(())
    }
    /// A warning the Python runtime prints (hook errors).
    fn warn(&self, msg: &str) {
        eprintln!("{msg}");
    }
    /// `getattr(node, name, None)` for an attribute outside the schema (see
    /// [`get_extra`]). Default: the node's own attribute map.
    fn get_attr(&self, _ctx: &Ctx, node: &NodeRef, name: &str) -> R<Option<Value>> {
        Ok(node.attr(name))
    }
    /// `object.__setattr__(node, name, v)` (see [`set_extra`]).
    fn set_attr(&self, _ctx: &Ctx, node: &NodeRef, name: &str, v: Value) -> R<()> {
        node.set_attr(name, v);
        Ok(())
    }
    /// `node.__dict__.pop(name, None) is not None` (see [`del_extra`]).
    fn del_attr(&self, _ctx: &Ctx, node: &NodeRef, name: &str) -> R<bool> {
        Ok(node.del_attr(name))
    }
    /// `copy.deepcopy(values, memo)` with `memo` pinning `pinned` (see [`deep_copy`]).
    fn deep_copy(&self, _ctx: &Ctx, _values: &[Value], _pinned: &[Value]) -> R<Vec<Value>> {
        Err(Error::unsupported("deep copy is not implemented without a host"))
    }
    /// A call into host code (see [`host_call`]).
    fn call(&self, ctx: &Ctx, callee: Callee<'_>, args: Vec<Value>, kwargs: Vec<(&str, Value)>) -> R<Value> {
        default_call(ctx, callee, args, kwargs)
    }
}

/// Per-extern call counts of a session: (rust, host).
pub type ExternCalls = HashMap<ExternId, (u64, u64)>;

/// One session: the nodes it created (cycles are broken when it ends), the host,
/// call counters.
pub struct Ctx {
    host: Option<Rc<dyn Host>>,
    nodes: RefCell<Vec<NodeRef>>,
    pub calls: RefCell<ExternCalls>,
}

impl Ctx {
    pub fn new(host: Option<Rc<dyn Host>>) -> Ctx {
        Ctx { host, nodes: RefCell::new(Vec::new()), calls: RefCell::new(HashMap::new()) }
    }
    pub fn host(&self) -> Option<&Rc<dyn Host>> {
        self.host.as_ref()
    }
    /// Keep `n` alive for the session and clear it at the end. With `pyobj`
    /// nodes are host objects collected by the host: nothing is tracked.
    pub fn track(&self, n: &NodeRef) {
        #[cfg(not(feature = "pyobj"))]
        self.nodes.borrow_mut().push(n.clone());
        #[cfg(feature = "pyobj")]
        let _ = n;
    }
    pub fn node_count(&self) -> usize {
        self.nodes.borrow().len()
    }
    pub fn warn(&self, msg: &str) {
        match &self.host {
            Some(h) => h.warn(msg),
            None => eprintln!("{msg}"),
        }
    }
    pub fn count(&self, x: ExternId, host: bool) {
        let mut c = self.calls.borrow_mut();
        let e = c.entry(x).or_insert((0, 0));
        if host {
            e.1 += 1
        } else {
            e.0 += 1
        }
    }
}

impl Drop for Ctx {
    fn drop(&mut self) {
        for n in self.nodes.borrow().iter() {
            n.clear();
        }
    }
}

// ------------------------------------------------------------------ fields

pub fn ensure_loaded(ctx: &Ctx, n: &NodeRef) -> R<()> {
    if !n.is_loaded() {
        #[cfg(feature = "pyobj")]
        return load_defaults(ctx, n);
        #[cfg(not(feature = "pyobj"))]
        match ctx.host() {
            Some(h) => h.load(ctx, n)?,
            None => n.mark_loaded(),
        }
    }
    Ok(())
}

/// A node made by the host's `__new__` and never initialized (a subclass whose
/// `__init__` does not call the base one): its eager defaults apply on first
/// access, as the auto-init of `Part` / `Assembly` subclasses did in Python.
pub fn load_defaults(ctx: &Ctx, n: &NodeRef) -> R<()> {
    n.mark_loaded();
    for (i, fi) in n.info().fields.iter().enumerate() {
        if let FieldValue::Default { eval, eager: true } = &fi.value {
            if n.raw(i as FieldIdx).is_none() {
                let v = eval(ctx)?;
                n.set_raw(i as FieldIdx, v);
            }
        }
    }
    Ok(())
}

/// The stored value of a field (`obj.__dict__[f]`).
pub fn raw(ctx: &Ctx, n: &NodeRef, f: FieldIdx) -> R<Value> {
    ensure_loaded(ctx, n)?;
    Ok(n.raw(f))
}

/// A field of the eval root: already read by `eval_root`.
pub fn own(ctx: &Ctx, n: &NodeRef, f: FieldIdx) -> R<Value> {
    raw(ctx, n, f)
}

/// `object.__setattr__(obj, f, v)`.
pub fn store(ctx: &Ctx, n: &NodeRef, f: FieldIdx, v: Value) -> R<()> {
    ensure_loaded(ctx, n)?;
    n.set_raw(f, v);
    Ok(())
}

/// `setattr(obj, f, v)` on a model: plain assignment, plus the scalar cast of
/// `ParameterFieldsMixin` for `*Parameter` fields.
pub fn setattr(ctx: &Ctx, n: &NodeRef, f: FieldIdx, v: Value) -> R<()> {
    let info = n.info();
    let mut v = v;
    if info.parameter_fields && matches!(v, Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_)) {
        if let Base::Node(t) = info.field(f).ty.base {
            if type_info(t).name.ends_with("Parameter") && type_info(t).cast.is_some() {
                match cast_scalar(ctx, t, &v) {
                    Ok(c) => v = c,
                    Err(e) if matches!(e.kind, ErrorKind::Type | ErrorKind::Value) => {}
                    Err(e) => return Err(e),
                }
            }
        }
    }
    store(ctx, n, f, v)
}

/// `getattr(obj, f)`: a derived field still unset is computed and cached
/// (Python `Computable.__getattribute__`; lookup errors give `None`).
pub fn getattr(ctx: &Ctx, n: &NodeRef, f: FieldIdx) -> R<Value> {
    let v = raw(ctx, n, f)?;
    if !v.is_none() {
        return Ok(v);
    }
    if !n.info().field(f).value.is_derived() || n.computing(f) {
        return Ok(Value::None);
    }
    n.set_computing(f, true);
    let r = compute(ctx, n, f);
    n.set_computing(f, false);
    match r {
        Ok(v) => {
            store(ctx, n, f, v.clone())?;
            Ok(v)
        }
        Err(e) if e.is_lookup() => Ok(Value::None),
        Err(e) => Err(e),
    }
}

/// `obj.compute(f)`: evaluate the field's derive / extern / default.
pub fn compute(ctx: &Ctx, n: &NodeRef, f: FieldIdx) -> R<Value> {
    let info = n.info();
    if !info.computable {
        return Err(Error::attribute(format!("'{}' object has no attribute 'compute'", n.class_name())));
    }
    let fi = info.field(f);
    match &fi.value {
        FieldValue::Derive { eval, .. } => eval(ctx, n),
        FieldValue::DeriveExtern { ext, .. } => call_derive_extern(ctx, *ext, n, f),
        FieldValue::Default { eval, .. } => eval(ctx),
        _ => Err(Error::value(format!(
            "Field '{}' in model {} has no valid @compute or @default metadata.",
            fi.name,
            n.class_name()
        ))),
    }
}

/// `obj.name` in an evaluated formula.
pub fn attr(ctx: &Ctx, v: &Value, name: &str) -> R<Value> {
    match v {
        Value::Node(n) => match n.info().field_index(name) {
            Some(f) => getattr(ctx, n, f),
            None => Err(Error::attribute(format!("'{}' object has no attribute '{}'", n.class_name(), name))),
        },
        _ => Err(Error::attribute(format!("'{}' object has no attribute '{}'", v.type_name(), name))),
    }
}

/// Reading every field of the eval root first, as `_eval_expr` builds its namespace.
pub fn eval_root(ctx: &Ctx, this: &NodeRef) -> R<()> {
    for f in 0..this.info().fields.len() {
        match getattr(ctx, this, f as FieldIdx) {
            Ok(_) => {}
            Err(e) if e.is_value_or_attribute() => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// `_eval_expr` re-raises any error of an evaluated formula as ValueError.
pub fn eval_scope(f: impl FnOnce() -> R<Value>) -> R<Value> {
    f().map_err(|e| e.into_value(|e| format!("Failed to evaluate expression: {}", e.msg)))
}

/// Dotted-path evaluation (`a.b.c`): unset fields are computed (defaults
/// included, not cached), lists are flattened.
pub fn path(ctx: &Ctx, this: &NodeRef, steps: &[&str]) -> R<Value> {
    let mut items = vec![Value::Node(this.clone())];
    for step in steps {
        let mut next = Vec::with_capacity(items.len());
        for it in &items {
            let n = match it {
                Value::Node(n) => n,
                other => return Err(Error::attribute(format!("'{}' object has no attribute '{}'", other.type_name(), step))),
            };
            let f = n
                .info()
                .field_index(step)
                .ok_or_else(|| Error::attribute(format!("'{}' object has no attribute '{}'", n.class_name(), step)))?;
            let mut value = getattr(ctx, n, f)?;
            if value.is_none() && n.info().computable {
                match compute(ctx, n, f) {
                    Ok(v) => value = v,
                    Err(e) if e.is_value_or_attribute() => {}
                    Err(e) => return Err(e),
                }
            }
            match value {
                Value::List(l) => next.extend(l.items()),
                v => next.push(v),
            }
        }
        items = next;
    }
    Ok(match items.len() {
        0 => Value::list(Vec::new()),
        1 => items.pop().unwrap(),
        _ => Value::list(items),
    })
}

/// `obj[i]`.
pub fn index(obj: &Value, idx: &Value) -> R<Value> {
    let i = match idx {
        Value::Int(i) => *i,
        Value::Bool(b) => *b as i64,
        other => return Err(Error::type_error(format!("indices must be integers, not {}", other.type_name()))),
    };
    match obj {
        Value::List(l) => {
            let n = l.len() as i64;
            let j = if i < 0 { i + n } else { i };
            if j < 0 || j >= n {
                return Err(Error::new(ErrorKind::Index, "list index out of range"));
            }
            Ok(l.get(j as usize).unwrap())
        }
        Value::Str(s) => {
            let chars: Vec<char> = s.chars().collect();
            let n = chars.len() as i64;
            let j = if i < 0 { i + n } else { i };
            if j < 0 || j >= n {
                return Err(Error::new(ErrorKind::Index, "string index out of range"));
            }
            Ok(Value::str(&chars[j as usize].to_string()))
        }
        other => Err(Error::type_error(format!("'{}' object is not subscriptable", other.type_name()))),
    }
}

/// `range(lo, hi)` bounds.
pub fn range(lo: &Value, hi: &Value) -> R<(i64, i64)> {
    let int = |v: &Value| match v {
        Value::Int(i) => Ok(*i),
        Value::Bool(b) => Ok(*b as i64),
        other => Err(Error::type_error(format!("'{}' object cannot be interpreted as an integer", other.type_name()))),
    };
    Ok((int(lo)?, int(hi)?))
}

pub fn method_self(this: Option<&NodeRef>) -> R<&NodeRef> {
    this.ok_or_else(|| Error::type_error("method called without an instance"))
}

// ------------------------------------------------------------------ construction

/// Validate a value for a field type (pydantic, lax mode).
pub fn validate(ctx: &Ctx, ft: &FieldType, v: Value) -> R<Value> {
    if v.is_none() {
        return if ft.optional { Ok(Value::None) } else { Err(Error::value("Input should not be None")) };
    }
    if ft.list {
        let items = match &v {
            Value::List(l) => l.items(),
            other => return Err(Error::value(format!("Input should be a valid list, got {}", other.type_name()))),
        };
        let elem = FieldType { base: ft.base, list: false, optional: ft.elem_optional, elem_optional: false };
        let mut out = Vec::with_capacity(items.len());
        for it in items {
            out.push(validate(ctx, &elem, it)?);
        }
        return Ok(Value::list(out));
    }
    let bad = |what: &str, v: &Value| Err(Error::value(format!("Input should be {what}, got {}", v.type_name())));
    match ft.base {
        Base::Any => Ok(v),
        Base::Float => match v {
            Value::Float(_) => Ok(v),
            Value::Int(i) => Ok(Value::Float(i as f64)),
            Value::Bool(b) => Ok(Value::Float(b as i64 as f64)),
            Value::Str(ref s) => match crate::builtins::parse_py_float(s) {
                Some(f) => Ok(Value::Float(f)),
                None => bad("a valid number", &v),
            },
            _ => bad("a valid number", &v),
        },
        Base::Int => match v {
            Value::Int(_) => Ok(v),
            Value::Bool(b) => Ok(Value::Int(b as i64)),
            Value::Float(f) if f.is_finite() && f.fract() == 0.0 && f.abs() < 9.2e18 => Ok(Value::Int(f as i64)),
            Value::Str(ref s) => match s.trim().parse::<i64>() {
                Ok(i) => Ok(Value::Int(i)),
                Err(_) => bad("a valid integer", &v),
            },
            _ => bad("a valid integer", &v),
        },
        Base::Str => match v {
            Value::Str(_) | Value::Enum(..) => Ok(v),
            _ => bad("a valid string", &v),
        },
        Base::Bool => match v {
            Value::Bool(_) => Ok(v),
            Value::Int(0) => Ok(Value::Bool(false)),
            Value::Int(1) => Ok(Value::Bool(true)),
            Value::Float(f) if f == 0.0 || f == 1.0 => Ok(Value::Bool(f == 1.0)),
            Value::Str(ref s) => match s.to_ascii_lowercase().as_str() {
                "0" | "off" | "f" | "false" | "n" | "no" => Ok(Value::Bool(false)),
                "1" | "on" | "t" | "true" | "y" | "yes" => Ok(Value::Bool(true)),
                _ => bad("a valid boolean", &v),
            },
            _ => bad("a valid boolean", &v),
        },
        Base::Enum(e) => match v {
            Value::Enum(e2, _) if e2 == e => Ok(v),
            Value::Enum(_, _) | Value::Str(_) => {
                let text = match &v {
                    Value::Enum(e2, i) => Value::enum_text(*e2, *i).to_string(),
                    Value::Str(s) => s.to_string(),
                    _ => unreachable!(),
                };
                match enum_info(e).values.iter().position(|x| *x == text) {
                    Some(i) => Ok(Value::Enum(e, i as u16)),
                    None => bad(&format!("a member of {}", enum_info(e).name), &v),
                }
            }
            _ => bad(&format!("a member of {}", enum_info(e).name), &v),
        },
        Base::Node(_) | Base::Union(_) => match &v {
            Value::Node(n) if node_fits(ft.base, n.ty) => Ok(v),
            // `@cast(fn: …)` validators also see model instances of other types.
            Value::Node(_) if matches!(ft.base, Base::Node(t) if matches!(type_info(t).cast.as_ref().map(|c| &c.kind), Some(CastKind::Extern(_)))) => {
                let Base::Node(t) = ft.base else { unreachable!() };
                cast_scalar(ctx, t, &v)
            }
            Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) if matches!(ft.base, Base::Node(t) if type_info(t).cast.is_some()) => {
                let Base::Node(t) = ft.base else { unreachable!() };
                cast_scalar(ctx, t, &v)
            }
            _ => {
                let want = match ft.base {
                    Base::Node(t) => type_info(t).name,
                    Base::Union(u) => union_info(u).name,
                    _ => unreachable!(),
                };
                // The common trap: a coordinate tuple where a sketch Point is expected.
                let hint = if want == "Point" && matches!(v, Value::List(_)) { " (build one with Point(sketch, x, y))" } else { "" };
                bad(&format!("a {want} instance{hint}"), &v)
            }
        },
    }
}

/// The `@cast` model validator: a scalar becomes `T(<field>=cast(v))`.
pub fn cast_scalar(ctx: &Ctx, t: TypeId, v: &Value) -> R<Value> {
    let _off = Recording::set(false);
    let info = type_info(t);
    let cast = info.cast.as_ref().ok_or_else(|| Error::type_error(format!("{}: no cast info available", info.name)))?;
    let field = info.field(cast.field);
    let casted = match &cast.kind {
        CastKind::Generic => {
            let r = match field.ty.base {
                Base::Str => crate::builtins::py_str(v),
                Base::Int => crate::builtins::int(&[v.clone()]),
                Base::Bool => Ok(Value::Bool(ops::truthy(v)?)),
                _ => crate::builtins::float(&[v.clone()]),
            };
            r.map_err(|_| Error::type_error(format!("{}: cannot cast {:?}", info.name, v)))?
        }
        CastKind::Expr(f) => f(ctx, v).map_err(|_| Error::type_error(format!("{}: cannot cast {:?}", info.name, v)))?,
        CastKind::Extern(x) => match call_cast_extern(ctx, *x, v) {
            Ok(r) => r,
            Err(e) if e.kind == ErrorKind::Unsupported => return Err(e),
            // Not registered: the value is wrapped as text.
            Err(_) => crate::builtins::py_str(v)?,
        },
    };
    match casted {
        // A cast fn may return the constructor kwargs.
        Value::Dict(d) => {
            let mut args = Vec::new();
            for (k, v) in d.iter() {
                let f = info.field_index(k).ok_or_else(|| Error::value(format!("{}: unknown field {k}", info.name)))?;
                args.push((f, v.clone()));
            }
            construct(ctx, t, args)
        }
        casted => construct(ctx, t, vec![(cast.field, casted)]),
    }
}

thread_local! {
    /// Whether the host hears about the nodes the core builds
    /// ([`Host::on_construct`]). Off while a scalar is cast into its parameter
    /// node (`3` → `FloatParameter(value=3)`): Python never recorded those.
    static RECORDING: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
}

/// Sets [`RECORDING`] for its lifetime and restores the previous value.
pub struct Recording(bool);

impl Recording {
    pub fn set(on: bool) -> Recording {
        Recording(RECORDING.with(|r| r.replace(on)))
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        RECORDING.with(|r| r.set(self.0));
    }
}

/// `T(field=value, …)`: validate the arguments, apply eager defaults, then run
/// the post-init of the type's mixins (sketch elements register in their sketch).
pub fn construct(ctx: &Ctx, ty: TypeId, args: Vec<(FieldIdx, Value)>) -> R<Value> {
    let info = type_info(ty);
    let mut given: Vec<Option<Value>> = vec![None; info.fields.len()];
    for (f, v) in args {
        given[f as usize] = Some(v);
    }
    check_sketch_arg(info, &given)?;
    let host = ctx.host().filter(|h| h.wants_construct() && RECORDING.with(|r| r.get())).cloned();
    let recorded: Option<Vec<(FieldIdx, Value)>> = host.as_ref().map(|_| {
        given.iter().enumerate().filter_map(|(i, v)| v.clone().map(|v| (i as FieldIdx, v))).collect()
    });
    let node = NodeCell::new(ty);
    ctx.track(&node);
    init_fields(ctx, &node, given)?;
    post_init(ctx, &node)?;
    if let (Some(h), Some(a)) = (host, recorded) {
        h.on_construct(ctx, &node, &a)?;
    }
    Ok(Value::Node(node))
}

/// `__init__` of an existing node (the host's constructor): the same as
/// [`construct`] on a node the host already allocated.
pub fn init(ctx: &Ctx, node: &NodeRef, given: Vec<Option<Value>>) -> R<()> {
    check_sketch_arg(node.info(), &given)?;
    init_fields(ctx, node, given)?;
    post_init(ctx, node)
}

/// A sketch element given a Plane where its Sketch goes (a common slip).
fn check_sketch_arg(info: &TypeInfo, given: &[Option<Value>]) -> R<()> {
    if info.sketch_element {
        if let Some(sf) = info.field_index("sketch") {
            if let Some(Value::Node(p)) = &given[sf as usize] {
                if p.info().name == "Plane" {
                    let rest: Vec<&str> = info.fields.iter().map(|f| f.name).filter(|f| *f != "sketch").collect();
                    return Err(Error::type_error(format!(
                        "{} needs a Sketch, not a Plane: use `{}(Sketch(plane), {})`",
                        info.name,
                        info.name,
                        rest.join(", ")
                    )));
                }
            }
        }
    }
    Ok(())
}

/// Validate the given values (pydantic, lax mode) and fill the other fields
/// with their eager defaults; every field is written (a re-run `__init__`
/// resets the node, as pydantic does).
fn init_fields(ctx: &Ctx, node: &NodeRef, mut given: Vec<Option<Value>>) -> R<()> {
    let info = node.info();
    let mut errors = Vec::new();
    let mut fields = Vec::with_capacity(info.fields.len());
    for (i, fi) in info.fields.iter().enumerate() {
        let v = match given[i].take() {
            Some(v) => match validate(ctx, &fi.ty, v) {
                Ok(v) => v,
                Err(e) if e.kind == ErrorKind::Value => {
                    errors.push(format!("{}: {}", fi.name, e.msg));
                    Value::None
                }
                Err(e) => return Err(e),
            },
            None => match &fi.value {
                FieldValue::Default { eval, eager: true } => eval(ctx)?,
                _ if fi.ty.optional || !matches!(fi.value, FieldValue::Plain) => Value::None,
                _ => {
                    errors.push(format!("{}: Field required", fi.name));
                    Value::None
                }
            },
        };
        fields.push(v);
    }
    if !errors.is_empty() {
        return Err(Error::value(format!("{} validation error(s) for {}\n{}", errors.len(), info.name, errors.join("\n"))));
    }
    node.set_loaded(fields, None);
    Ok(())
}

/// `SketchElementMixin.model_post_init`: `sketch.add_element(self)`.
pub fn post_init(ctx: &Ctx, node: &NodeRef) -> R<()> {
    let info = node.info();
    if !info.sketch_element {
        return Ok(());
    }
    let Some(sf) = info.field_index("sketch") else { return Ok(()) };
    let sketch = match getattr(ctx, node, sf) {
        Ok(v) => v,
        Err(e) if e.kind == ErrorKind::Attribute => Value::None,
        Err(e) => return Err(e),
    };
    if let Value::Node(s) = &sketch {
        if s.info().method("add_element").is_some() {
            call_method(ctx, &sketch, "add_element", vec![("element", Value::Node(node.clone()))])?;
        }
    }
    Ok(())
}

/// An `@expand` placeholder `$field` (`_default_expand`).
pub fn placeholder(ctx: &Ctx, this: &NodeRef, f: FieldIdx) -> R<Value> {
    let name = this.info().field(f).name;
    let mut v = match getattr(ctx, this, f) {
        Ok(v) => v,
        Err(e) if e.kind == ErrorKind::Attribute => Value::None,
        Err(e) => return Err(e),
    };
    if v.is_none() && this.info().computable {
        v = compute(ctx, this, f).map_err(|e| {
            if e.is_value_or_attribute() {
                Error::value(format!("Failed to compute placeholder '${name}' on {}: {}", this.class_name(), e.msg))
            } else {
                e
            }
        })?;
    }
    if v.is_none() {
        return Err(Error::value(format!("Placeholder '${name}' (field '{name}') not found on {}", this.class_name())));
    }
    Ok(v)
}

/// Build an expansion target (`_build_model`): construct, then compute its
/// derived fields in order.
pub fn build(ctx: &Ctx, ty: TypeId, args: Vec<(FieldIdx, Value)>) -> R<Value> {
    let info = type_info(ty);
    let v = construct(ctx, ty, args).map_err(|e| e.into_value(|e| format!("@expand could not build {}: {}", info.name, e.msg)))?;
    let n = v.as_node().unwrap().clone();
    for (i, fi) in info.fields.iter().enumerate() {
        let f = i as FieldIdx;
        let cur = match getattr(ctx, &n, f) {
            Ok(v) => v,
            Err(e) if e.kind == ErrorKind::Attribute => Value::None,
            Err(e) => return Err(e),
        };
        if cur.is_none() && fi.value.is_derived() {
            let c = compute(ctx, &n, f)
                .map_err(|e| e.into_value(|_| format!("Failed to compute field '{}' for {}.", fi.name, info.name)))?;
            setattr(ctx, &n, f, c)?;
        }
    }
    Ok(v)
}

/// `obj.expand()`.
pub fn expand_value(ctx: &Ctx, v: &Value) -> R<Value> {
    match v {
        Value::Node(n) => expand(ctx, n),
        other => Err(Error::attribute(format!("'{}' object has no attribute 'expand'", other.type_name()))),
    }
}

pub fn expand(ctx: &Ctx, n: &NodeRef) -> R<Value> {
    let info = n.info();
    let Some(fi) = info.expand else {
        return Err(Error::attribute(format!("'{}' object has no attribute 'expand'", n.class_name())));
    };
    match &info.field(fi).value {
        FieldValue::Expand { build, .. } => build(ctx, n),
        _ => unreachable!("expand field without expansion"),
    }
}

// ------------------------------------------------------------------ methods and externs

fn bind(m: &'static MethodInfo, args: Vec<(&'static str, Value)>) -> R<Vec<Value>> {
    let mut out: Vec<Option<Value>> = vec![None; m.params.len()];
    for (name, v) in args {
        let i = m.params.iter().position(|p| p.name == name).ok_or_else(|| {
            Error::type_error(format!("{}() got an unexpected keyword argument '{}'", m.name, name))
        })?;
        out[i] = Some(v);
    }
    out.into_iter()
        .enumerate()
        .map(|(i, v)| match v {
            Some(v) => Ok(v),
            None => match m.params[i].default {
                Some(d) => Ok(d()),
                None if m.params[i].ty.optional => Ok(Value::None),
                None => Err(Error::type_error(format!("{}() missing required argument '{}'", m.name, m.params[i].name))),
            },
        })
        .collect()
}

fn run_method(ctx: &Ctx, m: &'static MethodInfo, this: Option<&NodeRef>, args: Vec<(&'static str, Value)>) -> R<Value> {
    let args = bind(m, args)?;
    match &m.body {
        MethodBody::Expr(f) => f(ctx, this, &args),
        MethodBody::Extern(x) => call_method_extern(ctx, *x, m, this, &args),
    }
}

/// `obj.name(**args)` (dispatch on the object's type).
pub fn call_method(ctx: &Ctx, recv: &Value, name: &str, args: Vec<(&'static str, Value)>) -> R<Value> {
    let n = match recv {
        Value::Node(n) => n,
        other => return Err(Error::attribute(format!("'{}' object has no attribute '{}'", other.type_name(), name))),
    };
    let m = n
        .info()
        .method(name)
        .ok_or_else(|| Error::attribute(format!("'{}' object has no attribute '{}'", n.class_name(), name)))?;
    run_method(ctx, m, if m.is_static { None } else { Some(n) }, args)
}

/// `Type.name(**args)`.
pub fn call_static(ctx: &Ctx, ty: TypeId, name: &str, args: Vec<(&'static str, Value)>) -> R<Value> {
    let m = type_info(ty)
        .method(name)
        .ok_or_else(|| Error::attribute(format!("type object '{}' has no attribute '{}'", type_info(ty).name, name)))?;
    run_method(ctx, m, None, args)
}

pub fn call_derive_extern(ctx: &Ctx, x: ExternId, n: &NodeRef, f: FieldIdx) -> R<Value> {
    if let Some(ExternImpl::Derive(fun)) = externs::implementation(x) {
        ctx.count(x, false);
        return fun(ctx, n, f);
    }
    match ctx.host() {
        Some(h) => {
            ctx.count(x, true);
            h.call_derive(ctx, x, n, f)
        }
        None => Err(Error::value(format!("Compute function '{}' not registered.", extern_info(x).name))),
    }
}

pub fn call_method_extern(ctx: &Ctx, x: ExternId, m: &'static MethodInfo, this: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    match externs::implementation(x) {
        Some(ExternImpl::Method(fun)) => {
            ctx.count(x, false);
            return fun(ctx, this, args);
        }
        Some(ExternImpl::MethodNamed(fun)) => {
            ctx.count(x, false);
            let named: Vec<(&str, Value)> = m.params.iter().map(|p| p.name).zip(args.iter().cloned()).collect();
            return fun(ctx, this, &named);
        }
        _ => {}
    }
    match ctx.host() {
        Some(h) => {
            ctx.count(x, true);
            let named: Vec<(&'static str, Value)> = m.params.iter().map(|p| p.name).zip(args.iter().cloned()).collect();
            h.call_method(ctx, x, this, &named)
        }
        None => Err(Error::value(format!("Method fn '{}' not registered", extern_info(x).name))),
    }
}

pub fn call_cast_extern(ctx: &Ctx, x: ExternId, v: &Value) -> R<Value> {
    let _off = Recording::set(false);
    if let Some(ExternImpl::Cast(fun)) = externs::implementation(x) {
        ctx.count(x, false);
        return fun(ctx, v);
    }
    match ctx.host() {
        Some(h) => {
            ctx.count(x, true);
            h.call_cast(ctx, x, v)
        }
        None => Err(Error::value(format!("Cast fn '{}' not registered", extern_info(x).name))),
    }
}

// ------------------------------------------------------------------ host attributes and calls
//
// Hand-written externs keep state outside the schema fields: instance
// attributes (`object.__setattr__(x, "_placed_in", a)` in Python), host
// containers held in them (a `set` of names, a `dict` by DOF), user methods
// that a subclass may override, `copy.deepcopy`. With the Python host these
// all go to the very Python objects, so Python code reading the same
// attributes keeps working; without a host they live in the node
// (`NodeState::attrs`) and in Rust containers.

/// Whom [`host_call`] calls.
#[derive(Clone, Copy)]
pub enum Callee<'a> {
    /// `recv.name(*args, **kwargs)`: dispatched by the host, so a method a
    /// user subclass overrides (or a monkeypatched one) runs.
    Method(&'a Value, &'a str),
    /// `module.name(*args, **kwargs)` (`builtins.float`, an exception class…).
    Global(&'a str, &'a str),
    /// `type(v)(*args, **kwargs)`: a new instance of `v`'s exact class.
    TypeOf(&'a Value),
}

/// `getattr(node, name, None)` of a non-field attribute: `Ok(None)` when absent.
pub fn get_extra(ctx: &Ctx, node: &NodeRef, name: &str) -> R<Option<Value>> {
    match ctx.host() {
        Some(h) => h.get_attr(ctx, node, name),
        None => Ok(node.attr(name)),
    }
}

/// `object.__setattr__(node, name, v)` of a non-field attribute.
pub fn set_extra(ctx: &Ctx, node: &NodeRef, name: &str, v: Value) -> R<()> {
    match ctx.host() {
        Some(h) => h.set_attr(ctx, node, name, v),
        None => {
            node.set_attr(name, v);
            Ok(())
        }
    }
}

/// `node.__dict__.pop(name, None)`; true when it was set.
pub fn del_extra(ctx: &Ctx, node: &NodeRef, name: &str) -> R<bool> {
    match ctx.host() {
        Some(h) => h.del_attr(ctx, node, name),
        None => Ok(node.del_attr(name)),
    }
}

/// [`get_extra`] on any value (`getattr(x, name, None)`): non-nodes have none.
pub fn get_extra_of(ctx: &Ctx, v: &Value, name: &str) -> R<Option<Value>> {
    match v {
        Value::Node(n) => get_extra(ctx, n, name),
        _ => Ok(None),
    }
}

/// `copy.deepcopy(values, memo)` where `memo` maps each pinned object to
/// itself (shared, not copied). Host-implemented (user subclasses copy as
/// Python copies them); without a host: `Unsupported`.
pub fn deep_copy(ctx: &Ctx, values: &[Value], pinned: &[Value]) -> R<Vec<Value>> {
    match ctx.host() {
        Some(h) => h.deep_copy(ctx, values, pinned),
        None => Err(Error::unsupported("deep copy is not implemented without a host")),
    }
}

/// A call into host code. Without a host only `Method` on a node works (the
/// schema method of that name).
pub fn host_call(ctx: &Ctx, callee: Callee<'_>, args: Vec<Value>, kwargs: Vec<(&str, Value)>) -> R<Value> {
    match ctx.host() {
        Some(h) => h.call(ctx, callee, args, kwargs),
        None => default_call(ctx, callee, args, kwargs),
    }
}

/// [`host_call`] without a host: `node.method(...)` runs the schema method.
pub fn default_call(ctx: &Ctx, callee: Callee<'_>, args: Vec<Value>, kwargs: Vec<(&str, Value)>) -> R<Value> {
    match callee {
        Callee::Method(Value::Node(n), name) => call_method_dyn(ctx, n, name, args, kwargs),
        Callee::Method(v, name) => Err(Error::attribute(format!("'{}' object has no attribute '{}'", v.type_name(), name))),
        Callee::Global(m, f) => Err(Error::unsupported(format!("{m}.{f}: no host"))),
        Callee::TypeOf(v) => match v {
            Value::Node(n) => {
                let info = n.info();
                let mut given = Vec::new();
                for (k, x) in kwargs {
                    let f = info
                        .field_index(k)
                        .ok_or_else(|| Error::type_error(format!("{}: unexpected keyword argument '{k}'", info.name)))?;
                    given.push((f, x));
                }
                if !args.is_empty() {
                    return Err(Error::unsupported("positional constructor arguments without a host"));
                }
                construct(ctx, n.ty, given)
            }
            other => Err(Error::unsupported(format!("type({})(...) without a host", other.type_name()))),
        },
    }
}

/// `node.name(*args, **kwargs)` for a schema method, names given at run time.
pub fn call_method_dyn(ctx: &Ctx, n: &NodeRef, name: &str, args: Vec<Value>, kwargs: Vec<(&str, Value)>) -> R<Value> {
    let m = n
        .info()
        .method(name)
        .ok_or_else(|| Error::attribute(format!("'{}' object has no attribute '{}'", n.class_name(), name)))?;
    let this = if m.is_static { None } else { Some(n) };
    let mut named: Vec<(&str, Value)> = Vec::new();
    for (i, a) in args.into_iter().enumerate() {
        let p = m
            .params
            .get(i)
            .ok_or_else(|| Error::type_error(format!("{}() takes {} positional arguments", m.name, m.params.len())))?;
        named.push((p.name, a));
    }
    named.extend(kwargs);
    if let MethodBody::Extern(x) = &m.body {
        if let Some(ExternImpl::MethodNamed(fun)) = externs::implementation(*x) {
            ctx.count(*x, false);
            return fun(ctx, this, &named);
        }
    }
    let mut stat: Vec<(&'static str, Value)> = Vec::new();
    for (k, v) in named {
        let p = m.params.iter().find(|p| p.name == k).ok_or_else(|| {
            Error::type_error(format!("{}() got an unexpected keyword argument '{}'", m.name, k))
        })?;
        stat.push((p.name, v));
    }
    run_method(ctx, m, this, stat)
}

/// An exception of a host class (`LoopClosureError`): raised as that class
/// with the host, as `kind` without one.
pub fn host_error(ctx: &Ctx, module: &str, class: &str, kind: ErrorKind, msg: String) -> Error {
    if ctx.host().is_some() {
        if let Ok(Value::Host(h)) = host_call(ctx, Callee::Global(module, class), vec![Value::str(&msg)], vec![]) {
            return Error { kind, msg, host: Some(h) };
        }
    }
    Error::new(kind, msg)
}

/// Remove the items of a host list not kept (`lst[:] = [x for x in lst if keep(x)]`).
pub fn list_retain(ctx: &Ctx, l: &crate::value::List, keep: impl Fn(&Value) -> bool) -> R<()> {
    let items = l.items();
    #[cfg(feature = "pyobj")]
    host_call(ctx, Callee::Method(&Value::List(l.clone()), "clear"), vec![], vec![])?;
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        l.0.write().unwrap().clear();
    }
    for it in items {
        if keep(&it) {
            l.push(it);
        }
    }
    Ok(())
}

// A `set` of names and a `dict` by name, held in node attributes: host
// objects with the Python host, Rust containers without one.

#[cfg(not(feature = "pyobj"))]
type RustSet = std::sync::RwLock<Vec<std::sync::Arc<str>>>;
#[cfg(not(feature = "pyobj"))]
type RustMap = std::sync::RwLock<Vec<(std::sync::Arc<str>, Value)>>;

#[cfg(not(feature = "pyobj"))]
fn rust_set(v: &Value) -> R<&RustSet> {
    match v {
        Value::Host(h) => h.0.downcast_ref::<RustSet>().ok_or_else(|| Error::type_error("not a set")),
        _ => Err(Error::type_error("not a set")),
    }
}

#[cfg(not(feature = "pyobj"))]
fn rust_map(v: &Value) -> R<&RustMap> {
    match v {
        Value::Host(h) => h.0.downcast_ref::<RustMap>().ok_or_else(|| Error::type_error("not a dict")),
        _ => Err(Error::type_error("not a dict")),
    }
}

/// `set()`.
pub fn set_new(ctx: &Ctx) -> R<Value> {
    #[cfg(feature = "pyobj")]
    return host_call(ctx, Callee::Global("builtins", "set"), vec![], vec![]);
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        Ok(Value::Host(HostObj(std::sync::Arc::new(RustSet::default()))))
    }
}

/// `s.add(item)`.
pub fn set_add(ctx: &Ctx, s: &Value, item: &str) -> R<()> {
    #[cfg(feature = "pyobj")]
    return host_call(ctx, Callee::Method(s, "add"), vec![Value::str(item)], vec![]).map(|_| ());
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        let mut w = rust_set(s)?.write().unwrap();
        if !w.iter().any(|x| &**x == item) {
            w.push(std::sync::Arc::from(item));
        }
        Ok(())
    }
}

/// `item in s`.
pub fn set_has(ctx: &Ctx, s: &Value, item: &Value) -> R<bool> {
    #[cfg(feature = "pyobj")]
    return ops::truthy(&host_call(ctx, Callee::Method(s, "__contains__"), vec![item.clone()], vec![])?);
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        let Value::Str(item) = item else { return Ok(false) };
        Ok(rust_set(s)?.read().unwrap().iter().any(|x| x == item))
    }
}

/// `list(s)` (iteration order of the set).
pub fn set_items(ctx: &Ctx, s: &Value) -> R<Vec<Value>> {
    #[cfg(feature = "pyobj")]
    return match host_call(ctx, Callee::Global("builtins", "list"), vec![s.clone()], vec![])? {
        Value::List(l) => Ok(l.items()),
        _ => Err(Error::type_error("list() did not return a list")),
    };
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        Ok(rust_set(s)?.read().unwrap().iter().map(|x| Value::Str(x.clone())).collect())
    }
}

/// `s.update(other)` for another set.
pub fn set_update(ctx: &Ctx, s: &Value, other: &Value) -> R<()> {
    #[cfg(feature = "pyobj")]
    return host_call(ctx, Callee::Method(s, "update"), vec![other.clone()], vec![]).map(|_| ());
    #[cfg(not(feature = "pyobj"))]
    {
        for it in set_items(ctx, other)? {
            if let Value::Str(x) = it {
                set_add(ctx, s, &x)?;
            }
        }
        Ok(())
    }
}

/// `{}`.
pub fn map_new(ctx: &Ctx) -> R<Value> {
    #[cfg(feature = "pyobj")]
    return host_call(ctx, Callee::Global("builtins", "dict"), vec![], vec![]);
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        Ok(Value::Host(HostObj(std::sync::Arc::new(RustMap::default()))))
    }
}

/// `m.get(key)` (values are never None).
pub fn map_get(ctx: &Ctx, m: &Value, key: &str) -> R<Option<Value>> {
    #[cfg(feature = "pyobj")]
    return host_call(ctx, Callee::Method(m, "get"), vec![Value::str(key)], vec![]).map(|v| if v.is_none() { None } else { Some(v) });
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        Ok(rust_map(m)?.read().unwrap().iter().find(|(k, _)| &**k == key).map(|(_, v)| v.clone()))
    }
}

/// `m[key] = v`.
pub fn map_set(ctx: &Ctx, m: &Value, key: &str, v: Value) -> R<()> {
    #[cfg(feature = "pyobj")]
    return host_call(ctx, Callee::Method(m, "__setitem__"), vec![Value::str(key), v], vec![]).map(|_| ());
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        let mut w = rust_map(m)?.write().unwrap();
        match w.iter_mut().find(|(k, _)| &**k == key) {
            Some(e) => e.1 = v,
            None => w.push((std::sync::Arc::from(key), v)),
        }
        Ok(())
    }
}

/// `del m[key]`.
pub fn map_del(ctx: &Ctx, m: &Value, key: &str) -> R<()> {
    #[cfg(feature = "pyobj")]
    return host_call(ctx, Callee::Method(m, "__delitem__"), vec![Value::str(key)], vec![]).map(|_| ());
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        let mut w = rust_map(m)?.write().unwrap();
        let before = w.len();
        w.retain(|(k, _)| &**k != key);
        if w.len() == before {
            return Err(Error::new(ErrorKind::Key, format!("'{key}'")));
        }
        Ok(())
    }
}
