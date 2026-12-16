//! An Annex B stream's NAL units, and the same units behind lengths.
//!
//! H.264, HEVC and VVC write a NAL unit stream two ways. Annex B sets a
//! start code, `00 00 01`, before each unit (Rec. ITU-T H.264 Annex B;
//! H.265 Annex B; H.266 Annex B). ISO/IEC 14496-15 sets the unit's length
//! before it instead (4.3.2, 5.3.2, 8.3.2), which is what an MP4 sample, a
//! Matroska block and an FLV tag hold. [`units`] reads the first;
//! [`write_length_prefixed`] writes the second, and [`prefixed_units`] reads
//! it.
//!
//! # The split
//!
//! [`units`] finds what libavformat's Annex B splitter finds
//! (`nal_parse_units` and `ff_nal_find_startcode`, `libavformat/nal.c`
//! 31–111 in FFmpeg 9.0.2), so that a stream rewritten here is the stream
//! FFmpeg's own muxers would have written, byte for byte:
//!
//! - **A start code is `00 00 01` with a byte after it.** One in the
//!   stream's last three bytes is no start code: it stays in the unit
//!   before it.
//! - **What lies before the first start code is dropped**, and a stream of
//!   no start code holds no unit.
//! - **A unit runs from its start code to the next**, less the zero bytes
//!   it ends in — the next code's own leading zeros among them.
//! - **A unit may be empty**: two start codes with nothing but zeros
//!   between them. It is still a unit, and is written as a length of zero.
//!
//! # The rewrite
//!
//! Two passes, and nothing allocated by either. [`length_prefixed_len`]
//! answers the exact bytes the rewrite takes; the caller allocates that
//! once; [`write_length_prefixed`] writes into it. Each takes the units as
//! an iterator, so a caller that leaves some out — the parameter sets an
//! `hvc1` sample may not hold — filters [`units`] and hands what is left to
//! both.
//!
//! Each pass runs the start-code search once over the stream
//! ([`scan::start_codes`](super::scan::start_codes)), whatever the number
//! of its units; the copy is the rest of the work.

use core::iter::FusedIterator;

use super::{
  LengthSize,
  scan::{StartCodes, start_codes},
};

// The laws build their streams in a `Vec`, so they need an allocator.
#[cfg(all(test, any(feature = "std", feature = "alloc")))]
mod tests;

/// The bytes of the length written before each unit: four, the length
/// big-endian — `lengthSizeMinusOne` 3, the one size FFmpeg's writers
/// declare in a configuration record and write in a sample.
pub const LENGTH_BYTES: usize = 4;

/// Whether `bytes` open on a start code of three bytes or four: how a
/// writer tells an Annex B configuration from a record (`AV_RB24(data) ==
/// 1 || AV_RB32(data) == 1`; `avc.c` 44–45, `hevc.c` 1366, `vvc.c` 893).
#[cfg_attr(not(tarpaulin), inline)]
pub fn opens_on_start_code(bytes: &[u8]) -> bool {
  bytes.starts_with(&[0, 0, 1]) || bytes.starts_with(&[0, 0, 0, 1])
}

/// The NAL units of the Annex B stream `bytes`, in order, each read in
/// place ([the split](self#the-split)).
#[cfg_attr(not(tarpaulin), inline)]
pub fn units(bytes: &[u8]) -> Units<'_> {
  units_of(bytes, start_codes(bytes))
}

/// The units of `bytes`, whose start codes are `codes`.
#[cfg_attr(not(tarpaulin), inline)]
fn units_of<'a>(bytes: &'a [u8], mut codes: StartCodes<'a>) -> Units<'a> {
  let start = next_code(bytes, &mut codes).map(|(_, unit)| unit);
  Units {
    bytes,
    codes,
    start,
  }
}

/// [`units`], by a search of the caller's: how the search's laws time the
/// split by each kernel in one process (`scan/tests.rs`).
#[cfg(all(test, feature = "std", not(miri)))]
pub(crate) fn units_by<'a>(bytes: &'a [u8], codes: StartCodes<'a>) -> Units<'a> {
  units_of(bytes, codes)
}

/// The units [`units`] finds.
#[derive(Debug, Clone)]
pub struct Units<'a> {
  bytes: &'a [u8],
  /// The stream's start codes past the next unit's: the stream is searched
  /// once, for all of them.
  codes: StartCodes<'a>,
  /// Where the next unit begins, past its start code; `None` past the last.
  start: Option<usize>,
}

