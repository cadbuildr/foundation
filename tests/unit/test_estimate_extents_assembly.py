"""estimate_part_extents on Parts, (nested) Assemblies and wrong types.

Calling it on an Assembly subclass raised
``AttributeError: 'OpenTopBoxAssembly' object has no attribute 'operations'``.
"""

import numpy as np
import pytest

from cadbuildr.foundation import estimate_part_extents, set_part_extents
from cadbuildr.foundation.gen.models import (
    Assembly,
    Extrusion,
    Part,
    Sketch,
    Square,
    Text,
)


def block(size=10.0, height=10.0):
    """size × size × height, centred on the origin in XY, z in [0, height]."""
    part = Part()
    sketch = Sketch(part.xy())
    part.add_operation(
        Extrusion(Square.from_center_and_side(sketch.origin, size), height)
    )
    return part


def bounds(extents):
    pts = np.vstack([b.corners() for b in extents.boxes])
    return pts.min(axis=0), pts.max(axis=0)


class OpenTopBoxAssembly(Assembly):
    """Two walls on a floor, like the user's assembly in the Sentry report."""

    def __init__(self):
        super().__init__()
        self.add_component(block(40.0, 2.0))
        self.add_component(block(2.0, 20.0), at=(-19.0, 0.0, 2.0))
        self.add_component(block(2.0, 20.0), at=(19.0, 0.0, 2.0))


def test_part_extents_unchanged():
    ext = estimate_part_extents(block(10.0, 5.0))
    assert ext.known and ext.source == "estimated"
    lo, hi = bounds(ext)
    np.testing.assert_allclose(lo, [-5, -5, 0], atol=1e-9)
    np.testing.assert_allclose(hi, [5, 5, 5], atol=1e-9)


def test_assembly_is_union_of_placed_parts():
    ext = estimate_part_extents(OpenTopBoxAssembly())
    assert ext.known
    assert len(ext.boxes) == 3
    lo, hi = bounds(ext)
    np.testing.assert_allclose(lo, [-20, -20, 0], atol=1e-9)
    np.testing.assert_allclose(hi, [20, 20, 22], atol=1e-9)


def test_nested_assembly_places_sub_assembly_parts():
    outer = Assembly()
    outer.add_component(block(4.0, 4.0))
    outer.add_component(OpenTopBoxAssembly(), at=(100.0, 0.0, 0.0))
    ext = estimate_part_extents(outer)
    assert ext.known
    assert len(ext.boxes) == 4
    lo, hi = bounds(ext)
    np.testing.assert_allclose(lo, [-2, -20, 0], atol=1e-9)
    np.testing.assert_allclose(hi, [120, 20, 22], atol=1e-9)


def test_assembly_reports_unknown_parts_by_path():
    asm = Assembly()
    asm.add_component(block())
    asm.add_component(Part(), at=(30.0, 0.0, 0.0))  # no solid operation
    ext = estimate_part_extents(asm)
    assert not ext.known
    assert any("no solid operation" in reason for reason in ext.unknown)
    assert len(ext.boxes) == 1


def test_empty_assembly_is_unknown():
    assert not estimate_part_extents(Assembly()).known


def test_assembly_of_declared_parts_is_explicit():
    asm = Assembly()
    asm.add_component(set_part_extents(Part(), ((0, 0, 0), (1, 1, 1))))
    assert estimate_part_extents(asm).source == "explicit"


@pytest.mark.parametrize("bad", [None, 42, "part", object()])
def test_wrong_type_raises_type_error(bad):
    with pytest.raises(TypeError, match="Part or an Assembly"):
        estimate_part_extents(bad)
