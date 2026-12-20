"""Use the wheel's Rust implementation when available in this checkout."""

try:
    import seqspec._core as core
except ModuleNotFoundError as exc:
    if exc.name != "seqspec._core":
        raise
    core = None
except ImportError as exc:
    # Older editable installs shipped a library with no Python entry point.
    if "PyInit__core" not in str(exc):
        raise
    core = None


def require(command: str, operation: str):
    """Reject missing or outdated extensions only for commands that need them."""
    if core is None or not hasattr(core, operation):
        raise ImportError(
            f"seqspec {command} requires the Rust extension. Reinstall seqspec or "
            "run 'uv pip install -e .' from the source checkout."
        )
    return core


def resolve(spec, kind: str, path: list[int]):
    """Return the original Python object at a path from find, file, or onlist."""
    if kind == "read":
        return spec.sequence_spec[path[0]]
    if kind == "file":
        return spec.sequence_spec[path[0]].files[path[1]]
    region = spec.library_spec[path[0]]
    for child in path[1:]:
        region = region.regions[child]
    return region.onlist if kind == "onlist" else region
