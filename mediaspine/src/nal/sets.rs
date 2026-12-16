//! Which parameter sets a decoder holds at each packet of a file: the one
//! state a writer's every decision about them follows from.
//!
//! A picture of H.264, HEVC or VVC names, by identifier, the picture
//! parameter set it was coded with, that one its sequence parameter set, and
//! that one its video parameter set. A decoder that holds another set of
//! that identifier, or none, decodes another picture or none, and nothing in
//! the file says so. A writer that moves sets between a stream, its
//! configuration record and the descriptions after it has to know, at every
//! packet, two things: what a decoder that read the file from its start
//! holds, and what one that starts at this random access point holds.
//! [`HeldSets`] is that knowledge, kept for one track.
//!
//! # The state
//!
//! For each identifier a set may have, the content
//!
//! - the source **states**: what its pictures are coded with;
//! - a decoder that read **from the start** holds;
//! - a decoder that started **at the last random access point** holds;
//! - a decoder that starts **at a later one** takes from the description.
//!
//! And of each, two things more the description gives it. The size of the
//! lengths it reads a sample's units behind, the record's
//! `lengthSizeMinusOne` and one, which FFmpeg's decoders read of the record
//! with its sets (`h264_ps.c`'s `ff_h264_decode_extradata`, `hevc/parse.c`
//! 80–121): a decoder that reads a sample by other lengths than it was written
//! behind reads none of its units, whatever sets it holds. And the SEI an HEVC
//! record holds, which FFmpeg's decoder reads with the sets (`hevc/parse.c`
//! 59–64) and hands beside the pictures: of the record it opens with, beside
//! every frame where the frame has no message of the kind (`hevc/hevcdec.c`
//! 4112–4159, 4184; `decode.c` 1604–1612); of one a packet brings, beside the
//! first frame after it (3864–3866), and its user data no more (`h2645_sei.c`
//! 383–394). No picture is decoded by it, but a decoder that starts at the
//! point a record comes with, and opens with another record's, is not handed
//! what the one that read on is there ([`SetCodec::is_handed`]) — but where
//! the packet holds the same SEI units in band, as x265 states its headers
//! again at each key, which both read; at a later
//! point the one that read on is handed it no more, and the one that starts
//! there lacks nothing of it (Codex final review of 5477665, 402). Of the kinds
//! FFmpeg's decoder keeps longer, the one that read on keeps a later record's
//! where the one that starts later does not: an ambient viewing environment,
//! until it is flushed, and a mastering display or a content light level over
//! a CRA picture, to the next IDR or BLA one (3074–3082). That is not said:
//! x265, which writes those two, states them again in every key's packet,
//! where both read them. What the record a file opens with states of those
//! two, outlasting the sequences of the stream that state them, is
//! [`RecordSei`]'s. Nothing else of a record reaches a frame: its profile,
//! level, chroma format and bit depths are read again of the SPS.
//!
//! A set states its content, wherever it stands: in a packet, or in the
//! configuration a packet brings, read before its units; in a packet that
//! was refused too, whose pictures the later ones read. A configuration
//! other than the description in use states every identifier at once, but
//! one that holds no set at all, which states none: a parameter set it
//! leaves out is one the source's pictures read no more, and one that reads
//! it is refused. Two things it does not unsay: what a refused packet held,
//! which no configuration can be told to be newer than; and an APS, most of
//! which a stream sends in band alone.
//!
//! Every decision is read off it ([`HeldSets::judge`]):
//!
//! | decision | what decides it |
//! |---|---|
//! | strip a set from a sample whose entry holds its sets out of band | the decoder from the start holds it, byte for byte; else the packet is refused ([`Refusal::Changed`]) |
//! | write a packet | the decoder from the start reads its units behind lengths of the size they are written behind; else refused ([`Refusal::LengthSize`]) |
//! | write a picture | the decoder from the start holds each set it reads — its PPS, that one's SPS, and the VPS that one names — with the content the source states; else refused ([`Refusal::Unheld`]) |
//! | say that the pictures up to the next IDR picture may read one the file does not hold ([`Judgment::gap`]) | a picture was refused, whatever refused it, the next one written is neither it nor an IDR picture, and its headers leave it to may read one ([pictures that were refused](self#pictures-that-were-refused)) |
//! | hold a track, after a packet of sets the decoder does not hold was refused | every picture after it, until the first refused picture comes again, no other refused between, or an IDR picture comes, each reading sets that are held ([`Refusal::Held`]) |
//! | copy an APS of the record before a picture ([`Judgment::copies`]) | the record's is what the source states, the packet holds none of its own, and the decoder — from the start, or at this random access point — holds none |
//! | say that a random access point cannot be decoded ([`Judgment::unheld`]) | a decoder that starts there lacks a set, or an APS a record or a refused packet held, that the source states; or reads the packet's units behind lengths of another size than they are written behind; or, at the first picture after the description in use, which holds SEI, opened with another, and the packet holds not the same |
//! | say that one is not known to be ([`Judgment::unread`]) | a decoder that starts there lacks an APS only packets before it held |
//!
//! # Packets written as they are
//!
//! A source may hold its units behind lengths already, under a record of its
//! own ([`record::read`](super::record::read)): a file that is copied. Its
//! packets are written byte for byte ([`Packet::framing`]), so a set in one
//! stays in the file, whatever the sample entry says of it, and the decoder
//! reads it there: it is never why that packet is refused, and no APS is put
//! before one.
//!
//! What its source's own decoder lacks, the file's lacks as the source's did,
//! and the packet is written as it was: a picture is refused only where the
//! source stated a set the file has not got, because the packet that held it
//! was refused, or because no decoder reads the configuration that did. What
//! the source states is so what *its* decoder holds: a configuration's sets
//! beside those before it, as a decoder that reads on is handed it, whatever a
//! refused packet held; and not a PPS whose SPS another replaced, which that
//! decoder drops. An APS no point repeats is the source's to answer for
//! ([`Judgment::unread`] is never said of it).
//!
//! # Pictures that were refused
//!
//! A refused picture takes itself out of the file, whatever refused it: its
//! sets, or a time its track cannot hold. Where it took sets with it, the
//! track is held; the pictures after it would be decoded by the wrong ones,
//! which is the writer's doing. Where it did not, its caller was told, went on,
//! and the next picture is written. But what it reads may be the refused one,
//! which no header says short of its reference picture lists; so it is said
//! ([`Judgment::gap`]), once, of it and every picture up to the next IDR
//! picture, the first that reads none before it. A CRA or a recovery point
//! does not end it: the pictures that lead one read what came before. The
//! refused picture offered again, no other refused since, leaves nothing
//! missing and nothing said.
//!
//! Nor is it said where the refused pictures' unit headers show that no
//! picture written after them reads one, short of the slice headers' lists:
//!
//! - H.264's of `nal_ref_idc` 0, a non-reference picture, "not used for inter
//!   prediction of any other pictures" (H.264, its definition in clause 3;
//!   7.4.1), every slice of a picture of one value;
//! - HEVC's and VVC's leading pictures, RADL and RASL, where the first picture
//!   written after them is a trailing or an IRAP one. A leading picture is read
//!   by the leading pictures of its IRAP picture alone: no trailing picture's
//!   reference picture set holds one that precedes its IRAP picture in output
//!   order, as each leading picture does, nor a CRA picture's one that precedes
//!   the IRAP picture before it (H.265, 8.3.2; H.266, 8.3.2), and every leading
//!   picture precedes the trailing pictures of its IRAP picture in decoding
//!   order (H.265 and H.266, 7.4.2.2). Of VVC, a trailing picture is TRAIL's
//!   alone: whether an STSA or a GDR picture ends them is left to may.
//!
//! A sub-layer non-reference picture, HEVC's `_N` types, is no such: a picture
//! of a higher sub-layer may read it (H.265, its definition in clause 3). A
//! packet offered again after it was written, and refused for its time, is
//! taken for a picture lost: the pictures after it are said to may read it,
//! though the file holds it.
//!
//! # What a decoder does
//!
//! The decoder is FFmpeg's, 9.0.2:
//!
//! - a set replaces the one of its identifier; an SPS of other content drops
//!   the PPSs that name it, and HEVC's VPS its SPSs and their PPSs
//!   (`h264_ps.c` 92–103, 577–587; `hevc/ps.c` 89–110; `cbs_h266.c`
//!   374–390);
//! - a PPS whose SPS is not held is refused, as HEVC's SPS whose VPS is not
//!   (`h264_ps.c` 733–738; `hevc/ps.c` 1253–1259, 1774–1779;
//!   `cbs_h266_syntax_template.c` 1698): the one held before stays;
//! - H.264's and HEVC's read a new description (`h264dec.c` 1038;
//!   `hevc/hevcdec.c` 3864), VVC's none, which reads its record once
//!   ([`Readers`]);
//! - VVC's reads an APS from a packet alone, never from the record
//!   (`vvc/dec.c` 1023–1028, 1280–1284).
//!
//! # What is kept of a set
//!
//! Not its bytes: 128 bits of them (`Digest`), and the identifier it
//! names. The state is so of one size, allocated once by its owner, and no
//! packet allocates. Two sets of one digest are taken for one; by the
//! digest, SipHash-2-4 of 128 bits, two that differ share one once in 2¹²⁸.
//! The key is fixed and no secret: a stream made to defeat it harms itself.
//!
//! # What is not read
//!
//! Which APSs a picture reads: its headers say so past fields that depend
//! on its parameter sets. An APS the source stated in a record, or in a
//! packet that was refused, and that a decoder does not hold at a picture is
//! therefore **said** ([`Judgment::unheld`]), whether or not the picture
//! reads it. Where the packet that held it was refused, every decoder lacks
//! it, the one from the start too: an IDR picture that comes without it ends
//! the hold, and is said, as are the points after it, until a packet holds
//! that APS again; a picture among them that reads it is decoded by the one
//! before.
//!
//! An APS only ever sent in band, and not again at a later random access
//! point, is another matter: the stream itself gives a decoder that starts
//! there no more. Nearly always no picture from there on reads it: VVenC
//! 1.13.1's streams leave a few such keys behind at each IRAP picture after
//! the first. Sometimes one does: the GDR picture of JVET's
//! `GDR_A_ERICSSON_2` at 5 reads the APS of picture 0. The two are not told
//! apart, so it is said of the point that this is not known
//! ([`Judgment::unread`]).
//!
//! A slice whose header breaks before the identifier it names is written as
//! it is, no decoder reading it either; it never ends a hold.

