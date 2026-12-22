//! Private, operation-level bindings. Public Python objects stay in the Python package.
mod auth;
mod edit;
mod plot;
mod print;
use crate::assay::Assay;
use crate::compat::AssayCompat;
use crate::models::coordinate::Coordinate;
use crate::models::onlist::Onlist;
use crate::models::read::Read;
use crate::models::region::{
    formatted_sequence, Region, RegionCoordinate, RegionCoordinateDifference,
};
use crate::models::region_type::{normalize_region_type_value, RegionType, RegionTypeValue};
use crate::seqspec_check::{
    check_region_types, check_resources, schema_errors, seqspec_check_structural_with_ontology,
};
use crate::seqspec_file::{self, grouped_files, FileColumns, FileLocation};
use crate::seqspec_find::{find_locations, FindLocations};
use crate::seqspec_index::{self, FormatError, IndexError};
use crate::seqspec_info;
use crate::seqspec_methods;
use crate::seqspec_onlist::{self, OnlistError};
use crate::seqspec_split::split_parts;
use jsonschema::error::{TypeKind, ValidationErrorKind};
use pyo3::exceptions::{
    PyAttributeError, PyException, PyIndexError, PyKeyError, PyOSError, PyOverflowError,
    PyRecursionError, PyTypeError, PyValueError,
};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyInt, PyIterator, PyList, PySet, PyString, PyTuple};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::PathBuf;

fn json_error(err: serde_json::Error) -> PyErr {
    PyValueError::new_err(err.to_string())
}

// Send the offending value and constraint rather than parsing a rendered Rust
// error. The public Python API uses repr() for both values and path components.
fn schema_issue(error: jsonschema::ValidationError<'_>) -> Value {
    use ValidationErrorKind::*;
    let (keyword, constraint) = match &error.kind {
        AnyOf { .. } | OneOfNotValid { .. } => ("alternatives", Value::Null),
        Enum { options } => ("enum", options.clone()),
        Pattern { pattern } => ("pattern", json!(pattern)),
        Minimum { limit } => ("minimum", limit.clone()),
        Maximum { limit } => ("maximum", limit.clone()),
        ExclusiveMinimum { limit } => ("exclusiveMinimum", limit.clone()),
        MinLength { limit } => ("minLength", json!(limit)),
        Type {
            kind: TypeKind::Single(kind),
        } => ("type", json!(kind.to_string())),
        _ => ("other", json!(error.to_string())),
    };
    json!([
        error.instance_path.as_str(),
        error.instance,
        keyword,
        constraint
    ])
}

// Legacy Python diagnostics display filename[:-3] for a local .gz locator.
fn gzip_label(filename: &str) -> &str {
    let end = filename.char_indices().rev().nth(2).map_or(0, |(i, _)| i);
    &filename[..end]
}

#[pyfunction]
#[pyo3(signature = (assay, spec_base=None, file_exists=None, *, strict_ontology=false))]
fn check_json(
    assay: &str,
    spec_base: Option<PathBuf>,
    file_exists: Option<&Bound<'_, PyAny>>,
    strict_ontology: bool,
) -> PyResult<String> {
    // Validate the Python document before converting nullable protocol and kit
    // metadata to the Rust model. Conversion must not hide schema violations.
    let instance: Value = serde_json::from_str(assay).map_err(json_error)?;
    let schema: Vec<_> = schema_errors(&instance).map(schema_issue).collect();
    let spec = serde_json::from_value::<AssayCompat>(instance)
        .map_err(json_error)?
        .into_assay();
    let mut diagnostics = seqspec_check_structural_with_ontology(&spec, strict_ontology);
    if let Some(exists) = file_exists {
        diagnostics.extend(check_resources(
            &spec,
            spec_base.as_deref(),
            |url| exists.call1((url,))?.is_truthy(),
            gzip_label,
        )?);
        // Python has always interleaved file checks with the initial ID checks.
        diagnostics.sort_by_key(|d| match d.error_type.as_str() {
            "check_region_types" | "check_unique_modalities" | "check_region_ids_modalities" => 0,
            "check_onlist_files_exist" | "check_onlist_contents" => 1,
            "check_unique_read_ids" => 2,
            "check_read_files_exist" => 3,
            _ => 4,
        });
    }
    serde_json::to_string(&(schema, diagnostics)).map_err(json_error)
}

