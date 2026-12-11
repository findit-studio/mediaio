//! MPEG audio, through mpegoat (findit-studio/mediaio#98): `mp3`, of MP3,
//! and `mp2`, of MP2 — the two muxers libavformat names MPEG audio by,
//! each of the one codec it takes (`mp3enc.c` 590–596; `ff_mp2_muxer`,
//! `rawenc.c` 521–534, `FF_OFMT_FLAG_ONLY_DEFAULT_CODECS`, in FFmpeg
//! 9.0.1). No muxer libavformat names takes layer I, MP1, and so this
//! release names none: an MP1 track is refused as any codec the container
//! does not take ([`MuxOpenError::CodecNotCarried`]).
//!
//! # What each track becomes
//!
//! | track | `mp3` | `mp2` |
//! |---|---|---|
//! | the audio track — one, and only one ([`MpegOpenRule::AudioTracks`]) | its frames, one a packet, after the ID3v2 tag and the Xing frame | its frames, one a packet, and nothing else (`rawenc.c`) |
//! | its language | the ID3v2 tag's `TLAN`, which FFmpeg reads back as the file's `language`; an empty one reported ([`Uncarried::Language`]) | reported ([`Uncarried::Language`]) |
//! | its disposition | reported ([`Uncarried::Disposition`]) | reported |
//! | its coded side data — replay gain among it, which FFmpeg reads from a LAME tag or the ID3v2 tag's `REPLAYGAIN_*` | not written, reported ([`Uncarried::CodedSideData`], once a kind) | reported |
//! | the first attachment of a still image — JPEG, PNG, BMP | an `APIC` frame, front cover, which FFmpeg reads back as an attached picture after the audio; its filename and its disposition beyond the attached picture's reported | reported ([`Uncarried::Attachment`]) |
//! | any other attachment | reported ([`Uncarried::Attachment`]) | reported |
//! | a video, subtitle or data track, or audio of another codec | refused ([`MuxOpenError::CodecNotCarried`]) | refused |
//!
//! The `APIC` frame's picture type is always 3, front cover, which FFmpeg
//! reads back as the comment `Cover (front)`: mediaio's table states no
//! picture type, so none is lost. FFmpeg's own writer writes 0, `Other`,
//! where the stream's `comment` names no type (`id3v2enc.c` 379–385,
//! FFmpeg 9.0.1). Its MIME type is the codec's, not the attachment's
//! `mimetype` tag.
//!
//! FFmpeg's reader numbers the audio stream first and the cover's after
//! it, whatever the table's order: a track the table numbers otherwise is
//! reported ([`Uncarried::StreamOrder`]).
//!
//! Each chapter of `mp3` is a `CHAP` frame of the ID3v2 tag, under its
//! `CTOC`, titled with a `TIT2`, its start and end in milliseconds: one
//! no millisecond counts is reported ([`Uncarried::ChapterSpan`]), and so
//! is its id, which FFmpeg's reader numbers by the chapter's place
//! ([`Uncarried::ChapterId`]). `mp2` writes no chapter
//! ([`Uncarried::Chapter`]).
//!
//! # The Xing frame and the sink
//!
//! mpegoat reserves the Xing frame — with its LAME tag — before the first
//! frame, and fills it in at `finish`, the one seek back the stream owes
//! (`GoatSink::patch`). The sink is asked where it stands at open: one
//! that answers it cannot seek, a pipe, gets no Xing frame at all, and
//! what it would have held is reported by name (`MpegLoss::FrameCount`,
//! `SeekTable`, `AudioChecksum`, and at the end the delay and padding,
//! [`MpegLoss::Gapless`]). The LAME tag names the encoder `Lavf`, as
//! FFmpeg's own writer does where the stream states no encoder of its own
//! (`mp3enc.c` 248–259), which is the string FFmpeg and symphonia take the
//! delay and padding beside.
//!
//! # Times
//!
//! The stream writes no time: a reader counts every frame's time from the
//! frames before it — 1152 samples a frame of layer II, and of layer III
//! of MPEG-1, 576 of MPEG-2 and 2.5 — so each packet's presentation time
//! is judged against the samples written before it, by the rule both
//! roads share ([the clock rule](super#the-clock-rule)): a time is at its
//! place where the samples before it, at the nearest tick of the track's
//! clock, are the time — a Matroska millisecond's of 44.1 kHz, the
//! millisecond they round to; a clock finer than a sample's, the tick
//! the sample lands on. A time that disagrees cannot be written — no
//! frame states a time, and a gap is no frame. One within a tick of the
//! track's clock of its place, as FFmpeg's stream copy rounds one, is a
//! move, as Ogg's: reported once with the furthest, in samples
//! ([`Uncarried::TimesMoved`]), as is a duration within a tick of its
//! frame's samples — or of those its side data keeps — written as the
//! frame's; one that lands on the count's own sample, of a clock finer
//! than the samples, agrees. The first packet further from its place is
//! reported ([`Rewrite::Timeline`]), as a duration further from its
//! frame's samples is ([`Rewrite::Durations`]).
//!
//! The count runs from zero, where FFmpeg's reader puts the first frame,
//! whatever the source stated: it gives the stream a packet time of zero
//! at the first frame (`mp3dec.c` 393, FFmpeg 9.0.1), takes the LAME
//! tag's delay as the samples that frame skips (`start_skip_samples`,
//! 260–270), hands them on as the first packet's skip side data
//! (`demux.c` 1545–1556), and starts the stream that many samples later
//! (`start_time`). So a first packet the source presents elsewhere — an
//! encoder's before zero by its delay, as libmp3lame hands its first at
//! -1105 samples and FFmpeg's MP2 encoder at -481 (`mpegaudioenc.c` 96,
//! 784) — is reported ([`Rewrite::Timeline`]), its delay written where
//! the container carries one, `mp3`'s LAME tag; `mp2` carries none.
//!
//! **The trim.** A stream's encoder delay and padding are the LAME tag's,
//! made of the packets' trims as FFmpeg's writer makes them (`mp3enc.c`
//! 357–375; [`mpegoat::Gapless::from_skip_samples`]): the delay of the
//! samples the first packet skips — its skip-samples side data, or, where
//! it states none, the samples its time stands before the stream's
//! origin, the count of samples nearest it its time agrees with — less
//! the decoder's own 529; the padding of the samples the last packet
//! discards — its side data's, or the samples its duration falls short of
//! its frame's — and the decoder's 529. One the tag cannot hold is
//! refused by name with the packet ([`MpegRule::Gapless`]); a skip on
//! another packet than the first, and a discard on another than the
//! last, are not written and reported ([`Uncarried::SideData`], or
//! [`Rewrite::Durations`] where a duration stated it). A stream whose
//! first packet skips nothing is written with a delay of zero, as
//! FFmpeg's writer writes it, which its readers take as the decoder's own
//! 529 samples to drop: reported ([`Rewrite::DecoderDelayTrimmed`]).
//! `mp2` holds no trim: one stated is reported. Any other kind of packet
//! side data is not written, reported once a kind
//! ([`Uncarried::SideData`]).

