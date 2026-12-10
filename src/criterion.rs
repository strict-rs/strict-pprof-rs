// Copyright 2020 TiKV Project Authors. Licensed under Apache-2.0.

use std::fs::File;
#[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
use std::io::Write;
use std::marker::PhantomData;
use std::os::raw::c_int;
use std::path::Path;

use criterion::profiler::Profiler;

use crate::ProfilerGuard;
use crate::Report;
#[cfg(feature = "flamegraph")]
use crate::flamegraph::Options as FlamegraphOptions;

pub enum Output<'a> {
  #[cfg(feature = "flamegraph")]
  Flamegraph(Option<Box<FlamegraphOptions>>),

  #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
  Protobuf,

  #[deprecated(note = "This branch is used to include lifetime parameter. Don't use it directly.")]
  _Phantom(PhantomData<&'a ()>),
}

pub struct PProfProfiler<'a, 'b> {
  frequency:       c_int,
  output:          Output<'b>,
  active_profiler: Option<ProfilerGuard<'a>>,
}

impl<'a, 'b> PProfProfiler<'a, 'b> {
  pub fn new(frequency: c_int, output: Output<'b>) -> Self {
    Self {
      frequency,
      output,
      active_profiler: None,
    }
  }

  fn output_filename(&self) -> &'static str {
    match self.output {
      #[cfg(feature = "flamegraph")]
      Output::Flamegraph(_) => "flamegraph.svg",
      #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
      Output::Protobuf => "profile.pb",
      _ => "",
    }
  }

  fn take_report(&mut self) -> Option<Report> {
    let profiler = self.active_profiler.take()?;
    match profiler.report().build() {
      Ok(report) => Some(report),
      Err(err) => {
        log::error!("error while building profile report: {err}");
        None
      }
    }
  }

  fn write_output(&self, report: Report, output_file: File) {
    match &self.output {
      #[cfg(feature = "flamegraph")]
      Output::Flamegraph(options) => write_flamegraph_output(&report, output_file, options.as_deref()),

      #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
      Output::Protobuf => write_protobuf_output(&report, output_file),

      _ => {}
    }
  }
}

#[cfg(feature = "flamegraph")]
fn write_flamegraph_output(report: &Report, output_file: File, options: Option<&FlamegraphOptions>) {
  let default_options = FlamegraphOptions::default();
  let options = options.unwrap_or(&default_options);
  if let Err(err) = report.flamegraph_with_options(output_file, options) {
    log::error!("error while writing flamegraph: {err}");
  }
}

#[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
fn write_protobuf_output(report: &Report, mut output_file: File) {
  let profile = match report.pprof() {
    Ok(profile) => profile,
    Err(err) => {
      log::error!("error while building protobuf profile: {err}");
      return;
    }
  };

  let content = match crate::protos::encode_profile(&profile) {
    Ok(content) => content,
    Err(err) => {
      log::error!("error while encoding protobuf profile: {err}");
      return;
    }
  };

  if let Err(err) = output_file.write_all(&content) {
    log::error!("error while writing protobuf profile: {err}");
  }
}

#[cfg(not(any(feature = "prost-codec", feature = "protobuf-codec", feature = "flamegraph")))]
compile_error!("Either feature \"protobuf\" or \"flamegraph\" must be enabled when \"criterion\" feature is enabled.");

impl<'a, 'b> Profiler for PProfProfiler<'a, 'b> {
  fn start_profiling(&mut self, _benchmark_id: &str, _benchmark_dir: &Path) {
    match ProfilerGuard::new(self.frequency) {
      Ok(profiler) => self.active_profiler = Some(profiler),
      Err(err) => log::error!("error while starting profiler: {err}"),
    }
  }

  fn stop_profiling(&mut self, _benchmark_id: &str, benchmark_dir: &Path) {
    // Drain the guard before fallible output setup so path errors cannot leave SIGPROF installed.
    let report = self.take_report();

    if let Err(err) = std::fs::create_dir_all(benchmark_dir) {
      log::error!("error while creating benchmark directory {}: {err}", benchmark_dir.display());
      return;
    }

    let filename = self.output_filename();
    let output_path = benchmark_dir.join(filename);
    let output_file = match File::create(&output_path) {
      Ok(output_file) => output_file,
      Err(err) => {
        log::error!("error while creating {}: {err}", output_path.display());
        return;
      }
    };

    if let Some(report) = report {
      self.write_output(report, output_file);
    }
  }
}

