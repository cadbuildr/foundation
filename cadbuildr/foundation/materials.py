"""The materials library: physical properties keyed by material name.

The schema ``Material`` carries a name, a colour and a transparency. Everything
physical is looked up here from that name, so a bill of materials, a beam model
and a study read density and stiffness from the same record::

    aluminium = material_properties("Aluminium 6061-T6")
    aluminium.density            # 2700.0 kg/m^3
    aluminium.young_modulus      # 68.9e9 Pa
    aluminium.require("thermal_conductivity")   # 167.0, or an error naming what is missing

    part.set_material(Material(name="6061-T6"))
    declared_material(part_root)                # "6061-T6"

All values are SI (kg/m^3, Pa, W/(m K), J/(kg K), 1/K, Pa s) and nominal
room-temperature handbook figures (ASM / MatWeb datasheets, EN 10025 / EN 10088
/ EN 573 grades, EN 1993-1-2 for the thermal properties of carbon steel; air
and water at 20 degC, 1 atm), to size and estimate, not to certify. ``None``
means the library has no figure: :meth:`MaterialProperties.require` then raises
instead of guessing. Add or override a record with :func:`register_material`.
"""

from __future__ import annotations

import re
from dataclasses import dataclass, replace
from typing import Any, Collection, Dict, Optional, Tuple

__all__ = [
    "AUTO_MATERIAL_NAME",
    "MATERIAL_LIBRARY",
    "MaterialProperties",
    "UnknownMaterial",
    "declared_material",
    "find_material",
    "material_properties",
    "register_material",
]


class UnknownMaterial(KeyError):
    """No record for this material name, or the record lacks a property."""

    def __str__(self) -> str:  # KeyError quotes its message otherwise
        return str(self.args[0]) if self.args else ""


@dataclass(frozen=True)
class MaterialProperties:
    """One material. SI units; ``None`` where the library has no figure."""

    key: str
    name: str
    density: float  # kg/m^3
    young_modulus: Optional[float] = None  # Pa
    poisson_ratio: Optional[float] = None
    yield_strength: Optional[float] = None  # Pa, 0.2 % proof stress
    ultimate_strength: Optional[float] = None  # Pa
    thermal_conductivity: Optional[float] = None  # W/(m K)
    specific_heat: Optional[float] = None  # J/(kg K)
    thermal_expansion: Optional[float] = None  # 1/K
    viscosity: Optional[float] = None  # Pa s (dynamic), fluids only
    keywords: Tuple[str, ...] = ()
    friction: Optional[float] = None  # dry kinetic coefficient, same material
    restitution: Optional[float] = None  # coefficient of restitution, same material

    def require(self, prop: str) -> float:
        """The value of ``prop``, or :class:`UnknownMaterial` when it is not recorded."""
        value = getattr(self, prop)
        if value is None:
            raise UnknownMaterial(
                f"Material {self.key!r} has no {prop} in the materials library; "
                "add it with register_material()."
            )
        return value


def _r(
    key,
    name,
    density,
    E=None,
    nu=None,
    ys=None,
    uts=None,
    thermal=(None, None, None),
    **kw,
):
    k, cp, alpha = thermal
    return MaterialProperties(
        key, name, float(density), E, nu, ys, uts, k, cp, alpha, **kw
    )


_CARBON_STEEL = (53.0, 440.0, 12e-6)  # EN 1993-1-2 at 20 degC

