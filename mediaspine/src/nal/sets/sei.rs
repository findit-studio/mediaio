//! What of the SEI of an HEVC record a file opens with FFmpeg's decoder hands
//! beside pictures the stream gives none of ([`RecordSei`]).

use super::{
  super::record::{Hvcc, SeiKinds, sei_kinds},
  Brought, Packet,
};

/// The SEI kinds a record is judged by here, in the order of
/// [`RecordSei::count`].
const LASTING: [SeiKinds; 2] = [SeiKinds::MASTERING, SeiKinds::LIGHT];

/// What FFmpeg's decoder hands of an HEVC record's mastering display colour
/// volume and content light level, where the file opens with that record,
/// beside pictures the stream gives neither of (Codex final review of 5477665,
/// 405): a few bytes, kept once a track whose record states one.
///
/// FFmpeg 9.0.2's decoder reads the record it opens with, and puts what those
/// two messages say in its context (`hevc_sei_to_context`, `hevc/hevcdec.c`
/// 4112–4159, called at 4184), which it hands beside every frame of the file
/// that has none of its own (`decode.c` 1604–1612), whatever the record that
/// came later holds: a record a packet brings it reads as it reads that
/// packet's units (3864–3866), and into its context none.
///
/// Read in a stream, each lasts the coded video sequence it is stated in: the
/// decoder counts it 2 where it reads it (`h2645_sei.c` 264, 281), takes one off
/// at each IRAP picture that starts a sequence, and hands it while the count is
/// above 0 (`hevcdec.c` 3074–3082). A picture starts one where it is an IDR or a
/// BLA picture, or a CRA picture where the packet before it ended a sequence or
/// a bitstream, or none came before it since the decoder opened (3284–3285,
/// 3697–3726, 4171). The record's two, stated before the stream's first
/// picture, last its first coded video sequence so, and each later one that
/// states them again: in a packet before its first picture, as x265 does at
/// every key, or in the configuration a packet brings.
///
/// So the pictures of a later sequence that states one of them not — a clip of
/// an encoder that writes neither, joined after one of x265's HDR10 encodes —
/// are handed the record's by the file's reader, where the stream gives them
/// none: FFmpeg's own writer writes the same records of such a join, and its
/// reader reads them so. It is said ([`Self::after`]).
///
/// What a packet that is refused states is not counted: the state follows the
/// packets written. A configuration a packet brings that is not read
/// ([`Brought::Unread`]) is taken to state neither.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RecordSei {
  /// The kinds of [`LASTING`] the record states.
  stated: SeiKinds,
  /// The decoder's count of each kind of [`LASTING`], as it reads the stream.
  count: [u8; 2],
  /// Whether a packet ended a sequence or a bitstream after another unit of
  /// its own: the decoder's `eos`, for the packet after it.
  ended: bool,
}

impl RecordSei {
  /// The state of a file that opens with `record`; `None` of one that states
  /// neither kind, of which nothing is said here.
  pub fn of(record: &Hvcc<'_>) -> Option<Self> {
    let kinds = record.sei_kinds();
    let (mut stated, mut count) = (SeiKinds::NONE, [0; 2]);
    for (count, kind) in count.iter_mut().zip(LASTING) {
      if kinds.holds(kind) {
        (stated, *count) = (stated.and(kind), 2);
      }
    }
    (!stated.is_none()).then_some(Self {
      stated,
      count,
      // A decoder that opens is at the end of a sequence (`hevcdec.c` 4171).
      ended: true,
    })
  }

  /// The state after `packet`, and the configuration it `brought`, which the
  /// decoder reads first; and whether the packet's picture is handed a kind
  /// the record states, and the stream gives it none of.
  pub fn after<'a, I>(&self, packet: Packet<'_>, brought: Option<Brought<I>>) -> (Self, bool)
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let mut next = *self;
    if let Some(Brought::Record { units, .. }) = brought {
      for unit in units {
        next.read(unit);
      }
    }
    // An end of sequence or of bitstream before every other unit of the
    // packet is of its pictures; after one, of the next packet's
    // (`hevcdec.c` 3697–3726).
    let (mut ended, mut opening) = (next.ended, true);
    next.ended = false;
    let mut outlived = false;
    let mut picture = false;
    for unit in packet.units() {
      let Some(&first) = unit.first() else {
        continue;
      };
      let kind = first >> 1 & 0x3F;
      let layer = (first & 1) << 5 | unit.get(1).map_or(0, |&second| second >> 3);
      match kind {
        36 | 37 if opening => ended = true,
        36 | 37 => next.ended = true,
        39 => next.read(unit),
        // The first slice of a picture of the base layer, the one the
        // decoder hands frames of.
        0..=9 | 16..=21 if layer == 0 && !picture => {
          picture = true;
          if matches!(kind, 16..=20) || (kind == 21 && ended) {
            for count in &mut next.count {
              *count = count.saturating_sub(1);
            }
          }
          outlived = !next.stated.but(next.given()).is_none();
        }
        _ => {}
      }
      opening &= matches!(kind, 36 | 37);
    }
    (next, outlived)
  }

  /// Reads `unit`, where it is a prefix SEI unit: each kind of [`LASTING`] a
  /// message of it states is counted 2.
  fn read(&mut self, unit: &[u8]) {
    if unit.first().is_none_or(|&first| first >> 1 & 0x3F != 39) {
      return;
    }
    let kinds = sei_kinds(unit.get(2..).unwrap_or_default());
    for (count, kind) in self.count.iter_mut().zip(LASTING) {
      if kinds.holds(kind) {
        *count = 2;
      }
    }
  }

  /// The kinds of [`LASTING`] the stream gives the picture the count is of.
  fn given(&self) -> SeiKinds {
    self
      .count
      .iter()
      .zip(LASTING)
      .filter(|(count, _)| **count > 0)
      .fold(SeiKinds::NONE, |given, (_, kind)| given.and(kind))
  }
}
