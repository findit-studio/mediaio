//! **L277 — what a file's readers decode is what its source coded, in every
//! container, however a parameter set changes** (Codex final review of
//! bebd091, 101 to 107; findit-studio/mediaio#94).
//!
//! One law over a product, not a case a finding. Each cell is one track:
//! two streams of one encoder and one source, A and B, of one SPS and two
//! PPSs of other chroma offsets and one identifier, so that a picture decoded
//! by the other's PPS is a whole picture, wrong, and nothing in the file says
//! so. The track states A's configuration and A's pictures come first; then B
//! takes over:
//!
//! - **codec and road**: H.264 under `avc1`, `avc3` and no tag, HEVC under
//!   `hvc1`, `hev1` and no tag, VVC under `vvc1`, `vvi1` and no tag; MOV, for
//!   the first two; Matroska; FLV ([`roads_of`]);
//! - **how the change arrives** ([`Way`]);
//! - **what happened before it** ([`Before`]);
//! - **the picture that resumes**, B's first one offered to be written
//!   ([`Resume`]);
//! - **the APS its pictures read**, of VVC ([`Filter`]).
//!
//! # What is expected, and of whom
//!
//! Not of the writer. The generator knows what each picture was coded with,
//! so it writes the raw stream that says it: every set in band, where it
//! changes ([`raw`]). FFmpeg's decoder reads that stream from its start, and
//! again from each random access point, the sets in force there before it.
//! Those two decodes are the expectation: of each picture its time, its
//! dimensions, its bytes and its side data ([`Shown`]).
//!
//! Every packet is offered; one that is refused is dropped, and the caller
//! goes on. Then:
//!
//! - the file holds a packet of each taken, at its times, and each is a sample
//!   its entry may hold ([`sampled`]): read of the file, unit by unit, none of a
//!   type the entry it is of forbids there, written out here by hand from
//!   ISO/IEC 14496-15 ([`forbidden`]), and every other unit of the packet
//!   offered, its sets among them where the entry holds them in band (Codex
//!   final review of 8d58d67, 203);
//! - read from its start, it gives each picture taken as the raw stream gives
//!   it, and no other;
//! - sought to each key it advertises, it gives from there what the raw stream
//!   gives from there — or the report names that key
//!   (`Uncarried::RandomAccess`), and then what it gives is something else:
//!   a name for nothing is a failure too;
//! - which packets are taken, and which keys are named, is what the rulings
//!   say of the cell's axes ([`foretold`]), so that a writer that refuses
//!   everything fails too;
//! - and no picture is said to may read a refused one
//!   (`Uncarried::ReferencesRefused`): each that is refused here takes its sets
//!   with it, so that the track is held until none can (L288 has the others).
//!
//! # Tracks whose records their source states
//!
//! The same cells, offered as a demuxer hands a file that is copied
//! ([`Road::given`]): the record, and each picture's units behind their lengths
//! (Codex final review of 8d58d67, 202). Two things are otherwise. A sample is
//! the packet offered, byte for byte, whatever its entry says of its sets: that
//! is the law of such a track, and [`forbidden`] is not asked of it. And what a
//! picture was coded with is what the source's own decoder has it read
//! ([`given`]): a configuration beside a packet is read there, after all before
//! it, so that one of A's restated beside B's pictures has them read A's PPS, in
//! the source as in the file. Two ways no file that is copied is of: a
//! configuration no record is made of ([`Way::Partial`]), and one that lacks
//! the PPS its pictures read ([`Way::Elsewhere`]), which a description and its
//! samples hold between them (ISO/IEC 14496-15). Nor
//! is VVC's of an APS in the record alone, or replaced, here: FFmpeg's decoder
//! reads the source's record at its start alone, as it does the file's, and
//! what a point lacks of those the source lacks too.
//!
//! # Cells that cannot be
//!
//! - MOV of VVC: [`super::roads`] holds none, and the task's list neither.
//! - H.264's CRA, BLA and GDR pictures, HEVC's GDR, VVC's BLA: their codecs
//!   have none.
//! - The APS axis of H.264 and HEVC: they have none.
//! - A record that restores an APS, of a way that brings no record of B's
//!   ([`Filter::Recorded`]).
//!
//! And one that says nothing: an APS replaced before
//! [`Resume::Recovering`], which no picture before the next CRA reads. What the
//! writer names there would be a name for nothing, as it says it may be, which
//! reads no picture's APSs.
//!
//! # Cells no writer can tell
//!
//! Where nothing offered says that B's PPS is another — a configuration of
//! A's restated, or nothing at all, with no picture refused before — the raw
//! stream as offered is the only truth there is: its B pictures read A's PPS,
//! there and in the file. Those cells — [`Before::Whole`] of [`Way::Stale`] and
//! of [`Way::Never`] — are constructed: no encoder puts out B's pictures
//! without B's sets. The pictures they expect come of the opening
//! configuration, A's, and not of B's encoder; what they prove is the writer's
//! decision, which refuses nothing it cannot tell, and not the encoder's
//! pictures (Codex final review of 8d58d67, 204).
//!
//! # GDR
//!
//! No encoder at hand writes GDR pictures. VVenC's SPS allows them
//! (`sps_gdr_enabled_flag` 1), so the product's are VVenC's own pictures, their
//! headers made GDR pictures' and their coded data untouched ([`gdr_of`]): its
//! CRA, which recovers at itself, and an inter picture, which reads the one
//! before it and recovers at the next CRA. JVET's conformance stream of real
//! ones, `GDR_A_ERICSSON_2`, states no licence, so it is not in this
//! repository.
//!
//! PLANT: any of the five decisions made otherwise — a set left out of a
//! sample its description does not hold, a hold that a CRA, BLA or GDR picture
//! ends, a hold never ended, a record's APS copied over a replacement, a key
//! not named, a set written into a sample that holds none, where the packet
//! brings a new configuration too: a cell of it.

use super::*;
use ffmpeg_next::ffi::AVCodecID;
use std::{collections::HashMap, sync::Mutex};

/// What a unit is, read off its header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
  Set,
  Aps,
  Delimiter,
  Picture,
  Other,
}

fn part(codec: AVCodecID, unit: &[u8]) -> Part {
  match codec {
    AVCodecID::AV_CODEC_ID_H264 => match unit[0] & 0x1F {
      7 | 8 | 13 => Part::Set,
      9 => Part::Delimiter,
      1..=5 => Part::Picture,
      _ => Part::Other,
    },
    AVCodecID::AV_CODEC_ID_HEVC => match (unit[0] >> 1) & 0x3F {
      32..=34 => Part::Set,
      35 => Part::Delimiter,
      0..=31 => Part::Picture,
      _ => Part::Other,
    },
    _ => match unit[1] >> 3 {
      13..=16 => Part::Set,
      17 | 18 => Part::Aps,
      20 => Part::Delimiter,
      0..=12 => Part::Picture,
      _ => Part::Other,
    },
  }
}

/// How a container holds a track's sets, as the rulings name it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Takes {
  /// A new description, which every reader is handed: MP4's and MOV's, of
  /// H.264 and HEVC.
  Every,
  /// One a reader is handed as it reads through it, and no other: FLV's, of
  /// H.264 and HEVC.
  Onward,
  /// One no reader reads: VVC's, in MP4 and FLV.
  Unread,
  /// None: Matroska.
  Never,
}

/// A container, and the sample entry stated.
#[derive(Debug, Clone, Copy)]
struct Road {
  name: &'static str,
  container: fn() -> ContainerName,
  tag: Option<&'static [u8; 4]>,
  /// Whether its samples may hold parameter sets.
  in_band: bool,
  takes: Takes,
  /// Whether the source states the record, its packets behind lengths, which
  /// the muxer writes as they are.
  given: bool,
}

const MP4: fn() -> ContainerName = || ContainerName::MP4;
const MOV: fn() -> ContainerName = || ContainerName::new("mov");
const MKV: fn() -> ContainerName = || ContainerName::MATROSKA;
const FLV: fn() -> ContainerName = || ContainerName::new("flv");

/// The roads of `codec`: those the task names.
fn roads_of(codec: AVCodecID) -> Vec<Road> {
  let road = |name, container, tag, in_band, takes| Road {
    name,
    container,
    tag,
    in_band,
    takes,
    given: false,
  };
  match codec {
    AVCodecID::AV_CODEC_ID_H264 => vec![
      road("avc1", MP4, Some(b"avc1"), false, Takes::Every),
      road("avc3", MP4, Some(b"avc3"), true, Takes::Every),
      road("mp4", MP4, None, false, Takes::Every),
      road("mov", MOV, None, false, Takes::Every),
      road("mkv", MKV, None, true, Takes::Never),
      road("flv", FLV, None, true, Takes::Onward),
    ],
    AVCodecID::AV_CODEC_ID_HEVC => vec![
      road("hvc1", MP4, Some(b"hvc1"), false, Takes::Every),
      road("hev1", MP4, Some(b"hev1"), true, Takes::Every),
      road("mp4", MP4, None, true, Takes::Every),
      road("mov", MOV, None, true, Takes::Every),
      road("mkv", MKV, None, true, Takes::Never),
      road("flv", FLV, None, true, Takes::Onward),
    ],
    _ => vec![
      road("vvc1", MP4, Some(b"vvc1"), false, Takes::Unread),
      road("vvi1", MP4, Some(b"vvi1"), true, Takes::Unread),
      road("mp4", MP4, None, false, Takes::Unread),
      road("mkv", MKV, None, true, Takes::Never),
      road("flv", FLV, None, true, Takes::Unread),
    ],
  }
}

/// The roads of `codec`, of a source that states its record: every sample holds
/// what its packet does.
fn given_roads_of(codec: AVCodecID) -> Vec<Road> {
  let roads = roads_of(codec).into_iter();
  roads
    .filter(|road| road.name != "mp4")
    .map(|road| Road {
      in_band: true,
      given: true,
      ..road
    })
    .collect()
}

/// The NAL unit types a sample of `entry` may not hold: those the entry says
/// its description alone holds. ISO/IEC 14496-15: H.264's SPS (7), PPS (8) and
/// SPS extension (13) under `avc1`, and HEVC's VPS (32), SPS (33) and PPS (34)
/// under `hvc1`, whose arrays are complete; VVC's DCI (13), VPS (14), SPS (15)
/// and PPS (16) under `vvc1`. Its APSs (17, 18) may stand in either's samples.
/// Written out here, and read of nothing the crate says.
fn forbidden(entry: &[u8; 4]) -> &'static [u8] {
  match entry {
    b"avc1" => &[7, 8, 13],
    b"hvc1" => &[32, 33, 34],
    b"vvc1" => &[13, 14, 15, 16],
    b"avc3" | b"hev1" | b"vvi1" => &[],
    other => panic!("an entry of no road: {}", other.escape_ascii()),
  }
}