/// The NAL units of `bytes`, each behind its big-endian length of `size`
/// bytes, in order, each read in place: as far as each length fits, a unit of
/// no byte among them. FFmpeg's splitter refuses a packet whole at a length
/// that does not (`get_nalsize`, `h2645_parse.h` 130–148 in FFmpeg 9.0.2).
#[cfg_attr(not(tarpaulin), inline)]
pub fn prefixed_units(bytes: &[u8], size: LengthSize) -> impl Iterator<Item = &[u8]> + Clone {
  let mut rest = bytes;
  core::iter::from_fn(move || {
    let (prefix, after) = rest.split_at_checked(size.bytes())?;
    let len = prefix
      .iter()
      .fold(0_usize, |len, &byte| len << 8 | usize::from(byte));
    let (unit, after) = after.split_at_checked(len)?;
    rest = after;
    Some(unit)
  })
}

/// The next of `codes` that a unit follows: where the code begins in
/// `bytes`, and where its unit does. A code is `00 00 01` with a byte after
/// it: one in the stream's last three bytes is none, and no code follows
/// it.
#[cfg_attr(not(tarpaulin), inline)]
fn next_code(bytes: &[u8], codes: &mut StartCodes<'_>) -> Option<(usize, usize)> {
  let code = codes.next()?;
  let unit = code + 3;
  (unit < bytes.len()).then_some((code, unit))
}

impl<'a> Iterator for Units<'a> {
  type Item = &'a [u8];

  #[cfg_attr(not(tarpaulin), inline)]
  fn next(&mut self) -> Option<&'a [u8]> {
    let start = self.start?;
    let (end, next) = match next_code(self.bytes, &mut self.codes) {
      Some((code, unit)) => (code, Some(unit)),
      None => (self.bytes.len(), None),
    };
    self.start = next;
    // To the next code, less the zero bytes the unit ends in: the zeros a
    // longer code begins with are among them.
    let unit = &self.bytes[start..end];
    let zeros = unit.iter().rev().take_while(|&&byte| byte == 0).count();
    Some(&unit[..unit.len() - zeros])
  }
}

impl FusedIterator for Units<'_> {}

/// Why units are not written behind lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum LengthPrefixError {
  /// A unit holds more bytes than a four-byte length counts.
  #[error("a NAL unit of {len} bytes is longer than a four-byte length counts")]
  UnitTooLong {
    /// The unit's bytes.
    len: usize,
  },
  /// The units and their lengths together pass `usize`.
  #[error("the NAL units and their lengths together pass the address space")]
  TooLong,
  /// The buffer holds fewer bytes than the units and their lengths take.
  #[error("the buffer holds {have} bytes and the rewrite takes {need}")]
  ShortBuffer {
    /// The bytes the rewrite takes ([`length_prefixed_len`]).
    need: usize,
    /// The bytes the buffer holds.
    have: usize,
  },
}

/// The bytes `units` take with a four-byte length before each: exactly
/// what [`write_length_prefixed`] writes of them. Nothing is allocated.
///
/// Of [`units`] of a stream the sum cannot pass `usize`: each unit lies in
/// the stream behind a start code of three bytes at least, so the sum is at
/// most the stream's own bytes and one a unit.
pub fn length_prefixed_len<'a, I>(units: I) -> Result<usize, LengthPrefixError>
where
  I: IntoIterator<Item = &'a [u8]>,
{
  units.into_iter().try_fold(0_usize, |total, unit| {
    if u32::try_from(unit.len()).is_err() {
      return Err(LengthPrefixError::UnitTooLong { len: unit.len() });
    }
    total
      .checked_add(LENGTH_BYTES)
      .and_then(|total| total.checked_add(unit.len()))
      .ok_or(LengthPrefixError::TooLong)
  })
}

/// Writes each of `units` into `out` behind its four-byte length, and
/// answers the bytes written — [`length_prefixed_len`] of the same units.
/// Nothing is allocated, and nothing of `out` past those bytes is touched.
///
/// A buffer too short is refused where the unit that passes it is reached:
/// the units before it are written, and a caller that sized the buffer by
/// [`length_prefixed_len`] never sees it.
pub fn write_length_prefixed<'a, I>(units: I, out: &mut [u8]) -> Result<usize, LengthPrefixError>
where
  I: IntoIterator<Item = &'a [u8]>,
{
  let have = out.len();
  let mut written = 0_usize;
  for unit in units {
    let Ok(length) = u32::try_from(unit.len()) else {
      return Err(LengthPrefixError::UnitTooLong { len: unit.len() });
    };
    let end = written
      .checked_add(LENGTH_BYTES)
      .and_then(|end| end.checked_add(unit.len()))
      .ok_or(LengthPrefixError::TooLong)?;
    let Some(room) = out.get_mut(written..end) else {
      return Err(LengthPrefixError::ShortBuffer { need: end, have });
    };
    let (prefix, body) = room.split_at_mut(LENGTH_BYTES);
    prefix.copy_from_slice(&length.to_be_bytes());
    body.copy_from_slice(unit);
    written = end;
  }
  Ok(written)
}
