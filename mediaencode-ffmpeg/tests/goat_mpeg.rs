//! The MPEG audio road (findit-studio/mediaio#98): what the FFmpeg muxer
//! writes through mpegoat, read back by two readers through their APIs —
//! FFmpeg's libavformat (the one this workspace links, 9.0.1 in CI: its
//! packets, chapters, and the metadata it hands the application) and
//! libmpg123 (what it decodes, the length it counts, the ID3v2 frames and
//! pictures it hands over) — each read held to the source's frames,
//! timestamps, trims, sample counts, chapters, tags and pictures.
//! Each law has a control: the same remux wired wrong in one way, which
//! the law must catch.

#[path = "../../mediadecode-ffmpeg/tests/support/mod.rs"]
mod support;

use std::{
  fs::File,
  io::{self, Cursor, Seek, SeekFrom, Write},
  path::{Path, PathBuf},
  process::Command,
  sync::{Arc, Mutex},
};

use mediadecode::{
  Timebase, Timestamp,
  demuxer::{
    AudioTrackPacket, DataTrackPacket, DemuxAudioPacket, DemuxedPacket, Demuxer,
    SubtitleTrackPacket, TrackDisposition, TrackIndex, TrackKind, VideoTrackPacket,
  },
};
use mediadecode_ffmpeg::{CodecId, Ffmpeg, FfmpegOwnedDemuxer};
use mediaencode::{
  MuxError, MuxRefusal, Muxer,
  mediaspine::{
    demuxer::{AttachmentPacket, AttachmentTrackParams, Chapter, TrackParams},
    track::{AttachedFile, TrackDescription},
  },
};
use mediaencode_ffmpeg::{
  CodedSideDataReadBack, ContainerName, FfmpegMuxRefusal, FfmpegOwnedMuxer, MpegFrameRule,
  MpegLoss, MpegOpenRule, MpegRule, MuxOpenError, MuxReport, OutputError, Rewrite, SideDataFate,
  Uncarried,
};
use mediaio_ffmpeg::{CodecTicket, FfmpegBytes, PacketLimits};
use smol_bytes::Utf8Bytes;
use support::Corpus;

/// The bytes this thread allocates, counted for the law of what a write
/// allocates (M7): the system's allocator, each allocation's size added
/// to the allocating thread's own count. And the allocations the muxer
/// asks for while a law arms the count (M16), the one it names failed:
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

/// Whether the `ffmpeg` CLI has the encoder `name`, and libmpg123 loads.
fn tools(encoder: &str) -> bool {
  let has = Command::new("ffmpeg")
    .args(["-hide_banner", "-encoders"])
    .output()
    .map(|out| {
      String::from_utf8_lossy(&out.stdout)
        .lines()
        .any(|line| line.split_whitespace().nth(1) == Some(encoder))
    })
    .unwrap_or(false);
  let mpg123 = mpg123::library().is_some();
  if !(has && mpg123) {
    // CI installs both: there a missing reader is a failure, not a skip.
    assert!(
      std::env::var_os("CI").is_none(),
      "ffmpeg's {encoder} encoder or mpg123 is missing"
    );
    eprintln!("skipped: ffmpeg's {encoder} encoder or mpg123 is missing");
  }
  has && mpg123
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

/// MP3 by LAME through FFmpeg's writer: its LAME tag's delay and padding,
/// two chapters with titles, and a PNG front cover.
fn lame_mp3(corpus: &Corpus) -> PathBuf {
  let cover = at(corpus, "mpeg-cover.png");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "color=c=red:size=16x16:duration=0.04:rate=25",
    "-frames:v",
    "1",
    text(&cover),
  ]);
  let meta = at(corpus, "mpeg-chapters.txt");
  std::fs::write(
    &meta,
    ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=Opening\n\
     [CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1300\ntitle=Rest\n",
  )
  .expect("the chapters");
  let out = at(corpus, "source-lame.mp3");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=44100:duration=1.3",
    "-i",
    text(&meta),
    "-i",
    text(&cover),
    "-map",
    "0:a",
    "-map",
    "2:v",
    "-map_chapters",
    "1",
    "-c:a",
    "libmp3lame",
    "-b:a",
    "128k",
    "-c:v",
    "copy",
    "-disposition:v",
    "attached_pic",
    text(&out),
  ]);
  out
}

/// MPEG audio layer II, by FFmpeg's encoder, as its raw stream.
fn mp2(corpus: &Corpus) -> PathBuf {
  let out = at(corpus, "source.mp2");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=550:sample_rate=48000:duration=0.9",
    "-c:a",
    "mp2",
    "-b:a",
    "192k",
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
type TimeWiring = Box<dyn Fn(Option<Timestamp>) -> Option<Timestamp>>;
type ByteWiring = Box<dyn Fn(usize, &mut Vec<u8>)>;

/// What a remux may wire otherwise than it should: the controls'.
#[derive(Default)]
struct Wiring {
  /// The table, changed before the open.
  table: Option<TableWiring>,
  /// The chapters, changed before the open.
  chapters: Option<ChapterWiring>,
  /// Each packet's presentation and decode time, changed before its
  /// write.
  times: Option<TimeWiring>,
  /// Each packet's bytes, changed before its write: its place.
  bytes: Option<ByteWiring>,
}

/// The table, the chapters and the audio packets of `source`.
fn read_source(
  source: &Path,
) -> (
  Table,
  Vec<Chapter<Ffmpeg>>,
  Vec<AudioTrackPacket<Ffmpeg, FfmpegBytes>>,
) {
  let mut demuxer = FfmpegOwnedDemuxer::open(source).expect("open the source");
  let mut files: Vec<Option<_>> = demuxer.tracks().iter().map(|_| None).collect();
  let mut audio = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    match packet {
      DemuxedPacket::Attachment(attachment) => {
        let (track, payload) = attachment.into_parts();
        files[track.get()] = Some(payload);
      }
      DemuxedPacket::Audio(packet) => audio.push(packet),
      other => panic!("a packet the source should not hold: {other:?}"),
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
  (table, demuxer.chapters().to_vec(), audio)
}

/// Remuxes `source` into `container` over `sink`, wired as `wiring` says:
/// the sink and the report, or the first refusal by its debug text.
fn remux_into<W: Write + Seek + Send + 'static>(
  source: &Path,
  container: &str,
  sink: W,
  wiring: &Wiring,
) -> Result<(W, MuxReport), String> {
  let (mut table, mut chapters, audio) = read_source(source);
  if let Some(change) = &wiring.table {
    change(&mut table);
  }
  if let Some(change) = &wiring.chapters {
    change(&mut chapters);
  }
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    sink,
    ContainerName::new(container),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .map_err(|error| format!("{error:?}"))?;
  for (nth, packet) in audio.into_iter().enumerate() {
    let (track, p) = packet.into_parts();
    let (pts, dts, duration) = match &wiring.times {
      Some(change) => {
        let pts = change(p.pts());
        (pts, pts, p.duration())
      }
      None => (p.pts(), p.dts(), p.duration()),
    };
    let flags = p.flags();
    let (data, extra) = p.into_parts();
    let data = match &wiring.bytes {
      Some(change) => {
        let mut changed = data.as_ref().to_vec();
        change(nth, &mut changed);
        FfmpegBytes::try_copy_from_slice(&changed).expect("a copy")
      }
      None => data,
    };
    let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags);
    muxer
      .write_audio(AudioTrackPacket::new(track, p))
      .map_err(|error| format!("{:?}", error.map_packet(drop)))?;
  }
  muxer
    .finish_into_sink()
    .map_err(|fault| format!("{fault:?}"))
}

/// [`remux_into`] a file at `target`: the report.
fn remux(source: &Path, container: &str, target: &Path, wiring: &Wiring) -> MuxReport {
  let sink = File::create(target).expect("create");
  remux_into(source, container, sink, wiring)
    .unwrap_or_else(|error| panic!("the remux: {error}"))
    .1
}

// ---------------------------------------------------------------------
// The readers.
// ---------------------------------------------------------------------

/// An instant, as a fraction of seconds: compared by cross-multiplying.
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

/// One frame as FFmpeg's demuxer reads it: its bytes, its time, its
/// duration, and the samples its skip-samples side data trims.
#[derive(Debug, Clone, PartialEq)]
struct Read {
  bytes: Vec<u8>,
  pts: Option<Instant>,
  duration: Option<Instant>,
  trim: Option<(u32, u32)>,
}

/// What FFmpeg reads of a file: the audio stream's codec and frames, the
/// chapters — each its title, start and end — every attached picture's
/// bytes, and the file's `language` tag, as libavformat hands it over.
#[derive(Debug, Clone, PartialEq)]
struct FfmpegRead {
  codec: CodecId,
  frames: Vec<Read>,
  chapters: Vec<(Option<String>, Instant, Instant)>,
  pictures: Vec<Vec<u8>>,
  language: String,
}

fn ffmpeg_reads(path: &Path) -> FfmpegRead {
  let mut demuxer = FfmpegOwnedDemuxer::open(path).expect("FFmpeg's demuxer opens it");
  let codec = demuxer
    .tracks()
    .iter()
    .find(|row| row.kind() == TrackKind::Audio)
    .expect("an audio stream")
    .params()
    .codec();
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
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let mut frames = Vec::new();
  let mut pictures = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    match &packet {
      DemuxedPacket::Audio(p) => {
        let p = p.packet();
        let trim = p
          .extra()
          .side_data()
          .iter()
          .find(|entry| entry.kind() == skip)
          .map(|entry| {
            let data = entry.data();
            (
              u32::from_le_bytes(data[0..4].try_into().expect("four bytes")),
              u32::from_le_bytes(data[4..8].try_into().expect("four bytes")),
            )
          });
        frames.push(Read {
          bytes: p.data().as_ref().to_vec(),
          pts: p.pts().map(instant),
          duration: p.duration().map(instant),
          trim,
        });
      }
      DemuxedPacket::Attachment(p) => pictures.push(p.packet().data().as_ref().to_vec()),
      other => panic!("a packet an MPEG audio file does not hold: {other:?}"),
    }
  }
  // The file's `language`, as libavformat hands it to the application.
  let language = ffmpeg_next::format::input(path)
    .expect("libavformat opens it")
    .metadata()
    .get("language")
    .unwrap_or_default()
    .to_owned();
  FfmpegRead {
    codec,
    frames,
    chapters,
    pictures,
    language,
  }
}

/// libmpg123, through its API, loaded at run time.
mod mpg123 {
  use core::ffi::{c_char, c_double, c_int, c_long, c_uchar};
  use std::{ffi::CString, path::Path, process::Command, sync::OnceLock};

  use libloading::Library;

  /// `mpg123_string`.
  #[repr(C)]
  struct Text {
    p: *mut c_char,
    size: usize,
    fill: usize,
  }

  /// `mpg123_text`.
  #[repr(C)]
  struct Field {
    lang: [c_char; 3],
    id: [c_char; 4],
    description: Text,
    text: Text,
  }

  /// `mpg123_picture`.
  #[repr(C)]
  struct Picture {
    kind: c_char,
    description: Text,
    mime_type: Text,
    size: usize,
    data: *mut c_uchar,
  }

  /// `mpg123_id3v2`.
  #[repr(C)]
  struct Id3v2 {
    version: c_uchar,
    title: *mut Text,
    artist: *mut Text,
    album: *mut Text,
    year: *mut Text,
    genre: *mut Text,
    comment: *mut Text,
    comment_list: *mut Field,
    comments: usize,
    text: *mut Field,
    texts: usize,
    extra: *mut Field,
    extras: usize,
    picture: *mut Picture,
    pictures: usize,
  }

  const MPG123_OK: c_int = 0;
  const MPG123_DONE: c_int = -12;
  const MPG123_NEW_FORMAT: c_int = -11;
  const MPG123_ADD_FLAGS: c_int = 2;
  const MPG123_QUIET: c_long = 0x20;
  const MPG123_PICTURE: c_long = 0x10000;

  /// What libmpg123 reads of a file through its API.
  #[derive(Debug, Clone, PartialEq, Eq)]
  pub struct Read {
    /// The samples a channel it counts the stream to (`mpg123_length64`,
    /// after `mpg123_scan`), gapless.
    pub length: i64,
    /// What it decodes (`mpg123_read`), gapless, in its output format.
    pub pcm: Vec<u8>,
    /// Each ID3v2 text frame it hands over (`mpg123_id3`): its id and
    /// text.
    pub texts: Vec<(String, String)>,
    /// Each picture it hands over: its type, its MIME type and its bytes.
    pub pictures: Vec<(u8, String, Vec<u8>)>,
  }

