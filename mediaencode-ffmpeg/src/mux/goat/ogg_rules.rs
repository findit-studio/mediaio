//! oggoat's refusals and losses, by this crate's names: each variant of
//! the writer's mapped one for one, and one a later revision adds kept as
//! the writer said it ([`Unnamed`]; see [the module](super)).

use oggoat::{
  comment::CommentRefusal,
  mapping::{EndRefusal, HeaderRefusal, PacketRefusal},
  mux::{MuxOpenError, MuxRefusal, Uncarried},
  page::PageRefusal,
};

use mediaencode::mediaspine::Timestamp;

use super::{Said, Unnamed};

/// What oggoat refused of a track's headers — its codec's extradata, or
/// the stream parameters this crate made of the track
/// ([`MuxOpenError::Ogg`](crate::mux::MuxOpenError::Ogg)): oggoat's
/// `mapping::HeaderRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggHeaderRule {
  /// The OpusHead is shorter than its fields.
  #[error("the OpusHead is {bytes} bytes, and needs {needed}")]
  OpusHeadTooShort {
    /// Its bytes.
    bytes: usize,
    /// The bytes its fields take.
    needed: usize,
  },
  /// An OpusHead of version 1 longer than its fields.
  #[error("an OpusHead of version {version} is {bytes} bytes, and its fields {fields}")]
  OpusHeadTooLong {
    /// Its version.
    version: u8,
    /// Its bytes.
    bytes: usize,
    /// The bytes its fields take.
    fields: usize,
  },
  /// An OpusHead that does not complete on the stream's first page.
  #[error("an OpusHead of {bytes} bytes does not complete on the first page ({most} at most)")]
  OpusHeadPastFirstPage {
    /// Its bytes.
    bytes: usize,
    /// The most the first page completes.
    most: usize,
  },
  /// Extradata that does not open with `OpusHead`.
  #[error("the Opus extradata does not open with `OpusHead`")]
  OpusHeadSignature,
  /// An OpusHead of a version a version-1 reader does not take.
  #[error("OpusHead version {version} is not compatible with version 1")]
  OpusHeadVersion {
    /// The version.
    version: u8,
  },
  /// An OpusHead channel mapping RFC 7845 does not allow.
  #[error("the OpusHead's channel mapping is not one RFC 7845 allows")]
  OpusChannelMapping,
  /// Vorbis or Theora extradata that is not three header packets.
  #[error("the extradata is not three header packets")]
  XiphHeaders,
  /// A Vorbis identification header no reader opens.
  #[error("the Vorbis identification header is not one a reader opens")]
  VorbisIdentification,
  /// A Vorbis setup header that does not read through to its modes.
  #[error("the Vorbis setup header does not read through to its modes")]
  VorbisSetup,
  /// FLAC extradata that is not a STREAMINFO block.
  #[error("the FLAC extradata is not a STREAMINFO block")]
  FlacStreamInfo,
  /// A FLAC comment block past its 24-bit length.
  #[error("a FLAC comment block of {bytes} bytes is past its 24-bit length")]
  FlacCommentTooLong {
    /// The block's bytes.
    bytes: usize,
  },
  /// A Theora identification header no reader opens.
  #[error("the Theora identification header is not one a reader opens")]
  TheoraIdentification,
  /// A Theora header packet longer than FFmpeg's reader keeps a header's
  /// length in.
  #[error(
    "a Theora header packet of {bytes} bytes: FFmpeg's reader keeps a header's length in 16 bits"
  )]
  TheoraHeaderTooLong {
    /// The packet's bytes.
    bytes: usize,
  },
  /// A Theora setup header that does not open `\x82theora`.
  #[error("the Theora setup header does not open `\\x82theora`")]
  TheoraSetup,
  /// A VP8 stream of no picture.
  #[error("a VP8 stream of {width}x{height} has no picture")]
  Vp8Dimensions {
    /// Its width.
    width: u16,
    /// Its height.
    height: u16,
  },
  /// A VP8 frame rate that counts no frame.
  #[error("a VP8 frame rate of {numerator}/{denominator} counts no frame")]
  Vp8FrameRate {
    /// The frames.
    numerator: u32,
    /// The seconds.
    denominator: u32,
  },
  /// A VP8 aspect ratio past its 24-bit fields.
  #[error("a VP8 aspect ratio of {numerator}:{denominator} is past its 24-bit fields")]
  Vp8AspectRatio {
    /// Its numerator.
    numerator: u32,
    /// Its denominator.
    denominator: u32,
  },
  /// A refusal a later oggoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl OggHeaderRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: HeaderRefusal) -> Self {
    match refusal {
      HeaderRefusal::OpusHeadTooShort { bytes, needed } => Self::OpusHeadTooShort { bytes, needed },
      HeaderRefusal::OpusHeadTooLong {
        version,
        bytes,
        fields,
      } => Self::OpusHeadTooLong {
        version,
        bytes,
        fields,
      },
      HeaderRefusal::OpusHeadPastFirstPage { bytes, most } => {
        Self::OpusHeadPastFirstPage { bytes, most }
      }
      HeaderRefusal::OpusHeadSignature => Self::OpusHeadSignature,
      HeaderRefusal::OpusHeadVersion { version } => Self::OpusHeadVersion { version },
      HeaderRefusal::OpusChannelMapping => Self::OpusChannelMapping,
      HeaderRefusal::XiphHeaders => Self::XiphHeaders,
      HeaderRefusal::VorbisIdentification => Self::VorbisIdentification,
      HeaderRefusal::VorbisSetup => Self::VorbisSetup,
      HeaderRefusal::FlacStreamInfo => Self::FlacStreamInfo,
      HeaderRefusal::FlacCommentTooLong { bytes } => Self::FlacCommentTooLong { bytes },
      HeaderRefusal::TheoraIdentification => Self::TheoraIdentification,
      HeaderRefusal::TheoraHeaderTooLong { bytes } => Self::TheoraHeaderTooLong { bytes },
      HeaderRefusal::TheoraSetup => Self::TheoraSetup,
      HeaderRefusal::Vp8Dimensions { width, height } => Self::Vp8Dimensions { width, height },
      HeaderRefusal::Vp8FrameRate {
        numerator,
        denominator,
      } => Self::Vp8FrameRate {
        numerator,
        denominator,
      },
      HeaderRefusal::Vp8AspectRatio {
        numerator,
        denominator,
      } => Self::Vp8AspectRatio {
        numerator,
        denominator,
      },
      other => Self::Unnamed(Unnamed::new(Said::OggHeader(other))),
    }
  }
}

