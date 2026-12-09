//! The laws of the start-code search: the reference kernel against the
//! plainest reading of the question, and every other kernel against the
//! reference.

use std::{vec, vec::Vec};

use super::*;

/// The plainest reading: every window of three bytes that reads
/// `00 00 01`.
fn naive(bytes: &[u8]) -> Vec<usize> {
  bytes
    .windows(3)
    .enumerate()
    .filter(|(_, window)| *window == [0, 0, 1])
    .map(|(place, _)| place)
    .collect()
}

/// A search, by what it answers of a run of bytes: every code's place.
type Search = fn(&[u8]) -> Vec<usize>;

/// Every search this build holds, by name.
fn searches() -> Vec<(&'static str, Search)> {
  #[allow(unused_mut)]
  let mut searches: Vec<(&'static str, Search)> = vec![
    // The reference kernel alone, begun anew past each code it finds.
    ("the scalar kernel, anew past each code", |bytes| {
      let (mut found, mut from) = (Vec::new(), 0);
      while let Some(place) = scalar::find_start_code(&bytes[from..]) {
        found.push(from + place);
        from += place + 3;
      }
      found
    }),
    ("scalar", |bytes| {
      StartCodes::by(bytes, Kernel::Scalar).collect()
    }),
    ("dispatch", |bytes| start_codes(bytes).collect()),
  ];
  // Asked as the dispatch asks — and asked here too where the dispatch is
  // built to run the scalar kernel alone, so that the NEON kernel is held to
  // the reference in that build as well.
  #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
  if neon_available() {
    searches.push(("neon", |bytes| {
      StartCodes::by(bytes, Kernel::Neon).collect()
    }));
  }
  searches
}

/// A stream of bytes that repeats only after a long while, from a seed:
/// xorshift64*.
struct Noise(u64);

impl Noise {
  fn next(&mut self) -> u64 {
    self.0 ^= self.0 >> 12;
    self.0 ^= self.0 << 25;
    self.0 ^= self.0 >> 27;
    self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
  }

  fn byte(&mut self) -> u8 {
    (self.next() >> 56) as u8
  }
}

/// Holds every search to the plainest reading of `bytes`, at every offset
/// into an allocation up to a step's vector: the same bytes begun at each
/// of sixteen addresses — under Miri at one, and an odd one: it interprets
/// every instruction, and holds a read to its alignment whatever the
/// address. Answers what they found.
#[track_caller]
fn hold(bytes: &[u8]) -> Vec<usize> {
  let expected = naive(bytes);
  let mut moved = vec![0xAA_u8; bytes.len() + 16];
  for offset in (0..16).filter(|&offset| !cfg!(miri) || offset == 5) {
    moved[offset..offset + bytes.len()].copy_from_slice(bytes);
    let placed = &moved[offset..offset + bytes.len()];
    for (name, search) in searches() {
      assert_eq!(
        search(placed),
        expected,
        "{name} over {} bytes at offset {offset}",
        bytes.len()
      );
    }
    assert_eq!(
      find_start_code(placed),
      expected.first().copied(),
      "the first, over {} bytes at offset {offset}",
      bytes.len()
    );
    // What lies before the bytes is no part of them.
    moved[offset] = 0xAA;
  }
  expected
}

/// The lengths the laws run over: none to past three of the NEON kernel's
/// steps, so that a code lies in the bytes before a step, in each vector of
/// one, across two and in what the last leaves.
const LENGTHS: core::ops::RangeInclusive<usize> = 0..=3 * 64 + 5;

/// [`LENGTHS`], each of them — under Miri, the shortest, a vector's, and
/// those about the steps' ends: the lengths at which a kernel hands over to
/// another.
fn lengths() -> impl Iterator<Item = usize> {
  LENGTHS.filter(|length| !cfg!(miri) || matches!(length, 0..=4 | 16 | 65..=67 | 130 | 131 | 197))
}

