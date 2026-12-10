use std::fs::File;
use std::io::BufRead;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;
use std::time::UNIX_EPOCH;

use arc_swap::ArcSwap;
use once_cell::sync::Lazy;

use crate::Error;
use crate::Symbol;

#[derive(Debug)]
pub struct PerfMap {
  ranges: Vec<(usize, usize, String)>,
}

impl PerfMap {
  pub fn new(file: File) -> Option<Self> {
    let reader = std::io::BufReader::new(file);
    let mut ranges = Vec::new();
    for line in reader.lines() {
      let line = line.ok()?;
      // The format of perf map is:
      // <start addr> <len addr> <name>
      // where <start addr> and <len addr> are hexadecimal numbers.
      // where <name> may contain spaces.
      let mut parts = line.split_whitespace();
      let start = usize::from_str_radix(parts.next()?, 16).ok()?;
      let len = usize::from_str_radix(parts.next()?, 16).ok()?;
      let end = start.checked_add(len)?;
      let name = parts.collect::<Vec<_>>().join(" ");
      ranges.push((start, end, name));
    }
    Some(Self {
      ranges,
    })
  }

  pub fn find(&self, addr: usize) -> Option<PerfMapSymbol> {
    for (start, end, name) in &self.ranges {
      if *start <= addr && addr < *end {
        return Some(PerfMapSymbol(name.clone()));
      }
    }
    None
  }
}

#[derive(Debug)]
pub struct PerfMapSymbol(String);

impl From<PerfMapSymbol> for Symbol {
  fn from(symbol: PerfMapSymbol) -> Self {
    Symbol {
      name:     Some(symbol.0.into_bytes()),
      addr:     None,
      filename: None,
      lineno:   None,
    }
  }
}

fn ensure_perf_map_file(path: &Path) -> Result<(), Error> {
  std::fs::OpenOptions::new()
    .create(true)
    .truncate(false)
    .write(true)
    .open(path)
    .map_err(Error::PerfMapFile)?;
  Ok(())
}

static LAST_LOADED_MTIME_SECONDS: AtomicU64 = AtomicU64::new(0);

fn process_perf_map_path() -> PathBuf {
  PathBuf::from("/tmp/").join(format!("perf-{}.map", std::process::id()))
}

fn init_resolver_at(path: &Path, last_loaded_mtime_seconds: &AtomicU64) -> Option<PerfMap> {
  let file = File::open(path).ok()?;
  let modified_time = path.metadata().ok()?.modified().ok()?;
  let modified_seconds = modified_time.duration_since(UNIX_EPOCH).ok()?.as_secs();
  if last_loaded_mtime_seconds.load(Ordering::Relaxed) == modified_seconds {
    return None;
  }

  let perf_map = PerfMap::new(file)?;
  last_loaded_mtime_seconds.store(modified_seconds, Ordering::Relaxed);
  Some(perf_map)
}

fn init_resolver() -> Option<PerfMap> {
  init_resolver_at(&process_perf_map_path(), &LAST_LOADED_MTIME_SECONDS)
}

static RESOLVER: Lazy<ArcSwap<Option<PerfMap>>> = Lazy::new(|| {
  // this makes sure the file exists
  ensure_perf_map_file(&process_perf_map_path()).ok();
  ArcSwap::from(Arc::new(init_resolver()))
});

fn refresh_process_resolver() {
  let perf_map = init_resolver();

  if perf_map.is_none() {
    return;
  }

  RESOLVER.store(Arc::new(perf_map));
}

pub fn get_resolver() -> Arc<Option<PerfMap>> {
  std::thread::spawn(refresh_process_resolver);

  RESOLVER.load().clone()
}

#[cfg(test)]
mod tests {
  use parking_lot::Mutex;
  use strict_test_support::ComparisonFailure;
  use strict_test_support::OptionFailure;
  use strict_test_support::PredicateFailure;
  use strict_test_support::ResultFailure;
  use strict_test_support::ensure_eq;
  use strict_test_support::ensure_ok;
  use strict_test_support::ensure_some;
  use strict_test_support::ensure_that;

