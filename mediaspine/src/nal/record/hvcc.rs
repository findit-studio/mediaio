//! HEVC's `HEVCDecoderConfigurationRecord`.

use super::{
  super::{annexb, sets::SetCodec},
  Fed, Field, Frame, Group, Put, RecordError, ShortBuffer, Sink, Stop, UnitKind,
  bits::Bits,
  identified,
};

/// The NAL unit types the record keeps, in its arrays' order (H.265, Table
/// 7-1; `hevc.c` 1278–1280), and the kind each is named by.
const ARRAYS: [(u8, UnitKind); 5] = [
  (32, UnitKind::Vps),
  (33, UnitKind::Sps),
  (34, UnitKind::Pps),
  (39, UnitKind::PrefixSei),
  (40, UnitKind::SuffixSei),
];

/// The SEI units' arrays.
const PREFIX_SEI: usize = 3;
const SUFFIX_SEI: usize = 4;

/// The arrays `array_completeness` is declared of: the parameter sets'.
const PARAMETER_SETS: usize = 3;

/// The most units an array counts, in its 16 bits (`hevc.c` 847–848).
const UNITS_MOST: usize = u16::MAX as usize;

/// The most parameter sets of each kind a complete record holds, an id
/// each: 16 VPSs, 16 SPSs, 64 PPSs (H.265, 7.4.3.1, 7.4.3.2.1, 7.4.3.3.1;
/// `hevc.c` 1087–1093).
const COMPLETE_MOST: [usize; PARAMETER_SETS] = [16, 16, 64];

/// The most sub-layers less one a parameter set declares (H.265, 7.4.3.1,
/// 7.4.3.2.1).
const SUB_LAYERS_MOST: u32 = 6;

/// The most bit depth less 8 the record's three bits hold.
const BIT_DEPTH_MOST: u8 = 7;

/// `min_spatial_segmentation_idc`'s most, the record's 12 bits (H.265,
/// E.3.1; `hevc.c` 32).
const SPATIAL_SEGMENTATION_MOST: u32 = 4095;

/// The `nuh_layer_id` H.265 reserves, which FFmpeg's CBS refuses and its
/// parser drops (7.4.2.2; `cbs_h265_syntax_template.c` 44, `h2645_parse.c`
/// 650–651).
const LAYER_ID_RESERVED: u8 = 63;

/// The array a unit is kept in, by its header's `nal_unit_type`; `None` for
/// a unit the record leaves out, an empty one among them.
fn array(unit: &[u8]) -> Option<usize> {
  let kind = (unit.first()? >> 1) & 0x3F;
  ARRAYS.iter().position(|&(kept, _)| kept == kind)
}

/// The header of a unit of the array `index` (H.265, 7.3.1.2), its two
/// bytes `first` and `second`, as 7.4.2.2 requires it — a
/// `forbidden_zero_bit` of 0, which FFmpeg's parser drops a unit of; a
/// `nuh_layer_id` short of 63; a `nuh_temporal_id_plus1` not 0, which
/// FFmpeg's parser drops, and of 1 — a TemporalId of 0 — for a VPS and an
/// SPS — and its layer; or its field, where it is not.
fn header(first: u8, second: u8, index: usize) -> Result<u8, Field> {
  let layer = (first & 1) << 5 | second >> 3;
  let temporal_id_plus1 = second & 0x07;
  if first & 0x80 != 0 {
    Err(Field::ForbiddenZeroBit)
  } else if layer == LAYER_ID_RESERVED {
    Err(Field::LayerId)
  } else if temporal_id_plus1 == 0 || (temporal_id_plus1 != 1 && index < 2) {
    Err(Field::TemporalId)
  } else {
    Ok(layer)
  }
}

/// Kinds of SEI message, a bit each (H.265, Table D.1): those an HEVC record's
/// SEI is judged by, as FFmpeg's decoder reads them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct SeiKinds(u8);

impl SeiKinds {
  /// None.
  pub(crate) const NONE: Self = Self(0);
  /// User data unregistered (payload type 5) and the 3D reference displays
  /// information (176): handed with every picture where the record the decoder
  /// opens with holds them, and with one picture or none where a stream does
  /// ([`Hvcc::sei_repeated`]; `sei.h` 35, 127).
  pub(crate) const ONCE: Self = Self(1);
  /// A mastering display colour volume (137), which a stream's decoder keeps
  /// for the coded video sequence ([`RecordSei`](crate::nal::sets::RecordSei)).
  pub(crate) const MASTERING: Self = Self(2);
  /// A content light level (144), kept as [`Self::MASTERING`] is.
  pub(crate) const LIGHT: Self = Self(4);

