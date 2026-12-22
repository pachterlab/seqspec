"""Python API and CLI for onlist selection and joins in Rust."""

from argparse import ArgumentParser, Namespace, RawTextHelpFormatter
from pathlib import Path
from typing import Dict, List

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.Read import Read  # noqa: F401 - legacy re-export
from seqspec.Region import (
    Onlist,
    itx_read,  # noqa: F401 - legacy re-export
    project_regions_to_coordinates,  # noqa: F401 - legacy re-export
)
from seqspec.region_type import region_type_matches  # noqa: F401 - legacy re-export
from seqspec.seqspec_find import find_by_region_id, find_by_region_type  # noqa: F401
from seqspec.utils import (
    _local_entries,
    _remote_entries,
    load_spec,
    local_onlist_locator,  # noqa: F401 - legacy re-export
    map_read_id_to_regions,  # noqa: F401 - legacy re-export
    read_local_list,
    read_remote_list,
)


def setup_onlist_args(parser) -> ArgumentParser:
    """Create and configure the onlist command subparser."""
    subparser = parser.add_parser(
        "onlist",
        description="""
Get onlist file for specific region. Onlist is a list of permissible sequences for a region.

Examples:
seqspec onlist -m rna -s read -i rna_R1 spec.yaml                           # Get onlist URLs for the element in the R1.fastq.gz read
seqspec onlist -m rna -s region-type -i barcode spec.yaml                   # Get onlist URLs for barcode region type
seqspec onlist -m rna -s read -i rna_R1 -o output.txt spec.yaml             # Download and save onlist files
seqspec onlist -m rna -s read -i rna_R1 -f product -o joined.txt spec.yaml  # Join multiple onlists
---
        """,
        help="Get onlist file for elements in seqspec file",
        formatter_class=RawTextHelpFormatter,
    )
    subparser_required = subparser.add_argument_group("required arguments")
    subparser.add_argument("yaml", help="Sequencing specification yaml file", type=Path)

    subparser.add_argument(
        "-o",
        "--output",
        metavar="OUT",
        help="Path to output file (required for download/join operations)",
        type=Path,
        default=None,
    )
    choices = ["read", "region", "region-type"]
    subparser.add_argument(
        "-s",
        "--selector",
        metavar="SELECTOR",
        help=f"Selector for ID, [{', '.join(choices)}] (default: read)",
        type=str,
        default="read",
        choices=choices,
    )

    format_choices = ["product", "multi"]
    subparser.add_argument(
        "-f",
        "--format",
        metavar="FORMAT",
        type=str,
        default=None,
        choices=format_choices,
        help=f"Format for combining multiple onlists ({', '.join(format_choices)})",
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
    subparser_required.add_argument(
        "-m",
        "--modality",
        metavar="MODALITY",
        help="Modality",
        type=str,
        default=None,
        required=True,
    )
    subparser.add_argument(
        "--auth-profile",
        metavar="PROFILE",
        help="Authentication profile for remote onlists",
        type=str,
        default=None,
    )

    return subparser


def validate_onlist_args(parser: ArgumentParser, args: Namespace) -> None:
    """Validate the onlist command arguments."""
    if not Path(args.yaml).exists():
        parser.error(f"Input file does not exist: {args.yaml}")

    if args.output and Path(args.output).exists() and not Path(args.output).is_file():
        parser.error(f"Output path exists but is not a file: {args.output}")


def run_onlist(parser: ArgumentParser, args: Namespace) -> None:
    """Run the onlist command."""
    validate_onlist_args(parser, args)

    base_path = args.yaml.parent.absolute()
    spec = load_spec(args.yaml)

    regions = _onlist_regions(spec, args.modality, args.selector, args.id)
    onlists = [region.onlist for region in regions]

    if not onlists:
        print("No onlists found")
        return

    # Determine operation based on arguments
    if args.format:
        # Join operation - requires download and output path
        save_path = args.output or Path(args.yaml).resolve().parent
        contents = [
            _local_entries(region.onlist, base_path, region)
            if region.onlist.urltype == "local"
            else _remote_entries(region.onlist, args.auth_profile, region)
            for region in regions
        ]
        core = _native.require("onlist", "save_onlist_rows")
        core.save_onlist_rows(contents, args.format, save_path)
        print(save_path)
    elif args.output:
        # Download operation - download remote files to output location
        result_paths = _onlist_paths(
            onlists, base_path, args.output, args.auth_profile, regions
        )
        for path_info in result_paths:
            print(f"{path_info['url']}")
    else:
        # List URLs operation - just return the URLs
        urls = get_onlist_urls(onlists, base_path)
        for url_info in urls:
            print(f"{url_info['url']}")


def _onlist_regions(spec, modality, selector, id):
    core = _native.require("onlist", "onlist_paths")
    fields = {"modalities", "library_spec"}
    if selector != "region":
        fields.add("sequence_spec")
    paths = core.onlist_paths(
        spec.model_dump_json(include=fields), modality, selector, id
    )
    return [_native.resolve(spec, "region", path) for path in paths]


def get_onlists(spec: Assay, modality: str, selector: str, id: str) -> List[Onlist]:
    """Get onlists based on selector type."""
    onlists = [r.onlist for r in _onlist_regions(spec, modality, selector, id)]
    # Read coordinates historically held copies; region lookups return references.
    if selector == "read":
        return [item.model_copy(deep=True) for item in onlists]
    return onlists


def get_onlist_urls(onlists: List[Onlist], base_path: Path) -> List[Dict[str, str]]:
    """Get URLs for onlists without downloading."""
    return _onlist_paths(onlists, base_path)


def download_onlists_to_path(
    onlists: List[Onlist],
    output_path: Path,
    base_path: Path,
    auth_profile: str | None = None,
) -> List[Dict[str, str]]:
    """Download remote onlists and return local paths."""
    return _onlist_paths(onlists, base_path, output_path, auth_profile)


def _onlist_paths(
    onlists, base_path, output_path=None, auth_profile=None, regions=None
):
    core = _native.require("onlist", "onlist_url")
    paths = []
    for i, onlist in enumerate(onlists):
        url = core.onlist_url(onlist.model_dump_json(), base_path, output_path)
        if output_path is not None and onlist.urltype != "local":
            content = (
                _remote_entries(onlist, auth_profile, regions[i])
                if regions is not None
                else read_remote_list(onlist, auth_profile=auth_profile)
            )
            write_onlist(content, Path(url))
        paths.append({"file_id": onlist.file_id, "url": url})
    return paths


def join_onlists_and_save(
    onlists: List[Onlist],
    format_type: str,
    output_path: Path,
    base_path: Path,
    auth_profile: str | None = None,
) -> str:
    """Download onlists, join them, and save to output path."""
    core = _native.require("onlist", "save_onlist_rows")
    # Bare Onlist objects do not carry region or column metadata.
    contents = [
        read_local_list(item, str(base_path))
        if item.urltype == "local"
        else read_remote_list(item, auth_profile=auth_profile)
        for item in onlists
    ]
    core.save_onlist_rows(contents, format_type, output_path)
    return str(output_path)


def _onlist_rows(contents, format_type):
    core = _native.require("onlist", "onlist_rows")
    return core.onlist_rows(contents, format_type)


def join_onlist_contents(
    onlist_contents: List[List[str]], format_type: str
) -> List[str]:
    """Join multiple onlist contents using specified format."""
    return list(_onlist_rows(onlist_contents, format_type))


def write_onlist(onlist: List[str], path: Path) -> None:
    """Write onlist content to file."""
    with open(path, "w") as f:
        for line in onlist:
            f.write(f"{line}\n")


def join_product_onlist(lsts: List[List[str]]):
    """Join onlists using product (cartesian product)."""
    yield from _onlist_rows(lsts, "product")


def join_multi_onlist(lsts: List[List[str]]):
    """Join onlists using multi (zip with padding)."""
    yield from _onlist_rows(lsts, "multi")
