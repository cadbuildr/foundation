//! Derived sketch geometry: hole/rib/fillet profiles, arc control points, polylines
//! (`compute_functions.py`, `compact.py`, `holes.py`). Every port builds the same
//! nodes in the same order, with the same float operations, as the Python version.

use super::geometry::hypot;
use super::{arc, float_param, get, line, num, point, ExternImpl};
use crate::builtins;
use crate::gen::{self, fld, ty};
use crate::json::py_float_repr;
use crate::node::NodeRef;
use crate::rt::{self, Ctx, Error, ErrorKind, R};
use crate::schema::{ExternId, FieldIdx};
use crate::value::Value;

/// The Rust ports in this file, by schema name.
pub fn ported(name: &str) -> Option<ExternImpl> {
    #[allow(unused_imports)]
    use ExternImpl::*;
    Some(match name {
        "compute_hole_axis_line" => Derive(compute_hole_axis_line),
        "compute_clearance_radius" => Derive(compute_clearance_radius),
        "compute_countersink_profile_lines" => Derive(compute_countersink_profile_lines),
        "compute_tap_drill_radius" => Derive(compute_tap_drill_radius),
        "compute_counterbore_profile_lines" => Derive(compute_counterbore_profile_lines),
        "compute_fillet_polyline_primitives" => Derive(compute_fillet_polyline_primitives),
        "compute_rib_lines" => Derive(compute_rib_lines),
        "compute_compact_polygon_primitives" => Derive(compute_compact_polygon_primitives),
        "compute_compact_polyline_primitives" => Derive(compute_compact_polyline_primitives),
        "compute_helix2d_points" => Derive(compute_helix2d_points),
        "compute_jern_arc_endpoint" => Derive(compute_jern_arc_endpoint),
        "compute_jern_arc_midpoint" => Derive(compute_jern_arc_midpoint),
        "compute_polyline_primitives" => Derive(compute_polyline_primitives),
        "compute_sagitta_arc_control_point" => Derive(compute_sagitta_arc_control_point),
        "compute_tangent_arc_control_point" => Derive(compute_tangent_arc_control_point),
        _ => return None,
    })
}

// ------------------------------------------------------------------ helpers
// (`path` / `fval` / `node` copied from geometry.rs, where they are private.)

/// `v.<a>.<b>…` on node values.
fn path(ctx: &Ctx, v: &Value, steps: &[&str]) -> R<Value> {
    let mut cur = v.clone();
    for s in steps {
        cur = get(ctx, &cur, s)?;
    }
    Ok(cur)
}

/// `v.<a>.<b>….value` as f64.
fn fval(ctx: &Ctx, v: &Value, steps: &[&str]) -> R<f64> {
    let mut s: Vec<&str> = steps.to_vec();
    s.push("value");
    num(&path(ctx, v, &s)?)
}

fn node(n: &NodeRef) -> Value {
    Value::Node(n.clone())
}

/// `list(v)` of a list value.
fn items(v: &Value) -> R<Vec<Value>> {
    match v {
        Value::List(l) => Ok(l.items()),
        other => Err(Error::type_error(format!("'{}' object is not iterable", other.type_name()))),
    }
}

/// A one-argument `math` function with CPython's domain / range errors.
fn m1(f: fn(&[Value]) -> R<Value>, x: f64) -> R<f64> {
    match f(&[Value::Float(x)])? {
        Value::Float(r) => Ok(r),
        other => num(&other),
    }
}

fn m_atan2(y: f64, x: f64) -> R<f64> {
    match builtins::atan2(&[Value::Float(y), Value::Float(x)])? {
        Value::Float(r) => Ok(r),
        other => num(&other),
    }
}

/// `math.radians`: `x * (pi / 180)`.
fn radians(x: f64) -> f64 {
    const DEG_TO_RAD: f64 = std::f64::consts::PI / 180.0;
    x * DEG_TO_RAD
}

/// Python float `a / b` (ZeroDivisionError on a zero divisor).
fn div(a: f64, b: f64) -> R<f64> {
    if b == 0.0 {
        return Err(Error::new(ErrorKind::ZeroDivision, "float division by zero"));
    }
    Ok(a / b)
}

