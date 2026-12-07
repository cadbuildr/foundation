"""Differential cases for the assembly / joint / anchor / interface / pattern
externs. Prints one JSON object {case: result}; run once without the Rust
build (Python externs, golden) and once with it: outputs must be identical.

    PYTHONHASHSEED=0 python cases_assembly.py            # JSON on stdout
    PYTHONHASHSEED=0 python cases_assembly.py --calls    # + extern calls on stderr
"""

import json
import math
import sys
import traceback

import numpy as np

from cadbuildr.foundation import make_anchor
from cadbuildr.foundation._core import native
from cadbuildr.foundation.compute_functions import (
    _anchor_owner,
    _tf_component_in_ancestor,
    component_frames,
    tf_in_component,
)
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.gen.models import (
    Anchor,
    Assembly,
    AssemblyInterface,
    BallJoint,
    BoolParameter,
    Circle,
    Connection,
    CylindricalJoint,
    Extrusion,
    FloatParameter,
    Frame,
    GearRelation,
    InterfaceGridSpec,
    JointLimits,
    LinearRelation,
    Part,
    PartModifier,
    PinSlotJoint,
    PlanarJoint,
    RackPinionRelation,
    RevoluteJoint,
    RigidJoint,
    ScrewJoint,
    ScrewRelation,
    Sketch,
    SliderJoint,
    Square,
    StringParameter,
)
from cadbuildr.foundation.helpers import TFHelper
from cadbuildr.foundation.math_utils import compose_tf, tf_relative_to_frame

NO_FLIP = BoolParameter(value=False)
OUT = {}

MINE = [
    "add_component_method",
    "add_connection_method",
    "add_joint_method",
    "add_anchor_method",
    "get_anchor_method",
    "anchor_flipped_method",
    "anchor_offset_method",
    "anchor_rotated_method",
    "anchor_from_plane",
    "ground_method",
    "joint_set_value_method",
    "joint_resolve_method",
    "assembly_resolve_method",
    "add_relation_method",
    "constrain_method",
    "interface_add_constraint_method",
    "interface_apply_method",
    "interface_clip_method",
    "interface_grid_offset_method",
    "interface_place_method",
    "assembly_linear_pattern_method",
    "assembly_polar_pattern_method",
    "assembly_replicate_method",
]


def case(fn):
    try:
        OUT[fn.__name__] = fn()
    except Exception as e:  # noqa: BLE001
        OUT[fn.__name__] = {
            "UNCAUGHT": f"{type(e).__name__}: {e}",
            "tb": traceback.format_exc().splitlines()[-3:],
        }
    return fn


def err(f):
    try:
        r = f()
        return {"ok": repr(r)}
    except Exception as e:  # noqa: BLE001
        return {"err": f"{type(e).__name__}: {e}"}


def dag(obj):
    return show_dag(obj)


def r9(xs):
    return [float(x) for x in xs]


def world(anchor, asm):
    owner = _anchor_owner(anchor)
    if owner is None or owner is asm:
        t, q = tf_relative_to_frame(anchor.frame, component_frames(asm))
    else:
        t, q = compose_tf(
            *_tf_component_in_ancestor(owner, asm),
            *tf_in_component(anchor.frame, owner),
        )
    return [r9(t), r9(q)]


def link(length=100.0, cls=Part, **kw):
    part = cls(**kw)
    sketch = Sketch(part.xy())
    part.add_operation(Extrusion(Square.from_center_and_side(sketch.origin, 5.0), 5.0))
    part.add_anchor(make_anchor("base", (0.0, 0.0, 0.0)))
    part.add_anchor(make_anchor("tip", (length, 0.0, 0.0)))
    return part


def disc(radius=10.0, height=5.0):
    part = Part()
    sketch = Sketch(part.xy())
    part.add_operation(Extrusion(Circle(sketch.origin, radius), height))
    part.add_anchor(make_anchor("axis", (0.0, 0.0, 0.0)))
    part.add_anchor(make_anchor("rim", (radius, 0.0, height)))
    return part


def names(s):
    return sorted(s) if s is not None else None


def attrs(obj, *keys):
    d = obj.__dict__
    out = {}
    for k in keys:
        v = d.get(k, "<missing>")
        if isinstance(v, set):
            v = sorted(v)
        elif isinstance(v, (Part, Assembly)) or hasattr(v, "__fdn_type__"):
            v = f"<{type(v).__name__} {getattr(getattr(v, 'name', None), 'value', '?')}>"
        elif isinstance(v, list):
            v = [f"<{type(x).__name__}>" for x in v]
        elif isinstance(v, dict):
            v = sorted(v)
        out[k] = (
            v
            if isinstance(v, (str, int, float, list, type(None), bool))
            else repr(type(v).__name__)
        )
    return out


# --------------------------------------------------------------------- anchors


