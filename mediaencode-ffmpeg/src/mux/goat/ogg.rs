//! Ogg, through oggoat (findit-studio/mediaio#97): `ogg`, `oga`, `ogv` and
//! `opus`, of Opus, Vorbis, FLAC, Theora and VP8.
//!
//! # What each track becomes
//!
//! | track | written as | what is reported |
//! |---|---|---|
//! | audio or video of a codec the flavour takes (`opus`: Opus; `oga`: Opus, Vorbis, FLAC; `ogg`, `ogv`: those and Theora, VP8) | a logical stream, its headers made by oggoat's mapping from the track's extradata — VP8's from its dimensions, its frame rate and its aspect ratio — and its comment of the track's language (`LANGUAGE`) | the disposition ([`Uncarried::Disposition`]); its coded side data — replay gain among it — which no stream holds ([`Uncarried::CodedSideData`], once a kind); a stream a reader numbers otherwise than the table ([`Uncarried::StreamOrder`]: a Theora stream's first page goes first, and a track not written moves the later ones); oggoat's report ([`OggLoss`]) |
//! | another codec, a subtitle or a data track | refused ([`MuxOpenError::CodecNotCarried`]) | — |
//! | an attachment of a still image — JPEG, PNG, BMP — the first one | a FLAC picture block, front cover, in the `METADATA_BLOCK_PICTURE` field of the comment of the stream a reader reads first, which FFmpeg's reader reads back as an attached picture after the timed streams | its filename ([`Uncarried::Filename`]); its disposition beyond the attached picture's |
//! | any other attachment | not written | [`Uncarried::Attachment`] |
//!
//! The picture block's type is always 3, front cover, which FFmpeg reads
//! back as the comment `Cover (front)`: mediaio's table states no
//! picture type, so none is lost. Its MIME type is the codec's
//! (`image/jpeg`, `image/png`, `image/bmp`), not the attachment's
//! `mimetype` tag.
//!
//! The chapters are written as `CHAPTERnnn` and `CHAPTERnnnNAME` into the
//! comment of the stream a reader reads first, each start in
//! milliseconds, numbered by their ids where every id is one a comment
//! states — 0 to 999, each above the one before — which a reader reads
//! back as the id; else by their places, each id reported
//! ([`Uncarried::ChapterId`]). Ogg keeps no chapter's end: FFmpeg's
//! reader ends each as `compute_chapters_end` (libavformat/demux.c
//! 2250–2285) does — sorted by start, then id, each ends where the next
//! start after its own begins, and the last at the file's end, the
//! latest a stream's last position reads back (`ogg_get_length`,
//! oggdec.c 653–720, through each mapping's own reading of a position),
//! a chapter starting past it ending where it starts. So a start no
//! millisecond counts is reported at the open, and, at the finish, every
//! chapter whose span read back so differs from the table's
//! ([`Uncarried::ChapterSpan`]).
//!
//! # Times
//!
//! Every packet's times are counted in its stream's clock — Opus's 48 kHz,
//! the sample rate of Vorbis and FLAC, the frame rate of Theora and VP8 —
//! which is not the track's, by the rule both roads share ([the clock
//! rule](super#the-clock-rule)). An audio packet is placed where the one
//! before it ended, the stream's running count of samples, anchored at
//! the stream's origin: minus Opus's pre-skip, or the skip the first
//! packet's side data states; minus the first Vorbis packet's samples;
//! zero for FLAC — else, where a track's tick is coarser than a sample,
//! the count every time so far agrees with, the packets held until one
//! count is left (`HOLD_PACKETS` at most, then the nearest). Where a
//! track's tick is finer than a sample — MPEG-TS's 90 kHz — a time may
//! land on no sample's own tick, and its anchors are the samples it lies
//! within a tick of, a first packet's as a later one's: the one it lands
//! on agrees, another is a move, and a time within a tick of no sample
//! is refused ([`FfmpegMuxRefusal::ClockInexact`]). Its time and
//! duration are judged against that count and the samples it holds at
//! the precision of the track's clock: one that agrees is written at the
//! count, and nothing is reported; one within a tick of the track's clock
//! — a time, or a duration, mid-stream or at the end — is written at the
//! count, as its samples, and reported once a track, the largest move
//! kept, in the stream's samples ([`Uncarried::TimesMoved`]); a time
//! further off is refused by name —
//! oggoat's [`OggPacketRule::Gap`](super::OggPacketRule::Gap) or
//! [`Overlap`](super::OggPacketRule::Overlap), as an Ogg audio stream
//! carries neither, or [`FfmpegMuxRefusal::ClockInexact`] where the time
//! lands on no tick of the stream's clock. A stream whose times land on
//! no sample's own tick tolerates less jitter: its count stands at the
//! sample nearest its first time, up to most of a tick from it, so a
//! later time a tick to the other side lies more than a tick from the
//! count, and is refused so by name, where on a stream whose times land
//! on its samples' ticks it is a move. A frame of video is written at
//! the tick of its frame rate its time agrees with; one between two ticks
//! is refused ([`FfmpegMuxRefusal::ClockInexact`]), never rounded — VP8's
//! rate the track's frame rate, else its ticket's, else a tick of its
//! time base, in the order FFmpeg's writer takes them (see
//! `vp8_frame_rate`). A
//! duration shorter than the samples a packet holds is an end trim — the
//! duration skip-samples side data states, as FFmpeg's encoders and
//! readers state it — or the block's whole samples beside it, as
//! Matroska keeps them: the side data itself is not written, and is not
//! lost. Ogg states such a cut only as a stream's last position, so a
//! packet cut short ends its stream: a packet after it is refused, naming
//! the packet that ended it and the samples its discard cut
//! ([`OggRule::EndedByCut`]). A shorter duration — more than a tick
//! short — no side data states as a trim is refused at its packet
//! ([`OggPacketRule::DurationDisagrees`](super::OggPacketRule::DurationDisagrees)),
//! but a stream's first packet's, whatever the track's clock: Ogg places
//! a first packet by its end (a Vorbis stream's first presents no
//! sample), so the writer judges it, by the rule its place breaks. A
//! packet the stream cannot place where it starts is refused by that
//! rule — a FLAC stream cut from Matroska, which Ogg starts at zero alone,
//! as [`OggPacketRule::FlacStartsElsewhere`](super::OggPacketRule::FlacStartsElsewhere)
//! — before its duration is judged. Any other kind of packet side data is not
//! written, reported once a track and kind ([`Uncarried::SideData`]).
//!
//! # A FLAC stream's length
//!
//! A FLAC track's STREAMINFO block is written as its extradata hands it
//! over, whatever the sink: the block states the stream's samples, and
//! an MD5 of them, before any frame is written, and the stream is held to
//! them. A frame that ends past the samples it states is refused at that
//! frame ([`OggPacketRule::FlacPastTotal`](super::OggPacketRule::FlacPastTotal)),
//! and a stream that ends short of them at the finish
//! ([`OggEndRule::FlacShortOfTotal`](super::OggEndRule::FlacShortOfTotal)):
//! a reader would take the stream's length from the block and decode
//! another, and libFLAC fails the MD5 of samples the stream does not
//! hold. The caller hands exactly the frames the block states — or a
//! block restated before the open: a total of zero, a length not known,
//! with the MD5 zeroed, which states it is not known (RFC 9639, section
//! 8.2). A block of an MD5 and no total is written as handed over, and
//! reported ([`OggLoss::FlacMd5WithoutTotal`]).
//! A stream FFmpeg cuts from Matroska by copying (`-ss`, `-c copy`) keeps
//! the block of the whole stream, and is refused at the finish.
//!
//! A refusal at the finish consumes the muxer and does not hand the sink
//! back: the fault alone is returned, and no frame can be written after
//! it. The sink holds the pages written before it — the stream short of
//! its last pages, and of the page that ends it (no EOS) — a stream cut
//! short that readers can take for a whole one: of FFmpeg's `-ss 7.77`
//! cut of 20 s, FFmpeg's reader reads 616 of the 647 frames handed over,
//! a stream of 14.3 s, and libFLAC decodes them, the block's total
//! stated and its MD5 failed. The caller must discard that output.

use std::io::{Seek, Write};

use ffmpeg_next::ffi::AVPacketSideDataType;
use mediaencode::{
  MuxError,
  mediaspine::{
    Timebase, Timestamp,
    demuxer::{
      AudioTrackPacket, Chapter, TrackDisposition, TrackIndex, TrackKind, TrackParams,
      VideoTrackPacket,
    },
    mediatime::Rounding,
    track::TrackDescription,
  },
};
use mediaio_ffmpeg::{
  CodecId, CodecTicket, Ffmpeg, extras::SideDataEntry, extras::packet_side_data_name,
};
use oggoat::{
  comment::{Chapter as OggChapter, Comment},
  mapping::{Packet, Placed, flac, opus, theora, vorbis, vp8},
  mux::{Codec, Muxer as OggWriter, Options, Track},
  page::Serial,
};
use smol_bytes::Utf8Bytes;

use super::{
  Face, GoatSink, Offered, Span, agrees, coded_side_data_lost, count, cover_mime, larger, moved,
  ogg_rules::{OggLoss, OggOpenRule, OggRule},
  report_copy, reserve_lines, skip_samples, ticks_of, within_a_tick,
};
use crate::mux::{
  ContainerName, FfmpegMuxRefusal, MuxFault, MuxOpenError, MuxReport, MuxStage, Refusal,
  SideDataFate, Uncarried, media_type_agrees, stream_extradata,
};

/// Theora, which `CodecId` names no constant for.
const THEORA: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_THEORA as i32);

/// The muxers libavformat names Ogg by, each its own set of codecs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::mux) enum OggFlavour {
  /// `ogg`: every codec.
  Ogg,
  /// `oga`: audio.
  Oga,
  /// `ogv`: every codec.
  Ogv,
  /// `opus`: Opus.
  Opus,
}

