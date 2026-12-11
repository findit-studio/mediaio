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
//! ([`MuxRefusal`]) and what the writers cannot see: a time that does not
//! agree with the stream's clock ([the clock rule](#the-clock-rule)), a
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
//! and the end may add and the room for the packets an Ogg audio stream
//! holds until its anchor is chosen (`HOLD_PACKETS` a stream) among
//! them — and a failure is refused by name
//! ([`OggOpenRule::OutOfMemory`], [`MpegOpenRule::OutOfMemory`]); mpegoat
//! itself allocates nothing, its writer — the Xing frame it reserves
//! among it — a fixed buffer. A packet allocates nothing: what it
//! adds to the report goes in the room the open reserved, asked for
//! again, fallibly, before the write where a packet's lines would pass it
//! — a failure refuses the packet by name
//! ([`FfmpegMuxRefusal::OutOfMemory`]), handed back, nothing written. No
//! byte of a packet is copied: a page's bytes are written from the packet
//! itself, and a packet held keeps the caller's buffer, moved in. The finish asks for the room of its own lines the same way,
//! where the writes left less ([`FfmpegMuxRefusal::OutOfMemory`] at
//! [`MuxStage::Trailer`]); the container's name is resolved from the
//! stack. Laws O20 and M16 fail each allocation an open, a write and a
//! finish ask for in turn, in a child process, and hold each to its name,
//! no abort. What they cannot reach: an allocation of the caller's sink
//! (a `Cursor<Vec<u8>>` growing aborts in `std`), and of the unwind that
//! catches a sink's panic; a report line past the room reserved for it —
//! the writers' lines at a packet and at the end, within the counts their
//! reports keep (`PACKET_LINES`, two a track and `END_LINES` at the end),
//! are pushed into that room — which a writer reporting more would grow
//! infallibly; and nothing of libavformat's, which these roads call only
//! to resolve the name, allocating nothing.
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
//! **A stream of no packet** is no stream a reader opens — an Ogg
//! stream of headers alone, an MP3 file of its tag alone — so `finish`
//! refuses it by name on both roads ([`OggRule::NothingWritten`],
//! [`MpegRule::NothingWritten`]), and both leave the sink the same way:
//! holding what the open wrote — Ogg's header pages, MPEG audio's tag —
//! and nothing after it, the end not written, no seek made.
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
//! # The clock rule
//!
//! Neither container counts a packet in the track's clock. An Ogg stream
//! counts in its own — Opus's 48 kHz, the sample rate of Vorbis and FLAC,
//! the frame rate of Theora and VP8 — and an MPEG audio stream writes no
//! time at all: a reader counts each frame's from the samples before it.
//! So an audio packet's place is the stream's running count of samples,
//! and its times are only judged against that count, at the precision of
//! the track's clock, by one rule both roads share ([`agrees`]): a time
//! agrees with a count of the stream's ticks where that count, at the
//! nearest tick of the track's clock, is the time. Where a track's tick
//! is longer than a sample — a Matroska millisecond over 44.1 kHz — the
//! count rounds to the millisecond the track states; where it is
//! shorter, the time must land on the sample. A duration is judged the
//! same way against the samples the packet holds, and a frame of video —
//! which no count of samples places — against the nearest tick of its
//! stream's frame rate.
//!
//! The count is anchored at the stream's time origin — where its first
//! sample is presented, before any the decoder drops: Opus's pre-skip
//! (OpusHead, and the skip the first packet's side data states), an
//! MPEG encoder's delay, the first Vorbis packet's own duration. A track
//! whose tick is coarser than a sample states its first time to the
//! tick, not to the sample, so the anchor is every count of samples the
//! first time agrees with ([`Span`]), narrowed by each time after it:
//! the stream's origin where the span holds it, else the count every
//! time so far agrees with.
//!
//! A time that agrees is written at the count, and nothing is reported:
//! a reader reads it back in the track's own tick. One within one tick
//! of the track's clock of it ([`within_a_tick`]) — a Matroska
//! millisecond, or a tick of whatever clock the track counts, 40 ms of
//! one of 1/25 — is what FFmpeg's own `-c copy` writes, rescaling each
//! time to the coarser tick with `av_rescale_delta`
//! (libavutil/mathematics.c 168–189): it is written at the count and
//! reported by name, once per track, with the largest move — the time
//! offered, at its nearest tick of the stream's clock, less the count —
//! ([`Uncarried::TimesMoved`]). A duration is judged the same way
//! against the samples the packet presents: one within a tick of them is
//! written as them, its move on the same line. One further off is a gap
//! or an overlap, and never moved unsaid. Where the
//! container carries the difference exactly, and FFmpeg reads the same
//! times back, it is written; else it is refused by name, or — where the
//! container states no time to refuse it by — reported by name. Each
//! container decides by what FFmpeg reads back:
//!
//! - **Ogg audio** carries no gap and no overlap: oggoat (at its pinned
//!   revision) places each Opus, Vorbis and FLAC packet where the one
//!   before ended (`mapping::follows`), as FFmpeg's reader times a page's
//!   packets back from its position, one after the other. A gap or an
//!   overlap is refused by name — oggoat's
//!   [`OggPacketRule::Gap`] or
//!   [`Overlap`](super::OggPacketRule::Overlap), the count it expected and
//!   the tick offered, where the offered time lands on a tick of the
//!   stream's clock, else [`FfmpegMuxRefusal::ClockInexact`]. While a
//!   stream's anchor is still more than one count, its packets are held
//!   — at most `HOLD_PACKETS` (64) per audio stream, room reserved, and
//!   fallibly, at the open — and written once one anchor is chosen.
//! - **Ogg video** carries a gap — a frame's position states its own
//!   tick of the frame rate — so a frame is written at its time's nearest
//!   tick where that agrees with it; one between two ticks is refused by
//!   name ([`FfmpegMuxRefusal::ClockInexact`]), never rounded.
//! - **MPEG audio** states no time a reader reads: a frame is read where
//!   the samples before it end, whatever its time, and FFmpeg presents
//!   the first at zero. A time within a tick of the frames' count from
//!   zero is a move, as Ogg's ([`Uncarried::TimesMoved`]); one further is
//!   reported ([`Rewrite::Timeline`](super::Rewrite::Timeline)), and a
//!   duration other than the frame's samples
//!   ([`Rewrite::Durations`](super::Rewrite::Durations)).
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

