//! The laws of the Annex B split and of the rewrite behind lengths: the
//! split against FFmpeg's own, read a second time a byte at a time, and the
//! rewrite's two passes against each other.

use std::{vec, vec::Vec};

use super::*;

/// FFmpeg's split, read of its source a byte at a time and with no search
/// of this crate's (`nal_parse_units` and `ff_nal_find_startcode`,
/// `libavformat/nal.c` 31–111 in FFmpeg 9.0.2): what [`units`] is held to.
fn reference(bytes: &[u8]) -> Vec<&[u8]> {
  // `nal_find_startcode_internal`, then `ff_nal_find_startcode`'s step
  // back onto a zero before the code: the code is `00 00 01` with a byte
  // after it, so none begins in the last three bytes.
  fn code(bytes: &[u8], from: usize) -> usize {
    let found = (from..bytes.len().saturating_sub(3))
      .find(|&at| bytes[at] == 0 && bytes[at + 1] == 0 && bytes[at + 2] == 1)
      .unwrap_or(bytes.len());
    if from < found && found < bytes.len() && bytes[found - 1] == 0 {
      found - 1
    } else {
      found
    }
  }
  let mut units = Vec::new();
  let mut start = code(bytes, 0);
  loop {
    // `while (!*(nal_start++));`, bounded by the stream.
    while start < bytes.len() {
      let byte = bytes[start];
      start += 1;
      if byte != 0 {
        break;
      }
    }
    if start >= bytes.len() {
      return units;
    }
    let end = code(bytes, start);
    let mut size = end - start;
    while size > 0 && bytes[start + size - 1] == 0 {
      size -= 1;
    }
    units.push(&bytes[start..start + size]);
    start = end;
  }
}

/// xorshift64*, from a seed.
struct Noise(u64);

impl Noise {
  fn next(&mut self) -> u64 {
    self.0 ^= self.0 >> 12;
    self.0 ^= self.0 << 25;
    self.0 ^= self.0 >> 27;
    self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
  }
}

fn split(bytes: &[u8]) -> Vec<&[u8]> {
  units(bytes).collect()
}

#[test]
fn a_stream_of_no_start_code_holds_no_unit() {
  assert!(split(&[]).is_empty());
  assert!(split(&[0x67, 0x42, 0x00, 0x1F]).is_empty());
  assert!(split(&[0, 0, 0, 0, 0, 0]).is_empty());
}

#[test]
fn a_unit_runs_from_its_start_code_to_the_next() {
  let stream = [0, 0, 0, 1, 0x67, 0xAA, 0, 0, 1, 0x68, 0xBB, 0xCC];
  assert_eq!(split(&stream), [&[0x67, 0xAA][..], &[0x68, 0xBB, 0xCC]]);
}

#[test]
fn what_lies_before_the_first_start_code_is_dropped() {
  let stream = [0xDE, 0xAD, 0, 0, 1, 0x41, 0x9A];
  assert_eq!(split(&stream), [&[0x41, 0x9A][..]]);
}

#[test]
fn a_unit_loses_the_zeros_it_ends_in() {
  // Its own trailing zeros, and the next code's leading ones, alike.
  let stream = [0, 0, 1, 0x65, 0x88, 0, 0, 0, 0, 0, 1, 0x41, 0x9A, 0, 0];
  assert_eq!(split(&stream), [&[0x65, 0x88][..], &[0x41, 0x9A]]);
}

#[test]
fn a_start_code_in_the_last_three_bytes_is_no_start_code() {
  // `00 00 01` with nothing after it stays in the unit before it.
  let stream = [0, 0, 1, 0x65, 0x88, 0, 0, 1];
  assert_eq!(split(&stream), [&[0x65, 0x88, 0, 0, 1][..]]);
  // And a stream that is nothing else holds no unit.
  assert!(split(&[0, 0, 1]).is_empty());
  assert!(split(&[0, 0, 0, 1]).is_empty());
}

#[test]
fn two_start_codes_with_nothing_between_them_hold_an_empty_unit() {
  let stream = [0, 0, 1, 0, 0, 1, 0x41, 0x9A];
  assert_eq!(split(&stream), [&[][..], &[0x41, 0x9A]]);
}

