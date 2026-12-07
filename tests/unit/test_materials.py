"""The materials library: one record of physical properties per material name."""

import pytest

from cadbuildr.foundation import Material, Part, StringParameter
from cadbuildr.foundation.materials import (
    MATERIAL_LIBRARY,
    MaterialProperties,
    UnknownMaterial,
    declared_material,
    find_material,
    material_properties,
    register_material,
)
from cadbuildr.foundation.sheet_metal_materials import MATERIALS as SHEET_ALLOYS


def test_lookup_by_key_name_and_keyword():
    record = MATERIAL_LIBRARY["6061_t6"]
    assert material_properties("6061-T6") is record
    assert material_properties("Aluminium 6061-T6") is record
    assert material_properties("aluminium") is record
    assert (record.density, record.young_modulus) == (2700.0, 68.9e9)


def test_grade_beats_family_word():
    assert material_properties("Aluminium 6082").key == "6082_t6"
    assert material_properties("stainless steel A2").key == "stainless_304"
    assert material_properties("ASTM A36").key == "a36"
    assert find_material("A36", among={"s235"}).key == "s235"


def test_unknown_material_and_missing_property_raise():
    assert find_material("unobtainium") is None
    assert find_material(None) is None
    with pytest.raises(UnknownMaterial, match="unobtainium"):
        material_properties("unobtainium")
    with pytest.raises(UnknownMaterial, match="thermal_conductivity"):
        material_properties("PETG").require("thermal_conductivity")


def test_fluids_have_density_and_viscosity():
    air, water = material_properties("air"), material_properties("water")
    assert air.require("viscosity") == pytest.approx(1.81e-5)
    assert water.density == pytest.approx(998.2)
    assert air.young_modulus is None


def test_register_material_adds_and_overrides(monkeypatch):
    monkeypatch.setattr(
        "cadbuildr.foundation.materials.MATERIAL_LIBRARY", dict(MATERIAL_LIBRARY)
    )
    register_material(MaterialProperties("inconel_718", "Inconel 718", 8190.0, 200e9))
    assert material_properties("Inconel 718").density == 8190.0
    register_material(MaterialProperties("steel", "steel", 7700.0, keywords=("steel",)))
    assert material_properties("steel").density == 7700.0
    with pytest.raises(ValueError):
        register_material(MaterialProperties("void", "void", 0.0))


def test_declared_material_ignores_colours():
    part = Part(name=StringParameter(value="p"))
    assert declared_material(part) is None
    part.set_material(Material(name="Material_12"))  # what paint() makes
    assert declared_material(part) is None
    part.set_material(Material(name="6061-T6"))
    assert declared_material(part) == "6061-T6"


def test_sheet_metal_alloys_read_the_library():
    alloy = SHEET_ALLOYS["aluminum_6061_t6"]
    record = MATERIAL_LIBRARY["6061_t6"]
    assert alloy.density == record.density
    assert alloy.yield_strength * 1e6 == record.yield_strength