impl OggFlavour {
  /// The flavour of the muxer libavformat resolved a name to; `None` of
  /// another muxer.
  pub(in crate::mux) fn of(muxer: &str) -> Option<Self> {
    Some(match muxer {
      "ogg" => Self::Ogg,
      "oga" => Self::Oga,
      "ogv" => Self::Ogv,
      "opus" => Self::Opus,
      _ => return None,
    })
  }

  fn takes(self, codec: CodecId) -> bool {
    let audio = codec == CodecId::OPUS || codec == CodecId::VORBIS || codec == CodecId::FLAC;
    match self {
      Self::Opus => codec == CodecId::OPUS,
      Self::Oga => audio,
      Self::Ogg | Self::Ogv => audio || codec == THEORA || codec == CodecId::VP8,
    }
  }
}

/// A packet side-data kind's bit in a track's set of kinds reported; the
/// kinds past 63 share the last.
fn kind_bit(kind: i32) -> u64 {
  1 << kind.clamp(0, 63)
}

/// What the road keeps of a track the writer writes.
#[derive(Debug, Clone, Copy)]
struct Stream {
  /// The writer's track.
  writer: usize,
  /// The stream's clock.
  clock: Timebase,
  /// An audio stream's timeline, as the writer's own stands: what places
  /// a packet, and counts its samples, before the writer is asked — the
  /// timeline before any packet while the stream's anchor is open or
  /// pending. `None` of video.
  timeline: Option<Timeline>,
  /// Where the last packet written ended, in the stream's ticks: the
  /// running count of an audio stream's samples. `None` before the first
  /// packet written, and of video.
  end: Option<i64>,
  /// Where an audio stream's count starts.
  anchor: Anchor,
  /// The report line of the times moved ([`Uncarried::TimesMoved`]), and
  /// the largest move in it, in the stream's ticks.
  moved: Option<(usize, i64)>,
  /// How a reader reads the stream's last granule position as a time.
  granule: GranuleRead,
  /// Where the first packet written begins, in the stream's ticks.
  begins: Option<i64>,
  /// The packet written cut short, which ended the stream: every later
  /// packet is refused, naming it ([`OggRule::EndedByCut`]).
  cut: Option<Cut>,
  /// The packet side-data kinds reported.
  sides: u64,
}

/// An audio packet written cut short — its end discarded by its
/// skip-samples side data, or a first packet's duration short of its
/// samples — which ends an Ogg stream: Ogg states a cut only as a
/// stream's last granule position, the samples through its end, and
/// oggoat takes no packet after it.
#[derive(Debug, Clone, Copy)]
struct Cut {
  /// Its presentation time, as offered.
  at: Timestamp,
  /// The samples it holds.
  samples: u64,
  /// Those cut from its end.
  discarded: u64,
}

impl Cut {
  /// The cut `packet`, placed at `start` on `timeline`, makes, where it
  /// ends the stream: `placed` its place, `at` its time as offered.
  fn of(
    timeline: Timeline,
    packet: &[u8],
    start: i64,
    placed: &Placed,
    at: Timestamp,
  ) -> Option<Self> {
    if !placed.ends {
      return None;
    }
    let (_, whole) = timeline.place(&Packet::without_duration(packet, start))?;
    let samples = u64::try_from(whole.end.checked_sub(whole.start)?).ok()?;
    let kept = u64::try_from(placed.end.checked_sub(placed.start)?).ok()?;
    Some(Self {
      at,
      samples,
      discarded: samples.saturating_sub(kept),
    })
  }

  /// The refusal of a packet after it, of `track`.
  const fn refusal(self, track: TrackIndex) -> Refusal {
    Refusal::Container(FfmpegMuxRefusal::Ogg {
      track: Some(track),
      rule: OggRule::EndedByCut {
        at: self.at,
        samples: self.samples,
        discarded: self.discarded,
      },
    })
  }
}

impl Stream {
  /// The start and the duration FFmpeg's reader takes the stream to
  /// have, in the stream's ticks, its first packet written beginning at
  /// `begins` and its last granule position's time `last`
  /// (`ogg_get_length`, `oggdec.c` 653–720 in FFmpeg 9.0.1). The start is
  /// the granule position the first page's packets begin at, as each
  /// mapping's reader counts it back from that page's: an Opus stream's
  /// before its pre-skip is taken off (`oggparseopus.c` 165–202), a
  /// Vorbis stream's not before zero (`oggparsevorbis.c` 468–514), and
  /// FLAC's, Theora's and VP8's at the first packet's time. The duration
  /// is `last` less that start where the mapping's reader takes the start
  /// off it — Vorbis's, Theora's (`oggparsetheora.c` 198–201) and VP8's
  /// (`oggparsevp8.c` 126–129) — and `last` whole where none does: Opus's
  /// reader sets the start alone, and FLAC's has none, the start set from
  /// its first packet after (`ogg_get_length`'s second pass takes off
  /// none, a start not known in its first).
  fn read_span(&self, begins: i64, last: i64) -> (i64, i64) {
    match self.timeline {
      Some(Timeline::Opus(_, pre_skip)) => (begins.saturating_add(i64::from(pre_skip)), last),
      Some(Timeline::Flac(_)) => (begins, last),
      Some(Timeline::Vorbis(_)) => {
        let start = begins.max(0);
        (start, last.saturating_sub(start))
      }
      None => (begins, last.saturating_sub(begins)),
    }
  }
}

/// Where an audio stream's count of samples starts: its first packet's
/// tick — the anchor (see [the module](self), on the anchor).
#[derive(Debug, Clone, Copy)]
enum Anchor {
  /// No packet yet.
  Open,
  /// Packets held, the anchor not yet settled.
  Pending(Pending),
  /// Settled: each packet is counted where the one before ended.
  Counting,
}

/// An audio stream whose anchor is not settled: the anchors every packet
/// held agrees with, and the one they are placed from.
#[derive(Debug, Clone, Copy)]
struct Pending {
  /// The anchors every packet held agrees with: each packet's run of
  /// ticks ([`Span::near`]), moved back by the samples before it, met.
  span: Span,
  /// The anchors a stream's own origin names, tried first: the samples the
  /// first packet's side data skips before zero, and the codec's —
  /// Opus's pre-skip before zero, a Vorbis first packet's end at zero,
  /// FLAC's zero.
  origins: [Option<i64>; 2],
  /// The tick nearest the first packet's time.
  near: i64,
  /// The anchor the packets held are placed from: one of `span`.
  chosen: i64,
  /// The timeline after the packets held, placed from `chosen`.
  timeline: Timeline,
  /// Where the next packet starts, in ticks after the anchor.
  next: i64,
  /// The packets held.
  held: usize,
}

/// How FFmpeg's reader reads a stream's last granule position as the
/// time the stream ends (`ogg_get_length`, `libavformat/oggdec.c`
/// 653–720 in FFmpeg 9.0.1, through the codec's `gptopts`).
#[derive(Debug, Clone, Copy)]
enum GranuleRead {
  /// The position is the time: Opus (with its pre-skip), Vorbis, FLAC.
  Plain,
  /// Theora's: the key frame's count and the frames since it
  /// (`theora_gptopts`, `oggparsetheora.c` 147–171), counted from one
  /// before version 3.2.1.
  Theora { shift: u8, from_one: bool },
  /// VP8's: the frame's time, less one where an invisible frame states it
  /// (`vp8_gptopts`, `oggparsevp8.c` 79–98).
  Vp8,
}

impl GranuleRead {
  /// The time, in the stream's ticks, a reader reads `position` as.
  fn time(self, position: u64) -> i64 {
    let ticks = match self {
      Self::Plain => position,
      Self::Theora { shift, from_one } => {
        let key = position >> shift;
        let since = position & ((1u64 << shift) - 1);
        key + since + u64::from(!from_one)
      }
      Self::Vp8 => (position >> 32) - u64::from((position >> 30) & 3 == 0),
    };
    i64::try_from(ticks).unwrap_or(i64::MAX)
  }
}

/// A packet held while its stream's anchor is pending: its bytes, and its
/// place after the anchor.
struct HeldPacket<B> {
  track: TrackIndex,
  data: B,
  /// Its presentation time, as offered.
  at: Timestamp,
  /// Where it starts, in ticks after the anchor.
  offset: i64,
  /// Its duration as written, in ticks.
  duration: Option<u64>,
  /// The move of its duration, in the stream's ticks
  /// ([`within_a_tick`]).
  moved: Option<i64>,
}

/// The most packets an audio stream's anchor holds back while it is
/// pending (see [the module](self), on the anchor): their room is
/// reserved at open, fallibly, so holding one allocates nothing.
pub(in crate::mux) const HOLD_PACKETS: usize = 64;

/// What became of a packet the road took.
enum Step {
  /// Written.
  Written,
  /// Held, at its place after its stream's anchor.
  Held {
    at: Timestamp,
    offset: i64,
    duration: Option<u64>,
    moved: Option<i64>,
  },
}

/// An audio stream's timeline: oggoat's own rule, which the writer runs
/// over each packet, run here first — it is pure, and copied — to count
/// where the stream places a packet and the samples it holds.
#[derive(Debug, Clone, Copy)]
enum Timeline {
  /// Opus's, and its header's pre-skip.
  Opus(opus::Timeline, u16),
  Vorbis(vorbis::Timeline),
  Flac(flac::Timeline),
}

impl Timeline {
  /// The timeline of `codec`'s stream; `None` of video, which no count of
  /// samples places.
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  fn of(codec: &Codec<'_>) -> Option<Self> {
    match codec {
      Codec::Opus(head) => Some(Self::Opus(head.timeline(), head.pre_skip())),
      Codec::Vorbis(headers) => Some(Self::Vorbis(headers.timeline())),
      Codec::Flac(info) => Some(Self::Flac(info.timeline())),
      Codec::Theora(_) | Codec::Vp8(_) => None,
      // A codec a later revision adds: judged as a frame is, against the
      // nearest tick, and the writer's own rule judges the rest.
      _ => None,
    }
  }