/// `math.isclose(a, b, rel_tol=rel, abs_tol=0.0)`.
fn isclose(a: f64, b: f64, rel: f64) -> bool {
    if a == b {
        return true;
    }
    if a.is_infinite() || b.is_infinite() {
        return false;
    }
    let diff = (b - a).abs();
    diff <= (rel * b).abs() || diff <= (rel * a).abs() || diff <= 0.0
}

/// Python `min(a, b)` / `max(a, b)` (first extreme kept; NaN never wins).
fn py_min(a: f64, b: f64) -> f64 {
    if b < a {
        b
    } else {
        a
    }
}
fn py_max(a: f64, b: f64) -> f64 {
    if b > a {
        b
    } else {
        a
    }
}

/// Python `format(x, "g")` (6 significant digits, trailing zeros stripped).
fn py_g(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    if x == 0.0 {
        return if x.is_sign_negative() { "-0".into() } else { "0".into() };
    }
    let sci = format!("{:.5e}", x);
    let (mant, exp) = sci.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let strip = |s: &str| -> String {
        if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s.to_string()
        }
    };
    if (-4..6).contains(&exp) {
        strip(&format!("{:.*}", (5 - exp) as usize, x))
    } else {
        format!("{}e{}{:02}", strip(mant), if exp < 0 { '-' } else { '+' }, exp.abs())
    }
}

/// Python `format(x, ".3f")`.
fn py_f3(x: f64) -> String {
    if x.is_nan() {
        return "nan".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "inf".into() } else { "-inf".into() };
    }
    format!("{:.3}", x)
}

// ------------------------------------------------------------------ arcs

/// `SagittaArc.p2`.
pub fn compute_sagitta_arc_control_point(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let (p1x, p1y) = (fval(ctx, &inst, &["p1", "x"])?, fval(ctx, &inst, &["p1", "y"])?);
    let (p3x, p3y) = (fval(ctx, &inst, &["p3", "x"])?, fval(ctx, &inst, &["p3", "y"])?);
    let sketch = path(ctx, &inst, &["p1", "sketch"])?;
    let sagitta = fval(ctx, &inst, &["sagitta"])?;
    let (mx, my) = ((p1x + p3x) / 2.0, (p1y + p3y) / 2.0);
    let (dx, dy) = (p3x - p1x, p3y - p1y);
    let length = hypot(&[dx, dy]);
    if length == 0.0 {
        return Err(Error::value("SagittaArc requires distinct p1 and p3"));
    }
    let (nx, ny) = (div(-dy, length)?, div(dx, length)?);
    point(ctx, &sketch, mx + nx * sagitta, my + ny * sagitta)
}

/// `TangentArc.p2`.
pub fn compute_tangent_arc_control_point(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let (p1x, p1y) = (fval(ctx, &inst, &["p1", "x"])?, fval(ctx, &inst, &["p1", "y"])?);
    let (p3x, p3y) = (fval(ctx, &inst, &["p3", "x"])?, fval(ctx, &inst, &["p3", "y"])?);
    let (tx, ty) = (fval(ctx, &inst, &["tangent", "x"])?, fval(ctx, &inst, &["tangent", "y"])?);
    let sketch = path(ctx, &inst, &["p1", "sketch"])?;

    let (cx, cy) = (p3x - p1x, p3y - p1y);
    let chord_len_sq = cx * cx + cy * cy;
    if chord_len_sq == 0.0 {
        return Err(Error::value("TangentArc requires distinct p1 and p3"));
    }
    let t_norm = hypot(&[tx, ty]);
    if t_norm == 0.0 {
        return Err(Error::value("TangentArc tangent vector must be non-zero"));
    }
    let (tx, ty) = (tx / t_norm, ty / t_norm);
    let (nx, ny) = (-ty, tx);
    let n_dot_c = nx * cx + ny * cy;
    if n_dot_c.abs() < 1e-12 {
        let (mx, my) = ((p1x + p3x) / 2.0, (p1y + p3y) / 2.0);
        return point(ctx, &sketch, mx, my);
    }
    let r = div(chord_len_sq, 2.0 * n_dot_c)?;
    let (ox, oy) = (p1x + r * nx, p1y + r * ny);
    let (a1x, a1y) = (p1x - ox, p1y - oy);
    let (a3x, a3y) = (p3x - ox, p3y - oy);
    let cross = a1x * a3y - a1y * a3x;
    let dot = a1x * a3x + a1y * a3y;
    let mut full_angle = m_atan2(cross, dot)?;
    let (ccw_tan_x, ccw_tan_y) = (-a1y, a1x);
    if tx * ccw_tan_x + ty * ccw_tan_y < 0.0 {
        if full_angle > 0.0 {
            full_angle -= 2.0 * std::f64::consts::PI;
        } else if full_angle == 0.0 {
            full_angle = -2.0 * std::f64::consts::PI;
        }
    } else if full_angle < 0.0 {
        full_angle += 2.0 * std::f64::consts::PI;
    }
    let half = full_angle / 2.0;
    let (cos_h, sin_h) = (m1(builtins::cos, half)?, m1(builtins::sin, half)?);
    let rx = cos_h * a1x - sin_h * a1y;
    let ry = sin_h * a1x + cos_h * a1y;
    point(ctx, &sketch, ox + rx, oy + ry)
}

