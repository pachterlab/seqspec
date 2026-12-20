//! Edit the caller's Pydantic models directly. Replacing a deserialized assay
//! would invalidate references to reads, regions and files held by the caller.
use crate::seqspec_upgrade::{upgrade_step, UpgradeStep, CURRENT_SEQSPEC_VERSION};
use pyo3::exceptions::{PyRecursionError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::collections::HashSet;

pub(super) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(init_assay, m)?)?;
    m.add_function(wrap_pyfunction!(upgrade_assay, m)?)?;
    m.add_function(wrap_pyfunction!(insert_models, m)?)?;
    m.add_function(wrap_pyfunction!(modify_assay, m)?)?;
    Ok(())
}

#[pyfunction]
fn init_assay<'py>(
    assay_type: &Bound<'py, PyAny>,
    region_type: &Bound<'py, PyAny>,
    fields: &Bound<'py, PyDict>,
    modalities: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyAny>> {
    let py = fields.py();
    let roots = PyList::empty(py);
    for label in modalities.try_iter()? {
        let label = label?;
        let region = PyDict::new(py);
        region.set_item("region_id", &label)?;
        region.set_item("region_type", "meta")?;
        region.set_item("name", &label)?;
        region.set_item("sequence_type", "")?;
        region.set_item("regions", PyList::empty(py))?;
        // Leave optional fields unset: callers can inspect model_fields_set.
        roots.append(region_type.call((), Some(&region))?)?;
    }
    let args = fields.copy()?;
    args.set_item("assay_id", "")?;
    args.set_item("lib_struct", "")?;
    args.set_item("modalities", modalities)?;
    args.set_item("sequence_spec", PyList::empty(py))?;
    args.set_item("library_spec", roots)?;
    for key in [
        "sequence_protocol",
        "sequence_kit",
        "library_protocol",
        "library_kit",
    ] {
        args.set_item(key, py.None())?;
    }
    let assay = assay_type.call((), Some(&args))?;
    assay.call_method0("update_spec")?;
    Ok(assay)
}

fn add_file_records(spec: &Bound<'_, PyAny>, file_type: &Bound<'_, PyAny>) -> PyResult<()> {
    for read in spec.getattr("sequence_spec")?.try_iter()? {
        let read = read?;
        if read.getattr("files")?.is_truthy()? {
            continue;
        }
        let id = read.getattr("read_id")?;
        let fields = PyDict::new(read.py());
        fields.set_item("file_id", &id)?;
        fields.set_item("filename", id)?;
        fields.set_item("filesize", 0)?;
        for key in ["filetype", "url", "urltype", "md5"] {
            fields.set_item(key, "")?;
        }
        read.call_method1("set_files", ([file_type.call((), Some(&fields))?],))?;
    }
    for root in spec.getattr("library_spec")?.try_iter()? {
        for region in root?.call_method0("get_onlist_regions")?.try_iter()? {
            let onlist = region?.getattr("onlist")?;
            if !onlist.is_none() && !onlist.getattr("file_id")?.is_truthy()? {
                onlist.setattr("file_id", onlist.getattr("filename")?)?;
            }
        }
    }
    Ok(())
}

fn upgrade_types(spec: &Bound<'_, PyAny>) -> PyResult<()> {
    let mut active = HashSet::new();
    for root in spec.getattr("library_spec")?.try_iter()? {
        let mut pending = vec![(root?, false)];
        while let Some((region, visited)) = pending.pop() {
            if visited {
                active.remove(&region.as_ptr());
                continue;
            }
            if !active.insert(region.as_ptr()) {
                return Err(PyRecursionError::new_err(
                    "maximum recursion depth exceeded",
                ));
            }
            let kind = region.getattr("region_type")?;
            let terms = if let Ok(terms) = kind.downcast::<PyList>() {
                terms
                    .iter()
                    .map(|v| Ok(v.str()?.to_string()))
                    .collect::<PyResult<_>>()?
            } else {
                vec![kind.str()?.to_string()]
            };
            region.setattr("region_type", super::upgrade_region_type(terms))?;
            let children = region
                .getattr("regions")?
                .extract::<Vec<Bound<'_, PyAny>>>()?;
            pending.push((region, true));
            pending.extend(children.into_iter().rev().map(|r| (r, false)));
        }
    }
    spec.setattr("seqspec_version", CURRENT_SEQSPEC_VERSION)
}

