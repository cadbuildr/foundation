"""Differential cases for the `ops` extern group: prints one JSON object
{case: result}. Run with and without the Rust build; outputs must match."""

import json
import math
import sys

import numpy as np

from cadbuildr.foundation import (
    Assembly,
    Circle,
    EdgeFinder,
    Extrusion,
    FaceFinder,
    Helix3D,
    Line,
    Part,
    Point,
    Point3D,
    Rectangle,
    Sketch,
)
from cadbuildr.foundation.gen.models import (
    ExtrudeEndCondition,
    FilletRadiusPoint,
    Hole,
    TappedHole,
)
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation import _core

OPS = """add_operation_method add_operations_method translate_method rotate_method
translate_x_method translate_y_method translate_z_method get_parallel_plane_method
get_angle_plane_from_axis_method extrusion_start_face_plane extrusion_end_face_plane
get_origin_planes_method get_plane_x_axis get_plane_y_axis get_plane_z_axis
part_extrude_method part_cut_extrude_method part_fillet_method part_fillet_edges_method
part_chamfer_method part_chamfer_edges_method part_chamfer_vertices_method
part_shell_method part_revolve_method part_linear_pattern_method
part_polar_pattern_method part_curve_pattern_method part_delete_bodies_method
part_keep_bodies_method""".split()

out = {}


def case(fn):
    try:
        out[fn.__name__] = fn()
    except Exception as e:  # errors must match too
        out[fn.__name__] = {"error": type(e).__name__, "msg": str(e)}
    return fn


def frame(f):
    return {"pos": list(f.position), "quat": list(f.quaternion), "name": f.name.value}


def block(n=0):
    p = Part()
    s = Sketch(p.xy())
    ext = p.extrude(Rectangle.from_center_and_sides(Point(s, 0, 0), 40 + n, 30), 20)
    return p, s, ext


# ---------------------------------------------------------------- add_operation(s)


@case
def add_operation_plain():
    p = Part()
    s = Sketch(p.xy())
    e = Extrusion(Circle(Point(s, 0, 0), 5), 10)
    r = p.add_operation(e)
    return {"ret": r, "last_is": p.operations[-1] is e, "dag": show_dag(p)}


@case
def add_operation_expands_hole():
    p, s, _ = block()
    h = Hole(Point(s, 3, 4), 2, 5)
    r = p.add_operation(h)
    return {"ret": r, "type": type(p.operations[-1]).__name__, "dag": show_dag(p)}


@case
def add_operation_expands_twice():
    p, s, _ = block()
    r = p.add_operation(TappedHole(Point(s, 1, 2), 6, 8))
    return {"ret": r, "type": type(p.operations[-1]).__name__, "dag": show_dag(p)}


@case
def add_operations_list_and_tuple():
    p = Part()
    s = Sketch(p.xy())
    a = Extrusion(Circle(Point(s, 0, 0), 5), 10)
    b = Hole(Point(s, 1, 1), 1, 3)
    r1 = p.add_operations([a, b])
    c = Extrusion(Circle(Point(s, 9, 0), 2), 4, cut=True)
    r2 = p.add_operations((c,))
    r3 = p.add_operations([])
    return {"ret": [r1, r2, r3], "n": len(p.operations), "dag": show_dag(p)}


@case
def add_operations_generator():
    p = Part()
    s = Sketch(p.xy())
    r = p.add_operations(Extrusion(Circle(Point(s, i, 0), 1), 2) for i in range(3))
    return {"ret": r, "dag": show_dag(p)}


@case
def add_operation_none_operations():
    p, s, _ = block()
    p.operations = None
    return p.add_operation(Extrusion(Circle(Point(s, 0, 0), 5), 10))


# ---------------------------------------------------------------- translate / rotate


@case
def translate_part_variants():
    p, _, _ = block()
    rs = [
        p.translate([1, 2, 3]),
        p.translate((0.5, -1.25, 1e-3)),
        p.translate([True, 0, 2.5]),
        p.translate_x(3),
        p.translate_y(-0.1),
        p.translate_z(7.25),
        p.translate(np.array([1.0, 2.0, 3.0])),
        p.translate_x(np.float64(0.3)),
    ]
    return {"ret": rs, "frame": frame(p.frame), "dag": show_dag(p)}


