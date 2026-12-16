//! VVC's `VvcDecoderConfigurationRecord`.

use super::{
  super::{annexb, sets::SetCodec},
  Fed, Field, Frame, Group, Put, RecordError, ShortBuffer, Sink, Stop, UnitKind,
  bits::Bits,
  identified,
};

/// The NAL unit types the record keeps, in its arrays' order, and the kind
/// each is named by: those 14496-15 allows `vvcC`'s arrays — DCI, OPI, VPS,
/// SPS, PPS, prefix APS and prefix SEI (11.2.4.2.3), in the order it
/// recommends — of H.266's types (Table 5). FFmpeg's writer keeps the OPI,
/// VPS, SPS, PPS, prefix SEI and suffix SEI units alone (`vvc.c` 914–916):
/// so it drops a DCI and a prefix APS, whose one copy a decoder then never
/// reads, and keeps a suffix SEI unit, which no array may hold.
const ARRAYS: [(u8, UnitKind); 7] = [
  (13, UnitKind::Dci),
  (12, UnitKind::Opi),
  (14, UnitKind::Vps),
  (15, UnitKind::Sps),
  (16, UnitKind::Pps),
  (17, UnitKind::PrefixAps),
  (23, UnitKind::PrefixSei),
];

/// The arrays' indexes, by kind.
const DCI: usize = 0;
const OPI: usize = 1;
const VPS: usize = 2;
const SPS: usize = 3;
const PPS: usize = 4;
const PREFIX_SEI: usize = 6;

/// The types of the units of no decoding process — an access unit
/// delimiter, an end of sequence, an end of bitstream, filler data (H.266,
/// Table 5) — which no array holds: a configuration's are left out, and
/// said so ([`Vvcc::dropped_units`]). A unit of any other type no array
/// holds is refused ([`RecordError::UnitType`]).
const DROPPED: [u8; 4] = [20, 21, 22, 25];

/// The most `nuh_layer_id`, 56 to 63 reserved (H.266, 7.4.2.2).
const LAYER_ID_MOST: u8 = 55;

/// The most units of each kind the record holds: one decoding capability
/// information unit and one operating point information unit, each array
/// written with no count (14496-15, 11.2.4.2.2; `vvc.c` 795–797); 16
/// VPSs, 16 SPSs and 64 PPSs, an id each (H.266, 7.4.3.3, 7.4.3.4,
/// 7.4.3.5; `vvc.c` 683–688); and an APS or SEI array's 16 bits.
const UNITS_MOST: [usize; ARRAYS.len()] = [1, 1, 16, 16, 64, u16::MAX as usize, u16::MAX as usize];

/// The most sub-layers less one a parameter set declares (H.266, 7.4.3.3,
/// 7.4.3.4).
const SUB_LAYERS_MOST: u32 = 6;

/// The most `sps_num_subpics_minus1`: a subpicture a slice, of the most an
/// access unit holds (H.266, 7.4.3.4, Table A.1).
const SUBPICTURES_MOST: u32 = 999;

/// The most bit depth less 8 the record's three bits hold.
const BIT_DEPTH_MOST: u8 = 7;

/// The constraint bits `general_constraints_info()` writes before its
/// `gci_num_additional_bits` (H.266, 7.3.3.2).
const CONSTRAINT_BITS: u32 = 71;

/// The most bytes `VvcPTLRecord`'s `num_bytes_constraint_info` counts: the
/// frame-only and multilayer flags, then `general_constraints_info()` as
/// the stream writes it at its longest — its `gci_present_flag`, the 71
/// constraint bits, `gci_num_additional_bits` and 255 bits more, and zeros
/// to the byte — 337 bits, in 43 bytes; within the count's six bits.
const CONSTRAINT_BYTES_MOST: usize = 43;

/// The general constraint information of the profiles, tiers and levels
/// folded so far, as 14496-15 folds it (11.2.4.2.3): a constraint bit set
/// where every one sets it, one that writes none (`gci_present_flag` 0)
/// counted as setting none — so that the fold is the same in any order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Constraints {
  /// None folded yet.
  Unfolded,
  /// One folded wrote none: no bit is set.
  Absent,
  /// Every one folded wrote it.
  Present {
    /// The 71 constraint bits, the first the highest.
    bits: u128,
    /// The fewest `gci_num_additional_bits` any wrote.
    additional: u8,
    /// The additional bits every one set, the first at the first byte's
    /// top; those past `additional` 0.
    more: [u8; 32],
  },
}