/// What oggoat refused of a track's comment — the language and the
/// chapters this crate wrote into it: oggoat's `comment::CommentRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggCommentRule {
  /// A field's name that is empty or holds a byte a name cannot.
  #[error("field {index}'s name is empty or holds a byte a name cannot")]
  FieldName {
    /// The field's place.
    index: usize,
  },
  /// A length 32 bits cannot state.
  #[error("the comment holds a length 32 bits cannot state")]
  TooLong,
  /// A chapter number past 999: more than a thousand chapters.
  #[error("chapter number {number} is past 999")]
  ChapterNumber {
    /// The number.
    number: u16,
  },
  /// A chapter number not above the one before it.
  #[error("chapter {index}'s number {number} is not above the one before it")]
  ChapterOrder {
    /// The chapter's place.
    index: usize,
    /// Its number.
    number: u16,
  },
  /// A chapter start past what `HH:MM:SS.mmm` states.
  #[error("chapter {number} starts {start_ms} ms in, past what `HH:MM:SS.mmm` states")]
  ChapterStart {
    /// The chapter's number.
    number: u16,
    /// Its start.
    start_ms: u64,
  },
  /// A field named as a chapter's.
  #[error("field {index}'s name is chapter {number}'s, which a chapter states")]
  ChapterField {
    /// The field's place.
    index: usize,
    /// The chapter's number.
    number: u16,
  },
  /// A buffer too small for the comment.
  #[error("the comment is {needed} bytes, the buffer {bytes}")]
  BufferTooSmall {
    /// The comment's bytes.
    needed: usize,
    /// The buffer's.
    bytes: usize,
  },
  /// A refusal a later oggoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl OggCommentRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: CommentRefusal) -> Self {
    match refusal {
      CommentRefusal::FieldName { index } => Self::FieldName { index },
      CommentRefusal::TooLong => Self::TooLong,
      CommentRefusal::ChapterNumber { number } => Self::ChapterNumber { number },
      CommentRefusal::ChapterOrder { index, number } => Self::ChapterOrder { index, number },
      CommentRefusal::ChapterStart { number, start_ms } => Self::ChapterStart { number, start_ms },
      CommentRefusal::ChapterField { index, number } => Self::ChapterField { index, number },
      CommentRefusal::BufferTooSmall { needed, bytes } => Self::BufferTooSmall { needed, bytes },
      other => Self::Unnamed(Unnamed::new(Said::OggComment(other))),
    }
  }
}