use std::io::{Seek, Write};

use ffmpeg_next::ffi::AVPacketSideDataType;
use mediaencode::{
  MuxError,
  mediaspine::{
    Timebase, Timestamp,
    demuxer::{AudioTrackPacket, Chapter, TrackDisposition, TrackIndex, TrackKind},
    mediatime::Rounding,
    track::TrackDescription,
  },
};
use mediaio_ffmpeg::{
  CarrierOps, CodecId, CodecTicket, Ffmpeg, FfmpegCarrier,
  extras::{SideDataEntry, packet_side_data_name},
};
use mpegoat::{
  Chapter as Id3Chapter, Encoder, FrameHeader, FrameId, Gapless, Id3v2, Layer, Options, Picture,
  PictureType, Sink, TextFrame, Writer,
};
use smol_bytes::Utf8Bytes;

use super::{
  Face, GoatSink, Offered, Span, agrees, coded_side_data_lost, count, cover_mime, larger, moved,
  mpeg_rules::{LameRule, MpegFrameRule, MpegLoss, MpegOpenRule, MpegRule, Places},
  on_clock, report_copy, reserve_lines, skip_samples, within_a_tick,
};
use crate::mux::{
  ContainerName, FfmpegMuxRefusal, MP2, MuxFault, MuxOpenError, MuxReport, MuxStage, Refusal,
  Rewrite, SideDataFate, Uncarried, media_type_agrees,
};

/// The muxers libavformat names MPEG audio by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::mux) enum MpegFlavour {
  /// `mp3`: MP3, with its tags and its Xing frame.
  Mp3,
  /// `mp2`: MP2's frames alone.
  Mp2,
}

