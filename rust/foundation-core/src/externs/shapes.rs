//! 2D shape methods: rotate / translate / tangent / from_points (shape_methods.py, compact.py).
//!
//! Every port builds the same nodes in the same order as the Python function
//! and does the same float operations in the same order. Arguments the Python
//! version would handle through Python-only protocols (numpy scalars/arrays,
//! arbitrary objects, `.tolist()`, `float(str)`) — or inputs on which it raises
//! a Python-only exception class (`CompactProfileError`) — are handed to the
//! registered Python implementation unchanged, before anything is built, so the
//! outcome is identical in every case.

use super::geometry::hypot;
use super::{get, line, num, this, ExternImpl};
use crate::gen::{fld, ty};
use crate::node::NodeRef;
use crate::ops;
use crate::rt::{self, Ctx, Error, ErrorKind, R};
use crate::schema::{extern_by_name, TypeId};
use crate::value::Value;

/// The Rust ports in this file, by schema name.
pub fn ported(name: &str) -> Option<ExternImpl> {
    use ExternImpl::*;
    Some(match name {
        "point_translate" => Method(point_translate),
        "point_rotate" => Method(point_rotate),
        "line_translate" => Method(line_translate),
        "line_rotate" => Method(line_rotate),
        "line_tangent" => Method(line_tangent),
        "line_get_extrusion_plane_method" => Method(line_get_extrusion_plane_method),
        "arc_translate" => Method(arc_translate),
        "arc_rotate" => Method(arc_rotate),
        "arc_tangent" => Method(arc_tangent),
        "spline_translate" => Method(spline_translate),
        "spline_rotate" => Method(spline_rotate),
        "circle_translate" => Method(circle_translate),
        "circle_rotate" => Method(circle_rotate),
        "ellipse_translate" => Method(ellipse_translate),
        "ellipse_rotate" => Method(ellipse_rotate),
        "ellipse_arc_translate" => Method(ellipse_arc_translate),
        "ellipse_arc_rotate" => Method(ellipse_arc_rotate),
        "polygon_translate" => Method(polygon_translate),
        "polygon_rotate" => Method(polygon_rotate),
        "polygon_from_points" => Method(polygon_from_points),
        "custom_closed_shape_translate" => Method(custom_closed_shape_translate),
        "custom_closed_shape_rotate" => Method(custom_closed_shape_rotate),
        "custom_open_shape_translate" => Method(custom_open_shape_translate),
        "custom_open_shape_rotate" => Method(custom_open_shape_rotate),
        "compact_polygon_from_points" => Method(compact_polygon_from_points),
        "compact_polyline_from_points" => Method(compact_polyline_from_points),
        _ => return None,
    })
}

// ------------------------------------------------------------------ helpers

const TRANSLATE: &[&str] = &["dx", "dy"];
const ROTATE: &[&str] = &["angle", "center"];
const FROM_POINTS: &[&str] = &["sketch", "points"];
const EXTRUSION_PLANE: &[&str] = &["extrusion_direction", "name"];

