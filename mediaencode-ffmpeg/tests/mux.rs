//! The FFmpeg muxer over real containers: what it writes, read back by
//! the FFmpeg demuxer.
//!
//! The media is the corpus `mediadecode-ffmpeg`'s lanes generate with the
//! `ffmpeg` CLI, shared by path, and so is the generic remux — written
//! against the `Demuxer` and `Muxer` faces alone — which the
//! `generic_remux` lane there runs over a muxer that records and this
//! lane runs over the FFmpeg muxer.

#[path = "../../mediadecode-ffmpeg/tests/support/mod.rs"]
mod support;

/// The bytes each thread of the lane allocates, counted for the laws that
/// judge what a write allocates (L151): the system's allocator, each
/// allocation's size added to the allocating thread's own count, so that
/// the lane's parallel laws count apart — and one allocation a thread
/// names ([`starved!`]) refused, as an exhausted allocator refuses it
/// (L160).
struct Counting;

std::thread_local! {
  static ALLOCATED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
  /// The allocations to come until the one refused: none at zero.
  static COUNTDOWN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

fn count(bytes: usize) {
  let _ = ALLOCATED.try_with(|allocated| allocated.set(allocated.get() + bytes as u64));
}

/// Whether this allocation of this thread is the one it names refused,
/// counting it down.
fn starving() -> bool {
  COUNTDOWN
    .try_with(|countdown| match countdown.get() {
      0 => false,
      1 => {
        countdown.set(0);
        true
      }
      left => {
        countdown.set(left - 1);
        false
      }
    })
    .unwrap_or(false)
}

/// Refuses the `n`-th allocation this thread makes from now, and no other;
/// none at zero (L160).
fn refuse_allocation(n: u64) {
  COUNTDOWN.with(|countdown| countdown.set(n));
}

// SAFETY: every call is the system allocator's, with the caller's own
// arguments, or a refusal — the null pointer `GlobalAlloc` answers an
// exhausted allocator with, the block `realloc` was handed left as it is;
// the count and the refusal touch no allocation, thread-locals of constant
// initializers, `try_with` answering nothing once the thread's are gone.
unsafe impl std::alloc::GlobalAlloc for Counting {
  unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
    if starving() {
      return std::ptr::null_mut();
    }
    count(layout.size());
    // SAFETY: the caller's layout, as `GlobalAlloc::alloc` takes it.
    unsafe { std::alloc::System.alloc(layout) }
  }

  unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
    if starving() {
      return std::ptr::null_mut();
    }
    count(layout.size());
    // SAFETY: as `alloc`.
    unsafe { std::alloc::System.alloc_zeroed(layout) }
  }

  unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
    if starving() {
      return std::ptr::null_mut();
    }
    count(new_size);
    // SAFETY: the caller's block, layout and size, as `GlobalAlloc::realloc`
    // takes them.
    unsafe { std::alloc::System.realloc(ptr, layout, new_size) }
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
    // SAFETY: the caller's block and layout, as `GlobalAlloc::dealloc`
    // takes them.
    unsafe { std::alloc::System.dealloc(ptr, layout) }
  }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The bytes this thread has allocated so far.
fn allocated() -> u64 {
  ALLOCATED.with(std::cell::Cell::get)
}

/// `$muxer.$write($packet)`, its packet made first — and, where the write
/// refuses it, by the face's name or the muxer's, nothing allocated by the
/// write: every rule is judged on borrowed bytes and counted lengths before
/// anything is allocated (R15, Codex R14 3: decide first, pay after).
/// Every refusal the laws make goes through it.
macro_rules! refusing {
  ($muxer:ident . $write:ident ( $packet:expr )) => {{
    let packet = $packet;
    let before = allocated();
    let result = $muxer.$write(packet);
    let spent = allocated() - before;
    if matches!(
      result,
      Err(MuxError::Backend { .. } | MuxError::Refused { .. })
    ) {
      assert_eq!(
        spent, 0,
        "a refused packet allocated {spent} bytes: {result:?}"
      );
    }
    result
  }};
}

/// `$muxer.$write($packet)`, its packet made first, the write's `$n`-th
/// allocation refused, as an exhausted allocator refuses it, and no other
/// (L160).
macro_rules! starved {
  ($n:expr, $muxer:ident . $write:ident ( $packet:expr )) => {{
    let packet = $packet;
    refuse_allocation($n);
    let result = $muxer.$write(packet);
    refuse_allocation(0);
    result
  }};
}

use std::{
  fs::File,
  io::{self, Seek, SeekFrom, Write},
  num::NonZeroI32,
  path::{Path, PathBuf},
  sync::{
    Arc,
    atomic::{AtomicU32, Ordering},
  },
};

use mediadecode::{
  Timebase, Timestamp,
  demuxer::{
    AttachmentTrackPacket, AudioTrackPacket, DemuxedPacket, Demuxer, SubtitleTrackPacket,
    TrackDisposition, TrackIndex, TrackInfo, TrackKind, VideoTrackPacket,
  },
};
use mediadecode_ffmpeg::{CodecId, Ffmpeg, FfmpegDemuxer, FfmpegOwnedDemuxer};
use mediaencode::{
  MuxError, MuxRefusal, Muxer,
  mediaspine::{
    demuxer::{AttachmentPacket, AttachmentTrackParams, Chapter, TrackParams},
    mediatime::Rounding,
    packet::PacketFlags,
    track::{AttachedFile, TrackDescription},
  },
};
use mediaencode_ffmpeg::{
  AutomaticFilter, BitRateBox, ContainerName, FfmpegMuxRefusal, FfmpegMuxer, FfmpegOwnedMuxer,
  Found, LayoutReadBack, MuxFault, MuxOpenError, MuxOptions, MuxStage, OutputError, OutputText,
  PayloadRule, Rewrite, SideDataFate, Uncarried, Why, Withheld, WriteBtrt, WrittenPart,
};
use mediaio_ffmpeg::{
  CodecTicket, FfmpegBytes, PacketLimits,
  extras::{AttachmentPacketExtra, SideDataEntry},
};
use smol_bytes::Utf8Bytes;
use support::{Corpus, remux};

/// The codec parameters a row carries — the side-data carrier the FFmpeg
/// muxer's table takes.
fn ticket(row: &TrackInfo<Ffmpeg>) -> CodecTicket {
  row.extra().ticket().clone()
}

fn millis() -> Timebase {
  Timebase::new(1, NonZeroI32::new(1000).expect("non-zero"))
}

fn ms(value: i64) -> Timestamp {
  Timestamp::new(value, millis())
}

/// What a row declares, owned, for comparing two files' tables.
#[derive(Debug, PartialEq)]
struct Row {
  kind: TrackKind,
  codec: CodecId,
  language: Option<String>,
  disposition: TrackDisposition,
  filename: Option<String>,
  mime_type: Option<String>,
}

fn rows(path: &Path) -> Vec<Row> {
  let demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  demuxer
    .tracks()
    .iter()
    .map(|row| Row {
      kind: row.kind(),
      codec: row.params().codec(),
      language: row.language().map(|text| text.as_str().to_owned()),
      disposition: row.disposition(),
      filename: row.filename().map(|text| text.as_str().to_owned()),
      mime_type: row.mime_type().map(|text| text.as_str().to_owned()),
    })
    .collect()
}

/// One packet as a file holds it.
#[derive(Debug, PartialEq)]
struct Seen {
  bytes: Vec<u8>,
  pts: Option<Timestamp>,
  dts: Option<Timestamp>,
  /// Compared only where the container records it per packet: a cue's.
  duration: Option<Timestamp>,
  key: bool,
}

/// Every packet of `path`, per track, in the order the demuxer delivers
/// them.
fn packets(path: &Path) -> Vec<Vec<Seen>> {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  let mut out: Vec<Vec<Seen>> = demuxer.tracks().iter().map(|_| Vec::new()).collect();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    let track = packet.track().get();
    let seen = match &packet {
      DemuxedPacket::Video(p) => {
        let p = p.packet();
        Seen {
          bytes: p.data().as_ref().to_vec(),
          pts: p.pts(),
          dts: p.dts(),
          duration: None,
          key: p.flags().contains(PacketFlags::KEY),
        }
      }
      DemuxedPacket::Audio(p) => {
        let p = p.packet();
        Seen {
          bytes: p.data().as_ref().to_vec(),
          pts: p.pts(),
          dts: p.dts(),
          duration: None,
          key: p.flags().contains(PacketFlags::KEY),
        }
      }
      DemuxedPacket::Subtitle(p) => {
        let p = p.packet();
        Seen {
          bytes: p.data().as_ref().to_vec(),
          pts: p.pts(),
          dts: p.pts(),
          duration: p.duration(),
          key: p.flags().contains(PacketFlags::KEY),
        }
      }
      DemuxedPacket::Data(p) => {
        let p = p.packet();
        Seen {
          bytes: p.data().as_ref().to_vec(),
          pts: p.pts(),
          dts: p.pts(),
          duration: p.duration(),
          key: p.flags().contains(PacketFlags::KEY),
        }
      }
      DemuxedPacket::Attachment(p) => Seen {
        bytes: p.packet().data().as_ref().to_vec(),
        pts: None,
        dts: None,
        duration: None,
        key: false,
      },
    };
    out[track].push(seen);
  }
  out
}

fn chapters(path: &Path) -> Vec<Chapter<Ffmpeg>> {
  FfmpegOwnedDemuxer::open(path)
    .expect("open")
    .chapters()
    .to_vec()
}

/// Remuxes `source` into `container` at `out` through the generic remux
/// over the FFmpeg pair, answering what the muxer reported.
fn remux_through_ffmpeg(
  source: &Path,
  container: ContainerName,
  out: &Path,
) -> mediaencode_ffmpeg::MuxReport {
  let mut demuxer = FfmpegDemuxer::open(source).expect("open the source");
  let sink = File::create(out).expect("create the output");
  let mut report = None;
  remux(&mut demuxer, ticket, |table, chapters| {
    let (muxer, opened) =
      FfmpegMuxer::open(sink, container, table, chapters, PacketLimits::default())
        .expect("the muxer opens");
    report = Some(opened);
    muxer
  });
  report.expect("the muxer was opened")
}

fn output(corpus: &Corpus, name: &str) -> PathBuf {
  corpus.dir().join(name)
}

/// **L1 — a Matroska remux into Matroska keeps everything both rows
/// carry.** Through the generic remux over the FFmpeg pair, the copy
/// reads back with the source's table — each track's kind, codec,
/// language and disposition, the font's filename and MIME type — its
/// chapters, and every packet's bytes, timestamps and key flag (and a
/// cue's duration), with nothing reported.
#[test]
fn l1_a_matroska_remux_into_matroska_keeps_what_both_rows_carry() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.remux_source_mkv();
  let copy = output(&corpus, "l1.mkv");
  let report = remux_through_ffmpeg(&source, ContainerName::MATROSKA, &copy);
  assert!(report.is_empty(), "Matroska carries it all: {report:?}");

  let (before, after) = (rows(&source), rows(&copy));
  assert_eq!(after, before, "the table");
  assert!(
    before
      .iter()
      .any(|row| row.language.as_deref() == Some("jpn"))
      && before
        .iter()
        .any(|row| row.disposition.contains(TrackDisposition::FORCED)),
    "the premise: the source declares languages and a forced track",
  );
  assert_eq!(chapters(&copy), chapters(&source), "the chapters");
  assert_eq!(chapters(&source).len(), 2, "the premise: two chapters");

  let (before, after) = (packets(&source), packets(&copy));
  assert_eq!(after.len(), before.len());
  for (track, (after, before)) in after.iter().zip(&before).enumerate() {
    assert!(!before.is_empty(), "the premise: track {track} has packets");
    assert_eq!(after, before, "track {track}'s packets");
  }
  assert_eq!(
    before[3],
    vec![Seen {
      bytes: support::FONT_PAYLOAD.to_vec(),
      pts: None,
      dts: None,
      duration: None,
      key: false,
    }],
    "the font, whole",
  );
}

/// **L2 — into MP4, SubRip is refused by name and the font is
/// reported.** MP4 stores no SubRip, so a table carrying it is refused at
/// open — nothing written — naming the track and the codec. Without it,
/// the muxer opens and reports the font MP4 has no place for; video and
/// audio come back packet for packet, and no attachment does.
#[test]
fn l2_into_mp4_subrip_is_refused_by_name_and_the_font_is_reported() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let target = output(&corpus, "l2.mp4");

  let table = |keep: &dyn Fn(TrackKind) -> bool| {
    let mut demuxer = FfmpegDemuxer::open(&source).expect("open the source");
    let mut files: Vec<Option<_>> = demuxer.tracks().iter().map(|_| None).collect();
    let mut timed = Vec::new();
    while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
      match packet {
        DemuxedPacket::Attachment(attachment) => {
          let (track, payload) = attachment.into_parts();
          files[track.get()] = Some(payload);
        }
        packet => timed.push(packet),
      }
    }
    let mut kept = Vec::new();
    let mut table = Vec::new();
    for (index, (row, file)) in demuxer.tracks().iter().zip(files).enumerate() {
      if keep(row.kind()) {
        kept.push(index);
        table.push(
          TrackDescription::from_track_info(&**row, file, ticket(row)).expect("a description"),
        );
      }
    }
    (table, kept, timed)
  };

  let (everything, _, _) = table(&|_| true);
  let refused = FfmpegMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    everything,
    &[],
    PacketLimits::default(),
  );
  match refused {
    Err(MuxOpenError::CodecNotCarried { track, codec }) => {
      assert_eq!((track.get(), codec), (2, CodecId::SUBRIP));
    }
    other => panic!("expected the SubRip track refused by name, got {other:?}"),
  }
  assert_eq!(
    std::fs::metadata(&target).expect("the file").len(),
    0,
    "nothing was written"
  );

  let (without_cues, kept, timed) = table(&|kind| kind != TrackKind::Subtitle);
  let (mut muxer, report) = FfmpegMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    without_cues,
    &[],
    PacketLimits::default(),
  )
  .expect("the muxer opens without the cues");
  assert!(
    report.uncarried().contains(&Uncarried::Attachment {
      track: TrackIndex::new(2)
    }),
    "the font is reported: {report:?}",
  );
  for packet in timed {
    let Some(index) = kept.iter().position(|&kept| kept == packet.track().get()) else {
      continue;
    };
    let track = TrackIndex::new(index);
    let routed = match packet {
      DemuxedPacket::Video(p) => {
        DemuxedPacket::Video(VideoTrackPacket::new(track, p.into_parts().1))
      }
      DemuxedPacket::Audio(p) => {
        DemuxedPacket::Audio(AudioTrackPacket::new(track, p.into_parts().1))
      }
      other => panic!("only video and audio are kept: {other:?}"),
    };
    muxer
      .write_packet(routed)
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("the container is finished");

  let written = rows(&target);
  assert_eq!(
    written.iter().map(|row| row.kind).collect::<Vec<_>>(),
    vec![TrackKind::Video, TrackKind::Audio],
    "video and audio, and no attachment",
  );
  let (before, after) = (packets(&source), packets(&target));
  for (track, source_track) in [(0, 0), (1, 1)] {
    let bytes = |seen: &[Seen]| seen.iter().map(|p| p.bytes.clone()).collect::<Vec<_>>();
    assert_eq!(
      bytes(&after[track]),
      bytes(&before[source_track]),
      "track {track}'s bytes"
    );
  }
}

/// **L3 — an MP3's cover art reaches MP4 as its cover.** The cover
/// track goes to MP4 as a picture of the cover kind, written once after
/// the header, and reads back as the attachment it was, byte for byte;
/// the audio comes with it.
#[test]
fn l3_an_mp3s_cover_art_reaches_mp4_as_its_cover() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.cover_art_mp3();
  let target = output(&corpus, "l3.mp4");
  let report = remux_through_ffmpeg(&source, ContainerName::MP4, &target);
  assert!(
    !report
      .uncarried()
      .iter()
      .any(|lost| matches!(lost, Uncarried::Attachment { .. })),
    "MP4 carries cover art: {report:?}",
  );

  let (before, after) = (packets(&source), packets(&target));
  let cover = |rows: &[Row], packets: &[Vec<Seen>]| {
    let index = rows
      .iter()
      .position(|row| row.kind == TrackKind::Attachment)
      .expect("a cover track");
    (rows[index].codec, packets[index][0].bytes.clone())
  };
  let (source_rows, target_rows) = (rows(&source), rows(&target));
  let (codec, bytes) = cover(&source_rows, &before);
  assert_eq!(codec, CodecId::PNG, "the premise: a PNG cover");
  assert_eq!(
    cover(&target_rows, &after),
    (codec, bytes),
    "the cover, whole"
  );
  let audio = |rows: &[Row], packets: &[Vec<Seen>]| {
    let index = rows
      .iter()
      .position(|row| row.kind == TrackKind::Audio)
      .expect("an audio track");
    packets[index]
      .iter()
      .map(|p| p.bytes.clone())
      .collect::<Vec<_>>()
  };
  assert_eq!(
    audio(&target_rows, &after),
    audio(&source_rows, &before),
    "the audio"
  );
}

/// Owned packets taken from a file for the refusal laws.
struct Sample {
  video: Vec<VideoTrackPacket<Ffmpeg, FfmpegBytes>>,
  font: Option<AttachmentTrackPacket<Ffmpeg, FfmpegBytes>>,
  audio: Option<AudioTrackPacket<Ffmpeg, FfmpegBytes>>,
}

/// The first `count` video packets of `path`, owned, and its first
/// attachment and audio packets.
fn owned_video_and_font(path: &Path, count: usize) -> Sample {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  let mut sample = Sample {
    video: Vec::new(),
    font: None,
    audio: None,
  };
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    match packet {
      DemuxedPacket::Video(p) if sample.video.len() < count => sample.video.push(p),
      DemuxedPacket::Attachment(p) if sample.font.is_none() => sample.font = Some(p),
      DemuxedPacket::Audio(p) if sample.audio.is_none() => sample.audio = Some(p),
      _ => {}
    }
    if sample.video.len() == count && sample.font.is_some() && sample.audio.is_some() {
      break;
    }
  }
  sample
}

/// A one-track table: `path`'s video track.
fn video_table(path: &Path) -> Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> {
  let demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  let row = demuxer
    .tracks()
    .iter()
    .find(|row| row.kind() == TrackKind::Video)
    .expect("a video track");
  vec![TrackDescription::from_track_info(&**row, None, ticket(row)).expect("a description")]
}

/// `packet` on track `track`, decoded at `dts` and presented at `pts`.
fn restamped(
  packet: &VideoTrackPacket<Ffmpeg, FfmpegBytes>,
  track: usize,
  pts: Option<i64>,
  dts: Option<i64>,
) -> VideoTrackPacket<Ffmpeg, FfmpegBytes> {
  let (_, packet) = packet.clone().into_parts();
  VideoTrackPacket::new(
    TrackIndex::new(track),
    packet.with_pts(pts.map(ms)).with_dts(dts.map(ms)),
  )
}

/// The portable refusal and the packet handed back, or a panic naming
/// what came instead.
fn refused<P: core::fmt::Debug>(
  result: Result<(), MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, P>>,
) -> (MuxRefusal, P) {
  match result {
    Err(MuxError::Refused { refusal, packet }) => (refusal, packet),
    other => panic!("expected a portable refusal, got {other:?}"),
  }
}

/// **L4 — every refusal hands the packet back.** On an open FFmpeg
/// muxer: a track it does not have, a packet of another kind, a missing
/// decode time, an earlier one, a presentation before its decode and an
/// attachment offered as a packet are refused by the face's names; an
/// equal decode time is refused by MP4's own name and admitted by
/// Matroska. Every refused packet comes back holding the very bytes it
/// was offered with, and nothing refused reaches the file.
#[test]
fn l4_every_refusal_hands_the_packet_back() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let Sample { video, font, audio } = owned_video_and_font(&source, 3);
  let (font, audio) = (font.expect("the font"), audio.expect("an audio packet"));
  assert_eq!(video.len(), 3, "the premise: three video packets");

  let target = output(&corpus, "l4.mp4");
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    video_table(&source),
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  muxer
    .write_video(restamped(&video[0], 0, Some(0), Some(0)))
    .expect("the first packet");
  muxer
    .write_video(restamped(&video[1], 0, Some(40), Some(40)))
    .expect("the second packet");

  let check = |offered: &VideoTrackPacket<Ffmpeg, FfmpegBytes>,
               back: &VideoTrackPacket<Ffmpeg, FfmpegBytes>| {
    assert_eq!(back.track(), offered.track());
    assert!(
      back.packet().data().ptr_eq(offered.packet().data()),
      "the very bytes it was offered with",
    );
    assert_eq!(back.packet().pts(), offered.packet().pts());
    assert_eq!(back.packet().dts(), offered.packet().dts());
  };

  let offered = restamped(&video[2], 5, Some(80), Some(80));
  let (refusal, back) = refused(refusing!(muxer.write_video(offered.clone())));
  assert!(matches!(refusal, MuxRefusal::UnknownTrack { track } if track.get() == 5));
  check(&offered, &back);

  let (_, audio_packet) = audio.into_parts();
  let offered_audio = AudioTrackPacket::new(TrackIndex::new(0), audio_packet);
  let (refusal, back) = refused(refusing!(muxer.write_audio(offered_audio.clone())));
  assert!(matches!(
    refusal,
    MuxRefusal::KindMismatch {
      expected: TrackKind::Video,
      offered: TrackKind::Audio,
      ..
    }
  ));
  assert!(back.packet().data().ptr_eq(offered_audio.packet().data()));

  let offered = restamped(&video[2], 0, Some(80), None);
  let (refusal, back) = refused(refusing!(muxer.write_video(offered.clone())));
  assert!(matches!(refusal, MuxRefusal::MissingDts { .. }));
  check(&offered, &back);

  let offered = restamped(&video[2], 0, Some(80), Some(20));
  let (refusal, back) = refused(refusing!(muxer.write_video(offered.clone())));
  assert!(matches!(refusal, MuxRefusal::NonMonotonicDts { .. }));
  check(&offered, &back);

  let offered = restamped(&video[2], 0, Some(60), Some(80));
  let (refusal, back) = refused(refusing!(muxer.write_video(offered.clone())));
  assert!(matches!(refusal, MuxRefusal::PtsBeforeDts { .. }));
  check(&offered, &back);

  let offered = restamped(&video[2], 0, Some(80), Some(40));
  match refusing!(muxer.write_video(offered.clone())) {
    Err(MuxError::Backend {
      refusal: FfmpegMuxRefusal::RepeatedDts { track, dts },
      packet: back,
    }) => {
      assert_eq!((track.get(), dts), (0, ms(40)));
      check(&offered, &back);
    }
    other => panic!("expected MP4's own refusal of a repeated decode time, got {other:?}"),
  }

  let offered_font = DemuxedPacket::Attachment(font.clone());
  let (refusal, back) = refused(refusing!(muxer.write_packet(offered_font)));
  assert!(matches!(refusal, MuxRefusal::Attachment { .. }));
  match back {
    DemuxedPacket::Attachment(back) => {
      assert!(back.packet().data().ptr_eq(font.packet().data()));
    }
    other => panic!("expected the attachment back, got {other:?}"),
  }

  muxer
    .write_video(restamped(&video[2], 0, Some(80), Some(80)))
    .expect("the third packet, advancing");
  muxer.finish().expect("the container is finished");
  assert_eq!(
    packets(&target)[0].len(),
    3,
    "only what was admitted was written"
  );

  // Matroska is not strict: the repeat is written.
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(output(&corpus, "l4.mkv")).expect("create"),
    ContainerName::MATROSKA,
    video_table(&source),
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  muxer
    .write_video(restamped(&video[0], 0, Some(0), Some(0)))
    .expect("the first packet");
  muxer
    .write_video(restamped(&video[1], 0, Some(40), Some(40)))
    .expect("the second packet");
  muxer
    .write_video(restamped(&video[2], 0, Some(80), Some(40)))
    .expect("a repeated decode time, admitted by Matroska");
  muxer.finish().expect("the container is finished");
}

/// **L5 — an open refusal names what the container cannot take, and
/// writes nothing.** An unknown container; Matroska's attachment with no
/// filename, and one whose MIME type nobody knows; a codec WebM cannot
/// store; a chapter that runs backwards; a language holding a NUL.
#[test]
fn l5_an_open_refusal_names_what_the_container_cannot_take() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let target = output(&corpus, "l5.mkv");
  let open = |container: ContainerName,
              table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
              chapters: &[Chapter<Ffmpeg>]| {
    let result = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      container,
      table,
      chapters,
      PacketLimits::default(),
    );
    assert_eq!(
      std::fs::metadata(&target).expect("the file").len(),
      0,
      "nothing was written"
    );
    result.map(drop)
  };

  assert!(matches!(
    open(ContainerName::new("no-such-muxer"), video_table(&source), &[]),
    Err(MuxOpenError::UnknownContainer { name }) if name.as_str() == "no-such-muxer"
  ));

  // An attachment with no filename, and one with no MIME type Matroska
  // could name.
  let attachment = |codec: CodecId, filename: Option<&str>, ticket: CodecTicket| {
    let payload = AttachmentPacket::new(
      FfmpegBytes::try_copy_from_slice(b"a file").expect("a payload"),
      AttachmentPacketExtra::new(0),
    );
    TrackDescription::attachment(
      millis(),
      AttachmentTrackParams::new(codec),
      AttachedFile::new(payload).with_filename(filename.map(Into::into)),
      ticket,
    )
  };
  let font_ticket = {
    let demuxer = FfmpegOwnedDemuxer::open(&source).expect("open");
    ticket(
      demuxer
        .tracks()
        .iter()
        .find(|row| row.kind() == TrackKind::Attachment)
        .expect("the font"),
    )
  };
  let none_ticket = CodecTicket::mirror(&ffmpeg_next::codec::Parameters::new(), 0, 1 << 20)
    .expect("an empty ticket");
  assert!(matches!(
    open(
      ContainerName::MATROSKA,
      vec![attachment(CodecId::TTF, None, font_ticket.clone())],
      &[]
    ),
    Err(MuxOpenError::AttachmentWithoutFilename { track }) if track.get() == 0
  ));
  assert!(matches!(
    open(
      ContainerName::MATROSKA,
      vec![attachment(CodecId::NONE, Some("file.bin"), none_ticket)],
      &[]
    ),
    Err(MuxOpenError::AttachmentWithoutMimeType { track }) if track.get() == 0
  ));

  assert!(matches!(
    open(ContainerName::WEBM, video_table(&source), &[]),
    Err(MuxOpenError::CodecNotCarried { track, codec }) if track.get() == 0 && codec == CodecId::H264
  ));

  let backwards = Chapter::<Ffmpeg>::new(1, millis(), ms(2000), ms(1000));
  assert!(matches!(
    open(ContainerName::MATROSKA, video_table(&source), &[backwards]),
    Err(MuxOpenError::ChapterSpan { chapter: 0 })
  ));

  let mut table = video_table(&source);
  table[0].set_language(Some("e\0ng".into()));
  assert!(matches!(
    open(ContainerName::MATROSKA, table, &[]),
    Err(MuxOpenError::TextWithNul {
      track,
      text: OutputText::Language
    }) if track.get() == 0
  ));
}

/// A sink that counts its calls and panics in every one.
#[derive(Default)]
struct Exploding {
  calls: Arc<AtomicU32>,
}

impl Write for Exploding {
  fn write(&mut self, _buf: &[u8]) -> io::Result<usize> {
    self.calls.fetch_add(1, Ordering::Relaxed);
    panic!("the sink exploded");
  }
  fn flush(&mut self) -> io::Result<()> {
    self.calls.fetch_add(1, Ordering::Relaxed);
    panic!("the sink exploded");
  }
}

impl Seek for Exploding {
  fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
    self.calls.fetch_add(1, Ordering::Relaxed);
    panic!("the sink exploded");
  }
}

/// **L6 — a sink that panics is named in the fault, and never called
/// again.** libavformat drives the sink from C; the panic inside it is
/// caught at the boundary, the session's fault names it, and no later
/// call reaches the sink — the process does not abort.
#[test]
fn l6_a_sink_that_panics_is_named_in_the_fault() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let video = owned_video_and_font(&source, 3).video;
  let sink = Exploding::default();
  let calls = Arc::clone(&sink.calls);

  let previous = std::panic::take_hook();
  std::panic::set_hook(Box::new(|_| {}));
  let fault = (|| {
    let (mut muxer, _) = match FfmpegOwnedMuxer::open(
      sink,
      ContainerName::MATROSKA,
      video_table(&source),
      &[],
      PacketLimits::default(),
    ) {
      Ok(opened) => opened,
      Err(MuxOpenError::Fault(fault)) => return fault,
      Err(other) => panic!("expected the muxer to open or fault, got {other:?}"),
    };
    for (index, packet) in video.iter().enumerate() {
      let at = 40 * index as i64;
      if let Err(error) = muxer.write_video(restamped(packet, 0, Some(at), Some(at))) {
        match error {
          MuxError::Fault(fault) => return fault,
          other => panic!("expected a fault, got {other:?}"),
        }
      }
    }
    muxer.finish().expect_err("the sink panicked")
  })();
  std::panic::set_hook(previous);

  assert_eq!(
    fault.sink_panic().map(|message| message.as_str()),
    Some("the sink exploded"),
    "the fault names the panic: {fault:?}",
  );
  assert!(matches!(fault.error(), Some(OutputError::SinkPanic { .. })));
  assert!(matches!(
    fault.stage(),
    MuxStage::Header | MuxStage::Write { .. } | MuxStage::Trailer
  ));
  assert_eq!(
    calls.load(Ordering::Relaxed),
    1,
    "only the first call reached the sink"
  );
}

/// **The generic remux runs over the FFmpeg pair, cues at one instant
/// included.** Matroska is not strict and a subtitle stream never is, so
/// the two cues sharing a start time are both written, and read back at
/// that one instant.
#[test]
fn the_generic_remux_writes_cues_that_share_an_instant_through_the_ffmpeg_muxer() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.simultaneous_cues_mkv();
  let copy = output(&corpus, "cues.mkv");
  let report = remux_through_ffmpeg(&source, ContainerName::MATROSKA, &copy);
  assert!(report.is_empty(), "{report:?}");
  let cues = &packets(&copy)[1];
  assert_eq!(cues.len(), 2, "both cues were written");
  assert_eq!(cues[0].pts, cues[1].pts, "at one instant");
  assert_eq!(packets(&copy), packets(&source), "and everything else");
}

/// **L7 — a presentation or decode time that lands on `AV_NOPTS_VALUE`
/// is refused by name, the packet untouched.** `i64::MIN` is the count
/// libavformat reads as no timestamp at all. Into Matroska's 1/1000
/// stream a decode time of `i64::MIN` milliseconds counts to it, and so
/// does a presentation time; each is refused as `Unrepresentable`,
/// naming the time offered, and handed back, and only the packet with
/// real times reaches the file.
#[test]
fn l7_a_time_that_lands_on_no_timestamp_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let video = owned_video_and_font(&source, 1).video;
  let target = output(&corpus, "l7.mkv");
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    video_table(&source),
    &[],
    PacketLimits::default(),
  )
  .expect("open");

  for (pts, dts, named) in [
    (Some(0), Some(i64::MIN), ms(i64::MIN)),
    (Some(i64::MIN), Some(0), ms(i64::MIN)),
  ] {
    let offered = restamped(&video[0], 0, pts, dts);
    match refusing!(muxer.write_video(offered.clone())) {
      Err(MuxError::Backend {
        refusal: FfmpegMuxRefusal::Unrepresentable { track, timestamp },
        packet: back,
      }) => {
        assert_eq!(track.get(), 0);
        assert_eq!(
          (timestamp.pts(), timestamp.timebase()),
          (named.pts(), named.timebase()),
          "the time offered is named",
        );
        assert!(back.packet().data().ptr_eq(offered.packet().data()));
        assert_eq!(back.packet().pts(), offered.packet().pts());
        assert_eq!(back.packet().dts(), offered.packet().dts());
      }
      other => panic!("expected the time refused as unrepresentable, got {other:?}"),
    }
  }

  muxer
    .write_video(restamped(&video[0], 0, Some(0), Some(0)))
    .expect("real times are written");
  muxer.finish().expect("the container is finished");
  assert_eq!(
    packets(&target)[0].len(),
    1,
    "only what was admitted was written"
  );
}

/// **L8 — presentation order is judged on the counts libavformat is
/// handed.** Into Matroska's 1/1000 stream, a packet presented at
/// 3/10 000 s and decoded at 4/10 000 s counts to one tick, 0, for both —
/// which libavformat writes, as a stream copy of a file with sub-tick
/// jitter does — so it is admitted. One presented at 30 ms and decoded at
/// 40 ms is an inversion of the counts: refused by the face's name with
/// the times it was offered with, not their counts, and handed back.
#[test]
fn l8_presentation_order_is_judged_on_the_counts_libavformat_is_handed() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let video = owned_video_and_font(&source, 2).video;
  let target = output(&corpus, "l8.mkv");
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    video_table(&source),
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  let tenth_ms = Timebase::new(1, NonZeroI32::new(10_000).expect("non-zero"));
  let at = |packet: &VideoTrackPacket<Ffmpeg, FfmpegBytes>, pts: i64, dts: i64| {
    let (_, packet) = packet.clone().into_parts();
    VideoTrackPacket::new(
      TrackIndex::new(0),
      packet
        .with_pts(Some(Timestamp::new(pts, tenth_ms)))
        .with_dts(Some(Timestamp::new(dts, tenth_ms))),
    )
  };

  muxer
    .write_video(at(&video[0], 3, 4))
    .expect("presented and decoded within one tick: admitted");

  let offered = at(&video[1], 300, 400);
  let (refusal, back) = refused(refusing!(muxer.write_video(offered.clone())));
  match refusal {
    MuxRefusal::PtsBeforeDts { track, pts, dts } => {
      assert_eq!(track.get(), 0);
      assert_eq!(
        (pts.pts(), pts.timebase(), dts.pts(), dts.timebase()),
        (300, tenth_ms, 400, tenth_ms),
        "the times the packet carries, not their counts",
      );
    }
    other => panic!("expected the presentation-order refusal, got {other:?}"),
  }
  assert!(back.packet().data().ptr_eq(offered.packet().data()));
  assert_eq!(back.packet().pts(), offered.packet().pts());
  assert_eq!(back.packet().dts(), offered.packet().dts());

  muxer.finish().expect("the container is finished");
  let written = &packets(&target)[0];
  assert_eq!(written.len(), 1, "only the admitted packet was written");
  assert_eq!(written[0].pts, Some(ms(0)), "presented at its one tick");
}

/// What a description offers, as a row: what a read-back row is judged
/// against.
fn offered(description: &TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>) -> Row {
  let text = |text: Option<&Utf8Bytes>| text.map(|text| text.as_str().to_owned());
  let file = description.file();
  Row {
    kind: description.kind(),
    codec: description.codec(),
    language: text(description.language()),
    disposition: description.disposition(),
    filename: text(file.and_then(|file| file.filename())),
    mime_type: text(file.and_then(|file| file.mime_type())),
  }
}

/// What `written` lost of `offered`, as the report names it, in its
/// order: each field the track declared that the file does not hold — a
/// declared text read back otherwise, or not at all, and each declared
/// flag read back unset — and each flag read back set that it did not
/// declare.
fn lost(track: usize, offered: &Row, written: &Row) -> Vec<Uncarried> {
  let track = TrackIndex::new(track);
  let dropped = |declared: &Option<String>, held: &Option<String>| {
    declared
      .as_ref()
      .filter(|declared| held.as_ref() != Some(*declared))
      .map(|declared| Utf8Bytes::from(declared.as_str()))
  };
  let mut lost = Vec::new();
  if let Some(filename) = dropped(&offered.filename, &written.filename) {
    lost.push(Uncarried::Filename { track, filename });
  }
  if let Some(mime_type) = dropped(&offered.mime_type, &written.mime_type) {
    lost.push(Uncarried::MimeType { track, mime_type });
  }
  if let Some(tag) = dropped(&offered.language, &written.language) {
    lost.push(Uncarried::Language { track, tag });
  }
  let flags = offered.disposition.difference(written.disposition);
  if !flags.is_empty() {
    lost.push(Uncarried::Disposition { track, flags });
  }
  let added = written.disposition.difference(offered.disposition);
  if !added.is_empty() {
    lost.push(Uncarried::DispositionAdded {
      track,
      flags: added,
    });
  }
  lost
}

/// **L9 — the report names every field a Matroska attachment drops, and
/// nothing else.** A font declaring its filename, MIME type, a language
/// and two flags reaches Matroska with its file, filename and MIME type,
/// and its language among the tags written for it — but an attachment
/// there has no track entry for its flags. Read back, the report and the
/// file agree track by track: the report names exactly what each track
/// declared and the file does not hold.
#[test]
fn l9_the_report_names_every_field_a_matroska_attachment_drops() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let video = owned_video_and_font(&source, 3).video;
  let font_ticket = {
    let demuxer = FfmpegOwnedDemuxer::open(&source).expect("open");
    ticket(
      demuxer
        .tracks()
        .iter()
        .find(|row| row.kind() == TrackKind::Attachment)
        .expect("the font"),
    )
  };
  let payload = AttachmentPacket::new(
    FfmpegBytes::try_copy_from_slice(support::FONT_PAYLOAD).expect("a payload"),
    AttachmentPacketExtra::new(0),
  );
  let font = TrackDescription::attachment(
    millis(),
    AttachmentTrackParams::new(CodecId::TTF),
    AttachedFile::new(payload)
      .with_filename(Some("font.ttf".into()))
      .with_mime_type(Some("application/x-truetype-font".into())),
    font_ticket,
  )
  .with_language(Some("jpn".into()))
  .with_disposition(TrackDisposition::DEFAULT | TrackDisposition::FORCED);
  let mut table = video_table(&source);
  table.push(font);
  let offered: Vec<Row> = table.iter().map(offered).collect();

  let target = output(&corpus, "l9.mkv");
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for (index, packet) in video.iter().enumerate() {
    let at = 40 * index as i64;
    muxer
      .write_video(restamped(packet, 0, Some(at), Some(at)))
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("the container is finished");

  let written = rows(&target);
  assert_eq!(written.len(), offered.len(), "the video and the font");
  let expected: Vec<Uncarried> = offered
    .iter()
    .zip(&written)
    .enumerate()
    .flat_map(|(track, (offered, written))| lost(track, offered, written))
    .collect();
  assert_eq!(
    report.uncarried(),
    expected.as_slice(),
    "the report names exactly what the file lost",
  );
  assert_eq!(
    expected,
    vec![Uncarried::Disposition {
      track: TrackIndex::new(1),
      flags: TrackDisposition::DEFAULT | TrackDisposition::FORCED,
    }],
    "the premise: the font kept its filename, MIME type and language, and lost its flags",
  );
}

/// **L10 — the report names every field MP4's cover drops, and nothing
/// else.** An MP3's cover art, declared with a filename, a MIME type, a
/// language and two flags beside its own, reaches MP4 as its cover: the
/// picture alone, read back as an attached picture. The report and the
/// file agree track by track — the cover's filename, MIME type, language
/// and flags each named, and the audio's losses, if any, with them.
#[test]
fn l10_the_report_names_every_field_mp4s_cover_drops() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.cover_art_mp3();
  let mut demuxer = FfmpegOwnedDemuxer::open(&source).expect("open the source");
  let mut files: Vec<Option<_>> = demuxer.tracks().iter().map(|_| None).collect();
  let mut timed = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    match packet {
      DemuxedPacket::Attachment(attachment) => {
        let (track, payload) = attachment.into_parts();
        files[track.get()] = Some(payload);
      }
      packet => timed.push(packet),
    }
  }
  let mut table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> = demuxer
    .tracks()
    .iter()
    .zip(files)
    .map(|(row, file)| {
      TrackDescription::from_track_info(&**row, file, ticket(row)).expect("a description")
    })
    .collect();
  let cover = table
    .iter()
    .position(|description| description.kind() == TrackKind::Attachment)
    .expect("the premise: a cover track");
  let (timebase, params, _, cover_ticket, _, disposition, file) =
    table.remove(cover).into_parts_with_disposition();
  let TrackParams::Attachment(params) = params else {
    panic!("the premise: the cover is an attachment");
  };
  let (payload, _, _) = file.expect("the cover's picture").into_parts();
  table.insert(
    cover,
    TrackDescription::attachment(
      timebase,
      params,
      AttachedFile::new(payload)
        .with_filename(Some("cover.png".into()))
        .with_mime_type(Some("image/png".into())),
      cover_ticket,
    )
    .with_language(Some("eng".into()))
    .with_disposition(disposition | TrackDisposition::DEFAULT | TrackDisposition::COMMENT),
  );
  let offered: Vec<Row> = table.iter().map(offered).collect();

  let target = output(&corpus, "l10.mp4");
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for packet in timed {
    muxer
      .write_packet(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("the container is finished");

  // MP4 reads its tracks back in an order of its own: each offered track
  // is judged against the written track of its kind.
  let written = rows(&target);
  assert_eq!(written.len(), offered.len(), "the audio and the cover");
  let expected: Vec<Uncarried> = offered
    .iter()
    .enumerate()
    .flat_map(|(track, offered)| {
      let written = written
        .iter()
        .find(|row| row.kind == offered.kind)
        .expect("a written track of each kind");
      lost(track, offered, written)
    })
    .collect();
  assert_eq!(
    report.uncarried(),
    expected.as_slice(),
    "the report names exactly what the file lost",
  );
  let track = TrackIndex::new(cover);
  let on_the_cover = |lost: &&Uncarried| match lost {
    Uncarried::Filename { track: at, .. }
    | Uncarried::MimeType { track: at, .. }
    | Uncarried::Language { track: at, .. }
    | Uncarried::Disposition { track: at, .. } => *at == track,
    _ => false,
  };
  assert_eq!(
    expected.iter().filter(on_the_cover).count(),
    4,
    "the premise: the cover lost its filename, MIME type, language and flags: {expected:?}",
  );
  for named in [
    Uncarried::Filename {
      track,
      filename: "cover.png".into(),
    },
    Uncarried::MimeType {
      track,
      mime_type: "image/png".into(),
    },
    Uncarried::Language {
      track,
      tag: "eng".into(),
    },
  ] {
    assert!(expected.contains(&named), "{named:?} in {expected:?}");
  }
}

// ---------------------------------------------------------------------------
//  The packet-rule table: one law per refused row.
// ---------------------------------------------------------------------------

/// A file the `ffmpeg` CLI makes in the corpus from `args`, once.
fn generated(corpus: &Corpus, name: &str, args: &[&str]) -> PathBuf {
  let out = output(corpus, name);
  if !out.exists() {
    let status = std::process::Command::new("ffmpeg")
      .args(["-y", "-loglevel", "error"])
      .args(args)
      .arg(&out)
      .status()
      .expect("the ffmpeg CLI runs");
    assert!(status.success(), "ffmpeg made {name}");
  }
  out
}

/// `bytes`, copied into the carrier's buffer.
fn bytes_of(bytes: &[u8]) -> FfmpegBytes {
  FfmpegBytes::try_copy_from_slice(bytes).expect("a copy")
}

/// The one-track table of `path`'s first track of `kind`, afresh: a
/// description is handed to the muxer, not cloned.
fn table_of(
  path: &Path,
  kind: TrackKind,
) -> Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> {
  first_track(path, kind, 0).0
}

/// A text file written into the corpus, once.
fn written_text(corpus: &Corpus, name: &str, text: &str) -> PathBuf {
  let out = output(corpus, name);
  if !out.exists() {
    std::fs::write(&out, text).expect("write");
  }
  out
}

/// A 64 × 64 AV1 temporal unit — a temporal delimiter, a sequence header
/// and one shown key frame — as SVT-AV1 4.2 encodes a grey picture at its
/// lowest quality (`ffmpeg -f lavfi -i color=c=gray:s=64x64 -frames:v 1
/// -c:v libsvtav1 -crf 63 -preset 12`).
const AV1_TEMPORAL_UNIT: [u8; 29] = [
  0x12, 0x00, 0x0A, 0x0B, 0x02, 0x00, 0x00, 0x05, 0x15, 0x7F, 0xFC, 0x4A, 0xF9, 0x00, 0x40, 0x32,
  0x0C, 0x10, 0x00, 0xF3, 0x82, 0x3F, 0xFE, 0x69, 0x83, 0x00, 0x00, 0x05, 0x80,
];

/// AV1 video in Matroska, made with no AV1 encoder: ten
/// [`AV1_TEMPORAL_UNIT`]s, read as a low-overhead bitstream (the `obu`
/// demuxer, at its default 25 frames a second) and copied. An `ffmpeg` CLI
/// need not be built with an AV1 encoder, and CI's is not; every build has
/// the `obu` demuxer and the Matroska muxer, and the copy carries the
/// sequence header as the track's configuration (`av1C`).
#[rustfmt::skip]
fn av1_mkv(corpus: &Corpus) -> PathBuf {
  let units = output(corpus, "av1.obu");
  if !units.exists() {
    std::fs::write(&units, AV1_TEMPORAL_UNIT.repeat(10)).expect("write");
  }
  generated(corpus, "av1.mkv", &[
    "-f", "obu", "-i", units.to_str().expect("utf-8 path"), "-c:v", "copy",
  ])
}

/// H.264 with B-frames — a stream that reorders — in Matroska.
#[rustfmt::skip]
fn reordering_mkv(corpus: &Corpus) -> PathBuf {
  generated(corpus, "bframes.mkv", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25:duration=1",
    "-c:v", "libx264", "-preset", "medium", "-bf", "2", "-g", "25", "-pix_fmt", "yuv420p",
  ])
}

/// An audio file of `codec` at 48 kHz, stereo, in `name`'s container.
#[rustfmt::skip]
fn audio_file(corpus: &Corpus, name: &str, codec: &str) -> PathBuf {
  generated(corpus, name, &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.5",
    "-ac", "2", "-c:a", codec,
  ])
}

/// Stereo PCM in QuickTime, its channel layout stated: MP4's `ipcm`
/// writes one (`mov_write_chnl_tag`, `movenc.c` 1299–1323), which
/// Matroska does not keep.
#[rustfmt::skip]
fn pcm_mov(corpus: &Corpus) -> PathBuf {
  generated(corpus, "pcm.mov", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.5",
    "-ch_layout", "stereo", "-c:a", "pcm_s16le",
  ])
}

/// ProRes video in QuickTime.
#[rustfmt::skip]
fn prores_mov(corpus: &Corpus) -> PathBuf {
  generated(corpus, "prores.mov", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=25:duration=0.2",
    "-c:v", "prores_ks", "-profile:v", "0", "-pix_fmt", "yuv422p10le",
  ])
}

/// Two `mov_text` cues in MP4.
#[rustfmt::skip]
fn mov_text_mp4(corpus: &Corpus) -> PathBuf {
  let srt = written_text(
    corpus,
    "two.srt",
    "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n",
  );
  generated(corpus, "movtext.mp4", &[
    "-i", srt.to_str().expect("utf-8 path"), "-c:s", "mov_text",
  ])
}

/// Two WebVTT cues in Matroska.
#[rustfmt::skip]
fn webvtt_mkv(corpus: &Corpus) -> PathBuf {
  let vtt = written_text(
    corpus,
    "two.vtt",
    "WEBVTT\n\n00:00.000 --> 00:01.000\nhello\n\n00:01.000 --> 00:02.000\nworld\n",
  );
  generated(corpus, "webvtt.mkv", &[
    "-i", vtt.to_str().expect("utf-8 path"), "-c:s", "webvtt",
  ])
}

/// A one-track table, and packets of that track.
type Track = (
  Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
  Vec<DemuxedPacket<Ffmpeg, FfmpegBytes>>,
);

/// The first track of `kind` in `path` as a one-track table, and that
/// track's first `count` packets, owned.
fn first_track(path: &Path, kind: TrackKind, count: usize) -> Track {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  let (index, description) = demuxer
    .tracks()
    .iter()
    .enumerate()
    .find(|(_, row)| row.kind() == kind)
    .map(|(index, row)| {
      (
        index,
        TrackDescription::from_track_info(&**row, None, ticket(row)).expect("a description"),
      )
    })
    .expect("a track of the kind");
  let mut packets = Vec::new();
  while packets.len() < count {
    let Some(packet) = demuxer.next_packet().expect("a packet or the end") else {
      break;
    };
    if packet.track().get() == index {
      packets.push(packet);
    }
  }
  assert_eq!(packets.len(), count, "the premise: {count} packets");
  (vec![description], packets)
}

type Video = mediaencode::mediaspine::demuxer::DemuxVideoPacket<Ffmpeg, FfmpegBytes>;
type Audio = mediaencode::mediaspine::demuxer::DemuxAudioPacket<Ffmpeg, FfmpegBytes>;
type Subtitle = mediaencode::mediaspine::demuxer::DemuxSubtitlePacket<Ffmpeg, FfmpegBytes>;

fn video_of(packet: &DemuxedPacket<Ffmpeg, FfmpegBytes>) -> Video {
  match packet {
    DemuxedPacket::Video(p) => p.packet().clone(),
    other => panic!("expected video, got {other:?}"),
  }
}

fn audio_of(packet: &DemuxedPacket<Ffmpeg, FfmpegBytes>) -> Audio {
  match packet {
    DemuxedPacket::Audio(p) => p.packet().clone(),
    other => panic!("expected audio, got {other:?}"),
  }
}

fn subtitle_of(packet: &DemuxedPacket<Ffmpeg, FfmpegBytes>) -> Subtitle {
  match packet {
    DemuxedPacket::Subtitle(p) => p.packet().clone(),
    other => panic!("expected a subtitle, got {other:?}"),
  }
}

/// `packet` on track 0, presented at `pts` and decoded at `dts`
/// milliseconds.
fn video_at(packet: &Video, pts: Option<i64>, dts: i64) -> VideoTrackPacket<Ffmpeg, FfmpegBytes> {
  VideoTrackPacket::new(
    TrackIndex::new(0),
    packet.clone().with_pts(pts.map(ms)).with_dts(Some(ms(dts))),
  )
}

fn audio_at(packet: &Audio, at: i64) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  AudioTrackPacket::new(
    TrackIndex::new(0),
    packet.clone().with_pts(Some(ms(at))).with_dts(Some(ms(at))),
  )
}

fn subtitle_at(
  packet: &Subtitle,
  at: i64,
  duration: i64,
) -> SubtitleTrackPacket<Ffmpeg, FfmpegBytes> {
  SubtitleTrackPacket::new(
    TrackIndex::new(0),
    packet
      .clone()
      .with_pts(Some(ms(at)))
      .with_duration(Some(ms(duration))),
  )
}

/// `packet` holding `bytes` instead, everything else as it was.
fn video_holding(packet: &Video, bytes: &[u8]) -> Video {
  let (_, extra) = packet.clone().into_parts();
  mediaencode::mediaspine::packet::VideoPacket::new(bytes_of(bytes), extra)
    .with_pts(packet.pts())
    .with_dts(packet.dts())
    .with_duration(packet.duration())
    .with_flags(packet.flags())
}

fn audio_holding(packet: &Audio, bytes: &[u8]) -> Audio {
  let (_, extra) = packet.clone().into_parts();
  mediaencode::mediaspine::packet::AudioPacket::new(bytes_of(bytes), extra)
    .with_pts(packet.pts())
    .with_dts(packet.dts())
    .with_duration(packet.duration())
    .with_flags(packet.flags())
}

fn subtitle_holding(packet: &Subtitle, bytes: &[u8]) -> Subtitle {
  let (_, extra) = packet.clone().into_parts();
  mediaencode::mediaspine::packet::SubtitlePacket::new(bytes_of(bytes), extra)
    .with_pts(packet.pts())
    .with_duration(packet.duration())
    .with_flags(packet.flags())
}

/// One side data entry of `kind`.
fn side(kind: ffmpeg_next::ffi::AVPacketSideDataType, bytes: &[u8]) -> SideDataEntry {
  SideDataEntry::new(kind as i32, bytes_of(bytes))
}

/// A muxer for `container` into `target`, over `table`.
fn muxer_into(
  target: &Path,
  container: ContainerName,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
) -> FfmpegOwnedMuxer<File> {
  FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    container,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open")
  .0
}

/// A muxer for `container` into `target`, over `table`, libavformat left
/// its own conversion of an Annex B stream (the open's hook): the road
/// every release before findit-studio/mediaio#94 took, and the one a track
/// left to libavformat takes still.
#[cfg(feature = "test-support")]
fn muxer_converting(
  target: &Path,
  container: ContainerName,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
) -> FfmpegOwnedMuxer<File> {
  FfmpegOwnedMuxer::open_hooked(
    File::create(target).expect("create"),
    container,
    table,
    &[],
    MuxOptions::new(),
    mediaencode_ffmpeg::mux::OpenHooks::default().with_ffmpeg_conversion(),
  )
  .expect("open")
  .0
}

/// A muxer for `container` into `target`, over `table`, as `options` say.
fn muxer_with(
  target: &Path,
  container: ContainerName,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
  options: MuxOptions,
) -> FfmpegOwnedMuxer<File> {
  FfmpegOwnedMuxer::open_with(
    File::create(target).expect("create"),
    container,
    table,
    &[],
    options,
  )
  .expect("open")
  .0
}

/// The options with the automatic filters `on` or off.
fn filters(on: bool) -> MuxOptions {
  MuxOptions::new().with_automatic_filters(on)
}

/// The container's own refusal and the packet handed back, or a panic
/// naming what came instead.
fn by_container<P: core::fmt::Debug>(
  result: Result<(), MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, P>>,
) -> (FfmpegMuxRefusal, P) {
  match result {
    Err(MuxError::Backend { refusal, packet }) => (refusal, packet),
    other => panic!("expected the container's refusal, got {other:?}"),
  }
}

/// A payload rule's refusal on track 0.
fn payload(rule: PayloadRule) -> FfmpegMuxRefusal {
  FfmpegMuxRefusal::Payload {
    track: TrackIndex::new(0),
    rule,
  }
}

/// The packet handed back is the one offered: its track, its very bytes,
/// its times and flags.
macro_rules! untouched {
  ($offered:expr, $back:expr) => {{
    let (offered, back) = (&$offered, &$back);
    assert_eq!(offered.track(), back.track());
    assert!(
      back.packet().data().ptr_eq(offered.packet().data()),
      "the very bytes it was offered with"
    );
    assert_eq!(offered.packet().pts(), back.packet().pts());
    assert_eq!(offered.packet().duration(), back.packet().duration());
    assert_eq!(offered.packet().flags(), back.packet().flags());
  }};
}

/// Every packet `path` holds, across its tracks.
fn packet_count(path: &Path) -> usize {
  packets(path).iter().map(Vec::len).sum()
}

/// A time of 2^31 seconds: past `i32::MAX` ticks in any time base of a
/// tick a second or finer.
const PAST_I32_SECONDS: i64 = 1 << 31;

/// **L11 — a negative duration is written as libavformat makes it, and
/// reported; a subtitle's, which libavformat hands the container as it is,
/// is refused by name outside Matroska and WebM** (table G). libavformat
/// writes zero, or its own guess, in place of a video or audio packet's
/// (`guess_pkt_duration`, `mux.c` 605–633), and Matroska zero for a
/// subtitle's (`matroskaenc.c` 3134), the cue read back with none: taken,
/// the durations reported. MP4 refuses a subtitle's after taking the packet
/// (`movenc.c` 6925–6928): refused, untouched, the file holding only what
/// was admitted.
///
/// PLANT: the refusal on every track refuses the video packet; on none, MP4
/// refuses the cue after taking it.
#[test]
fn l11_a_negative_duration_is_written_as_libavformat_makes_it() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, frames) = first_track(&source, TrackKind::Video, 2);
  for (container, name) in [
    (ContainerName::MP4, "l11.mp4"),
    (ContainerName::MATROSKA, "l11.mkv"),
  ] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, container, table_of(&source, TrackKind::Video));
    muxer
      .write_video(video_at(&video_of(&frames[0]), Some(0), 0))
      .expect("the first packet");
    assert_eq!(
      durations_of(muxer.report()),
      0,
      "{name}: the premise, nothing rewritten"
    );
    muxer
      .write_video(video_at(
        &video_of(&frames[1]).with_duration(Some(ms(-40))),
        Some(40),
        40,
      ))
      .map_err(|error| error.map_packet(drop))
      .expect("written with libavformat's duration");
    assert_eq!(durations_of(muxer.report()), 1, "{name}: reported");
    muxer.finish().expect("finished");
    assert_eq!(packet_count(&target), 2, "{name}");
  }

  let (cue_table, cues) = first_track(&source, TrackKind::Subtitle, 1);
  let cue = subtitle_of(&cues[0]);
  let target = output(&corpus, "l11-cue.mkv");
  let mut muxer = muxer_into(&target, ContainerName::MATROSKA, cue_table);
  assert_eq!(durations_of(muxer.report()), 0, "the premise");
  muxer
    .write_subtitle(subtitle_at(&cue, 0, -40))
    .map_err(|error| error.map_packet(drop))
    .expect("Matroska writes zero");
  assert_eq!(durations_of(muxer.report()), 1, "reported");
  muxer.finish().expect("finished");
  let seen = &packets(&target)[0];
  assert_eq!(seen.len(), 1);
  assert_eq!(seen[0].pts, Some(ms(0)));
  assert_eq!(
    seen[0].duration, None,
    "written as zero, which Matroska writes no duration for (`matroskaenc.c` 2896)"
  );

  let mov_text = mov_text_mp4(&corpus);
  let (mov_table, mov_cues) = first_track(&mov_text, TrackKind::Subtitle, 1);
  let base = mov_table[0].timebase();
  for (name, container, table, cue) in [(
    "l11-cue.mp4",
    ContainerName::MP4,
    mov_table,
    cue_on(0, &subtitle_of(&mov_cues[0]), base, (0, -1)),
  )] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, container, table);
    let duration = cue.packet().duration().expect("a duration");
    let (refusal, back) = by_container(refusing!(muxer.write_subtitle(cue.clone())));
    assert_eq!(
      refusal,
      FfmpegMuxRefusal::NegativeDuration {
        track: TrackIndex::new(0),
        duration,
      },
      "{name}"
    );
    untouched!(cue, back);
    muxer.finish().expect("finished");
    // MP4's trailer writes the empty sample of a `mov_text` track that took
    // no cue (`movenc.c` 9025–9031). The cue's bytes are nowhere.
    let empty = std::fs::metadata(&target).expect("the file").len() == 0;
    assert!(
      empty
        || packets(&target)
          .iter()
          .flatten()
          .all(|seen| seen.bytes != cue.packet().data().as_ref()),
      "{name}: only what was admitted"
    );
  }
}

/// **L12 — MP4 refuses by name a duration past `i32::MAX` ticks, a decode
/// time that far after the last, and a presentation that far after its
/// decode.** It would refuse the first after taking the packet, rewrite
/// the second to one tick after the last with no presentation time, and
/// overflow its 32-bit composition offset on the third. The gap is judged
/// in `i128`: from a decode time far below zero to one far above, past
/// what an `i64` holds, it is refused, not overflowed.
#[test]
fn l12_mp4_refuses_times_past_its_32_bit_fields() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (table, packets) = first_track(&source, TrackKind::Video, 2);
  let track = TrackIndex::new(0);
  let past = ms(PAST_I32_SECONDS * 1000);
  let target = output(&corpus, "l12.mp4");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  muxer
    .write_video(video_at(&video_of(&packets[0]), Some(0), 0))
    .expect("the first packet");

  let long = video_at(
    &video_of(&packets[1]).with_duration(Some(past)),
    Some(40),
    40,
  );
  let (refusal, back) = by_container(refusing!(muxer.write_video(long.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DurationTooLong {
      track,
      duration: past
    }
  );
  untouched!(long, back);

  let gap = video_at(&video_of(&packets[1]), Some(past.pts()), past.pts());
  let (refusal, back) = by_container(refusing!(muxer.write_video(gap.clone())));
  assert_eq!(refusal, FfmpegMuxRefusal::DtsGap { track, dts: past });
  untouched!(gap, back);

  let late = video_at(&video_of(&packets[1]), Some(past.pts()), 40);
  let (refusal, back) = by_container(refusing!(muxer.write_video(late.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::PresentationOffset {
      track,
      pts: past,
      dts: ms(40),
    }
  );
  untouched!(late, back);
  muxer.finish().expect("finished");
  assert_eq!(packet_count(&target), 1, "only what was admitted");

  // MP4 takes negative times as they are — a first one past the 32 bits of
  // its edit list's media time refused (L188) — and a gap from below zero
  // to far above it is judged without overflow.
  let target = output(&corpus, "l12-wide.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let far = 300_000_000_000_000_000;
  // MP4's 1/16 000 of the source's milliseconds (L188): the earliest first
  // decode time its media time holds, a tick of the source on.
  let early = -(1_i64 << 27) + 1;
  muxer
    .write_video(video_at(&video_of(&packets[0]), Some(early), early))
    .expect("a time below zero");
  let across = video_at(&video_of(&packets[1]), Some(far), far);
  let (refusal, _) = by_container(refusing!(muxer.write_video(across)));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DtsGap {
      track,
      dts: ms(far)
    }
  );
}

/// **L13 — a stream that reorders has no presentation time made up for
/// it: a packet without one is refused by name** in Matroska, which
/// refuses it after taking it, and in MP4, which presents it at its
/// decode time. In Matroska its decode time before zero changes nothing:
/// libavformat's move of early times judges the presentation time, and
/// judges no packet without one (`mux.c` 650–651). A stream that does not
/// reorder is presented at its decode time by libavformat, and admitted.
#[test]
fn l13_a_reordering_stream_needs_a_presentation_time() {
  let Some(corpus) = Corpus::new() else { return };
  let reordering = reordering_mkv(&corpus);
  let (_, packets) = first_track(&reordering, TrackKind::Video, 2);
  for (container, name) in [
    (ContainerName::MATROSKA, "l13.mkv"),
    (ContainerName::MP4, "l13.mp4"),
  ] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, container, table_of(&reordering, TrackKind::Video));
    muxer
      .write_video(video_at(&video_of(&packets[0]), Some(80), 0))
      .expect("the first packet");
    let offered = video_at(&video_of(&packets[1]), None, 40);
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(
      refusal,
      FfmpegMuxRefusal::MissingPts {
        track: TrackIndex::new(0)
      },
      "{name}"
    );
    untouched!(offered, back);
    muxer.finish().expect("finished");
  }
  let mut muxer = muxer_into(
    &output(&corpus, "l13-early.mkv"),
    ContainerName::MATROSKA,
    table_of(&reordering, TrackKind::Video),
  );
  muxer
    .write_video(video_at(&video_of(&packets[0]), Some(0), -80))
    .expect("the first packet");
  let offered = video_at(&video_of(&packets[1]), None, -60);
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::MissingPts {
      track: TrackIndex::new(0)
    },
    "a decode time before zero"
  );
  untouched!(offered, back);
  muxer.finish().expect("finished");
  let (table, packets) = first_track(&corpus.multi_track_mkv(), TrackKind::Video, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l13-plain.mkv"),
    ContainerName::MATROSKA,
    table,
  );
  muxer
    .write_video(video_at(&video_of(&packets[0]), None, 0))
    .expect("a stream that does not reorder is presented at its decode time");
  muxer.finish().expect("finished");
}

/// **L14 — a time before the earliest the container writes is written as
/// libavformat moves it, every stream's times with it, and reported; one
/// that libavformat's first write leaves before the earliest is refused by
/// name** (table G). At its first write libavformat moves every stream's
/// times later by the earliest distance before its stream's earliest of the
/// packet it writes or of one its interleaving holds then
/// (`handle_avoid_negative_ts`, `mux.c` 636–717): in Matroska a
/// presentation time below zero, or below an audio track's codec delay
/// before it; in FLV a decode time below zero. Alone, a track's first
/// packet is that write, and a reordering stream's later packet the move
/// leaves before zero is refused, untouched. Beside another stream, the
/// write waits until both hold a packet, so an early packet of the second
/// moves the first's times too; or until one's packets span more than
/// libavformat's 10 s of interleaving, after which the other's early packet
/// is refused. Read back: every time moved, each stream's distance rounded
/// up to its own tick.
///
/// PLANT: the move unmirrored — every time before the earliest refused, as
/// round 2 refused it — refuses the early first packets; the packets after
/// the first write unjudged takes the late ones.
#[test]
fn l14_a_time_before_the_earliest_written_is_moved_as_libavformat_moves_it() {
  let Some(corpus) = Corpus::new() else { return };
  let shifted = |muxer: &FfmpegOwnedMuxer<File>| {
    muxer
      .report()
      .uncarried()
      .contains(&Uncarried::TimesShifted)
  };
  let source = corpus.multi_track_mkv();
  let (_, frames) = first_track(&source, TrackKind::Video, 2);
  let (_, audio) = first_track(&source, TrackKind::Audio, 2);
  let audio_on = |track: usize, packet: &Audio, at: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(track),
      packet.clone().with_pts(Some(ms(at))).with_dts(Some(ms(at))),
    )
  };
  let presented = |path: &Path, track: usize| -> Vec<Option<Timestamp>> {
    packets(path)[track].iter().map(|seen| seen.pts).collect()
  };

  // Alone, the first packet is libavformat's first write.
  for (container, name) in [
    (ContainerName::MATROSKA, "l14.mkv"),
    (ContainerName::new("flv"), "l14.flv"),
  ] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, container, table_of(&source, TrackKind::Video));
    muxer
      .write_video(video_at(&video_of(&frames[0]), Some(-40), -40))
      .map_err(|error| error.map_packet(drop))
      .expect("before zero: every stream moved");
    assert!(shifted(&muxer), "{name}");
    muxer
      .write_video(video_at(&video_of(&frames[1]), Some(0), 0))
      .map_err(|error| error.map_packet(drop))
      .expect("the next");
    muxer.finish().expect("finished");
    assert_eq!(
      presented(&target, 0),
      vec![Some(ms(0)), Some(ms(40))],
      "{name}: moved by 40 ms"
    );
  }

  // AAC's encoder delay of 1024 samples at 48 kHz: 21 ms before zero, the
  // earliest Matroska writes; a packet at −22 moves the track by a tick.
  let target = output(&corpus, "l14-audio.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Audio),
  );
  muxer
    .write_audio(audio_at(&audio_of(&audio[0]), -22))
    .map_err(|error| error.map_packet(drop))
    .expect("below the codec delay: moved");
  assert!(shifted(&muxer));
  muxer
    .write_audio(audio_at(&audio_of(&audio[1]), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("the next");
  muxer.finish().expect("finished");
  assert_eq!(presented(&target, 0), vec![Some(ms(-21)), Some(ms(1))]);

  // A reordering stream alone: its first packet settles the move, and a
  // later presentation time it leaves before zero is refused.
  let reordering = reordering_mkv(&corpus);
  let (_, bframes) = first_track(&reordering, TrackKind::Video, 2);
  let mut muxer = muxer_into(
    &output(&corpus, "l14-reordering.mkv"),
    ContainerName::MATROSKA,
    table_of(&reordering, TrackKind::Video),
  );
  muxer
    .write_video(video_at(&video_of(&bframes[0]), Some(-40), -80))
    .map_err(|error| error.map_packet(drop))
    .expect("moved by 40 ms");
  let late = video_at(&video_of(&bframes[1]), Some(-50), -60);
  let (refusal, back) = by_container(refusing!(muxer.write_video(late.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::BeforeZero {
      track: TrackIndex::new(0),
      timestamp: ms(-50)
    }
  );
  untouched!(late, back);
  muxer
    .write_video(video_at(&video_of(&bframes[1]), Some(0), -40))
    .map_err(|error| error.map_packet(drop))
    .expect("moved past zero");
  muxer.finish().expect("finished");

  // Beside audio: the write waits until both hold a packet, so the early
  // audio packet moves the video too, by 9 ms.
  let mut table = table_of(&source, TrackKind::Video);
  table.extend(table_of(&source, TrackKind::Audio));
  let target = output(&corpus, "l14-both.mkv");
  let mut muxer = muxer_into(&target, ContainerName::MATROSKA, table);
  muxer
    .write_video(video_at(&video_of(&frames[0]), Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("video");
  assert!(!shifted(&muxer), "nothing early yet");
  muxer
    .write_audio(audio_on(1, &audio_of(&audio[0]), -30))
    .map_err(|error| error.map_packet(drop))
    .expect("9 ms below the codec delay, before the first write");
  assert!(shifted(&muxer));
  muxer.finish().expect("finished");
  assert_eq!(presented(&target, 0), vec![Some(ms(9))], "the video moved");
  assert_eq!(
    presented(&target, 1),
    vec![Some(ms(-21))],
    "the audio moved"
  );

  // Beside audio that holds none, the write comes once the video spans more
  // than 10 s; the audio's early packet after it is refused.
  let mut table = table_of(&source, TrackKind::Video);
  table.extend(table_of(&source, TrackKind::Audio));
  let mut muxer = muxer_into(
    &output(&corpus, "l14-late.mkv"),
    ContainerName::MATROSKA,
    table,
  );
  for (frame, at) in frames.iter().zip([0, 10_001]) {
    muxer
      .write_video(video_at(&video_of(frame), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("video");
  }
  let late = audio_on(1, &audio_of(&audio[0]), -22);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(late.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::BeforeZero {
      track: TrackIndex::new(1),
      timestamp: ms(-22)
    }
  );
  untouched!(late, back);
  muxer
    .write_audio(audio_on(1, &audio_of(&audio[0]), -21))
    .map_err(|error| error.map_packet(drop))
    .expect("within the codec delay");
  assert!(!shifted(&muxer), "nothing moved");
  muxer.finish().expect("finished");
}

/// **L15 — beside video counted in finer ticks, MP4 refuses by name a
/// `mov_text` cue before zero, or before the last cue ends** (table C″):
/// a video packet whose decode time, in its own ticks, passes the cue
/// track's end makes MP4 mark that end first, and MP4 then moves the cue
/// past the mark (`movenc.c` 7646–7653, 6917–6923). A cue where the last
/// one ends is written. Alone, MP4 writes both (L65).
#[test]
fn l15_mp4_refuses_a_cue_out_of_order() {
  let Some(corpus) = Corpus::new() else { return };
  let video_source = corpus.multi_track_mkv();
  let (_, frames) = first_track(&video_source, TrackKind::Video, 1);
  let source = mov_text_ms_mp4(&corpus);
  let (_, cues) = first_track(&source, TrackKind::Subtitle, 1);
  let cue = subtitle_of(&cues[0]);
  let track = TrackIndex::new(1);
  let base = millis();
  let table = || {
    let mut table = table_of(&video_source, TrackKind::Video);
    table.extend(table_of(&source, TrackKind::Subtitle));
    table
  };
  let mut muxer = muxer_into(&output(&corpus, "l15.mp4"), ContainerName::MP4, table());
  muxer
    .write_video(video_at(&video_of(&frames[0]), Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("video");
  muxer
    .write_subtitle(cue_on(1, &cue, base, (0, 1000)))
    .map_err(|error| error.map_packet(drop))
    .expect("the first cue");
  let early = cue_on(1, &cue, base, (500, 100));
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(early.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::CueOrder {
      track,
      pts: ms(500)
    }
  );
  untouched!(early, back);
  muxer
    .write_subtitle(cue_on(1, &cue, base, (1000, 500)))
    .map_err(|error| error.map_packet(drop))
    .expect("a cue where the last one ends");
  muxer.finish().expect("finished");

  let mut muxer = muxer_into(
    &output(&corpus, "l15-early.mp4"),
    ContainerName::MP4,
    table(),
  );
  let before = cue_on(1, &cue, base, (-10, 100));
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(before.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::CueOrder {
      track,
      pts: ms(-10)
    }
  );
  untouched!(before, back);
}

/// **L16 — a packet libavformat marks a key frame is written as one, and
/// reported** (table G): libavformat marks every packet of a codec whose
/// descriptor counts every frame a key frame — libavcodec's
/// `AV_CODEC_PROP_INTRA_ONLY`, PCM's and MP3's among them (`codec_desc.c`
/// 1998–2002, 2792–2796) — or of any subtitle codec (`ff_is_intra_only`,
/// `avformat.c` 903–912; `mux.c` 820–821): the library's own claim. An
/// unmarked such packet is taken into MP4 and Matroska, reads back a key
/// frame, and the report says so; Matroska writes every subtitle block as
/// one, so an unmarked cue is reported too. A codec without the property
/// is L71's.
///
/// PLANT: the mark unreported leaves the line out.
#[test]
fn l16_a_key_frame_libavformat_marks_is_written_and_reported() {
  let Some(corpus) = Corpus::new() else { return };
  for (source, at, codec) in [
    (pcm_mov(&corpus), 10, "pcm"),
    (audio_file(&corpus, "l16.mp3", "libmp3lame"), 24, "mp3"),
  ] {
    let (_, frames) = first_track(&source, TrackKind::Audio, 2);
    for (container, name) in [
      (ContainerName::MP4, format!("l16-{codec}.mp4")),
      (ContainerName::MATROSKA, format!("l16-{codec}.mkv")),
    ] {
      let target = output(&corpus, &name);
      let mut muxer = muxer_into(&target, container, table_of(&source, TrackKind::Audio));
      muxer
        .write_audio(audio_at(&audio_of(&frames[0]), 0))
        .map_err(|error| error.map_packet(drop))
        .expect("a key frame");
      assert_eq!(marked_of(muxer.report()), 0, "{name}: the premise");
      muxer
        .write_audio(AudioTrackPacket::new(
          TrackIndex::new(0),
          audio_of(&frames[1])
            .with_pts(Some(ms(at)))
            .with_dts(Some(ms(at)))
            .with_flags(PacketFlags::empty()),
        ))
        .map_err(|error| error.map_packet(drop))
        .expect("marked by libavformat");
      assert_eq!(marked_of(muxer.report()), 1, "{name}: reported");
      muxer.finish().expect("finished");
      let keys: Vec<_> = packets(&target)[0].iter().map(|seen| seen.key).collect();
      assert_eq!(keys, vec![true, true], "{name}: read back a key frame");
    }
  }
  let (table, cues) = first_track(&corpus.multi_track_mkv(), TrackKind::Subtitle, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l16-cue.mkv"),
    ContainerName::MATROSKA,
    table,
  );
  muxer
    .write_subtitle(SubtitleTrackPacket::new(
      TrackIndex::new(0),
      subtitle_of(&cues[0])
        .with_pts(Some(ms(0)))
        .with_flags(PacketFlags::empty()),
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("Matroska writes a subtitle as a key frame regardless");
  assert_eq!(marked_of(muxer.report()), 1, "reported");
  muxer.finish().expect("finished");
}

/// **L17 — an empty packet a container drops is refused by name**: any in
/// MP4, an audio packet in Matroska. Matroska writes an empty video
/// packet as a block of its own.
#[test]
fn l17_an_empty_packet_a_container_drops_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (video_table, video) = first_track(&source, TrackKind::Video, 2);
  let mut muxer = muxer_into(&output(&corpus, "l17.mp4"), ContainerName::MP4, video_table);
  muxer
    .write_video(video_at(&video_of(&video[0]), Some(0), 0))
    .expect("the first packet");
  let empty = video_at(&video_holding(&video_of(&video[1]), &[]), Some(40), 40);
  let (refusal, back) = by_container(refusing!(muxer.write_video(empty.clone())));
  assert_eq!(refusal, payload(PayloadRule::Empty));
  untouched!(empty, back);
  muxer.finish().expect("finished");

  let (audio_table, audio) = first_track(&source, TrackKind::Audio, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l17.mkv"),
    ContainerName::MATROSKA,
    audio_table,
  );
  let empty = audio_at(&audio_holding(&audio_of(&audio[0]), &[]), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(empty.clone())));
  assert_eq!(refusal, payload(PayloadRule::Empty));
  untouched!(empty, back);
  muxer.finish().expect("finished");

  let target = output(&corpus, "l17-video.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
  );
  muxer
    .write_video(video_at(&video_of(&video[0]), Some(0), 0))
    .expect("the first packet");
  muxer
    .write_video(video_at(
      &video_holding(&video_of(&video[1]), &[]),
      Some(40),
      40,
    ))
    .expect("Matroska writes an empty video packet");
  muxer.finish().expect("finished");
}

/// **L18 — AAC in an ADTS header is refused by name on a track whose
/// configuration is stated where no filter converts it**, into MP4, which
/// would refuse the first such packet after taking it and write the rest
/// with their headers inside (`movenc.c` 7076–7086), and into Matroska,
/// which would write them into a track that declares raw AAC: with the
/// automatic filters off, and with them on after a raw first packet, which
/// inserts none (`check_bitstream`, `mux.c` 1063–1068). An ADTS first
/// packet inserts the filter (L67).
#[test]
fn l18_aac_in_an_adts_header_is_refused_on_a_configured_track() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, packets) = first_track(&source, TrackKind::Audio, 1);
  let raw = audio_of(&packets[0]);
  let mut framed = vec![0xFF, 0xF1, 0x4C, 0x80, 0x00, 0x00, 0xFC];
  framed.extend_from_slice(raw.data().as_ref());
  for (container, name) in [
    (ContainerName::MP4, "l18.mp4"),
    (ContainerName::MATROSKA, "l18.mkv"),
  ] {
    for on in [true, false] {
      let mut muxer = muxer_with(
        &output(&corpus, name),
        container.clone(),
        table_of(&source, TrackKind::Audio),
        filters(on),
      );
      if on {
        muxer
          .write_audio(audio_at(&raw, 0))
          .map_err(|error| error.map_packet(drop))
          .expect("a raw first packet, which inserts no filter");
      }
      let offered = audio_at(&audio_holding(&raw, &framed), 21);
      let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
      assert_eq!(
        refusal,
        payload(PayloadRule::AdtsHeader),
        "{name}, the filters on: {on}"
      );
      untouched!(offered, back);
    }
  }
}

/// **L19 — MP4 refuses PCM that is not a whole number of frames**, whose
/// rest it would not count.
#[test]
fn l19_mp4_refuses_a_partial_pcm_frame() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, packets) = first_track(&pcm_mov(&corpus), TrackKind::Audio, 1);
  let mut muxer = muxer_into(&output(&corpus, "l19.mp4"), ContainerName::MP4, table);
  let whole = audio_of(&packets[0]);
  let mut bytes = whole.data().as_ref().to_vec();
  bytes.push(0);
  let offered = audio_at(&audio_holding(&whole, &bytes), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::PartialSample));
  untouched!(offered, back);
  muxer
    .write_audio(audio_at(&whole, 0))
    .expect("whole frames");
  muxer.finish().expect("finished");
}

/// **L20 — AV1 whose OBUs do not parse is refused by name** in MP4,
/// which would write a sample of a negative size, and in Matroska, which
/// refuses it after taking it.
#[test]
fn l20_av1_whose_obus_do_not_parse_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  let (_, packets) = first_track(&av1, TrackKind::Video, 1);
  for (container, name) in [
    (ContainerName::MP4, "l20.mp4"),
    (ContainerName::MATROSKA, "l20.mkv"),
  ] {
    let mut muxer = muxer_into(
      &output(&corpus, name),
      container,
      table_of(&av1, TrackKind::Video),
    );
    let packet = video_of(&packets[0]);
    let mut bytes = packet.data().as_ref().to_vec();
    bytes[0] |= 0x80;
    let offered = video_at(&video_holding(&packet, &bytes), Some(0), 0);
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(refusal, payload(PayloadRule::Obus), "{name}");
    untouched!(offered, back);
    muxer
      .write_video(video_at(&packet, Some(0), 0))
      .expect("OBUs that parse");
    muxer.finish().expect("finished");
  }
}

/// **L21 — Matroska refuses WavPack blocks that do not parse whole**: one
/// cut short, which it refuses after taking it, and one with bytes left
/// over, which it would drop.
#[test]
fn l21_matroska_refuses_wavpack_that_does_not_parse_whole() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, packets) = first_track(
    &audio_file(&corpus, "wavpack.mkv", "wavpack"),
    TrackKind::Audio,
    1,
  );
  let mut muxer = muxer_into(&output(&corpus, "l21.mkv"), ContainerName::MATROSKA, table);
  let packet = audio_of(&packets[0]);
  let whole = packet.data().as_ref().to_vec();
  let mut over = whole.clone();
  over.extend([1, 2, 3]);
  for bytes in [&whole[..whole.len() - 1], &over[..]] {
    let offered = audio_at(&audio_holding(&packet, bytes), 0);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
    assert_eq!(refusal, payload(PayloadRule::WavPackBlocks));
    untouched!(offered, back);
  }
  muxer
    .write_audio(audio_at(&packet, 0))
    .expect("whole blocks");
  muxer.finish().expect("finished");
}

/// **L22 — side data a container would refuse is refused by name**: MP4's
/// skip-samples that shorten a packet below nothing, and Matroska's new
/// FLAC STREAMINFO of another length than the track's. A STREAMINFO of
/// the track's length is written.
#[test]
fn l22_side_data_a_container_refuses_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, packets) = first_track(&corpus.multi_track_mkv(), TrackKind::Audio, 1);
  let mut muxer = muxer_into(&output(&corpus, "l22.mp4"), ContainerName::MP4, table);
  let mut skip = 0u32.to_le_bytes().to_vec();
  skip.extend(4096u32.to_le_bytes());
  skip.extend([0, 0]);
  let mut skipping = audio_of(&packets[0])
    .with_pts(Some(ms(0)))
    .with_dts(Some(ms(0)));
  skipping.extra_mut().set_side_data(vec![side(
    ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES,
    &skip,
  )]);
  let offered = AudioTrackPacket::new(TrackIndex::new(0), skipping);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::SkipSamples));
  untouched!(offered, back);

  let (table, packets) = first_track(
    &audio_file(&corpus, "flac.mkv", "flac"),
    TrackKind::Audio,
    2,
  );
  let streaminfo = table[0]
    .extradata()
    .map(|bytes| bytes.as_ref().to_vec())
    .unwrap_or_else(|| table[0].side_data().extradata().to_vec());
  let mut muxer = muxer_into(&output(&corpus, "l22.mkv"), ContainerName::MATROSKA, table);
  let with_extradata = |packet: &Audio, at: i64, bytes: &[u8]| {
    let mut packet = packet.clone().with_pts(Some(ms(at))).with_dts(Some(ms(at)));
    packet.extra_mut().set_side_data(vec![side(
      ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
      bytes,
    )]);
    AudioTrackPacket::new(TrackIndex::new(0), packet)
  };
  let offered = with_extradata(&audio_of(&packets[0]), 0, &[1; 10]);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::FlacStreamInfo));
  untouched!(offered, back);
  muxer
    .write_audio(with_extradata(&audio_of(&packets[0]), 0, &streaminfo))
    .expect("a STREAMINFO of the track's length");
  muxer.finish().expect("finished");
}

/// **L23 — Matroska refuses by name a ProRes packet that does not open on
/// its own frame atom**, which it would drop and its reader put back
/// otherwise. One that does is written and reads back as itself.
#[test]
fn l23_matroska_refuses_prores_off_its_atom() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, frames) = first_track(&prores_mov(&corpus), TrackKind::Video, 2);
  let target = output(&corpus, "l23.mkv");
  let mut muxer = muxer_into(&target, ContainerName::MATROSKA, table);
  let packet = video_of(&frames[0]);
  let mut bytes = packet.data().as_ref().to_vec();
  assert_eq!(&bytes[4..8], b"icpf", "the premise: a ProRes frame's atom");
  bytes[4] = b'x';
  let offered = video_at(&video_holding(&packet, &bytes), Some(0), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::ProResAtom));
  untouched!(offered, back);
  for (index, packet) in frames.iter().enumerate() {
    let at = 40 * index as i64;
    muxer
      .write_video(video_at(&video_of(packet), Some(at), at))
      .expect("a frame on its atom");
  }
  muxer.finish().expect("finished");
  let written = &packets(&target)[0];
  for (index, packet) in frames.iter().enumerate() {
    assert_eq!(
      written[index].bytes,
      video_of(packet).data().as_ref(),
      "read back as itself"
    );
  }
}

/// **L24 — Matroska and WebM refuse by name a WebVTT cue that would not
/// read back from its lines**, here one whose text ends in a line break.
/// A cue that would is written and reads back as itself.
#[test]
fn l24_a_webvtt_cue_that_would_not_read_back_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let source = webvtt_mkv(&corpus);
  let (_, cues) = first_track(&source, TrackKind::Subtitle, 1);
  for (container, name) in [
    (ContainerName::MATROSKA, "l24.mkv"),
    (ContainerName::WEBM, "l24.webm"),
  ] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, container, table_of(&source, TrackKind::Subtitle));
    let cue = subtitle_of(&cues[0]);
    let mut text = cue.data().as_ref().to_vec();
    assert!(!text.ends_with(b"\n"), "the premise: a cue's text");
    text.push(b'\n');
    let offered = subtitle_at(&subtitle_holding(&cue, &text), 0, 1000);
    let (refusal, back) = by_container(refusing!(muxer.write_subtitle(offered.clone())));
    assert_eq!(refusal, payload(PayloadRule::WebVttCue), "{name}");
    untouched!(offered, back);
    muxer
      .write_subtitle(subtitle_at(&cue, 0, 1000))
      .expect("a cue that reads back");
    muxer.finish().expect("finished");
    let written = &packets(&target)[0];
    assert_eq!(written.len(), 1);
    assert_eq!(
      written[0].bytes,
      cue.data().as_ref(),
      "{name}: read back as itself"
    );
  }
}

/// **L25 — MP4 refuses by name AC-3 and E-AC-3 packets its handling would
/// drop or refuse**: an AC-3 packet whose header does not parse; an E-AC-3
/// track's first packet with bytes after its frame that are no dependent
/// frame; and an E-AC-3 frame whose six blocks would follow three held
/// back — the first packet's own, recoded as three — past a sample of six.
#[test]
fn l25_mp4_refuses_ac3_it_would_drop_or_refuse() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, packets) = first_track(&audio_file(&corpus, "ac3.mkv", "ac3"), TrackKind::Audio, 1);
  let mut muxer = muxer_into(&output(&corpus, "l25.mp4"), ContainerName::MP4, table);
  let packet = audio_of(&packets[0]);
  let mut bytes = packet.data().as_ref().to_vec();
  bytes[0] = 0;
  let offered = audio_at(&audio_holding(&packet, &bytes), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::Ac3Header));
  untouched!(offered, back);
  muxer
    .write_audio(audio_at(&packet, 0))
    .expect("an AC-3 frame");
  muxer.finish().expect("finished");

  let eac3 = audio_file(&corpus, "eac3.mkv", "eac3");
  let (table, packets) = first_track(&eac3, TrackKind::Audio, 2);
  let first = audio_of(&packets[0]);
  let mut tail = first.data().as_ref().to_vec();
  tail.extend([1, 2, 3]);
  let mut muxer = muxer_into(&output(&corpus, "l25-eac3.mp4"), ContainerName::MP4, table);
  let offered = audio_at(&audio_holding(&first, &tail), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::Ac3Substreams));
  untouched!(offered, back);

  // The first frame recoded as three blocks: `numblkscod`, bits 4–5 of
  // its fifth byte, at 48 kHz.
  let mut three = first.data().as_ref().to_vec();
  assert_eq!(three[4] >> 6, 0, "the premise: 48 kHz");
  assert_eq!((three[4] >> 4) & 3, 3, "the premise: six blocks");
  three[4] = (three[4] & !0x30) | 0x20;
  let mut muxer = muxer_into(
    &output(&corpus, "l25-blocks.mp4"),
    ContainerName::MP4,
    table_of(&eac3, TrackKind::Audio),
  );
  muxer
    .write_audio(audio_at(&audio_holding(&first, &three), 0))
    .expect("three blocks, held back");
  let six = audio_at(&audio_of(&packets[1]), 32);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(six.clone())));
  assert_eq!(refusal, payload(PayloadRule::Ac3Blocks));
  untouched!(six, back);
}

/// **L26 — a configuration the container needs and the track does not
/// carry is refused at open, by name, and nothing is written**: H.264
/// without one into MP4, Opus without one into MP4, whose `dOps` refuses
/// its absence at the trailer. AAC's is refused only with the automatic
/// filters off (L29); WebM's AV1 takes its first packet's (L124).
#[test]
fn l26_a_missing_configuration_is_refused_at_open() {
  let Some(corpus) = Corpus::new() else { return };
  let open = |name: &str, container: ContainerName, table| {
    let target = output(&corpus, name);
    let result = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      container,
      table,
      &[],
      PacketLimits::default(),
    );
    assert_eq!(
      std::fs::metadata(&target).expect("the file").len(),
      0,
      "nothing was written"
    );
    result.map(drop)
  };
  let none = || Some(bytes_of(&[]));
  let (h264, _) = first_track(&corpus.multi_track_mkv(), TrackKind::Video, 1);
  let h264 = h264
    .into_iter()
    .map(|row| row.with_extradata(none()))
    .collect();
  assert!(matches!(
    open("l26.mp4", ContainerName::MP4, h264),
    Err(MuxOpenError::ConfigurationMissing { codec, .. }) if codec == CodecId::H264
  ));
  let (opus, _) = first_track(&opus_mkv(&corpus), TrackKind::Audio, 1);
  let opus = opus
    .into_iter()
    .map(|row| row.with_extradata(none()))
    .collect();
  assert!(matches!(
    open("l26-opus.mp4", ContainerName::MP4, opus),
    Err(MuxOpenError::ConfigurationMissing { codec, .. }) if codec == CodecId::OPUS
  ));
}

/// **L27 — the report names exactly what each container drops of a timed
/// track's language and flags, and the file agrees**, case by case:
/// Matroska keeps a language but an empty one and `und`, the default and
/// forced flags, commentary, the impairments and original or dub — one of
/// them — and no other; WebM the default and forced flags; MP4 a packed
/// code that unpacks to itself, the enabled flag and its kind boxes. Read
/// back, the report names exactly each declared field the file does not
/// hold.
#[test]
fn l27_the_report_names_what_each_timed_road_drops() {
  use TrackDisposition as D;
  let Some(corpus) = Corpus::new() else { return };
  let h264_source = corpus.multi_track_mkv();
  let av1_source = av1_mkv(&corpus);
  let h264 = first_track(&h264_source, TrackKind::Video, 2).1;
  let av1 = first_track(&av1_source, TrackKind::Video, 2).1;
  let cases = [
    (
      ContainerName::MATROSKA,
      "mkv",
      Some("eng"),
      D::DEFAULT | D::FORCED | D::COMMENT | D::HEARING_IMPAIRED | D::VISUAL_IMPAIRED | D::ORIGINAL,
    ),
    (ContainerName::MATROSKA, "mkv", Some("en-US"), D::DUB),
    (
      ContainerName::MATROSKA,
      "mkv",
      Some(""),
      D::ORIGINAL | D::DUB,
    ),
    (
      ContainerName::MATROSKA,
      "mkv",
      Some("und"),
      D::KARAOKE
        | D::LYRICS
        | D::CLEAN_EFFECTS
        | D::CAPTIONS
        | D::DESCRIPTIONS
        | D::METADATA
        | D::NON_DIEGETIC,
    ),
    (
      ContainerName::WEBM,
      "webm",
      Some("eng"),
      D::DEFAULT | D::FORCED,
    ),
    (
      ContainerName::WEBM,
      "webm",
      Some(""),
      D::COMMENT | D::HEARING_IMPAIRED,
    ),
    (
      ContainerName::MP4,
      "mp4",
      Some("eng"),
      D::DEFAULT | D::HEARING_IMPAIRED | D::COMMENT | D::DUB | D::FORCED,
    ),
    (
      ContainerName::MP4,
      "mp4",
      Some("en"),
      D::VISUAL_IMPAIRED | D::DESCRIPTIONS | D::CAPTIONS,
    ),
    (
      ContainerName::MP4,
      "mp4",
      Some("ENG"),
      D::KARAOKE | D::ORIGINAL,
    ),
    (ContainerName::MP4, "mp4", Some("`ab"), D::empty()),
  ];
  for (index, (container, extension, language, flags)) in cases.into_iter().enumerate() {
    let (source, packets) = if container == ContainerName::WEBM {
      (&av1_source, &av1)
    } else {
      (&h264_source, &h264)
    };
    let mut table = table_of(source, TrackKind::Video);
    table[0].set_language(language.map(Into::into));
    table[0].set_disposition(flags);
    let offered: Vec<Row> = table.iter().map(offered).collect();
    let target = output(&corpus, &format!("l27-{index}.{extension}"));
    let (mut muxer, report) = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      container,
      table,
      &[],
      PacketLimits::default(),
    )
    .expect("open");
    for (at, packet) in packets.iter().enumerate() {
      let at = 40 * at as i64;
      muxer
        .write_video(video_at(&video_of(packet), Some(at), at))
        .map_err(|error| error.map_packet(drop))
        .expect("a packet");
    }
    muxer.finish().expect("the container is finished");
    let written = rows(&target);
    let fields: Vec<Uncarried> = report
      .uncarried()
      .iter()
      .filter(|lost| !matches!(lost, Uncarried::Rewritten { .. }))
      .cloned()
      .collect();
    assert_eq!(
      fields,
      lost(0, &offered[0], &written[0]),
      "case {index}: the report names exactly what the file lost",
    );
  }
}

/// **L28 — a packet the container writes in its own form is reported at
/// open, and reads back so**: MP4 marks each `mov_text` cue's end with an
/// empty sample of its own; MP4 writes a transport stream's Annex B H.264
/// with length prefixes; Matroska strips a WavPack block's header to the
/// fields it keeps.
#[test]
fn l28_a_rewrite_is_reported_and_reads_back_so() {
  let Some(corpus) = Corpus::new() else { return };
  let track = TrackIndex::new(0);
  let open = |name: &str, container: ContainerName, table| {
    FfmpegOwnedMuxer::open(
      File::create(output(&corpus, name)).expect("create"),
      container,
      table,
      &[],
      PacketLimits::default(),
    )
    .expect("open")
  };

  let (table, cues) = first_track(&mov_text_mp4(&corpus), TrackKind::Subtitle, 1);
  let (mut muxer, report) = open("l28.mp4", ContainerName::MP4, table);
  assert!(report.uncarried().contains(&Uncarried::Rewritten {
    track,
    rewrite: Rewrite::CueEnds
  }));
  let cue = subtitle_of(&cues[0]);
  muxer
    .write_subtitle(subtitle_at(&cue, 0, 500))
    .expect("a cue");
  muxer
    .write_subtitle(subtitle_at(&cue, 1000, 500))
    .expect("another, after a gap");
  muxer.finish().expect("finished");
  let ends: Vec<(Option<i64>, bool)> = packets(&output(&corpus, "l28.mp4"))[0]
    .iter()
    .map(|seen| {
      (
        seen
          .pts
          .and_then(|pts| pts.checked_rescale_with(millis(), Rounding::Nearest))
          .map(|pts| pts.pts()),
        seen.bytes == [0, 0],
      )
    })
    .collect();
  // The last cue's end, written at the trailer (`movenc.c` 9024–9031), is
  // not read back.
  assert_eq!(
    ends,
    vec![(Some(0), false), (Some(500), true), (Some(1000), false)],
    "an empty sample at the end of a cue a later one passes, read back as a cue of its own",
  );

  let (table, video) = first_track(&corpus.transport_stream(), TrackKind::Video, 1);
  let (mut muxer, report) = open("l28-annexb.mp4", ContainerName::MP4, table);
  assert!(report.uncarried().contains(&Uncarried::Rewritten {
    track,
    rewrite: Rewrite::LengthPrefixed
  }));
  let offered = video_of(&video[0]);
  assert!(
    offered.data().as_ref().starts_with(&[0, 0, 0, 1])
      || offered.data().as_ref().starts_with(&[0, 0, 1]),
    "the premise: Annex B"
  );
  muxer
    .write_video(video_at(&offered, Some(0), 0))
    .expect("written");
  muxer.finish().expect("finished");
  assert_ne!(
    packets(&output(&corpus, "l28-annexb.mp4"))[0][0].bytes,
    offered.data().as_ref(),
    "read back with length prefixes",
  );

  let (table, blocks) = first_track(
    &audio_file(&corpus, "wavpack.wv", "wavpack"),
    TrackKind::Audio,
    1,
  );
  let (mut muxer, report) = open("l28-wavpack.mkv", ContainerName::MATROSKA, table);
  assert!(report.uncarried().contains(&Uncarried::Rewritten {
    track,
    rewrite: Rewrite::WavPackHeaders
  }));
  let block = audio_of(&blocks[0]);
  muxer.write_audio(audio_at(&block, 0)).expect("written");
  muxer.finish().expect("finished");
  assert_ne!(
    packets(&output(&corpus, "l28-wavpack.mkv"))[0][0].bytes,
    block.data().as_ref(),
    "read back with the header Matroska rebuilds",
  );
}

/// The side data of each packet of `path`'s first track, in order: each
/// entry's kind and bytes.
fn side_data_of(path: &Path) -> Vec<Vec<(i32, Vec<u8>)>> {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  let mut out = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    if packet.track().get() != 0 {
      continue;
    }
    let entries = match &packet {
      DemuxedPacket::Video(p) => p.packet().extra().side_data().to_vec(),
      DemuxedPacket::Audio(p) => p.packet().extra().side_data().to_vec(),
      other => panic!("video or audio: {other:?}"),
    };
    out.push(
      entries
        .iter()
        .map(|entry| (entry.kind(), entry.data().to_vec()))
        .collect(),
    );
  }
  out
}

/// The lines of `report` a kind of loss fills.
fn lines(
  report: &mediaencode_ffmpeg::MuxReport,
  of: impl Fn(&Uncarried) -> bool,
) -> Vec<Uncarried> {
  report
    .uncarried()
    .iter()
    .filter(|line| of(line))
    .cloned()
    .collect()
}

/// **L29 — a transport stream's AAC, framed in ADTS, is remuxed into MP4
/// and Matroska, the conversion reported**: the automatic filter strips
/// each frame's header and makes the track's configuration from the first,
/// as `ffmpeg -c copy` does, and the report names it for the track at the
/// first frame, which inserts it. Each frame reads back as its raw AAC.
/// With the filters off the track opens, its first packet to bring its
/// configuration (R9: ruling 4a, L108): an ADTS frame, which nothing
/// converts, refused by name ([`PayloadRule::AdtsHeader`]), untouched.
#[test]
fn l29_a_transport_streams_adts_aac_is_converted_and_reported() {
  let Some(corpus) = Corpus::new() else { return };
  let ts = corpus.transport_stream();
  let (_, frames) = first_track(&ts, TrackKind::Audio, 3);
  let track = TrackIndex::new(0);
  for (container, name) in [
    (ContainerName::MP4, "l29.mp4"),
    (ContainerName::MATROSKA, "l29.mkv"),
  ] {
    let target = output(&corpus, name);
    let (mut muxer, report) = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      container.clone(),
      table_of(&ts, TrackKind::Audio),
      &[],
      PacketLimits::default(),
    )
    .expect("the filters make the configuration");
    let filtered = Uncarried::Filtered {
      track,
      filter: AutomaticFilter::AacAdtsToAsc,
    };
    assert!(
      !report.uncarried().contains(&filtered),
      "{name}: the first packet decides"
    );
    let mut offered = Vec::new();
    for (index, frame) in frames.iter().enumerate() {
      let frame = audio_of(frame);
      let bytes = frame.data().as_ref().to_vec();
      assert_eq!(
        (bytes[0], bytes[1] & 0xF0),
        (0xFF, 0xF0),
        "the premise: an ADTS frame"
      );
      muxer
        .write_audio(audio_at(&frame, 21 * index as i64))
        .map_err(|error| error.map_packet(drop))
        .expect("an ADTS frame the filter converts");
      offered.push(bytes);
    }
    assert!(
      muxer.report().uncarried().contains(&filtered),
      "{name}: named at the frame that inserts it"
    );
    muxer.finish().expect("finished");
    let written = &packets(&target)[0];
    assert_eq!(written.len(), offered.len(), "{name}");
    for (seen, bytes) in written.iter().zip(&offered) {
      // Seven bytes of header, and two more of CRC where it is present.
      let header = if bytes[1] & 1 == 1 { 7 } else { 9 };
      assert_eq!(seen.bytes, bytes[header..], "{name}: the raw frame");
    }
    let demuxer = FfmpegOwnedDemuxer::open(&target).expect("open");
    assert!(
      !demuxer.tracks()[0].extra().ticket().extradata().is_empty(),
      "{name}: configured from the first frame's header"
    );
  }
  for (container, name) in [
    (ContainerName::MP4, "l29-off.mp4"),
    (ContainerName::MATROSKA, "l29-off.mkv"),
  ] {
    let target = output(&corpus, name);
    let mut muxer = muxer_with(
      &target,
      container,
      table_of(&ts, TrackKind::Audio),
      filters(false),
    );
    let framed = audio_at(&audio_of(&frames[0]), 0);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(framed.clone())));
    assert_eq!(refusal, payload(PayloadRule::AdtsHeader), "{name}");
    untouched!(framed, back);
    muxer.finish().expect("finished");
  }
  // The filter's own rule: a packet that is not one ADTS frame — here two
  // in one — is refused by name, untouched.
  let mut muxer = muxer_into(
    &output(&corpus, "l29-two.mp4"),
    ContainerName::MP4,
    table_of(&ts, TrackKind::Audio),
  );
  let first = audio_of(&frames[0]);
  let mut two = first.data().as_ref().to_vec();
  two.extend_from_slice(audio_of(&frames[1]).data().as_ref());
  let offered = audio_at(&audio_holding(&first, &two), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::AdtsFrame));
  untouched!(offered, back);
}

/// **L30 — MP4 keeps a duration only as the distance to the next decode
/// time, and reports a track whose packets do not abut**, once, when the
/// packet showing it is written. Packets that abut report nothing.
#[test]
fn l30_mp4_reports_the_durations_it_does_not_keep() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, frames) = first_track(&source, TrackKind::Video, 3);
  let at = |frame: &DemuxedPacket<Ffmpeg, FfmpegBytes>, at: i64| {
    video_at(&video_of(frame).with_duration(Some(ms(40))), Some(at), at)
  };
  let durations = |muxer: &FfmpegOwnedMuxer<File>| {
    lines(muxer.report(), |line| {
      matches!(
        line,
        Uncarried::Rewritten {
          rewrite: Rewrite::Durations,
          ..
        }
      )
    })
  };
  let mut muxer = muxer_into(
    &output(&corpus, "l30.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  for (index, frame) in frames.iter().enumerate() {
    muxer
      .write_video(at(frame, 40 * index as i64))
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  assert_eq!(durations(&muxer), vec![], "packets that abut lose nothing");
  muxer.finish().expect("finished");

  let mut muxer = muxer_into(
    &output(&corpus, "l30-gap.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  muxer
    .write_video(at(&frames[0], 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  assert_eq!(durations(&muxer), vec![], "nothing shows it yet");
  // 80 ms after the first, which offered 40.
  muxer
    .write_video(at(&frames[1], 80))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  let reported = vec![Uncarried::Rewritten {
    track: TrackIndex::new(0),
    rewrite: Rewrite::Durations,
  }];
  assert_eq!(durations(&muxer), reported);
  muxer
    .write_video(at(&frames[2], 200))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  assert_eq!(durations(&muxer), reported, "once for the track");
  muxer.finish().expect("finished");
}

/// **L31 — packet side data a container has no place for is reported for
/// its track, by name, once**: MP4 drops closed captions, and may drop
/// skip samples; Matroska keeps a block addition of id 1, which reads back
/// as itself, and drops one of another id.
#[test]
fn l31_side_data_a_container_drops_is_reported_by_name() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, video) = first_track(&source, TrackKind::Video, 2);
  let track = TrackIndex::new(0);
  let with = |packet: &DemuxedPacket<Ffmpeg, FfmpegBytes>, at: i64, entries: Vec<SideDataEntry>| {
    let mut packet = video_of(packet)
      .with_pts(Some(ms(at)))
      .with_dts(Some(ms(at)));
    packet.extra_mut().set_side_data(entries);
    VideoTrackPacket::new(TrackIndex::new(0), packet)
  };
  let sides = |report: &mediaencode_ffmpeg::MuxReport| {
    lines(report, |line| matches!(line, Uncarried::SideData { .. }))
  };

  let mut muxer = muxer_into(
    &output(&corpus, "l31.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  for (index, packet) in video.iter().enumerate() {
    muxer
      .write_video(with(
        packet,
        40 * index as i64,
        vec![side(T::AV_PKT_DATA_A53_CC, &[1, 2, 3])],
      ))
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  assert_eq!(
    sides(muxer.report()),
    vec![Uncarried::SideData {
      track,
      kind: T::AV_PKT_DATA_A53_CC as i32,
      name: Some("A53 Closed Captions"),
      fate: SideDataFate::Dropped,
    }],
    "once, for two packets"
  );
  muxer.finish().expect("finished");

  let (_, audio) = first_track(&source, TrackKind::Audio, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l31-audio.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Audio),
  );
  let mut skip = 0u32.to_le_bytes().to_vec();
  skip.extend(100u32.to_le_bytes());
  skip.extend([0, 0]);
  let mut skipping = audio_of(&audio[0])
    .with_pts(Some(ms(0)))
    .with_dts(Some(ms(0)));
  skipping
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_SKIP_SAMPLES, &skip)]);
  muxer
    .write_audio(AudioTrackPacket::new(track, skipping))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  assert_eq!(
    sides(muxer.report()),
    vec![Uncarried::SideData {
      track,
      kind: T::AV_PKT_DATA_SKIP_SAMPLES as i32,
      name: Some("Skip Samples"),
      fate: SideDataFate::PossiblyDropped,
    }]
  );
  muxer.finish().expect("finished");

  let target = output(&corpus, "l31.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
  );
  let addition = |id: u64| {
    let mut bytes = id.to_be_bytes().to_vec();
    bytes.extend([7, 7]);
    bytes
  };
  muxer
    .write_video(with(
      &video[0],
      0,
      vec![side(T::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL, &addition(1))],
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  assert_eq!(sides(muxer.report()), vec![], "kept");
  muxer
    .write_video(with(
      &video[1],
      40,
      vec![side(T::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL, &addition(2))],
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  assert_eq!(
    sides(muxer.report()),
    vec![Uncarried::SideData {
      track,
      kind: T::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL as i32,
      name: Some("Matroska BlockAdditional"),
      fate: SideDataFate::Dropped,
    }]
  );
  muxer.finish().expect("finished");
  let read = side_data_of(&target);
  let kind = T::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL as i32;
  assert!(
    read[0].contains(&(kind, addition(1))),
    "read back as itself: {read:?}"
  );
  assert!(
    read[1].iter().all(|(entry, _)| *entry != kind),
    "not written: {read:?}"
  );
}

/// PCM in Matroska, whose reader states no channel layout.
#[rustfmt::skip]
fn pcm_mkv(corpus: &Corpus) -> PathBuf {
  generated(corpus, "pcm.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.5",
    "-ac", "2", "-c:a", "pcm_s16le",
  ])
}

/// **L32 — MP4 PCM whose channel layout its `chnl` box cannot write is
/// refused at open, by name, nothing written**: Matroska's PCM reads back
/// with no layout, whose channels MP4 can place nowhere, and would fail
/// the trailer. QuickTime's, its layout stated, is written (L16, L19).
#[test]
fn l32_mp4_refuses_pcm_whose_layout_it_cannot_write() {
  let Some(corpus) = Corpus::new() else { return };
  let table = table_of(&pcm_mkv(&corpus), TrackKind::Audio);
  assert_eq!(
    (
      table[0].side_data().ch_layout().order(),
      table[0].side_data().ch_layout().channels()
    ),
    (
      ffmpeg_next::ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC as i32,
      2
    ),
    "the premise: two channels, no layout"
  );
  let target = output(&corpus, "l32.mp4");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::ChannelLayout { track }) if track.get() == 0),
    "{refused:?}"
  );
  assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
  let (_muxer, _) = FfmpegOwnedMuxer::open(
    File::create(output(&corpus, "l32.mkv")).expect("create"),
    ContainerName::MATROSKA,
    table_of(&pcm_mkv(&corpus), TrackKind::Audio),
    &[],
    PacketLimits::default(),
  )
  .expect("Matroska writes no layout");
}

/// TrueHD in Matroska, from libavcodec's experimental encoder.
#[rustfmt::skip]
fn truehd_mkv(corpus: &Corpus) -> PathBuf {
  generated(corpus, "truehd.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.5",
    "-ac", "2", "-c:a", "truehd", "-strict", "-2",
  ])
}

/// **L33 — TrueHD into MP4 is refused at open, by name, nothing written**:
/// MP4 admits it to its query, and refuses its header unless experiments
/// are allowed.
#[test]
fn l33_mp4_refuses_truehd() {
  let Some(corpus) = Corpus::new() else { return };
  let target = output(&corpus, "l33.mp4");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table_of(&truehd_mkv(&corpus), TrackKind::Audio),
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::CodecNotCarried { track, codec })
        if track.get() == 0 && codec == CodecId::TRUEHD
    ),
    "{refused:?}"
  );
  assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
}

/// RealVideo 1.0 in RealMedia.
#[rustfmt::skip]
fn rv10_rm(corpus: &Corpus) -> PathBuf {
  generated(corpus, "rv10.rm", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25:duration=0.2",
    "-c:v", "rv10",
  ])
}

/// **L34 — RealVideo into Matroska is refused at open, by name, nothing
/// written**: Matroska admits it to its query, and refuses its header.
#[test]
fn l34_matroska_refuses_realvideo() {
  let Some(corpus) = Corpus::new() else { return };
  let target = output(&corpus, "l34.mkv");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    table_of(&rv10_rm(&corpus), TrackKind::Video),
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::CodecNotCarried { track, codec })
        if track.get() == 0 && codec == CodecId::RV10
    ),
    "{refused:?}"
  );
  assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
}

/// VP9 in WebM, made by libvpx.
#[rustfmt::skip]
fn vp9_webm(corpus: &Corpus) -> PathBuf {
  generated(corpus, "vp9.webm", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=25:duration=0.2",
    "-c:v", "libvpx-vp9", "-deadline", "realtime", "-cpu-used", "8",
  ])
}

/// **L35 — with the automatic filters on, Matroska joins VP9's hidden
/// frames into the superframe of the next frame shown, the conversion
/// reported**: two hidden frames and a shown one read back as one
/// superframe, at the shown frame's time; a seventh hidden frame in a row
/// is refused by name. With the filters off, each frame is written as it
/// was handed over.
#[test]
fn l35_vp9_hidden_frames_join_a_superframe() {
  let Some(corpus) = Corpus::new() else { return };
  let source = vp9_webm(&corpus);
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  // The frame marker and profile 0, then: shown (`0x82`), hidden (`0x80`).
  let hidden = |tag: u8| [0x80, tag, tag];
  let shown = [0x82, 9, 9, 9];
  let track = TrackIndex::new(0);
  let target = output(&corpus, "l35.mkv");
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  assert!(report.uncarried().contains(&Uncarried::Filtered {
    track,
    filter: AutomaticFilter::Vp9Superframe
  }));
  for (at, bytes) in [(0, &hidden(1)[..]), (40, &hidden(2)[..]), (80, &shown[..])] {
    muxer
      .write_video(video_at(&video_holding(&frame, bytes), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame the filter takes");
  }
  for index in 0..6 {
    let at = 120 + 40 * index;
    muxer
      .write_video(video_at(&video_holding(&frame, &hidden(3)), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("up to six hidden frames held");
  }
  let seventh = video_at(&video_holding(&frame, &hidden(4)), Some(400), 400);
  let (refusal, back) = by_container(refusing!(muxer.write_video(seventh.clone())));
  assert_eq!(refusal, payload(PayloadRule::Superframe));
  untouched!(seventh, back);
  muxer
    .write_video(video_at(&video_holding(&frame, &shown), Some(440), 440))
    .map_err(|error| error.map_packet(drop))
    .expect("the six joined");
  muxer.finish().expect("finished");
  let written = &packets(&target)[0];
  let mut first = [hidden(1).as_slice(), &hidden(2), &shown].concat();
  // The index: its marker — sizes of one byte, three frames — the sizes,
  // the marker again.
  first.extend([0xC2, 3, 3, 4, 0xC2]);
  assert_eq!(written.len(), 2, "two superframes");
  assert_eq!(written[0].bytes, first, "the first, joined");
  assert_eq!(
    written[0]
      .pts
      .and_then(|pts| pts.checked_rescale_with(millis(), Rounding::Nearest))
      .map(|pts| pts.pts()),
    Some(80),
    "at the shown frame's time"
  );

  let off = output(&corpus, "l35-off.mkv");
  let mut muxer = muxer_with(
    &off,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
    filters(false),
  );
  for (at, bytes) in [(0, &hidden(1)[..]), (40, &hidden(2)[..]), (80, &shown[..])] {
    muxer
      .write_video(video_at(&video_holding(&frame, bytes), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.finish().expect("finished");
  assert_eq!(
    packets(&off)[0]
      .iter()
      .map(|seen| seen.bytes.clone())
      .collect::<Vec<_>>(),
    vec![hidden(1).to_vec(), hidden(2).to_vec(), shown.to_vec()],
    "each as handed over"
  );
}

/// A file whose writes fail as a full disk fails them once its switch is
/// thrown; it seeks and flushes as a file does.
struct FillsUp {
  file: File,
  full: Arc<std::sync::atomic::AtomicBool>,
}

impl Write for FillsUp {
  fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
    if self.full.load(Ordering::Relaxed) {
      return Err(io::Error::from_raw_os_error(ENOSPC));
    }
    self.file.write(buf)
  }
  fn flush(&mut self) -> io::Result<()> {
    self.file.flush()
  }
}

impl Seek for FillsUp {
  fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
    self.file.seek(pos)
  }
}

/// `ENOSPC`, as the platform numbers it.
const ENOSPC: i32 = ffmpeg_next::util::error::ENOSPC;

/// **L36 — a write the sink fails is named the sink's where the muxer met
/// it: at the header, the open's fault; at the trailer, the finish's.**
/// Over a sink full from the start the header's bytes never land, and the
/// open faults at [`MuxStage::Header`] naming [`OutputError::SinkWrite`] —
/// libavformat answers success there, its flush following its check
/// (`mux.c` 482–486 in FFmpeg 9.0.1). Over one that fills up after the last
/// packet, `finish` faults at [`MuxStage::Trailer`], naming the same.
///
/// PLANT: without the base's read of the I/O context's error at every
/// call, the open succeeds over the full sink and the trailer's fault
/// names `Ffmpeg(ENOSPC)`.
#[test]
fn l36_a_failed_write_is_named_the_sinks_at_the_header_and_the_trailer() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let video = owned_video_and_font(&source, 3).video;
  let sink = |name: &str, full: bool| {
    let full = Arc::new(std::sync::atomic::AtomicBool::new(full));
    (
      FillsUp {
        file: File::create(output(&corpus, name)).expect("create"),
        full: Arc::clone(&full),
      },
      full,
    )
  };
  let names_the_write = |error: &OutputError| match error {
    OutputError::SinkWrite(error) => {
      assert_eq!(
        *error,
        ffmpeg_next::Error::from(ffmpeg_next::ffi::AVERROR(ENOSPC))
      );
    }
    other => panic!("expected the sink's failed write, got {other:?}"),
  };

  let (full_sink, _) = sink("l36-header.mkv", true);
  match FfmpegOwnedMuxer::open(
    full_sink,
    ContainerName::MATROSKA,
    video_table(&source),
    &[],
    PacketLimits::default(),
  ) {
    Err(MuxOpenError::Fault(fault)) => {
      assert_eq!(fault.stage(), MuxStage::Header);
      names_the_write(fault.error().expect("the context's account"));
    }
    other => panic!("expected the header's fault, got {:?}", other.map(drop)),
  }

  let (filling, full) = sink("l36-trailer.mkv", false);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    filling,
    ContainerName::MATROSKA,
    video_table(&source),
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for (index, packet) in video.iter().enumerate() {
    let at = 40 * index as i64;
    muxer
      .write_video(restamped(packet, 0, Some(at), Some(at)))
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  full.store(true, Ordering::Relaxed);
  let fault = muxer.finish().expect_err("the disk is full");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  names_the_write(fault.error().expect("the context's account"));
}

/// What reached a [`Tallied`] sink, kept outside it.
#[derive(Default)]
struct Tally {
  written: std::sync::Mutex<Vec<u8>>,
  flushes: AtomicU32,
  drops: AtomicU32,
}

/// A file that keeps a tally of what reaches it: the bytes written, its
/// flushes and its own drop.
struct Tallied {
  file: File,
  tally: Arc<Tally>,
}

impl Write for Tallied {
  fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
    let written = self.file.write(buf)?;
    self
      .tally
      .written
      .lock()
      .expect("the tally")
      .extend_from_slice(&buf[..written]);
    Ok(written)
  }
  fn flush(&mut self) -> io::Result<()> {
    self.tally.flushes.fetch_add(1, Ordering::Relaxed);
    self.file.flush()
  }
}

impl Seek for Tallied {
  fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
    self.file.seek(pos)
  }
}

impl Drop for Tallied {
  fn drop(&mut self) {
    self.tally.drops.fetch_add(1, Ordering::Relaxed);
  }
}

/// **L37 — a muxer dropped mid-file frees its sink once and writes nothing
/// it held.** A video and an audio track of the multi-track file; one video
/// packet written — held in libavformat's interleaving queue, as the audio
/// track has none yet — and the muxer dropped, `finish` never called. The
/// context goes first, with the muxer's `deinit` and the queued packet,
/// then the I/O context: the sink is flushed once and dropped once, and it
/// holds Matroska's header and not the packet.
///
/// PLANT: a `Drop` on the base's context that leaves its I/O context
/// undropped keeps the sink alive (`drops` 0).
#[test]
fn l37_a_muxer_dropped_mid_file_frees_its_sink_once() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let video = owned_video_and_font(&source, 1).video;
  let table = {
    let demuxer = FfmpegOwnedDemuxer::open(&source).expect("open");
    [TrackKind::Video, TrackKind::Audio]
      .into_iter()
      .map(|kind| {
        let row = demuxer
          .tracks()
          .iter()
          .find(|row| row.kind() == kind)
          .expect("a track of the kind");
        TrackDescription::from_track_info(&**row, None, ticket(row)).expect("a description")
      })
      .collect::<Vec<_>>()
  };
  let tally = Arc::new(Tally::default());
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    Tallied {
      file: File::create(output(&corpus, "l37.mkv")).expect("create"),
      tally: Arc::clone(&tally),
    },
    ContainerName::MATROSKA,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  let held = restamped(&video[0], 0, Some(0), Some(0));
  let bytes = held.packet().data().as_ref().to_vec();
  muxer
    .write_video(held)
    .map_err(|error| error.map_packet(drop))
    .expect("a packet the queue holds");
  assert_eq!(tally.drops.load(Ordering::Relaxed), 0);

  drop(muxer);

  assert_eq!(tally.drops.load(Ordering::Relaxed), 1, "dropped once");
  assert_eq!(tally.flushes.load(Ordering::Relaxed), 1, "flushed once");
  let written = tally.written.lock().expect("the tally");
  assert_eq!(&written[..4], &[0x1A, 0x45, 0xDF, 0xA3], "the header");
  assert!(
    !written
      .windows(bytes.len())
      .any(|window| window == bytes.as_slice()),
    "the packet the queue held was freed, never written",
  );
}

/// **L38 — a track whose kind is not its parameters' media type is
/// refused at open, and nothing is written** (table D of the census): a
/// video track over an AAC stream's parameters, which libavformat would
/// make an audio stream of while the muxer judged its packets as video.
///
/// PLANT: without the check in `judge`, Matroska opens over it.
#[test]
fn l38_a_video_track_over_audio_parameters_is_refused_at_open() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let demuxer = FfmpegOwnedDemuxer::open(&source).expect("open");
  let row = |kind: TrackKind| {
    demuxer
      .tracks()
      .iter()
      .find(|row| row.kind() == kind)
      .expect("a track of the kind")
  };
  let pixel_format = match row(TrackKind::Video).params() {
    TrackParams::Video(params) => params.pixel_format().clone(),
    other => panic!("expected video parameters, got {other:?}"),
  };
  let audio = row(TrackKind::Audio);
  let video_over_audio = TrackDescription::new(
    millis(),
    TrackParams::Video(mediaencode::mediaspine::demuxer::VideoTrackParams::new(
      CodecId::AAC,
      64,
      64,
      pixel_format,
      None,
    )),
    ticket(audio),
  )
  .expect("a description");
  let target = output(&corpus, "l38.mkv");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    vec![video_over_audio],
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::MediaTypeMismatch { track }) if track.get() == 0),
    "{:?}",
    refused.map(drop)
  );
  assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
}

/// One ADTS frame of AAC LC at 48 kHz whose channels are its program
/// config element's — channel configuration 0 — no CRC, `payload` after
/// its header.
fn adts_with(payload: &[u8]) -> Vec<u8> {
  let len = 7 + payload.len();
  let fields: [(u64, u32); 15] = [
    (0xFFF, 12),
    (0, 1),
    (0, 2),
    (1, 1),
    (1, 2),
    (3, 4),
    (0, 1),
    (0, 3),
    (0, 1),
    (0, 1),
    (0, 1),
    (0, 1),
    (len as u64, 13),
    (0x7FF, 11),
    (0, 2),
  ];
  let header = fields
    .iter()
    .fold(0u64, |bits, &(value, width)| (bits << width) | value);
  [&header.to_be_bytes()[1..], payload].concat()
}

/// A program config element naming no element and no comment: its element
/// id 5, tag 0, AAC LC at sample rate index 3, every count zero, no
/// mixdown, the byte alignment and a comment of no bytes — six bytes.
const BARE_PCE: [u8; 6] = [0xA0, 0x98, 0, 0, 0, 0];

/// **L39 — a first ADTS frame whose program config element runs past its
/// payload, or ends it, is refused by name, the packet untouched** (table
/// F of the census): `aac_adtstoasc` consumes the element with no check
/// that it fits and leaves the packet a negative size, or an empty one
/// (`aac_adtstoasc.c` 80–95 in FFmpeg 9.0.1). Into MP4 and Matroska, over
/// a transport stream's AAC track, which states no configuration: an
/// element cut a byte short, and one with nothing after it, are refused;
/// the whole element with its raw data after it is converted.
///
/// PLANT: reading the element's id alone, as before, admits the cut one.
#[test]
fn l39_a_truncated_program_config_element_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let ts = corpus.transport_stream();
  let (_, frames) = first_track(&ts, TrackKind::Audio, 1);
  let frame = audio_of(&frames[0]);
  for (container, name) in [
    (ContainerName::MP4, "l39.mp4"),
    (ContainerName::MATROSKA, "l39.mkv"),
  ] {
    let mut muxer = muxer_into(
      &output(&corpus, name),
      container.clone(),
      table_of(&ts, TrackKind::Audio),
    );
    for element in [&BARE_PCE[..5], &BARE_PCE[..]] {
      let cut = audio_at(&audio_holding(&frame, &adts_with(element)), 0);
      let (refusal, back) = by_container(refusing!(muxer.write_audio(cut.clone())));
      assert_eq!(refusal, payload(PayloadRule::AdtsFrame), "{container}");
      untouched!(cut, back);
    }
    let whole = [&BARE_PCE[..], &[0x21, 0x10, 0x05]].concat();
    muxer
      .write_audio(audio_at(&audio_holding(&frame, &adts_with(&whole)), 0))
      .map_err(|error| error.map_packet(drop))
      .expect("a whole element, its raw data after it");
    muxer.finish().expect("finished");
  }
}

/// An HDR10+ ITU-T T.35 payload — the bytes after the T.35 header — of one
/// window, every field the syntax carries set: application version 1, the
/// targeted display at 400, maxscl 1000, 2000, 3000 and an average of 500,
/// two percentiles, the bright pixels at 10, a knee at (100, 200), three
/// anchors and a saturation weight of 5 (the base's laws build it field by
/// field, `mediaio-ffmpeg/src/hdr_metadata/tests.rs`).
const HDR10_PLUS_T35: [u8; 30] = [
  0x01, 0x40, 0x00, 0x0C, 0x80, 0x07, 0xD0, 0x07, 0xD0, 0x05, 0xDC, 0x00, 0x7D, 0x08, 0x08, 0x01,
  0x91, 0x90, 0x4E, 0x20, 0x0A, 0x41, 0x90, 0x32, 0x0C, 0x0A, 0x05, 0x01, 0xE8, 0xA0,
];

/// An SMPTE ST 2094 application 5 payload: a custom reference white of
/// 203, a baseline of 1000, one alternate image at 2000 with a curve of two
/// points (built field by field in the base's laws).
const APP5_T35: [u8; 19] = [
  0x00, 0xC0, 0x00, 0xCB, 0x03, 0xE8, 0x10, 0x07, 0xD0, 0x00, 0x0C, 0x00, 0x64, 0x00, 0xC8, 0x01,
  0x2C, 0x01, 0x90,
];

/// **L40 — HDR metadata side data reaches Matroska only as a struct its
/// writer serializes whole, and then reads back as itself** (table A of
/// the census). Matroska casts an HDR10+ or APP5 entry to libavutil's
/// struct without asking its size (`matroskaenc.c` 2947–2990 in FFmpeg
/// 9.0.1): an entry of sixteen bytes, and an HDR10+ struct naming four
/// windows, are refused by name, each packet handed back untouched; the
/// struct libavutil parses from a T.35 payload is written, and the packet
/// reads back carrying the very bytes. Two entries of one kind are refused
/// in every container, MP4's too.
///
/// PLANT: without the check in `check_packet_rules`, the sixteen bytes
/// reach the writer, which reads the struct past them.
#[test]
fn l40_hdr_metadata_reaches_matroska_only_whole() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  use mediaio_ffmpeg::hdr_metadata::{hdr10_plus_from_t35, smpte2094_app5_from_t35};
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, video) = first_track(&source, TrackKind::Video, 3);
  let with = |index: usize, entries: Vec<SideDataEntry>| {
    let at = 40 * index as i64;
    let mut packet = video_of(&video[index])
      .with_pts(Some(ms(at)))
      .with_dts(Some(ms(at)));
    packet.extra_mut().set_side_data(entries);
    VideoTrackPacket::new(TrackIndex::new(0), packet)
  };
  let plus = hdr10_plus_from_t35(&HDR10_PLUS_T35).expect("libavutil parses the payload");
  let app5 = smpte2094_app5_from_t35(&APP5_T35).expect("libavutil parses the payload");
  let (hdr10_plus, smpte_app5) = (
    T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS,
    T::AV_PKT_DATA_DYNAMIC_HDR_SMPTE_2094_APP5,
  );

  let target = output(&corpus, "l40.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
  );
  let mut four_windows = plus.clone();
  four_windows[2] = 4;
  for (entries, rule) in [
    (
      vec![side(hdr10_plus, &[0; 16])],
      PayloadRule::DynamicHdrPlus,
    ),
    (
      vec![side(hdr10_plus, &four_windows)],
      PayloadRule::DynamicHdrPlus,
    ),
    (
      vec![side(smpte_app5, &[0; 16])],
      PayloadRule::DynamicHdrApp5,
    ),
    (
      vec![side(hdr10_plus, &plus), side(hdr10_plus, &plus)],
      PayloadRule::SideDataRepeated,
    ),
  ] {
    let offered = with(0, entries);
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(refusal, payload(rule));
    untouched!(offered, back);
  }
  muxer
    .write_video(with(0, vec![side(hdr10_plus, &plus)]))
    .map_err(|error| error.map_packet(drop))
    .expect("an HDR10+ struct Matroska writes whole");
  muxer
    .write_video(with(1, vec![side(smpte_app5, &app5)]))
    .map_err(|error| error.map_packet(drop))
    .expect("an APP5 struct Matroska writes whole");
  muxer
    .write_video(with(2, Vec::new()))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  // The decode times Matroska writes none of, its blocks holding the
  // presentation times alone, and nothing else.
  assert_eq!(
    muxer.report().uncarried(),
    [Uncarried::Rewritten {
      track: TrackIndex::new(0),
      rewrite: Rewrite::DecodeTimes,
    }]
  );
  muxer.finish().expect("finished");
  let read = side_data_of(&target);
  assert!(
    read[0].contains(&(hdr10_plus as i32, plus.clone())),
    "the HDR10+ struct reads back as itself: {:?}",
    read[0]
      .iter()
      .map(|(kind, bytes)| (kind, bytes.len()))
      .collect::<Vec<_>>()
  );
  assert!(
    read[1].contains(&(smpte_app5 as i32, app5.clone())),
    "the APP5 struct reads back as itself"
  );

  let mut muxer = muxer_into(
    &output(&corpus, "l40.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  let offered = with(
    0,
    vec![
      side(T::AV_PKT_DATA_A53_CC, &[1]),
      side(T::AV_PKT_DATA_A53_CC, &[2]),
    ],
  );
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::SideDataRepeated));
  untouched!(offered, back);
}

/// **L41 — MP4 refuses the AC-3 its trailer would fail the whole file on:
/// a first frame `dac3` does not define, at that frame; a track that took
/// no frame, at `finish`** (table C of the census). MP4 writes `dac3` from
/// the first frame it parses and refuses a bit stream id past 8 at the
/// trailer (`movenc.c` 431–437 in FFmpeg 9.0.1): the frame recoded with id
/// 9 is refused, untouched, as the first; a later frame is not asked.
/// Without any frame the trailer cannot write the box at all (424–429):
/// `finish` refuses by name before it runs, its fault naming no account of
/// the context's.
///
/// PLANT: without the id's check, the recoded first frame is taken and
/// the trailer fails the file.
#[test]
fn l41_mp4_refuses_the_ac3_its_trailer_would_fail_on() {
  let Some(corpus) = Corpus::new() else { return };
  let source = audio_file(&corpus, "ac3.mkv", "ac3");
  let (table, frames) = first_track(&source, TrackKind::Audio, 2);
  let target = output(&corpus, "l41.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let recoded = |packet: &Audio| {
    let mut bytes = packet.data().as_ref().to_vec();
    assert_eq!(bytes[5] >> 3, 8, "the premise: bit stream id 8");
    bytes[5] = (bytes[5] & 0x07) | (9 << 3);
    audio_holding(packet, &bytes)
  };
  let first = audio_of(&frames[0]);
  let offered = audio_at(&recoded(&first), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::Ac3BitStreamId));
  untouched!(offered, back);
  muxer
    .write_audio(audio_at(&first, 0))
    .map_err(|error| error.map_packet(drop))
    .expect("the first frame, id 8");
  muxer
    .write_audio(audio_at(&recoded(&audio_of(&frames[1])), 32))
    .map_err(|error| error.map_packet(drop))
    .expect("a later frame is not asked");
  muxer.finish().expect("finished");
  assert_eq!(packets(&target)[0].len(), 2);

  // A track that took no frame has no sample, and a file of no fragments
  // leaves it out of its `moov`, its `dac3` with it: finished (R27, Codex
  // R26 [medium]; L213).
  let none = output(&corpus, "l41-none.mp4");
  let muxer = muxer_into(
    &none,
    ContainerName::MP4,
    table_of(&source, TrackKind::Audio),
  );
  muxer.finish().expect("a track of no sample, left out");
}

/// Opus in Matroska, made by libavcodec's own Opus encoder.
#[rustfmt::skip]
fn opus_mkv(corpus: &Corpus) -> PathBuf {
  generated(corpus, "opus.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.5",
    "-ac", "2", "-c:a", "opus", "-strict", "-2",
  ])
}

/// [`opus_mkv`] 10 ms shorter, its encoder's last packet no lone
/// table-of-contents byte: a stream MPEG-TS takes whole.
#[rustfmt::skip]
fn opus_of_two_bytes_mkv(corpus: &Corpus) -> PathBuf {
  generated(corpus, "opus-two-bytes.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.49",
    "-ac", "2", "-c:a", "opus", "-strict", "-2",
  ])
}

/// Two TTML paragraphs in MP4, from libavcodec's TTML encoder.
#[rustfmt::skip]
fn ttml_mp4(corpus: &Corpus) -> PathBuf {
  let srt = written_text(
    corpus,
    "two.srt",
    "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n",
  );
  generated(corpus, "ttml.mp4", &[
    "-i", srt.to_str().expect("utf-8 path"), "-c:s", "ttml",
  ])
}

/// **L42 — a configuration MP4's trailer would refuse, or write empty, is
/// refused at open, by name, nothing written** (table C of the census):
/// FLAC's not one 34-byte STREAMINFO, Opus's shorter than an OpusHead,
/// TTML's header strings from libavcodec's encoder cut short; and Opus
/// with none. Each track opens with its own; FLAC and AV1 with none open,
/// their first packet to bring it (R9: ruling 4a, L108).
///
/// PLANT: without `configuration_invalid`, MP4 opens over the cut FLAC
/// STREAMINFO and its trailer fails the file.
#[test]
fn l42_a_configuration_mp4s_trailer_refuses_is_refused_at_open() {
  let Some(corpus) = Corpus::new() else { return };
  let target = output(&corpus, "l42.mp4");
  let open = |table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>| {
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::MP4,
      table,
      &[],
      PacketLimits::default(),
    );
    opened.map(drop)
  };
  let with = |path: &Path, kind: TrackKind, extradata: Option<&[u8]>| {
    let mut table = table_of(path, kind);
    if let Some(bytes) = extradata {
      table[0].set_extradata(Some(bytes_of(bytes)));
    }
    table
  };
  let refused = |result: Result<(), MuxOpenError>| match result {
    Err(MuxOpenError::ConfigurationInvalid { track, codec }) if track.get() == 0 => {
      assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
      Some(codec)
    }
    Err(MuxOpenError::ConfigurationMissing { track, codec }) if track.get() == 0 => {
      assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
      Some(codec)
    }
    Ok(()) => None,
    other => panic!("expected a configuration refused, got {other:?}"),
  };

  let flac = audio_file(&corpus, "flac.flac", "flac");
  assert_eq!(
    refused(open(with(&flac, TrackKind::Audio, None))),
    None,
    "its own"
  );
  assert!(matches!(
    open(with(&flac, TrackKind::Audio, Some(&[0; 33]))),
    Err(MuxOpenError::ConfigurationInvalid { codec, .. }) if codec == CodecId::FLAC
  ));
  assert_eq!(
    refused(open(with(&flac, TrackKind::Audio, Some(&[])))),
    None,
    "none: its first packet brings it"
  );

  let opus = opus_mkv(&corpus);
  assert_eq!(
    refused(open(with(&opus, TrackKind::Audio, None))),
    None,
    "its own"
  );
  assert!(matches!(
    open(with(&opus, TrackKind::Audio, Some(b"OpusHead\x01\x02"))),
    Err(MuxOpenError::ConfigurationInvalid { codec, .. }) if codec == CodecId::OPUS
  ));
  assert!(matches!(
    open(with(&opus, TrackKind::Audio, Some(&[]))),
    Err(MuxOpenError::ConfigurationMissing { codec, .. }) if codec == CodecId::OPUS
  ));

  assert_eq!(
    refused(open(with(&av1_mkv(&corpus), TrackKind::Video, Some(&[])))),
    None,
    "none: its first packet brings it"
  );

  // TTML read back from MP4 is a document; the configuration of
  // libavcodec's TTML encoder, whose paragraphs MP4 joins, comes only from
  // the encoder, so the track's own is replaced by one cut short.
  let ttml = ttml_mp4(&corpus);
  assert_eq!(
    refused(open(with(&ttml, TrackKind::Subtitle, None))),
    None,
    "its own"
  );
  assert!(matches!(
    open(with(&ttml, TrackKind::Subtitle, Some(b"lavc-ttmlenca\0"))),
    Err(MuxOpenError::ConfigurationInvalid { codec, .. }) if codec == CodecId::TTML
  ));
}

/// **L43 — new extradata a container would refuse, or that would change
/// how it writes the packets after it, is refused by name, the packet
/// untouched** (table C of the census): into MP4, Opus's that is no
/// OpusHead `dOps` takes, H.264's Annex B on a track configured by an
/// `avcC`, FLAC's of another length than 34; into Matroska, AAC's that
/// libavcodec does not parse, that is larger than the space Matroska's
/// header reserved, or any where the header reserved no output sampling
/// frequency (L72). Each container takes what it writes whole: an HE-AAC
/// track's configuration within its space reads back.
///
/// PLANT: without the check of new extradata, the Annex B on an `avcC`
/// track is taken and MP4 rewrites the packets after it.
#[test]
fn l43_new_extradata_a_container_would_refuse_is_refused() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let new_extradata = |bytes: &[u8]| vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, bytes)];
  let carrying = |packet: &Audio, at: i64, entries: Vec<SideDataEntry>| {
    let mut inner = packet.clone().with_pts(Some(ms(at))).with_dts(Some(ms(at)));
    inner.extra_mut().set_side_data(entries);
    AudioTrackPacket::new(TrackIndex::new(0), inner)
  };

  let opus = opus_mkv(&corpus);
  let (table, frames) = first_track(&opus, TrackKind::Audio, 2);
  let own = table[0].side_data().extradata().to_vec();
  let mut muxer = muxer_into(&output(&corpus, "l43-opus.mp4"), ContainerName::MP4, table);
  let offered = carrying(&audio_of(&frames[0]), 0, new_extradata(b"OpusHead"));
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::NewExtradata));
  untouched!(offered, back);
  muxer
    .write_audio(carrying(&audio_of(&frames[0]), 0, new_extradata(&own)))
    .map_err(|error| error.map_packet(drop))
    .expect("an OpusHead dOps takes");
  muxer.finish().expect("finished");

  let source = corpus.multi_track_mkv();
  let (_, video) = first_track(&source, TrackKind::Video, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l43-h264.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  let mut inner = video_of(&video[0])
    .with_pts(Some(ms(0)))
    .with_dts(Some(ms(0)));
  inner
    .extra_mut()
    .set_side_data(new_extradata(&[0, 0, 0, 1, 0x67, 0x42, 0, 0x0A]));
  let offered = VideoTrackPacket::new(TrackIndex::new(0), inner);
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::NewExtradata),
    "Annex B on an avcC track"
  );
  untouched!(offered, back);

  let flac = audio_file(&corpus, "flac.flac", "flac");
  let (table, frames) = first_track(&flac, TrackKind::Audio, 1);
  let mut muxer = muxer_into(&output(&corpus, "l43-flac.mp4"), ContainerName::MP4, table);
  let offered = carrying(&audio_of(&frames[0]), 0, new_extradata(&[0; 33]));
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::FlacStreamInfo));
  untouched!(offered, back);

  let (table, frames) = first_track(&source, TrackKind::Audio, 2);
  let stated = table[0].side_data().extradata().len();
  assert!(stated >= 2, "the premise: the track's AudioSpecificConfig");
  // AAC LC at 48 kHz, stereo, its bytes after the first two read as zeros.
  let config = |len: usize| {
    let mut bytes = vec![0x11, 0x90];
    bytes.resize(len, 0);
    bytes
  };
  // HE-AAC's explicit SBR — 24 kHz, its extension 48 kHz, stereo — whose
  // header reserved the output sampling frequency every update rewrites
  // (L72), in a space of its four bytes.
  const HE: i32 = 4;
  let he = [0x2B, 0x11, 0x88, 0x00];
  let target = output(&corpus, "l43-aac.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    audio_with(&source, HE, Some(&he)),
  );
  // Channel configuration 15, past libavcodec's table; and a valid one
  // longer than the space Matroska's header reserved, the track's own.
  for bytes in [vec![0x11, 0xF8], config(he.len() + 1)] {
    let offered = carrying(&audio_of(&frames[0]), 0, new_extradata(&bytes));
    let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
    assert_eq!(refusal, payload(PayloadRule::NewExtradata), "{bytes:?}");
    untouched!(offered, back);
  }
  muxer
    .write_audio(carrying(
      &audio_of(&frames[0]),
      0,
      new_extradata(&config(he.len())),
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("an AudioSpecificConfig within the space");
  muxer.finish().expect("finished");
  let (written, _) = first_track(&target, TrackKind::Audio, 0);
  assert_eq!(
    written[0].side_data().extradata(),
    &config(he.len())[..],
    "read back"
  );
  // The track's own AAC LC configuration, libavcodec's encoder's, has the
  // header reserve no output sampling frequency: one within the space is
  // refused all the same, the update running over the track entry.
  let mut muxer = muxer_into(
    &output(&corpus, "l43-lc.mkv"),
    ContainerName::MATROSKA,
    table,
  );
  let offered = carrying(&audio_of(&frames[0]), 0, new_extradata(&config(stated)));
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::NewExtradata), "AAC LC's");
  untouched!(offered, back);
}

/// A chapter of `id` from `start` to `end` milliseconds, titled where
/// `title` is given.
fn chapter_of(id: i64, start: i64, end: i64, title: Option<&str>) -> Chapter<Ffmpeg> {
  Chapter::<Ffmpeg>::new(id, millis(), ms(start), ms(end)).with_title(title.map(Into::into))
}

/// A chapter's span in milliseconds, as read back.
fn span_ms(chapter: &Chapter<Ffmpeg>) -> (i64, i64) {
  let in_ms = |time: Timestamp| {
    time
      .checked_rescale_with(millis(), Rounding::Nearest)
      .map(|time| time.pts())
      .expect("a chapter time")
  };
  (in_ms(chapter.start()), in_ms(chapter.end()))
}

/// **L44 — what a container adds, reinterprets or drops of the table is
/// reported at open, and reads back so** (table E of the census): MP4's
/// default flag on the first video and audio track where none declares it
/// (`enable_tracks`, `movenc.c` 7883–7923 in FFmpeg 9.0.1); a Matroska
/// attachment of an image type, read back as an attached picture; an MP4
/// cover of no bytes, not written; MP4's chapters, numbered by position and
/// each ended where the next starts, and a chapter without a title refused;
/// Matroska's chapters, renumbered from 1 where one's id is 0.
///
/// PLANT: without `mp4_defaults_added`, the report is silent on the flag
/// both tracks read back with.
#[test]
fn l44_what_a_container_adds_or_drops_of_the_table_is_reported() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();

  // MP4's default selection.
  let mut table = Vec::new();
  let mut firsts = Vec::new();
  for kind in [TrackKind::Video, TrackKind::Audio] {
    let (mut one, frames) = first_track(&source, kind, 1);
    one[0].set_disposition(TrackDisposition::empty());
    table.extend(one);
    firsts.push(frames.into_iter().next().expect("a packet"));
  }
  let target = output(&corpus, "l44.mp4");
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  let added = lines(&report, |line| {
    matches!(line, Uncarried::DispositionAdded { .. })
  });
  assert_eq!(
    added,
    vec![
      Uncarried::DispositionAdded {
        track: TrackIndex::new(0),
        flags: TrackDisposition::DEFAULT
      },
      Uncarried::DispositionAdded {
        track: TrackIndex::new(1),
        flags: TrackDisposition::DEFAULT
      },
    ]
  );
  muxer
    .write_video(VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&firsts[0])
        .with_pts(Some(ms(0)))
        .with_dts(Some(ms(0))),
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("a video packet");
  muxer
    .write_audio(AudioTrackPacket::new(
      TrackIndex::new(1),
      audio_of(&firsts[1])
        .with_pts(Some(ms(0)))
        .with_dts(Some(ms(0))),
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("an audio packet");
  muxer.finish().expect("finished");
  for row in rows(&target) {
    assert!(
      row.disposition.contains(TrackDisposition::DEFAULT),
      "{row:?}"
    );
  }

  // An image attachment in Matroska reads back as an attached picture: an
  // MP3's PNG cover, its parameters the picture's, as a file of its own.
  let (cover_codec, cover_ticket) = {
    let demuxer = FfmpegOwnedDemuxer::open(&corpus.cover_art_mp3()).expect("open");
    let row = demuxer
      .tracks()
      .iter()
      .find(|row| row.kind() == TrackKind::Attachment)
      .expect("the cover");
    (row.params().codec(), ticket(row))
  };
  assert_eq!(cover_codec, CodecId::PNG, "the premise: a PNG cover");
  let image = |payload: &[u8], mime: Option<&str>| {
    TrackDescription::attachment(
      millis(),
      AttachmentTrackParams::new(cover_codec),
      AttachedFile::new(AttachmentPacket::new(
        bytes_of(payload),
        AttachmentPacketExtra::new(0),
      ))
      .with_filename(Some("cover.png".into()))
      .with_mime_type(mime.map(Into::into)),
      cover_ticket.clone(),
    )
  };
  let png = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 0];
  let target = output(&corpus, "l44.mkv");
  let (_, video) = first_track(&source, TrackKind::Video, 3);
  let mut table = table_of(&source, TrackKind::Video);
  table.push(image(&png, Some("image/png")));
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  assert_eq!(
    lines(&report, |line| matches!(
      line,
      Uncarried::DispositionAdded { .. }
    )),
    vec![Uncarried::DispositionAdded {
      track: TrackIndex::new(1),
      flags: TrackDisposition::ATTACHED_PIC
    }]
  );
  for (index, packet) in video.iter().enumerate() {
    let at = 40 * index as i64;
    muxer
      .write_video(video_at(&video_of(packet), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("finished");
  assert!(
    rows(&target)[1]
      .disposition
      .contains(TrackDisposition::ATTACHED_PIC),
    "read back as an attached picture"
  );

  // An MP4 cover of no bytes: not written, and reported.
  let target = output(&corpus, "l44-cover.mp4");
  let mut table = table_of(&source, TrackKind::Video);
  table.push(image(&[], Some("image/png")));
  let (_, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  assert!(
    report.uncarried().contains(&Uncarried::Attachment {
      track: TrackIndex::new(1)
    }),
    "{report:?}"
  );

  // MP4's chapters: by position, each ending where the next starts.
  let chapters = [
    chapter_of(5, 0, 1000, Some("a")),
    chapter_of(6, 1500, 2000, Some("b")),
  ];
  let target = output(&corpus, "l44-chapters.mp4");
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
    &chapters,
    PacketLimits::default(),
  )
  .expect("open");
  assert_eq!(
    lines(&report, |line| matches!(
      line,
      Uncarried::ChapterId { .. } | Uncarried::ChapterSpan { .. }
    )),
    vec![
      Uncarried::ChapterId { chapter: 0, id: 5 },
      Uncarried::ChapterSpan { chapter: 0 },
      Uncarried::ChapterId { chapter: 1, id: 6 },
    ]
  );
  for (index, packet) in video.iter().enumerate() {
    let at = 1000 * index as i64;
    muxer
      .write_video(video_at(&video_of(packet), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("finished");
  let read = self::chapters(&target);
  assert_eq!(
    read
      .iter()
      .map(|chapter| (chapter.id(), span_ms(chapter)))
      .collect::<Vec<_>>(),
    vec![(0, (0, 1500)), (1, (1500, 2000))],
    "numbered by position, the first ending where the second starts"
  );
  assert!(matches!(
    FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::MP4,
      table_of(&source, TrackKind::Video),
      &[chapter_of(0, 0, 1000, None)],
      PacketLimits::default(),
    ),
    Err(MuxOpenError::ChapterWithoutTitle { chapter: 0 })
  ));

  // Matroska renumbers every chapter where one's id is 0.
  let target = output(&corpus, "l44-chapters.mkv");
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
    &[
      chapter_of(0, 0, 1000, Some("a")),
      chapter_of(7, 1000, 2000, Some("b")),
    ],
    PacketLimits::default(),
  )
  .expect("open");
  assert_eq!(
    lines(&report, |line| matches!(line, Uncarried::ChapterId { .. })),
    vec![
      Uncarried::ChapterId { chapter: 0, id: 0 },
      Uncarried::ChapterId { chapter: 1, id: 7 },
    ]
  );
  for (index, packet) in video.iter().enumerate() {
    let at = 40 * index as i64;
    muxer
      .write_video(video_at(&video_of(packet), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("finished");
  assert_eq!(
    self::chapters(&target)
      .iter()
      .map(Chapter::id)
      .collect::<Vec<_>>(),
    vec![1, 2]
  );
}

/// The report at open of `table` under `container`, and the muxer.
fn opened(
  target: &Path,
  container: ContainerName,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
) -> (FfmpegOwnedMuxer<File>, Vec<Uncarried>) {
  let (muxer, report) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    container,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  (muxer, report.uncarried().to_vec())
}

/// **L45 — MP4 spelled in any case is MP4**: libavformat matches a muxer's
/// name case-insensitively (`av_match_name`), so `MP4` and `Mp4` open the
/// muxer named `mp4`, and the muxer is judged by that name — MP4's 32-bit
/// fields refused as under `mp4`, its report the same.
#[test]
fn l45_mp4_spelled_in_any_case_meets_mp4s_rules() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, packets) = first_track(&source, TrackKind::Video, 2);
  let track = TrackIndex::new(0);
  let past = ms(PAST_I32_SECONDS * 1000);
  let (_, canonical) = opened(
    &output(&corpus, "l45-canonical.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  for spelling in ["MP4", "Mp4"] {
    let (mut muxer, report) = opened(
      &output(&corpus, &format!("l45-{spelling}.mp4")),
      ContainerName::new(spelling),
      table_of(&source, TrackKind::Video),
    );
    assert_eq!(report, canonical, "{spelling}: the report at open");
    muxer
      .write_video(video_at(&video_of(&packets[0]), Some(0), 0))
      .expect("the first packet");
    let gap = video_at(&video_of(&packets[1]), Some(past.pts()), past.pts());
    let (refusal, back) = by_container(refusing!(muxer.write_video(gap.clone())));
    assert_eq!(
      refusal,
      FfmpegMuxRefusal::DtsGap { track, dts: past },
      "{spelling}"
    );
    untouched!(gap, back);
    let long = video_at(
      &video_of(&packets[1]).with_duration(Some(past)),
      Some(40),
      40,
    );
    let (refusal, _) = by_container(refusing!(muxer.write_video(long)));
    assert_eq!(
      refusal,
      FfmpegMuxRefusal::DurationTooLong {
        track,
        duration: past
      },
      "{spelling}"
    );
    muxer.finish().expect("finished");
  }
}

/// **L46 — Matroska spelled in capitals is Matroska**: `MATROSKA` opens the
/// muxer named `matroska`, and its presentation rule holds — an AAC packet
/// inside the codec delay before zero written as it is, one below it
/// moving every stream, as libavformat moves it, reported — and its report
/// is the one under `matroska`.
#[test]
fn l46_matroska_spelled_in_capitals_meets_matroskas_rules() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, audio) = first_track(&source, TrackKind::Audio, 1);
  let mut reports = Vec::new();
  for (spelling, container) in [
    ("canonical", ContainerName::MATROSKA),
    ("capitals", ContainerName::new("MATROSKA")),
  ] {
    for (at, moved) in [(-21, false), (-22, true)] {
      let (mut muxer, report) = opened(
        &output(&corpus, &format!("l46-{spelling}{at}.mkv")),
        container.clone(),
        table_of(&source, TrackKind::Audio),
      );
      muxer
        .write_audio(audio_at(&audio_of(&audio[0]), at))
        .map_err(|error| error.map_packet(drop))
        .expect("as Matroska writes it");
      assert_eq!(
        muxer
          .report()
          .uncarried()
          .contains(&Uncarried::TimesShifted),
        moved,
        "{spelling}: at {at}"
      );
      reports.push((report, muxer.report().clone()));
      muxer.finish().expect("finished");
    }
  }
  assert_eq!(reports[..2], reports[2..], "the reports at open and after");
}

/// **L47 — WebM spelled in capitals is WebM**: `WEBM` opens the muxer named
/// `webm`; its report names VP9's superframe filter as under `webm`, and the
/// filter's rule holds — a seventh hidden frame in a row refused.
#[test]
fn l47_webm_spelled_in_capitals_meets_webms_rules() {
  let Some(corpus) = Corpus::new() else { return };
  let source = vp9_webm(&corpus);
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let hidden = [0x80, 3, 3];
  let track = TrackIndex::new(0);
  let (_, canonical) = opened(
    &output(&corpus, "l47-canonical.webm"),
    ContainerName::WEBM,
    table_of(&source, TrackKind::Video),
  );
  let (mut muxer, report) = opened(
    &output(&corpus, "l47.webm"),
    ContainerName::new("WEBM"),
    table_of(&source, TrackKind::Video),
  );
  assert_eq!(report, canonical, "the report at open");
  assert!(report.contains(&Uncarried::Filtered {
    track,
    filter: AutomaticFilter::Vp9Superframe
  }));
  for index in 0..6 {
    let at = 40 * index;
    muxer
      .write_video(video_at(&video_holding(&frame, &hidden), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("up to six hidden frames held");
  }
  let seventh = video_at(&video_holding(&frame, &hidden), Some(240), 240);
  let (refusal, back) = by_container(refusing!(muxer.write_video(seventh.clone())));
  assert_eq!(refusal, payload(PayloadRule::Superframe));
  untouched!(seventh, back);
}

/// A VP9 frame of `len` bytes, `shown` or hidden, the rest `tag`.
fn vp9_frame(len: usize, shown: bool, tag: u8) -> Vec<u8> {
  let mut bytes = vec![tag; len];
  // The frame marker and profile 0, then show-existing, frame type and
  // show bits.
  bytes[0] = if shown { 0x82 } else { 0x80 };
  bytes
}

/// **L48 — IVF joins VP9's hidden frames whether the automatic filters run
/// or not, and the run is bounded either way** (table B of the census):
/// IVF inserts `vp9_superframe` at its start (`ivf_init`, `ivfenc.c` 42),
/// not at a track's first packet, so turning the filters off leaves it in
/// place — and its conversion is reported. With libavcodec's largest packet
/// lowered to 100 bytes (the seam), a third hidden frame of 40, which no
/// frame shown after it could join within 100, is refused by name, the
/// packet untouched; a shown frame of 10 joins the two held, and the file
/// holds their one superframe.
///
/// PLANT: IVF's filter taken as inserted at the first packet admits the
/// third hidden frame.
#[test]
fn l48_ivfs_vp9_superframes_are_bounded_with_the_filters_off() {
  let Some(corpus) = Corpus::new() else { return };
  let source = vp9_webm(&corpus);
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let track = TrackIndex::new(0);
  let target = output(&corpus, "l48.ivf");
  let (mut muxer, report) = FfmpegOwnedMuxer::open_with(
    File::create(&target).expect("create"),
    ContainerName::new("ivf"),
    table_of(&source, TrackKind::Video),
    &[],
    filters(false).with_lowered_bounds(100, u64::MAX),
  )
  .expect("open");
  assert_eq!(
    report.uncarried(),
    &[
      Uncarried::Filtered {
        track,
        filter: AutomaticFilter::Vp9Superframe
      },
      // IVF writes the presentation time alone, and no key flag (table H).
      Uncarried::Rewritten {
        track,
        rewrite: Rewrite::Durations
      },
      Uncarried::Rewritten {
        track,
        rewrite: Rewrite::SyncFromBitstream
      },
    ],
    "inserted at IVF's start, the filters off"
  );
  for (at, tag) in [(0, 1), (40, 2)] {
    muxer
      .write_video(video_at(
        &video_holding(&frame, &vp9_frame(40, false, tag)),
        Some(at),
        at,
      ))
      .map_err(|error| error.map_packet(drop))
      .expect("held");
  }
  let third = video_at(
    &video_holding(&frame, &vp9_frame(40, false, 3)),
    Some(80),
    80,
  );
  let (refusal, back) = by_container(refusing!(muxer.write_video(third.clone())));
  assert_eq!(refusal, payload(PayloadRule::SuperframeSize));
  untouched!(third, back);
  muxer
    .write_video(video_at(
      &video_holding(&frame, &vp9_frame(10, true, 9)),
      Some(80),
      80,
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("joins the two held");
  muxer.finish().expect("finished");
  let written = &packets(&target)[0];
  assert_eq!(written.len(), 1, "one superframe");
  let mut joined = [
    vp9_frame(40, false, 1),
    vp9_frame(40, false, 2),
    vp9_frame(10, true, 9),
  ]
  .concat();
  joined.extend([0xC2, 40, 40, 10, 0xC2]);
  assert_eq!(written[0].bytes, joined);
}

/// **L49 — Matroska bounds every block its filters put out, not the packet
/// handed over** (table B): VP9's superframe is one block of every frame it
/// joins. With a block's payload lowered to 100 bytes (the seam), hidden
/// frames of 40 — each within it — are refused at the third, which no frame
/// shown after it could join within the bound, the packet untouched before
/// any of it is taken; a shown frame of 20, which would join the two at
/// 105, is refused too, and one of 10 joins them at 95.
///
/// PLANT: the block bound held to the packet handed over admits the third
/// hidden frame.
#[test]
fn l49_matroska_bounds_the_blocks_its_filters_put_out() {
  let Some(corpus) = Corpus::new() else { return };
  let source = vp9_webm(&corpus);
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let target = output(&corpus, "l49.mkv");
  let mut muxer = muxer_with(
    &target,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
    MuxOptions::new().with_lowered_bounds(u64::MAX, 100),
  );
  for (at, tag) in [(0, 1), (40, 2)] {
    muxer
      .write_video(video_at(
        &video_holding(&frame, &vp9_frame(40, false, tag)),
        Some(at),
        at,
      ))
      .map_err(|error| error.map_packet(drop))
      .expect("held");
  }
  for offered in [vp9_frame(40, false, 3), vp9_frame(20, true, 4)] {
    let packet = video_at(&video_holding(&frame, &offered), Some(80), 80);
    let (refusal, back) = by_container(refusing!(muxer.write_video(packet.clone())));
    assert_eq!(refusal, payload(PayloadRule::ClusterSize), "{offered:?}");
    untouched!(packet, back);
  }
  muxer
    .write_video(video_at(
      &video_holding(&frame, &vp9_frame(10, true, 9)),
      Some(80),
      80,
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("joins the two held");
  muxer.finish().expect("finished");
  assert_eq!(packets(&target)[0].len(), 1, "one superframe");
}

/// **L50 — AAC's filter in another container is mirrored as it converts**
/// (table B): FLV inserts `aac_adtstoasc` at an AAC track's first packet
/// where it opens with an ADTS header (`flv_check_bitstream`, `flvenc.c`
/// 1491–1493), and the filter consumes a first frame's program config
/// element with no check that it fits. Over the transport stream's AAC,
/// which states no configuration: an element cut a byte short — put out at
/// size −1 — is refused by name, the packet untouched; one that ends its
/// payload is put out empty, the filter's own way, and admitted. A raw
/// first packet inserts no filter, for good: with no configuration, and
/// none brought, it is refused (table H's
/// [`PayloadRule::ConfigurationAbsent`]); with new extradata, taken; an
/// ADTS packet after it would be written with its header in, and is
/// refused ([`PayloadRule::AdtsHeader`]).
///
/// PLANT: FLV taken off AAC's filter sites admits the cut element.
#[test]
fn l50_aacs_filter_is_mirrored_in_another_container() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let ts = corpus.transport_stream();
  let (_, frames) = first_track(&ts, TrackKind::Audio, 1);
  let frame = audio_of(&frames[0]);
  let mut muxer = muxer_into(
    &output(&corpus, "l50.flv"),
    ContainerName::new("flv"),
    table_of(&ts, TrackKind::Audio),
  );
  let cut = audio_at(&audio_holding(&frame, &adts_with(&BARE_PCE[..5])), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(cut.clone())));
  assert_eq!(refusal, payload(PayloadRule::AdtsFrame));
  untouched!(cut, back);
  muxer
    .write_audio(audio_at(&audio_holding(&frame, &adts_with(&BARE_PCE)), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("an element that ends its payload, put out empty");
  muxer.finish().expect("finished");

  let mut muxer = muxer_into(
    &output(&corpus, "l50-raw.flv"),
    ContainerName::new("flv"),
    table_of(&ts, TrackKind::Audio),
  );
  let bare = audio_at(&audio_holding(&frame, &[0x21, 0x10, 0x05]), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(bare.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::ConfigurationAbsent),
    "none brought"
  );
  untouched!(bare, back);
  let mut configuring = audio_holding(&frame, &[0x21, 0x10, 0x05]);
  configuring
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x11, 0x90])]);
  muxer
    .write_audio(audio_at(&configuring, 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a raw first packet bringing its configuration");
  let framed = audio_at(&audio_holding(&frame, &adts_with(&BARE_PCE[..5])), 21);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(framed.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::AdtsHeader),
    "no filter converts it"
  );
  untouched!(framed, back);
  muxer.finish().expect("finished");
}

/// `fields`, each `(value, width)`, written most significant bit first and
/// padded with zeros to a byte; a field wider than 64 bits is zeros above.
fn bit_payload(fields: &[(u64, u32)]) -> Vec<u8> {
  let mut bits = Vec::new();
  for &(value, width) in fields {
    for bit in (0..width).rev() {
      bits.push(bit < 64 && value >> bit & 1 == 1);
    }
  }
  bits
    .chunks(8)
    .map(|byte| {
      byte
        .iter()
        .chain(core::iter::repeat(&false))
        .take(8)
        .fold(0u8, |acc, &bit| acc << 1 | u8::from(bit))
    })
    .collect()
}

/// **L51 — HDR10+ reaches Matroska exactly where libavutil writes and reads
/// it back whole** (table A of the census; Codex R4's findings 2 and 7). Two
/// windows with no peak table, no percentile and every tone mapping and
/// saturation flag zero — 360 bits declared, 358 written, in 45 bytes
/// either way, the reader reading the two missing flags from the padding's
/// zeros — is admitted, and reads back as itself; one window with a 3 × 3
/// targeted peak table and neither flag — 169 bits declared, 168 written,
/// its 22nd byte never written — is refused by name, the packet untouched.
#[test]
fn l51_hdr10_plus_reaches_matroska_where_libavutil_round_trips_it() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  use mediaio_ffmpeg::hdr_metadata::hdr10_plus_from_t35;
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, video) = first_track(&source, TrackKind::Video, 2);
  let with = |index: usize, entry: Option<&[u8]>| {
    let at = 40 * index as i64;
    let mut packet = video_of(&video[index])
      .with_pts(Some(ms(at)))
      .with_dts(Some(ms(at)));
    packet.extra_mut().set_side_data(
      entry
        .map(|entry| side(T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS, entry))
        .into_iter()
        .collect(),
    );
    VideoTrackPacket::new(TrackIndex::new(0), packet)
  };
  // The version, two windows, the second's geometry, the luminance and no
  // peak table, two windows' statistics, no mastering table, then nothing.
  let zero_windows = hdr10_plus_from_t35(&bit_payload(&[
    (1, 8),
    (2, 2),
    (0, 153),
    (0, 27),
    (0, 1),
    (0, 82),
    (0, 82),
    (0, 1),
  ]))
  .expect("libavutil parses the two windows");
  // The version, one window, the luminance, a 3 × 3 targeted peak table,
  // the window's statistics, no mastering table, then its two flags clear.
  let unwritten = hdr10_plus_from_t35(&bit_payload(&[
    (1, 8),
    (1, 2),
    (0, 27),
    (1, 1),
    (3, 5),
    (3, 5),
    (0, 36),
    (0, 82),
    (0, 1),
    (0, 2),
  ]))
  .expect("libavutil parses the window");
  let target = output(&corpus, "l51.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
  );
  let refused = with(0, Some(&unwritten));
  let (refusal, back) = by_container(refusing!(muxer.write_video(refused.clone())));
  assert_eq!(refusal, payload(PayloadRule::DynamicHdrPlus));
  untouched!(refused, back);
  muxer
    .write_video(with(0, Some(&zero_windows)))
    .map_err(|error| error.map_packet(drop))
    .expect("two windows of nothing, written whole");
  muxer
    .write_video(with(1, None))
    .map_err(|error| error.map_packet(drop))
    .expect("a packet");
  muxer.finish().expect("finished");
  assert!(
    side_data_of(&target)[0].contains(&(T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS as i32, zero_windows)),
    "the two windows read back as themselves"
  );
}

/// `chapters` in seconds: each `(start, end)`, titled.
fn chapters_s(spans: &[(i64, i64)]) -> Vec<Chapter<Ffmpeg>> {
  spans
    .iter()
    .enumerate()
    .map(|(index, &(start, end))| {
      chapter_of(index as i64, start * 1000, end * 1000, Some("chapter"))
    })
    .collect()
}

/// **L52 — MP4's chapter track's samples are counted in the movie
/// timescale its streams make, and a sample MP4 would refuse or move is
/// refused at open** (table C′ of the census; Codex R4's finding 6). MP4
/// counts its chapters in `av_gcd_q` of its streams' time bases — the
/// transport stream's 90 kHz here (`mov_init`, `movenc.c` 8427–8446) — and
/// `check_pkt` refuses a chapter sample past `INT_MAX` ticks, an answer
/// `mov_create_chapter_track` ignores (7807): a chapter of 23 861 s is
/// refused, one of 23 860 s opens and reads back counted in 1/90000; a
/// chapter starting `INT_MAX` ticks or more after the last is refused.
///
/// PLANT: the movie timescale taken as 1000, as before, opens the chapter
/// of 23 861 s.
#[test]
fn l52_mp4s_chapter_samples_are_counted_in_its_movie_timescale() {
  let Some(corpus) = Corpus::new() else { return };
  let ts = corpus.transport_stream();
  let (_, frames) = first_track(&ts, TrackKind::Audio, 1);
  let open = |name: &str, chapters: &[Chapter<Ffmpeg>]| {
    FfmpegOwnedMuxer::open(
      File::create(output(&corpus, name)).expect("create"),
      ContainerName::MP4,
      table_of(&ts, TrackKind::Audio),
      chapters,
      PacketLimits::default(),
    )
  };
  assert!(matches!(
    open("l52-long.mp4", &chapters_s(&[(0, 23_861)])),
    Err(MuxOpenError::ChapterSample { chapter: 0 })
  ));
  assert!(matches!(
    open("l52-gap.mp4", &chapters_s(&[(0, 10), (23_861, 23_862)])),
    Err(MuxOpenError::ChapterSample { chapter: 1 })
  ));
  let (mut muxer, _) = open("l52.mp4", &chapters_s(&[(0, 23_860)])).expect("open");
  muxer
    .write_audio(audio_at(&audio_of(&frames[0]), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  muxer.finish().expect("finished");
  let read = self::chapters(&output(&corpus, "l52.mp4"));
  assert_eq!(read.len(), 1);
  assert_eq!(
    read[0].timebase().den().get(),
    90_000,
    "the movie timescale"
  );
  assert_eq!(span_ms(&read[0]).0, 0);
}

/// A subtitle packet of `packet`'s at `at` ticks of `base`, lasting
/// `duration` of them.
fn subtitle_ticks(
  packet: &Subtitle,
  base: Timebase,
  at: i64,
  duration: i64,
) -> SubtitleTrackPacket<Ffmpeg, FfmpegBytes> {
  SubtitleTrackPacket::new(
    TrackIndex::new(0),
    packet
      .clone()
      .with_pts(Some(Timestamp::new(at, base)))
      .with_duration(Some(Timestamp::new(duration, base))),
  )
}

/// **L53 — MP4's `mov_text` cues are judged from the samples MP4 writes
/// around them** (table C′): an empty sample at zero before the first cue
/// and at each cue's end (`movenc.c` 7625–7656), from which `check_pkt`
/// counts the next one's gap, in the track's own ticks. A first cue 2^31
/// ticks after zero is refused — MP4 would move it; a cue of `INT_MAX`
/// ticks is refused — its end sample would be moved; a cue `INT_MAX` − 1
/// ticks after the last one ends is admitted, as MP4 writes it, and reads
/// back at its time.
///
/// PLANT: the gap counted from the last cue's decode time, as before,
/// admits the first cue 2^31 ticks after zero.
#[test]
fn l53_mov_text_cues_are_judged_from_the_samples_mp4_writes_around_them() {
  let Some(corpus) = Corpus::new() else { return };
  let source = mov_text_mp4(&corpus);
  let (table, cues) = first_track(&source, TrackKind::Subtitle, 1);
  let base = table[0].timebase();
  let cue = subtitle_of(&cues[0]);
  let track = TrackIndex::new(0);
  let at = |ticks: i64| Timestamp::new(ticks, base);
  let (far, edge) = (1i64 << 31, i64::from(i32::MAX));
  let mut muxer = muxer_into(
    &output(&corpus, "l53-far.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Subtitle),
  );
  let first = subtitle_ticks(&cue, base, far, 1000);
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(first.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DtsGap {
      track,
      dts: at(far)
    }
  );
  untouched!(first, back);
  let (refusal, _) = by_container(refusing!(
    muxer.write_subtitle(subtitle_ticks(&cue, base, 0, edge))
  ));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DurationTooLong {
      track,
      duration: at(edge)
    }
  );
  muxer.finish().expect("finished");

  let target = output(&corpus, "l53.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let late = 1000 + edge - 1;
  for (start, duration) in [(0, 1000), (late, 10)] {
    muxer
      .write_subtitle(subtitle_ticks(&cue, base, start, duration))
      .map_err(|error| error.map_packet(drop))
      .expect("a cue MP4 writes as it is");
  }
  muxer.finish().expect("finished");
  assert!(
    packets(&target)[0]
      .iter()
      .any(|seen| seen.pts == Some(at(late))),
    "the late cue reads back at its time"
  );
}

/// **L54 — MP4's TTML paragraphs are judged by the one sample MP4 joins
/// them into** (table C′): from zero to the latest end, at the trailer
/// (`movenc_ttml.c` 236–317), which `check_pkt` refuses past `INT_MAX`
/// ticks, failing the trailer and the file. Over a track configured as
/// libavcodec's TTML encoder configures its own — whose paragraphs MP4
/// joins: a paragraph ending at `INT_MAX` ticks is admitted, and the file
/// finishes; one at `INT_MAX` + 1 is refused by name, the packet untouched.
///
/// PLANT: without the joined sample's rule, the paragraph past it is
/// admitted, and `finish` fails the file.
#[test]
fn l54_mp4s_ttml_is_judged_by_the_sample_it_joins() {
  let Some(corpus) = Corpus::new() else { return };
  let source = ttml_mp4(&corpus);
  let (mut table, paragraphs) = first_track(&source, TrackKind::Subtitle, 1);
  table[0].set_extradata(Some(bytes_of(b"lavc-ttmlenc")));
  let base = table[0].timebase();
  let paragraph = subtitle_holding(&subtitle_of(&paragraphs[0]), b"hello");
  let track = TrackIndex::new(0);
  let edge = i64::from(i32::MAX);
  let mut muxer = muxer_into(&output(&corpus, "l54.mp4"), ContainerName::MP4, table);
  let past = subtitle_ticks(&paragraph, base, edge + 1, 0);
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DocumentSpan {
      track,
      pts: Timestamp::new(edge + 1, base)
    }
  );
  untouched!(past, back);
  muxer
    .write_subtitle(subtitle_ticks(&paragraph, base, edge, 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a paragraph ending at INT_MAX");
  muxer.finish().expect("the joined sample, INT_MAX long");
}

/// `path`'s every track, each attachment with its file.
fn table_with_files(path: &Path) -> Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open the source");
  let mut files: Vec<Option<_>> = demuxer.tracks().iter().map(|_| None).collect();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    if let DemuxedPacket::Attachment(attachment) = packet {
      let (track, payload) = attachment.into_parts();
      files[track.get()] = Some(payload);
    }
  }
  demuxer
    .tracks()
    .iter()
    .zip(files)
    .map(|(row, file)| {
      TrackDescription::from_track_info(&**row, file, ticket(row)).expect("a description")
    })
    .collect()
}

/// **L55 — what a packet's builder would refuse is refused by name, the
/// packet handed back** (Q858 R1): the base's one judgment of what a packet
/// alone decides (`check_packet_build`), which the copy road's builder
/// makes only after the muxer took the packet. Into Matroska: 300 KiB of
/// side data, past the 256 KiB a packet carries; a side-data kind libavcodec
/// does not name; a packet marked trusted; and, under limits of 16 bytes, a
/// 40-byte payload. MP4's cover, whose packet is built after the header,
/// is refused at open, nothing written.
///
/// PLANT: without the judgment in `admit`, the side data reaches the
/// builder, and the write is a fault, the packet lost.
#[test]
fn l55_what_a_packets_builder_refuses_is_refused_with_the_packet_back() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, video) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&video[0]);
  let with = |packet: Video| VideoTrackPacket::new(TrackIndex::new(0), packet);
  let mut muxer = muxer_into(
    &output(&corpus, "l55.mkv"),
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
  );
  let mut bulky = frame.clone().with_pts(Some(ms(0))).with_dts(Some(ms(0)));
  bulky
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_A53_CC, &vec![0; 300 * 1024])]);
  let mut unnamed = frame.clone().with_pts(Some(ms(0))).with_dts(Some(ms(0)));
  unnamed
    .extra_mut()
    .set_side_data(vec![SideDataEntry::new(9999, bytes_of(&[1]))]);
  let trusted = frame
    .clone()
    .with_pts(Some(ms(0)))
    .with_dts(Some(ms(0)))
    .with_flags(PacketFlags::from_bits_retain(
      mediaio_ffmpeg::buffer::TRUSTED_BIT,
    ));
  for (packet, rule) in [
    (bulky, PayloadRule::SideDataBudget),
    (unnamed, PayloadRule::SideDataUnnamed),
    (trusted, PayloadRule::Trusted),
  ] {
    let offered = with(packet);
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(refusal, payload(rule));
    untouched!(offered, back);
  }
  muxer.finish().expect("finished");

  let small = PacketLimits::default().with_max_packet_bytes(16);
  let mut muxer = muxer_with(
    &output(&corpus, "l55-small.mkv"),
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Video),
    MuxOptions::new().with_limits(small),
  );
  let large = with(
    video_holding(&frame, &[0x42; 40])
      .with_pts(Some(ms(0)))
      .with_dts(Some(ms(0))),
  );
  let (refusal, back) = by_container(refusing!(muxer.write_video(large.clone())));
  assert_eq!(refusal, payload(PayloadRule::PayloadTooLarge));
  untouched!(large, back);

  let cover = corpus.cover_art_mp3();
  let target = output(&corpus, "l55-cover.mp4");
  let opened = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table_with_files(&cover),
    &[],
    small,
  );
  assert!(matches!(
    opened,
    Err(MuxOpenError::Cover {
      rule: PayloadRule::PayloadTooLarge,
      ..
    })
  ));
  assert_eq!(
    std::fs::metadata(&target).expect("the file").len(),
    0,
    "nothing written"
  );
}

/// **L56 — the packets an automatic filter still holds at the end are
/// reported, with the report `finish_into_sink` hands back** (Q858 R2):
/// VP9's two hidden frames, which no later frame shows, are dropped by the
/// filter's flush (`vp9_superframe.c` 198–207); a stream ending on a frame
/// shown leaves none.
///
/// PLANT: without the held lines, the report is silent on the two frames.
#[test]
fn l56_what_a_filter_still_holds_at_the_end_is_reported() {
  let Some(corpus) = Corpus::new() else { return };
  let source = vp9_webm(&corpus);
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let track = TrackIndex::new(0);
  for (name, ends_shown) in [("l56-held.mkv", false), ("l56-shown.mkv", true)] {
    let mut muxer = muxer_into(
      &output(&corpus, name),
      ContainerName::MATROSKA,
      table_of(&source, TrackKind::Video),
    );
    let mut frames = vec![
      vp9_frame(4, true, 1),
      vp9_frame(4, false, 2),
      vp9_frame(4, false, 3),
    ];
    if ends_shown {
      frames.push(vp9_frame(4, true, 4));
    }
    for (index, bytes) in frames.iter().enumerate() {
      let at = 40 * index as i64;
      muxer
        .write_video(video_at(&video_holding(&frame, bytes), Some(at), at))
        .map_err(|error| error.map_packet(drop))
        .expect("a frame the filter takes");
    }
    let (_, report) = muxer.finish_into_sink().expect("finished");
    let held: Vec<_> = report
      .uncarried()
      .iter()
      .filter(|line| matches!(line, Uncarried::Held { .. }))
      .cloned()
      .collect();
    if ends_shown {
      assert_eq!(held, vec![], "{name}");
    } else {
      assert_eq!(
        held,
        vec![Uncarried::Held {
          track,
          filter: AutomaticFilter::Vp9Superframe,
          packets: 2
        }],
        "{name}"
      );
    }
  }
}

// ---------------------------------------------------------------------------
//  Table C″: what MP4 writes, not what it is handed.
// ---------------------------------------------------------------------------

/// The time base MP4 counts a 48 kHz audio track in: its sample rate's
/// (`mov_init`, `movenc.c` 8539).
fn at_48k() -> Timebase {
  Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero"))
}

/// `frame`'s bytes, its `numblkscod` — bits 4–5 of its fifth byte, at
/// 48 kHz — recoded as one block.
fn one_block(frame: &Audio) -> Vec<u8> {
  let mut bytes = frame.data().as_ref().to_vec();
  assert_eq!(bytes[4] >> 6, 0, "the premise: 48 kHz");
  bytes[4] &= !0x30;
  bytes
}

/// `packet` on track 0, decoded and presented at `dts` and lasting
/// `duration` ticks of 48 kHz.
fn audio_ticks(packet: &Audio, dts: i64, duration: i64) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  let at = |ticks: i64| Timestamp::new(ticks, at_48k());
  AudioTrackPacket::new(
    TrackIndex::new(0),
    packet
      .clone()
      .with_pts(Some(at(dts)))
      .with_dts(Some(at(dts)))
      .with_duration(Some(at(duration))),
  )
}

/// The first E-AC-3 frame of the corpus's E-AC-3 file — six blocks, 48 kHz
/// — and its one-block recoding, with the file's path.
fn eac3_frames(corpus: &Corpus) -> (PathBuf, Audio, Audio) {
  let source = audio_file(corpus, "eac3.mkv", "eac3");
  let (_, packets) = first_track(&source, TrackKind::Audio, 1);
  let six = audio_of(&packets[0]);
  let one = audio_holding(&six, &one_block(&six));
  (source, six, one)
}

/// **L57 — MP4 judges an E-AC-3 packet's decode time from the last sample
/// it wrote, which a packet it holds does not move** (table C″ of the
/// census). `check_pkt` counts each packet's gap from the last sample MP4
/// wrote on the track, and none before the first (`movenc.c` 6897–6930);
/// MP4 holds a frame of fewer than six blocks, writing nothing, until six
/// make one sample at the first one's decode time (`handle_eac3`,
/// 577–606). Six one-block packets 0.5 × 10⁹ ticks apart are taken — none
/// is judged before the first sample — and make the sample at 0; a packet
/// at 3 × 10⁹ is refused, 3 × 10⁹ after that sample though 0.5 × 10⁹ after
/// the packet before it. A run opened at 2.0 × 10⁹ moves nothing until it
/// is written: a packet at 2.2 × 10⁹ is refused, that far after the sample
/// at 0; once the run is written at 2.0 × 10⁹, a packet at 4.0 × 10⁹ is
/// taken, 2.0 × 10⁹ after it.
///
/// PLANT: the reference advanced on a held packet, as before: the packet at
/// 3 × 10⁹ is taken, and MP4 would write it one tick after the sample at 0,
/// its presentation time dropped.
#[test]
fn l57_mp4_judges_e_ac3_from_the_last_sample_it_wrote() {
  let Some(corpus) = Corpus::new() else { return };
  let (source, _, one) = eac3_frames(&corpus);
  let track = TrackIndex::new(0);
  let taken = |muxer: &mut FfmpegOwnedMuxer<File>, dts: i64, what: &str| {
    muxer
      .write_audio(audio_ticks(&one, dts, 256))
      .map_err(|error| error.map_packet(drop))
      .expect(what);
  };
  let gap = |muxer: &mut FfmpegOwnedMuxer<File>, dts: i64| {
    let offered = audio_ticks(&one, dts, 256);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
    assert_eq!(
      refusal,
      FfmpegMuxRefusal::DtsGap {
        track,
        dts: Timestamp::new(dts, at_48k())
      }
    );
    untouched!(offered, back);
  };
  let step = 500_000_000;
  let mut muxer = muxer_into(
    &output(&corpus, "l57.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Audio),
  );
  for index in 0..6 {
    taken(&mut muxer, index * step, "held, then joined at 0");
  }
  gap(&mut muxer, 6 * step);
  muxer.finish().expect("finished");

  let mut muxer = muxer_into(
    &output(&corpus, "l57-run.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Audio),
  );
  for dts in 0..6 {
    taken(&mut muxer, dts, "the sample at 0");
  }
  let run = 2_000_000_000;
  taken(&mut muxer, run, "a run opened 2.0e9 after the sample at 0");
  gap(&mut muxer, 2_200_000_000);
  for dts in 2_100_000_000..2_100_000_005 {
    taken(&mut muxer, dts, "the run, written at 2.0e9");
  }
  for dts in 4_000_000_000..4_000_000_006 {
    taken(&mut muxer, dts, "2.0e9 after the run's sample");
  }
  muxer.finish().expect("finished");
}

/// **L58 — MP4 joins E-AC-3 frames only within the largest packet
/// `av_grow_packet` grows** (table C″): it grows the sample it joins by
/// each frame, and refuses one that would take it past `INT_MAX` less the
/// padding after taking it (`handle_eac3`, `movenc.c` 592–595;
/// `libavcodec/packet.c` 121–127). The bound lowered, six one-block frames
/// that come to it are joined; one byte less, the sixth is refused, by
/// name, untouched.
///
/// PLANT: without the bound, the sixth frame is taken.
#[test]
fn l58_mp4_joins_e_ac3_within_the_largest_packet() {
  let Some(corpus) = Corpus::new() else { return };
  let (source, _, one) = eac3_frames(&corpus);
  let sum = 6 * one.data().as_ref().len() as u64;
  for (name, bound, sixth_taken) in [("l58.mp4", sum - 1, true), ("l58-past.mp4", sum - 2, false)] {
    let mut muxer = muxer_with(
      &output(&corpus, name),
      ContainerName::MP4,
      table_of(&source, TrackKind::Audio),
      MuxOptions::new().with_lowered_bounds(bound, u64::MAX),
    );
    for dts in 0..5 {
      muxer
        .write_audio(audio_ticks(&one, dts * 256, 256))
        .map_err(|error| error.map_packet(drop))
        .expect("held");
    }
    let sixth = audio_ticks(&one, 5 * 256, 256);
    if sixth_taken {
      muxer
        .write_audio(sixth)
        .map_err(|error| error.map_packet(drop))
        .expect("the sample at the bound");
      muxer.finish().expect("finished");
    } else {
      let (refusal, back) = by_container(refusing!(muxer.write_audio(sixth.clone())));
      assert_eq!(refusal, payload(PayloadRule::Ac3SampleSize), "{name}");
      untouched!(sixth, back);
    }
  }
}

/// **L59 — MP4 refuses at `finish` an E-AC-3 track whose last sample, a
/// joined one, lasts past `INT_MAX` ticks** (table C″): the joined
/// sample's duration is its packets' sum (`handle_eac3`, `movenc.c` 597),
/// and the trailer reads the last sample's from it and asserts it fits
/// (`get_cluster_duration`, 1248–1256), ending the process. Six one-block
/// packets of 400 × 10⁶ ticks each, 2.4 × 10⁹ in all: as the last sample,
/// `finish` refuses by name before the trailer runs; with a six-block
/// frame after them, the file finishes.
///
/// PLANT: without the check, FFmpeg's assertion ends the test process.
#[test]
fn l59_mp4_refuses_a_last_joined_sample_past_int_max() {
  let Some(corpus) = Corpus::new() else { return };
  let (source, six, one) = eac3_frames(&corpus);
  let long = 400_000_000;
  for (name, followed) in [("l59.mp4", false), ("l59-followed.mp4", true)] {
    let mut muxer = muxer_into(
      &output(&corpus, name),
      ContainerName::MP4,
      table_of(&source, TrackKind::Audio),
    );
    for index in 0..6 {
      muxer
        .write_audio(audio_ticks(&one, index * long, long))
        .map_err(|error| error.map_packet(drop))
        .expect("held, each within INT_MAX");
    }
    if followed {
      muxer
        .write_audio(audio_ticks(&six, 2_100_000_000, 1536))
        .map_err(|error| error.map_packet(drop))
        .expect("a sample of its own after the joined one");
      muxer.finish().expect("finished");
    } else {
      let fault = muxer.finish().expect_err("the last sample past INT_MAX");
      assert_eq!(fault.stage(), MuxStage::Trailer);
      assert_eq!(
        fault.refusal(),
        Some(FfmpegMuxRefusal::LastSampleTooLong {
          track: TrackIndex::new(0)
        })
      );
      assert!(fault.error().is_none(), "no account of the context's");
    }
  }
}

/// **L60 — an E-AC-3 track whose last sample MP4 joins ends where its last
/// packet's duration ends it, and the report says so at `finish`** (table
/// C″): MP4 ends the track's edit list at its last sample's decode time and
/// the duration of the packet it was handed last (`movenc.c` 6940,
/// 7329–7342), so a joined sample is presented short of its frames. Twelve
/// abutting one-block packets: their durations are reported, by the report
/// `finish_into_sink` hands back; two abutting six-block frames: nothing.
///
/// PLANT: without the end's line, the report is silent.
#[test]
fn l60_a_last_joined_sample_is_reported_cut_short() {
  let Some(corpus) = Corpus::new() else { return };
  let (source, six, one) = eac3_frames(&corpus);
  let durations = |report: &mediaencode_ffmpeg::MuxReport| {
    report
      .uncarried()
      .iter()
      .filter(|line| {
        matches!(
          line,
          Uncarried::Rewritten {
            rewrite: Rewrite::Durations,
            ..
          }
        )
      })
      .count()
  };
  for (name, frame, blocks, count, reported) in [
    ("l60.mp4", &one, 256, 12, 1),
    ("l60-six.mp4", &six, 1536, 2, 0),
  ] {
    let mut muxer = muxer_into(
      &output(&corpus, name),
      ContainerName::MP4,
      table_of(&source, TrackKind::Audio),
    );
    for index in 0..count {
      muxer
        .write_audio(audio_ticks(frame, index * blocks, blocks))
        .map_err(|error| error.map_packet(drop))
        .expect("an abutting packet");
    }
    assert_eq!(durations(muxer.report()), 0, "{name}: samples that abut");
    let (_, report) = muxer.finish_into_sink().expect("finished");
    assert_eq!(durations(&report), reported, "{name}");
  }
}

/// **L61 — the blocks an E-AC-3 track leaves short of a sample at its end
/// are dropped, the joining reported at open and the run at `finish`**
/// (table C″; [`Rewrite::Ac3Parsed`], [`Uncarried::Unjoined`]): MP4 frees
/// the run it holds without writing it (`mov_free`, `movenc.c`
/// 7951–7955). Two six-block frames and three one-block ones read back as
/// the two, the three counted.
///
/// PLANT: the run unreported at `finish`: no line counts the three.
#[test]
fn l61_e_ac3_blocks_short_of_a_sample_at_the_end_are_dropped() {
  let Some(corpus) = Corpus::new() else { return };
  let (source, six, one) = eac3_frames(&corpus);
  let target = output(&corpus, "l61.mp4");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MP4,
    table_of(&source, TrackKind::Audio),
  );
  assert!(muxer.report().uncarried().contains(&Uncarried::Rewritten {
    track: TrackIndex::new(0),
    rewrite: Rewrite::Ac3Parsed,
  }));
  for (frame, dts) in [
    (&six, 0),
    (&six, 1536),
    (&one, 3072),
    (&one, 3328),
    (&one, 3584),
  ] {
    muxer
      .write_audio(audio_ticks(frame, dts, 256))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  assert!(
    !muxer
      .report()
      .uncarried()
      .iter()
      .any(|line| matches!(line, Uncarried::Unjoined { .. })),
    "not before the end decides"
  );
  let (_, report) = muxer.finish_into_sink().expect("finished");
  assert_eq!(
    lines(&report, |line| matches!(line, Uncarried::Unjoined { .. })),
    vec![Uncarried::Unjoined {
      track: TrackIndex::new(0),
      packets: 3,
    }],
    "the run MP4 frees, counted"
  );
  assert_eq!(packets(&target)[0].len(), 2, "the two six-block frames");
}

// ---------------------------------------------------------------------------
//  E″: the filters FFmpeg decides, named where it decides them.
// ---------------------------------------------------------------------------

/// The filter lines of `report`.
fn filtered(report: &mediaencode_ffmpeg::MuxReport) -> Vec<Uncarried> {
  lines(report, |line| matches!(line, Uncarried::Filtered { .. }))
}

/// **L62 — FLV's AAC filter is named for its track at the packet that
/// inserts it, once, and never where none is** (E″ of the census): its
/// `check_bitstream` inserts `aac_adtstoasc` at a track's first packet
/// where it opens with an ADTS header (`flvenc.c` 1491–1493; `mux.c`
/// 1063–1068). LATM's does the same (`latmenc.c` 255–257), and is not
/// audited (L73). A transport stream's ADTS
/// frames: nothing is named at open, one line at the first frame's write,
/// none more at the second. A configured track's raw AAC: none.
///
/// PLANT: without the transition's line, the report names no filter for
/// the frames it converts.
#[test]
fn l62_flv_names_aacs_filter_at_the_packet_that_inserts_it() {
  let Some(corpus) = Corpus::new() else { return };
  let ts = corpus.transport_stream();
  let (_, frames) = first_track(&ts, TrackKind::Audio, 2);
  let mkv = audio_file(&corpus, "aac.mkv", "aac");
  let (_, raw) = first_track(&mkv, TrackKind::Audio, 1);
  let named = vec![Uncarried::Filtered {
    track: TrackIndex::new(0),
    filter: AutomaticFilter::AacAdtsToAsc,
  }];
  for container in ["flv"] {
    let mut muxer = muxer_into(
      &output(&corpus, &format!("l62.{container}")),
      ContainerName::new(container),
      table_of(&ts, TrackKind::Audio),
    );
    assert_eq!(
      filtered(muxer.report()),
      vec![],
      "{container}: undecided at open"
    );
    for (index, frame) in frames.iter().enumerate() {
      muxer
        .write_audio(audio_at(&audio_of(frame), 21 * index as i64))
        .map_err(|error| error.map_packet(drop))
        .expect("an ADTS frame the filter converts");
      assert_eq!(filtered(muxer.report()), named, "{container}: once");
    }
    muxer.finish().expect("finished");

    let mut muxer = muxer_into(
      &output(&corpus, &format!("l62-raw.{container}")),
      ContainerName::new(container),
      table_of(&mkv, TrackKind::Audio),
    );
    muxer
      .write_audio(audio_at(&audio_of(&raw[0]), 0))
      .map_err(|error| error.map_packet(drop))
      .expect("raw AAC");
    assert_eq!(filtered(muxer.report()), vec![], "{container}: no filter");
    muxer.finish().expect("finished");
  }
}

/// **L63 — MPEG-TS's Annex B conversion is named at the length-prefixed
/// first packet that inserts it, and not for an Annex B one** (E″): its
/// `check_bitstream` inserts `h264_mp4toannexb` at a first packet of five
/// bytes or more opening on no start code (`mpegtsenc.c` 2310–2334).
///
/// PLANT: without the transition's line, the conversion goes unnamed.
#[test]
fn l63_mpeg_ts_names_its_annex_b_conversion_at_the_packet_that_inserts_it() {
  let Some(corpus) = Corpus::new() else { return };
  let mkv = corpus.multi_track_mkv();
  let (_, prefixed) = first_track(&mkv, TrackKind::Video, 2);
  let ts = corpus.transport_stream();
  let (_, annex_b) = first_track(&ts, TrackKind::Video, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l63.ts"),
    ContainerName::new("mpegts"),
    table_of(&mkv, TrackKind::Video),
  );
  assert_eq!(filtered(muxer.report()), vec![], "undecided at open");
  for (index, frame) in prefixed.iter().enumerate() {
    let at = 40 * index as i64;
    muxer
      .write_video(video_at(&video_of(frame), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a length-prefixed frame the filter converts");
    assert_eq!(
      filtered(muxer.report()),
      vec![Uncarried::Filtered {
        track: TrackIndex::new(0),
        filter: AutomaticFilter::H264Mp4ToAnnexB,
      }],
      "once"
    );
  }
  muxer.finish().expect("finished");

  let mut muxer = muxer_into(
    &output(&corpus, "l63-annex-b.ts"),
    ContainerName::new("mpegts"),
    table_of(&ts, TrackKind::Video),
  );
  muxer
    .write_video(video_at(&video_of(&annex_b[0]), Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("an Annex B frame");
  assert_eq!(filtered(muxer.report()), vec![], "no filter");
  muxer.finish().expect("finished");
}

/// **L64 — the filters open decides are named at open** (E″): FLV's
/// `extract_extradata` for H.264 with no configuration (`flvenc.c`
/// 1495–1501), none with one; IVF's `av1_metadata`, inserted at its start
/// whatever the option says (`ivfenc.c` 46); the OBU muxer's, at the first
/// packet, with the filters on alone (`rawenc.c` 572).
///
/// PLANT: an unmirrored filter left unnamed: none of these is named.
#[test]
fn l64_the_filters_open_decides_are_named_at_open() {
  let Some(corpus) = Corpus::new() else { return };
  let named = |name: &str, container: &str, table, on: bool| {
    let muxer = muxer_with(
      &output(&corpus, name),
      ContainerName::new(container),
      table,
      filters(on),
    );
    lines(muxer.report(), |line| {
      matches!(line, Uncarried::Filtered { .. })
    })
    .into_iter()
    .map(|line| match line {
      Uncarried::Filtered { filter, .. } => filter,
      other => panic!("{other:?}"),
    })
    .collect::<Vec<_>>()
  };
  let mkv = corpus.multi_track_mkv();
  let bare = table_of(&mkv, TrackKind::Video)
    .into_iter()
    .map(|row| row.with_extradata(Some(bytes_of(&[]))))
    .collect();
  assert_eq!(
    named("l64.flv", "flv", bare, true),
    vec![AutomaticFilter::ExtractExtradata]
  );
  assert_eq!(
    named(
      "l64-configured.flv",
      "flv",
      table_of(&mkv, TrackKind::Video),
      true
    ),
    vec![]
  );
  let av1 = av1_mkv(&corpus);
  for on in [true, false] {
    assert_eq!(
      named("l64.ivf", "ivf", table_of(&av1, TrackKind::Video), on),
      vec![AutomaticFilter::Av1Metadata],
      "IVF, the filters on {on}"
    );
    assert_eq!(
      named("l64.obu", "obu", table_of(&av1, TrackKind::Video), on),
      if on {
        vec![AutomaticFilter::Av1Metadata]
      } else {
        vec![]
      },
      "OBU, the filters on {on}"
    );
  }
}

// ---------------------------------------------------------------------------
//  The refusals check: refused only where FFmpeg refuses, loses or corrupts.
// ---------------------------------------------------------------------------

/// Two `mov_text` cues in MP4, the track counted in milliseconds — as the
/// `ffmpeg` CLI writes it with `-time_base:s 1/1000`.
#[rustfmt::skip]
fn mov_text_ms_mp4(corpus: &Corpus) -> PathBuf {
  let srt = written_text(
    corpus,
    "two.srt",
    "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n",
  );
  generated(corpus, "movtext-ms.mp4", &[
    "-i", srt.to_str().expect("utf-8 path"), "-c:s", "mov_text", "-time_base:s", "1/1000",
  ])
}

/// `packet` on `track`, presented at `at` and lasting `duration` ticks of
/// `base`.
fn cue_on(
  track: usize,
  packet: &Subtitle,
  base: Timebase,
  (at, duration): (i64, i64),
) -> SubtitleTrackPacket<Ffmpeg, FfmpegBytes> {
  SubtitleTrackPacket::new(
    TrackIndex::new(track),
    packet
      .clone()
      .with_pts(Some(Timestamp::new(at, base)))
      .with_duration(Some(Timestamp::new(duration, base))),
  )
}

/// The `Rewrite::Durations` lines of `report`.
fn durations_of(report: &mediaencode_ffmpeg::MuxReport) -> usize {
  lines(report, |line| {
    matches!(
      line,
      Uncarried::Rewritten {
        rewrite: Rewrite::Durations,
        ..
      }
    )
  })
  .len()
}

/// **L65 — MP4 takes a `mov_text` cue that starts before the last one
/// ends as it is, and the report says what it keeps of the last one's
/// duration; a first cue before zero it does not keep** (table C″; the
/// refusals check). MP4 writes an empty sample at the last cue's end only
/// where the next cue starts past it (`movenc.c` 7646–7653), so a cue at 50
/// after one at 0 of 100 ticks shortens that one to 50, reported at its
/// write; a cue past the end gets its empty sample. Alone in the file, no
/// other track can make MP4 write an end first. Read back: each sample
/// where MP4 put it. A first cue at −30 MP4 writes, but its reader drops a
/// sample that starts before the edit list's start, and counts the samples
/// after it from there (`mov_fix_index`, `mov.c` 4374–4682): refused, by
/// name, untouched.
///
/// PLANT: `mov_text` strict again — a cue before the end refused in every
/// file — refuses the cue at 50.
#[test]
fn l65_mp4_takes_cues_before_the_last_ones_end_as_it_writes_them() {
  let Some(corpus) = Corpus::new() else { return };
  let source = mov_text_ms_mp4(&corpus);
  let (table, cues) = first_track(&source, TrackKind::Subtitle, 1);
  let base = table[0].timebase();
  assert_eq!(base, millis(), "the premise: milliseconds");
  let cue = subtitle_of(&cues[0]);
  let target = output(&corpus, "l65.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  muxer
    .write_subtitle(cue_on(0, &cue, base, (0, 100)))
    .map_err(|error| error.map_packet(drop))
    .expect("a cue");
  assert_eq!(durations_of(muxer.report()), 0, "nothing shortened yet");
  muxer
    .write_subtitle(cue_on(0, &cue, base, (50, 100)))
    .map_err(|error| error.map_packet(drop))
    .expect("a cue before the last one ends, which MP4 takes");
  assert_eq!(durations_of(muxer.report()), 1, "the first one shortened");
  muxer
    .write_subtitle(cue_on(0, &cue, base, (200, 10)))
    .map_err(|error| error.map_packet(drop))
    .expect("a cue past the end");
  muxer.finish().expect("finished");
  let at = |ticks| Some(Timestamp::new(ticks, base));
  // The trailer's empty sample, at 210, lies at the end of the edit list
  // MP4 writes for the track, where FFmpeg's reader presents none.
  let seen: Vec<_> = packets(&target)[0].iter().map(|seen| seen.pts).collect();
  assert_eq!(
    seen,
    vec![at(0), at(50), at(150), at(200)],
    "the cues, and the empty sample at the end MP4 marks before the third"
  );

  let mut muxer = muxer_into(
    &output(&corpus, "l65-before-zero.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Subtitle),
  );
  let before = cue_on(0, &cue, base, (-30, 10));
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(before.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::CueOrder {
      track: TrackIndex::new(0),
      pts: Timestamp::new(-30, base),
    }
  );
  untouched!(before, back);
}

/// **L66 — beside another track, MP4 takes a cue before the last one's end
/// only where no packet of that track can make it write the end first**
/// (table C″): MP4 marks the last cue's end before any packet whose decode
/// time, in its own track's ticks, passes the end counted in the cue
/// track's (`movenc.c` 7646–7653), and then moves the cue past it, its
/// presentation time dropped (6917–6923) — as the `ffmpeg` CLI does to such
/// a cue beside video, logging "Packet duration: -1000 / dts: 2000 ... is
/// out of range". Beside video MP4 counts in sixteenths of a millisecond,
/// finer than a cue track's milliseconds: refused, by name, untouched.
/// Beside it, a cue track counted in microseconds, every video packet
/// handed within the end and libavformat's 10 s of interleaving: taken;
/// with a video packet handed 11 s ahead, which libavformat may hand on
/// first: refused.
///
/// PLANT: without the neighbours' check, the cue beside finer video is
/// taken, and MP4 moves it.
#[test]
fn l66_beside_another_track_an_early_cue_is_taken_only_where_none_can_end_it_first() {
  let Some(corpus) = Corpus::new() else { return };
  let video_source = corpus.multi_track_mkv();
  let (_, frames) = first_track(&video_source, TrackKind::Video, 3);
  for (name, cues_source, beside_finer) in [
    ("l66.mp4", mov_text_ms_mp4(&corpus), true),
    ("l66-coarse.mp4", mov_text_mp4(&corpus), false),
  ] {
    let (cue_table, cues) = first_track(&cues_source, TrackKind::Subtitle, 1);
    let base = cue_table[0].timebase();
    let per_ms = i64::from(base.den().get()) / 1000;
    let cue = subtitle_of(&cues[0]);
    let mut table = table_of(&video_source, TrackKind::Video);
    table.extend(cue_table);
    let mut muxer = muxer_into(&output(&corpus, name), ContainerName::MP4, table);
    muxer
      .write_video(video_at(&video_of(&frames[0]), Some(0), 0))
      .map_err(|error| error.map_packet(drop))
      .expect("video");
    muxer
      .write_subtitle(cue_on(1, &cue, base, (0, 100 * per_ms)))
      .map_err(|error| error.map_packet(drop))
      .expect("a cue");
    muxer
      .write_video(video_at(&video_of(&frames[1]), Some(40), 40))
      .map_err(|error| error.map_packet(drop))
      .expect("video");
    let early = cue_on(1, &cue, base, (50 * per_ms, 100 * per_ms));
    if beside_finer {
      let (refusal, back) = by_container(refusing!(muxer.write_subtitle(early.clone())));
      assert_eq!(
        refusal,
        FfmpegMuxRefusal::CueOrder {
          track: TrackIndex::new(1),
          pts: Timestamp::new(50 * per_ms, base),
        },
        "{name}"
      );
      untouched!(early, back);
    } else {
      muxer
        .write_subtitle(early)
        .map_err(|error| error.map_packet(drop))
        .expect("beside coarser video, handed in time");
      muxer
        .write_video(video_at(&video_of(&frames[2]), Some(11_000), 11_000))
        .map_err(|error| error.map_packet(drop))
        .expect("video 11 s ahead");
      let late = cue_on(1, &cue, base, (60 * per_ms, 10 * per_ms));
      let (refusal, back) = by_container(refusing!(muxer.write_subtitle(late.clone())));
      assert_eq!(
        refusal,
        FfmpegMuxRefusal::CueOrder {
          track: TrackIndex::new(1),
          pts: Timestamp::new(60 * per_ms, base),
        },
        "{name}: a packet handed past the end and the delay"
      );
      untouched!(late, back);
    }
    muxer.finish().expect("finished");
  }
}

/// One ADTS frame of AAC LC at 48 kHz, its channel configuration
/// `channels`, no CRC, `payload` after its header.
fn adts_frame_of(payload: &[u8], channels: u64) -> Vec<u8> {
  let mut frame = adts_with(payload);
  // The channel configuration's three bits straddle the third and fourth
  // bytes (`adts_header.c` 47–52).
  frame[2] = (frame[2] & !1) | u8::from(channels & 4 != 0);
  frame[3] = (frame[3] & 0x3F) | (((channels & 3) as u8) << 6);
  frame
}

/// **L67 — a configured AAC track's first packet decides AAC's filter in
/// MP4 and Matroska, as libavformat decides it** (the refusals check):
/// `mov_check_bitstream` and `mkv_check_bitstream` insert `aac_adtstoasc` at
/// a first packet that opens with an ADTS header, whatever the
/// configuration (`movenc.c` 9143–9145; `matroskaenc.c` 3635–3637), which
/// then converts each ADTS frame and passes raw AAC (`aac_adtstoasc.c`
/// 51–52). Into MP4, an ADTS first frame is taken, the filter named at its
/// write, and reads back as its raw payload; raw and ADTS packets after it
/// are taken. Matroska rewrites the track's configuration with the one the
/// filter makes of the first frame, within the space its header reserved —
/// the stated configuration's length — and refuses one past it after
/// taking the packet (`matroskaenc.c` 3065–3082, 1334–1365); but it
/// rewrites the sampling frequencies with it too, over bytes its header
/// reserved only where the stated configuration had an extension sample
/// rate (3076–3081, 2129–2135), which libavcodec's AAC encoder's has not:
/// the track entry would read back corrupt, so the ADTS first frame is
/// refused, by name, untouched, and a raw one taken with no filter. A first
/// frame whose channels its program config element gives makes one of
/// eight bytes, refused; MP4 makes it a sample description, and takes it.
///
/// PLANT: a configured track taking raw AAC alone, as before: MP4's ADTS
/// first frame is refused; the output sampling frequency held reserved:
/// Matroska's is taken.
#[test]
fn l67_a_configured_aac_tracks_first_packet_decides_its_filter() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (table, frames) = first_track(&source, TrackKind::Audio, 1);
  let stated = table[0].side_data().extradata().len();
  assert!(
    (2..8).contains(&stated),
    "the premise: a configuration shorter than eight bytes, {stated}"
  );
  let raw = audio_of(&frames[0]);
  let framed = adts_frame_of(raw.data().as_ref(), 2);
  for (container, name) in [
    (ContainerName::MP4, "l67.mp4"),
    (ContainerName::MATROSKA, "l67.mkv"),
  ] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(
      &target,
      container.clone(),
      table_of(&source, TrackKind::Audio),
    );
    assert_eq!(
      filtered(muxer.report()),
      vec![],
      "{name}: undecided at open"
    );
    if container == ContainerName::MATROSKA {
      // The configuration the filter makes of the first frame Matroska
      // writes over its header's sampling frequencies, which reserved no
      // output one for this configuration's: the track entry would read
      // back corrupt (`matroskaenc.c` 3076–3081, 2129–2135).
      let first = audio_at(&audio_holding(&raw, &framed), 0);
      let (refusal, back) = by_container(refusing!(muxer.write_audio(first.clone())));
      assert_eq!(refusal, payload(PayloadRule::NewExtradata), "{name}");
      untouched!(first, back);
      muxer
        .write_audio(audio_at(&raw, 0))
        .map_err(|error| error.map_packet(drop))
        .expect("a raw first frame, no filter");
      assert_eq!(filtered(muxer.report()), vec![], "{name}: none inserted");
      muxer.finish().expect("finished");
      continue;
    }
    for (index, bytes) in [&framed, raw.data().as_ref(), &framed]
      .into_iter()
      .enumerate()
    {
      muxer
        .write_audio(audio_at(&audio_holding(&raw, bytes), 21 * index as i64))
        .map_err(|error| error.map_packet(drop))
        .expect("an ADTS first frame inserts the filter, which takes what follows");
    }
    assert_eq!(
      filtered(muxer.report()),
      vec![Uncarried::Filtered {
        track: TrackIndex::new(0),
        filter: AutomaticFilter::AacAdtsToAsc,
      }],
      "{name}"
    );
    muxer.finish().expect("finished");
    let seen = &packets(&target)[0];
    assert_eq!(seen.len(), 3, "{name}");
    assert!(
      seen
        .iter()
        .all(|packet| packet.bytes == raw.data().as_ref()),
      "{name}: each reads back as the raw payload"
    );

    let element = [&BARE_PCE[..], raw.data().as_ref()].concat();
    let offered = audio_at(&audio_holding(&raw, &adts_frame_of(&element, 0)), 0);
    let mut muxer = muxer_into(
      &output(&corpus, &format!("pce-{name}")),
      container.clone(),
      table_of(&source, TrackKind::Audio),
    );
    if container == ContainerName::MATROSKA {
      let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
      assert_eq!(refusal, payload(PayloadRule::NewExtradata), "{name}");
      untouched!(offered, back);
    } else {
      muxer
        .write_audio(offered)
        .map_err(|error| error.map_packet(drop))
        .expect("MP4: a sample description of the configuration made");
      muxer.finish().expect("finished");
    }
  }
}

/// **L68 — MP4 reports new extradata dropped where the track's sample entry
/// reads none of it** (the side-data table; grep G19 of #82): the sample
/// description a packet's new extradata opens (`movenc.c` 7044–7074) is
/// written by the codec's writer, and AC-3's and E-AC-3's `dac3` and `dec3`
/// are MP4's own parse of the frames (418–462, 612–666; 1084–1087,
/// 1507–1510), PCM's `ipcm` holds no configuration (1520–1528): none of its
/// bytes is written. Reported for the track, by name, at the first packet
/// carrying it; nothing reads back with them.
///
/// PLANT: MP4's new extradata kept for every codec again leaves the line
/// out; kept for every codec but AC-3 and E-AC-3, as before the sweep,
/// leaves PCM's out.
#[test]
fn l68_mp4_reports_ac3s_new_extradata_dropped() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let added = [1, 2, 3, 4];
  for codec in ["ac3", "eac3", "pcm"] {
    let source = if codec == "pcm" {
      pcm_mov(&corpus)
    } else {
      audio_file(&corpus, &format!("{codec}.mkv"), codec)
    };
    let (table, frames) = first_track(&source, TrackKind::Audio, 2);
    let target = output(&corpus, &format!("l68-{codec}.mp4"));
    let mut muxer = muxer_into(&target, ContainerName::MP4, table);
    let mut first = audio_of(&frames[0])
      .with_pts(Some(ms(0)))
      .with_dts(Some(ms(0)));
    first
      .extra_mut()
      .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &added)]);
    muxer
      .write_audio(AudioTrackPacket::new(TrackIndex::new(0), first))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame with new extradata");
    assert_eq!(
      lines(muxer.report(), |line| matches!(
        line,
        Uncarried::SideData { .. }
      )),
      vec![Uncarried::SideData {
        track: TrackIndex::new(0),
        kind: T::AV_PKT_DATA_NEW_EXTRADATA as i32,
        name: Some("New Extradata"),
        fate: SideDataFate::Dropped,
      }],
      "{codec}"
    );
    muxer
      .write_audio(audio_at(&audio_of(&frames[1]), 32))
      .map_err(|error| error.map_packet(drop))
      .expect("the next frame");
    muxer.finish().expect("finished");
    let (written, _) = first_track(&target, TrackKind::Audio, 0);
    assert_ne!(written[0].side_data().extradata(), &added[..], "{codec}");
    assert!(
      side_data_of(&target)
        .iter()
        .flatten()
        .all(|(_, bytes)| bytes.as_slice() != &added[..]),
      "{codec}: no packet reads back with them"
    );
  }
}

/// One PGS display set as FFmpeg's SUP demuxer reads it: a presentation
/// segment of no objects, then an end segment, a packet each, at zero
/// (`supdec.c` 39–68).
fn pgs_sup(corpus: &Corpus) -> PathBuf {
  let out = output(corpus, "one-set.sup");
  if !out.exists() {
    let segment = |kind: u8, payload: &[u8]| {
      let mut bytes = b"PG".to_vec();
      bytes.extend(0u32.to_be_bytes());
      bytes.extend(0u32.to_be_bytes());
      bytes.push(kind);
      bytes.extend(u16::try_from(payload.len()).expect("small").to_be_bytes());
      bytes.extend(payload);
      bytes
    };
    // 1920 × 1080, composition 0, an epoch start, no palette update, no
    // objects.
    let presentation = [0x07, 0x80, 0x04, 0x38, 0x10, 0, 0, 0x80, 0, 0, 0];
    let set = [segment(0x16, &presentation), segment(0x80, &[])].concat();
    std::fs::write(&out, set).expect("write");
  }
  out
}

/// **L69 — every mirror of libavformat's timing moves on what an automatic
/// filter puts out, not on what it takes** (Codex R6 [high]; table G).
/// PGS's filter puts a display set out at its end segment's packet, with
/// the times of the packet that held its presentation segment
/// (`pgs_frame_merge.c` 132–151): this muxer holds the set itself until
/// then, and hands it to libavformat whole. Beside video and audio in
/// Matroska, a presentation segment at −40 s is held; video at 0 and audio
/// 10 s after make libavformat's first write without it (`mux.c` 939–1003);
/// its end segment would then put the set out at −40 s, which that write's
/// move no longer lifts — Matroska would wrap its 16-bit block time
/// (`matroskaenc.c` 2888, 3146–3163) — so it is refused by name, untouched,
/// no move reported, and the held packet handed back whole, nothing of the
/// set written. Ended before the other streams' packets, the same set is
/// put out first, and its −40 s moves every stream: read back at 0, the
/// video at 40 s.
///
/// PLANT: the mirrors moved on what the filter takes (`Step::owns`), the
/// muxer holding nothing: the held presentation segment moves every stream,
/// and the end segment is taken.
#[test]
fn l69_every_mirror_moves_on_what_a_filter_puts_out() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let (_, audio) = first_track(&source, TrackKind::Audio, 1);
  let sup = pgs_sup(&corpus);
  let (_, segments) = first_track(&sup, TrackKind::Subtitle, 2);
  let table = || {
    let mut table = table_of(&source, TrackKind::Video);
    table.extend(table_of(&source, TrackKind::Audio));
    table.extend(table_of(&sup, TrackKind::Subtitle));
    table
  };
  let segment = |index: usize, at: i64| {
    SubtitleTrackPacket::new(
      TrackIndex::new(2),
      subtitle_of(&segments[index]).with_pts(Some(ms(at))),
    )
  };
  let video = |at: i64| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[0])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at))),
    )
  };
  let sound = |at: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(1),
      audio_of(&audio[0])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at))),
    )
  };
  let shifted = |muxer: &FfmpegOwnedMuxer<File>| {
    muxer
      .report()
      .uncarried()
      .contains(&Uncarried::TimesShifted)
  };

  let target = output(&corpus, "l69.mkv");
  let mut muxer = muxer_into(&target, ContainerName::MATROSKA, table());
  let presentation = segment(0, -40_000);
  muxer
    .write_subtitle(presentation.clone())
    .map_err(|error| error.map_packet(drop))
    .expect("held by the muxer");
  muxer
    .write_video(video(0))
    .map_err(|error| error.map_packet(drop))
    .expect("video");
  muxer
    .write_audio(sound(10_001))
    .map_err(|error| error.map_packet(drop))
    .expect("audio 10 s on: libavformat's first write");
  assert!(!shifted(&muxer), "nothing early reached libavformat");
  let end = segment(1, -39_999);
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(end.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::BeforeZero {
      track: TrackIndex::new(2),
      timestamp: ms(-40_000),
    },
    "the set's times, its presentation segment's"
  );
  untouched!(end, back);
  let held = muxer.take_held();
  assert_eq!(held.len(), 1, "the presentation segment's packet");
  untouched!(presentation, held[0]);
  assert!(!shifted(&muxer));
  muxer.finish().expect("finished");
  let seen = packets(&target);
  assert_eq!(seen[2].len(), 0, "nothing of the set written");
  assert_eq!(seen[0][0].pts, Some(ms(0)), "the video not moved");

  let target = output(&corpus, "l69-first.mkv");
  let mut muxer = muxer_into(&target, ContainerName::MATROSKA, table());
  for (index, at) in [(0, -40_000), (1, -39_999)] {
    muxer
      .write_subtitle(segment(index, at))
      .map_err(|error| error.map_packet(drop))
      .expect("the set, put out at its end");
  }
  muxer
    .write_video(video(0))
    .map_err(|error| error.map_packet(drop))
    .expect("video");
  assert!(shifted(&muxer), "the set before zero moves every stream");
  muxer
    .write_audio(sound(10_001))
    .map_err(|error| error.map_packet(drop))
    .expect("audio");
  muxer.finish().expect("finished");
  let seen = packets(&target);
  assert_eq!(
    seen[2].iter().map(|seen| seen.pts).collect::<Vec<_>>(),
    vec![Some(ms(0))],
    "the set, one block, moved by 40 s"
  );
  assert_eq!(seen[0][0].pts, Some(ms(40_000)), "the video moved with it");
}

/// **L70 — FLV refuses by name a packet decoded before the first one FLV
/// wrote** (grep G18 of #82; table G): FLV keeps the first packet it writes
/// as its reference, and refuses every later packet before it after taking
/// it — "Packets are not in the proper order with respect to DTS"
/// (`flvenc.c` 1267–1274). Beside audio that holds nothing, libavformat
/// writes the video at 5 s once a packet 10 s on arrives (`mux.c`
/// 939–1003): audio at 2 s after that is refused, untouched; at 5 s, taken.
///
/// PLANT: FLV's reference unmirrored takes the audio at 2 s, which FLV then
/// refuses after taking it.
#[test]
fn l70_flv_refuses_a_packet_before_the_first_it_wrote() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, frames) = first_track(&source, TrackKind::Video, 2);
  let (_, audio) = first_track(&source, TrackKind::Audio, 1);
  let mut table = table_of(&source, TrackKind::Video);
  table.extend(table_of(&source, TrackKind::Audio));
  let target = output(&corpus, "l70.flv");
  let mut muxer = muxer_into(&target, ContainerName::new("flv"), table);
  for (frame, at) in frames.iter().zip([5_000, 15_001]) {
    muxer
      .write_video(video_at(&video_of(frame), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("video");
  }
  let sound = |at: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(1),
      audio_of(&audio[0])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at))),
    )
  };
  let early = sound(2_000);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(early.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::BeforeFirstDts {
      track: TrackIndex::new(1),
      dts: ms(2_000),
    }
  );
  untouched!(early, back);
  muxer
    .write_audio(sound(5_000))
    .map_err(|error| error.map_packet(drop))
    .expect("at the first packet FLV wrote");
  muxer.finish().expect("finished");
  let seen = packets(&target);
  assert_eq!(
    seen[1].iter().map(|seen| seen.dts).collect::<Vec<_>>(),
    vec![Some(ms(5_000))],
    "what was admitted"
  );
}

/// The `Rewrite::KeyFramesMarked` lines of `report`.
fn marked_of(report: &mediaencode_ffmpeg::MuxReport) -> usize {
  lines(report, |line| {
    matches!(
      line,
      Uncarried::Rewritten {
        rewrite: Rewrite::KeyFramesMarked,
        ..
      }
    )
  })
  .len()
}

/// `path`'s first audio track as a one-track table, its stream's codec
/// profile forced to `profile` and, where given, its configuration to
/// `config` — an AAC track with USAC's profile over an AAC LC
/// configuration, say, or the other way about, which no `ffmpeg` CLI
/// encodes.
fn audio_with(
  path: &Path,
  profile: i32,
  config: Option<&[u8]>,
) -> Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> {
  use ffmpeg_next::ffi::{AV_INPUT_BUFFER_PADDING_SIZE, av_freep, av_mallocz};
  let mut table = table_of(path, TrackKind::Audio);
  let index = table[0].side_data().stream_index();
  let mut parameters = table[0].side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
  // writes; `profile` and `extradata_size` are plain integer fields, and
  // the extradata is replaced as libavcodec allocates it — freed with
  // `av_freep`, allocated zeroed with its padding by `av_mallocz`.
  unsafe {
    let par = parameters.as_mut_ptr();
    (*par).profile = profile;
    if let Some(config) = config {
      av_freep(core::ptr::addr_of_mut!((*par).extradata).cast());
      let data = av_mallocz(config.len() + AV_INPUT_BUFFER_PADDING_SIZE as usize).cast::<u8>();
      assert!(!data.is_null(), "allocated");
      core::ptr::copy_nonoverlapping(config.as_ptr(), data, config.len());
      (*par).extradata = data;
      (*par).extradata_size = i32::try_from(config.len()).expect("small");
    }
  }
  *table[0].side_data_mut() =
    CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  table
}

/// **L71 — an unmarked packet MP4 writes as a key frame is taken and
/// reported, by movenc's own test, the stream's profile** (table G; the
/// Fable delta gate's C1; Codex R7 1): MP4 writes no sync-sample table for
/// an audio track but TrueHD's, MPEG-H 3D Audio's and USAC AAC's
/// (`movenc.c` 3412–3418), USAC judged by the stream's profile, not its
/// configuration, so an unmarked AAC packet reads back a key frame, as it
/// would marked: taken, reported. An AAC track whose stream carries USAC's
/// profile over an AAC LC configuration gets the table where its flags
/// mix: its unmarked packet reads back unmarked, nothing reported; one
/// whose configuration is USAC's under AAC LC's profile gets none, and is
/// reported. Matroska keeps the flag. A video track none of whose packets is marked
/// gets no table, every sample a key frame by the file, reported at
/// `finish`; one with a key frame gets its table.
///
/// PLANT: USAC judged by the configuration's object type, as before Codex
/// R7: the USAC-profiled track's unmarked packet reported, and the
/// USAC-configured one's not.
#[test]
fn l71_mp4_marks_by_its_sync_table_as_movenc_decides_it() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, audio) = first_track(&source, TrackKind::Audio, 2);
  let unmarked = |at: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(0),
      audio_of(&audio[1])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_flags(PacketFlags::empty()),
    )
  };
  /// `AV_PROFILE_AAC_LOW` and `AV_PROFILE_AAC_USAC` (`defs.h` 67, 76).
  const LOW: i32 = 1;
  const USAC: i32 = 41;
  // An AudioSpecificConfig of object type 42, USAC's: 31, then 10 in six
  // bits; 48 kHz, stereo (`mpeg4audio.c` 77–83).
  const USAC_CONFIG: [u8; 3] = [0xF9, 0x46, 0x40];
  for (name, profile, config, reported) in [
    ("l71.mp4", LOW, None, 1),
    ("l71-usac.mp4", USAC, None, 0),
    ("l71-usac-config.mp4", LOW, Some(&USAC_CONFIG[..]), 1),
  ] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(
      &target,
      ContainerName::MP4,
      audio_with(&source, profile, config),
    );
    muxer
      .write_audio(audio_at(&audio_of(&audio[0]), 0))
      .map_err(|error| error.map_packet(drop))
      .expect("a key frame");
    muxer
      .write_audio(unmarked(21))
      .map_err(|error| error.map_packet(drop))
      .expect("taken: the file is the same as for it marked");
    assert_eq!(marked_of(muxer.report()), reported, "{name}");
    muxer.finish().expect("finished");
    let written = std::fs::read(&target).expect("the file");
    assert_eq!(
      written.windows(4).any(|box_type| box_type == b"stss"),
      reported == 0,
      "{name}: the sync-sample table, by the profile"
    );
    if config.is_none() {
      let keys: Vec<_> = packets(&target)[0].iter().map(|seen| seen.key).collect();
      assert_eq!(keys, vec![true, reported == 1], "{name}: read back");
    }
  }

  let target = output(&corpus, "l71.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    table_of(&source, TrackKind::Audio),
  );
  muxer
    .write_audio(audio_at(&audio_of(&audio[0]), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a key frame");
  muxer
    .write_audio(unmarked(21))
    .map_err(|error| error.map_packet(drop))
    .expect("Matroska keeps the flag");
  assert_eq!(marked_of(muxer.report()), 0, "nothing marked");
  muxer.finish().expect("finished");
  let keys: Vec<_> = packets(&target)[0].iter().map(|seen| seen.key).collect();
  assert_eq!(keys, vec![true, false], "read back as offered");

  let (_, frames) = first_track(&source, TrackKind::Video, 2);
  for (name, first_key, reported) in [("l71-none.mp4", false, 1), ("l71-mixed.mp4", true, 0)] {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(
      &target,
      ContainerName::MP4,
      table_of(&source, TrackKind::Video),
    );
    for (index, frame) in frames.iter().enumerate() {
      let at = 40 * index as i64;
      let flags = if index == 0 && first_key {
        PacketFlags::KEY
      } else {
        PacketFlags::empty()
      };
      muxer
        .write_video(VideoTrackPacket::new(
          TrackIndex::new(0),
          video_of(frame)
            .with_pts(Some(ms(at)))
            .with_dts(Some(ms(at)))
            .with_flags(flags),
        ))
        .map_err(|error| error.map_packet(drop))
        .expect("video");
    }
    let (_, report) = muxer.finish_into_sink().expect("finished");
    assert_eq!(marked_of(&report), reported, "{name}");
    // The sync-sample table: none, where no sample is a key frame — every
    // sample one by the file, though FFmpeg's reader parses H.264's own
    // from the bitstream (`mov.c` 3159–3160).
    let written = std::fs::read(&target).expect("the file");
    assert_eq!(
      written.windows(4).any(|box_type| box_type == b"stss"),
      first_key,
      "{name}: the sync-sample table"
    );
  }
}

/// **L72 — a configuration's packet, of no payload and carrying new
/// extradata, is taken where the container takes the configuration, and
/// refused as empty where it drops it** (Codex R7 2; tables C and C″): MP4
/// rewrites an MPEG-4 ALS, AAC, AV1 or FLAC track's current sample
/// description with it and writes no sample (`movenc.c` 7412–7441);
/// Matroska an AAC or FLAC track's CodecPrivate, and writes no block
/// (`matroskaenc.c` 3065–3097, 3266–3268). Into MP4, FLAC's 34-byte
/// STREAMINFO is taken, reported possibly dropped — a later one would
/// replace it — and read back as the track's configuration; one of another
/// length is refused (`dfLa`, 857–876). No sample is counted of it, so a
/// packet more than `i32::MAX` ticks after the last sample is still
/// refused, the configuration's packet just before it notwithstanding
/// (`check_pkt` counts from the last sample written). MP4's H.264 takes no
/// such packet: refused, as the empty packet MP4 drops. Into Matroska,
/// AAC's configuration is taken where the header reserved the output
/// sampling frequency its update rewrites — an HE-AAC track's, whose
/// configuration states an extension sample rate — and refused on an AAC
/// LC track's, whose update would run over the track entry
/// (`matroskaenc.c` 2129–2135, 3076–3081); AC-3's, which Matroska
/// ignores, refused as empty.
///
/// PLANT: the road closed refuses the FLAC configuration's packet as
/// empty; the road counting a sample takes the packet after it; the
/// output sampling frequency held reserved takes AAC LC's.
#[test]
fn l72_a_configurations_packet_is_taken_where_the_container_takes_it() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let configuration = |packet: &Audio, track: usize, at: i64, new: &[u8]| {
    let mut empty = audio_holding(packet, &[])
      .with_pts(Some(ms(at)))
      .with_dts(Some(ms(at)));
    empty
      .extra_mut()
      .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, new)]);
    AudioTrackPacket::new(TrackIndex::new(track), empty)
  };
  let new_extradata = |report: &mediaencode_ffmpeg::MuxReport| {
    lines(report, |line| {
      matches!(line, Uncarried::SideData { kind, .. }
        if *kind == T::AV_PKT_DATA_NEW_EXTRADATA as i32)
    })
  };

  let flac = audio_file(&corpus, "l72.flac", "flac");
  let (table, frames) = first_track(&flac, TrackKind::Audio, 1);
  let mut streaminfo = table[0].side_data().extradata().to_vec();
  assert_eq!(streaminfo.len(), 34, "the premise: a STREAMINFO");
  *streaminfo.last_mut().expect("bytes") ^= 0xFF;
  let target = output(&corpus, "l72.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let frame = audio_of(&frames[0]);
  muxer
    .write_audio(audio_at(&frame, 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  let short = configuration(&frame, 0, 10, &streaminfo[..33]);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(short.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::FlacStreamInfo),
    "dfLa's 34 bytes"
  );
  untouched!(short, back);
  // 2^31 ticks of 48 kHz are 44 739 242.7 ms: the configuration's packet
  // lies past them, the frame after it too.
  muxer
    .write_audio(configuration(&frame, 0, 44_739_300, &streaminfo))
    .map_err(|error| error.map_packet(drop))
    .expect("the track's configuration, of no sample");
  assert_eq!(
    new_extradata(muxer.report()),
    vec![Uncarried::SideData {
      track: TrackIndex::new(0),
      kind: T::AV_PKT_DATA_NEW_EXTRADATA as i32,
      name: Some("New Extradata"),
      fate: SideDataFate::PossiblyDropped,
    }]
  );
  let late = audio_at(&frame, 44_739_301);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(late.clone())));
  assert!(
    matches!(refusal, FfmpegMuxRefusal::DtsGap { .. }),
    "counted from the last sample, not the configuration's packet: {refusal:?}"
  );
  untouched!(late, back);
  muxer.finish().expect("finished");
  let (written, _) = first_track(&target, TrackKind::Audio, 0);
  assert_eq!(
    written[0].side_data().extradata(),
    &streaminfo[..],
    "the configuration read back"
  );
  assert_eq!(packet_count(&target), 1, "no sample of it");

  let source = corpus.multi_track_mkv();
  let (_, video) = first_track(&source, TrackKind::Video, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l72-h264.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Video),
  );
  muxer
    .write_video(video_at(&video_of(&video[0]), Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  let mut empty = video_holding(&video_of(&video[0]), &[])
    .with_pts(Some(ms(40)))
    .with_dts(Some(ms(40)));
  empty
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &[1, 2, 3, 4])]);
  let empty = VideoTrackPacket::new(TrackIndex::new(0), empty);
  let (refusal, back) = by_container(refusing!(muxer.write_video(empty.clone())));
  assert_eq!(refusal, payload(PayloadRule::Empty), "MP4's H.264 drops it");
  untouched!(empty, back);
  muxer.finish().expect("finished");

  let (table, audio) = first_track(&source, TrackKind::Audio, 1);
  let stated = table[0].side_data().extradata().to_vec();
  assert_eq!(
    &stated[..2],
    &[0x11, 0x90],
    "the premise: AAC LC at 48 kHz, stereo"
  );
  let frame = audio_of(&audio[0]);
  // HE-AAC's explicit SBR — 24 kHz, its extension 48 kHz, stereo — whose
  // extension sample rate Matroska's header writes as the output sampling
  // frequency, reserving the bytes every update rewrites (`matroskaenc.c`
  // 2129–2135, 3076–3081); the same, mono — its channel configuration,
  // bits 9 to 12, 1 — of its length, within the space reserved.
  const HE: i32 = 4;
  let he = [0x2B, 0x11, 0x88, 0x00];
  let mono = [0x2B, 0x09, 0x88, 0x00];
  let target = output(&corpus, "l72.mkv");
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    audio_with(&source, HE, Some(&he)),
  );
  muxer
    .write_audio(audio_at(&frame, 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  muxer
    .write_audio(configuration(&frame, 0, 21, &mono))
    .map_err(|error| error.map_packet(drop))
    .expect("the track's CodecPrivate, of no block");
  assert_eq!(
    new_extradata(muxer.report()).len(),
    1,
    "possibly dropped, as Matroska's AAC's"
  );
  muxer.finish().expect("finished");
  let (written, _) = first_track(&target, TrackKind::Audio, 0);
  assert_eq!(written[0].side_data().extradata(), &mono[..], "read back");
  assert_eq!(packet_count(&target), 1, "no block of it");
  // AAC LC's stated configuration, libavcodec's encoder's, states no
  // extension sample rate, and its header reserved no output sampling
  // frequency: the update would run over the track entry. Refused, by
  // name, untouched.
  let mut lc_mono = stated.clone();
  lc_mono[1] = 0x88;
  let mut muxer = muxer_into(
    &output(&corpus, "l72-lc.mkv"),
    ContainerName::MATROSKA,
    table,
  );
  muxer
    .write_audio(audio_at(&frame, 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  let unreserved = configuration(&frame, 0, 21, &lc_mono);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(unreserved.clone())));
  assert_eq!(refusal, payload(PayloadRule::NewExtradata), "AAC LC's");
  untouched!(unreserved, back);
  muxer.finish().expect("finished");

  let ac3 = audio_file(&corpus, "ac3.mkv", "ac3");
  let (table, frames) = first_track(&ac3, TrackKind::Audio, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l72-ac3.mkv"),
    ContainerName::MATROSKA,
    table,
  );
  let frame = audio_of(&frames[0]);
  muxer
    .write_audio(audio_at(&frame, 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  let ignored = configuration(&frame, 0, 32, &[1, 2, 3]);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(ignored.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::Empty),
    "Matroska ignores AC-3's"
  );
  untouched!(ignored, back);
  muxer.finish().expect("finished");
}

// ---------------------------------------------------------------------------
//  H: the muxers this release audited.
// ---------------------------------------------------------------------------

/// The muxers this release writes, by the names libavformat resolves
/// (table H of the census): the modern formats the owner keeps (R21).
const AUDITED: [&str; 19] = [
  "mov", "mp4", "ipod", "avif", "matroska", "webm", "mpegts", "flv", "ivf", "wav", "w64", "adts",
  "ac3", "eac3", "dts", "flac", "h264", "hevc", "obu",
];

/// The muxers this release audited and withholds, each by its reason
/// (R21, the owner's ruling on letter 1; MP2, the owner's ruling of R22).
const WITHHELD: [(&str, Withheld); 6] = [
  ("ogg", Withheld::OggPageBuffering),
  ("oga", Withheld::OggPageBuffering),
  ("ogv", Withheld::OggPageBuffering),
  ("opus", Withheld::OggPageBuffering),
  ("mp3", Withheld::Mp3XingFrame),
  ("mp2", Withheld::Mp2AwaitsMpegoat),
];

/// **L73 — a muxer opens only where this release audited it** (table H of
/// the census; the owner's ruling, R8): each muxer the linked libavformat
/// registers, opened by its own name, is refused at open by that name
/// where this release does not write it
/// ([`MuxOpenError::ContainerNotSupported`]) — before any stream is added,
/// nothing written — or, where it writes no byte
/// stream, as before ([`MuxOpenError::NoByteStream`]); each one it audited
/// and withholds, by that name and the reason
/// ([`MuxOpenError::ContainerWithheld`]); each audited one it writes
/// passes the check, to the table's own refusal (a track whose ticket is
/// another codec's, [`MuxOpenError::TicketMismatch`]), nothing written
/// either.
///
/// PLANT: the check skipped: `srt` reaches the table's refusal; the
/// withholding skipped: `ogg` refused as not supported; MP3's reason
/// another's, `mp3` refused for Ogg's; MP2 not withheld, `mp2` refused as
/// not supported.
#[test]
fn l73_a_muxer_opens_only_where_this_release_audited_it() {
  use ffmpeg_next::ffi::{AVFMT_NOFILE, av_muxer_iterate};
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let demuxer = FfmpegOwnedDemuxer::open(&source).expect("open");
  let row = demuxer
    .tracks()
    .iter()
    .find(|row| row.kind() == TrackKind::Video)
    .expect("a video track");
  let pixel_format = match row.params() {
    TrackParams::Video(params) => params.pixel_format().clone(),
    other => panic!("expected video parameters, got {other:?}"),
  };
  // HEVC parameters over the H.264 stream's ticket.
  let mismatched = || {
    TrackDescription::new(
      millis(),
      TrackParams::Video(mediaencode::mediaspine::demuxer::VideoTrackParams::new(
        CodecId::HEVC,
        64,
        64,
        pixel_format.clone(),
        None,
      )),
      ticket(row),
    )
    .expect("a description")
  };
  let target = output(&corpus, "l73.out");
  let (mut registered, mut admitted, mut withheld, mut refused) =
    (0, Vec::new(), Vec::new(), Vec::new());
  let mut opaque = core::ptr::null_mut();
  loop {
    // SAFETY: `opaque` is the iteration state `av_muxer_iterate` keeps,
    // null at the start; each answer is a static muxer, or null past the
    // last, its `name` a static NUL-terminated string and `flags` a plain
    // integer.
    let (name, flags) = unsafe {
      let muxer = av_muxer_iterate(&mut opaque);
      if muxer.is_null() {
        break;
      }
      (
        std::ffi::CStr::from_ptr((*muxer).name)
          .to_str()
          .expect("a UTF-8 name"),
        (*muxer).flags,
      )
    };
    registered += 1;
    // `stream_segment,ssegment`: a name list, matched by each name.
    let first = name.split(',').next().expect("a name");
    let result = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new(first.to_owned()),
      vec![mismatched()],
      &[],
      PacketLimits::default(),
    )
    .map(drop);
    assert_eq!(
      std::fs::metadata(&target).expect("the file").len(),
      0,
      "{name}: nothing written"
    );
    if flags & AVFMT_NOFILE as i32 != 0 {
      assert!(
        matches!(result, Err(MuxOpenError::NoByteStream { .. })),
        "{name}: {result:?}"
      );
    } else if AUDITED.contains(&first) {
      assert!(
        matches!(result, Err(MuxOpenError::TicketMismatch { track }) if track.get() == 0),
        "{name}: past the check, {result:?}"
      );
      admitted.push(first);
    } else if let Some(&(_, reason)) = WITHHELD.iter().find(|(held, _)| *held == first) {
      assert!(
        matches!(&result, Err(MuxOpenError::ContainerWithheld { name: held, reason: of })
          if held.as_str() == name && *of == reason),
        "{name}: {result:?}"
      );
      withheld.push(first);
    } else {
      assert!(
        matches!(&result, Err(MuxOpenError::ContainerNotSupported { name: refused })
          if refused.as_str() == name),
        "{name}: {result:?}"
      );
      refused.push(first);
    }
  }
  // FFmpeg 9.0.1 registers 185; a build leaves out those whose libraries
  // it lacks, Chromaprint's among them.
  assert!(
    registered > 100,
    "the linked libavformat's muxers: {registered}"
  );
  admitted.sort_unstable();
  admitted.dedup();
  assert_eq!(
    admitted.len(),
    AUDITED.len(),
    "every audited name, each one muxer's"
  );
  withheld.sort_unstable();
  withheld.dedup();
  assert_eq!(withheld.len(), WITHHELD.len(), "every withheld name");
  assert!(refused.contains(&"srt") && refused.contains(&"image2pipe"));
  // The formats this release wrote before R21, refused as any other.
  for dropped in ["avi", "asf", "nut", "mxf", "mpeg", "ismv", "3gp", "f4v"] {
    assert!(refused.contains(&dropped), "{dropped}");
  }
}

/// Every packet of `path`'s first track of `kind`, and its one-track table.
fn whole_track(path: &Path, kind: TrackKind) -> Track {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  let (index, description) = demuxer
    .tracks()
    .iter()
    .enumerate()
    .find(|(_, row)| row.kind() == kind)
    .map(|(index, row)| {
      (
        index,
        TrackDescription::from_track_info(&**row, None, ticket(row)).expect("a description"),
      )
    })
    .expect("a track of the kind");
  let mut packets = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    if packet.track().get() == index {
      packets.push(packet);
    }
  }
  (vec![description], packets)
}

/// Writes `packets`, as read, into `container` at `target` over `table` —
/// its one track the packets' — and answers the report.
fn written_through(
  target: &Path,
  container: ContainerName,
  (table, packets): Track,
) -> mediaencode_ffmpeg::MuxReport {
  let mut muxer = muxer_into(target, container, table);
  for packet in &packets {
    let track = TrackIndex::new(0);
    match packet {
      DemuxedPacket::Video(p) => muxer
        .write_video(VideoTrackPacket::new(track, p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      DemuxedPacket::Audio(p) => muxer
        .write_audio(AudioTrackPacket::new(track, p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      other => panic!("expected a video or an audio packet, got {other:?}"),
    }
    .unwrap_or_else(|error| panic!("{}: a packet as read: {error:?}", target.display()));
  }
  muxer.finish_into_sink().expect("finished").1
}

/// The bytes of `packets`, joined.
fn joined_bytes(packets: &[DemuxedPacket<Ffmpeg, FfmpegBytes>]) -> Vec<u8> {
  packets
    .iter()
    .flat_map(|packet| match packet {
      DemuxedPacket::Video(p) => p.packet().data().as_ref().to_vec(),
      DemuxedPacket::Audio(p) => p.packet().data().as_ref().to_vec(),
      other => panic!("expected a video or an audio packet, got {other:?}"),
    })
    .collect()
}

/// The lines of `report` table H's field rows and table B's filters make.
fn field_rows(report: &mediaencode_ffmpeg::MuxReport) -> Vec<Uncarried> {
  lines(report, |line| {
    matches!(
      line,
      Uncarried::Rewritten { .. } | Uncarried::Filtered { .. }
    )
  })
}

/// **L74 — one well-formed stream round-trips through each raw stream's
/// muxer, IVF, WAV and Wave64, and the report says what each writes of it**
/// (table H of the census): raw AC-3, E-AC-3, DTS and FLAC read back as
/// the bytes written; ADTS reads back each raw AAC frame behind its header, and an
/// ADTS stream as it was; H.264 and HEVC from Matroska and AV1 as as many
/// packets as written, the first two converted to Annex B by the filter
/// their first packet inserts, which writes the configuration; IVF's VP8
/// and WAV's and Wave64's PCM as written. None of them writes a time — but
/// IVF the presentation time, keeping no duration — nor a key flag, which
/// the report says for the codecs that do not count every frame a key
/// frame. A raw stream writes no configuration but what its packets carry,
/// which AV1's first packet here does.
#[test]
fn l74_each_raw_stream_round_trips_through_its_muxer() {
  let Some(corpus) = Corpus::new() else { return };
  let track = TrackIndex::new(0);
  let rewritten = |rewrites: &[Rewrite]| {
    rewrites
      .iter()
      .map(|&rewrite| Uncarried::Rewritten { track, rewrite })
      .collect::<Vec<_>>()
  };
  let timeline = rewritten(&[Rewrite::Timeline]);
  let untimed = rewritten(&[Rewrite::Timeline, Rewrite::SyncFromBitstream]);
  let sine = |name: &str, codec: &str, extra: &[&str]| {
    let mut args = vec![
      "-f",
      "lavfi",
      "-i",
      "sine=frequency=440:sample_rate=48000:duration=0.5",
      "-ac",
      "2",
      "-c:a",
      codec,
    ];
    args.extend_from_slice(extra);
    generated(&corpus, name, &args)
  };
  let picture = |name: &str, codec: &str| {
    generated(
      &corpus,
      name,
      &[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=64x64:rate=25:duration=0.2",
        "-c:v",
        codec,
      ],
    )
  };
  // The streams whose bytes read back as written.
  for (container, source, kind, expected) in [
    (
      "ac3",
      sine("ac3.mkv", "ac3", &[]),
      TrackKind::Audio,
      timeline.clone(),
    ),
    (
      "eac3",
      sine("eac3.mkv", "eac3", &[]),
      TrackKind::Audio,
      timeline.clone(),
    ),
    (
      "dts",
      sine("dts.mkv", "dca", &["-strict", "-2"]),
      TrackKind::Audio,
      timeline.clone(),
    ),
    (
      "flac",
      sine("flac.flac", "flac", &[]),
      TrackKind::Audio,
      timeline.clone(),
    ),
    ("wav", pcm_mkv(&corpus), TrackKind::Audio, timeline.clone()),
    ("w64", pcm_mkv(&corpus), TrackKind::Audio, timeline.clone()),
    (
      "adts",
      corpus.transport_stream(),
      TrackKind::Audio,
      untimed.clone(),
    ),
    (
      "ivf",
      picture("vp8.webm", "libvpx"),
      TrackKind::Video,
      rewritten(&[
        Rewrite::Durations,
        Rewrite::SyncFromBitstream,
        Rewrite::DecodeTimes,
      ]),
    ),
  ] {
    let target = output(&corpus, &format!("l74.{container}"));
    let offered = whole_track(&source, kind);
    let bytes = joined_bytes(&offered.1);
    let report = written_through(&target, ContainerName::new(container), offered);
    assert_eq!(field_rows(&report), expected, "{container}");
    if let Err(error) = FfmpegOwnedDemuxer::open(&target) {
      panic!("{container}: read back: {error:?}");
    }
    let back = packets(&target);
    assert_eq!(back.len(), 1, "{container}: one track");
    let read: Vec<u8> = back[0].iter().flat_map(|seen| seen.bytes.clone()).collect();
    assert!(
      read == bytes,
      "{container}: the bytes written, {} of {}",
      read.len(),
      bytes.len()
    );
  }
  // AAC with a configuration: each frame behind its header, of no CRC.
  let (table, frames) = whole_track(&corpus.multi_track_mkv(), TrackKind::Audio);
  let raw: Vec<Vec<u8>> = frames
    .iter()
    .map(|packet| audio_of(packet).data().as_ref().to_vec())
    .collect();
  let target = output(&corpus, "l74-configured.adts");
  let report = written_through(&target, ContainerName::new("adts"), (table, frames));
  assert_eq!(
    field_rows(&report),
    [rewritten(&[Rewrite::AdtsHeaders]), untimed.clone()].concat(),
    "libavcodec's configuration, its sync extension among it"
  );
  let back = &packets(&target)[0];
  assert_eq!(back.len(), raw.len(), "a frame a packet");
  for (seen, raw) in back.iter().zip(&raw) {
    assert_eq!(
      &seen.bytes[7..],
      &raw[..],
      "the raw frame behind its header"
    );
  }
  // The streams a filter converts.
  for (container, source, filter) in [
    (
      "h264",
      corpus.multi_track_mkv(),
      Some(AutomaticFilter::H264Mp4ToAnnexB),
    ),
    (
      "hevc",
      // No B-frames: Matroska's reader gives no decode time to a frame
      // that reorders.
      generated(
        &corpus,
        "hevc.mkv",
        &[
          "-f",
          "lavfi",
          "-i",
          "testsrc2=size=64x64:rate=25:duration=0.2",
          "-c:v",
          "libx265",
          "-x265-params",
          "bframes=0:log-level=none",
        ],
      ),
      Some(AutomaticFilter::HevcMp4ToAnnexB),
    ),
    ("obu", av1_mkv(&corpus), Some(AutomaticFilter::Av1Metadata)),
  ] {
    let target = output(&corpus, &format!("l74.{container}"));
    let offered = whole_track(&source, TrackKind::Video);
    let count = offered.1.len();
    let report = written_through(&target, ContainerName::new(container), offered);
    let mut expected = filter
      .map(|filter| vec![Uncarried::Filtered { track, filter }])
      .unwrap_or_default();
    expected.extend(untimed.clone());
    let mut seen = field_rows(&report);
    seen.sort_by_key(|line| format!("{line:?}"));
    expected.sort_by_key(|line| format!("{line:?}"));
    assert_eq!(seen, expected, "{container}");
    assert_eq!(
      packets(&target)[0].len(),
      count,
      "{container}: a packet a packet"
    );
  }
}

/// The track `packet` is on, as an audio packet on track 0.
fn audio_on_zero(packet: Audio) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  AudioTrackPacket::new(TrackIndex::new(0), packet)
}

/// **L75 — the ADTS muxer's refusals: what it cannot write in its headers,
/// a header it would write twice, a frame its 13-bit length cannot count,
/// and a frame without a header on a track with no configuration** (table
/// H of the census; `adtsenc.c` 52–190): a stated configuration of USAC,
/// an object type ADTS has no profile for, refused at open
/// ([`MuxOpenError::ConfigurationInvalid`]); on a configured track, an
/// ADTS frame ([`PayloadRule::AdtsHeader`]) and a raw frame of 8185 bytes,
/// 8192 with its header ([`PayloadRule::AdtsFrameLength`]) — one of 8184
/// taken; on a track with no configuration, a raw frame
/// ([`PayloadRule::AdtsFrame`]), and new extradata the writer refuses
/// ([`PayloadRule::NewExtradata`]) — one it takes configures the track,
/// each raw frame read back behind its header from then on; an empty
/// packet, which the writer drops ([`PayloadRule::Empty`]). Each refused
/// by name, untouched.
///
/// PLANT: each check removed takes its packet.
#[test]
fn l75_the_adts_muxer_refuses_what_its_headers_cannot_carry() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let adts = || ContainerName::new("adts");
  // USAC — object type 42, behind the escape — at 48 kHz, stereo.
  let usac = [0xF9, 0x46, 0x40];
  let refused = FfmpegOwnedMuxer::open(
    File::create(output(&corpus, "l75-usac.adts")).expect("create"),
    adts(),
    audio_with(&source, 41, Some(&usac)),
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::ConfigurationInvalid { codec, .. }) if codec == CodecId::AAC),
    "{:?}",
    refused.map(drop)
  );

  let (table, frames) = first_track(&source, TrackKind::Audio, 2);
  let raw = audio_of(&frames[0]);
  let mut muxer = muxer_into(&output(&corpus, "l75.adts"), adts(), table);
  let framed = audio_on_zero(audio_holding(&raw, &adts_frame_of(raw.data().as_ref(), 2)));
  let long = audio_on_zero(audio_holding(&raw, &vec![0x21; 8185]));
  let empty = audio_on_zero(audio_holding(&raw, &[]));
  for (offered, rule) in [
    (framed, PayloadRule::AdtsHeader),
    (long, PayloadRule::AdtsFrameLength),
    (empty, PayloadRule::Empty),
  ] {
    let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
    assert_eq!(refusal, payload(rule), "{rule:?}");
    untouched!(offered, back);
  }
  muxer
    .write_audio(audio_on_zero(audio_holding(&raw, &vec![0x21; 8184])))
    .map_err(|error| error.map_packet(drop))
    .expect("8191 bytes with its header");
  muxer.finish().expect("finished");

  let ts = corpus.transport_stream();
  let (table, frames) = first_track(&ts, TrackKind::Audio, 3);
  let first = audio_of(&frames[0]);
  let bytes = first.data().as_ref();
  // The frame's raw payload: past its seven bytes of header, and two of
  // CRC where it has one.
  let payload_of = |bytes: &[u8]| bytes[if bytes[1] & 1 == 1 { 7 } else { 9 }..].to_vec();
  let unframed = audio_on_zero(audio_holding(&first, &payload_of(bytes)));
  let target = output(&corpus, "l75-configures.adts");
  let mut muxer = muxer_into(&target, adts(), table);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(unframed.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::AdtsFrame),
    "no header to write it behind"
  );
  untouched!(unframed, back);
  let mut configuring = audio_holding(&first, &payload_of(bytes));
  configuring
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &usac)]);
  let configuring = audio_on_zero(configuring);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(configuring.clone())));
  assert_eq!(refusal, payload(PayloadRule::NewExtradata), "USAC's");
  untouched!(configuring, back);
  // AAC LC at 48 kHz, stereo: from here on, a header before each frame.
  for (index, frame) in frames.iter().enumerate() {
    let mut raw = audio_holding(
      &audio_of(frame),
      &payload_of(audio_of(frame).data().as_ref()),
    );
    if index == 0 {
      raw
        .extra_mut()
        .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x11, 0x90])]);
    }
    muxer
      .write_audio(audio_on_zero(raw))
      .map_err(|error| error.map_packet(drop))
      .expect("a raw frame, the track configured");
  }
  let after = audio_of(&frames[2])
    .dts()
    .expect("a decode time")
    .saturating_add_duration(core::time::Duration::from_millis(100));
  let framed = audio_on_zero(
    audio_of(&frames[0])
      .with_pts(Some(after))
      .with_dts(Some(after)),
  );
  let (refusal, back) = by_container(refusing!(muxer.write_audio(framed.clone())));
  assert_eq!(refusal, payload(PayloadRule::AdtsHeader), "configured now");
  untouched!(framed, back);
  muxer.finish().expect("finished");
  let back = &packets(&target)[0];
  assert_eq!(back.len(), 3);
  for (seen, frame) in back.iter().zip(&frames) {
    assert_eq!(
      &seen.bytes[7..],
      &payload_of(audio_of(frame).data().as_ref())[..]
    );
  }
}

/// **L76 — FLAC refuses at open what it would not write, and takes a
/// STREAMINFO of no payload** (table H): a video track, which it writes
/// only as one attached picture and this muxer makes none there
/// ([`MuxOpenError::CodecNotCarried`]); FLAC with no configuration
/// ([`MuxOpenError::ConfigurationMissing`]), and one opening with the
/// `fLaC` marker, whose first 34 bytes the header would write as the
/// STREAMINFO ([`MuxOpenError::ConfigurationInvalid`]). An empty FLAC
/// packet is refused ([`PayloadRule::Empty`]); one carrying a STREAMINFO
/// is taken, no frame written, and the trailer writes it into the header,
/// where it reads back.
///
/// PLANT: the open refusals removed open the track; the configuration's
/// road closed refuses the STREAMINFO's packet as empty.
#[test]
fn l76_flac_refuses_what_it_would_not_write() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let flac = audio_file(&corpus, "flac.flac", "flac");
  let open = |name: &str, container: &str, table| {
    FfmpegOwnedMuxer::open(
      File::create(output(&corpus, name)).expect("create"),
      ContainerName::new(container),
      table,
      &[],
      PacketLimits::default(),
    )
    .map(drop)
  };
  assert!(matches!(
    open("l76-video.flac", "flac", table_of(&source, TrackKind::Video)),
    Err(MuxOpenError::CodecNotCarried { codec, .. }) if codec == CodecId::H264
  ));
  let streaminfo = table_of(&flac, TrackKind::Audio)[0]
    .side_data()
    .extradata()
    .to_vec();
  assert_eq!(streaminfo.len(), 34, "the premise: a STREAMINFO");
  let marked = [&b"fLaC\x80\x00\x00\x22"[..], &streaminfo].concat();
  assert!(matches!(
    open("l76-none.flac", "flac", audio_with(&flac, -99, Some(&[]))),
    Err(MuxOpenError::ConfigurationMissing { .. })
  ));
  assert!(matches!(
    open(
      "l76-marked.flac",
      "flac",
      audio_with(&flac, -99, Some(&marked))
    ),
    Err(MuxOpenError::ConfigurationInvalid { .. })
  ));

  let (table, frames) = first_track(&flac, TrackKind::Audio, 1);
  let frame = audio_of(&frames[0]);
  let target = output(&corpus, "l76.flac");
  let mut muxer = muxer_into(&target, ContainerName::new("flac"), table);
  muxer
    .write_audio(audio_on_zero(frame.clone()))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  let empty = audio_on_zero(audio_holding(&frame, &[]));
  let (refusal, back) = by_container(refusing!(muxer.write_audio(empty.clone())));
  assert_eq!(refusal, payload(PayloadRule::Empty));
  untouched!(empty, back);
  let mut updated = streaminfo.clone();
  *updated.last_mut().expect("bytes") ^= 0xFF;
  let mut configuring = audio_holding(&frame, &[]);
  configuring
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &updated)]);
  muxer
    .write_audio(audio_on_zero(configuring))
    .map_err(|error| error.map_packet(drop))
    .expect("the STREAMINFO, of no frame");
  muxer.finish().expect("finished");
  let (written, _) = first_track(&target, TrackKind::Audio, 0);
  assert_eq!(
    written[0].side_data().extradata(),
    &updated[..],
    "the header's"
  );
  assert_eq!(packet_count(&target), 1, "no frame of it");
}

/// A one-track video table of `path`'s first video track, its stream
/// stated `width` × `height`.
fn video_sized(
  path: &Path,
  width: i32,
  height: i32,
) -> Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> {
  let mut table = table_of(path, TrackKind::Video);
  let index = table[0].side_data().stream_index();
  let mut parameters = table[0].side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
  // writes; `width` and `height` are plain integer fields.
  unsafe {
    let par = parameters.as_mut_ptr();
    (*par).width = width;
    (*par).height = height;
  }
  *table[0].side_data_mut() =
    CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  table
}

/// **L77 — IVF refuses a dimension past its 16-bit field, and reports the
/// decode times and the side data it does not write** (table H;
/// `ivfenc.c` 54–88): a width of 65536 refused at open
/// ([`MuxOpenError::Dimensions`]), nothing written; the decode times it
/// writes none of reported at the first packet, whatever its two times
/// ([`Rewrite::DecodeTimes`]), and once; a packet decoded before it is
/// presented read back at its presentation time; side data reported
/// dropped, by name.
///
/// PLANT: the dimension unjudged opens the track.
#[test]
fn l77_ivf_refuses_a_dimension_past_its_field() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let vp8 = generated(
    &corpus,
    "vp8.webm",
    &[
      "-f",
      "lavfi",
      "-i",
      "testsrc2=size=64x64:rate=25:duration=0.2",
      "-c:v",
      "libvpx",
    ],
  );
  let target = output(&corpus, "l77-wide.ivf");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::new("ivf"),
    video_sized(&vp8, 65536, 64),
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::Dimensions { track }) if track.get() == 0),
    "{:?}",
    refused.map(drop)
  );
  assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);

  let (table, frames) = first_track(&vp8, TrackKind::Video, 2);
  let target = output(&corpus, "l77.ivf");
  let mut muxer = muxer_into(&target, ContainerName::new("ivf"), table);
  let track = TrackIndex::new(0);
  muxer
    .write_video(video_at(&video_of(&frames[0]), Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("the first frame");
  assert_eq!(
    lines(muxer.report(), |line| matches!(
      line,
      Uncarried::Rewritten {
        rewrite: Rewrite::DecodeTimes,
        ..
      }
    )),
    vec![Uncarried::Rewritten {
      track,
      rewrite: Rewrite::DecodeTimes,
    }],
    "times that agree: the decode times all the same"
  );
  let mut late = video_of(&frames[1])
    .with_pts(Some(ms(80)))
    .with_dts(Some(ms(40)));
  late
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_A53_CC, &[1, 2, 3])]);
  muxer
    .write_video(VideoTrackPacket::new(track, late))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame decoded before it is presented");
  assert_eq!(
    lines(muxer.report(), |line| matches!(
      line,
      Uncarried::Rewritten {
        rewrite: Rewrite::DecodeTimes,
        ..
      } | Uncarried::SideData { .. }
    )),
    vec![
      Uncarried::Rewritten {
        track,
        rewrite: Rewrite::DecodeTimes,
      },
      Uncarried::SideData {
        track,
        kind: T::AV_PKT_DATA_A53_CC as i32,
        name: Some("A53 Closed Captions"),
        fate: SideDataFate::Dropped,
      },
    ]
  );
  muxer.finish().expect("finished");
  let back = &packets(&target)[0];
  assert_eq!(back[1].pts, Some(ms(80)), "presented as offered");
  assert_ne!(back[1].dts, Some(ms(40)), "but not decoded as offered");
}

/// **L78 — WAV refuses the packet that would take its file past what its
/// RIFF header counts, and Wave64 takes it** (table H; `wavenc.c`
/// 418–495): with the 4 GiB lowered to 10 000 bytes, PCM packets are taken
/// until the one after which the file, less eight, would pass it
/// ([`PayloadRule::FileSize`]), refused by name, untouched; Wave64, whose
/// sizes are 64-bit, takes them all.
///
/// PLANT: the size unjudged takes the packet.
#[test]
fn l78_wav_refuses_a_file_past_its_32_bit_size() {
  let Some(corpus) = Corpus::new() else { return };
  let pcm = pcm_mkv(&corpus);
  let (table, frames) = whole_track(&pcm, TrackKind::Audio);
  const BOUND: u64 = 10_000;
  let options = MuxOptions::new().with_lowered_file_bound(BOUND);
  let target = output(&corpus, "l78.wav");
  let mut muxer = muxer_with(&target, ContainerName::new("wav"), table, options);
  let mut taken = 0;
  let refused = frames.iter().find_map(|frame| {
    let offered = audio_on_zero(audio_of(frame));
    match refusing!(muxer.write_audio(offered.clone())) {
      Ok(()) => {
        taken += 1;
        None
      }
      Err(error) => Some((offered, error)),
    }
  });
  let (offered, error) = refused.expect("a packet past the bound");
  let (refusal, back) = by_container(Err::<(), _>(error));
  assert_eq!(refusal, payload(PayloadRule::FileSize));
  untouched!(offered, back);
  assert!(taken > 0, "the packets within it taken");
  muxer.finish().expect("finished");
  assert!(std::fs::metadata(&target).expect("the file").len() - 8 <= BOUND);

  let (table, frames) = whole_track(&pcm, TrackKind::Audio);
  let options = MuxOptions::new().with_lowered_file_bound(BOUND);
  let mut muxer = muxer_with(
    &output(&corpus, "l78.w64"),
    ContainerName::new("w64"),
    table,
    options,
  );
  for frame in &frames {
    muxer
      .write_audio(audio_on_zero(audio_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .expect("Wave64 counts in 64 bits");
  }
  muxer.finish().expect("finished");
}

/// **L79 — a raw stream refuses what it would write unreadable, and an
/// empty packet** (table H; `rawenc.c` 31–35, 386–443): H.264 into raw
/// H.264 with the filters off, length-prefixed, refused
/// ([`PayloadRule::StartCode`]) — the filter on converts it; its first
/// packet behind start codes, its parameter sets in the track's
/// configuration alone, refused ([`PayloadRule::InBandConfiguration`]);
/// an empty AC-3 packet, which the muxer writes as nothing
/// ([`PayloadRule::Empty`]). Each by name, untouched.
///
/// PLANT: each check removed takes its packet.
#[test]
fn l79_a_raw_stream_refuses_what_it_would_write_unreadable() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (table, video) = first_track(&source, TrackKind::Video, 1);
  let mut muxer = muxer_with(
    &output(&corpus, "l79.h264"),
    ContainerName::new("h264"),
    table,
    filters(false),
  );
  let offered = video_at(&video_of(&video[0]), Some(0), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::StartCode), "length-prefixed");
  untouched!(offered, back);
  muxer.finish().expect("finished");

  // The same packet's units behind start codes: no sequence parameter set
  // among them, the track's configuration out of band.
  let (table, video) = first_track(&source, TrackKind::Video, 1);
  assert!(
    !table[0].side_data().extradata().is_empty(),
    "the premise: the configuration out of band"
  );
  let first = video_of(&video[0]);
  let mut units = Vec::new();
  let mut rest = first.data().as_ref();
  while let Some((length, after)) = rest.split_first_chunk::<4>() {
    let (unit, next) = after.split_at(u32::from_be_bytes(*length) as usize);
    units.push(unit);
    rest = next;
  }
  assert!(
    !units.is_empty() && units.iter().all(|unit| unit[0] & 0x1F != 7),
    "the premise: no sequence parameter set in band"
  );
  let mut muxer = muxer_with(
    &output(&corpus, "l79-in-band.h264"),
    ContainerName::new("h264"),
    table,
    filters(false),
  );
  let offered = video_at(&video_holding(&first, &start_coded(&units)), Some(0), 0);
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::InBandConfiguration));
  untouched!(offered, back);
  muxer.finish().expect("finished");

  let ac3 = audio_file(&corpus, "ac3.mkv", "ac3");
  let (table, audio) = first_track(&ac3, TrackKind::Audio, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l79.ac3"),
    ContainerName::new("ac3"),
    table,
  );
  let empty = audio_on_zero(audio_holding(&audio_of(&audio[0]), &[]));
  let (refusal, back) = by_container(refusing!(muxer.write_audio(empty.clone())));
  assert_eq!(refusal, payload(PayloadRule::Empty));
  untouched!(empty, back);
  muxer.finish().expect("finished");
}

/// **L80 — the simple muxers write no chapter, each reported** (table H;
/// table E's chapter rows): WAV's and the raw streams' none, each chapter
/// reported ([`Uncarried::Chapter`]).
///
/// PLANT: the chapters a container does not write unreported.
#[test]
fn l80_the_simple_muxers_write_no_chapter() {
  let Some(corpus) = Corpus::new() else { return };
  let chapters = [
    chapter_of(0, 0, 200, Some("first")),
    chapter_of(7, 200, 400, Some("second")),
  ];
  for (container, source) in [
    ("wav", pcm_mkv(&corpus)),
    ("ac3", audio_file(&corpus, "ac3.mkv", "ac3")),
  ] {
    let (_, report) = FfmpegOwnedMuxer::open(
      File::create(output(&corpus, &format!("l80.{container}"))).expect("create"),
      ContainerName::new(container),
      table_of(&source, TrackKind::Audio),
      &chapters,
      PacketLimits::default(),
    )
    .expect("open");
    assert_eq!(
      lines(&report, |line| matches!(line, Uncarried::Chapter { .. })),
      vec![
        Uncarried::Chapter { chapter: 0 },
        Uncarried::Chapter { chapter: 1 }
      ],
      "{container}"
    );
  }
}

/// A video and an audio track of `video` and `audio` in the container
/// `name` names, made once. Matroska stores no decode time for a frame
/// that reorders, MP4 does.
fn picture_and_sound(corpus: &Corpus, name: &str, video: &[&str], audio: &[&str]) -> PathBuf {
  let mut args = vec![
    "-f",
    "lavfi",
    "-i",
    "testsrc2=size=64x48:rate=25:duration=1",
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=44100:duration=1",
    "-map",
    "0:v",
    "-map",
    "1:a",
  ];
  args.extend_from_slice(video);
  args.extend_from_slice(audio);
  generated(corpus, name, &args)
}

/// Every packet of `path`'s tracks as they read back, by track: bytes, and
/// times in milliseconds.
fn timed_bytes(path: &Path) -> Vec<Vec<(Vec<u8>, Option<i64>, Option<i64>)>> {
  let to_ms = |time: Option<Timestamp>| {
    time.map(|time| {
      time
        .checked_rescale_with(millis(), Rounding::Nearest)
        .map(|time| time.pts())
        .expect("a time in milliseconds")
    })
  };
  packets(path)
    .into_iter()
    .map(|track| {
      track
        .into_iter()
        .map(|seen| (seen.bytes, to_ms(seen.pts), to_ms(seen.dts)))
        .collect()
    })
    .collect()
}

/// **L81 — H.264 that reorders and AAC round-trip through FLV, and the
/// report says what FLV does not write** (table H; `flvenc.c` 1209–1486):
/// every packet reads back with its bytes, its decode time and — H.264's
/// through its composition time — its presentation time, each moved by
/// the distance MP4's first decode time lay before zero, libavformat's
/// move ([`Uncarried::TimesShifted`]); FLV writes no duration
/// ([`Rewrite::Durations`]), reported at open.
#[test]
fn l81_a_stream_round_trips_through_flv() {
  let Some(corpus) = Corpus::new() else { return };
  let source = picture_and_sound(
    &corpus,
    "h264-aac.mp4",
    &[
      "-c:v", "libx264", "-preset", "medium", "-bf", "2", "-g", "25", "-pix_fmt", "yuv420p",
    ],
    &["-c:a", "aac", "-ac", "2"],
  );
  let target = output(&corpus, "l81.flv");
  let report = remux_through_ffmpeg(&source, ContainerName::new("flv"), &target);
  for track in [0, 1] {
    assert!(
      report.uncarried().contains(&Uncarried::Rewritten {
        track: TrackIndex::new(track),
        rewrite: Rewrite::Durations,
      }),
      "track {track}: {report:?}"
    );
  }
  // MP4's first decode time lies before zero, which FLV does not take:
  // libavformat moves every stream later by it (`mux.c` 636–717).
  let offered = timed_bytes(&source);
  let back = timed_bytes(&target);
  let lift = -offered[0][0].2.expect("a decode time");
  assert!(lift > 0, "the premise: decoded before zero");
  assert_eq!(back.len(), 2);
  for (track, times_of) in [(0, true), (1, false)] {
    assert_eq!(
      back[track].len(),
      offered[track].len(),
      "track {track}: a packet a packet"
    );
    for (index, (seen, sent)) in back[track].iter().zip(&offered[track]).enumerate() {
      assert!(seen.0 == sent.0, "track {track}, packet {index}: the bytes");
      assert_eq!(
        seen.2,
        sent.2.map(|dts| dts + lift),
        "track {track}, packet {index}: decoded"
      );
      if times_of {
        assert_eq!(
          seen.1,
          sent.1.map(|pts| pts + lift),
          "track {track}, packet {index}: presented"
        );
      }
    }
  }
}

/// **L82 — FLV's refusals** (table H; `flvenc.c` 975–1486): a packet of a
/// reordering H.264 stream with no presentation time
/// ([`FfmpegMuxRefusal::MissingPts`]); a decode time of 2^31 ms, past its
/// 31 bits ([`FfmpegMuxRefusal::TimeWraps`]; L187); a presentation 2^23 ms after
/// its decode, past its 24-bit composition time
/// ([`FfmpegMuxRefusal::PresentationOffset`]); a tag of 2^24 bytes with its
/// flags ([`PayloadRule::TagSize`]); with the filters off, ADTS AAC on a
/// configured track ([`PayloadRule::AdtsHeader`]); AAC with no
/// configuration whose first packet brings none
/// ([`PayloadRule::ConfigurationAbsent`]) — one that brings new extradata
/// taken. At open: Opus with no configuration, which FLV's header asserts,
/// and H.264 with none and the filters off
/// ([`MuxOpenError::ConfigurationMissing`]); VP8, which FLV's start admits
/// in a second video track and its packets refuse after taking (`flvenc.c`
/// 997–1007, 1424–1429), is in no FLV tag table, and is refused at open
/// first ([`MuxOpenError::CodecNotCarried`]).
///
/// PLANT: each check removed takes its packet, or opens.
#[test]
fn l82_flv_refuses_what_its_tags_cannot_carry() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let flv = || ContainerName::new("flv");
  let source = picture_and_sound(
    &corpus,
    "h264-aac.mkv",
    &[
      "-c:v", "libx264", "-preset", "medium", "-bf", "2", "-g", "25", "-pix_fmt", "yuv420p",
    ],
    &["-c:a", "aac", "-ac", "2"],
  );
  let (table, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let mut muxer = muxer_into(&output(&corpus, "l82.flv"), flv(), table);
  muxer
    .write_video(video_at(&frame, Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("the first frame");
  let track = TrackIndex::new(0);
  let at = |pts: Option<i64>, dts: i64| {
    VideoTrackPacket::new(
      track,
      frame.clone().with_pts(pts.map(ms)).with_dts(Some(ms(dts))),
    )
  };
  for (offered, refusal) in [
    (at(None, 40), FfmpegMuxRefusal::MissingPts { track }),
    (
      at(Some(1 << 31), 1 << 31),
      FfmpegMuxRefusal::TimeWraps {
        track,
        timestamp: ms(1 << 31),
      },
    ),
    (
      at(Some(80 + (1 << 23)), 80),
      FfmpegMuxRefusal::PresentationOffset {
        track,
        pts: ms(80 + (1 << 23)),
        dts: ms(80),
      },
    ),
  ] {
    let (refused, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(refused, refusal);
    untouched!(offered, back);
  }
  let large = VideoTrackPacket::new(
    track,
    video_holding(&frame, &vec![0x21; (1 << 24) - 5])
      .with_pts(Some(ms(120)))
      .with_dts(Some(ms(120))),
  );
  let (refused, back) = by_container(refusing!(muxer.write_video(large.clone())));
  assert_eq!(
    refused,
    payload(PayloadRule::TagSize),
    "2^24 with its five flags"
  );
  untouched!(large, back);
  muxer.finish().expect("finished");

  let (table, audio) = first_track(&source, TrackKind::Audio, 1);
  let raw = audio_of(&audio[0]);
  let mut muxer = muxer_with(
    &output(&corpus, "l82-off.flv"),
    flv(),
    table,
    filters(false),
  );
  let framed = audio_on_zero(audio_holding(&raw, &adts_frame_of(raw.data().as_ref(), 2)));
  let (refused, back) = by_container(refusing!(muxer.write_audio(framed.clone())));
  assert_eq!(
    refused,
    payload(PayloadRule::AdtsHeader),
    "no filter converts it"
  );
  untouched!(framed, back);
  muxer.finish().expect("finished");

  let ts = corpus.transport_stream();
  let (table, frames) = first_track(&ts, TrackKind::Audio, 1);
  let first = audio_of(&frames[0]);
  let bytes = first.data().as_ref();
  let unframed = audio_holding(&first, &bytes[if bytes[1] & 1 == 1 { 7 } else { 9 }..]);
  let mut muxer = muxer_into(&output(&corpus, "l82-absent.flv"), flv(), table);
  let bare = audio_on_zero(unframed.clone());
  let (refused, back) = by_container(refusing!(muxer.write_audio(bare.clone())));
  assert_eq!(refused, payload(PayloadRule::ConfigurationAbsent));
  untouched!(bare, back);
  let mut configuring = unframed;
  configuring
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x11, 0x90])]);
  muxer
    .write_audio(audio_on_zero(configuring))
    .map_err(|error| error.map_packet(drop))
    .expect("a raw frame bringing its configuration");
  muxer.finish().expect("finished");

  let open = |name: &str, table, options: MuxOptions| {
    FfmpegOwnedMuxer::open_with(
      File::create(output(&corpus, name)).expect("create"),
      flv(),
      table,
      &[],
      options,
    )
    .map(drop)
  };
  assert!(matches!(
    open(
      "l82-opus.flv",
      audio_with(&opus_mkv(&corpus), -99, Some(&[])),
      MuxOptions::new()
    ),
    Err(MuxOpenError::ConfigurationMissing { codec, .. }) if codec == CodecId::OPUS
  ));
  let bare = table_of(&source, TrackKind::Video)
    .into_iter()
    .map(|row| row.with_extradata(Some(bytes_of(&[]))))
    .collect();
  assert!(matches!(
    open("l82-bare.flv", bare, filters(false)),
    Err(MuxOpenError::ConfigurationMissing { codec, .. }) if codec == CodecId::H264
  ));
  let vp8 = generated(
    &corpus,
    "vp8.webm",
    &[
      "-f",
      "lavfi",
      "-i",
      "testsrc2=size=64x64:rate=25:duration=0.2",
      "-c:v",
      "libvpx",
    ],
  );
  let mut two = table_of(&source, TrackKind::Video);
  two.extend(table_of(&vp8, TrackKind::Video));
  assert!(matches!(
    open("l82-two.flv", two, MuxOptions::new()),
    Err(MuxOpenError::CodecNotCarried { track, codec }) if track.get() == 1 && codec == CodecId::VP8
  ));
}

/// The H.264 that reorders and the AAC of L81 and L82, in `name`'s
/// container: Matroska stores no decode time for a frame that reorders,
/// MP4 does.
fn h264_aac(corpus: &Corpus, name: &str) -> PathBuf {
  picture_and_sound(
    corpus,
    name,
    &[
      "-c:v", "libx264", "-preset", "medium", "-bf", "2", "-g", "25", "-pix_fmt", "yuv420p",
    ],
    &["-c:a", "aac", "-ac", "2"],
  )
}

/// `path`'s whole table, each row described.
fn whole_table(path: &Path) -> Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> {
  FfmpegOwnedDemuxer::open(path)
    .expect("open")
    .tracks()
    .iter()
    .map(|row| TrackDescription::from_track_info(&**row, None, ticket(row)).expect("a description"))
    .collect()
}

/// A time in milliseconds, rounded to the nearest.
fn in_ms(time: Option<Timestamp>) -> Option<i64> {
  time.map(|time| {
    time
      .checked_rescale_with(millis(), Rounding::Nearest)
      .map(|time| time.pts())
      .expect("a time in milliseconds")
  })
}

/// An audio table of `path`'s first audio track, its stream stated at
/// `rate` samples a second.
fn audio_rated(path: &Path, rate: i32) -> Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>> {
  let mut table = table_of(path, TrackKind::Audio);
  let index = table[0].side_data().stream_index();
  let mut parameters = table[0].side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
  // write; `sample_rate` is a plain integer field.
  unsafe {
    (*parameters.as_mut_ptr()).sample_rate = rate;
  }
  *table[0].side_data_mut() =
    CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  table
}

/// `row` as `codec`, its configuration `extradata`: its ticket's codec id
/// and its parameters' rewritten, everything else kept.
fn recoded(
  row: TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>,
  codec: ffmpeg_next::ffi::AVCodecID,
  extradata: &[u8],
) -> TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket> {
  use mediaencode::mediaspine::demuxer::{AudioTrackParams, SubtitleTrackParams, VideoTrackParams};
  let index = row.side_data().stream_index();
  let mut parameters = row.side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
  // write; `codec_id` is a plain field, written a value of its own enum.
  unsafe {
    (*parameters.as_mut_ptr()).codec_id = codec;
  }
  let ticket = CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  let id = CodecId::from_raw(codec as i32);
  let (timebase, params, _, _, language, disposition, _) = row.into_parts_with_disposition();
  let params = match params {
    TrackParams::Video(params) => TrackParams::Video(VideoTrackParams::new(
      id,
      params.width(),
      params.height(),
      params.pixel_format().clone(),
      params.frame_rate(),
    )),
    TrackParams::Subtitle(_) => TrackParams::Subtitle(SubtitleTrackParams::new(id)),
    TrackParams::Audio(params) => TrackParams::Audio(AudioTrackParams::new(
      id,
      params.sample_rate(),
      params.channel_count(),
      params.sample_format(),
      params.channel_layout().clone(),
    )),
    other => other,
  };
  TrackDescription::new(timebase, params, ticket)
    .expect("a timed track")
    .with_extradata(Some(bytes_of(extradata)))
    .with_language(language)
    .with_disposition(disposition)
}

/// Every packet of `path` written into a muxer of `container` over `table`
/// at `target`, each as it is; the report.
fn remuxed(
  path: &Path,
  target: &Path,
  container: &str,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
  chapters: &[Chapter<Ffmpeg>],
) -> mediaencode_ffmpeg::MuxReport {
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(container),
    table,
    chapters,
    PacketLimits::default(),
  )
  .expect("open");
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    match packet {
      DemuxedPacket::Video(p) => muxer
        .write_video(VideoTrackPacket::new(p.track(), p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      DemuxedPacket::Audio(p) => muxer
        .write_audio(AudioTrackPacket::new(p.track(), p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      other => panic!("{other:?}"),
    }
    .expect("a packet");
  }
  let report = muxer.report().clone();
  muxer.finish().expect("finished");
  report
}

/// [`read_back_as`], every time read back `lift` milliseconds later.
fn read_back_lifted(source: &Path, target: &Path, timed: &[usize], lift: i64) {
  let offered = packets(source);
  let back = packets(target);
  assert_eq!(back.len(), offered.len());
  for (track, (seen, sent)) in back.iter().zip(&offered).enumerate() {
    assert_eq!(seen.len(), sent.len(), "track {track}: a packet a packet");
    for (index, (seen, sent)) in seen.iter().zip(sent).enumerate() {
      assert!(seen.bytes == sent.bytes, "track {track}/{index}: the bytes");
      assert_eq!(seen.key, sent.key, "track {track}/{index}: the key flag");
      let (seen_ms, sent_ms) = (in_ms(seen.pts), in_ms(sent.pts));
      assert!(
        !timed.contains(&track)
          || matches!((seen_ms, sent_ms), (Some(a), Some(b)) if (a - b - lift).abs() <= 1),
        "track {track}/{index}: presented at {seen_ms:?}, offered at {sent_ms:?}"
      );
    }
  }
}

/// **L95 — H.264 that reorders, AAC, MPEG audio, AC-3 and Opus round-trip
/// through MPEG-TS, and the report says what MPEG-TS keeps** (table H;
/// `mpegtsenc.c` 537–2240): a video packet reads back with its times, in
/// a PES packet of its own, its key flag, and an access unit delimiter put
/// before it ([`Rewrite::AccessUnitDelimiters`]); audio gathered into PES
/// packets, its times counted by the reader's parser ([`Rewrite::Timeline`]),
/// AAC's frames behind the ADTS headers its configuration makes
/// ([`Rewrite::AdtsHeaders`]), the rest as written, Opus's times moved
/// past its pre-skip's start before zero ([`Uncarried::TimesShifted`]),
/// its trims kept in its control headers — MPEG audio's and AC-3's, which
/// MPEG-TS has no place for, reported dropped ([`Uncarried::SideData`]);
/// no duration
/// ([`Rewrite::Durations`]); the H.264 filter named at the packet
/// it converts; an audio stream's language of three bytes, with the first
/// of its clean-effects, hearing-impaired and visual-impaired flags, kept —
/// the video's language and flags, and the audio's other flags, reported
/// ([`Uncarried::Language`], [`Uncarried::Disposition`]).
///
/// PLANT: the delimiters unreported; the audio's flags kept as every one;
/// the audio's times taken as written; Opus's trims reported dropped.
#[test]
fn l95_streams_round_trip_through_mpeg_ts() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let rewritten = |track: usize, rewrite| Uncarried::Rewritten {
    track: TrackIndex::new(track),
    rewrite,
  };
  let mut table = whole_table(&source);
  table[0].set_language(Some("eng".into()));
  table[0].set_disposition(TrackDisposition::DEFAULT);
  table[1].set_language(Some("fra".into()));
  table[1].set_disposition(TrackDisposition::HEARING_IMPAIRED | TrackDisposition::VISUAL_IMPAIRED);
  let target = output(&corpus, "l95.ts");
  let report = remuxed(&source, &target, "mpegts", table, &[]);
  assert_eq!(
    field_rows(&report),
    vec![
      rewritten(0, Rewrite::AccessUnitDelimiters),
      rewritten(0, Rewrite::Durations),
      rewritten(0, Rewrite::SyncFromBitstream),
      rewritten(1, Rewrite::AdtsHeaders),
      rewritten(1, Rewrite::Timeline),
      rewritten(1, Rewrite::SyncFromBitstream),
      // Named at the first packet, the one it converts.
      Uncarried::Filtered {
        track: TrackIndex::new(0),
        filter: AutomaticFilter::H264Mp4ToAnnexB,
      },
    ]
  );
  assert_eq!(
    lines(&report, |line| matches!(
      line,
      Uncarried::Language { .. } | Uncarried::Disposition { .. }
    )),
    vec![
      Uncarried::Language {
        track: TrackIndex::new(0),
        tag: "eng".into(),
      },
      Uncarried::Disposition {
        track: TrackIndex::new(0),
        flags: TrackDisposition::DEFAULT,
      },
      Uncarried::Disposition {
        track: TrackIndex::new(1),
        flags: TrackDisposition::VISUAL_IMPAIRED,
      },
    ]
  );
  let offered = packets(&source);
  let back = packets(&target);
  let lift = offered
    .iter()
    .filter_map(|track| in_ms(track.first().and_then(|first| first.dts)))
    .min()
    .map_or(0, |dts| (-dts).max(0));
  assert_eq!(back[0].len(), offered[0].len(), "a video packet a packet");
  for (index, (seen, sent)) in back[0].iter().zip(&offered[0]).enumerate() {
    assert!(
      seen.bytes.starts_with(&[0, 0, 0, 1, 9]) || seen.bytes.starts_with(&[0, 0, 1, 9]),
      "video {index}: behind a delimiter"
    );
    assert_eq!(seen.key, sent.key, "video {index}: the key flag");
    assert_eq!(
      in_ms(seen.pts),
      in_ms(sent.pts).map(|pts| pts + lift),
      "video {index}"
    );
    assert_eq!(
      in_ms(seen.dts),
      in_ms(sent.dts).map(|dts| dts + lift),
      "video {index}"
    );
  }
  assert_eq!(back[1].len(), offered[1].len(), "an AAC frame a packet");
  for (index, (seen, sent)) in back[1].iter().zip(&offered[1]).enumerate() {
    assert!(
      seen.bytes.len() == sent.bytes.len() + 7 && seen.bytes[7..] == sent.bytes[..],
      "AAC {index}: the frame behind its ADTS header"
    );
    assert!(
      matches!((in_ms(seen.pts), in_ms(sent.pts)), (Some(a), Some(b)) if (a - b - lift).abs() <= 1),
      "AAC {index}"
    );
  }
  let read = FfmpegOwnedDemuxer::open(&target).expect("open");
  let rows: Vec<_> = read
    .tracks()
    .iter()
    .map(|row| {
      (
        row.language().map(|tag| tag.as_str().to_owned()),
        row.disposition(),
      )
    })
    .collect();
  assert_eq!(
    rows,
    [
      (None, TrackDisposition::empty()),
      (Some("fra".to_owned()), TrackDisposition::HEARING_IMPAIRED),
    ]
  );

  for (name, path) in [
    ("mp2", audio_file(&corpus, "mp2.mkv", "mp2")),
    ("ac3", audio_file(&corpus, "ac3.mkv", "ac3")),
    ("opus", opus_of_two_bytes_mkv(&corpus)),
  ] {
    assert!(
      packets(&path)[0]
        .iter()
        .all(|packet| packet.bytes.len() >= 2),
      "{name}: the premise, no packet MPEG-TS refuses as too short"
    );
    let target = output(&corpus, &format!("l95-{name}.ts"));
    let report = remuxed(
      &path,
      &target,
      "mpegts",
      table_of(&path, TrackKind::Audio),
      &[],
    );
    assert_eq!(
      field_rows(&report),
      vec![rewritten(0, Rewrite::Timeline)],
      "{name}"
    );
    // Opus's first packet, before zero by its pre-skip, moves the stream.
    let lift = packets(&path)[0]
      .first()
      .and_then(|first| in_ms(first.pts))
      .map_or(0, |pts| (-pts).max(0));
    assert_eq!(
      report.uncarried().contains(&Uncarried::TimesShifted),
      lift > 0,
      "{name}"
    );
    // Opus's start and end trims, in its control headers; MPEG audio's
    // and AC-3's MPEG-TS has no place for.
    let trims = lines(&report, |line| matches!(line, Uncarried::SideData { .. }));
    if name == "opus" {
      assert_eq!(trims, vec![], "{name}: the side data MPEG-TS keeps");
    } else {
      assert!(
        trims.iter().all(|line| matches!(
          line,
          Uncarried::SideData {
            fate: SideDataFate::Dropped,
            ..
          }
        )),
        "{name}: {trims:?}"
      );
    }
    read_back_lifted(&path, &target, &[0], lift);
  }
}

/// **L96 — MPEG-TS's refusals** (table H; `mpegtsenc.c` 216–2240): at open,
/// a codec MPEG-TS writes as private data its reader may not name —
/// Vorbis ([`MuxOpenError::CodecNotCarried`]); Opus of a channel mapping
/// its PMT cannot describe, and AAC of a configuration ADTS cannot write
/// ([`MuxOpenError::ConfigurationInvalid`]); a 91st MPEG audio stream with
/// its language, starting past the PMT section's 988th byte, and a DVB
/// subtitle stream of three codes that takes the section past its 1012
/// ([`MuxOpenError::StreamIds`]), one fewer stream before each opening.
/// In packets: a reordering H.264 packet with no presentation time
/// ([`FfmpegMuxRefusal::MissingPts`]); with the filters off, H.264 off a
/// start code, and an Annex B packet of four bytes
/// ([`PayloadRule::StartCode`]); an AAC packet of one byte
/// ([`PayloadRule::TooShort`]); a raw AAC frame on a track with no
/// configuration ([`PayloadRule::AdtsFrame`]), and one past the 13 bits of
/// its ADTS header ([`PayloadRule::AdtsFrameLength`]), an ADTS frame taken
/// as it is; an empty packet ([`PayloadRule::Empty`]); a time past the
/// room of its clock reference, 300 times its decode time in `int64_t`
/// ([`FfmpegMuxRefusal::TimeWraps`]), one at it taken.
///
/// PLANT: each check removed takes its packet, or opens.
#[test]
fn l96_mpeg_ts_refuses_what_its_pmt_and_pes_cannot_hold() {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let Some(corpus) = Corpus::new() else { return };
  let ts = || ContainerName::new("mpegts");
  let open = |name: &str, table| {
    let target = output(&corpus, name);
    let result = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ts(),
      table,
      &[],
      PacketLimits::default(),
    );
    match result {
      Ok((muxer, _)) => {
        muxer.finish().expect("finished");
        Ok(())
      }
      Err(error) => {
        assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
        Err(error)
      }
    }
  };
  let vorbis = picture_and_sound(
    &corpus,
    "vp8-vorbis.webm",
    &["-c:v", "libvpx"],
    &["-c:a", "vorbis", "-strict", "-2", "-ac", "2"],
  );
  assert!(matches!(
    open("l96-vorbis.ts", table_of(&vorbis, TrackKind::Audio)),
    Err(MuxOpenError::CodecNotCarried { .. })
  ));
  let opus = opus_mkv(&corpus);
  let mut head = table_of(&opus, TrackKind::Audio)[0]
    .side_data()
    .extradata_ref()
    .as_ref()
    .to_vec();
  head.truncate(19);
  head[18] = 255;
  assert!(matches!(
    open(
      "l96-opus.ts",
      vec![
        table_of(&opus, TrackKind::Audio)
          .remove(0)
          .with_extradata(Some(bytes_of(&head)))
      ]
    ),
    Err(MuxOpenError::ConfigurationInvalid { .. })
  ));
  let aac = table_of(&corpus.multi_track_mkv(), TrackKind::Audio);
  assert!(matches!(
    open(
      "l96-aac.ts",
      aac
        .into_iter()
        .map(|row| row.with_extradata(Some(bytes_of(&[0xF8, 0x00]))))
        .collect()
    ),
    Err(MuxOpenError::ConfigurationInvalid { .. })
  ));
  let mp2 = audio_file(&corpus, "mp2.mkv", "mp2");
  let languaged = |count: usize| {
    (0..count)
      .map(|_| {
        let mut row = table_of(&mp2, TrackKind::Audio).remove(0);
        row.set_language(Some("eng".into()));
        row
      })
      .collect::<Vec<_>>()
  };
  assert!(matches!(
    open("l96-pmt.ts", languaged(91)),
    Err(MuxOpenError::StreamIds { track }) if track.get() == 90
  ));
  open("l96-pmt.ts", languaged(90)).expect("90 streams of 11 bytes in the PMT");
  // 88 streams to the 972nd byte, then a DVB subtitle stream of three
  // codes — 31 bytes — within 1012; after 89, past it.
  let ass = generated(
    &corpus,
    "ass.mkv",
    &[
      "-i",
      written_text(
        &corpus,
        "two.srt",
        "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n",
      )
      .to_str()
      .expect("utf-8 path"),
      "-c:s",
      "ass",
    ],
  );
  // Its configuration an entry a code, five bytes each (L107).
  let dvb = || {
    let mut row = recoded(
      table_of(&ass, TrackKind::Subtitle).remove(0),
      Id::AV_CODEC_ID_DVB_SUBTITLE,
      &[0, 1, 0, 1, 0x10].repeat(3),
    );
    row.set_language(Some("eng,fra,deu".into()));
    row
  };
  let mut full = languaged(88);
  full.push(dvb());
  open("l96-section.ts", full).expect("1003 bytes");
  let mut full = languaged(89);
  full.push(dvb());
  assert!(matches!(
    open("l96-section.ts", full),
    Err(MuxOpenError::StreamIds { track }) if track.get() == 89
  ));

  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (table, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let track = TrackIndex::new(0);
  let mut muxer = muxer_with(&output(&corpus, "l96-h264.ts"), ts(), table, filters(false));
  let missing = video_at(&frame, None, 0);
  let (refusal, back) = by_container(refusing!(muxer.write_video(missing.clone())));
  assert_eq!(refusal, FfmpegMuxRefusal::MissingPts { track });
  untouched!(missing, back);
  for bytes in [frame.data().as_ref().to_vec(), vec![0, 0, 1, 0x65]] {
    let offered = video_at(&video_holding(&frame, &bytes), Some(0), 0);
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(refusal, payload(PayloadRule::StartCode));
    untouched!(offered, back);
  }
  muxer.finish().expect("finished");

  let (table, frames) = first_track(&source, TrackKind::Audio, 1);
  let raw = audio_of(&frames[0]);
  let mut muxer = muxer_into(&output(&corpus, "l96-aac.ts"), ts(), table);
  for (bytes, rule) in [
    (vec![0x21], PayloadRule::TooShort),
    (vec![0x21; 8185], PayloadRule::AdtsFrameLength),
    (vec![], PayloadRule::Empty),
  ] {
    let offered = audio_at(&audio_holding(&raw, &bytes), 0);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
    assert_eq!(refusal, payload(rule), "{} bytes", bytes.len());
    untouched!(offered, back);
  }
  let mut framed = vec![0xFF, 0xF1, 0x4C, 0x80, 0x00, 0x00, 0xFC];
  framed.extend_from_slice(raw.data().as_ref());
  let length = framed.len();
  framed[3] = 0x80 | ((length >> 11) & 3) as u8;
  framed[4] = (length >> 3) as u8;
  framed[5] = (((length & 7) << 5) | 0x1F) as u8;
  muxer
    .write_audio(audio_at(&audio_holding(&raw, &framed), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("an ADTS frame, written as it is");
  muxer.finish().expect("finished");
  // A time past the clock's room, `i64::MAX / 300` ticks of 90 kHz, the decode time 300 times over (R25: `i64::MAX / 600` before).
  let (table, frames) = first_track(&mp2, TrackKind::Audio, 1);
  let mut muxer = muxer_into(&output(&corpus, "l96-clock.ts"), ts(), table);
  let at_90k = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  let at = |ticks: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(0),
      audio_of(&frames[0])
        .with_pts(Some(Timestamp::new(ticks, at_90k)))
        .with_dts(Some(Timestamp::new(ticks, at_90k))),
    )
  };
  muxer
    .write_audio(at(0))
    .map_err(|error| error.map_packet(drop))
    .expect("the first");
  let far = at(i64::MAX / 300 + 1);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(far.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: Timestamp::new(i64::MAX / 300 + 1, at_90k),
    }
  );
  untouched!(far, back);
  muxer
    .write_audio(at(i64::MAX / 300))
    .map_err(|error| error.map_packet(drop))
    .expect("within it");
  muxer.finish().expect("finished");

  let bare: Vec<_> = table_of(&source, TrackKind::Audio)
    .into_iter()
    .map(|row| row.with_extradata(Some(bytes_of(&[]))))
    .collect();
  let mut muxer = muxer_with(&output(&corpus, "l96-bare.ts"), ts(), bare, filters(false));
  let offered = audio_at(&raw, 0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::AdtsFrame));
  untouched!(offered, back);
  muxer.finish().expect("finished");
}

/// **L87 — what the RIFF formats' audio header cannot count is refused at
/// open, nothing written** (table H): an audio configuration past the
/// WAVEFORMATEX's 16-bit `cbSize` WAV and Wave64 write it after
/// (`riffenc.c` 193–223) — WMA2's alone; six channels of PCM in their
/// native layout's extensible form's 22 bytes, and HE-AAC's 12 for its tag
/// 0x1610, before it — refused ([`MuxOpenError::ConfigurationInvalid`]), a
/// byte shorter opening.
///
/// PLANT: each judgment off, its case opening.
#[test]
fn l87_the_riff_formats_refuse_at_open_what_their_audio_header_cannot_count() {
  let Some(corpus) = Corpus::new() else { return };
  let source = picture_and_sound(
    &corpus,
    "wmv2-wma2.mkv",
    &["-c:v", "wmv2"],
    &["-c:a", "wmav2", "-ac", "2"],
  );
  let open = |name: &str, container: &str, table: Vec<Described>| {
    let target = output(&corpus, name);
    let result = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new(container),
      table,
      &[],
      PacketLimits::default(),
    );
    match result {
      Ok((muxer, _)) => {
        // Of no packet, a track but integer PCM's fact chunk is refused
        // at `finish` (R28, ruled; L214): the open is this law's.
        if let Err(fault) = muxer.finish() {
          assert_eq!(
            fault.refusal(),
            Some(FfmpegMuxRefusal::NoFrame {
              track: TrackIndex::new(0)
            }),
            "{name}: finished, or refused a fact chunk of no packet"
          );
        }
        Ok(())
      }
      Err(error) => {
        assert_eq!(
          std::fs::metadata(&target).expect("the file").len(),
          0,
          "{name}: nothing written"
        );
        Err(error)
      }
    }
  };
  // The WAVEFORMATEXTENSIBLE's 22 bytes, for six channels of PCM in their
  // native layout — WAV states it, Matroska not — and HE-AAC's 12, for its
  // tag 0x1610, before the configuration.
  #[rustfmt::skip]
  let pcm51 = generated(&corpus, "pcm51.wav", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "6", "-c:a", "pcm_s16le",
  ]);
  #[rustfmt::skip]
  let heaac = generated(&corpus, "aac-1610.avi", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "2", "-c:a", "aac", "-tag:a", "0x1610",
  ]);
  let configured = |path: &Path, len: usize| {
    table_of(path, TrackKind::Audio)
      .into_iter()
      .map(|row| row.with_extradata(Some(bytes_of(&vec![0x5A; len]))))
      .collect::<Vec<_>>()
  };
  for (path, beside) in [(&source, 0), (&pcm51, 22), (&heaac, 12)] {
    for container in ["wav", "w64"] {
      let name = format!("l87-beside-{beside}.{container}");
      assert!(
        matches!(
          open(&name, container, configured(path, 65_536 - beside)),
          Err(MuxOpenError::ConfigurationInvalid { track, .. }) if track.get() == 0
        ),
        "{container}, {beside}"
      );
      open(&name, container, configured(path, 65_535 - beside))
        .unwrap_or_else(|error| panic!("{container}, {beside}: {error:?}"));
    }
  }
}

/// **L88 — WAV and Wave64 take a configured AAC track's packets raw**
/// (table H): an ADTS-framed packet on a track whose configuration is
/// stated, which they would write as it comes into a stream whose format
/// declares raw AAC (`riffenc.c` 193–223), refused
/// ([`PayloadRule::AdtsHeader`]), the raw frame taken.
///
/// PLANT: the raw rule off for them, the ADTS packet taken.
#[test]
fn l88_the_riff_formats_take_aac_raw() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, packets) = first_track(&source, TrackKind::Audio, 1);
  let raw = audio_of(&packets[0]);
  let mut framed = vec![0xFF, 0xF1, 0x4C, 0x80, 0x00, 0x00, 0xFC];
  framed.extend_from_slice(raw.data().as_ref());
  for container in ["wav", "w64"] {
    let target = output(&corpus, &format!("l88.{container}"));
    let mut muxer = muxer_into(
      &target,
      ContainerName::new(container),
      table_of(&source, TrackKind::Audio),
    );
    let offered = audio_at(&audio_holding(&raw, &framed), 0);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
    assert_eq!(refusal, payload(PayloadRule::AdtsHeader), "{container}");
    untouched!(offered, back);
    muxer
      .write_audio(audio_at(&raw, 0))
      .map_err(|error| error.map_packet(drop))
      .expect("the raw frame");
    muxer.finish().expect("finished");
  }
}

/// `row` with its ticket's parameters rewritten by `edit`.
fn reticketed(
  mut row: TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>,
  edit: impl FnOnce(&mut ffmpeg_next::ffi::AVCodecParameters),
) -> TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket> {
  let index = row.side_data().stream_index();
  let mut parameters = row.side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the edit,
  // which writes plain fields.
  edit(unsafe { &mut *parameters.as_mut_ptr() });
  *row.side_data_mut() = CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  row
}

/// Every packet of `path` written into a muxer of `container` over
/// `table` at `target`, each as it is, and the muxer finished: the whole
/// report, what only the end decides with it.
fn remuxed_to_the_end(
  path: &Path,
  target: &Path,
  container: &str,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
  chapters: &[Chapter<Ffmpeg>],
) -> mediaencode_ffmpeg::MuxReport {
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(container),
    table,
    chapters,
    PacketLimits::default(),
  )
  .expect("open");
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    match packet {
      DemuxedPacket::Video(p) => muxer
        .write_video(VideoTrackPacket::new(p.track(), p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      DemuxedPacket::Audio(p) => muxer
        .write_audio(AudioTrackPacket::new(p.track(), p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      other => panic!("{other:?}"),
    }
    .expect("a packet");
  }
  muxer.finish_into_sink().expect("finished").1
}

/// AAC with a PNG cover attached, in MP4.
#[rustfmt::skip]
fn aac_cover_mp4(corpus: &Corpus) -> PathBuf {
  let mp3 = corpus.cover_art_mp3();
  generated(corpus, "aac-cover.mp4", &[
    "-i", mp3.to_str().expect("utf-8 path"),
    "-map", "0:a", "-map", "0:v", "-c:a", "aac", "-c:v", "copy",
    "-disposition:v", "attached_pic",
  ])
}

/// Each chapter of `path` as its id, its title and its span in
/// milliseconds.
fn chapter_rows(path: &Path) -> Vec<(i64, Option<String>, (i64, i64))> {
  chapters(path)
    .iter()
    .map(|chapter| {
      (
        chapter.id(),
        chapter.title().map(|title| title.as_str().to_owned()),
        span_ms(chapter),
      )
    })
    .collect()
}

/// **L100 — H.264 and AAC round-trip through the MOV family's modes
/// beside MP4 — MOV and iPod — and the report says what each keeps**
/// (table H; `movenc.c` 1380–1560, 2780–3110, 4330–4440, 5066–5110,
/// 8129–8700): every packet reads back with its bytes, its key flag and
/// its times, none moved; a language MOV writes through the Macintosh
/// table and iPod packs; the enabled flag alone of the DASH roles MP4's
/// mode writes ([`Uncarried::Disposition`]); chapters their chapter track
/// keeps as MP4's does; a cover iPod's iTunes metadata writes, MOV's none
/// ([`Uncarried::Attachment`]).
///
/// PLANT: the modes out of MP4's family; MOV's language taken packed; the
/// roles taken as MP4's; every mode taken to write a cover.
#[test]
fn l100_streams_round_trip_through_the_mov_familys_modes() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let table = || {
    let mut table = whole_table(&source);
    table[1].set_language(Some("fra".into()));
    table[1].set_disposition(TrackDisposition::DEFAULT | TrackDisposition::COMMENT);
    table
  };
  let chapters = [
    chapter_of(0, 0, 400, Some("one")),
    chapter_of(1, 400, 1000, Some("two")),
  ];
  let offered = packets(&source);
  for container in ["mov", "ipod"] {
    let target = output(&corpus, &format!("l100.{container}"));
    let report = remuxed_to_the_end(&source, &target, container, table(), &chapters);
    assert!(
      !report.uncarried().contains(&Uncarried::TimesShifted),
      "{container}"
    );
    // MOV's Macintosh table holds no `und`, which every other mode packs.
    let mut kept = Vec::new();
    if container == "mov" {
      kept.push(Uncarried::Language {
        track: TrackIndex::new(0),
        tag: "und".into(),
      });
    }
    kept.push(Uncarried::Disposition {
      track: TrackIndex::new(1),
      flags: TrackDisposition::COMMENT,
    });
    assert_eq!(
      lines(&report, |line| matches!(
        line,
        Uncarried::Language { .. } | Uncarried::Disposition { .. }
      )),
      kept,
      "{container}: the role MP4's mode alone writes"
    );
    let chapter_lines = lines(&report, |line| {
      matches!(
        line,
        Uncarried::Chapter { .. } | Uncarried::ChapterId { .. } | Uncarried::ChapterSpan { .. }
      )
    });
    assert_eq!(chapter_lines, vec![], "{container}");
    let back = chapter_rows(&target);
    assert_eq!(
      back[0],
      (0, Some("one".to_owned()), (0, 400)),
      "{container}"
    );
    assert_eq!(
      (back[1].0, back[1].1.as_deref(), back[1].2.0),
      (1, Some("two"), 400),
      "{container}"
    );
    let back = packets(&target);
    for track in 0..2 {
      assert_eq!(
        back[track].len(),
        offered[track].len(),
        "{container} {track}"
      );
      for (index, (seen, sent)) in back[track].iter().zip(&offered[track]).enumerate() {
        assert!(
          seen.bytes == sent.bytes,
          "{container} {track}/{index}: the bytes"
        );
        assert_eq!(
          seen.key, sent.key,
          "{container} {track}/{index}: the key flag"
        );
        assert!(
          matches!((in_ms(seen.pts), in_ms(sent.pts)), (Some(a), Some(b)) if (a - b).abs() <= 1),
          "{container} {track}/{index}: presented at {:?}, offered at {:?}",
          in_ms(seen.pts),
          in_ms(sent.pts)
        );
      }
    }
    let rows: Vec<_> = FfmpegOwnedDemuxer::open(&target)
      .expect("open")
      .tracks()
      .iter()
      .map(|row| row.language().map(|tag| tag.as_str().to_owned()))
      .collect();
    assert_eq!(rows[1].as_deref(), Some("fra"), "{container}: the language");
  }
  // A cover: MP4's and iPod's iTunes metadata write it; MOV's none, its
  // track not written.
  let covered = aac_cover_mp4(&corpus);
  let cover = FfmpegOwnedDemuxer::open(&covered)
    .expect("open")
    .tracks()
    .iter()
    .position(|row| row.kind() == TrackKind::Attachment)
    .expect("the premise: a cover track");
  for (container, written) in [("ipod", true), ("mov", false)] {
    let target = output(&corpus, &format!("l100-cover.{container}"));
    let report = remux_through_ffmpeg(&covered, ContainerName::new(container), &target);
    assert_eq!(
      report.uncarried().contains(&Uncarried::Attachment {
        track: TrackIndex::new(cover)
      }),
      !written,
      "{container}: {report:?}"
    );
  }
}

/// **L101 — AV1 round-trips through AVIF, and the report says what it
/// keeps** (table H; `movenc.c` 8129–8250, 9153–9212): AVIF writes its one
/// AV1 track's OBUs filtered ([`Rewrite::ObusFiltered`]), every frame read
/// back from its sequence, the first also as the file's still picture,
/// which its reader reads as a track of its own.
#[test]
fn l101_av1_round_trips_through_avif() {
  let Some(corpus) = Corpus::new() else { return };
  let rewritten = |track: usize, rewrite| Uncarried::Rewritten {
    track: TrackIndex::new(track),
    rewrite,
  };
  let av1 = av1_mkv(&corpus);
  let target = output(&corpus, "l101.avif");
  let report = remuxed_to_the_end(&av1, &target, "avif", whole_table(&av1), &[]);
  assert_eq!(
    field_rows(&report),
    vec![rewritten(0, Rewrite::ObusFiltered)]
  );
  // The still picture, its primary item, and the sequence beside it, each
  // a track its reader reads.
  let back: Vec<usize> = packets(&target).iter().map(Vec::len).collect();
  assert_eq!(
    back,
    vec![1, packets(&av1)[0].len()],
    "AVIF: the picture, then every frame"
  );
}

/// **L102 — what the MOV family's modes refuse, or this release does not
/// admit, is refused at open, nothing written** (table H; `movenc.c`
/// 6431–6448, 8129–8650): a codec of a mode's tag table its paths write
/// otherwise than MP4's — MOV's MP3 and PCM, AVIF's every codec but AV1 —
/// and MOV's H.264 of an intra profile, written with no `avcC`
/// ([`MuxOpenError::CodecNotCarried`]); in every mode a picture past 65535
/// ([`MuxOpenError::Dimensions`]), MPEG audio layer III below 16 kHz
/// outside MOV ([`MuxOpenError::ConfigurationInvalid`]); AVIF's table of
/// more than one track ([`MuxOpenError::TrackLayout`]); MP4's TTML of
/// ISMV's `dfxp` tag, which its start refuses outside ISMV
/// ([`MuxOpenError::ConfigurationInvalid`]) — each beside a table that
/// opens; MP4's AAC of no configuration opens, its filter making one of
/// the first frame.
///
/// PLANT: each judgment off, its case opening or failing in FFmpeg.
#[test]
fn l102_the_mov_familys_modes_refuse_at_open_what_they_write_otherwise() {
  let Some(corpus) = Corpus::new() else { return };
  let open = |name: &str, container: &str, table, chapters: &[Chapter<Ffmpeg>]| {
    let target = output(&corpus, name);
    let result = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new(container),
      table,
      chapters,
      PacketLimits::default(),
    );
    match result {
      Ok((muxer, _)) => {
        drop(muxer);
        Ok(())
      }
      Err(error) => {
        assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
        Err(error)
      }
    }
  };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let video = || table_of(&source, TrackKind::Video).remove(0);
  let sound = || table_of(&source, TrackKind::Audio).remove(0);
  let mp3 = audio_file(&corpus, "l16.mp3", "libmp3lame");
  let pcm = pcm_mkv(&corpus);
  for (name, container, table, track) in [
    (
      "l102-mp3.mov",
      "mov",
      vec![table_of(&mp3, TrackKind::Audio).remove(0)],
      0,
    ),
    (
      "l102-pcm.mov",
      "mov",
      vec![table_of(&pcm, TrackKind::Audio).remove(0)],
      0,
    ),
    ("l102-h264.avif", "avif", vec![video()], 0),
    (
      "l102-intra.mov",
      "mov",
      vec![reticketed(video(), |par| {
        par.profile = ffmpeg_next::ffi::AV_PROFILE_H264_HIGH_10_INTRA;
      })],
      0,
    ),
  ] {
    assert!(
      matches!(
        open(name, container, table, &[]),
        Err(MuxOpenError::CodecNotCarried { track: at, .. }) if at.get() == track
      ),
      "{name}"
    );
  }
  open("l102.mov", "mov", vec![video(), sound()], &[]).expect("MOV: H.264 and AAC");
  assert!(matches!(
    open(
      "l102-wide.mp4",
      "mp4",
      vec![reticketed(video(), |par| par.width = 65_536)],
      &[]
    ),
    Err(MuxOpenError::Dimensions { .. })
  ));
  assert!(matches!(
    open(
      "l102-mp3.mp4",
      "mp4",
      vec![audio_rated(&mp3, 8_000).remove(0)],
      &[]
    ),
    Err(MuxOpenError::ConfigurationInvalid { .. })
  ));
  open(
    "l102-mp3.mp4",
    "mp4",
    vec![audio_rated(&mp3, 16_000).remove(0)],
    &[],
  )
  .expect("16 kHz");
  let av1 = av1_mkv(&corpus);
  let av1_row = || table_of(&av1, TrackKind::Video).remove(0);
  assert!(matches!(
    open("l102-two.avif", "avif", vec![av1_row(), av1_row()], &[]),
    Err(MuxOpenError::TrackLayout { track }) if track.get() == 1
  ));
  open("l102.avif", "avif", vec![av1_row()], &[]).expect("AVIF: one AV1 track");
  open(
    "l102-bare.mp4",
    "mp4",
    vec![sound().with_extradata(Some(bytes_of(&[])))],
    &[],
  )
  .expect("MP4's filter makes it of the first frame");
  // TTML of ISMV's `dfxp` tag outside ISMV.
  let ttml = || table_of(&ttml_mp4(&corpus), TrackKind::Subtitle).remove(0);
  assert!(matches!(
    open(
      "l102-dfxp.mp4",
      "mp4",
      vec![reticketed(ttml(), |par| par.codec_tag = u32::from_le_bytes(*b"dfxp"))],
      &[]
    ),
    Err(MuxOpenError::ConfigurationInvalid { .. })
  ));
  open("l102-ttml.mp4", "mp4", vec![ttml()], &[]).expect("TTML of its own tag");
}

/// **L103 — AVIF's held samples** (table H; `movenc.c` 6961–6981,
/// 9153–9212): a sample that would take what AVIF writes of its track into
/// its dynamic buffer, held until its trailer, past the buffer is refused,
/// the packet untouched ([`PayloadRule::FragmentSize`]).
///
/// PLANT: the bound off, the sample taken.
#[test]
fn l103_avifs_held_samples_are_held_to_its_buffer() {
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  let (table, frames) = first_track(&av1, TrackKind::Video, 2);
  let unit = video_of(&frames[0]);
  let mut muxer = muxer_with(
    &output(&corpus, "l103.avif"),
    ContainerName::new("avif"),
    table,
    MuxOptions::new().with_lowered_fragment_bound(unit.data().as_ref().len() as u64),
  );
  muxer
    .write_video(VideoTrackPacket::new(TrackIndex::new(0), unit.clone()))
    .map_err(|error| error.map_packet(drop))
    .expect("the first frame");
  let next = VideoTrackPacket::new(TrackIndex::new(0), video_of(&frames[1]));
  let (refusal, back) = by_container(refusing!(muxer.write_video(next.clone())));
  assert_eq!(refusal, payload(PayloadRule::FragmentSize));
  untouched!(next, back);
  muxer.finish().expect("finished");
}

/// **L104 — WAV refuses the packet that would take its fact chunk's count
/// of samples past its 32 bits** (R9, the class; table H; `wavenc.c`
/// 347–352, 409–420, 448–462; R22, the census of exactness): WAV writes a
/// fact chunk for every codec tag but integer PCM's, its count of samples
/// the presentation span with the last packet's duration, cut past 32 bits
/// at the trailer, which its reader takes as the stream's length. With the
/// bound lowered to 20 000, IMA ADPCM — two samples a byte — is refused at
/// the packet whose span alone passes it ([`PayloadRule::FileSize`]), by
/// name, untouched, and the trailer after the packet before it, whose span
/// and duration pass it, at `finish`, by the same name; a first packet
/// whose duration passes the bound, a second's replacing it, written whole
/// (L78: integer PCM, of no fact chunk, refused only where its file passes
/// it).
///
/// PLANT: the span unjudged takes the packets until the file passes; the
/// count with the last duration unjudged at `finish`; the duration judged
/// at each packet.
#[test]
fn l104_wav_refuses_a_fact_count_past_its_32_bits() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let adpcm = generated(&corpus, "adpcm-ima.wav", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=8000:duration=6",
    "-ac", "1", "-c:a", "adpcm_ima_wav",
  ]);
  let (table, frames) = whole_track(&adpcm, TrackKind::Audio);
  const BOUND: i64 = 20_000;
  // Each packet's samples, the source's packets abutting: its distance to
  // the next, the last of its predecessor's length.
  let ticks =
    |frame: &DemuxedPacket<Ffmpeg, FfmpegBytes>| audio_of(frame).pts().expect("a time").pts();
  let origin = ticks(&frames[0]);
  let lengths: Vec<i64> = (0..frames.len())
    .map(|index| match frames.get(index + 1) {
      Some(next) => ticks(next) - ticks(&frames[index]),
      None => ticks(&frames[index]) - ticks(&frames[index - 1]),
    })
    .collect();
  let expected = (0..frames.len())
    .find(|&index| ticks(&frames[index]) - origin > BOUND)
    .expect("a packet past the bound");
  assert!(expected > 2, "the premise: a few packets within it");
  let offered = |index: usize, length: i64| {
    let packet = audio_of(&frames[index]);
    let time_base = packet.pts().expect("a time").timebase();
    audio_on_zero(packet.with_duration(Some(Timestamp::new(length, time_base))))
  };
  let options = MuxOptions::new().with_lowered_file_bound(BOUND as u64);
  let mut muxer = muxer_with(
    &output(&corpus, "l104.wav"),
    ContainerName::new("wav"),
    table,
    options,
  );
  for index in 0..=expected {
    let packet = offered(index, lengths[index]);
    let result = refusing!(muxer.write_audio(packet.clone()));
    if index < expected {
      result
        .map_err(|error| error.map_packet(drop))
        .expect("within the count");
      continue;
    }
    let (refusal, back) = by_container(result);
    assert_eq!(refusal, payload(PayloadRule::FileSize), "at packet {index}");
    untouched!(packet, back);
  }
  let fault = muxer
    .finish()
    .expect_err("the last span and duration past it");
  assert_eq!(
    fault.refusal(),
    Some(FfmpegMuxRefusal::Payload {
      track: TrackIndex::new(0),
      rule: PayloadRule::FileSize,
    }),
    "at finish"
  );
  // A duration past the bound a later packet's replaces.
  let target = output(&corpus, "l104-replaced.wav");
  let (table, _) = whole_track(&adpcm, TrackKind::Audio);
  let mut muxer = muxer_with(&target, ContainerName::new("wav"), table, options);
  for (index, length) in [(0, BOUND + 1), (1, lengths[1])] {
    muxer
      .write_audio(offered(index, length))
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("packet {index}: {error:?}"));
  }
  muxer.finish().expect("the last duration within the count");
  assert_eq!(
    i64::from(wav_fact(&target)),
    lengths[0] + lengths[1],
    "the span with the last duration"
  );
}

/// `row` with its stream's channel layout libavutil's own for `channels`
/// — a native layout, as `av_channel_layout_default` makes it — where its
/// reader stated an unordered one.
fn relaid(
  row: TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>,
  channels: i32,
) -> TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket> {
  reticketed(row, |par| {
    // SAFETY: `par` is live, its layout its own; `av_channel_layout_uninit`
    // frees any map and `av_channel_layout_default` writes a native one in
    // place.
    unsafe {
      ffmpeg_next::ffi::av_channel_layout_uninit(&mut par.ch_layout);
      ffmpeg_next::ffi::av_channel_layout_default(&mut par.ch_layout, channels);
    }
  })
}

/// **L105 — FLV refuses at open the legacy audio its flags would write
/// otherwise, or its multichannel header would end the process with** (R9,
/// the class; table H; `flvenc.c` 140–240, 910–913, 497–540; `flvdec.c`
/// 314–360, 1657–1670): 16-bit PCM at 44.1 kHz in stereo, its layout
/// libavutil's own, is taken and reads back so; the same PCM of the
/// unordered layout Matroska's reader states, and of 5.1, refused
/// ([`MuxOpenError::ChannelLayout`]) — FFmpeg would name its fourcc, of
/// which PCM has none, and assert; big-endian PCM, which reads back
/// little-endian ([`MuxOpenError::CodecNotCarried`]); PCM at 8 kHz, written
/// as the 5.5 kHz code, and G.711 µ-law at 44.1 kHz, read back at 8 kHz
/// ([`MuxOpenError::ConfigurationInvalid`]) — µ-law at 8 kHz taken. Each
/// refusal at open writes nothing.
///
/// PLANT: each check removed opens — the layout's ending the process.
#[test]
fn l105_flv_refuses_the_legacy_audio_it_would_write_otherwise() {
  let Some(corpus) = Corpus::new() else { return };
  let flv = || ContainerName::new("flv");
  #[rustfmt::skip]
  let pcm_at = |name: &str, codec: &str, rate: &str, channels: &str| generated(&corpus, name, &[
    "-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate={rate}:duration=0.3"),
    "-ac", channels, "-c:a", codec,
  ]);
  let stereo = pcm_at("pcm-44k.mkv", "pcm_s16le", "44100", "2");
  let target = output(&corpus, "l105.flv");
  let (_, frames) = whole_track(&stereo, TrackKind::Audio);
  let mut muxer = muxer_into(
    &target,
    flv(),
    vec![relaid(table_of(&stereo, TrackKind::Audio).remove(0), 2)],
  );
  for frame in &frames {
    muxer
      .write_audio(audio_on_zero(audio_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .expect("stereo PCM");
  }
  muxer.finish().expect("finished");
  let back = table_of(&target, TrackKind::Audio).remove(0);
  assert_eq!(back.codec(), CodecId::PCM_S16LE);
  assert_eq!(back.side_data().sample_rate(), 44_100);
  assert_eq!(back.side_data().ch_layout().channels(), 2);
  assert_eq!(
    joined_bytes(&whole_track(&target, TrackKind::Audio).1),
    joined_bytes(&frames),
    "the samples"
  );

  let open = |name: &str, table| {
    let target = output(&corpus, name);
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      flv(),
      table,
      &[],
      PacketLimits::default(),
    )
    .map(drop);
    assert_eq!(
      std::fs::metadata(&target).expect("the file").len() == 0,
      opened.is_err(),
      "{name}: nothing written where refused"
    );
    opened
  };
  let surround = pcm_at("pcm-44k-6.mkv", "pcm_s16le", "44100", "6");
  for (name, table) in [
    ("l105-unordered.flv", table_of(&stereo, TrackKind::Audio)),
    (
      "l105-surround.flv",
      vec![relaid(table_of(&surround, TrackKind::Audio).remove(0), 6)],
    ),
  ] {
    assert!(
      matches!(open(name, table), Err(MuxOpenError::ChannelLayout { track }) if track.get() == 0),
      "{name}"
    );
  }
  let big = pcm_at("pcm-be-44k.mkv", "pcm_s16be", "44100", "2");
  assert!(matches!(
    open("l105-be.flv", vec![relaid(table_of(&big, TrackKind::Audio).remove(0), 2)]),
    Err(MuxOpenError::CodecNotCarried { codec, .. }) if codec == CodecId::PCM_S16BE
  ));
  let narrow = pcm_at("pcm-8k.mkv", "pcm_s16le", "8000", "1");
  let mulaw = pcm_at("mulaw-44k.wav", "pcm_mulaw", "44100", "1");
  for (name, source) in [("l105-8k.flv", &narrow), ("l105-mulaw.flv", &mulaw)] {
    assert!(
      matches!(
        open(name, vec![relaid(table_of(source, TrackKind::Audio).remove(0), 1)]),
        Err(MuxOpenError::ConfigurationInvalid { track, .. }) if track.get() == 0
      ),
      "{name}"
    );
  }
  let telephone = pcm_at("mulaw-8k.wav", "pcm_mulaw", "8000", "1");
  open(
    "l105-mulaw-8k.flv",
    vec![relaid(table_of(&telephone, TrackKind::Audio).remove(0), 1)],
  )
  .expect("µ-law at 8 kHz");
}

/// **L106 — FLV's Annex B rewrite is reported where the configuration as
/// of the packet makes it** (R9, the class; table H; `flvenc.c` 1250–1263,
/// 1315–1327, 1495–1501): H.264 of an Annex B configuration has its
/// packets rewritten to length prefixes, reported at open
/// ([`Rewrite::LengthPrefixed`]) and read back so; of an `avcC` one,
/// nothing at open, and a packet whose new extradata is Annex B turns the
/// rewrite on, reported there; of none, `extract_extradata` makes an
/// Annex B one of the first packet's parameter sets, reported at that
/// packet — an `avcC` the packet brings too replaced by it (R9: ruling 4c,
/// the filter's side data).
///
/// PLANT: the rewrite decided at open alone leaves the three later ones
/// unreported; the packet's own configuration taken first leaves the
/// replaced one unreported.
#[test]
fn l106_flvs_annex_b_rewrite_is_reported_where_the_configuration_makes_it() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let flv = || ContainerName::new("flv");
  #[rustfmt::skip]
  let annexb = generated(&corpus, "annexb.h264", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25:duration=0.4",
    "-c:v", "libx264", "-preset", "medium", "-bf", "0", "-g", "5", "-pix_fmt", "yuv420p",
  ]);
  let (table, frames) = whole_track(&annexb, TrackKind::Video);
  let configuration = stream_extradata_of(&table[0]);
  assert!(
    configuration.first() == Some(&0),
    "the premise: an Annex B configuration"
  );
  let rewritten = |report: &mediaencode_ffmpeg::MuxReport| {
    report.uncarried().contains(&Uncarried::Rewritten {
      track: TrackIndex::new(0),
      rewrite: Rewrite::LengthPrefixed,
    })
  };
  let target = output(&corpus, "l106.flv");
  let (mut muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    flv(),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  assert!(rewritten(&report), "at open, of the configuration");
  // The raw stream's packets carry no times: each frame's at 25 a second.
  for (index, frame) in frames.iter().enumerate() {
    let at = 40 * i64::try_from(index).expect("few");
    muxer
      .write_video(video_at(&video_of(frame), Some(at), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.finish().expect("finished");
  // Every packet read back a run of NAL units behind 4-byte lengths that
  // end at its end; every one offered opened on a start code.
  let prefixed = |bytes: &[u8]| {
    let mut at = 0;
    while let Some(length) = bytes.get(at..at + 4) {
      let length = u32::from_be_bytes([length[0], length[1], length[2], length[3]]);
      at += 4 + usize::try_from(length).expect("a length");
    }
    at == bytes.len()
  };
  let back = whole_track(&target, TrackKind::Video).1;
  assert_eq!(back.len(), frames.len(), "every frame");
  for (seen, sent) in back.iter().zip(&frames) {
    assert!(
      video_of(sent).data().as_ref().starts_with(&[0, 0, 0, 1])
        || video_of(sent).data().as_ref().starts_with(&[0, 0, 1]),
      "offered Annex B"
    );
    assert!(
      prefixed(video_of(seen).data().as_ref()),
      "read back length-prefixed"
    );
  }

  let avcc = stream_extradata_of(&table_of(&corpus.multi_track_mkv(), TrackKind::Video)[0]);
  assert_eq!(avcc.first(), Some(&1), "the premise: an avcC");
  for (name, stated, side) in [
    (
      "l106-switch.flv",
      Some(avcc.clone()),
      Some(configuration.clone()),
    ),
    ("l106-extracted.flv", Some(Vec::new()), None),
    // `extract_extradata`'s configuration replaces the packet's own
    // (`av_packet_add_side_data`, `libavcodec/packet.c` 197–212).
    ("l106-replaced.flv", Some(Vec::new()), Some(avcc)),
  ] {
    let row = table_of(&annexb, TrackKind::Video)
      .remove(0)
      .with_extradata(stated.map(|bytes| bytes_of(&bytes)));
    let (mut muxer, report) = FfmpegOwnedMuxer::open(
      File::create(output(&corpus, name)).expect("create"),
      flv(),
      vec![row],
      &[],
      PacketLimits::default(),
    )
    .expect("open");
    assert!(!rewritten(&report), "{name}: nothing at open");
    let mut packet = video_of(&frames[0]);
    if let Some(side) = &side {
      packet
        .extra_mut()
        .set_side_data(vec![self::side(T::AV_PKT_DATA_NEW_EXTRADATA, side)]);
    }
    muxer
      .write_video(video_at(&packet, Some(0), 0))
      .map_err(|error| error.map_packet(drop))
      .expect("the first frame");
    assert!(rewritten(muxer.report()), "{name}: at the first frame");
    muxer.finish().expect("finished");
  }
}

/// The extradata `row`'s stream will hold: the description's own, else
/// its ticket's.
fn stream_extradata_of(row: &TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>) -> Vec<u8> {
  match row.extradata() {
    Some(bytes) => bytes.as_ref().to_vec(),
    None => row.side_data().extradata().to_vec(),
  }
}

/// `count` distinct three-letter codes, from `aaa`, joined by commas.
fn codes(count: usize) -> String {
  (0..count)
    .map(|index| {
      let letter = |at: usize| char::from(b'a' + u8::try_from(at % 26).expect("a letter"));
      [letter(index / 676), letter(index / 26), letter(index)]
        .into_iter()
        .collect::<String>()
    })
    .collect::<Vec<_>>()
    .join(",")
}

/// **L107 — MPEG-TS writes a language's every code its loops write, and
/// the PMT is counted at their exact size** (R9: Codex R8 [high]; table H;
/// `mpegtsenc.c` 686–798; `mpegts.c` 2152–2283): an MPEG audio stream's
/// `eng,fra` reads back whole and is not reported; of 64 codes the 63 its
/// ISO 639 descriptor holds — 252 bytes — read back, the tag reported
/// ([`Uncarried::Language`]); four streams of 63 codes, 259 bytes each,
/// take the PMT past its section, which FFmpeg writes no PMT for, success
/// answered — refused by name at the fourth ([`MuxOpenError::StreamIds`]);
/// a visually impaired stream reads back with descriptions too, reported
/// added ([`Uncarried::DispositionAdded`]). A DVB subtitle's descriptor, 8
/// bytes a code, and a teletext's, 5, of an 8-bit length: 31 and 51 codes
/// open, 32 and 52 refused ([`MuxOpenError::LanguageTooLong`]); a DVB
/// subtitle's configuration of another size than its codes' entries, five
/// bytes a code, refused ([`MuxOpenError::ConfigurationInvalid`]), none
/// refused ([`MuxOpenError::ConfigurationMissing`]) — read back with the
/// defaults' page ids, which the decoder keeps to; one of a subtitling type
/// for the hard of hearing reads back so, reported added.
///
/// PLANT: the descriptor's codes as R8 counted them — a tag of three bytes
/// alone — reports `eng,fra` lost and opens the four; each 8-bit length
/// unjudged opens; the configuration's size unjudged opens.
#[test]
fn l107_mpeg_ts_writes_a_languages_every_code_and_counts_them() {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let Some(corpus) = Corpus::new() else { return };
  let ts = || ContainerName::new("mpegts");
  let mp2 = audio_file(&corpus, "mp2.mkv", "mp2");
  let tagged = |tag: &str, disposition: TrackDisposition| {
    let mut row = table_of(&mp2, TrackKind::Audio).remove(0);
    row.set_language(Some(tag.into()));
    row.with_disposition(disposition)
  };
  let open = |name: &str, table| {
    let target = output(&corpus, name);
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ts(),
      table,
      &[],
      PacketLimits::default(),
    );
    if opened.is_err() {
      assert_eq!(
        std::fs::metadata(&target).expect("the file").len(),
        0,
        "{name}"
      );
    }
    opened
  };
  let (_, frames) = whole_track(&mp2, TrackKind::Audio);
  for (name, tag, kept, back) in [
    (
      "l107-two.ts",
      "eng,fra".to_owned(),
      true,
      "eng,fra".to_owned(),
    ),
    ("l107-many.ts", codes(64), false, codes(63)),
  ] {
    let target = output(&corpus, name);
    let (mut muxer, report) =
      open(name, vec![tagged(&tag, TrackDisposition::empty())]).expect("open");
    assert_eq!(
      lines(&report, |line| matches!(line, Uncarried::Language { .. })).is_empty(),
      kept,
      "{name}"
    );
    for frame in &frames {
      muxer
        .write_audio(audio_on_zero(audio_of(frame)))
        .map_err(|error| error.map_packet(drop))
        .expect("a frame");
    }
    muxer.finish().expect("finished");
    assert_eq!(
      rows(&target)[0].language.as_deref(),
      Some(back.as_str()),
      "{name}"
    );
  }
  let crowded: Vec<_> = (0..4)
    .map(|_| tagged(&codes(63), TrackDisposition::empty()))
    .collect();
  assert!(matches!(
    open("l107-crowded.ts", crowded),
    Err(MuxOpenError::StreamIds { track }) if track.get() == 3
  ));
  let three: Vec<_> = (0..3)
    .map(|_| tagged(&codes(63), TrackDisposition::empty()))
    .collect();
  open("l107-crowded.ts", three)
    .expect("three of 259 bytes")
    .0
    .finish()
    .expect("finished");
  let (_, report) = open(
    "l107-described.ts",
    vec![tagged("eng", TrackDisposition::VISUAL_IMPAIRED)],
  )
  .expect("open");
  assert!(report.uncarried().contains(&Uncarried::DispositionAdded {
    track: TrackIndex::new(0),
    flags: TrackDisposition::DESCRIPTIONS,
  }));

  let ass = generated(
    &corpus,
    "ass.mkv",
    &[
      "-i",
      written_text(
        &corpus,
        "two.srt",
        "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n",
      )
      .to_str()
      .expect("utf-8 path"),
      "-c:s",
      "ass",
    ],
  );
  let subtitle = |codec, count: usize, entry: &[u8], entries: usize| {
    let mut row = recoded(
      table_of(&ass, TrackKind::Subtitle).remove(0),
      codec,
      &entry.repeat(entries),
    );
    row.set_language(Some(codes(count).into()));
    row
  };
  for (codec, entry, most) in [
    (Id::AV_CODEC_ID_DVB_SUBTITLE, &[0, 1, 0, 1, 0x10][..], 31),
    (Id::AV_CODEC_ID_DVB_TELETEXT, &[0x08, 0x00][..], 51),
  ] {
    open("l107-codes.ts", vec![subtitle(codec, most, entry, most)])
      .unwrap_or_else(|error| panic!("{codec:?}, {most} codes: {error:?}"))
      .0
      .finish()
      .expect("finished");
    assert!(
      matches!(
        open("l107-codes.ts", vec![subtitle(codec, most + 1, entry, most + 1)]),
        Err(MuxOpenError::LanguageTooLong { track }) if track.get() == 0
      ),
      "{codec:?}"
    );
  }
  let dvb = Id::AV_CODEC_ID_DVB_SUBTITLE;
  assert!(matches!(
    open(
      "l107-entries.ts",
      vec![subtitle(dvb, 2, &[0, 1, 0, 1, 0x10], 1)]
    ),
    Err(MuxOpenError::ConfigurationInvalid { .. })
  ));
  assert!(matches!(
    open(
      "l107-entries.ts",
      vec![subtitle(dvb, 1, &[0, 1, 0, 1, 0x10], 0)]
    ),
    Err(MuxOpenError::ConfigurationMissing { .. })
  ));
  let (_, report) = open(
    "l107-entries.ts",
    vec![subtitle(dvb, 1, &[0, 1, 0, 1, 0x20], 1)],
  )
  .expect("a configuration of one entry");
  assert!(report.uncarried().contains(&Uncarried::DispositionAdded {
    track: TrackIndex::new(0),
    flags: TrackDisposition::HEARING_IMPAIRED,
  }));
}

/// **L108 — a track of no configuration MP4 or Matroska takes its first
/// packet's new extradata for is taken where its first packet brings one,
/// and reads back configured** (R9: the coordinator's ruling 4a, judged by
/// the round trip; `movenc.c` 7412–7428; `matroskaenc.c` 3065–3087): into
/// MP4 an AAC track opens with the filters off, its first raw frame
/// bringing nothing refused ([`PayloadRule::ConfigurationAbsent`]), a
/// configuration's packet — no payload, new extradata — taken, the frames
/// after it taken and read back raw under that configuration, an ADTS
/// frame after it refused ([`PayloadRule::AdtsHeader`]); with the filters
/// on the configuration's packet inserts no filter. Matroska's AAC is
/// configured so too, a configuration libavcodec does not parse refused
/// ([`PayloadRule::NewExtradata`]). MP4's FLAC takes a first frame's
/// 34-byte STREAMINFO, and refuses another length
/// ([`PayloadRule::FlacStreamInfo`]); MP4's AV1 a first frame's `av1C`.
/// AVIF's, as R8 left it, stays refused at open (L102).
///
/// PLANT: the first packet unjudged takes the raw frame bringing nothing;
/// the filter named at open, as R8 had it, names it for the
/// configuration's packet.
#[test]
fn l108_a_tracks_first_packet_brings_the_configuration_where_the_container_takes_it() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (table, frames) = first_track(&source, TrackKind::Audio, 4);
  let configuration = stream_extradata_of(&table[0]);
  assert!(
    !configuration.is_empty(),
    "the premise: a configured AAC track"
  );
  let bare = || {
    table_of(&source, TrackKind::Audio)
      .into_iter()
      .map(|row| row.with_extradata(Some(bytes_of(&[]))))
      .collect::<Vec<_>>()
  };
  let bringing = |packet: &Audio, bytes: &[u8], new: &[u8]| {
    let mut packet = audio_holding(packet, bytes);
    packet
      .extra_mut()
      .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, new)]);
    audio_on_zero(packet)
  };
  for (container, name, on) in [
    (ContainerName::MP4, "l108-off.mp4", false),
    (ContainerName::MP4, "l108-on.mp4", true),
    (ContainerName::MATROSKA, "l108-off.mkv", false),
  ] {
    let target = output(&corpus, name);
    let (mut muxer, report) = FfmpegOwnedMuxer::open_with(
      File::create(&target).expect("create"),
      container,
      bare(),
      &[],
      filters(on),
    )
    .expect("open: the first packet brings it");
    assert!(
      lines(&report, |line| matches!(line, Uncarried::Filtered { .. })).is_empty(),
      "{name}: no filter named at open"
    );
    let first = audio_of(&frames[0]);
    let raw = audio_on_zero(first.clone());
    let (refusal, back) = by_container(refusing!(muxer.write_audio(raw.clone())));
    assert_eq!(refusal, payload(PayloadRule::ConfigurationAbsent), "{name}");
    untouched!(raw, back);
    // The configuration's packet a tick before the first frame: a strict
    // container's decode times rise (`mux.c` 541–553).
    let before = {
      let at = first.dts().expect("a time");
      let earlier = Timestamp::new(at.pts() - 1, at.timebase());
      first
        .clone()
        .with_pts(Some(earlier))
        .with_dts(Some(earlier))
    };
    if name.ends_with(".mkv") {
      let unparsed = bringing(&before, &[], &[0xF8, 0x86, 0x40, 0x00]);
      let (refusal, back) = by_container(refusing!(muxer.write_audio(unparsed.clone())));
      assert_eq!(refusal, payload(PayloadRule::NewExtradata), "{name}");
      untouched!(unparsed, back);
    }
    muxer
      .write_audio(bringing(&before, &[], &configuration))
      .map_err(|error| error.map_packet(drop))
      .expect("a configuration's packet");
    for frame in &frames[..3] {
      muxer
        .write_audio(audio_on_zero(audio_of(frame)))
        .map_err(|error| error.map_packet(drop))
        .expect("a raw frame under it");
    }
    assert!(
      lines(muxer.report(), |line| matches!(
        line,
        Uncarried::Filtered { .. }
      ))
      .is_empty(),
      "{name}: no filter inserted"
    );
    let framed = audio_on_zero(audio_holding(
      &audio_of(&frames[3]),
      &adts_frame_of(audio_of(&frames[3]).data().as_ref(), 2),
    ));
    let (refusal, back) = by_container(refusing!(muxer.write_audio(framed.clone())));
    assert_eq!(refusal, payload(PayloadRule::AdtsHeader), "{name}");
    untouched!(framed, back);
    muxer.finish().expect("finished");
    assert_eq!(
      stream_extradata_of(&table_of(&target, TrackKind::Audio)[0]),
      configuration,
      "{name}: read back configured"
    );
    let back = &packets(&target)[0];
    assert_eq!(back.len(), 3, "{name}");
    for (seen, sent) in back.iter().zip(&frames) {
      assert!(
        seen.bytes == audio_of(sent).data().as_ref(),
        "{name}: the raw frames"
      );
    }
  }

  let flac = audio_file(&corpus, "flac.flac", "flac");
  let (table, frames) = whole_track(&flac, TrackKind::Audio);
  let streaminfo = stream_extradata_of(&table[0]);
  assert_eq!(streaminfo.len(), 34, "the premise: one STREAMINFO");
  let unconfigured = || {
    table_of(&flac, TrackKind::Audio)
      .into_iter()
      .map(|row| row.with_extradata(Some(bytes_of(&[]))))
      .collect::<Vec<_>>()
  };
  let target = output(&corpus, "l108.flac.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, unconfigured());
  let first = audio_of(&frames[0]);
  let short = bringing(&first, first.data().as_ref(), &streaminfo[..33]);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(short.clone())));
  assert_eq!(refusal, payload(PayloadRule::FlacStreamInfo));
  untouched!(short, back);
  muxer
    .write_audio(bringing(&first, first.data().as_ref(), &streaminfo))
    .map_err(|error| error.map_packet(drop))
    .expect("the first frame, bringing its STREAMINFO");
  for frame in &frames[1..] {
    muxer
      .write_audio(audio_on_zero(audio_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.finish().expect("finished");
  assert_eq!(
    stream_extradata_of(&table_of(&target, TrackKind::Audio)[0]),
    streaminfo,
    "FLAC read back configured"
  );

  let av1 = av1_mkv(&corpus);
  let (table, frames) = whole_track(&av1, TrackKind::Video);
  let av1c = stream_extradata_of(&table[0]);
  let target = output(&corpus, "l108.av1.mp4");
  let unconfigured = table_of(&av1, TrackKind::Video)
    .into_iter()
    .map(|row| row.with_extradata(Some(bytes_of(&[]))))
    .collect();
  let mut muxer = muxer_into(&target, ContainerName::MP4, unconfigured);
  for (index, frame) in frames.iter().enumerate() {
    let mut packet = video_of(frame);
    if index == 0 {
      packet
        .extra_mut()
        .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &av1c)]);
    }
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(0), packet))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame, the first bringing its av1C");
  }
  muxer.finish().expect("finished");
  assert_eq!(
    stream_extradata_of(&table_of(&target, TrackKind::Video)[0]),
    av1c,
    "AV1 read back configured"
  );
}

/// **L109 — AV1's configuration is refused where `ff_isom_write_av1c`
/// would fail** (R9: ruling 4c; `av1.c` 399–502; `movenc.c` 1573–1582;
/// `flvenc.c` 892–893, 1250–1263): MP4 and FLV write it through that
/// function and ignore its failure, the `av1C` or the sequence header left
/// empty. At open, nothing written: a record of version 2, a record of
/// three bytes, two sequence headers, a sequence header of a bit to spare,
/// refused; the fixture's record and its sequence header alone taken, each
/// read back as that record. At a packet: new extradata of a record of
/// version 2 refused, the packet handed back. FLV of no configuration,
/// `extract_extradata` making it of each unit's sequence headers: a unit
/// of two refused, one whose OBUs do not parse refused as the filter
/// refuses it, the fixture's taken.
///
/// PLANT: each refusal removed opens, or takes its packet.
#[test]
fn l109_av1s_configuration_is_refused_where_ff_isom_write_av1c_would_fail() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  let (table, frames) = whole_track(&av1, TrackKind::Video);
  let record = stream_extradata_of(&table[0]);
  assert_eq!(record.first(), Some(&0x81), "the premise: an av1C record");
  let sequence = record[4..].to_vec();
  assert!(
    sequence[0] == 0x0A && sequence.len() == 2 + usize::from(sequence[1]) && sequence[1] < 0x7F,
    "the premise: one sequence header after the record's four bytes"
  );
  let spare = {
    let mut obu = vec![0x0A, sequence[1] + 1];
    obu.extend_from_slice(&sequence[2..]);
    obu.push(0x80);
    obu
  };
  let flv = || ContainerName::new("flv");
  // Its matrix stated, which FLV's reader would take as RGB were it absent
  // (L143).
  let configured = |config: &[u8]| {
    table_of(&av1, TrackKind::Video)
      .into_iter()
      .map(|row| {
        reticketed(row, |par| {
          par.color_space = ffmpeg_next::ffi::AVColorSpace::AVCOL_SPC_BT709;
        })
        .with_extradata(Some(bytes_of(config)))
      })
      .collect::<Vec<_>>()
  };
  for (container, extension) in [(ContainerName::MP4, "mp4"), (flv(), "flv")] {
    for (name, config) in [
      ("version-2", vec![0x82, 0, 0, 0]),
      ("short", record[..3].to_vec()),
      ("two", [&sequence[..], &sequence[..]].concat()),
      ("spare", spare.clone()),
    ] {
      let target = output(&corpus, &format!("l109-{name}.{extension}"));
      let refused = FfmpegOwnedMuxer::open(
        File::create(&target).expect("create"),
        container.clone(),
        configured(&config),
        &[],
        PacketLimits::default(),
      );
      assert!(
        matches!(
          refused,
          Err(MuxOpenError::ConfigurationInvalid { codec, .. }) if codec == CodecId::AV1
        ),
        "{name}.{extension}: {:?}",
        refused.map(drop)
      );
      assert_eq!(
        std::fs::metadata(&target).expect("the file").len(),
        0,
        "{name}.{extension}: nothing written"
      );
    }
    for (name, config) in [("record", &record), ("sequence", &sequence)] {
      let target = output(&corpus, &format!("l109-{name}.{extension}"));
      let mut muxer = muxer_into(&target, container.clone(), configured(config));
      let mut first = video_of(&frames[0]);
      first
        .extra_mut()
        .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x82, 0, 0, 0])]);
      let offered = VideoTrackPacket::new(TrackIndex::new(0), first);
      let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
      assert_eq!(
        refusal,
        payload(PayloadRule::NewExtradata),
        "{name}.{extension}"
      );
      untouched!(offered, back);
      for frame in &frames {
        muxer
          .write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(frame)))
          .map_err(|error| error.map_packet(drop))
          .expect("a frame");
      }
      muxer.finish().expect("finished");
      assert_eq!(
        stream_extradata_of(&table_of(&target, TrackKind::Video)[0]),
        record,
        "{name}.{extension}: read back as the record"
      );
    }
  }

  let target = output(&corpus, "l109-extracted.flv");
  let mut muxer = muxer_with(&target, flv(), configured(&[]), filters(true));
  let unit = video_of(&frames[0]);
  assert!(
    unit.data().as_ref().starts_with(&sequence),
    "the premise: each unit opens on the sequence header"
  );
  for (name, bytes, rule) in [
    (
      "two",
      [&sequence[..], unit.data().as_ref()].concat(),
      PayloadRule::NewExtradata,
    ),
    (
      "unparsed",
      [&[0x80][..], unit.data().as_ref()].concat(),
      PayloadRule::Obus,
    ),
  ] {
    let offered = VideoTrackPacket::new(TrackIndex::new(0), video_holding(&unit, &bytes));
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(refusal, payload(rule), "{name}");
    untouched!(offered, back);
  }
  for frame in &frames {
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame, its configuration made of it");
  }
  muxer.finish().expect("finished");
}

/// **L113 — MP4's DVD subtitle configuration is taken where it reads back,
/// its rewrite reported** (R10, Codex R9 2; `movenc.c` 7976–8045, 7044–7074;
/// `dvdclut.c` 28–70; `mov.c` 11372–11389): MP4 writes the text's palette
/// as sixteen YUV colours, and its reader writes a palette text of its own
/// back — every colour as given: reported (`Rewrite::Configuration`); a
/// colour the integer conversion moves, white among them: reported
/// (`Rewrite::PaletteMoved`); a palette line of fewer than sixteen, the
/// rest written unset: refused at open, nothing written; new extradata,
/// which a new sample description holds unconverted: refused, the packet
/// handed back.
///
/// PLANT: each rule removed reports nothing, opens, or takes the packet.
#[test]
fn l113_mp4s_dvd_subtitle_configuration_is_taken_where_it_reads_back() {
  use ffmpeg_next::ffi::{AVCodecID as Id, AVPacketSideDataType as T};
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let ass = generated(&corpus, "ass.mkv", &[
    "-i",
    written_text(&corpus, "two.srt", "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n")
      .to_str().expect("utf-8 path"),
    "-c:s", "ass",
  ]);
  let palette = |colours: &[&str]| format!("size: 720x480\npalette: {}\n", colours.join(", "));
  let row = |config: &str| {
    recoded(
      table_of(&ass, TrackKind::Subtitle).remove(0),
      Id::AV_CODEC_ID_DVD_SUBTITLE,
      config.as_bytes(),
    )
  };
  let rewritten = |report: &mediaencode_ffmpeg::MuxReport, rewrite| {
    report.uncarried().contains(&Uncarried::Rewritten {
      track: TrackIndex::new(0),
      rewrite,
    })
  };
  let black = palette(&["000000"; 16]);
  let white = palette(&[["000000"; 15].as_slice(), &["ffffff"]].concat());
  let short = palette(&["000000"; 15]);
  for (name, config, rewrite) in [
    ("black", &black, Rewrite::Configuration),
    ("white", &white, Rewrite::PaletteMoved),
  ] {
    let target = output(&corpus, &format!("l113-{name}.mp4"));
    let (mut muxer, report) = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::MP4,
      vec![row(config)],
      &[],
      PacketLimits::default(),
    )
    .expect("open");
    assert!(
      rewritten(&report, rewrite),
      "{name}: {:?}",
      report.uncarried()
    );
    let (_, cues) = whole_track(&ass, TrackKind::Subtitle);
    let mut first = subtitle_of(&cues[0]);
    first
      .extra_mut()
      .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, black.as_bytes())]);
    let offered = SubtitleTrackPacket::new(TrackIndex::new(0), first);
    let (refusal, back) = by_container(refusing!(muxer.write_subtitle(offered.clone())));
    assert_eq!(refusal, payload(PayloadRule::NewExtradata), "{name}");
    untouched!(offered, back);
    muxer
      .write_subtitle(SubtitleTrackPacket::new(
        TrackIndex::new(0),
        subtitle_of(&cues[0]),
      ))
      .map_err(|error| error.map_packet(drop))
      .expect("a cue");
    muxer.finish().expect("finished");
    // Read back: the reader's own palette text, each colour as the mirror
    // computes it — white one level down in each channel.
    let read = String::from_utf8(stream_extradata_of(
      &table_of(&target, TrackKind::Subtitle)[0],
    ))
    .expect("text");
    let last = if name == "white" { "fefefe" } else { "000000" };
    assert!(
      read.starts_with(&format!("palette: {}, {last}", ["000000"; 15].join(", "))),
      "{name}: {read:?}"
    );
  }
  let target = output(&corpus, "l113-short.mp4");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    vec![row(&short)],
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::ConfigurationInvalid { .. })),
    "{:?}",
    refused.map(drop)
  );
  assert_eq!(std::fs::metadata(&target).expect("the file").len(), 0);
}

// ---------------------------------------------------------------------------
//  The configuration writers MP4 and FLV call and ignore the answers of
//  (R10, Codex R9 [high]): one law for each condition a stream the
//  standards allow can reach, at open and as a packet's new extradata.
// ---------------------------------------------------------------------------

type Described = TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>;

/// Bits as the standards' syntax writes them.
#[derive(Clone, Default)]
struct Syntax(Vec<bool>);

impl Syntax {
  /// `u(n)`.
  fn u(mut self, value: u64, count: u32) -> Self {
    for bit in (0..count).rev() {
      self.0.push((value >> bit) & 1 == 1);
    }
    self
  }

  /// `ue(v)`.
  fn ue(self, value: u32) -> Self {
    let code = u64::from(value) + 1;
    let len = 64 - code.leading_zeros();
    self.u(0, len - 1).u(code, len)
  }

  /// Ones to the byte's end.
  fn aligned(mut self) -> Self {
    while self.0.len() % 8 != 0 {
      self.0.push(true);
    }
    self
  }

  /// The RBSP: its stop bit and zeros to its byte's end.
  fn rbsp(mut self) -> Vec<u8> {
    self.0.push(true);
    while self.0.len() % 8 != 0 {
      self.0.push(false);
    }
    self
      .0
      .chunks(8)
      .map(|byte| byte.iter().fold(0, |acc, &bit| (acc << 1) | u8::from(bit)))
      .collect()
  }
}

/// A NAL unit of `header` and `rbsp`, an emulation prevention byte after
/// every two zeros a byte of 3 or less follows.
fn escaped(header: &[u8], rbsp: &[u8]) -> Vec<u8> {
  let mut out = header.to_vec();
  let mut zeros = 0;
  for &byte in rbsp {
    if zeros >= 2 && byte <= 3 {
      out.push(3);
      zeros = 0;
    }
    out.push(byte);
    zeros = if byte == 0 { zeros + 1 } else { 0 };
  }
  out
}

/// `units`, each behind a 4-byte start code.
fn start_coded(units: &[&[u8]]) -> Vec<u8> {
  units
    .iter()
    .flat_map(|unit| [&[0_u8, 0, 0, 1][..], unit].concat())
    .collect()
}

/// A unit of `header` and as many bytes of 0x11 after it as make `len`.
fn sized(header: &[u8], len: usize) -> Vec<u8> {
  let mut unit = header.to_vec();
  unit.resize(len, 0x11);
  unit
}

/// `row` restated: of `codec`, stating `config`, of the codec tag `tag`
/// and the pixel format `format` where given.
fn restated(
  row: &Described,
  codec: ffmpeg_next::ffi::AVCodecID,
  config: &[u8],
  tag: Option<&[u8; 4]>,
  format: Option<i32>,
) -> Described {
  restated_profile(row, codec, config, (tag, format, None))
}

/// [`restated`], of the profile `profile` where given.
fn restated_profile(
  row: &Described,
  codec: ffmpeg_next::ffi::AVCodecID,
  config: &[u8],
  (tag, format, profile): (Option<&[u8; 4]>, Option<i32>, Option<i32>),
) -> Described {
  let index = row.side_data().stream_index();
  let mut parameters = row.side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
  // writes; `codec_id` is written a value of its own enum, the tag and the
  // format plain integers.
  unsafe {
    let par = parameters.as_mut_ptr();
    (*par).codec_id = codec;
    if let Some(tag) = tag {
      (*par).codec_tag = u32::from_le_bytes(*tag);
    }
    if let Some(format) = format {
      core::ptr::addr_of_mut!((*par).format).write(format);
    }
    if let Some(profile) = profile {
      (*par).profile = profile;
    }
    // An HEVC, AV1, VP9 or VVC track states its matrix coefficients, BT.709,
    // where it states none: FLV's reader takes an absent one as RGB, which
    // FLV is refused for (L143).
    use ffmpeg_next::ffi::{AVCodecID as Id, AVColorSpace as Space};
    if matches!(
      codec,
      Id::AV_CODEC_ID_HEVC | Id::AV_CODEC_ID_AV1 | Id::AV_CODEC_ID_VP9 | Id::AV_CODEC_ID_VVC
    ) && (*par).color_space == Space::AVCOL_SPC_UNSPECIFIED
    {
      (*par).color_space = Space::AVCOL_SPC_BT709;
    }
  }
  let ticket = CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  let id = CodecId::from_raw(codec as i32);
  let params = match row.params() {
    TrackParams::Video(params) => {
      TrackParams::Video(mediaencode::mediaspine::demuxer::VideoTrackParams::new(
        id,
        params.width(),
        params.height(),
        params.pixel_format().clone(),
        params.frame_rate(),
      ))
    }
    other => other.duplicate(),
  };
  TrackDescription::new(row.timebase(), params, ticket)
    .expect("a timed track")
    .with_extradata(Some(bytes_of(config)))
    .with_language(row.language().cloned())
    .with_disposition(row.disposition())
}

/// The containers a configuration law runs in, and their extensions.
fn mp4_and_flv() -> Vec<(ContainerName, &'static str)> {
  vec![
    (ContainerName::MP4, "mp4"),
    (ContainerName::new("flv"), "flv"),
  ]
}

/// A configuration law in each of `containers`, of `cases` — each a
/// configuration, and whether the container refuses it. At open, a track
/// `track` makes stating it: refused by name, nothing written; or taken,
/// `frames` written and the file finished. As new extradata, where
/// `packets`: after a track stating `base` opens, the first frame bringing
/// it refused, handed back untouched, or taken; the frames written and the
/// file finished either way.
fn configuration_law(
  corpus: &Corpus,
  law: &str,
  containers: &[(ContainerName, &str)],
  track: &dyn Fn(&[u8]) -> Described,
  (frames, base, packets): (&[Video], &[u8], bool),
  cases: &[(&str, Vec<u8>, bool)],
) {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let write = |muxer: &mut FfmpegOwnedMuxer<File>, frames: &[Video], what: &str| {
    for frame in frames {
      muxer
        .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone()))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{what}: a frame: {error:?}"));
    }
  };
  for (container, extension) in containers {
    for (index, (name, config, refused)) in cases.iter().enumerate() {
      let what = format!("{law} {name}, {extension}");
      let target = output(corpus, &format!("{law}-{index}.{extension}"));
      let opened = FfmpegOwnedMuxer::open(
        File::create(&target).expect("create"),
        container.clone(),
        vec![track(config)],
        &[],
        PacketLimits::default(),
      );
      if *refused {
        assert!(
          matches!(opened, Err(MuxOpenError::ConfigurationInvalid { .. })),
          "{what}: {:?}",
          opened.map(drop)
        );
        assert_eq!(
          std::fs::metadata(&target).expect("the file").len(),
          0,
          "{what}: nothing written"
        );
      } else {
        let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{what}: {error:?}"));
        write(&mut muxer, frames, &what);
        muxer
          .finish()
          .unwrap_or_else(|error| panic!("{what}: {error:?}"));
      }
      if !packets {
        continue;
      }
      let target = output(corpus, &format!("{law}-{index}-new.{extension}"));
      let mut muxer = muxer_into(&target, container.clone(), vec![track(base)]);
      let mut first = frames[0].clone();
      first
        .extra_mut()
        .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, config)]);
      let offered = VideoTrackPacket::new(TrackIndex::new(0), first);
      if *refused {
        let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
        assert_eq!(refusal, payload(PayloadRule::NewExtradata), "{what}, new");
        untouched!(offered, back);
        write(&mut muxer, frames, &what);
      } else {
        muxer
          .write_video(offered)
          .map_err(|error| error.map_packet(drop))
          .unwrap_or_else(|error| panic!("{what}, new: {error:?}"));
        write(&mut muxer, &frames[1..], &what);
      }
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{what}, new: {error:?}"));
    }
  }
}

/// The H.264 laws' fixture: the corpus's H.264 track, its first three
/// frames rewritten from length prefixes to start codes, and its SPS and
/// PPS read off its `avcC`.
fn h264_fixture(corpus: &Corpus) -> (Described, Vec<Video>, Vec<u8>, Vec<u8>) {
  h264_fixture_of(&corpus.multi_track_mkv())
}

/// [`h264_fixture`], of the H.264 source `path`.
fn h264_fixture_of(path: &Path) -> (Described, Vec<Video>, Vec<u8>, Vec<u8>) {
  let (mut table, packets) = first_track(path, TrackKind::Video, 3);
  let row = table.remove(0);
  let record = stream_extradata_of(&row);
  assert_eq!(
    (record[0], record[5] & 0x1F),
    (1, 1),
    "the premise: an avcC of one SPS"
  );
  let sps_len = usize::from(u16::from_be_bytes([record[6], record[7]]));
  let sps = record[8..8 + sps_len].to_vec();
  let at = 8 + sps_len;
  assert_eq!(record[at], 1, "the premise: one PPS");
  let pps_len = usize::from(u16::from_be_bytes([record[at + 1], record[at + 2]]));
  let pps = record[at + 3..at + 3 + pps_len].to_vec();
  let frames = packets
    .iter()
    .map(|packet| {
      let frame = video_of(packet);
      let mut bytes = Vec::new();
      let mut rest = frame.data().as_ref();
      while rest.len() >= 4 {
        let len = u32::from_be_bytes([rest[0], rest[1], rest[2], rest[3]]) as usize;
        bytes.extend_from_slice(&[0, 0, 0, 1]);
        bytes.extend_from_slice(&rest[4..4 + len]);
        rest = &rest[4 + len..];
      }
      video_holding(&frame, &bytes)
    })
    .collect();
  (row, frames, sps, pps)
}

/// An H.264 law: `cases` against `ff_isom_write_avcc`, in MP4 and FLV, at
/// open and as new extradata after a track stating one SPS and one PPS.
fn avcc_law(law: &str, cases: &dyn Fn(&[u8], &[u8]) -> Vec<(&'static str, Vec<u8>, bool)>) {
  avcc_law_of(law, true, cases);
}

/// [`avcc_law`], on the packet road where `packets`.
fn avcc_law_of(
  law: &str,
  packets: bool,
  cases: &dyn Fn(&[u8], &[u8]) -> Vec<(&'static str, Vec<u8>, bool)>,
) {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let base = start_coded(&[&sps, &pps]);
  let track = |config: &[u8]| {
    restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
      config,
      None,
      None,
    )
  };
  configuration_law(
    &corpus,
    law,
    &mp4_and_flv(),
    &track,
    (&frames, &base, packets),
    &cases(&sps, &pps),
  );
}

/// `count` copies of `unit`.
fn copies(unit: &[u8], count: usize) -> Vec<&[u8]> {
  vec![unit; count]
}

/// **L114a — an H.264 configuration of fewer than 7 bytes is refused**
/// (`avc.c` 39–40; `movenc.c` 1584–1593; `flvenc.c` 897): `ff_isom_write_avcc`
/// refuses it, of either form, and MP4 and FLV, ignoring the answer, leave
/// the `avcC` or the sequence header empty — at open, nothing written, and
/// as new extradata, the packet handed back; an `avcC` of 7 bytes, written
/// as it is, taken. MP4's packet road refuses an `avcC` after an Annex B
/// configuration for its form, beside.
///
/// PLANT: the length unjudged opens, and takes FLV's packet.
#[test]
fn l114a_an_h264_configuration_of_fewer_than_7_bytes_is_refused() {
  avcc_law_of("l114a-avcc", false, &|sps, _| {
    vec![
      (
        "an avcC of six bytes",
        vec![1, sps[1], 0, 0x1F, 0xFF, 0xE1],
        true,
      ),
      (
        "an avcC of seven bytes",
        vec![1, sps[1], 0, 0x1F, 0xFF, 0xE1, 0],
        false,
      ),
    ]
  });
  avcc_law("l114a", &|sps, pps| {
    vec![
      (
        "six bytes of a start code",
        vec![0, 0, 0, 1, 0x67, sps[1]],
        true,
      ),
      ("an SPS and a PPS", start_coded(&[sps, pps]), false),
    ]
  });
}

/// **L114b — a 32nd SPS is refused** (`avc.c` 75–78): H.264 numbers 32
/// sequence parameter sets, and `ff_isom_write_avcc` refuses the 32nd of
/// an Annex B configuration; 31 taken.
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l114b_an_h264_configuration_of_32_spss_is_refused() {
  avcc_law("l114b", &|sps, pps| {
    vec![
      (
        "32 SPSs",
        start_coded(&[copies(sps, 32), vec![pps]].concat()),
        true,
      ),
      (
        "31 SPSs",
        start_coded(&[copies(sps, 31), vec![pps]].concat()),
        false,
      ),
    ]
  });
}

/// **L114c — a 256th PPS is refused** (`avc.c` 83–86): H.264 numbers 256
/// picture parameter sets; 255 taken.
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l114c_an_h264_configuration_of_256_ppss_is_refused() {
  avcc_law("l114c", &|sps, pps| {
    vec![
      (
        "256 PPSs",
        start_coded(&[vec![sps], copies(pps, 256)].concat()),
        true,
      ),
      (
        "255 PPSs",
        start_coded(&[vec![sps], copies(pps, 255)].concat()),
        false,
      ),
    ]
  });
}

/// **L114d — a 256th SPS extension is refused** (`avc.c` 91–94); 255
/// taken.
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l114d_an_h264_configuration_of_256_sps_extensions_is_refused() {
  avcc_law("l114d", &|sps, pps| {
    let extension: &[u8] = &[0x6D, 0x80];
    vec![
      (
        "256 extensions",
        start_coded(&[vec![sps, pps], copies(extension, 256)].concat()),
        true,
      ),
      (
        "255 extensions",
        start_coded(&[vec![sps, pps], copies(extension, 255)].concat()),
        false,
      ),
    ]
  });
}

/// **L114e — an SPS past 65 535 bytes is refused** (`avc.c` 75–78): its
/// length is written in 16 bits, and `ff_isom_write_avcc` refuses it; one
/// of 65 535 taken.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l114e_an_h264_sps_past_65_535_bytes_is_refused() {
  avcc_law("l114e", &|sps, pps| {
    vec![
      (
        "an SPS of 65 536 bytes",
        start_coded(&[&sized(&sps[..4], 65_536), pps]),
        true,
      ),
      (
        "an SPS of 65 535 bytes",
        start_coded(&[&sized(&sps[..4], 65_535), pps]),
        false,
      ),
    ]
  });
}

/// **L114f — a PPS past 65 535 bytes is refused** (`avc.c` 83–86).
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l114f_an_h264_pps_past_65_535_bytes_is_refused() {
  avcc_law("l114f", &|sps, pps| {
    vec![
      (
        "a PPS of 65 536 bytes",
        start_coded(&[sps, &sized(&pps[..1], 65_536)]),
        true,
      ),
      (
        "a PPS of 65 535 bytes",
        start_coded(&[sps, &sized(&pps[..1], 65_535)]),
        false,
      ),
    ]
  });
}

/// **L114g — an SPS extension past 65 535 bytes is refused** (`avc.c`
/// 91–94).
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l114g_an_h264_sps_extension_past_65_535_bytes_is_refused() {
  avcc_law("l114g", &|sps, pps| {
    vec![
      (
        "an extension of 65 536 bytes",
        start_coded(&[sps, pps, &sized(&[0x6D], 65_536)]),
        true,
      ),
      (
        "an extension of 65 535 bytes",
        start_coded(&[sps, pps, &sized(&[0x6D], 65_535)]),
        false,
      ),
    ]
  });
}

/// **L114h — an H.264 configuration of no SPS is refused** (`avc.c`
/// 106–109): the SPSs with their lengths fewer than 6 bytes — none, or
/// one of three; one of four taken.
///
/// PLANT: the SPSs unjudged opens, and takes the packet.
#[test]
fn l114h_an_h264_configuration_of_no_sps_is_refused() {
  avcc_law("l114h", &|sps, pps| {
    vec![
      ("no SPS", start_coded(&[pps, pps]), true),
      (
        "an SPS of three bytes",
        start_coded(&[&sps[..3], pps]),
        true,
      ),
      (
        "an SPS of four bytes",
        start_coded(&[&sps[..4], pps]),
        false,
      ),
    ]
  });
}

/// **L114i — an H.264 configuration of no PPS is refused** (`avc.c`
/// 106–109): its PPS may come in band, and `ff_isom_write_avcc` refuses
/// the configuration.
///
/// PLANT: the PPS unjudged opens, and takes the packet.
#[test]
fn l114i_an_h264_configuration_of_no_pps_is_refused() {
  avcc_law("l114i", &|sps, pps| {
    vec![
      ("no PPS", start_coded(&[sps, sps]), true),
      ("an SPS and a PPS", start_coded(&[sps, pps]), false),
    ]
  });
}

/// An HEVC NAL unit header: its type, its layer, a temporal id of zero.
fn hevc_header(kind: u8, layer: u8) -> [u8; 2] {
  ((u16::from(kind) << 9) | (u16::from(layer) << 3) | 1).to_be_bytes()
}

/// A general profile, tier and level: Main, level 3.1.
fn hevc_general_ptl(syntax: Syntax) -> Syntax {
  syntax
    .u(0, 2)
    .u(0, 1)
    .u(1, 5)
    .u(0x6000_0000, 32)
    .u(0x9000_0000_0000, 48)
    .u(93, 8)
}

/// An HEVC VPS `id` of one layer, or of two whose second, `alpha`, its
/// extension names an auxiliary alpha layer.
fn hevc_vps(id: u8, alpha: Option<u8>) -> Vec<u8> {
  let syntax = Syntax::default()
    .u(u64::from(id), 4)
    .u(1, 1)
    .u(1, 1)
    .u(u64::from(alpha.is_some()), 6)
    .u(0, 3)
    .u(1, 1)
    .u(0xFFFF, 16);
  let syntax = hevc_general_ptl(syntax)
    .u(1, 1)
    .ue(4)
    .ue(0)
    .ue(0)
    .u(0, 6)
    .ue(0)
    .u(0, 1);
  let syntax = match alpha {
    None => syntax.u(0, 1),
    Some(layer) => syntax
      .u(1, 1)
      .aligned()
      .u(93, 8)
      .u(0, 1)
      .u(0x1000, 16)
      .u(0, 3)
      .u(1, 1)
      .u(u64::from(layer), 6)
      .u(1, 1),
  };
  escaped(&hevc_header(32, 0), &syntax.rbsp())
}

/// An HEVC SPS of the base layer, or of `layer` as its VPS `vps`'s
/// multilayer extension, of `short_term` short-term reference picture
/// sets and `long_term` long-term reference pictures where any.
fn hevc_sps(layer: u8, vps: u8, short_term: u32, long_term: Option<u32>) -> Vec<u8> {
  let mut syntax = Syntax::default().u(u64::from(vps), 4);
  if layer == 0 {
    syntax = hevc_general_ptl(syntax.u(0, 3).u(1, 1))
      .ue(0)
      .ue(1)
      .ue(64)
      .ue(64)
      .u(0, 1)
      .ue(0)
      .ue(0);
  } else {
    syntax = syntax.u(7, 3).ue(1).u(0, 1);
  }
  syntax = syntax.ue(4);
  if layer == 0 {
    syntax = syntax.u(1, 1).ue(4).ue(0).ue(0);
  }
  syntax = syntax
    .ue(0)
    .ue(1)
    .ue(0)
    .ue(1)
    .ue(0)
    .ue(0)
    .u(0, 4)
    .ue(short_term);
  for index in 0..short_term {
    if index > 0 {
      syntax = syntax.u(0, 1);
    }
    syntax = syntax.ue(1).ue(0).ue(0).u(1, 1);
  }
  syntax = match long_term {
    None => syntax.u(0, 1),
    Some(count) => {
      let mut syntax = syntax.u(1, 1).ue(count);
      for _ in 0..count {
        syntax = syntax.u(0, 8).u(1, 1);
      }
      syntax
    }
  };
  escaped(&hevc_header(33, layer), &syntax.u(0, 4).rbsp())
}

/// An HEVC PPS.
fn hevc_pps() -> Vec<u8> {
  let syntax = Syntax::default()
    .ue(0)
    .ue(0)
    .u(0, 7)
    .ue(0)
    .ue(0)
    .ue(0)
    .u(0, 3)
    .ue(0)
    .ue(0)
    .u(0, 10);
  escaped(&hevc_header(34, 0), &syntax.rbsp())
}

/// An `hvcC` of `arrays`, each its NAL unit type and units.
fn hvcc_record(arrays: &[(u8, Vec<Vec<u8>>)]) -> Vec<u8> {
  let mut record = vec![
    1, 0x01, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 93, 0xF0, 0x00, 0xFC, 0xFD, 0xF8, 0xF8, 0x00,
    0x00, 0x0F,
  ];
  record.push(u8::try_from(arrays.len()).expect("arrays"));
  for (kind, units) in arrays {
    record.push(0x80 | kind);
    record.extend_from_slice(&u16::try_from(units.len()).expect("count").to_be_bytes());
    for unit in units {
      record.extend_from_slice(&u16::try_from(unit.len()).expect("length").to_be_bytes());
      record.extend_from_slice(unit);
    }
  }
  record
}

/// A video track recoded to `codec`, of `tag` where given, of the corpus's
/// H.264 track; its three frames holding `frame` instead, in their times.
fn recoded_fixture(corpus: &Corpus, frame: &[u8]) -> (Described, Vec<Video>) {
  let (row, frames, ..) = h264_fixture(corpus);
  let frames = frames
    .iter()
    .map(|video| video_holding(video, frame))
    .collect();
  (row, frames)
}

/// A configuration law over the corpus's H.264 track recoded to `codec`,
/// of the codec tag `tag` where given, its frames holding `frame`.
fn recoded_law(
  corpus: &Corpus,
  law: &str,
  containers: &[(ContainerName, &str)],
  (codec, tag, frame): (ffmpeg_next::ffi::AVCodecID, Option<&[u8; 4]>, &[u8]),
  (base, packets): (&[u8], bool),
  cases: &[(&str, Vec<u8>, bool)],
) {
  let (row, frames) = recoded_fixture(corpus, frame);
  let track = |config: &[u8]| restated(&row, codec, config, tag, None);
  configuration_law(
    corpus,
    law,
    containers,
    &track,
    (&frames, base, packets),
    cases,
  );
}

/// The HEVC laws' frame: an IDR slice, Annex B.
fn hevc_slice() -> Vec<u8> {
  start_coded(&[&escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42])])
}

/// An HEVC law: `cases` against `ff_isom_write_hvcc` in `containers`, of
/// the tag `tag` where given, after a track stating `base` on the packet
/// road where `packets`.
fn hvcc_law(
  law: &str,
  containers: &[(ContainerName, &str)],
  tag: Option<&[u8; 4]>,
  (base, packets): (&[u8], bool),
  cases: &[(&str, Vec<u8>, bool)],
) {
  let Some(corpus) = Corpus::new() else { return };
  recoded_law(
    &corpus,
    law,
    containers,
    (
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
      tag,
      &hevc_slice(),
    ),
    (base, packets),
    cases,
  );
}

/// The HEVC laws' parameter sets: a VPS, an SPS and a PPS, Annex B.
fn hevc_base() -> Vec<u8> {
  start_coded(&[&hevc_vps(0, None), &hevc_sps(0, 0, 1, None), &hevc_pps()])
}

/// The HEVC laws' record of `vps`, `sps` and `pps` units.
fn hevc_record(vps: usize, sps: usize, pps: usize) -> Vec<u8> {
  hvcc_record(&[
    (32, vec![hevc_vps(0, None); vps]),
    (33, vec![hevc_sps(0, 0, 1, None); sps]),
    (34, vec![hevc_pps(); pps]),
  ])
}

fn matroska() -> Vec<(ContainerName, &'static str)> {
  vec![(ContainerName::MATROSKA, "mkv")]
}

/// **L115a — an HEVC configuration of fewer than 6 bytes is refused**
/// (`hevc.c` 1300–1302; `movenc.c` 1639–1652; `flvenc.c` 889), whatever it
/// holds — a unit of one byte, no unit, a start code alone, of 4 bytes or
/// 3, one and a byte — at open and as new extradata, in MP4, under `hvc1`
/// too, and in FLV, whose track's records are this muxer's: `hvcC`'s writer
/// refuses it unread, though the pure layer makes a record of no array of
/// a configuration of no unit, so that none is made of it (review 2, 12).
/// One of 6 bytes and no unit is FFmpeg's `hvcC` of no array: taken at
/// open, and in FLV as new extradata, which MP4 refuses as one that
/// changes how the packets after it are written (L43). Matroska's header
/// answers the writer's refusal itself, nothing written, and ignores a
/// packet's (`mkv_check_new_extra_data`, `matroskaenc.c` 3114–3118). One
/// of its parameter sets taken.
///
/// PLANT: the length unjudged opens, and takes FLV's packet; FLV's record
/// made of a configuration under 6 bytes, at open and of a packet's.
#[test]
fn l115a_an_hevc_configuration_of_fewer_than_6_bytes_is_refused() {
  use ffmpeg_next::ffi::{AVCodecID::AV_CODEC_ID_HEVC as HEVC, AVPacketSideDataType as T};
  let short = [
    ("five bytes", vec![0, 0, 0, 1, 0x40]),
    ("five bytes of no unit", vec![0, 0, 0, 1, 0]),
    ("a start code", vec![0, 0, 0, 1]),
    ("a short start code", vec![0, 0, 1]),
    ("a start code and a byte", vec![0, 0, 1, 9]),
  ];
  let six = ("six bytes of no unit", vec![0, 0, 0, 1, 0, 0]);
  let mut cases: Vec<_> = short
    .iter()
    .map(|(name, config)| (*name, config.clone(), true))
    .collect();
  cases.push(("its parameter sets", hevc_base(), false));
  hvcc_law("l115a", &mp4_and_flv(), None, (&hevc_base(), true), &cases);
  hvcc_law(
    "l115a-hvc1",
    &[(ContainerName::MP4, "mp4")],
    Some(b"hvc1"),
    (&hevc_base(), true),
    &cases,
  );
  let six = [(six.0, six.1, false)];
  hvcc_law(
    "l115a-six",
    &[(ContainerName::new("flv"), "flv")],
    None,
    (&hevc_base(), true),
    &six,
  );
  hvcc_law(
    "l115a-six-open",
    &[
      (ContainerName::MP4, "mp4"),
      (ContainerName::MATROSKA, "mkv"),
    ],
    None,
    (&hevc_base(), false),
    &six,
  );
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames) = recoded_fixture(&corpus, &hevc_slice());
  let track = |config: &[u8]| restated(&row, HEVC, config, None, None);
  for (index, (name, config)) in short.iter().enumerate() {
    let what = format!("l115a {name}, mkv");
    let opened = opened_in(
      &corpus,
      &format!("l115a-{index}.mkv"),
      "matroska",
      vec![track(config)],
    );
    assert!(
      matches!(&opened, Err(MuxOpenError::Fault(fault)) if fault.stage() == MuxStage::Header),
      "{what}: {opened:?}"
    );
    let target = output(&corpus, &format!("l115a-{index}-new.mkv"));
    let mut muxer = muxer_into(&target, ContainerName::MATROSKA, vec![track(&hevc_base())]);
    for (at, frame) in frames.iter().enumerate() {
      let mut frame = frame.clone();
      if at == 0 {
        frame
          .extra_mut()
          .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, config)]);
      }
      muxer
        .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{what}, new: {error:?}"));
    }
    muxer
      .finish()
      .unwrap_or_else(|error| panic!("{what}, new: {error:?}"));
  }
}

/// **L115b — an `hvcC` of fewer than 23 bytes is refused** (`hevc.c`
/// 1302–1303): its fixed fields alone take 23.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l115b_an_hvcc_of_fewer_than_23_bytes_is_refused() {
  let record = hevc_record(1, 1, 1);
  hvcc_law(
    "l115b",
    &mp4_and_flv(),
    None,
    (&record, true),
    &[
      ("22 bytes", record[..22].to_vec(), true),
      ("the record", record.clone(), false),
    ],
  );
}

/// **L115c — an `hvcC` whose unit runs past it is refused**, in Matroska
/// too (`hevc.c` 1339–1341): `ff_isom_write_hvcc` answers success having
/// written nothing, and Matroska writes the track of no configuration.
///
/// PLANT: the record's walk unjudged opens, and takes the packet.
#[test]
fn l115c_an_hvcc_whose_unit_runs_past_it_is_refused_in_matroska_too() {
  let record = hevc_record(1, 1, 1);
  let cases = [
    (
      "cut a byte short",
      record[..record.len() - 1].to_vec(),
      true,
    ),
    ("the record", record.clone(), false),
  ];
  hvcc_law("l115c", &mp4_and_flv(), None, (&record, true), &cases);
  hvcc_law("l115c-mkv", &matroska(), None, (&record, false), &cases);
}

/// **L115d — an `hvcC` array of 65 536 units is refused** (`hevc.c`
/// 875–876): the record counts each in 16 bits; 65 535 taken.
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l115d_an_hvcc_array_of_65_536_units_is_refused() {
  let seis = |count: usize| {
    hvcc_record(&[
      (32, vec![hevc_vps(0, None)]),
      (33, vec![hevc_sps(0, 0, 1, None)]),
      (34, vec![hevc_pps()]),
      (39, vec![Vec::new(); count.min(65_535)]),
      (39, vec![Vec::new(); count.saturating_sub(65_535)]),
    ])
  };
  hvcc_law(
    "l115d",
    &mp4_and_flv(),
    None,
    (&hevc_record(1, 1, 1), true),
    &[
      ("65 536 SEIs", seis(65_536), true),
      ("65 535 SEIs", seis(65_535), false),
    ],
  );
}

/// **L115e — MP4's `hvc1` refuses a configuration of no VPS, or of more
/// than 16** (`hevc.c` 1146–1149; `movenc.c` 1645): its arrays are
/// complete, and the writer holds them to it; FLV's are not, and take
/// none.
///
/// PLANT: the completeness unjudged opens, and takes the packet.
#[test]
fn l115e_mp4s_hvc1_refuses_a_configuration_of_no_vps_or_17() {
  let cases = |refused: bool| {
    vec![
      ("no VPS", hevc_record(0, 1, 1), refused),
      ("17 VPSs", hevc_record(17, 1, 1), refused),
      ("16 VPSs", hevc_record(16, 1, 1), false),
    ]
  };
  let mp4 = vec![(ContainerName::MP4, "mp4")];
  hvcc_law(
    "l115e",
    &mp4,
    Some(b"hvc1"),
    (&hevc_record(1, 1, 1), true),
    &cases(true),
  );
  hvcc_law(
    "l115e-hev1",
    &mp4,
    Some(b"hev1"),
    (&hevc_record(1, 1, 1), true),
    &cases(false),
  );
  let flv = vec![(ContainerName::new("flv"), "flv")];
  hvcc_law(
    "l115e-flv",
    &flv,
    None,
    (&hevc_record(1, 1, 1), true),
    &cases(false),
  );
}

/// **L115f — MP4's `hvc1` refuses a configuration of no SPS or PPS, or of
/// more than 16 SPSs or 64 PPSs** (`hevc.c` 1150–1153).
///
/// PLANT: the completeness unjudged opens, and takes the packet.
#[test]
fn l115f_mp4s_hvc1_refuses_no_sps_or_pps_or_too_many() {
  hvcc_law(
    "l115f",
    &[(ContainerName::MP4, "mp4")],
    Some(b"hvc1"),
    (&hevc_record(1, 1, 1), true),
    &[
      ("no SPS", hevc_record(1, 0, 1), true),
      ("17 SPSs", hevc_record(1, 17, 1), true),
      ("16 SPSs", hevc_record(1, 16, 1), false),
      ("no PPS", hevc_record(1, 1, 0), true),
      ("65 PPSs", hevc_record(1, 1, 65), true),
      ("64 PPSs", hevc_record(1, 1, 64), false),
    ],
  );
}

/// **L115g — an HEVC configuration of neither form is refused** (`hevc.c`
/// 1347–1350): neither an `hvcC` of version 1 nor Annex B.
///
/// PLANT: the form unjudged opens, and takes the packet.
#[test]
fn l115g_an_hevc_configuration_of_neither_form_is_refused() {
  let record = hevc_record(1, 1, 1);
  let mut other = record.clone();
  other[0] = 2;
  hvcc_law(
    "l115g",
    &mp4_and_flv(),
    None,
    (&record, true),
    &[
      ("of version 2", other, true),
      ("the record", record.clone(), false),
    ],
  );
}

/// **L115h — an HEVC unit past 65 535 bytes is refused**, in Matroska too
/// (`hevc.c` 879–881, 1187–1197): written with its length cut to 16 bits,
/// success answered; one of 65 535 taken.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l115h_an_hevc_unit_past_65_535_bytes_is_refused_in_matroska_too() {
  let with = |len: usize| {
    start_coded(&[
      &hevc_vps(0, None),
      &hevc_sps(0, 0, 1, None),
      &hevc_pps(),
      &sized(&hevc_header(39, 0), len),
    ])
  };
  let cases = [
    ("an SEI of 65 536 bytes", with(65_536), true),
    ("an SEI of 65 535 bytes", with(65_535), false),
  ];
  hvcc_law("l115h", &mp4_and_flv(), None, (&hevc_base(), true), &cases);
  hvcc_law(
    "l115h-mkv",
    &matroska(),
    None,
    (&hevc_base(), false),
    &cases,
  );
}

/// **L115i — an alpha layer's SPS whose VPS the configuration holds not
/// earlier is refused** (`hevc.c` 630–643, 418–440): a VPS extension
/// naming an auxiliary alpha layer keeps that layer's parameter sets, and
/// a multilayer SPS of a VPS the record holds not is refused.
///
/// PLANT: the VPS's lookup unjudged opens, and takes the packet.
#[test]
fn l115i_an_alpha_layers_sps_of_no_vps_is_refused() {
  let with = |vps: u8| {
    start_coded(&[
      &hevc_vps(0, Some(1)),
      &hevc_sps(0, 0, 1, None),
      &hevc_sps(1, vps, 0, None),
      &hevc_pps(),
    ])
  };
  hvcc_law(
    "l115i",
    &mp4_and_flv(),
    None,
    (&hevc_base(), true),
    &[("of VPS 1", with(1), true), ("of VPS 0", with(0), false)],
  );
}

/// L115j's configuration: a VPS, an SPS of `count` long-term reference
/// pictures, and a PPS, Annex B.
fn long_term_pictures(count: u32) -> Vec<u8> {
  start_coded(&[
    &hevc_vps(0, None),
    &hevc_sps(0, 0, 1, Some(count)),
    &hevc_pps(),
  ])
}

/// **L115j — an HEVC SPS of 32 long-term reference pictures is taken where
/// the record is this muxer's** (findit-studio/mediaio#94). The standard
/// allows 32 (H.265 7.4.3.2.1), libavcodec reads 32 (`hevc/ps.c`
/// 1522–1528), and the pure layer makes its record. `ff_isom_write_hvcc`
/// refuses more than 31 only as it parses an Annex B configuration's SPS
/// (`hevc.c` 749–751); handed a record, it parses no parameter set
/// (917–919). So MP4 — under `hev1` and `hvc1` — FLV and Matroska take it,
/// at open and as a packet's new extradata, and finish the file, as they
/// take 31. Where libavformat converts, MP4 and FLV refuse it
/// (`l115j_where_libavformat_converts_mp4_and_flv_refuse_it`).
///
/// PLANT: the record judged of the stated Annex B, as the conversion
/// reads it: MP4 and FLV refuse 32 at open.
#[test]
fn l115j_an_hevc_sps_of_32_long_term_pictures_is_taken_where_the_record_is_this_muxers() {
  let cases = [
    ("32", long_term_pictures(32), false),
    ("31", long_term_pictures(31), false),
  ];
  hvcc_law(
    "l115j",
    &[mp4_and_flv(), matroska()].concat(),
    None,
    (&hevc_base(), true),
    &cases,
  );
  hvcc_law(
    "l115j-hvc1",
    &[(ContainerName::MP4, "mp4")],
    Some(b"hvc1"),
    (&hevc_base(), true),
    &cases,
  );
}

/// **L115j, where libavformat converts** — the open's hook leaving it the
/// conversion of the Annex B its caller states: MP4 and FLV refuse the SPS
/// of 32 long-term reference pictures by name, of which its writer would
/// write the record empty (`hevc.c` 749–751), nothing written; 31 taken,
/// and the file finished.
///
/// PLANT: the track's records judged this muxer's whatever the hook: 32
/// opens, and its `hvcC` is written empty.
#[cfg(feature = "test-support")]
#[test]
fn l115j_where_libavformat_converts_mp4_and_flv_refuse_it() {
  use ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC as HEVC;
  let Some(corpus) = Corpus::new() else { return };
  let slice = start_coded(&[&escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42])]);
  let (row, frames) = recoded_fixture(&corpus, &slice);
  for (container, extension) in mp4_and_flv() {
    for (count, refused) in [(32, true), (31, false)] {
      let what = format!("l115j converted {count}, {extension}");
      let target = output(&corpus, &format!("l115j-converted-{count}.{extension}"));
      let opened = FfmpegOwnedMuxer::open_hooked(
        File::create(&target).expect("create"),
        container.clone(),
        vec![restated(&row, HEVC, &long_term_pictures(count), None, None)],
        &[],
        MuxOptions::new(),
        mediaencode_ffmpeg::mux::OpenHooks::default().with_ffmpeg_conversion(),
      );
      if refused {
        assert!(
          matches!(opened, Err(MuxOpenError::ConfigurationInvalid { .. })),
          "{what}: {:?}",
          opened.map(drop)
        );
        assert_eq!(
          std::fs::metadata(&target).expect("the file").len(),
          0,
          "{what}: nothing written"
        );
        continue;
      }
      let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{what}: {error:?}"));
      assert_eq!(
        muxer.records_made(),
        [None],
        "{what}: the premise: the track's records libavformat's"
      );
      for frame in &frames {
        wrote(
          muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
          &what,
        );
      }
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
    }
  }
}

/// **L122 — an HEVC SPS past the standard's cap is refused by name**
/// (findit-studio/mediaio#94; `hevc.c` 714–716): an SPS of 65 short-term
/// reference picture sets, which the standard caps at 64.
/// `ff_isom_write_hvcc` refuses it, its answer ignored, and the `hvcC` was
/// written empty — where libavformat converts, the mirror's parse stops
/// there unrefused, the trust model's boundary (R8). This muxer reads the
/// SPS itself to make the record, and names what it cannot read: refused
/// at open and as new extradata, nothing written; 64 sets taken.
///
/// PLANT: the record's refusal dropped opens on an SPS it did not read.
#[test]
fn l122_an_hevc_sps_past_the_standards_cap_is_refused_by_name() {
  let with =
    |sets: u32| start_coded(&[&hevc_vps(0, None), &hevc_sps(0, 0, sets, None), &hevc_pps()]);
  hvcc_law(
    "l122",
    &mp4_and_flv(),
    None,
    (&hevc_base(), true),
    &[("65 sets", with(65), true), ("64 sets", with(64), false)],
  );
}

/// A VVC NAL unit of `kind`: a VPS or an SPS as H.266 writes one, to the
/// fields a `vvcC` is made of — this muxer makes the record, and refuses a
/// parameter set that ends before them (findit-studio/mediaio#94) — and
/// any other of a byte past its header.
fn vvc_unit(kind: u8) -> Vec<u8> {
  match kind {
    // A VPS of one layer and one sub-layer (7.3.2.3): its id, its layers
    // and sub-layers less one, its layer's id and the alignment's zeros;
    // then its profile, tier and level (7.3.3.1) — the profile and tier,
    // the level, the frame-only and multilayer flags, no constraint
    // information, the alignment's zeros, and no sub-profile.
    14 => {
      let syntax = Syntax::default()
        .u(1, 4)
        .u(0, 6)
        .u(0, 3)
        .u(0, 6)
        .u(0, 5)
        .u(1, 7)
        .u(0, 1)
        .u(51, 8)
        .u(1, 1)
        .u(0, 1)
        .u(0, 1)
        .u(0, 5)
        .u(0, 8);
      escaped(&[0x00, (14 << 3) | 1], &syntax.rbsp())
    }
    15 => vvc_sps_of(64, 64, 0, false),
    _ => vec![0x00, (kind << 3) | 1, 0x80],
  }
}

/// A VVC law: `cases` against `ff_isom_write_vvcc` in `containers`.
fn vvcc_law(
  law: &str,
  containers: &[(ContainerName, &str)],
  (base, packets): (&[u8], bool),
  cases: &[(&str, Vec<u8>, bool)],
) {
  let Some(corpus) = Corpus::new() else { return };
  let frame = start_coded(&[&vvc_unit(8)]);
  recoded_law(
    &corpus,
    law,
    containers,
    (ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VVC, None, &frame),
    (base, packets),
    cases,
  );
}

/// The VVC laws' Annex B configuration: `vps` VPSs, `sps` SPSs, `pps`
/// PPSs.
fn vvc_sets(vps: usize, sps: usize, pps: usize) -> Vec<u8> {
  let (v, s, p) = (vvc_unit(14), vvc_unit(15), vvc_unit(16));
  let mut units = copies(&v, vps);
  units.extend(copies(&s, sps));
  units.extend(copies(&p, pps));
  start_coded(&units)
}

/// **L116a — a VVC configuration of fewer than 6 bytes is refused**
/// (`vvc.c` 875–877; `movenc.c` 1706–1723; `flvenc.c` 891).
///
/// PLANT: the length unjudged opens, and takes FLV's packet.
#[test]
fn l116a_a_vvc_configuration_of_fewer_than_6_bytes_is_refused() {
  vvcc_law(
    "l116a-vvcc",
    &mp4_and_flv(),
    (&vvc_sets(0, 1, 1), false),
    &[
      ("a vvcC of five bytes", vec![0xFF, 0, 0, 0, 0], true),
      ("a vvcC of six bytes", vec![0xFF, 0, 0, 0, 0, 0], false),
    ],
  );
  vvcc_law(
    "l116a",
    &mp4_and_flv(),
    (&vvc_sets(0, 1, 1), true),
    &[
      ("five bytes of a start code", vec![0, 0, 0, 1, 0], true),
      ("an SPS and a PPS", vvc_sets(0, 1, 1), false),
    ],
  );
}

/// **L116b — a VVC configuration of neither form is refused** (`vvc.c`
/// 878–885): neither a `vvcC`, its first five bits set, nor Annex B.
///
/// PLANT: the form unjudged opens, and takes the packet.
#[test]
fn l116b_a_vvc_configuration_of_neither_form_is_refused() {
  let record = vec![0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00];
  vvcc_law(
    "l116b",
    &mp4_and_flv(),
    (&record, true),
    &[
      (
        "a byte before its sets",
        [&[0x02][..], &vvc_sets(0, 1, 1)].concat(),
        true,
      ),
      ("a record", record.clone(), false),
    ],
  );
}

/// **L116c — a VVC configuration of more than 16 VPSs is refused**
/// (`vvc.c` 680–681).
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l116c_a_vvc_configuration_of_17_vpss_is_refused() {
  vvcc_law(
    "l116c",
    &mp4_and_flv(),
    (&vvc_sets(0, 1, 1), true),
    &[
      ("17 VPSs", vvc_sets(17, 1, 1), true),
      ("16 VPSs", vvc_sets(16, 1, 1), false),
    ],
  );
}

/// **L116d — a VVC configuration of no SPS, or of more than 16, is
/// refused** (`vvc.c` 682–683).
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l116d_a_vvc_configuration_of_no_sps_or_17_is_refused() {
  vvcc_law(
    "l116d",
    &mp4_and_flv(),
    (&vvc_sets(0, 1, 1), true),
    &[
      ("no SPS", vvc_sets(1, 0, 1), true),
      ("17 SPSs", vvc_sets(0, 17, 1), true),
      ("16 SPSs", vvc_sets(0, 16, 1), false),
    ],
  );
}

/// **L116e — a VVC configuration of no PPS, or of more than 64, is
/// refused** (`vvc.c` 684–685).
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l116e_a_vvc_configuration_of_no_pps_or_65_is_refused() {
  vvcc_law(
    "l116e",
    &mp4_and_flv(),
    (&vvc_sets(0, 1, 1), true),
    &[
      ("no PPS", vvc_sets(0, 1, 0), true),
      ("65 PPSs", vvc_sets(0, 1, 65), true),
      ("64 PPSs", vvc_sets(0, 1, 64), false),
    ],
  );
}

/// **L116f — a VVC unit past 65 535 bytes is refused**, in Matroska too
/// (`vvc.c` 471, 779–785): written with its length cut to 16 bits,
/// success answered.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l116f_a_vvc_unit_past_65_535_bytes_is_refused_in_matroska_too() {
  let with = |len: usize| {
    start_coded(&[
      &vvc_unit(15),
      &vvc_unit(16),
      &sized(&[0x00, (23 << 3) | 1], len),
    ])
  };
  let cases = [
    ("an SEI of 65 536 bytes", with(65_536), true),
    ("an SEI of 65 535 bytes", with(65_535), false),
  ];
  vvcc_law("l116f", &mp4_and_flv(), (&vvc_sets(0, 1, 1), true), &cases);
  vvcc_law(
    "l116f-mkv",
    &matroska(),
    (&vvc_sets(0, 1, 1), false),
    &cases,
  );
}

/// **L116g — a VVC array of 65 536 units is refused**, in Matroska too
/// (`vvc.c` 460–473): its 16-bit count wraps, the record written
/// otherwise, success answered. New extradata of its size passes the
/// side data's budget, refused first.
///
/// PLANT: the count unjudged opens.
#[test]
fn l116g_a_vvc_array_of_65_536_units_is_refused_in_matroska_too() {
  let with = |count: usize| {
    let (s, p, sei) = (vvc_unit(15), vvc_unit(16), vvc_unit(23));
    start_coded(&[vec![&s[..], &p[..]], copies(&sei, count)].concat())
  };
  let cases = [
    ("65 536 SEIs", with(65_536), true),
    ("65 535 SEIs", with(65_535), false),
  ];
  let containers = [mp4_and_flv(), matroska()].concat();
  vvcc_law("l116g", &containers, (&vvc_sets(0, 1, 1), false), &cases);
}

/// EVC units, each behind its 4-byte length.
fn length_prefixed_units(units: &[&[u8]]) -> Vec<u8> {
  units
    .iter()
    .flat_map(|unit| {
      [
        &u32::try_from(unit.len()).expect("length").to_be_bytes()[..],
        unit,
      ]
      .concat()
    })
    .collect()
}

/// An EVC NAL unit header of `kind`.
fn evc_header(kind: u8) -> [u8; 2] {
  [(kind + 1) << 1, 0]
}

/// An EVC SPS of bit depths `luma` and `chroma` less eight.
fn evc_sps(luma: u32, chroma: u32) -> Vec<u8> {
  let syntax = Syntax::default()
    .ue(0)
    .u(1, 8)
    .u(51, 8)
    .u(0, 32)
    .u(0, 32)
    .ue(1)
    .ue(64)
    .ue(64)
    .ue(luma)
    .ue(chroma)
    .u(0, 1);
  [&evc_header(24)[..], &syntax.rbsp()].concat()
}

/// An EVC law: `cases` against `ff_isom_write_evcc` in MP4.
fn evcc_law(law: &str, packets: bool, cases: &[(&str, Vec<u8>, bool)]) {
  let Some(corpus) = Corpus::new() else { return };
  let frame = length_prefixed_units(&[&[&evc_header(1)[..], &[0x80]].concat()]);
  recoded_law(
    &corpus,
    law,
    &[(ContainerName::MP4, "mp4")],
    (ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_EVC, None, &frame),
    (&evc_base(), packets),
    cases,
  );
}

/// The EVC laws' configuration: an SPS and a PPS.
fn evc_base() -> Vec<u8> {
  length_prefixed_units(&[&evc_sps(2, 2), &[&evc_header(25)[..], &[0x80]].concat()])
}

/// **L117a — an EVC configuration of fewer than 8 bytes is refused**
/// (`evc.c` 293–295; `movenc.c` 1676–1691).
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l117a_an_evc_configuration_of_fewer_than_8_bytes_is_refused() {
  evcc_law(
    "l117a",
    true,
    &[
      ("seven bytes", vec![0, 0, 0, 3, 0x32, 0, 0x80], true),
      ("an SPS and a PPS", evc_base(), false),
    ],
  );
}

/// **L117b — an EVC unit whose header has the forbidden bit or no type is
/// refused** (`evc.c` 312–316; `evc.h` 32–46).
///
/// PLANT: the header unjudged opens, and takes the packet.
#[test]
fn l117b_an_evc_unit_of_the_forbidden_bit_or_no_type_is_refused() {
  evcc_law(
    "l117b",
    true,
    &[
      (
        "the forbidden bit",
        [evc_base(), length_prefixed_units(&[&[0xB2, 0]])].concat(),
        true,
      ),
      (
        "no type",
        [evc_base(), length_prefixed_units(&[&[0, 0]])].concat(),
        true,
      ),
      ("an SPS and a PPS", evc_base(), false),
    ],
  );
}

/// **L117c — an EVC configuration of no SPS, or of more than 16, is
/// refused** (`evc.c` 219–223).
///
/// PLANT: the count unjudged opens, and takes the packet.
#[test]
fn l117c_an_evc_configuration_of_no_sps_or_17_is_refused() {
  let sps = evc_sps(2, 2);
  evcc_law(
    "l117c",
    true,
    &[
      (
        "no SPS",
        length_prefixed_units(&[&[&evc_header(25)[..], &[0x80]].concat()]),
        true,
      ),
      ("17 SPSs", length_prefixed_units(&copies(&sps, 17)), true),
      ("16 SPSs", length_prefixed_units(&copies(&sps, 16)), false),
    ],
  );
}

/// **L117d — an EVC SPS of a bit depth past 14 is refused** (`evc.c`
/// 96–98): the record holds three bits of it, and the writer refuses
/// more than 6.
///
/// PLANT: the depth unjudged opens, and takes the packet.
#[test]
fn l117d_an_evc_sps_of_a_bit_depth_past_14_is_refused() {
  evcc_law(
    "l117d",
    true,
    &[
      ("luma 15", length_prefixed_units(&[&evc_sps(7, 6)]), true),
      ("chroma 15", length_prefixed_units(&[&evc_sps(6, 7)]), true),
      ("14", length_prefixed_units(&[&evc_sps(6, 6)]), false),
    ],
  );
}

/// **L117e — an EVC SPS of a byte is refused** (`evc.c` 67–71): its
/// reader past the unit's header takes fewer than none.
///
/// PLANT: the reader's length unjudged opens, and takes the packet.
#[test]
fn l117e_an_evc_sps_of_a_byte_is_refused() {
  evcc_law(
    "l117e",
    true,
    &[
      (
        "an SPS of a byte",
        [evc_base(), length_prefixed_units(&[&[0x32], &[0x34, 0]])].concat(),
        true,
      ),
      ("an SPS and a PPS", evc_base(), false),
    ],
  );
}

/// **L117f — an EVC unit past 65 535 bytes is refused** (`evc.c` 129–131,
/// 266–271): written with its length cut to 16 bits, success answered.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l117f_an_evc_unit_past_65_535_bytes_is_refused() {
  let with = |len: usize| {
    [
      evc_base(),
      length_prefixed_units(&[&sized(&evc_header(28), len)]),
    ]
    .concat()
  };
  evcc_law(
    "l117f",
    true,
    &[
      ("65 536 bytes", with(65_536), true),
      ("65 535 bytes", with(65_535), false),
    ],
  );
}

/// **L117g — an EVC array of 65 536 units is refused** (`evc.c` 112–131):
/// its 16-bit count wraps. New extradata of its size passes the side
/// data's budget, refused first.
///
/// PLANT: the count unjudged opens.
#[test]
fn l117g_an_evc_array_of_65_536_units_is_refused() {
  let sei = [&evc_header(28)[..], &[0x80]].concat();
  let with = |count: usize| [evc_base(), length_prefixed_units(&copies(&sei, count))].concat();
  evcc_law(
    "l117g",
    false,
    &[
      ("65 536 SEIs", with(65_536), true),
      ("65 535 SEIs", with(65_535), false),
    ],
  );
}

/// An LCEVC unit of `kind` — 29 IDR, 28 non-IDR — of `blocks` and its stop
/// byte.
fn lcevc_unit_of(kind: u8, blocks: &[&[u8]]) -> Vec<u8> {
  let mut unit = vec![0x40 | (kind << 1) | 1, 0xFF];
  for block in blocks {
    unit.extend_from_slice(block);
  }
  unit.push(0x80);
  unit
}

/// LCEVC blocks: a sequence configuration of a byte; a global
/// configuration of resolution type 17, 1280 × 720.
const LCEVC_SEQUENCE: [u8; 2] = [0x20, 0x11];
const LCEVC_GLOBAL: [u8; 3] = [0x41, 17 << 1, 0x40];

/// An additional information block of `len` bytes, its size in a
/// multi-byte count.
fn lcevc_info(len: usize) -> Vec<u8> {
  let mut size = Vec::new();
  let mut left = len;
  loop {
    size.insert(0, u8::try_from(left & 0x7F).expect("seven bits"));
    left >>= 7;
    if left == 0 {
      break;
    }
  }
  let last = size.len() - 1;
  for byte in &mut size[..last] {
    *byte |= 0x80;
  }
  let mut block = vec![0xE5];
  block.extend(size);
  block.resize(block.len() + len, 0x11);
  block
}

/// An LCEVC law: `cases` against `ff_isom_write_lvcc` in MP4.
fn lvcc_law(law: &str, packets: bool, cases: &[(&str, Vec<u8>, bool)]) {
  let Some(corpus) = Corpus::new() else { return };
  let frame = start_coded(&[&lcevc_unit_of(28, &[&[0x23, 0x11, 0x11, 0x11]])]);
  let base = start_coded(&[&lcevc_unit_of(29, &[&LCEVC_SEQUENCE, &LCEVC_GLOBAL])]);
  recoded_law(
    &corpus,
    law,
    &[(ContainerName::MP4, "mp4")],
    (ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_LCEVC, None, &frame),
    (&base, packets),
    cases,
  );
}

/// **L118a — an LCEVC configuration of at most 6 bytes is refused**
/// (`lcevc.c` 281–282; `movenc.c` 1693–1704).
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l118a_an_lcevc_configuration_of_6_bytes_is_refused() {
  lvcc_law(
    "l118a-lvcc",
    false,
    &[
      ("an lvcC of six bytes", vec![1, 0, 0, 0, 0, 0], true),
      ("an lvcC of seven bytes", vec![1, 0, 0, 0, 0, 0, 0], false),
    ],
  );
  lvcc_law(
    "l118a",
    true,
    &[
      (
        "six bytes of a start code",
        vec![0, 0, 0, 1, 0x7B, 0xFF],
        true,
      ),
      (
        "an IDR unit",
        start_coded(&[&lcevc_unit_of(29, &[&LCEVC_SEQUENCE, &LCEVC_GLOBAL])]),
        false,
      ),
    ],
  );
}

/// **L118b — an LCEVC configuration of no IDR or non-IDR unit is
/// refused** (`lcevc.c` 316–319).
///
/// PLANT: the units unjudged opens, and takes the packet.
#[test]
fn l118b_an_lcevc_configuration_of_no_idr_unit_is_refused() {
  lvcc_law(
    "l118b",
    true,
    &[
      (
        "a unit of another type",
        start_coded(&[&lcevc_unit_of(1, &[&LCEVC_SEQUENCE])]),
        true,
      ),
      (
        "a non-IDR unit",
        start_coded(&[&lcevc_unit_of(28, &[&LCEVC_SEQUENCE, &LCEVC_GLOBAL])]),
        false,
      ),
    ],
  );
}

/// **L118c — an LCEVC unit of no sequence or no global configuration is
/// refused** (`lcevc.c` 139–140).
///
/// PLANT: the blocks unjudged opens, and takes the packet.
#[test]
fn l118c_an_lcevc_unit_of_no_sequence_or_global_configuration_is_refused() {
  lvcc_law(
    "l118c",
    true,
    &[
      (
        "no global configuration",
        start_coded(&[&lcevc_unit_of(29, &[&LCEVC_SEQUENCE])]),
        true,
      ),
      (
        "no sequence configuration",
        start_coded(&[&lcevc_unit_of(29, &[&LCEVC_GLOBAL])]),
        true,
      ),
      (
        "both",
        start_coded(&[&lcevc_unit_of(29, &[&LCEVC_SEQUENCE, &LCEVC_GLOBAL])]),
        false,
      ),
    ],
  );
}

/// **L118d — an LCEVC unit written past 65 535 bytes is refused**
/// (`lcevc.c` 141–147): its length written in 16 bits, cut, success
/// answered.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l118d_an_lcevc_unit_past_65_535_bytes_is_refused() {
  // Written: 3 bytes, the sequence block's 2, the global block's 3, and the
  // information block's type byte, its 3 size bytes and its payload.
  let with = |total: usize| {
    start_coded(&[&lcevc_unit_of(
      29,
      &[
        &LCEVC_SEQUENCE,
        &lcevc_info(total - 3 - 2 - 3 - 4),
        &LCEVC_GLOBAL,
      ],
    )])
  };
  lvcc_law(
    "l118d",
    true,
    &[
      ("65 536 bytes", with(65_536), true),
      ("65 535 bytes", with(65_535), false),
    ],
  );
}

/// **L118e — an LCEVC configuration of 65 536 IDR units is refused**
/// (`lcevc.c` 331–334): their count is written in 16 bits. New extradata
/// of its size passes the side data's budget, refused first.
///
/// PLANT: the count unjudged opens.
#[test]
fn l118e_an_lcevc_configuration_of_65_536_idr_units_is_refused() {
  let unit = lcevc_unit_of(29, &[&LCEVC_SEQUENCE, &LCEVC_GLOBAL]);
  lvcc_law(
    "l118e",
    false,
    &[
      ("65 536 units", start_coded(&copies(&unit, 65_536)), true),
      ("65 535 units", start_coded(&copies(&unit, 65_535)), false),
    ],
  );
}

/// A VP9 law: the corpus's VP9 track of the pixel format of `cases`, in
/// MP4 and FLV; the format is the stream's, no packet's.
fn vpcc_law(law: &str, cases: &[(&str, i32, bool)]) {
  let Some(corpus) = Corpus::new() else { return };
  let (mut table, packets) = first_track(&vp9_webm(&corpus), TrackKind::Video, 3);
  let row = table.remove(0);
  let config = stream_extradata_of(&row);
  let frames: Vec<Video> = packets.iter().map(video_of).collect();
  for (name, format, refused) in cases {
    let track = |config: &[u8]| {
      restated(
        &row,
        ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VP9,
        config,
        None,
        Some(*format),
      )
    };
    configuration_law(
      &corpus,
      &format!("{law}-{format}"),
      &mp4_and_flv(),
      &track,
      (&frames, &config, false),
      &[(name, config.clone(), *refused)],
    );
  }
}

/// **L119a — a VP9 track of a pixel format of no descriptor is refused**
/// (`vpcc.c` 59–68, 157–158; `movenc.c` 1628–1637; `flvenc.c` 895): the
/// `vpcC` reads the stream's format whatever its configuration.
///
/// PLANT: the descriptor unjudged opens.
#[test]
fn l119a_a_vp9_track_of_no_pixel_format_is_refused() {
  use ffmpeg_next::ffi::AVPixelFormat as P;
  vpcc_law(
    "l119a",
    &[
      ("no format", P::AV_PIX_FMT_NONE as i32, true),
      ("4:2:0", P::AV_PIX_FMT_YUV420P as i32, false),
    ],
  );
}

/// **L119b — a VP9 track of 4:4:0 is refused** (`vpcc.c` 38–56): VP9's
/// profiles 1 and 3 take it, and the `vpcC` names no such subsampling.
///
/// PLANT: the subsampling unjudged opens.
#[test]
fn l119b_a_vp9_track_of_4_4_0_is_refused() {
  use ffmpeg_next::ffi::AVPixelFormat as P;
  vpcc_law(
    "l119b",
    &[
      ("4:4:0", P::AV_PIX_FMT_YUV440P as i32, true),
      ("4:4:4", P::AV_PIX_FMT_YUV444P as i32, false),
    ],
  );
}

/// **L119c — a VP9 configuration past what `init_get_bits8` takes, read
/// for an unknown profile, is refused** (`vpcc.c` 163–171): at open, and
/// MP4's first sample where the track states none, which MP4 takes as
/// its configuration (`movenc.c` 7024–7041). FLV's packet road writes no
/// sample as a configuration.
///
/// PLANT: the reader's bound unjudged opens, and takes the sample.
#[test]
fn l119c_a_vp9_configuration_past_the_reader_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let (mut table, packets) = first_track(&vp9_webm(&corpus), TrackKind::Video, 1);
  let row = table.remove(0);
  let frame = video_of(&packets[0]);
  // `init_get_bits8` takes 268 435 391 bytes at most.
  let past = 268_435_392;
  let unknown = |config: &[u8]| {
    restated_profile(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VP9,
      config,
      (None, None, Some(-99)),
    )
  };
  let large = vec![0x11_u8; past];
  for (container, extension) in mp4_and_flv() {
    let target = output(&corpus, &format!("l119c.{extension}"));
    let refused = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      container,
      vec![unknown(&large)],
      &[],
      PacketLimits::default(),
    );
    assert!(
      matches!(refused, Err(MuxOpenError::ConfigurationInvalid { .. })),
      "{extension}: {:?}",
      refused.map(drop)
    );
  }
  drop(large);
  let target = output(&corpus, "l119c-sample.mp4");
  let mut muxer = muxer_with(
    &target,
    ContainerName::MP4,
    vec![unknown(&[])],
    filters(false),
  );
  let mut sample = frame.data().as_ref().to_vec();
  sample.resize(past, 0);
  let offered = VideoTrackPacket::new(TrackIndex::new(0), video_holding(&frame, &sample));
  drop(sample);
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::NewExtradata));
  untouched!(offered, back);
  drop((offered, back));
  muxer
    .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame))
    .map_err(|error| error.map_packet(drop))
    .expect("a sample the reader takes");
  muxer.finish().expect("finished");
}

/// AVS3, which the base names no constant for.
const AVS3_ID: ffmpeg_next::ffi::AVCodecID = ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_AVS3;

/// **L120a — an AVS3 configuration of fewer than 4 bytes is refused**
/// (`movenc.c` 1599–1602, 1618–1626): `mov_write_av3c` refuses it, the
/// `av3c` left empty; and one of none, refused as missing.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l120a_an_avs3_configuration_of_fewer_than_4_bytes_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  recoded_law(
    &corpus,
    "l120a",
    &[(ContainerName::MP4, "mp4")],
    (AVS3_ID, None, &[0, 0, 1, 0xB0, 0x11]),
    (&[1, 0, 0, 0], true),
    &[
      ("three bytes", vec![1, 0, 0], true),
      ("four", vec![1, 0, 0, 0], false),
    ],
  );
  let (row, _) = recoded_fixture(&corpus, &[0x11]);
  let target = output(&corpus, "l120a-none.mp4");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    vec![restated(&row, AVS3_ID, &[], None, None)],
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::ConfigurationMissing { .. })),
    "{:?}",
    refused.map(drop)
  );
}

/// **L120b — an AVS3 sequence header past 65 535 bytes is refused**
/// (`movenc.c` 1610–1611): written behind its 16-bit length, cut.
///
/// PLANT: the length unjudged opens, and takes the packet.
#[test]
fn l120b_an_avs3_sequence_header_past_65_535_bytes_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  recoded_law(
    &corpus,
    "l120b",
    &[(ContainerName::MP4, "mp4")],
    (AVS3_ID, None, &[0, 0, 1, 0xB0, 0x11]),
    (&[1, 0, 0, 0], true),
    &[
      ("65 536 bytes", vec![0; 65_536], true),
      ("65 535 bytes", vec![0; 65_535], false),
    ],
  );
}

/// **L120c — a VC-1 configuration of no sequence header is refused**
/// (`movenc.c` 1102–1160, 2915–2916): `mov_write_dvc1_tag` refuses it and
/// MP4 writes the sample entry of no `dvc1` — VC-1's simple and main
/// profiles' `STRUCT_C` among them.
///
/// PLANT: the sequence header unjudged opens, and takes the packet.
#[test]
fn l120c_a_vc1_configuration_of_no_sequence_header_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let header = vec![0, 0, 1, 0x0F, 0xC8, 0x0A];
  recoded_law(
    &corpus,
    "l120c",
    &[(ContainerName::MP4, "mp4")],
    (
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VC1,
      None,
      &[0, 0, 1, 0x0D, 0x11],
    ),
    (&header, true),
    &[
      ("a STRUCT_C", vec![0x4E, 0x09, 0x30, 0x01], true),
      (
        "an entry point alone",
        vec![0, 0, 1, 0x0E, 0x48, 0x80],
        true,
      ),
      ("an advanced sequence header", header.clone(), false),
    ],
  );
}

/// **L121 — FLV's `extract_extradata` road** (`extract_extradata.c`
/// 166–275; `flvenc.c` 1250–1263, 1495–1501): on an H.264 or HEVC track of
/// no configuration, a packet of no unit the filter splits off — one of
/// length prefixes — is refused by name (the filter refuses it and
/// libavformat drops it); a packet whose parameter sets make a
/// configuration the writer refuses — an SPS and no PPS — is refused as its
/// new extradata; then the packets of sets the writer takes, taken.
///
/// PLANT: each refusal removed takes the packet.
#[test]
fn l121_flvs_filter_makes_a_configuration_the_writer_must_take() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let target = output(&corpus, "l121.flv");
  let mut muxer = muxer_with(
    &target,
    ContainerName::new("flv"),
    vec![restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
      &[],
      None,
      None,
    )],
    filters(true),
  );
  let frame = frames[0].data().as_ref().to_vec();
  // A unit behind a 4-byte length no start code lies in.
  let prefixed = vec![0, 0, 0, 5, 0x65, 0x88, 0x84, 0x21, 0x10];
  let units = nal_units_of(&frame);
  let slices: Vec<&[u8]> = units
    .iter()
    .copied()
    .filter(|unit| unit[0] & 0x1F != 7 && unit[0] & 0x1F != 8)
    .collect();
  for (name, bytes, rule) in [
    ("length-prefixed", prefixed, PayloadRule::NalUnits),
    (
      "an SPS and no PPS",
      start_coded(&[vec![&sps[..]], slices.clone()].concat()),
      PayloadRule::NewExtradata,
    ),
  ] {
    let offered = VideoTrackPacket::new(TrackIndex::new(0), video_holding(&frames[0], &bytes));
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(refusal, payload(rule), "{name}");
    untouched!(offered, back);
  }
  let whole = start_coded(&[vec![&sps[..], &pps[..]], slices].concat());
  muxer
    .write_video(VideoTrackPacket::new(
      TrackIndex::new(0),
      video_holding(&frames[0], &whole),
    ))
    .map_err(|error| error.map_packet(drop))
    .expect("the sets the writer takes");
  for frame in &frames[1..] {
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone()))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.finish().expect("finished");
  let record = stream_extradata_of(&table_of(&target, TrackKind::Video)[0]);
  assert_eq!(
    (record.first(), record.get(5).map(|count| count & 0x1F)),
    (Some(&1), Some(1)),
    "read back an avcC of the packet's one SPS"
  );
  // HEVC: a packet of no unit split off, refused alike.
  let target = output(&corpus, "l121-hevc.flv");
  let mut muxer = muxer_with(
    &target,
    ContainerName::new("flv"),
    vec![restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
      &[],
      None,
      None,
    )],
    filters(true),
  );
  let offered = VideoTrackPacket::new(
    TrackIndex::new(0),
    video_holding(&frames[0], &[0, 0, 0, 3, 0x26, 0x01, 0xAF]),
  );
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::NalUnits), "HEVC");
  untouched!(offered, back);
}

/// The NAL units of an Annex B `bytes`, each after its start code.
fn nal_units_of(bytes: &[u8]) -> Vec<&[u8]> {
  let starts: Vec<usize> = (0..bytes.len().saturating_sub(3))
    .filter(|&at| bytes[at..at + 3] == [0, 0, 1])
    .map(|at| at + 3)
    .collect();
  starts
    .iter()
    .enumerate()
    .map(|(index, &start)| {
      let end = starts.get(index + 1).map_or(bytes.len(), |&next| {
        let mut end = next - 3;
        while end > start && bytes[end - 1] == 0 {
          end -= 1;
        }
        end
      });
      &bytes[start..end]
    })
    .collect()
}

/// A metadata OBU of `len` bytes in all, of a type for private use (6),
/// its payload zeros to its trailing bits — two bytes of size, for a
/// payload of 128 to 16 383 bytes.
fn av1_metadata_obu(len: usize) -> Vec<u8> {
  let size = len - 3;
  assert!((128..16_384).contains(&size), "a two-byte size: {size}");
  let mut obu = vec![0x2A, (size & 0x7F) as u8 | 0x80, (size >> 7) as u8, 0x06];
  obu.resize(len - 1, 0);
  obu.push(0x80);
  obu
}

/// The AV1 fixture's table with no configuration, its frames, and its
/// `av1C`: the record's four bytes and the sequence header OBU.
fn unconfigured_av1(corpus: &Corpus) -> (PathBuf, Vec<Video>, Vec<u8>) {
  let av1 = av1_mkv(corpus);
  let (table, frames) = whole_track(&av1, TrackKind::Video);
  let av1c = stream_extradata_of(&table[0]);
  assert_eq!(
    av1c.len(),
    4 + 13,
    "the premise: the record and its sequence header"
  );
  (av1, frames.iter().map(video_of).collect(), av1c)
}

/// The Matroska and WebM AV1 laws' muxer: the fixture's track of no
/// configuration, into `target`.
fn unconfigured_av1_muxer(av1: &Path, target: &Path, container: &str) -> FfmpegOwnedMuxer<File> {
  let table = table_of(av1, TrackKind::Video)
    .into_iter()
    .map(|row| row.with_extradata(Some(bytes_of(&[]))))
    .collect();
  muxer_into(target, ContainerName::new(container), table)
}

/// `frame` on track 0, carrying `config` as new extradata.
fn configuring(frame: &Video, config: &[u8]) -> VideoTrackPacket<Ffmpeg, FfmpegBytes> {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let mut packet = frame.clone();
  packet
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, config)]);
  VideoTrackPacket::new(TrackIndex::new(0), packet)
}

/// **L124a — Matroska and WebM take an AV1 track's first packet's
/// configuration where the track states none** (R10, L4: ruling 4a;
/// `matroskaenc.c` 1160–1165, 3098–3115, 1334–1369): the header reserves
/// the track's CodecPrivate room, `(AV1_SANE_SEQUENCE_HEADER_MAX_BITS + 7)
/// / 8 + 100` bytes, and the first packet's new extradata is written into
/// it as `ff_isom_write_av1c` writes it — a record as it is, OBUs behind
/// the record's four bytes — and becomes the stream's, every later one
/// ignored. Taken, at the room's last byte: a record, and OBUs — a sequence
/// header and a metadata OBU — each read back as written; a later packet's
/// new extradata, past the room, taken and reported dropped, the first's
/// not reported.
///
/// PLANT: Matroska's and WebM's AV1 left refused at open; the room a byte
/// short, the 493-byte configurations refused; every new extradata judged
/// against the room, the later one refused; the first's reported dropped.
#[test]
fn l124a_matroskas_av1_takes_its_first_packets_configuration() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let (av1, frames, av1c) = unconfigured_av1(&corpus);
  let new_extradata = |line: &Uncarried| matches!(line, Uncarried::SideData { kind, .. } if *kind == T::AV_PKT_DATA_NEW_EXTRADATA as i32);
  // The record, and the OBUs, each written into 493 bytes.
  let record = [&av1c[..], &av1_metadata_obu(493 - av1c.len())].concat();
  let obus = [&av1c[4..], &av1_metadata_obu(493 - av1c.len())].concat();
  let written_obus = [&av1c[..4], &obus[..]].concat();
  for container in ["mkv", "webm"] {
    let name = if container == "mkv" {
      "matroska"
    } else {
      "webm"
    };
    for (form, config, written) in [
      ("a record", &record, &record),
      ("OBUs", &obus, &written_obus),
    ] {
      let what = format!("{container}, {form}");
      let target = output(&corpus, &format!("l124a-{}.{container}", form.len()));
      let mut muxer = unconfigured_av1_muxer(&av1, &target, name);
      muxer
        .write_video(configuring(&frames[0], config))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{what}: the first frame: {error:?}"));
      assert!(
        lines(muxer.report(), new_extradata).is_empty(),
        "{what}: the configuration is not dropped"
      );
      muxer
        .write_video(configuring(
          &frames[1],
          &[&av1c[..], &av1_metadata_obu(600)].concat(),
        ))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{what}: a later configuration: {error:?}"));
      assert_eq!(
        lines(muxer.report(), new_extradata),
        vec![Uncarried::SideData {
          track: TrackIndex::new(0),
          kind: T::AV_PKT_DATA_NEW_EXTRADATA as i32,
          name: Some("New Extradata"),
          fate: SideDataFate::Dropped,
        }],
        "{what}: the later one ignored"
      );
      for frame in &frames[2..] {
        muxer
          .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone()))
          .map_err(|error| error.map_packet(drop))
          .unwrap_or_else(|error| panic!("{what}: a frame: {error:?}"));
      }
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{what}: {error:?}"));
      assert_eq!(
        stream_extradata_of(&table_of(&target, TrackKind::Video)[0]),
        *written,
        "{what}: read back configured"
      );
      assert_eq!(packet_count(&target), frames.len(), "{what}: every frame");
    }
  }
}

/// **L124b — Matroska and WebM refuse an AV1 track's first configuration
/// past the room their header reserved** (R10, L4; `matroskaenc.c`
/// 1349–1358): past it, `mkv_update_codecprivate` writes the record's first
/// four bytes alone, its OBUs — the sequence header among them — lost.
/// Refused by name, the packet handed back, a byte past the room, as a
/// record and as OBUs; and a first packet bringing no configuration, which
/// Matroska refuses after taking it (3108–3109).
///
/// PLANT: the room unjudged, both taken; the OBUs counted without their
/// metadata, the OBUs taken; a record counted as its four bytes, the
/// record taken; the first packet's configuration not required, the
/// frame of none taken.
#[test]
fn l124b_matroskas_av1_refuses_a_configuration_past_its_room() {
  let Some(corpus) = Corpus::new() else { return };
  let (av1, frames, av1c) = unconfigured_av1(&corpus);
  let record = [&av1c[..], &av1_metadata_obu(494 - av1c.len())].concat();
  let obus = [&av1c[4..], &av1_metadata_obu(494 - av1c.len())].concat();
  for container in ["mkv", "webm"] {
    let name = if container == "mkv" {
      "matroska"
    } else {
      "webm"
    };
    for (form, config) in [("a record", &record), ("OBUs", &obus)] {
      let what = format!("{container}, {form}");
      let target = output(&corpus, &format!("l124b-{}.{container}", form.len()));
      let mut muxer = unconfigured_av1_muxer(&av1, &target, name);
      let offered = configuring(&frames[0], config);
      let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
      assert_eq!(refusal, payload(PayloadRule::NewExtradata), "{what}");
      untouched!(offered, back);
    }
    let target = output(&corpus, &format!("l124b-none.{container}"));
    let mut muxer = unconfigured_av1_muxer(&av1, &target, name);
    let offered = VideoTrackPacket::new(TrackIndex::new(0), frames[0].clone());
    let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
    assert_eq!(
      refusal,
      payload(PayloadRule::ConfigurationAbsent),
      "{container}: no configuration"
    );
    untouched!(offered, back);
  }
}

/// A fifth of a second of a tone at 48 kHz, panned by `pan` (its filter's
/// syntax, each output channel the input's), in `codec`, into `name`'s
/// container — `format` named where its extension does not say it.
fn panned(corpus: &Corpus, name: &str, pan: &str, codec: &str, format: Option<&str>) -> PathBuf {
  let pan = format!("pan={pan}");
  let mut args = vec![
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-af",
    &pan,
    "-c:a",
    codec,
  ];
  if let Some(format) = format {
    args.extend(["-f", format]);
  }
  generated(corpus, name, &args)
}

/// The channel layout of `path`'s audio track as the demuxer reads it back.
fn layout_read_back_of(path: &Path) -> LayoutReadBack {
  use ffmpeg_next::ffi::AVChannelOrder as Order;
  let (table, _) = first_track(path, TrackKind::Audio, 0);
  let layout = table[0].side_data().ch_layout().clone();
  if layout.order() == Order::AV_CHANNEL_ORDER_NATIVE as i32 {
    LayoutReadBack::Native {
      mask: layout.mask(),
    }
  } else if layout.order() == Order::AV_CHANNEL_ORDER_CUSTOM as i32 {
    LayoutReadBack::Custom {
      channels: layout.map().iter().map(|channel| channel.id()).collect(),
    }
  } else {
    LayoutReadBack::Unordered {
      channels: layout.channels(),
    }
  }
}

/// The layout fixtures: PCM of each layout — mono and stereo in QuickTime,
/// whose `chan` box states them, 2.1, a stereo pair and LFE2, and a custom
/// order in MP4, whose `chnl` box does, stereo of no order in WAV, stereo
/// at 44.1 kHz, which FLV's legacy flags take — and FLAC's 2.1 raw, by its
/// mask comment, and of LFE2 in FLV, by its multichannel configuration.
struct Layouts {
  mono: PathBuf,
  stereo: PathBuf,
  two_one: PathBuf,
  lfe2: PathBuf,
  reversed: PathBuf,
  unordered: PathBuf,
  stereo_44: PathBuf,
  flac: PathBuf,
  flac_lfe2: PathBuf,
}

impl Layouts {
  fn of(corpus: &Corpus) -> Self {
    let stereo = panned(
      corpus,
      "layout-stereo.mov",
      "stereo|c0=c0|c1=c0",
      "pcm_s16le",
      None,
    );
    let unordered = output(corpus, "layout-unordered.wav");
    if !unordered.exists() {
      let status = std::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-i"])
        .arg(&stereo)
        .args(["-c", "copy"])
        .arg(&unordered)
        .status()
        .expect("the ffmpeg CLI runs");
      assert!(status.success(), "ffmpeg made the WAV");
    }
    let stereo_44 = output(corpus, "layout-stereo-44.mov");
    if !stereo_44.exists() {
      let status = std::process::Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
        .arg("sine=frequency=440:sample_rate=44100:duration=0.2")
        .args(["-af", "pan=stereo|c0=c0|c1=c0", "-c:a", "pcm_s16le"])
        .arg(&stereo_44)
        .status()
        .expect("the ffmpeg CLI runs");
      assert!(status.success(), "ffmpeg made the 44.1 kHz stereo");
    }
    Self {
      mono: panned(corpus, "layout-mono.mov", "mono|c0=c0", "pcm_s16le", None),
      stereo,
      two_one: panned(
        corpus,
        "layout-2.1.mp4",
        "2.1|c0=c0|c1=c0|c2=c0",
        "pcm_s16le",
        None,
      ),
      lfe2: panned(
        corpus,
        "layout-lfe2.mp4",
        "FL+FR+LFE2|c0=c0|c1=c0|c2=c0",
        "pcm_s16le",
        None,
      ),
      reversed: panned(
        corpus,
        "layout-reversed.mp4",
        "FR+FL|c0=c0|c1=c0",
        "pcm_s16le",
        None,
      ),
      unordered,
      stereo_44,
      flac: panned(
        corpus,
        "layout-2.1.flac",
        "2.1|c0=c0|c1=c0|c2=c0",
        "flac",
        None,
      ),
      flac_lfe2: panned(
        corpus,
        "layout-lfe2.flv",
        "FL+FR+LFE2|c0=c0|c1=c0|c2=c0",
        "flac",
        None,
      ),
    }
  }
}

/// Writes `source`'s audio track whole into `container` at `target`, and
/// checks the report's channel layout line against `read_back` — none where
/// it is `None` — and the file's layout against it, or `source`'s.
fn layout_law(source: &Path, target: &Path, container: &str, read_back: Option<LayoutReadBack>) {
  let what = format!("{} into {container}", source.display());
  let (table, packets) = whole_track(source, TrackKind::Audio);
  let mut muxer = muxer_into(target, ContainerName::new(container), table);
  let lines = lines(muxer.report(), |line| {
    matches!(line, Uncarried::ChannelLayout { .. })
  });
  assert_eq!(
    lines,
    read_back
      .iter()
      .map(|read_back| Uncarried::ChannelLayout {
        track: TrackIndex::new(0),
        read_back: read_back.clone(),
      })
      .collect::<Vec<_>>(),
    "{what}: the report"
  );
  for packet in &packets {
    muxer
      .write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet)))
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("{what}: a packet: {error:?}"));
  }
  muxer
    .finish()
    .unwrap_or_else(|error| panic!("{what}: {error:?}"));
  assert_eq!(
    layout_read_back_of(target),
    read_back.unwrap_or_else(|| layout_read_back_of(source)),
    "{what}: the file"
  );
}

/// **L125 — RIFF's formats read a channel layout back as their mask
/// carries it** (R10, L1; table E; `riffenc.c` 79–84, 188–197; `riffdec.c`
/// 62–92, 258–263): WAV and Wave64 write the mask of an extensible format
/// alone — a native layout but mono and stereo, below
/// `0x40000` — so that PCM's mono and stereo read back of no order, and a
/// mask past `0x40000` and a custom order of none, reported
/// ([`Uncarried::ChannelLayout`]); 2.1 and a layout of no order read back
/// as written; and in WAV, FLAC's decoder fills its own order in, and
/// MP3's sets its own.
///
/// PLANT: mono and stereo written extensible, the report's lines missing;
/// a mask past `0x40000` written, LFE2's line missing; a custom order read
/// as its mask; FLAC of no order of its own, WAV's FLAC line added; MP3's
/// decoder the container's, its line added.
#[test]
fn l125_riffs_formats_read_a_layout_back_as_their_mask_carries_it() {
  let Some(corpus) = Corpus::new() else { return };
  let layouts = Layouts::of(&corpus);
  let alone = |channels: i32| Some(LayoutReadBack::Unordered { channels });
  for container in ["wav", "w64"] {
    for (source, read_back) in [
      (&layouts.mono, alone(1)),
      (&layouts.stereo, alone(2)),
      (&layouts.two_one, None),
      (&layouts.lfe2, alone(3)),
      (&layouts.reversed, alone(2)),
      (&layouts.unordered, None),
    ] {
      let name = source
        .file_stem()
        .expect("a name")
        .to_string_lossy()
        .into_owned();
      layout_law(
        source,
        &output(&corpus, &format!("l125-{name}.{container}")),
        container,
        read_back,
      );
    }
  }
  let flac_stereo = panned(
    &corpus,
    "layout-stereo.flac",
    "stereo|c0=c0|c1=c0",
    "flac",
    None,
  );
  layout_law(&flac_stereo, &output(&corpus, "l125-flac.wav"), "wav", None);
  let mp3 = panned(
    &corpus,
    "layout-stereo.mp3",
    "stereo|c0=c0|c1=c0",
    "libmp3lame",
    None,
  );
  layout_law(&mp3, &output(&corpus, "l125-mp3.wav"), "wav", None);
}

/// **L126 — Matroska reads a channel layout back as its count, but FLAC's
/// by its comment** (R10, L1; table E; `matroskaenc.c` 1077–1114, 2130;
/// `matroskadec.c` 2183–2196, 2881–2887): PCM stereo reads back of no
/// order, reported; FLAC's 2.1 by its comment as written; FLAC's of LFE2,
/// past the comment's `0x3FFFF`, as FLAC's own 3.0, reported.
///
/// PLANT: Matroska's PCM read as written, its line missing; the comment
/// past `0x3FFFF`, LFE2's line missing.
#[test]
fn l126_matroska_reads_a_layout_back_as_its_count_but_flacs_by_its_comment() {
  let Some(corpus) = Corpus::new() else { return };
  let layouts = Layouts::of(&corpus);
  for (source, name, read_back) in [
    (
      &layouts.stereo,
      "pcm",
      Some(LayoutReadBack::Unordered { channels: 2 }),
    ),
    (&layouts.flac, "flac", None),
    (
      &layouts.flac_lfe2,
      "flac-lfe2",
      Some(LayoutReadBack::Native { mask: 0x7 }),
    ),
  ] {
    layout_law(
      source,
      &output(&corpus, &format!("l126-{name}.mkv")),
      "matroska",
      read_back,
    );
  }
}

/// **L128 — MP4 reads PCM's layout back from its `chnl` box, mono's and
/// FLAC's of its count** (R10, L1; table E; `movenc.c` 1299–1339,
/// 1524–1525; `mov.c` 2900–2901; `mov_chan.c` 768–859): PCM stereo and a
/// custom order read back as written; mono, of no `chnl`, of no order,
/// reported; FLAC's 2.1 as FLAC's own 3.0, reported.
///
/// PLANT: mono read from a `chnl`, its line missing; PCM of two channels
/// read as its count, stereo's line added.
#[test]
fn l128_mp4_reads_pcms_layout_back_from_its_chnl_box() {
  let Some(corpus) = Corpus::new() else { return };
  let layouts = Layouts::of(&corpus);
  for (source, name, read_back) in [
    (&layouts.stereo, "stereo", None),
    (&layouts.reversed, "reversed", None),
    (
      &layouts.mono,
      "mono",
      Some(LayoutReadBack::Unordered { channels: 1 }),
    ),
    (
      &layouts.flac,
      "flac",
      Some(LayoutReadBack::Native { mask: 0x7 }),
    ),
  ] {
    layout_law(
      source,
      &output(&corpus, &format!("l128-{name}.mp4")),
      "mp4",
      read_back,
    );
  }
}

/// **L130 — raw FLAC reads its layout back by its comment** (R10, L1;
/// table E; `flacenc.c` 244–259; `flacdec.c` 207–219): raw FLAC's 2.1 as
/// written; its LFE2, past the comment's `0x3FFFF`, as 3.0, reported.
///
/// PLANT: the comment past `0x3FFFF`, LFE2's line missing.
#[test]
fn l130_raw_flac_reads_its_layout_back_by_its_comment() {
  let Some(corpus) = Corpus::new() else { return };
  let layouts = Layouts::of(&corpus);
  let three = Some(LayoutReadBack::Native { mask: 0x7 });
  layout_law(
    &layouts.flac,
    &output(&corpus, "l130-2.1.flac"),
    "flac",
    None,
  );
  layout_law(
    &layouts.flac_lfe2,
    &output(&corpus, "l130-lfe2.flac"),
    "flac",
    three,
  );
}

/// **L131 — FLV reads FLAC's layout back from its multichannel
/// configuration, and PCM's mono or stereo from its flag** (R10, L1; table
/// E; `flvenc.c` 722–761, 910–913; `flvdec.c` 1657–1669, 1706–1745): FLAC's
/// 2.1 and its LFE2, whose bit FLV keeps, as written; PCM's stereo as
/// written — FLV's other changes are the unit law's, past what FLAC's own
/// files carry.
///
/// PLANT: FLV's FLAC mask cut to its first 18 bits, LFE2's line added.
#[test]
fn l131_flv_reads_flacs_layout_back_from_its_multichannel_configuration() {
  let Some(corpus) = Corpus::new() else { return };
  let layouts = Layouts::of(&corpus);
  for (source, name) in [
    (&layouts.flac, "flac"),
    (&layouts.flac_lfe2, "flac-lfe2"),
    (&layouts.stereo_44, "pcm"),
  ] {
    layout_law(
      source,
      &output(&corpus, &format!("l131-{name}.flv")),
      "flv",
      None,
    );
  }
}

/// `table` opened into FLV at `name`, the file empty where it is refused.
fn opened_flv(
  corpus: &Corpus,
  name: &str,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
) -> Result<(), MuxOpenError> {
  let target = output(corpus, name);
  let opened = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::new("flv"),
    table,
    &[],
    PacketLimits::default(),
  )
  .map(drop);
  assert_eq!(
    std::fs::metadata(&target).expect("the file").len() == 0,
    opened.is_err(),
    "{name}: nothing written where refused"
  );
  opened
}

/// **L133 — FLV refuses at open, by name, the audio its start refuses**
/// (R11, ruling 4; `get_audio_flags`, `flvenc.c` 141–240; `flv_init`,
/// 1050–1051): a rate its flags' table names no code for — PCM at 48 and
/// 32 kHz, MP3 at 32 and 16 kHz, Nellymoser at 48 kHz, Speex at 8 kHz
/// (`MuxOpenError::ConfigurationInvalid`) — and Speex of two channels
/// (`MuxOpenError::ChannelLayout`), each before anything is written, where
/// the header would fail opaquely. MP3 at 48 kHz, under 44.1's code,
/// Nellymoser at 16 kHz, its own, and Speex mono at 16 kHz open.
///
/// PLANT: MP3's 48 kHz refused, its file refused; a rate past the table
/// taken, PCM's 32 kHz header failing; Speex's rate or channels unjudged,
/// the header failing.
#[test]
fn l133_flv_refuses_at_open_the_audio_its_start_refuses() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let pcm_at = |name: &str, rate: &str, channels: &str| generated(&corpus, name, &[
    "-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate={rate}:duration=0.3"),
    "-ac", channels, "-c:a", "pcm_s16le",
  ]);
  #[rustfmt::skip]
  let mp3_at = |name: &str, rate: &str| generated(&corpus, name, &[
    "-f", "lavfi", "-i", &format!("sine=frequency=440:sample_rate={rate}:duration=0.3"),
    "-ac", "1", "-c:a", "libmp3lame",
  ]);
  let audio =
    |path: &Path, channels: i32| relaid(table_of(path, TrackKind::Audio).remove(0), channels);
  let as_codec = |path: &Path, channels: i32, codec| recoded(audio(path, channels), codec, &[]);
  use ffmpeg_next::ffi::AVCodecID::{
    AV_CODEC_ID_NELLYMOSER as NELLYMOSER, AV_CODEC_ID_SPEEX as SPEEX,
  };
  let invalid = |name: &str, row| {
    let opened = opened_flv(&corpus, name, vec![row]);
    assert!(
      matches!(opened, Err(MuxOpenError::ConfigurationInvalid { track, .. }) if track.get() == 0),
      "{name}: {opened:?}"
    );
  };
  invalid(
    "l133-pcm-48k.flv",
    audio(&pcm_at("pcm-48k.mkv", "48000", "2"), 2),
  );
  invalid(
    "l133-pcm-32k.flv",
    audio(&pcm_at("pcm-32k.mkv", "32000", "2"), 2),
  );
  invalid(
    "l133-mp3-32k.flv",
    audio(&mp3_at("mp3-32k.mp3", "32000"), 1),
  );
  invalid(
    "l133-mp3-16k.flv",
    audio(&mp3_at("mp3-16k.mp3", "16000"), 1),
  );
  invalid(
    "l133-nelly-48k.flv",
    as_codec(&pcm_at("pcm-48k-1.mkv", "48000", "1"), 1, NELLYMOSER),
  );
  invalid(
    "l133-speex-8k.flv",
    as_codec(&pcm_at("pcm-8k.mkv", "8000", "1"), 1, SPEEX),
  );
  let stereo_speex = opened_flv(
    &corpus,
    "l133-speex-stereo.flv",
    vec![as_codec(&pcm_at("pcm-16k-2.mkv", "16000", "2"), 2, SPEEX)],
  );
  assert!(
    matches!(stereo_speex, Err(MuxOpenError::ChannelLayout { track }) if track.get() == 0),
    "{stereo_speex:?}"
  );
  for (name, row) in [
    (
      "l133-mp3-48k.flv",
      audio(&mp3_at("mp3-48k.mp3", "48000"), 1),
    ),
    (
      "l133-nelly-16k.flv",
      as_codec(&pcm_at("pcm-16k-1.mkv", "16000", "1"), 1, NELLYMOSER),
    ),
    (
      "l133-speex-16k.flv",
      as_codec(&pcm_at("pcm-16k-1.mkv", "16000", "1"), 1, SPEEX),
    ),
  ] {
    opened_flv(&corpus, name, vec![row]).unwrap_or_else(|error| panic!("{name}: {error:?}"));
  }
}

/// **L134 — FLV refuses at open, by name, the video and the tables its
/// start refuses** (R11, ruling 4; `flv_init`, `flvenc.c` 985–1046):
/// MPEG-4 Part 2 and H.263, no part of FLV's specification, at the normal
/// compliance (`MuxOpenError::CodecNotCarried`); a video track past the
/// first of a codec its multitrack tags carry not — Sorenson H.263 after
/// H.264 — and an audio track past the first of a codec of no extended
/// header — PCM after PCM (`MuxOpenError::TrackLayout`), each by name
/// before anything is written. Sorenson H.263 opens, and before H.264; PCM
/// before AAC.
///
/// PLANT: MPEG-4 and H.263 unjudged, the header failing; the table
/// unjudged, the header failing; the first of a kind judged as a later one,
/// Sorenson H.263 before H.264 refused.
#[test]
fn l134_flv_refuses_at_open_the_video_and_the_tables_its_start_refuses() {
  let Some(corpus) = Corpus::new() else { return };
  let mpeg4 = picture_and_sound(
    &corpus,
    "mpeg4-pcm.mkv",
    &["-c:v", "mpeg4"],
    &["-c:a", "pcm_s16le", "-ac", "2"],
  );
  #[rustfmt::skip]
  let h263 = generated(&corpus, "h263.mkv", &[
    "-f", "lavfi", "-i", "testsrc2=size=352x288:rate=25:duration=0.2", "-c:v", "h263",
  ]);
  #[rustfmt::skip]
  let sorenson = generated(&corpus, "flv1.flv", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25:duration=0.2", "-c:v", "flv",
  ]);
  #[rustfmt::skip]
  let pcm = generated(&corpus, "pcm-44k.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=44100:duration=0.3",
    "-ac", "2", "-c:a", "pcm_s16le",
  ]);
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let video = |path: &Path| table_of(path, TrackKind::Video).remove(0);
  let stereo = || relaid(table_of(&pcm, TrackKind::Audio).remove(0), 2);
  for (name, path, codec) in [
    ("l134-mpeg4.flv", &mpeg4, CodecId::MPEG4),
    (
      "l134-h263.flv",
      &h263,
      CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H263 as i32),
    ),
  ] {
    let opened = opened_flv(&corpus, name, vec![video(path)]);
    assert!(
      matches!(opened, Err(MuxOpenError::CodecNotCarried { track, codec: refused }) if track.get() == 0 && refused == codec),
      "{name}: {opened:?}"
    );
  }
  for (name, table) in [
    ("l134-h264-flv1.flv", vec![video(&source), video(&sorenson)]),
    ("l134-pcm-pcm.flv", vec![stereo(), stereo()]),
  ] {
    let opened = opened_flv(&corpus, name, table);
    assert!(
      matches!(opened, Err(MuxOpenError::TrackLayout { track }) if track.get() == 1),
      "{name}: {opened:?}"
    );
  }
  for (name, table) in [
    ("l134-flv1.flv", vec![video(&sorenson)]),
    ("l134-flv1-h264.flv", vec![video(&sorenson), video(&source)]),
    (
      "l134-pcm-aac.flv",
      vec![stereo(), table_of(&source, TrackKind::Audio).remove(0)],
    ),
  ] {
    opened_flv(&corpus, name, table).unwrap_or_else(|error| panic!("{name}: {error:?}"));
  }
}

/// `row` declaring the native layout of `mask`, its ticket's layout alone
/// rewritten.
fn masked(row: Described, mask: u64) -> Described {
  reticketed(row, |par| {
    // SAFETY: `par` is live, its layout its own; `av_channel_layout_uninit`
    // frees any map and `av_channel_layout_from_mask` writes a native one in
    // place.
    let written = unsafe {
      ffmpeg_next::ffi::av_channel_layout_uninit(&mut par.ch_layout);
      ffmpeg_next::ffi::av_channel_layout_from_mask(&mut par.ch_layout, mask)
    };
    assert_eq!(written, 0, "a mask of {mask:#x}");
  })
}

/// **L135 — FLV refuses at open a native layout of no channel its
/// multichannel configuration keeps** (R11, Codex R10 1; table E;
/// `flvenc.c` 739–744, 910–913; `flvdec.c` 1733–1742): FLV writes the
/// configuration for an AAC or FLAC track of a layout neither mono nor
/// stereo, keeping a native mask's first 18 bits and the six from
/// `AV_CHAN_LOW_FREQUENCY_2`; of downmix's stereo, the wide pair or the
/// side surround pair it writes a mask of zero, which its reader refuses at
/// the first audio tag, the stream read back of no channels, which no
/// decoder takes — refused by name
/// (`MuxOpenError::ChannelLayout`) before anything is written, before
/// AAC's decoder could set a layout its own. The top side pair, which FLV
/// keeps, opens, and the file reads back, every packet in it.
///
/// PLANT: the reader's refusal unmirrored, the first table opened; the
/// six channels from `AV_CHAN_LOW_FREQUENCY_2` dropped from the kept mask,
/// the top side pair refused.
#[test]
fn l135_flv_refuses_a_native_layout_its_reader_cannot_take() {
  let Some(corpus) = Corpus::new() else { return };
  use ffmpeg_next::ffi::AVChannel as C;
  let bits = |channels: &[C]| -> u64 {
    channels
      .iter()
      .fold(0, |mask, &channel| mask | 1 << (channel as u32))
  };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let aac = || table_of(&source, TrackKind::Audio).remove(0);
  let layouts = Layouts::of(&corpus);
  let flac = || table_of(&layouts.flac, TrackKind::Audio).remove(0);
  for (name, row) in [
    (
      "l135-aac-downmix.flv",
      masked(
        aac(),
        bits(&[C::AV_CHAN_STEREO_LEFT, C::AV_CHAN_STEREO_RIGHT]),
      ),
    ),
    (
      "l135-aac-surround.flv",
      masked(
        aac(),
        bits(&[
          C::AV_CHAN_SIDE_SURROUND_LEFT,
          C::AV_CHAN_SIDE_SURROUND_RIGHT,
        ]),
      ),
    ),
    (
      "l135-flac-wide.flv",
      masked(
        flac(),
        bits(&[
          C::AV_CHAN_WIDE_LEFT,
          C::AV_CHAN_WIDE_RIGHT,
          C::AV_CHAN_SURROUND_DIRECT_LEFT,
        ]),
      ),
    ),
  ] {
    let opened = opened_flv(&corpus, name, vec![row]);
    assert!(
      matches!(opened, Err(MuxOpenError::ChannelLayout { track }) if track.get() == 0),
      "{name}: {opened:?}"
    );
  }
  let (table, packets) = whole_track(&source, TrackKind::Audio);
  let top = bits(&[C::AV_CHAN_TOP_SIDE_LEFT, C::AV_CHAN_TOP_SIDE_RIGHT]);
  let table = table.into_iter().map(|row| masked(row, top)).collect();
  let target = output(&corpus, "l135-aac-top.flv");
  written_through(&target, ContainerName::new("flv"), (table, packets.clone()));
  let (_, back) = whole_track(&target, TrackKind::Audio);
  assert_eq!(back.len(), packets.len(), "every packet read back");
}

/// `table` opened into `container` at `name`, the file empty where it is
/// refused.
fn opened_in(
  corpus: &Corpus,
  name: &str,
  container: &str,
  table: Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>,
) -> Result<(), MuxOpenError> {
  let target = output(corpus, name);
  let opened = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::new(container),
    table,
    &[],
    PacketLimits::default(),
  )
  .map(drop);
  assert_eq!(
    std::fs::metadata(&target).expect("the file").len() == 0,
    opened.is_err(),
    "{name}: nothing written where refused"
  );
  opened
}

/// **L136 — MOV refuses at open a video whose track aperture overflows**
/// (R11, Q869 L6; `mov_write_tapt_tag`, `movenc.c` 4098–4126, 4430–4436):
/// MOV writes a `tapt` for a video track whose aspect ratio is stated and
/// not 1, its coded width, height and display width each shifted left 16
/// in an `int` — H.264 at 20 000 pixels of an aspect ratio of 2, its
/// display width 40 000, and at a height of 40 000 of 4/3, refused by name
/// (`MuxOpenError::Dimensions`) before anything is written. At an aspect
/// ratio of 1 MOV writes none, and 40 000 pixels open; at a display width
/// of 32 000, and in MP4, which writes no `tapt`, 20 000 of 2 open.
///
/// PLANT: the aperture unjudged, the first table opened; the ratio of 1
/// judged too, the square 40 000 refused.
#[test]
fn l136_mov_refuses_a_video_whose_track_aperture_overflows() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let video = |width: i32, height: i32, (num, den): (i32, i32)| {
    vec![reticketed(
      table_of(&source, TrackKind::Video).remove(0),
      |par| {
        par.width = width;
        par.height = height;
        par.sample_aspect_ratio.num = num;
        par.sample_aspect_ratio.den = den;
      },
    )]
  };
  for (name, table) in [
    ("l136-wide.mov", video(20_000, 64, (2, 1))),
    ("l136-tall.mov", video(64, 40_000, (4, 3))),
  ] {
    let opened = opened_in(&corpus, name, "mov", table);
    assert!(
      matches!(opened, Err(MuxOpenError::Dimensions { track }) if track.get() == 0),
      "{name}: {opened:?}"
    );
  }
  for (name, container, table) in [
    ("l136-square.mov", "mov", video(40_000, 64, (1, 1))),
    ("l136-display.mov", "mov", video(16_000, 64, (2, 1))),
    ("l136-wide.mp4", "mp4", video(20_000, 64, (2, 1))),
  ] {
    opened_in(&corpus, name, container, table).unwrap_or_else(|error| panic!("{name}: {error:?}"));
  }
}

/// **L137 — a stream's aspect ratio its parameters state not reaches the
/// ticket, and round-trips** (R11, Q869 L11; `mov.c`'s `pasp` and
/// `matroskadec.c`'s display size, kept on the stream;
/// `av_guess_sample_aspect_ratio`, `avformat.c` 784–805): ProRes's decoder
/// states no ratio, so a MOV's `pasp` of 10/11 lives on the stream alone;
/// the base's demuxer takes libavformat's guess into the ticket — the
/// stream's (L148) — and the muxer writes it: into Matroska as the display
/// size, read back 10/11. VP9, a codec MP4 admits, from WebM's display
/// size, into MP4's `pasp`, the same.
///
/// PLANT: the stream's ratio not taken, each source's ticket of none.
#[test]
fn l137_a_streams_aspect_ratio_reaches_the_ticket_and_round_trips() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let prores = generated(&corpus, "prores-sar.mov", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25", "-frames:v", "3",
    "-c:v", "prores_ks", "-vf", "setsar=10/11",
  ]);
  #[rustfmt::skip]
  let vp9 = generated(&corpus, "vp9-sar.webm", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25", "-frames:v", "3",
    "-c:v", "libvpx-vp9", "-aspect", "16:9",
  ]);
  let ratio = |path: &Path| {
    let ratio = table_of(path, TrackKind::Video)
      .remove(0)
      .side_data()
      .sample_aspect_ratio();
    (ratio.num(), ratio.den())
  };
  for (source, container, name, stated) in [
    (&prores, "matroska", "l137-prores.mkv", (10, 11)),
    (&vp9, "mp4", "l137-vp9.mp4", (85, 64)),
  ] {
    assert_eq!(ratio(source), stated, "{name}: the source's ticket");
    let target = output(&corpus, name);
    remux_through_ffmpeg(source, ContainerName::new(container), &target);
    assert_eq!(ratio(&target), stated, "{name}: read back");
  }
}

/// `packet` on track 0 at `samples` of a 48 kHz clock, both times.
fn audio_at_sample(packet: &Audio, samples: i64) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  let clock = Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero"));
  AudioTrackPacket::new(
    TrackIndex::new(0),
    packet
      .clone()
      .with_pts(Some(Timestamp::new(samples, clock)))
      .with_dts(Some(Timestamp::new(samples, clock))),
  )
}

/// **L138 — MP4 keeps a PCM packet's time as its place, and reports the
/// timeline it moves** (R11, Q869 L7; `mov_write_stts_tag`, `movenc.c`
/// 3241–3256; `mov_build_index`, `mov.c` 5015–5100): MP4's sample table
/// counts every PCM sample one tick from the track's first, so that a
/// packet's time is the samples before it — a second's gap after the
/// second packet is gone, the third packet and every later one read back
/// at their places, a second early. Reported at that packet, once, as the
/// timeline it moves (`Rewrite::Timeline`), not as the durations: each
/// packet's duration, its samples, is kept. The packets that abut report
/// nothing; the samples read back whole.
///
/// PLANT: the place unjudged, the line missing; the durations judged by
/// the packets' abutting, `Durations` reported instead.
#[test]
fn l138_mp4_keeps_a_pcm_packets_time_as_its_place() {
  let Some(corpus) = Corpus::new() else { return };
  let source = pcm_mov(&corpus);
  let (table, audio) = first_track(&source, TrackKind::Audio, 4);
  let audio: Vec<Audio> = audio.iter().map(audio_of).collect();
  // Stereo 16-bit PCM: four bytes a sample.
  let samples = |packet: &Audio| packet.data().as_ref().len() as i64 / 4;
  let target = output(&corpus, "l138.mp4");
  let mut muxer = muxer_into(&target, ContainerName::new("mp4"), table);
  let timeline = |report: &mediaencode_ffmpeg::MuxReport| {
    lines(report, |line| {
      matches!(
        line,
        Uncarried::Rewritten {
          rewrite: Rewrite::Timeline | Rewrite::Durations,
          ..
        }
      )
    })
  };
  let mut place = 0;
  for (index, packet) in audio.iter().enumerate() {
    let at = if index >= 2 { place + 48_000 } else { place };
    muxer
      .write_audio(audio_at_sample(packet, at))
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("packet {index}: {error:?}"));
    if index == 1 {
      assert!(timeline(muxer.report()).is_empty(), "abutting: nothing");
    }
    place += samples(packet);
  }
  assert_eq!(
    timeline(muxer.report()),
    vec![Uncarried::Rewritten {
      track: TrackIndex::new(0),
      rewrite: Rewrite::Timeline,
    }]
  );
  muxer.finish().expect("finished");
  let back = &packets(&target)[0];
  let offered: Vec<u8> = audio
    .iter()
    .flat_map(|packet| packet.data().as_ref().to_vec())
    .collect();
  let read: Vec<u8> = back.iter().flat_map(|seen| seen.bytes.clone()).collect();
  assert!(read == offered, "the samples whole");
  let end = back.last().and_then(|seen| seen.pts).expect("a time");
  let last_samples = back.last().map_or(0, |seen| seen.bytes.len() as i64 / 4);
  assert_eq!(
    end
      .checked_rescale_with(
        Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero")),
        Rounding::Nearest
      )
      .map(|time| time.pts() + last_samples),
    Some(place),
    "the gap gone: the last sample at the place, not a second later"
  );
}

/// **L139 — MP4 refuses the PCM packet that would take its samples past
/// what it counts them in** (R11, Q869 L7; `mov_write_stsz_tag`,
/// `movenc.c` 228–241): MP4 sums a PCM track's samples in an `int`, a
/// signed overflow past `INT_MAX` — 12.4 hours at 48 kHz. With the bound
/// lowered to the first two packets' samples, the third is refused by name
/// (`PayloadRule::SampleCount`), untouched, and the file finishes with the
/// two.
///
/// PLANT: the count unjudged, the third taken.
#[test]
fn l139_mp4_refuses_pcm_samples_past_what_it_counts_them_in() {
  let Some(corpus) = Corpus::new() else { return };
  let source = pcm_mov(&corpus);
  let (table, audio) = first_track(&source, TrackKind::Audio, 3);
  let audio: Vec<Audio> = audio.iter().map(audio_of).collect();
  let samples = |packet: &Audio| packet.data().as_ref().len() as u64 / 4;
  let bound = samples(&audio[0]) + samples(&audio[1]);
  let target = output(&corpus, "l139.mp4");
  let mut muxer = muxer_with(
    &target,
    ContainerName::new("mp4"),
    table,
    MuxOptions::new().with_lowered_sample_bound(bound),
  );
  let mut place = 0;
  for packet in &audio[..2] {
    muxer
      .write_audio(audio_at_sample(packet, place))
      .map_err(|error| error.map_packet(drop))
      .expect("within the bound");
    place += samples(packet) as i64;
  }
  let offered = audio_at_sample(&audio[2], place);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::SampleCount));
  untouched!(offered, back);
  muxer.finish().expect("finished");
  let read: usize = packets(&target)[0]
    .iter()
    .map(|seen| seen.bytes.len())
    .sum();
  assert_eq!(read as u64, bound * 4, "the two packets' samples");
}

/// An APV access unit of one primary frame, 16 by 16 pixels of 4:2:2 at
/// 10 bits, its capture time distance `distance`: the signature, and one
/// PBU — its header, the frame header with its frame information, one
/// tile of 16 by 8 macroblocks, its header and a byte a component — as
/// `cbs_apv_syntax_template.c` reads them (19–330).
fn apv_au(distance: u8) -> Vec<u8> {
  let mut bits: Vec<bool> = Vec::new();
  let mut put = |value: u64, count: u32| {
    for bit in (0..count).rev() {
      bits.push((value >> bit) & 1 == 1);
    }
  };
  // The frame information.
  put(33, 8); // profile_idc
  put(30, 8); // level_idc
  put(0, 3); // band_idc
  put(0, 5); // reserved_zero_5bits
  put(16, 24); // frame_width
  put(16, 24); // frame_height
  put(2, 4); // chroma_format_idc: 4:2:2
  put(2, 4); // bit_depth_minus8: 10 bits
  put(u64::from(distance), 8); // capture_time_distance
  put(0, 8); // reserved_zero_8bits
  // The rest of the frame header.
  put(0, 8); // reserved_zero_8bits
  put(0, 1); // color_description_present_flag
  put(0, 1); // use_q_matrix
  put(16, 20); // tile_width_in_mbs
  put(8, 20); // tile_height_in_mbs
  put(0, 1); // tile_size_present_in_fh_flag
  put(0, 8); // reserved_zero_8bits_2
  while bits.len() % 8 != 0 {
    bits.push(false);
  }
  let header: Vec<u8> = bits
    .chunks(8)
    .map(|byte| byte.iter().fold(0_u8, |acc, &bit| acc << 1 | u8::from(bit)))
    .collect();
  // One tile: its size, its header for three components, a byte each.
  let mut tile = Vec::new();
  tile.extend_from_slice(&20_u16.to_be_bytes()); // tile_header_size
  tile.extend_from_slice(&0_u16.to_be_bytes()); // tile_index
  for _ in 0..3 {
    tile.extend_from_slice(&1_u32.to_be_bytes()); // tile_data_size
  }
  tile.extend_from_slice(&[22, 22, 22, 0]); // tile_qp, reserved_zero_8bits
  tile.extend_from_slice(&[0, 0, 0]);
  let mut pbu = vec![1, 0, 1, 0]; // pbu_type 1, group_id 1, reserved
  pbu.extend_from_slice(&header);
  pbu.extend_from_slice(&(tile.len() as u32).to_be_bytes());
  pbu.extend_from_slice(&tile);
  let mut au = b"aPv1".to_vec();
  au.extend_from_slice(&(pbu.len() as u32).to_be_bytes());
  au.extend_from_slice(&pbu);
  au
}

/// **L140 — MP4 refuses the APV packet whose frame would bring a 256th
/// frame information to its `apvC`** (R11, ruling 2; `ff_isom_parse_apvc`,
/// `apv.c` 233–318; `movenc.c` 7199, 1725–1738): MP4 records each distinct
/// frame information of a PBU type it parses out of the packets, and
/// counts them in 8 bits, its parse failing at the 256th, its answer
/// ignored, the record written without it. 255 frames of 255 capture time
/// distances are taken, and a repeated one; the frame of the 256th
/// distance is refused by name (`PayloadRule::ApvFrameInfo`), untouched;
/// the file's `apvC` reads back of one entry of 255 — FFmpeg's own parse
/// of each frame.
///
/// PLANT: the count unjudged, the 256th taken; the capture time distance
/// left out of the frame information, every frame one, the 256th taken.
#[test]
fn l140_mp4_refuses_an_apv_frame_past_its_configurations_count() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (table, video) = first_track(&source, TrackKind::Video, 1);
  let table: Vec<_> = table
    .into_iter()
    .map(|row| recoded(row, ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_APV, &[]))
    .collect();
  let carrier = video_of(&video[0]);
  let target = output(&corpus, "l140.mp4");
  let mut muxer = muxer_into(&target, ContainerName::new("mp4"), table);
  let frame = |at: i64, distance: u8| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_holding(&carrier, &apv_au(distance))
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_flags(PacketFlags::KEY),
    )
  };
  for distance in 0..=254_u8 {
    muxer
      .write_video(frame(i64::from(distance) * 40, distance))
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("distance {distance}: {error:?}"));
  }
  muxer
    .write_video(frame(255 * 40, 7))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame information recorded already");
  let offered = frame(256 * 40, 255);
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(PayloadRule::ApvFrameInfo));
  untouched!(offered, back);
  muxer.finish().expect("finished");
  let back = table_of(&target, TrackKind::Video).remove(0);
  let record = back.side_data().extradata().to_vec();
  // The box's version and flags, its configuration version, its one entry:
  // the primary frame's type and its count of frame informations.
  assert_eq!(&record[..4], &[0, 0, 0, 0], "{record:?}");
  assert_eq!(record[4], 1, "configurationVersion");
  assert_eq!(record[5], 1, "one entry");
  assert_eq!((record[6], record[7]), (1, 255), "the primary frame's 255");
}

/// An HEVC PPS of `layer`.
fn hevc_pps_of(layer: u8) -> Vec<u8> {
  let mut pps = hevc_pps();
  pps[..2].copy_from_slice(&hevc_header(34, layer));
  pps
}

/// `AV_DISPOSITION_MULTILAYER`, which the base's flags name not.
fn multilayer() -> TrackDisposition {
  TrackDisposition::from_bits_retain(1 << 21)
}

/// An HEVC configuration law over the corpus's track recoded to HEVC, of
/// the tag `tag`, flagged multilayer where `flagged`.
fn hevc_layer_law(
  corpus: &Corpus,
  law: &str,
  containers: &[(ContainerName, &str)],
  (tag, flagged): (&[u8; 4], bool),
  (base, packets): (&[u8], bool),
  cases: &[(&str, Vec<u8>, bool)],
) {
  let slice = start_coded(&[&escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42])]);
  let (row, frames) = recoded_fixture(corpus, &slice);
  let track = |config: &[u8]| {
    let row = restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
      config,
      Some(tag),
      None,
    );
    if flagged {
      let flags = row.disposition() | multilayer();
      row.with_disposition(flags)
    } else {
      row
    }
  };
  configuration_law(
    corpus,
    law,
    containers,
    &track,
    (&frames, base, packets),
    cases,
  );
}

/// **L141 — HEVC's parameter sets of a layer `hvcC` drops are refused, but
/// where MP4 writes them into `lhvC`** (R11, ruling 1; `hevc.c` 888–889,
/// 1000–1013, 1408–1413; `movenc.c` 2893–2898, 1654–1674; `mov.c`
/// 8878–8925): `ff_isom_write_hvcc` keeps the base layer's units and the
/// alpha layer's a VPS extension names, of Annex B; of an `hvcC`, the base
/// layer's alone. A configuration of a second layer's SPS and PPS is
/// refused in Matroska, FLV and MP4 (`MuxOpenError::ConfigurationInvalid`,
/// `PayloadRule::NewExtradata`) — and taken where the layer is the alpha
/// layer its VPS names. MP4 of a stream flagged multilayer writes them into
/// `lhvC`, whose reader merges them back: taken, but under `hvc1` where the
/// layer holds no PPS, `lhvC`'s arrays then incomplete and not written.
///
/// PLANT: the layers' drop unjudged, Matroska's first case opened; `lhvC`
/// unmirrored, MP4's flagged layers refused.
#[test]
fn l141_hevcs_layers_hvcc_drops_are_refused_but_where_lhvc_takes_them() {
  let Some(corpus) = Corpus::new() else { return };
  let layered = start_coded(&[
    &hevc_vps(0, None),
    &hevc_sps(0, 0, 1, None),
    &hevc_pps(),
    &hevc_sps(1, 0, 0, None),
    &hevc_pps_of(1),
  ]);
  let alpha = start_coded(&[
    &hevc_vps(0, Some(1)),
    &hevc_sps(0, 0, 1, None),
    &hevc_pps(),
    &hevc_sps(1, 0, 0, None),
    &hevc_pps_of(1),
  ]);
  let sps_only = start_coded(&[
    &hevc_vps(0, None),
    &hevc_sps(0, 0, 1, None),
    &hevc_pps(),
    &hevc_sps(1, 0, 0, None),
  ]);
  let record = hvcc_record(&[
    (32, vec![hevc_vps(0, None)]),
    (33, vec![hevc_sps(0, 0, 1, None), hevc_sps(1, 0, 0, None)]),
    (34, vec![hevc_pps(), hevc_pps_of(1)]),
  ]);
  let base = hevc_base();
  let base_record = hevc_record(1, 1, 1);
  let annex_b = |flagged_hvc1: Option<bool>| -> Vec<(&str, Vec<u8>, bool)> {
    vec![
      ("a second layer", layered.clone(), flagged_hvc1.is_none()),
      ("the alpha layer", alpha.clone(), false),
      (
        "a second layer's SPS alone",
        sps_only.clone(),
        flagged_hvc1 != Some(false),
      ),
    ]
  };
  // Matroska, FLV, and MP4 of no multilayer flag: the layer lost.
  hevc_layer_law(
    &corpus,
    "l141-mkv",
    &matroska(),
    (b"hev1", false),
    (&base, false),
    &annex_b(None),
  );
  hevc_layer_law(
    &corpus,
    "l141",
    &mp4_and_flv(),
    (b"hev1", false),
    (&base, true),
    &annex_b(None),
  );
  hevc_layer_law(
    &corpus,
    "l141-record",
    &mp4_and_flv(),
    (b"hev1", false),
    (&base_record, true),
    &[("an hvcC of a second layer", record.clone(), true)],
  );
  // MP4 flagged multilayer: `lhvC` takes the layer; under `hvc1` not of an
  // SPS alone. The packet road's track states a second layer first, an
  // `lhvC` of no unit refused (below).
  for (tag, hvc1) in [(b"hev1", false), (b"hvc1", true)] {
    hevc_layer_law(
      &corpus,
      &format!("l141-multilayer-{}", u8::from(hvc1)),
      &[(ContainerName::MP4, "mp4")],
      (tag, true),
      (&layered, true),
      &annex_b(Some(hvc1)),
    );
    hevc_layer_law(
      &corpus,
      &format!("l141-multilayer-record-{}", u8::from(hvc1)),
      &[(ContainerName::MP4, "mp4")],
      (tag, true),
      (&record, true),
      &[("an hvcC of a second layer", record.clone(), false)],
    );
  }
  // Read back: the configuration holds the second layer's units, merged
  // from `lhvC`, and the stream is flagged multilayer.
  let target = output(&corpus, "l141-multilayer-0-0.mp4");
  let back = table_of(&target, TrackKind::Video).remove(0);
  assert!(back.disposition().contains(multilayer()), "flagged");
  let config = back.side_data().extradata().to_vec();
  let layer_one = hevc_pps_of(1);
  assert!(
    config
      .windows(layer_one.len())
      .any(|window| window == layer_one.as_slice()),
    "the second layer's PPS in the configuration read back"
  );
  // The flag alone, of no second layer: under `hvc1` `lhvC` is not written,
  // the flag lost, reported, the file read back unflagged; under `hev1` it
  // is written of no array, which FFmpeg's reader refuses, the file with it
  // (`mov.c` 8907–8914, 2248–2253): refused.
  let slice = start_coded(&[&escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42])]);
  let (row, frames) = recoded_fixture(&corpus, &slice);
  let flagged = |tag: &[u8; 4]| {
    let row = restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
      &base,
      Some(tag),
      None,
    );
    let flags = row.disposition() | multilayer();
    row.with_disposition(flags)
  };
  let target = output(&corpus, "l141-flag.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, vec![flagged(b"hvc1")]);
  let dropped = lines(
    muxer.report(),
    |line| matches!(line, Uncarried::Disposition { flags, .. } if flags.contains(multilayer())),
  );
  assert_eq!(dropped.len(), 1, "{dropped:?}");
  for frame in &frames {
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone()))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.finish().expect("finished");
  assert!(
    !table_of(&target, TrackKind::Video)
      .remove(0)
      .disposition()
      .contains(multilayer()),
    "read back unflagged"
  );
  let opened = opened_in(
    &corpus,
    "l141-flag-empty.mp4",
    "mp4",
    vec![flagged(b"hev1")],
  );
  assert!(
    matches!(opened, Err(MuxOpenError::ConfigurationInvalid { track, .. }) if track.get() == 0),
    "{opened:?}"
  );
}

/// **L142 — Matroska's `A_MS/ACM` road is not reached** (R11; `mkv_query_codec`,
/// `matroskaenc.c` 3699–3713; `mkv_write_track`, 2025–2035, 2125–2127):
/// Matroska writes an audio codec it names not behind `A_MS/ACM`, in
/// RIFF's format, and its query admits such a codec only below the normal
/// compliance, which the context keeps. Every audio codec libavcodec
/// describes, its ticket a PCM track's recoded, is opened into Matroska:
/// refused, or its header written under a codec id of Matroska's own —
/// none behind `A_MS/ACM`. A release whose query admits one turns it red,
/// for the road's audit.
///
/// PLANT: the codec query's answer unread, a codec Matroska names not
/// admitted.
#[test]
fn l142_matroskas_acm_road_is_not_reached() {
  let Some(corpus) = Corpus::new() else { return };
  let pcm = pcm_mkv(&corpus);
  let mut opened = 0;
  let mut descriptor = core::ptr::null();
  loop {
    // SAFETY: `avcodec_descriptor_next` walks libavcodec's static table,
    // each entry live for the program; its `id` and `type_` are the
    // table's own values.
    let (id, kind) = unsafe {
      descriptor = ffmpeg_next::ffi::avcodec_descriptor_next(descriptor);
      if descriptor.is_null() {
        break;
      }
      ((*descriptor).id, (*descriptor).type_)
    };
    if kind != ffmpeg_next::ffi::AVMediaType::AVMEDIA_TYPE_AUDIO {
      continue;
    }
    let target = output(&corpus, &format!("l142-{}.mkv", id as i32));
    let result = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::MATROSKA,
      vec![recoded(table_of(&pcm, TrackKind::Audio).remove(0), id, &[])],
      &[],
      PacketLimits::default(),
    );
    if let Ok((muxer, _)) = result {
      drop(muxer);
      opened += 1;
      let header = std::fs::read(&target).expect("the header");
      assert!(
        !header.windows(8).any(|window| window == b"A_MS/ACM"),
        "{id:?}: written behind A_MS/ACM"
      );
    }
  }
  assert!(
    opened > 10,
    "the premise: Matroska's own audio codecs open, {opened}"
  );
}

/// **L143 — FLV refuses an HEVC, AV1, VP9 or VVC track of no matrix
/// coefficients, which its reader would read back as RGB** (R11, Q868;
/// `flv_write_metadata_packet`, `flvenc.c` 555–608;
/// `flv_update_video_color_info`, `flvdec.c` 1261–1262): FLV's metadata
/// packet states a track's matrix where it is specified, and its reader
/// keeps the colour information in a zeroed context, so that an absent one
/// reads back as zero, `AVCOL_SPC_RGB` — a false claim, refused by name
/// (`MuxOpenError::ColourDescription`) before anything is written. HEVC
/// and VP9 of BT.709, and of RGB stated, open; H.264, whose metadata packet
/// FLV writes not, opens of none.
///
/// PLANT: the matrix unjudged, the first table opened.
#[test]
fn l143_flv_refuses_a_track_whose_matrix_would_read_back_rgb() {
  use ffmpeg_next::ffi::AVColorSpace as Space;
  let Some(corpus) = Corpus::new() else { return };
  let (row, _) = recoded_fixture(&corpus, &[]);
  let hevc = |space: Space| {
    reticketed(
      restated(
        &row,
        ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
        &hevc_base(),
        None,
        None,
      ),
      |par| par.color_space = space,
    )
  };
  #[rustfmt::skip]
  let vp9_file = generated(&corpus, "vp9-sar.webm", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25", "-frames:v", "3",
    "-c:v", "libvpx-vp9", "-aspect", "16:9",
  ]);
  let vp9 = |space: Space| {
    reticketed(table_of(&vp9_file, TrackKind::Video).remove(0), |par| {
      par.color_space = space;
    })
  };
  for (name, row) in [
    ("l143-hevc.flv", hevc(Space::AVCOL_SPC_UNSPECIFIED)),
    ("l143-vp9.flv", vp9(Space::AVCOL_SPC_UNSPECIFIED)),
  ] {
    let opened = opened_flv(&corpus, name, vec![row]);
    assert!(
      matches!(opened, Err(MuxOpenError::ColourDescription { track }) if track.get() == 0),
      "{name}: {opened:?}"
    );
  }
  let (h264, _) = recoded_fixture(&corpus, &[]);
  let h264 = reticketed(h264, |par| par.color_space = Space::AVCOL_SPC_UNSPECIFIED);
  for (name, row) in [
    ("l143-hevc-709.flv", hevc(Space::AVCOL_SPC_BT709)),
    ("l143-hevc-rgb.flv", hevc(Space::AVCOL_SPC_RGB)),
    ("l143-vp9-709.flv", vp9(Space::AVCOL_SPC_BT709)),
    ("l143-h264.flv", h264),
  ] {
    opened_flv(&corpus, name, vec![row]).unwrap_or_else(|error| panic!("{name}: {error:?}"));
  }
}

/// `row`, its ticket carrying the coded side data `kind` of `bytes`, the
/// libavutil struct it names.
fn with_coded(
  row: Described,
  kind: ffmpeg_next::ffi::AVPacketSideDataType,
  bytes: &[u8],
) -> Described {
  reticketed(row, |par| {
    // SAFETY: `par` is live, its coded side data its own;
    // `av_packet_side_data_new` appends an entry of `bytes.len()` bytes it
    // allocates, which the copy fills.
    unsafe {
      let entry = ffmpeg_next::ffi::av_packet_side_data_new(
        &mut par.coded_side_data,
        &mut par.nb_coded_side_data,
        kind,
        bytes.len(),
        0,
      );
      assert!(!entry.is_null(), "the side data's entry");
      core::ptr::copy_nonoverlapping(bytes.as_ptr(), (*entry).data, bytes.len());
    }
  })
}

/// Native-endian words, as a libavutil struct holds them.
fn words(values: &[i32]) -> Vec<u8> {
  values
    .iter()
    .flat_map(|value| value.to_ne_bytes())
    .collect()
}

/// An `AVMasteringDisplayMetadata`: its primaries and white point each
/// `chroma`, its luminances `luminance`, both stated.
fn mastering(chroma: (i32, i32), luminance: (i32, i32)) -> Vec<u8> {
  let mut fields = Vec::new();
  for _ in 0..8 {
    fields.extend([chroma.0, chroma.1]);
  }
  fields.extend([luminance.0, luminance.1, luminance.0, luminance.1, 1, 1]);
  words(&fields)
}

/// **L144 — a coded side data value the container writes in fewer bits
/// than it holds, or reads back into fewer, is refused at open** (R11,
/// Q868; `movenc.c` 2659–2735, 2384–2393; `mov.c` 6684–6814;
/// `flvdec.c` 63–68): MP4's
/// content light level of 70 000, which it writes in 16 bits and reads
/// back 4464, and its mastering display's chromaticity of 2, past 65 535
/// fifty-thousandths; MOV's mastering luminance of 214 749 cd/m², past
/// `INT_MAX` ten-thousandths, which its reader reads back negative, and
/// its ambient illuminance of 214 749 lux, past `INT_MAX` ten-thousandths,
/// and its stereo field of view past `INT_MAX` thousandths of a degree; FLV's
/// light level of 70 000, which its reader keeps in 16 bits — each refused
/// by name (`MuxOpenError::CodedSideData`), nothing written. The bounds
/// themselves open: 65 535, 214 748; MP4, which writes no field of view,
/// opens of one.
///
/// PLANT: MP4's light level unjudged, its first table opened.
#[test]
fn l144_a_coded_side_data_value_past_its_field_is_refused() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let (h264, _) = recoded_fixture(&corpus, &[]);
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let video = || table_of(&source, TrackKind::Video).remove(0);
  let hevc = || {
    restated(
      &h264,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
      &hevc_base(),
      None,
      None,
    )
  };
  let light = |cll: i32| words(&[cll, 400]);
  let stereo = |fov: i32| words(&[1, 0, 0, 0, 0, 0, 1, fov, 1]);
  let refused = |name: &str, container: &str, row: Described, kind: T| {
    let opened = opened_in(&corpus, name, container, vec![row]);
    assert!(
      matches!(opened, Err(MuxOpenError::CodedSideData { track, kind: of }) if track.get() == 0 && of == kind as i32),
      "{name}: {opened:?}"
    );
  };
  let taken = |name: &str, container: &str, row: Described| {
    opened_in(&corpus, name, container, vec![row])
      .unwrap_or_else(|error| panic!("{name}: {error:?}"));
  };
  let cll = T::AV_PKT_DATA_CONTENT_LIGHT_LEVEL;
  let mdcv = T::AV_PKT_DATA_MASTERING_DISPLAY_METADATA;
  let stereo3d = T::AV_PKT_DATA_STEREO3D;
  refused(
    "l144-cll.mp4",
    "mp4",
    with_coded(video(), cll, &light(70_000)),
    cll,
  );
  taken(
    "l144-cll-max.mp4",
    "mp4",
    with_coded(video(), cll, &light(65_535)),
  );
  refused(
    "l144-chroma.mp4",
    "mp4",
    with_coded(video(), mdcv, &mastering((2, 1), (1000, 1))),
    mdcv,
  );
  refused(
    "l144-luminance.mov",
    "mov",
    with_coded(video(), mdcv, &mastering((1, 3), (214_749, 1))),
    mdcv,
  );
  taken(
    "l144-luminance-max.mov",
    "mov",
    with_coded(video(), mdcv, &mastering((1, 3), (214_748, 1))),
  );
  let amve = T::AV_PKT_DATA_AMBIENT_VIEWING_ENVIRONMENT;
  refused(
    "l144-illuminance.mov",
    "mov",
    with_coded(video(), amve, &words(&[214_749, 1, 1, 3, 1, 3])),
    amve,
  );
  taken(
    "l144-illuminance-max.mov",
    "mov",
    with_coded(video(), amve, &words(&[214_748, 1, 1, 3, 1, 3])),
  );
  refused(
    "l144-fov.mov",
    "mov",
    with_coded(video(), stereo3d, &stereo(2_147_484)),
    stereo3d,
  );
  taken(
    "l144-fov.mp4",
    "mp4",
    with_coded(video(), stereo3d, &stereo(2_147_484)),
  );
  refused(
    "l144-cll.flv",
    "flv",
    with_coded(hevc(), cll, &light(70_000)),
    cll,
  );
  taken(
    "l144-cll-max.flv",
    "flv",
    with_coded(hevc(), cll, &light(65_535)),
  );
}

/// **L145 — WebM refuses a stereo mode it defines not** (R11, Q868;
/// `mkv_write_stereo_mode`, `matroskaenc.c` 1640–1731; `matroska.h`
/// 402–424): WebM's check of a track's Matroska stereo mode wants its bit
/// mask, so that checkerboard, lines and columns are written into WebM,
/// which defines none of them — a false claim — and frame sequence fails
/// the header; each refused by name (`MuxOpenError::StereoMode`) before
/// anything is written. Side by side opens, and Matroska takes
/// checkerboard.
///
/// PLANT: the stereo mode unjudged, WebM's checkerboard opened.
#[test]
fn l145_webm_refuses_a_stereo_mode_it_defines_not() {
  use ffmpeg_next::ffi::{AVPacketSideDataType as T, AVStereo3DType as S};
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let vp9 = generated(&corpus, "vp9-sar.webm", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25", "-frames:v", "3",
    "-c:v", "libvpx-vp9", "-aspect", "16:9",
  ]);
  let stereo = |kind: S, inverted: bool| {
    with_coded(
      table_of(&vp9, TrackKind::Video).remove(0),
      T::AV_PKT_DATA_STEREO3D,
      &words(&[kind as i32, i32::from(inverted), 0, 0, 0, 0, 1, 0, 1]),
    )
  };
  for (name, kind, inverted) in [
    ("checkerboard", S::AV_STEREO3D_CHECKERBOARD, false),
    ("lines", S::AV_STEREO3D_LINES, true),
    ("columns", S::AV_STEREO3D_COLUMNS, false),
    ("frames", S::AV_STEREO3D_FRAMESEQUENCE, false),
  ] {
    let opened = opened_in(
      &corpus,
      &format!("l145-{name}.webm"),
      "webm",
      vec![stereo(kind, inverted)],
    );
    assert!(
      matches!(opened, Err(MuxOpenError::StereoMode { track }) if track.get() == 0),
      "{name}: {opened:?}"
    );
  }
  opened_in(
    &corpus,
    "l145-side.webm",
    "webm",
    vec![stereo(S::AV_STEREO3D_SIDEBYSIDE, false)],
  )
  .expect("side by side");
  opened_in(
    &corpus,
    "l145-checkerboard.mkv",
    "matroska",
    vec![stereo(S::AV_STEREO3D_CHECKERBOARD, false)],
  )
  .expect("Matroska's checkerboard");
}

/// An `AVMasteringDisplayMetadata` of BT.709's primaries and D65's white
/// point in fifty-thousandths, but `white`, of luminances `min` and `max`
/// in ten-thousandths of a candela, both parts stated.
fn display(white: (i32, i32), min: i32, max: i32) -> Vec<u8> {
  let mut fields = Vec::new();
  for (x, y) in [(32_000, 16_500), (15_000, 30_000), (7_500, 3_000)] {
    fields.extend([x, 50_000, y, 50_000]);
  }
  fields.extend([white.0, 50_000, white.1, 50_000]);
  fields.extend([min, 10_000, max, 10_000, 1, 1]);
  words(&fields)
}

/// **L147 — FLV reports a coded side data entry its reader rebuilds
/// otherwise, of what it reads back** (R12, Codex R11; R13, Codex R12 3
/// and the ruled letter: the report says what reads back;
/// `flv_write_metadata_packet`, `flvenc.c` 611–662;
/// `flv_update_video_color_info`, `flvdec.c` 1246–1321): FLV's metadata
/// packet writes a VP9 track's content light level whole, and its reader
/// rebuilds it only of MaxCLL and MaxFALL both nonzero — a MaxCLL alone,
/// and a MaxFALL alone, read back of no entry, each reported at open as
/// lost (`Uncarried::CodedSideData`, `CodedSideDataReadBack::Lost`), the
/// file's packets those written; both nonzero read back as stated, of no
/// line. Its reader rebuilds a mastering display's primaries only of every
/// coordinate above zero and its luminance only of both bounds above zero,
/// each value its AMF double kept in a float and made a rational again by
/// `av_d2q`: the report names, of every display, exactly what FFmpeg's
/// reader rebuilds — read back here — where that is not the display
/// declared: a display of a zero minimum luminance reads back of its
/// primaries alone, one of a zero white point of its luminance alone, and
/// one of BT.709's primaries and 0.005 cd/m² of its values to a float's
/// precision (`CodedSideDataReadBack::MasteringDisplay`, each value the
/// file's); one of values a float keeps and `av_d2q` makes again — halves,
/// one and a thousand cd/m² — reads back whole, of no line.
///
/// PLANT: MaxFALL unjudged, the MaxCLL alone unreported; MaxCLL unjudged,
/// the MaxFALL alone unreported; the line pushed where both are nonzero
/// too; the minimum luminance unjudged; the white point unjudged; the
/// values compared not, BT.709's display unreported; the values read back
/// of the double, not the float, BT.709's display unreported; the values
/// reported as declared, not as read back.
#[test]
fn l147_flv_reports_a_coded_side_data_entry_its_reader_rebuilds_otherwise() {
  use ffmpeg_next::ffi::{AVColorSpace as Space, AVPacketSideDataType as T};
  use mediaencode_ffmpeg::CodedSideDataReadBack as Back;
  use mediaio_ffmpeg::Ratio;
  let Some(corpus) = Corpus::new() else { return };
  let source = vp9_webm(&corpus);
  let (_, frames) = first_track(&source, TrackKind::Video, 3);
  let frames: Vec<Video> = frames.iter().map(video_of).collect();
  let cll = T::AV_PKT_DATA_CONTENT_LIGHT_LEVEL;
  let mdcv = T::AV_PKT_DATA_MASTERING_DISPLAY_METADATA;
  let white = (15_635, 16_450);
  let mut halves = Vec::new();
  for _ in 0..8 {
    halves.extend([25_000, 50_000]);
  }
  halves.extend([10_000, 10_000, 10_000_000, 10_000, 1, 1]);
  // (name, kind, the entry, its light level's line, whether a display's
  // line is due).
  for (name, kind, bytes, light, due) in [
    (
      "l147-cll-only.flv",
      cll,
      words(&[1000, 0]),
      Some(Back::Lost),
      true,
    ),
    (
      "l147-fall-only.flv",
      cll,
      words(&[0, 400]),
      Some(Back::Lost),
      true,
    ),
    ("l147-both.flv", cll, words(&[1000, 400]), None, false),
    (
      "l147-minimum-zero.flv",
      mdcv,
      display(white, 0, 10_000_000),
      None,
      true,
    ),
    (
      "l147-white-zero.flv",
      mdcv,
      display((0, 16_450), 50, 10_000_000),
      None,
      true,
    ),
    (
      "l147-display.flv",
      mdcv,
      display(white, 50, 10_000_000),
      None,
      true,
    ),
    ("l147-halves.flv", mdcv, words(&halves), None, false),
  ] {
    let row = with_coded(
      reticketed(table_of(&source, TrackKind::Video).remove(0), |par| {
        par.color_space = Space::AVCOL_SPC_BT709;
      }),
      kind,
      &bytes,
    );
    let target = output(&corpus, name);
    let (mut muxer, report) = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new("flv"),
      vec![row],
      &[],
      PacketLimits::default(),
    )
    .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    for (index, frame) in frames.iter().enumerate() {
      let at = 40 * index as i64;
      muxer
        .write_video(video_at(frame, Some(at), at))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    }
    muxer.finish().expect("finished");
    // What FFmpeg's reader rebuilds.
    let back = table_of(&target, TrackKind::Video).remove(0);
    let entry = back
      .side_data()
      .coded_side_data()
      .iter()
      .find(|entry| entry.kind() == kind as i32)
      .map(|entry| entry.data().to_vec());
    let word = |bytes: &[u8], at: usize| {
      i32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
    };
    let ratios = |bytes: &[u8], at: &[usize]| -> Vec<Ratio> {
      at.iter()
        .map(|&at| Ratio::new(word(bytes, at), word(bytes, at + 4)))
        .collect()
    };
    let same = |a: &[Ratio], b: &[Ratio]| {
      a.iter().zip(b).all(|(a, b)| {
        i64::from(a.num()) * i64::from(b.den()) == i64::from(b.num()) * i64::from(a.den())
      })
    };
    let expected = if kind == cll {
      if light.is_none() {
        assert_eq!(entry, Some(bytes.clone()), "{name}: read back as stated");
      } else {
        assert_eq!(entry, None, "{name}: read back of no entry");
      }
      light
    } else {
      let primaries_at = [0, 8, 16, 24, 32, 40, 48, 56];
      let luminance_at = [64, 72];
      match &entry {
        None => Some(Back::Lost),
        Some(read) => {
          let primaries = (word(read, 80) != 0).then(|| ratios(read, &primaries_at));
          let luminance = (word(read, 84) != 0).then(|| ratios(read, &luminance_at));
          let kept = |back: &Option<Vec<Ratio>>, at: &[usize], flag: usize| match back {
            Some(back) => word(&bytes, flag) != 0 && same(&ratios(&bytes, at), back),
            None => word(&bytes, flag) == 0,
          };
          (!(kept(&primaries, &primaries_at, 80) && kept(&luminance, &luminance_at, 84))).then(
            || Back::MasteringDisplay {
              primaries: primaries.map(|values| values.try_into().expect("eight")),
              luminance: luminance.map(|values| values.try_into().expect("two")),
            },
          )
        }
      }
    };
    assert_eq!(expected.is_some(), due, "{name}: the premise, a line due");
    let expected: Vec<Uncarried> = expected
      .into_iter()
      .map(|read_back| Uncarried::CodedSideData {
        track: TrackIndex::new(0),
        kind: kind as i32,
        name: mediaio_ffmpeg::extras::packet_side_data_name(kind as i32),
        read_back,
      })
      .collect();
    assert_eq!(
      lines(&report, |line| matches!(
        line,
        Uncarried::CodedSideData { .. }
      )),
      expected,
      "{name}: the report, what reads back"
    );
    assert_eq!(
      packets(&target)[0]
        .iter()
        .map(|seen| seen.bytes.clone())
        .collect::<Vec<_>>(),
      frames
        .iter()
        .map(|frame| frame.data().as_ref().to_vec())
        .collect::<Vec<_>>(),
      "{name}: the packets as written"
    );
  }
}

/// A video track's sample aspect ratios as libavformat holds them for the
/// first video stream of `path`: the stream's and its parameters'.
fn stated_ratios(path: &Path) -> ((i32, i32), (i32, i32)) {
  let input = ffmpeg_next::format::input(path).expect("open");
  let stream = input
    .streams()
    .find(|stream| stream.parameters().medium() == ffmpeg_next::media::Type::Video)
    .expect("a video stream");
  // SAFETY: `stream` keeps its `AVStream`, and its parameters, live for the
  // reads of two plain `AVRational`s.
  unsafe {
    let st = &*stream.as_ptr();
    let par = &*st.codecpar;
    (
      (st.sample_aspect_ratio.num, st.sample_aspect_ratio.den),
      (par.sample_aspect_ratio.num, par.sample_aspect_ratio.den),
    )
  }
}

/// **L148 — a track's aspect ratio is libavformat's own guess, as FFmpeg's
/// tool takes it, and round-trips** (R12, ruled; Q869 L11;
/// `av_guess_sample_aspect_ratio`, `avformat.c` 784–805): the stream's,
/// where it states one, whatever the parameters state — an H.264 MP4 whose
/// `pasp` says 3/2 and whose VUI says 10/11 takes 3/2, written into MP4's
/// `pasp` and Matroska's display size and read back 3/2; the stream's
/// alone — ProRes's MOV, of no ratio in its parameters, takes `pasp`'s
/// 10/11; the parameters' alone — an H.264 transport stream, whose
/// container states none, takes the VUI's 10/11, written into MP4's
/// `pasp` and read back 10/11.
///
/// PLANT: the stream's taken only where the parameters state none (R11's
/// rule), the first source's ticket 10/11; the parameters' alone, ProRes's
/// ticket of none; the stream's alone, the transport stream's of none.
#[test]
fn l148_a_tracks_aspect_ratio_is_libavformats_guess_and_round_trips() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let vui = generated(&corpus, "l148-vui.mp4", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25", "-frames:v", "3",
    "-c:v", "libx264", "-vf", "setsar=10/11",
  ]);
  let vui = vui.to_str().expect("a UTF-8 path").to_owned();
  #[rustfmt::skip]
  let both = generated(&corpus, "l148-both.mp4", &[
    "-i", &vui, "-c", "copy", "-aspect", "2:1",
  ]);
  #[rustfmt::skip]
  let prores = generated(&corpus, "prores-sar.mov", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25", "-frames:v", "3",
    "-c:v", "prores_ks", "-vf", "setsar=10/11",
  ]);
  #[rustfmt::skip]
  let codec = generated(&corpus, "l148-codec.ts", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25", "-frames:v", "3",
    "-c:v", "libx264", "-vf", "setsar=10/11",
  ]);
  let ratio = |path: &Path| {
    let ratio = table_of(path, TrackKind::Video)
      .remove(0)
      .side_data()
      .sample_aspect_ratio();
    (ratio.num(), ratio.den())
  };
  // Every case judged, its mismatches gathered, so that each shows.
  let mut wrong = Vec::new();
  for (source, stated, guess, targets) in [
    (
      &both,
      ((3, 2), (10, 11)),
      (3, 2),
      &[("mp4", "l148-both-copy.mp4"), ("matroska", "l148-both.mkv")][..],
    ),
    (
      &prores,
      ((10, 11), (0, 1)),
      (10, 11),
      &[("matroska", "l148-prores.mkv")][..],
    ),
    (
      &codec,
      ((0, 1), (10, 11)),
      (10, 11),
      &[("mp4", "l148-codec.mp4")][..],
    ),
  ] {
    let name = source
      .file_name()
      .and_then(|name| name.to_str())
      .unwrap_or_default();
    assert_eq!(
      stated_ratios(source),
      stated,
      "{name}: the premise, the stream's and the parameters'"
    );
    if ratio(source) != guess {
      wrong.push(format!(
        "{name}: the source's ticket {:?}, not {guess:?}",
        ratio(source)
      ));
    }
    for &(container, target) in targets {
      let target = output(&corpus, target);
      remux_through_ffmpeg(source, ContainerName::new(container), &target);
      if ratio(&target) != guess {
        wrong.push(format!(
          "{name} into {container}: read back {:?}, not {guess:?}",
          ratio(&target)
        ));
      }
    }
  }
  assert!(wrong.is_empty(), "{wrong:#?}");
}

/// **L149 — MP4 refuses a sample past what its table of a track's samples
/// holds** (R12, ruled; `ff_mov_write_packet`, `movenc.c` 7228–7244;
/// `av_realloc_array`, `libavutil/mem.c` 155–159, 217–223): movenc grows a
/// track's table of samples 1024 entries at a time through an allocation
/// libavutil refuses past `INT_MAX` bytes — 29 826 048 entries of 72 bytes,
/// the unit law `movs_sample_table_holds_what_its_allocation_does` — and
/// fails the write after its bytes are in the file. The bound lowered:
/// three H.264 samples taken, the fourth refused by name
/// (`PayloadRule::SampleTable`), handed back untouched, the file read back
/// of three; six one-block E-AC-3 frames make one entry, five more are
/// held, the twelfth, whose sample is the second, refused; a `mov_text`
/// track keeps room for the empty sample MP4's trailer writes at the last
/// cue's end — two cues, each of a gap before it, make four entries, the
/// fifth kept, and a third cue at the second's end is refused; MP4's
/// chapter track, a sample a chapter, holds no more: three chapters refused
/// at open (`MuxOpenError::ChapterCount`), nothing written, two opened.
///
/// PLANT: the table unjudged, the fourth H.264 sample taken; E-AC-3 counted
/// a packet an entry, the second frame refused; a cue's empty sample
/// uncounted, the third cue taken; the trailer's room not kept, the third
/// cue taken; the chapters unjudged, the three opened.
#[test]
fn l149_mp4_refuses_a_sample_past_its_sample_table() {
  let Some(corpus) = Corpus::new() else { return };
  let lowered = |entries| MuxOptions::new().with_lowered_table_bound(entries);
  macro_rules! taken {
    ($result:expr, $what:expr) => {
      $result
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{}: {error:?}", $what))
    };
  }

  // H.264: a sample a packet.
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (table, frames) = first_track(&source, TrackKind::Video, 4);
  let target = output(&corpus, "l149.mp4");
  let mut muxer = muxer_with(&target, ContainerName::MP4, table, lowered(3));
  for frame in &frames[..3] {
    taken!(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(frame))),
      "a sample within the table"
    );
  }
  let fourth = VideoTrackPacket::new(TrackIndex::new(0), video_of(&frames[3]));
  let (refusal, back) = by_container(refusing!(muxer.write_video(fourth.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::SampleTable),
    "the fourth sample"
  );
  untouched!(fourth, back);
  muxer.finish().expect("finished");
  assert_eq!(packets(&target)[0].len(), 3, "the file of three samples");

  // E-AC-3: six one-block frames joined into a sample, an entry.
  let (source, _, one) = eac3_frames(&corpus);
  let mut muxer = muxer_with(
    &output(&corpus, "l149-eac3.mp4"),
    ContainerName::MP4,
    table_of(&source, TrackKind::Audio),
    lowered(1),
  );
  for index in 0..11 {
    taken!(
      muxer.write_audio(audio_ticks(&one, index * 256, 256)),
      "the first sample, then a run held"
    );
  }
  let twelfth = audio_ticks(&one, 11 * 256, 256);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(twelfth.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::SampleTable),
    "the second sample"
  );
  untouched!(twelfth, back);

  // `mov_text`: a cue and the empty sample before it, and the trailer's.
  let source = mov_text_ms_mp4(&corpus);
  let (table, cues) = first_track(&source, TrackKind::Subtitle, 1);
  let base = table[0].timebase();
  let cue = subtitle_of(&cues[0]);
  let mut muxer = muxer_with(
    &output(&corpus, "l149-cues.mp4"),
    ContainerName::MP4,
    table,
    lowered(5),
  );
  taken!(
    muxer.write_subtitle(cue_on(0, &cue, base, (1000, 1000))),
    "the empty sample at zero and the first cue"
  );
  taken!(
    muxer.write_subtitle(cue_on(0, &cue, base, (3000, 1000))),
    "the empty sample at its end and the second cue, the trailer's room kept"
  );
  let third = cue_on(0, &cue, base, (4000, 1000));
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(third.clone())));
  assert_eq!(refusal, payload(PayloadRule::SampleTable), "the third cue");
  untouched!(third, back);
  muxer
    .finish()
    .expect("finished, the trailer's empty sample in the table");

  // MP4's chapter track: a sample a chapter.
  let chapters: Vec<Chapter<Ffmpeg>> = (0..3)
    .map(|index| chapter_of(index, index * 100, index * 100 + 100, Some("a title")))
    .collect();
  let video = h264_aac(&corpus, "h264-aac.mp4");
  let refused = output(&corpus, "l149-chapters.mp4");
  let opened = FfmpegOwnedMuxer::open_with(
    File::create(&refused).expect("create"),
    ContainerName::MP4,
    table_of(&video, TrackKind::Video),
    &chapters,
    lowered(2),
  );
  assert!(
    matches!(opened, Err(MuxOpenError::ChapterCount { count: 3 })),
    "three chapters: {:?}",
    opened.map(drop)
  );
  assert_eq!(
    std::fs::metadata(&refused).expect("the file").len(),
    0,
    "nothing written"
  );
  FfmpegOwnedMuxer::open_with(
    File::create(output(&corpus, "l149-chapters-two.mp4")).expect("create"),
    ContainerName::MP4,
    table_of(&video, TrackKind::Video),
    &chapters[..2],
    lowered(2),
  )
  .expect("two chapters");
}

/// **L150 — MP4 counts a track's sample descriptions as movenc makes them,
/// refusing the 1025th** (R13, Codex R12 1 and the ruled letter;
/// `ff_mov_write_packet`, `movenc.c` 7044–7074; `mov_write_single_packet`,
/// 7412–7429; `mov_read_stsd`, `mov.c` 3338): movenc makes a sample description of
/// each configuration a packet brings that none of the track's holds, byte
/// for byte, and FFmpeg's reader refuses the whole file past 1024. A FLAC
/// track, its STREAMINFO the first description: 1022 packets each of a
/// STREAMINFO of its own make 1023; one of the first's, and one of the
/// tenth's, make none; a configuration's packet rewrites the one in use in
/// place, making none, so that the configuration it replaced, brought
/// again, is the 1024th, taken; another, the 1025th, refused by name
/// (`PayloadRule::SampleDescriptions`), handed back untouched; the file
/// read back.
///
/// PLANT: the descriptions uncounted, the 1025th taken; the rewrite in
/// place not mirrored, the 1025th taken as the 1024th.
#[test]
fn l150_mp4_counts_sample_descriptions_as_movenc_makes_them() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  macro_rules! taken {
    ($result:expr, $what:expr) => {
      $result
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{}: {error:?}", $what))
    };
  }
  #[rustfmt::skip]
  let source = generated(&corpus, "l150.flac", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "2", "-c:a", "flac",
  ]);
  let (table, frames) = first_track(&source, TrackKind::Audio, 1);
  let first = table[0].side_data().extradata().to_vec();
  assert_eq!(first.len(), 34, "the premise: one STREAMINFO");
  let frame = audio_of(&frames[0]);
  // A STREAMINFO of its own: the first's, its MD5 signature `k`.
  let streaminfo = |k: u128| {
    let mut info = first.clone();
    info[18..34].copy_from_slice(&k.to_le_bytes());
    assert_ne!(info, first, "the premise: another configuration");
    info
  };
  let target = output(&corpus, "l150.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let mut at = 0;
  let mut bringing = |configuration: &[u8], payload: bool| {
    let mut packet = if payload {
      frame.clone()
    } else {
      audio_holding(&frame, &[])
    };
    packet
      .extra_mut()
      .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, configuration)]);
    at += 4608;
    audio_ticks(&packet, at, if payload { 4608 } else { 0 })
  };
  for k in 1..=1022 {
    taken!(
      muxer.write_audio(bringing(&streaminfo(k), true)),
      format!("description {}", k + 1)
    );
  }
  taken!(
    muxer.write_audio(bringing(&first, true)),
    "the first's again, no new one"
  );
  taken!(
    muxer.write_audio(bringing(&streaminfo(9), true)),
    "the tenth's again, no new one"
  );
  taken!(
    muxer.write_audio(bringing(&streaminfo(5000), false)),
    "a configuration's packet, the tenth rewritten in place"
  );
  taken!(
    muxer.write_audio(bringing(&streaminfo(9), true)),
    "the tenth's replaced configuration, the 1024th"
  );
  let past = bringing(&streaminfo(6000), true);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::SampleDescriptions),
    "the 1025th"
  );
  untouched!(past, back);
  muxer.finish().expect("finished");
  assert_eq!(
    packets(&target)[0].len(),
    1025,
    "read back, its 1024 descriptions: every sample written, the configuration's packet none"
  );
}

/// **L151 — a packet of no new extradata allocates nothing for its track's
/// sample descriptions** (R14, Codex R13 1): the muxer judges a packet's
/// configuration against the descriptions it mirrors on borrowed bytes,
/// and owns only a configuration the packet adds or changes, applied once
/// the packet is written. An AAC track of 65 descriptions, each of 64 KiB,
/// writes a packet of no new extradata allocating less than 1 MiB — the
/// descriptions it holds 4 MiB — and one bringing a 66th allocates it.
///
/// PLANT: the descriptions cloned at each packet, as before, 4 MiB a packet.
#[test]
fn l151_a_packet_of_no_new_extradata_allocates_nothing_for_descriptions() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let source = audio_file(&corpus, "l151.mp4", "aac");
  let (table, frames) = first_track(&source, TrackKind::Audio, 1);
  // The source's first frame, its priming, read back marked discarded: a
  // track of nothing else spans no time MP4 can write (R22).
  let frame = audio_of(&frames[0]).with_flags(PacketFlags::KEY);
  let mut muxer = muxer_into(&output(&corpus, "l151.mp4"), ContainerName::MP4, table);
  let configuration = |k: u8| {
    let mut bytes = vec![k; 64 * 1024];
    bytes[0] = 0x11;
    bytes
  };
  let at = |index: i64, bringing: Option<&[u8]>| {
    let mut packet = frame.clone();
    if let Some(bytes) = bringing {
      packet
        .extra_mut()
        .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, bytes)]);
    }
    audio_ticks(&packet, index * 1024, 1024)
  };
  for k in 1..=64_u8 {
    muxer
      .write_audio(at(i64::from(k), Some(&configuration(k))))
      .map_err(|error| error.map_packet(drop))
      .expect("a description of its own");
  }
  let plain = at(65, None);
  let before = allocated();
  muxer
    .write_audio(plain)
    .map_err(|error| error.map_packet(drop))
    .expect("a packet of no new extradata");
  let spent = allocated() - before;
  assert!(
    spent < 1024 * 1024,
    "a packet of no new extradata allocated {spent} bytes"
  );
  let bringing = at(66, Some(&configuration(65)));
  let before = allocated();
  muxer
    .write_audio(bringing)
    .map_err(|error| error.map_packet(drop))
    .expect("a 66th description");
  let spent = allocated() - before;
  assert!(
    spent >= 64 * 1024,
    "the 66th description, owned once: {spent} bytes"
  );
  muxer.finish().expect("finished");
}

/// **L152 — VP9's first sample, the superframe its filter makes of the
/// frames it held, is its first description, byte for byte** (R14, Codex
/// R13 2; `ff_mov_write_packet`, `movenc.c` 7024–7074;
/// `merge_superframe`, `vp9_superframe.c` 52–98): an MP4 VP9 track of no
/// configuration takes its first sample as its configuration — two hidden
/// frames and the frame shown after them, joined into one superframe and
/// its index. 1023 frames of configurations of their own make 1024
/// descriptions; a frame whose new extradata is that superframe, byte for
/// byte, finds the first, taken; another is the 1025th, refused
/// (`PayloadRule::SampleDescriptions`); the file read back.
///
/// PLANT: the joined first sample not held, as before, the superframe's
/// configuration the 1025th.
#[test]
fn l152_vp9s_first_superframe_is_its_first_description() {
  use ffmpeg_next::ffi::{AVPacketSideDataType as T, av_freep};
  let Some(corpus) = Corpus::new() else { return };
  let source = vp9_webm(&corpus);
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let row = reticketed(table_of(&source, TrackKind::Video).remove(0), |par| {
    // SAFETY: the parameters' extradata is libavutil's, freed by `av_freep`,
    // which leaves it null; its size follows.
    unsafe { av_freep(core::ptr::addr_of_mut!(par.extradata).cast()) };
    par.extradata_size = 0;
  });
  assert!(
    row.side_data().extradata().is_empty(),
    "the premise: no configuration"
  );
  let target = output(&corpus, "l152.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, vec![row]);
  let hidden = |tag: u8| vec![0x80, tag, tag];
  let shown = vec![0x82, 9, 9, 9];
  let mut at = 0;
  let mut write = |bytes: &[u8], bringing: Option<&[u8]>, what: &str| {
    let mut packet = video_holding(&frame, bytes);
    if let Some(configuration) = bringing {
      packet
        .extra_mut()
        .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, configuration)]);
    }
    let packet = video_at(&packet, Some(at), at);
    at += 40;
    let result = refusing!(muxer.write_video(packet.clone()));
    (result, packet, what.to_owned())
  };
  for (bytes, what) in [
    (hidden(1), "hidden"),
    (hidden(2), "hidden"),
    (shown.clone(), "shown"),
  ] {
    let (result, _, what) = write(&bytes, None, what);
    result
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("{what}: {error:?}"));
  }
  // The superframe: the frames as they are, then its index — the marker,
  // each size in a byte, the marker.
  let mut superframe = [hidden(1), hidden(2), shown.clone()].concat();
  superframe.extend([0xC2, 3, 3, 4, 0xC2]);
  for k in 1..=1023_u16 {
    let mut configuration = vec![0x82, 7, 7];
    configuration.extend(k.to_le_bytes());
    let (result, _, what) = write(&shown, Some(&configuration), "a description of its own");
    result
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("{what} {k}: {error:?}"));
  }
  let (result, _, what) = write(&shown, Some(&superframe), "the first superframe's bytes");
  result
    .map_err(|error| error.map_packet(drop))
    .unwrap_or_else(|error| panic!("{what}, the first description found: {error:?}"));
  let (result, past, _) = write(&shown, Some(&[0x82, 6, 6, 6]), "another");
  let (refusal, back) = by_container(result);
  assert_eq!(
    refusal,
    payload(PayloadRule::SampleDescriptions),
    "the 1025th"
  );
  untouched!(past, back);
  muxer.finish().expect("finished");
  assert_eq!(
    packets(&target)[0].len(),
    1025,
    "read back, its 1024 descriptions"
  );
}

/// The ISO BMFF boxes of `bytes[at..end]`, each its type, where its body
/// starts and its size.
fn boxes_of(bytes: &[u8], at: usize, end: usize) -> Vec<([u8; 4], usize, u64)> {
  let mut found = Vec::new();
  let mut at = at;
  while at + 8 <= end {
    let word =
      |at: usize| u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let kind = [bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]];
    let (size, header) = match word(at) {
      0 => ((end - at) as u64, 8),
      1 => (
        u64::from_be_bytes(bytes[at + 8..at + 16].try_into().expect("eight bytes")),
        16,
      ),
      size => (u64::from(size), 8),
    };
    if size < header as u64 || at as u64 + size > end as u64 {
      break;
    }
    found.push((kind, at + header, size));
    at += size as usize;
  }
  found
}

/// The first box of `kind` among `boxes`: its body's start and its end.
fn box_in(bytes: &[u8], (at, end): (usize, usize), kind: &[u8; 4]) -> Option<(usize, usize, u64)> {
  boxes_of(bytes, at, end)
    .into_iter()
    .find(|(found, _, _)| found == kind)
    .map(|(_, body, size)| (body, body - 8 + size as usize, size))
}

/// What the `moov` FFmpeg wrote into `path` holds: its size, and each
/// `trak`'s sample tables' sizes — every box under its `stbl` — in order.
fn written_moov(path: &Path) -> (u64, Vec<Vec<([u8; 4], u64)>>) {
  let bytes = std::fs::read(path).expect("the file");
  let (body, end, size) = box_in(&bytes, (0, bytes.len()), b"moov").expect("a moov");
  let traks = boxes_of(&bytes, body, end)
    .into_iter()
    .filter(|(kind, _, _)| kind == b"trak")
    .map(|(_, body, size)| {
      let end = body - 8 + size as usize;
      let (mdia, mdia_end, _) = box_in(&bytes, (body, end), b"mdia").expect("mdia");
      let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
      let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
      boxes_of(&bytes, stbl, stbl_end)
        .into_iter()
        .map(|(kind, _, size)| (kind, size))
        .collect()
    })
    .collect();
  (size, traks)
}

/// The size of the top-level box of `kind` FFmpeg wrote into `path`.
fn written_box(path: &Path, kind: &[u8; 4]) -> Option<u64> {
  let bytes = std::fs::read(path).expect("the file");
  box_in(&bytes, (0, bytes.len()), kind).map(|(_, _, size)| size)
}

/// `source`'s table, a copy of each track `copies` names after its own
/// tracks, each row as `edit` makes it, and its timed packets in order,
/// each packet's copies before it.
fn copied_source(
  source: &Path,
  copies: &[usize],
  edit: &dyn Fn(usize, Described) -> Described,
) -> (Vec<Described>, Vec<DemuxedPacket<Ffmpeg, FfmpegBytes>>) {
  let mut demuxer = FfmpegOwnedDemuxer::open(source).expect("open");
  let mut files: Vec<_> = demuxer.tracks().iter().map(|_| None).collect();
  let mut timed = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    match packet {
      DemuxedPacket::Attachment(attachment) => {
        let (track, payload) = attachment.into_parts();
        files[track.get()] = Some(payload);
      }
      packet => timed.push(packet),
    }
  }
  let rows: Vec<_> = demuxer.tracks().iter().cloned().collect();
  let mut table = Vec::new();
  for (index, file) in files.into_iter().enumerate() {
    table.push(
      TrackDescription::from_track_info(&*rows[index], file, ticket(&rows[index]))
        .expect("a description"),
    );
  }
  for &copy in copies {
    table.push(
      TrackDescription::from_track_info(&*rows[copy], None, ticket(&rows[copy]))
        .expect("a description"),
    );
  }
  let table: Vec<Described> = table
    .into_iter()
    .enumerate()
    .map(|(index, row)| edit(index, row))
    .collect();
  let tracks = rows.len();
  let mut packets = Vec::new();
  for packet in timed {
    let track = packet.track().get();
    for (at, _) in copies
      .iter()
      .enumerate()
      .filter(|&(_, &copy)| copy == track)
    {
      let to = TrackIndex::new(tracks + at);
      packets.push(match &packet {
        DemuxedPacket::Audio(audio) => {
          DemuxedPacket::Audio(AudioTrackPacket::new(to, audio.packet().clone()))
        }
        DemuxedPacket::Video(video) => {
          DemuxedPacket::Video(VideoTrackPacket::new(to, video.packet().clone()))
        }
        other => panic!("a copy of {other:?}"),
      });
    }
    packets.push(packet);
  }
  (table, packets)
}

/// `source`'s timed packets in order, each written to its track and to
/// every track `copies` names of its own ([`copied_source`]), into
/// `container` at `target` with `chapters`, each row of the table as `edit`
/// makes it; the muxer's `moov` bound before its trailer.
fn bounded_mux(
  (source, container, target): (&Path, ContainerName, &Path),
  copies: &[usize],
  chapters: &[Chapter<Ffmpeg>],
  edit: &dyn Fn(usize, Described) -> Described,
) -> Option<mediaencode_ffmpeg::mux::MovieBoxBound> {
  let (table, packets) = copied_source(source, copies, edit);
  mux_bounded((container, target), table, chapters, packets)
}

/// `packets` written into `container` at `target` of `table` and
/// `chapters`; the muxer's `moov` bound before its trailer.
fn mux_bounded(
  (container, target): (ContainerName, &Path),
  table: Vec<Described>,
  chapters: &[Chapter<Ffmpeg>],
  packets: Vec<DemuxedPacket<Ffmpeg, FfmpegBytes>>,
) -> Option<mediaencode_ffmpeg::mux::MovieBoxBound> {
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    container,
    table,
    chapters,
    PacketLimits::default(),
  )
  .expect("open");
  for packet in packets {
    muxer
      .write_packet(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  let bound = muxer.movie_box_bound();
  muxer.finish().expect("finished");
  bound
}

/// H.264 of a key frame every five frames, and AAC: a second, five key
/// frames.
fn five_keys(corpus: &Corpus) -> PathBuf {
  picture_and_sound(
    corpus,
    "five-keys.mp4",
    &[
      "-c:v",
      "libx264",
      "-preset",
      "medium",
      "-bf",
      "2",
      "-g",
      "5",
      "-keyint_min",
      "5",
      "-sc_threshold",
      "0",
      "-pix_fmt",
      "yuv420p",
    ],
    &["-c:a", "aac", "-ac", "2"],
  )
}

/// The serialized encryption initialization side data of `infos`, each its
/// system id's, key ids' and data's bytes (`av_encryption_init_info_add_side_data`,
/// `libavutil/encryption_info.c` 292–335): a count, then each of four
/// 32-bit sizes and its bytes.
fn encryption_init_info(infos: &[(usize, usize, usize, usize)]) -> Vec<u8> {
  let mut bytes = (infos.len() as u32).to_be_bytes().to_vec();
  for &(system, keys, key, data) in infos {
    for size in [system, keys, key, data] {
      bytes.extend((size as u32).to_be_bytes());
    }
    bytes.extend((0..system + keys * key + data).map(|at| at as u8));
  }
  bytes
}

/// **L153 — the `moov`'s bound is a true upper bound of what FFmpeg
/// writes** (R14, Codex R12 2, ruled: fail closed; `update_size`,
/// `movenc.c` 155–163; `mov_write_moov_tag`, 5339–5453): files varied in tracks, interleaving,
/// chapters, covers and codecs — H.264 and AAC into MP4 and MOV, of one key
/// frame and of five, VP9 alone, a video and four audio tracks
/// interleaved, three chapters and the chapter track made of them, an MP3's
/// cover, `mov_text` cues, PCM, E-AC-3 joined, FLAC of 80 descriptions, a
/// stream's encryption initialization written as `pssh` boxes (refused at
/// open in R19, written again since R21, Q2) — each read back: every
/// `trak` one the bound holds, in order, its every sample table no larger
/// than its bound and its `stsd` no larger than its, and the `moov` no
/// larger than the whole.
///
/// PLANT: the sample-size table's term dropped, its `stsz` larger than its
/// bound; the chunk offsets' term dropped, `stco` larger; the `pssh` boxes
/// dropped, the `moov` larger than its bound; the trailer's two samples
/// dropped, the cue track's `stsz` larger; the chapter track dropped, a
/// `trak` the bound holds not; a description's growth dropped, FLAC's
/// `stsd` larger.
#[test]
fn l153_the_moov_bound_is_a_true_upper_bound() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  let gop = five_keys(&corpus);
  let chapters: Vec<Chapter<Ffmpeg>> = (0..3)
    .map(|index| {
      chapter_of(
        index,
        index * 100,
        index * 100 + 100,
        Some("a chapter's title"),
      )
    })
    .collect();
  let same = |_: usize, row: Described| row;
  let mut judged = 0;
  let mut judge =
    |name: &str, bound: Option<mediaencode_ffmpeg::mux::MovieBoxBound>, target: &Path| {
      let bound = bound.unwrap_or_else(|| panic!("{name}: a bound"));
      let (moov, traks) = written_moov(target);
      let stsd: Vec<_> = traks
        .iter()
        .map(|trak| {
          trak
            .iter()
            .find(|(kind, _)| kind == b"stsd")
            .map(|&(_, size)| size)
        })
        .collect();
      eprintln!(
        "{name}: moov {moov} of bound {}; stsd {stsd:?} of {:?}",
        bound.total, bound.stsd
      );
      assert_eq!(
        (traks.len(), bound.stsd.len()),
        (bound.tables.len(), bound.tables.len()),
        "{name}: each trak one the bound holds"
      );
      assert!(
        moov <= bound.total,
        "{name}: the moov's {moov} bytes past its bound {}",
        bound.total
      );
      for (index, (written, bounds)) in traks.iter().zip(&bound.tables).enumerate() {
        for &(kind, size) in written {
          let kind = if &kind == b"stco" { *b"co64" } else { kind };
          if &kind == b"stsd" {
            assert!(
              size <= bound.stsd[index],
              "{name} track {index}: stsd {size} past {}",
              bound.stsd[index]
            );
            continue;
          }
          let limit = bounds
            .iter()
            .find(|(of, _)| *of == kind)
            .map(|&(_, limit)| limit)
            .unwrap_or_else(|| {
              panic!(
                "{name} track {index}: {} of no bound",
                String::from_utf8_lossy(&kind)
              )
            });
          assert!(
            size <= limit,
            "{name} track {index}: {} of {size} bytes past its bound {limit}",
            String::from_utf8_lossy(&kind)
          );
        }
      }
      judged += 1;
    };
  for (name, source, container, copies, with_chapters) in [
    ("l153-h264-aac.mp4", &h264, "mp4", &[][..], false),
    ("l153-h264-aac.mov", &h264, "mov", &[][..], false),
    ("l153-gop.mp4", &gop, "mp4", &[][..], false),
    ("l153-five.mp4", &h264, "mp4", &[1, 1, 1, 1][..], false),
    ("l153-chapters.mp4", &h264, "mp4", &[][..], true),
    ("l153-chapters.mov", &h264, "mov", &[1][..], true),
  ] {
    let target = output(&corpus, name);
    let bound = bounded_mux(
      (source, ContainerName::new(container), &target),
      copies,
      if with_chapters { &chapters } else { &[] },
      &same,
    );
    judge(name, bound, &target);
  }
  for (name, source) in [
    ("l153-vp9.mp4", vp9_webm(&corpus)),
    ("l153-cover.mp4", corpus.cover_art_mp3()),
    ("l153-cues.mp4", mov_text_ms_mp4(&corpus)),
    ("l153-pcm.mp4", pcm_mov(&corpus)),
    ("l153-eac3.mp4", audio_file(&corpus, "eac3.mkv", "eac3")),
  ] {
    let target = output(&corpus, name);
    let bound = bounded_mux((&source, ContainerName::MP4, &target), &[], &[], &same);
    judge(name, bound, &target);
  }
  // A stream's encryption initialization, two of them its `pssh` boxes and
  // one of neither key ids nor data skipped: 50 088 bytes.
  let init = encryption_init_info(&[(16, 1, 16, 20_000), (16, 0, 16, 0), (16, 0, 16, 30_000)]);
  let target = output(&corpus, "l153-pssh.mp4");
  let bound = bounded_mux(
    (&h264, ContainerName::MP4, &target),
    &[],
    &[],
    &|index, row| {
      if index == 0 {
        with_coded(row, T::AV_PKT_DATA_ENCRYPTION_INIT_INFO, &init)
      } else {
        row
      }
    },
  );
  let bytes = std::fs::read(&target).expect("the file");
  let (body, end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("a moov");
  let pssh: Vec<u64> = boxes_of(&bytes, body, end)
    .into_iter()
    .filter(|(kind, _, _)| kind == b"pssh")
    .map(|(_, _, size)| size)
    .collect();
  assert_eq!(pssh, [20_052, 30_036], "the pssh boxes FFmpeg writes");
  judge("l153-pssh.mp4", bound, &target);
  // FLAC of 80 descriptions, a new configuration each frame.
  #[rustfmt::skip]
  let flac = generated(&corpus, "l153.flac", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "2", "-c:a", "flac",
  ]);
  let (table, frames) = first_track(&flac, TrackKind::Audio, 1);
  let first = table[0].side_data().extradata().to_vec();
  let frame = audio_of(&frames[0]);
  let target = output(&corpus, "l153-flac.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  for k in 0..80_u128 {
    let mut packet = frame.clone();
    if k > 0 {
      let mut info = first.clone();
      info[18..34].copy_from_slice(&k.to_le_bytes());
      packet
        .extra_mut()
        .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &info)]);
    }
    muxer
      .write_audio(audio_ticks(&packet, k as i64 * 4608, 4608))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  let bound = muxer.movie_box_bound();
  muxer.finish().expect("finished");
  judge("l153-flac.mp4", bound, &target);
  assert_eq!(judged, 13, "every file judged");
}

/// **L154 — the `moov`'s bound refuses the first packet past it** (R14,
/// ruled: fail closed): a muxer whose bound is lowered to what another's
/// stood at before the last packet that grows it takes every packet before
/// that one, and refuses it by name, handed back
/// ([`PayloadRule::MovieBox`] of MP4 and MOV, every packet growing it);
/// the file written so far finishes. The bound never shrinks.
///
/// PLANT: the `moov`'s bound unjudged, the packet taken.
#[test]
fn l154_the_moov_bound_refuses_the_first_packet_past_it() {
  let Some(corpus) = Corpus::new() else { return };
  let source = five_keys(&corpus);
  let same = |_: usize, row: Described| row;
  let rule = PayloadRule::MovieBox;
  for (name, container) in [("l154.mp4", "mp4"), ("l154.mov", "mov")] {
    let bound = |muxer: &FfmpegOwnedMuxer<File>| {
      muxer
        .movie_box_bound()
        .map(|bound| bound.total)
        .unwrap_or_else(|| panic!("{name}: a bound"))
    };
    // The bound after each packet, at the container's own.
    let (table, packets) = copied_source(&source, &[1], &same);
    let count = packets.len();
    let mut muxer = muxer_into(
      &output(&corpus, &format!("full-{name}")),
      ContainerName::new(container),
      table,
    );
    let mut after = vec![bound(&muxer)];
    for packet in packets {
      muxer
        .write_packet(packet)
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
      after.push(bound(&muxer));
    }
    muxer.finish().expect("finished");
    assert!(
      after.windows(2).all(|pair| pair[0] <= pair[1]),
      "{name}: the bound never shrinks"
    );
    let grows = (0..count).filter(|&k| after[k + 1] > after[k]).count();
    assert_eq!(grows, count, "{name}: every packet grows the moov's bound");
    let k = (0..count)
      .rev()
      .find(|&k| after[k + 1] > after[k])
      .expect("a packet that grows the bound");
    assert!(
      k > count / 2,
      "{name}: the refusal lands late, at packet {k} of {count}"
    );
    // The same packets, the bound lowered to where it stood before packet k.
    let (table, packets) = copied_source(&source, &[1], &same);
    let target = output(&corpus, name);
    let mut muxer = muxer_with(
      &target,
      ContainerName::new(container),
      table,
      MuxOptions::new().with_lowered_movie_bound(after[k]),
    );
    let mut packets = packets.into_iter();
    for packet in packets.by_ref().take(k) {
      muxer
        .write_packet(packet)
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{name}: a packet within the bound: {error:?}"));
    }
    let past = packets.next().expect("the packet past the bound");
    let track = past.track();
    let (refusal, back) = by_container(refusing!(muxer.write_packet(past)));
    assert_eq!(
      refusal,
      FfmpegMuxRefusal::Payload { track, rule },
      "{name}: packet {k}, past the bound"
    );
    assert_eq!(back.track(), track, "{name}: the packet handed back");
    muxer.finish().expect("finished");
    assert_eq!(
      packet_count(&target),
      k,
      "{name}: the file of the packets taken"
    );
  }
}

/// `source`'s table and timed packets ([`copied_source`]), its cover's row
/// again after them, of another reading of the file: two covers.
fn two_covers(source: &Path) -> (Vec<Described>, Vec<DemuxedPacket<Ffmpeg, FfmpegBytes>>) {
  let same = |_: usize, row: Described| row;
  let (mut table, packets) = copied_source(source, &[], &same);
  let (again, _) = copied_source(source, &[], &same);
  table.push(
    again
      .into_iter()
      .find(|row| row.file().is_some())
      .expect("a cover"),
  );
  (table, packets)
}

/// The size of the movie `udta` FFmpeg wrote into `path`'s `moov`.
fn written_udta(path: &Path) -> u64 {
  let bytes = std::fs::read(path).expect("the file");
  let (body, end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("a moov");
  box_in(&bytes, (body, end), b"udta")
    .expect("the movie's udta")
    .2
}

/// **L155 — MP4 refuses at open the covers whose movie `udta` would pass
/// its dynamic buffer, counted exactly** (R14b, letter 1, ruled;
/// `mov_write_udta_tag`, `movenc.c` 5066–5122; `dyn_buf_write`, `aviobuf.c`
/// 1281–1311): an MP3's cover twice and two chapters — the `udta` FFmpeg
/// writes measured; its buffer lowered one byte below what it holds, the
/// table refused by its second cover, nothing written; lowered to what it
/// holds, the table taken and the same `udta` written. The bound is
/// therefore the `udta`'s size to the byte: no larger, or the second would
/// refuse, and no smaller, or the first would take. Two covers of the
/// default packet budget's gibibyte pass `INT_MAX` (the unit law
/// `the_movie_udta_of_two_gibibyte_covers_passes_its_buffer`).
///
/// PLANT: the Nero list left out of the count, the table one byte past
/// taken; the check dropped, the same; the `covr`'s header counted twice,
/// the table of exactly its bytes refused.
#[test]
fn l155_mp4_refuses_covers_past_the_movie_metadatas_buffer() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.cover_art_mp3();
  let chapters: Vec<Chapter<Ffmpeg>> = (0..2)
    .map(|index| {
      chapter_of(
        index,
        index * 100,
        index * 100 + 100,
        Some("a chapter's title"),
      )
    })
    .collect();
  let open = |name: &str, bound: Option<u64>| {
    let (table, packets) = two_covers(&source);
    let second = TrackIndex::new(table.len() - 1);
    let target = output(&corpus, name);
    let options = bound.map_or_else(MuxOptions::new, |bytes| {
      MuxOptions::new().with_lowered_user_data_bound(bytes)
    });
    let opened = FfmpegOwnedMuxer::open_with(
      File::create(&target).expect("create"),
      ContainerName::MP4,
      table,
      &chapters,
      options,
    );
    (target, second, packets, opened)
  };
  let write =
    |name: &str,
     packets: Vec<DemuxedPacket<Ffmpeg, FfmpegBytes>>,
     opened: Result<(FfmpegOwnedMuxer<File>, mediaencode_ffmpeg::MuxReport), MuxOpenError>| {
      let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{name}: {error:?}"));
      for packet in packets {
        muxer
          .write_packet(packet)
          .map_err(|error| error.map_packet(drop))
          .expect("a packet");
      }
      muxer.finish().expect("finished");
    };
  // What FFmpeg writes.
  let (target, _, packets, opened) = open("l155.mp4", None);
  write("l155.mp4", packets, opened);
  let udta = written_udta(&target);
  let held = udta - 8;
  let bytes = std::fs::read(&target).expect("the file");
  let pictures = bytes.windows(4).filter(|window| window == b"data").count();
  assert!(pictures >= 2, "both covers in the covr");
  // One byte below what it holds: refused by the second cover.
  let (refused, second, _, opened) = open("l155-refused.mp4", Some(held - 1));
  match opened {
    Err(MuxOpenError::CoversTooLarge { track }) => {
      assert_eq!(track, second, "the cover at which it passes")
    }
    other => panic!("expected CoversTooLarge, got {:?}", other.map(|_| ())),
  }
  assert_eq!(
    std::fs::metadata(&refused).expect("the sink").len(),
    0,
    "nothing written"
  );
  // What it holds: taken, the same udta.
  let (taken, _, packets, opened) = open("l155-taken.mp4", Some(held));
  write("l155-taken.mp4", packets, opened);
  assert_eq!(written_udta(&taken), udta, "the same udta");
}

/// The bound's `stsd` and the `stsd` FFmpeg wrote into `path`, of its
/// first track.
fn first_stsd(path: &Path) -> u64 {
  let (_, traks) = written_moov(path);
  traks[0]
    .iter()
    .find(|(kind, _)| kind == b"stsd")
    .map(|&(_, size)| size)
    .expect("an stsd")
}

/// **L157 — the `moov`'s bound keeps its descriptions' exact sum** (R15,
/// Codex R14 4): an AAC track's configuration rewritten in place by
/// configuration packets, large and small in turn and small at the end
/// (`mov_write_single_packet`, `movenc.c` 7412–7429), leaves the bound's
/// `stsd` that of the same track never rewritten, and the `stsd` FFmpeg
/// writes the same in both files.
///
/// PLANT: a rewrite's growth counted but not its shrinking, the bound left
/// larger.
#[test]
fn l157_rewritten_descriptions_leave_their_exact_sum() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (table, frames) = first_track(&source, TrackKind::Audio, 3);
  let small = table[0].side_data().extradata().to_vec();
  let mut large = small.clone();
  large.extend_from_slice(&[0x56, 0xE5, 0x00, 0x00]);
  let configuring = |bytes: &[u8], at: i64| {
    let mut inner = audio_holding(&audio_of(&frames[0]), &[])
      .with_pts(Some(ms(at)))
      .with_dts(Some(ms(at)));
    inner
      .extra_mut()
      .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, bytes)]);
    AudioTrackPacket::new(TrackIndex::new(0), inner)
  };
  let rewritten = output(&corpus, "l157-rewritten.mp4");
  let mut muxer = muxer_into(&rewritten, ContainerName::MP4, table);
  muxer
    .write_audio(audio_at(&audio_of(&frames[0]), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  for (index, bytes) in [&large, &small, &large, &small, &large, &small]
    .into_iter()
    .enumerate()
  {
    muxer
      .write_audio(configuring(bytes, 10 + index as i64))
      .map_err(|error| error.map_packet(drop))
      .expect("a configuration's packet");
  }
  muxer
    .write_audio(audio_at(&audio_of(&frames[1]), 30))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  let after = muxer.movie_box_bound().expect("a bound").stsd[0];
  muxer.finish().expect("finished");
  let (table, _) = first_track(&source, TrackKind::Audio, 0);
  let plain = output(&corpus, "l157-plain.mp4");
  let mut muxer = muxer_into(&plain, ContainerName::MP4, table);
  for (frame, at) in [(&frames[0], 0), (&frames[1], 30)] {
    muxer
      .write_audio(audio_at(&audio_of(frame), at))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  let never = muxer.movie_box_bound().expect("a bound").stsd[0];
  muxer.finish().expect("finished");
  assert_eq!(
    after, never,
    "the bound's stsd, rewritten to its first and never"
  );
  assert_eq!(
    first_stsd(&rewritten),
    first_stsd(&plain),
    "the stsd as written, the same"
  );
  assert!(first_stsd(&rewritten) <= after, "within its bound");
}

/// **L158 — a table of no sample meets the `moov`'s bound at open, and the
/// trailer meets it again** (R15, Codex R14 2; `mov_write_moov_tag`,
/// `movenc.c` 5339–5453): an MP3's cover alone, whose trailer writes the
/// `udta` it holds, and an H.264 track of no packet whose stream carries
/// 50 088 bytes of `pssh` (refused at open in R19, taken again since R21,
/// Q2) — each taken at its bound before any sample, lowered to it, and
/// refused a byte below, nothing written
/// ([`MuxOpenError::MovieBoxTooLarge`]); and a file whose bound is lowered
/// after its packets, refused before its trailer, which writes no `moov`
/// ([`FfmpegMuxRefusal::MovieBox`]).
///
/// PLANT: the open's check dropped, the table a byte past taken; the
/// trailer's dropped, the `moov` written.
#[test]
fn l158_a_table_of_no_sample_meets_the_movie_bound_at_open_and_the_trailer_again() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let same = |_: usize, row: Described| row;
  let cover_only = |_: usize| -> Vec<Described> {
    let (table, _) = copied_source(&corpus.cover_art_mp3(), &[], &same);
    table
      .into_iter()
      .filter(|row| row.file().is_some())
      .collect()
  };
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  let init = encryption_init_info(&[(16, 1, 16, 20_000), (16, 0, 16, 30_000)]);
  let pssh_only = |_: usize| -> Vec<Described> {
    table_of(&h264, TrackKind::Video)
      .into_iter()
      .map(|row| with_coded(row, T::AV_PKT_DATA_ENCRYPTION_INIT_INFO, &init))
      .collect()
  };
  let tables: [(&str, &dyn Fn(usize) -> Vec<Described>); 2] = [
    ("l158-cover.mp4", &cover_only),
    ("l158-pssh.mp4", &pssh_only),
  ];
  for (name, table) in tables {
    // Its bound before any sample, as the open judges it.
    let target = output(&corpus, name);
    let muxer = muxer_into(&target, ContainerName::MP4, table(0));
    let bound = muxer.movie_box_bound().expect("a bound").total;
    muxer.finish().expect("finished");
    assert!(written_box(&target, b"moov").is_some_and(|moov| moov <= bound));
    // At it, taken.
    let at = output(&corpus, &format!("at-{name}"));
    let muxer = muxer_with(
      &at,
      ContainerName::MP4,
      table(0),
      MuxOptions::new().with_lowered_movie_bound(bound),
    );
    muxer.finish().expect("finished at the bound");
    // A byte below, refused, nothing written.
    let past = output(&corpus, &format!("past-{name}"));
    let opened = FfmpegOwnedMuxer::open_with(
      File::create(&past).expect("create"),
      ContainerName::MP4,
      table(0),
      &[],
      MuxOptions::new().with_lowered_movie_bound(bound - 1),
    );
    assert!(
      matches!(opened, Err(MuxOpenError::MovieBoxTooLarge)),
      "{name}: refused at open, got {:?}",
      opened.map(|_| ())
    );
    assert_eq!(
      std::fs::metadata(&past).expect("the sink").len(),
      0,
      "{name}: nothing written"
    );
  }
  // The trailer's check: the bound lowered after the packets.
  let target = output(&corpus, "l158-trailer.mp4");
  let (table, packets) = copied_source(&h264, &[], &same);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for packet in packets {
    muxer
      .write_packet(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  let bound = muxer.movie_box_bound().expect("a bound").total;
  muxer.lower_movie_bound(bound - 1);
  let fault = muxer.finish().expect_err("refused before the trailer");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(fault.refusal(), Some(FfmpegMuxRefusal::MovieBox));
  assert_eq!(
    written_box(&target, b"moov"),
    None,
    "the trailer wrote no moov"
  );
}

/// **L159 — a packet refused by any rule allocates nothing** (R15, Codex
/// R14 3: decide first, pay after): every refusal the laws make goes
/// through [`refusing!`], which holds the write that refuses to no byte
/// allocated — the face's rules, the times, the packet's build, the
/// automatic filters, libavformat's timing and shift, each container's
/// times and fields, the payload's content, the configuration writers, the
/// counts and sizes, the sample descriptions, the `moov`'s and the `mfra`'s
/// bounds — and here the four no other law reaches through a write: PGS
/// segments that do not parse and a display set past the largest packet,
/// MP4's Annex B rewrite past it, and a TTML document past it; HDR10+
/// refused at its read-back, which no other refusal reaches; and the road
/// Codex R14 named, a description rewritten in place past the `moov`'s
/// bound — each refused by name with nothing allocated.
///
/// PLANT (one a family of rules, an allocation put back before its
/// refusals): a buffer before the face's rules, the times, the packet's
/// build and the filter's step; the filter's outputs collected; the shift
/// copied; a buffer before the container's times; HDR10+'s bits in a
/// vector; APV's frame informations listed; FLV's split listed; a unit's
/// RBSP and a configuration's units held; a buffer before the sizes; a
/// description's configuration copied; and a buffer before the `moov`'s
/// and the `mfra`'s bounds — each family's refusals allocating, here or in
/// the family's own law.
#[test]
fn l159_a_packet_refused_by_any_rule_allocates_nothing() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  // PGS's segments, and its display set past the largest packet.
  let sup = pgs_sup(&corpus);
  let (_, segments) = first_track(&sup, TrackKind::Subtitle, 2);
  let presentation = subtitle_of(&segments[0]);
  let cue = |packet: &Subtitle| {
    SubtitleTrackPacket::new(TrackIndex::new(0), packet.clone().with_pts(Some(ms(0))))
  };
  let mut muxer = muxer_into(
    &output(&corpus, "l159-segments.mkv"),
    ContainerName::MATROSKA,
    table_of(&sup, TrackKind::Subtitle),
  );
  let (refusal, _) = by_container(refusing!(
    muxer.write_subtitle(cue(&subtitle_holding(&presentation, &[0x16, 0x00])))
  ));
  assert_eq!(refusal, payload(PayloadRule::PgsSegments), "a segment cut");
  let presented = presentation.data().as_ref().len() as u64;
  let mut muxer = muxer_with(
    &output(&corpus, "l159-display-set.mkv"),
    ContainerName::MATROSKA,
    table_of(&sup, TrackKind::Subtitle),
    MuxOptions::new().with_lowered_bounds(presented + 2, u64::MAX),
  );
  let (refusal, _) = by_container(refusing!(muxer.write_subtitle(cue(&presentation))));
  assert_eq!(
    refusal,
    payload(PayloadRule::DisplaySetSize),
    "no end segment fits"
  );
  // HDR10+ that reads back otherwise than written, past every check before
  // the read-back: a window of no tone mapping, its saturation flagged,
  // before one of three anchors — 424 bits declared, 417 written, in 53
  // bytes either way — the reader taking the next window's flag for its
  // saturation.
  let mkv = corpus.multi_track_mkv();
  let (_, video) = first_track(&mkv, TrackKind::Video, 1);
  let misread = mediaio_ffmpeg::hdr_metadata::hdr10_plus_from_t35(&bit_payload(&[
    (1, 8),
    (2, 2),
    (0, 153),
    (0, 27),
    (0, 1),
    (0, 82),
    (0, 82),
    (0, 1),
    (0, 1),
    (1, 1),
    (1, 6),
    (1, 1),
    (0, 24),
    (3, 4),
    (0, 30),
    (0, 1),
  ]))
  .expect("libavutil parses the two windows");
  let mut packet = video_of(&video[0])
    .with_pts(Some(ms(0)))
    .with_dts(Some(ms(0)));
  packet
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS, &misread)]);
  let mut muxer = muxer_into(
    &output(&corpus, "l159-hdr10-plus.mkv"),
    ContainerName::MATROSKA,
    table_of(&mkv, TrackKind::Video),
  );
  let (refusal, _) = by_container(refusing!(
    muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), packet))
  ));
  assert_eq!(
    refusal,
    payload(PayloadRule::DynamicHdrPlus),
    "read back otherwise"
  );
  // MP4's rewrite of an Annex B track past the largest packet.
  let (table, video) = first_track(&corpus.transport_stream(), TrackKind::Video, 1);
  let mut muxer = muxer_with(
    &output(&corpus, "l159-rewritten.mp4"),
    ContainerName::MP4,
    table,
    MuxOptions::new().with_lowered_sum_bound(16),
  );
  let (refusal, _) = by_container(refusing!(muxer.write_video(VideoTrackPacket::new(
    TrackIndex::new(0),
    video_of(&video[0])
  ))));
  assert_eq!(refusal, payload(PayloadRule::RewrittenSize));
  // TTML's document past the largest packet.
  let ttml = ttml_mp4(&corpus);
  let (mut table, cues) = first_track(&ttml, TrackKind::Subtitle, 1);
  table[0].set_extradata(Some(bytes_of(b"lavc-ttmlenc")));
  let mut muxer = muxer_with(
    &output(&corpus, "l159-document.mp4"),
    ContainerName::MP4,
    table,
    MuxOptions::new().with_lowered_bounds(8, u64::MAX),
  );
  let (refusal, _) = by_container(refusing!(muxer.write_subtitle(SubtitleTrackPacket::new(
    TrackIndex::new(0),
    subtitle_of(&cues[0])
  ))));
  assert_eq!(refusal, payload(PayloadRule::DocumentSize));
  // An AAC configuration rewritten in place, four bytes larger, past the
  // `moov`'s bound lowered to where the first frame left it.
  let (table, frames) = first_track(&h264_aac(&corpus, "h264-aac.mp4"), TrackKind::Audio, 1);
  let mut larger = table[0].side_data().extradata().to_vec();
  larger.extend_from_slice(&[0x56, 0xE5, 0x00, 0x00]);
  let mut muxer = muxer_into(
    &output(&corpus, "l159-description.mp4"),
    ContainerName::MP4,
    table,
  );
  muxer
    .write_audio(audio_at(&audio_of(&frames[0]), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  muxer.lower_movie_bound(muxer.movie_box_bound().expect("a bound").total);
  let mut inner = audio_holding(&audio_of(&frames[0]), &[])
    .with_pts(Some(ms(10)))
    .with_dts(Some(ms(10)));
  inner
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &larger)]);
  let (refusal, back) = by_container(refusing!(
    muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), inner))
  ));
  assert_eq!(
    refusal,
    payload(PayloadRule::MovieBox),
    "a description past the bound"
  );
  assert_eq!(
    back.packet().extra().side_data()[0].data(),
    &larger[..],
    "handed back untouched"
  );
  muxer.finish().expect("finished");
}

/// L160's run: `$packets` written in turn into the fresh muxer `$open`
/// makes, through `$write`, with the `$n`-th allocation of packet `$k`'s
/// write refused — none past the packets — and that packet, refused,
/// checked and offered again: whether it was refused, and what the file
/// ends with, the `moov`'s bound before the trailer and the report.
macro_rules! starving_run {
  ($open:expr, $packets:expr, $write:ident, $k:expr, $n:expr) => {{
    let (k, n): (usize, u64) = ($k, $n);
    let mut muxer = $open;
    let mut refused = false;
    for (index, packet) in $packets.iter().cloned().enumerate() {
      if index != k {
        muxer
          .$write(packet)
          .map_err(|error| error.map_packet(drop))
          .unwrap_or_else(|error| panic!("packet {index}: {error:?}"));
        continue;
      }
      let (bound, report) = (muxer.movie_box_bound(), muxer.report().clone());
      match starved!(n, muxer.$write(packet.clone())) {
        Err(MuxError::Backend {
          refusal,
          packet: back,
        }) => {
          assert_eq!(
            refusal,
            FfmpegMuxRefusal::OutOfMemory {
              track: packet.track()
            },
            "packet {k}, allocation {n} refused"
          );
          untouched!(packet, back);
          assert_eq!(
            muxer.movie_box_bound(),
            bound,
            "packet {k}, allocation {n}: the bound where it stood"
          );
          assert_eq!(
            muxer.report(),
            &report,
            "packet {k}, allocation {n}: the report where it stood"
          );
          muxer
            .$write(back)
            .map_err(|error| error.map_packet(drop))
            .unwrap_or_else(|error| panic!("packet {k}, allocation {n}: taken again: {error:?}"));
          refused = true;
        }
        Ok(()) => {}
        Err(other) => panic!("packet {k}, allocation {n}: {other:?}"),
      }
    }
    let bound = muxer.movie_box_bound();
    let (_, report) = muxer.finish_into_sink().expect("finished");
    (refused, (bound, report))
  }};
}

/// L160's judgment of one file: each packet's write offered with its first
/// allocation refused, then its second, and so on until the write is taken
/// whole, each run ending as the file never refused ends; the allocations
/// refused, counted.
macro_rules! exhaust {
  ($name:expr, $open:expr, $packets:expr, $write:ident) => {{
    let packets = $packets;
    let (_, never) = starving_run!($open, packets, $write, usize::MAX, 0);
    let mut refusals = 0;
    for k in 0..packets.len() {
      for n in 1_u64.. {
        let (refused, ends) = starving_run!($open, packets, $write, k, n);
        if !refused {
          break;
        }
        assert_eq!(
          ends, never,
          "{}: packet {k}, allocation {n}: the file ends as one never refused",
          $name
        );
        refusals += 1;
      }
    }
    assert!(refusals > 0, "{}: the commits allocate", $name);
    refusals
  }};
}

/// **L160 — every allocation a commit makes, refused, hands the packet back
/// by name** (R15, Codex R14 3: decide first, pay after): three files, each
/// packet's write offered to a fresh muxer with its first allocation
/// refused, then its second, and so on — each refused allocation a
/// commit's, the write refused by name ([`FfmpegMuxRefusal::OutOfMemory`])
/// and the packet handed back untouched, nothing recorded: the `moov`'s
/// bound and the report where they stood; offered again, the packet is
/// taken, and the file ends as the file never refused ends — until the
/// write makes fewer allocations than the one refused and is taken whole.
/// The files: an MP4 AAC track's frame, a configuration's packet four bytes
/// larger than the configuration it rewrites in place, and a frame (the
/// report's lines, the description's configuration); an MP4 VP9 track of
/// no configuration, two hidden frames and the frame shown after them (the
/// frames held, the superframe made the first description); and a PGS
/// track's first segments, which leave the display set open (the packets
/// this muxer holds, their times). No allocation after a commit's is the
/// muxer's to refuse: what settling the write records goes into room the
/// commit reserved.
///
/// PLANT: the configuration copied infallibly, the lane aborting at the
/// refused allocation; the `stsd` recorded before the commit pays, the
/// bound moved by a packet refused.
#[test]
fn l160_every_allocation_a_commit_makes_refused_hands_the_packet_back() {
  use ffmpeg_next::ffi::{AVPacketSideDataType as T, av_freep};
  let Some(corpus) = Corpus::new() else { return };
  // AAC: a frame, a configuration's packet, a frame.
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (table, frames) = first_track(&source, TrackKind::Audio, 2);
  let mut larger = table[0].side_data().extradata().to_vec();
  larger.extend_from_slice(&[0x56, 0xE5, 0x00, 0x00]);
  let mut configuration = audio_holding(&audio_of(&frames[0]), &[])
    .with_pts(Some(ms(10)))
    .with_dts(Some(ms(10)));
  configuration
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &larger)]);
  let aac = vec![
    audio_at(&audio_of(&frames[0]), 0),
    AudioTrackPacket::new(TrackIndex::new(0), configuration),
    audio_at(&audio_of(&frames[1]), 30),
  ];
  exhaust!(
    "aac",
    muxer_into(
      &output(&corpus, "l160-aac.mp4"),
      ContainerName::MP4,
      first_track(&source, TrackKind::Audio, 0).0,
    ),
    aac,
    write_audio
  );
  // VP9 of no configuration: two hidden frames, then one shown.
  let webm = vp9_webm(&corpus);
  let (_, frames) = first_track(&webm, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let unconfigured = || {
    reticketed(table_of(&webm, TrackKind::Video).remove(0), |par| {
      // SAFETY: the parameters' extradata is libavutil's, freed by
      // `av_freep`, which leaves it null; its size follows.
      unsafe { av_freep(core::ptr::addr_of_mut!(par.extradata).cast()) };
      par.extradata_size = 0;
    })
  };
  let vp9: Vec<_> = [vec![0x80, 1, 1], vec![0x80, 2, 2], vec![0x82, 9, 9, 9]]
    .iter()
    .enumerate()
    .map(|(index, bytes)| {
      let at = 40 * index as i64;
      video_at(&video_holding(&frame, bytes), Some(at), at)
    })
    .collect();
  exhaust!(
    "vp9",
    muxer_into(
      &output(&corpus, "l160-vp9.mp4"),
      ContainerName::MP4,
      vec![unconfigured()],
    ),
    vp9,
    write_video
  );
  // PGS: the first segments, which leave the display set open.
  let sup = pgs_sup(&corpus);
  let (_, segments) = first_track(&sup, TrackKind::Subtitle, 2);
  let pgs: Vec<_> = segments
    .iter()
    .map(|segment| {
      SubtitleTrackPacket::new(
        TrackIndex::new(0),
        subtitle_of(segment).with_pts(Some(ms(0))),
      )
    })
    .collect();
  exhaust!(
    "pgs",
    muxer_into(
      &output(&corpus, "l160-pgs.mkv"),
      ContainerName::MATROSKA,
      table_of(&sup, TrackKind::Subtitle),
    ),
    pgs,
    write_subtitle
  );
}

/// A data track of GoPro metadata (`gpmd`, `AV_CODEC_ID_BIN_DATA`), made of
/// `row`'s parameters, its time base `row`'s.
fn gpmd_of(row: &Described) -> Described {
  use ffmpeg_next::ffi::{AVCodecID, AVMediaType};
  use mediaencode::mediaspine::demuxer::DataTrackParams;
  let index = row.side_data().stream_index();
  let mut parameters = row.side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
  // writes; the media type and the codec id each a value of its own enum,
  // the tag a plain integer.
  unsafe {
    let par = parameters.as_mut_ptr();
    (*par).codec_type = AVMediaType::AVMEDIA_TYPE_DATA;
    (*par).codec_id = AVCodecID::AV_CODEC_ID_BIN_DATA;
    (*par).codec_tag = 0;
  }
  let ticket = CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  TrackDescription::new(
    row.timebase(),
    TrackParams::Data(DataTrackParams::new(CodecId::from_raw(
      AVCodecID::AV_CODEC_ID_BIN_DATA as i32,
    ))),
    ticket,
  )
  .expect("a timed track")
}

/// L162's file into `target`: `table`, each of `packets` — each its
/// track's index in it and the packet — written, the rest of the table of
/// no packet; the `moov`'s bound at open and before the trailer, and the
/// `moov` FFmpeg writes.
fn moov_of_tracks(
  target: &Path,
  container: ContainerName,
  table: Vec<Described>,
  packets: &[(usize, &DemuxedPacket<Ffmpeg, FfmpegBytes>)],
) -> (
  mediaencode_ffmpeg::mux::MovieBoxBound,
  mediaencode_ffmpeg::mux::MovieBoxBound,
  (u64, Vec<Vec<([u8; 4], u64)>>),
) {
  let mut muxer = muxer_into(target, container, table);
  let at_open = muxer.movie_box_bound().expect("a bound at open");
  for &(index, packet) in packets {
    let track = TrackIndex::new(index);
    match packet {
      DemuxedPacket::Video(p) => muxer
        .write_video(VideoTrackPacket::new(track, p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      DemuxedPacket::Audio(p) => muxer
        .write_audio(AudioTrackPacket::new(track, p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      DemuxedPacket::Subtitle(p) => muxer
        .write_subtitle(SubtitleTrackPacket::new(track, p.packet().clone()))
        .map_err(|error| error.map_packet(drop)),
      other => panic!("a timed packet, got {other:?}"),
    }
    .unwrap_or_else(|error| panic!("{}: a packet: {error:?}", target.display()));
  }
  let before = muxer.movie_box_bound().expect("a bound");
  muxer.finish().expect("finished");
  (at_open, before, written_moov(target))
}

/// Each `trak` the `moov` `written` holds, one the bound `bound` holds
/// too, every table and `stsd` within its part, and the `moov` within the
/// total (as L153 judges them).
fn moov_within(
  name: &str,
  bound: &mediaencode_ffmpeg::mux::MovieBoxBound,
  written: &(u64, Vec<Vec<([u8; 4], u64)>>),
) {
  let (moov, traks) = written;
  assert_eq!(
    traks.len(),
    bound.tables.len(),
    "{name}: each trak one the bound holds"
  );
  assert!(*moov <= bound.total, "{name}: the moov past its bound");
  for (index, (trak, tables)) in traks.iter().zip(&bound.tables).enumerate() {
    for &(kind, size) in trak {
      let kind = if &kind == b"stco" { *b"co64" } else { kind };
      let limit = if &kind == b"stsd" {
        bound.stsd[index]
      } else {
        tables
          .iter()
          .find(|(of, _)| *of == kind)
          .map(|&(_, limit)| limit)
          .unwrap_or_else(|| panic!("{name} track {index}: {kind:?} of no bound"))
      };
      assert!(
        size <= limit,
        "{name} track {index}: {kind:?} past its bound"
      );
    }
  }
}

/// **L162 — the `moov`'s bound charges no track FFmpeg leaves out of it**
/// (R16, Codex R15; `mov_write_moov_tag`, `movenc.c` 5350–5351, 5430–5433):
/// in MP4 and MOV, a track of packets beside an empty audio, video or —
/// MP4's, MOV admitting no data codec — data track: FFmpeg writes no
/// `trak` of the empty one and not a byte more of `moov` than beside none,
/// and the bound, at open and before the trailer, is the bound beside none,
/// byte for byte. An empty `mov_text` track, whose trailer writes it an end
/// sample (9025–9031), and an MP4 TTML track of a paragraph, whose trailer
/// joins it into a document (6579–6615), are written: the bound holds a
/// part of each, every table within it; TTML's of no paragraph, whose
/// document of none is skipped, is not. MOV's data track is refused at
/// open by name.
///
/// PLANT: every track charged again, the empty ones' parts in the bound;
/// `mov_text`'s trailer sample uncounted, its trak past the bound's parts;
/// TTML's paragraphs uncounted, the same.
#[test]
fn l162_the_movie_bound_charges_no_track_ffmpeg_leaves_out() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let cues = mov_text_mp4(&corpus);
  let ttml = ttml_mp4(&corpus);
  let (_, video) = first_track(&source, TrackKind::Video, 8);
  let (_, audio) = first_track(&source, TrackKind::Audio, 8);
  let (_, paragraphs) = first_track(&ttml, TrackKind::Subtitle, 1);
  let row = |path: &Path, kind: TrackKind| first_track(path, kind, 0).0.remove(0);
  let ttml_row = || {
    let mut row = row(&ttml, TrackKind::Subtitle);
    row.set_extradata(Some(bytes_of(b"lavc-ttmlenc")));
    row
  };
  /// `packets`, each on the table's first track.
  fn of(
    packets: &[DemuxedPacket<Ffmpeg, FfmpegBytes>],
  ) -> Vec<(usize, &DemuxedPacket<Ffmpeg, FfmpegBytes>)> {
    packets.iter().map(|packet| (0, packet)).collect()
  }
  for (container, extension) in [
    (ContainerName::MP4, "mp4"),
    (ContainerName::new("mov"), "mov"),
  ] {
    // Left out: an empty audio track beside video, video beside audio, and
    // in MP4 data beside audio.
    let mut omitted: Vec<(&str, Vec<Described>, Vec<Described>, Vec<_>)> = vec![
      (
        "audio",
        vec![
          row(&source, TrackKind::Video),
          row(&source, TrackKind::Audio),
        ],
        vec![row(&source, TrackKind::Video)],
        of(&video),
      ),
      (
        "video",
        vec![
          row(&source, TrackKind::Audio),
          row(&source, TrackKind::Video),
        ],
        vec![row(&source, TrackKind::Audio)],
        of(&audio),
      ),
    ];
    if extension == "mp4" {
      omitted.push((
        "data",
        vec![
          row(&source, TrackKind::Audio),
          gpmd_of(&row(&source, TrackKind::Audio)),
        ],
        vec![row(&source, TrackKind::Audio)],
        of(&audio),
      ));
    } else {
      let opened = FfmpegOwnedMuxer::open(
        File::create(output(&corpus, "l162-data.mov")).expect("create"),
        container.clone(),
        vec![
          row(&source, TrackKind::Audio),
          gpmd_of(&row(&source, TrackKind::Audio)),
        ],
        &[],
        PacketLimits::default(),
      );
      assert!(
        matches!(opened, Err(MuxOpenError::CodecNotCarried { .. })),
        "mov: a data track refused at open, got {:?}",
        opened.map(|_| ())
      );
    }
    for (kind, with, alone, packets) in omitted {
      let name = format!("l162-{kind}.{extension}");
      let (open_with, before_with, moov_with) = moov_of_tracks(
        &output(&corpus, &format!("with-{name}")),
        container.clone(),
        with,
        &packets,
      );
      let (open_alone, before_alone, moov_alone) = moov_of_tracks(
        &output(&corpus, &format!("alone-{name}")),
        container.clone(),
        alone,
        &packets,
      );
      assert_eq!(
        moov_with, moov_alone,
        "{name}: FFmpeg writes no trak of the empty track, nor a byte more of moov"
      );
      assert_eq!(
        before_with, before_alone,
        "{name}: the bound before the trailer charges nothing for it"
      );
      assert_eq!(open_with, open_alone, "{name}: nor the bound at open");
      moov_within(&name, &before_with, &moov_with);
    }
    // Written by its trailer: an empty `mov_text` track's end sample.
    let name = format!("l162-mov-text.{extension}");
    let (open_with, before_with, moov_with) = moov_of_tracks(
      &output(&corpus, &name),
      container.clone(),
      vec![
        row(&source, TrackKind::Audio),
        row(&cues, TrackKind::Subtitle),
      ],
      &of(&audio),
    );
    assert_eq!(
      moov_with.1.len(),
      2,
      "{name}: its trailer writes the cue track"
    );
    assert_eq!(
      (open_with.tables.len(), before_with.tables.len()),
      (1, 2),
      "{name}: the bound holds it at open and after"
    );
    moov_within(&name, &before_with, &moov_with);
  }
  // MP4's TTML of libavcodec's encoder: of no paragraph left out, of one
  // its document written.
  let name = "l162-ttml-none.mp4";
  let (_, before, moov) = moov_of_tracks(
    &output(&corpus, name),
    ContainerName::MP4,
    vec![row(&source, TrackKind::Audio), ttml_row()],
    &of(&audio),
  );
  assert_eq!(moov.1.len(), 1, "{name}: no document of no paragraph");
  moov_within(name, &before, &moov);
  let name = "l162-ttml-one.mp4";
  let mut packets = of(&audio);
  packets.push((1, &paragraphs[0]));
  let (open_with, before, moov) = moov_of_tracks(
    &output(&corpus, name),
    ContainerName::MP4,
    vec![row(&source, TrackKind::Audio), ttml_row()],
    &packets,
  );
  assert_eq!(moov.1.len(), 2, "{name}: the document of its paragraph");
  assert_eq!(
    open_with.tables.len(),
    0,
    "{name}: none at open, of no sample"
  );
  moov_within(name, &before, &moov);
}

/// L163's file: `titles`, each a chapter's in turn, 500 ms apart, beside
/// `source`'s audio track and its packets, into `container` — the titles
/// its reader reads back, or the open's refusal.
fn titles_through(
  corpus: &Corpus,
  name: &str,
  (container, source): (&str, &Path),
  titles: &[Option<&str>],
) -> Result<Vec<Option<String>>, MuxOpenError> {
  let chapters: Vec<Chapter<Ffmpeg>> = titles
    .iter()
    .enumerate()
    .map(|(index, title)| {
      let at = 500 * index as i64;
      chapter_of(index as i64, at, at + 500, *title)
    })
    .collect();
  let (table, frames) = whole_track(source, TrackKind::Audio);
  let target = output(corpus, name);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::new(container),
    table,
    &chapters,
    PacketLimits::default(),
  )?;
  for frame in &frames {
    muxer
      .write_audio(audio_on_zero(audio_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("{name}: a frame: {error:?}"));
  }
  muxer.finish().expect("finished");
  Ok(
    FfmpegOwnedDemuxer::open(&target)
      .expect("open")
      .chapters()
      .iter()
      .map(|chapter| chapter.title().map(|title| title.as_str().to_owned()))
      .collect(),
  )
}

/// **L163 — every container's chapter title reads back as given, or is
/// refused** (R17, Codex R16, by the class: a title the chapter never had
/// refused, a title lost reported — none of the muxers written since R21
/// loses one; the module's census of chapter titles): untitled, empty, whitespace-only and long titles
/// through every admitted muxer that writes chapters, each read back by
/// FFmpeg's reader. MP4 and MOV keep an empty and a whitespace title, an
/// untitled chapter refused, which their chapter track holds not; Matroska
/// and WebM keep all three.
///
/// PLANT: the chapter track's untitled chapter taken.
#[test]
fn l163_every_containers_chapter_title_reads_back_as_given() {
  let Some(corpus) = Corpus::new() else { return };
  let aac = h264_aac(&corpus, "h264-aac.mp4");
  let opus = opus_mkv(&corpus);
  let kept = |titles: &[Option<&str>]| -> Vec<Option<String>> {
    titles
      .iter()
      .map(|title| title.map(str::to_owned))
      .collect()
  };
  let untitled = || MuxOpenError::ChapterWithoutTitle { chapter: 0 };
  let cases: Vec<(
    &str,
    (&str, &Path),
    Vec<Option<&str>>,
    Result<Vec<Option<String>>, MuxOpenError>,
  )> = vec![
    (
      "mp4",
      ("mp4", &aac),
      vec![Some(""), Some(" "), Some("a title")],
      Ok(kept(&[Some(""), Some(" "), Some("a title")])),
    ),
    ("mp4-untitled", ("mp4", &aac), vec![None], Err(untitled())),
    (
      "mov",
      ("mov", &aac),
      vec![Some(""), Some(" "), Some("a title")],
      Ok(kept(&[Some(""), Some(" "), Some("a title")])),
    ),
    ("mov-untitled", ("mov", &aac), vec![None], Err(untitled())),
    (
      "mkv",
      ("matroska", &aac),
      vec![None, Some(""), Some(" ")],
      Ok(kept(&[None, Some(""), Some(" ")])),
    ),
    (
      "webm",
      ("webm", &opus),
      vec![None, Some(""), Some(" ")],
      Ok(kept(&[None, Some(""), Some(" ")])),
    ),
  ];
  for (name, through, titles, expected) in cases {
    let got = titles_through(&corpus, &format!("l163-{name}"), through, &titles);
    // The open's refusal holds no equality of its own: compared as shown.
    assert_eq!(format!("{got:?}"), format!("{expected:?}"), "{name}");
  }
}

/// The variable that tells L164's body it runs in its own process.
const L164_CHILD: &str = "MEDIAENCODE_FFMPEG_L164_CHILD";

/// **L164 — a refusal calls on no libavutil allocation** (R18, Codex R17:
/// the HDR checks' linked sizes resolved at open; the module's census of
/// the judgment's calls into FFmpeg). libavutil offers no hook to count
/// its allocations, but caps every one of the process's at `av_max_alloc`'s
/// (`mem.c` 74–78, 102): in a process of its own — the cap is the
/// process's, and the lane's laws run beside each other — the cap zero, so
/// that libavutil refuses every allocation, each packet here is refused as
/// it is without the cap. HDR10+ the writer takes whole, on a packet past
/// Matroska's lowered block bound: refused by the cluster, not as
/// malformed HDR, the linked size asked at open, not at the check; HDR10+
/// it does not take: refused as malformed; PGS's cut segment, MP4's Annex
/// B rewrite and TTML's document past the largest packet, and an AAC
/// description past the `moov`'s bound: each as L159 refuses them. And,
/// the cap zero at the open, the open is an allocation fault, nothing
/// written.
///
/// PLANT: the HDR checks asking libavutil the size at the first check, as
/// before, the first HDR10+ packet refused as malformed; a libavutil
/// allocation put back before the build's rules, its failure a refusal,
/// every case refused otherwise.
#[test]
fn l164_a_refusal_calls_on_no_libavutil_allocation() {
  if std::env::var_os(L164_CHILD).is_some() {
    return;
  }
  let status = std::process::Command::new(std::env::current_exe().expect("the lane"))
    .args([
      "--exact",
      "l164_in_a_process_of_its_own",
      "--test-threads=1",
      "--nocapture",
    ])
    .env(L164_CHILD, "1")
    .status()
    .expect("the process of its own");
  assert!(
    status.success(),
    "each refusal with libavutil refusing every allocation as without: {status}"
  );
}

/// L164's body, in a process of its own (its caller sets [`L164_CHILD`]);
/// elsewhere nothing.
#[test]
fn l164_in_a_process_of_its_own() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  use mediaio_ffmpeg::hdr_metadata::hdr10_plus_from_t35;
  if std::env::var_os(L164_CHILD).is_none() {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  /// Refuses every libavutil allocation while it lives.
  struct Starved;
  impl Starved {
    fn new() -> Self {
      // SAFETY: a store of the process's cap, which libavutil reads
      // atomically at every allocation; this process runs this law alone.
      unsafe { ffmpeg_next::ffi::av_max_alloc(0) };
      Self
    }
  }
  impl Drop for Starved {
    fn drop(&mut self) {
      // SAFETY: as `new`: the cap back at libavutil's own, `INT_MAX`.
      unsafe { ffmpeg_next::ffi::av_max_alloc(i32::MAX as usize) };
    }
  }
  // HDR10+: two windows of nothing, which the writer takes whole; one
  // window whose 22nd byte is never written, which it does not (L51).
  let whole = hdr10_plus_from_t35(&bit_payload(&[
    (1, 8),
    (2, 2),
    (0, 153),
    (0, 27),
    (0, 1),
    (0, 82),
    (0, 82),
    (0, 1),
  ]))
  .expect("libavutil parses the two windows");
  let unwritten = hdr10_plus_from_t35(&bit_payload(&[
    (1, 8),
    (1, 2),
    (0, 27),
    (1, 1),
    (3, 5),
    (3, 5),
    (0, 36),
    (0, 82),
    (0, 1),
    (0, 2),
  ]))
  .expect("libavutil parses the window");
  let mkv = corpus.multi_track_mkv();
  let (_, video) = first_track(&mkv, TrackKind::Video, 1);
  for (name, entry, expected) in [
    ("whole", &whole, payload(PayloadRule::ClusterSize)),
    (
      "unwritten",
      &unwritten,
      payload(PayloadRule::DynamicHdrPlus),
    ),
  ] {
    let mut packet = video_of(&video[0])
      .with_pts(Some(ms(0)))
      .with_dts(Some(ms(0)));
    packet
      .extra_mut()
      .set_side_data(vec![side(T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS, entry)]);
    let mut muxer = muxer_with(
      &output(&corpus, &format!("l164-{name}.mkv")),
      ContainerName::MATROSKA,
      table_of(&mkv, TrackKind::Video),
      MuxOptions::new().with_lowered_bounds(u64::MAX, 16),
    );
    let offered = VideoTrackPacket::new(TrackIndex::new(0), packet);
    let result = {
      let _starved = Starved::new();
      muxer.write_video(offered)
    };
    let (refusal, _) = by_container(result);
    assert_eq!(refusal, expected, "HDR10+ {name}");
  }
  // PGS's segment cut.
  let sup = pgs_sup(&corpus);
  let (_, segments) = first_track(&sup, TrackKind::Subtitle, 1);
  let cut = SubtitleTrackPacket::new(
    TrackIndex::new(0),
    subtitle_holding(&subtitle_of(&segments[0]), &[0x16, 0x00]).with_pts(Some(ms(0))),
  );
  let mut muxer = muxer_into(
    &output(&corpus, "l164-segments.mkv"),
    ContainerName::MATROSKA,
    table_of(&sup, TrackKind::Subtitle),
  );
  let result = {
    let _starved = Starved::new();
    muxer.write_subtitle(cut)
  };
  assert_eq!(
    by_container(result).0,
    payload(PayloadRule::PgsSegments),
    "PGS's cut segment"
  );
  // MP4's rewrite of an Annex B track past the largest packet.
  let (table, frames) = first_track(&corpus.transport_stream(), TrackKind::Video, 1);
  let mut muxer = muxer_with(
    &output(&corpus, "l164-rewritten.mp4"),
    ContainerName::MP4,
    table,
    MuxOptions::new().with_lowered_sum_bound(16),
  );
  let offered = VideoTrackPacket::new(TrackIndex::new(0), video_of(&frames[0]));
  let result = {
    let _starved = Starved::new();
    muxer.write_video(offered)
  };
  assert_eq!(
    by_container(result).0,
    payload(PayloadRule::RewrittenSize),
    "MP4's Annex B rewrite"
  );
  // TTML's document past the largest packet.
  let ttml = ttml_mp4(&corpus);
  let (mut table, cues) = first_track(&ttml, TrackKind::Subtitle, 1);
  table[0].set_extradata(Some(bytes_of(b"lavc-ttmlenc")));
  let mut muxer = muxer_with(
    &output(&corpus, "l164-document.mp4"),
    ContainerName::MP4,
    table,
    MuxOptions::new().with_lowered_bounds(8, u64::MAX),
  );
  let offered = SubtitleTrackPacket::new(TrackIndex::new(0), subtitle_of(&cues[0]));
  let result = {
    let _starved = Starved::new();
    muxer.write_subtitle(offered)
  };
  assert_eq!(
    by_container(result).0,
    payload(PayloadRule::DocumentSize),
    "TTML's document"
  );
  // An AAC description past the `moov`'s bound.
  let (table, frames) = first_track(&h264_aac(&corpus, "h264-aac.mp4"), TrackKind::Audio, 1);
  let mut larger = table[0].side_data().extradata().to_vec();
  larger.extend_from_slice(&[0x56, 0xE5, 0x00, 0x00]);
  let mut muxer = muxer_into(
    &output(&corpus, "l164-description.mp4"),
    ContainerName::MP4,
    table,
  );
  muxer
    .write_audio(audio_at(&audio_of(&frames[0]), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  muxer.lower_movie_bound(muxer.movie_box_bound().expect("a bound").total);
  let mut inner = audio_holding(&audio_of(&frames[0]), &[])
    .with_pts(Some(ms(10)))
    .with_dts(Some(ms(10)));
  inner
    .extra_mut()
    .set_side_data(vec![side(T::AV_PKT_DATA_NEW_EXTRADATA, &larger)]);
  let offered = AudioTrackPacket::new(TrackIndex::new(0), inner);
  let result = {
    let _starved = Starved::new();
    muxer.write_audio(offered)
  };
  assert_eq!(
    by_container(result).0,
    payload(PayloadRule::MovieBox),
    "a description past the moov's bound"
  );
  // The open itself, the cap zero: an allocation fault, nothing written.
  let target = output(&corpus, "l164-open.mkv");
  let sink = File::create(&target).expect("create");
  let table = table_of(&mkv, TrackKind::Video);
  let opened = {
    let _starved = Starved::new();
    FfmpegOwnedMuxer::open(
      sink,
      ContainerName::MATROSKA,
      table,
      &[],
      PacketLimits::default(),
    )
  };
  match opened {
    Err(MuxOpenError::Fault(fault)) => {
      assert_eq!(fault.stage(), MuxStage::Open, "the open's fault");
    }
    other => panic!(
      "expected the open's allocation fault, got {:?}",
      other.map(|_| ())
    ),
  }
  assert_eq!(
    std::fs::metadata(&target).expect("the sink").len(),
    0,
    "nothing written"
  );
}

/// **L165 — the MOV family writes a stream's encryption initialization as
/// its `pssh` boxes** (R21, the owner's ruling on letter 1, Q2: A1 lifted,
/// refused at open since R19, its allocation's failure the premise's):
/// movenc parses a stream's `AV_PKT_DATA_ENCRYPTION_INIT_INFO` again
/// wherever it writes the `moov`, every stream's, and writes a `pssh` box of
/// each initialization of key ids or data (`mov_write_pssh_tag`,
/// `movenc.c` 5175–5210; 5449–5451). An H.264 track's, the AAC track's
/// beside it, an MP4 cover's — in every mode of the family, MP4, MOV and
/// iPod, and AVIF's of an AV1 track — each taken, every packet written,
/// the file finished, its `moov` holding the two boxes of the two
/// initializations as the `moov`'s bound counts them: 116 bytes and 68; a
/// cover's of 20 036 bytes within the bound, past its slack. A track the
/// family does not write, MP4's font, is no stream: taken, no box of it,
/// its initialization charged to no bound. Matroska, whose writer reads
/// the kind nowhere, takes the H.264 table and finishes it.
///
/// PLANT: R19's refusal put back, every table of the family refused; the
/// covers' boxes left out of the bound, the cover's `moov` past it; the
/// unwritten track's charged, the font's bound another.
#[test]
fn l165_the_mov_family_writes_an_encryption_initialization_as_its_pssh_boxes() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  // One key id of 16 bytes and 64 of data, written in 20, 16, 16 and 64
  // bytes; no key id and 32 of data, in 20, 16 and 32.
  let init = encryption_init_info(&[(16, 1, 16, 64), (16, 0, 16, 32)]);
  let carrying = |at: usize, table: Vec<Described>| -> Vec<Described> {
    table
      .into_iter()
      .enumerate()
      .map(|(index, row)| {
        if index == at {
          with_coded(row, T::AV_PKT_DATA_ENCRYPTION_INIT_INFO, &init)
        } else {
          row
        }
      })
      .collect()
  };
  let pssh_of = |path: &Path| -> Vec<u64> {
    let bytes = std::fs::read(path).expect("the file");
    match box_in(&bytes, (0, bytes.len()), b"moov") {
      Some((body, end, _)) => boxes_of(&bytes, body, end)
        .into_iter()
        .filter(|(kind, _, _)| kind == b"pssh")
        .map(|(_, _, size)| size)
        .collect(),
      None => Vec::new(),
    }
  };
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  for container in ["mp4", "mov", "ipod"] {
    for (at, name) in [(0, "video"), (1, "audio")] {
      let target = output(&corpus, &format!("l165-{name}.{container}"));
      remuxed_to_the_end(
        &h264,
        &target,
        container,
        carrying(at, whole_table(&h264)),
        &[],
      );
      assert_eq!(
        pssh_of(&target),
        [116, 68],
        "{container}: the {name} track's"
      );
    }
  }
  let av1 = av1_mkv(&corpus);
  let target = output(&corpus, "l165.avif");
  remuxed_to_the_end(&av1, &target, "avif", carrying(0, whole_table(&av1)), &[]);
  assert_eq!(pssh_of(&target), [116, 68], "AVIF's");
  // An MP4 cover's: its stream's boxes, though the cover writes no track.
  let same = |_: usize, row: Described| row;
  let (table, _) = copied_source(&corpus.cover_art_mp3(), &[], &same);
  let covers: Vec<Described> = table
    .into_iter()
    .filter(|row| row.file().is_some())
    .collect();
  assert_eq!(covers.len(), 1, "the MP3's cover");
  let large = encryption_init_info(&[(16, 0, 16, 20_000)]);
  let target = output(&corpus, "l165-cover.mp4");
  let muxer = muxer_into(
    &target,
    ContainerName::MP4,
    covers
      .into_iter()
      .map(|row| with_coded(row, T::AV_PKT_DATA_ENCRYPTION_INIT_INFO, &large))
      .collect(),
  );
  let bound = muxer.movie_box_bound().expect("a bound").total;
  muxer.finish().expect("finished");
  assert_eq!(pssh_of(&target), [20_036], "the cover's");
  assert!(
    written_box(&target, b"moov").is_some_and(|moov| moov <= bound),
    "the cover's boxes within the bound"
  );
  // A track MP4 does not write: taken, its report naming it not written,
  // no box of it.
  let mkv = corpus.multi_track_mkv();
  let font = || {
    let demuxer = FfmpegOwnedDemuxer::open(&mkv).expect("open");
    let font_ticket = ticket(
      demuxer
        .tracks()
        .iter()
        .find(|row| row.kind() == TrackKind::Attachment)
        .expect("the font"),
    );
    TrackDescription::attachment(
      millis(),
      AttachmentTrackParams::new(CodecId::TTF),
      AttachedFile::new(AttachmentPacket::new(
        FfmpegBytes::try_copy_from_slice(support::FONT_PAYLOAD).expect("a payload"),
        AttachmentPacketExtra::new(0),
      ))
      .with_filename(Some("font.ttf".into()))
      .with_mime_type(Some("application/x-truetype-font".into())),
      font_ticket,
    )
  };
  let plain = table_of(&mkv, TrackKind::Video)
    .into_iter()
    .chain([font()])
    .collect::<Vec<_>>();
  let plain_bound = muxer_into(
    &output(&corpus, "l165-plain.mp4"),
    ContainerName::MP4,
    plain,
  )
  .movie_box_bound()
  .expect("a bound")
  .total;
  let mut table = table_of(&mkv, TrackKind::Video);
  table.extend(carrying(0, vec![font()]));
  let target = output(&corpus, "l165-font.mp4");
  let (muxer, report) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  )
  .unwrap_or_else(|error| panic!("the font's table: {error:?}"));
  assert!(
    report.uncarried().contains(&Uncarried::Attachment {
      track: TrackIndex::new(1)
    }),
    "the font not written: {report:?}"
  );
  assert_eq!(
    muxer.movie_box_bound().expect("a bound").total,
    plain_bound,
    "the font's initialization charged to no bound"
  );
  muxer.finish().expect("finished");
  assert_eq!(pssh_of(&target), Vec::<u64>::new(), "no box of the font");
  // Matroska reads the kind nowhere: taken, and finished.
  let (target, frames) = (
    output(&corpus, "l165.mkv"),
    whole_track(&h264, TrackKind::Video).1,
  );
  let mut muxer = muxer_into(
    &target,
    ContainerName::MATROSKA,
    carrying(0, table_of(&h264, TrackKind::Video)),
  );
  for frame in &frames {
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.finish().expect("finished");
  assert_eq!(
    packets(&target)[0].len(),
    frames.len(),
    "Matroska's every frame"
  );
}

/// **L167 — AVIF's `moov` is bounded at `INT_MAX`, the null buffer its
/// trailer measures it in** (R19, by the class: `get_moov_size`,
/// `movenc.c` 8905–8916, refuses past `INT_MAX`, and `avif_write_trailer`
/// takes the refusal's code as the size every chunk's offset is moved by,
/// 9179–9181): an AV1 track into AVIF, the bound's limit `INT_MAX`; the
/// same into MP4, and H.264 and AAC into MOV, the `UINT32_MAX` of the
/// box's size; a seam lowering AVIF's below `INT_MAX`, the lower kept.
///
/// PLANT: AVIF's bound left at `UINT32_MAX`, its limit past `INT_MAX`.
#[test]
fn l167_avifs_moov_is_bounded_by_the_null_buffer_it_is_measured_in() {
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  let limit = |name: &str, container: &str, table: Vec<Described>, options: MuxOptions| {
    let muxer = muxer_with(
      &output(&corpus, name),
      ContainerName::new(container),
      table,
      options,
    );
    let limit = muxer.movie_box_bound().expect("a bound").limit;
    drop(muxer);
    limit
  };
  assert_eq!(
    limit("l167.avif", "avif", whole_table(&av1), MuxOptions::new()),
    i32::MAX as u64,
    "AVIF's, the null buffer's"
  );
  assert_eq!(
    limit("l167.mp4", "mp4", whole_table(&av1), MuxOptions::new()),
    u64::from(u32::MAX),
    "MP4's, the box's 32 bits"
  );
  assert_eq!(
    limit("l167.mov", "mov", whole_table(&h264), MuxOptions::new()),
    u64::from(u32::MAX),
    "MOV's, the box's 32 bits"
  );
  assert_eq!(
    limit(
      "l167-lowered.avif",
      "avif",
      whole_table(&av1),
      MuxOptions::new().with_lowered_movie_bound(1 << 30)
    ),
    1 << 30,
    "a lower bound kept"
  );
}

/// **L168 — MP4 and FLV refuse a VP9 picture whose samples pass the `int`
/// its configuration record counts them in** (R19, by the class:
/// `get_vp9_level`, `vpcc.c` 77–80, multiplies the width by the height in
/// C's `int` where the ticket leaves the level unknown, a signed overflow
/// past `INT_MAX`): 46341 square of no level, refused at open by its
/// track, nothing written, in MP4 and FLV; 46340 by 46341, within the
/// `int`, taken; 46341 square of a stated level, which the record copies,
/// taken; Matroska, whose writer makes no such record, takes 46341 square
/// of no level.
///
/// PLANT: the check dropped, MP4's and FLV's 46341 square taken.
#[test]
fn l168_vp9s_configuration_record_counts_no_picture_past_an_int() {
  let Some(corpus) = Corpus::new() else { return };
  let vp9 = vp9_webm(&corpus);
  let sized = |width: i32, height: i32, level: i32| -> Vec<Described> {
    table_of(&vp9, TrackKind::Video)
      .into_iter()
      .map(|row| {
        reticketed(row, |par| {
          par.width = width;
          par.height = height;
          par.level = level;
          // The matrix stated, which FLV requires of VP9 (L143).
          par.color_space = ffmpeg_next::ffi::AVColorSpace::AVCOL_SPC_BT709;
        })
      })
      .collect()
  };
  let unknown = ffmpeg_next::ffi::AV_LEVEL_UNKNOWN;
  let open = |name: &str, container: ContainerName, table: Vec<Described>| {
    let target = output(&corpus, name);
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      container,
      table,
      &[],
      PacketLimits::default(),
    );
    (target, opened)
  };
  for (name, container) in [
    ("l168.mp4", ContainerName::MP4),
    ("l168.flv", ContainerName::new("flv")),
  ] {
    let (target, opened) = open(name, container.clone(), sized(46341, 46341, unknown));
    assert!(
      matches!(opened, Err(MuxOpenError::Dimensions { track }) if track.get() == 0),
      "{name}: refused, got {:?}",
      opened.map(drop)
    );
    assert_eq!(
      std::fs::metadata(&target).expect("the sink").len(),
      0,
      "{name}: nothing written"
    );
    let (_, opened) = open(
      &format!("within-{name}"),
      container.clone(),
      sized(46340, 46341, unknown),
    );
    drop(opened.unwrap_or_else(|error| panic!("{name}: within the int: {error:?}")));
    let (_, opened) = open(
      &format!("stated-{name}"),
      container,
      sized(46341, 46341, 62),
    );
    drop(opened.unwrap_or_else(|error| panic!("{name}: a stated level: {error:?}")));
  }
  let (_, opened) = open(
    "l168.mkv",
    ContainerName::MATROSKA,
    sized(46341, 46341, unknown),
  );
  drop(opened.unwrap_or_else(|error| panic!("Matroska: {error:?}")));
}

/// The variable that tells L169's body it runs in its own process.
const L169_CHILD: &str = "MEDIAENCODE_FFMPEG_L169_CHILD";

/// **L169 — an allocation's failure a writer's callback reports fails the
/// muxer, the file never taken for written** (R19, by the class: the
/// census's "reported", every failure FFmpeg returns through a muxer's
/// callback; L164 the open's): in a process of its own, libavutil's cap of
/// one allocation (`av_max_alloc`, `mem.c` 74–78) lowered after the open to
/// 8 KiB above the largest frame, the multi-track source's first second of
/// video — 25 frames, one cluster — into Matroska: every frame's own
/// allocation within the cap, the cluster they fill not, so the cluster's
/// dynamic buffer refuses to grow (`dyn_buf_write`, `aviobuf.c` 1281–1311),
/// and its error, read where the cluster ends (`end_ebml_master_crc32`,
/// `matroskaenc.c` 813–841), fails the trailer: the finish answers the
/// trailer's fault, `ENOMEM`, no refusal of the muxer's own.
///
/// PLANT: the trailer's failure discarded, the finish answering the sink.
#[test]
fn l169_an_allocation_a_writer_reports_fails_the_muxer() {
  if std::env::var_os(L169_CHILD).is_some() {
    return;
  }
  let status = std::process::Command::new(std::env::current_exe().expect("the lane"))
    .args([
      "--exact",
      "l169_in_a_process_of_its_own",
      "--test-threads=1",
      "--nocapture",
    ])
    .env(L169_CHILD, "1")
    .status()
    .expect("the process of its own");
  assert!(
    status.success(),
    "the cluster's refused growth, the trailer's fault: {status}"
  );
}

/// L169's body, in a process of its own (its caller sets [`L169_CHILD`]);
/// elsewhere nothing.
#[test]
fn l169_in_a_process_of_its_own() {
  if std::env::var_os(L169_CHILD).is_none() {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let mkv = corpus.multi_track_mkv();
  let (table, frames) = first_track(&mkv, TrackKind::Video, 25);
  let sizes: Vec<usize> = packets(&mkv)[0]
    .iter()
    .take(25)
    .map(|seen| seen.bytes.len())
    .collect();
  let cap = sizes.iter().copied().max().expect("a frame") + 8192;
  let total: usize = sizes.iter().sum();
  assert!(
    total > 2 * cap,
    "the frames' sum, {total}, well past the cap, {cap}"
  );
  let target = output(&corpus, "l169.mkv");
  let mut muxer = muxer_into(&target, ContainerName::MATROSKA, table);
  // SAFETY: a store of the process's cap, which libavutil reads
  // atomically at every allocation; this process runs this law alone.
  unsafe { ffmpeg_next::ffi::av_max_alloc(cap) };
  for frame in &frames {
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame, its own allocation within the cap");
  }
  let finished = muxer.finish();
  // SAFETY: as above: the cap back at libavutil's own, `INT_MAX`.
  unsafe { ffmpeg_next::ffi::av_max_alloc(i32::MAX as usize) };
  let fault = finished.expect_err("the cluster's refused growth reported");
  assert_eq!(fault.stage(), MuxStage::Trailer, "the trailer's fault");
  assert_eq!(fault.refusal(), None, "no refusal of the muxer's own");
  assert!(
    matches!(
      fault.error(),
      Some(OutputError::Ffmpeg(ffmpeg_next::Error::Other { errno }))
        if *errno == ffmpeg_next::error::ENOMEM
    ),
    "ENOMEM, got {:?}",
    fault.error()
  );
}

/// The first tag of `kind` — 8 audio, 9 video — of the FLV file at `path`:
/// its data's 24-bit size, and its data (the file header's 9 bytes and the
/// first previous tag size's 4; each tag 11 bytes of header, its data,
/// then its previous tag size).
fn flv_first_tag(path: &Path, kind: u8) -> (u32, Vec<u8>) {
  let bytes = std::fs::read(path).expect("the file");
  let mut at = 13;
  while at + 11 <= bytes.len() {
    let size = u32::from_be_bytes([0, bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let data = at + 11;
    if bytes[at] & 0x1F == kind {
      return (size, bytes[data..data + size as usize].to_vec());
    }
    at = data + size as usize + 4;
  }
  panic!("no tag of kind {kind}")
}

/// **L172 — FLV's sequence header is held to the 24 bits its tag's size is
/// written in** (R20, by the class: `flv_write_codec_header`, `flvenc.c`
/// 807–914, writes the bytes after the tag's header — the flags or the
/// extended header and the record its codec's writer makes — and their
/// size cut into 24 bits): an HEVC track's `hvcC` its writer makes again
/// behind the extended header, an H.264 track's `avcC` as it is, a
/// transport stream's H.264, its `avcC` made of its Annex B units, and an
/// AAC track's configuration behind its legacy header — each tag's size
/// measured in the file FFmpeg writes; the bound lowered a byte below it,
/// the track refused at open, nothing written; at it, taken, the same tag.
/// The real bound is the unit law `flvs_sequence_header_holds_its_bits`.
///
/// PLANT: the extended header counted as the legacy one; `hvcC`'s arrays'
/// three bytes uncounted; the `avcC`'s profile's four bytes uncounted —
/// each a byte below taken.
#[test]
fn l172_flvs_sequence_header_is_held_to_its_24_bits() {
  let Some(corpus) = Corpus::new() else { return };
  // FLV's metadata states HEVC's matrix, which the stream must name.
  let hevc = generated(
    &corpus,
    "hevc-bt709.mkv",
    &[
      "-f",
      "lavfi",
      "-i",
      "testsrc2=size=64x64:rate=25:duration=0.2",
      "-c:v",
      "libx265",
      "-x265-params",
      "bframes=0:log-level=none",
      "-colorspace",
      "bt709",
      "-color_primaries",
      "bt709",
      "-color_trc",
      "bt709",
    ],
  );
  let h264 = corpus.multi_track_mkv();
  let ts = corpus.transport_stream();
  let aac = h264_aac(&corpus, "h264-aac.mkv");
  for (name, source, kind, codec, header) in [
    ("l172-hevc.flv", &hevc, TrackKind::Video, CodecId::HEVC, 5),
    ("l172-h264.flv", &h264, TrackKind::Video, CodecId::H264, 5),
    ("l172-annexb.flv", &ts, TrackKind::Video, CodecId::H264, 5),
    ("l172-aac.flv", &aac, TrackKind::Audio, CodecId::AAC, 2),
  ] {
    let tag = if kind == TrackKind::Video { 9 } else { 8 };
    let open = |name: &str, bound: Option<u64>| {
      let target = output(&corpus, name);
      let options = bound.map_or_else(MuxOptions::new, |bytes| {
        MuxOptions::new().with_lowered_sequence_bound(bytes)
      });
      let opened = FfmpegOwnedMuxer::open_with(
        File::create(&target).expect("create"),
        ContainerName::new("flv"),
        first_track(source, kind, 1).0,
        &[],
        options,
      );
      (target, opened)
    };
    let (target, opened) = open(name, None);
    let (muxer, _) = opened.unwrap_or_else(|error| panic!("{name}: {error:?}"));
    muxer.finish().expect("finished");
    let (size, data) = flv_first_tag(&target, tag);
    assert!(
      size > header,
      "{name}: the premise, a record behind the header"
    );
    if name == "l172-annexb.flv" {
      let table = first_track(source, kind, 1).0;
      let configuration = table[0].side_data().extradata();
      assert!(
        configuration.starts_with(&[0, 0, 0, 1]) || configuration.starts_with(&[0, 0, 1]),
        "the premise: an Annex B configuration"
      );
      assert_eq!(data[header as usize], 1, "the avcC its writer made of it");
    }
    let below = format!("below-{name}");
    let (refused, opened) = open(&below, Some(u64::from(size) - 1));
    match opened {
      Err(MuxOpenError::ConfigurationInvalid {
        track,
        codec: refused_codec,
      }) => {
        assert_eq!(track, TrackIndex::new(0), "{name}");
        assert_eq!(refused_codec, codec, "{name}");
      }
      other => panic!(
        "{name}: expected ConfigurationInvalid, got {:?}",
        other.map(|_| ())
      ),
    }
    assert_eq!(
      std::fs::metadata(&refused).expect("the sink").len(),
      0,
      "{name}: nothing written"
    );
    let at = format!("at-{name}");
    let (taken, opened) = open(&at, Some(u64::from(size)));
    let (muxer, _) = opened.unwrap_or_else(|error| panic!("{at}: {error:?}"));
    muxer.finish().expect("finished");
    assert_eq!(
      flv_first_tag(&taken, tag),
      (size, data),
      "{name}: the same tag"
    );
  }
}

/// A buffer whose write fails once, as a full disk's would, once it is
/// armed — 1, the next write fails and it is 2 — and that counts, at 2,
/// every write that reaches it after: none must.
#[derive(Debug, Default)]
struct FailsOnce {
  bytes: io::Cursor<Vec<u8>>,
  state: Arc<AtomicU32>,
  after: Arc<AtomicU32>,
}

impl Write for FailsOnce {
  fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
    match self.state.load(Ordering::Relaxed) {
      1 => {
        self.state.store(2, Ordering::Relaxed);
        Err(io::Error::other("the disk is full"))
      }
      2 => {
        self.after.fetch_add(1, Ordering::Relaxed);
        self.bytes.write(buf)
      }
      _ => self.bytes.write(buf),
    }
  }
  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl Seek for FailsOnce {
  fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
    self.bytes.seek(pos)
  }
}

/// **L173 — a write that failed is not gone on from** (R20, ruled: the
/// write-failure poison): an AAC track into Matroska, MP4, MPEG-TS and
/// FLV, its sink failing once after the
/// header, packets written until one meets the failure: that write answers
/// it, once, the muxer's fault; the next is refused by name, its packet
/// handed back untouched and nothing allocated; `finish` is refused by
/// name, no trailer asked for; and no write reaches the sink after the one
/// that failed, though it would take it.
///
/// PLANT: the output not failed at a failed write — the next write and the
/// trailer reach libavformat, which answers the I/O context's kept failure
/// as a fault; the muxer's check dropped — the next write a fault, its
/// packet not handed back; `finish`'s dropped — the trailer asked for.
#[test]
fn l173_a_write_that_failed_is_not_gone_on_from() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mkv");
  let (_, frames) = whole_track(&source, TrackKind::Audio);
  let frame = audio_of(&frames[0]);
  for container in ["matroska", "mp4", "mpegts", "flv"] {
    let sink = FailsOnce::default();
    let (state, after) = (Arc::clone(&sink.state), Arc::clone(&sink.after));
    let (mut muxer, _) = FfmpegOwnedMuxer::open(
      sink,
      ContainerName::new(container),
      first_track(&source, TrackKind::Audio, 1).0,
      &[],
      PacketLimits::default(),
    )
    .unwrap_or_else(|error| panic!("{container}: {error:?}"));
    state.store(1, Ordering::Relaxed);
    let at = |index: i64| {
      AudioTrackPacket::new(
        TrackIndex::new(0),
        frame
          .clone()
          .with_pts(Some(ms(24 * index)))
          .with_dts(Some(ms(24 * index))),
      )
    };
    let mut index = 0;
    let fault = loop {
      assert!(
        index < 50_000,
        "{container}: the premise, a write meets the failure"
      );
      match muxer.write_audio(at(index)) {
        Ok(()) => index += 1,
        Err(MuxError::Fault(fault)) => break fault,
        Err(other) => panic!("{container}: expected the fault, got {other:?}"),
      }
    };
    assert_eq!(
      state.load(Ordering::Relaxed),
      2,
      "{container}: the sink's failure"
    );
    assert!(
      matches!(fault.stage(), MuxStage::Write { .. }),
      "{container}: a write's fault, at {:?}",
      fault.stage()
    );
    assert_eq!(
      fault.refusal(),
      None,
      "{container}: libavformat's answer, once"
    );
    let next = at(index + 1);
    match refusing!(muxer.write_audio(next.clone())) {
      Err(MuxError::Backend { refusal, packet }) => {
        assert_eq!(refusal, FfmpegMuxRefusal::OutputFailed, "{container}");
        untouched!(next, packet);
      }
      other => panic!("{container}: expected the refusal by name, got {other:?}"),
    }
    let finished = muxer.finish().expect_err("no trailer after a failed write");
    assert_eq!(finished.stage(), MuxStage::Trailer, "{container}");
    assert_eq!(
      finished.refusal(),
      Some(FfmpegMuxRefusal::OutputFailed),
      "{container}: the trailer refused by name"
    );
    assert_eq!(
      after.load(Ordering::Relaxed),
      0,
      "{container}: nothing written after the failure"
    );
  }
}

/// The read-back configuration of `path`'s first track of `kind`: the
/// record its writer made.
fn record_of(path: &Path, kind: TrackKind) -> Vec<u8> {
  let (table, _) = first_track(path, kind, 0);
  stream_extradata_of(&table[0])
}

/// **L174 — a configuration's Annex B rewrite is held to its buffer**
/// (R20, r2, ruled: a length that wraps is refused, under the budget the
/// caller raises, `CodecTicket::mirror_with`): MP4's, FLV's and
/// Matroska's H.264 writer rewrites an Annex B configuration, each unit
/// behind a 4-byte length, into a dynamic buffer of `INT_MAX` with its
/// padding, cut past it (`ff_nal_parse_units_buf`, `nal.c` 133–144;
/// `avc.c` 50). Of a configuration whose SPS opens on a 4-byte start code
/// and whose PPS on a 3-byte one — its rewrite a byte longer than it —
/// each writer's record reads back the same at a bound of the rewrite's
/// bytes; a byte below, the track is refused by name, nothing written. And
/// exactly where it is cut (R22, the census of exactness): the buffer cut
/// within an SEI of 3000 bytes the record leaves out, after the SPS and the
/// PPS, the record reads back whole; within it before the PPS, refused.
///
/// PLANT: the rewrite unjudged, judged a byte early, or not FLV's; the cut
/// refused whatever it takes.
#[test]
fn l174_a_configurations_annex_b_rewrite_is_held_to_its_buffer() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  assert!(
    sps.last() != Some(&0) && pps.last() != Some(&0),
    "the premise: units of no trailing zero"
  );
  let config = [&[0, 0, 0, 1][..], &sps, &[0, 0, 1], &pps].concat();
  // Each unit behind a 4-byte length: a byte more than the 3-byte start
  // code it replaces.
  let rewritten = (4 + sps.len() + 4 + pps.len()) as u64;
  assert_eq!(
    rewritten,
    config.len() as u64 + 1,
    "the premise: a byte longer"
  );
  for (container, extension) in [
    (ContainerName::MP4, "mp4"),
    (ContainerName::new("flv"), "flv"),
    (ContainerName::MATROSKA, "mkv"),
  ] {
    let open = |name: &str, bound: Option<u64>| {
      let target = output(&corpus, &format!("{name}.{extension}"));
      let options = bound.map_or_else(MuxOptions::new, |bytes| {
        MuxOptions::new().with_lowered_rewrite_bound(bytes)
      });
      let opened = FfmpegOwnedMuxer::open_with(
        File::create(&target).expect("create"),
        container.clone(),
        vec![restated(
          &row,
          ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
          &config,
          None,
          None,
        )],
        &[],
        options,
      );
      (target, opened)
    };
    let record = |name: &str, bound: Option<u64>| {
      let (target, opened) = open(name, bound);
      let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{name}.{extension}: {error:?}"));
      for frame in &frames {
        muxer
          .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone()))
          .map_err(|error| error.map_packet(drop))
          .unwrap_or_else(|error| panic!("{name}.{extension}: {error:?}"));
      }
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{name}.{extension}: {error:?}"));
      record_of(&target, TrackKind::Video)
    };
    let written = record("l174", None);
    assert_eq!(written[0], 1, "{extension}: the premise, an avcC read back");
    assert_eq!(
      record("l174-at", Some(rewritten)),
      written,
      "{extension}: at the bound, the same record"
    );
    let (refused, opened) = open("l174-below", Some(rewritten - 1));
    match opened {
      Err(MuxOpenError::ConfigurationInvalid { track, codec }) => {
        assert_eq!(track, TrackIndex::new(0), "{extension}");
        assert_eq!(codec, CodecId::H264, "{extension}");
      }
      other => panic!(
        "{extension}: expected ConfigurationInvalid, got {:?}",
        other.map(|_| ())
      ),
    }
    assert_eq!(
      std::fs::metadata(&refused).expect("the sink").len(),
      0,
      "{extension}: nothing written"
    );
    // An SEI of 3000 bytes, which the record leaves out: the buffer cut
    // within it — `1024 × ⌊(bound + 64) / 1024⌋ − 64` bytes walked, a
    // bound of that form its own — after the PPS, and before it.
    let sei = [&[0, 0, 1, 0x06, 0x05][..], &[0x55; 2998]].concat();
    let walked = |end: u64| (end + 63) / 1024 * 1024 - 64;
    let after = [&config[..], &sei].concat();
    let cut = walked(rewritten + 4 + 3000);
    let opened = |name: &str, config: &[u8], bound: u64| {
      FfmpegOwnedMuxer::open_with(
        File::create(output(&corpus, &format!("{name}.{extension}"))).expect("create"),
        container.clone(),
        vec![restated(
          &row,
          ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
          config,
          None,
          None,
        )],
        &[],
        MuxOptions::new().with_lowered_rewrite_bound(bound),
      )
      .map(drop)
    };
    opened("l174-cut-sei", &after, cut)
      .unwrap_or_else(|error| panic!("{extension}: an SEI cut, {error:?}"));
    let before = [&[0, 0, 0, 1][..], &sps, &sei, &[0, 0, 1], &pps].concat();
    let cut = walked(4 + sps.len() as u64 + 4 + 3000);
    assert!(
      matches!(
        opened("l174-cut-pps", &before, cut),
        Err(MuxOpenError::ConfigurationInvalid { .. })
      ),
      "{extension}: the PPS cut away"
    );
  }
}

/// The `esds` box `path` holds, and its ES descriptor's length as its four
/// bytes of seven bits read (`put_descr`, `movenc.c` 694–701).
fn esds_of(path: &Path) -> (u32, Vec<u8>) {
  let bytes = std::fs::read(path).expect("the file");
  let at = bytes
    .windows(4)
    .position(|window| window == b"esds")
    .expect("an esds");
  let size = u32::from_be_bytes([bytes[at - 4], bytes[at - 3], bytes[at - 2], bytes[at - 1]]);
  let whole = bytes[at - 4..at - 4 + size as usize].to_vec();
  assert_eq!(bytes[at + 8], 0x03, "the ES descriptor's tag");
  let length = bytes[at + 9..at + 13]
    .iter()
    .fold(0_u32, |length, byte| length << 7 | u32::from(byte & 0x7F));
  (length, whole)
}

/// **L175 — an `esds` is held to its descriptors' 28 bits** (R20, r2,
/// ruled: a length that wraps is refused, under the budget the caller
/// raises): the MOV family writes an AAC track's configuration into its
/// `esds`, MP4's sample entry's and MOV's `wave`'s, its ES descriptor of
/// it and 32 bytes, each descriptor's length in four bytes of seven bits,
/// the bits past 28 lost (`movenc.c` 694–701, 765–816, 1072–1077). The
/// length read back is the configuration's and 32; at a bound of it the
/// same `esds`; a byte below, the track is refused by name, nothing
/// written.
///
/// PLANT: the descriptor unjudged, its 32 bytes counted 31, or MOV's AAC
/// not counted as written.
#[test]
fn l175_an_esds_is_held_to_its_descriptors_28_bits() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mkv");
  let (table, packets) = first_track(&source, TrackKind::Audio, 8);
  let config = stream_extradata_of(&table[0]);
  assert!(!config.is_empty(), "the premise: an AudioSpecificConfig");
  for (container, extension) in [
    (ContainerName::MP4, "mp4"),
    (ContainerName::new("mov"), "mov"),
  ] {
    let open = |name: &str, bound: Option<u64>| {
      let target = output(&corpus, &format!("{name}.{extension}"));
      let options = bound.map_or_else(MuxOptions::new, |bytes| {
        MuxOptions::new().with_lowered_descriptor_bound(bytes)
      });
      let opened = FfmpegOwnedMuxer::open_with(
        File::create(&target).expect("create"),
        container.clone(),
        first_track(&source, TrackKind::Audio, 0).0,
        &[],
        options,
      );
      (target, opened)
    };
    let esds = |name: &str, bound: Option<u64>| {
      let (target, opened) = open(name, bound);
      let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{name}.{extension}: {error:?}"));
      for packet in &packets {
        muxer
          .write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet)))
          .map_err(|error| error.map_packet(drop))
          .unwrap_or_else(|error| panic!("{name}.{extension}: {error:?}"));
      }
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{name}.{extension}: {error:?}"));
      esds_of(&target)
    };
    let (length, written) = esds("l175", None);
    assert_eq!(
      u64::from(length),
      config.len() as u64 + 32,
      "{extension}: the ES descriptor, the configuration and 32 bytes"
    );
    assert_eq!(
      esds("l175-at", Some(u64::from(length))),
      (length, written),
      "{extension}: at the bound, the same esds"
    );
    let (refused, opened) = open("l175-below", Some(u64::from(length) - 1));
    match opened {
      Err(MuxOpenError::ConfigurationInvalid { track, codec }) => {
        assert_eq!(track, TrackIndex::new(0), "{extension}");
        assert_eq!(codec, CodecId::AAC, "{extension}");
      }
      other => panic!(
        "{extension}: expected ConfigurationInvalid, got {:?}",
        other.map(|_| ())
      ),
    }
    assert_eq!(
      std::fs::metadata(&refused).expect("the sink").len(),
      0,
      "{extension}: nothing written"
    );
  }
}

/// **L176 — a VC-1 sequence header is held to its reader** (R20, r2,
/// ruled: a length that wraps is refused, under the budget the caller
/// raises): MP4's `dvc1` unescapes each unit of the configuration and
/// reads a sequence header's fields through libavcodec's bit reader,
/// which takes no more than its bits' `int` holds — past them a reader of
/// no buffer, read through (`movenc.c` 1126–1149; `get_bits.h` 517–534).
/// Of a sequence header of two bytes, and of one of seven whose
/// emulation prevention byte unescaping drops: at a bound of its
/// unescaped bytes the same record reads back; a byte below, the track is
/// refused by name, nothing written.
///
/// PLANT: the sequence header unjudged, or counted escaped.
#[test]
fn l176_a_vc1_sequence_header_is_held_to_its_reader() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames) = recoded_fixture(&corpus, &[0, 0, 1, 0x0D, 0x11]);
  for (name, config, unescaped) in [
    ("l176-two", vec![0, 0, 1, 0x0F, 0xC8, 0x0A], 2_u64),
    (
      "l176-escaped",
      vec![0, 0, 1, 0x0F, 0xC8, 0x0A, 0, 0, 3, 1, 0x0A],
      6,
    ),
  ] {
    let open = |suffix: &str, bound: Option<u64>| {
      let target = output(&corpus, &format!("{name}{suffix}.mp4"));
      let options = bound.map_or_else(MuxOptions::new, |bytes| {
        MuxOptions::new().with_lowered_reader_bound(bytes)
      });
      let opened = FfmpegOwnedMuxer::open_with(
        File::create(&target).expect("create"),
        ContainerName::MP4,
        vec![restated(
          &row,
          ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VC1,
          &config,
          None,
          None,
        )],
        &[],
        options,
      );
      (target, opened)
    };
    let record = |suffix: &str, bound: Option<u64>| {
      let (target, opened) = open(suffix, bound);
      let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{name}{suffix}: {error:?}"));
      for frame in &frames {
        muxer
          .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone()))
          .map_err(|error| error.map_packet(drop))
          .unwrap_or_else(|error| panic!("{name}{suffix}: {error:?}"));
      }
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{name}{suffix}: {error:?}"));
      std::fs::read(&target).expect("the file")
    };
    let written = record("", None);
    assert!(
      written.windows(4).any(|window| window == b"dvc1"),
      "{name}: the premise, a dvc1 written"
    );
    assert_eq!(
      record("-at", Some(unescaped)),
      written,
      "{name}: at the bound, the same file"
    );
    let (refused, opened) = open("-below", Some(unescaped - 1));
    match opened {
      Err(MuxOpenError::ConfigurationInvalid { track, codec }) => {
        assert_eq!(track, TrackIndex::new(0), "{name}");
        assert_eq!(codec, CodecId::VC1, "{name}");
      }
      other => panic!(
        "{name}: expected ConfigurationInvalid, got {:?}",
        other.map(|_| ())
      ),
    }
    assert_eq!(
      std::fs::metadata(&refused).expect("the sink").len(),
      0,
      "{name}: nothing written"
    );
  }
}

/// Each PES packet of the stream `id` in the MPEG-TS file `path`, in
/// order: its header's PTS and DTS bytes, and its payload, joined across
/// its transport packets.
fn pes_of(path: &Path, id: u8) -> Vec<(u64, Vec<u8>)> {
  let bytes = std::fs::read(path).expect("the file");
  let mut pid = None;
  let mut pes: Vec<Vec<u8>> = Vec::new();
  for packet in bytes.chunks_exact(188) {
    assert_eq!(packet[0], 0x47, "a sync byte");
    let this = (u16::from(packet[1] & 0x1F) << 8) | u16::from(packet[2]);
    let start = packet[1] & 0x40 != 0;
    let control = (packet[3] >> 4) & 3;
    if control & 1 == 0 {
      continue;
    }
    let offset = if control & 2 != 0 {
      5 + usize::from(packet[4])
    } else {
      4
    };
    let payload = &packet[offset..];
    if start && payload.len() >= 4 && payload[..3] == [0, 0, 1] && payload[3] == id {
      pid = Some(this);
      pes.push(payload.to_vec());
    } else if pid == Some(this)
      && let Some(last) = pes.last_mut()
    {
      last.extend_from_slice(payload);
    }
  }
  pes
    .into_iter()
    .map(|bytes| {
      let header = usize::from(bytes[8]);
      (header as u64, bytes[9 + header..].to_vec())
    })
    .collect()
}

/// **L177 — MPEG-TS's picture payloads are counted as it sums them** (R20,
/// r2, ruled: a length that wraps is refused, under the budget the caller
/// raises, [`PacketLimits`]): MPEG-TS writes an H.264, HEVC or VVC packet
/// behind an access unit delimiter where its picture carries none, and an
/// IDR picture behind the configuration where it carries no parameter set,
/// summing them in an `int`, and the PES packet's length of them, its
/// header's PTS and DTS and three bytes, in another (`mpegtsenc.c`
/// 1851–1864, 1907–2070, 1669). Of an Annex B configuration: H.264's IDR
/// of no delimiter, its delimiter and configuration added; a frame of its
/// own delimiter, as it is; the IDR behind its own delimiter, the
/// delimiter moved before the configuration; the IDR behind its own
/// parameter sets, a delimiter alone. HEVC's IDR, a delimiter and the
/// configuration; VVC's, the same — MPEG-TS reads VVC's first type as 0,
/// whatever it is. Each payload read back is as counted; at a bound of
/// the most a packet's PES length comes to, every packet is written the
/// same; a byte below, the packet that comes to it is refused by name,
/// handed back untouched, the others written.
///
/// PLANT: the sums unjudged; the moved delimiter counted as added; VVC's
/// type read as its unit's.
#[test]
fn l177_mpeg_ts_counts_a_pictures_payload_as_it_sums_it() {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let aud: &[u8] = &[0, 0, 0, 1, 9, 0xF0];
  let idr = frames[0].data().as_ref().to_vec();
  let p = frames[1].data().as_ref().to_vec();
  let (hevc_row, hevc_frames) = recoded_fixture(
    &corpus,
    &start_coded(&[&escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42])]),
  );
  let (vvc_row, vvc_frames) = recoded_fixture(&corpus, &start_coded(&[&vvc_unit(8)]));
  let at = |index: i64, bytes: &[u8], key: bool| {
    let flags = if key {
      PacketFlags::KEY
    } else {
      PacketFlags::empty()
    };
    video_at(
      &video_holding(&frames[0], bytes).with_flags(flags),
      Some(40 * index),
      40 * index,
    )
  };
  let h264_config = start_coded(&[&sps, &pps]);
  let recoded =
    |frames: &[Video], config: &[u8]| -> Vec<(VideoTrackPacket<Ffmpeg, FfmpegBytes>, u64)> {
      frames
        .iter()
        .map(|frame| {
          let key = frame.flags().contains(PacketFlags::KEY);
          (
            VideoTrackPacket::new(TrackIndex::new(0), frame.clone()),
            7 + if key { config.len() as u64 } else { 0 },
          )
        })
        .collect()
    };
  let cases: Vec<(
    &str,
    &Described,
    Id,
    Vec<u8>,
    Vec<(VideoTrackPacket<Ffmpeg, FfmpegBytes>, u64)>,
  )> = vec![
    (
      "h264",
      &row,
      Id::AV_CODEC_ID_H264,
      h264_config.clone(),
      vec![
        (at(0, &idr, true), 6 + h264_config.len() as u64),
        (at(1, &[aud, &p].concat(), false), 0),
        (
          at(2, &[aud, &idr].concat(), true),
          1 + h264_config.len() as u64,
        ),
        (at(3, &[&h264_config[..], &idr].concat(), true), 6),
      ],
    ),
    (
      "hevc",
      &hevc_row,
      Id::AV_CODEC_ID_HEVC,
      hevc_base(),
      recoded(&hevc_frames, &hevc_base()),
    ),
    (
      "vvc",
      &vvc_row,
      Id::AV_CODEC_ID_VVC,
      vvc_sets(1, 1, 1),
      recoded(&vvc_frames, &vvc_sets(1, 1, 1)),
    ),
  ];
  for (name, row, codec, config, packets) in cases {
    assert!(
      packets[0].0.packet().flags().contains(PacketFlags::KEY),
      "{name}: the premise, a key frame first"
    );
    let write = |suffix: &str, bound: Option<u64>| {
      let target = output(&corpus, &format!("l177-{name}{suffix}.ts"));
      let options = bound.map_or_else(MuxOptions::new, |bytes| {
        MuxOptions::new().with_lowered_pes_bound(bytes)
      });
      let mut muxer = muxer_with(
        &target,
        ContainerName::new("mpegts"),
        vec![restated(row, codec, &config, None, None)],
        options,
      );
      let mut refused = Vec::new();
      for (index, (packet, _)) in packets.iter().enumerate() {
        match refusing!(muxer.write_video(packet.clone())) {
          Ok(()) => {}
          Err(MuxError::Backend {
            refusal,
            packet: back,
          }) => {
            assert_eq!(refusal, payload(PayloadRule::PesSize), "{name}{suffix}");
            untouched!(packet, back);
            refused.push(index);
          }
          Err(other) => panic!("{name}{suffix}: {other:?}"),
        }
      }
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{name}{suffix}: {error:?}"));
      (pes_of(&target, 0xE0), refused)
    };
    let (written, none) = write("", None);
    assert!(none.is_empty(), "{name}: nothing refused");
    assert_eq!(written.len(), packets.len(), "{name}: a PES packet a frame");
    // Each payload as counted: the packet, and what MPEG-TS adds before it
    // — but where it moves the packet's own delimiter first.
    let mut longest = 0;
    for ((header, bytes), (packet, added)) in written.iter().zip(&packets) {
      let data = packet.packet().data().as_ref();
      assert_eq!(
        bytes.len() as u64,
        data.len() as u64 + added,
        "{name}: the payload as counted"
      );
      assert!(
        bytes.ends_with(data) || *added == 1 + config.len() as u64,
        "{name}: the packet last"
      );
      longest = longest.max(bytes.len() as u64 + header + 3);
    }
    let (at_bound, none) = write("-at", Some(longest));
    assert!(none.is_empty(), "{name}: at the bound, nothing refused");
    assert_eq!(at_bound, written, "{name}: at the bound, the same payloads");
    let (below, refused) = write("-below", Some(longest - 1));
    let expected: Vec<usize> = written
      .iter()
      .enumerate()
      .filter(|(_, (header, bytes))| bytes.len() as u64 + header + 3 > longest - 1)
      .map(|(index, _)| index)
      .collect();
    assert!(!expected.is_empty(), "{name}: the premise, one refused");
    assert_eq!(
      refused, expected,
      "{name}: refused where it comes to the bound"
    );
    let kept: Vec<(u64, Vec<u8>)> = written
      .iter()
      .enumerate()
      .filter(|(index, _)| !expected.contains(index))
      .map(|(_, pes)| pes.clone())
      .collect();
    assert_eq!(below, kept, "{name}: the others written the same");
  }
}

/// The samples of the Opus packet `bytes` as MPEG-TS counts them, of its
/// table-of-contents byte and, for code 3, its count byte; none past
/// 120 ms (`opus_get_packet_samples`, `mpegtsenc.c` 1803–1849).
fn opus_samples_of(bytes: &[u8]) -> i64 {
  const DURATIONS: [i64; 32] = [
    480, 960, 1920, 2880, 480, 960, 1920, 2880, 480, 960, 1920, 2880, 480, 960, 480, 960, 120, 240,
    480, 960, 120, 240, 480, 960, 120, 240, 480, 960, 120, 240, 480, 960,
  ];
  let toc = bytes[0];
  let frames = match toc & 3 {
    0 => 1,
    1 | 2 => 2,
    _ => i64::from(bytes[1] & 63),
  };
  let duration = frames * DURATIONS[usize::from(toc >> 3)];
  if duration > 5760 { 0 } else { duration }
}

/// **L178 — MPEG-TS's audio payloads are counted as it sums them** (R20,
/// r2, by the class: a length that wraps is refused, under the budget the
/// caller raises, [`PacketLimits`]): MPEG-TS writes an Opus packet behind
/// a control header — two bytes, a byte for each 255 of its size and one
/// more, and two while the start trim its initial padding makes is left —
/// summed in an `int`; holds an audio packet of at most its PES payload
/// size, 2930 bytes, for the next, summing the two in an `int` before it
/// writes the held one; and writes a longer one alone, its PES length of
/// it, its header's PTS and DTS and three bytes in an `int`
/// (`mpegtsenc.c` 2071–2140, 2205–2236, 1669). Of the packets as encoded,
/// each held; and of the first grown past 2930 bytes, written alone: each
/// payload read back as counted; at a bound of the most a packet comes to
/// — alone, or beside the one held — every packet written the same; a
/// byte below, each packet that comes to it refused by name, handed back
/// untouched, the next judged beside the last one written.
///
/// PLANT: the sums unjudged; the held sum unjudged; the start trim or the
/// PES header not counted.
#[test]
fn l178_mpeg_ts_counts_an_audio_payload_as_it_sums_it() {
  let Some(corpus) = Corpus::new() else { return };
  let source = opus_of_two_bytes_mkv(&corpus);
  let (table, packets) = first_track(&source, TrackKind::Audio, 8);
  let ticket = table[0].side_data();
  let trim = i64::from(ticket.initial_padding()) * 48_000 / i64::from(ticket.sample_rate());
  assert!(trim > 0, "the premise: a start trim");
  let encoded: Vec<Audio> = packets.iter().map(audio_of).collect();
  let mut grown = encoded.clone();
  let mut big = grown[0].data().as_ref().to_vec();
  big.resize(4000, 0x11);
  grown[0] = audio_holding(&grown[0], &big);
  for (name, frames) in [("held", encoded), ("alone", grown)] {
    let offered: Vec<AudioTrackPacket<Ffmpeg, FfmpegBytes>> = frames
      .iter()
      .map(|frame| AudioTrackPacket::new(TrackIndex::new(0), frame.clone()))
      .collect();
    // Each packet's bytes behind its control header: two for the start
    // trim while one is left, each packet's samples trimmed off it.
    let mut left = trim;
    let counted: Vec<u64> = frames
      .iter()
      .map(|frame| {
        let bytes = frame.data().as_ref();
        let size = bytes.len() as u64;
        let trimming = left != 0;
        left -= left.min(opus_samples_of(bytes));
        size + 2 + size / 255 + 1 + if trimming { 2 } else { 0 }
      })
      .collect();
    let write = |suffix: &str, bound: Option<u64>| {
      let target = output(&corpus, &format!("l178-{name}{suffix}.ts"));
      let options = bound.map_or_else(MuxOptions::new, |bytes| {
        MuxOptions::new().with_lowered_pes_bound(bytes)
      });
      let mut muxer = muxer_with(
        &target,
        ContainerName::new("mpegts"),
        first_track(&source, TrackKind::Audio, 0).0,
        options,
      );
      let mut refused = Vec::new();
      for (index, packet) in offered.iter().enumerate() {
        match refusing!(muxer.write_audio(packet.clone())) {
          Ok(()) => {}
          Err(MuxError::Backend {
            refusal,
            packet: back,
          }) => {
            assert_eq!(refusal, payload(PayloadRule::PesSize), "{name}{suffix}");
            untouched!(packet, back);
            refused.push(index);
          }
          Err(other) => panic!("{name}{suffix}: {other:?}"),
        }
      }
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{name}{suffix}: {error:?}"));
      (pes_of(&target, 0xBD), refused)
    };
    let (written, none) = write("", None);
    assert!(none.is_empty(), "{name}: nothing refused");
    assert_eq!(
      written.len(),
      offered.len(),
      "{name}: a PES packet a packet"
    );
    for ((_, bytes), counted) in written.iter().zip(&counted) {
      assert_eq!(
        bytes.len() as u64,
        *counted,
        "{name}: the payload as counted"
      );
    }
    assert_eq!(
      counted[0] > 2930,
      name == "alone",
      "{name}: the premise, the first alone or held"
    );
    assert!(
      counted[1..].iter().all(|&size| size <= 2930),
      "{name}: the premise, the others held"
    );
    // What each packet comes to beside the last one written: alone, its
    // PES length; held, beside the one held before it.
    let judge = |bound: u64| {
      let mut held = 0;
      let mut refused = Vec::new();
      for (index, ((header, _), &size)) in written.iter().zip(&counted).enumerate() {
        let alone = size > 2930;
        if size > bound || (held > 0 && held + size > bound) || (alone && size + header + 3 > bound)
        {
          refused.push(index);
        } else {
          held = if alone { 0 } else { size };
        }
      }
      refused
    };
    let most = written
      .iter()
      .zip(&counted)
      .enumerate()
      .map(|(index, ((header, _), &size))| {
        let held = index.checked_sub(1).map_or(0, |last| {
          if counted[last] > 2930 {
            0
          } else {
            counted[last]
          }
        });
        let alone = if size > 2930 { size + header + 3 } else { 0 };
        size.max(held + size).max(alone)
      })
      .max()
      .expect("a packet");
    assert!(
      judge(most).is_empty(),
      "{name}: nothing refused at the most"
    );
    let (at, none) = write("-at", Some(most));
    assert!(none.is_empty(), "{name}: at the bound, nothing refused");
    assert_eq!(at, written, "{name}: at the bound, the same payloads");
    let expected = judge(most - 1);
    assert!(!expected.is_empty(), "{name}: the premise, one refused");
    let (_, refused) = write("-below", Some(most - 1));
    assert_eq!(
      refused, expected,
      "{name}: refused where each comes to the bound"
    );
  }
}

/// The audio elementary stream of the MPEG-TS file `path`: its MPEG audio
/// stream's PES payloads, joined.
fn ts_audio_stream(path: &Path) -> Vec<u8> {
  pes_of(path, 0xC0)
    .into_iter()
    .flat_map(|(_, bytes)| bytes)
    .collect()
}

/// `fields`, each a value of its width in bits, high bit first, the last
/// byte filled with zeros.
fn bits_of(fields: &[(u32, u32)]) -> Vec<u8> {
  let mut out = Vec::new();
  let (mut acc, mut used) = (0_u32, 0_u32);
  for &(value, width) in fields {
    for bit in (0..width).rev() {
      acc = (acc << 1) | ((value >> bit) & 1);
      used += 1;
      if used == 8 {
        out.push(acc as u8);
        (acc, used) = (0, 0);
      }
    }
  }
  if used > 0 {
    out.push((acc << (8 - used)) as u8);
  }
  out
}

/// An AudioSpecificConfig of AAC LC at 44.1 kHz of channel configuration 0,
/// its program config element naming one front channel pair and no
/// comment.
fn aac_pce_config() -> Vec<u8> {
  bits_of(&[
    (2, 5),
    (4, 4),
    (0, 4),
    (0, 3),
    // The element: its tag, object type, sampling index; one front
    // element, no side, back, LFE, data or coupling element; no mixdown.
    (0, 4),
    (1, 2),
    (4, 4),
    (1, 4),
    (0, 4),
    (0, 4),
    (0, 2),
    (0, 3),
    (0, 4),
    (0, 3),
    // The front element, a pair, of tag 0; the byte alignment; no comment.
    (1, 1),
    (0, 4),
    (0, 1),
    (0, 8),
  ])
}

/// **L179 — MPEG-TS writes raw AAC in the ADTS frames FFmpeg's writer
/// makes** (R20, r3, ruled: A16 — this muxer frames each raw AAC packet in
/// ADTS itself, from the AudioSpecificConfig, so that MPEG-TS takes the
/// frame as it is and never feeds its nested ADTS muxer, `mpegtsenc.c`
/// 1977–2005): of the corpus's AAC LC and of a configuration of channel
/// configuration 0 and a program config element, the packets written into
/// MPEG-TS read back, byte for byte, as the frames FFmpeg's ADTS muxer
/// writes of them — the one MPEG-TS nested — the element before the first
/// alone. A configuration ADTS cannot carry is refused at open by name, as
/// FFmpeg's ADTS writer refuses it (`adts_decode_extradata`, `adtsenc.c`
/// 52–108): an object type past 4, the escape sampling index 15, a frame of
/// 960 samples, the core coder, the extension flag; and a frame past the
/// 8191 bytes the header's 13-bit length counts, at the packet, handed
/// back untouched — at 8191, written.
///
/// PLANT: a frame's length a byte short; the element never written, or
/// written before every frame; the object type written as it is.
#[test]
fn l179_mpeg_ts_writes_raw_aac_in_the_adts_frames_ffmpegs_writer_makes() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mkv");
  let (table, packets) = first_track(&source, TrackKind::Audio, 8);
  let lc = stream_extradata_of(&table[0]);
  let frames: Vec<Audio> = packets.iter().map(audio_of).collect();
  assert!(
    frames
      .iter()
      .all(|frame| frame.data().as_ref()[..2] != [0xFF, 0xF1][..]),
    "the premise: raw frames"
  );
  let restate = |config: &[u8]| {
    let (rows, _) = first_track(&source, TrackKind::Audio, 0);
    restated(
      &rows[0],
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_AAC,
      config,
      None,
      None,
    )
  };
  let write = |name: &str, container: ContainerName, config: &[u8], frames: &[Audio]| {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, container, vec![restate(config)]);
    for frame in frames {
      muxer
        .write_audio(AudioTrackPacket::new(TrackIndex::new(0), frame.clone()))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    }
    muxer
      .finish()
      .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    target
  };
  for (name, config, pce) in [("lc", lc.clone(), 0), ("pce", aac_pce_config(), 7)] {
    let ts = write(
      &format!("l179-{name}.ts"),
      ContainerName::new("mpegts"),
      &config,
      &frames,
    );
    let adts = write(
      &format!("l179-{name}.aac"),
      ContainerName::new("adts"),
      &config,
      &frames,
    );
    let written = std::fs::read(&adts).expect("the ADTS file");
    let expected: usize = frames
      .iter()
      .map(|frame| 7 + frame.data().as_ref().len())
      .sum::<usize>()
      + pce;
    assert_eq!(
      written.len(),
      expected,
      "{name}: the premise, FFmpeg's frames"
    );
    assert_eq!(
      ts_audio_stream(&ts),
      written,
      "{name}: MPEG-TS's frames, FFmpeg's ADTS writer's byte for byte"
    );
  }
  // Configurations ADTS cannot carry, refused at open.
  let lc_with = |fields: &[(u32, u32)]| bits_of(fields);
  for (name, config) in [
    (
      "an object type past 4",
      lc_with(&[(23, 5), (4, 4), (2, 4), (0, 3)]),
    ),
    (
      "the escape sampling index",
      lc_with(&[(2, 5), (15, 4), (44_100, 24), (2, 4), (0, 3)]),
    ),
    (
      "a frame of 960 samples",
      lc_with(&[(2, 5), (4, 4), (2, 4), (4, 3)]),
    ),
    (
      "the core coder",
      lc_with(&[(2, 5), (4, 4), (2, 4), (2, 3), (0, 14)]),
    ),
    (
      "the extension flag",
      lc_with(&[(2, 5), (4, 4), (2, 4), (1, 3)]),
    ),
  ] {
    let target = output(&corpus, "l179-refused.ts");
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new("mpegts"),
      vec![restate(&config)],
      &[],
      PacketLimits::default(),
    );
    match opened {
      Err(MuxOpenError::ConfigurationInvalid { track, codec }) => {
        assert_eq!(track, TrackIndex::new(0), "{name}");
        assert_eq!(codec, CodecId::AAC, "{name}");
      }
      other => panic!(
        "{name}: expected ConfigurationInvalid, got {:?}",
        other.map(|_| ())
      ),
    }
    assert_eq!(
      std::fs::metadata(&target).expect("the sink").len(),
      0,
      "{name}: nothing written"
    );
  }
  // A frame past 8191 bytes, the first carrying the element: refused.
  for (name, config, pce) in [("lc", lc, 0_usize), ("pce", aac_pce_config(), 7)] {
    let target = output(&corpus, &format!("l179-{name}-long.ts"));
    let mut muxer = muxer_into(
      &target,
      ContainerName::new("mpegts"),
      vec![restate(&config)],
    );
    let long = |len: usize| {
      AudioTrackPacket::new(
        TrackIndex::new(0),
        audio_holding(&frames[0], &vec![0x21; len]),
      )
    };
    let past = long(8192 - 7 - pce);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
    assert_eq!(refusal, payload(PayloadRule::AdtsFrameLength), "{name}");
    untouched!(past, back);
    muxer
      .write_audio(long(8191 - 7 - pce))
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("{name}: at 8191: {error:?}"));
    muxer
      .finish()
      .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    let stream = ts_audio_stream(&target);
    assert_eq!(stream.len(), 8191, "{name}: one frame of 8191 bytes");
    assert_eq!(
      (usize::from(stream[3] & 3) << 11)
        | (usize::from(stream[4]) << 3)
        | usize::from(stream[5] >> 5),
      8191,
      "{name}: its length as its header counts it"
    );
  }
}

/// The variable whose presence makes [`l180_in_a_process_of_its_own`]
/// run.
const L180_CHILD: &str = "MEDIAENCODE_L180_CHILD";

/// **L180 — A16's road is closed: MPEG-TS takes this muxer's frame as it
/// is** (R20, r3, ruled): MPEG-TS's nested ADTS muxer writes each raw AAC
/// frame into a dynamic buffer it closes unchecked (`mpegtsenc.c`
/// 1985–2003): a frame of 1024 bytes, flushed after the packet into an
/// allocation of 1024 (`flush_if_needed`, `mux.c` 426–434;
/// `avio_write_marker`, `aviobuf.c` 464–470), whose close's 64 bytes of
/// padding grow it to 1537 — and where that
/// growth fails, the close answers a null buffer and `-64` bytes, which
/// MPEG-TS copies into its payload, a memory fault (2232; `aviobuf.c`
/// 1281–1311, 1410–1436). With libavutil's allocations held at 1536 bytes
/// — below that growth, above the frame and its padding — a raw frame of
/// 1017 bytes is written whole, framed here, the nested muxer never fed:
/// in a process of its own, which ends well.
///
/// PLANT: the frame handed raw, MPEG-TS's nested muxer feeding it — the
/// process ends by the null copy, `SIGSEGV`.
#[test]
fn l180_a16s_road_is_closed_mpeg_ts_takes_the_frame_as_it_is() {
  if std::env::var_os(L180_CHILD).is_some() {
    return;
  }
  let status = std::process::Command::new(std::env::current_exe().expect("the lane"))
    .args([
      "--exact",
      "l180_in_a_process_of_its_own",
      "--test-threads=1",
      "--nocapture",
    ])
    .env(L180_CHILD, "1")
    .status()
    .expect("the process of its own");
  assert!(
    status.success(),
    "the frame written whole under the cap: {status}"
  );
}

/// L180's body, in a process of its own (its caller sets [`L180_CHILD`]);
/// elsewhere nothing.
#[test]
fn l180_in_a_process_of_its_own() {
  if std::env::var_os(L180_CHILD).is_none() {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mkv");
  let (table, packets) = first_track(&source, TrackKind::Audio, 1);
  let target = output(&corpus, "l180.ts");
  let mut muxer = muxer_into(&target, ContainerName::new("mpegts"), table);
  let frame = audio_holding(&audio_of(&packets[0]), &[0x21; 1017]);
  // SAFETY: a store of the process's cap, which libavutil reads
  // atomically at every allocation; this process runs this law alone.
  unsafe { ffmpeg_next::ffi::av_max_alloc(1536) };
  let written = muxer
    .write_audio(AudioTrackPacket::new(TrackIndex::new(0), frame))
    .map_err(|error| error.map_packet(drop));
  // SAFETY: as above: the cap back at libavutil's own, `INT_MAX`.
  unsafe { ffmpeg_next::ffi::av_max_alloc(i32::MAX as usize) };
  written.expect("the frame written whole under the cap");
  muxer.finish().expect("finished");
  let stream = ts_audio_stream(&target);
  assert_eq!(
    stream.len(),
    7 + 1017,
    "the frame, its header and its payload"
  );
  assert_eq!(
    &stream[7..],
    &[0x21; 1017][..],
    "the payload after the header"
  );
}

/// `row` restated of the initial padding `padding`, its configuration and
/// its other fields as they are.
fn padded(row: &Described, padding: i32) -> Described {
  let index = row.side_data().stream_index();
  let mut parameters = row.side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the write
  // of a plain integer field.
  unsafe { (*parameters.as_mut_ptr()).initial_padding = padding };
  let ticket = CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  TrackDescription::new(row.timebase(), row.params().duplicate(), ticket)
    .expect("a timed track")
    .with_extradata(Some(bytes_of(&stream_extradata_of(row))))
    .with_language(row.language().cloned())
    .with_disposition(row.disposition())
}

/// **L182 — MPEG-TS refuses an Opus padding its `int` cannot count** (R20,
/// part 2b-i, ruled: a length that wraps is refused): MPEG-TS counts an
/// Opus track's start trim as `initial_padding * 48000 / sample_rate` in
/// `int`s at its start (`mpegts_init`, `mpegtsenc.c` 1277–1279), a signed
/// overflow past 44 739 samples either way. A track of 44 739 samples of
/// padding, or of −44 739, is written, its first control header carrying
/// a start trim; of 44 740, or −44 740, refused at open by name, nothing
/// written.
///
/// PLANT: the padding unjudged; its range a sample short.
#[test]
fn l182_mpeg_ts_refuses_an_opus_padding_its_int_cannot_count() {
  let Some(corpus) = Corpus::new() else { return };
  let source = opus_of_two_bytes_mkv(&corpus);
  let (table, packets) = first_track(&source, TrackKind::Audio, 4);
  for (padding, refused) in [
    (44_739, false),
    (44_740, true),
    (-44_739, false),
    (-44_740, true),
  ] {
    let target = output(&corpus, &format!("l182-{padding}.ts"));
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new("mpegts"),
      vec![padded(&table[0], padding)],
      &[],
      PacketLimits::default(),
    );
    if refused {
      match opened {
        Err(MuxOpenError::InitialPaddingTooLong { track }) => {
          assert_eq!(track, TrackIndex::new(0), "{padding}");
        }
        other => panic!(
          "{padding}: expected InitialPaddingTooLong, got {:?}",
          other.map(|_| ())
        ),
      }
      assert_eq!(
        std::fs::metadata(&target).expect("the sink").len(),
        0,
        "{padding}: nothing written"
      );
      continue;
    }
    let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{padding}: {error:?}"));
    for packet in &packets {
      muxer
        .write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet)))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{padding}: {error:?}"));
    }
    muxer
      .finish()
      .unwrap_or_else(|error| panic!("{padding}: {error:?}"));
    let pes = pes_of(&target, 0xBD);
    assert_eq!(pes.len(), packets.len(), "{padding}: a PES packet a packet");
    assert_ne!(
      pes[0].1[1] & 0x10,
      0,
      "{padding}: the first control header's start trim"
    );
  }
}

/// The OBUs of the AV1 unit `bytes`, or `None` where one has no size field
/// or runs past the unit.
fn sized_obus_of(bytes: &[u8]) -> Option<usize> {
  let (mut at, mut count) = (0, 0);
  while at < bytes.len() {
    let header = bytes[at];
    if header & 0x02 == 0 {
      return None;
    }
    at += 1 + usize::from(header & 0x04 != 0);
    let mut size = 0;
    for shift in 0..8 {
      let byte = *bytes.get(at)?;
      at += 1;
      size |= usize::from(byte & 0x7F) << (7 * shift);
      if byte & 0x80 == 0 {
        break;
      }
    }
    at += size;
    count += 1;
  }
  (at == bytes.len()).then_some(count)
}

/// **L183 — FLV's `extract_extradata` split is held to what libavcodec
/// allocates** (R20, part 2b-i, ruled: a length that wraps is refused,
/// never a misreport): on an FLV track of no configuration the filter
/// splits each packet into a list — H.264's, HEVC's and VVC's NAL units,
/// AV1's OBUs — a slot each, the next asked for before the first unit and
/// before each after a kept one, refused at `INT_MAX` over a slot's bytes;
/// and a NAL unit's emulation prevention positions into a buffer doubled
/// as they outrun it, refused past `INT_MAX` bytes (`ff_h2645_packet_split`,
/// `h2645_parse.c` 590–610, 113–125; `ff_av1_packet_split`, `av1_parse.c`
/// 67–80): a failure of memory, which libavformat returns (`mux.c`
/// 1132–1140). Under the lowered seams: an H.264 packet of `k` units
/// written at a list of `k + 1` slots, the very file libavcodec's own
/// limits write, and refused by name at `k`, untouched; a unit of 1025
/// emulation prevention bytes written where its 2048 positions' 8192 bytes
/// are allowed, refused a byte below; an AV1 unit of two OBUs written at a
/// list of three, refused at two; and an OBU that does not parse after
/// them refused as the list where its slot is asked for past it, as
/// unparsed a slot later.
///
/// PLANT: the list unjudged; the positions unjudged; the seams' limits not
/// passed; AV1's list unjudged; the failure named as the filter's drop.
#[test]
fn l183_flvs_filter_split_is_held_to_what_libavcodec_allocates() {
  let Some(corpus) = Corpus::new() else { return };
  let written = |name: &str,
                 row: Described,
                 frame: &Video,
                 bytes: &[u8],
                 options: MuxOptions|
   -> Result<Vec<u8>, FfmpegMuxRefusal> {
    let target = output(&corpus, &format!("l183-{name}.flv"));
    let mut muxer = muxer_with(&target, ContainerName::new("flv"), vec![row], options);
    let offered = VideoTrackPacket::new(TrackIndex::new(0), video_holding(frame, bytes));
    match refusing!(muxer.write_video(offered.clone())) {
      Ok(()) => {}
      Err(MuxError::Backend { refusal, packet }) => {
        untouched!(offered, packet);
        return Err(refusal);
      }
      Err(other) => panic!("{name}: {other:?}"),
    }
    muxer
      .finish()
      .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    Ok(std::fs::read(&target).expect("the file"))
  };
  let lowered = |units, positions| filters(true).with_lowered_split_bounds(units, positions);

  // H.264: the picture's units behind its SPS and PPS.
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let h264 = || {
    restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
      &[],
      None,
      None,
    )
  };
  let frame = frames[0].data().as_ref().to_vec();
  let slices: Vec<&[u8]> = nal_units_of(&frame)
    .into_iter()
    .filter(|unit| unit[0] & 0x1F != 7 && unit[0] & 0x1F != 8)
    .collect();
  assert!(!slices.is_empty(), "the premise: the picture's units");
  let listed = start_coded(&[vec![&sps[..], &pps[..]], slices.clone()].concat());
  let k = 2 + slices.len() as u64;
  let real = written("h264", h264(), &frames[0], &listed, filters(true)).expect("written");
  assert_eq!(
    written(
      "h264-at",
      h264(),
      &frames[0],
      &listed,
      lowered(k + 1, u64::MAX)
    ),
    Ok(real),
    "a list of k + 1 slots: the very file"
  );
  assert_eq!(
    written(
      "h264-below",
      h264(),
      &frames[0],
      &listed,
      lowered(k, u64::MAX)
    ),
    Err(payload(PayloadRule::SplitSize)),
    "a list of k slots"
  );

  // A unit of 1025 emulation prevention bytes: its slot's 1024 positions
  // doubled to 2048.
  let escapes: Vec<u8> = (0..1025).flat_map(|_| [0, 0, 3, 0x11]).collect();
  let sei = [&[0x06][..], &escapes, &[0x80]].concat();
  let escaped = start_coded(&[vec![&sps[..], &pps[..], &sei[..]], slices].concat());
  let real = written("escaped", h264(), &frames[0], &escaped, filters(true)).expect("written");
  assert_eq!(
    written(
      "escaped-at",
      h264(),
      &frames[0],
      &escaped,
      lowered(u64::MAX, 2048 * 4)
    ),
    Ok(real),
    "8192 bytes of positions: the very file"
  );
  assert_eq!(
    written(
      "escaped-below",
      h264(),
      &frames[0],
      &escaped,
      lowered(u64::MAX, 2048 * 4 - 1)
    ),
    Err(payload(PayloadRule::SplitSize)),
    "a byte below"
  );

  // AV1: a unit of a sequence header and a frame, its matrix stated (L143).
  let av1 = av1_mkv(&corpus);
  let (_, units) = first_track(&av1, TrackKind::Video, 1);
  let unit = video_of(&units[0]);
  let bytes = unit.data().as_ref().to_vec();
  assert_eq!(
    sized_obus_of(&bytes),
    Some(2),
    "the premise: two OBUs, each sized"
  );
  let configured = || {
    reticketed(table_of(&av1, TrackKind::Video).remove(0), |par| {
      par.color_space = ffmpeg_next::ffi::AVColorSpace::AVCOL_SPC_BT709;
    })
    .with_extradata(Some(bytes_of(&[])))
  };
  let obus = |obus| filters(true).with_lowered_obu_bound(obus);
  let real = written("av1", configured(), &unit, &bytes, filters(true)).expect("written");
  assert_eq!(
    written("av1-at", configured(), &unit, &bytes, obus(3)),
    Ok(real),
    "a list of three slots: the very file"
  );
  assert_eq!(
    written("av1-below", configured(), &unit, &bytes, obus(2)),
    Err(payload(PayloadRule::SplitSize)),
    "a list of two slots"
  );
  let unparsed = [&bytes[..], &[0x80]].concat();
  assert_eq!(
    written("unparsed-listed", configured(), &unit, &unparsed, obus(3)),
    Err(payload(PayloadRule::SplitSize)),
    "its slot asked for past the list"
  );
  assert_eq!(
    written("unparsed", configured(), &unit, &unparsed, obus(4)),
    Err(payload(PayloadRule::Obus)),
    "a slot later, refused as unparsed"
  );
}

/// The shortest LEB128 of `value`.
fn leb128_of(mut value: usize) -> Vec<u8> {
  let mut bytes = Vec::new();
  loop {
    let byte = (value & 0x7F) as u8;
    value >>= 7;
    if value == 0 {
      bytes.push(byte);
      return bytes;
    }
    bytes.push(byte | 0x80);
  }
}

/// **L184 — FLV's sequence header is held to its 24 bits at the packet
/// too** (R20, part 2b-i, item 4, ruled: a length that wraps is refused):
/// on an AV1 track of no configuration, FLV writes the configuration
/// `extract_extradata` makes of a unit — its sequence header and global
/// metadata OBUs — as a new sequence header, its size in the tag's 24 bits,
/// before it judges the packet's own tag (`flvenc.c` 1250–1263, 807–914,
/// 1346): its extended header's five bytes and the `av1C`'s four, four
/// more than the packet's tag holds beside the same OBUs. A unit of only
/// those OBUs, its tag within 4 bytes below 2^24 — the header's size
/// 2^24 — is refused by name and handed back untouched, and so are the
/// units to its tag's last byte and one past it, FLV's order; one byte
/// smaller is written whole — in the file, its sequence header's size
/// 2^24 − 1 and the `av1C` of the unit behind it, and the unit as it was.
///
/// PLANT: the packet's sequence header unjudged; its metadata uncounted;
/// its header's own bytes uncounted; judged after the tag.
#[test]
fn l184_flvs_sequence_header_is_held_to_its_24_bits_at_the_packet() {
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  let (_, units) = first_track(&av1, TrackKind::Video, 1);
  let unit = video_of(&units[0]);
  let sequence = unit.data().as_ref()[..13].to_vec();
  assert_eq!(
    (sequence[0], sequence[1]),
    (0x0A, 11),
    "the premise: the unit opens on its sequence header"
  );
  // The sequence header and an HDR content light level metadata OBU,
  // padded with zeros after its trailing bit, `bytes` in all.
  let made = |bytes: usize| -> Vec<u8> {
    let payload = bytes - sequence.len() - 1 - 4;
    let size = leb128_of(payload);
    assert_eq!(size.len(), 4, "the premise: a size of four bytes");
    let mut made = sequence.clone();
    made.push(0x2A);
    made.extend_from_slice(&size);
    made.extend_from_slice(&[0x01, 0x03, 0xE8, 0x01, 0x90, 0x80]);
    made.resize(bytes, 0);
    made
  };
  let configured = || {
    reticketed(table_of(&av1, TrackKind::Video).remove(0), |par| {
      par.color_space = ffmpeg_next::ffi::AVColorSpace::AVCOL_SPC_BT709;
    })
    .with_extradata(Some(bytes_of(&[])))
  };
  let written = |name: &str, bytes: &[u8]| -> Result<PathBuf, FfmpegMuxRefusal> {
    let target = output(&corpus, &format!("l184-{name}.flv"));
    let mut muxer = muxer_with(
      &target,
      ContainerName::new("flv"),
      vec![configured()],
      filters(true),
    );
    let offered = VideoTrackPacket::new(TrackIndex::new(0), video_holding(&unit, bytes));
    match refusing!(muxer.write_video(offered.clone())) {
      Ok(()) => {}
      Err(MuxError::Backend { refusal, packet }) => {
        untouched!(offered, packet);
        return Err(refusal);
      }
      Err(other) => panic!("{name}: {other:?}"),
    }
    muxer
      .finish()
      .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    Ok(target)
  };
  // The extended header's five bytes and the av1C's four: the header's
  // size 2^24 - 1 at most.
  let largest = (1 << 24) - 1 - 5 - 4;
  for (name, bytes) in [
    ("first", largest + 1),
    ("last", largest + 4),
    ("past", largest + 5),
  ] {
    assert_eq!(
      written(name, &made(bytes)).map(drop),
      Err(payload(PayloadRule::NewExtradata)),
      "{name}: the tag's size {}",
      5 + bytes
    );
  }
  // Read in the file — its video tags, each its 24-bit size and where its
  // data starts — as no reader of a 16 MiB configuration reads it.
  let whole = made(largest);
  let target = written("whole", &whole).expect("written whole");
  let bytes = std::fs::read(&target).expect("the file");
  let mut tags = Vec::new();
  let mut at = 13;
  while at + 11 <= bytes.len() {
    let size = u32::from_be_bytes([0, bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
    if bytes[at] & 0x1F == 9 {
      tags.push((size, at + 11));
    }
    at += 11 + size + 4;
  }
  assert_eq!(at, bytes.len(), "the tags, each whole");
  // Each video tag's packet type, its first byte's low four bits
  // (`flvenc.c` 868–875, 1394–1407): the header's sequence header, of no
  // configuration, then the unit's; the unit, coded frames.
  let kind = |data: usize| bytes[data] & 0x0F;
  let starts: Vec<_> = tags.iter().filter(|&&(_, data)| kind(data) == 0).collect();
  assert_eq!(starts.len(), 2, "two sequence headers");
  assert_eq!(starts[0].0, 5, "the header's, of no configuration");
  let &(size, data) = starts[1];
  assert_eq!(
    size,
    (1 << 24) - 1,
    "the unit's sequence header, its size whole"
  );
  assert_eq!(bytes[data + 5], 0x81, "an av1C of version 1");
  assert!(
    bytes[data + 9..data + size] == whole[..],
    "the unit's OBUs behind the record's four bytes"
  );
  let &(size, data) = tags
    .iter()
    .find(|&&(_, data)| kind(data) == 1)
    .expect("the unit's tag");
  assert_eq!(size, 5 + largest);
  assert!(
    bytes[data + 5..data + size] == whole[..],
    "the unit as it was"
  );
}

/// **L185 — FLV's 257th track of a kind is refused** (R21, Codex R20 1,
/// ruled: a length that wraps is refused): FLV numbers each kind's tracks
/// from zero in an `int`, its video and its audio apart (`flvenc.c` 1003,
/// 1044), and writes a track's number past the first in 8 bits behind each
/// of its headers and packets (`avio_w8`: 800, 848, 881, 1413, 1425); its
/// reader reads a `uint8_t` and finds the stream of the same type, codec
/// and number (`flvdec.c` 1466, 1506, 1578–1590), so that the 257th would
/// be read back as the first. A video track beside 256 AAC tracks — the
/// audio numbered 0 to 255, the video apart — is written, each track's
/// packet read back on a track of its own; a 257th AAC track is refused at
/// open by name, by its track, nothing written.
///
/// PLANT: the number unjudged.
#[test]
fn l185_flvs_257th_track_of_a_kind_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "l185-source.mkv");
  let (video_table, video) = first_track(&source, TrackKind::Video, 1);
  let (audio_table, audio) = first_track(&source, TrackKind::Audio, 1);
  let (h264, aac) = (
    stream_extradata_of(&video_table[0]),
    stream_extradata_of(&audio_table[0]),
  );
  let table = |audios: usize| -> Vec<Described> {
    use ffmpeg_next::ffi::AVCodecID as Id;
    let mut rows = vec![restated(
      &video_table[0],
      Id::AV_CODEC_ID_H264,
      &h264,
      None,
      None,
    )];
    rows.extend(
      (0..audios).map(|_| restated(&audio_table[0], Id::AV_CODEC_ID_AAC, &aac, None, None)),
    );
    rows
  };
  let target = output(&corpus, "l185-256.flv");
  let mut muxer = muxer_into(&target, ContainerName::new("flv"), table(256));
  muxer
    .write_video(video_at(&video_of(&video[0]), Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("the video track's packet");
  for track in 1..=256 {
    muxer
      .write_audio(AudioTrackPacket::new(
        TrackIndex::new(track),
        audio_of(&audio[0]),
      ))
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("audio track {track}: {error:?}"));
  }
  muxer.finish().expect("finished");
  let seen = packets(&target);
  assert_eq!(seen.len(), 257, "a stream a track");
  assert!(
    seen.iter().all(|track| track.len() == 1),
    "each track's packet read back on a track of its own: {:?}",
    seen.iter().map(Vec::len).collect::<Vec<_>>()
  );
  let target = output(&corpus, "l185-257.flv");
  let refused = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::new("flv"),
    table(257),
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::TrackLayout { track }) if track.get() == 257),
    "{:?}",
    refused.map(drop)
  );
  assert_eq!(
    std::fs::metadata(&target).expect("the file").len(),
    0,
    "nothing written"
  );
}

/// The samples the fact chunk of the Wave64 file at `path` counts: the
/// 64 bits after its GUID and its size (`w64.c` 38–40; `wavenc.c` 584–586).
fn w64_fact(path: &Path) -> u64 {
  const FACT: [u8; 16] = [
    b'f', b'a', b'c', b't', 0xF3, 0xAC, 0xD3, 0x11, 0x8C, 0xD1, 0x00, 0xC0, 0x4F, 0x8E, 0xDB, 0x8A,
  ];
  let bytes = std::fs::read(path).expect("the file");
  let at = bytes
    .windows(16)
    .position(|window| window == FACT)
    .expect("a fact chunk");
  u64::from_le_bytes(bytes[at + 24..at + 32].try_into().expect("8 bytes"))
}

/// The samples the fact chunk of the WAV file at `path` counts.
fn wav_fact(path: &Path) -> u32 {
  let bytes = std::fs::read(path).expect("the file");
  let mut at = 12;
  while at + 8 <= bytes.len() {
    let size = u32::from_le_bytes([bytes[at + 4], bytes[at + 5], bytes[at + 6], bytes[at + 7]]);
    if &bytes[at..at + 4] == b"fact" {
      return u32::from_le_bytes([bytes[at + 8], bytes[at + 9], bytes[at + 10], bytes[at + 11]]);
    }
    at += 8 + size as usize + (size as usize & 1);
  }
  panic!("no fact chunk")
}

/// **L186 — WAV counts a packet that states no duration as libavformat
/// guesses it** (R21, Codex R20 2, ruled: the library's question; a length
/// that wraps is refused; R22, the census of exactness: the last packet's,
/// judged at `finish`): libavformat gives such a packet libavcodec's count
/// of its samples, of the stream's parameters and the packet's size
/// (`guess_pkt_duration`, `mux.c` 605–633; `av_get_audio_frame_duration2`,
/// `libavcodec/utils.c` 578–833), and WAV counts the last packet's into its
/// fact chunk's 32 bits (`wavenc.c` 409–420, 448–462). AC-3 whose stream
/// states no frame size — 1536 samples whatever its bytes — and float PCM,
/// its samples its bytes over four a channel: two such packets at zero and
/// at the latest time the count holds, written, the fact chunk counting
/// 2^32 − 1; at a sample later, the second taken — its span alone within
/// the count — and the trailer refused by name at `finish`. And a duration
/// stated past the `int` WAV keeps the last one in (82, 412): of the last
/// packet, refused by name at `finish`; replaced by a later packet's,
/// written; at `INT_MAX`, written and counted.
///
/// PLANT: the guess unasked; the guess asked of no bytes; the `int`
/// unjudged; the last duration unjudged at `finish`.
#[test]
fn l186_wav_counts_a_durationless_packet_as_libavformat_guesses_it() {
  let Some(corpus) = Corpus::new() else { return };
  let rate = Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero"));
  #[rustfmt::skip]
  let ac3 = generated(&corpus, "l186-ac3.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "2", "-c:a", "ac3",
  ]);
  #[rustfmt::skip]
  let float = generated(&corpus, "l186-f32.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "2", "-c:a", "pcm_f32le",
  ]);
  let at = |packet: Audio, ticks: i64, duration: Option<i64>| {
    audio_on_zero(
      packet
        .with_pts(Some(Timestamp::new(ticks, rate)))
        .with_dts(Some(Timestamp::new(ticks, rate)))
        .with_duration(duration.map(|ticks| Timestamp::new(ticks, rate))),
    )
  };
  let count_cut = Some(FfmpegMuxRefusal::Payload {
    track: TrackIndex::new(0),
    rule: PayloadRule::FileSize,
  });
  // Each case: the source, the samples libavcodec counts of its packet.
  for (name, source, samples) in [("ac3", &ac3, None), ("f32", &float, Some(8))] {
    let (_, frames) = first_track(source, TrackKind::Audio, 2);
    let (first, second) = (audio_of(&frames[0]), audio_of(&frames[1]));
    let counted = samples.map_or(1536, |bytes_a_sample: i64| {
      second.data().as_ref().len() as i64 / bytes_a_sample
    });
    let table = || {
      vec![reticketed(
        table_of(source, TrackKind::Audio).remove(0),
        |par| {
          par.frame_size = 0;
        },
      )]
    };
    let latest = i64::from(u32::MAX) - counted;
    for (case, second_at, taken) in [("at", latest, true), ("past", latest + 1, false)] {
      let target = output(&corpus, &format!("l186-{name}-{case}.wav"));
      let mut muxer = muxer_into(&target, ContainerName::new("wav"), table());
      for (packet, ticks) in [(&first, 0), (&second, second_at)] {
        muxer
          .write_audio(at(packet.clone(), ticks, None))
          .map_err(|error| error.map_packet(drop))
          .unwrap_or_else(|error| panic!("{name} {case}: {error:?}"));
      }
      let finished = muxer.finish();
      if taken {
        finished.unwrap_or_else(|error| panic!("{name} {case}: {error:?}"));
        assert_eq!(
          wav_fact(&target),
          u32::MAX,
          "{name}: the count FFmpeg writes"
        );
      } else {
        assert_eq!(
          finished.expect_err("past the count").refusal(),
          count_cut,
          "{name} {case}"
        );
      }
    }
  }
  // A stated duration past the `int`: the last packet's, and one a later
  // packet's replaces.
  let (_, frames) = first_track(&ac3, TrackKind::Audio, 1);
  let packet = audio_of(&frames[0]);
  let past = i64::from(i32::MAX) + 1;
  for (case, durations, kept) in [
    ("int", &[i64::from(i32::MAX)][..], Some(i32::MAX as u32)),
    ("past-int", &[past][..], None),
    ("replaced", &[past, 1536][..], Some(1536 + 1536)),
  ] {
    let target = output(&corpus, &format!("l186-{case}.wav"));
    let mut muxer = muxer_into(
      &target,
      ContainerName::new("wav"),
      table_of(&ac3, TrackKind::Audio),
    );
    for (index, &duration) in durations.iter().enumerate() {
      muxer
        .write_audio(at(packet.clone(), 1536 * index as i64, Some(duration)))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{case}: {error:?}"));
    }
    let finished = muxer.finish();
    match kept {
      Some(count) => {
        finished.unwrap_or_else(|error| panic!("{case}: {error:?}"));
        assert_eq!(wav_fact(&target), count, "{case}: counted");
      }
      None => assert!(
        matches!(
          finished.expect_err("refused at finish").refusal(),
          Some(FfmpegMuxRefusal::DurationTooLong { .. })
        ),
        "{case}"
      ),
    }
  }
}

/// **L187 — FLV's decode time is held to the 31 bits it writes** (R21,
/// census R20-5: a value FFmpeg holds wider than the field it writes):
/// FLV writes a tag's decode time in 24 bits of milliseconds and 7 of its
/// extended byte, masking the top bit off (`put_timestamp`, `flvenc.c`
/// 255–258, 1356), and its reader reads all eight (`flvdec.c` 1407–1408).
/// A packet at 2^31 − 1 ms is written and read back there; one at 2^31 ms
/// is refused by name, untouched.
///
/// PLANT: the field counted as 32 bits.
#[test]
fn l187_flvs_decode_time_is_held_to_its_31_bits() {
  let Some(corpus) = Corpus::new() else { return };
  let source = picture_and_sound(
    &corpus,
    "h264-aac.mkv",
    &[
      "-c:v", "libx264", "-preset", "medium", "-bf", "2", "-g", "25", "-pix_fmt", "yuv420p",
    ],
    &["-c:a", "aac", "-ac", "2"],
  );
  let (table, frames) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let latest = (1_i64 << 31) - 1;
  let target = output(&corpus, "l187.flv");
  let mut muxer = muxer_into(&target, ContainerName::new("flv"), table);
  muxer
    .write_video(video_at(&frame, Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("the first frame");
  muxer
    .write_video(video_at(&frame, Some(latest), latest))
    .map_err(|error| error.map_packet(drop))
    .expect("the latest decode time FLV writes");
  let past = video_at(&frame, Some(latest + 1), latest + 1);
  let (refused, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refused,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: ms(latest + 1),
    }
  );
  untouched!(past, back);
  muxer.finish().expect("finished");
  let seen = packets(&target);
  assert_eq!(seen[0].len(), 2, "both packets written");
  assert_eq!(seen[0][1].dts, Some(ms(latest)), "read back at 2^31 - 1 ms");
}

/// The offset of the first `fourcc` in `bytes`, past it.
fn after_fourcc(bytes: &[u8], fourcc: &[u8; 4]) -> usize {
  bytes
    .windows(4)
    .position(|window| window == fourcc)
    .unwrap_or_else(|| panic!("no {}", String::from_utf8_lossy(fourcc)))
    + 4
}

fn be32(bytes: &[u8], at: usize) -> u32 {
  u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]])
}

/// A refusal at open by `matches`, nothing written; or the muxer opened.
fn open_law(
  corpus: &Corpus,
  name: &str,
  container: &str,
  table: Vec<Described>,
  refused: Option<&dyn Fn(&MuxOpenError) -> bool>,
) {
  match refused {
    Some(matches) => {
      let opened = opened_in(corpus, name, container, table);
      assert!(opened.as_ref().is_err_and(matches), "{name}: {opened:?}");
    }
    None => {
      opened_in(corpus, name, container, table).unwrap_or_else(|error| panic!("{name}: {error:?}"))
    }
  }
}

/// **L188 — MP4's edit list holds the track's first decode time to the 32
/// bits of its media time, judged of the whole track** (R21, census R20-5;
/// R22, the census of exactness): of version 0 — the edit's span and its
/// delay within `INT32_MAX` movie ticks — the edit list's media time is the
/// first decode time negated where it lies before zero, written in 32 bits
/// (`mov_write_edts_tag`, `movenc.c` 4135–4239), and the version is the
/// whole track's. A first frame at `-2^31` ticks of MP4's 1/16 000 — the
/// source's milliseconds doubled to 10 000 and past (`mov_init`, 8490–8492)
/// — the track ending 40 ms after zero, is taken, and refused by name at
/// `finish`, the output abandoned; the same frame, the track spanning 2^31
/// ms after it, written of version 1, its media time 2^31 in 64 bits; one 16
/// ticks later written of version 0, its media time `2^31 - 16`. And the
/// span below zero: a track of one frame ending 960 ms before zero refused
/// by name at `finish` ([`FfmpegMuxRefusal::NegativeSpan`]), one ending at
/// zero written; a frame at 1 s marked discarded, which leaves the edit's
/// end at zero, refused so.
///
/// PLANT: the edit lists unjudged at `finish`; the version taken as 0; the
/// discarded frame's end counted; the delay not added to the span.
#[test]
fn l188_mp4s_edit_list_holds_the_first_decode_time_to_its_32_bits() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (_, packets) = first_track(&source, TrackKind::Video, 1);
  let frame = video_of(&packets[0]).with_duration(Some(ms(40)));
  let tick = Timebase::new(1, NonZeroI32::new(16_000).expect("non-zero"));
  let earliest = -(1_i64 << 27);
  // The frames `at` (ms) written, finished; the file, or the fault.
  let finished = |name: &str, frames: &[(i64, bool)]| {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(
      &target,
      ContainerName::MP4,
      table_of(&source, TrackKind::Video),
    );
    for &(at, discard) in frames {
      let mut offered = frame.clone().with_pts(Some(ms(at))).with_dts(Some(ms(at)));
      if discard {
        let flags = offered.flags() | PacketFlags::DISCARD;
        offered = offered.with_flags(flags);
      }
      muxer
        .write_video(VideoTrackPacket::new(TrackIndex::new(0), offered))
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{name}: a frame at {at}, {error:?}"));
    }
    muxer.finish().map(|()| target)
  };
  let refusal = |result: Result<PathBuf, mediaencode_ffmpeg::MuxFault>| {
    result.expect_err("refused at finish").refusal()
  };
  // The first decode time at -2^31 ticks, the track ending 40 ms after
  // zero — each frame within the 32 bits of `stts` after the one before.
  let ending = |first: i64| [(first, false), (-(1 << 26), false), (0, false)];
  assert_eq!(
    refusal(finished("l188-past.mp4", &ending(earliest))),
    Some(FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: Timestamp::new(-(1_i64 << 31), tick),
    }),
    "the media time of version 0"
  );
  // The same first frame, 17 more each 2^27 - 1 ms on — each within the
  // 32 bits of `stts` — the edit 2^31 + 2^27 + 23 ms long: version 1.
  let spanned: Vec<(i64, bool)> = (0..18)
    .map(|k| (earliest + k * ((1 << 27) - 1), false))
    .collect();
  let target = finished("l188-spanned.mp4", &spanned).expect("of version 1");
  let bytes = std::fs::read(&target).expect("the file");
  let elst = after_fourcc(&bytes, b"elst");
  assert_eq!(bytes[elst], 1, "version 1");
  assert_eq!(be32(&bytes, elst + 4), 1, "one entry");
  assert_eq!(
    (u64::from(be32(&bytes, elst + 16)) << 32) | u64::from(be32(&bytes, elst + 20)),
    1_u64 << 31,
    "the media time in 64 bits"
  );
  // 16 ticks later: version 0, the media time within its 32 bits.
  let target = finished("l188.mp4", &ending(earliest + 1)).expect("of version 0");
  let bytes = std::fs::read(&target).expect("the file");
  let elst = after_fourcc(&bytes, b"elst");
  assert_eq!(bytes[elst], 0, "version 0");
  assert_eq!(be32(&bytes, elst + 4), 1, "one entry");
  assert_eq!(
    be32(&bytes, elst + 12),
    (1_u32 << 31) - 16,
    "the media time, the first decode time negated"
  );
  // The span below zero.
  let negative = Some(FfmpegMuxRefusal::NegativeSpan {
    track: TrackIndex::new(0),
  });
  assert_eq!(
    refusal(finished("l188-before-zero.mp4", &[(-1000, false)])),
    negative,
    "a track ending before zero"
  );
  finished("l188-at-zero.mp4", &[(-40, false)]).expect("a track ending at zero");
  assert_eq!(
    refusal(finished("l188-discarded.mp4", &[(1000, true)])),
    negative,
    "a track of a discarded frame"
  );
}

/// **L189 — IVF's frames are held to the 32 bits its header counts them
/// in** (R21, census R20-5: a length that wraps is refused): IVF raises an
/// `unsigned` at each packet it writes (`ivf_write_packet`, `ivfenc.c` 84)
/// and writes it at its trailer (100), its reader taking it as the
/// stream's frames and length (`ivfdec.c` 57–65). Under the seam's bound
/// of three frames, three VP8 packets are written, the header counting
/// three; the fourth is refused by name, untouched.
///
/// PLANT: the frames uncounted.
#[test]
fn l189_ivfs_frames_are_held_to_its_32_bits() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let vp8 = generated(&corpus, "l189-vp8.webm", &[
    "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25:duration=0.2",
    "-c:v", "libvpx",
  ]);
  let (table, frames) = first_track(&vp8, TrackKind::Video, 4);
  let target = output(&corpus, "l189.ivf");
  let mut muxer = muxer_with(
    &target,
    ContainerName::new("ivf"),
    table,
    MuxOptions::new().with_lowered_ivf_frame_bound(3),
  );
  for (index, frame) in frames.iter().enumerate() {
    let offered = VideoTrackPacket::new(TrackIndex::new(0), video_of(frame));
    if index < 3 {
      muxer
        .write_video(offered)
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("frame {index}: {error:?}"));
    } else {
      let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
      assert_eq!(refusal, payload(PayloadRule::FrameCount));
      untouched!(offered, back);
    }
  }
  muxer.finish().expect("finished");
  let bytes = std::fs::read(&target).expect("the file");
  assert_eq!(
    u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]]),
    3,
    "the header's frames"
  );
}

/// An audio row of `source`, its parameters edited by `edit`, its block
/// alignment left to libavformat's start.
fn audio_edited(
  source: &Path,
  edit: impl FnOnce(&mut ffmpeg_next::ffi::AVCodecParameters),
) -> Described {
  reticketed(table_of(source, TrackKind::Audio).remove(0), |par| {
    par.block_align = 0;
    edit(par);
  })
}

/// `par`'s channel layout, of no order, `channels` of them.
fn channels_of(par: &mut ffmpeg_next::ffi::AVCodecParameters, channels: i32) {
  // SAFETY: `par`'s layout is its own; uninitializing it frees a custom
  // map, and an unspecified layout holds none.
  unsafe {
    ffmpeg_next::ffi::av_channel_layout_uninit(&mut par.ch_layout);
  }
  par.ch_layout.order = ffmpeg_next::ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC;
  par.ch_layout.nb_channels = channels;
}

/// **L190 — the RIFF format's fields are held to the bits FFmpeg writes
/// them in** (R21, census R20-5; `ff_put_wav_header`, `riffenc.c` 54–233):
/// WAV's and Wave64's — the block alignment, AAC's 768 a channel among
/// them, the bits a sample and IMA ADPCM's samples a block in 16 bits; the
/// bytes a second in 32, PCM's its rate times its block alignment in an
/// `int`, another's an `int64_t` narrowed. Each past its field refused at
/// open by name, nothing written; each at it opened.
///
/// PLANT: each field unjudged.
#[test]
fn l190_the_riff_formats_fields_are_held_to_their_bits() {
  let Some(corpus) = Corpus::new() else { return };
  let aac_source = audio_file(&corpus, "l190-aac.mkv", "aac");
  let s16 = audio_file(&corpus, "l190-s16.mkv", "pcm_s16le");
  let ac3 = audio_file(&corpus, "l190-ac3.mkv", "ac3");
  let ima = audio_file(&corpus, "l190-ima.wav", "adpcm_ima_wav");
  let invalid: &dyn Fn(&MuxOpenError) -> bool =
    &|error| matches!(error, MuxOpenError::ConfigurationInvalid { .. });
  // AAC, its block alignment 768 a channel.
  let aac = |channels: i32| audio_edited(&aac_source, |par| channels_of(par, channels));
  let cases: Vec<(&str, &str, Described, bool)> = vec![
    ("aac-block", "wav", aac(86), true),
    ("aac-block-max", "wav", aac(85), false),
    ("aac-block", "w64", aac(86), true),
    ("aac-block-max", "w64", aac(85), false),
    (
      "block",
      "wav",
      audio_edited(&s16, |par| par.block_align = 65_536),
      true,
    ),
    (
      "block-max",
      "wav",
      audio_edited(&s16, |par| {
        par.block_align = 65_535;
        par.sample_rate = 8000;
      }),
      false,
    ),
    (
      "rate",
      "wav",
      audio_edited(&s16, |par| par.sample_rate = 536_870_912),
      true,
    ),
    (
      "rate-max",
      "wav",
      audio_edited(&s16, |par| par.sample_rate = 536_870_911),
      false,
    ),
    (
      "bits",
      "wav",
      audio_edited(&ac3, |par| par.bits_per_coded_sample = 65_536),
      true,
    ),
    (
      "bits-max",
      "wav",
      audio_edited(&ac3, |par| par.bits_per_coded_sample = 65_535),
      false,
    ),
    (
      "bytes",
      "wav",
      audio_edited(&ac3, |par| par.bit_rate = 8 << 32),
      true,
    ),
    (
      "bytes-max",
      "wav",
      audio_edited(&ac3, |par| par.bit_rate = (8 << 32) - 8),
      false,
    ),
    (
      "samples",
      "wav",
      reticketed(table_of(&ima, TrackKind::Audio).remove(0), |par| {
        channels_of(par, 1);
        par.block_align = 32_772;
      }),
      true,
    ),
    (
      "samples-max",
      "wav",
      reticketed(table_of(&ima, TrackKind::Audio).remove(0), |par| {
        channels_of(par, 1);
        par.block_align = 32_771;
      }),
      false,
    ),
  ];
  for (case, container, row, refused) in cases {
    let name = format!("l190-{case}.{container}");
    open_law(
      &corpus,
      &name,
      container,
      vec![row],
      refused.then_some(invalid),
    );
  }
}

/// **L191 — the MOV family holds a track header's display width to its
/// field** (R21, census R20-5; `movenc.c` 4066–4085): outside MOV and AVIF,
/// the width by the aspect ratio in 16.16, past 32 bits replaced by the
/// width alone — refused at open by name ([`MuxOpenError::Dimensions`]),
/// nothing written; at it opened, and written as counted. The bit rates
/// its sample entries write are the trailer's (R22, L198).
///
/// PLANT: the field unjudged.
#[test]
fn l191_the_mov_family_holds_its_entries_fields() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let video = || table_of(&source, TrackKind::Video).remove(0);
  let dimensions: &dyn Fn(&MuxOpenError) -> bool =
    &|error| matches!(error, MuxOpenError::Dimensions { .. });
  let aspect = |num: i32| {
    reticketed(video(), |par| {
      par.width = 4096;
      par.height = 64;
      par.sample_aspect_ratio = ffmpeg_next::ffi::AVRational { num, den: 4096 };
    })
  };
  open_law(
    &corpus,
    "l191-aspect.mp4",
    "mp4",
    vec![aspect(65_536)],
    Some(dimensions),
  );
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let target = output(&corpus, "l191-aspect-max.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, vec![aspect(65_535)]);
  muxer
    .write_video(video_at(&video_of(&frames[0]), Some(0), 0))
    .map_err(|error| error.map_packet(drop))
    .expect("a frame");
  muxer.finish().expect("finished");
  let bytes = std::fs::read(&target).expect("the file");
  let tkhd = after_fourcc(&bytes, b"tkhd");
  // Version 0: the width after the flags, times, id, duration, reserved,
  // layer, group, volume and matrix (`mov_write_tkhd_tag`, 4029–4085).
  assert_eq!(
    be32(&bytes, tkhd + 76),
    65_535 << 16,
    "the display width as counted"
  );
}

/// **L192 — Matroska's JPEG 2000 is held to the `int` its bitmap header
/// counts the picture in** (R21, census R20-5): Matroska writes JPEG 2000
/// in VFW mode (`matroskaenc.c` 2025–2030, 1258–1270), its bitmap header
/// counting the picture's bytes — width by height by 24 bits, and 7, over 8
/// — in an `int` (`ff_put_bmp_header`, `riffenc.c` 265), past it a signed
/// overflow: refused at open by name, nothing written; at it opened.
///
/// PLANT: the product unjudged in Matroska.
#[test]
fn l192_matroskas_jpeg_2000_is_held_to_its_bitmap_headers_int() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let j2k = generated(&corpus, "l192-j2k.mkv", &[
    "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25:duration=0.08",
    "-c:v", "jpeg2000",
  ]);
  let sized = |height: i32| {
    reticketed(table_of(&j2k, TrackKind::Video).remove(0), |par| {
      par.width = 16_384;
      par.height = height;
      par.bits_per_coded_sample = 0;
    })
  };
  let dimensions: &dyn Fn(&MuxOpenError) -> bool =
    &|error| matches!(error, MuxOpenError::Dimensions { .. });
  open_law(
    &corpus,
    "l192.mkv",
    "matroska",
    vec![sized(5462)],
    Some(dimensions),
  );
  open_law(&corpus, "l192-max.mkv", "matroska", vec![sized(5461)], None);
}

/// An HEVC SPS of luma and chroma bit depths `luma` and `chroma` less 8.
fn hevc_sps_deep(luma: u32, chroma: u32) -> Vec<u8> {
  let syntax = hevc_general_ptl(Syntax::default().u(0, 4).u(0, 3).u(1, 1))
    .ue(0)
    .ue(1)
    .ue(64)
    .ue(64)
    .u(0, 1)
    .ue(luma)
    .ue(chroma)
    .ue(4)
    .u(1, 1)
    .ue(4)
    .ue(0)
    .ue(0)
    .ue(0)
    .ue(1)
    .ue(0)
    .ue(1)
    .ue(0)
    .ue(0)
    .u(0, 4)
    .ue(0)
    .u(0, 1);
  escaped(&hevc_header(33, 0), &syntax.u(0, 4).rbsp())
}

/// A VVC SPS of a picture of `width` by `height`, of a bit depth `depth`
/// less 8, stating its profile, tier and level where `ptl`.
fn vvc_sps_of(width: u32, height: u32, depth: u32, ptl: bool) -> Vec<u8> {
  let mut syntax = Syntax::default()
    .u(0, 4)
    .u(0, 4)
    .u(0, 3)
    .u(1, 2)
    .u(2, 2)
    .u(u64::from(ptl), 1);
  if ptl {
    syntax = syntax
      .u(1, 7)
      .u(0, 1)
      .u(83, 8)
      .u(1, 1)
      .u(0, 1)
      .u(0, 1)
      .aligned()
      .aligned()
      .u(0, 8);
  }
  let syntax = syntax
    .u(0, 1)
    .u(0, 1)
    .ue(width)
    .ue(height)
    .u(0, 1)
    .u(0, 1)
    .ue(depth)
    .u(0, 8);
  escaped(&[0x00, (15 << 3) | 1], &syntax.rbsp())
}

/// **L193 — the configuration records' bit depths and VVC's picture are
/// held to their fields** (R21, census R20-5): `hvcC` writes the luma and
/// chroma bit depths less 8 of the last SPS in 3 bits (`hevc.c` 698–699,
/// 1137–1148) and `vvcC` its SPS's (`vvc.c` 413, 711), which H.265 and
/// H.266 allow to 8 — sixteen bits — read back as 0; `vvcC` writes the
/// SPSs' largest picture in 16 bits (364–368, 767–771), which H.266's level
/// 15.5 allows past 65 535: each refused in MP4 and FLV, at open and as new
/// extradata, by name; each at its bound taken.
///
/// PLANT: each field unjudged.
#[test]
fn l193_the_records_bit_depths_and_vvcs_picture_are_held() {
  let hevc = |luma: u32, chroma: u32| {
    start_coded(&[
      &hevc_vps(0, None),
      &hevc_sps_deep(luma, chroma),
      &hevc_pps(),
    ])
  };
  hvcc_law(
    "l193-hevc",
    &mp4_and_flv(),
    None,
    (&hevc_base(), true),
    &[
      ("luma 16", hevc(8, 0), true),
      ("chroma 16", hevc(0, 8), true),
      ("15", hevc(7, 7), false),
    ],
  );
  let vvc = |width: u32, height: u32, depth: u32| {
    start_coded(&[&vvc_sps_of(width, height, depth, true), &vvc_unit(16)])
  };
  vvcc_law(
    "l193-vvc",
    &mp4_and_flv(),
    (&vvc_sets(0, 1, 1), true),
    &[
      ("depth 16", vvc(64, 64, 8), true),
      ("depth 15", vvc(64, 64, 7), false),
      ("wide", vvc(65_536, 64, 2), true),
      ("tall", vvc(64, 65_536, 2), true),
      ("widest", vvc(65_535, 65_535, 2), false),
      (
        "wide, no profile",
        start_coded(&[&vvc_sps_of(65_536, 64, 8, false), &vvc_unit(16)]),
        false,
      ),
    ],
  );
}

/// **L194 — the MOV family refuses an encryption initialization of key ids
/// of no bytes** (R22, the coordinator's ruling on A1: a bad declaration,
/// refused by name): a key id count above zero of a key id size of zero
/// leaves libavutil's key id array null, and its parse copies each key id
/// through it (`av_encryption_init_info_alloc`,
/// `av_encryption_init_info_get_side_data`, `libavutil/encryption_info.c`
/// 178–214, 231–290), wherever movenc writes a stream's `pssh` boxes
/// (`movenc.c` 5175–5210), AVIF's measure of its `moov` among them. An
/// H.264 track's in MP4, MOV and iPod, the second of two initializations,
/// an AV1 track's in AVIF, an MP4 cover's: each refused at open by name,
/// nothing written. Matroska, which parses the kind nowhere, takes the
/// H.264 table and finishes it; MP4 takes and finishes an initialization
/// whose sizes run past its bytes, where the parse stops before it
/// (246–260), and writes one of no key ids, of a key id size of zero, as
/// its `pssh` box.
///
/// PLANT: the refusal skipped, MP4's table opened; the family's condition
/// dropped, Matroska's refused; the parse's stop dropped, the short
/// initialization refused.
#[test]
fn l194_the_mov_family_refuses_key_ids_of_no_bytes() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let refused: &dyn Fn(&MuxOpenError) -> bool =
    &|error| matches!(error, MuxOpenError::KeyIdWithoutBytes { track } if track.get() == 0);
  let carrying = |init: &[u8], table: Vec<Described>| -> Vec<Described> {
    table
      .into_iter()
      .enumerate()
      .map(|(index, row)| {
        if index == 0 {
          with_coded(row, T::AV_PKT_DATA_ENCRYPTION_INIT_INFO, init)
        } else {
          row
        }
      })
      .collect()
  };
  let pssh_of = |path: &Path| -> Vec<u64> {
    let bytes = std::fs::read(path).expect("the file");
    match box_in(&bytes, (0, bytes.len()), b"moov") {
      Some((body, end, _)) => boxes_of(&bytes, body, end)
        .into_iter()
        .filter(|(kind, _, _)| kind == b"pssh")
        .map(|(_, _, size)| size)
        .collect(),
      None => Vec::new(),
    }
  };
  // One key id of no bytes, and 8 of data.
  let empty = encryption_init_info(&[(16, 1, 0, 8)]);
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  for container in ["mp4", "mov", "ipod"] {
    open_law(
      &corpus,
      &format!("l194.{container}"),
      container,
      carrying(&empty, whole_table(&h264)),
      Some(refused),
    );
  }
  // The second of two: one key id of 16 bytes, then two of none.
  let second = encryption_init_info(&[(16, 1, 16, 0), (16, 2, 0, 0)]);
  open_law(
    &corpus,
    "l194-second.mp4",
    "mp4",
    carrying(&second, whole_table(&h264)),
    Some(refused),
  );
  let av1 = av1_mkv(&corpus);
  open_law(
    &corpus,
    "l194.avif",
    "avif",
    carrying(&empty, whole_table(&av1)),
    Some(refused),
  );
  let same = |_: usize, row: Described| row;
  let (table, _) = copied_source(&corpus.cover_art_mp3(), &[], &same);
  let cover: Vec<Described> = table
    .into_iter()
    .filter(|row| row.file().is_some())
    .collect();
  assert_eq!(cover.len(), 1, "the MP3's cover");
  open_law(
    &corpus,
    "l194-cover.mp4",
    "mp4",
    carrying(&empty, cover),
    Some(refused),
  );
  // Matroska parses the kind nowhere: taken, and finished.
  let target = output(&corpus, "l194.mkv");
  remuxed_to_the_end(
    &h264,
    &target,
    "matroska",
    carrying(&empty, whole_table(&h264)),
    &[],
  );
  // The parse stops before an initialization whose 100 bytes of data run
  // past the 10 left: taken, finished, no box.
  let mut short = encryption_init_info(&[(0, 1, 0, 100)]);
  short.truncate(4 + 16 + 10);
  let target = output(&corpus, "l194-short.mp4");
  remuxed_to_the_end(
    &h264,
    &target,
    "mp4",
    carrying(&short, whole_table(&h264)),
    &[],
  );
  assert_eq!(pssh_of(&target), Vec::<u64>::new(), "the short one's");
  // No key ids, of a key id size of zero: written, 20 bytes, its system
  // id's 16 and its data's 8.
  let none = encryption_init_info(&[(16, 0, 0, 8)]);
  let target = output(&corpus, "l194-none.mp4");
  remuxed_to_the_end(
    &h264,
    &target,
    "mp4",
    carrying(&none, whole_table(&h264)),
    &[],
  );
  assert_eq!(pssh_of(&target), [44], "the one of no key ids");
}

/// **L195 — a trailer the muxer refuses ends the output closed** (R22,
/// Codex R21 1: no road flushes or writes the sink after a failure): MP4's
/// trailer refused by name before it runs — its `moov` past the bound,
/// lowered after the packets by the laws' seam
/// ([`FfmpegMuxRefusal::MovieBox`]) — abandons the output: no byte and no
/// flush reach the sink after the refusal, and the sink is dropped once.
///
/// PLANT: the refused trailer dropping the output open.
#[test]
fn l195_a_trailer_the_muxer_refuses_ends_the_output_closed() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (table, frames) = first_track(&source, TrackKind::Video, 4);
  let tally = Arc::new(Tally::default());
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    Tallied {
      file: File::create(output(&corpus, "l195.mp4")).expect("create"),
      tally: Arc::clone(&tally),
    },
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for frame in &frames {
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(frame)))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.lower_movie_bound(1);
  let (written, flushes) = (
    tally.written.lock().expect("the tally").len(),
    tally.flushes.load(Ordering::Relaxed),
  );
  let fault = muxer.finish().expect_err("the trailer refused");
  assert!(
    matches!(fault.refusal(), Some(FfmpegMuxRefusal::MovieBox)),
    "{fault:?}"
  );
  assert_eq!(
    (
      tally.written.lock().expect("the tally").len(),
      tally.flushes.load(Ordering::Relaxed),
    ),
    (written, flushes),
    "no byte and no flush after the refusal"
  );
  assert_eq!(tally.drops.load(Ordering::Relaxed), 1, "dropped once");
}

const L196_CHILD: &str = "MEDIAENCODE_FFMPEG_L196_CHILD";

/// **L196 — an open that fails after the header ends the output closed**
/// (R22, Codex R21 1): MP4's cover, its one packet built after the header
/// is written, of 200 000 bytes — in a process of its own, libavutil's
/// allocations held below them (`av_max_alloc`, `mem.c` 74–78), so that the
/// packet's build fails — refuses the open, the muxer's fault at the
/// cover: the output abandoned, no flush asked of the sink, which is
/// dropped once.
///
/// PLANT: the cover's failure dropping the output open.
#[test]
fn l196_an_open_that_fails_after_the_header_ends_the_output_closed() {
  if std::env::var_os(L196_CHILD).is_some() {
    return;
  }
  let status = std::process::Command::new(std::env::current_exe().expect("the lane"))
    .args([
      "--exact",
      "l196_in_a_process_of_its_own",
      "--test-threads=1",
      "--nocapture",
    ])
    .env(L196_CHILD, "1")
    .status()
    .expect("the process of its own");
  assert!(status.success(), "the output abandoned closed: {status}");
}

/// L196's body, in a process of its own (its caller sets [`L196_CHILD`]);
/// elsewhere nothing.
#[test]
fn l196_in_a_process_of_its_own() {
  if std::env::var_os(L196_CHILD).is_none() {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let same = |_: usize, row: Described| row;
  let (table, _) = copied_source(&corpus.cover_art_mp3(), &[], &same);
  let cover = table
    .into_iter()
    .find(|row| row.file().is_some())
    .expect("the MP3's cover");
  let large = TrackDescription::attachment(
    millis(),
    AttachmentTrackParams::new(cover.codec()),
    AttachedFile::new(AttachmentPacket::new(
      FfmpegBytes::try_copy_from_slice(&[0x5A; 200_000]).expect("a payload"),
      AttachmentPacketExtra::new(0),
    )),
    cover.side_data().clone(),
  );
  let tally = Arc::new(Tally::default());
  let sink = Tallied {
    file: File::create(output(&corpus, "l196.mp4")).expect("create"),
    tally: Arc::clone(&tally),
  };
  // SAFETY: a store of the process's cap, which libavutil reads
  // atomically at every allocation; this process runs this law alone.
  unsafe { ffmpeg_next::ffi::av_max_alloc(100_000) };
  let opened = FfmpegOwnedMuxer::open(
    sink,
    ContainerName::MP4,
    vec![large],
    &[],
    PacketLimits::default(),
  )
  .map(drop);
  // SAFETY: as above: the cap back at libavutil's own, `INT_MAX`.
  unsafe { ffmpeg_next::ffi::av_max_alloc(i32::MAX as usize) };
  assert!(
    matches!(&opened, Err(MuxOpenError::Fault(fault))
      if matches!(fault.stage(), MuxStage::Cover { track } if track.get() == 0)),
    "the cover's build failed: {opened:?}"
  );
  assert_eq!(
    tally.flushes.load(Ordering::Relaxed),
    0,
    "no flush asked of the sink"
  );
  assert_eq!(tally.drops.load(Ordering::Relaxed), 1, "dropped once");
}

/// The bytes and the duration of each `trak` FFmpeg wrote into `path`, in
/// order: the sum of its `stsz`'s sample sizes — of one size times their
/// count where the box states one — and of its `stts`'s deltas, its
/// `track_duration` (`mov_write_stsz_tag`, `mov_write_stts_tag`,
/// `movenc.c` 221–255, 3241–3288).
fn written_counts(path: &Path) -> Vec<(u128, i128)> {
  let bytes = std::fs::read(path).expect("the file");
  let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
  let (body, end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("a moov");
  boxes_of(&bytes, body, end)
    .into_iter()
    .filter(|(kind, _, _)| kind == b"trak")
    .map(|(_, body, size)| {
      let end = body - 8 + size as usize;
      let (mdia, mdia_end, _) = box_in(&bytes, (body, end), b"mdia").expect("mdia");
      let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
      let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
      // Each body after its version and flags.
      let (stsz, _, _) = box_in(&bytes, (stbl, stbl_end), b"stsz").expect("stsz");
      let (size, count) = (word(stsz + 4), word(stsz + 8));
      let samples: u128 = if size != 0 {
        u128::from(size) * u128::from(count)
      } else {
        (0..count as usize)
          .map(|at| u128::from(word(stsz + 12 + 4 * at)))
          .sum()
      };
      let (stts, _, _) = box_in(&bytes, (stbl, stbl_end), b"stts").expect("stts");
      let duration: i128 = (0..word(stts + 4) as usize)
        .map(|at| i128::from(word(stts + 8 + 8 * at)) * i128::from(word(stts + 12 + 8 * at)))
        .sum();
      (samples, duration)
    })
    .collect()
}

/// A muxer of `container` over `table` and `chapters` at `target`, `write`
/// run on it, then what its trailer would count each track's bit rates of
/// ([`FfmpegOwnedMuxer::bit_rate_counts`]) read just before it finishes,
/// and read back from the file: they agree, trak by trak.
fn counted_as_written(
  target: &Path,
  container: &str,
  table: Vec<Described>,
  chapters: &[Chapter<Ffmpeg>],
  write: impl FnOnce(&mut FfmpegOwnedMuxer<File>),
) {
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(container),
    table,
    chapters,
    PacketLimits::default(),
  )
  .unwrap_or_else(|error| panic!("{}: open, {error:?}", target.display()));
  write(&mut muxer);
  let counted: Vec<(u128, i128)> = muxer.bit_rate_counts().into_iter().flatten().collect();
  muxer
    .finish()
    .unwrap_or_else(|error| panic!("{}: finished, {error:?}", target.display()));
  assert_eq!(
    counted,
    written_counts(target),
    "{}: each track's samples, as counted and as written",
    target.display()
  );
}

/// `result`, a write's, taken: a panic naming `what` and the error else.
fn wrote<P>(
  result: Result<(), MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, P>>,
  what: &str,
) {
  result
    .map_err(|error| error.map_packet(drop))
    .unwrap_or_else(|error| panic!("{what}: {error:?}"));
}

/// HEVC in MPEG-TS, Annex B, its parameter sets in its first packet and
/// its configuration of them: five frames of x265's.
#[rustfmt::skip]
fn hevc_annexb(corpus: &Corpus) -> PathBuf {
  generated(corpus, "annexb-hevc.ts", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=25:duration=0.2",
    "-c:v", "libx265", "-x265-params", "log-level=error",
  ])
}

/// **L197 — the MOV family's samples are counted as it writes them** (R22,
/// the coordinator's ruling on W21: the written sizes mirrored exactly,
/// each mirror read back against the file): the bytes and the duration its
/// trailer counts each track's average bit rate of — its samples' bytes,
/// and `track_duration` (`compute_avg_bitrate`, `movenc.c` 703–712) — are
/// the sums of the `stsz` and the `stts` it writes, on every road a sample
/// takes: H.264 of an `avcC`, as it is; H.264 of an Annex B configuration,
/// its units behind 4-byte lengths, of no duration stated, each libavformat's
/// guess at the frame rate; HEVC of an Annex B configuration under `hev1`,
/// rewritten, and under `hvc1`, its parameter sets dropped; AV1, its
/// temporal delimiters dropped; AAC in ADTS, the header its filter strips;
/// E-AC-3 joined from one-block frames; `mov_text` cues and the empty
/// samples at their ends, one between two and one at the trailer; TTML
/// joined at the trailer into one document; the chapter track, a title's
/// bytes and 14 a chapter; and PCM, of a constant size.
///
/// PLANT: H.264's units counted as they are handed; HEVC's parameter sets
/// counted under `hvc1`; AV1's temporal delimiters counted; AAC's header
/// counted; a durationless frame's guess dropped; the `mov_text` trailer's
/// sample uncounted; the TTML document's frame miscounted; the chapter
/// track's `encd` uncounted.
#[test]
fn l197_the_mov_familys_samples_are_counted_as_it_writes_them() {
  let Some(corpus) = Corpus::new() else { return };
  let video = |packet: Video| VideoTrackPacket::new(TrackIndex::new(0), packet);

  // H.264 of an `avcC`: as it is.
  let source = corpus.multi_track_mkv();
  let (table, frames) = first_track(&source, TrackKind::Video, 5);
  counted_as_written(
    &output(&corpus, "l197-avcc.mp4"),
    "mp4",
    table,
    &[],
    |muxer| {
      for frame in &frames {
        wrote(muxer.write_video(video(video_of(frame))), "an avcC frame");
      }
    },
  );

  // H.264 of an Annex B configuration, its frames of no duration.
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let annexb = [&[0, 0, 0, 1][..], &sps, &[0, 0, 0, 1], &pps].concat();
  let row = reticketed(row, |par| {
    // SAFETY: `par` is live; its extradata replaced by a padded copy of
    // libavutil's allocation, the old one freed.
    unsafe {
      ffmpeg_next::ffi::av_freep((&raw mut par.extradata).cast());
      let data = ffmpeg_next::ffi::av_mallocz(annexb.len() + 64).cast::<u8>();
      assert!(!data.is_null(), "av_mallocz");
      core::ptr::copy_nonoverlapping(annexb.as_ptr(), data, annexb.len());
      par.extradata = data;
      par.extradata_size = annexb.len() as i32;
    }
  });
  counted_as_written(
    &output(&corpus, "l197-annexb.mp4"),
    "mp4",
    vec![row],
    &[],
    |muxer| {
      for frame in &frames {
        // Each unit behind a 3-byte start code, which MP4 writes behind a
        // 4-byte length.
        let bytes = frame.data().as_ref();
        let mut three = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
          if bytes[at..].starts_with(&[0, 0, 0, 1]) {
            three.extend_from_slice(&[0, 0, 1]);
            at += 4;
          } else {
            three.push(bytes[at]);
            at += 1;
          }
        }
        wrote(
          muxer.write_video(video(video_holding(frame, &three).with_duration(None))),
          "an Annex B frame",
        );
      }
    },
  );

  // HEVC of an Annex B configuration, under `hev1` and under `hvc1`.
  let hevc = hevc_annexb(&corpus);
  for (tag, name) in [(None, "hev1"), (Some(*b"hvc1"), "hvc1")] {
    let (mut table, packets) = whole_track(&hevc, TrackKind::Video);
    if let Some(tag) = tag {
      let row = table.remove(0);
      table.push(reticketed(row, |par| {
        par.codec_tag = u32::from_le_bytes(tag)
      }));
    }
    counted_as_written(
      &output(&corpus, &format!("l197-{name}.mp4")),
      "mp4",
      table,
      &[],
      |muxer| {
        for packet in &packets {
          wrote(muxer.write_video(video(video_of(packet))), name);
        }
      },
    );
  }

  // AV1, each temporal unit opening with its temporal delimiter.
  let av1 = av1_mkv(&corpus);
  let (table, packets) = first_track(&av1, TrackKind::Video, 4);
  counted_as_written(
    &output(&corpus, "l197-av1.mp4"),
    "mp4",
    table,
    &[],
    |muxer| {
      for packet in &packets {
        let frame = video_holding(&video_of(packet), &AV1_TEMPORAL_UNIT);
        wrote(muxer.write_video(video(frame)), "a temporal unit");
      }
    },
  );

  // AAC in ADTS.
  let adts = audio_file(&corpus, "l197.aac", "aac");
  let (table, packets) = whole_track(&adts, TrackKind::Audio);
  counted_as_written(
    &output(&corpus, "l197-adts.mp4"),
    "mp4",
    table,
    &[],
    |muxer| {
      for packet in &packets {
        wrote(
          muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
          "an ADTS frame",
        );
      }
    },
  );

  // E-AC-3: six one-block frames joined, then a frame of six alone.
  let (source, six, one) = eac3_frames(&corpus);
  counted_as_written(
    &output(&corpus, "l197-eac3.mp4"),
    "mp4",
    table_of(&source, TrackKind::Audio),
    &[],
    |muxer| {
      for block in 0..6 {
        wrote(
          muxer.write_audio(audio_ticks(&one, 256 * block, 256)),
          "a block",
        );
      }
      wrote(muxer.write_audio(audio_ticks(&six, 1536, 1536)), "a frame");
    },
  );

  // `mov_text`: two cues 500 ms apart.
  let cues_source = mov_text_ms_mp4(&corpus);
  let (table, cues) = first_track(&cues_source, TrackKind::Subtitle, 1);
  let cue = subtitle_of(&cues[0]);
  counted_as_written(
    &output(&corpus, "l197-movtext.mp4"),
    "mp4",
    table,
    &[],
    |muxer| {
      for at in [0, 1500] {
        wrote(
          muxer.write_subtitle(cue_on(0, &cue, millis(), (at, 1000))),
          "a cue",
        );
      }
    },
  );

  // TTML from libavcodec's TTML encoder, joined at the trailer: of the old
  // configuration, its signature alone, and of its two strings; a
  // paragraph past 99 hours among them.
  let ttml = ttml_mp4(&corpus);
  for (name, extradata) in [
    ("old", &b"lavc-ttmlenc"[..]),
    (
      "strings",
      &b"lavc-ttmlenc  xmlns=\"t\"\n\0  <head/>\n\0"[..],
    ),
  ] {
    let (table, paragraphs) = first_track(&ttml, TrackKind::Subtitle, 1);
    // Counted in milliseconds, so that the joined document's span — within
    // `INT_MAX` ticks — reaches past 99 hours.
    let row = &table[0];
    let mut row =
      TrackDescription::new(millis(), row.params().duplicate(), row.side_data().clone())
        .expect("a description");
    row.set_extradata(Some(bytes_of(extradata)));
    let table = vec![row];
    let base = millis();
    let paragraph = subtitle_of(&paragraphs[0]);
    counted_as_written(
      &output(&corpus, &format!("l197-ttml-{name}.mp4")),
      "mp4",
      table,
      &[],
      |muxer| {
        for (at, duration, text) in [
          (0, 1000, &b"hello"[..]),
          (1000, 1000, b"world"),
          (360_000_250, 500, b"late"),
        ] {
          let at = Timestamp::new(at, millis())
            .checked_rescale_with(base, Rounding::Nearest)
            .expect("a time")
            .pts();
          let duration = Timestamp::new(duration, millis())
            .checked_rescale_with(base, Rounding::Nearest)
            .expect("a duration")
            .pts();
          wrote(
            muxer.write_subtitle(subtitle_ticks(
              &subtitle_holding(&paragraph, text),
              base,
              at,
              duration,
            )),
            "a paragraph",
          );
        }
      },
    );
  }

  // The chapter track, beside an AAC track.
  let aac = audio_file(&corpus, "l197-aac.mkv", "aac");
  let (table, packets) = whole_track(&aac, TrackKind::Audio);
  let chapters = [
    chapter_of(0, 0, 100, Some("one")),
    chapter_of(1, 100, 300, Some("the second chapter")),
    chapter_of(2, 300, 450, Some("")),
  ];
  counted_as_written(
    &output(&corpus, "l197-chapters.mp4"),
    "mp4",
    table,
    &chapters,
    |muxer| {
      for packet in &packets {
        wrote(
          muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
          "an AAC frame",
        );
      }
    },
  );

  // PCM, of a constant size, in MP4's `ipcm`.
  let pcm = pcm_mov(&corpus);
  let (table, packets) = whole_track(&pcm, TrackKind::Audio);
  counted_as_written(
    &output(&corpus, "l197-pcm.mp4"),
    "mp4",
    table,
    &[],
    |muxer| {
      for packet in &packets {
        wrote(
          muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
          "PCM",
        );
      }
    },
  );
}

/// `row` stating CPB properties of a maximum rate `max`, an average `avg`
/// and a buffer `buffer` in bits, any it stated before replaced
/// (`AVCPBProperties`: its maximum, minimum and average rates, its buffer
/// and its delay).
fn with_cpb_rates(row: Described, max: i64, avg: i64, buffer: i64) -> Described {
  let mut bytes = Vec::new();
  for value in [max, 0, avg, buffer, 0] {
    bytes.extend(value.to_ne_bytes());
  }
  with_cpb_bytes(row, &bytes)
}

/// `row` whose coded side data's CPB properties entry holds `bytes`, any it
/// held before replaced.
fn with_cpb_bytes(row: Described, bytes: &[u8]) -> Described {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let unstated = reticketed(row, |par| {
    // SAFETY: `par` is live, its coded side data its own; the removal
    // frees each entry of the kind it names.
    unsafe {
      ffmpeg_next::ffi::av_packet_side_data_remove(
        par.coded_side_data,
        &mut par.nb_coded_side_data,
        T::AV_PKT_DATA_CPB_PROPERTIES,
      );
    }
  });
  with_coded(unstated, T::AV_PKT_DATA_CPB_PROPERTIES, bytes)
}

/// The `btrt` boxes of the file at `path`: each its buffer, its maximum and
/// its average.
fn btrts(path: &Path) -> Vec<[u32; 3]> {
  let bytes = std::fs::read(path).expect("the file");
  bytes
    .windows(4)
    .enumerate()
    .filter(|(_, window)| *window == b"btrt")
    .map(|(at, _)| {
      [
        be32(&bytes, at + 4),
        be32(&bytes, at + 8),
        be32(&bytes, at + 12),
      ]
    })
    .collect()
}

/// **L198 — the MOV family's bit rates are judged at its trailer, as it
/// computes and writes them** (R22, the coordinator's ruling on W21; Codex
/// R21 2 and 3; `calculate_mpeg4_bit_rates`, `movenc.c` 703–763): an H.264
/// track of 90 kHz ticks whose one frame of 40 000 bytes lasts a tick, its
/// average past 32 bits — refused by name at `finish` in MP4, whose `btrt`
/// writes it by default, the output abandoned, and in MOV of
/// `WriteBtrt::On`; written of `WriteBtrt::Off` and in MOV by default,
/// each file of no `btrt`; at a rate the fields hold, the `btrt` written
/// as computed. A stated rate past 32 bits refused, at them written — of
/// every kind's sample entry, AC-3's and `mov_text`'s as H.264's; CPB
/// properties of an average past them on a track whose average is counted
/// — which FFmpeg reads not — written, and refused on a track of no
/// duration, whose average falls back on them; their maximum past 32 bits
/// refused; their buffer's eighth past the `btrt`'s 32 bits refused in
/// MP4, at them written; past the `esds`'s 24 refused on each entry that
/// writes one — AAC's `mp4a`, MPEG-4 video's `mp4v`, DVD subtitles' `mp4s`
/// — whose `esds` no option leaves out, `WriteBtrt::Off` or not, at them
/// written. CPB properties shorter than the fields movenc reads of them
/// refused where a box reads them, and written in MOV, where none does.
/// MP4's chapter track of nine chapters of 65 535-byte titles within a
/// millisecond: refused at open, `MuxOpenError::ChapterBitRate`; of
/// `WriteBtrt::Off`, opened and finished.
///
/// PLANT: the trailer's judgment skipped; the CPB average read whatever;
/// the fallback without it; the option not handed to FFmpeg; the `btrt`
/// judged whatever the option; the `btrt` of video alone, of video and
/// audio; the `esds`'s buffer unjudged; AAC's, MPEG-4 video's and DVD
/// subtitles' `esds` unjudged; the chapter track unjudged; short CPB
/// properties read as none; the product's 64 bits unjudged.
#[test]
fn l198_the_mov_familys_bit_rates_are_judged_at_its_trailer() {
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (table, frames) = first_track(&source, TrackKind::Video, 1);
  let tick = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  // The track counted in 90 kHz ticks, of the frame rate it states or
  // none, its frame of 40 000 bytes — one NAL unit of filler data behind
  // its 4-byte length — lasting `duration`.
  let rated_row = |rated: bool| {
    use mediaencode::mediaspine::demuxer::VideoTrackParams;
    let row = &table[0];
    let params = match row.params() {
      TrackParams::Video(params) => TrackParams::Video(VideoTrackParams::new(
        params.codec(),
        params.width(),
        params.height(),
        params.pixel_format().clone(),
        params.frame_rate().filter(|_| rated),
      )),
      other => other.duplicate(),
    };
    TrackDescription::new(tick, params, row.side_data().clone())
      .expect("a description")
      .with_extradata(Some(bytes_of(&stream_extradata_of(row))))
  };
  let row = || rated_row(true);
  let frame = |duration: i64| {
    let unit = vec![0x0C; 40_000 - 4];
    let bytes = [&(unit.len() as u32).to_be_bytes()[..], &unit].concat();
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_holding(&video_of(&frames[0]), &bytes)
        .with_pts(Some(Timestamp::new(0, tick)))
        .with_dts(Some(Timestamp::new(0, tick)))
        .with_duration(Some(Timestamp::new(duration, tick))),
    )
  };
  let finished = |name: &str,
                  container: &str,
                  write_btrt: WriteBtrt,
                  table: Vec<Described>,
                  packet: VideoTrackPacket<Ffmpeg, FfmpegBytes>|
   -> Result<PathBuf, mediaencode_ffmpeg::MuxFault> {
    let target = output(&corpus, name);
    let (mut muxer, _) = FfmpegOwnedMuxer::open_with(
      File::create(&target).expect("create"),
      ContainerName::new(container),
      table,
      &[],
      MuxOptions::new().with_write_btrt(write_btrt),
    )
    .unwrap_or_else(|error| panic!("{name}: open, {error:?}"));
    muxer
      .write_video(packet)
      .map_err(|error| error.map_packet(drop))
      .unwrap_or_else(|error| panic!("{name}: the frame, {error:?}"));
    muxer.finish().map(|()| target)
  };
  let refused = |result: Result<PathBuf, mediaencode_ffmpeg::MuxFault>, written: BitRateBox| {
    let fault = result.expect_err("refused");
    assert!(
      matches!(
        fault.refusal(),
        Some(FfmpegMuxRefusal::BitRates { track, written: box_ })
          if track.get() == 0 && box_ == written
      ),
      "{fault:?}"
    );
  };
  // The average past 32 bits: 40 000 bytes by 8 by 90 000 over a tick.
  refused(
    finished("l198.mp4", "mp4", WriteBtrt::Auto, vec![row()], frame(1)),
    BitRateBox::Btrt,
  );
  refused(
    finished("l198-on.mov", "mov", WriteBtrt::On, vec![row()], frame(1)),
    BitRateBox::Btrt,
  );
  for (name, container, write_btrt) in [
    ("l198-off.mp4", "mp4", WriteBtrt::Off),
    ("l198.mov", "mov", WriteBtrt::Auto),
  ] {
    let target = finished(name, container, write_btrt, vec![row()], frame(1))
      .unwrap_or_else(|fault| panic!("{name}: {fault:?}"));
    assert!(btrts(&target).is_empty(), "{name}: no btrt");
  }
  // At a rate the fields hold: 40 000 bytes by 8 by 90 000 over 840 ticks
  // — 34 285 714 bits a second.
  let target = finished(
    "l198-held.mp4",
    "mp4",
    WriteBtrt::Auto,
    vec![row()],
    frame(840),
  )
  .unwrap_or_else(|fault| panic!("held: {fault:?}"));
  assert_eq!(
    btrts(&target),
    [[0, 34_285_714, 34_285_714]],
    "held: the btrt"
  );
  // A stated rate, past 32 bits and at them.
  let max = i64::from(u32::MAX);
  let stated = |rate: i64| reticketed(row(), |par| par.bit_rate = rate);
  refused(
    finished(
      "l198-stated.mp4",
      "mp4",
      WriteBtrt::Auto,
      vec![stated(max + 1)],
      frame(840),
    ),
    BitRateBox::Btrt,
  );
  finished(
    "l198-stated-max.mp4",
    "mp4",
    WriteBtrt::Auto,
    vec![stated(max)],
    frame(840),
  )
  .unwrap_or_else(|fault| panic!("stated at the field: {fault:?}"));
  // CPB properties: an average FFmpeg reads not where it counts one,
  // written; read where it counts none — a frame of no duration, of a
  // track of no frame rate, whose duration libavformat guesses not —
  // refused.
  finished(
    "l198-cpb-avg.mp4",
    "mp4",
    WriteBtrt::Auto,
    vec![with_cpb_rates(row(), 0, max + 1, 0)],
    frame(840),
  )
  .unwrap_or_else(|fault| panic!("the CPB average unread: {fault:?}"));
  refused(
    finished(
      "l198-cpb-fallback.mp4",
      "mp4",
      WriteBtrt::Auto,
      vec![with_cpb_rates(rated_row(false), 0, max + 1, 0)],
      frame(0),
    ),
    BitRateBox::Btrt,
  );
  // Their maximum past 32 bits; their buffer's eighth past the `btrt`'s.
  refused(
    finished(
      "l198-cpb-max.mp4",
      "mp4",
      WriteBtrt::Auto,
      vec![with_cpb_rates(row(), max + 1, 0, 0)],
      frame(840),
    ),
    BitRateBox::Btrt,
  );
  refused(
    finished(
      "l198-buffer.mp4",
      "mp4",
      WriteBtrt::Auto,
      vec![with_cpb_rates(row(), 0, 0, (max + 1) * 8)],
      frame(840),
    ),
    BitRateBox::Btrt,
  );
  finished(
    "l198-buffer-max.mp4",
    "mp4",
    WriteBtrt::Auto,
    vec![with_cpb_rates(row(), 0, 0, max * 8 + 7)],
    frame(840),
  )
  .unwrap_or_else(|fault| panic!("the buffer at the field: {fault:?}"));
  // Each kind's sample entry, and each that writes an `esds`.
  let aac = audio_file(&corpus, "l198-aac.mkv", "aac");
  let (_, aac_packets) = first_track(&aac, TrackKind::Audio, 2);
  #[rustfmt::skip]
  let mpeg4 = generated(&corpus, "l198-mpeg4.mkv", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=25:duration=0.2", "-c:v", "mpeg4",
  ]);
  #[rustfmt::skip]
  let ass = generated(&corpus, "l198-ass.mkv", &[
    "-i",
    written_text(&corpus, "l198.srt", "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n")
      .to_str().expect("utf-8 path"),
    "-c:s", "ass",
  ]);
  let palette = format!("size: 720x480\npalette: {}\n", ["000000"; 16].join(", "));
  // A track of the first two packets of `path`'s first track of `kind`,
  // described by `row`, in MP4 of `write_btrt`.
  let entry_finished = |name: &str, path: &Path, kind: TrackKind, row: Described, write_btrt| {
    let target = output(&corpus, name);
    let (mut muxer, _) = FfmpegOwnedMuxer::open_with(
      File::create(&target).expect("create"),
      ContainerName::MP4,
      vec![row],
      &[],
      MuxOptions::new().with_write_btrt(write_btrt),
    )
    .unwrap_or_else(|error| panic!("{name}: open, {error:?}"));
    for packet in first_track(path, kind, 2).1 {
      let track = TrackIndex::new(0);
      match packet {
        DemuxedPacket::Video(p) => wrote(
          muxer.write_video(VideoTrackPacket::new(track, p.packet().clone())),
          name,
        ),
        DemuxedPacket::Audio(p) => wrote(
          muxer.write_audio(AudioTrackPacket::new(track, p.packet().clone())),
          name,
        ),
        DemuxedPacket::Subtitle(p) => wrote(
          muxer.write_subtitle(SubtitleTrackPacket::new(track, p.packet().clone())),
          name,
        ),
        other => panic!("{name}: {other:?}"),
      }
    }
    muxer.finish().map(|()| target)
  };
  // The `btrt` of each kind's sample entry (1550, 2284, 3047) — AC-3's and
  // `mov_text`'s, of no `esds`, as H.264's: a stated rate past 32 bits
  // refused in MP4, of `WriteBtrt::Off` written.
  let ac3 = audio_file(&corpus, "l198-ac3.mkv", "ac3");
  let movtext = mov_text_ms_mp4(&corpus);
  for (entry, path, kind) in [
    ("ac3", &ac3, TrackKind::Audio),
    ("movtext", &movtext, TrackKind::Subtitle),
  ] {
    let row = || {
      reticketed(first_track(path, kind, 0).0.remove(0), |par| {
        par.bit_rate = max + 1;
      })
    };
    let name = format!("l198-btrt-{entry}.mp4");
    refused(
      entry_finished(&name, path, kind, row(), WriteBtrt::Auto),
      BitRateBox::Btrt,
    );
    let name = format!("l198-btrt-{entry}-off.mp4");
    entry_finished(&name, path, kind, row(), WriteBtrt::Off)
      .unwrap_or_else(|fault| panic!("{name}: {fault:?}"));
  }
  // The `esds`'s buffer in 24 bits, of each sample entry that writes one —
  // AAC's `mp4a`, MPEG-4 video's `mp4v`, DVD subtitles' `mp4s` — the
  // option whatever.
  for (entry, path, kind) in [
    ("aac", &aac, TrackKind::Audio),
    ("mpeg4", &mpeg4, TrackKind::Video),
    ("dvdsub", &ass, TrackKind::Subtitle),
  ] {
    let row = |buffer: i64| {
      let mut row = first_track(path, kind, 0).0.remove(0);
      if kind == TrackKind::Subtitle {
        row = recoded(
          row,
          ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_DVD_SUBTITLE,
          palette.as_bytes(),
        );
      }
      with_cpb_rates(row, 0, 0, buffer)
    };
    for write_btrt in [WriteBtrt::Auto, WriteBtrt::Off] {
      let name = format!("l198-esds-{entry}-{write_btrt:?}.mp4");
      refused(
        entry_finished(&name, path, kind, row((1 << 24) * 8), write_btrt),
        BitRateBox::Esds,
      );
    }
    let name = format!("l198-esds-{entry}-max.mp4");
    entry_finished(&name, path, kind, row(((1 << 24) - 1) * 8), WriteBtrt::Off)
      .unwrap_or_else(|fault| panic!("{name}: the buffer at the field, {fault:?}"));
  }
  // CPB properties shorter than the fields movenc reads.
  let short = || with_cpb_bytes(row(), &[0; 16]);
  let fault = finished(
    "l198-short.mp4",
    "mp4",
    WriteBtrt::Auto,
    vec![short()],
    frame(840),
  )
  .expect_err("refused");
  assert!(
    matches!(
      fault.refusal(),
      Some(FfmpegMuxRefusal::CpbProperties { track }) if track.get() == 0
    ),
    "short: {fault:?}"
  );
  finished(
    "l198-short.mov",
    "mov",
    WriteBtrt::Auto,
    vec![short()],
    frame(840),
  )
  .unwrap_or_else(|fault| panic!("short in MOV, read by no box: {fault:?}"));
  // MP4's chapter track: nine chapters within a millisecond, of titles of
  // 65 535 bytes, beside the AAC track.
  let title = "t".repeat(65_535);
  let chapters: Vec<Chapter<Ffmpeg>> = (0..9)
    .map(|id| chapter_of(id, 0, 1, Some(&title)))
    .collect();
  let chaptered = |write_btrt: WriteBtrt| {
    FfmpegOwnedMuxer::open_with(
      File::create(output(&corpus, "l198-chapters.mp4")).expect("create"),
      ContainerName::MP4,
      first_track(&aac, TrackKind::Audio, 0).0,
      &chapters,
      MuxOptions::new().with_write_btrt(write_btrt),
    )
  };
  assert!(
    matches!(
      chaptered(WriteBtrt::Auto),
      Err(MuxOpenError::ChapterBitRate)
    ),
    "the chapter track's rate refused at open"
  );
  let (mut muxer, _) = chaptered(WriteBtrt::Off).expect("of no btrt");
  for packet in &aac_packets {
    muxer
      .write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet)))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
  }
  muxer.finish().expect("finished, of no btrt");
}

/// The width and height the first `tkhd` of the file at `path` writes, in
/// 16.16 — of version 0, after its 76 bytes before them.
fn track_header_size(path: &Path) -> (u32, u32) {
  let bytes = std::fs::read(path).expect("the file");
  let tkhd = after_fourcc(&bytes, b"tkhd");
  assert_eq!(bytes[tkhd], 0, "version 0");
  (be32(&bytes, tkhd + 76), be32(&bytes, tkhd + 80))
}

/// **L199 — the MOV family's track header holds a subtitle track's
/// dimensions to its fields** (R22, the census of exactness: movenc writes
/// a subtitle track's as a video's, `mov_write_tkhd_tag`, `movenc.c`
/// 4064–4090): the width in 16.16 past 32 bits written as none, the height
/// past 16 bits so, below zero wrapped; outside MOV and AVIF the width by
/// the aspect ratio. A `mov_text` track of a width of 65 536, of a height
/// of 65 536, of a width below zero, or in MP4 of an aspect ratio its
/// 16.16 width passes 32 bits by: refused at open by name
/// ([`MuxOpenError::Dimensions`]), nothing written; of 65 535 written as
/// counted, in MOV of that ratio too. A DVD subtitle track's, the size its
/// configuration's `size:` line states (8000–8046): 70 000 wide refused,
/// one past an `int` refused; 1920 × 1080 written so, a size scanned across
/// a line break so, of no size line 720 × 480.
///
/// PLANT: a subtitle's dimensions unjudged; the DVD subtitle's size line
/// unread.
#[test]
fn l199_the_mov_familys_track_header_holds_a_subtitles_dimensions() {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let Some(corpus) = Corpus::new() else { return };
  let dimensions: &dyn Fn(&MuxOpenError) -> bool =
    &|error| matches!(error, MuxOpenError::Dimensions { .. });
  let movtext = mov_text_ms_mp4(&corpus);
  let sized = |width: i32, height: i32, ratio: (i32, i32)| {
    reticketed(table_of(&movtext, TrackKind::Subtitle).remove(0), |par| {
      par.width = width;
      par.height = height;
      par.sample_aspect_ratio = ffmpeg_next::ffi::AVRational {
        num: ratio.0,
        den: ratio.1,
      };
    })
  };
  for (name, row) in [
    ("l199-wide.mp4", sized(65_536, 10, (0, 1))),
    ("l199-tall.mp4", sized(10, 65_536, (0, 1))),
    ("l199-negative.mp4", sized(-1, 10, (0, 1))),
    ("l199-ratio.mp4", sized(65_535, 10, (2, 1))),
  ] {
    open_law(&corpus, name, "mp4", vec![row], Some(dimensions));
  }
  // At the fields, written as counted.
  let written = |name: &str, container: ContainerName, row: Described, path: &Path| {
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, container, vec![row]);
    let (_, cues) = first_track(path, TrackKind::Subtitle, 1);
    wrote(
      muxer.write_subtitle(SubtitleTrackPacket::new(
        TrackIndex::new(0),
        subtitle_of(&cues[0]),
      )),
      name,
    );
    muxer
      .finish()
      .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    track_header_size(&target)
  };
  assert_eq!(
    written(
      "l199-held.mp4",
      ContainerName::MP4,
      sized(65_535, 65_535, (0, 1)),
      &movtext
    ),
    (65_535 << 16, 65_535 << 16)
  );
  assert_eq!(
    written(
      "l199-ratio.mov",
      ContainerName::new("mov"),
      sized(65_535, 10, (2, 1)),
      &movtext
    ),
    (65_535 << 16, 10 << 16),
    "MOV writes the width alone"
  );
  // DVD subtitles, of the size their configuration states.
  #[rustfmt::skip]
  let ass = generated(&corpus, "l199-ass.mkv", &[
    "-i",
    written_text(&corpus, "l199.srt", "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n")
      .to_str().expect("utf-8 path"),
    "-c:s", "ass",
  ]);
  let palette = format!("palette: {}\n", ["000000"; 16].join(", "));
  let dvd = |size: &str| {
    recoded(
      table_of(&ass, TrackKind::Subtitle).remove(0),
      Id::AV_CODEC_ID_DVD_SUBTITLE,
      format!("{size}{palette}").as_bytes(),
    )
  };
  for (name, size) in [
    ("l199-dvd-wide.mp4", "size: 70000x480\n"),
    ("l199-dvd-past-int.mp4", "size: 99999999999x480\n"),
  ] {
    open_law(&corpus, name, "mp4", vec![dvd(size)], Some(dimensions));
  }
  for (name, size, expected) in [
    ("l199-dvd.mp4", "size: 1920x1080\n", (1920, 1080)),
    ("l199-dvd-across.mp4", "size:\n 640x360\n", (640, 360)),
    ("l199-dvd-none.mp4", "", (720, 480)),
  ] {
    assert_eq!(
      written(name, ContainerName::MP4, dvd(size), &ass),
      (expected.0 << 16, expected.1 << 16),
      "{name}"
    );
  }
}

/// **L200 — MP4's packet rewrites are held to what their rewriter counts,
/// exactly** (R22, the census of exactness): H.264 of an Annex B
/// configuration, each unit of a packet written behind a 4-byte length as
/// the rewriter goes, its bytes summed in an `int` (`nal_parse_units`,
/// `nal.c` 74–111; `movenc.c` 7087–7106): at a bound of the rewrite's
/// bytes, counted exactly, written; a byte below, refused by name,
/// untouched ([`PayloadRule::RewrittenSize`]). HEVC under `hvc1`, its
/// rewrite held in a dynamic buffer and walked, its parameter sets dropped
/// (`ff_hevc_annexb2mp4`, `hevc.c` 1203–1250): the buffer cut within a PPS
/// of 3000 bytes at the packet's end, written, its sample counted as
/// written; within it before an SEI, refused, untouched.
///
/// PLANT: the rewrite's upper bound counted; under `hvc1` the cut refused
/// whatever it takes; under `hvc1` the cut unjudged.
#[test]
fn l200_mp4s_packet_rewrites_are_held_to_what_their_rewriter_counts() {
  let Some(corpus) = Corpus::new() else { return };
  // H.264 of the transport stream's Annex B: its first frame's rewrite.
  let (table, frames) = first_track(&corpus.transport_stream(), TrackKind::Video, 1);
  let frame = video_of(&frames[0]);
  let units = |bytes: &[u8]| -> Vec<Vec<u8>> {
    let mut units = Vec::new();
    let mut at = 0;
    while at + 3 <= bytes.len() {
      if bytes[at..at + 3] == [0, 0, 1] {
        let start = at + 3;
        let mut end = start;
        while end + 3 <= bytes.len() && bytes[end..end + 3] != [0, 0, 1] {
          end += 1;
        }
        let end = if end + 3 > bytes.len() {
          bytes.len()
        } else {
          end
        };
        let mut unit = bytes[start..end].to_vec();
        while unit.last() == Some(&0) {
          unit.pop();
        }
        units.push(unit);
        at = end;
      } else {
        at += 1;
      }
    }
    units
  };
  let rewritten = |bytes: &[u8]| {
    units(bytes)
      .iter()
      .map(|unit| 4 + unit.len() as u64)
      .sum::<u64>()
  };
  let exact = rewritten(frame.data().as_ref());
  let again = table_of(&corpus.transport_stream(), TrackKind::Video);
  for (name, bound, taken, table) in [
    ("l200-at.mp4", exact, true, table),
    ("l200-below.mp4", exact - 1, false, again),
  ] {
    let mut muxer = muxer_with(
      &output(&corpus, name),
      ContainerName::MP4,
      table,
      MuxOptions::new().with_lowered_sum_bound(bound),
    );
    let offered = VideoTrackPacket::new(TrackIndex::new(0), frame.clone());
    let result = refusing!(muxer.write_video(offered.clone()));
    if taken {
      result
        .map_err(|error| error.map_packet(drop))
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
      muxer
        .finish()
        .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    } else {
      let (refusal, back) = by_container(result);
      assert_eq!(refusal, payload(PayloadRule::RewrittenSize), "{name}");
      untouched!(offered, back);
    }
  }
  // HEVC under `hvc1`: its first packet, a PPS of 3000 bytes after it — and
  // an SEI after that.
  let hevc = hevc_annexb(&corpus);
  let hvc1 = || {
    let row = table_of(&hevc, TrackKind::Video).remove(0);
    vec![reticketed(row, |par| {
      par.codec_tag = u32::from_le_bytes(*b"hvc1");
    })]
  };
  let (_, packets) = first_track(&hevc, TrackKind::Video, 1);
  let first = video_of(&packets[0]);
  let pps = [&[0, 0, 1, 0x44, 0x01][..], &[0x55; 2998]].concat();
  let sei = [0, 0, 1, 0x4E, 0x01, 0x05, 0x01, 0x55, 0x80].to_vec();
  let walked = |end: u64| (end + 63) / 1024 * 1024 - 64;
  let ends = [first.data().as_ref(), &pps].concat();
  let cut = walked(rewritten(&ends));
  let target = output(&corpus, "l200-hvc1.mp4");
  let (mut muxer, _) = FfmpegOwnedMuxer::open_with(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    hvc1(),
    &[],
    MuxOptions::new().with_lowered_rewrite_bound(cut),
  )
  .expect("open");
  wrote(
    muxer.write_video(VideoTrackPacket::new(
      TrackIndex::new(0),
      video_holding(&first, &ends),
    )),
    "a PPS cut",
  );
  let counted: Vec<(u128, i128)> = muxer.bit_rate_counts().into_iter().flatten().collect();
  muxer.finish().expect("finished");
  assert_eq!(counted, written_counts(&target), "the sample as written");
  let before = [first.data().as_ref(), &pps, &sei].concat();
  let (mut muxer, _) = FfmpegOwnedMuxer::open_with(
    File::create(output(&corpus, "l200-hvc1-sei.mp4")).expect("create"),
    ContainerName::MP4,
    hvc1(),
    &[],
    MuxOptions::new().with_lowered_rewrite_bound(cut),
  )
  .expect("open");
  let offered = VideoTrackPacket::new(TrackIndex::new(0), video_holding(&first, &before));
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(
    refusal,
    payload(PayloadRule::RewrittenSize),
    "an SEI cut away"
  );
  untouched!(offered, back);
}

/// **L201 — MP4 holds the duration libavformat hands it, its guess
/// among them, to what `check_pkt` and its skip samples take** (R23, Codex
/// R22: the instance and its class): libavformat gives a packet that
/// states no duration its guess (`guess_pkt_duration`, `mux.c` 605–633,
/// 1102) — a video frame at the stream's frame rate, an audio packet
/// libavcodec's count of its samples — before MP4's `check_pkt` refuses
/// one past `INT_MAX` ticks (`movenc.c` 6925–6928) and its skip samples
/// shorten it (7311–7320). An H.264 track of 90 kHz ticks: at a frame rate
/// of one frame in 30 000 s a durationless frame is guessed 2 700 000 000
/// ticks — refused by name, the guessed duration stated in the stream's
/// time base, the packet untouched; at one in 23 861 s refused so; at one
/// in 23 860 s, 2 147 400 000 ticks, written. PCM of a frame size of one
/// sample: a durationless packet of 1024 samples, guessed 1024 ticks,
/// whose skip samples drop 500 from its end, written — counted against the
/// duration it states, none, it was refused; dropping 1025, refused by
/// name, untouched.
///
/// PLANT: `check_pkt`'s limit of the offered duration alone; the guessed
/// duration stated as none; the skip samples judged of the offered
/// duration alone.
#[test]
fn l201_mp4_holds_the_duration_libavformat_hands_it() {
  use mediaencode::mediaspine::demuxer::VideoTrackParams;
  let Some(corpus) = Corpus::new() else { return };
  let source = corpus.multi_track_mkv();
  let (table, frames) = first_track(&source, TrackKind::Video, 1);
  let tick = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  // The track counted in 90 kHz ticks, of a frame rate of one frame in
  // `seconds`.
  let slow = |seconds: i32| {
    let row = &table[0];
    let params = match row.params() {
      TrackParams::Video(params) => TrackParams::Video(VideoTrackParams::new(
        params.codec(),
        params.width(),
        params.height(),
        params.pixel_format().clone(),
        Some(Timebase::new(
          1,
          NonZeroI32::new(seconds).expect("non-zero"),
        )),
      )),
      other => other.duplicate(),
    };
    TrackDescription::new(tick, params, row.side_data().clone())
      .expect("a description")
      .with_extradata(Some(bytes_of(&stream_extradata_of(row))))
  };
  let durationless = VideoTrackPacket::new(
    TrackIndex::new(0),
    video_of(&frames[0])
      .with_pts(Some(Timestamp::new(0, tick)))
      .with_dts(Some(Timestamp::new(0, tick)))
      .with_duration(None),
  );
  for (seconds, guessed) in [(30_000, 2_700_000_000_i64), (23_861, 2_147_490_000)] {
    let mut muxer = muxer_into(
      &output(&corpus, &format!("l201-{seconds}.mp4")),
      ContainerName::MP4,
      vec![slow(seconds)],
    );
    let (refusal, back) = by_container(refusing!(muxer.write_video(durationless.clone())));
    assert_eq!(
      refusal,
      FfmpegMuxRefusal::DurationTooLong {
        track: TrackIndex::new(0),
        duration: Timestamp::new(guessed, tick),
      },
      "one frame in {seconds} s"
    );
    untouched!(durationless, back);
  }
  let mut muxer = muxer_into(
    &output(&corpus, "l201-23860.mp4"),
    ContainerName::MP4,
    vec![slow(23_860)],
  );
  wrote(
    muxer.write_video(durationless.clone()),
    "one frame in 23 860 s",
  );
  muxer.finish().expect("finished");
  // PCM of a frame size of one sample — stereo, its layout stated, as
  // MP4's `chnl` writes one — a durationless packet of 1024 samples, its
  // skip samples dropping `end` from it.
  let pcm = pcm_mov(&corpus);
  let (_, packets) = first_track(&pcm, TrackKind::Audio, 1);
  let rate = Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero"));
  let skipping = |end: u32| {
    let mut skip = [0u8; 10];
    skip[4..8].copy_from_slice(&end.to_le_bytes());
    let mut packet = audio_holding(&audio_of(&packets[0]), &[0x11; 4096])
      .with_pts(Some(Timestamp::new(0, rate)))
      .with_dts(Some(Timestamp::new(0, rate)))
      .with_duration(None);
    packet.extra_mut().set_side_data(vec![side(
      ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES,
      &skip,
    )]);
    AudioTrackPacket::new(TrackIndex::new(0), packet)
  };
  let one_sample = || {
    vec![reticketed(
      table_of(&pcm, TrackKind::Audio).remove(0),
      |par| {
        par.frame_size = 1;
      },
    )]
  };
  let target = output(&corpus, "l201-skip.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, one_sample());
  wrote(
    muxer.write_audio(skipping(500)),
    "500 of its 1024 samples skipped",
  );
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(
    &output(&corpus, "l201-skip-past.mp4"),
    ContainerName::MP4,
    one_sample(),
  );
  let past = skipping(1025);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
  assert_eq!(refusal, payload(PayloadRule::SkipSamples), "1025 skipped");
  untouched!(past, back);
}

/// L202 (R24, Codex R23 [high]; R27): Matroska sums each packet's end —
/// the time it writes, its codec delay added, then the duration
/// libavformat hands it (`matroskaenc.c` 3134–3195) — into each track's
/// latest end, which its trailer's DURATION tag holds to an `int` of
/// seconds (R27; L211): in Matroska's milliseconds that bound,
/// `2^31 · 1000 − 1`, lies below `INT64_MAX`, and every sum is held to it
/// exactly: a video frame ending at it written, one a millisecond longer
/// refused by its duration; PCM of a 7 ms codec delay written up to it,
/// its time past it with the delay refused by that time, and its end past
/// it by its duration. Before libavformat's first write, a packet whose
/// time moves the shift so that a packet held before it ends past it is
/// refused by that time; one that moves it to the bound taken, and the
/// file finished.
///
/// PLANT: the duration's sum unjudged; the codec delay left out of the
/// time; the held packet's end left unjudged as the shift moves.
#[test]
fn l202_matroska_holds_each_end_it_sums_to_int64() {
  let Some(corpus) = Corpus::new() else { return };
  // The latest end the DURATION tag counts (L211).
  let max = (1_i64 << 31) * 1000 - 1;
  let mkv = corpus.multi_track_mkv();
  let (_, frames) = first_track(&mkv, TrackKind::Video, 1);
  let video_table = || table_of(&mkv, TrackKind::Video);
  let frame = |at: i64, duration: Option<i64>| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[0])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_duration(duration.map(ms)),
    )
  };
  let mut muxer = muxer_into(
    &output(&corpus, "l202-end.mkv"),
    ContainerName::MATROSKA,
    video_table(),
  );
  wrote(
    muxer.write_video(frame(max - 10, Some(10))),
    "an end at the bound",
  );
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(
    &output(&corpus, "l202-end-past.mkv"),
    ContainerName::MATROSKA,
    video_table(),
  );
  let past = frame(max - 10, Some(11));
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DurationTooLong {
      track: TrackIndex::new(0),
      duration: ms(11),
    },
    "an end past the bound"
  );
  untouched!(past, back);

  // PCM of 312 samples' initial padding at 48 kHz: a codec delay of 7 ms.
  let pcm = pcm_mov(&corpus);
  let (_, samples) = first_track(&pcm, TrackKind::Audio, 1);
  let padded = || {
    vec![reticketed(
      table_of(&pcm, TrackKind::Audio).remove(0),
      |par| {
        par.initial_padding = 312;
      },
    )]
  };
  let sample = |track: usize, at: i64, duration: Option<i64>| {
    AudioTrackPacket::new(
      TrackIndex::new(track),
      audio_holding(&audio_of(&samples[0]), &[0x11; 4])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_duration(duration.map(ms)),
    )
  };
  let mut muxer = muxer_into(
    &output(&corpus, "l202-delay.mkv"),
    ContainerName::MATROSKA,
    padded(),
  );
  wrote(
    muxer.write_audio(sample(0, max - 13, Some(6))),
    "its delay and its duration to the bound",
  );
  muxer.finish().expect("finished");
  for (at, duration, expected) in [
    (
      max - 6,
      None,
      FfmpegMuxRefusal::TimeWraps {
        track: TrackIndex::new(0),
        timestamp: ms(max - 6),
      },
    ),
    (
      max - 13,
      Some(7),
      FfmpegMuxRefusal::DurationTooLong {
        track: TrackIndex::new(0),
        duration: ms(7),
      },
    ),
  ] {
    let mut muxer = muxer_into(
      &output(&corpus, &format!("l202-delay-{duration:?}.mkv")),
      ContainerName::MATROSKA,
      padded(),
    );
    let past = sample(0, at, duration);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
    assert_eq!(refusal, expected, "at {at}");
    untouched!(past, back);
  }

  // A video frame and PCM, the frame held by the interleaving until the
  // PCM's first packet: one before zero moves both.
  let both = || {
    let mut table = video_table();
    table.extend(table_of(&pcm, TrackKind::Audio));
    table
  };
  let mut muxer = muxer_into(
    &output(&corpus, "l202-held.mkv"),
    ContainerName::MATROSKA,
    both(),
  );
  let held = VideoTrackPacket::new(
    TrackIndex::new(0),
    video_of(&frames[0])
      .with_pts(Some(ms(max - 10)))
      .with_dts(Some(ms(0)))
      .with_duration(Some(ms(5))),
  );
  wrote(muxer.write_video(held), "a frame held");
  let early = sample(1, -10, None);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(early.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(1),
      timestamp: ms(-10),
    },
    "a move of 10 ms takes the held frame's end past the bound"
  );
  untouched!(early, back);
  wrote(
    muxer.write_audio(sample(1, -5, None)),
    "a move of 5 ms takes it to the bound",
  );
  muxer.finish().expect("finished");
}

/// L203 (R24, Codex R23 [high]): FLV sums each video and audio tag's end
/// into its file's duration in `int64_t` — its presentation time, the delay
/// of its first decode time negated, and the duration libavformat hands
/// it (`flvenc.c` 1267–1268, 1455–1456) — held to `INT64_MAX` exactly: a
/// frame 10 ms after the first, of a duration to `INT64_MAX`, written; a
/// millisecond longer, refused by its duration. Before libavformat's first
/// write, a packet whose decode time lowers the head — the first decode
/// time FLV writes — so that a held tag ends past `INT64_MAX` is refused by
/// that time; one that lowers it to `INT64_MAX` taken. And one whose time
/// moves libavformat's shift so that a held tag's decode time passes FLV's
/// 31 bits is refused by that time (W11, held as the shift settles).
///
/// PLANT: the sum unjudged; the held tag's end, and its decode time, left
/// unjudged as the head and the shift move.
#[test]
fn l203_flv_holds_each_end_it_sums_to_int64() {
  let Some(corpus) = Corpus::new() else { return };
  let max = i64::MAX;
  let flv = ContainerName::new("flv");
  let mkv = corpus.multi_track_mkv();
  let (_, frames) = first_track(&mkv, TrackKind::Video, 2);
  let video_table = || table_of(&mkv, TrackKind::Video);
  let frame = |index: usize, at: i64, duration: i64| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[index])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_duration(Some(ms(duration))),
    )
  };
  let mut muxer = muxer_into(&output(&corpus, "l203-end.flv"), flv.clone(), video_table());
  wrote(muxer.write_video(frame(0, 0, 1)), "the first frame");
  wrote(
    muxer.write_video(frame(1, 10, max - 10)),
    "an end at INT64_MAX",
  );
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(
    &output(&corpus, "l203-end-past.flv"),
    flv.clone(),
    video_table(),
  );
  wrote(muxer.write_video(frame(0, 0, 1)), "the first frame");
  let past = frame(1, 10, max - 9);
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DurationTooLong {
      track: TrackIndex::new(0),
      duration: ms(max - 9),
    },
    "an end past INT64_MAX"
  );
  untouched!(past, back);

  // A frame and AAC, the frame held by the interleaving until the AAC's
  // first packet, whose decode time becomes FLV's first.
  let aac = h264_aac(&corpus, "h264-aac.mp4");
  let (_, frames_aac) = first_track(&aac, TrackKind::Audio, 1);
  let both = || {
    let mut table = video_table();
    table.extend(table_of(&aac, TrackKind::Audio));
    table
  };
  let sound = |at: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(1),
      audio_of(&frames_aac[0])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_duration(Some(ms(1))),
    )
  };
  let mut muxer = muxer_into(&output(&corpus, "l203-held.flv"), flv, both());
  wrote(muxer.write_video(frame(0, 100, max - 50)), "a frame held");
  let early = sound(0);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(early.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(1),
      timestamp: ms(0),
    },
    "a first decode time of 0 takes the held frame's end past INT64_MAX"
  );
  untouched!(early, back);
  wrote(
    muxer.write_audio(sound(50)),
    "one of 50 ms takes it to INT64_MAX",
  );
  muxer.finish().expect("finished");
  // FLV's decode time in 31 bits, as the shift moves it: a frame held at
  // 10 ms before 2^31, moved by an AAC packet before zero.
  let mut muxer = muxer_into(
    &output(&corpus, "l203-held-bits.flv"),
    ContainerName::new("flv"),
    both(),
  );
  wrote(
    muxer.write_video(frame(0, (1 << 31) - 10, 1)),
    "a frame held",
  );
  for early in [-20, -10] {
    let early = sound(early);
    let (refusal, back) = by_container(refusing!(muxer.write_audio(early.clone())));
    assert!(
      matches!(refusal, FfmpegMuxRefusal::TimeWraps { track, .. } if track == TrackIndex::new(1)),
      "a move that takes the held frame to 2^31: {refusal:?}"
    );
    untouched!(early, back);
  }
  wrote(muxer.write_audio(sound(-9)), "a move to 2^31 - 1");
  muxer.finish().expect("finished");
}

/// L204 (R24, the re-audit of signed arithmetic): the MOV family sums each
/// sample's end — its decode time, its presentation offset, its duration —
/// into `end_pts` in `int64_t` at the packet (`movenc.c` 7334–7340), held
/// to `INT64_MAX` exactly: a first sample ending there written, the file
/// finished; one a tick longer refused by its duration.
///
/// PLANT: the end unjudged; judged a tick early.
#[test]
fn l204_mp4_holds_each_samples_end_to_int64() {
  use mediaencode::mediaspine::demuxer::VideoTrackParams;
  let Some(corpus) = Corpus::new() else { return };
  let max = i64::MAX;
  let (table, frames) = first_track(&corpus.multi_track_mkv(), TrackKind::Video, 1);
  let tick = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  let row = || {
    let row = &table[0];
    let params = match row.params() {
      TrackParams::Video(params) => TrackParams::Video(VideoTrackParams::new(
        params.codec(),
        params.width(),
        params.height(),
        params.pixel_format().clone(),
        None,
      )),
      other => other.duplicate(),
    };
    vec![
      TrackDescription::new(tick, params, row.side_data().clone())
        .expect("a description")
        .with_extradata(Some(bytes_of(&stream_extradata_of(row)))),
    ]
  };
  let frame = |at: i64, duration: Option<i64>| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[0])
        .with_pts(Some(Timestamp::new(at, tick)))
        .with_dts(Some(Timestamp::new(at, tick)))
        .with_duration(duration.map(|ticks| Timestamp::new(ticks, tick))),
    )
  };
  let mut muxer = muxer_into(&output(&corpus, "l204-end.mp4"), ContainerName::MP4, row());
  wrote(
    muxer.write_video(frame(max - 3000, Some(3000))),
    "an end at INT64_MAX",
  );
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(
    &output(&corpus, "l204-end-past.mp4"),
    ContainerName::MP4,
    row(),
  );
  let past = frame(max - 3000, Some(3001));
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DurationTooLong {
      track: TrackIndex::new(0),
      duration: Timestamp::new(3001, tick),
    },
    "an end past INT64_MAX"
  );
  untouched!(past, back);

  // L205's first row: libavformat counts the decode time after a video
  // packet a tick after it, in `int64_t`.
  let mut muxer = muxer_into(
    &output(&corpus, "l205-video.mp4"),
    ContainerName::MP4,
    row(),
  );
  let last = frame(max, None);
  let (refusal, back) = by_container(refusing!(muxer.write_video(last.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: Timestamp::new(max, tick),
    },
    "a decode time at INT64_MAX"
  );
  untouched!(last, back);
  let mut muxer = muxer_into(
    &output(&corpus, "l205-video-below.mp4"),
    ContainerName::MP4,
    row(),
  );
  wrote(muxer.write_video(frame(max - 1, None)), "a tick below");
}

/// L205 (R24, the re-audit of signed arithmetic): libavformat's own sums
/// of a packet's times in `int64_t` (`mux.c`) — the decode time it counts
/// after each packet (571–599): a video packet's a tick after it (L204's
/// last rows), an audio packet's its samples after it, the remainder
/// carried from packet to packet — AAC of 1024 samples a packet at
/// 44.1 kHz in ADTS, counted in milliseconds, which ADTS keeps (R27:
/// Matroska's DURATION tag holds its times far below), its third packet at
/// `INT64_MAX − 24` taken and at `INT64_MAX − 23` refused, where a count
/// that did not carry the earlier packets' remainder would take it; and
/// its shift's move added
/// to each time (685–688): IVF moved 10 ms by its first packet, a frame
/// moved to `INT64_MAX` taken, a millisecond later refused.
///
/// PLANT: the remainder not carried; the shift's sum unjudged.
#[test]
fn l205_libavformat_holds_its_own_sums_to_int64() {
  let Some(corpus) = Corpus::new() else { return };
  let max = i64::MAX;
  // AAC in milliseconds: ADTS keeps the time base it is handed.
  let aac = h264_aac(&corpus, "h264-aac.mp4");
  let (_, samples) = first_track(&aac, TrackKind::Audio, 1);
  let table = || {
    let row = table_of(&aac, TrackKind::Audio).remove(0);
    let extradata = row.extradata().cloned();
    vec![
      TrackDescription::new(millis(), row.params().duplicate(), row.side_data().clone())
        .expect("a description")
        .with_extradata(extradata),
    ]
  };
  let frame = |at: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(0),
      audio_of(&samples[0])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_duration(Some(ms(1))),
    )
  };
  let adts = || ContainerName::new("adts");
  let mut muxer = muxer_into(&output(&corpus, "l205-audio.aac"), adts(), table());
  wrote(muxer.write_audio(frame(0)), "the first packet");
  wrote(muxer.write_audio(frame(100)), "the second");
  wrote(muxer.write_audio(frame(max - 24)), "a count to INT64_MAX");
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(&output(&corpus, "l205-audio-past.aac"), adts(), table());
  wrote(muxer.write_audio(frame(0)), "the first packet");
  wrote(muxer.write_audio(frame(100)), "the second");
  let past = frame(max - 23);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: ms(max - 23),
    },
    "a count past INT64_MAX"
  );
  untouched!(past, back);

  let av1 = av1_mkv(&corpus);
  let (_, frames) = first_track(&av1, TrackKind::Video, 2);
  let table = || table_of(&av1, TrackKind::Video);
  let frame = |index: usize, at: i64| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[index])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_duration(Some(ms(0))),
    )
  };
  let ivf = ContainerName::new("ivf");
  let mut muxer = muxer_into(&output(&corpus, "l205-shift.ivf"), ivf.clone(), table());
  wrote(
    muxer.write_video(frame(0, -10)),
    "a first frame 10 ms before zero",
  );
  wrote(muxer.write_video(frame(1, max - 10)), "moved to INT64_MAX");
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(&output(&corpus, "l205-shift-past.ivf"), ivf, table());
  wrote(
    muxer.write_video(frame(0, -10)),
    "a first frame 10 ms before zero",
  );
  let past = frame(1, max - 9);
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: ms(max - 9),
    },
    "moved past INT64_MAX"
  );
  untouched!(past, back);
}

/// L206 (R24, Codex R23 3a): MP4's joined TTML document is held to the
/// largest packet exactly, of its exact bytes: lowered to the bytes of the
/// document two paragraphs make, both taken and the file finished; to one
/// byte fewer, the second refused ([`PayloadRule::DocumentSize`]).
///
/// PLANT: judged a byte early.
#[test]
fn l206_mp4s_ttml_document_is_held_to_the_largest_packet_exactly() {
  let Some(corpus) = Corpus::new() else { return };
  let ttml = ttml_mp4(&corpus);
  let (_, paragraphs) = first_track(&ttml, TrackKind::Subtitle, 1);
  let paragraph = subtitle_of(&paragraphs[0]);
  // Counted in milliseconds, of libavcodec's TTML encoder's configuration.
  let table = || {
    let row = table_of(&ttml, TrackKind::Subtitle).remove(0);
    let mut row =
      TrackDescription::new(millis(), row.params().duplicate(), row.side_data().clone())
        .expect("a description");
    row.set_extradata(Some(bytes_of(b"lavc-ttmlenc")));
    vec![row]
  };
  let cue = |index: usize| {
    let (at, text) = [(0, &b"hello"[..]), (1000, b"world")][index];
    subtitle_ticks(&subtitle_holding(&paragraph, text), millis(), at, 1000)
  };
  let measured = output(&corpus, "l206-measured.mp4");
  let mut muxer = muxer_into(&measured, ContainerName::MP4, table());
  wrote(muxer.write_subtitle(cue(0)), "the first paragraph");
  wrote(muxer.write_subtitle(cue(1)), "the second");
  muxer.finish().expect("finished");
  let (_, document) = first_track(&measured, TrackKind::Subtitle, 1);
  let bytes = subtitle_of(&document[0]).data().as_ref().len() as u64;
  let mut muxer = muxer_with(
    &output(&corpus, "l206-largest.mp4"),
    ContainerName::MP4,
    table(),
    MuxOptions::new().with_lowered_bounds(bytes, u64::MAX),
  );
  wrote(muxer.write_subtitle(cue(0)), "the first paragraph");
  wrote(muxer.write_subtitle(cue(1)), "the second, to the bound");
  muxer.finish().expect("finished");
  let mut muxer = muxer_with(
    &output(&corpus, "l206-past.mp4"),
    ContainerName::MP4,
    table(),
    MuxOptions::new().with_lowered_bounds(bytes - 1, u64::MAX),
  );
  wrote(muxer.write_subtitle(cue(0)), "the first paragraph");
  let past = cue(1);
  let (refusal, back) = by_container(refusing!(muxer.write_subtitle(past.clone())));
  assert_eq!(refusal, payload(PayloadRule::DocumentSize), "a byte past");
  untouched!(past, back);
}

/// L207 (R25, ruled; R27): Matroska's cluster time, a named bound —
/// `INT64_MAX + 2` less the file's largest codec delay — kept, fail-closed,
/// beyond every time Matroska's DURATION tag admits in its milliseconds
/// (R27; L211): of PCM of a 7 ms codec delay beside a frame, a block's time
/// at `INT64_MAX − 6` ms, below the cluster's bound, is refused by the
/// tag's, by its time.
///
/// PLANT: the cluster's bound unjudged — vacuous since R27, the tag's
/// bound below it.
#[test]
fn l207_matroskas_cluster_time_is_bounded() {
  let Some(corpus) = Corpus::new() else { return };
  let max = i64::MAX;
  let mkv = corpus.multi_track_mkv();
  let (_, frames) = first_track(&mkv, TrackKind::Video, 1);
  let pcm = pcm_mov(&corpus);
  let mut table = table_of(&mkv, TrackKind::Video);
  table.push(reticketed(
    table_of(&pcm, TrackKind::Audio).remove(0),
    |par| {
      par.initial_padding = 312;
    },
  ));
  let mut muxer = muxer_into(
    &output(&corpus, "l207-top.mkv"),
    ContainerName::MATROSKA,
    table,
  );
  let below = VideoTrackPacket::new(
    TrackIndex::new(0),
    video_of(&frames[0])
      .with_pts(Some(ms(max - 6)))
      .with_dts(Some(ms(0)))
      .with_duration(Some(ms(1))),
  );
  let (refusal, back) = by_container(refusing!(muxer.write_video(below.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: ms(max - 6)
    },
    "a block below the cluster's bound, past the tag's"
  );
  untouched!(below, back);
}

/// L208 (R25, ruled; R27): libavformat's interleaving's delay, a named
/// bound — of two streams, MP4's H.264 and AAC, the video at 90 kHz: a
/// decode time whose microseconds lie below `2^62` taken, a tick later,
/// at `2^62`, refused; of the video stream alone, taken and the file
/// finished. In MP4, as Matroska's DURATION tag holds Matroska's times far
/// below it (R27).
///
/// PLANT: the bound unjudged; judged of one stream.
#[test]
fn l208_the_interleavings_delay_is_bounded() {
  let Some(corpus) = Corpus::new() else { return };
  // The latest decode time of 90 kHz whose microseconds, rounded to the
  // nearest, lie below 2^62.
  let edge: i64 = 415_051_741_658_464_911;
  let at_90k = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let video = || {
    let row = table_of(&source, TrackKind::Video).remove(0);
    let extradata = row.extradata().cloned();
    TrackDescription::new(at_90k, row.params().duplicate(), row.side_data().clone())
      .expect("a description")
      .with_extradata(extradata)
  };
  let two = || {
    let mut table = vec![video()];
    table.extend(table_of(&source, TrackKind::Audio));
    table
  };
  let frame = |at: i64| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[0])
        .with_pts(Some(Timestamp::new(at, at_90k)))
        .with_dts(Some(Timestamp::new(at, at_90k)))
        .with_duration(Some(Timestamp::new(3600, at_90k))),
    )
  };
  let mut muxer = muxer_into(&output(&corpus, "l208-two.mp4"), ContainerName::MP4, two());
  wrote(muxer.write_video(frame(edge)), "below 2^62 microseconds");
  let mut muxer = muxer_into(
    &output(&corpus, "l208-two-past.mp4"),
    ContainerName::MP4,
    two(),
  );
  let past = frame(edge + 1);
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: Timestamp::new(edge + 1, at_90k)
    },
    "at 2^62 microseconds"
  );
  untouched!(past, back);
  let mut muxer = muxer_into(
    &output(&corpus, "l208-one.mp4"),
    ContainerName::MP4,
    vec![video()],
  );
  wrote(
    muxer.write_video(frame(edge + 1)),
    "one stream, no delay counted",
  );
  muxer.finish().expect("finished");
}

/// L209 (R25, Codex R24): MPEG-TS's clock bound is FFmpeg's own — of the
/// decode time alone, 300 times over (`mpegtsenc.c` 1283, 1526, 1890),
/// `max_delay` left unset and so zero (1130–1131): MP2 at 90 kHz, a decode
/// time of `i64::MAX / 600 + 1` ticks taken, refused before R25; a
/// presentation at `i64::MAX / 2` of a decode time of a second taken; and
/// libavformat's shift counted — the first packet 1000 ticks before zero,
/// one decoded at `i64::MAX / 300 − 999` refused, moved a tick past the
/// bound, the packet untouched, and at `i64::MAX / 300 − 1000` taken.
///
/// PLANT: the bound of `i64::MAX / 600`, of both times.
#[test]
fn l209_mpeg_ts_holds_its_decode_time_to_the_clocks_room() {
  let Some(corpus) = Corpus::new() else { return };
  let bound = i64::MAX / 300;
  let mp2 = audio_file(&corpus, "mp2.mkv", "mp2");
  let (_, frames) = first_track(&mp2, TrackKind::Audio, 1);
  let table = || table_of(&mp2, TrackKind::Audio);
  let ts = || ContainerName::new("mpegts");
  let at_90k = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  let at = |pts: i64, dts: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(0),
      audio_of(&frames[0])
        .with_pts(Some(Timestamp::new(pts, at_90k)))
        .with_dts(Some(Timestamp::new(dts, at_90k))),
    )
  };
  let mut muxer = muxer_into(&output(&corpus, "l209-between.ts"), ts(), table());
  wrote(muxer.write_audio(at(0, 0)), "the first");
  let between = i64::MAX / 600 + 1;
  wrote(
    muxer.write_audio(at(between, between)),
    "a decode time past `i64::MAX / 600`, within `/ 300`",
  );
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(&output(&corpus, "l209-presented.ts"), ts(), table());
  wrote(muxer.write_audio(at(0, 0)), "the first");
  wrote(
    muxer.write_audio(at(i64::MAX / 2, 90_000)),
    "a presentation far past `i64::MAX / 300`",
  );
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(&output(&corpus, "l209-shifted.ts"), ts(), table());
  wrote(
    muxer.write_audio(at(-1000, -1000)),
    "a first packet 1000 ticks before zero",
  );
  let past = at(bound - 999, bound - 999);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: Timestamp::new(bound - 999, at_90k),
    },
    "moved a tick past the clock's room"
  );
  untouched!(past, back);
  wrote(
    muxer.write_audio(at(bound - 1000, bound - 1000)),
    "moved to the clock's room",
  );
  muxer.finish().expect("finished");
}

/// L210 (R26, Codex R25 [high]): MPEG-TS counts the first PES packet of
/// the stream it writes its clock reference on from a reference a period
/// before zero (`mpegtsenc.c` 1041–1070, 1569–1571): that stream's first
/// decode time held to `(i64::MAX − period) / 300`, of 27 MHz ticks. MP2
/// at 48 kHz alone — a period of 2 592 000, four 1152-sample frames —
/// first at the bound taken and the file finished; a tick past refused,
/// the packet untouched. Beside a video stream, which MPEG-TS chooses for
/// it, the MP2 stream's first at `i64::MAX / 300` taken, and the video's
/// first a tick past its own period's bound refused, at it taken.
///
/// PLANT: the first unjudged; judged of every stream; of the first stream
/// alone.
#[test]
fn l210_mpeg_ts_holds_its_clock_references_first_sum() {
  let Some(corpus) = Corpus::new() else { return };
  let room = |period: i64| (i64::MAX - period) / 300;
  let mp2 = audio_file(&corpus, "mp2.mkv", "mp2");
  let (_, sounds) = first_track(&mp2, TrackKind::Audio, 1);
  let ts = || ContainerName::new("mpegts");
  let at_90k = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  let sound = |track: usize, ticks: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(track),
      audio_of(&sounds[0])
        .with_pts(Some(Timestamp::new(ticks, at_90k)))
        .with_dts(Some(Timestamp::new(ticks, at_90k))),
    )
  };
  let alone = room(2_592_000);
  let mut muxer = muxer_into(
    &output(&corpus, "l210-alone.ts"),
    ts(),
    table_of(&mp2, TrackKind::Audio),
  );
  wrote(muxer.write_audio(sound(0, alone)), "the first at the bound");
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(
    &output(&corpus, "l210-alone-past.ts"),
    ts(),
    table_of(&mp2, TrackKind::Audio),
  );
  let past = sound(0, alone + 1);
  let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: Timestamp::new(alone + 1, at_90k),
    },
    "a tick past the first's room"
  );
  untouched!(past, back);
  wrote(muxer.write_audio(sound(0, alone)), "the first at the bound");
  muxer.finish().expect("finished");

  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let mut table = table_of(&mp2, TrackKind::Audio);
  table.extend(table_of(&source, TrackKind::Video));
  // The video stream's period, of its frame rate (1059–1065).
  let period = match table[1].params() {
    TrackParams::Video(params) => params
      .frame_rate()
      .filter(|rate| rate.num() > 0 && rate.den().get() > 0)
      .map_or(1, |rate| {
        let num = i64::from(rate.num());
        let frame = (i64::from(rate.den().get()) * 27_000_000 + num - 1) / num;
        if frame <= 2_700_000 {
          frame * (2_700_000 / frame)
        } else {
          1
        }
      }),
    _ => unreachable!("a video track"),
  };
  let picture = |ticks: i64| {
    VideoTrackPacket::new(
      TrackIndex::new(1),
      video_of(&frames[0])
        .with_pts(Some(Timestamp::new(ticks, at_90k)))
        .with_dts(Some(Timestamp::new(ticks, at_90k))),
    )
  };
  let mut muxer = muxer_into(&output(&corpus, "l210-video.ts"), ts(), table);
  wrote(
    muxer.write_audio(sound(0, i64::MAX / 300)),
    "the MP2 stream's first, no reference on it",
  );
  let past = picture(room(period) + 1);
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(1),
      timestamp: Timestamp::new(room(period) + 1, at_90k),
    },
    "the video's first a tick past its room"
  );
  untouched!(past, back);
  wrote(
    muxer.write_video(picture(room(period))),
    "the video's first at its bound",
  );
  muxer.finish().expect("finished");
}

/// L211 (R27, Codex R26 [high]): Matroska's trailer writes each track's
/// latest end in its DURATION tag, in seconds as a `double` cut to an `int`
/// (`matroskaenc.c` 3456–3478): in milliseconds, an end at
/// `2^31 · 1000 − 1` taken and the file finished; a frame whose duration
/// takes its end to `2^31` seconds refused by its duration, and one at
/// `2^31` seconds of none by its time, each untouched.
///
/// PLANT: the tag's bound unjudged; judged a tick early.
#[test]
fn l211_matroskas_duration_tag_is_held_to_an_int_of_seconds() {
  let Some(corpus) = Corpus::new() else { return };
  let edge = (1_i64 << 31) * 1000;
  let mkv = corpus.multi_track_mkv();
  let (_, frames) = first_track(&mkv, TrackKind::Video, 1);
  let frame = |at: i64, duration: i64| {
    VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[0])
        .with_pts(Some(ms(at)))
        .with_dts(Some(ms(at)))
        .with_duration(Some(ms(duration))),
    )
  };
  let table = || table_of(&mkv, TrackKind::Video);
  let mut muxer = muxer_into(
    &output(&corpus, "l211-top.mkv"),
    ContainerName::MATROSKA,
    table(),
  );
  wrote(muxer.write_video(frame(0, 1)), "the first");
  wrote(
    muxer.write_video(frame(edge - 2, 1)),
    "an end a millisecond short of 2^31 seconds",
  );
  muxer.finish().expect("finished");
  let mut muxer = muxer_into(
    &output(&corpus, "l211-past.mkv"),
    ContainerName::MATROSKA,
    table(),
  );
  wrote(muxer.write_video(frame(0, 1)), "the first");
  let past = frame(edge - 1, 1);
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::DurationTooLong {
      track: TrackIndex::new(0),
      duration: ms(1),
    },
    "an end at 2^31 seconds"
  );
  untouched!(past, back);
  let past = frame(edge, 0);
  let (refusal, back) = by_container(refusing!(muxer.write_video(past.clone())));
  assert_eq!(
    refusal,
    FfmpegMuxRefusal::TimeWraps {
      track: TrackIndex::new(0),
      timestamp: ms(edge),
    },
    "a time at 2^31 seconds"
  );
  untouched!(past, back);
  muxer.finish().expect("finished");
}

/// L212 (R27, the class of Codex R26 [high]): the MOV family names an
/// interlaced XDCAM picture — MPEG-2 of 1920×1080 — by its frame rate cut
/// to an `int` and doubled (`find_compressor`, `movenc.c` 2737–2765): at
/// `2^30 − 1` frames a second the file opens and finishes; at `2^30`, a
/// signed overflow, refused at open.
///
/// PLANT: the rate unjudged.
#[test]
fn l212_mov_holds_an_xdcam_rate_to_an_int() {
  use mediaencode::mediaspine::demuxer::VideoTrackParams;
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let at = |rate: i32| {
    let row = recoded(
      table_of(&source, TrackKind::Video).remove(0),
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_MPEG2VIDEO,
      &[],
    );
    let row = reticketed(row, |par| {
      par.width = 1920;
      par.height = 1080;
      par.field_order = ffmpeg_next::ffi::AVFieldOrder::AV_FIELD_TT;
    });
    let (timebase, params, _, ticket, language, disposition, _) = row.into_parts_with_disposition();
    let TrackParams::Video(params) = params else {
      unreachable!("a video track")
    };
    let params = TrackParams::Video(VideoTrackParams::new(
      params.codec(),
      1920,
      1080,
      params.pixel_format().clone(),
      Some(Timebase::new(rate, NonZeroI32::new(1).expect("non-zero"))),
    ));
    vec![
      TrackDescription::new(timebase, params, ticket)
        .expect("a timed track")
        .with_language(language)
        .with_disposition(disposition),
    ]
  };
  let muxer = muxer_into(
    &output(&corpus, "l212.mp4"),
    ContainerName::MP4,
    at((1 << 30) - 1),
  );
  muxer.finish().expect("finished");
  let refused = FfmpegOwnedMuxer::open(
    File::create(output(&corpus, "l212-past.mp4")).expect("create"),
    ContainerName::MP4,
    at(1 << 30),
    &[],
    PacketLimits::default(),
  );
  assert!(matches!(
    refused,
    Err(MuxOpenError::ConfigurationInvalid { track, .. }) if track.get() == 0
  ));
}

/// L213 (R27, Codex R26 [medium]): an AC-3 track of no frame beside H.264
/// in MP4, which a file of no fragments leaves out of its `moov`, its
/// `dac3` with it (`movenc.c` 5350–5351, 5430–5433): the file finished.
///
/// PLANT: every AC-3 track judged.
#[test]
fn l213_mp4_leaves_a_track_of_no_sample_unjudged() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (_, frames) = first_track(&source, TrackKind::Video, 1);
  let mut table = table_of(&source, TrackKind::Video);
  table.extend(table_of(
    &audio_file(&corpus, "ac3.mkv", "ac3"),
    TrackKind::Audio,
  ));
  let mut muxer = muxer_into(&output(&corpus, "l213.mp4"), ContainerName::MP4, table);
  wrote(
    muxer.write_video(VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[0])
        .with_pts(Some(ms(0)))
        .with_dts(Some(ms(0)))
        .with_duration(Some(ms(40))),
    )),
    "a frame",
  );
  muxer.finish().expect("finished, the AC-3 track left out");
}

/// L214 (R28, ruled; Codex R27 [medium]; R29, Codex R28 [high]): WAV and
/// Wave64 count a track of any codec but integer PCM in their fact chunk
/// as `maxpts − minpts + last_duration`, each of its own header's extrema:
/// WAV's `minpts` at `INT64_MAX` before the first packet (`wavenc.c`
/// 364–365), so that of no packet it counts `−INT64_MAX` samples, one in
/// its 32 bits; Wave64's at zero, its header setting neither (565–593), so
/// that it counts zero. Float PCM and IMA ADPCM of no packet: in WAV
/// refused at `finish` by name, nothing written past the refusal; in
/// Wave64 finished, its fact chunk reading back zero. Float PCM of one
/// packet, its duration stated at the sample rate, written, its fact chunk
/// reading back the packet's samples; integer PCM of no packet, of no fact
/// chunk, finished.
///
/// PLANT: the track of no packet unjudged; judged of integer PCM too.
#[test]
fn l214_the_riff_formats_refuse_a_fact_chunk_of_no_packet() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let adpcm = generated(&corpus, "adpcm-ima.wav", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=8000:duration=6",
    "-ac", "1", "-c:a", "adpcm_ima_wav",
  ]);
  #[rustfmt::skip]
  let float = generated(&corpus, "l214-f32.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "2", "-c:a", "pcm_f32le",
  ]);
  for source in [&float, &adpcm] {
    for container in ["wav", "w64"] {
      let target = output(&corpus, &format!("l214-none.{container}"));
      let muxer = muxer_into(
        &target,
        ContainerName::new(container),
        table_of(source, TrackKind::Audio),
      );
      if container == "w64" {
        muxer.finish().expect("Wave64's zeroed extrema count zero");
        assert_eq!(w64_fact(&target), 0, "the fact chunk counts zero");
        continue;
      }
      let before = std::fs::metadata(&target).expect("the file").len();
      let fault = muxer.finish().expect_err("a fact chunk of no packet");
      assert_eq!(fault.stage(), MuxStage::Trailer, "{container}");
      assert_eq!(
        fault.refusal(),
        Some(FfmpegMuxRefusal::NoFrame {
          track: TrackIndex::new(0)
        }),
        "{container}"
      );
      assert_eq!(
        std::fs::metadata(&target).expect("the file").len(),
        before,
        "{container}: nothing written past the refusal"
      );
    }
  }
  // Integer PCM writes no fact chunk (`wavenc.c` 347–349, 455, 583, 608): of no packet,
  // finished.
  for container in ["wav", "w64"] {
    let muxer = muxer_into(
      &output(&corpus, &format!("l214-integer.{container}")),
      ContainerName::new(container),
      table_of(&pcm_mkv(&corpus), TrackKind::Audio),
    );
    muxer.finish().expect("no fact chunk to count");
  }
  let (_, frames) = first_track(&float, TrackKind::Audio, 1);
  // Stated exactly, at the sample rate: the chunk counts the duration.
  let rate = Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero"));
  let samples = audio_of(&frames[0]).data().as_ref().len() / 8;
  let packet = audio_of(&frames[0])
    .with_pts(Some(Timestamp::new(0, rate)))
    .with_dts(Some(Timestamp::new(0, rate)))
    .with_duration(Some(Timestamp::new(samples as i64, rate)));
  let target = output(&corpus, "l214-one.wav");
  let mut muxer = muxer_into(
    &target,
    ContainerName::new("wav"),
    table_of(&float, TrackKind::Audio),
  );
  wrote(
    muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), packet)),
    "a packet",
  );
  muxer.finish().expect("finished");
  assert_eq!(wav_fact(&target) as usize, samples, "the packet's samples");
}

/// L215 (R29, Codex R28 [high]): Wave64's fact chunk sums `maxpts −
/// minpts + last_duration` in `int64_t` over extrema that start at zero
/// (`wavenc.c` 565–593, 609–613), the last packet's duration replacing
/// each before it (412). Float PCM at 48 kHz, its packets stating a
/// duration of twice their samples, so that libavformat's count of the
/// samples (`mux.c` 581–590) passes: a packet at `INT64_MAX − 2048` of
/// 2048 ticks finished, its count `INT64_MAX` read back; one at
/// `INT64_MAX − 2047` refused at `finish`, by its duration, the trailer
/// unwritten; and one at `INT64_MAX − 2047` that a later packet's shorter
/// duration replaces, finished — so that the sum is judged at `finish`,
/// the last duration's to decide (R22).
///
/// PLANT: the sum unjudged; Wave64's extrema of WAV's start.
#[test]
fn l215_wave64_holds_its_fact_sum_to_int64() {
  let Some(corpus) = Corpus::new() else { return };
  let max = i64::MAX;
  #[rustfmt::skip]
  let float = generated(&corpus, "l214-f32.mkv", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=0.2",
    "-ac", "2", "-c:a", "pcm_f32le",
  ]);
  let rate = Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero"));
  let (_, frames) = first_track(&float, TrackKind::Audio, 1);
  let samples = audio_of(&frames[0]).data().as_ref().len() as i64 / 8;
  assert_eq!(samples, 1024, "the premise: 1024 samples a packet");
  let table = || {
    let row = table_of(&float, TrackKind::Audio).remove(0);
    vec![
      TrackDescription::new(rate, row.params().duplicate(), row.side_data().clone())
        .expect("a description"),
    ]
  };
  let at = |ticks: i64, duration: i64| {
    AudioTrackPacket::new(
      TrackIndex::new(0),
      audio_of(&frames[0])
        .with_pts(Some(Timestamp::new(ticks, rate)))
        .with_dts(Some(Timestamp::new(ticks, rate)))
        .with_duration(Some(Timestamp::new(duration, rate))),
    )
  };
  let w64 = || ContainerName::new("w64");
  let target = output(&corpus, "l215-top.w64");
  let mut muxer = muxer_into(&target, w64(), table());
  wrote(
    muxer.write_audio(at(max - 2048, 2048)),
    "a sum to INT64_MAX",
  );
  muxer.finish().expect("finished");
  assert_eq!(w64_fact(&target), max as u64, "the count, whole");
  let mut muxer = muxer_into(&output(&corpus, "l215-past.w64"), w64(), table());
  wrote(
    muxer.write_audio(at(max - 2047, 2048)),
    "taken: a later duration may replace it",
  );
  let fault = muxer.finish().expect_err("a sum past INT64_MAX");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    fault.refusal(),
    Some(FfmpegMuxRefusal::DurationTooLong {
      track: TrackIndex::new(0),
      duration: Timestamp::new(2048, rate),
    })
  );
  let mut muxer = muxer_into(&output(&corpus, "l215-replaced.w64"), w64(), table());
  wrote(
    muxer.write_audio(at(max - 2047, 2048)),
    "a sum past INT64_MAX, as the last",
  );
  wrote(
    muxer.write_audio(at(max - 1024, 1024)),
    "a later, shorter last duration",
  );
  muxer.finish().expect("finished, the sum within INT64_MAX");
}

// ---------------------------------------------------------------------------
//  The write audit (findit-studio/mediaio#95): what FFmpeg wrote, judged at
//  `finish` against what it was handed.
// ---------------------------------------------------------------------------

/// The variable that tells a law's body it runs in its own process, and
/// which: libavutil's allocation cap is the process's.
const AUDIT_CHILD: &str = "MEDIAENCODE_FFMPEG_AUDIT_CHILD";

/// Runs the law `body` in a process of its own, alone, and asserts it ran
/// and passed there; nothing in the process of its own.
fn in_its_own_process(body: &str) {
  if std::env::var_os(AUDIT_CHILD).is_some() {
    return;
  }
  let output = std::process::Command::new(std::env::current_exe().expect("the lane"))
    .args(["--exact", body, "--test-threads=1", "--nocapture"])
    .env(AUDIT_CHILD, body)
    .output()
    .expect("the process of its own");
  let stdout = String::from_utf8_lossy(&output.stdout);
  let stderr = String::from_utf8_lossy(&output.stderr);
  assert!(
    output.status.success() && stdout.contains("1 passed"),
    "{body} in its own process: {}\n--- stdout ---\n{stdout}\n--- stderr ---\n{stderr}",
    output.status
  );
}

/// Whether this process runs the law `body` alone ([`in_its_own_process`]).
fn alone_for(body: &str) -> bool {
  std::env::var(AUDIT_CHILD).as_deref() == Ok(body)
}

/// Holds every allocation of libavutil's to `bytes` at most
/// (`av_max_alloc`, `mem.c` 74–78 in FFmpeg 9.0.1).
fn cap(bytes: usize) {
  // SAFETY: a store of the process's cap, which libavutil reads atomically
  // at every allocation; the law runs alone in a process of its own.
  unsafe { ffmpeg_next::ffi::av_max_alloc(bytes) };
}

/// The cap back at libavutil's own, `INT_MAX`.
fn uncap() {
  // SAFETY: as [`cap`]; raising the cap fails no allocation.
  unsafe { ffmpeg_next::ffi::av_max_alloc(i32::MAX as usize) };
}

/// What a write audit's finding found, as the laws compare it: its kind,
/// and what was written against what was handed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Finding {
  Omitted,
  Length(u64, u64),
  Count(u64, u64),
  Value(u64, u64),
  Content,
  Unfollowed(u64, Why),
  Other,
}

impl Finding {
  fn of(found: Found) -> Self {
    match found {
      Found::Omitted => Self::Omitted,
      Found::Length(counts) => Self::Length(counts.written(), counts.expected()),
      Found::Count(counts) => Self::Count(counts.written(), counts.expected()),
      Found::Value(counts) => Self::Value(counts.written(), counts.expected()),
      Found::Content => Self::Content,
      Found::Unfollowed(unfollowed) => Self::Unfollowed(unfollowed.at(), unfollowed.why()),
      _ => Self::Other,
    }
  }
}

/// What the write audit found, its track, its part and what was found
/// there — or `None` of another fault.
fn written(fault: &MuxFault) -> Option<(Option<TrackIndex>, WrittenPart, Finding)> {
  fault
    .written_otherwise()
    .map(|found| (found.track(), found.part(), Finding::of(found.found())))
}

/// Each `trak`'s time-to-sample runs and sample sizes FFmpeg wrote into
/// `path`, in order: each run its count and duration, as the `stts` lists
/// them; each sample's size, a uniform one repeated its count
/// (`mov_write_stts_tag`, `mov_write_stsz_tag`, `movenc.c` 3241–3288,
/// 221–255).
fn written_tables(path: &Path) -> Vec<(Vec<(u32, u32)>, Vec<u32>)> {
  let bytes = std::fs::read(path).expect("the file");
  let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
  let (body, end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("a moov");
  boxes_of(&bytes, body, end)
    .into_iter()
    .filter(|(kind, _, _)| kind == b"trak")
    .map(|(_, body, size)| {
      let end = body - 8 + size as usize;
      let (mdia, mdia_end, _) = box_in(&bytes, (body, end), b"mdia").expect("mdia");
      let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
      let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
      let (stts, _, _) = box_in(&bytes, (stbl, stbl_end), b"stts").expect("stts");
      let runs = (0..word(stts + 4) as usize)
        .map(|at| (word(stts + 8 + 8 * at), word(stts + 12 + 8 * at)))
        .collect();
      let (stsz, _, _) = box_in(&bytes, (stbl, stbl_end), b"stsz").expect("stsz");
      let (uniform, count) = (word(stsz + 4), word(stsz + 8));
      let sizes = (0..count as usize)
        .map(|at| {
          if uniform != 0 {
            uniform
          } else {
            word(stsz + 12 + 4 * at)
          }
        })
        .collect();
      (runs, sizes)
    })
    .collect()
}

/// AAC of three minutes: a `moov` past the I/O context's 32 KiB, its
/// sample sizes' 4 bytes each alone more than 32 KiB, so that the sizes of
/// its boxes are patched after their first bytes reached the sink.
#[rustfmt::skip]
fn long_aac(corpus: &Corpus) -> PathBuf {
  generated(corpus, "long.m4a", &[
    "-f", "lavfi", "-i", "sine=frequency=440:sample_rate=48000:duration=180",
    "-ac", "2", "-c:a", "aac",
  ])
}

/// **L216 — the write audit passes every file FFmpeg writes whole**
/// (findit-studio/mediaio#95; gate condition 9): the corpus's sources,
/// remuxed whole into MP4, MOV and iPod — H.264 and AAC, HEVC of an Annex
/// B configuration, AV1 (and into AVIF, animated, and a still AVIF of its
/// first frame), VP9, AC-3, E-AC-3, PCM of a constant size, Opus,
/// `mov_text` in milliseconds and in microseconds, TTML, AAC long enough
/// that its `moov` passes 32 KiB, chapters — MOV's Nero list beside
/// libavformat's `©swr` among them — a DASH role in a track's `udta`, and
/// frames of no duration, whose last libavformat guesses — and into FLV,
/// H.264 and AAC, HEVC naming its matrix (its HDR metadata's tag, R10),
/// AV1, VP9, AC-3 and Opus; into Matroska, H.264 and AAC, HEVC, AV1, VP9,
/// Opus and FLAC, and into WebM, AV1, VP9 and Opus; FLAC into raw FLAC —
/// each finishes `Ok`, the audit's tap having walked the file. Every other law of this lane writes with the audit on
/// as well, so that each file one writes whole passes it too: their
/// passing is the rest of this law.
///
/// PLANT P613: a size of 0 read as final. PLANT P614: the last duration
/// taken as offered, not handed. PLANT P615: AAC's roll groups not
/// expected. PLANT P617: `udta_bytes` without `©too`.
#[test]
fn l216_the_write_audit_passes_every_file_ffmpeg_writes_whole() {
  let Some(corpus) = Corpus::new() else { return };
  for (name, source, containers) in [
    (
      "h264-aac",
      h264_aac(&corpus, "l216-h264-aac.mp4"),
      &["mp4", "mov", "ipod", "flv", "matroska"][..],
    ),
    ("hevc", hevc_annexb(&corpus), &["mp4", "matroska"][..]),
    ("hevc-bt709", hevc_bt709(&corpus), &["flv"][..]),
    (
      "av1",
      av1_mkv(&corpus),
      &["mp4", "avif", "matroska", "webm"][..],
    ),
    ("vp9", vp9_webm(&corpus), &["mp4", "matroska", "webm"][..]),
    (
      "ac3",
      audio_file(&corpus, "l216.ac3", "ac3"),
      &["mp4", "mov", "ipod", "flv"][..],
    ),
    (
      "eac3",
      audio_file(&corpus, "l216.eac3", "eac3"),
      &["mp4", "mov"][..],
    ),
    ("pcm", pcm_mov(&corpus), &["mp4"][..]),
    (
      "opus",
      opus_mkv(&corpus),
      &["mp4", "flv", "matroska", "webm"][..],
    ),
    (
      "flac",
      audio_file(&corpus, "l216.flac", "flac"),
      &["matroska", "flac"][..],
    ),
    (
      "movtext",
      mov_text_mp4(&corpus),
      &["mp4", "mov", "ipod"][..],
    ),
    ("movtext-ms", mov_text_ms_mp4(&corpus), &["mp4"][..]),
    ("ttml", ttml_mp4(&corpus), &["mp4"][..]),
    ("long-aac", long_aac(&corpus), &["mp4"][..]),
  ] {
    for container in containers {
      remux_through_ffmpeg(
        &source,
        ContainerName::new(*container),
        &output(&corpus, &format!("l216-{name}.{container}")),
      );
    }
  }

  // AV1 and VP9 into FLV, each row restated to name its matrix, which FLV
  // states and refuses a track of none for (L143).
  use ffmpeg_next::ffi::AVCodecID as Id;
  for (name, source, codec) in [
    ("av1", av1_mkv(&corpus), Id::AV_CODEC_ID_AV1),
    ("vp9", vp9_webm(&corpus), Id::AV_CODEC_ID_VP9),
  ] {
    let (table, packets) = whole_track(&source, TrackKind::Video);
    let config = stream_extradata_of(&table[0]);
    let mut muxer = muxer_into(
      &output(&corpus, &format!("l216-{name}.flv")),
      ContainerName::new("flv"),
      vec![restated(&table[0], codec, &config, None, None)],
    );
    for packet in &packets {
      wrote(
        muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(packet))),
        "a frame",
      );
    }
    muxer
      .finish()
      .unwrap_or_else(|fault| panic!("{name} into FLV: {fault:?}"));
  }

  // The tap walks from the header on.
  let aac = audio_file(&corpus, "l216-aac.mkv", "aac");
  let (table, packets) = whole_track(&aac, TrackKind::Audio);
  let chapters = [
    chapter_of(0, 0, 100, Some("one")),
    chapter_of(1, 100, 300, Some("the second chapter")),
    chapter_of(2, 300, 450, Some("")),
  ];
  let mut muxer = FfmpegOwnedMuxer::open(
    File::create(output(&corpus, "l216-chapters.mp4")).expect("create"),
    ContainerName::MP4,
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open")
  .0;
  assert!(
    muxer.audited_bytes().is_some_and(|bytes| bytes > 0),
    "the tap walked the header"
  );
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AAC frame",
    );
  }
  muxer.finish().expect("chapters, finished");

  // MOV's movie `udta`: libavformat's `©swr` beside the Nero list (the
  // owner's ruling on letter 1, (b)).
  let (table, packets) = whole_track(&aac, TrackKind::Audio);
  let mut muxer = FfmpegOwnedMuxer::open(
    File::create(output(&corpus, "l216-chapters.mov")).expect("create"),
    ContainerName::new("mov"),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open")
  .0;
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AAC frame",
    );
  }
  muxer.finish().expect("MOV's chapters, finished");

  // MP4's track `udta`: a DASH role's `kind` box.
  let (table, packets) = whole_track(&aac, TrackKind::Audio);
  let table = table
    .into_iter()
    .map(|row| {
      let disposition = row.disposition();
      row.with_disposition(disposition | TrackDisposition::CAPTIONS)
    })
    .collect();
  let mut muxer = muxer_into(&output(&corpus, "l216-role.mp4"), ContainerName::MP4, table);
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AAC frame",
    );
  }
  muxer.finish().expect("a DASH role, finished");

  // Frames of no duration: the last's is libavformat's guess.
  let (table, frames) = first_track(&corpus.multi_track_mkv(), TrackKind::Video, 10);
  let mut muxer = muxer_into(
    &output(&corpus, "l216-guessed.mp4"),
    ContainerName::MP4,
    table,
  );
  for (index, frame) in frames.iter().enumerate() {
    let at = index as i64 * 40;
    wrote(
      muxer.write_video(video_at(&video_of(frame).with_duration(None), Some(at), at)),
      "a frame of no duration",
    );
  }
  muxer.finish().expect("guessed, finished");

  // A still AVIF: one frame, of no `moov`.
  let (table, frames) = first_track(&av1_mkv(&corpus), TrackKind::Video, 1);
  let mut muxer = muxer_into(
    &output(&corpus, "l216-still.avif"),
    ContainerName::new("avif"),
    table,
  );
  wrote(
    muxer.write_video(VideoTrackPacket::new(
      TrackIndex::new(0),
      video_of(&frames[0]),
    )),
    "the frame",
  );
  muxer.finish().expect("a still AVIF, finished");
}

/// **L217 — A2: an `stts` movenc leaves out is named, the file not passed**
/// (findit-studio/mediaio#95). In a process of its own: AC-3 into MP4,
/// more than 1 000 frames, then libavutil's allocations capped at 7 999
/// bytes before `finish`. At the trailer movenc allocates the table's
/// entries at their worst, 8 bytes a sample (`mov_write_stts_tag`,
/// `movenc.c` 3257–3259) — 8 bytes times the frames, past the cap — and
/// writes the `stbl` without its `stts`, answering success (3411). The
/// trailer's other allocations stay under the cap: the movie `udta`'s
/// dynamic buffer, its 1 024-byte buffer and context (`aviobuf.c`
/// 1281–1311), and AC-3's `dac3`, of none. Named: track 0's time-to-sample
/// table, omitted.
///
/// PLANT P609: the verdict skips `TimeToSample`.
#[test]
fn l217_an_stts_movenc_leaves_out_is_named() {
  in_its_own_process("l217_in_a_process_of_its_own");
}

/// L217's body, alone in its process.
#[test]
fn l217_in_a_process_of_its_own() {
  if !alone_for("l217_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let ac3 = generated(
    &corpus,
    "l217.ac3",
    &[
      "-f",
      "lavfi",
      "-i",
      "sine=frequency=440:sample_rate=48000:duration=33",
      "-ac",
      "2",
      "-c:a",
      "ac3",
    ],
  );
  let (table, packets) = whole_track(&ac3, TrackKind::Audio);
  assert!(
    packets.len() >= 1_000,
    "the premise: {} frames",
    packets.len()
  );
  assert!(packets.len() * 8 > 7_999, "the entries past the cap");
  let mut muxer = muxer_into(&output(&corpus, "l217.mp4"), ContainerName::MP4, table);
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AC-3 frame",
    );
  }
  cap(7_999);
  let finished = muxer.finish();
  uncap();
  let fault = finished.expect_err("the stts left out, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::TimeToSample,
      Finding::Omitted
    ))
  );
}

/// **L218 — A25: MP4's joined TTML of a document its buffer could not hold
/// is named by its sample's size** (findit-studio/mediaio#95). In a process
/// of its own: 600 paragraphs of about 2 000 bytes from libavcodec's TTML
/// encoder into MP4, joined at the trailer into one document of about 1.2
/// MB, which a TTML muxer writes into a dynamic buffer (`movenc_ttml.c`
/// 100–317). That muxer reads the buffer's error after every frame and its
/// trailer (`write_packet`, `mux.c` 748–752; 1268–1272), so a growth
/// refused while the paragraphs are written fails movenc's trailer, as
/// reported; the one growth no one reads is the close's, for its 64 bytes
/// of padding (`avio_close_dyn_buf`, `aviobuf.c` 1410–1436): refused, the
/// buffer is freed and the close answers a null buffer and `-64`, which
/// movenc writes as the sample (`movenc.c` 7231, 7373). movenc records it
/// as 4 294 967 232 bytes, and its `stsz`, of one sample, writes the
/// uniform size `FFMAX(1, (int)(4294967232 / 1))` — 1 (241–246). **The
/// cap's derivation:** the buffer grows by half and a byte at a time
/// (`dyn_buf_write`, 1281–1311), so the largest allocation the success path
/// makes before the close is its last growth, found here as the smallest cap
/// under which the finish is not a fault libavformat reports — every other
/// allocation of the trailer far below it (the tables' entries, the TTML
/// track's index of 73 728 bytes, the TTML muxer's context); the close's
/// growth past it is the row's allocation, refused at that cap where the
/// document ends within 64 bytes of its buffer's end — the last
/// paragraph grown, where it does not, so that it ends 32 bytes before.
/// Named: track 0's sample sizes, 1 byte written against the document's
/// bytes, which the same file written without the cap holds.
#[test]
fn l218_a_joined_ttml_document_its_buffer_could_not_hold_is_named() {
  in_its_own_process("l218_in_a_process_of_its_own");
}

/// L218's body, alone in its process.
#[test]
fn l218_in_a_process_of_its_own() {
  if !alone_for("l218_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let ttml = ttml_mp4(&corpus);
  let target = output(&corpus, "l218.mp4");
  // The file, its last paragraph `extra` bytes longer, finished under `held`.
  let write = |extra: usize, held: Option<usize>| {
    let (table, paragraphs) = first_track(&ttml, TrackKind::Subtitle, 1);
    let row = &table[0];
    let mut row =
      TrackDescription::new(millis(), row.params().duplicate(), row.side_data().clone())
        .expect("a description");
    row.set_extradata(Some(bytes_of(b"lavc-ttmlenc")));
    let paragraph = subtitle_of(&paragraphs[0]);
    let mut muxer = muxer_into(&target, ContainerName::MP4, vec![row]);
    for index in 0..600 {
      let len = if index == 599 { 2_000 + extra } else { 2_000 };
      wrote(
        muxer.write_subtitle(subtitle_ticks(
          &subtitle_holding(&paragraph, &vec![b'x'; len]),
          millis(),
          index * 1_000,
          1_000,
        )),
        "a paragraph",
      );
    }
    if let Some(held) = held {
      cap(held);
    }
    let finished = muxer.finish();
    uncap();
    finished
  };
  let reported = |extra: usize, held: usize| matches!(write(extra, Some(held)), Err(fault) if fault.written_otherwise().is_none());
  let mut extra = 0;
  for _ in 0..4 {
    write(extra, None).expect("the document, whole");
    let document = written_tables(&target)[0].1[0] as usize;
    assert!(document > 1024 * 1024, "the premise: {document} bytes");
    let (mut low, mut high) = (document / 2, 2 * document + 4_096);
    assert!(
      reported(extra, low) && !reported(extra, high),
      "the premise: a growth refused below, none above"
    );
    while high - low > 1 {
      let mid = low + (high - low) / 2;
      if reported(extra, mid) {
        low = mid;
      } else {
        high = mid;
      }
    }
    match write(extra, Some(high)) {
      Err(fault) => {
        assert_eq!(fault.stage(), MuxStage::Trailer);
        assert_eq!(
          written(&fault),
          Some((
            Some(TrackIndex::new(0)),
            WrittenPart::SampleSizes,
            Finding::Length(1, document as u64)
          )),
          "the cap at the last growth before the close, {high} bytes"
        );
        return;
      }
      // The document ends 64 bytes or more before its buffer's end: no growth
      // at the close.
      Ok(()) => extra += high - 32 - document,
    }
  }
  panic!("no document ended within 64 bytes of its buffer's end");
}

/// **L224 — A27: MP4's HEVC under `hvc1` of an Annex B configuration, a
/// packet its rewrite buffer could not hold, is named by its sizes' sum**
/// (findit-studio/mediaio#95; gate condition 5: the packet queued at
/// `finish`). In a process of its own: x265's frames under `hvc1` beside
/// AAC, the last of them grown past 4 KiB by a unit of filler data, handed
/// after every AAC frame, so that libavformat's interleaving still holds it
/// when `finish` runs (`ff_interleave_packet_per_dts`, `mux.c` 940–1003),
/// and libavutil's allocations capped at 3 000 bytes before `finish`. The
/// trailer flushes it to movenc, which rewrites it through a dynamic buffer
/// to drop its parameter sets (`ff_hevc_annexb2mp4`, `hevc.c` 1203–1250):
/// the buffer's 1 024-byte buffer and its growths to 1 024 and 2 306 bytes
/// within the cap, its growth to 3 460 past it (`aviobuf.c` 1281–1311); the
/// close answers `-64`, the walk writes nothing, and the sample is written
/// of no bytes. The trailer's other allocations — the tables' entries of a
/// few samples, the `hvcC`'s parse of a small configuration, the `udta`'s
/// buffer — stay under the cap. Named: track 0's sample sizes, their sum
/// short by the packet's bytes, which the same file written without the cap
/// holds.
///
/// The road is libavformat's own rewrite, which a track left to it takes
/// still, taken here through the open's hook. **The muxer's own rewrite
/// retires it** (findit-studio/mediaio#94): the packet is rewritten at its
/// write, into the one packet libavformat is handed, so the trailer's
/// flush rewrites nothing — under the same cap the file finishes, and is
/// the file libavformat's rewrite writes uncapped, byte for byte.
#[cfg(feature = "test-support")]
#[test]
fn l224_an_hvc1_packet_its_rewrite_buffer_could_not_hold_is_named() {
  in_its_own_process("l224_in_a_process_of_its_own");
}

/// L224's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l224_in_a_process_of_its_own() {
  if !alone_for("l224_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let hevc = hevc_annexb(&corpus);
  let aac = audio_file(&corpus, "l224.aac", "aac");
  let write = |target: &Path, capped: bool, converting: bool| {
    let (mut table, frames) = whole_track(&hevc, TrackKind::Video);
    let row = table.remove(0);
    table.push(reticketed(row, |par| {
      par.codec_tag = u32::from_le_bytes(*b"hvc1");
    }));
    let (audio, sounds) = whole_track(&aac, TrackKind::Audio);
    table.extend(audio);
    let mut muxer = if converting {
      muxer_converting(target, ContainerName::MP4, table)
    } else {
      muxer_into(target, ContainerName::MP4, table)
    };
    let video = |frame: &Video, at: i64| {
      VideoTrackPacket::new(
        TrackIndex::new(0),
        frame.clone().with_pts(Some(ms(at))).with_dts(Some(ms(at))),
      )
    };
    let sound =
      |packet: &Audio, at: i64| AudioTrackPacket::new(TrackIndex::new(1), audio_of_at(packet, at));
    let frames: Vec<Video> = frames.iter().map(video_of).collect();
    let last = frames.len() - 1;
    for (index, frame) in frames[..last].iter().enumerate() {
      wrote(
        muxer.write_video(video(frame, index as i64 * 40)),
        "a frame",
      );
    }
    for (index, packet) in sounds.iter().enumerate() {
      wrote(
        muxer.write_audio(sound(&audio_of(packet), index as i64 * 20)),
        "an AAC frame",
      );
    }
    let mut grown = frames[last].data().as_ref().to_vec();
    grown.extend_from_slice(&[0, 0, 0, 1, 38 << 1, 1]);
    grown.extend(core::iter::repeat_n(0xFF, 4_096));
    grown.push(0x80);
    let grown = video_holding(&frames[last], &grown);
    wrote(
      muxer.write_video(video(&grown, 5_000)),
      "the last frame, queued",
    );
    if capped {
      cap(3_000);
    }
    let finished = muxer.finish();
    uncap();
    finished
  };
  let whole = output(&corpus, "l224-whole.mp4");
  write(&whole, false, true).expect("the file, whole");
  let sizes = &written_tables(&whole)[0].1;
  let (sum, last) = (
    sizes.iter().map(|&size| u64::from(size)).sum::<u64>(),
    u64::from(*sizes.last().expect("a sample")),
  );
  assert!(last > 4_096, "the premise: the last sample of {last} bytes");
  let fault = write(&output(&corpus, "l224.mp4"), true, true).expect_err("the sample of no bytes");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::SampleSizes,
      Finding::Length(sum - last, sum)
    ))
  );
  // The muxer's own rewrite, under the same cap: finished, and the file
  // libavformat's rewrite writes uncapped.
  let own = output(&corpus, "l224-own.mp4");
  write(&own, true, false).expect("the muxer's own rewrite, finished under the cap");
  assert!(
    std::fs::read(&own).expect("the file") == std::fs::read(&whole).expect("the file"),
    "the muxer's own rewrite writes the file libavformat's does"
  );
}

/// `packet` decoded and presented at `at` milliseconds.
#[cfg(feature = "test-support")]
fn audio_of_at(packet: &Audio, at: i64) -> Audio {
  packet.clone().with_pts(Some(ms(at))).with_dts(Some(ms(at)))
}

/// **L229 — A9: the chapter track whose samples movenc could not index is
/// named** (findit-studio/mediaio#95; gate condition 5: the cap around the
/// header, through the open's hook). In a process of its own: AAC into MP4
/// with three titled chapters, libavutil's allocations capped at 70 000
/// bytes around the header alone. At the header movenc makes the chapter
/// track's samples (`mov_create_chapter_track`, `movenc.c` 7727–7815), each
/// written and then its index grown — 1 024 entries at the first, of 72
/// bytes each (`MOVIentry`), 73 728 bytes, past the cap (7234–7243) — its
/// answer dropped (7807): no sample is indexed, and movenc writes no `trak`
/// for the chapter track (5430–5433). The header's other allocations stay
/// under the cap: the track table, the chapter track's parameters and its
/// 46-byte configuration, each title's sample of its bytes and 14, the
/// I/O context's buffer made at the open, before the cap. Below the cap of
/// 74 000 the same file is written whole. Named: the chapter track,
/// omitted.
#[cfg(feature = "test-support")]
#[test]
fn l229_a_chapter_track_movenc_could_not_index_is_named() {
  in_its_own_process("l229_in_a_process_of_its_own");
}

/// L229's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l229_in_a_process_of_its_own() {
  if !alone_for("l229_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let aac = audio_file(&corpus, "l229.mkv", "aac");
  let chapters = [
    chapter_of(0, 0, 100, Some("one")),
    chapter_of(1, 100, 300, Some("two")),
    chapter_of(2, 300, 450, Some("three")),
  ];
  let write = |name: &str, header_cap: usize| {
    let (table, packets) = whole_track(&aac, TrackKind::Audio);
    let hooks = mediaencode_ffmpeg::mux::OpenHooks::default().with_header(move |before| {
      if before {
        cap(header_cap);
      } else {
        uncap();
      }
    });
    let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
      File::create(output(&corpus, name)).expect("create"),
      ContainerName::MP4,
      table,
      &chapters,
      MuxOptions::new(),
      hooks,
    )
    .expect("open");
    for packet in &packets {
      wrote(
        muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
        "an AAC frame",
      );
    }
    muxer.finish()
  };
  write("l229-whole.mp4", 74_000).expect("whole above the index's growth");
  let fault = write("l229.mp4", 70_000).expect_err("the chapter track left out");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((None, WrittenPart::ChapterTrack, Finding::Omitted))
  );
}

/// **L230 — A10: the end sample `mov_text`'s trailer could not index is
/// named** (findit-studio/mediaio#95). In a process of its own: 1 024 cues
/// into MP4, alone and contiguous, so that movenc writes no end sample
/// between them and their 1 024 samples fill the index's first growth;
/// libavutil's allocations capped at 100 000 bytes before `finish`. The
/// trailer writes the last cue's end sample (`movenc.c` 9025–9031): its 2
/// bytes, then its index's growth to 2 048 entries of 72 bytes, 147 456
/// bytes, past the cap (7234–7243), the answer dropped. The trailer's other
/// allocations stay under the cap: the `stts`'s entries, 8 bytes a sample.
/// Named, by R5's rule (the cue tables read whatever end samples the
/// interleaving makes): track 0's time-to-sample table, judged before its
/// sizes, of 1 024 samples counted against 1 025 — the last cue's own
/// duration last, where the trailer's end of none was handed.
#[test]
fn l230_an_end_sample_mov_texts_trailer_could_not_index_is_named() {
  in_its_own_process("l230_in_a_process_of_its_own");
}

/// L230's body, alone in its process.
#[test]
fn l230_in_a_process_of_its_own() {
  if !alone_for("l230_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let (table, cues) = first_track(&mov_text_ms_mp4(&corpus), TrackKind::Subtitle, 1);
  let cue = subtitle_holding(&subtitle_of(&cues[0]), b"\0\x05cue!!");
  let mut muxer = muxer_into(&output(&corpus, "l230.mp4"), ContainerName::MP4, table);
  for index in 0..1_024 {
    wrote(
      muxer.write_subtitle(cue_on(0, &cue, millis(), (index * 100, 100))),
      "a cue",
    );
  }
  cap(100_000);
  let finished = muxer.finish();
  uncap();
  let fault = finished.expect_err("the end sample unindexed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::TimeToSample,
      Finding::Count(1_024, 1_025)
    ))
  );
}

/// Three contiguous cues of 7, 8 and 7 bytes, a second each, on `track`.
fn three_cues(cue: &Subtitle, track: usize) -> [SubtitleTrackPacket<Ffmpeg, FfmpegBytes>; 3] {
  [
    (&b"\0\x05first"[..], 0),
    (b"\0\x06second", 1_000),
    (b"\0\x05third", 2_000),
  ]
  .map(|(text, at)| cue_on(track, &subtitle_holding(cue, text), millis(), (at, 1_000)))
}

/// **L243 — R5: a `mov_text` track passes the audit whatever end samples
/// libavformat's interleaving makes movenc write** (the coordinator's
/// ruling on the end samples, findit-studio/mediaio#95). movenc writes a
/// 2-byte, zero-duration sample at a cue's end before any packet of any
/// track whose decode time, in its own ticks, passes it (`movenc.c`
/// 7646–7653): beside video, which MP4 counts in sixteenths of a
/// millisecond, three contiguous cues in milliseconds get one at each
/// boundary but the first — the shape the `ffmpeg` CLI writes; alone, none;
/// beside video handed only at 0 and 1.5 s, none at the first boundary and
/// one at the second. Each shape read back as predicted, and each file
/// passes the audit.
///
/// PLANT: the trailer's end sample left out of the mirror; one cue left out
/// of the mirror.
#[test]
fn l243_r5_a_mov_text_track_passes_whatever_end_samples_the_interleaving_makes() {
  let Some(corpus) = Corpus::new() else { return };
  let cues_source = mov_text_ms_mp4(&corpus);
  let (_, cues) = first_track(&cues_source, TrackKind::Subtitle, 1);
  let cue = subtitle_of(&cues[0]);
  let mkv = corpus.multi_track_mkv();
  let (_, frames) = first_track(&mkv, TrackKind::Video, 10);
  let frames: Vec<Video> = frames.iter().map(video_of).collect();
  type Shape = (Vec<(u32, u32)>, Vec<u32>);
  let cases: [(&str, Vec<i64>, Shape); 3] = [
    (
      "beside",
      (0..=75).map(|frame| frame * 40).collect(),
      (
        vec![(1, 1000), (1, 0), (1, 1000), (1, 0), (1, 1000), (1, 0)],
        vec![7, 2, 8, 2, 7, 2],
      ),
    ),
    (
      "alone",
      Vec::new(),
      (vec![(3, 1000), (1, 0)], vec![7, 8, 7, 2]),
    ),
    (
      "mixed",
      vec![0, 1_500],
      (
        vec![(2, 1000), (1, 0), (1, 1000), (1, 0)],
        vec![7, 8, 2, 7, 2],
      ),
    ),
  ];
  for (name, video, shape) in cases {
    let mut table = if video.is_empty() {
      Vec::new()
    } else {
      table_of(&mkv, TrackKind::Video)
    };
    let cue_track = table.len();
    table.extend(table_of(&cues_source, TrackKind::Subtitle));
    let target = output(&corpus, &format!("l243-{name}.mp4"));
    let mut muxer = muxer_into(&target, ContainerName::MP4, table);
    // Handed in decode order, the video first at an instant both share.
    let mut handed: Vec<(i64, bool)> = video
      .iter()
      .map(|&at| (at, true))
      .chain([0, 1_000, 2_000].map(|at| (at, false)))
      .collect();
    handed.sort_by_key(|&(at, video)| (at, !video));
    let mut cues = three_cues(&cue, cue_track).into_iter();
    for (index, (at, video)) in handed.into_iter().enumerate() {
      if video {
        wrote(
          muxer.write_video(video_at(&frames[index % frames.len()], Some(at), at)),
          "a frame",
        );
      } else {
        wrote(muxer.write_subtitle(cues.next().expect("a cue")), "a cue");
      }
    }
    muxer
      .finish()
      .unwrap_or_else(|fault| panic!("{name}: the audit passes it: {fault:?}"));
    let tables = written_tables(&target);
    assert_eq!(
      tables.last(),
      Some(&shape),
      "{name}: the cue track's stts and stsz"
    );
  }
}

// ---------------------------------------------------------------------------
//  The write audit's sample descriptions (findit-studio/mediaio#95, R6):
//  each record judged as its writer makes it, by index.
// ---------------------------------------------------------------------------

/// The sample entries of each `trak` FFmpeg wrote into `path`, in order:
/// each entry's FourCC and its children — each box's FourCC and payload —
/// after the `fixed` bytes of its own (a video entry's 78, `mp4s`'s 8).
fn written_entries(path: &Path, fixed: usize) -> Vec<Vec<([u8; 4], Vec<([u8; 4], Vec<u8>)>)>> {
  let bytes = std::fs::read(path).expect("the file");
  let (body, end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("a moov");
  boxes_of(&bytes, body, end)
    .into_iter()
    .filter(|(kind, _, _)| kind == b"trak")
    .map(|(_, body, size)| {
      let end = body - 8 + size as usize;
      let (mdia, mdia_end, _) = box_in(&bytes, (body, end), b"mdia").expect("mdia");
      let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
      let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
      let (stsd, stsd_end, _) = box_in(&bytes, (stbl, stbl_end), b"stsd").expect("stsd");
      boxes_of(&bytes, stsd + 8, stsd_end)
        .into_iter()
        .map(|(kind, body, size)| {
          let end = body - 8 + size as usize;
          let children = boxes_of(&bytes, body + fixed, end)
            .into_iter()
            .map(|(child, at, size)| (child, bytes[at..at - 8 + size as usize].to_vec()))
            .collect();
          (kind, children)
        })
        .collect()
    })
    .collect()
}

/// The payload of the first trak's first entry's child `fourcc` in `path`.
fn written_record(path: &Path, fourcc: &[u8; 4]) -> Option<Vec<u8>> {
  written_entries(path, 78)[0][0]
    .1
    .iter()
    .find(|(kind, _)| kind == fourcc)
    .map(|(_, payload)| payload.clone())
}

/// A write plant over the bytes FFmpeg hands the sink: `fourcc` matched
/// across the writes as the sink takes them, and at its `nth` match —
/// each, where `None` — the byte `distance` past its last changed by
/// `change`, 0 its last byte itself.
#[cfg(feature = "test-support")]
fn planting(
  fourcc: [u8; 4],
  nth: Option<usize>,
  distance: u64,
  change: fn(u8) -> u8,
) -> impl FnMut(u64, &mut [u8]) + Send + 'static {
  let (mut matched, mut seen, mut target) = (0_usize, 0_usize, None::<u64>);
  move |at, bytes| {
    for (index, byte) in bytes.iter_mut().enumerate() {
      let offset = at + index as u64;
      if target == Some(offset) {
        *byte = change(*byte);
        target = None;
      }
      matched = if *byte == fourcc[matched] {
        matched + 1
      } else {
        usize::from(*byte == fourcc[0])
      };
      if matched == 4 {
        matched = 0;
        if nth.is_none_or(|nth| nth == seen) {
          if distance == 0 {
            *byte = change(*byte);
          } else {
            target = Some(offset + distance);
          }
        }
        seen += 1;
      }
    }
  }
}

/// **L221 — A4: a record movenc writes empty is named, the file not
/// passed** (findit-studio/mediaio#95; the design gate's condition 1). In a
/// process of its own: H.264, HEVC and VVC of Annex B configurations into
/// MP4, each written whole, then again with libavutil's allocations capped
/// at 1 000 bytes before `finish`. The cap's derivation: the trailer's
/// largest allocation under it is a track's `stts`, 8 bytes a sample, of a
/// few frames (`mov_write_stts_tag`, `movenc.c` 3257–3259); each record
/// writer's Annex B rewrite opens a dynamic buffer of `FFIOContext`,
/// `DynBuffer` and 1 024 bytes in one allocation (`url_open_dyn_buf_internal`,
/// `aviobuf.c` 1343–1361; `nal.c` 133–144), refused, and the record is
/// written of no byte, success answered. Named: track 0's description 0 —
/// `avcC` and `hvcC` of no byte against the length the whole file's holds;
/// `vvcC` of its header alone, left out, its length not mirrored.
///
/// The road is libavformat's own conversion, which a track left to it
/// takes still, taken here through the open's hook. **The muxer's own
/// record retires it** (findit-studio/mediaio#94): the record is made at
/// open, movenc's writer opens no buffer over a record, and the same cap
/// leaves it whole — the record libavformat's conversion writes uncapped,
/// byte for byte — whatever else the cap costs the trailer.
#[cfg(feature = "test-support")]
#[test]
fn l221_a_record_movenc_writes_empty_is_named() {
  in_its_own_process("l221_in_a_process_of_its_own");
}

/// L221's tracks, each Annex B: H.264 of the corpus's SPS and PPS, start
/// coded; HEVC of x265's in MPEG-TS; VVC of an SPS and a PPS — and their
/// frames.
#[cfg(feature = "test-support")]
fn l221_track(corpus: &Corpus, name: &str) -> (Described, Vec<Video>) {
  use ffmpeg_next::ffi::AVCodecID as Id;
  match name {
    "h264" => {
      let (row, frames, sps, pps) = h264_fixture(corpus);
      let config = start_coded(&[&sps, &pps]);
      (
        restated(&row, Id::AV_CODEC_ID_H264, &config, None, None),
        frames,
      )
    }
    "hevc" => {
      let (mut table, packets) = whole_track(&hevc_annexb(corpus), TrackKind::Video);
      (table.remove(0), packets.iter().map(video_of).collect())
    }
    _ => {
      let (row, frames) = recoded_fixture(corpus, &start_coded(&[&vvc_unit(8)]));
      let config = vvc_sets(0, 1, 1);
      (
        restated(&row, Id::AV_CODEC_ID_VVC, &config, None, None),
        frames,
      )
    }
  }
}

/// L221's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l221_in_a_process_of_its_own() {
  if !alone_for("l221_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  for (name, record, exact) in [
    ("h264", *b"avcC", true),
    ("hevc", *b"hvcC", true),
    ("vvc", *b"vvcC", false),
  ] {
    let write = |target: &Path, capped: bool, converting: bool| {
      let (row, frames) = l221_track(&corpus, name);
      let mut muxer = if converting {
        muxer_converting(target, ContainerName::MP4, vec![row])
      } else {
        muxer_into(target, ContainerName::MP4, vec![row])
      };
      for frame in &frames {
        wrote(
          muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
          "a frame",
        );
      }
      if capped {
        cap(1_000);
      }
      let finished = muxer.finish();
      uncap();
      finished
    };
    let whole = output(&corpus, &format!("l221-{name}.mp4"));
    write(&whole, false, true).unwrap_or_else(|fault| panic!("{name}, whole: {fault:?}"));
    let held = written_record(&whole, &record).expect("the record");
    let len = held.len() as u64;
    let fault = write(
      &output(&corpus, &format!("l221-{name}-capped.mp4")),
      true,
      true,
    )
    .expect_err("the record written empty, not passed");
    assert_eq!(fault.stage(), MuxStage::Trailer, "{name}");
    let found = if exact {
      Finding::Length(0, len)
    } else {
      Finding::Omitted
    };
    assert_eq!(
      written(&fault),
      Some((
        Some(TrackIndex::new(0)),
        WrittenPart::Configuration(0),
        found
      )),
      "{name}: its record whole of {len} bytes"
    );
    // The muxer's own record, under the same cap: whole, and the one
    // libavformat's conversion writes. What the cap costs the trailer
    // besides — its `udta`'s buffer — is not the record's.
    let own = output(&corpus, &format!("l221-{name}-own.mp4"));
    let finished = write(&own, true, false);
    assert_eq!(
      written_record(&own, &record),
      Some(held),
      "{name}: the muxer's own record, whole under the cap"
    );
    if let Err(fault) = finished {
      assert!(
        !matches!(written(&fault), Some((_, WrittenPart::Configuration(_), _))),
        "{name}: the record named: {fault:?}"
      );
    }
  }
}

/// **L222 — A4's cut: an `av1C` movenc writes without its metadata OBUs is
/// named** (`ff_isom_write_av1c`, `av1.c` 398–502). In a process of its
/// own: AV1 configured by OBUs — its sequence header and a metadata OBU of
/// 2 048 bytes — written whole, then again with libavutil's allocations
/// capped at 1 500 bytes before `finish`. The cap's derivation: the
/// metadata's dynamic buffer opens (`FFIOContext`, `DynBuffer` and 1 024
/// bytes, about 1.4 KB, in one allocation) and grows once to 1 024 bytes;
/// its growth to 2 306 (1 024, then 1 537, then 2 306: `dyn_buf_write`,
/// `aviobuf.c` 1280–1304) is refused, the buffer answers none, and the
/// record is written of its four bytes and the sequence header alone,
/// success answered. Named: track 0's description 0, its record of 17
/// bytes against 2 065.
///
/// PLANT P611: the record's length compared as no longer than handed.
#[test]
fn l222_an_av1c_movenc_writes_cut_is_named() {
  in_its_own_process("l222_in_a_process_of_its_own");
}

/// L222's body, alone in its process.
#[test]
fn l222_in_a_process_of_its_own() {
  if !alone_for("l222_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let (av1, frames, av1c) = unconfigured_av1(&corpus);
  let obus = [&av1c[4..], &av1_metadata_obu(2_048)].concat();
  let write = |name: &str, capped: bool| {
    let table = table_of(&av1, TrackKind::Video)
      .into_iter()
      .map(|row| row.with_extradata(Some(bytes_of(&obus))))
      .collect();
    let mut muxer = muxer_into(&output(&corpus, name), ContainerName::MP4, table);
    for frame in &frames {
      wrote(
        muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
        "an AV1 frame",
      );
    }
    if capped {
      cap(1_500);
    }
    let finished = muxer.finish();
    uncap();
    finished
  };
  write("l222.mp4", false).expect("whole");
  assert_eq!(
    written_record(&output(&corpus, "l222.mp4"), b"av1C").map(|record| record.len()),
    Some(4 + 13 + 2_048),
    "the premise: the record whole"
  );
  let fault = write("l222-capped.mp4", true).expect_err("the av1C cut, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::Configuration(0),
      Finding::Length(17, 2_065)
    ))
  );
}

/// **L226 — A8: E-AC-3's `dec3` left out of MOV's `wave` is named**
/// (`mov_write_wave_tag`, `movenc.c` 1059–1100; 1087's answer dropped): E-AC-3
/// into MOV, the write plant renaming the `dec3` FFmpeg writes, as its
/// buffer's refusal leaves it out. Named: track 0's description 0, its
/// configuration omitted.
#[cfg(feature = "test-support")]
#[test]
fn l226_a_dec3_left_out_of_movs_wave_is_named() {
  let Some(corpus) = Corpus::new() else { return };
  let source = audio_file(&corpus, "l226.eac3", "eac3");
  let (table, packets) = whole_track(&source, TrackKind::Audio);
  let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
    File::create(output(&corpus, "l226.mov")).expect("create"),
    ContainerName::new("mov"),
    table,
    &[],
    MuxOptions::new(),
    mediaencode_ffmpeg::mux::OpenHooks::default().with_plant(planting(*b"dec3", None, 0, |_| b'4')),
  )
  .expect("open");
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an E-AC-3 frame",
    );
  }
  let fault = muxer.finish().expect_err("the dec3 left out, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::Configuration(0),
      Finding::Omitted
    ))
  );
}

/// **L227 — A5: an `apvC` left out is named** (`mov_write_apvc_tag`,
/// `movenc.c` 1725–1738): APV into MP4, three frames, the write plant
/// renaming the `apvC` FFmpeg writes. Named: track 0's description 0, its
/// configuration omitted.
#[cfg(feature = "test-support")]
#[test]
fn l227_an_apvc_left_out_is_named() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "h264-aac.mp4");
  let (table, video) = first_track(&source, TrackKind::Video, 1);
  let table: Vec<_> = table
    .into_iter()
    .map(|row| recoded(row, ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_APV, &[]))
    .collect();
  let carrier = video_of(&video[0]);
  let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
    File::create(output(&corpus, "l227.mp4")).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    MuxOptions::new(),
    mediaencode_ffmpeg::mux::OpenHooks::default().with_plant(planting(*b"apvC", None, 0, |_| b'X')),
  )
  .expect("open");
  for distance in 0..3_u8 {
    let at = i64::from(distance) * 40;
    wrote(
      muxer.write_video(VideoTrackPacket::new(
        TrackIndex::new(0),
        video_holding(&carrier, &apv_au(distance))
          .with_pts(Some(ms(at)))
          .with_dts(Some(ms(at)))
          .with_flags(PacketFlags::KEY),
      )),
      "an APV frame",
    );
  }
  let fault = muxer.finish().expect_err("the apvC left out, not passed");
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::Configuration(0),
      Finding::Omitted
    ))
  );
}

/// The DVD subtitle track of the configuration `config`, over the corpus's
/// two ASS cues, and the cues.
#[cfg(feature = "test-support")]
fn dvd_fixture(corpus: &Corpus, config: &str) -> (Described, Vec<Subtitle>) {
  #[rustfmt::skip]
  let ass = generated(corpus, "ass.mkv", &[
    "-i",
    written_text(corpus, "two.srt", "1\n00:00:00,000 --> 00:00:01,000\nhello\n\n2\n00:00:01,000 --> 00:00:02,000\nworld\n\n")
      .to_str().expect("utf-8 path"),
    "-c:s", "ass",
  ]);
  let row = recoded(
    table_of(&ass, TrackKind::Subtitle).remove(0),
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_DVD_SUBTITLE,
    config.as_bytes(),
  );
  let (_, cues) = whole_track(&ass, TrackKind::Subtitle);
  (row, cues.iter().map(subtitle_of).collect())
}

/// **L228 — A11: DVD subtitles' palette left out is named**
/// (`mov_create_dvd_sub_decoder_specific_info`, `movenc.c` 8000–8048;
/// 8752's answer dropped): the palette's sixteen colours into MP4, the
/// write plant turning the `esds`'s decoder-specific information's tag,
/// at its payload's offset 30, from 5 to 7 — the `esds` as movenc writes it
/// of no palette. Named: track 0's description 0, its palette omitted.
#[cfg(feature = "test-support")]
#[test]
fn l228_a_dvd_palette_left_out_is_named() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, cues) = dvd_fixture(
    &corpus,
    &format!("size: 720x480\npalette: {}\n", ["101010"; 16].join(", ")),
  );
  let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
    File::create(output(&corpus, "l228.mp4")).expect("create"),
    ContainerName::MP4,
    vec![row],
    &[],
    MuxOptions::new(),
    mediaencode_ffmpeg::mux::OpenHooks::default().with_plant(planting(*b"esds", None, 31, |tag| {
      if tag == 5 { 7 } else { tag }
    })),
  )
  .expect("open");
  for cue in &cues {
    wrote(
      muxer.write_subtitle(SubtitleTrackPacket::new(TrackIndex::new(0), cue.clone())),
      "a cue",
    );
  }
  let fault = muxer
    .finish()
    .expect_err("the palette left out, not passed");
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::Palette(0),
      Finding::Omitted
    ))
  );
}

/// An H.264 track of 1 024 sample descriptions, `MOV_DESCRIPTIONS_MAX`:
/// the corpus's `avcC`, then 1 023 more, each the record and two bytes of
/// its own, brought as new extradata by a packet each (`movenc.c`
/// 7044–7074); its packets, each the corpus's first frame.
fn many_descriptions(corpus: &Corpus) -> (Described, Vec<VideoTrackPacket<Ffmpeg, FfmpegBytes>>) {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let (mut table, packets) = first_track(&corpus.multi_track_mkv(), TrackKind::Video, 1);
  let row = table.remove(0);
  let record = stream_extradata_of(&row);
  assert_eq!(record[0], 1, "the premise: an avcC");
  let frame = video_of(&packets[0]);
  assert!(
    !frame.data().as_ref().windows(4).any(|word| word == b"avcC"),
    "the premise: no avcC among the frame's bytes"
  );
  let packets = (0..1_024_u16)
    .map(|k| {
      let mut packet = frame.clone();
      if k > 0 {
        packet.extra_mut().set_side_data(vec![side(
          T::AV_PKT_DATA_NEW_EXTRADATA,
          &[&record[..], &k.to_be_bytes()].concat(),
        )]);
      }
      let at = i64::from(k) * 40;
      video_at(&packet, Some(at), at)
    })
    .collect();
  (row, packets)
}

/// **R6 (d) — a difference at the 1 024th description is named by its
/// index**: H.264 of 1 024 descriptions into MP4, the write plant renaming
/// the 1 024th `avcC` FFmpeg writes. Named: track 0's description 1 023,
/// its configuration omitted.
#[cfg(feature = "test-support")]
#[test]
fn r6_the_1024th_descriptions_record_left_out_is_named() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, packets) = many_descriptions(&corpus);
  let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
    File::create(output(&corpus, "r6-1024.mp4")).expect("create"),
    ContainerName::MP4,
    vec![row],
    &[],
    MuxOptions::new(),
    mediaencode_ffmpeg::mux::OpenHooks::default().with_plant(planting(
      *b"avcC",
      Some(1_023),
      0,
      |_| b'X',
    )),
  )
  .expect("open");
  for packet in &packets {
    wrote(muxer.write_video(packet.clone()), "a frame");
  }
  let fault = muxer.finish().expect_err("the 1 024th record left out");
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::Configuration(1_023),
      Finding::Omitted
    ))
  );
}

/// **R6 (b) and (c) — the descriptions' move allocates nothing and leaves
/// the report as it is**: the 1 024 descriptions' file, finished with the
/// write audit on and off. `finish` allocates as many bytes either way,
/// counted on this thread by the lane's allocator: the move of every
/// description into the tap, the walk of an `stsd` of 1 024 entries, each
/// judged by its record's mirror, and the verdict allocate nothing. Nothing
/// reads the descriptions after the move: the reports are equal, and the
/// files byte for byte.
#[test]
fn r6_the_descriptions_move_allocates_nothing_and_leaves_the_report() {
  let Some(corpus) = Corpus::new() else { return };
  let finished = |name: &str, audit: bool| {
    let (row, packets) = many_descriptions(&corpus);
    let target = output(&corpus, name);
    let mut muxer = muxer_with(
      &target,
      ContainerName::MP4,
      vec![row],
      MuxOptions::new().with_audit(audit),
    );
    for packet in &packets {
      wrote(muxer.write_video(packet.clone()), "a frame");
    }
    let before = allocated();
    let report = muxer.finish().expect("finished");
    (
      allocated() - before,
      report,
      std::fs::read(&target).expect("the file"),
    )
  };
  let (on, report_on, file_on) = finished("r6-on.mp4", true);
  let (off, report_off, file_off) = finished("r6-off.mp4", false);
  assert_eq!(on, off, "the bytes finish allocates, the audit on and off");
  assert_eq!(report_on, report_off, "the report after the trailer");
  assert!(file_on == file_off, "the files, byte for byte");
}

/// **Gate condition 7 — `hvcC` and `lhvC` read back as their mirrors
/// count them, at an edge the corpus holds not**: HEVC flagged multilayer
/// into MP4, its Annex B configuration of a prefix and a suffix SEI and the
/// units of a second layer, which `hvcC` skips and `lhvC` writes. Each
/// record's payload, read from the file, is what the write audit's mirror
/// states of it (`records::hvcc_written_len`, `records::lhvc_written_len`).
#[cfg(feature = "test-support")]
#[test]
fn gate7_hvcc_and_lhvc_read_back_as_their_mirrors_count_them() {
  let Some(corpus) = Corpus::new() else { return };
  let config = start_coded(&[
    &hevc_vps(0, None),
    &hevc_sps(0, 0, 1, None),
    &hevc_pps(),
    &hevc_sps(1, 0, 0, None),
    &hevc_pps_of(1),
    &sized(&hevc_header(39, 0), 24),
    &sized(&hevc_header(40, 0), 40),
  ]);
  let slice = start_coded(&[&escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42])]);
  let (row, frames) = recoded_fixture(&corpus, &slice);
  let row = restated(
    &row,
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
    &config,
    Some(b"hev1"),
    None,
  );
  let flags = row.disposition() | multilayer();
  let row = row.with_disposition(flags);
  let target = output(&corpus, "gate7-hevc.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, vec![row]);
  let stated = muxer.expected_records();
  for frame in &frames {
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
      "a frame",
    );
  }
  muxer.finish().expect("finished");
  let read: Vec<_> = [*b"hvcC", *b"lhvC"]
    .into_iter()
    .map(|fourcc| {
      let len = written_record(&target, &fourcc).expect("the record").len() as u64;
      (TrackIndex::new(0), 0, fourcc, len)
    })
    .collect();
  assert_eq!(stated, read);
}

/// **Gate condition 7 — `avcC` reads back as its mirror counts it, of SPS
/// extensions**: H.264 of an Annex B configuration of its SPS, of profile
/// 100, its PPS and an SPS extension, which `avcC` writes after them
/// (`avc.c` 111–134). The record's payload, read from the file, is what the
/// write audit's mirror states (`records::avcc_written_len`).
#[cfg(feature = "test-support")]
#[test]
fn gate7_avcc_reads_back_as_its_mirror_counts_it() {
  let Some(corpus) = Corpus::new() else { return };
  #[rustfmt::skip]
  let high = generated(&corpus, "high-ip.mkv", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=25:duration=0.2",
    "-c:v", "libx264", "-profile:v", "high", "-pix_fmt", "yuv420p", "-bf", "0",
  ]);
  let (row, frames, sps, pps) = h264_fixture_of(&high);
  assert_eq!(sps[1], 100, "the premise: the High profile");
  let row = restated(
    &row,
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
    &start_coded(&[&sps, &pps, &[0x6D, 0x80]]),
    None,
    None,
  );
  let target = output(&corpus, "gate7-avcc.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, vec![row]);
  let stated = muxer.expected_records();
  for frame in &frames {
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
      "a frame",
    );
  }
  muxer.finish().expect("finished");
  let len = written_record(&target, b"avcC").expect("the record").len() as u64;
  assert_eq!(stated, vec![(TrackIndex::new(0), 0, *b"avcC", len)]);
}

/// **Gate condition 7 — `av1C` reads back as its mirror counts it, of two
/// metadata OBUs**: AV1 configured by OBUs, its sequence header and two
/// metadata OBUs, each written after the record's four bytes (`av1.c`
/// 478–495). The record's payload, read from the file, is what the write
/// audit's mirror states (`av1c_written_len`).
#[cfg(feature = "test-support")]
#[test]
fn gate7_av1c_reads_back_as_its_mirror_counts_it() {
  let Some(corpus) = Corpus::new() else { return };
  let (av1, frames, av1c) = unconfigured_av1(&corpus);
  let obus = [&av1c[4..], &av1_metadata_obu(200), &av1_metadata_obu(300)].concat();
  let table = table_of(&av1, TrackKind::Video)
    .into_iter()
    .map(|row| row.with_extradata(Some(bytes_of(&obus))))
    .collect();
  let target = output(&corpus, "gate7-av1c.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let stated = muxer.expected_records();
  for frame in &frames {
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
      "an AV1 frame",
    );
  }
  muxer.finish().expect("finished");
  let len = written_record(&target, b"av1C").expect("the record").len() as u64;
  assert_eq!(len, 4 + 13 + 200 + 300, "the premise: both OBUs written");
  assert_eq!(stated, vec![(TrackIndex::new(0), 0, *b"av1C", len)]);
}

/// **Gate condition 7 — DVD subtitles' palette reads back as its mirror
/// converts it, at the range's ends**: black, white, the primaries and
/// their mixes into MP4. The gate asks for colours `rgb_to_yuv` clips; none
/// of 8-bit channels is one — luma lies within 16 to 235, chroma within 16
/// to 239 — so the law takes the ends of the range, what can be shown (the
/// coordinator's word on condition 7). The `esds`'s decoder-specific
/// information, read from the file, is the sixteen colours the write
/// audit's mirror converts (`rgb_to_yuv`, `movenc.c` 7976–7988).
#[cfg(feature = "test-support")]
#[test]
fn gate7_the_dvd_palette_reads_back_as_its_mirror_converts_it() {
  let Some(corpus) = Corpus::new() else { return };
  let colours = [
    "000000", "ffffff", "ff0000", "00ff00", "0000ff", "ffff00", "00ffff", "ff00ff", "808080",
    "7f7f7f", "010101", "fefefe", "ff8000", "0080ff", "80ff00", "8000ff",
  ];
  let (row, cues) = dvd_fixture(
    &corpus,
    &format!("size: 720x480\npalette: {}\n", colours.join(", ")),
  );
  let target = output(&corpus, "gate7-dvd.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, vec![row]);
  let stated = muxer.expected_palettes();
  for cue in &cues {
    wrote(
      muxer.write_subtitle(SubtitleTrackPacket::new(TrackIndex::new(0), cue.clone())),
      "a cue",
    );
  }
  muxer.finish().expect("finished");
  let entries = written_entries(&target, 8);
  let (_, esds) = entries[0][0]
    .1
    .iter()
    .find(|(kind, _)| kind == b"esds")
    .expect("the esds");
  assert_eq!(esds[30], 5, "the decoder-specific information's tag");
  assert_eq!(&esds[31..35], &[0x80, 0x80, 0x80, 64], "its length");
  let read: [u8; 64] = esds[35..99].try_into().expect("64 bytes");
  assert_eq!(stated, vec![(TrackIndex::new(0), read)]);
}

/// **Gate condition 7 — the chapter track reads back as its mirror makes
/// it, of titles of different lengths** (`mov_create_chapter_track`,
/// `movenc.c` 7727–7815): an AAC track and three chapters, titled of 1, 0
/// and 31 bytes, into MP4. The chapter track's samples, read from the
/// file's last `trak` — each size, and each duration, the next start less
/// its own and the last's end less its start — are those the write audit's
/// mirror makes (the muxer's `chapter_track_samples`).
#[cfg(feature = "test-support")]
#[test]
fn gate7_the_chapter_track_reads_back_as_its_mirror_makes_it() {
  let Some(corpus) = Corpus::new() else { return };
  let aac = audio_file(&corpus, "gate7-chapters.mkv", "aac");
  let (table, packets) = whole_track(&aac, TrackKind::Audio);
  let chapters = [
    chapter_of(0, 0, 120, Some("a")),
    chapter_of(1, 120, 310, Some("")),
    chapter_of(2, 310, 455, Some("the third chapter's long title.")),
  ];
  let target = output(&corpus, "gate7-chapters.mp4");
  let mut muxer = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open")
  .0;
  let stated = muxer.expected_chapter_samples().to_vec();
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AAC frame",
    );
  }
  muxer.finish().expect("finished");
  let (runs, sizes) = written_tables(&target).pop().expect("the chapter track");
  let durations: Vec<u64> = runs
    .iter()
    .flat_map(|&(count, duration)| core::iter::repeat_n(u64::from(duration), count as usize))
    .collect();
  let made_durations: Vec<u64> = stated
    .iter()
    .zip(
      stated
        .iter()
        .skip(1)
        .map(|&(start, _, _)| start)
        .chain([stated[2].2]),
    )
    .map(|(&(start, _, _), next)| (next - start) as u64)
    .collect();
  let made_sizes: Vec<u32> = stated.iter().map(|&(_, bytes, _)| bytes as u32).collect();
  assert_eq!(
    made_sizes,
    vec![15, 14, 45],
    "the premise: the titles' bytes and 14"
  );
  assert_eq!((sizes, durations), (made_sizes, made_durations));
}

/// An R8 law's file: `config` of `codec` — its writer's mirror stopped at
/// the trust model's limit, the muxer refusing nothing — into MP4 over the
/// corpus's H.264 track recoded, its frames holding `frame`, finished:
/// `finish` answers `Ok`, the write audit claiming nothing of the record
/// (R8). Answers the record `record` as the file holds it.
fn r8_written(
  name: &str,
  codec: ffmpeg_next::ffi::AVCodecID,
  (config, frame): (&[u8], &[u8]),
  record: &[u8; 4],
) -> Option<Option<Vec<u8>>> {
  let corpus = Corpus::new()?;
  let (row, frames) = recoded_fixture(&corpus, frame);
  let row = restated(&row, codec, config, None, None);
  let target = output(&corpus, &format!("r8-{name}.mp4"));
  let mut muxer = muxer_into(&target, ContainerName::MP4, vec![row]);
  for frame in &frames {
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
      "a frame",
    );
  }
  muxer
    .finish()
    .unwrap_or_else(|fault| panic!("{name}: the trust stop judged: {fault:?}"));
  Some(written_record(&target, record))
}

/// **R8 — `hvcC` at its trust stop is judged not at all**, where
/// libavformat converts: an HEVC SPS of 65 short-term reference picture
/// sets, past the standard's 64, which the mirror of libavformat's writer
/// takes; FFmpeg refuses it and writes the `hvcC` empty (`hevc.c` 739–740),
/// success answered. `finish` answers `Ok`. The road is a track's left to
/// libavformat, taken here through the open's hook: the muxer's own
/// record refuses the SPS by name (L122).
///
/// PLANT P625: the predicate removed — the audit names the empty record.
#[cfg(feature = "test-support")]
#[test]
fn r8_an_hvcc_at_its_trust_stop_is_judged_not_at_all() {
  let Some(corpus) = Corpus::new() else { return };
  let config = start_coded(&[&hevc_vps(0, None), &hevc_sps(0, 0, 65, None), &hevc_pps()]);
  let slice = start_coded(&[&escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42])]);
  let (row, frames) = recoded_fixture(&corpus, &slice);
  let row = restated(
    &row,
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
    &config,
    None,
    None,
  );
  let target = output(&corpus, "r8-hvcc.mp4");
  let mut muxer = muxer_converting(&target, ContainerName::MP4, vec![row]);
  for frame in &frames {
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
      "a frame",
    );
  }
  muxer
    .finish()
    .unwrap_or_else(|fault| panic!("the trust stop judged: {fault:?}"));
  assert_eq!(
    written_record(&target, b"hvcC"),
    Some(Vec::new()),
    "the hvcC FFmpeg writes there, empty"
  );
}

/// An EVC SPS of the id `id`, its bit depths of 10.
fn evc_sps_of(id: u32) -> Vec<u8> {
  let syntax = Syntax::default()
    .ue(id)
    .u(1, 8)
    .u(51, 8)
    .u(0, 32)
    .u(0, 32)
    .ue(1)
    .ue(64)
    .ue(64)
    .ue(2)
    .ue(2)
    .u(0, 1);
  [&evc_header(24)[..], &syntax.rbsp()].concat()
}

/// **R8 — `evcC` at its trust stop is judged not at all**: an EVC SPS of
/// id 16, past the standard's 15, which the muxer takes; FFmpeg refuses it
/// and writes the `evcC` empty (`evc.c` 94–95), success answered. `finish`
/// answers `Ok`.
#[test]
fn r8_an_evcc_at_its_trust_stop_is_judged_not_at_all() {
  let pps = [&evc_header(25)[..], &[0x80]].concat();
  let config = length_prefixed_units(&[&evc_sps_of(16), &pps]);
  let frame = length_prefixed_units(&[&[&evc_header(1)[..], &[0x80]].concat()]);
  let Some(record) = r8_written(
    "evcc",
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_EVC,
    (&config, &frame),
    b"evcC",
  ) else {
    return;
  };
  assert_eq!(
    record,
    Some(Vec::new()),
    "the evcC FFmpeg writes there, empty"
  );
}

/// **R8 — `dvc1` at its trust stop is judged not at all**: a VC-1
/// sequence header of the main profile, which the muxer takes; FFmpeg's
/// `mov_write_dvc1_structs` refuses it and the sample entry is written of
/// no `dvc1` (`movenc.c` 1137–1141), success answered. `finish` answers
/// `Ok`. (`vvcC`'s stop, an SPS of eight sub-layers, is a unit law alone:
/// FFmpeg's parse of it writes past its arrays, `vvc.c` 146–150, 208–216,
/// which no law provokes.)
#[test]
fn r8_a_dvc1_at_its_trust_stop_is_judged_not_at_all() {
  let Some(record) = r8_written(
    "dvc1",
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VC1,
    (&[0, 0, 1, 0x0F, 0x48, 0x0A], &[0, 0, 1, 0x0D, 0x11]),
    b"dvc1",
  ) else {
    return;
  };
  assert_eq!(record, None, "no dvc1 written there");
}

// ---------------------------------------------------------------------------
//  AVIF audited (A13).
// ---------------------------------------------------------------------------

/// An AV1 temporal unit of a payload past 100 KB: the corpus's temporal
/// unit, then seven metadata OBUs of 16 000 bytes each, which AVIF's
/// writer keeps (`ff_av1_filter_obus`, `av1.c` 89–122).
#[cfg(feature = "test-support")]
fn large_av1_unit(frame: &Video) -> Video {
  let mut bytes = frame.data().as_ref().to_vec();
  for _ in 0..7 {
    bytes.extend(av1_metadata_obu(16_000));
  }
  video_holding(frame, &bytes)
}

/// **L219 — A13a: AVIF's sample its buffer could not hold is named**
/// (`mov_write_single_packet`, `movenc.c` 6961–6981; `avif_write_trailer`,
/// 9189–9198). In a process of its own: a still AVIF of one frame of more
/// than 100 KB, written whole, then again with libavutil's allocations
/// capped at 100 000 bytes around libavformat's take of the packet alone
/// (the base's write hook, the design gate's condition 5). The cap's
/// derivation: the packet's write opens the samples' dynamic buffer (about
/// 1.4 KB) and grows it, 1 024 bytes a flush, through 88 712 bytes, then
/// allocates the track's sample index of 1 024 entries of 72 bytes (73 728;
/// 7235–7243), each under the cap; the buffer's growth to 133 069
/// (`dyn_buf_write`, `aviobuf.c` 1280–1304) is refused, the buffer keeps
/// its error and writes nothing more, and the packet's write answers
/// success. Uncapped, the trailer's `avio_get_dyn_buf` answers 0 bytes: an
/// `mdat` of no sample. Named: the media data, 0 bytes against the
/// frame's.
#[cfg(feature = "test-support")]
#[test]
fn l219_avifs_sample_its_buffer_could_not_hold_is_named() {
  in_its_own_process("l219_in_a_process_of_its_own");
}

/// L219's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l219_in_a_process_of_its_own() {
  if !alone_for("l219_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  let write = |name: &str, capped: bool| {
    let (table, frames) = first_track(&av1, TrackKind::Video, 1);
    let frame = large_av1_unit(&video_of(&frames[0]));
    let mut hooks = mediaencode_ffmpeg::mux::OpenHooks::default();
    if capped {
      hooks = hooks.with_packets(|before| if before { cap(100_000) } else { uncap() });
    }
    let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
      File::create(output(&corpus, name)).expect("create"),
      ContainerName::new("avif"),
      table,
      &[],
      MuxOptions::new(),
      hooks,
    )
    .expect("open");
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame)),
      "the frame",
    );
    muxer.finish()
  };
  write("l219.avif", false).expect("whole");
  let bytes = std::fs::read(output(&corpus, "l219.avif")).expect("the file");
  let (_, _, size) = box_in(&bytes, (0, bytes.len()), b"mdat").expect("the mdat");
  let payload = size - 8;
  assert!(payload > 100_000, "the premise: {payload} bytes");
  let fault = write("l219-capped.avif", true).expect_err("the sample lost, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((None, WrittenPart::MediaData, Finding::Length(0, payload)))
  );
}

/// **L220 — A13b: an animated AVIF's chunk offsets moved by its `moov`'s
/// measure are named** (`get_moov_size`, `movenc.c` 8905–8916;
/// `avif_write_trailer`, 9179–9181). In a process of its own: an animated
/// AVIF of the corpus's ten frames, 270 bytes in all — held in the samples'
/// dynamic buffer's own 1 024 bytes, so that its close allocates nothing —
/// with libavutil's allocations capped at 1 000 bytes before `finish`. The
/// cap's derivation: the trailer's largest allocation under it is the
/// `stts`'s entries, 8 bytes a sample (80); `get_moov_size`'s null buffer
/// opens of `FFIOContext`, `DynBuffer` and 1 024 bytes in one allocation,
/// refused, and its error is taken as the `moov`'s size: every chunk's
/// offset moved by it. Named: track 0's chunk offsets, its first against
/// the payload's first byte.
#[test]
fn l220_an_animated_avifs_moved_chunk_offsets_are_named() {
  in_its_own_process("l220_in_a_process_of_its_own");
}

/// L220's body, alone in its process.
#[test]
fn l220_in_a_process_of_its_own() {
  if !alone_for("l220_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  let (table, frames) = whole_track(&av1, TrackKind::Video);
  let target = output(&corpus, "l220.avif");
  let mut muxer = muxer_into(&target, ContainerName::new("avif"), table);
  for frame in &frames {
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(frame))),
      "a frame",
    );
  }
  cap(1_000);
  let finished = muxer.finish();
  uncap();
  let fault = finished.expect_err("the chunk offsets moved, not passed");
  let bytes = std::fs::read(&target).expect("the file");
  let (_, _, size) = box_in(&bytes, (0, bytes.len()), b"mdat").expect("the mdat");
  let start = bytes.len() as u64 - size + 8;
  let (moov, moov_end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("the moov");
  let (trak, trak_end, _) = box_in(&bytes, (moov, moov_end), b"trak").expect("a trak");
  let (mdia, mdia_end, _) = box_in(&bytes, (trak, trak_end), b"mdia").expect("mdia");
  let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
  let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
  let (stco, _, _) = box_in(&bytes, (stbl, stbl_end), b"stco").expect("stco");
  let first = u64::from(u32::from_be_bytes(
    bytes[stco + 8..stco + 12].try_into().expect("a word"),
  ));
  assert_ne!(first, start, "the premise: the offset moved");
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::ChunkOffsets,
      Finding::Value(first, start)
    ))
  );
}

/// The payload of the `av1C` AVIF's `meta` holds among its first item's
/// properties, in `path` (`mov_write_iprp_tag`, `movenc.c` 3796–3840).
#[cfg(feature = "test-support")]
fn avif_item_av1c(path: &Path) -> Option<Vec<u8>> {
  let bytes = std::fs::read(path).expect("the file");
  let (meta, meta_end, _) = box_in(&bytes, (0, bytes.len()), b"meta")?;
  let (iprp, iprp_end, _) = box_in(&bytes, (meta + 4, meta_end), b"iprp")?;
  let (ipco, ipco_end, _) = box_in(&bytes, (iprp, iprp_end), b"ipco")?;
  let (av1c, av1c_end, _) = box_in(&bytes, (ipco, ipco_end), b"av1C")?;
  Some(bytes[av1c..av1c_end].to_vec())
}

/// **Gate condition 7 — AVIF's `av1C` reads back as its mirror counts it,
/// of no sequence header**: AV1 configured by OBUs, its sequence header
/// and a metadata OBU of 200 bytes, into a still AVIF, whose writer leaves
/// the sequence header out (`mov_write_av1c_tag`, `movenc.c` 1572–1581).
/// The item's record, read from the file, is what the write audit's mirror
/// states (`av1c_written_len` of no sequence header): 4 + 200.
#[cfg(feature = "test-support")]
#[test]
fn gate7_avifs_av1c_reads_back_as_its_mirror_counts_it() {
  let Some(corpus) = Corpus::new() else { return };
  let (av1, frames, av1c) = unconfigured_av1(&corpus);
  let obus = [&av1c[4..], &av1_metadata_obu(200)].concat();
  let table = table_of(&av1, TrackKind::Video)
    .into_iter()
    .map(|row| row.with_extradata(Some(bytes_of(&obus))))
    .collect();
  let target = output(&corpus, "gate7-avif.avif");
  let mut muxer = muxer_into(&target, ContainerName::new("avif"), table);
  let stated = muxer.expected_records();
  wrote(
    muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frames[0].clone())),
    "the frame",
  );
  muxer.finish().expect("finished");
  let len = avif_item_av1c(&target).expect("the item's av1C").len() as u64;
  assert_eq!(
    len,
    4 + 200,
    "the premise: the metadata written, no sequence header"
  );
  assert_eq!(stated, vec![(TrackIndex::new(0), 0, *b"av1C", len)]);
}

// ---------------------------------------------------------------------------
//  R2: Opus's roll distance past 32, refused by name.
// ---------------------------------------------------------------------------

/// MP4 of the corpus's Opus track, its packets the first frame's bytes,
/// `count` of them `spacing` ticks of 48 kHz apart, each lasting that;
/// answers the muxer and the packets.
fn opus_every(
  corpus: &Corpus,
  name: &str,
  spacing: i64,
  count: usize,
) -> (
  FfmpegOwnedMuxer<File>,
  Vec<AudioTrackPacket<Ffmpeg, FfmpegBytes>>,
) {
  let (table, packets) = first_track(&opus_mkv(corpus), TrackKind::Audio, 1);
  let frame = audio_of(&packets[0]);
  let packets = (0..count)
    .map(|index| audio_ticks(&frame, index as i64 * spacing, spacing))
    .collect();
  (
    muxer_into(&output(corpus, name), ContainerName::MP4, table),
    packets,
  )
}

/// **R2 — Opus's first sample past a roll distance of 32 is refused by
/// name** (the coordinator's ruling on the write audit's F4;
/// `mov_preroll_write_stbl_atoms`, `movenc.c` 3330–3351, its answer dropped
/// at 3436): MP4 counts each Opus sample's roll distance, the samples
/// before it whose durations reach 80 ms — 3 840 ticks at 48 kHz — and
/// past 32 writes no roll group of the track at all. Packets 100 ticks
/// apart: the first 39 taken, every one before them reaching less than
/// 80 ms, a distance of none; the 40th, of a distance of 39, refused by
/// name (`PayloadRule::RollDistance`), handed back untouched; the file
/// finished whole.
///
/// PLANT P628: the window of 31 samples, not 32.
#[test]
fn r2_opus_past_a_roll_distance_of_32_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };
  let (mut muxer, packets) = opus_every(&corpus, "r2-past.mp4", 100, 40);
  for packet in &packets[..39] {
    wrote(
      muxer.write_audio(packet.clone()),
      "a packet within the roll",
    );
  }
  let past = packets[39].clone();
  let (refusal, back) = by_container(refusing!(muxer.write_audio(past.clone())));
  assert_eq!(refusal, payload(PayloadRule::RollDistance), "the 40th");
  untouched!(past, back);
  muxer.finish().expect("finished");
}

/// **R2 — a timeline of a roll distance of exactly 32 is taken, its roll
/// groups written**: Opus packets of 2.5 ms, 120 ticks apart — 32 of them
/// make 80 ms — every packet taken; the file's `sgpd` holds one group of a
/// roll distance of −32, and its `sbgp` the runs movenc makes: the first 32
/// samples of none, then the rest of group 1 (3352–3358, 3374–3396), read
/// back from the file.
#[test]
fn r2_a_roll_distance_of_exactly_32_is_taken() {
  let Some(corpus) = Corpus::new() else { return };
  let (mut muxer, packets) = opus_every(&corpus, "r2-32.mp4", 120, 40);
  for packet in &packets {
    wrote(muxer.write_audio(packet.clone()), "a packet");
  }
  muxer.finish().expect("finished");
  let bytes = std::fs::read(output(&corpus, "r2-32.mp4")).expect("the file");
  let (moov, moov_end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("moov");
  let (trak, trak_end, _) = box_in(&bytes, (moov, moov_end), b"trak").expect("trak");
  let (mdia, mdia_end, _) = box_in(&bytes, (trak, trak_end), b"mdia").expect("mdia");
  let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
  let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
  let (sgpd, sgpd_end, _) = box_in(&bytes, (stbl, stbl_end), b"sgpd").expect("sgpd");
  let (sbgp, sbgp_end, _) = box_in(&bytes, (stbl, stbl_end), b"sbgp").expect("sbgp");
  let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("a word"));
  // `sgpd`: version and flags, `roll`, the default length, the count, then
  // each group's distance negated in 16 bits.
  assert_eq!(&bytes[sgpd + 4..sgpd + 8], b"roll");
  assert_eq!(word(sgpd + 12), 1, "one group");
  assert_eq!(
    &bytes[sgpd + 16..sgpd_end],
    &(-32_i16).to_be_bytes(),
    "of a distance of 32"
  );
  // `sbgp`: version and flags, `roll`, the count, then each run.
  assert_eq!(word(sbgp + 8), 2, "two runs");
  let runs: Vec<(u32, u32)> = (0..2)
    .map(|run| (word(sbgp + 12 + 8 * run), word(sbgp + 16 + 8 * run)))
    .collect();
  assert_eq!(runs, vec![(32, 0), (8, 1)]);
  assert_eq!(sbgp + 12 + 16, sbgp_end, "nothing after them");
}

// ---------------------------------------------------------------------------
//  The protection headers, the user data and the roll groups audited (A1,
//  A6, A7, A3).
// ---------------------------------------------------------------------------

/// The first `trak`'s roll groups FFmpeg wrote into `path`: `sgpd`'s
/// distances as written, negated, and `sbgp`'s runs, each its samples and
/// its group's index; empty where the box is not written
/// (`mov_preroll_write_stbl_atoms`, `movenc.c` 3373–3396).
#[cfg(feature = "test-support")]
fn written_rolls(path: &Path) -> (Vec<i16>, Vec<(u32, u32)>) {
  let bytes = std::fs::read(path).expect("the file");
  let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("a word"));
  let (moov, moov_end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("moov");
  let (trak, trak_end, _) = box_in(&bytes, (moov, moov_end), b"trak").expect("trak");
  let (mdia, mdia_end, _) = box_in(&bytes, (trak, trak_end), b"mdia").expect("mdia");
  let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
  let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
  let distances = box_in(&bytes, (stbl, stbl_end), b"sgpd").map_or_else(Vec::new, |(sgpd, ..)| {
    (0..word(sgpd + 12) as usize)
      .map(|at| i16::from_be_bytes([bytes[sgpd + 16 + 2 * at], bytes[sgpd + 17 + 2 * at]]))
      .collect()
  });
  let runs = box_in(&bytes, (stbl, stbl_end), b"sbgp").map_or_else(Vec::new, |(sbgp, ..)| {
    (0..word(sbgp + 8) as usize)
      .map(|at| (word(sbgp + 12 + 8 * at), word(sbgp + 16 + 8 * at)))
      .collect()
  });
  (distances, runs)
}

/// The first `count` AAC frames of three minutes' AAC into MP4 at `name`,
/// the track's row as `edit` makes it: the muxer, and the frames written.
fn aac_written(
  corpus: &Corpus,
  name: &str,
  count: usize,
  edit: impl Fn(Described) -> Described,
) -> FfmpegOwnedMuxer<File> {
  let (table, packets) = first_track(&long_aac(corpus), TrackKind::Audio, count);
  assert_eq!(packets.len(), count, "the premise: {count} frames");
  let mut muxer = muxer_into(
    &output(corpus, name),
    ContainerName::MP4,
    table.into_iter().map(edit).collect(),
  );
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AAC frame",
    );
  }
  muxer
}

/// **L225 — A1: a `pssh` movenc leaves out is named, the file not passed**
/// (findit-studio/mediaio#95). In a process of its own: 50 AAC frames into
/// MP4, the track's ticket carrying one encryption initialization of no key
/// id and 102 400 bytes of data, then libavutil's allocations capped at
/// 51 200 bytes before `finish`. At the trailer movenc parses the side data
/// again and copies its data, past the cap: the parse answers none, and no
/// `pssh` is written, success answered (`av_encryption_init_info_alloc`,
/// `libavutil/encryption_info.c` 193; 264–268; `mov_write_pssh_tag`,
/// `movenc.c` 5184). The trailer's other allocations stay under the cap:
/// `stts`'s entries, 8 bytes a sample (400), AAC's roll groups', 12 (600),
/// each `udta`'s dynamic buffer, one block of its I/O context, its state
/// and 1 024 bytes (`aviobuf.c` 1344–1362), and the parse's own info and
/// system id. Named: the protection headers, by their count — none of one.
#[cfg(feature = "test-support")]
#[test]
fn l225_a_pssh_movenc_leaves_out_is_named() {
  in_its_own_process("l225_in_a_process_of_its_own");
}

/// L225's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l225_in_a_process_of_its_own() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  if !alone_for("l225_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let init = encryption_init_info(&[(16, 0, 16, 102_400)]);
  let muxer = aac_written(&corpus, "l225.mp4", 50, |row| {
    with_coded(row, T::AV_PKT_DATA_ENCRYPTION_INIT_INFO, &init)
  });
  assert_eq!(
    muxer.expected_protection(),
    (1, 12 + 16 + 102_400),
    "the premise: one pssh, its payload past the cap"
  );
  cap(51_200);
  let finished = muxer.finish();
  uncap();
  let fault = finished.expect_err("the pssh left out, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((None, WrittenPart::ProtectionHeaders, Finding::Count(0, 1)))
  );
}

/// **L231 — A7: a movie `udta` movenc leaves out is named, the file not
/// passed** (findit-studio/mediaio#95). In a process of its own: 50 AAC
/// frames into MP4, of no role, then libavutil's allocations capped at
/// 1 000 bytes before `finish`. At the trailer movenc opens the movie
/// `udta`'s dynamic buffer — one block of its I/O context, its state and
/// 1 024 bytes of buffer (`url_open_dyn_buf_internal`, `aviobuf.c`
/// 1344–1362) — past the cap: the open's failure is returned and discarded
/// (`mov_write_udta_tag`, `movenc.c` 5072–5074; 5448), and the `moov` holds
/// no `udta`, its iTunes metadata lost. The track's `udta`, of no role, is
/// none either way; `stts`'s 400 bytes and AAC's roll groups' 600 stay
/// under the cap. Named: the movie's user data, omitted.
#[test]
fn l231_a_movie_udta_movenc_leaves_out_is_named() {
  in_its_own_process("l231_in_a_process_of_its_own");
}

/// L231's body, alone in its process.
#[test]
fn l231_in_a_process_of_its_own() {
  if !alone_for("l231_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let muxer = aac_written(&corpus, "l231.mp4", 50, |row| row);
  cap(1_000);
  let finished = muxer.finish();
  uncap();
  let fault = finished.expect_err("the udta left out, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((None, WrittenPart::MovieUserData, Finding::Omitted))
  );
}

/// **L232 — A6: a track `udta` movenc leaves out is named, before the
/// movie's** (findit-studio/mediaio#95). In a process of its own: L231's
/// file, its AAC track of the captions disposition, which MP4 writes as the
/// DASH role `caption` in a `kind` box of the track's `udta`
/// (`mov_write_track_kinds`, `movenc.c` 4338–4356; `isom.c` 450–452), the
/// same cap: the track's dynamic buffer refused first, its open's failure
/// returned and discarded (4369–4371; 4441), the `trak` written without its
/// `udta`, the role lost; the movie's after it, lost as L231's. Named: the
/// track's user data, omitted — the track's part before the movie's.
#[test]
fn l232_a_track_udta_movenc_leaves_out_is_named() {
  in_its_own_process("l232_in_a_process_of_its_own");
}

/// L232's body, alone in its process.
#[test]
fn l232_in_a_process_of_its_own() {
  if !alone_for("l232_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let muxer = aac_written(&corpus, "l232.mp4", 50, |row| {
    let disposition = row.disposition();
    row.with_disposition(disposition | TrackDisposition::CAPTIONS)
  });
  cap(1_000);
  let finished = muxer.finish();
  uncap();
  let fault = finished.expect_err("the track's udta left out, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::TrackUserData,
      Finding::Omitted
    ))
  );
}

/// **L233 — A3: roll groups movenc leaves out are named**
/// (findit-studio/mediaio#95). In a process of its own: 200 AAC frames into
/// MP4, then libavutil's allocations capped at 2 000 bytes before
/// `finish`. At the trailer movenc allocates the roll groups' entries, 12
/// bytes a sample — 2 400, past the cap — and writes neither `sgpd` nor
/// `sbgp`, its answer dropped (`mov_preroll_write_stbl_atoms`, `movenc.c`
/// 3326–3328; 3436): seeking the track decodes it with no preroll. `stts`'s
/// entries, 1 600 bytes, stay under the cap; each `udta`'s dynamic buffer,
/// under it or not, is named after the track's groups. Named: track 0's
/// roll groups, omitted.
#[test]
fn l233_roll_groups_movenc_leaves_out_are_named() {
  in_its_own_process("l233_in_a_process_of_its_own");
}

/// L233's body, alone in its process.
#[test]
fn l233_in_a_process_of_its_own() {
  if !alone_for("l233_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let muxer = aac_written(&corpus, "l233.mp4", 200, |row| row);
  cap(2_000);
  let finished = muxer.finish();
  uncap();
  let fault = finished.expect_err("the roll groups left out, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::RollGroups,
      Finding::Omitted
    ))
  );
}

/// **A3 — Opus's roll groups as movenc counts them, each new run its own
/// group** (findit-studio/mediaio#95; `mov_preroll_write_stbl_atoms`,
/// `movenc.c` 3330–3396): 30 Opus packets into MP4, decoded at steps of
/// 960 ticks (nine), 1 280 (ten), then 960 (ten), each lasting its step —
/// 3 840 ticks reached by four steps of 960 or three of 1 280 — so that
/// their distances run none four times, 4 eight times, 3 eight and 4 ten,
/// the last run's 4 a group of its own beside the first's (3352–3358):
/// every packet taken, the muxer's mirror counting three groups and four
/// runs; `finish` `Ok`, the audit agreeing; the file's `sgpd` holding −4,
/// −3 and −4, its `sbgp` the runs (4, 0), (8, 1), (8, 2) and (10, 3), read
/// back.
///
/// PLANT P616: a run of a distance seen before keeps its first group's
/// index.
#[cfg(feature = "test-support")]
#[test]
fn a3_opus_roll_groups_each_new_run_its_own_group() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, packets) = first_track(&opus_mkv(&corpus), TrackKind::Audio, 1);
  let frame = audio_of(&packets[0]);
  let target = output(&corpus, "a3-opus.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let mut dts = 0;
  for step in [960; 9].into_iter().chain([1_280; 10]).chain([960; 11]) {
    wrote(
      muxer.write_audio(audio_ticks(&frame, dts, step)),
      "a packet",
    );
    dts += step;
  }
  // The mirror's count, read before `finish`, which the audit judges
  // first.
  let mirrored = muxer.expected_roll_groups();
  muxer.finish().expect("finished");
  assert_eq!(mirrored, vec![(TrackIndex::new(0), 3, 4)]);
  assert_eq!(
    written_rolls(&target),
    (vec![-4, -3, -4], vec![(4, 0), (8, 1), (8, 2), (10, 3)])
  );
}

/// **Gate condition 7 — Opus's roll groups' mirror against the bytes
/// FFmpeg wrote, at a distance of exactly 32 and a run of none at the
/// start** (`mov_preroll_write_stbl_atoms`, `movenc.c` 3330–3396): R2's
/// timeline of 2.5 ms packets, 120 ticks apart: the muxer's mirror counts
/// one group and two runs, as the file's `sgpd` and `sbgp` read back hold
/// them — −32, and (32, 0), (8, 1).
#[cfg(feature = "test-support")]
#[test]
fn gate7_opus_roll_groups_read_back_as_their_mirror_counts_them() {
  let Some(corpus) = Corpus::new() else { return };
  let (mut muxer, packets) = opus_every(&corpus, "gate7-opus.mp4", 120, 40);
  for packet in &packets {
    wrote(muxer.write_audio(packet.clone()), "a packet");
  }
  let mirrored = muxer.expected_roll_groups();
  muxer.finish().expect("finished");
  assert_eq!(mirrored, vec![(TrackIndex::new(0), 1, 2)]);
  assert_eq!(
    written_rolls(&output(&corpus, "gate7-opus.mp4")),
    (vec![-32], vec![(32, 0), (8, 1)])
  );
}

/// **Gate condition 7 — the movie `udta`'s mirror against the bytes
/// FFmpeg wrote, of two covers and 300 chapters** (`udta_bytes`;
/// `mov_write_udta_tag`, `movenc.c` 5066–5122; `mov_write_chpl_tag`,
/// 5040–5064): an MP3's cover twice and 300 chapters whose titles run 0,
/// 1, 255 and 300 bytes in turn — the Nero list cut at 255 chapters and
/// each title at 255 bytes — into MP4: the muxer's count of the `udta`'s
/// payload equals the `udta` FFmpeg wrote, read back from the file, less
/// its 8 bytes; `finish` `Ok`, the audit agreeing.
#[cfg(feature = "test-support")]
#[test]
fn gate7_the_movie_udta_reads_back_as_its_mirror_counts_it() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, packets) = two_covers(&corpus.cover_art_mp3());
  let (long, longer) = ("t".repeat(255), "u".repeat(300));
  let titles = ["", "a", long.as_str(), longer.as_str()];
  let chapters: Vec<Chapter<Ffmpeg>> = (0..300)
    .map(|index| {
      chapter_of(
        index,
        index * 10,
        index * 10 + 10,
        Some(titles[index as usize % 4]),
      )
    })
    .collect();
  let target = output(&corpus, "gate7-udta.mp4");
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open");
  let counted = muxer.expected_movie_user_data().expect("MP4's, exact");
  for packet in packets {
    muxer
      .write_packet(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("finished");
  assert_eq!(written_udta(&target) - 8, counted);
}

/// **Gate condition 7 — the `pssh` boxes' mirror against the bytes FFmpeg
/// wrote, of two streams carrying the same side data and an initialization
/// of no key ids and no data** (`pssh_written`; `mov_write_pssh_tag`,
/// `movenc.c` 5175–5210; 5449–5451): H.264 and AAC into MP4, each track's
/// ticket carrying three initializations — one key id of 16 bytes and 64
/// of data, none and none (skipped, 5190), none and 32 of data: the
/// muxer's count, four boxes, and their payloads' bytes equal the `pssh`
/// boxes read back from the `moov`; `finish` `Ok`, the audit agreeing.
#[cfg(feature = "test-support")]
#[test]
fn gate7_the_pssh_boxes_read_back_as_their_mirror_counts_them() {
  use ffmpeg_next::ffi::AVPacketSideDataType as T;
  let Some(corpus) = Corpus::new() else { return };
  let init = encryption_init_info(&[(16, 1, 16, 64), (16, 0, 16, 0), (16, 0, 16, 32)]);
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  let target = output(&corpus, "gate7-pssh.mp4");
  let table: Vec<Described> = whole_table(&h264)
    .into_iter()
    .map(|row| with_coded(row, T::AV_PKT_DATA_ENCRYPTION_INIT_INFO, &init))
    .collect();
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  let counted = muxer.expected_protection();
  let mut demuxer = FfmpegOwnedDemuxer::open(&h264).expect("open");
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    muxer
      .write_packet(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  muxer.finish().expect("finished");
  let bytes = std::fs::read(&target).expect("the file");
  let (body, end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("a moov");
  let boxes: Vec<u64> = boxes_of(&bytes, body, end)
    .into_iter()
    .filter(|(kind, _, _)| kind == b"pssh")
    .map(|(_, _, size)| size - 8)
    .collect();
  assert_eq!(boxes, [108, 60, 108, 60], "two streams' two boxes each");
  assert_eq!(counted, (4, boxes.iter().sum::<u64>()));
}

// ---------------------------------------------------------------------------
//  The MOV family's sync and dependency flags audited (the flags).
// ---------------------------------------------------------------------------

/// The first `trak`'s flag tables FFmpeg wrote into `path`: `stss`'s sample
/// indices and `sdtp`'s bytes, each empty where the box is not written
/// (`mov_write_stss_tag`, `mov_write_sdtp_tag`, `movenc.c` 292–336).
fn written_flags(path: &Path) -> (Vec<u32>, Vec<u8>) {
  let bytes = std::fs::read(path).expect("the file");
  let word = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().expect("a word"));
  let (moov, moov_end, _) = box_in(&bytes, (0, bytes.len()), b"moov").expect("moov");
  let (trak, trak_end, _) = box_in(&bytes, (moov, moov_end), b"trak").expect("trak");
  let (mdia, mdia_end, _) = box_in(&bytes, (trak, trak_end), b"mdia").expect("mdia");
  let (minf, minf_end, _) = box_in(&bytes, (mdia, mdia_end), b"minf").expect("minf");
  let (stbl, stbl_end, _) = box_in(&bytes, (minf, minf_end), b"stbl").expect("stbl");
  let sync = box_in(&bytes, (stbl, stbl_end), b"stss").map_or_else(Vec::new, |(body, end, _)| {
    (body + 8..end).step_by(4).map(word).collect()
  });
  let dependencies = box_in(&bytes, (stbl, stbl_end), b"sdtp")
    .map_or_else(Vec::new, |(body, end, _)| bytes[body + 4..end].to_vec());
  (sync, dependencies)
}

/// **L239 — the flags: an `stss` entry FFmpeg wrote otherwise is named**
/// (findit-studio/mediaio#95; `mov_write_stss_tag`, `movenc.c` 292–313):
/// H.264 of a key frame every 25, AAC beside it, into MP4, the write plant
/// raising the first `stss` entry's last byte by one as the sink takes it
/// — a sync sample's index moved, its count kept — and `finish` fails:
/// track 0's sync samples, by their content.
#[cfg(feature = "test-support")]
#[test]
fn l239_an_stss_entry_written_otherwise_is_named() {
  let Some(corpus) = Corpus::new() else { return };
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
    File::create(output(&corpus, "l239.mp4")).expect("create"),
    ContainerName::MP4,
    whole_table(&h264),
    &[],
    MuxOptions::new(),
    mediaencode_ffmpeg::mux::OpenHooks::default().with_plant(planting(
      *b"stss",
      Some(0),
      12,
      |byte| byte.wrapping_add(1),
    )),
  )
  .expect("open");
  let mut demuxer = FfmpegOwnedDemuxer::open(&h264).expect("open");
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    muxer
      .write_packet(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("a packet");
  }
  let fault = muxer.finish().expect_err("an stss entry moved, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::SyncSamples,
      Finding::Content
    ))
  );
}

/// **The flags: `stss` and `sdtp` as the mirror counts them, read back**
/// (`mov_write_stss_tag`, `mov_write_sdtp_tag`, `movenc.c` 292–336;
/// 3412–3420): twelve frames of the corpus's H.264 into MP4, the first and
/// the seventh marked key frames, every third marked disposable — the
/// flags movenc takes as the packets reach it (7344–7363). `finish` `Ok`,
/// the audit agreeing; the file's `stss` lists the first and seventh
/// samples, and its `sdtp` holds each sample's byte: 0x20 of a key frame,
/// 0x10 of another, 0x08 beside it of a disposable one.
#[test]
fn the_flags_read_back_as_their_mirror_counts_them() {
  let Some(corpus) = Corpus::new() else { return };
  let h264 = h264_aac(&corpus, "h264-aac.mp4");
  let (table, frames) = first_track(&h264, TrackKind::Video, 12);
  let target = output(&corpus, "flags.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  let mut expected = Vec::new();
  for (index, frame) in frames.iter().enumerate() {
    let (key, disposable) = (index % 6 == 0, index % 3 == 2);
    let mut flags = PacketFlags::empty();
    if key {
      flags |= PacketFlags::KEY;
    }
    if disposable {
      flags |= PacketFlags::DISPOSABLE;
    }
    let at = index as i64 * 40;
    wrote(
      muxer.write_video(video_at(&video_of(frame).with_flags(flags), Some(at), at)),
      "a frame",
    );
    expected.push(if key { 0x20 } else { 0x10 } | if disposable { 0x08 } else { 0 });
  }
  muxer.finish().expect("finished, the audit agreeing");
  assert_eq!(written_flags(&target), (vec![1, 7], expected));
}

// ---------------------------------------------------------------------------
//  FLV audited (A22, A26; R10, R11, R12).
// ---------------------------------------------------------------------------

/// Each tag of the FLV file at `path` past its header and pre-tags: its
/// offset, its type, and its data.
fn flv_tags(path: &Path) -> Vec<(usize, u8, Vec<u8>)> {
  let bytes = std::fs::read(path).expect("the file");
  let mut at = 13;
  while bytes.get(at..at + 15) == Some(&[8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11][..]) {
    at += 15;
  }
  let mut tags = Vec::new();
  while at + 11 <= bytes.len() {
    let size = u32::from_be_bytes([0, bytes[at + 1], bytes[at + 2], bytes[at + 3]]) as usize;
    let data = at + 11;
    let end = (data + size).min(bytes.len());
    tags.push((at, bytes[at], bytes[data..end].to_vec()));
    at = data + size + 4;
  }
  tags
}

/// The sequence starts among an FLV file's video tags: each its data.
fn flv_sequence_starts(path: &Path) -> Vec<Vec<u8>> {
  flv_tags(path)
    .into_iter()
    .filter(|(_, kind, data)| {
      *kind == 9
        && match data.first() {
          // The extended header's packet type, or legacy H.264's.
          Some(first) if first & 0x80 != 0 => first & 0x0F == 0,
          Some(_) => data.get(1) == Some(&0),
          None => false,
        }
    })
    .map(|(_, _, data)| data)
    .collect()
}

/// **L234 — A22: a sequence header FLV writes of no record is named**
/// (findit-studio/mediaio#95). In a process of its own: HEVC of the
/// corpus's Annex B configuration into FLV, libavutil's allocations capped
/// at 1 000 bytes around `write_header` (the header hook). Derivation: the
/// header's other allocations stay under it — the context's tables of a
/// stream, its dictionary's entries; `ff_isom_write_hvcc`'s Annex B rewrite
/// opens a dynamic buffer of one block — its I/O context, its state and
/// 1 024 bytes (`aviobuf.c` 1344–1362) — past it, refused, its failure
/// ignored (`flvenc.c` 886–899): the sequence header written of no record.
/// Named: track 0's configuration, its record 0 bytes against the `hvcC`
/// its uncapped twin writes.
///
/// The road is libavformat's own conversion, which a track left to it
/// takes still, taken here through the open's hook. **The muxer's own
/// record retires it** (findit-studio/mediaio#94): made before the header,
/// it is a record FLV's writer opens no buffer over, and under the same
/// cap the file finishes — the file libavformat's conversion writes
/// uncapped, byte for byte.
#[cfg(feature = "test-support")]
#[test]
fn l234_a_sequence_header_flv_writes_of_no_record_is_named() {
  in_its_own_process("l234_in_a_process_of_its_own");
}

/// L234's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l234_in_a_process_of_its_own() {
  if !alone_for("l234_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let hevc = hevc_annexb(&corpus);
  let write = |name: &str, capped: bool, converting: bool| {
    let (table, packets) = first_track(&hevc, TrackKind::Video, 2);
    // The row restated to name its matrix, which FLV states (L143).
    let config = stream_extradata_of(&table[0]);
    let table = vec![restated(
      &table[0],
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
      &config,
      None,
      None,
    )];
    let mut hooks = mediaencode_ffmpeg::mux::OpenHooks::default();
    if converting {
      hooks = hooks.with_ffmpeg_conversion();
    }
    if capped {
      hooks = hooks.with_header(|before| if before { cap(1_000) } else { uncap() });
    }
    let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
      File::create(output(&corpus, name)).expect("create"),
      ContainerName::new("flv"),
      table,
      &[],
      MuxOptions::new(),
      hooks,
    )
    .expect("open");
    for packet in &packets {
      wrote(
        muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), video_of(packet))),
        "an HEVC frame",
      );
    }
    muxer.finish()
  };
  write("l234-twin.flv", false, true).expect("the twin, finished");
  let record = flv_sequence_starts(&output(&corpus, "l234-twin.flv"))[0].len() as u64 - 5;
  assert!(record > 0, "the premise: an hvcC");
  let fault = write("l234.flv", true, true).expect_err("the record left out, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::Configuration(0),
      Finding::Length(0, record)
    ))
  );
  // The muxer's own record, under the same cap: finished, and the file
  // libavformat's conversion writes uncapped.
  write("l234-own.flv", true, false).expect("the muxer's own record, finished under the cap");
  assert!(
    std::fs::read(output(&corpus, "l234-own.flv")).expect("the file")
      == std::fs::read(output(&corpus, "l234-twin.flv")).expect("the file"),
    "the muxer's own record writes the file libavformat's conversion does"
  );
}

/// **L235 — A26: a tag FLV writes of a rewrite that failed is named, the
/// file unfollowed past it** (findit-studio/mediaio#95). In a process of
/// its own: H.264 of an Annex B configuration into FLV, its first frame
/// grown past 4 KiB by filler units, libavutil's allocations capped at
/// 2 000 bytes around that packet's take (the write hook). Derivation: the
/// rewrite's dynamic buffer opens — one block, its context, state and
/// 1 024 bytes — and grows to 1 024 under it; its next growth, to 2 306,
/// past it, refused; its close then answers −64 bytes and no buffer, which
/// FLV writes as a tag of a data size of 0xFFFFC5, its five flag bytes and
/// none of the frame (`flvenc.c` 1318–1355, 1452–1454; `nal.c` 133–144).
/// Named: the file's structure, the walk ending inside that tag, at its
/// offset.
///
/// The road is libavformat's own rewrite, which a track left to it takes
/// still, taken here through the open's hook. **The muxer's own rewrite
/// retires it** (findit-studio/mediaio#94): the packet libavformat is
/// handed is the rewritten one, made before the cap, and FLV rewrites
/// nothing of it — under the same cap the file finishes, and is the file
/// libavformat's rewrite writes uncapped, byte for byte.
#[cfg(feature = "test-support")]
#[test]
fn l235_a_tag_of_a_failed_rewrite_is_named() {
  in_its_own_process("l235_in_a_process_of_its_own");
}

/// L235's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l235_in_a_process_of_its_own() {
  if !alone_for("l235_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let config = start_coded(&[&sps, &pps]);
  let row = restated(
    &row,
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
    &config,
    None,
    None,
  );
  let filler = [vec![0x0C], vec![0xFF; 5_000], vec![0x80]].concat();
  let grown = [frames[0].data().as_ref(), &start_coded(&[&filler])].concat();
  let target = output(&corpus, "l235.flv");
  let write = |target: &Path, capped: bool, converting: bool| {
    let row = restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
      &config,
      None,
      None,
    );
    let mut hooks = mediaencode_ffmpeg::mux::OpenHooks::default();
    if converting {
      hooks = hooks.with_ffmpeg_conversion();
    }
    if capped {
      hooks = hooks.with_packets(|before| if before { cap(2_000) } else { uncap() });
    }
    let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
      File::create(target).expect("create"),
      ContainerName::new("flv"),
      vec![row],
      &[],
      MuxOptions::new(),
      hooks,
    )
    .expect("open");
    wrote(
      muxer.write_video(VideoTrackPacket::new(
        TrackIndex::new(0),
        video_holding(&frames[0], &grown),
      )),
      "the grown frame",
    );
    muxer.finish()
  };
  // The muxer's own rewrite, under the same cap: finished, and the file
  // libavformat's rewrite writes uncapped.
  let whole = output(&corpus, "l235-whole.flv");
  write(&whole, false, true).expect("the file, whole");
  let own = output(&corpus, "l235-own.flv");
  write(&own, true, false).expect("the muxer's own rewrite, finished under the cap");
  assert!(
    std::fs::read(&own).expect("the file") == std::fs::read(&whole).expect("the file"),
    "the muxer's own rewrite writes the file libavformat's does"
  );
  let fault = write(&target, true, true).expect_err("the tag's rewrite failed, not passed");
  let bytes = std::fs::read(&target).expect("the file");
  let at = flv_tags(&target)
    .into_iter()
    .find(|(at, kind, _)| *kind == 9 && bytes[at + 1..at + 4] == [0xFF, 0xFF, 0xC5])
    .map(|(at, ..)| at as u64);
  assert!(at.is_some(), "the premise: a tag of a size of 0xFFFFC5");
  assert_eq!(
    written(&fault),
    Some((
      None,
      WrittenPart::Structure,
      Finding::Unfollowed(at.expect("the tag"), Why::Truncated)
    ))
  );
}

/// **R11 — a VP6A stream gets FLV's header pre-tag whatever its ticket's
/// tag** (the coordinator's ruling, as amended; `flv_write_header`,
/// `flvenc.c` 1096–1104; `init_muxer`, `mux.c` 304–324): a VP6A stream of
/// a ticket of tag 0 — the base's settle leaves it, libavformat's init makes
/// it 5 — of VP6's 4 — settle clears it, init makes it 5 — and of 5 — settle
/// keeps it — into FLV, two frames each: `finish` `Ok`, the audit told one
/// pre-tag and agreeing; the file holds it at offset 13.
///
/// PLANT P631: the pre-tags counted of settle's result alone.
#[test]
fn r11_a_vp6a_stream_gets_its_pre_tag_whatever_its_tickets_tag() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, frames) = first_track(&corpus.multi_track_mkv(), TrackKind::Video, 2);
  for (name, tag) in [
    ("r11-tag0.flv", [0, 0, 0, 0]),
    ("r11-tag4.flv", [4, 0, 0, 0]),
    ("r11-tag5.flv", [5, 0, 0, 0]),
  ] {
    let row = restated(
      &table[0],
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VP6A,
      &[],
      Some(&tag),
      None,
    );
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, ContainerName::new("flv"), vec![row]);
    for (index, frame) in frames.iter().enumerate() {
      let at = index as i64 * 40;
      wrote(
        muxer.write_video(video_at(
          &video_holding(&video_of(frame), &[0x21; 32]),
          Some(at),
          at,
        )),
        "a VP6A frame",
      );
    }
    muxer
      .finish()
      .unwrap_or_else(|fault| panic!("{name}: {fault:?}"));
    let bytes = std::fs::read(&target).expect("the file");
    assert_eq!(
      bytes[13..28],
      [8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 11],
      "{name}: the pre-tag"
    );
  }
}

/// H.264 into FLV at `name`, its configuration `config` — none, under
/// `extract_extradata` — of `frames`' bytes, each its frame's and side data
/// beside: `finish` `Ok`, the audit agreeing; the file's sequence starts.
fn h264_into_flv(
  corpus: &Corpus,
  name: &str,
  config: &[u8],
  frames: &[(Vec<u8>, Option<Vec<u8>>)],
) -> Vec<Vec<u8>> {
  let (row, template, ..) = h264_fixture(corpus);
  let row = restated(
    &row,
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
    config,
    None,
    None,
  );
  let target = output(corpus, name);
  let mut muxer = muxer_with(&target, ContainerName::new("flv"), vec![row], filters(true));
  for (index, (bytes, new)) in frames.iter().enumerate() {
    let at = index as i64 * 40;
    let mut frame = video_holding(&template[0], bytes);
    if let Some(new) = new {
      frame.extra_mut().set_side_data(vec![side(
        ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
        new,
      )]);
    }
    wrote(
      muxer.write_video(video_at(&frame, Some(at), at)),
      "an H.264 frame",
    );
  }
  muxer
    .finish()
    .unwrap_or_else(|fault| panic!("{name}: {fault:?}"));
  flv_sequence_starts(&target)
}

/// **R12 — FLV writes a sequence header of the caller's new extradata only
/// where it differs from the current** (the coordinator's ruling;
/// `flvenc.c` 1250–1264): H.264 of an `avcC` into FLV, its second frame
/// carrying new extradata equal to it — no sequence header written, the
/// file's one the header's — and again carrying the `avcC` of another
/// level — a second; each `finish` `Ok`, the audit agreeing.
#[test]
fn r12_the_callers_new_extradata_writes_a_header_only_where_it_differs() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, ..) = h264_fixture(&corpus);
  let avcc = stream_extradata_of(&row);
  let mut other = avcc.clone();
  other[3] = other[3].wrapping_add(1);
  // The source's frames as it holds them, behind 4-byte lengths, as the
  // `avcC` says.
  let (_, packets) = first_track(&corpus.multi_track_mkv(), TrackKind::Video, 2);
  let bytes = |index: usize| video_of(&packets[index]).data().as_ref().to_vec();
  let equal = h264_into_flv(
    &corpus,
    "r12-equal.flv",
    &avcc,
    &[(bytes(0), None), (bytes(1), Some(avcc.clone()))],
  );
  assert_eq!(equal.len(), 1, "equal: the header's alone");
  let changed = h264_into_flv(
    &corpus,
    "r12-changed.flv",
    &avcc,
    &[(bytes(0), None), (bytes(1), Some(other.clone()))],
  );
  assert_eq!(changed.len(), 2, "changed: a second");
}

/// **R12 — `extract_extradata`'s made configurations: a sequence header of
/// each that differs**: H.264 of no configuration into FLV under the
/// filter, three frames each opening on its SPS and PPS — the same three
/// times: the header's sequence start of no record and one of the made
/// sets; the third frame's PPS changed: one more. Each `finish` `Ok`, the
/// audit agreeing.
///
/// PLANT P632: R12's comparison removed, a header expected at every new
/// configuration.
#[test]
fn r12_extract_extradatas_made_sets_write_a_header_where_they_differ() {
  let Some(corpus) = Corpus::new() else { return };
  let (_, frames, sps, pps) = h264_fixture(&corpus);
  let mut changed_pps = pps.clone();
  let last = changed_pps.len() - 1;
  changed_pps[last] ^= 0x01;
  let carrying = |index: usize, pps: &[u8]| {
    let frame = frames[index].data().as_ref();
    let slices: Vec<&[u8]> = nal_units_of(frame)
      .into_iter()
      .filter(|unit| unit[0] & 0x1F != 7 && unit[0] & 0x1F != 8)
      .collect();
    (start_coded(&[vec![&sps[..], pps], slices].concat()), None)
  };
  let repeated = h264_into_flv(
    &corpus,
    "r12-repeated.flv",
    &[],
    &[carrying(0, &pps), carrying(1, &pps), carrying(2, &pps)],
  );
  assert_eq!(repeated.len(), 2, "the header's and the made sets'");
  let changed = h264_into_flv(
    &corpus,
    "r12-changed-sets.flv",
    &[],
    &[
      carrying(0, &pps),
      carrying(1, &pps),
      carrying(2, &changed_pps),
    ],
  );
  assert_eq!(changed.len(), 3, "one more of the changed sets");
}

/// **R12 — the comparison allocates nothing**: H.264 of no configuration
/// into FLV under the filter, 24 frames each opening on its sets, the PPS
/// changing at every frame — a sequence header each — or the same at every
/// frame — none after the first: the bytes their writes after the first
/// allocate, by this lane's counting allocator, are the same.
#[test]
fn r12_the_comparison_allocates_nothing() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let mut other = pps.clone();
  let last = other.len() - 1;
  other[last] ^= 0x01;
  let slices: Vec<&[u8]> = nal_units_of(frames[0].data().as_ref())
    .into_iter()
    .filter(|unit| unit[0] & 0x1F != 7 && unit[0] & 0x1F != 8)
    .collect();
  let carrying = |pps: &[u8]| {
    video_holding(
      &frames[0],
      &start_coded(&[vec![&sps[..], pps], slices.clone()].concat()),
    )
  };
  let allocated_by = |name: &str, changing: bool| {
    let row = restated(
      &row,
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H264,
      &[],
      None,
      None,
    );
    let mut muxer = muxer_with(
      &output(&corpus, name),
      ContainerName::new("flv"),
      vec![row],
      filters(true),
    );
    let packets: Vec<_> = (0..24_i64)
      .map(|index| {
        let pps = if changing && index % 2 == 1 {
          &other
        } else {
          &pps
        };
        video_at(&carrying(pps), Some(index * 40), index * 40)
      })
      .collect();
    let mut packets = packets.into_iter();
    wrote(
      muxer.write_video(packets.next().expect("the first")),
      "the first frame",
    );
    let before = allocated();
    for packet in packets {
      wrote(muxer.write_video(packet), "an H.264 frame");
    }
    let during = allocated() - before;
    muxer.finish().expect("finished");
    during
  };
  assert_eq!(
    allocated_by("r12-alloc-changing.flv", true),
    allocated_by("r12-alloc-same.flv", false)
  );
}

/// **Gate condition 7 — FLV's sequence header of a multitrack audio track
/// reads back as its mirror counts it** (findit-studio/mediaio#95): two AAC
/// tracks into FLV — the first's sequence header behind its legacy flags
/// and packet type, 2 bytes; the second's behind the extended header of a
/// multitrack — its packet type, its track's type, its FourCC and its
/// index, 7 bytes (`flvenc.c` 835–856) — each track's sequence starts read
/// back from the file, not through the audit: their count, and their data
/// less the bytes the walk is told precede the record, summed, as the
/// muxer expects each.
#[cfg(feature = "test-support")]
#[test]
fn condition_7_flvs_multitrack_audio_sequence_header_reads_back_as_its_mirror() {
  let Some(corpus) = Corpus::new() else { return };
  let source = h264_aac(&corpus, "c7-flv-source.mkv");
  let (audio_table, audio) = first_track(&source, TrackKind::Audio, 3);
  let aac = stream_extradata_of(&audio_table[0]);
  let row = || {
    restated(
      &audio_table[0],
      ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_AAC,
      &aac,
      None,
      None,
    )
  };
  let target = output(&corpus, "c7-flv-multitrack.flv");
  let mut muxer = muxer_into(&target, ContainerName::new("flv"), vec![row(), row()]);
  for packet in &audio {
    for track in 0..2 {
      wrote(
        muxer.write_audio(AudioTrackPacket::new(
          TrackIndex::new(track),
          audio_of(packet),
        )),
        "an AAC frame",
      );
    }
  }
  let expected = muxer.expected_flv_sequences();
  muxer.finish().expect("finished");
  // The file's audio sequence starts: each its track's index and its data's
  // size — legacy AAC's packet type 0; the extended header's own, or a
  // multitrack's after its type, its FourCC and its index.
  let starts: Vec<(u8, u64)> = flv_tags(&target)
    .into_iter()
    .filter(|(_, kind, _)| *kind == 8)
    .filter_map(|(_, _, data)| {
      let first = *data.first()?;
      let start = match first >> 4 {
        9 if first & 0x0F == 5 => (data.get(1)? & 0x0F == 0).then(|| data[6]),
        9 => (first & 0x0F == 0).then_some(0),
        10 => (data.get(1) == Some(&0)).then_some(0),
        _ => None,
      };
      start.map(|index| (index, data.len() as u64))
    })
    .collect();
  assert_eq!(expected.len(), 2, "the walk told of two audio tracks");
  for (index, (track, header, count, records, trusted)) in expected.into_iter().enumerate() {
    assert_eq!(track, TrackIndex::new(index));
    assert!(!trusted, "track {index}: conforming, its records judged");
    assert_eq!(
      header,
      if index == 0 { 2 } else { 7 },
      "track {index}: the bytes before the record"
    );
    let written: Vec<u64> = starts
      .iter()
      .filter(|(at, _)| usize::from(*at) == index)
      .map(|(_, size)| size - header)
      .collect();
    assert_eq!(
      (written.len() as u64, written.iter().sum::<u64>()),
      (count, records),
      "track {index}: the sequence starts, and their records' bytes"
    );
  }
}

/// HEVC naming its matrix, which FLV's metadata states: L216's, a file of
/// its own.
#[rustfmt::skip]
fn hevc_bt709(corpus: &Corpus) -> PathBuf {
  generated(corpus, "l216-hevc-bt709.mkv", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=25:duration=0.2",
    "-c:v", "libx265", "-x265-params", "bframes=0:log-level=none",
    "-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709",
  ])
}

/// **R13 — FLV's made sets past the trust stop turn the track's records
/// unjudged from there** (the coordinator's ruling R13 on R8 in FLV):
/// HEVC of no configuration into FLV under `extract_extradata`, three
/// frames each opening on its VPS, SPS and PPS — the HEVC laws' conforming
/// SPS twice, then one of 65 short-term reference picture sets, past the
/// standard's 64, whose `hvcC` FLV writes empty (`hevc.c` 714–716,
/// 739–740; `flvenc.c` 886–899). The seam after each frame: the header's
/// sequence start of no record and the made sets', untrusted; the same
/// sets again, no header more; the third's, trusted from there. `finish`
/// `Ok`, the file's sequence starts three, the last its 5 bytes of header
/// alone.
///
/// PLANT P633: `trusted` never set — L122 red at its FLV open road.
#[cfg(feature = "test-support")]
#[test]
fn r13_made_sets_past_the_trust_stop_turn_the_track_trusted() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, template, ..) = h264_fixture(&corpus);
  let row = restated(
    &row,
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_HEVC,
    &[],
    None,
    None,
  );
  let slice = escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42]);
  let target = output(&corpus, "r13-made-sets.flv");
  let mut muxer = muxer_with(&target, ContainerName::new("flv"), vec![row], filters(true));
  let mut seen = Vec::new();
  for (index, sets) in [1, 1, 65].into_iter().enumerate() {
    let units = start_coded(&[
      &hevc_vps(0, None),
      &hevc_sps(0, 0, sets, None),
      &hevc_pps(),
      &slice,
    ]);
    let at = index as i64 * 40;
    wrote(
      muxer.write_video(video_at(&video_holding(&template[0], &units), Some(at), at)),
      "an HEVC frame",
    );
    let expected = muxer.expected_flv_sequences();
    seen.push((expected[0].2, expected[0].4));
  }
  assert_eq!(seen, [(2, false), (2, false), (3, true)]);
  muxer.finish().expect("trusted from the third, finished");
  let starts = flv_sequence_starts(&target);
  assert_eq!(starts.len(), 3, "the header's, the made sets', the third's");
  assert_eq!(starts[2].len(), 5, "the third's record written empty");
}

// ---------------------------------------------------------------------------
//  Matroska and WebM audited (A21, A4's part).
// ---------------------------------------------------------------------------

/// The offset, in the Matroska file at `path`, of the first byte of the
/// count of FLAC's mask comment — the 4 bytes before the entry's length,
/// the entry `WAVEFORMATEXTENSIBLE_CHANNEL_MASK=…` (`ff_vorbiscomment_write`,
/// `vorbiscomment.c` 78–90).
#[cfg(feature = "test-support")]
fn mask_count_offset(path: &Path) -> u64 {
  let bytes = std::fs::read(path).expect("the file");
  let entry = b"WAVEFORMATEXTENSIBLE_CHANNEL_MASK=";
  let at = bytes
    .windows(entry.len())
    .position(|window| window == entry)
    .expect("the premise: a mask comment");
  assert_eq!(
    bytes[at - 8..at - 4],
    [1, 0, 0, 0],
    "the premise: a count of 1"
  );
  (at - 8) as u64
}

/// FLAC of a 2.1 layout — a mask comment, `WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0xb`
/// — of a second of noise: a Matroska file of it past the I/O context's
/// 32 KiB, so that its header reaches the sink before its trailer writes
/// Tracks again.
#[cfg(feature = "test-support")]
#[rustfmt::skip]
fn flac_two_one(corpus: &Corpus) -> PathBuf {
  generated(corpus, "mkv-2.1.flac", &[
    "-f", "lavfi", "-i", "anoisesrc=sample_rate=48000:duration=1:amplitude=0.5",
    "-af", "pan=2.1|c0=c0|c1=c0|c2=c0", "-c:a", "flac",
  ])
}

/// FLAC of a 2.1 layout ([`flac_two_one`]) written whole into Matroska at
/// `name`: the count of
/// its mask comment, at `count`, set to 0 in the `nth` write over it, from
/// 1 — none of none; its last packet carrying `streaminfo` as new
/// extradata, of some.
#[cfg(feature = "test-support")]
fn flac_into_matroska(
  corpus: &Corpus,
  name: &str,
  count: Option<(u64, usize)>,
  streaminfo: Option<&[u8]>,
) -> Result<(), MuxFault> {
  let (table, packets) = whole_track(&flac_two_one(corpus), TrackKind::Audio);
  let mut hooks = mediaencode_ffmpeg::mux::OpenHooks::default();
  if let Some((offset, nth)) = count {
    let mut seen = 0;
    hooks = hooks.with_plant(move |at, bytes| {
      if (at..at + bytes.len() as u64).contains(&offset) {
        seen += 1;
        if seen == nth {
          bytes[usize::try_from(offset - at).expect("an index")] = 0;
        }
      }
    });
  }
  let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
    File::create(output(corpus, name)).expect("create"),
    ContainerName::MATROSKA,
    table,
    &[],
    MuxOptions::new(),
    hooks,
  )
  .expect("open");
  let last = packets.len() - 1;
  for (index, packet) in packets.iter().enumerate() {
    let mut audio = audio_of(packet);
    if index == last
      && let Some(streaminfo) = streaminfo
    {
      audio.extra_mut().set_side_data(vec![side(
        ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
        streaminfo,
      )]);
    }
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio)),
      "a FLAC frame",
    );
  }
  muxer.finish()
}

/// **L236 — A21: Matroska's FLAC channel mask comment is judged as the
/// trailer writes Tracks** (findit-studio/mediaio#95): FLAC of a 2.1 layout
/// into Matroska — a mask comment, `WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0xb`
/// (`put_flac_codecpriv`, `matroskaenc.c` 1077–1114) — the write plant
/// setting the comment's count from 1 to 0 in the trailer's rewrite of
/// Tracks, the second write over its offset (3448–3450), as A21's road
/// leaves the block of no count. Named: track 0's channel mask, by its
/// content.
#[cfg(feature = "test-support")]
#[test]
fn l236_matroskas_flac_mask_comment_is_judged() {
  let Some(corpus) = Corpus::new() else { return };
  flac_into_matroska(&corpus, "l236-twin.mkv", None, None).expect("the twin, finished");
  let count = mask_count_offset(&output(&corpus, "l236-twin.mkv"));
  assert!(
    std::fs::metadata(output(&corpus, "l236-twin.mkv"))
      .expect("the twin")
      .len()
      > 32 * 1024,
    "the premise: the header flushed before the trailer"
  );
  let fault = flac_into_matroska(&corpus, "l236.mkv", Some((count, 2)), None)
    .expect_err("the comment's count changed, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::ChannelMask,
      Finding::Content
    ))
  );
}

/// **L237 — A4's Matroska part: an `av1C` Matroska writes without its
/// metadata OBUs is named** (findit-studio/mediaio#95; `ff_isom_write_av1c`,
/// `av1.c` 398–502; `mkv_assemble_native_codecprivate`, `matroskaenc.c`
/// 1160–1165). In a process of its own: AV1 configured by OBUs — its
/// sequence header and a metadata OBU of 2 048 bytes — into Matroska,
/// libavutil's allocations capped at 1 500 bytes around `write_header`
/// (the header hook). The cap's derivation: the header's other allocations
/// stay under it — each dynamic buffer's open block (its context, its state
/// and 1 024 bytes, about 1.4 KB, `aviobuf.c` 1344–1362), the tracks'
/// table; the metadata's buffer's growth past 1 024 (L222's) is refused,
/// its error never read, and the record is written of its four bytes and
/// the sequence header alone, into the CodecPrivate the trailer writes
/// again. Named: track 0's configuration, its CodecPrivate of 17 bytes
/// against 2 065.
#[cfg(feature = "test-support")]
#[test]
fn l237_an_av1c_matroska_writes_cut_is_named() {
  in_its_own_process("l237_in_a_process_of_its_own");
}

/// L237's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l237_in_a_process_of_its_own() {
  if !alone_for("l237_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let (av1, frames, av1c) = unconfigured_av1(&corpus);
  let obus = [&av1c[4..], &av1_metadata_obu(2_048)].concat();
  let write = |name: &str, capped: bool| {
    let table = table_of(&av1, TrackKind::Video)
      .into_iter()
      .map(|row| row.with_extradata(Some(bytes_of(&obus))))
      .collect();
    let mut hooks = mediaencode_ffmpeg::mux::OpenHooks::default();
    if capped {
      hooks = hooks.with_header(|before| if before { cap(1_500) } else { uncap() });
    }
    let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
      File::create(output(&corpus, name)).expect("create"),
      ContainerName::MATROSKA,
      table,
      &[],
      MuxOptions::new(),
      hooks,
    )
    .expect("open");
    for frame in &frames {
      wrote(
        muxer.write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone())),
        "an AV1 frame",
      );
    }
    muxer.finish()
  };
  write("l237-twin.mkv", false).expect("whole");
  let fault = write("l237.mkv", true).expect_err("the av1C cut, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::Configuration(0),
      Finding::Length(17, 2_065)
    ))
  );
}

/// **L241 — Matroska's Tracks is judged as the trailer writes it again**
/// (findit-studio/mediaio#95; the note's windows): FLAC of a 2.1 layout
/// into Matroska, its last packet carrying new STREAMINFO — its 34 bytes,
/// its MD5 changed — which Matroska writes into Tracks' buffer
/// (`mkv_check_new_extra_data`, `matroskaenc.c` 3090–3097) and the trailer
/// writes again: `finish` `Ok`, the file's CodecPrivate holding the new
/// STREAMINFO; and L236's plant on the header's Tracks alone, the first
/// write over the count's offset: `finish` `Ok`, the trailer's rewrite the
/// one judged.
///
/// PLANT P619: Tracks not read again at its rewrite.
#[cfg(feature = "test-support")]
#[test]
fn l241_matroskas_tracks_is_judged_as_the_trailer_writes_it() {
  let Some(corpus) = Corpus::new() else { return };
  let (table, _) = whole_track(&flac_two_one(&corpus), TrackKind::Audio);
  let mut streaminfo = stream_extradata_of(&table[0]);
  assert_eq!(streaminfo.len(), 34, "the premise: STREAMINFO");
  streaminfo[33] ^= 0xFF;
  flac_into_matroska(&corpus, "l241.mkv", None, Some(&streaminfo))
    .expect("new STREAMINFO, finished");
  let bytes = std::fs::read(output(&corpus, "l241.mkv")).expect("the file");
  let at = bytes
    .windows(4)
    .position(|window| window == b"fLaC")
    .expect("the CodecPrivate");
  assert_eq!(
    bytes[at + 8..at + 42],
    streaminfo[..],
    "the new STREAMINFO written"
  );
  let count = mask_count_offset(&output(&corpus, "l241.mkv"));
  flac_into_matroska(&corpus, "l241-header.mkv", Some((count, 1)), None)
    .expect("the header's Tracks planted alone, finished");
}

// ---------------------------------------------------------------------------
//  Raw FLAC audited (A23).
// ---------------------------------------------------------------------------

/// **L238 — A23: raw FLAC's channel mask comment is judged**
/// (findit-studio/mediaio#95): FLAC of a 2.1 layout into raw FLAC — the
/// mask entry `flac_init` sets, `WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0xb`
/// (`flacenc.c` 244–259) — the write plant flipping the first byte of the
/// entry's key in the header's VORBIS_COMMENT, as A23's road leaves the
/// comment without it. Named: track 0's channel mask, omitted.
#[cfg(feature = "test-support")]
#[test]
fn l238_raw_flacs_mask_comment_is_judged() {
  let Some(corpus) = Corpus::new() else { return };
  let layouts = Layouts::of(&corpus);
  let (table, packets) = whole_track(&layouts.flac, TrackKind::Audio);
  let key = b"WAVEFORMATEXTENSIBLE_CHANNEL_MASK=";
  let hooks = mediaencode_ffmpeg::mux::OpenHooks::default().with_plant(move |_, bytes| {
    if let Some(at) = bytes.windows(key.len()).position(|window| window == key) {
      bytes[at] ^= 0x01;
    }
  });
  let (mut muxer, _) = FfmpegOwnedMuxer::open_hooked(
    File::create(output(&corpus, "l238.flac")).expect("create"),
    ContainerName::new("flac"),
    table,
    &[],
    MuxOptions::new(),
    hooks,
  )
  .expect("open");
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "a FLAC frame",
    );
  }
  let fault = muxer.finish().expect_err("the mask entry gone, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::ChannelMask,
      Finding::Omitted
    ))
  );
}

// ---------------------------------------------------------------------------
//  The allocation premise retired: the owner's bar, by law.
// ---------------------------------------------------------------------------

/// **L240 — the trailer's work is the tables', not the samples'**
/// (findit-studio/mediaio#95; the owner's bar: trailer work in O(moov)):
/// PCM of a constant size into MP4 — its `stts` one run and its `stsz` one
/// size, a table's entry each however many its samples (`mov_write_stts_tag`,
/// `movenc.c` 3248–3256; `mov_write_stsz_tag`, 225–259) — the runs the
/// muxer and the walk push inside `finish`, counted on the thread (test
/// support): as many of a million samples as of a thousand, a handful.
///
/// PLANT P620: PCM's sample sizes expanded a sample at a time.
#[cfg(feature = "test-support")]
#[test]
fn l240_the_trailers_work_is_the_tables() {
  let Some(corpus) = Corpus::new() else { return };
  let pushed = |name: &str, samples: u32| {
    let source = generated(
      &corpus,
      &format!("{name}.wav"),
      &[
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000",
        "-af",
        &format!("atrim=end_sample={samples}"),
        "-ac",
        "1",
        "-c:a",
        "pcm_s16le",
      ],
    );
    let (table, packets) = whole_track(&source, TrackKind::Audio);
    let mut muxer = muxer_into(
      &output(&corpus, &format!("{name}.mp4")),
      ContainerName::MP4,
      table,
    );
    for packet in &packets {
      wrote(
        muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
        "a PCM packet",
      );
    }
    let before = mediaencode_ffmpeg::mux::audit_pushes();
    muxer.finish().expect("finished");
    mediaencode_ffmpeg::mux::audit_pushes() - before
  };
  let few = pushed("l240-thousand", 1_000);
  let many = pushed("l240-million", 1_000_000);
  assert_eq!(
    few, many,
    "the runs pushed at the trailer, of 10^3 samples and 10^6"
  );
  assert!(many <= 8, "a handful: {many}");
}

/// **L242 — the write audit allocates nothing a packet**
/// (findit-studio/mediaio#95; the owner's bar: no allocation a packet):
/// H.264 into MP4, FLV and Matroska — the fixture's key frame, timed 40
/// ticks apart — and FLAC into raw FLAC, N and 2N packets each, with the
/// audit on and off (`MuxOptions::with_audit`): the bytes allocated from
/// the second packet through `finish`, by this lane's counting allocator,
/// grow from N to 2N by as many with the audit on as off. The muxer's
/// mirrors run either way, fields of each track's own (R12's law counts
/// them); the tap and its walk are what the audit adds.
///
/// PLANT P621: a push into the FLV walk's own record at each frame.
#[test]
fn l242_the_write_audit_allocates_nothing_a_packet() {
  let Some(corpus) = Corpus::new() else { return };
  let flac = audio_file(&corpus, "l242.flac", "flac");
  let flac_packets = whole_track(&flac, TrackKind::Audio).1.len();
  for container in ["mp4", "flv", "matroska", "flac"] {
    let half = if container == "flac" {
      flac_packets / 2
    } else {
      12
    };
    assert!(half >= 4, "{container}: the premise: packets enough");
    let spent = |audit: bool, count: usize| {
      let target = output(&corpus, &format!("l242-{audit}-{count}.{container}"));
      let options = MuxOptions::new().with_audit(audit);
      let mut before = 0;
      if container == "flac" {
        let (table, packets) = whole_track(&flac, TrackKind::Audio);
        let mut muxer = muxer_with(&target, ContainerName::new(container), table, options);
        for (index, packet) in packets.iter().take(count).enumerate() {
          if index == 1 {
            before = allocated();
          }
          muxer
            .write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet)))
            .map_err(|error| error.map_packet(drop))
            .expect("a FLAC packet");
        }
        muxer.finish().expect("finished");
      } else {
        let (row, frames, ..) = h264_fixture(&corpus);
        let mut muxer = muxer_with(&target, ContainerName::new(container), vec![row], options);
        for index in 0..count {
          if index == 1 {
            before = allocated();
          }
          let at = index as i64 * 40;
          muxer
            .write_video(video_at(&frames[0], Some(at), at))
            .map_err(|error| error.map_packet(drop))
            .expect("an H.264 frame");
        }
        muxer.finish().expect("finished");
      }
      allocated() - before
    };
    let grown = |audit: bool| spent(audit, 2 * half) - spent(audit, half);
    assert_eq!(
      grown(true),
      grown(false),
      "{container}: the bytes N more packets allocate, the audit on and off"
    );
  }
}

// ---------------------------------------------------------------------------
//  Codex round 1 and the R3 gate's conditions.
// ---------------------------------------------------------------------------

/// **L244 — the chapter track's first sample is stored at zero** (Codex
/// R1 [1]): movenc's chapter track is zero-initialized — `mov_init` sets
/// `start_dts` to `AV_NOPTS_VALUE` for the streams' tracks alone
/// (`movenc.c` 8448–8474) — so `ff_mov_write_packet` stores its first
/// sample at `start_dts + track_duration`, 0 (7254–7261), that sample's
/// duration running to the next chapter's start, and the last to its end
/// (7313). AAC into MP4 beside chapters of 100 to 250 ms and of 250 to
/// 450 ms: `finish` `Ok`, the audit agreeing; the chapter track's `stts`
/// read back, (1, 250) and (1, 200) in the movie timescale.
///
/// PLANT P634: the first sample at its chapter's start.
#[test]
fn l244_the_chapter_tracks_first_sample_is_stored_at_zero() {
  let Some(corpus) = Corpus::new() else { return };
  let aac = audio_file(&corpus, "l244-aac.mkv", "aac");
  let (table, packets) = whole_track(&aac, TrackKind::Audio);
  let chapters = [
    chapter_of(0, 100, 250, Some("first")),
    chapter_of(1, 250, 450, Some("second")),
  ];
  let target = output(&corpus, "l244.mp4");
  let mut muxer = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::MP4,
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open")
  .0;
  for packet in &packets {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AAC frame",
    );
  }
  muxer
    .finish()
    .expect("a chapter track starting past zero, finished");
  let tables = written_tables(&target);
  assert_eq!(
    tables.len(),
    2,
    "the premise: the audio trak and the chapter trak"
  );
  assert_eq!(
    tables[1].0,
    [(1, 250), (1, 200)],
    "the chapter track's stts"
  );
}

/// A GoPro metadata packet of `bytes` at `at` milliseconds, lasting 100,
/// on the data track `track`.
fn gpmd_packet(
  track: usize,
  at: i64,
  bytes: &[u8],
) -> mediaencode::mediaspine::demuxer::DataTrackPacket<Ffmpeg, FfmpegBytes> {
  use mediaencode::mediaspine::demuxer::{DataPacket, DataTrackPacket};
  DataTrackPacket::new(
    TrackIndex::new(track),
    DataPacket::new(
      bytes_of(bytes),
      mediaio_ffmpeg::extras::DataPacketExtra::new(i32::try_from(track).expect("an index")),
    )
    .with_pts(Some(ms(at)))
    .with_duration(Some(ms(100)))
    .with_flags(PacketFlags::KEY),
  )
}

/// **L245 — a GoPro metadata track's `gmhd` is followed** (Codex R1 [2]):
/// AAC and a data track of `AV_CODEC_ID_BIN_DATA` — `gpmd` in MP4's tag
/// table (`movenc.c` 9268), admitted — of three packets, into MP4: `finish`
/// `Ok`, the audit having walked the track's `minf`'s `gmhd` and the `gpmd`
/// of a placeholder size inside it (3488–3537, 3847–3848), which the file
/// holds.
///
/// PLANT P635 (with the synth law): `gmhd` kept opaque.
#[test]
fn l245_a_gopro_metadata_tracks_gmhd_is_followed() {
  let Some(corpus) = Corpus::new() else { return };
  let aac = audio_file(&corpus, "l245-aac.mkv", "aac");
  let (mut table, packets) = whole_track(&aac, TrackKind::Audio);
  let (rows, _) = whole_track(&aac, TrackKind::Audio);
  table.push(gpmd_of(&rows[0]));
  let target = output(&corpus, "l245.mp4");
  let mut muxer = muxer_into(&target, ContainerName::MP4, table);
  for (index, packet) in packets.iter().enumerate() {
    wrote(
      muxer.write_audio(AudioTrackPacket::new(TrackIndex::new(0), audio_of(packet))),
      "an AAC frame",
    );
    if index < 3 {
      muxer
        .write_data(gpmd_packet(1, index as i64 * 100, &[0x47; 24]))
        .map_err(|error| error.map_packet(drop))
        .expect("a GoPro metadata packet");
    }
  }
  muxer.finish().expect("a gpmd track, finished");
  let bytes = std::fs::read(&target).expect("the file");
  let holds = |fourcc: &[u8; 4]| bytes.windows(4).any(|window| window == fourcc);
  assert!(
    holds(b"gmhd") && holds(b"gpmd"),
    "the premise: gmhd and its gpmd written"
  );
}

/// A timecode track as FFmpeg's MOV reader reads one: a data track of no
/// codec and of the tag `tmcd` (`ff_codec_movdata_tags`, `isom.c` 82–85,
/// naming `gpmd` alone), made of `row`'s parameters.
fn tmcd_of(row: &Described) -> Described {
  use ffmpeg_next::ffi::{AVCodecID, AVMediaType};
  use mediaencode::mediaspine::demuxer::DataTrackParams;
  let index = row.side_data().stream_index();
  let mut parameters = row.side_data().rebuild().expect("the parameters");
  // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
  // writes; the media type and the codec id each a value of its own enum,
  // the tag a plain integer.
  unsafe {
    let par = parameters.as_mut_ptr();
    (*par).codec_type = AVMediaType::AVMEDIA_TYPE_DATA;
    (*par).codec_id = AVCodecID::AV_CODEC_ID_NONE;
    (*par).codec_tag = u32::from_le_bytes(*b"tmcd");
  }
  let ticket = CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  TrackDescription::new(
    row.timebase(),
    TrackParams::Data(DataTrackParams::new(CodecId::from_raw(
      AVCodecID::AV_CODEC_ID_NONE as i32,
    ))),
    ticket,
  )
  .expect("a timed track")
}

/// **L246 — a timecode track is refused at open** (the R3 gate's
/// condition 2: excluded by admission): a timecode track as FFmpeg's MOV
/// reader reads one, into MP4 and MOV: `CodecNotCarried`, nothing written,
/// so that no `gmhd`'s `tmcd` child (`movenc.c` 3524–3529) reaches the walk
/// — and the base sets no `timecode` metadata, of which `mov_init` would
/// make a `tmcd` track of its own (8339–8370).
#[test]
fn l246_a_timecode_track_is_refused_at_open() {
  let Some(corpus) = Corpus::new() else { return };
  let aac = audio_file(&corpus, "l246-aac.mkv", "aac");
  for (container, extension) in [
    (ContainerName::MP4, "mp4"),
    (ContainerName::new("mov"), "mov"),
  ] {
    let (table, _) = whole_track(&aac, TrackKind::Audio);
    let target = output(&corpus, &format!("l246.{extension}"));
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      container,
      vec![tmcd_of(&table[0])],
      &[],
      PacketLimits::default(),
    );
    assert!(
      matches!(opened, Err(MuxOpenError::CodecNotCarried { .. })),
      "{extension}: {:?}",
      opened.map(drop)
    );
    assert_eq!(
      std::fs::metadata(&target).expect("the file").len(),
      0,
      "{extension}: nothing written"
    );
  }
}

// ---------------------------------------------------------------------------
//  Codex round 2: the one map from the output's streams back to the table.
// ---------------------------------------------------------------------------

/// The corpus's cover art as a row of its own, with its file: an
/// attachment, of which AVIF writes no stream, reported
/// ([`Uncarried::Attachment`]).
fn cover_row(corpus: &Corpus) -> Described {
  table_with_files(&aac_cover_mp4(corpus))
    .into_iter()
    .find(|row| row.kind() == TrackKind::Attachment)
    .expect("the premise: a cover track")
}

/// **L247 — AVIF reads still or animated by the track behind its first
/// output stream** (Codex R2 [1]; `avif_write_trailer`, `movenc.c` 9164,
/// of `s->streams[0]->nb_frames`): the cover, of which AVIF writes no
/// stream, at track 0, and AV1 at track 1, its stream the first — a still
/// AVIF of one frame and an animated one of three, each `finish` `Ok`, the
/// audit agreeing; the animated file of a `moov`, the still of none.
///
/// PLANT P636: the table's track 0 read for the first stream.
#[test]
fn l247_avif_reads_still_or_animated_by_its_first_output_stream() {
  let Some(corpus) = Corpus::new() else { return };
  let av1 = av1_mkv(&corpus);
  for (name, count) in [("l247-still.avif", 1), ("l247-animated.avif", 3)] {
    let (mut table, frames) = first_track(&av1, TrackKind::Video, count);
    table.insert(0, cover_row(&corpus));
    let target = output(&corpus, name);
    let (mut muxer, report) = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new("avif"),
      table,
      &[],
      PacketLimits::default(),
    )
    .expect("open");
    assert!(
      report.uncarried().contains(&Uncarried::Attachment {
        track: TrackIndex::new(0)
      }),
      "{name}: the premise, the cover of no stream: {report:?}"
    );
    for frame in &frames {
      wrote(
        muxer.write_video(VideoTrackPacket::new(TrackIndex::new(1), video_of(frame))),
        "an AV1 frame",
      );
    }
    muxer
      .finish()
      .unwrap_or_else(|fault| panic!("{name}: {:?}", written(&fault)));
    let bytes = std::fs::read(&target).expect("the file");
    assert_eq!(
      box_in(&bytes, (0, bytes.len()), b"moov").is_some(),
      count > 1,
      "{name}: the premise, a moov of the animated file alone"
    );
  }
}

/// **L248 — an AVIF item's failure names its stream's track** (Codex R2
/// [2]; `mov_write_ipco_tag`, `movenc.c` 3755–3770: an item a stream, in
/// their order). In a process of its own: the cover, of which AVIF writes
/// no stream, at track 0, and AV1 at track 1, configured by OBUs — its
/// sequence header and a metadata OBU of 2 048 bytes — a still AVIF of one
/// frame, written whole, then again with libavutil's allocations capped at
/// 1 500 bytes before `finish`. The cap's derivation, L222's: the item's
/// `av1C` writer opens its metadata's dynamic buffer and grows it once; its
/// growth to 2 306 bytes is refused, and the record is written of its four
/// bytes alone — AVIF's of no sequence header (1579–1580) — success
/// answered; the still file's trailer allocates nothing else past the cap,
/// `get_moov_size`'s null buffer of about 1.4 KB among it. Named: track 1's
/// description 0, its record of 4 bytes against 2 052 — the item's track
/// through the one map.
///
/// PLANT P637: the item's ordinal taken for its track.
#[cfg(feature = "test-support")]
#[test]
fn l248_an_avif_items_failure_names_its_streams_track() {
  in_its_own_process("l248_in_a_process_of_its_own");
}

/// L248's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l248_in_a_process_of_its_own() {
  if !alone_for("l248_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let (av1, frames, av1c) = unconfigured_av1(&corpus);
  let obus = [&av1c[4..], &av1_metadata_obu(2_048)].concat();
  let write = |name: &str, capped: bool| {
    let mut table: Vec<Described> = table_of(&av1, TrackKind::Video)
      .into_iter()
      .map(|row| row.with_extradata(Some(bytes_of(&obus))))
      .collect();
    table.insert(0, cover_row(&corpus));
    let mut muxer = muxer_into(&output(&corpus, name), ContainerName::new("avif"), table);
    wrote(
      muxer.write_video(VideoTrackPacket::new(TrackIndex::new(1), frames[0].clone())),
      "the frame",
    );
    if capped {
      cap(1_500);
    }
    let finished = muxer.finish();
    uncap();
    finished
  };
  write("l248.avif", false).expect("whole");
  assert_eq!(
    avif_item_av1c(&output(&corpus, "l248.avif")).map(|record| record.len()),
    Some(4 + 2_048),
    "the premise: the item's record whole, of no sequence header"
  );
  let fault = write("l248-capped.avif", true).expect_err("the item's av1C cut, not passed");
  assert_eq!(fault.stage(), MuxStage::Trailer);
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(1)),
      WrittenPart::Configuration(0),
      Finding::Length(4, 2_052)
    ))
  );
}

// ---------------------------------------------------------------------------
//  The records and the length prefixes this muxer makes itself
//  (findit-studio/mediaio#94): each held to libavformat's own conversion.
// ---------------------------------------------------------------------------

/// A VVC stream VVenC 1.13.1 made, Annex B, whole: an SPS, a PPS, an IDR
/// picture and three pictures after it, of 176x144 —
/// `vvencapp -s 176x144 -r 25 -f 4 --qp 51 --preset faster`, over frames of
/// FFmpeg's `testsrc2`. Held here as text: the corpus is made by the
/// `ffmpeg` CLI, which no build this lane meets holds libvvenc in, and
/// nothing binary is committed.
#[cfg(feature = "test-support")]
const VVENC_STREAM: &str = "00000001007900ab0220800000805880911a801cdffeb084d958c10209c00ca0c5842183110819220d487a3d\
  5a92f249a92c9116a22f1126a22452444992224d4659210b5085e10bd5a92f25ea19418b100c588081081010\
  2a102020690810102c408081104040b2080812101064081108102c8408122041a081241070832045a1049087\
  10d09723950cc118f1400000030040000006462000000001008100002c404888907d040000010039c40d0101\
  8478b45fa3ccec83d2dfbb2b9f79928e60754d05f0ef91c477339cbf8a31ad161b961d87a9017c2128ba5adf\
  0398d1378d958bc03763cb9eb30d2a712d3193073c891e337afeb0c943f41b618e6f6cf7539137b3a313f96a\
  7945ae5daba8857f2c74dddfbc2e2441359c413bd7cc7c81e506174a4341642ca08d962a9bf2d5143225bf4c\
  cf1056e4c44625de6dc82215848875ed2459ab486f6aab0a53aed6bb4bca7ec94484345a2f9913e23165f51c\
  97a27782435d046553792d2cc2ce40524a550f5be8884792a3ccb20b864492bd19535d6c00b7e80754a9d85f\
  0721d35856e7b846bca03f195cb454aa50257bb939651cd4b8223327cc6eae301dbb593783eb3fee40b58659\
  f97b5a787f5812bcfe4aa0b8a258f810d5d7ef7ce49fb8955eb3c515ddba51ff04fb07f57309340e90b660e0\
  2a498696726e9f201a048ade0866e9df37a84874f1bb916a5ad7d47b6ad1bab966872a5ff0ef5c7417c2e0c5\
  8dcd4698b021b776b9f06dc2e5a08d23fb5583d32d01a207a874abb280b2d98e47b6bd251eb804e9e7e1a212\
  67104672c5e4e599da0d77a95762f0cdffd994db5a7e4ef94046e9c91c62795caf4c5ea8bd397190c32255ef\
  0580a9c64fac9ead0ce794643cd73f0564b45df0934c415eb1498a4a58956cbae15b8890f72ba2adfc81c5d3\
  68999409ff3f5660b608a4db1773bc1c5befff18de0fe87ca12215f9fddecefb100000000100159405d12240\
  3e308f576da53a91c80000000100169401d1c8e420f8c23c55743380000000010016940991e8e56040308f25\
  60";

/// `text`'s bytes, two hexadecimal digits each.
#[cfg(feature = "test-support")]
fn unhex(text: &str) -> Vec<u8> {
  (0..text.len() / 2)
    .map(|at| u8::from_str_radix(&text[at * 2..at * 2 + 2], 16).expect("hexadecimal"))
    .collect()
}

/// A real encoder's stream, Annex B: the track it states, and its access
/// units, a packet each.
#[cfg(feature = "test-support")]
struct Encoded {
  name: &'static str,
  codec: ffmpeg_next::ffi::AVCodecID,
  /// The stream's row, of the codec tag given, afresh: a description is
  /// handed to the muxer, not cloned.
  row: Box<dyn Fn(Option<&[u8; 4]>) -> Described>,
  packets: Vec<VideoTrackPacket<Ffmpeg, FfmpegBytes>>,
}

#[cfg(feature = "test-support")]
impl Encoded {
  /// The stream the `ffmpeg` CLI made into the transport stream `path`,
  /// which carries Annex B and states it.
  fn of(name: &'static str, codec: ffmpeg_next::ffi::AVCodecID, path: PathBuf) -> Self {
    let (table, packets) = whole_track(&path, TrackKind::Video);
    let stated = stream_extradata_of(&table[0]);
    assert!(
      stated.starts_with(&[0, 0, 1]) || stated.starts_with(&[0, 0, 0, 1]),
      "{name}: the premise: an Annex B configuration"
    );
    assert!(packets.len() >= 5, "{name}: the premise: a few packets");
    let packets = packets
      .iter()
      .map(|packet| VideoTrackPacket::new(TrackIndex::new(0), video_of(packet)))
      .collect();
    let row = move |tag: Option<&[u8; 4]>| {
      let tag = tag.copied();
      reticketed(table_of(&path, TrackKind::Video).remove(0), |par| {
        use ffmpeg_next::ffi::AVColorSpace as Space;
        if let Some(tag) = tag {
          par.codec_tag = u32::from_le_bytes(tag);
        }
        // FLV's reader takes a stream of no matrix for RGB, which FLV is
        // refused for (L143).
        if par.color_space == Space::AVCOL_SPC_UNSPECIFIED {
          par.color_space = Space::AVCOL_SPC_BT709;
        }
      })
    };
    Self {
      name,
      codec,
      row: Box::new(row),
      packets,
    }
  }

  /// VVenC's stream ([`VVENC_STREAM`]), on the corpus's H.264 track's row:
  /// its SPS and PPS stated, and its four pictures a packet each, the
  /// parameter sets with the first.
  fn vvenc(corpus: &Corpus) -> Self {
    use ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VVC as VVC;
    let stream = unhex(VVENC_STREAM);
    let units: Vec<&[u8]> = mediaencode::mediaspine::nal::annexb::units(&stream).collect();
    assert_eq!(
      units.iter().map(|unit| unit[1] >> 3).collect::<Vec<_>>(),
      [15, 16, 7, 2, 2, 2],
      "the premise: an SPS, a PPS, an IDR picture and three after it"
    );
    let stated = start_coded(&units[..2]);
    let (row, frames, ..) = h264_fixture(corpus);
    let packets = [&units[..3], &units[3..4], &units[4..5], &units[5..]]
      .iter()
      .enumerate()
      .map(|(index, units)| {
        let flags = if index == 0 {
          PacketFlags::KEY
        } else {
          PacketFlags::empty()
        };
        let at = index as i64 * 40;
        video_at(
          &video_holding(&frames[0], &start_coded(units)).with_flags(flags),
          Some(at),
          at,
        )
      })
      .collect();
    Self {
      name: "vvenc",
      codec: VVC,
      row: Box::new(move |tag| restated(&row, VVC, &stated, tag, None)),
      packets,
    }
  }
}

/// A transport stream the `ffmpeg` CLI makes of an encoder a machine may
/// not hold — a hardware one: `None`, and said, where the CLI lists no
/// such encoder, or lists one that does not open here.
#[cfg(feature = "test-support")]
fn generated_where_encodable(
  corpus: &Corpus,
  name: &str,
  encoder: &str,
  args: &[&str],
) -> Option<PathBuf> {
  let listed = std::process::Command::new("ffmpeg")
    .args(["-hide_banner", "-loglevel", "error", "-encoders"])
    .output()
    .is_ok_and(|output| {
      String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some(encoder))
    });
  if !listed {
    eprintln!("skip: the `ffmpeg` CLI holds no {encoder}: its streams are not among the laws'");
    return None;
  }
  let out = output(corpus, name);
  let made = std::process::Command::new("ffmpeg")
    .args(["-y", "-loglevel", "error"])
    .args(args)
    .arg(&out)
    .status()
    .is_ok_and(|status| status.success());
  if !made {
    eprintln!(
      "skip: {encoder} is listed and does not open here: its streams are not among the laws'"
    );
    return None;
  }
  Some(out)
}

/// The real encoders' streams the #94 laws run over: x264's and x265's, of
/// a few of their profiles and tools each; VideoToolbox's H.264 and HEVC,
/// where the machine holds them; and VVenC's.
#[cfg(feature = "test-support")]
fn encoded_streams(corpus: &Corpus) -> Vec<Encoded> {
  use ffmpeg_next::ffi::AVCodecID::{AV_CODEC_ID_H264 as H264, AV_CODEC_ID_HEVC as HEVC};
  const SOURCE: [&str; 4] = [
    "-f",
    "lavfi",
    "-i",
    "testsrc2=size=64x64:rate=25:duration=0.4",
  ];
  const LARGER: [&str; 4] = [
    "-f",
    "lavfi",
    "-i",
    "testsrc2=size=320x240:rate=25:duration=0.4",
  ];
  let made = |name: &'static str, encoder: &[&str], args: &[&str]| {
    generated(
      corpus,
      &format!("l249-{name}.ts"),
      &[&SOURCE[..], encoder, args].concat(),
    )
  };
  let x264 = |name, args: &[&str]| Encoded::of(name, H264, made(name, &["-c:v", "libx264"], args));
  let x265 = |name, format: &str, params: &str| {
    let params = format!("log-level=error{params}");
    Encoded::of(
      name,
      HEVC,
      made(
        name,
        &["-c:v", "libx265"],
        &["-pix_fmt", format, "-x265-params", &params],
      ),
    )
  };
  let mut streams = vec![
    x264(
      "x264-baseline",
      &["-profile:v", "baseline", "-pix_fmt", "yuv420p"],
    ),
    x264(
      "x264-high",
      &["-profile:v", "high", "-bf", "2", "-pix_fmt", "yuv420p"],
    ),
    x264(
      "x264-high10",
      &["-profile:v", "high10", "-pix_fmt", "yuv420p10le"],
    ),
    x264(
      "x264-high444",
      &["-profile:v", "high444", "-pix_fmt", "yuv444p"],
    ),
    x265("x265-main", "yuv420p", ""),
    x265("x265-main10", "yuv420p10le", ""),
    x265(
      "x265-hrd",
      "yuv420p",
      ":vbv-bufsize=500:vbv-maxrate=500:hrd=1",
    ),
    x265("x265-no-wpp", "yuv420p", ":wpp=0:bframes=0"),
  ];
  for (name, encoder, codec) in [
    ("vt-h264", "h264_videotoolbox", H264),
    ("vt-hevc", "hevc_videotoolbox", HEVC),
  ] {
    let args = [&LARGER[..], &["-c:v", encoder, "-pix_fmt", "yuv420p"]].concat();
    if let Some(path) =
      generated_where_encodable(corpus, &format!("l249-{name}.ts"), encoder, &args)
    {
      streams.push(Encoded::of(name, codec, path));
    }
  }
  streams.push(Encoded::vvenc(corpus));
  streams
}

/// The containers a stream of `codec` is written into: each its file's
/// ending, its name, the codec tag the track states, and whether its record
/// declares its parameter sets' arrays complete — MP4's `hvc1` and `vvc1`,
/// and FLV's VVC (`movenc.c` 1645–1650, 1716–1721; `flvenc.c` 889–891;
/// `matroskaenc.c` 1176–1179).
#[cfg(feature = "test-support")]
fn roads(
  codec: ffmpeg_next::ffi::AVCodecID,
) -> Vec<(&'static str, ContainerName, Option<&'static [u8; 4]>, bool)> {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let (mov, flv) = (|| ContainerName::new("mov"), || ContainerName::new("flv"));
  match codec {
    Id::AV_CODEC_ID_H264 => vec![
      ("mp4", ContainerName::MP4, None, false),
      ("mov", mov(), None, false),
      ("mkv", ContainerName::MATROSKA, None, false),
      ("flv", flv(), None, false),
    ],
    Id::AV_CODEC_ID_HEVC => vec![
      ("hev1.mp4", ContainerName::MP4, Some(b"hev1"), false),
      ("hvc1.mp4", ContainerName::MP4, Some(b"hvc1"), true),
      // No tag stated: MP4's first of the codec, `hev1`.
      ("mp4", ContainerName::MP4, None, false),
      ("mov", mov(), None, false),
      ("mkv", ContainerName::MATROSKA, None, false),
      ("flv", flv(), None, false),
    ],
    _ => vec![
      ("vvc1.mp4", ContainerName::MP4, Some(b"vvc1"), true),
      ("vvi1.mp4", ContainerName::MP4, Some(b"vvi1"), false),
      // No tag stated: MP4's first of the codec, `vvc1`.
      ("mp4", ContainerName::MP4, None, true),
      ("mkv", ContainerName::MATROSKA, None, false),
      ("flv", flv(), None, true),
    ],
  }
}

/// The record the pure layer makes of the Annex B configuration `stated`,
/// of `codec`, its arrays `complete` or not
/// (`mediaspine::nal::record`).
#[cfg(feature = "test-support")]
fn pure_record(codec: ffmpeg_next::ffi::AVCodecID, stated: &[u8], complete: bool) -> Vec<u8> {
  use ffmpeg_next::ffi::AVCodecID as Id;
  use mediaencode::mediaspine::nal::record::{Avcc, Hvcc, Vvcc};
  macro_rules! written {
    ($record:expr) => {{
      let record = $record.expect("a record");
      let mut out = vec![0_u8; record.len()];
      assert_eq!(record.write(&mut out), Ok(out.len()));
      out
    }};
  }
  match codec {
    Id::AV_CODEC_ID_H264 => written!(Avcc::of(stated)),
    Id::AV_CODEC_ID_HEVC => written!(Hvcc::of(stated, complete)),
    _ => written!(Vvcc::of(stated, complete)),
  }
}

/// Where the files `a` and `b` first differ, and the sizes of both; `None`
/// of two that are one, byte for byte — but for what libavformat draws at
/// random for each Matroska file it writes, which is no part of what
/// either road wrote: its SegmentUID, 16 bytes, and each track's UID, 8,
/// in its entry and in its tags' target (`mkv_init`, `matroskaenc.c`
/// 3555–3561, 3596–3600; written at 2616–2624, 1961 and 2369), and the
/// CRC-32 of each element that holds one — the segment's information, its
/// tracks and its tags.
#[cfg(feature = "test-support")]
fn differing(a: &Path, b: &Path) -> Option<(usize, usize, usize)> {
  let read = |path: &Path| {
    let mut bytes = std::fs::read(path).expect("the file");
    if bytes.starts_with(&[0x1A, 0x45, 0xDF, 0xA3]) {
      let places = |bytes: &[u8], element: &[u8]| -> Vec<usize> {
        bytes
          .windows(element.len())
          .enumerate()
          .filter(|(_, window)| *window == element)
          .map(|(at, _)| at + element.len())
          .collect()
      };
      // Each element's id and its size, then the bytes drawn.
      for (element, drawn) in [
        ([0x73, 0xA4, 0x90], 16),
        ([0x73, 0xC5, 0x88], 8),
        ([0x63, 0xC5, 0x88], 8),
      ] {
        for at in places(&bytes, &element) {
          let end = (at + drawn).min(bytes.len());
          bytes[at..end].fill(0);
        }
      }
      // Each master's id, its size — as many bytes as its first's leading
      // zeros say — and its first child, the CRC-32's id and size of 4.
      for master in [
        [0x15, 0x49, 0xA9, 0x66],
        [0x16, 0x54, 0xAE, 0x6B],
        [0x12, 0x54, 0xC3, 0x67],
      ] {
        for at in places(&bytes, &master) {
          let Some(&first) = bytes.get(at) else {
            continue;
          };
          let crc = at + first.leading_zeros() as usize + 1;
          if bytes.get(crc..crc + 2) == Some(&[0xBF, 0x84][..]) && crc + 6 <= bytes.len() {
            bytes[crc + 2..crc + 6].fill(0);
          }
        }
      }
    }
    bytes
  };
  let (a, b) = (read(a), read(b));
  (a != b).then(|| {
    let at = a
      .iter()
      .zip(&b)
      .position(|(a, b)| a != b)
      .unwrap_or(a.len().min(b.len()));
    (at, a.len(), b.len())
  })
}

/// The pictures FFmpeg's decoder makes of `path`'s video stream, counted;
/// `None` where the libavcodec this lane is linked with holds no decoder
/// of its codec.
#[cfg(feature = "test-support")]
fn decoded_pictures(path: &Path) -> Option<usize> {
  use ffmpeg_next::{codec::context::Context, format, frame, media::Type};
  let mut input = format::input(path).expect("open");
  let stream = input.streams().best(Type::Video).expect("a video stream");
  let index = stream.index();
  let mut decoder = Context::from_parameters(stream.parameters())
    .expect("a context of the stream's parameters")
    .decoder()
    .video()
    .ok()?;
  let mut picture = frame::Video::empty();
  let mut pictures = 0;
  for (stream, packet) in input.packets() {
    if stream.index() != index {
      continue;
    }
    decoder
      .send_packet(&packet)
      .unwrap_or_else(|error| panic!("{}: a packet the decoder takes: {error}", path.display()));
    while decoder.receive_frame(&mut picture).is_ok() {
      pictures += 1;
    }
  }
  decoder.send_eof().expect("the end");
  while decoder.receive_frame(&mut picture).is_ok() {
    pictures += 1;
  }
  Some(pictures)
}

/// **L249 — a real encoder's stream is written as libavformat's own
/// conversion writes it, and read back whole**
/// (findit-studio/mediaio#94). x264's, x265's, VideoToolbox's and VVenC's
/// streams, Annex B, each into every container that holds it as a record
/// and length prefixes — MP4 under each sample entry, MOV, Matroska, FLV —
/// twice: by this muxer's own record and rewrite, and by libavformat's
/// conversion (the open's hook). The premise is asked of each muxer: the
/// track's records its own, or libavformat's. Then:
///
/// - the two files are one, byte for byte. No stream here reaches a case
///   where the pure layer's record is on purpose not FFmpeg's
///   (`mediaspine::nal::record`'s table): VVenC's writes no general
///   constraint information (`gci_present_flag` 0) and no sub-layer's
///   level, of which the record is 14496-15's and not the conversion's
///   (L256, L255);
/// - the configuration FFmpeg's demuxer reads back is the record the pure
///   layer makes of the stated one, byte for byte — so that record is the
///   one FFmpeg's writer made of it here, in this process, of this
///   libavformat;
/// - the demuxer reads back a packet of each written, and FFmpeg's decoder
///   makes a picture of each.
///
/// PLANT: a record's field written of another value — `hvcC`'s
/// `min_spatial_segmentation_idc`, `avcC`'s chroma format — or a packet's
/// unit left behind its start code: the files differ.
#[cfg(feature = "test-support")]
#[test]
fn l249_a_real_encoders_stream_is_written_as_libavformats_conversion_writes_it() {
  let Some(corpus) = Corpus::new() else { return };
  let streams = encoded_streams(&corpus);
  let mut undecoded = Vec::new();
  for stream in &streams {
    for (road, container, tag, complete) in roads(stream.codec) {
      let what = format!("{}, {road}", stream.name);
      let write = |converting: bool| {
        let by = if converting { "ffmpeg" } else { "own" };
        let target = output(&corpus, &format!("l249-{}-{by}.{road}", stream.name));
        let table = vec![(stream.row)(tag)];
        let mut muxer = if converting {
          muxer_converting(&target, container.clone(), table)
        } else {
          muxer_into(&target, container.clone(), table)
        };
        assert_eq!(
          muxer.records_made(),
          [(!converting).then_some(true)],
          "{what}, {by}: the premise: whose the track's records are"
        );
        for packet in &stream.packets {
          wrote(muxer.write_video(packet.clone()), &what);
        }
        muxer
          .finish()
          .unwrap_or_else(|fault| panic!("{what}, {by}: {fault:?}"));
        target
      };
      let (own, converted) = (write(false), write(true));
      assert_eq!(
        differing(&own, &converted),
        None,
        "{what}: the file libavformat's conversion writes, byte for byte"
      );
      let stated = stream_extradata_of(&(stream.row)(tag));
      let back = table_of(&own, TrackKind::Video).remove(0);
      assert_eq!(
        back.side_data().extradata(),
        pure_record(stream.codec, &stated, complete),
        "{what}: the record read back, the pure layer's of the stated configuration"
      );
      assert_eq!(
        packets(&own)[0].len(),
        stream.packets.len(),
        "{what}: a packet read back of each written"
      );
      match decoded_pictures(&own) {
        Some(pictures) => assert_eq!(
          pictures,
          stream.packets.len(),
          "{what}: a picture decoded of each packet"
        ),
        None => undecoded.push(what),
      }
    }
  }
  if !undecoded.is_empty() {
    eprintln!("skip: no decoder in this libavcodec, the files not decoded: {undecoded:?}");
  }
  let names: Vec<&str> = streams.iter().map(|stream| stream.name).collect();
  eprintln!("L249 ran over {names:?}");
}

/// `config`'s units, each behind a 3-byte start code where it stood behind
/// one of four, and of four where of three: the same parameter sets, and
/// other bytes.
#[cfg(feature = "test-support")]
fn other_start_codes(config: &[u8]) -> Vec<u8> {
  let code: &[u8] = if config.starts_with(&[0, 0, 0, 1]) {
    &[0, 0, 1]
  } else {
    &[0, 0, 0, 1]
  };
  let other: Vec<u8> = mediaencode::mediaspine::nal::annexb::units(config)
    .flat_map(|unit| [code, unit].concat())
    .collect();
  assert_ne!(other, config, "the premise: other bytes");
  other
}

/// **L250 — a packet's new Annex B configuration is made a record of in
/// its turn, and one that makes the record in use is no new one**
/// (findit-studio/mediaio#94; `movenc.c` 7046–7074; `flvenc.c` 1255–1264;
/// `matroskaenc.c` 3114–3118). Two streams of one encoder, of two picture
/// sizes — x264's, and x265's — each a key frame every five: the first's
/// five packets, then the second's from its second key frame, that packet
/// bringing the second's configuration as new extradata, Annex B.
///
/// - Into MP4, FLV and Matroska, by this muxer's own records and by
///   libavformat's conversion: the files are one, byte for byte — MP4's
///   second sample description and FLV's second sequence header the record
///   libavformat's writer makes, Matroska's block as it ignores the
///   configuration — and every picture decodes.
/// - A later packet restating the configuration in use behind other start
///   codes: other bytes, and the same record. libavformat holds this
///   muxer's records and compares those, so the file is the one written of
///   no restatement, byte for byte; left its own conversion it holds the
///   bytes, and writes a third description, a third sequence header, of
///   the same record — the premise that the bytes do differ.
///
/// PLANT: the new configuration handed to libavformat as it is stated:
/// MP4's description written by its own conversion, the cap's laws red
/// (L221), and the restatement a description more.
#[cfg(feature = "test-support")]
#[test]
fn l250_a_new_annex_b_configuration_is_made_a_record_of_in_its_turn() {
  use ffmpeg_next::ffi::{
    AVCodecID::{AV_CODEC_ID_H264 as H264, AV_CODEC_ID_HEVC as HEVC},
    AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA as NEW,
  };
  let Some(corpus) = Corpus::new() else { return };
  let source = |size: &str, name: &str, encoder: &[&str]| {
    let input = format!("testsrc2=size={size}:rate=25:duration=0.4");
    generated(
      &corpus,
      name,
      &[&["-f", "lavfi", "-i", &input][..], encoder].concat(),
    )
  };
  let x264: &[&str] = &[
    "-c:v",
    "libx264",
    "-profile:v",
    "baseline",
    "-pix_fmt",
    "yuv420p",
    "-g",
    "5",
  ];
  let x265: &[&str] = &[
    "-c:v",
    "libx265",
    "-pix_fmt",
    "yuv420p",
    "-x265-params",
    "log-level=error:keyint=5:min-keyint=5:bframes=0",
  ];
  for (name, codec, encoder) in [("x264", H264, x264), ("x265", HEVC, x265)] {
    let first = Encoded::of(
      name,
      codec,
      source("64x64", &format!("l250-{name}-a.ts"), encoder),
    );
    let second = Encoded::of(
      name,
      codec,
      source("96x64", &format!("l250-{name}-b.ts"), encoder),
    );
    let (stated, other) = (
      stream_extradata_of(&(first.row)(None)),
      stream_extradata_of(&(second.row)(None)),
    );
    assert_ne!(
      pure_record(codec, &stated, false),
      pure_record(codec, &other, false),
      "{name}: the premise: two records"
    );
    assert!(
      first.packets.len() == 10 && second.packets.len() == 10,
      "{name}: the premise: ten packets each"
    );
    assert!(
      second.packets[5]
        .packet()
        .flags()
        .contains(PacketFlags::KEY),
      "{name}: the premise: a key frame every five"
    );
    let bringing = |index: usize, config: &[u8]| {
      let mut packet = second.packets[index].packet().clone();
      packet.extra_mut().set_side_data(vec![side(NEW, config)]);
      VideoTrackPacket::new(TrackIndex::new(0), packet)
    };
    let restated = other_start_codes(&other);
    for (ending, container) in [
      ("mp4", ContainerName::MP4),
      ("flv", ContainerName::new("flv")),
      ("mkv", ContainerName::MATROSKA),
    ] {
      let what = format!("{name}, {ending}");
      // The first's five, then the second's from its packet 5, which
      // brings its configuration; its packet 7 restating it where
      // `restating`.
      let write = |converting: bool, restating: bool| {
        let target = output(
          &corpus,
          &format!(
            "l250-{name}-{}-{}.{ending}",
            u8::from(converting),
            u8::from(restating)
          ),
        );
        let table = vec![(first.row)(None)];
        let mut muxer = if converting {
          muxer_converting(&target, container.clone(), table)
        } else {
          muxer_into(&target, container.clone(), table)
        };
        for packet in &first.packets[..5] {
          wrote(muxer.write_video(packet.clone()), &what);
        }
        wrote(muxer.write_video(bringing(5, &other)), &what);
        wrote(muxer.write_video(second.packets[6].clone()), &what);
        if restating {
          wrote(muxer.write_video(bringing(7, &restated)), &what);
        } else {
          wrote(muxer.write_video(second.packets[7].clone()), &what);
        }
        for packet in &second.packets[8..] {
          wrote(muxer.write_video(packet.clone()), &what);
        }
        assert_eq!(
          muxer.records_made(),
          [(!converting).then_some(true)],
          "{what}: whose the track's records are"
        );
        muxer
          .finish()
          .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
        target
      };
      let own = write(false, false);
      let converted = write(true, false);
      assert_eq!(
        differing(&own, &converted),
        None,
        "{what}: the file libavformat's conversion writes, byte for byte"
      );
      assert_eq!(
        decoded_pictures(&own),
        Some(10),
        "{what}: a picture of each packet, of both sizes"
      );
      // How many configurations the file holds: MP4's sample descriptions,
      // FLV's sequence headers.
      let configurations = |path: &Path| match ending {
        "mp4" => Some(written_entries(path, 78)[0].len()),
        "flv" => Some(flv_sequence_starts(path).len()),
        _ => None,
      };
      if let Some(held) = configurations(&own) {
        assert_eq!(held, 2, "{what}: the stated one, and the one brought");
        let record = pure_record(codec, &other, false);
        let bytes = std::fs::read(&own).expect("the file");
        assert!(
          bytes
            .windows(record.len())
            .any(|window| window == record.as_slice()),
          "{what}: the second, the record the pure layer makes of the configuration brought"
        );
      }
      // The restatement: no new record, the file as of none; a
      // configuration more where libavformat compares the bytes.
      let own_restating = write(false, true);
      assert_eq!(
        differing(&own_restating, &own),
        None,
        "{what}: a configuration restated behind other start codes, the file as of none"
      );
      if let Some(held) = configurations(&write(true, true)) {
        assert_eq!(
          held, 3,
          "{what}: the premise: other bytes, a configuration more to libavformat's conversion"
        );
      }
    }
  }
}

/// **L251 — a configuration no record is made of is libavformat's to
/// convert, and the packets under it with it; the next a record is made of
/// brings both back** (findit-studio/mediaio#94; `movenc.c` 7046–7074,
/// 7083–7160; `flvenc.c` 1255–1264, 1315–1327; `hevc.c` 1401–1406; `avc.c`
/// 43–48). Two configurations a packet may bring a track whose records are
/// this muxer's, which it makes no record of: HEVC's of an alpha layer,
/// whose units above the base libavformat's writer places (L141), and
/// H.264's that is neither a record nor Annex B, which the writer writes
/// as it is. Each is handed to libavformat as it is stated, and
/// libavformat rewrites the packets while it is the one in use — MP4's by
/// the sample description, FLV's by the stream's extradata — where this
/// muxer rewrote them under its own record.
///
/// Five packets, each a frame behind in-band parameter sets where HEVC's:
/// one under the stated configuration, one bringing the configuration no
/// record is made of, one under it, one bringing the stated configuration
/// back, one under that. By this muxer's records and by libavformat's
/// conversion the file is one, byte for byte — MP4 under `hev1` and under
/// `hvc1`, whose samples drop the parameter sets by either rewriter, and
/// FLV; and the track tells which of the two rewrote each.
///
/// PLANT: the packet under a configuration left to libavformat rewritten
/// by this muxer too: libavformat's conversion finds no start code in it
/// and writes the whole behind a length more; the packet under the record
/// brought back left as it is: a sample of start codes.
#[cfg(feature = "test-support")]
#[test]
fn l251_a_configuration_no_record_is_made_of_is_left_to_libavformat_with_its_packets() {
  use ffmpeg_next::ffi::{
    AVCodecID::{AV_CODEC_ID_H264 as H264, AV_CODEC_ID_HEVC as HEVC},
    AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA as NEW,
  };
  let Some(corpus) = Corpus::new() else { return };
  // HEVC: a slice, and one behind the parameter sets a key frame repeats.
  let slice = escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42]);
  let (row, frames) = recoded_fixture(&corpus, &start_coded(&[&slice]));
  let hevc_frames: Vec<Video> = [
    start_coded(&[
      &hevc_vps(0, None),
      &hevc_sps(0, 0, 1, None),
      &hevc_pps(),
      &slice,
    ]),
    start_coded(&[&slice]),
    start_coded(&[&hevc_pps(), &slice, &slice]),
  ]
  .iter()
  .zip(&frames)
  .map(|(bytes, frame)| video_holding(frame, bytes))
  .collect();
  let alpha = start_coded(&[
    &hevc_vps(0, Some(1)),
    &hevc_sps(0, 0, 1, None),
    &hevc_pps(),
    &hevc_sps(1, 0, 0, None),
    &hevc_pps_of(1),
  ]);
  // H.264: the corpus's frames behind start codes, and a configuration
  // that opens on neither a start code nor a record's version.
  let (h264_row, h264_frames, sps, pps) = h264_fixture(&corpus);
  let stated_h264 = start_coded(&[&sps, &pps]);
  let neither = [&sps[..], &pps[..]].concat();
  assert!(
    neither.len() > 6 && neither[0] != 1 && !neither.starts_with(&[0, 0]),
    "the premise: neither a record nor Annex B"
  );
  let hevc_base = hevc_base();
  let mp4 = ContainerName::MP4;
  let flv = ContainerName::new("flv");
  type Tag = Option<&'static [u8; 4]>;
  let cases: [(
    &str,
    _,
    Tag,
    &ContainerName,
    &str,
    &[u8],
    &[u8],
    &[Video],
    &Described,
  ); 5] = [
    (
      "hev1",
      HEVC,
      Some(b"hev1"),
      &mp4,
      "mp4",
      &hevc_base,
      &alpha,
      &hevc_frames,
      &row,
    ),
    (
      "hvc1",
      HEVC,
      Some(b"hvc1"),
      &mp4,
      "mp4",
      &hevc_base,
      &alpha,
      &hevc_frames,
      &row,
    ),
    (
      "hevc",
      HEVC,
      None,
      &flv,
      "flv",
      &hevc_base,
      &alpha,
      &hevc_frames,
      &row,
    ),
    (
      "avc1",
      H264,
      None,
      &mp4,
      "mp4",
      &stated_h264,
      &neither,
      &h264_frames,
      &h264_row,
    ),
    (
      "h264",
      H264,
      None,
      &flv,
      "flv",
      &stated_h264,
      &neither,
      &h264_frames,
      &h264_row,
    ),
  ];
  for (name, codec, tag, container, ending, stated, left, frames, row) in cases {
    let what = format!("{name}, {ending}");
    let bringing = |frame: &Video, config: &[u8], at: i64| {
      let mut packet = frame.clone();
      packet.extra_mut().set_side_data(vec![side(NEW, config)]);
      video_at(&packet, Some(at), at)
    };
    let write = |converting: bool| {
      let target = output(
        &corpus,
        &format!("l251-{name}-{}.{ending}", u8::from(converting)),
      );
      let table = vec![restated(row, codec, stated, tag, None)];
      let mut muxer = if converting {
        muxer_converting(&target, container.clone(), table)
      } else {
        muxer_into(&target, container.clone(), table)
      };
      // Whose the rewrite of the next packet is: this muxer's, under a
      // record it made; libavformat's, under a configuration left to it.
      let whose = |muxer: &FfmpegOwnedMuxer<File>, own: bool, when: &str| {
        assert_eq!(
          muxer.records_made(),
          [(!converting).then_some(own)],
          "{what}: {when}"
        );
      };
      whose(&muxer, true, "at the open");
      wrote(muxer.write_video(video_at(&frames[0], Some(0), 0)), &what);
      wrote(muxer.write_video(bringing(&frames[1], left, 40)), &what);
      whose(&muxer, false, "a configuration no record is made of");
      wrote(muxer.write_video(video_at(&frames[2], Some(80), 80)), &what);
      whose(&muxer, false, "a packet under it");
      wrote(muxer.write_video(bringing(&frames[0], stated, 120)), &what);
      whose(&muxer, true, "the stated configuration brought back");
      wrote(
        muxer.write_video(video_at(&frames[1], Some(160), 160)),
        &what,
      );
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
      target
    };
    let (own, converted) = (write(false), write(true));
    assert_eq!(
      differing(&own, &converted),
      None,
      "{what}: the file libavformat's conversion writes, byte for byte"
    );
    assert_eq!(packets(&own)[0].len(), 5, "{what}: five packets read back");
  }
}

/// **L252 — MP4's packet of bytes whose rewrite is none is refused by
/// name** (findit-studio/mediaio#94; `nal.c` 74–111; `hevc.c` 1204–1250;
/// `movenc.c` 7083–7160, 7433–7443). libavformat's own conversion writes a
/// sample of no bytes of a packet that holds no unit — no start code, or
/// under `hvc1` parameter sets alone — its rewrite made after MP4 has
/// taken the packet; handed the rewrite this muxer makes, a packet of no
/// bytes, MP4 drops it before it makes a sample (7433–7443). The two files
/// would differ, so the packet is refused, [`PayloadRule::NoUnit`]:
/// nothing allocated, the packet handed back untouched, the file the one
/// written of no such packet. Under `hev1`, which keeps the parameter
/// sets, a packet of them alone is a sample like any other.
///
/// FLV and Matroska write a tag, a block, of no bytes of either road: the
/// packet is taken, the file libavformat's conversion writes, byte for
/// byte.
///
/// PLANT: the rule unjudged: MP4 drops the packet, a sample fewer than the
/// write audit counts, the finish a fault.
#[cfg(feature = "test-support")]
#[test]
fn l252_mp4s_packet_whose_rewrite_is_none_is_refused_by_name() {
  use ffmpeg_next::ffi::AVCodecID::{AV_CODEC_ID_H264 as H264, AV_CODEC_ID_HEVC as HEVC};
  let Some(corpus) = Corpus::new() else { return };
  let slice = escaped(&hevc_header(19, 0), &[0xAF, 0x88, 0x42]);
  let (row, hevc_frames) = recoded_fixture(&corpus, &start_coded(&[&slice]));
  let (h264_row, h264_frames, sps, pps) = h264_fixture(&corpus);
  let vvenc = Encoded::vvenc(&corpus);
  let vvc_frames: Vec<Video> = vvenc
    .packets
    .iter()
    .map(|packet| packet.packet().clone())
    .collect();
  let (hevc_stated, h264_stated) = (hevc_base(), start_coded(&[&sps, &pps]));
  let hevc = |tag: &'static [u8; 4]| restated(&row, HEVC, &hevc_stated, Some(tag), None);
  let h264 = || restated(&h264_row, H264, &h264_stated, None, None);
  // No start code; and parameter sets alone.
  let no_code: &[u8] = &[0x11, 0x22, 0x33];
  let sets = hevc_base();
  type Row<'a> = &'a dyn Fn() -> Described;
  let (hev1, hvc1, vvc1) = (
    || hevc(b"hev1"),
    || hevc(b"hvc1"),
    || (vvenc.row)(Some(b"vvc1")),
  );
  let mp4: [(&str, Row<'_>, &[Video], &[&[u8]], &[&[u8]]); 4] = [
    ("avc1", &h264, &h264_frames, &[no_code], &[]),
    ("hev1", &hev1, &hevc_frames, &[no_code], &[&sets]),
    ("hvc1", &hvc1, &hevc_frames, &[no_code, &sets], &[]),
    ("vvc1", &vvc1, &vvc_frames, &[no_code], &[]),
  ];
  for (name, row, frames, refused, taken) in mp4 {
    let what = format!("{name}, mp4");
    // The frames, each in its time; `between` offered after the first.
    let write = |converting: bool, between: &[&[u8]], tag: &str| {
      let target = output(&corpus, &format!("l252-{name}-{tag}.mp4"));
      let mut muxer = if converting {
        muxer_converting(&target, ContainerName::MP4, vec![row()])
      } else {
        muxer_into(&target, ContainerName::MP4, vec![row()])
      };
      let mut at = 0;
      for (index, frame) in frames.iter().take(3).enumerate() {
        wrote(muxer.write_video(video_at(frame, Some(at), at)), &what);
        at += 40;
        if index > 0 {
          continue;
        }
        for bytes in between {
          let offered = video_at(&video_holding(frame, bytes), Some(at), at);
          if converting || taken.contains(bytes) {
            wrote(muxer.write_video(offered), &what);
            at += 40;
          } else {
            let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
            assert_eq!(refusal, payload(PayloadRule::NoUnit), "{what}: {bytes:?}");
            untouched!(offered, back);
          }
        }
      }
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
      target
    };
    let plain = write(false, &[], "plain");
    assert_eq!(
      differing(&write(false, refused, "refused"), &plain),
      None,
      "{what}: a packet refused leaves the file as of none"
    );
    // The premise: libavformat's own conversion takes each, a sample of no
    // bytes — an entry more in the sample tables, and none in `mdat`.
    let sizes = |path: &Path| written_tables(path).remove(0).1;
    let converted = sizes(&write(true, refused, "converted"));
    let kept = sizes(&plain);
    assert_eq!(kept.len(), 3, "{what}: the three frames");
    assert_eq!(
      converted,
      [&kept[..1], &vec![0; refused.len()], &kept[1..]].concat(),
      "{what}: the premise: a sample of no bytes of each, of libavformat's conversion"
    );
    // A packet whose rewrite is of bytes is no such packet.
    if !taken.is_empty() {
      assert_eq!(
        differing(
          &write(false, taken, "taken"),
          &write(true, taken, "taken-converted")
        ),
        None,
        "{what}: a packet of parameter sets, kept: libavformat's conversion's file, byte for byte"
      );
    }
  }
  // FLV and Matroska: taken, a tag and a block of no bytes.
  let others: [(&str, Row<'_>, &[Video], ContainerName, &str); 4] = [
    (
      "h264",
      &h264,
      &h264_frames,
      ContainerName::new("flv"),
      "flv",
    ),
    (
      "hevc",
      &hev1,
      &hevc_frames,
      ContainerName::new("flv"),
      "flv",
    ),
    ("h264", &h264, &h264_frames, ContainerName::MATROSKA, "mkv"),
    ("hevc", &hev1, &hevc_frames, ContainerName::MATROSKA, "mkv"),
  ];
  for (name, row, frames, container, ending) in others {
    let what = format!("{name}, {ending}");
    let write = |converting: bool| {
      let target = output(
        &corpus,
        &format!("l252-{name}-{}.{ending}", u8::from(converting)),
      );
      let mut muxer = if converting {
        muxer_converting(&target, container.clone(), vec![row()])
      } else {
        muxer_into(&target, container.clone(), vec![row()])
      };
      wrote(muxer.write_video(video_at(&frames[0], Some(0), 0)), &what);
      wrote(
        muxer.write_video(video_at(&video_holding(&frames[1], no_code), Some(40), 40)),
        &what,
      );
      wrote(muxer.write_video(video_at(&frames[2], Some(80), 80)), &what);
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
      target
    };
    assert_eq!(
      differing(&write(false), &write(true)),
      None,
      "{what}: a packet of no unit: libavformat's conversion's file, byte for byte"
    );
  }
}

/// An H.264 unit of filler data, of `len` bytes of it.
#[cfg(feature = "test-support")]
fn h264_filler(len: usize) -> Vec<u8> {
  let mut unit = vec![0x0C];
  unit.extend(core::iter::repeat_n(0xFF, len));
  unit.push(0x80);
  unit
}

/// **L253 — the packet this muxer writes in place is paid for fallibly: its
/// room refused, the write is a fault by name, and the muxer goes on as it
/// stood** (findit-studio/mediaio#94; `av_new_packet`, `packet.c` 98–110;
/// `av_packet_new_side_data`, 229–248, in FFmpeg 9.0.2). In a process of its own: H.264 of
/// an Annex B configuration into MP4, the track's records this muxer's.
///
/// - A packet of a 5 KB unit, offered with libavutil's allocations capped
///   at 2 000 bytes: the one packet libavformat would be handed is not
///   allocated — a fault of the write, the base's packet never built
///   ([`OutputError::Build`]) — as the same packet's copy is not, on the
///   road libavformat's own conversion takes.
/// - A packet bringing a configuration whose record is past 1 000 bytes —
///   200 PPSs — its own bytes few, capped at 1 000: the packet is
///   allocated and the record's side data is not; the same fault.
///
/// Neither reached libavformat, so the output is not failed, and nothing
/// was recorded: the `moov`'s bound, the report and whose the track's
/// records are stand where they stood. Each offered again uncapped is
/// taken, and the file is the one never refused, byte for byte, which is
/// the one libavformat's conversion writes.
///
/// PLANT: the room's refusal unanswered — the packet handed on unwritten:
/// a sample of bytes that are not the rewrite's; a failed build recorded as
/// a write: the bound moved, the second offer a description more.
#[cfg(feature = "test-support")]
#[test]
fn l253_a_rewritten_packets_room_refused_is_a_fault_the_muxer_goes_on_from() {
  in_its_own_process("l253_in_a_process_of_its_own");
}

/// L253's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l253_in_a_process_of_its_own() {
  use ffmpeg_next::ffi::{
    AVCodecID::AV_CODEC_ID_H264 as H264, AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA as NEW,
  };
  if !alone_for("l253_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let stated = start_coded(&[&sps, &pps]);
  let large = video_at(
    &video_holding(&frames[1], &start_coded(&[&h264_filler(5_000)])),
    Some(40),
    40,
  );
  let many: Vec<&[u8]> = core::iter::once(&sps[..])
    .chain(core::iter::repeat_n(&pps[..], 200))
    .collect();
  let brought = start_coded(&many);
  assert!(
    pure_record(H264, &brought, false).len() > 1_000,
    "the premise: a record past the cap"
  );
  let mut bringing = video_holding(&frames[2], &start_coded(&[&h264_filler(100)]));
  bringing
    .extra_mut()
    .set_side_data(vec![side(NEW, &brought)]);
  let bringing = video_at(&bringing, Some(80), 80);
  let last = video_at(&frames[2], Some(120), 120);
  let open = |name: &str, converting: bool| {
    let target = output(&corpus, name);
    let table = vec![restated(&row, H264, &stated, None, None)];
    let muxer = if converting {
      muxer_converting(&target, ContainerName::MP4, table)
    } else {
      muxer_into(&target, ContainerName::MP4, table)
    };
    (target, muxer)
  };
  // The write of `packet` under the cap: a fault of the write, the packet
  // never built, and the muxer where it stood.
  let refused = |muxer: &mut FfmpegOwnedMuxer<File>,
                 packet: &VideoTrackPacket<Ffmpeg, FfmpegBytes>,
                 bytes: usize,
                 what: &str| {
    let stood = (
      muxer.movie_box_bound(),
      muxer.report().clone(),
      muxer.records_made(),
    );
    cap(bytes);
    let result = muxer.write_video(packet.clone());
    uncap();
    match result {
      Err(MuxError::Fault(fault)) => {
        assert_eq!(
          fault.stage(),
          MuxStage::Write {
            track: TrackIndex::new(0)
          },
          "{what}"
        );
        assert!(
          matches!(fault.error(), Some(OutputError::Build(_))),
          "{what}: {fault:?}"
        );
      }
      other => panic!(
        "{what}: {:?}",
        other.map_err(|error| error.map_packet(drop))
      ),
    }
    assert_eq!(
      (
        muxer.movie_box_bound(),
        muxer.report().clone(),
        muxer.records_made()
      ),
      stood,
      "{what}: the muxer where it stood"
    );
  };
  let first = video_at(&frames[0], Some(0), 0);
  let run = |name: &str, converting: bool, capped: bool| {
    let (target, mut muxer) = open(name, converting);
    let what = format!("{name}, capped: {capped}");
    wrote(muxer.write_video(first.clone()), &what);
    if capped {
      refused(&mut muxer, &large, 2_000, "the packet's room");
    }
    wrote(muxer.write_video(large.clone()), &what);
    if capped && !converting {
      refused(&mut muxer, &bringing, 1_000, "the record's room");
    }
    wrote(muxer.write_video(bringing.clone()), &what);
    wrote(muxer.write_video(last.clone()), &what);
    muxer
      .finish()
      .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
    target
  };
  let never = run("l253-never.mp4", false, false);
  assert_eq!(
    differing(&run("l253-refused.mp4", false, true), &never),
    None,
    "each refused, and taken again: the file never refused, byte for byte"
  );
  assert_eq!(
    written_entries(&never, 78)[0].len(),
    2,
    "the configuration brought, a description of its own"
  );
  // The road libavformat's own conversion takes: the packet's copy refused
  // the same, and the same file.
  assert_eq!(
    differing(&run("l253-converted.mp4", true, true), &never),
    None,
    "the file libavformat's conversion writes, byte for byte"
  );
}

/// **L254 — a rewritten packet costs one allocation, of its own size, and
/// nothing that grows with it** (findit-studio/mediaio#94; the owner's
/// constraint: the exact size computed first, allocated once and fallibly,
/// written in place, nothing growing on the per-packet path). In a process
/// of its own, for libavutil's cap.
///
/// - **This muxer's side.** Six packets into MP4 (`avc1`, `hev1`, `hvc1`),
///   FLV and Matroska, by this muxer's own rewrite: once each a unit of 100
///   bytes, once each 41 units and 24 KB behind in-band parameter sets.
///   What the writes allocate of Rust's allocator is the same to the byte —
///   the rewrite counted in place and written into libavformat's packet,
///   no buffer of this muxer's between — and the same as the writes of the
///   road that hands libavformat the packet as it is.
/// - **libavutil's side.** MP4 under `hvc1`, a packet of a 100 KB slice
///   behind its parameter sets, which the sample drops: with libavutil's
///   allocations capped a byte under the sample's size and the packet's
///   padding the write is refused, the packet not built (L253); capped at
///   exactly that, it is taken. So libavformat is handed one allocation of
///   the size counted, and movenc makes none larger of it. The premise:
///   libavformat's own conversion, the cap at the packet's own size and
///   padding so that its copy is made, rewrites it through a dynamic buffer
///   grown by halves past the cap (`ff_hevc_annexb2mp4`, `hevc.c`
///   1204–1250; `aviobuf.c` 1281–1311) — a sample of no bytes, named at
///   `finish` (L224).
///
/// PLANT: the rewrite made in a buffer of the muxer's and copied: the 24 KB
/// packets' writes 24 KB of Rust's allocator dearer each; the room
/// allocated with slack, or doubled: taken under the cap a byte short.
#[cfg(feature = "test-support")]
#[test]
fn l254_a_rewritten_packet_costs_one_allocation_of_its_own_size() {
  in_its_own_process("l254_in_a_process_of_its_own");
}

/// L254's body, alone in its process.
#[cfg(feature = "test-support")]
#[test]
fn l254_in_a_process_of_its_own() {
  use ffmpeg_next::ffi::AVCodecID::{AV_CODEC_ID_H264 as H264, AV_CODEC_ID_HEVC as HEVC};
  if !alone_for("l254_in_a_process_of_its_own") {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, sps, pps) = h264_fixture(&corpus);
  let frame = &frames[0];
  let h264_stated = start_coded(&[&sps, &pps]);
  let hevc_stated = hevc_base();
  // A slice of `len` bytes after its header, none of them a start code's.
  let h264_slice = |len: usize| [&[0x65][..], &vec![0x55; len]].concat();
  let hevc_slice = |len: usize| [&hevc_header(19, 0)[..], &vec![0x55; len]].concat();
  let (vps, hevc_sps, hevc_pps) = (hevc_vps(0, None), hevc_sps(0, 0, 1, None), hevc_pps());
  // A packet of one small unit; and one of parameter sets, a 20 KB unit
  // and forty of 100 bytes.
  let h264_packets = {
    let small = start_coded(&[&h264_slice(100)]);
    let (large, unit) = (h264_slice(20_000), h264_slice(100));
    let mut units: Vec<&[u8]> = vec![&sps, &pps, &large];
    units.extend(core::iter::repeat_n(&unit[..], 40));
    (small, start_coded(&units))
  };
  let hevc_packets = {
    let small = start_coded(&[&hevc_slice(100)]);
    let (large, unit) = (hevc_slice(20_000), hevc_slice(100));
    let mut units: Vec<&[u8]> = vec![&vps, &hevc_sps, &hevc_pps, &large];
    units.extend(core::iter::repeat_n(&unit[..], 40));
    (small, start_coded(&units))
  };
  let h264 = || restated(&row, H264, &h264_stated, None, None);
  let hevc = |tag: Option<&'static [u8; 4]>| restated(&row, HEVC, &hevc_stated, tag, None);
  let (hev1, hvc1, untagged) = (
    || hevc(Some(b"hev1")),
    || hevc(Some(b"hvc1")),
    || hevc(None),
  );
  type Row<'a> = &'a dyn Fn() -> Described;
  let (flv, mkv) = (ContainerName::new("flv"), ContainerName::MATROSKA);
  let roads: [(&str, Row<'_>, &(Vec<u8>, Vec<u8>), ContainerName, &str); 6] = [
    ("avc1", &h264, &h264_packets, ContainerName::MP4, "mp4"),
    ("hev1", &hev1, &hevc_packets, ContainerName::MP4, "mp4"),
    ("hvc1", &hvc1, &hevc_packets, ContainerName::MP4, "mp4"),
    ("h264", &h264, &h264_packets, flv.clone(), "flv"),
    ("hevc", &untagged, &hevc_packets, flv, "flv"),
    ("hevc", &untagged, &hevc_packets, mkv, "mkv"),
  ];
  for (name, row, (small, large), container, ending) in roads {
    let what = format!("{name}, {ending}");
    // What six writes allocate of Rust's allocator, the packets made
    // before them.
    let spent = |converting: bool, bytes: &[u8]| {
      let target = output(
        &corpus,
        &format!(
          "l254-{name}-{}-{}.{ending}",
          u8::from(converting),
          bytes.len()
        ),
      );
      let mut muxer = if converting {
        muxer_converting(&target, container.clone(), vec![row()])
      } else {
        muxer_into(&target, container.clone(), vec![row()])
      };
      let held = video_holding(frame, bytes);
      let mut spent = 0;
      for index in 0..6 {
        let packet = video_at(&held, Some(40 * index), 40 * index);
        let before = allocated();
        let result = muxer.write_video(packet);
        spent += allocated() - before;
        wrote(result, &what);
      }
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
      spent
    };
    let (own_small, own_large) = (spent(false, small), spent(false, large));
    let (converted_small, converted_large) = (spent(true, small), spent(true, large));
    eprintln!(
      "L254 {what}: own {own_small} and {own_large} bytes, converting {converted_small} and \
       {converted_large}"
    );
    assert!(large.len() > 24_000, "{what}: the premise: 24 KB a packet");
    assert_eq!(
      own_small, own_large,
      "{what}: nothing of this muxer's grows with the packet"
    );
    assert_eq!(
      (own_small, own_large),
      (converted_small, converted_large),
      "{what}: the rewrite allocates nothing the road that hands the packet as it is does not"
    );
  }
  // libavutil's side: `hvc1`, a slice of 100 KB behind its parameter sets.
  let slice = hevc_slice(100_000);
  let packet = start_coded(&[&vps, &hevc_sps, &hevc_pps, &slice]);
  let (small, sample) = (4 + hevc_slice(100).len(), 4 + slice.len());
  let padding = ffmpeg_next::ffi::AV_INPUT_BUFFER_PADDING_SIZE as usize;
  let first = video_at(
    &video_holding(frame, &start_coded(&[&hevc_slice(100)])),
    Some(0),
    0,
  );
  let large = video_at(&video_holding(frame, &packet), Some(40), 40);
  let open = |name: &str, converting: bool| {
    let target = output(&corpus, name);
    let muxer = if converting {
      muxer_converting(&target, ContainerName::MP4, vec![hvc1()])
    } else {
      muxer_into(&target, ContainerName::MP4, vec![hvc1()])
    };
    (target, muxer)
  };
  let (own, mut muxer) = open("l254-own.mp4", false);
  wrote(muxer.write_video(first.clone()), "the first");
  cap(sample + padding - 1);
  let short = muxer.write_video(large.clone());
  uncap();
  match short {
    Err(MuxError::Fault(fault)) => assert!(
      matches!(fault.error(), Some(OutputError::Build(_))),
      "a byte short: {fault:?}"
    ),
    other => panic!(
      "a byte short: {:?}",
      other.map_err(|error| error.map_packet(drop))
    ),
  }
  cap(sample + padding);
  let exact = muxer.write_video(large.clone());
  uncap();
  wrote(exact, "the sample's size and its padding");
  muxer.finish().expect("finished");
  assert_eq!(
    written_tables(&own)[0].1,
    [small as u32, sample as u32],
    "the samples, the second of the size counted"
  );
  // The premise: libavformat's own conversion, its copy of the packet
  // made, grows a buffer past the cap, and writes a sample of no bytes.
  let (_, mut muxer) = open("l254-converted-capped.mp4", true);
  wrote(muxer.write_video(first.clone()), "the first");
  cap(packet.len() + padding);
  let taken = muxer.write_video(large.clone());
  uncap();
  wrote(taken, "the premise: the conversion's failure unanswered");
  let fault = muxer
    .finish()
    .expect_err("the premise: a sample of no bytes");
  assert_eq!(
    written(&fault),
    Some((
      Some(TrackIndex::new(0)),
      WrittenPart::SampleSizes,
      Finding::Length(small as u64, (small + sample) as u64)
    )),
    "the premise: {fault:?}"
  );
  // And the file is the one libavformat's conversion writes uncapped.
  let (converted, mut muxer) = open("l254-converted.mp4", true);
  wrote(muxer.write_video(first), "the first");
  wrote(muxer.write_video(large), "the large");
  muxer.finish().expect("finished");
  assert_eq!(differing(&own, &converted), None, "byte for byte");
}

/// `escaped`'s bytes, each emulation prevention byte — a 3 after two zeros
/// — dropped: a NAL unit's RBSP of its payload ([`escaped`]'s inverse).
#[cfg(feature = "test-support")]
fn unescaped(escaped: &[u8]) -> Vec<u8> {
  let mut rbsp = Vec::with_capacity(escaped.len());
  let mut zeros = 0;
  for &byte in escaped {
    if zeros >= 2 && byte == 3 {
      zeros = 0;
      continue;
    }
    rbsp.push(byte);
    zeros = if byte == 0 { zeros + 1 } else { 0 };
  }
  rbsp
}

/// What [`Encoded::vvenc_edited`] writes into VVenC's SPS's profile, tier
/// and level, which VVenC writes of none of them.
#[cfg(feature = "test-support")]
#[derive(Clone, Copy, Debug)]
struct VvencEdit {
  /// The lower sub-layers, of five, each given a level.
  levelled: &'static [usize],
  /// Whether it writes its general constraint information
  /// ([`vvenc_constraint_info`]).
  gci: bool,
  sub_profiles: &'static [u32],
}

/// VVenC's SPS's frame-only and multilayer flags, then the general
/// constraint information [`VvencEdit`] writes, as the SPS writes it — the
/// bytes 14496-15's `VvcPTLRecord` holds from the flags on
/// (`general_constraint_info`): `gci_present_flag` 1, the 71 constraint
/// bits 0 (H.266, 7.3.3.2), `gci_num_additional_bits` 13 — the six flags
/// of H.266's second edition 0, and seven reserved bits, 1 and 0 by turns
/// from a 1 — then zeros to the byte. Twelve bytes.
#[cfg(feature = "test-support")]
fn vvenc_constraint_info() -> Vec<u8> {
  let mut bits = vec![true, false, true];
  bits.extend([false; 71]);
  bits.extend((0..8).rev().map(|bit| 13 >> bit & 1 == 1));
  bits.extend([false; 6]);
  bits.extend((0..7).map(|bit| bit % 2 == 0));
  bits.resize(bits.len().div_ceil(8) * 8, false);
  bits
    .chunks(8)
    .map(|byte| byte.iter().fold(0, |acc, &bit| acc << 1 | u8::from(bit)))
    .collect()
}

#[cfg(feature = "test-support")]
impl Encoded {
  /// VVenC's stream ([`VVENC_STREAM`]), its SPS's profile, tier and level
  /// edited as `edit` states, on the corpus's H.264 track's row: its SPS
  /// and PPS stated and in no packet, and its four pictures a packet each.
  ///
  /// VVenC's SPS is of six sub-layers, and its profile, tier and level —
  /// from the RBSP's third byte — frame only, of no general constraint
  /// information, no sub-layer's level and no sub-profile (H.266 7.3.3.1):
  /// its RBSP's fifth byte the frame-only flag and zeros, its sixth the five
  /// sub-layers' level flags and the reserved bits after them, all 0, its
  /// seventh `ptl_num_sub_profiles`, 0. Each edit is in whole bytes, the
  /// SPS going on after them as it was: the sub-profiles counted and put
  /// after their count; the flag of each sub-layer `i` levelled set — at
  /// bit `3 + i`, the highest sub-layer's first — and a byte of level 16,
  /// Level 1 (A.4.1), put after the flags of each set; and the fifth byte
  /// [`vvenc_constraint_info`]'s bytes.
  fn vvenc_edited(corpus: &Corpus, name: &'static str, edit: VvencEdit) -> Self {
    use ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VVC as VVC;
    let stream = unhex(VVENC_STREAM);
    let units: Vec<&[u8]> = mediaencode::mediaspine::nal::annexb::units(&stream).collect();
    assert_eq!(
      units.iter().map(|unit| unit[1] >> 3).collect::<Vec<_>>(),
      [15, 16, 7, 2, 2, 2],
      "the premise: an SPS, a PPS, an IDR picture and three after it"
    );
    let (header, payload) = units[0].split_at(2);
    let mut rbsp = unescaped(payload);
    assert_eq!(
      escaped(header, &rbsp),
      units[0],
      "the premise: the SPS's RBSP, escaped again, the SPS"
    );
    assert_eq!(
      (rbsp[1] >> 5, rbsp[4], rbsp[5], rbsp[6]),
      (5, 0x80, 0, 0),
      "the premise: six sub-layers; frame only, no general constraint information; no \
       sub-layer's level; no sub-profile"
    );
    assert!(
      edit.levelled.iter().all(|&i| i < 5),
      "the premise: lower sub-layers"
    );
    rbsp[6] = u8::try_from(edit.sub_profiles.len()).expect("the premise: a count of a byte");
    let idcs = edit.sub_profiles.iter().flat_map(|idc| idc.to_be_bytes());
    rbsp.splice(7..7, idcs);
    rbsp[5] = edit
      .levelled
      .iter()
      .fold(0, |flags, &i| flags | 1 << (3 + i));
    rbsp.splice(6..6, edit.levelled.iter().map(|_| 16));
    if edit.gci {
      rbsp.splice(4..5, vvenc_constraint_info());
    }
    let sps = escaped(header, &rbsp);
    let stated = start_coded(&[&sps, units[1]]);
    let (row, frames, ..) = h264_fixture(corpus);
    let packets = units[2..]
      .iter()
      .enumerate()
      .map(|(index, unit)| {
        let flags = if index == 0 {
          PacketFlags::KEY
        } else {
          PacketFlags::empty()
        };
        let at = index as i64 * 40;
        video_at(
          &video_holding(&frames[0], &start_coded(&[unit])).with_flags(flags),
          Some(at),
          at,
        )
      })
      .collect();
    Self {
      name,
      codec: VVC,
      row: Box::new(move |tag| restated(&row, VVC, &stated, tag, None)),
      packets,
    }
  }
}

/// **L255 — a VVC stream's sub-layers' levels, its parameter sets in the
/// record alone, are read by FFmpeg's decoder** (findit-studio/mediaio#94).
/// VVenC's stream, its SPS stating the levels of some of its lower
/// sub-layers — the lowest, two apart, all five — and its packets its
/// pictures alone, into every container that holds VVC as a record and
/// length prefixes, by this muxer's own record. 14496-15's `VvcPTLRecord`
/// writes the sub-layers' level flags from the highest lower sub-layer's
/// at the byte's top bit down, and FFmpeg's readers read them so — its
/// decoder's (`cbs_h266.c` 287–295) and its bitstream filter's
/// (`vvc_mp4toannexb.c` 103–109) — where FFmpeg's writer sets them at the
/// byte's low bits, the lowest sub-layer's at bit 0 (`vvc.c` 740–748).
/// (The bitstream filter then skips none of the levels the flags count —
/// the skip is left out, `vvc_mp4toannexb.c` 110–115 — and reads any
/// record that writes a level out of place, FFmpeg's own among them; the
/// decoder's reading is the one held here.) Then, of each:
///
/// - the premise: the track's records the muxer's own;
/// - the configuration FFmpeg's demuxer reads back is the record the pure
///   layer makes of the stated one, byte for byte;
/// - FFmpeg's decoder, where this libavcodec holds one, opens of that
///   record and makes a picture of each packet: it found the parameter
///   sets in the record, where alone they are.
///
/// PLANT: the flags written at the byte's low bits, as `vvc.c` writes them:
/// the decoder reads other levels than were written, then the arrays out
/// of place, and does not open (`vvc_decode_init`, `dec.c` 1280–1283).
#[cfg(feature = "test-support")]
#[test]
fn l255_a_vvc_streams_sub_layer_levels_in_the_record_alone_are_read_by_ffmpegs_decoder() {
  let Some(corpus) = Corpus::new() else { return };
  let decodable = ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::from(
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VVC,
  ))
  .is_some();
  for (name, levelled) in [
    ("vvenc-level-0", &[0][..]),
    ("vvenc-levels-1-3", &[1, 3]),
    ("vvenc-levels-all", &[0, 1, 2, 3, 4]),
  ] {
    let edit = VvencEdit {
      levelled,
      gci: false,
      sub_profiles: &[],
    };
    let stream = Encoded::vvenc_edited(&corpus, name, edit);
    for (road, container, tag, complete) in roads(stream.codec) {
      let what = format!("{name}, {road}");
      let own = output(&corpus, &format!("l255-{name}.{road}"));
      let mut muxer = muxer_into(&own, container, vec![(stream.row)(tag)]);
      assert_eq!(
        muxer.records_made(),
        [Some(true)],
        "{what}: the premise: the track's records the muxer's own"
      );
      for packet in &stream.packets {
        wrote(muxer.write_video(packet.clone()), &what);
      }
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
      let stated = stream_extradata_of(&(stream.row)(tag));
      assert_eq!(
        table_of(&own, TrackKind::Video)
          .remove(0)
          .side_data()
          .extradata(),
        pure_record(stream.codec, &stated, complete),
        "{what}: the record read back, the pure layer's of the stated configuration"
      );
      if decodable {
        assert_eq!(
          decoded_pictures(&own),
          Some(stream.packets.len()),
          "{what}: FFmpeg's decoder opens of the record, and makes a picture of each packet"
        );
      }
    }
  }
  if !decodable {
    eprintln!("skip: no VVC decoder in this libavcodec, the files not decoded");
  }
}

/// What FFmpeg's `vvc_mp4toannexb` makes of the `vvcC` `record` as it
/// opens (`vvc_extradata_to_annexb`, `libavcodec/bsf/vvc_mp4toannexb.c`
/// 40–191): the parameter sets it finds, behind four-byte start codes —
/// the configuration it states in its output's — or the error it opens
/// with. `None` where this libavcodec holds no such filter.
#[cfg(feature = "test-support")]
fn vvc_mp4toannexb(record: &[u8]) -> Option<Result<Vec<u8>, i32>> {
  use ffmpeg_next::ffi::{
    AV_INPUT_BUFFER_PADDING_SIZE, AVBSFContext, AVCodecID, AVMediaType, av_bsf_alloc, av_bsf_free,
    av_bsf_get_by_name, av_bsf_init, av_mallocz,
  };
  // SAFETY: the filter is libavcodec's own, looked up by its name; the
  // context is allocated by `av_bsf_alloc`, which owns its parameters, and
  // freed by `av_bsf_free` once read. The input's extradata is allocated
  // zeroed with its padding by `av_mallocz`, as the parameters' own
  // allocation is, the context freeing it with them. The output's
  // extradata is read, while the context lives, for the length it states,
  // and only where it states one.
  unsafe {
    let filter = av_bsf_get_by_name(c"vvc_mp4toannexb".as_ptr());
    if filter.is_null() {
      return None;
    }
    let mut context: *mut AVBSFContext = core::ptr::null_mut();
    assert_eq!(av_bsf_alloc(filter, &raw mut context), 0, "allocated");
    let input = (*context).par_in;
    (*input).codec_type = AVMediaType::AVMEDIA_TYPE_VIDEO;
    (*input).codec_id = AVCodecID::AV_CODEC_ID_VVC;
    let data = av_mallocz(record.len() + AV_INPUT_BUFFER_PADDING_SIZE as usize).cast::<u8>();
    assert!(!data.is_null(), "allocated");
    core::ptr::copy_nonoverlapping(record.as_ptr(), data, record.len());
    (*input).extradata = data;
    (*input).extradata_size = i32::try_from(record.len()).expect("small");
    let opened = av_bsf_init(context);
    let made = if opened < 0 {
      Err(opened)
    } else {
      let output = (*context).par_out;
      let len = usize::try_from((*output).extradata_size).expect("a length");
      if (*output).extradata.is_null() || len == 0 {
        Ok(Vec::new())
      } else {
        Ok(core::slice::from_raw_parts((*output).extradata, len).to_vec())
      }
    };
    av_bsf_free(&raw mut context);
    Some(made)
  }
}

/// **L256 — a VVC stream's general constraint information, written as
/// 14496-15 lays it out, is read past in place by FFmpeg's readers**
/// (findit-studio/mediaio#94). VVenC writes none (`gci_present_flag` 0);
/// its SPS edited to write one — no constraint, thirteen additional bits
/// ([`vvenc_constraint_info`]) — and a sub-profile, under no sub-layer's
/// level and under two, its packets its pictures alone, into every
/// container that holds VVC as a record and length prefixes, by this
/// muxer's own record. Of each:
///
/// - the premise: the track's records the muxer's own;
/// - the configuration FFmpeg's demuxer reads back is the record the pure
///   layer makes of the stated one, byte for byte: its
///   `num_bytes_constraint_info` 12 and its `general_constraint_info` the
///   SPS's own bytes from its frame-only flag to its constraint
///   information's alignment, as 14496-15 lays the field out — where
///   FFmpeg's writer writes nine bytes, of no `gci_present_flag` and no
///   additional bit (`vvc.c` 194–202, 717–738);
/// - FFmpeg's decoder, where this libavcodec holds one, opens of that
///   record and makes a picture of each packet: its reader skipped the
///   field by its count, and read the sub-layers' level flags, the levels,
///   the sub-profile and the arrays after it in place (`cbs_h266.c`
///   283–300);
/// - FFmpeg's `vvc_mp4toannexb` ([`vvc_mp4toannexb`]), where no level is
///   written, finds the stated SPS and PPS in it. Where levels are, it
///   reads them for what follows them (it skips none,
///   `vvc_mp4toannexb.c` 110–115), and makes of the record what it makes
///   of the record of the same stream of no general constraint
///   information: the field moves nothing it reads.
///
/// PLANT: the count written a byte short of the field: the decoder's
/// reader takes the field's last byte for the level flags and the rest out
/// of place, and the decoder refuses the first packet, of no parameter set
/// (`AVERROR_INVALIDDATA`). FFmpeg's nine bytes; the additional bits
/// written 0; no `gci_present_flag`: the count, or the field not the SPS's
/// bytes.
#[cfg(feature = "test-support")]
#[test]
fn l256_a_vvc_streams_general_constraint_information_is_read_past_in_place() {
  let Some(corpus) = Corpus::new() else { return };
  let decodable = ffmpeg_next::decoder::find(ffmpeg_next::codec::Id::from(
    ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VVC,
  ))
  .is_some();
  let field = vvenc_constraint_info();
  assert_eq!(field.len(), 12, "the premise: twelve bytes");
  for (name, levelled) in [("vvenc-gci", &[][..]), ("vvenc-gci-levels-1-3", &[1, 3])] {
    let edit = VvencEdit {
      levelled,
      gci: true,
      sub_profiles: &[0x1234_5678],
    };
    let stream = Encoded::vvenc_edited(&corpus, name, edit);
    let plain = Encoded::vvenc_edited(&corpus, name, VvencEdit { gci: false, ..edit });
    for (road, container, tag, complete) in roads(stream.codec) {
      let what = format!("{name}, {road}");
      let own = output(&corpus, &format!("l256-{name}.{road}"));
      let mut muxer = muxer_into(&own, container, vec![(stream.row)(tag)]);
      assert_eq!(
        muxer.records_made(),
        [Some(true)],
        "{what}: the premise: the track's records the muxer's own"
      );
      for packet in &stream.packets {
        wrote(muxer.write_video(packet.clone()), &what);
      }
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
      let stated = stream_extradata_of(&(stream.row)(tag));
      let record = table_of(&own, TrackKind::Video)
        .remove(0)
        .side_data()
        .extradata()
        .to_vec();
      assert_eq!(
        record,
        pure_record(stream.codec, &stated, complete),
        "{what}: the record read back, the pure layer's of the stated configuration"
      );
      if decodable {
        assert_eq!(
          decoded_pictures(&own),
          Some(stream.packets.len()),
          "{what}: FFmpeg's decoder opens of the record, and makes a picture of each packet"
        );
      }
      match vvc_mp4toannexb(&record) {
        None => {}
        Some(converted) if levelled.is_empty() => assert_eq!(
          converted,
          Ok(stated.clone()),
          "{what}: vvc_mp4toannexb finds the stated SPS and PPS"
        ),
        Some(converted) => {
          let none = pure_record(
            plain.codec,
            &stream_extradata_of(&(plain.row)(tag)),
            complete,
          );
          assert_eq!(
            converted,
            vvc_mp4toannexb(&none).expect("the filter"),
            "{what}: vvc_mp4toannexb makes of it what it makes of the stream's of none"
          );
        }
      }
      assert_eq!(record[4], 12, "{what}: num_bytes_constraint_info");
      assert_eq!(
        record[7..19],
        field,
        "{what}: general_constraint_info, the SPS's bytes"
      );
    }
  }
  if !decodable {
    eprintln!("skip: no VVC decoder in this libavcodec, the files not decoded");
  }
  if vvc_mp4toannexb(&[]).is_none() {
    eprintln!("skip: no vvc_mp4toannexb in this libavcodec, the records not converted");
  }
}

/// A VVC SPS of a 1920 by 1080 picture in coding tree blocks of 128 — 15
/// columns of them by 9 rows — stating its profile, tier and level, cut
/// into two subpictures side by side, each its own, of 7 columns and of 8
/// (`sps_num_subpics_minus1` 1; H.266, 7.3.2.4): each position coded in
/// Ceil(Log2(15)) and Ceil(Log2(9)) bits, 4 and 4, 16 in all; ids of one
/// bit, not mapped; a bit depth `depth` less 8. FFmpeg's writer counts 31
/// bits a position (`vvc.c` 381–384), 124 in all, and reads past the bit
/// depth into the bits after it, which the SPS goes on with and no record
/// reads: ones, then an id length of one bit, no mapping, and `misread`,
/// which it takes for the bit depth less 8.
#[cfg(feature = "test-support")]
fn vvc_sps_subpictures(depth: u32, misread: u32) -> Vec<u8> {
  let ue_bits = |value: u32| 2 * (32 - (value + 1).leading_zeros()) - 1;
  let mut syntax = Syntax::default()
    .u(0, 4)
    .u(0, 4)
    .u(0, 3)
    .u(1, 2)
    .u(2, 2)
    .u(1, 1)
    // Its profile, tier and level: Main 10, of no constraint information,
    // the alignment's zeros, no sub-profile.
    .u(1, 7)
    .u(0, 1)
    .u(83, 8)
    .u(1, 1)
    .u(0, 1)
    .u(0, 1)
    .u(0, 5)
    .u(0, 8)
    // No gradual decoding refresh, no reference picture resampling; the
    // picture; no conformance window.
    .u(0, 1)
    .u(0, 1)
    .ue(1920)
    .ue(1080)
    .u(0, 1)
    // Subpictures: two, independent, not of one size; the first's width
    // and height less one, the second's column and row.
    .u(1, 1)
    .ue(1)
    .u(1, 1)
    .u(0, 1)
    .u(6, 4)
    .u(8, 4)
    .u(7, 4)
    .u(0, 4)
    // Ids of one bit, not mapped; the bit depth.
    .ue(0)
    .u(0, 1)
    .ue(depth);
  for _ in 16 + 1 + 1 + ue_bits(depth)..124 {
    syntax = syntax.u(1, 1);
  }
  let syntax = syntax.ue(0).u(0, 1).ue(misread).u(0, 8);
  escaped(&[0x00, (15 << 3) | 1], &syntax.rbsp())
}

/// **L257 — a VVC SPS of subpictures is read as H.266 codes it, and taken
/// in every container** (review 2, 13). FFmpeg's writer counts a
/// subpicture's position in `av_ceil_log2` of `AV_CEIL_RSHIFT` of an
/// `unsigned` width and height, whose negation shifts as unsigned — 31
/// bits where H.266 codes Ceil(Log2) of the picture's columns and rows
/// (`vvc.c` 332–333, 381–388) — and reads the bit depth out of place: the
/// record reads it in place, as FFmpeg's own CBS does, of a `uint16_t`
/// (`cbs_h266.h` 322; `cbs_h266_syntax_template.c` 1129–1132, 1137–1279),
/// the seventh row of `mediaspine::nal::record`'s table. Two SPSs of two
/// subpictures and a bit depth of 10 ([`vvc_sps_subpictures`]) — the CBS
/// reads 10 of each — one of which FFmpeg's writer reads a depth of 16,
/// which `vvcC`'s 3 bits hold not, and one a depth of 8:
///
/// - each taken at open and as new extradata in MP4, FLV and Matroska, by
///   this muxer's records — Matroska judged of the record its writer is
///   handed, as MP4 and FLV are, and not of FFmpeg's misreading;
/// - its record read back, under each sample entry and in each container,
///   the pure layer's, its bit depth 10;
/// - where libavformat converts (the open's hook): the first refused by
///   name in each, of the writer's mirror, which reads the depth as FFmpeg
///   reads it; the second written, its record's bit depth 8 — the record
///   FFmpeg writes, the pure layer's but for the depth.
///
/// PLANT: Matroska judged of the Annex B whoever makes the record (7c91ae8):
/// the first refused in Matroska alone. The record's SPS read as FFmpeg
/// reads its subpictures: the depths read back are FFmpeg's.
#[cfg(feature = "test-support")]
#[test]
fn l257_a_vvc_sps_of_subpictures_is_read_as_h266_codes_it_in_every_container() {
  use ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VVC as VVC;
  let config = |misread: u32| start_coded(&[&vvc_sps_subpictures(2, misread), &vvc_unit(16)]);
  let cases = [
    ("misread 16", config(8), false),
    ("misread 8", config(0), false),
  ];
  vvcc_law(
    "l257",
    &[
      (ContainerName::MP4, "mp4"),
      (ContainerName::new("flv"), "flv"),
      (ContainerName::MATROSKA, "mkv"),
    ],
    (&vvc_sets(0, 1, 1), true),
    &cases,
  );
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames) = recoded_fixture(&corpus, &start_coded(&[&vvc_unit(8)]));
  let depth = |record: &[u8]| record[3] >> 5;
  for (index, (name, config, _)) in cases.iter().enumerate() {
    for (road, container, tag, complete) in roads(VVC) {
      let what = format!("l257 {name}, {road}");
      let table = || vec![restated(&row, VVC, config, tag, None)];
      let write = |muxer: &mut FfmpegOwnedMuxer<File>, by: &str| {
        for frame in &frames {
          muxer
            .write_video(VideoTrackPacket::new(TrackIndex::new(0), frame.clone()))
            .map_err(|error| error.map_packet(drop))
            .unwrap_or_else(|error| panic!("{what}, {by}: a frame: {error:?}"));
        }
      };
      let own = output(&corpus, &format!("l257-{index}-own.{road}"));
      let mut muxer = muxer_into(&own, container.clone(), table());
      assert_eq!(
        muxer.records_made(),
        [Some(true)],
        "{what}: the premise: the track's records this muxer's"
      );
      write(&mut muxer, "own");
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}: {fault:?}"));
      let record = table_of(&own, TrackKind::Video)
        .remove(0)
        .side_data()
        .extradata()
        .to_vec();
      assert_eq!(
        record,
        pure_record(VVC, config, complete),
        "{what}: the record read back, the pure layer's"
      );
      assert_eq!(depth(&record), 2, "{what}: the bit depth H.266 codes");

      let converted = output(&corpus, &format!("l257-{index}-ffmpeg.{road}"));
      let opened = FfmpegOwnedMuxer::open_hooked(
        File::create(&converted).expect("create"),
        container,
        table(),
        &[],
        MuxOptions::new(),
        mediaencode_ffmpeg::mux::OpenHooks::default().with_ffmpeg_conversion(),
      );
      if index == 0 {
        assert!(
          matches!(opened, Err(MuxOpenError::ConfigurationInvalid { .. })),
          "{what}, converted: {:?}",
          opened.map(drop)
        );
        continue;
      }
      let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{what}, converted: {error:?}"));
      assert_eq!(
        muxer.records_made(),
        [None],
        "{what}: the premise: the track's records libavformat's"
      );
      write(&mut muxer, "converted");
      muxer
        .finish()
        .unwrap_or_else(|fault| panic!("{what}, converted: {fault:?}"));
      let made = table_of(&converted, TrackKind::Video)
        .remove(0)
        .side_data()
        .extradata()
        .to_vec();
      assert_eq!(
        depth(&made),
        0,
        "{what}: the bit depth FFmpeg's writer reads"
      );
      let but_depth = |record: &[u8]| [&record[..3], &record[4..]].concat();
      assert_eq!(
        but_depth(&made),
        but_depth(&record),
        "{what}: FFmpeg's record, the pure layer's but for the depth"
      );
    }
  }
}

/// **L259 — a container that writes one of a packet's two times reports
/// the other's loss** (Codex's final review of 843c176, 9; a gap of every
/// codec's, not #94's): Matroska and WebM write a block's presentation
/// time and no decode time (`matroskaenc.c` 3136), and IVF likewise
/// (`ivfenc.c` 75–88), so that every packet's decode time, which every
/// packet states, is lost — reported once, at the track's first packet,
/// though its two times are one ([`Rewrite::DecodeTimes`]); Matroska's
/// video in VFW mode — JPEG 2000 — writes the decode time and not the
/// presentation time (2072–2081), reported at the first packet whose two
/// differ ([`Rewrite::PresentationTimes`]), and no decode times lost. The
/// review's VVC in Matroska, of times 0, 40, 160 and 200 ms, among the
/// first: its decode times reported.
///
/// PLANT: the report of the first packet whose two times differ, as
/// before: WebM's packets of one time report nothing.
#[test]
fn l259_a_container_that_writes_one_time_reports_the_others_loss() {
  let Some(corpus) = Corpus::new() else { return };
  let decode_times = |track: usize| Uncarried::Rewritten {
    track: TrackIndex::new(track),
    rewrite: Rewrite::DecodeTimes,
  };
  let times = |report: &mediaencode_ffmpeg::MuxReport| {
    lines(report, |line| {
      matches!(
        line,
        Uncarried::Rewritten {
          rewrite: Rewrite::DecodeTimes | Rewrite::PresentationTimes,
          ..
        }
      )
    })
  };
  #[rustfmt::skip]
  let vp8 = generated(&corpus, "l259-vp8.webm", &[
    "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=25:duration=0.12", "-c:v", "libvpx",
  ]);
  for (container, name) in [
    ("webm", "l259.webm"),
    ("matroska", "l259.mkv"),
    ("ivf", "l259.ivf"),
  ] {
    let (table, frames) = first_track(&vp8, TrackKind::Video, 3);
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, ContainerName::new(container), table);
    for (at, frame) in frames.iter().enumerate() {
      let at = 40 * at as i64;
      muxer
        .write_video(video_at(&video_of(frame), Some(at), at))
        .map_err(|error| error.map_packet(drop))
        .expect("a frame");
      assert_eq!(
        times(muxer.report()),
        [decode_times(0)],
        "{container}: once"
      );
    }
    muxer.finish().expect("finished");
  }

  #[rustfmt::skip]
  let j2k = generated(&corpus, "l259-j2k.mkv", &[
    "-f", "lavfi", "-i", "testsrc=size=64x64:rate=25:duration=0.12", "-c:v", "jpeg2000",
  ]);
  let (table, frames) = first_track(&j2k, TrackKind::Video, 3);
  let target = output(&corpus, "l259-vfw.mkv");
  let mut muxer = muxer_into(&target, ContainerName::new("matroska"), table);
  for (frame, (pts, dts), reported) in [
    (&frames[0], (0, 0), &[][..]),
    (
      &frames[1],
      (80, 40),
      &[Uncarried::Rewritten {
        track: TrackIndex::new(0),
        rewrite: Rewrite::PresentationTimes,
      }][..],
    ),
    (
      &frames[2],
      (120, 80),
      &[Uncarried::Rewritten {
        track: TrackIndex::new(0),
        rewrite: Rewrite::PresentationTimes,
      }][..],
    ),
  ] {
    muxer
      .write_video(video_at(&video_of(frame), Some(pts), dts))
      .map_err(|error| error.map_packet(drop))
      .expect("a frame");
    assert_eq!(times(muxer.report()), reported, "VFW at {pts}");
  }
  muxer.finish().expect("finished");

  // The review's VVC in Matroska, its stream the corpus's, at 0, 40, 160
  // and 200 ms.
  #[cfg(feature = "test-support")]
  {
    let stream = Encoded::vvenc(&corpus);
    let target = output(&corpus, "l259-vvc.mkv");
    let mut muxer = muxer_into(
      &target,
      ContainerName::new("matroska"),
      vec![(stream.row)(None)],
    );
    for (at, packet) in [0, 40, 160, 200].into_iter().zip(&stream.packets) {
      muxer
        .write_video(video_at(packet.packet(), Some(at), at))
        .map_err(|error| error.map_packet(drop))
        .expect("a VVC frame");
    }
    assert_eq!(times(muxer.report()), [decode_times(0)]);
    muxer.finish().expect("finished");
  }
}
