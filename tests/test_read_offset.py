"""Read starts saved by ProtoSeq, independent of the SeqSpec projection.

The fixture contains 63 read definitions from 57 demo exports. Each row keeps
the physical primer and leaf widths, not the synthetic zero-length anchor.
For dark cycles the extra bases are split off the primer, still on the molecule.
Expected bounds and the five known read sequences are from provenance.json.
"""

import json
from pathlib import Path

import pytest
import yaml

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.Read import Read, ReadInput
from seqspec.Region import Region
from seqspec.seqspec_check import seqspec_check
from seqspec.seqspec_format import seqspec_format
from seqspec.seqspec_index import filter_index_no_overlap, seqspec_index
from seqspec.seqspec_insert import seqspec_insert_reads
from seqspec.seqspec_modify import seqspec_modify_read
from seqspec.seqspec_onlist import get_onlists
from seqspec.seqspec_print_html import project_read
from seqspec.seqspec_split import seqspec_split
from seqspec.seqspec_upgrade import seqspec_upgrade
from seqspec.utils import load_spec

CASES = json.loads((Path(__file__).parent / "fixtures/read_offsets.json").read_text())


def make_assay(spec, parts, primer, strand, length, offset, read_id="R1"):
    leaves = []
    for name, value in parts:
        sequence = "X" * value if isinstance(value, int) else value
        leaves.append(
            Region(
                region_id=name,
                region_type="primer" if name == primer else "cdna",
                name=name,
                sequence_type="random" if isinstance(value, int) else "fixed",
                sequence=sequence,
                min_len=len(sequence),
                max_len=len(sequence),
            )
        )
    sequence = "".join(r.sequence for r in leaves)
    spec.modalities = ["rna"]
    spec.seqspec_version = "0.6.0"
    spec.library_spec = [
        Region(
            region_id="rna",
            region_type="rna",
            name="rna",
            sequence_type="joined",
            sequence=sequence,
            min_len=len(sequence),
            max_len=len(sequence),
            regions=leaves,
        )
    ]
    spec.sequence_spec = [
        Read(
            read_id=read_id,
            name=read_id,
            modality="rna",
            primer_id=primer,
            offset=offset,
            strand=strand,
            min_len=length,
            max_len=length,
        )
    ]
    return spec


def cuts(spec):
    return seqspec_index(spec, "rna", [spec.sequence_spec[0].read_id], "read")[0].rcv


def test_fixture_coverage():
    assert len({(c["export"], c["read_id"]) for c in CASES}) == 63
    assert len({c["export"] for c in CASES}) == 57
    assert sum(c["strand"] == "neg" for c in CASES) == 28
    assert sum(c["source"] == "dark" for c in CASES) == 17
    assert sum("sequence" in c for c in CASES) == 5


@pytest.mark.parametrize("case", CASES, ids=lambda c: f"{c['export']}-{c['read_id']}")
def test_saved_read_intervals(sample_assay, case):
    start, end = case["expected"]
    spec = make_assay(
        sample_assay,
        case["regions"],
        case["primer_id"],
        case["strand"],
        end - start,
        case["offset"],
        case["read_id"],
    )
    library = spec.library_spec[0]
    read = spec.sequence_spec[0]
    view = project_read(library, read)
    assert (view["start"], view["end"]) == (start, end)

    # Independent oracle: intersect the *saved* interval with the original
    # molecule, not a second walk from primer + offset.
    expected = []
    left = 0
    for leaf in library.regions:
        right = left + leaf.max_len
        a, b = max(left, start), min(right, end)
        if a < b:
            if read.strand == "neg":
                expected.insert(0, (leaf.region_id, end - b, end - a, right - b))
            else:
                expected.append((leaf.region_id, a - start, b - start, a - left))
        left = right
    result = cuts(spec)
    assert [(r.region_id, r.start, r.stop, r.region_offset) for r in result] == expected
    if "sequence" in case:
        bases = ""
        for cut in result:
            seq = cut.sequence
            if read.strand == "neg":
                seq = seq.translate(str.maketrans("ACGT", "TGCA"))[::-1]
            bases += seq[cut.region_offset : cut.region_offset + cut.stop - cut.start]
        assert bases == case["sequence"]


@pytest.fixture
def example(sample_assay):
    return make_assay(sample_assay, [("p", "AG"), ("r", "ACGTTC")], "p", "pos", 4, 2)


def test_offset_round_trip(example, tmp_path):
    path = tmp_path / "spec.yaml"
    example.to_YAML(path)
    for strict in (True, False):
        spec = load_spec(path, strict=strict)
        spec = seqspec_upgrade(spec, "0.6.0")
        spec = seqspec_format(spec)
        (split,) = seqspec_split(spec)
        seqspec_modify_read(split, "rna", [ReadInput(read_id="R1", name="renamed")])
        assert split.sequence_spec[0].offset == 2
        assert cuts(split)[0].region_offset == 2
        seqspec_modify_read(split, "rna", [ReadInput(read_id="R1", offset=0)])
        assert "offset" not in yaml.safe_load(split.to_YAML())["sequence_spec"][0]
        assert cuts(spec)[0].region_offset == 2