/// Run the registered Python implementation instead (same arguments): for
/// inputs only Python protocols handle. Counted as a host call.
fn host(ctx: &Ctx, name: &str, this: Option<&NodeRef>, params: &[&'static str], args: &[Value]) -> R<Value> {
    let x = extern_by_name(name).ok_or_else(|| Error::value(format!("Method fn '{name}' not registered")))?;
    {
        let mut calls = ctx.calls.borrow_mut();
        let e = calls.entry(x).or_insert((0, 0));
        e.0 = e.0.saturating_sub(1);
        e.1 += 1;
    }
    let named: Vec<(&'static str, Value)> = params.iter().copied().zip(args.iter().cloned()).collect();
    match ctx.host() {
        Some(h) => h.call_method(ctx, x, this, &named),
        None => Err(Error::value(format!("Method fn '{name}' not registered"))),
    }
}

/// A Python `int` / `float` / `bool` (what the Rust arithmetic covers).
fn is_num(v: &Value) -> bool {
    matches!(v, Value::Bool(_) | Value::Int(_) | Value::Float(_))
}

fn node(n: &NodeRef) -> Value {
    Value::Node(n.clone())
}

/// `v.<a>.<b>…`.
fn path(ctx: &Ctx, v: &Value, steps: &[&str]) -> R<Value> {
    let mut cur = v.clone();
    for s in steps {
        cur = get(ctx, &cur, s)?;
    }
    Ok(cur)
}

/// `p.x.value` / `p.y.value` (the value as stored).
fn coord(ctx: &Ctx, p: &Value, axis: &str) -> R<Value> {
    path(ctx, p, &[axis, "value"])
}

fn coord_f(ctx: &Ctx, p: &Value, axis: &str) -> R<f64> {
    num(&coord(ctx, p, axis)?)
}

/// `FloatParameter(value=v)`.
fn float_param_v(ctx: &Ctx, v: Value) -> R<Value> {
    rt::construct(ctx, ty::FloatParameter, vec![(fld::FloatParameter::value, v)])
}

/// `Point(sketch=sketch, x=FloatParameter(value=x), y=FloatParameter(value=y))`.
fn point_v(ctx: &Ctx, sketch: Value, x: Value, y: Value) -> R<Value> {
    use fld::Point as P;
    let px = float_param_v(ctx, x)?;
    let py = float_param_v(ctx, y)?;
    rt::construct(ctx, ty::Point, vec![(P::sketch, sketch), (P::x, px), (P::y, py)])
}

/// `prim.translate(dx, dy)` (dispatched on the element's type).
fn translate_of(ctx: &Ctx, v: &Value, dx: &Value, dy: &Value) -> R<Value> {
    rt::call_method(ctx, v, "translate", vec![("dx", dx.clone()), ("dy", dy.clone())])
}

/// `prim.rotate(angle, center)` (dispatched on the element's type).
fn rotate_of(ctx: &Ctx, v: &Value, angle: &Value, center: &Value) -> R<Value> {
    rt::call_method(ctx, v, "rotate", vec![("angle", angle.clone()), ("center", center.clone())])
}

/// `dx`, `dy` Rust can add; anything else goes to Python.
fn translate_args_native(args: &[Value]) -> bool {
    is_num(&args[0]) && is_num(&args[1])
}

/// `angle` a number and `center` a node or None; anything else goes to Python.
fn rotate_args_native(args: &[Value]) -> bool {
    is_num(&args[0]) && matches!(args[1], Value::None | Value::Node(_))
}

/// `if center is None: center = inst.sketch.origin`.
fn center_or_origin(ctx: &Ctx, inst: &Value, center: &Value) -> R<Value> {
    if center.is_none() {
        path(ctx, inst, &["sketch", "origin"])
    } else {
        Ok(center.clone())
    }
}

fn items(v: &Value) -> R<Vec<Value>> {
    match v {
        Value::List(l) => Ok(l.items()),
        other => Err(Error::type_error(format!("'{}' object is not iterable", other.type_name()))),
    }
}

/// `T(<field>=[f(x) for x in inst.<src>])`.
fn map_list(
    ctx: &Ctx,
    inst: &Value,
    src: &str,
    out_ty: TypeId,
    out_field: crate::schema::FieldIdx,
    f: impl Fn(&Value) -> R<Value>,
) -> R<Value> {
    let mut out = Vec::new();
    for it in items(&get(ctx, inst, src)?)? {
        out.push(f(&it)?);
    }
    rt::construct(ctx, out_ty, vec![(out_field, Value::list(out))])
}

/// libm `pow(x, 2.0)`, as numpy's `float64 ** 2` computes it.
fn libm_sq(x: f64) -> f64 {
    x.powf(std::hint::black_box(2.0))
}

/// Python `x ** 2` on floats: libm `pow(x, 2.0)` (`float_pow`; OverflowError
/// when it overflows). libm's pow is not always the correctly rounded `x * x`,
/// so the exponent is hidden from LLVM, which would rewrite the call as `x * x`.
fn py_sq(x: f64) -> R<f64> {
    let r = libm_sq(x);
    if r.is_infinite() && x.is_finite() {
        // `OverflowError(errno, strerror(ERANGE))`.
        let msg = if cfg!(target_os = "macos") { "Result too large" } else { "Numerical result out of range" };
        return Err(Error::new(ErrorKind::Overflow, format!("(34, '{msg}')")));
    }
    Ok(r)
}

// ------------------------------------------------------------------ Point

/// `Point.translate(dx, dy)`.
pub fn point_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !translate_args_native(args) {
        return host(ctx, "point_translate", n, TRANSLATE, args);
    }
    let inst = node(s);
    let sketch = get(ctx, &inst, "sketch")?;
    let x = ops::add(&coord(ctx, &inst, "x")?, &args[0])?;
    let px = float_param_v(ctx, x)?;
    let y = ops::add(&coord(ctx, &inst, "y")?, &args[1])?;
    let py = float_param_v(ctx, y)?;
    rt::construct(ctx, ty::Point, vec![(fld::Point::sketch, sketch), (fld::Point::x, px), (fld::Point::y, py)])
}

/// `Point.rotate(angle, center=None)` (radians, about `center` or the sketch origin).
pub fn point_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !rotate_args_native(args) {
        return host(ctx, "point_rotate", n, ROTATE, args);
    }
    let inst = node(s);
    let angle = num(&args[0])?;
    let center = center_or_origin(ctx, &inst, &args[1])?;
    let dx = num(&ops::sub(&coord(ctx, &inst, "x")?, &coord(ctx, &center, "x")?)?)?;
    let dy = num(&ops::sub(&coord(ctx, &inst, "y")?, &coord(ctx, &center, "y")?)?)?;
    let sketch = get(ctx, &inst, "sketch")?;
    // Separate libm calls, as `math.cos` / `math.sin`: LLVM would otherwise fuse
    // them into `__sincos_stret`, which can differ in the last bit.
    let (c, sn) = (std::hint::black_box(angle).cos(), std::hint::black_box(angle).sin());
    let x = ops::sub(&ops::add(&coord(ctx, &center, "x")?, &Value::Float(dx * c))?, &Value::Float(dy * sn))?;
    let px = float_param_v(ctx, x)?;
    let y = ops::add(&ops::add(&coord(ctx, &center, "y")?, &Value::Float(dx * sn))?, &Value::Float(dy * c))?;
    let py = float_param_v(ctx, y)?;
    rt::construct(ctx, ty::Point, vec![(fld::Point::sketch, sketch), (fld::Point::x, px), (fld::Point::y, py)])
}

