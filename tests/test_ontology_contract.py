"""Exercise role semantics through the Python and native CLIs on one real fixture."""

import json
import os
import subprocess
import sys
from pathlib import Path

import pytest
import yaml

from seqspec.region_type import (
    LEGACY_REGION_TYPE_MAP,
    REGISTERED_REGION_TYPE_TERMS,
    UNKNOWN_REGION_TYPE,
    is_cell_barcode,
    is_cell_or_nucleus_barcode,
    region_type_matches,
)
from seqspec.seqspec_check import check_region_types, seqspec_check
from seqspec.seqspec_upgrade import seqspec_upgrade
from seqspec.utils import load_spec

ROOT = Path(__file__).resolve().parents[1]


@pytest.fixture(params=["python", "rust"])
def cli(request, tmp_path):
    if request.param == "python":
        command = [sys.executable, "-m", "seqspec.main"]
    else:
        native = Path(os.environ.get("SEQSPEC_RUST_BIN", ROOT / "target/debug/seqspec"))
        if not native.exists():
            pytest.skip("Build the Rust CLI or set SEQSPEC_RUST_BIN")
        command = [str(native)]

    def run(*args):
        return subprocess.run(
            command + list(args),
            cwd=ROOT,
            capture_output=True,
            text=True,
            timeout=60,
            env=dict(
                os.environ,
                PYTHONPATH=str(ROOT),
                MPLBACKEND="Agg",
                MPLCONFIGDIR=str(tmp_path),
            ),
        )

    return run


def test_file_rejects_invalid_output_requests(cli):
    source = ROOT / "tests/fixtures/spec.yaml"
    for args, expected in [
        (["-k", "all", "-f", "paired"], "valid only with key"),
        (["-s", "region-type"], "requires --ids"),
    ]:
        result = cli("file", "-m", "rna", *args, str(source))
        assert result.returncode != 0
        assert expected in result.stderr
        assert not result.stdout


def spec_file(tmp_path, types):
    source = ROOT / "tests/fixtures/onlist_issue_68"
    document = yaml.safe_load((source / "spec.yaml").read_text())
    document["seqspec_version"] = "0.5.0"
    for region, terms in zip(document["library_spec"][0]["regions"], types):
        region["region_type"] = terms
    for name in ("barcode_a.txt", "barcode_b.txt"):
        (tmp_path / name).write_bytes((source / name).read_bytes())
    path = tmp_path / "spec.yaml"
    path.write_text(yaml.safe_dump(document, sort_keys=False))
    return str(path)


def test_bundled_registry_and_exact_identity():
    registry = yaml.safe_load((ROOT / "docs/region_ontology_registry.yaml").read_text())
    bundled = json.loads((ROOT / "seqspec/schema/region_terms.json").read_text())
    assert bundled["version"] == registry["ontology_version"]
    assert REGISTERED_REGION_TYPE_TERMS == sorted(registry["terms"])
    assert set(REGISTERED_REGION_TYPE_TERMS) == {
        f"RGN:{role}:{target}"
        for role, targets in registry["targets"].items()
        for target in targets
    }
    assert not is_cell_barcode(["RGN:partition:nucleus"])
    assert is_cell_or_nucleus_barcode(["RGN:partition:nucleus"])
    assert not region_type_matches("index7", "index5")
    assert not region_type_matches(["RGN:classify:perturbation"], "sgrna_target")


def test_spatial_and_complex_barcodes_are_separate_partitions(cli, tmp_path):
    location = "RGN:partition:location"
    complex_id = "RGN:partition:complex"
    spec = spec_file(tmp_path, [[location], [complex_id]])
    result = cli("check", "--strict-ontology", "--skip", "external", spec)
    assert result.returncode == 0, result.stdout + result.stderr
    assert not result.stdout
    for term, region_id in [(location, "barcode_a"), (complex_id, "barcode_b")]:
        found = cli("find", "-m", "rna", "-s", "region-type", "-i", term, spec)
        assert found.returncode == 0, found.stderr
        assert [r["region_id"] for r in yaml.safe_load(found.stdout)] == [region_id]
    result = cli("index", "-m", "rna", "-t", "kb", spec)
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == "-1,-1,-1:-1,-1,-1:"


def test_strict_ontology_only_promotes_unregistered_ids(cli, tmp_path):
    spec = spec_file(
        tmp_path, [["RGN:partition:cell", "RGN:technical:umi"], [UNKNOWN_REGION_TYPE]]
    )
    default = cli("check", "--skip", "external", spec)
    strict = cli("check", "--skip", "external", "--strict-ontology", spec)
    assert default.returncode == 0 and default.stdout.count("[warning") == 2
    assert strict.returncode == 1, strict.stdout + strict.stderr
    assert strict.stdout == default.stdout.replace("[warning", "[error", 1)
    assert "RGN:technical:umi" in strict.stdout
    assert "library_spec/rna/barcode_a" in strict.stdout
    assert "Unclassified role" in strict.stdout

    conflict = cli("check", "--skip", "structural", "--strict-ontology", spec)
    assert conflict.returncode != 0
    assert "cannot be combined" in conflict.stderr


