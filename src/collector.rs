// Copyright 2019 TiKV Project Authors. Licensed under Apache-2.0.

use std::collections::hash_map::DefaultHasher;
use std::convert::TryInto;
use std::fmt::Debug;
use std::hash::Hash;
use std::hash::Hasher;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;

use aligned_vec::AVec;
use tempfile::NamedTempFile;

use crate::frames::UnresolvedFrames;

pub const BUCKETS: usize = 1 << 12;
pub const BUCKETS_ASSOCIATIVITY: usize = 4;
pub const BUFFER_LENGTH: usize = (1 << 18) / std::mem::size_of::<Entry<UnresolvedFrames>>();

#[derive(Debug)]
pub struct Entry<T> {
  pub item:  T,
  pub count: isize,
}

impl<T: Default> Default for Entry<T> {
  fn default() -> Self {
    Entry {
      item:  Default::default(),
      count: 0,
    }
  }
}

#[derive(Debug)]
pub struct Bucket<T: 'static> {
  pub length: usize,
  entries:    Box<[Entry<T>; BUCKETS_ASSOCIATIVITY]>,
}

impl<T: Eq + Default> Default for Bucket<T> {
  fn default() -> Bucket<T> {
    let entries = Box::default();

    Self {
      length: 0,
      entries,
    }
  }
}

impl<T: Eq> Bucket<T> {
  pub fn add(&mut self, key: T, count: isize) -> Option<Entry<T>> {
    let mut done = false;
    self.entries[0..self.length].iter_mut().for_each(|ele| {
      if ele.item == key {
        ele.count += count;
        done = true;
      }
    });

    if done {
      None
    } else if self.length < BUCKETS_ASSOCIATIVITY {
      let ele = &mut self.entries[self.length];
      ele.item = key;
      ele.count = count;

      self.length += 1;
      None
    } else {
      let min_index = self.min_count_entry_index();
      let mut new_entry = Entry {
        item: key,
        count,
      };
      std::mem::swap(&mut self.entries[min_index], &mut new_entry);
      Some(new_entry)
    }
  }

  fn min_count_entry_index(&self) -> usize {
    let mut min_index = 0;
    let mut min_count = self.entries[0].count;
    for index in 1..self.length {
      let count = self.entries[index].count;
      if count >= min_count {
        continue;
      }
      min_index = index;
      min_count = count;
    }
    min_index
  }

  pub fn iter(&self) -> BucketIterator<'_, T> {
    BucketIterator::<T> {
      related_bucket: self,
      index:          0,
    }
  }
}

pub struct BucketIterator<'a, T: 'static> {
  related_bucket: &'a Bucket<T>,
  index:          usize,
}

impl<'a, T> Iterator for BucketIterator<'a, T> {
  type Item = &'a Entry<T>;

  fn next(&mut self) -> Option<Self::Item> {
    if self.index < self.related_bucket.length {
      self.index += 1;
      Some(&self.related_bucket.entries[self.index - 1])
    } else {
      None
    }
  }
}

pub struct HashCounter<T: Hash + Eq + 'static> {
  buckets: Box<[Bucket<T>; BUCKETS]>,
}

impl<T: Hash + Eq + Default + Debug> Default for HashCounter<T> {
  fn default() -> Self {
    let mut v: Vec<Bucket<T>> = Vec::with_capacity(BUCKETS);
    v.resize_with(BUCKETS, Default::default);
    let buckets = v.into_boxed_slice().try_into().unwrap();

    Self {
      buckets,
    }
  }
}

impl<T: Hash + Eq> HashCounter<T> {
  fn hash(key: &T) -> u64 {
    let mut s = DefaultHasher::new();
    key.hash(&mut s);
    s.finish()
  }

  pub fn add(&mut self, key: T, count: isize) -> Option<Entry<T>> {
    let hash_value = Self::hash(&key);
    let bucket = &mut self.buckets[(hash_value % BUCKETS as u64) as usize];

    bucket.add(key, count)
  }

