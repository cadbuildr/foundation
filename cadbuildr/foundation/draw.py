"""Draw class (pencil API) for easier sketch drawing - copied from old foundation."""

import math
from typing import TYPE_CHECKING, List

if TYPE_CHECKING:
    from .gen.models import (
        Sketch,
        Point,
        Line,
        Arc,
        Spline,
        Polygon,
        CustomClosedShape,
    )

from .gen.models import (
    Point,
    Line,
    Arc,
    Spline,
    Polygon,
    CustomClosedShape,
    TangentArc,
)


class Draw:
    """Small utils to make it easier to draw points and lines in a sketch."""

    def __init__(self, sketch: "Sketch"):
        self.sketch = sketch
        self.x = 0.0
        self.y = 0.0
        self.point_added = False
        self.point_idx = 0
        self.points: List[Point] = []
        self.primitives: List[Line | Arc | Spline] = []
        self._closed = False

    def reset(self) -> None:
        self.x = 0.0
        self.y = 0.0
        self.point_added = False
        self.point_idx = 0
        self.points = []
        self.primitives = []
        self._closed = False

    def _start_segment(self) -> None:
        """Make sure the segment about to be drawn has a start point.

        The first segment after a close starts a new outline at the current
        position. The closed outline is kept until then, so closing twice
        returns the same shape.
        """
        if self._closed:
            # New lists: the caller may still hold the closed outline's.
            self.points = []
            self.primitives = []
            self.point_added = False
            self._closed = False
        if not self.point_added:
            self.add_point()

    def move_to(self, x: float, y: float) -> None:
        """Move to absolute position"""
        self.x = x
        self.y = y
        self.point_added = False

    def move(self, dx: float, dy: float) -> None:
        """Relative move"""
        self.x += dx
        self.y += dy
        self.point_added = False

    def add_point(self) -> None:
        if self.x == 0.0 and self.y == 0.0:
            point = self.sketch.origin
        else:
            point = Point(self.sketch, self.x, self.y)
        self.points.append(point)
        self.point_idx = len(self.points) - 1

    @staticmethod
    def _points_are_close(p1: Point, p2: Point, tol: float = 1e-6) -> bool:
        """Return True if two points are effectively the same."""
        dx = p1.x.value - p2.x.value
        dy = p1.y.value - p2.y.value
        return abs(dx) <= tol and abs(dy) <= tol

    def line_to(self, x: float, y: float) -> None:
        """Draw a line to absolute position (x, y)."""
        self._start_segment()
        self.x = x
        self.y = y
        self.add_point()
        self.point_added = True
        self.primitives.append(Line(self.points[-2], self.points[-1]))
        return

    def line(self, dx: float, dy: float) -> None:
        """Draw a line with relative move (dx, dy)."""
        self._start_segment()
        self.x += dx
        self.y += dy
        self.add_point()
        self.point_added = True
        self.primitives.append(Line(self.points[-2], self.points[-1]))
        return

    def arc_to(self, x: float, y: float, radius: float) -> None:
        """Draw arc to absolute position (x, y) with given radius"""
        self._start_segment()
        self.x = x
        self.y = y
        self.add_point()
        self.point_added = True
        # Use Arc.from_two_points_and_radius static method
        from .gen.models import Arc, FloatParameter

        arc = Arc.from_two_points_and_radius(
            self.points[-2], self.points[-1], FloatParameter(value=radius)
        )
        if arc is None:
            raise ValueError("Failed to create arc from radius")
        self.primitives.append(arc)
        return

    def arc(self, dx: float, dy: float, radius: float) -> None:
        """Draw arc with relative movement (dx, dy) and given radius"""
        self._start_segment()
        self.x += dx
        self.y += dy
        self.add_point()
        self.point_added = True
        # Use Arc.from_two_points_and_radius static method
        from .gen.models import Arc, FloatParameter

        arc = Arc.from_two_points_and_radius(
            self.points[-2], self.points[-1], FloatParameter(value=radius)
        )
        if arc is None:
            raise ValueError("Failed to create arc from radius")
        self.primitives.append(arc)
        return

    def back_one_point(self) -> None:
        self.point_idx -= 1
        if self.point_idx < 0:
            self.point_idx = 0

    def get_closed_polygon(self) -> Polygon:
        """Get a closed polygon from the drawn lines."""
        lines: List[Line] = []

        # Check that all the primitives are lines and filter them into a new list
        for primitive in self.primitives:
            if not isinstance(primitive, Line):
                raise ValueError("All primitives must be lines for get_closed_polygon")
            lines.append(primitive)

        if len(self.points) > 0 and not self._points_are_close(
            self.points[0], self.points[-1]
        ):
            lines.append(Line(self.points[-1], self.points[0]))
        polygon = Polygon(lines)
        self._closed = True
        return polygon

    def get_closed_shape(self) -> CustomClosedShape:
        """Return a closed shape using the primitives and closes it with a line if needed."""
        primitives = list(self.primitives)
        if len(self.points) > 0 and not self._points_are_close(
            self.points[0], self.points[-1]
        ):
            primitives.append(Line(self.points[-1], self.points[0]))
        shape = CustomClosedShape(primitives)
        self._closed = True
        return shape

    def close(self) -> CustomClosedShape:
        """Close the current outline and return a CustomClosedShape.

        The next segment drawn starts a new outline, so one sketch can hold a
        plate and its holes.
        """
        return self.get_closed_shape()

    def close_with_mirror(self) -> CustomClosedShape:
        """Mirror the primitives to close the shape symmetrically based on axis from first to last point."""
        if len(self.points) < 2:
            raise ValueError("At least two points are required to perform mirroring.")

        # Determine the axis of symmetry
        start_point = self.points[0]
        end_point = self.points[-1]

        mirrored_primitives: List[Line | Arc | Spline] = []

        for primitive in self.primitives:
            if hasattr(primitive, "mirror"):
                mirrored_primitives.append(primitive.mirror(start_point, end_point))
            else:
                # Fallback for primitives without mirror method
                mirrored_primitives.append(primitive)

        all_primitives = self.primitives + mirrored_primitives[::-1]

        shape = CustomClosedShape(all_primitives)
        self._closed = True
        return shape

    def tangent_arc(self, dx: float, dy: float) -> None:
        """Draw an arc tangentially to the last primitive, relative move."""
        self.tangent_arc_to(self.x + dx, self.y + dy)

    def tangent_arc_to(self, x: float, y: float) -> None:
        """Draw an arc tangentially to the last primitive, ending at (x, y)."""
        self._start_segment()

        if len(self.primitives) == 0:
            raise ValueError("No previous primitive to draw tangent arc from")

        p1 = self.points[-1]
        p2 = Point(self.sketch, x, y)

        if p1.x.value == p2.x.value and p1.y.value == p2.y.value:
            raise ValueError("Destination point is the same as previous one")

        # Get tangent from last primitive
        last_prim = self.primitives[-1]
        if not hasattr(last_prim, "tangent"):
            raise ValueError("Last primitive does not have a tangent method")

        tangent_vector = last_prim.tangent()
        if tangent_vector is None:
            raise ValueError("Failed to compute tangent for last primitive")
        tx, ty = (float(v) for v in tangent_vector)
        if abs(tx * (p2.y.value - p1.y.value) - ty * (p2.x.value - p1.x.value)) < 1e-12:
            raise ValueError("Cannot determine the center of the arc")

        # TangentArc picks the sweep from the tangent, so arcs over 180° go
        # the long way round instead of collapsing to the short complement.
        arc = TangentArc(p1=p1, p3=p2, tangent=Point(self.sketch, tx, ty)).expand()

        self._update_state_after_arc(p2, arc)

    def _update_state_after_arc(self, end_point: Point, arc: Arc):
        """Update the state after creating an arc."""
        self.x = end_point.x.value
        self.y = end_point.y.value
        self.points.append(end_point)
        self.primitives.append(arc)
        self.point_added = True

    def rounded_corner_then_line(self, dx: float, dy: float, radius: float) -> None:
        """Draw a rounded corner followed by a line, relative move."""
        self.rounded_corner_then_line_to(self.x + dx, self.y + dy, radius)

    def rounded_corner_then_line_to(self, x: float, y: float, radius: float) -> None:
        """Draw a rounded corner followed by a line, ending at (x, y)."""
        self._start_segment()
        if len(self.primitives) == 0:
            raise ValueError("No previous line to round the corner of")

        last_primitive = self.primitives[-1]
        if not isinstance(last_primitive, Line):
            raise NotImplementedError("Rounded corners are only implemented for lines")

        # Shorten the last line by radius
        new_p2 = self._shorten_last_line(radius)
        self.primitives[-1] = Line(last_primitive.p1, new_p2)
        self.points[-1] = new_p2

        # Calculate where the arc should end
        arc_end_point = self._calculate_arc_end_point(x, y, radius)

        # Draw tangent arc from shortened line to arc_end_point
        self.x = new_p2.x.value
        self.y = new_p2.y.value
        self.tangent_arc_to(arc_end_point.x.value, arc_end_point.y.value)

        # If arc doesn't reach final point, draw line to it
        if abs(self.x - x) > 1e-6 or abs(self.y - y) > 1e-6:
            self.line_to(x, y)

    def _shorten_last_line(self, radius: float) -> Point:
        """Shorten the last line primitive by the given radius."""
        last_primitive = self.primitives[-1]
        p1 = last_primitive.p1
        p2 = last_primitive.p2

        line_dx = p2.x.value - p1.x.value
        line_dy = p2.y.value - p1.y.value
        line_length = math.sqrt(line_dx**2 + line_dy**2)

        if line_length < radius:
            raise ValueError(
                "The radius is too large compared to the length of the previous line segment"
            )

        shorten_factor = (line_length - radius) / line_length
        new_x = p1.x.value + line_dx * shorten_factor
        new_y = p1.y.value + line_dy * shorten_factor
        new_p2 = Point(self.sketch, new_x, new_y)

        return new_p2

    def _calculate_arc_end_point(self, x: float, y: float, radius: float) -> Point:
        """Calculate the endpoint for the tangent arc."""
        dx = x - self.x
        dy = y - self.y
        new_line_length = math.sqrt(dx**2 + dy**2)

        if new_line_length < radius:
            raise ValueError(
                f"The radius ({radius}) is too large compared to the length of the new line segment ({new_line_length})"
            )

        unit_dx = dx / new_line_length
        unit_dy = dy / new_line_length

        arc_end_x = self.x + radius * unit_dx
        arc_end_y = self.y + radius * unit_dy

        return Point(self.sketch, arc_end_x, arc_end_y)
