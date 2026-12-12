//! The configuration records and the length-prefixed packets this muxer
//! makes itself (findit-studio/mediaio#94): the thin layer between the
//! muxer and [`mediaspine::nal`](mediaencode::mediaspine::nal), whose
//! parsers and builders are pure functions over bytes that know nothing of
//! FFmpeg.
//!
//! MP4, Matroska and FLV hold H.264, HEVC and VVC as a configuration
//! record — `avcC`, `hvcC`, `vvcC` — and units behind their lengths. Handed
//! an Annex B configuration, libavformat converts both itself: the record
//! by its writers (`ff_isom_write_avcc`, `ff_isom_write_hvcc`,
//! `ff_isom_write_vvcc`), each packet by its rewriters (`ff_nal_parse_units`
//! and its buffered forms, `ff_hevc_annexb2mp4`, `ff_nal_units_create_list`)
//! — through dynamic buffers whose failures it does not answer (rows A4,
//! A22, A26 and A27 of the census, see [the module](super)). This muxer
//! makes both of the same bytes instead, and hands libavformat the form it
//! converts nothing of:
//!
//! - **at open**, the record of a track's Annex B configuration
//!   ([`Form::record`]), its size counted first, written once into the
//!   stream's extradata in place (`Output::write_stream_extradata`);
//! - **at each packet**, its units behind their lengths ([`rewritten_len`],
//!   [`write_prefixed`]): the size counted while the packet is judged,
//!   with nothing allocated, then the one packet libavformat is handed
//!   allocated at that size and written in place;
//! - **at a packet's new extradata**, its record in the entry's place, so
//!   that no Annex B configuration reaches a writer of libavformat's.
//!
//! What is written is what FFmpeg's own conversion writes, byte for byte —
//! held by the laws against FFmpeg's writers over real encoders' output —
//! so that every rule of the muxer's reads the configuration as its caller
//! stated it, and the file as it always was. The one exception is the
//! pure layer's: a record's fields read as the standard writes them where
//! FFmpeg's writer reads them otherwise (`mediaspine::nal::record`), the
//! record as long either way.

use mediaencode::mediaspine::nal::{
  annexb,
  record::{Avcc, Hvcc, RecordError, SetRef, UnitKind, Unreadable, Vvcc},
};

/// The record a track's configuration is made into, with what its writer
/// reads beside the configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
  /// H.264's `avcC`.
  Avcc,
  /// HEVC's `hvcC`, its parameter sets' arrays declared complete or not:
  /// complete under MP4's `hvc1` alone (`movenc.c` 1645–1650;
  /// `matroskaenc.c` 1176; `flvenc.c` 889).
  Hvcc { complete: bool },
  /// VVC's `vvcC`, its DCI, VPS, SPS and PPS arrays declared complete or
  /// not: complete under MP4's `vvc1` alone, whose samples then hold none
  /// of them ([`Sets`]; 14496-15, 11.2.4.2.3; `movenc.c` 1716–1721), and
  /// not under `vvi1`, in Matroska nor in FLV, whose packets keep theirs —
  /// FFmpeg's FLV writer declares them complete (`flvenc.c` 891) and keeps
  /// them in its packets, which the declaration says none holds.
  Vvcc { complete: bool },
}

impl Form {
  /// The record of the Annex B configuration `config`, read in place, or
  /// what refuses it. Nothing is allocated.
  pub(super) fn record(self, config: &[u8]) -> Result<Record<'_>, RecordError> {
    Ok(match self {
      Self::Avcc => Record::Avcc(Avcc::of(config)?),
      Self::Hvcc { complete } => Record::Hvcc(Hvcc::of(config, complete)?),
      Self::Vvcc { complete } => Record::Vvcc(Vvcc::of(config, complete)?),
    })
  }

  /// Whether the Annex B configurations `a` and `b` make one record, byte
  /// for byte — as libavformat, which holds the records, compares two
  /// configurations (`movenc.c` 7047–7054; `flvenc.c` 1259): of two that
  /// differ in what a record does not hold, the length of a start code or
  /// a unit it leaves out, as of two that are one. Neither of one that
  /// makes no record.
  pub(super) fn same(self, a: &[u8], b: &[u8]) -> bool {
    match (self.record(a), self.record(b)) {
      (Ok(a), Ok(b)) => a.same(&b),
      _ => false,
    }
  }
}