@case
def anchors_basic():
    part = link()
    out = {}
    a = part.anchor("tip")
    out["lookup_is"] = a is part.anchors[1]
    out["missing"] = err(lambda: part.anchor("nope"))
    out["missing_empty"] = err(lambda: Part().anchor("x"))
    out["dup"] = err(lambda: part.add_anchor(make_anchor("tip", (1.0, 2.0, 3.0))))
    out["same_again"] = part.add_anchor(a) is a
    o1 = a.offset([1.0, 2, 3])
    o2 = a.offset((4.0, 0.0, 0.0))
    o3 = a.offset([0.0, 0.0, 1.0], name="up")
    r1 = a.rotated(0.5)
    r2 = a.rotated(1, axis=[0, 1, 0], name="tilt")
    r3 = a.rotated(math.pi / 3, [1.0, 1.0, 0.0])
    f1 = a.flipped()
    f2 = f1.flipped()
    f3 = a.flipped(name="down")
    derived = [o1, o2, o3, r1, r2, r3, f1, f2, f3]
    out["names"] = [d.name.value for d in derived]
    out["frames"] = [[r9(d.frame.position), r9(d.frame.quaternion)] for d in derived]
    out["owner_is_part"] = [d.__dict__.get("_anchor_owner") is part for d in derived]
    out["reserved_is"] = [
        d.__dict__.get("_anchor_name_reserved_in")
        is part.__dict__.get("_derived_anchor_names")
        for d in derived
    ]
    out["derived_names"] = names(part.__dict__.get("_derived_anchor_names"))
    # a derived anchor registered on its owner (own reservation)
    out["register_derived"] = part.add_anchor(o3).name.value
    # derived-name clash with a fresh anchor
    out["clash"] = err(
        lambda: part.add_anchor(make_anchor("tip_offset", (0.0, 0.0, 0.0)))
    )
    # from_plane
    fp = Anchor.from_plane(part.xz(), "side")
    out["from_plane"] = [
        fp.name.value,
        fp.frame.name.value,
        fp.frame.top_frame is part.xz().frame,
    ]
    part.add_anchor(fp)
    out["from_plane_top_kept"] = fp.frame.top_frame is part.xz().frame
    out["dag"] = dag(part)
    return out


@case
def anchors_unowned_namespace():
    out = {}
    loose = make_anchor("hole", (1.0, 0.0, 0.0))
    d1 = loose.offset([0.0, 0.0, 2.0])
    d2 = loose.offset([0.0, 0.0, 3.0])
    d3 = d1.rotated(0.25)
    out["names"] = [d.name.value for d in (d1, d2, d3)]
    out["roots"] = [
        d.__dict__.get("_anchor_namespace_root") is loose for d in (d1, d2, d3)
    ]
    out["loose_names"] = names(loose.__dict__.get("_derived_anchor_names"))
    part = link()
    part.add_anchor(loose)
    out["merged"] = names(part.__dict__.get("_derived_anchor_names"))
    out["merged_ns"] = len(part.__dict__.get("_merged_anchor_namespaces", []))
    out["add_d1"] = part.add_anchor(d1).name.value
    d4 = loose.offset([0.0, 0.0, 4.0])
    out["d4"] = [d4.name.value, d4.__dict__.get("_anchor_owner") is part]
    # an unowned anchor carrying a name that collides
    other = make_anchor("hole2")
    other.offset([1.0, 0.0, 0.0], name="x")  # hole2_x
    p2 = link()
    p2.add_anchor(make_anchor("hole2_x"))
    out["carry_clash"] = err(lambda: p2.add_anchor(other))
    out["dag"] = dag(part)
    return out


# --------------------------------------------------------------------- joints


def _bench():
    base = link(200.0)
    base.add_anchor(make_anchor("s1", (10.0, 0.0, 5.0)))
    base.add_anchor(make_anchor("s2", (40.0, 0.0, 5.0)))
    base.add_anchor(make_anchor("s3", (70.0, 0.0, 5.0), z_axis=(1.0, 0.0, 0.0)))
    base.add_anchor(make_anchor("s4", (100.0, 20.0, 5.0)))
    base.add_anchor(make_anchor("s5", (130.0, 0.0, 5.0)))
    base.add_anchor(make_anchor("s6", (160.0, 0.0, 5.0)))
    base.add_anchor(make_anchor("s7", (190.0, 0.0, 5.0)))
    return base


