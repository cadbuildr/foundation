"""Differential cases for the `shapes` extern group (rotate / translate / tangent /
from_points). Prints one JSON line {case: result}; then, on separate lines, the
extern call counts (Rust, Python) of the native cases and of the fallback cases.

    python cases_shapes.py            # baseline (Python externs)
    PYTHONPATH=<workdir>/pyover python cases_shapes.py   # Rust build
"""

import hashlib
import json
import math
import sys

import numpy as np

from cadbuildr.foundation import _core
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.gen.models import (
    Arc,
    Bezier,
    BSpline,
    Circle,
    CompactPolygon,
    CompactPolyline,
    CustomClosedShape,
    CustomOpenShape,
    Ellipse,
    EllipseArc,
    Extrusion,
    FloatParameter,
    IntParameter,
    Line,
    Part,
    Point,
    Polygon,
    Sketch,
    Spline,
)

NAMES = """point_rotate line_rotate line_tangent custom_closed_shape_rotate arc_rotate
polygon_rotate circle_translate point_translate polygon_from_points
line_get_extrusion_plane_method arc_tangent arc_translate circle_rotate
compact_polygon_from_points compact_polyline_from_points custom_closed_shape_translate
custom_open_shape_rotate custom_open_shape_translate ellipse_arc_rotate
ellipse_arc_translate ellipse_rotate ellipse_translate line_translate polygon_translate
spline_rotate spline_translate""".split()


def dump(v, memo):
    """Deterministic description: nodes by first-visit id, floats by repr."""
    if isinstance(v, _core.native.Node):
        key = id(v)
        if key in memo:
            return f"#ref{memo[key]}"
        memo[key] = len(memo)
        out = {"T": type(v).__name__, "#": memo[key]}
        for k, x in _core.native.raw_fields(v).items():
            out[k] = dump(x, memo)
        return out
    if isinstance(v, (list, tuple)):
        return [dump(x, memo) for x in v]
    if isinstance(v, bool) or v is None or isinstance(v, str):
        return v
    if isinstance(v, (float, np.floating)):
        return "f:" + repr(float(v))
    if isinstance(v, (int, np.integer)):
        return "i:" + repr(int(v))
    if isinstance(v, dict):
        return {k: dump(x, memo) for k, x in v.items()}
    return "?" + type(v).__name__


def P(s, x, y):
    return Point(sketch=s, x=FloatParameter(value=x), y=FloatParameter(value=y))


def setup():
    part = Part()
    s = Sketch(part.xy())
    return part, s


CASES = {}


def case(name):
    def deco(f):
        CASES[name] = f
        return f

    return deco


def run(name, f):
    part, s = setup()
    try:
        r = f(part, s)
        memo = {}
        out = {"result": dump(r, memo), "sketch": dump(s, memo)}
        if isinstance(r, (Circle, Ellipse, Polygon, CustomClosedShape, CompactPolygon)):
            part.add_operation(Extrusion(r, 3.0))
            dag = json.dumps(show_dag(part), sort_keys=True)
            out["dag_sha"] = hashlib.sha256(dag.encode()).hexdigest()
        return out
    except Exception as e:  # noqa: BLE001
        memo = {}
        return {"error": type(e).__name__, "msg": str(e), "sketch": dump(s, memo)}


# ---------------------------------------------------------------- Point
for i, (dx, dy) in enumerate(
    [(1, 2), (0.5, -3.25), (0, 0), (-1e-12, 1e300), (True, False), (3, 0.1)]
):
    case(f"point_translate_{i}")(
        lambda part, s, dx=dx, dy=dy: P(s, 1.5, -2.0).translate(dx, dy)
    )

for i, (ang, c) in enumerate(
    [
        (math.pi / 2, None),
        (-0.3, None),
        (0, None),
        (1, (2.0, 3.0)),
        (2 * math.pi, (-1.0, 0.5)),
        (-7.5, (1e5, -1e-5)),
        (0.123456789, (1.5, -2.0)),
    ]
):

    def f(part, s, ang=ang, c=c):
        p = P(s, 1.5, -2.0)
        return p.rotate(ang, P(s, *c)) if c else p.rotate(ang)

    case(f"point_rotate_{i}")(f)


