//! Hand-written implementations of the functions the schema names with
//! `extern`. The generated `gen::EXTERNS` lists every name; [`implementation`]
//! returns the Rust port when there is one. Unported externs go to the host
//! (`rt::Host`), which runs the Python implementation.

use std::sync::OnceLock;

use crate::gen;
use crate::node::NodeRef;
use crate::rt::{self, Ctx, Error, R};
use crate::schema::{ExternId, ExternKind, FieldIdx};
use crate::value::Value;

pub mod assembly;
pub mod derives;
pub mod frames;
pub mod geometry;
pub mod ops;
pub mod shapes;
pub mod sketch;

pub type DeriveExternFn = fn(&Ctx, &NodeRef, FieldIdx) -> R<Value>;
pub type MethodExternFn = fn(&Ctx, Option<&NodeRef>, &[Value]) -> R<Value>;
pub type CastExternFn = fn(&Ctx, &Value) -> R<Value>;
/// A method extern taking its arguments by name: the schema parameters of the
/// method that dispatched it, or every keyword a host caller passed (the
/// Python wrappers `Assembly.add_component(component, tf=, at=, rot_deg=)`
/// reach `add_component_method` with more keywords than the schema method
/// declares; `set_angle(angle)` / `set_offset(offset)` share one extern).
pub type MethodNamedExternFn = fn(&Ctx, Option<&NodeRef>, &[(&str, Value)]) -> R<Value>;

#[derive(Clone, Copy)]
pub enum ExternImpl {
    Derive(DeriveExternFn),
    Method(MethodExternFn),
    Cast(CastExternFn),
    MethodNamed(MethodNamedExternFn),
}

/// Every Rust port, by schema name.
fn ported(name: &str) -> Option<ExternImpl> {
    use ExternImpl::*;
    Some(match name {
        // sketch.rs
        "add_element_method" => Method(sketch::add_element_method),
        "solve_sketch_constraints" => Derive(sketch::solve_sketch_constraints),
        "get_sketch_origin" => Derive(sketch::get_sketch_origin),
        "get_extrusion_sketch" => Derive(sketch::get_extrusion_sketch),
        "compute_sweep_sketch" => Derive(sketch::compute_sweep_sketch),
        "compute_sheet_metal_base_sketch" => Derive(sketch::compute_sheet_metal_base_sketch),
        "compute_loft_sketches" => Derive(sketch::compute_loft_sketches),
        "compute_multi_section_sweep_sketches" => Derive(sketch::compute_multi_section_sweep_sketches),
        // geometry.rs
        "compute_slot_center_to_center_primitives" => Derive(geometry::compute_slot_center_to_center_primitives),
        "compute_rounded_rectangle_primitives" => Derive(geometry::compute_rounded_rectangle_primitives),
        "compute_convex_hull_lines" => Derive(geometry::compute_convex_hull_lines),
        "compute_arc_control_point" => Derive(geometry::compute_arc_control_point),
        "compute_thread_path" => Derive(geometry::compute_thread_path),
        "point_midpoint" => Method(geometry::point_midpoint),
        "point_distance_between_points" => Method(geometry::point_distance_between_points),
        "cast_edge_ref" => Cast(geometry::cast_edge_ref),
        // frames.rs
        "get_xy_plane" => Method(frames::get_xy_plane),
        "get_yx_plane" => Method(frames::get_yx_plane),
        "get_xz_plane" => Method(frames::get_xz_plane),
        "get_zx_plane" => Method(frames::get_zx_plane),
        "get_yz_plane" => Method(frames::get_yz_plane),
        "get_zy_plane" => Method(frames::get_zy_plane),
        _ => {
            return shapes::ported(name)
                .or_else(|| derives::ported(name))
                .or_else(|| ops::ported(name))
                .or_else(|| assembly::ported(name))
        }
    })
}

fn table() -> &'static Vec<Option<ExternImpl>> {
    static T: OnceLock<Vec<Option<ExternImpl>>> = OnceLock::new();
    T.get_or_init(|| {
        gen::EXTERNS
            .iter()
            .map(|e| {
                let imp = ported(e.name)?;
                let ok = matches!(
                    (e.kind, imp),
                    (ExternKind::Derive, ExternImpl::Derive(_))
                        | (ExternKind::Method, ExternImpl::Method(_))
                        | (ExternKind::Method, ExternImpl::MethodNamed(_))
                        | (ExternKind::Cast, ExternImpl::Cast(_))
                );
                assert!(ok, "extern {} is ported with the wrong signature", e.name);
                Some(imp)
            })
            .collect()
    })
}

/// The Rust implementation of an extern, if ported.
pub fn implementation(x: ExternId) -> Option<ExternImpl> {
    table()[x as usize]
}

/// (ported, total) extern counts.
pub fn port_counts() -> (usize, usize) {
    (table().iter().filter(|x| x.is_some()).count(), gen::EXTERNS.len())
}

// ------------------------------------------------------------------ helpers for ports

/// `inst.<name>` on a node value.
pub(crate) fn get(ctx: &Ctx, v: &Value, name: &str) -> R<Value> {
    rt::attr(ctx, v, name)
}

/// A number field value as f64 (`x.value`).
pub(crate) fn num(v: &Value) -> R<f64> {
    v.as_f64().ok_or_else(|| Error::type_error(format!("must be real number, not {}", v.type_name())))
}

/// `hasattr(obj, "sketch")` then `obj.sketch`, computed when still unset.
pub(crate) fn sketch_of(ctx: &Ctx, shape: &Value) -> R<Option<Value>> {
    let Value::Node(n) = shape else { return Ok(None) };
    let Some(f) = n.info().field_index("sketch") else { return Ok(None) };
    rt::getattr(ctx, n, f)?; // hasattr()
    let mut s = rt::getattr(ctx, n, f)?;
    if s.is_none() && n.info().computable {
        s = rt::compute(ctx, n, f)?;
    }
    Ok(Some(s))
}

pub(crate) fn this<'a>(n: Option<&'a NodeRef>) -> R<&'a NodeRef> {
    rt::method_self(n)
}

/// `FloatParameter(value=x)`.
pub(crate) fn float_param(ctx: &Ctx, x: f64) -> R<Value> {
    rt::construct(ctx, gen::ty::FloatParameter, vec![(gen::fld::FloatParameter::value, Value::Float(x))])
}

/// `Point(sketch=sketch, x=FloatParameter(value=x), y=FloatParameter(value=y))`.
pub(crate) fn point(ctx: &Ctx, sketch: &Value, x: f64, y: f64) -> R<Value> {
    use gen::fld::Point as P;
    let (px, py) = (float_param(ctx, x)?, float_param(ctx, y)?);
    rt::construct(ctx, gen::ty::Point, vec![(P::sketch, sketch.clone()), (P::x, px), (P::y, py)])
}

pub(crate) fn line(ctx: &Ctx, p1: &Value, p2: &Value) -> R<Value> {
    use gen::fld::Line as L;
    rt::construct(ctx, gen::ty::Line, vec![(L::p1, p1.clone()), (L::p2, p2.clone())])
}

pub(crate) fn arc(ctx: &Ctx, p1: &Value, p2: &Value, p3: &Value) -> R<Value> {
    use gen::fld::Arc as A;
    rt::construct(ctx, gen::ty::Arc, vec![(A::p1, p1.clone()), (A::p2, p2.clone()), (A::p3, p3.clone())])
}
