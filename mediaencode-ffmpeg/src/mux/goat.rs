//! The family's own writers: Ogg through oggoat, and MPEG audio through
//! mpegoat (findit-studio/mediaio#97, #98).
//!
//! libavformat's Ogg writer can corrupt memory where an allocation fails
//! (the census's A14), and so can its MP3 writer (A17), so those
//! containers are not written by libavformat: [`CarrierMuxer`](super::CarrierMuxer) routes
//! them, by the muxer libavformat resolves their name to
//! ([`resolve`](mediaio_ffmpeg::output::resolve)), to the
//! family's own writers. FFmpeg still encodes — and a remux still demuxes
//! — the packets; only the container is written here.
//!
//! # A thin layer over sans-I/O writers
//!
//! Both writers are sans-I/O: they are handed a packet and answer the
//! bytes to write, and neither touches a sink. This layer is the one that
//! does, and it does nothing more than move bytes: every rule of the
//! container is the writer's, judged before the writer changes, so a
//! refusal leaves the writer — and the file — as it was, and the packet
//! is handed back. What this layer judges itself is the face's
//! ([`MuxRefusal`]) and what the writers cannot see: a time the stream's
//! clock does not count exactly ([`FfmpegMuxRefusal::ClockInexact`]), a
//! track the container has no place for.
//!
//! **The options.** What [`MuxOptions`](super::MuxOptions) holds is
//! libavformat's: the bound on what the muxer copies of a packet into
//! libavformat's, its automatic filters, MOV's `btrt`, Matroska's block
//! and cluster bounds, the write audit of what libavformat wrote. None
//! applies to a road of the family's own writers, which copies no packet,
//! runs no filter and writes what it is answered, and none is read.
//!
//! **Allocation.** What a road holds is allocated at open, fallibly — the
//! writer's buffers (oggoat's page buffer a track and its header
//! packets) and this layer's tables, the report's room for what a packet
//! and the end may add among them — and a failure is refused by name
//! ([`OggOpenRule::OutOfMemory`], [`MpegOpenRule::OutOfMemory`]); mpegoat
//! itself allocates nothing, its writer — the Xing frame it reserves
//! among it — a fixed buffer. A packet allocates nothing: what it
//! adds to the report goes in the room the open reserved, asked for
//! again, fallibly, before the write where a packet's lines would pass it
//! — a failure refuses the packet by name
//! ([`FfmpegMuxRefusal::OutOfMemory`]), handed back, nothing written. No
//! byte of a packet is copied: a page's bytes are written from the packet
//! itself.
//!
//! **The sink.** Each run of bytes a writer answers is written whole into
//! the caller's sink ([`GoatSink`]), under a guard as libavformat's sink
//! is: a panic in the sink is caught and named
//! ([`OutputError::SinkPanic`]), and a sink that failed — a panic, a
//! write — is never written again: every later write, and `finish`, is
//! refused ([`FfmpegMuxRefusal::OutputFailed`]) and the file ends where
//! the failure left it. The one seek back a stream may owe — MPEG audio's
//! Xing frame, filled in at `finish` — is the sink's too
//! ([`GoatSink::patch`]): the sink is asked where it stands at open, and
//! one that answers it cannot seek, a pipe, is owed none, its stream
//! written without the frame and what the frame would hold reported; at
//! `finish` a sink that does not stand where the stream left it — moved
//! by another hand, or a file opened to append, which takes the patch at
//! its end — is refused by name ([`FfmpegMuxRefusal::SinkMoved`]).
//!
//! # Every refusal and every loss, by name
//!
//! A writer's refusals and its report reach this crate's by name: each of
//! the writer's variants has its own here ([`OggOpenRule`], [`OggRule`],
//! [`OggPacketRule`], [`OggLoss`] and the rest), mapped one for one, the
//! track the writer names mapped back to the table's.
//!
//! Both writers mark their types `#[non_exhaustive]`, so a match on them
//! from this crate must keep a wildcard arm on stable Rust. The choice
//! made (the coordinator's ruling, option B), and why: every variant that
//! exists at the pinned revisions has an explicit arm, and the wildcard
//! catches only one a later revision adds, mapped to a variant that keeps
//! the writer, its type and its own value, whose text it writes
//! ([`Unnamed`]) — so a later variant is never dropped, and no revision of
//! a writer still in review is needed to compile. The compile-time guard
//! stable Rust cannot give is CI's: every such match is marked so that a
//! nightly build with `--cfg goat_exhaustive` denies
//! `non_exhaustive_omitted_patterns`, and fails where a revision adds a
//! variant no arm names; CI's control removes one arm and shows the build
//! failing. Should the writers drop `#[non_exhaustive]`, the matches lose
//! their wildcard (option A), and stable Rust is the guard.
//!
//! # File-level tags
//!
//! The muxer has no channel for file-level tags, for any container
//! (census row A15): its open takes the tracks, the chapters and the
//! options. So each road carries what the table holds — each track's
//! language, the chapters with their titles, the cover pictures — and
//! reports what it cannot.

