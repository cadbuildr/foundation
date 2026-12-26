//! Assembly / joint / anchor / interface / pattern methods: a port of
//! `compute_functions.py` (anchors, joints, relations, connections,
//! `_convert_component_to_root`), `assembly_patterns.py`, `placement.py` and
//! the `math_utils.py` transform helpers they use.
//!
//! The Python implementation keeps state in instance attributes outside the
//! schema (`_placed_in`, `_anchor_owner`, `_derived_anchor_names`, …); they are
//! read and written here with [`rt::get_extra`] / [`rt::set_extra`] under the
//! very same names and with the same kinds of values (a host `set` of names, a
//! host `dict` by DOF, Python lists), so Python code still reading them
//! (`interference.py`, `interfaces/connect.py`, the Python twins of these
//! functions) keeps working. Calls the Python code makes through a method
//! (`assembly.add_component(...)`, `owner.add_operations(...)`) go through
//! [`rt::host_call`], so a user override or a monkeypatched wrapper still runs.
//!
//! Floating point: same operations in the same order; `x ** 2` is libm `pow`
//! (it differs from `x * x` for some inputs), `sum()` of floats is CPython's
//! compensated sum, `math.hypot` the port in `geometry.rs`, `np.linalg.norm`
//! of a 3-vector `sqrt(x*x + y*y + z*z)`.

use std::collections::HashSet;
use std::f64::consts::PI;

use super::frames::rotation_matrix_to_quaternion;
use super::geometry::hypot;
use super::ExternImpl;
use crate::builtins;
use crate::gen::{fld, ty};
use crate::node::NodeRef;
use crate::ops;
use crate::rt::{self, Callee, Ctx, Error, ErrorKind, R};
use crate::schema::TypeId;
use crate::value::{List, Value};

/// The Rust ports in this file, by schema name.
pub fn ported(name: &str) -> Option<ExternImpl> {
    use ExternImpl::*;
    Some(match name {
        "add_component_method" => MethodNamed(add_component_method),
        "add_connection_method" => MethodNamed(add_connection_method),
        "add_joint_method" => MethodNamed(add_joint_method),
        "add_anchor_method" => MethodNamed(add_anchor_method),
        "get_anchor_method" => MethodNamed(get_anchor_method),
        "anchor_flipped_method" => MethodNamed(anchor_flipped_method),
        "anchor_offset_method" => MethodNamed(anchor_offset_method),
        "anchor_rotated_method" => MethodNamed(anchor_rotated_method),
        "anchor_from_plane" => MethodNamed(anchor_from_plane),
        "ground_method" => MethodNamed(ground_method),
        "joint_set_value_method" => MethodNamed(joint_set_value_method),
        "joint_resolve_method" => MethodNamed(joint_resolve_method),
        "assembly_resolve_method" => MethodNamed(assembly_resolve_method),
        "add_relation_method" => MethodNamed(add_relation_method),
        "constrain_method" => MethodNamed(constrain_method),
        "interface_add_constraint_method" => MethodNamed(interface_add_constraint_method),
        "interface_apply_method" => MethodNamed(interface_apply_method),
        "interface_clip_method" => MethodNamed(interface_clip_method),
        "interface_grid_offset_method" => MethodNamed(interface_grid_offset_method),
        "interface_place_method" => MethodNamed(interface_place_method),
        "assembly_linear_pattern_method" => MethodNamed(assembly_linear_pattern_method),
        "assembly_polar_pattern_method" => MethodNamed(assembly_polar_pattern_method),
        "assembly_replicate_method" => MethodNamed(assembly_replicate_method),
        _ => return None,
    })
}

type Args<'a> = [(&'a str, Value)];
type V3 = [f64; 3];
type Q = [f64; 4];
type Tf = (V3, Q);

const IDQ: Q = [1.0, 0.0, 0.0, 0.0];
const IDENTITY_TF: Tf = ([0.0, 0.0, 0.0], IDQ);

// Transient attribute names (compute_functions.py / math_utils.py).
const ANCHOR_OWNER: &str = "_anchor_owner";
const DERIVED_NAMES: &str = "_derived_anchor_names";
const NAMESPACE_ROOT: &str = "_anchor_namespace_root";
const RESERVED_IN: &str = "_anchor_name_reserved_in";
const MERGED_NAMESPACES: &str = "_merged_anchor_namespaces";
const PLACED_IN: &str = "_placed_in";
const JOINT_ASSEMBLY: &str = "_joint_assembly";
const JOINT_CHILD_ROOT: &str = "_joint_child_root";
const APPLIED_CONNECTIONS: &str = "_applied_connections";
const ROOT_FRAMES: &str = "_root_frames";
const FOREIGN_JOINTS: &str = "_foreign_joints";
const DRIVES: &str = "_drives_relations";
const DRIVEN_BY: &str = "_driven_by_relation";
const SOURCE_COMPONENT: &str = "_source_component";
const AUTO_SLUG: &str = "_foundation_auto_slug";
const LIBRARY_REF: &str = "_library_ref";
const MATERIAL: &str = "_material";
const FRAME_ALIASES: &str = "_frame_aliases";
#[cfg(feature = "pyobj")]
const DAG_SOURCE: &str = "_dag_source";

/// `placement.DEFAULT_POS_TOL` / `DEFAULT_ANGLE_TOL_DEG`.
const DEFAULT_POS_TOL: f64 = 0.05;
const DEFAULT_ANGLE_TOL_DEG: f64 = 0.1;

// ------------------------------------------------------------------ value helpers

/// A keyword argument (`None` when not passed).
fn arg(a: &Args, name: &str) -> Value {
    a.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone()).unwrap_or(Value::None)
}

/// A keyword argument with its Python default when not passed.
fn arg_or(a: &Args, name: &str, default: Value) -> Value {
    a.iter().find(|(k, _)| *k == name).map(|(_, v)| v.clone()).unwrap_or(default)
}

/// `a is b`.
fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::None, Value::None) => true,
        (Value::Node(x), Value::Node(y)) => x.ptr() == y.ptr(),
        (Value::List(x), Value::List(y)) => x.ptr() == y.ptr(),
        (Value::Host(x), Value::Host(y)) => x.ptr() == y.ptr(),
        _ => false,
    }
}

/// `id(v)` of an object.
fn vid(v: &Value) -> usize {
    match v {
        Value::Node(n) => n.ptr(),
        Value::List(l) => l.ptr(),
        Value::Host(h) => h.ptr(),
        _ => 0,
    }
}

fn node_v(n: &NodeRef) -> Value {
    Value::Node(n.clone())
}

fn is_ty(v: &Value, t: TypeId) -> bool {
    matches!(v, Value::Node(n) if n.ty == t)
}

/// `obj.name` (schema field).
fn get(ctx: &Ctx, v: &Value, name: &str) -> R<Value> {
    rt::attr(ctx, v, name)
}

/// `obj.name.value`.
fn val(ctx: &Ctx, v: &Value, name: &str) -> R<Value> {
    get(ctx, &get(ctx, v, name)?, "value")
}

/// `obj.name = v` (schema field, through the field descriptor).
fn put(ctx: &Ctx, obj: &Value, name: &str, v: Value) -> R<()> {
    match obj {
        Value::Node(n) => match n.info().field_index(name) {
            Some(f) => rt::setattr(ctx, n, f, v),
            None => Err(Error::attribute(format!("'{}' object has no attribute '{}'", n.class_name(), name))),
        },
        other => Err(Error::attribute(format!("'{}' object has no attribute '{}'", other.type_name(), name))),
    }
}

/// `getattr(obj, name, None)` of a transient attribute.
fn extra(ctx: &Ctx, v: &Value, name: &str) -> R<Value> {
    Ok(rt::get_extra_of(ctx, v, name)?.unwrap_or(Value::None))
}

/// `object.__setattr__(obj, name, v)`.
fn set_extra(ctx: &Ctx, obj: &Value, name: &str, v: Value) -> R<()> {
    match obj {
        Value::Node(n) => rt::set_extra(ctx, n, name, v),
        other => Err(Error::attribute(format!("'{}' object has no attribute '{}'", other.type_name(), name))),
    }
}

/// A list field / attribute value as a list.
fn list_of(v: &Value) -> R<List> {
    match v {
        Value::List(l) => Ok(l.clone()),
        other => Err(Error::type_error(format!("'{}' object is not iterable", other.type_name()))),
    }
}

/// `for x in v` items.
fn iterate(ctx: &Ctx, v: &Value) -> R<Vec<Value>> {
    match v {
        Value::List(l) => Ok(l.items()),
        Value::Str(s) => Ok(s.chars().map(|c| Value::str(&c.to_string())).collect()),
        Value::Dict(d) => Ok(d.iter().map(|(k, _)| Value::Str(k.clone())).collect()),
        Value::Host(_) | Value::Node(_) if ctx.host().is_some() => {
            match rt::host_call(ctx, Callee::Global("builtins", "list"), vec![v.clone()], vec![])? {
                Value::List(l) => Ok(l.items()),
                _ => Err(Error::type_error("list() did not return a list")),
            }
        }
        other => Err(Error::type_error(format!("'{}' object is not iterable", other.type_name()))),
    }
}

/// `bool(v)`.
fn truthy(ctx: &Ctx, v: &Value) -> R<bool> {
    match v {
        Value::Host(_) if ctx.host().is_some() => {
            ops::truthy(&rt::host_call(ctx, Callee::Global("builtins", "bool"), vec![v.clone()], vec![])?)
        }
        _ => ops::truthy(v),
    }
}

fn host_builtin(ctx: &Ctx, name: &str, args: Vec<Value>) -> R<Value> {
    rt::host_call(ctx, Callee::Global("builtins", name), args, vec![])
}

/// `float(v)`.
fn pyfloat(ctx: &Ctx, v: &Value) -> R<f64> {
    match v {
        Value::Float(f) => Ok(*f),
        Value::Int(i) => Ok(*i as f64),
        Value::Bool(b) => Ok(*b as i64 as f64),
        Value::Str(_) => builtins::float(&[v.clone()]).map(|x| x.as_f64().unwrap()),
        _ if ctx.host().is_some() => {
            let r = host_builtin(ctx, "float", vec![v.clone()])?;
            r.as_f64().ok_or_else(|| Error::type_error("float() did not return a float"))
        }
        _ => builtins::float(&[v.clone()]).map(|x| x.as_f64().unwrap_or(f64::NAN)),
    }
}

/// `int(v)`.
fn pyint(ctx: &Ctx, v: &Value) -> R<Value> {
    match v {
        Value::Float(_) | Value::Int(_) | Value::Bool(_) | Value::Str(_) => builtins::int(&[v.clone()]),
        _ if ctx.host().is_some() => host_builtin(ctx, "int", vec![v.clone()]),
        _ => builtins::int(&[v.clone()]),
    }
}

/// `str(v)` (f-string `{v}`).
fn pystr(ctx: &Ctx, v: &Value) -> R<String> {
    match v {
        Value::Str(s) => Ok(s.to_string()),
        Value::None | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Enum(..) => match builtins::py_str(v)? {
            Value::Str(s) => Ok(s.to_string()),
            _ => unreachable!(),
        },
        _ if ctx.host().is_some() => match host_builtin(ctx, "str", vec![v.clone()])? {
            Value::Str(s) => Ok(s.to_string()),
            _ => Err(Error::type_error("str() did not return a str")),
        },
        other => Ok(format!("{other:?}")),
    }
}

/// `repr(v)` (f-string `{v!r}`).
fn pyrepr(ctx: &Ctx, v: &Value) -> R<String> {
    if ctx.host().is_some() {
        if let Value::Str(s) = host_builtin(ctx, "repr", vec![v.clone()])? {
            return Ok(s.to_string());
        }
    }
    Ok(match v {
        Value::Str(s) => format!("'{s}'"),
        Value::Float(f) => crate::json::py_float_repr(*f),
        other => format!("{other:?}"),
    })
}

/// `format(v, spec)` (f-string `{v:spec}`).
fn pyformat(ctx: &Ctx, v: &Value, spec: &str) -> R<String> {
    if ctx.host().is_some() {
        if let Value::Str(s) = host_builtin(ctx, "format", vec![v.clone(), Value::str(spec)])? {
            return Ok(s.to_string());
        }
    }
    let x = v.as_f64().unwrap_or(f64::NAN);
    Ok(match spec {
        ".3f" => format!("{x:.3}"),
        _ => crate::json::py_float_repr(x),
    })
}

/// `type(v).__name__`.
fn type_name(ctx: &Ctx, v: &Value) -> R<String> {
    match v {
        Value::Node(n) => Ok(n.class_name().to_string()),
        Value::Host(_) if ctx.host().is_some() => {
            let t = host_builtin(ctx, "type", vec![v.clone()])?;
            pystr(ctx, &host_builtin(ctx, "getattr", vec![t, Value::str("__name__")])?)
        }
        other => Ok(other.type_name()),
    }
}

/// `hasattr(v, name)` for objects that may carry duck-typed methods (host
/// objects; nodes may be user subclasses).
fn has_attr(ctx: &Ctx, v: &Value, name: &str) -> R<bool> {
    match v {
        Value::Host(_) | Value::Node(_) if ctx.host().is_some() => {
            truthy(ctx, &host_builtin(ctx, "hasattr", vec![v.clone(), Value::str(name)])?)
        }
        _ => Ok(false),
    }
}

/// `v.name(*args, **kwargs)` dispatched by the host.
fn call_method(ctx: &Ctx, recv: &Value, name: &str, args: Vec<Value>, kwargs: Vec<(&str, Value)>) -> R<Value> {
    rt::host_call(ctx, Callee::Method(recv, name), args, kwargs)
}

fn float_list(xs: &[f64]) -> Value {
    Value::list(xs.iter().map(|x| Value::Float(*x)).collect())
}

/// `[float(x) for x in v[:n]]` with Python's IndexError on a short list.
fn floats_at(ctx: &Ctx, v: &Value, n: usize) -> R<Vec<f64>> {
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(pyfloat(ctx, &rt::index(v, &Value::Int(i as i64))?)?);
    }
    Ok(out)
}

