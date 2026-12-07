"""Kept for compatibility: the Rust core casts scalars assigned to parameter
fields (``part.name = "x"`` → ``StringParameter("x")``)."""

from cadbuildr.foundation.runtime import ParameterFieldsMixin

__all__ = ["ParameterFieldsMixin"]