@case("point_rotate_kw_center")
def _(part, s):
    return P(s, 3.0, 4.0).rotate(angle=0.7, center=P(s, 1.0, 1.0))


# ---------------------------------------------------------------- Line
def L(s, a, b):
    return Line(P(s, *a), P(s, *b))


for i, (dx, dy) in enumerate([(1, 2), (-0.1, 0.0), (0, 0)]):
    case(f"line_translate_{i}")(
        lambda part, s, dx=dx, dy=dy: L(s, (0, 0), (3, 4)).translate(dx, dy)
    )
for i, (ang, c) in enumerate(
    [(0.5, None), (-math.pi, (1.0, 1.0)), (0, None), (3, (-2.0, 7.0))]
):
    case(f"line_rotate_{i}")(
        lambda part, s, ang=ang, c=c: L(s, (1, 2), (3, -4)).rotate(
            ang, P(s, *c) if c else None
        )
    )
for i, (a, b) in enumerate(
    [
        ((0, 0), (3, 4)),
        ((1, 1), (1, 1)),
        ((0, 0), (0, -5)),
        ((0.1, 0.2), (0.3, 0.7)),
        ((1e-200, 0), (0, 1e-200)),
        ((-1e300, 0), (1e300, 1e300)),
    ]
):
    case(f"line_tangent_{i}")(lambda part, s, a=a, b=b: L(s, a, b).tangent())

for i, (a, b, args) in enumerate(
    [
        ((0, 0), (10, 0), ()),
        ((0, 0), (10, 0), ([0.0, 0.0, 1.0],)),
        ((1, 2), (4, 6), ([0.0, 1.0, 1.0], "side")),
        ((1, 2), (4, 6), ((0, 0, 2),)),
        ((0, 0), (3, 3), ([1, -1, 0.5],)),
        ((0, 0), (1, 0), ([1.0, 0.0, 0.0],)),
        ((0, 0), (1, 0), ([0.0, 0.0, 0.0],)),
        ((2, 2), (2, 2), ()),
        ((0, 0), (1, 0), ([0.0, 1.0],)),
        ((0, 0), (1, 0), (None,)),
        ((0, 0), (1, 0), ("abc",)),
        ((0, 0), (1, 0), (5,)),
        ((0, 0), (0.3, -0.7), ([-0.2, 0.9, -0.4], "n")),
        ((0, 0), (-1, 0), ([0.0, -1.0, 0.0],)),
        ((0, 0), (0, 1), ([0.0, 0.0, -1.0],)),
        ((0, 0), (1, 1), ([1.0, 0.0, 0.0],)),
        ((5, -3), (-2, 8), ([0.3, 0.3, -0.9],)),
        ((0, 0), (1, 0), ([True, 1, 0],)),
    ]
):
    case(f"line_extrusion_plane_{i}")(
        lambda part, s, a=a, b=b, args=args: L(s, a, b).get_extrusion_plane(*args)
    )


@case("line_extrusion_plane_kw")
def _(part, s):
    return L(s, (0, 0), (2, 1)).get_extrusion_plane(
        name="kw_plane", extrusion_direction=[0, 1, 1]
    )


# ---------------------------------------------------------------- Arc
def A(s, a, b, c):
    return Arc(P(s, *a), P(s, *b), P(s, *c))