  /// The library, where it loads: by the directory `pkg-config` names,
  /// else by the loader's own search.
  pub fn library() -> Option<&'static Library> {
    static LIBRARY: OnceLock<Option<Library>> = OnceLock::new();
    LIBRARY
      .get_or_init(|| {
        let file = if cfg!(target_os = "macos") {
          "libmpg123.dylib"
        } else {
          "libmpg123.so.0"
        };
        let dir = Command::new("pkg-config")
          .args(["--variable=libdir", "libmpg123"])
          .output()
          .ok()
          .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
          .filter(|dir| !dir.is_empty());
        let mut candidates: Vec<String> =
          dir.map(|dir| format!("{dir}/{file}")).into_iter().collect();
        candidates.extend(
          ["/opt/homebrew/lib", "/usr/local/lib"]
            .iter()
            .map(|dir| format!("{dir}/{file}")),
        );
        candidates.push(file.to_owned());
        // SAFETY: libmpg123's initializers run nothing beyond its own.
        candidates
          .iter()
          .find_map(|candidate| unsafe { Library::new(candidate) }.ok())
      })
      .as_ref()
  }

  fn text(text: &Text) -> String {
    if text.p.is_null() || text.fill == 0 {
      return String::new();
    }
    // SAFETY: libmpg123's string, `fill` bytes, the NULs ending it among
    // them.
    let bytes = unsafe { std::slice::from_raw_parts(text.p.cast::<u8>(), text.fill) };
    let end = bytes.iter().rposition(|&b| b != 0).map_or(0, |at| at + 1);
    String::from_utf8_lossy(&bytes[..end]).into_owned()
  }

  /// What libmpg123 reads of `path`.
  pub fn reads(path: &Path) -> Read {
    let lib = library().expect("libmpg123 loads");
    type Handle = *mut core::ffi::c_void;
    // SAFETY: each symbol is libmpg123's, of the signature its header
    // (1.32 or later, `mpg123.h`) declares.
    unsafe {
      let init: libloading::Symbol<'_, unsafe extern "C" fn() -> c_int> =
        lib.get(b"mpg123_init\0").expect("mpg123_init");
      let new: libloading::Symbol<'_, unsafe extern "C" fn(*const c_char, *mut c_int) -> Handle> =
        lib.get(b"mpg123_new\0").expect("mpg123_new");
      let param2: libloading::Symbol<
        '_,
        unsafe extern "C" fn(Handle, c_int, c_long, c_double) -> c_int,
      > = lib.get(b"mpg123_param2\0").expect("mpg123_param2");
      let open: libloading::Symbol<'_, unsafe extern "C" fn(Handle, *const c_char) -> c_int> =
        lib.get(b"mpg123_open64\0").expect("mpg123_open64");
      let scan: libloading::Symbol<'_, unsafe extern "C" fn(Handle) -> c_int> =
        lib.get(b"mpg123_scan\0").expect("mpg123_scan");
      let length: libloading::Symbol<'_, unsafe extern "C" fn(Handle) -> i64> =
        lib.get(b"mpg123_length64\0").expect("mpg123_length64");
      let read: libloading::Symbol<
        '_,
        unsafe extern "C" fn(Handle, *mut c_uchar, usize, *mut usize) -> c_int,
      > = lib.get(b"mpg123_read\0").expect("mpg123_read");
      let id3: libloading::Symbol<
        '_,
        unsafe extern "C" fn(Handle, *mut *mut core::ffi::c_void, *mut *mut Id3v2) -> c_int,
      > = lib.get(b"mpg123_id3\0").expect("mpg123_id3");
      let close: libloading::Symbol<'_, unsafe extern "C" fn(Handle) -> c_int> =
        lib.get(b"mpg123_close\0").expect("mpg123_close");
      let delete: libloading::Symbol<'_, unsafe extern "C" fn(Handle)> =
        lib.get(b"mpg123_delete\0").expect("mpg123_delete");

      init();
      let mut error = 0;
      let handle = new(core::ptr::null(), &mut error);
      assert!(!handle.is_null(), "mpg123_new: {error}");
      assert_eq!(
        param2(handle, MPG123_ADD_FLAGS, MPG123_PICTURE | MPG123_QUIET, 0.0),
        MPG123_OK
      );
      let name = CString::new(path.to_str().expect("a UTF-8 path")).expect("no NUL");
      assert_eq!(open(handle, name.as_ptr()), MPG123_OK, "mpg123_open64");
      assert_eq!(scan(handle), MPG123_OK, "mpg123_scan");
      let samples = length(handle);
      let mut pcm = Vec::new();
      let mut buffer = vec![0u8; 1 << 16];
      loop {
        let mut done = 0usize;
        let status = read(handle, buffer.as_mut_ptr(), buffer.len(), &mut done);
        pcm.extend_from_slice(&buffer[..done]);
        match status {
          MPG123_OK | MPG123_NEW_FORMAT => {}
          MPG123_DONE => break,
          other => panic!("mpg123_read: {other}"),
        }
      }
      let mut v1 = core::ptr::null_mut();
      let mut v2: *mut Id3v2 = core::ptr::null_mut();
      assert_eq!(id3(handle, &mut v1, &mut v2), MPG123_OK, "mpg123_id3");
      let (mut texts, mut pictures) = (Vec::new(), Vec::new());
      if let Some(tag) = v2.as_ref() {
        for field in (0..tag.texts).map(|i| &*tag.text.add(i)) {
          let id: Vec<u8> = field.id.iter().map(|&c| c as u8).collect();
          texts.push((String::from_utf8_lossy(&id).into_owned(), text(&field.text)));
        }
        for picture in (0..tag.pictures).map(|i| &*tag.picture.add(i)) {
          let bytes = if picture.data.is_null() {
            Vec::new()
          } else {
            std::slice::from_raw_parts(picture.data, picture.size).to_vec()
          };
          pictures.push((picture.kind as u8, text(&picture.mime_type), bytes));
        }
      }
      close(handle);
      delete(handle);
      Read {
        length: samples,
        pcm,
        texts,
        pictures,
      }
    }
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

// ---------------------------------------------------------------------
// The laws' judgments: the first difference, or none.
// ---------------------------------------------------------------------

/// FFmpeg reads the copy as the source: the codec, every frame's bytes,
/// time, duration and trim, the chapters, and the pictures.
fn ffmpeg_reads_as_source(source: &FfmpegRead, copy: &FfmpegRead) -> Result<(), String> {
  if source.codec != copy.codec {
    return Err(format!("{:?} read back as {:?}", source.codec, copy.codec));
  }
  if source.frames.len() != copy.frames.len() {
    return Err(format!(
      "{} frames read back, of {}",
      copy.frames.len(),
      source.frames.len()
    ));
  }
  for (number, (a, b)) in source.frames.iter().zip(&copy.frames).enumerate() {
    if a.bytes != b.bytes {
      return Err(format!("frame {number}: its bytes"));
    }
    if a.pts != b.pts || a.duration != b.duration {
      return Err(format!(
        "frame {number}: read back at {:?} lasting {:?}, written at {:?} lasting {:?}",
        b.pts, b.duration, a.pts, a.duration
      ));
    }
    if a.trim != b.trim {
      return Err(format!(
        "frame {number}: read back trimmed {:?}, written trimmed {:?}",
        b.trim, a.trim
      ));
    }
  }
  if source.chapters != copy.chapters {
    return Err(format!(
      "the chapters {:?} read back as {:?}",
      source.chapters, copy.chapters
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

/// libmpg123 decodes the copy to the source's samples, every one, and
/// counts its length as the source's.
fn mpg123_decodes_as_source(source: &Path, copy: &Path) -> Result<(), String> {
  let (source, copy) = (mpg123::reads(source), mpg123::reads(copy));
  if source.length != copy.length {
    return Err(format!(
      "a length of {} samples counted, of {}",
      copy.length, source.length
    ));
  }
  let (a, b) = (source.pcm, copy.pcm);
  if a.len() != b.len() {
    return Err(format!(
      "{} bytes of samples decoded, of {}",
      b.len(),
      a.len()
    ));
  }
  if a != b {
    return Err("the samples decoded".into());
  }
  Ok(())
}

fn mpeg_losses(report: &MuxReport) -> Vec<MpegLoss> {
  report
    .uncarried()
    .iter()
    .filter_map(|line| match line {
      Uncarried::Mpeg { loss, .. } => Some(*loss),
      _ => None,
    })
    .collect()
}

fn rewrites(report: &MuxReport) -> Vec<Rewrite> {
  report
    .uncarried()
    .iter()
    .filter_map(|line| match line {
      Uncarried::Rewritten { rewrite, .. } => Some(*rewrite),
      _ => None,
    })
    .collect()
}

/// A sink that cannot seek: a pipe.
#[derive(Debug, Default)]
struct Pipe(Vec<u8>);

impl Write for Pipe {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self.0.extend_from_slice(bytes);
    Ok(bytes.len())
  }
  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl Seek for Pipe {
  fn seek(&mut self, _: SeekFrom) -> io::Result<u64> {
    Err(io::Error::from(io::ErrorKind::NotSeekable))
  }
}

// ---------------------------------------------------------------------
// The laws.
// ---------------------------------------------------------------------

/// **M1 — MP3 into `mp3` reads back by FFmpeg and mpg123**: every frame,
/// its time, its duration and its trim — the LAME tag's delay and padding
/// made from the source's skip-samples side data — the chapters with
/// their titles and spans, the cover, and the track's language as the
/// file's `TLAN`, as libavformat hands it over; libmpg123 decodes every
/// sample the source decodes to, counts its length, and reads the
/// `TLAN` and the cover — the front cover, its type, MIME type and bytes
/// — through its API, as libavformat names the cover's type. Nothing
/// reported.
///
/// Controls: a frame's byte flipped — both readers catch it; a chapter's
/// title wired as another — FFmpeg catches it; the first packet's skip
/// wired away, its time moved before zero by none — the trim is lost to
/// both readers, and the stream reported as trimmed by the decoder's
/// delay alone.
#[test]
fn m1_mp3_reads_back_by_ffmpeg_and_mpg123() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = lame_mp3(&corpus);
  let copy = at(&corpus, "m1.mp3");
  let language = || Wiring {
    table: Some(Box::new(|table: &mut Table| {
      table[0].set_language(Some(Utf8Bytes::from_static("eng")));
    })),
    ..Wiring::default()
  };
  let report = remux(&source, "mp3", &copy, &language());
  // The chapters are written, and FFmpeg reads them; libmpg123's API
  // hands none over (M21).
  assert_eq!(report.uncarried(), [chapters_unread()], "{report:?}");
  let before = ffmpeg_reads(&source);
  assert!(before.frames[0].trim.is_some(), "the premise: a LAME delay");
  assert_eq!(before.pictures.len(), 1, "the premise: a cover");
  assert_eq!(before.chapters.len(), 2, "the premise: two chapters");
  let after = ffmpeg_reads(&copy);
  ffmpeg_reads_as_source(&before, &after).expect("FFmpeg reads the source");
  assert_eq!(after.language, "eng");
  mpg123_decodes_as_source(&source, &copy).expect("mpg123 decodes the source");
  // The tag through libmpg123's API: the language, and the cover — the
  // front cover, of PNG, the source's bytes.
  let read = mpg123::reads(&copy);
  assert!(
    read.texts.contains(&("TLAN".into(), "eng".into())),
    "{:?}",
    read.texts
  );
  let front = |read: &mpg123::Read| -> Vec<(u8, String, Vec<u8>)> { read.pictures.clone() };
  assert_eq!(
    front(&read),
    [(3, "image/png".into(), before.pictures[0].clone())],
    "libmpg123 reads the front cover"
  );
  // And through libavformat's: the picture's type, as it names it.
  assert_eq!(
    picture_kinds(&copy),
    [("Cover (front)".into(), "PNG".into())]
  );
  // Control: the source, FFmpeg's own MP3, whose cover is of type 0 —
  // each judge tells it from the copy's.
  assert_eq!(picture_kinds(&source), [("Other".into(), "PNG".into())]);
  assert_ne!(
    front(&mpg123::reads(&source)),
    front(&read),
    "libmpg123 tells the types apart"
  );

  // Control: a frame's byte flipped.
  let flipped = at(&corpus, "m1-flipped.mp3");
  remux(
    &source,
    "mp3",
    &flipped,
    &Wiring {
      bytes: Some(Box::new(|nth, bytes: &mut Vec<u8>| {
        if nth == 7 {
          let last = bytes.len() - 1;
          bytes[last] ^= 0x5a;
        }
      })),
      ..language()
    },
  );
  let caught = ffmpeg_reads_as_source(&before, &ffmpeg_reads(&flipped)).expect_err("caught");
  assert!(caught.contains("frame 7: its bytes"), "{caught}");
  mpg123_decodes_as_source(&source, &flipped).expect_err("mpg123 too");

  // Control: a chapter's title wired as another.
  let retitled = at(&corpus, "m1-retitled.mp3");
  remux(
    &source,
    "mp3",
    &retitled,
    &Wiring {
      chapters: Some(Box::new(|chapters: &mut Vec<Chapter<Ffmpeg>>| {
        chapters[1].set_title(Some(Utf8Bytes::from_static("Another")));
      })),
      ..language()
    },
  );
  let caught = ffmpeg_reads_as_source(&before, &ffmpeg_reads(&retitled)).expect_err("caught");
  assert!(caught.contains("Another"), "{caught}");
}

/// **M2 — a sink that cannot seek gets no Xing frame, and its losses are
/// reported by name**: the frames read back by FFmpeg as written, each at
/// its time; what the Xing frame would have held — the count, the table
/// of contents, the CRC, and the delay and padding — reported, and the
/// trim is indeed not read back.
///
/// Control: the same remux into a file, which seeks: none of those lines,
/// and the trim read back.
#[test]
fn m2_a_sink_that_cannot_seek_reports_the_xing_frame() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = lame_mp3(&corpus);
  let (pipe, report) =
    remux_into(&source, "mp3", Pipe::default(), &Wiring::default()).expect("written");
  let losses = mpeg_losses(&report);
  for named in [
    MpegLoss::FrameCount,
    MpegLoss::SeekTable,
    MpegLoss::AudioChecksum,
  ] {
    assert!(losses.contains(&named), "{named:?} in {report:?}");
  }
  assert!(
    losses
      .iter()
      .any(|loss| matches!(loss, MpegLoss::Gapless { delay: 576, .. })),
    "{report:?}"
  );
  let copy = at(&corpus, "m2.mp3");
  std::fs::write(&copy, &pipe.0).expect("the copy");
  let (before, after) = (ffmpeg_reads(&source), ffmpeg_reads(&copy));
  assert_eq!(before.frames.len(), after.frames.len());
  for (a, b) in before.frames.iter().zip(&after.frames) {
    assert_eq!(
      (&a.bytes, a.pts),
      (&b.bytes, b.pts),
      "every frame as written"
    );
  }
  assert!(
    after.frames[0].trim.is_none(),
    "the delay is not read back, as reported"
  );

  // Control: a file seeks — no such line, and the trim read back.
  let file = at(&corpus, "m2-file.mp3");
  let report = remux(&source, "mp3", &file, &Wiring::default());
  assert_eq!(
    mpeg_losses(&report),
    [MpegLoss::Id3v2ChaptersUnread],
    "the chapters' line alone: {report:?}"
  );
  assert_eq!(ffmpeg_reads(&file).frames[0].trim, before.frames[0].trim);
}

/// **M3 — MP2 into `mp2` reads back by FFmpeg and mpg123**: its frames
/// alone, each at its time; the chapters and the language, which the
/// raw stream does not hold, reported by name.
///
/// Control: a frame's byte flipped — both readers catch it.
#[test]
fn m3_mp2_reads_back_by_ffmpeg_and_mpg123() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("mp2") {
    return;
  }
  let source = mp2(&corpus);
  let copy = at(&corpus, "m3.mp2");
  let report = remux(
    &source,
    "mp2",
    &copy,
    &Wiring {
      table: Some(Box::new(|table: &mut Table| {
        table[0].set_language(Some(Utf8Bytes::from_static("deu")));
      })),
      ..Wiring::default()
    },
  );
  assert_eq!(
    report.uncarried(),
    &[Uncarried::Language {
      track: TrackIndex::new(0),
      tag: Utf8Bytes::from_static("deu"),
    }],
    "{report:?}"
  );
  let before = ffmpeg_reads(&source);
  ffmpeg_reads_as_source(&before, &ffmpeg_reads(&copy)).expect("FFmpeg reads the source");
  mpg123_decodes_as_source(&source, &copy).expect("mpg123 decodes the source");
  assert_eq!(
    std::fs::read(&source).expect("the source"),
    std::fs::read(&copy).expect("the copy"),
    "the raw stream, as FFmpeg's writer writes it"
  );

  // Control: a frame's byte flipped.
  let flipped = at(&corpus, "m3-flipped.mp2");
  remux(
    &source,
    "mp2",
    &flipped,
    &Wiring {
      bytes: Some(Box::new(|nth, bytes: &mut Vec<u8>| {
        // Mid-frame, in the subband samples: a layer II frame's last
        // bytes may be ancillary data no decoder reads.
        if nth == 3 {
          let middle = bytes.len() / 2;
          bytes[middle] ^= 0x5a;
        }
      })),
      ..Wiring::default()
    },
  );
  ffmpeg_reads_as_source(&before, &ffmpeg_reads(&flipped)).expect_err("FFmpeg catches it");
  mpg123_decodes_as_source(&source, &flipped).expect_err("mpg123 too");
}

/// **M4 — what MPEG audio cannot hold is refused by name, before anything
/// is written**: MP2 into `mp3`; a table of two audio tracks; a packet of
/// two frames, handed back with nothing written, the next written as if
/// it never came; a first packet that skips fewer samples than the
/// decoder's own delay. And the stream's place: a packet whose time is
/// not its frames' is written, and reported.
///
/// Control (of the last): the times as they are — nothing reported.
#[test]
fn m4_what_mpeg_audio_cannot_hold_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };
  if !(tools("libmp3lame") && tools("mp2")) {
    return;
  }
  let lame = lame_mp3(&corpus);
  let sink = || Cursor::new(Vec::new());

  // MP2 into `mp3`.
  let refused =
    remux_into(&mp2(&corpus), "mp3", sink(), &Wiring::default()).expect_err("refused at open");
  assert!(refused.starts_with("CodecNotCarried"), "{refused}");

  // Two audio tracks.
  let first = |_| {
    read_source(&lame)
      .0
      .into_iter()
      .next()
      .expect("the audio track")
  };
  let doubled: Table = (0..2).map(first).collect();
  let result = FfmpegOwnedMuxer::open(
    sink(),
    ContainerName::new("mp3"),
    doubled,
    &[],
    PacketLimits::default(),
  );
  assert!(
    matches!(
      result,
      Err(MuxOpenError::Mpeg {
        rule: MpegOpenRule::AudioTracks { found: 2 },
        ..
      })
    ),
    "{result:?}"
  );

  // A packet of two frames: refused by its length, handed back whole.
  let (table, chapters, audio) = read_source(&lame);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    sink(),
    ContainerName::new("mp3"),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open");
  let second = audio[1].packet().data().as_ref().to_vec();
  for (nth, packet) in audio.into_iter().enumerate() {
    if nth != 0 {
      muxer
        .write_audio(packet)
        .map_err(|error| error.map_packet(drop))
        .expect("written");
      continue;
    }
    let (track, p) = packet.into_parts();
    let (pts, dts, duration, flags) = (p.pts(), p.dts(), p.duration(), p.flags());
    let (data, extra) = p.into_parts();
    let mut joined = data.as_ref().to_vec();
    joined.extend_from_slice(&second);
    let offered = FfmpegBytes::try_copy_from_slice(&joined).expect("a copy");
    let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(offered, extra.clone())
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags);
    match muxer.write_audio(AudioTrackPacket::new(track, p)) {
      Err(MuxError::Backend {
        refusal:
          FfmpegMuxRefusal::Mpeg {
            rule: MpegRule::Frame(MpegFrameRule::Length { expected, offered }),
            ..
          },
        packet: back,
      }) => {
        assert_eq!(offered, joined.len());
        assert_eq!(expected as usize, data.as_ref().len());
        assert_eq!(
          back.packet().data().as_ref(),
          &joined[..],
          "handed back whole"
        );
      }
      other => panic!("{:?}", other.map_err(|error| error.map_packet(drop))),
    }
    // The packet as it is: written.
    let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags);
    muxer
      .write_audio(AudioTrackPacket::new(track, p))
      .map_err(|error| error.map_packet(drop))
      .expect("written");
  }
  let (written, report) = muxer.finish_into_sink().expect("finished");
  assert_eq!(report.uncarried(), [chapters_unread()], "{report:?}");
  let copy = at(&corpus, "m4-joined.mp3");
  std::fs::write(&copy, written.into_inner()).expect("the copy");
  ffmpeg_reads_as_source(&ffmpeg_reads(&lame), &ffmpeg_reads(&copy))
    .expect("the refused packet left nothing behind");

  // An encoder's first packet that stands 100 samples before zero: a
  // skip below the decoder's 529, which the LAME tag counts from.
  let refused = remux_into(
    &mp3_without_trim(&corpus, &lame),
    "mp3",
    sink(),
    &Wiring {
      times: Some(shifted(-100)),
      ..Wiring::default()
    },
  )
  .expect_err("refused");
  assert!(
    refused.contains("Gapless(Skip { samples: 100 })"),
    "{refused}"
  );

  // A stream off its place: every packet a frame late.
  let (_, report) = remux_into(
    &lame,
    "mp3",
    sink(),
    &Wiring {
      times: Some(shifted(1152)),
      ..Wiring::default()
    },
  )
  .expect("written");
  assert_eq!(rewrites(&report), [Rewrite::Timeline], "{report:?}");
  // Control: the times as they are.
  let (_, report) = remux_into(&lame, "mp3", sink(), &Wiring::default()).expect("written");
  assert!(rewrites(&report).is_empty(), "{report:?}");
}

