"""check_interference(exact=True): real solids, not bounding boxes.

Requested by the Foundation library projects review: two meshed gears whose
rectangular teeth interpenetrated (~1.5 mm³) were reported clean, because the
check compared bounding volumes and treated jointed pairs as intended contact.

Meshes come from a test mesher (manifold3d prisms of the same outlines the
parts are extruded from), so these tests need no kernel.
"""

import math
import sys
import types

import numpy as np
import pytest

m3d = pytest.importorskip("manifold3d")

from cadbuildr.foundation import Assembly, Extrusion, Part, Polygon, Sketch
from cadbuildr.foundation import make_anchor
from cadbuildr.foundation.gen.models import BoolParameter, RigidJoint
from cadbuildr.foundation.interference import (
    castiron_mesher,
    default_mesher,
    kernel_api_mesher,
    solid_overlap,
)

_MESH_ATTR = "_test_outline"


def prism(name, outline, height=10.0):
    """A Part extruded from ``outline`` (2D points) by ``height``; the test
    mesher meshes the same outline."""
    part = Part()
    part.name.value = name
    sketch = Sketch(part.xy())
    part.add_operation(Extrusion(Polygon.from_points(sketch, outline), height))
    object.__setattr__(part, _MESH_ATTR, (outline, height))
    return part


def mesher(root):
    source = getattr(root, "_source_component", None) or root
    solid = getattr(source, "_test_solid", None)
    if solid is not None:
        mesh = solid.to_mesh()
        return np.asarray(mesh.vert_properties)[:, :3], np.asarray(mesh.tri_verts)
    outline, height = getattr(source, _MESH_ATTR)
    solid = m3d.CrossSection([np.asarray(outline, dtype=float)]).extrude(height)
    mesh = solid.to_mesh()
    return np.asarray(mesh.vert_properties)[:, :3], np.asarray(mesh.tri_verts)


def square(cx=0.0, cy=0.0, s=10.0):
    h = s / 2
    return [(cx - h, cy - h), (cx + h, cy - h), (cx + h, cy + h), (cx - h, cy + h)]


def gear(n_teeth=12, r_root=20.0, r_tip=24.0, phase=0.0):
    """Rectangular-tooth gear outline (CCW)."""
    pts = []
    step = 2 * math.pi / n_teeth
    for k in range(n_teeth):
        a = phase + k * step
        for ang, r in (
            (a, r_root),
            (a + 0.2 * step, r_root),
            (a + 0.2 * step, r_tip),
            (a + 0.6 * step, r_tip),
            (a + 0.6 * step, r_root),
        ):
            pts.append((r * math.cos(ang), r * math.sin(ang)))
    return pts


def jointed_pair(offset_x, rot_deg=None):
    """Two 10 mm cubes, B rigidly jointed to A with its centre ``offset_x`` mm away."""
    a, b = prism("a", square()), prism("b", square())
    a.add_anchor(make_anchor("mate", [offset_x / 2, 0.0, 0.0]))
    b.add_anchor(make_anchor("mate", [-offset_x / 2, 0.0, 0.0]))
    asm = Assembly()
    asm.add_component(a, at=[3.0, -2.0, 1.0], rot_deg=rot_deg)
    asm.add_joint(
        RigidJoint(
            parent_anchor=a.anchor("mate"),
            child_anchor=b.anchor("mate"),
            flip=BoolParameter(value=False),
        )
    )
    return asm, a, b


def test_jointed_overlap_is_reported_in_exact_mode_only():
    asm, a, b = jointed_pair(9.0)  # 1 mm interpenetration
    assert asm.check_interference() == []  # bbox mode: joint = intended contact
    found = asm.check_interference(exact=True, mesher=mesher)
    assert len(found) == 1
    hit = found[0]
    assert hit.status == "overlap"
    assert hit.volume == pytest.approx(100.0, rel=1e-3)  # 1 x 10 x 10
    assert hit.depth == pytest.approx(1.0, rel=1e-3)


def test_depth_is_measured_in_the_part_frame():
    asm, _, _ = jointed_pair(9.0, rot_deg=[0, 0, 30])
    hit = asm.check_interference(exact=True, mesher=mesher)[0]
    assert hit.volume == pytest.approx(100.0, rel=1e-3)
    assert hit.depth == pytest.approx(1.0, rel=1e-3)


def test_touching_is_not_an_overlap():
    asm, _, _ = jointed_pair(10.0)
    assert asm.check_interference(exact=True, mesher=mesher) == []


def test_allow_exempts_a_pair():
    asm, a, b = jointed_pair(9.0)
    assert asm.check_interference(exact=True, mesher=mesher, allow=[(a, b)]) == []


def test_volume_tol():
    asm, _, _ = jointed_pair(9.95)  # 0.05 x 10 x 10 = 5 mm³
    assert len(asm.check_interference(exact=True, mesher=mesher)) == 1
    assert asm.check_interference(exact=True, mesher=mesher, volume_tol=6.0) == []


