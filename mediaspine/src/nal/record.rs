//! The decoder configuration records of ISO/IEC 14496-15 — `avcC`, `hvcC`
//! and `vvcC` — built from the parameter sets of an Annex B configuration.
//!
//! A container that frames NAL units by length holds a track's parameter
//! sets in a record: H.264's `AVCDecoderConfigurationRecord` (14496-15,
//! 5.3.3.1), HEVC's `HEVCDecoderConfigurationRecord` (8.3.3.1) and VVC's
//! `VvcDecoderConfigurationRecord` (11.2.4.2). MP4's sample entries hold
//! one, and so do Matroska's CodecPrivate and FLV's sequence header. An
//! encoder hands the same parameter sets as an Annex B stream — each behind
//! a start code — and [`Avcc`], [`Hvcc`] and [`Vvcc`] make the record of it.
//!
//! A record another writer made is read back by [`read`]: its units, and the
//! size of the lengths its packets hold theirs behind.
//!
//! # Pure functions over bytes
//!
//! Nothing here performs I/O, allocates, or knows of any library. A record
//! is made in two passes over the configuration it borrows:
//!
//! 1. `of` reads the configuration — its units, and the fields of the
//!    parameter sets the record is made of — and answers the record's
//!    layout, or the name of what refuses it ([`RecordError`]);
//! 2. `len` is the record's exact size, so the caller allocates once, and
//!    `write` writes the record into those bytes in place.
//!
//! # The record FFmpeg writes
//!
//! Each record is, byte for byte, the one libavformat's writer makes of the
//! same configuration (`ff_isom_write_avcc`, `libavformat/avc.c` 32–143;
//! `ff_isom_write_hvcc`, `hevc.c` 1293–1406; `ff_isom_write_vvcc`, `vvc.c`
//! 879–936, in FFmpeg 9.0.2) — the units it keeps and their order, and
//! every rule by which it folds several parameter sets into one field —
//! wherever that writer reads the parameter sets as the standards write
//! them. A file made of these records is then the file FFmpeg's own muxers
//! would have made, and the laws hold each record to FFmpeg's on real
//! encoders' output.
//!
//! **Read by the standard.** The parameter sets are read as Rec. ITU-T
//! H.264, H.265 and H.266 write them. Where FFmpeg's writer reads a field
//! otherwise than the standard writes it, it writes a value the stream does
//! not hold; the record here holds the stream's:
//!
//! | codec | the stream | FFmpeg's writer | here |
//! |---|---|---|---|
//! | H.264 | an SPS of profile 135, which writes `chroma_format_idc` and the bit depths (7.3.2.1.1) | leaves 135 out of the profiles that write them (`avc.c` 226–230), and writes the record as 4:2:0 at 8 bits | the SPS's chroma format and bit depths; an SPS that ends before them refused ([`RecordError::Truncated`]) |
//! | HEVC | an SPS whose VUI holds HRD parameters of `fixed_pic_rate_general_flag` 1 (E.2.2) | reads `low_delay_hrd_flag` where the standard infers `fixed_pic_rate_within_cvs_flag` 1 and writes `elemental_duration_in_tc_minus1`: every field after it read out of place, `min_spatial_segmentation_idc` among them (`hevc.c` 269–279) | the standard's reading |
//! | HEVC | an SPS of 32 long-term reference pictures, the most the standard allows (7.4.3.2.1) | refuses the configuration (`hevc.c` 749–751) | taken |
//! | HEVC | an SPS whose VUI declares `min_spatial_segmentation_idc` 4096, past the 0 to 4095 the standard allows (E.3.1) and the record's 12 bits | takes 4096 for within the field (`MAX_SPATIAL_SEGMENTATION`, `hevc.c` 32, 979–980), writes its low 12 bits — 0, no segmentation — and keeps the PPS's `parallelismType`, which it writes only of a segmentation (983–988) | no segmentation and no parallelism type, as of any value past the field — and said so ([`Hvcc::segmentation_dropped`]), the caller reporting it |
//! | VVC | a VPS of one layer, or of one sub-layer, whose `vps_default_ptl_dpb_hrd_max_tid_flag` is therefore not written and inferred 1 (7.4.3.3) | takes it for 0 and reads three bits for each `vps_ptl_max_tid` (`vvc.c` 260–263, 313–316) | the standard's reading |
//! | VVC | an SPS of more than one subpicture (`sps_num_subpics_minus1` 1 or more) of a picture wider or taller than a coding tree block, whose positions are coded in Ceil(Log2) of the picture's columns and rows of blocks (7.3.2.4, 7.4.3.4) | counts them of `AV_CEIL_RSHIFT` of the `unsigned` width and height, whose negation shifts as unsigned: 31 bits a position (`vvc.c` 332–333, 381–388), so that it reads the bit depth out of place and writes another — cut to the record's 3 bits where it is past them (`vvc.c` 711) — where FFmpeg's own CBS, of a `uint16_t`, reads it in place (`cbs_h266_syntax_template.c` 1129–1132) | the standard's reading |
//! | VVC | a configuration holding a decoding capability information unit or a prefix APS (types 13, 17), whose arrays 14496-15 allows `vvcC` (11.2.4.2.3); or a suffix SEI unit (24), which it allows none | drops the first two, and keeps the third in an array (`vvc.c` 914–916) | keeps the first two, the DCI's array of no count and complete where the record is; refuses the third ([`RecordError::UnitType`]) |
//! | VVC | parameter sets of more than one profile, tier and level, of different general constraint information | writes the last one's (`vvc.c` 133–141), so that the record turns on the parameter sets' order | each constraint bit every one sets, one that writes none counted as setting none, as 14496-15 folds it (11.2.4.2.3) |
//! | VVC | any | writes `constant_frame_rate` 1, a constant frame rate (`vvc.c` 575) | 0, which a configuration alone cannot say otherwise of, as `hvcC` is written by both |
//! | VVC | a profile, tier and level that writes a sub-layer's level (`ptl_sublayer_level_present_flag` 1, 7.3.3.1) | writes the record's level flags at the low bits of their byte, the lowest sub-layer's at bit 0 (`vvc.c` 740–748), where 14496-15's `VvcPTLRecord` and FFmpeg's own readers (`cbs_h266.c` 287–295, `bsf/vvc_mp4toannexb.c` 103–109) read them from the high bit down: a reader reads other sub-layers' flags than were set and, where those count other levels than were written, the arrays out of place, and finds no parameter set | 14496-15's layout |
//! | VVC | a profile, tier and level that writes its general constraint information (`gci_present_flag` 1, 7.3.3.2) | writes nine bytes of it: the frame-only and multilayer flags, the first 64 constraint bits and the low six of the seven after them (`vvc.c` 194–202, 717–738) — no `gci_present_flag`, no 65th constraint bit, no `gci_num_additional_bits` and none of the bits it counts — where 14496-15's `VvcPTLRecord` holds `general_constraints_info()` whole: a reader of that field reads each constraint bit a place off, and the 65th and every additional bit not at all | 14496-15's layout, `num_bytes_constraint_info` bytes: eleven where no additional bit is counted, to 43 |
//!
//! **Written as FFmpeg writes, but where 14496-15 says otherwise.** How
//! the fields are laid out, and how several parameter sets fold into one,
//! is FFmpeg's throughout but for the last five rows above, where
//! 14496-15 says otherwise and the record is written as it says, on
//! purpose: `vvcC`'s arrays are the kinds it allows; its general
//! constraint information folds as the bits every profile, tier and level
//! sets; its `constant_frame_rate` is 0; and its sub-layers' level flags
//! and its general constraint information are laid out as it lays them
//! out. [`Vvcc`] names each. The flags are a byte either way; the
//! constraint information is `num_bytes_constraint_info` bytes, where
//! FFmpeg's is nine. FFmpeg's readers and GPAC's skip it by its count and
//! read what follows it in place. A `vvcC` is therefore never FFmpeg's
//! byte for byte, its `constant_frame_rate` 0; `avcC` and `hvcC` are, but
//! for the rows above.
//!
//! **Refused by name.** A configuration FFmpeg's writer makes a broken
//! record of is refused here, by the name of what breaks it: a kept unit
//! whose NAL unit header the standard does not allow — a
//! `forbidden_zero_bit` of 1, a reserved layer id, a temporal id of 0 or,
//! of a VPS or an SPS, past the lowest, H.264's `nal_ref_idc` of 0 for a
//! parameter set ([`RecordError::Invalid`]); a parameter set that ends
//! before the fields the record is made of, or holds a value the standard
//! does not allow where the syntax after it depends on it
//! ([`RecordError::Truncated`], [`RecordError::Invalid`]); VVC's unit of a
//! type no array holds and of a decoding process
//! ([`RecordError::UnitType`]), and VPS of more than one layer
//! ([`RecordError::Multilayer`]); a unit longer
//! than the record's 16-bit length counts, which FFmpeg cuts
//! ([`RecordError::UnitTooLong`]); more units of a kind than the record's
//! count holds ([`RecordError::TooMany`]); a bit depth or a picture size
//! past the record's field ([`RecordError::Unrepresentable`]). FFmpeg reads
//! a truncated parameter set as zeros past its end and writes what that
//! gives; nothing here reads past a unit.
//!
//! **A record a decoder can read.** Every parameter set a record holds is
//! read to its own identifier and to that of the set it names — a PPS's SPS,
//! HEVC's SPS's VPS, VVC's where it names one — and every VVC APS to its own
//! ([`RecordError::Unidentified`]). The set named must be in the record
//! ([`RecordError::Unresolved`]): a PPS whose SPS is not there leaves every
//! picture that reads it undecoded. And two of one identifier must be one,
//! byte for byte ([`RecordError::Conflicting`]): a decoder keeps the last it
//! reads, so that the pictures of the other are decoded by it, unsaid. A
//! unit repeated whole is written as often as the configuration holds it.
//!
//! **Nothing deeper is checked.** Past its identifiers each parameter set is
//! read only as far as the record's fields lie — H.264's first SPS to its
//! bit depths, HEVC's to its VUI's bitstream restriction, VVC's to its bit
//! depth, an H.264 PPS and a VVC PPS no further — so a unit whose later
//! syntax is malformed makes a record all the same, and it is the decoder
//! that refuses it.

