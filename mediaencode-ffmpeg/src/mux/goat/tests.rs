//! What a later writer's variant keeps ([`Unnamed`]), and the caller's
//! sink under the writers' runs ([`GoatSink`]): a sink that fails, seeks
//! wrong or panics ends the output with its fault named, and nothing
//! reaches it after.

use std::io::Cursor;

use super::*;

// ---------------------------------------------------------------------
// Unnamed.
// ---------------------------------------------------------------------

/// Each of the writers' types, the writer and the path it is named by,
/// and the value's own text: a variant a later writer adds, of any type,
/// reads back as that writer said it.
#[test]
fn an_unnamed_variant_keeps_the_writer_its_type_and_its_text() {
  let ogg = GoatWriter::Oggoat;
  let mpeg = GoatWriter::Mpegoat;
  let cases: [(Said, GoatWriter, &str, String); 17] = [
    {
      let said = oggoat::mapping::HeaderRefusal::VorbisSetup;
      (
        Said::OggHeader(said),
        ogg,
        "oggoat::mapping::HeaderRefusal",
        said.to_string(),
      )
    },
    {
      let said = oggoat::comment::CommentRefusal::TooLong;
      (
        Said::OggComment(said),
        ogg,
        "oggoat::comment::CommentRefusal",
        said.to_string(),
      )
    },
    {
      let said = oggoat::mux::MuxOpenError::NoTracks;
      (
        Said::OggOpen(said),
        ogg,
        "oggoat::mux::MuxOpenError",
        said.to_string(),
      )
    },
    {
      let said = oggoat::mapping::PacketRefusal::OpusPacket;
      (
        Said::OggPacket(said),
        ogg,
        "oggoat::mapping::PacketRefusal",
        said.to_string(),
      )
    },
    {
      let said = oggoat::mapping::EndRefusal::OpusEmpty { pre_skip: 312 };
      (
        Said::OggEnd(said),
        ogg,
        "oggoat::mapping::EndRefusal",
        said.to_string(),
      )
    },
    {
      let said = oggoat::page::PageRefusal::Ended;
      (
        Said::OggPage(said),
        ogg,
        "oggoat::page::PageRefusal",
        said.to_string(),
      )
    },
    {
      let said = oggoat::mux::MuxRefusal::Finished;
      (
        Said::OggCall(said),
        ogg,
        "oggoat::mux::MuxRefusal",
        said.to_string(),
      )
    },
    {
      // oggoat's report entry has no text of its own: its debug text.
      let said = oggoat::mux::Uncarried::NoPackets { track: 2 };
      (
        Said::OggLoss(said),
        ogg,
        "oggoat::mux::Uncarried",
        format!("{said:?}"),
      )
    },
    {
      let said = mpegoat::HeaderRefusal::Sync;
      (
        Said::MpegHeader(said),
        mpeg,
        "mpegoat::header::HeaderRefusal",
        said.to_string(),
      )
    },
    {
      let said = mpegoat::FrameRefusal::FreeFormat;
      (
        Said::MpegFrame(said),
        mpeg,
        "mpegoat::writer::FrameRefusal",
        said.to_string(),
      )
    },
    {
      let said = mpegoat::LameRefusal::Delay { samples: 5000 };
      (
        Said::MpegLame(said),
        mpeg,
        "mpegoat::xing::LameRefusal",
        said.to_string(),
      )
    },
    {
      let said = oggoat::comment::CommentLoss::Semicolon;
      (
        Said::OggCommentLoss(said),
        ogg,
        "oggoat::comment::CommentLoss",
        format!("{said:?}"),
      )
    },
    {
      let said = oggoat::mux::Reader::Vorbisfile;
      (
        Said::OggReader(said),
        ogg,
        "oggoat::mux::Reader",
        said.to_string(),
      )
    },
    {
      let said = mpegoat::Id3v2Refusal::Empty;
      (
        Said::MpegId3v2(said),
        mpeg,
        "mpegoat::id3v2::Id3v2Refusal",
        said.to_string(),
      )
    },
    {
      let said = mpegoat::OpenError::Id3v2(mpegoat::Id3v2Refusal::Empty);
      (
        Said::MpegOpen(said),
        mpeg,
        "mpegoat::writer::OpenError",
        said.to_string(),
      )
    },
    {
      let said = mpegoat::Uncarried::FrameCount;
      (
        Said::MpegLoss(said),
        mpeg,
        "mpegoat::report::Uncarried",
        said.to_string(),
      )
    },
    {
      let said = mpegoat::Reader::Mpg123;
      (
        Said::MpegReader(said),
        mpeg,
        "mpegoat::report::Reader",
        said.to_string(),
      )
    },
  ];
  for (said, writer, kind, text) in cases {
    let unnamed = Unnamed::new(said);
    assert_eq!(unnamed.writer(), writer, "{said:?}");
    assert_eq!(unnamed.kind(), kind, "{said:?}");
    assert!(!text.is_empty(), "{said:?}");
    assert_eq!(unnamed.to_string(), format!("{writer} {kind}: {text}"));
    let debug = format!("{unnamed:?}");
    assert!(
      debug.starts_with("Unnamed {") && debug.contains(kind),
      "{debug}"
    );
  }
  assert_eq!(ogg.to_string(), "oggoat");
  assert_eq!(mpeg.to_string(), "mpegoat");
}