/// JernArc start, normalized tangent, radius, sweep (degrees) and sketch.
fn jern_inputs(ctx: &Ctx, inst: &Value) -> R<(f64, f64, f64, f64, f64, f64, Value)> {
    let (sx, sy) = (fval(ctx, inst, &["start", "x"])?, fval(ctx, inst, &["start", "y"])?);
    let (tx, ty) = (fval(ctx, inst, &["tangent", "x"])?, fval(ctx, inst, &["tangent", "y"])?);
    let radius = fval(ctx, inst, &["radius"])?;
    let sweep_deg = fval(ctx, inst, &["arc_size_deg"])?;
    let sketch = path(ctx, inst, &["start", "sketch"])?;
    Ok((sx, sy, tx, ty, radius, sweep_deg, sketch))
}

/// `start` rotated by `theta` about the JernArc center.
fn jern_rotate(ctx: &Ctx, sketch: &Value, sx: f64, sy: f64, tx: f64, ty: f64, t_norm: f64, radius: f64, theta: f64) -> R<Value> {
    let (tx, ty) = (div(tx, t_norm)?, div(ty, t_norm)?);
    let (nx, ny) = (-ty, tx);
    let (ox, oy) = (sx + radius * nx, sy + radius * ny);
    let theta = radians(theta);
    let (cos_t, sin_t) = (m1(builtins::cos, theta)?, m1(builtins::sin, theta)?);
    let (rx, ry) = (sx - ox, sy - oy);
    let ex = ox + cos_t * rx - sin_t * ry;
    let ey = oy + sin_t * rx + cos_t * ry;
    point(ctx, sketch, ex, ey)
}

/// `JernArc.p3`.
pub fn compute_jern_arc_endpoint(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let (sx, sy, tx, ty, radius, sweep_deg, sketch) = jern_inputs(ctx, &node(n))?;
    let t_norm = hypot(&[tx, ty]);
    if t_norm == 0.0 {
        return Err(Error::value("JernArc tangent vector must be non-zero"));
    }
    jern_rotate(ctx, &sketch, sx, sy, tx, ty, t_norm, radius, sweep_deg)
}

/// `JernArc.p2` (no zero-tangent check in Python: dividing by zero raises).
pub fn compute_jern_arc_midpoint(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let (sx, sy, tx, ty, radius, sweep_deg, sketch) = jern_inputs(ctx, &node(n))?;
    let t_norm = hypot(&[tx, ty]);
    jern_rotate(ctx, &sketch, sx, sy, tx, ty, t_norm, radius, sweep_deg / 2.0)
}