ARCS = [
    ((1, 0), (0, 1), (-1, 0)),
    ((-1, 0), (0, 1), (1, 0)),
    ((0, 0), (1, 1), (2, 2)),
    ((0, 0), (0, 0), (0, 0)),
    ((3.3, -1.2), (4.7, 0.25), (5.1, 2.9)),
    ((100.5, 20.25), (101.0, 21.0), (102.75, 20.5)),
    ((0.001, 0.002), (0.003, 0.001), (0.004, 0.005)),
    ((1e5, 1e5), (1e5 + 1, 1e5 + 3), (1e5 + 7, 1e5 - 2)),
    ((0, 0), (1, 1e-12), (2, 0)),
    ((1e200, 0), (0, 1), (-1, 0)),
    ((1, 0), (1, 0), (2, 5)),
    ((-7, 3), (2, 9), (11, -4)),
]
for i, pts in enumerate(ARCS):
    case(f"arc_tangent_{i}")(lambda part, s, pts=pts: A(s, *pts).tangent())
for i, (dx, dy) in enumerate([(1, 1), (-2.5, 0.0)]):
    case(f"arc_translate_{i}")(
        lambda part, s, dx=dx, dy=dy: A(s, *ARCS[4]).translate(dx, dy)
    )
for i, (ang, c) in enumerate([(1.0, None), (-0.25, (1.0, -1.0))]):
    case(f"arc_rotate_{i}")(
        lambda part, s, ang=ang, c=c: A(s, *ARCS[4]).rotate(
            ang, P(s, *c) if c else None
        )
    )


@case("arc_tangent_random")
def _(part, s):
    import random

    rng = random.Random(7)
    out = []
    for _ in range(300):
        pts = [(rng.uniform(-50, 50), rng.uniform(-50, 50)) for _ in range(3)]
        if rng.random() < 0.2:
            pts[2] = (pts[0][0] * 2 - pts[1][0], pts[0][1] * 2 - pts[1][1])
        out.append([float(t) for t in A(s, *pts).tangent()])
    return out


@case("line_extrusion_plane_random")
def _(part, s):
    import random

    rng = random.Random(11)
    out = []
    for _ in range(100):
        a = (rng.uniform(-9, 9), rng.uniform(-9, 9))
        b = (rng.uniform(-9, 9), rng.uniform(-9, 9))
        d = [rng.choice([0.0, 1.0, -1.0, rng.uniform(-2, 2)]) for _ in range(3)]
        try:
            pl = L(s, a, b).get_extrusion_plane(d)
            out.append([pl.frame.position, pl.frame.quaternion])
        except ValueError as e:
            out.append(str(e))
    return out


# ---------------------------------------------------------------- Spline / Bezier / BSpline
def pts(s, n=4):
    return [P(s, float(i), float(i * i) / 3.0) for i in range(n)]


@case("spline_translate")
def _(part, s):
    return Spline(points=pts(s)).translate(2, -1.5)


@case("spline_rotate_default")
def _(part, s):
    return Spline(points=pts(s)).rotate(0.4)


@case("spline_rotate_center_tangents")
def _(part, s):
    sp = Spline(points=pts(s), start_tangent=P(s, 1.0, 0.0), end_tangent=P(s, 0.0, 1.0))
    return sp.rotate(-1.2, P(s, 5.0, 5.0))


@case("spline_rotate_empty")
def _(part, s):
    return Spline(points=[]).rotate(0.4)


@case("spline_translate_empty")
def _(part, s):
    return Spline(points=[]).translate(1, 1)


@case("bezier_translate")
def _(part, s):
    return Bezier(points=pts(s, 3)).translate(0.5, 0.25)


@case("bezier_rotate")
def _(part, s):
    return Bezier(points=pts(s, 3)).rotate(2.0)


@case("bspline_translate")
def _(part, s):
    return BSpline(points=pts(s, 5), degree=IntParameter(value=2)).translate(-3, 3)


@case("bspline_rotate")
def _(part, s):
    return BSpline(points=pts(s, 5)).rotate(0.1, P(s, -1.0, -1.0))


# ---------------------------------------------------------------- Circle / Ellipse / EllipseArc
@case("circle_translate")
def _(part, s):
    return Circle(P(s, 1.0, 2.0), FloatParameter(value=3.0)).translate(4, -5.5)