/// The parameter sets a sample entry holds out of band — MP4's `avc1`,
/// `hvc1` and `vvc1` — whose samples hold none (ISO/IEC 14496-15): H.264's
/// SPSs, PPSs and SPS extensions (types 7, 8, 13; 5.1 of its 2010 edition:
/// they "shall not be part of AVC samples"); HEVC's VPSs, SPSs and PPSs
/// (32 to 34), whose arrays `hvc1`'s record declares complete (8.3.3.1.2);
/// VVC's DCIs, VPSs, SPSs and PPSs (13 to 16), whose arrays `vvc1`'s
/// declares so (11.2.4.2.3). `avc3`, `hev1` and `vvi1` keep theirs in the
/// samples, as Matroska and FLV do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Sets {
  Avc,
  Hevc,
  Vvc,
}

impl Sets {
  /// Whether `unit`, a NAL unit of a packet, is one of the sets.
  pub(super) fn holds(self, unit: &[u8]) -> bool {
    match self {
      Self::Avc => unit
        .first()
        .is_some_and(|&first| matches!(first & 0x1F, 7 | 8 | 13)),
      Self::Hevc => unit
        .first()
        .is_some_and(|&first| matches!((first >> 1) & 0x3F, 32..=34)),
      Self::Vvc => unit
        .get(1)
        .is_some_and(|&second| matches!(second >> 3, 13..=16)),
    }
  }

  /// The sample entry that keeps the sets in its samples, for a refusal to
  /// name.
  pub(super) const fn in_band(self) -> &'static str {
    match self {
      Self::Avc => "avc3",
      Self::Hevc => "hev1",
      Self::Vvc => "vvi1",
    }
  }

  /// Whether the Annex B packet `bytes` opens a coded video sequence a
  /// reader can start decoding at — holds a picture of an intra random
  /// access point: H.264's IDR (type 5, 7.4.1.2.4); HEVC's BLA, IDR or CRA
  /// (16 to 21, 7.4.2.2); VVC's IDR or CRA (7 to 9), or a GDR (10), which
  /// opens a sequence too (H.266, 7.4.2.2, 3.62).
  pub(super) fn irap(self, bytes: &[u8]) -> bool {
    annexb::units(bytes).any(|unit| match self {
      Self::Avc => unit.first().is_some_and(|&first| first & 0x1F == 5),
      Self::Hevc => unit
        .first()
        .is_some_and(|&first| matches!((first >> 1) & 0x3F, 16..=21)),
      Self::Vvc => unit
        .get(1)
        .is_some_and(|&second| matches!(second >> 3, 7..=10)),
    })
  }

  /// Whether the Annex B packet `bytes` carries every parameter set its
  /// pictures read, each a unit of its own: the PPS a slice names — H.264's
  /// `pic_parameter_set_id` (7.3.3), HEVC's `slice_pic_parameter_set_id`
  /// (7.3.6.1) — or a picture header does, in its own unit or in the slice
  /// header (VVC's `ph_pic_parameter_set_id`, 7.3.2.8); the SPS that PPS
  /// names; and the VPS that SPS names, HEVC's always and VVC's where it
  /// names one ([`Avcc::named_by`], [`Hvcc::named_by`],
  /// [`Vvcc::named_by`]). Each identifier lies before any field that
  /// depends on a parameter set, so each is read in place, and nothing is
  /// allocated. Not of a packet that names no PPS, nor of one a unit of
  /// which breaks before the identifier it names: what it reads is then not
  /// shown. Whether the description in use holds each set carried is
  /// [`out_of_band_len`]'s.
  pub(super) fn carries_what_it_reads(self, bytes: &[u8]) -> bool {
    let set_of = |unit: &[u8]| match self {
      Self::Avc => Avcc::set_of(unit),
      Self::Hevc => Hvcc::set_of(unit),
      Self::Vvc => Vvcc::set_of(unit),
    };
    let named_by = |unit: &[u8]| match self {
      Self::Avc => Avcc::named_by(unit),
      Self::Hevc => Hvcc::named_by(unit),
      Self::Vvc => Vvcc::named_by(unit),
    };
    let carried = |set: SetRef| annexb::units(bytes).find(|unit| set_of(unit) == Some(set));
    // The sets read, followed from a PPS: a PPS names an SPS, an SPS a VPS
    // or none, a VPS none — three steps at most.
    let reads = |pps: SetRef| -> Result<bool, Unreadable> {
      let mut set = pps;
      loop {
        let Some(unit) = carried(set) else {
          return Ok(false);
        };
        match named_by(unit)? {
          Some(next) => set = next,
          None => return Ok(true),
        }
      }
    };
    let mut read = None;
    for unit in annexb::units(bytes) {
      let Ok(named) = named_by(unit) else {
        return false;
      };
      // The PPS the picture reads; a set's own naming is followed from it.
      let Some(pps) = named.filter(|set| set.kind == UnitKind::Pps) else {
        continue;
      };
      if read == Some(pps) {
        continue;
      }
      if reads(pps) != Ok(true) {
        return false;
      }
      read = Some(pps);
    }
    read.is_some()
  }
}