  /// The kind of a message of payload type `kind`.
  const fn of(kind: u64) -> Self {
    match kind {
      5 | 176 => Self::ONCE,
      137 => Self::MASTERING,
      144 => Self::LIGHT,
      _ => Self::NONE,
    }
  }

  /// Both.
  pub(crate) const fn and(self, other: Self) -> Self {
    Self(self.0 | other.0)
  }

  /// Those of `self` that are not of `other`.
  pub(crate) const fn but(self, other: Self) -> Self {
    Self(self.0 & !other.0)
  }

  /// Whether it holds every kind of `other`.
  pub(crate) const fn holds(self, other: Self) -> bool {
    self.0 & other.0 == other.0
  }

  /// Whether it holds none.
  pub(crate) const fn is_none(self) -> bool {
    self.0 == 0
  }
}

/// The kinds of the messages the prefix SEI unit whose payload, past its
/// header, is `payload` holds ([`SeiKinds`]), its messages read as FFmpeg reads
/// them (`decode_nal_sei_message`, `hevc/sei.c` 264–319): each its type's
/// bytes and its size's, `0xFF` and one more, and its payload, until the bytes
/// before the last end; the last byte, the RBSP's trailing bits, none's. A
/// message that does not fit ends the reading, and so does one the decoder
/// refuses ([`message`]): what it read before it, it keeps.
pub(crate) fn sei_kinds(payload: &[u8]) -> SeiKinds {
  /// A value of bytes of `0xFF` and one more, each read where `need` bytes
  /// are left of `left`.
  fn value(bits: &mut Bits<'_>, left: &mut u64, need: u64) -> Option<u64> {
    let mut sum = 0_u64;
    loop {
      if *left < need {
        return None;
      }
      let byte = bits.bits(8).ok()?;
      *left -= 1;
      sum += u64::from(byte);
      if byte != 0xFF {
        return Some(sum);
      }
    }
  }
  // The RBSP's bytes, the emulation prevention dropped, but the last.
  let mut bits = Bits::new(payload);
  let mut count = 0_u64;
  while bits.bits(8).is_ok() {
    count += 1;
  }
  let mut left = count.saturating_sub(1);
  let mut bits = Bits::new(payload);
  let mut kinds = SeiKinds::NONE;
  while left > 0 {
    // A type read while two bytes are left, a size while one is.
    let Some(kind) = value(&mut bits, &mut left, 2) else {
      break;
    };
    let Some(size) = value(&mut bits, &mut left, 1) else {
      break;
    };
    if size > left {
      break;
    }
    left -= size;
    let Some(read) = message(kind, size, &mut bits) else {
      break;
    };
    kinds = kinds.and(read);
  }
  kinds
}

/// What FFmpeg's decoder makes of a prefix SEI message of the type `kind`,
/// whose `size` bytes of payload `bits` reads next, and reads: its kind
/// ([`SeiKinds`]); or `None`, where the decoder refuses it for
/// its bytes, which ends its reading of the unit — user data of fewer than its
/// 16 bytes of UUID (`h2645_sei.c` 67–76), a mastering display colour volume
/// of fewer than 24 (240–246), a content light level of fewer than 4
/// (269–273), an alternative transfer characteristics of none (157–161), an
/// ambient viewing environment of fewer than 8, of no illuminance, or of a
/// light's `x` or `y` past 50,000 (169–191).
///
/// A message the decoder reads bit by bit and refuses for its values — a
/// picture timing (`hevc/sei.c` 52–80), the 3D reference displays
/// information (168–221) and a film grain among them — is taken as read: of
/// those the caller may say more than the decoder hands, never less.
fn message(kind: u64, size: u64, bits: &mut Bits<'_>) -> Option<SeiKinds> {
  let least = match kind {
    5 => 16,
    137 => 24,
    144 => 4,
    147 => 1,
    148 => 8,
    _ => 0,
  };
  if size < least {
    return None;
  }
  let mut read = 0;
  if kind == 148 {
    let illuminance = bits.bits(32).ok()?;
    let (x, y) = (bits.bits(16).ok()?, bits.bits(16).ok()?);
    if illuminance == 0 || x > 50_000 || y > 50_000 {
      return None;
    }
    read = 64;
  }
  bits.skip(size * 8 - read).ok()?;
  Some(SeiKinds::of(kind))
}