/// The frames of `lame` rewritten by FFmpeg's writer with no Xing frame:
/// read back with no trim, each from zero.
fn mp3_without_trim(corpus: &Corpus, lame: &Path) -> PathBuf {
  let out = at(corpus, "source-untrimmed.mp3");
  ffmpeg(&[
    "-i",
    text(lame),
    "-map",
    "0:a",
    "-map_chapters",
    "-1",
    "-c",
    "copy",
    "-write_xing",
    "0",
    text(&out),
  ]);
  out
}

/// Every time `samples` of a 44.1 kHz stream later, in its own clock.
fn shifted(samples: i64) -> TimeWiring {
  Box::new(move |pts: Option<Timestamp>| {
    pts.map(|pts| {
      let base = pts.timebase();
      let ticks = samples * i64::from(base.den().get()) / (i64::from(base.num()) * 44_100);
      Timestamp::new(pts.pts() + ticks, base)
    })
  })
}

/// **M5 — a stream whose first packet skips nothing is reported as
/// trimmed by the decoder's delay**: the LAME tag's delay of zero, which
/// FFmpeg reads as the 529 samples of the decoder's own to drop.
///
/// Control: the source's own trim — nothing reported.
#[test]
fn m5_a_stream_of_no_trim_is_reported_trimmed() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let lame = lame_mp3(&corpus);
  let untrimmed = mp3_without_trim(&corpus, &lame);
  let copy = at(&corpus, "m5.mp3");
  let report = remux(&untrimmed, "mp3", &copy, &Wiring::default());
  assert_eq!(
    rewrites(&report),
    [Rewrite::DecoderDelayTrimmed],
    "{report:?}"
  );
  assert_eq!(
    ffmpeg_reads(&copy).frames[0].trim,
    Some((529, 0)),
    "FFmpeg drops the decoder's delay"
  );
  assert!(ffmpeg_reads(&untrimmed).frames[0].trim.is_none());
  // Control: the source's own trim.
  let report = remux(
    &lame,
    "mp3",
    &at(&corpus, "m5-lame.mp3"),
    &Wiring::default(),
  );
  assert!(rewrites(&report).is_empty(), "{report:?}");
}

/// **M6 — the one seek back is refused where the sink did not stand where
/// the stream left it**: a file opened to append takes the Xing frame at
/// its end, which the sink's place after the patch tells; a sink moved
/// by another hand before `finish` gets neither the tail nor the patch.
/// Each refused by name ([`FfmpegMuxRefusal::SinkMoved`]).
///
/// Control: the same sink unmoved, a file opened to write — finished, and
/// read back.
#[test]
fn m6_a_sink_moved_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let lame = lame_mp3(&corpus);

  // A file opened to append.
  let appended = at(&corpus, "m6-append.mp3");
  let _ = std::fs::remove_file(&appended);
  let file = File::options()
    .append(true)
    .create(true)
    .open(&appended)
    .expect("open to append");
  let refused = remux_into(&lame, "mp3", file, &Wiring::default()).expect_err("refused");
  assert!(refused.contains("SinkMoved"), "{refused}");

  /// A file through a handle another hand shares.
  #[derive(Debug, Clone)]
  struct Shared(Arc<Mutex<Cursor<Vec<u8>>>>);
  impl Write for Shared {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
      self.0.lock().expect("the lock").write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
      Ok(())
    }
  }
  impl Seek for Shared {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
      self.0.lock().expect("the lock").seek(to)
    }
  }
  for moved in [true, false] {
    let shared = Shared(Arc::new(Mutex::new(Cursor::new(Vec::new()))));
    let other = shared.clone();
    let (table, chapters, audio) = read_source(&lame);
    let (mut muxer, _) = FfmpegOwnedMuxer::open(
      shared,
      ContainerName::new("mp3"),
      table,
      &chapters,
      PacketLimits::default(),
    )
    .expect("open");
    for packet in audio {
      muxer
        .write_audio(packet)
        .map_err(|error| error.map_packet(drop))
        .expect("written");
    }
    if moved {
      other
        .0
        .lock()
        .expect("the lock")
        .seek(SeekFrom::Start(3))
        .expect("moved");
      let fault = muxer.finish_into_sink().expect_err("refused");
      assert!(
        matches!(
          fault.refusal(),
          Some(FfmpegMuxRefusal::SinkMoved { found: 3, .. })
        ),
        "{fault:?}"
      );
    } else {
      muxer.finish_into_sink().expect("finished");
      let copy = at(&corpus, "m6-unmoved.mp3");
      std::fs::write(&copy, other.0.lock().expect("the lock").get_ref()).expect("the copy");
      ffmpeg_reads_as_source(&ffmpeg_reads(&lame), &ffmpeg_reads(&copy))
        .expect("control: read back");
    }
  }
}

/// **M7 — a packet allocates nothing.** Every write of an MP3 stream into
/// a sink with room allocates no byte, the Xing frame's reservation among
/// them; a refusal neither.
///
/// Control: a sink that grows — its growth is counted.
#[test]
fn m7_a_packet_allocates_nothing() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let lame = lame_mp3(&corpus);
  let spent = |sink: Cursor<Vec<u8>>| -> u64 {
    let (table, chapters, audio) = read_source(&lame);
    let (mut muxer, _) = FfmpegOwnedMuxer::open(
      sink,
      ContainerName::new("mp3"),
      table,
      &chapters,
      PacketLimits::default(),
    )
    .expect("open");
    let mut most = 0;
    for packet in audio {
      let before = allocated();
      muxer
        .write_audio(packet)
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

  // A refusal: a byte short of its frame.
  let (table, _, audio) = read_source(&lame);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    Cursor::new(Vec::with_capacity(1 << 20)),
    ContainerName::new("mp3"),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  let packet = audio.into_iter().next().expect("a packet");
  let (track, p) = packet.into_parts();
  let (pts, dts, duration) = (p.pts(), p.dts(), p.duration());
  let (data, extra) = p.into_parts();
  let short =
    FfmpegBytes::try_copy_from_slice(&data.as_ref()[..data.as_ref().len() - 1]).expect("a copy");
  let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(short, extra)
    .with_pts(pts)
    .with_dts(dts)
    .with_duration(duration);
  let before = allocated();
  let result = muxer.write_audio(AudioTrackPacket::new(track, p));
  let spent = allocated() - before;
  assert!(
    matches!(
      result,
      Err(MuxError::Backend {
        refusal: FfmpegMuxRefusal::Mpeg {
          rule: MpegRule::Frame(MpegFrameRule::Length { .. }),
          ..
        },
        ..
      })
    ),
    "{:?}",
    result.map_err(|error| error.map_packet(drop))
  );
  assert_eq!(spent, 0, "a refusal allocated");
}

/// MP3 by LAME in Matroska, two chapters of their own ids, and two PNG
/// files attached by name: a table of what MP3's tag holds and what it
/// does not.
fn mp3_mkv(corpus: &Corpus) -> PathBuf {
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
  let meta = at(corpus, "mkv-chapters.txt");
  std::fs::write(
    &meta,
    ";FFMETADATA1\n[CHAPTER]\nTIMEBASE=1/1000\nSTART=0\nEND=500\ntitle=Opening\n\
     [CHAPTER]\nTIMEBASE=1/1000\nSTART=500\nEND=1000\ntitle=Rest\n",
  )
  .expect("the chapters");
  let out = at(corpus, "source-mp3.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=440:sample_rate=44100:duration=1",
    "-i",
    text(&meta),
    "-attach",
    text(&cover),
    "-attach",
    text(&cover),
    "-metadata:s:t",
    "mimetype=image/png",
    "-map",
    "0:a",
    "-map_chapters",
    "1",
    "-c:a",
    "libmp3lame",
    text(&out),
  ]);
  out
}

/// The video track of a one-second MPEG-4 Part 2 stream, by FFmpeg's own
/// encoder, and its packets.
fn video(
  corpus: &Corpus,
) -> (
  TrackDescription<Ffmpeg, FfmpegBytes, CodecTicket>,
  Vec<VideoTrackPacket<Ffmpeg, FfmpegBytes>>,
) {
  let out = at(corpus, "source-mpeg4.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "testsrc=size=64x48:rate=25:duration=1",
    "-c:v",
    "mpeg4",
    text(&out),
  ]);
  let mut demuxer = FfmpegOwnedDemuxer::open(&out).expect("open");
  let row = &demuxer.tracks()[0];
  let description = TrackDescription::from_track_info(&**row, None, row.extra().ticket().clone())
    .expect("a description");
  let mut packets = Vec::new();
  while let Some(packet) = demuxer.next_packet().expect("a packet or the end") {
    if let DemuxedPacket::Video(packet) = packet {
      packets.push(packet);
    }
  }
  (description, packets)
}

fn millis() -> Timebase {
  Timebase::new(1, core::num::NonZeroI32::new(1000).expect("not zero"))
}

fn ms(value: i64) -> Timestamp {
  Timestamp::new(value, millis())
}