#[cfg(test)]
mod tests {
  use strict_test_support::ComparisonFailure;
  use strict_test_support::ConditionFailure;
  use strict_test_support::PredicateFailure;
  use strict_test_support::ResultFailure;
  #[cfg(feature = "flamegraph")]
  use strict_test_support::ensure;
  use strict_test_support::ensure_eq;
  use strict_test_support::ensure_ok;
  use strict_test_support::ensure_that;

  use super::*;

  /// Native fixture and assertion failures of tests that drive the Criterion profiler hooks.
  #[derive(Debug, thiserror::Error)]
  enum TestError {
    /// A fixture file operation failed.
    #[error(transparent)]
    Io(#[from] FixtureFailure),
    /// An invalid benchmark directory did not remain a file.
    #[error(transparent)]
    Condition(#[from] ConditionFailure),
    /// Stopping without an active profiler created no output file or wrote report output.
    #[error(transparent)]
    Unwritten(#[from] ComparisonFailure<EmptyOutput, EmptyOutput>),
    /// A blocked stop left the profiler active, removed the blocking path, or prevented a restart.
    #[error(transparent)]
    Blocked(#[from] PredicateFailure<BlockedStop>),
    /// The protobuf output used a different filename or was empty.
    #[error(transparent)]
    Encoded(#[from] PredicateFailure<(&'static str, Vec<u8>)>),
    /// The flamegraph profiler did not start, did not stop, or wrote no SVG root.
    #[error(transparent)]
    Svg(#[from] PredicateFailure<(bool, bool, String)>),
    /// Starting while another profiler ran activated the second profiler or left the first active.
    #[error(transparent)]
    Contention(#[from] ComparisonFailure<[bool; 3], [bool; 3]>),
    /// Invalid flamegraph options chose a different filename, left the profiler active, or wrote
    /// output.
    #[error(transparent)]
    InvalidOptions(#[from] ComparisonFailure<RejectedFlamegraph, RejectedFlamegraph>),
  }

  /// A fixture file operation that failed with its original I/O error.
  type FixtureFailure = ResultFailure<std::io::Error>;
  /// Whether the output path is a file, and the bytes it holds.
  type EmptyOutput = (bool, Vec<u8>);
  /// Whether the profiler was active after start, whether it was inactive after the blocked stop,
  /// whether the blocking path was left in place, and the outcome of restarting the global
  /// profiler.
  type BlockedStop = (bool, bool, bool, crate::Result<()>);
  /// Whether a new profiler is inactive, and the output filename it selects.
  #[cfg(any(feature = "flamegraph", feature = "prost-codec", feature = "protobuf-codec"))]
  type NewProfiler = (bool, &'static str);
  /// Output filename, whether the profiler is inactive after stop, and the output file's text.
  type RejectedFlamegraph = (&'static str, bool, String);

  #[cfg(feature = "flamegraph")]
  fn read_flamegraph_output(benchmark_dir: &std::path::Path) -> std::result::Result<String, FixtureFailure> {
    ensure_ok(
      std::fs::read_to_string(benchmark_dir.join("flamegraph.svg")),
      "flamegraph output should be readable",
    )
  }

  fn ensure_stop_without_active_creates_empty_output_file(
    output: Output<'static>,
    filename: &str,
  ) -> std::result::Result<(EmptyOutput, EmptyOutput), TestError> {
    let mut profiler = PProfProfiler::new(100, output);
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;

    criterion::profiler::Profiler::stop_profiling(&mut profiler, "bench", dir.path());

    let output_path = dir.path().join(filename);
    let is_file = output_path.is_file();
    let contents = ensure_ok(std::fs::read(output_path), "output file should be readable")?;
    ensure_eq(
      (is_file, contents),
      (true, Vec::new()),
      "without an active profiler, stop should create the configured output file and write no report output",
    )
    .map_err(TestError::from)
  }

  /// Whether a blocked stop still released the profiler: it had started, it was cleared, the
  /// blocking path survived, and the global profiler could start again.
  fn released_the_profiler(stop: &BlockedStop) -> bool {
    stop.0 && stop.1 && stop.2 && stop.3.is_ok()
  }

  fn ensure_stop_clears_active_profiler_when_output_file_cannot_be_created(
    output: Output<'static>,
    filename: &str,
  ) -> std::result::Result<BlockedStop, TestError> {
    let _guard = crate::profiler::PROFILER_SIGNAL_TEST_LOCK.lock();
    let mut profiler = PProfProfiler::new(1, output);
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let output_path = dir.path().join(filename);
    ensure_ok(std::fs::create_dir(&output_path), "directory at output path should be created")?;

    criterion::profiler::Profiler::start_profiling(&mut profiler, "bench", dir.path());
    let started = profiler.active_profiler.is_some();
    criterion::profiler::Profiler::stop_profiling(&mut profiler, "bench", dir.path());
    let cleared = profiler.active_profiler.is_none();
    let restarted = crate::ProfilerGuard::new(1).map(drop);

    ensure_that(
      (started, cleared, output_path.is_dir(), restarted),
      "criterion profiler should start before output file creation fails, and the failed stop should consume the active guard, leave the \
       blocking directory in place, and let the global profiler restart",
      released_the_profiler,
    )
    .map_err(TestError::from)
  }

  fn ensure_stop_clears_active_profiler_when_benchmark_directory_cannot_be_created(
    output: Output<'static>,
  ) -> std::result::Result<BlockedStop, TestError> {
    let _guard = crate::profiler::PROFILER_SIGNAL_TEST_LOCK.lock();
    let mut profiler = PProfProfiler::new(1, output);
    let benchmark_dir = ensure_ok(tempfile::NamedTempFile::new(), "temp benchmark file should be created")?;
    let benchmark_path = benchmark_dir.path().to_owned();

    criterion::profiler::Profiler::start_profiling(&mut profiler, "bench", &benchmark_path);
    let started = profiler.active_profiler.is_some();
    criterion::profiler::Profiler::stop_profiling(&mut profiler, "bench", &benchmark_path);
    let cleared = profiler.active_profiler.is_none();
    let restarted = crate::ProfilerGuard::new(1).map(drop);

    ensure_that(
      (started, cleared, benchmark_path.is_file(), restarted),
      "criterion profiler should start before benchmark directory creation fails, and the failed stop should consume the active guard, \
       leave the blocking file in place, and let the global profiler restart",
      released_the_profiler,
    )
    .map_err(TestError::from)
  }

  #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
  #[test]
  fn protobuf_output_uses_profile_filename_and_writes_bytes() -> std::result::Result<(), TestError> {
    let _guard = crate::profiler::PROFILER_SIGNAL_TEST_LOCK.lock();
    let mut profiler = PProfProfiler::new(1, Output::Protobuf);
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let filename = profiler.output_filename();

    criterion::profiler::Profiler::start_profiling(&mut profiler, "bench", dir.path());
    criterion::profiler::Profiler::stop_profiling(&mut profiler, "bench", dir.path());

    let bytes = ensure_ok(std::fs::read(dir.path().join("profile.pb")), "profile bytes should be readable")?;
    ensure_that(
      (filename, bytes),
      "protobuf output should use the profile filename and write encoded profile bytes",
      |output| output.0 == "profile.pb" && !output.1.is_empty(),
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
  #[test]
  fn new_protobuf_profiler_starts_inactive_and_uses_profile_filename()
  -> std::result::Result<(), ComparisonFailure<NewProfiler, NewProfiler>> {
    let profiler = PProfProfiler::new(100, Output::Protobuf);

    ensure_eq(
      (profiler.active_profiler.is_none(), profiler.output_filename()),
      (true, "profile.pb"),
      "new protobuf criterion profiler should not start sampling until Criterion calls start, and should use the profile filename",
    )
    .map(drop)
  }

  #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
  #[test]
  fn stop_without_active_protobuf_profiler_creates_output_file_only() -> std::result::Result<(), TestError> {
    ensure_stop_without_active_creates_empty_output_file(Output::Protobuf, "profile.pb").map(drop)
  }

  #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
  #[test]
  fn stop_clears_active_protobuf_profiler_when_output_file_cannot_be_created() -> std::result::Result<(), TestError> {
    ensure_stop_clears_active_profiler_when_output_file_cannot_be_created(Output::Protobuf, "profile.pb").map(drop)
  }

  #[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
  #[test]
  fn stop_clears_active_protobuf_profiler_when_benchmark_directory_cannot_be_created() -> std::result::Result<(), TestError> {
    ensure_stop_clears_active_profiler_when_benchmark_directory_cannot_be_created(Output::Protobuf).map(drop)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn new_flamegraph_profiler_starts_inactive_and_uses_svg_filename() -> std::result::Result<(), ComparisonFailure<NewProfiler, NewProfiler>>
  {
    let profiler = PProfProfiler::new(100, Output::Flamegraph(None));

    ensure_eq(
      (profiler.active_profiler.is_none(), profiler.output_filename()),
      (true, "flamegraph.svg"),
      "new criterion profiler should not start sampling until Criterion calls start, and should use the svg filename",
    )
    .map(drop)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn take_report_without_active_profiler_returns_none() -> std::result::Result<(), PredicateFailure<Option<Report>>> {
    let mut profiler = PProfProfiler::new(100, Output::Flamegraph(None));

    ensure_that(
      profiler.take_report(),
      "criterion profiler without an active guard should not build a report",
      Option::is_none,
    )
    .map(drop)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn stop_without_active_profiler_creates_output_file_only() -> std::result::Result<(), TestError> {
    ensure_stop_without_active_creates_empty_output_file(Output::Flamegraph(None), "flamegraph.svg").map(drop)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn stop_with_invalid_benchmark_directory_returns_without_output() -> std::result::Result<(), TestError> {
    let mut profiler = PProfProfiler::new(100, Output::Flamegraph(None));
    let benchmark_dir = ensure_ok(tempfile::NamedTempFile::new(), "temp benchmark file should be created")?;
    let benchmark_path = benchmark_dir.path().to_owned();

    criterion::profiler::Profiler::stop_profiling(&mut profiler, "bench", &benchmark_path);

    ensure(
      benchmark_path.is_file(),
      "invalid benchmark directory should remain an existing file",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn start_and_stop_flamegraph_profiler_writes_report() -> std::result::Result<(), TestError> {
    let _guard = crate::profiler::PROFILER_SIGNAL_TEST_LOCK.lock();
    let mut profiler = PProfProfiler::new(1, Output::Flamegraph(None));
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;

    criterion::profiler::Profiler::start_profiling(&mut profiler, "bench", dir.path());
    let started = profiler.active_profiler.is_some();
    criterion::profiler::Profiler::stop_profiling(&mut profiler, "bench", dir.path());
    let stopped = profiler.active_profiler.is_none();

    let contents = read_flamegraph_output(dir.path())?;
    ensure_that(
      (started, stopped, contents),
      "starting criterion profiler should install an active pprof guard, and stopping it should consume the guard and write svg output",
      |report| report.0 && report.1 && report.2.contains("<svg"),
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn start_leaves_profiler_inactive_when_global_profiler_is_running() -> std::result::Result<(), TestError> {
    let _guard = crate::profiler::PROFILER_SIGNAL_TEST_LOCK.lock();
    let mut first_profiler = PProfProfiler::new(1, Output::Flamegraph(None));
    let mut second_profiler = PProfProfiler::new(1, Output::Flamegraph(None));
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;

    criterion::profiler::Profiler::start_profiling(&mut first_profiler, "first", dir.path());
    criterion::profiler::Profiler::start_profiling(&mut second_profiler, "second", dir.path());
    let first_active = first_profiler.active_profiler.is_some();
    let second_active = second_profiler.active_profiler.is_some();

    criterion::profiler::Profiler::stop_profiling(&mut first_profiler, "first", dir.path());

    ensure_eq(
      [first_active, second_active, first_profiler.active_profiler.is_some()],
      [true, false, false],
      "the first criterion profiler should own the active pprof guard, the second should remain inactive while pprof is already running, \
       and the first should stop cleanly afterwards",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn stop_clears_active_flamegraph_profiler_when_output_file_cannot_be_created() -> std::result::Result<(), TestError> {
    ensure_stop_clears_active_profiler_when_output_file_cannot_be_created(Output::Flamegraph(None), "flamegraph.svg").map(drop)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn stop_clears_active_flamegraph_profiler_when_benchmark_directory_cannot_be_created() -> std::result::Result<(), TestError> {
    ensure_stop_clears_active_profiler_when_benchmark_directory_cannot_be_created(Output::Flamegraph(None)).map(drop)
  }

  #[cfg(feature = "flamegraph")]
  #[test]
  fn stop_with_invalid_flamegraph_options_consumes_profiler_without_svg_output() -> std::result::Result<(), TestError> {
    let _guard = crate::profiler::PROFILER_SIGNAL_TEST_LOCK.lock();
    let options = FlamegraphOptions {
      frame_height: 0,
      ..FlamegraphOptions::default()
    };
    let mut profiler = PProfProfiler::new(1, Output::Flamegraph(Some(Box::new(options))));
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let filename = profiler.output_filename();

    criterion::profiler::Profiler::start_profiling(&mut profiler, "bench", dir.path());
    criterion::profiler::Profiler::stop_profiling(&mut profiler, "bench", dir.path());
    let stopped = profiler.active_profiler.is_none();

    let contents = read_flamegraph_output(dir.path())?;
    ensure_eq(
      (filename, stopped, contents),
      ("flamegraph.svg", true, String::new()),
      "invalid flamegraph options should keep the svg filename, still consume the completed profiler, and leave the output file empty \
       instead of writing partial svg",
    )
    .map(drop)
    .map_err(TestError::from)
  }
}