/// `w, x, y, z = q` (exactly four numbers).
fn unpack4(ctx: &Ctx, v: &Value) -> R<Q> {
    let items = iterate(ctx, v)?;
    if items.len() != 4 {
        return Err(Error::value(if items.len() > 4 {
            "too many values to unpack (expected 4)".to_string()
        } else {
            format!("not enough values to unpack (expected 4, got {})", items.len())
        }));
    }
    let mut q = [0.0; 4];
    for (i, it) in items.iter().enumerate() {
        q[i] = it.as_f64().map(Ok).unwrap_or_else(|| pyfloat(ctx, it))?;
    }
    Ok(q)
}

// ------------------------------------------------------------------ math (math_utils.py)

/// CPython `x ** 2` for a float: libm `pow` (not always `x * x`).
fn pow2(x: f64) -> f64 {
    x.powf(std::hint::black_box(2.0))
}

/// `math.sqrt(a**2 + b**2 + c**2)` on the values as given (ints square exactly).
fn sq(v: f64) -> f64 {
    pow2(v)
}

/// `axis_angle_to_quaternion(axis, angle)`.
fn axis_angle(axis: V3, angle: f64) -> Q {
    let length = (sq(axis[0]) + sq(axis[1]) + sq(axis[2])).sqrt();
    if length == 0.0 {
        return IDQ;
    }
    let (nx, ny, nz) = (axis[0] / length, axis[1] / length, axis[2] / length);
    let half = angle / 2.0;
    let (s, c) = (half.sin(), half.cos());
    [c, nx * s, ny * s, nz * s]
}

fn qmul(a: Q, b: Q) -> Q {
    let [w1, x1, y1, z1] = a;
    let [w2, x2, y2, z2] = b;
    [
        w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2,
        w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2,
        w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2,
        w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2,
    ]
}

fn qconj(q: Q) -> Q {
    [q[0], -q[1], -q[2], -q[3]]
}

fn qinv(q: Q) -> R<Q> {
    let n = sq(q[0]) + sq(q[1]) + sq(q[2]) + sq(q[3]);
    if n == 0.0 {
        return Err(Error::value("Cannot invert a zero quaternion"));
    }
    let c = qconj(q);
    Ok([c[0] / n, c[1] / n, c[2] / n, c[3] / n])
}

fn qrot(q: Q, v: V3) -> V3 {
    let r = qmul(qmul(q, [0.0, v[0], v[1], v[2]]), qconj(q));
    [r[1], r[2], r[3]]
}

/// `compose_tf(t1, q1, t2, q2)`.
fn compose(a: Tf, b: Tf) -> Tf {
    let r = qrot(a.1, b.0);
    ([a.0[0] + r[0], a.0[1] + r[1], a.0[2] + r[2]], qmul(a.1, b.1))
}

fn invert(t: Tf) -> R<Tf> {
    let qi = qinv(t.1)?;
    Ok((qrot(qi, [-t.0[0], -t.0[1], -t.0[2]]), qi))
}

/// CPython `sum()` of floats (3.12+: Neumaier compensated, started from int 0).
fn py_sum(xs: &[f64]) -> f64 {
    let Some((&first, rest)) = xs.split_first() else { return 0.0 };
    let mut f = 0.0 + first;
    let mut c = 0.0f64;
    for &x in rest {
        let t = f + x;
        if f.abs() >= x.abs() {
            c += (f - t) + x;
        } else {
            c += (x - t) + f;
        }
        f = t;
    }
    if c != 0.0 && c.is_finite() {
        f += c;
    }
    f
}

/// Python float `a % b`.
fn py_mod(a: f64, b: f64) -> R<f64> {
    match ops::rem(&Value::Float(a), &Value::Float(b))? {
        Value::Float(m) => Ok(m),
        _ => unreachable!(),
    }
}

/// `math.isclose(a, b)` (rel_tol 1e-9, abs_tol 0).
fn isclose(a: f64, b: f64) -> bool {
    if a == b {
        return true;
    }
    if a.is_infinite() || b.is_infinite() {
        return false;
    }
    let diff = (b - a).abs();
    diff <= (1e-9 * b).abs() || diff <= (1e-9 * a).abs()
}

/// `frame_aliases(frame)`.
fn frame_aliases(ctx: &Ctx, frame: &Value) -> R<Vec<Value>> {
    if frame.is_none() {
        return Ok(vec![]);
    }
    let group = extra(ctx, frame, FRAME_ALIASES)?;
    if !truthy(ctx, &group)? {
        return Ok(vec![frame.clone()]);
    }
    let mut out = vec![frame.clone()];
    out.extend(iterate(ctx, &group)?.into_iter().filter(|f| !same(f, frame)));
    Ok(out)
}

/// `link_frame_aliases(frame, alias)`.
fn link_frame_aliases(ctx: &Ctx, frame: &Value, alias: &Value) -> R<()> {
    let group = match extra(ctx, frame, FRAME_ALIASES)? {
        Value::None => Value::list(vec![frame.clone()]),
        g => g,
    };
    let other = extra(ctx, alias, FRAME_ALIASES)?;
    let other = if truthy(ctx, &other)? { other } else { Value::list(vec![alias.clone()]) };
    let gl = list_of(&group)?;
    for f in iterate(ctx, &other)? {
        if !gl.items().iter().any(|g| same(&f, g)) {
            gl.push(f);
        }
    }
    for f in gl.items() {
        set_extra(ctx, &f, FRAME_ALIASES, group.clone())?;
    }
    Ok(())
}

/// `tf_relative_to_frame(frame, stops)`.
fn tf_relative(ctx: &Ctx, frame: &Value, given: &[Value]) -> R<Tf> {
    let mut stops: Vec<Value> = Vec::new();
    for stop in given {
        for alias in frame_aliases(ctx, stop)? {
            if !stops.iter().any(|s| same(&alias, s)) {
                stops.push(alias);
            }
        }
    }
    let mut chain = Vec::new();
    let mut cursor = frame.clone();
    while !cursor.is_none() && !stops.iter().any(|s| same(&cursor, s)) {
        chain.push(cursor.clone());
        cursor = get(ctx, &cursor, "top_frame")?;
    }
    if !stops.is_empty() && cursor.is_none() {
        return Err(Error::value(format!(
            "Frame '{}' does not chain up to frame '{}'. Anchors must belong to a component already placed under the assembly.",
            pystr(ctx, &val(ctx, frame, "name")?)?,
            pystr(ctx, &val(ctx, &stops[0], "name")?)?
        )));
    }
    let mut tf = IDENTITY_TF;
    for f in chain.iter().rev() {
        let pos = get(ctx, f, "position")?;
        let quat = get(ctx, f, "quaternion")?;
        let r = qrot(tf.1, {
            let p = floats_at(ctx, &pos, 3)?;
            [p[0], p[1], p[2]]
        });
        let t = [tf.0[0] + r[0], tf.0[1] + r[1], tf.0[2] + r[2]];
        tf = (t, qmul(tf.1, unpack4(ctx, &quat)?));
    }
    Ok(tf)
}

// ------------------------------------------------------------------ anchors

/// `_anchor_owner(anchor)`.
fn anchor_owner(ctx: &Ctx, anchor: &Value) -> R<Value> {
    let owner = extra(ctx, anchor, ANCHOR_OWNER)?;
    if owner.is_none() {
        return Err(Error::value(format!(
            "Anchor '{}' has no owner. Attach it with part.add_anchor(anchor) (or assembly.add_anchor) before using it in a joint.",
            pystr(ctx, &val(ctx, anchor, "name")?)?
        )));
    }
    Ok(owner)
}

/// `_derived_names(holder)`: the holder's set, created when missing.
fn derived_names(ctx: &Ctx, holder: &Value) -> R<Value> {
    let names = extra(ctx, holder, DERIVED_NAMES)?;
    if !names.is_none() {
        return Ok(names);
    }
    let s = rt::set_new(ctx)?;
    set_extra(ctx, holder, DERIVED_NAMES, s.clone())?;
    Ok(s)
}

/// `_namespace_holder(anchor)`.
fn namespace_holder(ctx: &Ctx, anchor: &Value) -> R<Value> {
    let owner = extra(ctx, anchor, ANCHOR_OWNER)?;
    if !owner.is_none() {
        return Ok(owner);
    }
    let root = extra(ctx, anchor, NAMESPACE_ROOT)?;
    Ok(if truthy(ctx, &root)? { root } else { anchor.clone() })
}

fn has_field(v: &Value, name: &str) -> bool {
    matches!(v, Value::Node(n) if n.info().field_index(name).is_some())
}

/// `_used_anchor_names(holder)` as a membership test.
struct Used {
    derived: Vec<Value>,
    names: Vec<Value>,
}

impl Used {
    fn has(&self, ctx: &Ctx, name: &str) -> R<bool> {
        let n = Value::str(name);
        for x in self.derived.iter().chain(self.names.iter()) {
            if ops::eq(ctx, x, &n)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

fn used_anchor_names(ctx: &Ctx, holder: &Value) -> R<Used> {
    let derived = rt::set_items(ctx, &derived_names(ctx, holder)?)?;
    let mut names = Vec::new();
    let anchors = if has_field(holder, "anchors") { get(ctx, holder, "anchors")? } else { Value::None };
    if truthy(ctx, &anchors)? {
        for a in iterate(ctx, &anchors)? {
            names.push(val(ctx, &a, "name")?);
        }
    }
    if !has_field(holder, "anchors") {
        names.push(val(ctx, holder, "name")?);
    }
    Ok(Used { derived, names })
}

/// `unique_derived_anchor_name(base, candidate)`.
fn unique_derived_anchor_name(ctx: &Ctx, base: &Value, candidate: &str) -> R<String> {
    let holder = namespace_holder(ctx, base)?;
    let used = used_anchor_names(ctx, &holder)?;
    let mut name = candidate.to_string();
    let mut i = 2;
    while used.has(ctx, &name)? {
        name = format!("{candidate}_{i}");
        i += 1;
    }
    rt::set_add(ctx, &derived_names(ctx, &holder)?, &name)?;
    Ok(name)
}

fn string_param(ctx: &Ctx, s: Value) -> R<Value> {
    rt::construct(ctx, ty::StringParameter, vec![(fld::StringParameter::value, s)])
}

fn bool_param(ctx: &Ctx, b: Value) -> R<Value> {
    rt::construct(ctx, ty::BoolParameter, vec![(fld::BoolParameter::value, b)])
}

/// `Frame(top_frame=…, name=StringParameter(value=name), display=BoolParameter(value=display), position=…, quaternion=…)`
fn frame(ctx: &Ctx, top: Value, name: &str, display: Value, position: Value, quaternion: Value) -> R<Value> {
    use fld::Frame as F;
    let name = string_param(ctx, Value::str(name))?;
    let display = bool_param(ctx, display)?;
    rt::construct(
        ctx,
        ty::Frame,
        vec![(F::top_frame, top), (F::name, name), (F::display, display), (F::position, position), (F::quaternion, quaternion)],
    )
}

/// `Anchor(frame=frame, name=StringParameter(value=name))`.
fn anchor(ctx: &Ctx, frame: Value, name: Value) -> R<Value> {
    let name = string_param(ctx, name)?;
    rt::construct(ctx, ty::Anchor, vec![(fld::Anchor::frame, frame), (fld::Anchor::name, name)])
}

/// `make_child_anchor(base, derived_name, position, quaternion)`.
fn make_child_anchor(ctx: &Ctx, base: &Value, derived_name: &str, position: &Value, quaternion: &Value) -> R<Value> {
    let top = get(ctx, base, "frame")?;
    let fname = format!("anchor_{derived_name}_frame");
    // Frame(...) keyword arguments, evaluated in order.
    let name_p = string_param(ctx, Value::str(&fname))?;
    let display = bool_param(ctx, Value::Bool(false))?;
    let mut pos = Vec::new();
    for p in iterate(ctx, position)? {
        pos.push(Value::Float(pyfloat(ctx, &p)?));
    }
    let mut quat = Vec::new();
    for q in iterate(ctx, quaternion)? {
        quat.push(Value::Float(pyfloat(ctx, &q)?));
    }
    let fr = {
        use fld::Frame as F;
        rt::construct(
            ctx,
            ty::Frame,
            vec![
                (F::top_frame, top),
                (F::name, name_p),
                (F::display, display),
                (F::position, Value::list(pos)),
                (F::quaternion, Value::list(quat)),
            ],
        )?
    };
    let derived = anchor(ctx, fr, Value::str(derived_name))?;
    let holder = namespace_holder(ctx, base)?;
    set_extra(ctx, &derived, RESERVED_IN, derived_names(ctx, &holder)?)?;
    let owner = extra(ctx, base, ANCHOR_OWNER)?;
    if !owner.is_none() {
        set_extra(ctx, &derived, ANCHOR_OWNER, owner)?;
    } else {
        set_extra(ctx, &derived, NAMESPACE_ROOT, holder)?;
    }
    Ok(derived)
}

/// `_derive_anchor(base, name, position, quaternion)`.
fn derive_anchor(ctx: &Ctx, base: &Value, name: &Value, position: &Value, quaternion: &Value) -> R<Value> {
    let candidate = format!("{}_{}", pystr(ctx, &val(ctx, base, "name")?)?, pystr(ctx, name)?);
    let derived = unique_derived_anchor_name(ctx, base, &candidate)?;
    make_child_anchor(ctx, base, &derived, position, quaternion)
}

pub fn add_anchor_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let anchor = arg(a, "anchor");
    let name = val(ctx, &anchor, "name")?;
    let anchors = get(ctx, &inst, "anchors")?;
    for existing in iterate(ctx, &anchors)? {
        if same(&existing, &anchor) {
            return Ok(anchor);
        }
        if ops::eq(ctx, &val(ctx, &existing, "name")?, &name)? {
            return Err(Error::value(format!(
                "Anchor name '{}' already exists on '{}'.",
                pystr(ctx, &name)?,
                pystr(ctx, &val(ctx, &inst, "name")?)?
            )));
        }
    }
    let derived = derived_names(ctx, &inst)?;
    let merged = extra(ctx, &inst, MERGED_NAMESPACES)?;
    let merged = if truthy(ctx, &merged)? { iterate(ctx, &merged)? } else { vec![] };
    let reserved_in = extra(ctx, &anchor, RESERVED_IN)?;
    let own_reservation = same(&reserved_in, &derived) || merged.iter().any(|s| same(&reserved_in, s));
    if rt::set_has(ctx, &derived, &name)? && !own_reservation {
        return Err(Error::value(format!(
            "Anchor name '{}' is already used by a derived anchor on '{}'; pick another name.",
            pystr(ctx, &name)?,
            pystr(ctx, &val(ctx, &inst, "name")?)?
        )));
    }
    let carried = extra(ctx, &anchor, DERIVED_NAMES)?;
    if truthy(ctx, &carried)? {
        let mut registered = Vec::new();
        for x in iterate(ctx, &get(ctx, &inst, "anchors")?)? {
            registered.push(val(ctx, &x, "name")?);
        }
        for dn in rt::set_items(ctx, &carried)? {
            let mut hit = false;
            for r in &registered {
                if ops::eq(ctx, r, &dn)? {
                    hit = true;
                    break;
                }
            }
            if hit || rt::set_has(ctx, &derived, &dn)? {
                return Err(Error::value(format!(
                    "Anchor '{}' carries derived anchor '{}', which collides with an anchor on '{}'.",
                    pystr(ctx, &name)?,
                    pystr(ctx, &dn)?,
                    pystr(ctx, &val(ctx, &inst, "name")?)?
                )));
            }
        }
        rt::set_update(ctx, &derived, &carried)?;
        let mut m = merged.clone();
        m.push(carried);
        set_extra(ctx, &inst, MERGED_NAMESPACES, Value::list(m))?;
    }
    let af = get(ctx, &anchor, "frame")?;
    if get(ctx, &af, "top_frame")?.is_none() {
        put(ctx, &af, "top_frame", get(ctx, &inst, "frame")?)?;
    }
    set_extra(ctx, &anchor, ANCHOR_OWNER, inst.clone())?;
    list_of(&get(ctx, &inst, "anchors")?)?.push(anchor.clone());
    Ok(anchor)
}

pub fn get_anchor_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let name = arg(a, "name");
    let anchors = iterate(ctx, &get(ctx, &inst, "anchors")?)?;
    for anchor in &anchors {
        if ops::eq(ctx, &val(ctx, anchor, "name")?, &name)? {
            return Ok(anchor.clone());
        }
    }
    let mut names = Vec::new();
    for x in &anchors {
        match val(ctx, x, "name")? {
            Value::Str(s) => names.push(s.to_string()),
            other => {
                return Err(Error::type_error(format!(
                    "sequence item {}: expected str instance, {} found",
                    names.len(),
                    type_name(ctx, &other)?
                )))
            }
        }
    }
    let available = if names.is_empty() { "<none>".to_string() } else { names.join(", ") };
    Err(Error::value(format!(
        "No anchor named '{}' on '{}'. Available anchors: {available}",
        pystr(ctx, &name)?,
        pystr(ctx, &val(ctx, &inst, "name")?)?
    )))
}

pub fn anchor_from_plane(ctx: &Ctx, _this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let plane = arg(a, "plane");
    let name = arg(a, "name");
    let top = get(ctx, &plane, "frame")?;
    let fr = frame(
        ctx,
        top,
        &format!("anchor_{}_frame", pystr(ctx, &name)?),
        Value::Bool(false),
        float_list(&[0.0, 0.0, 0.0]),
        float_list(&IDQ),
    )?;
    anchor(ctx, fr, name)
}

pub fn anchor_offset_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let translation = arg(a, "translation");
    let name = arg_or(a, "name", Value::str("offset"));
    derive_anchor(ctx, &inst, &name, &translation, &float_list(&IDQ))
}