/// What a record leaves out of its configuration, for the caller to say:
/// VVC's units of no decoding process, which no array of `vvcC` holds
/// ([`Vvcc::dropped_units`]); HEVC's `min_spatial_segmentation_idc` past
/// the 4095 H.265 allows, written as none ([`Hvcc::segmentation_dropped`]).
/// VVC's prefix APSs, written in band too ([`Record::in_band`]), are said
/// at the first packet a copy of them is written in, not here: a record's
/// may never be (Claude's review of 9672356, 28).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Losses {
  pub(super) units: bool,
  pub(super) segmentation: bool,
}

impl Losses {
  /// Each, as the report names it.
  pub(super) fn rewrites(self) -> impl Iterator<Item = super::Rewrite> {
    [
      self
        .units
        .then_some(super::Rewrite::ConfigurationUnitsDropped),
      self
        .segmentation
        .then_some(super::Rewrite::SegmentationDropped),
    ]
    .into_iter()
    .flatten()
  }
}

/// A configuration's record, read and not yet written.
// VVC's holds its sub-profiles by value, as the pure layer does, to
// allocate nothing: the others are a tenth of it, and none is kept.
#[allow(clippy::large_enum_variant)]
pub(super) enum Record<'a> {
  Avcc(Avcc<'a>),
  Hvcc(Hvcc<'a>),
  Vvcc(Vvcc<'a>),
}

impl Record<'_> {
  /// The record's bytes, exactly.
  pub(super) fn len(&self) -> usize {
    match self {
      Self::Avcc(record) => record.len(),
      Self::Hvcc(record) => record.len(),
      Self::Vvcc(record) => record.len(),
    }
  }

  /// Writes the record into `room`, and answers whether it filled it: the
  /// room is the record's [`len`](Self::len), allocated once.
  pub(super) fn write(&self, room: &mut [u8]) -> bool {
    let written = match self {
      Self::Avcc(record) => record.write(room),
      Self::Hvcc(record) => record.write(room),
      Self::Vvcc(record) => record.write(room),
    };
    written == Ok(room.len())
  }

  /// Hands `sink` the record's bytes, in order: for the fold FLV's
  /// configurations are compared by, of a record never held.
  pub(super) fn feed(&self, sink: impl FnMut(&[u8])) {
    match self {
      Self::Avcc(record) => record.feed(sink),
      Self::Hvcc(record) => record.feed(sink),
      Self::Vvcc(record) => record.feed(sink),
    }
  }

  /// What the record leaves out of its configuration, to be said.
  pub(super) fn losses(&self) -> Losses {
    match self {
      Self::Avcc(_) => Losses::default(),
      Self::Hvcc(record) => Losses {
        segmentation: record.segmentation_dropped(),
        ..Losses::default()
      },
      Self::Vvcc(record) => Losses {
        units: record.dropped_units(),
        ..Losses::default()
      },
    }
  }

  /// The units of the record FFmpeg's decoder reads in band alone: VVC's
  /// prefix APSs. Its VVC decoder reads the record through CBS, which
  /// keeps the parameter sets it reads, and decodes none of the record's
  /// units itself (`vvc/dec.c` 1280–1284, 1023–1027): an APS the record
  /// alone holds reaches no picture, every one that reads it refused
  /// (Codex final review of 843c176, 1).
  pub(super) fn in_band(&self) -> impl Iterator<Item = &[u8]> + '_ {
    let aps = match self {
      Self::Vvcc(record) => Some(record.adaptation_parameter_sets()),
      Self::Avcc(_) | Self::Hvcc(_) => None,
    };
    aps.into_iter().flatten()
  }

  /// [`aps_replaced`] of [`Self::in_band`]'s units, none replaced before.
  pub(super) fn aps_replaced(&self, bytes: &[u8]) -> u128 {
    aps_replaced(0, bytes, || self.in_band())
  }

  /// The bytes [`Self::in_band`]'s units take in a sample, each behind its
  /// 4-byte length, but those whose key is in `skip` ([`aps_key`]).
  pub(super) fn in_band_len(&self, skip: u128) -> u64 {
    prefixed_len(copied(self.in_band(), skip))
  }

  /// Writes [`Self::in_band`]'s units into `room`, each behind its 4-byte
  /// length, but those whose key is in `skip`, filling it.
  pub(super) fn write_in_band(&self, skip: u128, room: &mut [u8]) -> bool {
    annexb::write_length_prefixed(copied(self.in_band(), skip), room) == Ok(room.len())
  }

  /// Whether the record holds `unit` byte for byte.
  fn holds(&self, unit: &[u8]) -> bool {
    match self {
      Self::Avcc(record) => record.holds(unit),
      Self::Hvcc(record) => record.holds(unit),
      Self::Vvcc(record) => record.holds(unit),
    }
  }

  /// Whether `other` is this record, byte for byte.
  fn same(&self, other: &Self) -> bool {
    match (self, other) {
      (Self::Avcc(a), Self::Avcc(b)) => a.same_record(b),
      (Self::Hvcc(a), Self::Hvcc(b)) => a.same_record(b),
      (Self::Vvcc(a), Self::Vvcc(b)) => a.same_record(b),
      _ => false,
    }
  }
}