/// `Helix2D.spiral_points`: Archimedean spiral samples.
pub fn compute_helix2d_points(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let cx = fval(ctx, &inst, &["center", "x"])?;
    let cy = fval(ctx, &inst, &["center", "y"])?;
    let sketch = path(ctx, &inst, &["center", "sketch"])?;
    let pitch = fval(ctx, &inst, &["pitch"])?;
    let radius_outer = fval(ctx, &inst, &["radius_outer"])?;
    let mut n_turns = fval(ctx, &inst, &["n_turns"])?;
    if n_turns <= 0.0 {
        return Err(Error::value("Helix2D.n_turns must be positive"));
    }
    let expected_outer = pitch * n_turns;
    if !isclose(expected_outer, radius_outer, 1e-3) {
        n_turns = div(radius_outer, pitch)?;
    }
    // min(512, max(32, int(32 * n_turns)))
    let raw = 32.0 * n_turns;
    if raw.is_nan() {
        return Err(Error::value("cannot convert float NaN to integer"));
    }
    if raw.is_infinite() {
        return Err(Error::new(ErrorKind::Overflow, "cannot convert float infinity to integer"));
    }
    let t = raw.trunc();
    let samples: i64 = if t >= 512.0 {
        512
    } else if t <= 32.0 {
        32
    } else {
        t as i64
    };
    let two_pi = 2.0 * std::f64::consts::PI;
    let mut out = Vec::with_capacity(samples as usize + 1);
    for i in 0..=samples {
        let t = i as f64 / samples as f64;
        let theta = t * n_turns * 2.0 * std::f64::consts::PI;
        let r = pitch * theta / two_pi;
        let x = cx + r * m1(builtins::cos, theta)?;
        let y = cy + r * m1(builtins::sin, theta)?;
        out.push(point(ctx, &sketch, x, y)?);
    }
    Ok(Value::list(out))
}

// ------------------------------------------------------------------ polylines

/// `Polyline.primitives`: N-1 consecutive Lines.
pub fn compute_polyline_primitives(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let pts = items(&get(ctx, &node(n), "points")?)?;
    if pts.len() < 2 {
        return Err(Error::value("Polyline requires at least 2 points"));
    }
    let mut out = Vec::with_capacity(pts.len() - 1);
    for i in 0..pts.len() - 1 {
        out.push(line(ctx, &pts[i], &pts[i + 1])?);
    }
    Ok(Value::list(out))
}

/// `Rib.lines`: the polyline plus the closing chord.
pub fn compute_rib_lines(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let pts = items(&get(ctx, &node(n), "points")?)?;
    if pts.len() < 3 {
        return Err(Error::value("Rib needs at least 3 points (two segments and the closing chord)"));
    }
    let k = pts.len();
    let mut out = Vec::with_capacity(k);
    for i in 0..k {
        out.push(line(ctx, &pts[i], &pts[(i + 1) % k])?);
    }
    Ok(Value::list(out))
}