/// HEVC's `HEVCDecoderConfigurationRecord` (ISO/IEC 14496-15, 8.3.3.1), of
/// an Annex B configuration: what `hvcC` holds, and Matroska's CodecPrivate
/// and FLV's sequence header for HEVC.
///
/// As `ff_isom_write_hvcc` writes it (`libavformat/hevc.c` 1293–1406,
/// `hvcc_write` 964–1202, in FFmpeg 9.0.2):
///
/// - **the units kept**: every VPS, SPS, PPS, prefix SEI and suffix SEI
///   unit (types 32, 33, 34, 39, 40), an array a kind in that order, each
///   array's units in the configuration's order;
/// - **the profile, tier and level**: of every VPS and SPS in turn — the
///   profile space the last one's; the tier and the profile the highest;
///   the level the highest of the highest tier; the compatibility and the
///   constraint flags those every one sets (`hvcc_update_ptl`, 95–149);
/// - **the chroma format, the bit depths and the temporal id nesting**: the
///   last SPS's; **the temporal layers**: the most any VPS or SPS declares;
/// - **`min_spatial_segmentation_idc`**: the least any SPS's VUI declares,
///   and 0 where none does — or where the least is past the 0 to 4095
///   H.265 allows, which is said
///   ([`segmentation_dropped`](Self::segmentation_dropped)); **the
///   parallelism type**: the last PPS's — tiles 2, wavefronts 3, both 0,
///   neither 1 — and 0 where no spatial segmentation is written;
/// - the average frame rate 0, the constant frame rate 0, and a length
///   size of four bytes.
///
/// `complete` is the parameter sets' arrays' `array_completeness`: whether
/// the record holds every parameter set of the stream, so that the samples
/// hold none — `hvc1`'s promise, and not `hev1`'s (14496-15, 8.3.3.1.2).
/// FFmpeg declares it of MP4's `hvc1` alone (`movenc.c` 1645–1650), and
/// not of Matroska's nor FLV's records (`matroskaenc.c` 1176; `flvenc.c`
/// 889). A complete record must hold a VPS, an SPS and a PPS.
///
/// **The base layer alone.** A unit of a layer above the base is refused
/// ([`RecordError::UpperLayer`]): FFmpeg leaves such units out of `hvcC`
/// but an alpha layer's, and writes the layers above the base in `lhvC`,
/// which is not made here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hvcc<'a> {
  config: &'a [u8],
  complete: bool,
  profile_space: u8,
  tier: u8,
  profile: u8,
  compatibility: u32,
  /// The 48 constraint indicator flags.
  constraints: u64,
  level: u8,
  /// The least `min_spatial_segmentation_idc` read, where one is.
  spatial_segmentation: Option<u32>,
  parallelism: u8,
  chroma: u8,
  luma: u8,
  chroma_depth: u8,
  temporal_layers: u8,
  nested: bool,
  /// The kinds of the messages its prefix SEI units hold
  /// ([`sei_repeated`](Self::sei_repeated)).
  sei: SeiKinds,
  groups: [Group; ARRAYS.len()],
}

