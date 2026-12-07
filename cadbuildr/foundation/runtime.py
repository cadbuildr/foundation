"""Python side of the Foundation runtime: the extern registries.

A schema formula or method marked ``extern`` (``derive x: T = extern fn`` /
``fn m(...) = extern fn``) runs in the Rust core when it is ported there;
otherwise the core calls back into the Python function registered here under
the extern's name:

    @register_compute_fn("get_sketch_origin")      # derive extern
    def get_sketch_origin(obj, field_name, meta): ...

    @register_method_fn("add_operation_method")    # method extern
    def add_operation_method(inst, operation): ...

    @register_cast_fn("parse_length")              # @cast(fn: …)
    def parse_length(value): ...

The core calls :func:`call_compute`, :func:`invoke` and :func:`call_cast`
(installed by ``cadbuildr.foundation._core``). The names
``gen.runtime`` exported before (``run_method``, ``Computable``, …) are kept.
"""

from __future__ import annotations

import inspect
from typing import Any, Callable, Dict, Optional, Tuple

__all__ = [
    "register_compute_fn",
    "register_expand_fn",
    "register_method_fn",
    "register_cast_fn",
    "register_type",
    "Computable",
    "Expandable",
    "ParameterFieldsMixin",
    "run_compute",
    "run_method",
    "run_expand",
    "_CAST_CUSTOM",
]

_COMPUTE: Dict[str, Callable[[Any, str, dict], Any]] = {}
_EXPAND_CUSTOM: Dict[str, Callable[[Any, dict], Any]] = {}
_METHOD: Dict[str, Callable[..., Any]] = {}
_CAST_CUSTOM: Dict[str, Callable[[Any], Any]] = {}
_TYPE_REGISTRY: Dict[str, type] = {}

# fn → (accepted keyword names or None for **kwargs, first parameter name)
_SIGNATURES: Dict[Callable[..., Any], Tuple[Optional[frozenset], Optional[str]]] = {}


def register_compute_fn(name: str) -> Callable[[Callable], Callable]:
    def _wrap(fn: Callable) -> Callable:
        _COMPUTE[name] = fn
        return fn

    return _wrap


def register_method_fn(name: str) -> Callable[[Callable], Callable]:
    def _wrap(fn: Callable) -> Callable:
        _METHOD[name] = fn
        _SIGNATURES.pop(fn, None)
        return fn

    return _wrap


def register_expand_fn(name: str) -> Callable[[Callable], Callable]:
    def _wrap(fn: Callable) -> Callable:
        _EXPAND_CUSTOM[name] = fn
        return fn

    return _wrap


def register_cast_fn(name: str) -> Callable[[Callable], Callable]:
    """Register a custom casting function for ``@cast(fn: name)``."""

    def _wrap(fn: Callable) -> Callable:
        _CAST_CUSTOM[name] = fn
        return fn

    return _wrap


def register_type(name: str, type_class: type) -> None:
    """Kept for compatibility (the core knows every schema type)."""
    _TYPE_REGISTRY[name] = type_class


def _signature(fn: Callable[..., Any]) -> Tuple[Optional[frozenset], Optional[str]]:
    sig = _SIGNATURES.get(fn)
    if sig is None:
        params = list(inspect.signature(fn).parameters.values())
        first = params[0].name if params else None
        if any(p.kind is inspect.Parameter.VAR_KEYWORD for p in params):
            names = None
        else:
            names = frozenset(p.name for p in params[1:])
        sig = (names, first)
        _SIGNATURES[fn] = sig
    return sig


def invoke(fn_name: str, inst: Any, kwargs: Optional[Dict[str, Any]]) -> Any:
    """Run the Python implementation of a method extern (called by the core)."""
    fn = _METHOD.get(fn_name)
    if fn is None:
        raise ValueError(f"Method fn '{fn_name}' not registered")
    if not kwargs:
        return fn(inst)
    names, _ = _signature(fn)
    if names is not None:
        kwargs = {k: v for k, v in kwargs.items() if k in names}
    return fn(inst, **kwargs)


def run_method(
    inst: Any, fn_name: str, local_vars: Optional[Dict[str, Any]] = None
) -> Any:
    """Execute a registered method function with optional parameters."""
    return invoke(fn_name, inst, local_vars)


def call_compute(fn_name: str, obj: Any, field: str) -> Any:
    """A ``derive extern`` field computed by its Python function (called by the core)."""
    fn = _COMPUTE.get(fn_name)
    if fn is None:
        raise ValueError(
            f"Compute function '{fn_name}' not registered for field '{field}'."
        )
    return fn(obj, field, {"fn": fn_name})


def run_compute(inst: Any, field_name: str, meta: dict) -> Any:
    return call_compute(meta.get("fn") or "", inst, field_name)


def call_cast(fn_name: str, value: Any) -> Any:
    fn = _CAST_CUSTOM.get(fn_name)
    if fn is None:
        raise ValueError(f"Cast fn '{fn_name}' not registered")
    return fn(value)


def run_expand(inst: Any, expansion_dict_resolved: Optional[dict] = None) -> Any:
    """The expansion of ``inst`` (its ``expand`` field, built on first use)."""
    return inst.expand()


class Computable:
    """Marker base of node types with derived fields (``derive`` / defaults)."""

    __slots__ = ()

    def compute(self, field_name: str) -> Any:
        """Compute (and cache) a derived field now."""
        from ._core import native

        return native.compute(self, field_name)


class Expandable:
    """Marker base of node types that expand into another type (``expand``)."""

    __slots__ = ()

    def expand(self) -> Any:
        from ._core import native

        return native.expand(self)


class ParameterFieldsMixin:
    """Kept for compatibility: the core casts scalars assigned to parameter
    fields (``part.name = "x"``) itself."""

    __slots__ = ()