  /// Where `packet` lies, and the timeline after it; `None` where the
  /// writer would refuse it.
  fn place(&self, packet: &Packet<'_>) -> Option<(Self, Placed)> {
    match self {
      Self::Opus(timeline, pre_skip) => timeline
        .place(packet)
        .ok()
        .map(|(next, placed)| (Self::Opus(next, *pre_skip), placed)),
      Self::Vorbis(timeline) => timeline
        .place(packet)
        .ok()
        .map(|(next, placed)| (Self::Vorbis(next), placed)),
      Self::Flac(timeline) => timeline
        .place(packet)
        .ok()
        .map(|(next, placed)| (Self::Flac(next), placed)),
    }
  }

  /// The anchor the stream's own origin names, of a first packet whose
  /// written duration is `first` ticks: Opus's pre-skip before zero, the
  /// end of a Vorbis first packet — which gives no sample — at zero,
  /// FLAC's zero.
  fn origin(&self, first: i64) -> i64 {
    match self {
      Self::Opus(_, pre_skip) => -i64::from(*pre_skip),
      Self::Vorbis(_) => -first,
      Self::Flac(_) => 0,
    }
  }
}

/// An Ogg muxer: oggoat's writer, and the caller's sink; `B` the bytes of
/// a packet, held while its stream's anchor is pending.
pub(in crate::mux) struct OggMuxer<W, B> {
  sink: GoatSink<W>,
  writer: OggWriter,
  container: ContainerName,
  report: MuxReport,
  /// The entries of the writer's report mirrored into `report`.
  synced: usize,
  /// The face's state of each track of the table; `None` of a track no
  /// packet is offered for.
  faces: Vec<Option<Face>>,
  /// Each track of the table the writer writes.
  streams: Vec<Option<Stream>>,
  /// The table's track of each of the writer's.
  tracks: Vec<TrackIndex>,
  /// The packets held while their streams' anchors are pending, in the
  /// order they came: room for [`HOLD_PACKETS`] an audio stream, reserved
  /// at open.
  held: Vec<HeldPacket<B>>,
  /// The lines of moves ([`Uncarried::TimesMoved`]) the last reservation
  /// of the report made room for and no move has taken
  /// ([`reserve_lines`]): a stream's first move is pushed only within
  /// them.
  move_lines: usize,
  /// Every chapter as FFmpeg's reader reads it back, in the order its
  /// `compute_chapters_end` sorts them: judged at `finish`, where the
  /// file's end is known.
  chapters: Vec<ChapterRead>,
}

/// A chapter as FFmpeg's reader reads it back from the comment: its start
/// and number, and the end the table gave it — `None` where its span was
/// reported at open.
#[derive(Debug, Clone, Copy)]
struct ChapterRead {
  /// The chapter's place in the table.
  index: usize,
  /// Its start, in milliseconds.
  start: u64,
  /// The number its `CHAPTERnnn` field states, which the reader reads as
  /// its id.
  number: u16,
  /// The end the table gave it, in milliseconds, where it counts one
  /// exactly and its span was not reported at open.
  end: Option<u64>,
}

/// The most report lines one packet adds: the writer's — invisible frame
/// times, frame durations, pages late.
const PACKET_LINES: usize = 3;

/// A codec's track, its headers borrowed from the description.
struct Judged<'a> {
  track: TrackIndex,
  codec: Codec<'a>,
  kind: TrackKind,
}

impl<W: Write + Seek, B: AsRef<[u8]>> OggMuxer<W, B> {
  /// Judges the table and opens the stream: its header pages written into
  /// `sink`, the report of what is known at open answered.
  pub(in crate::mux) fn open<D: AsRef<[u8]>>(
    sink: W,
    container: ContainerName,
    flavour: OggFlavour,
    tracks: &[TrackDescription<Ffmpeg, D, CodecTicket>],
    chapters: &[Chapter<Ffmpeg>],
  ) -> Result<(Self, MuxReport), MuxOpenError> {
    let mut lines: Vec<Uncarried> = Vec::new();
    let mut judged: Vec<Judged<'_>> = Vec::new();
    let mut cover: Option<(TrackIndex, &[u8], &'static str)> = None;
    reserve(&mut judged, tracks.len())?;
    for (index, description) in tracks.iter().enumerate() {
      let track = TrackIndex::new(index);
      let codec = description.codec();
      if codec.raw() != description.side_data().codec_id() {
        return Err(MuxOpenError::TicketMismatch { track });
      }
      if description.kind() != TrackKind::Unknown
        && !media_type_agrees(
          description.kind(),
          description.side_data().codec_type(),
          codec.media_type(),
        )
      {
        return Err(MuxOpenError::MediaTypeMismatch { track });
      }
      if let Some(tag) = description.language()
        && tag.as_str().contains('\0')
      {
        return Err(MuxOpenError::TextWithNul {
          track,
          text: mediaio_ffmpeg::output::OutputText::Language,
        });
      }
      match description.kind() {
        TrackKind::Unknown => return Err(MuxOpenError::UnknownTrackKind { track }),
        TrackKind::Attachment => {
          let file = description.file();
          let bytes = file.map_or(&[][..], |file| file.payload().data().as_ref());
          let mime = cover_mime(codec);
          match mime {
            Some(mime) if cover.is_none() && !bytes.is_empty() => {
              cover = Some((track, bytes, mime));
              if let Some(filename) = file.and_then(|file| file.filename()) {
                push(
                  &mut lines,
                  Uncarried::Filename {
                    track,
                    filename: filename.clone(),
                  },
                )?;
              }
              let flags = description
                .disposition()
                .difference(TrackDisposition::ATTACHED_PIC);
              if !flags.is_empty() {
                push(&mut lines, Uncarried::Disposition { track, flags })?;
              }
              let added = TrackDisposition::ATTACHED_PIC.difference(description.disposition());
              if !added.is_empty() {
                push(
                  &mut lines,
                  Uncarried::DispositionAdded {
                    track,
                    flags: added,
                  },
                )?;
              }
            }
            _ => push(&mut lines, Uncarried::Attachment { track })?,
          }
        }
        TrackKind::Subtitle | TrackKind::Data => {
          return Err(MuxOpenError::CodecNotCarried { track, codec });
        }
        kind @ (TrackKind::Video | TrackKind::Audio) => {
          if !flavour.takes(codec) {
            return Err(MuxOpenError::CodecNotCarried { track, codec });
          }
          let codec = ogg_codec(track, codec, description)?;
          // Within the capacity reserved above: no allocation.
          judged.push(Judged { track, codec, kind });
          if let Some(tag) = description.language()
            && tag.as_str().is_empty()
          {
            push(
              &mut lines,
              Uncarried::Language {
                track,
                tag: tag.clone(),
              },
            )?;
          }
          let flags = description.disposition();
          if !flags.is_empty() {
            push(&mut lines, Uncarried::Disposition { track, flags })?;
          }
          coded_side_data_lost(track, description.side_data(), |line| {
            push(&mut lines, line)
          })?;
        }
      }
    }
    // The stream a reader reads first: a Theora stream's first page goes
    // first, else the table's first.
    let first = judged
      .iter()
      .position(|judged| matches!(judged.codec, Codec::Theora(_)))
      .unwrap_or(0);

    // The chapters, judged and counted in milliseconds, each numbered by
    // its id where every id is a number a comment states — up to 999, each
    // above the one before — which a reader reads back as the id; else by
    // its place, and an id it does not keep reported.
    let by_id = chapters
      .iter()
      .try_fold(-1i64, |last, chapter| {
        (chapter.id() > last && chapter.id() <= 999).then_some(chapter.id())
      })
      .is_some();
    let numbers = |index: usize| {
      let number = if by_id {
        chapters[index].id()
      } else {
        index as i64
      };
      u16::try_from(number).unwrap_or(u16::MAX)
    };
    let millis = Timebase::new(
      1,
      core::num::NonZeroI32::new(1000).expect("1000 is not zero"),
    );
    let in_millis = |time: Timestamp| {
      time
        .checked_rescale_with(millis, Rounding::Nearest)
        .and_then(|ms| u64::try_from(ms.pts()).ok())
    };
    // Every chapter as a reader reads it back, its end judged at `finish`
    // (`compute_chapters_end`, `libavformat/demux.c` 2250–2285 in FFmpeg
    // 9.0.1): sorted by start, then by id, each ends at the file's end
    // but where the next starts after it and before that end.
    let mut read: Vec<ChapterRead> = Vec::new();
    reserve(&mut read, chapters.len())?;
    let mut marks: Vec<OggChapter<'_>> = Vec::new();
    reserve(&mut marks, chapters.len())?;
    for (index, chapter) in chapters.iter().enumerate() {
      let (start, end) = (chapter.start(), chapter.end());
      if start.pts() < 0 || end < start {
        return Err(MuxOpenError::ChapterSpan { chapter: index });
      }
      let title = chapter.title().map(Utf8Bytes::as_str);
      if title.is_some_and(|title| title.contains('\0')) {
        return Err(MuxOpenError::ChapterTitleWithNul { chapter: index });
      }
      let Some(start_ms) = in_millis(start) else {
        return Err(MuxOpenError::ChapterSpan { chapter: index });
      };
      let number = numbers(index);
      let mut mark = OggChapter::new(number, start_ms);
      if let Some(title) = title {
        mark = mark.with_title(title);
      }
      // Within the capacity reserved above: no allocation.
      marks.push(mark);
      if i64::from(number) != chapter.id() {
        push(
          &mut lines,
          Uncarried::ChapterId {
            chapter: index,
            id: chapter.id(),
          },
        )?;
      }
      // A start or an end no millisecond counts is read back moved:
      // reported now. Any other end is judged at `finish`.
      let exact = |at: Timestamp| {
        at.timebase()
          .checked_rescale_exact(at.pts(), millis)
          .and_then(|ms| u64::try_from(ms).ok())
      };
      let end_ms = exact(start).and(exact(end));
      if end_ms.is_none() {
        push(&mut lines, Uncarried::ChapterSpan { chapter: index })?;
      }
      // Within the capacity reserved above: no allocation.
      read.push(ChapterRead {
        index,
        start: start_ms,
        number,
        end: end_ms,
      });
    }
    read.sort_unstable_by_key(|chapter| (chapter.start, chapter.number));

    // The cover, as a FLAC picture block in base64.
    let picture = match cover {
      Some((_, bytes, mime)) => Some(picture_field(bytes, mime)?),
      None => None,
    };

    // Each stream's comment: its language, and on the first the chapters
    // and the cover.
    let mut fields: Vec<[(&str, &str); 2]> = Vec::new();
    reserve(&mut fields, judged.len())?;
    for (nth, entry) in judged.iter().enumerate() {
      let language = tracks[entry.track.get()]
        .language()
        .map(Utf8Bytes::as_str)
        .filter(|tag| !tag.is_empty());
      let mut pair = [("", ""); 2];
      let mut at = 0;
      if let Some(tag) = language {
        pair[at] = ("LANGUAGE", tag);
        at += 1;
      }
      if nth == first
        && let Some(picture) = &picture
      {
        pair[at] = ("METADATA_BLOCK_PICTURE", picture.as_str());
      }
      // Within the capacity reserved above: no allocation.
      fields.push(pair);
    }
    let mut ogg_tracks: Vec<Track<'_>> = Vec::new();
    reserve(&mut ogg_tracks, judged.len())?;
    for (nth, entry) in judged.iter().enumerate() {
      let count = fields[nth]
        .iter()
        .filter(|(name, _)| !name.is_empty())
        .count();
      let mut comment = Comment::new().with_fields(&fields[nth][..count]);
      if nth == first {
        comment = comment.with_chapters(&marks);
      }
      // A serial a stream: its place in the writer's table, from 1.
      let serial = Serial::new(u32::try_from(nth + 1).unwrap_or(u32::MAX));
      // Within the capacity reserved above: no allocation.
      ogg_tracks.push(Track::new(serial, entry.codec).with_comment(comment));
    }
    let table = |nth: usize| {
      judged
        .get(nth)
        .map_or(TrackIndex::new(nth), |entry| entry.track)
    };
    let writer = OggWriter::open(&ogg_tracks, Options::new()).map_err(|refusal| {
      let (nth, rule) = OggOpenRule::of(refusal, table);
      MuxOpenError::Ogg {
        track: nth.map(table),
        rule,
      }
    })?;

    // The face's state, and the road's, of each track of the table.
    let mut faces = Vec::new();
    let mut streams = Vec::new();
    let mut writer_tracks = Vec::new();
    reserve(&mut faces, tracks.len())?;
    reserve(&mut streams, tracks.len())?;
    reserve(&mut writer_tracks, judged.len())?;
    let mut audio = 0;
    faces.resize(tracks.len(), None);
    streams.resize(tracks.len(), None);
    for (nth, entry) in judged.iter().enumerate() {
      let rate = entry.codec.tick_rate();
      let clock = clock_of(rate).ok_or(MuxOpenError::ConfigurationInvalid {
        track: entry.track,
        codec: tracks[entry.track.get()].codec(),
      })?;
      faces[entry.track.get()] = Some(Face {
        kind: entry.kind,
        last: None,
      });
      let timeline = Timeline::of(&entry.codec);
      audio += usize::from(timeline.is_some());
      streams[entry.track.get()] = Some(Stream {
        writer: nth,
        clock,
        timeline,
        end: None,
        anchor: Anchor::Open,
        moved: None,
        granule: granule_read(&entry.codec),
        begins: None,
        cut: None,
        sides: 0,
      });
      writer_tracks.push(entry.track);
      let read_as = writer.reader_index(nth).unwrap_or(nth);
      if read_as != entry.track.get() {
        push(
          &mut lines,
          Uncarried::StreamOrder {
            track: entry.track,
            read_as,
          },
        )?;
      }
    }
    if let Some((track, _, _)) = cover
      && track.get() != judged.len()
    {
      push(
        &mut lines,
        Uncarried::StreamOrder {
          track,
          read_as: judged.len(),
        },
      )?;
    }
    // Room for the packets every audio stream's anchor may hold.
    let mut held = Vec::new();
    reserve(&mut held, audio.saturating_mul(HOLD_PACKETS))?;
    drop(ogg_tracks);
    drop(fields);
    drop(marks);
    drop(picture);
    // Room for what the writer reported at open, for what a packet adds,
    // and for what the end adds: neither the first packet nor `finish`
    // asks for memory unless a packet's lines pass it.
    let at_open = writer.report().uncarried().len();
    reserve(&mut lines, at_open + PACKET_LINES + 2 * writer_tracks.len())?;

    let mut muxer = Self {
      sink: GoatSink::streaming(sink),
      writer,
      container,
      report: MuxReport { uncarried: lines },
      synced: 0,
      faces,
      streams,
      tracks: writer_tracks,
      held,
      move_lines: 0,
      chapters: read,
    };
    muxer.sync().map_err(|_| oom_open(0))?;
    // The header pages, every stream's, before any packet.
    let pages = muxer.writer.headers().map_err(|refusal| {
      MuxOpenError::Fault(MuxFault::refused(
        MuxStage::Header,
        muxer_refusal(refusal, &muxer.tracks),
      ))
    })?;
    drain(pages, &mut muxer.sink, MuxStage::Header)?;
    if muxer.writer.is_failed() {
      return Err(MuxOpenError::Fault(MuxFault::refused(
        MuxStage::Header,
        FfmpegMuxRefusal::Ogg {
          track: None,
          rule: OggRule::Failed,
        },
      )));
    }
    let report = report_copy(&muxer.report)
      .map_err(|_| oom_open(muxer.report.uncarried.len() * size_of::<Uncarried>()))?;
    Ok((muxer, report))
  }
}

impl<W: Write + Seek, B: AsRef<[u8]>> OggMuxer<W, B> {
  /// What the container could not carry: what the open answered, then
  /// what writing learned.
  pub(in crate::mux) const fn report(&self) -> &MuxReport {
    &self.report
  }

