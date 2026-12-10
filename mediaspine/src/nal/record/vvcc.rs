//! VVC's `VvcDecoderConfigurationRecord`.

use super::{
  super::annexb, Fed, Field, Frame, Group, Put, RecordError, ShortBuffer, Sink, Stop, UnitKind,
  bits::Bits,
};

/// The NAL unit types the record keeps, in its arrays' order (H.266, Table
/// 5; `vvc.c` 914–916), and the kind each is named by.
const ARRAYS: [(u8, UnitKind); 6] = [
  (12, UnitKind::Opi),
  (14, UnitKind::Vps),
  (15, UnitKind::Sps),
  (16, UnitKind::Pps),
  (23, UnitKind::PrefixSei),
  (24, UnitKind::SuffixSei),
];

/// The arrays' indexes, by kind.
const OPI: usize = 0;
const VPS: usize = 1;
const SPS: usize = 2;
const PPS: usize = 3;

/// The most units of each kind the record holds: one operating point
/// information unit, its array written with no count; 16 VPSs, 16 SPSs and
/// 64 PPSs, an id each (H.266, 7.4.3.3, 7.4.3.4, 7.4.3.5; `vvc.c` 683–688);
/// and an SEI array's 16 bits.
const UNITS_MOST: [usize; ARRAYS.len()] = [1, 16, 16, 64, u16::MAX as usize, u16::MAX as usize];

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

/// `general_constraint_info` as 14496-15's `VvcPTLRecord` holds it, its
/// bits written in their order from the byte's third: the two before them,
/// the frame-only and multilayer flags, are folded apart, and left 0.
struct Constraints {
  bytes: [u8; CONSTRAINT_BYTES_MOST],
  /// The bits written, the two flags' among them.
  at: usize,
}

impl Constraints {
  const fn new() -> Self {
    Self {
      bytes: [0; CONSTRAINT_BYTES_MOST],
      at: 2,
    }
  }

  /// `value`'s low `count` bits, the highest first.
  fn put(&mut self, value: u32, count: u32) {
    for bit in (0..count).rev() {
      if value >> bit & 1 == 1 {
        self.bytes[self.at / 8] |= 0x80 >> (self.at % 8);
      }
      self.at += 1;
    }
  }

  /// `count` bits of `bits`, copied in their order.
  fn copy(&mut self, bits: &mut Bits<'_>, mut count: u32) -> Result<(), Stop> {
    while count > 0 {
      let step = count.min(32);
      self.put(bits.bits(step)?, step);
      count -= step;
    }
    Ok(())
  }
}

/// The array a unit is kept in, by its header's `nal_unit_type`; `None` for
/// a unit the record leaves out, one of no header among them.
fn array(unit: &[u8]) -> Option<usize> {
  let kind = unit.get(1)? >> 3;
  ARRAYS.iter().position(|&(kept, _)| kept == kind)
}

/// VVC's `VvcDecoderConfigurationRecord` (ISO/IEC 14496-15, 11.2.4.2), of
/// an Annex B configuration: what `vvcC` holds after its version and flags,
/// and Matroska's CodecPrivate and FLV's sequence header for VVC.
///
/// As `ff_isom_write_vvcc` writes it (`libavformat/vvc.c` 879–936,
/// `vvcc_write` 569–808, in FFmpeg 9.0.2):
///
/// - **the units kept**: every operating point information, VPS, SPS, PPS,
///   prefix SEI and suffix SEI unit (types 12, 14, 15, 16, 23, 24), an
///   array a kind in that order, each array's units in the configuration's
///   order;
/// - **the profile, tier and level**, written where a VPS or an SPS holds
///   one: of every one in turn — the tier and the profile the highest; the
///   level the highest of the highest tier; the frame-only and multilayer
///   flags those every one sets; the general constraint information, the
///   sub-layers' levels and the sub-profiles the last one's
///   (`vvcc_update_ptl`, 84–176) — but a VPS's that writes no profile and
///   tier, below;
/// - **the sub-layers**: the most any VPS or SPS declares; **the chroma
///   format and the bit depth**: the last SPS's; **the picture's size**:
///   the largest any SPS declares;
/// - the output layer set 0, a constant frame rate of 1, an average frame
///   rate of 0, and a length size of four bytes.
///
/// `complete` is the parameter sets' arrays' `array_completeness`, which
/// FFmpeg declares of MP4's `vvc1` and of FLV's record, and not of MP4's
/// `vvi1` nor Matroska's (`movenc.c` 1716–1721; `flvenc.c` 891;
/// `matroskaenc.c` 1179). The record must hold an SPS and a PPS either way.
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
/// FFmpeg's; where several profiles, tiers and levels are folded, it is the
/// last one's, as FFmpeg's (`vvcc_update_ptl`, 133–141).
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
/// # The standard's reading, where it is not FFmpeg's
///
/// Where FFmpeg's writer reads a parameter set otherwise than H.266 writes
/// it, the record holds what the stream says ([the module](super)'s
/// table): a VPS of one layer or one sub-layer, whose
/// `vps_default_ptl_dpb_hrd_max_tid_flag` is inferred 1; an SPS of more
/// than one subpicture, whose positions FFmpeg counts in 31 bits each and
/// so reads its bit depth out of place (`vvc.c` 381–388); and a VPS's
/// profile, tier and level that writes no profile and tier
/// (`vps_pt_present_flag` 0), whose profile, tier and general constraint
/// information are the one before it's (7.4.3.3), and its sub-profiles,
/// written with them alone (7.3.3.1): the record keeps that one's,
/// folded just before it, where FFmpeg's writer folds the structure as of
/// no constraint information — a byte of zeros — and of sub-profiles of 0
/// (`vvc.c` 133–140, 168–174). Only a VPS of more than one profile, tier
/// and level reaches the last.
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
  /// `num_bytes_constraint_info`: one, where no general constraint
  /// information is written, to [`CONSTRAINT_BYTES_MOST`].
  constraint_bytes: usize,
  /// Its bytes, the first's top two bits — the frame-only and multilayer
  /// flags, folded apart — left 0.
  constraints: [u8; CONSTRAINT_BYTES_MOST],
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
}

