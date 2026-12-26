"""Traps an outside developer hit with the public docs only."""

import pytest

from cadbuildr.foundation import (
    BooleanOperation,
    Box,
    Cylinder,
    Part,
    Point,
    ScrewHole,
    Sketch,
)
from cadbuildr.foundation.interfaces import ScrewHole as InterfacesScrewHole


def _solids(s):
    return Box(s.origin, 20, 20, 20).expand(), Cylinder(s.origin, 5, 30).expand()


def test_boolean_operation_warns_when_it_drops_earlier_operations(capsys):
    part = Part()
    s = Sketch(part.xy())
    part.add_operation(Box(Point(s, 50, 0), 5, 5, 5))
    a, b = _solids(s)
    part.add_operation(BooleanOperation(a, [b]))
    assert "BooleanOperation replaces the solid built so far" in capsys.readouterr().out


def test_boolean_operation_on_its_own_inputs_is_silent(capsys):
    part = Part()
    s = Sketch(part.xy())
    a, b = _solids(s)
    part.add_operation(a)
    part.add_operation(BooleanOperation(a, [b]))
    assert capsys.readouterr().out == ""


def test_tuple_center_error_names_point():
    s = Sketch(Part().xy())
    with pytest.raises(ValueError, match=r"Point\(sketch, x, y\)"):
        Box((0, 0, 0), 1, 1, 1)
    with pytest.raises(ValueError, match="Point instance, got Sketch"):
        Box(s, 1, 1, 1)


def test_interface_types_import_from_top_level():
    assert ScrewHole is InterfacesScrewHole
