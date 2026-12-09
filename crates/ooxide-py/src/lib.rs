//! Python bindings: `ooxide.render(html, ...)` returns the DOCX bytes and the diagnostics.

use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::{PyBytes, PyDict};
use std::path::PathBuf;

/// Renders an HTML document to DOCX.
///
/// Returns `(docx_bytes, diagnostics)`, each diagnostic a dict with `level` (`"info"` or
/// `"warning"`), `code` and `message`. With `strict`, a document that cannot be represented
/// faithfully raises `ValueError` instead.
#[pyfunction]
#[pyo3(signature = (html, *, base_directory=None, stylesheets=Vec::new(), strict=false, title=None))]
fn render<'py>(
    py: Python<'py>,
    html: &str,
    base_directory: Option<PathBuf>,
    stylesheets: Vec<String>,
    strict: bool,
    title: Option<String>,
) -> PyResult<(Bound<'py, PyBytes>, Vec<Bound<'py, PyDict>>)> {
    let options = ooxide::Options {
        base_directory,
        stylesheets,
        strict,
        title,
        ..ooxide::Options::default()
    };
    let output =
        ooxide::render(html, &options).map_err(|error| PyValueError::new_err(error.to_string()))?;
    let mut diagnostics = Vec::with_capacity(output.diagnostics.len());
    for diagnostic in &output.diagnostics {
        let entry = PyDict::new(py);
        let level = match diagnostic.level {
            ooxide::Level::Info => "info",
            ooxide::Level::Warning => "warning",
        };
        entry.set_item("level", level)?;
        entry.set_item("code", diagnostic.code)?;
        entry.set_item("message", &diagnostic.message)?;
        diagnostics.push(entry);
    }
    Ok((PyBytes::new(py, &output.bytes), diagnostics))
}

#[pymodule]
fn _ooxide(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_function(wrap_pyfunction!(render, module)?)?;
    module.add("__version__", env!("CARGO_PKG_VERSION"))?;
    Ok(())
}
