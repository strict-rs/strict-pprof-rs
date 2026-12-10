//! Shared workspace-location helpers for local extensions.

use std::env;
use std::path::Path;
use std::path::PathBuf;

use crate::error::ProjectError;
use crate::error::Result;

/// Resolve the repository root from the compile-time `stask` manifest directory.
///
/// # Errors
///
/// Returns [`ProjectError::WorkspaceRootMissing`] if Cargo reports an `stask`
/// manifest directory without a parent repository root.
pub(crate) fn root() -> Result<PathBuf> {
  let stask_manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
  let Some(root) = stask_manifest_dir.parent() else {
    return Err(ProjectError::WorkspaceRootMissing {
      manifest_dir: stask_manifest_dir.to_path_buf(),
    });
  };
  Ok(root.to_path_buf())
}
