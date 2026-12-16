//! Which parameter set a NAL unit is, and which it names: the identifiers
//! by which a picture reads its PPS, a PPS its SPS and an SPS its VPS.
//!
//! Each identifier lies before any field whose syntax depends on another
//! parameter set, so it is read of the unit alone, in place, and nothing is
//! allocated. A caller that holds a description's parameter sets can then
//! tell whether a packet carries every set its pictures read.

use core::fmt;

use super::{Avcc, Hvcc, UnitKind, Vvcc, bits::Bits};

/// A parameter set, by its kind and its identifier — `sps_seq_parameter_set_id`,
/// `pps_pic_parameter_set_id` and the like. A record's sets of one kind are
/// told apart by it; the kind is [`UnitKind::Vps`], [`UnitKind::Sps`],
/// [`UnitKind::Pps`], [`UnitKind::SpsExtension`] — by the SPS it extends —
/// or [`UnitKind::Dci`], of which a stream has one, 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SetRef {
  /// The kind of parameter set.
  pub kind: UnitKind,
  /// Its identifier.
  pub id: u8,
}

impl SetRef {
  const fn of(kind: UnitKind, id: u32) -> Self {
    Self { kind, id: id as u8 }
  }
}

impl fmt::Display for SetRef {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{} {}", self.kind, self.id)
  }
}

/// A unit that ends, or breaks its syntax, before the identifier it names a
/// parameter set by: an Exp-Golomb code of more than 31 leading zeros, or
/// an identifier past the range the standard gives it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("a NAL unit that ends or breaks its syntax before the parameter set it names")]
pub struct Unreadable;

/// The bits of `unit`'s payload, after its header of `header` bytes.
fn payload(unit: &[u8], header: usize) -> Result<Bits<'_>, Unreadable> {
  unit.get(header..).map(Bits::new).ok_or(Unreadable)
}

/// An unsigned Exp-Golomb identifier, at most `most`.
fn ue(bits: &mut Bits<'_>, most: u32) -> Result<u32, Unreadable> {
  bits.ue().ok().filter(|&id| id <= most).ok_or(Unreadable)
}

/// `count` bits, at most 32.
fn fixed(bits: &mut Bits<'_>, count: u32) -> Result<u32, Unreadable> {
  bits.bits(count).map_err(|_| Unreadable)
}

impl Avcc<'_> {
  /// The parameter set the H.264 NAL unit `unit` is: an SPS (type 7), its
  /// `seq_parameter_set_id` (7.3.2.1.1, 0 to 31); a PPS (type 8), its
  /// `pic_parameter_set_id` (7.3.2.2, 0 to 255); or an SPS extension (type
  /// 13), its SPS's `seq_parameter_set_id`, its first field (7.3.2.1.2).
  /// `None` of any other unit, or of one that ends before its identifier.
  pub fn set_of(unit: &[u8]) -> Option<SetRef> {
    let mut bits = payload(unit, 1).ok()?;
    match unit.first()? & 0x1F {
      7 => {
        // profile_idc, the constraint flags, level_idc.
        bits.skip(24).ok()?;
        Some(SetRef::of(UnitKind::Sps, ue(&mut bits, 31).ok()?))
      }
      8 => Some(SetRef::of(UnitKind::Pps, ue(&mut bits, 255).ok()?)),
      13 => Some(SetRef::of(UnitKind::SpsExtension, ue(&mut bits, 31).ok()?)),
      _ => None,
    }
  }

  /// The parameter set the H.264 NAL unit `unit` names: a slice's (types
  /// 1, 2 and 5) PPS, its `pic_parameter_set_id` after `first_mb_in_slice`
  /// and `slice_type` (7.3.3); a PPS's SPS, its `seq_parameter_set_id`
  /// after its own identifier (7.3.2.2); an SPS extension's SPS, whose
  /// identifier is its own (7.3.2.1.2). `Ok(None)` of any other unit — an
  /// SPS names none, and a slice data partition B or C (types 3, 4) names
  /// its PPS through partition A.
  pub fn named_by(unit: &[u8]) -> Result<Option<SetRef>, Unreadable> {
    let kind = unit.first().ok_or(Unreadable)? & 0x1F;
    if !matches!(kind, 1 | 2 | 5 | 8 | 13) {
      return Ok(None);
    }
    let mut bits = payload(unit, 1)?;
    if kind == 8 {
      ue(&mut bits, 255)?;
    }
    if kind == 8 || kind == 13 {
      return Ok(Some(SetRef::of(UnitKind::Sps, ue(&mut bits, 31)?)));
    }
    // first_mb_in_slice, slice_type.
    bits.ue().map_err(|_| Unreadable)?;
    ue(&mut bits, 9)?;
    Ok(Some(SetRef::of(UnitKind::Pps, ue(&mut bits, 255)?)))
  }
}