# fmt: off
_ALL = [
    # Steels
    _r("a36", "Structural steel ASTM A36", 7850, 200e9, 0.3, 250e6, 400e6, _CARBON_STEEL, keywords=("a36",)),
    _r("s235", "Structural steel S235JR (EN 10025-2)", 7850, 210e9, 0.3, 235e6, 360e6, _CARBON_STEEL,
       keywords=("s235", "mild steel", "a36", "structural steel", "steel")),
    _r("s275", "Structural steel S275JR (EN 10025-2)", 7850, 210e9, 0.3, 275e6, 430e6, _CARBON_STEEL, keywords=("s275",)),
    _r("s355", "Structural steel S355JR (EN 10025-2)", 7850, 210e9, 0.3, 355e6, 490e6, _CARBON_STEEL, keywords=("s355",)),
    _r("a992", "Structural steel ASTM A992", 7850, 200e9, 0.3, 345e6, 450e6, _CARBON_STEEL, keywords=("a992",)),
    _r("a500c", "Structural tube ASTM A500 Gr. C (rectangular)", 7850, 200e9, 0.3, 345e6, 427e6, _CARBON_STEEL,
       keywords=("a500",)),
    _r("dc01", "Cold-rolled steel DC01 / SAE 1008", 7870, 210e9, 0.3, 170e6, 300e6, _CARBON_STEEL,
       keywords=("dc01", "crs", "cold rolled", "1008")),
    _r("galvanized_steel", "Galvanized steel (G90)", 7870, 210e9, 0.3, 205e6, None, _CARBON_STEEL,
       keywords=("g90", "galvanized", "galvanised")),
    _r("c45", "Carbon steel C45 / 1045 (normalised)", 7850, 210e9, 0.3, 340e6, 620e6, _CARBON_STEEL,
       keywords=("c45", "1045", "ck45")),
    _r("42crmo4", "Alloy steel 42CrMo4 / 4140 (Q+T)", 7850, 210e9, 0.3, 750e6, 1000e6, (42.0, 470.0, 12e-6),
       keywords=("42crmo4", "4140", "chromoly")),
    _r("4130", "AISI 4130 chromoly steel (normalised)", 7850, 205e9, 0.29, 460e6, 560e6, keywords=("4130",)),
    _r("100cr6", "Bearing steel 100Cr6 / AISI 52100", 7830, 210e9, 0.3, keywords=("100cr6", "52100", "chrome steel")),
    _r("11smnpb30", "Free-machining steel 11SMnPb30 / 12L14", 7850, 205e9, 0.3, 300e6, 450e6, _CARBON_STEEL,
       keywords=("11smnpb30", "12l14", "free machining")),
    _r("stainless_304", "Stainless steel 1.4301 / 304 (A2)", 8000, 193e9, 0.29, 215e6, 505e6, (16.2, 500.0, 17.3e-6),
       keywords=("304", "1.4301", "a2", "stainless", "inox", "18/8")),
    _r("stainless_316", "Stainless steel 1.4401 / 316 (A4)", 8000, 193e9, 0.29, 205e6, 515e6, (16.3, 500.0, 16e-6),
       keywords=("316", "1.4401", "a4", "marine stainless")),
    # Spring wire (EN 10270-1 SH/DH, EN 10270-3 1.4310): density and E per
    # EN 13906-1 Table 2; tensile strength for ~2 mm wire (EN 10270-1 SH, EN
    # 10270-3 NS, minimum of the range).
    _r("spring_steel", "Patented spring steel wire EN 10270-1 (SH / DH)", 7850, 206e9, 0.3, None, 1980e6,
       keywords=("en 10270", "spring steel", "music wire", "piano wire")),
    _r("stainless_301", "Stainless spring steel 1.4310 / 301 (EN 10270-3)", 7900, 185e9, 0.29, None, 1900e6,
       keywords=("1.4310", "301", "stainless spring")),
    _r("gjl250", "Grey cast iron EN-GJL-250", 7200, 110e9, 0.26, None, 250e6,
       keywords=("gjl", "cast iron", "grey iron", "gg25")),
    # Aluminium
    # Blind-rivet body alloy (ISO 15977 AlA = AlMg 2.5..3.5 / EN AW-5754-type)
    _r("almg3", "Aluminium AlMg3 / EN AW-5754 (rivet bodies)", 2670, 70e9, 0.33, 80e6, 190e6,
       keywords=("almg3", "5754", "rivet aluminium")),
    _r("6061_t6", "Aluminium 6061-T6", 2700, 68.9e9, 0.33, 276e6, 310e6, (167.0, 896.0, 23.6e-6),
       keywords=("6061", "aluminium", "aluminum", "alu")),
    _r("6082_t6", "Aluminium EN AW-6082-T6", 2700, 70e9, 0.33, 260e6, 310e6, (170.0, 896.0, 23.4e-6),
       keywords=("6082", "almgsi1")),
    _r("6063_t5", "Aluminium 6063-T5 (extrusions)", 2700, 68.9e9, 0.33, 145e6, 185e6, (209.0, 900.0, 23.4e-6),
       keywords=("6063", "extrusion")),
    _r("7075_t6", "Aluminium 7075-T6", 2810, 71.7e9, 0.33, 503e6, 572e6, (130.0, 960.0, 23.6e-6),
       keywords=("7075", "ergal", "aircraft aluminium")),
    _r("5052_h32", "Aluminium 5052-H32 (sheet)", 2680, 70.3e9, 0.33, 193e6, 228e6, (138.0, 880.0, 23.8e-6),
       keywords=("5052",)),
    _r("3003_h14", "Aluminium 3003-H14 (sheet)", 2730, 68.9e9, 0.33, 145e6, None, keywords=("3003",)),
    # Copper alloys, zinc, titanium
    _r("brass_cw614n", "Free-cutting brass CW614N / C360", 8500, 97e9, 0.34, 250e6, 400e6, (115.0, 380.0, 20.5e-6),
       keywords=("brass", "cw614n", "c360", "cuzn39pb3")),
    _r("brass_c260", "Cartridge brass C260 (sheet)", 8530, 110e9, 0.375, 124e6, None, keywords=("c260", "cartridge brass")),
    _r("copper_c110", "Copper Cu-ETP / C110", 8940, 117e9, 0.34, 70e6, 220e6, (388.0, 385.0, 17e-6),
       keywords=("copper", "c110", "cu-etp")),
    _r("bronze_cusn8", "Bearing bronze CuSn8 / SAE 841 (sintered: oilite)", 8800, 110e9, 0.34, 200e6, 400e6,
       keywords=("bronze", "cusn8", "oilite")),
    _r("zinc", "Zinc (die-cast alloys)", 7140, keywords=("zinc", "zamak")),
    _r("ti6al4v", "Titanium Ti-6Al-4V (grade 5)", 4430, 113.8e9, 0.34, 880e6, 950e6, (6.7, 526.0, 8.6e-6),
       keywords=("titanium", "ti6al4v", "grade 5", "ti64")),
    _r("ti3al25v", "Titanium Ti-3Al-2.5V (grade 9, CWSR)", 4480, 100e9, 0.3, 725e6, 860e6,
       keywords=("ti3al2.5v", "3al2.5v", "grade 9")),
    # Engineering plastics (machined / moulded)
    _r("pom", "Acetal POM-C (Delrin-type)", 1410, 2.8e9, 0.35, 65e6, 67e6, keywords=("pom", "acetal", "delrin")),
    _r("pa6", "Nylon PA6 (cast / extruded)", 1140, 2.8e9, 0.39, 70e6, 80e6, keywords=("nylon", "pa6", "polyamide")),
    _r("pc", "Polycarbonate PC", 1200, 2.4e9, 0.37, 62e6, 65e6, keywords=("polycarbonate", "pc", "lexan")),
    _r("pmma", "Acrylic PMMA (cast sheet)", 1180, 3.2e9, 0.37, None, 70e6,
       keywords=("acrylic", "pmma", "perspex", "plexiglas")),
    _r("ptfe", "PTFE", 2200, 0.5e9, 0.46, 10e6, 25e6, keywords=("ptfe", "teflon")),
    _r("uhmwpe", "UHMW-PE", 930, 0.7e9, 0.46, 20e6, 40e6, keywords=("uhmw", "uhmwpe", "pe-1000")),
    # 3D-printing polymers (typical FDM part properties, along the layers)
    _r("pla", "PLA (FDM)", 1240, 3.5e9, 0.36, 50e6, 55e6, keywords=("pla",)),
    _r("petg", "PETG (FDM)", 1270, 2.1e9, None, 45e6, 50e6, keywords=("petg",)),
    _r("abs", "ABS (FDM)", 1040, 2.2e9, 0.35, 38e6, 42e6, keywords=("abs",)),
    _r("asa", "ASA (FDM)", 1070, 2e9, None, 42e6, 47e6, keywords=("asa",)),
    _r("pa_cf", "Carbon-fibre nylon PA-CF (FDM)", 1150, 6e9, None, 70e6, 80e6, keywords=("pa-cf", "pacf", "carbon nylon")),
    _r("tpu_95a", "TPU 95A (FDM)", 1210, 0.026e9, None, None, 35e6, keywords=("tpu", "flex", "95a")),
    _r("pa12_sls", "PA12 (SLS / MJF)", 1010, 1.7e9, None, None, 48e6, keywords=("pa12", "sls", "mjf")),
    _r("resin_std", "Standard photopolymer resin (SLA)", 1180, 2.2e9, None, None, 55e6,
       keywords=("resin", "sla", "photopolymer")),
    # Composites, glass, wood, elastomers
    _r("cfrp_plate", "Carbon fibre plate (quasi-isotropic CFRP)", 1550, 55e9, None, None, 600e6,
       keywords=("carbon fibre", "carbon fiber", "cfrp")),
    _r("g10", "Glass-epoxy laminate G10 / FR4", 1850, 18e9, None, None, 300e6, keywords=("g10", "fr4", "glass epoxy")),
    _r("glass", "Soda-lime glass", 2500, 70e9, 0.22, None, None, (1.0, 840.0, 9e-6), keywords=("glass",)),
    _r("plywood_birch", "Birch plywood (EN 636)", 680, 9e9, None, None, 40e6, keywords=("plywood", "birch ply")),
    _r("mdf", "MDF", 750, 3.5e9, None, None, 18e6, keywords=("mdf",)),
    _r("pine", "Pine / spruce softwood (C24)", 500, 11e9, 0.28, None, 24e6,
       keywords=("pine", "spruce", "spf", "softwood", "c24")),
    _r("osb", "OSB panel (OSB/3)", 650, 4e9, 0.25, keywords=("osb",)),
    _r("oak", "European oak (hardwood)", 750, 12e9, None, None, 50e6, keywords=("oak", "hardwood")),
    _r("beech", "Beech", 720, keywords=("beech",)),
    _r("maple", "Maple", 700, keywords=("maple",)),
    _r("ash", "Ash", 680, keywords=("ash",)),
    _r("birch", "Birch", 670, keywords=("birch",)),
    _r("walnut", "Walnut", 640, keywords=("walnut",)),
    _r("nbr_70", "Nitrile rubber NBR 70 Shore A (O-rings)", 1000, 0.006e9, 0.49, None, 15e6,
       keywords=("nbr", "nitrile", "buna")),
    _r("rubber", "Rubber (general purpose)", 1100, keywords=("rubber",)),
    # Fluids (20 degC, 1 atm)
    _r("air", "Air", 1.204, thermal=(0.0257, 1006.0, None), viscosity=1.81e-5, keywords=("air",)),
    _r("water", "Water", 998.2, thermal=(0.598, 4182.0, None), viscosity=1.002e-3, keywords=("water",)),
]
# fmt: on

