import math

import pytest

from cadbuildr.foundation import (
    Anchor,
    Assembly,
    BoolParameter,
    Circle,
    Extrusion,
    Frame,
    JointLimits,
    Material,
    Part,
    RevoluteJoint,
    RigidJoint,
    SliderJoint,
    Sketch,
    StringParameter,
)
from cadbuildr.foundation.materials import UnknownMaterial
from cadbuildr.foundation.simulation import joint_specs, part_material, part_placements

NO_FLIP = BoolParameter(value=False)


def _anchor(name, position, quaternion=(1.0, 0.0, 0.0, 0.0)):
    return Anchor(
        frame=Frame(
            top_frame=None,
            name=StringParameter(value=f"anchor_{name}_frame"),
            display=BoolParameter(value=False),
            position=list(position),
            quaternion=list(quaternion),
        ),
        name=StringParameter(value=name),
    )


def _disc(name, radius=5.0, length=2.0):
    p = Part(name=name)
    s = Sketch(p.xy())
    p.add_operation(Extrusion(Circle(s.origin, radius), length))
    return p


# +Z of the anchor rotated onto world +Y (90 deg about X)
TO_Y = (math.cos(-math.pi / 4), math.sin(-math.pi / 4), 0.0, 0.0)


def _rover_like():
    asm = Assembly()
    chassis = _disc("chassis", radius=50, length=10)
    chassis.add_anchor(_anchor("axle_l", (20.0, 30.0, 0.0), TO_Y))
    chassis.add_anchor(_anchor("mast", (0.0, 0.0, 10.0)))
    asm.add_component(chassis)
    wheel = _disc("wheel")
    wheel.add_anchor(_anchor("hub", (0.0, 0.0, 0.0)))
    asm.add_joint(
        RevoluteJoint(
            parent_anchor=chassis.anchor("axle_l"),
            child_anchor=wheel.anchor("hub"),
            flip=NO_FLIP,
            angle=0.3,
            limits=JointLimits(min=-1.0, max=1.0),
        )
    )
    mast = _disc("mast", radius=2, length=40)
    mast.add_anchor(_anchor("foot", (0.0, 0.0, 0.0)))
    asm.add_joint(
        SliderJoint(
            parent_anchor=chassis.anchor("mast"),
            child_anchor=mast.anchor("foot"),
            flip=NO_FLIP,
            offset=5.0,
        )
    )
    return asm


def test_joint_specs_parent_child_axis_origin():
    specs = {s.child: s for s in joint_specs(_rover_like())}
    hinge = specs["wheel"]
    assert hinge.kind == "revolute"
    assert hinge.parent == "chassis"
    assert hinge.origin == pytest.approx((20.0, 30.0, 0.0))
    assert hinge.axis == pytest.approx((0.0, 1.0, 0.0), abs=1e-9)
    assert hinge.values == pytest.approx((0.3,))
    assert hinge.limits == ((-1.0, 1.0),)
    slide = specs["mast"]
    assert slide.kind == "slider" and slide.dofs == ("tz",)
    assert slide.axis == pytest.approx((0.0, 0.0, 1.0))
    assert slide.values == pytest.approx((5.0,))


def test_child_is_placed_at_joint_value():
    asm = _rover_like()
    poses = {p.name: p for p in part_placements(asm)}
    assert poses["wheel"].position == pytest.approx((20.0, 30.0, 0.0))
    assert poses["mast"].position == pytest.approx((0.0, 0.0, 15.0))


def test_anchor_on_assembly_is_ground():
    asm = Assembly()
    asm.add_anchor(_anchor("axle", (30.0, 0.0, 0.0)))
    wheel = _disc("wheel")
    wheel.add_anchor(_anchor("hub", (0.0, 0.0, 0.0)))
    asm.add_joint(
        RevoluteJoint(
            parent_anchor=asm.anchor("axle"),
            child_anchor=wheel.anchor("hub"),
            flip=NO_FLIP,
        )
    )
    (spec,) = joint_specs(asm)
    assert spec.parent is None and spec.child == "wheel"


def test_rigid_joint_and_nested_names():
    asm = Assembly()
    base = _disc("base")
    base.add_anchor(_anchor("top", (0.0, 0.0, 2.0)))
    asm.add_component(base)
    pin = _disc("pin", 1.0, 6.0)
    pin.add_anchor(_anchor("foot", (0.0, 0.0, 0.0)))
    asm.add_joint(
        RigidJoint(
            parent_anchor=base.anchor("top"),
            child_anchor=pin.anchor("foot"),
            flip=NO_FLIP,
        )
    )
    (spec,) = joint_specs(asm)
    assert (spec.kind, spec.parent, spec.child, spec.dofs) == (
        "rigid",
        "base",
        "pin",
        (),
    )


def test_part_material_resolves_library_and_fails_loudly():
    p = _disc("p")
    assert part_material(p) is None
    p.set_material(Material(name="6061-T6"))
    rec = part_material(p)
    assert rec.density == 2700 and rec.friction == pytest.approx(1.4)
    p.set_material(Material(name="unobtainium"))
    with pytest.raises(UnknownMaterial):
        part_material(p)
