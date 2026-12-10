// Copyright 2019 TiKV Project Authors. Licensed under Apache-2.0.

use std::borrow::Cow;
use std::fmt::Debug;
use std::fmt::Display;
use std::fmt::Formatter;
use std::fmt::{
  self,
};
use std::hash::Hash;
use std::hash::Hasher;
use std::os::raw::c_void;
use std::path::PathBuf;
use std::time::SystemTime;

use smallvec::SmallVec;
use symbolic_demangle::demangle;

use crate::MAX_DEPTH;
use crate::MAX_THREAD_NAME;
use crate::backtrace::Frame;
use crate::backtrace::Trace;
use crate::backtrace::TraceImpl;
use crate::backtrace::frame_ip;
use crate::backtrace::frame_symbol_address;

/// Sample the wall clock once as a host system time.
///
/// # Errors
///
/// Returns [`crate::Error::WallClock`] when the clock cannot be read or its sample does not fit
/// the calendar, and [`crate::Error::WallClockRange`] when the host cannot represent the sampled
/// instant.
pub(crate) fn current_system_time() -> crate::Result<SystemTime> {
  let sampled = chrono::Utc::try_now()?;
  Ok(SystemTime::try_from(sampled)?)
}

fn copy_thread_name(thread_name_bytes: &[u8]) -> ([u8; MAX_THREAD_NAME], usize) {
  let mut thread_name = [0; MAX_THREAD_NAME];
  let thread_name_length = std::cmp::min(thread_name_bytes.len(), MAX_THREAD_NAME);
  for (destination, source) in thread_name.iter_mut().zip(thread_name_bytes.iter()).take(thread_name_length) {
    *destination = *source;
  }
  (thread_name, thread_name_length)
}

#[cfg(feature = "perfmaps")]
fn resolve_in_perfmap(ip: usize) -> Option<Symbol> {
  use crate::perfmap::get_resolver;

  get_resolver()
    .as_ref()
    .as_ref()
    .and_then(|perf_map_resolver| perf_map_resolver.find(ip))
    .map(Symbol::from)
}

#[cfg(not(feature = "perfmaps"))]
fn resolve_in_perfmap(_ip: usize) -> Option<Symbol> {
  None
}

fn collect_symbols_for_frame<T>(frame: &T) -> Vec<Symbol>
where
  T: Frame,
{
  collect_symbols_for_frame_with_resolver(frame, resolve_in_perfmap)
}

fn collect_symbols_for_frame_with_resolver<T, F>(frame: &T, resolve_symbol_in_perfmap: F) -> Vec<Symbol>
where
  T: Frame,
  F: FnOnce(usize) -> Option<Symbol>,
{
  if let Some(perfmap_symbol) = resolve_symbol_in_perfmap(frame_ip(frame)) {
    return vec![perfmap_symbol];
  }

  let mut symbols = Vec::new();
  frame.resolve_symbol(|symbol| {
    symbols.push(Symbol::from(symbol));
  });
  symbols
}

fn symbols_include_signal_handler(symbols: &[Symbol]) -> bool {
  symbols.iter().any(|symbol| is_signal_handler_symbol_name(&symbol.name()))
}

fn is_signal_handler_symbol_name(symbol_name: &str) -> bool {
  ["perf_signal_handler", "_perf_signal_handler"].contains(&symbol_name) || symbol_name.ends_with("::perf_signal_handler")
}

fn resolved_symbol_frames_from_trace_frames<'a, I, T>(trace_frames: I) -> Vec<Vec<Symbol>>
where
  I: IntoIterator<Item = &'a T>,
  T: Frame + 'a,
{
  let mut symbol_frames = Vec::new();
  let mut frame_iter = trace_frames.into_iter();

  while let Some(frame) = frame_iter.next() {
    let symbols = collect_symbols_for_frame(frame);

    if symbols_include_signal_handler(&symbols) {
      // ignore frame itself and its next one
      frame_iter.next();
      continue;
    }

    if !symbols.is_empty() {
      symbol_frames.push(symbols);
    }
  }

  symbol_frames
}

#[derive(Clone, Copy, Eq, Hash, PartialEq)]
enum FrameIdentity {
  SymbolAddress(*mut c_void),
  InstructionPointer(usize),
}