impl Constraints {
  /// `general_constraints_info()` (7.3.3.2), read from its
  /// `gci_present_flag` to its `gci_alignment_zero_bit`.
  fn read(bits: &mut Bits<'_>) -> Result<Self, Stop> {
    let read = if bits.flag()? {
      let high = u128::from(bits.bits(32)?);
      let middle = u128::from(bits.bits(32)?);
      let low = u128::from(bits.bits(CONSTRAINT_BITS - 64)?);
      let additional = bits.bits(8)? as u8;
      let mut more = [0; 32];
      let mut left = u32::from(additional);
      for byte in &mut more {
        if left == 0 {
          break;
        }
        let step = left.min(8);
        *byte = (bits.bits(step)? << (8 - step)) as u8;
        left -= step;
      }
      Self::Present {
        bits: high << 39 | middle << 7 | low,
        additional,
        more,
      }
    } else {
      Self::Absent
    };
    bits.align(); // gci_alignment_zero_bit
    Ok(read)
  }

  /// The fold of `self` and `other`: what both set.
  fn and(self, other: Self) -> Self {
    match (self, other) {
      (Self::Unfolded, folded) | (folded, Self::Unfolded) => folded,
      (Self::Absent, _) | (_, Self::Absent) => Self::Absent,
      (
        Self::Present {
          bits,
          additional,
          more,
        },
        Self::Present {
          bits: other_bits,
          additional: other_additional,
          more: other_more,
        },
      ) => Self::Present {
        bits: bits & other_bits,
        additional: additional.min(other_additional),
        // Each past the fewer counted is 0 in that one.
        more: core::array::from_fn(|index| more[index] & other_more[index]),
      },
    }
  }

  /// `num_bytes_constraint_info`: the two flags' byte alone, where none is
  /// written; the two flags and the field to its last byte, where it is.
  fn len(&self) -> usize {
    match self {
      Self::Unfolded | Self::Absent => 1,
      // The two flags, gci_present_flag, the 71 bits, the count and the
      // bits it counts.
      Self::Present { additional, .. } => (2 + 1 + 71 + 8 + usize::from(*additional)).div_ceil(8),
    }
  }

  /// The field's bytes, the first's top two bits — the frame-only and
  /// multilayer flags, folded apart — left 0, and its length.
  fn bytes(&self) -> ([u8; CONSTRAINT_BYTES_MOST], usize) {
    let mut out = Laid {
      bytes: [0; CONSTRAINT_BYTES_MOST],
      at: 2,
    };
    if let Self::Present {
      bits,
      additional,
      more,
    } = *self
    {
      out.put(1, 1); // gci_present_flag
      out.put((bits >> 39) as u32, 32);
      out.put((bits >> 7) as u32, 32);
      out.put(bits as u32 & 0x7F, CONSTRAINT_BITS - 64);
      out.put(u32::from(additional), 8);
      let mut left = u32::from(additional);
      for &byte in &more {
        if left == 0 {
          break;
        }
        let step = left.min(8);
        out.put(u32::from(byte) >> (8 - step), step);
        left -= step;
      }
    }
    (out.bytes, self.len())
  }
}

/// Bits laid into bytes from the top down.
struct Laid {
  bytes: [u8; CONSTRAINT_BYTES_MOST],
  at: usize,
}

impl Laid {
  /// `value`'s low `count` bits, the highest first.
  fn put(&mut self, value: u32, count: u32) {
    for bit in (0..count).rev() {
      if value >> bit & 1 == 1 {
        self.bytes[self.at / 8] |= 0x80 >> (self.at % 8);
      }
      self.at += 1;
    }
  }
}

/// Whether the array `index` is written with its count: all but the
/// decoding capability and operating point information's, which hold one
/// unit (14496-15, 11.2.4.2.2; `vvc.c` 795–797).
const fn counted(index: usize) -> bool {
  !matches!(index, DCI | OPI)
}

/// The array a unit is kept in, by its header's `nal_unit_type`; `None` for
/// a unit the record leaves out, one of no header among them.
fn array(unit: &[u8]) -> Option<usize> {
  let kind = unit.get(1)? >> 3;
  ARRAYS.iter().position(|&(kept, _)| kept == kind)
}

/// The header of a unit of the array `index` (H.266, 7.3.1.2), its two
/// bytes `first` and `second`, as 7.4.2.2 requires it: a
/// `forbidden_zero_bit` and a `nuh_reserved_zero_bit` of 0 — FFmpeg's
/// parser drops a unit of the first, a decoder ignores one of the second;
/// a `nuh_layer_id` of at most 55; a `nuh_temporal_id_plus1` not 0, which
/// FFmpeg's parser drops, and of 1 — a TemporalId of 0 — for a DCI, an
/// OPI, a VPS and an SPS. Its field, where it is not.
fn header(first: u8, second: u8, index: usize) -> Result<(), Field> {
  let temporal_id_plus1 = second & 0x07;
  if first & 0x80 != 0 {
    Err(Field::ForbiddenZeroBit)
  } else if first & 0x40 != 0 {
    Err(Field::ReservedZeroBit)
  } else if first & 0x3F > LAYER_ID_MOST {
    Err(Field::LayerId)
  } else if temporal_id_plus1 == 0
    || (temporal_id_plus1 != 1 && matches!(index, DCI | OPI | VPS | SPS))
  {
    Err(Field::TemporalId)
  } else {
    Ok(())
  }
}

