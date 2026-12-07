"""Cases for ``Part.paint``: named colors (both gray spellings, case, spaces),
hex strings, RGB lists in [0, 1] and [0, 255], clamping, NaN, a name added to
``DEFAULT_COLORS`` at runtime, and every error. Prints ``{case: result}``."""

import json

from cadbuildr.foundation import Part
from cadbuildr.foundation.constants import DEFAULT_COLORS
from cadbuildr.foundation.dag_utils import show_dag

out = {}


def case(name, color, transparency=None):
    p = Part()
    try:
        r = p.paint(color) if transparency is None else p.paint(color, transparency)
        m = p.__dict__["_material"]
        out[name] = {
            "ret": r,
            "name": m.name,
            "diffuse": [repr(c) for c in m.options.diffuse_color],
            "transparency": repr(m.options.transparency),
            "dag": json.dumps(show_dag(p), sort_keys=True),
        }
    except Exception as e:  # noqa: BLE001 - the error is the result
        out[name] = f"{type(e).__name__}: {e}"


case("orange", "orange")
case("Orange_spaces", "  Orange ")
case("gray_spelling", "dark_gray")
case("grey_spelling", "light_bluish_grey")
case("red_ints", "red")
case("hex6", "#212121")
case("hex6_nohash", "a0B1c2")
case("hex3", "#abc")
case("hex_bad", "#abcd")
case("unknown", "not_a_color")
case("unicode", "orangé")
case("rgb_unit", [0.1, 0.2, 0.3])
case("rgb_255", [255, 128, 0])
case("rgb_clamp", [-0.5, 0.5, 1.0])
case("rgb_mixed_over", [0.5, 2, 0.5])
case("rgb_nan", [float("nan"), 0.5, 0.5])
case("rgb_tuple", (0.2, 0.4, 0.6))
case("rgb_two", [0.1, 0.2])
case("rgb_bad", [0.1, "x", 0.2])
case("rgb_str_numbers", ["0.1", "0.2", "0.3"])
case("not_a_color_type", 42)
case("transparency_int", "blue", 1)
case("transparency_str", "blue", "0.25")
case("transparency_bad", "blue", "opaque")
case("transparency_bool", "blue", True)
DEFAULT_COLORS["my_custom"] = [0.11, 0.22, 0.33]
case("runtime_added_name", "my_custom")
print(json.dumps(out, sort_keys=True))
