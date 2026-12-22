"""Exercise the public Python API against the installed Rust extension."""

import gzip
import json
from collections import defaultdict
from itertools import count, islice
from pathlib import Path

import pytest

from seqspec import _native, region_type, seqspec_methods
from seqspec.Assay import SeqProtocol
from seqspec.auth import AuthProfile, AuthRegistry
from seqspec.File import FileInput
from seqspec.Read import ReadInput
from seqspec.Region import Region, SequenceType
from seqspec.seqspec_check import check, check_region_types, seqspec_check
from seqspec.seqspec_file import (
    format_json_files,
    format_list_files,
    format_list_files_metadata,
    list_files_by_read_id,
    seqspec_file,
)
from seqspec.seqspec_find import (
    find_by_file_id,
    find_by_read_id,
    find_by_region_id,
    find_by_region_type,
    seqspec_find,
)
from seqspec.seqspec_format import seqspec_format
from seqspec.seqspec_index import (
    Coordinate,
    compute_relative,
    filter_differences,
    filter_groupby_region_type,
    filter_index_no_overlap,
    format_index,
    format_splitcode_row,
    get_coordinate_by_read_id,
    get_coordinate_by_region_id,
    get_index_by_file_ids,
    get_index_by_read_ids,
    get_index_by_region_ids,
    groupby_region_id,
    groupby_region_type,
    seqspec_index,
)
from seqspec.seqspec_info import (
    format_info,
    format_library_spec,
    format_meta,
    format_modalities,
    format_sequence_spec,
    seqspec_info,
    seqspec_info_library_spec,
    seqspec_info_meta,
    seqspec_info_modalities,
    seqspec_info_sequence_spec,
)
from seqspec.seqspec_init import seqspec_init
from seqspec.seqspec_modify import seqspec_modify, seqspec_modify_read
from seqspec.seqspec_onlist import (
    get_onlist_urls,
    get_onlists,
    join_multi_onlist,
    join_onlist_contents,
    join_onlists_and_save,
    join_product_onlist,
)
from seqspec.seqspec_print import choose_callout_lane, print_seqspec_ascii
from seqspec.seqspec_print_html import build_modality_view
from seqspec.seqspec_split import seqspec_split
from seqspec.seqspec_upgrade import seqspec_upgrade
from seqspec.seqspec_version import format_version, seqspec_version
from seqspec.utils import load_spec

pytestmark = pytest.mark.skipif(_native.core is None, reason="build the wheel first")


def test_print_preserves_leaf_references_and_missing_primer_behavior():
    spec = load_spec("tests/fixtures/spec.yaml")
    leaf = spec.get_libspec("rna").get_leaves()[0]
    leaf.sequence_type = SequenceType.FIXED
    read = spec.get_seqspec("rna")[0]
    read.primer_id = "missing"
    view = build_modality_view(spec, "rna")
    first = view["regions"][0]
    assert first["sequence_type"] == str(SequenceType.FIXED)
    assert any(first is row for row in view["region_nodes"])
    assert not any(r["read_id"] == read.read_id for r in view["reads"])
    with pytest.raises(IndexError):
        print_seqspec_ascii(spec)


def test_print_mutates_only_the_selected_lane():
    lanes = [20.0, 0.0]
    assert choose_callout_lane(5, "abc", lanes) == (1, 9.0)
    assert lanes == pytest.approx([20.0, 21.3])


def test_auth_uses_live_profiles_and_never_reports_values(monkeypatch):
    profile = AuthProfile(["example.test"], "basic", "TEST_USER", "TEST_PASS")
    registry = AuthRegistry({"path": None}, {"z": profile})
    url = "https://EXAMPLE.TEST/spec"
    monkeypatch.setenv("TEST_USER", "fixture-user")
    monkeypatch.delenv("TEST_PASS", raising=False)
    with pytest.raises(ValueError, match="requires env var 'TEST_PASS'"):
        registry.resolve_requests_auth(url)
    monkeypatch.setenv("TEST_PASS", "fixture-password")
    assert registry.resolve_requests_auth(url) == ("fixture-user", "fixture-password")
    assert "fixture-" not in str(registry.resolve_summary(url))
    registry.profiles["a"] = profile
    with pytest.raises(
        ValueError, match="multiple auth profiles match host 'example.test': z, a"
    ):
        registry.resolve_profile("example.test")
    assert registry.resolve_profile("example.test", "z")[1] is profile
    profile.hosts.clear()
    assert registry.resolve_requests_auth(url) is None


def test_init_preserves_model_defaults_and_insertion_identity():
    draft = seqspec_init("test", "", "", "", ["rna", "rna"])
    root, other = draft.library_spec
    assert root.max_len == 1024 and root is not other
    assert draft.sequence_protocol is None
    read = ReadInput(read_id="R1").to_read()
    draft.insert_reads([read], "rna", after="absent")
    assert draft.sequence_spec[0] is read and read.modality == "rna"
    with pytest.raises(ValueError, match="No region with id 'absent'"):
        draft.insert_regions([other], "rna", after="absent")
    assert not root.regions


