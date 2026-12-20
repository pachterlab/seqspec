"""Utility functions for printing seqspec files.

This module contains shared functionality used by both seqspec_print.py and seqspec_print_html.py.
"""

from typing import List, Tuple

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.Region import complement_sequence as complement_sequence
from seqspec.Region import (
    project_regions_to_coordinates as project_regions_to_coordinates,
)


def libseq(spec: Assay, modality: str) -> Tuple[List[str], List[str]]:
    """Get library sequence parts for a specific modality.

    Args:
        spec: The seqspec specification.
        modality: The modality to get parts for.

    Returns:
        Tuple of (positive strand parts, negative strand parts).
    """
    return _native.require("print", "strand_lines").strand_lines(spec, modality)


def format_libseq(spec: Assay, modality: str, p: List[str], n: List[str]) -> str:
    """Format library sequence for a specific modality.

    Args:
        spec: The seqspec specification.
        modality: The modality to format.
        p: Positive strand parts.
        n: Negative strand parts.

    Returns:
        The formatted string.
    """
    return _native.require("print", "format_strands").format_strands(
        spec, modality, p, n
    )