use super::{
  CodedSideDataReadBack, FfmpegMuxRefusal, MuxFault, MuxStage, Refusal, Uncarried, is_cover_codec,
};

pub(super) mod mpeg;
mod mpeg_rules;
pub(super) mod ogg;
mod ogg_rules;

pub use mpeg_rules::{
  Id3v1Field, Id3v2Place, Id3v2Rule, LameRule, MpegChannelMode, MpegFrameRule, MpegHeaderRule,
  MpegLayer, MpegLoss, MpegOpenRule, MpegReader, MpegRule,
};
pub use ogg_rules::{
  OggCommentAt, OggCommentLoss, OggCommentRule, OggEndRule, OggHeaderRule, OggLoss, OggOpenRule,
  OggPacketRule, OggPageRule, OggReader, OggRule,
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
  OggCommentLoss(oggoat::comment::CommentLoss),
  OggReader(oggoat::mux::Reader),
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
      | Said::OggLoss(_)
      | Said::OggCommentLoss(_)
      | Said::OggReader(_) => GoatWriter::Oggoat,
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
      Said::OggCommentLoss(_) => "oggoat::comment::CommentLoss",
      Said::OggReader(_) => "oggoat::mux::Reader",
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
  /// a type of none — oggoat's report entry, a comment's loss — its
  /// `Debug`.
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
      Said::OggCommentLoss(said) => write!(f, "{said:?}"),
      Said::OggReader(said) => write!(f, "{said}"),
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

/// A packet's times, judged by the face, in the track's own clock.
#[derive(Debug, Clone, Copy)]
pub(super) struct Offered {
  /// The decode time, as offered: the face's next `last`.
  pub(super) dts: Timestamp,
  /// When the packet is presented: its presentation time, else its
  /// decode time.
  pub(super) presented: Timestamp,
  /// How long it lasts: `None` where it states no duration.
  pub(super) duration: Option<Timestamp>,
}

/// The face's rules over a packet offered to `track`: the track is one
/// the container takes packets for, of the kind offered, and its decode
/// times go forwards; the presentation time is the decode time where the
/// packet states none.
pub(super) fn count(
  faces: &[Option<Face>],
  track: TrackIndex,
  offered: TrackKind,
  (pts, dts, duration): (Option<Timestamp>, Option<Timestamp>, Option<Timestamp>),
) -> Result<Offered, Refusal> {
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
  Ok(Offered {
    dts,
    presented: pts.unwrap_or(dts),
    duration,
  })
}

/// Whether `at`, a time of the track's clock, agrees with `ticks` of
/// `clock`, the stream's: `ticks` counted at the nearest tick of the
/// track's clock is `at`. The one rule both roads judge a time by (see
/// [the clock rule](self#the-clock-rule)).
pub(super) fn agrees(ticks: i64, clock: Timebase, at: Timestamp) -> bool {
  clock.checked_rescale_with(ticks, at.timebase(), Rounding::Nearest) == Some(at.pts())
}

/// `at`, a time of the track's clock, in ticks of `clock`, the stream's:
/// `kept` — where the stream itself places it, its running count of
/// samples — where that agrees with `at`, else the tick nearest `at`;
/// with whether the ticks agree with `at`. `None` where no tick of `clock`
/// is near enough to count.
pub(super) fn on_clock(at: Timestamp, clock: Timebase, kept: Option<i64>) -> Option<(i64, bool)> {
  if let Some(kept) = kept
    && agrees(kept, clock, at)
  {
    return Some((kept, true));
  }
  let near = at
    .timebase()
    .checked_rescale_with(at.pts(), clock, Rounding::Nearest)?;
  Some((near, agrees(near, clock, at)))
}

/// The run of ticks of a stream's clock a time of the track's agrees with
/// ([`agrees`]): every tick from `lo` to `hi`, each counted at the
/// nearest tick of the track's clock as the time. Where a track's tick is
/// longer than a sample — a Matroska millisecond over 44.1 kHz — the run
/// is the samples that millisecond rounds from; where it is shorter, one
/// tick or none. A stream's anchor — where its count of samples starts —
/// is judged by these runs: the anchors every packet's time agrees with,
/// each run moved back by the samples before its packet, are the runs'
/// meet ([`Span::meet`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Span {
  /// The first tick of the run.
  pub(super) lo: i64,
  /// The last.
  pub(super) hi: i64,
}