/// VVC's `VvcDecoderConfigurationRecord` (ISO/IEC 14496-15, 11.2.4.2), of
/// an Annex B configuration: what `vvcC` holds after its version and flags,
/// and Matroska's CodecPrivate and FLV's sequence header for VVC.
///
/// As `ff_isom_write_vvcc` writes it (`libavformat/vvc.c` 879–936,
/// `vvcc_write` 569–808, in FFmpeg 9.0.2), but where 14496-15 says
/// otherwise:
///
/// - **the units kept**: every decoding capability information, operating
///   point information, VPS, SPS, PPS, prefix APS and prefix SEI unit
///   (types 13, 12, 14, 15, 16, 17, 23) — the types 14496-15 allows the
///   arrays (11.2.4.2.3) — an array a kind in the order it recommends, each
///   array's units in the configuration's order. FFmpeg's writer keeps the
///   operating point information, VPS, SPS, PPS, prefix SEI and suffix SEI
///   units alone (`vvc.c` 914–916): it drops a DCI and a prefix APS, and
///   keeps a suffix SEI unit, which no array may hold. A unit of no
///   decoding process — an access unit delimiter, an end of sequence or of
///   bitstream, filler data — is left out, and said so
///   ([`dropped_units`](Self::dropped_units)); a unit of any other type is
///   refused ([`RecordError::UnitType`]);
/// - **the profile, tier and level**, written where a VPS or an SPS holds
///   one: of every one in turn — the tier and the profile the highest; the
///   level the highest of the highest tier; the frame-only and multilayer
///   flags those every one sets; the sub-layers' levels and the
///   sub-profiles the last one's (`vvcc_update_ptl`, 84–176); and the
///   general constraint information each bit every one sets, as 14496-15
///   folds it (11.2.4.2.3), one that writes none counted as setting none —
///   where FFmpeg's writer keeps the last one's (133–141), which turns on
///   the parameter sets' order;
/// - **the sub-layers**: the most any VPS or SPS declares; **the chroma
///   format and the bit depth**: the last SPS's; **the picture's size**:
///   the largest any SPS declares;
/// - the output layer set 0, a `constant_frame_rate` of 0 — which a
///   configuration alone cannot say otherwise of, and which `hvcC` is
///   written with here too, where FFmpeg's writer writes 1 (`vvc.c` 575) —
///   an average frame rate of 0, and a length size of four bytes.
///
/// `complete` is the `array_completeness` of the arrays of DCI, VPS, SPS
/// and PPS units: 1, as 14496-15 requires of MP4's `vvc1` (11.2.4.2.3;
/// quoted at `vvc.c` 469–489), whose samples then hold none of those units;
/// 0 of `vvi1`, Matroska's and FLV's, whose samples may. FFmpeg's FLV
/// writer declares them complete (`flvenc.c` 891) and leaves them in its
/// packets. The record must hold an SPS and a PPS either way.
///
/// **One layer.** A VPS of more than one layer is refused
/// ([`RecordError::Multilayer`]): the record's operating point — its
/// `ols_idx`, and the chroma format, bit depth, picture size and
/// sub-layers of that output layer set — is one this record does not
/// derive, there being no multilayer encoder or decoder to prove a
/// derivation of.
///
/// # 14496-15's layout, where it is not FFmpeg's
///
/// Two fields of `VvcPTLRecord` are laid out as 14496-15 lays them out,
/// where FFmpeg's writer lays them out otherwise; a record of a stream that
/// reaches either is not FFmpeg's, byte for byte, on purpose.
///
/// **The general constraint information** of a profile, tier and level
/// that writes it (`gci_present_flag` 1) is written as 14496-15 writes
/// `general_constraint_info`: after the frame-only and multilayer flags,
/// `general_constraints_info()` as the stream writes it (H.266, 7.3.3.2) —
/// its `gci_present_flag`, the 71 constraint bits in their order,
/// `gci_num_additional_bits` and the bits it counts, and zeros to the byte
/// — `num_bytes_constraint_info` bytes in all, eleven where it counts no
/// additional bit. FFmpeg's writer keeps the 71 bits in nine bytes, drops
/// the rest, and writes nine bytes: the two flags, the first 64 constraint
/// bits, and the low six of the seven after them (`vvc.c` 194–202,
/// 717–738) — no `gci_present_flag`, so that a reader of 14496-15's field
/// reads each constraint bit a place off, and the 65th and every
/// additional bit not at all. FFmpeg's readers and GPAC's skip the field by
/// its count and read what follows it in place, either way
/// (`libavcodec/cbs_h266.c` 285–286, `bsf/vvc_mp4toannexb.c` 91–97; GPAC's
/// `gf_odf_vvc_cfg_read_bs`, `src/odf/descriptors.c` 1316–1331). Where
/// none writes it, the field is a byte of the two flags and zeros, as
/// FFmpeg's; where several are folded, the bits every one sets, of the
/// fewest additional bits any counts.
///
/// **The sub-layers' level flags** are written as 14496-15 writes them
/// (`VvcPTLRecord`: `ptl_sublayer_level_present_flag[i]` for `i` from
/// `num_sublayers - 2` down to 0, then `ptl_reserved_zero_bit`s): the
/// highest lower sub-layer's at bit 7, and on down. FFmpeg's writer sets
/// them at the low bits, the lowest sub-layer's at bit 0 (`vvc.c` 740–748),
/// where its own readers read them from the high bit down
/// (`libavcodec/cbs_h266.c` 287–295, `bsf/vvc_mp4toannexb.c` 103–109): its
/// decoder's reader reads other sub-layers' flags than it set and, where
/// those count other levels than it wrote, the arrays out of place. A
/// record of a stream that writes a sub-layer's level differs from FFmpeg's
/// in that byte, and is the one its decoder reads. (Its bitstream filter
/// reads the flags and then skips none of the levels they count — the skip
/// is left out, `vvc_mp4toannexb.c` 110–115 — so it reads any record that
/// writes a sub-layer's level out of place, FFmpeg's own among them.)
///
/// Neither is reached by a stream whose parameter sets write no general
/// constraint information and no sub-layer level, which is what VVenC
/// writes by default.
///
/// **What FFmpeg's stream-copy filter does not read.** FFmpeg's decoder
/// reads the record this makes, and its `vvc_mp4toannexb` — which its
/// MPEG-TS and raw VVC writers put before a track copied out of MP4,
/// Matroska or FLV (`mpegtsenc.c` 2321; `rawenc.c` 416) — not every one. Two
/// it cannot, and the record is written as 14496-15 has it all the same:
/// one that holds a sub-layer's level, above; and one that holds a prefix
/// APS, whose array 14496-15 allows (11.2.4.2.3), and which the filter,
/// knowing the types 12 to 16, 23 and 24 alone, refuses whole, `Invalid NAL
/// unit type in extradata: 17` (`vvc_mp4toannexb.c` 148–155): no packet of
/// the copy is written.
///
/// # The standard's reading, where it is not FFmpeg's
///
/// Where FFmpeg's writer reads a parameter set otherwise than H.266 writes
/// it, the record holds what the stream says ([the module](super)'s
/// table): a VPS of one layer or one sub-layer, whose
/// `vps_default_ptl_dpb_hrd_max_tid_flag` is inferred 1; and an SPS of more
/// than one subpicture, whose positions FFmpeg counts in 31 bits each and
/// so reads its bit depth out of place (`vvc.c` 381–388).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vvcc<'a> {
  config: &'a [u8],
  complete: bool,
  /// Whether a VPS or an SPS held a profile, tier and level.
  profile_tier_level: bool,
  sub_layers: u8,
  chroma: u8,
  bit_depth: u8,
  profile: u8,
  tier: u8,
  level: u8,
  frame_only: bool,
  multilayer: bool,
  constraints: Constraints,
  /// Each sub-layer's level, where the last profile, tier and level wrote
  /// one.
  sub_layer_levels: [Option<u8>; SUB_LAYERS_MOST as usize],
  sub_profile_count: u8,
  sub_profiles: [u32; u8::MAX as usize],
  /// The largest picture any SPS declares: within 16 bits where the record
  /// writes it.
  width: u32,
  height: u32,
  groups: [Group; ARRAYS.len()],
  /// Whether a unit of no decoding process was left out.
  dropped: bool,
}

