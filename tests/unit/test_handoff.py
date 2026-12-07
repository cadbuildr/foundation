"""The DAG handle (a model handed over in the same process, no JSON between)
and revision ids."""

from __future__ import annotations

import json
import re

import pytest

from cadbuildr.foundation import (
    Assembly,
    Circle,
    Extrusion,
    Line,
    Part,
    Point,
    Polygon,
    Sketch,
)
from cadbuildr.foundation.constants import DEFAULT_TYPE_REGISTRY
from cadbuildr.foundation.dag_format import pydantic_to_dag
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.handoff import _root, dag_handle, read_dag_handle, rev


def plate(width=40.0, depth=20.0, thickness=5.0, hole_d=0.0):
    part = Part()
    s = Sketch(part.xy())
    corners = [
        Point(s, 0, 0),
        Point(s, width, 0),
        Point(s, width, depth),
        Point(s, 0, depth),
    ]
    part.add_operation(
        Extrusion(
            Polygon([Line(corners[i], corners[(i + 1) % 4]) for i in range(4)]),
            thickness,
        )
    )
    if hole_d:
        cut = Extrusion(Circle(Point(s, width / 2, depth / 2), hole_d / 2), thickness)
        cut.cut.value = True
        part.add_operation(cut)
    return part


def rack(count=6, hole_d=4.0, moved=None, other=None):
    """`count` identical plates in a row; `moved` lifts one, `other` reshapes one."""
    asm = Assembly()
    for i in range(count):
        z = 30.0 if i == moved else 0.0
        asm.add_component(
            plate(hole_d=8.0 if i == other else hole_d), at=(i * 50.0, 0.0, z)
        )
    return asm


def test_a_handle_names_the_dag_it_holds():
    model = rack()
    handle = dag_handle(model)
    assert len(handle) == len(show_dag(model)["DAG"])
    assert re.fullmatch(r"[0-9a-f]{64}", handle.root)
    assert re.fullmatch(r"[0-9a-f]{64}", handle.identity)
    assert handle.identity == dag_handle(model).identity
    assert handle.rev == rev(model) == rev(handle)
    assert type(handle.__fdn_dag__()).__name__ == "PyCapsule"


def test_a_consumer_reads_the_nodes_the_json_export_writes():
    model = rack()
    handle = dag_handle(model)
    read = read_dag_handle(handle)

    memo: dict = {}
    registry = DEFAULT_TYPE_REGISTRY.copy()
    root = pydantic_to_dag(_root(model), memo, registry, with_source=False)
    assert read["rootNodeId"] == root == handle.root
    assert read["DAG"] == memo
    assert list(read["DAG"]) == list(memo)  # same order
    assert read["serializableNodes"] == registry

    # show_dag writes the same nodes under shortened ids: one revision
    assert rev(read) == rev(show_dag(model))
    assert json.loads(json.dumps(read)) == read


def test_the_capsule_keeps_the_dag_alive():
    capsule = dag_handle(rack()).__fdn_dag__()  # the handle itself is gone

    class Carrier:
        def __fdn_dag__(self):
            return capsule

    assert len(read_dag_handle(Carrier())["DAG"]) > 10


def test_only_a_dag_handle_is_read():
    class NotAHandle:
        def __fdn_dag__(self):
            return "a string"

    with pytest.raises(TypeError):
        read_dag_handle(NotAHandle())
    with pytest.raises(AttributeError):
        read_dag_handle(object())


def test_the_identity_follows_everything_and_the_rev_follows_the_model():
    base = dag_handle(rack())
    again = dag_handle(rack())
    # Two runs of the same code: the same model. Material names are numbered
    # per run, so the DAGs are not the same text and get different identities.
    assert again.rev == base.rev
    for changed in (rack(moved=1), rack(other=1), rack(count=7)):
        handle = dag_handle(changed)
        assert handle.rev != base.rev
        assert handle.identity != base.identity


def test_rev_is_the_same_for_an_object_and_its_serialised_dag():
    value = rev(rack())
    assert re.fullmatch(r"ck1:[0-9a-f]{64}", value)
    assert rev(show_dag(rack())) == value
    assert rev(json.loads(json.dumps(show_dag(rack())))) == value
    assert rev(rack()) == value


def test_rev_follows_the_model():
    base = rev(rack())
    assert rev(rack(moved=1)) != base
    assert rev(rack(other=1)) != base
    assert rev(plate(width=40)) == rev(plate(width=40.0))  # one number