  use super::*;

  /// Native fixture and assertion failures of tests that check more than one kind of subject.
  #[derive(Debug, thiserror::Error)]
  enum TestError {
    /// A fixture file operation failed.
    #[error(transparent)]
    Io(#[from] FixtureFailure),
    /// The perf map file could not be ensured.
    #[error(transparent)]
    Ensure(#[from] ResultFailure<Error>),
    /// A well-formed perf map did not load.
    #[error(transparent)]
    Unloaded(#[from] OptionFailure<PerfMap>),
    /// A malformed perf map loaded.
    #[error(transparent)]
    Malformed(#[from] PredicateFailure<[Option<PerfMap>; 4]>),
    /// The optional-file reader classified a read differently.
    #[error(transparent)]
    Reads(#[from] PredicateFailure<[std::io::Result<Option<Vec<u8>>>; 2]>),
    /// The ensured path was not a file or was not empty.
    #[error(transparent)]
    Created(#[from] ComparisonFailure<(bool, String), (bool, String)>),
    /// A perf map file held different contents.
    #[error(transparent)]
    Contents(#[from] ComparisonFailure<String, String>),
    /// Addresses resolved to different symbol names.
    #[error(transparent)]
    Names(#[from] ComparisonFailure<ResolvedNames, ResolvedNames>),
    /// The process resolver was absent or resolved a different name.
    #[error(transparent)]
    Global(#[from] ComparisonFailure<Option<ResolvedNames>, Option<ResolvedNames>>),
    /// A path without a loadable perf map created a resolver or advanced the loaded time.
    #[error(transparent)]
    Ignored(#[from] PredicateFailure<IgnoredPath>),
    /// A loaded map resolved different names or reloaded without changing.
    #[error(transparent)]
    Reloaded(#[from] PredicateFailure<Reload>),
    /// An invalid map loaded, advanced the loaded time, or blocked the corrected map.
    #[error(transparent)]
    Retried(#[from] PredicateFailure<Retry>),
  }

  /// A fixture file operation that failed with its original I/O error.
  type FixtureFailure = ResultFailure<std::io::Error>;
  /// Raw symbol name each requested address resolved to, absent when outside every range.
  type ResolvedNames = Vec<Option<Vec<u8>>>;
  /// The resolver created for a path that holds no loadable perf map, and the last loaded
  /// modification time afterwards.
  type IgnoredPath = (Option<PerfMap>, u64);
  /// Names a freshly loaded map resolved, and the resolver a second load of the unchanged file
  /// created.
  type Reload = (ResolvedNames, Option<PerfMap>);
  /// The resolver created for an invalid map, the last loaded modification time afterwards, and
  /// the resolver created once the map was corrected.
  type Retry = (Option<PerfMap>, u64, Option<PerfMap>);
  /// Raw name, address, filename and line number of a converted symbol.
  type SymbolFields = (Option<Vec<u8>>, Option<*mut std::ffi::c_void>, Option<PathBuf>, Option<u32>);

  static PROCESS_PERF_MAP_LOCK: Mutex<()> = Mutex::new(());

  /// Raw symbol name the perf map resolves for each address, in request order.
  fn resolved_names(perf_map: &PerfMap, addresses: &[usize]) -> ResolvedNames {
    addresses
      .iter()
      .map(|address| perf_map.find(*address).and_then(|symbol| Symbol::from(symbol).name))
      .collect()
  }

  /// Whether a path produced no resolver and left the last loaded modification time at zero.
  fn ignored_without_advancing(ignored: &IgnoredPath) -> bool {
    ignored.0.is_none() && ignored.1 == 0
  }

  struct ProcessPerfMapGuard {
    path: PathBuf,
    original: Option<Vec<u8>>,
    previous_loaded_mtime_seconds: u64,
  }

  impl ProcessPerfMapGuard {
    fn capture() -> std::result::Result<Self, FixtureFailure> {
      let path = process_perf_map_path();
      let original = ensure_ok(
        read_optional_file(&path),
        "process perf-map contents should be readable when present",
      )?;
      let previous_loaded_mtime_seconds = LAST_LOADED_MTIME_SECONDS.load(Ordering::Relaxed);

      Ok(Self {
        path,
        original,
        previous_loaded_mtime_seconds,
      })
    }
  }

  impl Drop for ProcessPerfMapGuard {
    fn drop(&mut self) {
      match &self.original {
        Some(contents) => {
          let _ = std::fs::write(&self.path, contents);
        }
        None => {
          let _ = std::fs::remove_file(&self.path);
        }
      }
      LAST_LOADED_MTIME_SECONDS.store(self.previous_loaded_mtime_seconds, Ordering::Relaxed);
    }
  }

  fn read_optional_file(path: &Path) -> std::io::Result<Option<Vec<u8>>> {
    match std::fs::read(path) {
      Ok(contents) => Ok(Some(contents)),
      Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
      Err(err) => Err(err),
    }
  }

  fn temp_perf_map_file(contents: &str) -> std::result::Result<File, FixtureFailure> {
    let mut file = ensure_ok(tempfile::tempfile(), "temp perf map should be created")?;
    ensure_ok(
      std::io::Write::write_all(&mut file, contents.as_bytes()),
      "perf map contents should be written",
    )?;
    ensure_ok(std::io::Seek::rewind(&mut file), "perf map file should rewind")?;
    Ok(file)
  }

  fn perf_map_from(contents: &str) -> std::result::Result<PerfMap, TestError> {
    let file = temp_perf_map_file(contents)?;
    ensure_some(PerfMap::new(file), "perf map should parse").map_err(TestError::from)
  }

  #[test]
  fn read_optional_file_distinguishes_missing_files_from_other_read_errors() -> std::result::Result<(), TestError> {
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let missing_path = dir.path().join("missing-perf.map");
    let directory_path = dir.path().join("perf-map-directory");
    ensure_ok(std::fs::create_dir(&directory_path), "directory path should be created")?;

    ensure_that(
      [read_optional_file(&missing_path), read_optional_file(&directory_path)],
      "missing perf-map files should be represented as None and non-file read failures preserved as errors",
      |reads| matches!(*reads, [Ok(None), Err(_)]),
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn ensure_perf_map_file_creates_missing_file() -> std::result::Result<(), TestError> {
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let path = dir.path().join("perf-test.map");

    ensure_ok(ensure_perf_map_file(&path), "perf map file should be ensured")?;

    let is_file = path.is_file();
    let contents = ensure_ok(std::fs::read_to_string(path), "perf map file should be readable")?;
    ensure_eq(
      (is_file, contents),
      (true, String::new()),
      "the ensured perf map path should be a new empty file",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn ensure_perf_map_file_preserves_existing_symbols() -> std::result::Result<(), TestError> {
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let path = dir.path().join("perf-test.map");
    let symbols = "7f000000 2a sampled function with spaces\n";
    ensure_ok(std::fs::write(&path, symbols), "symbols should be written")?;

    ensure_ok(ensure_perf_map_file(&path), "perf map file should be ensured")?;

    let contents = ensure_ok(std::fs::read_to_string(path), "perf map file should be readable")?;
    ensure_eq(contents, symbols.to_owned(), "existing perf map symbols should be preserved")
      .map(drop)
      .map_err(TestError::from)
  }

  #[test]
  fn ensure_perf_map_file_rejects_directory() -> std::result::Result<(), PredicateFailure<std::io::Result<std::result::Result<(), Error>>>>
  {
    ensure_that(
      tempfile::tempdir().map(|dir| ensure_perf_map_file(dir.path())),
      "ensuring a perf map at a directory path should report perf-map file failure and preserve an underlying io diagnostic",
      |attempt| {
        attempt.as_ref().is_ok_and(|ensured| {
          ensured.as_ref().is_err_and(|error| {
            error.to_string().contains("failed to ensure perf map file")
              && std::error::Error::source(error).is_some_and(|source| !source.to_string().is_empty())
          })
        })
      },
    )
    .map(drop)
  }

  #[test]
  fn perf_map_parses_symbols_with_spaces_and_open_end_boundaries() -> std::result::Result<(), TestError> {
    let perf_map = perf_map_from("7f000000 2a sampled function with spaces\n")?;
    let symbol_name = b"sampled function with spaces".to_vec();

    ensure_eq(
      resolved_names(&perf_map, &[0x7f000000, 0x7f000029, 0x7effffff, 0x7f00002a]),
      vec![Some(symbol_name.clone()), Some(symbol_name), None, None],
      "the start and last address before the end should resolve to the spaced symbol name, and the address before the start and the end \
       address should be outside the range",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn perf_map_allows_empty_symbol_names() -> std::result::Result<(), TestError> {
    let perf_map = perf_map_from("1000 10\n")?;

    ensure_eq(
      resolved_names(&perf_map, &[0x1000]),
      vec![Some(Vec::new())],
      "empty perf-map names should be preserved as empty symbol names",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn perf_map_uses_first_matching_range_for_overlaps() -> std::result::Result<(), TestError> {
    let perf_map = perf_map_from("1000 20 first\n1010 20 second\n")?;

    ensure_eq(
      resolved_names(&perf_map, &[0x1015]),
      vec![Some(b"first".to_vec())],
      "overlapping ranges should resolve to the first matching perf-map entry",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn perf_map_rejects_malformed_lines() -> std::result::Result<(), TestError> {
    let missing_length = temp_perf_map_file("7f000000\n")?;
    let invalid_start = temp_perf_map_file("not-hex 2a bad symbol\n")?;
    let invalid_length = temp_perf_map_file("7f000000 not-hex bad symbol\n")?;
    let overflowing_range = temp_perf_map_file(&format!("{:x} 1 overflowing symbol\n", usize::MAX))?;

    ensure_that(
      [missing_length, invalid_start, invalid_length, overflowing_range].map(PerfMap::new),
      "a line without a length, with an invalid start, with an invalid length, or with a range that overflows usize should each reject \
       the whole map",
      |maps| maps.iter().all(Option::is_none),
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn perf_map_symbol_converts_to_symbol_name_only() -> std::result::Result<(), ComparisonFailure<SymbolFields, SymbolFields>> {
    let symbol = Symbol::from(PerfMapSymbol("jit symbol".to_owned()));

    ensure_eq(
      (symbol.name, symbol.addr, symbol.filename, symbol.lineno),
      (Some(b"jit symbol".to_vec()), None, None, None),
      "perf-map symbol conversion should move the symbol name into raw bytes and not invent addresses, filenames or line numbers",
    )
    .map(drop)
  }

  #[test]
  fn process_perf_map_path_uses_current_process_id() -> std::result::Result<(), ComparisonFailure<Option<String>, Option<String>>> {
    let path = process_perf_map_path();

    ensure_eq(
      path.file_name().and_then(|filename| filename.to_str()).map(str::to_owned),
      Some(format!("perf-{}.map", std::process::id())),
      "process perf-map path should have a utf8 filename that points at the current process map",
    )
    .map(drop)
  }

  #[test]
  fn resolver_loads_changed_map_and_skips_unchanged_loaded_mtime() -> std::result::Result<(), TestError> {
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let path = dir.path().join("perf-test.map");
    let last_loaded_mtime_seconds = AtomicU64::new(0);
    ensure_ok(
      std::fs::write(&path, b"1000 10 jit compiled symbol\n"),
      "perf map should be written",
    )?;

    let perf_map = ensure_some(init_resolver_at(&path, &last_loaded_mtime_seconds), "changed perf map should load")?;

    let names = resolved_names(&perf_map, &[0x100f, 0x1010]);
    let reloaded = init_resolver_at(&path, &last_loaded_mtime_seconds);

    ensure_that(
      (names, reloaded),
      "loaded resolver should expose mapped addresses and preserve the open end boundary, and an unchanged loaded mtime second should \
       skip the reload",
      |reload| reload.0 == [Some(b"jit compiled symbol".to_vec()), None] && reload.1.is_none(),
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn resolver_ignores_missing_map_file() -> std::result::Result<(), TestError> {
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let path = dir.path().join("missing-perf.map");
    let last_loaded_mtime_seconds = AtomicU64::new(0);

    let resolver = init_resolver_at(&path, &last_loaded_mtime_seconds);

    ensure_that(
      (resolver, last_loaded_mtime_seconds.load(Ordering::Relaxed)),
      "missing perf map file should neither create a resolver nor advance last loaded mtime",
      ignored_without_advancing,
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn resolver_ignores_directory_map_path() -> std::result::Result<(), TestError> {
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let last_loaded_mtime_seconds = AtomicU64::new(0);

    let resolver = init_resolver_at(dir.path(), &last_loaded_mtime_seconds);

    ensure_that(
      (resolver, last_loaded_mtime_seconds.load(Ordering::Relaxed)),
      "directory perf-map paths should neither create a resolver nor advance last loaded mtime",
      ignored_without_advancing,
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn resolver_retries_after_invalid_map_without_advancing_last_loaded_mtime() -> std::result::Result<(), TestError> {
    let dir = ensure_ok(tempfile::tempdir(), "tempdir should be created")?;
    let path = dir.path().join("perf-test.map");
    let last_loaded_mtime_seconds = AtomicU64::new(0);
    ensure_ok(std::fs::write(&path, b"not-hex 10 invalid\n"), "invalid perf map should be written")?;

    let invalid = init_resolver_at(&path, &last_loaded_mtime_seconds);
    let mtime_after_invalid = last_loaded_mtime_seconds.load(Ordering::Relaxed);

    ensure_ok(
      std::fs::write(&path, b"1000 10 corrected symbol\n"),
      "corrected perf map should be written",
    )?;
    let corrected = init_resolver_at(&path, &last_loaded_mtime_seconds);

    ensure_that(
      (invalid, mtime_after_invalid, corrected),
      "an invalid perf map should neither create a resolver nor advance last loaded mtime, and the corrected map should then load and \
       resolve its start address to the corrected symbol",
      |retry| {
        retry.0.is_none()
          && retry.1 == 0
          && retry
            .2
            .as_ref()
            .is_some_and(|perf_map| resolved_names(perf_map, &[0x1000]) == [Some(b"corrected symbol".to_vec())])
      },
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn global_perf_map_resolver_exposes_requested_address() -> std::result::Result<(), TestError> {
    let _guard = PROCESS_PERF_MAP_LOCK.lock();
    let process_map = ProcessPerfMapGuard::capture()?;
    ensure_ok(
      std::fs::write(&process_map.path, b"1000 10 global resolver symbol\n"),
      "process perf-map should be written",
    )?;
    LAST_LOADED_MTIME_SECONDS.store(0, Ordering::Relaxed);

    refresh_process_resolver();
    let resolver = get_resolver();

    ensure_eq(
      resolver.as_ref().as_ref().map(|perf_map| resolved_names(perf_map, &[0x1000])),
      Some(vec![Some(b"global resolver symbol".to_vec())]),
      "global perf-map resolver should load the process map and expose the requested address",
    )
    .map(drop)
    .map_err(TestError::from)
  }
}
