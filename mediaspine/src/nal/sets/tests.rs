use std::{
  collections::{BTreeMap, BTreeSet},
  format,
  string::String,
  vec,
  vec::Vec,
};

use super::*;

// ---------------------------------------------------------------------------
//  Units
// ---------------------------------------------------------------------------

/// A unit of `header` and the bits of `fields`, each a value and its count,
/// then `salt`, which tells two of one identifier apart, and a stop bit.
fn unit(header: &[u8], fields: &[(u64, u32)], salt: u8) -> Vec<u8> {
  let mut bits = Vec::new();
  for &(value, count) in fields.iter().chain(&[(u64::from(salt) | 0x100, 9), (1, 1)]) {
    bits.extend((0..count).rev().map(|at| value >> at & 1 == 1));
  }
  bits.resize(bits.len().next_multiple_of(8), false);
  let mut unit = header.to_vec();
  let mut zeros = 0;
  for byte in bits.chunks(8) {
    let byte = byte.iter().fold(0, |byte, &bit| byte << 1 | u8::from(bit));
    if zeros >= 2 && byte <= 3 {
      unit.push(3);
      zeros = 0;
    }
    unit.push(byte);
    zeros = if byte == 0 { zeros + 1 } else { 0 };
  }
  unit
}

/// `ue(v)` of `value`, as [`unit`] takes a field.
const fn ue(value: u64) -> (u64, u32) {
  (value + 1, 2 * (value + 1).ilog2() + 1)
}

/// What a picture is, to a decoder that may start at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pic {
  Idr,
  Cra,
  Bla,
  Gdr,
  Trail,
}

const PICS: [Pic; 5] = [Pic::Idr, Pic::Cra, Pic::Bla, Pic::Gdr, Pic::Trail];

/// Under Miri, VVC alone, which has the sets of the others and APSs: each
/// copy of the state, some 27 KB, takes addresses that Miri seldom gives
/// again, and a target of 32 bits has 4 GiB of them for every law there is.
const CODECS: &[SetCodec] = if cfg!(miri) {
  &[SetCodec::Vvc]
} else {
  &[SetCodec::Avc, SetCodec::Hevc, SetCodec::Vvc]
};

/// The NAL unit types `codec` codes `pic` by: H.264 has no CRA, BLA or GDR
/// picture, HEVC no GDR, VVC no BLA. Under Miri, the first alone: the state's
/// walk, not every type's answer.
fn types(codec: SetCodec, pic: Pic) -> &'static [u8] {
  let types: &[u8] = match (codec, pic) {
    (SetCodec::Avc, Pic::Idr) => &[5],
    (SetCodec::Avc, Pic::Trail) => &[1],
    (SetCodec::Hevc, Pic::Idr) => &[19, 20],
    (SetCodec::Hevc, Pic::Cra) => &[21],
    (SetCodec::Hevc, Pic::Bla) => &[16, 17, 18],
    (SetCodec::Hevc, Pic::Trail) => &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9],
    (SetCodec::Vvc, Pic::Idr) => &[7, 8],
    (SetCodec::Vvc, Pic::Cra) => &[9],
    (SetCodec::Vvc, Pic::Gdr) => &[10],
    (SetCodec::Vvc, Pic::Trail) => &[0, 1, 2, 3],
    _ => &[],
  };
  &types[..if cfg!(miri) {
    types.len().min(1)
  } else {
    types.len()
  }]
}

/// A NAL unit header of `kind`, of the base layer.
fn header(codec: SetCodec, kind: u8) -> Vec<u8> {
  match codec {
    SetCodec::Avc => vec![0x60 | kind],
    SetCodec::Hevc => vec![kind << 1, 1],
    SetCodec::Vvc => vec![0, kind << 3 | 1],
  }
}

/// H.264 has none.
fn vps(codec: SetCodec, id: u64, salt: u8) -> Vec<u8> {
  let kind = if codec == SetCodec::Hevc { 32 } else { 14 };
  unit(&header(codec, kind), &[(id, 4)], salt)
}

/// Of VPS `vps`, which H.264's names none of, and of which VVC's 0 names
/// none.
fn sps(codec: SetCodec, id: u64, vps: u64, salt: u8) -> Vec<u8> {
  match codec {
    SetCodec::Avc => unit(&header(codec, 7), &[(66, 8), (0, 8), (31, 8), ue(id)], salt),
    SetCodec::Hevc => unit(
      &header(codec, 33),
      &[(vps, 4), (0, 3), (1, 1), (1, 32), (1, 64), ue(id)],
      salt,
    ),
    SetCodec::Vvc => unit(&header(codec, 15), &[(id, 4), (vps, 4)], salt),
  }
}

fn pps(codec: SetCodec, id: u64, sps: u64, salt: u8) -> Vec<u8> {
  match codec {
    SetCodec::Avc => unit(&header(codec, 8), &[ue(id), ue(sps)], salt),
    SetCodec::Hevc => unit(&header(codec, 34), &[ue(id), ue(sps)], salt),
    SetCodec::Vvc => unit(&header(codec, 16), &[(id, 6), (sps, 4)], salt),
  }
}

/// A slice of NAL unit type `kind`, a whole picture, which reads PPS `pps`.
fn slice(codec: SetCodec, kind: u8, pps: u64, salt: u8) -> Vec<u8> {
  let header = header(codec, kind);
  match codec {
    SetCodec::Avc => unit(&header, &[ue(0), ue(7), ue(pps)], salt),
    SetCodec::Hevc if kind >= 16 => unit(&header, &[(1, 1), (0, 1), ue(pps)], salt),
    SetCodec::Hevc => unit(&header, &[(1, 1), ue(pps)], salt),
    // Its picture header in it: of a GDR or IRAP picture, or of neither;
    // no inter slice.
    SetCodec::Vvc if kind >= 7 => unit(
      &header,
      &[
        (1, 1),
        (0b10, 2),
        (u64::from(kind == 10), 1),
        (0, 1),
        ue(pps),
      ],
      salt,
    ),
    SetCodec::Vvc => unit(&header, &[(1, 1), (0, 2), (0, 1), ue(pps)], salt),
  }
}

/// A VVC APS of type `params` and identifier `id`, prefix or suffix.
fn aps(suffix: bool, params: u64, id: u64, salt: u8) -> Vec<u8> {
  unit(
    &header(SetCodec::Vvc, if suffix { 18 } else { 17 }),
    &[(params, 3), (id, 5)],
    salt,
  )
}

/// `units`, each behind a start code.
fn annex_b(units: &[Vec<u8>]) -> Vec<u8> {
  units
    .iter()
    .flat_map(|unit| [&[0, 0, 0, 1][..], unit].concat())
    .collect()
}

fn lengths(units: &[Vec<u8>]) -> u64 {
  units.iter().map(|unit| (4 + unit.len()) as u64).sum()
}

// ---------------------------------------------------------------------------
//  A track
// ---------------------------------------------------------------------------

/// A packet offered: its units, whether it is marked a key, and the
/// configuration beside it.
#[derive(Clone)]
struct Offer {
  units: Vec<Vec<u8>>,
  key: bool,
  record: Option<(Vec<Vec<u8>>, Reach)>,
}

impl Offer {
  fn of(units: &[Vec<u8>]) -> Self {
    Self {
      units: units.to_vec(),
      key: false,
      record: None,
    }
  }

  fn with(mut self, record: &[Vec<u8>], reach: Reach) -> Self {
    self.record = Some((record.to_vec(), reach));
    self
  }

  fn key(mut self) -> Self {
    self.key = true;
    self
  }
}

/// A packet that brings no configuration.
const NONE: Option<Brought<core::iter::Empty<&[u8]>>> = None;

/// A state, and what it answers of each packet offered.
struct Track(HeldSets);

impl Track {
  fn new(route: Route, record: &[Vec<u8>]) -> Self {
    Self(HeldSets::new(route, record.iter().map(Vec::as_slice)))
  }

  /// Offers `offer`: it is written where it may be, refused where not.
  fn offer(&mut self, offer: &Offer) -> Result<Judgment, Refusal> {
    let bytes = annex_b(&offer.units);
    let packet = Packet {
      bytes: &bytes,
      key: offer.key,
    };
    let brought = || {
      offer.record.as_ref().map(|(units, reach)| Brought::Record {
        units: units.iter().map(Vec::as_slice),
        reach: *reach,
      })
    };
    let before = self.0.clone();
    let judged = self.0.judge(packet, brought());
    assert_eq!(self.0, before, "judging changes nothing");
    match &judged {
      Ok(judgment) => self.0.written(packet, brought(), judgment),
      Err(_) => self.0.refused(packet, brought(), true),
    }
    judged
  }