@case
def joints_all_kinds():
    asm = Assembly()
    base = _bench()
    asm.ground(base.anchor("base"))
    parts = [link(10.0) for _ in range(8)]
    lim = JointLimits(min=FloatParameter(value=-1.0), max=FloatParameter(value=1.0))
    js = [
        RevoluteJoint(
            parent_anchor=base.anchor("s1"),
            child_anchor=parts[0].anchor("base"),
            angle=FloatParameter(value=0.3),
            limits=lim,
        ),
        SliderJoint(
            parent_anchor=base.anchor("s2"),
            child_anchor=parts[1].anchor("base"),
            offset=FloatParameter(value=2.0),
        ),
        CylindricalJoint(
            parent_anchor=base.anchor("s3"),
            child_anchor=parts[2].anchor("base"),
            angle=FloatParameter(value=0.1),
            offset=FloatParameter(value=1.5),
        ),
        PlanarJoint(
            parent_anchor=base.anchor("s4"),
            child_anchor=parts[3].anchor("base"),
            dx=FloatParameter(value=1.0),
            dy=FloatParameter(value=-2.0),
            angle=FloatParameter(value=0.7),
        ),
        BallJoint(
            parent_anchor=base.anchor("s5"),
            child_anchor=parts[4].anchor("base"),
            orientation=[0.9238795325112867, 0.0, 0.3826834323650898, 0.0],
        ),
        PinSlotJoint(
            parent_anchor=base.anchor("s6"),
            child_anchor=parts[5].anchor("base"),
            angle=FloatParameter(value=0.2),
            offset=FloatParameter(value=3.0),
        ),
        ScrewJoint(
            parent_anchor=base.anchor("s7"),
            child_anchor=parts[6].anchor("base"),
            pitch=FloatParameter(value=1.25),
            angle=FloatParameter(value=7.0),
        ),
        RigidJoint(
            parent_anchor=base.anchor("tip"),
            child_anchor=parts[7].anchor("base"),
            flip=NO_FLIP,
        ),
    ]
    out = {"add": [asm.add_joint(j) for j in js]}
    out["placed"] = [p.__dict__.get("_placed_in") is asm for p in parts]
    out["roots"] = [
        j.__dict__.get("_joint_child_root") is asm.components[i + 1]
        for i, j in enumerate(js)
    ]
    out["jasm"] = [j.__dict__.get("_joint_assembly") is asm for j in js]
    out["poses0"] = [world(p.anchor("tip"), asm) for p in parts]
    out["set"] = [
        js[0].set_angle(0.9),
        js[1].set_offset(-4),
        js[2].set_angle(1.1),
        js[2].set_offset(0.25),
        js[6].set_angle(-3.0),
    ]
    out["limit_err"] = err(lambda: js[0].set_angle(2.0))
    out["after_limit"] = js[0].angle.value
    js[3].dx = FloatParameter(value=5.0)
    out["resolve"] = [j.resolve() for j in js]
    out["poses1"] = [world(p.anchor("tip"), asm) for p in parts]
    out["unplaced_resolve"] = RigidJoint(
        parent_anchor=base.anchor("s1"), child_anchor=link().anchor("base")
    ).resolve()
    out["errs"] = {
        "self": err(
            lambda: asm.add_joint(
                RigidJoint(
                    parent_anchor=parts[0].anchor("tip"),
                    child_anchor=parts[0].anchor("base"),
                )
            )
        ),
        "twice": err(
            lambda: asm.add_joint(
                RigidJoint(
                    parent_anchor=base.anchor("s1"), child_anchor=parts[1].anchor("tip")
                )
            )
        ),
        "own": err(
            lambda: asm.add_joint(
                RigidJoint(
                    parent_anchor=base.anchor("s1"),
                    child_anchor=asm.add_anchor(make_anchor("a0")),
                )
            )
        ),
        "unowned": err(
            lambda: asm.add_joint(
                RigidJoint(
                    parent_anchor=make_anchor("zz"), child_anchor=link().anchor("base")
                )
            )
        ),
        "unchained": err(
            lambda: Assembly().add_joint(
                RigidJoint(
                    parent_anchor=link().anchor("tip"),
                    child_anchor=link().anchor("base"),
                )
            )
        ),
        "limits_add": err(
            lambda: asm.add_joint(
                RevoluteJoint(
                    parent_anchor=base.anchor("s1"),
                    child_anchor=link().anchor("base"),
                    angle=FloatParameter(value=5.0),
                    limits=lim,
                )
            )
        ),
    }
    out["dag"] = dag(asm)
    return out


@case
def nested_and_foreign():
    out = {}
    a = link(100.0)
    top = Assembly()
    top.ground(a.anchor("base"))
    b = link(100.0)
    j = RevoluteJoint(
        parent_anchor=a.anchor("tip"), child_anchor=b.anchor("base"), flip=NO_FLIP
    )
    top.add_joint(j)
    group = Assembly()
    top.add_component(group, at=[0.0, 20.0, 0.0], rot_deg=15)
    c = link(10.0)
    group.add_joint(
        RigidJoint(
            parent_anchor=b.anchor("tip"), child_anchor=c.anchor("base"), flip=NO_FLIP
        )
    )
    out["foreign"] = len(top.__dict__.get("_foreign_joints", []))
    out["c0"] = world(c.anchor("tip"), top)
    out["sa1"] = err(lambda: j.set_angle(1.5707963267948966))
    out["c1"] = world(c.anchor("tip"), top)
    inner = Assembly()
    group.add_component(inner, at=[0.0, 0.0, 7.0])
    d = link(5.0)
    inner.add_joint(
        RigidJoint(parent_anchor=c.anchor("tip"), child_anchor=d.anchor("base"))
    )
    out["d0"] = world(d.anchor("tip"), top)
    out["sa2"] = err(lambda: j.set_angle(0.25))
    out["d1"] = world(d.anchor("tip"), top)
    out["resolve"] = [err(top.resolve), err(group.resolve), err(inner.resolve)]
    out["root_frames"] = len(group.__dict__.get("_root_frames", []))
    out["aliases"] = len(group.frame.__dict__.get("_frame_aliases", []))
    out["dag"] = dag(top)
    out["d2"] = world(d.anchor("tip"), top)
    # re-serialising re-syncs the live roots
    c.name = StringParameter(value="renamed_c")
    out["dag2"] = dag(top)
    return out


