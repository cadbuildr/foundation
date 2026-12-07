"""MeshBody carries a closed triangle mesh in the DAG (generative-design results)."""

import base64
import hashlib
import io
import struct

import numpy as np
import pytest

from cadbuildr.foundation import MeshBody, MeshFileError, Part
from cadbuildr.foundation.dag_utils import show_dag

# Unit tetrahedron, outward counter-clockwise faces.
VERTS = np.array([[0, 0, 0], [1, 0, 0], [0, 1, 0], [0, 0, 1]], dtype=np.float32)
TRIS = np.array([[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]], dtype=np.uint32)


def binary_stl(verts, tris) -> bytes:
    out = bytearray(b"\0" * 80) + struct.pack("<I", len(tris))
    for t in tris:
        out += struct.pack("<3f", 0, 0, 0)
        for i in t:
            out += struct.pack("<3f", *verts[i])
        out += b"\0\0"
    return bytes(out)


def ascii_stl(verts, tris) -> str:
    lines = ["solid tet"]
    for t in tris:
        lines += ["facet normal 0 0 0", "outer loop"]
        lines += [f"vertex {x} {y} {z}" for x, y, z in (verts[i] for i in t)]
        lines += ["endloop", "endfacet"]
    return "\n".join(lines + ["endsolid tet"])


def test_from_arrays_roundtrip():
    body = MeshBody.from_arrays(VERTS, TRIS, label="tet")
    v, t = body.arrays()
    assert np.array_equal(v, VERTS) and np.array_equal(t, TRIS)
    assert body.label.value == "tet"
    raw = VERTS.astype("<f4").tobytes() + TRIS.astype("<u4").tobytes()
    assert body.sha256.value == hashlib.sha256(raw).hexdigest()


def test_reads_binary_stl_and_welds_corners(tmp_path):
    path = tmp_path / "tet.stl"
    path.write_bytes(binary_stl(VERTS, TRIS))
    body = MeshBody(path)
    v, t = body.arrays()
    # 12 STL corners collapse to the 4 shared vertices.
    assert v.shape == (4, 3) and t.shape == (4, 3)
    assert body.label.value == "tet"
    # Same triangles, same orientation (as vertex-position triples).
    original = {tuple(map(tuple, VERTS[tri])) for tri in TRIS}
    rotations = lambda tri: {tri[i:] + tri[:i] for i in range(3)}  # noqa: E731
    for tri in t:
        corners = tuple(map(tuple, v[tri]))
        assert rotations(corners) & original


def test_reads_ascii_stl_from_open_files():
    text = ascii_stl(VERTS, TRIS)
    a = MeshBody(io.StringIO(text))
    b = MeshBody(io.BytesIO(text.encode()))
    assert a.sha256.value == b.sha256.value
    assert a.arrays()[1].shape == (4, 3)


@pytest.mark.parametrize(
    "verts,tris,match",
    [
        (VERTS, [[0, 1, 9]], "indices"),
        (np.zeros((0, 3)), np.zeros((0, 3)), "empty"),
        ([[0, 0, np.nan]] * 3, [[0, 1, 2]], "finite"),
    ],
)
def test_rejects_bad_arrays(verts, tris, match):
    with pytest.raises(MeshFileError, match=match):
        MeshBody.from_arrays(verts, tris)


def test_rejects_non_stl():
    with pytest.raises(MeshFileError, match="not an STL"):
        MeshBody(io.BytesIO(b"hello"))


def test_needs_a_source():
    with pytest.raises(TypeError, match="MeshBody needs a mesh"):
        MeshBody()


def test_part_from_mesh_and_dag(tmp_path):
    path = tmp_path / "bracket.stl"
    path.write_bytes(binary_stl(VERTS, TRIS))
    part = Part.from_mesh(path)
    assert part.name.value == "bracket"
    (op,) = part.operations
    assert isinstance(op, MeshBody)
    dag = show_dag(part)
    mesh_type = dag["serializableNodes"]["MeshBody"]
    (node,) = [n for n in dag["DAG"].values() if n["type"] == mesh_type]
    vb = base64.b64decode(dag["DAG"][node["deps"]["vertices"]]["params"]["value"])
    assert np.frombuffer(vb, "<f4").reshape(-1, 3).shape == (4, 3)


def test_extents_come_from_the_vertices():
    from cadbuildr.foundation import estimate_part_extents

    part = Part.from_mesh(MeshBody.from_arrays(VERTS * 10 + 5, TRIS))
    extents = estimate_part_extents(part)
    assert not extents.unknown
    (box,) = extents.boxes
    assert np.allclose(box.center, [10, 10, 10]) and np.allclose(box.half, [5, 5, 5])