#[pyfunction]
#[pyo3(signature = (assay, *, strict_ontology=false))]
fn check_region_types_json(assay: &str, strict_ontology: bool) -> PyResult<String> {
    let spec = serde_json::from_str::<AssayCompat>(assay)
        .map_err(json_error)?
        .into_assay();
    let (diagnostics, _) = check_region_types(&spec, Vec::new(), 0, strict_ontology);
    serde_json::to_string(&diagnostics).map_err(json_error)
}

type ObjectPath = (&'static str, Vec<usize>);
type FileGroup = (String, Vec<ObjectPath>);

fn file_path(entry: FileLocation) -> ObjectPath {
    match entry {
        FileLocation::Read(i, j) => ("file", vec![i, j]),
        FileLocation::Onlist(path) => ("onlist", path),
    }
}

#[pyfunction]
fn find_paths(assay: &str, selector: &str, modality: &str, id: &str) -> PyResult<Vec<ObjectPath>> {
    let spec = serde_json::from_str::<AssayCompat>(assay)
        .map_err(json_error)?
        .into_assay();
    let locations =
        find_locations(&spec, selector, modality, Some(id)).map_err(PyValueError::new_err)?;
    Ok(match locations {
        FindLocations::Reads(indices) => indices.into_iter().map(|i| ("read", vec![i])).collect(),
        FindLocations::Regions(paths) => paths.into_iter().map(|path| ("region", path)).collect(),
        FindLocations::Files(files) => files.into_iter().map(file_path).collect(),
    })
}

#[pyfunction]
#[pyo3(signature = (assay, modality, selector, ids=None))]
fn file_paths(
    assay: &str,
    modality: &str,
    selector: &str,
    ids: Option<Vec<String>>,
) -> PyResult<Vec<FileGroup>> {
    let spec = serde_json::from_str::<AssayCompat>(assay)
        .map_err(json_error)?
        .into_assay();
    let groups =
        grouped_files(&spec, modality, selector, ids.as_deref()).map_err(PyValueError::new_err)?;
    Ok(groups
        .into_iter()
        .map(|(id, entries)| (id.to_owned(), entries.into_iter().map(file_path).collect()))
        .collect())
}

#[pyfunction]
#[pyo3(signature = (columns, fmt, key, spec_base=None, fullpath=false))]
fn format_files(
    columns: &[u8],
    fmt: &str,
    key: &str,
    spec_base: Option<PathBuf>,
    fullpath: bool,
) -> PyResult<String> {
    let files: FileColumns = serde_json::from_slice(columns).map_err(json_error)?;
    seqspec_file::format_files(&files, fmt, key, spec_base.as_deref(), fullpath).map_err(|err| {
        match err {
            seqspec_file::FormatError::UnknownKey(key) => PyAttributeError::new_err(key),
            _ => PyValueError::new_err(err.to_string()),
        }
    })
}

#[pyfunction]
#[pyo3(signature = (assay, modality, selector, id=None))]
fn onlist_paths(
    py: Python<'_>,
    assay: &str,
    modality: &str,
    selector: &str,
    id: Option<&str>,
) -> PyResult<Vec<Vec<usize>>> {
    let spec = serde_json::from_str::<AssayCompat>(assay)
        .map_err(json_error)?
        .into_assay();
    match seqspec_onlist::onlist_paths(&spec, modality, selector, id) {
        Ok(paths) => Ok(paths),
        Err(OnlistError::Value(msg)) => Err(PyValueError::new_err(msg)),
        Err(OnlistError::Index(msg, ids)) => {
            let choices = PyList::new(py, ids)?.repr()?;
            Err(PyIndexError::new_err(format!("{msg} {choices}")))
        }
    }
}

#[pyfunction]
#[pyo3(signature = (onlist, base_path, output_path=None))]
fn onlist_url(onlist: &str, base_path: PathBuf, output_path: Option<PathBuf>) -> PyResult<String> {
    let ol = Onlist::from_json(onlist).map_err(json_error)?;
    seqspec_onlist::onlist_url(&ol, &base_path, output_path.as_deref())
        .map_err(PyValueError::new_err)
}

#[pyfunction]
#[pyo3(signature = (data, md5, region=None))]
fn onlist_entries(data: &[u8], md5: &str, region: Option<&str>) -> PyResult<Vec<String>> {
    let result = match region {
        Some(json) => {
            let region = Region::from_json(json).map_err(json_error)?;
            crate::onlist_io::read(data, &region).map(|list| list.entries)
        }
        None => crate::onlist_io::read_values(data, md5),
    };
    result.map_err(|err| PyValueError::new_err(err.to_string()))
}

// The Python generators also accept arbitrary iterables. Product pools its
// inputs, whereas multi must not consume the next row ahead of the caller.
enum PythonColumns {
    Product(seqspec_onlist::Product<Py<PyAny>>),
    Multi(Vec<Option<Py<PyIterator>>>),
}

#[pyclass(module = "seqspec._core")]
struct PyOnlistRows(PythonColumns);

#[pymethods]
impl PyOnlistRows {
    fn __iter__(slf: PyRef<'_, Self>) -> PyRef<'_, Self> {
        slf
    }

    fn __next__(&mut self, py: Python<'_>) -> PyResult<Option<String>> {
        match &mut self.0 {
            PythonColumns::Product(product) => {
                let Some(row) = product.next_row() else {
                    return Ok(None);
                };
                // str.join preserves the exact error for a non-string element.
                PyString::new(py, "")
                    .call_method1("join", (PyList::new(py, row)?,))?
                    .extract()
            }
            PythonColumns::Multi(columns) => {
                let mut row = Vec::with_capacity(columns.len());
                for column in columns {
                    let item = match column {
                        Some(iter) => iter.bind(py).clone().next().transpose()?,
                        None => None,
                    };
                    if item.is_none() {
                        *column = None;
                    }
                    row.push(item.map(|v| v.str()?.extract::<String>()).transpose()?);
                }
                Ok(seqspec_onlist::multi_row(row.into_iter()))
            }
        }
    }
}

#[pyfunction]
fn onlist_rows(columns: &Bound<'_, PyAny>, fmt: &str) -> PyResult<PyOnlistRows> {
    let inputs = match fmt {
        "product" => {
            let mut pools = Vec::new();
            for column in columns.try_iter()? {
                let pool = column?
                    .try_iter()?
                    .map(|item| item.map(Bound::unbind))
                    .collect::<PyResult<Vec<_>>>()?;
                pools.push(pool);
            }
            PythonColumns::Product(seqspec_onlist::Product::new(pools))
        }
        "multi" => {
            let mut iters = Vec::new();
            for column in columns.try_iter()? {
                iters.push(Some(column?.try_iter()?.unbind()));
            }
            PythonColumns::Multi(iters)
        }
        _ => return Err(PyValueError::new_err(format!("Unknown format type: {fmt}"))),
    };
    Ok(PyOnlistRows(inputs))
}

#[pyfunction]
fn save_onlist_rows(
    py: Python<'_>,
    columns: Vec<Vec<String>>,
    fmt: &str,
    path: PathBuf,
) -> PyResult<()> {
    let rows = seqspec_onlist::OnlistRows::new(columns, fmt).map_err(PyValueError::new_err)?;
    if let Err(err) = py.allow_threads(|| seqspec_onlist::write_rows(rows, &path)) {
        // Match open(path, "w"), including the OS-specific subclass and filename.
        let Some(code) = err.raw_os_error() else {
            return Err(err.into());
        };
        let reason: String = py
            .import("os")?
            .call_method1("strerror", (code,))?
            .extract()?;
        return Err(PyOSError::new_err((code, reason, path.into_os_string())));
    }
    Ok(())
}

#[pyfunction]
fn index_json(
    assay: &str,
    modality: &str,
    ids: Vec<String>,
    selector: &str,
    rev: bool,
) -> PyResult<String> {
    let spec = Assay::from_json(assay).map_err(|err| PyValueError::new_err(err.to_string()))?;
    let coordinates =
        seqspec_index::build_index(&spec, modality, &ids, selector, rev).map_err(|err| {
            if matches!(err, IndexError::Projection(_)) || spec.get_libspec(modality).is_none() {
                PyValueError::new_err(err.message(modality))
            } else {
                PyIndexError::new_err(err.message(modality))
            }
        })?;
    serde_json::to_string(&coordinates).map_err(|err| PyValueError::new_err(err.to_string()))
}

// The public get_index_by_* helpers predate index_json. Their errors include
// the available IDs, whereas the command reports the failing query.
#[pyfunction]
#[pyo3(signature = (assay, modality, selector, ids=None))]
fn index_select_json(
    py: Python<'_>,
    assay: &str,
    modality: &str,
    selector: &str,
    ids: Option<Vec<String>>,
) -> PyResult<String> {
    use crate::utils::ReadMappingError;
    let spec = Assay::from_json(assay).map_err(json_error)?;
    match seqspec_index::select_index(&spec, modality, selector, ids.as_deref()) {
        Ok(coords) => serde_json::to_string(&coords).map_err(json_error),
        Err(IndexError::Projection(message)) => Err(PyValueError::new_err(message)),
        Err(IndexError::Modality | IndexError::Region(_)) => {
            spec.library_index(modality)
                .map_err(PyValueError::new_err)?;
            Err(PyIndexError::new_err("list index out of range"))
        }
        Err(IndexError::Read(id, err)) => match err {
            ReadMappingError::Read => {
                let ids =
                    PyList::new(py, spec.sequence_spec.iter().map(|read| &read.read_id))?.repr()?;
                Err(PyIndexError::new_err(format!(
                    "read_id {id} not found in reads {ids}"
                )))
            }
            ReadMappingError::Primer(primer, ids) => {
                let ids = PyList::new(py, ids)?.repr()?;
                Err(PyIndexError::new_err(format!(
                    "primer_id {primer} not found in regions {ids}"
                )))
            }
            ReadMappingError::Modality(msg) => Err(PyValueError::new_err(msg)),
        },
    }
}

fn index_format_error(err: FormatError) -> PyErr {
    match err {
        FormatError::Missing(_) => PyIndexError::new_err("list index out of range"),
        FormatError::Unsupported(msg) => PyException::new_err(msg),
        FormatError::Overlap => PyValueError::new_err(err.to_string()),
    }
}

#[pyfunction]
#[pyo3(signature = (indices, fmt, subregion_type=None))]
fn format_index(indices: &[u8], fmt: &str, subregion_type: Option<&str>) -> PyResult<String> {
    let coords: Vec<Coordinate> = serde_json::from_slice(indices).map_err(json_error)?;
    seqspec_index::try_format_index(&coords, fmt, subregion_type).map_err(index_format_error)
}

#[pyfunction]
fn index_overlap_masks(indices: &[u8]) -> PyResult<Vec<Vec<bool>>> {
    let coords: Vec<Coordinate> = serde_json::from_slice(indices).map_err(json_error)?;
    seqspec_index::non_overlapping(&coords).map_err(PyValueError::new_err)
}

#[pyfunction]
fn fgbio_operator(values: Vec<String>) -> PyResult<char> {
    seqspec_index::fgbio_operator(&region_type(values)).map_err(PyException::new_err)
}

#[pyfunction]
fn index_relative_json(regions: &[u8]) -> PyResult<String> {
    let cuts: Vec<RegionCoordinate> = serde_json::from_slice(regions).map_err(json_error)?;
    let pairs = seqspec_index::compute_relative(&cuts).map_err(index_format_error)?;
    serde_json::to_string(&pairs).map_err(json_error)
}

#[pyfunction]
fn index_filter_differences(pairs: Vec<(Vec<String>, Vec<String>)>, filter: &str) -> Vec<bool> {
    pairs
        .into_iter()
        .map(|(obj, fixed)| {
            seqspec_index::matches_difference(&region_type(obj), &region_type(fixed), filter)
        })
        .collect()
}

#[pyfunction]
fn index_tool_labels(values: Vec<Vec<String>>) -> Vec<String> {
    values
        .into_iter()
        .map(|value| region_type(value).tool_label())
        .collect()
}

#[pyfunction]
fn format_splitcode_row(
    obj: &str,
    diffs: &[u8],
    idx: i64,
    rev: bool,
    complement: bool,
) -> PyResult<(String, String)> {
    let region = Region::from_json(obj).map_err(json_error)?;
    let diffs: Vec<RegionCoordinateDifference> =
        serde_json::from_slice(diffs).map_err(json_error)?;
    Ok(seqspec_index::format_splitcode_row(
        &region, &diffs, idx, rev, complement,
    ))
}

fn split_labels(models: &Bound<'_, PyAny>, key: &str) -> PyResult<Vec<Option<String>>> {
    models
        .try_iter()?
        .map(|item| item?.getattr(key)?.extract())
        .collect()
}

#[pyfunction]
fn split_assay<'py>(
    spec: &Bound<'py, PyAny>,
    assay_type: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let py = spec.py();
    let modalities: Vec<String> = spec.call_method0("list_modalities")?.extract()?;
    let reads = spec.getattr("sequence_spec")?;
    let roots = spec.getattr("library_spec")?;
    let root_ids = split_labels(&roots, "region_id")?;
    let read_modalities = split_labels(&reads, "modality")?;
    let fields = PyDict::new(py);
    for key in assay_type.getattr("model_fields")?.try_iter()? {
        let key = key?;
        let name = key.extract::<&str>()?;
        fields.set_item(name, spec.getattr(name)?)?;
    }
    let copy_options = PyDict::new(py);
    copy_options.set_item("deep", true)?;
    let outputs = PyList::empty(py);
    for part in split_parts(
        &modalities,
        root_ids.iter().map(Option::as_deref),
        read_modalities.iter().map(Option::as_deref),
    ) {
        let part = part.map_err(PyValueError::new_err)?;
        let selected = PyList::empty(py);
        for i in part.reads {
            selected.append(reads.get_item(i)?)?;
        }
        fields.set_item("modalities", [part.modality])?;
        fields.set_item("sequence_spec", selected)?;
        fields.set_item("library_spec", [roots.get_item(part.library)?])?;
        // Construction resets private source paths, but Pydantic reuses nested
        // models. Copy each result separately before formatting its regions.
        let assay = assay_type.call((), Some(&fields))?.call_method(
            "model_copy",
            (),
            Some(&copy_options),
        )?;
        assay.call_method0("update_spec")?;
        outputs.append(assay)?;
    }
    Ok(outputs)
}

#[pyfunction]
fn update_regions(regions: &Bound<'_, PyAny>) -> PyResult<()> {
    // Python callers can share a region across branches. Only a reference to
    // an active ancestor forms a cycle. Don't recurse on the native stack.
    let mut active = HashSet::new();
    for root in regions.try_iter()? {
        let mut pending = vec![(root?, None)];
        let mut leaves = String::new();
        while let Some((obj, start)) = pending.pop() {
            let children = obj.getattr("regions")?;
            if start.is_none() && children.is_truthy()? {
                if !active.insert(obj.as_ptr()) {
                    return Err(PyRecursionError::new_err(
                        "maximum recursion depth exceeded",
                    ));
                }
                pending.push((obj, Some(leaves.len())));
                let children = children.extract::<Vec<Bound<'_, PyAny>>>()?;
                pending.extend(children.into_iter().rev().map(|child| (child, None)));
                continue;
            }
            if start.is_some() {
                active.remove(&obj.as_ptr());
            }
            update_region(&obj, &children, &mut leaves, start)?;
        }
    }
    Ok(())
}

// Read only the source fields. Parent values may be stale, and external
// references must still point to the same models and lists after formatting.
fn update_region<'py>(
    obj: &Bound<'py, PyAny>,
    children: &Bound<'py, PyAny>,
    leaves: &mut String,
    start: Option<usize>,
) -> PyResult<()> {
    // Keep Python integers until a placeholder actually needs allocating.
    let mut min = 0_i32.into_pyobject(obj.py())?.into_any();
    let mut max = min.clone();
    let source;
    let literal = if let Some(offset) = start {
        for child in children.try_iter()? {
            let child = child?;
            min = min.add(child.getattr("min_len")?)?;
            max = max.add(child.getattr("max_len")?)?;
        }
        &leaves[offset..]
    } else {
        min = min.add(obj.getattr("min_len")?)?;
        max = max.add(obj.getattr("max_len")?)?;
        source = obj.getattr("sequence")?;
        if source.is_none() {
            "X"
        } else {
            source.extract::<&str>()?
        }
    };
    let kind = obj.getattr("sequence_type")?;
    let sequence = formatted_sequence(kind.extract()?, literal, || {
        min.extract().map_err(|_| "invalid length")
    })
    .map_err(PyOverflowError::new_err)?;
    if start.is_none() {
        leaves.push_str(&sequence);
    }
    obj.setattr("sequence", sequence)?;
    obj.setattr("min_len", min)?;
    obj.setattr("max_len", max)
}

