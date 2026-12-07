"""Differential cases for the `derives` extern group: run with the baseline
(Python externs) and with the Rust build; the printed JSON must be identical."""

import json
import math
import sys

from cadbuildr.foundation import _core
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.gen.models import (
    Box,
    ClearanceHole,
    CompactPolygon,
    CompactPolyline,
    CounterBoreHole,
    CounterSinkHole,
    Extrusion,
    FilletPolyline,
    Helix2D,
    JernArc,
    Part,
    Point,
    Polyline,
    Rib,
    SagittaArc,
    Sketch,
    TangentArc,
    TappedHole,
)

DERIVES = [
    "compute_hole_axis_line",
    "compute_clearance_radius",
    "compute_countersink_profile_lines",
    "compute_tap_drill_radius",
    "compute_counterbore_profile_lines",
    "compute_fillet_polyline_primitives",
    "compute_rib_lines",
    "compute_compact_polygon_primitives",
    "compute_compact_polyline_primitives",
    "compute_helix2d_points",
    "compute_jern_arc_endpoint",
    "compute_jern_arc_midpoint",
    "compute_polyline_primitives",
    "compute_sagitta_arc_control_point",
    "compute_tangent_arc_control_point",
]


def dump(o, memo, depth=0):
    """Deterministic recursive description; floats via repr, shared nodes by index."""
    if isinstance(o, float):
        return "f:" + repr(o)
    if o is None or isinstance(o, (bool, int, str)):
        return o
    if isinstance(o, (list, tuple)):
        return [dump(x, memo, depth + 1) for x in o]
    if hasattr(type(o), "model_fields"):
        if id(o) in memo:
            return "#%d" % memo[id(o)]
        memo[id(o)] = len(memo)
        out = {"_type": type(o).__name__, "_id": memo[id(o)]}
        for name in type(o).model_fields:
            try:
                v = (
                    o.__dict__.get(name)
                    if hasattr(o, "__dict__") and name in o.__dict__
                    else getattr(o, name)
                )
            except Exception as e:  # noqa: BLE001
                v = "ERR %s: %s" % (type(e).__name__, e)
            out[name] = dump(v, memo, depth + 1)
        return out
    return repr(o)


def err(e):
    return "ERR %s: %s" % (type(e).__name__, e)


def sk():
    return Sketch(Part().xy())


CASES = {}


def case(fn):
    CASES[fn.__name__] = fn
    return fn


def compute_case(shape, field, sketch):
    """`shape.compute(field)` (errors surface), described with the sketch."""
    try:
        r = shape.compute(field)
    except Exception as e:  # noqa: BLE001
        return {"result": err(e)}
    memo = {}
    res = {"result": dump(r, memo), "sketch": dump(sketch, memo)}
    try:
        res["dag"] = show_dag(shape.expand()) if hasattr(shape, "expand") else None
    except Exception as e:  # noqa: BLE001
        res["dag"] = err(e)
    return res


def getattr_case(shape, field):
    """Plain attribute access (getattr swallows ValueError → None)."""
    try:
        return dump(getattr(shape, field), {})
    except Exception as e:  # noqa: BLE001
        return err(e)


# ------------------------------------------------------------------ arcs

for name, p1, p3, sag in [
    ("sag_basic", (0, 0), (10, 0), 2),
    ("sag_neg", (1.5, -2.25), (7.3, 4.1), -3.7),
    ("sag_zero", (0, 0), (3, 4), 0),
    ("sag_same_points", (1, 1), (1, 1), 2),
    ("sag_tiny", (0.1, 0.2), (0.1000001, 0.3), 1e-9),
]:

    def _f(p1=p1, p3=p3, sag=sag):
        s = sk()
        a = SagittaArc(Point(s, *p1), Point(s, *p3), sag)
        return {
            "compute": compute_case(a, "p2", s),
            "attr": getattr_case(SagittaArc(Point(s, *p1), Point(s, *p3), sag), "p2"),
        }

    CASES[name] = _f

for name, p1, p3, t in [
    ("tan_ccw", (0, 0), (10, 0), (1, 1)),
    ("tan_cw", (0, 0), (10, 0), (1, -1)),
    ("tan_long_way", (0, 0), (10, 0), (-1, 1)),
    ("tan_long_way_cw", (0, 0), (10, 0), (-1, -1)),
    ("tan_collinear", (0, 0), (10, 0), (1, 0)),
    ("tan_anti_collinear", (0, 0), (10, 0), (-2, 0)),
    ("tan_perp", (0, 0), (10, 0), (0, 3)),
    ("tan_generic", (1.25, 3.5), (-4.75, 8.125), (0.3, -0.7)),
    ("tan_zero_tangent", (0, 0), (10, 0), (0, 0)),
    ("tan_same_points", (2, 2), (2, 2), (1, 0)),
    ("tan_semicircle", (0, 0), (0, 10), (1, 0)),
]:

    def _f(p1=p1, p3=p3, t=t):
        s = sk()
        a = TangentArc(Point(s, *p1), Point(s, *p3), Point(s, *t))
        return compute_case(a, "p2", s)

    CASES[name] = _f

