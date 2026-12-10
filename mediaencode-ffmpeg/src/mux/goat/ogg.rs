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
//! reader ends each where the next by start begins — the first start
//! after its own, whatever the table's order — and the last at the file's
//! end. So a start no millisecond counts, an end other than that next
//! start, a start another chapter shares (FFmpeg's sort orders the two
//! as it may), and the last chapter's end every time, are reported
//! ([`Uncarried::ChapterSpan`]).
//!
//! # Times
//!
//! Every packet's times are counted in its stream's clock — Opus's 48 kHz,
//! the sample rate of Vorbis and FLAC, the frame rate of Theora and VP8 —
//! which is not the track's, by the rule both roads share ([the clock
//! rule](super#the-clock-rule)). An audio packet is placed where the one
//! before it ended, the stream's running count of samples, and its time
//! and duration are judged against that count and the samples it holds
//! at the precision of the track's clock: one that agrees is written at
//! the count, and nothing is reported; one that does not is refused by
//! name — oggoat's [`OggPacketRule::Gap`](super::OggPacketRule::Gap) or
//! [`Overlap`](super::OggPacketRule::Overlap), as an Ogg audio stream
//! carries neither, or [`FfmpegMuxRefusal::ClockInexact`] where the time
//! lands on no tick of the stream's clock. A frame of video is written at
//! the tick of its frame rate its time agrees with; one between two ticks
//! is refused ([`FfmpegMuxRefusal::ClockInexact`]), never rounded — VP8's
//! rate the track's frame rate, else its ticket's, else a tick of its
//! time base, in the order FFmpeg's writer takes them (see
//! `vp8_frame_rate`). A
//! duration shorter than the samples a packet holds is an end trim — the
//! duration skip-samples side data states, as FFmpeg's encoders and
//! readers state it: the side data itself is not written, and is not
//! lost. Any other kind of packet side data is not
//! written, reported once a track and kind ([`Uncarried::SideData`]).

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
  CarrierOps, CodecId, CodecTicket, Ffmpeg, FfmpegCarrier, extras::SideDataEntry,
  extras::packet_side_data_name,
};
use oggoat::{
  comment::{Chapter as OggChapter, Comment},
  mapping::{Packet, Placed, flac, opus, theora, vorbis, vp8},
  mux::{Codec, Muxer as OggWriter, Options, Track},
  page::Serial,
};
use smol_bytes::Utf8Bytes;

use super::{
  Face, GoatSink, Offered, coded_side_data_lost, count, cover_mime, first_start,
  ogg_rules::{OggLoss, OggOpenRule, OggRule},
  on_clock, report_copy, ticks_of,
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
  /// a packet, and counts its samples, before the writer is asked.
  /// `None` of video.
  timeline: Option<Timeline>,
  /// Where the last packet ended, in the stream's ticks: the running
  /// count of an audio stream's samples. `None` before the first packet,
  /// and of video.
  end: Option<i64>,
  /// The packet side-data kinds reported.
  sides: u64,
}

/// An audio stream's timeline: oggoat's own rule, which the writer runs
/// over each packet, run here first — it is pure, and copied — to count
/// where the stream places a packet and the samples it holds.
#[derive(Debug, Clone, Copy)]
enum Timeline {
  Opus(opus::Timeline),
  Vorbis(vorbis::Timeline),
  Flac(flac::Timeline),
}