use core::fmt;

mod avcc;
mod bits;
mod given;
mod hvcc;
mod identified;
mod refs;
mod vvcc;

// The laws build their configurations in a `Vec`, so they need an allocator.
#[cfg(all(test, any(feature = "std", feature = "alloc")))]
mod tests;

pub use avcc::Avcc;
pub use given::read;
pub use hvcc::Hvcc;
pub(crate) use hvcc::{SeiKinds, sei_kinds};
pub use refs::{SetRef, Unreadable};
pub use vvcc::Vvcc;

/// The most bytes a unit may hold in a record: its length is written in 16
/// bits.
pub const UNIT_BYTES_MAX: usize = u16::MAX as usize;

/// A kind of NAL unit a record keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UnitKind {
  /// A video parameter set: HEVC's and VVC's.
  Vps,
  /// A sequence parameter set.
  Sps,
  /// A picture parameter set.
  Pps,
  /// H.264's sequence parameter set extension.
  SpsExtension,
  /// A prefix SEI unit: HEVC's and VVC's.
  PrefixSei,
  /// A suffix SEI unit: HEVC's and VVC's.
  SuffixSei,
  /// VVC's operating point information.
  Opi,
  /// VVC's decoding capability information.
  Dci,
  /// VVC's prefix adaptation parameter set.
  PrefixAps,
}