impl<'a> Vvcc<'a> {
  /// The record of the Annex B configuration `config`, its parameter sets'
  /// arrays declared `complete` or not; or what refuses it. Nothing is
  /// allocated.
  ///
  /// Refused: a configuration that does not open on a start code
  /// ([`RecordError::NotAnnexB`]); one of no SPS or no PPS
  /// ([`RecordError::Missing`]); a unit that ends inside its header
  /// ([`RecordError::Headerless`]); a unit of a type no array holds and of
  /// a decoding process — a VCL unit, a picture header, a suffix SEI or APS
  /// unit, a reserved type ([`RecordError::UnitType`]); a kept unit whose
  /// header H.266 does not allow — a `forbidden_zero_bit` or
  /// `nuh_reserved_zero_bit` of 1, a reserved `nuh_layer_id`, a
  /// `nuh_temporal_id_plus1` of 0, a TemporalId past 0 of a DCI, an
  /// operating point information unit, a VPS or an SPS
  /// ([`RecordError::Invalid`]); a kept unit of more than 65 535 bytes
  /// ([`RecordError::UnitTooLong`]); more than one decoding capability or
  /// operating point information unit, 16 VPSs, 16 SPSs, 64 PPSs or
  /// 65 535 APS or SEI units ([`RecordError::TooMany`]); a VPS or an SPS
  /// that ends before the record's fields ([`RecordError::Truncated`]) or
  /// holds a value the standard does not allow on the way to them
  /// ([`RecordError::Invalid`]); a VPS of more than one layer
  /// ([`RecordError::Multilayer`]); and, of a record that writes a profile,
  /// tier and level — the picture's size and the bit depth are written
  /// with it, and not without — a picture past 65 535 samples in any SPS,
  /// or a bit depth of sixteen in the last, which the record's fields do
  /// not hold ([`RecordError::Unrepresentable`]); a parameter set or an APS
  /// that ends before its identifiers ([`RecordError::Unidentified`]); two
  /// parameter sets of one kind and identifier, or two APSs of one type and
  /// identifier, that differ ([`RecordError::Conflicting`]); and a PPS that
  /// names an SPS, or an SPS that names a VPS, the configuration does not
  /// hold ([`RecordError::Unresolved`]).
  pub fn of(config: &'a [u8], complete: bool) -> Result<Self, RecordError> {
    if !annexb::opens_on_start_code(config) {
      return Err(RecordError::NotAnnexB);
    }
    let mut record = Self {
      config,
      complete,
      profile_tier_level: false,
      sub_layers: 0,
      chroma: 0,
      bit_depth: 0,
      profile: 0,
      tier: 0,
      level: 0,
      frame_only: true,
      multilayer: true,
      constraints: Constraints::Unfolded,
      sub_layer_levels: [None; SUB_LAYERS_MOST as usize],
      sub_profile_count: 0,
      sub_profiles: [0; u8::MAX as usize],
      width: 0,
      height: 0,
      groups: [Group::default(); ARRAYS.len()],
      dropped: false,
    };
    for unit in annexb::units(config) {
      let (first, second) = match *unit {
        [] => continue,
        [_] => return Err(RecordError::Headerless),
        [first, second, ..] => (first, second),
      };
      let kind = second >> 3;
      let Some(index) = ARRAYS.iter().position(|&(kept, _)| kept == kind) else {
        if DROPPED.contains(&kind) {
          record.dropped = true;
          continue;
        }
        return Err(RecordError::UnitType(kind));
      };
      let kind = ARRAYS[index].1;
      header(first, second, index).map_err(|field| RecordError::Invalid { kind, field })?;
      record.groups[index].add(unit, kind, UNITS_MOST[index])?;
      // Past the header's two bytes.
      let mut bits = Bits::new(&unit[2..]);
      match index {
        VPS => record.vps(&mut bits),
        SPS => record.sps(&mut bits),
        _ => Ok(()),
      }
      .map_err(|stop| stop.of(kind))?;
    }
    for index in [SPS, PPS] {
      if record.groups[index].count == 0 {
        return Err(RecordError::Missing(ARRAYS[index].1));
      }
    }
    // The fields written beside a profile, tier and level, and not without
    // one (`vvc.c` 693–776): each within what the record writes it in.
    if record.profile_tier_level {
      let past = [
        (record.width > u32::from(u16::MAX), Field::PictureWidth),
        (record.height > u32::from(u16::MAX), Field::PictureHeight),
        (record.bit_depth > BIT_DEPTH_MOST, Field::BitDepth),
      ];
      if let Some(&(_, field)) = past.iter().find(|(past, _)| *past) {
        return Err(RecordError::Unrepresentable {
          kind: UnitKind::Sps,
          field,
        });
      }
    }
    identified::check(
      SetCodec::Vvc,
      annexb::units(config).filter_map(|unit| Some((ARRAYS[array(unit)?].1, unit))),
    )?;
    Ok(record)
  }