impl<'a> Hvcc<'a> {
  /// The record of the Annex B configuration `config`, its parameter sets'
  /// arrays declared `complete` or not; or what refuses it. Nothing is
  /// allocated.
  ///
  /// Refused: a configuration that does not open on a start code
  /// ([`RecordError::NotAnnexB`]); a kept unit of more than 65 535 bytes
  /// ([`RecordError::UnitTooLong`]); more than 65 535 units of a kind, or,
  /// of a complete record, more than 16 VPSs, 16 SPSs or 64 PPSs
  /// ([`RecordError::TooMany`]); a complete record of no VPS, no SPS or no
  /// PPS ([`RecordError::Missing`]); a kept unit whose header H.265 does not allow — a
  /// `forbidden_zero_bit` of 1, the reserved `nuh_layer_id` 63, a
  /// `nuh_temporal_id_plus1` of 0, a TemporalId past 0 of a VPS or an SPS
  /// ([`RecordError::Invalid`]); a kept unit of a layer above the base
  /// ([`RecordError::UpperLayer`]); a parameter set that ends before the
  /// record's fields ([`RecordError::Truncated`]) or holds a value the
  /// standard does not allow on the way to them ([`RecordError::Invalid`]);
  /// a last SPS of a bit depth of sixteen, which the record's three bits do
  /// not hold ([`RecordError::Unrepresentable`]); a parameter set that ends
  /// before its identifiers ([`RecordError::Unidentified`]), one of two of an
  /// identifier that differ ([`RecordError::Conflicting`]), and an SPS or a
  /// PPS that names a VPS or an SPS the configuration does not hold
  /// ([`RecordError::Unresolved`]) — of a record that is not complete too, so
  /// that one of an SPS and a PPS and no VPS is refused.
  pub fn of(config: &'a [u8], complete: bool) -> Result<Self, RecordError> {
    if !annexb::opens_on_start_code(config) {
      return Err(RecordError::NotAnnexB);
    }
    let mut record = Self {
      config,
      complete,
      profile_space: 0,
      tier: 0,
      profile: 0,
      compatibility: u32::MAX,
      constraints: (1 << 48) - 1,
      level: 0,
      spatial_segmentation: None,
      parallelism: 0,
      chroma: 0,
      luma: 0,
      chroma_depth: 0,
      temporal_layers: 0,
      nested: false,
      sei: SeiKinds::NONE,
      groups: [Group::default(); ARRAYS.len()],
    };
    for unit in annexb::units(config) {
      let Some(index) = array(unit) else {
        continue;
      };
      let kind = ARRAYS[index].1;
      // The header's two bytes: the type, the layer and the temporal id.
      let &[first, second, ref payload @ ..] = unit else {
        return Err(RecordError::Truncated(kind));
      };
      let layer =
        header(first, second, index).map_err(|field| RecordError::Invalid { kind, field })?;
      if layer != 0 {
        return Err(RecordError::UpperLayer(kind));
      }
      record.groups[index].add(unit, kind, UNITS_MOST)?;
      let mut bits = Bits::new(payload);
      match kind {
        UnitKind::Vps => record.vps(&mut bits),
        UnitKind::Sps => record.sps(&mut bits),
        UnitKind::Pps => record.pps(&mut bits),
        UnitKind::PrefixSei => {
          record.sei = record.sei.and(sei_kinds(payload));
          Ok(())
        }
        _ => Ok(()),
      }
      .map_err(|stop| stop.of(kind))?;
    }
    // The bit depths the record writes are the last SPS's (`hevc.c`
    // 698–699, 1137–1148), each in three bits.
    if record.luma > BIT_DEPTH_MOST || record.chroma_depth > BIT_DEPTH_MOST {
      return Err(RecordError::Unrepresentable {
        kind: UnitKind::Sps,
        field: Field::BitDepth,
      });
    }
    if complete {
      for (index, most) in COMPLETE_MOST.into_iter().enumerate() {
        let kind = ARRAYS[index].1;
        match record.groups[index].count {
          0 => return Err(RecordError::Missing(kind)),
          count if count > most => return Err(RecordError::TooMany { kind, most }),
          _ => {}
        }
      }
    }
    identified::check(
      SetCodec::Hevc,
      annexb::units(config).filter_map(|unit| Some((ARRAYS[array(unit)?].1, unit))),
    )?;
    Ok(record)
  }

  /// Whether the record holds an SEI unit (types 39 and 40), prefix or suffix.
  pub const fn holds_sei(&self) -> bool {
    self.groups[PREFIX_SEI].count + self.groups[SUFFIX_SEI].count > 0
  }

  /// Whether a prefix SEI unit of the record holds a message FFmpeg's decoder
  /// hands with every picture where the record is the one it opens with, and
  /// with one picture alone, or none, where it reads it in a stream: for the
  /// caller to say so.
  ///
  /// FFmpeg 9.0.2's HEVC decoder reads the SEI of the record it opens with
  /// (`hevc/parse.c` 59–61), and moves into its context what
  /// `h2645_sei_to_side_data` makes of it — the user data unregistered, the
  /// ambient viewing environment, the mastering display colour volume and the
  /// content light level (`h2645_sei.c` 378–516) — and the 3D reference
  /// displays information (`hevc_sei_to_context`, `hevcdec.c` 4112–4159,
  /// called at 4184); its context's side data it puts on each frame that has
  /// none of its type (`decode.c` 1604–1612). Read in a stream, as the SEI of
  /// a packet:
  ///
  /// - **once**: user data unregistered (payload type 5), handed with the next
  ///   picture and dropped (`h2645_sei.c` 380–390); the 3D reference displays
  ///   information (176), handed with none (`hevcdec.c` 4116);
  /// - **kept**: the ambient viewing environment (148), until the decoder is
  ///   flushed (`h2645_sei.c` 392); the mastering display colour volume (137)
  ///   and the content light level (144), for the coded video sequence
  ///   (`hevcdec.c` 3074–3082), and so with every picture of a stream that
  ///   states them at each IRAP picture, as x265's do — which a record's, stated
  ///   for the stream, is;
  /// - every other the decoder reads alike wherever it stands: a record's is in
  ///   its state as a first packet's is, for its first picture
  ///   (`ff_h2645_sei_to_frame`, `h2645_sei.c` 518–695; `hevcdec.c` 3085–3150).
  ///
  /// So of 5 and 176 alone it is said here: a record of no other SEI reads as
  /// its stream would — but where a later coded video sequence states neither
  /// its mastering display nor its content light level, which the record's
  /// outlives in the decoder's context: that is judged packet by packet
  /// ([`RecordSei`](crate::nal::sets::RecordSei); Codex final review of
  /// 5477665, 405). A message the decoder cannot read, or refuses for its
  /// bytes, ends what it reads of the unit (`hevc/sei.c` 264–319, 225–250), and
  /// so does this.
  pub const fn sei_repeated(&self) -> bool {
    self.sei.holds(SeiKinds::ONCE)
  }