/// Which of a packet's units are written behind their lengths.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Kept {
  /// Every unit (`nal_parse_units`, `nal.c` 74–111 in FFmpeg 9.0.2).
  All,
  /// MP4's HEVC under `hvc1`, as libavformat's rewrite walks it: every
  /// unit but a VPS, an SPS and a PPS (`ff_hevc_annexb2mp4`, `hevc.c`
  /// 1204–1250; [`hevc_sample_units`]) — the size of a packet left to
  /// libavformat's conversion.
  HevcSample,
  /// A sample entry's that holds its parameter sets out of band: every
  /// unit but those [`Sets`] names, each of which the entry's record holds
  /// byte for byte ([`out_of_band_len`]).
  OutOfBand(Sets),
}

/// The units MP4 writes of an HEVC packet `bytes` under `hvc1`, in order —
/// FFmpeg's walk, exactly (`ff_hevc_annexb2mp4`, `hevc.c` 1204–1250): the
/// packet's units ([`annexb::units`]), each kept but a VPS, an SPS or a
/// PPS — NAL unit types 32, 33 and 34.
///
/// FFmpeg walks the buffer its rewrite made, each unit behind its 4-byte
/// length, while more than four bytes are left, and reads a unit's type
/// from the byte after its length. So an empty unit's type is read from
/// the first byte of the next unit's length — a unit of a gibibyte or more
/// may read as a parameter set there — and an empty last unit, of which
/// four bytes are left, is not walked. Both are kept as FFmpeg keeps
/// them: the file is FFmpeg's, byte for byte.
pub(super) fn hevc_sample_units(bytes: &[u8]) -> impl Iterator<Item = &[u8]> + Clone {
  let mut units = annexb::units(bytes).peekable();
  core::iter::from_fn(move || {
    loop {
      let unit = units.next()?;
      let next = units.peek().map(|next| next.len());
      if unit.is_empty() && next.is_none() {
        return None;
      }
      let first = match unit.first() {
        Some(&first) => first,
        None => (next.unwrap_or(0) >> 24) as u8,
      };
      if !matches!((first >> 1) & 0x3F, 32..=34) {
        return Some(unit);
      }
    }
  })
}

