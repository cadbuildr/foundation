//! Content keys: one definition of "the same DAG content", shared by the
//! revision id of a model (`rev`), exact DAG diffs and the "does the code
//! reproduce the edited DAG" check.
//!
//! Node ids (see [`crate::hash`]) are the SHA-256 of CPython's `json.dumps`
//! text. That text cannot be reproduced where the DAG is edited (TypeScript
//! loses the int / float distinction and writes floats differently), so it is
//! not an identity both languages can compute. A content key is a Merkle hash
//! over a canonical *binary* encoding instead, parameterised by a
//! [`Projection`] that says which fields count:
//!
//! - [`Projection::Exact`]: everything written to the DAG.
//! - [`Projection::Model`]: the model as a user sees it. Drops what differs
//!   between two runs of the same code (`Material.name` is auto-numbered) and
//!   provenance stamps (`library` deps). Two DAGs with the same Model key at
//!   the root are the same revision. The TypeScript implementation (`contentKey.ts`)
//!   implements this projection byte for byte; both are checked against
//!   the same vectors (`contentKeyVectors.json`).
//!
//! Which parts are the same shape is a kernel's question, answered by the
//! kernel that builds them: there is no geometry key here.
//!
//! # Encoding (`ck1`)
//!
//! `key(node) = SHA-256("ck1" 0x00 P type fields(params) fields(deps))` where
//! `P` is the projection byte and
//!
//! ```text
//! null        00
//! false/true  01 / 02
//! number      03 f64-big-endian        (ints as f64; -0 as 0; one NaN: 7ff8000000000000)
//! string      04 u32-be-length utf-8
//! list        05 u32-be-count items
//! dict        06 u32-be-count (string key, value)…   keys in UTF-8 byte order
//! node ref    07 key(child) (32 bytes)
//! type        string: the type *name* (type ids are per registry)
//! fields      a dict of the fields that are kept; a field that is null or an
//!             empty list is the same as an absent field
//! ```
//!
//! In `deps`, a string that is a node id of the DAG is a node ref; anything
//! else is encoded as the plain value it is.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::Arc;

use sha2::{Digest, Sha256};

use crate::convert::{OutNode, RawDag};
use crate::json::Json;
use crate::rt::{Error, R};
use crate::value::Value;

/// A content key (SHA-256).
pub type Key = [u8; 32];

/// Version tag of the encoding; part of every key and of a `rev`.
pub const VERSION: &str = "ck1";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Projection {
    Exact,
    Model,
}

impl Projection {
    fn tag(self) -> u8 {
        match self {
            Projection::Exact => b'X',
            Projection::Model => b'M',
        }
    }
}

/// Dep field holding a library provenance stamp (metadata, not the model).
pub const LIBRARY_DEP: &str = "library";

/// Lower-case hex of a key.
pub fn hex(key: &Key) -> String {
    let mut out = String::with_capacity(64);
    for b in key {
        out.push(char::from_digit((b >> 4) as u32, 16).unwrap());
        out.push(char::from_digit((b & 15) as u32, 16).unwrap());
    }
    out
}

/// The revision id of a model: `ck1:` + hex of the root's Model key.
pub fn rev_string(key: &Key) -> String {
    format!("{VERSION}:{}", hex(key))
}

/// A DAG to key: nodes by id (any id scheme), type names by type id.
pub struct DagView<'a> {
    root: &'a str,
    order: Vec<&'a str>,
    nodes: HashMap<&'a str, &'a OutNode>,
    types: HashMap<i64, &'a str>,
}

impl<'a> DagView<'a> {
    pub fn new(
        root: &'a str,
        nodes: impl IntoIterator<Item = (&'a str, &'a OutNode)>,
        registry: impl IntoIterator<Item = (&'a str, i64)>,
    ) -> Self {
        let mut order = Vec::new();
        let mut map = HashMap::new();
        for (id, n) in nodes {
            if map.insert(id, n).is_none() {
                order.push(id);
            }
        }
        let types = registry.into_iter().map(|(name, id)| (id, name)).collect();
        Self { root, order, nodes: map, types }
    }

    /// The unformatted conversion: ids are the full node hashes.
    pub fn from_raw(raw: &'a RawDag) -> Self {
        Self::new(
            &raw.root,
            raw.memo.iter().map(|(id, n)| (id.as_str(), n)),
            raw.registry.iter().map(|(name, id)| (name.as_str(), *id)),
        )
    }

    pub fn root(&self) -> &'a str {
        self.root
    }

