from __future__ import annotations
from typing import Any


class AssemblyMixin:
    """Accept Part/Assembly instances in `Assembly(components=[...])`.

    `components` holds PartRoot/AssemblyRoot, so passing parts straight to the
    constructor raised raw pydantic errors. Route them through `add_component`,
    which does the conversion, exactly like the subclass pattern.
    """

    def __init__(self, *args: Any, **kwargs: Any) -> None:
        from cadbuildr.foundation.gen.models import Assembly, Part

        components = kwargs.get("components") or []
        if not any(isinstance(c, (Part, Assembly)) for c in components):
            super().__init__(*args, **kwargs)
            return
        kwargs.pop("components")
        super().__init__(*args, **kwargs)
        for component in components:
            self.add_component(component)  # type: ignore[attr-defined]
