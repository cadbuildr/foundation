"""Generative bodies: topology-optimized parts as frozen, content-addressed checkpoints.

A generative body is described by a ``cadbuildr-topopt`` spec: a design
domain, keep-in / keep-out regions, fixtures, loads, a material and solver
settings, in mm / N / MPa. Optimizing it takes seconds to minutes, so a
model never re-optimizes while it is being built. Instead the optimized
geometry is an **artifact**, and the code pins it::

    from cadbuildr.foundation.generative import GenerativeBody

    body = GenerativeBody(spec, result="sha256:4be1…")   # pinned checkpoint
    part = body.part(name="gusset")                       # a MeshBody Part

Building the model only reads the artifact, so it is fast and
deterministic, and a solver upgrade never silently changes a released part.

**Input hash.** ``input_hash(spec)`` is the SHA-256 of the canonical spec,
with every STL region replaced by the SHA-256 of the file's bytes (moving
or renaming the file does not invalidate the result), plus the solver's
major version. Nothing about where the part is placed goes into the hash.

**Staleness.** When the pinned artifact was made from other inputs, the
part is still built from it, ``body.stale`` is ``True``, its name gets a
``" (stale)"`` suffix and a :class:`StaleGenerativeResult` warning says how
to refresh it. ``body.optimize()`` re-runs the solver warm-started from the
old density field. Bodies stop once the compliance has settled
(``settings.compliance_tol``, default :data:`SETTLED_COMPLIANCE`), so a warm
start from a nearby optimum finishes in about half the iterations of a
cold run.

**Problems from foundation geometry.** Instead of a raw spec, describe the
body with foundation objects and pick load / fixture faces with the same
FaceFinder rules Shell or Fillet use::

    from cadbuildr.foundation.generative import Fixture, GenerativeBody, Load, Problem

    problem = Problem(
        design_space=((0, -15, 0), (120, 15, 100)),       # a box, or a Part
        keep_in=[wall_boss, tip_boss],                     # Parts kept solid
        fixtures=[Fixture(wall_boss.body, FaceFinder(...))],
        loads=[Load(tip_boss.body, FaceFinder(...), force=(0, 0, -150))],
        material="PETG", voxel=1.0, volume_fraction=0.25,
    )
    body = GenerativeBody(problem, result="sha256:…")

Its input hash comes from the foundation DAG of every part and face
selection (not from their tessellation), so pinned results rebuild without a
kernel. Optimizing tessellates them through ``kernel=`` (default: the hosted
kernel-api's ``KernelApiClient`` from ``cadbuildr-cli``):
keep-in / keep-out parts as closed STL regions, picked faces (an
``ExtractFaces`` node) as ``surface`` selectors. All geometry is in the
generative body's own part coordinates.

**Artifacts** live in a local store (``$CADBUILDR_ARTIFACT_DIR``, default
``~/.cadbuildr/artifacts``) under ``sha256/<digest>/``:

- ``manifest.json``: ``input_hash``, solver version, file digests, metrics;
- ``density.bin``: the raw density field (f32, x fastest), for warm starts;
- ``body.stl``: the whole extracted solid, keep-ins included (one body);
- ``web.stl``: the same with the keep-ins cut out, down to a one-voxel stub
  where material meets them. ``part()`` draws it next to the exact keep-in
  parts, so bores and mating faces stay B-rep (results from before it
  existed have no ``web.stl`` and fall back to ``body.stl``);
- ``result.json``: the solver's full report (history, thresholded check).

``<digest>`` is the SHA-256 of the canonical manifest without its own
digest, so identical results share one artifact. ``index/<input_hash>``
points at the newest artifact for those inputs, which lets
``GenerativeBody(spec)`` without ``result=`` find a cached run.
"""

from __future__ import annotations

import copy
import hashlib
import json
import os
import shutil
import subprocess
import tempfile
import warnings
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable, Mapping

#: Major version of the solver contract. Bumping it invalidates every hash.
#: Must match the ``SOLVER_VERSION`` the ``topopt`` solver reports.
SOLVER_MAJOR = "2"

#: Files every artifact carries.
ARTIFACT_FILES = ("density.bin", "body.stl", "result.json")

#: Files an artifact carries when the solver wrote them.
OPTIONAL_FILES = ("web.stl",)

RESULT_PREFIX = "sha256:"

#: Default ``settings.compliance_tol``: stop when the relative compliance
#: change stays under 0.02 % for 5 iterations. On the shelf-bracket gusset
#: this ends within 0.2 % of an 80-iteration run's compliance.
SETTLED_COMPLIANCE = 2e-4