/// The NAL unit type of `unit`, of `codec`.
fn type_of(codec: AVCodecID, unit: &[u8]) -> u8 {
  match codec {
    AVCodecID::AV_CODEC_ID_H264 => unit[0] & 0x1F,
    AVCodecID::AV_CODEC_ID_HEVC => unit[0] >> 1 & 0x3F,
    _ => unit[1] >> 3,
  }
}

/// A sample of a file: its bytes, and the type of the entry it is of, where its
/// container has entries.
pub(super) struct Sample {
  pub(super) entry: Option<[u8; 4]>,
  pub(super) bytes: Vec<u8>,
}

impl Sample {
  /// Its units, each behind its length of four bytes, which fill it.
  fn units(&self) -> Option<Vec<&[u8]>> {
    let (mut units, mut rest) = (Vec::new(), &self.bytes[..]);
    while !rest.is_empty() {
      let (length, after) = rest.split_first_chunk::<4>()?;
      let length = usize::try_from(u32::from_be_bytes(*length)).ok()?;
      let (unit, after) = after.split_at_checked(length)?;
      units.push(unit);
      rest = after;
    }
    Some(units)
  }
}

/// The samples of the video track of `path`, each of its entry: MP4's, by its
/// `stsd`, `stsc` and `stco` (ISO/IEC 14496-12, 8.5.2, 8.7.4 and 8.7.5), which
/// FFmpeg's demuxer says of the track's first alone.
pub(super) fn samples_of(path: &Path) -> Vec<Sample> {
  let mut input = ffmpeg_next::format::input(path).expect("open");
  let bytes: Vec<Vec<u8>> = input
    .packets()
    .map(|(_, packet)| packet.data().unwrap_or_default().to_vec())
    .collect();
  let file = std::fs::read(path).expect("the file");
  let entries = entries_of(&file, bytes.len());
  bytes
    .into_iter()
    .enumerate()
    .map(|(at, bytes)| Sample {
      entry: entries.as_ref().map(|entries| entries[at]),
      bytes,
    })
    .collect()
}

/// The entry of each of the `count` samples of `file`'s one track, an MP4 file
/// of one `stbl`; `None` of any other.
fn entries_of(file: &[u8], count: usize) -> Option<Vec<[u8; 4]>> {
  let mut place = (0, file.len());
  for kind in [b"moov", b"trak", b"mdia", b"minf", b"stbl"] {
    let (at, end, _) = box_in(file, place, kind)?;
    place = (at, end);
  }
  let body = |kind: &[u8; 4]| box_in(file, place, kind).map(|(at, end, _)| (at, end));
  let word = |at: usize| u32::from_be_bytes(file[at..at + 4].try_into().expect("four bytes"));
  let (at, end) = body(b"stsd").expect("an stsd");
  let entries: Vec<[u8; 4]> = boxes_of(file, at + 8, end)
    .into_iter()
    .map(|(kind, ..)| kind)
    .collect();
  let (chunks, _) = body(b"stco").or_else(|| body(b"co64")).expect("chunks");
  let chunks = word(chunks + 4);
  let (runs, _) = body(b"stsc").expect("an stsc");
  let run = |index: u32| {
    let at = runs + 8 + 12 * index as usize;
    (word(at), word(at + 4), word(at + 8))
  };
  let mut samples = Vec::new();
  let many = word(runs + 4);
  for index in 0..many {
    let (first, each, entry) = run(index);
    let next = if index + 1 < many {
      run(index + 1).0
    } else {
      chunks + 1
    };
    let held = ((next - first) * each) as usize;
    samples.extend(std::iter::repeat_n(entries[entry as usize - 1], held));
  }
  assert_eq!(samples.len(), count, "a sample of each packet");
  Some(samples)
}

/// What is wrong with `sample`, written of a packet that held `offered`, in
/// order, which the muxer rewrites from Annex B: a unit its entry forbids, or
/// one of the packet's that is missing or of another place. A copy of an APS
/// of `apss` before them is right (L277's fates say where).
pub(super) fn sampled(
  codec: AVCodecID,
  sample: &Sample,
  offered: &[Vec<u8>],
  apss: &[Vec<u8>],
) -> Option<String> {
  let forbidden = sample.entry.as_ref().map_or(&[][..], forbidden);
  let Some(units) = sample.units() else {
    return Some("its lengths do not fill it".to_owned());
  };
  let types =
    |units: &[&[u8]]| -> Vec<u8> { units.iter().map(|unit| type_of(codec, unit)).collect() };
  let said = |why: &str| Some(format!("{why}: it holds types {:?}", types(&units)));
  if types(&units).iter().any(|kind| forbidden.contains(kind)) {
    return said("a set its entry holds out of band");
  }
  let kept: Vec<&[u8]> = offered
    .iter()
    .map(Vec::as_slice)
    .filter(|unit| !forbidden.contains(&type_of(codec, unit)))
    .collect();
  let own: Vec<&[u8]> = units
    .iter()
    .filter(|unit| kept.contains(unit) || apss.iter().all(|aps| aps != *unit))
    .copied()
    .collect();
  if own != kept {
    return said(&format!("not the packet's units {:?}", types(&kept)));
  }
  None
}

/// How B's parameter sets arrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
  /// In its random access points' packets, each, as an encoder repeats them.
  InBand,
  /// In its first packet, and in none after it.
  Once,
  /// As its first packet's new extradata alone.
  Beside,
  /// Both: in band at each, and beside the first, as A's are with its first
  /// too: so that under `vvc1`, which takes none that changes, a packet is
  /// written that holds its sets and brings a configuration.
  Both,
  /// Incomplete: beside the first, its PPS without the SPS that one names.
  Partial,
  /// Incomplete: beside the first, a whole configuration of another PPS than
  /// the one its pictures read.
  Elsewhere,
  /// Stale: in band at each, and A's configuration beside the first.
  StaleBoth,
  /// Stale: A's configuration beside the first, and nothing in band.
  Stale,
  /// Not at all.
  Never,
}

const WAYS: [Way; 9] = [
  Way::InBand,
  Way::Once,
  Way::Beside,
  Way::Both,
  Way::Partial,
  Way::Elsewhere,
  Way::StaleBoth,
  Way::Stale,
  Way::Never,
];

/// What happened before B's first picture is offered to be written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Before {
  /// Nothing: no picture was refused.
  Whole,
  /// That picture itself, its sets in band, was refused — for its decode
  /// time, which no container takes twice — and no other.
  Again,
  /// Pictures of B's before it were, the first of them with its sets in
  /// band.
  Lost,
}

/// The picture that resumes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Resume {
  Idr,
  /// A CRA picture, and the leading pictures after it, which read pictures
  /// before it.
  Cra,
  /// A BLA picture of the type given: CRA's own, its type alone changed, as a
  /// splicer changes it; 16 with its leading pictures, which no decoder
  /// decodes, 17 and 18 without.
  Bla(u8),
  /// A GDR picture that recovers at itself ([`recovered`]), and the pictures
  /// after it, no leading one.
  Gdr,
  /// A GDR picture that recovers later ([`recovering`]): it reads the picture
  /// before it, which is one of those lost, where any are.
  Recovering,
  /// A picture that opens nothing.
  Inter,
}

/// What became of the APS of key 7, which A's record holds and the pictures at
/// its random access points read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Filter {
  /// Nothing.
  Kept,
  /// Replaced, by a prefix APS of one picture's packet.
  Prefix,
  /// Replaced, by a suffix APS of one picture's packet.
  Suffix,
  /// Replaced so, then restored by the next picture's.
  Restored,
  /// Replaced, then restored by B's record.
  Recorded,
  /// Nothing, and repeated at each random access point, as VVenC writes it.
  Repeated,
}

/// A cell of the product, but for its road.
#[derive(Debug, Clone, Copy)]
struct Cell {
  way: Way,
  before: Before,
  resume: Resume,
  filter: Filter,
}

/// A configuration a packet brings beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Config {
  /// The sets of the stream given, and the APS given.
  Of(usize, usize),
  Partial,
  /// B's, its PPS of another identifier, and the APS given.
  Elsewhere(usize),
}

/// A packet offered, and what its picture was coded with.
#[derive(Debug, Clone)]
struct Offer {
  /// Whether it is offered to be refused, at a decode time gone by.
  lost: bool,
  idr: bool,
  key: bool,
  /// Whose sets its picture is decoded by, and which APS: the source's truth,
  /// or, where nothing offered tells it, the truth as offered.
  coded: usize,
  reads: usize,
  in_band: Option<usize>,
  beside: Option<Config>,
  /// The APS its packet holds: which, and whether a suffix one.
  aps: Option<(usize, bool)>,
  /// Its units but its sets and APSs.
  units: Vec<Vec<u8>>,
  /// Its presentation and decode times, in milliseconds.
  at: (i64, i64),
}

/// A picture of a stream.
struct Picture {
  /// Its units but its delimiter, its sets and its APSs.
  units: Vec<Vec<u8>>,
  /// Its place in presentation order, the first decoded at 0.
  shown: i64,
  key: bool,
}

/// A codec's two streams.
struct Source {
  codec: AVCodecID,
  /// Each stream's pictures, in decode order: an IDR picture first.
  pictures: [Vec<Picture>; 2],
  /// The second random access point's place.
  second: usize,
  sets: [Vec<Vec<u8>>; 2],
  /// B's sets, its PPS of the identifier 1.
  elsewhere: Vec<Vec<u8>>,
  /// Two APSs of key 7, prefix ones; none but of VVC.
  aps: Option<[Vec<u8>; 2]>,
  row: Box<dyn Fn(Option<&[u8; 4]>, &[u8]) -> Described + Sync>,
}

/// The milliseconds between two pictures.
const APART: i64 = 40;

/// A content light level SEI (payload type 144) of `most` and 400, in a
/// prefix SEI unit of VVC.
fn light(most: u16) -> Vec<u8> {
  let [high, low] = most.to_be_bytes();
  vec![0x00, 23 << 3 | 1, 144, 4, high, low, 0x01, 0x90, 0x80]
}