pub fn anchor_rotated_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let angle = arg(a, "angle");
    let axis = arg_or(a, "axis", float_list(&[0.0, 0.0, 1.0]));
    let name = arg_or(a, "name", Value::str("rotated"));
    let q = axis_angle_values(ctx, &Value::list(iterate(ctx, &axis)?), &angle)?;
    derive_anchor(ctx, &inst, &name, &float_list(&[0.0, 0.0, 0.0]), &float_list(&q))
}

pub fn anchor_flipped_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let name = arg_or(a, "name", Value::str("flipped"));
    derive_anchor(ctx, &inst, &name, &float_list(&[0.0, 0.0, 0.0]), &float_list(&axis_angle([1.0, 0.0, 0.0], PI)))
}

/// `axis_angle_to_quaternion(list(axis), angle)` on Python values.
fn axis_angle_values(ctx: &Ctx, axis: &Value, angle: &Value) -> R<Q> {
    let mut ax = [0.0; 3];
    for (i, slot) in ax.iter_mut().enumerate() {
        let v = rt::index(axis, &Value::Int(i as i64))?;
        *slot = v.as_f64().map(Ok).unwrap_or_else(|| pyfloat(ctx, &v))?;
    }
    let angle = angle.as_f64().map(Ok).unwrap_or_else(|| pyfloat(ctx, angle))?;
    Ok(axis_angle(ax, angle))
}

// ------------------------------------------------------------------ joints

fn check_limits(ctx: &Ctx, value: &Value, limits: &Value, label: &str) -> R<()> {
    if limits.is_none() {
        return Ok(());
    }
    let lmin = get(ctx, limits, "min")?;
    let minimum = if lmin.is_none() { Value::None } else { get(ctx, &lmin, "value")? };
    let lmax = get(ctx, limits, "max")?;
    let maximum = if lmax.is_none() { Value::None } else { get(ctx, &lmax, "value")? };
    if !minimum.is_none() && ops::lt(value, &minimum)? {
        return Err(Error::value(format!("Joint {label} {} below limit {}", pystr(ctx, value)?, pystr(ctx, &minimum)?)));
    }
    if !maximum.is_none() && ops::gt(value, &maximum)? {
        return Err(Error::value(format!("Joint {label} {} above limit {}", pystr(ctx, value)?, pystr(ctx, &maximum)?)));
    }
    Ok(())
}

fn validate_joint_limits(ctx: &Ctx, joint: &Value) -> R<()> {
    let t = type_name(ctx, joint)?;
    match t.as_str() {
        "RevoluteJoint" | "ScrewJoint" => check_limits(ctx, &val(ctx, joint, "angle")?, &get(ctx, joint, "limits")?, "angle"),
        "SliderJoint" => check_limits(ctx, &val(ctx, joint, "offset")?, &get(ctx, joint, "limits")?, "offset"),
        "CylindricalJoint" | "PinSlotJoint" => {
            check_limits(ctx, &val(ctx, joint, "angle")?, &get(ctx, joint, "angle_limits")?, "angle")?;
            check_limits(ctx, &val(ctx, joint, "offset")?, &get(ctx, joint, "offset_limits")?, "offset")
        }
        _ => Ok(()),
    }
}

fn num(ctx: &Ctx, v: &Value) -> R<f64> {
    v.as_f64().map(Ok).unwrap_or_else(|| pyfloat(ctx, v))
}

/// `_joint_dof_tf(joint)`.
fn joint_dof_tf(ctx: &Ctx, joint: &Value) -> R<Tf> {
    let t = type_name(ctx, joint)?;
    let z = [0.0, 0.0, 1.0];
    Ok(match t.as_str() {
        "RigidJoint" => IDENTITY_TF,
        "RevoluteJoint" => ([0.0; 3], axis_angle(z, num(ctx, &val(ctx, joint, "angle")?)?)),
        "SliderJoint" => ([0.0, 0.0, num(ctx, &val(ctx, joint, "offset")?)?], IDQ),
        "CylindricalJoint" => {
            let off = num(ctx, &val(ctx, joint, "offset")?)?;
            ([0.0, 0.0, off], axis_angle(z, num(ctx, &val(ctx, joint, "angle")?)?))
        }
        "PlanarJoint" => {
            let dx = num(ctx, &val(ctx, joint, "dx")?)?;
            let dy = num(ctx, &val(ctx, joint, "dy")?)?;
            ([dx, dy, 0.0], axis_angle(z, num(ctx, &val(ctx, joint, "angle")?)?))
        }
        "BallJoint" => {
            let mut o = Vec::new();
            for v in iterate(ctx, &get(ctx, joint, "orientation")?)? {
                o.push(Value::Float(pyfloat(ctx, &v)?));
            }
            ([0.0; 3], unpack4(ctx, &Value::list(o))?)
        }
        "PinSlotJoint" => {
            let off = num(ctx, &val(ctx, joint, "offset")?)?;
            ([off, 0.0, 0.0], axis_angle(z, num(ctx, &val(ctx, joint, "angle")?)?))
        }
        "ScrewJoint" => {
            let angle = num(ctx, &val(ctx, joint, "angle")?)?;
            let travel = angle / (2.0 * PI) * num(ctx, &val(ctx, joint, "pitch")?)?;
            ([0.0, 0.0, travel], axis_angle(z, num(ctx, &val(ctx, joint, "angle")?)?))
        }
        _ => return Err(Error::type_error(format!("Unsupported joint type '{t}'"))),
    })
}

/// `component_frames(component)`.
fn component_frames(ctx: &Ctx, component: &Value) -> R<Vec<Value>> {
    let src = extra(ctx, component, SOURCE_COMPONENT)?;
    let source = if truthy(ctx, &src)? { src } else { component.clone() };
    let mut cand = vec![get(ctx, component, "frame")?, get(ctx, &source, "frame")?];
    let roots = extra(ctx, &source, ROOT_FRAMES)?;
    if !roots.is_none() {
        cand.extend(iterate(ctx, &roots)?);
    }
    let mut frames: Vec<Value> = Vec::new();
    for f in cand {
        if !frames.iter().any(|g| same(&f, g)) {
            frames.push(f);
        }
    }
    Ok(frames)
}

fn tf_in_component(ctx: &Ctx, frame: &Value, component: &Value) -> R<Tf> {
    let frames = component_frames(ctx, component)?;
    tf_relative(ctx, frame, &frames)
}

fn placed_chain(ctx: &Ctx, component: &Value) -> R<Vec<Value>> {
    let mut chain = vec![component.clone()];
    loop {
        let parent = extra(ctx, chain.last().unwrap(), PLACED_IN)?;
        if parent.is_none() || chain.iter().any(|c| same(&parent, c)) {
            break;
        }
        chain.push(parent);
    }
    Ok(chain)
}

fn placement_frame(ctx: &Ctx, component: &Value, assembly: &Value) -> R<Value> {
    for child in iterate(ctx, &get(ctx, assembly, "components")?)? {
        let source = extra(ctx, &child, SOURCE_COMPONENT)?;
        if same(&child, component) || same(&source, component) {
            return get(ctx, &child, "frame");
        }
    }
    Err(Error::value(format!(
        "'{}' is not a direct component of '{}'",
        pystr(ctx, &val(ctx, component, "name")?)?,
        pystr(ctx, &val(ctx, assembly, "name")?)?
    )))
}

fn tf_component_in_ancestor(ctx: &Ctx, component: &Value, ancestor: &Value) -> R<Tf> {
    let mut tf = IDENTITY_TF;
    let mut cursor = component.clone();
    while !same(&cursor, ancestor) {
        let parent = match rt::get_extra_of(ctx, &cursor, PLACED_IN)? {
            Some(p) => p,
            None => {
                return Err(Error::attribute(format!(
                    "'{}' object has no attribute '{PLACED_IN}'",
                    type_name(ctx, &cursor)?
                )))
            }
        };
        let p = tf_in_component(ctx, &placement_frame(ctx, &cursor, &parent)?, &parent)?;
        tf = compose(p, tf);
        cursor = parent;
    }
    Ok(tf)
}

fn common_ancestor(ctx: &Ctx, a: &Value, b: &Value) -> R<Value> {
    let bc = placed_chain(ctx, b)?;
    for cand in placed_chain(ctx, a)? {
        if bc.iter().any(|c| same(&cand, c)) {
            return Ok(cand);
        }
    }
    Ok(Value::None)
}

/// `_parent_anchor_tf(joint, assembly)`.
fn parent_anchor_tf(ctx: &Ctx, joint: &Value, assembly: &Value) -> R<Tf> {
    let pa = get(ctx, joint, "parent_anchor")?;
    let frame = get(ctx, &pa, "frame")?;
    let (owner, ancestor) = match tf_in_component(ctx, &frame, assembly) {
        Ok(tf) => return Ok(tf),
        Err(e) if e.kind == ErrorKind::Value => {
            let owner = anchor_owner(ctx, &pa)?;
            let ancestor = common_ancestor(ctx, assembly, &owner)?;
            if ancestor.is_none() || same(&ancestor, assembly) {
                return Err(Error::value(format!(
                    "Parent anchor '{}' (on '{}') does not chain up to '{}' and shares no common enclosing assembly with it. Place the parent component first (in this assembly, or next to it in an enclosing one).",
                    pystr(ctx, &val(ctx, &pa, "name")?)?,
                    pystr(ctx, &val(ctx, &owner, "name")?)?,
                    pystr(ctx, &val(ctx, assembly, "name")?)?
                )));
            }
            (owner, ancestor)
        }
        Err(e) => return Err(e),
    };
    let a1 = tf_component_in_ancestor(ctx, &owner, &ancestor)?;
    let a = compose(a1, tf_in_component(ctx, &frame, &owner)?);
    let s = tf_component_in_ancestor(ctx, assembly, &ancestor)?;
    let mut foreign = extra(ctx, &ancestor, FOREIGN_JOINTS)?;
    if foreign.is_none() {
        foreign = Value::list(vec![]);
        set_extra(ctx, &ancestor, FOREIGN_JOINTS, foreign.clone())?;
    }
    let fl = list_of(&foreign)?;
    if !fl.items().iter().any(|j| same(j, joint)) {
        fl.push(joint.clone());
    }
    Ok(compose(invert(s)?, a))
}