  /// The kinds of the messages its prefix SEI units hold.
  pub(crate) const fn sei_kinds(&self) -> SeiKinds {
    self.sei
  }

  /// A VPS, to its profile, tier and level (H.265, 7.3.2.1).
  fn vps(&mut self, bits: &mut Bits<'_>) -> Result<(), Stop> {
    // vps_video_parameter_set_id, vps_base_layer_internal_flag,
    // vps_base_layer_available_flag, vps_max_layers_minus1.
    bits.skip(4 + 1 + 1 + 6)?;
    let sub_layers = self.sub_layers(bits)?;
    // vps_temporal_id_nesting_flag, vps_reserved_0xffff_16bits.
    bits.skip(1 + 16)?;
    self.profile_tier_level(bits, sub_layers)
  }

  /// `vps_max_sub_layers_minus1` or `sps_max_sub_layers_minus1`, the
  /// record's temporal layers raised to it.
  fn sub_layers(&mut self, bits: &mut Bits<'_>) -> Result<u32, Stop> {
    let sub_layers = bits.bits(3)?;
    if sub_layers > SUB_LAYERS_MOST {
      return Err(Stop::Invalid(Field::SubLayers));
    }
    self.temporal_layers = self.temporal_layers.max(sub_layers as u8 + 1);
    Ok(sub_layers)
  }

  /// `profile_tier_level(1, sub_layers)` (H.265, 7.3.3), its general part
  /// folded into the record's as `hvcc_update_ptl` folds it (`hevc.c`
  /// 98–150).
  fn profile_tier_level(&mut self, bits: &mut Bits<'_>, sub_layers: u32) -> Result<(), Stop> {
    let profile_space = bits.bits(2)? as u8;
    let tier = bits.bits(1)? as u8;
    let profile = bits.bits(5)? as u8;
    let compatibility = bits.bits(32)?;
    let constraints = (u64::from(bits.bits(16)?) << 32) | u64::from(bits.bits(32)?);
    let level = bits.bits(8)? as u8;

    self.profile_space = profile_space;
    self.level = if self.tier < tier {
      level
    } else {
      self.level.max(level)
    };
    self.tier = self.tier.max(tier);
    self.profile = self.profile.max(profile);
    self.compatibility &= compatibility;
    self.constraints &= constraints;

    let mut present = [(false, false); SUB_LAYERS_MOST as usize];
    for present in present.iter_mut().take(sub_layers as usize) {
      // sub_layer_profile_present_flag, sub_layer_level_present_flag.
      *present = (bits.flag()?, bits.flag()?);
    }
    if sub_layers > 0 {
      // reserved_zero_2bits, of each sub-layer up to the eighth.
      bits.skip(u64::from(8 - sub_layers) * 2)?;
    }
    for &(profile, level) in present.iter().take(sub_layers as usize) {
      if profile {
        // The sub-layer's profile space, tier, profile, compatibility and
        // constraint flags.
        bits.skip(88)?;
      }
      if level {
        bits.skip(8)?;
      }
    }
    Ok(())
  }

