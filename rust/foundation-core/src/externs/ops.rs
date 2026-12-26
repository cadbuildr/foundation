//! Part / operation / plane methods: add_operation, extrude, fillet, patterns,
//! planes, translate / rotate (`compute_functions.py`, `math_utils.py`).
//!
//! The ports follow the Python implementations step by step: same nodes built
//! in the same order with the same constructor arguments, same float
//! operations in the same order. An input the port does not model (a numpy
//! array, a string where a number goes, a call that raises one of the
//! extern's own errors, …) is detected before anything is changed and the call
//! goes to the Python implementation instead ([`host`]), so its result and its
//! error stay exactly Python's.

use super::{this, ExternImpl};
use crate::gen::{ext, fld, ty};
use crate::node::NodeRef;
use crate::ops;
use crate::rt::{self, Ctx, Error, ErrorKind, R};
use crate::schema::{extern_info, type_info, ExternId, FieldIdx, MethodBody, TypeId};
use crate::value::Value;

/// The Rust ports in this file, by schema name.
pub fn ported(name: &str) -> Option<ExternImpl> {
    use ExternImpl::*;
    Some(match name {
        "add_operation_method" => Method(add_operation_method),
        "add_operations_method" => Method(add_operations_method),
        "translate_method" => Method(translate_method),
        "paint_method" => Method(paint_method),
        "translate_x_method" => Method(translate_x_method),
        "translate_y_method" => Method(translate_y_method),
        "translate_z_method" => Method(translate_z_method),
        "rotate_method" => Method(rotate_method),
        "get_parallel_plane_method" => Method(get_parallel_plane_method),
        "get_angle_plane_from_axis_method" => Method(get_angle_plane_from_axis_method),
        "extrusion_start_face_plane" => Method(extrusion_start_face_plane),
        "extrusion_end_face_plane" => Method(extrusion_end_face_plane),
        "get_origin_planes_method" => Method(get_origin_planes_method),
        "get_plane_x_axis" => Method(get_plane_x_axis),
        "get_plane_y_axis" => Method(get_plane_y_axis),
        "get_plane_z_axis" => Method(get_plane_z_axis),
        "part_extrude_method" => Method(part_extrude_method),
        "part_cut_extrude_method" => Method(part_cut_extrude_method),
        "part_revolve_method" => Method(part_revolve_method),
        "part_fillet_method" => Method(part_fillet_method),
        "part_fillet_edges_method" => Method(part_fillet_edges_method),
        "part_chamfer_method" => Method(part_chamfer_method),
        "part_chamfer_edges_method" => Method(part_chamfer_edges_method),
        "part_chamfer_vertices_method" => Method(part_chamfer_vertices_method),
        "part_shell_method" => Method(part_shell_method),
        "part_linear_pattern_method" => Method(part_linear_pattern_method),
        "part_polar_pattern_method" => Method(part_polar_pattern_method),
        "part_curve_pattern_method" => Method(part_curve_pattern_method),
        "part_delete_bodies_method" => Method(part_delete_bodies_method),
        "part_keep_bodies_method" => Method(part_keep_bodies_method),
        // Not ported (host state): paint_method (module counter + `_material`
        // instance attribute), get_plane_factory (a Python PlaneFactory),
        // to_dag_method (Python DAG serializer).
        _ => return None,
    })
}

// ------------------------------------------------------------------ helpers

/// Outcome of a port: a value, or "let Python do it" (nothing changed yet).
type Out = R<Option<Value>>;