use core::fmt;
use std::{
  io::{self, Seek, Write},
  panic::{AssertUnwindSafe, catch_unwind},
};

use mediaencode::{
  MuxRefusal, check_decode_order, check_presentation_order,
  mediaspine::{
    Timebase, Timestamp,
    demuxer::{TrackIndex, TrackKind},
    mediatime::Rounding,
  },
};
use mediaio_ffmpeg::output::OutputError;
use smol_bytes::Utf8Bytes;

use mediaio_ffmpeg::CodecId;

use super::{FfmpegMuxRefusal, MuxFault, MuxStage, Refusal, is_cover_codec};

pub(super) mod mpeg;
mod mpeg_rules;
pub(super) mod ogg;
mod ogg_rules;

pub use mpeg_rules::{
  Id3v1Field, Id3v2Place, Id3v2Rule, LameRule, MpegChannelMode, MpegFrameRule, MpegHeaderRule,
  MpegLayer, MpegLoss, MpegOpenRule, MpegReader, MpegRule,
};
pub use ogg_rules::{
  OggCommentRule, OggEndRule, OggHeaderRule, OggLoss, OggOpenRule, OggPacketRule, OggPageRule,
  OggRule,
};

/// The writer a refusal or a loss this release has no name for came from
/// ([`Unnamed`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum GoatWriter {
  /// findit-studio/oggoat, the Ogg writer.
  Oggoat,
  /// findit-studio/mpegoat, the MPEG audio writer.
  Mpegoat,
}

impl fmt::Display for GoatWriter {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      Self::Oggoat => "oggoat",
      Self::Mpegoat => "mpegoat",
    })
  }
}

/// A refusal or a loss a writer names that this release has no variant
/// for: one a later revision of the writer added. It keeps what the
/// writer said — which writer, which of its types, and the value itself,
/// whose own text [`Display`](fmt::Display) writes — so nothing is
/// dropped unsaid; the variant that holds it keeps the track or the packet
/// it is of.
///
/// `Copy`, as every refusal is: it allocates nothing, and its text is
/// written as it is asked for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Unnamed {
  said: Said,
}

/// The writer's value, of its own type: kept whole, out of this crate's
/// API.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Said {
  OggHeader(oggoat::mapping::HeaderRefusal),
  OggComment(oggoat::comment::CommentRefusal),
  OggOpen(oggoat::mux::MuxOpenError),
  OggPacket(oggoat::mapping::PacketRefusal),
  OggEnd(oggoat::mapping::EndRefusal),
  OggPage(oggoat::page::PageRefusal),
  OggCall(oggoat::mux::MuxRefusal),
  OggLoss(oggoat::mux::Uncarried),
  MpegHeader(mpegoat::HeaderRefusal),
  MpegFrame(mpegoat::FrameRefusal),
  MpegLame(mpegoat::LameRefusal),
  MpegId3v2(mpegoat::Id3v2Refusal),
  MpegOpen(mpegoat::OpenError),
  MpegLoss(mpegoat::Uncarried),
  MpegReader(mpegoat::Reader),
}