  /// The container: the muxer libavformat resolved the name to.
  pub(in crate::mux) const fn container(&self) -> &ContainerName {
    &self.container
  }

  /// A video packet, written or refused by name and handed back.
  // The face's own error, which hands the packet back whole.
  #[allow(clippy::result_large_err, clippy::type_complexity)]
  pub(in crate::mux) fn write_video(
    &mut self,
    packet: VideoTrackPacket<Ffmpeg, B>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, VideoTrackPacket<Ffmpeg, B>>> {
    let p = packet.packet();
    let outcome = self.write(
      packet.track(),
      TrackKind::Video,
      (p.pts(), p.dts(), p.duration()),
      p.data().as_ref(),
      p.extra().side_data(),
    );
    match outcome {
      // A frame is never held: no anchor counts it.
      Ok(_) => Ok(()),
      Err(Failed::Refused(refusal)) => Err(refusal.with_packet(packet)),
      Err(Failed::Fault(fault)) => Err(MuxError::Fault(fault)),
    }
  }

  /// An audio packet, written — or held, its stream's anchor pending —
  /// or refused by name and handed back.
  // The face's own error, which hands the packet back whole.
  #[allow(clippy::result_large_err, clippy::type_complexity)]
  pub(in crate::mux) fn write_audio(
    &mut self,
    packet: AudioTrackPacket<Ffmpeg, B>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, AudioTrackPacket<Ffmpeg, B>>> {
    let p = packet.packet();
    let outcome = self.write(
      packet.track(),
      TrackKind::Audio,
      (p.pts(), p.dts(), p.duration()),
      p.data().as_ref(),
      p.extra().side_data(),
    );
    match outcome {
      Ok(Step::Written) => Ok(()),
      Ok(Step::Held {
        at,
        offset,
        duration,
        moved,
      }) => {
        let (track, packet) = packet.into_parts();
        let (data, _) = packet.into_parts();
        // Within the room reserved at open: a stream holds
        // `HOLD_PACKETS` at most.
        debug_assert!(self.held.len() < self.held.capacity());
        self.held.push(HeldPacket {
          track,
          data,
          at,
          offset,
          duration,
          moved,
        });
        Ok(())
      }
      Err(Failed::Refused(refusal)) => Err(refusal.with_packet(packet)),
      Err(Failed::Fault(fault)) => Err(MuxError::Fault(fault)),
    }
  }

  /// A packet of a kind no Ogg track is — a subtitle's, a data packet —
  /// refused by the face's rule, handed back.
  pub(in crate::mux) fn refuse_kind<P>(
    &self,
    track: TrackIndex,
    offered: TrackKind,
    packet: P,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, P>> {
    let refusal = match count(&self.faces, track, offered, (None, None, None)) {
      Err(refusal) => refusal,
      // Never: no track of the table is of the kind.
      Ok(_) => Refusal::Portable(mediaencode::MuxRefusal::UnknownTrack { track }),
    };
    Err(refusal.with_packet(packet))
  }

  fn write(
    &mut self,
    track: TrackIndex,
    offered: TrackKind,
    times: (Option<Timestamp>, Option<Timestamp>, Option<Timestamp>),
    data: &[u8],
    side_data: &[SideDataEntry],
  ) -> Result<Step, Failed> {
    if self.sink.failed() {
      return Err(Failed::Refused(Refusal::Container(
        FfmpegMuxRefusal::OutputFailed,
      )));
    }
    let Offered {
      dts,
      presented,
      duration,
    } = count(&self.faces, track, offered, times).map_err(Failed::Refused)?;
    let Some(stream) = self.streams.get(track.get()).copied().flatten() else {
      // A track with a face has a stream.
      return Err(Failed::Refused(Refusal::Portable(
        mediaencode::MuxRefusal::UnknownTrack { track },
      )));
    };
    // The side data not written, each kind once a track.
    let skip_kind = AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
    let mut sides = 0u64;
    for entry in side_data {
      if entry.kind() != skip_kind && (stream.sides | sides) & kind_bit(entry.kind()) == 0 {
        sides |= kind_bit(entry.kind());
      }
    }
    // Room for those, the writer's lines, and — of an audio stream that
    // has reported none — a move's.
    let move_line = usize::from(stream.timeline.is_some() && stream.moved.is_none());
    reserve_lines(
      &mut self.report.uncarried,
      &mut self.move_lines,
      sides.count_ones() as usize + PACKET_LINES,
      move_line,
    )
    .map_err(|_| Failed::Refused(Refusal::Container(FfmpegMuxRefusal::OutOfMemory { track })))?;
    // The samples the packet's skip-samples side data skips before it and
    // discards at its end.
    let (skipped, discard) = side_data
      .iter()
      .find(|entry| entry.kind() == skip_kind)
      .and_then(|entry| skip_samples(entry.data()))
      .map_or((0, 0), |(skip, discard)| {
        (i64::from(skip), i64::from(discard))
      });
    let judged = Judging {
      track,
      clock: stream.clock,
      presented,
      stated: duration,
      data,
      skipped,
      discard,
    };

    // The anchor (see the module): a packet of an audio stream whose
    // anchor is open or pending is held where the anchor is not yet
    // settled, else the anchor is settled — the packets held written —
    // and the packet counted.
    // The stream's first packet, whatever its clock: one the stream's
    // anchor is open at.
    let first = matches!(stream.anchor, Anchor::Open);
    let settle = match (stream.timeline, stream.anchor) {
      (Some(initial), Anchor::Open) => judged.first(initial),
      (Some(initial), Anchor::Pending(pending)) => judged.next(initial, pending, &self.held),
      _ => Plan::Write { settle: None },
    };
    let (settle, nearest) = match settle {
      Plan::Hold(pending, offset, duration, moved) => {
        if let Some(face) = &mut self.faces[track.get()] {
          face.last = Some(dts);
        }
        if let Some(state) = &mut self.streams[track.get()] {
          state.anchor = Anchor::Pending(pending);
        }
        self.sides_dropped(track, sides, side_data);
        return Ok(Step::Held {
          at: presented,
          offset,
          duration,
          moved,
        });
      }
      Plan::Write { settle } => (settle, None),
      Plan::Nearest(near) => (None, Some(near)),
    };
    if let Some(pending) = settle {
      self.settle(track, pending).map_err(Failed::Fault)?;
    }
    let stream = self.streams[track.get()].expect("a track with a face has a stream");
    // A stream a packet cut short ended — this one's write, or the
    // settling of its packets held — takes no packet after it: refused,
    // naming the packet that ended it, as oggoat refuses it
    // (`TrackEnded`) without the cause.
    if let Some(cut) = stream.cut {
      return Err(Failed::Refused(cut.refusal(track)));
    }

    // The clock rule (see `goat`): an audio packet starts where the last
    // ended, the count, where its time agrees with it — or lies within a
    // tick of the track's clock of it, the move reported — and a frame at
    // the tick its time lands on; else at its time's nearest tick, which
    // the writer refuses where it is not the count. A stream's first
    // packet no anchor places is counted so from its nearest sample, as
    // though the count stood there: on a clock finer than a sample, its
    // time may land on none's own tick, and the rule its place breaks —
    // not the clock's — refuses it by name.
    let audio = stream.timeline.is_some();
    let (start, moved) = match stream.end.or(nearest) {
      Some(kept) if agrees(kept, stream.clock, presented) => (kept, None),
      Some(kept) if audio => match within_a_tick(kept, stream.clock, presented) {
        Some(by) => (kept, moved(by)),
        None => (
          ticks_of(track, presented, stream.clock, None).map_err(Failed::Refused)?,
          None,
        ),
      },
      _ => (
        ticks_of(track, presented, stream.clock, None).map_err(Failed::Refused)?,
        None,
      ),
    };
    // Its duration judged where the stream places it, whatever its time:
    // a packet's samples are its own.
    let (duration, stretched) = judged
      .duration(stream.timeline, stream.end.unwrap_or(start), first)
      .map_err(Failed::Refused)?;
    let moved = larger(moved, stretched);
    // A frame of no duration states none: a duration of zero would state
    // that it is cut to nothing.
    let ogg_packet = match duration {
      Some(0) if offered == TrackKind::Video => Packet::without_duration(data, start),
      _ => packet_at(data, start, duration),
    };
    // The timeline after the packet, as the writer's will stand.
    let placed = stream
      .timeline
      .and_then(|timeline| timeline.place(&ogg_packet));
    let Self {
      sink,
      writer,
      tracks,
      ..
    } = self;
    let pages = writer
      .write(stream.writer, ogg_packet)
      .map_err(|refusal| Failed::Refused(Refusal::Container(muxer_refusal(refusal, tracks))))?;
    // Admitted: from here the packet is the file's.
    let stage = MuxStage::Write { track };
    drain(pages, sink, stage).map_err(Failed::Fault)?;
    if writer.is_failed() {
      return Err(Failed::Fault(MuxFault::refused(
        stage,
        FfmpegMuxRefusal::Ogg {
          track: Some(track),
          rule: OggRule::Failed,
        },
      )));
    }
    if let Some(face) = &mut self.faces[track.get()] {
      face.last = Some(dts);
    }
    let state = self.streams[track.get()]
      .as_mut()
      .expect("a track with a face has a stream");
    state.begins.get_or_insert(start);
    if let (Some(before), Some((_, placed))) = (state.timeline, &placed) {
      state.cut = Cut::of(before, data, start, placed, presented);
    }
    if state.timeline.is_some() {
      state.anchor = Anchor::Counting;
      // Never `None` where the writer took the packet: its rule is the
      // same. Were it, the count is no longer known, and each later time
      // is judged alone — the writer's rule still holds it to the last.
      (state.timeline, state.end) = match placed {
        Some((timeline, placed)) => (Some(timeline), Some(placed.end)),
        None => (None, None),
      };
    }
    // Within the capacity reserved above: no allocation.
    if let Some(moved) = moved {
      self.note_move(track, moved);
    }
    self.sides_dropped(track, sides, side_data);
    self.sync_reserved();
    Ok(Step::Written)
  }

  /// A move of `track`'s times, in its stream's ticks: its line of the
  /// report ([`Uncarried::TimesMoved`]) added, within room reserved, or
  /// its `largest` kept the furthest — the first, of two as far.
  fn note_move(&mut self, track: TrackIndex, moved: i64) {
    let Some(state) = self.streams.get_mut(track.get()).and_then(Option::as_mut) else {
      return;
    };
    let line = Uncarried::TimesMoved {
      track,
      largest: Timestamp::new(moved, state.clock),
    };
    match state.moved {
      None => {
        let lines = &mut self.report.uncarried;
        debug_assert!(self.move_lines > 0 && lines.len() < lines.capacity());
        self.move_lines = self.move_lines.saturating_sub(1);
        state.moved = Some((lines.len(), moved));
        lines.push(line);
      }
      Some((at, largest)) if larger(Some(largest), Some(moved)) != Some(largest) => {
        state.moved = Some((at, moved));
        self.report.uncarried[at] = line;
      }
      Some(_) => {}
    }
  }

  /// Each kind of side data of `sides` a line of the report, its stream's
  /// set of kinds reported grown, within room reserved.
  fn sides_dropped(&mut self, track: TrackIndex, mut sides: u64, side_data: &[SideDataEntry]) {
    if sides == 0 {
      return;
    }
    if let Some(state) = &mut self.streams[track.get()] {
      state.sides |= sides;
    }
    for entry in side_data {
      let bit = kind_bit(entry.kind());
      if sides & bit != 0 {
        sides &= !bit;
        self.report.uncarried.push(Uncarried::SideData {
          track,
          kind: entry.kind(),
          name: packet_side_data_name(entry.kind()),
          fate: SideDataFate::Dropped,
        });
      }
    }
  }

  /// Settles `track`'s anchor at the one `pending` chose: every packet
  /// held written from it, in the order it came, and the stream counted
  /// from there. A packet held was placed from that anchor — its
  /// samples, its duration, the timeline's rule — before it was taken,
  /// and no rule of oggoat's pages refuses an audio packet its place
  /// admits: none for its size (only a stream's first packet, its header,
  /// written at the open), none for its position, which the timeline
  /// keeps from going back. So the writer refuses none; were it to, the
  /// packet is the file's, and its refusal a fault.
  fn settle(&mut self, track: TrackIndex, pending: Pending) -> Result<(), MuxFault> {
    let stage = MuxStage::Write { track };
    let Self {
      sink,
      writer,
      tracks,
      held,
      streams,
      ..
    } = self;
    let Some(stream) = streams.get_mut(track.get()).and_then(Option::as_mut) else {
      return Ok(());
    };
    // The timeline as each packet held finds it, from the stream's first:
    // where one ends the stream cut short, its cut is kept. And the moves
    // of the packets held, in the order they came, each one's time before
    // its duration: a time on a clock finer than a sample that lands off
    // the anchor's count, within a tick of it, is a move
    // ([`within_a_tick`]), as a later packet's is.
    let mut timeline = stream.timeline;
    let mut furthest = None;
    for entry in held.iter().filter(|entry| entry.track == track) {
      let start = pending.chosen.saturating_add(entry.offset);
      stream.begins.get_or_insert(start);
      furthest = larger(
        furthest,
        within_a_tick(start, stream.clock, entry.at).and_then(moved),
      );
      furthest = larger(furthest, entry.moved);
      let packet = packet_at(entry.data.as_ref(), start, entry.duration);
      if let Some(before) = timeline {
        timeline = before.place(&packet).map(|(after, placed)| {
          if stream.cut.is_none() {
            stream.cut = Cut::of(before, entry.data.as_ref(), start, &placed, entry.at);
          }
          after
        });
      }
      let pages = writer
        .write(stream.writer, packet)
        .map_err(|refusal| MuxFault::refused(stage, muxer_refusal(refusal, tracks)))?;
      drain(pages, sink, stage)?;
      if writer.is_failed() {
        return Err(MuxFault::refused(
          stage,
          FfmpegMuxRefusal::Ogg {
            track: Some(track),
            rule: OggRule::Failed,
          },
        ));
      }
    }
    held.retain(|entry| entry.track != track);
    stream.timeline = Some(pending.timeline);
    stream.end = Some(pending.chosen.saturating_add(pending.next));
    stream.anchor = Anchor::Counting;
    // Within the room the write or the finish that settles reserved.
    if let Some(furthest) = furthest {
      self.note_move(track, furthest);
    }
    self
      .sync()
      .map_err(|_| MuxFault::refused(stage, FfmpegMuxRefusal::OutOfMemory { track }))
  }

  /// Ends every stream, writes their last pages, and hands the sink back
  /// with the whole report: every anchor still pending settled first, its
  /// packets held written, and every chapter's end judged as FFmpeg's
  /// reader reads it back.
  pub(in crate::mux) fn finish_into_sink(mut self) -> Result<(W, MuxReport), MuxFault> {
    let stage = MuxStage::Trailer;
    if self.sink.failed() {
      return Err(MuxFault::refused(stage, FfmpegMuxRefusal::OutputFailed));
    }
    // Room for the moves of the packets still held: a line a stream that
    // has none.
    let first = self.tracks.first().copied().unwrap_or(TrackIndex::new(0));
    let moves = self
      .streams
      .iter()
      .flatten()
      .filter(|stream| matches!(stream.anchor, Anchor::Pending(_)) && stream.moved.is_none())
      .count();
    reserve_lines(&mut self.report.uncarried, &mut self.move_lines, 0, moves)
      .map_err(|_| MuxFault::refused(stage, FfmpegMuxRefusal::OutOfMemory { track: first }))?;
    for index in 0..self.streams.len() {
      if let Some(Stream {
        anchor: Anchor::Pending(pending),
        ..
      }) = self.streams[index]
      {
        self.settle(TrackIndex::new(index), pending)?;
      }
    }
    // The writer reports two lines a track at its end at most, and each
    // chapter a line.
    self
      .report
      .uncarried
      .try_reserve(2 * self.tracks.len() + self.chapters.len())
      .map_err(|_| MuxFault::refused(stage, FfmpegMuxRefusal::OutOfMemory { track: first }))?;
    let Self {
      sink,
      writer,
      tracks,
      ..
    } = &mut self;
    let pages = writer
      .finish()
      .map_err(|refusal| MuxFault::refused(stage, muxer_refusal(refusal, tracks)))?;
    drain(pages, sink, stage)?;
    if !writer.is_finished() {
      return Err(MuxFault::refused(
        stage,
        FfmpegMuxRefusal::Ogg {
          track: None,
          rule: OggRule::Failed,
        },
      ));
    }
    self.sync_reserved();
    self.chapter_ends();
    let sink = self.sink.finish()?;
    Ok((sink, self.report))
  }

  /// Each chapter whose end FFmpeg's reader reads back otherwise than the
  /// table gave it, reported ([`Uncarried::ChapterSpan`]), within room
  /// reserved. The reader ends each chapter, sorted by start and then by
  /// id, at the file's end — but where the next starts after it and
  /// before that end, at the next's start — and one that would end before
  /// it starts, or past no end the file states, where it starts
  /// (`compute_chapters_end`, `libavformat/demux.c` 2250–2285 in FFmpeg
  /// 9.0.1). The file's end is the latest any stream states, as the
  /// reader makes it: its start in microseconds at the nearest, plus its
  /// duration so rounded apart ([`Stream::read_span`];
  /// `update_stream_timings`, `demux.c` 1705–1797); then in milliseconds
  /// at the nearest (`av_rescale_q`).
  fn chapter_ends(&mut self) {
    let micros = Timebase::new(
      1,
      core::num::NonZeroI32::new(1_000_000).expect("a million is not zero"),
    );
    let millis = Timebase::new(
      1,
      core::num::NonZeroI32::new(1000).expect("1000 is not zero"),
    );
    let mut end_us: Option<i64> = None;
    for stream in self.streams.iter().flatten() {
      let Some(position) = self.writer.last_position(stream.writer) else {
        continue;
      };
      // A stream of no packet states no end.
      if position.get() == 0 {
        continue;
      }
      let Some(begins) = stream.begins else {
        continue;
      };
      let (start, duration) = stream.read_span(begins, stream.granule.time(position.get()));
      let us = |ticks| {
        stream
          .clock
          .checked_rescale_with(ticks, micros, Rounding::Nearest)
      };
      if let Some(us) = us(start)
        .zip(us(duration))
        .and_then(|(start, duration)| start.checked_add(duration))
      {
        end_us = Some(end_us.map_or(us, |end| end.max(us)));
      }
    }
    let file_end = end_us
      .filter(|&us| us > 0)
      .and_then(|us| micros.checked_rescale_with(us, millis, Rounding::Nearest))
      .and_then(|ms| u64::try_from(ms).ok());
    let chapters = &self.chapters;
    let moved = |nth: usize| {
      let chapter = chapters[nth];
      let Some(table_end) = chapter.end else {
        return false;
      };
      let mut end = file_end;
      if let Some(next) = chapters.get(nth + 1)
        && next.start > chapter.start
        && end.is_none_or(|end| next.start < end)
      {
        end = Some(next.start);
      }
      let read = end
        .filter(|&end| end >= chapter.start)
        .unwrap_or(chapter.start);
      read != table_end
    };
    // In the table's order.
    for index in 0..chapters.len() {
      if let Some(nth) = chapters.iter().position(|chapter| chapter.index == index)
        && moved(nth)
      {
        // Within the capacity reserved by `finish_into_sink`.
        self
          .report
          .uncarried
          .push(Uncarried::ChapterSpan { chapter: index });
      }
    }
  }

  /// The writer's report since the last call, mirrored into this one's,
  /// its room asked for fallibly.
  fn sync(&mut self) -> Result<(), std::collections::TryReserveError> {
    let new = self.writer.report().uncarried().len() - self.synced;
    self.report.uncarried.try_reserve(new)?;
    self.sync_reserved();
    Ok(())
  }

  /// [`Self::sync`] within room already reserved.
  fn sync_reserved(&mut self) {
    let all = self.writer.report().uncarried();
    for &line in &all[self.synced..] {
      let (nth, loss) = OggLoss::of(line);
      let track = nth
        .and_then(|nth| self.tracks.get(nth).copied())
        .unwrap_or(TrackIndex::new(nth.unwrap_or(0)));
      self.report.uncarried.push(Uncarried::Ogg { track, loss });
    }
    self.synced = all.len();
  }
}

impl<W, B> core::fmt::Debug for OggMuxer<W, B> {
  fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
    f.debug_struct("OggMuxer")
      .field("container", &self.container)
      .field("tracks", &self.tracks.len())
      .field("written", &self.sink.written())
      .finish_non_exhaustive()
  }
}

/// How a write failed: refused, the packet handed back; or a fault.
enum Failed {
  Refused(Refusal),
  Fault(MuxFault),
}

/// What becomes of a packet of an audio stream whose anchor is open or
/// pending.
enum Plan {
  /// Held: the stream's anchor still pending, as given; the packet's
  /// place after the anchor, its duration as written, and its duration's
  /// move.
  Hold(Pending, i64, Option<u64>, Option<i64>),
  /// Written, counted: the stream's anchor settled first where `settle`
  /// is pending — at its anchor, its packets held written.
  Write { settle: Option<Pending> },
  /// A stream's first packet no anchor places, counted from the sample
  /// nearest its time — one a tick of the track's clock or less from it
  /// ([`Span::near`]) — the anchor left open: written there, where the
  /// writer takes it, else refused by the rule its place breaks.
  Nearest(i64),
}

/// A packet offered to an audio stream, judged against its anchor.
struct Judging<'a> {
  track: TrackIndex,
  clock: Timebase,
  presented: Timestamp,
  stated: Option<Timestamp>,
  data: &'a [u8],
  /// The samples its skip-samples side data skips before it.
  skipped: i64,
  /// The samples its skip-samples side data discards at its end.
  discard: i64,
}

impl Judging<'_> {
  /// The packet's duration in the stream's ticks, where it states one,
  /// and its move where it is written otherwise than it states: judged
  /// against the samples it holds placed at `start` on `timeline` — less
  /// those its side data discards, an end trim, all of them where it
  /// discards that many and none where more, as FFmpeg's decoders take a
  /// discard — at the precision of the
  /// track's clock. A duration that agrees is written as those samples;
  /// one that lies within a tick of the track's clock of them, as FFmpeg's
  /// stream copy rounds one, is written as them too, its move returned
  /// ([`within_a_tick`]), mid-stream and at the end alike. A duration
  /// shorter than that is an end trim only where the side data discards
  /// the samples it lacks, as FFmpeg's encoders and readers state one: any
  /// other is refused by name, at the packet
  /// ([`OggPacketRule::DurationDisagrees`](super::OggPacketRule::DurationDisagrees)),
  /// but a stream's `first` packet's, whatever the track's clock: Ogg
  /// states no duration of its own for it — a Vorbis stream's first gives
  /// no sample, and an Opus stream's first cut short is the writer's to
  /// judge — and the writer judges it. A packet `timeline` does not place
  /// at `start` is given no duration: the writer refuses it by the rule it
  /// breaks, its place, before any of its duration.
  fn duration(
    &self,
    timeline: Option<Timeline>,
    start: i64,
    first: bool,
  ) -> Result<(Option<u64>, Option<i64>), Refusal> {
    let Some(stated) = self.stated else {
      return Ok((None, None));
    };
    let track = self.track;
    let samples = match timeline {
      Some(timeline) => match timeline
        .place(&Packet::without_duration(self.data, start))
        .and_then(|(_, placed)| placed.end.checked_sub(placed.start))
      {
        Some(samples) => Some(samples),
        // Not placed there: refused by its place.
        None => return Ok((None, None)),
      },
      None => None,
    };
    // What the packet presents: its samples, less those its side data
    // discards. The duration is judged against that — or, beside a
    // discard, against the samples whole, as Matroska states a block's
    // whose discard padding it keeps beside it — agreeing, or within a
    // tick, moved; else it is its own count, at its nearest tick.
    let (ticks, moved) = match samples {
      None => (ticks_of(track, stated, self.clock, None)?, None),
      Some(samples) => {
        // A discard of no more than the packet's samples, as FFmpeg's
        // decoders take one — all of them, the packet presenting none — and
        // one past them not at all (`decode.c` 400–415 in FFmpeg 9.0.1).
        let trims = self.discard > 0 && self.discard <= samples;
        let kept = if trims {
          samples - self.discard
        } else {
          samples
        };
        if agrees(kept, self.clock, stated) || (trims && agrees(samples, self.clock, stated)) {
          (kept, None)
        } else if let Some(by) = within_a_tick(kept, self.clock, stated).or_else(|| {
          trims
            .then(|| within_a_tick(samples, self.clock, stated))
            .flatten()
        }) {
          (kept, moved(by))
        } else {
          (ticks_of(track, stated, self.clock, Some(kept))?, None)
        }
      }
    };
    let ticks = u64::try_from(ticks).map_err(|_| {
      Refusal::Container(FfmpegMuxRefusal::NegativeDuration {
        track,
        duration: stated,
      })
    })?;
    if let Some(samples) = samples.and_then(|samples| u64::try_from(samples).ok())
      && !first
      && ticks < samples
      && i64::try_from(samples - ticks).ok() != Some(self.discard)
    {
      return Err(Refusal::Container(FfmpegMuxRefusal::Ogg {
        track: Some(track),
        rule: OggRule::Packet(super::OggPacketRule::DurationDisagrees {
          stated: ticks,
          samples,
        }),
      }));
    }
    Ok((Some(ticks), moved))
  }