@case("circle_rotate_default")
def _(part, s):
    return Circle(P(s, 1.0, 2.0), FloatParameter(value=3.0)).rotate(math.pi / 3)


@case("circle_rotate_center")
def _(part, s):
    return Circle(P(s, 1.0, 2.0), FloatParameter(value=3.0)).rotate(-2, P(s, 10.0, 0.0))


@case("ellipse_translate")
def _(part, s):
    return Ellipse(
        P(s, 0.0, 0.0), FloatParameter(value=4.0), FloatParameter(value=2.0)
    ).translate(1, 1)


@case("ellipse_rotate")
def _(part, s):
    return Ellipse(
        P(s, 2.0, 0.0), FloatParameter(value=4.0), FloatParameter(value=2.0)
    ).rotate(0.75)


@case("ellipse_rotate_center")
def _(part, s):
    return Ellipse(
        P(s, 2.0, 0.0), FloatParameter(value=4.0), FloatParameter(value=2.0)
    ).rotate(0.75, P(s, 1.0, 1.0))


def EA(s):
    f = lambda v: FloatParameter(value=v)  # noqa: E731
    return EllipseArc(P(s, 1.0, 1.0), f(3.0), f(1.5), f(0.2), f(2.4))


@case("ellipse_arc_translate")
def _(part, s):
    return EA(s).translate(-1.25, 0.5)


@case("ellipse_arc_rotate")
def _(part, s):
    return EA(s).rotate(1.1)


@case("ellipse_arc_rotate_center")
def _(part, s):
    return EA(s).rotate(-0.6, P(s, 0.0, 3.0))


# ---------------------------------------------------------------- Polygon
SQ = [(0, 0), (10, 0), (10, 5), (0, 5)]


@case("polygon_translate")
def _(part, s):
    return Polygon.from_points(s, SQ).translate(1.5, -2)


@case("polygon_rotate_default")
def _(part, s):
    return Polygon.from_points(s, SQ).rotate(0.3)


@case("polygon_rotate_center")
def _(part, s):
    return Polygon.from_points(s, SQ).rotate(-1, P(s, 5.0, 2.5))


@case("polygon_manual_rotate")
def _(part, s):
    a, b, c = P(s, 0.0, 0.0), P(s, 4.0, 0.0), P(s, 0.0, 3.0)
    return Polygon(lines=[Line(a, b), Line(b, c), Line(c, a)]).rotate(0.9)


FROM_POINTS = {
    "tuples": lambda s: SQ,
    "closing": lambda s: [(0, 0), (4, 0), (0, 3), (0, 0)],
    "closing_eps": lambda s: [(0, 0), (4, 0), (0, 3), (1e-10, -1e-10)],
    "lists_floats": lambda s: [[0.5, 0.25], [3.75, 0.0], [2.0, 2.5], [-1.0, 1.0]],
    "bools_ints": lambda s: [(True, 0), (5, False), (2, 3)],
    "points": lambda s: [P(s, 0.0, 0.0), P(s, 2.0, 0.0), P(s, 1.0, 1.0)],
    "mixed": lambda s: [[0, 0], P(s, 2.0, 0.0), (2, 2)],
    "points_closing": lambda s: [
        P(s, 0.0, 0.0),
        P(s, 2.0, 0.0),
        P(s, 1.0, 1.0),
        P(s, 0.0, 0.0),
    ],
    "large": lambda s: [
        (math.cos(i * 0.1) * 7, math.sin(i * 0.1) * 3) for i in range(60)
    ],
    "err_too_few": lambda s: [(0, 0), (1, 0)],
    "err_too_few_after_close": lambda s: [(0, 0), (1, 0), (0, 0)],
    "err_3d": lambda s: [(0, 0, 0), (1, 0, 0), (0, 1, 0)],
    "err_dup": lambda s: [(0, 0), (1, 0), (1, 0), (0, 1)],
    "err_dup_eps": lambda s: [(0, 0), (1, 0), (1 + 1e-10, 0), (0, 1)],
    "err_other_sketch": lambda s: [(0, 0), (1, 0), P(Sketch(Part().xy()), 1.0, 1.0)],
    "err_empty": lambda s: [],
}
for k, fp in FROM_POINTS.items():
    case(f"polygon_from_points_{k}")(
        lambda part, s, fp=fp: Polygon.from_points(s, fp(s))
    )


