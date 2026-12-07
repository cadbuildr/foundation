//! Sketch bookkeeping externs (`compute_functions.py`).

use std::collections::HashMap;

use super::{get, sketch_of, this};
use crate::gen::{fld, ty};
use crate::node::NodeRef;
use crate::ops;
use crate::rt::{self, Ctx, Error, R};
use crate::schema::FieldIdx;
use crate::value::Value;

/// Membership index of a sketch's `elements` list: `eq_hash` → positions.
/// Valid while the list is the same object with the same length (only
/// `add_element` grows it in practice); otherwise it is rebuilt.
pub struct ElementIndex {
    list: usize,
    len: usize,
    buckets: HashMap<u64, Vec<usize>>,
}

/// Below this many elements a linear scan is as fast as the index.
const INDEX_MIN: usize = 32;
const HASH_DEPTH: u32 = 3;

/// `Sketch.add_element`: append unless an equal element is already there.
pub fn add_element_method(ctx: &Ctx, sketch: Option<&NodeRef>, args: &[Value]) -> R<Value> {
    let s = this(sketch)?;
    let element = &args[0];
    let mut elements = rt::getattr(ctx, s, fld::Sketch::elements)?;
    if elements.is_none() {
        elements = Value::list(Vec::new());
        rt::setattr(ctx, s, fld::Sketch::elements, elements.clone())?;
    }
    let list = elements.as_list().ok_or_else(|| Error::type_error("Sketch.elements is not a list"))?;
    let n = list.len();
    if n < INDEX_MIN {
        // `element not in elements`: identity, then ==.
        for i in 0..n {
            let Some(item) = list.get(i) else { break };
            if same(&item, element) || ops::eq(ctx, &item, element)? {
                return Ok(Value::Bool(true));
            }
        }
        list.push(element.clone());
        return Ok(Value::Bool(true));
    }
    let mut index = match s.with_state(|st| st.index.take()) {
        Some(ix) if ix.list == list.ptr() && ix.len == n => ix,
        _ => {
            let mut buckets: HashMap<u64, Vec<usize>> = HashMap::new();
            for i in 0..n {
                let Some(item) = list.get(i) else { break };
                buckets.entry(ops::eq_hash(ctx, &item, HASH_DEPTH)?).or_default().push(i);
            }
            Box::new(ElementIndex { list: list.ptr(), len: n, buckets })
        }
    };
    let h = ops::eq_hash(ctx, element, HASH_DEPTH)?;
    let mut found = false;
    if let Some(candidates) = index.buckets.get(&h) {
        for &i in candidates {
            let Some(item) = list.get(i) else { continue };
            if same(&item, element) || ops::eq(ctx, &item, element)? {
                found = true;
                break;
            }
        }
    }
    if !found {
        list.push(element.clone());
        index.buckets.entry(h).or_default().push(n);
        index.len = n + 1;
    }
    s.with_state(|st| st.index = Some(index));
    Ok(Value::Bool(true))
}

fn same(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Node(a), Value::Node(b)) => a.ptr() == b.ptr(),
        _ => false,
    }
}

/// `Sketch.solve_status`: `None` without constraints; the constraint solver itself
/// runs in the host (sketch_solver.py).
pub fn solve_sketch_constraints(ctx: &Ctx, s: &NodeRef, f: FieldIdx) -> R<Value> {
    let constraints = match rt::getattr(ctx, s, fld::Sketch::constraints) {
        Ok(v) => v,
        Err(e) if e.kind == crate::rt::ErrorKind::Attribute => Value::None,
        Err(e) => return Err(e),
    };
    if !ops::truthy(&constraints)? {
        return Ok(Value::None);
    }
    match ctx.host() {
        Some(h) => h.call_derive(ctx, crate::gen::ext::solve_sketch_constraints, s, f),
        None => Err(Error::unsupported("sketch constraint solving needs the host runtime")),
    }
}

/// `Sketch.origin`: a point at (0, 0) of the sketch.
pub fn get_sketch_origin(ctx: &Ctx, s: &NodeRef, _f: FieldIdx) -> R<Value> {
    super::point(ctx, &Value::Node(s.clone()), 0.0, 0.0)
}

/// `Extrusion.sketch`: the sketch of the first shape.
pub fn get_extrusion_sketch(ctx: &Ctx, e: &NodeRef, _f: FieldIdx) -> R<Value> {
    let shapes = get(ctx, &Value::Node(e.clone()), "shape")?;
    let first = match &shapes {
        Value::List(l) if !l.is_empty() => l.get(0).unwrap(),
        _ if !ops::truthy(&shapes)? => return Err(Error::value("Extrusion must have at least one shape")),
        other => rt::index(other, &Value::Int(0))?,
    };
    match sketch_of(ctx, &first)? {
        Some(s) => Ok(s),
        None => Err(Error::value(format!("Shape {:?} does not have a sketch attribute", first))),
    }
}

fn profile_sketch(ctx: &Ctx, n: &NodeRef, what: &str) -> R<Value> {
    let profile = get(ctx, &Value::Node(n.clone()), "profile")?;
    if let Some(s) = sketch_of(ctx, &profile)? {
        if !s.is_none() {
            return Ok(s);
        }
    }
    Err(Error::value(format!("Profile {:?} does not provide a valid sketch for {what}", profile)))
}

/// `Sweep.sketch`.
pub fn compute_sweep_sketch(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    profile_sketch(ctx, n, "Sweep")
}

/// `SheetMetalBaseFlange.sketch`.
pub fn compute_sheet_metal_base_sketch(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    profile_sketch(ctx, n, "SheetMetalBaseFlange")
}

fn sketches_of(ctx: &Ctx, n: &NodeRef, field: &str) -> R<Value> {
    let shapes = get(ctx, &Value::Node(n.clone()), field)?;
    let items = match &shapes {
        Value::List(l) => l.items(),
        other => return Err(Error::type_error(format!("'{}' object is not iterable", other.type_name()))),
    };
    let mut out = Vec::new();
    for shape in items {
        if let Some(s) = sketch_of(ctx, &shape)? {
            if !s.is_none() {
                out.push(s);
            }
        }
    }
    Ok(Value::list(out))
}

/// `Loft.sketchs` / `SurfaceLoft.sketchs`.
pub fn compute_loft_sketches(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    sketches_of(ctx, n, "shapes")
}

/// `MultiSectionSweep.sketches`.
pub fn compute_multi_section_sweep_sketches(ctx: &Ctx, n: &NodeRef, _f: FieldIdx) -> R<Value> {
    sketches_of(ctx, n, "profiles")
}

#[allow(dead_code)]
fn _types() -> u16 {
    ty::Sketch
}