/// `unit`, a picture of VVenC's whose one slice holds its picture header, made
/// a GDR picture (H.266, 7.3.2.8 and 7.3.7): its type 10, and its header, the
/// six bytes after the unit's, what `change` makes of it, aligned again in as
/// many bytes, so that its coded data stays as it is.
fn gdr_of(unit: &[u8], change: impl FnOnce(&mut Vec<bool>)) -> Vec<u8> {
  let rbsp = unescaped(&unit[2..]);
  let (header, data) = rbsp.split_at(6);
  let mut bits: Vec<bool> = header
    .iter()
    .flat_map(|byte| (0..8).rev().map(move |bit| byte >> bit & 1 == 1))
    .collect();
  assert!(
    bits[0],
    "the premise: a slice that holds its picture header"
  );
  // Its alignment: a one, then zeros.
  let stop = bits.iter().rposition(|&bit| bit).expect("an alignment");
  bits.truncate(stop);
  change(&mut bits);
  let mut made = Syntax(bits).rbsp();
  assert_eq!(made.len(), 6, "the premise: room in the alignment's bits");
  made.extend_from_slice(data);
  escaped(&[unit[0], 10 << 3 | (unit[1] & 7)], &made)
}

/// `unit`, VVenC's CRA picture, made a GDR picture that recovers at itself:
/// its `ph_gdr_pic_flag` 1, and a `ph_recovery_poc_cnt` of 0.
fn recovered(unit: &[u8]) -> Vec<u8> {
  assert_eq!(unit[1] >> 3, 9, "the premise: a CRA picture");
  gdr_of(unit, |bits| {
    assert_eq!(
      bits[1..6],
      [true, false, false, false, true],
      "the premise: an IRAP picture, read by others, not GDR, intra alone, its PPS 0"
    );
    bits[3] = true;
    // After ph_pic_order_cnt_lsb's eight bits, from the sixth.
    bits.insert(14, true);
  })
}

/// `unit`, VVenC's first inter picture, made a GDR picture that recovers four
/// pictures on: its `ph_gdr_or_irap_pic_flag` and `ph_gdr_pic_flag` 1, a
/// `ph_recovery_poc_cnt` of 4, and the `sh_no_output_of_prior_pics_flag` such
/// a slice holds, 0.
fn recovering(unit: &[u8]) -> Vec<u8> {
  assert_eq!(unit[1] >> 3, 0, "the premise: a trailing picture");
  gdr_of(unit, |bits| {
    assert_eq!(
      bits[1..6],
      [false, false, true, false, true],
      "the premise: no IRAP picture, read by others, inter alone, its PPS 0"
    );
    // After its order count: the partitions' override, 0; its inter slices'
    // QP groups, 0; three flags; and its slice's type, 0.
    assert_eq!(
      (bits[14], bits[15], bits[19]),
      (false, true, true),
      "the premise: three codes of one bit"
    );
    bits.insert(20, false);
    bits.splice(14..14, [false, false, true, false, true]);
    bits.insert(3, true);
    bits[1] = true;
  })
}

/// `unit` with its first Exp-Golomb code after `header` bytes, its identifier,
/// made `id`.
fn renumbered(unit: &[u8], header: usize, id: u32) -> Vec<u8> {
  naming_pps(unit, header, |_| 0, id)
}

impl Source {
  /// Of x264's or x265's two streams.
  fn encoded(corpus: &Corpus, codec: AVCodecID) -> Self {
    let (name, encoder, option, params, second, header) = match codec {
      AVCodecID::AV_CODEC_ID_H264 => (
        "x264",
        "libx264",
        "-x264-params",
        [
          "keyint=5:min-keyint=5:scenecut=0:bframes=2:b-adapt=0:cll=1000,400",
          "keyint=5:min-keyint=5:scenecut=0:bframes=2:b-adapt=0:cll=2000,400:chroma-qp-offset=4",
        ],
        5,
        1,
      ),
      _ => (
        "x265",
        "libx265",
        "-x265-params",
        [
          "log-level=error:keyint=6:min-keyint=2:scenecut=0:bframes=2:b-adapt=0:open-gop=1\
           :repeat-headers=1:max-cll=1000,400",
          "log-level=error:keyint=6:min-keyint=2:scenecut=0:bframes=2:b-adapt=0:open-gop=1\
           :repeat-headers=1:max-cll=2000,400:cbqpoffs=4:crqpoffs=4",
        ],
        4,
        2,
      ),
    };
    let [a, b] = [0, 1].map(|which| {
      let path = generated(
        corpus,
        &format!("l277-{name}-{which}.ts"),
        &[
          "-f",
          "lavfi",
          "-i",
          "testsrc2=size=64x64:rate=25:duration=0.4",
          "-c:v",
          encoder,
          option,
          params[which],
        ],
      );
      Encoded::of(name, codec, path)
    });
    let of = |stream: &Encoded, take: &dyn Fn(Part) -> bool| -> Vec<Vec<Vec<u8>>> {
      stream
        .packets
        .iter()
        .map(|packet| {
          mediaencode::mediaspine::nal::annexb::units(packet.packet().data().as_ref())
            .filter(|unit| take(part(codec, unit)))
            .map(<[u8]>::to_vec)
            .collect()
        })
        .collect()
    };
    let pictures = [&a, &b].map(|stream| {
      let first = times_of(&stream.packets)[0].1.expect("a decode time");
      of(stream, &|part| !matches!(part, Part::Set | Part::Delimiter))
        .into_iter()
        .zip(times_of(&stream.packets))
        .zip(&stream.packets)
        .map(|((units, (shown, _)), packet)| Picture {
          units,
          shown: (shown.expect("a presentation time") - first) / (1000 * APART),
          key: packet.packet().flags().contains(PacketFlags::KEY),
        })
        .collect::<Vec<_>>()
    });
    let sets = [&a, &b].map(|stream| of(stream, &|part| part == Part::Set).remove(0));
    let elsewhere = sets[1]
      .iter()
      .map(|set| {
        let pps = match codec {
          AVCodecID::AV_CODEC_ID_H264 => set[0] & 0x1F == 8,
          _ => (set[0] >> 1) & 0x3F == 34,
        };
        if pps {
          renumbered(set, header, 1)
        } else {
          set.clone()
        }
      })
      .collect();
    let row = a.row;
    let made = Self {
      codec,
      pictures,
      second,
      sets,
      elsewhere,
      aps: None,
      row: Box::new(move |tag, config| restated(&row(tag), codec, config, tag, None)),
    };
    made.checked()
  }

  /// Of VVenC's two streams ([`VVENC_A`], [`VVENC_B`]).
  fn vvenc(corpus: &Corpus) -> Self {
    const CODEC: AVCodecID = AVCodecID::AV_CODEC_ID_VVC;
    /// Each picture's `ph_pic_order_cnt_lsb`, as FFmpeg's `trace_headers` reads
    /// both.
    const ORDER: [i64; 11] = [0, 4, 2, 1, 3, 8, 6, 5, 7, 10, 9];
    let streams = [VVENC_A, VVENC_B].map(unhex);
    let units = streams.each_ref().map(|stream| access_units(stream));
    let pictures = [0, 1].map(|which| {
      units[which]
        .iter()
        .zip(ORDER)
        .enumerate()
        .map(|(index, (units, order))| {
          let key = matches!(index, 0 | 5);
          let light = key.then(|| light([1000, 2000][which]));
          Picture {
            units: light
              .into_iter()
              .chain(
                units
                  .iter()
                  .filter(|unit| !matches!(part(CODEC, unit), Part::Set | Part::Aps))
                  .map(|unit| unit.to_vec()),
              )
              .collect(),
            shown: order + 2,
            key,
          }
        })
        .collect::<Vec<_>>()
    });
    let of = |which: usize, at: usize, wanted: Part| -> Vec<Vec<u8>> {
      units[which][at]
        .iter()
        .filter(|unit| part(CODEC, unit) == wanted)
        .map(|unit| unit.to_vec())
        .collect()
    };
    let sets = [0, 1].map(|which| of(which, 0, Part::Set));
    let aps = [0, 5].map(|at| {
      let mut apss = of(0, at, Part::Aps);
      assert!(
        apss.len() == 1 && apss[0][2] & 0x1F == 7 && apss[0][2] >> 5 == 0,
        "the premise: one APS, of filters, of the identifier 7"
      );
      apss.remove(0)
    });
    // pps_pic_parameter_set_id, the RBSP's first six bits (H.266, 7.3.2.5).
    let mut elsewhere = sets[1].clone();
    let pps = elsewhere.last_mut().expect("a PPS");
    assert_eq!((pps[1] >> 3, pps[2] >> 2), (16, 0), "the premise: PPS 0");
    pps[2] |= 1 << 2;
    let (row, ..) = h264_fixture(corpus);
    Self {
      codec: CODEC,
      pictures,
      second: 5,
      sets,
      elsewhere,
      aps: Some(aps),
      row: Box::new(move |tag, config| restated(&row, CODEC, config, tag, None)),
    }
    .checked()
  }

  /// The premises of the product, of either.
  fn checked(self) -> Self {
    let keys = |pictures: &[Picture]| -> Vec<usize> {
      (0..pictures.len()).filter(|&at| pictures[at].key).collect()
    };
    for pictures in &self.pictures {
      assert!(
        pictures.len() > self.second + 4,
        "the premise: pictures after the second key's leading ones"
      );
      assert_eq!(keys(pictures), [0, self.second], "the premise: its keys");
    }
    let order =
      |pictures: &[Picture]| -> Vec<i64> { pictures.iter().map(|picture| picture.shown).collect() };
    assert_eq!(
      order(&self.pictures[0]),
      order(&self.pictures[1]),
      "the premise: one order"
    );
    let (a, b) = (&self.sets[0], &self.sets[1]);
    assert_eq!(a.len(), b.len());
    let last = a.len() - 1;
    assert_eq!(a[..last], b[..last], "the premise: one SPS, and one VPS");
    assert_ne!(a[last], b[last], "the premise: two PPSs");
    self
  }

  /// `stream`'s picture at `at`, as `resume` has it where it resumes.
  fn units(&self, stream: usize, at: usize, resume: Option<Resume>) -> Vec<Vec<u8>> {
    let units = self.pictures[stream][at].units.clone();
    match resume {
      Some(Resume::Bla(kind)) => units
        .into_iter()
        .map(|mut unit| {
          if part(self.codec, &unit) == Part::Picture {
            assert_eq!(unit[0] >> 1 & 0x3F, 21, "the premise: a CRA picture");
            unit[0] = kind << 1 | (unit[0] & 0x81);
          }
          unit
        })
        .collect(),
      Some(Resume::Gdr | Resume::Recovering) => {
        let made = if resume == Some(Resume::Gdr) {
          recovered
        } else {
          recovering
        };
        units
          .into_iter()
          .map(|unit| {
            if part(self.codec, &unit) == Part::Picture {
              made(&unit)
            } else {
              unit
            }
          })
          .collect()
      }
      _ => units,
    }
  }

