//! The DAG handle: a converted DAG offered to a consumer in the same process
//! without writing it as JSON.
//!
//! Foundation does not know which kernel builds its models. A kernel in
//! another process gets the DAG as JSON text. A kernel loaded next to
//! Foundation (its Python binding in the same interpreter) can read the DAG
//! Foundation already holds instead: this module hands out a small C structure
//! through which any consumer replays the nodes into its own structures. No
//! kernel is named here, and nothing of a kernel is linked.
//!
//! # DAG handle, version 1
//!
//! ```c
//! typedef struct { const uint8_t *ptr; size_t len; } fdn_str;   /* UTF-8, valid during the call */
//!
//! enum { FDN_NULL, FDN_BOOL, FDN_INT, FDN_FLOAT, FDN_STRING,
//!        FDN_LIST, FDN_DICT, FDN_KEY, FDN_END };
//!
//! typedef struct {
//!     uint32_t tag;
//!     uint32_t reserved;
//!     int64_t  integer;   /* FDN_BOOL (0/1), FDN_INT; item count of FDN_LIST / FDN_DICT */
//!     double   number;    /* FDN_FLOAT */
//!     fdn_str  text;      /* FDN_STRING, FDN_KEY */
//! } fdn_value;
//!
//! typedef struct {
//!     void *ctx;
//!     int32_t (*node_type)(void *ctx, fdn_str name, int64_t type_id);
//!     int32_t (*node)(void *ctx, fdn_str id, int64_t type_id);
//!     int32_t (*value)(void *ctx, const fdn_value *value);
//! } fdn_sink;
//!
//! typedef struct {
//!     uint32_t abi;       /* 1 */
//!     uint32_t flags;     /* 0 */
//!     const void *ctx;
//!     fdn_str (*root)(const void *ctx);
//!     size_t  (*node_count)(const void *ctx);
//!     int32_t (*emit)(const void *ctx, const fdn_sink *sink);
//!     fdn_str (*error)(const void *ctx);
//! } fdn_dag;
//! ```
//!
//! `emit` replays the DAG into `sink`: first `node_type` once per entry of the
//! type registry (`serializableNodes` of the JSON form), then, per node,
//! `node` followed by two values: the node's `params` and its `deps`, each a
//! dict. A dict is `FDN_DICT`, then `FDN_KEY` and one value per entry, then
//! `FDN_END`; a list is `FDN_LIST`, its items, `FDN_END`. Integers and floats
//! keep the distinction the JSON form makes (`2` / `2.0`). In `deps`, a string
//! that is the id of a node is a reference to it, as in the JSON form. Node
//! ids are the full node hashes; `root` is the id of the root node.
//!
//! A sink callback returns 0 to go on; any other value stops the replay and is
//! what `emit` returns. `emit` returns a negative value for an error of its
//! own, with the reason in `error`. A handle is read on the thread that got
//! it, while its owner is alive (a Python capsule: while the capsule is).
//!
//! A change that an existing consumer would misread gets a new `abi` number.

use std::ffi::c_void;
use std::fmt::Write as _;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};

use crate::convert::RawDag;
use crate::json::{json_float, json_str, Json};
use crate::value::Value;

/// The handle version written here.
pub const ABI: u32 = 1;
/// Name of the `PyCapsule` a Python object's `__fdn_dag__()` returns,
/// NUL-terminated.
pub const CAPSULE_NAME: &[u8] = b"cadbuildr.foundation.dag.v1\0";

pub const FDN_NULL: u32 = 0;
pub const FDN_BOOL: u32 = 1;
pub const FDN_INT: u32 = 2;
pub const FDN_FLOAT: u32 = 3;
pub const FDN_STRING: u32 = 4;
pub const FDN_LIST: u32 = 5;
pub const FDN_DICT: u32 = 6;
pub const FDN_KEY: u32 = 7;
pub const FDN_END: u32 = 8;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct FdnStr {
    pub ptr: *const u8,
    pub len: usize,
}

#[repr(C)]
pub struct FdnValue {
    pub tag: u32,
    pub reserved: u32,
    pub integer: i64,
    pub number: f64,
    pub text: FdnStr,
}

#[repr(C)]
pub struct FdnSink {
    pub ctx: *mut c_void,
    pub node_type: unsafe extern "C" fn(ctx: *mut c_void, name: FdnStr, type_id: i64) -> i32,
    pub node: unsafe extern "C" fn(ctx: *mut c_void, id: FdnStr, type_id: i64) -> i32,
    pub value: unsafe extern "C" fn(ctx: *mut c_void, value: *const FdnValue) -> i32,
}