mod digest;
mod sei;

// The laws build their streams in a `Vec`, so they need an allocator.
#[cfg(all(test, any(feature = "std", feature = "alloc")))]
mod tests;

use super::{
  Framing, LengthSize,
  annexb::{self, LENGTH_BYTES},
  record::{Avcc, Hvcc, SetRef, UnitKind, Unreadable, Vvcc},
};
use digest::{Digest, Digester};
pub use sei::RecordSei;

/// The codecs whose sets are kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SetCodec {
  /// H.264.
  Avc,
  /// HEVC.
  Hevc,
  /// VVC.
  Vvc,
}

/// Which decoders read a new description — a configuration a packet brings,
/// which the container writes beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Readers {
  /// Every one, wherever it starts: MP4's H.264 and HEVC, whose demuxer
  /// hands a sample's description with it (`mov.c` 11579–11600), read from
  /// the start or sought.
  Every,
  /// One that reads on through it, and none that starts after it: FLV's
  /// H.264 and HEVC, whose demuxer hands a sequence header with the tag
  /// after it alone (`flvdec.c`), so that a decoder that starts at a later
  /// tag holds the file's first.
  Onward,
  /// None: VVC's, whose decoder reads its record once, as it opens. What a
  /// decoder holds is then what every description holds.
  None,
}

/// How a container holds a track's sets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Route {
  /// The codec.
  pub codec: SetCodec,
  /// Whether its samples hold none, the description alone holding them:
  /// MP4's `avc1`, `hvc1` and `vvc1` (ISO/IEC 14496-15). Never of a track
  /// whose packets are written as they are, whatever its entry says
  /// ([packets written as they are](self#packets-written-as-they-are)).
  pub out_of_band: bool,
  /// Which decoders read a new description.
  pub readers: Readers,
}

/// What becomes of the configuration a packet brings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reach {
  /// The description in use already: nothing is written.
  InUse,
  /// A new description, written.
  New,
  /// None is written: Matroska, which takes no H.264, HEVC or VVC track's
  /// new configuration.
  Dropped,
}

/// The configuration a packet brings beside its units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Brought<I> {
  /// One a record is made of: the units the record holds, in its order, the
  /// size of the lengths it declares its samples' units behind, and what
  /// becomes of it.
  Record {
    /// The record's units ([`Avcc::units`], [`Hvcc::units`],
    /// [`Vvcc::units`]): its sets, and its SEI where FFmpeg's decoder reads it
    /// ([`SetCodec::is_handed`]), at least.
    units: I,
    /// Its `lengthSizeMinusOne` and one: four of a record made of an Annex B
    /// configuration ([`Avcc`], [`Hvcc`], [`Vvcc`]), and a record's own of one
    /// that is written as it is ([`record::read`](super::record::read)).
    length: LengthSize,
    /// What the container makes of it.
    reach: Reach,
  },
  /// One no record is made of, so that what it states is not known.
  Unread,
}

/// A packet, as it is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
  /// Its units.
  pub bytes: &'a [u8],
  /// How it holds them: an Annex B stream, which is rewritten behind lengths;
  /// or behind lengths already, written as it is
  /// ([packets written as they are](self#packets-written-as-they-are)).
  pub framing: Framing,
  /// Whether its caller marks it a key frame, which the container
  /// advertises as a place to start.
  pub key: bool,
}

impl<'a> Packet<'a> {
  /// Its units, in order.
  fn units(&self) -> impl Iterator<Item = &'a [u8]> + use<'a> {
    let (coded, prefixed) = match self.framing {
      Framing::AnnexB => (Some(annexb::units(self.bytes)), None),
      Framing::Length(size) => (None, Some(annexb::prefixed_units(self.bytes, size))),
    };
    let prefixed = prefixed.into_iter().flatten();
    coded.into_iter().flatten().chain(prefixed)
  }

  /// Whether it is written as it is.
  const fn is_given(&self) -> bool {
    matches!(self.framing, Framing::Length(_))
  }

  /// The size of the lengths its units are written behind: its own, or, of an
  /// Annex B stream, the four bytes it is rewritten behind.
  const fn length(&self) -> LengthSize {
    match self.framing {
      Framing::Length(size) => size,
      Framing::AnnexB => LengthSize::Four,
    }
  }
}

/// Why a packet may not be written: a picture of it would not be decoded by
/// the sets it was coded with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, thiserror::Error)]
pub enum Refusal {
  /// The packet holds a set its description does not hold byte for byte, and
  /// its samples may hold none.
  #[error("the packet holds a parameter set its description does not")]
  Changed,
  /// A picture of it reads a set the decoder does not hold, or holds with
  /// other content than the source states.
  #[error("a picture of the packet reads a parameter set the decoder does not hold")]
  Unheld,
  /// The track is held: a picture before it was refused, and this packet is
  /// neither the first refused one again nor an IDR picture whose sets are
  /// held.
  #[error("a picture before the packet was refused, and the packet does not start anew")]
  Held,
  /// The packet's units are behind lengths of another size than a decoder
  /// that read the file from its start reads them by: the size the
  /// description it holds declares, which it took where it opened, or of the
  /// last new description it read ([`Readers`]). No reader of the file reads
  /// the packet; one that opens at it, under its own configuration, does.
  #[error(
    "the packet's units are behind lengths of another size than the file's reader reads them by"
  )]
  LengthSize,
}