/// `profile_tier_level(1, sub_layers)` of H.265 (7.3.3), read past.
fn hevc_profile_tier_level(bits: &mut Bits<'_>, sub_layers: u32) -> Result<(), Unreadable> {
  // The general profile space, tier, profile, compatibility and constraint
  // flags; general_level_idc.
  bits.skip(88 + 8).map_err(|_| Unreadable)?;
  let mut present = 0_u32;
  for layer in 0..sub_layers {
    // sub_layer_profile_present_flag, sub_layer_level_present_flag.
    present |= fixed(bits, 2)? << (2 * layer);
  }
  if sub_layers > 0 {
    // reserved_zero_2bits, of each sub-layer up to the eighth.
    bits
      .skip(u64::from(8 - sub_layers) * 2)
      .map_err(|_| Unreadable)?;
  }
  for layer in 0..sub_layers {
    let flags = present >> (2 * layer);
    let profile = if flags & 2 != 0 { 88 } else { 0 };
    let level = if flags & 1 != 0 { 8 } else { 0 };
    bits.skip(profile + level).map_err(|_| Unreadable)?;
  }
  Ok(())
}

impl Hvcc<'_> {
  /// The parameter set the HEVC NAL unit `unit` is: a VPS (type 32), its
  /// `vps_video_parameter_set_id` (7.3.2.1, 0 to 15); an SPS (33), its
  /// `sps_seq_parameter_set_id` after its profile, tier and level
  /// (7.3.2.2.1, 0 to 15), which an SPS of a layer above the base leaves out
  /// where its `sps_ext_or_max_sub_layers_minus1` is 7 (Annex F; `hevc/ps.c`
  /// 1262–1282); a PPS (34), its `pps_pic_parameter_set_id` (7.3.2.3.1, 0 to
  /// 63). Sets of every layer share one space of identifiers, as FFmpeg
  /// keeps them (`hevc/ps.c` 1736–1779, 2255). `None` of any other unit, or
  /// one that ends before its identifier.
  pub fn set_of(unit: &[u8]) -> Option<SetRef> {
    let mut bits = payload(unit, 2).ok()?;
    let layer = (u16::from(*unit.first()? & 1) << 5) | u16::from(*unit.get(1)? >> 3);
    match (unit.first()? >> 1) & 0x3F {
      32 => Some(SetRef::of(UnitKind::Vps, fixed(&mut bits, 4).ok()?)),
      33 => {
        // sps_video_parameter_set_id.
        bits.skip(4).ok()?;
        // sps_max_sub_layers_minus1, or sps_ext_or_max_sub_layers_minus1.
        match fixed(&mut bits, 3).ok()? {
          7 if layer == 0 => return None,
          7 => {}
          sub_layers => {
            // sps_temporal_id_nesting_flag.
            bits.skip(1).ok()?;
            hevc_profile_tier_level(&mut bits, sub_layers).ok()?;
          }
        }
        Some(SetRef::of(UnitKind::Sps, ue(&mut bits, 15).ok()?))
      }
      34 => Some(SetRef::of(UnitKind::Pps, ue(&mut bits, 63).ok()?)),
      _ => None,
    }
  }

  /// The parameter set the HEVC NAL unit `unit` names: a slice segment's
  /// (types 0 to 9 and 16 to 21) PPS, its `slice_pic_parameter_set_id`
  /// after `first_slice_segment_in_pic_flag` and, of an IRAP picture,
  /// `no_output_of_prior_pics_flag` (7.3.6.1); a PPS's SPS, its
  /// `pps_seq_parameter_set_id` after its own identifier (7.3.2.3.1); an
  /// SPS's VPS, its `sps_video_parameter_set_id`, its first four bits
  /// (7.3.2.2.1). `Ok(None)` of any other unit, a reserved type among them.
  pub fn named_by(unit: &[u8]) -> Result<Option<SetRef>, Unreadable> {
    let kind = (unit.first().ok_or(Unreadable)? >> 1) & 0x3F;
    if !matches!(kind, 0..=9 | 16..=21 | 33 | 34) {
      return Ok(None);
    }
    let mut bits = payload(unit, 2)?;
    match kind {
      33 => Ok(Some(SetRef::of(UnitKind::Vps, fixed(&mut bits, 4)?))),
      34 => {
        ue(&mut bits, 63)?;
        Ok(Some(SetRef::of(UnitKind::Sps, ue(&mut bits, 15)?)))
      }
      _ => {
        // first_slice_segment_in_pic_flag, and no_output_of_prior_pics_flag
        // of an IRAP picture.
        let flags = if kind >= 16 { 2 } else { 1 };
        bits.skip(flags).map_err(|_| Unreadable)?;
        Ok(Some(SetRef::of(UnitKind::Pps, ue(&mut bits, 63)?)))
      }
    }
  }
}