#[repr(C)]
pub struct FdnDag {
    pub abi: u32,
    pub flags: u32,
    pub ctx: *const c_void,
    pub root: unsafe extern "C" fn(ctx: *const c_void) -> FdnStr,
    pub node_count: unsafe extern "C" fn(ctx: *const c_void) -> usize,
    pub emit: unsafe extern "C" fn(ctx: *const c_void, sink: *const FdnSink) -> i32,
    pub error: unsafe extern "C" fn(ctx: *const c_void) -> FdnStr,
}

fn fdn(s: &str) -> FdnStr {
    FdnStr { ptr: s.as_ptr(), len: s.len() }
}

/// Why a replay stopped.
enum Stop {
    /// The sink asked to (its return value).
    Sink(i32),
    Error(String),
}

fn go(status: i32) -> Result<(), Stop> {
    if status == 0 {
        Ok(())
    } else {
        Err(Stop::Sink(status))
    }
}

/// A converted DAG, kept for the consumers of its handle.
pub struct Export {
    raw: RawDag,
    identity: String,
    error: Mutex<String>,
}

impl Export {
    pub fn new(raw: RawDag) -> Arc<Self> {
        // The root id is a hash of every node below it, type *ids* included;
        // the registry says which types those ids are.
        let mut h = Sha256::new();
        h.update(b"fdn-dag\0");
        h.update(raw.root.as_bytes());
        let mut types: Vec<&(String, i64)> = raw.registry.iter().collect();
        types.sort();
        for (name, id) in types {
            h.update([0u8]);
            h.update(name.as_bytes());
            h.update([0u8]);
            h.update(id.to_be_bytes());
        }
        let identity = crate::ckey::hex(&h.finalize().into());
        Arc::new(Self { raw, identity, error: Mutex::new(String::new()) })
    }

    pub fn raw(&self) -> &RawDag {
        &self.raw
    }

    /// A string that names this DAG and no other: it changes whenever a node,
    /// a parameter, a label or the type registry does. What a consumer may
    /// store a build under.
    pub fn identity(&self) -> &str {
        &self.identity
    }

    /// The handle. It points into this export: keep the `Arc` (or a clone)
    /// alive for as long as the handle is read.
    pub fn handle(self: &Arc<Self>) -> FdnDag {
        FdnDag { abi: ABI, flags: 0, ctx: Arc::as_ptr(self).cast(), root, node_count, emit, error }
    }

    fn replay(&self, sink: &FdnSink) -> Result<(), Stop> {
        // SAFETY: the sink's functions take the sink's own context and data
        // that lives for the call (the consumer's side of the contract).
        unsafe {
            for (name, id) in &self.raw.registry {
                go((sink.node_type)(sink.ctx, fdn(name), *id))?;
            }
            for (id, node) in &self.raw.memo {
                go((sink.node)(sink.ctx, fdn(id), node.type_id))?;
                fields(sink, &node.params)?;
                fields(sink, &node.deps)?;
            }
        }
        Ok(())
    }
}

unsafe fn send(sink: &FdnSink, tag: u32, integer: i64, number: f64, text: &str) -> Result<(), Stop> {
    let v = FdnValue { tag, reserved: 0, integer, number, text: fdn(text) };
    go((sink.value)(sink.ctx, &v))
}

unsafe fn fields(sink: &FdnSink, entries: &[(Arc<str>, Json)]) -> Result<(), Stop> {
    send(sink, FDN_DICT, entries.len() as i64, 0.0, "")?;
    for (k, v) in entries {
        send(sink, FDN_KEY, 0, 0.0, k)?;
        value(sink, v)?;
    }
    send(sink, FDN_END, 0, 0.0, "")
}

unsafe fn value(sink: &FdnSink, v: &Json) -> Result<(), Stop> {
    match v {
        Json::Null => send(sink, FDN_NULL, 0, 0.0, ""),
        Json::Bool(b) => send(sink, FDN_BOOL, i64::from(*b), 0.0, ""),
        Json::Int(i) => send(sink, FDN_INT, *i, 0.0, ""),
        Json::Float(f) => send(sink, FDN_FLOAT, 0, *f, ""),
        Json::Str(s) => send(sink, FDN_STRING, 0, 0.0, s),
        Json::Enum(e, i) => send(sink, FDN_STRING, 0, 0.0, Value::enum_text(*e, *i)),
        Json::List(items) => {
            send(sink, FDN_LIST, items.len() as i64, 0.0, "")?;
            for item in items {
                value(sink, item)?;
            }
            send(sink, FDN_END, 0, 0.0, "")
        }
        Json::Dict(entries) => fields(sink, entries),
        Json::Host(_) => Err(Stop::Error("a parameter holds an object that is not data".to_string())),
    }
}

