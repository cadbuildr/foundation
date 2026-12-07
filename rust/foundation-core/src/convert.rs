//! The DAG converter: a port of `gen/dag/conversion.py` with the foundation
//! hooks (`foundation_hooks.py`), `hash.py` and `formatting.py`.
//!
//! Each node becomes `{"type", "params", "deps"}`; its id is the SHA-256 of that
//! JSON (Python `json.dumps(sort_keys=True)` text), shortened to the minimal
//! unique prefix. Types not in the registry are expanded; derived and default
//! fields still unset are computed on the way; an object reached twice keeps the
//! id of its first visit.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::hash::{sha256_hex, truncated_ids};
use crate::json::{write_dict, Json};
use crate::node::{NodeRef, SourceMeta};
use crate::rt::{self, Ctx, Error, ErrorKind, R};
use crate::schema::*;
use crate::value::Value;

pub const DAG_VERSION_FORMAT: &str = "2.0";

/// One DAG node.
#[derive(Clone, Debug)]
pub struct OutNode {
    pub type_id: i64,
    pub params: Vec<(Arc<str>, Json)>,
    pub deps: Vec<(Arc<str>, Json)>,
    /// Source location (`src`) and per-field locations (`fieldSrc`), never hashed.
    pub src: Option<Value>,
    pub field_src: Option<Vec<(Arc<str>, Value)>>,
}

/// `format_dag` output.
#[derive(Debug)]
pub struct Dag {
    pub version: &'static str,
    pub root: String,
    /// Truncated id → node, in emission order.
    pub nodes: Vec<(String, OutNode)>,
    /// `serializableNodes`: the type registry, grown with the types met.
    pub registry: Vec<(String, i64)>,
}

pub struct ConvertOptions {
    /// Type name → id; types not in it are expanded when they can be.
    pub registry: Vec<(String, i64)>,
    /// Attach `src` / `fieldSrc` to nodes.
    pub with_source: bool,
}

struct Registry {
    order: Vec<(String, i64)>,
    index: HashMap<String, i64>,
}

impl Registry {
    fn contains(&self, name: &str) -> bool {
        self.index.contains_key(name)
    }
    fn id(&mut self, name: &str) -> i64 {
        if let Some(i) = self.index.get(name) {
            return *i;
        }
        let id = self.order.iter().map(|(_, i)| *i).max().unwrap_or(-1) + 1;
        self.order.push((name.to_string(), id));
        self.index.insert(name.to_string(), id);
        id
    }
}

struct Converter<'a> {
    ctx: &'a Ctx,
    registry: Registry,
    memo: Vec<(String, OutNode)>,
    memo_index: HashMap<String, usize>,
    /// Node pointer → id of its first visit.
    emitted: HashMap<usize, (NodeRef, String)>,
    processing: HashSet<usize>,
    with_source: bool,
}

/// Convert the graph rooted at `root` into the formatted DAG.
pub fn convert(ctx: &Ctx, root: &NodeRef, opts: ConvertOptions) -> R<Dag> {
    let raw = convert_raw(ctx, root, opts)?;
    format(raw.memo, &raw.root, raw.registry)
}

/// The unformatted conversion (`pydantic_to_dag`): full SHA-256 ids.
pub struct RawDag {
    pub root: String,
    /// Full id → node, in emission order.
    pub memo: Vec<(String, OutNode)>,
    pub registry: Vec<(String, i64)>,
}

pub fn convert_raw(ctx: &Ctx, root: &NodeRef, opts: ConvertOptions) -> R<RawDag> {
    let index = opts.registry.iter().cloned().collect();
    let mut c = Converter {
        ctx,
        registry: Registry { order: opts.registry, index },
        memo: Vec::new(),
        memo_index: HashMap::new(),
        emitted: HashMap::new(),
        processing: HashSet::new(),
        with_source: opts.with_source,
    };
    let root = c.node(root)?;
    Ok(RawDag { root, memo: c.memo, registry: c.registry.order })
}

