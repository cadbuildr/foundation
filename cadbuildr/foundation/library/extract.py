"""Save a hand-drawn part to a library (the viewer's *Save part to library*).

``python -m cadbuildr.foundation.library extract`` reads one JSON request on
stdin::

    {"library_dir": "../my-parts"            # an existing local library, or
     "new_library": {"name": "my-parts", "dir": "../my-parts"},
     "class_name": "DeckPlate", "category": "Decks", "name"?: "Deck plate",
     "inputs": [{"name": "thickness", "path": "new/Extrusion/1:args.1", "default": 10}],
     "code": "sketch_1 = Sketch(self.xy())\\n...",   # the part's Python, `self` = the part
     "part_var"?: "part_1",                          # replaced by `self` when still in the code
     "interfaces"?: [{"name", "type", "params"}],   # what the viewer saw (echoed back)
     "project"?: "."}

and writes:

* ``<import_root>/<class_snake>.py``: an ``@part`` class whose ``__init__``
  takes the inputs (``thickness: Num() = 10``) and runs ``code``;
* a new library first (``new_library``): ``pyproject.toml`` with the
  ``cadbuildr.libraries`` entry point, the package ``__init__``, a README,
  ``git init`` (no remote yet: it is added ``desktop_only``);
* the library as an editable path dependency of the project
  (``sources set <dist> {"path", "desktop_only": true}``) when the project
  does not depend on it yet.

It returns ``{ok, item, module, cls, import, code, var, library: {id, dist,
dir, import_root, new}, file, source}``: the import line and the constructor
call the viewer's code sync writes in place of the hand-drawn part.
"""

from __future__ import annotations

import json
import keyword
import os
import re
import subprocess
from pathlib import Path
from typing import Any, Dict, List, Optional

__all__ = ["extract", "class_source", "new_library_files"]


class ExtractError(ValueError):
    pass


def _ident(name: str, what: str) -> str:
    if not re.match(r"^[A-Za-z_][A-Za-z0-9_]*$", name or "") or keyword.iskeyword(name):
        raise ExtractError(f"{what} must be a Python identifier, got {name!r}")
    return name


def _snake(name: str) -> str:
    s = re.sub(r"([a-z0-9])([A-Z])", r"\1_\2", name)
    s = re.sub(r"([A-Z]+)([A-Z][a-z])", r"\1_\2", s)
    return s.lower()


