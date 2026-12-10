"""What a physics engine needs from an assembly: parts, joints, materials.

A simulator (MuJoCo, a URDF consumer, Isaac, Chrono)
needs three things the CAD model already knows:

* **which part each joint connects**, and the joint's axis and origin in the
  assembly frame. :func:`joint_specs` reads every joint of an assembly
  (``add_joint`` and ``Connection`` joints, nested sub-assemblies included)
  and returns flat :class:`JointSpec` records;
* **where each part is**. :func:`part_placements` lists every leaf part with
  its pose in the assembly frame and its owning sub-assembly path;
* **what each part is made of**. :func:`part_material` resolves the declared
  material through :mod:`cadbuildr.foundation.materials` (density, friction,
  restitution).

Conventions follow the joint schema: a joint's DOF axis is the **parent
anchor's +Z** (slides and rotations are expressed in the parent anchor frame;
a pin-slot slides along parent +X). The child is already placed at the
joint's current value, so the world pose of every part is the pose to load.
Units: millimetres and radians, like the rest of foundation.
"""

from __future__ import annotations

import math
from dataclasses import dataclass, field
from typing import Any, Dict, Iterable, List, Optional, Tuple

from .materials import MaterialProperties, declared_material, find_material

__all__ = [
    "JointSpec",
    "PartPlacement",
    "UnownedAnchor",
    "joint_specs",
    "part_material",
    "part_placements",
]

Vec3 = Tuple[float, float, float]
Quat = Tuple[float, float, float, float]  # (w, x, y, z)

#: joint node type -> (kind, DOF axes in the parent anchor frame)
JOINT_KINDS: Dict[str, Tuple[str, Tuple[str, ...]]] = {
    "RigidJoint": ("rigid", ()),
    "RevoluteJoint": ("revolute", ("rz",)),
    "SliderJoint": ("slider", ("tz",)),
    "CylindricalJoint": ("cylindrical", ("rz", "tz")),
    "PlanarJoint": ("planar", ("tx", "ty", "rz")),
    "BallJoint": ("ball", ("rx", "ry", "rz")),
    "PinSlotJoint": ("pin_slot", ("rz", "tx")),
    "ScrewJoint": ("screw", ("rz", "tz")),
}


class UnownedAnchor(ValueError):
    """A joint anchor that belongs to no part and no assembly of the tree."""


# --------------------------------------------------------------------------- #
# frames
# --------------------------------------------------------------------------- #
def _qmul(a: Quat, b: Quat) -> Quat:
    w1, x1, y1, z1 = a
    w2, x2, y2, z2 = b
    return (
        w1 * w2 - x1 * x2 - y1 * y2 - z1 * z2,
        w1 * x2 + x1 * w2 + y1 * z2 - z1 * y2,
        w1 * y2 - x1 * z2 + y1 * w2 + z1 * x2,
        w1 * z2 + x1 * y2 - y1 * x2 + z1 * w2,
    )


def _qrot(q: Quat, v: Vec3) -> Vec3:
    w, x, y, z = _qmul(_qmul(q, (0.0, *v)), (q[0], -q[1], -q[2], -q[3]))
    return (x, y, z)


def frame_pose(frame: Any) -> Tuple[Vec3, Quat]:
    """Pose of a frame in the root frame of its chain (position mm, quaternion)."""
    chain = []
    while frame is not None:
        chain.append(frame)
        frame = frame.top_frame
    pos: Vec3 = (0.0, 0.0, 0.0)
    quat: Quat = (1.0, 0.0, 0.0, 0.0)
    for f in reversed(chain):
        q = tuple(float(c) for c in f.quaternion)
        n = math.sqrt(sum(c * c for c in q)) or 1.0
        q = tuple(c / n for c in q)
        off = _qrot(quat, tuple(float(c) for c in f.position))
        pos = (pos[0] + off[0], pos[1] + off[1], pos[2] + off[2])
        quat = _qmul(quat, q)  # type: ignore[arg-type]
    return pos, quat


def _value(p: Any) -> Any:
    return getattr(p, "value", p)


# --------------------------------------------------------------------------- #
# records
# --------------------------------------------------------------------------- #
@dataclass(frozen=True)
class PartPlacement:
    name: str  # unique: "<sub-assembly path>/<part name>"
    part: Any = field(compare=False, repr=False)
    position: Vec3  # mm, assembly frame
    quaternion: Quat


@dataclass(frozen=True)
class JointSpec:
    """One joint, flattened to what a simulator loads."""

    kind: str  # rigid | revolute | slider | cylindrical | planar | ball | pin_slot | screw
    name: str
    parent: Optional[
        str
    ]  # part name, or None when the anchor is on an assembly (ground)
    child: str
    origin: Vec3  # mm, parent anchor origin in the assembly frame
    axis: Vec3  # unit, parent anchor +Z in the assembly frame
    slide_axis: Vec3  # unit, the translation axis (+Z, or +X for a pin-slot)
    values: Tuple[float, ...]  # current DOF values (rad / mm), order of ``dofs``
    dofs: Tuple[str, ...]
    limits: Tuple[Optional[Tuple[Optional[float], Optional[float]]], ...]


def _is_assembly(node: Any) -> bool:
    return hasattr(node, "components") and hasattr(node, "joints")


