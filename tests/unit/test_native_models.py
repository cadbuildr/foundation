"""The Rust-backed node classes keep the Python API of the former pydantic models.

Covers what user code relies on: subclassing Part / Assembly (with or without
``super().__init__()``), own attributes, mixins, monkeypatching, identity of
field values, live list fields, positional / cast constructors, lazy derived
fields, ``model_copy`` / ``copy`` / ``pickle``, ``model_fields``,
``model_post_init``, equality, hashing and garbage collection.
"""

from __future__ import annotations

import copy
import gc
import pickle
import typing
import weakref
from typing import ClassVar, List, Optional

import pytest

from cadbuildr.foundation import (
    Assembly,
    Circle,
    Extrusion,
    FloatParameter,
    Line,
    Part,
    Point,
    Rectangle,
    Sketch,
    StringParameter,
)
from cadbuildr.foundation._core import Model
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.gen import models
from cadbuildr.foundation.mixin.sketch_mixin import SketchElementMixin


class Plate(Part):
    """No super().__init__(): the schema defaults still apply."""

    def __init__(self, w: float = 30.0):
        self.w = w
        self.note = "kept out of the DAG"
        s = Sketch(self.xy())
        self.extrude(Rectangle.from_center_and_sides(s.origin, w, 20.0), 4.0)


class CalledSuper(Part):
    def __init__(self) -> None:
        super().__init__()
        self.flag = True


class Stack(Assembly):
    def __init__(self) -> None:
        for i in range(2):
            self.add_component(Plate(20.0 + i), at=(0, 0, 4.0 * i))


class TaggedExtrusion(Extrusion):
    """A schema subclass declaring one more field (written to the DAG)."""

    tag: Optional[str] = None
    registry: ClassVar[int] = 0


def _types(dag: dict) -> dict:
    names = {v: k for k, v in dag["serializableNodes"].items()}
    out: dict = {}
    for n in dag["DAG"].values():
        out.setdefault(names[n["type"]], []).append(n)
    return out


def test_subclass_without_super_init_gets_defaults_and_keeps_attributes():
    p = Plate(12.0)
    assert isinstance(p, Part) and isinstance(p, Model)
    assert p.name.value == "part0"  # default applied lazily
    assert p.w == 12.0 and p.note == "kept out of the DAG"
    assert len(p.operations) == 1
    dag = show_dag(p)
    assert "PartRoot" in _types(dag)
    assert "kept out" not in str(dag)


def test_subclass_calling_super_init():
    p = CalledSuper()
    assert p.flag is True
    assert p.operations == []


def test_assembly_of_subclassed_parts():
    a = Stack()
    assert len(a.components) == 2
    assert len(_types(show_dag(a))["PartRoot"]) == 2


def test_field_values_keep_identity():
    s = Sketch(Part().xy())
    center = Point(s, 1, 2)
    c = Circle(center, 3)
    assert c.center is center
    assert c.center is c.center
    part = Part()
    ext = Extrusion(c, 2.0)
    part.add_operation(ext)
    assert part.operations[0] is ext
    assert part.operations is part.operations


def test_list_fields_are_live_python_lists():
    part = Part()
    ops = part.operations
    assert type(ops) is list
    s = Sketch(part.xy())
    ext = Extrusion(Circle(s.origin, 1), 1)
    ops.append(ext)  # mutate through the list object
    assert part.operations[-1] is ext
    part.operations = [ext, ext]
    assert len(part.operations) == 2


def test_sketch_elements_register_once():
    s = Sketch(Part().xy())
    p = Point(s, 0, 0)
    Point(s, 0, 0)  # equal point: not added twice
    assert s.elements.count(p) == 1
    for i in range(1, 100):  # beyond the indexed threshold
        Point(s, i, 2 * i)
    Point(s, 5, 10)
    assert len(s.elements) == 100


def test_plane_for_sketch_names_the_fix():
    plane = Part().xy()
    with pytest.raises(TypeError, match="needs a Sketch"):
        Point(plane, 0, 0)  # type: ignore[arg-type]


def test_positional_and_cast_constructors():
    f = FloatParameter(2)
    assert f.value == 2.0 and isinstance(f.value, float)
    assert FloatParameter("3.5").value == 3.5
    assert StringParameter("x").value == "x"
    s = Sketch(Part().xy())
    c = Circle(Point(s, 0, 0), 4)  # Point(sketch, x, y), radius cast
    assert isinstance(c.radius, FloatParameter) and c.radius.value == 4.0
    line = Line(Point(s, 0, 0), Point(s, 1, 0))
    assert line.p2.x.value == 1.0