/// `_resolve_joint_tf(joint, assembly)`.
fn resolve_joint_tf(ctx: &Ctx, joint: &Value, assembly: &Value) -> R<Tf> {
    let ca = get(ctx, joint, "child_anchor")?;
    let child_owner = anchor_owner(ctx, &ca)?;
    let p = parent_anchor_tf(ctx, joint, assembly)?;
    let mut tf = compose(p, joint_dof_tf(ctx, joint)?);
    if truthy(ctx, &val(ctx, joint, "flip")?)? {
        tf = compose(tf, ([0.0; 3], axis_angle([1.0, 0.0, 0.0], PI)));
    }
    let c = tf_in_component(ctx, &get(ctx, &get(ctx, joint, "child_anchor")?, "frame")?, &child_owner)?;
    Ok(compose(tf, invert(c)?))
}

fn chain_hits(ctx: &Ctx, frame: &Value, moved: &HashSet<usize>) -> R<bool> {
    let mut cursor = frame.clone();
    while !cursor.is_none() {
        if moved.contains(&vid(&cursor)) {
            return Ok(true);
        }
        cursor = get(ctx, &cursor, "top_frame")?;
    }
    Ok(false)
}

/// `_place_joint_child(joint)`: the moved frame, if the joint is placed.
fn place_joint_child(ctx: &Ctx, joint: &Value) -> R<Option<Value>> {
    let assembly = extra(ctx, joint, JOINT_ASSEMBLY)?;
    let child_root = extra(ctx, joint, JOINT_CHILD_ROOT)?;
    if assembly.is_none() || child_root.is_none() {
        return Ok(None);
    }
    let tf = resolve_joint_tf(ctx, joint, &assembly)?;
    put(ctx, &get(ctx, &child_root, "frame")?, "position", float_list(&tf.0))?;
    put(ctx, &get(ctx, &child_root, "frame")?, "quaternion", float_list(&tf.1))?;
    Ok(Some(get(ctx, &child_root, "frame")?))
}

fn cascade(ctx: &Ctx, assembly: Value, moved: &mut HashSet<usize>, start: usize) -> R<()> {
    let mut assembly = assembly;
    let mut start = start;
    while !assembly.is_none() {
        let joints = iterate(ctx, &get(ctx, &assembly, "joints")?)?;
        for joint in joints.iter().skip(start) {
            let pf = get(ctx, &get(ctx, joint, "parent_anchor")?, "frame")?;
            let hit = chain_hits(ctx, &pf, moved)? || {
                let cf = get(ctx, &get(ctx, joint, "child_anchor")?, "frame")?;
                chain_hits(ctx, &cf, moved)?
            };
            if hit {
                if let Some(f) = place_joint_child(ctx, joint)? {
                    moved.insert(vid(&f));
                }
            }
        }
        if !moved.is_empty() {
            let foreign = extra(ctx, &assembly, FOREIGN_JOINTS)?;
            let foreign = if foreign.is_none() { vec![] } else { iterate(ctx, &foreign)? };
            for joint in &foreign {
                if let Some(f) = place_joint_child(ctx, joint)? {
                    moved.insert(vid(&f));
                }
            }
        }
        start = 0;
        assembly = extra(ctx, &assembly, PLACED_IN)?;
    }
    Ok(())
}

/// `resolve_joint(joint)`.
fn resolve_joint(ctx: &Ctx, joint: &Value) -> R<bool> {
    let Some(frame) = place_joint_child(ctx, joint)? else { return Ok(false) };
    let assembly = match rt::get_extra_of(ctx, joint, JOINT_ASSEMBLY)? {
        Some(a) => a,
        None => return Err(Error::attribute(format!("'{}' object has no attribute '{JOINT_ASSEMBLY}'", type_name(ctx, joint)?))),
    };
    let joints = iterate(ctx, &get(ctx, &assembly, "joints")?)?;
    let index = joints.iter().position(|j| same(j, joint)).unwrap_or(joints.len());
    let mut moved = HashSet::new();
    moved.insert(vid(&frame));
    cascade(ctx, assembly, &mut moved, index + 1)?;
    Ok(true)
}

fn resolve_subtree(ctx: &Ctx, assembly: &Value, moved: &mut HashSet<usize>) -> R<()> {
    for component in iterate(ctx, &get(ctx, assembly, "components")?)? {
        let source = extra(ctx, &component, SOURCE_COMPONENT)?;
        if is_ty(&source, ty::Assembly) && !same(&source, assembly) {
            resolve_subtree(ctx, &source, moved)?;
        }
    }
    for joint in iterate(ctx, &get(ctx, assembly, "joints")?)? {
        if let Some(f) = place_joint_child(ctx, &joint)? {
            moved.insert(vid(&f));
        }
    }
    Ok(())
}

pub fn joint_resolve_method(ctx: &Ctx, this: Option<&NodeRef>, _a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    validate_joint_limits(ctx, &inst)?;
    Ok(Value::Bool(resolve_joint(ctx, &inst)?))
}

pub fn assembly_resolve_method(ctx: &Ctx, this: Option<&NodeRef>, _a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    enforce_relations(ctx, &iterate(ctx, &get(ctx, &inst, "relations")?)?)?;
    let mut moved = HashSet::new();
    resolve_subtree(ctx, &inst, &mut moved)?;
    cascade(ctx, extra(ctx, &inst, PLACED_IN)?, &mut moved, 0)?;
    Ok(Value::Bool(true))
}

/// `add_joint_method(inst, joint)`.
fn add_joint(ctx: &Ctx, inst: &Value, joint: &Value) -> R<Value> {
    validate_joint_limits(ctx, joint)?;
    let parent_owner = anchor_owner(ctx, &get(ctx, joint, "parent_anchor")?)?;
    let child_owner = anchor_owner(ctx, &get(ctx, joint, "child_anchor")?)?;
    if same(&child_owner, inst) {
        return Err(Error::value(
            "The child anchor of a joint cannot belong to the assembly itself; use assembly.ground(anchor) to fix a component to the assembly.",
        ));
    }
    if same(&parent_owner, &child_owner) {
        return Err(Error::value("A joint cannot connect a component to itself"));
    }
    if !extra(ctx, &child_owner, PLACED_IN)?.is_none() {
        return Err(Error::value(format!(
            "Component '{}' is already placed (by add_component or another joint). A component can be positioned by at most one joint — connect further components to its anchors instead, or close the loop with assembly.add_connection(Connection(joint=...)), which checks that the two anchors already agree.",
            pystr(ctx, &val(ctx, &child_owner, "name")?)?
        )));
    }
    let tf = resolve_joint_tf(ctx, joint, inst)?;
    let parent_frame = get(ctx, inst, "frame")?;
    let n = list_of(&get(ctx, inst, "components")?)?.len();
    let child_root = convert_component_to_root(ctx, &child_owner, &parent_frame, &[n])?;
    let crf = get(ctx, &child_root, "frame")?;
    put(ctx, &crf, "position", float_list(&tf.0))?;
    let crf = get(ctx, &child_root, "frame")?;
    put(ctx, &crf, "quaternion", float_list(&tf.1))?;
    list_of(&get(ctx, inst, "components")?)?.push(child_root.clone());
    list_of(&get(ctx, inst, "joints")?)?.push(joint.clone());
    set_extra(ctx, &child_owner, PLACED_IN, inst.clone())?;
    set_extra(ctx, joint, JOINT_ASSEMBLY, inst.clone())?;
    set_extra(ctx, joint, JOINT_CHILD_ROOT, child_root)?;
    Ok(Value::Bool(true))
}

pub fn add_joint_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    add_joint(ctx, &inst, &arg(a, "joint"))
}

// ------------------------------------------------------------------ relations

const ANGLE_JOINTS: [&str; 4] = ["RevoluteJoint", "CylindricalJoint", "ScrewJoint", "PinSlotJoint"];
const OFFSET_JOINTS: [&str; 3] = ["SliderJoint", "CylindricalJoint", "PinSlotJoint"];
const RELATION_VALUE_TOL: f64 = 1e-9;

/// `_RELATION_SPECS[type]`: (driver field, driver DOF, driven field, driven DOF, gain field).
fn spec_of(name: &str) -> Option<[&'static str; 5]> {
    Some(match name {
        "GearRelation" => ["driver", "angle", "driven", "angle", "ratio"],
        "RackPinionRelation" => ["pinion", "angle", "rack", "offset", "pitch_radius"],
        "ScrewRelation" => ["screw", "angle", "nut", "offset", "pitch"],
        "LinearRelation" => ["driver", "offset", "driven", "offset", "ratio"],
        _ => return None,
    })
}

fn relation_spec(ctx: &Ctx, relation: &Value) -> R<[&'static str; 5]> {
    let t = type_name(ctx, relation)?;
    spec_of(&t).ok_or_else(|| Error::type_error(format!("Unsupported joint relation type '{t}'")))
}

/// `((driver, dof), (driven, dof))`.
fn relation_ends(ctx: &Ctx, relation: &Value) -> R<((Value, &'static str), (Value, &'static str))> {
    let [df, dd, nf, nd, _] = relation_spec(ctx, relation)?;
    let driver = get(ctx, relation, df)?;
    let mut driven = get(ctx, relation, nf)?;
    if driven.is_none() {
        driven = driver.clone();
    }
    Ok(((driver, dd), (driven, nd)))
}

fn relation_gain(ctx: &Ctx, relation: &Value) -> R<f64> {
    let spec = relation_spec(ctx, relation)?;
    let gain_field = spec[4];
    let mut magnitude = pyfloat(ctx, &val(ctx, relation, gain_field)?)?;
    let t = type_name(ctx, relation)?;
    if !(magnitude > 0.0) {
        return Err(Error::value(format!(
            "{t}.{gain_field} must be > 0 (got {}); use reverse=True to turn the driven joint the other way",
            crate::json::py_float_repr(magnitude)
        )));
    }
    if t == "ScrewRelation" {
        magnitude /= 2.0 * PI;
    }
    Ok(if truthy(ctx, &val(ctx, relation, "reverse")?)? { -magnitude } else { magnitude })
}

fn joint_label(ctx: &Ctx, joint: &Value) -> R<String> {
    Ok(format!("{}('{}')", type_name(ctx, joint)?, pystr(ctx, &val(ctx, &get(ctx, joint, "child_anchor")?, "name")?)?))
}

fn check_relation_dof(ctx: &Ctx, relation: &Value, joint: &Value, dof: &str, field: &str) -> R<()> {
    let allowed: &[&str] = if dof == "angle" { &ANGLE_JOINTS } else { &OFFSET_JOINTS };
    let t = type_name(ctx, joint)?;
    let rt_name = type_name(ctx, relation)?;
    if !allowed.contains(&t.as_str()) {
        return Err(Error::value(format!("{rt_name}.{field} needs a joint with an {dof} ({}), got {t}", allowed.join(", "))));
    }
    if extra(ctx, joint, JOINT_ASSEMBLY)?.is_none() {
        return Err(Error::value(format!(
            "{rt_name}.{field}: {} is not placed yet — add it with assembly.add_joint(...) before relating it",
            joint_label(ctx, joint)?
        )));
    }
    Ok(())
}

fn driven_relation(ctx: &Ctx, joint: &Value, dof: &str) -> R<Value> {
    let m = extra(ctx, joint, DRIVEN_BY)?;
    if m.is_none() {
        return Ok(Value::None);
    }
    Ok(rt::map_get(ctx, &m, dof)?.unwrap_or(Value::None))
}

fn driven_dofs(ctx: &Ctx, joint: &Value, dof: &str) -> R<Vec<(Value, Value, &'static str)>> {
    let drives = extra(ctx, joint, DRIVES)?;
    let mut out = Vec::new();
    if drives.is_none() {
        return Ok(out);
    }
    for relation in iterate(ctx, &drives)? {
        let ((_, ddof), (driven, ndof)) = relation_ends(ctx, &relation)?;
        if ddof == dof {
            out.push((relation, driven, ndof));
        }
    }
    Ok(out)
}

fn back_solve(ctx: &Ctx, joint: &Value, dof: &'static str, value: f64) -> R<(Value, &'static str, f64)> {
    let (mut joint, mut dof, mut value) = (joint.clone(), dof, value);
    loop {
        let relation = driven_relation(ctx, &joint, dof)?;
        if relation.is_none() {
            break;
        }
        let ((driver, ddof), _) = relation_ends(ctx, &relation)?;
        value = (value - pyfloat(ctx, &val(ctx, &relation, "offset")?)?) / relation_gain(ctx, &relation)?;
        joint = driver;
        dof = ddof;
    }
    Ok((joint, dof, value))
}

fn relation_updates(ctx: &Ctx, joint: Value, dof: &'static str, value: f64) -> R<Vec<(Value, &'static str, f64)>> {
    let mut updates = vec![(joint, dof, value)];
    let mut index = 0;
    while index < updates.len() {
        let (current, cdof, cvalue) = updates[index].clone();
        index += 1;
        for (relation, driven, ndof) in driven_dofs(ctx, &current, cdof)? {
            let v = relation_gain(ctx, &relation)? * cvalue + pyfloat(ctx, &val(ctx, &relation, "offset")?)?;
            updates.push((driven, ndof, v));
        }
    }
    Ok(updates)
}

