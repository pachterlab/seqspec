"""Index module for seqspec CLI.

This module provides functionality to identify the position of elements in a spec for use in downstream tools.
"""

import os
import warnings
from argparse import SUPPRESS, ArgumentParser, Namespace, RawTextHelpFormatter
from pathlib import Path
from typing import List, Optional

from pydantic import BaseModel, Field, TypeAdapter

from seqspec import _native
from seqspec.Assay import Assay

# Preserve the helper imports available from this module in earlier releases.
from seqspec.Region import (  # noqa: F401
    RegionCoordinate,
    RegionCoordinateDifference,
    complement_sequence,
    itx_read,
    project_regions_to_coordinates,
)
from seqspec.region_type import (  # noqa: F401
    is_cell_or_nucleus_barcode,
    is_feature,
    is_genome,
    is_index5,
    is_index7,
    is_linker,
    is_molecule_barcode,
    is_technical_skip,
    is_transcript,
    region_type_display,
    region_type_matches,
    region_type_tool_label,
)
from seqspec.region_type import region_type_values as _type_values
from seqspec.seqspec_file import list_files_by_file_id  # noqa: F401
from seqspec.seqspec_find import find_by_region_id  # noqa: F401
from seqspec.utils import (
    is_remote_source,
    load_spec,
    map_read_id_to_regions,  # noqa: F401
)


class Coordinate(BaseModel):
    query_id: str
    query_name: str
    query_type: str
    rcv: List[RegionCoordinate]
    strand: str = "pos"
    offset: int = Field(default=0, ge=0, exclude_if=lambda n: n == 0)


_COORDINATES = TypeAdapter(list[Coordinate])
_CUTS = TypeAdapter(list[RegionCoordinate])
_RELATIVE = TypeAdapter(list[tuple[int, int, RegionCoordinate]])
_DIFFERENCES = TypeAdapter(list[RegionCoordinateDifference])
_FORMATS = (
    "chromap",
    "fgbio",
    "kb",
    "kb-single",
    "relative",
    "seqkit",
    "simpleaf",
    "starsolo",
    "splitcode",
    "tab",
    "zumis",
)


