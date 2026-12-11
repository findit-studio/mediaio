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
//!   [`write_rewritten`]): the size counted while the packet is judged,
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
  record::{Avcc, Hvcc, RecordError, Vvcc},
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
}

/// What a record leaves out of its configuration, or puts beside it, for
/// the caller to say: VVC's units of no decoding process, which no array
/// of `vvcC` holds ([`Vvcc::dropped_units`]); HEVC's
/// `min_spatial_segmentation_idc` past the 4095 H.265 allows, written as
/// none ([`Hvcc::segmentation_dropped`]); VVC's prefix APSs, written in
/// band too ([`Record::in_band`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Losses {
  pub(super) units: bool,
  pub(super) segmentation: bool,
  pub(super) in_band: bool,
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
      self.in_band.then_some(super::Rewrite::ParameterSetsInBand),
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
        in_band: record.adaptation_parameter_sets().next().is_some(),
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

  /// The bytes [`Self::in_band`]'s units take in a sample, each behind its
  /// 4-byte length.
  pub(super) fn in_band_len(&self) -> u64 {
    self
      .in_band()
      .map(|unit| (annexb::LENGTH_BYTES + unit.len()) as u64)
      .sum()
  }

  /// Writes [`Self::in_band`]'s units into `room`, each behind its 4-byte
  /// length, filling it.
  pub(super) fn write_in_band(&self, room: &mut [u8]) -> bool {
    annexb::write_length_prefixed(self.in_band(), room) == Ok(room.len())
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

/// Whether the Annex B packet `bytes` holds a VVC prefix APS of its own,
/// before which no record's is put ([`Record::in_band`]).
pub(super) fn holds_aps(bytes: &[u8]) -> bool {
  annexb::units(bytes).any(|unit| unit.get(1).is_some_and(|&second| second >> 3 == 17))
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

/// Writes the rewrite of the Annex B packet `bytes` into `room`, and
/// answers whether it filled it: the room is [`rewritten_len`]'s bytes,
/// allocated once. Nothing is allocated here.
pub(super) fn write_rewritten(bytes: &[u8], kept: Kept, room: &mut [u8]) -> bool {
  let written = match kept {
    Kept::All => annexb::write_length_prefixed(annexb::units(bytes), room),
    Kept::HevcSample => annexb::write_length_prefixed(hevc_sample_units(bytes), room),
    Kept::OutOfBand(sets) => {
      annexb::write_length_prefixed(annexb::units(bytes).filter(|unit| !sets.holds(unit)), room)
    }
  };
  written == Ok(room.len())
}
