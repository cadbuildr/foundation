"""Interface.surface: a typed reference from an interface to the feature whose
faces it stands for."""

import pytest

from cadbuildr.foundation import (
    Assembly,
    Hole,
    Part,
    Point,
    Rectangle,
    Sketch,
    make_anchor,
)
from cadbuildr.foundation.compute_functions import tf_in_component
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.gen.models import (
    CapEnd,
    FeatureCapRef,
    FeatureFacesRef,
    FeatureSideRef,
)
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


def test_features_hand_out_their_surfaces():
    part, pad, _ = _pad(10)
    cap, sides, faces = pad.cap("start"), pad.sides(), pad.faces()
    assert isinstance(cap, FeatureCapRef) and cap.end == CapEnd.START
    assert pad.cap().end == CapEnd.END
    assert isinstance(sides, FeatureSideRef) and sides.element is None
    assert isinstance(faces, FeatureFacesRef) and faces.feature is pad
    edge = pad.shape[0].lines[0]
    assert pad.sides(edge).element is edge


def test_on_makes_the_anchor_for_the_surface():
    part, pad, _ = _pad(10)
    top = part.add_interface(PlaneFace(), on=pad.cap("end"), name="seat")
    bottom = part.add_interface(PlaneFace(), on=pad.cap("start"), name="foot")
    wall = part.add_interface(PlaneFace(), on=pad.sides(), name="wall")
    assert part.interface("seat") is top and top.surface.feature is pad
    # A cap anchor sits on the cap plane with +Z out of the body.
    for node, height, out in ((top, 10.0, 1.0), (bottom, 0.0, -1.0)):
        position, (w, x, y, z) = tf_in_component(node.anchor.frame, part)
        assert position == pytest.approx((0, 0, height))
        assert 1 - 2 * (x * x + y * y) == pytest.approx(
            out
        )  # +Z of the anchor, along Z
    assert tf_in_component(wall.anchor.frame, part)[0] == pytest.approx((0, 0, 0))
    with pytest.raises(TypeError, match="on= takes name="):
        part.add_interface(PlaneFace(), on=pad.cap())


def test_surface_of_a_hole_points_at_the_extrusion_it_becomes():
    part, pad, _ = _pad(10)
    hole = Hole(Point(Sketch(part.xy()), 5, 0), 2, 10)
    part.add_operation(hole)
    part.add_interface(PlaneFace(), on=hole.faces(), name="bore")
    dag = show_dag(part)
    ((_, ref),) = _nodes(dag, "FeatureFacesRef").items()
    part_node = dag["DAG"][dag["rootNodeId"]]
    assert ref["deps"]["feature"] in part_node["deps"]["operations"]
    assert not _nodes(dag, "Hole")


def test_expose_carries_the_surface():
    part, pad, _ = _pad(10)
    node = part.add_interface(PlaneFace(), on=pad.cap("end"), name="seat")
    assembly = Assembly()
    assembly.add_component(part)
    assert assembly.expose(node, as_="top").surface is node.surface