impl Span {
  /// The ticks of `clock` that agree with `at`: found from the nearest,
  /// out to each end by doubling and then halving, the rule itself
  /// ([`agrees`]) judging every step — the ticks that round to one time
  /// are a run, rounding being monotone. `None` where no tick agrees, or
  /// none is near enough to count.
  pub(super) fn of(at: Timestamp, clock: Timebase) -> Option<Self> {
    let near = at
      .timebase()
      .checked_rescale_with(at.pts(), clock, Rounding::Nearest)?;
    if !agrees(near, clock, at) {
      return None;
    }
    let edge = |toward: i64| {
      let mut good = near;
      let mut step = 1i64;
      let bad = loop {
        let Some(tick) = step
          .checked_mul(toward)
          .and_then(|step| near.checked_add(step))
        else {
          return good;
        };
        if !agrees(tick, clock, at) {
          break tick;
        }
        good = tick;
        let Some(next) = step.checked_mul(2) else {
          return good;
        };
        step = next;
      };
      let (mut good, mut bad) = (i128::from(good), i128::from(bad));
      while (bad - good).abs() > 1 {
        let mid = good + (bad - good) / 2;
        // Between two ticks of an `i64`: an `i64`.
        if agrees(mid as i64, clock, at) {
          good = mid;
        } else {
          bad = mid;
        }
      }
      good as i64
    };
    Some(Self {
      lo: edge(-1),
      hi: edge(1),
    })
  }