/// What oggoat refused of the table at open
/// ([`MuxOpenError::Ogg`](crate::mux::MuxOpenError::Ogg)): oggoat's
/// `mux::MuxOpenError`. Nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggOpenRule {
  /// No track the container writes: an Ogg stream holds one at least.
  #[error("no track the Ogg stream writes")]
  NoTracks,
  /// Two tracks of one serial number — which this crate never makes.
  #[error("the track's serial number {serial} is track {}'s", .first.get())]
  SerialRepeated {
    /// The first track of that number.
    first: mediaencode::mediaspine::demuxer::TrackIndex,
    /// The number.
    serial: u32,
  },
  /// The track's comment.
  #[error("the comment: {0}")]
  Comment(OggCommentRule),
  /// The track's headers.
  #[error("the headers: {0}")]
  Header(OggHeaderRule),
  /// The writer's buffers — a page a track, the header packets — could
  /// not be had.
  #[error("the Ogg writer's buffers could not be given {bytes} bytes of memory")]
  OutOfMemory {
    /// The bytes of the allocation that failed.
    bytes: usize,
  },
  /// A refusal a later oggoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl OggOpenRule {
  /// The refusal, and the writer's track it is of; `first` is the
  /// table's track of a writer's track.
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(
    refusal: MuxOpenError,
    first: impl Fn(usize) -> mediaencode::mediaspine::demuxer::TrackIndex,
  ) -> (Option<usize>, Self) {
    match refusal {
      MuxOpenError::NoTracks => (None, Self::NoTracks),
      MuxOpenError::SerialRepeated {
        first: earlier,
        track,
        serial,
      } => (
        Some(track),
        Self::SerialRepeated {
          first: first(earlier),
          serial: serial.get(),
        },
      ),
      MuxOpenError::Comment { track, refusal } => {
        (Some(track), Self::Comment(OggCommentRule::of(refusal)))
      }
      MuxOpenError::Header { track, refusal } => {
        (Some(track), Self::Header(OggHeaderRule::of(refusal)))
      }
      MuxOpenError::OutOfMemory { bytes } => (None, Self::OutOfMemory { bytes }),
      other => (None, Self::Unnamed(Unnamed::new(Said::OggOpen(other)))),
    }
  }
}