/// One place in `every` under Miri, each of them elsewhere.
fn sampled(places: impl Iterator<Item = usize>, every: usize) -> impl Iterator<Item = usize> {
  places.step_by(if cfg!(miri) { every } else { 1 })
}

#[test]
fn a_kernel_is_named_for_this_machine() {
  let names: Vec<_> = searches().into_iter().map(|(name, _)| name).collect();
  assert!(names.contains(&"scalar"));
  #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
  assert!(names.contains(&"neon"), "NEON is every aarch64 machine's");
}

#[test]
fn no_code_is_found_where_none_lies() {
  for length in lengths() {
    // Bytes that are no part of a code.
    assert!(hold(&vec![0xFF; length]).is_empty());
    // All zeros: every two bytes open a code and none closes one.
    assert!(hold(&vec![0; length]).is_empty());
    // All ones: every byte closes a code and none opens one.
    assert!(hold(&vec![1; length]).is_empty());
    // A zero and a one in turn: never two zeros.
    let turn: Vec<u8> = (0..length).map(|at| (at % 2) as u8).collect();
    assert!(hold(&turn).is_empty());
  }
}

#[test]
fn a_code_is_found_at_every_place_of_every_length() {
  for length in lengths() {
    for place in sampled(0..length.saturating_sub(2), 61) {
      let mut bytes = vec![0xFF; length];
      bytes[place..place + 3].copy_from_slice(&[0, 0, 1]);
      assert_eq!(hold(&bytes), [place]);
    }
  }
}

#[test]
fn a_code_among_bytes_dense_in_ones_is_found_at_every_place() {
  // Every place ends in a `01`, so every step holds more of them than the
  // NEON kernel reads one at a time, and it reads the two bytes before
  // every place as vectors: the code is found by those.
  for length in lengths() {
    for place in sampled(0..length.saturating_sub(2), 61) {
      let mut bytes = vec![1; length];
      bytes[place..place + 2].fill(0);
      assert_eq!(hold(&bytes), [place]);
    }
  }
}

#[test]
fn a_step_of_a_few_ones_and_a_step_of_many_are_read_alike() {
  // About the count at which the NEON kernel turns from reading a step's
  // places one at a time to reading them as vectors: a step of each count
  // of `01` from none to sixteen, three places apart so that none lies
  // behind two zeros — then each of them in turn made a code's, and then
  // all of them at once.
  for ones in (0..=16).filter(|ones| !cfg!(miri) || matches!(ones, 2 | 3)) {
    for length in [66, 67, 130, 197] {
      if cfg!(miri) && !matches!(length, 67 | 197) {
        continue;
      }
      let mut bytes = vec![0xFF; length];
      let places = (0..ones).map(|index| 2 + 3 * index);
      for place in places.clone() {
        bytes[place] = 1;
      }
      assert!(hold(&bytes).is_empty());
      for place in places.clone() {
        let mut coded = bytes.clone();
        coded[place - 2..place].fill(0);
        assert_eq!(hold(&coded), [place - 2]);
      }
      let mut coded = bytes.clone();
      for place in places.clone() {
        coded[place - 2..place].fill(0);
      }
      assert_eq!(
        hold(&coded),
        places.map(|place| place - 2).collect::<Vec<_>>()
      );
    }
  }
}

#[test]
fn two_codes_are_found_in_their_order() {
  for length in [7, 63, 64, 65, 66, 67, 130, 197] {
    if cfg!(miri) && !matches!(length, 7 | 67 | 197) {
      continue;
    }
    for first in sampled(0..length - 6, 61) {
      for second in [first + 3, first + 4, length - 3] {
        let mut bytes = vec![0x80; length];
        bytes[second..second + 3].copy_from_slice(&[0, 0, 1]);
        bytes[first..first + 3].copy_from_slice(&[0, 0, 1]);
        assert_eq!(hold(&bytes), [first, second]);
      }
    }
  }
}

