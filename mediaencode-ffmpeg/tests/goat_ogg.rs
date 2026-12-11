//! The Ogg road (findit-studio/mediaio#97): what the FFmpeg muxer writes
//! through oggoat, read back by three readers — FFmpeg's own demuxer (the
//! one this workspace links, 9.0.1 in CI), symphonia's and the `ogg`
//! crate's — each read held to the source's packets, timestamps, sample
//! counts, tags and pictures. Each law has a control: the same remux wired
//! wrong in one way, which the law must catch.

#[path = "../../mediadecode-ffmpeg/tests/support/mod.rs"]
mod support;

use std::{
  fs::File,
  io::{self, Cursor, Seek, SeekFrom, Write},
  path::{Path, PathBuf},
  process::Command,
};

use mediadecode::{
  Timebase, Timestamp,
  demuxer::{
    AudioTrackPacket, DataTrackPacket, DemuxAudioPacket, DemuxVideoPacket, DemuxedPacket, Demuxer,
    SubtitleTrackPacket, TrackDisposition, TrackIndex, TrackKind, VideoTrackPacket,
  },
};
use mediadecode_ffmpeg::{CodecId, Ffmpeg, FfmpegOwnedDemuxer};
use mediaencode::{
  MuxError, MuxRefusal, Muxer,
  mediaspine::{demuxer::Chapter, track::TrackDescription},
};
use mediaencode_ffmpeg::{
  CodedSideDataReadBack, ContainerName, FfmpegMuxRefusal, FfmpegOwnedMuxer, MuxOpenError,
  MuxReport, OggLoss, OggOpenRule, OggPacketRule, OggRule, OutputError, Uncarried,
};
use mediaio_ffmpeg::{CodecTicket, FfmpegBytes, PacketLimits};
use smol_bytes::Utf8Bytes;
use support::Corpus;

/// The bytes this thread allocates, counted for the law of what a write
/// allocates (O9): the system's allocator, each allocation's size added
/// to the allocating thread's own count. And the allocations the muxer
/// asks for while a law arms the count (O20), the one it names failed:
/// answered null, as an allocator out of memory answers.
struct Counting;

std::thread_local! {
  static ALLOCATED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
  static ARMED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
  static SEEN: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
  static FAIL_AT: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Whether this allocation is the one to fail: counted while armed.
fn injected() -> bool {
  ARMED
    .try_with(|armed| {
      if !armed.get() {
        return false;
      }
      let seen = SEEN.with(|seen| {
        seen.set(seen.get() + 1);
        seen.get()
      });
      let failed = FAIL_AT.with(std::cell::Cell::get) == seen;
      if failed && std::env::var_os("GOAT_OOM_TRACE").is_some() {
        // Where it failed, for a run that aborts: disarmed, so what the
        // trace allocates is not counted.
        armed.set(false);
        eprintln!("{}", std::backtrace::Backtrace::force_capture());
        armed.set(true);
      }
      failed
    })
    .unwrap_or(false)
}

// SAFETY: every call is the system allocator's, with the caller's own
// arguments, or answers null — an allocation failed, which every caller
// of `GlobalAlloc` must take; the counts touch no allocation,
// thread-locals of constant initializers, `try_with` answering nothing
// once they are gone.
unsafe impl std::alloc::GlobalAlloc for Counting {
  unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
    if injected() {
      return std::ptr::null_mut();
    }
    let _ = ALLOCATED.try_with(|n| n.set(n.get() + layout.size() as u64));
    // SAFETY: the caller's layout.
    unsafe { std::alloc::System.alloc(layout) }
  }

  unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
    if injected() {
      return std::ptr::null_mut();
    }
    let _ = ALLOCATED.try_with(|n| n.set(n.get() + layout.size() as u64));
    // SAFETY: as `alloc`.
    unsafe { std::alloc::System.alloc_zeroed(layout) }
  }

  unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
    if injected() {
      return std::ptr::null_mut();
    }
    let _ = ALLOCATED.try_with(|n| n.set(n.get() + new_size as u64));
    // SAFETY: the caller's block, layout and size.
    unsafe { std::alloc::System.realloc(ptr, layout, new_size) }
  }

  unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
    // SAFETY: the caller's block and layout.
    unsafe { std::alloc::System.dealloc(ptr, layout) }
  }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn allocated() -> u64 {
  ALLOCATED.with(std::cell::Cell::get)
}

/// `call`, each allocation it asks for counted, the `FAIL_AT`th failed.
fn armed<T>(call: impl FnOnce() -> T) -> T {
  ARMED.set(true);
  let out = call();
  ARMED.set(false);
  out
}

// ---------------------------------------------------------------------
// Fixtures: what FFmpeg's encoders and writers make, at run time.
// ---------------------------------------------------------------------

/// Whether the `ffmpeg` CLI has the encoder `name`.
/// Whether the `ffmpeg` CLI has libvpx, which the VP8 laws encode with:
/// CI's FFmpeg is built with it (`ci/ffmpeg.sh`), so there its absence is
/// a failure, not a skip.
fn has_vp8() -> bool {
  let has = has_encoder("libvpx");
  if !has {
    assert!(
      std::env::var_os("CI").is_none(),
      "ffmpeg's libvpx encoder is missing"
    );
    eprintln!("skip: this ffmpeg has no libvpx");
  }
  has
}

fn has_encoder(name: &str) -> bool {
  Command::new("ffmpeg")
    .args(["-hide_banner", "-encoders"])
    .output()
    .map(|out| {
      String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some(name))
    })
    .unwrap_or(false)
}

fn ffmpeg(args: &[&str]) {
  let out = Command::new("ffmpeg")
    .args(["-y", "-hide_banner", "-loglevel", "error"])
    .args(args)
    .output()
    .expect("run ffmpeg");
  assert!(
    out.status.success(),
    "ffmpeg {args:?}: {}",
    String::from_utf8_lossy(&out.stderr)
  );
}

fn at(corpus: &Corpus, name: &str) -> PathBuf {
  corpus.dir().join(name)
}

fn text(path: &Path) -> &str {
  path.to_str().expect("a UTF-8 path")
}

/// Opus in Ogg, by FFmpeg's encoder and writer, a language on its track.
fn opus_ogg(corpus: &Corpus) -> PathBuf {
  let out = at(corpus, "source-opus.ogg");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=48000:duration=1.37",
    "-c:a",
    "opus",
    "-strict",
    "-2",
    "-b:a",
    "64k",
    "-metadata:s:a:0",
    "language=eng",
    text(&out),
  ]);
  out
}

/// Vorbis in Ogg at 44.1 kHz, by FFmpeg's encoder and writer.
fn vorbis_ogg(corpus: &Corpus) -> PathBuf {
  let out = at(corpus, "source-vorbis.ogg");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.21",
    "-c:a",
    "vorbis",
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&out),
  ]);
  out
}

/// FLAC in Ogg, by FFmpeg's encoder and writer.
fn flac_oga(corpus: &Corpus) -> PathBuf {
  let out = at(corpus, "source-flac.oga");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=550:sample_rate=44100:duration=0.93",
    "-c:a",
    "flac",
    text(&out),
  ]);
  out
}

/// VP8 at 25 frames a second in Matroska, two chapters with titles, and
/// a PNG cover attached: the source of the video road. Matroska counts
/// milliseconds, which a frame at 25 a second lands on exactly.
fn vp8_mkv(corpus: &Corpus) -> PathBuf {
  let cover = at(corpus, "cover.png");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "color=c=blue:size=16x16:duration=0.04:rate=25",
    "-frames:v",
    "1",
    text(&cover),
  ]);
  let meta = at(corpus, "chapters.txt");
  std::fs::write(
    &meta,
    ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=400\ntitle=Opening\n\
     [CHAPTER]\nTIMEBASE=1/1000\nSTART=400\nEND=1000\ntitle=Rest\n",
  )
  .expect("the chapters");
  let out = at(corpus, "source-vp8.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "testsrc=size=64x48:rate=25:duration=1",
    "-i",
    text(&meta),
    "-attach",
    text(&cover),
    "-metadata:s:t",
    "mimetype=image/png",
    "-map",
    "0:v",
    "-map_chapters",
    "1",
    "-c:v",
    "libvpx",
    "-b:v",
    "200k",
    "-g",
    "10",
    "-metadata:s:v:0",
    "language=fra",
    text(&out),
  ]);
  out
}

/// VP8 and Vorbis in Ogg, by FFmpeg's encoders and writer: video and sound
/// in one stream, each in its own clock.
fn vp8_vorbis_ogv(corpus: &Corpus) -> PathBuf {
  let out = at(corpus, "source-av.ogv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "testsrc=size=64x48:rate=25:duration=1",
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=48000:duration=1",
    "-map",
    "0:v",
    "-map",
    "1:a",
    "-c:v",
    "libvpx",
    "-b:v",
    "200k",
    "-g",
    "10",
    "-c:a",
    "vorbis",
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&out),
  ]);
  out
}

/// Opus in Matroska, whose milliseconds cannot state the encoder's
/// pre-skip of 2.5 ms: the first packet is read at -3 ms.
fn opus_mkv(corpus: &Corpus) -> PathBuf {
  let out = at(corpus, "source-opus.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=48000:duration=0.5",
    "-c:a",
    "opus",
    "-strict",
    "-2",
    text(&out),
  ]);
  out
}

// ---------------------------------------------------------------------
// The remux, with a wiring a control can change.
// ---------------------------------------------------------------------

type Table = Vec<TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>>;

type TableWiring = Box<dyn Fn(&mut Table)>;
type ChapterWiring = Box<dyn Fn(&mut Vec<Chapter<Ffmpeg>>)>;
type TimeWiring = Box<dyn Fn(TrackIndex, Option<Timestamp>, Option<Timestamp>) -> Times>;
type ByteWiring = Box<dyn Fn(TrackIndex, usize, &mut Vec<u8>)>;

/// What a remux may wire otherwise than it should: the controls'.
#[derive(Default)]
struct Wiring {
  /// The table, changed before the open.
  table: Option<TableWiring>,
  /// The chapters, changed before the open.
  chapters: Option<ChapterWiring>,
  /// Each timed packet's presentation time and duration, changed before
  /// its write; its decode time is its presentation time.
  times: Option<TimeWiring>,
  /// Each timed packet's bytes, changed before its write: its track and
  /// its place among the track's packets.
  bytes: Option<ByteWiring>,
}

type Times = (Option<Timestamp>, Option<Timestamp>);

/// Every attachment, the table, the chapters and the timed packets of
/// `source`.
fn read_source(
  source: &Path,
) -> (
  Table,
  Vec<Chapter<Ffmpeg>>,
  Vec<DemuxedPacket<Ffmpeg, FfmpegBytes>>,
) {
  let mut demuxer = FfmpegOwnedDemuxer::open(source).expect("open the source");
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
  let table = demuxer
    .tracks()
    .iter()
    .zip(files)
    .map(|(row, file)| {
      TrackDescription::from_track_info(&**row, file, row.extra().ticket().clone())
        .expect("a description")
    })
    .collect();
  (table, demuxer.chapters().to_vec(), timed)
}

/// Remuxes `source` into `container` at `target`, wired as `wiring` says:
/// the report, or the first refusal by its debug text.
fn remux(source: &Path, container: &str, target: &Path, wiring: &Wiring) -> MuxReport {
  let (mut table, mut chapters, timed) = read_source(source);
  if let Some(change) = &wiring.table {
    change(&mut table);
  }
  if let Some(change) = &wiring.chapters {
    change(&mut chapters);
  }
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(container),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .unwrap_or_else(|error| panic!("the muxer opens: {error:?}"));
  let mut counts = vec![0usize; 64];
  for packet in timed {
    let times = |track, pts, dts, duration| match &wiring.times {
      Some(change) => {
        let (pts, duration) = change(track, pts, duration);
        (pts, pts, duration)
      }
      None => (pts, dts, duration),
    };
    let bytes = |track: TrackIndex, nth: usize, data: FfmpegBytes| match &wiring.bytes {
      Some(change) => {
        let mut changed = data.as_ref().to_vec();
        change(track, nth, &mut changed);
        FfmpegBytes::try_copy_from_slice(&changed).expect("a copy")
      }
      None => data,
    };
    let written = match packet {
      DemuxedPacket::Video(p) => {
        let (track, p) = p.into_parts();
        let nth = counts[track.get()];
        counts[track.get()] += 1;
        let (pts, dts, duration) = times(track, p.pts(), p.dts(), p.duration());
        let flags = p.flags();
        let (data, extra) = p.into_parts();
        let p = DemuxVideoPacket::<Ffmpeg, FfmpegBytes>::new(bytes(track, nth, data), extra)
          .with_pts(pts)
          .with_dts(dts)
          .with_duration(duration)
          .with_flags(flags);
        muxer
          .write_video(VideoTrackPacket::new(track, p))
          .map_err(|error| format!("{:?}", error.map_packet(drop)))
      }
      DemuxedPacket::Audio(p) => {
        let (track, p) = p.into_parts();
        let nth = counts[track.get()];
        counts[track.get()] += 1;
        let (pts, dts, duration) = times(track, p.pts(), p.dts(), p.duration());
        let flags = p.flags();
        let (data, extra) = p.into_parts();
        let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(bytes(track, nth, data), extra)
          .with_pts(pts)
          .with_dts(dts)
          .with_duration(duration)
          .with_flags(flags);
        muxer
          .write_audio(AudioTrackPacket::new(track, p))
          .map_err(|error| format!("{:?}", error.map_packet(drop)))
      }
      other => panic!("a packet the source should not hold: {other:?}"),
    };
    written.expect("a packet written");
  }
  let (_, report) = muxer.finish_into_sink().expect("the stream finished");
  report
}

// ---------------------------------------------------------------------
// The readers.
// ---------------------------------------------------------------------

/// An instant, as a fraction of seconds reduced by nothing: compared by
/// cross-multiplying.
#[derive(Debug, Clone, Copy)]
struct Instant(i128, i128);

impl PartialEq for Instant {
  fn eq(&self, other: &Self) -> bool {
    self.0 * other.1 == other.0 * self.1
  }
}

fn instant(timestamp: Timestamp) -> Instant {
  let base = timestamp.timebase();
  Instant(
    i128::from(timestamp.pts()) * i128::from(base.num()),
    i128::from(base.den().get()),
  )
}

/// One packet as a reader reads it.
#[derive(Debug, Clone, PartialEq)]
struct Read {
  bytes: Vec<u8>,
  pts: Option<Instant>,
  duration: Option<Instant>,
}

/// One stream as FFmpeg's demuxer reads it.
#[derive(Debug, Clone, PartialEq)]
struct FfmpegStream {
  kind: TrackKind,
  codec: CodecId,
  language: Option<String>,
  packets: Vec<Read>,
}

/// What FFmpeg's demuxer reads of `path`: each stream, the chapters —
/// each its title, its start and its end — and every attached picture's
/// bytes.
#[derive(Debug, Clone, PartialEq)]
struct FfmpegRead {
  streams: Vec<FfmpegStream>,
  chapters: Vec<(Option<String>, Instant, Instant)>,
  pictures: Vec<Vec<u8>>,
}

fn ffmpeg_reads(path: &Path) -> FfmpegRead {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("FFmpeg's demuxer opens it");
  let mut streams: Vec<FfmpegStream> = demuxer
    .tracks()
    .iter()
    .map(|row| FfmpegStream {
      kind: row.kind(),
      codec: row.params().codec(),
      language: row.language().map(|tag| tag.as_str().to_owned()),
      packets: Vec::new(),
    })
    .collect();
  let chapters = demuxer
    .chapters()
    .iter()
    .map(|chapter| {
      (
        chapter.title().map(|title| title.as_str().to_owned()),
        instant(chapter.start()),
        instant(chapter.end()),
      )
    })
    .collect();
  let mut pictures = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    let track = packet.track().get();
    let read = match &packet {
      DemuxedPacket::Video(p) => {
        let p = p.packet();
        Read {
          bytes: p.data().as_ref().to_vec(),
          pts: p.pts().map(instant),
          duration: p.duration().map(instant),
        }
      }
      DemuxedPacket::Audio(p) => {
        let p = p.packet();
        Read {
          bytes: p.data().as_ref().to_vec(),
          pts: p.pts().map(instant),
          duration: p.duration().map(instant),
        }
      }
      DemuxedPacket::Attachment(p) => {
        pictures.push(p.packet().data().as_ref().to_vec());
        continue;
      }
      other => panic!("a packet an Ogg stream does not hold: {other:?}"),
    };
    streams[track].packets.push(read);
  }
  FfmpegRead {
    streams,
    chapters,
    pictures,
  }
}

/// One audio track as symphonia reads it: its packets' bytes, their
/// timestamps and durations in the track's samples, and the tags and the
/// pictures of the file.
#[derive(Debug, Clone, PartialEq)]
struct SymphoniaTrack {
  sample_rate: Option<u32>,
  delay: Option<u32>,
  packets: Vec<(Vec<u8>, u64, u64)>,
}

#[derive(Debug, Clone, PartialEq)]
struct SymphoniaRead {
  tracks: Vec<SymphoniaTrack>,
  tags: Vec<(String, String)>,
  pictures: Vec<Vec<u8>>,
}

fn symphonia_reads(bytes: &[u8]) -> SymphoniaRead {
  use symphonia::core::{
    codecs::CODEC_TYPE_NULL, errors::Error, formats::FormatOptions, io::MediaSourceStream,
    meta::MetadataOptions, probe::Hint,
  };
  let source = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
  let mut probed = symphonia::default::get_probe()
    .format(
      Hint::new().with_extension("ogg"),
      source,
      // Gapless: what an encoder's delay and padding add is trimmed, as
      // the stream's positions say.
      &FormatOptions {
        enable_gapless: true,
        ..FormatOptions::default()
      },
      &MetadataOptions::default(),
    )
    .expect("symphonia opens it");
  let format = &mut probed.format;
  let (tags, pictures) = format
    .metadata()
    .current()
    .map(|revision| {
      (
        revision
          .tags()
          .iter()
          .map(|tag| (tag.key.clone(), tag.value.to_string()))
          .collect(),
        revision
          .visuals()
          .iter()
          .map(|visual| visual.data.to_vec())
          .collect(),
      )
    })
    .unwrap_or_default();
  let ids: Vec<u32> = format
    .tracks()
    .iter()
    .filter(|track| track.codec_params.codec != CODEC_TYPE_NULL)
    .map(|track| track.id)
    .collect();
  let mut tracks: Vec<SymphoniaTrack> = format
    .tracks()
    .iter()
    .filter(|track| track.codec_params.codec != CODEC_TYPE_NULL)
    .map(|track| SymphoniaTrack {
      sample_rate: track.codec_params.sample_rate,
      delay: track.codec_params.delay,
      packets: Vec::new(),
    })
    .collect();
  loop {
    let packet = match format.next_packet() {
      Ok(packet) => packet,
      Err(Error::IoError(error)) if error.kind() == io::ErrorKind::UnexpectedEof => break,
      Err(error) => panic!("symphonia stopped at {error}"),
    };
    let Some(index) = ids.iter().position(|id| *id == packet.track_id()) else {
      continue;
    };
    tracks[index]
      .packets
      .push((packet.buf().to_vec(), packet.ts(), packet.dur()));
  }
  SymphoniaRead {
    tracks,
    tags,
    pictures,
  }
}

/// A logical stream's serial number, and each packet's bytes and the
/// position of the page it ends, where it is the page's last.
type OggStream = (u32, Vec<(Vec<u8>, Option<u64>)>);

/// Each logical stream as the `ogg` crate reads it, in the order of its
/// first page: its packets' bytes, and the granule position of the page
/// each packet ends — the one that states its end where it is the page's
/// last.
fn ogg_crate_reads(bytes: &[u8]) -> Vec<OggStream> {
  let mut reader = ogg::PacketReader::new(Cursor::new(bytes));
  let mut streams: Vec<OggStream> = Vec::new();
  while let Some(packet) = reader.read_packet().expect("the ogg crate reads it") {
    let serial = packet.stream_serial();
    let at = match streams.iter().position(|(s, _)| *s == serial) {
      Some(at) => at,
      None => {
        streams.push((serial, Vec::new()));
        streams.len() - 1
      }
    };
    let granule = packet.last_in_page().then(|| packet.absgp_page());
    streams[at].1.push((packet.data, granule));
  }
  streams
}

// ---------------------------------------------------------------------
// The laws' judgments: the first difference, or none.
// ---------------------------------------------------------------------

/// FFmpeg's demuxer reads the copy as the source: every stream's kind,
/// codec and language, every packet's bytes, time and — of audio, which
/// counts samples — duration, the chapters but the last one's end, and
/// the pictures.
fn ffmpeg_reads_as_source(source: &FfmpegRead, copy: &FfmpegRead) -> Result<(), String> {
  let timed = |read: &FfmpegRead| -> Vec<FfmpegStream> {
    read
      .streams
      .iter()
      .filter(|stream| stream.kind != TrackKind::Attachment && !stream.packets.is_empty())
      .cloned()
      .collect()
  };
  let (source_streams, copy_streams) = (timed(source), timed(copy));
  if source_streams.len() != copy_streams.len() {
    return Err(format!(
      "{} timed streams read back, of {}",
      copy_streams.len(),
      source_streams.len()
    ));
  }
  for (index, (a, b)) in source_streams.iter().zip(&copy_streams).enumerate() {
    if (a.kind, a.codec, &a.language) != (b.kind, b.codec, &b.language) {
      return Err(format!(
        "stream {index}: {:?} {:?} {:?} read back as {:?} {:?} {:?}",
        a.kind, a.codec, a.language, b.kind, b.codec, b.language
      ));
    }
    // A video frame in Ogg is read as a tick long, which the report says
    // (`OggLoss::FrameDurations`): only audio's durations count samples.
    let counts_samples = a.kind == TrackKind::Audio;
    if a.packets.len() != b.packets.len() {
      return Err(format!(
        "stream {index}: {} packets read back, of {}",
        b.packets.len(),
        a.packets.len()
      ));
    }
    for (number, (a, b)) in a.packets.iter().zip(&b.packets).enumerate() {
      if a.bytes != b.bytes {
        return Err(format!("stream {index} packet {number}: its bytes"));
      }
      if a.pts != b.pts {
        return Err(format!(
          "stream {index} packet {number}: read back at {:?}, written at {:?}",
          b.pts, a.pts
        ));
      }
      if counts_samples && a.duration != b.duration {
        return Err(format!(
          "stream {index} packet {number}: read back lasting {:?}, written lasting {:?}",
          b.duration, a.duration
        ));
      }
    }
  }
  let last = source.chapters.len().saturating_sub(1);
  for (index, (a, b)) in source.chapters.iter().zip(&copy.chapters).enumerate() {
    if a.0 != b.0 || a.1 != b.1 || (index != last && a.2 != b.2) {
      return Err(format!("chapter {index}: {a:?} read back as {b:?}"));
    }
  }
  if source.chapters.len() != copy.chapters.len() {
    return Err(format!(
      "{} chapters read back, of {}",
      copy.chapters.len(),
      source.chapters.len()
    ));
  }
  if source.pictures != copy.pictures {
    return Err(format!(
      "{} pictures read back, of {}, or their bytes",
      copy.pictures.len(),
      source.pictures.len()
    ));
  }
  Ok(())
}

