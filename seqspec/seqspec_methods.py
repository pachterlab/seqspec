"""Methods module for seqspec.

This module provides functionality to convert seqspec files into methods sections.
"""

import json as _json
import os
from argparse import ArgumentParser, Namespace, RawTextHelpFormatter
from pathlib import Path

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.Read import File, Read
from seqspec.Region import Region
from seqspec.utils import is_remote_source, load_spec


def setup_methods_args(parser) -> ArgumentParser:
    """Create and configure the methods command subparser."""
    subparser = parser.add_parser(
        "methods",
        description="""
Convert seqspec file into methods section.

Examples:
seqspec methods -m rna -o methods.txt spec.yaml  # Save methods section to file
seqspec methods -m rna spec.yaml                 # Print methods section to stdout
---
""",
        help="Convert seqspec file into methods section",
        formatter_class=RawTextHelpFormatter,
    )
    subparser_required = subparser.add_argument_group("required arguments")

    subparser.add_argument(
        "yaml", help="Path or URL to sequencing specification YAML", type=str
    )
    subparser_required.add_argument(
        "-m",
        "--modality",
        metavar="MODALITY",
        help="Modality",
        type=str,
        required=True,
    )
    subparser.add_argument(
        "-o",
        "--output",
        metavar="OUT",
        help="Path to output file",
        type=Path,
        default=None,
    )
    subparser.add_argument(
        "--auth-profile",
        metavar="PROFILE",
        help="Authentication profile for remote spec access",
        type=str,
        default=os.environ.get("SEQSPEC_AUTH_PROFILE"),
    )
    return subparser


def validate_methods_args(parser: ArgumentParser, args: Namespace) -> None:
    """Validate the methods command arguments."""
    if not is_remote_source(args.yaml) and not Path(args.yaml).exists():
        parser.error(f"Input file does not exist: {args.yaml}")

    if args.output and args.output.exists() and not args.output.is_file():
        parser.error(f"Output path exists but is not a file: {args.output}")


def run_methods(parser: ArgumentParser, args: Namespace) -> None:
    """Run the methods command."""
    validate_methods_args(parser, args)

    spec = load_spec(args.yaml, auth_profile=args.auth_profile)
    methods_text = methods(spec, args.modality)

    if args.output:
        args.output.write_text(methods_text)
    else:
        print(methods_text)


def _methods_json(obj: Assay | Region) -> str:
    """Serialize display values without changing the caller's model."""
    data = obj.model_dump()
    # JSON would replace SequenceType.FIXED with its value, "fixed".
    regions = list(data["library_spec"]) if isinstance(obj, Assay) else [data]
    while regions:
        region = regions.pop()
        region["sequence_type"] = str(region["sequence_type"])
        regions.extend(region["regions"])

    # An explicitly null ID prints as None, not the loader's default "auto-id".
    protocols = data.get("sequence_protocol")
    if isinstance(protocols, list):
        for protocol in protocols:
            protocol["protocol_id"] = str(protocol["protocol_id"])
    return _json.dumps(data)


def methods(spec: Assay, modality: str) -> str:
    """Generate methods section for spec and modality."""
    core = _native.require("methods", "methods_json")
    return core.methods_json(_methods_json(spec), modality, include_header=True)


def format_library_spec(spec: Assay, modality: str) -> str:
    """Format library specification for methods section."""
    core = _native.require("methods", "methods_json")
    return core.methods_json(_methods_json(spec), modality, include_header=False)


def format_region(region: Region, idx: int = 1) -> str:
    """Format region for methods section."""
    core = _native.require("methods", "methods_region")
    return core.methods_region(_methods_json(region), str(idx))


def format_read(read: Read, idx: int = 1) -> str:
    """Format read for methods section."""
    core = _native.require("methods", "methods_read")
    return core.methods_read(read.model_dump_json(), str(idx))


def format_read_file(file: File, idx: int = 1) -> str:
    """Format read file for methods section."""
    core = _native.require("methods", "methods_file")
    return core.methods_file(file.filename, str(idx))