class GenerativeError(RuntimeError):
    """A generative body cannot be built or optimized."""


class StaleGenerativeResult(UserWarning):
    """The pinned result was optimized for different inputs."""


def _sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def _canonical(obj: Any) -> bytes:
    return json.dumps(
        obj, sort_keys=True, separators=(",", ":"), ensure_ascii=True, allow_nan=False
    ).encode("ascii")


def _resolve_stl(spec: Mapping[str, Any], base: Path) -> dict[str, Any]:
    """Copy of ``spec`` with every STL path made absolute against ``base``."""
    out = copy.deepcopy(dict(spec))
    for region in out.get("regions", []):
        shape = region.get("shape", {})
        if shape.get("type") == "stl":
            p = Path(shape["path"])
            shape["path"] = str(p if p.is_absolute() else (base / p).resolve())
    return out


def input_hash(
    spec: Mapping[str, Any], base_dir: str | os.PathLike | None = None
) -> str:
    """SHA-256 of the optimization inputs (see the module docstring).

    Relative STL paths are resolved against ``base_dir`` (default: the
    current directory).
    """
    resolved = _resolve_stl(spec, Path(base_dir or "."))
    resolved.setdefault("settings", {}).setdefault("compliance_tol", SETTLED_COMPLIANCE)
    for region in resolved.get("regions", []):
        shape = region.get("shape", {})
        if shape.get("type") == "stl":
            path = Path(shape.pop("path"))
            if not path.is_file():
                raise GenerativeError(f"{path}: STL region file not found")
            shape["sha256"] = _sha256_file(path)
    # Progress frames are an output option, never an input.
    resolved.pop("frames", None)
    return hashlib.sha256(
        _canonical({"solver_major": SOLVER_MAJOR, "spec": resolved})
    ).hexdigest()


def default_store() -> Path:
    return Path(
        os.environ.get("CADBUILDR_ARTIFACT_DIR")
        or Path.home() / ".cadbuildr" / "artifacts"
    )


def _digest_of(result: str) -> str:
    digest = (
        result[len(RESULT_PREFIX) :] if result.startswith(RESULT_PREFIX) else result
    )
    if len(digest) != 64 or any(c not in "0123456789abcdef" for c in digest):
        raise GenerativeError(
            f"result must look like 'sha256:<64 hex chars>', got {result!r}"
        )
    return digest


@dataclass(frozen=True)
class Artifact:
    """One optimized result in the store."""

    digest: str
    path: Path
    manifest: dict[str, Any]

    @property
    def ref(self) -> str:
        return RESULT_PREFIX + self.digest

    @property
    def input_hash(self) -> str:
        return self.manifest["input_hash"]

    @property
    def metrics(self) -> dict[str, Any]:
        return self.manifest.get("metrics", {})

    def file(self, name: str) -> Path:
        return self.path / name


class ArtifactStore:
    """Content-addressed local store of generative results."""

    def __init__(self, root: str | os.PathLike | None = None):
        self.root = Path(root) if root is not None else default_store()

    def get(self, result: str) -> Artifact:
        digest = _digest_of(result)
        path = self.root / "sha256" / digest
        manifest_path = path / "manifest.json"
        if not manifest_path.is_file():
            raise GenerativeError(
                f"result {RESULT_PREFIX}{digest[:12]}… is not in {self.root}. Copy the "
                "artifact folder there, or re-run GenerativeBody(spec).optimize()."
            )
        manifest = json.loads(manifest_path.read_text())
        for name, want in manifest["files"].items():
            if _sha256_file(path / name) != want:
                raise GenerativeError(
                    f"{path / name}: content does not match its manifest"
                )
        return Artifact(digest, path, manifest)

    def latest_for(self, input_hash_: str) -> Artifact | None:
        pointer = self.root / "index" / input_hash_
        if not pointer.is_file():
            return None
        try:
            return self.get(pointer.read_text().strip())
        except GenerativeError:
            return None

    def put(
        self, src_dir: Path, input_hash_: str, extra: Mapping[str, Any]
    ) -> Artifact:
        """Move a finished run (``src_dir`` with ARTIFACT_FILES) into the store."""
        names = list(ARTIFACT_FILES) + [
            n for n in OPTIONAL_FILES if (src_dir / n).is_file()
        ]
        files = {name: _sha256_file(src_dir / name) for name in names}
        manifest = {
            "kind": "cadbuildr.generative-body",
            "input_hash": input_hash_,
            "solver_major": SOLVER_MAJOR,
            "files": files,
            **extra,
        }
        digest = hashlib.sha256(_canonical(manifest)).hexdigest()
        dest = self.root / "sha256" / digest
        if not (dest / "manifest.json").is_file():
            tmp = self.root / "sha256" / f".{digest}.tmp"
            shutil.rmtree(tmp, ignore_errors=True)
            tmp.mkdir(parents=True)
            for name in names:
                shutil.copyfile(src_dir / name, tmp / name)
            (tmp / "manifest.json").write_text(
                json.dumps(manifest, indent=2, sort_keys=True)
            )
            shutil.rmtree(dest, ignore_errors=True)
            tmp.rename(dest)
        (self.root / "index").mkdir(parents=True, exist_ok=True)
        (self.root / "index" / input_hash_).write_text(RESULT_PREFIX + digest)
        return Artifact(digest, dest, manifest)