/// `FilletPolyline.primitives`: interior corners replaced by tangent arcs.
pub fn compute_fillet_polyline_primitives(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let pts = items(&get(ctx, &inst, "points")?)?;
    if pts.len() < 2 {
        return Err(Error::value("FilletPolyline requires at least 2 points"));
    }
    let radius = fval(ctx, &inst, &["radius"])?;
    if radius <= 0.0 {
        return Err(Error::value("FilletPolyline.radius must be positive"));
    }
    let sketch = get(ctx, &pts[0], "sketch")?;
    let mut coords: Vec<(f64, f64)> = Vec::with_capacity(pts.len());
    for p in &pts {
        coords.push((fval(ctx, p, &["x"])?, fval(ctx, p, &["y"])?));
    }
    let pt = |c: (f64, f64)| point(ctx, &sketch, c.0, c.1);
    let normalize = |vx: f64, vy: f64| -> (f64, f64) {
        let mag = hypot(&[vx, vy]);
        if mag == 0.0 {
            (0.0, 0.0)
        } else {
            (vx / mag, vy / mag)
        }
    };
    if pts.len() == 2 {
        return Ok(Value::list(vec![line(ctx, &pts[0], &pts[1])?]));
    }
    let mut primitives = Vec::new();
    let mut prev_end = coords[0];
    for i in 1..coords.len() - 1 {
        let (a, b, c) = (coords[i - 1], coords[i], coords[i + 1]);
        let (ux, uy) = normalize(a.0 - b.0, a.1 - b.1);
        let (vx, vy) = normalize(c.0 - b.0, c.1 - b.1);
        let cos_2alpha = ux * vx + uy * vy;
        let cos_2alpha = py_max(-1.0, py_min(1.0, cos_2alpha));
        let two_alpha = m1(builtins::acos, cos_2alpha)?;
        let alpha = two_alpha / 2.0;
        if isclose(alpha, 0.0, 1e-9) || isclose(alpha, std::f64::consts::PI / 2.0, 1e-9) {
            let p1 = pt(prev_end)?;
            let p2 = pt(b)?;
            primitives.push(line(ctx, &p1, &p2)?);
            prev_end = b;
            continue;
        }
        let tan_dist = div(radius, m1(builtins::tan, alpha)?)?;
        let seg_in_len = hypot(&[b.0 - a.0, b.1 - a.1]);
        let seg_out_len = hypot(&[c.0 - b.0, c.1 - b.1]);
        if tan_dist > seg_in_len || tan_dist > seg_out_len {
            return Err(Error::value(format!(
                "FilletPolyline: radius {} too large for vertex {} — requires {} of segment length but adjacent segments are {}, {}",
                py_float_repr(radius),
                i,
                py_f3(tan_dist),
                py_f3(seg_in_len),
                py_f3(seg_out_len)
            )));
        }
        let t_in = (b.0 + ux * tan_dist, b.1 + uy * tan_dist);
        let t_out = (b.0 + vx * tan_dist, b.1 + vy * tan_dist);
        let (bx, by) = normalize(ux + vx, uy + vy);
        let sin_alpha = m1(builtins::sin, alpha)?;
        let mid_offset = radius * (div(1.0, sin_alpha)? - 1.0);
        let mid = (b.0 + bx * mid_offset, b.1 + by * mid_offset);

        let p1 = pt(prev_end)?;
        let p2 = pt(t_in)?;
        primitives.push(line(ctx, &p1, &p2)?);
        let q1 = pt(t_in)?;
        let q2 = pt(mid)?;
        let q3 = pt(t_out)?;
        primitives.push(arc(ctx, &q1, &q2, &q3)?);
        prev_end = t_out;
    }
    let p1 = pt(prev_end)?;
    let p2 = pt(coords[coords.len() - 1])?;
    primitives.push(line(ctx, &p1, &p2)?);
    Ok(Value::list(primitives))
}

// ------------------------------------------------------------------ compact profiles

const EPS: f64 = 1e-9;

/// `validate_profile` (compact.py): vertices and per-edge bulges, or the message
/// of the `CompactProfileError`.
fn validate_profile(ctx: &Ctx, inst: &Value, closed: bool) -> R<Result<(Vec<(f64, f64)>, Vec<f64>), String>> {
    let what = if closed { "CompactPolygon" } else { "CompactPolyline" };
    let coords = items(&get(ctx, inst, "coords")?)?;
    let bulges = get(ctx, inst, "bulges")?;
    let mut vals = Vec::with_capacity(coords.len());
    for c in &coords {
        vals.push(num(c)?);
    }
    if vals.len() % 2 != 0 {
        return Ok(Err(format!(
            "{what}.coords must be a flat [x0, y0, x1, y1, ...] list; got an odd length {}",
            vals.len()
        )));
    }
    let vertices: Vec<(f64, f64)> = vals.chunks(2).map(|c| (c[0], c[1])).collect();
    let least = if closed { 3 } else { 2 };
    if vertices.len() < least {
        return Ok(Err(format!("{what} needs at least {least} vertices; got {}", vertices.len())));
    }
    let n = vertices.len();
    let n_edges = if closed { n } else { n - 1 };
    // `_edge_bulges`: `if not bulges` (None or empty) → all straight.
    let bulge_items = match &bulges {
        Value::None => Vec::new(),
        v => items(v)?,
    };
    let edge_bulges = if bulge_items.is_empty() {
        vec![0.0; n_edges]
    } else {
        let mut out = Vec::with_capacity(bulge_items.len());
        for b in &bulge_items {
            out.push(num(b)?);
        }
        if out.len() != n_edges {
            return Ok(Err(format!("{what}.bulges needs one value per edge ({n_edges}); got {}", out.len())));
        }
        for (i, b) in out.iter().enumerate() {
            if !b.is_finite() {
                return Ok(Err(format!("{what}.bulges[{i}] is not finite")));
            }
        }
        out
    };
    for i in 0..n_edges {
        let (a, b) = (vertices[i], vertices[(i + 1) % n]);
        if hypot(&[b.0 - a.0, b.1 - a.1]) <= EPS {
            return Ok(Err(format!(
                "{what}: edge {i} from vertex {i} to vertex {} has zero length at ({}, {})",
                (i + 1) % n,
                py_g(a.0),
                py_g(a.1)
            )));
        }
    }
    Ok(Ok((vertices, edge_bulges)))
}

