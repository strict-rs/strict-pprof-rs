// Copyright 2019 TiKV Project Authors. Licensed under Apache-2.0.

use std::os::raw::c_int;

#[derive(Debug, thiserror::Error)]
pub enum Error {
  #[error("failed to update SIGPROF signal handler: {0}")]
  SignalHandler(#[from] nix::Error),
  #[error("failed to store collected profiler samples: {0}")]
  SampleStorage(#[from] std::io::Error),
  #[error("profiler failed to initialize")]
  ProfilerInitialization,
  #[error("failed to ensure perf map file: {0}")]
  PerfMapFile(#[source] std::io::Error),
  #[error("invalid profiler frequency {0}; expected a positive sampling frequency")]
  InvalidFrequency(c_int),
  #[error("profiler is already running")]
  AlreadyRunning,
  #[error("profiler is not running")]
  NotRunning,
  #[error("invalid flamegraph options: {0}")]
  InvalidFlamegraphOptions(String),
  #[error("failed to write flamegraph SVG: {0}")]
  FlamegraphOutput(#[source] std::io::Error),
  /// The wall clock could not be read or its sample does not fit the calendar.
  #[error("failed to read the wall clock: {0}")]
  WallClock(#[from] chrono::ClockError),
  /// The sampled calendar instant cannot be represented as a host system time.
  #[error("wall-clock sample is not a representable system time: {0}")]
  WallClockRange(#[from] chrono::SystemTimeRangeError<chrono::Utc>),
}

pub type Result<T> = std::result::Result<T, Error>;

#[cfg(test)]
mod tests {
  use std::error::Error as _;
  use std::time::SystemTime;

  use strict_test_support::ComparisonFailure;
  use strict_test_support::PredicateFailure;
  use strict_test_support::ensure_eq;
  use strict_test_support::ensure_that;

  use super::Error;

  /// Display text of each domain error paired with whether it exposes no lower-level source.
  type RenderedErrors = [(String, bool); 5];

  fn io_source_kind(error: &Error) -> Option<std::io::ErrorKind> {
    error
      .source()
      .and_then(|source| source.downcast_ref::<std::io::Error>())
      .map(std::io::Error::kind)
  }

  #[test]
  fn domain_errors_expose_stable_messages_without_sources() -> std::result::Result<(), ComparisonFailure<RenderedErrors, RenderedErrors>> {
    let observed = [
      Error::ProfilerInitialization,
      Error::InvalidFrequency(0),
      Error::AlreadyRunning,
      Error::NotRunning,
      Error::InvalidFlamegraphOptions("frame_height must be greater than zero".to_owned()),
    ]
    .map(|error| (error.to_string(), error.source().is_none()));

    ensure_eq(
      observed,
      [
        "profiler failed to initialize",
        "invalid profiler frequency 0; expected a positive sampling frequency",
        "profiler is already running",
        "profiler is not running",
        "invalid flamegraph options: frame_height must be greater than zero",
      ]
      .map(|message| (message.to_owned(), true)),
      "domain errors should render their stable messages and expose no lower-level source error",
    )
    .map(drop)
  }

  #[test]
  fn wrapped_errors_preserve_display_and_source_context() -> std::result::Result<(), PredicateFailure<[Error; 4]>> {
    ensure_that(
      [
        Error::from(nix::errno::Errno::EINVAL),
        Error::from(std::io::Error::from(std::io::ErrorKind::NotFound)),
        Error::PerfMapFile(std::io::Error::from(std::io::ErrorKind::PermissionDenied)),
        Error::FlamegraphOutput(std::io::Error::from(std::io::ErrorKind::BrokenPipe)),
      ],
      "wrapped errors should name their operation and preserve the lower-level source context",
      |errors| {
        let [ref signal, ref sample_storage, ref perf_map_file, ref flamegraph_output] = *errors;
        let signal_text = signal.to_string();
        signal_text.contains("failed to update SIGPROF signal handler")
          && signal_text.contains("EINVAL")
          && signal.source().is_some()
          && sample_storage
            .to_string()
            .contains("failed to store collected profiler samples")
          && io_source_kind(sample_storage) == Some(std::io::ErrorKind::NotFound)
          && perf_map_file.to_string().contains("failed to ensure perf map file")
          && io_source_kind(perf_map_file) == Some(std::io::ErrorKind::PermissionDenied)
          && flamegraph_output.to_string().contains("failed to write flamegraph SVG")
          && io_source_kind(flamegraph_output) == Some(std::io::ErrorKind::BrokenPipe)
      },
    )
    .map(drop)
  }

  #[test]
  fn wall_clock_errors_name_the_clock_and_keep_their_chrono_sources() -> std::result::Result<(), PredicateFailure<[Error; 2]>> {
    ensure_that(
      [
        Error::from(chrono::ClockError::from(chrono::DateTimeConversionError::SystemTime {
          sample: SystemTime::UNIX_EPOCH,
        })),
        Error::from(chrono::SystemTimeRangeError {
          instant: chrono::DateTime::<chrono::Utc>::UNIX_EPOCH,
        }),
      ],
      "wall-clock errors should name the clock failure and keep the chrono error as their source",
      |errors| {
        let [ref unreadable, ref unrepresentable] = *errors;
        unreadable.to_string().contains("failed to read the wall clock")
          && unreadable.source().is_some_and(|source| source.is::<chrono::ClockError>())
          && unrepresentable.to_string().contains("not a representable system time")
          && unrepresentable
            .source()
            .is_some_and(|source| source.is::<chrono::SystemTimeRangeError<chrono::Utc>>())
      },
    )
    .map(drop)
  }
}