/// Symphonia reads each audio stream of the copy as the source's packets:
/// its bytes in order, and each packet's start and duration in samples —
/// an Opus stream's counted from its first sample, the pre-skip before it
/// stated as the track's delay, and a Vorbis stream's first packet, which
/// only primes the decoder, read as lasting nothing at zero. Gapless, as
/// the stream's positions say.
fn symphonia_reads_as_source(source: &FfmpegRead, copy: &SymphoniaRead) -> Result<(), String> {
  let audio: Vec<&FfmpegStream> = source
    .streams
    .iter()
    .filter(|stream| stream.kind == TrackKind::Audio)
    .collect();
  if audio.len() != copy.tracks.len() {
    return Err(format!(
      "{} audio tracks read back, of {}",
      copy.tracks.len(),
      audio.len()
    ));
  }
  for (index, (stream, track)) in audio.iter().zip(&copy.tracks).enumerate() {
    let Some(rate) = track.sample_rate else {
      return Err(format!("track {index}: no sample rate"));
    };
    let delay = i128::from(track.delay.unwrap_or(0));
    if stream.packets.len() != track.packets.len() {
      return Err(format!(
        "track {index}: {} packets read back, of {}",
        track.packets.len(),
        stream.packets.len()
      ));
    }
    let samples = |at: Instant| at.0 * i128::from(rate) / at.1;
    for (number, (written, read)) in stream.packets.iter().zip(&track.packets).enumerate() {
      if written.bytes != read.0 {
        return Err(format!("track {index} packet {number}: its bytes"));
      }
      let (Some(pts), Some(duration)) = (written.pts, written.duration) else {
        return Err(format!(
          "track {index} packet {number}: a source of no times"
        ));
      };
      let start = samples(pts) + delay;
      let end = start + samples(duration);
      let expected = (start.max(0), (end - start.max(0)).max(0));
      let read_at = (i128::from(read.1), i128::from(read.2));
      if read_at != expected {
        return Err(format!(
          "track {index} packet {number}: read back at {read_at:?}, written at {expected:?}"
        ));
      }
    }
  }
  Ok(())
}

/// The header packets each codec's mapping opens a stream with.
fn header_packets(codec: CodecId) -> usize {
  if codec == CodecId::VORBIS
    || codec == CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_THEORA as i32)
  {
    3
  } else {
    2
  }
}

/// The `ogg` crate reads each stream of the copy, in the order of its
/// first page, as the source's: its header packets, then each packet's
/// bytes; and of audio, the granule position of each page — its last
/// packet's — where that packet ends, in samples, an Opus stream's
/// pre-skip after it.
fn ogg_crate_reads_as_source(
  source: &FfmpegRead,
  copy: &[OggStream],
  pre_skips: &[u64],
) -> Result<(), String> {
  let timed: Vec<&FfmpegStream> = source
    .streams
    .iter()
    .filter(|stream| stream.kind != TrackKind::Attachment && !stream.packets.is_empty())
    .collect();
  if timed.len() != copy.len() {
    return Err(format!(
      "{} streams read back, of {}",
      copy.len(),
      timed.len()
    ));
  }
  for (index, (stream, (_, read))) in timed.iter().zip(copy).enumerate() {
    let headers = header_packets(stream.codec);
    if read.len() != headers + stream.packets.len() {
      return Err(format!(
        "stream {index}: {} packets read back, of {} and {headers} headers",
        read.len(),
        stream.packets.len()
      ));
    }
    for (number, (written, read)) in stream.packets.iter().zip(&read[headers..]).enumerate() {
      if written.bytes != read.0 {
        return Err(format!("stream {index} packet {number}: its bytes"));
      }
      if stream.kind != TrackKind::Audio {
        continue;
      }
      let (Some(pts), Some(duration), Some(granule)) = (written.pts, written.duration, read.1)
      else {
        continue;
      };
      // FFmpeg's reader counts an Ogg audio stream in its samples: a time
      // base of one over its rate.
      assert_eq!(pts.1, duration.1, "one clock");
      let end = pts.0 + duration.0 + i128::from(pre_skips.get(index).copied().unwrap_or(0));
      if i128::from(granule) != end {
        return Err(format!(
          "stream {index} packet {number}: a page's position of {granule}, of a packet ending at {end}"
        ));
      }
    }
  }
  Ok(())
}

/// Every reader's judgment of `copy` against `source`: FFmpeg's, then
/// symphonia's where the copy has audio, then the `ogg` crate's.
fn every_reader(source: &Path, copy: &Path, pre_skips: &[u64]) -> Result<(), String> {
  let (before, after) = (ffmpeg_reads(source), ffmpeg_reads(copy));
  ffmpeg_reads_as_source(&before, &after).map_err(|error| format!("FFmpeg: {error}"))?;
  let bytes = std::fs::read(copy).expect("the copy");
  if before
    .streams
    .iter()
    .any(|stream| stream.kind == TrackKind::Audio)
  {
    symphonia_reads_as_source(&before, &symphonia_reads(&bytes))
      .map_err(|error| format!("symphonia: {error}"))?;
  }
  ogg_crate_reads_as_source(&before, &ogg_crate_reads(&bytes), pre_skips)
    .map_err(|error| format!("the ogg crate: {error}"))
}

fn shifted(by: i64) -> TimeWiring {
  Box::new(move |_, pts, duration| {
    (
      pts.map(|pts| Timestamp::new(pts.pts() + by, pts.timebase())),
      duration,
    )
  })
}

/// **O1 — Opus into `opus` reads back by every reader.** An Ogg Opus
/// stream FFmpeg wrote, remuxed through oggoat: FFmpeg's demuxer reads
/// every packet's bytes, time and duration, and the language, as the
/// source's; symphonia the bytes and the samples, the pre-skip its delay;
/// the `ogg` crate the bytes and each page's position. Nothing reported.
///
/// Controls: the times wired a frame late, and the language wired as
/// another — each caught.
#[test]
fn o1_opus_reads_back_by_every_reader() {
  let Some(corpus) = Corpus::new() else { return };
  let source = opus_ogg(&corpus);
  let copy = at(&corpus, "o1.opus");
  let report = remux(&source, "opus", &copy, &Wiring::default());
  assert!(report.is_empty(), "{report:?}");
  let pre_skip = 120;
  every_reader(&source, &copy, &[pre_skip]).expect("every reader reads the source");
  let tags = symphonia_reads(&std::fs::read(&copy).expect("the copy")).tags;
  assert!(
    tags.contains(&("LANGUAGE".into(), "eng".into())),
    "{tags:?}"
  );

  // Control: every packet a frame late — written, and read late.
  let late = at(&corpus, "o1-late.opus");
  remux(
    &source,
    "opus",
    &late,
    &Wiring {
      times: Some(shifted(960)),
      ..Wiring::default()
    },
  );
  let (before, after) = (ffmpeg_reads(&source), ffmpeg_reads(&late));
  let caught = ffmpeg_reads_as_source(&before, &after).expect_err("FFmpeg reads it late");
  assert!(caught.contains("read back at"), "{caught}");
  let bytes = std::fs::read(&late).expect("the copy");
  symphonia_reads_as_source(&before, &symphonia_reads(&bytes)).expect_err("symphonia too");
  ogg_crate_reads_as_source(&before, &ogg_crate_reads(&bytes), &[pre_skip])
    .expect_err("the ogg crate too");

  // Control: the language wired as another.
  let other = at(&corpus, "o1-language.opus");
  remux(
    &source,
    "opus",
    &other,
    &Wiring {
      table: Some(Box::new(|table| {
        table[0].set_language(Some(Utf8Bytes::from_static("fra")));
      })),
      ..Wiring::default()
    },
  );
  let caught = ffmpeg_reads_as_source(&before, &ffmpeg_reads(&other)).expect_err("caught");
  assert!(caught.contains("fra"), "{caught}");
}

/// **O2 — Vorbis into `oga` reads back by every reader**, its last
/// packet's end trim among the samples: FFmpeg's demuxer, symphonia's and
/// the `ogg` crate's. The comment header the encoder left in the
/// extradata is reported, the track's own written in its place, and so is
/// the encoder's side data, which Ogg has no place for.
///
/// Control: the durations wired as none, so that the last packet's trim
/// is not stated — each reader catches the samples it then counts.
#[test]
fn o2_vorbis_reads_back_by_every_reader() {
  let Some(corpus) = Corpus::new() else { return };
  let source = vorbis_ogg(&corpus);
  let copy = at(&corpus, "o2.oga");
  let report = remux(&source, "oga", &copy, &Wiring::default());
  let track = TrackIndex::new(0);
  assert!(
    matches!(report.uncarried(), [
      Uncarried::Ogg { track: t, loss: OggLoss::EncoderComment { .. } },
      Uncarried::SideData { track: s, .. },
    ] if *t == track && *s == track),
    "{report:?}"
  );
  every_reader(&source, &copy, &[0]).expect("every reader reads the source");

  // Control: no duration stated — the last packet's trim lost.
  let untrimmed = at(&corpus, "o2-untrimmed.oga");
  remux(
    &source,
    "oga",
    &untrimmed,
    &Wiring {
      times: Some(Box::new(|_, pts, _| (pts, None))),
      ..Wiring::default()
    },
  );
  let before = ffmpeg_reads(&source);
  let caught = ffmpeg_reads_as_source(&before, &ffmpeg_reads(&untrimmed)).expect_err("FFmpeg");
  assert!(caught.contains("lasting"), "{caught}");
  let bytes = std::fs::read(&untrimmed).expect("the copy");
  symphonia_reads_as_source(&before, &symphonia_reads(&bytes)).expect_err("symphonia");
  ogg_crate_reads_as_source(&before, &ogg_crate_reads(&bytes), &[0]).expect_err("the ogg crate");
}

/// **O3 — FLAC into `oga` reads back by every reader**, nothing reported.
///
/// Control: one byte of one frame's body wired otherwise — still a frame,
/// written — which each reader catches.
#[test]
fn o3_flac_reads_back_by_every_reader() {
  let Some(corpus) = Corpus::new() else { return };
  let source = flac_oga(&corpus);
  let copy = at(&corpus, "o3.oga");
  let report = remux(&source, "oga", &copy, &Wiring::default());
  assert!(report.is_empty(), "{report:?}");
  every_reader(&source, &copy, &[0]).expect("every reader reads the source");

  let flipped = at(&corpus, "o3-flipped.oga");
  remux(
    &source,
    "oga",
    &flipped,
    &Wiring {
      bytes: Some(Box::new(|_, nth, bytes| {
        if nth == 5 {
          let last = bytes.len() - 3;
          bytes[last] ^= 0x10;
        }
      })),
      ..Wiring::default()
    },
  );
  let before = ffmpeg_reads(&source);
  let caught = ffmpeg_reads_as_source(&before, &ffmpeg_reads(&flipped)).expect_err("FFmpeg");
  assert!(caught.contains("its bytes"), "{caught}");
  let bytes = std::fs::read(&flipped).expect("the copy");
  symphonia_reads_as_source(&before, &symphonia_reads(&bytes)).expect_err("symphonia");
  ogg_crate_reads_as_source(&before, &ogg_crate_reads(&bytes), &[0]).expect_err("the ogg crate");
}

/// **O4 — VP8 into `ogv` with its chapters, their titles, its language
/// and its cover reads back by FFmpeg's demuxer and the `ogg` crate.**
/// The chapters are numbered by their ids, which read back; the last
/// one's end, the file's, reads back as it was given, and is not
/// reported; the cover's filename is. Symphonia opens no stream without audio.
///
/// Controls: a chapter's title wired otherwise, and the source's cover
/// held to another picture — each caught.
#[test]
fn o4_vp8_with_chapters_language_and_cover_reads_back() {
  let Some(corpus) = Corpus::new() else { return };
  if !has_vp8() {
    return;
  }
  let source = vp8_mkv(&corpus);
  let copy = at(&corpus, "o4.ogv");
  let report = remux(&source, "ogv", &copy, &Wiring::default());
  assert_eq!(
    report.uncarried(),
    [Uncarried::Filename {
      track: TrackIndex::new(1),
      filename: Utf8Bytes::from_static("cover.png"),
    },],
  );
  // The last chapter ends at the file's end, which FFmpeg reads back as
  // its end: nothing reported, as nothing is moved.
  chapter_spans_hold(&report, &read_source(&source).1, &copy);
  every_reader(&source, &copy, &[]).expect("every reader reads the source");
  let (before, after) = (ffmpeg_reads(&source), ffmpeg_reads(&copy));
  assert_eq!(after.chapters.len(), 2, "the premise: two chapters");
  assert_eq!(after.pictures.len(), 1, "the premise: a cover");
  assert_eq!(after.streams[0].language.as_deref(), Some("fra"));
  // The cover's type and codec, as libavformat hands them over: the
  // front cover, of PNG.
  assert_eq!(
    picture_kinds(&copy),
    [("Cover (front)".into(), "PNG".into())]
  );
  // Control: the source's attachment, of no type — the judge tells it
  // from the copy's.
  assert_ne!(picture_kinds(&source), picture_kinds(&copy));

  // Control: a chapter's title wired otherwise.
  let retitled = at(&corpus, "o4-title.ogv");
  remux(
    &source,
    "ogv",
    &retitled,
    &Wiring {
      chapters: Some(Box::new(|chapters| {
        chapters[1].set_title(Some(Utf8Bytes::from_static("Elsewhere")));
      })),
      ..Wiring::default()
    },
  );
  let caught = ffmpeg_reads_as_source(&before, &ffmpeg_reads(&retitled)).expect_err("caught");
  assert!(caught.contains("chapter 1"), "{caught}");

  // Control: the cover held to another picture.
  let mut other = before.clone();
  other.pictures[0][20] ^= 1;
  let caught = ffmpeg_reads_as_source(&other, &after).expect_err("caught");
  assert!(caught.contains("pictures"), "{caught}");
}

/// **O5 — video and sound in one `ogg` read back by every reader**: VP8
/// and Vorbis, each in its own clock, the frames' times as the source's.
///
/// Control: the video wired a frame late — caught.
#[test]
fn o5_video_and_sound_read_back_by_every_reader() {
  let Some(corpus) = Corpus::new() else { return };
  if !has_vp8() {
    return;
  }
  let source = vp8_vorbis_ogv(&corpus);
  let copy = at(&corpus, "o5.ogg");
  remux(&source, "ogg", &copy, &Wiring::default());
  every_reader(&source, &copy, &[0, 0]).expect("every reader reads the source");

  let late = at(&corpus, "o5-late.ogg");
  remux(
    &source,
    "ogg",
    &late,
    &Wiring {
      times: Some(Box::new(|track, pts, duration| {
        if track.get() == 0 {
          shifted(1)(track, pts, duration)
        } else {
          (pts, duration)
        }
      })),
      ..Wiring::default()
    },
  );
  let caught = every_reader(&source, &late, &[0, 0]).expect_err("caught");
  assert!(caught.starts_with("FFmpeg: stream 0"), "{caught}");
}

/// **O6 — what Ogg cannot hold is refused by name, before anything is
/// written, the packet handed back.** A subtitle, an MP3 track or VP8
/// in `opus` at open; `spx` is still not written; Opus from Matroska,
/// whose milliseconds put its first packet before its pre-skip; and a
/// stream of headers alone at its end. (A packet whose time disagrees
/// with the samples before it is O12's.)
#[test]
fn o6_what_ogg_cannot_hold_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };

  // At open: a codec the flavour does not take.
  let source = vorbis_ogg(&corpus);
  let (table, _, _) = read_source(&source);
  let refused = FfmpegOwnedMuxer::open(
    File::create(at(&corpus, "o6.opus")).expect("create"),
    ContainerName::new("opus"),
    table,
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::CodecNotCarried { track, codec })
      if track.get() == 0 && codec == CodecId::VORBIS),
    "{refused:?}"
  );
  let (table, _, _) = read_source(&source);
  let refused = FfmpegOwnedMuxer::open(
    File::create(at(&corpus, "o6.spx")).expect("create"),
    ContainerName::new("spx"),
    table,
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(refused, Err(MuxOpenError::ContainerNotSupported { .. })),
    "{refused:?}"
  );

  // A packet: Opus from Matroska, its first packet — read at -3 ms, which
  // the pre-skip of 2.5 ms agrees with (O21) — moved a millisecond
  // earlier, past the pre-skip by every sample -4 ms rounds from:
  // refused by name, at its nearest sample, and handed back.
  let source = opus_mkv(&corpus);
  let (table, _, timed) = read_source(&source);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(at(&corpus, "o6-mkv.opus")).expect("create"),
    ContainerName::new("opus"),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("the table is one Ogg holds");
  let Some(DemuxedPacket::Audio(first)) = timed.into_iter().next() else {
    panic!("an audio packet");
  };
  let (track, first) = nudged(first, -1).into_parts();
  match muxer.write_audio(AudioTrackPacket::new(track, first.clone())) {
    Err(MuxError::Backend {
      refusal:
        FfmpegMuxRefusal::Ogg {
          track: Some(at),
          rule: OggRule::Packet(OggPacketRule::Unrepresentable { pts: -192, .. }),
        },
      packet,
    }) => {
      assert_eq!(at, track);
      assert_eq!(
        packet.packet().data().as_ref(),
        first.data().as_ref(),
        "handed back"
      );
    }
    other => panic!("{:?}", other.map_err(|error| error.map_packet(drop))),
  }
  // And the end of a stream that took no packet: headers alone — refused
  // as MPEG audio's road refuses its own (M11), the sink left with what
  // the open wrote, the header pages, and nothing after.
  let opened = std::fs::read(at(&corpus, "o6-mkv.opus")).expect("the file");
  assert!(
    opened.starts_with(b"OggS"),
    "the premise: the open wrote the headers"
  );
  let fault = muxer.finish_into_sink().expect_err("refused");
  assert_eq!(
    std::fs::read(at(&corpus, "o6-mkv.opus")).expect("the file"),
    opened,
    "the sink holds what the open wrote"
  );
  assert!(
    matches!(
      fault.refusal(),
      Some(FfmpegMuxRefusal::Ogg {
        track: None,
        rule: OggRule::NothingWritten
      })
    ),
    "{fault:?}"
  );
}

/// **O7 — a sink that fails ends the output.** A sink that refuses a
/// write: the write's fault names it, and every write after it, and
/// `finish`, is refused by name, nothing reaching the sink. A sink that
/// panics: the panic is caught and named.
#[test]
fn o7_a_sink_that_fails_ends_the_output() {
  let Some(corpus) = Corpus::new() else { return };
  let source = opus_ogg(&corpus);

  /// A sink that takes `room` bytes, then fails — or panics.
  #[derive(Debug)]
  struct Failing {
    room: usize,
    panics: bool,
    taken: usize,
  }
  impl Write for Failing {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
      if self.taken + bytes.len() > self.room {
        if self.panics {
          panic!("the sink gave way");
        }
        return Err(io::Error::other("the sink is full"));
      }
      self.taken += bytes.len();
      Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
      Ok(())
    }
  }
  impl Seek for Failing {
    fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
      Err(io::Error::from(io::ErrorKind::Unsupported))
    }
  }

  for panics in [false, true] {
    let (table, _, timed) = read_source(&source);
    let (mut muxer, _) = FfmpegOwnedMuxer::open(
      Failing {
        room: 4096,
        panics,
        taken: 0,
      },
      ContainerName::new("opus"),
      table,
      &[],
      PacketLimits::default(),
    )
    .expect("the header pages fit");
    let mut fault = None;
    let mut after = None;
    for packet in timed {
      let DemuxedPacket::Audio(p) = packet else {
        continue;
      };
      match muxer.write_audio(p) {
        Ok(()) => {}
        Err(MuxError::Fault(found)) if fault.is_none() => fault = Some(found),
        Err(error) => {
          after = Some(error.map_packet(drop));
          break;
        }
      }
    }
    let fault = fault.expect("the sink's failure is a fault");
    if panics {
      assert_eq!(
        fault.sink_panic().map(Utf8Bytes::as_str),
        Some("the sink gave way")
      );
    } else {
      assert!(
        matches!(fault.error(), Some(OutputError::Sink(_))),
        "{fault:?}"
      );
    }
    assert!(
      matches!(
        after,
        Some(MuxError::Backend {
          refusal: FfmpegMuxRefusal::OutputFailed,
          ..
        })
      ),
      "{after:?}"
    );
    let end = muxer.finish_into_sink().expect_err("refused");
    assert_eq!(end.refusal(), Some(FfmpegMuxRefusal::OutputFailed));
  }
}

/// **O8 — the report's lines are named, and a stream's order is
/// reported.** An attachment Ogg has no place for, a disposition, and a
/// cover written into a comment read back after the timed streams.
#[test]
fn o8_what_ogg_does_not_keep_is_reported() {
  let Some(corpus) = Corpus::new() else { return };
  if !has_vp8() {
    return;
  }
  // The cover first in the table: read back after the video.
  let source = vp8_mkv(&corpus);
  let (mut table, chapters, timed) = read_source(&source);
  table.swap(0, 1);
  let target = at(&corpus, "o8.ogv");
  let (mut muxer, opened) = FfmpegOwnedMuxer::open(
    File::create(&target).expect("create"),
    ContainerName::new("ogv"),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open");
  assert!(
    opened.uncarried().contains(&Uncarried::StreamOrder {
      track: TrackIndex::new(1),
      read_as: 0,
    }) && opened.uncarried().contains(&Uncarried::StreamOrder {
      track: TrackIndex::new(0),
      read_as: 1,
    }),
    "{opened:?}"
  );
  for packet in timed {
    let DemuxedPacket::Video(p) = packet else {
      continue;
    };
    let (_, p) = p.into_parts();
    muxer
      .write_video(VideoTrackPacket::new(TrackIndex::new(1), p))
      .map_err(|error| error.map_packet(drop))
      .expect("written");
  }
  muxer.finish().expect("finished");
  let read = ffmpeg_reads(&target);
  assert_eq!(read.streams[0].kind, TrackKind::Video);
  assert_eq!(read.pictures.len(), 1);
}

/// **O9 — a packet allocates nothing.** Every write of an Opus stream —
/// the first among them — into a sink with room for it allocates no
/// byte: the writer's buffers and the report's room were had at open, and
/// a page's bytes are written from the packet itself. A refusal allocates
/// nothing either (a Vorbis packet 3 ms late, [`OggPacketRule::Gap`]).
///
/// Control: the same writes into a sink that grows — the count sees the
/// sink's growth inside the write.
#[test]
fn o9_a_packet_allocates_nothing() {
  let Some(corpus) = Corpus::new() else { return };
  let source = opus_ogg(&corpus);
  let spent = |sink: Cursor<Vec<u8>>| -> u64 {
    let (table, _, timed) = read_source(&source);
    let (mut muxer, _) = FfmpegOwnedMuxer::open(
      sink,
      ContainerName::new("opus"),
      table,
      &[],
      PacketLimits::default(),
    )
    .expect("open");
    let mut most = 0;
    for packet in timed {
      let DemuxedPacket::Audio(p) = packet else {
        continue;
      };
      let before = allocated();
      muxer
        .write_audio(p)
        .map_err(|error| error.map_packet(drop))
        .expect("written");
      most = most.max(allocated() - before);
    }
    muxer.finish().expect("finished");
    most
  };
  assert_eq!(
    spent(Cursor::new(Vec::with_capacity(1 << 20))),
    0,
    "a write allocated"
  );
  assert!(
    spent(Cursor::new(Vec::new())) > 0,
    "control: the sink's growth is counted"
  );

  // A refusal: nothing allocated, the packet handed back.
  let mkv = vorbis_ms_mkv(&corpus, "o9-vorbis.mkv");
  let (table, _, timed) = read_source(&mkv);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    Cursor::new(Vec::with_capacity(1 << 20)),
    ContainerName::new("oga"),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for (nth, packet) in timed.into_iter().enumerate() {
    let DemuxedPacket::Audio(p) = packet else {
      continue;
    };
    let p = if nth == 10 { nudged(p, 3) } else { p };
    let before = allocated();
    let result = muxer.write_audio(p);
    let spent = allocated() - before;
    if let Err(error) = result {
      assert!(
        matches!(
          error,
          MuxError::Backend {
            refusal: FfmpegMuxRefusal::Ogg {
              rule: OggRule::Packet(OggPacketRule::Gap { .. }),
              ..
            },
            ..
          }
        ),
        "{:?}",
        error.map_packet(drop)
      );
      assert_eq!(spent, 0, "a refusal allocated");
      return;
    }
  }
  panic!("the premise: a packet 3 ms late is a gap");
}

/// `p`, its times `by` milliseconds later: a packet of a Matroska source.
fn nudged(
  p: AudioTrackPacket<Ffmpeg, FfmpegBytes>,
  by: i64,
) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  let (track, p) = p.into_parts();
  let later = |time: Option<Timestamp>| time.map(|t| Timestamp::new(t.pts() + by, t.timebase()));
  let (pts, dts, duration, flags) = (later(p.pts()), later(p.dts()), p.duration(), p.flags());
  let (data, extra) = p.into_parts();
  AudioTrackPacket::new(
    track,
    DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags),
  )
}

