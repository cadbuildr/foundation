"""``extract``: a hand-drawn part saved as an ``@part`` class of a library."""

import importlib
import json
import sys

import pytest

from cadbuildr.foundation.library.cli import main
from cadbuildr.foundation.library.extract import (
    ExtractError,
    class_source,
    extract,
    new_library_files,
)

# What the viewer sends: the part's Python with `self` for the part and the
# chosen values replaced by input names.
CODE = """sketch_1 = Sketch(self.xy())
rectangle_1 = Rectangle.from_center_and_sides(Point(sketch_1, 0, 0), width, 60)
self.add_operation(Extrusion(rectangle_1, thickness))
self.add_operation(Hole(Point(Sketch(self.xy()), 50, 0), 2.75, thickness, fastener="M5", group="hole_1"))
self.add_interface(PlaneFace(), self.add_anchor(make_anchor("top", (0, 0, thickness))))"""

INPUTS = [
    {"name": "width", "path": "new/Sketch/1:let.1", "default": 200},
    {"name": "thickness", "path": "new/Extrusion/1:op.args.1", "default": 10},
]


def _project(tmp_path, deps=()):
    proj = tmp_path / "proj"
    proj.mkdir()
    lines = ", ".join(f'"{d}"' for d in ("cadbuildr-foundation", *deps))
    (proj / "pyproject.toml").write_text(
        f'[project]\nname = "proj"\nversion = "0.1.0"\ndependencies = [{lines}]\n'
    )
    return proj


def _import(folder, module):
    sys.path.insert(0, str(folder))
    try:
        for name in list(sys.modules):
            if name == module.split(".")[0] or name.startswith(
                module.split(".")[0] + "."
            ):
                del sys.modules[name]
        return importlib.import_module(module)
    finally:
        sys.path.remove(str(folder))


def test_class_source_takes_the_inputs_and_runs_the_code():
    src = class_source("DeckPlate", CODE, INPUTS, category="Decks")
    assert '@part(category="Decks")' in src
    assert "class DeckPlate(Part):" in src
    assert "def __init__(self, width: Num() = 200, thickness: Num() = 10):" in src
    assert "        self.add_operation(Extrusion(rectangle_1, thickness))" in src
    compile(src, "deck_plate.py", "exec")


def test_class_source_replaces_the_part_variable():
    src = class_source(
        "Plate",
        "part_1.add_operation(Extrusion(Circle(Point(Sketch(part_1.xy()), 0, 0), 5), 2))",
        [],
        part_var="part_1",
    )
    assert (
        "self.add_operation(Extrusion(Circle(Point(Sketch(self.xy()), 0, 0), 5), 2))"
        in src
    )
    with pytest.raises(ExtractError):
        class_source("not a name", CODE, [])


def test_new_library_files_declare_the_entry_point():
    files = new_library_files("My Parts")
    assert (
        '[project.entry-points."cadbuildr.libraries"]\nmy_parts = "my_parts"'
        in files["pyproject.toml"]
    )
    assert 'name = "my-parts"' in files["pyproject.toml"]
    assert "my_parts/__init__.py" in files


def test_extract_into_a_new_library(tmp_path):
    # The project already depends on it: no `uv add` in the test.
    proj = _project(tmp_path, deps=("my-parts",))
    out = extract(
        {
            "new_library": {"name": "my-parts", "dir": "../my-parts"},
            "class_name": "DeckPlate",
            "category": "Decks",
            "inputs": INPUTS,
            "code": CODE,
        },
        project_dir=str(proj),
    )
    assert out["ok"] and out["item"] == "my_parts:DeckPlate"
    assert out["import"] == "from my_parts import DeckPlate"
    assert out["code"] == "deck_plate_1 = DeckPlate(width=200, thickness=10)"
    lib = tmp_path / "my-parts"
    assert (lib / "my_parts" / "deck_plate.py").exists()
    assert (lib / ".git").exists()
    assert (
        "from .deck_plate import DeckPlate"
        in (lib / "my_parts" / "__init__.py").read_text()
    )
    assert out["library"]["new"] is True and out["source"] is None

    mod = _import(lib, "my_parts.deck_plate")
    plate = mod.DeckPlate(thickness=12)
    names = [(i.anchor.name.value, i.type.value) for i in plate.interfaces]
    assert names == [("hole_1", "ScrewHole"), ("top", "PlaneFace")]
    assert json.loads(plate.interfaces[0].params.value) == {"size": "M5", "depth": 12}
    assert plate.anchor("top").frame.position == [0.0, 0.0, 12.0]

    # A second class in the same (now existing) library; a taken name is refused.
    again = extract(
        {
            "library_dir": "../my-parts",
            "class_name": "Spacer",
            "inputs": [],
            "code": "self.add_operation(Extrusion(Circle(Point(Sketch(self.xy()), 0, 0), 5), 2))",
        },
        project_dir=str(proj),
    )
    assert again["item"] == "my_parts:Spacer" and again["library"]["new"] is False
    with pytest.raises(ExtractError, match="exists"):
        extract(
            {"library_dir": "../my-parts", "class_name": "Spacer", "code": "pass"},
            project_dir=str(proj),
        )


def test_cli_extract_reports_errors_as_json(tmp_path, capsys, monkeypatch):
    proj = _project(tmp_path)
    monkeypatch.setattr(
        "sys.stdin",
        __import__("io").StringIO(json.dumps({"class_name": "X", "code": "pass"})),
    )
    main(["extract", "--project", str(proj)])
    out = json.loads(capsys.readouterr().out)
    assert out == {"ok": False, "error": "extract: give library_dir or new_library"}
