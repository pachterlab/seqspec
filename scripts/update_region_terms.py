"""Bundle the curated term IDs and exact legacy conversions for Rust and Python."""

import json
from pathlib import Path

import yaml

ROOT = Path(__file__).resolve().parents[1]


def main() -> None:
    registry = yaml.safe_load((ROOT / "docs/region_ontology_registry.yaml").read_text())
    bundle = {
        "version": registry["ontology_version"],
        "terms": sorted(registry["terms"]),
        "legacy_region_types": registry["legacy_region_types"],
    }
    path = ROOT / "seqspec/schema/region_terms.json"
    path.write_text(json.dumps(bundle, indent=2) + "\n")


if __name__ == "__main__":
    main()
