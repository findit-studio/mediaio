//! H.264's `AVCDecoderConfigurationRecord`.

use super::{
  super::{
    annexb::{self, Units},
    sets::SetCodec,
  },
  Fed, Field, Frame, Group, Put, RecordError, ShortBuffer, Sink, Stop, UnitKind,
  bits::Bits,
  identified,
};

/// H.264's NAL unit types the record keeps (H.264, Table 7-1).
const SPS: u8 = 7;
const PPS: u8 = 8;
const SPS_EXTENSION: u8 = 13;

/// An SEI unit (H.264, Table 7-1), which the record holds no place for.
const SEI: u8 = 6;

/// The most of each a record counts: its SPSs in five bits, its PPSs and
/// its SPS extensions in eight (`avc.c` 75–76, 83–84, 91–92).
const SPS_MOST: usize = 31;
const PPS_MOST: usize = 255;
const SPS_EXTENSION_MOST: usize = 255;

/// The profiles whose SPS holds no chroma format and no bit depths, and
/// whose record ends at its PPSs (14496-15, 5.3.3.1.2; `avc.c` 122).
const PLAIN_PROFILES: [u8; 3] = [66, 77, 88];

/// The profiles whose SPS writes `chroma_format_idc` and the bit depths, as
/// H.264 lists them (7.3.2.1.1): `ff_avc_decode_sps`'s (`avc.c` 226–230),
/// and 135, which FFmpeg's writer leaves out and writes the record of as
/// 4:2:0 at 8 bits, whatever the SPS says — a row of [the module](super)'s
/// table.
const HIGH_PROFILES: [u8; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

/// The header of a unit the record keeps (H.264, 7.3.1), its byte
/// `first`, as 7.4.1 requires it: a `forbidden_zero_bit` of 0, which
/// FFmpeg's parser drops a unit of (`h2645_parse.c` 452–453), and a
/// `nal_ref_idc` not 0, as of every SPS, PPS and SPS extension. Its field,
/// where it is not.
const fn header(first: u8) -> Result<(), Field> {
  if first & 0x80 != 0 {
    Err(Field::ForbiddenZeroBit)
  } else if first & 0x60 == 0 {
    Err(Field::NalRefIdc)
  } else {
    Ok(())
  }
}

/// The kind of unit the record keeps `unit` as, by its first byte's
/// `nal_unit_type`; `None` for a unit it leaves out, an empty one among
/// them.
fn kind(unit: &[u8]) -> Option<UnitKind> {
  match unit.first()? & 0x1F {
    SPS => Some(UnitKind::Sps),
    PPS => Some(UnitKind::Pps),
    SPS_EXTENSION => Some(UnitKind::SpsExtension),
    _ => None,
  }
}

/// The chroma format and the bit depths less 8 of a record's first SPS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Format {
  chroma: u8,
  luma: u8,
  chroma_depth: u8,
}

/// H.264's `AVCDecoderConfigurationRecord` (ISO/IEC 14496-15, 5.3.3.1), of
/// an Annex B configuration: what `avcC` holds, and Matroska's CodecPrivate
/// and FLV's sequence header for H.264.
///
/// As `ff_isom_write_avcc` writes it (`libavformat/avc.c` 32–143 in FFmpeg
/// 9.0.2):
///
/// - the version, 1; the first SPS's profile, constraint flags and level,
///   its three bytes after its header; a length size of four bytes;
/// - every SPS (NAL unit type 7), in the configuration's order, each behind
///   its 16-bit length, and every PPS (type 8) so;
/// - and, where the first SPS's profile is none of 66, 77 and 88, its
///   chroma format and bit depths, and every SPS extension (type 13).
///
/// Units of any other type are left out, an SEI unit among them, which is
/// said ([`sei_dropped`](Self::sei_dropped)). The chroma format and the bit
/// depths are read of the first SPS alone, and only of a profile whose SPS
/// writes them (H.264, 7.3.2.1.1): of any other they are 4:2:0 at 8 bits
/// (`avc.c` 226–258). Profile 135 is among the first, as H.264 lists it,
/// where FFmpeg's writer counts it among the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Avcc<'a> {
  config: &'a [u8],
  /// The first SPS's profile, constraint flags and level.
  head: [u8; 3],
  sps: Group,
  pps: Group,
  extensions: Group,
  /// The chroma format and bit depths, where the record holds them.
  format: Option<Format>,
  /// Whether an SEI unit was left out.
  sei_dropped: bool,
}

