"""Find module for seqspec CLI.

This module provides functionality to search for objects within seqspec files.
"""

import os
import warnings
from argparse import SUPPRESS, ArgumentParser, Namespace, RawTextHelpFormatter
from pathlib import Path
from typing import List, Optional, Union

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.File import File
from seqspec.Read import Read
from seqspec.Region import Region
from seqspec.seqspec_file import list_all_files as list_all_files  # Legacy re-export
from seqspec.utils import (
    is_remote_source,
    load_spec,
    write_pydantic_to_file_or_stdout,
)


def setup_find_args(parser) -> ArgumentParser:
    """Create and configure the find command subparser."""
    subparser = parser.add_parser(
        "find",
        description="""
Find objects in the spec.

Examples:
seqspec find -m rna -s read -i rna_R1 spec.yaml         # Find reads by id
seqspec find -m rna -s region-type -i barcode spec.yaml # Find regions with barcode region type
seqspec find -m rna -s file -i r1.fastq.gz spec.yaml    # Find files with id r1.fastq.gz
---
""",
        help="Find objects in seqspec file",
        formatter_class=RawTextHelpFormatter,
    )
    subparser_required = subparser.add_argument_group("required arguments")

    subparser.add_argument(
        "yaml", help="Path or URL to sequencing specification YAML", type=str
    )
    subparser.add_argument(
        "-o",
        "--output",
        metavar="OUT",
        help="Path to output file",
        type=Path,
        default=None,
    )
    # depracate
    subparser.add_argument("--rtype", help=SUPPRESS, action="store_true")
    choices = ["read", "region", "file", "region-type"]
    subparser.add_argument(
        "-s",
        "--selector",
        metavar="SELECTOR",
        help=f"Selector, [{','.join(choices)}] (default: region)",
        type=str,
        default="region",
        choices=choices,
    )
    subparser_required.add_argument(
        "-m",
        "--modality",
        metavar="MODALITY",
        help="Modality",
        type=str,
        required=True,
    )

    subparser_required.add_argument(
        "-i",
        "--id",
        metavar="ID",
        help="ID to search for",
        type=str,
        default=None,
        required=False,
    )
    subparser.add_argument(
        "--auth-profile",
        metavar="PROFILE",
        help="Authentication profile for remote spec access",
        type=str,
        default=os.environ.get("SEQSPEC_AUTH_PROFILE"),
    )

    return subparser


def validate_find_args(parser: ArgumentParser, args: Namespace) -> None:
    """Validate the find command arguments."""
    if not is_remote_source(args.yaml) and not Path(args.yaml).exists():
        parser.error(f"Input file does not exist: {args.yaml}")

    if args.output and Path(args.output).exists() and not Path(args.output).is_file():
        parser.error(f"Output path exists but is not a file: {args.output}")


def seqspec_find(
    spec: Assay, selector: str, modality: str, id: Optional[str] = None
) -> Union[List[Read], List[Region], List[File]]:
    """Core functionality to find objects in a seqspec file.

    Args:
        spec: The Assay object to search in
        selector: Type of object to search for (read, region, file, region-type)
        modality: The modality to search in
        id: The ID to search for (optional)

    Returns:
        List of found objects matching the search criteria:
        - List[Read] for "read" selector
        - List[Region] for "region" and "region-type" selectors
        - Matching read files and region onlists for the "file" selector
        - Empty list for unknown selectors
    """

    selectors = ("region-type", "region", "read", "file")
    if selector not in selectors:
        warnings.warn(
            f"Unknown selector '{selector}'. Valid selectors are: {', '.join(selectors)}"
        )
        return []
    if id is None:
        return []

    core = _native.require("find", "find_paths")
    fields = {"modalities"}
    if selector in ("read", "file"):
        fields.add("sequence_spec")
    if selector != "read":
        fields.add("library_spec")
    paths = core.find_paths(
        spec.model_dump_json(include=fields), selector, modality, id
    )

    return [_native.resolve(spec, kind, path) for kind, path in paths]


def run_find(parser: ArgumentParser, args: Namespace) -> None:
    """Run the find command."""
    validate_find_args(parser, args)

    spec = load_spec(args.yaml, auth_profile=args.auth_profile)

    found = seqspec_find(spec, args.selector, args.modality, args.id)

    write_pydantic_to_file_or_stdout(found, args.output)


def find_by_read_id(spec: Assay, modality: str, id: Optional[str]) -> List[Read]:
    """Find reads by their ID."""
    return seqspec_find(spec, "read", modality, id)


def find_by_file_id(spec: Assay, modality: str, id: Optional[str]) -> List[File]:
    """Find read files and region onlists by file ID."""
    return seqspec_find(spec, "file", modality, id)


def find_by_region_id(spec: Assay, modality: str, id: Optional[str]) -> List[Region]:
    """Find regions by their ID."""
    return seqspec_find(spec, "region", modality, id)


def find_by_region_type(spec: Assay, modality: str, id: Optional[str]) -> List[Region]:
    """Find regions by their type."""
    return seqspec_find(spec, "region-type", modality, id)