fn frame_identity<T>(frame: &T) -> FrameIdentity
where
  T: Frame,
{
  let symbol_address = frame_symbol_address(frame);
  if symbol_address.is_null() {
    FrameIdentity::InstructionPointer(frame_ip(frame))
  } else {
    FrameIdentity::SymbolAddress(symbol_address)
  }
}

fn frame_identities_match<T>(first_frames: &[T], second_frames: &[T]) -> bool
where
  T: Frame,
{
  if first_frames.len() != second_frames.len() {
    return false;
  }

  Iterator::zip(first_frames.iter(), second_frames.iter())
    .all(|(first_frame, second_frame)| frame_identity(first_frame) == frame_identity(second_frame))
}

fn hash_frame_identities<T, H>(frames: &[T], state: &mut H)
where
  T: Frame,
  H: Hasher,
{
  frames.iter().for_each(|frame| frame_identity(frame).hash(state));
}

#[derive(Clone)]
pub struct UnresolvedFrames {
  pub frames:             SmallVec<[<TraceImpl as Trace>::Frame; MAX_DEPTH]>,
  pub thread_name:        [u8; MAX_THREAD_NAME],
  pub thread_name_length: usize,
  pub thread_id:          u64,
  /// Wall-clock time of the sample, absent for a placeholder entry or when the sampling start
  /// plus the elapsed monotonic time is not a representable system time.
  pub sample_timestamp:   Option<SystemTime>,
}

impl Default for UnresolvedFrames {
  fn default() -> Self {
    let frames = SmallVec::with_capacity(MAX_DEPTH);
    Self {
      frames,
      thread_name: [0; MAX_THREAD_NAME],
      thread_name_length: 0,
      thread_id: 0,
      sample_timestamp: None,
    }
  }
}

impl Debug for UnresolvedFrames {
  fn fmt(&self, f: &mut Formatter) -> std::fmt::Result {
    self.frames.fmt(f)
  }
}

impl UnresolvedFrames {
  pub fn new(
    frames: SmallVec<[<TraceImpl as Trace>::Frame; MAX_DEPTH]>,
    tn: &[u8],
    thread_id: u64,
    sample_timestamp: Option<SystemTime>,
  ) -> Self {
    let (thread_name, thread_name_length) = copy_thread_name(tn);

    Self {
      frames,
      thread_name,
      thread_name_length,
      thread_id,
      sample_timestamp,
    }
  }
}

impl PartialEq for UnresolvedFrames {
  fn eq(&self, other: &Self) -> bool {
    self.thread_id == other.thread_id && frame_identities_match(&self.frames, &other.frames)
  }
}

impl Eq for UnresolvedFrames {}

impl Hash for UnresolvedFrames {
  fn hash<H: Hasher>(&self, state: &mut H) {
    hash_frame_identities(&self.frames, state);
    self.thread_id.hash(state);
  }
}

/// Symbol is a representation of a function symbol. It contains name and addr of it. If built with
/// debug message, it can also provide line number and filename. The name in it is not demangled.
#[derive(Debug, Clone)]
pub struct Symbol {
  /// This name is raw name of a symbol (which hasn't been demangled).
  pub name: Option<Vec<u8>>,

  /// The address of the function. It is not 100% trustworthy.
  pub addr: Option<*mut c_void>,

  /// Line number of this symbol. If compiled with debug message, you can get it.
  pub lineno: Option<u32>,

  /// Filename of this symbol. If compiled with debug message, you can get it.
  pub filename: Option<PathBuf>,
}

impl Symbol {
  pub fn raw_name(&self) -> &[u8] {
    self.name.as_deref().unwrap_or(b"Unknown")
  }

  pub fn name(&self) -> String {
    demangle(&String::from_utf8_lossy(self.raw_name())).into_owned()
  }

  pub fn sys_name(&self) -> Cow<'_, str> {
    String::from_utf8_lossy(self.raw_name())
  }

  pub fn filename(&self) -> Cow<'_, str> {
    self
      .filename
      .as_ref()
      .map(|name| name.as_os_str().to_string_lossy())
      .unwrap_or_else(|| Cow::Borrowed("Unknown"))
  }

  pub fn lineno(&self) -> u32 {
    self.lineno.unwrap_or(0)
  }
}

unsafe impl Send for Symbol {}

impl<T> From<&T> for Symbol
where
  T: crate::backtrace::Symbol,
{
  fn from(symbol: &T) -> Self {
    Symbol {
      name:     symbol.name(),
      addr:     symbol.addr(),
      lineno:   symbol.lineno(),
      filename: symbol.filename(),
    }
  }
}