// ---------------------------------------------------------------------
// GoatSink.
// ---------------------------------------------------------------------

/// How a call of the scripted sink answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
  /// As a `Cursor` does.
  Do,
  /// An error of this kind.
  Fail(io::ErrorKind),
  /// A panic of a `&str`.
  PanicStr,
  /// A panic of a `String`.
  PanicString,
  /// A panic of no text, whose payload panics again when dropped.
  PanicBomb,
}

/// A payload whose drop panics.
struct Bomb;

impl Drop for Bomb {
  fn drop(&mut self) {
    panic!("the payload's own drop");
  }
}

impl Act {
  fn run<T>(self, call: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    match self {
      Self::Do => call(),
      Self::Fail(kind) => Err(io::Error::new(kind, "scripted")),
      Self::PanicStr => panic!("a sink's panic"),
      Self::PanicString => std::panic::panic_any(String::from("a sink's own panic")),
      Self::PanicBomb => std::panic::panic_any(Bomb),
    }
  }
}

/// A sink over a `Cursor`, each call answering as scripted; writes after
/// `writes` of them answer as `then`.
struct Scripted {
  cursor: Cursor<Vec<u8>>,
  position: Act,
  seek: Act,
  flush: Act,
  writes: usize,
  then: Act,
}

impl Scripted {
  fn new() -> Self {
    Self {
      cursor: Cursor::new(Vec::new()),
      position: Act::Do,
      seek: Act::Do,
      flush: Act::Do,
      writes: usize::MAX,
      then: Act::Do,
    }
  }
}

impl Write for Scripted {
  fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
    let act = if self.writes == 0 { self.then } else { Act::Do };
    self.writes = self.writes.saturating_sub(1);
    act.run(|| self.cursor.write(bytes))
  }

  fn flush(&mut self) -> io::Result<()> {
    self.flush.run(|| Ok(()))
  }
}

impl Seek for Scripted {
  fn seek(&mut self, to: io::SeekFrom) -> io::Result<u64> {
    let cursor = &mut self.cursor;
    self.seek.run(|| cursor.seek(to))
  }

  fn stream_position(&mut self) -> io::Result<u64> {
    let at = self.cursor.position();
    self.position.run(|| Ok(at))
  }
}

/// A fault's sink error kind, or a panic of no sink error.
fn sink_error(fault: &MuxFault) -> Option<io::ErrorKind> {
  match fault.error() {
    Some(OutputError::Sink(error)) => Some(error.kind()),
    _ => None,
  }
}

fn seek_error(fault: &MuxFault) -> Option<io::ErrorKind> {
  match fault.error() {
    Some(OutputError::SinkSeek(error)) => Some(error.kind()),
    _ => None,
  }
}

/// Every call after a failure is refused by name, the sink untouched.
fn ended(sink: GoatSink<Scripted>) {
  assert!(sink.failed());
  let mut sink = sink;
  let before = sink.sink.cursor.get_ref().len();
  let refused = sink.write(b"more", MuxStage::Header).expect_err("refused");
  assert_eq!(refused.refusal(), Some(FfmpegMuxRefusal::OutputFailed));
  let refused = sink
    .patch(b"tail", 0, b"x", MuxStage::Trailer)
    .expect_err("refused");
  assert_eq!(refused.refusal(), Some(FfmpegMuxRefusal::OutputFailed));
  assert_eq!(sink.sink.cursor.get_ref().len(), before, "untouched");
  let refused = sink.finish().map(drop).expect_err("refused");
  assert_eq!(refused.refusal(), Some(FfmpegMuxRefusal::OutputFailed));
}

