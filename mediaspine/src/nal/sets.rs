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
//! | write a picture | the decoder from the start holds each set it reads — its PPS, that one's SPS, and the VPS that one names — with the content the source states; else refused ([`Refusal::Unheld`]) |
//! | hold a track, after a packet of sets the decoder does not hold was refused | every picture after it, until the first refused picture comes again, no other refused between, or an IDR picture comes, each reading sets that are held ([`Refusal::Held`]) |
//! | copy an APS of the record before a picture ([`Judgment::copies`]) | the record's is what the source states, the packet holds none of its own, and the decoder — from the start, or at this random access point — holds none |
//! | say that a random access point cannot be decoded ([`Judgment::unheld`]) | a decoder that starts there lacks a set, or an APS a record or a refused packet held, that the source states |
//! | say that one is not known to be ([`Judgment::unread`]) | a decoder that starts there lacks an APS only packets before it held |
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

// The laws build their streams in a `Vec`, so they need an allocator.
#[cfg(all(test, any(feature = "std", feature = "alloc")))]
mod tests;

use super::{
  annexb::{self, LENGTH_BYTES},
  record::{Avcc, Hvcc, SetRef, UnitKind, Unreadable, Vvcc},
};
use digest::{Digest, Digester};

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
  /// MP4's `avc1`, `hvc1` and `vvc1` (ISO/IEC 14496-15).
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
  /// One a record is made of: the units the record holds, in its order, and
  /// what becomes of it.
  Record {
    /// The record's units ([`Avcc::units`], [`Hvcc::units`],
    /// [`Vvcc::units`]).
    units: I,
    /// What the container makes of it.
    reach: Reach,
  },
  /// One no record is made of, so that what it states is not known.
  Unread,
}

/// A packet, as it is offered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet<'a> {
  /// Its units, an Annex B stream.
  pub bytes: &'a [u8],
  /// Whether its caller marks it a key frame, which the container
  /// advertises as a place to start.
  pub key: bool,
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
  /// they may — the first time it does since that point.
  pub unheld: bool,
  /// Whether it is a random access point, and a decoder that starts there
  /// lacks an APS that only packets before it held, in band: whether its
  /// pictures, or those after it, read one is not known
  /// ([what is not read](self#what-is-not-read)).
  pub unread: bool,
  /// Whether it holds a picture.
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

/// The sets one decoder holds.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Table {
  digests: [Digest; SLOTS],
  names: [Names; SLOTS],
}

