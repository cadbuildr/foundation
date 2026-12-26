"""``copy.deepcopy`` / ``model_copy(deep=True)`` of node graphs.

The core walks the graph (``deep_copy_node``); the reference is Python's own
``copy.deepcopy`` protocol, reached by starting with a memo that is not empty.
"""

import copy

import numpy as np
import pytest

from cadbuildr.foundation import make_anchor
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.gen.models import (
    Circle,
    Extrusion,
    Part,
    Point,
    Sketch,
)


def _part(anchors=3):
    part = Part()
    sketch = Sketch(part.xy())
    part.add_operation(Extrusion(Circle(Point(sketch, 1.0, 2.0), 5.0), 4.0))
    for i in range(anchors):
        part.add_anchor(make_anchor(f"a{i}", (float(i), 0.0, 0.0)))
    return part


def _python_copy(node):
    return copy.deepcopy(node, {"python": True})


def test_the_core_copies_what_python_copies():
    part = _part()
    ours, reference = copy.deepcopy(part), _python_copy(part)
    assert show_dag(ours)["DAG"] == show_dag(reference)["DAG"] == show_dag(part)["DAG"]


def test_nothing_mutable_is_shared():
    part = _part()
    clone = copy.deepcopy(part)
    assert clone.operations is not part.operations
    assert clone.anchor("a1") is not part.anchor("a1")
    clone.add_anchor(make_anchor("extra", (0.0, 0.0, 1.0)))
    with pytest.raises(Exception):
        part.anchor("extra")


def test_shared_nodes_stay_shared_in_the_copy():
    part = _part()
    part.first = part.anchor("a0")
    part.again = [part.first, {"same": part.first}, (part.first,)]
    clone = copy.deepcopy(part)
    assert clone.first is clone.anchor("a0") is not part.first
    assert clone.again[0] is clone.first
    assert clone.again[1]["same"] is clone.first
    assert clone.again[2][0] is clone.first


def test_a_part_that_holds_itself():
    part = _part()
    part.me = part
    part.ring = []
    part.ring.append(part.ring)
    clone = copy.deepcopy(part)
    assert clone.me is clone
    assert clone.ring[0] is clone.ring


class Holder:
    def __init__(self, node):
        self.node = node


def test_other_objects_go_through_python_with_the_same_memo():
    part = _part()
    part.grid = np.arange(4.0)
    part.holder = Holder(part.anchor("a2"))
    clone = copy.deepcopy(part)
    assert clone.grid is not part.grid and (clone.grid == part.grid).all()
    assert clone.holder.node is clone.anchor("a2")


class Counted(Part):
    copies = 0

    def __deepcopy__(self, memo):
        type(self).copies += 1
        new = Counted()
        memo[id(self)] = new
        return new


def test_a_class_with_its_own_deepcopy_is_asked():
    part = _part()
    part.child = Counted()
    clone = copy.deepcopy(part)
    assert Counted.copies == 1 and isinstance(clone.child, Counted)


def test_many_dict_values_do_not_mix():
    """Dicts built while copying must not be taken for one another."""
    part = _part()
    part.tables = [{"i": i, "of": [i]} for i in range(500)]
    clone = copy.deepcopy(part)
    assert clone.tables == part.tables
    assert clone.tables[3]["of"] is not part.tables[3]["of"]


def test_a_chain_deeper_than_the_native_limit():
    part = _part()
    node = part.deep = {}
    for _ in range(600):
        node["next"] = node = {}
    clone = copy.deepcopy(part)
    depth, node = 0, clone.deep
    while "next" in node:
        depth, node = depth + 1, node["next"]
    assert depth == 600