// ------------------------------------------------------------------ Line

/// `Line.translate(dx, dy)`.
pub fn line_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !translate_args_native(args) {
        return host(ctx, "line_translate", n, TRANSLATE, args);
    }
    let inst = node(s);
    let p1 = translate_of(ctx, &get(ctx, &inst, "p1")?, &args[0], &args[1])?;
    let p2 = translate_of(ctx, &get(ctx, &inst, "p2")?, &args[0], &args[1])?;
    rt::construct(ctx, ty::Line, vec![(fld::Line::p1, p1), (fld::Line::p2, p2)])
}

/// `Line.rotate(angle, center=None)`.
pub fn line_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !rotate_args_native(args) {
        return host(ctx, "line_rotate", n, ROTATE, args);
    }
    let inst = node(s);
    let center = center_or_origin(ctx, &inst, &args[1])?;
    let p1 = rotate_of(ctx, &get(ctx, &inst, "p1")?, &args[0], &center)?;
    let p2 = rotate_of(ctx, &get(ctx, &inst, "p2")?, &args[0], &center)?;
    rt::construct(ctx, ty::Line, vec![(fld::Line::p1, p1), (fld::Line::p2, p2)])
}

/// `Line.tangent()`: unit direction p1 → p2 (`[0.0, 0.0]` for a zero-length line).
pub fn line_tangent(ctx: &Ctx, n: Option<&NodeRef>, _args: &[Value]) -> R<Value> {
    let inst = node(this(n)?);
    let (p1, p2) = (get(ctx, &inst, "p1")?, get(ctx, &inst, "p2")?);
    let dx = coord_f(ctx, &p2, "x")? - coord_f(ctx, &p1, "x")?;
    let dy = coord_f(ctx, &p2, "y")? - coord_f(ctx, &p1, "y")?;
    // np.linalg.norm: sqrt(u·u), the dot summed left to right.
    let norm = (dx * dx + dy * dy).sqrt();
    if norm == 0.0 {
        return Ok(Value::list(vec![Value::Float(0.0), Value::Float(0.0)]));
    }
    Ok(Value::list(vec![Value::Float(dx / norm), Value::Float(dy / norm)]))
}

/// `np.linalg.norm` of a 3-vector.
fn norm3(v: &[f64; 3]) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

/// `math_utils.rotation_matrix_to_quaternion` → [w, x, y, z].
fn rotation_matrix_to_quaternion(m: &[[f64; 3]; 3]) -> [f64; 4] {
    let trace = m[0][0] + m[1][1] + m[2][2];
    if trace > 0.0 {
        let s = (trace + 1.0).sqrt() * 2.0;
        [0.25 * s, (m[2][1] - m[1][2]) / s, (m[0][2] - m[2][0]) / s, (m[1][0] - m[0][1]) / s]
    } else if m[0][0] > m[1][1] && m[0][0] > m[2][2] {
        let s = (1.0 + m[0][0] - m[1][1] - m[2][2]).sqrt() * 2.0;
        [(m[2][1] - m[1][2]) / s, 0.25 * s, (m[0][1] + m[1][0]) / s, (m[0][2] + m[2][0]) / s]
    } else if m[1][1] > m[2][2] {
        let s = (1.0 + m[1][1] - m[0][0] - m[2][2]).sqrt() * 2.0;
        [(m[0][2] - m[2][0]) / s, (m[0][1] + m[1][0]) / s, 0.25 * s, (m[1][2] + m[2][1]) / s]
    } else {
        let s = (1.0 + m[2][2] - m[0][0] - m[1][1]).sqrt() * 2.0;
        [(m[1][0] - m[0][1]) / s, (m[0][2] + m[2][0]) / s, (m[1][2] + m[2][1]) / s, 0.25 * s]
    }
}