def test_upgrade_updates_existing_models_and_preserves_files():
    spec = load_spec("tests/fixtures/spec.yaml")
    root = spec.library_spec[0]
    read, other = spec.sequence_spec[:2]
    files = other.files
    read.files.clear()
    assert seqspec_upgrade(spec, "0.2.0") is spec
    assert spec.library_spec[0] is root and isinstance(root.region_type, list)
    assert read.files[0].file_id == read.read_id and other.files is files
    before = spec.to_YAML()
    assert seqspec_upgrade(spec, "0.5.0").to_YAML() == before
    with pytest.raises(ValueError, match="Unsupported version"):
        seqspec_upgrade(spec, "future")
    assert spec.to_YAML() == before


def test_modify_region_returns_shallow_copy_and_keeps_read_edits_atomic():
    spec = load_spec("tests/fixtures/spec.yaml")
    root = spec.get_libspec("rna")
    result = seqspec_modify(
        spec, "rna", [{"region_id": "rna", "name": "new"}], "region"
    )
    assert result is not spec and result.get_libspec("rna") is root
    assert root.name == "new"
    read = spec.get_seqspec("rna")[0]
    before = read.model_dump()
    patch = ReadInput(
        read_id=read.read_id, name="new", files=[FileInput(filename="R1.fq")]
    )
    patch.files[0].filesize = "invalid"
    with pytest.raises(ValueError, match="filesize"):
        seqspec_modify_read(spec, "rna", [patch])
    assert read.model_dump() == before


def test_version_preserves_absent_version_and_missing_keys():
    spec = load_spec("tests/fixtures/spec.yaml")
    spec.seqspec_version = None
    info = seqspec_version(spec)
    assert info["file_version"] is None
    assert format_version(info).endswith("file version: None")
    with pytest.raises(KeyError, match="tool_version"):
        format_version({})


def test_split_formats_independent_copies_of_nested_models():
    spec = load_spec("tests/fixtures/spec.yaml")
    spec.get_libspec("rna").sequence = "stale"
    spec.modalities.append("rna")
    before = spec.model_dump()

    outputs = seqspec_split(spec)
    assert [part.modalities[0] for part in outputs] == spec.modalities
    rna, other = [part for part in outputs if part.modalities == ["rna"]]
    assert rna._spec_path is None
    assert rna.sequence_kit == spec.sequence_kit
    assert rna.library_protocol == spec.library_protocol
    root = rna.get_libspec("rna")
    assert root.sequence == root.get_sequence() != "stale"
    sibling_before = other.model_dump()
    assert rna.model_dump() == sibling_before

    barcode = next(r for r in root.get_leaves() if r.onlist)
    barcode.onlist.filename = "edited.txt"
    root.regions.clear()
    rna.sequence_spec[0].files[0].filename = "edited.fastq"
    rna.sequence_kit[0].name = "edited"
    rna.library_protocol.clear()
    assert spec.model_dump() == before
    assert other.model_dump() == sibling_before


def test_split_selects_reads_by_modality_in_input_order():
    spec = load_spec("tests/fixtures/spec.yaml")
    first, second = spec.get_seqspec("rna")
    second.read_id = first.read_id
    extra = first.model_copy(update={"modality": "undeclared"})
    spec.sequence_spec = [second, extra, first, second]
    outputs = seqspec_split(spec)
    rna = next(part for part in outputs if part.modalities == ["rna"])
    assert rna.sequence_spec == [second, first, second]
    assert rna.sequence_spec[0] is rna.sequence_spec[2]
    assert rna.sequence_spec[0] is not second
    assert sum(len(part.sequence_spec) for part in outputs) == 3


def test_split_reports_missing_or_mismatched_library():
    spec = load_spec("tests/fixtures/spec.yaml")
    spec.library_spec.pop()
    with pytest.raises(ValueError, match="Modality 'atac' does not exist"):
        seqspec_split(spec)
    spec.library_spec[0].region_id = None
    with pytest.raises(
        ValueError, match="region id 'None' does not correspond to modality 'protein'"
    ):
        seqspec_split(spec)