    /// Node ids in the order they were given.
    pub fn ids(&self) -> &[&'a str] {
        &self.order
    }

    pub fn node(&self, id: &str) -> Option<&'a OutNode> {
        self.nodes.get(id).copied()
    }

    pub fn len(&self) -> usize {
        self.order.len()
    }

    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    /// The node's type name (`#<id>` for a type id the registry lacks).
    pub fn type_name(&self, n: &OutNode) -> Cow<'a, str> {
        match self.types.get(&n.type_id) {
            Some(name) => Cow::Borrowed(*name),
            None => Cow::Owned(format!("#{}", n.type_id)),
        }
    }
}

// ------------------------------------------------------------------ encoding

fn put_len(buf: &mut Vec<u8>, n: usize) -> R<()> {
    let n = u32::try_from(n).map_err(|_| Error::value("content key: collection too large"))?;
    buf.extend_from_slice(&n.to_be_bytes());
    Ok(())
}

fn put_str(buf: &mut Vec<u8>, s: &str) -> R<()> {
    buf.push(0x04);
    put_len(buf, s.len())?;
    buf.extend_from_slice(s.as_bytes());
    Ok(())
}

fn put_num(buf: &mut Vec<u8>, x: f64) {
    buf.push(0x03);
    // One NaN; -0 is 0 (a click rounded to zero is the zero Python writes).
    let bits = if x.is_nan() {
        0x7ff8_0000_0000_0000u64
    } else if x == 0.0 {
        0
    } else {
        x.to_bits()
    };
    buf.extend_from_slice(&bits.to_be_bytes());
}

/// A plain value (no node refs).
fn put_value(buf: &mut Vec<u8>, v: &Json) -> R<()> {
    match v {
        Json::Null => buf.push(0x00),
        Json::Bool(false) => buf.push(0x01),
        Json::Bool(true) => buf.push(0x02),
        Json::Int(i) => put_num(buf, *i as f64),
        Json::Float(f) => put_num(buf, *f),
        Json::Str(s) => put_str(buf, s)?,
        Json::Enum(e, i) => put_str(buf, Value::enum_text(*e, *i))?,
        Json::List(items) => {
            buf.push(0x05);
            put_len(buf, items.len())?;
            for x in items {
                put_value(buf, x)?;
            }
        }
        Json::Dict(entries) => {
            let mut sorted: Vec<&(Arc<str>, Json)> = entries.iter().collect();
            sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            buf.push(0x06);
            put_len(buf, sorted.len())?;
            for (k, x) in sorted {
                put_str(buf, k)?;
                put_value(buf, x)?;
            }
        }
        Json::Host(_) => return Err(Error::type_error("content key: value is not JSON serializable")),
    }
    Ok(())
}

/// Null and the empty list are the same as an absent field.
fn absent(v: &Json) -> bool {
    matches!(v, Json::Null) || matches!(v, Json::List(items) if items.is_empty())
}

fn sorted_fields<'n>(fields: &'n [(Arc<str>, Json)], keep: impl Fn(&str) -> bool) -> Vec<&'n (Arc<str>, Json)> {
    let mut out: Vec<&(Arc<str>, Json)> = fields.iter().filter(|(k, v)| !absent(v) && keep(k)).collect();
    out.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    out
}

fn digest(buf: &[u8]) -> Key {
    Sha256::digest(buf).into()
}

fn header(p: Projection) -> Vec<u8> {
    let mut buf = Vec::with_capacity(256);
    buf.extend_from_slice(VERSION.as_bytes());
    buf.push(0);
    buf.push(p.tag());
    buf
}

fn constant(p: Projection, what: &str) -> Key {
    let mut buf = header(p);
    buf.push(0xff);
    buf.extend_from_slice(what.as_bytes());
    digest(&buf)
}

fn keep_param(p: Projection, ty: &str, field: &str) -> bool {
    match p {
        Projection::Exact => true,
        // Material names are auto-numbered per run (Material_1, Material_2…).
        Projection::Model => !(ty == "Material" && field == "name"),
    }
}