impl Unnamed {
  /// What the writer said.
  pub(crate) const fn new(said: Said) -> Self {
    Self { said }
  }

  /// The writer.
  pub const fn writer(&self) -> GoatWriter {
    match self.said {
      Said::OggHeader(_)
      | Said::OggComment(_)
      | Said::OggOpen(_)
      | Said::OggPacket(_)
      | Said::OggEnd(_)
      | Said::OggPage(_)
      | Said::OggCall(_)
      | Said::OggLoss(_) => GoatWriter::Oggoat,
      Said::MpegHeader(_)
      | Said::MpegFrame(_)
      | Said::MpegLame(_)
      | Said::MpegId3v2(_)
      | Said::MpegOpen(_)
      | Said::MpegLoss(_)
      | Said::MpegReader(_) => GoatWriter::Mpegoat,
    }
  }

  /// The writer's type the value was of, by its path:
  /// `"oggoat::mapping::PacketRefusal"`.
  pub const fn kind(&self) -> &'static str {
    match self.said {
      Said::OggHeader(_) => "oggoat::mapping::HeaderRefusal",
      Said::OggComment(_) => "oggoat::comment::CommentRefusal",
      Said::OggOpen(_) => "oggoat::mux::MuxOpenError",
      Said::OggPacket(_) => "oggoat::mapping::PacketRefusal",
      Said::OggEnd(_) => "oggoat::mapping::EndRefusal",
      Said::OggPage(_) => "oggoat::page::PageRefusal",
      Said::OggCall(_) => "oggoat::mux::MuxRefusal",
      Said::OggLoss(_) => "oggoat::mux::Uncarried",
      Said::MpegHeader(_) => "mpegoat::header::HeaderRefusal",
      Said::MpegFrame(_) => "mpegoat::writer::FrameRefusal",
      Said::MpegLame(_) => "mpegoat::xing::LameRefusal",
      Said::MpegId3v2(_) => "mpegoat::id3v2::Id3v2Refusal",
      Said::MpegOpen(_) => "mpegoat::writer::OpenError",
      Said::MpegLoss(_) => "mpegoat::report::Uncarried",
      Said::MpegReader(_) => "mpegoat::report::Reader",
    }
  }
}

impl fmt::Debug for Unnamed {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("Unnamed")
      .field("writer", &self.writer())
      .field("kind", &self.kind())
      .field("said", &self.said)
      .finish()
  }
}

impl fmt::Display for Unnamed {
  /// The writer, its type, and the value's own text: its `Display`, or of
  /// a type of none — oggoat's report entry — its `Debug`.
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    write!(f, "{} {}: ", self.writer(), self.kind())?;
    match &self.said {
      Said::OggHeader(said) => write!(f, "{said}"),
      Said::OggComment(said) => write!(f, "{said}"),
      Said::OggOpen(said) => write!(f, "{said}"),
      Said::OggPacket(said) => write!(f, "{said}"),
      Said::OggEnd(said) => write!(f, "{said}"),
      Said::OggPage(said) => write!(f, "{said}"),
      Said::OggCall(said) => write!(f, "{said}"),
      Said::OggLoss(said) => write!(f, "{said:?}"),
      Said::MpegHeader(said) => write!(f, "{said}"),
      Said::MpegFrame(said) => write!(f, "{said}"),
      Said::MpegLame(said) => write!(f, "{said}"),
      Said::MpegId3v2(said) => write!(f, "{said}"),
      Said::MpegOpen(said) => write!(f, "{said}"),
      Said::MpegLoss(said) => write!(f, "{said}"),
      Said::MpegReader(said) => write!(f, "{said}"),
    }
  }
}

/// What the face holds of a timed track on a road of the family's own
/// writers: its kind, the decode time its last packet carried, and the
/// clock its stream counts in.
#[derive(Debug, Clone, Copy)]
pub(super) struct Face {
  pub(super) kind: TrackKind,
  pub(super) last: Option<Timestamp>,
}