@case
def subclasses_and_add_component():
    class Bracket(Part):
        def __init__(self, width=3.0):
            super().__init__()
            self.width = width
            self._secret = [1, 2]
            sk = Sketch(self.xy())
            self.add_operation(
                Extrusion(Square.from_center_and_side(sk.origin, width), 2.0)
            )
            self.add_anchor(make_anchor("mount", (0.0, 0.0, 2.0)))

    class Plate(Part):
        def __init__(self):  # no super().__init__()
            self.thick = 4
            sk = Sketch(self.xy())
            self.add_operation(Extrusion(Circle(sk.origin, 8.0), self.thick))

    class HTTPGearBox(Assembly):
        def __init__(self):
            super().__init__()
            self.tag = "gb"
            self.add_component(Bracket(2.0), at=(1, 2, 3))
            self.add_component(
                Bracket(5.0),
                tf={"translation": [0, 0, 10], "rotation": [0.0, 0.0, 0.0, 1.0]},
            )

    out = {}
    asm = Assembly()
    b1, b2, p1, p2, gb = Bracket(), Bracket(4.0), Plate(), Plate(), HTTPGearBox()
    helper = TFHelper().translate([1.0, 0.0, 0.0]).rotate([0.0, 0.0, 1.0], 0.3)
    m4 = [
        [0.0, -1.0, 0.0, 5.0],
        [1.0, 0.0, 0.0, 6.0],
        [0.0, 0.0, 1.0, 7.0],
        [0, 0, 0, 1],
    ]
    m16 = [
        -1.0,
        0.0,
        0.0,
        1.0,
        0.0,
        -1.0,
        0.0,
        2.0,
        0.0,
        0.0,
        1.0,
        3.0,
        0.0,
        0.0,
        0.0,
        1.0,
    ]
    out["add"] = [
        asm.add_component(b1),
        asm.add_component(b2, tf=helper),
        asm.add_component(p1, tf=m4),
        asm.add_component(p2, tf=m16),
        asm.add_component(gb, rot_deg=(10, 20, 30)),
        asm.add_component(
            link(), at=np.array([1.0, 2.0, 3.0]), rot_deg=np.float64(45.0)
        ),
        asm.add_component(link(), tf=[1, 2, 3]),
        asm.add_component(link(), tf=(9, 9)),
        asm.add_component(link(), rot_deg=np.array([0, 90, 0])),
        asm.add_component(link(), rot_deg=np.int64(30)),
    ]
    out["errs"] = {
        "both": err(lambda: asm.add_component(link(), tf=[1, 2, 3], at=[1, 2, 3])),
        "bad_at": err(lambda: asm.add_component(link(), at=[1, 2])),
        "bad_at_type": err(lambda: asm.add_component(link(), at=5)),
        "bad_rot": err(lambda: asm.add_component(link(), rot_deg=(1, 2))),
        "bad_q": err(lambda: asm.add_component(link(), tf={"quaternion": [1, 0, 0]})),
        "bad_float": err(lambda: asm.add_component(link(), at=["a", 1, 2])),
    }
    out["attrs"] = {
        "b1": attrs(b1, "_placed_in", "width", "_secret"),
        "p1": attrs(p1, "_placed_in", "thick"),
        "gb": attrs(gb, "_placed_in", "tag", "_root_frames"),
    }
    out["root_types"] = [type(c).__name__ for c in asm.components]
    out["root_names"] = [c.name.value for c in asm.components]
    out["root_src"] = [
        c.__dict__.get("_source_component") is x
        for c, x in zip(asm.components, [b1, b2, p1, p2, gb])
    ]
    out["slug"] = [c.__dict__.get("_foundation_auto_slug") for c in asm.components]
    out["dag"] = dag(asm)
    out["dag_gb"] = dag(gb)
    return out


@case
def ground_cases():
    out = {}
    asm = Assembly()
    parts = [link(10.0) for _ in range(4)]
    out["r"] = [
        asm.ground(parts[0].anchor("base")),
        asm.ground(parts[1].anchor("tip"), at=(1, 2, 3)),
        asm.ground(parts[2].anchor("tip"), at=[0.0, 5.0, 0.0], rot_deg=(90, 0, 0)),
        asm.ground(parts[3].anchor("base"), rot_deg=33.0),
    ]
    out["anchors"] = [
        [
            j.parent_anchor.name.value,
            j.parent_anchor.__dict__.get("_anchor_owner") is asm,
        ]
        for j in asm.joints
    ]
    out["both"] = err(
        lambda: asm.ground(link().anchor("base"), at=[0, 0, 0], rot_deg=1) and None
    )
    from cadbuildr.foundation.compute_functions import ground_method

    out["quat_and_rot"] = err(
        lambda: ground_method(
            asm, link().anchor("base"), rot_deg=1, quaternion=[1, 0, 0, 0]
        )
    )
    out["dag"] = dag(asm)
    return out