  /// Whether the configuration held a unit of no decoding process — an
  /// access unit delimiter, an end of sequence or of bitstream, filler
  /// data — which the record leaves out, no array holding one: for the
  /// caller to say so.
  pub const fn dropped_units(&self) -> bool {
    self.dropped
  }

  /// `vps_max_sublayers_minus1` or `sps_max_sublayers_minus1`, the record's
  /// sub-layers raised to it.
  fn sub_layers(&mut self, bits: &mut Bits<'_>) -> Result<u32, Stop> {
    let sub_layers = bits.bits(3)?;
    if sub_layers > SUB_LAYERS_MOST {
      return Err(Stop::Invalid(Field::SubLayers));
    }
    self.sub_layers = self.sub_layers.max(sub_layers as u8 + 1);
    Ok(sub_layers)
  }

  /// A VPS, to its profile, tier and level (H.266, 7.3.2.3): of one layer,
  /// whose one profile, tier and level is written whole of its sub-layers;
  /// one of more is read to its `vps_ptl_max_tid`s, each refused past the
  /// VPS's sub-layers, and refused.
  fn vps(&mut self, bits: &mut Bits<'_>) -> Result<(), Stop> {
    bits.skip(4)?; // vps_video_parameter_set_id
    let layers = bits.bits(6)?; // vps_max_layers_minus1
    let sub_layers = self.sub_layers(bits)?;
    if layers > 0 {
      return Self::layers(bits, layers, sub_layers);
    }
    bits.skip(6)?; // vps_layer_id
    bits.align(); // vps_ptl_alignment_zero_bit
    self.profile_tier_level = true;
    self.profile_tier_level(bits, sub_layers)
  }