  /// Hands `offer` back by a rule of the caller's own.
  fn refuse(&mut self, offer: &Offer) {
    let bytes = annex_b(&offer.units);
    let packet = Packet {
      bytes: &bytes,
      key: offer.key,
    };
    let brought = offer.record.as_ref().map(|(units, reach)| Brought::Record {
      units: units.iter().map(Vec::as_slice),
      reach: *reach,
    });
    self.0.refused(packet, brought, false);
  }
}

const fn route(codec: SetCodec, out_of_band: bool, readers: Readers) -> Route {
  Route {
    codec,
    out_of_band,
    readers,
  }
}

/// How MP4 holds `codec`, its sets out of band or in it.
const fn mp4(codec: SetCodec, out_of_band: bool) -> Route {
  let readers = match codec {
    SetCodec::Vvc => Readers::None,
    _ => Readers::Every,
  };
  route(codec, out_of_band, readers)
}

/// A configuration of one set of each kind of identifier 0 — VVC's SPS of
/// no VPS — each of `salt`.
fn config(codec: SetCodec, salt: u8) -> Vec<Vec<u8>> {
  let mut units = Vec::new();
  if codec == SetCodec::Hevc {
    units.push(vps(codec, 0, salt));
  }
  units.push(sps(codec, 0, 0, salt));
  units.push(pps(codec, 0, 0, salt));
  units
}

/// A picture of `pic`, its first type's, which reads PPS 0.
fn picture(codec: SetCodec, pic: Pic, salt: u8) -> Vec<u8> {
  slice(codec, types(codec, pic)[0], 0, salt)
}

// ---------------------------------------------------------------------------
//  Laws
// ---------------------------------------------------------------------------

/// **A set a sample may not hold is left out only where the decoder holds it
/// byte for byte**: of one it does not — of another content, or of an
/// identifier the description has none of — the packet is refused, whatever
/// it reads; where a sample may hold its sets, each is written.
///
/// PLANT: the set left out where one of its identifier is held.
#[test]
fn a_set_is_left_out_only_where_it_is_held_byte_for_byte() {
  for &codec in CODECS {
    let (held, other) = (config(codec, 1), config(codec, 2));
    let idr = picture(codec, Pic::Idr, 9);
    let restated = [&held[..], core::slice::from_ref(&idr)].concat();
    for out_of_band in [true, false] {
      let judged = Track::new(mp4(codec, out_of_band), &held)
        .offer(&Offer::of(&restated))
        .expect("the sets it holds");
      let written = if out_of_band {
        &restated[held.len()..]
      } else {
        &restated
      };
      assert_eq!(judged.len, lengths(written), "{codec:?}");
    }
    for at in 0..held.len() {
      let mut changed = restated.clone();
      changed[at] = other[at].clone();
      let of = |out_of_band| Track::new(mp4(codec, out_of_band), &held).offer(&Offer::of(&changed));
      assert_eq!(of(true), Err(Refusal::Changed), "{codec:?} {at}");
      assert!(of(false).is_ok(), "{codec:?} {at}");
    }
    let unknown = [pps(codec, 3, 0, 1), idr];
    assert_eq!(
      Track::new(mp4(codec, true), &held).offer(&Offer::of(&unknown)),
      Err(Refusal::Changed)
    );
  }
}

/// **A picture is written only where the decoder holds each set it reads**:
/// its PPS, that one's SPS, that one's VPS. One the decoder dropped — an SPS
/// of other content drops the PPSs that name it, and HEVC's VPS its SPSs and
/// their PPSs — is not held, nor one whose own named set is not there; VVC's
/// VPS drops nothing, and an unchanged set drops nothing either.
///
/// PLANT: no set dropped; a PPS of an SPS not there taken in the place of the
/// one before it; the PPS alone asked for.
#[test]
fn a_picture_is_written_only_by_the_sets_it_reads() {
  for &codec in CODECS {
    let held = config(codec, 1);
    let idr = picture(codec, Pic::Idr, 9);
    let offer = |units: &[Vec<u8>]| {
      let units = [units, core::slice::from_ref(&idr)].concat();
      Track::new(mp4(codec, false), &held).offer(&Offer::of(&units))
    };
    assert!(offer(&[]).is_ok());
    // An SPS of other content, and its PPS no more.
    let changed = sps(codec, 0, 0, 2);
    assert_eq!(
      offer(core::slice::from_ref(&changed)),
      Err(Refusal::Unheld),
      "{codec:?}"
    );
    assert!(offer(&[changed.clone(), pps(codec, 0, 0, 1)]).is_ok());
    // The PPS before the SPS that drops it.
    assert_eq!(offer(&[pps(codec, 0, 0, 2), changed]), Err(Refusal::Unheld));
    // The same SPS again.
    assert!(offer(&[sps(codec, 0, 0, 1)]).is_ok());
    // A PPS of an SPS not there leaves the one before it, and is not it;
    // nor is it where its SPS comes after.
    let early = pps(codec, 0, 5, 1);
    let late = sps(codec, 5, 0, 1);
    assert_eq!(
      offer(core::slice::from_ref(&early)),
      Err(Refusal::Unheld),
      "{codec:?}"
    );
    assert_eq!(
      offer(&[early.clone(), late.clone()]),
      Err(Refusal::Unheld),
      "{codec:?}"
    );
    assert!(offer(&[late, early.clone()]).is_ok(), "{codec:?}");
    // The one before it is held still, for the source that states it again.
    let mut track = Track::new(mp4(codec, false), &held);
    assert!(track.offer(&Offer::of(&[early])).is_ok(), "{codec:?}");
    let restated = Offer::of(core::slice::from_ref(&idr)).with(&held, Reach::Dropped);
    assert!(track.offer(&restated).is_ok(), "{codec:?}");
    let absent = slice(codec, types(codec, Pic::Idr)[0], 5, 9);
    assert_eq!(
      Track::new(mp4(codec, false), &held).offer(&Offer::of(&[absent])),
      Err(Refusal::Unheld)
    );
  }
  let hevc = SetCodec::Hevc;
  let changed = vps(hevc, 0, 2);
  let idr = picture(hevc, Pic::Idr, 9);
  for (units, held) in [
    (vec![changed.clone()], false),
    (vec![changed.clone(), sps(hevc, 0, 0, 1)], false),
    (vec![changed.clone(), pps(hevc, 0, 0, 1)], false),
    (vec![changed, sps(hevc, 0, 0, 1), pps(hevc, 0, 0, 1)], true),
  ] {
    let units = [&units[..], core::slice::from_ref(&idr)].concat();
    let judged = Track::new(mp4(hevc, false), &config(hevc, 1)).offer(&Offer::of(&units));
    assert_eq!(judged.is_ok(), held);
  }
  // VVC's: of a VPS its SPS names, held, changed and absent.
  let vvc = SetCodec::Vvc;
  let named = [vps(vvc, 1, 1), sps(vvc, 0, 1, 1), pps(vvc, 0, 0, 1)];
  let idr = picture(vvc, Pic::Idr, 9);
  for (record, packet, held) in [
    (&named[..], vec![], true),
    (&named[..], vec![vps(vvc, 1, 2)], true),
    (&named[1..], vec![], false),
    (&named[1..], vec![vps(vvc, 1, 1)], true),
  ] {
    let units = [&packet[..], core::slice::from_ref(&idr)].concat();
    let judged = Track::new(mp4(vvc, false), record).offer(&Offer::of(&units));
    assert_eq!(judged.is_ok(), held, "{packet:x?}");
  }
}