#[pyfunction]
fn upgrade_assay<'py>(
    spec: &Bound<'py, PyAny>,
    version: &Bound<'py, PyAny>,
    file_type: &Bound<'py, PyAny>,
    normalize: bool,
) -> PyResult<Bound<'py, PyAny>> {
    version.hash()?;
    if version.eq(crate::read::OFFSET_VERSION)? {
        return Ok(spec.clone());
    }
    if spec
        .getattr("seqspec_version")?
        .eq(crate::read::OFFSET_VERSION)?
    {
        return Err(PyValueError::new_err(
            "cannot downgrade an offset-aware specification",
        ));
    }
    match upgrade_step(&version.str()?.to_string()).map_err(PyValueError::new_err)? {
        UpgradeStep::AddFiles => {
            add_file_records(spec, file_type)?;
            spec.setattr("seqspec_version", "0.4.0")?;
        }
        UpgradeStep::BumpVersion => spec.setattr("seqspec_version", "0.4.0")?,
        UpgradeStep::Current => (),
    }
    if normalize {
        upgrade_types(spec)?;
    }
    Ok(spec.clone())
}

fn validate_read_edits(spec: &Bound<'_, PyAny>, items: &[Bound<'_, PyAny>]) -> PyResult<()> {
    if !spec
        .getattr("seqspec_version")?
        .eq(crate::read::OFFSET_VERSION)?
    {
        for item in items {
            if item.getattr("offset")?.is_truthy()? {
                return Err(PyValueError::new_err(
                    "a nonzero read offset requires seqspec_version '0.6.0'",
                ));
            }
        }
    }
    Ok(())
}

#[pyfunction]
#[pyo3(signature=(spec, modality, items, kind, after=None))]
fn insert_models(
    spec: &Bound<'_, PyAny>,
    modality: &str,
    items: &Bound<'_, PyAny>,
    kind: &str,
    after: Option<&str>,
) -> PyResult<()> {
    if !spec.getattr("modalities")?.contains(modality)? {
        return Err(PyValueError::new_err(format!(
            "Modality '{modality}' not found."
        )));
    }
    let items = items.try_iter()?.collect::<PyResult<Vec<_>>>()?;
    let (target, field, id) = match kind {
        "region" => (
            spec.call_method1("get_libspec", (modality,))?,
            "regions",
            "region_id",
        ),
        "read" => {
            validate_read_edits(spec, &items)?;
            (spec.clone(), "sequence_spec", "read_id")
        }
        _ => return Err(PyValueError::new_err("Unknown insertion type")),
    };
    let rows = target.getattr(field)?;
    let ids = super::split_labels(&rows, id)?;
    let index = crate::models::assay::insertion_index(
        ids.iter().map(Option::as_deref),
        after,
        kind == "region",
        modality,
    )
    .map_err(PyValueError::new_err)?;
    let rows = rows.downcast::<PyList>()?;
    for (n, item) in items.into_iter().enumerate() {
        if kind == "read" {
            item.setattr("modality", modality)?;
        }
        rows.insert(index + n, item)?;
    }
    if kind == "region" {
        target.call_method0("update_attr")?;
    }
    Ok(())
}