#[test]
fn codes_at_every_density_are_found_each_once() {
  // A step of the NEON kernel holds as many codes as lie in it, and
  // answers each once: codes with from no byte to more than a step between
  // them, over lengths that leave the last code in a step, across two and
  // in what the last step leaves.
  for between in sampled(0..70, 23) {
    for length in [66, 67, 131, 197, 260] {
      if cfg!(miri) && !matches!(length, 67 | 260) {
        continue;
      }
      let mut bytes = vec![0xC5; length];
      let places: Vec<usize> = (0..length - 2).step_by(3 + between).collect();
      for &place in &places {
        bytes[place..place + 3].copy_from_slice(&[0, 0, 1]);
      }
      assert_eq!(hold(&bytes), places, "{between} bytes between");
    }
  }
}

#[test]
fn a_one_behind_a_single_zero_is_no_code() {
  // The NEON kernel finds each `01` and reads the two bytes before it: one
  // zero is not two, wherever the `01` lies.
  for length in lengths() {
    for place in sampled(2..length, 61) {
      let mut bytes = vec![0xFF; length];
      bytes[place] = 1;
      bytes[place - 1] = 0;
      assert!(hold(&bytes).is_empty());
      bytes[place - 1] = 0xFF;
      bytes[place - 2] = 0;
      assert!(hold(&bytes).is_empty());
    }
  }
}

#[test]
fn a_long_start_code_is_found_at_its_last_two_zeros() {
  for zeros in sampled(2..40, 19) {
    for length in [zeros + 1, zeros + 2, 64 + zeros, 131 + zeros] {
      for place in sampled(
        [0, 1, 15, 16, 61, 62, 63, 64, 65, 66, 127, 128, 129].into_iter(),
        3,
      ) {
        if place + zeros + 1 > length {
          continue;
        }
        let mut bytes = vec![0xFF; length];
        bytes[place..place + zeros].fill(0);
        bytes[place + zeros] = 1;
        assert_eq!(hold(&bytes), [place + zeros - 2]);
      }
    }
  }
}

#[test]
fn bytes_of_the_three_a_code_is_made_of_are_read_alike() {
  // Zeros, ones and one other byte in a seeded order: codes, half codes
  // and near codes at every density, at every length.
  let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
  let mut codes = 0;
  for length in lengths() {
    for _ in 0..if cfg!(miri) { 2 } else { 8 } {
      let bytes: Vec<u8> = (0..length)
        .map(|_| match noise.byte() % 5 {
          0 | 1 => 0,
          2 => 1,
          3 => 3,
          _ => 0xC5,
        })
        .collect();
      codes += hold(&bytes).len();
    }
  }
  let least = if cfg!(miri) { 20 } else { 100 };
  assert!(codes > least, "the premise: codes among them, {codes}");
}

#[test]
fn bytes_of_every_value_are_read_alike() {
  let mut noise = Noise(0xD1B5_4A32_D192_ED03);
  let lengths: &[usize] = if cfg!(miri) {
    &[0, 1, 2, 3, 100, 300]
  } else {
    &[0, 1, 2, 3, 100, 1_000, 4_099, 65_537]
  };
  for &length in lengths {
    let mut bytes: Vec<u8> = (0..length).map(|_| noise.byte()).collect();
    hold(&bytes);
    // And with a code set past everything the noise happens to hold.
    if length >= 3 {
      bytes[length - 3..].copy_from_slice(&[0, 0, 1]);
      assert_eq!(hold(&bytes).last(), Some(&(length - 3)));
    }
  }
}