@case
def connections():
    out = {}
    asm = Assembly()
    plate = link(50.0)
    asm.ground(plate.anchor("base"))
    plate.add_anchor(make_anchor("p1", (10.0, 0.0, 5.0)))
    plate.add_anchor(make_anchor("p2", (30.0, 0.0, 5.0)))
    bar = link(20.0)
    c1 = Connection(
        name=StringParameter(value="bolt"),
        joint=RigidJoint(
            parent_anchor=plate.anchor("p1"),
            child_anchor=bar.anchor("base"),
            flip=NO_FLIP,
        ),
    )
    out["placing"] = asm.add_connection(c1)
    # loop closing: bar tip sits at plate p2 (10 + 20 = 30)
    c2 = Connection(
        name=StringParameter(value="close"),
        joint=RigidJoint(
            parent_anchor=plate.anchor("p2"),
            child_anchor=bar.anchor("tip"),
            flip=NO_FLIP,
        ),
    )
    out["closing"] = asm.add_connection(c2)
    c3 = Connection(
        name=StringParameter(value="off"),
        joint=RigidJoint(
            parent_anchor=plate.anchor("tip"),
            child_anchor=bar.anchor("tip"),
            flip=NO_FLIP,
        ),
    )
    out["closing_bad"] = err(lambda: asm.add_connection(c3))
    out["closing_bad_tol"] = err(
        lambda: asm.add_connection(c3, pos_tol=25, angle_tol_deg=1)
    )
    c4 = Connection(
        name=StringParameter(value="rev"),
        joint=RevoluteJoint(
            parent_anchor=plate.anchor("p2"),
            child_anchor=bar.anchor("tip"),
            flip=NO_FLIP,
        ),
    )
    out["closing_rev"] = err(lambda: asm.add_connection(c4))
    c4b = Connection(
        name=StringParameter(value="screw"),
        joint=ScrewJoint(
            parent_anchor=plate.anchor("p2"),
            child_anchor=bar.anchor("tip"),
            flip=NO_FLIP,
            pitch=FloatParameter(value=0.8),
        ),
    )
    out["closing_screw"] = err(lambda: asm.add_connection(c4b))
    other = link(5.0)
    c5 = Connection(
        joint=RigidJoint(
            parent_anchor=other.anchor("base"), child_anchor=bar.anchor("tip")
        )
    )
    out["swapped"] = err(lambda: asm.add_connection(c5))
    sk_part = plate
    mod = PartModifier(
        anchor=plate.anchor("p1"),
        operations=[Extrusion(Circle(Sketch(sk_part.xy()).origin, 1.0), 3.0)],
    )
    out["modifier_only"] = asm.add_connection(
        Connection(name=StringParameter(value="cut"), modifiers=[mod])
    )
    sub = Assembly()
    sub.add_anchor(make_anchor("sa"))
    mod2 = PartModifier(anchor=sub.anchor("sa"), operations=[])
    out["modifier_bad"] = err(lambda: asm.add_connection(Connection(modifiers=[mod2])))
    out["applied"] = len(asm.__dict__.get("_applied_connections", []))
    out["ops"] = len(plate.operations)
    out["dag"] = dag(asm)
    return out


# --------------------------------------------------------------------- relations


def _gearbench():
    base = Part()
    sk = Sketch(base.xy())
    base.add_operation(Extrusion(Square.from_center_and_side(sk.origin, 100.0), 2.0))
    for i, x in enumerate((0.0, 30.0, 60.0, 90.0)):
        base.add_anchor(make_anchor(f"ax{i}", (x, 0.0, 2.0)))
    base.add_anchor(make_anchor("slide", (0.0, 40.0, 2.0), z_axis=(1.0, 0.0, 0.0)))
    base.add_anchor(make_anchor("slide2", (0.0, 60.0, 2.0), z_axis=(1.0, 0.0, 0.0)))
    return base