/// The bytes the rewrite of the Annex B packet `bytes` takes, exactly: each
/// unit `kept` keeps behind its 4-byte length. Nothing is allocated; the
/// packet is searched for its start codes once.
pub(super) fn rewritten_len(bytes: &[u8], kept: Kept) -> u64 {
  let len = |units: &mut dyn Iterator<Item = &[u8]>| -> u64 {
    units
      .map(|unit| (annexb::LENGTH_BYTES + unit.len()) as u64)
      .sum()
  };
  match kept {
    Kept::All => len(&mut annexb::units(bytes)),
    Kept::HevcSample => len(&mut hevc_sample_units(bytes)),
    Kept::OutOfBand(sets) => len(&mut annexb::units(bytes).filter(|unit| !sets.holds(unit))),
  }
}

/// The key of a VVC APS, prefix or suffix (types 17 and 18): its
/// `aps_params_type` `t` and `aps_adaptation_parameter_set_id` `i`, the byte
/// after its header (H.266, 7.3.2.6), at `t * 32 + i` — the two spaces of
/// identifiers apart by type, and one space of prefix and suffix APSs
/// (7.4.3.5). `None` of any other unit, and of a reserved type, above 2, which
/// no conforming stream holds and decoders ignore (7.4.3.5): at most 95, a bit
/// of a `u128`, which could not key the eight types three bits name. A record's
/// APS of a reserved type is so copied whatever a packet holds ([`copied`]),
/// and a picture unit may then hold two of one type and identifier of different
/// content (Claude's review of 33d2977, 31) — of a type no decoder reads. The
/// first header byte is not read: an APS whose `nuh_reserved_zero_bit` is 1,
/// which H.266 has a decoder "ignore (i.e. remove from the bitstream and
/// discard)" (7.4.2.2), is the APS it names, as FFmpeg reads it — its parser
/// skips the bit and decodes the unit (`h2645_parse.c` 402–425 in FFmpeg 9.0.2)
/// — and so replaces or restores a key ([`aps_replaced`]; Claude's review of
/// 9a8979a, 34): FFmpeg's whole read is then the raw stream's, and its read
/// from a later IRAP picture finds the copy the unit restored, where taking it
/// for no APS would leave that picture's reader none.
fn aps_key(unit: &[u8]) -> Option<u32> {
  let kind = unit.get(1)? >> 3;
  let first = *unit.get(2)?;
  let (params, id) = (first >> 5, first & 0x1F);
  (matches!(kind, 17 | 18) && params <= 2).then_some(u32::from(params) * 32 + u32::from(id))
}

/// The keys of the prefix APSs the Annex B packet `bytes` holds of its own
/// ([`aps_key`]), a bit each: of each, the record's is put before the
/// packet's picture in no copy, the picture reading the packet's — "All
/// APS NAL units with a particular value of nal_unit_type, a particular
/// value of aps_adaptation_parameter_set_id, and a particular value of
/// aps_params_type within a PU shall have the same content" (H.266,
/// 7.4.3.5). A suffix APS of the packet's is "not for use by the
/// particular VCL NAL unit" it follows (7.4.3.5, NOTE 3), so that the
/// picture reads the record's of its key, copied, as one before it did.
pub(super) fn own_aps(bytes: &[u8]) -> u128 {
  annexb::units(bytes)
    .filter(|unit| unit.get(1).is_some_and(|&second| second >> 3 == 17))
    .filter_map(aps_key)
    .fold(0, |keys, key| keys | 1 << key)
}