def setup_index_args(parser) -> ArgumentParser:
    """Create and configure the index command subparser."""
    subparser = parser.add_parser(
        "index",
        description="""
Identify the position of elements in a spec for use in downstream tools.

Examples:
seqspec index -m rna -s file -t kb spec.yaml                              # Index file elements in kallisto bustools format
seqspec index -m rna -s file spec.yaml                                    # Index file elements corresponding to reads
seqspec index -m rna -s read -i rna_R1 spec.yaml                          # Index read elements in rna_R1
seqspec index -m rna -s file -i rna_R1.fastq.gz,rna_R2.fastq.gz spec.yaml # Index file elements in rna reads
---
""",
        help="Identify position of elements in seqspec file",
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
        "--subregion-type",
        metavar="SUBREGIONTYPE",
        help=SUPPRESS,
        type=str,
        default=None,
    )

    choices = list(_FORMATS)
    subparser.add_argument(
        "-t",
        "--tool",
        metavar="TOOL",
        help=f"Tool, [{', '.join(choices)}] (default: tab)",
        default="tab",
        type=str,
        choices=choices,
    )
    # the object we are using to index
    choices = ["read", "region", "file"]
    subparser.add_argument(
        "-s",
        "--selector",
        metavar="SELECTOR",
        help=f"Selector for ID, [{', '.join(choices)}] (default: read)",
        type=str,
        default="read",
        choices=choices,
    )
    subparser.add_argument(
        "--rev", help="Returns 3'->5' region order", action="store_true"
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
        "--ids",
        metavar="IDs",
        help="IDs",
        type=str,
        default=None,
        required=False,
    )

    subparser.add_argument(
        "--no-overlap",
        help="Drop duplicate source slices; refuse partial or uncertain overlaps",
        action="store_true",
        dest="overlap",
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


def validate_index_args(parser: ArgumentParser, args: Namespace) -> None:
    """Validate the index command arguments."""

    if not is_remote_source(args.yaml) and not Path(args.yaml).exists():
        parser.error(f"Input file does not exist: {args.yaml}")

    if args.output and Path(args.output).exists() and not Path(args.output).is_file():
        parser.error(f"Output path exists but is not a file: {args.output}")


def _core():
    return _native.require("index", "format_index")


def _assay_json(spec: Assay) -> str:
    # Legacy kit and protocol metadata are not required for indexing.
    return spec.model_dump_json(
        exclude={"sequence_kit", "library_kit", "sequence_protocol", "library_protocol"}
    )


def seqspec_index(
    spec: Assay,
    modality: str,
    ids: List[str],
    idtype: str,
    rev: bool = False,
) -> List[Coordinate]:
    """Core functionality to get index information from the spec.

    Args:
        spec: The Assay object to index
        modality: The modality to index
        ids: List of IDs to index
        idtype: Type of ID (read, region, file)
        rev: Whether to return 3'->5' region order

    Returns:
        List of Coordinate objects containing region coordinates and strand information
    """
    if idtype not in {"file", "read", "region"}:
        raise KeyError(idtype)
    result = _core().index_json(_assay_json(spec), modality, ids or [], idtype, rev)
    return _COORDINATES.validate_json(result)


def format_index(
    indices: List[Coordinate], fmt: str, subregion_type: Optional[str] = None
) -> str:
    """Format index information into a specific output format.

    Args:
        indices: List of index dictionaries from seqspec_index
        fmt: Output format to use
        subregion_type: Optional subregion type for filtering

    Returns:
        Formatted index information as a string
    """
    if fmt not in _FORMATS:
        warnings.warn(
            f"Unknown format '{fmt}'. Valid formats are: {', '.join(_FORMATS)}"
        )
        return ""
    return _core().format_index(
        _COORDINATES.dump_json(indices),
        fmt,
        subregion_type if fmt == "seqkit" else None,
    )


def run_index(parser: ArgumentParser, args: Namespace) -> None:
    """Run the index command."""
    validate_index_args(parser, args)

    spec = load_spec(args.yaml, auth_profile=args.auth_profile)
    ids = args.ids.split(",") if args.ids else []

    indices = seqspec_index(
        spec,
        args.modality,
        ids,
        args.selector,
        args.rev,
    )

    # filter index for no overlap if requested
    if args.overlap:
        indices = filter_index_no_overlap(indices)

    result = format_index(indices, args.tool, args.subregion_type)

    if args.output:
        with open(args.output, "w") as f:
            print(result, file=f)
    else:
        print(result)


def filter_index_no_overlap(indices: List[Coordinate]) -> List[Coordinate]:
    """Drop duplicate source slices in place, keeping disjoint slices of a region."""
    masks = _core().index_overlap_masks(_COORDINATES.dump_json(indices))
    for coord, mask in zip(indices, masks):
        coord.rcv = [cut for cut, keep in zip(coord.rcv, mask) if keep]
    return indices


def _select(
    spec: Assay, modality: str, selector: str, ids: Optional[List[str]] = None
) -> List[Coordinate]:
    result = _core().index_select_json(_assay_json(spec), modality, selector, ids)
    return _COORDINATES.validate_json(result)


def get_index_by_files(spec: Assay, modality: str) -> List[Coordinate]:
    return _select(spec, modality, "file")


def get_index_by_reads(spec: Assay, modality: str) -> List[Coordinate]:
    return _select(spec, modality, "read")


def get_index_by_regions(spec: Assay, modality: str) -> List[Coordinate]:
    return _select(spec, modality, "region")


def get_index_by_file_ids(
    spec: Assay, modality: str, file_ids: List[str]
) -> List[Coordinate]:
    return _select(spec, modality, "file", file_ids)


def get_index_by_region_ids(
    spec: Assay, modality: str, region_ids: List[str]
) -> List[Coordinate]:
    return _select(spec, modality, "region", region_ids)


def get_index_by_read_ids(
    spec: Assay, modality: str, read_ids: List[str]
) -> List[Coordinate]:
    return _select(spec, modality, "read", read_ids)


def get_coordinate_by_region_id(
    spec: Assay, modality: str, region_id: str
) -> Coordinate:
    return get_index_by_region_ids(spec, modality, [region_id])[0]


def get_coordinate_by_read_id(spec: Assay, modality: str, read_id: str) -> Coordinate:
    return get_index_by_read_ids(spec, modality, [read_id])[0]


FEATURE_REGION_TYPES = {"CDNA", "GDNA", "PROTEIN", "TAG", "SGRNA_TARGET"}
FGBIO_TEMPLATE_REGION_TYPES = {
    "ATAC",
    "CDNA",
    "CRISPR",
    "GDNA",
    "HIC",
    "METHYL",
    "PROTEIN",
    "RNA",
    "SGRNA_TARGET",
    "TAG",
}
FGBIO_SKIP_REGION_TYPES = {
    "ILLUMINA_P5",
    "ILLUMINA_P7",
    "LINKER",
    "ME1",
    "ME2",
    "NEXTERA_READ1",
    "NEXTERA_READ2",
    "POLY_A",
    "POLY_C",
    "POLY_G",
    "POLY_T",
    "S5",
    "S7",
    "TRUSEQ_READ1",
    "TRUSEQ_READ2",
}


def fgbio_operator(region_type) -> str:
    return _core().fgbio_operator(_type_values(region_type))


def format_fgbio_read_structure(coord: Coordinate) -> str:
    return format_fgbio([coord])


def format_chromap(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "chromap", subregion_type)


def format_fgbio(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "fgbio", subregion_type)


def format_kallisto_bus(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "kb", subregion_type)


def format_kallisto_bus_force_single(
    indices: List[Coordinate], subregion_type=None
) -> str:
    return format_index(indices, "kb-single", subregion_type)


def format_relative(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "relative", subregion_type)


def format_seqkit_subseq(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "seqkit", subregion_type)


def format_simpleaf(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "simpleaf", subregion_type)


def format_starsolo(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "starsolo", subregion_type)


def format_splitcode(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "splitcode", subregion_type)


def format_tab(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "tab", subregion_type)


def format_zumis(indices: List[Coordinate], subregion_type=None) -> str:
    return format_index(indices, "zumis", subregion_type)


def stable_deduplicate_fqs(fqs):
    return list(dict.fromkeys(fqs))


def compute_relative(rcs):
    cuts = list(rcs)
    pairs = _core().index_relative_json(_CUTS.dump_json(cuts))
    return [
        RegionCoordinateDifference(obj=cuts[i], fixed=cuts[j], rgncdiff=diff)
        for i, j, diff in _RELATIVE.validate_json(pairs)
    ]


def filter_differences(d, filter_region_type="linker"):
    diffs = list(d)
    mask = _core().index_filter_differences(
        [
            (_type_values(x.obj.region_type), _type_values(x.fixed.region_type))
            for x in diffs
        ],
        filter_region_type,
    )
    return [diff for diff, keep in zip(diffs, mask) if keep]


def _labels(objects):
    return _core().index_tool_labels([_type_values(obj.region_type) for obj in objects])


def filter_groupby_region_type(g, keep=["umi", "barcode", "cdna"]):
    labels = _labels(group["obj"] for group in g.values())
    for key, label in zip(list(g), labels):
        if label not in keep:
            g.pop(key)
    return g


def group_diff(d):
    groups = {}
    for entry in d:
        obj = entry["obj"]
        row = {key: entry[key] for key in ("obj", "fixed", "diff", "loc")}
        groups.setdefault(obj.region_id, (obj, []))[1].append(row)
    return groups


def _group_differences(keys, diffs):
    groups = {}
    for key, diff in zip(keys, diffs):
        group = groups.setdefault(key, {"obj": diff.obj, "rgncdiffs": []})
        group["rgncdiffs"].append(diff)
    return groups


def groupby_region_id(rgns):
    diffs = list(rgns)
    return _group_differences((diff.obj.region_id for diff in diffs), diffs)


def groupby_region_type(rgns):
    diffs = list(rgns)
    return _group_differences(_labels(diff.obj for diff in diffs), diffs)


def format_splitcode_row(obj, rgncdiffs, idx=0, rev=False, complement=False):
    label, row = _core().format_splitcode_row(
        obj.model_dump_json(),
        _DIFFERENCES.dump_json(list(rgncdiffs)),
        idx,
        rev,
        complement,
    )
    return {"region_type": label, "fmt": row}