/// Run the Python implementation of extern `x` with the same arguments: the
/// port met an input it does not model. Only called before any side effect.
fn host(ctx: &Ctx, x: ExternId, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let m = inst
        .and_then(|n| n.info().methods.iter().find(|m| matches!(m.body, MethodBody::Extern(e) if e == x)))
        .ok_or_else(|| Error::unsupported(format!("{}: no method", extern_info(x).name)))?;
    let h = ctx
        .host()
        .ok_or_else(|| Error::unsupported(format!("{} needs the host runtime for these arguments", extern_info(x).name)))?;
    {
        // The call is counted as a host call, not a Rust one.
        let mut c = ctx.calls.borrow_mut();
        let e = c.entry(x).or_insert((0, 0));
        e.0 = e.0.saturating_sub(1);
        e.1 += 1;
    }
    let named: Vec<(&'static str, Value)> = m.params.iter().map(|p| p.name).zip(args.iter().cloned()).collect();
    h.call_method(ctx, x, inst, &named)
}

/// Run a port, deferring to Python when it says so.
fn run(ctx: &Ctx, x: ExternId, inst: Option<&NodeRef>, args: &[Value], f: impl FnOnce() -> Out) -> R<Value> {
    match f()? {
        Some(v) => Ok(v),
        None => host(ctx, x, inst, args),
    }
}

/// `R<T>` whose `Unsupported` errors (Python int beyond 64 bits) mean "defer".
fn soft<T>(r: R<T>) -> R<Option<T>> {
    match r {
        Ok(v) => Ok(Some(v)),
        Err(e) if e.kind == ErrorKind::Unsupported => Ok(None),
        Err(e) => Err(e),
    }
}

macro_rules! need {
    ($e:expr) => {
        match $e {
            Some(v) => v,
            None => return Ok(None),
        }
    };
}

/// A Python real number (`bool`, `int`, `float`) as `float(x)` gives it.
fn real(v: &Value) -> Option<f64> {
    match v {
        Value::Bool(_) | Value::Int(_) | Value::Float(_) => v.as_f64(),
        _ => None,
    }
}

fn is_real(v: &Value) -> bool {
    real(v).is_some()
}

fn items(v: &Value) -> Option<Vec<Value>> {
    match v {
        Value::List(l) => Some(l.items()),
        _ => None,
    }
}

fn floats(v: Vec<f64>) -> Value {
    Value::list(v.into_iter().map(Value::Float).collect())
}

fn node_of(v: &Value, t: TypeId) -> bool {
    matches!(v, Value::Node(n) if n.ty == t)
}

fn me(n: &NodeRef) -> Value {
    Value::Node(n.clone())
}

fn string_param(ctx: &Ctx, s: Value) -> R<Value> {
    rt::construct(ctx, ty::StringParameter, vec![(fld::StringParameter::value, s)])
}

fn bool_param(ctx: &Ctx, b: bool) -> R<Value> {
    rt::construct(ctx, ty::BoolParameter, vec![(fld::BoolParameter::value, Value::Bool(b))])
}

/// `T(*pos, **kw)` from Python: keyword fields, then the positional ones
/// (`map_positional` of the binding: a single argument fills the first
/// positional field; a list field wraps a non-list argument).
fn new(ctx: &Ctx, t: TypeId, pos: Vec<Value>, kw: Vec<(&str, Value)>) -> R<Value> {
    let info = type_info(t);
    let mut given: Vec<Option<Value>> = vec![None; info.fields.len()];
    for (k, v) in kw {
        let f = info.field_index(k).unwrap_or_else(|| panic!("{}.{k}: no such field", info.name));
        given[f as usize] = Some(v);
    }
    let wrap = |f: FieldIdx, a: Value| -> Value {
        if info.field(f).ty.list && !matches!(a, Value::List(_)) {
            Value::list(vec![a])
        } else {
            a
        }
    };
    if pos.len() == 1 {
        let f = info.positional[0];
        given[f as usize] = Some(wrap(f, pos.into_iter().next().unwrap()));
    } else if !pos.is_empty() {
        let rest: Vec<FieldIdx> = (0..info.fields.len() as FieldIdx).filter(|f| !info.positional.contains(f)).collect();
        for (i, a) in pos.into_iter().enumerate() {
            if i < info.positional.len() {
                let f = info.positional[i];
                given[f as usize] = Some(wrap(f, a));
            } else if let Some(&f) = rest.get(i - info.positional.len()) {
                given[f as usize] = Some(a);
            }
        }
    }
    let args = given.into_iter().enumerate().filter_map(|(i, v)| v.map(|v| (i as FieldIdx, v))).collect();
    rt::construct(ctx, t, args)
}

/// `x ** 2` (int: exact; float: C `pow`, as `float.__pow__`).
fn square(v: &Value) -> R<Value> {
    match v {
        Value::Float(f) => Ok(Value::Float(f.powf(std::hint::black_box(2.0)))),
        _ => ops::mul(v, v),
    }
}

/// `math_utils.axis_angle_to_quaternion` (axis: first three items, real numbers).
fn axis_angle_to_quaternion(axis: &[Value], angle: &Value) -> R<Vec<Value>> {
    let sum = ops::add(&ops::add(&square(&axis[0])?, &square(&axis[1])?)?, &square(&axis[2])?)?;
    let length = real(&sum).unwrap().sqrt();
    if length == 0.0 {
        return Ok([1.0, 0.0, 0.0, 0.0].into_iter().map(Value::Float).collect());
    }
    let l = Value::Float(length);
    let (nx, ny, nz) = (ops::div(&axis[0], &l)?, ops::div(&axis[1], &l)?, ops::div(&axis[2], &l)?);
    let half = real(&ops::div(angle, &Value::Int(2))?).unwrap();
    let sin_half = Value::Float(half.sin());
    let cos_half = half.cos();
    Ok(vec![Value::Float(cos_half), ops::mul(&nx, &sin_half)?, ops::mul(&ny, &sin_half)?, ops::mul(&nz, &sin_half)?])
}

/// `math_utils.quaternion_multiply` on floats.
fn quaternion_multiply(q1: [f64; 4], q2: [f64; 4]) -> [f64; 4] {
    let [w1, x1, y1, z1] = q1;
    let [w2, x2, y2, z2] = q2;
    [
        w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2,
        w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2,
        w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2,
        w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2,
    ]
}

/// A list of exactly `n` real numbers (`a, b, c, d = q`), as floats.
fn reals_exact<const N: usize>(v: &Value) -> Option<[f64; N]> {
    let it = items(v)?;
    if it.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(it.iter()) {
        *o = real(x)?;
    }
    Some(out)
}

/// The first `n` items of a list of at least `n` real numbers (`v[i]` for i < n).
fn reals_prefix(v: &Value, n: usize) -> Option<Vec<Value>> {
    let it = items(v)?;
    if it.len() < n || !it[..n].iter().all(is_real) {
        return None;
    }
    Some(it[..n].to_vec())
}

// ------------------------------------------------------------------ add_operation

/// `_fully_expand_operation`.
fn fully_expand(ctx: &Ctx, op: Value) -> R<Value> {
    let mut op = op;
    for _ in 0..100 {
        match &op {
            Value::Node(n) if n.info().expand.is_some() => op = rt::expand(ctx, n)?,
            _ => return Ok(op),
        }
    }
    Err(Error::value(format!(
        "Operation {} did not reduce to a non-expandable node after 100 expansions; possible expansion cycle.",
        op.type_name()
    )))
}

/// A BooleanOperation replaces the running solid: warn when operations already
/// in the part are not among its inputs (transitively), as their geometry is lost.
fn warn_if_boolean_drops(ctx: &Ctx, existing: &[Value], op: &Value) {
    if existing.is_empty() || !node_of(op, ty::BooleanOperation) {
        return;
    }
    let (mut inputs, mut stack) = (std::collections::HashSet::new(), vec![op.clone()]);
    while let Some(v) = stack.pop() {
        match v {
            Value::List(l) => stack.extend(l.items()),
            Value::Node(n) if inputs.insert(n.ptr()) => {
                stack.extend(["target", "tools", "shape", "solid"].iter().filter_map(|f| rt::attr(ctx, &me(&n), f).ok()));
            }
            _ => {}
        }
    }
    let dropped: Vec<String> = existing.iter().filter(|v| !matches!(v, Value::Node(n) if inputs.contains(&n.ptr()))).map(|v| v.type_name()).collect();
    if !dropped.is_empty() {
        ctx.warn(&format!(
            "Warning: BooleanOperation replaces the solid built so far; {} earlier operation(s) ({}) are not among its inputs and are dropped. Pass them as target/tools, or add them after the BooleanOperation.",
            dropped.len(),
            dropped.join(", ")
        ));
    }
}

/// `Part.add_operation`: expand, append.
pub fn add_operation_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    run(ctx, ext::add_operation_method, inst, args, || {
        let n = this(inst)?;
        let list = need!(rt::attr(ctx, &me(n), "operations")?.as_list().cloned());
        warn_if_boolean_drops(ctx, &list.items(), &args[0]);
        let op = fully_expand(ctx, args[0].clone())?;
        list.push(op);
        Ok(Some(Value::Bool(true)))
    })
}