impl<'a> Avcc<'a> {
  /// The record of the Annex B configuration `config`, or what refuses it.
  /// Nothing is allocated.
  ///
  /// Refused: a configuration that does not open on a start code
  /// ([`RecordError::NotAnnexB`]); one of no SPS or no PPS
  /// ([`RecordError::Missing`]); one of more than 31 SPSs, 255 PPSs or 255
  /// SPS extensions ([`RecordError::TooMany`]); a unit of those kinds of
  /// more than 65 535 bytes ([`RecordError::UnitTooLong`]), or whose header
  /// H.264 does not allow — a `forbidden_zero_bit` of 1, a `nal_ref_idc` of
  /// 0 ([`RecordError::Invalid`]); a first SPS
  /// that ends before its level, or before the chroma format and bit depths
  /// its profile writes ([`RecordError::Truncated`]), or whose chroma
  /// format is past 3 or bit depth past 14 ([`RecordError::Invalid`]); a
  /// parameter set that ends before its identifiers
  /// ([`RecordError::Unidentified`]), one of two of an identifier that differ
  /// ([`RecordError::Conflicting`]), and one that names an SPS the
  /// configuration does not hold ([`RecordError::Unresolved`]).
  pub fn of(config: &'a [u8]) -> Result<Self, RecordError> {
    if !annexb::opens_on_start_code(config) {
      return Err(RecordError::NotAnnexB);
    }
    let (mut sps, mut pps, mut extensions) = (Group::default(), Group::default(), Group::default());
    let mut first: Option<&[u8]> = None;
    let mut sei_dropped = false;
    for unit in annexb::units(config) {
      sei_dropped |= unit.first().is_some_and(|&first| first & 0x1F == SEI);
      if let (Some(kind), Some(&first)) = (kind(unit), unit.first()) {
        header(first).map_err(|field| RecordError::Invalid { kind, field })?;
      }
      match kind(unit) {
        Some(UnitKind::Sps) => {
          sps.add(unit, UnitKind::Sps, SPS_MOST)?;
          first.get_or_insert(unit);
        }
        Some(UnitKind::Pps) => pps.add(unit, UnitKind::Pps, PPS_MOST)?,
        Some(UnitKind::SpsExtension) => {
          extensions.add(unit, UnitKind::SpsExtension, SPS_EXTENSION_MOST)?
        }
        _ => {}
      }
    }
    let first = first.ok_or(RecordError::Missing(UnitKind::Sps))?;
    if pps.count == 0 {
      return Err(RecordError::Missing(UnitKind::Pps));
    }
    // The header, then `profile_idc`, the constraint flags and `level_idc`.
    let &[_, profile, constraints, level, ..] = first else {
      return Err(RecordError::Truncated(UnitKind::Sps));
    };
    let format = if PLAIN_PROFILES.contains(&profile) {
      None
    } else {
      Some(Self::format(first, profile).map_err(|stop| stop.of(UnitKind::Sps))?)
    };
    identified::check(
      SetCodec::Avc,
      annexb::units(config).filter_map(|unit| Some((kind(unit)?, unit))),
    )?;
    Ok(Self {
      config,
      head: [profile, constraints, level],
      sps,
      pps,
      extensions,
      format,
      sei_dropped,
    })
  }

  /// Whether the configuration holds an SEI unit (type 6), which the record
  /// has no place for: for the caller to say so, a decoder handed the record
  /// alone knowing nothing of it.
  pub const fn sei_dropped(&self) -> bool {
    self.sei_dropped
  }

  /// The chroma format and bit depths of the SPS `sps`, of `profile`
  /// (H.264, 7.3.2.1.1): read where the profile writes them, and 4:2:0 at
  /// 8 bits where it does not.
  fn format(sps: &[u8], profile: u8) -> Result<Format, Stop> {
    if !HIGH_PROFILES.contains(&profile) {
      return Ok(Format {
        chroma: 1,
        luma: 0,
        chroma_depth: 0,
      });
    }
    let mut bits = Bits::new(&sps[1..]);
    // profile_idc, the constraint flags, level_idc.
    bits.skip(24)?;
    bits.ue()?; // seq_parameter_set_id
    let chroma = bits.ue()?;
    if chroma > 3 {
      return Err(Stop::Invalid(Field::ChromaFormat));
    }
    if chroma == 3 {
      bits.skip(1)?; // separate_colour_plane_flag
    }
    let mut depth = || match bits.ue()? {
      // bit_depth_luma_minus8 and bit_depth_chroma_minus8: 0 to 6.
      depth @ 0..=6 => Ok(depth as u8),
      _ => Err(Stop::Invalid(Field::BitDepth)),
    };
    let luma = depth()?;
    let chroma_depth = depth()?;
    Ok(Format {
      chroma: chroma as u8,
      luma,
      chroma_depth,
    })
  }