@case
def translate_bad_len():
    p, _, _ = block()
    return p.translate([1, 2])


@case
def translate_str():
    p, _, _ = block()
    return p.translate(["1.5", 0, 0])


@case
def rotate_variants():
    p, _, _ = block()
    rs = [
        p.rotate(math.pi / 3),
        p.rotate(0.7, [1, 0, 0]),
        p.rotate(1, (0, 1, 1)),
        p.rotate([1, 1, 1], 0.25),  # legacy rotate(axis, angle)
        p.rotate(2.0, [0, 0, 0]),
        p.rotate(True, [3, 4, 12]),
        p.rotate(-1.1, [0.3, -0.2, 0.9]),
    ]
    return {"ret": rs, "frame": frame(p.frame), "dag": show_dag(p)}


@case
def rotate_numpy_axis():
    p, _, _ = block()
    r = p.rotate(0.5, np.array([0.0, 1.0, 0.0]))
    return {"ret": r, "frame": frame(p.frame)}


@case
def rotate_bad_axis():
    p, _, _ = block()
    return p.rotate(0.5, [0, 1])


@case
def rotate_frame_int_quaternion():
    p, _, _ = block()
    p.frame.quaternion = [1, 0, 0, 0]
    p.frame.position = [1, 2, 3]
    p.rotate(0.3, [0, 0, 1])
    p.translate([0.1, 0.2, 0.3])
    return frame(p.frame)


@case
def assembly_translate_rotate():
    a = Assembly()
    p1, _, _ = block(1)
    p2, _, _ = block(2)
    p2.translate([10, 0, 0])
    a.add_component(p1)
    a.add_component(p2)
    rs = [
        a.translate([0, 5, 0]),
        a.rotate(0.4, [0, 1, 0]),
        a.translate_z(2),
        a.translate_x(-1),
        a.translate_y(1),
    ]
    return {"ret": rs, "frame": frame(a.frame), "dag": show_dag(a)}


@case
def nested_assembly_translate():
    outer = Assembly()
    inner = Assembly()
    p, _, _ = block()
    inner.add_component(p)
    inner.rotate(math.pi / 2, [1, 0, 0])
    inner.translate([1, 1, 1])
    outer.add_component(inner)
    outer.translate_x(5)
    return {"frame": frame(outer.frame), "dag": show_dag(outer)}


# ---------------------------------------------------------------- planes


@case
def parallel_planes():
    p = Part()
    res = []
    for base in [p.xy(), p.xz(), p.yz(), p.zy()]:
        a = base.get_parallel_plane(5)
        b = base.get_parallel_plane(-2.5, name="off")
        c = a.get_parallel_plane(True, name="nested")
        res.append(
            [
                frame(x.frame)
                | {"plane": x.name.value, "top_is": x.frame.top_frame is y.frame}
                for x, y in [(a, base), (b, base), (c, a)]
            ]
        )
    s = Sketch(p.xy().get_parallel_plane(3))
    p.extrude(Circle(Point(s, 0, 0), 1), 2)
    return {"res": res, "dag": show_dag(p)}


@case
def parallel_plane_numpy():
    p = Part()
    a = p.xy().get_parallel_plane(np.int64(4), name="np")
    return frame(a.frame)


@case
def parallel_plane_name_none():
    p = Part()
    return frame(p.xy().get_parallel_plane(1, name=None).frame)


@case
def angle_planes():
    p = Part()
    res = []
    for base in [p.xy(), p.xz(), p.zx()]:
        for axis, angle, name in [
            ([1, 0, 0], math.pi / 4, "rotated"),
            ((0, 1, 0), 0.3, "r2"),
            ([0, 0, 2], 1, "r3"),
            ([0, 0, 0], 1.0, "zero"),
            ([1, 1, 0, 9], -0.5, "long"),
        ]:
            q = base.get_angle_plane_from_axis(axis, angle, name=name)
            res.append(frame(q.frame) | {"plane": q.name.value})
    q = p.xy().get_angle_plane_from_axis([0, 1, 0], 0.5)
    s = Sketch(q)
    p.extrude(Circle(Point(s, 0, 0), 1), 2)
    return {"res": res, "dag": show_dag(p)}