def find_solver() -> str:
    """Path of the ``topopt`` CLI: ``$CADBUILDR_TOPOPT_BIN``, else ``topopt`` on PATH."""
    explicit = os.environ.get("CADBUILDR_TOPOPT_BIN")
    if explicit:
        return explicit
    found = shutil.which("topopt")
    if not found:
        raise GenerativeError(
            "the topopt solver is not installed: put the topopt binary on PATH, "
            "or set CADBUILDR_TOPOPT_BIN to its path"
        )
    return found


def _metrics(result: Mapping[str, Any]) -> dict[str, Any]:
    final = result.get("final") or {}
    thr = result.get("thresholded") or {}
    mesh = result.get("mesh") or {}
    return {
        "iterations": result.get("iterations"),
        "converged": result.get("converged"),
        "compliance": final.get("compliance"),
        "volume_fraction": final.get("volume"),
        "max_displacement_mm": thr.get("max_displacement_mm"),
        "max_von_mises_mpa": thr.get("max_von_mises_mpa"),
        "volume_mm3": mesh.get("volume_mm3"),
        "triangles": mesh.get("triangles"),
    }


class GenerativeBody:
    """A topology-optimized body pinned to a result artifact.

    ``spec`` is a topopt spec (dict, or path to its JSON). Relative STL
    paths resolve against ``base_dir`` (default: the spec file's folder, or
    the current directory for a dict). ``result`` pins an artifact
    (``"sha256:…"``); without it the newest cached run for these exact
    inputs is used, if any.
    """

    def __init__(
        self,
        spec: "Mapping[str, Any] | str | os.PathLike | Problem",
        result: str | None = None,
        *,
        base_dir: str | os.PathLike | None = None,
        store: ArtifactStore | str | os.PathLike | None = None,
        kernel: Any = None,
    ):
        self.store = store if isinstance(store, ArtifactStore) else ArtifactStore(store)
        self.problem: Problem | None = spec if isinstance(spec, Problem) else None
        self.kernel = kernel
        self.pinned = result
        if self.problem is not None:
            self.spec = None
            self.base_dir = Path(base_dir or ".").resolve()
            self.input_hash = self.problem.input_hash()
            self.artifact = (
                self.store.get(result)
                if result
                else self.store.latest_for(self.input_hash)
            )
            return
        if isinstance(spec, (str, os.PathLike)):
            spec_path = Path(spec)
            self.spec = json.loads(spec_path.read_text())
            base = Path(base_dir) if base_dir is not None else spec_path.parent
        else:
            self.spec = copy.deepcopy(dict(spec))
            base = Path(base_dir) if base_dir is not None else Path(".")
        self.base_dir = base.resolve()
        self.spec.setdefault("settings", {}).setdefault(
            "compliance_tol", SETTLED_COMPLIANCE
        )
        self.input_hash = input_hash(self.spec, self.base_dir)
        self.artifact: Artifact | None = (
            self.store.get(result) if result else self.store.latest_for(self.input_hash)
        )

    @property
    def stale(self) -> bool:
        """True when the artifact was optimized for different inputs."""
        return self.artifact is not None and self.artifact.input_hash != self.input_hash

    @property
    def result(self) -> str | None:
        """The ``"sha256:…"`` reference to pin in code."""
        return self.artifact.ref if self.artifact else None

    def optimize(
        self,
        *,
        warm_start: bool = True,
        on_iteration: Callable[[dict[str, Any]], None] | None = None,
        solver: str | None = None,
    ) -> Artifact:
        """Run the solver for the current inputs and store the result.

        Warm-starts from the current artifact's density field when it has
        the same grid. Returns the new artifact; pin ``artifact.ref``.
        """
        if self.artifact is not None and not self.stale:
            return self.artifact
        exe = solver or find_solver()
        with tempfile.TemporaryDirectory(prefix="generative-") as tmp:
            tmp_dir = Path(tmp)
            spec_file = tmp_dir / "spec.json"
            if self.problem is not None:
                resolved = self.problem.to_spec(
                    tmp_dir / "geometry", kernel=self.kernel
                )
            else:
                resolved = _resolve_stl(self.spec, self.base_dir)
            spec_file.write_text(json.dumps(resolved))
            out = tmp_dir / "out"
            x0 = (
                self.artifact.file("density.bin")
                if (warm_start and self.artifact)
                else None
            )
            proc = self._run(exe, spec_file, out, x0, on_iteration)
            if proc.returncode != 0 and x0 is not None and "expected" in proc.stderr:
                # The grid changed (domain or voxel edit): no warm start possible.
                proc = self._run(exe, spec_file, out, None, on_iteration)
                x0 = None
            if proc.returncode != 0:
                raise GenerativeError(f"topopt failed:\n{proc.stderr.strip()[-2000:]}")
            result = json.loads((out / "result.json").read_text())
            self.artifact = self.store.put(
                out,
                self.input_hash,
                {
                    "solver_version": result.get("solver_version"),
                    "warm_started_from": self.artifact.ref if x0 is not None else None,
                    "metrics": _metrics(result),
                },
            )
        return self.artifact

    @staticmethod
    def _run(exe, spec_file, out, x0, on_iteration) -> subprocess.CompletedProcess:
        cmd = [exe, "run", str(spec_file), "--out", str(out)]
        if x0 is not None:
            cmd += ["--x0", str(x0)]
        proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True
        )
        assert proc.stdout is not None
        for line in proc.stdout:
            if on_iteration and line.startswith("{"):
                on_iteration(json.loads(line))
        stderr = proc.stderr.read() if proc.stderr else ""
        proc.wait()
        return subprocess.CompletedProcess(cmd, proc.returncode, "", stderr)

    def part(self, name: str = "generative_body", with_keep_ins: bool = False):
        """A Part whose only operation is the pinned result (a ``GenerativeResult``).

        By default the mesh is the web alone (``web.stl``): put the keep-in
        parts in the same assembly and they draw their exact faces (bores,
        mating faces) where the voxels would only approximate them.
        ``with_keep_ins=True`` gives the whole solid (``body.stl``) as one
        body, e.g. to show or export the result on its own.

        The kernel draws its mesh like a MeshBody. A stale result is still
        shown; the build then reports a ``stale_generative_result`` warning
        for the part (a badge in the viewer).
        """
        from cadbuildr.foundation.gen.models import (
            BoolParameter,
            GenerativeResult,
            MeshBody,
            Part,
            StringParameter,
        )

        if self.artifact is None:
            raise GenerativeError(
                f"no optimized result for these inputs (input_hash {self.input_hash[:12]}…). "
                "Run GenerativeBody(spec).optimize() once, then pin "
                "result=<the returned artifact.ref> in the code."
            )
        if self.stale:
            warnings.warn(
                f"{name}: result {self.artifact.ref[:19]}… was optimized for different "
                f"inputs (input_hash {self.artifact.input_hash[:12]}…, now "
                f"{self.input_hash[:12]}…). Showing the old shape; call .optimize() and "
                "pin the new result to refresh it.",
                StaleGenerativeResult,
                stacklevel=2,
            )
        web = self.artifact.file("web.stl")
        if with_keep_ins or "web.stl" not in self.artifact.manifest["files"]:
            web = self.artifact.file("body.stl")
        mesh = MeshBody(
            str(web),
            label=f"{name}@{self.artifact.digest[:12]}",
        )
        op = GenerativeResult(
            mesh=mesh,
            result=StringParameter(value=self.artifact.ref),
            input_hash=StringParameter(value=self.artifact.input_hash),
            current_hash=StringParameter(value=self.input_hash),
            stale=BoolParameter(value=self.stale),
        )
        part = Part()
        part.name.value = f"{name} (stale)" if self.stale else name
        part.add_operation(op)
        return part