  /// Whether `stream`'s picture at `at` is a leading one that reads pictures
  /// before its random access point: HEVC's types 8 and 9, VVC's 3.
  fn skipped(&self, stream: usize, at: usize) -> bool {
    self.pictures[stream][at].units.iter().any(|unit| {
      part(self.codec, unit) == Part::Picture
        && match self.codec {
          AVCodecID::AV_CODEC_ID_HEVC => matches!(unit[0] >> 1 & 0x3F, 8 | 9),
          AVCodecID::AV_CODEC_ID_VVC => unit[1] >> 3 == 3,
          _ => false,
        }
    })
  }

  /// The configuration `config` states, Annex B.
  fn configuration(&self, config: Config) -> Vec<u8> {
    let (sets, aps) = match config {
      Config::Of(which, aps) => (&self.sets[which][..], Some(aps)),
      Config::Partial => (&self.sets[1][self.sets[1].len() - 1..], None),
      Config::Elsewhere(aps) => (&self.elsewhere[..], Some(aps)),
    };
    let aps = self
      .aps
      .as_ref()
      .zip(aps)
      .map(|(apss, which)| &apss[which][..]);
    start_coded(
      &sets
        .iter()
        .map(Vec::as_slice)
        .chain(aps)
        .collect::<Vec<_>>(),
    )
  }

  /// The units `offer`'s packet holds, in order.
  fn held(&self, offer: &Offer) -> Vec<Vec<u8>> {
    let sets = offer.in_band.map_or(&[][..], |which| &self.sets[which]);
    self.in_order(sets, offer.aps, &offer.units)
  }

  /// `config`'s record, as the source of a track of records states it.
  fn record(&self, config: Config, complete: bool) -> Vec<u8> {
    pure_record(self.codec, &self.configuration(config), complete)
  }

  /// A packet of `sets`, the APS of `aps` and `units`, Annex B.
  fn unit(&self, sets: &[Vec<u8>], aps: Option<(usize, bool)>, units: &[Vec<u8>]) -> Vec<u8> {
    let units = self.in_order(sets, aps, units);
    start_coded(&units.iter().map(Vec::as_slice).collect::<Vec<_>>())
  }

  /// `sets`, the APS of `aps` and `units` in order: a prefix APS before them, a
  /// suffix one after.
  fn in_order(
    &self,
    sets: &[Vec<u8>],
    aps: Option<(usize, bool)>,
    units: &[Vec<u8>],
  ) -> Vec<Vec<u8>> {
    let aps = self.aps.as_ref().zip(aps).map(|(apss, (which, suffix))| {
      let mut aps = apss[which].clone();
      if suffix {
        aps[1] = 18 << 3 | (aps[1] & 7);
      }
      (aps, suffix)
    });
    let at = |wanted: bool| {
      aps
        .iter()
        .filter(move |(_, suffix)| *suffix == wanted)
        .map(|(aps, _)| aps)
    };
    sets
      .iter()
      .chain(at(false))
      .chain(units)
      .chain(at(true))
      .cloned()
      .collect()
  }

  /// The packets of `cell`, in order; `None` of a cell that cannot be.
  fn offers(&self, cell: Cell) -> Option<Vec<Offer>> {
    let Cell {
      way,
      before,
      resume,
      filter,
    } = cell;
    if filter == Filter::Recorded && !matches!(way, Way::Beside | Way::Both) {
      return None;
    }
    let k = self.second;
    let start = match resume {
      Resume::Idr => 0,
      Resume::Recovering => 1,
      Resume::Inter => 3,
      _ => k,
    };
    let inter = start != 0 && start != k;
    // The epochs: A's pictures; B's refused; B's from the resuming one; and
    // B's stream again, to past its second random access
    // point.
    let ahead = if inter && before != Before::Lost {
      start
    } else {
      k
    };
    let mut epochs = vec![(0, 0..ahead, 0, false)];
    let length = self.pictures[1].len();
    let mut base = if resume == Resume::Idr || before == Before::Lost {
      k
    } else {
      0
    };
    match before {
      Before::Whole => {}
      Before::Again => epochs.push((1, start..start + 1, base, true)),
      Before::Lost => {
        epochs.push((1, 0..if inter { start } else { k }, base, true));
        if resume == Resume::Idr {
          base += k;
        }
      }
    }
    epochs.push((1, start..length, base, false));
    epochs.push((1, 0..k + 2, base + length, false));

    // The packets the APS's fates are in: the pictures after the first
    // refused one, where some are; else after A's first.
    let events = if before == Before::Lost { ahead + 1 } else { 1 };
    // Whether anything offered says that B's sets are others.
    let untold = before == Before::Whole && matches!(way, Way::Stale | Way::Never);
    let repeats = matches!(way, Way::InBand | Way::Both | Way::StaleBoth);
    let mut offers: Vec<Offer> = Vec::new();
    let mut resumed = false;
    let mut aps = 0;
    for (stream, places, base, lost) in epochs {
      let resumes = stream == 1 && !lost && !resumed;
      resumed |= resumes;
      for at in places {
        let first = resumes && at == start;
        // A BLA picture of no leading pictures, and a GDR one, have none.
        if resumes
          && matches!(resume, Resume::Bla(17 | 18) | Resume::Gdr)
          && self.skipped(stream, at)
        {
          continue;
        }
        let picture = &self.pictures[stream][at];
        let resuming = first || (lost && before == Before::Again);
        // A GDR picture is a key frame, as its caller marks it.
        let key = picture.key || (resuming && resume == Resume::Recovering);
        let index = offers.len();
        let held = self
          .aps
          .as_ref()
          .and_then(|_| match (filter, index.checked_sub(events)) {
            (Filter::Prefix | Filter::Restored | Filter::Recorded, Some(0)) => Some((1, false)),
            (Filter::Suffix, Some(0)) => Some((1, true)),
            (Filter::Restored, Some(1)) => Some((0, false)),
            (Filter::Repeated, _) if picture.key => Some((0, false)),
            _ => None,
          });
        if first && filter == Filter::Recorded {
          aps = 0;
        }
        let reads = match held {
          Some((which, false)) => which,
          _ => aps,
        };
        let in_band = match (stream, lost) {
          (0, _) => (picture.key && repeats).then_some(0),
          // The first refused picture's, in band.
          (_, true) => offers.last().is_none_or(|offer| !offer.lost).then_some(1),
          _ if first => {
            matches!(way, Way::InBand | Way::Once | Way::Both | Way::StaleBoth).then_some(1)
          }
          _ => (picture.key && repeats).then_some(1),
        };
        let beside = first
          .then_some(match way {
            Way::Beside | Way::Both => Some(Config::Of(1, reads)),
            Way::Partial => Some(Config::Partial),
            Way::Elsewhere => Some(Config::Elsewhere(reads)),
            Way::StaleBoth | Way::Stale => Some(Config::Of(0, reads)),
            Way::InBand | Way::Once | Way::Never => None,
          })
          .flatten()
          .or_else(|| (way == Way::Both && index == 0).then_some(Config::Of(0, reads)));
        let shown = (base as i64 + picture.shown) * APART;
        offers.push(Offer {
          lost,
          idr: at == 0 || (picture.key && self.codec == AVCodecID::AV_CODEC_ID_H264),
          key,
          coded: if untold { 0 } else { stream },
          reads,
          in_band,
          beside,
          aps: held,
          units: self.units(stream, at, resuming.then_some(resume)),
          at: (shown, (base + at) as i64 * APART),
        });
        if let Some((which, _)) = held {
          aps = which;
        }
      }
    }
    Some(offers)
  }
}

/// `offers` of a source that states its record, each picture's `coded` what the
/// source's own decoder has it read: the sets of the last packet that held any,
/// or of the last configuration beside one, which is read before the packet's
/// units. `None` of a cell no such source is of ([the law](self)).
fn given(cell: Cell, vvc: bool, mut offers: Vec<Offer>) -> Option<Vec<Offer>> {
  let unmade = matches!(cell.way, Way::Partial | Way::Elsewhere);
  if unmade || (vvc && cell.filter != Filter::Repeated) {
    return None;
  }
  let mut now = 0;
  for offer in &mut offers {
    if let Some(Config::Of(which, _)) = offer.beside {
      now = which;
    }
    now = offer.in_band.unwrap_or(now);
    offer.coded = now;
  }
  Some(offers)
}

/// A picture a decoder shows: its time, in microseconds; its width and its
/// height; its bytes, folded; and its side data, each entry's kind and bytes,
/// folded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Shown {
  pub(super) at: Option<i64>,
  pub(super) size: (u32, u32),
  pub(super) picture: u128,
  pub(super) beside: Vec<(i32, u128)>,
}

/// What a reader makes of a stream from where it starts: each packet's
/// times, in microseconds; each picture; and the packets its decoder refused.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Seen {
  packets: Vec<(Option<i64>, Option<i64>)>,
  pub(super) pictures: Vec<Shown>,
  refused: usize,
}

/// `bytes`' MD5, libavutil's, which a lane of no optimization computes fast.
fn folded(bytes: &[u8]) -> u128 {
  let mut digest = [0_u8; 16];
  // SAFETY: libavutil reads `bytes`' length from its start and writes the
  // digest's sixteen bytes.
  unsafe {
    ffmpeg_next::ffi::av_md5_sum(digest.as_mut_ptr(), bytes.as_ptr(), bytes.len());
  }
  u128::from_le_bytes(digest)
}

const MICRO: ffmpeg_next::Rational = ffmpeg_next::Rational(1, 1_000_000);