/// What oggoat's mapping refused of a packet: oggoat's
/// `mapping::PacketRefusal`. Times are in the stream's ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggPacketRule {
  /// A packet that lies at no granule position.
  #[error("a packet at {pts} for {duration} ticks lies at no granule position")]
  Unrepresentable {
    /// Its start.
    pts: i64,
    /// Its duration.
    duration: u64,
  },
  /// A frame presented before the last one.
  #[error("a frame is presented at {offered} ticks, before the last one's {last}")]
  TimeWentBack {
    /// The last frame's time.
    last: i64,
    /// This one's.
    offered: i64,
  },
  /// A duration past the samples the packet holds.
  #[error("a packet states a duration of {stated} ticks, and holds {samples} samples")]
  DurationDisagrees {
    /// The duration stated.
    stated: u64,
    /// The samples held.
    samples: u64,
  },
  /// A packet after a gap: an Ogg audio stream's positions state no gap.
  #[error("a packet is presented at {offered} ticks: the one before it ended at {expected}")]
  Gap {
    /// Where the one before ended.
    expected: i64,
    /// Where this one begins.
    offered: i64,
  },
  /// A packet that overlaps the one before it.
  #[error("a packet is presented at {offered} ticks, before the last one ended at {expected}")]
  Overlap {
    /// Where the one before ended.
    expected: i64,
    /// Where this one begins.
    offered: i64,
  },
  /// A packet after one cut short: only a stream's last is.
  #[error("a packet follows one that stated {stated} ticks of the {samples} samples it held")]
  AfterCut {
    /// The ticks the cut one stated.
    stated: u64,
    /// The samples it held.
    samples: u64,
  },
  /// An Opus packet whose first bytes state no duration.
  #[error("the Opus packet's first bytes state no duration a decoder takes")]
  OpusPacket,
  /// An Opus stream that would end below its pre-skip.
  #[error(
    "an Opus stream would end after {samples} samples, fewer than its pre-skip of {pre_skip}"
  )]
  OpusBelowPreSkip {
    /// The samples.
    samples: u64,
    /// The pre-skip.
    pre_skip: u16,
  },
  /// An Opus stream's first packet cut short, beginning elsewhere than at
  /// zero.
  #[error(
    "an Opus stream's first packet states {stated} ticks of {samples} samples and begins at {begin}"
  )]
  OpusLateCut {
    /// Where it begins.
    begin: u64,
    /// The ticks it states.
    stated: u64,
    /// The samples it holds.
    samples: u64,
  },
  /// A Vorbis packet not of the stream's modes.
  #[error("the Vorbis packet is not an audio packet of the stream's modes")]
  VorbisNotAudio,
  /// A FLAC packet that does not open with a frame's header.
  #[error("the FLAC packet does not open with a frame's header")]
  FlacNotAFrame,
  /// A Theora header packet offered as a frame.
  #[error("the Theora packet is a header, not a frame")]
  TheoraNotAFrame,
  /// A stream whose first frame is not a key frame.
  #[error("the stream's first frame is not a key frame")]
  StartsOnInterFrame,
  /// A frame further from its key frame than the position counts.
  #[error("a frame {frames} frames past its key frame: the position counts {most}")]
  KeyFrameDistance {
    /// The frames.
    frames: u64,
    /// The most counted.
    most: u64,
  },
  /// A frame presented when the one before it is.
  #[error("a frame is presented at {pts} ticks, as the one before it is")]
  FrameRepeated {
    /// Its time.
    pts: i64,
  },
  /// A frame shown that lasts no time.
  #[error("a frame shown at {pts} ticks states that it lasts no time")]
  FrameLastsNothing {
    /// Its time.
    pts: i64,
  },
  /// A frame after a gap behind the stream's first frame.
  #[error("a frame at {pts} ticks after a gap behind the stream's first frame")]
  GapAfterFirstFrame {
    /// Its time.
    pts: i64,
  },
  /// A frame after a gap right after another after a gap.
  #[error("a frame at {pts} ticks after a gap, right after another frame after a gap")]
  GapAfterGap {
    /// Its time.
    pts: i64,
  },
  /// A frame after a gap too large to end on the page before.
  #[error("a frame of {bytes} bytes at {pts} ticks after a gap: {most} at most")]
  GapFrameTooLarge {
    /// Its time.
    pts: i64,
    /// Its bytes.
    bytes: usize,
    /// The most.
    most: usize,
  },
  /// A FLAC stream that begins elsewhere than at zero.
  #[error("a FLAC stream's first frame at {pts} ticks: FFmpeg's reader would time it at zero")]
  FlacStartsElsewhere {
    /// Its time.
    pts: i64,
  },
  /// A short Vorbis block right after a long one that ends at zero.
  #[error("a short Vorbis block at {pts} right after a long one that ends at zero")]
  VorbisShortBlockAtZero {
    /// Its time.
    pts: i64,
  },
  /// A VP8 key frame inside a run of invisible frames.
  #[error("a VP8 key frame at {pts} ticks inside a run of invisible frames")]
  Vp8KeyInRun {
    /// Its time.
    pts: i64,
  },
  /// A fifth invisible VP8 frame in a row.
  #[error("a fifth invisible VP8 frame in a row at {pts} ticks")]
  Vp8RunTooLong {
    /// Its time.
    pts: i64,
  },
  /// A VP8 frame after a gap right after a frame shown after a run.
  #[error("a VP8 frame at {pts} ticks after a gap, right after a frame shown after a run")]
  Vp8GapAfterRun {
    /// Its time.
    pts: i64,
  },
  /// An empty VP8 packet.
  #[error("the VP8 packet is empty")]
  Vp8Empty,
  /// A VP8 frame past the position's 32 bits of frames.
  #[error("a VP8 frame ends at {end} ticks, past the position's 32 bits")]
  Vp8FrameCount {
    /// Where it ends.
    end: i64,
  },
  /// A refusal a later oggoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl OggPacketRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: PacketRefusal) -> Self {
    use PacketRefusal as R;
    match refusal {
      R::Unrepresentable { pts, duration } => Self::Unrepresentable { pts, duration },
      R::TimeWentBack { last, offered } => Self::TimeWentBack { last, offered },
      R::DurationDisagrees { stated, samples } => Self::DurationDisagrees { stated, samples },
      R::Gap { expected, offered } => Self::Gap { expected, offered },
      R::Overlap { expected, offered } => Self::Overlap { expected, offered },
      R::AfterCut { stated, samples } => Self::AfterCut { stated, samples },
      R::OpusPacket => Self::OpusPacket,
      R::OpusBelowPreSkip { samples, pre_skip } => Self::OpusBelowPreSkip { samples, pre_skip },
      R::OpusLateCut {
        begin,
        stated,
        samples,
      } => Self::OpusLateCut {
        begin,
        stated,
        samples,
      },
      R::VorbisNotAudio => Self::VorbisNotAudio,
      R::FlacNotAFrame => Self::FlacNotAFrame,
      R::TheoraNotAFrame => Self::TheoraNotAFrame,
      R::StartsOnInterFrame => Self::StartsOnInterFrame,
      R::KeyFrameDistance { frames, most } => Self::KeyFrameDistance { frames, most },
      R::FrameRepeated { pts } => Self::FrameRepeated { pts },
      R::FrameLastsNothing { pts } => Self::FrameLastsNothing { pts },
      R::GapAfterFirstFrame { pts } => Self::GapAfterFirstFrame { pts },
      R::GapAfterGap { pts } => Self::GapAfterGap { pts },
      R::GapFrameTooLarge { pts, bytes, most } => Self::GapFrameTooLarge { pts, bytes, most },
      R::FlacStartsElsewhere { pts } => Self::FlacStartsElsewhere { pts },
      R::VorbisShortBlockAtZero { pts } => Self::VorbisShortBlockAtZero { pts },
      R::Vp8KeyInRun { pts } => Self::Vp8KeyInRun { pts },
      R::Vp8RunTooLong { pts } => Self::Vp8RunTooLong { pts },
      R::Vp8GapAfterRun { pts } => Self::Vp8GapAfterRun { pts },
      R::Vp8Empty => Self::Vp8Empty,
      R::Vp8FrameCount { end } => Self::Vp8FrameCount { end },
      other => Self::Unnamed(Unnamed::new(Said::OggPacket(other))),
    }
  }
}