impl fmt::Display for UnitKind {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      Self::Vps => "video parameter set",
      Self::Sps => "sequence parameter set",
      Self::Pps => "picture parameter set",
      Self::SpsExtension => "sequence parameter set extension",
      Self::PrefixSei => "prefix SEI unit",
      Self::SuffixSei => "suffix SEI unit",
      Self::Opi => "operating point information unit",
      Self::Dci => "decoding capability information unit",
      Self::PrefixAps => "prefix adaptation parameter set",
    })
  }
}

/// A field of a parameter set that a record is made of, or that the syntax
/// on the way to one depends on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Field {
  /// An Exp-Golomb code of more than 31 leading zero bits: no value of 32
  /// bits (H.264 9.1; H.265 9.2; H.266 9.2).
  ExpGolomb,
  /// `chroma_format_idc`: at most 3.
  ChromaFormat,
  /// A bit depth less 8: H.264's at most 6, the records' three bits at
  /// most 7.
  BitDepth,
  /// The most sub-layers less one — `vps_max_sub_layers_minus1`,
  /// `sps_max_sub_layers_minus1`, VVC's `vps_max_sublayers_minus1`,
  /// `sps_max_sublayers_minus1` and `vps_ptl_max_tid`: at most 6.
  SubLayers,
  /// HEVC's `log2_max_pic_order_cnt_lsb_minus4`: at most 12.
  PicOrderCntLsb,
  /// HEVC's `num_short_term_ref_pic_sets`: at most 64.
  ShortTermRefPicSets,
  /// HEVC's `num_long_term_ref_pics_sps`: at most 32.
  LongTermRefPics,
  /// HEVC's `cpb_cnt_minus1`: at most 31.
  CpbCount,
  /// VVC's `sps_num_subpics_minus1`: at most 999, a subpicture a slice of
  /// the most an access unit holds (H.266, Table A.1).
  Subpictures,
  /// VVC's `sps_pic_width_max_in_luma_samples`: the record's 16 bits.
  PictureWidth,
  /// VVC's `sps_pic_height_max_in_luma_samples`: the record's 16 bits.
  PictureHeight,
  /// A NAL unit header's `forbidden_zero_bit`: 0 (H.264, 7.4.1; H.265,
  /// 7.4.2.2; H.266, 7.4.2.2). FFmpeg's parser drops a unit of 1
  /// (`h2645_parse.c` 406–407, 431–432, 452–453).
  ForbiddenZeroBit,
  /// H.266's `nuh_reserved_zero_bit`: 0, a decoder ignoring a unit of 1
  /// (H.266, 7.4.2.2).
  ReservedZeroBit,
  /// `nuh_layer_id`: H.265's at most 62, H.266's at most 55, the values
  /// above reserved (H.265, 7.4.2.2; H.266, 7.4.2.2), which FFmpeg's CBS
  /// refuses and its parser drops (`cbs_h265_syntax_template.c` 44,
  /// `cbs_h266_syntax_template.c` 39; `h2645_parse.c` 650–651).
  LayerId,
  /// `nuh_temporal_id_plus1`: not 0, which FFmpeg's parser drops
  /// (`h2645_parse.c` 413–415, 437–439); and of a VPS and an SPS — and
  /// VVC's DCI and OPI — a TemporalId of 0 (H.265, 7.4.2.2; H.266,
  /// 7.4.2.2).
  TemporalId,
  /// H.264's `nal_ref_idc`: not 0 for an SPS, a PPS and an SPS extension
  /// (H.264, 7.4.1).
  NalRefIdc,
  /// VVC's `vps_ptl_max_tid`: at most the VPS's
  /// `vps_max_sublayers_minus1` (H.266, 7.4.3.3), which FFmpeg's CBS
  /// refuses past (`cbs_h266_syntax_template.c` 801).
  PtlMaxTid,
}