impl Table {
  const EMPTY: Self = Self {
    digests: [Digest::NONE; SLOTS],
    names: [Names::NONE; SLOTS],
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
    self.digests[set.slot] = set.digest;
    self.names[set.slot] = set.names;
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
  /// packet, in a record, written or refused.
  stated: [Digest; SLOTS],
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
    stated: [Digest::NONE; SLOTS],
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
  /// newer than any configuration can be told to be. Its APSs beside those
  /// stated: most are sent in band alone.
  fn state_record(&mut self, record: &Described, reach: Reach) {
    let digests = &record.sets.digests;
    let whole = reach != Reach::InUse && digests.iter().any(|digest| digest.is_some());
    for (slot, &digest) in digests.iter().enumerate() {
      if (digest.is_some() || whole) && !self.lost.holds(slot) {
        self.stated[slot] = digest;
      }
    }
    for key in keys(record.aps_keys() & !self.aps_lost) {
      self.aps_stated[key] = record.aps[key];
    }
    self.aps_noted |= record.aps_keys();
  }

  /// The source states a configuration that is not read: what each set is
  /// is not known, but of those a refused packet held.
  fn state_unknown(&mut self) {
    for slot in 0..SLOTS {
      if !self.lost.holds(slot) {
        self.stated[slot] = Digest::UNKNOWN;
      }
    }
  }

  /// What the decoder from the start holds again of what was lost is not
  /// lost.
  fn settle(&mut self) {
    for slot in 0..SLOTS {
      if self.lost.holds(slot) && self.stated[slot] == self.whole.digests[slot] {
        self.lost.put(slot, false);
      }
    }
    self.aps_lost &= self.aps_where(|key, stated| self.aps_whole[key] != stated);
  }

  /// A packet's configuration, written or not, before its units.
  fn describe(&mut self, route: Route, record: &Described, reach: Reach, known: bool) {
    if !known {
      // What the decoders hold was not known: the description in use was
      // none this state was told of.
      self.stated = [Digest::NONE; SLOTS];
      self.whole = Table::EMPTY;
      self.fresh = Table::EMPTY;
      self.lost = Slots::NONE;
    }
    self.state_record(record, reach);
    let readers = match reach {
      Reach::InUse if known => return,
      Reach::Dropped => return,
      // The file's own, then, and every decoder's.
      Reach::InUse => Readers::Every,
      Reach::New => route.readers,
    };
    self.aps_record = record.aps;
    match readers {
      Readers::Every => {
        self.whole = record.sets.clone();
        self.fresh = record.sets.clone();
        self.opening = record.sets.clone();
      }
      Readers::Onward => {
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
  /// one names, each with the content the source states.
  fn reads(&self, slot: usize) -> Reads {
    let mut reads = Reads {
      whole: true,
      fresh: true,
    };
    let mut next = Some(slot);
    while let Some(slot) = next {
      let stated = self.stated[slot];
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
  /// Of the units `units` a record of `codec` holds.
  fn of<'a, I>(codec: SetCodec, units: I) -> Self
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let mut described = Self {
      sets: Table::EMPTY,
      aps: [Digest::NONE; KEYS],
    };
    for unit in units {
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
    described
  }

  fn aps_keys(&self) -> u128 {
    (0..KEYS)
      .filter(|&key| self.aps[key].is_some())
      .fold(0, |mask, key| mask | 1 << key)
  }
}

/// A track whose first refused picture is not written yet
/// ([`Refusal::Held`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Hold {
  /// The first refused picture: its slices and picture headers, folded.
  first: Digest,
  /// Whether another was refused since.
  others: bool,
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
}

impl Pictures {
  fn take(&mut self, codec: SetCodec, coded: Coded) {
    self.any = true;
    if coded.slice {
      self.idr = Some(match self.idr {
        None => coded.idr,
        Some(idr) => idr && (codec == SetCodec::Avc || coded.idr),
      });
    }
  }

  fn is_idr(&self) -> bool {
    self.idr == Some(true)
  }
}

impl HeldSets {
  /// The state of a track whose file holds, from its start, a record of
  /// `units` ([`Avcc::units`], [`Hvcc::units`], [`Vvcc::units`]).
  pub fn new<'a, I>(route: Route, units: I) -> Self
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let mut held = Self::unknown(route);
    let record = Described::of(route.codec, units);
    held.now.describe(route, &record, Reach::InUse, false);
    held.known = true;
    held
  }

  /// The state of a track whose description is not known: one its caller
  /// stated as a record, whose sets this state does not read. Nothing is
  /// judged by it until a packet brings a configuration a record is made of.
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
    self.hold.is_some()
  }

  /// Judges `packet`, with the configuration it brings: what it is written
  /// as, or why it may not be. Nothing is changed.
  ///
  /// Of [`Brought::Unread`], a picture that reads any set is refused: which
  /// content it was coded with is not known.
  pub fn judge<'a, I>(
    &self,
    packet: Packet<'_>,
    brought: Option<Brought<I>>,
  ) -> Result<Judgment, Refusal>
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let brought = self.described(brought);
    self.walked(packet, brought.as_ref(), &mut None)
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
  /// again, mended, or drop it. `by_sets`, where this state refused it
  /// ([`Self::judge`]).
  ///
  /// What it states is what the source's pictures read from here on. Where
  /// the decoder does not hold it, and the packet holds a picture, the track
  /// is held: the pictures after it read what the file lacks. Of a
  /// configuration that is not read, whether it holds one is not known, and it
  /// is taken to: such a packet's units may not be an Annex B stream.
  ///
  /// Under a description this state does not know ([`Self::unknown`]), a
  /// packet that brings none that is read is not looked at, nor the pictures
  /// after it judged.
  pub fn refused<'a, I>(&mut self, packet: Packet<'_>, brought: Option<Brought<I>>, by_sets: bool)
  where
    I: Iterator<Item = &'a [u8]>,
  {
    let codec = self.route.codec;
    let brought = self.described(brought);
    let unread = !matches!(brought, Some((Some(_), _)));
    if !self.known && unread && self.hold.is_none() {
      return;
    }
    let (mut lacks, mut picture) = (by_sets, false);
    match brought {
      // Which of its sets a description in use this state does not know
      // holds is not known either.
      Some(_) if !self.known => lacks = true,
      Some((Some(record), reach)) => {
        self.now.state_record(&record, reach);
        lacks |= (0..SLOTS).any(|slot| {
          let digest = record.sets.digests[slot];
          digest.is_some() && digest != self.now.whole.digests[slot]
        });
        lacks |= keys(record.aps_keys()).any(|key| {
          let digest = record.aps[key];
          digest != self.now.aps_whole[key] && digest != self.now.aps_record[key]
        });
      }
      // What it states is not known: no set is, but those a packet held.
      Some((None, _)) => {
        self.now.state_unknown();
        (lacks, picture) = (true, true);
      }
      None => {}
    }
    for unit in annexb::units(packet.bytes) {
      match codec.role(unit) {
        Role::Set if self.known => {
          if let Some(set) = codec.entry(unit) {
            let lost = self.now.whole.digests[set.slot] != set.digest;
            self.now.stated[set.slot] = set.digest;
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
        Role::Coded(_) => picture = true,
        _ => {}
      }
    }
    if !picture {
      return;
    }
    match &mut self.hold {
      Some(hold) if !hold.others => hold.others = picture_of(codec, packet.bytes) != hold.first,
      Some(_) => {}
      None if lacks => {
        self.hold = Some(Hold {
          first: picture_of(codec, packet.bytes),
          others: false,
        });
      }
      None => {}
    }
  }

  /// The description in use from here on is one this state is not told of, a
  /// packet that brought it written unjudged: nothing is judged until one
  /// brings another that is. Of a track not held ([`Self::held`]): a packet
  /// not judged ends no hold, and is not written while one lasts.
  pub fn forget(&mut self) {
    debug_assert!(
      self.hold.is_none(),
      "a held track's packet written unjudged"
    );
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
      Brought::Record { units, reach } => (Some(Described::of(self.route.codec, units)), reach),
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
    *next = None;
    if let Some((record, reach)) = brought {
      let next = next.insert(self.now.clone());
      match record {
        Some(record) => next.describe(self.route, record, *reach, self.known),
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
    let tables = next.as_ref().unwrap_or(&self.now);
    let lacking = tables.aps_where(|key, stated| access || tables.aps_whole[key] != stated);
    let copyable = lacking & tables.aps_where(|key, stated| tables.aps_record[key] == stated);
    let missing = lacking & !copyable & (tables.aps_noted | tables.aps_lost);
    let unread = lacking & !copyable & !missing;

    let mut len = 0;
    // Whether it holds a set or an APS of an identifier.
    let mut keyed = false;
    let (mut prefix, mut suffix) = (0_u128, 0_u128);
    let mut pictures = Pictures::default();
    // The PPS the slices read last, since any set; whether any read one;
    // whether one breaks before it; and whether the decoder that started at
    // the last access point holds all they read.
    let mut reading = None;
    let (mut read, mut broken, mut fresh) = (false, false, true);
    for unit in annexb::units(packet.bytes) {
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
          let stated = tables.stated[set.slot] == set.digest;
          if !stated || (!out_of_band && !(whole && fresh)) {
            let next = next.get_or_insert_with(|| self.now.clone());
            next.stated[set.slot] = set.digest;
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
              let reads = next.as_ref().unwrap_or(&self.now).reads(slot);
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
    if let Some(next) = next {
      next.settle();
    }
    if let Some(hold) = self.hold {
      let lost = next.as_ref().unwrap_or(&self.now).aps_lost;
      let starts_anew = || {
        pictures.is_idr()
          || (!hold.others && lost == 0 && picture_of(codec, packet.bytes) == hold.first)
      };
      let admitted = if pictures.any {
        read && !broken && starts_anew()
      } else {
        // Sets alone, for the picture after them.
        keyed && !out_of_band
      };
      if !admitted {
        return Err(Refusal::Held);
      }
    }
    let lacks = pictures.any && (!fresh || missing != 0);
    Ok(Some(Judgment {
      len,
      copies,
      access,
      unheld: lacks && (access || !self.said),
      unread: unread != 0,
      picture: pictures.any,
      changes: next.is_some(),
    }))
  }
}

/// The fold of `bytes`' picture: its slices and picture headers, in order.
/// Not its sets, nor any unit beside them: the same picture offered again
/// with its sets out of its packet is the same.
fn picture_of(codec: SetCodec, bytes: &[u8]) -> Digest {
  let mut digester = Digester::new();
  for unit in annexb::units(bytes) {
    if let Role::Coded(_) = codec.role(unit) {
      digester.write(&(unit.len() as u64).to_le_bytes());
      digester.write(unit);
    }
  }
  digester.finish()
}
