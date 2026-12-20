"""Python API and CLI for file selection and formatting in Rust."""

import os
from argparse import ArgumentParser, Namespace, RawTextHelpFormatter
from collections import defaultdict
from pathlib import Path
from typing import Dict, List, Optional

from pydantic import TypeAdapter

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.File import File
from seqspec.Region import Onlist
from seqspec.region_type import (
    region_type_matches as region_type_matches,
)  # Legacy re-export
from seqspec.utils import is_remote_source, load_spec, local_spec_base

_COLUMNS = TypeAdapter(dict[str, list[File | Onlist]])


def setup_file_args(parser) -> ArgumentParser:
    """Create and configure the file command subparser."""
    subparser = parser.add_parser(
        "file",
        description="""
List files present in seqspec file.

Examples:
seqspec file -m rna spec.yaml                                          # List paired read files
seqspec file -m rna -f interleaved spec.yaml                           # List interleaved read files
seqspec file -m rna -f list -k url spec.yaml                           # List urls of all read files
seqspec file -m rna -f list -s region -k all spec.yaml                 # List all files in regions
seqspec file -m rna -f json -s region-type -k all -i barcode spec.yaml # List files for barcode regions in json
---
""",
        help="List files present in seqspec file",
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
    subparser.add_argument(
        "-i",
        "--ids",
        metavar="IDs",
        help="Ids to list",
        type=str,
        default=None,
    )
    subparser_required.add_argument(
        "-m",
        "--modality",
        metavar="MODALITY",
        help="Modality",
        type=str,
        required=True,
    )
    choices = ["read", "region", "file", "region-type"]
    subparser.add_argument(
        "-s",
        "--selector",
        metavar="SELECTOR",
        help=f"Selector for ID, [{', '.join(choices)}] (default: read)",
        type=str,
        default="read",
        choices=choices,
    )
    choices = ["paired", "interleaved", "index", "list", "json"]
    subparser.add_argument(
        "-f",
        "--format",
        metavar="FORMAT",
        help=f"Format, [{', '.join(choices)}], default: paired",
        type=str,
        default="paired",
        choices=choices,
    )
    choices = [
        "file_id",
        "filename",
        "filetype",
        "filesize",
        "url",
        "urltype",
        "md5",
        "all",
    ]
    subparser.add_argument(
        "-k",
        "--key",
        metavar="KEY",
        help=f"Key, [{', '.join(choices)}], default: file_id",
        type=str,
        default="file_id",
        choices=choices,
    )

    # option to get the full path of the file
    subparser.add_argument(
        "--fullpath",
        help="Use full path for local files",
        action="store_true",
        default=False,
    )
    subparser.add_argument(
        "--auth-profile",
        metavar="PROFILE",
        help="Authentication profile for remote spec access",
        type=str,
        default=os.environ.get("SEQSPEC_AUTH_PROFILE"),
    )

    return subparser


def validate_file_args(parser: ArgumentParser, args: Namespace) -> None:
    """Validate the file command arguments."""
    if not is_remote_source(args.yaml) and not Path(args.yaml).exists():
        parser.error(f"Input file does not exist: {args.yaml}")

    if args.output and Path(args.output).exists() and not Path(args.output).is_file():
        parser.error(f"Output path exists but is not a file: {args.output}")

    if args.selector == "region-type" and not args.ids:
        parser.error("Selector 'region-type' requires --ids")

    if args.key not in {"file_id", "filename", "url"} and args.format in [
        "paired",
        "interleaved",
        "index",
    ]:
        parser.error(
            f"Format '{args.format}' valid only with key 'file_id', 'filename', or 'url'"
        )


def seqspec_file(
    spec: Assay,
    modality: str,
    ids: Optional[List[str]] = None,
    selector: str = "read",
) -> Dict[str, List[File]]:
    """Core functionality to list files from a seqspec.

    Args:
        spec: The Assay object to operate on
        modality: The modality to list files for
        ids: Optional list of IDs to filter by
        selector: Type of ID to filter by (read, region, file, region-type)

    Returns:
        Dictionary mapping IDs to lists of File objects
    """
    if selector not in ("read", "file", "region", "region-type") or (
        selector == "region-type" and not ids
    ):
        raise KeyError(selector)
    return _select_files(spec, modality, selector, ids or None)


def _select_files(
    spec: Assay, modality: str, selector: str, ids: Optional[List[str]] = None
) -> Dict[str, List[File]]:
    core = _native.require("file", "file_paths")
    fields = {"modalities"}
    if selector in ("read", "file"):
        fields.add("sequence_spec")
    if selector in ("region", "region-type") or (selector == "file" and ids is None):
        fields.add("library_spec")
    groups = core.file_paths(
        spec.model_dump_json(include=fields), modality, selector, ids
    )

    # The unfiltered union is a dict. All other selections return a defaultdict.
    files = {} if selector == "file" and ids is None else defaultdict(list)
    for key, paths in groups:
        first_kind, first_path = paths[0]
        if ids is None and first_kind == "file":
            # Unfiltered reads expose the caller's list, not just its members.
            files[key] = spec.sequence_spec[first_path[0]].files
        else:
            files[key] = [_native.resolve(spec, kind, path) for kind, path in paths]
    return files


def run_file(parser: ArgumentParser, args: Namespace) -> None:
    """Run the file command."""
    validate_file_args(parser, args)

    spec = load_spec(args.yaml, auth_profile=args.auth_profile)
    ids = args.ids.split(",") if args.ids else []
    spec_base = local_spec_base(args.yaml)

    files = seqspec_file(
        spec=spec,
        modality=args.modality,
        ids=ids,
        selector=args.selector,
    )

    if files:
        FORMAT = {
            "list": format_list_files_metadata,
            "paired": format_list_files,
            "interleaved": format_list_files,
            "index": format_list_files,
            "json": format_json_files,
        }

        result = FORMAT[args.format](
            files, args.format, args.key, spec_base, args.fullpath
        )

        if args.output:
            args.output.write_text(str(result))
        else:
            print(result)


def list_read_files(spec: Assay, modality: str) -> Dict[str, List[File]]:
    """List files for all reads in a modality."""
    return _select_files(spec, modality, "read")


def list_all_files(spec: Assay, modality: str) -> Dict[str, List[File]]:
    """List all files in a modality."""
    return _select_files(spec, modality, "file")


def list_onlist_files(spec, modality):
    """List onlists grouped by region ID."""
    return _select_files(spec, modality, "region")


def list_region_files(spec, modality):
    return list_onlist_files(spec, modality)


def _format_files(files, fmt, key, spec_fn, fp):
    core = _native.require("file", "format_files")
    try:
        return core.format_files(_COLUMNS.dump_json(files), fmt, key, spec_fn, fp)
    except AttributeError:
        # Report the original model class (File or Onlist) on a bad key.
        first = next(column[0] for column in files.values() if column)
        getattr(first, key)
        raise


def format_list_files_metadata(
    files: Dict[str, List[File]],
    fmt: str,
    k: str,
    spec_fn: Optional[Path] = None,
    fp: bool = False,
) -> str:
    """Format file metadata as a tab-separated list."""
    return _format_files(files, "list", k, spec_fn, fp)


def format_json_files(
    files: Dict[str, List[File]],
    fmt: str,
    k: str,
    spec_fn: Path = Path(""),
    fp: bool = False,
) -> str:
    """Format files as JSON."""
    return _format_files(files, "json", k, spec_fn, fp)


def format_list_files(
    files: Dict[str, List[File]],
    fmt: str,
    k: Optional[str] = None,
    spec_fn: Optional[Path] = None,
    fp: bool = False,
) -> str:
    """Format files as a list based on the format type."""
    if fmt not in ("paired", "interleaved", "index", "list"):
        return ""
    return _format_files(
        files, "plain-list" if fmt == "list" else fmt, k or "filename", spec_fn, fp
    )


def list_files_by_read_id(
    spec: Assay, modality: str, read_ids: List[str]
) -> Dict[str, List[File]]:
    """List files for specific read IDs."""
    return _select_files(spec, modality, "read", read_ids)


def list_files_by_file_id(
    spec: Assay, modality: str, file_ids: List[str]
) -> Dict[str, List[File]]:
    """List files for specific file IDs."""
    return _select_files(spec, modality, "file", file_ids)


def list_files_by_region_id(
    spec: Assay, modality: str, region_ids: List[str]
) -> Dict[str, List[File]]:
    """List files for specific region IDs."""
    return _select_files(spec, modality, "region", region_ids)


def list_files_by_region_type(
    spec: Assay, modality: str, region_types: List[str]
) -> Dict[str, List[File]]:
    """List files for specific region types."""
    return _select_files(spec, modality, "region-type", region_types)