impl<'a> Converter<'a> {
    fn node(&mut self, n: &NodeRef) -> R<String> {
        let ptr = n.ptr();
        if let Some((_, id)) = self.emitted.get(&ptr) {
            return Ok(id.clone());
        }
        if self.processing.contains(&ptr) {
            return Err(Error::value(format!(
                "Circular reference detected in DAG conversion for {}. This object (id={ptr}) is already being processed in the current call stack. This indicates a true cycle in the object graph that cannot be converted to a DAG.",
                n.class_name()
            )));
        }
        self.on_encounter(n)?;
        if !self.registry.contains(n.class_name()) && n.info().expand.is_some() {
            let expanded = match rt::expand(self.ctx, n)? {
                Value::Node(e) => e,
                other => return Err(Error::value(format!("Failed to expand {} into {:?}", n.class_name(), other))),
            };
            if self.with_source {
                inherit_source(self.ctx, &expanded, n)?;
            }
            let id = self.node(&expanded)?;
            self.emitted.insert(ptr, (n.clone(), id.clone()));
            return Ok(id);
        }
        self.processing.insert(ptr);
        let r = self.emit(n);
        self.processing.remove(&ptr);
        r
    }

    fn emit(&mut self, n: &NodeRef) -> R<String> {
        let (params, deps) = self.fields(n)?;
        let type_id = self.registry.id(n.class_name());
        let mut text = String::with_capacity(64 + 32 * (params.len() + deps.len()));
        text.push_str("{\"deps\": ");
        write_dict(&mut text, deps.iter().map(|(k, v)| (&**k, v)))?;
        text.push_str(", \"params\": ");
        write_dict(&mut text, params.iter().map(|(k, v)| (&**k, v)))?;
        text.push_str(&format!(", \"type\": {type_id}}}"));
        let hash = sha256_hex(&text);
        self.emitted.insert(n.ptr(), (n.clone(), hash.clone()));
        if let Some(&i) = self.memo_index.get(&hash) {
            if self.with_source {
                attach_source(&mut self.memo[i].1, n);
            }
            return Ok(hash);
        }
        let mut out = OutNode { type_id, params, deps, src: None, field_src: None };
        if self.with_source {
            attach_source(&mut out, n);
        }
        self.memo_index.insert(hash.clone(), self.memo.len());
        self.memo.push((hash.clone(), out));
        Ok(hash)
    }

    #[allow(clippy::type_complexity)]
    fn fields(&mut self, n: &NodeRef) -> R<(Vec<(Arc<str>, Json)>, Vec<(Arc<str>, Json)>)> {
        let mut params = Vec::new();
        let mut deps = Vec::new();
        let info = n.info();
        for (i, fi) in info.fields.iter().enumerate() {
            let f = i as FieldIdx;
            if self.skip_field(n, fi.name)? {
                continue;
            }
            let v = self.compute_if_needed(n, f)?;
            if v.is_none() {
                continue;
            }
            let name: Arc<str> = Arc::from(fi.name);
            if n.class_name() == "Material" && fi.name == "options" {
                if let Some(p) = self.material_options(&v)? {
                    params.push((name, p));
                    continue;
                }
            }
            let (has_dep, conv) = self.nested(&v)?;
            if has_dep {
                deps.push((name, conv));
            } else {
                params.push((name, conv));
            }
        }
        // Fields a host subclass declares: plain values, written after the schema's.
        for (name, v) in n.extra() {
            if v.is_none() || self.skip_field(n, &name)? {
                continue;
            }
            let (has_dep, conv) = self.nested(&v)?;
            if has_dep {
                deps.push((name, conv));
            } else {
                params.push((name, conv));
            }
        }
        Ok((params, deps))
    }

