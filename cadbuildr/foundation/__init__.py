"""CADbuildr Foundation - Core types for parametric CAD (auto-generated from GraphQL schema)."""

# Re-export all generated types dynamically
from .gen.models import *
from .gen.runtime import *

# Import compute functions to register them
from . import compute_functions  # noqa: F401

# Import shape transformation methods to register them
from . import shape_methods  # noqa: F401

# Import helpers to add monkey-patched methods
from . import helpers  # noqa: F401

# Anchor patterns, rotate_deg/rotated_deg, add_anchors (monkey-patched)
from . import anchors  # noqa: F401

# Assembly linear_pattern / polar_pattern / replicate method fns
from . import assembly_patterns  # noqa: F401

# ImportStep constructors + Part.from_step (monkey-patched)
from .mixin.import_step_mixin import StepFileError, install_part_from_step

install_part_from_step()

# MeshBody constructors + Part.from_mesh (monkey-patched)
from .mixin.mesh_body_mixin import MeshFileError, install_part_from_mesh

install_part_from_mesh()

# Export PlaneFactory for backward compatibility
from .helpers import (
    PlaneFactory,
    TFHelper,
    anchor_plane,
    make_anchor,
    plane_from_normal,
    scale_about,
)

# Export pattern classes
from .pattern import (
    CircularPattern,
    RectangularPattern,
    GridLocations,
    HexLocations,
    PolarLocations,
    Locations,
)

# SDK parameter schema decorators
from .parameters import (
    Bool,
    Color,
    Enum,
    Float,
    Int,
    ParameterDescriptor,
    cadbuildr_project,
)

# DAG and WebRTC utilities
from .dag_utils import show, show_dag

# Opt-in source locations on DAG nodes (CADBUILDR_WITH_SOURCE=1 / enable())
from . import source_capture  # noqa: F401
from .sketch_ops import (
    linear_copies,
    polar_copies,
    mirror,
    mirror_point,
    extend,
    intersect,
    trim_corner,
)
from .holes import (
    ISO_METRIC_COARSE,
    tap_drill_diameter,
    clearance_diameter,
    hole_pattern,
)

# CompactPolygon / CompactPolyline compute fns, ring(), bulge helpers
from .compact import CompactProfileError, bulge_from_sweep, ring
from .placement import LoopClosureError, rotation_from_deg

# Assembly.check_interference / Part.set_extents (monkey-patched)
from .interference import (
    OBB,
    Interference,
    InterferenceError,
    PartExtents,
    check_interference,
    estimate_part_extents,
    obb_intersects,
    obb_penetration,
    set_part_extents,
)

# Public introspection: owner_of(anchor), source_of(root), component_extents(c)
from .components import ComponentExtents, component_extents, owner_of, source_of

# Typed interfaces: part.add_interface / assembly.connect / check (monkey-patched).
from . import interfaces  # noqa: F401

# Interface types at the top level too (`from cadbuildr.foundation import ScrewHole`);
# `Interface` stays the schema node, its Python base class is `interfaces.Interface`.
globals().update(
    {n: getattr(interfaces, n) for n in interfaces.types.__all__ if n not in globals()}
)

# Part.check / __checks__ hook / reports (Assembly.check recurses with them).
from .checks import Report, add_check, collect_checks, issue, part_check

if "check" not in Part.__dict__:
    setattr(Part, "check", part_check)
from .sheet_metal_materials import MATERIALS, sheet_thickness
from .coms.screenshot_framing import build_screenshot_framing, request_viewer_screenshot
from .coms.utils_webrtc import (
    set_port,
    set_broker_url,
    get_build_status,
    get_screenshot,
    wait_for_feedback,
    collect_and_display_feedback,
)


# Helpful error hints for unknown-symbol imports (PEP 562).
#
# Code generators often try `from cadbuildr.foundation import show_dag` and
# similar symbols that live in submodules (Rectangle, Point, Helix). The bare
# `cannot import name X` error gives no recovery path. This hook points them at the right
# submodule or the closest top-level match instead.
def __getattr__(name: str):
    import difflib
    import sys

    # Dunder / sunder / private lookups shortcut — no one benefits from a
    # hint for `__path__` or `_pytest_something`, and producing one for
    # every probe spams stderr during introspection.
    if name.startswith("_"):
        raise AttributeError(f"module 'cadbuildr.foundation' has no attribute {name!r}")

    # Moved to cadbuildr-cli; forwarded (with a DeprecationWarning) for now.
    if name in ("KernelApiClient", "KernelApiError"):
        from .coms import kernel_api

        return getattr(kernel_api, name)

    mod = sys.modules[__name__]

    # Search already-imported submodules for an exact symbol match.
    prefix = __name__ + "."
    found_in: list[str] = []
    for modname, module in list(sys.modules.items()):
        if modname == __name__ or not modname.startswith(prefix):
            continue
        try:
            if hasattr(module, name):
                found_in.append(modname)
        except Exception:
            continue

    # Close-match suggestions against top-level public API.
    available = [n for n in dir(mod) if not n.startswith("_")]
    close = difflib.get_close_matches(name, available, n=3, cutoff=0.6)

    hints: list[str] = []
    if found_in:
        # Prefer the shortest module path (closest to foundation root).
        found_in.sort(key=len)
        hints.append(
            "exists in submodule(s): "
            + ", ".join(f"`from {mn} import {name}`" for mn in found_in[:3])
        )
    if close:
        hints.append("close top-level names: " + ", ".join(close))
    hints.append("see the foundation-cheatsheet skill for the public API")
    hint_msg = " | ".join(hints)

    # Python's `from X import Y` machinery swallows AttributeError messages
    # and replaces them with a terse default ImportError. To make sure the
    # model actually *sees* our hint, also emit it to stderr — that survives
    # the wrap and shows up in the agent's tool output. CPython calls
    # __getattr__ twice during `from X import Y` (once for the attr lookup,
    # once after the submodule-import fallback), so dedupe via a per-process
    # set to keep stderr clean.
    _emitted: set = globals().setdefault("_cadbuildr_foundation_hint_emitted", set())
    if name not in _emitted:
        _emitted.add(name)
        try:
            sys.stderr.write(
                f"[cadbuildr.foundation] import hint for {name!r}: {hint_msg}\n"
            )
            sys.stderr.flush()
        except Exception:
            pass

    raise AttributeError(
        f"module 'cadbuildr.foundation' has no attribute {name!r}. " + hint_msg
    )