/// Drains `decoder` into `seen`, its pictures' times in `base`.
fn drain(decoder: &mut ffmpeg_next::decoder::Video, base: ffmpeg_next::Rational, seen: &mut Seen) {
  use ffmpeg_next::{Error, Rescale, ffi, frame, util::error::EAGAIN};
  let mut picture = frame::Video::empty();
  loop {
    match decoder.receive_frame(&mut picture) {
      Ok(()) => {}
      Err(Error::Eof) => break,
      Err(Error::Other { errno }) if errno == EAGAIN => break,
      Err(_) => {
        seen.refused += 1;
        continue;
      }
    }
    let (w, h) = (picture.width(), picture.height());
    let pixel: ffi::AVPixelFormat = picture.format().into();
    let (wide, high) = (w as i32, h as i32);
    // SAFETY: the frame the decoder made holds planes of its format and
    // dimensions, the buffer is of the size libavutil counts for them, and each
    // side data entry holds `size` bytes at `data`.
    let (packed, beside) = unsafe {
      let size = ffi::av_image_get_buffer_size(pixel, wide, high, 1);
      let mut packed = vec![0_u8; usize::try_from(size).expect("a picture's size")];
      let raw = picture.as_ptr();
      let copied = ffi::av_image_copy_to_buffer(
        packed.as_mut_ptr(),
        size,
        (*raw).data.as_ptr().cast(),
        (*raw).linesize.as_ptr(),
        pixel,
        wide,
        high,
        1,
      );
      assert_eq!(copied, size, "the picture copied whole");
      let beside = (0..usize::try_from((*raw).nb_side_data).expect("a count"))
        .map(|at| {
          let entry = *(*raw).side_data.add(at);
          let bytes = std::slice::from_raw_parts((*entry).data, (*entry).size);
          ((*entry).type_ as i32, folded(bytes))
        })
        .collect();
      (packed, beside)
    };
    seen.pictures.push(Shown {
      at: picture.pts().map(|at| at.rescale(base, MICRO)),
      size: (w, h),
      picture: folded(&packed),
      beside,
    });
  }
}

/// What FFmpeg's decoder makes of the Annex B packets `packets`, each of its
/// presentation and decode time in milliseconds, by what they hold alone.
pub(super) fn seen_raw(codec: AVCodecID, packets: &[(Vec<u8>, (i64, i64))]) -> Seen {
  use ffmpeg_next::{Packet, Rational, codec, decoder};
  let found = decoder::find(codec::Id::from(codec)).expect("a decoder");
  let mut decoder = codec::context::Context::new_with_codec(found)
    .decoder()
    .video()
    .expect("a decoder opened");
  let mut seen = Seen::default();
  let base = Rational(1, 1000);
  for (bytes, (pts, dts)) in packets {
    let mut packet = Packet::copy(bytes);
    packet.set_pts(Some(*pts));
    packet.set_dts(Some(*dts));
    seen.packets.push((Some(pts * 1000), Some(dts * 1000)));
    if decoder.send_packet(&packet).is_err() {
      seen.refused += 1;
    }
    drain(&mut decoder, base, &mut seen);
  }
  decoder.send_eof().expect("the end");
  drain(&mut decoder, base, &mut seen);
  seen
}

/// What FFmpeg's demuxer and decoder make of the file `path`'s video: from its
/// start, or from the key libavformat seeks to for `from` microseconds. And the
/// keys it advertises, by their presentation times.
pub(super) fn seen_file(path: &Path, from: Option<i64>) -> FileSeen {
  use ffmpeg_next::{Rescale, codec::context::Context, format, media::Type};
  let mut input = format::input(path).expect("open");
  let stream = input.streams().best(Type::Video).expect("a video stream");
  let (index, base) = (stream.index(), stream.time_base());
  let mut decoder = Context::from_parameters(stream.parameters())
    .expect("a context of the stream's parameters")
    .decoder()
    .video()
    .expect("a decoder opened");
  if let Some(at) = from {
    input.seek(at, ..at + 1).expect("a seek");
  }
  let micro = |at: Option<i64>| at.map(|at| at.rescale(base, MICRO));
  let (mut seen, mut keys) = (Seen::default(), Vec::new());
  for (stream, packet) in input.packets() {
    if stream.index() != index {
      continue;
    }
    let pts = micro(packet.pts());
    if packet.is_key() {
      keys.push(pts.expect("a presentation time"));
    }
    seen.packets.push((pts, micro(packet.dts())));
    if decoder.send_packet(&packet).is_err() {
      seen.refused += 1;
    }
    drain(&mut decoder, base, &mut seen);
  }
  decoder.send_eof().expect("the end");
  drain(&mut decoder, base, &mut seen);
  (seen, keys)
}

/// The raw stream that states what `offers`' pictures were coded with, from
/// the `from`-th on: each set and APS before the picture it is first read by,
/// its own APS where it was. A picture offered twice is in it once.
fn raw(source: &Source, offers: &[Offer], again: bool, from: usize) -> Vec<(Vec<u8>, (i64, i64))> {
  let (mut sets, mut aps) = (None, None);
  offers[from..]
    .iter()
    .filter(|offer| !(again && offer.lost))
    .map(|offer| {
      let stated = (sets != Some(offer.coded)).then(|| &source.sets[offer.coded][..]);
      let mut units = offer.units.clone();
      let before = !matches!(offer.aps, Some((_, false))) && aps != Some(offer.reads);
      if let Some(apss) = source.aps.as_ref().filter(|_| before) {
        units.insert(0, apss[offer.reads].clone());
      }
      sets = Some(offer.coded);
      aps = Some(offer.aps.map_or(offer.reads, |(which, _)| which));
      (
        source.unit(stated.unwrap_or_default(), offer.aps, &units),
        offer.at,
      )
    })
    .collect()
}

/// What the rulings say of a packet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fate {
  Refused,
  Written,
  /// Written, and its random access point said not to start a reader.
  Said,
}

/// What becomes of a packet, and of its picture where the file is read from its
/// start: whether the reader holds the APS it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Foretold {
  fate: Fate,
  sound: bool,
}

/// What becomes of each of `offers` on `road`, by the coordinator's rulings
/// on Codex's final review (101 to 105), said of the product's axes alone — A's
/// sets and B's, the first APS and the second — and not of any byte:
///
/// - a picture is written where the reader of the whole file holds the sets it
///   was coded with, from its description or in band;
/// - a sample entry that holds its sets out of band takes none in band that its
///   description does not hold;
/// - after a refused picture whose sets the file did not hold, none is written
///   but that picture, offered again with none refused between, and an IDR
///   picture;
/// - a key is named where a reader that starts there lacks its sets or its APS:
///   it has the description its container opens it with, the packet, and the
///   APS the muxer copies, which is the record's alone, and that only where
///   the record's is the one in force — as the last packet that held one says,
///   refused or not, or, where none of those refused did, the last record.
///
/// An APS that a refused packet held is gone from the file for every reader,
/// the one from its start too: which pictures read it no one here can tell, so
/// an IDR picture is written without it, and named. Such a picture is not
/// `sound`, nor any after it until a packet holds that APS again.
fn foretold(road: &Road, again: bool, offers: &[Offer]) -> Vec<Foretold> {
  // Whose sets a reader of the whole file holds, whose one that opens later,
  // and whose the description in use.
  let (mut whole, mut opening, mut described) = (Some(0), Some(0), Some(0));
  // The APS of the record in use; the one last told in force, and whether a
  // refused packet told it; the one the reader of the whole file was given.
  let (mut record, mut told, mut gone, mut given) = (0, 0, false, None);
  // The packets refused since the first whose sets the file did not hold.
  let mut refused = 0;
  let mut fates = Vec::new();
  for offer in offers {
    let before = (whole, opening, described, record, told);
    let mut written = !offer.lost && offer.beside != Some(Config::Partial);
    if let Some(config) = offer.beside {
      let (sets, aps) = match config {
        Config::Of(sets, aps) => (Some(sets), Some(aps)),
        Config::Elsewhere(aps) => (None, Some(aps)),
        Config::Partial => (described, None),
      };
      if let Some(aps) = aps.filter(|_| !gone) {
        told = aps;
      }
      let aps = aps.unwrap_or(record);
      if road.takes != Takes::Never && (sets, aps) != (described, record) {
        (described, record) = (sets, aps);
        match road.takes {
          Takes::Every => (whole, opening) = (sets, sets),
          Takes::Onward => whole = sets,
          Takes::Unread | Takes::Never => {}
        }
      }
      // What its pictures read is in no configuration offered.
      written &= sets.is_some();
    }
    if road.in_band {
      whole = offer.in_band.or(whole);
    } else {
      // What a sample leaves out, and what it leaves to the description, is
      // the description's, and the reader's.
      written &= described == whole && offer.in_band.is_none_or(|sets| whole == Some(sets));
    }
    written &= whole == Some(offer.coded);
    written &= refused == 0 || offer.idr || (again && refused == 1);
    let aps = offer.aps.map(|(which, _)| which);
    if !written {
      refused += 1;
      (whole, opening, described, record, _) = before;
      if let Some(which) = aps {
        (told, gone) = (which, given != Some(which));
      }
      fates.push(Foretold {
        fate: Fate::Refused,
        // Held to its source, where a writer takes it all the same.
        sound: true,
      });
      continue;
    }
    refused = 0;
    let prefix = matches!(offer.aps, Some((_, false)));
    if let Some(which) = aps.filter(|_| prefix) {
      (told, gone, given) = (which, false, Some(which));
    }
    let copied = !prefix && record == told && (offer.key || given != Some(told));
    if copied {
      given = Some(record);
    }
    let sets = if road.in_band {
      offer.in_band.or(opening)
    } else {
      opening
    };
    let starts = sets == Some(offer.coded) && (prefix || copied) && given == Some(offer.reads);
    fates.push(Foretold {
      fate: if offer.key && !starts {
        Fate::Said
      } else {
        Fate::Written
      },
      sound: given == Some(offer.reads),
    });
    if let Some(which) = aps.filter(|_| !prefix) {
      (told, gone, given) = (which, false, Some(which));
    }
  }
  fates
}

/// What one road of the product came to.
#[derive(Default)]
struct Outcome {
  failures: Vec<String>,
  /// The cells of each way: those of every picture written and every key one
  /// to start at; those of a key named; those of pictures refused; and those of
  /// both.
  counts: Vec<(Way, [usize; 4])>,
}

/// Offers each cell of `cells` on each of `source`'s roads, and holds it to the
/// law. The failures are told together, and the cells counted by what became
/// of them. Each road on a thread of its own: FFmpeg's VVC decoder waits more
/// than it works.
fn product(corpus: &Corpus, name: &str, source: &Source, roads: Vec<Road>, cells: &[Cell]) {
  let known = &Known::default();
  let outcomes: Vec<Outcome> = std::thread::scope(|scope| {
    let each: Vec<_> = roads
      .iter()
      .map(|road| {
        let target = output(corpus, &format!("l277-{name}-{}", road.name));
        scope.spawn(move || {
          let mut outcome = Outcome::default();
          for &cell in cells {
            let offers = source.offers(cell).and_then(|offers| {
              if road.given {
                given(cell, source.aps.is_some(), offers)
              } else {
                Some(offers)
              }
            });
            if let Some(offers) = offers {
              judged(
                source,
                road,
                (cell, &offers),
                &target,
                (known, &mut outcome),
              );
            }
          }
          outcome
        })
      })
      .collect();
    each
      .into_iter()
      .map(|thread| thread.join().expect("a road of the product"))
      .collect()
  });
  println!("                       whole  named  refused  refused and named");
  let mut total = 0;
  for (road, outcome) in roads.iter().zip(&outcomes) {
    for (way, counts) in &outcome.counts {
      let [whole, named, refused, both] = counts;
      let way = format!("{way:?}");
      println!(
        "{name:<5} {:<5} {way:<10}{whole:6}{named:7}{refused:9}{both:8}",
        road.name
      );
      total += counts.iter().sum::<usize>();
    }
  }
  let failures: Vec<&String> = outcomes
    .iter()
    .flat_map(|outcome| &outcome.failures)
    .collect();
  println!("{name}: {total} cells, {} failures", failures.len());
  assert!(
    failures.is_empty(),
    "{} failures:\n{}",
    failures.len(),
    failures
      .iter()
      .take(40)
      .map(|failure| failure.as_str())
      .collect::<Vec<_>>()
      .join("\n")
  );
}