for name, st, t, r, deg in [
    ("jern_90", (0, 0), (1, 0), 5, 90),
    ("jern_neg", (1, 2), (0.3, 0.4), 2.5, -135),
    ("jern_full", (0, 0), (0, 1), 3, 360),
    ("jern_small", (3.3, -1.1), (-1, 2), 0.75, 17.5),
    ("jern_neg_radius", (0, 0), (1, 1), -4, 60),
    ("jern_zero_tangent", (0, 0), (0, 0), 4, 60),
]:

    def _f(st=st, t=t, r=r, deg=deg):
        s = sk()
        a = JernArc(Point(s, *st), Point(s, *t), r, deg)
        out = {"p2": compute_case(a, "p2", s)}
        s2 = sk()
        b = JernArc(Point(s2, *st), Point(s2, *t), r, deg)
        out["p3"] = compute_case(b, "p3", s2)
        return out

    CASES[name] = _f

for name, c, pitch, ro, nt in [
    ("helix_basic", (0, 0), 2, 10, 5),
    ("helix_reconcile", (1, -1), 1.5, 9, 2),
    ("helix_fraction", (0, 0), 1, 0.5, 0.5),
    ("helix_many_turns", (0, 0), 0.1, 3, 30),
    ("helix_zero_turns", (0, 0), 1, 1, 0),
    ("helix_neg_turns", (0, 0), 1, 1, -2),
    ("helix_zero_pitch", (0, 0), 0, 5, 2),
    ("helix_neg_outer", (0, 0), 2, -6, 3),
]:

    def _f(c=c, pitch=pitch, ro=ro, nt=nt):
        s = sk()
        h = Helix2D(Point(s, *c), pitch, ro, nt)
        return compute_case(h, "spiral_points", s)

    CASES[name] = _f

# ------------------------------------------------------------------ polylines

POLYS = {
    "two": [(0, 0), (10, 0)],
    "one": [(0, 0)],
    "empty": [],
    "square_open": [(0, 0), (10, 0), (10, 10), (0, 10)],
    "zigzag": [(0, 0), (5, 3), (10, 0), (15, 3), (20, 0)],
    "collinear": [(0, 0), (5, 0), (10, 0), (10, 5)],
    "reversal": [(0, 0), (10, 0), (5, 0), (5, 5)],
    "duplicate": [(0, 0), (0, 0), (5, 5), (10, 0)],
    "generic": [(0.5, 1.25), (7.75, -3.5), (12.1, 4.4), (3.3, 9.9), (-2, 2)],
}

for pname, pts in POLYS.items():

    def _poly(pts=pts):
        s = sk()
        return compute_case(Polyline([Point(s, *p) for p in pts]), "primitives", s)

    CASES["polyline_" + pname] = _poly

    def _rib(pts=pts):
        s = sk()
        r = Rib([Point(s, *p) for p in pts], 2.0)
        return compute_case(r, "lines", s)

    CASES["rib_" + pname] = _rib

    for radius in (0.5, 1, 2.75, 4, 50, 0, -1):

        def _fil(pts=pts, radius=radius):
            s = sk()
            f = FilletPolyline([Point(s, *p) for p in pts], radius)
            return compute_case(f, "primitives", s)

        CASES["fillet_%s_r%s" % (pname, radius)] = _fil


@case
def rib_part_dag():
    class _P(Part):
        def __init__(self):
            s = Sketch(self.xz())
            self.add_operation(
                Rib([Point(s, 0, 0), Point(s, 20, 0), Point(s, 0, 15)], 3)
            )

    return show_dag(_P())


# ------------------------------------------------------------------ compact

COMPACT = {
    "square": ([0, 0, 10, 0, 10, 10, 0, 10], None),
    "square_empty_bulges": ([0, 0, 10, 0, 10, 10, 0, 10], []),
    "bulged": ([0, 0, 10, 0, 10, 10, 0, 10], [0.0, 0.5, -0.25, 1.0]),
    "tiny_bulge": ([0, 0, 10, 0, 10, 10, 0, 10], [1e-10, 0.0, 2e-9, 0.0]),
    "triangle": ([0.5, 0.25, 7.5, -1.5, 3.3, 6.6], [0.1, 0.2, 0.3]),
    "two_pts": ([0, 0, 1, 0], None),
    "two_pts_bulge": ([0, 0, 1, 0], [0.4]),
    "odd": ([0, 0, 1, 0, 1], None),
    "wrong_bulges": ([0, 0, 1, 0, 1, 1], [0.1]),
    "wrong_bulges_open": ([0, 0, 1, 0, 1, 1], [0.1, 0.2, 0.3]),
    "inf_bulge": ([0, 0, 1, 0, 1, 1], [0.1, float("inf"), 0.0]),
    "nan_bulge": ([0, 0, 1, 0, 1, 1], [float("nan"), 0.0, 0.0]),
    "zero_edge": ([0, 0, 1.5, 0, 1.5, 0, 0, 1], None),
    "zero_edge_big": (
        [0, 0, 1234567.0, 0.000012345, 1234567.0, 0.000012345, 0, 1],
        None,
    ),
    "closing_zero": ([0, 0, 1, 0, 1, 1, 0, 0], None),
    "single": ([3, 4], None),
}