/// `Part.add_operations`.
pub fn add_operations_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    run(ctx, ext::add_operations_method, inst, args, || {
        let n = this(inst)?;
        let src = need!(args[0].as_list().cloned());
        let list = need!(rt::attr(ctx, &me(n), "operations")?.as_list().cloned());
        // `for operation in operations`: a live iteration, as Python's.
        let mut i = 0;
        while let Some(op) = src.get(i) {
            warn_if_boolean_drops(ctx, &list.items(), &op);
            let op = fully_expand(ctx, op)?;
            list.push(op);
            i += 1;
        }
        Ok(Some(Value::Bool(true)))
    })
}

/// `inst.operations` is truthy (`if not inst.operations: raise …`).
fn has_operations(ctx: &Ctx, n: &NodeRef) -> R<bool> {
    ops::truthy(&rt::attr(ctx, &me(n), "operations")?)
}

/// A Part shortcut that builds an operation.
fn part_run(ctx: &Ctx, x: ExternId, inst: Option<&NodeRef>, args: &[Value], f: impl FnOnce(&NodeRef) -> Out) -> R<Value> {
    let n = this(inst)?;
    run(ctx, x, inst, args, || f(n))
}

/// `inst.add_operation(op); return op`.
fn add(ctx: &Ctx, n: &NodeRef, op: Value) -> Out {
    rt::call_method(ctx, &me(n), "add_operation", vec![("operation", op.clone())])?;
    Ok(Some(op))
}

// ------------------------------------------------------------------ translate / rotate

/// `translate_method` with `[float(t[i]) for i in range(3)]` already taken.
fn translate_by(ctx: &Ctx, n: &NodeRef, v: [f64; 3]) -> Out {
    let frame = rt::attr(ctx, &me(n), "frame")?;
    let Value::Node(fr) = &frame else { return Ok(None) };
    let pos = need!(reals_prefix(&rt::attr(ctx, &frame, "position")?, 3));
    let new: Vec<f64> = (0..3).map(|i| real(&pos[i]).unwrap() + v[i]).collect();
    let f = need!(fr.info().field_index("position"));
    rt::setattr(ctx, fr, f, floats(new))?;
    Ok(Some(Value::Bool(true)))
}

/// `Part.translate` / `Assembly.translate`: move the frame.
pub fn translate_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    run(ctx, ext::translate_method, inst, args, || {
        let t: [f64; 3] = need!(reals_exact(&args[0]));
        translate_by(ctx, this(inst)?, t)
    })
}

fn translate_axis(ctx: &Ctx, x: ExternId, inst: Option<&NodeRef>, args: &[Value], i: usize) -> R<Value> {
    run(ctx, x, inst, args, || {
        let mut t = [0.0; 3];
        t[i] = need!(real(&args[0]));
        translate_by(ctx, this(inst)?, t)
    })
}

pub fn translate_x_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    translate_axis(ctx, ext::translate_x_method, inst, args, 0)
}
pub fn translate_y_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    translate_axis(ctx, ext::translate_y_method, inst, args, 1)
}
pub fn translate_z_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    translate_axis(ctx, ext::translate_z_method, inst, args, 2)
}