/// **A new description is held by the decoders that read it** — of each
/// route, one of other content by side data alone, at a random access point:
/// every decoder where MP4 hands it with its samples; one that reads on
/// where FLV hands it once, and the point is said not to be one to start at,
/// as each after it is; none where VVC's reads its record once, or where
/// none is written, and the picture is refused. The sets in band beside it,
/// where samples hold them, are every decoder's at that point.
///
/// PLANT: VVC's description taken for read; FLV's for every decoder's.
#[test]
fn a_new_description_is_held_by_the_decoders_that_read_it() {
  for &codec in CODECS {
    let (first, second) = (config(codec, 1), config(codec, 2));
    let idr = || picture(codec, Pic::Idr, 9);
    for (readers, reach, alone, later) in [
      (Readers::Every, Reach::New, Ok(false), false),
      (Readers::Onward, Reach::New, Ok(true), true),
      (Readers::None, Reach::New, Err(Refusal::Unheld), true),
      (Readers::Every, Reach::Dropped, Err(Refusal::Unheld), true),
    ] {
      let what = format!("{codec:?} {readers:?} {reach:?}");
      let route = route(codec, false, readers);
      let judged = Track::new(route, &first)
        .offer(&Offer::of(&[idr()]).with(&second, reach))
        .map(|judgment| judgment.unheld);
      assert_eq!(judged, alone, "{what}");

      // In band too: held there; and at the next, which holds none, where
      // the description is.
      let mut track = Track::new(route, &first);
      let both = [&second[..], &[idr()]].concat();
      let judged = track.offer(&Offer::of(&both).with(&second, reach));
      assert_eq!(judged.map(|judgment| judgment.unheld), Ok(false), "{what}");
      let next = track
        .offer(&Offer::of(&[idr()]))
        .expect("read from the start");
      assert_eq!(next.unheld, later, "{what}");
      // Said once since the point.
      let trail = Offer::of(&[picture(codec, Pic::Trail, 1)]);
      assert!(!track.offer(&trail).expect("read on").unheld, "{what}");
    }
    // The description in use again: nothing is read anew.
    let mut track = Track::new(mp4(codec, false), &first);
    let judged = track.offer(&Offer::of(&[idr()]).with(&first, Reach::InUse));
    assert_eq!(judged.map(|judgment| judgment.unheld), Ok(false));
  }
}

/// **A set is left out of a sample only where the description of that sample
/// holds it too**, whatever the decoder took from the one before: of VVC's
/// entry that holds its sets out of band, whose second description gives PPS 1
/// other content, which FFmpeg's decoder never reads. The pictures of PPS 0,
/// the same in both, are written under it; a packet that repeats the first
/// description's PPS 1 is refused, though the decoder holds it; and under the
/// first again, it is written.
///
/// PLANT: the description in use not asked.
#[test]
fn a_set_is_left_to_the_description_of_its_own_sample() {
  let vvc = SetCodec::Vvc;
  let of = |salt| [&config(vvc, 1)[..], &[pps(vvc, 1, 0, salt)]].concat();
  let (first, second) = (of(1), of(2));
  let kind = types(vvc, Pic::Idr)[0];
  let reading = |pps, salt| slice(vvc, kind, pps, salt);
  let repeated = |salt| Offer::of(&[pps(vvc, 1, 0, 1), reading(1, salt)]);
  let started = || {
    let mut track = Track::new(mp4(vvc, true), &first);
    assert!(track.offer(&repeated(1)).is_ok());
    let moved = Offer::of(&[reading(0, 2)]).with(&second, Reach::New);
    assert!(track.offer(&moved).is_ok());
    track
  };
  assert!(started().offer(&Offer::of(&[reading(0, 3)])).is_ok());
  assert_eq!(started().offer(&repeated(3)), Err(Refusal::Changed));
  let back = repeated(3).with(&first, Reach::New);
  assert!(started().offer(&back).is_ok());
}

/// **A decoder that starts at a later random access point holds what the
/// description does, not what a packet before it did.** Sets changed in band
/// and not sent again at the next point are said to be missing there, or at
/// the first picture after it that reads one; sent again, not. A point is
/// one its caller marks, or one its slices show: HEVC's and VVC's IRAP
/// pictures and VVC's GDR ones, each type of them, and no other.
///
/// PLANT: a point shown by its slices alone not taken for one; type 10, or
/// 16 to 18, left out.
#[test]
fn a_point_to_start_at_is_judged_by_the_description() {
  for &codec in CODECS {
    let (first, second) = (config(codec, 1), config(codec, 2));
    let opened = || {
      let mut track = Track::new(mp4(codec, false), &first);
      let changed = [&second[..], &[picture(codec, Pic::Idr, 1)]].concat();
      assert_eq!(
        track
          .offer(&Offer::of(&changed))
          .map(|judgment| judgment.unheld),
        Ok(false)
      );
      track
    };
    for pic in PICS {
      for &kind in types(codec, pic) {
        let offer = Offer::of(&[slice(codec, kind, 0, 2)]);
        let judged = opened().offer(&offer).expect("read from the start");
        let access = pic != Pic::Trail;
        assert_eq!(
          (judged.access, judged.unheld),
          (access, access),
          "{codec:?} {kind}"
        );
        let judged = opened().offer(&offer.clone().key()).expect("marked");
        assert_eq!(
          (judged.access, judged.unheld),
          (true, true),
          "{codec:?} {kind}"
        );
        let again = [&second[..], &offer.units].concat();
        let judged = opened()
          .offer(&Offer::of(&again).key())
          .expect("sent again");
        assert_eq!(
          (judged.access, judged.unheld),
          (true, false),
          "{codec:?} {kind}"
        );
      }
    }
    // The point's own pictures read PPS 1, which nothing changed; one after
    // it PPS 0.
    let mut first = first.clone();
    first.push(sps(codec, 1, 0, 1));
    first.push(pps(codec, 1, 1, 1));
    let mut track = Track::new(mp4(codec, false), &first);
    let changed = [
      sps(codec, 0, 0, 2),
      pps(codec, 0, 0, 2),
      picture(codec, Pic::Trail, 1),
    ];
    assert!(track.offer(&Offer::of(&changed)).is_ok());
    let idr = slice(codec, types(codec, Pic::Idr)[0], 1, 2);
    let unheld = |offered: Result<Judgment, Refusal>| offered.map(|judgment| judgment.unheld);
    assert_eq!(unheld(track.offer(&Offer::of(&[idr]))), Ok(false));
    for said in [true, false] {
      let trail = Offer::of(&[picture(codec, Pic::Trail, 3)]);
      assert_eq!(unheld(track.offer(&trail)), Ok(said), "{codec:?}");
    }
  }
}

/// **A hold ends in two cases only**: the first refused picture again, its
/// sets held, with no other refused between; or an IDR picture whose sets
/// are held — H.264's type 5, HEVC's 19 and 20, VVC's 7 and 8. Every other
/// picture is refused ([`Refusal::Held`]), a CRA, a BLA and a GDR among
/// them, with its sets or without.
///
/// PLANT: each IRAP picture, or a GDR one, ends it; the first again ends it
/// after another was refused; a slice of an IDR picture's beside another's
/// ends it.
#[test]
fn a_hold_ends_at_the_first_refused_picture_or_at_an_idr() {
  for &codec in CODECS {
    for out_of_band in [true, false] {
      let (first, second) = (config(codec, 1), config(codec, 2));
      let route = route(codec, out_of_band, Readers::Every);
      // By side data a sample entry is made of, where samples hold none.
      let whole = |units: Vec<u8>| {
        if out_of_band {
          Offer::of(&[units]).with(&second, Reach::New)
        } else {
          Offer::of(&[&second[..], &[units]].concat())
        }
      };
      let trail = |salt| picture(codec, Pic::Trail, salt);
      // The PPS without its SPS.
      let refused = Offer::of(&[second.last().expect("a PPS").clone(), trail(1)]);
      let refusal = if out_of_band {
        Refusal::Changed
      } else {
        Refusal::Unheld
      };
      let held = || {
        let mut track = Track::new(route, &first);
        let refused = if out_of_band {
          refused.clone()
        } else {
          Offer::of(&[sps(codec, 0, 0, 2), trail(1)])
        };
        assert_eq!(track.offer(&refused), Err(refusal), "{codec:?}");
        assert!(track.0.held());
        track
      };
      // The same again, as it was.
      let what = format!("{codec:?} {out_of_band}");
      let mut track = held();
      assert!(track.offer(&Offer::of(&[trail(2)])).is_err(), "{what}");
      assert_eq!(track.offer(&whole(trail(1))), Err(Refusal::Held), "{what}");
      // Mended, with no other between.
      let mut track = held();
      assert!(track.offer(&whole(trail(1))).is_ok(), "{what}");
      assert!(!track.0.held());
      assert!(track.offer(&Offer::of(&[trail(2)])).is_ok(), "{what}");
      // The caller's own refusal of it is not another's.
      let mut track = held();
      track.refuse(&whole(trail(1)));
      assert!(track.offer(&whole(trail(1))).is_ok(), "{what}");
      // Any other picture, with its sets.
      for pic in PICS {
        for &kind in types(codec, pic) {
          let offered = held().offer(&whole(slice(codec, kind, 0, 7)).key());
          if pic == Pic::Idr {
            assert!(offered.is_ok(), "{what} {kind}");
          } else {
            assert_eq!(offered, Err(Refusal::Held), "{what} {kind}");
          }
        }
      }
      // An IDR picture's slice beside another type's: the second field of
      // H.264's IDR picture, and in the other order, or of the other codecs',
      // no IDR picture.
      let mixed = |kinds: [Pic; 2]| {
        let mut offer = whole(picture(codec, kinds[0], 7));
        offer.units.push(picture(codec, kinds[1], 7));
        held().offer(&offer)
      };
      let after_idr = mixed([Pic::Idr, Pic::Trail]);
      if codec == SetCodec::Avc {
        assert!(after_idr.is_ok(), "{what}");
      } else {
        assert_eq!(after_idr, Err(Refusal::Held), "{what}");
      }
      assert_eq!(mixed([Pic::Trail, Pic::Idr]), Err(Refusal::Held), "{what}");
      // An IDR without them.
      let idr = Offer::of(&[picture(codec, Pic::Idr, 7)]);
      assert!(held().offer(&idr).is_err(), "{what}");
    }
  }
}