  pub fn iter(&self) -> impl Iterator<Item = &Entry<T>> {
    let mut iter: Box<dyn Iterator<Item = &Entry<T>>> = Box::new(self.buckets[0].iter().chain(std::iter::empty()));
    for bucket in self.buckets[1..].iter() {
      iter = Box::new(iter.chain(bucket.iter()));
    }

    iter
  }
}

pub struct TempFdArray<T: 'static> {
  file:         NamedTempFile,
  buffer:       Box<[T; BUFFER_LENGTH]>,
  buffer_index: usize,
  flush_n:      usize,
}

impl<T: Default + Debug> TempFdArray<T> {
  fn new() -> std::io::Result<TempFdArray<T>> {
    let file = NamedTempFile::new()?;

    let mut v: Vec<T> = Vec::with_capacity(BUFFER_LENGTH);
    v.resize_with(BUFFER_LENGTH, Default::default);
    let buffer = v.into_boxed_slice().try_into().unwrap();

    Ok(Self {
      file,
      buffer,
      buffer_index: 0,
      flush_n: 0,
    })
  }
}

impl<T> TempFdArray<T> {
  fn flush_buffer(&mut self) -> std::io::Result<()> {
    self.buffer_index = 0;
    let buf = unsafe { std::slice::from_raw_parts(self.buffer.as_ptr() as *const u8, BUFFER_LENGTH * std::mem::size_of::<T>()) };
    self.flush_n += 1;
    self.file.write_all(buf)?;

    Ok(())
  }

  fn push(&mut self, entry: T) -> std::io::Result<()> {
    if self.buffer_index >= BUFFER_LENGTH {
      self.flush_buffer()?;
    }

    self.buffer[self.buffer_index] = entry;
    self.buffer_index += 1;

    Ok(())
  }

  fn try_iter(&self) -> std::io::Result<impl Iterator<Item = &T>> {
    let size = BUFFER_LENGTH * self.flush_n * std::mem::size_of::<T>();

    let mut file_vec = AVec::with_capacity(std::mem::align_of::<T>(), size);
    let mut file = self.file.reopen()?;

    unsafe {
      // it's safe as the capacity is initialized to `size`, and it'll be filled with `size` bytes
      file_vec.set_len(size);
    }
    file.read_exact(&mut file_vec[0..size])?;
    file.seek(SeekFrom::End(0))?;

    Ok(TempFdArrayIterator {
      buffer: &self.buffer[0..self.buffer_index],
      file_vec,
      index: 0,
    })
  }
}

pub struct TempFdArrayIterator<'a, T> {
  pub buffer:   &'a [T],
  pub file_vec: AVec<u8>,
  pub index:    usize,
}

impl<'a, T> Iterator for TempFdArrayIterator<'a, T> {
  type Item = &'a T;

  fn next(&mut self) -> Option<Self::Item> {
    if self.index < self.buffer.len() {
      self.index += 1;
      Some(&self.buffer[self.index - 1])
    } else {
      let length = self.file_vec.len() / std::mem::size_of::<T>();
      let ts = unsafe { std::slice::from_raw_parts(self.file_vec.as_ptr() as *const T, length) };
      if self.index - self.buffer.len() < ts.len() {
        self.index += 1;
        Some(&ts[self.index - self.buffer.len() - 1])
      } else {
        None
      }
    }
  }
}

pub struct Collector<T: Hash + Eq + 'static> {
  map:        HashCounter<T>,
  temp_array: TempFdArray<Entry<T>>,
}

impl<T: Hash + Eq + Default + Debug + 'static> Collector<T> {
  pub fn new() -> std::io::Result<Self> {
    Ok(Self {
      map:        HashCounter::<T>::default(),
      temp_array: TempFdArray::<Entry<T>>::new()?,
    })
  }
}