// Project Python models without converting their string subclasses to str.
// Only the library walk needs the Rust assay, not the legacy protocol fields.
#[pyfunction]
fn info<'py>(spec: &Bound<'py, PyAny>, key: &str) -> PyResult<Bound<'py, PyAny>> {
    let py = spec.py();
    match key {
        "modalities" => spec.getattr("modalities"),
        "meta" => {
            let result = spec.call_method0("model_dump")?;
            for field in seqspec_info::NON_META {
                result.del_item(field)?;
            }
            Ok(result)
        }
        "sequence_spec" => {
            let reads = PyList::empty(py);
            for read in spec.getattr("sequence_spec")?.try_iter()? {
                reads.append(read?.call_method0("model_dump")?)?;
            }
            Ok(reads.into_any())
        }
        "library_spec" => {
            let kwargs = PyDict::new(py);
            kwargs.set_item("include", PySet::new(py, ["modalities", "library_spec"])?)?;
            let json = spec.call_method("model_dump_json", (), Some(&kwargs))?;
            let assay = serde_json::from_str::<AssayCompat>(json.extract()?)
                .map_err(json_error)?
                .into_assay();
            let groups = seqspec_info::library_groups(&assay, |_, path| path.to_vec())
                .map_err(PyValueError::new_err)?;
            let roots = spec.getattr("library_spec")?;
            let result = PyDict::new(py);
            for (modality, paths) in groups {
                let regions = PyList::empty(py);
                for path in paths {
                    let mut leaf = roots.get_item(path[0])?;
                    for &i in &path[1..] {
                        leaf = leaf.getattr("regions")?.get_item(i)?;
                    }
                    regions.append(leaf.call_method0("model_dump")?)?;
                }
                result.set_item(modality, regions)?;
            }
            Ok(result.into_any())
        }
        _ => Err(PyKeyError::new_err(key.to_owned())),
    }
}