/// A 16×16 PNG, to attach.
fn green_png(corpus: &Corpus) -> PathBuf {
  let cover = at(corpus, "mkv-cover.png");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "color=c=green:size=16x16:duration=0.04:rate=25",
    "-frames:v",
    "1",
    text(&cover),
  ]);
  cover
}

/// Vorbis in Matroska with two PNG files attached by name, and
/// the same sound beside a SubRip track: tables of what Ogg holds and
/// what it does not.
fn vorbis_mkv(corpus: &Corpus) -> (PathBuf, PathBuf) {
  let cover = green_png(corpus);
  let vorbis = vorbis_ogg(corpus);
  let out = at(corpus, "source-vorbis-files.mkv");
  ffmpeg(&[
    "-i",
    text(&vorbis),
    "-attach",
    text(&cover),
    "-attach",
    text(&cover),
    "-metadata:s:t",
    "mimetype=image/png",
    "-c",
    "copy",
    text(&out),
  ]);
  let srt = at(corpus, "cues.srt");
  std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:00,500\nA cue\n").expect("the cues");
  let subtitled = at(corpus, "source-vorbis-subtitled.mkv");
  ffmpeg(&[
    "-i",
    text(&vorbis),
    "-i",
    text(&srt),
    "-c",
    "copy",
    text(&subtitled),
  ]);
  (out, subtitled)
}

fn millis() -> Timebase {
  Timebase::new(1, core::num::NonZeroI32::new(1000).expect("not zero"))
}

fn ms(value: i64) -> Timestamp {
  Timestamp::new(value, millis())
}

/// The clock of `rate` samples a second.
fn samples_of(rate: i32) -> Timebase {
  Timebase::new(1, core::num::NonZeroI32::new(rate).expect("not zero"))
}

/// **O10 — what the table cannot hold is refused at open, and what it
/// loses is reported, by name.** Refused: a language with a NUL, a
/// chapter that ends before it starts or starts before zero, a chapter
/// title with a NUL, a subtitle track. Reported: the cover's file name,
/// its flags and the attached-picture flag it gains, a second attachment,
/// the audio track's flags, an empty language, and the ids of chapters a
/// comment cannot number by them.
///
/// Control: the table as read opens with none of the refusals, and
/// chapters numbered by their ids report none.
#[test]
fn o10_the_tables_refusals_and_losses_are_named_at_open() {
  let Some(corpus) = Corpus::new() else { return };
  let (source, subtitled) = vorbis_mkv(&corpus);
  let open = |table: Table, chapters: &[Chapter<Ffmpeg>]| {
    FfmpegOwnedMuxer::open(
      Cursor::new(Vec::new()),
      ContainerName::new("oga"),
      table,
      chapters,
      PacketLimits::default(),
    )
    .map(|(_, report)| report)
  };

  // Control: the table as read opens, reporting what it loses.
  let (table, _, _) = read_source(&source);
  assert_eq!(table.len(), 3, "the premise: audio and two files");
  let report = open(table, &[]).expect("the table opens");
  for line in [
    Uncarried::Filename {
      track: TrackIndex::new(1),
      filename: Utf8Bytes::from_static("mkv-cover.png"),
    },
    Uncarried::Attachment {
      track: TrackIndex::new(2),
    },
  ] {
    assert!(report.uncarried().contains(&line), "{line:?}: {report:?}");
  }

  // The audio track's flags and empty language, and a cover's own flags
  // in place of its picture's.
  let (mut table, _, _) = read_source(&source);
  let cover = table.remove(1).with_disposition(TrackDisposition::DEFAULT);
  table.insert(1, cover);
  let audio = table.remove(0).with_disposition(TrackDisposition::DEFAULT);
  table.insert(0, audio);
  table[0].set_language(Some(Utf8Bytes::from_static("")));
  let report = open(table, &[]).expect("the table opens");
  for line in [
    Uncarried::Language {
      track: TrackIndex::new(0),
      tag: Utf8Bytes::from_static(""),
    },
    Uncarried::Disposition {
      track: TrackIndex::new(0),
      flags: TrackDisposition::DEFAULT,
    },
    Uncarried::Disposition {
      track: TrackIndex::new(1),
      flags: TrackDisposition::DEFAULT,
    },
    Uncarried::DispositionAdded {
      track: TrackIndex::new(1),
      flags: TrackDisposition::ATTACHED_PIC,
    },
  ] {
    assert!(report.uncarried().contains(&line), "{line:?}: {report:?}");
  }

  // Chapters whose ids fall, numbered by their places; control: ids that
  // rise are kept.
  let chapter = |id, start, end| Chapter::<Ffmpeg>::new(id, millis(), ms(start), ms(end));
  let report = open(
    read_source(&source).0,
    &[chapter(7, 0, 500), chapter(3, 500, 1000)],
  )
  .expect("the table opens");
  for line in [
    Uncarried::ChapterId { chapter: 0, id: 7 },
    Uncarried::ChapterId { chapter: 1, id: 3 },
  ] {
    assert!(report.uncarried().contains(&line), "{line:?}: {report:?}");
  }
  let report = open(
    read_source(&source).0,
    &[chapter(3, 0, 500), chapter(7, 500, 1000)],
  )
  .expect("the table opens");
  assert!(
    !report
      .uncarried()
      .iter()
      .any(|line| matches!(line, Uncarried::ChapterId { .. })),
    "control: {report:?}"
  );

  // Refused.
  let mut table = read_source(&source).0;
  table[0].set_language(Some(Utf8Bytes::from_static("e\0ng")));
  let refused = open(table, &[]);
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::TextWithNul { track, .. }) if track.get() == 0
    ),
    "{refused:?}"
  );
  for (wrong, name) in [
    (chapter(0, 1000, 500), "backwards"),
    (chapter(0, -1, 500), "before zero"),
  ] {
    let refused = open(read_source(&source).0, &[wrong]);
    assert!(
      matches!(refused, Err(MuxOpenError::ChapterSpan { chapter: 0 })),
      "{name}: {refused:?}"
    );
  }
  let titled = chapter(0, 0, 500).with_title(Some(Utf8Bytes::from_static("a\0b")));
  let refused = open(read_source(&source).0, &[titled]);
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::ChapterTitleWithNul { chapter: 0 })
    ),
    "{refused:?}"
  );
  let (table, _, _) = read_source(&subtitled);
  let refused = open(table, &[]);
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::CodecNotCarried { track, .. }) if track.get() == 1
    ),
    "{refused:?}"
  );
}

/// The first subtitle packet and the first data packet FFmpeg reads: a
/// SubRip cue from Matroska, a timecode from MOV.
fn subtitle_and_data(
  corpus: &Corpus,
) -> (
  SubtitleTrackPacket<Ffmpeg, FfmpegBytes>,
  DataTrackPacket<Ffmpeg, FfmpegBytes>,
) {
  let srt = at(corpus, "cue.srt");
  std::fs::write(&srt, "1\n00:00:00,000 --> 00:00:00,500\nA cue\n").expect("the cue");
  let cue = at(corpus, "cue.mkv");
  ffmpeg(&["-i", text(&srt), "-c", "copy", text(&cue)]);
  let timecode = at(corpus, "timecode.mov");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "testsrc=size=64x48:rate=25:duration=0.2",
    "-c:v",
    "mpeg4",
    "-timecode",
    "00:00:00:00",
    text(&timecode),
  ]);
  let first = |path: &Path| {
    let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("open");
    let mut found = Vec::new();
    while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
      if matches!(packet, DemuxedPacket::Subtitle(_) | DemuxedPacket::Data(_)) {
        found.push(packet);
      }
    }
    found.into_iter().next().expect("a packet of the kind")
  };
  let DemuxedPacket::Subtitle(subtitle) = first(&cue) else {
    panic!("a subtitle packet");
  };
  let DemuxedPacket::Data(data) = first(&timecode) else {
    panic!("a data packet");
  };
  (subtitle, data)
}

/// **O11 — a packet the table does not take is refused by name and
/// handed back.** A packet on the cover's track, on a track past the
/// table, of no decode time, and a video, a subtitle and a data packet
/// into a stream of sound: each refused by the face's own rule and handed
/// back whole, the report the open's.
///
/// Control: the same packets on the audio track, timed, are written.
#[test]
fn o11_a_packet_the_table_does_not_take_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };
  // FLAC at 48 kHz in frames of 100 ms: every time on the millisecond.
  let source = at(&corpus, "source-flac-files.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=48000:duration=0.5",
    "-attach",
    text(&green_png(&corpus)),
    "-metadata:s:t",
    "mimetype=image/png",
    "-c:a",
    "flac",
    "-frame_size",
    "4800",
    text(&source),
  ]);
  let (table, _, timed) = read_source(&source);
  let (mut muxer, opened) = FfmpegOwnedMuxer::open(
    Cursor::new(Vec::new()),
    ContainerName::new("oga"),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  assert!(format!("{muxer:?}").contains("OggMuxer"), "{muxer:?}");
  let audio: Vec<_> = timed
    .into_iter()
    .filter_map(|packet| match packet {
      DemuxedPacket::Audio(packet) => Some(packet),
      _ => None,
    })
    .collect();
  let first = audio[0].clone();
  let on = |track: usize, dts: bool| {
    let (_, p) = first.clone().into_parts();
    let p = if dts { p } else { p.with_dts(None) };
    AudioTrackPacket::new(TrackIndex::new(track), p)
  };
  let refusal =
    |result: Result<(), MuxError<_, _, AudioTrackPacket<Ffmpeg, FfmpegBytes>>>| match result {
      Err(MuxError::Refused { refusal, packet }) => {
        assert_eq!(
          packet.packet().data().as_ref(),
          first.packet().data().as_ref(),
          "handed back"
        );
        refusal
      }
      other => panic!("{:?}", other.map_err(|error| error.map_packet(drop))),
    };
  assert!(matches!(
    refusal(muxer.write_audio(on(1, true))),
    MuxRefusal::KindMismatch {
      expected: TrackKind::Attachment,
      offered: TrackKind::Audio,
      ..
    }
  ));
  assert!(matches!(
    refusal(muxer.write_audio(on(9, true))),
    MuxRefusal::UnknownTrack { track } if track.get() == 9
  ));
  assert!(matches!(
    refusal(muxer.write_audio(on(0, false))),
    MuxRefusal::MissingDts { track } if track.get() == 0
  ));
  let video = at(&corpus, "source-mpeg4.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "testsrc=size=64x48:rate=25:duration=0.2",
    "-c:v",
    "mpeg4",
    text(&video),
  ]);
  let (_, _, timed) = read_source(&video);
  let Some(DemuxedPacket::Video(frame)) = timed.into_iter().next() else {
    panic!("a video packet");
  };
  let (_, p) = frame.into_parts();
  let refused = muxer
    .write_video(VideoTrackPacket::new(TrackIndex::new(0), p))
    .map_err(|error| error.map_packet(drop));
  assert!(
    matches!(
      refused,
      Err(MuxError::Refused {
        refusal: MuxRefusal::KindMismatch {
          expected: TrackKind::Audio,
          offered: TrackKind::Video,
          ..
        },
        ..
      })
    ),
    "{refused:?}"
  );
  // A cue and a timecode: no track of sound takes either.
  let (cue, timecode) = subtitle_and_data(&corpus);
  let (_, p) = cue.into_parts();
  let refused = muxer
    .write_subtitle(SubtitleTrackPacket::new(TrackIndex::new(0), p))
    .map_err(|error| error.map_packet(drop));
  assert!(
    matches!(
      refused,
      Err(MuxError::Refused {
        refusal: MuxRefusal::KindMismatch {
          expected: TrackKind::Audio,
          offered: TrackKind::Subtitle,
          ..
        },
        ..
      })
    ),
    "{refused:?}"
  );
  let (_, p) = timecode.into_parts();
  let refused = muxer
    .write_data(DataTrackPacket::new(TrackIndex::new(0), p))
    .map_err(|error| error.map_packet(drop));
  assert!(
    matches!(
      refused,
      Err(MuxError::Refused {
        refusal: MuxRefusal::KindMismatch {
          expected: TrackKind::Audio,
          offered: TrackKind::Data,
          ..
        },
        ..
      })
    ),
    "{refused:?}"
  );
  // Nothing refused is reported: the report is the open's.
  assert_eq!(muxer.report(), &opened);
  assert_eq!(muxer.container().as_str(), "oga");
  // Control: the packets on their own track, timed, are written.
  for packet in audio {
    muxer
      .write_audio(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("written");
  }
  muxer.finish().expect("finished");
}

/// 44.1 kHz stereo of `codec`, encoded straight into Matroska at `name`:
/// FFmpeg counts each packet's time in samples, and Matroska keeps it at
/// the nearest millisecond — the encoder's first Vorbis packet at -23 ms,
/// 1024 samples before zero.
fn encoded_ms_mkv(corpus: &Corpus, codec: &str, name: &str) -> PathBuf {
  let mkv = at(corpus, name);
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.21",
    "-c:a",
    codec,
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&mkv),
  ]);
  mkv
}

fn vorbis_ms_mkv(corpus: &Corpus, name: &str) -> PathBuf {
  encoded_ms_mkv(corpus, "vorbis", name)
}

/// `p`, its times `by` milliseconds later: a frame of a Matroska source.
fn nudged_frame(
  p: VideoTrackPacket<Ffmpeg, FfmpegBytes>,
  by: i64,
) -> VideoTrackPacket<Ffmpeg, FfmpegBytes> {
  let (track, p) = p.into_parts();
  let later = |time: Option<Timestamp>| time.map(|t| Timestamp::new(t.pts() + by, t.timebase()));
  let (pts, dts, duration, flags) = (later(p.pts()), later(p.dts()), p.duration(), p.flags());
  let (data, extra) = p.into_parts();
  VideoTrackPacket::new(
    track,
    DemuxVideoPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags),
  )
}

/// Each timed stream's packets as FFmpeg's demuxer reads them, each time
/// and duration at the nearest millisecond, and its bytes' length.
/// A packet's bytes' length, and its time and duration at the nearest
/// millisecond.
type InMillis = (usize, Option<i64>, Option<i64>);

fn in_millis(read: &FfmpegRead) -> Vec<Vec<InMillis>> {
  let ms = |instant: Instant| {
    // seconds `n / d`, at the nearest millisecond, half up.
    let Instant(n, d) = instant;
    i64::try_from((2 * n * 1000 + d).div_euclid(2 * d)).expect("a time")
  };
  read
    .streams
    .iter()
    .filter(|stream| stream.kind != TrackKind::Attachment && !stream.packets.is_empty())
    .map(|stream| {
      stream
        .packets
        .iter()
        .map(|read| (read.bytes.len(), read.pts.map(ms), read.duration.map(ms)))
        .collect()
    })
    .collect()
}

/// Writes `source`'s audio into `container` at `target`, the packet
/// `nudge` names moved by its milliseconds: the report, or the refusal.
fn write_nudged(
  source: &Path,
  container: &str,
  target: &Path,
  nudge: Option<(usize, i64)>,
) -> Result<MuxReport, MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>> {
  let (table, _, timed) = read_source(source);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(container),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("the table is one the container holds");
  for (nth, packet) in timed.into_iter().enumerate() {
    let by = nudge.filter(|&(at, _)| at == nth).map(|(_, by)| by);
    match packet {
      DemuxedPacket::Audio(p) => {
        let p = match by {
          Some(by) => nudged(p, by),
          None => p,
        };
        muxer
          .write_audio(p)
          .map_err(|error| error.map_packet(drop))?;
      }
      DemuxedPacket::Video(p) => {
        let p = match by {
          Some(by) => nudged_frame(p, by),
          None => p,
        };
        muxer
          .write_video(p)
          .map_err(|error| error.map_packet(drop))?;
      }
      other => panic!("a packet the source should not hold: {other:?}"),
    }
  }
  let (_, report) = muxer.finish_into_sink().map_err(MuxError::Fault)?;
  Ok(report)
}

/// **O12 — a millisecond clock over 44.1 kHz audio is written by the
/// samples, and reads back in its own milliseconds.** Vorbis and FLAC at
/// 44.1 kHz from Matroska, which counts milliseconds — a tick no sample
/// lands on: each packet is placed by the running count of samples, and
/// its time agrees with that count at the millisecond, so it is written,
/// nothing is reported of its times, and FFmpeg's demuxer reads every
/// packet's time and duration back in the same millisecond as the
/// source's.
///
/// Controls: one packet 3 ms late — a gap Ogg audio does not carry — is
/// refused by name, oggoat's [`OggPacketRule::Gap`] with the count it
/// expected; 3 ms early, [`OggPacketRule::Overlap`]; 1 ms late — within
/// a tick of the count — written at the count, the move reported
/// ([`Uncarried::TimesMoved`]). And the law's own judge: the copy read
/// against a source one packet of which is a millisecond off fails it.
#[test]
fn o12_a_millisecond_clock_over_44100_is_written_by_the_samples() {
  let Some(corpus) = Corpus::new() else { return };
  for name in ["vorbis", "flac"] {
    let mkv = encoded_ms_mkv(&corpus, name, &format!("o12-{name}.mkv"));
    let copy = at(&corpus, &format!("o12-{name}.oga"));
    let report = write_nudged(&mkv, "oga", &copy, None)
      .unwrap_or_else(|error| panic!("{name}: written whole: {error:?}"));
    assert!(
      !report.uncarried().iter().any(|line| matches!(
        line,
        Uncarried::Rewritten { .. }
          | Uncarried::Ogg {
            loss: OggLoss::FrameDurations,
            ..
          }
      )),
      "{name}: {report:?}"
    );
    let source = in_millis(&ffmpeg_reads(&mkv));
    let read = in_millis(&ffmpeg_reads(&copy));
    assert_eq!(
      read, source,
      "{name}: read back in the source's milliseconds"
    );
    assert!(
      source[0].len() > 20,
      "{name}: the premise, a stream of packets"
    );

    // The premise: the source's milliseconds are no sample's.
    let packets = &ffmpeg_reads(&mkv).streams[0].packets;
    assert!(
      packets
        .iter()
        .any(|read| read.pts.is_some_and(|Instant(n, d)| (n * 44_100) % d != 0)),
      "{name}: a millisecond no sample lands on"
    );

    // The judge's control: one packet's time a millisecond off.
    let mut off = source.clone();
    off[0][7].1 = off[0][7].1.map(|ms| ms + 1);
    assert_ne!(read, off, "{name}: the judge catches a millisecond");

    // Control: a millisecond late, the tick the samples do not round to:
    // within a tick, written at the count, the move reported.
    let target = at(&corpus, &format!("o12-{name}-1.oga"));
    let report = write_nudged(&mkv, "oga", &target, Some((12, 1))).expect("written");
    let mut offered = offered_ms(&mkv);
    offered[12].0 += 1;
    let furthest = furthest_move(&offered, &target, 44_100).expect("a move");
    assert!(
      report.uncarried().contains(&Uncarried::TimesMoved {
        track: TrackIndex::new(0),
        largest: Timestamp::new(furthest, samples_of(44_100)),
      }),
      "{name}: {report:?}"
    );
    assert_eq!(
      in_millis(&ffmpeg_reads(&target)),
      source,
      "{name}: at the count"
    );

    // Controls: a packet 3 ms late, 3 ms early.
    for (by, gap) in [(3, true), (-3, false)] {
      let target = at(&corpus, &format!("o12-{name}-{by}.oga"));
      let refused = write_nudged(&mkv, "oga", &target, Some((12, by)))
        .expect_err("a time the samples do not count is refused");
      let rule = match refused {
        MuxError::Backend {
          refusal:
            FfmpegMuxRefusal::Ogg {
              track: Some(track),
              rule: OggRule::Packet(rule),
            },
          ..
        } if track.get() == 0 => rule,
        other => panic!("{name} {by}: {other:?}"),
      };
      match (gap, rule) {
        (true, OggPacketRule::Gap { expected, offered })
        | (false, OggPacketRule::Overlap { expected, offered }) => {
          // The count expected is the samples before the packet, whose
          // millisecond is the packet's own; the time offered is 3 ms
          // off it.
          let at_ms = |samples: i64| (2 * samples * 1000 + 44_100).div_euclid(2 * 44_100);
          assert_eq!(at_ms(expected), source[0][12].1.expect("a time"), "{name}");
          assert_eq!(at_ms(offered) - at_ms(expected), by, "{name}");
        }
        (_, rule) => panic!("{name} {by}: {rule:?}"),
      }
    }
  }

  // Control, of the source's own: Vorbis copied into Matroska from Ogg
  // by FFmpeg's command line, the fourth packet 69.66 ms of samples from
  // the first at 69 — no millisecond nearest the first packet's own
  // nearest sample, but one anchor's every time agrees with: written
  // whole, nothing reported of its times, each packet read back in the
  // source's millisecond (a copy whose times fit no one anchor is O21's).
  let copied = at(&corpus, "o12-copied.mkv");
  ffmpeg(&[
    "-i",
    text(&vorbis_ogg(&corpus)),
    "-c",
    "copy",
    text(&copied),
  ]);
  let target = at(&corpus, "o12-copied.oga");
  let report = write_nudged(&copied, "oga", &target, None).expect("written whole");
  assert_eq!(moves(&report), [], "{report:?}");
  assert_eq!(first_stream_ms(&target), first_stream_ms(&copied));
  // The premise: the first packet's nearest sample is not the anchor.
  let first = ffmpeg_reads(&copied).streams[0].packets[0]
    .pts
    .expect("a time");
  let nearest = (2 * ms_away(first) * 44_100 + 1000).div_euclid(2000);
  let Instant(n, d) = ffmpeg_reads(&target).streams[0].packets[0]
    .pts
    .expect("a time");
  assert_ne!(
    i64::try_from(n * 44_100 / d).expect("samples"),
    nearest,
    "the premise"
  );
}