# Contact properties for physics simulation (rigid-body simulators). Dry kinetic friction against the same material and restitution of
# a ball dropped on a plate of the same material: nominal handbook figures
# (Engineering ToolBox friction tables, Marks' Standard Handbook 3.2), to
# simulate, not to certify. Families share one figure; ``None`` elsewhere.
_STEELS = (
    "a36",
    "s235",
    "s275",
    "s355",
    "a992",
    "a500c",
    "dc01",
    "galvanized_steel",
    "c45",
    "42crmo4",
    "4130",
    "100cr6",
    "11smnpb30",
    "spring_steel",
)
_WOODS = (
    "plywood_birch",
    "pine",
    "oak",
    "beech",
    "maple",
    "ash",
    "birch",
    "walnut",
    "osb",
    "mdf",
)
_CONTACT: Dict[str, Tuple[Optional[float], Optional[float]]] = {
    **{k: (0.57, 0.60) for k in _STEELS},
    **{k: (0.42, 0.60) for k in ("stainless_304", "stainless_316", "stainless_301")},
    "gjl250": (0.15, 0.50),
    **{
        k: (1.40, 0.50)
        for k in (
            "almg3",
            "6061_t6",
            "6082_t6",
            "6063_t5",
            "7075_t6",
            "5052_h32",
            "3003_h14",
        )
    },
    **{k: (0.44, 0.50) for k in ("brass_cw614n", "brass_c260")},
    "copper_c110": (1.00, 0.45),
    "ptfe": (0.04, None),
    "pom": (0.25, None),
    "pa6": (0.25, None),
    "uhmwpe": (0.20, None),
    "glass": (0.40, 0.70),
    **{k: (0.40, 0.50) for k in _WOODS},
    "rubber": (1.00, 0.80),
    "nbr_70": (1.00, 0.60),
}
_ALL = [
    (
        replace(m, friction=_CONTACT[m.key][0], restitution=_CONTACT[m.key][1])
        if m.key in _CONTACT
        else m
    )
    for m in _ALL
]