  /// A VPS of `layers` layers past the first and `sub_layers` sub-layers
  /// past the first, read from its `vps_default_ptl_dpb_hrd_max_tid_flag`
  /// to its `vps_ptl_max_tid`s: refused at the first past its sub-layers,
  /// and then for its layers.
  fn layers(bits: &mut Bits<'_>, layers: u32, sub_layers: u32) -> Result<(), Stop> {
    // vps_default_ptl_dpb_hrd_max_tid_flag: 1 where it is not written.
    let default_max_tid = sub_layers == 0 || bits.flag()?;
    let all_independent = bits.flag()?; // vps_all_independent_layers_flag
    for layer in 0..=layers {
      bits.skip(6)?; // vps_layer_id
      // vps_independent_layer_flag, where the layers are not all so.
      if layer > 0 && !all_independent && !bits.flag()? {
        let max_tid_ref_present = bits.flag()?; // vps_max_tid_ref_present_flag
        for _ in 0..layer {
          // vps_direct_ref_layer_flag, and vps_max_tid_il_ref_pics_plus1.
          if bits.flag()? && max_tid_ref_present {
            bits.skip(3)?;
          }
        }
      }
    }
    // vps_each_layer_is_an_ols_flag: 0 where the layers are not all
    // independent.
    let each_layer_is_a_set = all_independent && bits.flag()?;
    if !each_layer_is_a_set {
      // vps_ols_mode_idc: 2 where the layers are all independent.
      let mode = if all_independent { 2 } else { bits.bits(2)? };
      if mode == 2 {
        let sets = bits.bits(8)?; // vps_num_output_layer_sets_minus2
        // vps_ols_output_layer_flag, of each set past the first and each
        // layer.
        bits.skip(u64::from(sets + 1) * u64::from(layers + 1))?;
      }
    }
    let count = bits.bits(8)?; // vps_num_ptls_minus1
    for index in 0..=count {
      if index > 0 {
        bits.skip(1)?; // vps_pt_present_flag
      }
      // vps_ptl_max_tid: at most vps_max_sublayers_minus1 (7.4.3.3).
      if !default_max_tid && bits.bits(3)? > sub_layers {
        return Err(Stop::Invalid(Field::PtlMaxTid));
      }
    }
    Err(Stop::Multilayer)
  }

  /// `profile_tier_level(1, max_tid)` (H.266, 7.3.3.1), folded into the
  /// record's as `vvcc_update_ptl` folds it (`vvc.c` 84–176), but its
  /// general constraint information, folded as 14496-15 folds it
  /// ([`Constraints::and`]).
  fn profile_tier_level(&mut self, bits: &mut Bits<'_>, max_tid: u32) -> Result<(), Stop> {
    let profile = bits.bits(7)? as u8; // general_profile_idc
    let tier = bits.bits(1)? as u8; // general_tier_flag
    let level = bits.bits(8)? as u8; // general_level_idc
    let frame_only = bits.flag()?; // ptl_frame_only_constraint_flag
    let multilayer = bits.flag()?; // ptl_multilayer_enabled_flag
    let constraints = Constraints::read(bits)?;
    // ptl_sublayer_level_present_flag, from the highest sub-layer down.
    let mut levels = [None; SUB_LAYERS_MOST as usize];
    for level in levels[..max_tid as usize].iter_mut().rev() {
      *level = bits.flag()?.then_some(0);
    }
    bits.align(); // ptl_reserved_zero_bit
    for level in levels[..max_tid as usize].iter_mut().rev() {
      if level.is_some() {
        *level = Some(bits.bits(8)? as u8); // sublayer_level_idc
      }
    }

    self.level = if self.tier < tier {
      level
    } else {
      self.level.max(level)
    };
    self.tier = self.tier.max(tier);
    self.profile = self.profile.max(profile);
    self.frame_only &= frame_only;
    self.multilayer &= multilayer;
    self.constraints = self.constraints.and(constraints);
    // The last one's sub-layer levels, of the sub-layers the record has
    // counted so far; those above them written by none.
    let counted = usize::from(self.sub_layers).saturating_sub(1);
    self.sub_layer_levels = [None; SUB_LAYERS_MOST as usize];
    self.sub_layer_levels[..counted].copy_from_slice(&levels[..counted]);

    // ptl_num_sub_profiles and general_sub_profile_idc: the most any wrote,
    // and the last one's values — zeros past those it wrote.
    let count = bits.bits(8)? as u8;
    self.sub_profile_count = self.sub_profile_count.max(count);
    for (index, sub_profile) in self.sub_profiles[..usize::from(self.sub_profile_count)]
      .iter_mut()
      .enumerate()
    {
      *sub_profile = if index < usize::from(count) {
        bits.bits(32)?
      } else {
        0
      };
    }
    Ok(())
  }