/// **O13 — a VP8 frame is written at its frame rate's tick, and one
/// between two ticks is refused, never rounded.** VP8 at 30000/1001
/// frames a second in Matroska, which counts milliseconds — a frame
/// lasting 33.37 ms: the header states the track's frame rate, each
/// frame's millisecond agrees with its tick of that rate, so it is
/// written, nothing reported of its times, and FFmpeg's demuxer reads
/// every frame back in the source's millisecond.
///
/// Controls: one frame 5 ms late, and one 1 ms late — on no tick of the
/// frame rate, the nearest tick reading back a millisecond or more away
/// — each refused by name ([`FfmpegMuxRefusal::ClockInexact`], the clock
/// the header states), the packet handed back; the judge a millisecond
/// off, caught.
#[test]
fn o13_a_vp8_frame_off_its_frame_rate_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  if !has_vp8() {
    return;
  }
  let mkv = at(&corpus, "o13.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "testsrc=size=64x48:rate=30000/1001:duration=1",
    "-c:v",
    "libvpx",
    "-b:v",
    "200k",
    text(&mkv),
  ]);
  let copy = at(&corpus, "o13.ogv");
  let report = write_nudged(&mkv, "ogv", &copy, None).expect("written whole");
  assert!(
    !report
      .uncarried()
      .iter()
      .any(|line| matches!(line, Uncarried::Rewritten { .. })),
    "{report:?}"
  );
  let times = |read: &FfmpegRead| -> Vec<(usize, Option<i64>)> {
    in_millis(read)[0]
      .iter()
      .map(|&(bytes, pts, _)| (bytes, pts))
      .collect()
  };
  let source = times(&ffmpeg_reads(&mkv));
  let read = times(&ffmpeg_reads(&copy));
  assert_eq!(read, source, "read back in the source's milliseconds");
  assert_eq!(source.len(), 30, "the premise: a second of frames");
  assert!(
    source
      .iter()
      .any(|(_, pts)| pts.is_some_and(|ms| ms * 30_000 % 1_001_000 != 0)),
    "the premise: a millisecond no frame's tick lands on"
  );
  let mut off = source.clone();
  off[7].1 = off[7].1.map(|ms| ms + 1);
  assert_ne!(read, off, "the judge catches a millisecond");

  for by in [5, 1] {
    let refused = write_nudged(
      &mkv,
      "ogv",
      &at(&corpus, &format!("o13-{by}.ogv")),
      Some((7, by)),
    )
    .expect_err("a frame off its tick is refused");
    match refused {
      MuxError::Backend {
        refusal:
          FfmpegMuxRefusal::ClockInexact {
            track,
            timestamp,
            clock,
          },
        ..
      } => {
        assert_eq!(track.get(), 0);
        assert_eq!(Some(timestamp.pts()), source[7].1.map(|ms| ms + by), "{by}");
        assert_eq!(
          (clock.num(), clock.den().get()),
          (1001, 30_000),
          "the header's rate"
        );
      }
      other => panic!("{by}: {other:?}"),
    }
  }
}

/// The chapters FFmpeg's demuxer reads of `path`: each title, start and
/// end, in milliseconds, in its order.
fn chapters_read(path: &Path) -> Vec<(Option<String>, i64, i64)> {
  let ms = |Instant(n, d): Instant| i64::try_from(n * 1000 / d).expect("a time");
  ffmpeg_reads(path)
    .chapters
    .iter()
    .map(|(title, start, end)| (title.clone(), ms(*start), ms(*end)))
    .collect()
}

/// Every chapter of `table` reported moved ([`Uncarried::ChapterSpan`])
/// where — and only where — FFmpeg's demuxer reads its span back from
/// `copy` otherwise than the table gave it, each found by its title.
fn chapter_spans_hold(report: &MuxReport, table: &[Chapter<Ffmpeg>], copy: &Path) {
  let read = chapters_read(copy);
  let ms = |at: Timestamp| {
    let Instant(n, d) = instant(at);
    i64::try_from(n * 1000 / d).expect("a time")
  };
  for (index, chapter) in table.iter().enumerate() {
    let title = chapter.title().map(|title| title.as_str().to_owned());
    let back = read
      .iter()
      .find(|(read, ..)| *read == title)
      .map(|&(_, start, end)| (start, end));
    let reported = report
      .uncarried()
      .contains(&Uncarried::ChapterSpan { chapter: index });
    assert_eq!(
      reported,
      back != Some((ms(chapter.start()), ms(chapter.end()))),
      "chapter {index} reported where it reads back moved: {read:?} {report:?}"
    );
  }
}

/// **O14 — a chapter's end is judged as FFmpeg reads it: where the next
/// chapter by start begins, whatever the table's order.** Opus into
/// `opus`, three chapters out of order — A 0–500, B 1000–1300, C
/// 500–1000 — each ending where the next by start begins: FFmpeg reads
/// A and C back with the ends written, and only B, the last, which ends
/// at the file's end, is reported ([`Uncarried::ChapterSpan`]).
///
/// FFmpeg ends each chapter, sorted by start and then by id, at the
/// file's end, unless the next starts after it and before that
/// (`compute_chapters_end`): the reviewer's table past the file's end,
/// A 0–1000, B 1000–2000, C 2000–2500 over 1.37 s of Opus — B read back
/// ending at the file's end, C as 2000–2000 — reports B and C, and a last
/// chapter given the file's end as its own reports nothing. Every case
/// holds each chapter reported where, and only where, FFmpeg reads it
/// back moved.
///
/// Controls: the reviewer's table — A 0–1000, B 1000–1300, C 500–600 —
/// whose A abuts B in the table's order but not by start: A, read back
/// ending at C's start, is reported, and C, and B; C's end wired to 900,
/// which FFmpeg reads back as 1000 — reported; two chapters of one start,
/// which FFmpeg's sort orders by id — the first, read back ending at the
/// file's end, reported, the second, ending at the next start, not.
#[test]
fn o14_a_chapters_end_is_the_next_by_start() {
  let Some(corpus) = Corpus::new() else { return };
  let source = opus_ogg(&corpus);
  let chapter = |id: i64, start: i64, end: i64, title: &'static str| {
    Chapter::<Ffmpeg>::new(id, millis(), ms(start), ms(end))
      .with_title(Some(Utf8Bytes::from_static(title)))
  };
  let spans = |report: &MuxReport| -> Vec<usize> {
    report
      .uncarried()
      .iter()
      .filter_map(|line| match line {
        Uncarried::ChapterSpan { chapter } => Some(*chapter),
        _ => None,
      })
      .collect()
  };
  let written = |name: &str, table: Vec<Chapter<Ffmpeg>>| {
    let copy = at(&corpus, name);
    let report = remux(
      &source,
      "opus",
      &copy,
      &Wiring {
        chapters: Some({
          let table = table.clone();
          Box::new(move |chapters| *chapters = table.clone())
        }),
        ..Wiring::default()
      },
    );
    chapter_spans_hold(&report, &table, &copy);
    (spans(&report), chapters_read(&copy))
  };

  let (reported, read) = written(
    "o14.opus",
    vec![
      chapter(0, 0, 500, "A"),
      chapter(1, 1000, 1300, "B"),
      chapter(2, 500, 1000, "C"),
    ],
  );
  assert_eq!(reported, [1], "only the last chapter's end is not kept");
  let read_of = |title: &str| {
    read
      .iter()
      .find(|(t, ..)| t.as_deref() == Some(title))
      .map(|&(_, start, end)| (start, end))
  };
  assert_eq!(read_of("A"), Some((0, 500)), "{read:?}");
  assert_eq!(read_of("C"), Some((500, 1000)), "{read:?}");
  assert_eq!(read_of("B").map(|(start, _)| start), Some(1000), "{read:?}");
  assert_ne!(
    read_of("B"),
    Some((1000, 1300)),
    "the premise: B's end is not kept"
  );

  // Control: the reviewer's table, A abutting B in the table's order.
  let (reported, read) = written(
    "o14-table-order.opus",
    vec![
      chapter(0, 0, 1000, "A"),
      chapter(1, 1000, 1300, "B"),
      chapter(2, 500, 600, "C"),
    ],
  );
  assert_eq!(reported, [0, 1, 2], "{read:?}");
  assert!(read.contains(&(Some("A".into()), 0, 500)), "{read:?}");

  // Control: C's end not the next start.
  let (reported, read) = written(
    "o14-short.opus",
    vec![
      chapter(0, 0, 500, "A"),
      chapter(1, 1000, 1300, "B"),
      chapter(2, 500, 900, "C"),
    ],
  );
  assert_eq!(reported, [1, 2], "{read:?}");
  assert!(read.contains(&(Some("C".into()), 500, 1000)), "{read:?}");

  // Control: two chapters of one start.
  let (reported, read) = written(
    "o14-tied.opus",
    vec![
      chapter(0, 0, 500, "A"),
      chapter(1, 0, 500, "T"),
      chapter(2, 500, 1000, "C"),
    ],
  );
  assert_eq!(reported, [0, 2], "{read:?}");
  assert!(read.contains(&(Some("T".into()), 0, 500)), "{read:?}");

  // Past the file's end: B read back ending at it, C at its own start.
  let (reported, read) = written(
    "o14-past.opus",
    vec![
      chapter(0, 0, 1000, "A"),
      chapter(1, 1000, 2000, "B"),
      chapter(2, 2000, 2500, "C"),
    ],
  );
  assert_eq!(reported, [1, 2], "{read:?}");
  let file_end = read
    .iter()
    .find(|(title, ..)| title.as_deref() == Some("B"))
    .map(|&(_, _, end)| end)
    .expect("B");
  assert!(file_end < 2000, "the premise: B's next starts past the end");
  assert!(read.contains(&(Some("C".into()), 2000, 2000)), "{read:?}");

  // Control: a last chapter given the file's end.
  let (reported, read) = written(
    "o14-to-the-end.opus",
    vec![chapter(0, 0, 700, "A"), chapter(1, 700, file_end, "B")],
  );
  assert_eq!(reported, [] as [usize; 0], "{read:?}");

  // A chapter past the file's end, given its start as its end: read back
  // so, not reported (the reviewer's R05, case 8).
  let (reported, read) = written(
    "o14-after.opus",
    vec![
      chapter(0, 0, file_end, "A"),
      chapter(1, file_end + 1, file_end + 1, "B"),
    ],
  );
  assert_eq!(reported, [] as [usize; 0], "{read:?}");
  assert!(
    read.contains(&(Some("B".into()), file_end + 1, file_end + 1)),
    "{read:?}"
  );

  // Two chapters of one start, the first given no span: FFmpeg ends it at
  // the file's end, the next by start not after it — reported (case 9).
  let (reported, read) = written(
    "o14-tied-empty.opus",
    vec![chapter(0, 0, 0, "A"), chapter(1, 0, file_end, "B")],
  );
  assert_eq!(reported, [0], "{read:?}");
  assert!(read.contains(&(Some("A".into()), 0, file_end)), "{read:?}");

  // Theora, whose last granule position counts its key frame and the
  // frames since (`theora_gptopts`): a chapter given the file's end, as
  // FFmpeg reads it, is not reported; one a millisecond past, reported.
  let theora = theora_fixture();
  let theora_written = |name: &str, table: Vec<Chapter<Ffmpeg>>| {
    let copy = at(&corpus, name);
    let report = remux(
      &theora,
      "ogv",
      &copy,
      &Wiring {
        chapters: Some({
          let table = table.clone();
          Box::new(move |chapters| *chapters = table.clone())
        }),
        ..Wiring::default()
      },
    );
    chapter_spans_hold(&report, &table, &copy);
    (spans(&report), chapters_read(&copy))
  };
  let (_, read) = theora_written("o14-theora-probe.ogv", vec![chapter(0, 0, 100_000, "P")]);
  let theora_end = read[0].2;
  assert!(theora_end > 0, "the premise: {read:?}");
  for (by, expected) in [(0, &[] as &[usize]), (1, &[0])] {
    let (reported, read) = theora_written(
      &format!("o14-theora{by}.ogv"),
      vec![chapter(0, 0, theora_end + by, "A")],
    );
    assert_eq!(reported, expected, "{by}: {read:?}");
  }
}

/// **O15 — a track's replay gain is not written, and reported by name.**
/// Vorbis whose comment states a track gain and peak, which FFmpeg's
/// reader hands over as the track's coded side data
/// (`AV_PKT_DATA_REPLAYGAIN`, `oggparsevorbis.c`): into `oga`, the copy
/// holds none — FFmpeg reads none back — and the report says so once
/// ([`Uncarried::CodedSideData`], [`CodedSideDataReadBack::Lost`]).
///
/// Control: the same stream of no gain — nothing declared, nothing
/// reported.
#[test]
fn o15_replay_gain_is_reported_not_written() {
  let Some(corpus) = Corpus::new() else { return };
  let gain = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_REPLAYGAIN as i32;
  let coded = |path: &Path| -> Vec<i32> {
    let demuxer = FfmpegOwnedDemuxer::open(path).expect("FFmpeg's demuxer opens it");
    demuxer.tracks()[0]
      .extra()
      .ticket()
      .coded_side_data()
      .iter()
      .map(|entry| entry.kind())
      .collect()
  };
  for gained in [true, false] {
    let source = at(&corpus, &format!("o15-{gained}-source.ogg"));
    let mut args = vec![
      "-f",
      "lavfi",
      "-i",
      "sine=frequency=330:sample_rate=44100:duration=1.21",
      "-c:a",
      "vorbis",
      "-strict",
      "-2",
      "-ac",
      "2",
    ];
    if gained {
      args.extend([
        "-metadata",
        "REPLAYGAIN_TRACK_GAIN=-6.00 dB",
        "-metadata",
        "REPLAYGAIN_TRACK_PEAK=0.5",
      ]);
    }
    args.push(text(&source));
    ffmpeg(&args);
    assert_eq!(coded(&source).contains(&gain), gained, "the premise");
    let copy = at(&corpus, &format!("o15-{gained}.oga"));
    let report = remux(&source, "oga", &copy, &Wiring::default());
    assert!(!coded(&copy).contains(&gain), "no gain written");
    let lines: Vec<(usize, i32, CodedSideDataReadBack)> = report
      .uncarried()
      .iter()
      .filter_map(|line| match line {
        Uncarried::CodedSideData {
          track,
          kind,
          read_back,
          ..
        } => Some((track.get(), *kind, *read_back)),
        _ => None,
      })
      .collect();
    let expected = if gained {
      vec![(0, gain, CodedSideDataReadBack::Lost)]
    } else {
      vec![]
    };
    assert_eq!(lines, expected, "{gained}: {report:?}");
  }
}

/// **O16 — what the writer names by its own track is reported by the
/// table's.** Vorbis encoded into Matroska with a PNG attached, the
/// table turned so the attachment comes first — the cover, which the
/// writer holds no stream for — and the Vorbis track second, the writer's
/// first: the encoder's comment the writer reports
/// ([`OggLoss::EncoderComment`]) names table track 1, and a packet 3 ms
/// late, which the writer refuses ([`OggPacketRule::Gap`]), names track 1.
///
/// Control: the table in its own order, the Vorbis track first — both
/// name track 0.
#[test]
fn o16_the_writers_track_is_reported_by_the_tables() {
  let Some(corpus) = Corpus::new() else { return };
  let cover = green_png(&corpus);
  let mkv = at(&corpus, "o16.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.21",
    "-attach",
    text(&cover),
    "-metadata:s:t",
    "mimetype=image/png",
    "-c:a",
    "vorbis",
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&mkv),
  ]);
  for turned in [true, false] {
    let (mut table, _, timed) = read_source(&mkv);
    assert_eq!(
      table.iter().map(|row| row.kind()).collect::<Vec<_>>(),
      [TrackKind::Audio, TrackKind::Attachment],
      "the premise"
    );
    if turned {
      table.swap(0, 1);
    }
    let vorbis = TrackIndex::new(usize::from(turned));
    let (mut muxer, opened) = FfmpegOwnedMuxer::open(
      File::create(at(&corpus, &format!("o16-{turned}.oga"))).expect("create"),
      ContainerName::new("oga"),
      table,
      &[],
      PacketLimits::default(),
    )
    .expect("open");
    assert!(
      opened.uncarried().iter().any(|line| matches!(
        line,
        Uncarried::Ogg { track, loss: OggLoss::EncoderComment { .. } } if *track == vorbis
      )),
      "{turned}: {opened:?}"
    );
    let mut refused = None;
    for (nth, packet) in timed.into_iter().enumerate() {
      let DemuxedPacket::Audio(p) = packet else {
        continue;
      };
      let (_, p) = p.into_parts();
      let p = AudioTrackPacket::new(vorbis, p);
      let p = if nth == 12 { nudged(p, 3) } else { p };
      if let Err(error) = muxer.write_audio(p) {
        refused = Some(error.map_packet(drop));
        break;
      }
    }
    assert!(
      matches!(
        refused,
        Some(MuxError::Backend {
          refusal: FfmpegMuxRefusal::Ogg {
            track: Some(track),
            rule: OggRule::Packet(OggPacketRule::Gap { .. }),
          },
          ..
        }) if track == vorbis
      ),
      "{turned}: {refused:?}"
    );
  }
}

/// Each attached picture of `path`, as libavformat hands it to the
/// application: its type, by the name FFmpeg gives it (the stream's
/// `comment`), and its codec.
fn picture_kinds(path: &Path) -> Vec<(String, String)> {
  let input = ffmpeg_next::format::input(path).expect("libavformat opens it");
  input
    .streams()
    .filter(|stream| {
      stream
        .disposition()
        .contains(ffmpeg_next::format::stream::Disposition::ATTACHED_PIC)
    })
    .map(|stream| {
      (
        stream
          .metadata()
          .get("comment")
          .unwrap_or_default()
          .to_owned(),
        format!("{:?}", stream.parameters().id()),
      )
    })
    .collect()
}

/// Each picture symphonia reads of an Ogg file's comment
/// (`METADATA_BLOCK_PICTURE`), through its API: its MIME type, its usage
/// and its bytes.
fn symphonia_pictures(bytes: &[u8]) -> Vec<(String, Option<String>, Vec<u8>)> {
  use symphonia::core::{
    formats::FormatOptions, io::MediaSourceStream, meta::MetadataOptions, probe::Hint,
  };
  let stream = MediaSourceStream::new(Box::new(Cursor::new(bytes.to_vec())), Default::default());
  let mut probed = symphonia::default::get_probe()
    .format(
      Hint::new().with_extension("ogg"),
      stream,
      &FormatOptions::default(),
      &MetadataOptions::default(),
    )
    .expect("symphonia opens it");
  probed
    .format
    .metadata()
    .current()
    .map(|revision| {
      revision
        .visuals()
        .iter()
        .map(|visual| {
          (
            visual.media_type.clone(),
            visual.usage.map(|usage| format!("{usage:?}")),
            visual.data.to_vec(),
          )
        })
        .collect()
    })
    .unwrap_or_default()
}

/// **O17 — the cover reads back as the front cover, its MIME type its
/// codec's.** Vorbis with a PNG attached, and with a JPEG: into `oga`,
/// symphonia reads the picture's MIME type, its usage — the front cover
/// — and its bytes through its API, and libavformat names its type
/// ("Cover (front)") and its codec.
///
/// Control: each judge tells the PNG's copy from the JPEG's.
#[test]
fn o17_the_cover_reads_back_as_the_front_cover() {
  let Some(corpus) = Corpus::new() else { return };
  let mut reads = Vec::new();
  for (ext, mime, codec) in [("png", "image/png", "PNG"), ("jpg", "image/jpeg", "MJPEG")] {
    let picture = at(&corpus, &format!("o17.{ext}"));
    ffmpeg(&[
      "-f",
      "lavfi",
      "-i",
      "color=c=green:size=16x16:duration=0.04:rate=25",
      "-frames:v",
      "1",
      text(&picture),
    ]);
    let mkv = at(&corpus, &format!("o17-{ext}.mkv"));
    ffmpeg(&[
      "-f",
      "lavfi",
      "-i",
      "sine=frequency=330:sample_rate=44100:duration=1.21",
      "-attach",
      text(&picture),
      "-metadata:s:t",
      &format!("mimetype={mime}"),
      "-c:a",
      "vorbis",
      "-strict",
      "-2",
      "-ac",
      "2",
      text(&mkv),
    ]);
    let copy = at(&corpus, &format!("o17-{ext}.oga"));
    remux(&mkv, "oga", &copy, &Wiring::default());
    let bytes = std::fs::read(&picture).expect("the picture");
    let symphonia = symphonia_pictures(&std::fs::read(&copy).expect("the copy"));
    assert_eq!(
      symphonia,
      [(mime.to_owned(), Some("FrontCover".to_owned()), bytes)],
      "{ext}"
    );
    let libavformat = picture_kinds(&copy);
    assert_eq!(
      libavformat,
      [("Cover (front)".to_owned(), codec.to_owned())],
      "{ext}"
    );
    reads.push((symphonia, libavformat));
  }
  assert_ne!(reads[0].0, reads[1].0, "symphonia tells them apart");
  assert_ne!(reads[0].1, reads[1].1, "libavformat tells them apart");
}

/// The fixture of libtheora's own writing: 12 frames of 64x48 at
/// 24000/1001, a keyframe every 4th, each packet on a page of its own
/// (`tests/fixtures/theora/README.md` says how it was made).
fn theora_fixture() -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/theora/theora-12f.ogv")
}

/// Every frame FFmpeg's decoder decodes of the first video stream of
/// `path`, through libavcodec's API: each plane's visible rows.
fn ffmpeg_decodes(path: &Path) -> Vec<Vec<u8>> {
  let mut input = ffmpeg_next::format::input(path).expect("libavformat opens it");
  let stream = input
    .streams()
    .best(ffmpeg_next::media::Type::Video)
    .expect("a video stream");
  let index = stream.index();
  let mut decoder = ffmpeg_next::codec::context::Context::from_parameters(stream.parameters())
    .expect("a context")
    .decoder()
    .video()
    .expect("a video decoder");
  let mut frames = Vec::new();
  let mut frame = ffmpeg_next::util::frame::video::Video::empty();
  let mut drain = |decoder: &mut ffmpeg_next::decoder::Video, frames: &mut Vec<Vec<u8>>| {
    while decoder.receive_frame(&mut frame).is_ok() {
      let mut pixels = Vec::new();
      for plane in 0..frame.planes() {
        let (width, stride) = (frame.plane_width(plane) as usize, frame.stride(plane));
        for row in 0..frame.plane_height(plane) as usize {
          pixels.extend_from_slice(&frame.data(plane)[row * stride..][..width]);
        }
      }
      frames.push(pixels);
    }
  };
  for (stream, packet) in input.packets() {
    if stream.index() == index {
      decoder.send_packet(&packet).expect("a packet decoded");
      drain(&mut decoder, &mut frames);
    }
  }
  decoder.send_eof().expect("the end");
  drain(&mut decoder, &mut frames);
  frames
}

