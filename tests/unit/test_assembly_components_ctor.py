"""`Assembly(components=[Part(), ...])` builds like add_component."""

from cadbuildr.foundation.gen.models import (
    Assembly,
    AssemblyRoot,
    Extrusion,
    Part,
    PartRoot,
    Sketch,
    Square,
)
from cadbuildr.foundation.dag_utils import show_dag


def _box(size=10.0):
    part = Part()
    square = Square.from_center_and_side(Sketch(part.xy()).origin, size)
    part.add_operation(Extrusion(square, size))
    return part


def test_parts_passed_to_constructor_are_added():
    sub = Assembly()
    sub.add_component(_box(5.0))
    asm = Assembly(components=[_box(), _box(20.0), sub])

    assert [type(c) for c in asm.components] == [PartRoot, PartRoot, AssemblyRoot]
    assert show_dag(asm)


def test_constructor_matches_add_component():
    via_ctor = Assembly(components=[_box()])
    via_method = Assembly()
    via_method.add_component(_box())
    assert len(via_ctor.components) == len(via_method.components) == 1


def test_empty_assembly_still_works():
    assert Assembly().components == []