@case
def relations():
    out = {}
    asm = Assembly()
    base = _gearbench()
    asm.ground(base.anchor("ax0"))
    g = [disc() for _ in range(4)]
    lim = JointLimits(min=FloatParameter(value=-2.0), max=FloatParameter(value=2.0))
    j = [
        RevoluteJoint(
            parent_anchor=base.anchor(f"ax{i}"),
            child_anchor=g[i].anchor("axis"),
            flip=NO_FLIP,
            limits=lim if i == 2 else None,
        )
        for i in range(4)
    ]
    for x in j:
        asm.add_joint(x)
    rack = disc()
    sj = SliderJoint(
        parent_anchor=base.anchor("slide"),
        child_anchor=rack.anchor("axis"),
        flip=NO_FLIP,
    )
    asm.add_joint(sj)
    cyl_part = disc()
    cj = CylindricalJoint(
        parent_anchor=base.anchor("slide2"),
        child_anchor=cyl_part.anchor("axis"),
        flip=NO_FLIP,
    )
    asm.add_joint(cj)
    lin_part = disc()
    lj = SliderJoint(
        parent_anchor=base.anchor("ax3").offset([0.0, 10.0, 0.0]),
        child_anchor=lin_part.anchor("axis"),
        flip=NO_FLIP,
    )
    base.add_anchor(lj.parent_anchor)
    asm.add_joint(lj)
    out["add"] = [
        asm.add_relation(
            GearRelation(driver=j[0], driven=j[1], ratio=FloatParameter(value=2.0))
        ),
        asm.add_relation(
            GearRelation(
                driver=j[1],
                driven=j[2],
                ratio=FloatParameter(value=0.5),
                reverse=BoolParameter(value=True),
                offset=FloatParameter(value=0.1),
            )
        ),
        asm.add_relation(
            RackPinionRelation(
                pinion=j[0], rack=sj, pitch_radius=FloatParameter(value=10.0)
            )
        ),
        asm.add_relation(ScrewRelation(screw=cj, pitch=FloatParameter(value=2.0))),
        asm.add_relation(
            LinearRelation(driver=sj, driven=lj, ratio=FloatParameter(value=0.5))
        ),
    ]
    out["drives"] = [
        len(x.__dict__.get("_drives_relations", [])) for x in j + [sj, cj, lj]
    ]
    out["driven_by"] = [
        sorted(x.__dict__.get("_driven_by_relation", {})) for x in j + [sj, cj, lj]
    ]
    out["set0"] = err(lambda: j[0].set_angle(0.4))
    out["vals0"] = [x.angle.value for x in j] + [sj.offset.value, lj.offset.value]
    out["back"] = err(lambda: j[2].set_angle(0.3))
    out["vals1"] = [x.angle.value for x in j] + [sj.offset.value, lj.offset.value]
    out["screw"] = err(lambda: cj.set_angle(math.pi))
    out["cyl"] = [cj.angle.value, cj.offset.value]
    out["limit"] = err(lambda: j[0].set_angle(1.5))
    out["vals2"] = [x.angle.value for x in j]
    out["errs"] = {
        "own": err(
            lambda: asm.add_relation(
                GearRelation(driver=j[3], driven=j[3], ratio=FloatParameter(value=1.0))
            )
        ),
        "twice": err(
            lambda: asm.add_relation(
                GearRelation(driver=j[3], driven=j[1], ratio=FloatParameter(value=1.0))
            )
        ),
        "cycle": err(
            lambda: asm.add_relation(
                GearRelation(driver=j[2], driven=j[0], ratio=FloatParameter(value=1.0))
            )
        ),
        "kind": err(
            lambda: asm.add_relation(
                GearRelation(driver=j[3], driven=sj, ratio=FloatParameter(value=1.0))
            )
        ),
        "ratio": err(
            lambda: asm.add_relation(
                GearRelation(driver=j[3], driven=cj, ratio=FloatParameter(value=-1.0))
            )
        ),
        "unplaced": err(
            lambda: asm.add_relation(
                GearRelation(
                    driver=j[3],
                    driven=RevoluteJoint(
                        parent_anchor=base.anchor("ax0"),
                        child_anchor=disc().anchor("axis"),
                    ),
                    ratio=FloatParameter(value=1.0),
                )
            )
        ),
        "undo_limit": err(
            lambda: asm.add_relation(
                GearRelation(driver=j[3], driven=cj, ratio=FloatParameter(value=1.0))
            )
        ),
    }
    j3 = j[3]
    j3.angle = FloatParameter(value=5.0)
    out["limit_driven"] = err(
        lambda: asm.add_relation(
            GearRelation(
                driver=j3, driven=j[2] if False else cj, ratio=FloatParameter(value=1.0)
            )
        )
    )
    out["n_rel"] = len(asm.relations)
    j[1].angle = FloatParameter(value=9.0)
    out["resolve"] = err(lambda: asm.resolve())
    out["set_small"] = err(lambda: j[0].set_angle(0.05))
    out["vals3"] = [x.angle.value for x in j]
    out["dag"] = dag(asm)
    return out


@case
def relation_conflict():
    asm = Assembly()
    base = _gearbench()
    asm.ground(base.anchor("ax0"))
    cyl = disc()
    cj = CylindricalJoint(
        parent_anchor=base.anchor("slide"),
        child_anchor=cyl.anchor("axis"),
        flip=NO_FLIP,
    )
    asm.add_joint(cj)
    asm.add_relation(ScrewRelation(screw=cj, pitch=FloatParameter(value=2.0)))
    from cadbuildr.foundation.compute_functions import joint_set_value_method

    return {
        "conflict": err(lambda: joint_set_value_method(cj, angle=1.0, offset=5.0)),
        "agree": err(lambda: joint_set_value_method(cj, angle=math.pi, offset=1.0)),
        "vals": [cj.angle.value, cj.offset.value],
    }