/// **An IDR picture ends a hold where every set each of its slices reads is
/// held** (Claude's review of 9672356, 25): the PPS its slices or picture
/// header name, the SPS that PPS names, and the VPS that SPS names — HEVC's
/// always, VVC's where it names one; not where any is missing, a slice names
/// another, no unit names a PPS, or a unit breaks before its name. Of units
/// written by hand, on a route that keeps its sets in band, under a
/// description that holds none.
///
/// PLANT: the first slice's PPS alone asked for; a slice that breaks taken.
#[test]
fn an_idr_picture_ends_a_hold_by_every_set_it_reads() {
  type Case<'a> = (&'a str, Vec<&'a [u8]>, bool);
  let check = |codec: SetCodec, cases: &[Case<'_>]| {
    for (what, units, ends) in cases {
      let units: Vec<Vec<u8>> = units.iter().map(|unit| unit.to_vec()).collect();
      let mut track = Track::new(mp4(codec, false), &[]);
      let lost = Offer::of(&[picture(codec, Pic::Idr, 9)]);
      assert_eq!(track.offer(&lost), Err(Refusal::Unheld), "{codec:?}");
      assert_eq!(
        track.offer(&Offer::of(&units)).is_ok(),
        *ends,
        "{codec:?}: {what}"
      );
    }
  };
  // H.264: SPSs 0 and 1; PPSs 0 and 1, each naming SPS 0; IDR slices of
  // first_mb_in_slice 0 and slice_type 7, reading PPS 0 or 1.
  let (sps0, sps1): (&[u8], &[u8]) = (&[0x67, 0x64, 0, 0x1F, 0x80], &[0x67, 0x64, 0, 0x1F, 0x40]);
  let (pps0, pps1): (&[u8], &[u8]) = (&[0x68, 0xCE], &[0x68, 0x58]);
  let (idr0, idr1): (&[u8], &[u8]) = (&[0x65, 0x88, 0x80], &[0x65, 0x88, 0x40]);
  let (aud, sei): (&[u8], &[u8]) = (&[0x09, 0xF0], &[0x06, 0x05, 0x80]);
  check(
    SetCodec::Avc,
    &[
      ("its sets", vec![sps0, pps0, idr0], true),
      (
        "behind an AUD, an SEI between",
        vec![aud, sps0, pps0, sei, idr0, idr0],
        true,
      ),
      ("of no sets", vec![aud, idr0], false),
      ("its SPS alone", vec![sps0, idr0], false),
      ("its PPS alone", vec![pps0, idr0], false),
      ("a slice reading another PPS", vec![sps0, pps0, idr1], false),
      (
        "two slices, one reading another PPS",
        vec![sps0, pps0, idr0, idr1],
        false,
      ),
      ("that PPS, naming SPS 0", vec![sps0, pps1, idr1], true),
      ("SPS 1 alone", vec![sps1, pps1, idr1], false),
      ("a slice that breaks", vec![sps0, pps0, &[0x65]], false),
      (
        "a later slice that breaks",
        vec![sps0, pps0, idr0, &[0x65]],
        false,
      ),
    ],
  );
  // HEVC: VPSs 0 and 1; an SPS of VPS 0 and identifier 0, of no zeros to
  // escape; PPSs 0 and 1 naming it; IDR slices reading PPS 0 or 1.
  let (vps0, vps1): (&[u8], &[u8]) = (&[0x40, 0x01, 0x0C, 0x01], &[0x40, 0x01, 0x1C, 0x01]);
  let sps: &[u8] = &[
    0x42, 0x01, 0x01, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x5D, 0xA0,
  ];
  let (pps0, pps1): (&[u8], &[u8]) = (&[0x44, 0x01, 0xC0], &[0x44, 0x01, 0x58]);
  let (idr0, idr1): (&[u8], &[u8]) = (&[0x26, 0x01, 0xA0], &[0x26, 0x01, 0x90]);
  let aud: &[u8] = &[0x46, 0x01, 0x50];
  check(
    SetCodec::Hevc,
    &[
      ("its sets", vec![aud, vps0, sps, pps0, idr0], true),
      ("of no VPS", vec![sps, pps0, idr0], false),
      ("of another VPS", vec![vps1, sps, pps0, idr0], false),
      ("of no PPS", vec![vps0, sps, idr0], false),
      ("of no sets", vec![aud, idr0], false),
      (
        "a slice reading another PPS",
        vec![vps0, sps, pps0, idr1],
        false,
      ),
      ("that PPS", vec![vps0, sps, pps1, idr1], true),
      (
        "a later slice that breaks",
        vec![vps0, sps, pps0, idr0, &[0x26, 0x01]],
        false,
      ),
    ],
  );
  // VVC: SPSs of VPS 0 and of VPS 2; VPS 2; PPSs 0 and 1 naming SPS 0;
  // IDR slices holding their picture headers, reading PPS 0 or 1; a
  // picture header unit reading PPS 0, and a slice that holds none. No
  // unit ends in a zero byte, which Annex B's reading takes for a
  // trailing zero.
  let (sps, sps_of_vps): (&[u8], &[u8]) = (&[0, 0x79, 0x00, 0x80], &[0, 0x79, 0x02, 0x80]);
  let vps: &[u8] = &[0, 0x71, 0x20];
  let (pps0, pps1): (&[u8], &[u8]) = (&[0, 0x81, 0x00, 0x08], &[0, 0x81, 0x04, 0x08]);
  let (idr0, idr1): (&[u8], &[u8]) = (&[0, 0x41, 0xC4], &[0, 0x41, 0xC2]);
  let (ph, bare): (&[u8], &[u8]) = (&[0, 0x99, 0x88], &[0, 0x41, 0x40]);
  check(
    SetCodec::Vvc,
    &[
      ("its sets", vec![sps, pps0, idr0], true),
      ("of no sets", vec![idr0], false),
      ("its SPS alone", vec![sps, idr0], false),
      ("a slice reading another PPS", vec![sps, pps0, idr1], false),
      ("that PPS", vec![sps, pps1, idr1], true),
      ("its picture header a unit", vec![sps, pps0, ph, bare], true),
      (
        "its picture header a unit, of no PPS",
        vec![sps, ph, bare],
        false,
      ),
      ("no unit naming a PPS", vec![sps, pps0, bare], false),
      (
        "an SPS naming a VPS not carried",
        vec![sps_of_vps, pps0, idr0],
        false,
      ),
      ("that VPS carried", vec![vps, sps_of_vps, pps0, idr0], true),
      (
        "a later slice that breaks",
        vec![sps, pps0, idr0, &[0, 0x41]],
        false,
      ),
    ],
  );
}

/// **The sets of a held track's source are taken in band, as units of no
/// picture.** Offered alone, the configuration is written, the hold lasting;
/// the IDR after it reads it. Where samples hold none it is refused, and a
/// packet of neither a set nor a picture is, on every route.
///
/// PLANT: the sets alone refused; the sets alone end the hold.
#[test]
fn a_held_track_takes_its_sets_in_band() {
  for &codec in CODECS {
    let (first, second) = (config(codec, 1), config(codec, 2));
    let refused = Offer::of(&[sps(codec, 0, 0, 2), picture(codec, Pic::Trail, 1)]);
    let mut track = Track::new(mp4(codec, false), &first);
    assert_eq!(track.offer(&refused), Err(Refusal::Unheld));
    let delimiter = Offer::of(&[header(
      codec,
      if codec == SetCodec::Avc { 9 } else { 20 + 15 },
    )]);
    assert_eq!(track.offer(&delimiter), Err(Refusal::Held), "{codec:?}");
    assert!(track.offer(&Offer::of(&second)).is_ok(), "{codec:?}");
    assert!(track.0.held());
    let trail = Offer::of(&[picture(codec, Pic::Trail, 2)]);
    assert_eq!(track.offer(&trail), Err(Refusal::Held));
    let idr = Offer::of(&[picture(codec, Pic::Idr, 3)]);
    assert!(track.offer(&idr).is_ok());
    assert!(!track.0.held());

    let mut track = Track::new(mp4(codec, true), &first);
    assert_eq!(track.offer(&refused), Err(Refusal::Changed));
    assert_eq!(track.offer(&Offer::of(&first)), Err(Refusal::Held));
  }
}