/// What oggoat's mapping refused of a track's end: oggoat's
/// `mapping::EndRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggEndRule {
  /// An Opus stream shorter than its pre-skip.
  #[error("an Opus stream of {samples} samples is shorter than its pre-skip of {pre_skip}")]
  OpusBelowPreSkip {
    /// The samples.
    samples: u64,
    /// The pre-skip.
    pre_skip: u16,
  },
  /// The file's first Opus stream, of no packet, its header stating a
  /// pre-skip: opusfile refuses the file.
  #[error("an Opus stream of no packet whose header states a pre-skip of {pre_skip}")]
  OpusEmpty {
    /// The pre-skip.
    pre_skip: u16,
  },
  /// A refusal a later oggoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl OggEndRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: EndRefusal) -> Self {
    match refusal {
      EndRefusal::OpusBelowPreSkip { samples, pre_skip } => {
        Self::OpusBelowPreSkip { samples, pre_skip }
      }
      EndRefusal::OpusEmpty { pre_skip } => Self::OpusEmpty { pre_skip },
      other => Self::Unnamed(Unnamed::new(Said::OggEnd(other))),
    }
  }
}

/// What oggoat's framing refused: oggoat's `page::PageRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggPageRule {
  /// A page buffer too small for one segment.
  #[error("a page buffer of {bytes} bytes cannot hold one segment")]
  BufferTooSmall {
    /// The buffer's bytes.
    bytes: usize,
  },
  /// A stream's first packet too large for its first page.
  #[error("the stream's first packet of {bytes} bytes does not fit its first page of {most}")]
  FirstPacketTooLarge {
    /// The packet's bytes.
    bytes: usize,
    /// The most.
    most: usize,
  },
  /// A granule position that goes back.
  #[error("granule positions must not go back: {offered} after {last}")]
  PositionWentBack {
    /// The last position.
    last: u64,
    /// The one offered.
    offered: u64,
  },
  /// No page sequence number left.
  #[error("the stream has no page sequence number left")]
  SequenceExhausted,
  /// No packet held to share a page with.
  #[error("no packet is held for this one to share a page with")]
  NoPacketToJoin,
  /// A packet too large for a page beside the ones before it.
  #[error(
    "a packet of {bytes} bytes does not fit a page beside the packets before it: {most} at most"
  )]
  JoinTooLarge {
    /// The packet's bytes.
    bytes: usize,
    /// The most.
    most: usize,
  },
  /// The stream has ended.
  #[error("the stream has ended")]
  Ended,
  /// The stream failed.
  #[error("the stream failed: a packet's pages were left unread")]
  Failed,
  /// A refusal a later oggoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl OggPageRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: PageRefusal) -> Self {
    match refusal {
      PageRefusal::BufferTooSmall { bytes } => Self::BufferTooSmall { bytes },
      PageRefusal::FirstPacketTooLarge { bytes, most } => Self::FirstPacketTooLarge { bytes, most },
      PageRefusal::PositionWentBack { last, offered } => Self::PositionWentBack {
        last: last.get(),
        offered: offered.get(),
      },
      PageRefusal::SequenceExhausted => Self::SequenceExhausted,
      PageRefusal::NoPacketToJoin => Self::NoPacketToJoin,
      PageRefusal::JoinTooLarge { bytes, most } => Self::JoinTooLarge { bytes, most },
      PageRefusal::Ended => Self::Ended,
      PageRefusal::Failed => Self::Failed,
      other => Self::Unnamed(Unnamed::new(Said::OggPage(other))),
    }
  }
}