// Keep str enums as display text in tab fields and as their string value
// in JSON. None signals a Python value outside the seqspec schema.
fn info_value(
    value: &Bound<'_, PyAny>,
    json: bool,
    depth: usize,
) -> PyResult<Option<serde_yaml::Value>> {
    use serde_yaml::Value;
    if depth > 64 {
        if json {
            return Ok(None);
        }
        return Err(PyRecursionError::new_err("info data is nested too deeply"));
    }
    if value.is_none() {
        return Ok(Some(Value::Null));
    }
    if let Ok(record) = value.downcast::<PyDict>() {
        let mut fields = serde_yaml::Mapping::new();
        for (k, v) in record.iter() {
            if json && !k.is_instance_of::<PyString>() {
                return Ok(None);
            }
            let Some(field) = info_value(&v, json, depth + 1)? else {
                return Ok(None);
            };
            fields.insert(
                Value::String(if json {
                    k.extract()?
                } else {
                    k.str()?.extract()?
                }),
                field,
            );
        }
        return Ok(Some(Value::Mapping(fields)));
    }
    if value.is_instance_of::<PyList>() || value.is_instance_of::<PyTuple>() {
        let mut values = Vec::new();
        for item in value.try_iter()? {
            let Some(item) = info_value(&item?, json, depth + 1)? else {
                return Ok(None);
            };
            values.push(item);
        }
        return Ok(Some(Value::Sequence(values)));
    }
    if !json {
        return Ok(Some(Value::String(value.str()?.extract()?)));
    }
    if value.is_instance_of::<PyString>() {
        return Ok(Some(Value::String(value.extract()?)));
    }
    if value.is_instance_of::<PyBool>() {
        return Ok(Some(Value::Bool(value.extract()?)));
    }
    if value.is_instance_of::<PyInt>() {
        return Ok(value.extract::<i64>().ok().map(Value::from));
    }
    Ok(None)
}