# --------------------------------------------------------------------- interfaces


@case
def interfaces():
    out = {}
    itf = AssemblyInterface(
        grid=InterfaceGridSpec(
            pitch_x=FloatParameter(value=8.0),
            pitch_y=FloatParameter(value=8.0),
            pitch_z=FloatParameter(value=3.2),
        )
    )
    out["offset"] = itf.grid.offset(n_x=1, n_y=2, n_z=-1)
    out["offset_default"] = itf.grid.offset()
    p1, p2, p3 = link(), link(), link()
    out["place"] = itf.place(p1, n_x=2)
    out["clip"] = itf.clip(p2, n_y=1)
    out["add"] = itf.add_constraint(p3, [1, 2, 3], quaternion=[0.0, 1.0, 0.0, 0.0])
    out["add_bad"] = err(lambda: itf.add_constraint(p3, [1, 2]))
    out["constraints"] = [
        [r9(c.translation), r9(c.quaternion)] for c in itf.constraints
    ]
    asm = Assembly()
    out["apply"] = itf.apply(asm)
    out["placed"] = [p.__dict__.get("_placed_in") is asm for p in (p1, p2, p3)]
    out["dag"] = dag(asm)
    out["itf_dag"] = dag(itf)
    return out


@case
def sketch_constrain():
    from cadbuildr.foundation import Distance, Fix, Horizontal, Line, Point

    part = Part()
    s = Sketch(part.xy())
    a = Point(s, 0.0, 0.0)
    b = Point(s, 10.0, 1.0)
    l1 = Line(a, b)
    out = {
        "single": s.constrain(Fix(a)),
        "list": s.constrain([Horizontal(l1), Distance(a, b, 20.0)]),
        "tuple": s.constrain((Fix(b),)),
    }
    out["n"] = len(s.constraints)
    out["status"] = s.__dict__.get("solve_status", "<field>")
    out["dag"] = dag(s)
    return out


# --------------------------------------------------------------------- patterns


def _pin(radius=1.0, length=6.0, cls=Part):
    part = cls()
    sketch = Sketch(part.xy())
    part.add_operation(Extrusion(Circle(sketch.origin, radius), length))
    part.add_anchor(make_anchor("foot", (0.0, 0.0, 0.0)))
    part.add_anchor(make_anchor("tip", (0.0, 0.0, length)))
    return part


class Pin(Part):
    def __init__(self, length=6.0):
        super().__init__()
        self.length = length
        self.meta = {"kind": "pin"}
        sketch = Sketch(self.xy())
        self.add_operation(Extrusion(Circle(sketch.origin, 1.0), length))
        self.add_anchor(make_anchor("foot", (0.0, 0.0, 0.0)))
        self.add_anchor(make_anchor("tip", (0.0, 0.0, length)))


@case
def patterns_added():
    out = {}
    asm = Assembly()
    pin = _pin()
    asm.add_component(pin, at=(5.0, 0.0, 0.0), rot_deg=10)
    pins = asm.linear_pattern(pin, [1.0, 0.0, 0.0], 4, 10.0)
    out["linear"] = [world(p.anchor("tip"), asm) for p in pins]
    out["ids"] = len({id(p) for p in pins})
    out["placed"] = [p.__dict__.get("_placed_in") is asm for p in pins]
    up = Pin(3.0)
    asm.add_component(up, at=[0.0, 30.0, 0.0])
    ups = asm.polar_pattern(up, 5)
    out["polar"] = [world(p.anchor("tip"), asm) for p in ups]
    out["sub_attrs"] = [
        [type(p).__name__, p.length, p.meta, p.meta is up.meta] for p in ups
    ]
    half = asm.polar_pattern(up, 3, angle_deg=90.0, axis=[0, 0, 2], center=[1, 1, 0])
    out["half"] = [world(p.anchor("tip"), asm) for p in half]
    out["errs"] = {
        "count0": err(lambda: asm.linear_pattern(pin, [1, 0, 0], 0, 1.0)),
        "countf": err(lambda: asm.linear_pattern(pin, [1, 0, 0], 2.5, 1.0)),
        "countb": err(lambda: asm.linear_pattern(pin, [1, 0, 0], True, 1.0)),
        "zero": err(lambda: asm.linear_pattern(pin, [0, 0, 0], 2, 1.0)),
        "dir2": err(lambda: asm.linear_pattern(pin, [1, 0], 2, 1.0)),
        "unplaced": err(lambda: asm.linear_pattern(_pin(), [1, 0, 0], 2, 1.0)),
        "not_part": err(
            lambda: asm.linear_pattern(make_anchor("x"), [1, 0, 0], 2, 1.0)
        ),
        "about_bad": err(lambda: asm.polar_pattern(pin, 2, about=pin)),
        "about_unplaced": err(
            lambda: asm.polar_pattern(pin, 2, about=make_anchor("loose"))
        ),
    }
    out["one"] = len(asm.linear_pattern(pin, [1, 0, 0], 1, 5.0))
    out["dag"] = dag(asm)
    return out


