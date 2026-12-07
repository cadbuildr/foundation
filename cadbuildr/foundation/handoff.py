"""Hand a model to a consumer in this process without writing JSON.

``show_dag`` serialises a model to a JSON DAG: the form a kernel in another
process reads, and the form to export or look at. A kernel loaded in the same
Python process does not need that text. :func:`dag_handle` converts the model
once and returns a handle through which the kernel reads the nodes Foundation
already holds:

    handle = dag_handle(MyAssembly())
    handle.identity     # names this DAG and no other: a cache key
    handle.rev          # the model's revision id, "ck1:<sha-256>"
    handle.__fdn_dag__()  # PyCapsule "cadbuildr.foundation.dag.v1"

Foundation names no kernel here. A kernel binding takes any object with
``__fdn_dag__`` (the interface is specified in
``rust/foundation-core/src/dag_handle.rs``); ``cadbuildr-castiron`` does so for
the IronStream kernel (``castiron.build(obj)``).
"""

from __future__ import annotations

import json
from typing import Any, Dict

import cadbuildr_foundation_core as _native

from cadbuildr.foundation import source_capture
from cadbuildr.foundation.constants import DEFAULT_TYPE_REGISTRY

__all__ = ["dag_handle", "read_dag_handle", "rev"]


def _root(obj: Any) -> Any:
    """The object ``show_dag`` would serialise: Part/Assembly → its root."""
    from cadbuildr.foundation.gen.models import Assembly, Part

    if isinstance(obj, (Part, Assembly)):
        from cadbuildr.foundation.compute_functions import (  # pragma: allowlist secret
            _convert_component_to_root,
            _finalize_root_names,
        )

        obj = _convert_component_to_root(obj)
        _finalize_root_names(obj)
    return obj


def dag_handle(obj: Any) -> Any:
    """The DAG of ``obj`` (a Part, an Assembly or a root) as a handle.

    Node ids are the full node hashes (``show_dag`` shortens them); nodes carry
    no source locations.
    """
    with source_capture.suspended():
        return _native.dag_handle(_root(obj), DEFAULT_TYPE_REGISTRY.copy())


def read_dag_handle(handle: Any) -> Dict[str, Any]:
    """What a consumer reads through ``handle``, as a ``show_dag``-shaped dict.

    For tests and for looking at a handle. Takes any object with
    ``__fdn_dag__``.
    """
    return json.loads(_native.read_dag_handle(handle))  # type: ignore[no-any-return]


def rev(obj_or_dag: Any) -> str:
    """The revision id of a model: ``ck1:<sha-256>``.

    Two DAGs have the same id exactly when they are the same model for the
    viewer's sync check: same nodes, parameters and structure, whatever their
    node ids, key order or type-id numbering. Accepts a Foundation object, a
    handle or ``show_dag`` output.
    """
    if isinstance(obj_or_dag, dict):
        return _native.dag_rev_of_dict(obj_or_dag)  # type: ignore[no-any-return]
    if isinstance(obj_or_dag, _native.DagHandle):
        return obj_or_dag.rev  # type: ignore[no-any-return]
    with source_capture.suspended():
        return _native.dag_rev(_root(obj_or_dag), DEFAULT_TYPE_REGISTRY.copy())  # type: ignore[no-any-return]