  /// An SPS, to its bit depth (H.266, 7.3.2.4).
  fn sps(&mut self, bits: &mut Bits<'_>) -> Result<(), Stop> {
    // sps_seq_parameter_set_id, sps_video_parameter_set_id.
    bits.skip(4 + 4)?;
    let sub_layers = self.sub_layers(bits)?;
    self.chroma = bits.bits(2)? as u8; // sps_chroma_format_idc
    let block_bits = bits.bits(2)? + 5; // sps_log2_ctu_size_minus5
    if bits.flag()? {
      // sps_ptl_dpb_hrd_params_present_flag
      self.profile_tier_level = true;
      self.profile_tier_level(bits, sub_layers)?;
    }
    bits.skip(1)?; // sps_gdr_enabled_flag
    if bits.flag()? {
      // sps_ref_pic_resampling_enabled_flag
      bits.skip(1)?; // sps_res_change_in_clvs_allowed_flag
    }
    let width = bits.ue()?; // sps_pic_width_max_in_luma_samples
    let height = bits.ue()?; // sps_pic_height_max_in_luma_samples
    self.width = self.width.max(width);
    self.height = self.height.max(height);
    if bits.flag()? {
      bits.skip_ue(4)?; // the conformance window's offsets
    }
    if bits.flag()? {
      Self::subpictures(bits, width, height, block_bits)?;
    }
    // sps_bitdepth_minus8: sixteen bits the standard's most, and one past
    // the record's field, which `of` holds the last SPS's to.
    self.bit_depth = match bits.ue()? {
      depth @ 0..=8 => depth as u8,
      _ => return Err(Stop::Invalid(Field::BitDepth)),
    };
    Ok(())
  }

  /// An SPS's subpicture information (H.266, 7.3.2.4, from
  /// `sps_num_subpics_minus1` to `sps_subpic_id`), read and dropped: of a
  /// picture of `width` by `height` samples in coding tree blocks of
  /// `2^block_bits`, each position in Ceil(Log2) of the picture's blocks
  /// along its axis, as H.266 codes it and FFmpeg's CBS reads it — where
  /// FFmpeg's writer counts 31 bits (`vvc.c` 381–388), and so reads the
  /// bit depth after them out of place: one of the rows of
  /// [the module](super)'s table.
  fn subpictures(
    bits: &mut Bits<'_>,
    width: u32,
    height: u32,
    block_bits: u32,
  ) -> Result<(), Stop> {
    let subpictures = bits.ue()?; // sps_num_subpics_minus1
    if subpictures > SUBPICTURES_MOST {
      return Err(Stop::Invalid(Field::Subpictures));
    }
    let block = 1_u32 << block_bits;
    // The bits of a position or a size in blocks: ⌈log2⌉ of the picture's
    // blocks along the axis.
    let position_bits = |samples: u32| {
      let blocks = samples.div_ceil(block);
      u64::from(u32::BITS - blocks.saturating_sub(1).leading_zeros())
    };
    let (across, down) = (position_bits(width), position_bits(height));
    if subpictures > 0 {
      // sps_independent_subpics_flag, sps_subpic_same_size_flag.
      let independent = bits.flag()?;
      let same_size = bits.flag()?;
      for index in 0..=subpictures {
        if !same_size || index == 0 {
          // sps_subpic_ctu_top_left_x and _y, past the first; and
          // sps_subpic_width_minus1 and _height_minus1, before the last.
          if index > 0 && width > block {
            bits.skip(across)?;
          }
          if index > 0 && height > block {
            bits.skip(down)?;
          }
          if index < subpictures && width > block {
            bits.skip(across)?;
          }
          if index < subpictures && height > block {
            bits.skip(down)?;
          }
        }
        if !independent {
          // sps_subpic_treated_as_pic_flag,
          // sps_loop_filter_across_subpic_enabled_flag.
          bits.skip(2)?;
        }
      }
    }
    let id_bits = u64::from(bits.ue()?) + 1; // sps_subpic_id_len_minus1
    // sps_subpic_id_mapping_explicitly_signalled_flag,
    // sps_subpic_id_mapping_present_flag.
    if bits.flag()? && bits.flag()? {
      bits.skip(id_bits * u64::from(subpictures + 1))?; // sps_subpic_id
    }
    Ok(())
  }

  /// The sub-layers whose level flags and levels the record writes: every
  /// one below the highest.
  fn lower_sub_layers(&self) -> &[Option<u8>] {
    &self.sub_layer_levels[..usize::from(self.sub_layers).saturating_sub(1)]
  }