/// `Line.get_extrusion_plane(extrusion_direction=[0, 0, 1], name="line_extrusion_plane")`:
/// a Plane at p1 whose x axis follows the line and y axis the extrusion direction.
pub fn line_get_extrusion_plane_method(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    let (dir, name) = (&args[0], &args[1]);
    let Value::Str(name_s) = name else {
        return host(ctx, "line_get_extrusion_plane_method", n, EXTRUSION_PLANE, args);
    };
    let hint: Vec<Value> = match dir {
        Value::None => vec![Value::Float(0.0), Value::Float(0.0), Value::Float(1.0)],
        Value::List(l) => l.items(),
        Value::Host(_) => return host(ctx, "line_get_extrusion_plane_method", n, EXTRUSION_PLANE, args),
        _ => return Err(Error::value("extrusion_direction must be a 3D vector")),
    };
    if hint.len() != 3 {
        return Err(Error::value("extrusion_direction must be a 3D vector"));
    }
    if !hint.iter().all(is_num) {
        // np.array(..., dtype=float) of other objects (strings, numpy scalars…).
        return host(ctx, "line_get_extrusion_plane_method", n, EXTRUSION_PLANE, args);
    }
    let inst = node(s);
    let (p1, p2) = (get(ctx, &inst, "p1")?, get(ctx, &inst, "p2")?);
    let line_vec = [
        coord_f(ctx, &p2, "x")? - coord_f(ctx, &p1, "x")?,
        coord_f(ctx, &p2, "y")? - coord_f(ctx, &p1, "y")?,
        0.0,
    ];
    let line_norm = norm3(&line_vec);
    if line_norm == 0.0 {
        return Err(Error::value("Cannot build an extrusion plane from a zero-length line"));
    }
    let x_axis = line_vec.map(|c| c / line_norm);
    let mut y_hint = [num(&hint[0])?, num(&hint[1])?, num(&hint[2])?];
    let y_hint_norm = norm3(&y_hint);
    if y_hint_norm == 0.0 {
        return Err(Error::value("extrusion_direction cannot be the zero vector"));
    }
    y_hint = y_hint.map(|c| c / y_hint_norm);
    let d = y_hint[0] * x_axis[0] + y_hint[1] * x_axis[1] + y_hint[2] * x_axis[2];
    let mut y_axis = [y_hint[0] - d * x_axis[0], y_hint[1] - d * x_axis[1], y_hint[2] - d * x_axis[2]];
    let y_norm = norm3(&y_axis);
    if y_norm < 1e-9 {
        return Err(Error::value("extrusion_direction cannot be parallel to the line direction"));
    }
    y_axis = y_axis.map(|c| c / y_norm);
    let (x, y) = (x_axis, y_axis);
    let mut z_axis = [x[1] * y[2] - x[2] * y[1], x[2] * y[0] - x[0] * y[2], x[0] * y[1] - x[1] * y[0]];
    let z_norm = norm3(&z_axis);
    if z_norm < 1e-9 {
        return Err(Error::value("Failed to construct a valid plane basis from line and extrusion direction"));
    }
    z_axis = z_axis.map(|c| c / z_norm);
    // np.array([x, y, z]).T
    let rot = [[x[0], y[0], z_axis[0]], [x[1], y[1], z_axis[1]], [x[2], y[2], z_axis[2]]];
    let q = rotation_matrix_to_quaternion(&rot);

    let top_frame = path(ctx, &inst, &["sketch", "plane", "frame"])?;
    let frame_name = rt::construct(
        ctx,
        ty::StringParameter,
        vec![(fld::StringParameter::value, Value::str(&format!("{name_s}_frame")))],
    )?;
    let display = rt::construct(ctx, ty::BoolParameter, vec![(fld::BoolParameter::value, Value::Bool(false))])?;
    let position = Value::list(vec![coord(ctx, &p1, "x")?, coord(ctx, &p1, "y")?, Value::Float(0.0)]);
    let quaternion = Value::list(q.iter().map(|c| Value::Float(*c)).collect());
    use fld::Frame as F;
    let frame = rt::construct(
        ctx,
        ty::Frame,
        vec![
            (F::top_frame, top_frame),
            (F::name, frame_name),
            (F::display, display),
            (F::position, position),
            (F::quaternion, quaternion),
        ],
    )?;
    let plane_name = rt::construct(ctx, ty::StringParameter, vec![(fld::StringParameter::value, name.clone())])?;
    let display = rt::construct(ctx, ty::BoolParameter, vec![(fld::BoolParameter::value, Value::Bool(false))])?;
    use fld::Plane as P;
    rt::construct(ctx, ty::Plane, vec![(P::frame, frame), (P::name, plane_name), (P::display, display)])
}

// ------------------------------------------------------------------ Arc

/// `Arc.translate(dx, dy)`.
pub fn arc_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !translate_args_native(args) {
        return host(ctx, "arc_translate", n, TRANSLATE, args);
    }
    let inst = node(s);
    let p1 = translate_of(ctx, &get(ctx, &inst, "p1")?, &args[0], &args[1])?;
    let p2 = translate_of(ctx, &get(ctx, &inst, "p2")?, &args[0], &args[1])?;
    let p3 = translate_of(ctx, &get(ctx, &inst, "p3")?, &args[0], &args[1])?;
    rt::construct(ctx, ty::Arc, vec![(fld::Arc::p1, p1), (fld::Arc::p2, p2), (fld::Arc::p3, p3)])
}