fn apply_joint_values(ctx: &Ctx, updates: Vec<(Value, &'static str, f64)>, requested: Option<&Value>) -> R<()> {
    let mut merged: Vec<((usize, &'static str), (Value, &'static str, f64))> = Vec::new();
    for (joint, dof, value) in updates {
        let key = (vid(&joint), dof);
        match merged.iter_mut().find(|(k, _)| *k == key) {
            Some((_, e)) => {
                if (e.2 - value).abs() > RELATION_VALUE_TOL {
                    return Err(Error::value(format!(
                        "Conflicting values for the {dof} of {} ({} vs {}): it is coupled by a relation to another value set in the same call — set only one",
                        joint_label(ctx, &joint)?,
                        pyformat(ctx, &Value::Float(e.2), "g")?,
                        pyformat(ctx, &Value::Float(value), "g")?
                    )));
                }
                *e = (joint, dof, value);
            }
            None => merged.push((key, (joint, dof, value))),
        }
    }
    let mut joints: Vec<Value> = Vec::new();
    for (_, (j, _, _)) in &merged {
        if !joints.iter().any(|x| same(x, j)) {
            joints.push(j.clone());
        }
    }
    let mut previous = Vec::new();
    for (_, (j, dof, _)) in &merged {
        previous.push((j.clone(), *dof, get(ctx, j, dof)?));
    }
    let r = (|| -> R<()> {
        for (_, (j, dof, value)) in &merged {
            let p = rt::construct(ctx, ty::FloatParameter, vec![(fld::FloatParameter::value, Value::Float(*value))])?;
            put(ctx, j, dof, p)?;
        }
        for j in &joints {
            if let Err(exc) = validate_joint_limits(ctx, j) {
                if exc.kind != ErrorKind::Value {
                    return Err(exc);
                }
                if requested.map(|r| same(j, r)).unwrap_or(false) || joints.len() == 1 {
                    return Err(exc);
                }
                return Err(Error::value(format!(
                    "{} on {}, which a joint relation moves with this change; nothing was changed",
                    exc.msg,
                    joint_label(ctx, j)?
                )));
            }
        }
        Ok(())
    })();
    if let Err(e) = r {
        if e.kind == ErrorKind::Value {
            for (j, dof, old) in previous {
                put(ctx, &j, dof, old)?;
            }
        }
        return Err(e);
    }
    for j in &joints {
        resolve_joint(ctx, j)?;
    }
    Ok(())
}

fn enforce_relations(ctx: &Ctx, relations: &[Value]) -> R<()> {
    let mut updates = Vec::new();
    for relation in relations {
        let ((driver, ddof), _) = relation_ends(ctx, relation)?;
        let v = pyfloat(ctx, &val(ctx, &driver, ddof)?)?;
        let (root, rdof, rv) = back_solve(ctx, &driver, ddof, v)?;
        updates.extend(relation_updates(ctx, root, rdof, rv)?);
    }
    if !updates.is_empty() {
        apply_joint_values(ctx, updates, None)?;
    }
    Ok(())
}

pub fn joint_set_value_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let mut updates = Vec::new();
    for dof in ["angle", "offset"] {
        let v = arg(a, dof);
        if !v.is_none() {
            let x = pyfloat(ctx, &v)?;
            let (root, rdof, rv) = back_solve(ctx, &inst, dof, x)?;
            updates.extend(relation_updates(ctx, root, rdof, rv)?);
        }
    }
    apply_joint_values(ctx, updates, Some(&inst))?;
    Ok(Value::Bool(true))
}

/// `add_relation_method(inst, relation)`.
fn add_relation(ctx: &Ctx, inst: &Value, relation: &Value) -> R<Value> {
    let rname = type_name(ctx, relation)?;
    let [df, _, nf, _, _] = relation_spec(ctx, relation)?;
    let ((driver, ddof), (driven, ndof)) = relation_ends(ctx, relation)?;
    check_relation_dof(ctx, relation, &driver, ddof, df)?;
    check_relation_dof(ctx, relation, &driven, ndof, nf)?;
    if same(&driven, &driver) && ndof == ddof {
        return Err(Error::value(format!("{rname}: a joint cannot drive its own {ndof}")));
    }
    relation_gain(ctx, relation)?;
    let existing = driven_relation(ctx, &driven, ndof)?;
    if !existing.is_none() {
        return Err(Error::value(format!(
            "{rname}: the {ndof} of {} is already driven by a {}; a joint value can follow only one relation (chain them instead: A drives B, B drives C)",
            joint_label(ctx, &driven)?,
            type_name(ctx, &existing)?
        )));
    }
    let mut stack = vec![(driven.clone(), ndof)];
    while let Some((joint, dof)) = stack.pop() {
        if same(&joint, &driver) && dof == ddof {
            return Err(Error::value(format!(
                "{rname}: relating {} to {} closes a cycle of relations — {} already drives it",
                joint_label(ctx, &driver)?,
                joint_label(ctx, &driven)?,
                joint_label(ctx, &driven)?
            )));
        }
        for (_, j, d) in driven_dofs(ctx, &joint, dof)? {
            stack.push((j, d));
        }
    }
    let mut drives = extra(ctx, &driver, DRIVES)?;
    if drives.is_none() {
        drives = Value::list(vec![]);
        set_extra(ctx, &driver, DRIVES, drives.clone())?;
    }
    let drives_l = list_of(&drives)?;
    drives_l.push(relation.clone());
    let mut driven_by = extra(ctx, &driven, DRIVEN_BY)?;
    if driven_by.is_none() {
        driven_by = rt::map_new(ctx)?;
        set_extra(ctx, &driven, DRIVEN_BY, driven_by.clone())?;
    }
    rt::map_set(ctx, &driven_by, ndof, relation.clone())?;
    let relations = list_of(&get(ctx, inst, "relations")?)?;
    relations.push(relation.clone());
    if let Err(e) = enforce_relations(ctx, std::slice::from_ref(relation)) {
        if e.kind == ErrorKind::Value {
            rt::list_retain(ctx, &drives_l, |r| !same(r, relation))?;
            let relations = list_of(&get(ctx, inst, "relations")?)?;
            rt::list_retain(ctx, &relations, |r| !same(r, relation))?;
            rt::map_del(ctx, &driven_by, ndof)?;
        }
        return Err(e);
    }
    Ok(Value::Bool(true))
}

pub fn add_relation_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    add_relation(ctx, &inst, &arg(a, "relation"))
}

// ------------------------------------------------------------------ connections, ground

/// `placement._FREE_DOFS`.
fn free_dofs(name: &str) -> Option<([bool; 3], &'static str)> {
    Some(match name {
        "RigidJoint" => ([false, false, false], "none"),
        "RevoluteJoint" => ([false, false, false], "z"),
        "SliderJoint" => ([false, false, true], "none"),
        "CylindricalJoint" => ([false, false, true], "z"),
        "PlanarJoint" => ([true, true, false], "z"),
        "BallJoint" => ([false, false, false], "all"),
        "PinSlotJoint" => ([true, false, false], "z"),
        "ScrewJoint" => ([false, false, true], "z"),
        _ => return None,
    })
}

fn rotation_angle(q: Q) -> f64 {
    let v = (sq(q[1]) + sq(q[2]) + sq(q[3])).sqrt();
    2.0 * v.atan2(q[0].abs())
}

fn swing_twist_z(q: Q) -> R<(f64, f64)> {
    let (w, z) = (q[0], q[3]);
    let norm = hypot(&[w, z]);
    if norm < 1e-12 {
        return Ok((0.0, PI));
    }
    let twist = [w / norm, 0.0, 0.0, z / norm];
    let swing = qmul(q, qinv(twist)?);
    Ok((2.0 * twist[3].atan2(twist[0]), rotation_angle(swing)))
}

/// `placement.loop_closure_error(joint, assembly)`.
fn loop_closure_error(ctx: &Ctx, joint: &Value, assembly: &Value) -> R<(f64, f64)> {
    let t = type_name(ctx, joint)?;
    let (free_t, free_r) = free_dofs(&t).ok_or_else(|| Error::type_error(format!("Unsupported joint type '{t}'")))?;
    let frames = component_frames(ctx, assembly)?;
    let p = tf_relative(ctx, &get(ctx, &get(ctx, joint, "parent_anchor")?, "frame")?, &frames)?;
    let c = tf_relative(ctx, &get(ctx, &get(ctx, joint, "child_anchor")?, "frame")?, &frames)?;
    let mut j = compose(invert(p)?, c);
    if truthy(ctx, &val(ctx, joint, "flip")?)? {
        j = compose(j, invert(([0.0; 3], [0.0, 1.0, 0.0, 0.0]))?);
    }
    let mut residual = [0.0; 3];
    for i in 0..3 {
        residual[i] = if free_t[i] { 0.0 } else { j.0[i] };
    }
    let angle_err = match free_r {
        "all" => 0.0,
        "z" => {
            let (twist, err) = swing_twist_z(j.1)?;
            if t == "ScrewJoint" {
                let pitch = pyfloat(ctx, &val(ctx, joint, "pitch")?)?;
                if pitch != 0.0 {
                    let expected = twist / (2.0 * PI) * pitch;
                    let off = py_mod(j.0[2] - expected, pitch)?;
                    let other = pitch - off;
                    residual[2] = if other < off { other } else { off };
                }
            }
            err
        }
        _ => rotation_angle(j.1),
    };
    let pos_err = py_sum(&[residual[0] * residual[0], residual[1] * residual[1], residual[2] * residual[2]]).sqrt();
    Ok((pos_err, angle_err.to_degrees()))
}

/// `placement.check_loop_closure(...)`.
fn check_loop_closure(ctx: &Ctx, joint: &Value, assembly: &Value, pos_tol: &Value, angle_tol: &Value, label: &Value) -> R<()> {
    let (pos_err, angle_err) = loop_closure_error(ctx, joint, assembly)?;
    if ops::gt(&Value::Float(pos_err), pos_tol)? || ops::gt(&Value::Float(angle_err), angle_tol)? {
        let msg = format!(
            "'{}' closes a kinematic loop but its anchors do not meet: '{}' and '{}' are off by {} mm and {}° for a {} (tolerance {} mm / {}°). Both components are already placed, so this joint cannot move either one: check the dimensions around the loop.",
            pystr(ctx, label)?,
            pystr(ctx, &val(ctx, &get(ctx, joint, "parent_anchor")?, "name")?)?,
            pystr(ctx, &val(ctx, &get(ctx, joint, "child_anchor")?, "name")?)?,
            pyformat(ctx, &Value::Float(pos_err), ".3f")?,
            pyformat(ctx, &Value::Float(angle_err), ".3f")?,
            type_name(ctx, joint)?,
            pyformat(ctx, pos_tol, "g")?,
            pyformat(ctx, angle_tol, "g")?,
        );
        return Err(rt::host_error(ctx, "cadbuildr.foundation.placement", "LoopClosureError", ErrorKind::Value, msg));
    }
    Ok(())
}

fn is_placed_in(ctx: &Ctx, owner: &Value, assembly: &Value) -> R<bool> {
    Ok(same(owner, assembly) || !extra(ctx, owner, PLACED_IN)?.is_none())
}

pub fn add_connection_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let connection = arg(a, "connection");
    let pos_tol = arg_or(a, "pos_tol", Value::Float(DEFAULT_POS_TOL));
    let angle_tol = arg_or(a, "angle_tol_deg", Value::Float(DEFAULT_ANGLE_TOL_DEG));
    let joint = get(ctx, &connection, "joint")?;
    let mut closes_loop = false;
    if !joint.is_none() {
        let child_owner = anchor_owner(ctx, &get(ctx, &joint, "child_anchor")?)?;
        let parent_owner = anchor_owner(ctx, &get(ctx, &joint, "parent_anchor")?)?;
        closes_loop = is_placed_in(ctx, &child_owner, &inst)?;
        if closes_loop {
            if !is_placed_in(ctx, &parent_owner, &inst)? {
                return Err(Error::value(format!(
                    "Connection '{}': child component '{}' is already placed but parent '{}' is not. Swap parent_anchor and child_anchor so the joint places the unplaced component.",
                    pystr(ctx, &val(ctx, &connection, "name")?)?,
                    pystr(ctx, &val(ctx, &child_owner, "name")?)?,
                    pystr(ctx, &val(ctx, &parent_owner, "name")?)?
                )));
            }
            validate_joint_limits(ctx, &joint)?;
            let label = val(ctx, &connection, "name")?;
            check_loop_closure(ctx, &joint, &inst, &pos_tol, &angle_tol, &label)?;
        }
    }
    for modifier in iterate(ctx, &get(ctx, &connection, "modifiers")?)? {
        let owner = anchor_owner(ctx, &get(ctx, &modifier, "anchor")?)?;
        if !is_ty(&owner, ty::Part) {
            return Err(Error::value(format!(
                "PartModifier anchor '{}' must belong to a Part, not {}: connections can only modify part geometry.",
                pystr(ctx, &val(ctx, &get(ctx, &modifier, "anchor")?, "name")?)?,
                type_name(ctx, &owner)?
            )));
        }
        let ops_v = get(ctx, &modifier, "operations")?;
        call_method(ctx, &owner, "add_operations", vec![ops_v], vec![])?;
    }
    let mut applied = extra(ctx, &inst, APPLIED_CONNECTIONS)?;
    if applied.is_none() {
        applied = Value::list(vec![]);
        set_extra(ctx, &inst, APPLIED_CONNECTIONS, applied.clone())?;
    }
    list_of(&applied)?.push(connection.clone());
    if joint.is_none() || closes_loop {
        return Ok(Value::Bool(true));
    }
    add_joint(ctx, &inst, &joint)
}

/// `_normalize_vector(value, n)`.
fn normalize_vector(ctx: &Ctx, value: &Value, n: usize) -> R<Vec<f64>> {
    let mut value = value.clone();
    if has_attr(ctx, &value, "tolist")? {
        value = call_method(ctx, &value, "tolist", vec![], vec![])?;
    }
    let Value::List(l) = &value else {
        return Err(Error::type_error("Transform values must be a list-like sequence"));
    };
    let mut out = Vec::new();
    for it in l.items() {
        out.push(pyfloat(ctx, &it)?);
    }
    if out.len() != n {
        return Err(Error::value(format!("Expected {n} values, got {}", out.len())));
    }
    Ok(out)
}

/// `isinstance(v, numbers.Real)`.
fn is_real(ctx: &Ctx, v: &Value) -> R<bool> {
    match v {
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => Ok(true),
        Value::Host(_) if ctx.host().is_some() => {
            let m = rt::host_call(ctx, Callee::Global("importlib", "import_module"), vec![Value::str("numbers")], vec![])?;
            let real = host_builtin(ctx, "getattr", vec![m, Value::str("Real")])?;
            truthy(ctx, &host_builtin(ctx, "isinstance", vec![v.clone(), real])?)
        }
        _ => Ok(false),
    }
}