unsafe extern "C" fn root(ctx: *const c_void) -> FdnStr {
    let export = &*(ctx as *const Export);
    fdn(&export.raw.root)
}

unsafe extern "C" fn node_count(ctx: *const c_void) -> usize {
    let export = &*(ctx as *const Export);
    export.raw.memo.len()
}

unsafe extern "C" fn error(ctx: *const c_void) -> FdnStr {
    let export = &*(ctx as *const Export);
    // The text stays where it is until the next `emit` on this thread.
    match export.error.lock() {
        Ok(text) => FdnStr { ptr: text.as_ptr(), len: text.len() },
        Err(_) => fdn(""),
    }
}

unsafe extern "C" fn emit(ctx: *const c_void, sink: *const FdnSink) -> i32 {
    let export = &*(ctx as *const Export);
    let fail = |why: String| {
        if let Ok(mut text) = export.error.lock() {
            *text = why;
        }
        -1
    };
    let Some(sink) = sink.as_ref() else {
        return fail("emit needs a sink".to_string());
    };
    // A panic must not cross into the consumer.
    match catch_unwind(AssertUnwindSafe(|| export.replay(sink))) {
        Ok(Ok(())) => 0,
        Ok(Err(Stop::Sink(status))) => status,
        Ok(Err(Stop::Error(why))) => fail(why),
        Err(_) => fail("replaying the DAG panicked".to_string()),
    }
}

// ------------------------------------------------------------------ a consumer

/// What a consumer reads through a handle, as the JSON text of the same DAG
/// (`{"rootNodeId", "serializableNodes", "DAG": {id: {"type", "params",
/// "deps"}}}`, everything in the order it was sent).
///
/// A consumer written against the interface alone: it is how the tests check
/// that a handle and the JSON export say the same thing, and a way to look at
/// a handle when debugging one.
///
/// # Safety
/// `handle` points at a live [`FdnDag`] that this thread may read.
pub unsafe fn read_json(handle: *const FdnDag) -> Result<String, String> {
    let dag = handle.as_ref().ok_or("the DAG handle is null")?;
    if dag.abi != ABI {
        return Err(format!("the DAG handle is version {}, not {ABI}", dag.abi));
    }
    let mut w = JsonWriter::default();
    w.out.push_str("{\"rootNodeId\": ");
    json_str(&mut w.out, text((dag.root)(dag.ctx))?);
    w.out.push_str(", \"serializableNodes\": {");
    let sink = FdnSink { ctx: (&mut w as *mut JsonWriter).cast(), node_type: on_type, node: on_node, value: on_value };
    let status = (dag.emit)(dag.ctx, &sink);
    if let Some(e) = w.failed.take() {
        return Err(e);
    }
    if status != 0 {
        let why = text((dag.error)(dag.ctx)).unwrap_or("").to_string();
        return Err(if why.is_empty() { format!("the DAG handle stopped with status {status}") } else { why });
    }
    if !w.open.is_empty() || (w.nodes > 0 && w.sections != 2) {
        return Err("the DAG handle ended inside a node".to_string());
    }
    // close the last node (or the registry, when there is no node), then the document
    w.out.push_str(if w.nodes == 0 { "}, \"DAG\": {}}" } else { "}}}" });
    Ok(w.out)
}

/// One open list or dict of the text being written.
struct Open {
    list: bool,
    has_entry: bool,
}

#[derive(Default)]
struct JsonWriter {
    out: String,
    open: Vec<Open>,
    /// A dict key was written: the next value belongs to it.
    after_key: bool,
    types: usize,
    nodes: usize,
    /// Values of the current node so far (params, then deps).
    sections: usize,
    failed: Option<String>,
}

/// # Safety
/// `s` points at `len` readable bytes that outlive the use of the result.
unsafe fn text<'a>(s: FdnStr) -> Result<&'a str, String> {
    if s.len == 0 {
        return Ok("");
    }
    if s.ptr.is_null() {
        return Err("the DAG handle sent a null string".to_string());
    }
    std::str::from_utf8(std::slice::from_raw_parts(s.ptr, s.len)).map_err(|_| "the DAG handle sent text that is not UTF-8".to_string())
}