  /// The arrays the record writes: each kind it holds a unit of.
  fn arrays(&self) -> impl Iterator<Item = (usize, Group)> + '_ {
    self
      .groups
      .iter()
      .copied()
      .enumerate()
      .filter(|(_, group)| group.count > 0)
  }

  /// The record's bytes, exactly: what [`write`](Self::write) writes.
  pub fn len(&self) -> usize {
    let lower = self.lower_sub_layers();
    let profile_tier_level = if self.profile_tier_level {
      // The sub-layers, frame rate and chroma format; the bit depth; the
      // constraint information's count; the profile and tier; the level.
      2 + 1 + 1 + 1 + 1
        + self.constraints.len()
        // The sub-layers' level flags, and each level written.
        + usize::from(!lower.is_empty())
        + lower.iter().flatten().count()
        // The sub-profiles and their count.
        + 1
        + 4 * usize::from(self.sub_profile_count)
        // The picture's width and height, and the average frame rate.
        + 2 + 2 + 2
    } else {
      0
    };
    // The first byte, the profile, tier and level, the arrays' count, and
    // of each array its type, its count — the decoding capability and
    // operating point information's have none — and its units.
    1 + profile_tier_level
      + 1
      + self
        .arrays()
        .map(|(index, group)| 1 + if counted(index) { 2 } else { 0 } + group.bytes)
        .sum::<usize>()
  }

  /// Whether the record holds no byte: never, a record holding an SPS and
  /// a PPS at the least.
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
    // The most a record frames: its first byte; a profile, tier and level
    // of 43 bytes of constraint information, six sub-layer levels and 255
    // sub-profiles, 1 083 bytes; the arrays' count; and of each of seven
    // arrays its type, and its count but the decoding capability and
    // operating point information's: 1 102 bytes.
    let frame = |record: &Self| Frame::<1102>::of(|frame| record.put(frame));
    frame(self).as_bytes() == frame(other).as_bytes() && self.units().eq(other.units())
  }

  /// Whether the record holds a prefix SEI unit (type 23), which 14496-15
  /// allows it and FFmpeg's decoder does not read there: its record is read
  /// for the parameter sets alone (`vvc/dec.c` 1280–1284), a picture's SEI of
  /// its packet (744). For the caller to say so. Nothing is allocated.
  pub fn holds_sei(&self) -> bool {
    self.groups[PREFIX_SEI].count > 0
  }

  /// The prefix APSs the record holds (type 17), in its order: for the
  /// caller whose decoder reads none of them from the record — FFmpeg's
  /// reads its parameter sets alone (`vvc/dec.c`, 1280–1284) — and that
  /// writes them in band too. Nothing is allocated.
  pub fn adaptation_parameter_sets(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
    self
      .units()
      .filter(|unit| unit.get(1).is_some_and(|&second| second >> 3 == 17))
  }

  /// The units the record holds, in its order: an array's after the one
  /// before it. Nothing is allocated.
  pub fn units(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
    (0..ARRAYS.len()).flat_map(move |index| {
      annexb::units(self.config).filter(move |unit| array(unit) == Some(index))
    })
  }

  /// The record, into `put`.
  fn put(&self, put: &mut impl Sink) {
    // reserved, LengthSizeMinusOne 3, ptl_present_flag.
    put.u8(0xF8 | 3 << 1 | u8::from(self.profile_tier_level));
    if self.profile_tier_level {
      // ols_idx 0, num_sublayers, constant_frame_rate 0, chroma_format_idc.
      put.be16(u16::from(self.sub_layers) << 4 | u16::from(self.chroma));
      put.u8(self.bit_depth << 5 | 0x1F);
      let (constraints, len) = self.constraints.bytes();
      put.u8(len as u8); // num_bytes_constraint_info
      put.u8(self.profile << 1 | self.tier);
      put.u8(self.level);
      // The frame-only and multilayer flags, then the constraint
      // information in the six bits after them and the bytes after that.
      let flags = u8::from(self.frame_only) << 7 | u8::from(self.multilayer) << 6;
      put.u8(flags | constraints[0]);
      put.bytes(&constraints[1..len]);
      let lower = self.lower_sub_layers();
      if !lower.is_empty() {
        // ptl_sublayer_level_present_flag, from the highest lower
        // sub-layer's at bit 7 down; then ptl_reserved_zero_bit.
        put.u8(
          lower
            .iter()
            .rev()
            .enumerate()
            .fold(0, |flags, (down, level)| {
              flags | u8::from(level.is_some()) << (7 - down)
            }),
        );
      }
      for &level in lower.iter().rev().flatten() {
        put.u8(level); // sublayer_level_idc, from the highest written down
      }
      put.u8(self.sub_profile_count);
      for &sub_profile in &self.sub_profiles[..usize::from(self.sub_profile_count)] {
        put.be32(sub_profile);
      }
      // Each within 16 bits: `of` refused a record that writes them past.
      put.be16(self.width as u16);
      put.be16(self.height as u16);
      put.be16(0); // avg_frame_rate
    }
    put.u8(self.arrays().count() as u8);
    for (index, group) in self.arrays() {
      let complete = self.complete && matches!(index, DCI | VPS | SPS | PPS);
      put.u8(u8::from(complete) << 7 | ARRAYS[index].0);
      if counted(index) {
        put.be16(group.count as u16);
      }
      for unit in annexb::units(self.config) {
        if array(unit) == Some(index) {
          put.unit(unit);
        }
      }
    }
  }
}
