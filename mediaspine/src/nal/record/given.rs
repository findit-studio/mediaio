//! A configuration record that is there already, read for the units it holds:
//! one a file was read with, or that an encoder states itself.

use super::super::{LengthSize, annexb, sets::SetCodec};

/// The size of the lengths before the units of the packets the record
/// `record` of `codec` describes, and the units the record holds, in its
/// order, each read in place; `None` of one that is no record of `codec`, or
/// that ends inside a unit it counts. Nothing is allocated.
///
/// Read as FFmpeg's decoders read it (9.0.2): an `avcC` of seven bytes or
/// more and version 1, its SPSs and then its PPSs, and nothing past them —
/// the SPS extensions of a High profile's are read by none
/// (`ff_h264_decode_extradata`, `h264_parse.c` 466–524); an `hvcC` of 23
/// bytes or more and version 1, every array's units
/// (`ff_hevc_decode_extradata`, `hevc/parse.c` 79–146); and a `vvcC`, after
/// the version and flags of its MP4 box, whose reserved bits are 1, every
/// array's units behind its profile, tier and level
/// (`cbs_h266_split_fragment`, `cbs_h266.c` 252–331). A count past the
/// record's end is 0, as the zeros FFmpeg pads a buffer with read. What a unit
/// is, its own header says: an array's type is not held to it.
pub fn read(
  codec: SetCodec,
  record: &[u8],
) -> Option<(LengthSize, impl Iterator<Item = &[u8]> + Clone)> {
  let (size, arrays) = match codec {
    SetCodec::Avc => {
      let &[1, _, _, _, size, ref sets @ ..] = record else {
        return None;
      };
      if record.len() < 7 {
        return None;
      }
      (size & 3, Arrays::new(codec, 2, sets))
    }
    SetCodec::Hevc => {
      // Before the arrays, 23 bytes: the lengths' size at 21, the arrays'
      // count at 22.
      let (head, arrays) = record.split_first_chunk::<23>()?;
      if head[0] != 1 {
        return None;
      }
      (head[21] & 3, Arrays::new(codec, head[22], arrays))
    }
    SetCodec::Vvc => {
      let &[first, ref rest @ ..] = record else {
        return None;
      };
      if first & 0xF8 != 0xF8 {
        return None;
      }
      let rest = if first & 1 == 1 {
        past_profile_tier_level(rest)?
      } else {
        rest
      };
      let &[count, ref arrays @ ..] = rest else {
        return None;
      };
      (first >> 1 & 3, Arrays::new(codec, count, arrays))
    }
  };
  // Every unit it counts lies in it.
  let mut walk = arrays.clone();
  walk.by_ref().for_each(drop);
  walk
    .whole()
    .then_some((LengthSize::from_bytes(size + 1)?, arrays))
}

/// What a `vvcC` holds past its profile, tier and level, where
/// `ptl_present_flag` says it holds one (ISO/IEC 14496-15, 11.2.4.2.2), as
/// `cbs_h266_split_fragment` steps over it (`cbs_h266.c` 279–301).
fn past_profile_tier_level(rest: &[u8]) -> Option<&[u8]> {
  // ols_idx, num_sublayers, constant_frame_rate, chroma_format_idc; the bit
  // depth; num_bytes_constraint_info.
  let (&[_, layers, _, constraints], rest) = rest.split_first_chunk::<4>()?;
  let sub_layers = layers >> 4 & 7;
  // The profile and tier, the level, and the constraint information.
  let mut rest = rest.get(2 + usize::from(constraints & 0x3F)..)?;
  if sub_layers > 1 {
    // ptl_sublayer_level_present_flag, from the high bit down: a level each.
    let (&flags, levels) = rest.split_first()?;
    let present = flags & !(0xFF >> (sub_layers - 1));
    rest = levels.get(present.count_ones() as usize..)?;
  }
  let (&sub_profiles, rest) = rest.split_first()?;
  // The sub-profiles; the picture's width and height, and its frame rate.
  rest.get(4 * usize::from(sub_profiles) + 6..)
}

/// The units of a record's arrays, in order.
#[derive(Clone)]
struct Arrays<'a> {
  codec: SetCodec,
  /// The arrays after the one that is read.
  arrays: u8,
  /// The units left of that one.
  units: u16,
  rest: &'a [u8],
}

impl<'a> Arrays<'a> {
  const fn new(codec: SetCodec, arrays: u8, rest: &'a [u8]) -> Self {
    Self {
      codec,
      arrays,
      units: 0,
      rest,
    }
  }

  /// Whether every unit counted was read.
  const fn whole(&self) -> bool {
    self.arrays == 0 && self.units == 0
  }

  /// The next byte; 0 past the end.
  fn byte(&mut self) -> u8 {
    let Some((&byte, rest)) = self.rest.split_first() else {
      return 0;
    };
    self.rest = rest;
    byte
  }

  /// How many units the next array holds, read to its first.
  fn count(&mut self) -> u16 {
    let first = self.byte();
    match self.codec {
      // The SPSs', in five bits, and then the PPSs'.
      SetCodec::Avc if self.arrays == 2 => u16::from(first & 0x1F),
      SetCodec::Avc => u16::from(first),
      // VVC's DCI and OPI, one each, are not counted.
      SetCodec::Vvc if matches!(first & 0x1F, 12 | 13) => 1,
      SetCodec::Hevc | SetCodec::Vvc => u16::from_be_bytes([self.byte(), self.byte()]),
    }
  }
}

impl<'a> Iterator for Arrays<'a> {
  type Item = &'a [u8];

  fn next(&mut self) -> Option<&'a [u8]> {
    while self.units == 0 {
      if self.arrays == 0 {
        return None;
      }
      self.units = self.count();
      self.arrays -= 1;
    }
    // One behind a 16-bit length, as a packet of such is read: where it does
    // not fit, the record is read no further.
    let unit = annexb::prefixed_units(self.rest, LengthSize::Two).next()?;
    self.rest = &self.rest[LengthSize::Two.bytes() + unit.len()..];
    self.units -= 1;
    Some(unit)
  }
}