impl<'a> Vvcc<'a> {
  /// The record of the Annex B configuration `config`, its parameter sets'
  /// arrays declared `complete` or not; or what refuses it. Nothing is
  /// allocated.
  ///
  /// Refused: a configuration that does not open on a start code
  /// ([`RecordError::NotAnnexB`]); one of no SPS or no PPS
  /// ([`RecordError::Missing`]); a kept unit of more than 65 535 bytes
  /// ([`RecordError::UnitTooLong`]); more than one operating point
  /// information unit, 16 VPSs, 16 SPSs, 64 PPSs or 65 535 SEI units of a
  /// kind ([`RecordError::TooMany`]); a VPS or an SPS that ends before the
  /// record's fields ([`RecordError::Truncated`]) or holds a value the
  /// standard does not allow on the way to them ([`RecordError::Invalid`]);
  /// and, of a record that writes a profile, tier and level — the picture's
  /// size and the bit depth are written with it, and not without — a
  /// picture past 65 535 samples in any SPS, or a bit depth of sixteen in
  /// the last, which the record's fields do not hold
  /// ([`RecordError::Unrepresentable`]).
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
      constraint_bytes: 0,
      constraints: [0; CONSTRAINT_BYTES_MOST],
      sub_layer_levels: [None; SUB_LAYERS_MOST as usize],
      sub_profile_count: 0,
      sub_profiles: [0; u8::MAX as usize],
      width: 0,
      height: 0,
      groups: [Group::default(); ARRAYS.len()],
    };
    for unit in annexb::units(config) {
      let Some(index) = array(unit) else {
        continue;
      };
      let kind = ARRAYS[index].1;
      record.groups[index].add(unit, kind, UNITS_MOST[index])?;
      // Past the header's two bytes, which `array` found there.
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
    Ok(record)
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

  /// A VPS, to its profiles, tiers and levels (H.266, 7.3.2.3).
  fn vps(&mut self, bits: &mut Bits<'_>) -> Result<(), Stop> {
    bits.skip(4)?; // vps_video_parameter_set_id
    let layers = bits.bits(6)?; // vps_max_layers_minus1
    let sub_layers = self.sub_layers(bits)?;
    // vps_default_ptl_dpb_hrd_max_tid_flag and
    // vps_all_independent_layers_flag: each 1 where it is not written.
    let default_max_tid = !(layers > 0 && sub_layers > 0) || bits.flag()?;
    let all_independent = layers == 0 || bits.flag()?;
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
    let mut count = 0; // vps_num_ptls_minus1
    if layers > 0 {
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
      count = bits.bits(8)?;
    }
    // Of each profile, tier and level: whether it writes its profile and
    // tier, and the highest sub-layer it writes a level of.
    let mut written = [(false, 0_u32); 256];
    for (index, written) in written.iter_mut().enumerate().take(count as usize + 1) {
      // vps_pt_present_flag: the first's is 1.
      let profile = index == 0 || bits.flag()?;
      // vps_ptl_max_tid: the VPS's sub-layers where the default stands.
      let max_tid = if default_max_tid {
        sub_layers
      } else {
        match bits.bits(3)? {
          max_tid @ 0..=SUB_LAYERS_MOST => max_tid,
          _ => return Err(Stop::Invalid(Field::SubLayers)),
        }
      };
      *written = (profile, max_tid);
    }
    bits.align(); // vps_ptl_alignment_zero_bit
    for &(profile, max_tid) in written.iter().take(count as usize + 1) {
      self.profile_tier_level(bits, profile, max_tid)?;
    }
    self.profile_tier_level = true;
    Ok(())
  }

  /// `profile_tier_level(profile, max_tid)` (H.266, 7.3.3.1), folded into
  /// the record's as `vvcc_update_ptl` folds it (`vvc.c` 84–176) — but a
  /// VPS's whose profile and tier are not written (`vps_pt_present_flag`
  /// 0), whose profile, tier and general constraint information are the
  /// one before it's (7.4.3.3), its sub-profiles too, written with them
  /// alone: the record holds that one's, folded just before it, and keeps
  /// them, where FFmpeg folds the structure as of no constraint
  /// information and of sub-profiles of 0 (`vvc.c` 133–140, 168–174) — a
  /// row of [the module](super)'s table.
  fn profile_tier_level(
    &mut self,
    bits: &mut Bits<'_>,
    profile_present: bool,
    max_tid: u32,
  ) -> Result<(), Stop> {
    // general_profile_idc and general_tier_flag: the one before it's where
    // the profile and tier are not written, which the record has folded,
    // and so 0 here, which leaves its highest as it is.
    let (profile, tier) = if profile_present {
      (bits.bits(7)? as u8, bits.bits(1)? as u8)
    } else {
      (0, 0)
    };
    let level = bits.bits(8)? as u8; // general_level_idc
    let frame_only = bits.flag()?; // ptl_frame_only_constraint_flag
    let multilayer = bits.flag()?; // ptl_multilayer_enabled_flag
    let mut constraints = None;
    if profile_present {
      // general_constraints_info() (7.3.3.2): gci_present_flag, and where
      // it is 1 the 71 constraint bits, gci_num_additional_bits and that
      // many bits more — copied as they are, after the two flags' places.
      if bits.flag()? {
        let mut field = Constraints::new();
        field.put(1, 1);
        field.copy(bits, CONSTRAINT_BITS)?;
        let additional = bits.bits(8)?;
        field.put(additional, 8);
        field.copy(bits, additional)?;
        constraints = Some(field);
      }
      bits.align(); // gci_alignment_zero_bit
    }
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
    // The last one's constraint information, to its last byte's end: a
    // byte of zeros where it writes none; the one before it's, held, where
    // its profile and tier are not written.
    if profile_present {
      (self.constraint_bytes, self.constraints) = match constraints {
        Some(field) => (field.at.div_ceil(8), field.bytes),
        None => (1, [0; CONSTRAINT_BYTES_MOST]),
      };
    }
    // The last one's sub-layer levels, of the sub-layers the record has
    // counted so far; those above them written by none.
    let counted = usize::from(self.sub_layers).saturating_sub(1);
    self.sub_layer_levels = [None; SUB_LAYERS_MOST as usize];
    self.sub_layer_levels[..counted].copy_from_slice(&levels[..counted]);

    // ptl_num_sub_profiles and general_sub_profile_idc: the most any wrote,
    // and the last one's values — zeros past those it wrote; the one
    // before it's, held, where its profile and tier are not written.
    if !profile_present {
      return Ok(());
    }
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
      self.profile_tier_level(bits, true, sub_layers)?;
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
        + self.constraint_bytes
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
    // of each array its type, its count — the operating point
    // information's has none — and its units.
    1 + profile_tier_level
      + 1
      + self
        .arrays()
        .map(|(index, group)| 1 + if index == OPI { 0 } else { 2 } + group.bytes)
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
    // sub-profiles, 1 083 bytes; the arrays' count; and of each of six
    // arrays its type, and its count but the operating point
    // information's: 1 101 bytes.
    let frame = |record: &Self| Frame::<1101>::of(|frame| record.put(frame));
    frame(self).as_bytes() == frame(other).as_bytes() && self.kept().eq(other.kept())
  }

  /// The units the record holds, in its order: an array's after the one
  /// before it.
  fn kept(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
    (0..ARRAYS.len()).flat_map(move |index| {
      annexb::units(self.config).filter(move |unit| array(unit) == Some(index))
    })
  }

  /// The record, into `put`.
  fn put(&self, put: &mut impl Sink) {
    // reserved, LengthSizeMinusOne 3, ptl_present_flag.
    put.u8(0xF8 | 3 << 1 | u8::from(self.profile_tier_level));
    if self.profile_tier_level {
      // ols_idx 0, num_sublayers, constant_frame_rate 1, chroma_format_idc.
      put.be16(u16::from(self.sub_layers) << 4 | 1 << 2 | u16::from(self.chroma));
      put.u8(self.bit_depth << 5 | 0x1F);
      put.u8(self.constraint_bytes as u8);
      put.u8(self.profile << 1 | self.tier);
      put.u8(self.level);
      // The frame-only and multilayer flags, then the constraint
      // information in the six bits after them and the bytes after that.
      let flags = u8::from(self.frame_only) << 7 | u8::from(self.multilayer) << 6;
      put.u8(flags | self.constraints[0]);
      put.bytes(&self.constraints[1..self.constraint_bytes]);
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
      let complete = self.complete && matches!(index, VPS | SPS | PPS);
      put.u8(u8::from(complete) << 7 | ARRAYS[index].0);
      if index != OPI {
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
