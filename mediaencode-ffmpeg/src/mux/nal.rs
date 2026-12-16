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
//! A configuration that is a record already is written as it is, and so are
//! its packets: it is read for the sets it holds alone ([`Given`]).
//!
//! What is written is what FFmpeg's own conversion writes, byte for byte —
//! held by the laws against FFmpeg's writers over real encoders' output —
//! so that every rule of the muxer's reads the configuration as its caller
//! stated it, and the file as it always was. The one exception is the
//! pure layer's: a record's fields read as the standard writes them where
//! FFmpeg's writer reads them otherwise (`mediaspine::nal::record`), the
//! record as long either way.

use mediaencode::mediaspine::nal::{
  Framing, LengthSize, annexb,
  record::{self, Avcc, Hvcc, RecordError, Vvcc},
  sets::{RecordSei, SetCodec, aps_key},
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
  /// of them ([`SetCodec::is_set`]; 14496-15, 11.2.4.2.3; `movenc.c`
  /// 1716–1721), and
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

/// The sample entry of MP4 that keeps its parameter sets in its samples,
/// beside `avc1`, `hvc1` and `vvc1` that hold them out of band
/// ([`SetCodec::is_set`]), for a refusal to name.
pub(super) const fn in_band_entry(codec: SetCodec) -> &'static str {
  match codec {
    SetCodec::Avc => "avc3",
    SetCodec::Hevc => "hev1",
    _ => "vvi1",
  }
}

/// What of its configuration a record leaves out, or FFmpeg reads no more in
/// it, for the caller to say: VVC's units of no decoding process, which no
/// array of `vvcC` holds ([`Vvcc::dropped_units`]); H.264's SEI, which `avcC`
/// has no place for ([`Avcc::sei_dropped`]), and VVC's, which FFmpeg's decoder
/// hands back of a packet's alone ([`Vvcc::holds_sei`]); HEVC's SEI of the
/// types it hands back with every picture where a record holds them, and with
/// one picture or none where a stream does ([`Hvcc::sei_repeated`]) — of the
/// record it opens with alone: the one a packet brings it reads with that
/// packet alone, as it stood in the source; HEVC's `min_spatial_segmentation_idc` past the 4095
/// H.265 allows, written as none ([`Hvcc::segmentation_dropped`]). VVC's prefix APSs, written in band too
/// ([`Record::in_band`]), are said at the first packet a copy of them is
/// written in, not here: a record's may never be (Claude's review of 9672356,
/// 28).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct Losses {
  pub(super) units: bool,
  pub(super) sei: bool,
  pub(super) sei_repeated: bool,
  pub(super) segmentation: bool,
}