/// What a packet that may be written is written as, and what is to be said
/// of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Judgment {
  /// The bytes its units take, each behind a four-byte length, but the sets
  /// a sample of its entry may not hold.
  pub len: u64,
  /// The APSs of the record in use written before its own units, by key
  /// ([`aps_key`]), a bit each.
  pub copies: u128,
  /// Whether a decoder may start at it: marked a key frame, or an IRAP or
  /// GDR picture.
  pub access: bool,
  /// Whether a decoder that starts at this random access point, or at the
  /// last one before it, lacks a set this packet's pictures read, or an APS
  /// they may; reads its units behind lengths of another size; or, of the
  /// first picture after the description in use, which holds SEI, hands
  /// beside it another record's, the packet holding not the same in band
  /// ([the state](self#the-state)) — the first time since that point.
  pub unheld: bool,
  /// Whether it is a random access point, and a decoder that starts there
  /// lacks an APS that only packets before it held, in band: whether its
  /// pictures, or those after it, read one is not known
  /// ([what is not read](self#what-is-not-read)).
  pub unread: bool,
  /// Whether it is the first picture written after one was refused, and no IDR
  /// picture: it, and those after it up to the next IDR picture, may read a
  /// refused one the file does not hold
  /// ([pictures that were refused](self#pictures-that-were-refused)).
  pub gap: bool,
  /// Whether it holds a picture: of a packet whose sets are not judged, looked
  /// at only where a refused picture is outstanding, which it may end.
  picture: bool,
  /// Whether writing it leaves another state than it finds.
  changes: bool,
}

/// The identifiers of a codec's sets: H.264's 256 PPSs, 32 SPSs and 32 SPS
/// extensions, the most of the three codecs'.
pub(super) const SLOTS: usize = 320;

/// The keys of VVC's APSs ([`aps_key`]).
pub(super) const KEYS: usize = 96;

/// Where each kind of set is kept: its first slot, and its identifiers.
const fn slots(codec: SetCodec, kind: UnitKind) -> Option<(usize, usize)> {
  match (codec, kind) {
    (SetCodec::Avc, UnitKind::Pps) => Some((0, 256)),
    (SetCodec::Avc, UnitKind::Sps) => Some((256, 32)),
    (SetCodec::Avc, UnitKind::SpsExtension) => Some((288, 32)),
    (SetCodec::Hevc | SetCodec::Vvc, UnitKind::Pps) => Some((0, 64)),
    (SetCodec::Hevc | SetCodec::Vvc, UnitKind::Sps) => Some((64, 16)),
    (SetCodec::Hevc | SetCodec::Vvc, UnitKind::Vps) => Some((80, 16)),
    (SetCodec::Vvc, UnitKind::Dci) => Some((96, 1)),
    _ => None,
  }
}

/// The key of a VVC APS, prefix or suffix (types 17 and 18): its
/// `aps_params_type` `t` and `aps_adaptation_parameter_set_id` `i`, the byte
/// after its header (H.266, 7.3.2.6), at `t * 32 + i` — the three types'
/// identifiers apart, and one space of prefix and suffix APSs (7.4.3.5). At
/// most 95, a bit of a `u128`. `None` of any other unit, and of an APS of a
/// reserved type, above 2, which decoders ignore (7.4.3.5): it is kept, where
/// it is, and never copied.
///
/// The first header byte is not read: an APS whose `nuh_reserved_zero_bit`
/// is 1, which H.266 has a decoder ignore (7.4.2.2), FFmpeg's parser takes
/// for the APS it names (`h2645_parse.c` 402–425), and so does this.
pub fn aps_key(unit: &[u8]) -> Option<u32> {
  let kind = unit.get(1)? >> 3;
  let first = *unit.get(2)?;
  let (params, id) = (first >> 5, first & 0x1F);
  (matches!(kind, 17 | 18) && params <= 2).then_some(u32::from(params) * 32 + u32::from(id))
}

/// What a unit of a packet is to the state.
enum Role {
  /// A parameter set.
  Set,
  /// An APS of the base layer, the one layer FFmpeg decodes (`vvc/dec.c`
  /// 999–1003): prefix, or suffix, which takes effect after the picture it
  /// follows (H.266, 7.4.3.5, NOTE 3).
  Aps { suffix: bool },
  /// A slice, or a picture header, of a picture decoders decode: of the base
  /// layer.
  Coded(Coded),
  /// Any other.
  Other,
}

/// A slice, or a picture header.
#[derive(Clone, Copy)]
struct Coded {
  /// Whether it is a slice, and not a picture header.
  slice: bool,
  /// Of an IDR picture, after which no picture reads one before it.
  idr: bool,
  /// Of a picture a decoder may start at: IRAP, or GDR.
  access: bool,
  /// Which pictures after its own may read its picture, as its header says.
  read_by: ReadBy,
  /// Of a picture after which no leading picture of an IRAP picture before it
  /// comes: a trailing picture — HEVC's TRAIL, TSA and STSA, VVC's TRAIL alone
  /// — or an IRAP one (H.265 and H.266, 7.4.2.2).
  ends_leading: bool,
}

/// Which pictures may read a picture, as its slices' unit headers say
/// ([pictures that were refused](self#pictures-that-were-refused)): in the
/// order of more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum ReadBy {
  /// None: H.264's of `nal_ref_idc` 0.
  None,
  /// The leading pictures of its IRAP picture alone: HEVC's and VVC's RADL
  /// and RASL pictures.
  Leading,
  /// Any after it.
  Any,
}

impl SetCodec {
  /// Whether `unit` is a parameter set the codec's records hold, which a
  /// sample entry that holds its sets out of band keeps out of its samples
  /// (ISO/IEC 14496-15): H.264's SPS, PPS and SPS extension (types 7, 8 and
  /// 13); HEVC's VPS, SPS and PPS (32 to 34); VVC's DCI, VPS, SPS and PPS (13
  /// to 16), but not its APS, which `vvc1`'s samples may hold.
  pub fn is_set(self, unit: &[u8]) -> bool {
    matches!(self.role(unit), Role::Set)
  }

  /// Whether `unit` is one a record holds that FFmpeg's decoder reads with its
  /// sets and hands beside the pictures, which none is decoded by: HEVC's SEI,
  /// prefix or suffix (types 39 and 40; `hevc/parse.c` 59–64). H.264's records
  /// hold none, and FFmpeg's VVC decoder reads none of its record's.
  pub fn is_handed(self, unit: &[u8]) -> bool {
    self == Self::Hevc
      && unit
        .first()
        .is_some_and(|&first| matches!(first >> 1 & 0x3F, 39 | 40))
  }

  /// What `unit` is.
  fn role(self, unit: &[u8]) -> Role {
    let Some(&first) = unit.first() else {
      return Role::Other;
    };
    match self {
      Self::Avc => match first & 0x1F {
        7 | 8 | 13 => Role::Set,
        kind @ 1..=5 => Role::Coded(Coded {
          slice: true,
          idr: kind == 5,
          access: kind == 5,
          // `nal_ref_idc`.
          read_by: if first & 0x60 == 0 {
            ReadBy::None
          } else {
            ReadBy::Any
          },
          ends_leading: true,
        }),
        _ => Role::Other,
      },
      Self::Hevc => {
        let layer = (first & 1) << 5 | unit.get(1).map_or(0, |&second| second >> 3);
        match (first >> 1) & 0x3F {
          32..=34 => Role::Set,
          kind @ (0..=9 | 16..=21) if layer == 0 => Role::Coded(Coded {
            slice: true,
            idr: matches!(kind, 19 | 20),
            access: kind >= 16,
            // RADL_N, RADL_R, RASL_N, RASL_R.
            read_by: if matches!(kind, 6..=9) {
              ReadBy::Leading
            } else {
              ReadBy::Any
            },
            ends_leading: !matches!(kind, 6..=9),
          }),
          _ => Role::Other,
        }
      }
      Self::Vvc => {
        let Some(&second) = unit.get(1) else {
          return Role::Other;
        };
        let layer = first & 0x3F;
        match second >> 3 {
          13..=16 => Role::Set,
          kind @ (17 | 18) if layer == 0 => Role::Aps { suffix: kind == 18 },
          kind @ (0..=3 | 7..=10 | 19) if layer == 0 => Role::Coded(Coded {
            slice: kind != 19,
            idr: matches!(kind, 7 | 8),
            access: matches!(kind, 7..=10),
            // RADL_NUT, RASL_NUT.
            read_by: if matches!(kind, 2 | 3) {
              ReadBy::Leading
            } else {
              ReadBy::Any
            },
            // TRAIL_NUT, IDR_W_RADL, IDR_N_LP, CRA_NUT.
            ends_leading: matches!(kind, 0 | 7..=9),
          }),
          _ => Role::Other,
        }
      }
    }
  }