#[test]
fn the_codes_of_a_stream_are_found_each_in_turn() {
  // How the split of a stream uses the search: every code of a stream of
  // units from none to seven hundred bytes long, and no place else.
  let mut noise = Noise(0xA076_1D64_78BD_642F);
  let len = if cfg!(miri) { 700 } else { 20_000 };
  let mut bytes: Vec<u8> = (0..len).map(|_| noise.byte() | 2).collect();
  let mut places = Vec::new();
  let mut at = 0;
  while at + 3 <= bytes.len() {
    bytes[at..at + 3].copy_from_slice(&[0, 0, 1]);
    places.push(at);
    at += 3 + (noise.next() % 700) as usize;
  }
  assert_eq!(hold(&bytes), places);
}

#[test]
fn a_search_left_part_way_goes_on_from_where_it_was() {
  // A search holds the codes its last step found and has not answered: a
  // copy of it taken part way answers the rest as it does, and one that
  // has answered them all answers none after.
  let mut bytes = vec![0xC5_u8; 400];
  let places: Vec<usize> = (0..398).step_by(7).collect();
  for &place in &places {
    bytes[place..place + 3].copy_from_slice(&[0, 0, 1]);
  }
  for taken in sampled(0..=places.len(), 11) {
    let mut codes = start_codes(&bytes);
    let before: Vec<usize> = codes.by_ref().take(taken).collect();
    assert_eq!(before, places[..taken]);
    let copy = codes.clone();
    assert_eq!(codes.by_ref().collect::<Vec<_>>(), places[taken..]);
    assert_eq!(copy.collect::<Vec<_>>(), places[taken..]);
    assert_eq!((codes.next(), codes.next()), (None, None));
  }
}