def test_strict_ontology_api_does_not_rewrite_annotations(tmp_path):
    spec = load_spec(spec_file(tmp_path, ["custom_label"]))
    spec.library_spec[0].region_type = "RGN:future:target"
    before = spec.model_dump()
    default = seqspec_check(spec, "external")
    strict = seqspec_check(spec, "external", strict_ontology=True)
    assert [d["severity"] for d in default] == ["warning"]
    assert strict == [dict(default[0], severity="error")]
    assert check_region_types(spec, [], 5, strict_ontology=True) == (strict, 6)
    assert spec.model_dump() == before
    with pytest.raises(ValueError, match="cannot be combined"):
        seqspec_check(spec, "structural", strict_ontology=True)


def test_legacy_ontology_across_all_examples():
    examples = json.loads(
        (ROOT / "tests/fixtures/legacy_read_indexes.json").read_text()
    )
    assert len(examples) == 63
    leaves = unresolved = 0
    for example in examples:
        path = ROOT / example["path"]
        spec = load_spec(path, strict=False)
        expected = [
            (
                r.region_id,
                LEGACY_REGION_TYPE_MAP.get(r.region_type, [UNKNOWN_REGION_TYPE]),
            )
            for root in spec.library_spec
            for r in root.get_leaves()
        ]
        upgraded = seqspec_upgrade(spec.model_copy(deep=True), spec.seqspec_version)
        # Existing schema or primer errors are independent of the registry check.
        for version in (spec, upgraded):
            default = seqspec_check(version, "external")
            assert (
                seqspec_check(version, "external", strict_ontology=True) == default
            ), path
        actual = [
            (r.region_id, r.region_type)
            for root in upgraded.library_spec
            for r in root.get_leaves()
        ]
        assert actual == expected, path
        leaves += len(actual)
        unresolved += sum(terms == [UNKNOWN_REGION_TYPE] for _, terms in actual)
    assert (leaves, unresolved) == (686, 41)


@pytest.mark.parametrize(
    "terms,expected",
    [
        (["RGN:partition:nucleus"], "4C"),
        (["RGN:technical:index7"], "4B"),
        (["RGN:partition:library", "RGN:technical:index7"], "4B"),
    ],
)
def test_fgbio_roles(cli, tmp_path, terms, expected):
    spec = spec_file(tmp_path, [terms, terms])
    result = cli("index", "-m", "rna", "-i", "rna_read", "-t", "fgbio", spec)
    assert result.returncode == 0, result.stderr
    assert result.stdout.strip() == expected


def test_index_queries_select_the_right_list_and_interval(cli, tmp_path):
    spec = spec_file(
        tmp_path,
        [["RGN:technical:index5"], ["RGN:partition:library", "RGN:technical:index7"]],
    )
    for query, region_id, filename, coordinate in [
        ("index5", "barcode_a", "barcode_a.txt", "3:4"),
        ("index7", "barcode_b", "barcode_b.txt", "1:2"),
    ]:
        found = cli("find", "-m", "rna", "-s", "region-type", "-i", query, spec)
        assert found.returncode == 0, found.stderr
        assert [r["region_id"] for r in yaml.safe_load(found.stdout)] == [region_id]
        onlist = cli("onlist", "-m", "rna", "-s", "region-type", "-i", query, spec)
        assert onlist.returncode == 0, onlist.stderr
        assert [Path(line).name for line in onlist.stdout.splitlines()] == [filename]
        index = cli(
            "index",
            "-m",
            "rna",
            "-i",
            "rna_read",
            "-t",
            "seqkit",
            "--subregion-type",
            query,
            spec,
        )
        assert index.returncode == 0, index.stderr
        assert index.stdout.strip() == coordinate


@pytest.mark.parametrize(
    "terms,status,diagnostic",
    [
        (["RGN:"], 1, "Malformed ontology term"),
        (["RGN:partition:cell:extra"], 1, "Malformed ontology term"),
        (["RGN:partition:cel"], 0, "[warning"),
        (["RGN:new_role:new_target"], 0, "[warning"),
        (["RGN:unknown:unclassified"], 0, "Unclassified role"),
        (["RGN:unknown:unclassified", "RGN:partition:cell"], 1, "must stand alone"),
        (["RGN:partition:nucleus"], 0, ""),
        ([], 1, "region_type"),
    ],
)
def test_check_ontology_diagnostics(cli, tmp_path, terms, status, diagnostic):
    spec = spec_file(tmp_path, [terms])
    result = cli("check", "--skip", "external", spec)
    assert result.returncode == status, result.stdout + result.stderr
    assert diagnostic in result.stdout
    if not diagnostic:
        assert result.stdout == ""


def test_no_container_inheritance(cli, tmp_path):
    spec = spec_file(tmp_path, [["RGN:partition:nucleus"], ["RGN:partition:cell"]])
    document = yaml.safe_load(Path(spec).read_text())
    document["library_spec"][0]["region_type"] = ["RGN:measure:genome"]
    Path(spec).write_text(yaml.safe_dump(document, sort_keys=False))
    container = cli(
        "find", "-m", "rna", "-s", "region-type", "-i", "RGN:measure:genome", spec
    )
    assert container.returncode == 0, container.stderr
    assert [r["region_id"] for r in yaml.safe_load(container.stdout)] == ["rna"]
    result = cli(
        "find", "-m", "rna", "-s", "region-type", "-i", "RGN:partition:nucleus", spec
    )
    assert result.returncode == 0, result.stderr
    assert [r["region_id"] for r in yaml.safe_load(result.stdout)] == ["barcode_a"]