/// What oggoat refused of a call — a packet, or the end
/// ([`FfmpegMuxRefusal::Ogg`](crate::mux::FfmpegMuxRefusal::Ogg)):
/// oggoat's `mux::MuxRefusal`. The writer is as it was, and so is the
/// file. The calls' own order — the header pages before any packet,
/// nothing after the end — is this crate's to keep, and a refusal of it
/// names a fault of this crate's.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum OggRule {
  /// A packet before the header pages were read.
  #[error("the header pages have not been read")]
  HeadersPending,
  /// The header pages asked for again.
  #[error("the header pages have been read")]
  HeadersWritten,
  /// A track the writer's table does not have.
  #[error("a track of a table of {tracks}")]
  UnknownTrack {
    /// The writer's tracks.
    tracks: usize,
  },
  /// A call on a track that has ended.
  #[error("the track has ended")]
  TrackEnded,
  /// A packet of a track an earlier packet ended, cut short: the one
  /// presented `at`, `discarded` of its `samples` cut from its end — by
  /// its skip-samples side data, or, of a stream's first packet, by a
  /// duration short of them. Ogg states a cut only as a stream's last
  /// granule position, the samples through its end, so a packet cut short
  /// ends its stream, and oggoat takes none after it (`TrackEnded`, which
  /// names no cause). FFmpeg's own Ogg writer reads no skip-samples side
  /// data and writes such a packet whole, its decoder then presenting the
  /// samples discarded; this crate writes the cut and refuses what
  /// follows. The stream written up to it is whole: finish it there, or
  /// hand the packet without its discard.
  #[error(
    "the track ended at its packet at {at}, cut short: {discarded} of its {samples} samples discarded, which Ogg states only at a stream's end"
  )]
  EndedByCut {
    /// The presentation time, as offered, of the packet that ended the
    /// track.
    at: Timestamp,
    /// The samples it holds.
    samples: u64,
    /// Those cut from its end.
    discarded: u64,
  },
  /// A call after the end.
  #[error("the stream has ended")]
  Finished,
  /// A call after the writer failed.
  #[error("the Ogg writer failed: pages were left unread")]
  Failed,
  /// The packet is one its mapping cannot place.
  #[error("the packet: {0}")]
  Packet(OggPacketRule),
  /// The track's end is one its mapping rules out.
  #[error("the track's end: {0}")]
  TrackEnd(OggEndRule),
  /// No track has a packet: the stream would be headers alone, which
  /// opusfile refuses and in which FFmpeg's reader finds nothing.
  #[error("no track has a packet: the stream would be headers alone")]
  NothingWritten,
  /// The packet is one the framing cannot lay.
  #[error("the pages: {0}")]
  Page(OggPageRule),
  /// A refusal a later oggoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl OggRule {
  /// The refusal, and the writer's track it is of, where it names one.
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: MuxRefusal) -> (Option<usize>, Self) {
    match refusal {
      MuxRefusal::HeadersPending => (None, Self::HeadersPending),
      MuxRefusal::HeadersWritten => (None, Self::HeadersWritten),
      MuxRefusal::UnknownTrack { track, tracks } => (Some(track), Self::UnknownTrack { tracks }),
      MuxRefusal::TrackEnded { track } => (Some(track), Self::TrackEnded),
      MuxRefusal::Finished => (None, Self::Finished),
      MuxRefusal::Failed => (None, Self::Failed),
      MuxRefusal::Packet { track, refusal } => {
        (Some(track), Self::Packet(OggPacketRule::of(refusal)))
      }
      MuxRefusal::TrackEnd { track, refusal } => {
        (Some(track), Self::TrackEnd(OggEndRule::of(refusal)))
      }
      MuxRefusal::NothingWritten => (None, Self::NothingWritten),
      MuxRefusal::Page { track, refusal } => (Some(track), Self::Page(OggPageRule::of(refusal))),
      other => (None, Self::Unnamed(Unnamed::new(Said::OggCall(other)))),
    }
  }
}