fn keep_dep(p: Projection, field: &str) -> bool {
    match p {
        Projection::Exact => true,
        Projection::Model => field != LIBRARY_DEP,
    }
}

/// Computes keys of one projection, memoized per node.
pub struct Keyer<'v, 'a> {
    view: &'v DagView<'a>,
    projection: Projection,
    memo: HashMap<&'a str, Key>,
}

impl<'v, 'a> Keyer<'v, 'a> {
    pub fn new(view: &'v DagView<'a>, projection: Projection) -> Self {
        Self { view, projection, memo: HashMap::new() }
    }

    /// The key of node `id`. An id the DAG lacks gets a key of its own.
    pub fn key(&mut self, id: &'a str) -> R<Key> {
        if let Some(k) = self.memo.get(id) {
            return Ok(*k);
        }
        let Some(node) = self.view.node(id) else {
            return Ok(constant(self.projection, &format!("missing:{id}")));
        };
        // A provisional entry: an (invalid) cycle ends instead of recursing forever.
        self.memo.insert(id, constant(self.projection, "cycle"));
        let key = self.node_key(node)?;
        self.memo.insert(id, key);
        Ok(key)
    }

    fn node_key(&mut self, node: &'a OutNode) -> R<Key> {
        let p = self.projection;
        let ty = self.view.type_name(node);
        let mut buf = header(p);
        put_str(&mut buf, &ty)?;
        self.put_fields(&mut buf, node, &ty)?;
        Ok(digest(&buf))
    }

    /// `fields(params) fields(deps)` of `node`.
    fn put_fields(&mut self, buf: &mut Vec<u8>, node: &'a OutNode, ty: &str) -> R<()> {
        let p = self.projection;
        let params = sorted_fields(&node.params, |f| keep_param(p, ty, f));
        buf.push(0x06);
        put_len(buf, params.len())?;
        for (k, v) in params {
            put_str(buf, k)?;
            put_value(buf, v)?;
        }
        let deps = sorted_fields(&node.deps, |f| keep_dep(p, f));
        buf.push(0x06);
        put_len(buf, deps.len())?;
        for (k, v) in deps {
            put_str(buf, k)?;
            self.put_dep(buf, v)?;
        }
        Ok(())
    }

    fn put_dep(&mut self, buf: &mut Vec<u8>, v: &'a Json) -> R<()> {
        match v {
            Json::Str(s) => match self.view.nodes.get_key_value(&**s) {
                Some((id, _)) => {
                    let k = self.key(id)?;
                    buf.push(0x07);
                    buf.extend_from_slice(&k);
                }
                None => put_str(buf, s)?,
            },
            Json::List(items) => {
                buf.push(0x05);
                put_len(buf, items.len())?;
                for x in items {
                    self.put_dep(buf, x)?;
                }
            }
            other => put_value(buf, other)?,
        }
        Ok(())
    }
}

/// The key of every node under `projection`.
pub fn keys<'a>(view: &DagView<'a>, projection: Projection) -> R<HashMap<&'a str, Key>> {
    let mut k = Keyer::new(view, projection);
    for id in view.ids() {
        k.key(id)?;
    }
    Ok(k.memo)
}

/// The key of the root under `projection`.
pub fn root_key(view: &DagView<'_>, projection: Projection) -> R<Key> {
    Keyer::new(view, projection).key(view.root())
}