#[test]
fn a_one_inside_a_unit_is_its_own() {
  // `00 01` is no start code, nor `01 00 01`.
  let stream = [0, 0, 1, 0x65, 0, 1, 1, 0, 1, 0x80];
  assert_eq!(split(&stream), [&[0x65, 0, 1, 1, 0, 1, 0x80][..]]);
}

#[test]
fn the_split_is_fused() {
  let mut found = units(&[0, 0, 1, 0x65]);
  assert_eq!(found.next(), Some(&[0x65][..]));
  assert_eq!(found.next(), None);
  assert_eq!(found.next(), None);
}

/// Every stream of up to nine bytes over the three bytes a split tells
/// apart — a zero, a one, and any other — is split as FFmpeg splits it; of
/// up to six under Miri, which interprets every instruction.
#[test]
fn every_short_stream_is_split_as_ffmpeg_splits_it() {
  const ALPHABET: [u8; 3] = [0, 1, 0x65];
  let mut stream = [0_u8; 9];
  let longest = if cfg!(miri) { 6 } else { stream.len() };
  for len in 0..=longest {
    for mut code in 0..3_usize.pow(len as u32) {
      for byte in &mut stream[..len] {
        *byte = ALPHABET[code % 3];
        code /= 3;
      }
      let stream = &stream[..len];
      assert_eq!(split(stream), reference(stream), "of {stream:02X?}");
    }
  }
}

/// Long streams of zeros, ones and noise, start codes dense in them, are
/// split as FFmpeg splits them: past the search's vector step, where a
/// kernel hands over to another.
#[test]
fn long_streams_are_split_as_ffmpeg_splits_them() {
  let mut noise = Noise(0x9E37_79B9_7F4A_7C15);
  for round in 0..if cfg!(miri) { 30 } else { 400 } {
    let len = (noise.next() % 700) as usize;
    // From mostly zeros to mostly noise, by the round.
    let zeros = 2 + round % 7;
    let stream: Vec<u8> = (0..len)
      .map(|_| match noise.next() % 10 {
        draw if draw < zeros => 0,
        draw if draw < zeros + 2 => 1,
        _ => (noise.next() >> 56) as u8,
      })
      .collect();
    assert_eq!(split(&stream), reference(&stream), "round {round}");
  }
}

#[test]
fn a_configuration_opens_on_a_start_code_of_three_bytes_or_four() {
  assert!(opens_on_start_code(&[0, 0, 1, 0x67]));
  assert!(opens_on_start_code(&[0, 0, 0, 1, 0x67]));
  assert!(opens_on_start_code(&[0, 0, 1]));
  assert!(!opens_on_start_code(&[0, 0, 0, 0, 1, 0x67]));
  assert!(!opens_on_start_code(&[1, 0x64, 0, 0x1F]));
  assert!(!opens_on_start_code(&[0, 0]));
  assert!(!opens_on_start_code(&[]));
}

#[test]
fn each_unit_is_written_behind_its_length() {
  let stream = [0, 0, 0, 1, 0x67, 0xAA, 0, 0, 1, 0, 0, 1, 0x68, 0xBB, 0xCC];
  let len = length_prefixed_len(units(&stream)).unwrap();
  let mut out = vec![0xEE_u8; len + 3];
  assert_eq!(write_length_prefixed(units(&stream), &mut out), Ok(len));
  assert_eq!(
    out,
    [
      0, 0, 0, 2, 0x67, 0xAA, // the first unit
      0, 0, 0, 0, // the empty one: a length of zero
      0, 0, 0, 3, 0x68, 0xBB, 0xCC, // the last
      0xEE, 0xEE, 0xEE, // and nothing past them touched
    ]
  );
}

#[test]
fn a_stream_of_no_unit_is_rewritten_as_nothing() {
  assert_eq!(length_prefixed_len(units(&[0x67, 0x42])), Ok(0));
  assert_eq!(write_length_prefixed(units(&[0x67, 0x42]), &mut []), Ok(0));
}