/// Each packet's granule position of the one stream of `bytes` past its
/// three headers, as the `ogg` crate reads the page it ends.
fn theora_granules(bytes: &[u8]) -> Vec<Option<u64>> {
  let streams = ogg_crate_reads(bytes);
  assert_eq!(streams.len(), 1, "one stream");
  streams[0].1[3..]
    .iter()
    .map(|(_, granule)| *granule)
    .collect()
}

/// **O18 — Theora that libtheora wrote reads back by FFmpeg and the `ogg`
/// crate.** The committed fixture, remuxed into `ogv` through oggoat:
/// FFmpeg's demuxer reads every frame's bytes and time as the source's,
/// its decoder decodes the same pixels, and every page's granule position
/// — the last keyframe's number, counted from 1 as bitstream 3.2.1
/// counts, shifted by libtheora's six bits, and the frames since — is
/// the one libtheora wrote for that frame.
///
/// Controls: every frame wired a frame late — caught by FFmpeg's times
/// and by the granule positions; and the judge of the granules catches
/// one off by one. The source's comment header is reported
/// ([`OggLoss::EncoderComment`]).
#[test]
fn o18_theora_reads_back_by_ffmpeg_and_the_ogg_crate() {
  let dir = tempfile::tempdir().expect("a directory");
  let source = theora_fixture();
  let copy = dir.path().join("o18.ogv");
  let report = remux(&source, "ogv", &copy, &Wiring::default());
  // The source's comment header — libtheora's vendor string — is not
  // the copy's, as of every Xiph codec (O2).
  assert_eq!(
    report.uncarried(),
    [Uncarried::Ogg {
      track: TrackIndex::new(0),
      loss: OggLoss::EncoderComment { bytes: 62 },
    }],
  );
  every_reader(&source, &copy, &[]).expect("every reader reads the source");

  let read = ffmpeg_reads(&copy);
  assert_eq!(read.streams.len(), 1, "the premise: one stream");
  assert_eq!(read.streams[0].packets.len(), 12, "the premise: 12 frames");
  let decoded = ffmpeg_decodes(&copy);
  assert_eq!(decoded.len(), 12, "FFmpeg decodes every frame");
  assert_eq!(decoded, ffmpeg_decodes(&source), "the source's pixels");

  let written = theora_granules(&std::fs::read(&source).expect("the source"));
  assert!(
    written.iter().all(Option::is_some),
    "the premise: each source packet ends a page"
  );
  assert_eq!(
    written[3..6],
    [Some((1 << 6) + 3), Some(5 << 6), Some((5 << 6) + 1)],
    "the premise: bitstream 3.2.1's granules, frames counted from 1, a keyframe at the 5th"
  );
  let granules = theora_granules(&std::fs::read(&copy).expect("the copy"));
  assert!(granules.iter().any(Option::is_some), "a page ends a frame");
  let judge = |granules: &[Option<u64>], written: &[Option<u64>]| -> Result<(), String> {
    if granules.len() != written.len() {
      return Err(format!("{} frames, of {}", granules.len(), written.len()));
    }
    for (frame, (read, written)) in granules.iter().zip(written).enumerate() {
      if read.is_some() && read != written {
        return Err(format!(
          "frame {frame}: a granule of {read:?}, of {written:?}"
        ));
      }
    }
    Ok(())
  };
  judge(&granules, &written).expect("libtheora's granules");
  assert_eq!(
    granules.last(),
    written.last(),
    "the last page states the end"
  );

  // Control: the judge catches one granule off by one.
  let mut off = written.clone();
  let at = granules
    .iter()
    .position(Option::is_some)
    .expect("a granule");
  off[at] = off[at].map(|granule| granule + 1);
  judge(&granules, &off).expect_err("caught");

  // Control: every frame a frame late.
  let late = dir.path().join("o18-late.ogv");
  remux(
    &source,
    "ogv",
    &late,
    &Wiring {
      times: Some(shifted(1)),
      ..Wiring::default()
    },
  );
  let caught = every_reader(&source, &late, &[]).expect_err("caught");
  assert!(caught.starts_with("FFmpeg: stream 0"), "{caught}");
  let caught = judge(
    &theora_granules(&std::fs::read(&late).expect("the copy")),
    &written,
  )
  .expect_err("caught");
  assert!(caught.starts_with("frame"), "{caught}");
}

/// `row` described by the parameters `params` makes of its codec: its
/// ticket, its time base, its extradata and its language kept.
fn reparamed(
  row: TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>,
  params: impl FnOnce(CodecId) -> mediaencode::mediaspine::demuxer::TrackParams<Ffmpeg>,
) -> TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket> {
  let codec = row.codec();
  let (timebase, _, extradata, ticket, language, _, _) = row.into_parts_with_disposition();
  TrackDescription::new(timebase, params(codec), ticket)
    .expect("a timed description")
    .with_extradata(extradata)
    .with_language(language)
}

/// **O19 — a table the Ogg road cannot open is refused by name, and
/// nothing is written.** Over the Theora fixture's one track: described
/// as data while its ticket is video ([`MuxOpenError::MediaTypeMismatch`]);
/// of a kind no backend named ([`MuxOpenError::UnknownTrackKind`]); and a
/// frame rate of `2^31` frames a second, which no clock of 32-bit terms
/// counts ([`MuxOpenError::ConfigurationInvalid`]).
///
/// Controls: the table as read opens; and a frame rate of `2^31 - 1`
/// frames, the most a clock counts, opens.
#[test]
fn o19_a_table_ogg_cannot_open_is_refused_by_name() {
  use mediaencode::mediaspine::demuxer::{DataTrackParams, TrackParams, UnknownTrackParams};
  let dir = tempfile::tempdir().expect("a directory");
  let source = theora_fixture();
  let open = |name: &str, change: &dyn Fn(&mut Table)| {
    let (mut table, _, _) = read_source(&source);
    change(&mut table);
    let target = dir.path().join(name);
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new("ogv"),
      table,
      &[],
      PacketLimits::default(),
    )
    .map(drop);
    (opened, std::fs::metadata(&target).expect("the file").len())
  };
  // The identification header's frame rate, `FRN` frames every `FRD`
  // seconds, set to `frames` frames.
  let rated = |frames: u32| {
    move |table: &mut Table| {
      let mut extradata = match table[0].extradata() {
        Some(bytes) => bytes.as_ref().to_vec(),
        None => table[0].side_data().extradata().to_vec(),
      };
      let at = extradata
        .windows(7)
        .position(|window| window == b"\x80theora")
        .expect("the identification header");
      extradata[at + 22..at + 26].copy_from_slice(&frames.to_be_bytes());
      extradata[at + 26..at + 30].copy_from_slice(&1u32.to_be_bytes());
      table[0].set_extradata(Some(
        FfmpegBytes::try_copy_from_slice(&extradata).expect("a copy"),
      ));
    }
  };

  // Controls.
  let (opened, _) = open("o19.ogv", &|_| {});
  opened.expect("the table as read opens");
  let (opened, _) = open("o19-most.ogv", &rated(i32::MAX as u32));
  opened.expect("a clock of 2^31 - 1 ticks a second opens");

  let (refused, bytes) = open("o19-data.ogv", &|table| {
    let row = table.remove(0);
    table.insert(
      0,
      reparamed(row, |codec| TrackParams::Data(DataTrackParams::new(codec))),
    );
  });
  assert!(
    matches!(refused, Err(MuxOpenError::MediaTypeMismatch { track }) if track.get() == 0),
    "{refused:?}"
  );
  assert_eq!(bytes, 0, "nothing written");

  let (refused, bytes) = open("o19-unknown.ogv", &|table| {
    let row = table.remove(0);
    table.insert(
      0,
      reparamed(row, |codec| {
        TrackParams::Unknown(UnknownTrackParams::new(codec))
      }),
    );
  });
  assert!(
    matches!(refused, Err(MuxOpenError::UnknownTrackKind { track }) if track.get() == 0),
    "{refused:?}"
  );
  assert_eq!(bytes, 0, "nothing written");

  let (refused, bytes) = open("o19-rate.ogv", &rated(1 << 31));
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::ConfigurationInvalid { track, .. }) if track.get() == 0
    ),
    "{refused:?}"
  );
  assert_eq!(bytes, 0, "nothing written");
}

/// What a child of O20 did, the `fail_at`th allocation the muxer asked
/// for failed: the call that answered it by name — `open`, `write` or
/// `finish` — or `none`; and the allocations it counted. A packet
/// refused is written again, as it was handed back; a whole stream is
/// read back by FFmpeg's demuxer as the source's.
// The refusal hands the packet back: an error as large as the packet.
#[allow(clippy::result_large_err)]
fn oom_child(
  source: &Path,
  container: &str,
  target: &Path,
  fail_at: u64,
  sides: usize,
  twice: bool,
) -> (&'static str, [u64; 3]) {
  let (mut table, chapters, mut timed) = read_source(source);
  if twice {
    // The one track twice: a second row and each packet again, for it.
    let (mut again, _, packets) = read_source(source);
    table.push(again.remove(0));
    let again = packets.into_iter().map(|packet| match packet {
      DemuxedPacket::Video(p) => {
        DemuxedPacket::Video(VideoTrackPacket::new(TrackIndex::new(1), p.into_parts().1))
      }
      DemuxedPacket::Audio(p) => {
        DemuxedPacket::Audio(AudioTrackPacket::new(TrackIndex::new(1), p.into_parts().1))
      }
      other => panic!("a packet the source should not hold: {other:?}"),
    });
    timed = timed
      .into_iter()
      .zip(again)
      .flat_map(|(first, second)| [first, second])
      .collect();
  }
  let timed: Vec<_> = timed
    .into_iter()
    .enumerate()
    .map(|(nth, packet)| match SIDE_KINDS.get(nth) {
      Some(&kind) if nth < sides => side_data_added(packet, kind),
      _ => packet,
    })
    .collect();
  FAIL_AT.set(fail_at);
  SEEN.set(0);
  let file = File::create(target).expect("create");
  let opened = armed(|| {
    FfmpegOwnedMuxer::open(
      file,
      ContainerName::new(container),
      table,
      &chapters,
      PacketLimits::default(),
    )
  });
  let mut muxer = match opened {
    Ok((muxer, _)) => muxer,
    Err(error) => {
      assert!(
        matches!(
          error,
          MuxOpenError::Ogg {
            rule: OggOpenRule::OutOfMemory { .. },
            ..
          }
        ),
        "open: {error:?}"
      );
      let seen = SEEN.get();
      return ("open", [seen; 3]);
    }
  };
  let opened = SEEN.get();
  let mut phase = "none";
  for packet in timed {
    let mut packet = packet;
    loop {
      let written = armed(|| match packet {
        DemuxedPacket::Video(p) => muxer
          .write_video(p)
          .map_err(|error| error.map_packet(DemuxedPacket::Video)),
        DemuxedPacket::Audio(p) => muxer
          .write_audio(p)
          .map_err(|error| error.map_packet(DemuxedPacket::Audio)),
        other => panic!("a packet the source should not hold: {other:?}"),
      });
      match written {
        Ok(()) => break,
        Err(MuxError::Backend {
          refusal: FfmpegMuxRefusal::OutOfMemory { .. },
          packet: back,
        }) => {
          phase = "write";
          packet = back;
        }
        Err(other) => panic!("write: {:?}", other.map_packet(drop)),
      }
    }
  }
  let wrote = SEEN.get();
  if let Err(fault) = armed(|| muxer.finish_into_sink()) {
    assert!(
      matches!(fault.refusal(), Some(FfmpegMuxRefusal::OutOfMemory { .. })),
      "finish: {fault:?}"
    );
    return ("finish", [opened, wrote, SEEN.get()]);
  }
  let (before, after) = (ffmpeg_reads(source), ffmpeg_reads(target));
  let mut expected = in_millis(&before);
  if twice {
    expected.push(expected[0].clone());
  }
  assert_eq!(in_millis(&after), expected, "the packets");
  assert_eq!(after.pictures, before.pictures, "the pictures");
  assert_eq!(after.chapters.len(), before.chapters.len(), "the chapters");
  (phase, [opened, wrote, SEEN.get()])
}

/// Kinds of packet side data no Ogg stream holds, each reported once a
/// track and kind: past the report's room a packet's lines ask for more.
/// New extradata, a parameter change and skip-samples left out — each a
/// rule of its own.
const SIDE_KINDS: [i32; 24] = [
  3, 4, 5, 6, 7, 8, 9, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
];

/// `packet` with one more entry of side data, of `kind`.
fn side_data_added(
  packet: DemuxedPacket<Ffmpeg, FfmpegBytes>,
  kind: i32,
) -> DemuxedPacket<Ffmpeg, FfmpegBytes> {
  let entry = mediaio_ffmpeg::extras::SideDataEntry::new(
    kind,
    FfmpegBytes::try_copy_from_slice(&[0; 8]).expect("a copy"),
  );
  match packet {
    DemuxedPacket::Audio(p) => {
      let (track, p) = p.into_parts();
      let (pts, dts, duration, flags) = (p.pts(), p.dts(), p.duration(), p.flags());
      let (data, mut extra) = p.into_parts();
      let mut sides = extra.side_data().to_vec();
      sides.push(entry);
      extra.set_side_data(sides);
      DemuxedPacket::Audio(AudioTrackPacket::new(
        track,
        DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
          .with_pts(pts)
          .with_dts(dts)
          .with_duration(duration)
          .with_flags(flags),
      ))
    }
    DemuxedPacket::Video(p) => {
      let (track, p) = p.into_parts();
      let (pts, dts, duration, flags) = (p.pts(), p.dts(), p.duration(), p.flags());
      let (data, mut extra) = p.into_parts();
      let mut sides = extra.side_data().to_vec();
      sides.push(entry);
      extra.set_side_data(sides);
      DemuxedPacket::Video(VideoTrackPacket::new(
        track,
        DemuxVideoPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
          .with_pts(pts)
          .with_dts(dts)
          .with_duration(duration)
          .with_flags(flags),
      ))
    }
    other => panic!("a packet the source should not hold: {other:?}"),
  }
}

/// Every allocation the muxer asks for of `source` remuxed into
/// `container`, failed in turn, each in a child process of this test's
/// binary: each call that answers named, and the first allocation no
/// run reached.
fn oom_sweep(
  test: &str,
  source: &Path,
  container: &str,
  target: &Path,
  sides: usize,
  twice: bool,
) -> (Vec<(u64, String)>, [u64; 3]) {
  let child = |fail_at: u64| {
    let mut child = Command::new(std::env::current_exe().expect("this binary"));
    child
      .args([test, "--exact", "--nocapture", "--test-threads=1"])
      .env("GOAT_OOM_AT", fail_at.to_string())
      .env("GOAT_OOM_SOURCE", source)
      .env("GOAT_OOM_CONTAINER", container)
      .env("GOAT_OOM_TARGET", target)
      .env("GOAT_OOM_SIDES", sides.to_string())
      .env("GOAT_OOM_TWICE", if twice { "1" } else { "0" });
    child
  };
  let mut answered = Vec::new();
  for fail_at in 1.. {
    let out = child(fail_at).output().expect("the child runs");
    let stdout = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
      // Again, where the allocation failed traced.
      let traced = child(fail_at)
        .env("GOAT_OOM_TRACE", "1")
        .output()
        .expect("the child runs");
      panic!(
        "allocation {fail_at}: {}\n{stdout}\n{}",
        out.status,
        String::from_utf8_lossy(&traced.stderr)
      );
    }
    let line = stdout
      .lines()
      .find_map(|line| line.split_once("GOAT_OOM ").map(|(_, answer)| answer))
      .expect("the child's answer");
    let mut fields = line.split(' ');
    let phase = fields.next().expect("the phase");
    let counts: Vec<u64> = fields.map(|n| n.parse().expect("a count")).collect();
    let counts: [u64; 3] = counts.try_into().expect("three counts");
    if counts[2] < fail_at {
      assert_eq!(phase, "none", "allocation {fail_at}: none failed");
      return (answered, counts);
    }
    assert_ne!(
      phase, "none",
      "allocation {fail_at} failed and no call answered it"
    );
    answered.push((fail_at, phase.to_owned()));
  }
  unreachable!("the sweep ends where no allocation failed")
}

/// The child's half of an allocation law: its run, answered on stdout.
fn oom_child_of_env() -> bool {
  let Some(fail_at) = std::env::var_os("GOAT_OOM_AT") else {
    return false;
  };
  let var = |name| std::env::var_os(name).expect(name);
  let (phase, [opened, wrote, finished]) = oom_child(
    Path::new(&var("GOAT_OOM_SOURCE")),
    var("GOAT_OOM_CONTAINER").to_str().expect("a name"),
    Path::new(&var("GOAT_OOM_TARGET")),
    fail_at
      .to_str()
      .and_then(|n| n.parse().ok())
      .expect("a count"),
    var("GOAT_OOM_SIDES")
      .to_str()
      .and_then(|n| n.parse().ok())
      .expect("a count"),
    var("GOAT_OOM_TWICE") == "1",
  );
  println!("GOAT_OOM {phase} {opened} {wrote} {finished}");
  true
}

/// **O20 — an allocation that fails is answered by name, never an
/// abort.** Each allocation the muxer asks for, failed in turn — the
/// system allocator answering null — each run in a child process of this
/// test's binary: the Theora fixture into `ogv`; Vorbis with chapters and
/// a PNG cover into `ogg`; and that Vorbis, its first 24 packets each
/// with a kind of side data no Ogg stream holds, so that the report's
/// lines outgrow the room the open reserved. No run aborts or panics:
/// the open answers each failure of its own by name
/// ([`OggOpenRule::OutOfMemory`]), as a write does
/// ([`FfmpegMuxRefusal::OutOfMemory`]) — the packet handed back and
/// written again, and the stream read back whole by FFmpeg's demuxer, so
/// the refusal wrote nothing. Of a table of no report to grow, a write
/// and the finish allocate nothing, so none fails.
///
/// Controls: the run of no failure — the allocation past the last — is
/// answered by no call and reads back whole; the side data's run's
/// writes allocate, and at least one of their failures is a write's.
#[test]
fn o20_a_failed_allocation_is_answered_by_name() {
  if oom_child_of_env() {
    return;
  }
  let test = "o20_a_failed_allocation_is_answered_by_name";
  let dir = tempfile::tempdir().expect("a directory");
  let (theora, counts) = oom_sweep(
    test,
    &theora_fixture(),
    "ogv",
    &dir.path().join("o20.ogv"),
    0,
    false,
  );
  eprintln!("theora: {counts:?} {theora:?}");
  assert!(counts[0] > 0, "the open allocates");
  assert_eq!(counts[1], counts[0], "the writes allocate nothing");
  assert_eq!(counts[2], counts[1], "the finish allocates nothing");
  assert!(theora.iter().all(|(_, phase)| phase == "open"));
  assert_eq!(theora.len() as u64, counts[0], "each answered");

  let Some(corpus) = Corpus::new() else { return };
  let cover = green_png(&corpus);
  let chapters = at(&corpus, "o20-chapters.txt");
  std::fs::write(
    &chapters,
    ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=One\n\
     [CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1210\ntitle=Two\n",
  )
  .expect("the chapters");
  let source = at(&corpus, "o20.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.21",
    "-i",
    text(&chapters),
    "-map",
    "0",
    "-map_chapters",
    "1",
    "-attach",
    text(&cover),
    "-metadata:s:t",
    "mimetype=image/png",
    "-c:a",
    "vorbis",
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&source),
  ]);
  let (vorbis, counts) = oom_sweep(test, &source, "ogg", &at(&corpus, "o20.ogg"), 0, false);
  eprintln!("vorbis: {counts:?} {vorbis:?}");
  assert_eq!(counts[1], counts[0], "the writes allocate nothing");
  assert_eq!(counts[2], counts[1], "the finish allocates nothing");
  assert!(vorbis.iter().all(|(_, phase)| phase == "open"));
  assert_eq!(vorbis.len() as u64, counts[0], "each answered");

  let (sides, counts) = oom_sweep(
    test,
    &source,
    "ogg",
    &at(&corpus, "o20-sides.ogg"),
    SIDE_KINDS.len(),
    false,
  );
  eprintln!("sides: {counts:?} {sides:?}");
  assert!(counts[1] > counts[0], "the control: the writes allocate");
  assert!(
    sides.iter().any(|(_, phase)| phase == "write"),
    "a write answers a failure"
  );
  assert_eq!(sides.len() as u64, counts[2], "each answered");

  // The finish's own: the fixture's track twice, so that the end asks
  // for room for four lines, and the packets' side data as many kinds as
  // leave it less — the first count of them whose finish allocates.
  let (finish, counts) = (1..=SIDE_KINDS.len())
    .find_map(|kinds| {
      let target = dir.path().join(format!("o20-twice-{kinds}.ogv"));
      let (answered, counts) = oom_sweep(test, &theora_fixture(), "ogv", &target, kinds, true);
      (counts[2] > counts[1]).then_some((answered, counts))
    })
    .expect("a count of side data whose finish allocates");
  eprintln!("finish: {counts:?} {finish:?}");
  assert!(
    finish.iter().any(|(_, phase)| phase == "finish"),
    "the finish answers a failure"
  );
  assert_eq!(finish.len() as u64, counts[2], "each answered");
}

/// `source`'s audio from its `from`th timed packet on, written into
/// `container` at `target`, the packet `nudge` names moved by its
/// milliseconds: the report, or the packet refused, its place, and the
/// refusal.
fn written_from(
  source: &Path,
  container: &str,
  target: &Path,
  from: usize,
  nudge: Option<(usize, i64)>,
) -> Result<
  MuxReport,
  (
    usize,
    MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>,
  ),
> {
  written_from_nudged(source, container, target, from, nudge.as_slice())
}

/// [`written_from`], each packet `nudges` names moved by its
/// milliseconds.
fn written_from_nudged(
  source: &Path,
  container: &str,
  target: &Path,
  from: usize,
  nudges: &[(usize, i64)],
) -> Result<
  MuxReport,
  (
    usize,
    MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>,
  ),
> {
  let (table, _, timed) = read_source(source);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(container),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("the table is one the container holds");
  for (nth, packet) in timed.into_iter().enumerate().skip(from) {
    let DemuxedPacket::Audio(p) = packet else {
      panic!("an audio source");
    };
    let p = match nudges.iter().find(|&&(at, _)| at == nth) {
      Some(&(_, by)) => nudged(p, by),
      None => p,
    };
    muxer
      .write_audio(p)
      .map_err(|error| (nth, error.map_packet(drop)))?;
  }
  let (_, report) = muxer
    .finish_into_sink()
    .map_err(|fault| (usize::MAX, MuxError::Fault(fault)))?;
  Ok(report)
}

/// An instant at the nearest millisecond, half away from zero: as
/// FFmpeg's `av_rescale_q` counts a time into Matroska's.
fn ms_away(Instant(n, d): Instant) -> i64 {
  let v = n * 1000;
  let (q, r) = (v.div_euclid(d), v.rem_euclid(d));
  let up = 2 * r > d || (2 * r == d && v >= 0);
  i64::try_from(q + i128::from(up)).expect("a time")
}

/// Each packet's time of the first stream FFmpeg reads of `path`, at the
/// nearest millisecond, half away from zero.
fn first_stream_ms(path: &Path) -> Vec<i64> {
  ffmpeg_reads(path).streams[0]
    .packets
    .iter()
    .map(|read| ms_away(read.pts.expect("a time")))
    .collect()
}