/// A packet's times, judged by the face and counted in a stream's clock.
#[derive(Debug, Clone, Copy)]
pub(super) struct Counted {
  /// The decode time, as offered: the face's next `last`.
  pub(super) dts: Timestamp,
  /// When the packet is presented, in the stream's ticks.
  pub(super) start: i64,
  /// How long it lasts, in the stream's ticks: `None` where it states no
  /// duration.
  pub(super) duration: Option<u64>,
  /// Whether a time was counted at the nearest tick, landing on none.
  pub(super) rounded: bool,
}

/// The face's rules over a packet offered to `track`, then its times
/// counted in `clock`, the stream's: exactly, or — where `rounds` — at the
/// nearest tick, as libavformat counts a time in a stream's time base, and
/// said so; else refused by name, as a time the clock does not count
/// would be written at another ([`FfmpegMuxRefusal::ClockInexact`]). The
/// presentation time is the decode time where the packet states none.
pub(super) fn count(
  faces: &[Option<Face>],
  track: TrackIndex,
  offered: TrackKind,
  (pts, dts, duration): (Option<Timestamp>, Option<Timestamp>, Option<Timestamp>),
  clock: impl Fn(usize) -> Option<Timebase>,
  rounds: bool,
) -> Result<Counted, Refusal> {
  let face = faces
    .get(track.get())
    .ok_or(Refusal::Portable(MuxRefusal::UnknownTrack { track }))?;
  let Some(face) = face else {
    // A track the container takes no packet for: an attachment.
    return Err(Refusal::Portable(MuxRefusal::KindMismatch {
      track,
      expected: TrackKind::Attachment,
      offered,
    }));
  };
  if face.kind != offered {
    return Err(Refusal::Portable(MuxRefusal::KindMismatch {
      track,
      expected: face.kind,
      offered,
    }));
  }
  let dts = dts.ok_or(Refusal::Portable(MuxRefusal::MissingDts { track }))?;
  check_decode_order(track, face.last, dts).map_err(Refusal::Portable)?;
  check_presentation_order(track, pts, dts).map_err(Refusal::Portable)?;
  let Some(clock) = clock(track.get()) else {
    return Err(Refusal::Portable(MuxRefusal::UnknownTrack { track }));
  };
  let mut rounded = false;
  let mut ticks = |timestamp: Timestamp| -> Result<i64, Refusal> {
    let inexact = Refusal::Container(FfmpegMuxRefusal::ClockInexact {
      track,
      timestamp,
      clock,
    });
    let base = timestamp.timebase();
    if let Some(exact) = base.checked_rescale_exact(timestamp.pts(), clock) {
      return Ok(exact);
    }
    if !rounds {
      return Err(inexact);
    }
    let near = base
      .checked_rescale_with(timestamp.pts(), clock, Rounding::Nearest)
      .ok_or(Refusal::Container(FfmpegMuxRefusal::Unrepresentable {
        track,
        timestamp,
      }))?;
    rounded = true;
    Ok(near)
  };
  let presented = pts.unwrap_or(dts);
  let start = ticks(presented)?;
  let duration =
    match duration {
      None => None,
      Some(duration) => {
        let counted = ticks(duration)?;
        Some(u64::try_from(counted).map_err(|_| {
          Refusal::Container(FfmpegMuxRefusal::NegativeDuration { track, duration })
        })?)
      }
    };
  Ok(Counted {
    dts,
    start,
    duration,
    rounded,
  })
}

/// The caller's sink, written by a road of the family's own writers: each
/// run whole, under a guard, from where the sink stood at open.
///
/// A failure of any kind is kept and ends the output: every later call
/// answers it without reaching the sink. A panic in the sink is caught —
/// the sink is the caller's code — and named as libavformat's sink's is
/// ([`OutputError::SinkPanic`]).
pub(super) struct GoatSink<W> {
  sink: W,
  /// Where the sink stood at open, where it seeks: a stream's offsets
  /// count from there. `None` of a sink written only forwards.
  start: Option<u64>,
  /// The bytes written since open.
  written: u64,
  /// Whether a call failed.
  failed: bool,
}