MATERIAL_LIBRARY: Dict[str, MaterialProperties] = {m.key: m for m in _ALL}


def register_material(record: MaterialProperties) -> None:
    """Add or override a record. Registered records are matched before the built-ins."""
    if record.density <= 0:
        raise ValueError(
            f"density of {record.key!r} must be positive, got {record.density}"
        )
    rest = {k: v for k, v in MATERIAL_LIBRARY.items() if k != record.key}
    MATERIAL_LIBRARY.clear()
    MATERIAL_LIBRARY.update({record.key: record, **rest})


def find_material(
    name: Optional[str], among: Optional[Collection[str]] = None
) -> Optional[MaterialProperties]:
    """The record for a key (``"6061_t6"``), a name or a keyword (``"stainless
    steel A2"``, ``"Aluminium 6082"``), or ``None``. ``among`` limits the search
    to those keys.

    A grade designator (``"6082"``, ``"a2"``, ``"1.4301"``) beats a family word
    (``"aluminium"``, ``"stainless"``); then the longer keyword wins.
    """
    if not name:
        return None
    text = str(name).strip().lower()
    key = text.replace("-", "_").replace(" ", "_")
    if key in MATERIAL_LIBRARY and (among is None or key in among):
        return MATERIAL_LIBRARY[key]
    padded = " " + re.sub(r"[^a-z0-9./]+", " ", text) + " "
    best: Optional[MaterialProperties] = None
    best_score: Tuple[bool, int] = (False, 0)
    for record in MATERIAL_LIBRARY.values():
        if among is not None and record.key not in among:
            continue
        for kw in record.keywords + (record.name.lower(),):
            if f" {kw} " in padded or (len(kw) > 4 and kw in padded):
                score = (any(ch.isdigit() for ch in kw), len(kw))
                if score > best_score:
                    best, best_score = record, score
    return best


def material_properties(name: Optional[str]) -> MaterialProperties:
    """The record for a material name; :class:`UnknownMaterial` when there is none."""
    record = find_material(name)
    if record is None:
        raise UnknownMaterial(
            f"Unknown material {name!r}. Add it with register_material(), or use "
            f"one of: {', '.join(MATERIAL_LIBRARY)}"
        )
    return record


# paint() names its materials Material_<n> from a process-wide counter: a
# colour, not a material.
AUTO_MATERIAL_NAME = re.compile(r"^material_\d+$", re.IGNORECASE)


def declared_material(component: Any) -> Optional[str]:
    """The material name declared on a component or its root node, or ``None``
    when it has no material or only a colour (``"default"``, a ``paint()``)."""
    material = getattr(component, "material", None) or getattr(
        component, "_material", None
    )
    name = getattr(material, "name", None)
    if not name or name == "default" or AUTO_MATERIAL_NAME.match(str(name)):
        return None
    return str(name)
