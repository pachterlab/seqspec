"""Python API and CLI for the Rust seqspec checker."""

import json
import os
from argparse import ArgumentParser, Namespace, RawTextHelpFormatter
from pathlib import Path
from typing import Dict, List, Optional

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.utils import file_exists, is_remote_source, load_spec


def setup_check_args(parser):
    """Create and configure the check command subparser."""
    subparser = parser.add_parser(
        "check",
        description="""
Validate seqspec file against the specification schema.

Examples:
seqspec check spec.yaml
seqspec check --strict-ontology --skip external spec.yaml
---
""",
        help="Validate seqspec file against specification",
        formatter_class=RawTextHelpFormatter,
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
        "-s",
        "--skip",
        metavar="SKIP",
        help="Skip checks",
        type=str,
        default=None,
        choices=["external", "igvf", "igvf_onlist_skip", "structural"],
    )
    subparser.add_argument(
        "--strict-ontology",
        action="store_true",
        help="Treat unregistered RGN identifiers as errors instead of warnings",
    )
    subparser.add_argument(
        "--auth-profile",
        metavar="PROFILE",
        help="Authentication profile for remote resource checks",
        type=str,
        default=os.environ.get("SEQSPEC_AUTH_PROFILE"),
    )

    subparser.add_argument(
        "yaml", help="Path or URL to sequencing specification YAML", type=str
    )

    return subparser


def validate_check_args(parser: ArgumentParser, args: Namespace) -> None:
    """Validate the check command arguments."""
    if not is_remote_source(args.yaml) and not Path(args.yaml).exists():
        parser.error(f"Input file does not exist: {args.yaml}")

    if args.output and Path(args.output).exists() and not Path(args.output).is_file():
        parser.error(f"Output path exists but is not a file: {args.output}")


def make_diagnostic(
    severity: str, error_type: str, error_message: str, error_object: str
):
    return {
        "severity": severity,
        "error_type": error_type,
        "error_message": error_message,
        "error_object": error_object,
    }


def normalize_diagnostics(diagnostics: List[Dict]) -> List[Dict]:
    return [
        make_diagnostic(
            severity=diagnostic.get("severity", "error"),
            error_type=diagnostic["error_type"],
            error_message=diagnostic["error_message"],
            error_object=diagnostic["error_object"],
        )
        for diagnostic in diagnostics
    ]


def format_error(errobj, idx=0):
    severity = errobj.get("severity", "error")
    return f"[{severity} {idx}] {errobj['error_message']}"


def has_error_diagnostics(diagnostics: List[Dict]) -> bool:
    return any(
        diagnostic.get("severity", "error") == "error" for diagnostic in diagnostics
    )


def seqspec_check(
    spec: Assay,
    filter_type: Optional[str] = None,
    auth_profile: Optional[str] = None,
    *,
    strict_ontology: bool = False,
) -> List[Dict]:
    """Core functionality to check a seqspec and return filtered diagnostics.

    Args:
        spec: The Assay object to check
        filter_type: Optional check mode or diagnostic filter
        auth_profile: Optional profile for remote resource checks
        strict_ontology: Report unregistered RGN identifiers as errors

    Returns:
        List of diagnostic dictionaries
    """
    if strict_ontology and filter_type == "structural":
        raise ValueError("--strict-ontology cannot be combined with --skip structural")
    errors = check(
        spec,
        auth_profile=auth_profile,
        include_external=filter_type != "external",
        strict_ontology=strict_ontology,
    )

    if filter_type and filter_type != "external":
        errors = filter_errors(errors, filter_type)
    return errors


def run_check(parser: ArgumentParser, args: Namespace):
    """Run the check command."""
    validate_check_args(parser, args)

    spec = load_spec(args.yaml, strict=False, auth_profile=args.auth_profile)
    errors = seqspec_check(
        spec, args.skip, args.auth_profile, strict_ontology=args.strict_ontology
    )

    if args.output:
        with open(args.output, "w") as f:
            for idx, e in enumerate(errors, 1):
                print(format_error(e, idx), file=f)
    else:
        for idx, e in enumerate(errors, 1):
            print(format_error(e, idx))
    if has_error_diagnostics(errors):
        raise SystemExit(1)
    return errors


