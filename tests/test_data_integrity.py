"""Regression cases for edits and lookups that must not silently lose data."""

import gzip
import json

import pytest

from seqspec.seqspec_check import seqspec_check
from seqspec.seqspec_file import (
    format_json_files,
    format_list_files,
    format_list_files_metadata,
    seqspec_file,
)
from seqspec.seqspec_index import seqspec_index
from seqspec.seqspec_insert import load_resource_payload
from seqspec.seqspec_modify import seqspec_modify
from seqspec.seqspec_split import seqspec_split
from seqspec.seqspec_upgrade import seqspec_upgrade
from seqspec.utils import load_regions, load_spec, read_local_list


def test_legacy_yaml_tags_are_not_removed_from_text():
    source = """regions:
  - !Region
    region_id: region
    name: "literal !Region and !Read text"
  - !Region
    region_id: other
    name: |-
      Use !File here.
"""
    first, second = load_regions(source)
    assert first.name == "literal !Region and !Read text"
    assert second.name == "Use !File here."


def test_unquoted_date_is_checked_as_text():
    spec = load_spec("tests/fixtures/random_with_n/spec.yaml", strict=False)
    assert spec.date == "2026-03-20"
    assert any(
        e["error_type"] == "check_schema" and e["error_object"] == "'date'"
        for e in seqspec_check(spec, filter_type="external")
    )


def test_primer_must_be_in_the_reads_modality(temp_spec):
    read = temp_spec.get_seqspec("rna")[0]
    read.primer_id = temp_spec.get_seqspec("atac")[0].primer_id
    assert any(
        e["error_type"] == "check_primer_ids_in_region_ids"
        for e in seqspec_check(temp_spec, filter_type="external")
    )


def test_upgrade_preserves_populated_resources(temp_spec):
    read = temp_spec.sequence_spec[0]
    read.files.append(read.files[0].model_copy(update={"file_id": "lane2"}))
    files = [f.model_copy() for f in read.files]
    barcode = temp_spec.get_libspec("rna").get_onlist_regions()[0]
    barcode.onlist.file_id = "barcodes"
    onlist = barcode.onlist.model_copy()
    seqspec_upgrade(temp_spec, "0.2.0")
    assert read.files == files
    assert barcode.onlist == onlist


def test_single_nested_region_is_not_a_list_wrapper():
    region = {"region_id": "parent", "regions": [{"region_id": "child"}]}
    for source in [region, [region], {"regions": [region]}]:
        [parent] = load_regions(source)
        assert parent.region_id == "parent"
        assert parent.regions[0].region_id == "child"


def test_long_inline_resource():
    data = [{"region_id": "insert", "sequence": "A" * 300}]
    assert load_resource_payload(json.dumps(data)) == data


def test_split_does_not_modify_or_alias_input(temp_spec):
    temp_spec.library_spec[0].sequence = "original"
    before = temp_spec.model_dump()
    first = seqspec_split(temp_spec)[0]
    first.sequence_spec[0].files.clear()
    first.library_spec[0].name = "changed"
    first.sequence_kit[0].name = "changed"
    assert temp_spec.model_dump() == before


def test_reset_files_keeps_read_lists_independent(temp_spec):
    a, b = temp_spec.get_seqspec("rna")
    file = a.files[0]
    a.set_files()
    b.set_files()
    a.files.append(file)
    assert not b.files


@pytest.mark.parametrize(
    "selector,attribute,key",
    [
        ("seqkit", "sequence_kit", "kit_id"),
        ("libkit", "library_kit", "kit_id"),
        ("seqprotocol", "sequence_protocol", "protocol_id"),
        ("libprotocol", "library_protocol", "protocol_id"),
    ],
)
def test_modify_shared_id_respects_modality(temp_spec, selector, attribute, key):
    entries = getattr(temp_spec, attribute)
    first = entries[0]
    first.modality = "atac"
    second = first.model_copy(update={"modality": "rna"})
    entries[:] = [first, second]
    original = first.name
    patch = {key: getattr(first, key), "name": "changed"}
    seqspec_modify(temp_spec, "rna", [patch], selector)
    assert [item.name for item in entries] == [original, "changed"]