/// **M8 — what the table cannot hold is refused at open, and what it
/// loses is reported, by name.** Refused: a language with a NUL, a
/// chapter that ends before it starts or starts before zero, a chapter
/// title with a NUL, a video track. Reported: the cover's file name, its
/// flags and the attached-picture flag it gains, a second attachment, the
/// audio track's flags, a chapter whose id is not its place, a chapter between
/// two milliseconds, and every chapter of `mp2`, which holds none.
///
/// Control: the same table, its chapters and attachments unchanged and
/// none wired wrong, opens with none of the refusals.
#[test]
fn m8_the_tables_refusals_and_losses_are_named_at_open() {
  let Some(corpus) = Corpus::new() else { return };
  if !(tools("libmp3lame") && tools("mp2")) {
    return;
  }
  let source = mp3_mkv(&corpus);
  let open = |container: &str, table: Table, chapters: &[Chapter<Ffmpeg>]| {
    FfmpegOwnedMuxer::open(
      Cursor::new(Vec::new()),
      ContainerName::new(container),
      table,
      chapters,
      PacketLimits::default(),
    )
    .map(|(_, report)| report)
  };

  // Control: the table as read opens, reporting what it loses.
  let (table, chapters, _) = read_source(&source);
  assert_eq!(table.len(), 3, "the premise: audio and two files");
  let report = open("mp3", table, &chapters).expect("the table opens");
  let lines = report.uncarried();
  assert!(
    lines.contains(&Uncarried::Filename {
      track: TrackIndex::new(1),
      filename: Utf8Bytes::from_static("mkv-cover.png"),
    }),
    "{report:?}"
  );
  assert!(
    !lines
      .iter()
      .any(|line| matches!(line, Uncarried::DispositionAdded { .. })),
    "an image Matroska attaches reads as an attached picture: {report:?}"
  );
  assert!(
    lines.contains(&Uncarried::Attachment {
      track: TrackIndex::new(2)
    }),
    "{report:?}"
  );

  // The audio track's flags, and a cover's own in place of its
  // picture's: the flag it gains is reported too.
  let (mut table, _, _) = read_source(&source);
  let cover = table.remove(1).with_disposition(TrackDisposition::DEFAULT);
  table.insert(1, cover);
  let audio = table.remove(0).with_disposition(TrackDisposition::DEFAULT);
  table.insert(0, audio);
  let report = open("mp3", table, &[]).expect("the table opens");
  for line in [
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

  // A chapter whose id is not its place, and one between two
  // milliseconds.
  let samples = Timebase::new(1, core::num::NonZeroI32::new(44_100).expect("not zero"));
  let chapters = [
    Chapter::<Ffmpeg>::new(7, millis(), ms(0), ms(500)),
    Chapter::<Ffmpeg>::new(
      1,
      samples,
      Timestamp::new(22_051, samples),
      Timestamp::new(44_100, samples),
    ),
  ];
  let report = open("mp3", read_source(&source).0, &chapters).expect("the table opens");
  for line in [
    Uncarried::ChapterId { chapter: 0, id: 7 },
    Uncarried::ChapterSpan { chapter: 1 },
  ] {
    assert!(report.uncarried().contains(&line), "{line:?}: {report:?}");
  }
  assert!(
    !report
      .uncarried()
      .contains(&Uncarried::ChapterSpan { chapter: 0 }),
    "control: a chapter on the millisecond is kept as it is: {report:?}"
  );

  // `mp2` holds no chapter.
  let (table, _, _) = read_source(&mp2(&corpus));
  let report = open("mp2", table, &chapters).expect("the table opens");
  for chapter in 0..2 {
    assert!(
      report.uncarried().contains(&Uncarried::Chapter { chapter }),
      "{report:?}"
    );
  }

  // Refused.
  let mut table = read_source(&source).0;
  table[0].set_language(Some(Utf8Bytes::from_static("e\0ng")));
  let refused = open("mp3", table, &[]);
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::TextWithNul { track, .. }) if track.get() == 0
    ),
    "{refused:?}"
  );
  for (chapter, name) in [
    (
      Chapter::<Ffmpeg>::new(0, millis(), ms(1000), ms(500)),
      "backwards",
    ),
    (
      Chapter::<Ffmpeg>::new(0, millis(), ms(-1), ms(500)),
      "before zero",
    ),
  ] {
    let refused = open("mp3", read_source(&source).0, &[chapter]);
    assert!(
      matches!(refused, Err(MuxOpenError::ChapterSpan { chapter: 0 })),
      "{name}: {refused:?}"
    );
  }
  let titled = Chapter::<Ffmpeg>::new(0, millis(), ms(0), ms(500))
    .with_title(Some(Utf8Bytes::from_static("a\0b")));
  let refused = open("mp3", read_source(&source).0, &[titled]);
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::ChapterTitleWithNul { chapter: 0 })
    ),
    "{refused:?}"
  );
  let mut table = read_source(&source).0;
  table.push(video(&corpus).0);
  let refused = open("mp3", table, &[]);
  assert!(
    matches!(
      refused,
      Err(MuxOpenError::CodecNotCarried { track, codec })
        if track.get() == 3 && codec == CodecId::MPEG4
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

/// **M9 — a packet the table does not take is refused by name, handed
/// back, and a sink that failed takes no more.** A packet on the cover's
/// track, on a track past the table, of no decode time, and a video, a
/// subtitle and a data packet: each refused by the face's own rule and
/// handed back whole, the report the open's. A
/// sink that fails a write: the fault names it, every later write and the
/// finish are refused, nothing reaching the sink.
///
/// Control: the same packets on the audio track, timed, are written.
#[test]
fn m9_a_packet_the_table_does_not_take_is_refused_by_name() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let lame = lame_mp3(&corpus);
  let (table, chapters, audio) = read_source(&lame);
  let (mut muxer, opened) = FfmpegOwnedMuxer::open(
    Cursor::new(Vec::new()),
    ContainerName::new("mp3"),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open");
  assert!(format!("{muxer:?}").contains("MpegMuxer"), "{muxer:?}");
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
  let (_, packets) = video(&corpus);
  let (_, p) = packets[0].clone().into_parts();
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
  assert_eq!(muxer.container().as_str(), "mp3");
  // Control: the packets on their own track, timed, are written.
  for packet in audio.iter().cloned() {
    muxer
      .write_audio(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("written");
  }
  muxer.finish().expect("finished");

  /// A sink that takes `room` bytes, then fails.
  struct Full {
    bytes: Cursor<Vec<u8>>,
    room: usize,
  }
  impl Write for Full {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
      if self.bytes.get_ref().len() + bytes.len() > self.room {
        return Err(io::Error::new(io::ErrorKind::StorageFull, "full"));
      }
      self.bytes.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
      Ok(())
    }
  }
  impl Seek for Full {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
      self.bytes.seek(to)
    }
  }
  let (table, _, audio) = read_source(&lame);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    Full {
      bytes: Cursor::new(Vec::new()),
      room: 4096,
    },
    ContainerName::new("mp3"),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("the head fits");
  let mut packets = audio.into_iter();
  let fault = loop {
    let packet = packets.next().expect("the sink fills before the end");
    match muxer.write_audio(packet) {
      Ok(()) => {}
      Err(MuxError::Fault(fault)) => break fault,
      Err(other) => panic!("{:?}", other.map_packet(drop)),
    }
  };
  assert!(
    matches!(fault.error(), Some(OutputError::Sink(error)) if error.kind() == io::ErrorKind::StorageFull),
    "{fault:?}"
  );
  let after = muxer
    .write_audio(packets.next().expect("a packet after"))
    .map_err(|error| error.map_packet(drop));
  assert!(
    matches!(
      after,
      Err(MuxError::Backend {
        refusal: FfmpegMuxRefusal::OutputFailed,
        ..
      })
    ),
    "{after:?}"
  );
  let fault = muxer.finish_into_sink().map(drop).expect_err("refused");
  assert_eq!(fault.refusal(), Some(FfmpegMuxRefusal::OutputFailed));
}

/// A frame's time and duration at the nearest millisecond, and its trim.
type InMillis = (Option<i64>, Option<i64>, Option<(u32, u32)>);

fn ms_of(instant: Instant) -> i64 {
  // seconds `n / d`, at the nearest millisecond, half up.
  let Instant(n, d) = instant;
  i64::try_from((2 * n * 1000 + d).div_euclid(2 * d)).expect("a time")
}

/// Writes `source`'s MP3 into `mp3` at `target` with every time and
/// duration counted in milliseconds — the nearest, as libavformat counts
/// a time into a stream's time base — each frame `nudges` names moved by
/// its milliseconds: the report, and each frame's times as written.
fn write_in_millis(
  source: &Path,
  target: &Path,
  nudges: &[(usize, i64)],
) -> (MuxReport, Vec<InMillis>) {
  let nudges: Vec<_> = nudges.iter().map(|&(at, by)| (at, by, 0)).collect();
  write_in(source, target, millis(), &nudges)
}

/// [`write_in_millis`] in ticks of `clock`, each frame `nudges` names
/// `(frame, start, duration)` with its time moved by `start` ticks and
/// its duration by `duration`: the report, and each frame's times as
/// written, in those ticks.
fn write_in(
  source: &Path,
  target: &Path,
  clock: Timebase,
  nudges: &[(usize, i64, i64)],
) -> (MuxReport, Vec<InMillis>) {
  write_trimmed(source, target, clock, nudges, None)
}

/// [`write_in`], into the container `target`'s extension names, frame
/// `trim_at.0` given skip-samples side data that skips
/// none and discards `trim_at.1` of its samples, in place of any it had.
fn write_trimmed(
  source: &Path,
  target: &Path,
  clock: Timebase,
  nudges: &[(usize, i64, i64)],
  trim_at: Option<(usize, u32)>,
) -> (MuxReport, Vec<InMillis>) {
  use mediaencode::mediaspine::mediatime::Rounding;
  let (table, _, audio) = read_source(source);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new(
      target
        .extension()
        .and_then(|ext| ext.to_str())
        .expect("a container"),
    ),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let mut written = Vec::new();
  for (nth, packet) in audio.into_iter().enumerate() {
    let (track, p) = packet.into_parts();
    let (by, stretched) = nudges
      .iter()
      .find(|&&(at, ..)| at == nth)
      .map_or((0, 0), |&(_, by, stretched)| (by, stretched));
    let in_ticks = |time: Option<Timestamp>, by: i64| {
      time.map(|time| {
        let ticks = time
          .checked_rescale_with(clock, Rounding::Nearest)
          .expect("a tick");
        Timestamp::new(ticks.pts() + by, clock)
      })
    };
    let (pts, dts, duration) = (
      in_ticks(p.pts(), by),
      in_ticks(p.dts(), by),
      in_ticks(p.duration(), stretched),
    );
    let trim = p
      .extra()
      .side_data()
      .iter()
      .find(|entry| entry.kind() == skip)
      .map(|entry| {
        let data = entry.data();
        (
          u32::from_le_bytes(data[0..4].try_into().expect("four bytes")),
          u32::from_le_bytes(data[4..8].try_into().expect("four bytes")),
        )
      });
    let flags = p.flags();
    let (data, mut extra) = p.into_parts();
    let trim = match trim_at {
      Some((at, discard)) if at == nth => {
        let mut bytes = [0u8; 10];
        bytes[4..8].copy_from_slice(&discard.to_le_bytes());
        let mut sides: Vec<_> = extra
          .side_data()
          .iter()
          .filter(|entry| entry.kind() != skip)
          .cloned()
          .collect();
        sides.push(mediaio_ffmpeg::extras::SideDataEntry::new(
          skip,
          FfmpegBytes::try_copy_from_slice(&bytes).expect("a copy"),
        ));
        extra.set_side_data(sides);
        Some((0, discard))
      }
      _ => trim,
    };
    written.push((pts.map(|t| t.pts()), duration.map(|t| t.pts()), trim));
    let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags);
    muxer
      .write_audio(AudioTrackPacket::new(track, p))
      .unwrap_or_else(|error| panic!("{:?}", error.map_packet(drop)));
  }
  let (_, report) = muxer.finish_into_sink().expect("finished");
  (report, written)
}

/// The move of frame `nth` of `written`, a stream of 1152 samples a
/// frame from zero at 44.1 kHz: its time's nearest sample — half away
/// from zero — less the samples before it.
fn moved_from(written: &[InMillis], nth: usize) -> i64 {
  moved_in(written, nth, 1000)
}

/// [`moved_from`] of times in ticks of `1/per_second`.
fn moved_in(written: &[InMillis], nth: usize, per_second: i64) -> i64 {
  nearest_sample(written[nth].0.expect("a time"), per_second)
    - 1152 * i64::try_from(nth).expect("a place")
}

/// `ticks` of `1/per_second` at the nearest sample of 44.1 kHz, half away
/// from zero.
fn nearest_sample(ticks: i64, per_second: i64) -> i64 {
  (2 * ticks * 44_100 + per_second * ticks.signum()) / (2 * per_second)
}

/// The moves of times reported ([`Uncarried::TimesMoved`]), each in
/// samples of 44.1 kHz.
fn moves(report: &MuxReport) -> Vec<i64> {
  report
    .uncarried()
    .iter()
    .filter_map(|line| match line {
      Uncarried::TimesMoved { track, largest } => {
        assert_eq!(track.get(), 0);
        assert_eq!(
          largest.timebase(),
          Timebase::new(1, core::num::NonZeroI32::new(44_100).expect("a rate"))
        );
        Some(largest.pts())
      }
      _ => None,
    })
    .collect()
}