/// What an Ogg stream does not hold of what it was handed, by oggoat's
/// report ([`Uncarried::Ogg`](crate::mux::Uncarried::Ogg)): oggoat's
/// `mux::Uncarried`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OggLoss {
  /// The comment header an encoder left in a Vorbis or Theora track's
  /// extradata: the track's own comment is written in its place. Known at
  /// open.
  EncoderComment {
    /// The bytes of the header packet not written.
    bytes: usize,
  },
  /// The metadata blocks a FLAC track's extradata held after its
  /// STREAMINFO — a seek table, a picture: not written. Known at open.
  FlacBlocks {
    /// The bytes not written, their headers among them.
    bytes: usize,
  },
  /// The times a VP8 track's invisible frames state: such a frame is
  /// counted with the frame shown after it. Reported at the first.
  InvisibleFrameTimes,
  /// The durations a Theora or VP8 track's frames state, where one states
  /// other than a tick: a reader reads each frame as lasting to the next.
  /// Reported at the first.
  FrameDurations,
  /// A comment value that holds a NUL, which FFmpeg's reader cuts there.
  CommentNul,
  /// A track that ended with no packet, among others that have one.
  /// Reported at its end.
  NoPackets,
  /// A Vorbis track of one packet, which plays nothing. Reported at its
  /// end.
  VorbisOnePacket,
  /// A track's pages that lie late behind the other tracks'. Reported at
  /// the first.
  PagesLate,
  /// A loss a later oggoat names that this release does not.
  Unnamed(Unnamed),
}

impl OggLoss {
  /// The loss, and the writer's track it is of.
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(uncarried: Uncarried) -> (Option<usize>, Self) {
    match uncarried {
      Uncarried::EncoderComment { track, bytes } => (Some(track), Self::EncoderComment { bytes }),
      Uncarried::FlacBlocks { track, bytes } => (Some(track), Self::FlacBlocks { bytes }),
      Uncarried::InvisibleFrameTimes { track } => (Some(track), Self::InvisibleFrameTimes),
      Uncarried::FrameDurations { track } => (Some(track), Self::FrameDurations),
      Uncarried::CommentNul { track } => (Some(track), Self::CommentNul),
      Uncarried::NoPackets { track } => (Some(track), Self::NoPackets),
      Uncarried::VorbisOnePacket { track } => (Some(track), Self::VorbisOnePacket),
      Uncarried::PagesLate { track } => (Some(track), Self::PagesLate),
      other => (None, Self::Unnamed(Unnamed::new(Said::OggLoss(other)))),
    }
  }
}

#[cfg(test)]
mod tests;