impl fmt::Display for Field {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      Self::ExpGolomb => "Exp-Golomb code",
      Self::ChromaFormat => "chroma format",
      Self::BitDepth => "bit depth",
      Self::SubLayers => "count of sub-layers",
      Self::PicOrderCntLsb => "picture order count's bits",
      Self::ShortTermRefPicSets => "count of short-term reference picture sets",
      Self::LongTermRefPics => "count of long-term reference pictures",
      Self::CpbCount => "count of coded picture buffers",
      Self::Subpictures => "count of subpictures",
      Self::PictureWidth => "picture width",
      Self::PictureHeight => "picture height",
      Self::ForbiddenZeroBit => "forbidden zero bit",
      Self::ReservedZeroBit => "reserved zero bit",
      Self::LayerId => "layer id",
      Self::TemporalId => "temporal id",
      Self::NalRefIdc => "reference indication",
      Self::PtlMaxTid => "profile, tier and level's highest sub-layer",
    })
  }
}

/// Why a configuration makes no record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[non_exhaustive]
pub enum RecordError {
  /// The configuration does not open on a start code: it is no Annex B
  /// stream — a record already, perhaps.
  #[error("the configuration does not open on a start code")]
  NotAnnexB,
  /// The configuration holds no unit of a kind the record cannot be made
  /// without.
  #[error("the configuration holds no {0}")]
  Missing(UnitKind),
  /// The configuration holds more units of a kind than the record's count
  /// of them holds, or than the standard allows a stream.
  #[error("the configuration holds more than {most} of its {kind}s")]
  TooMany {
    /// The kind of unit.
    kind: UnitKind,
    /// The most of them a record holds.
    most: usize,
  },
  /// A unit holds more bytes than the record's 16-bit length counts
  /// ([`UNIT_BYTES_MAX`]).
  #[error("a {kind} of {len} bytes is longer than a record's 16-bit length counts")]
  UnitTooLong {
    /// The kind of unit.
    kind: UnitKind,
    /// The unit's bytes.
    len: usize,
  },
  /// A unit ends before the fields the record is made of.
  #[error("a {0} ends before the fields its record is made of")]
  Truncated(UnitKind),
  /// A unit holds a value the standard does not allow, where the record or
  /// the syntax after it depends on it.
  #[error("a {kind} holds a {field} the standard does not allow")]
  Invalid {
    /// The kind of unit.
    kind: UnitKind,
    /// The field.
    field: Field,
  },
  /// A unit holds a value the standard allows and the field the record
  /// writes it in does not hold: a bit depth of sixteen in `hvcC`'s and
  /// `vvcC`'s three bits, a picture past `vvcC`'s 65 535 samples.
  #[error("a {kind} holds a {field} past what the record's field holds")]
  Unrepresentable {
    /// The kind of unit.
    kind: UnitKind,
    /// The field.
    field: Field,
  },
  /// An HEVC unit of a layer above the base: `hvcC` holds the base layer's
  /// alone, and the layers above it go to `lhvC`, which this module does
  /// not make.
  #[error("a {0} of a layer above the base, which this record does not hold")]
  UpperLayer(UnitKind),
  /// A NAL unit of a type the record holds no array of and that is no
  /// unit a decoder may go without: a VCL unit, a picture header, a suffix
  /// SEI or APS unit, or a type the standard reserves — refused, not left
  /// out unsaid. VVC's alone: the units of no decoding process — an access
  /// unit delimiter, an end of sequence or of bitstream, filler data — are
  /// left out, and said so ([`Vvcc::dropped_units`]).
  #[error("the configuration holds a NAL unit of type {0}, which the record holds no array of")]
  UnitType(u8),
  /// A parameter set or an APS that ends, or breaks its syntax, before its
  /// own identifier or the one of the set it names: no decoder finds it.
  #[error("a {0} ends or breaks its syntax before the identifiers it is found by")]
  Unidentified(UnitKind),
  /// Two parameter sets of one kind and identifier, or two APSs of one type
  /// and identifier, that are not one, byte for byte: a decoder keeps the
  /// last, and the pictures that read the other are not told.
  #[error("the configuration holds two {kind}s of the identifier {id} and different content")]
  Conflicting {
    /// The kind of unit.
    kind: UnitKind,
    /// Its identifier: an APS's `aps_adaptation_parameter_set_id`.
    id: u8,
  },
  /// A parameter set that names one the configuration does not hold: what
  /// reads it is not decoded.
  #[error("the {set} names the {names}, which the configuration does not hold")]
  Unresolved {
    /// The set.
    set: SetRef,
    /// The one it names.
    names: SetRef,
  },
  /// A NAL unit that ends inside its two-byte header: VVC's alone, whose
  /// type is its second byte's.
  #[error("a NAL unit ends inside its header")]
  Headerless,
  /// VVC: a VPS of more than one layer, whose output layer sets — the
  /// record's `ols_idx`, its operating point's chroma format, bit depth,
  /// picture size and sub-layers — this record does not derive (14496-15,
  /// 11.2.4.2.3).
  #[error("a {0} of more than one layer, whose output layer sets this record does not derive")]
  Multilayer(UnitKind),
}