@case
def angle_plane_bad_axis():
    return frame(Part().xy().get_angle_plane_from_axis([1, 0], 0.5).frame)


@case
def plane_axes():
    p = Part()
    p.rotate(0.3, [1, 2, 3])
    planes = [p.xy(), p.yx(), p.xz(), p.zx(), p.yz(), p.zy()]
    planes.append(planes[2].get_parallel_plane(4))
    planes.append(planes[3].get_angle_plane_from_axis([1, 0, 0], 0.7))
    planes.append(planes[-1].get_angle_plane_from_axis([0, 1, 1], -1.3))
    planes.append(
        planes[-1].get_parallel_plane(2).get_angle_plane_from_axis([1, 1, 1], 2.0)
    )
    return [[pl.get_x_axis(), pl.get_y_axis(), pl.get_z_axis()] for pl in planes]


@case
def plane_axes_int_quaternion():
    p = Part()
    p.frame.quaternion = [0, 1, 0, 0]
    pl = p.xz()
    return [pl.get_x_axis(), pl.get_y_axis(), pl.get_z_axis()]


@case
def origin_planes():
    p = Part()
    a = p.get_origin_planes()
    b = p.get_origin_planes()
    return {
        "names": [x.name.value for x in a],
        "same": [x is y for x, y in zip(a, b)],
        "n": len(p.planes),
        "dag": show_dag(p),
    }


@case
def extrusion_face_planes():
    p = Part()
    s = Sketch(p.xy())
    sq = Rectangle.from_center_and_sides(Point(s, 0, 0), 10, 10)
    res = []
    for kw in [
        {},
        {"end_condition": ExtrudeEndCondition.SYMMETRIC},
        {"end_condition": "BLIND"},
    ]:
        e = Extrusion(sq, 12, **kw)
        e2 = Extrusion(sq, 7, 2)
        for x in (e, e2):
            ep, sp = x.end_face_plane(), x.start_face_plane()
            res.append(
                [
                    frame(ep.frame) | {"n": ep.name.value},
                    frame(sp.frame) | {"n": sp.name.value},
                ]
            )
    e = p.extrude(sq, 5)
    s2 = Sketch(e.end_face_plane())
    p.extrude(Circle(Point(s2, 0, 0), 2), 3)
    s3 = Sketch(e.start_face_plane())
    p.cut_extrude(Circle(Point(s3, 0, 0), 1), 3)
    return {"res": res, "dag": show_dag(p)}


@case
def extrusion_face_plane_through_all():
    p = Part()
    s = Sketch(p.xy())
    e = Extrusion(
        Circle(Point(s, 0, 0), 2), 5, end_condition=ExtrudeEndCondition.THROUGH_ALL
    )
    return frame(e.end_face_plane().frame)


@case
def extrusion_face_plane_str_condition():
    p = Part()
    s = Sketch(p.xy())
    e = Extrusion(Circle(Point(s, 0, 0), 2), 5)
    e.end_condition = "symmetric"
    return frame(e.end_face_plane().frame)


# ---------------------------------------------------------------- part shortcuts


@case
def extrude_variants():
    p = Part()
    s = Sketch(p.xy())
    a = p.extrude(Circle(Point(s, 0, 0), 5), 10)
    b = p.extrude(
        [Circle(Point(s, 20, 0), 2), Circle(Point(s, -20, 0), 2)], 3, cut=True
    )
    c = p.extrude(
        Rectangle.from_center_and_sides(Point(s, 0, 20), 4, 4),
        6,
        end_condition=ExtrudeEndCondition.SYMMETRIC,
    )
    d = p.cut_extrude(Circle(Point(s, 0, 0), 1), 4)
    e = p.cut_extrude(Circle(Point(s, 0, 5), 1), 4, end_condition="THROUGH_ALL")
    ops = [a, b, c, d, e]
    return {"is": [x is y for x, y in zip(ops, p.operations)], "dag": show_dag(p)}


@case
def extrude_bad_depth():
    p = Part()
    s = Sketch(p.xy())
    return p.extrude(Circle(Point(s, 0, 0), 5), "deep")