/// What FFmpeg has made of each stream so far, by its bytes: of a raw one, and
/// of a file from each place. Many cells write one file.
#[derive(Default)]
struct Known {
  raw: Mutex<HashMap<u128, Seen>>,
  file: Mutex<HashMap<(u128, Option<i64>), FileSeen>>,
}

/// What a reader makes of a file, and the keys it advertises, by their
/// presentation times.
pub(super) type FileSeen = (Seen, Vec<i64>);

/// `known`'s answer of `key`, or `make`'s, kept.
fn once<K: Eq + std::hash::Hash, V: Clone>(
  known: &Mutex<HashMap<K, V>>,
  key: K,
  make: impl FnOnce() -> V,
) -> V {
  let found = known.lock().expect("what is known").get(&key).cloned();
  found.unwrap_or_else(|| {
    let made = make();
    known
      .lock()
      .expect("what is known")
      .insert(key, made.clone());
    made
  })
}

/// One cell on one road, written into `target` and read back.
fn judged(
  source: &Source,
  road: &Road,
  (cell, offers): (Cell, &[Offer]),
  target: &Path,
  (known, outcome): (&Known, &mut Outcome),
) {
  use ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA as NEW;
  use mediaencode_ffmpeg::mux::Uncarried;
  let again = cell.before == Before::Again;
  let what = format!("{} {cell:?}", road.name);
  let mut failures = Vec::new();
  let mut fail = |why: String| failures.push(format!("{what}: {why}"));
  let complete = matches!(road.name, "avc1" | "hvc1" | "vvc1");
  let configuration = |config: Config| {
    if road.given {
      source.record(config, complete)
    } else {
      source.configuration(config)
    }
  };
  let held = |offer: &Offer| {
    let units = source.held(offer);
    let units: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
    if road.given {
      length_prefixed_units(&units)
    } else {
      start_coded(&units)
    }
  };
  let row = (source.row)(road.tag, &configuration(Config::Of(0, 0)));
  let mut muxer = muxer_into(target, (road.container)(), vec![row]);

  // What becomes of each packet, as the muxer has it.
  let mut fates = Vec::new();
  let mut reasons = Vec::new();
  for offer in offers {
    // Before the first, which every container refuses: a repeat of a first
    // decode time of 0 libavformat takes (`mux.c` 557–566).
    let at = if offer.lost { (0, -APART) } else { offer.at };
    let mut packet = video_packet(&held(offer), offer.key);
    if let Some(config) = offer.beside {
      packet
        .extra_mut()
        .set_side_data(vec![side(NEW, &configuration(config))]);
    }
    let result = muxer.write_video(video_at(&packet, Some(at.0), at.1));
    reasons.push(result.as_ref().err().map(|error| error.to_string()));
    fates.push(match result {
      Ok(()) => Fate::Written,
      // Refused for its time.
      Err(MuxError::Refused { .. } | MuxError::Backend { .. }) if offer.lost => Fate::Refused,
      Err(MuxError::Backend {
        refusal:
          FfmpegMuxRefusal::Payload {
            rule:
              PayloadRule::ParameterSetChanged { .. }
              | PayloadRule::ParameterSetUnheld
              | PayloadRule::TrackHeld
              | PayloadRule::NewExtradata,
            ..
          },
        ..
      }) => Fate::Refused,
      Err(other) => panic!("{what}: refused by no name of a set's: {other:?}"),
    });
  }
  let micro = |at: &Timestamp| {
    at.pts() * 1_000_000 * i64::from(at.timebase().num()) / i64::from(at.timebase().den().get())
  };
  for uncarried in muxer.report().uncarried() {
    // Every cell's record holds its APSs' key (L284).
    if matches!(uncarried, Uncarried::AdaptationSetsUnread { .. }) {
      fail(format!("{uncarried:?}, of no such APS"));
    }
    // Each refused picture's sets hold the track until none can read it.
    if matches!(uncarried, Uncarried::ReferencesRefused { .. }) {
      fail(format!("{uncarried:?}, of no such picture"));
    }
    if let Uncarried::RandomAccess { at, .. } = uncarried {
      let named = offers
        .iter()
        .position(|offer| !offer.lost && offer.at.1 * 1000 == micro(at))
        .unwrap_or_else(|| panic!("{what}: a point named of no packet: {at:?}"));
      if fates[named] != Fate::Written {
        fail(format!("packet {named} named, and it {:?}", fates[named]));
      }
      fates[named] = Fate::Said;
    }
  }
  muxer
    .finish()
    .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
  let told = foretold(road, again, offers);
  if let Some(at) = (0..fates.len()).find(|&at| fates[at] != told[at].fate) {
    fail(format!(
      "packet {at} {:?}, and the rulings have it {:?}: {:?}",
      fates[at], told[at].fate, reasons[at]
    ));
  }

  // The pictures taken, and of them those a reader of the whole file decodes:
  // the others are after a point named.
  let taken: Vec<usize> = (0..offers.len())
    .filter(|&at| fates[at] != Fate::Refused)
    .collect();
  for &at in taken.iter().filter(|&&at| !told[at].sound) {
    let point = taken
      .iter()
      .rev()
      .find(|&&point| point <= at && offers[point].key);
    if point.is_none_or(|&point| fates[point] != Fate::Said) {
      fail(format!("picture {at} of an APS no reader has, unsaid"));
    }
  }
  let sound = |pictures: &[Shown], from: usize| -> Vec<Shown> {
    pictures
      .iter()
      .filter(|picture| {
        taken
          .iter()
          .any(|&at| at >= from && told[at].sound && picture.at == Some(offers[at].at.0 * 1000))
      })
      .cloned()
      .collect()
  };
  // The raw stream's, from a place on.
  let expected = |from: usize| -> Seen {
    let packets = raw(source, offers, again, from);
    let bytes: Vec<u8> = packets
      .iter()
      .flat_map(|(bytes, (pts, dts))| [&pts.to_le_bytes()[..], &dts.to_le_bytes(), bytes].concat())
      .collect();
    once(&known.raw, folded(&bytes), || {
      seen_raw(source.codec, &packets)
    })
  };

  // The file from its start: its packets, its keys, its pictures.
  let written = folded(&std::fs::read(target).expect("the file"));
  let read = |from: Option<i64>| once(&known.file, (written, from), || seen_file(target, from));
  let (seen, keys) = read(None);
  let times: Vec<_> = taken
    .iter()
    .map(|&at| offers[at].at)
    .map(|(pts, dts)| (Some(pts * 1000), Some(dts * 1000)))
    .collect();
  // Matroska writes no decode time (L259).
  let carried = if road.name == "mkv" {
    times
      .iter()
      .map(|times| times.0)
      .eq(seen.packets.iter().map(|times| times.0))
  } else {
    times == seen.packets
  };
  if !carried {
    fail(format!(
      "its packets' times {:?}, not {times:?}",
      seen.packets
    ));
  }
  // Its samples, each of the packet offered: as it was, of a source that
  // states its record; else as its entry holds it.
  for (&at, sample) in taken.iter().zip(samples_of(target)) {
    let wrong = if road.given {
      (sample.bytes != held(&offers[at])).then(|| "not the packet offered".to_owned())
    } else {
      let holds_none = |entry: &[u8; 4]| !forbidden(entry).is_empty();
      assert!(
        sample
          .entry
          .as_ref()
          .is_none_or(|entry| holds_none(entry) != road.in_band),
        "{what}: the premise: the entry its road names"
      );
      let apss = source.aps.as_ref().map_or(&[][..], |apss| &apss[..]);
      sampled(source.codec, &sample, &source.held(&offers[at]), apss)
    };
    if let Some(why) = wrong {
      let entry = sample.entry.as_ref().map(|entry| entry.escape_ascii());
      let entry = entry.map_or_else(String::new, |entry| format!(" of `{entry}`"));
      fail(format!("the sample{entry} of packet {at}: {why}"));
    }
  }
  let advertised: Vec<i64> = taken
    .iter()
    .filter(|&&at| offers[at].key)
    .map(|&at| offers[at].at.0 * 1000)
    .collect();
  if keys != advertised {
    fail(format!("its keys {keys:?}, not {advertised:?}"));
  }
  if let Some(why) = other(&sound(&seen.pictures, 0), &sound(&expected(0).pictures, 0)) {
    fail(format!("from its start, {why}"));
  }
  if seen.pictures.len() > taken.len() {
    fail(format!(
      "{} pictures of {}",
      seen.pictures.len(),
      taken.len()
    ));
  }

  // And from each key.
  for &at in taken.iter().filter(|&&at| offers[at].key) {
    let (shown, decoded) = offers[at].at;
    // FLV's index is of decode times.
    let sought = if road.name == "flv" { decoded } else { shown };
    let (seen, _) = read(Some(sought * 1000));
    if seen.packets.first().map(|times| times.0) != Some(Some(shown * 1000)) {
      fail(format!(
        "a seek to {shown} ms lands at {:?}",
        seen.packets.first()
      ));
      continue;
    }
    let expected = expected(at);
    match fates[at] {
      Fate::Said => {
        let all: Vec<Shown> = expected
          .pictures
          .into_iter()
          .filter(|picture| {
            taken
              .iter()
              .any(|&at| picture.at == Some(offers[at].at.0 * 1000))
          })
          .collect();
        if seen.pictures == all {
          fail(format!(
            "its key at {shown} ms named, and it gives every picture"
          ));
        }
      }
      _ => {
        if let Some(why) = other(&sound(&seen.pictures, at), &sound(&expected.pictures, at)) {
          fail(format!("from its key at {shown} ms, {why}"));
        }
      }
    }
  }

  let offered = offers.iter().filter(|offer| !offer.lost).count();
  let said = fates.contains(&Fate::Said);
  let at = 2 * usize::from(taken.len() != offered) + usize::from(said);
  let counts = &mut outcome.counts;
  let row = match counts.iter().position(|(way, _)| *way == cell.way) {
    Some(row) => row,
    None => {
      counts.push((cell.way, [0; 4]));
      counts.len() - 1
    }
  };
  counts[row].1[at] += 1;
  outcome.failures.extend(failures);
}