/// **M10 — a millisecond clock over 44.1 kHz MP3 is written by the
/// samples, and reads back in its own milliseconds.** LAME's MP3, its
/// every time and duration counted in milliseconds — a tick no sample
/// lands on, 1152 samples lasting 26.12 ms: each frame's time agrees
/// with the samples before it at the millisecond, so nothing is reported,
/// and FFmpeg's demuxer reads every frame's time and duration back in the
/// same millisecond as written, the trims as stated.
///
/// Controls: one frame 3 or 2 ms late or early — more than a tick of the
/// track's clock off its place, a time MPEG audio cannot state — reported
/// by name ([`Rewrite::Timeline`]); one a millisecond off, within a tick,
/// reported as a move ([`Uncarried::TimesMoved`]) with its sample's
/// distance from the count, the furthest of two kept whichever comes
/// first, the first of two as far, before or after a frame off its place, the frames written as
/// they are; the law's own judge, a millisecond off, caught. And a
/// source of FFmpeg's own whose
/// times FFmpeg's MP3 reader does not read back: LAME's MP3 encoded into
/// Matroska, its first frame at -25 ms — before zero, by the encoder's
/// delay — which the MP3 reader reads at zero, its delay a skip:
/// reported ([`Rewrite::Timeline`]); and FFmpeg's MP2 encoder's first
/// packet, 481 samples before zero, which `mp2` has no place for:
/// reported, FFmpeg reading the copy's first frame at zero — the
/// encoder's raw file, its first frame at zero, the control.
#[test]
fn m10_a_millisecond_clock_over_44100_is_written_by_the_samples() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = m10_source(&corpus);
  let copy = at(&corpus, "m10.mp3");
  let (report, written) = write_in_millis(&source, &copy, &[]);
  assert!(report.is_empty(), "{report:?}");
  let read: Vec<InMillis> = ffmpeg_reads(&copy)
    .frames
    .iter()
    .map(|frame| (frame.pts.map(ms_of), frame.duration.map(ms_of), frame.trim))
    .collect();
  assert_eq!(read, written, "read back in the milliseconds written");
  assert!(written.len() > 40, "the premise: a stream of frames");
  assert!(
    written
      .iter()
      .any(|(pts, ..)| pts.is_some_and(|ms| ms * 44_100 % 1000 != 0)),
    "the premise: a millisecond no sample lands on"
  );
  assert!(written[0].2.is_some(), "the premise: the encoder's delay");

  // The judge's control: one frame's time a millisecond off.
  let mut off = written.clone();
  off[7].0 = off[7].0.map(|ms| ms + 1);
  assert_ne!(read, off, "the judge catches a millisecond");

  // Controls: a frame 3 or 2 ms late or early — more than a tick from
  // its place — reported, by name, as off its place.
  for by in [3, -3, 2, -2] {
    let (report, _) = write_in_millis(&source, &at(&corpus, &format!("m10-{by}.mp3")), &[(12, by)]);
    assert_eq!(rewrites(&report), [Rewrite::Timeline], "{by}: {report:?}");
    assert_eq!(moves(&report), [], "{by}: {report:?}");
  }
  // A millisecond late or early — the tick the samples do not round to,
  // as FFmpeg's stream copy rounds one — a move, as Ogg's: reported by
  // name, its sample furthest from the count, not as off its place.
  for by in [1, -1] {
    let (report, written) =
      write_in_millis(&source, &at(&corpus, &format!("m10-{by}.mp3")), &[(12, by)]);
    assert_eq!(rewrites(&report), [], "{by}: {report:?}");
    assert_eq!(
      moves(&report),
      [moved_from(&written, 12)],
      "{by}: {report:?}"
    );
  }
  // The furthest move kept, whichever comes first: of frames 12 and 20,
  // one a millisecond late and the other one early, the furthest from
  // its count is frame 12 early and frame 20 early.
  let control = std::fs::read(&copy).expect("the copy");
  let (_, nudged) = write_in_millis(&source, &at(&corpus, "m10-two.mp3"), &[(12, 1), (20, -1)]);
  let (later_12, earlier_20) = (moved_from(&nudged, 12), moved_from(&nudged, 20));
  let (_, nudged) = write_in_millis(&source, &at(&corpus, "m10-two.mp3"), &[(12, -1), (20, 1)]);
  let (earlier_12, later_20) = (moved_from(&nudged, 12), moved_from(&nudged, 20));
  assert!(
    earlier_12.unsigned_abs() > later_20.unsigned_abs()
      && earlier_20.unsigned_abs() > later_12.unsigned_abs(),
    "the premise: frame 12 {earlier_12} {later_12}, frame 20 {earlier_20} {later_20}"
  );
  // Two as far, a frame a millisecond late and a later one a millisecond
  // early: the first kept, whichever way it went.
  for (name, nudges) in [
    ("m10-tied", [(4, 1), (37, -1)]),
    ("m10-tied-swapped", [(4, -1), (45, 1)]),
  ] {
    let (report, written) = write_in_millis(&source, &at(&corpus, &format!("{name}.mp3")), &nudges);
    let (first, later) = (
      moved_from(&written, nudges[0].0),
      moved_from(&written, nudges[1].0),
    );
    assert!(
      first == -later && first != 0,
      "the premise: {name} {first} {later}"
    );
    assert_eq!(moves(&report), [first], "{name}: {report:?}");
  }
  // Then, with a frame off its place before or after them — further than
  // a tick, reported as such — the moves of the others still reported.
  for (name, nudges, rewritten, furthest) in [
    ("m10-far-first", vec![(12, -1), (20, 1)], vec![], earlier_12),
    ("m10-far-last", vec![(12, 1), (20, -1)], vec![], earlier_20),
    (
      "m10-off-then-moved",
      vec![(5, -5), (12, 1)],
      vec![Rewrite::Timeline],
      later_12,
    ),
    (
      "m10-moved-then-off",
      vec![(12, -1), (30, 5)],
      vec![Rewrite::Timeline],
      earlier_12,
    ),
  ] {
    let copy = at(&corpus, &format!("{name}.mp3"));
    let (report, _) = write_in_millis(&source, &copy, &nudges);
    assert_eq!(rewrites(&report), rewritten, "{name}: {report:?}");
    assert_eq!(moves(&report), [furthest], "{name}: {report:?}");
    assert!(
      std::fs::read(&copy).expect("the copy") == control,
      "{name}: the frames written as they are"
    );
  }

  // Control, of FFmpeg's own: MP3 encoded into Matroska, read from -25 ms.
  let mkv = at(&corpus, "m10-encoded.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.21",
    "-c:a",
    "libmp3lame",
    text(&mkv),
  ]);
  let from_mkv = ffmpeg_reads(&mkv);
  assert_eq!(
    from_mkv.frames[0].pts.map(ms_of),
    Some(-25),
    "the premise: the first frame before zero"
  );
  let report = remux(
    &mkv,
    "mp3",
    &at(&corpus, "m10-encoded.mp3"),
    &Wiring::default(),
  );
  assert_eq!(rewrites(&report), [Rewrite::Timeline], "{report:?}");

  // FFmpeg's MP2 encoder puts its first packet 481 samples before zero,
  // which Matroska keeps (-10 ms): `mp2` has no place for a delay, FFmpeg
  // reads the copy's first frame at zero, and the time is reported.
  let mkv = at(&corpus, "m10-mp2.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=550:sample_rate=48000:duration=0.9",
    "-c:a",
    "mp2",
    "-b:a",
    "192k",
    text(&mkv),
  ]);
  assert_eq!(
    ffmpeg_reads(&mkv).frames[0].pts.map(ms_of),
    Some(-10),
    "the premise: the encoder's first packet before zero"
  );
  let copy = at(&corpus, "m10-mp2.mp2");
  let report = remux(&mkv, "mp2", &copy, &Wiring::default());
  // And the end trim its last packet states, which `mp2` holds no more
  // than the delay: its duration, and its side data.
  assert_eq!(
    rewrites(&report),
    [Rewrite::Timeline, Rewrite::Durations],
    "{report:?}"
  );
  assert_eq!(ffmpeg_reads(&copy).frames[0].pts.map(ms_of), Some(0));
  // The encoder's packets as it hands them, no side data: its raw file's
  // frames, each 481 samples earlier (`mpegaudioenc.c` 784) — reported,
  // and read back from zero.
  let raw = mp2(&corpus);
  let early = at(&corpus, "m10-early.mp2");
  let report = remux(
    &raw,
    "mp2",
    &early,
    &Wiring {
      times: Some(Box::new(|pts: Option<Timestamp>| {
        pts.map(|pts| {
          let base = pts.timebase();
          let ticks = 481 * i64::from(base.den().get()) / (i64::from(base.num()) * 48_000);
          Timestamp::new(pts.pts() - ticks, base)
        })
      })),
      ..Wiring::default()
    },
  );
  assert_eq!(rewrites(&report), [Rewrite::Timeline], "{report:?}");
  assert_eq!(ffmpeg_reads(&early).frames[0].pts.map(ms_of), Some(0));
  // Control: the raw file's own times — the first frame at zero —
  // nothing reported.
  assert_eq!(ffmpeg_reads(&raw).frames[0].pts.map(ms_of), Some(0));
  let report = remux(&raw, "mp2", &at(&corpus, "m10-raw.mp2"), &Wiring::default());
  assert_eq!(rewrites(&report), [], "{report:?}");
}

/// A sink the test keeps a hand on: what it holds is read after the
/// muxer, and the sink with it, is gone.
#[derive(Debug, Clone, Default)]
struct Kept(Arc<Mutex<Cursor<Vec<u8>>>>);

impl Kept {
  fn bytes(&self) -> Vec<u8> {
    self.0.lock().expect("the lock").get_ref().clone()
  }
}

impl Write for Kept {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    self.0.lock().expect("the lock").write(bytes)
  }
  fn flush(&mut self) -> io::Result<()> {
    Ok(())
  }
}

impl Seek for Kept {
  fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
    self.0.lock().expect("the lock").seek(to)
  }
}

/// **M11 — a stream of no frame is refused at `finish`, the sink left
/// with what the open wrote.** LAME's MP3 table, its cover and chapters
/// among it, opened into `mp3` and finished with no packet: refused by
/// name ([`MpegRule::NothingWritten`]), as Ogg's road refuses its own
/// (O6), and the sink holds the tag the open wrote — every byte of it —
/// and nothing after.
///
/// Control: three frames written — `finish` answers, and FFmpeg opens
/// the file and reads them.
#[test]
fn m11_a_stream_of_no_frame_is_refused_at_finish() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = lame_mp3(&corpus);
  let kept = Kept::default();
  let (table, chapters, _) = read_source(&source);
  let (muxer, _) = FfmpegOwnedMuxer::open(
    kept.clone(),
    ContainerName::new("mp3"),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open");
  let opened = kept.bytes();
  assert!(
    opened.starts_with(b"ID3"),
    "the premise: the open wrote the tag"
  );
  let fault = muxer.finish_into_sink().expect_err("refused");
  assert!(
    matches!(
      fault.refusal(),
      Some(FfmpegMuxRefusal::Mpeg {
        track,
        rule: MpegRule::NothingWritten
      }) if track.get() == 0
    ),
    "{fault:?}"
  );
  assert_eq!(kept.bytes(), opened, "the sink holds what the open wrote");

  // Control: one frame, and `finish` answers.
  let (table, chapters, audio) = read_source(&source);
  let one = at(&corpus, "m11-three.mp3");
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(&one).expect("create"),
    ContainerName::new("mp3"),
    table,
    &chapters,
    PacketLimits::default(),
  )
  .expect("open");
  for frame in audio.into_iter().take(3) {
    muxer
      .write_audio(frame)
      .unwrap_or_else(|error| panic!("{:?}", error.map_packet(drop)));
  }
  muxer.finish_into_sink().expect("finished");
  assert_eq!(ffmpeg_reads(&one).frames.len(), 3);
}

/// **M12 — a stream FFmpeg numbers otherwise than the table is reported**,
/// as the Ogg road reports its own (O8): the table's cover first and the
/// audio second, which FFmpeg's reader numbers audio first, the cover
/// after — each reported ([`Uncarried::StreamOrder`]) with the number
/// FFmpeg reads it by, and FFmpeg indeed reads them so.
///
/// Control: the table in FFmpeg's order — nothing of the kind reported.
#[test]
fn m12_a_stream_ffmpeg_numbers_otherwise_is_reported() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = lame_mp3(&corpus);
  let orders = |report: &MuxReport| -> Vec<(usize, usize)> {
    report
      .uncarried()
      .iter()
      .filter_map(|line| match line {
        Uncarried::StreamOrder { track, read_as } => Some((track.get(), *read_as)),
        _ => None,
      })
      .collect()
  };
  let written = |name: &str, swap: bool| {
    let (mut table, _, audio) = read_source(&source);
    assert_eq!(
      table.iter().map(|row| row.kind()).collect::<Vec<_>>(),
      [TrackKind::Audio, TrackKind::Attachment],
      "the premise: audio, then the cover"
    );
    if swap {
      table.swap(0, 1);
    }
    let path = at(&corpus, name);
    let (mut muxer, opened) = FfmpegOwnedMuxer::open(
      File::create(&path).expect("create"),
      ContainerName::new("mp3"),
      table,
      &[],
      PacketLimits::default(),
    )
    .expect("open");
    for packet in audio {
      let (_, p) = packet.into_parts();
      let track = TrackIndex::new(usize::from(swap));
      muxer
        .write_audio(AudioTrackPacket::new(track, p))
        .unwrap_or_else(|error| panic!("{:?}", error.map_packet(drop)));
    }
    let (_, report) = muxer.finish_into_sink().expect("finished");
    assert_eq!(orders(&opened), orders(&report), "reported at open");
    let demuxer = FfmpegOwnedDemuxer::open(&path).expect("FFmpeg opens it");
    let kinds: Vec<TrackKind> = demuxer.tracks().iter().map(|row| row.kind()).collect();
    (orders(&report), kinds)
  };
  let (reported, kinds) = written("m12.mp3", true);
  assert_eq!(kinds, [TrackKind::Audio, TrackKind::Attachment]);
  assert_eq!(reported, [(1, 0), (0, 1)]);
  let (reported, kinds) = written("m12-control.mp3", false);
  assert_eq!(kinds, [TrackKind::Audio, TrackKind::Attachment]);
  assert_eq!(reported, []);
}

/// The kinds of coded side data FFmpeg's demuxer hands the application of
/// each of `path`'s streams.
fn coded_kinds(path: &Path) -> Vec<Vec<i32>> {
  let demuxer = FfmpegOwnedDemuxer::open(path).expect("FFmpeg's demuxer opens it");
  demuxer
    .tracks()
    .iter()
    .map(|row| {
      row
        .extra()
        .ticket()
        .coded_side_data()
        .iter()
        .map(|entry| entry.kind())
        .collect()
    })
    .collect()
}

