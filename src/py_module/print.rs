//! Print from the live models. Rust computes the library, read and label
//! coordinates; Python owns the public dictionaries and Matplotlib objects.
use crate::models::{read::Read, region::Region};
use crate::{seqspec_html as html, seqspec_print as ascii};
use pyo3::exceptions::{PyIndexError, PyOverflowError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList, PyString};
use serde::{de::DeserializeOwned, Serialize};

pub(super) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(library_tree, m)?)?;
    m.add_function(wrap_pyfunction!(strand_lines, m)?)?;
    m.add_function(wrap_pyfunction!(format_strands, m)?)?;
    m.add_function(wrap_pyfunction!(sequence_ascii, m)?)?;
    m.add_function(wrap_pyfunction!(print_view, m)?)?;
    m.add_function(wrap_pyfunction!(modality_view, m)?)?;
    m.add_function(wrap_pyfunction!(walk_regions, m)?)?;
    m.add_function(wrap_pyfunction!(region_node, m)?)?;
    m.add_function(wrap_pyfunction!(project_read, m)?)?;
    m.add_function(wrap_pyfunction!(protocol_rows, m)?)?;
    m.add_function(wrap_pyfunction!(file_row, m)?)?;
    m.add_function(wrap_pyfunction!(html_report, m)?)?;
    m.add_function(wrap_pyfunction!(escape_script_json, m)?)?;
    Ok(())
}

fn model<T: DeserializeOwned>(v: &Bound<'_, PyAny>) -> PyResult<T> {
    let json = v.call_method0("model_dump_json")?;
    serde_json::from_str(json.extract()?).map_err(super::json_error)
}

fn models<T: DeserializeOwned>(v: &Bound<'_, PyAny>) -> PyResult<Vec<T>> {
    v.try_iter()?.map(|x| model(&x?)).collect()
}

// A user can assign a str-backed enum to a live region. Its display string
// (used in the viewer) differs from the value serialized into a spec.
fn display_region(obj: &Bound<'_, PyAny>) -> PyResult<Region> {
    let mut region: Region = model(obj)?;
    let mut stack = vec![(obj.clone(), &mut region)];
    while let Some((item, node)) = stack.pop() {
        node.sequence_type = item.getattr("sequence_type")?.str()?.to_string();
        let children = item.getattr("regions")?;
        for (child, subregion) in children.try_iter()?.zip(&mut node.regions) {
            stack.push((child?, subregion));
        }
    }
    Ok(region)
}

fn to_python<'py>(py: Python<'py>, v: &impl Serialize) -> PyResult<Bound<'py, PyAny>> {
    let data = serde_json::to_string(v).map_err(super::json_error)?;
    py.import("json")?.call_method1("loads", (data,))
}

#[pyfunction]
fn library_tree(spec: &Bound<'_, PyAny>) -> PyResult<String> {
    let roots = models::<Region>(&spec.getattr("library_spec")?)?;
    let trees: Vec<_> = roots.iter().map(Region::to_newick).collect();
    Ok(format!("({})", trees.join(",")))
}

#[pyfunction]
fn strand_lines(spec: &Bound<'_, PyAny>, modality: &str) -> PyResult<(Vec<String>, Vec<String>)> {
    let lib = model(&spec.call_method1("get_libspec", (modality,))?)?;
    let reads = models(&spec.call_method1("get_seqspec", (modality,))?)?;
    ascii::strand_lines(&lib, &reads, modality).map_err(|err| {
        if err.starts_with("primer_id ") {
            PyIndexError::new_err("list index out of range")
        } else {
            PyOverflowError::new_err(err)
        }
    })
}

#[pyfunction]
fn format_strands(
    spec: &Bound<'_, PyAny>,
    modality: &str,
    p: Vec<String>,
    n: Vec<String>,
) -> PyResult<String> {
    let root = spec.call_method1("get_libspec", (modality,))?;
    Ok(ascii::format_strands(
        modality,
        root.getattr("sequence")?.extract()?,
        p,
        n,
    ))
}

#[pyfunction]
fn sequence_ascii(spec: &Bound<'_, PyAny>) -> PyResult<String> {
    let mut parts = Vec::new();
    for m in spec.getattr("modalities")?.extract::<Vec<String>>()? {
        let (pos, neg) = strand_lines(spec, &m)?;
        parts.push(format_strands(spec, &m, pos, neg)?);
    }
    Ok(parts.join("\n"))
}

fn fields<'py>(item: &Bound<'py, PyAny>, keys: &[&str]) -> PyResult<Bound<'py, PyDict>> {
    let row = PyDict::new(item.py());
    for &k in keys {
        row.set_item(k, item.getattr(k)?)?;
    }
    Ok(row)
}

#[pyfunction]
fn file_row<'py>(item: &Bound<'py, PyAny>) -> PyResult<Option<Bound<'py, PyDict>>> {
    if item.is_none() {
        return Ok(None);
    }
    fields(
        item,
        &[
            "file_id", "filename", "filetype", "filesize", "url", "urltype", "md5",
        ],
    )
    .map(Some)
}