  /// The record's bytes, exactly: what [`write`](Self::write) writes.
  pub const fn len(&self) -> usize {
    // The six bytes before the SPSs, and the PPSs' count.
    let plain = 6 + self.sps.bytes + 1 + self.pps.bytes;
    match self.format {
      // The chroma format, the two bit depths and the extensions' count.
      Some(_) => plain + 4 + self.extensions.bytes,
      None => plain,
    }
  }

  /// Whether the record holds no byte: never, a record holding its six
  /// bytes and a parameter set of each kind at the least.
  pub const fn is_empty(&self) -> bool {
    false
  }

  /// Writes the record into the first [`len`](Self::len) bytes of `out`,
  /// and answers that length. Nothing is allocated, and nothing of `out`
  /// past those bytes is touched.
  pub fn write(&self, out: &mut [u8]) -> Result<usize, ShortBuffer> {
    let len = self.len();
    let mut put = Put::new(out, len)?;
    self.put(&mut put);
    debug_assert!(put.is_full());
    Ok(len)
  }

  /// Hands `sink` the record's bytes, in order and in runs: the bytes
  /// [`write`](Self::write) writes, [`len`](Self::len) of them, for a
  /// caller that folds or compares a record it does not hold. Nothing is
  /// allocated.
  pub fn feed(&self, sink: impl FnMut(&[u8])) {
    self.put(&mut Fed(sink));
  }

  /// Whether `other` writes the record this does, byte for byte: of two
  /// configurations that differ in what a record does not hold — the
  /// length of a start code, the zeros after a unit, a unit it leaves out
  /// — as of two that are one. Nothing is allocated.
  pub fn same_record(&self, other: &Self) -> bool {
    // The most a record frames: its six bytes, the PPSs' count, and the
    // four before the SPS extensions.
    let frame = |record: &Self| Frame::<11>::of(|frame| record.put(frame));
    frame(self).as_bytes() == frame(other).as_bytes() && self.units().eq(other.units())
  }

  /// The units the record holds, in its order: the SPSs, the PPSs, and the
  /// SPS extensions where it writes them. Nothing is allocated.
  pub fn units(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
    [
      Some(UnitKind::Sps),
      Some(UnitKind::Pps),
      self.format.map(|_| UnitKind::SpsExtension),
    ]
    .into_iter()
    .flatten()
    .flat_map(move |kept| self.stated().filter(move |unit| kind(unit) == Some(kept)))
  }

  /// The record, into `put`.
  fn put(&self, put: &mut impl Sink) {
    let [profile, constraints, level] = self.head;
    put.u8(1); // configurationVersion
    put.u8(profile);
    put.u8(constraints);
    put.u8(level);
    put.u8(0xFF); // reserved, and lengthSizeMinusOne 3
    put.u8(0xE0 | self.sps.count as u8);
    self.group(put, UnitKind::Sps);
    put.u8(self.pps.count as u8);
    self.group(put, UnitKind::Pps);
    if let Some(format) = self.format {
      put.u8(0xFC | format.chroma);
      put.u8(0xF8 | format.luma);
      put.u8(0xF8 | format.chroma_depth);
      put.u8(self.extensions.count as u8);
      self.group(put, UnitKind::SpsExtension);
    }
  }

  /// Every unit of `kept`, in the configuration's order, each behind its
  /// 16-bit length.
  fn group(&self, put: &mut impl Sink, kept: UnitKind) {
    for unit in self.stated() {
      if kind(unit) == Some(kept) {
        put.unit(unit);
      }
    }
  }

  /// The configuration's units, kept or left out.
  fn stated(&self) -> Units<'a> {
    annexb::units(self.config)
  }
}