/// `Arc.rotate(angle, center=None)`.
pub fn arc_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !rotate_args_native(args) {
        return host(ctx, "arc_rotate", n, ROTATE, args);
    }
    let inst = node(s);
    let center = center_or_origin(ctx, &inst, &args[1])?;
    let p1 = rotate_of(ctx, &get(ctx, &inst, "p1")?, &args[0], &center)?;
    let p2 = rotate_of(ctx, &get(ctx, &inst, "p2")?, &args[0], &center)?;
    let p3 = rotate_of(ctx, &get(ctx, &inst, "p3")?, &args[0], &center)?;
    rt::construct(ctx, ty::Arc, vec![(fld::Arc::p1, p1), (fld::Arc::p2, p2), (fld::Arc::p3, p3)])
}

/// `np.linalg.det` of a 3×3 matrix as numpy computes it on this platform
/// (Accelerate): LAPACK `dgetrf` with partial pivoting (below-pivot entries
/// scaled by the reciprocal of the pivot, fused multiply-add trailing update),
/// then `sign * exp(Σ log|u_ii|)`.
fn np_det3(m: [[f64; 3]; 3]) -> f64 {
    let mut a = m;
    let mut sign = 1.0f64;
    let mut singular = false;
    for j in 0..3 {
        let mut p = j;
        let mut best = a[j][j].abs();
        for (i, row) in a.iter().enumerate().skip(j + 1) {
            if row[j].abs() > best {
                best = row[j].abs();
                p = i;
            }
        }
        if a[p][j] != 0.0 {
            if p != j {
                a.swap(p, j);
                sign = -sign;
            }
            let pivot = a[j][j];
            if pivot.abs() >= f64::MIN_POSITIVE {
                let r = 1.0 / pivot;
                for row in a.iter_mut().skip(j + 1) {
                    row[j] *= r;
                }
            } else {
                for row in a.iter_mut().skip(j + 1) {
                    row[j] /= pivot;
                }
            }
        } else {
            singular = true;
        }
        for i in j + 1..3 {
            for k in j + 1..3 {
                a[i][k] = (-a[i][j]).mul_add(a[j][k], a[i][k]);
            }
        }
    }
    if singular {
        return 0.0 * f64::NEG_INFINITY.exp();
    }
    let mut logdet = 0.0f64;
    for (i, row) in a.iter().enumerate() {
        let mut e = row[i];
        if e < 0.0 {
            sign = -sign;
            e = -e;
        }
        logdet += e.ln();
    }
    sign * logdet.exp()
}

/// `Arc.tangent()`: unit tangent at p3 (end point), following the arc's sense.
pub fn arc_tangent(ctx: &Ctx, n: Option<&NodeRef>, _args: &[Value]) -> R<Value> {
    let inst = node(this(n)?);
    let p = [get(ctx, &inst, "p1")?, get(ctx, &inst, "p2")?, get(ctx, &inst, "p3")?];
    let mut xy = [[0.0f64; 2]; 3];
    let mut a = [[0.0f64; 4]; 3];
    for i in 0..3 {
        let (x, y) = (coord_f(ctx, &p[i], "x")?, coord_f(ctx, &p[i], "y")?);
        xy[i] = [x, y];
        a[i] = [py_sq(x)? + py_sq(y)?, x, y, 1.0];
    }
    let sub = |cols: [usize; 3]| -> [[f64; 3]; 3] {
        let mut m = [[0.0f64; 3]; 3];
        for i in 0..3 {
            for (k, &c) in cols.iter().enumerate() {
                m[i][k] = a[i][c];
            }
        }
        m
    };
    let floats = |v: [f64; 2]| Value::list(vec![Value::Float(v[0]), Value::Float(v[1])]);
    let m11 = np_det3(sub([1, 2, 3]));
    if m11.abs() < 1e-10 {
        // Points are aligned: the chord direction p1 → p3.
        let dx = xy[2][0] - xy[0][0];
        let dy = xy[2][1] - xy[0][1];
        let norm = (py_sq(dx)? + py_sq(dy)?).sqrt();
        if norm == 0.0 {
            return Ok(floats([0.0, 0.0]));
        }
        return Ok(floats([dx / norm, dy / norm]));
    }
    let m12 = np_det3(sub([0, 2, 3]));
    let m13 = np_det3(sub([0, 1, 3]));
    let x0 = 0.5 * m12 / m11;
    let y0 = -0.5 * m13 / m11;
    let dx = xy[2][0] - x0;
    let dy = xy[2][1] - y0;
    let v1 = [xy[0][0] - x0, xy[0][1] - y0];
    let v2 = [xy[1][0] - x0, xy[1][1] - y0];
    let cross = v1[0] * v2[1] - v1[1] * v2[0];
    let (tx, ty_) = if cross > 0.0 { (-dy, dx) } else { (dy, -dx) };
    // numpy scalars: `tangent_x**2` is libm pow (no OverflowError).
    let norm = (libm_sq(tx) + libm_sq(ty_)).sqrt();
    if norm == 0.0 {
        return Ok(floats([0.0, 0.0]));
    }
    Ok(floats([tx / norm, ty_ / norm]))
}