  /// An SPS of the base layer, to its VUI's `min_spatial_segmentation_idc`
  /// (H.265, 7.3.2.2.1).
  fn sps(&mut self, bits: &mut Bits<'_>) -> Result<(), Stop> {
    bits.skip(4)?; // sps_video_parameter_set_id
    let sub_layers = self.sub_layers(bits)?;
    self.nested = bits.flag()?; // sps_temporal_id_nesting_flag
    self.profile_tier_level(bits, sub_layers)?;
    bits.ue()?; // sps_seq_parameter_set_id
    let chroma = bits.ue()?;
    if chroma > 3 {
      return Err(Stop::Invalid(Field::ChromaFormat));
    }
    if chroma == 3 {
      bits.skip(1)?; // separate_colour_plane_flag
    }
    bits.skip_ue(2)?; // pic_width_in_luma_samples, pic_height_in_luma_samples
    if bits.flag()? {
      bits.skip_ue(4)?; // the conformance window's offsets
    }
    // bit_depth_luma_minus8 and bit_depth_chroma_minus8: sixteen bits the
    // standard's most, and one past the record's field, which `of` holds
    // the last SPS's to.
    let mut depth = || match bits.ue()? {
      depth @ 0..=8 => Ok(depth as u8),
      _ => Err(Stop::Invalid(Field::BitDepth)),
    };
    let luma = depth()?;
    let chroma_depth = depth()?;
    self.chroma = chroma as u8;
    self.luma = luma;
    self.chroma_depth = chroma_depth;

    let order_count_bits = bits.ue()?; // log2_max_pic_order_cnt_lsb_minus4
    if order_count_bits > 12 {
      return Err(Stop::Invalid(Field::PicOrderCntLsb));
    }
    // sps_sub_layer_ordering_info_present_flag: every sub-layer's, or the
    // highest's alone.
    let first = if bits.flag()? { 0 } else { sub_layers };
    for _ in first..=sub_layers {
      bits.skip_ue(3)?;
    }
    // The coding block's and the transform block's sizes and depths.
    bits.skip_ue(6)?;
    // scaling_list_enabled_flag, sps_scaling_list_data_present_flag.
    if bits.flag()? && bits.flag()? {
      Self::scaling_list_data(bits)?;
    }
    bits.skip(2)?; // amp_enabled_flag, sample_adaptive_offset_enabled_flag
    if bits.flag()? {
      // pcm_enabled_flag: its bit depths, its block sizes, its loop filter.
      bits.skip(4 + 4)?;
      bits.skip_ue(2)?;
      bits.skip(1)?;
    }
    let sets = bits.ue()?; // num_short_term_ref_pic_sets
    if sets > 64 {
      return Err(Stop::Invalid(Field::ShortTermRefPicSets));
    }
    let mut pictures = 0;
    for index in 0..sets {
      pictures = Self::short_term_ref_pic_set(bits, index, pictures)?;
    }
    if bits.flag()? {
      // long_term_ref_pics_present_flag
      let count = bits.ue()?; // num_long_term_ref_pics_sps
      if count > 32 {
        return Err(Stop::Invalid(Field::LongTermRefPics));
      }
      // lt_ref_pic_poc_lsb_sps and used_by_curr_pic_lt_sps_flag, of each.
      bits.skip(u64::from(count) * u64::from(order_count_bits + 4 + 1))?;
    }
    // sps_temporal_mvp_enabled_flag, strong_intra_smoothing_enabled_flag.
    bits.skip(2)?;
    if bits.flag()? {
      self.vui(bits, sub_layers)?;
    }
    Ok(())
  }

  /// `scaling_list_data()` (H.265, 7.3.4), read and dropped.
  fn scaling_list_data(bits: &mut Bits<'_>) -> Result<(), Stop> {
    for size in 0..4_u32 {
      let matrices = if size == 3 { 2 } else { 6 };
      for _ in 0..matrices {
        if !bits.flag()? {
          // scaling_list_pred_mode_flag 0: scaling_list_pred_matrix_id_delta.
          bits.ue()?;
          continue;
        }
        if size > 1 {
          bits.skip_se()?; // scaling_list_dc_coef_minus8
        }
        for _ in 0..64.min(1_u32 << (4 + (size << 1))) {
          bits.skip_se()?; // scaling_list_delta_coef
        }
      }
    }
    Ok(())
  }

  /// `st_ref_pic_set(index)` of an SPS (H.265, 7.3.7), `previous` the
  /// pictures the set before it holds: read and dropped, but for the
  /// pictures it holds itself, which the next set's syntax depends on.
  fn short_term_ref_pic_set(bits: &mut Bits<'_>, index: u32, previous: u64) -> Result<u64, Stop> {
    // inter_ref_pic_set_prediction_flag: never the first set's.
    if index != 0 && bits.flag()? {
      bits.skip(1)?; // delta_rps_sign
      bits.ue()?; // abs_delta_rps_minus1
      let mut pictures = 0;
      for _ in 0..=previous {
        // used_by_curr_pic_flag, and use_delta_flag where it is 0: a
        // picture is the set's where either is 1.
        if bits.flag()? || bits.flag()? {
          pictures += 1;
        }
      }
      Ok(pictures)
    } else {
      let negative = bits.ue()?; // num_negative_pics
      let positive = bits.ue()?; // num_positive_pics
      let pictures = u64::from(negative) + u64::from(positive);
      for _ in 0..pictures {
        bits.ue()?; // delta_poc_s0_minus1 or delta_poc_s1_minus1
        bits.skip(1)?; // used_by_curr_pic_s0_flag or used_by_curr_pic_s1_flag
      }
      Ok(pictures)
    }
  }