#[pyfunction]
fn format_info(data: &Bound<'_, PyAny>, key: &str, fmt: &str) -> PyResult<String> {
    use serde_yaml::Value;
    let value = match (fmt, key) {
        ("tab", "meta") => {
            // Preserve repr() of the caller's nested metadata.
            let mut fields = serde_yaml::Mapping::new();
            for (i, v) in data.call_method0("values")?.try_iter()?.enumerate() {
                fields.insert(Value::from(i), Value::String(v?.str()?.extract()?));
            }
            Value::Mapping(fields)
        }
        ("tab", "modalities") => {
            let mut names = Vec::new();
            for (i, item) in data.try_iter()?.enumerate() {
                let item = item?;
                if !item.is_instance_of::<PyString>() {
                    let name = item.get_type().name()?;
                    return Err(PyTypeError::new_err(format!(
                        "sequence item {i}: expected str instance, {name} found"
                    )));
                }
                names.push(Value::String(item.extract()?));
            }
            Value::Sequence(names)
        }
        _ => match info_value(data, fmt == "json", 0)? {
            Some(value) => value,
            None => {
                // Public helpers accept arbitrary Python dictionaries, including
                // floats and integers outside the Rust model's range.
                let py = data.py();
                let options = PyDict::new(py);
                options.set_item("indent", 4)?;
                return py
                    .import("json")?
                    .call_method("dumps", (data,), Some(&options))?
                    .extract();
            }
        },
    };
    seqspec_info::format_info(&value, key, fmt).map_err(|err| match err {
        seqspec_info::InfoError::Missing(field) => PyKeyError::new_err(field),
        seqspec_info::InfoError::Invalid(_) => PyTypeError::new_err(err.to_string()),
        seqspec_info::InfoError::Json(_) => PyValueError::new_err(err.to_string()),
    })
}