def test_scalar_assignment_casts_parameter_fields():
    part = Part()
    part.name = "bracket"  # type: ignore[assignment]
    assert isinstance(part.name, StringParameter) and part.name.value == "bracket"


def test_derived_fields_are_lazy_and_cached():
    s = Sketch(Part().xy())
    c = Circle(Point(s, 0, 0), 4)
    assert c.sketch is s  # derive center.sketch
    ext = Extrusion(c, 2)
    assert ext.sketch is ext.sketch is s


def test_mixins_and_isinstance():
    s = Sketch(Part().xy())
    c = Circle(s.origin, 1)
    assert isinstance(c, SketchElementMixin)
    assert isinstance(c, typing.get_args(models.Shape2D))
    assert not isinstance(Part(), SketchElementMixin)
    assert issubclass(models.ImportStep, models.ImportStep.__mro__[1])


def test_monkeypatched_method():
    original = Part.translate_x

    def patched(self, x):  # type: ignore[no-untyped-def]
        self.moved = x
        return original(self, x)

    Part.translate_x = patched  # type: ignore[method-assign]
    try:
        p = Part()
        p.translate_x(3)
        assert p.moved == 3
    finally:
        Part.translate_x = original  # type: ignore[method-assign]


def test_declared_subclass_field_reaches_the_dag():
    part = Part()
    s = Sketch(part.xy())
    ext = TaggedExtrusion(Circle(s.origin, 5.0), 3.0, tag="boss")
    part.add_operation(ext)
    assert ext.tag == "boss"
    assert "tag" in TaggedExtrusion.model_fields
    assert "registry" not in TaggedExtrusion.model_fields
    tagged = _types(show_dag(part))["TaggedExtrusion"]
    assert tagged[0]["params"]["tag"] == "boss"


def test_mutable_declared_default_is_per_instance():
    class Holes(Part):
        diameters: List[float] = []

    a, b = Holes(), Holes()
    a.diameters.append(3.0)
    assert b.diameters == []


def test_model_post_init_runs_after_init():
    seen = []

    class Hooked(Extrusion):
        def model_post_init(self, __context):  # type: ignore[no-untyped-def]
            seen.append(self.end.value)

    s = Sketch(Part().xy())
    Hooked(Circle(s.origin, 1), 7)
    assert seen == [7.0]


def test_model_fields_lists_schema_fields():
    fields = Extrusion.model_fields
    assert list(fields)[:3] == ["shape", "start", "end"]
    assert fields["end"].is_required()
    assert not fields["sketch"].is_required()


def test_model_copy_is_shallow_with_update():
    s = Sketch(Part().xy())
    ext = Extrusion(Circle(s.origin, 1), 2)
    dup = ext.model_copy(update={"end": FloatParameter(9)})
    assert dup is not ext and type(dup) is Extrusion
    assert dup.end.value == 9.0 and ext.end.value == 2.0
    assert dup.shape[0] is ext.shape[0]


def test_equality_is_by_value_and_nodes_are_unhashable():
    s = Sketch(Part().xy())
    assert FloatParameter(1) == FloatParameter(1.0)
    assert FloatParameter(1) != FloatParameter(2)
    assert Point(s, 0, 0) == Point(s, 0, 0)
    with pytest.raises(TypeError):
        hash(FloatParameter(1))


def test_deepcopy_and_pickle_round_trip():
    p = Plate(15.0)
    clone = copy.deepcopy(p)
    dag = show_dag(p)
    assert clone is not p and type(clone) is Plate and clone.w == 15.0
    assert clone.operations[0] is not p.operations[0]
    assert show_dag(clone)["DAG"] == dag["DAG"]
    again = pickle.loads(pickle.dumps(FloatParameter(4)))
    assert again == FloatParameter(4)


def test_cycles_are_collected():
    part = Part()
    s = Sketch(part.xy())
    Circle(s.origin, 1)  # sketch -> elements -> circle -> sketch
    ref = weakref.ref(s)
    del part, s
    gc.collect()
    assert ref() is None


def test_non_node_is_rejected():
    from cadbuildr.foundation._core import native

    with pytest.raises(TypeError):
        native.to_dag(object(), {}, False)


def test_deepcopy_long_chain_does_not_hit_recursion_limit():
    """A long chain of nested assemblies deep-copies like it did on pydantic."""
    import copy

    from cadbuildr.foundation import Assembly

    root = cur = Assembly()
    for _ in range(80):  # pydantic topped out at 98
        nxt = Assembly()
        cur.add_component(nxt)
        cur = nxt
    clone = copy.deepcopy(root)
    assert clone is not root
    assert len(clone.components) == 1