impl Display for Symbol {
  fn fmt(&self, f: &mut Formatter) -> fmt::Result {
    f.write_str(&self.name())
  }
}

impl PartialEq for Symbol {
  fn eq(&self, other: &Self) -> bool {
    self.raw_name() == other.raw_name()
  }
}

impl Hash for Symbol {
  fn hash<H: Hasher>(&self, state: &mut H) {
    self.raw_name().hash(state)
  }
}

/// A representation of a backtrace. `thread_name` and `thread_id` was got from `pthread_getname_np`
/// and `pthread_self`. frames is a vector of symbols.
#[derive(Clone, PartialEq, Hash)]
pub struct Frames {
  pub frames:           Vec<Vec<Symbol>>,
  pub thread_name:      String,
  pub thread_id:        u64,
  /// Wall-clock time of the sample, absent when the profiler could not represent it.
  pub sample_timestamp: Option<SystemTime>,
}

impl Frames {
  /// Returns a thread identifier (name or ID) as a string.
  pub fn thread_name_or_id(&self) -> String {
    if !self.thread_name.is_empty() {
      self.thread_name.clone()
    } else {
      format!("{:?}", self.thread_id)
    }
  }
}

impl From<UnresolvedFrames> for Frames {
  fn from(frames: UnresolvedFrames) -> Self {
    let symbol_frames = resolved_symbol_frames_from_trace_frames(frames.frames.iter());

    Self {
      frames:           symbol_frames,
      thread_name:      String::from_utf8_lossy(&frames.thread_name[0..frames.thread_name_length]).into_owned(),
      thread_id:        frames.thread_id,
      sample_timestamp: frames.sample_timestamp,
    }
  }
}

impl Eq for Frames {}

impl Debug for Frames {
  fn fmt(&self, f: &mut Formatter) -> std::fmt::Result {
    for frame in self.frames.iter() {
      write!(f, "FRAME: ")?;
      for symbol in frame.iter() {
        write!(f, "{} -> ", symbol)?;
      }
    }
    write!(f, "THREAD: ")?;
    if !self.thread_name.is_empty() {
      write!(f, "{}", self.thread_name)
    } else {
      write!(f, "ThreadId({})", self.thread_id)
    }
  }
}

#[cfg(test)]
mod tests {
  use std::collections::hash_map::DefaultHasher;
  use std::hash::Hash;
  use std::hash::Hasher;
  use std::path::PathBuf;

  use strict_test_support::ComparisonFailure;
  use strict_test_support::PredicateFailure;
  use strict_test_support::ensure_eq;
  #[cfg(any(pprof_framehop_backend, pprof_frame_pointer_backend))]
  use strict_test_support::ensure_ne;
  use strict_test_support::ensure_that;

  use super::*;

  /// Two symbols with one raw name and a third with another, then the hashes of the first two.
  type SymbolIdentities = ([Symbol; 3], [u64; 2]);
  /// Two rendered texts that were expected to be equal.
  type TextMismatch = ComparisonFailure<String, String>;
  /// Two unresolved stacks that violated the expected equality relation.
  type StackMismatch = ComparisonFailure<UnresolvedFrames, UnresolvedFrames>;
  /// Frame count, thread-name length, thread id and sample time of a placeholder entry.
  type PlaceholderFields = (usize, usize, u64, Option<SystemTime>);
  /// Thread-name length, copied thread-name bytes, thread id and sample time of a stored sample.
  type StoredIdentity = (usize, Option<Vec<u8>>, u64, Option<SystemTime>);
  /// Symbol-frame count, decoded thread name, thread id and sample time of resolved frames.
  type ResolvedMetadata = (usize, String, u64, Option<SystemTime>);
  /// Raw name, display name, system name, filename and line of a symbol without debug metadata,
  /// followed by the filename and line of a symbol that has them.
  type SymbolFallbacks = (Vec<u8>, String, String, String, u32, String, u32);
  /// Display name, line and filename of each collected symbol.
  type CollectedSymbols = Vec<(String, u32, String)>;
  /// Instruction pointer the resolver received and the display name of each collected symbol.
  type ResolverObservation = (Option<usize>, Vec<String>);
  /// Raw name, address, line and filename copied into a symbol.
  type SymbolFields = (Option<Vec<u8>>, Option<*mut c_void>, Option<u32>, Option<PathBuf>);