def _walk(asm: Any, prefix: str = "") -> Iterable[Tuple[str, Any, Any]]:
    """(path, node, owning assembly) for every component, depth first."""
    seen: Dict[str, int] = {}
    for i, comp in enumerate(asm.components):
        base = str(_value(getattr(comp, "name", None)) or f"part_{i}")
        n = seen.get(base, 0)
        seen[base] = n + 1
        name = f"{prefix}{base}" + (f"_{n}" if n else "")
        yield name, comp, asm
        if _is_assembly(comp):
            yield from _walk(comp, name + "/")


def part_placements(asm: Any) -> List[PartPlacement]:
    """Every leaf part of ``asm`` with its pose in the assembly frame."""
    out = []
    for name, comp, _ in _walk(asm):
        if _is_assembly(comp):
            continue
        pos, quat = frame_pose(comp.frame)
        out.append(PartPlacement(name, comp, pos, quat))
    return out


def _owner_index(asm: Any) -> Dict[int, Optional[str]]:
    """id(frame) -> part name (None for assembly frames = ground)."""
    index: Dict[int, Optional[str]] = (
        {id(asm.frame): None} if getattr(asm, "frame", None) is not None else {}
    )
    for name, comp, _ in _walk(asm):
        frame = getattr(comp, "frame", None)
        if frame is not None:
            index[id(frame)] = None if _is_assembly(comp) else name
    return index


def _anchor_owner(
    anchor: Any, index: Dict[int, Optional[str]], parts: Dict[int, str]
) -> Optional[str]:
    if id(anchor) in parts:
        return parts[id(anchor)]
    frame = anchor.frame
    while frame is not None:
        if id(frame) in index:
            return index[id(frame)]
        frame = frame.top_frame
    # anchors on the root assembly hang off the world frame itself
    return None


def _limits(node: Any) -> Optional[Tuple[Optional[float], Optional[float]]]:
    if node is None:
        return None
    lo, hi = _value(node.min), _value(node.max)
    return (None if lo is None else float(lo), None if hi is None else float(hi))


def joint_specs(asm: Any) -> List[JointSpec]:
    """Flatten every joint of ``asm`` (and of nested sub-assemblies).

    Raises :class:`UnownedAnchor` when a joint's child anchor belongs to no
    part of the tree: the joint could not place anything, so a simulator
    would load it wrongly.
    """
    index = _owner_index(asm)
    anchor_parts: Dict[int, str] = {}
    for name, comp, _ in _walk(asm):
        if not _is_assembly(comp):
            for a in getattr(comp, "anchors", None) or []:
                anchor_parts[id(a)] = name

    joints: List[Tuple[str, Any]] = []
    for path, node in [("", asm)] + [
        (n, c) for n, c, _ in _walk(asm) if _is_assembly(c)
    ]:
        for k, j in enumerate(getattr(node, "joints", None) or []):
            joints.append((f"{path}#{k}" if path else f"joint_{k}", j))
        for k, conn in enumerate(getattr(node, "connections", None) or []):
            if getattr(conn, "joint", None) is not None:
                cname = _value(getattr(conn, "name", None)) or f"connection_{k}"
                joints.append((f"{path}/{cname}" if path else str(cname), conn.joint))

    out = []
    for jname, j in joints:
        tname = type(j).__name__
        if tname not in JOINT_KINDS:
            raise ValueError(f"{jname}: unsupported joint type {tname}")
        kind, dofs = JOINT_KINDS[tname]
        parent = _anchor_owner(j.parent_anchor, index, anchor_parts)
        child = _anchor_owner(j.child_anchor, index, anchor_parts)
        if child is None:
            raise UnownedAnchor(
                f"{jname}: child anchor {_value(j.child_anchor.name)!r} is on no part of this assembly"
            )
        origin, quat = frame_pose(j.parent_anchor.frame)
        axis = _qrot(quat, (0.0, 0.0, 1.0))
        slide = _qrot(quat, (1.0, 0.0, 0.0)) if kind == "pin_slot" else axis
        vals: List[float] = []
        lims: List[Optional[Tuple[Optional[float], Optional[float]]]] = []
        for dof in dofs:
            if kind == "planar":
                field_name = {"tx": "dx", "ty": "dy", "rz": "angle"}[dof]
            elif dof.startswith("r"):
                field_name = "angle"
            else:
                field_name = "offset"
            v = getattr(j, field_name, None)
            vals.append(
                float(_value(v)) if v is not None and _value(v) is not None else 0.0
            )
            lim_field = (
                "limits"
                if hasattr(j, "limits")
                else ("angle_limits" if dof.startswith("r") else "offset_limits")
            )
            lims.append(_limits(getattr(j, lim_field, None)))
        out.append(
            JointSpec(
                kind,
                jname,
                parent,
                child,
                origin,
                axis,
                slide,
                tuple(vals),
                dofs,
                tuple(lims),
            )
        )
    return out


def part_material(part: Any) -> Optional[MaterialProperties]:
    """The library record of a part's declared material, ``None`` when the part
    declares none (a plain colour or ``"default"``).

    Raises :class:`~cadbuildr.foundation.materials.UnknownMaterial` when it
    declares a name the library does not know: a simulator must not guess.
    """
    name = declared_material(part)
    if name is None:
        return None
    record = find_material(name)
    if record is None:
        from .materials import material_properties

        return material_properties(name)  # raises with the list of known names
    return record