#[pyfunction]
fn methods_json(assay: &str, modality: &str, include_header: bool) -> PyResult<String> {
    let spec = serde_json::from_str::<AssayCompat>(assay)
        .map_err(json_error)?
        .into_assay();
    if include_header {
        seqspec_methods::try_seqspec_methods(&spec, modality)
    } else {
        seqspec_methods::format_library_spec(&spec, modality)
    }
    .map_err(PyValueError::new_err)
}

#[pyfunction]
fn methods_region(region: &str, idx: &str) -> PyResult<String> {
    let region = Region::from_json(region).map_err(json_error)?;
    Ok(seqspec_methods::format_region(&region, idx))
}

#[pyfunction]
fn methods_read(read: &str, idx: &str) -> PyResult<String> {
    let read = Read::from_json(read).map_err(json_error)?;
    Ok(seqspec_methods::format_read(&read, idx))
}

#[pyfunction]
fn methods_file(filename: &str, idx: &str) -> String {
    seqspec_methods::format_read_file(filename, idx)
}

fn region_type(values: Vec<String>) -> RegionTypeValue {
    RegionTypeValue::Multiple(values.into_iter().map(RegionType).collect())
}

#[pyfunction]
fn normalize_region_type(value: &str) -> Vec<String> {
    normalize_region_type_value(value)
}