impl<W> GoatSink<W> {
  /// Whether a call failed: every later one is refused.
  pub(super) const fn failed(&self) -> bool {
    self.failed
  }

  /// The bytes written since open.
  pub(super) const fn written(&self) -> u64 {
    self.written
  }

  /// Whether the sink seeks: [`Self::seeking`] found where it stands.
  pub(super) const fn seeks(&self) -> bool {
    self.start.is_some()
  }
}

impl<W: Write> GoatSink<W> {
  /// The sink, written from where it stands, never back.
  pub(super) const fn streaming(sink: W) -> Self {
    Self {
      sink,
      start: None,
      written: 0,
      failed: false,
    }
  }

  /// Writes `bytes` whole, at `stage`.
  pub(super) fn write(&mut self, bytes: &[u8], stage: MuxStage) -> Result<(), MuxFault> {
    if bytes.is_empty() {
      return Ok(());
    }
    self.usable(stage)?;
    match guarded(&mut self.sink, |sink| sink.write_all(bytes)) {
      Ok(Ok(())) => {
        self.written += bytes.len() as u64;
        Ok(())
      }
      Ok(Err(error)) => Err(self.fail(stage, OutputError::Sink(error))),
      Err(panic) => Err(self.fail(stage, panic)),
    }
  }

  /// Flushes the sink and hands it back.
  pub(super) fn finish(mut self) -> Result<W, MuxFault> {
    let stage = MuxStage::Finish;
    self.usable(stage)?;
    match guarded(&mut self.sink, Write::flush) {
      Ok(Ok(())) => Ok(self.sink),
      Ok(Err(error)) => Err(MuxFault::new(stage, OutputError::Sink(error))),
      Err(panic) => Err(MuxFault::new(stage, panic)),
    }
  }

  fn usable(&self, stage: MuxStage) -> Result<(), MuxFault> {
    if self.failed {
      return Err(MuxFault::refused(stage, FfmpegMuxRefusal::OutputFailed));
    }
    Ok(())
  }

  fn fail(&mut self, stage: MuxStage, error: OutputError) -> MuxFault {
    self.failed = true;
    MuxFault::new(stage, error)
  }
}

impl<W: Write + Seek> GoatSink<W> {
  /// The sink, asked where it stands, under the guard: one that answers
  /// is written from there and may be sent back
  /// ([`Self::patch`]); one that answers it cannot seek
  /// ([`io::ErrorKind::NotSeekable`], [`io::ErrorKind::Unsupported`]) — a
  /// pipe — is written forwards alone. Any other failure, or a panic, is
  /// the sink's fault, named.
  pub(super) fn seeking(mut sink: W) -> Result<Self, MuxFault> {
    let stage = MuxStage::Open;
    match guarded(&mut sink, Seek::stream_position) {
      Ok(Ok(start)) => Ok(Self {
        sink,
        start: Some(start),
        written: 0,
        failed: false,
      }),
      Ok(Err(error))
        if matches!(
          error.kind(),
          io::ErrorKind::NotSeekable | io::ErrorKind::Unsupported
        ) =>
      {
        Ok(Self::streaming(sink))
      }
      Ok(Err(error)) => Err(MuxFault::new(stage, OutputError::SinkSeek(error))),
      Err(panic) => Err(MuxFault::new(stage, panic)),
    }
  }