/// `placement.rotation_from_deg(rot_deg)`.
fn rotation_from_deg(ctx: &Ctx, rot: &Value) -> R<Q> {
    if is_real(ctx, rot)? {
        return Ok(axis_angle([0.0, 0.0, 1.0], pyfloat(ctx, rot)?.to_radians()));
    }
    let mut rot = rot.clone();
    if has_attr(ctx, &rot, "tolist")? {
        rot = call_method(ctx, &rot, "tolist", vec![], vec![])?;
    }
    let mut values = Vec::new();
    for v in iterate(ctx, &rot)? {
        values.push(pyfloat(ctx, &v)?);
    }
    if values.len() != 3 {
        return Err(Error::value(format!(
            "rot_deg must be a number (degrees about +Z) or (rx, ry, rz) in degrees about the fixed X, Y, Z axes; got {} values",
            values.len()
        )));
    }
    let (rx, ry, rz) = (values[0].to_radians(), values[1].to_radians(), values[2].to_radians());
    let q = axis_angle([1.0, 0.0, 0.0], rx);
    let q = qmul(axis_angle([0.0, 1.0, 0.0], ry), q);
    Ok(qmul(axis_angle([0.0, 0.0, 1.0], rz), q))
}

pub fn ground_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let anchor_v = arg(a, "anchor");
    let at = arg(a, "at");
    let rot_deg = arg(a, "rot_deg");
    let quaternion = arg(a, "quaternion");
    if !rot_deg.is_none() && !quaternion.is_none() {
        return Err(Error::type_error("ground: pass either rot_deg= or quaternion=, not both"));
    }
    let position = if !at.is_none() { normalize_vector(ctx, &at, 3)? } else { vec![0.0; 3] };
    let quat: Vec<f64> = if !quaternion.is_none() {
        normalize_vector(ctx, &quaternion, 4)?
    } else if !rot_deg.is_none() {
        rotation_from_deg(ctx, &rot_deg)?.to_vec()
    } else {
        IDQ.to_vec()
    };
    let n = list_of(&get(ctx, &inst, "joints")?)?.len();
    let fr = frame(
        ctx,
        get(ctx, &inst, "frame")?,
        &format!("anchor_ground_{n}_frame"),
        Value::Bool(false),
        float_list(&position),
        float_list(&quat),
    )?;
    let n = list_of(&get(ctx, &inst, "joints")?)?.len();
    let origin = anchor(ctx, fr, Value::str(&format!("ground_{n}")))?;
    set_extra(ctx, &origin, ANCHOR_OWNER, inst.clone())?;
    let flip = bool_param(ctx, Value::Bool(false))?;
    use fld::RigidJoint as J;
    let joint = rt::construct(ctx, ty::RigidJoint, vec![(J::parent_anchor, origin), (J::child_anchor, anchor_v), (J::flip, flip)])?;
    add_joint(ctx, &inst, &joint)
}

// ------------------------------------------------------------------ components

fn fmt_path(path: &[usize]) -> String {
    if path.is_empty() {
        return "root".into();
    }
    path.iter().map(|i| i.to_string()).collect::<Vec<_>>().join("_")
}

/// `_camel_to_snake(name)`: `re.sub(r"(.)([A-Z][a-z]+)", r"\1_\2", name)`, then
/// `re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", s1).lower()`.
fn camel_to_snake(name: &str) -> String {
    let up = |c: char| c.is_ascii_uppercase();
    let low = |c: char| c.is_ascii_lowercase();
    let cs: Vec<char> = name.chars().collect();
    let mut s1 = String::new();
    let mut i = 0;
    while i < cs.len() {
        if cs[i] != '\n' && i + 2 < cs.len() + 0 && up(cs[i + 1]) && low(cs[i + 2]) {
            let mut j = i + 2;
            while j < cs.len() && low(cs[j]) {
                j += 1;
            }
            s1.push(cs[i]);
            s1.push('_');
            s1.extend(&cs[i + 1..j]);
            i = j;
        } else {
            s1.push(cs[i]);
            i += 1;
        }
    }
    let cs: Vec<char> = s1.chars().collect();
    let mut s2 = String::new();
    let mut i = 0;
    while i < cs.len() {
        if i + 1 < cs.len() && (low(cs[i]) || cs[i].is_ascii_digit()) && up(cs[i + 1]) {
            s2.push(cs[i]);
            s2.push('_');
            s2.push(cs[i + 1]);
            i += 2;
        } else {
            s2.push(cs[i]);
            i += 1;
        }
    }
    s2.to_lowercase()
}

fn user_class_slug(component: &Value, base: &str) -> Option<String> {
    let Value::Node(n) = component else { return None };
    let cls = n.class_name();
    if cls == base {
        return None;
    }
    let slug = camel_to_snake(cls);
    if slug.is_empty() {
        None
    } else {
        Some(slug)
    }
}

fn bind_live_fields(ctx: &Ctx, root: &Value, source: &Value, fields: &[&str]) -> R<()> {
    for f in fields {
        let value = get(ctx, source, f)?;
        if !same(&get(ctx, root, f)?, &value) {
            put(ctx, root, f, value)?;
        }
    }
    Ok(())
}

const LIVE_PART_FIELDS: [&str; 4] = ["operations", "planes", "anchors", "interfaces"];
const LIVE_ASSEMBLY_FIELDS: [&str; 4] = ["anchors", "interfaces", "joints", "relations"];

fn sync_material(ctx: &Ctx, root: &Value, source: &Value) -> R<()> {
    let material = extra(ctx, source, MATERIAL)?;
    if !material.is_none() {
        put(ctx, root, "material", material)?;
    }
    let r = extra(ctx, source, LIBRARY_REF)?;
    if !r.is_none() {
        put(ctx, root, "library", r)?;
    }
    Ok(())
}

/// `_inherit_component_source(root, component)`.
fn inherit_component_source(ctx: &Ctx, root: &Value, component: &Value) -> R<()> {
    #[cfg(feature = "pyobj")]
    {
        let meta = extra(ctx, component, DAG_SOURCE)?;
        if truthy(ctx, &meta)? {
            let src = call_method(ctx, &meta, "get", vec![Value::str("src")], vec![])?;
            if truthy(ctx, &src)? {
                set_extra(ctx, root, DAG_SOURCE, Value::dict(vec![(std::sync::Arc::from("src"), src)]))?;
            }
        }
        Ok(())
    }
    #[cfg(not(feature = "pyobj"))]
    {
        let _ = ctx;
        if let (Value::Node(r), Value::Node(c)) = (root, component) {
            if let Some(m) = c.source() {
                if ops::truthy(&m.src).unwrap_or(false) {
                    r.set_source(Some(std::sync::Arc::new(crate::node::SourceMeta { src: m.src.clone(), field_src: vec![] })));
                }
            }
        }
        Ok(())
    }
}

fn sync_name(ctx: &Ctx, root: &Value, source: &Value, default: &str) -> R<()> {
    let name = if has_field(source, "name") { get(ctx, source, "name")? } else { Value::None };
    let value = if has_field(&name, "value") { get(ctx, &name, "value")? } else { Value::None };
    if value.is_none() || ops::eq(ctx, &value, &Value::str(default))? || ops::eq(ctx, &value, &val(ctx, root, "name")?)? {
        return Ok(());
    }
    put(ctx, root, "name", name)?;
    if let Value::Node(r) = root {
        if rt::get_extra(ctx, r, AUTO_SLUG)?.is_some() {
            rt::del_extra(ctx, r, AUTO_SLUG)?;
        }
    }
    Ok(())
}

fn sync_part_root(ctx: &Ctx, root: &Value) -> R<()> {
    let source = extra(ctx, root, SOURCE_COMPONENT)?;
    if source.is_none() {
        return Ok(());
    }
    bind_live_fields(ctx, root, &source, &LIVE_PART_FIELDS)?;
    sync_material(ctx, root, &source)?;
    sync_name(ctx, root, &source, "part0")
}

/// `_convert_component_to_root(component, parent_frame, component_path)`.
pub fn convert_component_to_root(ctx: &Ctx, component: &Value, parent_frame: &Value, path: &[usize]) -> R<Value> {
    let t = match component {
        Value::Node(n) => n.ty,
        _ => return Ok(Value::None),
    };
    if t == ty::PartRoot {
        if !parent_frame.is_none() {
            let cf = get(ctx, component, "frame")?;
            if ops::ne(ctx, &get(ctx, &cf, "top_frame")?, parent_frame)? {
                put(ctx, &get(ctx, component, "frame")?, "top_frame", parent_frame.clone())?;
            }
        }
        sync_part_root(ctx, component)?;
        return Ok(component.clone());
    }
    if t == ty::AssemblyRoot {
        if !parent_frame.is_none() {
            put(ctx, &get(ctx, component, "frame")?, "top_frame", parent_frame.clone())?;
        }
        let source = extra(ctx, component, SOURCE_COMPONENT)?;
        let children = if !source.is_none() {
            let children = iterate(ctx, &get(ctx, &source, "components")?)?;
            bind_live_fields(ctx, component, &source, &LIVE_ASSEMBLY_FIELDS)?;
            sync_material(ctx, component, &source)?;
            sync_name(ctx, component, &source, "assembly0")?;
            let sframe = get(ctx, &source, "frame")?;
            for anchor in iterate(ctx, &get(ctx, &source, "anchors")?)? {
                let af = get(ctx, &anchor, "frame")?;
                if same(&get(ctx, &af, "top_frame")?, &sframe) {
                    put(ctx, &af, "top_frame", get(ctx, component, "frame")?)?;
                }
            }
            children
        } else if !parent_frame.is_none() {
            iterate(ctx, &get(ctx, component, "components")?)?
        } else {
            return Ok(component.clone());
        };
        let mut out = Vec::new();
        let cframe = get(ctx, component, "frame")?;
        for (idx, child) in children.iter().enumerate() {
            let mut p = path.to_vec();
            p.push(idx);
            out.push(convert_component_to_root(ctx, child, &cframe, &p)?);
        }
        put(ctx, component, "components", Value::list(out))?;
        return Ok(component.clone());
    }
    if t == ty::Part {
        let component_id = format!("component_{}", fmt_path(path));
        let frame_v = get(ctx, component, "frame")?;
        let new_top = if !parent_frame.is_none() { parent_frame.clone() } else { get(ctx, &get(ctx, component, "frame")?, "top_frame")? };
        // make_origin_frame_default_frame
        if !new_top.is_none() {
            put(ctx, &frame_v, "top_frame", new_top)?;
        }
        if ops::eq(ctx, &val(ctx, &frame_v, "name")?, &Value::str("origin"))? {
            put(ctx, &frame_v, "name", string_param(ctx, Value::str(&format!("{component_id}_origin")))?)?;
        }
        let mut part_name = get(ctx, component, "name")?;
        let mut auto_slug = None;
        if ops::eq(ctx, &get(ctx, &part_name, "value")?, &Value::str("part0"))? {
            match user_class_slug(component, "Part") {
                Some(slug) => {
                    part_name = string_param(ctx, Value::str(&slug))?;
                    auto_slug = Some(slug);
                }
                None => part_name = string_param(ctx, Value::str(&format!("part_{}", fmt_path(path))))?,
            }
        }
        use fld::PartRoot as P;
        let args = vec![
            (P::frame, get(ctx, component, "frame")?),
            (P::name, part_name),
            (P::operations, get(ctx, component, "operations")?),
            (P::planes, get(ctx, component, "planes")?),
            (P::anchors, get(ctx, component, "anchors")?),
            (P::interfaces, get(ctx, component, "interfaces")?),
            (P::material, extra(ctx, component, MATERIAL)?),
            (P::library, extra(ctx, component, LIBRARY_REF)?),
        ];
        let root = rt::construct(ctx, ty::PartRoot, args)?;
        if let Some(slug) = auto_slug {
            set_extra(ctx, &root, AUTO_SLUG, Value::str(&slug))?;
        }
        set_extra(ctx, &root, SOURCE_COMPONENT, component.clone())?;
        inherit_component_source(ctx, &root, component)?;
        bind_live_fields(ctx, &root, component, &LIVE_PART_FIELDS)?;
        return Ok(root);
    }
    if t == ty::Assembly {
        let original = get(ctx, component, "frame")?;
        let fname = format!("assembly_{}_frame", fmt_path(path));
        let top = if parent_frame.is_none() { get(ctx, &original, "top_frame")? } else { parent_frame.clone() };
        let name_p = string_param(ctx, Value::str(&fname))?;
        let display = bool_param(ctx, val(ctx, &original, "display")?)?;
        let copy = |v: Value| match v {
            Value::List(l) => Value::list(l.items()),
            v => v,
        };
        let position = copy(get(ctx, &original, "position")?);
        let quaternion = copy(get(ctx, &original, "quaternion")?);
        let assembly_frame = {
            use fld::Frame as F;
            rt::construct(
                ctx,
                ty::Frame,
                vec![(F::top_frame, top), (F::name, name_p), (F::display, display), (F::position, position), (F::quaternion, quaternion)],
            )?
        };
        let previous = component_frames(ctx, component)?;
        for anchor in iterate(ctx, &get(ctx, component, "anchors")?)? {
            let af = get(ctx, &anchor, "frame")?;
            let top = get(ctx, &af, "top_frame")?;
            if previous.iter().any(|f| same(&top, f)) {
                put(ctx, &af, "top_frame", assembly_frame.clone())?;
            }
        }
        let mut roots = {
            let r = extra(ctx, component, ROOT_FRAMES)?;
            if r.is_none() {
                vec![]
            } else {
                iterate(ctx, &r)?
            }
        };
        roots.push(assembly_frame.clone());
        set_extra(ctx, component, ROOT_FRAMES, Value::list(roots))?;
        link_frame_aliases(ctx, &original, &assembly_frame)?;
        let mut converted = Vec::new();
        for (idx, c) in iterate(ctx, &get(ctx, component, "components")?)?.iter().enumerate() {
            let mut p = path.to_vec();
            p.push(idx);
            converted.push(convert_component_to_root(ctx, c, &assembly_frame, &p)?);
        }
        let mut name = get(ctx, component, "name")?;
        let mut auto_slug = None;
        if ops::eq(ctx, &get(ctx, &name, "value")?, &Value::str("assembly0"))? {
            match user_class_slug(component, "Assembly") {
                Some(slug) => {
                    name = string_param(ctx, Value::str(&slug))?;
                    auto_slug = Some(slug);
                }
                None => name = string_param(ctx, Value::str(&format!("assy_{}", fmt_path(path))))?,
            }
        }
        use fld::AssemblyRoot as A;
        let args = vec![
            (A::frame, assembly_frame),
            (A::name, name),
            (A::components, Value::list(converted)),
            (A::anchors, get(ctx, component, "anchors")?),
            (A::interfaces, get(ctx, component, "interfaces")?),
            (A::joints, get(ctx, component, "joints")?),
            (A::relations, get(ctx, component, "relations")?),
            (A::material, extra(ctx, component, MATERIAL)?),
            (A::library, extra(ctx, component, LIBRARY_REF)?),
        ];
        let root = rt::construct(ctx, ty::AssemblyRoot, args)?;
        if let Some(slug) = auto_slug {
            set_extra(ctx, &root, AUTO_SLUG, Value::str(&slug))?;
        }
        set_extra(ctx, &root, SOURCE_COMPONENT, component.clone())?;
        inherit_component_source(ctx, &root, component)?;
        bind_live_fields(ctx, &root, component, &LIVE_ASSEMBLY_FIELDS)?;
        return Ok(root);
    }
    Ok(Value::None)
}