#[pyfunction]
fn region_type_matches(values: Vec<String>, query: &str) -> bool {
    region_type(values).matches(query)
}

#[pyfunction]
fn upgrade_region_type(values: Vec<String>) -> Vec<String> {
    region_type(values).upgraded_terms()
}

#[pyfunction]
fn version<'py>(
    spec: &Bound<'py, PyAny>,
    tool_version: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    // Python reports the distribution version and preserves a missing file version as None.
    let out = PyDict::new(spec.py());
    out.set_item("file_version", spec.getattr("seqspec_version")?)?;
    out.set_item("tool_version", tool_version)?;
    Ok(out)
}

#[pyfunction]
fn format_version(info: &Bound<'_, PyAny>) -> PyResult<String> {
    use crate::seqspec_version::{format_version, VersionInfo};
    let field = |key: &str| {
        info.get_item(key)?
            .call_method1("__format__", ("",))?
            .extract()
    };
    Ok(format_version(&VersionInfo {
        tool_version: field("tool_version")?,
        file_version: field("file_version")?,
    }))
}

#[pymodule]
fn _core(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add("OFFSET_VERSION", crate::read::OFFSET_VERSION)?;
    auth::register(module)?;
    edit::register(module)?;
    plot::register(module)?;
    print::register(module)?;
    module.add_function(wrap_pyfunction!(version, module)?)?;
    module.add_function(wrap_pyfunction!(format_version, module)?)?;
    module.add_function(wrap_pyfunction!(check_json, module)?)?;
    module.add_function(wrap_pyfunction!(check_region_types_json, module)?)?;
    module.add_function(wrap_pyfunction!(find_paths, module)?)?;
    module.add_function(wrap_pyfunction!(file_paths, module)?)?;
    module.add_function(wrap_pyfunction!(format_files, module)?)?;
    module.add_function(wrap_pyfunction!(onlist_paths, module)?)?;
    module.add_function(wrap_pyfunction!(onlist_url, module)?)?;
    module.add_function(wrap_pyfunction!(onlist_entries, module)?)?;
    module.add_function(wrap_pyfunction!(onlist_rows, module)?)?;
    module.add_function(wrap_pyfunction!(save_onlist_rows, module)?)?;
    module.add_function(wrap_pyfunction!(index_json, module)?)?;
    module.add_function(wrap_pyfunction!(index_select_json, module)?)?;
    module.add_function(wrap_pyfunction!(format_index, module)?)?;
    module.add_function(wrap_pyfunction!(index_overlap_masks, module)?)?;
    module.add_function(wrap_pyfunction!(fgbio_operator, module)?)?;
    module.add_function(wrap_pyfunction!(index_relative_json, module)?)?;
    module.add_function(wrap_pyfunction!(index_filter_differences, module)?)?;
    module.add_function(wrap_pyfunction!(index_tool_labels, module)?)?;
    module.add_function(wrap_pyfunction!(format_splitcode_row, module)?)?;
    module.add_function(wrap_pyfunction!(split_assay, module)?)?;
    module.add_function(wrap_pyfunction!(update_regions, module)?)?;
    module.add_function(wrap_pyfunction!(info, module)?)?;
    module.add_function(wrap_pyfunction!(format_info, module)?)?;
    module.add_function(wrap_pyfunction!(methods_json, module)?)?;
    module.add_function(wrap_pyfunction!(methods_region, module)?)?;
    module.add_function(wrap_pyfunction!(methods_read, module)?)?;
    module.add_function(wrap_pyfunction!(methods_file, module)?)?;
    module.add_function(wrap_pyfunction!(normalize_region_type, module)?)?;
    module.add_function(wrap_pyfunction!(region_type_matches, module)?)?;
    module.add_function(wrap_pyfunction!(upgrade_region_type, module)?)?;
    Ok(())
}