/// `Part.rotate(angle, axis)`: pre-multiply the frame quaternion.
pub fn rotate_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    run(ctx, ext::rotate_method, inst, args, || {
        let n = this(inst)?;
        let (mut angle, mut axis) = (&args[0], &args[1]);
        // Backward compatibility: rotate(axis, angle).
        if is_real(axis) && matches!(angle, Value::List(_)) {
            std::mem::swap(&mut angle, &mut axis);
        }
        if !is_real(angle) {
            return Ok(None);
        }
        let ax = need!(reals_prefix(axis, 3));
        if items(axis).unwrap().len() != 3 {
            return Ok(None);
        }
        let q = need!(soft(axis_angle_to_quaternion(&ax, angle))?);
        let rq = [real(&q[0]).unwrap(), real(&q[1]).unwrap(), real(&q[2]).unwrap(), real(&q[3]).unwrap()];
        let frame = rt::attr(ctx, &me(n), "frame")?;
        let Value::Node(fr) = &frame else { return Ok(None) };
        let cur: [f64; 4] = need!(reals_exact(&rt::attr(ctx, &frame, "quaternion")?));
        let f = need!(fr.info().field_index("quaternion"));
        rt::setattr(ctx, fr, f, floats(quaternion_multiply(rq, cur).to_vec()))?;
        Ok(Some(Value::Bool(true)))
    })
}

// ------------------------------------------------------------------ planes

/// `str(x)` of a scalar for an f-string; `None` for values the port leaves to Python.
fn fmt(v: &Value) -> Option<String> {
    match v {
        Value::None | Value::Bool(_) | Value::Int(_) | Value::Float(_) | Value::Str(_) => {
            crate::builtins::py_str(v).ok().and_then(|s| match s {
                Value::Str(s) => Some(s.to_string()),
                _ => None,
            })
        }
        _ => None,
    }
}


/// `Plane(frame=Frame(top_frame=parent, name=…, position, quaternion), name=…)`.
fn child_plane(ctx: &Ctx, parent: Value, name: &Value, frame_name: String, position: Value, quaternion: Value) -> R<Value> {
    let frame = {
        use fld::Frame as F;
        let args = vec![
            (F::top_frame, parent),
            (F::name, string_param(ctx, Value::str(&frame_name))?),
            (F::display, bool_param(ctx, false)?),
            (F::position, position),
            (F::quaternion, quaternion),
        ];
        rt::construct(ctx, ty::Frame, args)?
    };
    use fld::Plane as P;
    let args = vec![(P::frame, frame), (P::name, string_param(ctx, name.clone())?), (P::display, bool_param(ctx, false)?)];
    rt::construct(ctx, ty::Plane, args)
}

/// `Plane.get_parallel_plane(distance, name)`: a child frame offset along Z.
pub fn get_parallel_plane_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    run(ctx, ext::get_parallel_plane_method, inst, args, || {
        let n = this(inst)?;
        let d = need!(real(&args[0]));
        let name = need!(fmt(&args[1]));
        let parent = rt::attr(ctx, &me(n), "frame")?;
        let p = child_plane(ctx, parent, &args[1], format!("frame_{name}"), floats(vec![0.0, 0.0, d]), floats(vec![1.0, 0.0, 0.0, 0.0]))?;
        Ok(Some(p))
    })
}

/// `Plane.get_angle_plane_from_axis(axis, angle, name)`: a child frame rotated about `axis`.
pub fn get_angle_plane_from_axis_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    run(ctx, ext::get_angle_plane_from_axis_method, inst, args, || {
        let n = this(inst)?;
        let ax = need!(reals_prefix(&args[0], 3));
        if !is_real(&args[1]) {
            return Ok(None);
        }
        let name = need!(fmt(&args[2]));
        let q = need!(soft(axis_angle_to_quaternion(&ax, &args[1]))?);
        let parent = rt::attr(ctx, &me(n), "frame")?;
        let p = child_plane(ctx, parent, &args[2], format!("frame_{name}"), floats(vec![0.0, 0.0, 0.0]), Value::list(q))?;
        Ok(Some(p))
    })
}

/// `_plane_world_quaternion`: the frame quaternions composed up the `top_frame`
/// chain (`tf_relative_to_frame(frame)`).
fn plane_world_quaternion(ctx: &Ctx, plane: &NodeRef) -> R<Option<[f64; 4]>> {
    let mut chain = Vec::new();
    let mut cursor = rt::attr(ctx, &me(plane), "frame")?;
    while !cursor.is_none() {
        if !matches!(cursor, Value::Node(_)) {
            return Ok(None);
        }
        chain.push(cursor.clone());
        cursor = rt::attr(ctx, &cursor, "top_frame")?;
    }
    let mut q = [1.0, 0.0, 0.0, 0.0];
    for f in chain.iter().rev() {
        // compose_tf also rotates the position (float(v[i]) for i < 3).
        need!(reals_prefix(&rt::attr(ctx, f, "position")?, 3));
        let fq: [f64; 4] = need!(reals_exact(&rt::attr(ctx, f, "quaternion")?));
        q = quaternion_multiply(q, fq);
    }
    Ok(Some(q))
}

/// `math_utils.quaternion_to_axes`: axis `i` (0 = x, 1 = y, 2 = z).
fn quaternion_axis(q: [f64; 4], i: usize) -> [f64; 3] {
    let [w, x, y, z] = q;
    match i {
        0 => [1.0 - 2.0 * (y * y + z * z), 2.0 * (x * y + w * z), 2.0 * (x * z - w * y)],
        1 => [2.0 * (x * y - w * z), 1.0 - 2.0 * (x * x + z * z), 2.0 * (y * z + w * x)],
        _ => [2.0 * (x * z + w * y), 2.0 * (y * z - w * x), 1.0 - 2.0 * (x * x + y * y)],
    }
}