// ------------------------------------------------------------------ Spline / Bezier / BSpline

/// `Spline.translate` (also Bezier / BSpline): always a `Spline` of the moved points.
pub fn spline_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !translate_args_native(args) {
        return host(ctx, "spline_translate", n, TRANSLATE, args);
    }
    map_list(ctx, &node(s), "points", ty::Spline, fld::Spline::points, |p| translate_of(ctx, p, &args[0], &args[1]))
}

/// `Spline.rotate` (also Bezier / BSpline): always a `Spline` of the moved points.
pub fn spline_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(n)?;
    if !rotate_args_native(args) {
        return host(ctx, "spline_rotate", n, ROTATE, args);
    }
    let inst = node(s);
    let center = center_or_origin(ctx, &inst, &args[1])?;
    map_list(ctx, &inst, "points", ty::Spline, fld::Spline::points, |p| rotate_of(ctx, p, &args[0], &center))
}

// ------------------------------------------------------------------ Circle / Ellipse / EllipseArc

/// `T(center=<moved center>, <other fields of inst>…)`.
fn with_center(ctx: &Ctx, inst: &Value, out: TypeId, center: Value, rest: &[(&str, crate::schema::FieldIdx)]) -> R<Value> {
    let mut fields = vec![(crate::schema::type_info(out).field_index("center").unwrap(), center)];
    for (name, f) in rest {
        fields.push((*f, get(ctx, inst, name)?));
    }
    rt::construct(ctx, out, fields)
}

fn moved_center_translate(
    ctx: &Ctx,
    name: &str,
    n: Option<&NodeRef>,
    args: &[Value],
    out: TypeId,
    rest: &[(&str, crate::schema::FieldIdx)],
) -> R<Value> {
    let s = this(n)?;
    if !translate_args_native(args) {
        return host(ctx, name, n, TRANSLATE, args);
    }
    let inst = node(s);
    let c = translate_of(ctx, &get(ctx, &inst, "center")?, &args[0], &args[1])?;
    with_center(ctx, &inst, out, c, rest)
}

fn moved_center_rotate(
    ctx: &Ctx,
    name: &str,
    n: Option<&NodeRef>,
    args: &[Value],
    out: TypeId,
    rest: &[(&str, crate::schema::FieldIdx)],
) -> R<Value> {
    let s = this(n)?;
    if !rotate_args_native(args) {
        return host(ctx, name, n, ROTATE, args);
    }
    let inst = node(s);
    let center = center_or_origin(ctx, &inst, &args[1])?;
    let c = rotate_of(ctx, &get(ctx, &inst, "center")?, &args[0], &center)?;
    with_center(ctx, &inst, out, c, rest)
}

const CIRCLE_REST: &[(&str, crate::schema::FieldIdx)] = &[("radius", fld::Circle::radius)];
const ELLIPSE_REST: &[(&str, crate::schema::FieldIdx)] = &[("a", fld::Ellipse::a), ("b", fld::Ellipse::b)];
const ELLIPSE_ARC_REST: &[(&str, crate::schema::FieldIdx)] = &[
    ("a", fld::EllipseArc::a),
    ("b", fld::EllipseArc::b),
    ("start_angle", fld::EllipseArc::start_angle),
    ("end_angle", fld::EllipseArc::end_angle),
];

pub fn circle_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    moved_center_translate(ctx, "circle_translate", n, args, ty::Circle, CIRCLE_REST)
}

pub fn circle_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    moved_center_rotate(ctx, "circle_rotate", n, args, ty::Circle, CIRCLE_REST)
}

pub fn ellipse_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    moved_center_translate(ctx, "ellipse_translate", n, args, ty::Ellipse, ELLIPSE_REST)
}

pub fn ellipse_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    moved_center_rotate(ctx, "ellipse_rotate", n, args, ty::Ellipse, ELLIPSE_REST)
}

pub fn ellipse_arc_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    moved_center_translate(ctx, "ellipse_arc_translate", n, args, ty::EllipseArc, ELLIPSE_ARC_REST)
}

pub fn ellipse_arc_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    moved_center_rotate(ctx, "ellipse_arc_rotate", n, args, ty::EllipseArc, ELLIPSE_ARC_REST)
}

// ------------------------------------------------------------------ Polygon / custom shapes

fn map_translate(
    ctx: &Ctx,
    name: &str,
    n: Option<&NodeRef>,
    args: &[Value],
    src: &str,
    out: TypeId,
    out_field: crate::schema::FieldIdx,
) -> R<Value> {
    let s = this(n)?;
    if !translate_args_native(args) {
        return host(ctx, name, n, TRANSLATE, args);
    }
    map_list(ctx, &node(s), src, out, out_field, |p| translate_of(ctx, p, &args[0], &args[1]))
}

