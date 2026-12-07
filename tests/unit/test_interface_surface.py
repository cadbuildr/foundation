"""Interface.surface: a typed reference from an interface to the feature whose
faces it stands for."""

from cadbuildr.foundation import Part, Rectangle, Sketch, make_anchor
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.gen.models import CapEnd, FeatureCapRef
from cadbuildr.foundation.interfaces import PlaneFace


def _nodes(dag, type_name):
    number = dag["serializableNodes"][type_name]
    return {nid: node for nid, node in dag["DAG"].items() if node["type"] == number}


def _pad(length):
    part = Part()
    pad = part.extrude(
        Rectangle.from_center_and_sides(Sketch(part.xy()).origin, 30, 20), length
    )
    top = part.add_anchor(make_anchor("top", [0, 0, length]))
    return part, pad, top


def test_surface_is_serialized_as_an_edge_to_the_feature():
    part, pad, top = _pad(10)
    node = part.add_interface(PlaneFace(), top, surface=FeatureCapRef(pad, CapEnd.END))
    assert node.surface.feature is pad
    assert node.surface.end == CapEnd.END

    dag = show_dag(part)
    (iface,) = _nodes(dag, "Interface").values()
    ((ref_id, ref),) = _nodes(dag, "FeatureCapRef").items()
    assert iface["deps"]["surface"] == ref_id
    (feature_id,) = _nodes(dag, "Extrusion")
    assert ref["deps"]["feature"] == feature_id


def test_cap_defaults_to_the_end_and_surface_is_optional():
    part, pad, top = _pad(10)
    assert FeatureCapRef(pad).end == CapEnd.END
    node = part.add_interface(PlaneFace(), top)
    assert node.surface is None
    dag = show_dag(part)
    assert "FeatureCapRef" not in dag["serializableNodes"] or not _nodes(
        dag, "FeatureCapRef"
    )
    (iface,) = _nodes(dag, "Interface").values()
    assert "surface" not in iface["deps"]


def test_reference_follows_the_feature_through_a_dimension_change():
    refs = []
    for length in (10, 25):
        part, pad, top = _pad(length)
        part.add_interface(PlaneFace(), top, surface=FeatureCapRef(pad, CapEnd.END))
        dag = show_dag(part)
        (ref,) = _nodes(dag, "FeatureCapRef").values()
        (feature_id,) = _nodes(dag, "Extrusion")
        assert ref["deps"]["feature"] == feature_id
        refs.append(feature_id)
    # The feature's id is a hash of its content: it changed, the edge followed.
    assert refs[0] != refs[1]