fn plane_axis(ctx: &Ctx, x: ExternId, inst: Option<&NodeRef>, args: &[Value], i: usize) -> R<Value> {
    run(ctx, x, inst, args, || {
        let q = need!(plane_world_quaternion(ctx, this(inst)?)?);
        Ok(Some(floats(quaternion_axis(q, i).to_vec())))
    })
}

pub fn get_plane_x_axis(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    plane_axis(ctx, ext::get_plane_x_axis, inst, args, 0)
}
pub fn get_plane_y_axis(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    plane_axis(ctx, ext::get_plane_y_axis, inst, args, 1)
}
pub fn get_plane_z_axis(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    plane_axis(ctx, ext::get_plane_z_axis, inst, args, 2)
}

/// `Part.get_origin_planes()`: `[xy, xz, yz]`.
pub fn get_origin_planes_method(ctx: &Ctx, inst: Option<&NodeRef>, _args: &[Value]) -> R<Value> {
    let m = me(this(inst)?);
    let mut out = Vec::with_capacity(3);
    for p in ["xy", "xz", "yz"] {
        out.push(rt::call_method(ctx, &m, p, Vec::new())?);
    }
    Ok(Value::list(out))
}

/// `_extrusion_span` then `inst.sketch.plane.get_parallel_plane(…)`.
fn extrusion_face_plane(ctx: &Ctx, x: ExternId, inst: Option<&NodeRef>, args: &[Value], end_face: bool) -> R<Value> {
    run(ctx, x, inst, args, || {
        let m = me(this(inst)?);
        let start = rt::attr(ctx, &rt::attr(ctx, &m, "start")?, "value")?;
        let end = rt::attr(ctx, &rt::attr(ctx, &m, "end")?, "value")?;
        let cond = match rt::attr(ctx, &m, "end_condition")? {
            Value::Enum(e, i) => Value::enum_text(e, i).to_string(),
            v => need!(fmt(&v)),
        }
        .to_uppercase();
        let (start, end) = if cond == "SYMMETRIC" {
            let two = Value::Float(2.0);
            (ops::div(&ops::neg(&end)?, &two)?, ops::div(&end, &two)?)
        } else if cond.starts_with("THROUGH_ALL") {
            return Err(Error::value(
                "Cap-face planes of a THROUGH_ALL extrusion depend on the rest of the part; use a BLIND or SYMMETRIC extrusion",
            ));
        } else {
            (start, end)
        };
        let plane = rt::attr(ctx, &rt::attr(ctx, &m, "sketch")?, "plane")?;
        let (d, name) = if end_face { (end, "end_face") } else { (start, "start_face") };
        let p = rt::call_method(ctx, &plane, "get_parallel_plane", vec![("distance", d), ("name", Value::str(name))])?;
        Ok(Some(p))
    })
}

pub fn extrusion_end_face_plane(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    extrusion_face_plane(ctx, ext::extrusion_end_face_plane, inst, args, true)
}
pub fn extrusion_start_face_plane(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    extrusion_face_plane(ctx, ext::extrusion_start_face_plane, inst, args, false)
}

// ------------------------------------------------------------------ part shortcuts

fn extrude(ctx: &Ctx, n: &NodeRef, shape: &Value, depth: &Value, cut: Value, end_condition: &Value) -> Out {
    let mut kw = vec![("cut", cut)];
    if !end_condition.is_none() {
        kw.push(("end_condition", end_condition.clone()));
    }
    let op = new(ctx, ty::Extrusion, vec![shape.clone(), depth.clone()], kw)?;
    add(ctx, n, op)
}

/// `Part.extrude(shape, depth, cut, end_condition)`.
pub fn part_extrude_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_extrude_method, inst, args, |n| {
        extrude(ctx, n, &args[0], &args[1], args[2].clone(), &args[3])
    })
}

/// `Part.cut_extrude(shape, depth, end_condition)`.
pub fn part_cut_extrude_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_cut_extrude_method, inst, args, |n| {
        extrude(ctx, n, &args[0], &args[1], Value::Bool(true), &args[2])
    })
}

/// `Part.revolve(shape, axis, angle, cut)`.
pub fn part_revolve_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_revolve_method, inst, args, |n| {
        let (shape, angle, cut) = (&args[0], &args[2], &args[3]);
        if !is_real(angle) {
            return Ok(None);
        }
        let mut axis = args[1].clone();
        if node_of(&axis, ty::Line) {
            axis = new(ctx, ty::Axis, vec![axis], Vec::new())?;
        }
        let mut kw = vec![("cut", cut.clone())];
        let diff = real(&ops::sub(angle, &Value::Float(360.0))?).unwrap();
        if diff.abs() > 1e-9 {
            kw.push(("angle", angle.clone()));
        }
        let op = new(ctx, ty::Lathe, vec![shape.clone(), axis], kw)?;
        add(ctx, n, op)
    })
}