fn assign_fields(target: &Bound<'_, PyAny>, patch: &Bound<'_, PyAny>, kind: &str) -> PyResult<()> {
    // Convert the complete file list before writing any field of this read.
    // None leaves the list alone; an explicit [] clears it.
    let mut files = None;
    let keys: &[&str] = match kind {
        "read" => {
            if patch.getattr("model_fields_set")?.contains("offset")? {
                target.setattr("offset", patch.getattr("offset")?)?;
            }
            if patch.getattr("model_fields_set")?.contains("files")? {
                let inputs = patch.getattr("files")?;
                if !inputs.is_none() {
                    let rows = PyList::empty(inputs.py());
                    for f in inputs.try_iter()? {
                        rows.append(f?.call_method0("to_file")?)?;
                    }
                    files = Some(rows);
                }
            }
            &[
                "read_id",
                "name",
                "modality",
                "primer_id",
                "min_len",
                "max_len",
                "strand",
            ]
        }
        "region" => &[
            "region_id",
            "region_type",
            "name",
            "sequence_type",
            "sequence",
            "min_len",
            "max_len",
        ],
        _ => {
            for field in patch.getattr("model_fields_set")?.try_iter()? {
                let field = field?;
                let key = field.extract::<&str>()?;
                let value = patch.getattr(key)?;
                if !value.is_none() && target.hasattr(key)? {
                    target.setattr(key, value)?;
                }
            }
            return Ok(());
        }
    };
    for &key in keys {
        let value = patch.getattr(key)?;
        if !value.is_none() {
            target.setattr(key, value)?;
        }
    }
    if let Some(files) = files {
        target.setattr("files", files)?;
    }
    Ok(())
}

fn patch_first(
    rows: &Bound<'_, PyAny>,
    field: &str,
    id: &Bound<'_, PyAny>,
    modality: Option<&str>,
    patch: &Bound<'_, PyAny>,
    kind: &str,
) -> PyResult<()> {
    for row in rows.try_iter()? {
        let row = row?;
        if !row.getattr(field)?.eq(id)? {
            continue;
        }
        if let Some(label) = modality {
            if !row.getattr("modality")?.eq(label)? {
                continue;
            }
        }
        assign_fields(&row, patch, kind)?;
        break;
    }
    Ok(())
}

#[pyfunction]
fn modify_assay<'py>(
    spec: &Bound<'py, PyAny>,
    modality: &str,
    patches: &Bound<'py, PyAny>,
    kind: &str,
) -> PyResult<Bound<'py, PyAny>> {
    let patches = patches.try_iter()?.collect::<PyResult<Vec<_>>>()?;
    // Select once: a patch may change a read's modality before a second patch
    // refers to the same read. Only kit/protocol lookups recheck modality.
    let (target, field) = match kind {
        "read" => {
            validate_read_edits(spec, &patches)?;
            (spec.call_method1("get_seqspec", (modality,))?, "read_id")
        }
        "file" => (spec.call_method1("get_seqspec", (modality,))?, "file_id"),
        "region" => (spec.call_method1("get_libspec", (modality,))?, "region_id"),
        "assay" => (spec.clone(), "assay_id"),
        "seqkit" => (spec.getattr("sequence_kit")?, "kit_id"),
        "libkit" => (spec.getattr("library_kit")?, "kit_id"),
        "seqprotocol" => (spec.getattr("sequence_protocol")?, "protocol_id"),
        "libprotocol" => (spec.getattr("library_protocol")?, "protocol_id"),
        _ => return Err(PyValueError::new_err("Unknown modification type")),
    };
    for patch in patches {
        if !patch.hasattr(field)? {
            continue;
        }
        let id = patch.getattr(field)?;
        if !id.is_truthy()? {
            continue;
        }
        match kind {
            "region" => {
                let matches = target.call_method1("get_region_by_id", (&id,))?;
                if matches.is_truthy()? {
                    assign_fields(&matches.get_item(0)?, &patch, kind)?;
                }
            }
            "file" => {
                for read in target.try_iter()? {
                    patch_first(&read?.getattr("files")?, field, &id, None, &patch, kind)?;
                }
            }
            "assay" => {
                if target.getattr(field)?.eq(&id)? {
                    assign_fields(&target, &patch, kind)?;
                }
            }
            "read" => patch_first(&target, field, &id, None, &patch, kind)?,
            _ if target.is_instance_of::<PyList>() => {
                patch_first(&target, field, &id, Some(modality), &patch, kind)?;
            }
            _ => (),
        }
    }
    if kind == "region" {
        // Historically the wrapper is new, but the underlying regions are shared.
        spec.call_method0("model_copy")
    } else {
        Ok(spec.clone())
    }
}
