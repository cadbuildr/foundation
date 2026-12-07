//! End-to-end: build nodes in Rust (no host), convert, compare with the DAG the
//! Python converter writes for the same model.

use std::sync::Arc;

use foundation_core::gen::{fld, ty};
use foundation_core::json::{dumps, Json};
use foundation_core::rt::{construct, Ctx};
use foundation_core::{convert, ConvertOptions, Dag, Value};

fn dag_json(dag: &Dag) -> String {
    let nodes = dag
        .nodes
        .iter()
        .map(|(id, n)| {
            let node = Json::Dict(vec![
                ("type".into(), Json::Int(n.type_id)),
                ("params".into(), Json::Dict(n.params.clone())),
                ("deps".into(), Json::Dict(n.deps.clone())),
            ]);
            (Arc::from(id.as_str()), node)
        })
        .collect();
    let top = Json::Dict(vec![
        ("version".into(), Json::Str(dag.version.into())),
        ("rootNodeId".into(), Json::Str(dag.root.as_str().into())),
        ("DAG".into(), Json::Dict(nodes)),
    ]);
    dumps(&top).unwrap()
}

#[test]
fn plane_matches_python_converter() {
    let ctx = Ctx::new(None);
    let s = |v: &str| construct(&ctx, ty::StringParameter, vec![(fld::StringParameter::value, Value::str(v))]).unwrap();
    let display = construct(&ctx, ty::BoolParameter, vec![(fld::BoolParameter::value, Value::Bool(false))]).unwrap();
    let frame = construct(
        &ctx,
        ty::Frame,
        vec![
            (fld::Frame::name, s("origin")),
            (fld::Frame::display, display),
            (fld::Frame::position, Value::list(vec![Value::Float(0.0), Value::Float(0.0), Value::Float(1.5)])),
            // ints are validated to floats, like pydantic's List[float]
            (fld::Frame::quaternion, Value::list(vec![Value::Float(1.0), Value::Int(0), Value::Int(0), Value::Int(0)])),
        ],
    )
    .unwrap();
    // Plane.display is left out: its eager default applies.
    let plane = construct(&ctx, ty::Plane, vec![(fld::Plane::frame, frame), (fld::Plane::name, s("xy"))]).unwrap();
    let registry = [("Plane", 5), ("Frame", 6), ("BoolParameter", 10), ("StringParameter", 11)]
        .iter()
        .map(|(k, v)| (k.to_string(), *v))
        .collect();
    let dag = convert(&ctx, plane.as_node().unwrap(), ConvertOptions { registry, with_source: false }).unwrap();
    // json.dumps(show_dag(plane) minus serializableNodes, sort_keys=True) in Python.
    let want = r#"{"DAG": {"18ec": {"deps": {"display": "34f2", "name": "3b32"}, "params": {"position": [0.0, 0.0, 1.5], "quaternion": [1.0, 0.0, 0.0, 0.0]}, "type": 6}, "34f2": {"deps": {}, "params": {"value": false}, "type": 10}, "3a06": {"deps": {}, "params": {"value": "xy"}, "type": 11}, "3b32": {"deps": {}, "params": {"value": "origin"}, "type": 11}, "6baf": {"deps": {"display": "34f2", "frame": "18ec", "name": "3a06"}, "params": {}, "type": 5}}, "rootNodeId": "6baf", "version": "2.0"}"#;
    assert_eq!(dag_json(&dag), want);
}

#[test]
fn unknown_types_get_the_next_registry_id() {
    let ctx = Ctx::new(None);
    let p = construct(&ctx, ty::FloatParameter, vec![(fld::FloatParameter::value, Value::Int(3))]).unwrap();
    let dag = convert(&ctx, p.as_node().unwrap(), ConvertOptions { registry: vec![("Plane".into(), 7)], with_source: false }).unwrap();
    assert_eq!(dag.registry.last().unwrap(), &("FloatParameter".to_string(), 8));
    // {"deps": {}, "params": {"value": 3.0}, "type": 8}
    assert!(matches!(dag.nodes[0].1.params[0].1, Json::Float(x) if x == 3.0));
}
