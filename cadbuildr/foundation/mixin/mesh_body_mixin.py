"""MeshBody: a closed triangle mesh as a solid node.

``MeshBody`` carries its triangles in the DAG (base64 float32 vertices +
uint32 triangle indices), so the DAG stays self-contained, like ImportStep
carries its STEP text. The kernel shows and exports the triangles directly —
no B-rep is built — which is what makes large organic bodies
(generative-design results, scans) cheap to display.

Build one from an STL file (path or open binary/text file), from arrays, or
wrap it in a Part:

    MeshBody("bracket.stl")
    MeshBody.from_arrays(vertices, triangles, label="bracket")
    Part.from_mesh("bracket.stl")
"""

from __future__ import annotations

import base64
import hashlib
import os
import struct
from pathlib import Path
from typing import Any

import numpy as np

#: Label used when the mesh has no file name.
INLINE_MESH_LABEL = "mesh"


class MeshFileError(ValueError):
    """The source is not a readable triangle mesh."""


def _read_bytes(source: Any) -> tuple[bytes, str]:
    if hasattr(source, "read"):
        data = source.read()
        label = (
            os.path.basename(str(getattr(source, "name", "") or ""))
            or INLINE_MESH_LABEL
        )
        return (data.encode("latin-1") if isinstance(data, str) else data), label
    if isinstance(source, (str, os.PathLike)):
        path = Path(source)
        try:
            return path.read_bytes(), path.name
        except OSError as exc:
            raise MeshFileError(f"{path}: cannot read the mesh file ({exc})") from exc
    raise TypeError(
        f"MeshBody needs a path, an open file or arrays, got {type(source).__name__}"
    )


def parse_stl(data: bytes, label: str = INLINE_MESH_LABEL) -> np.ndarray:
    """Triangle soup ``(m, 3, 3)`` float64 from binary or ASCII STL bytes."""
    if len(data) >= 84:
        (n,) = struct.unpack_from("<I", data, 80)
        if len(data) == 84 + 50 * n:
            rec = np.dtype(
                [("normal", "<f4", 3), ("v", "<f4", (3, 3)), ("attr", "<u2")]
            )
            return np.frombuffer(data, dtype=rec, count=n, offset=84)["v"].astype(
                np.float64
            )
    text = data.decode("latin-1")
    verts = [
        [float(x) for x in line.split()[1:4]]
        for line in text.splitlines()
        if line.strip().startswith("vertex")
    ]
    if not verts or len(verts) % 3:
        raise MeshFileError(f"{label}: not an STL file (no complete facets)")
    return np.asarray(verts, dtype=np.float64).reshape(-1, 3, 3)


def weld(soup: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Share identical corners: soup ``(m, 3, 3)`` -> (vertices, triangles)."""
    flat = np.ascontiguousarray(soup.reshape(-1, 3).astype(np.float32))
    vertices, inverse = np.unique(flat, axis=0, return_inverse=True)
    triangles = inverse.reshape(-1, 3).astype(np.uint32)
    # Drop triangles that collapsed to a point/edge after welding.
    keep = (
        (triangles[:, 0] != triangles[:, 1])
        & (triangles[:, 1] != triangles[:, 2])
        & (triangles[:, 0] != triangles[:, 2])
    )
    return vertices, triangles[keep]


def check_arrays(
    vertices: Any, triangles: Any, label: str = INLINE_MESH_LABEL
) -> tuple[np.ndarray, np.ndarray]:
    v = np.asarray(vertices, dtype=np.float32).reshape(-1, 3)
    t = np.asarray(triangles, dtype=np.int64).reshape(-1, 3)
    if len(v) == 0 or len(t) == 0:
        raise MeshFileError(f"{label}: the mesh is empty")
    if not np.all(np.isfinite(v)):
        raise MeshFileError(f"{label}: vertices must be finite numbers")
    if t.min() < 0 or t.max() >= len(v):
        raise MeshFileError(
            f"{label}: triangle indices must lie in [0, {len(v) - 1}] (got {t.min()}..{t.max()})"
        )
    return np.ascontiguousarray(v), np.ascontiguousarray(t.astype(np.uint32))


def _fields(vertices: np.ndarray, triangles: np.ndarray, label: str) -> dict[str, Any]:
    from cadbuildr.foundation.gen.models import StringParameter

    vb = vertices.astype("<f4").tobytes()
    tb = triangles.astype("<u4").tobytes()
    return {
        "vertices": StringParameter(value=base64.b64encode(vb).decode("ascii")),
        "triangles": StringParameter(value=base64.b64encode(tb).decode("ascii")),
        "sha256": StringParameter(value=hashlib.sha256(vb + tb).hexdigest()),
        "label": StringParameter(value=label),
    }


class MeshBodyMixin:
    """Constructors for ``MeshBody``: ``MeshBody(path_or_file)``, ``MeshBody.from_arrays(v, t)``."""

    def __init__(self, source: Any = None, /, **kwargs: Any) -> None:
        if source is not None:
            if "vertices" in kwargs or "triangles" in kwargs:
                raise TypeError(
                    "MeshBody: pass either an STL file or vertices=/triangles=, not both"
                )
            data, label = _read_bytes(source)
            vertices, triangles = weld(parse_stl(data, label))
            vertices, triangles = check_arrays(vertices, triangles, label)
            fields = _fields(vertices, triangles, os.path.splitext(label)[0] or label)
            if "label" in kwargs:
                fields.pop("label")
            kwargs = {**fields, **kwargs}
        elif "vertices" not in kwargs:
            raise TypeError(
                "MeshBody needs a mesh: MeshBody('part.stl'), MeshBody(open_file) "
                "or MeshBody.from_arrays(vertices, triangles)"
            )
        super().__init__(**kwargs)

    @classmethod
    def from_arrays(
        cls,
        vertices: Any,
        triangles: Any,
        label: str = INLINE_MESH_LABEL,
        **kwargs: Any,
    ):
        """A MeshBody from ``(n, 3)`` vertices (mm) and ``(m, 3)`` vertex indices."""
        v, t = check_arrays(vertices, triangles, label)
        return cls(**_fields(v, t, label), **kwargs)

    def arrays(self) -> tuple[np.ndarray, np.ndarray]:
        """``(vertices (n, 3) float32, triangles (m, 3) uint32)`` decoded from the node."""
        v = np.frombuffer(base64.b64decode(self.vertices.value), dtype="<f4")
        t = np.frombuffer(base64.b64decode(self.triangles.value), dtype="<u4")
        return v.reshape(-1, 3), t.reshape(-1, 3)

    def bounds(self) -> tuple[np.ndarray, np.ndarray]:
        """Axis-aligned ``(min, max)`` corners in part coordinates."""
        v, _ = self.arrays()
        return v.min(axis=0).astype(float), v.max(axis=0).astype(float)


def part_from_mesh(cls, source: Any, name: str | None = None):
    """``Part.from_mesh(path_or_file_or_MeshBody)``: a Part whose only operation is the mesh."""
    from cadbuildr.foundation.gen.models import MeshBody

    body = source if isinstance(source, MeshBody) else MeshBody(source)
    part = cls()
    part.name.value = name or body.label.value or "mesh_part"
    part.add_operation(body)
    return part


def install_part_from_mesh() -> None:
    """Attach ``Part.from_mesh`` (called once from ``cadbuildr.foundation``)."""
    from cadbuildr.foundation.gen.models import Part

    Part.from_mesh = classmethod(part_from_mesh)