for cname, (coords, bulges) in COMPACT.items():
    for cls, field in ((CompactPolygon, "primitives"), (CompactPolyline, "primitives")):

        def _c(cls=cls, coords=coords, bulges=bulges, field=field):
            s = sk()
            kw = {} if bulges is None else {"bulges": bulges}
            try:
                shape = cls(sketch=s, coords=coords, **kw)
            except Exception as e:  # noqa: BLE001
                return err(e)
            return {
                "compute": compute_case(shape, field, s),
                "attr": getattr_case(cls(sketch=s, coords=coords, **kw), field),
            }

        CASES["%s_%s" % (cls.__name__, cname)] = _c


@case
def compact_part_dag():
    class _P(Part):
        def __init__(self):
            s = Sketch(self.xy())
            self.add_operation(
                Extrusion(
                    CompactPolygon(
                        sketch=s,
                        coords=[0, 0, 30, 0, 30, 20, 0, 20],
                        bulges=[0, 0.4, 0, -0.3],
                    ),
                    end=5,
                )
            )

    return show_dag(_P())


# ------------------------------------------------------------------ holes

SIZES = [
    1.6,
    2,
    2.5,
    3,
    4,
    5,
    6,
    8,
    10,
    12,
    14,
    16,
    20,
    24,
    30,
    7,
    3.0000001,
    3.00001,
    0.5,
    100,
    123456789.0,
    0.00001234,
    1e-7,
    -6,
]

for size in SIZES:

    def _tap(size=size):
        s = sk()
        h = TappedHole(s.origin, size, 5)
        out = {
            "compute": compute_case(h, "radius", s),
            "attr": getattr_case(TappedHole(s.origin, size, 5), "radius"),
        }
        return out

    CASES["tapped_%r" % size] = _tap
    for fit in ("CLOSE", "NORMAL", "LOOSE", None):

        def _clr(size=size, fit=fit):
            s = sk()
            kw = {} if fit is None else {"fit": fit}
            h = ClearanceHole(s.origin, size, 5, **kw)
            return compute_case(h, "radius", s)

        CASES["clearance_%r_%s" % (size, fit)] = _clr


def _hole_part(make):
    class _P(Part):
        def __init__(self):
            s = Sketch(self.xy())
            self.add_operation(Box(s.origin, w=40, h=40, d=15))
            s2 = Sketch(self.xy().get_parallel_plane(15, "top"))
            self.add_operation(make(Point(s2, 3.5, -2.25)))

    try:
        return show_dag(_P())
    except Exception as e:  # noqa: BLE001
        return err(e)


for args in [
    (3, 12, 6, 4),
    (1.5, 8.25, 2.75, 1.125),
    (5, 10, 5, 2),
    (5, 10, 6, 10),
    (5, 10, 4, 2),
    (2, 6, 3, 7),
]:

    def _cb(args=args):
        s = sk()
        h = CounterBoreHole(Point(s, 1.25, -0.5), *args)
        return {
            "prims": compute_case(h, "primitives", s),
            "axis": compute_case(
                CounterBoreHole(Point(s, 1.25, -0.5), *args), "axis_line", s
            ),
            "part": _hole_part(lambda p: CounterBoreHole(p, *args)),
        }

    CASES["cbore_%r" % (args,)] = _cb

for args in [
    (3, 12, 6, 82),
    (3, 12, 6, 90),
    (1.25, 9.5, 2.5, 100),
    (3, 12, 6, 0),
    (3, 12, 6, 180),
    (3, 12, 6, -5),
    (3, 2, 6, 60),
    (3, 12, 2, 90),
    (3, 12, 6, 179.999),
    (3, 12, 6, 1e-3),
]:

    def _cs(args=args):
        s = sk()
        h = CounterSinkHole(Point(s, -2, 4.5), *args)
        return {
            "prims": compute_case(h, "primitives", s),
            "axis": compute_case(
                CounterSinkHole(Point(s, -2, 4.5), *args), "axis_line", s
            ),
            "part": _hole_part(lambda p: CounterSinkHole(p, *args)),
        }

    CASES["csink_%r" % (args,)] = _cs


@case
def tapped_clearance_part_dag():
    class _P(Part):
        def __init__(self):
            s = Sketch(self.xy())
            self.add_operation(Box(s.origin, w=40, h=40, d=15))
            self.add_operation(TappedHole(Point(s, 5, 5), 6, -10))
            self.add_operation(ClearanceHole(Point(s, -5, 5), 4, -10, fit="LOOSE"))
            self.add_operation(ClearanceHole(Point(s, -5, -5), 2.5, -10))

    return show_dag(_P())


def main():
    _core.native.reset_extern_calls()
    out = {}
    for name, fn in CASES.items():
        try:
            out[name] = fn()
        except Exception as e:  # noqa: BLE001
            out[name] = err(e)
    print(json.dumps(out, sort_keys=True, indent=0))
    calls = _core.native.extern_calls()
    sys.stderr.write(json.dumps({n: calls.get(n) for n in DERIVES}, indent=1) + "\n")


main()