/// How `seen` is not `expected`, where it is not.
fn other(seen: &[Shown], expected: &[Shown]) -> Option<String> {
  if seen == expected {
    return None;
  }
  let right = seen
    .iter()
    .filter(|picture| expected.contains(picture))
    .count();
  let at = seen.iter().zip(expected).position(|(a, b)| a != b);
  Some(format!(
    "{} pictures, {right} right, of {}: first {:?}, not {:?}",
    seen.len(),
    expected.len(),
    at.map(|at| &seen[at]),
    at.map(|at| &expected[at]),
  ))
}

/// A packet of `bytes`, a key or not.
fn video_packet(bytes: &[u8], key: bool) -> Video {
  let flags = if key {
    PacketFlags::KEY
  } else {
    PacketFlags::empty()
  };
  mediaencode::mediaspine::packet::VideoPacket::new(bytes_of(bytes), Default::default())
    .with_duration(Some(ms(APART)))
    .with_flags(flags)
}

fn cells(resumes: &[Resume], filters: &[Filter]) -> Vec<Cell> {
  let mut cells = Vec::new();
  for way in WAYS {
    for before in [Before::Whole, Before::Again, Before::Lost] {
      for &resume in resumes {
        for &filter in filters {
          cells.push(Cell {
            way,
            before,
            resume,
            filter,
          });
        }
      }
    }
  }
  cells
}

/// **L277**, of x264's streams ([the law](self)).
#[test]
fn l277_h264_every_way_a_set_changes() {
  let Some(corpus) = Corpus::new() else { return };
  let source = Source::encoded(&corpus, AVCodecID::AV_CODEC_ID_H264);
  product(
    &corpus,
    "h264",
    &source,
    roads_of(source.codec),
    &cells(&[Resume::Idr, Resume::Inter], &[Filter::Kept]),
  );
}

/// **L277**, of x265's ([the law](self)).
#[test]
fn l277_hevc_every_way_a_set_changes() {
  let Some(corpus) = Corpus::new() else { return };
  let source = Source::encoded(&corpus, AVCodecID::AV_CODEC_ID_HEVC);
  product(
    &corpus,
    "hevc",
    &source,
    roads_of(source.codec),
    &cells(
      &[
        Resume::Idr,
        Resume::Cra,
        Resume::Bla(16),
        Resume::Bla(17),
        Resume::Bla(18),
        Resume::Inter,
      ],
      &[Filter::Kept],
    ),
  );
}

/// **L277**, of VVenC's ([the law](self)).
#[test]
fn l277_vvc_every_way_a_set_changes() {
  let Some(corpus) = Corpus::new() else { return };
  let source = Source::vvenc(&corpus);
  let mut all = cells(
    &[Resume::Idr, Resume::Cra, Resume::Gdr, Resume::Inter],
    &[
      Filter::Kept,
      Filter::Prefix,
      Filter::Suffix,
      Filter::Restored,
      Filter::Recorded,
      Filter::Repeated,
    ],
  );
  all.extend(cells(&[Resume::Recovering], &[Filter::Kept]));
  product(&corpus, "vvc", &source, roads_of(source.codec), &all);
}

/// **L277**, of the three codecs' streams copied, their records stated by their
/// source and their packets written as they are ([the law](self)).
///
/// PLANT: a record that is there not read; a set in a packet passed over, or
/// taken for a reason to refuse it; the packet rewritten.
#[test]
fn l277_copied_every_way_a_set_changes() {
  let Some(corpus) = Corpus::new() else { return };
  let h264 = Source::encoded(&corpus, AVCodecID::AV_CODEC_ID_H264);
  let hevc = Source::encoded(&corpus, AVCodecID::AV_CODEC_ID_HEVC);
  let vvc = Source::vvenc(&corpus);
  let (idr, inter) = (Resume::Idr, Resume::Inter);
  for (name, source, resumes, filter) in [
    ("h264-copied", h264, &[idr, inter][..], Filter::Kept),
    (
      "hevc-copied",
      hevc,
      &[idr, Resume::Cra, Resume::Bla(16), Resume::Bla(17), inter],
      Filter::Kept,
    ),
    (
      "vvc-copied",
      vvc,
      &[idr, Resume::Cra, Resume::Gdr, inter],
      Filter::Repeated,
    ),
  ] {
    let roads = given_roads_of(source.codec);
    product(&corpus, name, &source, roads, &cells(resumes, &[filter]));
  }
}

/// **L284 — an APS that only packets held is not known to be read at a later
/// random access point that does not repeat it, and that is said, once a
/// track** (Codex final review of bebd091, 105's other half). VVenC's stream
/// A, its configuration of its parameter sets alone, in every container. Where
/// its second point holds its own APS, the file starts there and nothing is
/// said. Where the packet before holds that APS instead, by a suffix APS that
/// the point's picture reads, the whole file is the raw stream's and a reader
/// that starts at the point does not give its pictures, nor does the raw
/// stream cut there: `Uncarried::AdaptationSetsUnread`, once, a third point
/// being in the same case.
///
/// PLANT: said of no point; of one that holds its own; of each; as
/// `Uncarried::RandomAccess`.
#[test]
fn l284_an_aps_that_only_packets_held_is_said_not_to_be_judged() {
  use mediaencode_ffmpeg::mux::Uncarried;
  let Some(corpus) = Corpus::new() else { return };
  let source = Source::vvenc(&corpus);
  let count = source.pictures[0].len();
  let point = source.second;
  let configuration = start_coded(&source.sets[0].iter().map(Vec::as_slice).collect::<Vec<_>>());
  for road in roads_of(source.codec) {
    for repeated in [true, false] {
      let what = format!("{}, repeated {repeated}", road.name);
      let path = output(&corpus, &format!("l284-{}-{repeated}", road.name));
      let row = (source.row)(road.tag, &configuration);
      let mut muxer = muxer_into(&path, (road.container)(), vec![row]);
      // Each picture's packet, then the first picture's again, a third point in
      // the case of the second; and the raw stream's.
      let mut raw = Vec::new();
      for at in 0..=count {
        let aps = match at {
          0 => Some((0, false)),
          _ if at == point && repeated => Some((1, false)),
          _ if at == count && repeated => Some((0, false)),
          _ if at + 1 == point && !repeated => Some((1, true)),
          _ if at + 1 == count && !repeated => Some((0, true)),
          _ => None,
        };
        let units = source.units(0, at % count, None);
        let coded = &source.pictures[0][at % count];
        let shown = (coded.shown + if at == count { count as i64 } else { 0 }) * APART;
        let decoded = at as i64 * APART;
        let packet = video_packet(&source.unit(&[], aps, &units), coded.key);
        muxer
          .write_video(video_at(&packet, Some(shown), decoded))
          .unwrap_or_else(|error| panic!("{what}: packet {at}: {error:?}"));
        let sets = if at == 0 { &source.sets[0][..] } else { &[] };
        raw.push((source.unit(sets, aps, &units), (shown, decoded)));
      }
      let lines: Vec<_> = muxer
        .report()
        .uncarried()
        .iter()
        .filter(|line| {
          matches!(
            line,
            Uncarried::AdaptationSetsUnread { .. } | Uncarried::RandomAccess { .. }
          )
        })
        .cloned()
        .collect();
      muxer.finish().expect("finish");
      let track = TrackIndex::new(0);
      let said = [Uncarried::AdaptationSetsUnread { track }];
      assert_eq!(lines, said[usize::from(repeated)..], "{what}");

      let whole = seen_raw(source.codec, &raw).pictures;
      assert_eq!(whole.len(), count + 1, "{what}: the premise");
      let (seen, keys) = seen_file(&path, None);
      assert_eq!(keys.len(), 3, "{what}: the premise");
      assert_eq!(other(&seen.pictures, &whole), None, "{what}");
      // From the second point: its picture, and those shown after it.
      let (shown, decoded) = raw[point].1;
      assert_eq!(keys[1], shown * 1000, "{what}");
      let from: Vec<Shown> = whole
        .into_iter()
        .filter(|picture| picture.at >= Some(shown * 1000))
        .collect();
      let sought = if road.name == "flv" { decoded } else { shown };
      let (seen, _) = seen_file(&path, Some(sought * 1000));
      assert_eq!(seen.pictures == from, repeated, "{what}: from {shown} ms");
      let mut cut = raw[point..].to_vec();
      cut[0].0 = [&configuration[..], &cut[0].0].concat();
      let cut = seen_raw(source.codec, &cut).pictures;
      assert_eq!(cut == from, repeated, "{what}: the raw stream cut there");
    }
  }
}