  /// The ticks of `clock` a packet's time `at` is judged by as an anchor
  /// ([`Self::of`]) — but, where the track's clock is finer than `clock`,
  /// the ticks that lie one tick of the track's clock or less from `at`,
  /// each counted at the nearest tick of the track's clock: those that
  /// agree, and those a later packet's time is a move from
  /// ([`within_a_tick`]). A time on a clock finer than a sample may land
  /// on no sample's own tick, and still lie within a tick of one or two;
  /// a coarser clock's every tick holds samples that agree. `None` where
  /// none lies so near.
  pub(super) fn near(at: Timestamp, clock: Timebase) -> Option<Self> {
    let track = at.timebase();
    let finer = i128::from(track.num()) * i128::from(clock.den().get())
      < i128::from(clock.num()) * i128::from(track.den().get());
    if !finer {
      return Self::of(at, clock);
    }
    let within = |tick: i64| {
      clock
        .checked_rescale_with(tick, track, Rounding::Nearest)
        .and_then(|read| at.pts().checked_sub(read))
        .is_some_and(|off| off.abs() <= 1)
    };
    let near = track.checked_rescale_with(at.pts(), clock, Rounding::Nearest)?;
    if !within(near) {
      return None;
    }
    // A tick of `clock` is longer than one of the track's: three of them,
    // at most, lie within a tick of the track's of `at`.
    let (mut lo, mut hi) = (near, near);
    while let Some(tick) = lo.checked_sub(1)
      && within(tick)
    {
      lo = tick;
    }
    while let Some(tick) = hi.checked_add(1)
      && within(tick)
    {
      hi = tick;
    }
    Some(Self { lo, hi })
  }

  /// The run moved back by `by` ticks: the anchors a packet `by` ticks
  /// after the anchor agrees with.
  pub(super) fn back(self, by: i64) -> Option<Self> {
    Some(Self {
      lo: self.lo.checked_sub(by)?,
      hi: self.hi.checked_sub(by)?,
    })
  }

  /// The ticks both runs hold; `None` where they hold none in common.
  pub(super) fn meet(self, other: Self) -> Option<Self> {
    let (lo, hi) = (self.lo.max(other.lo), self.hi.min(other.hi));
    (lo <= hi).then_some(Self { lo, hi })
  }

  /// Whether the run holds `tick`.
  pub(super) const fn holds(self, tick: i64) -> bool {
    self.lo <= tick && tick <= self.hi
  }

  /// `tick` where the run holds it, else the run's end nearest it.
  pub(super) fn nearest(self, tick: i64) -> i64 {
    tick.clamp(self.lo, self.hi)
  }
}

/// The move of `at`, a time of the track's clock that does not agree
/// with `ticks` of `clock` but lies one tick of the track's clock or less
/// from them, counted at its nearest tick: `at` at the nearest tick of
/// `clock`, less `ticks`, in ticks of `clock` — what a reader of the
/// stream, which counts in them, reads moved. Such a time FFmpeg's stream
/// copy makes: it carries the times it shifts by `av_rescale_delta`
/// (`libavutil/mathematics.c` 168–189 in FFmpeg 9.0.1), which keeps a
/// count of samples of its own and takes each time from it, to either
/// side of the time's own rounding — a start, or a duration, a tick off.
/// `Some(0)` where the track's clock is finer than the stream's and `at`
/// lands on `ticks` all the same: it reads back as the count, and agrees
/// — no move ([`moved`]). `None` where `at` agrees, or lies further.
pub(super) fn within_a_tick(ticks: i64, clock: Timebase, at: Timestamp) -> Option<i64> {
  let read = clock.checked_rescale_with(ticks, at.timebase(), Rounding::Nearest)?;
  let off = at.pts().checked_sub(read)?;
  if off == 0 || off.abs() > 1 {
    return None;
  }
  at.timebase()
    .checked_rescale_with(at.pts(), clock, Rounding::Nearest)?
    .checked_sub(ticks)
}