# ---------------------------------------------------------------- custom shapes
def prims(s):
    a, b, c, d = P(s, 0.0, 0.0), P(s, 6.0, 0.0), P(s, 6.0, 4.0), P(s, 0.0, 4.0)
    f = lambda v: FloatParameter(value=v)  # noqa: E731
    return [
        Line(a, b),
        Arc(b, P(s, 7.0, 2.0), c),
        Spline(points=[c, P(s, 3.0, 5.0), d]),
        Line(d, P(s, 0.0, 3.0)),
        Bezier(points=[P(s, 0.0, 3.0), P(s, -1.0, 2.0), P(s, 0.0, 1.0)]),
        BSpline(points=[P(s, 0.0, 1.0), P(s, 0.5, 0.6), P(s, 0.2, 0.3), a]),
        EllipseArc(P(s, 3.0, 2.0), f(1.0), f(0.5), f(0.0), f(1.0)),
    ]


@case("custom_closed_translate")
def _(part, s):
    return CustomClosedShape(primitives=prims(s)).translate(2, 3)


@case("custom_closed_rotate_default")
def _(part, s):
    return CustomClosedShape(primitives=prims(s)).rotate(0.5)


@case("custom_closed_rotate_center")
def _(part, s):
    return CustomClosedShape(primitives=prims(s)).rotate(-0.5, P(s, 3.0, 2.0))


@case("custom_open_translate")
def _(part, s):
    return CustomOpenShape(primitives=prims(s)[:3]).translate(-1, 0.5)


@case("custom_open_rotate_default")
def _(part, s):
    return CustomOpenShape(primitives=prims(s)[:4]).rotate(1.25)


@case("custom_open_rotate_center")
def _(part, s):
    return CustomOpenShape(primitives=prims(s)).rotate(3, P(s, -2.0, 1.0))


# ---------------------------------------------------------------- compact
CP = {
    "tuples": [(0, 0), (10, 0), (10, 5), (0, 5)],
    "bulges": [(0, 0, 0.5), (10, 0), (10, 5, -0.25), (0, 5)],
    "closing": [(0, 0), (4, 0), (0, 3), (0, 0)],
    "zero_bulges": [(0, 0, 0), (4, 0, 1e-12), (0, 3, 0)],
    "points": "points",
    "lists": [[0.5, 0.25, 1], [3.75, 0.0], [2.0, 2.5, -1]],
    "err_short": [(0, 0), (1, 0)],
    "err_len": [(0, 0, 0, 0), (1, 0), (0, 1)],
    "err_zero_edge": [(0, 0), (1, 0), (1, 0), (0, 1)],
    "err_inf_bulge": [(0, 0, math.inf), (1, 0), (0, 1)],
    "err_nan_bulge": [(0, 0, math.nan), (1, 0), (0, 1)],
}
for k, v in CP.items():

    def f(part, s, v=v):
        pts_ = [P(s, 0.0, 0.0), P(s, 2.0, 0.0), P(s, 1.0, 1.0)] if v == "points" else v
        return CompactPolygon.from_points(s, pts_)

    case(f"compact_polygon_from_points_{k}")(f)

