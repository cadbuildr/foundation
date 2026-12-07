"""GenerativeBody checkpoints: input hash, artifact store, staleness, warm start."""

from __future__ import annotations

import json
import shutil
import struct
import warnings
from pathlib import Path

import pytest

from cadbuildr.foundation.generative import (
    ArtifactStore,
    GenerativeBody,
    GenerativeError,
    StaleGenerativeResult,
    find_solver,
    input_hash,
)

CUBE = [
    ((0, 0, 0), (1, 1, 0), (1, 0, 0)),
    ((0, 0, 0), (0, 1, 0), (1, 1, 0)),
    ((0, 0, 1), (1, 0, 1), (1, 1, 1)),
    ((0, 0, 1), (1, 1, 1), (0, 1, 1)),
    ((0, 0, 0), (1, 0, 0), (1, 0, 1)),
    ((0, 0, 0), (1, 0, 1), (0, 0, 1)),
    ((0, 1, 0), (1, 1, 1), (1, 1, 0)),
    ((0, 1, 0), (0, 1, 1), (1, 1, 1)),
    ((0, 0, 0), (0, 0, 1), (0, 1, 1)),
    ((0, 0, 0), (0, 1, 1), (0, 1, 0)),
    ((1, 0, 0), (1, 1, 0), (1, 1, 1)),
    ((1, 0, 0), (1, 1, 1), (1, 0, 1)),
]


def write_cube_stl(path: Path, size: float = 10.0) -> Path:
    data = bytearray(b"\0" * 80 + struct.pack("<I", len(CUBE)))
    for tri in CUBE:
        data += struct.pack("<3f", 0, 0, 0)
        for v in tri:
            data += struct.pack("<3f", *(c * size for c in v))
        data += b"\0\0"
    path.write_bytes(bytes(data))
    return path


def spec(force_y: float = -100.0, stl: str | None = None) -> dict:
    s = {
        "domain": {"min": [0, 0, 0], "max": [24, 8, 8], "voxel": 1.0},
        "material": {"youngs_modulus": 2000, "poisson_ratio": 0.38},
        "fixtures": [{"shape": {"type": "box", "min": [0, 0, 0], "max": [0, 8, 8]}}],
        "loads": [
            {
                "shape": {"type": "box", "min": [24, 0, 0], "max": [24, 0, 8]},
                "force": [0, force_y, 0],
            }
        ],
        "settings": {"volume_fraction": 0.3, "max_iter": 12, "filter_radius": 1.5},
    }
    if stl:
        s["regions"] = [{"kind": "solid", "shape": {"type": "stl", "path": stl}}]
    return s


def fake_run(dir_: Path) -> Path:
    """A finished-run folder like `topopt run --out` writes, without solving."""
    dir_.mkdir(parents=True, exist_ok=True)
    write_cube_stl(dir_ / "body.stl")
    (dir_ / "density.bin").write_bytes(struct.pack("<4f", 1, 0, 1, 0))
    (dir_ / "result.json").write_text(
        json.dumps({"iterations": 3, "final": {"compliance": 1.5, "volume": 0.3}})
    )
    return dir_


# -- input hash ---------------------------------------------------------------


def test_hash_ignores_stl_location_but_tracks_its_content(tmp_path):
    (tmp_path / "a").mkdir()
    (tmp_path / "b").mkdir()
    a = write_cube_stl(tmp_path / "a" / "boss.stl")
    b = shutil.copy(a, tmp_path / "b" / "renamed.stl")
    assert input_hash(spec(stl=str(a))) == input_hash(spec(stl=str(b)))
    # Relative paths resolve against base_dir.
    assert input_hash(spec(stl="boss.stl"), base_dir=tmp_path / "a") == input_hash(
        spec(stl=str(a))
    )
    write_cube_stl(Path(b), size=11.0)
    assert input_hash(spec(stl=str(a))) != input_hash(spec(stl=str(b)))


def test_hash_tracks_loads_and_ignores_key_order():
    s = spec()
    reordered = dict(reversed(list(s.items())))
    assert input_hash(s) == input_hash(reordered)
    assert input_hash(spec(force_y=-100)) != input_hash(spec(force_y=-120))


def test_missing_stl_is_a_clear_error(tmp_path):
    with pytest.raises(GenerativeError, match="not found"):
        input_hash(spec(stl=str(tmp_path / "nope.stl")))


# -- store + staleness --------------------------------------------------------


def test_pinned_result_builds_a_mesh_part(tmp_path):
    store = ArtifactStore(tmp_path / "store")
    art = store.put(
        fake_run(tmp_path / "run"), input_hash(spec()), {"metrics": {"compliance": 1.5}}
    )
    assert art.ref.startswith("sha256:") and len(art.digest) == 64

    body = GenerativeBody(spec(), result=art.ref, store=store)
    assert not body.stale and body.result == art.ref
    with warnings.catch_warnings():
        warnings.simplefilter("error")
        part = body.part(name="gusset")
    assert part.name.value == "gusset"
    (op,) = part.operations
    assert type(op).__name__ == "GenerativeResult"
    assert op.result.value == art.ref and op.stale.value is False
    assert op.input_hash.value == op.current_hash.value == input_hash(spec())
    lo, hi = op.mesh.bounds()
    assert list(hi - lo) == [10.0, 10.0, 10.0]


