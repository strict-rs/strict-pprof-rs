//! Shared deterministic process fixtures for local extension tests.

use std::path::PathBuf;
use std::sync::Arc;

use bpaf::ParseFailure;
use strict_standard::EnvironmentChange;
use strict_standard::OutputPolicy;
use strict_standard::ProcessRequest;
use strict_test_support::ComparisonFailure;
use strict_test_support::EffectEvent;
use strict_test_support::PredicateFailure;
use strict_test_support::RecordingEffects;
use strict_test_support::RecordingWorkspace;
use strict_test_support::ResultFailure;
use strict_test_support::TestFailure;
use template_core::CoreError;
use template_core::cli::color::ColorContext;
use template_core::cli::context::CommandContext;
use template_core::sys::process::ToolColor;

use super::proto::EXPECTED_PROTOC_VERSION;
use super::proto::Toolchain;
use crate::error::ProjectError;
use crate::error::Result;

/// Command context whose process and filesystem effects are recorded instead of performed.
pub(super) type RecordingContext = CommandContext<RecordingWorkspace>;

/// A recording command context with the recorder that observes its effects.
type Recording = (RecordingContext, Arc<RecordingEffects>);

/// One scripted process outcome: its exit code and captured standard output.
pub(super) type ProcessOutcome = (i32, &'static str);

/// A successful process with empty captured streams.
pub(super) const SUCCESS: ProcessOutcome = (0, "");
/// A failing process with empty captured streams.
pub(super) const FAILURE: ProcessOutcome = (1, "");
/// The `proto bin protoc` lookup that reports the fixture compiler path.
pub(super) const LOCATED_PROTOC: ProcessOutcome = (0, "/tool/protoc\n");
/// The `protoc --version` query that reports the pinned compiler version.
pub(super) const PINNED_PROTOC_VERSION: ProcessOutcome = (0, "libprotoc 35.1\n");

/// What an extension operation returned, what the recorder observed, and what the recorder was
/// expected to observe.
pub(super) type Execution<Outcome, Observed> = (Result<Outcome>, Observed, Observed);

/// A command outcome, the process requests it ran, and the requests it was expected to run.
type RequestExecution<Outcome = ()> = Execution<Outcome, Vec<ProcessRequest>>;

/// A command outcome, every effect it performed, and the effects it was expected to perform.
type EffectExecution = Execution<(), Vec<EffectEvent>>;

/// The committed binding's bytes after an update, with every effect the update performed.
pub(super) type BindingEffects = (Option<Vec<u8>>, Vec<EffectEvent>);

/// Failure of a comparison between an observed and an expected value of one type.
pub(super) type Comparison<Subject> = ComparisonFailure<Subject, Subject>;

/// Failure of a check that a parser rejected each of two invalid invocations.
pub(super) type ParserRejections<Arguments> = PredicateFailure<[Result<Arguments, ParseFailure>; 2]>;

/// Native fixture and assertion failures of tests that execute an extension against recorded
/// effects.
#[derive(Debug, thiserror::Error)]
pub(super) enum ExecutionTestError {
  /// The recorder rejected a scripted process outcome.
  #[error(transparent)]
  Fixture(#[from] Box<TestFailure>),
  /// The repository root could not be resolved.
  #[error(transparent)]
  Root(#[from] ResultFailure<ProjectError>),
  /// A command returned a different outcome or ran different processes.
  #[error(transparent)]
  Requests(#[from] Box<PredicateFailure<RequestExecution>>),
  /// A completed and a failing example run returned different outcomes or performed different
  /// effects.
  #[error(transparent)]
  ExampleRuns(#[from] Box<PredicateFailure<[EffectExecution; 2]>>),
  /// Toolchain setup returned a different outcome or ran different processes.
  #[error(transparent)]
  Setup(#[from] Box<PredicateFailure<RequestExecution<Toolchain>>>),
  /// A binding update returned a different outcome, left different bytes, or performed different
  /// effects.
  #[error(transparent)]
  Update(#[from] Box<PredicateFailure<Execution<(), BindingEffects>>>),
}

/// Construct a command context backed by the shared ecosystem recorder, with one scripted outcome
/// queued for each process the extension is expected to run.
pub(super) fn recording_context(script: &[ProcessOutcome]) -> Result<Recording, Box<TestFailure>> {
  let recorder = Arc::new(RecordingEffects::default());
  recorder.queue_process_script(script.iter().copied()).map_err(Box::new)?;
  let (context, _output) = CommandContext::with_captured_effects(
    PathBuf::from("/work/here"),
    ColorContext::captured_auto_for_tests(),
    Arc::clone(&recorder),
  );
  Ok((context, recorder))
}

/// Whether an operation succeeded and the recorder observed exactly what was expected.
pub(super) fn succeeded_as_expected<Outcome, Observed: PartialEq>(execution: &Execution<Outcome, Observed>) -> bool {
  execution.0.is_ok() && execution.1 == execution.2
}

/// Whether an operation stopped on an unsuccessful recorded process and the recorder observed
/// exactly what was expected.
pub(super) fn stopped_on_unsuccessful_process<Outcome, Observed: PartialEq>(execution: &Execution<Outcome, Observed>) -> bool {
  matches!(execution.0, Err(ProjectError::Core(ref source)) if matches!(**source, CoreError::CommandFailed(_)))
    && execution.1 == execution.2
}

/// Whether an operation stopped on a compiler version mismatch that names the pinned version and
/// the recorder observed exactly what was expected.
pub(super) fn stopped_on_version_mismatch<Outcome, Observed: PartialEq>(execution: &Execution<Outcome, Observed>) -> bool {
  matches!(execution.0, Err(ref error) if matches!(*error, ProjectError::ProtocVersionMismatch { expected, .. } if expected == EXPECTED_PROTOC_VERSION) && error.to_string().contains(EXPECTED_PROTOC_VERSION))
    && execution.1 == execution.2
}

/// Build the exact template-policy request expected from a local extension.
pub(super) fn extension_request(
  context: &RecordingContext,
  program: &str,
  arguments: &[&str],
  color: ToolColor,
  stdout: OutputPolicy,
  environment: &[EnvironmentChange],
) -> ProcessRequest {
  context.process_request(program, arguments, color, stdout, OutputPolicy::Inherit, environment)
}

/// Build the exact setup request sequence shared by both local commands.
pub(super) fn expected_setup_requests(context: &RecordingContext, protoc: &str) -> Vec<ProcessRequest> {
  vec![
    extension_request(
      context,
      "proto",
      &["install", "protoc"],
      ToolColor::EnvOnly,
      OutputPolicy::Inherit,
      &[],
    ),
    extension_request(
      context,
      "proto",
      &["--reporter", "text", "bin", "protoc"],
      ToolColor::CapturedPlain,
      OutputPolicy::Capture,
      &[],
    ),
    extension_request(context, protoc, &["--version"], ToolColor::CapturedPlain, OutputPolicy::Capture, &[
    ]),
  ]
}

/// Build the exact child environment binding for the validated compiler.
pub(super) fn protoc_environment(protoc: &str) -> [EnvironmentChange; 1] {
  [EnvironmentChange::Set {
    name:  "PROTOC".into(),
    value: protoc.into(),
  }]
}