#[test]
fn a_sink_is_asked_where_it_stands_and_one_that_cannot_seek_streams() {
  let mut at_three = Scripted::new();
  at_three.cursor.get_mut().extend_from_slice(b"abc");
  at_three.cursor.set_position(3);
  let sink = GoatSink::seeking(at_three).expect("a seeking sink");
  assert!(sink.seeks());
  assert_eq!(sink.start, Some(3));

  for kind in [io::ErrorKind::NotSeekable, io::ErrorKind::Unsupported] {
    let mut pipe = Scripted::new();
    pipe.position = Act::Fail(kind);
    let sink = GoatSink::seeking(pipe).expect("a streaming sink");
    assert!(!sink.seeks(), "{kind:?}");
  }

  // Control: any other failure, or a panic, is the sink's fault.
  let mut broken = Scripted::new();
  broken.position = Act::Fail(io::ErrorKind::PermissionDenied);
  let fault = GoatSink::seeking(broken).map(drop).expect_err("a fault");
  assert_eq!(seek_error(&fault), Some(io::ErrorKind::PermissionDenied));
  assert_eq!(fault.stage(), MuxStage::Open);
  let mut panicking = Scripted::new();
  panicking.position = Act::PanicStr;
  let fault = GoatSink::seeking(panicking).map(drop).expect_err("a fault");
  assert_eq!(
    fault.sink_panic().map(Utf8Bytes::as_str),
    Some("a sink's panic")
  );
}

#[test]
fn a_patch_lands_at_its_offset_from_where_the_sink_stood() {
  let mut sink = Scripted::new();
  sink.cursor.get_mut().extend_from_slice(b"abc");
  sink.cursor.set_position(3);
  let mut sink = GoatSink::seeking(sink).expect("a seeking sink");
  sink.write(b"", MuxStage::Header).expect("nothing to write");
  sink.write(b"hello", MuxStage::Header).expect("written");
  assert_eq!(sink.written(), 5);
  sink
    .patch(b"!!", 1, b"EY", MuxStage::Trailer)
    .expect("patched");
  let sink = sink.finish().expect("flushed");
  assert_eq!(sink.cursor.get_ref(), b"abchEYlo!!");
  assert_eq!(sink.cursor.position(), 10, "sent back to the end");

  // A sink written forwards alone owes no patch: the tail alone.
  let mut forwards = GoatSink::streaming(Scripted::new());
  forwards.write(b"hello", MuxStage::Header).expect("written");
  forwards
    .patch(b"!!", 1, b"EY", MuxStage::Trailer)
    .expect("the tail");
  assert_eq!(
    forwards.finish().expect("flushed").cursor.get_ref(),
    b"hello!!"
  );
}

#[test]
fn a_sink_that_fails_a_write_ends_the_output() {
  let mut failing = Scripted::new();
  failing.writes = 1;
  failing.then = Act::Fail(io::ErrorKind::StorageFull);
  let mut sink = GoatSink::streaming(failing);
  sink.write(b"first", MuxStage::Header).expect("written");
  let fault = sink
    .write(b"second", MuxStage::Header)
    .expect_err("a fault");
  assert_eq!(sink_error(&fault), Some(io::ErrorKind::StorageFull));
  assert_eq!(fault.stage(), MuxStage::Header);
  ended(sink);

  // The patch's own write: after the tail.
  let mut failing = Scripted::new();
  failing.writes = 2;
  failing.then = Act::Fail(io::ErrorKind::StorageFull);
  let mut sink = GoatSink::seeking(failing).expect("a seeking sink");
  sink.write(b"hello", MuxStage::Header).expect("written");
  let fault = sink
    .patch(b"!!", 1, b"EY", MuxStage::Trailer)
    .expect_err("a fault");
  assert_eq!(sink_error(&fault), Some(io::ErrorKind::StorageFull));
  ended(sink);
}

#[test]
fn a_sink_that_fails_a_seek_ends_the_output() {
  let mut failing = Scripted::new();
  failing.seek = Act::Fail(io::ErrorKind::Other);
  let mut sink = GoatSink::seeking(failing).expect("a seeking sink");
  sink.write(b"hello", MuxStage::Header).expect("written");
  let fault = sink
    .patch(b"!!", 1, b"EY", MuxStage::Trailer)
    .expect_err("a fault");
  assert_eq!(seek_error(&fault), Some(io::ErrorKind::Other));
  ended(sink);

  // Asked where it stands at the patch, it fails, or panics.
  for (position, panics) in [
    (Act::Fail(io::ErrorKind::Other), false),
    (Act::PanicStr, true),
  ] {
    let mut sink = GoatSink::seeking(Scripted::new()).expect("a seeking sink");
    sink.write(b"hello", MuxStage::Header).expect("written");
    sink.sink.position = position;
    let fault = sink
      .patch(b"!!", 1, b"EY", MuxStage::Trailer)
      .expect_err("a fault");
    assert_eq!(fault.sink_panic().is_some(), panics, "{fault:?}");
    assert_eq!(seek_error(&fault).is_some(), !panics, "{fault:?}");
    sink.sink.position = Act::Do;
    ended(sink);
  }
}