/// The units of `units` a copy puts before a picture: each but an APS whose
/// key is in `skip` ([`aps_key`]).
fn copied<'a>(units: impl Iterator<Item = &'a [u8]>, skip: u128) -> impl Iterator<Item = &'a [u8]> {
  units.filter(move |unit| aps_key(unit).is_none_or(|key| skip & 1 << key == 0))
}

/// The bytes `units` take, each behind its 4-byte length.
fn prefixed_len<'a, I>(units: I) -> u64
where
  I: Iterator<Item = &'a [u8]>,
{
  units
    .map(|unit| (annexb::LENGTH_BYTES + unit.len()) as u64)
    .sum()
}

/// The record's APSs `held` that stand replaced in band after the Annex B
/// packet `bytes`, those of `before` replaced before it, a bit each: the
/// packet's APSs, prefix or suffix, taken in order, each of one's key
/// ([`aps_key`]) — one whose content, the bytes after its 2-byte header (H.266,
/// 7.3.1.1), differs from the record's replaces it; one whose content is the
/// record's restores it (Claude's review of 33d2977, O1), as a suffix APS of
/// the record's content does too, prefix and suffix APSs sharing one space of
/// identifiers (7.4.3.5). A copy of the record's put before a later IRAP
/// picture would undo a replacement for the pictures after it, which a decoder
/// that reads on from before holds otherwise ([`write_prefixed`]): of that key
/// alone, the others copied still; once restored, the copy is the content in
/// use again, and is written. An APS whose `nuh_reserved_zero_bit` is 1 counts
/// as the APS it names, as FFmpeg reads it ([`aps_key`]; Claude's review of
/// 9a8979a, 34). Nothing is allocated.
fn aps_replaced<'a, I>(before: u128, bytes: &[u8], held: impl Fn() -> I) -> u128
where
  I: Iterator<Item = &'a [u8]>,
{
  annexb::units(bytes)
    .filter_map(|unit| Some((aps_key(unit)?, unit)))
    .fold(before, |replaced, (at, unit)| {
      match held().find(|held| aps_key(held) == Some(at)) {
        Some(held) if held.get(2..) == unit.get(2..) => replaced & !(1 << at),
        Some(_) => replaced | 1 << at,
        None => replaced,
      }
    })
}

/// The in-band units `stated`, each behind its 4-byte length
/// ([`Record::write_in_band`]).
fn stated_units(stated: &[u8]) -> impl Iterator<Item = &[u8]> {
  let mut rest = stated;
  core::iter::from_fn(move || {
    let (len, tail) = rest.split_first_chunk::<{ annexb::LENGTH_BYTES }>()?;
    let len = usize::try_from(u32::from_be_bytes(*len)).ok()?;
    let unit = tail.get(..len)?;
    rest = &tail[len..];
    Some(unit)
  })
}

/// [`aps_replaced`] of the in-band units `stated`
/// ([`Record::write_in_band`]), those of `before` replaced before.
pub(super) fn stated_aps_replaced(stated: &[u8], before: u128, bytes: &[u8]) -> u128 {
  aps_replaced(before, bytes, || stated_units(stated))
}

/// [`Record::in_band_len`] of the in-band units `stated`.
pub(super) fn stated_in_band_len(stated: &[u8], skip: u128) -> u64 {
  prefixed_len(copied(stated_units(stated), skip))
}

/// [`Record::write_in_band`] of the in-band units `stated`.
pub(super) fn write_stated_in_band(stated: &[u8], skip: u128, room: &mut [u8]) -> bool {
  annexb::write_length_prefixed(copied(stated_units(stated), skip), room) == Ok(room.len())
}

