//! Profile selection and reporting for the Python API. Python owns the live
//! environment mapping, URL parser and TOML decoder. Never cache credentials.
use crate::auth::{location_from_paths, select_profile};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyDict, PyList};
use std::path::PathBuf;

pub(super) fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(auth_location, m)?)?;
    m.add_function(wrap_pyfunction!(auth_host, m)?)?;
    m.add_function(wrap_pyfunction!(auth_matches, m)?)?;
    m.add_function(wrap_pyfunction!(auth_profile, m)?)?;
    m.add_function(wrap_pyfunction!(auth_list, m)?)?;
    m.add_function(wrap_pyfunction!(auth_summary, m)?)?;
    m.add_function(wrap_pyfunction!(auth_credentials, m)?)?;
    m.add_function(wrap_pyfunction!(auth_render, m)?)?;
    m.add_function(wrap_pyfunction!(auth_init, m)?)?;
    Ok(())
}

#[pyfunction]
fn auth_location(env: &Bound<'_, PyAny>) -> PyResult<(Option<PathBuf>, String, bool)> {
    // Only read the three path keys, not the rest of the environment.
    let path = |key: &str| -> PyResult<Option<PathBuf>> {
        let value = env.call_method1("get", (key,))?;
        value
            .is_truthy()?
            .then(|| value.extract::<PathBuf>())
            .transpose()
    };
    let location = location_from_paths(
        path("SEQSPEC_AUTH_CONFIG")?,
        path("XDG_CONFIG_HOME")?,
        path("HOME")?,
    );
    Ok((location.path, location.source, location.exists))
}

#[pyfunction]
fn auth_host(url: &str, parsed: &Bound<'_, PyAny>) -> PyResult<String> {
    if !parsed.getattr("scheme")?.is_truthy()? {
        return Err(PyValueError::new_err(format!(
            "URL '{url}' does not contain a scheme"
        )));
    }
    let host = parsed.getattr("hostname")?;
    if !host.is_truthy()? {
        return Err(PyValueError::new_err(format!(
            "URL '{url}' has an empty host"
        )));
    }
    host.call_method0("lower")?.extract()
}

#[pyfunction]
fn auth_matches(hosts: &Bound<'_, PyAny>, host: &Bound<'_, PyAny>) -> PyResult<bool> {
    for candidate in hosts.try_iter()? {
        if candidate?
            .call_method0("lower")?
            .eq(host.call_method0("lower")?)?
        {
            return Ok(true);
        }
    }
    Ok(false)
}

type Resolved<'py> = Option<(String, Bound<'py, PyAny>)>;

#[pyfunction]
#[pyo3(signature=(profiles,host,selected,path))]
fn auth_profile<'py>(
    profiles: &Bound<'py, PyDict>,
    host: &str,
    selected: Option<&str>,
    path: &str,
) -> PyResult<Resolved<'py>> {
    let mut names = vec![];
    for (key, profile) in profiles.iter() {
        let name = key.extract::<String>()?;
        if selected.is_some_and(|s| s != name) {
            continue;
        }
        let matched = profile.call_method1("matches_host", (host,))?.is_truthy()?;
        names.push((name, matched));
    }
    let name = select_profile(
        names.iter().map(|(s, b)| (s.as_str(), *b)),
        host,
        selected,
        path,
    )
    .map_err(|err| PyValueError::new_err(err.to_string()))?;
    match name {
        None => Ok(None),
        Some(key) => Ok(Some((key.to_owned(), profiles.as_any().get_item(key)?))),
    }
}

fn summary<'py>(
    name: &str,
    profile: &Bound<'py, PyAny>,
    env: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let row = PyDict::new(profile.py());
    row.set_item("name", name)?;
    row.set_item("kind", profile.getattr("kind")?)?;
    row.set_item("hosts", profile.getattr("hosts")?)?;
    for key in ["username", "password"] {
        let var = format!("{key}_env");
        let name = profile.getattr(var.as_str())?;
        row.set_item(var, &name)?;
        row.set_item(format!("{key}_present"), env.contains(name)?)?;
    }
    Ok(row)
}

#[pyfunction]
fn auth_list<'py>(
    profiles: &Bound<'py, PyDict>,
    env: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyList>> {
    let result = PyList::empty(profiles.py());
    for (name, profile) in profiles.iter() {
        result.append(summary(name.extract()?, &profile, env)?)?;
    }
    Ok(result)
}

#[pyfunction]
#[pyo3(signature=(url,host,resolved,env))]
fn auth_summary<'py>(
    url: &str,
    host: &str,
    resolved: Resolved<'py>,
    env: &Bound<'py, PyAny>,
) -> PyResult<Bound<'py, PyDict>> {
    let result = PyDict::new(env.py());
    result.set_item("url", url)?;
    result.set_item("host", host)?;
    let data = resolved
        .map(|(name, profile)| summary(&name, &profile, env))
        .transpose()?;
    result.set_item("profile", data)?;
    Ok(result)
}

#[pyfunction]
#[pyo3(signature=(host,resolved,env))]
fn auth_credentials<'py>(
    host: &str,
    resolved: Resolved<'py>,
    env: &Bound<'py, PyAny>,
) -> PyResult<Option<(Bound<'py, PyAny>, Bound<'py, PyAny>)>> {
    let Some((name, profile)) = resolved else {
        return Ok(None);
    };
    // Unlike the standalone client's anonymous fallback, the requests adapter
    // must report an unset variable even for an automatically selected profile.
    let required = |key: &str| -> PyResult<Bound<'py, PyAny>> {
        let var = profile.getattr(key)?;
        let value = env.call_method1("get", (&var,))?;
        if value.is_none() {
            return Err(PyValueError::new_err(format!(
                "auth profile '{name}' requires env var '{}' for host '{host}'",
                var.str()?
            )));
        }
        Ok(value)
    };
    Ok(Some((required("username_env")?, required("password_env")?)))
}

#[pyfunction]
fn auth_render(profiles: &Bound<'_, PyDict>) -> PyResult<String> {
    let dumps = profiles.py().import("json")?.getattr("dumps")?;
    let mut lines = Vec::new();
    for (name, profile) in profiles.iter() {
        lines.push(format!("[profiles.{}]", name.str()?));
        let mut hosts = vec![];
        for host in profile.getattr("hosts")?.try_iter()? {
            hosts.push(dumps.call1((host?,))?.extract::<String>()?);
        }
        lines.push(format!("hosts = [{}]", hosts.join(", ")));
        for key in ["kind", "username_env", "password_env"] {
            lines.push(format!("{key} = \"{}\"", profile.getattr(key)?.str()?));
        }
        lines.push(String::new());
    }
    Ok(format!("{}\n", lines.join("\n").trim_end()))
}

#[pyfunction]
fn auth_init<'py>(
    name: &str,
    profile: &Bound<'py, PyAny>,
    path: &Bound<'py, PyAny>,
    profiles: &Bound<'py, PyDict>,
    created: bool,
) -> PyResult<(String, Bound<'py, PyDict>)> {
    let data = PyDict::new(profile.py());
    data.set_item("profile", name)?;
    data.set_item("path", path.str()?)?;
    data.set_item("created_config", created)?;
    data.set_item("updated_profile", profiles.contains(name)?)?;
    for key in ["hosts", "kind", "username_env", "password_env"] {
        data.set_item(key, profile.getattr(key)?)?;
    }
    profiles.set_item(name, profile)?;
    Ok((auth_render(profiles)?, data))
}