/// `_parse_component_tf(tf)`: (translation, quaternion).
fn parse_component_tf(ctx: &Ctx, tf: &Value) -> R<(Option<Vec<f64>>, Option<Vec<f64>>)> {
    if tf.is_none() {
        return Ok((None, None));
    }
    let mut tf = tf.clone();
    if has_attr(ctx, &tf, "get_tf")? {
        let g = host_builtin(ctx, "getattr", vec![tf.clone(), Value::str("get_tf")])?;
        if truthy(ctx, &host_builtin(ctx, "callable", vec![g])?)? {
            tf = call_method(ctx, &tf, "get_tf", vec![], vec![])?;
        }
    }
    let is_dict = match &tf {
        Value::Dict(_) => true,
        Value::Host(_) if ctx.host().is_some() => {
            let dict_t = host_builtin(ctx, "type", vec![Value::dict(vec![])])?;
            truthy(ctx, &host_builtin(ctx, "isinstance", vec![tf.clone(), dict_t])?)?
        }
        _ => false,
    };
    match &tf {
        _ if is_dict => {
            let dget = |k: &str| -> R<Value> {
                match &tf {
                    Value::Dict(d) => Ok(d.get(k).cloned().unwrap_or(Value::None)),
                    _ => call_method(ctx, &tf, "get", vec![Value::str(k)], vec![]),
                }
            };
            let pick = |a: &str, b: &str| -> R<Value> {
                let x = dget(a)?;
                if truthy(ctx, &x)? {
                    Ok(x)
                } else {
                    dget(b)
                }
            };
            let t = pick("translation", "position")?;
            let q = pick("quaternion", "rotation")?;
            let t = if t.is_none() { None } else { Some(normalize_vector(ctx, &t, 3)?) };
            let q = if q.is_none() { None } else { Some(normalize_vector(ctx, &q, 4)?) };
            Ok((t, q))
        }
        Value::List(l) => {
            let items = l.items();
            if items.len() == 3 {
                return Ok((Some(normalize_vector(ctx, &tf, 3)?), None));
            }
            let matrix: Vec<Value> = if items.len() == 4 && items.iter().all(|r| matches!(r, Value::List(_))) {
                items
            } else if items.len() == 16 {
                (0..4).map(|i| Value::list(items[i * 4..i * 4 + 4].to_vec())).collect()
            } else {
                return Ok((None, None));
            };
            let mut m = [[0.0; 3]; 3];
            for (r, row) in matrix.iter().take(3).enumerate() {
                let cells = iterate(ctx, row)?;
                if cells.len() < 3 {
                    return Err(Error::value("setting an array element with a sequence. The requested array has an inhomogeneous shape after 1 dimensions."));
                }
                for c in 0..3 {
                    m[r][c] = pyfloat(ctx, &cells[c])?;
                }
            }
            let mut translation = Vec::new();
            for r in 0..3 {
                let row = rt::index(&Value::list(matrix.clone()), &Value::Int(r))?;
                translation.push(pyfloat(ctx, &rt::index(&row, &Value::Int(3))?)?);
            }
            Ok((Some(translation), Some(rotation_matrix_to_quaternion(m).to_vec())))
        }
        _ => Ok((None, None)),
    }
}

/// `component_root.frame.position = [position[i] + vector[i] for i in range(3)]`.
fn translate_root(ctx: &Ctx, root: &Value, v: &[f64]) -> R<()> {
    let mut out = Vec::new();
    for (i, x) in v.iter().enumerate().take(3) {
        let p = rt::index(&get(ctx, &get(ctx, root, "frame")?, "position")?, &Value::Int(i as i64))?;
        out.push(ops::add(&p, &Value::Float(*x))?);
    }
    put(ctx, &get(ctx, root, "frame")?, "position", Value::list(out))
}

fn rotate_root(ctx: &Ctx, root: &Value, q: &[f64]) -> R<()> {
    let cur = unpack4(ctx, &get(ctx, &get(ctx, root, "frame")?, "quaternion")?)?;
    let r = qmul([q[0], q[1], q[2], q[3]], cur);
    put(ctx, &get(ctx, root, "frame")?, "quaternion", float_list(&r))
}

const UNPLACED_POSE: &str = "_unplaced_pose";

/// `_unplaced(component)`: the component the first time it is placed, else a
/// fresh copy of it as it was before that placement.
fn unplaced(ctx: &Ctx, component: &Value) -> R<Value> {
    let pose_of = |frame: &Value| -> R<(Value, Value)> {
        let copy = |name| -> R<Value> { Ok(Value::list(iterate(ctx, &get(ctx, frame, name)?)?)) };
        Ok((copy("position")?, copy("quaternion")?))
    };
    if extra(ctx, component, PLACED_IN)?.is_none() {
        let (p, q) = pose_of(&get(ctx, component, "frame")?)?;
        set_extra(ctx, component, UNPLACED_POSE, Value::list(vec![p, q]))?;
        return Ok(component.clone());
    }
    let (clone, _) = fresh_copy(ctx, component, &[])?;
    // Placed by a joint, which overwrites the pose: start from the identity.
    let (p, q) = match extra(ctx, component, UNPLACED_POSE)? {
        Value::None => (float_list(&[0.0; 3]), float_list(&IDQ)),
        pose => {
            let items = list_of(&pose)?.items();
            (Value::list(iterate(ctx, &items[0])?), Value::list(iterate(ctx, &items[1])?))
        }
    };
    let frame = get(ctx, &clone, "frame")?;
    put(ctx, &frame, "position", p)?;
    put(ctx, &frame, "quaternion", q)?;
    Ok(clone)
}

/// `add_component_method(inst, component, tf=None, at=None, rot_deg=None)`.
fn add_component(ctx: &Ctx, inst: &Value, component: &Value, tf: &Value, at: &Value, rot_deg: &Value) -> R<Value> {
    if !tf.is_none() && (!at.is_none() || !rot_deg.is_none()) {
        return Err(Error::type_error("add_component: pass either tf= or at=/rot_deg=, not both"));
    }
    let component = &if is_ty(component, ty::Part) || is_ty(component, ty::Assembly) {
        unplaced(ctx, component)?
    } else {
        component.clone()
    };
    let parent = get(ctx, inst, "frame")?;
    let n = list_of(&get(ctx, inst, "components")?)?.len();
    let root = convert_component_to_root(ctx, component, &parent, &[n])?;
    let (translation, quaternion) = if !tf.is_none() {
        parse_component_tf(ctx, tf)?
    } else {
        let t = if !at.is_none() { Some(normalize_vector(ctx, at, 3)?) } else { None };
        let q = if !rot_deg.is_none() { Some(rotation_from_deg(ctx, rot_deg)?.to_vec()) } else { None };
        (t, q)
    };
    if let Some(t) = translation {
        translate_root(ctx, &root, &t)?;
    }
    if let Some(q) = quaternion {
        if q.len() != 4 {
            return Err(Error::value(format!("not enough values to unpack (expected 4, got {})", q.len())));
        }
        rotate_root(ctx, &root, &q)?;
    }
    list_of(&get(ctx, inst, "components")?)?.push(root);
    if is_ty(component, ty::Part) || is_ty(component, ty::Assembly) {
        set_extra(ctx, component, PLACED_IN, inst.clone())?;
    }
    Ok(Value::Bool(true))
}

pub fn add_component_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    add_component(ctx, &inst, &arg(a, "component"), &arg(a, "tf"), &arg(a, "at"), &arg(a, "rot_deg"))
}

// ------------------------------------------------------------------ sketch constraints

pub fn constrain_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let constraints = arg(a, "constraints");
    let items = match &constraints {
        Value::List(l) => l.items(),
        other => vec![other.clone()],
    };
    if get(ctx, &inst, "constraints")?.is_none() {
        put(ctx, &inst, "constraints", Value::list(vec![]))?;
    }
    let l = list_of(&get(ctx, &inst, "constraints")?)?;
    for it in items {
        l.push(it);
    }
    put(ctx, &inst, "solve_status", Value::None)?;
    Ok(Value::Bool(true))
}

// ------------------------------------------------------------------ interfaces (deprecated)

pub fn interface_grid_offset_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let mut out = Vec::new();
    for (n, p) in [("n_x", "pitch_x"), ("n_y", "pitch_y"), ("n_z", "pitch_z")] {
        let k = pyfloat(ctx, &arg_or(a, n, Value::Int(0)))?;
        out.push(Value::Float(k * pyfloat(ctx, &val(ctx, &inst, p)?)?));
    }
    Ok(Value::list(out))
}

pub fn interface_add_constraint_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let component = arg(a, "component");
    let vector = normalize_vector(ctx, &arg(a, "translation"), 3)?;
    let quat = normalize_vector(ctx, &arg_or(a, "quaternion", float_list(&IDQ)), 4)?;
    use fld::FixedTranslationConstraint as C;
    let c = rt::construct(
        ctx,
        ty::FixedTranslationConstraint,
        vec![(C::component, component), (C::translation, float_list(&vector)), (C::quaternion, float_list(&quat))],
    )?;
    list_of(&get(ctx, &inst, "constraints")?)?.push(c);
    Ok(Value::Bool(true))
}

fn interface_place(ctx: &Ctx, inst: &Value, component: Value, nx: Value, ny: Value, nz: Value) -> R<Value> {
    let grid = get(ctx, inst, "grid")?;
    let offset = call_method(ctx, &grid, "offset", vec![], vec![("n_x", nx), ("n_y", ny), ("n_z", nz)])?;
    call_method(ctx, inst, "add_constraint", vec![], vec![("component", component), ("translation", offset)])
}

pub fn interface_place_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let z = Value::Int(0);
    interface_place(ctx, &inst, arg(a, "component"), arg_or(a, "n_x", z.clone()), arg_or(a, "n_y", z.clone()), arg_or(a, "n_z", z))
}

pub fn interface_clip_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let z = Value::Int(0);
    interface_place(ctx, &inst, arg(a, "component"), arg_or(a, "n_x", z.clone()), arg_or(a, "n_y", z), arg_or(a, "n_z", Value::Int(1)))
}

pub fn interface_apply_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let assembly = arg(a, "assembly");
    for constraint in iterate(ctx, &get(ctx, &inst, "constraints")?)? {
        let comp = get(ctx, &constraint, "component")?;
        let t = Value::list(iterate(ctx, &get(ctx, &constraint, "translation")?)?);
        let q = Value::list(iterate(ctx, &get(ctx, &constraint, "quaternion")?)?);
        let tf = Value::dict(vec![(std::sync::Arc::from("translation"), t), (std::sync::Arc::from("quaternion"), q)]);
        call_method(ctx, &assembly, "add_component", vec![comp], vec![("tf", tf)])?;
    }
    Ok(Value::Bool(true))
}

// ------------------------------------------------------------------ assembly patterns (assembly_patterns.py)

fn check_count(ctx: &Ctx, count: &Value, label: &str) -> R<i64> {
    let bad = || -> R<Error> {
        Ok(Error::value(format!("{label}: count must be a positive integer, got {}", pyrepr(ctx, count)?)))
    };
    if matches!(count, Value::Bool(_)) {
        return Err(bad()?);
    }
    let i = pyint(ctx, count)?;
    if ops::ne(ctx, &i, count)? || ops::lt(count, &Value::Int(1))? {
        return Err(bad()?);
    }
    match pyint(ctx, count)? {
        Value::Int(i) => Ok(i),
        _ => Err(Error::new(ErrorKind::Overflow, "count too large")),
    }
}

/// `math_utils.unit_vector(v, label)`.
fn unit_vector(ctx: &Ctx, v: &Value, label: &str) -> R<V3> {
    let items = iterate(ctx, v)?;
    let mut arr = Vec::new();
    for c in &items {
        arr.push(pyfloat(ctx, c)?);
    }
    if arr.len() != 3 {
        return Err(Error::value(format!("{label} must have exactly 3 components, got {}", arr.len())));
    }
    let norm = (arr[0] * arr[0] + arr[1] * arr[1] + arr[2] * arr[2]).sqrt();
    if norm < 1e-12 {
        return Err(Error::value(format!("{label} must be a non-zero direction, got {}", pyrepr(ctx, &Value::list(items))?)));
    }
    Ok([arr[0] / norm, arr[1] / norm, arr[2] / norm])
}

/// `_source(component)`.
fn pattern_source(ctx: &Ctx, component: &Value) -> R<Value> {
    let s = extra(ctx, component, SOURCE_COMPONENT)?;
    let source = if truthy(ctx, &s)? { s } else { component.clone() };
    if !(is_ty(&source, ty::Part) || is_ty(&source, ty::Assembly)) {
        return Err(Error::type_error(format!("Patterns take a Part or an Assembly, got {}", type_name(ctx, component)?)));
    }
    Ok(source)
}