/// `_fillet_radius_points`: `(position, radius)` pairs as FilletRadiusPoint nodes.
fn fillet_radius_points(ctx: &Ctx, points: &Value) -> R<Option<Value>> {
    let pts = need!(items(points));
    let mut out = Vec::with_capacity(pts.len());
    for pt in pts {
        if node_of(&pt, ty::FilletRadiusPoint) {
            out.push(pt);
            continue;
        }
        let pair = need!(items(&pt));
        if pair.len() != 2 {
            return Ok(None);
        }
        let (position, radius) = (need!(real(&pair[0])), need!(real(&pair[1])));
        if !(0.0 < position && position < 1.0) || radius <= 0.0 {
            return Ok(None);
        }
        out.push(new(
            ctx,
            ty::FilletRadiusPoint,
            Vec::new(),
            vec![("position", Value::Float(position)), ("radius", Value::Float(radius))],
        )?);
    }
    Ok(Some(Value::list(out)))
}

/// `_make_fillet(solid, radius, edges, radius_end, radius_points)`.
fn make_fillet(ctx: &Ctx, solid: Value, rest: &[Value]) -> R<Option<Value>> {
    let (radius, edges, radius_end, radius_points) = (&rest[0], &rest[1], &rest[2], &rest[3]);
    let mut kw = vec![("solid", solid), ("radius", radius.clone()), ("edge_finder", edges.clone())];
    if !radius_end.is_none() {
        kw.push(("radius_end", radius_end.clone()));
    }
    if !radius_points.is_none() {
        kw.push(("radius_points", need!(fillet_radius_points(ctx, radius_points)?)));
    }
    Ok(Some(new(ctx, ty::Fillet, Vec::new(), kw)?))
}

/// `Part.fillet(solid, radius, edges, radius_end, radius_points)`.
pub fn part_fillet_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_fillet_method, inst, args, |n| {
        let op = need!(make_fillet(ctx, args[0].clone(), &args[1..5])?);
        add(ctx, n, op)
    })
}

/// `Part.fillet_edges(radius, edges, radius_end, radius_points)`.
pub fn part_fillet_edges_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_fillet_edges_method, inst, args, |n| {
        if !has_operations(ctx, n)? {
            return Ok(None);
        }
        let op = need!(make_fillet(ctx, Value::None, &args[0..4])?);
        add(ctx, n, op)
    })
}

/// `Part.chamfer(solid, distance, edges)`.
pub fn part_chamfer_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_chamfer_method, inst, args, |n| {
        let kw = vec![("solid", args[0].clone()), ("radius", args[1].clone()), ("edge_finder", args[2].clone())];
        let op = new(ctx, ty::Chamfer, Vec::new(), kw)?;
        add(ctx, n, op)
    })
}

/// `Part.chamfer_edges(distance, edges)`.
pub fn part_chamfer_edges_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_chamfer_edges_method, inst, args, |n| {
        if !has_operations(ctx, n)? {
            return Ok(None);
        }
        let op = new(ctx, ty::Chamfer, Vec::new(), vec![("radius", args[0].clone()), ("edge_finder", args[1].clone())])?;
        add(ctx, n, op)
    })
}

/// `Part.chamfer_vertices(distance, at)`.
pub fn part_chamfer_vertices_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_chamfer_vertices_method, inst, args, |n| {
        let (distance, at) = (&args[0], &args[1]);
        if !has_operations(ctx, n)? || need!(real(distance)) <= 0.0 {
            return Ok(None);
        }
        let vertices = if at.is_none() {
            Value::None
        } else {
            let mut out = Vec::new();
            for p in need!(items(at)) {
                if node_of(&p, ty::Point3D) {
                    out.push(p);
                    continue;
                }
                let mut coords = Vec::new();
                for c in need!(items(&p)) {
                    coords.push(Value::Float(need!(real(&c))));
                }
                out.push(new(ctx, ty::Point3D, coords, Vec::new())?);
            }
            if out.is_empty() {
                return Ok(None);
            }
            Value::list(out)
        };
        let op = new(ctx, ty::VertexChamfer, Vec::new(), vec![("distance", distance.clone()), ("vertices", vertices)])?;
        add(ctx, n, op)
    })
}

/// `Part.shell(solid, thickness, faces)`.
pub fn part_shell_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_shell_method, inst, args, |n| {
        let kw = vec![("solid", args[0].clone()), ("thickness", args[1].clone()), ("face_finder", args[2].clone())];
        let op = new(ctx, ty::Shell, Vec::new(), kw)?;
        add(ctx, n, op)
    })
}

/// `_check_body_pattern`: shape=None needs features before the pattern.
fn body_pattern_ok(ctx: &Ctx, n: &NodeRef, shape: &Value) -> R<bool> {
    Ok(!(shape.is_none() && !has_operations(ctx, n)?))
}

/// `_p3`: a Point3D, or `Point3D(x=v[0], y=v[1], z=v[2])`.
fn p3(ctx: &Ctx, v: &Value) -> R<Option<Value>> {
    if node_of(v, ty::Point3D) {
        return Ok(Some(v.clone()));
    }
    let it = need!(items(v));
    if it.len() < 3 {
        return Ok(None);
    }
    let kw = vec![("x", it[0].clone()), ("y", it[1].clone()), ("z", it[2].clone())];
    Ok(Some(new(ctx, ty::Point3D, Vec::new(), kw)?))
}