/// **M13 — a track's replay gain is not written, and reported by name.**
/// LAME's MP3 whose tags state a track gain and peak, which FFmpeg's
/// reader hands over as the track's coded side data (`AV_PKT_DATA_REPLAYGAIN`):
/// into `mp3`, the copy holds none — FFmpeg reads none back — and the
/// report says so once ([`Uncarried::CodedSideData`],
/// [`CodedSideDataReadBack::Lost`]).
///
/// Controls: the same stream of no gain — nothing of the kind declared,
/// nothing reported; its gain declared twice — one line, once a kind.
#[test]
fn m13_replay_gain_is_reported_not_written() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let gain = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_REPLAYGAIN as i32;
  let lines = |report: &MuxReport| -> Vec<(usize, i32, CodedSideDataReadBack)> {
    report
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
      .collect()
  };
  for gained in [true, false] {
    let source = at(&corpus, &format!("m13-{gained}-source.mp3"));
    let mut args = vec![
      "-f",
      "lavfi",
      "-i",
      "sine=frequency=330:sample_rate=44100:duration=0.6",
      "-c:a",
      "libmp3lame",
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
    assert_eq!(
      coded_kinds(&source)[0].contains(&gain),
      gained,
      "the premise: the source's gain"
    );
    let copy = at(&corpus, &format!("m13-{gained}.mp3"));
    let report = remux(&source, "mp3", &copy, &Wiring::default());
    assert!(!coded_kinds(&copy)[0].contains(&gain), "no gain written");
    let expected = if gained {
      vec![(0, gain, CodedSideDataReadBack::Lost)]
    } else {
      vec![]
    };
    assert_eq!(lines(&report), expected, "{gained}: {report:?}");
  }

  // The gain declared twice, as an `AVCodecParameters` may hold it: one
  // line, once a kind.
  let source = at(&corpus, "m13-true-source.mp3");
  let (mut table, _, audio) = read_source(&source);
  let index = table[0].side_data().stream_index();
  let mut parameters = table[0].side_data().rebuild().expect("the parameters");
  // `av_packet_side_data_new` replaces an entry of a kind already held,
  // so the second is laid by hand: the array grown by one, the entries
  // moved over, a gain of eight zero bytes appended.
  // SAFETY: `parameters` owns its `AVCodecParameters` and its array of
  // coded side data, each allocated by libavutil; the new array and the
  // new entry's bytes are libavutil's too, so the parameters' own free
  // frees them, and the old array — its entries moved — is freed here.
  unsafe {
    use ffmpeg_next::ffi::{AVPacketSideData, AVPacketSideDataType, av_free, av_mallocz};
    let par = parameters.as_mut_ptr();
    let n = usize::try_from((*par).nb_coded_side_data).expect("a count");
    let array = av_mallocz((n + 1) * size_of::<AVPacketSideData>()).cast::<AVPacketSideData>();
    assert!(!array.is_null(), "the array");
    core::ptr::copy_nonoverlapping((*par).coded_side_data, array, n);
    let data = av_mallocz(8).cast::<u8>();
    assert!(!data.is_null(), "the bytes");
    array.add(n).write(AVPacketSideData {
      data,
      size: 8,
      type_: AVPacketSideDataType::AV_PKT_DATA_REPLAYGAIN,
    });
    av_free((*par).coded_side_data.cast());
    (*par).coded_side_data = array;
    (*par).nb_coded_side_data += 1;
  }
  *table[0].side_data_mut() =
    CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
  let declared: Vec<i32> = table[0]
    .side_data()
    .coded_side_data()
    .iter()
    .map(|entry| entry.kind())
    .filter(|&kind| kind == gain)
    .collect();
  assert_eq!(declared, [gain, gain], "the premise: declared twice");
  let report = written_mp3(table, audio, &at(&corpus, "m13-twice.mp3"));
  assert_eq!(
    lines(&report),
    [(0, gain, CodedSideDataReadBack::Lost)],
    "{report:?}"
  );
}

/// One packet's duration and side data, edited before its write.
type Edit<'a> =
  &'a dyn Fn(usize, &mut Option<Timestamp>, &mut Vec<mediaio_ffmpeg::extras::SideDataEntry>);

/// Writes `source` into `mp3` at `target`, each packet edited by `edit`:
/// the report.
fn write_edited(source: &Path, target: &Path, edit: Edit<'_>) -> MuxReport {
  let (table, _, audio) = read_source(source);
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new("mp3"),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for (nth, packet) in audio.into_iter().enumerate() {
    let (track, p) = packet.into_parts();
    let (pts, dts, mut duration, flags) = (p.pts(), p.dts(), p.duration(), p.flags());
    let (data, mut extra) = p.into_parts();
    let mut sides = extra.side_data().to_vec();
    edit(nth, &mut duration, &mut sides);
    extra.set_side_data(sides);
    let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(pts)
      .with_dts(dts)
      .with_duration(duration)
      .with_flags(flags);
    muxer
      .write_audio(AudioTrackPacket::new(track, p))
      .unwrap_or_else(|error| panic!("{:?}", error.map_packet(drop)));
  }
  muxer.finish_into_sink().expect("finished").1
}