# ---------------------------------------------------------------------------
# Problems from foundation geometry
# ---------------------------------------------------------------------------

#: Linear-elastic presets (MPa). Pass a name or a dict with the same keys.
MATERIALS: dict[str, dict[str, Any]] = {
    "PLA": {"name": "PLA", "youngs_modulus": 3500.0, "poisson_ratio": 0.36},
    "PETG": {"name": "PETG", "youngs_modulus": 2000.0, "poisson_ratio": 0.38},
    "AL6061": {"name": "AL6061", "youngs_modulus": 69000.0, "poisson_ratio": 0.33},
    "S235": {"name": "S235", "youngs_modulus": 210000.0, "poisson_ratio": 0.30},
}

Vec3 = tuple[float, float, float]


def _dag_hash(obj: Any) -> str:
    """SHA-256 of an object's foundation DAG, without source locations."""
    from cadbuildr.foundation.dag_utils import show_dag

    dag = show_dag(obj, with_source=False)
    return hashlib.sha256(_canonical(dag)).hexdigest()


def _faces_part(target: Any, faces: Any, label: str):
    """A Part whose body is the picked faces: what a fixture/load acts on.

    ``target`` is a solid operation (``ExtractFaces(target, faces)``) or a
    Part: then its operations are replayed and ``ExtractFaces`` without a
    solid picks faces of the finished body (holes and cuts included).
    """
    from cadbuildr.foundation.gen.models import ExtractFaces, Part

    part = Part()
    part.name.value = label
    if isinstance(target, Part):
        for op in target.operations:
            part.add_operation(op)
        part.add_operation(ExtractFaces(face_finder=faces))
    else:
        part.add_operation(ExtractFaces(target, faces))
    return part


