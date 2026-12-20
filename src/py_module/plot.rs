//! Layout in nucleotide coordinates for the Python Matplotlib renderer.
use crate::seqspec_static_render::{place_label, LabelMode};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyInt, PyList};

pub(super) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(region_label, m)?)?;
    m.add_function(wrap_pyfunction!(short_label, m)?)?;
    m.add_function(wrap_pyfunction!(label_width, m)?)?;
    m.add_function(wrap_pyfunction!(label_lane, m)?)?;
    m.add_function(wrap_pyfunction!(label_layout, m)?)?;
    m.add_function(wrap_pyfunction!(read_label, m)?)?;
    m.add_function(wrap_pyfunction!(read_layout, m)?)?;
    m.add_function(wrap_pyfunction!(figure_size, m)?)?;
    Ok(())
}

#[pyfunction]
fn region_label(region: &Bound<'_, PyAny>, label: &str) -> PyResult<String> {
    let text = |key: &str| -> PyResult<String> { Ok(region.get_item(key)?.str()?.to_string()) };
    match LabelMode::parse(label) {
        Ok(LabelMode::Name) => text("name"),
        Ok(LabelMode::RegionId) => text("region_id"),
        Ok(LabelMode::Length) => text("len"),
        Ok(LabelMode::NameLength) => Ok(format!("{} ({})", text("name")?, text("len")?)),
        Ok(LabelMode::None) => Ok(String::new()),
        Err(_) => Err(PyValueError::new_err(format!("Unsupported label: {label}"))),
    }
}

#[pyfunction]
fn read_label(read: &Bound<'_, PyAny>) -> PyResult<String> {
    let mut label = read.get_item("label")?;
    if !label.is_truthy()? {
        label = read.get_item("read_id")?;
    }
    let int = read.py().get_type::<PyInt>();
    let start = int.call1((read.get_item("start")?,))?;
    let end = int.call1((read.get_item("end")?,))?;
    Ok(format!(
        "{} ({})",
        label.str()?,
        end.sub(start)?.call_method0("__abs__")?
    ))
}

#[pyfunction]
fn short_label(region: &Bound<'_, PyAny>, text: &str) -> PyResult<bool> {
    if text.is_empty() {
        return Ok(false);
    }
    let width = region
        .get_item("bp_end")?
        .sub(region.get_item("bp_start")?)?
        .extract::<f64>()?;
    Ok(width < 14.0_f64.max(text.chars().count() as f64 * 2.6))
}

#[pyfunction]
fn label_width(text: &str) -> f64 {
    (text.chars().count() as f64 * 4.1).max(6.0)
}

#[pyfunction]
fn label_lane(center: f64, text: &str, ends: &Bound<'_, PyList>) -> PyResult<(usize, f64)> {
    let mut positions = ends.extract::<Vec<f64>>()?;
    if positions.is_empty() {
        // The wording of the exception changed in Python 3.13.
        return ends
            .py()
            .import("builtins")?
            .call_method1("min", (ends,))?
            .extract();
    }
    let (lane, x) = place_label(center + 4., label_width(text), 4., &mut positions);
    ends.set_item(lane, positions[lane])?;
    Ok((lane, x))
}

type LabelPosition = (String, f64, Option<(f64, f64, f64)>);
type Layout = (usize, usize, (usize, usize), Vec<LabelPosition>);

#[pyfunction]
fn label_layout(
    regions: &Bound<'_, PyAny>,
    label: &str,
    bar_y: f64,
    bar_h: f64,
) -> PyResult<Layout> {
    let mut labels = vec![];
    let mut count: usize = 0;
    for r in regions.try_iter()? {
        let r = r?;
        let text = region_label(&r, label)?;
        if text.is_empty() {
            continue;
        }
        let start = r.get_item("bp_start")?.extract::<f64>()?;
        let end = r.get_item("bp_end")?.extract::<f64>()?;
        let short = short_label(&r, &text)?;
        count += usize::from(short);
        labels.push((text, start + (end - start) / 2., short));
    }
    let capacity = count.div_ceil(2).clamp(3, 6);
    let mut above = vec![f64::NEG_INFINITY; capacity];
    let mut below = above.clone();
    let mut positions = Vec::with_capacity(labels.len());
    let mut use_above = false;
    let mut used = (0, 0);
    for (text, center, short) in labels {
        let callout = if short {
            let lanes = if use_above { &mut above } else { &mut below };
            let (lane, x) = place_label(center + 4., label_width(&text), 4., lanes);
            let (anchor, y) = if use_above {
                used.0 = used.0.max(lane + 1);
                (bar_y + bar_h, bar_y + bar_h + 0.42 + 0.48 * lane as f64)
            } else {
                used.1 = used.1.max(lane + 1);
                (bar_y, bar_y - 0.56 - 0.48 * lane as f64)
            };
            use_above = !use_above;
            Some((x, anchor, y))
        } else {
            None
        };
        positions.push((text, center, callout));
    }
    Ok((count, capacity, used, positions))
}

type ReadPositions = (Vec<(usize, f64, bool)>, f64, f64);

#[pyfunction]
fn read_layout(reads: &Bound<'_, PyAny>, above: f64, below: f64) -> PyResult<ReadPositions> {
    let strands = reads
        .try_iter()?
        .map(|r| r?.get_item("strand")?.extract::<Option<String>>())
        .collect::<PyResult<Vec<_>>>()?;
    let mut rows = vec![];
    let (mut min, mut max) = (-2.35_f64, 2.05_f64);
    let mut y = 1.38_f64.max(1.05 + 0.52 * above);
    for (i, s) in strands.iter().enumerate() {
        if s.as_deref() == Some("pos") {
            rows.push((i, y, true));
            max = max.max(y + 0.45);
            y += 0.36;
        }
    }
    y = (-1.62_f64).min(-1.02 - 0.52 * below);
    for (i, s) in strands.iter().enumerate() {
        if s.as_deref() == Some("neg") {
            rows.push((i, y, false));
            min = min.min(y - 0.40);
            y -= 0.36;
        }
    }
    Ok((rows, min, max))
}

#[pyfunction]
fn figure_size(n: usize, max_short: usize) -> (f64, usize) {
    let height = 2.4_f64.max(2.2 * n as f64 + 0.18 * max_short as f64);
    (height, if n <= 2 { 10 } else { 9 })
}