@case
def patterns_jointed():
    out = {}
    asm = Assembly()
    plate = Part()
    sk = Sketch(plate.xy())
    plate.add_operation(Extrusion(Circle(sk.origin, 50.0), 4.0))
    plate.add_anchor(make_anchor("hub", (0.0, 0.0, 4.0)))
    plate.add_anchor(make_anchor("hole", (20.0, 0.0, 4.0)))
    asm.ground(plate.anchor("hub"))
    sun = disc()
    sj = RevoluteJoint(
        parent_anchor=plate.anchor("hub"), child_anchor=sun.anchor("axis"), flip=NO_FLIP
    )
    asm.add_joint(sj)
    planet = Pin(4.0)
    pj = RevoluteJoint(
        parent_anchor=plate.anchor("hole"),
        child_anchor=planet.anchor("foot"),
        flip=NO_FLIP,
        angle=FloatParameter(value=0.2),
    )
    asm.add_joint(pj)
    asm.add_relation(
        GearRelation(
            driver=sj,
            driven=pj,
            ratio=FloatParameter(value=2.0),
            reverse=BoolParameter(value=True),
        )
    )
    planets = asm.polar_pattern(planet, 3, about=plate.anchor("hub"))
    out["planets"] = [world(p.anchor("tip"), asm) for p in planets]
    out["n_rel"] = len(asm.relations)
    out["derived"] = names(plate.__dict__.get("_derived_anchor_names"))
    sj.set_angle(0.5)
    out["turned"] = [
        [j.angle.value for j in asm.joints[1:]],
        [world(p.anchor("tip"), asm) for p in planets],
    ]
    lin = asm.linear_pattern(planet, (0.0, 1.0, 0.0), 2, 7.5)
    out["lin"] = [world(p.anchor("tip"), asm) for p in lin]
    out["copy_attrs"] = [attrs(p, "_placed_in", "length") for p in planets]
    out["dag"] = dag(asm)
    return out


@case
def patterns_replicate():
    out = {}
    asm = Assembly()
    plate = Part()
    sk = Sketch(plate.xy())
    plate.add_operation(Extrusion(Circle(sk.origin, 50.0), 4.0))
    holes = [
        plate.add_anchor(make_anchor(f"h{i}", (10.0 * i, 5.0, 4.0))) for i in range(4)
    ]
    asm.ground(plate.anchor("h0"))
    pin = Pin()
    pins = asm.replicate(pin, holes, child_anchor="foot")
    out["by_name"] = [world(p.anchor("tip"), asm) for p in pins]
    bolt = _pin(0.5, 3.0)
    bolts = asm.replicate(bolt, holes[:2], child_anchor=bolt.anchor("tip"), flip=False)
    out["by_anchor"] = [world(p.anchor("foot"), asm) for p in bolts]
    again = asm.replicate(
        pin, holes + [plate.add_anchor(make_anchor("h9", (0.0, -9.0, 4.0)))]
    )
    out["jointed"] = [world(p.anchor("tip"), asm) for p in again]
    out["errs"] = {
        "empty": err(lambda: asm.replicate(pin, [])),
        "no_child": err(lambda: asm.replicate(_pin(), holes)),
        "child_given": err(lambda: asm.replicate(pin, holes, child_anchor="foot")),
        "other_asm": err(lambda: Assembly().replicate(pin, holes)),
    }
    added = _pin()
    asm.add_component(added)
    out["errs"]["added"] = err(lambda: asm.replicate(added, holes))
    out["dag"] = dag(asm)
    return out


@case
def pattern_subassembly():
    out = {}

    class Leg(Assembly):
        def __init__(self):
            super().__init__()
            self.kind = "leg"
            self.add_component(_pin(), at=[0, 0, 1])
            self.add_anchor(make_anchor("top", (0.0, 0.0, 7.0)))

    top = Assembly()
    base = link(100.0)
    top.ground(base.anchor("base"))
    leg = Leg()
    top.add_joint(
        RigidJoint(parent_anchor=base.anchor("tip"), child_anchor=leg.anchor("top"))
    )
    legs = top.linear_pattern(leg, [0.0, 1.0, 0.0], 3, 12.0)
    out["legs"] = [world(l.anchor("top"), top) for l in legs]
    out["kinds"] = [l.kind for l in legs]
    out["dag"] = dag(top)
    return out


print(json.dumps(OUT, indent=1, sort_keys=True, default=repr))
if "--calls" in sys.argv:
    calls = native.extern_calls()
    mine = {k: calls.get(k, (0, 0)) for k in MINE}
    print(json.dumps(mine, indent=1), file=sys.stderr)