  /// `vui_parameters()` (H.265, E.2.1), to `min_spatial_segmentation_idc`,
  /// the record's lowered to it.
  fn vui(&mut self, bits: &mut Bits<'_>, sub_layers: u32) -> Result<(), Stop> {
    // aspect_ratio_info_present_flag; aspect_ratio_idc, and the extended
    // one's sar_width and sar_height.
    if bits.flag()? && bits.bits(8)? == 255 {
      bits.skip(32)?;
    }
    if bits.flag()? {
      bits.skip(1)?; // overscan_appropriate_flag
    }
    if bits.flag()? {
      // video_signal_type_present_flag: video_format, video_full_range_flag
      bits.skip(4)?;
      if bits.flag()? {
        // colour_primaries, transfer_characteristics, matrix_coeffs
        bits.skip(24)?;
      }
    }
    if bits.flag()? {
      bits.skip_ue(2)?; // the chroma sample locations
    }
    // neutral_chroma_indication_flag, field_seq_flag,
    // frame_field_info_present_flag.
    bits.skip(3)?;
    if bits.flag()? {
      bits.skip_ue(4)?; // the default display window's offsets
    }
    if bits.flag()? {
      // vui_timing_info_present_flag: vui_num_units_in_tick, vui_time_scale
      bits.skip(64)?;
      if bits.flag()? {
        bits.ue()?; // vui_num_ticks_poc_diff_one_minus1
      }
      if bits.flag()? {
        Self::hrd_parameters(bits, sub_layers)?;
      }
    }
    if bits.flag()? {
      // bitstream_restriction_flag: tiles_fixed_structure_flag,
      // motion_vectors_over_pic_boundaries_flag,
      // restricted_ref_pic_lists_flag.
      bits.skip(3)?;
      let read = bits.ue()?;
      self.spatial_segmentation = Some(
        self
          .spatial_segmentation
          .map_or(read, |least| least.min(read)),
      );
    }
    Ok(())
  }

  /// `hrd_parameters(1, sub_layers)` (H.265, E.2.2), read and dropped.
  fn hrd_parameters(bits: &mut Bits<'_>, sub_layers: u32) -> Result<(), Stop> {
    let nal = bits.flag()?; // nal_hrd_parameters_present_flag
    let vcl = bits.flag()?; // vcl_hrd_parameters_present_flag
    let mut sub_pictures = false;
    if nal || vcl {
      sub_pictures = bits.flag()?; // sub_pic_hrd_params_present_flag
      if sub_pictures {
        // tick_divisor_minus2, du_cpb_removal_delay_increment_length_minus1,
        // sub_pic_cpb_params_in_pic_timing_sei_flag,
        // dpb_output_delay_du_length_minus1.
        bits.skip(8 + 5 + 1 + 5)?;
      }
      bits.skip(4 + 4)?; // bit_rate_scale, cpb_size_scale
      if sub_pictures {
        bits.skip(4)?; // cpb_size_du_scale
      }
      // initial_cpb_removal_delay_length_minus1,
      // au_cpb_removal_delay_length_minus1, dpb_output_delay_length_minus1.
      bits.skip(5 + 5 + 5)?;
    }
    for _ in 0..=sub_layers {
      // fixed_pic_rate_general_flag, and fixed_pic_rate_within_cvs_flag,
      // which is written only where the first is 0 and is 1 where it is not.
      let fixed = bits.flag()? || bits.flag()?;
      let low_delay = if fixed {
        bits.ue()?; // elemental_duration_in_tc_minus1
        false
      } else {
        bits.flag()? // low_delay_hrd_flag
      };
      let buffers = if low_delay {
        0
      } else {
        match bits.ue()? {
          buffers @ 0..=31 => buffers, // cpb_cnt_minus1
          _ => return Err(Stop::Invalid(Field::CpbCount)),
        }
      };
      // sub_layer_hrd_parameters(), the NAL's and the VCL's.
      for _ in 0..u32::from(nal) + u32::from(vcl) {
        for _ in 0..=buffers {
          bits.skip_ue(2)?; // bit_rate_value_minus1, cpb_size_value_minus1
          if sub_pictures {
            // cpb_size_du_value_minus1, bit_rate_du_value_minus1.
            bits.skip_ue(2)?;
          }
          bits.skip(1)?; // cbr_flag
        }
      }
    }
    Ok(())
  }