def test_split_requires_current_extension(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")
    monkeypatch.setattr(_native, "core", object())
    with pytest.raises(ImportError, match="seqspec split requires the Rust extension"):
        seqspec_split(spec)


def test_format_keeps_existing_references_and_updates_parent_lengths():
    spec = load_spec("tests/fixtures/spec.yaml")
    roots = spec.library_spec
    root = spec.get_libspec("rna")
    children = root.regions
    barcode = next(r for r in root.get_leaves() if r.onlist)
    onlist = barcode.onlist
    reads = spec.sequence_spec
    read = spec.get_seqspec("rna")[0]
    file = read.files[0]
    path = spec._spec_path
    protocol = spec.sequence_protocol[0]
    spec.sequence_protocol = [protocol, "another protocol"]
    spec.library_kit = None
    barcode.sequence_type = SequenceType.ONLIST
    barcode.min_len, barcode.max_len, barcode.sequence = 3, 5, "stale"
    root.min_len, root.max_len, root.sequence = 0, 0, ""

    assert seqspec_format(spec) is spec
    assert spec.library_spec is roots and spec.get_libspec("rna") is root
    assert root.regions is children and barcode.onlist is onlist
    assert next(r for r in root.get_leaves() if r.onlist) is barcode
    assert barcode.sequence_type is SequenceType.ONLIST and barcode.sequence == "NNN"
    assert (root.min_len, root.max_len) == root.get_len()
    assert root.sequence == root.get_sequence()
    assert spec.sequence_spec is reads and spec.get_seqspec("rna")[0] is read
    assert read.files[0] is file and spec._spec_path == path
    assert spec.sequence_protocol[0] is protocol
    assert [p.modality for p in spec.sequence_protocol[1:]] == spec.modalities
    assert spec.library_kit is None
    first = spec.to_YAML()
    assert spec.update_spec() is None
    assert spec.to_YAML() == first


def test_format_shared_leaves_and_stale_fields():
    leaf = Region(region_id="r", name="r", region_type="named", sequence_type="fixed")
    leaf.min_len, leaf.max_len = 2, 2**70
    leaf.sequence = None
    mask = leaf.model_copy(update={"sequence_type": "random", "regions": [leaf]})
    root = leaf.model_copy(update={"sequence_type": "joined", "regions": [mask, leaf]})
    root.max_len = None
    assert root.update_attr() is None
    assert leaf.sequence == "X" and mask.sequence == "XX"
    assert (root.sequence, root.min_len, root.max_len) == ("XX", 4, 2**71)
    assert {"sequence", "min_len", "max_len"} <= root.model_fields_set
    leaf.sequence = ""
    root.update_attr()
    assert root.sequence == ""
    assert mask.sequence == "XX"
    root.regions.append(root)
    with pytest.raises(RecursionError):
        root.update_attr()


def test_format_missing_extension_precedes_mutation(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")
    spec.sequence_protocol = "unexpanded"
    monkeypatch.setattr(_native, "core", object())
    with pytest.raises(ImportError, match="seqspec format requires the Rust extension"):
        seqspec_format(spec)
    assert spec.sequence_protocol == "unexpanded"


def test_methods_preserves_display_values_and_assay():
    spec = load_spec("tests/fixtures/spec.yaml")
    leaf = spec.get_libspec("rna").get_leaves()[0]
    leaf.sequence_type = SequenceType.FIXED
    spec.sequence_protocol = [
        SeqProtocol(protocol_id=None, name="test", modality="rna")
    ]
    spec.sequence_kit = None
    original = spec.model_dump()

    text = seqspec_methods.methods(spec, "rna")
    body = seqspec_methods.format_library_spec(spec, "rna")
    assert (
        text
        == f"Methods\nThe rna portion of the {spec.name} assay was generated on {spec.date}.\n    {body}"
    )
    assert body.startswith("\nLibary structure\n\n")
    assert "SequenceType.FIXED sequence" in body
    assert seqspec_methods.format_region(leaf) in body
    assert ".\n\n\nSequence structure\n\n" in body
    assert "sequenced on a None using the None sequencing kit" in body
    assert spec.model_dump() == original
    assert leaf.sequence_type is SequenceType.FIXED


def test_methods_file_numbering_and_indentation():
    spec = load_spec("tests/fixtures/spec.yaml")
    read = spec.get_seqspec("rna")[0]
    read.files.append(read.files[0].model_copy(update={"filename": "second.fq"}))
    files = "".join(
        "  " + seqspec_methods.format_read_file(f, i)
        for i, f in enumerate(read.files, 1)
    )
    assert files == "  - File 1: rna_R1_SRR18677638.fastq.gz\n  - File 2: second.fq\n"
    assert seqspec_methods.format_read(read, idx=2).endswith(f"Read 2:\n{files}")
    assert seqspec_methods.format_read(read) in seqspec_methods.methods(spec, "rna")


def test_methods_library_errors_and_missing_extension(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")
    with pytest.raises(ValueError, match="Modality 'missing' does not exist"):
        seqspec_methods.methods(spec, "missing")
    spec.library_spec.reverse()
    with pytest.raises(ValueError, match="does not correspond to modality 'protein'"):
        seqspec_methods.format_library_spec(spec, "protein")
    monkeypatch.setattr(_native, "core", object())
    with pytest.raises(
        ImportError, match="seqspec methods requires the Rust extension"
    ):
        seqspec_methods.methods(spec, "protein")


def test_info_preserves_order_and_python_types():
    spec = load_spec("tests/fixtures/spec.yaml")
    first = spec.library_spec[0].get_leaves()[0]
    first.region_type = [
        region_type.RegionType("custom"),
        region_type.RegionType("linker"),
    ]
    first.sequence_type = SequenceType.FIXED
    original = spec.model_dump()
    assert seqspec_info_modalities(spec)["modalities"] is spec.modalities
    info = seqspec_info_library_spec(spec)
    groups = info["library_spec"]
    assert list(groups) == spec.modalities
    leaf = groups["protein"][0]
    assert leaf == first.model_dump()
    assert isinstance(leaf["region_type"][0], region_type.RegionType)
    assert leaf["sequence_type"] is SequenceType.FIXED
    fields = format_library_spec(info).splitlines()[0].split("\t")
    assert fields[2] == "custom+linker"
    assert fields[4] == "SequenceType.FIXED"
    assert format_info(info, "library_spec", "json") == json.dumps(groups, indent=4)
    leaf["region_type"].clear()
    reads = seqspec_info_sequence_spec(spec)
    assert format_sequence_spec(reads).splitlines()[0].split("\t")[1] == "protein_R1"
    reads["sequence_spec"][0]["files"].clear()
    assert spec.model_dump() == original


def test_info_metadata_and_user_supplied_dictionaries():
    spec = load_spec("tests/fixtures/spec.yaml")
    spec.sequence_kit = None
    info = seqspec_info_meta(spec)
    meta = spec.model_dump(exclude={"modalities", "library_spec", "sequence_spec"})
    assert info == {"meta": meta}
    assert format_meta(info) == "\t".join(str(v) for v in meta.values())
    assert format_meta(info, "json") == json.dumps(meta, indent=4)
    custom = {"scale": 1e-6, "kits": [{"name": "100\u2009cycles"}]}
    assert format_meta({"meta": custom}) == "1e-06\t[{'name': '100\\u2009cycles'}]"
    assert format_meta({"meta": custom}, "json") == json.dumps(custom, indent=4)
    assert format_modalities({"modalities": []}) == ""
    assert format_sequence_spec({}, "unknown") == ""
    with pytest.raises(TypeError, match="sequence item 1"):
        format_modalities({"modalities": ["rna", 1]})
    with pytest.raises(KeyError, match="files"):
        format_sequence_spec({"sequence_spec": [{}]})


def test_info_reports_bad_library_and_unknown_keys():
    spec = load_spec("tests/fixtures/spec.yaml")
    spec.library_spec.reverse()
    with pytest.raises(ValueError, match="does not correspond to modality 'protein'"):
        seqspec_info(spec, "library_spec")
    assert seqspec_info(spec, "modalities") == {"modalities": spec.modalities}
    with pytest.raises(KeyError, match="Unsupported info key: bad"):
        seqspec_info(spec, "bad")
    with pytest.raises(KeyError, match="Unsupported format key: bad"):
        format_info({}, "bad")


def test_info_native_json_and_nested_input(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")
    data = seqspec_info_sequence_spec(spec)
    expected = json.dumps(data["sequence_spec"], indent=4)

    def unexpected(*args, **kwargs):
        pytest.fail("Normal spec data should use the Rust JSON formatter")

    with monkeypatch.context() as patch:
        patch.setattr(json, "dumps", unexpected)
        assert format_sequence_spec(data, "json") == expected
    recursive = []
    recursive.append(recursive)
    with pytest.raises(ValueError, match="Circular reference"):
        format_sequence_spec({"sequence_spec": recursive}, "json")
    with pytest.raises(RecursionError):
        format_sequence_spec({"sequence_spec": recursive})


def test_info_requires_current_extension(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")
    for core in (None, object()):
        monkeypatch.setattr(_native, "core", core)
        with pytest.raises(ImportError, match="seqspec info requires"):
            seqspec_info(spec, "meta")
        with pytest.raises(ImportError, match="seqspec info requires"):
            format_info({"meta": {}}, "meta")


def test_onlist_read_copies_and_region_references():
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    left, right = spec.library_spec[0].regions[1:]
    right.region_id = left.region_id
    right.onlist.file_id = left.onlist.file_id
    [copy] = get_onlists(spec, "rna", "read", "rna_read")
    assert copy == left.onlist and copy is not left.onlist
    copy.filename = "changed.txt"
    assert left.onlist.filename != copy.filename
    # Only the read selector clips to the read window.
    for selector, key in [("region", left.region_id), ("region-type", "barcode")]:
        a, b = get_onlists(spec, "rna", selector, key)
        assert a is left.onlist and b is right.onlist
    spec.sequence_spec[0].max_len += 1
    assert len(get_onlists(spec, "rna", "read", "rna_read")) == 2


def test_onlist_mapping_errors_and_library_fallback(monkeypatch):
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    with pytest.raises(IndexError) as error:
        get_onlists(spec, "rna", "read", None)
    assert str(error.value) == "read_id None not found in reads ['rna_read']"
    with pytest.raises(ValueError, match="Modality 'missing' does not exist"):
        get_onlists(spec, "missing", "read", "rna_read")
    with pytest.raises(ValueError, match="No onlist found for region primer"):
        get_onlists(spec, "rna", "region", "primer")
    spec.sequence_spec[0].primer_id = "unknown"
    with pytest.raises(IndexError, match="primer_id unknown not found"):
        get_onlists(spec, "rna", "read", "rna_read")
    left, right = spec.library_spec[0].regions[1:]
    assert get_onlists(spec, "rna", "region-type", "barcode") == [
        left.onlist,
        right.onlist,
    ]
    monkeypatch.setattr(_native, "core", None)
    with pytest.raises(ImportError, match="seqspec onlist requires"):
        get_onlists(spec, "rna", "region", "barcode_a")


def test_onlist_join_generators_preserve_order_padding_and_laziness():
    assert join_onlist_contents([], "product") == [""]
    assert join_onlist_contents([["a"], []], "product") == []
    assert join_onlist_contents([], "multi") == []
    with pytest.raises(ValueError, match="Unknown format type: invalid"):
        join_onlist_contents([], "invalid")
    product = join_product_onlist([["a", "b"]] * 64)
    assert next(product) == "a" * 64
    assert next(product) == "a" * 63 + "b"
    rows = join_multi_onlist([iter(["x"]), count()])
    assert list(islice(rows, 3)) == ["x 0", "- 1", "- 2"]


def test_onlist_save_and_errors(tmp_path):
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    a, b = get_onlists(spec, "rna", "region-type", "barcode")
    a.md5 = b.md5 = ""  # Substitute resources for first-field and gzip checks.
    (tmp_path / (a.url + ".gz")).write_bytes(
        gzip.compress(b"AAA label\n\n") + gzip.compress(b"CCC\tsecond\n")
    )
    assert get_onlist_urls([a], tmp_path) == [
        {"file_id": a.file_id, "url": str(tmp_path / a.url)}
    ]
    out = tmp_path / "out.txt"
    out.write_text("unchanged")
    with pytest.raises(FileNotFoundError):
        join_onlists_and_save([a, b], "multi", out, tmp_path)
    with pytest.raises(ValueError, match="Unknown format type"):
        join_onlists_and_save([a], "invalid", out, tmp_path)
    assert out.read_text() == "unchanged"
    with pytest.raises(FileNotFoundError) as error:
        join_onlists_and_save([a], "product", tmp_path / "missing" / "out", tmp_path)
    assert error.value.filename == str(tmp_path / "missing" / "out")
    (tmp_path / b.url).write_text("TTT\n")
    assert join_onlists_and_save([a, b], "multi", out, tmp_path) == str(out)
    assert out.read_bytes() == b"AAA TTT\nCCC -\n"


def test_onlist_checksum_precedes_join_and_does_not_overwrite_output(tmp_path):
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    a = get_onlists(spec, "rna", "region", "barcode_a")[0]
    (tmp_path / a.url).write_bytes(b"AG\nAC\n")
    out = tmp_path / "product.txt"
    out.write_text("unchanged")
    with pytest.raises(ValueError, match="onlist MD5 mismatch"):
        join_onlists_and_save([a], "product", out, tmp_path)
    assert out.read_text() == "unchanged"


def test_file_preserves_groups_and_original_references():
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    first = spec.sequence_spec[0]
    other = first.model_copy(deep=True)
    other.read_id = "second"
    other.files[0].file_id = "other"
    last = first.model_copy(deep=True)
    spec.sequence_spec.extend([other, last])

    reads = seqspec_file(spec, "rna", [])
    assert isinstance(reads, defaultdict) and reads.default_factory is list
    assert reads[first.read_id] is last.files
    assert list_files_by_read_id(spec, "rna", []) == {}
    selected = seqspec_file(spec, "rna", ["second", first.read_id, "second"])
    assert list(selected) == [first.read_id, "second"]
    assert selected[first.read_id][0] is first.files[0]
    assert selected[first.read_id][1] is last.files[0]
    assert selected["second"] is not other.files

    # A real ID wins over a filename, and unfiltered onlists win over read IDs.
    by_id = seqspec_file(spec, "rna", [first.files[0].file_id], "file")
    assert list(by_id) == [first.read_id]
    left, right = spec.library_spec[0].regions[1:]
    left.region_id = right.region_id = first.read_id
    right.region_type = "umi"
    union = seqspec_file(spec, "rna", selector="file")
    assert type(union) is dict
    assert list(union) == [first.read_id, "second"]
    assert union[first.read_id][0] is left.onlist
    assert union[first.read_id][1] is right.onlist
    left.onlist = None
    groups = seqspec_file(spec, "rna", ["barcode"], "region-type")
    assert groups[first.read_id][0] is right.onlist
    assert not seqspec_file(spec, "rna", ["umi"], "region-type")


def test_file_formats_preserve_metadata_types_and_paths():
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    groups = seqspec_file(spec, "rna", selector="region")
    item, remote = [group[0] for group in groups.values()]
    item.filesize = 1234
    item.url = "a//./\u00fc.txt"
    remote.url, remote.urltype = "https://example.invalid/b.txt", "https"
    base = Path("data")
    expected = [item.model_dump(), remote.model_dump()]
    expected[0]["url"] = str(base / item.url)
    assert format_json_files(groups, "json", "all", base, True) == json.dumps(
        expected, indent=4
    )
    sizes = json.loads(format_json_files(groups, "json", "filesize"))
    assert sizes[0] == {"file_id": item.file_id, "filesize": 1234}
    assert item.url in format_list_files_metadata(groups, "list", "url", base, True)
    assert format_list_files(groups, "paired", "url", base, True) == (
        f"{base / item.url}\t{remote.url}"
    )
    assert format_json_files({}, "json", "all") == "[]"
    assert format_list_files({}, "index") == ""
    with pytest.raises(AttributeError, match="Onlist"):
        format_json_files(groups, "json", "missing")
    groups["barcode_b"].clear()
    assert format_list_files(groups, "list") == ""
    assert len(json.loads(format_json_files(groups, "json", "all"))) == 1
    with pytest.raises(ValueError, match="same number"):
        format_list_files(groups, "paired", "missing")


def test_file_selector_errors_and_missing_extension(monkeypatch):
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    assert seqspec_file(spec, "missing", ["x"], "file") == {}
    with pytest.raises(ValueError, match="Modality 'missing'"):
        seqspec_file(spec, "missing", selector="file")
    with pytest.raises(KeyError, match="region-type"):
        seqspec_file(spec, "rna", selector="region-type")
    monkeypatch.setattr(_native, "core", None)
    with pytest.raises(ImportError, match="seqspec file requires"):
        seqspec_file(spec, "rna")
    with pytest.raises(ImportError, match="seqspec file requires"):
        format_list_files({}, "paired")


def test_find_preserves_nested_objects_and_duplicate_onlists():
    spec = load_spec("docs/examples/assays/parse_wt_v2.spec.yaml", strict=False)
    parent = spec.library_spec[0].regions[1]
    left, right = parent.regions[3], parent.regions[5]
    matches = find_by_file_id(spec, "rna", "barcode-23_onlist.txt")
    assert len(matches) == 2
    assert matches[0] is left.onlist and matches[1] is right.onlist
    assert find_by_region_id(spec, "rna", left.region_id)[0] is left
    matches[0].filename = "renamed.txt"
    assert left.onlist.filename == "renamed.txt"
    assert right.onlist.filename != "renamed.txt"


def test_find_preserves_read_and_file_order_on_id_collisions():
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    first = spec.sequence_spec[0]
    second = first.model_copy(deep=True)
    second.read_id = "second"
    last = first.model_copy(deep=True)
    spec.sequence_spec.extend([second, last])
    a, b = spec.library_spec[0].regions[1:]
    a.region_type = ["RGN:partition:cell", "RGN:technical:linker"]
    assert find_by_region_type(spec, "rna", "RGN:technical:linker")[0] is a
    reads = find_by_read_id(spec, "rna", first.read_id)
    assert len(reads) == 2 and reads[0] is first and reads[1] is last

    # Duplicate read keys replace the file list, not the read matches.
    key = first.files[0].file_id
    a.onlist.file_id = b.onlist.file_id = key
    expected = [last.files[0], second.files[0], a.onlist, b.onlist]
    actual = find_by_file_id(spec, "rna", key)
    assert all(x is y for x, y in zip(actual, expected, strict=True))
    # Onlists sharing a read key replace its files at the original position.
    a.region_id = b.region_id = first.read_id
    actual = find_by_file_id(spec, "rna", key)
    expected = [a.onlist, b.onlist, second.files[0]]
    assert all(x is y for x, y in zip(actual, expected, strict=True))


def test_find_no_query_and_invalid_modality():
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    for selector in ("read", "file", "region", "region-type"):
        assert seqspec_find(spec, selector, "missing") == []
    assert seqspec_find(spec, "read", "missing", "rna_read") == []
    with pytest.warns(UserWarning, match="Unknown selector 'other'"):
        assert seqspec_find(spec, "other", "missing", "x") == []
    for selector in ("region", "region-type", "file"):
        with pytest.raises(ValueError, match="Modality 'missing' does not exist"):
            seqspec_find(spec, selector, "missing", "x")
    spec.library_spec[0].region_id = "wrong"
    with pytest.raises(ValueError, match="Top-level region id 'wrong'"):
        find_by_region_id(spec, "rna", "barcode_a")
    assert find_by_read_id(spec, "rna", "rna_read")[0] is spec.sequence_spec[0]


def test_check_keeps_both_missing_onlists_and_schema_order():
    spec = load_spec("docs/examples/assays/sccrispra.spec.yaml", strict=False)
    original = spec.model_dump()
    errors = seqspec_check(spec, "external")
    assert [d["error_object"] for d in errors if d["error_type"] == "check_schema"] == [
        "'library_protocol'",
        "'library_kit'",
        "'sequence_kit'",
    ]
    assert [d for d in errors if d["error_type"] == "check_sequence_types"] == [
        {
            "severity": "error",
            "error_type": "check_sequence_types",
            "error_object": "region",
            "error_message": "'index7' sequence_type is 'onlist' and does not have an onlist object",
        }
    ] * 2
    assert check(spec, include_external=False) == errors
    assert spec.model_dump() == original


def test_check_uses_original_pattern_and_python_paths():
    spec = load_spec("docs/examples/assays/10x_rna_5prime.spec.yaml", strict=False)
    schema = json.loads(Path("seqspec/schema/seqspec.schema.json").read_text())
    pattern = schema["properties"]["date"]["pattern"]
    errors = seqspec_check(spec, "external")
    assert errors[0]["error_message"] == (
        f"{spec.date!r} does not match {pattern!r} in spec['date']"
    )
    assert errors[-1]["error_message"].endswith("['md5']")
    assert errors[-1]["error_object"] == "'md5'"


def test_check_preserves_remote_transport_and_filters(monkeypatch):
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    onlist = spec.library_spec[0].get_onlist_regions()[0].onlist
    onlist.urltype, onlist.url = "https", "https://example.invalid/list"
    onlist.md5 = ""
    read_file = spec.sequence_spec[0].files[0]
    read_file.urltype, read_file.url = "https", "https://example.invalid/read"
    calls = []

    def lookup(url, profile):
        calls.append((url, profile))
        return url == read_file.url

    monkeypatch.setattr("seqspec.seqspec_check.file_exists", lookup)
    assert [d["error_type"] for d in seqspec_check(spec, "external")] == [
        "check_schema"
    ]
    assert calls == []
    assert [d["error_type"] for d in seqspec_check(spec, "igvf", "profile")] == [
        "check_onlist_files_exist"
    ]
    assert calls == [(onlist.url, "profile"), (read_file.url, "profile")]
    assert seqspec_check(spec, "igvf_onlist_skip") == []

    def unavailable(url, profile):
        raise OSError("transport error")

    monkeypatch.setattr("seqspec.seqspec_check.file_exists", unavailable)
    with pytest.raises(OSError, match="transport error"):
        check(spec)


def test_check_missing_compressed_onlist_label_and_region_helper(tmp_path):
    spec = load_spec("tests/fixtures/onlist_read_clip/spec.yaml")
    spec.sequence_spec[0].files.clear()
    region = spec.library_spec[0].get_onlist_regions()[0]
    region.onlist.filename = "barcode.txt.gz"
    region.onlist.url = str(tmp_path / "missing.gz")
    region.region_type = "RGN:invalid"
    diagnostics = seqspec_check(spec, "structural")
    assert [d["error_message"] for d in diagnostics] == ["barcode.txt does not exist"]
    result, index = check_region_types(spec, diagnostics, 7)
    assert result is diagnostics and index == 8
    assert result[-1]["error_type"] == "check_region_types"


def test_index_uses_rust_and_preserves_python_objects(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")
    original = spec.model_dump()
    calls = []
    native_index = _native.core.index_json

    def record(*args):
        calls.append(args[3])
        return native_index(*args)

    monkeypatch.setattr(_native.core, "index_json", record)
    expected = {
        "read": ["rna_cell_bc", "rna_umi"],
        "file": ["rna_cell_bc", "rna_umi"],
        "region": [
            "rna_truseq_read1",
            "rna_cell_bc",
            "rna_umi",
            "cdna",
            "rna_truseq_read2",
        ],
    }
    for selector, ids in expected.items():
        for reverse in (False, True):
            actual = seqspec_index(spec, "rna", [], selector, reverse)
            assert isinstance(actual[0], Coordinate)
            assert [cut.region_id for cut in actual[0].rcv] == (
                ids[::-1] if reverse else ids
            )
    assert calls == ["read", "read", "file", "file", "region", "region"]
    assert spec.model_dump() == original


def test_index_file_selection_honors_id_priority():
    spec = load_spec("tests/fixtures/spec.yaml")
    first, second = spec.get_seqspec("rna")
    first.files[0].file_id = "first"
    second.files[0].filename = "first"
    for key in ("first", first.files[0].filename):
        result = seqspec_index(spec, "rna", [key], "file")
        assert [c.query_id for c in result] == ["first"]
        assert get_index_by_file_ids(spec, "rna", [key]) == result


def test_index_helpers_preserve_selection_and_errors():
    spec = load_spec("tests/fixtures/spec.yaml")
    for select in (
        get_index_by_file_ids,
        get_index_by_read_ids,
        get_index_by_region_ids,
    ):
        assert select(spec, "rna", []) == []
    ids = ["rna_R2", "rna_R1", "rna_R2"]
    coords = get_index_by_read_ids(spec, "rna", ids)
    assert [coord.query_id for coord in coords] == ids
    first_cut = coords[0].rcv[0]
    assert filter_index_no_overlap(coords) is coords
    assert coords[0].rcv[0] is first_cut
    assert coords[2].rcv == []
    with pytest.raises(IndexError, match="list index out of range"):
        get_coordinate_by_region_id(spec, "rna", "missing")
    with pytest.raises(IndexError) as exc:
        get_coordinate_by_read_id(spec, "rna", "missing")
    assert str(exc.value) == (
        f"read_id missing not found in reads {[r.read_id for r in spec.sequence_spec]}"
    )
    spec.get_read("rna_R1").primer_id = "absent"
    with pytest.raises(IndexError, match="primer_id absent not found in regions"):
        get_coordinate_by_read_id(spec, "rna", "rna_R1")
    with pytest.raises(IndexError, match="Read 'rna_R1': primer_id 'absent'"):
        seqspec_index(spec, "rna", [], "read")


def test_index_linker_helpers_retain_input_objects():
    spec = load_spec("docs/examples/assays/split_seq.spec.yaml")
    coord = get_coordinate_by_read_id(spec, "RNA", "R2.fastq.gz")
    diffs = compute_relative(coord.rcv)
    assert len(diffs) == len(coord.rcv) ** 2
    filtered = filter_differences(diffs)
    assert filtered[0] is diffs[2]
    assert filtered[0].obj is coord.rcv[0]
    assert filtered[0].fixed is coord.rcv[2]
    assert filtered[0].loc == "-"
    assert filtered[0].rgncdiff.sequence == "X" * 8
    groups = groupby_region_id(filtered)
    assert list(groups) == ["umi", "barcode-3", "barcode-2", "barcode-1"]
    assert groupby_region_type(filtered)["barcode"]["obj"] is coord.rcv[1]
    assert filter_groupby_region_type(groups, keep=["umi"]) is groups
    assert list(groups) == ["umi"]
    assert format_splitcode_row(**groups["umi"], complement=True) == {
        "region_type": "umi",
        "fmt": "<~c_umi[10]>8{linker-3c}",
    }
    assert format_index([coord], "seqkit", "barcode") == "87:94\n"


def test_index_formatting_uses_native_errors(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")
    coords = get_index_by_read_ids(spec, "rna", ["rna_R1"])
    for tool in ("chromap", "starsolo", "seqkit"):
        with pytest.raises(IndexError, match="list index out of range"):
            format_index([], tool)
    with pytest.warns(UserWarning, match="Unknown format"):
        assert format_index(coords, "other") == ""
    coords[0].rcv[1].start -= 1
    for tool in ("relative", "splitcode"):
        with pytest.raises(ValueError, match="Subtraction is not defined"):
            format_index(coords, tool)
    for core in (None, object()):
        monkeypatch.setattr(_native, "core", core)
        with pytest.raises(ImportError, match="seqspec index requires"):
            seqspec_index(spec, "rna", [], "read")
        with pytest.raises(ImportError, match="seqspec index requires"):
            format_index(coords, "tab")


def test_index_propagates_mapping_errors(monkeypatch):
    spec = load_spec("tests/fixtures/spec.yaml")

    def missing(*args):
        raise IndexError("missing primer")

    monkeypatch.setattr(_native.core, "index_json", missing)
    with pytest.raises(IndexError, match="missing primer"):
        seqspec_index(spec, "rna", [], "read")


def test_region_type_parity(monkeypatch):
    labels = [
        *region_type.LEGACY_REGION_TYPE_MAP,
        *region_type.REGISTERED_REGION_TYPE_TERMS,
        "unknown-custom-label",
    ]

    def snapshot():
        values = [*labels, ["barcode", "umi", "barcode"]]
        return (
            [region_type.normalize_region_type_value(label) for label in labels],
            [region_type.upgrade_region_type(value) for value in values],
            [
                region_type.region_type_matches(value, label)
                for value in values
                for label in labels
            ],
        )

    native = snapshot()
    monkeypatch.setattr(_native, "core", None)
    assert snapshot() == native