/// Each packet's start and duration of the first stream FFmpeg reads of
/// `path`, at the nearest millisecond, half away from zero.
fn offered_ms(path: &Path) -> Vec<(i64, Option<i64>)> {
  ffmpeg_reads(path).streams[0]
    .packets
    .iter()
    .map(|read| {
      (
        ms_away(read.pts.expect("a time")),
        read.duration.map(ms_away),
      )
    })
    .collect()
}

/// A time of `ms` milliseconds at its nearest sample of `rate`, half
/// away from zero.
fn ms_samples(ms: i64, rate: i64) -> i64 {
  (2 * ms * rate + 1000 * ms.signum()) / 2000
}

/// The furthest move `copy`'s report owes ([`Uncarried::TimesMoved`]), in
/// samples of `rate`: of each packet `offered` — its start and duration
/// in milliseconds — and the samples FFmpeg reads the first stream of the
/// copy back at, a start or a duration a millisecond from its samples'
/// own moved by its nearest sample less them; the first of two as far,
/// a packet's start before its duration.
fn furthest_move(offered: &[(i64, Option<i64>)], copy: &Path, rate: i64) -> Option<i64> {
  owed_moves(offered, copy, rate)
    .into_iter()
    .fold(None, |furthest, moved| {
      if furthest.is_none_or(|furthest: i64| moved.abs() > furthest.abs()) {
        Some(moved)
      } else {
        furthest
      }
    })
}

/// Every move [`furthest_move`] weighs, in the order the packets come, a
/// packet's start before its duration.
fn owed_moves(offered: &[(i64, Option<i64>)], copy: &Path, rate: i64) -> Vec<i64> {
  let read = ffmpeg_reads(copy);
  assert_eq!(read.streams[0].packets.len(), offered.len(), "every packet");
  let samples = |Instant(n, d): Instant| {
    assert_eq!((n * i128::from(rate)) % d, 0, "on a sample");
    i64::try_from(n * i128::from(rate) / d).expect("samples")
  };
  let mut owed = Vec::new();
  for (&(start, duration), read) in offered.iter().zip(&read.streams[0].packets) {
    let mut moves = vec![(start, samples(read.pts.expect("a time")))];
    if let (Some(duration), Some(read)) = (duration, read.duration) {
      moves.push((duration, samples(read)));
    }
    for (ms, at) in moves {
      let off = ms - ms_away(Instant(i128::from(at), i128::from(rate)));
      if off.abs() == 1 {
        owed.push(ms_samples(ms, rate) - at);
      }
    }
  }
  owed
}

/// The moves of times reported ([`Uncarried::TimesMoved`]).
fn moves(report: &MuxReport) -> Vec<(usize, Timestamp)> {
  report
    .uncarried()
    .iter()
    .filter_map(|line| match line {
      Uncarried::TimesMoved { track, largest } => Some((track.get(), *largest)),
      _ => None,
    })
    .collect()
}

/// **O21 — an audio stream's count of samples is anchored where every
/// packet's time agrees with it.** Ogg counts an Opus, Vorbis or FLAC
/// stream's samples from where its first packet starts — the anchor —
/// and each packet where the one before ended. A millisecond clock
/// cannot state that start: FFmpeg's Opus in Matroska, whose pre-skip of
/// 120 samples (2.5 ms) it hands over at -3 ms; libopus's of 312 at
/// -7 ms (a committed fixture: CI's FFmpeg has no libopus); and a cut
/// 44.1 kHz Vorbis stream, whose first packet's millisecond is any of
/// some 44 samples. Each is written whole, nothing reported of its
/// times: the Opus streams from their pre-skips, read back by FFmpeg at
/// exactly -120 and -312 samples, and the cuts — the reviewer's, from
/// the 1st to the 13th packet — at the one anchor every packet agrees
/// with, each packet read back in the source's millisecond.
///
/// FFmpeg's own cut, `-ss` and stream copy, rounds the times it shifts
/// to either side of a count of samples (`av_rescale_delta`): written at
/// the count, each packet read back within a millisecond of its time,
/// and a move reported, by name, once ([`Uncarried::TimesMoved`]),
/// where one is read back otherwise.
///
/// Controls: one packet of a cut 3 ms late, and 3 ms early — a gap and
/// an overlap Ogg audio does not carry — refused by name at that packet;
/// one a millisecond late, within a tick of the count, written at it and
/// the move reported; the premise that a cut's anchor is not its first
/// packet's nearest sample.
#[test]
fn o21_the_count_is_anchored_where_every_time_agrees() {
  let Some(corpus) = Corpus::new() else { return };
  let quiet = |report: &MuxReport, name: &str| {
    assert!(
      !report.uncarried().iter().any(|line| matches!(
        line,
        Uncarried::TimesMoved { .. } | Uncarried::Rewritten { .. }
      )),
      "{name}: {report:?}"
    );
  };

  // Opus from Matroska: FFmpeg's encoder, and libopus.
  let libopus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus/libopus-312.mkv");
  for (source, pre_skip, first_ms) in [(opus_mkv(&corpus), 120, -3), (libopus, 312, -7)] {
    let name = format!("o21-{pre_skip}.opus");
    let copy = at(&corpus, &name);
    let report = written_from(&source, "opus", &copy, 0, None)
      .unwrap_or_else(|(nth, error)| panic!("{name}: packet {nth}: {error:?}"));
    quiet(&report, &name);
    let source_ms = first_stream_ms(&source);
    assert_eq!(source_ms[0], first_ms, "{name}: the premise");
    assert_eq!(
      first_stream_ms(&copy),
      source_ms,
      "{name}: each millisecond"
    );
    let read = ffmpeg_reads(&copy);
    assert_eq!(
      read.streams[0].packets[0].pts,
      Some(Instant(-pre_skip, 48_000)),
      "{name}: the first packet at minus the pre-skip"
    );
  }

  // Vorbis at 44.1 kHz, cut: written from its `k`th packet on.
  let long = at(&corpus, "o21-long.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=20",
    "-c:a",
    "vorbis",
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&long),
  ]);
  let source_ms = first_stream_ms(&long);
  for k in [0usize, 1, 2, 3, 5, 7, 11, 13] {
    let name = format!("o21-cut{k}.oga");
    let copy = at(&corpus, &name);
    let report = written_from(&long, "oga", &copy, k, None)
      .unwrap_or_else(|(nth, error)| panic!("{name}: packet {nth}: {error:?}"));
    quiet(&report, &name);
    assert_eq!(
      first_stream_ms(&copy),
      source_ms[k..],
      "{name}: each packet in the source's millisecond"
    );
    if k == 2 {
      // The premise: the anchor is not the first packet's nearest sample.
      let read = ffmpeg_reads(&copy);
      let Instant(n, d) = read.streams[0].packets[0].pts.expect("a time");
      let nearest = (2 * source_ms[k] * 44_100 + 1000).div_euclid(2000);
      assert_ne!(
        i64::try_from(n * 44_100 / d).expect("samples"),
        nearest,
        "{name}: the premise"
      );
    }
  }

  // FFmpeg's own cut: each packet within a millisecond, a move reported
  // where one is read back otherwise.
  for ss in ["1.003", "2.5117", "7.77"] {
    let cut = at(&corpus, &format!("o21-ss{ss}.mkv"));
    ffmpeg(&["-ss", ss, "-i", text(&long), "-c", "copy", text(&cut)]);
    let name = format!("o21-ss{ss}.oga");
    let copy = at(&corpus, &name);
    let report = written_from(&cut, "oga", &copy, 0, None)
      .unwrap_or_else(|(nth, error)| panic!("{name}: packet {nth}: {error:?}"));
    let (from, to) = (first_stream_ms(&cut), first_stream_ms(&copy));
    assert_eq!(from.len(), to.len(), "{name}: every packet");
    let furthest = from
      .iter()
      .zip(&to)
      .map(|(from, to)| (from - to).abs())
      .max()
      .expect("packets");
    assert!(furthest <= 1, "{name}: within a millisecond");
    // Whether one anchor fits every packet: the copy's counts of
    // samples, all moved by one shift, each at the source's millisecond.
    let samples: Vec<i128> = ffmpeg_reads(&copy).streams[0]
      .packets
      .iter()
      .map(|read| {
        let Instant(n, d) = read.pts.expect("a time");
        assert_eq!((n * 44_100) % d, 0, "{name}: on a sample");
        n * 44_100 / d
      })
      .collect();
    let fits = (-44..=44).any(|shift: i128| {
      samples
        .iter()
        .zip(&from)
        .all(|(at, ms)| ms_away(Instant(at + shift, 44_100)) == *ms)
    });
    assert_eq!(
      fits,
      moves(&report).is_empty(),
      "{name}: a move is reported where no one anchor fits"
    );
    // The last packet: Matroska states its block's whole duration, and
    // the samples it discards beside it — the copy ends where the discard
    // leaves it.
    let (_, _, timed) = read_source(&cut);
    let Some(DemuxedPacket::Audio(last)) = timed.last() else {
      panic!("{name}: audio");
    };
    let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
    let discard = last
      .packet()
      .extra()
      .side_data()
      .iter()
      .find(|entry| entry.kind() == skip)
      .map(|entry| u32::from_le_bytes(entry.data()[4..8].try_into().expect("four bytes")))
      .expect("the premise: the last packet discards");
    assert!(discard > 0, "{name}: the premise");
    let stated = last.packet().duration().expect("a duration");
    let Instant(n, d) = ffmpeg_reads(&copy).streams[0]
      .packets
      .last()
      .and_then(|read| read.duration)
      .expect("a duration");
    let kept = n * 44_100 / d;
    assert_eq!(
      ms_away(Instant(kept + i128::from(discard), 44_100)),
      stated.pts(),
      "{name}: the block's samples, less the discard"
    );
    assert_ne!(
      ms_away(Instant(kept, 44_100)),
      stated.pts(),
      "{name}: trimmed"
    );
    match moves(&report)[..] {
      [] => assert_eq!(furthest, 0, "{name}: a move read back is reported"),
      [(0, largest)] => {
        assert_eq!(furthest, 1, "{name}: {report:?}");
        assert_eq!(
          Some(largest),
          furthest_move(&offered_ms(&cut), &copy, 44_100)
            .map(|moved| Timestamp::new(moved, samples_of(44_100))),
          "{name}: the furthest move, in samples"
        );
      }
      _ => panic!("{name}: {report:?}"),
    }
  }

  // Controls: a cut's packet moved 3 or 2 ms late or early — more than a
  // tick — and a millisecond.
  for (by, rule) in [(3, "Gap"), (-3, "Overlap"), (2, "Gap"), (-2, "Overlap")] {
    let target = at(&corpus, &format!("o21-cut5{by:+}.oga"));
    let (nth, refused) = written_from(&long, "oga", &target, 5, Some((40, by)))
      .expect_err("a gap or an overlap is refused");
    assert_eq!(nth, 40, "refused at the packet");
    let text = format!("{refused:?}");
    assert!(text.contains(&format!("Packet({rule} {{")), "{by}: {text}");
  }
  let target = at(&corpus, "o21-cut5+1.oga");
  let report =
    written_from(&long, "oga", &target, 5, Some((40, 1))).expect("a millisecond is a move");
  let mut offered = offered_ms(&long)[5..].to_vec();
  offered[40 - 5].0 += 1;
  let near = furthest_move(&offered, &target, 44_100).expect("a move");
  assert_eq!(
    moves(&report),
    [(0, Timestamp::new(near, samples_of(44_100)))],
    "{report:?}"
  );
  let mut expected = source_ms[5..].to_vec();
  assert_eq!(first_stream_ms(&target), expected, "written at the count");
  expected[40 - 5] += 1;
  assert_ne!(first_stream_ms(&target), expected, "the judge");

  // The furthest of two moves kept, whichever comes first: packet 40 a
  // millisecond late, and a later one a millisecond off — further from
  // its count, and nearer. Each move is its offered time's nearest
  // sample less the count, which the cut written whole reads back.
  let counts: Vec<i64> = ffmpeg_reads(&at(&corpus, "o21-cut5.oga")).streams[0]
    .packets
    .iter()
    .map(|read| {
      let Instant(n, d) = read.pts.expect("a time");
      i64::try_from(n * 44_100 / d).expect("samples")
    })
    .collect();
  let move_of = |nth: usize, by: i64| ms_samples(source_ms[nth] + by, 44_100) - counts[nth - 5];
  assert_eq!(move_of(40, 1), near, "the premise: the count read back");
  let later = |further: bool| {
    (41..counts.len() + 4)
      .flat_map(|nth| [(nth, 1), (nth, -1)])
      .find(|&(nth, by)| {
        (move_of(nth, by).abs() > near.abs()) == further && move_of(nth, by).abs() != near.abs()
      })
      .expect("a packet")
  };
  for (further, (nth, by)) in [(true, later(true)), (false, later(false))] {
    let name = format!("o21-two-{nth}{by:+}.oga");
    let target = at(&corpus, &name);
    let report = written_from_nudged(&long, "oga", &target, 5, &[(40, 1), (nth, by)])
      .unwrap_or_else(|(at, error)| panic!("{name}: packet {at}: {error:?}"));
    let furthest = if further { move_of(nth, by) } else { near };
    assert_eq!(
      moves(&report),
      [(0, Timestamp::new(furthest, samples_of(44_100)))],
      "{name}: the furthest kept"
    );
  }
}

/// `source`'s audio written into `container` at `target`, each packet as
/// `change` makes it of its place: the report, or the packet refused, its
/// place, and the refusal.
fn written_changed(
  source: &Path,
  container: &str,
  target: &Path,
  change: impl Fn(usize, AudioTrackPacket<Ffmpeg, FfmpegBytes>) -> AudioTrackPacket<Ffmpeg, FfmpegBytes>,
) -> Result<
  MuxReport,
  (
    usize,
    MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>,
  ),
> {
  written_changed_with(source, container, target, &[], change)
}

/// [`written_changed`], the file given `chapters`.
fn written_changed_with(
  source: &Path,
  container: &str,
  target: &Path,
  chapters: &[Chapter<Ffmpeg>],
  change: impl Fn(usize, AudioTrackPacket<Ffmpeg, FfmpegBytes>) -> AudioTrackPacket<Ffmpeg, FfmpegBytes>,
) -> Result<
  MuxReport,
  (
    usize,
    MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>,
  ),
> {
  written_changed_upto(source, container, target, chapters, usize::MAX, change)
}

/// [`written_changed_with`], of the first `upto` packets.
fn written_changed_upto(
  source: &Path,
  container: &str,
  target: &Path,
  chapters: &[Chapter<Ffmpeg>],
  upto: usize,
  change: impl Fn(usize, AudioTrackPacket<Ffmpeg, FfmpegBytes>) -> AudioTrackPacket<Ffmpeg, FfmpegBytes>,
) -> Result<
  MuxReport,
  (
    usize,
    MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>,
  ),
> {
  let (table, _, timed) = read_source(source);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(container),
    table,
    chapters,
    PacketLimits::default(),
  )
  .expect("the table is one the container holds");
  for (nth, packet) in timed.into_iter().enumerate().take(upto) {
    let DemuxedPacket::Audio(p) = packet else {
      panic!("an audio source");
    };
    muxer
      .write_audio(change(nth, p))
      .map_err(|error| (nth, error.map_packet(drop)))?;
  }
  let (_, report) = muxer
    .finish_into_sink()
    .map_err(|fault| (usize::MAX, MuxError::Fault(fault)))?;
  Ok(report)
}

/// `p`, its duration `by` milliseconds longer, its skip-samples side
/// data `trim` — the samples it skips and discards — or none.
fn retrimmed(
  p: AudioTrackPacket<Ffmpeg, FfmpegBytes>,
  by: i64,
  trim: Option<(u32, u32)>,
) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let (track, p) = p.into_parts();
  let (pts, dts, flags) = (p.pts(), p.dts(), p.flags());
  let duration = p
    .duration()
    .map(|d| Timestamp::new(d.pts() + by, d.timebase()));
  let (data, mut extra) = p.into_parts();
  let mut sides: Vec<_> = extra
    .side_data()
    .iter()
    .filter(|entry| entry.kind() != skip)
    .cloned()
    .collect();
  if let Some((skipped, discard)) = trim {
    let mut bytes = [0u8; 10];
    bytes[0..4].copy_from_slice(&skipped.to_le_bytes());
    bytes[4..8].copy_from_slice(&discard.to_le_bytes());
    sides.push(mediaio_ffmpeg::extras::SideDataEntry::new(
      skip,
      FfmpegBytes::try_copy_from_slice(&bytes).expect("a copy"),
    ));
  }
  extra.set_side_data(sides);
  AudioTrackPacket::new(
    track,
    DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags),
  )
}

/// **O22 — a duration short of a packet's samples is an end trim only
/// where its side data discards as many: any other is refused at the
/// packet.** 44.1 kHz Vorbis from Matroska, its packets 1024 samples
/// long: the 12th 3 ms short (the reviewer's Q05), no side data saying
/// why — refused by name at that packet
/// ([`OggPacketRule::DurationDisagrees`], the 882 samples its duration
/// counts and the 1024 it holds), handed back, not at the next as the
/// track's end. The source's last packet, short by the discard its side
/// data states, is a trim: the stream written whole (O12).
///
/// A stream's first packet is the writer's to judge, whatever the track's
/// clock: one 300 samples short of its 1024 in Ogg (a sample clock),
/// and 3 ms short in Matroska, no side data saying why, each refused at
/// it by the rule its place breaks ([`OggPacketRule::Unrepresentable`]:
/// Ogg places a first Vorbis packet, which gives no sample, ending at
/// its time's end), not as a duration disagreeing; their second packets,
/// short alike, refused as disagreeing, on either clock.
///
/// Controls: the 12th short by the samples its side data discards — a
/// trim, written, which ends the stream, the next refused as after its
/// end ([`OggRule::TrackEnded`]); short by 3 ms, its side data
/// discarding 300 samples, not the 142 it lacks — refused at it, as
/// disagreeing; the last packet's side data stripped — its short
/// duration refused at it.
#[test]
fn o22_a_short_duration_is_a_trim_only_by_its_side_data() {
  let Some(corpus) = Corpus::new() else { return };
  let mkv = encoded_ms_mkv(&corpus, "vorbis", "o22.mkv");
  let rule_of =
    |refused: &MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>| match refused {
      MuxError::Backend {
        refusal:
          FfmpegMuxRefusal::Ogg {
            track: Some(track),
            rule: OggRule::Packet(rule),
          },
        ..
      } if track.get() == 0 => *rule,
      other => panic!("{other:?}"),
    };
  let samples = |nth: usize| {
    let (_, _, timed) = read_source(&mkv);
    match &timed[nth] {
      DemuxedPacket::Audio(p) => p.packet().duration().expect("a duration"),
      _ => panic!("audio"),
    }
  };
  assert_eq!(samples(12), ms(23), "the premise: 1024 samples, 23 ms");

  let (nth, refused) = written_changed(&mkv, "oga", &at(&corpus, "o22-short.oga"), |nth, p| {
    if nth == 12 { retrimmed(p, -3, None) } else { p }
  })
  .expect_err("refused");
  assert_eq!(nth, 12, "at the packet");
  assert_eq!(
    rule_of(&refused),
    OggPacketRule::DurationDisagrees {
      stated: 882,
      samples: 1024
    }
  );

  // Control: the side data discards the 142 samples the duration lacks.
  let (nth, refused) = written_changed(&mkv, "oga", &at(&corpus, "o22-trim.oga"), |nth, p| {
    if nth == 12 {
      retrimmed(p, -3, Some((0, 142)))
    } else {
      p
    }
  })
  .expect_err("the next refused");
  assert_eq!(nth, 13, "the trim written, the next refused");
  assert!(
    matches!(
      refused,
      MuxError::Backend {
        refusal: FfmpegMuxRefusal::Ogg {
          rule: OggRule::TrackEnded,
          ..
        },
        ..
      }
    ),
    "{refused:?}"
  );

  // Control: the side data discards otherwise than the duration lacks.
  let (nth, refused) = written_changed(&mkv, "oga", &at(&corpus, "o22-other.oga"), |nth, p| {
    if nth == 12 {
      retrimmed(p, -3, Some((0, 300)))
    } else {
      p
    }
  })
  .expect_err("refused");
  assert_eq!(nth, 12, "at the packet");
  assert_eq!(
    rule_of(&refused),
    OggPacketRule::DurationDisagrees {
      stated: 882,
      samples: 1024
    }
  );

  // The first packet, and the second, short, on either clock.
  for (clock, source, by) in [("ogg", vorbis_ogg(&corpus), -300), ("mkv", mkv.clone(), -3)] {
    for (short, first) in [(0usize, true), (1, false)] {
      let name = format!("o22-{clock}-{short}.oga");
      let (nth, refused) = written_changed(&source, "oga", &at(&corpus, &name), |nth, p| {
        if nth == short {
          retrimmed(p, by, None)
        } else {
          p
        }
      })
      .expect_err("refused");
      assert_eq!(nth, short, "{name}: at the packet");
      let rule = rule_of(&refused);
      assert_eq!(
        (
          first,
          matches!(rule, OggPacketRule::Unrepresentable { .. }),
          matches!(rule, OggPacketRule::DurationDisagrees { .. })
        ),
        (first, first, !first),
        "{name}: {rule:?}"
      );
    }
  }

  // Control: the last packet's side data stripped.
  let (_, _, timed) = read_source(&mkv);
  let last = timed.len() - 1;
  let (nth, refused) = written_changed(&mkv, "oga", &at(&corpus, "o22-last.oga"), |nth, p| {
    if nth == last {
      retrimmed(p, 0, None)
    } else {
      p
    }
  })
  .expect_err("refused");
  assert_eq!(nth, last, "at the last packet");
  assert!(
    matches!(rule_of(&refused), OggPacketRule::DurationDisagrees { .. }),
    "{refused:?}"
  );
  // And the source as it is: written whole.
  written_changed(&mkv, "oga", &at(&corpus, "o22-whole.oga"), |_, p| p).expect("whole");
}

/// The rule of an Ogg packet refusal of the first track.
fn packet_rule(
  refused: &MuxError<mediaencode_ffmpeg::MuxFault, FfmpegMuxRefusal, ()>,
) -> OggPacketRule {
  match refused {
    MuxError::Backend {
      refusal:
        FfmpegMuxRefusal::Ogg {
          track: Some(track),
          rule: OggRule::Packet(rule),
        },
      ..
    } if track.get() == 0 => *rule,
    other => panic!("{other:?}"),
  }
}