/// Room in `lines`, asked for fallibly, for `others` lines and `moves`
/// lines of moves ([`Uncarried::TimesMoved`]): `moves` kept in
/// `move_lines`, the lines of moves the room holds, which each line of a
/// move pushed takes one of — so a move's line is pushed only within room
/// asked for it.
pub(super) fn reserve_lines(
  lines: &mut Vec<Uncarried>,
  move_lines: &mut usize,
  others: usize,
  moves: usize,
) -> Result<(), std::collections::TryReserveError> {
  lines.try_reserve(others.saturating_add(moves))?;
  *move_lines = moves;
  Ok(())
}

/// A move of [`within_a_tick`] as reported: `None` where it is zero —
/// the time reads back as the count, and agrees.
pub(super) const fn moved(by: i64) -> Option<i64> {
  if by == 0 { None } else { Some(by) }
}

/// The further of two moves, `a` where they are as far.
pub(super) const fn larger(a: Option<i64>, b: Option<i64>) -> Option<i64> {
  match (a, b) {
    (Some(a), Some(b)) if b.unsigned_abs() > a.unsigned_abs() => Some(b),
    (Some(a), _) => Some(a),
    (None, b) => b,
  }
}

/// [`on_clock`], where a time that does not agree is refused by name
/// ([`FfmpegMuxRefusal::ClockInexact`]), as is one no tick counts
/// ([`FfmpegMuxRefusal::Unrepresentable`]).
pub(super) fn ticks_of(
  track: TrackIndex,
  at: Timestamp,
  clock: Timebase,
  kept: Option<i64>,
) -> Result<i64, Refusal> {
  match on_clock(at, clock, kept) {
    Some((ticks, true)) => Ok(ticks),
    Some((_, false)) => Err(Refusal::Container(FfmpegMuxRefusal::ClockInexact {
      track,
      timestamp: at,
      clock,
    })),
    None => Err(Refusal::Container(FfmpegMuxRefusal::Unrepresentable {
      track,
      timestamp: at,
    })),
  }
}

/// The skip and the discard of skip-samples side data — two
/// little-endian 32-bit counts, then two reasons — where it holds the
/// ten bytes FFmpeg's writer reads (`mp3enc.c` 369 in FFmpeg 9.0.1).
pub(super) fn skip_samples(data: &[u8]) -> Option<(u32, u32)> {
  if data.len() < 10 {
    return None;
  }
  let skip = u32::from_le_bytes(data[0..4].try_into().ok()?);
  let discard = u32::from_le_bytes(data[4..8].try_into().ok()?);
  Some((skip, discard))
}

/// Each kind of coded side data `ticket` declares of `track` — replay
/// gain, a display's colour volume, whatever the track's parameters
/// carry — as a line of the open's report, once a kind: neither road
/// writes any, and FFmpeg's readers read none back
/// ([`Uncarried::CodedSideData`], [`CodedSideDataReadBack::Lost`]).
pub(super) fn coded_side_data_lost(
  track: TrackIndex,
  ticket: &mediaio_ffmpeg::CodecTicket,
  mut push: impl FnMut(Uncarried) -> Result<(), super::MuxOpenError>,
) -> Result<(), super::MuxOpenError> {
  let entries = ticket.coded_side_data();
  for (nth, entry) in entries.iter().enumerate() {
    let kind = entry.kind();
    if entries[..nth].iter().any(|earlier| earlier.kind() == kind) {
      continue;
    }
    push(Uncarried::CodedSideData {
      track,
      kind,
      name: mediaio_ffmpeg::extras::packet_side_data_name(kind),
      read_back: CodedSideDataReadBack::Lost,
    })?;
  }
  Ok(())
}

/// A copy of `report`, its room asked for fallibly: the report the open
/// answers beside the muxer, which keeps its own.
pub(super) fn report_copy(
  report: &super::MuxReport,
) -> Result<super::MuxReport, std::collections::TryReserveError> {
  let mut uncarried = Vec::new();
  uncarried.try_reserve_exact(report.uncarried.len())?;
  // Within the capacity just reserved: no allocation.
  uncarried.extend_from_slice(&report.uncarried);
  Ok(super::MuxReport { uncarried })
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