impl<T: Hash + Eq + 'static> Collector<T> {
  pub fn add(&mut self, key: T, count: isize) -> std::io::Result<()> {
    if let Some(evict) = self.map.add(key, count) {
      self.temp_array.push(evict)?;
    }

    Ok(())
  }

  pub fn try_iter(&self) -> std::io::Result<impl Iterator<Item = &Entry<T>>> {
    Ok(self.map.iter().chain(self.temp_array.try_iter()?))
  }
}

#[cfg(test)]
mod test_utils {
  use std::collections::BTreeMap;

  use super::*;

  pub fn add_map<T: std::cmp::Ord + Copy>(hashmap: &mut BTreeMap<T, isize>, entry: &Entry<T>) {
    match hashmap.get_mut(&entry.item) {
      None => {
        hashmap.insert(entry.item, entry.count);
      }
      Some(count) => *count += entry.count,
    }
  }
}

#[cfg(test)]
mod tests {
  use std::collections::BTreeMap;

  use strict_test_support::ComparisonFailure;
  use strict_test_support::ResultFailure;
  use strict_test_support::ensure_eq;
  use strict_test_support::ensure_ok;

  use super::*;

  /// Native fixture and assertion failures of tests that store entries in temporary files.
  #[derive(Debug, thiserror::Error)]
  enum TestError {
    /// Temporary-file storage failed.
    #[error(transparent)]
    Io(#[from] ResultFailure<std::io::Error>),
    /// Reconstructed sample counts differed from the inserted counts.
    #[error(transparent)]
    Samples(#[from] CountMismatch),
    /// Buffered entries iterated in a different order.
    #[error(transparent)]
    Stored(#[from] ComparisonFailure<Vec<usize>, Vec<usize>>),
    /// Buffered and flushed entries iterated differently.
    #[error(transparent)]
    Spilled(#[from] ComparisonFailure<SpilledEntries, SpilledEntries>),
  }

  /// Two per-group sample count lists that differed.
  type CountMismatch = ComparisonFailure<Vec<isize>, Vec<isize>>;
  /// Key and accumulated count of a bucket entry.
  type KeyCount = (usize, isize);
  /// What an insertion and an update of one key evicted, the bucket length afterwards, and its live
  /// entries.
  type BucketUpdate = ([Option<KeyCount>; 2], usize, Vec<KeyCount>);
  /// What filling a bucket evicted, what the next insertion evicted, the bucket length afterwards,
  /// and its live entries in key order.
  type BucketSpill = ([Option<KeyCount>; 4], Option<KeyCount>, usize, Vec<KeyCount>);
  /// Live entries of an empty bucket, what one insertion evicted, and the live entries afterwards.
  type BucketIteration = (Vec<KeyCount>, Option<KeyCount>, Vec<KeyCount>);
  /// Whether the buffer holds any entry, the first two iterated entries, and every iterated entry
  /// in ascending order.
  type SpilledEntries = (bool, Option<usize>, Option<usize>, Vec<usize>);

  const SAMPLE_GROUPS: usize = (1 << 12) * 4;

  /// Key and accumulated count of an entry evicted by a bucket insertion, absent without eviction.
  fn evicted_entry(evicted: Option<Entry<usize>>) -> Option<KeyCount> {
    evicted.map(|entry| (entry.item, entry.count))
  }

  fn bucket_entries(bucket: &Bucket<usize>) -> Vec<KeyCount> {
    bucket.iter().map(|entry| (entry.item, entry.count)).collect::<Vec<_>>()
  }

  fn sample_count(sample_index: usize) -> isize {
    (sample_index % 4) as isize
  }

  fn record_eviction<T: std::cmp::Ord + Copy>(real_map: &mut BTreeMap<T, isize>, evicted_entry: Option<Entry<T>>) {
    if let Some(evicted_entry) = evicted_entry {
      test_utils::add_map(real_map, &evicted_entry);
    }
  }

  /// Compare the count reconstructed for every sample group with the count that group was inserted
  /// with.
  fn ensure_reconstructed_counts<T, F>(
    real_map: &BTreeMap<T, isize>,
    sample_groups: usize,
    make_key: F,
  ) -> std::result::Result<(Vec<isize>, Vec<isize>), CountMismatch>
  where
    T: Ord,
    F: Fn(usize) -> T,
  {
    ensure_eq(
      (0..sample_groups)
        .map(|sample_index| real_map.get(&make_key(sample_index)).copied().unwrap_or_default())
        .collect::<Vec<_>>(),
      (0..sample_groups).map(sample_count).collect::<Vec<_>>(),
      "reconstructed counts should match the expected sample counts",
    )
  }

  #[test]
  fn bucket_updates_existing_key_without_eviction_or_length_growth()
  -> std::result::Result<(), ComparisonFailure<BucketUpdate, BucketUpdate>> {
    let mut bucket = Bucket::<usize>::default();
    let evictions = [evicted_entry(bucket.add(7, 2)), evicted_entry(bucket.add(7, 3))];

    ensure_eq(
      (evictions, bucket.length, bucket_entries(&bucket)),
      ([None, None], 1, vec![(7, 5)]),
      "inserting and then updating one key should evict nothing, keep the bucket length at one, and accumulate the counts in place",
    )
    .map(drop)
  }

  #[test]
  fn bucket_eviction_spills_lowest_count_entry_and_keeps_new_entry() -> std::result::Result<(), ComparisonFailure<BucketSpill, BucketSpill>>
  {
    let mut bucket = Bucket::<usize>::default();
    let fill_evictions = [(10, 5), (20, 3), (30, 4), (40, 6)].map(|(key, count)| evicted_entry(bucket.add(key, count)));
    let spilled = evicted_entry(bucket.add(50, 7));
    let mut entries = bucket_entries(&bucket);
    entries.sort_unstable();

    ensure_eq(
      (fill_evictions, spilled, bucket.length, entries),
      ([None; 4], Some((20, 3)), BUCKETS_ASSOCIATIVITY, vec![
        (10, 5),
        (30, 4),
        (40, 6),
        (50, 7),
      ]),
      "filling a bucket should evict nothing, and inserting into the full bucket should evict the lowest-count entry with its accumulated \
       count, stay full, and keep the new entry beside the remaining ones",
    )
    .map(drop)
  }

  #[test]
  fn bucket_iterator_yields_only_live_entries() -> std::result::Result<(), ComparisonFailure<BucketIteration, BucketIteration>> {
    let mut bucket = Bucket::<usize>::default();
    let empty_entries = bucket_entries(&bucket);
    let evicted = evicted_entry(bucket.add(11, 1));

    ensure_eq(
      (empty_entries, evicted, bucket_entries(&bucket)),
      (Vec::new(), None, vec![(11, 1)]),
      "bucket iterator should expose no default backing slot while empty, and only the inserted entry after one insertion that evicts \
       nothing",
    )
    .map(drop)
  }

  #[test]
  fn temp_fd_array_iterates_buffered_entries_without_flush() -> std::result::Result<(), TestError> {
    let mut entries = ensure_ok(TempFdArray::<usize>::new(), "temp fd array should be created")?;

    ensure_ok(entries.push(7), "first buffered entry should be pushed")?;
    ensure_ok(entries.push(11), "second buffered entry should be pushed")?;

    let collected = ensure_ok(entries.try_iter(), "buffered entries should iterate")?
      .copied()
      .collect::<Vec<_>>();
    ensure_eq(
      collected,
      vec![7, 11],
      "unflushed temp fd array should expose buffered entries in insertion order",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn temp_fd_array_iterates_current_buffer_and_flushed_entries() -> std::result::Result<(), TestError> {
    let total_entries = BUFFER_LENGTH.saturating_add(2);
    let mut entries = ensure_ok(TempFdArray::<usize>::new(), "temp fd array should be created")?;

    for entry in 0..total_entries {
      ensure_ok(entries.push(entry), "temp fd array entry should be pushed")?;
    }

    let collected = ensure_ok(entries.try_iter(), "spilled entries should iterate")?
      .copied()
      .collect::<Vec<_>>();
    let leading = (collected.first().copied(), collected.get(1).copied());
    let mut ascending = collected;
    ascending.sort_unstable();

    ensure_eq(
      (BUFFER_LENGTH > 0, leading.0, leading.1, ascending),
      (
        true,
        Some(BUFFER_LENGTH),
        Some(BUFFER_LENGTH.saturating_add(1)),
        (0..total_entries).collect::<Vec<_>>(),
      ),
      "with a nonzero buffer, the iterator should expose the two entries of the current in-memory buffer first and then every entry \
       flushed to the backing file, each exactly once",
    )
    .map(drop)
    .map_err(TestError::from)
  }

  #[test]
  fn stack_hash_counter() -> std::result::Result<(), ComparisonFailure<BTreeMap<usize, isize>, BTreeMap<usize, isize>>> {
    let mut stack_hash_counter = HashCounter::<usize>::default();
    stack_hash_counter.add(0, 1);
    stack_hash_counter.add(1, 1);
    stack_hash_counter.add(1, 1);

    let mut real_map = BTreeMap::new();
    for entry in stack_hash_counter.iter() {
      test_utils::add_map(&mut real_map, entry);
    }

    ensure_eq(
      real_map,
      BTreeMap::from([(0, 1), (1, 2)]),
      "hash counter should hold one sample for the first key, merge two samples for the second, and contain only the inserted keys",
    )
    .map(drop)
  }

  #[test]
  fn evict_test() -> std::result::Result<(), CountMismatch> {
    let mut stack_hash_counter = HashCounter::<usize>::default();
    let mut real_map = BTreeMap::new();

    for sample_index in 0..(1 << 10) * 4 {
      for _ in 0..(sample_index % 4) {
        record_eviction(&mut real_map, stack_hash_counter.add(sample_index, 1));
      }
    }

    for entry in stack_hash_counter.iter() {
      test_utils::add_map(&mut real_map, entry);
    }

    ensure_reconstructed_counts(&real_map, (1 << 10) * 4, |sample_index| sample_index).map(drop)
  }

  #[test]
  fn collector_test() -> std::result::Result<(), TestError> {
    let mut collector = ensure_ok(Collector::new(), "collector should be created")?;
    let mut real_map = BTreeMap::new();

    for sample_index in 0..SAMPLE_GROUPS {
      for _ in 0..(sample_index % 4) {
        ensure_ok(collector.add(sample_index, 1), "sample should be added")?;
      }
    }

    for entry in ensure_ok(collector.try_iter(), "collector entries should iterate")? {
      test_utils::add_map(&mut real_map, entry);
    }

    ensure_reconstructed_counts(&real_map, SAMPLE_GROUPS, |sample_index| sample_index)
      .map(drop)
      .map_err(TestError::from)
  }

  #[derive(Debug, Hash, Eq, PartialEq, PartialOrd, Ord, Default, Clone, Copy)]
  struct AlignTest {
    a: u16,
    b: u32,
    c: u64,
    d: u64,
  }

  // collector_align_test uses a bigger item to test the alignment of the collector
  #[test]
  fn collector_align_test() -> std::result::Result<(), TestError> {
    let mut collector = ensure_ok(Collector::new(), "collector should be created")?;
    let mut real_map = BTreeMap::new();

    for sample_index in 0..SAMPLE_GROUPS {
      for _ in 0..(sample_index % 4) {
        ensure_ok(collector.add(align_test(sample_index), 1), "aligned sample should be added")?;
      }
    }

    for entry in ensure_ok(collector.try_iter(), "collector entries should iterate")? {
      test_utils::add_map(&mut real_map, entry);
    }

    ensure_reconstructed_counts(&real_map, SAMPLE_GROUPS, align_test)
      .map(drop)
      .map_err(TestError::from)
  }

  fn align_test(sample_index: usize) -> AlignTest {
    AlignTest {
      a: sample_index as u16,
      b: sample_index as u32,
      c: sample_index as u64,
      d: sample_index as u64,
    }
  }
}