/// **O23 — a duration within a tick of its samples is written by them,
/// the move reported; one further is refused.** FFmpeg's stream copy
/// rounds a duration to the track's clock as it rounds a time
/// (`av_rescale_delta`): the reviewer's six `-ss` copies of a 20 s,
/// 44.1 kHz FLAC stream in Matroska each state their last frame — 336
/// samples, 7.62 ms — as 7 ms, a millisecond off the 8 its samples round
/// to. Each is written whole, every packet read back within a
/// millisecond of its time and every duration as its samples, and one
/// move reported ([`Uncarried::TimesMoved`]), the furthest of the
/// starts' and the durations', in samples. A Vorbis packet mid-stream
/// whose duration is a millisecond long or short: written, as its 1024
/// samples, the move reported.
///
/// Controls: the uncut FLAC stream, whose durations agree with their
/// samples — written whole, nothing moved; the Vorbis packet's duration
/// 2 ms short — more than a tick — refused at that packet by name
/// ([`OggPacketRule::DurationDisagrees`]), and 2 ms long, refused there
/// too.
#[test]
fn o23_a_duration_within_a_tick_is_written_by_its_samples() {
  let Some(corpus) = Corpus::new() else { return };
  let long = at(&corpus, "o23-long.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=20",
    "-c:a",
    "flac",
    "-ac",
    "2",
    text(&long),
  ]);
  // Control: the uncut stream, nothing moved.
  let copy = at(&corpus, "o23-long.oga");
  let report = written_from(&long, "oga", &copy, 0, None)
    .unwrap_or_else(|(nth, error)| panic!("uncut: packet {nth}: {error:?}"));
  assert_eq!(moves(&report), [], "uncut: {report:?}");
  assert_eq!(
    furthest_move(&offered_ms(&long), &copy, 44_100),
    None,
    "uncut"
  );

  for ss in ["1.003", "2.5117", "7.77", "0.5", "3.3333", "11.111"] {
    let cut = at(&corpus, &format!("o23-ss{ss}.mkv"));
    ffmpeg(&["-ss", ss, "-i", text(&long), "-c", "copy", text(&cut)]);
    let name = format!("o23-ss{ss}.oga");
    let copy = at(&corpus, &name);
    let offered = offered_ms(&cut);
    let (_, last_ms) = *offered.last().expect("packets");
    let report = written_from(&cut, "oga", &copy, 0, None)
      .unwrap_or_else(|(nth, error)| panic!("{name}: packet {nth}: {error:?}"));
    let read = ffmpeg_reads(&copy);
    let packets = &read.streams[0].packets;
    assert_eq!(packets.len(), offered.len(), "{name}: every packet");
    // The premise: the last frame's 336 samples, stated a millisecond off.
    let Instant(n, d) = packets
      .last()
      .and_then(|read| read.duration)
      .expect("a duration");
    assert_eq!(n * 44_100 / d, 336, "{name}: the last frame's samples");
    assert_eq!(last_ms, Some(7), "{name}: the premise, stated as 7 ms");
    assert_eq!(ms_away(Instant(336, 44_100)), 8, "{name}: the premise");
    for (&(start, _), read) in offered.iter().zip(packets) {
      assert!(
        (ms_away(read.pts.expect("a time")) - start).abs() <= 1,
        "{name}: within a millisecond"
      );
    }
    let furthest = furthest_move(&offered, &copy, 44_100).expect("a move");
    assert_eq!(
      moves(&report),
      [(0, Timestamp::new(furthest, samples_of(44_100)))],
      "{name}: one move, the furthest"
    );
  }

  // A Vorbis packet mid-stream, its duration a millisecond off.
  let mkv = encoded_ms_mkv(&corpus, "vorbis", "o23-vorbis.mkv");
  let offered = offered_ms(&mkv);
  assert_eq!(offered[12].1, Some(23), "the premise: 1024 samples, 23 ms");
  for by in [1, -1] {
    let name = format!("o23-vorbis{by:+}.oga");
    let copy = at(&corpus, &name);
    let report = written_changed(&mkv, "oga", &copy, |nth, p| {
      if nth == 12 { retrimmed(p, by, None) } else { p }
    })
    .unwrap_or_else(|(nth, error)| panic!("{name}: packet {nth}: {error:?}"));
    let Instant(n, d) = ffmpeg_reads(&copy).streams[0].packets[12]
      .duration
      .expect("a duration");
    assert_eq!(n * 44_100 / d, 1024, "{name}: written as its samples");
    assert_eq!(
      moves(&report),
      [(
        0,
        Timestamp::new(ms_samples(23 + by, 44_100) - 1024, samples_of(44_100))
      )],
      "{name}: {report:?}"
    );
  }
  // Controls: 2 ms short, 2 ms long.
  for by in [-2, 2] {
    let name = format!("o23-vorbis{by:+}.oga");
    let (nth, refused) = written_changed(&mkv, "oga", &at(&corpus, &name), |nth, p| {
      if nth == 12 { retrimmed(p, by, None) } else { p }
    })
    .expect_err("more than a tick off");
    assert_eq!(nth, 12, "{name}: at the packet");
    assert!(
      matches!(
        packet_rule(&refused),
        OggPacketRule::DurationDisagrees { samples: 1024, .. }
      ),
      "{name}: {refused:?}"
    );
  }
}

/// **O24 — a FLAC stream that cannot start where its time says is
/// refused by its start, not its duration.** FFmpeg reads an Ogg FLAC
/// stream from zero, so oggoat starts one there alone: the FLAC stream of
/// Matroska cut at its 3rd packet, 70 ms in — its 23 ms durations
/// agreeing with its 1024 samples — is refused at that packet as
/// starting elsewhere ([`OggPacketRule::FlacStartsElsewhere`]), the
/// cause, not as a duration no packet stated (the reviewer's R09).
///
/// Control: the stream uncut, written whole.
#[test]
fn o24_a_flac_cut_is_refused_by_its_start() {
  let Some(corpus) = Corpus::new() else { return };
  let mkv = encoded_ms_mkv(&corpus, "flac", "o24.mkv");
  let offered = offered_ms(&mkv);
  assert_eq!(offered[3], (70, Some(23)), "the premise");
  let (nth, refused) =
    written_from(&mkv, "oga", &at(&corpus, "o24-cut3.oga"), 3, None).expect_err("refused");
  assert_eq!(nth, 3, "at the packet");
  assert!(
    matches!(
      packet_rule(&refused),
      OggPacketRule::FlacStartsElsewhere { .. }
    ),
    "{refused:?}"
  );
  written_from(&mkv, "oga", &at(&corpus, "o24-whole.oga"), 0, None)
    .unwrap_or_else(|(nth, error)| panic!("whole: packet {nth}: {error:?}"));
}

/// `p` restamped: its time and decode time at `at`, where given; its
/// duration as given, where given; its skip-samples side data `trim` —
/// the samples it skips and discards, or none — where given; the rest
/// as it was.
fn restamped(
  p: AudioTrackPacket<Ffmpeg, FfmpegBytes>,
  at: Option<Timestamp>,
  duration: Option<Option<Timestamp>>,
  trim: Option<Option<(u32, u32)>>,
) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let (track, p) = p.into_parts();
  let (pts, dts, flags) = (at.or(p.pts()), at.or(p.dts()), p.flags());
  let duration = duration.unwrap_or(p.duration());
  let (data, mut extra) = p.into_parts();
  if let Some(trim) = trim {
    let mut sides: Vec<_> = extra
      .side_data()
      .iter()
      .filter(|entry| entry.kind() != skip)
      .cloned()
      .collect();
    if let Some((skipped, discard)) = trim {
      let mut bytes = [0u8; 10];
      bytes[0..4].copy_from_slice(&skipped.to_le_bytes());
      bytes[4..8].copy_from_slice(&discard.to_le_bytes());
      sides.push(mediaio_ffmpeg::extras::SideDataEntry::new(
        skip,
        FfmpegBytes::try_copy_from_slice(&bytes).expect("a copy"),
      ));
    }
    extra.set_side_data(sides);
  }
  AudioTrackPacket::new(
    track,
    DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags),
  )
}

/// A sink whose bytes the test reads as they are written.
#[derive(Debug, Clone, Default)]
struct Watched(std::sync::Arc<std::sync::Mutex<Cursor<Vec<u8>>>>);

impl Watched {
  fn len(&self) -> usize {
    self.0.lock().expect("the lock").get_ref().len()
  }
}

impl Write for Watched {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self.0.lock().expect("the lock").write(bytes)
  }
  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl Seek for Watched {
  fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
    self.0.lock().expect("the lock").seek(to)
  }
}

/// `source`'s audio, each packet as `change` makes it of its place,
/// written into `container` through a watched sink: the sink's length
/// before the first packet and after each, and the report — or the
/// packet refused, its place, and the refusal. The copy's bytes are
/// written to `target`.
fn written_watched(
  source: &Path,
  container: &str,
  target: &Path,
  change: impl Fn(usize, AudioTrackPacket<Ffmpeg, FfmpegBytes>) -> AudioTrackPacket<Ffmpeg, FfmpegBytes>,
) -> Result<(Vec<usize>, MuxReport), (usize, String)> {
  let (table, _, timed) = read_source(source);
  let sink = Watched::default();
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    sink.clone(),
    ContainerName::new(container),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("the table is one the container holds");
  let mut lengths = vec![sink.len()];
  for (nth, packet) in timed.into_iter().enumerate() {
    let DemuxedPacket::Audio(p) = packet else {
      panic!("an audio source");
    };
    muxer
      .write_audio(change(nth, p))
      .map_err(|error| (nth, format!("{:?}", error.map_packet(drop))))?;
    lengths.push(sink.len());
  }
  let (_, report) = muxer
    .finish_into_sink()
    .map_err(|fault| (usize::MAX, format!("{fault:?}")))?;
  std::fs::write(target, sink.0.lock().expect("the lock").get_ref()).expect("the copy");
  Ok((lengths, report))
}

/// **O25 — an Opus stream's anchor is its origin, and a stream's packets
/// are held, at most 64, until one anchor is left.** The origin, where no
/// time settles the anchor alone:
///
/// - OpusHead's pre-skip, the first packet's skip side data taken away
///   (the reviewer's R10): FFmpeg's Opus and libopus's from Matroska,
///   written whole, nothing reported, read back from minus the pre-skip;
/// - a skip that is not the pre-skip: libopus's stream (pre-skip 312),
///   every packet restamped at exactly 20·k − 3 ms — so every packet's
///   time agrees with the same 48 anchors — its first skipping 150
///   samples: read back from -150, the skip's, not the pre-skip's (which
///   no time agrees with) nor the first time's nearest sample (-144);
///   the skip taken away, from -144. Its 21 packets are held to the
///   finish, which writes them: nothing but the headers is in the sink
///   until then.
///
/// The bound: FFmpeg's Opus, 3 s, every packet restamped at exactly
/// 20·k + 3 ms (the reviewer's R12) — every time agreeing with the same
/// 48 anchors: the packets are held to the 64th, the 65th settles the
/// anchor and writes them, and each reads back at its time, nothing
/// reported. A packet of any size is held: a 103 kB FLAC frame from
/// Matroska, its first, written whole.
///
/// Controls: the stream as encoded, whose second packet settles its
/// anchor, written as it comes — a page in the sink before the 51st
/// packet; the restamped stream read back at the times offered, the
/// judge.
#[test]
fn o25_the_origin_and_the_packets_held() {
  let Some(corpus) = Corpus::new() else { return };
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let libopus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus/libopus-312.mkv");
  let first_read = |copy: &Path| ffmpeg_reads(copy).streams[0].packets[0].pts;

  // The pre-skip alone.
  for (source, pre_skip) in [(opus_mkv(&corpus), 120), (libopus.clone(), 312)] {
    let name = format!("o25-noskip-{pre_skip}.opus");
    let copy = at(&corpus, &name);
    let (_, _, timed) = read_source(&source);
    let Some(DemuxedPacket::Audio(first)) = timed.first() else {
      panic!("audio");
    };
    assert!(
      first
        .packet()
        .extra()
        .side_data()
        .iter()
        .any(|entry| entry.kind() == skip),
      "{name}: the premise, a skip to take away"
    );
    let report = written_changed(&source, "opus", &copy, |nth, p| {
      if nth == 0 {
        restamped(p, None, None, Some(None))
      } else {
        p
      }
    })
    .unwrap_or_else(|(nth, error)| panic!("{name}: packet {nth}: {error:?}"));
    assert_eq!(moves(&report), [], "{name}: {report:?}");
    assert_eq!(
      first_read(&copy),
      Some(Instant(-pre_skip, 48_000)),
      "{name}"
    );
    assert_eq!(first_stream_ms(&copy), first_stream_ms(&source), "{name}");
  }

  // A skip that is not the pre-skip, every packet held to the finish.
  let n = read_source(&libopus).2.len();
  assert!(n < 64, "the premise: held to the finish");
  let offered: Vec<i64> = (0..n as i64).map(|k| 20 * k - 3).collect();
  for (trim, from) in [(Some((150u32, 0u32)), -150i128), (None, -144)] {
    let name = format!("o25-skip-{}.opus", -from);
    let copy = at(&corpus, &name);
    let (lengths, report) = written_watched(&libopus, "opus", &copy, |nth, p| {
      let duration = if nth + 1 == n {
        None
      } else {
        Some(Some(ms(20)))
      };
      let trim = if nth == 0 { Some(trim) } else { None };
      restamped(p, Some(ms(offered[nth])), duration, trim)
    })
    .unwrap_or_else(|(nth, error)| panic!("{name}: packet {nth}: {error}"));
    assert_eq!(moves(&report), [], "{name}: {report:?}");
    assert_eq!(first_read(&copy), Some(Instant(from, 48_000)), "{name}");
    assert_eq!(first_stream_ms(&copy), offered, "{name}: each at its time");
    assert!(
      lengths.iter().all(|&length| length == lengths[0]),
      "{name}: held to the finish: {lengths:?}"
    );
  }

  // The bound.
  let long = at(&corpus, "o25-long.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=48000:duration=3",
    "-c:a",
    "opus",
    "-strict",
    "-2",
    text(&long),
  ]);
  let n = read_source(&long).2.len();
  assert!(n > 100, "the premise: past the bound");
  let offered: Vec<i64> = (0..n as i64).map(|k| 20 * k + 3).collect();
  let copy = at(&corpus, "o25-bound.opus");
  let (lengths, report) = written_watched(&long, "opus", &copy, |nth, p| {
    let duration = if nth + 1 == n {
      None
    } else {
      Some(Some(ms(20)))
    };
    restamped(p, Some(ms(offered[nth])), duration, None)
  })
  .unwrap_or_else(|(nth, error)| panic!("bound: packet {nth}: {error}"));
  assert_eq!(moves(&report), [], "bound: {report:?}");
  assert_eq!(first_stream_ms(&copy), offered, "bound: each at its time");
  let mut judged = offered.clone();
  judged[70] += 1;
  assert_ne!(first_stream_ms(&copy), judged, "bound: the judge");
  // `lengths[k]` is the sink after the `k`th packet, from one.
  let headers = lengths[0];
  assert!(
    lengths[..=64].iter().all(|&length| length == headers),
    "bound: the first 64 held: {:?}",
    &lengths[..=66]
  );
  assert!(lengths[65] > headers, "bound: the 65th settles them");
  // Control: as encoded, written as it comes.
  let (lengths, report) = written_watched(&long, "opus", &at(&corpus, "o25-plain.opus"), |_, p| p)
    .unwrap_or_else(|(nth, error)| panic!("plain: packet {nth}: {error}"));
  assert_eq!(moves(&report), [], "plain: {report:?}");
  assert!(lengths[51] > lengths[0], "plain: a page before the bound");

  // A frame of any size held.
  let big = at(&corpus, "o25-big.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "anoisesrc=sample_rate=96000:color=white:amplitude=1:duration=1",
    "-ac",
    "2",
    "-c:a",
    "flac",
    "-sample_fmt",
    "s32",
    "-frame_size",
    "32768",
    "-compression_level",
    "0",
    text(&big),
  ]);
  let (_, _, timed) = read_source(&big);
  let Some(DemuxedPacket::Audio(first)) = timed.first() else {
    panic!("audio");
  };
  let bytes = first.packet().data().as_ref().to_vec();
  assert!(bytes.len() > 65_024, "the premise: more than a page ends");
  let copy = at(&corpus, "o25-big.oga");
  let (lengths, report) = written_watched(&big, "oga", &copy, |_, p| p)
    .unwrap_or_else(|(nth, error)| panic!("big: packet {nth}: {error}"));
  assert_eq!(lengths[1], lengths[0], "big: the first held");
  assert_eq!(moves(&report), [], "big: {report:?}");
  let read = ffmpeg_reads(&copy);
  assert_eq!(
    read.streams[0].packets[0].bytes, bytes,
    "big: written whole"
  );
  assert_eq!(
    first_stream_ms(&copy),
    first_stream_ms(&big),
    "big: each at its time"
  );
}

/// `p` with each of `changes` that names its place, `nth`, made: its
/// time (`'s'`) or its duration (`'d'`) moved by the given milliseconds.
fn changed(
  nth: usize,
  mut p: AudioTrackPacket<Ffmpeg, FfmpegBytes>,
  changes: &[(usize, char, i64)],
) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  for &(at, kind, by) in changes {
    if at != nth {
      continue;
    }
    p = if kind == 's' {
      nudged(p, by)
    } else {
      let duration = p
        .packet()
        .duration()
        .map(|d| Timestamp::new(d.pts() + by, d.timebase()));
      restamped(p, None, Some(duration), None)
    };
  }
  p
}

/// `offered`, each of `changes` made to it.
fn offered_changed(
  mut offered: Vec<(i64, Option<i64>)>,
  changes: &[(usize, char, i64)],
) -> Vec<(i64, Option<i64>)> {
  for &(at, kind, by) in changes {
    if kind == 's' {
      offered[at].0 += by;
    } else {
      offered[at].1 = offered[at].1.map(|d| d + by);
    }
  }
  offered
}

/// **O26 — a time a tick off, on a clock finer than a sample, that lands
/// on the count's own sample agrees.** FFmpeg's FLAC, 1024 samples a
/// packet at 44.1 kHz, its every time and duration counted from its
/// samples into ticks of 90 kHz — MPEG-TS's clock, half a sample a tick —
/// at the nearest: written whole, nothing reported. Packet 12's time a
/// tick early, and its duration a tick short, land on the sample the count
/// does: a reader of the samples reads them back as the count, so they
/// agree — no move reported ([`Uncarried::TimesMoved`]) — and the bytes
/// are the stream's unmoved.
///
/// Controls: packet 12's time a tick late, and its duration a tick long,
/// land on the sample after: a move of one sample, reported, the bytes
/// still the stream's.
#[test]
fn o26_a_tick_finer_than_a_sample_that_lands_on_the_count_agrees() {
  use mediaencode::mediaspine::mediatime::Rounding;
  let Some(corpus) = Corpus::new() else { return };
  let flac = encoded_ms_mkv(&corpus, "flac", "o26.mkv");
  let n = offered_ms(&flac).len();
  // 1.21 s at 44.1 kHz: 53 packets, the last of 113 samples.
  assert_eq!(n, 53, "the premise: packets of 1024 samples");
  let rate = samples_of(44_100);
  let ts = Timebase::new(1, core::num::NonZeroI32::new(90_000).expect("a rate"));
  let in_ts = |samples: i64, by: i64| {
    let at = Timestamp::new(samples, rate)
      .checked_rescale_with(ts, Rounding::Nearest)
      .expect("a tick");
    Timestamp::new(at.pts() + by, ts)
  };
  // A time of `ticks` of 90 kHz at its nearest sample, half away from zero.
  let sample = |ticks: i64| (2 * ticks * 441 + 900 * ticks.signum()) / 1800;
  let write = |name: &str, nudge: Option<(char, i64)>| {
    let copy = at(&corpus, &format!("o26-{name}.oga"));
    let report = written_changed(&flac, "oga", &copy, |nth, p| {
      let (by, stretched) = match nudge {
        Some(('s', by)) if nth == 12 => (by, 0),
        Some((_, by)) if nth == 12 => (0, by),
        _ => (0, 0),
      };
      let samples = if nth + 1 == n { 113 } else { 1024 };
      let duration = p.packet().duration().map(|_| in_ts(samples, stretched));
      restamped(p, Some(in_ts(1024 * nth as i64, by)), Some(duration), None)
    })
    .unwrap_or_else(|(nth, error)| panic!("{name}: refused at {nth}: {error:?}"));
    (report, std::fs::read(&copy).expect("the copy"))
  };
  let (report, control) = write("plain", None);
  assert!(moves(&report).is_empty(), "{report:?}");
  for (name, nudge, moved) in [
    (
      "start-1",
      ('s', -1),
      sample(in_ts(12_288, -1).pts()) - 12_288,
    ),
    (
      "duration-1",
      ('d', -1),
      sample(in_ts(1024, -1).pts()) - 1024,
    ),
    ("start+1", ('s', 1), sample(in_ts(12_288, 1).pts()) - 12_288),
    ("duration+1", ('d', 1), sample(in_ts(1024, 1).pts()) - 1024),
  ] {
    let (report, bytes) = write(name, Some(nudge));
    let expected: Vec<(usize, Timestamp)> = (moved != 0)
      .then(|| (0, Timestamp::new(moved, rate)))
      .into_iter()
      .collect();
    assert_eq!(moves(&report), expected, "{name}: {report:?}");
    assert!(bytes == control, "{name}: written as the samples");
    assert_eq!(
      moved,
      i64::from(name.ends_with("+1")),
      "the premise: {name} lands on the count's sample, or the next"
    );
  }
}