/// The buffer a record was to be written into holds fewer bytes than the
/// record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
#[error("the buffer holds {have} bytes and the record takes {need}")]
pub struct ShortBuffer {
  need: usize,
  have: usize,
}

impl ShortBuffer {
  /// The bytes the record takes: its `len`.
  #[cfg_attr(not(tarpaulin), inline(always))]
  pub const fn need(&self) -> usize {
    self.need
  }

  /// The bytes the buffer holds.
  #[cfg_attr(not(tarpaulin), inline(always))]
  pub const fn have(&self) -> usize {
    self.have
  }
}

/// What stops the reading of a unit's syntax, before the unit it stopped in
/// is named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
  /// The unit's bits ran out.
  Truncated,
  /// A value the standard does not allow.
  Invalid(Field),
  /// VVC: a VPS of more than one layer ([`RecordError::Multilayer`]).
  Multilayer,
}

impl Stop {
  /// The refusal, of a unit of `kind`.
  const fn of(self, kind: UnitKind) -> RecordError {
    match self {
      Self::Truncated => RecordError::Truncated(kind),
      Self::Invalid(field) => RecordError::Invalid { kind, field },
      Self::Multilayer => RecordError::Multilayer(kind),
    }
  }
}

/// A record's units of one kind: how many, and the bytes they take in the
/// record, each behind its 16-bit length.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Group {
  count: usize,
  bytes: usize,
}