  /// The packet placed at `start` on `timeline`: its duration as
  /// written, its move, the timeline after it, and where it ends; `None`
  /// where the writer would refuse it.
  fn placed(
    &self,
    timeline: Timeline,
    start: i64,
    first: bool,
  ) -> Option<(Option<u64>, Option<i64>, Timeline, i64)> {
    let (duration, moved) = self.duration(Some(timeline), start, first).ok()?;
    let (after, placed) = timeline.place(&packet_at(self.data, start, duration))?;
    Some((duration, moved, after, placed.end))
  }

  /// A stream's first packet: the anchors its time agrees with, and the
  /// one it is placed from — the stream's own origin where its time
  /// agrees with that, else its time's nearest tick. Held, the anchor
  /// pending, where more than one anchor agrees — of any size: oggoat
  /// refuses no audio packet for its size, only a stream's first, its
  /// header, at the open (`PageRefusal::FirstPacketTooLarge`); written now
  /// where one does; and counted from its own nearest tick — the writer's
  /// rule refusing it by name — where no anchor places it
  /// ([`Plan::Nearest`]).
  ///
  /// Where the track's clock is finer than a sample, a time may land on
  /// no sample's own tick — MPEG-TS's 90 kHz over 48 kHz Opus, a time in
  /// seven ticks of every fifteen — and no anchor agrees with it. Its
  /// anchors then are the samples a tick of the track's clock or less
  /// from it ([`Span::near`]), as a later packet's time is judged against
  /// the count ([`within_a_tick`]): one that lands on the anchor's count
  /// agrees, one that lands off it is a move, reported when the anchor
  /// settles. Where none of them places it, it is counted from the
  /// nearest of them, whatever its phase, and refused by the rule its
  /// place breaks — an Opus cut past its first packet's samples
  /// ([`OggPacketRule::OpusLateCut`](super::OggPacketRule::OpusLateCut)) on
  /// a time that lands on no sample's own tick as on one that does; and
  /// where no sample lies so near, it is refused by name
  /// ([`FfmpegMuxRefusal::ClockInexact`]).
  fn first(&self, initial: Timeline) -> Plan {
    let Some(span) = Span::near(self.presented, self.clock) else {
      return Plan::Write { settle: None };
    };
    let near = self
      .presented
      .timebase()
      .checked_rescale_with(self.presented.pts(), self.clock, Rounding::Nearest)
      .map_or(span.lo, |near| span.nearest(near));
    // The codec's origin, of the first packet's samples: placed at zero,
    // where every timeline places one but a cut Opus packet, whose origin
    // is its pre-skip's alone.
    let length = self
      .placed(initial, 0, true)
      .map_or(0, |(_, _, _, end)| end);
    let origins = [
      (self.skipped > 0).then_some(-self.skipped),
      Some(initial.origin(length)),
    ];
    let chosen = origins
      .into_iter()
      .flatten()
      .filter(|&anchor| span.holds(anchor))
      .chain([near])
      .find_map(|anchor| {
        self
          .placed(initial, anchor, true)
          .map(|placed| (anchor, placed))
      });
    let Some((chosen, (duration, moved, after, end))) = chosen else {
      return Plan::Nearest(near);
    };
    let pending = Pending {
      span,
      origins,
      near,
      chosen,
      timeline: after,
      next: end - chosen,
      held: 1,
    };
    if span.lo == span.hi {
      // Settled at the packet itself: written now, at the anchor.
      return Plan::Write {
        settle: Some(Pending {
          timeline: initial,
          next: 0,
          held: 0,
          ..pending
        }),
      };
    }
    Plan::Hold(pending, 0, duration, moved)
  }

