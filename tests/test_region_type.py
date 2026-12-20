from pathlib import Path

import yaml

from seqspec.region_type import (
    LEGACY_REGION_TYPE_MAP,
    UNKNOWN_REGION_TYPE,
    is_cell_barcode,
    is_feature,
    is_index7,
    is_technical_skip,
    is_transcript,
    region_type_matches,
    region_type_terms,
    region_type_tool_label,
    upgrade_region_type,
)

REGISTRY = Path(__file__).resolve().parents[1] / "docs/region_ontology_registry.yaml"


def test_registry_legacy_map_matches_runtime_map():
    registry = yaml.safe_load(REGISTRY.read_text())

    assert registry["legacy_region_types"] == LEGACY_REGION_TYPE_MAP
    assert {term for terms in LEGACY_REGION_TYPE_MAP.values() for term in terms} <= set(
        registry["terms"]
    )


def test_region_type_matches_legacy_and_ontology_values():
    assert region_type_matches(["RGN:partition:cell"], "barcode")
    assert region_type_matches("barcode", "RGN:partition:cell")
    assert not region_type_matches(["RGN:partition:molecule"], "barcode")
    assert not region_type_matches(
        ["RGN:partition:sample", "RGN:technical:index7"], "barcode"
    )


def test_legacy_conversions_require_explicit_roles():
    for label in ("cell_bc", "cell_barcode", "cell_index"):
        assert upgrade_region_type(label) == ["RGN:partition:cell"]
    for label in ("tso", "template_switch", "TSO"):
        assert upgrade_region_type(label) == ["RGN:technical:template_switch"]
    for label in ("bc1", "bead_bc", "plate_bc", "probe", "insert", "triple_G"):
        assert upgrade_region_type(label) == [UNKNOWN_REGION_TYPE]
    assert upgrade_region_type("RGN:technical:umi") == ["RGN:technical:umi"]
    for pos in ("5", "7"):
        for label in (f"i{pos}", f"i{pos}_index"):
            assert upgrade_region_type(label) == [f"RGN:technical:index{pos}"]
            assert region_type_matches(label, f"index{pos}")
            assert not region_type_matches(label, "RGN:partition:sample")
        assert upgrade_region_type(f"index{pos}") == [
            "RGN:partition:sample",
            f"RGN:technical:index{pos}",
        ]


def test_region_type_upgrade_maps_unknown_legacy_to_unknown_term():
    assert upgrade_region_type("not_curated") == [UNKNOWN_REGION_TYPE]
    assert upgrade_region_type(["index7"]) == [
        "RGN:partition:sample",
        "RGN:technical:index7",
    ]


def test_region_type_terms_and_tool_labels_are_semantic():
    region_type = ["RGN:partition:sample", "RGN:technical:index7"]

    assert region_type_terms(region_type) == set(region_type)
    assert is_index7(region_type)
    assert region_type_tool_label(region_type) == "index7"


def test_region_type_semantic_predicates_accept_legacy_values():
    assert is_cell_barcode("barcode")
    assert is_technical_skip("truseq_read1")


def test_region_type_container_labels_do_not_gain_measure_semantics():
    assert upgrade_region_type("rna") == [UNKNOWN_REGION_TYPE]
    assert not is_transcript("rna")
    assert not is_feature("rna")
