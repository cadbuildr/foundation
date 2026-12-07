"""Marker of the 2D shapes that register with their sketch.

A shape built on a sketch (``Circle(sketch, …)``) adds itself to
``sketch.elements``; passing a ``Plane`` where the ``Sketch`` goes raises a
``TypeError`` naming the fix. Both are done by the Rust core when the node is
initialized; the class stays in the bases so ``isinstance`` checks keep working.
"""

from __future__ import annotations


class SketchElementMixin:
    """Base of every member of ``Shape2D`` (marker)."""

    __slots__ = ()