/// **A packet refused by any other rule holds the track where the file
/// lacks what it states**: a set or an APS in band, or a configuration
/// beside it, that the decoder does not hold. One that states nothing new
/// loses its own picture alone, and one of no picture loses none.
///
/// PLANT: no hold but after the state's own refusal; a hold after every
/// refusal.
#[test]
fn a_refusal_holds_the_track_where_the_file_lacks_what_it_states() {
  for &codec in CODECS {
    let (first, second) = (config(codec, 1), config(codec, 2));
    let trail = picture(codec, Pic::Trail, 1);
    let after = |offer: &Offer| {
      let mut track = Track::new(mp4(codec, false), &first);
      track.refuse(offer);
      track.0.held()
    };
    let plain = Offer::of(core::slice::from_ref(&trail));
    assert!(!after(&plain));
    assert!(!after(&plain.clone().with(&first, Reach::InUse)));
    assert!(!after(&Offer::of(
      &[&first[..], core::slice::from_ref(&trail)].concat()
    )));
    assert!(!after(&Offer::of(&second)));
    assert!(after(&plain.with(&second, Reach::New)), "{codec:?}");
    assert!(
      after(&Offer::of(&[&second[..], &[trail]].concat())),
      "{codec:?}"
    );
  }
  let vvc = SetCodec::Vvc;
  let mut record = config(vvc, 1);
  record.push(aps(false, 0, 7, 1));
  for (salt, held) in [(1, false), (2, true)] {
    let mut track = Track::new(mp4(vvc, false), &record);
    track.refuse(&Offer::of(&[
      aps(false, 0, 7, salt),
      picture(vvc, Pic::Trail, 1),
    ]));
    assert_eq!(track.0.held(), held, "{salt}");
  }
}

/// **The record's APS is written before a picture that lacks it, and only
/// where it is what the source states**: before the first picture, and at
/// each random access point; not where the packet holds a prefix APS of its
/// key, but where it holds a suffix one, which comes after the picture; not
/// in a packet of no picture; never one of a reserved type. Replaced in band
/// by another content, prefix or suffix, it is copied no more, and each
/// point after that holds none is said to lack it; restored, it is copied
/// again.
///
/// PLANT: a suffix APS of the packet's taken for the picture's; the copy taken
/// for the one held after it; a replaced APS copied; a replaced APS unsaid.
#[test]
fn the_records_aps_is_copied_only_where_it_is_what_is_stated() {
  let vvc = SetCodec::Vvc;
  // Under Miri, one key of a type decoders read and one of a reserved type,
  // on one route.
  let few = cfg!(miri);
  for params in (0..8).filter(|params| !few || matches!(params, 2 | 7)) {
    for id in [0, 7, 31].into_iter().take(if few { 1 } else { 3 }) {
      let key = params * 32 + id;
      let bit = if params <= 2 { 1_u128 << key } else { 0 };
      let mut record = config(vvc, 1);
      record.push(aps(false, params, id, 1));
      let idr = |salt| picture(vvc, Pic::Idr, salt);
      let trail = |salt| picture(vvc, Pic::Trail, salt);
      for route in [
        mp4(vvc, true),
        mp4(vvc, false),
        route(vvc, false, Readers::None),
      ]
      .into_iter()
      .take(if few { 1 } else { 3 })
      {
        let mut track = Track::new(route, &record);
        let mut offer = |units: &[Vec<u8>]| {
          let judgment = track.offer(&Offer::of(units)).expect("written");
          (judgment.copies, judgment.unheld)
        };
        let what = format!("{params} {id} {route:?}");
        // A packet of no picture, then the first picture, and the next.
        assert_eq!(offer(&[header(vvc, 20)]), (0, false), "{what}");
        assert_eq!(offer(&[trail(1)]), (bit, false), "{what}");
        assert_eq!(offer(&[trail(2)]), (0, false), "{what}");
        assert_eq!(offer(&[idr(3)]), (bit, false), "{what}");
        // Its own, of either kind, at a point.
        let own = |suffix, salt| aps(suffix, params, id, salt);
        assert_eq!(offer(&[own(false, 1), idr(4)]), (0, false), "{what}");
        assert_eq!(offer(&[idr(5), own(true, 1)]), (bit, false), "{what}");
        // A suffix one of other content is the one held after the point.
        assert_eq!(offer(&[idr(13), own(true, 2)]), (bit, false), "{what}");
        assert_eq!(offer(&[trail(14)]), (0, false), "{what}");
        assert_eq!(offer(&[own(false, 1), trail(15)]), (0, false), "{what}");
        // Replaced, by either kind.
        for suffix in [false, true] {
          let replaced = if suffix {
            [trail(6), own(true, 2)]
          } else {
            [own(false, 2), trail(6)]
          };
          assert_eq!(offer(&replaced), (0, false), "{what}");
          assert_eq!(offer(&[trail(7)]), (0, false), "{what}");
          for salt in [8, 9] {
            assert_eq!(offer(&[idr(salt)]), (0, bit != 0), "{what} {suffix}");
          }
          assert_eq!(offer(&[own(false, 2), idr(10)]), (0, false), "{what}");
          // Restored.
          assert_eq!(offer(&[own(false, 1), trail(11)]), (0, false), "{what}");
          assert_eq!(offer(&[idr(12)]), (bit, false), "{what}");
        }
      }
    }
  }
}

/// **An APS only packets held, in band, is not known to be read at a later
/// point that does not repeat it**: which is said of the point, and not that
/// it lacks one. Not of the point that holds a prefix APS of its key, nor of a
/// picture that is no point, nor of one of no such APS before it.
///
/// PLANT: said at no point; at every picture; of one the packet holds; a
/// suffix APS of the point's taken for its own; one of the record's said so.
#[test]
fn an_aps_only_packets_held_is_not_known_to_be_read_at_a_point() {
  let vvc = SetCodec::Vvc;
  let mut record = config(vvc, 1);
  record.push(aps(false, 0, 0, 1));
  for route in [mp4(vvc, true), route(vvc, false, Readers::None)] {
    let mut track = Track::new(route, &record);
    let mut offer = |units: &[Vec<u8>]| {
      let judgment = track.offer(&Offer::of(units)).expect("written");
      (judgment.unread, judgment.unheld)
    };
    let (none, unread) = ((false, false), (true, false));
    let pic = |pic, salt| picture(vvc, pic, salt);
    assert_eq!(offer(&[pic(Pic::Idr, 1)]), none);
    assert_eq!(offer(&[aps(false, 0, 1, 1), pic(Pic::Idr, 2)]), none);
    assert_eq!(offer(&[pic(Pic::Trail, 3)]), none);
    for (salt, point) in [(4, Pic::Idr), (5, Pic::Cra), (6, Pic::Gdr)] {
      assert_eq!(offer(&[pic(point, salt)]), unread, "{point:?}");
    }
    assert_eq!(offer(&[aps(false, 0, 1, 1), pic(Pic::Idr, 7)]), none);
    assert_eq!(offer(&[pic(Pic::Idr, 8), aps(true, 0, 1, 1)]), unread);
    // A packet of no picture is no point of one.
    let alone = Offer {
      key: true,
      ..Offer::of(&[header(vvc, 20)])
    };
    assert!(track.offer(&alone).is_ok_and(|judgment| !judgment.unread));
  }
}

/// **An APS a refused packet held is lost until a packet brings it**: the
/// IDR picture that ends the hold is written, and said to lack it; with it,
/// it is not. The first refused picture again, without it, ends no hold.
///
/// PLANT: the lost APS unsaid; the first again taken without it.
#[test]
fn an_aps_of_a_refused_packet_is_lost_until_it_comes_again() {
  let vvc = SetCodec::Vvc;
  let record = config(vvc, 1);
  let trail = picture(vvc, Pic::Trail, 1);
  let idr = picture(vvc, Pic::Idr, 2);
  let lost = aps(false, 0, 4, 1);
  let held = || {
    let mut track = Track::new(mp4(vvc, true), &record);
    let changed = [sps(vvc, 0, 0, 2), lost.clone(), trail.clone()];
    assert_eq!(track.offer(&Offer::of(&changed)), Err(Refusal::Changed));
    track
  };
  let offered = |units: &[Vec<u8>]| held().offer(&Offer::of(units)).map(|judged| judged.unheld);
  let sets = &record[..];
  assert_eq!(offered(core::slice::from_ref(&trail)), Err(Refusal::Unheld));
  assert_eq!(
    offered(&[sets, core::slice::from_ref(&trail)].concat()),
    Err(Refusal::Held)
  );
  let whole = [sets, &[lost.clone(), trail.clone()]].concat();
  assert_eq!(offered(&whole), Ok(false));
  assert_eq!(
    offered(&[sets, core::slice::from_ref(&idr)].concat()),
    Ok(true)
  );
  assert_eq!(offered(&[sets, &[lost.clone(), idr]].concat()), Ok(false));
}