CPL = {
    "tuples": [(0, 0), (10, 0), (10, 5)],
    "bulges_last_ignored": [(0, 0, 0.5), (10, 0), (10, 5, 0.9)],
    "closing_kept": [(0, 0), (4, 0), (0, 0)],
    "two": [(0, 0), (1, 1)],
    "points": "points",
    "err_short": [(0, 0)],
    "err_zero_edge": [(0, 0), (0, 0), (1, 1)],
    "err_len": [(1,), (2, 3)],
}
for k, v in CPL.items():

    def f(part, s, v=v):
        pts_ = [P(s, 0.0, 0.0), P(s, 2.0, 0.0)] if v == "points" else v
        return CompactPolyline.from_points(s, pts_)

    case(f"compact_polyline_from_points_{k}")(f)


@case("compact_polygon_expanded")
def _(part, s):
    return CompactPolygon.from_points(s, CP["bulges"]).primitives


# ---------------------------------------------------------------- fallback inputs (Python protocols)
FALLBACK = {}


def fb(name):
    def deco(f):
        FALLBACK[name] = f
        return f

    return deco


fb("point_translate_np_int")(lambda part, s: P(s, 1.0, 1.0).translate(np.int64(2), 3))
fb("point_translate_np_f32")(
    lambda part, s: P(s, 1.0, 1.0).translate(np.float32(0.1), 3)
)
fb("point_translate_str")(lambda part, s: P(s, 1.0, 1.0).translate("a", 3))
fb("point_rotate_np_int")(lambda part, s: P(s, 1.0, 1.0).rotate(np.int64(1)))
fb("point_rotate_list_center")(lambda part, s: P(s, 1.0, 1.0).rotate(1.0, [0, 0]))
fb("line_translate_np_int")(
    lambda part, s: L(s, (0, 0), (1, 1)).translate(np.int64(2), 3)
)
fb("circle_rotate_str")(
    lambda part, s: Circle(P(s, 1.0, 2.0), FloatParameter(value=3.0)).rotate("x")
)
fb("extrusion_plane_numpy")(
    lambda part, s: L(s, (0, 0), (1, 0)).get_extrusion_plane(np.array([0.0, 1.0, 1.0]))
)
fb("extrusion_plane_str_items")(
    lambda part, s: L(s, (0, 0), (1, 0)).get_extrusion_plane(["0", "1", "1"])
)
fb("extrusion_plane_name_none")(
    lambda part, s: L(s, (0, 0), (1, 0)).get_extrusion_plane([0, 1, 0], None)
)
fb("polygon_from_points_numpy_rows")(
    lambda part, s: Polygon.from_points(s, [[0, 0], np.array([2.0, 0.0]), (2, 2)])
)
fb("polygon_from_points_ndarray")(
    lambda part, s: Polygon.from_points(s, np.array([[0, 0], [2, 0], [2, 2]]))
)
fb("polygon_from_points_generator")(
    lambda part, s: Polygon.from_points(s, ((i, i * i % 3) for i in range(4)))
)
fb("compact_from_points_numpy")(
    lambda part, s: CompactPolygon.from_points(
        s, np.array([[0, 0, 0.5], [4, 0, 0], [0, 3, 0]])
    )
)
fb("compact_from_points_err")(lambda part, s: CompactPolyline.from_points(s, [(0, 0)]))


def counts():
    calls = _core.native.extern_calls()
    rust = sum(calls.get(n, (0, 0))[0] for n in NAMES)
    py = sum(calls.get(n, (0, 0))[1] for n in NAMES)
    per = {n: list(calls.get(n, (0, 0))) for n in NAMES}
    return rust, py, per


if __name__ == "__main__":
    _core.native.reset_extern_calls()
    out = {name: run(name, f) for name, f in CASES.items()}
    native = counts()
    _core.native.reset_extern_calls()
    for name, f in FALLBACK.items():
        out["fallback_" + name] = run(name, f)
    fallback = counts()
    print(json.dumps(out, sort_keys=True))
    print(f"native cases: rust={native[0]} python={native[1]}", file=sys.stderr)
    print("per extern (rust, python): " + json.dumps(native[2]), file=sys.stderr)
    print(f"fallback cases: rust={fallback[0]} python={fallback[1]}", file=sys.stderr)
