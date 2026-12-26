"""Deprecated: the hosted kernel-api client moved to ``cadbuildr-cli``.

Foundation defines models; it does not call hosted services. Compile locally
with ``cadbuildr-castiron`` (``castiron.compile(obj, format="step")``: STEP/STL
in process, no network). For the hosted kernel-api, ``pip install 'cadbuildr-cli>=0.4.0'`` and
``from cadbuildr.cli.kernel_api import KernelApiClient`` (same API).

This module only forwards to it during the deprecation window. Without
``cadbuildr-cli`` the two names still import, so a library that imports them
at the top of a module keeps loading; using the client says what to install.
"""

from __future__ import annotations

import warnings
from typing import Any

MOVED = (
    "The kernel-api client moved out of cadbuildr-foundation. Compile locally "
    "with cadbuildr-castiron (castiron.compile(obj, format='step')), or "
    "`pip install 'cadbuildr-cli>=0.4.0'` "
    "and use `from cadbuildr.cli.kernel_api import KernelApiClient`."
)


def hosted_client_module() -> Any:
    """``cadbuildr.cli.kernel_api``, or an ImportError that says what to install."""
    try:
        from cadbuildr.cli import kernel_api
    except ImportError as exc:
        raise ImportError(MOVED) from exc
    return kernel_api


class _MissingKernelApiClient:
    """Stands in for ``KernelApiClient`` when ``cadbuildr-cli`` is not installed."""

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        raise ImportError(MOVED)


class _MissingKernelApiError(RuntimeError):
    """Stands in for ``KernelApiError`` when ``cadbuildr-cli`` is not installed."""


_MISSING = {
    "KernelApiClient": _MissingKernelApiClient,
    "KernelApiError": _MissingKernelApiError,
}


def __getattr__(name: str) -> Any:
    if name.startswith("_"):
        raise AttributeError(name)
    try:
        module = hosted_client_module()
    except ImportError:
        if name in _MISSING:
            return _MISSING[name]
        raise
    warnings.warn(
        f"cadbuildr.foundation.coms.kernel_api.{name} is deprecated: {MOVED}",
        DeprecationWarning,
        stacklevel=2,
    )
    return getattr(module, name)