  /// A packet of a stream whose anchor is pending: the anchors it agrees
  /// with, moved back by the samples held before it, met with those of
  /// the packets held. Held where more than one remains and the stream
  /// holds fewer than [`HOLD_PACKETS`]; the anchor settled, where one
  /// remains, at it — every packet held agreeing — and the packet
  /// counted after them; and settled where the meet is empty, the stream
  /// holds its bound, or no anchor places the packet, at the anchor the
  /// packets held were placed from, the packet counted after them, and
  /// written, moved, or refused there by the clock rule.
  fn next<B: AsRef<[u8]>>(
    &self,
    initial: Timeline,
    pending: Pending,
    held: &[HeldPacket<B>],
  ) -> Plan {
    let settle = Plan::Write {
      settle: Some(pending),
    };
    if pending.held >= HOLD_PACKETS {
      return settle;
    }
    let Some(span) = Span::near(self.presented, self.clock)
      .and_then(|span| span.back(pending.next))
      .and_then(|span| span.meet(pending.span))
    else {
      return settle;
    };
    // The anchor: the one chosen while the meet holds it; else the first
    // of the stream's origins and the first packet's nearest tick the
    // meet holds — or its end nearest that tick — from which every packet
    // held is placed as it was.
    let (chosen, timeline) = if span.holds(pending.chosen) {
      (pending.chosen, pending.timeline)
    } else {
      let found = pending
        .origins
        .into_iter()
        .flatten()
        .filter(|&anchor| span.holds(anchor))
        .chain([span.nearest(pending.near)])
        .find_map(|anchor| {
          replay(initial, anchor, self.track, held).map(|timeline| (anchor, timeline))
        });
      match found {
        Some(found) => found,
        None => return settle,
      }
    };
    let Some(start) = chosen.checked_add(pending.next) else {
      return settle;
    };
    let Some((duration, moved, after, end)) = self.placed(timeline, start, false) else {
      return settle;
    };
    if span.lo == span.hi {
      // Settled: every packet held agrees with the one anchor left, and
      // this one is counted after them.
      return Plan::Write {
        settle: Some(Pending {
          span,
          chosen,
          timeline,
          ..pending
        }),
      };
    }
    Plan::Hold(
      Pending {
        span,
        chosen,
        timeline: after,
        next: end - chosen,
        held: pending.held + 1,
        ..pending
      },
      pending.next,
      duration,
      moved,
    )
  }
}

/// The timeline after `track`'s packets held, placed from `anchor`;
/// `None` where one would not be placed there.
fn replay<B: AsRef<[u8]>>(
  initial: Timeline,
  anchor: i64,
  track: TrackIndex,
  held: &[HeldPacket<B>],
) -> Option<Timeline> {
  let mut timeline = initial;
  for entry in held.iter().filter(|entry| entry.track == track) {
    let start = anchor.checked_add(entry.offset)?;
    let (after, _) = timeline.place(&packet_at(entry.data.as_ref(), start, entry.duration))?;
    timeline = after;
  }
  Some(timeline)
}

/// A packet of `data` at `start`, of `duration` where it states one.
fn packet_at(data: &[u8], start: i64, duration: Option<u64>) -> Packet<'_> {
  match duration {
    Some(duration) => Packet::new(data, start, duration),
    None => Packet::without_duration(data, start),
  }
}