/// The first pass counts what the second writes, to the byte, of every
/// stream: a buffer of that size is filled, and one a byte shorter is
/// refused by name.
#[test]
fn the_size_counted_is_the_size_written() {
  let mut noise = Noise(0xD1B5_4A32_D192_ED03);
  for round in 0..if cfg!(miri) { 30 } else { 300 } {
    let len = (noise.next() % 300) as usize;
    let stream: Vec<u8> = (0..len)
      .map(|_| match noise.next() % 8 {
        0..=3 => 0,
        4 | 5 => 1,
        _ => (noise.next() >> 56) as u8,
      })
      .collect();
    let need = length_prefixed_len(units(&stream)).unwrap();
    let mut out = vec![0_u8; need];
    assert_eq!(
      write_length_prefixed(units(&stream), &mut out),
      Ok(need),
      "round {round}"
    );
    // What was written reads back as the units, each behind its length.
    let mut rest = &out[..];
    for unit in units(&stream) {
      let (length, after) = rest.split_at(LENGTH_BYTES);
      assert_eq!(length, (unit.len() as u32).to_be_bytes());
      assert_eq!(&after[..unit.len()], unit);
      rest = &after[unit.len()..];
    }
    assert!(rest.is_empty());
    if need > 0 {
      let short = &mut out[..need - 1];
      assert!(matches!(
        write_length_prefixed(units(&stream), short),
        Err(LengthPrefixError::ShortBuffer { have, .. }) if have == need - 1
      ));
    }
  }
}

/// **Units behind lengths are read back as they were written**, of every size
/// of length, an empty one among them, and as far as each fits: one cut short,
/// in its length or past it, is not read, nor is what follows it.
///
/// PLANT: the length read little-endian; four bytes taken for every size; a
/// unit past the end given as far as it goes.
#[test]
fn units_behind_lengths_are_read_as_far_as_each_fits() {
  let units: [&[u8]; 4] = [&[0x67, 0xAA], &[], &[0x68; 200], &[0x65, 0, 0, 1, 7]];
  for size in [
    LengthSize::One,
    LengthSize::Two,
    LengthSize::Three,
    LengthSize::Four,
  ] {
    let mut bytes = Vec::new();
    let mut ends = vec![];
    for unit in units {
      bytes.extend_from_slice(&(unit.len() as u32).to_be_bytes()[4 - size.bytes()..]);
      bytes.extend_from_slice(unit);
      ends.push(bytes.len());
    }
    for len in 0..=bytes.len() {
      let whole = ends.iter().filter(|&&end| end <= len).count();
      let read: Vec<_> = prefixed_units(&bytes[..len], size).collect();
      assert_eq!(read, units[..whole], "{size:?}, {len} bytes");
    }
  }
  // A length of two bytes, its first one read first.
  let long = [&[1, 2][..], &[9; 258]].concat();
  let read: Vec<_> = prefixed_units(&long, LengthSize::Two).collect();
  assert_eq!(read, [&[9; 258][..]]);
}

/// A caller that leaves units out hands both passes what is left: the
/// parameter sets an `hvc1` sample may not hold.
#[test]
fn units_left_out_are_left_out_of_both_passes() {
  // A VPS, an SPS, a PPS and a slice, by their HEVC unit types.
  let stream = [
    0, 0, 0, 1, 0x40, 0x01, 0xAA, // VPS, 32
    0, 0, 0, 1, 0x42, 0x01, 0xBB, // SPS, 33
    0, 0, 0, 1, 0x44, 0x01, 0xCC, // PPS, 34
    0, 0, 1, 0x26, 0x01, 0xDD, 0xEE, // an IDR slice, 19
  ];
  let kept = || units(&stream).filter(|unit| !matches!((unit[0] >> 1) & 0x3F, 32..=34));
  let len = length_prefixed_len(kept()).unwrap();
  let mut out = vec![0_u8; len];
  assert_eq!(write_length_prefixed(kept(), &mut out), Ok(len));
  assert_eq!(out, [0, 0, 0, 4, 0x26, 0x01, 0xDD, 0xEE]);
}

#[test]
fn a_short_buffer_names_what_the_rewrite_takes() {
  let stream = [0, 0, 1, 0x65, 0x88];
  let mut out = [0_u8; 5];
  assert_eq!(
    write_length_prefixed(units(&stream), &mut out),
    Err(LengthPrefixError::ShortBuffer { need: 6, have: 5 })
  );
}