  /// The parameter set `unit` is ([`Avcc::set_of`], [`Hvcc::set_of`],
  /// [`Vvcc::set_of`]).
  pub(super) fn set_of(self, unit: &[u8]) -> Option<SetRef> {
    match self {
      Self::Avc => Avcc::set_of(unit),
      Self::Hevc => Hvcc::set_of(unit),
      Self::Vvc => Vvcc::set_of(unit),
    }
  }

  /// The slot of the parameter set `set`.
  pub(super) fn slot(self, set: SetRef) -> Option<usize> {
    let (base, count) = slots(self, set.kind)?;
    let id = usize::from(set.id);
    (id < count).then_some(base + id)
  }

  /// The set `unit` names, where it names one ([`Avcc::named_by`],
  /// [`Hvcc::named_by`], [`Vvcc::named_by`]).
  pub(super) fn named_by(self, unit: &[u8]) -> Result<Option<SetRef>, Unreadable> {
    match self {
      Self::Avc => Avcc::named_by(unit),
      Self::Hevc => Hvcc::named_by(unit),
      Self::Vvc => Vvcc::named_by(unit),
    }
  }

  /// The slot of the set `unit` names.
  fn names(self, unit: &[u8]) -> Result<Option<usize>, Unreadable> {
    Ok(self.named_by(unit)?.and_then(|set| self.slot(set)))
  }

  /// A set, as the state keeps it. `None` of one that ends before its
  /// identifier, which no decoder keeps.
  fn entry(self, unit: &[u8]) -> Option<Entry> {
    Some(Entry {
      slot: self.slot(self.set_of(unit)?)?,
      digest: Digest::of(unit),
      names: match self.names(unit) {
        Ok(Some(names)) => Names::set(names),
        Ok(None) => Names::NONE,
        Err(Unreadable) => Names::UNREAD,
      },
    })
  }

  /// Whether `slot` is of a set of `kind`.
  fn is(self, slot: usize, kind: UnitKind) -> bool {
    slots(self, kind).is_some_and(|(base, count)| (base..base + count).contains(&slot))
  }

  /// Whether a decoder keeps a set of `slot` only where it holds the one it
  /// names, and drops it where that one's content changes: a PPS, of its SPS,
  /// and HEVC's SPS, of its VPS. VVC's SPS is kept whatever VPS it names, and
  /// the picture that reads it asks for both.
  fn needs_named(self, slot: usize) -> bool {
    self.is(slot, UnitKind::Pps) || (self == Self::Hevc && self.is(slot, UnitKind::Sps))
  }
}

/// The slot of the set another names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Names(u16);

impl Names {
  /// It names none.
  const NONE: Self = Self(u16::MAX);
  /// It breaks before the one it names.
  const UNREAD: Self = Self(u16::MAX - 1);

  const fn set(slot: usize) -> Self {
    Self(slot as u16)
  }

  /// The slot, where it names one.
  fn slot(self) -> Option<usize> {
    let slot = usize::from(self.0);
    (slot < SLOTS).then_some(slot)
  }
}

/// A set, as the state keeps it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Entry {
  slot: usize,
  digest: Digest,
  names: Names,
}

/// What one decoder holds of a track's descriptions: the sets, the size of
/// the lengths it reads a sample's units behind, and the SEI it hands beside
/// the pictures ([the state](self#the-state)).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Table {
  digests: [Digest; SLOTS],
  names: [Names; SLOTS],
  /// `None` where no description it read is known.
  length: Option<LengthSize>,
  /// The SEI units of the last description it read, in their order, folded
  /// into one digest; [`Digest::NONE`] of none. Of the decoder from the start,
  /// until the first picture after that description, which it is handed beside
  /// ([the state](self#the-state)): [`Digest::NONE`] after it.
  sei: Digest,
}

impl Table {
  const EMPTY: Self = Self {
    digests: [Digest::NONE; SLOTS],
    names: [Names::NONE; SLOTS],
    length: None,
    sei: Digest::NONE,
  };

  /// Reads `set` as `codec`'s decoder reads it
  /// ([what a decoder does](self#what-a-decoder-does)).
  fn read(&mut self, codec: SetCodec, set: Entry) {
    let needs = codec.needs_named(set.slot);
    if set.names == Names::UNREAD
      || (needs
        && !set
          .names
          .slot()
          .is_some_and(|at| self.digests[at].is_some()))
      || self.digests[set.slot] == set.digest
    {
      return;
    }
    self.drop_naming(codec, set.slot);
    self.put(set.slot, set.digest, set.names);
  }

  /// Reads each set `record` holds, one after those it names, the size of its
  /// lengths and its SEI: a description handed on to a decoder that holds
  /// others.
  fn read_all(&mut self, codec: SetCodec, record: &Self) {
    self.length = record.length;
    self.sei = record.sei;
    // The slots are of PPSs first, then of SPSs, then of VPSs.
    for slot in (0..SLOTS).rev() {
      let (digest, names) = (record.digests[slot], record.names[slot]);
      if digest.is_some() {
        self.read(
          codec,
          Entry {
            slot,
            digest,
            names,
          },
        );
      }
    }
  }

  /// Holds `digest`, which names `names`, in `slot`.
  const fn put(&mut self, slot: usize, digest: Digest, names: Names) {
    self.digests[slot] = digest;
    self.names[slot] = names;
  }

  /// Drops each set held only where the one of `slot` is, and each held only
  /// where that is.
  fn drop_naming(&mut self, codec: SetCodec, slot: usize) {
    for at in 0..SLOTS {
      if self.names[at] == Names::set(slot) && self.digests[at].is_some() && codec.needs_named(at) {
        self.digests[at] = Digest::NONE;
        self.names[at] = Names::NONE;
        self.drop_naming(codec, at);
      }
    }
  }
}

/// A set of slots, a bit each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Slots([u64; SLOTS / 64]);

impl Slots {
  const NONE: Self = Self([0; SLOTS / 64]);
  const ALL: Self = Self([u64::MAX; SLOTS / 64]);

  const fn holds(&self, slot: usize) -> bool {
    self.0[slot / 64] >> (slot % 64) & 1 == 1
  }

  const fn put(&mut self, slot: usize, held: bool) {
    let bit = 1 << (slot % 64);
    if held {
      self.0[slot / 64] |= bit;
    } else {
      self.0[slot / 64] &= !bit;
    }
  }
}

/// What the state keeps, set by set ([the state](self#the-state)).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Tables {
  /// What the source states: the last content it gave each identifier, in a
  /// packet, in a record, written or refused. Of packets written as they are,
  /// what its own decoder holds of it.
  stated: Table,
  /// What a decoder that read the file from its start holds.
  whole: Table,
  /// What one that started at the last random access point holds.
  fresh: Table,
  /// What one that starts at a later one takes from the description.
  opening: Table,
  /// The sets a sample may leave to the description in use: every one, but
  /// where samples hold none and no decoder reads a new description, those
  /// alone of which it holds what the decoders do.
  described: Slots,
  /// The sets a refused packet held, and nothing written has brought since:
  /// what the source's pictures are coded with from there on, whatever a
  /// configuration brought later says.
  lost: Slots,
  /// [`Self::stated`] of the APSs, by key.
  aps_stated: [Digest; KEYS],
  /// [`Self::whole`] of the APSs: those packets have held, the record's
  /// among them only once copied.
  aps_whole: [Digest; KEYS],
  /// The APSs of the record in use, which a packet may be written with.
  aps_record: [Digest; KEYS],
  /// The keys a record has held: those said to be missing where they are
  /// ([what is not read](self#what-is-not-read)).
  aps_noted: u128,
  /// [`Self::lost`] of the APSs.
  aps_lost: u128,
}