/// The units the Annex B packet `bytes` opens on that stay first in its
/// access unit, before any unit put ahead of its own ([`write_prefixed`]):
/// VVC's access unit delimiter (type 20), then its operating point
/// information (type 12) — "When an AUD NAL unit is present in an AU, it
/// shall be the first NAL unit of the AU", and "When an OPI NAL unit is
/// present in an AU, it shall be the first NAL unit following the AUD NAL
/// unit, if any, and otherwise shall be the first NAL unit of the AU"
/// (H.266, 7.4.2.4.3; Claude's review of 66572c8, 19). Neither is a
/// parameter set a sample entry holds ([`Sets`]), so that each is kept
/// wherever the packet is rewritten, its first units kept.
pub(super) fn leading(bytes: &[u8]) -> impl Iterator<Item = &[u8]> + '_ {
  let vvc = |kind| move |unit: &&[u8]| unit.get(1).is_some_and(|&second| second >> 3 == kind);
  let mut units = annexb::units(bytes).peekable();
  let aud = units.next_if(vvc(20));
  let opi = units.next_if(vvc(12));
  aud.into_iter().chain(opi)
}

/// Writes the rewrite of the Annex B packet `bytes` into `room` — its
/// units [`Kept`] behind their lengths, of [`rewritten_len`]'s bytes and
/// `head` more — with `head` bytes of units put before its own by
/// `prefix`, where any, after the units its access unit opens on
/// ([`leading`]), and answers whether it filled it: the room is the one
/// packet allocated once at that count. Nothing is allocated here.
pub(super) fn write_prefixed(
  bytes: &[u8],
  kept: Kept,
  head: usize,
  prefix: impl FnOnce(&mut [u8]) -> bool,
  room: &mut [u8],
) -> bool {
  let (count, lead) = if head == 0 {
    (0, 0)
  } else {
    leading(bytes).fold((0, 0), |(count, len), unit| {
      (count + 1, len + annexb::LENGTH_BYTES + unit.len())
    })
  };
  if lead + head > room.len() {
    return false;
  }
  let (first, room) = room.split_at_mut(lead);
  let (put, rest) = room.split_at_mut(head);
  annexb::write_length_prefixed(leading(bytes).take(count), first) == Ok(lead)
    && (head == 0 || prefix(put))
    && write_rewritten_past(bytes, kept, count, rest)
}

/// The bytes the rewrite of the Annex B packet `bytes` takes under a
/// sample entry of out-of-band parameter sets ([`Kept::OutOfBand`]) whose
/// configuration is `config`, of the form `form` — or `None` where the
/// packet holds one of `sets` the configuration's record does not hold
/// byte for byte: a parameter set changed, or new, which the sample entry
/// cannot carry, and dropping which would leave the samples after it to be
/// decoded by another. One pass over the packet; the record read only of a
/// packet that holds a set; nothing is allocated.
pub(super) fn out_of_band_len(bytes: &[u8], sets: Sets, form: Form, config: &[u8]) -> Option<u64> {
  let mut record = None;
  let mut len = 0;
  for unit in annexb::units(bytes) {
    if !sets.holds(unit) {
      len += (annexb::LENGTH_BYTES + unit.len()) as u64;
      continue;
    }
    if record.is_none() {
      record = Some(form.record(config).ok()?);
    }
    if !record.as_ref().is_some_and(|record| record.holds(unit)) {
      return None;
    }
  }
  Some(len)
}

/// Writes the rewrite of the Annex B packet `bytes` into `room`, past the
/// first `skip` units it keeps — those its access unit opens on, written
/// before ([`write_prefixed`]) — and answers whether it filled it.
/// Nothing is allocated here.
fn write_rewritten_past(bytes: &[u8], kept: Kept, skip: usize, room: &mut [u8]) -> bool {
  let written = match kept {
    Kept::All => annexb::write_length_prefixed(annexb::units(bytes).skip(skip), room),
    Kept::HevcSample => annexb::write_length_prefixed(hevc_sample_units(bytes).skip(skip), room),
    Kept::OutOfBand(sets) => annexb::write_length_prefixed(
      annexb::units(bytes)
        .filter(|unit| !sets.holds(unit))
        .skip(skip),
      room,
    ),
  };
  written == Ok(room.len())
}
