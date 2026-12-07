"""Kept for compatibility.

The DAG traversal rules this module used to register as hooks (skip the plane
factory, solve a sketch before serializing its elements, expand composite
nodes…) are built into the Rust core's converter. ``pydantic_to_dag`` ignores
its ``hooks`` argument.
"""

from __future__ import annotations

from typing import Any, Optional


def setup_foundation_hooks(registry: Optional[Any] = None) -> None:
    """No-op: the Foundation traversal rules are built into the core."""
    return None
