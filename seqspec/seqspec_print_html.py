"""Render seqspec HTML views.

This module renders a single self-contained HTML page that shows the library
geometry for each modality and lets the user inspect metadata by selecting
regions and reads in the diagram.
"""

import json
from importlib.resources import files
from typing import Any

from seqspec import _native
from seqspec.Assay import Assay
from seqspec.Region import Region
from seqspec.Region import (
    project_regions_to_coordinates as project_regions_to_coordinates,
)
from seqspec.region_type import region_type_display as region_type_display

REPOSITORY_URL = "https://github.com/pachterlab/seqspec"


def print_seqspec_html(spec: Assay) -> str:
    """Render a self-contained HTML view for a seqspec assay."""
    payload = build_seqspec_view_data(spec)
    return render_seqspec_html(payload, spec.seqspec_version or "")


def build_seqspec_view_data(spec: Assay) -> dict[str, Any]:
    """Build the JSON payload consumed by the seqspec HTML viewer."""
    return _native.require("print", "print_view").print_view(spec)


def build_modality_view(spec: Assay, modality: str) -> dict[str, Any]:
    """Build the HTML view payload for one modality."""
    return _native.require("print", "modality_view").modality_view(spec, modality)


def region_views(
    libspec: Region,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]], int]:
    """Build both the full region tree and the flattened leaf regions."""
    return walk_regions(libspec.regions, depth=0, bp_start=0)


def walk_regions(
    regions: list[Region],
    depth: int,
    bp_start: int,
    parent_region_id: str | None = None,
    path_region_ids: list[str] | None = None,
    path_names: list[str] | None = None,
) -> tuple[list[dict[str, Any]], list[dict[str, Any]], int]:
    """Walk a region tree and return region nodes, leaf regions, and the next bp offset."""
    return _native.require("print", "walk_regions").walk_regions(
        regions, depth, bp_start, parent_region_id, path_region_ids, path_names
    )


def region_node(
    region: Region,
    depth: int,
    parent_region_id: str | None,
    path_region_ids: list[str],
    path_names: list[str],
    start: int,
    end: int,
) -> dict[str, Any]:
    """Build one serialized region node."""
    return _native.require("print", "region_node").region_node(
        region, depth, parent_region_id, path_region_ids, path_names, start, end
    )


def project_read(libspec: Region, read) -> dict[str, Any] | None:
    """Project one read onto the library coordinate system."""
    return _native.require("print", "project_read").project_read(libspec, read)


def protocol_rows(entries: Any, modality: str, id_key: str) -> list[dict[str, Any]]:
    """Collect protocol or kit metadata rows for one modality."""
    return _native.require("print", "protocol_rows").protocol_rows(
        entries, modality, id_key
    )


def onlist_row(onlist) -> dict[str, Any] | None:
    """Convert an onlist object into a JSON row."""
    return _native.require("print", "file_row").file_row(onlist)


def file_row(file) -> dict[str, Any]:
    """Convert a read file into a JSON row."""
    return _native.require("print", "file_row").file_row(file)


def render_seqspec_html(payload: dict[str, Any], tool_version: str) -> str:
    """Render the final HTML page."""
    return _native.require("print", "html_report").html_report(
        json.dumps(payload, ensure_ascii=False),
        json.dumps(REPOSITORY_URL),
        json.dumps(tool_version),
    )


def asset_text(name: str) -> str:
    """Read a packaged asset file."""
    return files("seqspec.report_assets").joinpath(name).read_text(encoding="utf-8")


def escape_script_json(value: str) -> str:
    """Escape JSON before embedding it in a script tag."""
    return _native.require("print", "escape_script_json").escape_script_json(value)