def test_depth_tol_ignores_sheet_thin_overlaps():
    asm, _, _ = jointed_pair(9.99)  # 0.01 mm deep: below DEFAULT_DEPTH_TOL
    assert asm.check_interference(exact=True, mesher=mesher) == []
    assert len(asm.check_interference(exact=True, mesher=mesher, depth_tol=0.0)) == 1


def shaft_in_bore(shaft_r, bore_r=4.0):
    """A 20 mm cube with a bore, and a shaft through it — tessellated with
    different segment counts, as two parts meshed separately would be."""
    block = prism("block", square(s=20.0), height=20.0)
    shaft = prism("shaft", square(s=2 * shaft_r), height=30.0)
    hole = m3d.Manifold.cylinder(40.0, bore_r, bore_r, circular_segments=40).translate(
        [0, 0, -10]
    )
    object.__setattr__(
        block,
        "_test_solid",
        m3d.Manifold.cube([20.0, 20.0, 20.0], center=True).translate([0, 0, 10]) - hole,
    )
    object.__setattr__(
        shaft,
        "_test_solid",
        m3d.Manifold.cylinder(30.0, shaft_r, shaft_r, circular_segments=48).translate(
            [0, 0, -5]
        ),
    )
    asm = Assembly()
    asm.add_component(block)
    asm.add_component(shaft)
    return asm


def test_line_to_line_fit_is_clean():
    asm = shaft_in_bore(4.0)
    # Different tessellations of the same circle cross: a sliver is there...
    slivers = asm.check_interference(exact=True, mesher=mesher, depth_tol=0.0)
    assert len(slivers) == 1 and slivers[0].volume < 5.0
    # ...but it is a sheet thinner than the chord error, not an interference.
    assert asm.check_interference(exact=True, mesher=mesher) == []


def test_interference_fit_is_reported():
    hits = shaft_in_bore(4.1).check_interference(
        exact=True, mesher=mesher
    )  # 0.1 mm press fit
    assert len(hits) == 1 and hits[0].volume > 10.0


def test_concave_parts_with_overlapping_boxes_are_clean():
    # Two interlocking L shapes: bounding boxes overlap, solids don't.
    l1 = prism("l1", [(0, 0), (20, 0), (20, 4), (4, 4), (4, 20), (0, 20)])
    l2 = prism("l2", [(6, 6), (26, 6), (26, 26), (22, 26), (22, 10), (6, 10)])
    asm = Assembly()
    asm.add_component(l1)
    asm.add_component(l2)
    assert [i.status for i in asm.check_interference()] == [
        "overlap"
    ]  # bbox false positive
    assert asm.check_interference(exact=True, mesher=mesher) == []


def test_mis_phased_gears_overlap_phased_gears_dont():
    # Tips reach 1 mm past the other gear's TIP circle (well short of its root):
    # a tooth in the other's gap is clean, tooth on tooth interpenetrates.
    centre = 24.0 + 24.0 - 1.0
    step = 2 * math.pi / 12
    # g1's teeth span [k + 0.2, k + 0.6] x step; at the contact line (angle 0)
    # g1 has a gap centred at -0.1 step and tooth k=0 centred at +0.4 step.
    # g2 faces -X (angle pi); its tooth k=0 is centred at phase + 0.4 step.
    # Mirror across the contact line: angle a on g1 meets pi - a on g2.

    def pair(g1_angle_to_meet):
        phase_b = math.pi - g1_angle_to_meet - 0.4 * step
        g1 = prism("g1", gear())
        g2 = prism("g2", gear(phase=phase_b))
        asm = Assembly()
        asm.add_component(g1)
        asm.add_component(g2, at=[centre, 0.0, 0.0])
        return asm

    meshed = pair(-0.1 * step)  # g2 tooth into g1's gap
    clashing = pair(0.4 * step)  # g2 tooth onto g1's tooth
    assert meshed.check_interference(exact=True, mesher=mesher) == []
    clash = clashing.check_interference(exact=True, mesher=mesher)
    assert len(clash) == 1 and clash[0].volume > 1.0


def test_unmeshable_part_is_unknown():
    asm, _, _ = jointed_pair(9.0)

    def broken(root):
        raise RuntimeError("kernel unavailable")

    found = asm.check_interference(exact=True, mesher=broken)
    assert [(i.status, i.path_b) for i in found] == [("unknown", "*")] * 2
    assert "kernel unavailable" in found[0].reason
    assert (
        asm.check_interference(exact=True, mesher=broken, include_unknown=False) == []
    )


def test_a_failed_part_is_reported_once_and_the_other_pairs_are_compared():
    """One entry per failed part, not one per pair it belongs to."""
    parts = [prism(f"p{i}", square()) for i in range(6)]
    asm = Assembly()
    for i, part in enumerate(parts):
        asm.add_component(part, at=[9.0 * i, 0.0, 0.0])

    def one_broken(root):
        if (getattr(root, "_source_component", None) or root) is parts[2]:
            raise RuntimeError("no such luck")
        return mesher(root)

    found = asm.check_interference(exact=True, mesher=one_broken)
    unknown = [i for i in found if i.status == "unknown"]
    assert len(unknown) == 1
    assert unknown[0].path_b == "*" and unknown[0].component_a is parts[2]
    # p0-p1, p3-p4 and p4-p5 share 1 mm; the pairs of p2 are the unknown ones
    assert len([i for i in found if i.is_overlap]) == 3
    # a part left out of the check, or allowed against every other, is no news
    assert all(
        i.is_overlap
        for i in asm.check_interference(exact=True, mesher=one_broken, allow=[parts[2]])
    )