/// # Safety
/// `ctx` is the `JsonWriter` [`read_json`] gave the producer.
unsafe fn writing(ctx: *mut c_void, f: impl FnOnce(&mut JsonWriter) -> Result<(), String>) -> i32 {
    let w = &mut *(ctx as *mut JsonWriter);
    if w.failed.is_some() {
        return 1;
    }
    let outcome = catch_unwind(AssertUnwindSafe(|| f(w)));
    let w = &mut *(ctx as *mut JsonWriter);
    match outcome {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            w.failed = Some(e);
            1
        }
        Err(_) => {
            w.failed = Some("reading the DAG handle panicked".to_string());
            1
        }
    }
}

unsafe extern "C" fn on_type(ctx: *mut c_void, name: FdnStr, id: i64) -> i32 {
    writing(ctx, |w| {
        if w.nodes > 0 {
            return Err("a node type came after the nodes".to_string());
        }
        if w.types > 0 {
            w.out.push_str(", ");
        }
        w.types += 1;
        json_str(&mut w.out, text(name)?);
        let _ = write!(w.out, ": {id}");
        Ok(())
    })
}

unsafe extern "C" fn on_node(ctx: *mut c_void, id: FdnStr, type_id: i64) -> i32 {
    writing(ctx, |w| {
        if !w.open.is_empty() || (w.nodes > 0 && w.sections != 2) {
            return Err("a node started before the last one ended".to_string());
        }
        // the registry ends and the nodes begin, or the previous node ends
        w.out.push_str(if w.nodes == 0 { "}, \"DAG\": {" } else { "}, " });
        w.nodes += 1;
        w.sections = 0;
        json_str(&mut w.out, text(id)?);
        let _ = write!(w.out, ": {{\"type\": {type_id}");
        Ok(())
    })
}