impl MpegFlavour {
  /// The flavour of the muxer libavformat resolved a name to; `None` of
  /// another muxer.
  pub(in crate::mux) fn of(muxer: &str) -> Option<Self> {
    Some(match muxer {
      "mp3" => Self::Mp3,
      "mp2" => Self::Mp2,
      _ => return None,
    })
  }

  const fn layer(self) -> Layer {
    match self {
      Self::Mp3 => Layer::III,
      Self::Mp2 => Layer::II,
    }
  }

  fn takes(self, codec: CodecId) -> bool {
    match self {
      Self::Mp3 => codec == CodecId::MP3,
      Self::Mp2 => codec == MP2,
    }
  }
}

/// The most report lines one packet adds beside its side data's kinds:
/// the writer's at the first frame — the Xing frame's three, free format
/// — and the timeline, the durations, a skip and a discard not written.
const PACKET_LINES: usize = 8;

/// The most report lines `finish` adds: the writer's at the end, and the
/// decoder's delay.
const END_LINES: usize = 16;

/// How a packet stated the samples its frame's end is trimmed by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trim {
  /// Its skip-samples side data.
  SideData,
  /// Its duration, short of its frame's samples.
  Duration,
}

/// What the road keeps of the stream as it is written.
#[derive(Debug, Clone, Copy, Default)]
struct Run {
  /// The frames written.
  frames: u64,
  /// Their samples.
  samples: i64,
  /// The anchors every packet's time agrees with, as far as one does:
  /// each packet's run of samples ([`Span::of`]), moved back by the
  /// samples before it, met — narrowed no more once a packet's run meets
  /// none of them, or none agrees with its time.
  anchors: Option<Span>,
  /// Whether `anchors` still narrows.
  narrowing: bool,
  /// The sample nearest the first packet's time.
  near: i64,
  /// The samples the first packet skips, where it states any or its
  /// anchor stands before zero.
  skip: Option<u32>,
  /// Whether `skip` is the anchor's, the first packet stating none.
  skip_of_anchor: bool,
  /// Whether a packet stated a delay or a padding.
  gapless: bool,
  /// The end trim the last packet stated: lost where another follows.
  trim: Option<Trim>,
  /// Whether a packet off its place was reported.
  timeline: bool,
  /// The report line of the times moved within a tick
  /// ([`Uncarried::TimesMoved`]), and the largest move in it, in the
  /// stream's samples.
  moved: Option<(usize, i64)>,
  /// Whether a duration other than its frame's was reported.
  durations: bool,
  /// Whether a trim not written was reported, of side data.
  trims: bool,
  /// The packet side-data kinds reported.
  sides: u64,
}

/// An MPEG audio muxer: mpegoat's writer, and the caller's sink.
pub(in crate::mux) struct MpegMuxer<W> {
  sink: GoatSink<W>,
  writer: Writer,
  container: ContainerName,
  report: MuxReport,
  /// The entries of the writer's report mirrored into `report`.
  synced: usize,
  /// The face's state of each track of the table; `None` of a track no
  /// packet is offered for.
  faces: Vec<Option<Face>>,
  /// The audio track.
  track: TrackIndex,
  /// What of the table the tag's places were made of.
  places: Places,
  /// The stream's layer.
  layer: Layer,
  /// The stream's clock, its samples: of the ticket's rate, then of the
  /// first frame's.
  clock: Timebase,
  run: Run,
  /// The lines of moves ([`Uncarried::TimesMoved`]) the last
  /// reservation of the report made room for and no move has taken
  /// ([`reserve_lines`]): the stream's first move is pushed only within
  /// them.
  move_lines: usize,
}

/// How a write failed: refused, the packet handed back; or a fault.
enum Failed {
  Refused(Refusal),
  Fault(MuxFault),
}