/// Every page of a call written into the sink, header then body. A sink
/// that fails leaves the rest unread: the writer fails with it.
fn drain<W: Write + Seek>(
  mut pages: oggoat::mux::Pages<'_, '_>,
  sink: &mut GoatSink<W>,
  stage: MuxStage,
) -> Result<(), MuxFault> {
  while let Some(page) = pages.next() {
    sink.write(page.header(), stage)?;
    sink.write(page.body(), stage)?;
  }
  Ok(())
}

/// oggoat's refusal of a call, by this crate's name, its track the
/// table's.
fn muxer_refusal(refusal: oggoat::mux::MuxRefusal, tracks: &[TrackIndex]) -> FfmpegMuxRefusal {
  let (nth, rule) = OggRule::of(refusal);
  FfmpegMuxRefusal::Ogg {
    track: nth.map(|nth| tracks.get(nth).copied().unwrap_or(TrackIndex::new(nth))),
    rule,
  }
}

/// Room for `more` entries, asked for fallibly at open.
fn reserve<T>(vec: &mut Vec<T>, more: usize) -> Result<(), MuxOpenError> {
  vec
    .try_reserve_exact(more)
    .map_err(|_| oom_open(more.saturating_mul(size_of::<T>())))
}

/// A line of the open's report, its room asked for fallibly.
fn push(lines: &mut Vec<Uncarried>, line: Uncarried) -> Result<(), MuxOpenError> {
  // Grown as a vector grows, not a line at a time: amortised.
  lines
    .try_reserve(1)
    .map_err(|_| oom_open(size_of::<Uncarried>()))?;
  // Within the capacity just reserved: no allocation.
  lines.push(line);
  Ok(())
}