@pytest.mark.parametrize("offset", [-1, 1.0, "1", True, None, 2**63])
def test_reject_invalid_offset(example, offset):
    with pytest.raises(ValueError, match="offset"):
        Read.model_validate({**example.sequence_spec[0].model_dump(), "offset": offset})
    with pytest.raises(ValueError, match="offset"):
        ReadInput(offset=offset)


def test_legacy_zero_and_version_guard(example):
    data = example.model_dump()
    data["seqspec_version"] = "0.5.0"
    with pytest.raises(ValueError, match="offset"):
        Assay.model_validate(data)
    data["sequence_spec"][0]["offset"] = 0
    explicit = Assay.model_validate(data)
    del data["sequence_spec"][0]["offset"]
    implicit = Assay.model_validate(data)
    assert explicit.to_YAML() == implicit.to_YAML()
    assert "offset:" not in explicit.to_YAML()
    assert cuts(explicit) == cuts(implicit)


def test_no_silent_downgrade_or_stale_extension(example, monkeypatch):
    with pytest.raises(ValueError, match="downgrade"):
        seqspec_upgrade(example, "0.5.0")
    assert example.sequence_spec[0].offset == 2
    monkeypatch.setattr(_native, "core", object())
    with pytest.raises(ValueError, match="extension"):
        Assay.model_validate(example.model_dump())


def test_zero_length_has_no_intersection(example):
    read = example.sequence_spec[0]
    read.min_len = read.max_len = 0
    assert not cuts(example)


def test_bounds_and_indeterminate_slices(example):
    assert not any("exceeds" in str(d) for d in seqspec_check(example, "external"))
    example.sequence_spec[0].offset = 3
    assert any("exceeds" in str(d) for d in seqspec_check(example, "external"))
    with pytest.raises(ValueError, match="exceeds"):
        cuts(example)
    spacer = example.library_spec[0].regions[1]
    spacer.min_len = 2
    spacer.max_len = 4
    example.library_spec[0].regions.append(
        spacer.model_copy(update={"region_id": "tail", "min_len": 6, "max_len": 6})
    )
    with pytest.raises(ValueError, match="(indeterminate|ambiguous|variable)"):
        cuts(example)


def test_offset_selects_onlist_without_modifying_it():
    spec = load_spec(Path(__file__).parent / "fixtures/onlist_read_clip/spec.yaml")
    spec.seqspec_version = "0.6.0"
    read = spec.sequence_spec[0]
    read.offset = 2
    assert [r.region_id for r in cuts(spec)] == ["barcode_b"]
    assert get_onlists(spec, "rna", "read", read.read_id) == [
        spec.library_spec[0].regions[2].onlist
    ]
    assert [
        r.region_id for r in seqspec_index(spec, "rna", ["rna"], "region")[0].rcv
    ] == ["primer", "barcode_a", "barcode_b"]


def test_insert_modify_and_version_guard(example):
    read = ReadInput(read_id="next", primer_id="p", offset=1, min_len=2, max_len=2)
    seqspec_insert_reads(example, "rna", [read])
    assert example.sequence_spec[0].offset == 1
    for r in example.sequence_spec:
        r.offset = 0
    example.seqspec_version = "0.5.0"
    before = example.model_dump()
    with pytest.raises(ValueError, match="offset"):
        seqspec_insert_reads(example, "rna", [read])
    with pytest.raises(ValueError, match="offset"):
        seqspec_modify_read(
            example, "rna", [ReadInput(read_id="R1", name="renamed"), read]
        )
    assert example.model_dump() == before


@pytest.mark.parametrize("offset", [0, 1])
def test_disjoint_and_partially_overlapping_slices(sample_assay, offset):
    spec = make_assay(
        sample_assay,
        [("p", "AG"), ("r", "ACGTTGCA"), ("q", "CG")],
        "p",
        "pos",
        3,
        offset,
    )
    mate = spec.sequence_spec[0].model_copy(
        update={"read_id": "R2", "strand": "neg", "primer_id": "q"}
    )
    spec.sequence_spec.append(mate)

    def shared():
        return any(
            d["error_type"] == "check_overlapping_read_regions"
            for d in seqspec_check(spec, "external")
        )

    def filtered():
        return filter_index_no_overlap(seqspec_index(spec, "rna", [], "read"))

    assert not shared()  # [0,3) and [5,8), or [1,4) and [4,7)
    assert [len(c.rcv) for c in filtered()] == [1, 1]
    mate.offset = 3 - offset
    assert shared()
    with pytest.raises(ValueError, match="partial"):
        filtered()
    mate.offset = 5 - offset
    assert [len(c.rcv) for c in filtered()] == [1, 0]