  /// A PPS, to its tiles and wavefronts (H.265, 7.3.2.3.1): the record's
  /// parallelism type the last one's (`hevc.c` 813–820).
  fn pps(&mut self, bits: &mut Bits<'_>) -> Result<(), Stop> {
    // pps_pic_parameter_set_id, pps_seq_parameter_set_id.
    bits.skip_ue(2)?;
    // dependent_slice_segments_enabled_flag, output_flag_present_flag,
    // num_extra_slice_header_bits, sign_data_hiding_enabled_flag,
    // cabac_init_present_flag.
    bits.skip(1 + 1 + 3 + 1 + 1)?;
    // num_ref_idx_l0_default_active_minus1 and l1's.
    bits.skip_ue(2)?;
    bits.skip_se()?; // init_qp_minus26
    // constrained_intra_pred_flag, transform_skip_enabled_flag.
    bits.skip(2)?;
    if bits.flag()? {
      bits.ue()?; // cu_qp_delta_enabled_flag: diff_cu_qp_delta_depth
    }
    bits.skip_se()?; // pps_cb_qp_offset
    bits.skip_se()?; // pps_cr_qp_offset
    // pps_slice_chroma_qp_offsets_present_flag, weighted_pred_flag,
    // weighted_bipred_flag, transquant_bypass_enabled_flag.
    bits.skip(4)?;
    let tiles = bits.flag()?; // tiles_enabled_flag
    let wavefronts = bits.flag()?; // entropy_coding_sync_enabled_flag
    self.parallelism = match (wavefronts, tiles) {
      (true, true) => 0,
      (true, false) => 3,
      (false, true) => 2,
      (false, false) => 1,
    };
    Ok(())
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
    // The 23 bytes before the arrays; of each array its type, its count
    // and its units.
    23 + self
      .arrays()
      .map(|(_, group)| 3 + group.bytes)
      .sum::<usize>()
  }

  /// Whether the record holds no byte: never, a record holding its 23
  /// bytes at the least.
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

  /// The spatial segmentation and the parallelism type as the record
  /// writes them: no segmentation declared, or one past the field, none,
  /// and no parallelism type of it (`hevc.c` 979–988).
  fn segmentation(&self) -> (u16, u8) {
    match self.spatial_segmentation {
      Some(least @ 1..=SPATIAL_SEGMENTATION_MOST) => (least as u16, self.parallelism),
      _ => (0, 0),
    }
  }

  /// Whether the least `min_spatial_segmentation_idc` the SPSs declare is
  /// past the 0 to 4095 H.265 allows (E.3.1) and the record's 12 bits —
  /// 4096, which FFmpeg's writer takes for within them — and so written as
  /// no segmentation, and of no parallelism type: for the caller to say
  /// so.
  pub fn segmentation_dropped(&self) -> bool {
    self
      .spatial_segmentation
      .is_some_and(|least| least > SPATIAL_SEGMENTATION_MOST)
  }

  /// Whether `other` writes the record this does, byte for byte: of two
  /// configurations that differ in what a record does not hold — the
  /// length of a start code, the zeros after a unit, a unit it leaves out
  /// — as of two that are one. Nothing is allocated.
  pub fn same_record(&self, other: &Self) -> bool {
    // The most a record frames: its 23 bytes, and of each of five arrays
    // its type and count.
    let frame = |record: &Self| Frame::<38>::of(|frame| record.put(frame));
    frame(self).as_bytes() == frame(other).as_bytes() && self.units().eq(other.units())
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
    let (spatial_segmentation, parallelism) = self.segmentation();
    put.u8(1); // configurationVersion
    put.u8(self.profile_space << 6 | self.tier << 5 | self.profile);
    put.be32(self.compatibility);
    put.be32((self.constraints >> 16) as u32);
    put.be16(self.constraints as u16);
    put.u8(self.level);
    put.be16(0xF000 | spatial_segmentation);
    put.u8(0xFC | parallelism);
    put.u8(0xFC | self.chroma);
    put.u8(0xF8 | self.luma);
    put.u8(0xF8 | self.chroma_depth);
    put.be16(0); // avgFrameRate
    // constantFrameRate 0, numTemporalLayers, temporalIdNested,
    // lengthSizeMinusOne 3.
    put.u8(self.temporal_layers << 3 | u8::from(self.nested) << 2 | 3);
    put.u8(self.arrays().count() as u8);
    for (index, group) in self.arrays() {
      let complete = self.complete && index < PARAMETER_SETS;
      put.u8(u8::from(complete) << 7 | ARRAYS[index].0);
      put.be16(group.count as u16);
      for unit in annexb::units(self.config) {
        if array(unit) == Some(index) {
          put.unit(unit);
        }
      }
    }
  }
}