/// The keys of `mask`, in order.
fn keys(mask: u128) -> impl Iterator<Item = usize> {
  (0..KEYS).filter(move |key| mask >> key & 1 == 1)
}

impl Tables {
  const EMPTY: Self = Self {
    stated: Table::EMPTY,
    whole: Table::EMPTY,
    fresh: Table::EMPTY,
    opening: Table::EMPTY,
    described: Slots::ALL,
    lost: Slots::NONE,
    aps_stated: [Digest::NONE; KEYS],
    aps_whole: [Digest::NONE; KEYS],
    aps_record: [Digest::NONE; KEYS],
    aps_noted: 0,
    aps_lost: 0,
  };

  /// The keys whose APS is stated and answers `lacks`.
  fn aps_where(&self, lacks: impl Fn(usize, Digest) -> bool) -> u128 {
    (0..KEYS)
      .filter(|&key| self.aps_stated[key].is_some() && lacks(key, self.aps_stated[key]))
      .fold(0, |mask, key| mask | 1 << key)
  }

  /// The source states the configuration `record`: its sets, and none but
  /// its — a decoder opened by it holds no other — where it is another than
  /// the description in use; what that one holds, beside what was sent in band
  /// since, where it is that one again; and nothing, where it holds no set. But
  /// of a set a refused packet held with other content, that content, which is
  /// newer than any configuration can be told to be.
  ///
  /// Beside a packet `given` as it is written, what its source's decoder makes
  /// of it, which reads it there, after all before it: its sets beside those it
  /// held. Its APSs beside those stated: most are sent in band alone.
  fn state_record(&mut self, codec: SetCodec, record: &Described, reach: Reach, given: bool) {
    let digests = &record.sets.digests;
    let whole = reach != Reach::InUse && digests.iter().any(|digest| digest.is_some());
    if given {
      self.stated.read_all(codec, &record.sets);
    } else {
      for (slot, &digest) in digests.iter().enumerate() {
        if (digest.is_some() || whole) && !self.lost.holds(slot) {
          self.stated.put(slot, digest, record.sets.names[slot]);
        }
      }
    }
    for key in keys(record.aps_keys() & !self.aps_lost) {
      self.aps_stated[key] = record.aps[key];
    }
    self.aps_noted |= record.aps_keys();
  }

  /// The source states `set` in a packet; in one `given` as it is written, what
  /// its own decoder makes of it, dropping the sets it drops, and so leaving a
  /// picture it does not decode to be written as it was.
  fn state(&mut self, codec: SetCodec, set: Entry, given: bool) {
    if given {
      self.stated.read(codec, set);
    } else {
      self.stated.put(set.slot, set.digest, set.names);
    }
  }

  /// The source states a configuration that is not read: what each set is
  /// is not known, but of those a refused packet held.
  fn state_unknown(&mut self) {
    for slot in 0..SLOTS {
      if !self.lost.holds(slot) {
        self.stated.put(slot, Digest::UNKNOWN, Names::NONE);
      }
    }
  }

  /// What the decoder from the start holds again of what was lost is not
  /// lost.
  fn settle(&mut self) {
    for slot in 0..SLOTS {
      if self.lost.holds(slot) && self.stated.digests[slot] == self.whole.digests[slot] {
        self.lost.put(slot, false);
      }
    }
    self.aps_lost &= self.aps_where(|key, stated| self.aps_whole[key] != stated);
  }

  /// The configuration of a packet, `given` as it is written or not, before its
  /// units; whether the container writes it or not.
  fn describe(&mut self, route: Route, record: &Described, reach: Reach, known: bool, given: bool) {
    if !known {
      // What the decoders hold was not known: the description in use was
      // none this state was told of.
      self.stated = Table::EMPTY;
      self.whole = Table::EMPTY;
      self.fresh = Table::EMPTY;
      self.lost = Slots::NONE;
    }
    self.state_record(route.codec, record, reach, given);
    let readers = match reach {
      Reach::InUse if known => return,
      Reach::Dropped => return,
      // The file's own, then, and every decoder's.
      Reach::InUse => Readers::Every,
      Reach::New => route.readers,
    };
    self.aps_record = record.aps;
    if readers == Readers::Every {
      self.opening = record.sets.clone();
    }
    match readers {
      // Beside those it held, as the source's decoder reads it.
      Readers::Every | Readers::Onward if given => {
        self.whole.read_all(route.codec, &record.sets);
        self.fresh.read_all(route.codec, &record.sets);
      }
      Readers::Every | Readers::Onward => {
        self.whole = record.sets.clone();
        self.fresh = record.sets.clone();
      }
      Readers::None if route.out_of_band => {
        for (slot, digest) in record.sets.digests.iter().enumerate() {
          self
            .described
            .put(slot, *digest == self.whole.digests[slot]);
        }
      }
      Readers::None => {}
    }
  }

  /// Whether the decoder from the start holds, in `slot`, the set of
  /// `digest`, and a sample may leave it to the description in use.
  fn holds(&self, slot: usize, digest: Digest) -> bool {
    self.whole.digests[slot] == digest && self.described.holds(slot)
  }

  /// Whether the decoder from the start, and the one from the last random
  /// access point, hold the PPS of `slot`, the SPS it names and the VPS that
  /// one names, each with the content the source states. Of a packet `given`
  /// as it is written, what the source does not state is lacking in neither:
  /// its own decoder lacks it too.
  fn reads(&self, slot: usize, given: bool) -> Reads {
    let mut reads = Reads {
      whole: true,
      fresh: true,
    };
    let mut next = Some(slot);
    while let Some(slot) = next {
      let stated = self.stated.digests[slot];
      if given && !stated.is_some() {
        break;
      }
      reads.whole &= stated.is_some() && self.holds(slot, stated);
      reads.fresh &= self.fresh.digests[slot] == stated;
      if !reads.whole {
        break;
      }
      // A PPS names an SPS, an SPS a VPS or none, a VPS none.
      next = self.whole.names[slot].slot();
    }
    reads
  }
}

/// Which decoders hold the sets a picture reads.
struct Reads {
  whole: bool,
  fresh: bool,
}

/// A record's sets and APSs.
struct Described {
  sets: Table,
  aps: [Digest; KEYS],
}

impl Described {
  /// Of the units `units` a record of `codec` holds, which declares its
  /// samples' units behind lengths of `length`.
  fn of<'a, I>(codec: SetCodec, length: LengthSize, units: I) -> Self
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let mut described = Self {
      sets: Table {
        length: Some(length),
        ..Table::EMPTY
      },
      aps: [Digest::NONE; KEYS],
    };
    // Each SEI unit behind its length, that two lists of units fold apart.
    let mut sei = None::<Digester>;
    for unit in units {
      if codec.is_handed(unit) {
        let sei = sei.get_or_insert_with(Digester::new);
        sei.write(&(unit.len() as u64).to_le_bytes());
        sei.write(unit);
        continue;
      }
      match codec.role(unit) {
        Role::Set => {
          if let Some(set) = codec.entry(unit) {
            described.sets.read(codec, set);
          }
        }
        Role::Aps { .. } => {
          if let Some(key) = aps_key(unit) {
            described.aps[key as usize] = Digest::of_aps(unit);
          }
        }
        Role::Coded(_) | Role::Other => {}
      }
    }
    described.sets.sei = sei.map_or(Digest::NONE, Digester::finish);
    described
  }

  fn aps_keys(&self) -> u128 {
    (0..KEYS)
      .filter(|&key| self.aps[key].is_some())
      .fold(0, |mask, key| mask | 1 << key)
  }
}

/// A track whose first refused picture is not written yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
  /// The first refused picture: its slices and picture headers, folded.
  first: Digest,
  /// Whether another was refused since.
  others: bool,
  lost: Lost,
  /// The most pictures any refused picture may be read by, whose loss is to
  /// be said: of [`Lost::PicturesThenSets`], those before the first that took
  /// sets, which offered again leaves them alone missing.
  read_by: ReadBy,
}