unsafe extern "C" fn on_value(ctx: *mut c_void, value: *const FdnValue) -> i32 {
    writing(ctx, |w| {
        let v = value.as_ref().ok_or("the DAG handle sent a null value")?;
        if w.open.is_empty() {
            // a value directly in a node: its params, then its deps
            if w.nodes == 0 || w.sections >= 2 || v.tag != FDN_DICT {
                return Err("a node is followed by two dicts, its params and its deps".to_string());
            }
            w.out.push_str(if w.sections == 0 { ", \"params\": " } else { ", \"deps\": " });
            w.sections += 1;
        } else {
            match v.tag {
                FDN_END => {
                    let closed = w.open.pop().expect("checked above");
                    if w.after_key {
                        return Err("a key has no value".to_string());
                    }
                    w.out.push(if closed.list { ']' } else { '}' });
                    return Ok(());
                }
                FDN_KEY => {
                    let top = w.open.last_mut().expect("checked above");
                    if top.list || w.after_key {
                        return Err("a key came where a value belongs".to_string());
                    }
                    if top.has_entry {
                        w.out.push_str(", ");
                    }
                    top.has_entry = true;
                    json_str(&mut w.out, text(v.text)?);
                    w.out.push_str(": ");
                    w.after_key = true;
                    return Ok(());
                }
                _ => {}
            }
            let top = w.open.last_mut().expect("checked above");
            if w.after_key {
                w.after_key = false;
            } else if !top.list {
                return Err("a dict value came without its key".to_string());
            } else {
                if top.has_entry {
                    w.out.push_str(", ");
                }
                top.has_entry = true;
            }
        }
        match v.tag {
            FDN_NULL => w.out.push_str("null"),
            FDN_BOOL => w.out.push_str(if v.integer != 0 { "true" } else { "false" }),
            FDN_INT => {
                let _ = write!(w.out, "{}", v.integer);
            }
            FDN_FLOAT => w.out.push_str(&json_float(v.number)),
            FDN_STRING => json_str(&mut w.out, text(v.text)?),
            FDN_LIST => {
                w.out.push('[');
                w.open.push(Open { list: true, has_entry: false });
            }
            FDN_DICT => {
                w.out.push('{');
                w.open.push(Open { list: false, has_entry: false });
            }
            other => return Err(format!("unknown value tag {other}")),
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::OutNode;

    fn field(k: &str, v: Json) -> (Arc<str>, Json) {
        (Arc::from(k), v)
    }

    fn text_of(s: &str) -> Json {
        Json::Str(Arc::from(s))
    }

    fn sample() -> RawDag {
        let leaf = OutNode {
            type_id: 0,
            params: vec![
                field("value", Json::Float(2.5)),
                field("count", Json::Int(3)),
                field("on", Json::Bool(true)),
                field("label", text_of("é \"q\"")),
                field("none", Json::Null),
                field("grid", Json::List(vec![Json::List(vec![Json::Int(1), Json::Float(2.0)]), Json::Dict(vec![field("k", text_of("v"))])])),
            ],
            deps: vec![],
            src: None,
            field_src: None,
        };
        let root = OutNode {
            type_id: 3,
            params: vec![],
            deps: vec![field("length", text_of("aa")), field("ops", Json::List(vec![text_of("aa"), text_of("aa")]))],
            src: None,
            field_src: None,
        };
        RawDag {
            root: "rr".to_string(),
            memo: vec![("aa".to_string(), leaf), ("rr".to_string(), root)],
            registry: vec![("FloatParameter".to_string(), 0), ("Extrusion".to_string(), 3)],
        }
    }

    #[test]
    fn a_consumer_reads_the_dag_the_json_export_writes() {
        let export = Export::new(sample());
        let handle = export.handle();
        assert_eq!(handle.abi, ABI);
        let read = unsafe { read_json(&handle) }.unwrap();
        assert_eq!(
            read,
            concat!(
                r#"{"rootNodeId": "rr", "serializableNodes": {"FloatParameter": 0, "Extrusion": 3}, "DAG": {"#,
                r#""aa": {"type": 0, "params": {"value": 2.5, "count": 3, "on": true, "label": "\u00e9 \"q\"", "none": null, "#,
                r#""grid": [[1, 2.0], {"k": "v"}]}, "deps": {}}, "#,
                r#""rr": {"type": 3, "params": {}, "deps": {"length": "aa", "ops": ["aa", "aa"]}}}}"#
            )
        );
        assert_eq!(unsafe { (handle.node_count)(handle.ctx) }, 2);
    }

    #[test]
    fn an_empty_dag_is_still_a_document() {
        let export = Export::new(RawDag { root: "r".to_string(), memo: vec![], registry: vec![] });
        let read = unsafe { read_json(&export.handle()) }.unwrap();
        assert_eq!(read, r#"{"rootNodeId": "r", "serializableNodes": {}, "DAG": {}}"#);
    }

    #[test]
    fn the_identity_follows_the_dag_and_the_registry() {
        let base = Export::new(sample());
        assert_eq!(base.identity().len(), 64);
        assert_eq!(base.identity(), Export::new(sample()).identity());
        let mut other_root = sample();
        other_root.root = "rs".to_string();
        assert_ne!(base.identity(), Export::new(other_root).identity());
        // the same ids under another numbering of the types are another DAG
        let mut renumbered = sample();
        renumbered.registry[1].1 = 4;
        assert_ne!(base.identity(), Export::new(renumbered).identity());
    }

    #[test]
    fn a_sink_that_stops_stops_the_replay() {
        unsafe extern "C" fn count_type(ctx: *mut c_void, _name: FdnStr, _id: i64) -> i32 {
            *(ctx as *mut usize) += 1;
            0
        }
        unsafe extern "C" fn refuse_node(_ctx: *mut c_void, _id: FdnStr, _type_id: i64) -> i32 {
            7
        }
        unsafe extern "C" fn no_value(_ctx: *mut c_void, _value: *const FdnValue) -> i32 {
            panic!("no value is sent after a refused node");
        }
        let export = Export::new(sample());
        let handle = export.handle();
        let mut types = 0usize;
        let sink = FdnSink { ctx: (&mut types as *mut usize).cast(), node_type: count_type, node: refuse_node, value: no_value };
        assert_eq!(unsafe { (handle.emit)(handle.ctx, &sink) }, 7);
        assert_eq!(types, 2);
        assert_eq!(unsafe { (handle.emit)(handle.ctx, std::ptr::null()) }, -1);
        let why = unsafe { text((handle.error)(handle.ctx)) }.unwrap();
        assert_eq!(why, "emit needs a sink");
    }

    #[test]
    fn another_version_is_refused() {
        let export = Export::new(sample());
        let mut handle = export.handle();
        handle.abi = ABI + 1;
        assert!(unsafe { read_json(&handle) }.unwrap_err().contains("version 2"));
        assert!(unsafe { read_json(std::ptr::null()) }.is_err());
    }
}