def test_file_id_and_filename_select_same_read(temp_spec):
    r1, r2 = temp_spec.get_seqspec("rna")
    r1.files[0].file_id = "lane1-R1"
    r2.files[0].file_id = "lane1-R2"
    for token in ["lane1-R1", r1.files[0].filename]:
        assert seqspec_file(temp_spec, "rna", [token], "file") == {"rna_R1": r1.files}
        [index] = seqspec_index(temp_spec, "rna", [token], "file")
        assert index.query_id == "lane1-R1"
    assert [c.query_id for c in seqspec_index(temp_spec, "rna", [], "file")] == [
        "lane1-R1",
        "lane1-R2",
    ]
    r2.files[0].filename = "lane1-R1"
    assert list(seqspec_file(temp_spec, "rna", ["lane1-R1"], "file")) == ["rna_R1"]


def test_metadata_retains_unpaired_files_but_pairing_requires_equal_counts(temp_spec):
    files = seqspec_file(temp_spec, "rna")
    extra = files["rna_R1"][0].model_copy(update={"file_id": "extra"})
    files["rna_R1"].append(extra)
    assert "extra" in format_list_files_metadata(files, "list", "all")
    assert len(json.loads(format_json_files(files, "json", "all"))) == 3
    for fmt in ["paired", "interleaved", "index"]:
        with pytest.raises(ValueError, match="same number"):
            format_list_files(files, fmt)


def test_gzip_onlist_fallback_matches_check(temp_spec, tmp_path):
    ol = temp_spec.get_libspec("rna").get_onlist_regions()[0].onlist
    ol.url = "barcode.txt"
    ol.md5 = ""  # This synthetic list does not use the original file's checksum.
    with gzip.open(tmp_path / "barcode.txt.gz", "wt") as stream:
        stream.write("ACGT\n\n  \nTGCA\n")
    assert read_local_list(ol, str(tmp_path)) == ["ACGT", "TGCA"]


@pytest.mark.parametrize(
    "problem", ["swapped", "missing", "invalid_read", "reversed_lengths"]
)
def test_check_returns_diagnostics_for_inconsistent_structure(temp_spec, problem):
    expected = "check_region_ids_modalities"
    if problem == "swapped":
        temp_spec.library_spec.reverse()
    elif problem == "missing":
        temp_spec.library_spec.pop()
    elif problem == "invalid_read":
        temp_spec.sequence_spec[0].modality = "missing"
        expected = "check_read_modalities"
    else:
        read = temp_spec.sequence_spec[0]
        read.min_len = read.max_len + 1
        expected = "check_read_lengths"
    errors = seqspec_check(temp_spec, filter_type="external")
    assert any(e["error_type"] == expected and e["severity"] == "error" for e in errors)


def test_index_rev_reverses_order_not_coordinates(temp_spec):
    forward = seqspec_index(temp_spec, "rna", ["rna_R1"], "read")
    reverse = seqspec_index(temp_spec, "rna", ["rna_R1"], "read", rev=True)
    assert len(forward[0].rcv) > 1
    assert reverse[0].rcv == forward[0].rcv[::-1]
    assert reverse[0].strand == forward[0].strand


def test_legacy_onlist_missing_id_gets_filename():
    spec = load_spec("tests/fixtures/legacy_0_2_missing_fields.yaml", strict=False)
    seqspec_upgrade(spec, "0.2.0")
    ol = spec.get_libspec("rna").get_onlist_regions()[0].onlist
    assert ol.file_id == "whitelist.txt.gz"
    assert ol.md5 == "abc123"


def test_schema_checks_conditional_sequences_and_exclusive_minimum():
    spec = load_spec("tests/fixtures/onlist_issue_68/spec.yaml")
    spec.sequence_spec[0].max_len = 0
    spec.library_spec[0].regions[-1].sequence = "Q!"
    diagnostics = seqspec_check(spec, filter_type="external")
    fields = {
        e["error_object"] for e in diagnostics if e["error_type"] == "check_schema"
    }
    assert {"'max_len'", "'sequence'"} <= fields