/// The kernels timed against each other in one process, so that whatever
/// else the machine is doing weighs on both alike: each case run by each
/// kernel in turn, thirty times over, and the fastest run of each kept.
/// `benches/nal.rs` measures a build's own kernel, and takes two runs to
/// set one against the other; this is the one table of both.
///
/// It holds the kernels to one answer and to nothing else: a time is no
/// law. The search alone (`codes`); the split of a stream that runs by it,
/// counted as the rewrite counts it (`units`); and the whole rewrite as a
/// muxer makes it, counted and then written into room of that size
/// (`rewrite`). Over payload that holds no code, the bytes each kernel
/// passes slowest, and streams of units from a megabyte to four bytes, of
/// one length and of lengths from one byte to twice that.
///
/// ```sh
/// cargo test -p mediaspine --release --lib the_kernels_timed -- --ignored --nocapture
/// ```
#[cfg(all(
  feature = "std",
  target_arch = "aarch64",
  target_endian = "little",
  not(miri)
))]
#[test]
#[ignore = "a measurement: run it by name, in release"]
fn the_kernels_timed_against_each_other() {
  use std::{format, hint::black_box, println, string::String, time::Instant};

  use crate::nal::annexb;

  /// `len` bytes of an encoder's payload: every value, after two zeros
  /// none below four, and the last no zero.
  fn payload(len: usize, noise: &mut Noise, out: &mut Vec<u8>) {
    let mut zeros = 0;
    for index in 0..len {
      let mut byte = noise.byte();
      if zeros >= 2 && byte < 4 {
        byte = 4;
      }
      if index + 1 == len {
        byte |= 0x80;
      }
      zeros = if byte == 0 { zeros + 1 } else { 0 };
      out.push(byte);
    }
  }

  /// A megabyte of units behind four-byte start codes: each of `unit`
  /// bytes, or of one byte to twice that where `varied`.
  fn stream(unit: usize, varied: bool) -> Vec<u8> {
    let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::new();
    while out.len() < 1 << 20 {
      out.extend_from_slice(&[0, 0, 0, 1]);
      let len = if varied {
        1 + (noise.next() as usize % (2 * unit))
      } else {
        unit
      };
      payload(len, &mut noise, &mut out);
    }
    out
  }

  /// The bytes `bytes`' rewrite takes, its units split by `kernel`.
  fn counted(bytes: &[u8], kernel: Kernel) -> usize {
    let units = annexb::units_by(bytes, StartCodes::by(bytes, kernel));
    annexb::length_prefixed_len(units).expect("counted")
  }

  /// `bytes` rewritten into `room`, counted first: the bytes written.
  fn rewritten(bytes: &[u8], kernel: Kernel, room: &mut [u8]) -> usize {
    let need = counted(bytes, kernel);
    let units = annexb::units_by(bytes, StartCodes::by(bytes, kernel));
    annexb::write_length_prefixed(units, &mut room[..need]).expect("written")
  }

  assert!(neon_available(), "NEON is every aarch64 machine's");
  type Count = fn(&[u8], &mut [u8]) -> usize;
  let counts: [Count; 6] = [
    |bytes, _| StartCodes::by(bytes, Kernel::Scalar).count(),
    |bytes, _| StartCodes::by(bytes, Kernel::Neon).count(),
    |bytes, _| counted(bytes, Kernel::Scalar),
    |bytes, _| counted(bytes, Kernel::Neon),
    |bytes, room| rewritten(bytes, Kernel::Scalar, room),
    |bytes, room| rewritten(bytes, Kernel::Neon, room),
  ];

  let mut cases: Vec<(String, Vec<u8>)> = Vec::new();
  for len in [1_usize << 10, 1 << 16, 1 << 20] {
    let mut bytes = Vec::new();
    payload(len, &mut Noise(0xA076_1D64_78BD_642F), &mut bytes);
    cases.push((format!("payload, {len} bytes"), bytes));
  }
  let repeated =
    |pattern: &[u8]| -> Vec<u8> { pattern.iter().copied().cycle().take(1 << 16).collect() };
  cases.push(("zeros".into(), repeated(&[0])));
  cases.push(("ones".into(), repeated(&[1])));
  cases.push(("00 01 repeated".into(), repeated(&[0, 1])));
  cases.push(("FF 00 01 repeated".into(), repeated(&[0xFF, 0, 1])));
  for varied in [false, true] {
    for unit in [1_usize << 20, 1_400, 256, 64, 32, 16, 4] {
      let lengths = if varied { "about" } else { "of" };
      cases.push((
        format!("units {lengths} {unit} bytes"),
        stream(unit, varied),
      ));
    }
  }

  println!(
    "{:<26} {:>7} {:>7} {:>7}  {:>7} {:>7} {:>7}  {:>7} {:>7} {:>7}",
    "GiB/s, the fastest of 30",
    "codes",
    "by NEON",
    "gain",
    "units",
    "by NEON",
    "gain",
    "rewrite",
    "by NEON",
    "gain"
  );
  for (name, bytes) in &cases {
    // A rewrite is no longer than its stream and a byte a code of three.
    let mut room = vec![0_u8; bytes.len() + bytes.len() / 3 + 1];
    let answers = [
      counts[0](bytes, &mut room),
      counts[2](bytes, &mut room),
      counts[4](bytes, &mut room),
    ];
    // Some 16 MiB a run, so that a run outlasts the clock's grain.
    let passes = ((16 << 20) / bytes.len()).max(1);
    let mut best = [f64::MAX; 6];
    for _ in 0..30 {
      for (index, count) in counts.iter().enumerate() {
        let start = Instant::now();
        for _ in 0..passes {
          assert_eq!(
            count(black_box(bytes), &mut room),
            answers[index / 2],
            "{name}"
          );
        }
        best[index] = best[index].min(start.elapsed().as_secs_f64() / passes as f64);
      }
    }
    let rate = |spent: f64| bytes.len() as f64 / spent / (1_u64 << 30) as f64;
    let mut line = format!("{name:<26}");
    for pair in best.chunks(2) {
      line += &format!(
        " {:>7.2} {:>7.2} {:>6.2}x ",
        rate(pair[0]),
        rate(pair[1]),
        pair[0] / pair[1]
      );
    }
    println!("{}", line.trim_end());
  }
}