IGVF_FILTERS = [
    {"error_type": "check_schema", "error_object": "'lib_struct'"},
    {"error_type": "check_schema", "error_object": "'library_protocol'"},
    {"error_type": "check_schema", "error_object": "'library_kit'"},
    {"error_type": "check_schema", "error_object": "'sequence_protocol'"},
    {"error_type": "check_schema", "error_object": "'sequence_kit'"},
    {"error_type": "check_schema", "error_object": "'md5'"},
]
IGVF_ONLIST_SKIP_FILTERS = IGVF_FILTERS + [
    {"error_type": "check_onlist_files_exist", "error_object": "onlist"},
    {"error_type": "check_onlist_contents", "error_object": "onlist"},
]
STRUCTURAL_CHECK_TYPES = [
    "check_region_types",
    "check_unique_modalities",
    "check_region_ids_modalities",
    "check_unique_read_ids",
    "check_unique_read_primer_strand_pairs",
    "check_unique_region_ids",
    "check_read_modalities",
    "check_primer_ids_in_region_ids",
    "check_primer_regions",
    "check_sequence_types",
    "check_region_lengths",
    "check_sequence_lengths",
    "check_read_lengths",
    "check_read_file_count",
    "check_region_against_subregion_length",
    "check_region_against_subregion_sequence",
    "check_read_length_against_library",
    "check_overlapping_read_regions",
]


def filter_errors(errors, filter_type):
    if filter_type == "structural":
        return [
            error
            for error in errors
            if error["error_type"] not in STRUCTURAL_CHECK_TYPES
        ]

    filters = None
    if filter_type == "igvf":
        filters = IGVF_FILTERS
    elif filter_type == "igvf_onlist_skip":
        filters = IGVF_ONLIST_SKIP_FILTERS

    if filters:
        ferrors = []
        for error in errors:
            # Check if this specific error combination exists in the filters
            should_filter = any(
                error["error_type"] == filter_item["error_type"]
                and error["error_object"] == filter_item["error_object"]
                for filter_item in filters
            )

            # Only keep errors that don't match our filter criteria
            if not should_filter:
                ferrors.append(error)
        return ferrors
    else:
        return errors


_SCHEMA_MESSAGES = {
    "alternatives": "{value!r} is not valid under any of the given schemas",
    "enum": "{value!r} is not one of {constraint!r}",
    "pattern": "{value!r} does not match {constraint!r}",
    "minimum": "{value!r} is less than the minimum of {constraint}",
    "maximum": "{value!r} is greater than the maximum of {constraint}",
    "exclusiveMinimum": "{value!r} is less than or equal to the minimum of {constraint}",
    "minLength": "{value!r} should be non-empty",
    "type": "{value!r} is not of type {constraint!r}",
    "other": "{constraint}",
}


def _schema_diagnostic(pointer, value, keyword, constraint):
    """Render a Rust schema failure using the existing Python path and message."""
    parts = [
        part if part.isdecimal() else repr(part.replace("~1", "/").replace("~0", "~"))
        for part in pointer.split("/")[1:]
    ]
    location = f"spec[{']['.join(parts)}]"
    message = _SCHEMA_MESSAGES[keyword].format(value=value, constraint=constraint)
    return make_diagnostic(
        "error",
        "check_schema",
        f"{message} in {location}",
        parts[-1] if parts else "spec",
    )


def check(
    spec: Assay,
    auth_profile: Optional[str] = None,
    include_external: bool = True,
    *,
    strict_ontology: bool = False,
):
    """Run the Rust checks, preserving Python's resource lookup and diagnostics."""

    def exists(url):
        return file_exists(url, auth_profile)

    spec_path = getattr(spec, "_spec_path", None)
    spec_base = Path(spec_path).parent if spec_path else None
    schema, diagnostics = json.loads(
        _native.require("check", "check_json").check_json(
            spec.model_dump_json(),
            spec_base,
            exists if include_external else None,
            strict_ontology=strict_ontology,
        )
    )
    for diagnostic in diagnostics:
        if diagnostic["error_type"] == "check_region_ids_modalities":
            ids = [r.region_id for r in spec.library_spec]
            diagnostic["error_message"] = (
                f"Top-level region IDs {ids} must match modalities {spec.modalities} in order"
            )
    return [_schema_diagnostic(*issue) for issue in schema] + diagnostics


def check_region_types(spec: Assay, errors, idx, *, strict_ontology: bool = False):
    """Check explicit ontology annotations without guessing legacy assay roles."""
    core = _native.require("check", "check_region_types_json")
    diagnostics = json.loads(
        core.check_region_types_json(
            spec.model_dump_json(), strict_ontology=strict_ontology
        )
    )
    errors.extend(diagnostics)
    return errors, idx + len(diagnostics)