impl Timeline {
  /// The timeline of `codec`'s stream; `None` of video, which no count of
  /// samples places.
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  fn of(codec: &Codec<'_>) -> Option<Self> {
    match codec {
      Codec::Opus(head) => Some(Self::Opus(head.timeline())),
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
      Self::Opus(timeline) => timeline
        .place(packet)
        .ok()
        .map(|(next, placed)| (Self::Opus(next), placed)),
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
}

/// An Ogg muxer: oggoat's writer, and the caller's sink.
pub(in crate::mux) struct OggMuxer<W> {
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

impl<W: Write + Seek> OggMuxer<W> {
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
    // Every chapter's start as a reader reads it, in order: FFmpeg's
    // reader ends each chapter where the next by start begins — the first
    // start after its own, in the starts sorted (`compute_chapters_end`,
    // `libavformat/demux.c` 2250–2285 in FFmpeg 9.0.1) — not where the
    // next of the table does.
    let mut starts: Vec<u64> = Vec::new();
    reserve(&mut starts, chapters.len())?;
    // Within the capacity reserved above: no allocation.
    starts.extend(
      chapters
        .iter()
        .filter_map(|chapter| in_millis(chapter.start())),
    );
    starts.sort_unstable();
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
      let exact = start
        .timebase()
        .checked_rescale_exact(start.pts(), millis)
        .is_some();
      // The end a reader reads: the first start after this one's, where no
      // other chapter starts with it — FFmpeg's sort puts the two in no
      // order it promises, and the first of them ends at the file's end —
      // and none of the last chapter's, which ends at the file's.
      let after = starts.partition_point(|&at| at <= start_ms);
      let alone = starts.partition_point(|&at| at < start_ms) + 1 == after;
      let end_ms = end
        .timebase()
        .checked_rescale_exact(end.pts(), millis)
        .and_then(|ms| u64::try_from(ms).ok());
      let abuts = alone && end_ms.is_some() && starts.get(after).copied() == end_ms;
      if !exact || !abuts {
        push(&mut lines, Uncarried::ChapterSpan { chapter: index })?;
      }
    }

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
      streams[entry.track.get()] = Some(Stream {
        writer: nth,
        clock,
        timeline: Timeline::of(&entry.codec),
        end: None,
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

impl<W: Write + Seek> OggMuxer<W> {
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
  pub(in crate::mux) fn write_video<C: FfmpegCarrier + CarrierOps>(
    &mut self,
    packet: VideoTrackPacket<Ffmpeg, C::Buffer>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, VideoTrackPacket<Ffmpeg, C::Buffer>>> {
    let p = packet.packet();
    let outcome = self.write(
      packet.track(),
      TrackKind::Video,
      (p.pts(), p.dts(), p.duration()),
      p.data().as_ref(),
      p.extra().side_data(),
    );
    match outcome {
      Ok(()) => Ok(()),
      Err(Failed::Refused(refusal)) => Err(refusal.with_packet(packet)),
      Err(Failed::Fault(fault)) => Err(MuxError::Fault(fault)),
    }
  }

  /// An audio packet, written or refused by name and handed back.
  // The face's own error, which hands the packet back whole.
  #[allow(clippy::result_large_err, clippy::type_complexity)]
  pub(in crate::mux) fn write_audio<C: FfmpegCarrier + CarrierOps>(
    &mut self,
    packet: AudioTrackPacket<Ffmpeg, C::Buffer>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, AudioTrackPacket<Ffmpeg, C::Buffer>>> {
    let p = packet.packet();
    let outcome = self.write(
      packet.track(),
      TrackKind::Audio,
      (p.pts(), p.dts(), p.duration()),
      p.data().as_ref(),
      p.extra().side_data(),
    );
    match outcome {
      Ok(()) => Ok(()),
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
  ) -> Result<(), Failed> {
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
    // The clock rule (see `goat`): an audio packet starts where the last
    // ended, the time judged against that count; a frame at the tick its
    // time lands on.
    // The samples the packet holds, as the writer counts them, which a
    // duration is judged against: placed at the count, or — the first
    // packet — at its own time.
    let held = |start: i64| {
      stream.timeline.and_then(|timeline| {
        timeline
          .place(&Packet::without_duration(data, start))
          .and_then(|(_, placed)| placed.end.checked_sub(placed.start))
      })
    };
    let kept = match stream.end {
      Some(end) => Some(end),
      None => on_clock(presented, stream.clock, None)
        .and_then(|(near, _)| first_start(presented, duration, held(near), stream.clock)),
    };
    let start = ticks_of(track, presented, stream.clock, kept).map_err(Failed::Refused)?;
    // Counted where the stream places the packet, whatever its time: a
    // packet's samples are its own.
    let held = held(stream.end.unwrap_or(start));
    let duration = match duration {
      None => None,
      Some(stated) => {
        let ticks = ticks_of(track, stated, stream.clock, held).map_err(Failed::Refused)?;
        Some(u64::try_from(ticks).map_err(|_| {
          Failed::Refused(Refusal::Container(FfmpegMuxRefusal::NegativeDuration {
            track,
            duration: stated,
          }))
        })?)
      }
    };
    // The side data not written, each kind once a track.
    let skip = AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
    let mut sides = 0u64;
    for entry in side_data {
      if entry.kind() != skip && (stream.sides | sides) & kind_bit(entry.kind()) == 0 {
        sides |= kind_bit(entry.kind());
      }
    }
    let new_lines = sides.count_ones() as usize + PACKET_LINES;
    self
      .report
      .uncarried
      .try_reserve(new_lines)
      .map_err(|_| Failed::Refused(Refusal::Container(FfmpegMuxRefusal::OutOfMemory { track })))?;
    // A frame of no duration states none: a duration of zero would state
    // that it is cut to nothing.
    let ogg_packet = match duration {
      Some(0) if offered == TrackKind::Video => Packet::without_duration(data, start),
      Some(duration) => Packet::new(data, start, duration),
      None => Packet::without_duration(data, start),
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
    if state.timeline.is_some() {
      // Never `None` where the writer took the packet: its rule is the
      // same. Were it, the count is no longer known, and each later time
      // is judged alone — the writer's rule still holds it to the last.
      (state.timeline, state.end) = match placed {
        Some((timeline, placed)) => (Some(timeline), Some(placed.end)),
        None => (None, None),
      };
    }
    // Within the capacity reserved above: no allocation.
    if sides != 0 {
      state.sides |= sides;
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
    self.sync_reserved();
    Ok(())
  }

  /// Ends every stream, writes their last pages, and hands the sink back
  /// with the whole report.
  pub(in crate::mux) fn finish_into_sink(mut self) -> Result<(W, MuxReport), MuxFault> {
    let stage = MuxStage::Trailer;
    if self.sink.failed() {
      return Err(MuxFault::refused(stage, FfmpegMuxRefusal::OutputFailed));
    }
    // The writer reports two lines a track at its end at most.
    let first = self.tracks.first().copied().unwrap_or(TrackIndex::new(0));
    self
      .report
      .uncarried
      .try_reserve(2 * self.tracks.len())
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
    let sink = self.sink.finish()?;
    Ok((sink, self.report))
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

impl<W> core::fmt::Debug for OggMuxer<W> {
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

/// The clock oggoat counts a stream in, as a time base; `None` past an
/// `i32`.
fn clock_of(rate: oggoat::mapping::TickRate) -> Option<Timebase> {
  let seconds = i32::try_from(rate.seconds).ok()?;
  let ticks = core::num::NonZeroI32::new(i32::try_from(rate.ticks).ok()?)?;
  Some(Timebase::new(seconds, ticks))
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