  /// Writes `tail` at the stream's end, then `bytes` over what was written
  /// at `offset` from where the sink stood at open, and sends the sink
  /// back to the end — the one seek back a stream may owe (mpegoat's
  /// Xing frame).
  ///
  /// The sink is asked where it stands first: a sink moved or written by
  /// another hand since open does not stand where the stream ends, and
  /// gets neither the tail nor the patch. It is asked again after the
  /// patch: a sink that took the seek and wrote elsewhere all the same — a
  /// file opened to append — did not take the patch at its place. Either
  /// is refused by name ([`FfmpegMuxRefusal::SinkMoved`]), and the sink is
  /// not written again.
  pub(super) fn patch(
    &mut self,
    tail: &[u8],
    offset: u64,
    bytes: &[u8],
    stage: MuxStage,
  ) -> Result<(), MuxFault> {
    self.usable(stage)?;
    let Some(start) = self.start else {
      // Never: a stream over a sink that does not seek owes no patch.
      return self.write(tail, stage);
    };
    let end = start.saturating_add(self.written);
    self.stands_at(end, stage)?;
    self.write(tail, stage)?;
    let at = start.saturating_add(offset);
    self.seek_to(at, stage)?;
    match guarded(&mut self.sink, |sink| sink.write_all(bytes)) {
      Ok(Ok(())) => {}
      Ok(Err(error)) => return Err(self.fail(stage, OutputError::Sink(error))),
      Err(panic) => return Err(self.fail(stage, panic)),
    }
    self.stands_at(at.saturating_add(bytes.len() as u64), stage)?;
    self.seek_to(end.saturating_add(tail.len() as u64), stage)
  }

  /// Whether the sink stands at `expected`; else refused, by name.
  fn stands_at(&mut self, expected: u64, stage: MuxStage) -> Result<(), MuxFault> {
    let found = match guarded(&mut self.sink, Seek::stream_position) {
      Ok(Ok(found)) => found,
      Ok(Err(error)) => return Err(self.fail(stage, OutputError::SinkSeek(error))),
      Err(panic) => return Err(self.fail(stage, panic)),
    };
    if found != expected {
      self.failed = true;
      return Err(MuxFault::refused(
        stage,
        FfmpegMuxRefusal::SinkMoved { expected, found },
      ));
    }
    Ok(())
  }

  /// Sends the sink to `at`, from where it stood at open's zero.
  fn seek_to(&mut self, at: u64, stage: MuxStage) -> Result<(), MuxFault> {
    match guarded(&mut self.sink, |sink| sink.seek(io::SeekFrom::Start(at))) {
      Ok(Ok(_)) => Ok(()),
      Ok(Err(error)) => Err(self.fail(stage, OutputError::SinkSeek(error))),
      Err(panic) => Err(self.fail(stage, panic)),
    }
  }
}

/// The MIME type of a still image a FLAC picture block or an ID3v2
/// `APIC` frame names, of the codecs MP4 keeps as cover art; `None` of
/// another codec.
pub(super) fn cover_mime(codec: CodecId) -> Option<&'static str> {
  if !is_cover_codec(codec) {
    return None;
  }
  Some(if codec == CodecId::MJPEG {
    "image/jpeg"
  } else if codec == CodecId::PNG {
    "image/png"
  } else {
    "image/bmp"
  })
}

/// `call` over the sink, a panic caught and named as libavformat's sink's
/// is ([`OutputError::SinkPanic`]).
fn guarded<W, T>(sink: &mut W, call: impl FnOnce(&mut W) -> T) -> Result<T, OutputError> {
  catch_unwind(AssertUnwindSafe(|| call(sink))).map_err(|payload| {
    let message = payload
      .downcast_ref::<&str>()
      .map(|text| Utf8Bytes::from(*text))
      .or_else(|| {
        payload
          .downcast_ref::<String>()
          .map(|text| Utf8Bytes::from(text.as_str()))
      })
      .unwrap_or_else(|| Utf8Bytes::from_static("a panic of no text"));
    // The payload is dropped here, under a guard of its own: a payload
    // whose `Drop` panics is forgotten.
    if catch_unwind(AssertUnwindSafe(|| drop(payload))).is_err() {
      // Forgotten: its own drop panicked.
    }
    OutputError::SinkPanic { message }
  })
}

#[cfg(test)]
mod tests;
