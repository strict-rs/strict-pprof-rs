//! Consumer-owned extension registry for `just x <name>` commands.

use template_core::cli::context::CommandContext;
use template_stask::ExtensionCommand;
use template_stask::ExtensionCommandRegistrationError;
use template_stask::ExtensionCommandSet;
use template_stask::RegistryError;

use crate::error::ProjectError;
use crate::error::Result;

pub mod matrix;
pub mod proto;
#[cfg(test)]
mod test_support;

/// Every extension command this repository exposes under `just x <name>`.
#[derive(Clone, Copy, Debug)]
pub enum ProjectCommand {
  /// Run the protobuf/prost verification matrix.
  Matrix(matrix::Args),
  /// Run protobuf setup, update, and generation helpers.
  Proto(proto::Args),
}

impl ProjectCommand {
  /// Run the command selected by the extension parser.
  ///
  /// # Errors
  ///
  /// Propagates the selected command's error.
  #[allow(
    clippy::single_call_fn,
    reason = "extension dispatch is intentionally named so adding a command keeps parsing and execution boundaries separate"
  )]
  fn run(self, context: &CommandContext) -> Result<()> {
    match self {
      Self::Matrix(args) => matrix::execute(context, args),
      Self::Proto(args) => proto::execute(context, args),
    }
  }
}

/// Failure to register this repository's extension commands.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum RegistrationError {
  /// The matrix command has invalid metadata.
  #[error(transparent)]
  Matrix(#[from] Box<ExtensionCommandRegistrationError<matrix::Args, ProjectCommand>>),
  /// The proto command has invalid metadata.
  #[error(transparent)]
  Proto(#[from] Box<ExtensionCommandRegistrationError<proto::Args, ProjectCommand>>),
  /// The `x` router rejected the complete command set.
  #[error(transparent)]
  Registry(#[from] Box<RegistryError<ProjectCommand, (), ProjectError>>),
}

/// One registered nested command, or the parser and variant constructor of the command whose
/// metadata was rejected.
type CommandRegistration<Arguments> =
  Result<ExtensionCommand<ProjectCommand>, Box<ExtensionCommandRegistrationError<Arguments, ProjectCommand>>>;

/// Build the local extension command set.
///
/// # Errors
///
/// Returns [`RegistrationError::Matrix`] or [`RegistrationError::Proto`] if that
/// command's metadata is invalid, or [`RegistrationError::Registry`] if a nested
/// command name is reserved or duplicated.
#[allow(
  clippy::single_call_fn,
  reason = "the stask entry point and the registry contract test both build the command set through this one public constructor"
)]
pub fn commands() -> Result<ExtensionCommandSet<(), ProjectError>, RegistrationError> {
  template_stask::registry(
    "strict-pprof extensions",
    vec![matrix::command()?, proto::command()?],
    ProjectCommand::run,
  )
  .map_err(Into::into)
}