impl<W: Write + Seek> MpegMuxer<W> {
  /// Judges the table and opens the stream: the ID3v2 tag written into
  /// `sink`, the report of what is known at open answered.
  pub(in crate::mux) fn open<D: AsRef<[u8]>>(
    sink: W,
    container: ContainerName,
    flavour: MpegFlavour,
    tracks: &[TrackDescription<Ffmpeg, D, CodecTicket>],
    chapters: &[Chapter<Ffmpeg>],
  ) -> Result<(Self, MuxReport), MuxOpenError> {
    let layer = flavour.layer();
    // Layer I and II streams are frames alone: no tag.
    let tagged = layer == Layer::III;
    let mut lines: Vec<Uncarried> = Vec::new();
    let mut audio: Option<TrackIndex> = None;
    let mut found = 0;
    let mut language: Option<&str> = None;
    let mut cover: Option<(TrackIndex, &[u8], &'static str)> = None;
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
          match cover_mime(codec) {
            Some(mime) if tagged && cover.is_none() && !bytes.is_empty() => {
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
        TrackKind::Video | TrackKind::Subtitle | TrackKind::Data => {
          return Err(MuxOpenError::CodecNotCarried { track, codec });
        }
        TrackKind::Audio => {
          if !flavour.takes(codec) {
            return Err(MuxOpenError::CodecNotCarried { track, codec });
          }
          found += 1;
          if audio.is_some() {
            continue;
          }
          audio = Some(track);
          match description.language() {
            Some(tag) if tagged && !tag.as_str().is_empty() => language = Some(tag.as_str()),
            Some(tag) => push(
              &mut lines,
              Uncarried::Language {
                track,
                tag: tag.clone(),
              },
            )?,
            None => {}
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
    let Some(audio) = audio.filter(|_| found == 1) else {
      return Err(MuxOpenError::Mpeg {
        track: None,
        rule: MpegOpenRule::AudioTracks { found },
      });
    };
    let description = &tracks[audio.get()];
    let Some(clock) = u32::try_from(description.side_data().sample_rate())
      .ok()
      .and_then(sample_clock)
    else {
      return Err(MuxOpenError::ConfigurationInvalid {
        track: audio,
        codec: description.codec(),
      });
    };
    let places = Places {
      audio,
      cover: cover.map(|(track, _, _)| track),
    };
    // The streams as FFmpeg's reader numbers them: the audio first, then
    // the `APIC` frame's picture (`mp3dec.c`, `id3v2.c`), whatever the
    // table's order; each the table numbers otherwise, reported.
    for (track, read_as) in [(Some(audio), 0), (places.cover, 1)] {
      if let Some(track) = track
        && track.get() != read_as
      {
        push(&mut lines, Uncarried::StreamOrder { track, read_as })?;
      }
    }

    // The chapters, each a `CHAP` of its span in milliseconds and its
    // title; none in a stream of frames alone.
    let millis = Timebase::new(
      1,
      core::num::NonZeroI32::new(1000).expect("1000 is not zero"),
    );
    let mut spans: Vec<(u32, u32)> = Vec::new();
    let mut titles: Vec<[TextFrame<'_>; 1]> = Vec::new();
    if tagged {
      reserve(&mut spans, chapters.len())?;
      reserve(&mut titles, chapters.len())?;
    }
    for (index, chapter) in chapters.iter().enumerate() {
      if !tagged {
        push(&mut lines, Uncarried::Chapter { chapter: index })?;
        continue;
      }
      let (start, end) = (chapter.start(), chapter.end());
      if start.pts() < 0 || end < start {
        return Err(MuxOpenError::ChapterSpan { chapter: index });
      }
      let title = chapter.title().map_or("", Utf8Bytes::as_str);
      if title.contains('\0') {
        return Err(MuxOpenError::ChapterTitleWithNul { chapter: index });
      }
      let ms = |at: Timestamp| {
        at.checked_rescale_with(millis, Rounding::Nearest)
          .and_then(|ms| u32::try_from(ms.pts()).ok())
      };
      let (Some(start_ms), Some(end_ms)) = (ms(start), ms(end)) else {
        return Err(MuxOpenError::ChapterSpan { chapter: index });
      };
      // Within the capacity reserved above: no allocation.
      spans.push((start_ms, end_ms));
      titles.push([TextFrame::new(FrameId::TIT2, title)]);
      if chapter.id() != index as i64 {
        push(
          &mut lines,
          Uncarried::ChapterId {
            chapter: index,
            id: chapter.id(),
          },
        )?;
      }
      let exact = |at: Timestamp| {
        at.timebase()
          .checked_rescale_exact(at.pts(), millis)
          .is_some()
      };
      if !exact(start) || !exact(end) {
        push(&mut lines, Uncarried::ChapterSpan { chapter: index })?;
      }
    }
    let mut marks: Vec<Id3Chapter<'_>> = Vec::new();
    reserve(&mut marks, spans.len())?;
    for (index, &(start_ms, end_ms)) in spans.iter().enumerate() {
      // An untitled chapter is a `CHAP` of no `TIT2`: mpegoat reports it.
      let titled = chapters[index]
        .title()
        .is_some_and(|title| !title.is_empty());
      let text = if titled { &titles[index][..] } else { &[][..] };
      // Within the capacity reserved above: no allocation.
      marks.push(Id3Chapter::new(start_ms, end_ms, text));
    }

    // The tag: the language, the cover, the chapters.
    let text = language.map(|tag| [TextFrame::new(FrameId::TLAN, tag)]);
    let picture =
      cover.map(|(_, bytes, mime)| [Picture::new(mime, bytes).with_kind(PictureType::FrontCover)]);
    let mut tag = Id3v2::new();
    if let Some(text) = &text {
      tag = tag.with_text(text);
    }
    if let Some(picture) = &picture {
      tag = tag.with_pictures(picture);
    }
    if !marks.is_empty() {
      tag = tag.with_chapters(&marks);
    }
    let holds = text.is_some() || picture.is_some() || !marks.is_empty();

    // Where the sink stands: one that cannot seek gets no Xing frame.
    let mut sink = GoatSink::seeking(sink)?;
    let mut options = Options::new(layer).with_sink(if sink.seeks() {
      Sink::Seekable
    } else {
      Sink::Unseekable
    });
    if tagged {
      options = options.with_encoder(Encoder::LAVF);
      if holds {
        options = options.with_id3v2(tag);
      }
    }
    let (writer, mut head) = Writer::open(&options).map_err(|refusal| MuxOpenError::Mpeg {
      track: None,
      rule: MpegOpenRule::of(refusal, places),
    })?;

    let mut faces = Vec::new();
    reserve(&mut faces, tracks.len())?;
    faces.resize(tracks.len(), None);
    faces[audio.get()] = Some(Face {
      kind: TrackKind::Audio,
      last: None,
    });
    // Room for what the writer reported at open, for what a packet adds,
    // and for what the end adds: neither the first packet nor `finish`
    // asks for memory unless a packet's lines pass it.
    let at_open = writer.report().uncarried().len();
    reserve(&mut lines, at_open + PACKET_LINES + END_LINES)?;

    // The tag, before any frame.
    while let Some(run) = head.next() {
      sink.write(run, MuxStage::Header)?;
    }
    let mut muxer = Self {
      sink,
      writer,
      container,
      report: MuxReport { uncarried: lines },
      synced: 0,
      faces,
      track: audio,
      places,
      layer,
      clock,
      run: Run::default(),
      move_lines: 0,
    };
    muxer.sync_reserved();
    let report = report_copy(&muxer.report)
      .map_err(|_| oom_open(muxer.report.uncarried.len() * size_of::<Uncarried>()))?;
    Ok((muxer, report))
  }
}

impl<W: Write + Seek> MpegMuxer<W> {
  /// What the container could not carry: what the open answered, then
  /// what writing learned.
  pub(in crate::mux) const fn report(&self) -> &MuxReport {
    &self.report
  }

  /// The container: the muxer libavformat resolved the name to.
  pub(in crate::mux) const fn container(&self) -> &ContainerName {
    &self.container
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

  /// A packet of a kind no MPEG audio track is — a video's, a subtitle's,
  /// a data packet — refused by the face's rule, handed back.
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
    times: (Option<Timestamp>, Option<Timestamp>, Option<Timestamp>),
    data: &[u8],
    side_data: &[SideDataEntry],
  ) -> Result<(), Failed> {
    if self.sink.failed() {
      return Err(Failed::Refused(Refusal::Container(
        FfmpegMuxRefusal::OutputFailed,
      )));
    }
    let opens = self.run.frames == 0;
    let header = data
      .first_chunk::<4>()
      .and_then(|bytes| FrameHeader::parse(*bytes).ok());
    // The stream's clock: its samples, of the first frame's rate — one the
    // standard names, which counts a clock — else the open's, of the
    // ticket's rate, judged there.
    let clock = match header {
      Some(header) if opens => sample_clock(header.sample_rate()).unwrap_or(self.clock),
      _ => self.clock,
    };
    let Offered {
      dts,
      presented,
      duration,
    } = count(&self.faces, track, TrackKind::Audio, times).map_err(Failed::Refused)?;
    let unrepresentable = |timestamp| {
      Failed::Refused(Refusal::Container(FfmpegMuxRefusal::Unrepresentable {
        track,
        timestamp,
      }))
    };
    // The packet's times in the stream's samples (see the clock rule,
    // `goat`). The stream writes none: only where its first frame stands
    // is read — as the LAME tag's delay — so its anchor, the sample the
    // count starts at, is judged as Ogg's is, by every packet: the
    // anchors each one's time agrees with, moved back by the samples
    // before it, met. The duration is judged at the frame's samples where
    // it agrees with them.
    let samples = header.map_or(0, FrameHeader::samples);
    let near = presented
      .timebase()
      .checked_rescale_with(presented.pts(), clock, Rounding::Nearest)
      .ok_or_else(|| unrepresentable(presented))?;
    let run_of = Span::of(presented, clock).and_then(|span| span.back(self.run.samples));
    let (anchors, narrowing) = if opens {
      (run_of, run_of.is_some())
    } else if self.run.narrowing {
      match self
        .run
        .anchors
        .zip(run_of)
        .and_then(|(anchors, run)| anchors.meet(run))
      {
        Some(met) => (Some(met), true),
        None => (self.run.anchors, false),
      }
    } else {
      (self.run.anchors, false)
    };
    let near = if opens { near } else { self.run.near };
    // The anchor: the stream's origin, zero, where every time agrees with
    // it; else the anchor nearest the first packet's time.
    let anchor = anchors.map_or(near, |anchors| {
      if anchors.holds(0) {
        0
      } else {
        anchors.nearest(near)
      }
    });
    let refused =
      |rule| Failed::Refused(Refusal::Container(FfmpegMuxRefusal::Mpeg { track, rule }));

    // The trims the packet states: its skip-samples side data, else — of
    // the end — a duration short of its frame's samples.
    let skip_kind = AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32;
    let stated = side_data
      .iter()
      .find(|entry| entry.kind() == skip_kind)
      .and_then(|entry| skip_samples(entry.data()));
    let trimmed = self.layer == Layer::III;
    // The duration judged against the frame's samples — or, of a frame
    // whose side data discards some, against those it keeps — at the
    // precision of the track's clock: agreeing, or within a tick of it
    // ([`within_a_tick`]), the frame's, the move kept to report; else its
    // own count, at its nearest tick.
    let whole = i64::from(samples);
    let kept = stated
      .filter(|&(_, discard)| trimmed && discard > 0)
      .map(|(_, discard)| whole - i64::from(discard));
    let (counted, stretched) = match duration {
      None => (None, None),
      Some(stated) => {
        let agreeing =
          agrees(whole, clock, stated) || kept.is_some_and(|kept| agrees(kept, clock, stated));
        let within = if agreeing {
          None
        } else {
          within_a_tick(whole, clock, stated)
            .or_else(|| kept.and_then(|kept| within_a_tick(kept, clock, stated)))
        };
        let ticks = if within.is_some() {
          whole
        } else {
          on_clock(stated, clock, Some(whole))
            .ok_or_else(|| unrepresentable(stated))?
            .0
        };
        let ticks = u64::try_from(ticks).map_err(|_| {
          Failed::Refused(Refusal::Container(FfmpegMuxRefusal::NegativeDuration {
            track,
            duration: stated,
          }))
        })?;
        (Some(ticks), within)
      }
    };
    let short = counted
      .filter(|&duration| duration < u64::from(samples))
      .map(|duration| samples - duration as u32);
    let (discard, trim) = match (stated, short) {
      (Some((_, discard)), _) if discard > 0 => (Some(discard), Some(Trim::SideData)),
      (_, Some(short)) => (Some(short), Some(Trim::Duration)),
      // Side data that discards nothing: FFmpeg's writer pads by the
      // decoder's delay alone.
      (Some(_), None) => (Some(0), None),
      (None, None) => (None, None),
    };
    let skipped = stated.map_or(0, |(skip, _)| skip);
    // The first packet's skip: its side data's, or the samples its
    // anchor — an encoder's first packet's — stands before zero, as the
    // later packets narrow it, where the tag holds it.
    let of_anchor = (anchor < 0).then(|| u32::try_from(-anchor).unwrap_or(u32::MAX));
    let skip_of_anchor = if opens {
      skipped == 0
    } else {
      self.run.skip_of_anchor
    };
    let skip = if opens {
      if skipped > 0 {
        Some(skipped)
      } else {
        of_anchor
      }
    } else if skip_of_anchor
      && of_anchor.is_none_or(|skip| Gapless::from_skip_samples(skip, 0).is_ok())
    {
      of_anchor
    } else {
      self.run.skip
    };
    // The delay and padding the stream states, were this packet its last:
    // stated again at every packet once any states one, as FFmpeg's writer
    // takes the padding of the last packet alone, none where it states
    // none.
    let states = skip.is_some() || discard.is_some() || self.run.gapless;
    let gapless = if self.layer == Layer::III && states {
      let made = match skip {
        Some(skip) => Gapless::from_skip_samples(skip, discard.unwrap_or(0)).and_then(|made| {
          if discard.is_some() {
            Ok(made)
          } else {
            Gapless::new(u32::from(made.delay()), 0)
          }
        }),
        None => Gapless::new(
          0,
          discard.map_or(0, |discard| discard.saturating_add(Gapless::DECODER_DELAY)),
        ),
      };
      Some(made.map_err(|refusal| refused(MpegRule::Gapless(LameRule::of(refusal))))?)
    } else {
      None
    };

    // Room for what the packet adds to the report.
    let mut sides = 0u64;
    for entry in side_data {
      if entry.kind() != skip_kind && (self.run.sides | sides) & kind_bit(entry.kind()) == 0 {
        sides |= kind_bit(entry.kind());
      }
    }
    reserve_lines(
      &mut self.report.uncarried,
      &mut self.move_lines,
      sides.count_ones() as usize + PACKET_LINES,
      usize::from(self.run.moved.is_none()),
    )
    .map_err(|_| Failed::Refused(Refusal::Container(FfmpegMuxRefusal::OutOfMemory { track })))?;

    // The writer judges the frame whole before it changes.
    let Self { sink, writer, .. } = self;
    let yielded = writer
      .frame(data)
      .map_err(|refusal| refused(MpegRule::Frame(MpegFrameRule::of(refusal))))?;
    // Admitted: from here the packet is the file's.
    let stage = MuxStage::Write { track };
    for slice in yielded.slices() {
      sink.write(slice, stage).map_err(Failed::Fault)?;
    }
    if let Some(gapless) = gapless {
      writer.set_gapless(gapless);
      self.run.gapless = true;
    }
    if let Some(face) = &mut self.faces[track.get()] {
      face.last = Some(dts);
    }
    if opens {
      self.clock = clock;
      self.run.near = near;
      self.run.skip_of_anchor = skip_of_anchor;
    }
    self.run.skip = skip;
    self.run.anchors = anchors;
    self.run.narrowing = narrowing;
    let run = &mut self.run;
    let lines = &mut self.report.uncarried;
    // Within the capacity reserved above: no allocation.
    // FFmpeg reads each frame back where the samples before it end, from
    // zero — the first at zero, whatever delay the tag states, which it
    // reads as the first packet's skip (`mp3dec.c` 260–270, `demux.c`
    // 1545–1556 in FFmpeg 9.0.1): a time within a tick of the track's
    // clock of that is a move, as Ogg's (`within_a_tick`); one further is
    // reported, an encoder's first packet before zero among them.
    let mut moved_by = None;
    if !agrees(run.samples, clock, presented) {
      match within_a_tick(run.samples, clock, presented) {
        Some(by) => moved_by = moved(by),
        None if !run.timeline => {
          run.timeline = true;
          lines.push(Uncarried::Rewritten {
            track,
            rewrite: Rewrite::Timeline,
          });
        }
        None => {}
      }
    }
    // The move of its time, then of its duration — the frame's samples
    // either way — reported once a stream, with the furthest, the first
    // of two as far.
    if let Some(by) = larger(moved_by, stretched.and_then(moved)) {
      let line = Uncarried::TimesMoved {
        track,
        largest: Timestamp::new(by, clock),
      };
      match run.moved {
        None => {
          debug_assert!(self.move_lines > 0 && lines.len() < lines.capacity());
          self.move_lines = self.move_lines.saturating_sub(1);
          run.moved = Some((lines.len(), by));
          lines.push(line);
        }
        Some((at, largest)) if larger(Some(largest), Some(by)) != Some(largest) => {
          run.moved = Some((at, by));
          lines[at] = line;
        }
        Some(_) => {}
      }
    }
    let mut rewritten = |rewrite| lines.push(Uncarried::Rewritten { track, rewrite });
    // The end trim an earlier packet stated, which this one follows.
    let lost = run.trim.take();
    run.trim = trim;
    // A duration within a tick of its frame's is written as the frame's,
    // and moved; one that agrees with what the frame keeps, its trim's.
    let durations_kept = stretched.is_some()
      || duration.is_none_or(|duration| {
        agrees(whole, clock, duration)
          || (trimmed
            && discard.is_some_and(|discard| agrees(whole - i64::from(discard), clock, duration)))
      });
    if !run.durations && (!durations_kept || lost == Some(Trim::Duration)) {
      run.durations = true;
      rewritten(Rewrite::Durations);
    }
    run.frames += 1;
    run.samples = run.samples.saturating_add(i64::from(samples));
    // A trim the stream does not hold: a skip after the first packet, a
    // discard before the last, any of `mp2`'s.
    let side_lost =
      (stated.is_some() && !trimmed) || (!opens && skipped > 0) || lost == Some(Trim::SideData);
    if side_lost && !run.trims {
      run.trims = true;
      lines.push(Uncarried::SideData {
        track,
        kind: skip_kind,
        name: packet_side_data_name(skip_kind),
        fate: SideDataFate::Dropped,
      });
    }
    if sides != 0 {
      run.sides |= sides;
      for entry in side_data {
        let bit = kind_bit(entry.kind());
        if sides & bit != 0 {
          sides &= !bit;
          lines.push(Uncarried::SideData {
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

  /// Finishes the stream: its tail written, its Xing frame filled in at
  /// its place, and the sink handed back with the whole report.
  pub(in crate::mux) fn finish_into_sink(self) -> Result<(W, MuxReport), MuxFault> {
    let stage = MuxStage::Trailer;
    if self.sink.failed() {
      return Err(MuxFault::refused(stage, FfmpegMuxRefusal::OutputFailed));
    }
    let Self {
      mut sink,
      writer,
      mut report,
      synced,
      track,
      places,
      run,
      ..
    } = self;
    // A stream of no frame is no stream a reader opens — FFmpeg's finds
    // no two frames — so it is refused, as Ogg's is, the sink left with
    // what the open wrote, the tag, and nothing after it.
    if run.frames == 0 {
      return Err(MuxFault::refused(
        stage,
        FfmpegMuxRefusal::Mpeg {
          track,
          rule: MpegRule::NothingWritten,
        },
      ));
    }
    report
      .uncarried
      .try_reserve(END_LINES)
      .map_err(|_| MuxFault::refused(stage, FfmpegMuxRefusal::OutOfMemory { track }))?;
    let finished = writer.finish();
    match finished.patch() {
      Some(patch) => sink.patch(finished.tail(), patch.offset(), patch.bytes(), stage)?,
      None => sink.write(finished.tail(), stage)?,
    }
    // Within the capacity reserved above: no allocation.
    for &line in &finished.report().uncarried()[synced..] {
      report.uncarried.push(Uncarried::Mpeg {
        track,
        loss: MpegLoss::of(line, places),
      });
    }
    if finished.patch().is_some() && run.skip.is_none() {
      report.uncarried.push(Uncarried::Rewritten {
        track,
        rewrite: Rewrite::DecoderDelayTrimmed,
      });
    }
    let sink = sink.finish()?;
    Ok((sink, report))
  }

  /// The writer's report since the last call, mirrored into this one's,
  /// within room already reserved.
  fn sync_reserved(&mut self) {
    let all = self.writer.report().uncarried();
    for &line in &all[self.synced..] {
      self.report.uncarried.push(Uncarried::Mpeg {
        track: self.track,
        loss: MpegLoss::of(line, self.places),
      });
    }
    self.synced = all.len();
  }
}

impl<W> core::fmt::Debug for MpegMuxer<W> {
  fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
    f.debug_struct("MpegMuxer")
      .field("container", &self.container)
      .field("track", &self.track)
      .field("frames", &self.run.frames)
      .field("written", &self.sink.written())
      .finish_non_exhaustive()
  }
}

/// A packet side-data kind's bit in a track's set of kinds reported; the
/// kinds past 63 share the last.
fn kind_bit(kind: i32) -> u64 {
  1 << kind.clamp(0, 63)
}

/// The clock a stream of `rate` samples a second counts in; `None` of a
/// rate of none, or past an `i32`.
fn sample_clock(rate: u32) -> Option<Timebase> {
  let ticks = core::num::NonZeroI32::new(i32::try_from(rate).ok()?)?;
  Some(Timebase::new(1, ticks))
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
  MuxOpenError::Mpeg {
    track: None,
    rule: MpegOpenRule::OutOfMemory { bytes },
  }
}
