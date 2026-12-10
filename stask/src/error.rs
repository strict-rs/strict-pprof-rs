//! Typed failures owned by the repository-specific extension surface.

use core::result::Result as CoreResult;
use std::path::PathBuf;

use strict_standard::FileSystemError;
use strict_standard::ProcessObservation;
use template_core::CoreError;
use template_core::cli::context::CommandContext;
use template_core::cli::output::plain;
use template_core::cli::runner::CommandFailure;
use template_core::cli::runner::CommandFailureRendering;
use template_core::sys::process::UnsuccessfulProcess;

/// Every failure introduced by a strict-pprof extension command.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ProjectError {
  /// Complete shared parser, filesystem, or process failure.
  #[error(transparent)]
  Core(Box<CoreError>),
  /// Cargo reported an `stask` manifest directory without a parent repository root.
  #[error("`{}` has no parent workspace root", .manifest_dir.display())]
  WorkspaceRootMissing {
    /// Manifest directory Cargo compiled this crate from.
    manifest_dir: PathBuf,
  },
  /// `proto bin protoc` succeeded without reporting a compiler path.
  #[error("proto returned an empty protoc path")]
  EmptyProtocPath {
    /// Complete successful lookup whose standard output named no compiler.
    located: Box<ProcessObservation>,
  },
  /// The located compiler reported a version other than the pinned one.
  #[error(
    "expected `{expected}` from `{} --version`, got `{}`",
    .observed.request.program.to_string_lossy(),
    String::from_utf8_lossy(&.observed.output.stdout).trim()
  )]
  ProtocVersionMismatch {
    /// Exact `protoc --version` output this repository requires.
    expected: &'static str,
    /// Complete successful version query that reported another version.
    observed: Box<ProcessObservation>,
  },
  /// A matrix step that needs the pinned compiler ran before toolchain setup.
  #[error("matrix step `{step}` requires PROTOC before setup")]
  ProtocRequiredBeforeSetup {
    /// Label of the step that was reached without a validated toolchain.
    step: &'static str,
  },
  /// Generation failed and restoring the removed committed binding failed as well.
  #[error("{generation}; restoring the committed binding also failed: {restore}")]
  RollbackFailed {
    /// Original generation failure that started the rollback.
    #[source]
    generation: Box<Self>,
    /// Failure to restore the binding removed before generation.
    restore:    Box<Self>,
  },
}

impl From<CoreError> for ProjectError {
  fn from(source: CoreError) -> Self {
    Self::Core(Box::new(source))
  }
}

impl From<FileSystemError> for ProjectError {
  fn from(source: FileSystemError) -> Self {
    Self::from(CoreError::from(source))
  }
}

impl From<UnsuccessfulProcess> for ProjectError {
  fn from(source: UnsuccessfulProcess) -> Self {
    Self::from(CoreError::from(source))
  }
}

impl CommandFailure for ProjectError {
  fn render(&self, context: &CommandContext, program: &str) -> template_core::Result<CommandFailureRendering> {
    match *self {
      Self::Core(ref source) => source.render(context, program),
      Self::WorkspaceRootMissing {
        ..
      }
      | Self::EmptyProtocPath {
        ..
      }
      | Self::ProtocVersionMismatch {
        ..
      }
      | Self::ProtocRequiredBeforeSetup {
        ..
      }
      | Self::RollbackFailed {
        ..
      } => context
        .output()
        .error(plain(format!("{program}: {self}")))
        .map(|()| CommandFailureRendering::Diagnostic),
    }
  }
}

/// Result of a repository extension operation.
pub type Result<T, E = ProjectError> = CoreResult<T, E>;
