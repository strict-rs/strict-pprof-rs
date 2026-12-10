// Copyright 2019 TiKV Project Authors. Licensed under Apache-2.0.

const PRIME_TABLE_LIMIT: usize = 10_000;

fn is_prime_number_impl(candidate: usize, prime_numbers: &[usize]) -> bool {
  if candidate < PRIME_TABLE_LIMIT {
    return prime_numbers.binary_search(&candidate).is_ok();
  }

  for prime_number in prime_numbers {
    if candidate.is_multiple_of(*prime_number) {
      return false;
    }
  }

  true
}

#[inline(never)]
pub fn is_prime_number(candidate: usize, prime_numbers: &[usize]) -> bool {
  is_prime_number_impl(candidate, prime_numbers)
}

#[inline(never)]
pub fn is_prime_number1(candidate: usize, prime_numbers: &[usize]) -> bool {
  is_prime_number_impl(candidate, prime_numbers)
}

#[inline(always)]
pub fn is_prime_number2(candidate: usize, prime_numbers: &[usize]) -> bool {
  is_prime_number_impl(candidate, prime_numbers)
}

#[inline(never)]
pub fn is_prime_number3(candidate: usize, prime_numbers: &[usize]) -> bool {
  is_prime_number_impl(candidate, prime_numbers)
}

#[inline(never)]
pub fn prepare_prime_numbers() -> Vec<usize> {
  let mut prime_number_table = [true; PRIME_TABLE_LIMIT];
  prime_number_table[0] = false;
  prime_number_table[1] = false;

  for candidate in 2..PRIME_TABLE_LIMIT {
    if !prime_number_table[candidate] {
      continue;
    }

    let mut multiple = candidate * 2;
    while multiple < PRIME_TABLE_LIMIT {
      prime_number_table[multiple] = false;
      multiple += candidate;
    }
  }

  prime_number_table
    .iter()
    .enumerate()
    .skip(2)
    .filter_map(|(candidate, exists)| exists.then_some(candidate))
    .collect()
}

pub fn count_primes(limit: usize, prime_numbers: &[usize]) -> usize {
  let mut prime_count = 0;
  for candidate in 2..limit {
    if is_prime_number(candidate, prime_numbers) {
      prime_count += 1;
    }
  }
  prime_count
}

pub fn count_partitioned_primes(limit: usize, prime_numbers: &[usize]) -> usize {
  let mut prime_count = 0;
  for candidate in 2..limit {
    let is_prime = match candidate % 4 {
      0 => is_prime_number1(candidate, prime_numbers),
      1 => is_prime_number2(candidate, prime_numbers),
      _ => is_prime_number3(candidate, prime_numbers),
    };
    if is_prime {
      prime_count += 1;
    }
  }
  prime_count
}

#[cfg(test)]
mod tests {
  use strict_test_support::ComparisonFailure;
  use strict_test_support::ensure_eq;

  use super::*;

  #[test]
  fn prime_table_contains_primes_and_excludes_composites() -> std::result::Result<(), ComparisonFailure<[bool; 4], [bool; 4]>> {
    let prime_numbers = prepare_prime_numbers();

    ensure_eq(
      [2, 9973, 1, 100].map(|candidate| is_prime_number(candidate, &prime_numbers)),
      [true, true, false, false],
      "prime table should classify 2 and 9973 as prime and reject both 1 and the composite 100",
    )
    .map(drop)
  }

  #[test]
  fn prime_check_uses_divisibility_for_candidates_above_table_limit() -> std::result::Result<(), ComparisonFailure<[bool; 2], [bool; 2]>> {
    let prime_numbers = prepare_prime_numbers();

    ensure_eq(
      [PRIME_TABLE_LIMIT + 7, PRIME_TABLE_LIMIT + 8].map(|candidate| is_prime_number(candidate, &prime_numbers)),
      [true, false],
      "above the table limit, a candidate without a small divisor should be treated as prime and one with a small divisor rejected",
    )
    .map(drop)
  }

  #[test]
  fn prime_counters_match_for_simple_and_partitioned_workloads() -> std::result::Result<(), ComparisonFailure<[usize; 2], [usize; 2]>> {
    let prime_numbers = prepare_prime_numbers();

    ensure_eq(
      [count_primes(30, &prime_numbers), count_partitioned_primes(30, &prime_numbers)],
      [10, 10],
      "the simple and partitioned prime counters should both count the ten primes below the exclusive limit",
    )
    .map(drop)
  }
}