class _Client:
    def __init__(self, *errors):
        self.errors, self.calls = list(errors), 0

    def compile_mesh(self, dag, mesh_config):
        self.calls += 1
        if self.errors:
            raise self.errors.pop(0)
        vertices, triangles = mesher_for(square())
        faces = {"vertices": vertices.ravel(), "triangles": triangles.ravel()}
        return {"mesh": {"store": {"a": {"data": {"faces": faces}}}}}


def _wrapped_timeout():
    return RuntimeError("HTTPSConnectionPool: Read timed out. (read timeout=30.0)")


def test_a_timed_out_request_is_sent_once_more():
    part = prism("p", square())
    client = _Client(_wrapped_timeout())
    vertices, _ = kernel_api_mesher(client)(part)
    assert client.calls == 2 and len(vertices)

    client = _Client(TimeoutError("slow"), TimeoutError("slow"))
    with pytest.raises(TimeoutError):
        kernel_api_mesher(client)(part)
    assert client.calls == 2

    client = _Client(ValueError("bad sketch"))
    with pytest.raises(ValueError, match="bad sketch"):
        kernel_api_mesher(client)(part)
    assert client.calls == 1


def _fake_castiron(monkeypatch, build, available=True):
    module = types.ModuleType("castiron")
    module.build = build
    module.session = types.SimpleNamespace(available=lambda: available)
    monkeypatch.setitem(sys.modules, "castiron", module)


def _built(errors=()):
    vertices, triangles = mesher_for(square())
    return types.SimpleNamespace(
        errors=list(errors),
        unsupported=[],
        mesh_count=1,
        mesh=lambda i: {
            "positions": np.asarray(vertices, dtype="<f4").tobytes(),
            "indices": np.asarray(triangles, dtype="<u4").tobytes(),
        },
    )


def test_the_local_kernel_is_the_default_when_installed(monkeypatch):
    calls = []

    def build(dag, tolerance, angular_tolerance):
        calls.append((tolerance, angular_tolerance))
        return _built()

    _fake_castiron(monkeypatch, build)
    asm, _, _ = jointed_pair(9.0)
    hit = asm.check_interference(exact=True)[0]
    assert hit.volume == pytest.approx(100.0, rel=1e-3)
    assert calls == [(0.01, 0.05)] * 2


def test_a_part_the_local_kernel_cannot_build_goes_to_the_hosted_one(monkeypatch):
    _fake_castiron(monkeypatch, lambda dag, **_: _built(errors=["no fillet"]))
    client = _Client()
    hosted = types.SimpleNamespace(KernelApiClient=lambda: client)
    monkeypatch.setattr(
        "cadbuildr.foundation.coms.kernel_api.hosted_client_module", lambda: hosted
    )
    vertices, _ = default_mesher()(prism("p", square()))
    assert client.calls == 1 and len(vertices)

    def not_installed():
        raise ImportError("pip install cadbuildr-cli")

    monkeypatch.setattr(
        "cadbuildr.foundation.coms.kernel_api.hosted_client_module", not_installed
    )
    with pytest.raises(ValueError, match="no fillet"):
        default_mesher()(prism("p", square()))


def test_without_a_local_kernel_the_hosted_one_is_used(monkeypatch):
    _fake_castiron(monkeypatch, None, available=False)
    client = _Client()
    hosted = types.SimpleNamespace(KernelApiClient=lambda: client)
    monkeypatch.setattr(
        "cadbuildr.foundation.coms.kernel_api.hosted_client_module", lambda: hosted
    )
    default_mesher()(prism("p", square()))
    assert client.calls == 1


def test_the_installed_local_kernel_agrees_with_the_shapes():
    castiron = pytest.importorskip("castiron")
    if not castiron.session.available():
        pytest.skip("cadbuildr-ironstream has no Session")
    asm, _, _ = jointed_pair(9.0, rot_deg=[0, 0, 30])
    found = asm.check_interference(exact=True, mesher=castiron_mesher())
    assert [round(i.volume, 1) for i in found] == [100.0]


def test_solid_overlap_helper():
    a = mesher_for(square())
    b = mesher_for(square(cx=9.0))
    volume, depth = solid_overlap(a, b)
    assert volume == pytest.approx(100.0, rel=1e-3)
    assert depth == pytest.approx(1.0, rel=1e-3)


def mesher_for(outline, height=10.0):
    mesh = (
        m3d.CrossSection([np.asarray(outline, dtype=float)]).extrude(height).to_mesh()
    )
    return np.asarray(mesh.vert_properties)[:, :3], np.asarray(mesh.tri_verts)