/// The open's allocation of `bytes`, which failed.
fn oom_open(bytes: usize) -> MuxOpenError {
  MuxOpenError::Ogg {
    track: None,
    rule: OggOpenRule::OutOfMemory { bytes },
  }
}

/// The `METADATA_BLOCK_PICTURE` value of a front cover of `bytes`: a FLAC
/// picture block (RFC 9639, section 8.8), in base64 (RFC 4648, section
/// 4), allocated once, fallibly.
fn picture_field(bytes: &[u8], mime: &str) -> Result<String, MuxOpenError> {
  // Type, MIME length, MIME, description length (none), width, height,
  // depth, colours (none known), data length, data.
  let Ok(len) = u32::try_from(bytes.len()) else {
    return Err(oom_open(usize::MAX));
  };
  let head_len = 4 + 4 + mime.len() + 4 + 16 + 4;
  let block_len = head_len
    .checked_add(bytes.len())
    .ok_or_else(|| oom_open(usize::MAX))?;
  let encoded = block_len
    .div_ceil(3)
    .checked_mul(4)
    .ok_or_else(|| oom_open(usize::MAX))?;
  let mut head = [0u8; 4 + 4 + 16 + 4 + 16 + 4];
  let mut at = 0;
  let mut put = |field: &[u8]| {
    head[at..at + field.len()].copy_from_slice(field);
    at += field.len();
  };
  put(&3u32.to_be_bytes());
  // The MIME types named here are at most 10 bytes.
  put(&(mime.len() as u32).to_be_bytes());
  put(mime.as_bytes());
  put(&0u32.to_be_bytes());
  put(&[0; 16]);
  put(&len.to_be_bytes());
  debug_assert_eq!(at, head_len);
  let mut out = String::new();
  out
    .try_reserve_exact(encoded)
    .map_err(|_| oom_open(encoded))?;
  base64_into(&mut out, head[..head_len].iter().chain(bytes).copied());
  Ok(out)
}

/// `bytes` in base64 with padding, appended to `out` within its capacity.
fn base64_into(out: &mut String, bytes: impl Iterator<Item = u8>) {
  const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
  let mut group = [0u8; 3];
  let mut held = 0;
  let emit = |group: &[u8; 3], held: usize, out: &mut String| {
    let n = u32::from(group[0]) << 16 | u32::from(group[1]) << 8 | u32::from(group[2]);
    for i in 0..4 {
      if i <= held {
        out.push(char::from(ALPHABET[(n >> (18 - 6 * i)) as usize & 63]));
      } else {
        out.push('=');
      }
    }
  };
  for byte in bytes {
    group[held] = byte;
    held += 1;
    if held == 3 {
      emit(&group, 3, out);
      held = 0;
    }
  }
  if held > 0 {
    group[held..].fill(0);
    emit(&group, held, out);
  }
}

/// The clock oggoat counts a stream in, as a time base, its terms
/// reduced: a Theora header may state them past an `i32` where they
/// reduce within one, and oggoat writes it reduced
/// (`Uncarried::TheoraFrameRateReduced`) — it hands the terms over as
/// stated. `None` where they reduce to none within an `i32`, or count no
/// tick.
fn clock_of(rate: oggoat::mapping::TickRate) -> Option<Timebase> {
  let (mut a, mut b) = (rate.ticks, rate.seconds);
  while b != 0 {
    (a, b) = (b, a % b);
  }
  // `a` is the terms' greatest divisor; zero where both are.
  let (ticks, seconds) = (rate.ticks.checked_div(a)?, rate.seconds.checked_div(a)?);
  let seconds = i32::try_from(seconds).ok()?;
  let ticks = core::num::NonZeroI32::new(i32::try_from(ticks).ok()?)?;
  Some(Timebase::new(seconds, ticks))
}

/// How FFmpeg's reader reads the last granule position of `codec`'s
/// stream as its end.
#[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
fn granule_read(codec: &Codec<'_>) -> GranuleRead {
  match codec {
    Codec::Theora(headers) => GranuleRead::Theora {
      shift: headers.key_frame_shift(),
      from_one: headers.counts_frame_ends(),
    },
    Codec::Vp8(_) => GranuleRead::Vp8,
    Codec::Opus(_) | Codec::Vorbis(_) | Codec::Flac(_) => GranuleRead::Plain,
    // A codec a later revision adds: read as its position states.
    _ => GranuleRead::Plain,
  }
}

/// A track's codec, its headers made from the description: refused by
/// name where its mapping cannot write them.
fn ogg_codec<'a, D: AsRef<[u8]>>(
  track: TrackIndex,
  codec: CodecId,
  description: &'a TrackDescription<Ffmpeg, D, CodecTicket>,
) -> Result<Codec<'a>, MuxOpenError> {
  let extradata = stream_extradata(description);
  let header = |refusal| MuxOpenError::Ogg {
    track: Some(track),
    rule: OggOpenRule::Header(super::ogg_rules::OggHeaderRule::of(refusal)),
  };
  if codec != CodecId::VP8 && extradata.is_empty() {
    return Err(MuxOpenError::ConfigurationMissing { track, codec });
  }
  Ok(if codec == CodecId::OPUS {
    Codec::Opus(opus::Head::parse(extradata).map_err(header)?)
  } else if codec == CodecId::VORBIS {
    Codec::Vorbis(vorbis::Headers::from_extradata(extradata).map_err(header)?)
  } else if codec == CodecId::FLAC {
    // The block as handed over, the stream held to its total
    // ([the module](self#a-flac-streams-length)). A sink that seeks would
    // open with it restated to a total not known and its first page
    // restated at the finish to the samples written — oggoat's to write,
    // when it does.
    Codec::Flac(flac::StreamInfo::from_extradata(extradata).map_err(header)?)
  } else if codec == THEORA {
    Codec::Theora(theora::Headers::from_extradata(extradata).map_err(header)?)
  } else {
    let ticket = description.side_data();
    let (width, height) = match description.params() {
      TrackParams::Video(params) => (params.width(), params.height()),
      _ => (
        u32::try_from(ticket.width()).unwrap_or(0),
        u32::try_from(ticket.height()).unwrap_or(0),
      ),
    };
    let (Ok(width), Ok(height)) = (u16::try_from(width), u16::try_from(height)) else {
      return Err(MuxOpenError::Dimensions { track });
    };
    let rate = vp8_frame_rate(description);
    let mut header = vp8::Header::new(width, height, rate).map_err(header)?;
    let aspect = ticket.sample_aspect_ratio();
    if let (Ok(num), Ok(den)) = (u32::try_from(aspect.num()), u32::try_from(aspect.den()))
      && num > 0
      && den > 0
    {
      header = header
        .with_aspect_ratio(num, den)
        .map_err(|refusal| MuxOpenError::Ogg {
          track: Some(track),
          rule: OggOpenRule::Header(super::ogg_rules::OggHeaderRule::of(refusal)),
        })?;
    }
    Codec::Vp8(header)
  })
}

/// A VP8 stream's frame rate, frames a second as a fraction: the track's,
/// else its ticket's, else a tick of its time base; `(0, 1)` where none
/// is known, which oggoat refuses by name.
///
/// FFmpeg's writer, too, writes the stream's time base into the header as
/// its rate (`ogg_build_vp8_headers`, `libavformat/oggenc.c` 447–448 in
/// FFmpeg 9.0.1), first set to a tick of the stream's frame rate
/// (`r_frame_rate`) where its caller set one (439–446): a frame rate where
/// one is known, else the time base's tick — the order here, the track's
/// frame rate the one its demuxer read (`avg_frame_rate`), the ticket's
/// the encoder's. The header's rate is the stream's clock: a frame whose
/// time is on none of its ticks is refused by name
/// ([`FfmpegMuxRefusal::ClockInexact`]) rather than counted at the
/// nearest, as a caller of FFmpeg's writer would count it into the time
/// base the writer set. Where the rate is the time base's own, every time
/// lands on a tick.
fn vp8_frame_rate<D>(description: &TrackDescription<Ffmpeg, D, CodecTicket>) -> (u32, u32) {
  let positive = |num: i32, den: i32| match (u32::try_from(num), u32::try_from(den)) {
    (Ok(num), Ok(den)) if num > 0 && den > 0 => Some((num, den)),
    _ => None,
  };
  let stated = match description.params() {
    TrackParams::Video(params) => params
      .frame_rate()
      .and_then(|rate| positive(rate.num(), rate.den().get())),
    _ => None,
  };
  let ticket = description.side_data().framerate();
  let timebase = description.timebase();
  stated
    .or_else(|| positive(ticket.num(), ticket.den()))
    .or_else(|| positive(timebase.den().get(), timebase.num()))
    .unwrap_or((0, 1))
}