/// **A configuration other than the description in use states every set**:
/// the picture that reads one it leaves out is refused, and the IDR picture
/// of no sets after it too, though the decoder still holds the set the file
/// gave — until a packet states it again. One that holds no set at all states
/// none, and the description in use, brought again, what it held.
///
/// PLANT: the sets a configuration leaves out stated as they were; a
/// configuration of no set taken to leave out every one.
#[test]
fn a_configuration_states_the_sets_it_leaves_out_to_be_read_no_more() {
  for &codec in CODECS {
    for out_of_band in [false, true] {
      let first = config(codec, 1);
      let mut other = first.clone();
      *other.last_mut().expect("a PPS") = pps(codec, 1, 0, 1);
      let what = format!("{codec:?} {out_of_band}");
      let idr = |salt| Offer::of(&[picture(codec, Pic::Idr, salt)]);
      let mut track = Track::new(mp4(codec, out_of_band), &first);
      let refused = idr(1).with(&other, Reach::New);
      assert_eq!(track.offer(&refused), Err(Refusal::Unheld), "{what}");
      assert_eq!(track.offer(&idr(2)), Err(Refusal::Unheld), "{what}");
      let whole = [&first[..], &idr(3).units].concat();
      assert!(track.offer(&Offer::of(&whole)).is_ok(), "{what}");

      for (record, reach) in [
        (&[][..], Reach::New),
        (&[][..], Reach::Dropped),
        (&first[..], Reach::InUse),
      ] {
        let mut track = Track::new(mp4(codec, out_of_band), &first);
        track.refuse(&idr(1).with(record, reach));
        assert!(track.offer(&idr(2)).is_ok(), "{what} {reach:?}");
      }
    }
  }
}

/// **What a configuration no record is made of states is not known**, so no
/// picture after it is written until the sets it reads are stated again: in
/// band, or by a configuration that is read.
///
/// PLANT: an unread configuration taken for none.
#[test]
fn an_unread_configuration_leaves_no_set_known() {
  for &codec in CODECS {
    let first = config(codec, 1);
    let bytes = annex_b(&[picture(codec, Pic::Idr, 1)]);
    let packet = Packet {
      bytes: &bytes,
      key: true,
    };
    let mut track = Track::new(mp4(codec, false), &first);
    let unread = || Some(Brought::<core::iter::Empty<&[u8]>>::Unread);
    assert_eq!(track.0.judge(packet, unread()), Err(Refusal::Unheld));
    track.0.refused(packet, unread(), true);
    assert!(track.0.held());
    let idr = |salt| picture(codec, Pic::Idr, salt);
    assert_eq!(track.offer(&Offer::of(&[idr(2)])), Err(Refusal::Unheld));
    let whole = [&first[..], &[idr(3)]].concat();
    assert!(track.offer(&Offer::of(&whole)).is_ok());
    assert!(track.offer(&Offer::of(&[idr(4)])).is_ok());
  }
}

/// **A description this state was not told of is judged by nothing**: no
/// packet under it is held for, until one brings a configuration that is
/// read, which ends the not knowing — or holds the track, where that packet
/// is refused, what its source's pictures read being in no description the
/// file holds. Of a configuration that is not read, whether its packet holds
/// a picture is not known either, and the known track is held.
///
/// PLANT: a refused packet's unread configuration holding a track whose
/// description is not known; one of no unit that is read holding none.
#[test]
fn a_track_of_an_unknown_description_is_judged_once_one_is_read() {
  for &codec in CODECS {
    let (first, second) = (config(codec, 1), config(codec, 2));
    let bytes = annex_b(&[picture(codec, Pic::Idr, 4)]);
    // Behind their lengths, as a configuration that is a record has them.
    for bytes in [&bytes[..], &[0, 0, 0, 2, 0x55, 0x55]] {
      let packet = Packet { bytes, key: true };
      let unread = || Some(Brought::<core::iter::Empty<&[u8]>>::Unread);
      let mut unknown = HeldSets::unknown(mp4(codec, true));
      unknown.refused(packet, NONE, false);
      unknown.refused(packet, unread(), false);
      assert!(!unknown.held(), "{codec:?}");
      let mut known = HeldSets::new(mp4(codec, true), first.iter().map(Vec::as_slice));
      known.refused(packet, NONE, false);
      assert!(!known.held(), "{codec:?}: nothing lost but the picture");
      known.refused(packet, unread(), false);
      assert!(known.held(), "{codec:?}");
    }
    // One that is read, refused by another rule, then offered again: VVC's
    // decoder holds its first record yet, which is not known.
    let mut track = Track(HeldSets::unknown(mp4(codec, true)));
    let offer = Offer::of(&[picture(codec, Pic::Idr, 4)]).with(&second, Reach::New);
    track.refuse(&offer);
    assert!(track.0.held(), "{codec:?}");
    let readers = track.0.route().readers;
    assert_eq!(track.offer(&offer).is_ok(), readers == Readers::Every);
    assert_eq!(track.0.held(), readers != Readers::Every, "{codec:?}");
    // And one forgotten again is judged by nothing.
    let mut forgot = HeldSets::new(mp4(codec, true), first.iter().map(Vec::as_slice));
    forgot.forget();
    forgot.refused(
      Packet {
        bytes: &bytes,
        key: true,
      },
      NONE,
      false,
    );
    assert!(!forgot.held(), "{codec:?}");
  }
}

// ---------------------------------------------------------------------------
//  The model
// ---------------------------------------------------------------------------

/// What a decoder holds, kept as its sets' bytes: FFmpeg's, modelled apart
/// from the state.
#[derive(Debug, Clone, Default)]
struct Decoder {
  sets: BTreeMap<(u8, u8), Vec<u8>>,
  apss: BTreeMap<u32, Vec<u8>>,
}

/// What a picture is decoded by: its PPS, its SPS and its VPS, and the APS
/// it reads; `None` of one that is missing.
type Reading = (Vec<Option<Vec<u8>>>, Option<Vec<u8>>);

impl Decoder {
  fn kind(set: SetRef) -> u8 {
    match set.kind {
      UnitKind::Pps => 0,
      UnitKind::Sps => 1,
      UnitKind::Vps => 2,
      _ => 3,
    }
  }

  fn named(codec: SetCodec, unit: &[u8]) -> Option<(u8, u8)> {
    let set = codec.named_by(unit).expect("a unit that reads")?;
    Some((Self::kind(set), set.id))
  }

  fn take(&mut self, codec: SetCodec, unit: &[u8], from_packet: bool) {
    if let Some(set) = codec.set_of(unit) {
      let at = (Self::kind(set), set.id);
      let named = Self::named(codec, unit);
      let asks = at.0 == 0 || (at.0 == 1 && codec == SetCodec::Hevc);
      if asks && !named.is_some_and(|named| self.sets.contains_key(&named)) {
        return;
      }
      if self.sets.get(&at).is_some_and(|held| held == unit) {
        return;
      }
      let mut dropped = vec![at];
      while let Some(gone) = dropped.pop() {
        self.sets.remove(&gone);
        let named_by: Vec<_> = self
          .sets
          .iter()
          .filter(|(at, held)| {
            (at.0 == 0 || codec == SetCodec::Hevc) && Self::named(codec, held) == Some(gone)
          })
          .map(|(&at, _)| at)
          .collect();
        dropped.extend(named_by);
      }
      self.sets.insert(at, unit.to_vec());
    } else if let (true, Some(key)) = (from_packet, aps_key(unit)) {
      self.apss.insert(key, unit[2..].to_vec());
    }
  }

  /// What the picture of `slice`, which reads the APS `aps`, is decoded by.
  fn read(&self, codec: SetCodec, slice: &[u8], aps: Option<u32>) -> Reading {
    let mut sets = Vec::new();
    let mut next = Self::named(codec, slice);
    while let Some(at) = next {
      let held = self.sets.get(&at).cloned();
      next = held.as_ref().and_then(|unit| Self::named(codec, unit));
      sets.push(held);
    }
    (sets, aps.and_then(|key| self.apss.get(&key).cloned()))
  }
}