/// VVenC 1.13.1's stream A: eleven pictures of 128x96, two groups of four, the
/// second's CRA, its leading pictures reading the group before.
///
/// `ffmpeg -f lavfi -i testsrc2=size=128x96:rate=25,noise=alls=6:allf=t:all_seed=1
/// -frames:v 11 -pix_fmt yuv420p a.yuv`, then `vvencFFapp -c gop4.cfg -i
/// a.yuv -s 128x96 -fr 25 -f 11 -ip 8 -dr cra --preset faster --POC0IDR 1 --qp
/// 41`, `gop4.cfg` being the encoder's own groups cut to four:
///
/// ```text
/// GOPSize : 4
/// Frame1 : B 4 -1 0.0  0.0  0 0 1.0 0 0 0 0 0 0 0 1 1 4 1 1 4
/// Frame2 : B 2  0 -4.9 0.22 0 0 1.0 0 0 0 0 0 0 1 1 1 2 1 1 -2
/// Frame3 : B 1  3 -5.4 0.25 0 0 1.0 0 0 0 0 0 0 2 1 1 1 2 2 -1 -3
/// Frame4 : B 3  3 -5.4 0.25 0 0 1.0 0 0 0 0 0 0 2 2 2 1 3 1 1 -1
/// ```
///
/// Its two APSs, at its IDR and its CRA picture, are both of key 7 and signal
/// the filters of one count each, so that either parses where the other does:
/// the content was chosen for it.
pub(super) const VVENC_A: &str = "000000010079004b0210800000804081846a0047ffeb084d958c10209c02a252adea544a472290cc118f1400\
  0003000400000300646200000001008100002040c22e182000000001008907922a70159a2616590000010041\
  c40141e0f180dc9384cf352a1ad860dbbd69651db99ecd34485136e9adf785868ef834962b19f1ea27209301\
  b0e98fe4d3431bd76393bcfc88fe75128f1ac5d9267d01197754f43eb297008b88ad9c2591e0b837b7417a3c\
  407ef9c70bef987283184614f861d6075d1315ceffa75e8f744a4b0cc7231a5c6525d3fc49fed4d22ff57d28\
  6d2e96f807d7db51dbb24b05ddb888e36c33034b8d94afcf62296fb4aec07e18f4a47d611b1653a12ff7d6c4\
  0906067ed8d666372330a47cafa8e573995e206bc8d3635a1aecdd5fd46bb618b93de2727a8e0222e78d7ac6\
  f0f4148f8d848767182267bd8bb22c34cbf712ad69d727763e3f49f0be514d74212cb161bebdd791ffeeb214\
  25536755956bd71b92e2bdc9b3a480e19e6655b431a432af70c249ad92dac11b5dbe0130a6d7011c1d853287\
  3a9a25b1bc577a3021de7bb55341ba59753540c04de39114594d6443e513b23e147d1bdab98196ef8ab2f778\
  2d62123e930725e720c97a4c708085e3ce9f6175ff07fe664e0e3bddcb02f7eb22e8432454a79fb9edcc151d\
  30085a1c5d87949843c9031a800173f5e3c4ed78bf343d8b37782fa9b3fd72f1ab72d52758b481431014ec94\
  411b91fee7192360f7cecd87873e183c9758cc8b9c2b88fb8ba01e7187dd2e19374e7d1878052a84c265d7a8\
  28c0ad48f3cd9d168670e89fc4ccf9fc342c8aefa333acc4cf33c31e72b2f827f7263a2f56c527a54c1831e1\
  7fcb809bdac6aba6e97ac91a72a623d89c3592084d7f0d0c833a930fc6d556a8ad5fff53af46d4b599d64367\
  34e8e6d0411b80b249c3a31dbc722b800000000100019411d4010180feda04a8cfe72f38d4434a9a8c0836f9\
  2424a722b5469ed12d92afe6b41ed77ebc13631addf7e0d80ec4b55c012598832386e7ebdaed4da1c9a111e9\
  9ceaca1860b6e4999a048138d3e70083a220958c7490c82ebd5d874c8571e578e8f28b06ed0ac0f0a6540b9e\
  82cd5cdc2091260d8dd4eb005d60046c9e924a87dbc1a5182db86b264dac5b4a46cda72a551b36dbd2cb4ec7\
  f1625a5dc60947eb96de4da121d2ca1b4928a800000001000a940995813180bf3bbe8000000001000b940596\
  40b0c005ec00000001000b940d9760b0c005ec000000010079004b0210800000804081846a0047ffeb084d95\
  8c10209c02a252adea544a472290cc118f14000003000400000300646200000001008100002040c22e182000\
  00000100890792486859090ec2610000010049c42141e81a306ea279c97b475b01a2b159b3e2302bd6eafb2a\
  bf953235580dc4007c3e967a64a9163c52a8034a1d29a7fe0a9367586d5be20ca1f8e0d8634781455508eb4a\
  59869beb799b8e1951f3701ad1529f57e19c32a4bdfcc0165da5ccd97dcab3ddf0368566eb41add643625a7d\
  4595ff38e0060d376433c628547d246ef359e72c56eea0787c7b58504477304dab2b38a8ed23f9e077f5d1e2\
  a453c043677f7f012548484ffccd3ccc3faaa8cb9999fb4b673daea81886315c2b033a3563b1f2786f8528d9\
  483a5af54cb9723f61db05cc11dff1611f95bacfcefc607b9e8b6a119c1cf7afeceaf809ab3026c29a4fa00e\
  ab2dfde7add748908759941368586ec7f55936b1f3ba74ea8521a4bc94c6e6eec8cb0258599cf8bc9291d91b\
  cfe3c01ba7a152b394c225c0f687825fcd36697c82833f8d36a5a3148c2cb5e821a078a9066240aa93b90ed8\
  b44d9e12c65e25e9a4dd541b82d74f8539e347f93d20da5975fa651f40258680ac27c96e8b53427f4b474f08\
  a15f71f8338af501bb1814f515d13f28fd262edbf86fa1cf960723706f7cfca67b49e25c6e7502f1ff9a18d0\
  99c214e51aecfedbd6f5144348d2e2e3c8fdffb98e1864f9c19fdc05b8d58727857254758e8935bf40fd7571\
  72a969cd208e5df660d57a86f6a7b5fecaa5b7b90b179cb399e0ed58d90cf556a1629784cdd29df69c358341\
  e17d09ed2b8a07b971db5518a37e2a24d441c8ded044260d856e414577350b4253f998a348771965c01b9e26\
  6b6653d4da54494758f5f2c0b575292ec1f0c8eb849840b6e6cecd21365ff0f411377f5e9a8d2a39721775cf\
  727ffadd093ce5b329db975e7c6a31dfa4d0901e6d7d8970287c8113ee699fe3e4a2d4b4a4824986f1556ded\
  980786e9ea28d3ee8c3c1617543f0b5755dc6e1cbf9813f346e313aa4000000001001a941995413180e2efaa\
  d0c48000000001001b94159600b0c056d16800000001001b941d9720b0c044a2d38000000001000a9429d12a\
  501218fb352e0d0e56a26093c4af195939f58dfcb33b46a1bd47967d2d20d4429db5f71d586ca3700aa0a13a\
  a1b46f534cd745a03da6ea1e491d567556fd4abc88c7c4d26f6cb7b426773a1765d4abf365319a167bb03b4f\
  fe6838786e01a1e2806d62bf1f074619770583f1533257de852f83e9ec00aac87cc51e19f119bb3f7db80000\
  0001000b9425916a8151805b01742d60";

/// VVenC's stream B, of [`VVENC_A`]'s SPS and another PPS: made so, but for
/// `noise=alls=4:allf=t:all_seed=7`, `--qp 43`, `--CbQpOffset=3` and
/// `--CrQpOffset=3`.
const VVENC_B: &str = "000000010079004b0210800000804081846a0047ffeb084d958c10209c02a252adea544a472290cc118f1400\
  0003000400000300646200000001008100002040c22e1cc601000000010089079266987942ab87b440000001\
  0041c40141e044606e0567eebe3b6aebd6197e633cd7f5b028c01040e01222daba325dd36e59fe807eedf731\
  f37588c58cf93a559162af4b6460c13f5d19b22541c717db84f09536ddb00181e95fe0a4e8781b0f5a5cf285\
  c7c1432b07ae30c716c6f57f0119b321fd2226e91ae2376cf5f459649d1a5aa5a0161919e22b1a95ed67e74c\
  2bc85b1450b1976e211325e2e4bb042c69ebe84da71e9c48144fb7b6c44344729a9313128343747a87d5bb67\
  78d0dc49cd76e092e6c9265aa7702efd357460eeb544c85131f6bc61841bfa435a9f60f18a82c68a7f873b12\
  dfa36c02280a7471b3a8249f5164badcabc9ac8c8f8ca867a7b06a391b6c6a43fe818e00fcecec7e6126ae51\
  2222680d8b92bc408352ae95f0b1fb1cafc756cac8f12bf942474c2293fd34dba9fbfcf13a6aa05ac274e27f\
  2f9d5d159d688d9e01d585c683572f96627b522354dc2a538d00e6cd0c27021638bc59dd53729ef185464627\
  b556cbb2c0b1033fb4496f64c706e6d87436b37d6ea36d121d9708ca21748cf021cb7fe8d77f760ebe0c5d75\
  41e45e63cffaffe8d53a0800a83107cb8ac0d42ecb0da6ef7786b5080000000100019411d4011180fed93450\
  f8b4001e0904e7871c9469356818662f5cbf3b5848b93586a62d780f5229a34ccc900b9ec33958be34d1761c\
  b144a1eb5011d92f660350d31a2c3354a5d511f4e79f41b3a17ac3e21be8776c5f89a1f81479b9f5d259895f\
  755b387046a21e33cab0f6768cb0804ecbd283bfa1080f5a3e4dfc233096dfbe4000000001000a9409958151\
  8004f400000001000b94059640c0c008e800000001000b940d9760c0c008e8000000010079004b0210800000\
  804081846a0047ffeb084d958c10209c02a252adea544a472290cc118f140000030004000003006462000000\
  01008100002040c22e1cc6010000000100890792ac0a5710d74b2c800000010049c42141e81e306deb563ddd\
  36bb4d4c297e87b35e3ff432af877f89fa69924c704978830d8330681f21b3432e2600b91fb29b28bd37304d\
  d04513c618dfb24995f0aa784f53f077417baaacc0c7f98296c4d165c57755234519cda498fc874cde213591\
  7c397e80611912e230328962bc387a4dbf8e6558354dff6302ba0ca787636ab82b73828857519db97fac3027\
  80c0b19ea73bc2d950e2d68198cfefbba44e3b9736b6eb709c5e19991398e526f5714f20ffadeb91b45c3193\
  f50ada44dead5373170d6abf1e999f53ea63bc2e7b967a60d663ea104645f9bdf8660694c98f8fc4c481cf04\
  aa51150eb2275b4e740983ac28befb1afc623fbcefedffaa7ee6d456ff6a544db54b0b6eaed7f58be043a67b\
  9650f674e1d346ab8cc75ac6155ef812b41ab3ccc36b733759ec7d2d47104ad6ecf61178c0b9ade82146cb53\
  92ab65737d5ab89296c5ede05cfb4c70fd2857298c6978f96b8bf08f9dd25b916cf133e4caecc0253b690cfe\
  8903ed142e9000635eac3e9d83b2fa662b01e76324150f671e48e78edb26afd3321ef9b660faeeb1a5b9ba99\
  aa66d7bdab4d86edc83cdc57c89ade2a556683c34840a1aa23a4724e9774a192eca16f37309bca22fa8196a6\
  8a8acedcffb0753216c6be0662a1abd23ee73468cf36e3b4a44a79bffd8f2bdf1e9b508000000001001a9419\
  954151803d0512f75000000001001b94159600c0c05d4000000001001b941d9720c0c05d4000000001000a94\
  29d12a50141873d28382c550da63ed0e1c72803780de2851476b9eb3604750eae527b3269d54e37a330cf912\
  17765ee000000001000b9425916a817180194d29";