impl Vvcc<'_> {
  /// The parameter set the VVC NAL unit `unit` is: a VPS (type 14), its
  /// `vps_video_parameter_set_id` (7.3.2.3, 4 bits); an SPS (15), its
  /// `sps_seq_parameter_set_id` (7.3.2.4, 4 bits); a PPS (16), its
  /// `pps_pic_parameter_set_id` (7.3.2.5, 6 bits); or the decoding
  /// capability information (13), which has no identifier: 0. `None` of any
  /// other unit, or of one that ends before its identifier.
  pub fn set_of(unit: &[u8]) -> Option<SetRef> {
    let mut bits = payload(unit, 2).ok()?;
    match unit.get(1)? >> 3 {
      13 => Some(SetRef::of(UnitKind::Dci, 0)),
      14 => Some(SetRef::of(UnitKind::Vps, fixed(&mut bits, 4).ok()?)),
      15 => Some(SetRef::of(UnitKind::Sps, fixed(&mut bits, 4).ok()?)),
      16 => Some(SetRef::of(UnitKind::Pps, fixed(&mut bits, 6).ok()?)),
      _ => None,
    }
  }

  /// The parameter set the VVC NAL unit `unit` names: a picture header's
  /// (type 19) PPS, its `ph_pic_parameter_set_id` (7.3.2.8), and a slice's
  /// (types 0 to 3 and 7 to 10) where it holds its picture header
  /// (`sh_picture_header_in_slice_header_flag` 1, 7.3.7.1) — a slice that
  /// does not names its PPS through the picture header unit; a PPS's SPS,
  /// its `pps_seq_parameter_set_id` after its own identifier (7.3.2.5); an
  /// SPS's VPS, its `sps_video_parameter_set_id` after its own identifier
  /// (7.3.2.4), where it is not 0 — 0 names none (7.4.3.4). `Ok(None)` of
  /// any other unit, a reserved type among them.
  pub fn named_by(unit: &[u8]) -> Result<Option<SetRef>, Unreadable> {
    let kind = unit.get(1).ok_or(Unreadable)? >> 3;
    if !matches!(kind, 0..=3 | 7..=10 | 15 | 16 | 19) {
      return Ok(None);
    }
    let mut bits = payload(unit, 2)?;
    match kind {
      15 => {
        // sps_seq_parameter_set_id.
        fixed(&mut bits, 4)?;
        let vps = fixed(&mut bits, 4)?;
        Ok((vps != 0).then(|| SetRef::of(UnitKind::Vps, vps)))
      }
      16 => {
        fixed(&mut bits, 6)?;
        Ok(Some(SetRef::of(UnitKind::Sps, fixed(&mut bits, 4)?)))
      }
      19 => vvc_picture_header(&mut bits).map(Some),
      // sh_picture_header_in_slice_header_flag.
      _ if fixed(&mut bits, 1)? == 1 => vvc_picture_header(&mut bits).map(Some),
      _ => Ok(None),
    }
  }
}

/// `picture_header_structure()` of H.266 (7.3.2.8), to its
/// `ph_pic_parameter_set_id`.
fn vvc_picture_header(bits: &mut Bits<'_>) -> Result<SetRef, Unreadable> {
  // ph_gdr_or_irap_pic_flag, ph_non_ref_pic_flag, and ph_gdr_pic_flag of a
  // GDR or IRAP picture.
  let gdr_or_irap = fixed(bits, 1)? == 1;
  fixed(bits, 1 + u32::from(gdr_or_irap))?;
  // ph_inter_slice_allowed_flag, and ph_intra_slice_allowed_flag where it
  // is 1.
  if fixed(bits, 1)? == 1 {
    fixed(bits, 1)?;
  }
  Ok(SetRef::of(UnitKind::Pps, ue(bits, 63)?))
}