def _dist_name(name: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", name.lower()).strip("-") or "parts"


def _import_root_for(dist: str) -> str:
    root = dist.replace("-", "_")
    return root if re.match(r"^[a-z_]", root) else f"lib_{root}"


def _literal(value: Any) -> str:
    if isinstance(value, bool) or value is None:
        return repr(value)
    if isinstance(value, float) and value.is_integer():
        return repr(int(value)) if abs(value) < 1e15 else repr(value)
    if isinstance(value, (int, float)):
        return repr(value)
    return json.dumps(value)


def class_source(
    class_name: str,
    code: str,
    inputs: List[Dict[str, Any]],
    category: str = "",
    name: Optional[str] = None,
    part_var: Optional[str] = None,
    imports: Optional[List[str]] = None,
) -> str:
    """The module of one ``@part`` class built from the viewer's part code
    (``imports``: extra import lines the body needs, e.g. a library's
    interface types)."""
    _ident(class_name, "class_name")
    body = code.strip("\n")
    if part_var and part_var != "self":
        body = re.sub(rf"\b{re.escape(part_var)}\b", "self", body)
    params = []
    seen = set()
    for i in inputs:
        n = _ident(str(i.get("name", "")), "input name")
        if n in seen or n == "self":
            raise ExtractError(f"input {n!r} is given twice")
        seen.add(n)
        default = i.get("default")
        hint = (
            "Num()"
            if isinstance(default, (int, float)) and not isinstance(default, bool)
            else None
        )
        params.append(
            f"{n}: {hint} = {_literal(default)}" if hint else f"{n}={_literal(default)}"
        )
    signature = ", ".join(["self", *params])
    if len(signature) > 70:
        signature = (
            "\n        self,\n" + "".join(f"        {p},\n" for p in params) + "    "
        )
    deco = [f"category={json.dumps(category or 'Parts')}"]
    if name:
        deco.append(f"name={json.dumps(name)}")
    indented = "\n".join(
        f"        {line}" if line.strip() else "" for line in body.splitlines()
    )
    doc = f"{name or class_name}: saved from the CADbuildr viewer (a hand-drawn part)."
    return (
        f'"""{doc}"""\n\n'
        "from cadbuildr.foundation import *  # noqa: F401,F403\n"
        "from cadbuildr.foundation.interfaces import *  # noqa: F401,F403\n"
        "from cadbuildr.foundation.library import Num, part\n"
        + "".join(
            f"{line.strip()}\n"
            for line in dict.fromkeys(imports or [])
            if re.match(r"^(from [\w.]+ import [\w, ]+|import [\w.]+)$", line.strip())
        )
        + "\n\n"
        f"@part({', '.join(deco)})\n"
        f"class {class_name}(Part):\n"
        f'    """{doc}"""\n\n'
        f"    def __init__({signature}):\n"
        f"{indented or '        pass'}\n"
    )


def new_library_files(name: str) -> Dict[str, str]:
    """The files of a new library package (relative path -> text)."""
    dist = _dist_name(name)
    root = _import_root_for(dist)
    lib_id = root
    return {
        "pyproject.toml": (
            "[project]\n"
            f'name = "{dist}"\n'
            'version = "0.1.0"\n'
            f'description = "CADbuildr library {name}: parts saved from the viewer"\n'
            'readme = "README.md"\n'
            'requires-python = ">=3.10"\n'
            'dependencies = ["cadbuildr-foundation"]\n\n'
            "# Library discovery (cadbuildr.foundation.library): id = import root.\n"
            '[project.entry-points."cadbuildr.libraries"]\n'
            f'{lib_id} = "{root}"\n\n'
            "[build-system]\n"
            'requires = ["hatchling>=1.27.0"]\n'
            'build-backend = "hatchling.build"\n\n'
            "[tool.hatch.build.targets.wheel]\n"
            f'packages = ["{root}"]\n'
        ),
        f"{root}/__init__.py": (
            f'"""CADbuildr library {name}: parts saved from the viewer."""\n\n'
            f"LIBRARY_NAME = {json.dumps(name)}\n"
        ),
        "README.md": (
            f"# {name}\n\n"
            "A CADbuildr library: parts saved from the viewer (*Save part to library*).\n"
            "Each part is an `@part` class in the package; projects depend on it as a\n"
            "local path library (`desktop_only` until it is pushed to a git remote).\n"
        ),
        ".gitignore": "__pycache__/\n*.egg-info/\n.venv/\n",
    }


def _library_of(folder: Path) -> Dict[str, Any]:
    from .sources import normalize, read_project

    if not (folder / "pyproject.toml").exists():
        raise ExtractError(f"{folder} is not a Python project (no pyproject.toml)")
    proj = read_project(folder)
    eps = proj.get("entry_points") or {}
    if not eps:
        raise ExtractError(
            f'{folder} declares no [project.entry-points."cadbuildr.libraries"]: not a CADbuildr library'
        )
    lib_id, root = next(iter(eps.items()))
    return {
        "id": lib_id,
        "import_root": root,
        "dist": normalize(proj.get("name") or lib_id),
    }


def _git(folder: Path, *args: str) -> None:
    subprocess.run(
        ["git", *args], cwd=folder, check=True, capture_output=True, text=True
    )


def _git_init(folder: Path) -> None:
    if (folder / ".git").exists():
        return
    try:
        _git(folder, "init", "-q")
        _git(folder, "checkout", "-q", "-b", "main")
    except (OSError, subprocess.CalledProcessError):
        return


def _git_commit(folder: Path, message: str) -> None:
    try:
        _git(folder, "add", "-A")
        _git(
            folder,
            "-c",
            "user.name=CADbuildr",
            "-c",
            "user.email=viewer@cadbuildr.local",
            "commit",
            "-q",
            "-m",
            message,
        )
    except (OSError, subprocess.CalledProcessError):
        pass


def extract(
    request: Dict[str, Any], project_dir: Optional[str] = None
) -> Dict[str, Any]:
    from .sources import read_project, set_source

    project = Path(request.get("project") or project_dir or ".").resolve()
    class_name = _ident(str(request.get("class_name") or ""), "class_name")
    inputs = list(request.get("inputs") or [])
    code = str(request.get("code") or "")
    if not code.strip():
        raise ExtractError("extract: the part has no code")

    created = False
    if request.get("new_library"):
        spec = request["new_library"]
        name = str(spec.get("name") or "").strip()
        if not name:
            raise ExtractError("new_library needs a name")
        folder = (project / str(spec.get("dir") or f"../{_dist_name(name)}")).resolve()
        if (folder / "pyproject.toml").exists():
            raise ExtractError(
                f"{folder} already holds a project: pick it as an existing library"
            )
        folder.mkdir(parents=True, exist_ok=True)
        for rel, text in new_library_files(name).items():
            path = folder / rel
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text(text)
        _git_init(folder)
        created = True
    elif request.get("library_dir"):
        folder = (project / str(request["library_dir"])).resolve()
    else:
        raise ExtractError("extract: give library_dir or new_library")

    lib = _library_of(folder)
    package = folder / lib["import_root"].replace(".", os.sep)
    if not package.is_dir():
        raise ExtractError(f"{package} is missing: the library's import root")
    module_name = _snake(class_name)
    target = package / f"{module_name}.py"
    if target.exists() and not request.get("overwrite"):
        raise ExtractError(f"{target} exists: choose another class name")
    target.write_text(
        class_source(
            class_name,
            code,
            inputs,
            category=str(request.get("category") or ""),
            name=request.get("name"),
            part_var=request.get("part_var"),
            imports=list(request.get("imports") or []),
        )
    )
    init = package / "__init__.py"
    export = f"from .{module_name} import {class_name}  # noqa: F401\n"
    text = init.read_text() if init.exists() else ""
    if export not in text:
        init.write_text(
            text + ("" if text.endswith("\n") or not text else "\n") + export
        )
    _git_commit(folder, f"Add {class_name} (saved from the viewer)")

    # The project depends on it as an editable local folder (desktop only until pushed).
    source = None
    if lib["dist"] not in read_project(project)["dependencies"]:
        rel = os.path.relpath(folder, project)
        source = set_source(
            project,
            lib["dist"],
            {"path": rel, "desktop_only": True},
            sync=bool(request.get("sync", True)),
        )

    module = f"{lib['import_root']}.{module_name}"
    var = request.get("var") or f"{_snake(class_name)}_1"
    args = ", ".join(f"{i['name']}={_literal(i.get('default'))}" for i in inputs)
    return {
        "ok": True,
        "item": f"{lib['id']}:{class_name}",
        "module": module,
        "cls": class_name,
        "import": f"from {lib['import_root']} import {class_name}",
        "code": f"{var} = {class_name}({args})",
        "var": var,
        "inputs": {i["name"]: i.get("default") for i in inputs},
        "library": {**lib, "dir": str(folder), "new": created},
        "file": str(target),
        "source": source,
        "interfaces": request.get("interfaces") or [],
    }
