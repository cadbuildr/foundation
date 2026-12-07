//! `Part.xy()` / `Assembly.xz()` …: origin planes (`_create_plane_method` +
//! `math_utils.create_frame_from_xdir_and_normal`).

use super::this;
use crate::gen::{fld, ty};
use crate::node::NodeRef;
use crate::rt::{self, Ctx, Error, R};
use crate::value::Value;

type V3 = [f64; 3];

/// `constants.PLANES_CONFIG`: (x_dir, normal).
const PLANES: [(&str, V3, V3); 6] = [
    ("xy", [1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
    ("yx", [0.0, 1.0, 0.0], [0.0, 0.0, -1.0]),
    ("xz", [1.0, 0.0, 0.0], [0.0, -1.0, 0.0]),
    ("zx", [0.0, 0.0, 1.0], [0.0, 1.0, 0.0]),
    ("yz", [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]),
    ("zy", [0.0, 0.0, 1.0], [-1.0, 0.0, 0.0]),
];

fn norm(v: V3) -> f64 {
    (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt()
}

fn unit(v: V3) -> V3 {
    let n = norm(v);
    [v[0] / n, v[1] / n, v[2] / n]
}

/// `np.cross(a, b)`.
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// `math_utils.rotation_matrix_to_quaternion` → [w, x, y, z].
pub fn rotation_matrix_to_quaternion(m: [[f64; 3]; 3]) -> [f64; 4] {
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

/// The local quaternion of a frame whose x axis is `x_dir` and z axis `normal`.
pub fn plane_quaternion(x_dir: V3, normal: V3) -> [f64; 4] {
    let x = unit(x_dir);
    let n = unit(normal);
    let y = unit(cross(n, x));
    // columns [x, y, n]
    let m = [[x[0], y[0], n[0]], [x[1], y[1], n[1]], [x[2], y[2], n[2]]];
    rotation_matrix_to_quaternion(m)
}

fn string_param(ctx: &Ctx, s: &str) -> R<Value> {
    rt::construct(ctx, ty::StringParameter, vec![(fld::StringParameter::value, Value::str(s))])
}

fn bool_param(ctx: &Ctx, b: bool) -> R<Value> {
    rt::construct(ctx, ty::BoolParameter, vec![(fld::BoolParameter::value, Value::Bool(b))])
}

fn origin_plane(ctx: &Ctx, inst: Option<&NodeRef>, which: usize) -> R<Value> {
    let n = this(inst)?;
    let (name, x_dir, normal) = PLANES[which];
    let me = Value::Node(n.clone());
    let planes = rt::attr(ctx, &me, "planes")?;
    let list = planes
        .as_list()
        .ok_or_else(|| Error::attribute(format!("'{}' object has no attribute 'planes'", n.class_name())))?
        .clone();
    for p in list.items() {
        if let Ok(pn) = rt::attr(ctx, &p, "name") {
            if let Ok(Value::Str(s)) = rt::attr(ctx, &pn, "value") {
                if &*s == name {
                    return Ok(p);
                }
            }
        }
    }
    let base = rt::attr(ctx, &me, "frame")?;
    let q = plane_quaternion(x_dir, normal);
    let frame = {
        use fld::Frame as F;
        let args = vec![
            (F::top_frame, base),
            (F::name, string_param(ctx, &format!("{name}_frame"))?),
            (F::display, bool_param(ctx, false)?),
            (F::position, Value::list(vec![Value::Float(0.0); 3])),
            (F::quaternion, Value::list(q.iter().map(|x| Value::Float(*x)).collect())),
        ];
        rt::construct(ctx, ty::Frame, args)?
    };
    let plane = {
        use fld::Plane as P;
        let args = vec![(P::frame, frame), (P::name, string_param(ctx, name)?), (P::display, bool_param(ctx, false)?)];
        rt::construct(ctx, ty::Plane, args)?
    };
    list.push(plane.clone());
    Ok(plane)
}

pub fn get_xy_plane(ctx: &Ctx, inst: Option<&NodeRef>, _a: &[Value]) -> R<Value> {
    origin_plane(ctx, inst, 0)
}
pub fn get_yx_plane(ctx: &Ctx, inst: Option<&NodeRef>, _a: &[Value]) -> R<Value> {
    origin_plane(ctx, inst, 1)
}
pub fn get_xz_plane(ctx: &Ctx, inst: Option<&NodeRef>, _a: &[Value]) -> R<Value> {
    origin_plane(ctx, inst, 2)
}
pub fn get_zx_plane(ctx: &Ctx, inst: Option<&NodeRef>, _a: &[Value]) -> R<Value> {
    origin_plane(ctx, inst, 3)
}
pub fn get_yz_plane(ctx: &Ctx, inst: Option<&NodeRef>, _a: &[Value]) -> R<Value> {
    origin_plane(ctx, inst, 4)
}
pub fn get_zy_plane(ctx: &Ctx, inst: Option<&NodeRef>, _a: &[Value]) -> R<Value> {
    origin_plane(ctx, inst, 5)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn origin_plane_quaternions() {
        // Checked against math_utils.create_frame_from_xdir_and_normal.
        let got: Vec<[f64; 4]> = PLANES.iter().map(|(_, x, n)| plane_quaternion(*x, *n)).collect();
        let want: [[f64; 4]; 6] = [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 0.7071067811865475, 0.7071067811865476, 0.0],
            [0.7071067811865476, 0.7071067811865475, 0.0, 0.0],
            [-0.5, 0.5, 0.5, 0.5],
            [0.5, 0.5, 0.5, 0.5],
            [0.7071067811865476, -0.0, -0.7071067811865475, 0.0],
        ];
        for (g, w) in got.iter().zip(want.iter()) {
            for (a, b) in g.iter().zip(w.iter()) {
                assert_eq!(a.to_bits(), b.to_bits(), "{g:?} vs {w:?}");
            }
        }
    }
}
