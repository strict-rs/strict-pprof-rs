// Copyright 2019 TiKV Project Authors. Licensed under Apache-2.0.

use std::os::raw::c_int;
use std::ptr::null_mut;
use std::time::Duration;
use std::time::Instant;
use std::time::SystemTime;

use crate::frames::current_system_time;

#[repr(C)]
#[derive(Clone)]
struct Timeval {
  pub tv_sec:  i64,
  pub tv_usec: i64,
}

#[repr(C)]
#[derive(Clone)]
struct Itimerval {
  pub it_interval: Timeval,
  pub it_value:    Timeval,
}

unsafe extern "C" {
  fn setitimer(which: c_int, new_value: *mut Itimerval, old_value: *mut Itimerval) -> c_int;
}

const ITIMER_PROF: c_int = 2;

/// Wall-clock and monotonic readings taken together when sampling starts.
///
/// The wall clock is read once, where a failure can be returned to the caller. Every later time
/// is derived from the monotonic reading, so code running in the signal handler never performs a
/// fallible wall-clock read.
#[derive(Clone, Copy, Debug)]
pub struct SamplingStart {
  /// Wall-clock time at which sampling started.
  pub wall:      SystemTime,
  /// Monotonic reading paired with `wall`.
  pub monotonic: Instant,
}

impl SamplingStart {
  /// Read the wall clock and pair it with a monotonic reading.
  ///
  /// # Errors
  ///
  /// Returns the wall-clock failure reported by [`current_system_time`].
  pub(crate) fn now() -> crate::Result<Self> {
    Ok(Self {
      wall:      current_system_time()?,
      monotonic: Instant::now(),
    })
  }

  /// Wall-clock time of a sample taken now, derived from the monotonic time elapsed since the
  /// start. Returns `None` when the sum is not a representable system time.
  ///
  /// This function has to be AS-safe.
  pub(crate) fn sample_timestamp(&self) -> Option<SystemTime> {
    self.wall.checked_add(self.monotonic.elapsed())
  }
}

pub struct Timer {
  pub frequency: c_int,
  pub start:     SamplingStart,
}

impl Timer {
  pub fn new(frequency: c_int, start: SamplingStart) -> Timer {
    let interval = 1e6 as i64 / i64::from(frequency);
    let it_interval = Timeval {
      tv_sec:  interval / 1e6 as i64,
      tv_usec: interval % 1e6 as i64,
    };
    let it_value = it_interval.clone();

    unsafe {
      setitimer(
        ITIMER_PROF,
        &mut Itimerval {
          it_interval,
          it_value,
        },
        null_mut(),
      )
    };

    Timer {
      frequency,
      start,
    }
  }

  /// Returns a `ReportTiming` struct having this timer's frequency and start
  /// time; and the time elapsed since its creation as duration.
  pub fn timing(&self) -> ReportTiming {
    ReportTiming {
      frequency:  self.frequency,
      start_time: self.start.wall,
      duration:   self.start.monotonic.elapsed(),
    }
  }
}

impl Drop for Timer {
  fn drop(&mut self) {
    let it_interval = Timeval {
      tv_sec: 0, tv_usec: 0
    };
    let it_value = it_interval.clone();
    unsafe {
      setitimer(
        ITIMER_PROF,
        &mut Itimerval {
          it_interval,
          it_value,
        },
        null_mut(),
      )
    };
  }
}

/// Timing metadata for a collected report.
#[derive(Clone)]
pub struct ReportTiming {
  /// Frequency at which samples were collected.
  pub frequency:  i32,
  /// Collection start time.
  pub start_time: SystemTime,
  /// Collection duration.
  pub duration:   Duration,
}

impl Default for ReportTiming {
  fn default() -> Self {
    Self {
      frequency:  1,
      start_time: SystemTime::UNIX_EPOCH,
      duration:   Default::default(),
    }
  }
}

#[cfg(test)]
mod tests {
  use strict_test_support::ComparisonFailure;
  use strict_test_support::PredicateFailure;
  use strict_test_support::ensure_eq;
  use strict_test_support::ensure_that;

  use super::*;

  /// Frequency, start time and duration of one report timing.
  type TimingFields = (i32, SystemTime, Duration);
  /// Sampled start, the timing a timer reported from it, and the monotonic time elapsed afterwards.
  type TimerObservation = crate::Result<(SamplingStart, TimingFields, Duration)>;
  /// Sampled start with the two sample times derived from it, in derivation order.
  type DerivedSamples = crate::Result<(SamplingStart, [Option<SystemTime>; 2])>;
  /// A start in the last representable whole second, begun two seconds ago, with its derived sample
  /// time; absent when the host cannot build that fixture.
  type LateStartObservation = Option<(SamplingStart, Option<SystemTime>)>;

  #[test]
  fn report_timing_default_is_epoch_with_unit_frequency() -> std::result::Result<(), ComparisonFailure<TimingFields, TimingFields>> {
    let timing = ReportTiming::default();

    ensure_eq(
      (timing.frequency, timing.start_time, timing.duration),
      (1, SystemTime::UNIX_EPOCH, Duration::default()),
      "default report timing should be the epoch with unit frequency and zero duration",
    )
    .map(drop)
  }

  #[test]
  fn timer_records_frequency_start_time_and_elapsed_duration() -> std::result::Result<(), PredicateFailure<TimerObservation>> {
    let observed = SamplingStart::now().map(|start| {
      let timer = Timer::new(1, start);
      let timing = timer.timing();
      (
        start,
        (timing.frequency, timing.start_time, timing.duration),
        timer.start.monotonic.elapsed(),
      )
    });

    ensure_that(
      observed,
      "timer timing should preserve its frequency and sampled start, start after the unix epoch, and not exceed the elapsed time",
      |outcome| {
        outcome.as_ref().is_ok_and(|observation| {
          let start = observation.0;
          let timing = observation.1;
          timing.0 == 1 && timing.1 == start.wall && start.wall.duration_since(SystemTime::UNIX_EPOCH).is_ok() && timing.2 <= observation.2
        })
      },
    )
    .map(drop)
  }

  #[test]
  fn sampling_start_derives_sample_times_from_monotonic_elapsed() -> std::result::Result<(), PredicateFailure<DerivedSamples>> {
    let observed = SamplingStart::now().map(|start| (start, [start.sample_timestamp(), start.sample_timestamp()]));

    ensure_that(
      observed,
      "derived sample times should start at the sampled wall clock and never move backward",
      |outcome| {
        outcome
          .as_ref()
          .is_ok_and(|observation| matches!(observation.1, [Some(first), Some(second)] if observation.0.wall <= first && first <= second))
      },
    )
    .map(drop)
  }

  #[test]
  fn sampling_start_reports_an_unrepresentable_sample_time_as_absent() -> std::result::Result<(), PredicateFailure<LateStartObservation>> {
    let last_whole_second = u64::try_from(i64::MAX).ok().map(Duration::from_secs);
    let observed = last_whole_second
      .and_then(|offset| SystemTime::UNIX_EPOCH.checked_add(offset))
      .zip(Instant::now().checked_sub(Duration::from_secs(2)))
      .map(|(wall, monotonic)| {
        let start = SamplingStart {
          wall,
          monotonic,
        };
        (start, start.sample_timestamp())
      });

    ensure_that(
      observed,
      "a derived sum past the host's system-time range should yield no sample time",
      |observation| matches!(*observation, Some((_, None))),
    )
    .map(drop)
  }
}