#[pyfunction]
fn protocol_rows<'py>(
    entries: &Bound<'py, PyAny>,
    modality: &str,
    key: &str,
) -> PyResult<Bound<'py, PyList>> {
    let rows = PyList::empty(entries.py());
    if entries.is_none() {
        return Ok(rows);
    }
    if entries.is_instance_of::<PyString>() {
        let row = PyDict::new(entries.py());
        row.set_item(key, entries)?;
        row.set_item("name", entries)?;
        rows.append(row)?;
    } else {
        for entry in entries.try_iter()? {
            let entry = entry?;
            if entry.hasattr("modality")? && entry.getattr("modality")?.eq(modality)? {
                let row = PyDict::new(entries.py());
                if entry.hasattr(key)? {
                    row.set_item(key, entry.getattr(key)?)?;
                } else {
                    row.set_item(key, "")?;
                }
                if entry.hasattr("name")? {
                    row.set_item("name", entry.getattr("name")?)?;
                } else {
                    row.set_item("name", entries.py().None())?;
                }
                rows.append(row)?;
            }
        }
    }
    Ok(rows)
}

#[pyfunction]
fn print_view<'py>(spec: &Bound<'py, PyAny>) -> PyResult<Bound<'py, PyDict>> {
    let data = PyDict::new(spec.py());
    data.set_item("assay_id", spec.getattr("assay_id")?)?;
    data.set_item("assay_name", spec.getattr("name")?)?;
    for k in [
        "seqspec_version",
        "doi",
        "date",
        "description",
        "lib_struct",
    ] {
        data.set_item(k, spec.getattr(k)?)?;
    }
    let views = PyList::empty(spec.py());
    for m in spec.getattr("modalities")?.extract::<Vec<String>>()? {
        views.append(modality_view(spec, &m)?)?;
    }
    data.set_item("modalities", views)?;
    Ok(data)
}

#[pyfunction]
fn modality_view<'py>(spec: &Bound<'py, PyAny>, modality: &str) -> PyResult<Bound<'py, PyDict>> {
    let py = spec.py();
    let lib = spec.call_method1("get_libspec", (modality,))?;
    let root = display_region(&lib)?;
    let (nodes, leaves, total) = region_views(py, &root.regions, 0, 0, None, vec![], vec![])?;
    let reads: Vec<Read> = models(&spec.call_method1("get_seqspec", (modality,))?)?;
    // The Python viewer skips reads with no projectable primer.
    let projected: Vec<_> = reads
        .iter()
        .filter_map(|r| html::projected_read(&root, r))
        .collect();
    let data = PyDict::new(py);
    data.set_item("modality", modality)?;
    data.set_item("library_region_id", root.region_id)?;
    data.set_item("total_bp", total)?;
    for (k, id) in [
        ("sequence_protocol", "protocol_id"),
        ("sequence_kit", "kit_id"),
        ("library_protocol", "protocol_id"),
        ("library_kit", "kit_id"),
    ] {
        data.set_item(
            format!("{k}s"),
            protocol_rows(&spec.getattr(k)?, modality, id)?,
        )?;
    }
    data.set_item("region_nodes", nodes)?;
    data.set_item("regions", leaves)?;
    data.set_item("reads", to_python(py, &projected)?)?;
    Ok(data)
}

type RegionRows<'py> = (Bound<'py, PyAny>, Bound<'py, PyList>, i64);

fn region_views<'py>(
    py: Python<'py>,
    regions: &[Region],
    depth: usize,
    start: i64,
    parent: Option<String>,
    ids: Vec<String>,
    names: Vec<String>,
) -> PyResult<RegionRows<'py>> {
    let (nodes, _, end) = html::walk_regions(regions, depth, start, parent, ids, names);
    let rows = to_python(py, &nodes)?;
    // A leaf is the same dictionary in both lists, not a second copy.
    let leaves = PyList::empty(py);
    for (i, node) in nodes.iter().enumerate() {
        if node.is_leaf {
            leaves.append(rows.get_item(i)?)?;
        }
    }
    Ok((rows, leaves, end))
}

#[pyfunction]
#[pyo3(signature=(regions,depth,start,parent=None,ids=None,names=None))]
fn walk_regions<'py>(
    regions: &Bound<'py, PyAny>,
    depth: usize,
    start: i64,
    parent: Option<String>,
    ids: Option<Vec<String>>,
    names: Option<Vec<String>>,
) -> PyResult<RegionRows<'py>> {
    let roots = regions
        .try_iter()?
        .map(|x| display_region(&x?))
        .collect::<PyResult<Vec<_>>>()?;
    region_views(
        regions.py(),
        &roots,
        depth,
        start,
        parent,
        ids.unwrap_or_default(),
        names.unwrap_or_default(),
    )
}

#[pyfunction]
#[pyo3(signature=(region,depth,parent,ids,names,start,end))]
fn region_node<'py>(
    region: &Bound<'py, PyAny>,
    depth: usize,
    parent: Option<String>,
    ids: &Bound<'py, PyAny>,
    names: &Bound<'py, PyAny>,
    start: i64,
    end: i64,
) -> PyResult<Bound<'py, PyAny>> {
    let node = html::build_region_node(
        &display_region(region)?,
        depth,
        parent,
        vec![],
        vec![],
        start,
        end,
    );
    let row = to_python(region.py(), &node)?;
    row.set_item("path_region_ids", ids)?;
    row.set_item("path_names", names)?;
    Ok(row)
}

#[pyfunction]
fn project_read<'py>(
    lib: &Bound<'py, PyAny>,
    read: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    to_python(lib.py(), &html::projected_read(&model(lib)?, &model(read)?))
}

#[pyfunction]
fn html_report(payload_json: &str, repo_json: &str, version_json: &str) -> String {
    html::render_payload(
        &html::escape_script_json(payload_json),
        repo_json,
        version_json,
    )
}

#[pyfunction]
fn escape_script_json(value: &str) -> String {
    html::escape_script_json(value)
}