/// `Part.linear_pattern(shape, direction, count, spacing, direction2, count2, spacing2)`.
pub fn part_linear_pattern_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_linear_pattern_method, inst, args, |n| {
        let [shape, direction, count, spacing, direction2, count2, spacing2] = args else {
            return Err(Error::type_error("linear_pattern: wrong arguments"));
        };
        if !body_pattern_ok(ctx, n, shape)? {
            return Ok(None);
        }
        if direction2.is_none() && need!(real(count2)) > 1.0 {
            return Ok(None);
        }
        let mut kw = Vec::new();
        if !direction2.is_none() {
            kw = vec![("direction2", need!(p3(ctx, direction2)?)), ("count2", count2.clone()), ("spacing2", spacing2.clone())];
        }
        let dir = need!(p3(ctx, direction)?);
        let op = new(ctx, ty::LinearPattern, vec![shape.clone(), dir, count.clone(), spacing.clone()], kw)?;
        add(ctx, n, op)
    })
}

/// `Part.polar_pattern(shape, count, angle, axis)`.
pub fn part_polar_pattern_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_polar_pattern_method, inst, args, |n| {
        if !body_pattern_ok(ctx, n, &args[0])? {
            return Ok(None);
        }
        let axis = need!(p3(ctx, &args[3])?);
        let kw = vec![("angle", args[2].clone()), ("axis_direction", axis)];
        let op = new(ctx, ty::PolarPattern, vec![args[0].clone(), args[1].clone()], kw)?;
        add(ctx, n, op)
    })
}

/// `Part.curve_pattern(shape, path, count, align_to_path)`.
pub fn part_curve_pattern_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, ext::part_curve_pattern_method, inst, args, |n| {
        if !body_pattern_ok(ctx, n, &args[0])? {
            return Ok(None);
        }
        let kw = vec![("align_to_path", args[3].clone())];
        let op = new(ctx, ty::CurvePattern, vec![args[0].clone(), args[1].clone(), args[2].clone()], kw)?;
        add(ctx, n, op)
    })
}

/// `DeleteBodies` / `KeepBodies` of `_body_list(bodies)`.
fn select_bodies(ctx: &Ctx, x: ExternId, t: TypeId, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    part_run(ctx, x, inst, args, |n| {
        if !has_operations(ctx, n)? {
            return Ok(None);
        }
        let bodies = match &args[0] {
            Value::List(l) => l.items(),
            other => vec![other.clone()],
        };
        if bodies.is_empty() {
            return Ok(None);
        }
        let op = new(ctx, t, vec![Value::list(bodies)], Vec::new())?;
        add(ctx, n, op)
    })
}

/// `Part.delete_bodies(bodies)`.
pub fn part_delete_bodies_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    select_bodies(ctx, ext::part_delete_bodies_method, ty::DeleteBodies, inst, args)
}

/// `Part.keep_bodies(bodies)`.
pub fn part_keep_bodies_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    select_bodies(ctx, ext::part_keep_bodies_method, ty::KeepBodies, inst, args)
}

// ------------------------------------------------------------------ paint

/// A color-table entry component: kept Int or Float as written in the table.
#[derive(Clone, Copy)]
pub enum C {
    I(i64),
    F(f64),
}

/// Named colors (`cadbuildr.foundation.constants.DEFAULT_COLORS` is built from
/// this table), in their original order and number types.
pub const DEFAULT_COLORS: &[(&str, [C; 3])] = {
    use C::{F, I};
    &[
        ("red", [I(1), I(0), I(0)]),
        ("green", [I(0), I(1), I(0)]),
        ("blue", [I(0), I(0), I(1)]),
        ("yellow", [I(1), I(1), I(0)]),
        ("cyan", [I(0), I(1), I(1)]),
        ("magenta", [I(1), I(0), I(1)]),
        ("black", [I(0), I(0), I(0)]),
        ("white", [I(1), I(1), I(1)]),
        ("grey", [F(0.5), F(0.5), F(0.5)]),
        ("orange", [I(1), F(0.5), I(0)]),
        ("purple", [F(0.5), I(0), F(0.5)]),
        ("brown", [F(0.5), F(0.25), I(0)]),
        ("pink", [I(1), F(0.75), F(0.8)]),
        ("light_blue", [F(0.68), F(0.85), F(0.9)]),
        ("light_green", [F(0.56), F(0.93), F(0.56)]),
        ("dark_green", [I(0), F(0.39), I(0)]),
        ("dark_grey", [F(0.25), F(0.25), F(0.25)]),
        ("light_grey", [F(0.75), F(0.75), F(0.75)]),
        ("dark_red", [F(0.5), I(0), I(0)]),
        ("dark_blue", [I(0), I(0), F(0.5)]),
        ("dark_yellow", [F(0.5), F(0.5), I(0)]),
        ("dark_cyan", [I(0), F(0.5), F(0.5)]),
        ("dark_magenta", [F(0.5), I(0), F(0.5)]),
        ("dark_orange", [I(1), F(0.5), I(0)]),
        ("dark_purple", [F(0.5), I(0), F(0.5)]),
        ("dark_brown", [F(0.25), F(0.12), I(0)]),
        ("dark_pink", [I(1), F(0.75), F(0.8)]),
        ("beige", [F(0.96), F(0.96), F(0.86)]),
        ("plywood", [F(0.73), F(0.54), F(0.38)]),
        // LEGO-inspired palette names (approximate sRGB in [0,1])
        ("bright_red", [F(0.79), F(0.10), F(0.13)]),
        ("bright_orange", [F(0.91), F(0.39), F(0.12)]),
        ("bright_yellow", [F(0.98), F(0.82), F(0.07)]),
        ("bright_green", [F(0.29), F(0.62), F(0.29)]),
        ("bright_blue", [F(0.00), F(0.34), F(0.65)]),
        ("medium_azure", [F(0.31), F(0.76), F(0.93)]),
        ("lavender", [F(0.67), F(0.54), F(0.73)]),
        ("coral", [F(1.00), F(0.49), F(0.47)]),
        ("light_bluish_gray", [F(0.63), F(0.66), F(0.67)]),
        ("dark_bluish_gray", [F(0.42), F(0.45), F(0.48)]),
        ("tan", [F(0.84), F(0.77), F(0.60)]),
        ("dark_tan", [F(0.67), F(0.57), F(0.42)]),
        ("reddish_brown", [F(0.41), F(0.24), F(0.17)]),
        ("nougat", [F(0.80), F(0.56), F(0.41)]),
        ("lime", [F(0.73), F(0.91), F(0.27)]),
        ("sand_green", [F(0.63), F(0.75), F(0.67)]),
        ("dark_turquoise", [F(0.00), F(0.56), F(0.61)]),
        ("olive_green", [F(0.43), F(0.48), F(0.26)]),
    ]
};