#[test]
fn a_sink_that_panics_is_caught_and_named() {
  for (act, message) in [
    (Act::PanicStr, "a sink's panic"),
    (Act::PanicString, "a sink's own panic"),
    (Act::PanicBomb, "a panic of no text"),
  ] {
    let mut panicking = Scripted::new();
    panicking.writes = 0;
    panicking.then = act;
    let mut sink = GoatSink::streaming(panicking);
    let fault = sink.write(b"hello", MuxStage::Header).expect_err("a fault");
    assert_eq!(fault.sink_panic().map(Utf8Bytes::as_str), Some(message));
    ended(sink);
  }

  // The patch's seek, and its write.
  let mut panicking = Scripted::new();
  panicking.seek = Act::PanicStr;
  let mut sink = GoatSink::seeking(panicking).expect("a seeking sink");
  sink.write(b"hello", MuxStage::Header).expect("written");
  let fault = sink
    .patch(b"!!", 1, b"EY", MuxStage::Trailer)
    .expect_err("a fault");
  assert!(fault.sink_panic().is_some(), "{fault:?}");
  ended(sink);
  let mut panicking = Scripted::new();
  panicking.writes = 2;
  panicking.then = Act::PanicStr;
  let mut sink = GoatSink::seeking(panicking).expect("a seeking sink");
  sink.write(b"hello", MuxStage::Header).expect("written");
  let fault = sink
    .patch(b"!!", 1, b"EY", MuxStage::Trailer)
    .expect_err("a fault");
  assert!(fault.sink_panic().is_some(), "{fault:?}");
  ended(sink);
}

#[test]
fn a_sink_that_fails_its_flush_is_named() {
  let mut failing = Scripted::new();
  failing.flush = Act::Fail(io::ErrorKind::Interrupted);
  let fault = GoatSink::streaming(failing)
    .finish()
    .map(drop)
    .expect_err("a fault");
  assert_eq!(sink_error(&fault), Some(io::ErrorKind::Interrupted));
  assert_eq!(fault.stage(), MuxStage::Finish);
  let mut panicking = Scripted::new();
  panicking.flush = Act::PanicString;
  let fault = GoatSink::streaming(panicking)
    .finish()
    .map(drop)
    .expect_err("a fault");
  assert_eq!(
    fault.sink_panic().map(Utf8Bytes::as_str),
    Some("a sink's own panic")
  );
}

#[test]
fn a_cover_is_named_by_its_codecs_mime_type() {
  assert_eq!(cover_mime(CodecId::MJPEG), Some("image/jpeg"));
  assert_eq!(cover_mime(CodecId::PNG), Some("image/png"));
  assert_eq!(cover_mime(CodecId::BMP), Some("image/bmp"));
  assert_eq!(cover_mime(CodecId::H264), None);
}

// ---------------------------------------------------------------------
// The anchors a time is judged by.
// ---------------------------------------------------------------------

/// The ticks of a stream's clock a time is judged by as an anchor
/// ([`Span::near`]): on a track's clock finer than the stream's, those a
/// tick of the track's clock or less from the time — MPEG-TS's 90 kHz over
/// 48 kHz, a time on no sample's tick within a tick of the two about it,
/// one on a sample's within a tick of it alone; 8 kHz, 11.25 ticks a
/// sample, a tick off a sample within a tick of it, two off of none — and
/// on a clock as coarse or coarser, the ticks that agree ([`Span::of`]).
#[test]
fn a_time_is_anchored_within_a_tick_of_a_finer_clock() {
  let clock = |per: i32| Timebase::new(1, core::num::NonZeroI32::new(per).expect("a rate"));
  let at = |ticks: i64, per: i32| Timestamp::new(ticks, clock(per));
  let span = |lo, hi| Some(Span { lo, hi });
  // 126,010 lands on no sample of 48 kHz: 67,205 reads 126,009 and
  // 67,206 reads 126,011.
  assert_eq!(Span::of(at(126_010, 90_000), clock(48_000)), None);
  assert_eq!(
    Span::near(at(126_010, 90_000), clock(48_000)),
    span(67_205, 67_206)
  );
  assert_eq!(Span::near(at(0, 90_000), clock(48_000)), span(0, 0));
  assert_eq!(
    Span::near(at(-224, 90_000), clock(48_000)),
    span(-120, -119)
  );
  // 8 kHz: a tick off sample 0 is within a tick of it; two, of none.
  assert_eq!(Span::near(at(1, 90_000), clock(8_000)), span(0, 0));
  assert_eq!(Span::near(at(-1, 90_000), clock(8_000)), span(0, 0));
  assert_eq!(Span::near(at(2, 90_000), clock(8_000)), None);
  // A clock as coarse or coarser: the ticks that agree.
  for (ticks, per) in [(26, 1000), (7, 1000), (1153, 44_100), (-3, 1000)] {
    assert_eq!(
      Span::near(at(ticks, per), clock(44_100)),
      Span::of(at(ticks, per), clock(44_100)),
      "{ticks}/{per}"
    );
  }
  assert_eq!(
    Span::near(at(1153, 44_100), clock(44_100)),
    span(1153, 1153)
  );
}