@case
def revolve_variants():
    p = Part()
    s = Sketch(p.xz())
    axis = Line(Point(s, 0, 0), Point(s, 0, 1))
    a = p.revolve(Circle(Point(s, 10, 0), 2), axis)
    b = p.revolve(Circle(Point(s, 20, 0), 2), axis, angle=90)
    c = p.revolve(Circle(Point(s, 30, 0), 2), axis, angle=360.0000000001, cut=True)
    d = p.revolve(Circle(Point(s, 40, 0), 2), a.axis, angle=180)
    return {
        "angles": [x.angle and x.angle.value for x in (a, b, c, d)],
        "is": p.operations[-1] is d,
        "dag": show_dag(p),
    }


@case
def fillet_variants():
    p, s, ext = block()
    a = p.fillet(ext, 1.0)
    b = p.fillet(
        ext,
        2,
        edges=(
            EdgeFinder.parallel_to_z() if hasattr(EdgeFinder, "parallel_to_z") else None
        ),
        radius_end=3.0,
    )
    c = p.fillet(
        ext,
        1.5,
        radius_points=[
            (0.25, 2.0),
            [0.5, 1],
            FilletRadiusPoint(position=0.75, radius=0.5),
        ],
    )
    d = p.fillet_edges(0.5)
    e = p.fillet_edges(1.0, radius_end=2.0, radius_points=[(0.25, 3.0), (0.75, 1.5)])
    f = p.fillet_edges(1.0, radius_points=[])
    return {
        "is": [x is y for x, y in zip([a, b, c, d, e, f], p.operations[1:])],
        "dag": show_dag(p),
    }


@case
def fillet_bad_points():
    p, s, ext = block()
    return p.fillet(ext, 1.0, radius_points=[(1.5, 2.0)])


@case
def fillet_edges_empty_part():
    return Part().fillet_edges(1.0)


@case
def chamfer_variants():
    p, s, ext = block()
    a = p.chamfer(ext, 1.0)
    b = p.chamfer_edges(0.5)
    c = p.chamfer_vertices(3.0)
    d = p.chamfer_vertices(2, at=[(20, 15, 20), Point3D(-20, -15, 0), [1.5, True, 0]])
    return {
        "is": [x is y for x, y in zip([a, b, c, d], p.operations[1:])],
        "dag": show_dag(p),
    }


@case
def chamfer_vertices_errors():
    res = []
    for args in [(0.0,), (-1,), (1.0, [])]:
        p, _, _ = block()
        try:
            p.chamfer_vertices(*args)
            res.append("ok")
        except Exception as e:
            res.append([type(e).__name__, str(e)])
    try:
        Part().chamfer_vertices(1.0)
    except Exception as e:
        res.append([type(e).__name__, str(e)])
    try:
        Part().chamfer_edges(1.0)
    except Exception as e:
        res.append([type(e).__name__, str(e)])
    return res


@case
def shell_variants():
    p, s, ext = block()
    a = p.shell(ext, 1.0)
    p2, s2, ext2 = block(3)
    b = p2.shell(
        ext2, 2, faces=FaceFinder.top() if hasattr(FaceFinder, "top") else None
    )
    return {
        "is": [a is p.operations[-1], b is p2.operations[-1]],
        "dag": [show_dag(p), show_dag(p2)],
    }


@case
def patterns():
    p, s, ext = block()
    hole = Extrusion(Circle(Point(s, 5, 5), 1), 20, cut=True)
    p.add_operation(hole)
    a = p.linear_pattern(hole, [1, 0, 0], 3, 4.0)
    b = p.linear_pattern(
        hole, (0, 1, 0), 2, 3, direction2=[1, 0, 0], count2=3, spacing2=2.5
    )
    c = p.linear_pattern(None, Point3D(0, 0, 1), 2, 25)
    d = p.polar_pattern(hole, 6)
    e = p.polar_pattern(hole, 4, angle=180, axis=(0, 1, 0))
    f = p.polar_pattern(None, 3, axis=Point3D(1, 0, 0))
    helix = Helix3D(40, 40, 20, Point3D(0, 0, 0), Point3D(0, 0, 1))
    g = p.curve_pattern(hole, helix, 5, align_to_path=True)
    h = p.curve_pattern(None, helix, 2)
    ops = [a, b, c, d, e, f, g, h]
    return {"is": [x is y for x, y in zip(ops, p.operations[2:])], "dag": show_dag(p)}