  fn plain_symbol(name: Option<&[u8]>) -> Symbol {
    Symbol {
      name:     name.map(<[u8]>::to_vec),
      addr:     None,
      lineno:   None,
      filename: None,
    }
  }

  /// Display names of every symbol in every resolved frame, in stack order.
  fn symbol_names(symbol_frames: &[Vec<Symbol>]) -> Vec<Vec<String>> {
    symbol_frames
      .iter()
      .map(|symbols| symbols.iter().map(Symbol::name).collect())
      .collect()
  }

  #[test]
  fn unresolved_frames_default_starts_empty_without_a_timestamp()
  -> std::result::Result<(), ComparisonFailure<PlaceholderFields, PlaceholderFields>> {
    let frames = UnresolvedFrames::default();

    ensure_eq(
      (
        frames.frames.len(),
        frames.thread_name_length,
        frames.thread_id,
        frames.sample_timestamp,
      ),
      (0, 0, 0, None),
      "default unresolved frames should hold no frames, an empty thread name, thread id zero and no sample time",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_new_stores_thread_identity_and_timestamp()
  -> std::result::Result<(), ComparisonFailure<StoredIdentity, StoredIdentity>> {
    let timestamp = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(7);
    let frames = UnresolvedFrames::new(SmallVec::new(), b"sample-thread", 42, Some(timestamp));

    ensure_eq(
      (
        frames.thread_name_length,
        frames.thread_name.get(..frames.thread_name_length).map(<[u8]>::to_vec),
        frames.thread_id,
        frames.sample_timestamp,
      ),
      (13, Some(b"sample-thread".to_vec()), 42, Some(timestamp)),
      "thread name length, copied thread name, thread id and sample timestamp should be stored",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_new_preserves_empty_and_exact_width_thread_names()
  -> std::result::Result<(), ComparisonFailure<[String; 3], [String; 3]>> {
    let empty = Frames::from(UnresolvedFrames::new(SmallVec::new(), b"", 1, None));
    let exact_thread_name = [b'a'; MAX_THREAD_NAME];
    let exact = Frames::from(UnresolvedFrames::new(SmallVec::new(), &exact_thread_name, 2, None));

    ensure_eq(
      [empty.thread_name_or_id(), empty.thread_name, exact.thread_name],
      ["1".to_owned(), String::new(), "a".repeat(MAX_THREAD_NAME)],
      "an empty thread name should expose the thread id as identity and stay empty, and an exact-width name should be preserved without \
       truncation",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_new_truncates_long_thread_names() -> std::result::Result<(), TextMismatch> {
    let frames = UnresolvedFrames::new(SmallVec::new(), b"worker-name-that-is-too-long", 42, None);
    let resolved = Frames::from(frames);

    ensure_eq(
      resolved.thread_name,
      "worker-name-that".to_owned(),
      "long thread names should be truncated to the fixed profiler buffer",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_decode_thread_names_lossily() -> std::result::Result<(), TextMismatch> {
    let frames = UnresolvedFrames::new(SmallVec::new(), b"worker-\xff", 42, None);
    let resolved = Frames::from(frames);

    ensure_eq(
      resolved.thread_name,
      "worker-\u{fffd}".to_owned(),
      "non-utf8 thread names should decode lossily instead of failing report construction",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_equality_uses_thread_id_not_thread_name() -> std::result::Result<(), PredicateFailure<[UnresolvedFrames; 3]>> {
    let renamed_thread = UnresolvedFrames::new(SmallVec::new(), b"worker-renamed", 1, None);
    let same_thread = UnresolvedFrames::new(SmallVec::new(), b"worker-original", 1, None);
    let different_thread = UnresolvedFrames::new(SmallVec::new(), b"worker-renamed", 2, None);

    ensure_that(
      [renamed_thread, same_thread, different_thread],
      "unresolved frame identity should use thread id rather than mutable thread names, and keep samples from different threads distinct",
      |stacks| matches!(*stacks, [ref renamed, ref same, ref different] if renamed == same && renamed != different),
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_equality_ignores_the_sample_timestamp() -> std::result::Result<(), StackMismatch> {
    let untimed = UnresolvedFrames::new(SmallVec::new(), b"worker", 1, None);
    let timed = UnresolvedFrames::new(SmallVec::new(), b"worker", 1, Some(SystemTime::UNIX_EPOCH));

    ensure_eq(
      untimed,
      timed,
      "samples of one stack should aggregate whether or not their sample time was representable",
    )
    .map(drop)
  }

  #[cfg(any(pprof_framehop_backend, pprof_frame_pointer_backend))]
  #[test]
  fn unresolved_frames_equality_distinguishes_frame_addresses_for_same_thread() -> std::result::Result<(), StackMismatch> {
    let first_stack = UnresolvedFrames::new(
      SmallVec::from_vec(vec![crate::backtrace::BacktraceFrame {
        ip: 0x1000
      }]),
      b"worker",
      1,
      None,
    );
    let different_stack = UnresolvedFrames::new(
      SmallVec::from_vec(vec![crate::backtrace::BacktraceFrame {
        ip: 0x2000
      }]),
      b"worker",
      1,
      None,
    );

    ensure_ne(
      first_stack,
      different_stack,
      "unresolved frame equality should distinguish different sampled instruction addresses in the same thread",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_identity_uses_frame_symbol_addresses_and_frame_count()
  -> std::result::Result<(), ComparisonFailure<[bool; 3], [bool; 3]>> {
    let first_frame = test_frame(0x1000, vec![test_symbol(b"first")]);
    let same_symbol_address = test_frame(0x1000, vec![test_symbol(b"renamed")]);
    let different_symbol_address = test_frame(0x2000, vec![test_symbol(b"first")]);
    let matches_renamed = frame_identities_match(std::slice::from_ref(&first_frame), std::slice::from_ref(&same_symbol_address));
    let matches_other_address = frame_identities_match(std::slice::from_ref(&first_frame), std::slice::from_ref(&different_symbol_address));
    let longer_stack = [same_symbol_address, test_frame(0x1000, vec![test_symbol(b"also-renamed")])];
    let matches_longer_stack = frame_identities_match(std::slice::from_ref(&first_frame), &longer_stack);

    ensure_eq(
      [matches_renamed, matches_other_address, matches_longer_stack],
      [true, false, false],
      "frame identity should use symbol addresses rather than debug names, and distinguish both different symbol addresses and different \
       stack depths",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_identity_falls_back_to_instruction_pointer_when_symbol_address_is_null()
  -> std::result::Result<(), ComparisonFailure<[bool; 2], [bool; 2]>> {
    let first_frame = NullSymbolAddressFrame {
      ip: 0x1000
    };
    let same_instruction_pointer = NullSymbolAddressFrame {
      ip: 0x1000
    };
    let different_instruction_pointer = NullSymbolAddressFrame {
      ip: 0x2000
    };

    ensure_eq(
      [
        frame_identities_match(std::slice::from_ref(&first_frame), std::slice::from_ref(&same_instruction_pointer)),
        frame_identities_match(
          std::slice::from_ref(&first_frame),
          std::slice::from_ref(&different_instruction_pointer),
        ),
      ],
      [true, false],
      "null symbol addresses should fall back to matching instruction pointers without collapsing distinct ones",
    )
    .map(drop)
  }

  #[test]
  fn unresolved_frames_hash_matches_frame_identity() -> std::result::Result<(), ComparisonFailure<(bool, u64), (bool, u64)>> {
    let first = [test_frame(0x1000, vec![test_symbol(b"first")])];
    let equivalent = [test_frame(0x1000, vec![test_symbol(b"renamed")])];
    let mut first_hash = DefaultHasher::new();
    let mut equivalent_hash = DefaultHasher::new();

    hash_frame_identities(&first, &mut first_hash);
    hash_frame_identities(&equivalent, &mut equivalent_hash);

    ensure_eq(
      (frame_identities_match(&first, &equivalent), first_hash.finish()),
      (true, equivalent_hash.finish()),
      "frames with equal identities should hash equally",
    )
    .map(drop)
  }

  #[test]
  fn frames_from_empty_unresolved_frames_preserves_thread_metadata()
  -> std::result::Result<(), ComparisonFailure<ResolvedMetadata, ResolvedMetadata>> {
    let timestamp = SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(9);
    let frames = Frames::from(UnresolvedFrames::new(SmallVec::new(), b"worker", 11, Some(timestamp)));

    ensure_eq(
      (frames.frames.len(), frames.thread_name, frames.thread_id, frames.sample_timestamp),
      (0, "worker".to_owned(), 11, Some(timestamp)),
      "empty unresolved frames should produce no symbol frames and preserve the decoded thread name, thread id and sample timestamp",
    )
    .map(drop)
  }

  #[test]
  fn symbol_fallbacks_are_stable_for_unknown_debug_metadata() -> std::result::Result<(), ComparisonFailure<SymbolFallbacks, SymbolFallbacks>>
  {
    let unknown = plain_symbol(None);
    let with_file = Symbol {
      filename: Some("src/lib.rs".into()),
      lineno: Some(42),
      ..plain_symbol(Some(b"sampled_function"))
    };

    ensure_eq(
      (
        unknown.raw_name().to_vec(),
        unknown.name(),
        unknown.sys_name().into_owned(),
        unknown.filename().into_owned(),
        unknown.lineno(),
        with_file.filename().into_owned(),
        with_file.lineno(),
      ),
      (
        b"Unknown".to_vec(),
        "Unknown".to_owned(),
        "Unknown".to_owned(),
        "Unknown".to_owned(),
        0,
        "src/lib.rs".to_owned(),
        42,
      ),
      "missing symbol metadata should fall back to Unknown and line zero, and present metadata should be returned",
    )
    .map(drop)
  }

  #[test]
  fn symbols_compare_and_hash_by_raw_name() -> std::result::Result<(), PredicateFailure<SymbolIdentities>> {
    let first = plain_symbol(Some(b"same"));
    let second = plain_symbol(Some(b"same"));
    let different = plain_symbol(Some(b"different"));
    let mut first_hash = DefaultHasher::new();
    let mut second_hash = DefaultHasher::new();

    first.hash(&mut first_hash);
    second.hash(&mut second_hash);

    ensure_that(
      ([first, second, different], [first_hash.finish(), second_hash.finish()]),
      "symbols with the same raw name should compare and hash equally, and symbols with different raw names should not compare equal",
      |identities| {
        matches!(identities.0, [ref first_symbol, ref second_symbol, ref different_symbol] if first_symbol == second_symbol && first_symbol != different_symbol)
          && matches!(identities.1, [first_digest, second_digest] if first_digest == second_digest)
      },
    )
    .map(drop)
  }

  #[test]
  fn frames_thread_identity_and_debug_output_use_name_or_id() -> std::result::Result<(), PredicateFailure<[String; 4]>> {
    let named = Frames {
      frames:           vec![vec![plain_symbol(Some(b"sampled_function"))]],
      thread_name:      "worker-thread".to_owned(),
      thread_id:        7,
      sample_timestamp: None,
    };
    let unnamed = Frames {
      frames:           Vec::new(),
      thread_name:      String::new(),
      thread_id:        8,
      sample_timestamp: None,
    };

    ensure_that(
      [
        named.thread_name_or_id(),
        unnamed.thread_name_or_id(),
        format!("{named:?}"),
        format!("{unnamed:?}"),
      ],
      "thread identity should prefer the thread name and fall back to the thread id, and debug output should include symbol frames and an \
       unnamed thread's id",
      |rendered| {
        matches!(*rendered, [ref named_identity, ref unnamed_identity, ref named_debug, ref unnamed_debug]
          if named_identity == "worker-thread"
            && unnamed_identity == "8"
            && named_debug.contains("FRAME: sampled_function -> ")
            && unnamed_debug.contains("ThreadId(8)"))
      },
    )
    .map(drop)
  }

  #[derive(Clone)]
  struct TestBacktraceSymbol {
    name:     Option<Vec<u8>>,
    addr:     Option<*mut c_void>,
    lineno:   Option<u32>,
    filename: Option<PathBuf>,
  }

  impl crate::backtrace::Symbol for TestBacktraceSymbol {
    fn name(&self) -> Option<Vec<u8>> {
      self.name.clone()
    }

    fn addr(&self) -> Option<*mut c_void> {
      self.addr
    }

    fn lineno(&self) -> Option<u32> {
      self.lineno
    }

    fn filename(&self) -> Option<PathBuf> {
      self.filename.clone()
    }
  }

  #[derive(Clone)]
  struct TestFrame {
    ip:      usize,
    symbols: Vec<TestBacktraceSymbol>,
  }

  #[derive(Clone)]
  struct NullSymbolAddressFrame {
    ip: usize,
  }

  fn test_symbol(name: &[u8]) -> TestBacktraceSymbol {
    TestBacktraceSymbol {
      name:     Some(name.to_vec()),
      addr:     None,
      lineno:   None,
      filename: None,
    }
  }

  fn test_frame(ip: usize, symbols: Vec<TestBacktraceSymbol>) -> TestFrame {
    TestFrame {
      ip,
      symbols,
    }
  }

  impl Frame for TestFrame {
    type S = TestBacktraceSymbol;

    fn resolve_symbol<F: FnMut(&Self::S)>(&self, mut cb: F) {
      for symbol in &self.symbols {
        cb(symbol);
      }
    }

    fn symbol_address(&self) -> *mut c_void {
      self.ip as *mut c_void
    }

    fn ip(&self) -> usize {
      self.ip
    }
  }

  impl Frame for NullSymbolAddressFrame {
    type S = TestBacktraceSymbol;

    fn resolve_symbol<F: FnMut(&Self::S)>(&self, _: F) {}

    fn symbol_address(&self) -> *mut c_void {
      std::ptr::null_mut()
    }

    fn ip(&self) -> usize {
      self.ip
    }
  }

  #[test]
  fn collect_symbols_uses_frame_symbols_when_perfmap_misses()
  -> std::result::Result<(), ComparisonFailure<CollectedSymbols, CollectedSymbols>> {
    let frame = test_frame(0xdead_beef, vec![TestBacktraceSymbol {
      name:     Some(b"collected_symbol".to_vec()),
      addr:     Some(0x10usize as *mut c_void),
      lineno:   Some(99),
      filename: Some("src/frames.rs".into()),
    }]);

    let symbols = collect_symbols_for_frame(&frame);

    ensure_eq(
      symbols
        .iter()
        .map(|symbol| (symbol.name(), symbol.lineno(), symbol.filename().into_owned()))
        .collect::<CollectedSymbols>(),
      vec![("collected_symbol".to_owned(), 99, "src/frames.rs".to_owned())],
      "exactly the frame's one symbol should be collected with its name, line and filename",
    )
    .map(drop)
  }

  #[test]
  fn collect_symbols_prefers_perfmap_symbol_when_resolver_hits()
  -> std::result::Result<(), ComparisonFailure<ResolverObservation, ResolverObservation>> {
    let frame = test_frame(0xdead_beef, vec![test_symbol(b"frame_symbol")]);
    let mut resolver_ip = None;

    let symbols = collect_symbols_for_frame_with_resolver(&frame, |ip| {
      resolver_ip = Some(ip);
      Some(Symbol {
        name:     Some(b"perfmap_symbol".to_vec()),
        addr:     None,
        lineno:   None,
        filename: None,
      })
    });

    ensure_eq(
      (resolver_ip, symbols.iter().map(Symbol::name).collect::<Vec<_>>()),
      (Some(0xdead_beef), vec!["perfmap_symbol".to_owned()]),
      "the resolver should receive the frame instruction pointer and its one symbol should replace the frame's debug symbols",
    )
    .map(drop)
  }

  #[test]
  fn collect_symbols_returns_empty_when_frame_has_no_symbols() -> std::result::Result<(), ComparisonFailure<Vec<Symbol>, Vec<Symbol>>> {
    let frame = test_frame(0xbeef_dead, Vec::new());

    ensure_eq(
      collect_symbols_for_frame(&frame),
      Vec::new(),
      "frame with no resolved symbols should produce no symbols",
    )
    .map(drop)
  }

  #[test]
  fn frames_from_trace_frames_filters_signal_handler_and_following_frame()
  -> std::result::Result<(), ComparisonFailure<Vec<Vec<String>>, Vec<Vec<String>>>> {
    let trace_frames = [
      test_frame(1, vec![test_symbol(b"perf_signal_handler")]),
      test_frame(2, vec![test_symbol(b"skipped_after_signal")]),
      test_frame(3, vec![test_symbol(b"kept_sample")]),
    ];

    let symbol_frames = resolved_symbol_frames_from_trace_frames(trace_frames.iter());

    ensure_eq(
      symbol_names(&symbol_frames),
      vec![vec!["kept_sample".to_owned()]],
      "the signal handler and its following frame should be skipped and the frame after them preserved",
    )
    .map(drop)
  }

  #[test]
  fn frames_from_trace_frames_discards_frames_without_symbols()
  -> std::result::Result<(), ComparisonFailure<Vec<Vec<String>>, Vec<Vec<String>>>> {
    let trace_frames = [test_frame(1, Vec::new()), test_frame(2, vec![test_symbol(b"resolved_symbol")])];

    let symbol_frames = resolved_symbol_frames_from_trace_frames(trace_frames.iter());

    ensure_eq(
      symbol_names(&symbol_frames),
      vec![vec!["resolved_symbol".to_owned()]],
      "frames without symbols should be omitted and resolved frames should remain",
    )
    .map(drop)
  }

  #[test]
  fn symbol_from_backtrace_symbol_copies_all_metadata() -> std::result::Result<(), ComparisonFailure<SymbolFields, SymbolFields>> {
    let mut address_anchor = 0u8;
    let symbol_address = std::ptr::addr_of_mut!(address_anchor).cast::<c_void>();
    let backtrace_symbol = TestBacktraceSymbol {
      name:     Some(b"sampled_symbol".to_vec()),
      addr:     Some(symbol_address),
      lineno:   Some(42),
      filename: Some(PathBuf::from("src/lib.rs")),
    };

    let symbol = Symbol::from(&backtrace_symbol);

    ensure_eq(
      (symbol.name, symbol.addr, symbol.lineno, symbol.filename),
      (
        Some(b"sampled_symbol".to_vec()),
        Some(symbol_address),
        Some(42),
        Some(PathBuf::from("src/lib.rs")),
      ),
      "symbol conversion should copy raw name bytes, addresses, line numbers and filenames",
    )
    .map(drop)
  }

  #[test]
  fn symbol_display_renders_demangled_name() -> std::result::Result<(), TextMismatch> {
    let symbol = plain_symbol(Some(b"_ZN3foo3barE"));

    ensure_eq(
      format!("{symbol}"),
      "foo::bar".to_owned(),
      "symbol display should render the demangled display name",
    )
    .map(drop)
  }

  #[test]
  fn signal_handler_symbols_are_detected_for_stack_filtering() -> std::result::Result<(), ComparisonFailure<[bool; 5], [bool; 5]>> {
    let names: [&[u8]; 5] = [
      b"perf_signal_handler",
      b"_perf_signal_handler",
      b"pprof::profiler::perf_signal_handler",
      b"sampled_function",
      b"application::not_perf_signal_handler",
    ];

    ensure_eq(
      names.map(|name| symbols_include_signal_handler(&[plain_symbol(Some(name))])),
      [true, true, true, false, false],
      "the linux, macos and rust-path signal handler symbols should be detected, while an ordinary sampled symbol and a symbol that \
       merely contains the handler name should not be filtered",
    )
    .map(drop)
  }

  #[test]
  fn demangle_rust() -> std::result::Result<(), TextMismatch> {
    let symbol = Symbol {
      name:     Some(b"_ZN3foo3barE".to_vec()),
      addr:     None,
      lineno:   None,
      filename: None,
    };

    ensure_eq(symbol.name(), "foo::bar".to_owned(), "rust symbol should demangle").map(drop)
  }

  #[cfg(feature = "cpp")]
  #[test]
  fn demangle_cpp_when_cpp_feature_enabled() -> std::result::Result<(), TextMismatch> {
    let name = b"_ZNK3MapI10StringName3RefI8GDScriptE10ComparatorIS0_E16DefaultAllocatorE3hasERKS0_".to_vec();

    let symbol = Symbol {
      name:     Some(name),
      addr:     None,
      lineno:   None,
      filename: None,
    };

    ensure_eq(
      symbol.name(),
      "Map<StringName, Ref<GDScript>, Comparator<StringName>, DefaultAllocator>::has(StringName const&) const".to_owned(),
      "cpp symbol should demangle when cpp feature is enabled",
    )
    .map(drop)
  }

  #[cfg(not(feature = "cpp"))]
  #[test]
  fn keeps_cpp_symbol_mangled_without_cpp_feature() -> std::result::Result<(), TextMismatch> {
    let raw_name = "_ZNK3MapI10StringName3RefI8GDScriptE10ComparatorIS0_E16DefaultAllocatorE3hasERKS0_";
    let symbol = Symbol {
      name:     Some(raw_name.as_bytes().to_vec()),
      addr:     None,
      lineno:   None,
      filename: None,
    };

    ensure_eq(
      symbol.name(),
      raw_name.to_owned(),
      "cpp symbol should stay mangled without cpp feature",
    )
    .map(drop)
  }
}