/// `edge_primitives` (compact.py): one shared Point per vertex, Lines and
/// three-point Arcs.
fn edge_primitives(ctx: &Ctx, sketch: &Value, vertices: &[(f64, f64)], bulges: &[f64], closed: bool) -> R<Value> {
    let mut points = Vec::with_capacity(vertices.len());
    for &(x, y) in vertices {
        points.push(point(ctx, sketch, x, y)?);
    }
    let n = vertices.len();
    let mut out = Vec::new();
    for i in 0..(if closed { n } else { n - 1 }) {
        let j = (i + 1) % n;
        if bulges[i].abs() <= EPS {
            out.push(line(ctx, &points[i], &points[j])?);
        } else {
            let (a, b) = (vertices[i], vertices[j]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let chord = hypot(&[dx, dy]);
            let s = bulges[i] * chord / 2.0;
            let mx = (a.0 + b.0) / 2.0 + div(s * dy, chord)?;
            let my = (a.1 + b.1) / 2.0 - div(s * dx, chord)?;
            let mid = point(ctx, sketch, mx, my)?;
            out.push(arc(ctx, &points[i], &mid, &points[j])?);
        }
    }
    Ok(Value::list(out))
}

fn compact_primitives(ctx: &Ctx, n: &NodeRef, f: FieldIdx, closed: bool, ext: ExternId) -> R<Value> {
    let inst = node(n);
    match validate_profile(ctx, &inst, closed)? {
        Ok((vertices, bulges)) => {
            let sketch = get(ctx, &inst, "sketch")?;
            edge_primitives(ctx, &sketch, &vertices, &bulges, closed)
        }
        // The Python raises `CompactProfileError` (a ValueError subclass that
        // callers catch by class): let the host raise it when there is one.
        // The validation builds no nodes, so nothing differs but the exception.
        Err(msg) => match ctx.host() {
            Some(h) => h.call_derive(ctx, ext, n, f),
            None => Err(Error::value(msg)),
        },
    }
}

/// `CompactPolygon.primitives`.
pub fn compute_compact_polygon_primitives(ctx: &Ctx, n: &NodeRef, f: FieldIdx) -> R<Value> {
    compact_primitives(ctx, n, f, true, gen::ext::compute_compact_polygon_primitives)
}

/// `CompactPolyline.primitives`.
pub fn compute_compact_polyline_primitives(ctx: &Ctx, n: &NodeRef, f: FieldIdx) -> R<Value> {
    compact_primitives(ctx, n, f, false, gen::ext::compute_compact_polyline_primitives)
}

// ------------------------------------------------------------------ hole wizard

/// `ISO_METRIC_COARSE` (holes.py), in dict order:
/// size → (coarse pitch, tap drill Ø, clearance Ø close, normal, loose).
const ISO_METRIC_COARSE: [(f64, [f64; 5]); 15] = [
    (1.6, [0.35, 1.25, 1.7, 1.8, 2.0]),
    (2.0, [0.40, 1.6, 2.2, 2.4, 2.6]),
    (2.5, [0.45, 2.05, 2.7, 2.9, 3.1]),
    (3.0, [0.50, 2.5, 3.2, 3.4, 3.6]),
    (4.0, [0.70, 3.3, 4.3, 4.5, 4.8]),
    (5.0, [0.80, 4.2, 5.3, 5.5, 5.8]),
    (6.0, [1.00, 5.0, 6.4, 6.6, 7.0]),
    (8.0, [1.25, 6.8, 8.4, 9.0, 10.0]),
    (10.0, [1.50, 8.5, 10.5, 11.0, 12.0]),
    (12.0, [1.75, 10.2, 13.0, 13.5, 14.5]),
    (14.0, [2.00, 12.0, 15.0, 15.5, 16.5]),
    (16.0, [2.00, 14.0, 17.0, 17.5, 18.5]),
    (20.0, [2.50, 17.5, 21.0, 22.0, 24.0]),
    (24.0, [3.00, 21.0, 25.0, 26.0, 28.0]),
    (30.0, [3.50, 26.5, 31.0, 33.0, 35.0]),
];

/// `holes._row`.
fn iso_row(size: f64) -> R<[f64; 5]> {
    for (key, row) in ISO_METRIC_COARSE.iter() {
        if (key - size).abs() < 1e-6 {
            return Ok(*row);
        }
    }
    let sizes: Vec<String> = ISO_METRIC_COARSE.iter().map(|(k, _)| format!("M{}", py_g(*k))).collect();
    Err(Error::value(format!(
        "M{} is not in the ISO metric coarse table ({}). Use Hole(point, radius, depth) with an explicit radius instead.",
        py_g(size),
        sizes.join(", ")
    )))
}

/// `TappedHole.radius`.
pub fn compute_tap_drill_radius(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let size = fval(ctx, &node(n), &["thread_size"])?;
    float_param(ctx, iso_row(size)?[1] / 2.0)
}

/// `ClearanceHole.radius`.
pub fn compute_clearance_radius(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let size = fval(ctx, &inst, &["size"])?;
    let fit = get(ctx, &inst, "fit")?;
    // str(getattr(fit, "value", fit)).upper()
    let (text, repr) = match &fit {
        Value::Enum(e, i) => {
            let t = Value::enum_text(*e, *i);
            (t.to_string(), format!("<{}.{}: '{}'>", fit.type_name(), t, t))
        }
        Value::Str(s) => (s.to_string(), format!("'{s}'")),
        Value::None => ("None".to_string(), "None".to_string()),
        other => return Err(Error::type_error(format!("unexpected hole fit {:?}", other))),
    };
    let col = match text.to_uppercase().as_str() {
        "CLOSE" => 2,
        "NORMAL" => 3,
        "LOOSE" => 4,
        _ => return Err(Error::value(format!("Unknown hole fit {repr}; use CLOSE, NORMAL or LOOSE"))),
    };
    float_param(ctx, iso_row(size)?[col] / 2.0)
}

/// `_hole_revolve_sketch`: a sketch through `point`, perpendicular to its host
/// sketch, whose local Y maps to the host normal.
fn hole_revolve_sketch(ctx: &Ctx, pt: &Value) -> R<Value> {
    let host_frame = path(ctx, pt, &["sketch", "plane", "frame"])?;
    // axis_angle_to_quaternion([1.0, 0.0, 0.0], pi / 2): length = sqrt(1.0) = 1.0.
    let (nx, ny, nz) = (1.0f64 / 1.0, 0.0f64 / 1.0, 0.0f64 / 1.0);
    let half_angle = std::f64::consts::PI / 2.0 / 2.0;
    let (sin_half, cos_half) = (half_angle.sin(), half_angle.cos());
    let rot_quat = vec![
        Value::Float(cos_half),
        Value::Float(nx * sin_half),
        Value::Float(ny * sin_half),
        Value::Float(nz * sin_half),
    ];
    let str_param = |s: &str| rt::construct(ctx, ty::StringParameter, vec![(fld::StringParameter::value, Value::str(s))]);
    let bool_param = |b: bool| rt::construct(ctx, ty::BoolParameter, vec![(fld::BoolParameter::value, Value::Bool(b))]);
    let name = str_param("hole_revolve_frame")?;
    let display = bool_param(false)?;
    let position = vec![get(ctx, &get(ctx, pt, "x")?, "value")?, get(ctx, &get(ctx, pt, "y")?, "value")?, Value::Float(0.0)];
    let frame = rt::construct(
        ctx,
        ty::Frame,
        vec![
            (fld::Frame::top_frame, host_frame),
            (fld::Frame::name, name),
            (fld::Frame::display, display),
            (fld::Frame::position, Value::list(position)),
            (fld::Frame::quaternion, Value::list(rot_quat)),
        ],
    )?;
    let pname = str_param("hole_revolve")?;
    let pdisplay = bool_param(false)?;
    let plane = rt::construct(
        ctx,
        ty::Plane,
        vec![(fld::Plane::frame, frame), (fld::Plane::name, pname), (fld::Plane::display, pdisplay)],
    )?;
    rt::construct(ctx, ty::Sketch, vec![(fld::Sketch::plane, plane)])
}

/// `CounterBoreHole.axis_line` / `CounterSinkHole.axis_line`.
pub fn compute_hole_axis_line(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let sketch = hole_revolve_sketch(ctx, &get(ctx, &node(n), "point")?)?;
    let p1 = point(ctx, &sketch, 0.0, -1.0)?;
    let p2 = point(ctx, &sketch, 0.0, 1.0)?;
    line(ctx, &p1, &p2)
}

fn closed_lines(ctx: &Ctx, pts: &[Value]) -> R<Value> {
    let k = pts.len();
    let mut out = Vec::with_capacity(k);
    for i in 0..k {
        out.push(line(ctx, &pts[i], &pts[(i + 1) % k])?);
    }
    Ok(Value::list(out))
}

/// `CounterBoreHole.primitives`: the L-shaped revolve profile.
pub fn compute_counterbore_profile_lines(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let sketch = hole_revolve_sketch(ctx, &get(ctx, &inst, "point")?)?;
    let rad = fval(ctx, &inst, &["radius"])?;
    let depth = fval(ctx, &inst, &["depth"])?;
    let cb_rad = fval(ctx, &inst, &["cbore_radius"])?;
    let cb_depth = fval(ctx, &inst, &["cbore_depth"])?;
    if cb_rad <= rad {
        return Err(Error::value("CounterBoreHole.cbore_radius must exceed radius"));
    }
    if cb_depth >= depth {
        return Err(Error::value("CounterBoreHole.cbore_depth must be less than depth"));
    }
    let pts = [
        point(ctx, &sketch, 0.0, 0.0)?,
        point(ctx, &sketch, cb_rad, 0.0)?,
        point(ctx, &sketch, cb_rad, cb_depth)?,
        point(ctx, &sketch, rad, cb_depth)?,
        point(ctx, &sketch, rad, depth)?,
        point(ctx, &sketch, 0.0, depth)?,
    ];
    closed_lines(ctx, &pts)
}

/// `CounterSinkHole.primitives`: the chamfered-step revolve profile.
pub fn compute_countersink_profile_lines(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let sketch = hole_revolve_sketch(ctx, &get(ctx, &inst, "point")?)?;
    let rad = fval(ctx, &inst, &["radius"])?;
    let depth = fval(ctx, &inst, &["depth"])?;
    let cs_rad = fval(ctx, &inst, &["csink_radius"])?;
    let angle_deg = fval(ctx, &inst, &["csink_angle_deg"])?;
    if cs_rad <= rad {
        return Err(Error::value("CounterSinkHole.csink_radius must exceed radius"));
    }
    if !(0.0 < angle_deg && angle_deg < 180.0) {
        return Err(Error::value("CounterSinkHole.csink_angle_deg must be in (0, 180)"));
    }
    let half_angle = radians(angle_deg) / 2.0;
    let cs_depth = div(cs_rad - rad, m1(builtins::tan, half_angle)?)?;
    if cs_depth >= depth {
        return Err(Error::value(
            "Countersink chamfer depth exceeds total hole depth — increase `depth` or reduce `csink_radius`/cone-angle.",
        ));
    }
    let pts = [
        point(ctx, &sketch, 0.0, 0.0)?,
        point(ctx, &sketch, cs_rad, 0.0)?,
        point(ctx, &sketch, rad, cs_depth)?,
        point(ctx, &sketch, rad, depth)?,
        point(ctx, &sketch, 0.0, depth)?,
    ];
    closed_lines(ctx, &pts)
}