    /// `should_skip_field` hooks of `foundation_hooks.py`.
    fn skip_field(&self, n: &NodeRef, name: &str) -> R<bool> {
        match name {
            // Sketch elements point back at their sketch: skip it to keep a DAG.
            "sketch" => Ok(n.info().sketch_element),
            // Part.pf (PlaneFactory) is not data.
            "pf" => Ok(true),
            // An empty `interfaces` list is not written.
            "interfaces" => {
                let v = match n.info().field_index(name) {
                    Some(f) => rt::getattr(self.ctx, n, f)?,
                    None => n.extra().into_iter().find(|(k, _)| &**k == name).map(|(_, v)| v).unwrap_or(Value::None),
                };
                Ok(!rt_truthy(&v)?)
            }
            // A compact shape is written as coords + bulges, not its lowering.
            "primitives" => Ok(matches!(n.class_name(), "CompactPolygon" | "CompactPolyline")),
            _ => Ok(false),
        }
    }

    /// `_compute_field_if_needed`.
    fn compute_if_needed(&self, n: &NodeRef, f: FieldIdx) -> R<Value> {
        let v = rt::getattr(self.ctx, n, f)?;
        if !v.is_none() || !n.info().computable {
            return Ok(v);
        }
        match rt::compute(self.ctx, n, f) {
            Ok(v) => {
                rt::setattr(self.ctx, n, f, v.clone())?;
                Ok(v)
            }
            Err(e) if e.is_value_or_attribute() => Ok(Value::None),
            Err(e) => Err(e),
        }
    }

    /// `process_material_options`: `Material.options` is written as
    /// `{"diffuse_color": …}` in params when it has a color.
    fn material_options(&self, v: &Value) -> R<Option<Json>> {
        let Value::Node(o) = v else { return Ok(None) };
        let Some(f) = o.info().field_index("diffuse_color") else { return Ok(None) };
        let color = match rt::getattr(self.ctx, o, f) {
            Ok(c) => c,
            Err(e) if e.kind == ErrorKind::Unsupported => return Err(e),
            Err(_) => return Ok(None),
        };
        if color.is_none() {
            return Ok(None);
        }
        Ok(Some(Json::Dict(vec![(Arc::from("diffuse_color"), plain_json(&color)?)])))
    }

    /// `_convert_nested`: nodes become ids (and the value a dependency).
    fn nested(&mut self, v: &Value) -> R<(bool, Json)> {
        Ok(match v {
            Value::Node(n) => (true, Json::Str(Arc::from(self.node(n)?.as_str()))),
            Value::List(l) => {
                // Iterate the live list: items appended meanwhile are visited too.
                let mut out = Vec::new();
                let mut dep = false;
                let mut i = 0;
                while let Some(item) = l.get(i) {
                    let (d, c) = self.nested(&item)?;
                    dep |= d;
                    out.push(c);
                    i += 1;
                }
                (dep, Json::List(out))
            }
            Value::Dict(d) => {
                let mut out = Vec::new();
                let mut dep = false;
                for (k, item) in d.0.iter() {
                    let (x, c) = self.nested(item)?;
                    dep |= x;
                    out.push((k.clone(), c));
                }
                (dep, Json::Dict(out))
            }
            other => (false, plain_json(other)?),
        })
    }

    /// on_encounter: a constrained sketch is solved before any of its geometry is
    /// written (`solve_sketch_before_elements`, registered by exact type name).
    fn on_encounter(&self, n: &NodeRef) -> R<()> {
        if !n.is_exact() {
            return Ok(());
        }
        let Some(sf) = n.info().field_index("sketch") else { return Ok(()) };
        match self.solve_sketch(n, sf) {
            Ok(()) => Ok(()),
            Err(e) if e.kind == ErrorKind::Unsupported => Err(e),
            Err(e) => {
                self.ctx.warn(&format!("Warning: Hook on_encounter for {} raised error: {}", n.class_name(), e.msg));
                Ok(())
            }
        }
    }