@dataclass(frozen=True)
class Fixture:
    """Hold the faces of ``solid`` that ``faces`` (a FaceFinder) picks.

    ``solid`` is a Part (faces of its finished body, holes included) or one
    of its solid operations. ``dofs`` are the displacement components held:
    any of ``"xyz"``.
    """

    solid: Any
    faces: Any
    dofs: str = "xyz"


@dataclass(frozen=True)
class Load:
    """A total ``force`` (N), spread over the faces of ``solid`` that ``faces`` picks.

    ``solid`` is a Part or one of its solid operations, as for :class:`Fixture`.
    """

    solid: Any
    faces: Any
    force: Vec3


class Problem:
    """A generative-design problem stated with foundation geometry.

    - ``design_space``: where material may go, a box ``((x0, y0, z0), (x1, y1, z1))``
      in mm or a Part (its solid is the design region);
    - ``keep_in`` / ``keep_out``: Parts kept solid / kept empty (bosses, mating
      faces / clearances, cable channels);
    - ``fixtures`` / ``loads``: :class:`Fixture` / :class:`Load` on picked faces;
    - ``material``: a :data:`MATERIALS` name or ``{"youngs_modulus", "poisson_ratio"}``;
    - ``voxel``: grid edge (mm); ``volume_fraction``: share of the design space kept;
    - ``settings``: extra solver settings (``max_iter``, ``penal``, ``rmin`` …).

    All of it is in the generative body's part coordinates.
    """

    def __init__(
        self,
        *,
        design_space: Any,
        fixtures: list[Fixture],
        loads: list[Load],
        keep_in: list[Any] = (),
        keep_out: list[Any] = (),
        material: str | Mapping[str, Any] = "PETG",
        voxel: float = 1.0,
        volume_fraction: float = 0.3,
        settings: Mapping[str, Any] | None = None,
    ):
        if not fixtures:
            raise GenerativeError("a Problem needs at least one Fixture")
        if not loads:
            raise GenerativeError("a Problem needs at least one Load")
        if voxel <= 0:
            raise GenerativeError(f"voxel must be > 0 mm, got {voxel}")
        if not 0 < volume_fraction <= 1:
            raise GenerativeError(
                f"volume_fraction must be in (0, 1], got {volume_fraction}"
            )
        if isinstance(material, str):
            if material not in MATERIALS:
                raise GenerativeError(
                    f"unknown material {material!r}: use one of {sorted(MATERIALS)} or a dict"
                )
            material = MATERIALS[material]
        self.design_space = design_space
        self.keep_in = list(keep_in)
        self.keep_out = list(keep_out)
        self.fixtures = list(fixtures)
        self.loads = list(loads)
        self.material = dict(material)
        self.voxel = float(voxel)
        self.volume_fraction = float(volume_fraction)
        self.settings = {"compliance_tol": SETTLED_COMPLIANCE, **dict(settings or {})}
        self.settings["volume_fraction"] = self.volume_fraction

    def _box(self) -> tuple[list[float], list[float]] | None:
        ds = self.design_space
        if isinstance(ds, (tuple, list)) and len(ds) == 2:
            lo, hi = (list(map(float, c)) for c in ds)
            if any(h <= l for l, h in zip(lo, hi)):
                raise GenerativeError(f"design_space box needs min < max, got {ds}")
            return lo, hi
        return None

    def input_hash(self) -> str:
        """SHA-256 of the inputs: DAG hashes of the geometry, plus every number."""
        box = self._box()
        doc = {
            "solver_major": SOLVER_MAJOR,
            "kind": "problem",
            "design_space": (
                {"box": box} if box else {"part": _dag_hash(self.design_space)}
            ),
            "keep_in": [_dag_hash(p) for p in self.keep_in],
            "keep_out": [_dag_hash(p) for p in self.keep_out],
            "fixtures": [
                {
                    "faces": _dag_hash(_faces_part(f.solid, f.faces, "fixture")),
                    "dofs": f.dofs,
                }
                for f in self.fixtures
            ],
            "loads": [
                {
                    "faces": _dag_hash(_faces_part(l.solid, l.faces, "load")),
                    "force": [float(c) for c in l.force],
                }
                for l in self.loads
            ],
            "material": self.material,
            "voxel": self.voxel,
            "settings": self.settings,
        }
        return hashlib.sha256(_canonical(doc)).hexdigest()

    def to_spec(self, work_dir: Path, kernel: Any = None) -> dict[str, Any]:
        """Tessellate the geometry into ``work_dir`` and return the solver spec."""
        from cadbuildr.foundation.coms.kernel_api import hosted_client_module
        from cadbuildr.foundation.dag_utils import show_dag
        from cadbuildr.foundation.mixin.mesh_body_mixin import parse_stl

        client = kernel or hosted_client_module().KernelApiClient()
        work_dir.mkdir(parents=True, exist_ok=True)
        lo = [float("inf")] * 3
        hi = [float("-inf")] * 3

        def stl(obj: Any, name: str) -> str:
            try:
                data = client.download_stl(dag=show_dag(obj, with_source=False))
            except Exception as err:  # the kernel says which feature failed
                raise GenerativeError(
                    f"{name}: the kernel could not tessellate it: {err}"
                ) from err
            soup = parse_stl(data, name)
            if len(soup) == 0:
                raise GenerativeError(f"{name}: tessellated to no triangles")
            for d in range(3):
                lo[d] = min(lo[d], float(soup[:, :, d].min()))
                hi[d] = max(hi[d], float(soup[:, :, d].max()))
            path = work_dir / f"{name}.stl"
            path.write_bytes(data)
            return str(path)

        # The domain is the bounding box of everything; only the design space
        # (then the keep-ins / keep-outs on top) is anything but void.
        box = self._box()
        if box:
            for d in range(3):
                lo[d], hi[d] = box[0][d], box[1][d]
            design = {"type": "box", "min": box[0], "max": box[1]}
        else:
            design = {"type": "stl", "path": stl(self.design_space, "design_space")}
        regions = [{"kind": "design", "shape": design}]
        for i, p in enumerate(self.keep_in):
            regions.append(
                {
                    "kind": "solid",
                    "shape": {"type": "stl", "path": stl(p, f"keep_in_{i}")},
                }
            )
        for i, p in enumerate(self.keep_out):
            regions.append(
                {
                    "kind": "void",
                    "shape": {"type": "stl", "path": stl(p, f"keep_out_{i}")},
                }
            )
        fixtures = [
            {
                "shape": {
                    "type": "surface",
                    "path": stl(
                        _faces_part(f.solid, f.faces, f"fixture_{i}"), f"fixture_{i}"
                    ),
                },
                "dofs": f.dofs,
            }
            for i, f in enumerate(self.fixtures)
        ]
        loads = [
            {
                "shape": {
                    "type": "surface",
                    "path": stl(
                        _faces_part(l.solid, l.faces, f"load_{i}"), f"load_{i}"
                    ),
                },
                "force": [float(c) for c in l.force],
            }
            for i, l in enumerate(self.loads)
        ]
        # Half a voxel of margin so bodies on the domain boundary keep their skin.
        pad = 0.5 * self.voxel
        return {
            "domain": {
                "min": [c - pad for c in lo],
                "max": [c + pad for c in hi],
                "voxel": self.voxel,
                "default": "void",
            },
            "material": self.material,
            "regions": regions,
            "fixtures": fixtures,
            "loads": loads,
            "settings": self.settings,
        }