/// What the refused pictures of a [`Hold`] took with them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lost {
  /// Themselves alone: the next picture is written, and said
  /// ([`Judgment::gap`]) to read what may not be there.
  Pictures,
  /// Sets the file lacks: the track is held ([`Refusal::Held`]).
  Sets,
  /// Both, the pictures first: the track is held from the first that took
  /// sets, and what ends the hold is said of the ones before it.
  PicturesThenSets,
}

impl Hold {
  /// Whether `picture` is the one refused, and the only one.
  fn is(&self, picture: Digest) -> bool {
    !self.others && self.first == picture
  }

  /// Whether `next`, the first picture written after the refused ones, or one
  /// after it, may read one of them
  /// ([pictures that were refused](self#pictures-that-were-refused)).
  fn may_be_read(&self, next: &Pictures) -> bool {
    match self.read_by {
      ReadBy::None => false,
      ReadBy::Leading => !next.ends_leading(),
      ReadBy::Any => true,
    }
  }

  /// Whether the track is held.
  const fn binds(&self) -> bool {
    !matches!(self.lost, Lost::Pictures)
  }

  /// The hold after `hold`, once a picture folded `first` is refused, which
  /// pictures `read_by` may read, and which took sets with it where `lacks`.
  fn after(hold: Option<Self>, first: Digest, read_by: ReadBy, lacks: bool) -> Self {
    match hold {
      // The first to take sets with it: the hold begins at it, and what was
      // lost before it is what offering it again leaves missing.
      Some(hold) if lacks && !hold.binds() && !hold.is(first) => Self {
        first,
        others: false,
        lost: Lost::PicturesThenSets,
        read_by: hold.read_by,
      },
      Some(hold) => Self {
        others: hold.others || hold.first != first,
        lost: if hold.binds() || !lacks {
          hold.lost
        } else {
          Lost::Sets
        },
        read_by: if hold.is(first) {
          hold.read_by
        } else {
          hold.read_by.max(read_by)
        },
        ..hold
      },
      None => Self {
        first,
        others: false,
        lost: if lacks { Lost::Sets } else { Lost::Pictures },
        read_by,
      },
    }
  }
}

/// The fold of `packet`'s picture, of `codec`: its slices and picture headers,
/// in order. Not its sets, nor any unit beside them: the same picture offered
/// again with its sets out of its packet is the same.
fn picture_of(codec: SetCodec, packet: Packet<'_>) -> Digest {
  let mut digester = Digester::new();
  for unit in packet.units() {
    if let Role::Coded(_) = codec.role(unit) {
      digester.write(&(unit.len() as u64).to_le_bytes());
      digester.write(unit);
    }
  }
  digester.finish()
}

/// The pictures of `packet`, of `codec`.
fn pictures_of(codec: SetCodec, packet: Packet<'_>) -> Pictures {
  let mut pictures = Pictures::default();
  for unit in packet.units() {
    if let Role::Coded(coded) = codec.role(unit) {
      pictures.take(codec, coded);
    }
  }
  pictures
}

/// What `packet`, of `codec`, is judged under a description whose sets are
/// not known, `hold` what was refused before it and does not hold the track:
/// nothing of its sets, [`Judgment::len`] 0; and whether it is the first
/// picture written after refused ones that may be read by it.
fn unjudged(codec: SetCodec, hold: Option<Hold>, packet: Packet<'_>) -> Judgment {
  let judgment = Judgment {
    len: 0,
    copies: 0,
    access: packet.key,
    unheld: false,
    unread: false,
    gap: false,
    picture: false,
    changes: false,
  };
  // Of no refused picture, nothing to say or to end: its units are not looked
  // at (Codex final review of 5477665, 406).
  let Some(hold) = hold else {
    return judgment;
  };
  let pictures = pictures_of(codec, packet);
  Judgment {
    gap: pictures.any
      && !pictures.is_idr()
      && !hold.is(picture_of(codec, packet))
      && hold.may_be_read(&pictures),
    picture: pictures.any,
    ..judgment
  }
}

/// The pictures refused on a track whose sets are not judged: what
/// [`HeldSets`] keeps of them, alone, in a few bytes — whether the pictures
/// written after refused ones may read them ([`Judgment::gap`]). For a
/// container that holds no record a decoder reads the sets of: MPEG-TS and the
/// raw streams, whose filter makes the stream's sets of the first record
/// alone, and a track whose record libavformat makes. Its packets are judged
/// as [`HeldSets::unjudged`] judges one under a description it does not know,
/// and its refused pictures never hold the track.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefusedPictures {
  codec: SetCodec,
  hold: Option<Hold>,
}

impl RefusedPictures {
  /// A track of `codec`, nothing refused.
  pub const fn new(codec: SetCodec) -> Self {
    Self { codec, hold: None }
  }

  /// The codec.
  pub const fn codec(&self) -> SetCodec {
    self.codec
  }

  /// Judges `packet`: what it is written as, nothing of its sets
  /// ([`HeldSets::unjudged`]). Nothing is changed.
  pub fn judge(&self, packet: Packet<'_>) -> Judgment {
    unjudged(self.codec, self.hold, packet)
  }

  /// Takes the packet judged `judgment` as written.
  pub fn written(&mut self, judgment: &Judgment) {
    if judgment.picture {
      self.hold = None;
    }
  }

  /// Takes `packet` as refused, by any rule of its owner's
  /// ([`HeldSets::refused`]).
  pub fn refused(&mut self, packet: Packet<'_>) {
    let pictures = pictures_of(self.codec, packet);
    if pictures.any {
      let first = picture_of(self.codec, packet);
      self.hold = Some(Hold::after(self.hold, first, pictures.read_by(), false));
    }
  }
}

/// The sets each decoder of a track's file holds ([the module](self)).
///
/// Of one size, some 27 KB, and nothing allocated: its owner keeps it where
/// it likes, once a track. A packet is judged first ([`Self::judge`]),
/// nothing changed, then taken as written ([`Self::written`]) or as refused
/// ([`Self::refused`]) — by this state, or by any rule of its owner's, which
/// the source's later pictures follow all the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldSets {
  route: Route,
  now: Tables,
  /// Whether the description in use is one this state was told of.
  known: bool,
  hold: Option<Hold>,
  /// Whether [`Judgment::unheld`] was answered since the last random access
  /// point.
  said: bool,
}

/// What a packet brings beside its units, read: its record's sets, where one
/// is made of it, and what becomes of it.
type BroughtSets = (Option<Described>, Reach);

/// The pictures a packet's slices and picture headers are of.
#[derive(Default)]
struct Pictures {
  any: bool,
  /// Whether its slices are an IDR picture's: H.264's first, whose second
  /// field may read the first (7.4.1.2.4); each of HEVC's, all of one type
  /// (7.4.2.2); and each of VVC's, which may mix an IDR subpicture with
  /// another (`pps_mixed_nalu_types_in_pic_flag`, 7.4.3.5).
  idr: Option<bool>,
  /// The most pictures any of its slices may be read by.
  read_by: Option<ReadBy>,
  /// Whether each of its slices ends the leading pictures before it: of a
  /// VVC picture that mixes a leading subpicture with another, not.
  ends_leading: Option<bool>,
}

impl Pictures {
  fn take(&mut self, codec: SetCodec, coded: Coded) {
    self.any = true;
    if coded.slice {
      self.idr = Some(match self.idr {
        None => coded.idr,
        Some(idr) => idr && (codec == SetCodec::Avc || coded.idr),
      });
      self.read_by = Some(
        self
          .read_by
          .map_or(coded.read_by, |by| by.max(coded.read_by)),
      );
      self.ends_leading = Some(self.ends_leading.unwrap_or(true) && coded.ends_leading);
    }
  }

  fn is_idr(&self) -> bool {
    self.idr == Some(true)
  }

  /// Which pictures may read them: any, of a packet of no slice.
  fn read_by(&self) -> ReadBy {
    self.read_by.unwrap_or(ReadBy::Any)
  }

  fn ends_leading(&self) -> bool {
    self.ends_leading == Some(true)
  }
}

