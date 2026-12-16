//! The bits of a NAL unit's RBSP, read in place.

use super::{Field, Stop};

/// The bits of a NAL unit's payload, most significant first, each emulation
/// prevention byte — a `03` after two zero bytes — dropped as it is met
/// (H.264 7.4.1; H.265 7.4.2.3; H.266 7.4.2.3), as
/// `ff_nal_unit_extract_rbsp` drops it (`libavformat/nal.c` 163–193 in
/// FFmpeg 9.0.2). Nothing is copied: the unit is read where it lies.
///
/// A read past the unit's last byte is [`Stop::Truncated`], and reads
/// nothing.
pub(super) struct Bits<'a> {
  /// The bytes not yet taken into `held`.
  rest: &'a [u8],
  /// The zero bytes taken in a row, toward an emulation prevention.
  zeros: u8,
  /// The bits taken and not yet read: the low `count` of it.
  held: u64,
  count: u32,
}

impl<'a> Bits<'a> {
  /// The bits of `payload`: a unit's bytes after its header, which holds no
  /// emulation prevention.
  pub(super) const fn new(payload: &'a [u8]) -> Self {
    Self {
      rest: payload,
      zeros: 0,
      held: 0,
      count: 0,
    }
  }

  /// The next byte of the RBSP.
  fn byte(&mut self) -> Option<u8> {
    loop {
      let (&byte, rest) = self.rest.split_first()?;
      self.rest = rest;
      if byte == 3 && self.zeros >= 2 {
        // An emulation prevention: no part of the RBSP, and no zero.
        self.zeros = 0;
        continue;
      }
      self.zeros = if byte == 0 {
        self.zeros.saturating_add(1)
      } else {
        0
      };
      return Some(byte);
    }
  }

  /// `count` bits, at most 32.
  pub(super) fn bits(&mut self, count: u32) -> Result<u32, Stop> {
    debug_assert!(count <= 32);
    while self.count < count {
      let byte = self.byte().ok_or(Stop::Truncated)?;
      // At most 7 bits held before a byte is taken, 39 after the last.
      self.held = (self.held << 8) | u64::from(byte);
      self.count += 8;
    }
    self.count -= count;
    let mask = (1_u64 << count) - 1;
    Ok(((self.held >> self.count) & mask) as u32)
  }

  /// One bit.
  pub(super) fn flag(&mut self) -> Result<bool, Stop> {
    Ok(self.bits(1)? == 1)
  }

  /// `count` bits, read and dropped.
  pub(super) fn skip(&mut self, mut count: u64) -> Result<(), Stop> {
    while count > 0 {
      let step = count.min(32) as u32;
      self.bits(step)?;
      count -= u64::from(step);
    }
    Ok(())
  }

  /// The bits up to the next byte's first, dropped: the bits held are the
  /// rest of the byte last taken.
  pub(super) fn align(&mut self) {
    self.count -= self.count % 8;
  }

  /// An unsigned Exp-Golomb value, `ue(v)`: its leading zero bits, a one,
  /// and as many bits again (H.264 9.1; H.265 9.2; H.266 9.2). A code of
  /// more than 31 leading zeros is no value of 32 bits, and no value the
  /// standards write.
  pub(super) fn ue(&mut self) -> Result<u32, Stop> {
    let mut zeros = 0;
    while !self.flag()? {
      zeros += 1;
      if zeros > 31 {
        return Err(Stop::Invalid(Field::ExpGolomb));
      }
    }
    Ok(((1_u64 << zeros) - 1 + u64::from(self.bits(zeros)?)) as u32)
  }

  /// A signed Exp-Golomb value, `se(v)`, read and dropped: an unsigned
  /// code's bits.
  pub(super) fn skip_se(&mut self) -> Result<(), Stop> {
    self.ue().map(drop)
  }

  /// `count` unsigned Exp-Golomb values, read and dropped.
  pub(super) fn skip_ue(&mut self, count: u32) -> Result<(), Stop> {
    for _ in 0..count {
      self.ue()?;
    }
    Ok(())
  }
}
