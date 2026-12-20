---
title: Installation
date: 2025-08-22
authors:
  - name: A. Sina Booeshaghi
---

# Installation

The development version can be installed with

```bash
# using pip
pip install git+https://github.com/pachterlab/seqspec@devel
# using uv
uv pip install git+https://github.com/pachterlab/seqspec@devel
```

The official release can be installed directly from pypi

```bash
# using pip
pip install seqspec
# using uv
uv pip install seqspec
```

Install from source if you want the current working tree.

```bash
# Python package with the Rust core
uv pip install -e .

# standalone Rust CLI
cargo install --path .
```

All 16 active Python commands use the Rust extension. Python still handles
argument parsing, model validation, file I/O and serialization. For `print`,
Rust computes the coordinates and label positions. Python still returns
an editable Matplotlib figure for PNG and PDF output.

The Python API is unchanged. For example,
`seqspec_check(spec, filter_type="external")` takes an `Assay` and returns a
list of diagnostics without checking local or remote files.
`seqspec_find(spec, "region-type", "rna", "barcode")` returns the matching
regions in the original assay, so editing a returned region updates the assay.
`seqspec_format(spec)` updates the existing regions in place and returns the
same `Assay`. In contrast, `seqspec_split(spec)` returns one independent
`Assay` per modality in the order listed in the spec. Editing a split assay
does not change the original or any other split assay.

Wheels include the extension. From a source checkout, run
`uv pip install -e .` before testing and after editing Rust. This rebuilds the
extension in the checkout.

Verify the installation.

```bash
seqspec --version
seqspec auth path
```

`seqspec` accepts plain YAML and gzipped YAML (`.yaml.gz`). Remote resources can be configured with `seqspec auth` and used with `--auth-profile` in commands such as `seqspec check` and `seqspec onlist`.