/// `_fresh_copy(component, extra)`.
fn fresh_copy(ctx: &Ctx, component: &Value, extras: &[Value]) -> R<(Value, Vec<Value>)> {
    let mut pinned = Vec::new();
    for f in component_frames(ctx, component)? {
        let mut cursor = get(ctx, &f, "top_frame")?;
        while !cursor.is_none() {
            pinned.push(cursor.clone());
            cursor = get(ctx, &cursor, "top_frame")?;
        }
    }
    let placed_in = extra(ctx, component, PLACED_IN)?;
    if !placed_in.is_none() {
        pinned.push(placed_in);
    }
    let mut values = vec![component.clone()];
    values.extend(extras.iter().cloned());
    let mut out = rt::deep_copy(ctx, &values, &pinned)?;
    let clone = out.remove(0);
    if let Value::Node(c) = &clone {
        rt::del_extra(ctx, c, PLACED_IN)?;
    }
    Ok((clone, out))
}

fn placing_joint(ctx: &Ctx, component: &Value, assembly: &Value) -> R<Value> {
    for joint in iterate(ctx, &get(ctx, assembly, "joints")?)? {
        let root = extra(ctx, &joint, JOINT_CHILD_ROOT)?;
        if !root.is_none() && (same(&root, component) || same(&extra(ctx, &root, SOURCE_COMPONENT)?, component)) {
            return Ok(joint);
        }
    }
    Ok(Value::None)
}

fn root_of(ctx: &Ctx, component: &Value, assembly: &Value) -> R<Value> {
    for child in iterate(ctx, &get(ctx, assembly, "components")?)? {
        if same(&child, component) || same(&extra(ctx, &child, SOURCE_COMPONENT)?, component) {
            return Ok(child);
        }
    }
    Err(Error::value(format!(
        "'{}' is not a component of '{}'",
        pystr(ctx, &val(ctx, component, "name")?)?,
        pystr(ctx, &val(ctx, assembly, "name")?)?
    )))
}

/// `{name: getattr(obj, name) for name in type(obj).model_fields}`.
fn model_fields(ctx: &Ctx, obj: &Value) -> R<Vec<(String, Value)>> {
    let Value::Node(n) = obj else { return Err(Error::type_error("not a model")) };
    let mut out = Vec::new();
    for (i, fi) in n.info().fields.iter().enumerate() {
        out.push((fi.name.to_string(), rt::getattr(ctx, n, i as crate::schema::FieldIdx)?));
    }
    for (k, v) in n.extra() {
        out.push((k.to_string(), v));
    }
    Ok(out)
}

/// `type(joint)(parent_anchor=…, child_anchor=…, **other fields)`.
fn copy_joint(ctx: &Ctx, joint: &Value, parent_anchor: Value, child_anchor: Value) -> R<Value> {
    let fields: Vec<(String, Value)> =
        model_fields(ctx, joint)?.into_iter().filter(|(k, _)| k != "parent_anchor" && k != "child_anchor").collect();
    let mut kwargs: Vec<(&str, Value)> = vec![("parent_anchor", parent_anchor), ("child_anchor", child_anchor)];
    for (k, v) in &fields {
        kwargs.push((k.as_str(), v.clone()));
    }
    rt::host_call(ctx, Callee::TypeOf(joint), vec![], kwargs)
}

fn add_joint_copy(ctx: &Ctx, assembly: &Value, joint: &Value, copy: &Value) -> R<()> {
    add_joint(ctx, assembly, copy)?;
    let mut driving = Vec::new();
    for relation in iterate(ctx, &get(ctx, assembly, "relations")?)? {
        let (_, (driven, _)) = relation_ends(ctx, &relation)?;
        if same(&driven, joint) {
            driving.push(relation);
        }
    }
    for relation in driving {
        let t = type_name(ctx, &relation)?;
        let [df, _, nf, _, _] = spec_of(&t).ok_or_else(|| Error::new(ErrorKind::Key, format!("'{t}'")))?;
        let mut fields = model_fields(ctx, &relation)?;
        let setf = |fields: &mut Vec<(String, Value)>, k: &str, v: Value| {
            match fields.iter_mut().find(|(n, _)| n == k) {
                Some(e) => e.1 = v,
                None => fields.push((k.to_string(), v)),
            }
        };
        if get(ctx, &relation, nf)?.is_none() {
            setf(&mut fields, df, copy.clone());
        } else {
            setf(&mut fields, nf, copy.clone());
            let d = fields.iter().find(|(n, _)| n == df).map(|(_, v)| v.clone()).unwrap_or(Value::None);
            if same(&d, joint) {
                setf(&mut fields, df, copy.clone());
            }
        }
        let kwargs: Vec<(&str, Value)> = fields.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
        let new_rel = rt::host_call(ctx, Callee::TypeOf(&relation), vec![], kwargs)?;
        add_relation(ctx, assembly, &new_rel)?;
    }
    Ok(())
}

fn require_placed_in(ctx: &Ctx, component: &Value, assembly: &Value, label: &str) -> R<()> {
    if !same(&extra(ctx, component, PLACED_IN)?, assembly) {
        return Err(Error::value(format!(
            "{label}: place '{}' in this assembly first (add_component or add_joint); the pattern copies it from there",
            pystr(ctx, &val(ctx, component, "name")?)?
        )));
    }
    Ok(())
}

fn place_copies(ctx: &Ctx, assembly: &Value, component: &Value, steps: &[Tf], label: &str) -> R<Value> {
    let component = pattern_source(ctx, component)?;
    require_placed_in(ctx, &component, assembly, label)?;
    let mut instances = vec![component.clone()];
    let joint = placing_joint(ctx, &component, assembly)?;
    if joint.is_none() {
        let pf = placement_frame(ctx, &component, assembly)?;
        let mut seed_t = Vec::new();
        for x in iterate(ctx, &get(ctx, &pf, "position")?)? {
            seed_t.push(x);
        }
        let pf = placement_frame(ctx, &component, assembly)?;
        let seed_q = iterate(ctx, &get(ctx, &pf, "quaternion")?)?;
        for step in steps {
            let (clone, _) = fresh_copy(ctx, &component, &[])?;
            call_method(ctx, assembly, "add_component", vec![clone.clone()], vec![])?;
            let root = root_of(ctx, &clone, assembly)?;
            let st = floats_at(ctx, &Value::list(seed_t.clone()), 3)?;
            let tf = compose(*step, ([st[0], st[1], st[2]], unpack4(ctx, &Value::list(seed_q.clone()))?));
            put(ctx, &get(ctx, &root, "frame")?, "position", float_list(&tf.0))?;
            put(ctx, &get(ctx, &root, "frame")?, "quaternion", float_list(&tf.1))?;
            instances.push(clone);
        }
        return Ok(Value::list(instances));
    }
    let anchor_tf = parent_anchor_tf(ctx, &joint, assembly)?;
    for step in steps {
        let local = compose(invert(anchor_tf)?, compose(*step, anchor_tf));
        let base = get(ctx, &joint, "parent_anchor")?;
        let cand = format!("{}_{label}", pystr(ctx, &val(ctx, &base, "name")?)?);
        let dn = unique_derived_anchor_name(ctx, &base, &cand)?;
        let parent = make_child_anchor(ctx, &base, &dn, &float_list(&local.0), &float_list(&local.1))?;
        let ca = get(ctx, &joint, "child_anchor")?;
        let (clone, mut ex) = fresh_copy(ctx, &component, &[ca])?;
        let child_anchor = ex.remove(0);
        let cj = copy_joint(ctx, &joint, parent, child_anchor)?;
        add_joint_copy(ctx, assembly, &joint, &cj)?;
        instances.push(clone);
    }
    Ok(Value::list(instances))
}

pub fn assembly_linear_pattern_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let count = check_count(ctx, &arg(a, "count"), "linear_pattern")?;
    let u = unit_vector(ctx, &arg(a, "direction"), "direction")?;
    let spacing = pyfloat(ctx, &arg(a, "spacing"))?;
    let step = [u[0] * spacing, u[1] * spacing, u[2] * spacing];
    let mut steps = Vec::new();
    for i in 1..count {
        let k = i as f64;
        steps.push(([step[0] * k, step[1] * k, step[2] * k], IDQ));
    }
    place_copies(ctx, &inst, &arg(a, "component"), &steps, "linear")
}

pub fn assembly_polar_pattern_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let count = check_count(ctx, &arg(a, "count"), "polar_pattern")?;
    let angle_deg = arg_or(a, "angle_deg", Value::Float(360.0));
    let axis = arg_or(a, "axis", float_list(&[0.0, 0.0, 1.0]));
    let center = arg_or(a, "center", float_list(&[0.0, 0.0, 0.0]));
    let about = arg(a, "about");
    let (origin, axis_dir): (Vec<f64>, Value) = if !about.is_none() {
        if !is_ty(&about, ty::Anchor) {
            return Err(Error::type_error(format!("polar_pattern: about must be an Anchor, got {}", type_name(ctx, &about)?)));
        }
        let frames = component_frames(ctx, &inst)?;
        let at = match tf_relative(ctx, &get(ctx, &about, "frame")?, &frames) {
            Ok(t) => t,
            Err(e) if e.kind == ErrorKind::Value => {
                return Err(Error::value(format!(
                    "polar_pattern: anchor '{}' is not placed in '{}'",
                    pystr(ctx, &val(ctx, &about, "name")?)?,
                    pystr(ctx, &val(ctx, &inst, "name")?)?
                )))
            }
            Err(e) => return Err(e),
        };
        (at.0.to_vec(), float_list(&qrot(at.1, [0.0, 0.0, 1.0])))
    } else {
        let mut o = Vec::new();
        for c in iterate(ctx, &center)? {
            o.push(pyfloat(ctx, &c)?);
        }
        (o, Value::list(iterate(ctx, &axis)?))
    };
    let axis_dir = unit_vector(ctx, &axis_dir, "axis")?;
    let span = pyfloat(ctx, &angle_deg)?.to_radians();
    let step = if isclose(span.abs(), 2.0 * PI) { span / count as f64 } else { span / (count - 1).max(1) as f64 };
    let o = |i: usize| origin.get(i).copied().unwrap_or(f64::NAN);
    let to_origin: Tf = ([-o(0), -o(1), -o(2)], IDQ);
    let back: Tf = ([o(0), o(1), o(2)], IDQ);
    let mut steps = Vec::new();
    for i in 1..count {
        if origin.len() < 3 {
            return Err(Error::new(ErrorKind::Index, "list index out of range"));
        }
        let spin: Tf = ([0.0; 3], axis_angle(axis_dir, i as f64 * step));
        steps.push(compose(back, compose(spin, to_origin)));
    }
    place_copies(ctx, &inst, &arg(a, "component"), &steps, "polar")
}

pub fn assembly_replicate_method(ctx: &Ctx, this: Option<&NodeRef>, a: &Args) -> R<Value> {
    let inst = node_v(super::this(this)?);
    let onto = iterate(ctx, &arg(a, "onto"))?;
    let mut child_anchor = arg(a, "child_anchor");
    let flip = arg_or(a, "flip", Value::Bool(true));
    if onto.is_empty() {
        return Err(Error::value("replicate: onto is empty — pass the anchors to place copies on"));
    }
    let component = pattern_source(ctx, &arg(a, "component"))?;
    let placed_in = extra(ctx, &component, PLACED_IN)?;
    let (joint, targets) = if placed_in.is_none() {
        if child_anchor.is_none() {
            return Err(Error::value(format!(
                "replicate: '{}' is not placed yet — pass child_anchor= (the anchor of the component that mates onto each anchor of onto)",
                pystr(ctx, &val(ctx, &component, "name")?)?
            )));
        }
        if matches!(child_anchor, Value::Str(_)) {
            child_anchor = call_method(ctx, &component, "anchor", vec![child_anchor.clone()], vec![])?;
        }
        let flip = bool_param(ctx, Value::Bool(truthy(ctx, &flip)?))?;
        use fld::RigidJoint as J;
        let template = rt::construct(
            ctx,
            ty::RigidJoint,
            vec![(J::parent_anchor, onto[0].clone()), (J::child_anchor, child_anchor.clone()), (J::flip, flip)],
        )?;
        add_joint(ctx, &inst, &template)?;
        (template, onto[1..].to_vec())
    } else {
        if !same(&placed_in, &inst) {
            return Err(Error::value(format!(
                "replicate: '{}' is placed in another assembly ('{}')",
                pystr(ctx, &val(ctx, &component, "name")?)?,
                pystr(ctx, &val(ctx, &placed_in, "name")?)?
            )));
        }
        if !child_anchor.is_none() {
            return Err(Error::value(
                "replicate: child_anchor is only for a component that is not placed yet; a jointed component reuses its joint's anchors",
            ));
        }
        let joint = placing_joint(ctx, &component, &inst)?;
        if joint.is_none() {
            return Err(Error::value(format!(
                "replicate: '{}' was placed with add_component, not a joint — replicate needs the joint to repeat (or pass an unplaced component with child_anchor=)",
                pystr(ctx, &val(ctx, &component, "name")?)?
            )));
        }
        let pa = get(ctx, &joint, "parent_anchor")?;
        let targets: Vec<Value> = onto.iter().filter(|x| !same(x, &pa)).cloned().collect();
        (joint, targets)
    };
    let mut instances = vec![component.clone()];
    for anchor in targets {
        let ca = get(ctx, &joint, "child_anchor")?;
        let (clone, mut ex) = fresh_copy(ctx, &component, &[ca])?;
        let clone_anchor = ex.remove(0);
        let cj = copy_joint(ctx, &joint, anchor, clone_anchor)?;
        add_joint_copy(ctx, &inst, &joint, &cj)?;
        instances.push(clone);
    }
    Ok(Value::list(instances))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn snake() {
        assert_eq!(camel_to_snake("TableLeg"), "table_leg");
        assert_eq!(camel_to_snake("HTTPServer"), "http_server");
        assert_eq!(camel_to_snake("A"), "a");
        assert_eq!(camel_to_snake("MyPart2B"), "my_part2_b");
    }

    #[test]
    fn neumaier_sum() {
        assert_eq!(py_sum(&[1e100, 1.0, -1e100]), 1.0);
        assert_eq!(py_sum(&[0.1, 0.2, 0.3]), 0.6);
    }
}