impl Group {
  /// Counts `unit` in, of `kind`: refused where it is longer than a 16-bit
  /// length counts, or one more than `most`.
  fn add(&mut self, unit: &[u8], kind: UnitKind, most: usize) -> Result<(), RecordError> {
    if unit.len() > UNIT_BYTES_MAX {
      return Err(RecordError::UnitTooLong {
        kind,
        len: unit.len(),
      });
    }
    if self.count >= most {
      return Err(RecordError::TooMany { kind, most });
    }
    self.count += 1;
    // At most 65 535 units of 65 537 bytes: within 32 bits.
    self.bytes += 2 + unit.len();
    Ok(())
  }
}

/// Where a record's bytes go, in their order: the buffer [`Put`] fills, or
/// the caller's own sink ([`Fed`]).
trait Sink {
  fn bytes(&mut self, bytes: &[u8]);

  fn u8(&mut self, value: u8) {
    self.bytes(&[value]);
  }

  fn be16(&mut self, value: u16) {
    self.bytes(&value.to_be_bytes());
  }

  fn be32(&mut self, value: u32) {
    self.bytes(&value.to_be_bytes());
  }

  /// A unit behind its 16-bit length. Every unit a record keeps was
  /// counted into a [`Group`], which refused one longer.
  fn unit(&mut self, unit: &[u8]) {
    self.be16(unit.len() as u16);
    self.bytes(unit);
  }
}

/// The bytes a record is written into, taken from their front.
struct Put<'a> {
  rest: &'a mut [u8],
}

impl<'a> Put<'a> {
  /// The first `len` bytes of `out`, or the refusal of a shorter buffer.
  fn new(out: &'a mut [u8], len: usize) -> Result<Self, ShortBuffer> {
    let have = out.len();
    match out.get_mut(..len) {
      Some(rest) => Ok(Self { rest }),
      None => Err(ShortBuffer { need: len, have }),
    }
  }

  /// Whether every byte was taken.
  fn is_full(&self) -> bool {
    self.rest.is_empty()
  }
}

impl Sink for Put<'_> {
  /// The next bytes, taken.
  ///
  /// A record's `write` takes exactly the bytes its `len` counted, so the
  /// bytes are there: the laws hold every record written to fill its `len`
  /// to the byte.
  fn bytes(&mut self, bytes: &[u8]) {
    let (taken, rest) = core::mem::take(&mut self.rest).split_at_mut(bytes.len());
    self.rest = rest;
    taken.copy_from_slice(bytes);
  }
}

/// A sink of the caller's: each run of a record's bytes handed to it, in
/// order.
struct Fed<F>(F);

impl<F: FnMut(&[u8])> Sink for Fed<F> {
  fn bytes(&mut self, bytes: &[u8]) {
    (self.0)(bytes);
  }
}

/// A record's bytes that are none of its units': its fields, each array's
/// type and count, gathered in their order. With the units they stand
/// around ([`Sink::unit`]), in their order too, they are the record — so
/// two records of one frame and the same units are one, byte for byte.
struct Frame<const N: usize> {
  bytes: [u8; N],
  len: usize,
}

impl<const N: usize> Frame<N> {
  /// The frame of the record `put` writes. `N` is the most a record of its
  /// kind frames.
  fn of(put: impl FnOnce(&mut Self)) -> Self {
    let mut frame = Self {
      bytes: [0; N],
      len: 0,
    };
    put(&mut frame);
    frame
  }

  fn as_bytes(&self) -> &[u8] {
    &self.bytes[..self.len]
  }
}

impl<const N: usize> Sink for Frame<N> {
  fn bytes(&mut self, bytes: &[u8]) {
    self.bytes[self.len..self.len + bytes.len()].copy_from_slice(bytes);
    self.len += bytes.len();
  }

  /// A unit's length is its own, and no part of the frame.
  fn unit(&mut self, _: &[u8]) {}
}
