"""Generative problems from foundation geometry: faces picked with FaceFinder."""

from __future__ import annotations

import json
import struct
from pathlib import Path

import pytest

from cadbuildr.foundation import (
    Box,
    Cylinder,
    FaceFinder,
    InPlaneFinderRule,
    Part,
    Point,
    Sketch,
)
from cadbuildr.foundation.dag_utils import show_dag
from cadbuildr.foundation.generative import (
    ArtifactStore,
    Fixture,
    GenerativeBody,
    GenerativeError,
    Load,
    Problem,
    _faces_part,
)


def fake_run(dir_: Path) -> Path:
    """A finished-run folder like `topopt run --out` writes, without solving."""
    dir_.mkdir(parents=True, exist_ok=True)
    (dir_ / "body.stl").write_bytes(_stl((0, 0, 0), (10, 10, 10)))
    (dir_ / "density.bin").write_bytes(struct.pack("<4f", 1, 0, 1, 0))
    (dir_ / "result.json").write_text(json.dumps({"iterations": 3}))
    return dir_


class Plate(Part):
    def __init__(self, thickness: float = 6.0):
        super().__init__()
        self.add_operation(
            Box(Point(Sketch(self.xy()), thickness / 2, 0), thickness, 20, 40).expand()
        )


class Boss(Part):
    def __init__(self, bore: float = 4.0):
        super().__init__()
        self.add_operation(
            Cylinder(Point(Sketch(self.xz()), 60, 0), 8, 20, centered=True).expand()
        )
        self.add_operation(
            Cylinder(
                Point(Sketch(self.xz()), 60, 0), bore, 30, centered=True, cut=True
            ).expand()
        )


def back(plate: Part) -> FaceFinder:
    return FaceFinder(InPlaneFinderRule(plane=plate.yz(), distance=0.0))


def problem(
    force_z: float = -100.0, bore: float = 4.0, face_at: float = 0.0, **kw
) -> Problem:
    plate, boss = Plate(), Boss(bore)
    return Problem(
        design_space=((0, -10, -20), (70, 10, 20)),
        keep_in=[plate, boss],
        fixtures=[
            Fixture(
                plate, FaceFinder(InPlaneFinderRule(plane=plate.yz(), distance=face_at))
            )
        ],
        loads=[
            Load(
                boss,
                FaceFinder(InPlaneFinderRule(plane=boss.xz(), distance=10.0)),
                force=(0, 0, force_z),
            )
        ],
        **kw,
    )


# -- input hash: from the DAG, no kernel ---------------------------------------


def test_hash_is_reproducible_without_a_kernel():
    assert problem().input_hash() == problem().input_hash()


@pytest.mark.parametrize(
    "change",
    [
        {"force_z": -150.0},  # the load
        {"bore": 4.5},  # a keep-in's geometry
        {"face_at": 6.0},  # which face is fixed
        {"material": "AL6061"},
        {"volume_fraction": 0.2},
        {"voxel": 0.5},
    ],
)
def test_hash_tracks_every_input(change):
    assert problem(**change).input_hash() != problem().input_hash()


def test_hash_ignores_source_locations():
    """The Prototype builds with source capture on; the CLI does not."""
    from cadbuildr.foundation import source_capture

    base = problem().input_hash()
    with source_capture.capturing():
        captured = problem()
    assert captured.input_hash() == base


def test_bad_problems_are_rejected():
    plate = Plate()
    fix = Fixture(plate, back(plate))
    load = Load(plate, back(plate), force=(0, 0, -1))
    box = ((0, 0, 0), (1, 1, 1))
    with pytest.raises(GenerativeError, match="Fixture"):
        Problem(design_space=box, fixtures=[], loads=[load])
    with pytest.raises(GenerativeError, match="Load"):
        Problem(design_space=box, fixtures=[fix], loads=[])
    with pytest.raises(GenerativeError, match="volume_fraction"):
        Problem(design_space=box, fixtures=[fix], loads=[load], volume_fraction=1.5)
    with pytest.raises(GenerativeError, match="unknown material"):
        Problem(design_space=box, fixtures=[fix], loads=[load], material="unobtainium")
    with pytest.raises(GenerativeError, match="min < max"):
        Problem(
            design_space=((0, 0, 0), (0, 1, 1)), fixtures=[fix], loads=[load]
        ).input_hash()