def test_part_draws_the_web_unless_asked_for_the_whole_solid(tmp_path):
    store = ArtifactStore(tmp_path / "store")
    old = store.put(fake_run(tmp_path / "old"), input_hash(spec()), {})
    run = fake_run(tmp_path / "new")
    write_cube_stl(run / "web.stl", size=4.0)
    new = store.put(run, input_hash(spec()), {})
    assert "web.stl" in new.manifest["files"] and new.ref != old.ref

    def size(art, **kw):
        (op,) = (
            GenerativeBody(spec(), result=art.ref, store=store).part(**kw).operations
        )
        lo, hi = op.mesh.bounds()
        return float((hi - lo)[0])

    assert size(new) == 4.0
    assert size(new, with_keep_ins=True) == 10.0
    # A result from before web.stl existed shows its whole solid.
    assert size(old) == 10.0


def test_same_result_is_stored_once(tmp_path):
    store = ArtifactStore(tmp_path / "store")
    h = input_hash(spec())
    a = store.put(fake_run(tmp_path / "r1"), h, {})
    b = store.put(fake_run(tmp_path / "r2"), h, {})
    assert a.digest == b.digest
    assert len(list((tmp_path / "store" / "sha256").iterdir())) == 1


def test_unpinned_body_finds_the_cached_run(tmp_path):
    store = ArtifactStore(tmp_path / "store")
    art = store.put(fake_run(tmp_path / "run"), input_hash(spec()), {})
    assert GenerativeBody(spec(), store=store).result == art.ref
    assert GenerativeBody(spec(force_y=-5), store=store).result is None


def test_changed_inputs_mark_the_result_stale(tmp_path):
    store = ArtifactStore(tmp_path / "store")
    art = store.put(fake_run(tmp_path / "run"), input_hash(spec()), {})
    body = GenerativeBody(spec(force_y=-150), result=art.ref, store=store)
    assert body.stale
    with pytest.warns(StaleGenerativeResult, match="optimized for different inputs"):
        part = body.part(name="gusset")
    assert part.name.value == "gusset (stale)"
    (op,) = part.operations
    # The DAG carries the flag: the kernel reports a stale_generative_result warning.
    assert op.stale.value is True
    assert op.input_hash.value == art.input_hash != op.current_hash.value


def test_no_result_explains_how_to_get_one(tmp_path):
    body = GenerativeBody(spec(), store=ArtifactStore(tmp_path / "store"))
    with pytest.raises(GenerativeError, match=r"optimize\(\)"):
        body.part()


def test_tampered_artifact_is_rejected(tmp_path):
    store = ArtifactStore(tmp_path / "store")
    art = store.put(fake_run(tmp_path / "run"), input_hash(spec()), {})
    write_cube_stl(art.file("body.stl"), size=3.0)
    with pytest.raises(GenerativeError, match="does not match"):
        store.get(art.ref)


def test_bad_reference_is_rejected(tmp_path):
    with pytest.raises(GenerativeError, match="sha256:<64 hex"):
        GenerativeBody(spec(), result="sha256:abc", store=ArtifactStore(tmp_path))


# -- with the real solver -----------------------------------------------------


def _solver_or_skip() -> str:
    try:
        return find_solver()
    except GenerativeError:
        pytest.skip("topopt solver not installed (set CADBUILDR_TOPOPT_BIN)")


def test_optimize_then_refresh_warm_starts(tmp_path):
    exe = _solver_or_skip()
    store = ArtifactStore(tmp_path / "store")
    iters: list[int] = []

    first = GenerativeBody(spec(), store=store).optimize(
        solver=exe, on_iteration=lambda st: iters.append(st["iter"])
    )
    assert iters and iters[0] == 1
    assert first.metrics["compliance"] > 0
    assert first.manifest["warm_started_from"] is None
    assert "web.stl" in first.manifest["files"]

    # Same inputs again: cache hit, no solve.
    again = GenerativeBody(spec(), store=store)
    assert again.result == first.ref and again.optimize(solver=exe) is again.artifact

    # Heavier load: the pinned result goes stale; refresh warm-starts from it.
    body = GenerativeBody(spec(force_y=-150), result=first.ref, store=store)
    assert body.stale
    refreshed = body.optimize(solver=exe)
    assert not body.stale and refreshed.ref != first.ref
    assert refreshed.manifest["warm_started_from"] == first.ref
    assert refreshed.input_hash == input_hash(spec(force_y=-150))