impl Losses {
  /// Each, as the report names it.
  pub(super) fn rewrites(self) -> impl Iterator<Item = super::Rewrite> {
    [
      self
        .units
        .then_some(super::Rewrite::ConfigurationUnitsDropped),
      self.sei.then_some(super::Rewrite::ConfigurationSeiUnread),
      self
        .sei_repeated
        .then_some(super::Rewrite::ConfigurationSeiRepeated),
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

impl<'a> Record<'a> {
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

  /// What the record leaves out of its configuration, to be said; and, of the
  /// one a file `opens` with, what a decoder reads of it with every picture.
  pub(super) fn losses(&self, opens: bool) -> Losses {
    match self {
      Self::Avcc(record) => Losses {
        sei: record.sei_dropped(),
        ..Losses::default()
      },
      Self::Hvcc(record) => Losses {
        sei_repeated: opens && record.sei_repeated(),
        segmentation: record.segmentation_dropped(),
        ..Losses::default()
      },
      Self::Vvcc(record) => Losses {
        units: record.dropped_units(),
        sei: record.holds_sei(),
        ..Losses::default()
      },
    }
  }

  /// Of an HEVC record that states a mastering display or a content light
  /// level, what a file that opens with it hands of them where the stream
  /// gives none ([`RecordSei`]); `None` of any other.
  pub(super) fn lasting_sei(&self) -> Option<RecordSei> {
    match self {
      Self::Hvcc(record) => RecordSei::of(record),
      Self::Avcc(_) | Self::Vvcc(_) => None,
    }
  }

  /// The units the record holds, in its order: the sets a decoder that reads
  /// it holds ([`HeldSets`](mediaencode::mediaspine::nal::sets::HeldSets)).
  pub(super) fn units(&self) -> impl Iterator<Item = &'a [u8]> + '_ {
    let (avcc, hvcc, vvcc) = match self {
      Self::Avcc(record) => (Some(record.units()), None, None),
      Self::Hvcc(record) => (None, Some(record.units()), None),
      Self::Vvcc(record) => (None, None, Some(record.units())),
    };
    avcc
      .into_iter()
      .flatten()
      .chain(hvcc.into_iter().flatten())
      .chain(vvcc.into_iter().flatten())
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

  /// The bytes [`Self::in_band`]'s units of the keys `keys` ([`copied`]) take
  /// in a sample, each behind its 4-byte length.
  pub(super) fn in_band_len(&self, keys: u128) -> u64 {
    prefixed_len(copied(self.in_band(), keys))
  }

  /// Writes [`Self::in_band`]'s units of the keys `keys` into `room`, each
  /// behind its 4-byte length, filling it.
  pub(super) fn write_in_band(&self, keys: u128, room: &mut [u8]) -> bool {
    annexb::write_length_prefixed(copied(self.in_band(), keys), room) == Ok(room.len())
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

/// A configuration record that is written as it is, read for what decides
/// whether a picture is decoded by its sets ([`record::read`]).
#[derive(Debug, Clone, Copy)]
pub(super) struct Given<'a> {
  codec: SetCodec,
  record: &'a [u8],
  size: LengthSize,
}

impl<'a> Given<'a> {
  /// `config` as a record of `codec`; `None` of one that is not read.
  pub(super) fn read(codec: SetCodec, config: &'a [u8]) -> Option<Self> {
    let (size, _) = record::read(codec, config)?;
    Some(Self {
      codec,
      record: config,
      size,
    })
  }

  /// How the packets it describes hold their units.
  pub(super) const fn framing(&self) -> Framing {
    Framing::Length(self.size)
  }

  /// The size of the lengths it declares its packets' units behind.
  pub(super) const fn size(&self) -> LengthSize {
    self.size
  }

  /// The units of it FFmpeg's decoders take, in its order: with
  /// [`Self::size`], the parameter sets, which a picture reads — a VVC APS of
  /// a record reaches none ([`Record::in_band`]) — and HEVC's SEI, which its
  /// decoder hands beside the pictures ([`SetCodec::is_handed`]).
  pub(super) fn taken(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
    let codec = self.codec;
    record::read(codec, self.record)
      .into_iter()
      .flat_map(|(_, units)| units)
      .filter(move |unit| codec.is_set(unit) || codec.is_handed(unit))
  }
}

/// What a configuration says of its track's parameter sets: one at a time, on
/// the stack for as long as its packet is asked of, so that no box is allocated
/// for the record.
#[allow(clippy::large_enum_variant)]
pub(super) enum Stated<'a> {
  /// The record this muxer makes of an Annex B one.
  Made(Record<'a>),
  /// A record that is written as it is.
  Given(Given<'a>),
  /// Nothing that is read: one neither reads.
  Unread,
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
  /// A sample entry's that holds its parameter sets out of band: every unit
  /// but a parameter set ([`SetCodec::is_set`]), each of which the entry's
  /// record holds byte for byte, as the packet was judged
  /// ([`HeldSets::judge`](mediaencode::mediaspine::nal::sets::HeldSets::judge)).
  OutOfBand(SetCodec),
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
    Kept::OutOfBand(codec) => len(&mut annexb::units(bytes).filter(|unit| !codec.is_set(unit))),
  }
}

/// The units of `units` a copy puts before a picture: of each APS key of
/// `keys` ([`aps_key`]), a bit each, the first — a record holds no other of a
/// key but byte for byte the same.
fn copied<'a, I>(units: I, keys: u128) -> impl Iterator<Item = &'a [u8]>
where
  I: Iterator<Item = &'a [u8]>,
{
  let mut left = keys;
  units.filter(move |unit| {
    let bit = aps_key(unit).map_or(0, |key| 1 << key);
    let copy = left & bit != 0;
    left &= !bit;
    copy
  })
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

/// The in-band units `stated`, each behind its 4-byte length
/// ([`Record::write_in_band`]).
fn stated_units(stated: &[u8]) -> impl Iterator<Item = &[u8]> {
  annexb::prefixed_units(stated, LengthSize::Four)
}

/// [`Record::in_band_len`] of the in-band units `stated`.
pub(super) fn stated_in_band_len(stated: &[u8], keys: u128) -> u64 {
  prefixed_len(copied(stated_units(stated), keys))
}

/// [`Record::write_in_band`] of the in-band units `stated`.
pub(super) fn write_stated_in_band(stated: &[u8], keys: u128, room: &mut [u8]) -> bool {
  annexb::write_length_prefixed(copied(stated_units(stated), keys), room) == Ok(room.len())
}

/// The units the Annex B packet `bytes` opens on that stay first in its
/// access unit, before any unit put ahead of its own ([`write_prefixed`]):
/// VVC's access unit delimiter (type 20), then its operating point
/// information (type 12) — "When an AUD NAL unit is present in an AU, it
/// shall be the first NAL unit of the AU", and "When an OPI NAL unit is
/// present in an AU, it shall be the first NAL unit following the AUD NAL
/// unit, if any, and otherwise shall be the first NAL unit of the AU"
/// (H.266, 7.4.2.4.3; Claude's review of 66572c8, 19). Neither is a
/// parameter set a sample entry holds ([`SetCodec::is_set`]), so that each is kept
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

/// Writes the rewrite of the Annex B packet `bytes` into `room`, past the
/// first `skip` units it keeps — those its access unit opens on, written
/// before ([`write_prefixed`]) — and answers whether it filled it.
/// Nothing is allocated here.
fn write_rewritten_past(bytes: &[u8], kept: Kept, skip: usize, room: &mut [u8]) -> bool {
  let written = match kept {
    Kept::All => annexb::write_length_prefixed(annexb::units(bytes).skip(skip), room),
    Kept::HevcSample => annexb::write_length_prefixed(hevc_sample_units(bytes).skip(skip), room),
    Kept::OutOfBand(codec) => annexb::write_length_prefixed(
      annexb::units(bytes)
        .filter(|unit| !codec.is_set(unit))
        .skip(skip),
      room,
    ),
  };
  written == Ok(room.len())
}