fn map_rotate(
    ctx: &Ctx,
    name: &str,
    n: Option<&NodeRef>,
    args: &[Value],
    src: &str,
    out: TypeId,
    out_field: crate::schema::FieldIdx,
) -> R<Value> {
    let s = this(n)?;
    if !rotate_args_native(args) {
        return host(ctx, name, n, ROTATE, args);
    }
    let inst = node(s);
    let center = center_or_origin(ctx, &inst, &args[1])?;
    map_list(ctx, &inst, src, out, out_field, |p| rotate_of(ctx, p, &args[0], &center))
}

pub fn polygon_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    map_translate(ctx, "polygon_translate", n, args, "lines", ty::Polygon, fld::Polygon::lines)
}

pub fn polygon_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    map_rotate(ctx, "polygon_rotate", n, args, "lines", ty::Polygon, fld::Polygon::lines)
}

pub fn custom_closed_shape_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    map_translate(
        ctx,
        "custom_closed_shape_translate",
        n,
        args,
        "primitives",
        ty::CustomClosedShape,
        fld::CustomClosedShape::primitives,
    )
}

pub fn custom_closed_shape_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    map_rotate(
        ctx,
        "custom_closed_shape_rotate",
        n,
        args,
        "primitives",
        ty::CustomClosedShape,
        fld::CustomClosedShape::primitives,
    )
}

pub fn custom_open_shape_translate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    map_translate(
        ctx,
        "custom_open_shape_translate",
        n,
        args,
        "primitives",
        ty::CustomOpenShape,
        fld::CustomOpenShape::primitives,
    )
}

pub fn custom_open_shape_rotate(ctx: &Ctx, n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    map_rotate(
        ctx,
        "custom_open_shape_rotate",
        n,
        args,
        "primitives",
        ty::CustomOpenShape,
        fld::CustomOpenShape::primitives,
    )
}

// ------------------------------------------------------------------ from_points

/// One input point of a `from_points` call, as far as Rust handles it.
enum Raw {
    /// A `Point` node.
    Point(Value),
    /// An `(x, y[, …])` sequence of Python numbers.
    Coords(Vec<Value>),
}

/// The items of `points` when every one is a Point or a sequence of numbers;
/// `None` when Python protocols are needed (numpy arrays, generators, other objects).
fn raw_points(points: &Value) -> Option<Vec<Raw>> {
    let Value::List(l) = points else { return None };
    let mut out = Vec::new();
    for it in l.items() {
        match &it {
            Value::Node(nd) if nd.ty == ty::Point => out.push(Raw::Point(it.clone())),
            Value::List(c) => {
                let vals = c.items();
                if !vals.iter().all(is_num) {
                    return None;
                }
                out.push(Raw::Coords(vals));
            }
            _ => return None,
        }
    }
    Some(out)
}

fn same_node(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Node(x), Value::Node(y)) => x.ptr() == y.ptr(),
        (Value::None, Value::None) => true,
        _ => false,
    }
}

/// `Polygon.from_points(sketch, points)` (static): closed polygon through the
/// points, a repeated closing point dropped.
pub fn polygon_from_points(ctx: &Ctx, _n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let (sketch, points) = (&args[0], &args[1]);
    let Some(raws) = raw_points(points) else {
        return host(ctx, "polygon_from_points", None, FROM_POINTS, args);
    };
    // Dry run (no nodes): the vertex coordinates and whether Python would raise.
    // Python raises after building some Points, so an invalid input goes to
    // Python as a whole — same nodes, same exception.
    let same = |a: (f64, f64), b: (f64, f64)| (a.0 - b.0).abs() <= 1e-9 && (a.1 - b.1).abs() <= 1e-9;
    let mut coords: Vec<(f64, f64)> = Vec::new();
    let mut valid = true;
    for r in &raws {
        match r {
            Raw::Point(p) => {
                if !same_node(&get(ctx, p, "sketch")?, sketch) {
                    valid = false;
                    break;
                }
                match (coord(ctx, p, "x")?.as_f64(), coord(ctx, p, "y")?.as_f64()) {
                    (Some(x), Some(y)) => coords.push((x, y)),
                    _ => {
                        valid = false;
                        break;
                    }
                }
            }
            Raw::Coords(c) => {
                if c.len() != 2 {
                    valid = false;
                    break;
                }
                coords.push((c[0].as_f64().unwrap(), c[1].as_f64().unwrap()));
            }
        }
    }
    if valid {
        let mut m = coords.len();
        if m > 1 && same(coords[0], coords[m - 1]) {
            m -= 1;
        }
        valid = m >= 3 && (0..m - 1).all(|i| !same(coords[i], coords[i + 1]));
    }
    if !valid {
        return host(ctx, "polygon_from_points", None, FROM_POINTS, args);
    }

    let mut vertices: Vec<Value> = Vec::with_capacity(raws.len());
    for (r, (x, y)) in raws.iter().zip(coords.iter()) {
        vertices.push(match r {
            Raw::Point(p) => p.clone(),
            Raw::Coords(_) => point_v(ctx, sketch.clone(), Value::Float(*x), Value::Float(*y))?,
        });
    }
    let m = vertices.len();
    if m > 1 && same(coords[0], coords[m - 1]) {
        vertices.pop();
    }
    let k = vertices.len();
    let mut lines = Vec::with_capacity(k);
    for i in 0..k {
        lines.push(line(ctx, &vertices[i], &vertices[(i + 1) % k])?);
    }
    rt::construct(ctx, ty::Polygon, vec![(fld::Polygon::lines, Value::list(lines))])
}