    fn solve_sketch(&self, n: &NodeRef, sf: FieldIdx) -> R<()> {
        let sketch = match rt::getattr(self.ctx, n, sf) {
            Ok(v) => v,
            Err(e) if e.kind == ErrorKind::Attribute => Value::None,
            Err(e) => return Err(e),
        };
        let Value::Node(s) = sketch else { return Ok(()) };
        if s.class_name() != "Sketch" {
            return Ok(());
        }
        let info = s.info();
        let (Some(cf), Some(sst)) = (info.field_index("constraints"), info.field_index("solve_status")) else {
            return Ok(());
        };
        let constraints = rt::getattr(self.ctx, &s, cf)?;
        if !rt_truthy(&constraints)? {
            return Ok(());
        }
        if rt::getattr(self.ctx, &s, sst)?.is_none() {
            let status = rt::compute(self.ctx, &s, sst)?;
            rt::store(self.ctx, &s, sst, status)?;
        }
        Ok(())
    }
}

fn rt_truthy(v: &Value) -> R<bool> {
    crate::ops::truthy(v)
}

/// A value without nodes as JSON.
fn plain_json(v: &Value) -> R<Json> {
    Ok(match v {
        Value::None => Json::Null,
        Value::Bool(b) => Json::Bool(*b),
        Value::Int(i) => Json::Int(*i),
        Value::Float(f) => Json::Float(*f),
        Value::Str(s) => Json::Str(s.clone()),
        Value::Enum(e, i) => Json::Enum(*e, *i),
        Value::List(l) => Json::List(l.items().iter().map(plain_json).collect::<R<_>>()?),
        Value::Dict(d) => Json::Dict(d.0.iter().map(|(k, x)| Ok((k.clone(), plain_json(x)?))).collect::<R<_>>()?),
        Value::Host(h) => Json::Host(h.clone()),
        Value::Node(n) => return Err(Error::type_error(format!("Object of type {} is not JSON serializable", n.class_name()))),
    })
}

/// `_attach_source`: the first object with a location wins.
fn attach_source(out: &mut OutNode, n: &NodeRef) {
    if out.src.is_some() {
        return;
    }
    let Some(meta) = n.source() else { return };
    if meta.src.is_none() || !crate::ops::truthy(&meta.src).unwrap_or(false) {
        return;
    }
    out.src = Some(meta.src.clone());
    if !meta.field_src.is_empty() {
        out.field_src = Some(meta.field_src.clone());
    }
}

/// `_inherit_source`: an expansion stands for its origin in user code.
fn inherit_source(ctx: &Ctx, target: &NodeRef, origin: &NodeRef) -> R<()> {
    rt::ensure_loaded(ctx, origin)?;
    rt::ensure_loaded(ctx, target)?;
    let Some(meta) = origin.source() else { return Ok(()) };
    if target.source().is_some() {
        return Ok(());
    }
    let info = target.info();
    let field_src = meta.field_src.iter().filter(|(k, _)| info.field_index(k).is_some()).cloned().collect();
    target.set_source(Some(Arc::new(SourceMeta { src: meta.src.clone(), field_src })));
    Ok(())
}

/// `format_dag`: shorten ids and wrap with version / root / registry.
fn format(memo: Vec<(String, OutNode)>, root: &str, registry: Vec<(String, i64)>) -> R<Dag> {
    let hashes: Vec<&str> = memo.iter().map(|(h, _)| h.as_str()).collect();
    let ids = truncated_ids(&hashes, 4)?;
    let map = |j: &Json| -> R<Json> {
        match j {
            Json::Str(h) => Ok(Json::Str(match ids.get(&**h) {
                Some(id) => Arc::from(id.as_str()),
                None => h.clone(),
            })),
            Json::List(_) | Json::Dict(_) => Err(Error::type_error("unhashable type in deps")),
            other => Ok(other.clone()),
        }
    };
    let mut nodes = Vec::with_capacity(memo.len());
    for (h, node) in memo.iter() {
        let deps = node
            .deps
            .iter()
            .map(|(k, v)| {
                Ok((
                    k.clone(),
                    match v {
                        Json::List(items) => Json::List(items.iter().map(&map).collect::<R<_>>()?),
                        other => map(other)?,
                    },
                ))
            })
            .collect::<R<Vec<_>>>()?;
        nodes.push((ids[h].clone(), OutNode { deps, ..node.clone() }));
    }
    Ok(Dag { version: DAG_VERSION_FORMAT, root: ids[root].clone(), nodes, registry })
}
