"""Several outlines drawn with one sketch pencil: each close ends its outline."""

import math

import pytest

from cadbuildr.foundation import Extrusion, Part, Sketch


def _sketch():
    return Sketch(Part().xy())


def _square(pencil, x, y, size):
    pencil.move_to(x, y)
    pencil.line(size, 0)
    pencil.line(0, size)
    pencil.line(-size, 0)
    return pencil.close()


def _corners(shape):
    return [(p.p1.x.value, p.p1.y.value) for p in shape.primitives]


def _area(shape):
    """Shoelace area; the lines must form one closed loop."""
    lines = shape.primitives
    for a, b in zip(lines, lines[1:] + lines[:1]):
        assert (a.p2.x.value, a.p2.y.value) == pytest.approx(
            (b.p1.x.value, b.p1.y.value)
        )
    pts = _corners(shape)
    return (
        abs(
            sum(x1 * y2 - x2 * y1 for (x1, y1), (x2, y2) in zip(pts, pts[1:] + pts[:1]))
        )
        / 2
    )


def test_plate_with_one_hole():
    pencil = _sketch().pencil
    outer = _square(pencil, -20, -20, 40)
    inner = _square(pencil, -5, -5, 10)

    assert [len(s.primitives) for s in (outer, inner)] == [4, 4]
    assert (_area(outer) - _area(inner)) * 3 == pytest.approx(4500)
    assert Extrusion([outer, inner], 3).shape == [outer, inner]


def test_plate_with_many_holes():
    pencil = _sketch().pencil
    outer = _square(pencil, 0, 0, 200)
    holes = [
        _square(pencil, 2 + 12 * (i % 16), 2 + 12 * (i // 16), 5) for i in range(128)
    ]

    assert len(outer.primitives) == 4
    assert all(len(h.primitives) == 4 for h in holes)
    assert all(_area(h) == pytest.approx(25) for h in holes)
    assert _corners(holes[17])[0] == (14, 14)


def test_absolute_move_after_close():
    pencil = _sketch().pencil
    _square(pencil, 0, 0, 40)
    pencil.move_to(10, 10)
    pencil.line_to(20, 10)
    pencil.line_to(20, 20)
    assert _corners(pencil.close()) == [(10, 10), (20, 10), (20, 20)]


def test_relative_move_after_close_starts_from_the_last_drawn_point():
    pencil = _sketch().pencil
    _square(pencil, 0, 0, 40)  # the last drawn point is (0, 40)
    pencil.move(10, -10)
    pencil.line(5, 0)
    pencil.line(0, -5)
    assert _corners(pencil.close()) == [(10, 30), (15, 30), (15, 25)]


def test_line_right_after_close_starts_a_new_outline():
    pencil = _sketch().pencil
    _square(pencil, 0, 0, 40)
    pencil.line(-10, 0)
    pencil.line(0, -10)
    assert _corners(pencil.close()) == [(0, 40), (-10, 40), (-10, 30)]


def test_mirrored_outline_then_second_outline():
    pencil = _sketch().pencil
    pencil.move_to(0, 0)
    pencil.line_to(10, 0)
    pencil.line_to(10, 20)
    pencil.line_to(0, 20)
    mirrored = pencil.close_with_mirror()
    second = _square(pencil, 2, 2, 4)

    assert len(mirrored.primitives) == 6
    assert _corners(second) == [(2, 2), (6, 2), (6, 6), (2, 6)]


def test_polygon_then_second_outline():
    pencil = _sketch().pencil
    pencil.move_to(0, 0)
    pencil.line_to(10, 0)
    pencil.line_to(0, 10)
    polygon = pencil.get_closed_polygon()
    second = _square(pencil, 1, 1, 2)

    assert len(polygon.lines) == 3
    assert len(second.primitives) == 4


def test_arc_outline_after_close():
    pencil = _sketch().pencil
    _square(pencil, 0, 0, 40)
    pencil.move_to(10, 10)
    pencil.arc(10, 0, 5)
    assert len(pencil.close().primitives) == 2


@pytest.mark.parametrize(
    "close", ["close", "get_closed_shape", "get_closed_polygon", "close_with_mirror"]
)
def test_closing_twice_returns_the_same_outline(close):
    """Libraries call close() and then read get_closed_shape()."""
    pencil = _sketch().pencil
    pencil.move_to(1, 1)
    pencil.line(10, 0)
    pencil.line(0, 10)
    getattr(pencil, close)()
    points, primitives = pencil.points, pencil.primitives

    assert _corners(pencil.get_closed_shape()) == [(1, 1), (11, 1), (11, 11)]

    # The lists stay readable, and a new outline does not change them.
    _square(pencil, 0, 0, 5)
    assert (len(points), len(primitives)) == (3, 2)


@pytest.mark.parametrize("draw", ["tangent_arc", "rounded_corner_then_line"])
def test_segment_needing_a_previous_one_does_not_reach_into_the_closed_outline(draw):
    pencil = _sketch().pencil
    _square(pencil, 0, 0, 40)
    args = (5, 5) if draw == "tangent_arc" else (5, 5, 1)
    with pytest.raises(ValueError, match="No previous"):
        getattr(pencil, draw)(*args)


def test_reset_after_close_returns_to_the_origin():
    pencil = _sketch().pencil
    _square(pencil, 3, 3, 40)
    pencil.reset()
    pencil.line(4, 0)
    pencil.line(0, 4)
    assert _corners(pencil.close()) == [(0, 0), (4, 0), (4, 4)]


def test_open_outline_keeps_every_segment_across_a_move():
    pencil = _sketch().pencil
    pencil.line(10, 0)
    pencil.move_to(10, 0)
    pencil.line(0, 10)
    assert math.isclose(_area(pencil.close()), 50)