fn color_value(c: &[C; 3]) -> Value {
    Value::list(c.iter().map(|x| match *x { C::I(i) => Value::Int(i), C::F(f) => Value::Float(f) }).collect())
}

/// Python's `str.strip()` whitespace, ASCII part (non-ASCII input defers).
fn py_strip(s: &str) -> &str {
    s.trim_matches(|c: char| matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0b' | '\x0c' | '\x1c' | '\x1d' | '\x1e' | '\x1f'))
}

/// `resolve_color(color)` for the inputs it models; `None` = let Python do it
/// (unknown names: the Python table may have been extended; every error).
fn resolve_color(color: &Value) -> Option<Value> {
    match color {
        Value::Str(s) => {
            if !s.is_ascii() {
                return None;
            }
            let name = py_strip(s);
            let key = name.to_ascii_lowercase();
            for cand in [key.clone(), key.replace("gray", "grey"), key.replace("grey", "gray")] {
                if let Some((_, c)) = DEFAULT_COLORS.iter().find(|(n, _)| *n == cand) {
                    return Some(color_value(c));
                }
            }
            let h = name.strip_prefix('#').unwrap_or(name);
            if !(h.len() == 3 || h.len() == 6) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
                return None;
            }
            let h: String = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect() } else { h.to_string() };
            let comp = |i: usize| i64::from_str_radix(&h[i..i + 2], 16).ok().map(|v| Value::Float(v as f64 / 255.0));
            Some(Value::list(vec![comp(0)?, comp(2)?, comp(4)?]))
        }
        Value::List(_) => {
            let c: Vec<f64> = items(color)?.iter().map(real).collect::<Option<_>>()?;
            if c.len() != 3 {
                return None;
            }
            let c: Vec<f64> = if c.iter().any(|x| *x > 1.0) { c.iter().map(|x| x / 255.0).collect() } else { c };
            // `min(1.0, max(0.0, c))`: Python keeps the first argument unless the other compares greater / smaller.
            let pymax = |a: f64, b: f64| if b > a { b } else { a };
            let pymin = |a: f64, b: f64| if b < a { b } else { a };
            Some(floats(c.into_iter().map(|x| pymin(1.0, pymax(0.0, x))).collect()))
        }
        _ => None,
    }
}

fn need_real(v: Value) -> R<f64> {
    real(&v).ok_or_else(|| Error::type_error(format!("float() returned {}", v.type_name())))
}

/// `Material_<n>` names: one counter per process, as the Python module global was.
static MATERIAL_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// `Part.paint(color, transparency)`: a new Material on the `_material` attribute.
pub fn paint_method(ctx: &Ctx, inst: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let n = this(inst)?;
    // Inputs the port doesn't model (a name added to the Python table, every
    // error) go to the host's `resolve_color` / `float`, which raise as before.
    let diffuse = match resolve_color(&args[0]) {
        Some(c) => c,
        None => rt::host_call(ctx, rt::Callee::Global("cadbuildr.foundation.constants", "resolve_color"), vec![args[0].clone()], vec![])?,
    };
    // Python bumps the counter before `float(transparency)` (which may raise).
    let k = MATERIAL_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
    let t = match real(&args[1]) {
        Some(t) => t,
        None => need_real(rt::host_call(ctx, rt::Callee::Global("builtins", "float"), vec![args[1].clone()], vec![])?)?,
    };
    let options = new(ctx, ty::MaterialOptions, vec![], vec![("diffuse_color", diffuse), ("transparency", Value::Float(t))])?;
    let material = new(
        ctx,
        ty::Material,
        vec![],
        vec![("name", Value::Str(format!("Material_{k}").into())), ("painted_node_ids", Value::list(vec![])), ("options", options)],
    )?;
    rt::set_extra(ctx, n, "_material", material)?;
    Ok(Value::Bool(true))
}

/// The table as `[(name, [r, g, b])]` for the host (Python's `DEFAULT_COLORS`).
pub fn default_colors() -> Vec<(&'static str, Value)> {
    DEFAULT_COLORS.iter().map(|(n, c)| (*n, color_value(c))).collect()
}
