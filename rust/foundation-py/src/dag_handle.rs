//! `dag_handle(obj)`: the converted DAG of a Foundation object, offered to a
//! consumer in this process without writing JSON.
//!
//! The interface is `foundation_core::dag_handle` (the "DAG handle, version
//! 1" C structure). Python carries it as a `PyCapsule` named
//! `cadbuildr.foundation.dag.v1`, returned by `DagHandle.__fdn_dag__()`: a
//! kernel binding loaded in the same interpreter takes the pointer out of the
//! capsule and replays the nodes into its own structures. Nothing here names
//! a kernel.

use std::ffi::CStr;
use std::sync::{Arc, OnceLock};

use foundation_core::ckey;
use foundation_core::convert::convert_raw;
use foundation_core::dag_handle::{read_json, Export, FdnDag, CAPSULE_NAME};
use foundation_core::ConvertOptions;
use pyo3::exceptions::{PyTypeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyCapsule, PyDict};

use super::{node_ref, registry_vec, with_ctx, RtR};

/// What a capsule owns: the C structure first (the capsule's pointer is a
/// pointer to it), then the export it points into.
#[repr(C)]
struct Held {
    dag: FdnDag,
    _export: Arc<Export>,
}

// SAFETY: `dag` holds pointers into `_export` only, which is immutable but for
// an error text behind a mutex; a capsule is made, read and freed with the
// GIL held.
unsafe impl Send for Held {}

fn capsule_name() -> &'static CStr {
    CStr::from_bytes_with_nul(CAPSULE_NAME).expect("the capsule name ends with one NUL")
}

/// A converted DAG kept for consumers in this process. It does not change,
/// so any thread may hold it and hand it to a consumer.
#[pyclass(module = "cadbuildr_foundation_core", frozen)]
pub struct DagHandle {
    export: Arc<Export>,
    rev: OnceLock<String>,
}

#[pymethods]
impl DagHandle {
    /// Id of the root node (its full hash).
    #[getter]
    fn root(&self) -> &str {
        &self.export.raw().root
    }

    /// A string that names this DAG and no other (it changes with any node,
    /// parameter, label or type id): what a consumer may store a build under,
    /// and ask for again before reading any node.
    #[getter]
    fn identity(&self) -> &str {
        self.export.identity()
    }

    /// The revision id of the model (`ck1:<sha-256>`), computed on first use.
    #[getter]
    fn rev(&self, py: Python<'_>) -> PyResult<String> {
        if let Some(rev) = self.rev.get() {
            return Ok(rev.clone());
        }
        let rev = ckey::rev(&ckey::DagView::from_raw(self.export.raw())).py(py)?;
        Ok(self.rev.get_or_init(|| rev).clone())
    }

    /// Number of nodes.
    fn __len__(&self) -> usize {
        self.export.raw().memo.len()
    }

    fn __repr__(&self) -> String {
        format!("<DagHandle {} nodes, root {}>", self.export.raw().memo.len(), &self.export.raw().root)
    }

    /// The handle as a `PyCapsule` named `cadbuildr.foundation.dag.v1` whose
    /// pointer is an `fdn_dag *`. The capsule keeps the DAG alive.
    fn __fdn_dag__<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyCapsule>> {
        let held = Held { dag: self.export.handle(), _export: self.export.clone() };
        PyCapsule::new(py, held, Some(capsule_name().to_owned()))
    }
}

/// The DAG of a Foundation object (a root, as `show_dag` prepares it) as a
/// handle. `registry` is the type registry (name → id).
#[pyfunction]
fn dag_handle(py: Python<'_>, obj: &Bound<'_, PyAny>, registry: &Bound<'_, PyDict>) -> PyResult<DagHandle> {
    let root = node_ref(obj)?;
    let reg = registry_vec(registry)?;
    let raw = with_ctx(|ctx| convert_raw(ctx, &root, ConvertOptions { registry: reg, with_source: false })).py(py)?;
    Ok(DagHandle { export: Export::new(raw), rev: OnceLock::new() })
}

/// What a consumer reads through `obj.__fdn_dag__()`, as the JSON text of the
/// same DAG. For tests and for looking at a handle; a kernel reads the handle
/// itself.
#[pyfunction]
fn read_dag_handle(obj: &Bound<'_, PyAny>) -> PyResult<String> {
    let capsule = obj.call_method0("__fdn_dag__")?;
    let capsule = capsule.downcast::<PyCapsule>().map_err(|_| PyTypeError::new_err("__fdn_dag__() must return a PyCapsule"))?;
    if capsule.name()? != Some(capsule_name()) {
        return Err(PyTypeError::new_err("__fdn_dag__() returned a capsule that is not a `cadbuildr.foundation.dag.v1` handle"));
    }
    // SAFETY: a capsule of that name points at an `fdn_dag` that lives as
    // long as the capsule, which this call holds.
    unsafe { read_json(capsule.pointer() as *const FdnDag) }.map_err(PyValueError::new_err)
}

pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_class::<DagHandle>()?;
    m.add_function(wrap_pyfunction!(dag_handle, m)?)?;
    m.add_function(wrap_pyfunction!(read_dag_handle, m)?)?;
    m.add("DAG_HANDLE_ABI", foundation_core::dag_handle::ABI)?;
    Ok(())
}