# -- picked faces ----------------------------------------------------------------


def _types(dag: dict) -> dict[str, str]:
    names = {v: k for k, v in dag["serializableNodes"].items()}
    return {nid: names[n["type"]] for nid, n in dag["DAG"].items()}


def test_faces_of_a_part_replay_its_operations():
    boss = Boss()
    face = FaceFinder(InPlaneFinderRule(plane=boss.xz(), distance=10.0))
    dag = show_dag(_faces_part(boss, face, "load"), with_source=False)
    types = _types(dag)
    root = dag["DAG"][dag["rootNodeId"]]
    ops = [types[i] for i in root["deps"]["operations"]]
    # The boss's two cylinders (outer, bore cut), then the faces of that body.
    assert ops[-1] == "ExtractFaces" and len(ops) == 3
    extract = dag["DAG"][root["deps"]["operations"][-1]]
    assert "solid" not in extract["deps"]


def test_faces_of_one_operation_name_it_as_the_solid():
    plate = Plate()
    (body,) = plate.operations
    dag = show_dag(_faces_part(body, back(plate), "fix"), with_source=False)
    root = dag["DAG"][dag["rootNodeId"]]
    (op_id,) = root["deps"]["operations"]
    assert _types(dag)[op_id] == "ExtractFaces"
    assert "solid" in dag["DAG"][op_id]["deps"]


# -- spec: tessellation through the kernel ----------------------------------------


def _stl(lo, hi) -> bytes:
    """Binary STL of one triangle spanning lo..hi (bounds are all to_spec reads)."""
    data = bytearray(b"\0" * 80 + struct.pack("<I", 1))
    data += struct.pack("<3f", 0, 0, 0)
    data += struct.pack("<9f", *lo, hi[0], lo[1], lo[2], *hi)
    return bytes(data + b"\0\0")


class FakeKernel:
    """Answers download_stl by the part's name, like the kernel would tessellate it."""

    def __init__(self, bounds: dict[str, tuple]):
        self.bounds = bounds
        self.calls: list[str] = []

    def download_stl(self, *, dag):
        root = dag["DAG"][dag["rootNodeId"]]
        name = dag["DAG"][root["deps"]["name"]]["params"]["value"]
        self.calls.append(name)
        lo, hi = self.bounds.get(name, ((0, 0, 0), (1, 1, 1)))
        return _stl(lo, hi)


def test_to_spec_writes_regions_and_surface_selectors(tmp_path):
    prob = problem()
    prob.keep_in[0].name.value = "plate"
    prob.keep_in[1].name.value = "boss"
    kernel = FakeKernel({"boss": ((52, -10, -8), (75, 10, 8))})  # sticks out of the box
    spec = prob.to_spec(tmp_path, kernel=kernel)

    assert spec["domain"]["default"] == "void"
    # The domain grows to the boss; the design region stays the box.
    assert spec["domain"]["max"][0] == pytest.approx(75.5)
    kinds = [(r["kind"], r["shape"]["type"]) for r in spec["regions"]]
    assert kinds == [("design", "box"), ("solid", "stl"), ("solid", "stl")]
    assert spec["fixtures"][0]["shape"]["type"] == "surface"
    assert spec["fixtures"][0]["dofs"] == "xyz"
    assert spec["loads"][0]["shape"]["type"] == "surface"
    assert spec["loads"][0]["force"] == [0.0, 0.0, -100.0]
    assert spec["settings"]["volume_fraction"] == 0.3
    for sel in spec["fixtures"] + spec["loads"]:
        assert Path(sel["shape"]["path"]).is_file()
    assert kernel.calls == ["plate", "boss", "fixture_0", "load_0"]


def test_a_problem_body_pins_and_goes_stale(tmp_path):
    store = ArtifactStore(tmp_path / "store")
    art = store.put(fake_run(tmp_path / "run"), problem().input_hash(), {})
    body = GenerativeBody(problem(), result=art.ref, store=store)
    assert not body.stale
    (op,) = body.part("web").operations
    assert op.stale.value is False

    heavier = GenerativeBody(problem(force_z=-200.0), result=art.ref, store=store)
    assert heavier.stale
    with pytest.warns(UserWarning, match="optimized for different inputs"):
        (op,) = heavier.part("web").operations
    assert op.stale.value is True