/// **O27 — of a stream's moves, the furthest is reported, the first of
/// two as far, wherever it was made.** Each case written as the samples —
/// byte for byte the stream unmoved — and its one line of moves
/// ([`Uncarried::TimesMoved`]) the furthest a reader of the copy's
/// samples finds, each a millisecond's nearest sample less the samples'
/// own:
///
/// - one FLAC packet's time a millisecond early and its duration one
///   long, the duration's move the further — and the other way, the
///   time's;
/// - two Opus durations a millisecond off, 48 samples each way: the
///   first kept, whichever way it went;
/// - libopus's packets held to the finish, the first one's duration a
///   millisecond off, the stream's own;
/// - a Vorbis stream FFmpeg cut, its last packet's duration — its block's
///   whole, the samples its side data discards beside it, as Matroska
///   states a block — a millisecond off: a move of the whole block's.
#[test]
fn o27_the_furthest_move_wherever_it_was_made() {
  let Some(corpus) = Corpus::new() else { return };
  let flac = encoded_ms_mkv(&corpus, "flac", "o27-flac.mkv");
  let opus = opus_mkv(&corpus);
  let case =
    |source: &Path, container: &str, rate: i64, name: &str, changes: &[(usize, char, i64)]| {
      let control = at(&corpus, &format!("o27-{name}-control.{container}"));
      let report = written_changed(source, container, &control, |_, p| p).expect("control");
      assert_eq!(moves(&report), [], "{name}: control");
      let copy = at(&corpus, &format!("o27-{name}.{container}"));
      let report = written_changed(source, container, &copy, |nth, p| changed(nth, p, changes))
        .unwrap_or_else(|(nth, error)| panic!("{name}: refused at {nth}: {error:?}"));
      assert!(
        std::fs::read(&copy).expect("the copy") == std::fs::read(&control).expect("the control"),
        "{name}: written as the samples"
      );
      let owed = owed_moves(&offered_changed(offered_ms(source), changes), &copy, rate);
      (moves(&report), owed)
    };
  let one = |rate: i64, moved: i64| vec![(0usize, Timestamp::new(moved, samples_of(rate as i32)))];

  // One packet's time and duration: the further, whichever.
  let (reported, owed) = case(
    &flac,
    "oga",
    44_100,
    "flac-duration-further",
    &[(12, 's', -1), (12, 'd', 1)],
  );
  assert!(
    owed.len() == 2 && owed[1].abs() > owed[0].abs(),
    "the premise: {owed:?}"
  );
  assert_eq!(reported, one(44_100, owed[1]), "{owed:?}");
  let (reported, owed) = case(
    &flac,
    "oga",
    44_100,
    "flac-time-further",
    &[(12, 's', 1), (12, 'd', -1)],
  );
  assert!(
    owed.len() == 2 && owed[0].abs() > owed[1].abs(),
    "the premise: {owed:?}"
  );
  assert_eq!(reported, one(44_100, owed[0]), "{owed:?}");

  // Two as far, at 48 kHz: the first.
  for (name, changes) in [
    ("opus-tied", [(5, 'd', 1), (12, 'd', -1)]),
    ("opus-tied-swapped", [(5, 'd', -1), (12, 'd', 1)]),
  ] {
    let (reported, owed) = case(&opus, "opus", 48_000, name, &changes);
    assert!(
      owed.len() == 2 && owed[0] == -owed[1] && owed[0] != 0,
      "the premise: {name} {owed:?}"
    );
    assert_eq!(reported, one(48_000, owed[0]), "{name}: {owed:?}");
  }

  // libopus's packets restamped 3 ms before each 20 ms: held to the finish
  // (O25), the first's duration a millisecond off — a move of 48 samples.
  let libopus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus/libopus-312.mkv");
  let n = read_source(&libopus).2.len();
  let held = |name: &str, by: i64| {
    let copy = at(&corpus, &format!("o27-held-{name}.opus"));
    let (lengths, report) = written_watched(&libopus, "opus", &copy, |nth, p| {
      let duration = (nth + 1 != n).then(|| ms(20 + if nth == 0 { by } else { 0 }));
      let trim = (nth == 0).then_some(None);
      restamped(p, Some(ms(20 * nth as i64 - 3)), Some(duration), trim)
    })
    .unwrap_or_else(|error| panic!("{name}: {error:?}"));
    assert!(
      lengths.iter().all(|&length| length == lengths[0]),
      "{name}: the premise: held to the finish"
    );
    (report, std::fs::read(&copy).expect("the copy"))
  };
  let (report, control) = held("control", 0);
  assert_eq!(moves(&report), [], "{report:?}");
  for by in [1, -1] {
    let (report, bytes) = held(&format!("{by:+}"), by);
    assert_eq!(moves(&report), one(48_000, 48 * by), "{by:+}: {report:?}");
    assert!(bytes == control, "{by:+}: written as the samples");
  }

  // A Vorbis stream FFmpeg cut: its last block's duration whole beside
  // its discard.
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let long = at(&corpus, "o27-vorbis-long.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=20",
    "-c:a",
    "vorbis",
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&long),
  ]);
  let cut = at(&corpus, "o27-vorbis-cut.mkv");
  ffmpeg(&["-ss", "1.003", "-i", text(&long), "-c", "copy", text(&cut)]);
  let offered = offered_ms(&cut);
  let n = offered.len();
  let (_, _, timed) = read_source(&cut);
  let Some(DemuxedPacket::Audio(last)) = timed.last() else {
    panic!("an audio source")
  };
  let discard = last
    .packet()
    .extra()
    .side_data()
    .iter()
    .find(|entry| entry.kind() == skip)
    .and_then(|entry| entry.data().get(4..8)?.try_into().ok())
    .map(|bytes: [u8; 4]| i64::from(u32::from_le_bytes(bytes)))
    .expect("the last packet discards");
  let control = at(&corpus, "o27-vorbis-cut.ogg");
  let report = written_changed(&cut, "ogg", &control, |_, p| p).expect("control");
  let control_moves = moves(&report);
  let read = ffmpeg_reads(&control);
  let Some(Instant(kept, per)) = read.streams[0].packets.last().and_then(|p| p.duration) else {
    panic!("the last packet's duration")
  };
  assert_eq!(per, 44_100);
  let whole = i64::try_from(kept).expect("samples") + discard;
  let stated = offered[n - 1].1.expect("a duration");
  assert_eq!(
    (whole * 1000 + 22_050) / 44_100,
    stated,
    "the premise: the whole block's"
  );
  assert_ne!(
    (i64::try_from(kept).expect("samples") * 1000 + 22_050) / 44_100,
    stated,
    "the premise: not the samples kept"
  );
  for by in [1, -1] {
    let copy = at(&corpus, &format!("o27-vorbis-cut{by:+}.ogg"));
    let report = written_changed(&cut, "ogg", &copy, |nth, p| {
      changed(nth, p, &[(n - 1, 'd', by)])
    })
    .unwrap_or_else(|(nth, error)| panic!("{by:+}: refused at {nth}: {error:?}"));
    let moved = ms_samples(stated + by, 44_100) - whole;
    assert!(
      control_moves
        .iter()
        .all(|(_, largest)| largest.pts().abs() < moved.abs()),
      "the premise: further than the stream's own {control_moves:?}"
    );
    assert_eq!(moves(&report), one(44_100, moved), "{by:+}");
    assert!(
      std::fs::read(&copy).expect("the copy") == std::fs::read(&control).expect("the control"),
      "{by:+}: written as the samples"
    );
  }
}

/// **O28 — side data that discards all of a packet's samples discards
/// them.** FFmpeg's decoders take a discard of no more of a packet's
/// samples than it holds — all of them, the packet presenting none — and
/// one past them not at all (`decode.c` 400–415 in FFmpeg 9.0.1). A
/// Vorbis stream's last packet, its duration its block's whole and its
/// side data discarding all 1024 samples: written ending where it began,
/// FFmpeg reading it back of no duration, the stream's samples those
/// before it. The packet before the last so: cut to nothing, the stream
/// ends with it, and the last is refused by name
/// ([`OggRule::TrackEnded`](mediaencode_ffmpeg::OggRule)).
///
/// Control: a discard of 1025, past the block, read by no decoder:
/// written whole, as FFmpeg reads the source.
#[test]
fn o28_a_discard_of_all_its_samples_presents_none() {
  let Some(corpus) = Corpus::new() else { return };
  let mkv = vorbis_ms_mkv(&corpus, "o28.mkv");
  let n = offered_ms(&mkv).len();
  let whole = |nth: usize, discard: u32| {
    move |at: usize, p: AudioTrackPacket<Ffmpeg, FfmpegBytes>| {
      if at == nth {
        restamped(p, None, Some(Some(ms(23))), Some(Some((0, discard))))
      } else {
        p
      }
    }
  };
  let control = at(&corpus, "o28-control.ogg");
  written_changed(&mkv, "ogg", &control, |_, p| p).expect("control");
  let control = ffmpeg_reads(&control).streams[0].packets.clone();
  assert_eq!(
    control[n - 2].duration,
    Some(Instant(1024, 44_100)),
    "the premise: a block of 1024 before the last"
  );

  let copy = at(&corpus, "o28-last.ogg");
  written_changed(&mkv, "ogg", &copy, whole(n - 1, 1024))
    .unwrap_or_else(|(nth, error)| panic!("refused at {nth}: {error:?}"));
  let read = ffmpeg_reads(&copy).streams[0].packets.clone();
  assert_eq!(read.len(), n, "every packet");
  assert_eq!(read[n - 1].duration, None, "the last presents none");
  assert_eq!(
    read[n - 1].pts,
    control[n - 1].pts,
    "where the stream's samples end"
  );

  let refused = written_changed(
    &mkv,
    "ogg",
    &at(&corpus, "o28-before.ogg"),
    whole(n - 2, 1024),
  );
  let Err((nth, error)) = refused else {
    panic!("written: {refused:?}")
  };
  assert_eq!(nth, n - 1, "the packet after it");
  assert!(
    matches!(
      error,
      MuxError::Backend {
        refusal: FfmpegMuxRefusal::Ogg {
          rule: mediaencode_ffmpeg::OggRule::TrackEnded,
          ..
        },
        ..
      }
    ),
    "{error:?}"
  );

  for nth in [n - 1, n - 2] {
    let copy = at(&corpus, &format!("o28-past-{nth}.ogg"));
    written_changed(&mkv, "ogg", &copy, whole(nth, 1025))
      .unwrap_or_else(|(at, error)| panic!("{nth}: refused at {at}: {error:?}"));
    let read = ffmpeg_reads(&copy).streams[0].packets.clone();
    assert_eq!(
      read[nth].duration,
      Some(Instant(1024, 44_100)),
      "{nth}: written whole"
    );
  }
}

/// **O29 — a chapter's end is read back at the file's end as FFmpeg sums
/// it.** FFmpeg's reader ends a file at a stream's start in microseconds
/// at the nearest, plus its duration so rounded apart
/// (`update_stream_timings`, `demux.c` 1705–1797 in FFmpeg 9.0.1); a
/// last chapter of no next ends there, at the nearest millisecond
/// (`compute_chapters_end`, 2250–2285). Rounded once instead, the end
/// moves a millisecond where the sum's microsecond and the whole's lie to
/// either side of a half millisecond. Each stream restamped to start at
/// the first sample after a second where they do — its duration as
/// libavformat reads it — and its last chapter given the file's end as
/// FFmpeg sums it: no line of [`Uncarried::ChapterSpan`], and the end
/// read back as given.
///
/// - Vorbis at 44,056 Hz, a rate FFmpeg's encoder takes and the
///   reviewer's example's: libavformat starts the stream at its first
///   packet's start, not before zero (`oggparsevorbis.c` 509–512) — so
///   the reviewer's start of -1972 samples reads as zero: the start
///   sought after it, and, the stream restamped before zero, one whose
///   end summed from zero and summed from its start before zero round
///   apart, the end read from zero.
/// - Opus at 48 kHz: libavformat starts the stream at its first page's
///   granule position before its pre-skip is taken off
///   (`oggparseopus.c` 165–202) — the first packet's start and the
///   pre-skip — and takes no start off its duration, the last position's
///   whole time: a stream a second later ends a second past its last
///   position, its last chapter given that end not reported, and given
///   the last position's, reported.
///
/// Controls: libavformat reads each stream's start — the source's own,
/// and a second later — and duration as the premise has them; the last
/// chapter given the end rounded once, a millisecond off: reported, and
/// read back at FFmpeg's sum. And of FLAC, Theora, VP8 beside Vorbis,
/// Vorbis, Opus, and libopus's packets held to the finish — its start
/// 168 samples, the pre-skip's less the 144 before zero — and VP8
/// starting 30 frames late, its start taken off its duration
/// (`oggparsevp8.c` 126–129), a last chapter given the file's end as
/// libavformat reads it: not reported.
#[test]
fn o29_a_chapters_end_is_the_files_as_ffmpeg_sums_it() {
  let Some(corpus) = Corpus::new() else { return };
  let vorbis = at(&corpus, "o29-vorbis.ogg");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44056:duration=1",
    "-c:a",
    "vorbis",
    "-strict",
    "-2",
    "-ac",
    "2",
    text(&vorbis),
  ]);
  let chapter = |id: i64, start: i64, end: i64, title: &'static str| {
    Chapter::<Ffmpeg>::new(id, millis(), ms(start), ms(end))
      .with_title(Some(Utf8Bytes::from_static(title)))
  };
  let spans = |report: &MuxReport| -> Vec<usize> {
    report
      .uncarried()
      .iter()
      .filter_map(|line| match line {
        Uncarried::ChapterSpan { chapter } => Some(*chapter),
        _ => None,
      })
      .collect()
  };
  // A time of `us` microseconds at the nearest millisecond, half away
  // from zero.
  let ms_of = |us: i64| (2 * us + 1000 * us.signum()) / 2000;
  // The file's end as libavformat reads it, in microseconds.
  let file_end = |path: &Path| {
    let input = ffmpeg_next::format::input(path).expect("libavformat opens it");
    // SAFETY: the context is open, and these two fields plain integers.
    unsafe { (*input.as_ptr()).start_time + (*input.as_ptr()).duration }
  };
  let opus = opus_ogg(&corpus);
  for (source, container, rate) in [
    (vorbis.clone(), "ogg", 44_056i64),
    (opus.clone(), "opus", 48_000),
  ] {
    let clock = samples_of(i32::try_from(rate).expect("a rate"));
    // Ticks of `rate` at the nearest microsecond, half away from zero.
    let us = |ticks: i64| (2 * ticks * 1_000_000 + rate * ticks.signum()) / (2 * rate);
    // The stream's start and duration, in its ticks, as libavformat reads
    // them.
    let timing = |path: &Path| {
      let input = ffmpeg_next::format::input(path).expect("libavformat opens it");
      let stream = input.streams().next().expect("a stream");
      assert_eq!(
        stream.time_base(),
        ffmpeg_next::Rational::new(1, i32::try_from(rate).expect("a rate"))
      );
      (stream.start_time(), stream.duration())
    };
    let shifted_upto = |name: &str, by: i64, chapters: &[Chapter<Ffmpeg>], upto: usize| {
      let copy = at(&corpus, &format!("o29-{name}.{container}"));
      let report = written_changed_upto(&source, container, &copy, chapters, upto, |_, p| {
        let at = p.packet().pts().map(|at| {
          let at = at
            .checked_rescale_with(clock, mediaencode::mediaspine::mediatime::Rounding::Nearest)
            .expect("a sample");
          Timestamp::new(at.pts() + by, clock)
        });
        restamped(p, at, None, None)
      })
      .unwrap_or_else(|(nth, error)| panic!("{name}: refused at {nth}: {error:?}"));
      (copy, report)
    };
    let shifted = |name: &str, by: i64, chapters: &[Chapter<Ffmpeg>]| {
      shifted_upto(name, by, chapters, usize::MAX)
    };
    // The source's first packet, before zero: Vorbis's first block,
    // Opus's pre-skip.
    let first = ffmpeg_reads(&source).streams[0].packets[0]
      .pts
      .map(|Instant(n, d)| i64::try_from(n * i128::from(rate) / d).expect("samples"))
      .expect("a time");
    assert!(first < 0, "{container}: the premise: {first}");
    let (copy, _) = shifted(&format!("{container}-plain"), 0, &[]);
    assert_eq!(
      timing(&copy).0,
      0,
      "{container}: the stream's start, as libavformat reads it"
    );
    // A second later: Vorbis's start at its first packet's, Opus's that and
    // the pre-skip — a second; and the duration.
    let (copy, _) = shifted(&format!("{container}-second"), rate, &[]);
    let (start, duration) = timing(&copy);
    assert_eq!(
      start,
      if container == "opus" {
        rate
      } else {
        rate + first
      },
      "{container}: the stream's start, as libavformat reads it"
    );
    if container == "opus" {
      // libavformat's duration of an Opus stream is its last position's
      // whole time, the start not taken off: the file ends that start past
      // the end of its samples — not at their end, a second sooner.
      let (summed, last) = (ms_of(us(start) + us(duration)), ms_of(us(duration)));
      assert_eq!(summed - last, 1000, "the premise: a second apart");
      for (name, end, reported) in [("summed", summed, vec![]), ("last", last, vec![1])] {
        let name = format!("{container}-{name}");
        let (copy, report) = shifted(
          &name,
          rate,
          &[chapter(0, 0, 100, "A"), chapter(1, 100, end, "B")],
        );
        assert_eq!(timing(&copy), (start, duration), "{name}: the premise");
        assert_eq!(ms_of(file_end(&copy)), summed, "{name}: FFmpeg's sum");
        assert_eq!(spans(&report), reported, "{name}");
        let read = chapters_read(&copy);
        assert!(
          read.contains(&(Some("B".into()), 100, summed)),
          "{name}: {read:?}"
        );
      }
      continue;
    }
    // The first start after that whose sum and whole round apart.
    let shift = (0..rate)
      .find(|&k| {
        let s = start + k;
        ms_of(us(s) + us(duration)) != ms_of(us(s + duration))
      })
      .expect("a start whose end rounds apart");
    let (s, d) = (start + shift, duration);
    let (summed, once) = (ms_of(us(s) + us(d)), ms_of(us(s + d)));
    for (name, end, reported) in [("summed", summed, vec![]), ("once", once, vec![1])] {
      let name = format!("{container}-{name}");
      let (copy, report) = shifted(
        &name,
        rate + shift,
        &[chapter(0, 0, 1000, "A"), chapter(1, 1000, end, "B")],
      );
      assert_eq!(timing(&copy), (s, d), "{name}: the premise");
      assert_eq!(ms_of(file_end(&copy)), summed, "{name}: FFmpeg's sum");
      assert_eq!(spans(&report), reported, "{name}: {s} {d}");
      let read = chapters_read(&copy);
      assert!(
        read.contains(&(Some("B".into()), 1000, summed)),
        "{name}: {read:?}"
      );
    }

    // Before zero: libavformat starts the Vorbis stream at zero, its
    // duration from there. Of the streams of the source's first packets
    // restamped to start before zero — no further than the first packet's
    // samples, which end where its page's position states — the first
    // whose end summed from zero and summed from its start round apart.
    let read = ffmpeg_reads(&source).streams[0].packets.clone();
    let samples =
      |Instant(n, d): Instant| i64::try_from(n * i128::from(rate) / d).expect("samples");
    let ends: Vec<i64> = read
      .iter()
      .map(|p| samples(p.pts.expect("a time")) + samples(p.duration.expect("a duration")) - first)
      .collect();
    let earliest = samples(read[0].duration.expect("a duration"));
    let (upto, s, last) = (read.len() / 2..=read.len())
      .rev()
      .flat_map(|upto| (1..=earliest).map(move |before| (upto, -before)))
      .map(|(upto, s)| (upto, s, s + ends[upto - 1]))
      .find(|&(_, s, last)| ms_of(us(last)) != ms_of(us(s) + us(last - s)))
      .expect("a start before zero whose end sums apart");
    let (read_end, before) = (ms_of(us(last)), ms_of(us(s) + us(last - s)));
    for (name, end, reported) in [("zero", read_end, vec![]), ("before-zero", before, vec![1])] {
      let name = format!("{container}-{name}");
      let (copy, report) = shifted_upto(
        &name,
        s - first,
        &[chapter(0, 0, 100, "A"), chapter(1, 100, end, "B")],
        upto,
      );
      assert_eq!(timing(&copy), (0, last), "{name}: the premise, {s} {upto}");
      assert_eq!(ms_of(file_end(&copy)), read_end, "{name}: FFmpeg's sum");
      assert_eq!(spans(&report), reported, "{name}: {s} {last}");
      let read_back = chapters_read(&copy);
      assert!(
        read_back.contains(&(Some("B".into()), 100, read_end)),
        "{name}: {read_back:?}"
      );
    }
  }

  // libopus's packets restamped 3 ms before each 20 ms, held to the
  // finish (O25, O27): the stream's start is the first packet held's,
  // 144 samples before zero — 168 with the pre-skip, which libavformat
  // reads — and the file ends that past the last position.
  let libopus = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/opus/libopus-312.mkv");
  let n = read_source(&libopus).2.len();
  let held = |name: &str, chapters: &[Chapter<Ffmpeg>]| {
    let copy = at(&corpus, &format!("o29-held-{name}.opus"));
    let report = written_changed_with(&libopus, "opus", &copy, chapters, |nth, p| {
      let duration = (nth + 1 != n).then(|| ms(20));
      let trim = (nth == 0).then_some(None);
      restamped(p, Some(ms(20 * nth as i64 - 3)), Some(duration), trim)
    })
    .unwrap_or_else(|(nth, error)| panic!("{name}: refused at {nth}: {error:?}"));
    (copy, report)
  };
  let (plain, _) = held("plain", &[]);
  let end = ms_of(file_end(&plain));
  let (copy, report) = held(
    "chapters",
    &[chapter(0, 0, 100, "A"), chapter(1, 100, end, "B")],
  );
  assert_eq!(spans(&report), [] as [usize; 0], "held");
  assert!(
    chapters_read(&copy).contains(&(Some("B".into()), 100, end)),
    "held: {:?}",
    chapters_read(&copy)
  );

  // VP8 at 30000/1001 frames a second, its every frame 30 later — 1001
  // ms, on its clock: libavformat starts the stream there, its duration
  // the last position's time less that start (`oggparsevp8.c` 126–129),
  // the file ending at the last frame's end.
  if has_vp8() {
    let mkv = at(&corpus, "o29-vp8.mkv");
    ffmpeg(&[
      "-f",
      "lavfi",
      "-i",
      "testsrc=size=64x48:rate=30000/1001:duration=1",
      "-c:v",
      "libvpx",
      "-b:v",
      "200k",
      text(&mkv),
    ]);
    let later = |name: &str, chapters: &[Chapter<Ffmpeg>]| {
      let copy = at(&corpus, &format!("o29-vp8-{name}.ogv"));
      let (table, _, timed) = read_source(&mkv);
      let (mut muxer, _) = FfmpegOwnedMuxer::open(
        File::create(&copy).expect("create"),
        ContainerName::new("ogv"),
        table,
        chapters,
        PacketLimits::default(),
      )
      .expect("the table is one the container holds");
      for packet in timed {
        let DemuxedPacket::Video(p) = packet else {
          panic!("a video source")
        };
        muxer
          .write_video(nudged_frame(p, 1001))
          .unwrap_or_else(|error| panic!("{name}: {:?}", error.map_packet(drop)));
      }
      let (_, report) = muxer.finish_into_sink().expect("finished");
      (copy, report)
    };
    let (plain, _) = later("plain", &[]);
    let input = ffmpeg_next::format::input(&plain).expect("libavformat opens it");
    let stream = input.streams().next().expect("a stream");
    assert_eq!(
      (stream.start_time(), stream.time_base()),
      (30, ffmpeg_next::Rational::new(1001, 30_000)),
      "the premise: the first frame 30 frames later"
    );
    let end = ms_of(file_end(&plain));
    assert_eq!(
      end, 2002,
      "the premise: two seconds of frames' time, ending at the last's end"
    );
    let (copy, report) = later(
      "chapters",
      &[chapter(0, 0, 100, "A"), chapter(1, 100, end, "B")],
    );
    assert_eq!(spans(&report), [] as [usize; 0], "vp8");
    assert!(
      chapters_read(&copy).contains(&(Some("B".into()), 100, end)),
      "vp8: {:?}",
      chapters_read(&copy)
    );
  }

  // Controls: each codec, its last chapter at the end libavformat reads.
  for (source, container) in [
    (encoded_ms_mkv(&corpus, "flac", "o29-flac.mkv"), "oga"),
    (theora_fixture(), "ogv"),
    (vp8_vorbis_ogv(&corpus), "ogv"),
    (vorbis, "ogg"),
    (opus, "opus"),
  ] {
    let name = source
      .file_stem()
      .expect("a name")
      .to_string_lossy()
      .into_owned();
    let plain = at(&corpus, &format!("o29-{name}-plain.{container}"));
    remux(&source, container, &plain, &Wiring::default());
    let end = ms_of(file_end(&plain));
    let table = vec![chapter(0, 0, 100, "A"), chapter(1, 100, end, "B")];
    let copy = at(&corpus, &format!("o29-{name}-chapters.{container}"));
    let report = remux(
      &source,
      container,
      &copy,
      &Wiring {
        chapters: Some({
          let table = table.clone();
          Box::new(move |chapters| *chapters = table.clone())
        }),
        ..Wiring::default()
      },
    );
    assert_eq!(spans(&report), [] as [usize; 0], "{name}");
    assert!(
      chapters_read(&copy).contains(&(Some("B".into()), 100, end)),
      "{name}: {:?}",
      chapters_read(&copy)
    );
  }
}
