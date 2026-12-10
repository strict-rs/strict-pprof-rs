// Copyright 2019 TiKV Project Authors. Licensed under Apache-2.0.

use std::error::Error;

use pprof::Report;

use crate::prime;

pub type ExampleResult<T> = Result<T, Box<dyn Error>>;

#[cfg(feature = "flamegraph")]
pub fn run_flamegraph_profile() -> ExampleResult<()> {
  let (prime_count, report) = collect_partitioned_report()?;
  log_prime_count(prime_count);
  write_flamegraph(&report)?;
  log_report(&report);
  Ok(())
}

#[cfg(feature = "prost-codec")]
pub fn run_prost_profile() -> ExampleResult<()> {
  let (prime_count, report) = collect_partitioned_report()?;
  log_prime_count(prime_count);

  write_encoded_profile(&report)?;

  log_report(&report);
  Ok(())
}

#[cfg(feature = "protobuf-codec")]
pub fn run_protobuf_profile() -> ExampleResult<()> {
  let (prime_count, report) = collect_partitioned_report()?;
  log_prime_count(prime_count);

  write_encoded_profile(&report)?;

  log_report(&report);
  Ok(())
}

pub fn collect_partitioned_report() -> ExampleResult<(usize, Report)> {
  let prime_numbers = prime::prepare_prime_numbers();
  let guard = pprof::ProfilerGuard::new(100)?;
  let prime_count = prime::count_partitioned_primes(5_000_000, &prime_numbers);
  let report = guard.report().build()?;
  Ok((prime_count, report))
}

#[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
fn write_encoded_profile(report: &Report) -> ExampleResult<()> {
  let profile = report.pprof()?;
  let content = pprof::protos::encode_profile(&profile)?;
  write_profile_bytes(&content)
}

#[cfg(any(feature = "prost-codec", feature = "protobuf-codec"))]
pub fn write_profile_bytes(content: &[u8]) -> ExampleResult<()> {
  let mut file = std::fs::File::create("profile.pb")?;
  std::io::Write::write_all(&mut file, content)?;
  Ok(())
}

#[cfg(feature = "flamegraph")]
pub fn write_flamegraph(report: &Report) -> ExampleResult<()> {
  let file = std::fs::File::create("flamegraph.svg")?;
  report.flamegraph(file)?;
  Ok(())
}

pub fn log_prime_count(prime_count: usize) {
  log::info!("Prime numbers: {prime_count}");
}

pub fn log_report(report: &Report) {
  log::info!("report: {report:?}");
}

#[cfg(all(test, any(feature = "prost-codec", feature = "protobuf-codec")))]
mod tests {
  use parking_lot::Mutex;
  use strict_test_support::PredicateFailure;
  use strict_test_support::ResultFailure;
  use strict_test_support::ensure_ok;
  use strict_test_support::ensure_that;

  use super::*;

  /// Native fixture and assertion failures of the profile-output helper tests.
  #[derive(Debug, thiserror::Error)]
  enum TestError {
    /// A fixture directory or file operation failed.
    #[error(transparent)]
    Io(#[from] FixtureFailure),
    /// The profile-output helper returned a different outcome.
    #[error(transparent)]
    Written(#[from] PredicateFailure<ExampleResult<()>>),
    /// The profile-output helper failed or left different bytes in the profile output.
    #[error(transparent)]
    Output(#[from] PredicateFailure<(ExampleResult<()>, std::io::Result<Vec<u8>>)>),
  }

  /// A fixture directory or file operation that failed with its original I/O error.
  type FixtureFailure = ResultFailure<std::io::Error>;

  static CURRENT_DIR_LOCK: Mutex<()> = Mutex::new(());

  struct CurrentDirGuard {
    previous: std::path::PathBuf,
  }

  impl CurrentDirGuard {
    fn enter(path: &std::path::Path) -> std::result::Result<Self, FixtureFailure> {
      let previous = ensure_ok(std::env::current_dir(), "current directory should be readable")?;
      ensure_ok(std::env::set_current_dir(path), "test current directory should be entered")?;
      Ok(Self {
        previous,
      })
    }
  }

  impl Drop for CurrentDirGuard {
    fn drop(&mut self) {
      let _ = std::env::set_current_dir(&self.previous);
    }
  }

  #[test]
  fn write_profile_bytes_writes_profile_pb_in_current_directory() -> std::result::Result<(), TestError> {
    let _guard = CURRENT_DIR_LOCK.lock();
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let _current_dir = CurrentDirGuard::enter(dir.path())?;

    let written = write_profile_bytes(b"profile-bytes");
    let profile = std::fs::read("profile.pb");

    ensure_that(
      (written, profile),
      "profile bytes helper should write its content to profile.pb without error",
      |observed| observed.0.is_ok() && matches!(observed.1, Ok(ref bytes) if bytes == b"profile-bytes"),
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn write_profile_bytes_reports_error_when_profile_path_is_directory() -> std::result::Result<(), TestError> {
    let _guard = CURRENT_DIR_LOCK.lock();
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let _current_dir = CurrentDirGuard::enter(dir.path())?;
    ensure_ok(std::fs::create_dir("profile.pb"), "directory should occupy profile output path")?;

    ensure_that(
      write_profile_bytes(b"profile-bytes"),
      "profile bytes helper should report an error when profile.pb cannot be created as a file",
      Result::is_err,
    )
    .map(drop)
    .map_err(TestError::from)
  }
}
