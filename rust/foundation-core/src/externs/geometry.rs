//! 2D construction externs ported from `compute_functions.py`. Each builds the
//! same points/lines/arcs in the same order as the Python version: the order
//! decides where they land in `Sketch.elements`, which the DAG hashes.

use super::{arc, get, line, num, point, this};
use crate::gen::{fld, ty};
use crate::json::py_float_repr;
use crate::node::NodeRef;
use crate::rt::{self, Ctx, Error, R};
use crate::schema::FieldIdx;
use crate::value::Value;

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

// ------------------------------------------------------------------ CPython math.hypot

#[inline]
fn dl_mul(x: f64, y: f64) -> (f64, f64) {
    let hi = x * y;
    (hi, x.mul_add(y, -hi))
}

#[inline]
fn dl_fast_sum(a: f64, b: f64) -> (f64, f64) {
    let hi = a + b;
    (hi, (a - hi) + b)
}

/// `vector_norm` from CPython's mathmodule.c (3.12+): the correctly-rounded-ish
/// norm `math.hypot` and `math.dist` use. libm `hypot` can differ in the last bit.
fn vector_norm(vec: &mut [f64], max: f64, found_nan: bool) -> f64 {
    if max.is_infinite() {
        return max;
    }
    if found_nan {
        return f64::NAN;
    }
    if max == 0.0 || vec.len() <= 1 {
        return max;
    }
    let max_e = frexp_exp(max);
    if max_e < -1023 {
        for x in vec.iter_mut() {
            *x /= f64::MIN_POSITIVE;
        }
        return f64::MIN_POSITIVE * vector_norm(vec, max / f64::MIN_POSITIVE, found_nan);
    }
    let scale = ldexp1(-max_e);
    let (mut csum, mut frac1, mut frac2) = (1.0f64, 0.0f64, 0.0f64);
    for &x in vec.iter() {
        let x = x * scale;
        let (hi, lo) = dl_mul(x, x);
        let (shi, slo) = dl_fast_sum(csum, hi);
        csum = shi;
        frac1 += lo;
        frac2 += slo;
    }
    let mut h = (csum - 1.0 + (frac1 + frac2)).sqrt();
    let (hi, lo) = dl_mul(-h, h);
    let (shi, slo) = dl_fast_sum(csum, hi);
    csum = shi;
    frac1 += lo;
    frac2 += slo;
    let x = csum - 1.0 + (frac1 + frac2);
    h += x / (2.0 * h);
    h / scale
}

/// Exponent `e` of `frexp(x)` (x = m·2^e, 0.5 ≤ |m| < 1), x finite and nonzero.
fn frexp_exp(x: f64) -> i32 {
    let bits = x.abs().to_bits();
    let exp = ((bits >> 52) & 0x7ff) as i32;
    if exp == 0 {
        // subnormal
        let lz = (bits << 12).leading_zeros() as i32;
        -1022 - lz
    } else {
        exp - 1022
    }
}

/// `ldexp(1.0, e)` for the exponents vector_norm needs.
fn ldexp1(e: i32) -> f64 {
    if e > 1023 {
        // 2^e overflows; split.
        2f64.powi(1023) * 2f64.powi(e - 1023)
    } else if e < -1022 {
        2f64.powi(-1022) * 2f64.powi(e + 1022)
    } else {
        f64::from_bits(((e + 1023) as u64) << 52)
    }
}

/// `math.hypot(*coords)`.
pub fn hypot(coords: &[f64]) -> f64 {
    let mut vec: Vec<f64> = coords.iter().map(|x| x.abs()).collect();
    let mut max = 0.0f64;
    let mut found_nan = false;
    for &x in &vec {
        found_nan |= x.is_nan();
        if x > max {
            max = x;
        }
    }
    vector_norm(&mut vec, max, found_nan)
}

// ------------------------------------------------------------------ derives

/// `SlotCenterToCenter.primitives`.
pub fn compute_slot_center_to_center_primitives(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let (p1x, p1y) = (fval(ctx, &inst, &["p1", "x"])?, fval(ctx, &inst, &["p1", "y"])?);
    let (p2x, p2y) = (fval(ctx, &inst, &["p2", "x"])?, fval(ctx, &inst, &["p2", "y"])?);
    let sketch = path(ctx, &inst, &["p1", "sketch"])?;
    let r = fval(ctx, &inst, &["height"])? / 2.0;
    let (dx, dy) = (p2x - p1x, p2y - p1y);
    let length = hypot(&[dx, dy]);
    if length == 0.0 {
        return Err(Error::value("SlotCenterToCenter requires distinct p1 and p2"));
    }
    let (ux, uy) = (dx / length, dy / length);
    let (nx, ny) = (-uy, ux);
    let pt = |x: f64, y: f64| point(ctx, &sketch, x, y);
    let a1 = pt(p1x + nx * r, p1y + ny * r)?;
    let a2 = pt(p2x + nx * r, p2y + ny * r)?;
    let b1 = pt(p2x - nx * r, p2y - ny * r)?;
    let b2 = pt(p1x - nx * r, p1y - ny * r)?;
    let mid_p2 = pt(p2x + ux * r, p2y + uy * r)?;
    let mid_p1 = pt(p1x - ux * r, p1y - uy * r)?;
    Ok(Value::list(vec![
        line(ctx, &a1, &a2)?,
        arc(ctx, &a2, &mid_p2, &b1)?,
        line(ctx, &b1, &b2)?,
        arc(ctx, &b2, &mid_p1, &a1)?,
    ]))
}