/// A packet of the file: the description in use at it, its units, and what
/// its picture was coded with.
struct Written {
  description: usize,
  units: Vec<Vec<u8>>,
  picture: Option<(Vec<u8>, Option<u32>, Reading)>,
  access: bool,
  unheld: bool,
  unread: bool,
  /// Whether the file lost a picture it may refer to.
  after_loss: bool,
}

/// A source of `Rng`'s choices.
struct Rng(u64);

impl Rng {
  fn below(&mut self, most: u64) -> u64 {
    self.0 ^= self.0 << 13;
    self.0 ^= self.0 >> 7;
    self.0 ^= self.0 << 17;
    (self.0 >> 11) % most
  }

  fn chance(&mut self, of: u64) -> bool {
    self.below(of) == 0
  }
}

/// **Every picture is decoded by the sets it was coded with, from the start
/// and from every point advertised, or the file says not**: of random
/// streams on every route — sets and APSs changed in band, by side data, by
/// both, in part, stale, at any picture, refused packets offered again or
/// dropped, and packets refused by another rule — the file is read by
/// decoders modelled apart from the state, which keep the bytes themselves.
/// From the start no picture is ever decoded by another set. From a point,
/// the pictures up to the next are decoded by theirs, or one of them was
/// said not to be. No picture but an IDR follows one that was lost to a
/// change of sets. And the state is no stricter than that: each refusal is of
/// a picture that would be decoded by another set — or by one its description
/// has no more, or by one a configuration restates after a refused packet
/// held another — and each point said to lack a set lacks it.
///
/// PLANT: any of the decisions by another condition.
#[test]
fn every_picture_is_decoded_by_the_sets_it_was_coded_with() {
  let mut outcomes = BTreeMap::<String, [u32; 4]>::new();
  for &codec in CODECS {
    for (out_of_band, readers, dropped) in [
      (true, mp4(codec, true).readers, false),
      (false, mp4(codec, false).readers, false),
      (
        false,
        if codec == SetCodec::Vvc {
          Readers::None
        } else {
          Readers::Onward
        },
        false,
      ),
      (false, Readers::Every, true),
    ] {
      let route = route(codec, out_of_band, readers);
      for seed in 1..=if cfg!(miri) { 1 } else { 200_u64 } {
        let what = format!("{codec:?} {route:?} {dropped} {seed}");
        let counts = outcomes.entry(format!("{route:?} {dropped}")).or_default();
        model(
          route,
          dropped,
          &mut Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)),
          &what,
          counts,
        );
      }
    }
  }
  // Under Miri, one short stream a route: the state's walk, not the model's
  // word.
  if cfg!(miri) {
    return;
  }
  for (route, [written, refused, resumed, said]) in &outcomes {
    assert!(
      *written > 1000 && *refused > 100,
      "{route}: {written}, {refused}"
    );
    assert!(*resumed > 40, "{route}: {resumed} holds ended");
    // Where every decoder reads the description and samples hold no set, no
    // point lacks one.
    let none = route.contains("out_of_band: true, readers: Every");
    assert_eq!(*said == 0, none, "{route}: {said} points said");
  }
}