const EPS: f64 = 1e-9;

/// Flat vertex coordinates and per-edge bulges (`None`: all straight).
type Profile = (Vec<f64>, Option<Vec<f64>>);

/// `compact._split_points` + `validate_profile`: flat coords and bulges (None
/// when all straight), or `None` when Python would raise (or needs Python).
fn compact_profile(ctx: &Ctx, points: &Value, closed: bool) -> R<Option<Profile>> {
    let Some(raws) = raw_points(points) else { return Ok(None) };
    let mut verts: Vec<(f64, f64, f64)> = Vec::new();
    for r in &raws {
        match r {
            Raw::Point(p) => match (coord(ctx, p, "x")?.as_f64(), coord(ctx, p, "y")?.as_f64()) {
                (Some(x), Some(y)) => verts.push((x, y, 0.0)),
                _ => return Ok(None),
            },
            Raw::Coords(c) => {
                if c.len() != 2 && c.len() != 3 {
                    return Ok(None);
                }
                let f = |i: usize| c[i].as_f64().unwrap();
                verts.push((f(0), f(1), if c.len() == 3 { f(2) } else { 0.0 }));
            }
        }
    }
    if closed && verts.len() > 1 {
        let (a, b) = (verts[0], verts[verts.len() - 1]);
        if (a.0 - b.0).abs() <= EPS && (a.1 - b.1).abs() <= EPS {
            verts.pop();
        }
    }
    let coords: Vec<f64> = verts.iter().flat_map(|v| [v.0, v.1]).collect();
    let mut bulges: Vec<f64> = verts.iter().map(|v| v.2).collect();
    if !closed {
        bulges.pop();
    }
    let bulges = if bulges.iter().any(|b| b.abs() > EPS) { Some(bulges) } else { None };

    // validate_profile
    let n = verts.len();
    if n < if closed { 3 } else { 2 } {
        return Ok(None);
    }
    let n_edges = if closed { n } else { n - 1 };
    if let Some(b) = &bulges {
        if b.len() != n_edges || b.iter().any(|x| !x.is_finite()) {
            return Ok(None);
        }
    }
    for i in 0..n_edges {
        let (a, b) = (verts[i], verts[(i + 1) % n]);
        if hypot(&[b.0 - a.0, b.1 - a.1]) <= EPS {
            return Ok(None);
        }
    }
    Ok(Some((coords, bulges)))
}

fn compact_from_points(ctx: &Ctx, name: &str, args: &[Value], closed: bool) -> R<Value> {
    let (sketch, points) = (&args[0], &args[1]);
    let Some((coords, bulges)) = compact_profile(ctx, points, closed)? else {
        // Python raises CompactProfileError (after building the shape), or the
        // input needs Python protocols.
        return host(ctx, name, None, FROM_POINTS, args);
    };
    let floats = |v: Vec<f64>| Value::list(v.into_iter().map(Value::Float).collect());
    let bulges = bulges.map(floats).unwrap_or(Value::None);
    let (t, f_sketch, f_coords, f_bulges) = if closed {
        (ty::CompactPolygon, fld::CompactPolygon::sketch, fld::CompactPolygon::coords, fld::CompactPolygon::bulges)
    } else {
        (ty::CompactPolyline, fld::CompactPolyline::sketch, fld::CompactPolyline::coords, fld::CompactPolyline::bulges)
    };
    rt::construct(ctx, t, vec![(f_sketch, sketch.clone()), (f_coords, floats(coords)), (f_bulges, bulges)])
}

/// `CompactPolygon.from_points(sketch, points)` (static).
pub fn compact_polygon_from_points(ctx: &Ctx, _n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    compact_from_points(ctx, "compact_polygon_from_points", args, true)
}

/// `CompactPolyline.from_points(sketch, points)` (static).
pub fn compact_polyline_from_points(ctx: &Ctx, _n: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    compact_from_points(ctx, "compact_polyline_from_points", args, false)
}

#[cfg(test)]
mod tests {
    use super::np_det3;

    #[test]
    fn det_matches_numpy() {
        // Values checked against numpy 2.4 (Accelerate) np.linalg.det.
        assert_eq!(np_det3([[1.0, 2.0, 1.0], [3.0, 4.0, 1.0], [5.0, 7.0, 1.0]]), 2.0000000000000018);
        assert_eq!(np_det3([[1418.4, -29.4, 18.04], [397.8, -7.24, -18.59], [95.12, 8.556, -4.68]]), 344742.48656);
        assert_eq!(np_det3([[0.0, 0.0, 1.0], [1.0, 0.0, 1.0], [2.0, 0.0, 1.0]]), 0.0);
    }
}