/// **M14 — what MPEG audio does not keep of a packet is reported by
/// name, once.** LAME's MP3 into `mp3`, one packet at a time edited:
///
/// - a duration 3 ms longer than its frame's samples — the frame is read
///   back lasting its samples: [`Rewrite::Durations`];
/// - a skip on a packet after the first, and a discard on one before the
///   last — neither held, the LAME tag's delay and padding the first's
///   and the last's: skip-samples side data, [`Uncarried::SideData`];
/// - another kind of side data, on two packets — not written: its kind,
///   once.
///
/// Control: the stream unedited — none of those lines; and each edit's
/// own, which reports its own line and no other's.
#[test]
fn m14_what_a_packet_states_and_mpeg_does_not_keep_is_reported() {
  use mediaio_ffmpeg::extras::SideDataEntry;
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = lame_mp3(&corpus);
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let other = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_STRINGS_METADATA as i32;
  let entry = |kind: i32, bytes: &[u8]| {
    SideDataEntry::new(
      kind,
      FfmpegBytes::try_copy_from_slice(bytes).expect("a copy"),
    )
  };
  let trim = |skip_samples: u32, discard: u32| {
    let mut bytes = [0u8; 10];
    bytes[0..4].copy_from_slice(&skip_samples.to_le_bytes());
    bytes[4..8].copy_from_slice(&discard.to_le_bytes());
    bytes
  };
  // Each line of the report a packet's edit may add.
  let added = |report: &MuxReport| -> Vec<String> {
    report
      .uncarried()
      .iter()
      .filter_map(|line| match line {
        Uncarried::Rewritten { rewrite, .. } => Some(format!("{rewrite:?}")),
        Uncarried::SideData { kind, fate, .. } => Some(format!("side data {kind} {fate:?}")),
        _ => None,
      })
      .collect()
  };

  let plain = write_edited(&source, &at(&corpus, "m14.mp3"), &|_, _, _| {});
  assert_eq!(added(&plain), Vec::<String>::new(), "{plain:?}");

  let longer = at(&corpus, "m14-longer.mp3");
  let report = write_edited(&source, &longer, &|nth, duration, _| {
    if nth == 5 {
      *duration = duration.map(|d| {
        let ticks =
          3 * i64::from(d.timebase().den().get()) / (1000 * i64::from(d.timebase().num()));
        Timestamp::new(d.pts() + ticks, d.timebase())
      });
    }
  });
  assert_eq!(added(&report), ["Durations"], "{report:?}");
  let (before, after) = (ffmpeg_reads(&source), ffmpeg_reads(&longer));
  assert_eq!(
    after.frames[5].duration, before.frames[5].duration,
    "read back lasting its samples"
  );

  let report = write_edited(&source, &at(&corpus, "m14-skip.mp3"), &|nth, _, sides| {
    if nth == 5 {
      sides.push(entry(skip, &trim(100, 0)));
    }
  });
  assert_eq!(
    added(&report),
    [format!("side data {skip} Dropped")],
    "{report:?}"
  );

  let report = write_edited(
    &source,
    &at(&corpus, "m14-discard.mp3"),
    &|nth, _, sides| {
      if nth == 5 {
        sides.push(entry(skip, &trim(0, 100)));
      }
    },
  );
  assert_eq!(
    added(&report),
    [format!("side data {skip} Dropped")],
    "{report:?}"
  );

  let report = write_edited(&source, &at(&corpus, "m14-other.mp3"), &|nth, _, sides| {
    if nth == 5 || nth == 6 {
      sides.push(entry(other, b"key\0value\0"));
    }
  });
  assert_eq!(
    added(&report),
    [format!("side data {other} Dropped")],
    "{report:?}"
  );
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

/// **M15 — a table the MPEG audio road cannot open is refused by name,
/// and nothing is written.** Over an MP2 stream's one track: described as
/// data while its ticket is audio ([`MuxOpenError::MediaTypeMismatch`]);
/// of a kind no backend named ([`MuxOpenError::UnknownTrackKind`]); and
/// its ticket's sample rate 0, or past what a clock of 32-bit terms
/// counts — its parameters' `int` negative —
/// ([`MuxOpenError::ConfigurationInvalid`]).
///
/// Control: the table as read opens.
#[test]
fn m15_a_table_mpeg_cannot_open_is_refused_by_name() {
  use mediaencode::mediaspine::demuxer::{DataTrackParams, TrackParams, UnknownTrackParams};
  let Some(corpus) = Corpus::new() else { return };
  if !tools("mp2") {
    return;
  }
  let source = mp2(&corpus);
  let open = |name: &str, change: &dyn Fn(&mut Table)| {
    let (mut table, _, _) = read_source(&source);
    change(&mut table);
    let target = at(&corpus, name);
    let opened = FfmpegOwnedMuxer::open(
      File::create(&target).expect("create"),
      ContainerName::new("mp2"),
      table,
      &[],
      PacketLimits::default(),
    )
    .map(drop);
    (opened, std::fs::metadata(&target).expect("the file").len())
  };
  // The ticket's sample rate set to `rate`.
  let rated = |rate: i32| {
    move |table: &mut Table| {
      let index = table[0].side_data().stream_index();
      let mut parameters = table[0].side_data().rebuild().expect("the parameters");
      // SAFETY: `parameters` owns its `AVCodecParameters`, live for the
      // write; `sample_rate` is a plain integer field.
      unsafe {
        (*parameters.as_mut_ptr()).sample_rate = rate;
      }
      *table[0].side_data_mut() =
        CodecTicket::mirror(&parameters, index, usize::MAX).expect("the ticket");
    }
  };

  let (opened, _) = open("m15.mp2", &|_| {});
  opened.expect("the table as read opens");

  let (refused, bytes) = open("m15-data.mp2", &|table| {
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

  let (refused, bytes) = open("m15-unknown.mp2", &|table| {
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

  for rate in [0, -1] {
    let (refused, bytes) = open(&format!("m15-rate{rate}.mp2"), &rated(rate));
    assert!(
      matches!(
        refused,
        Err(MuxOpenError::ConfigurationInvalid { track, .. }) if track.get() == 0
      ),
      "{rate}: {refused:?}"
    );
    assert_eq!(bytes, 0, "nothing written");
  }
}

/// What a child of M16 did, the `fail_at`th allocation the muxer asked
/// for failed: the call that answered it by name — `open`, `write` or
/// `finish` — or `none`; and the allocations counted by the end of the
/// open, of the writes and of the finish. A packet refused is written
/// again, as it was handed back; a whole stream is read back by FFmpeg's
/// demuxer as the source's.
// The refusal hands the packet back: an error as large as the packet.
#[allow(clippy::result_large_err)]
fn oom_child(
  source: &Path,
  container: &str,
  target: &Path,
  fail_at: u64,
  sides: usize,
) -> (&'static str, [u64; 3]) {
  let (table, chapters, audio) = read_source(source);
  let audio: Vec<_> = audio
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
          MuxOpenError::Mpeg {
            rule: MpegOpenRule::OutOfMemory { .. },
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
  for packet in audio {
    let mut packet = packet;
    loop {
      match armed(|| muxer.write_audio(packet)) {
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
  ffmpeg_reads_as_source(&ffmpeg_reads(source), &ffmpeg_reads(target))
    .expect("FFmpeg reads the source");
  (phase, [opened, wrote, SEEN.get()])
}

/// Kinds of packet side data no MPEG audio stream holds, each reported
/// once: past the report's room a packet's lines ask for more. New
/// extradata, a parameter change and skip-samples left out — each a
/// rule of its own.
const SIDE_KINDS: [i32; 24] = [
  3, 4, 5, 6, 7, 8, 9, 10, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27,
];

/// `packet` with one more entry of side data, of `kind`.
fn side_data_added(
  packet: AudioTrackPacket<Ffmpeg, FfmpegBytes>,
  kind: i32,
) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  let entry = mediaio_ffmpeg::extras::SideDataEntry::new(
    kind,
    FfmpegBytes::try_copy_from_slice(&[0; 8]).expect("a copy"),
  );
  let (track, p) = packet.into_parts();
  let (pts, dts, duration, flags) = (p.pts(), p.dts(), p.duration(), p.flags());
  let (data, mut extra) = p.into_parts();
  let mut sides = extra.side_data().to_vec();
  sides.push(entry);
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

/// Every allocation the muxer asks for of `source` remuxed into
/// `container`, failed in turn, each in a child process of this test's
/// binary: each call that answers, and the counts of the run of no
/// failure.
fn oom_sweep(
  test: &str,
  source: &Path,
  container: &str,
  target: &Path,
  sides: usize,
) -> (Vec<(u64, String)>, [u64; 3]) {
  let child = |fail_at: u64| {
    let mut child = Command::new(std::env::current_exe().expect("this binary"));
    child
      .args([test, "--exact", "--nocapture", "--test-threads=1"])
      .env("GOAT_OOM_AT", fail_at.to_string())
      .env("GOAT_OOM_SOURCE", source)
      .env("GOAT_OOM_CONTAINER", container)
      .env("GOAT_OOM_TARGET", target)
      .env("GOAT_OOM_SIDES", sides.to_string());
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

/// The child's half of M16: its run, answered on stdout.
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
  );
  println!("GOAT_OOM {phase} {opened} {wrote} {finished}");
  true
}

/// **M16 — an allocation that fails is answered by name, never an
/// abort.** Each allocation the muxer asks for, failed in turn — the
/// system allocator answering null — each run in a child process of this
/// test's binary: LAME's MP3 with chapters and a PNG cover into `mp3`;
/// FFmpeg's MP2 into `mp2`; and that MP3, its first packets each with a
/// kind of side data no MPEG stream holds, so that the report's lines
/// outgrow the room the open reserved — as many kinds as reach the
/// write's reservation, and as many as leave the finish's short. No run
/// aborts or panics: the open answers each failure of its own by name
/// ([`MpegOpenRule::OutOfMemory`]), as a write and the finish do
/// ([`FfmpegMuxRefusal::OutOfMemory`]) — a packet handed back and written
/// again, and the stream read back whole by FFmpeg's demuxer, so the
/// refusal wrote nothing; a finish refused is no file answered good. Of
/// a table of no report to grow, a write and the finish allocate nothing.
///
/// Controls: the run of no failure — the allocation past the last — is
/// answered by no call and reads back whole; the side data's runs' writes,
/// and finish, allocate, and one of their failures is each one's.
#[test]
fn m16_a_failed_allocation_is_answered_by_name() {
  if oom_child_of_env() {
    return;
  }
  let Some(corpus) = Corpus::new() else { return };
  if !(tools("libmp3lame") && tools("mp2")) {
    return;
  }
  let test = "m16_a_failed_allocation_is_answered_by_name";
  let lame = lame_mp3(&corpus);
  for (name, source, container) in [("mp3", &lame, "mp3"), ("mp2", &mp2(&corpus), "mp2")] {
    let target = at(&corpus, &format!("m16.{container}"));
    let (answered, counts) = oom_sweep(test, source, container, &target, 0);
    eprintln!("{name}: {counts:?} {answered:?}");
    assert!(counts[0] > 0, "{name}: the open allocates");
    assert_eq!(counts[1], counts[0], "{name}: the writes allocate nothing");
    assert_eq!(counts[2], counts[1], "{name}: the finish allocates nothing");
    assert!(answered.iter().all(|(_, phase)| phase == "open"), "{name}");
    assert_eq!(answered.len() as u64, counts[0], "{name}: each answered");
  }

  // A write's and the finish's own: the first count of kinds whose
  // writes allocate, and the first whose finish does.
  for (phase, grown) in [
    ("write", (|c: [u64; 3]| c[1] > c[0]) as fn([u64; 3]) -> bool),
    ("finish", |c: [u64; 3]| c[2] > c[1]),
  ] {
    let (answered, counts) = (1..=SIDE_KINDS.len())
      .find_map(|kinds| {
        let target = at(&corpus, &format!("m16-{phase}-{kinds}.mp3"));
        let (answered, counts) = oom_sweep(test, &lame, "mp3", &target, kinds);
        grown(counts).then_some((answered, counts))
      })
      .unwrap_or_else(|| panic!("a count of side data whose {phase} allocates"));
    eprintln!("{phase}: {counts:?} {answered:?}");
    assert!(
      answered.iter().any(|(_, answered)| answered == phase),
      "the {phase} answers a failure"
    );
    assert_eq!(answered.len() as u64, counts[2], "each answered");
  }
}

/// The packets libmp3lame hands FFmpeg's application through
/// `avcodec_receive_packet`: 1.3 s of a sine, 44.1 kHz mono, each its
/// bytes, its time and duration in samples, and its side data's kinds
/// and bytes, as the encoder states them.
type Handed = (Vec<u8>, i64, i64, Vec<(i32, Vec<u8>)>);

fn lame_hands_over() -> Vec<Handed> {
  use ffmpeg_next::ffi::*;
  let mut out = Vec::new();
  // SAFETY: libavcodec's encoding API, each object allocated, checked,
  // used within its own lifetime and freed here.
  unsafe {
    let codec = avcodec_find_encoder_by_name(c"libmp3lame".as_ptr());
    assert!(!codec.is_null(), "libmp3lame");
    let mut context = avcodec_alloc_context3(codec);
    (*context).sample_rate = 44_100;
    (*context).sample_fmt = AVSampleFormat::AV_SAMPLE_FMT_FLTP;
    av_channel_layout_default(&mut (*context).ch_layout, 1);
    (*context).bit_rate = 128_000;
    (*context).time_base = AVRational {
      num: 1,
      den: 44_100,
    };
    assert_eq!(avcodec_open2(context, codec, core::ptr::null_mut()), 0);
    let size = i64::from((*context).frame_size);
    let mut frame = av_frame_alloc();
    let mut packet = av_packet_alloc();
    let collect = |out: &mut Vec<Handed>, context, packet: *mut AVPacket| {
      while avcodec_receive_packet(context, packet) == 0 {
        let bytes = std::slice::from_raw_parts((*packet).data, (*packet).size as usize).to_vec();
        let sides = (0..(*packet).side_data_elems as usize)
          .map(|nth| {
            let side = &*(*packet).side_data.add(nth);
            (
              side.type_ as i32,
              std::slice::from_raw_parts(side.data, side.size).to_vec(),
            )
          })
          .collect();
        out.push((bytes, (*packet).pts, (*packet).duration, sides));
        av_packet_unref(packet);
      }
    };
    let total = 57_330i64;
    let mut next = 0;
    while next < total {
      let n = size.min(total - next);
      (*frame).nb_samples = n as i32;
      (*frame).format = AVSampleFormat::AV_SAMPLE_FMT_FLTP as i32;
      (*frame).sample_rate = 44_100;
      assert_eq!(
        av_channel_layout_copy(&mut (*frame).ch_layout, &(*context).ch_layout),
        0
      );
      assert_eq!(av_frame_get_buffer(frame, 0), 0);
      let data = (*frame).data[0].cast::<f32>();
      for i in 0..n {
        let t = (next + i) as f32 / 44_100.0;
        *data.add(i as usize) = 0.5 * (2.0 * core::f32::consts::PI * 330.0 * t).sin();
      }
      (*frame).pts = next;
      assert_eq!(avcodec_send_frame(context, frame), 0);
      collect(&mut out, context, packet);
      av_frame_unref(frame);
      next += n;
    }
    assert_eq!(avcodec_send_frame(context, core::ptr::null()), 0);
    collect(&mut out, context, packet);
    av_packet_free(&mut packet);
    av_frame_free(&mut frame);
    avcodec_free_context(&mut context);
  }
  out
}

/// `packets` written into `mp3` at `target` under `table`: the report.
fn written_mp3(
  table: Table,
  packets: Vec<AudioTrackPacket<Ffmpeg, FfmpegBytes>>,
  target: &Path,
) -> MuxReport {
  let (mut muxer, _) = FfmpegOwnedMuxer::open(
    File::create(target).expect("create"),
    ContainerName::new("mp3"),
    table,
    &[],
    PacketLimits::default(),
  )
  .expect("open");
  for packet in packets {
    muxer
      .write_audio(packet)
      .map_err(|error| error.map_packet(drop))
      .expect("written");
  }
  let (_, report) = muxer.finish_into_sink().expect("finished");
  report
}

/// `p` at `pts` for `duration`, both in `base`, its side data `sides`.
fn restamped(
  p: AudioTrackPacket<Ffmpeg, FfmpegBytes>,
  pts: Timestamp,
  duration: Option<Timestamp>,
  sides: Option<Vec<mediaio_ffmpeg::extras::SideDataEntry>>,
) -> AudioTrackPacket<Ffmpeg, FfmpegBytes> {
  let (track, p) = p.into_parts();
  let flags = p.flags();
  let (data, mut extra) = p.into_parts();
  if let Some(sides) = sides {
    extra.set_side_data(sides);
  }
  AudioTrackPacket::new(
    track,
    DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(data, extra)
      .with_pts(Some(pts))
      .with_dts(Some(pts))
      .with_duration(duration)
      .with_flags(flags),
  )
}

/// The audio stream's `start_time` as libavformat hands it to the
/// application, in its time base.
fn start_time(path: &Path) -> (i64, (i32, i32)) {
  let input = ffmpeg_next::format::input(path).expect("libavformat opens it");
  let stream = input
    .streams()
    .best(ffmpeg_next::media::Type::Audio)
    .expect("an audio stream");
  let base = stream.time_base();
  (stream.start_time(), (base.numerator(), base.denominator()))
}

/// **M17 — an MP3 stream's report is the difference between the times
/// the source presents and those FFmpeg reads back.** FFmpeg's MP3 reader
/// hands the application every frame at the samples before it, from
/// zero, the first carrying skip-samples side data of the LAME tag's
/// delay and the decoder's 529 (`mp3dec.c` 260–270, `demux.c` 1545–1556
/// in FFmpeg 9.0.1), and the stream's `start_time` that skip
/// (`mp3dec.c` 268–269, the 0 of 393 replaced). So the times read back
/// are the source's only where its first packet is at zero, skipping as
/// many: LAME's MP3 remuxed, nothing reported. Its frames each 1105
/// samples earlier — the encoder's delay — with the first's skip-samples
/// side data of 1105 and without (the reviewer's Q18 (c) and (b)): both
/// written as the same bytes, the delay 1105, and both reported
/// ([`Rewrite::Timeline`]): FFmpeg reads them back at zero, skipping
/// 1105. LAME's MP3 encoded into Matroska, at -25 ms, with its skip and
/// without (Q17): the anchor every frame's millisecond agrees with is
/// -1105 samples, the delay written 1105 either way — the same bytes —
/// and reported. And libmp3lame's own hand-over, through libavcodec's
/// API: the first packet at -1105 samples skipping 1105 — Q18 (c), as
/// the encoder states it — the last one's duration short by the discard
/// its side data states: written with the delay 1105 and the padding,
/// reported, FFmpeg reading back the first at zero skipping 1105, and
/// libmpg123 decoding the 57330 samples encoded.
///
/// Controls: the remux, nothing reported; the Matroska source without
/// its skip, whose first packet's nearest sample (-1103 of -25 ms) is not
/// the anchor — the bytes the same as with it, the delay 1105.
#[test]
fn m17_the_report_is_what_ffmpeg_reads_back_otherwise() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  let source = at(&corpus, "m17-source.mp3");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.3",
    "-c:a",
    "libmp3lame",
    text(&source),
  ]);
  let first = |path: &Path| {
    let read = ffmpeg_reads(path);
    (read.frames[0].pts, read.frames[0].trim)
  };

  // The remux: the first frame at zero, skipping 1105 — nothing reported.
  let (table, _, packets) = read_source(&source);
  let report = written_mp3(table, packets, &at(&corpus, "m17-remux.mp3"));
  assert_eq!(rewrites(&report), [], "{report:?}");
  assert_eq!(first(&source), (Some(Instant(0, 1)), Some((1105, 0))));
  assert_eq!(first(&at(&corpus, "m17-remux.mp3")), first(&source));
  let (start, base) = start_time(&at(&corpus, "m17-remux.mp3"));
  assert_eq!(
    Instant(i128::from(start) * i128::from(base.0), i128::from(base.1)),
    Instant(1105, 44_100),
    "the start_time FFmpeg hands over: the skip"
  );

  // Q18: every frame 1105 samples earlier, with the skip and without.
  let mut copies = Vec::new();
  for keep in [true, false] {
    let (table, _, packets) = read_source(&source);
    let packets = packets
      .into_iter()
      .enumerate()
      .map(|(nth, p)| {
        let pts = p.packet().pts().expect("a time");
        let base = pts.timebase();
        let early = 1105 * i64::from(base.den().get()) / (i64::from(base.num()) * 44_100);
        let sides = (nth == 0 && !keep).then(|| {
          p.packet()
            .extra()
            .side_data()
            .iter()
            .filter(|entry| entry.kind() != skip)
            .cloned()
            .collect()
        });
        let duration = p.packet().duration();
        restamped(p, Timestamp::new(pts.pts() - early, base), duration, sides)
      })
      .collect();
    let copy = at(&corpus, &format!("m17-early-{keep}.mp3"));
    let report = written_mp3(table, packets, &copy);
    assert_eq!(rewrites(&report), [Rewrite::Timeline], "{keep}: {report:?}");
    assert_eq!(
      first(&copy),
      (Some(Instant(0, 1)), Some((1105, 0))),
      "{keep}"
    );
    copies.push(std::fs::read(&copy).expect("the copy"));
  }
  assert_eq!(copies[0], copies[1], "the same samples, the same bytes");

  // Q17: Matroska, from -25 ms, with the skip and without.
  let mkv = at(&corpus, "m17.mkv");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.3",
    "-c:a",
    "libmp3lame",
    text(&mkv),
  ]);
  assert_eq!(
    ffmpeg_reads(&mkv).frames[0].pts,
    Some(Instant(-25, 1000)),
    "the premise"
  );
  let mut copies = Vec::new();
  for keep in [true, false] {
    let (table, _, packets) = read_source(&mkv);
    let packets = packets
      .into_iter()
      .enumerate()
      .map(|(nth, p)| {
        let (pts, duration) = (p.packet().pts().expect("a time"), p.packet().duration());
        let sides = (nth == 0 && !keep).then(|| {
          p.packet()
            .extra()
            .side_data()
            .iter()
            .filter(|entry| entry.kind() != skip)
            .cloned()
            .collect()
        });
        restamped(p, pts, duration, sides)
      })
      .collect();
    let copy = at(&corpus, &format!("m17-mkv-{keep}.mp3"));
    let report = written_mp3(table, packets, &copy);
    assert_eq!(rewrites(&report), [Rewrite::Timeline], "{keep}: {report:?}");
    assert_eq!(
      first(&copy).1,
      Some((
        1105,
        ffmpeg_reads(&copy).frames[0].trim.map_or(0, |(_, d)| d)
      )),
      "{keep}: the delay"
    );
    copies.push(std::fs::read(&copy).expect("the copy"));
  }
  assert_eq!(
    copies[0], copies[1],
    "the anchor every millisecond agrees with"
  );
  // The premise: -25 ms's nearest sample, -1103, is not the anchor.
  assert_eq!((-25i64 * 44_100 * 2 - 1000).div_euclid(2000), -1103);

  // libmp3lame's own hand-over.
  let handed = lame_hands_over();
  assert_eq!(
    handed[0].1, -1105,
    "the premise: the encoder's first packet"
  );
  let skips = |sides: &[(i32, Vec<u8>)]| {
    sides
      .iter()
      .find(|(kind, _)| *kind == skip)
      .map(|(_, data)| {
        (
          u32::from_le_bytes(data[0..4].try_into().expect("four bytes")),
          u32::from_le_bytes(data[4..8].try_into().expect("four bytes")),
        )
      })
  };
  assert_eq!(
    skips(&handed[0].3),
    Some((1105, 0)),
    "the premise: its skip"
  );
  let last = handed.last().expect("packets");
  let discard = skips(&last.3).expect("the premise: its discard").1;
  assert_eq!(
    i64::from(discard) + last.2,
    1152,
    "the premise: the last trimmed"
  );
  let (table, _, template) = read_source(&source);
  let template = template.into_iter().next().expect("a packet");
  let samples = Timebase::new(1, core::num::NonZeroI32::new(44_100).expect("a rate"));
  let packets = handed
    .iter()
    .map(|(bytes, pts, duration, sides)| {
      let (track, p) = template.clone().into_parts();
      let (_, extra) = p.into_parts();
      let p = DemuxAudioPacket::<Ffmpeg, FfmpegBytes>::new(
        FfmpegBytes::try_copy_from_slice(bytes).expect("a copy"),
        extra,
      );
      let sides = sides
        .iter()
        .map(|(kind, data)| {
          mediaio_ffmpeg::extras::SideDataEntry::new(
            *kind,
            FfmpegBytes::try_copy_from_slice(data).expect("a copy"),
          )
        })
        .collect();
      restamped(
        AudioTrackPacket::new(track, p),
        Timestamp::new(*pts, samples),
        Some(Timestamp::new(*duration, samples)),
        Some(sides),
      )
    })
    .collect();
  let copy = at(&corpus, "m17-encoder.mp3");
  let report = written_mp3(table, packets, &copy);
  assert_eq!(rewrites(&report), [Rewrite::Timeline], "{report:?}");
  assert_eq!(first(&copy).0, Some(Instant(0, 1)));
  assert_eq!(first(&copy).1.map(|(skip, _)| skip), Some(1105));
  assert_eq!(mpg123::reads(&copy).length, 57_330, "every sample encoded");
}

/// LAME's MP3 of 1.21 s of a sine at 44.1 kHz.
fn m10_source(corpus: &Corpus) -> PathBuf {
  let source = at(corpus, "m10-source.mp3");
  ffmpeg(&[
    "-f",
    "lavfi",
    "-i",
    "sine=frequency=330:sample_rate=44100:duration=1.21",
    "-c:a",
    "libmp3lame",
    text(&source),
  ]);
  source
}

/// **M18 — a duration within a tick of its frame's samples is written as
/// them, a move.** LAME's MP3 (M10's), its times and durations in
/// milliseconds: frame 12's duration a millisecond long or short — within
/// a tick of the track's clock of its 1152 samples, as FFmpeg's stream
/// copy rounds one — is written as the frame is, the bytes those of the
/// stream unmoved, and reported in the stream's one line of moves
/// ([`Uncarried::TimesMoved`]): the duration's nearest sample less 1152,
/// not as a duration not kept. The last frame, its side data discarding
/// 830 of its samples: a duration of the 322 it keeps agrees, one a
/// millisecond off them a move of them, and one a millisecond off the
/// whole frame's a move of that. With a time's move a millisecond the
/// other way, the furthest of the two; of one frame's time and duration
/// moved as far, the time's.
///
/// Controls: two milliseconds long or short — further than a tick —
/// reported as a duration not kept ([`Rewrite::Durations`]), and no
/// move.
#[test]
fn m18_a_duration_within_a_tick_is_written_by_its_samples() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = m10_source(&corpus);
  let copy = at(&corpus, "m18.mp3");
  let (report, written) = write_in_millis(&source, &copy, &[]);
  assert!(report.is_empty(), "{report:?}");
  let control = std::fs::read(&copy).expect("the copy");
  // A frame's duration a millisecond long or short — within a tick of its
  // 1152 samples — written as its samples, a move, as its time's is: of
  // the frame's samples, its duration's nearest sample less 1152; two
  // milliseconds off reported as a duration not kept.
  let nearest_ms = |ms: i64| nearest_sample(ms, 1000);
  let stated = written[12].1.expect("a duration");
  assert_eq!(stated, 26, "the premise: 1152 samples at the millisecond");
  for by in [1, -1] {
    let copy = at(&corpus, &format!("m18-duration{by}.mp3"));
    let nudges: Vec<_> = [(12, 0, by)].into();
    let (report, _) = write_in(&source, &copy, millis(), &nudges);
    assert_eq!(rewrites(&report), [], "{by}: {report:?}");
    assert_eq!(
      moves(&report),
      [nearest_ms(stated + by) - 1152],
      "{by}: {report:?}"
    );
    assert!(
      std::fs::read(&copy).expect("the copy") == control,
      "{by}: the frames written as they are"
    );
  }
  for by in [2, -2] {
    let nudges: Vec<_> = [(12, 0, by)].into();
    let (report, _) = write_in(
      &source,
      &at(&corpus, &format!("m18-duration{by}.mp3")),
      millis(),
      &nudges,
    );
    assert_eq!(rewrites(&report), [Rewrite::Durations], "{by}: {report:?}");
    assert_eq!(moves(&report), [], "{by}: {report:?}");
  }
  // The last frame, its side data discarding 830 of its samples beside a
  // duration of the whole: a duration of the 322 it keeps agrees, and one
  // a millisecond off them is a move of those.
  let last = written.len() - 1;
  let (Some(whole), Some((_, discard))) = (written[last].1, written[last].2) else {
    panic!(
      "the premise: a last frame that discards, {:?}",
      written[last]
    );
  };
  let kept = 1152 - i64::from(discard);
  assert_eq!((whole, kept), (26, 322), "the premise");
  for (ms, moved) in [
    (7, None),
    (8, Some(nearest_ms(8) - kept)),
    (6, Some(nearest_ms(6) - kept)),
    (27, Some(nearest_ms(27) - 1152)),
  ] {
    let copy = at(&corpus, &format!("m18-last-{ms}.mp3"));
    let (report, _) = write_in(&source, &copy, millis(), &[(last, 0, ms - whole)]);
    assert_eq!(rewrites(&report), [], "{ms}: {report:?}");
    assert_eq!(moves(&report), Vec::from_iter(moved), "{ms}: {report:?}");
    assert!(
      std::fs::read(&copy).expect("the copy") == control,
      "{ms}: the frames written as they are"
    );
  }

  // A frame's time and its duration moved as far, 49 samples each way:
  // the time's kept, as it comes first.
  let (report, nudged) = write_in(
    &source,
    &at(&corpus, "m18-tied.mp3"),
    millis(),
    &[(40, 1, -1)],
  );
  let (time, duration) = (moved_from(&nudged, 40), nearest_ms(stated - 1) - 1152);
  assert!(
    time == -duration && time != 0,
    "the premise: {time} {duration}"
  );
  assert_eq!(moves(&report), [time], "{report:?}");

  // And the move of a time and of a duration together, the furthest.
  let (report, _) = write_in(
    &source,
    &at(&corpus, "m18-both.mp3"),
    millis(),
    &[(12, 1, 0), (20, 0, -1)],
  );
  assert_eq!(
    moves(&report),
    [nearest_ms(stated - 1) - 1152],
    "{report:?}"
  );
}

/// **M19 — a time a tick off, on a clock finer than a sample, that lands
/// on the count's own sample agrees.** LAME's MP3 (M10's), its every time
/// and duration in ticks of 90 kHz — MPEG-TS's clock, half a sample a
/// tick: written whole, nothing reported. Frame 1 a tick late or early,
/// and frame 12 a tick late, each land on the sample the count does: a
/// reader of the samples reads it back as the count, so it agrees — no
/// move reported ([`Uncarried::TimesMoved`]), nothing else either.
///
/// Frame 12's duration a tick long or short lands on its own 1152 samples:
/// nothing reported.
///
/// Control: frame 12 a tick early lands on the sample before the count's
/// — a move of one sample, reported.
#[test]
fn m19_a_tick_finer_than_a_sample_that_lands_on_the_count_agrees() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = m10_source(&corpus);
  // A clock finer than a sample — MPEG-TS's 90 kHz: a time a tick off
  // that lands on the sample the count does reads back as the count, so
  // it agrees, and no move is reported; one that lands on the next is.
  let ts = Timebase::new(1, core::num::NonZeroI32::new(90_000).expect("a rate"));
  let (report, _) = write_in(&source, &at(&corpus, "m19-90k.mp3"), ts, &[]);
  assert!(report.is_empty(), "{report:?}");
  // A duration a tick long or short lands on the frame's own 1152.
  for by in [1, -1] {
    let copy = at(&corpus, &format!("m19-90k-duration{by:+}.mp3"));
    let (report, written) = write_in(&source, &copy, ts, &[(12, 0, by)]);
    let stated = written[12].1.expect("a duration");
    assert_eq!(
      nearest_sample(stated, 90_000),
      1152,
      "the premise: {stated}"
    );
    assert!(report.is_empty(), "{by:+}: {report:?}");
  }
  for (nth, by) in [(1, 1), (1, -1), (12, 1), (12, -1)] {
    let copy = at(&corpus, &format!("m19-90k-{nth}{by:+}.mp3"));
    let (report, written) = write_in(&source, &copy, ts, &[(nth, by, 0)]);
    let moved = moved_in(&written, nth, 90_000);
    let expected: Vec<i64> = (moved != 0).then_some(moved).into_iter().collect();
    assert_eq!(moves(&report), expected, "{nth} {by:+}: {report:?}");
    assert_eq!(rewrites(&report), [], "{nth} {by:+}: {report:?}");
    if (nth, by) == (12, -1) {
      assert_eq!(moved, -1, "the premise: the sample before the count");
    } else {
      assert_eq!(moved, 0, "the premise: the count's own sample");
    }
  }
}

/// **M20 — an MP2 frame's duration is judged against its samples whole:
/// `mp2` keeps no trim.** FFmpeg's MP2 (M3's), 1152 samples a frame at
/// 48 kHz, its times and durations in milliseconds, 24 a frame: written
/// whole, nothing reported. Its last frame's side data discarding 600 of
/// its samples, its duration the 552 it would keep — 11.5 ms, 12 at the
/// millisecond — or a millisecond off them, 11 or 13: a duration within a
/// tick of what a trim keeps is a move only where the stream holds the
/// trim (M18, Layer III's LAME tag), and `mp2` holds none — FFmpeg reads
/// the frame back whole, 1152 samples — so each is reported as a
/// duration not kept ([`Rewrite::Durations`]) beside the side data dropped
/// ([`Uncarried::SideData`]), and no move ([`Uncarried::TimesMoved`]).
#[test]
fn m20_an_mp2_duration_is_judged_against_the_whole_frame() {
  let Some(corpus) = Corpus::new() else { return };
  let source = mp2(&corpus);
  let copy = at(&corpus, "m20.mp2");
  let (report, written) = write_in(&source, &copy, millis(), &[]);
  assert!(report.is_empty(), "{report:?}");
  let last = written.len() - 1;
  assert_eq!(
    written[last].1,
    Some(24),
    "the premise: 1152 samples at 48 kHz"
  );
  let skip = ffmpeg_next::ffi::AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
  for ms in [12, 11, 13] {
    let copy = at(&corpus, &format!("m20-last-{ms}.mp2"));
    let (report, _) = write_trimmed(
      &source,
      &copy,
      millis(),
      &[(last, 0, ms - 24)],
      Some((last, 600)),
    );
    assert_eq!(rewrites(&report), [Rewrite::Durations], "{ms}: {report:?}");
    assert_eq!(moves(&report), [] as [i64; 0], "{ms}: {report:?}");
    assert!(
      report.uncarried().iter().any(|line| matches!(
        line,
        Uncarried::SideData { kind, fate: SideDataFate::Dropped, .. } if *kind == skip
      )),
      "{ms}: the side data dropped: {report:?}"
    );
    let read = ffmpeg_reads(&copy);
    assert_eq!(read.frames.len(), written.len(), "{ms}: every frame");
    assert_eq!(
      read.frames[last].duration,
      Some(Instant(1152, 48_000)),
      "{ms}: read back whole"
    );
  }
}

/// The line of a file of chapters, which libmpg123's API hands none of.
fn chapters_unread() -> Uncarried {
  Uncarried::Mpeg {
    track: TrackIndex::new(0),
    loss: MpegLoss::Id3v2ChaptersUnread,
  }
}

/// **M21 — what mpegoat says of the chapters, and a cover of no byte,
/// by name.** LAME's MP3 of two chapters and a cover, remuxed: the
/// chapters written, FFmpeg reading both back with their titles, and
/// reported as libmpg123's API hands none over
/// ([`MpegLoss::Id3v2ChaptersUnread`]) — the one line of the report. The
/// cover's attachment of no byte, which FFmpeg and libmpg123 both drop
/// and mpegoat refuses (`Id3v2Rule::EmptyPicture`): not made a cover —
/// so never handed to mpegoat — and reported as an attachment not
/// written ([`Uncarried::Attachment`]); FFmpeg reads no picture back.
///
/// Controls: the same stream with no chapter, nothing reported; the cover
/// of its own bytes, written and read back.
#[test]
fn m21_chapters_libmpg123_hands_none_of_and_an_empty_cover_are_named() {
  let Some(corpus) = Corpus::new() else { return };
  if !tools("libmp3lame") {
    return;
  }
  let source = lame_mp3(&corpus);
  let copy = at(&corpus, "m21.mp3");
  let report = remux(&source, "mp3", &copy, &Wiring::default());
  assert_eq!(report.uncarried(), [chapters_unread()], "{report:?}");
  let read = ffmpeg_reads(&copy);
  let titles: Vec<_> = read
    .chapters
    .iter()
    .map(|chapter| chapter.0.clone())
    .collect();
  assert_eq!(
    titles,
    [Some("Opening".to_owned()), Some("Rest".to_owned())],
    "FFmpeg reads them"
  );
  assert_eq!(read.pictures.len(), 1, "the control: the cover");

  // Control: no chapter, no line.
  let bare = at(&corpus, "m21-bare.mp3");
  let report = remux(
    &source,
    "mp3",
    &bare,
    &Wiring {
      chapters: Some(Box::new(|chapters: &mut Vec<Chapter<Ffmpeg>>| {
        chapters.clear()
      })),
      ..Wiring::default()
    },
  );
  assert!(report.is_empty(), "no chapter: {report:?}");

  // The cover of no byte.
  let (table, _, _) = read_source(&source);
  let cover = table
    .iter()
    .position(|row| matches!(row.params(), TrackParams::Attachment(_)))
    .expect("the premise: a cover");
  let empty = at(&corpus, "m21-empty.mp3");
  let report = remux(
    &source,
    "mp3",
    &empty,
    &Wiring {
      table: Some(Box::new(move |table: &mut Table| {
        let row = table.remove(cover);
        let codec = row.codec();
        let (timebase, _, _, ticket, _, _, file) = row.into_parts_with_disposition();
        let file = file.expect("the cover's file");
        let payload = AttachmentPacket::new(
          FfmpegBytes::try_copy_from_slice(&[]).expect("no byte"),
          mediaio_ffmpeg::extras::AttachmentPacketExtra::new(0),
        );
        table.insert(
          cover,
          TrackDescription::attachment(
            timebase,
            AttachmentTrackParams::new(codec),
            AttachedFile::new(payload)
              .with_filename(file.filename().cloned())
              .with_mime_type(file.mime_type().cloned()),
            ticket,
          ),
        );
      })),
      ..Wiring::default()
    },
  );
  assert_eq!(
    report.uncarried(),
    [
      Uncarried::Attachment {
        track: TrackIndex::new(cover),
      },
      chapters_unread(),
    ],
    "{report:?}"
  );
  assert!(ffmpeg_reads(&empty).pictures.is_empty(), "no picture");
}