@case
def pattern_errors():
    res = []
    for fn in [
        lambda p: p.linear_pattern(None, [1, 0, 0], 2, 1),
        lambda p: p.polar_pattern(None, 2),
        lambda p: p.curve_pattern(
            None, Helix3D(1, 1, 1, Point3D(0, 0, 0), Point3D(0, 0, 1)), 2
        ),
    ]:
        try:
            fn(Part())
            res.append("ok")
        except Exception as e:
            res.append([type(e).__name__, str(e)])
    p, s, ext = block()
    try:
        p.linear_pattern(ext, [1, 0, 0], 2, 1, count2=2)
    except Exception as e:
        res.append([type(e).__name__, str(e)])
    try:
        p.linear_pattern(ext, [1, 0], 2, 1)
    except Exception as e:
        res.append([type(e).__name__, str(e)])
    return res


@case
def bodies():
    p, s, ext = block()
    b2 = p.extrude(Circle(Point(s, 50, 0), 3), 5)
    b3 = p.extrude(Circle(Point(s, -50, 0), 3), 5)
    a = p.delete_bodies(b2)
    b = p.keep_bodies([ext, b3])
    c = p.keep_bodies((ext,))
    res = {
        "is": [a is p.operations[-3], b is p.operations[-2], c is p.operations[-1]],
        "dag": show_dag(p),
    }
    for fn in [lambda: Part().delete_bodies(ext), lambda: p.keep_bodies([])]:
        try:
            fn()
        except Exception as e:
            res.setdefault("errors", []).append([type(e).__name__, str(e)])
    return res


@case
def subclass_part():
    class Bracket(Part):
        def __init__(self, w=10):
            super().__init__()
            s = Sketch(self.xy())
            self.base = self.extrude(
                Rectangle.from_center_and_sides(Point(s, 0, 0), w, 5), 3
            )
            self.fillet_edges(0.5)
            self.add_operation(Hole(Point(s, 1, 1), 0.5, 3))
            self.translate([1, 2, 3])
            self.rotate(0.2)

    b = Bracket(12)
    return {"is": b.base is b.operations[0], "dag": show_dag(b)}


# ---------------------------------------------------------------- source capture on

from cadbuildr.foundation import source_capture  # noqa: E402


def _captured():
    p = Part()
    s = Sketch(p.xy())
    ext = p.extrude(Rectangle.from_center_and_sides(Point(s, 0, 0), 40, 30), 20)
    up = ext.end_face_plane()
    s2 = Sketch(up)
    boss = p.extrude(Circle(Point(s2, 0, 0), 4), 5)
    p.fillet_edges(0.5, radius_points=[(0.5, 1.0)])
    p.chamfer(boss, 0.2)
    p.chamfer_vertices(1.0, at=[(20, 15, 20)])
    p.linear_pattern(boss, [1, 0, 0], 2, 10)
    p.polar_pattern(None, 3)
    p.add_operation(Hole(Point(s, 3, 3), 1, 4))
    q = p.xz().get_parallel_plane(3, name="side")
    r = q.get_angle_plane_from_axis([1, 0, 0], 0.3)
    p.extrude(Circle(Point(Sketch(r), 0, 0), 1), 2)
    p.translate([1, 2, 3])
    p.rotate(0.1)
    return show_dag(p, with_source=True)


@case
def capture_on():
    with source_capture.capturing():
        return _captured()


@case
def capture_on_plane_first():
    """Capture on, plane methods before any Part method (fresh guess state)."""
    with source_capture.capturing():
        p = Part()
        q = p.xy().get_parallel_plane(3, name="first")
        p.extrude(Circle(Point(Sketch(q), 0, 0), 1), 2)
        return show_dag(p, with_source=True)


@case
def capture_off_after():
    return _captured()


print(json.dumps(out, sort_keys=True, default=repr))
calls = _core.native.extern_calls()
print(json.dumps({k: calls.get(k, (0, 0)) for k in OPS}), file=sys.stderr)