impl HeldSets {
  /// The state of a track whose file holds, from its start, a record of
  /// `units` ([`Avcc::units`], [`Hvcc::units`], [`Vvcc::units`]), which
  /// declares its samples' units behind lengths of `length`
  /// ([`Brought::Record`]).
  pub fn new<'a, I>(route: Route, length: LengthSize, units: I) -> Self
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let mut held = Self::unknown(route);
    let record = Described::of(route.codec, length, units);
    held
      .now
      .describe(route, &record, Reach::InUse, false, false);
    held.known = true;
    held
  }

  /// The state of a track whose description is not known: one whose record
  /// cannot be read ([`super::record::read`]), or whose container holds none.
  /// No set is judged by it, and no packet refused, until one that brings a
  /// configuration that is read is written; that a refused picture may be
  /// missing is said all the same ([`Judgment::gap`]).
  pub const fn unknown(route: Route) -> Self {
    Self {
      route,
      now: Tables::EMPTY,
      known: false,
      hold: None,
      said: false,
    }
  }

  /// How the track's sets are held.
  pub const fn route(&self) -> Route {
    self.route
  }

  /// Whether the track is held ([`Refusal::Held`]).
  pub const fn held(&self) -> bool {
    matches!(self.hold, Some(hold) if hold.binds())
  }

  /// Judges `packet`, with the configuration it brings: what it is written
  /// as, or why it may not be. Nothing is changed.
  ///
  /// Of [`Brought::Unread`], a picture that reads any set is refused: which
  /// content it was coded with is not known. Under a description this state
  /// does not know, with none brought that is, [`Self::unjudged`].
  pub fn judge<'a, I>(
    &self,
    packet: Packet<'_>,
    brought: Option<Brought<I>>,
  ) -> Result<Judgment, Refusal>
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let brought = self.described(brought);
    if !self.judges(brought.as_ref()) {
      return self.unjudged(packet);
    }
    self.walked(packet, brought.as_ref(), &mut None)
  }

  /// [`Self::judge`], of a packet written under a description this state is not
  /// told of — one its caller calls [`Self::forget`] of, once the packet is
  /// written, or the one in use: nothing of its sets, [`Judgment::len`] 0. A
  /// held track takes none: a packet not judged shows nothing that ends a hold.
  pub fn unjudged(&self, packet: Packet<'_>) -> Result<Judgment, Refusal> {
    if self.held() {
      return Err(Refusal::Held);
    }
    Ok(unjudged(self.route.codec, self.hold, packet))
  }

  /// Whether a packet that brings `brought` is judged by the sets: under a
  /// description this state knows, or one it brings that is written.
  fn judges(&self, brought: Option<&BroughtSets>) -> bool {
    self.known || matches!(brought, Some((Some(_), Reach::InUse | Reach::New)))
  }

  /// Takes `packet`, which was judged `judgment`, as written.
  pub fn written<'a, I>(
    &mut self,
    packet: Packet<'_>,
    brought: Option<Brought<I>>,
    judgment: &Judgment,
  ) where
    I: Iterator<Item = &'a [u8]>,
  {
    if judgment.changes {
      let described = self.described(brought);
      let mut next = None;
      let walked = self.walked(packet, described.as_ref(), &mut next);
      debug_assert!(walked.is_ok(), "a packet judged otherwise than written");
      if walked.is_ok()
        && let Some(next) = next
      {
        self.now = next;
      }
      self.known |= matches!(described, Some((Some(_), _)));
    }
    if judgment.picture {
      self.hold = None;
    }
    self.said = judgment.unheld || (self.said && !judgment.access);
  }

  /// Takes `packet` as refused: handed back to its caller, who may offer it
  /// again, mended, or drop it. `by_sets`, where this state refused it for its
  /// sets ([`Self::judge`]: [`Refusal::Changed`], [`Refusal::Unheld`],
  /// [`Refusal::Held`]); not for its lengths ([`Refusal::LengthSize`]), which
  /// take no set with it.
  ///
  /// What it states is what the source's pictures read from here on. Where
  /// the decoder does not hold it, and the packet holds a picture, the track
  /// is held: the pictures after it read what the file lacks. Where it does,
  /// the picture alone is missing, and what is written next is said to may read
  /// it ([`Judgment::gap`]). Of a configuration that is not read, whether the
  /// decoder holds it is not known, and it is taken not to: such a packet's
  /// units may not be an Annex B stream.
  ///
  /// Of a packet written as it is, a configuration that is not read leaves the
  /// track unjudged ([`Self::forget`]). Under a description this state does not
  /// know ([`Self::unknown`]), a packet's sets are not looked at, nor the
  /// pictures after it judged, where it brings no configuration that is read,
  /// or is written as it is.
  pub fn refused<'a, I>(&mut self, packet: Packet<'_>, brought: Option<Brought<I>>, by_sets: bool)
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let codec = self.route.codec;
    let (mut lacks, mut picture) = (by_sets, false);
    let mut pictures = Pictures::default();
    match self.described(brought) {
      // Which of its sets a description in use this state does not know
      // holds is not known either.
      Some((Some(_), _)) if !self.known => lacks |= !packet.is_given(),
      Some((Some(record), reach)) => {
        self
          .now
          .state_record(codec, &record, reach, packet.is_given());
        lacks |= (0..SLOTS).any(|slot| {
          let digest = record.sets.digests[slot];
          digest.is_some() && digest != self.now.whole.digests[slot]
        });
        lacks |= keys(record.aps_keys()).any(|key| {
          let digest = record.aps[key];
          digest != self.now.aps_whole[key] && digest != self.now.aps_record[key]
        });
      }
      Some((None, _)) if packet.is_given() => {
        if !self.held() {
          self.forget();
        }
      }
      // What it states is not known: no set is, but those a packet held.
      Some((None, _)) if self.known => {
        self.now.state_unknown();
        (lacks, picture) = (true, true);
      }
      Some((None, _)) | None => {}
    }
    for unit in packet.units() {
      match codec.role(unit) {
        Role::Set if self.known => {
          if let Some(set) = codec.entry(unit) {
            self.now.state(codec, set, packet.is_given());
            // One its source's decoder took, and the file's has not.
            let lost = self.now.stated.digests[set.slot] == set.digest
              && self.now.whole.digests[set.slot] != set.digest;
            self.now.lost.put(set.slot, lost);
            lacks |= lost;
          }
        }
        Role::Aps { .. } if self.known => {
          if let Some(key) = aps_key(unit) {
            let digest = Digest::of_aps(unit);
            let key = key as usize;
            self.now.aps_stated[key] = digest;
            if self.now.aps_whole[key] == digest {
              self.now.aps_lost &= !(1 << key);
            } else {
              self.now.aps_lost |= 1 << key;
              lacks |= self.now.aps_record[key] != digest;
            }
          }
        }
        Role::Coded(coded) => {
          pictures.take(codec, coded);
          picture = true;
        }
        _ => {}
      }
    }
    if !picture {
      return;
    }
    let first = picture_of(codec, packet);
    self.hold = Some(Hold::after(self.hold, first, pictures.read_by(), lacks));
  }

  /// The description in use from here on is one this state is not told of, a
  /// packet that brought it written unjudged: nothing is judged until one
  /// brings another that is. Of a track not held ([`Self::held`]): a packet
  /// not judged ends no hold, and is not written while one lasts.
  pub fn forget(&mut self) {
    debug_assert!(!self.held(), "a held track's packet written unjudged");
    self.known = false;
    if self.route.readers == Readers::Every {
      self.now.opening = Table::EMPTY;
    }
  }

  /// `brought`, read.
  fn described<'a, I>(&self, brought: Option<Brought<I>>) -> Option<BroughtSets>
  where
    I: Iterator<Item = &'a [u8]>,
  {
    Some(match brought? {
      Brought::Record {
        units,
        length,
        reach,
      } => (Some(Described::of(self.route.codec, length, units)), reach),
      Brought::Unread => (None, Reach::Dropped),
    })
  }

  /// [`Self::walk`] of `packet`, as a random access point where it is one:
  /// where its caller marks it none, its first IRAP or GDR slice shows it, and
  /// it is walked again.
  fn walked(
    &self,
    packet: Packet<'_>,
    brought: Option<&BroughtSets>,
    next: &mut Option<Tables>,
  ) -> Result<Judgment, Refusal> {
    match self.walk(packet, brought, packet.key, next)? {
      Some(judgment) => Ok(judgment),
      None => self
        .walk(packet, brought, true, next)
        .map(|walked| walked.expect("an access point walked as one")),
    }
  }

  /// One walk over `packet`'s units, in order, as a decoder reads them: what
  /// the packet is judged, and in `next` the state it leaves, made where it
  /// leaves another — in its caller's place, since it is too large to hand
  /// back for every packet. `None` of a packet that turns out a random access
  /// point where `access` says none.
  fn walk(
    &self,
    packet: Packet<'_>,
    brought: Option<&BroughtSets>,
    access: bool,
    next: &mut Option<Tables>,
  ) -> Result<Option<Judgment>, Refusal> {
    let Route {
      codec, out_of_band, ..
    } = self.route;
    let given = packet.is_given();
    *next = None;
    if let Some((record, reach)) = brought {
      let next = next.insert(self.now.clone());
      match record {
        Some(record) => next.describe(self.route, record, *reach, self.known, given),
        None => next.state_unknown(),
      }
    }
    if access {
      let next = next.get_or_insert_with(|| self.now.clone());
      next.fresh = next.opening.clone();
    }
    // The APSs a picture here may read and its decoder lacks: one that
    // starts here, every one; one that reads on, those it was never given.
    // The record's are written before the packet's units, each that is what
    // the source states; the others a record or a refused packet held are
    // missing, and those packets alone held, of a point, not known to be.
    // Nothing is written before the units of a packet that is written as it
    // is, and what its source does not repeat is the source's: those a refused
    // packet held are missing, and no other.
    let tables = next.as_ref().unwrap_or(&self.now);
    let lacking = tables.aps_where(|key, stated| access || tables.aps_whole[key] != stated);
    let (copyable, missing, unread) = if given {
      (0, lacking & tables.aps_lost, 0)
    } else {
      let copyable = lacking & tables.aps_where(|key, stated| tables.aps_record[key] == stated);
      let missing = lacking & !copyable & (tables.aps_noted | tables.aps_lost);
      (copyable, missing, lacking & !copyable & !missing)
    };
    // The lengths its units are behind, and those each decoder reads them by:
    // the one from the start, by its description, or the packet is refused;
    // the one from the last random access point, by the one it opened with
    // there, or its pictures are said ([`Judgment::unheld`]), as they are of
    // a set it lacks — and so where it is not known. And the SEI of the
    // description in use, which the decoder that read on is handed beside the
    // first picture after it, and that one too where it opened with it, but
    // else the SEI of the one it opened with, and of the packet: once that
    // picture is written, the one that read on is handed it no more (Codex
    // final review of 5477665, 402).
    let length = packet.length();
    if !packet.bytes.is_empty() && tables.whole.length.is_some_and(|read| read != length) {
      return Err(Refusal::LengthSize);
    }
    let handed = tables.whole.sei.is_some();
    let sei_other = handed && tables.fresh.sei != tables.whole.sei;
    let sei = tables.whole.sei;
    // The packet's own SEI, folded as a record's is, where it may be the one
    // the description holds: as x265 states its headers again at a key.
    let mut own = None::<Digester>;

    let mut len = 0;
    // Whether it holds a set or an APS of an identifier.
    let mut keyed = false;
    let (mut prefix, mut suffix) = (0_u128, 0_u128);
    let mut pictures = Pictures::default();
    // The PPS the slices read last, since any set; whether any read one;
    // whether one breaks before it; and whether the decoder that started at
    // the last access point holds all they read.
    let mut reading = None;
    let (mut read, mut broken) = (false, false);
    let mut fresh = tables.fresh.length == Some(length);
    for unit in packet.units() {
      if sei_other && codec.is_handed(unit) {
        let own = own.get_or_insert_with(Digester::new);
        own.write(&(unit.len() as u64).to_le_bytes());
        own.write(unit);
      }
      let role = codec.role(unit);
      if let Role::Set = role {
        let set = codec.entry(unit);
        let tables = next.as_ref().unwrap_or(&self.now);
        let whole = set.is_some_and(|set| tables.holds(set.slot, set.digest));
        let fresh = set.is_some_and(|set| tables.fresh.digests[set.slot] == set.digest);
        if out_of_band && !whole {
          return Err(Refusal::Changed);
        }
        if let Some(set) = set {
          (keyed, reading) = (true, None);
          let stated = tables.stated.digests[set.slot] == set.digest;
          if !stated || (!out_of_band && !(whole && fresh)) {
            let next = next.get_or_insert_with(|| self.now.clone());
            next.state(codec, set, given);
            if !out_of_band {
              next.whole.read(codec, set);
              next.fresh.read(codec, set);
            }
          }
        }
        // Held out of band, it is left out of the sample.
        if out_of_band {
          continue;
        }
      }
      len += (LENGTH_BYTES + unit.len()) as u64;
      match role {
        Role::Aps { suffix: after } => {
          let Some(key) = aps_key(unit) else {
            continue;
          };
          keyed = true;
          *(if after { &mut suffix } else { &mut prefix }) |= 1 << key;
          let (key, digest) = (key as usize, Digest::of_aps(unit));
          let next = next.get_or_insert_with(|| self.now.clone());
          next.aps_stated[key] = digest;
          next.aps_whole[key] = digest;
        }
        Role::Coded(coded) => {
          if coded.access && !access {
            return Ok(None);
          }
          pictures.take(codec, coded);
          match codec.names(unit) {
            Ok(Some(slot)) if reading != Some(slot) => {
              let reads = next.as_ref().unwrap_or(&self.now).reads(slot, given);
              if !reads.whole {
                return Err(Refusal::Unheld);
              }
              fresh &= reads.fresh;
              (read, reading) = (true, Some(slot));
            }
            Ok(_) => {}
            Err(Unreadable) => broken = true,
          }
        }
        Role::Set | Role::Other => {}
      }
    }

    // A key the packet holds a prefix APS of is its own to give: "All APS NAL
    // units with a particular value of nal_unit_type, a particular value of
    // aps_adaptation_parameter_set_id, and a particular value of
    // aps_params_type within a PU shall have the same content" (H.266,
    // 7.4.3.5).
    let (copies, missing, unread) = if pictures.any {
      (copyable & !prefix, missing & !prefix, unread & !prefix)
    } else {
      (0, 0, 0)
    };
    if copies != 0 {
      let next = next.get_or_insert_with(|| self.now.clone());
      // A suffix APS of the packet's came after the copy.
      for key in keys(copies & !suffix) {
        next.aps_whole[key] = next.aps_record[key];
      }
    }
    fresh &= !sei_other || own.map_or(Digest::NONE, Digester::finish) == sei;
    if pictures.any && handed {
      next.get_or_insert_with(|| self.now.clone()).whole.sei = Digest::NONE;
    }
    if let Some(next) = next {
      next.settle();
    }
    let mut gap = false;
    if let Some(hold) = self.hold {
      let again = pictures.any && !pictures.is_idr() && hold.is(picture_of(codec, packet));
      if hold.binds() {
        let lost = next.as_ref().unwrap_or(&self.now).aps_lost;
        let admitted = if pictures.any {
          read && !broken && (pictures.is_idr() || (again && lost == 0))
        } else {
          // Sets alone, for the picture after them.
          keyed && !out_of_band
        };
        if !admitted {
          return Err(Refusal::Held);
        }
      }
      // An IDR picture reads none before it, and neither do those after it.
      gap = pictures.any
        && !pictures.is_idr()
        && (!again || hold.lost == Lost::PicturesThenSets)
        && hold.may_be_read(&pictures);
    }
    let lacks = pictures.any && (!fresh || missing != 0);
    Ok(Some(Judgment {
      len,
      copies,
      access,
      unheld: lacks && (access || !self.said),
      unread: unread != 0,
      gap,
      picture: pictures.any,
      changes: next.is_some(),
    }))
  }
}