/// `RectangleRounded.primitives`.
pub fn compute_rounded_rectangle_primitives(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let cx = fval(ctx, &inst, &["center", "x"])?;
    let cy = fval(ctx, &inst, &["center", "y"])?;
    let sketch = path(ctx, &inst, &["center", "sketch"])?;
    let w = fval(ctx, &inst, &["w"])?;
    let h = fval(ctx, &inst, &["h"])?;
    let r = fval(ctx, &inst, &["radius"])?;
    if r <= 0.0 {
        return Err(Error::value("RectangleRounded.radius must be positive"));
    }
    let m = if h < w { h } else { w };
    if r > m / 2.0 {
        return Err(Error::value(format!(
            "RectangleRounded.radius ({}) cannot exceed min(w, h)/2 ({})",
            py_float_repr(r),
            py_float_repr(m / 2.0)
        )));
    }
    let pt = |x: f64, y: f64| point(ctx, &sketch, x, y);
    let inv_sqrt2 = 2f64.sqrt() / 2.0;
    let s_w = pt(cx - w / 2.0 + r, cy - h / 2.0)?;
    let s_e = pt(cx + w / 2.0 - r, cy - h / 2.0)?;
    let e_s = pt(cx + w / 2.0, cy - h / 2.0 + r)?;
    let e_n = pt(cx + w / 2.0, cy + h / 2.0 - r)?;
    let n_e = pt(cx + w / 2.0 - r, cy + h / 2.0)?;
    let n_w = pt(cx - w / 2.0 + r, cy + h / 2.0)?;
    let w_n = pt(cx - w / 2.0, cy + h / 2.0 - r)?;
    let w_s = pt(cx - w / 2.0, cy - h / 2.0 + r)?;
    let se_mid = pt(cx + w / 2.0 - r + r * inv_sqrt2, cy - h / 2.0 + r - r * inv_sqrt2)?;
    let ne_mid = pt(cx + w / 2.0 - r + r * inv_sqrt2, cy + h / 2.0 - r + r * inv_sqrt2)?;
    let nw_mid = pt(cx - w / 2.0 + r - r * inv_sqrt2, cy + h / 2.0 - r + r * inv_sqrt2)?;
    let sw_mid = pt(cx - w / 2.0 + r - r * inv_sqrt2, cy - h / 2.0 + r - r * inv_sqrt2)?;
    Ok(Value::list(vec![
        line(ctx, &s_w, &s_e)?,
        arc(ctx, &s_e, &se_mid, &e_s)?,
        line(ctx, &e_s, &e_n)?,
        arc(ctx, &e_n, &ne_mid, &n_e)?,
        line(ctx, &n_e, &n_w)?,
        arc(ctx, &n_w, &nw_mid, &w_n)?,
        line(ctx, &w_n, &w_s)?,
        arc(ctx, &w_s, &sw_mid, &s_w)?,
    ]))
}