/// One stream of the model's, of `rng`'s choosing.
fn model(route: Route, dropped: bool, rng: &mut Rng, what: &str, counts: &mut [u32; 4]) {
  let codec = route.codec;
  let vvc = codec == SetCodec::Vvc;
  let vps_id = u64::from(vvc);
  // The encoder's sets: two SPSs and three PPSs of them, a VPS, two APSs.
  let build = |salts: &[u8; 8]| -> Vec<Vec<u8>> {
    let mut units = Vec::new();
    if codec != SetCodec::Avc {
      units.push(vps(codec, vps_id, salts[0]));
    }
    units.push(sps(codec, 0, vps_id, salts[1]));
    units.push(sps(codec, 1, vps_id, salts[2]));
    for (id, of) in [(0, 0), (1, 1), (2, 0)] {
      units.push(pps(codec, id, of, salts[3 + id as usize]));
    }
    units
  };
  let aps_of = |salts: &[u8; 8], id: u64, suffix| aps(suffix, 0, id, salts[6 + id as usize]);
  let mut salts = [1_u8; 8];
  let record_of = |salts: &[u8; 8], apss: bool| {
    let mut record = build(salts);
    if vvc && apss {
      record.push(aps_of(salts, 0, false));
    }
    record
  };

  let first = record_of(&salts, true);
  let mut descriptions = vec![first.clone()];
  let mut in_use = 0;
  let mut track = Track::new(route, &first);
  // What a picture is coded with: the encoder's sets and APSs as it is
  // coded, whatever became of the packets that held them.
  let coding = |salts: &[u8; 8], coded: &[u8], aps: Option<u32>| -> Reading {
    let mut encoder = Decoder::default();
    for unit in build(salts) {
      encoder.take(codec, &unit, true);
    }
    for id in 0..2 {
      encoder.take(codec, &aps_of(salts, id, false), true);
    }
    encoder.read(codec, coded, aps)
  };
  // Whether the second APS, which no record holds, was sent.
  let mut sent = false;
  let mut file: Vec<Written> = Vec::new();
  // The sets refused packets held, which no configuration is newer than.
  let mut told = BTreeMap::new();
  // The sets the last configuration of another description left out, and no
  // packet has brought since: the source states none of them.
  let mut omitted = BTreeSet::new();
  // The decoder that reads it from its start, and one that takes a new
  // description in place of what it held, as the state does: no sample may
  // read a set its description has no more.
  let mut reader = Decoder::default();
  for unit in &first {
    reader.take(codec, unit, false);
  }
  let mut strict = reader.clone();
  let mut lost = false;
  let mut refused: Option<(Offer, Vec<u8>, Option<u32>, [u8; 8])> = None;

  for at in 0..if cfg!(miri) { 8 } else { 24_u8 } {
    // The first refused picture again, whole.
    let again = refused.take().filter(|_| rng.chance(2));
    let (mut offer, coded, reads_aps, coded_by) = if let Some((offer, coded, aps, by)) = again {
      let mut units = offer.units.clone();
      if !route.out_of_band {
        units = [&build(&by)[..], &units].concat();
      }
      if vvc {
        units.insert(0, aps_of(&by, 0, false));
        if sent {
          units.insert(0, aps_of(&by, 1, false));
        }
      }
      let offer = Offer {
        units,
        key: offer.key,
        record: (route.out_of_band || rng.chance(2)).then(|| (record_of(&by, false), Reach::New)),
      };
      (offer, coded, aps, by)
    } else {
      let choices: &[Pic] = match codec {
        SetCodec::Avc => &[Pic::Idr, Pic::Trail, Pic::Trail],
        SetCodec::Hevc => &[
          Pic::Idr,
          Pic::Cra,
          Pic::Bla,
          Pic::Trail,
          Pic::Trail,
          Pic::Trail,
        ],
        SetCodec::Vvc => &[
          Pic::Idr,
          Pic::Cra,
          Pic::Gdr,
          Pic::Trail,
          Pic::Trail,
          Pic::Trail,
        ],
      };
      let pic = choices[rng.below(choices.len() as u64) as usize];
      let kinds = types(codec, pic);
      let kind = kinds[rng.below(kinds.len() as u64) as usize];
      let coded = slice(codec, kind, rng.below(3), at);
      // A change, and how it comes.
      let old = salts;
      let changes = rng.chance(5);
      if changes {
        for _ in 0..1 + rng.below(3) {
          let which = rng.below(6) as usize;
          // A content of before, at times.
          salts[which] = 1 + rng.below(3) as u8;
        }
      }
      let mut units = Vec::new();
      let mut record = None;
      let sets = build(&salts);
      match rng.below(7) {
        // In band; both; side data only; incomplete, in band and beside it;
        // stale beside it; not at all.
        0 if changes => units = sets,
        1 if changes => {
          units = sets;
          record = Some(record_of(&salts, rng.chance(2)));
        }
        2 | 3 if changes => record = Some(record_of(&salts, rng.chance(2))),
        4 if changes => {
          // One left out, which the encoder then left as it was.
          units = sets;
          let left = rng.below(units.len() as u64) as usize;
          units.remove(left);
          let which = left + usize::from(codec == SetCodec::Avc);
          salts[which] = old[which];
        }
        5 if changes => {
          units = sets;
          record = Some(record_of(&old, false));
        }
        _ if changes => salts = old,
        0 => units = sets,
        _ => {}
      }
      if let Some(record) = &mut record
        && rng.chance(6)
      {
        // A PPS left out.
        let pps = record.iter().position(|unit| {
          codec
            .set_of(unit)
            .is_some_and(|set| set.kind == UnitKind::Pps)
        });
        record.remove(pps.expect("a PPS"));
        if units.is_empty() {
          salts[3] = old[3];
        }
      }
      let mut by = salts;
      let mut reads_aps = None;
      let mut suffix = None;
      if vvc {
        for id in 0..2_u64 {
          let key = 6 + id as usize;
          if rng.chance(6) {
            salts[key] = 1 + rng.below(2) as u8;
            units.push(aps_of(&salts, id, false));
            sent |= id == 1;
          }
        }
        by = salts;
        reads_aps = rng.chance(2).then(|| rng.below(1 + u64::from(sent)) as u32);
        if rng.chance(10) {
          salts[6] = 1 + rng.below(2) as u8;
          suffix = Some(aps_of(&salts, 0, true));
        }
      }
      units.push(coded.clone());
      units.extend(suffix);
      let offer = Offer {
        units,
        key: rng.chance(8),
        record: record.map(|record| (record, Reach::New)),
      };
      (offer, coded, reads_aps, by)
    };
    let reading = coding(&coded_by, &coded, reads_aps);

    // The container's part of it.
    if let Some((record, reach)) = &mut offer.record {
      *reach = if dropped {
        Reach::Dropped
      } else if descriptions[in_use] == *record {
        Reach::InUse
      } else {
        Reach::New
      };
    }
    if let Some((record, reach)) = &offer.record {
      let held = |unit: &Vec<u8>| codec.set_of(unit).map(|set| (Decoder::kind(set), set.id));
      let listed: BTreeSet<_> = record.iter().filter_map(held).collect();
      if *reach != Reach::InUse {
        omitted.extend(build(&salts).iter().filter_map(held));
      }
      omitted.retain(|set| !listed.contains(set));
    }
    for unit in &offer.units {
      if let Some(set) = codec.set_of(unit) {
        omitted.remove(&(Decoder::kind(set), set.id));
      }
    }
    if rng.chance(25) {
      // Another rule's refusal, the packet dropped.
      let held = track.0.held();
      track.refuse(&offer);
      for unit in &offer.units {
        if let Some(set) = codec.set_of(unit) {
          told.insert((Decoder::kind(set), set.id), unit.clone());
        }
      }
      lost |= track.0.held();
      if !held && track.0.held() {
        refused = Some((offer, coded, reads_aps, coded_by));
      }
      continue;
    }
    let was_held = track.0.held();
    let idr = types(codec, Pic::Idr)
      .iter()
      .any(|&kind| coded[..header(codec, kind).len()] == header(codec, kind));
    // What each would make of it, written.
    let mut description = &descriptions[in_use];
    let mut next = [reader.clone(), strict.clone()];
    if let Some((record, Reach::New)) = &offer.record {
      description = record;
      if route.readers != Readers::None {
        next[1] = Decoder::default();
        for unit in record {
          for next in &mut next {
            next.take(codec, unit, false);
          }
        }
      }
    }
    let mut decoded = None;
    for unit in &offer.units {
      if *unit == coded {
        decoded = Some(next[1].read(codec, &coded, None).0);
      }
      if !route.out_of_band || codec.set_of(unit).is_none() {
        for next in &mut next {
          next.take(codec, unit, true);
        }
      }
    }
    let described = |unit: &Vec<u8>| description.contains(unit);
    match track.offer(&offer) {
      Err(refusal) => {
        counts[1] += 1;
        // Not refused but where it would be decoded by another set, or one
        // its description has not.
        let read = decoded.as_ref() == Some(&reading.0);
        let its_own = |unit: &&Vec<u8>| codec.set_of(unit).is_some();
        match refusal {
          Refusal::Changed => assert!(
            !offer.units.iter().filter(its_own).all(|unit| {
              described(unit) && (route.readers != Readers::None || descriptions[0].contains(unit))
            }),
            "{what}: {at}: its sets are the description's, and the decoder's"
          ),
          Refusal::Unheld => assert!(
            !read
              || (route.out_of_band && !reading.0.iter().flatten().all(described))
              || reading.0.iter().flatten().any(|unit| {
                let set = codec.set_of(unit).expect("a set");
                let set = (Decoder::kind(set), set.id);
                omitted.contains(&set) || told.get(&set).is_some_and(|told| told != unit)
              }),
            "{what}: {at}: the decoder holds what it reads"
          ),
          Refusal::Held => assert!(was_held && !idr, "{what}: {at}: an IDR picture"),
        }
        for unit in &offer.units {
          if let Some(set) = codec.set_of(unit) {
            told.insert((Decoder::kind(set), set.id), unit.clone());
          }
        }
        if !was_held {
          assert!(
            track.0.held(),
            "{what}: a refusal by its sets holds the track"
          );
          refused = Some((offer, coded, reads_aps, coded_by));
        }
        lost = true;
      }
      Ok(judgment) => {
        counts[0] += 1;
        counts[2] += u32::from(was_held);
        counts[3] += u32::from(judgment.unheld);
        if let Some((record, Reach::New)) = &offer.record {
          descriptions.push(record.clone());
          in_use = descriptions.len() - 1;
        }
        let mut units: Vec<Vec<u8>> = descriptions[in_use]
          .iter()
          .filter(|unit| aps_key(unit).is_some_and(|key| judgment.copies >> key & 1 == 1))
          .cloned()
          .collect();
        assert_eq!(units.len() as u32, judgment.copies.count_ones(), "{what}");
        let own: Vec<Vec<u8>> = offer
          .units
          .iter()
          .filter(|unit| !route.out_of_band || codec.set_of(unit).is_none())
          .cloned()
          .collect();
        assert_eq!(judgment.len, lengths(&own), "{what}");
        units.extend(own);
        let first_again = was_held && !idr;
        if was_held {
          lost = false;
        }
        [reader, strict] = next;
        told.retain(|_, unit| !descriptions[in_use].contains(unit) && !units.contains(unit));
        file.push(Written {
          description: in_use,
          units,
          picture: Some((coded, reads_aps, reading)),
          access: judgment.access,
          unheld: judgment.unheld,
          unread: judgment.unread,
          after_loss: lost && !idr && !first_again,
        });
      }
    }
  }

  // Whether each packet's point, or a picture since it, was said to lack.
  let mut said = vec![false; file.len()];
  let mut from = 0;
  for at in 0..=file.len() {
    if at == file.len() || file[at].access {
      let lacks = file[from..at].iter().any(|written| written.unheld);
      said[from..at].fill(lacks);
      from = at;
    }
  }

  // The file read: from its start, and from each point.
  let starts = core::iter::once(0).chain((0..file.len()).filter(|&at| file[at].access));
  for (nth, start) in starts.enumerate() {
    let sought = nth > 0;
    let mut decoder = Decoder::default();
    for unit in &descriptions[0] {
      decoder.take(codec, unit, false);
    }
    let mut description = 0;
    let end = if sought {
      (start + 1..file.len())
        .find(|&at| file[at].access)
        .unwrap_or(file.len())
    } else {
      file.len()
    };
    if sought && route.readers == Readers::Onward {
      // The sequence header before the point was not read.
      description = file[start].description;
    }
    for (written, said) in file[start..end].iter().zip(&said[start..end]) {
      if written.description != description {
        description = written.description;
        if route.readers != Readers::None {
          for unit in &descriptions[description] {
            decoder.take(codec, unit, false);
          }
        }
      }
      for unit in &written.units {
        if let Some((coded, aps, reading)) = &written.picture
          && unit == coded
        {
          assert!(!written.after_loss, "{what}: a picture after a lost one");
          let (sets, aps_read) = decoder.read(codec, coded, *aps);
          // From the start its sets are its own whatever is said; an APS
          // only ever in band, and not sent again, is said of the point not to
          // be known.
          let only_in_band = sought && *aps == Some(1) && file[start].unread;
          let sets_right = sets == reading.0 || (sought && *said);
          // One its description has no more, and only the file's first does,
          // is lacked too.
          let described = reading
            .0
            .iter()
            .flatten()
            .all(|unit| descriptions[description].contains(unit));
          assert!(
            !written.unheld || codec == SetCodec::Vvc || sets != reading.0 || !described || !sought,
            "{what}: from {start}: said to lack what it holds"
          );
          assert!(
            sets_right && (aps_read == reading.1 || only_in_band || *said),
            "{what}: from {start}: decoded by {sets:x?} {aps_read:x?}, coded with {reading:x?}"
          );
        }
        decoder.take(codec, unit, true);
      }
    }
  }
}