/// The revision id of the DAG (`ck1:<hex of the root's Model key>`).
pub fn rev(view: &DagView<'_>) -> R<String> {
    Ok(rev_string(&root_key(view, Projection::Model)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(x: &str) -> Arc<str> {
        Arc::from(x)
    }

    fn node(type_id: i64, params: Vec<(&str, Json)>, deps: Vec<(&str, Json)>) -> OutNode {
        OutNode {
            type_id,
            params: params.into_iter().map(|(k, v)| (s(k), v)).collect(),
            deps: deps.into_iter().map(|(k, v)| (s(k), v)).collect(),
            src: None,
            field_src: None,
        }
    }

    fn id(x: &str) -> Json {
        Json::Str(s(x))
    }

    const REG: &[(&str, i64)] = &[("FloatParameter", 0), ("Frame", 1), ("Part", 2), ("Extrusion", 3), ("StringParameter", 4), ("Material", 5)];

    fn view<'a>(root: &'a str, nodes: &'a [(String, OutNode)]) -> DagView<'a> {
        DagView::new(root, nodes.iter().map(|(i, n)| (i.as_str(), n)), REG.iter().copied())
    }

    #[test]
    fn ints_and_floats_are_one_number_and_empty_is_absent() {
        let a = vec![("a".to_string(), node(0, vec![("value", Json::Int(2)), ("tags", Json::List(vec![]))], vec![]))];
        let b = vec![("zz".to_string(), node(0, vec![("value", Json::Float(2.0)), ("unit", Json::Null)], vec![]))];
        for p in [Projection::Exact, Projection::Model] {
            assert_eq!(root_key(&view("a", &a), p).unwrap(), root_key(&view("zz", &b), p).unwrap());
        }
        let zero = vec![("a".to_string(), node(0, vec![("value", Json::Float(0.0))], vec![]))];
        let neg_zero = vec![("a".to_string(), node(0, vec![("value", Json::Float(-0.0))], vec![]))];
        assert_eq!(root_key(&view("a", &zero), Projection::Exact).unwrap(), root_key(&view("a", &neg_zero), Projection::Exact).unwrap());
        let c = vec![("a".to_string(), node(0, vec![("value", Json::Float(2.5))], vec![]))];
        assert_ne!(root_key(&view("a", &a), Projection::Model).unwrap(), root_key(&view("a", &c), Projection::Model).unwrap());
    }

    #[test]
    fn projections_differ_and_ids_do_not_matter() {
        let a = vec![
            ("p".to_string(), node(0, vec![("value", Json::Float(1.0))], vec![])),
            ("r".to_string(), node(3, vec![], vec![("length", id("p"))])),
        ];
        let b = vec![
            ("other".to_string(), node(0, vec![("value", Json::Float(1.0))], vec![])),
            ("root".to_string(), node(3, vec![], vec![("length", id("other"))])),
        ];
        let ka = root_key(&view("r", &a), Projection::Model).unwrap();
        assert_eq!(ka, root_key(&view("root", &b), Projection::Model).unwrap());
        assert_ne!(ka, root_key(&view("r", &a), Projection::Exact).unwrap());
        assert_eq!(rev(&view("r", &a)).unwrap(), format!("ck1:{}", hex(&ka)));
    }

    #[test]
    fn model_drops_material_names_and_library_stamps_only() {
        let mk = |name: &str, lib: bool, part_name: &str| {
            let mut deps = vec![("material", id("m")), ("name", id("n"))];
            if lib {
                deps.push(("library", id("n")));
            }
            vec![
                ("m".to_string(), node(5, vec![("name", Json::Str(s(name)))], vec![])),
                ("n".to_string(), node(4, vec![("value", Json::Str(s(part_name)))], vec![])),
                ("r".to_string(), node(2, vec![], deps)),
            ]
        };
        let base = mk("Material_1", false, "bolt");
        let renumbered = mk("Material_7", true, "bolt");
        let renamed = mk("Material_1", false, "nut");
        let key = |n: &[(String, OutNode)], p| root_key(&view("r", n), p).unwrap();
        assert_eq!(key(&base, Projection::Model), key(&renumbered, Projection::Model));
        assert_ne!(key(&base, Projection::Exact), key(&renumbered, Projection::Exact));
        // a part's name is part of the model
        assert_ne!(key(&base, Projection::Model), key(&renamed, Projection::Model));
    }

    #[test]
    fn dict_keys_sort_by_utf8_bytes() {
        let d = |pairs: Vec<(&str, f64)>| Json::Dict(pairs.into_iter().map(|(k, v)| (s(k), Json::Float(v))).collect());
        let a = vec![("a".to_string(), node(0, vec![("o", d(vec![("\u{e000}", 1.0), ("😀", 2.0), ("b", 3.0)]))], vec![]))];
        let b = vec![("a".to_string(), node(0, vec![("o", d(vec![("b", 3.0), ("😀", 2.0), ("\u{e000}", 1.0)]))], vec![]))];
        assert_eq!(root_key(&view("a", &a), Projection::Exact).unwrap(), root_key(&view("a", &b), Projection::Exact).unwrap());
    }
}