/// `ConvexHull.hull_lines`: Andrew monotone chain, CCW.
pub fn compute_convex_hull_lines(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let pts = match get(ctx, &inst, "points")? {
        Value::List(l) => l.items(),
        other => return Err(Error::type_error(format!("'{}' object is not iterable", other.type_name()))),
    };
    if pts.len() < 3 {
        return Err(Error::value("ConvexHull requires at least 3 points"));
    }
    let sketch = get(ctx, &pts[0], "sketch")?;
    let mut coords: Vec<(f64, f64)> = Vec::new();
    for p in &pts {
        coords.push((fval(ctx, p, &["x"])?, fval(ctx, p, &["y"])?));
    }
    // sorted(set(coords))
    let mut uniq: Vec<(f64, f64)> = Vec::new();
    for c in coords {
        if !uniq.iter().any(|u| *u == c) {
            uniq.push(c);
        }
    }
    uniq.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    if uniq.len() < 3 {
        return Err(Error::value("ConvexHull requires at least 3 distinct points"));
    }
    let cross = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0);
    let mut lower: Vec<(f64, f64)> = Vec::new();
    for &p in &uniq {
        while lower.len() >= 2 && cross(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<(f64, f64)> = Vec::new();
    for &p in uniq.iter().rev() {
        while upper.len() >= 2 && cross(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    let hull: Vec<(f64, f64)> = lower.into_iter().chain(upper).collect();
    let mut hull_pts = Vec::new();
    for (x, y) in hull {
        hull_pts.push(point(ctx, &sketch, x, y)?);
    }
    let k = hull_pts.len();
    let mut out = Vec::new();
    for i in 0..k {
        out.push(line(ctx, &hull_pts[i], &hull_pts[(i + 1) % k])?);
    }
    Ok(Value::list(out))
}

/// `ArcFromTwoPointsAndRadius.control_point`.
pub fn compute_arc_control_point(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    let inst = node(n);
    let (x1, y1) = (fval(ctx, &inst, &["p1", "x"])?, fval(ctx, &inst, &["p1", "y"])?);
    let (x2, y2) = (fval(ctx, &inst, &["p2", "x"])?, fval(ctx, &inst, &["p2", "y"])?);
    let radius = fval(ctx, &inst, &["radius"])?;
    let sketch = get(ctx, &inst, "sketch")?;
    let mx = (x1 + x2) / 2.0;
    let my = (y1 + y2) / 2.0;
    let (ddx, ddy) = (x2 - x1, y2 - y1);
    let distance = (ddx * ddx + ddy * ddy).sqrt();
    if distance == 0.0 {
        return Err(Error::value("The distance between the arc endpoints is zero"));
    }
    if distance > 2.0 * radius.abs() {
        return Err(Error::value(format!(
            "The distance between points ({}) is greater than the diameter of the circle (2 * {} = {})",
            py_float_repr(distance),
            py_float_repr(radius.abs()),
            py_float_repr(2.0 * radius.abs())
        )));
    }
    let dx = (y2 - y1) / distance;
    let dy = -(x2 - x1) / distance;
    let half = distance / 2.0;
    let d = radius.abs() - (radius * radius - half * half).sqrt();
    let sign = 1f64.copysign(radius);
    point(ctx, &sketch, mx - d * dx * sign, my - d * dy * sign)
}

/// `Thread.path`: the helix the thread profile follows.
pub fn compute_thread_path(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    use fld::Helix3D as H;
    let inst = node(n);
    let mut args = Vec::new();
    for (name, f) in [
        ("pitch", H::pitch),
        ("height", H::height),
        ("radius", H::radius),
        ("center", H::center),
        ("dir", H::dir),
        ("lefthand", H::lefthand),
    ] {
        args.push((f, get(ctx, &inst, name)?));
    }
    rt::construct(ctx, ty::Helix3D, args)
}

// ------------------------------------------------------------------ methods / casts

/// `Point.midpoint(p1, p2)` (static).
pub fn point_midpoint(ctx: &Ctx, _this: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let (p1, p2) = (&args[0], &args[1]);
    let sketch = get(ctx, p1, "sketch")?;
    let x = (fval(ctx, p1, &["x"])? + fval(ctx, p2, &["x"])?) / 2.0;
    let y = (fval(ctx, p1, &["y"])? + fval(ctx, p2, &["y"])?) / 2.0;
    point(ctx, &sketch, x, y)
}

/// `Point.distance_between_points(p1, p2)` (static).
pub fn point_distance_between_points(ctx: &Ctx, _this: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let (p1, p2) = (&args[0], &args[1]);
    let dx = fval(ctx, p2, &["x"])? - fval(ctx, p1, &["x"])?;
    let dy = fval(ctx, p2, &["y"])? - fval(ctx, p1, &["y"])?;
    Ok(Value::Float(hypot(&[dx, dy])))
}

/// `EdgeRef` cast: an EdgeFinder is a query, a Line a constructed edge, anything
/// else the flange whose FREE edge is meant.
pub fn cast_edge_ref(_ctx: &Ctx, v: &Value) -> R<Value> {
    let key = match v {
        Value::Node(n) if n.info().name == "EdgeFinder" => "finder",
        Value::Node(n) if n.info().name == "Line" => "line",
        _ => "flange",
    };
    Ok(Value::dict(vec![(key.into(), v.clone())]))
}

#[allow(unused)]
fn _unused(n: Option<&NodeRef>) -> R<&NodeRef> {
    this(n)
}

#[cfg(test)]
mod tests {
    use super::hypot;

    #[test]
    fn hypot_matches_cpython() {
        // Values checked against CPython 3.13 math.hypot.
        assert_eq!(hypot(&[3.0, 4.0]), 5.0);
        assert_eq!(hypot(&[0.0, 0.0]), 0.0);
        assert_eq!(hypot(&[-2.0, 0.0]), 2.0);
        assert_eq!(hypot(&[1.0, 1.0]), std::f64::consts::SQRT_2);
        assert!(hypot(&[f64::NAN, 1.0]).is_nan());
        assert_eq!(hypot(&[f64::INFINITY, f64::NAN]), f64::INFINITY);
        assert_eq!(hypot(&[0.1, 0.2]), 0.223606797749979);
        assert_eq!(hypot(&[1e-320, 1e-320]), 1.414e-320);
        assert_eq!(hypot(&[12.3, 45.6]), 47.22975756871932);
        assert_eq!(hypot(&[7.1, 0.3]), 7.106335201775948);
    }
}
