//! mpegoat's refusals and losses, by this crate's names: each variant of
//! the writer's mapped one for one, and one a later revision adds kept as
//! the writer said it ([`Unnamed`]; see [the module](super)). The places
//! the writer names in its ID3v2 tag — a text frame, a picture, a
//! chapter's title — are mapped back to what of the table they were made
//! of ([`Id3v2Place`]).

use mediaencode::mediaspine::demuxer::TrackIndex;
use mpegoat::{
  ChannelMode, FrameRefusal, HeaderRefusal, Id3v2Refusal, LameRefusal, Layer, OpenError, Place,
  Reader, Uncarried,
};

use super::{Said, Unnamed};

/// What of the table a place in the ID3v2 tag was made of: the tag holds
/// the audio track's language (`TLAN`), the cover (`APIC`), and each
/// chapter with its title (`CHAP`, its `TIT2`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id3v2Place {
  /// The audio track's language, its `TLAN` frame.
  Language {
    /// The audio track.
    track: TrackIndex,
  },
  /// The cover, its `APIC` frame.
  Cover {
    /// The attachment's track.
    track: TrackIndex,
  },
  /// A chapter's title, the `TIT2` frame of its `CHAP`.
  ChapterTitle {
    /// The chapter's position in the table.
    chapter: usize,
  },
}

impl core::fmt::Display for Id3v2Place {
  fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
    match self {
      Self::Language { track } => write!(f, "track {}'s language", track.get()),
      Self::Cover { track } => write!(f, "the cover of track {}", track.get()),
      Self::ChapterTitle { chapter } => write!(f, "chapter {chapter}'s title"),
    }
  }
}

/// The tracks the ID3v2 tag was made of, to name its places by.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Places {
  /// The audio track.
  pub(crate) audio: TrackIndex,
  /// The cover's attachment, where one was written.
  pub(crate) cover: Option<TrackIndex>,
}

impl Places {
  /// The place in the table of the writer's place in the tag: its one
  /// text frame the language, its one picture the cover.
  pub(crate) const fn of(self, place: Place) -> Id3v2Place {
    match place {
      Place::Text(_) => Id3v2Place::Language { track: self.audio },
      Place::Picture(_) => Id3v2Place::Cover {
        track: match self.cover {
          Some(track) => track,
          None => self.audio,
        },
      },
      Place::ChapterText { chapter, .. } => Id3v2Place::ChapterTitle { chapter },
    }
  }

  /// The track of the writer's picture.
  const fn cover(self) -> TrackIndex {
    match self.cover {
      Some(track) => track,
      None => self.audio,
    }
  }
}

/// The layer of an MPEG audio frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MpegLayer {
  /// Layer I: MP1.
  I,
  /// Layer II: MP2.
  II,
  /// Layer III: MP3.
  III,
}

impl MpegLayer {
  pub(crate) const fn of(layer: Layer) -> Self {
    match layer {
      Layer::I => Self::I,
      Layer::II => Self::II,
      Layer::III => Self::III,
    }
  }
}

/// An MPEG audio frame's channel mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum MpegChannelMode {
  /// Two channels, coded apart.
  Stereo,
  /// Two channels, coded jointly.
  JointStereo,
  /// Two channels of their own.
  DualChannel,
  /// One channel.
  Mono,
}

impl MpegChannelMode {
  const fn of(mode: ChannelMode) -> Self {
    match mode {
      ChannelMode::Stereo => Self::Stereo,
      ChannelMode::JointStereo => Self::JointStereo,
      ChannelMode::DualChannel => Self::DualChannel,
      ChannelMode::Mono => Self::Mono,
    }
  }
}

/// What mpegoat refused of a frame's four header bytes: mpegoat's
/// `HeaderRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MpegHeaderRule {
  /// The header does not open with the sync word's eleven set bits.
  #[error("the header does not open with the sync word")]
  Sync,
  /// The header names the reserved MPEG version.
  #[error("the header names the reserved MPEG version")]
  Version,
  /// The header names the reserved layer.
  #[error("the header names the reserved layer")]
  Layer,
  /// The header names the forbidden bit rate index.
  #[error("the header names the forbidden bit rate index")]
  BitRate,
  /// The header names the reserved sample rate index.
  #[error("the header names the reserved sample rate index")]
  SampleRate,
  /// A refusal a later mpegoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl MpegHeaderRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: HeaderRefusal) -> Self {
    match refusal {
      HeaderRefusal::Sync => Self::Sync,
      HeaderRefusal::Version => Self::Version,
      HeaderRefusal::Layer => Self::Layer,
      HeaderRefusal::BitRate => Self::BitRate,
      HeaderRefusal::SampleRate => Self::SampleRate,
      other => Self::Unnamed(Unnamed::new(Said::MpegHeader(other))),
    }
  }
}

/// What mpegoat refused of a packet's frame
/// ([`MpegRule::Frame`]): mpegoat's `FrameRefusal`, judged before the
/// writer changes, so nothing of it is written and the next may be
/// handed in. One packet is one frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MpegFrameRule {
  /// Too few bytes for a frame's header and what must follow it.
  #[error("{len} bytes are too few for a frame")]
  Truncated {
    /// The packet's bytes.
    len: usize,
  },
  /// The frame's header.
  #[error("the frame's header: {0}")]
  Header(MpegHeaderRule),
  /// A frame of another layer than the container's.
  #[error("a layer {offered:?} frame in a stream of layer {declared:?}")]
  Layer {
    /// The container's layer.
    declared: MpegLayer,
    /// The frame's.
    offered: MpegLayer,
  },
  /// An MPEG-1 layer II frame of a bit rate the standard does not allow
  /// its channel mode.
  #[error(
    "a layer II frame of {bit_rate} bits a second in {mode:?}, which the standard does not allow"
  )]
  Mode {
    /// The bit rate.
    bit_rate: u32,
    /// The channel mode.
    mode: MpegChannelMode,
  },
  /// A frame of free format and one of a stated bit rate in one stream.
  #[error("a frame of free format and one of a stated bit rate in one stream")]
  FreeFormat,
  /// A stream's first free format frame of layer I whose length is no
  /// whole count of its four-byte slots, which no layer I frame is.
  #[error("a free format layer I frame of {len} bytes, no whole count of its four-byte slots")]
  Slots {
    /// The packet's bytes.
    len: usize,
  },
  /// A packet of another length than its frame's header states: a packet
  /// of several frames among them.
  #[error("{offered} bytes handed in as a frame of {expected}")]
  Length {
    /// The bytes the header states.
    expected: u64,
    /// The packet's.
    offered: usize,
  },
  /// A frame of another sample rate or channel count than the stream's
  /// first, each by its four header bytes, big-endian.
  #[error("a frame of another stream than the first: {offered:#010x} after {first:#010x}")]
  Stream {
    /// The first frame's header.
    first: u32,
    /// This frame's.
    offered: u32,
  },
  /// A stream's first frame that is an encoder's Xing, Info or VBRI
  /// frame, not audio.
  #[error("the stream's first frame is an encoder's {} frame, not audio", signature.escape_ascii())]
  XingFrame {
    /// The frame's signature.
    signature: [u8; 4],
  },
  /// A frame that takes the stream past the 2³² − 1 bytes its Xing frame
  /// counts.
  #[error(
    "the frame would take the stream to {bytes} bytes, past the 4294967295 a Xing frame counts"
  )]
  StreamTooLong {
    /// The stream's bytes with the frame.
    bytes: u64,
  },
  /// A refusal a later mpegoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl MpegFrameRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: FrameRefusal) -> Self {
    match refusal {
      FrameRefusal::Truncated { len } => Self::Truncated { len },
      FrameRefusal::Header(refusal) => Self::Header(MpegHeaderRule::of(refusal)),
      FrameRefusal::Layer { declared, offered } => Self::Layer {
        declared: MpegLayer::of(declared),
        offered: MpegLayer::of(offered),
      },
      FrameRefusal::Mode { bit_rate, mode } => Self::Mode {
        bit_rate,
        mode: MpegChannelMode::of(mode),
      },
      FrameRefusal::FreeFormat => Self::FreeFormat,
      FrameRefusal::Slots { len } => Self::Slots { len },
      FrameRefusal::Length { expected, offered } => Self::Length { expected, offered },
      FrameRefusal::Stream { first, offered } => Self::Stream {
        first: first.bits(),
        offered: offered.bits(),
      },
      FrameRefusal::XingFrame { signature } => Self::XingFrame { signature },
      FrameRefusal::StreamTooLong { bytes } => Self::StreamTooLong { bytes },
      other => Self::Unnamed(Unnamed::new(Said::MpegFrame(other))),
    }
  }
}

/// What mpegoat refused of the LAME tag's fields — the encoder delay and
/// padding a packet's trim states ([`MpegRule::Gapless`]): mpegoat's
/// `LameRefusal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LameRule {
  /// An encoder string of another length than the tag's nine bytes.
  #[error("the encoder's short version string is {len} bytes, and the LAME tag holds 9")]
  EncoderLen {
    /// Its bytes.
    len: usize,
  },
  /// An encoder delay past the twelve bits the tag holds.
  #[error("an encoder delay of {samples} samples is past the 4095 the LAME tag holds")]
  Delay {
    /// The samples.
    samples: u32,
  },
  /// A skip below the decoder's own delay of 529 samples, which the tag
  /// counts from: its readers would drop more than was skipped.
  #[error(
    "a skip of {samples} samples is below the 529 of the decoder's delay, which the LAME tag counts from"
  )]
  Skip {
    /// The samples.
    samples: u32,
  },
  /// An encoder padding past the twelve bits the tag holds.
  #[error("an encoder padding of {samples} samples is past the 4095 the LAME tag holds")]
  Padding {
    /// The samples.
    samples: u32,
  },
  /// A replay gain past the ±511 tenths of a decibel the tag holds.
  #[error("a replay gain of {tenths} tenths of a decibel is past the ±511 the LAME tag holds")]
  Gain {
    /// The tenths of a decibel.
    tenths: i32,
  },
  /// An encoder string holding a zero before a byte that is not, where
  /// FFmpeg's reader ends it.
  #[error(
    "the encoder's short version string holds a zero at byte {at} before a byte that is not, where FFmpeg's reader ends it"
  )]
  EncoderNul {
    /// The first zero's place in the string.
    at: usize,
  },
  /// A replay gain past the ±5 110 000 hundred-thousandths of a decibel
  /// the tag holds, judged before it is cut to the tenth.
  #[error(
    "a replay gain of {microbels} hundred-thousandths of a decibel is past the ±5110000 the LAME tag holds"
  )]
  GainMicrobels {
    /// The hundred-thousandths of a decibel.
    microbels: i32,
  },
  /// A refusal a later mpegoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl LameRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: LameRefusal) -> Self {
    match refusal {
      LameRefusal::EncoderLen { len } => Self::EncoderLen { len },
      LameRefusal::Delay { samples } => Self::Delay { samples },
      LameRefusal::Skip { samples } => Self::Skip { samples },
      LameRefusal::Padding { samples } => Self::Padding { samples },
      LameRefusal::Gain { tenths } => Self::Gain { tenths },
      LameRefusal::EncoderNul { at } => Self::EncoderNul { at },
      LameRefusal::GainMicrobels { microbels } => Self::GainMicrobels { microbels },
      other => Self::Unnamed(Unnamed::new(Said::MpegLame(other))),
    }
  }
}

/// What mpegoat refused of the ID3v2 tag made of the table
/// ([`MpegOpenRule::Id3v2`]): mpegoat's `Id3v2Refusal`, its places named
/// by what of the table they were made of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Id3v2Rule {
  /// A tag of no frame.
  #[error("an ID3v2 tag holds at least one frame")]
  Empty,
  /// A frame identifier that is not four of `A`–`Z` and `0`–`9`.
  #[error("{at}'s identifier is not four of A-Z and 0-9")]
  FrameId {
    /// The place.
    at: Id3v2Place,
  },
  /// A text frame's identifier that is not a text frame's.
  #[error("{at}'s identifier is not a text frame's")]
  NotText {
    /// The place.
    at: Id3v2Place,
  },
  /// A string holding a NUL.
  #[error("{at} holds a NUL")]
  Nul {
    /// The place.
    at: Id3v2Place,
  },
  /// A string holding a line feed, which no text frame allows.
  #[error("{at} holds a newline")]
  Newline {
    /// The place.
    at: Id3v2Place,
  },
  /// A character past U+FFFF in a version 2.3 tag.
  #[error("{at} holds a character past U+FFFF, which version 2.3's UCS-2 does not")]
  Supplementary {
    /// The place.
    at: Id3v2Place,
  },
  /// A picture's description past version 2.3's 64 characters.
  #[error("the cover of track {}'s description is {chars} characters, past version 2.3's 64", .track.get())]
  DescriptionLen {
    /// The cover's track.
    track: TrackIndex,
    /// The description's characters.
    chars: usize,
  },
  /// A text frame of a count of values it cannot hold.
  #[error("{at} holds {values} values, a count it cannot hold")]
  ValueCount {
    /// The place.
    at: Id3v2Place,
    /// The values.
    values: usize,
  },
  /// A list whose last value is empty.
  #[error("{at} is a list whose last value is empty")]
  EmptyValue {
    /// The place.
    at: Id3v2Place,
  },
  /// A picture's MIME type that is not printable ASCII.
  #[error("the cover of track {}'s MIME type is not printable ASCII", .track.get())]
  MimeType {
    /// The cover's track.
    track: TrackIndex,
  },
  /// A picture of no byte, which FFmpeg and libmpg123 drop: an empty
  /// cover attachment.
  #[error("{at} holds no byte")]
  EmptyPicture {
    /// The picture.
    at: Id3v2Place,
  },
  /// A picture of the 32×32 file icon's type that is no 32×32 PNG.
  #[error("{at} is a 32x32 file icon, and holds no 32x32 PNG")]
  FileIcon {
    /// The picture.
    at: Id3v2Place,
  },
  /// A second frame of one identifier or description.
  #[error("{at} repeats {first}")]
  Repeated {
    /// The second.
    at: Id3v2Place,
    /// The first.
    first: Id3v2Place,
  },
  /// More chapters than the table of contents' one-byte count holds.
  #[error("{chapters} chapters are past the 255 a table of contents counts")]
  ChapterCount {
    /// The chapters.
    chapters: usize,
  },
  /// A chapter that ends before it starts.
  #[error("chapter {chapter} ends before it starts")]
  ChapterSpan {
    /// The chapter.
    chapter: usize,
  },
  /// A tag past the 28 bits its size is written in.
  #[error("a tag of {bytes} bytes is past the 268435455 its size field holds")]
  TooLarge {
    /// The bytes after the tag's header.
    bytes: u64,
  },
  /// A refusal a later mpegoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl Id3v2Rule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: Id3v2Refusal, places: Places) -> Self {
    let at = |place| places.of(place);
    match refusal {
      Id3v2Refusal::Empty => Self::Empty,
      Id3v2Refusal::FrameId { at: place } => Self::FrameId { at: at(place) },
      Id3v2Refusal::NotText { at: place } => Self::NotText { at: at(place) },
      Id3v2Refusal::Nul { at: place } => Self::Nul { at: at(place) },
      Id3v2Refusal::Newline { at: place } => Self::Newline { at: at(place) },
      Id3v2Refusal::Supplementary { at: place } => Self::Supplementary { at: at(place) },
      Id3v2Refusal::DescriptionLen { chars, .. } => Self::DescriptionLen {
        track: places.cover(),
        chars,
      },
      Id3v2Refusal::ValueCount { at: place, values } => Self::ValueCount {
        at: at(place),
        values,
      },
      Id3v2Refusal::EmptyValue { at: place } => Self::EmptyValue { at: at(place) },
      Id3v2Refusal::MimeType { .. } => Self::MimeType {
        track: places.cover(),
      },
      Id3v2Refusal::EmptyPicture { picture } => Self::EmptyPicture {
        at: at(Place::Picture(picture)),
      },
      Id3v2Refusal::FileIcon { picture } => Self::FileIcon {
        at: at(Place::Picture(picture)),
      },
      Id3v2Refusal::Repeated { at: place, first } => Self::Repeated {
        at: at(place),
        first: at(first),
      },
      Id3v2Refusal::ChapterCount { chapters } => Self::ChapterCount { chapters },
      Id3v2Refusal::ChapterSpan { chapter } => Self::ChapterSpan { chapter },
      Id3v2Refusal::TooLarge { bytes } => Self::TooLarge { bytes },
      other => Self::Unnamed(Unnamed::new(Said::MpegId3v2(other))),
    }
  }
}

/// What the MPEG audio road refused of the table
/// ([`MuxOpenError::Mpeg`](crate::mux::MuxOpenError::Mpeg)): mpegoat's
/// `OpenError`, and this road's own rules. Nothing was written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MpegOpenRule {
  /// A table of another count of audio tracks than one: an MPEG audio
  /// stream is one track's frames.
  #[error("{found} audio tracks, and an MPEG audio stream is one")]
  AudioTracks {
    /// The audio tracks in the table.
    found: usize,
  },
  /// The ID3v2 tag made of the table.
  #[error("the ID3v2 tag: {0}")]
  Id3v2(Id3v2Rule),
  /// An allocation the open asked for, fallibly, failed.
  #[error("an allocation of {bytes} bytes failed")]
  OutOfMemory {
    /// The bytes asked for.
    bytes: usize,
  },
  /// A refusal a later mpegoat names that this release does not.
  #[error("{0}")]
  Unnamed(Unnamed),
}

impl MpegOpenRule {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(refusal: OpenError, places: Places) -> Self {
    match refusal {
      OpenError::Id3v2(refusal) => Self::Id3v2(Id3v2Rule::of(refusal, places)),
      other => Self::Unnamed(Unnamed::new(Said::MpegOpen(other))),
    }
  }
}

/// What the MPEG audio road refused of a packet
/// ([`FfmpegMuxRefusal::Mpeg`](crate::mux::FfmpegMuxRefusal::Mpeg)):
/// judged before the writer changes, so nothing is written, and the
/// packet is handed back untouched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MpegRule {
  /// The packet's frame.
  #[error("the frame: {0}")]
  Frame(MpegFrameRule),
  /// The encoder delay and padding the packet's trim states, which the
  /// LAME tag cannot hold.
  #[error("the trim: {0}")]
  Gapless(LameRule),
  /// No frame was written: the stream would be its tag alone, in which
  /// FFmpeg's reader finds no stream. Refused at `finish`, the sink left
  /// with what the open wrote.
  #[error("no frame was written: the stream would be its tag alone")]
  NothingWritten,
}

/// A reader mpegoat names in its report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MpegReader {
  /// FFmpeg's.
  Ffmpeg,
  /// mpg123's.
  Mpg123,
  /// A reader a later mpegoat names that this release does not.
  Unnamed(Unnamed),
}

impl MpegReader {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  fn of(reader: Reader) -> Self {
    match reader {
      Reader::Ffmpeg => Self::Ffmpeg,
      Reader::Mpg123 => Self::Mpg123,
      other => Self::Unnamed(Unnamed::new(Said::MpegReader(other))),
    }
  }
}

/// A field of the ID3v1 tag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Id3v1Field {
  /// The title.
  Title,
  /// The artist.
  Artist,
  /// The album.
  Album,
  /// The year.
  Year,
  /// The comment.
  Comment,
  /// The genre.
  Genre,
}

impl Id3v1Field {
  const fn of(field: mpegoat::Id3v1Field) -> Self {
    match field {
      mpegoat::Id3v1Field::Title => Self::Title,
      mpegoat::Id3v1Field::Artist => Self::Artist,
      mpegoat::Id3v1Field::Album => Self::Album,
      mpegoat::Id3v1Field::Year => Self::Year,
      mpegoat::Id3v1Field::Comment => Self::Comment,
      mpegoat::Id3v1Field::Genre => Self::Genre,
    }
  }
}

/// What an MPEG audio stream does not hold of what it was handed, or
/// holds and a reader does not take, by the report of its writer,
/// mpegoat ([`Uncarried::Mpeg`](crate::mux::Uncarried::Mpeg)): mpegoat's
/// `report::Uncarried`, each line as mpegoat documents it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MpegLoss {
  /// The count of frames and bytes: no Xing frame, of a sink that cannot
  /// seek.
  FrameCount,
  /// The table of contents: as for the count.
  SeekTable,
  /// The music length and CRC: as for the count.
  AudioChecksum,
  /// The encoder's short version string.
  Encoder,
  /// The encoder delay and padding: no Xing frame to hold them.
  Gapless {
    /// The delay, in samples.
    delay: u16,
    /// The padding, in samples.
    padding: u16,
  },
  /// The encoder delay and padding, written and not taken by FFmpeg and
  /// symphonia beside the encoder string.
  GaplessUnheeded {
    /// The delay, in samples.
    delay: u16,
    /// The padding, in samples.
    padding: u16,
  },
  /// The count of frames, written and dropped by FFmpeg after an ID3v1
  /// tag.
  FrameCountUnheeded {
    /// The stream's bytes.
    bytes: u32,
  },
  /// An encoder delay and padding past the stream's samples: written as
  /// none.
  GaplessPastStream {
    /// The delay, in samples.
    delay: u16,
    /// The padding, in samples.
    padding: u16,
    /// The stream's samples.
    samples: u64,
  },
  /// A padding below the decoder's delay of 529 samples, which leaves the
  /// last samples undecoded.
  PaddingBelowDecoderDelay {
    /// The padding, in samples.
    padding: u16,
  },
  /// The replay gain: no Xing frame to hold it.
  ReplayGain,
  /// The replay gain, not taken by mpg123.
  ReplayGainUnheeded,
  /// The replay gain, applied 6 dB louder by mpg123.
  ReplayGainRaised,
  /// The replay gain, taken by a reader from the ID3v2 tag in its place.
  ReplayGainOverridden {
    /// The reader.
    reader: MpegReader,
  },
  /// The replay gain's peak, not read by a reader.
  ReplayGainPeakUnread {
    /// The reader.
    reader: MpegReader,
  },
  /// The replay gain stated past its tenth: written cut to the tenth
  /// toward zero, as the tag holds tenths.
  ReplayGainCut {
    /// The hundred-thousandths of a decibel cut of the track's gain.
    track: i16,
    /// Those cut of the album's.
    album: i16,
  },
  /// The stream, to FFmpeg: it ends before two consecutive frames alike,
  /// and opens as no stream.
  ShortStream {
    /// The frames.
    frames: u64,
  },
  /// The first frames, to FFmpeg: before the first two consecutive frames
  /// alike, skipped as junk.
  FramesSkipped {
    /// The frames.
    frames: u64,
  },
  /// The stream, of free format, which FFmpeg and symphonia do not
  /// decode.
  FreeFormat,
  /// The stream, to mpg123: of frames libmpg123 finds no spacing of from
  /// its first, and decodes none or a part of.
  Unsynced,
  /// The ID3v2 tag.
  Id3v2,
  /// The ID3v2 tag, unsynchronised as version 2.3 has it, which FFmpeg
  /// misreads.
  Id3v2Unsynchronised,
  /// The ID3v2 tag, skipped whole by mpg123.
  Id3v2Skipped,
  /// A text frame whose first value is empty, read as no frame.
  Id3v2EmptyText {
    /// The place.
    at: Id3v2Place,
  },
  /// The values after a text frame's first, unread.
  Id3v2ValuesUnread {
    /// The place.
    at: Id3v2Place,
  },
  /// A genre FFmpeg reads as another.
  Id3v2GenreRenamed {
    /// The place.
    at: Id3v2Place,
  },
  /// A frame read by FFmpeg under the key of another.
  Id3v2KeyShared {
    /// The place.
    at: Id3v2Place,
    /// The first frame of the key.
    first: Id3v2Place,
  },
  /// A chapter FFmpeg drops or misreads, of 128 bytes or more.
  Id3v2ChapterMisread {
    /// The place.
    at: Id3v2Place,
  },
  /// A chapter of no title, which FFmpeg titles with its element
  /// identifier.
  Id3v2ChapterUntitled {
    /// The chapter's position in the table.
    chapter: usize,
  },
  /// A string of a version 2.3 tag opening with U+FEFF or U+FFFE, which
  /// libmpg123 takes for a byte order mark and hands over without.
  Id3v2ByteOrderMark {
    /// The place.
    at: Id3v2Place,
  },
  /// A list's empty values, which libmpg123 drops: of a version 2.4 tag,
  /// a list opening with an empty value; a `TXXX` of one empty value, the
  /// frame.
  Id3v2EmptyValuesDropped {
    /// The place.
    at: Id3v2Place,
  },
  /// The chapters, to mpg123: written, and handed over by none of
  /// libmpg123's API, which has no place for a chapter. FFmpeg reads
  /// them. Every tag of chapters libmpg123 reads.
  Id3v2ChaptersUnread,
  /// A picture of a MIME type FFmpeg's reader does not know, which it
  /// skips: no attached picture of it. libmpg123 hands it over.
  Id3v2PictureUnread {
    /// The picture.
    at: Id3v2Place,
  },
  /// A picture's description ending in a space, which FFmpeg drops
  /// before it presents the description as the picture's `title`.
  Id3v2DescriptionTrimmed {
    /// The picture.
    at: Id3v2Place,
  },
  /// The ID3v1 tag.
  Id3v1,
  /// The end of an ID3v1 field.
  Id3v1Cut {
    /// The field.
    field: Id3v1Field,
  },
  /// An ID3v1 field's characters outside ISO-8859-1.
  Id3v1Respelled {
    /// The field.
    field: Id3v1Field,
  },
  /// An ID3v1 field FFmpeg misreads.
  Id3v1Misread {
    /// The field.
    field: Id3v1Field,
  },
  /// The ID3v1 tag, to FFmpeg: written and none of it read, as the ID3v2
  /// tag gives FFmpeg text.
  Id3v1Unread,
  /// A loss a later mpegoat names that this release does not.
  Unnamed(Unnamed),
}

impl MpegLoss {
  #[cfg_attr(goat_exhaustive, deny(non_exhaustive_omitted_patterns))]
  pub(crate) fn of(uncarried: Uncarried, places: Places) -> Self {
    let at = |place| places.of(place);
    let reader = MpegReader::of;
    let field = Id3v1Field::of;
    match uncarried {
      Uncarried::FrameCount => Self::FrameCount,
      Uncarried::SeekTable => Self::SeekTable,
      Uncarried::AudioChecksum => Self::AudioChecksum,
      Uncarried::Encoder => Self::Encoder,
      Uncarried::Gapless { delay, padding } => Self::Gapless { delay, padding },
      Uncarried::GaplessUnheeded { delay, padding } => Self::GaplessUnheeded { delay, padding },
      Uncarried::FrameCountUnheeded { bytes } => Self::FrameCountUnheeded { bytes },
      Uncarried::GaplessPastStream {
        delay,
        padding,
        samples,
      } => Self::GaplessPastStream {
        delay,
        padding,
        samples,
      },
      Uncarried::PaddingBelowDecoderDelay { padding } => Self::PaddingBelowDecoderDelay { padding },
      Uncarried::ReplayGain => Self::ReplayGain,
      Uncarried::ReplayGainUnheeded => Self::ReplayGainUnheeded,
      Uncarried::ReplayGainRaised => Self::ReplayGainRaised,
      Uncarried::ReplayGainOverridden { reader: by } => {
        Self::ReplayGainOverridden { reader: reader(by) }
      }
      Uncarried::ReplayGainPeakUnread { reader: by } => {
        Self::ReplayGainPeakUnread { reader: reader(by) }
      }
      Uncarried::ReplayGainCut { track, album } => Self::ReplayGainCut { track, album },
      Uncarried::ShortStream { frames } => Self::ShortStream { frames },
      Uncarried::FramesSkipped { frames } => Self::FramesSkipped { frames },
      Uncarried::FreeFormat => Self::FreeFormat,
      Uncarried::Unsynced => Self::Unsynced,
      Uncarried::Id3v2 => Self::Id3v2,
      Uncarried::Id3v2Unsynchronised => Self::Id3v2Unsynchronised,
      Uncarried::Id3v2Skipped => Self::Id3v2Skipped,
      Uncarried::Id3v2EmptyText { at: place } => Self::Id3v2EmptyText { at: at(place) },
      Uncarried::Id3v2ValuesUnread { at: place } => Self::Id3v2ValuesUnread { at: at(place) },
      Uncarried::Id3v2GenreRenamed { at: place } => Self::Id3v2GenreRenamed { at: at(place) },
      Uncarried::Id3v2KeyShared { at: place, first } => Self::Id3v2KeyShared {
        at: at(place),
        first: at(first),
      },
      Uncarried::Id3v2ChapterMisread { at: place } => Self::Id3v2ChapterMisread { at: at(place) },
      Uncarried::Id3v2ChapterUntitled { chapter } => Self::Id3v2ChapterUntitled { chapter },
      Uncarried::Id3v2ByteOrderMark { at: place } => Self::Id3v2ByteOrderMark { at: at(place) },
      Uncarried::Id3v2EmptyValuesDropped { at: place } => {
        Self::Id3v2EmptyValuesDropped { at: at(place) }
      }
      Uncarried::Id3v2ChaptersUnread => Self::Id3v2ChaptersUnread,
      Uncarried::Id3v2PictureUnread { picture } => Self::Id3v2PictureUnread {
        at: at(Place::Picture(picture)),
      },
      Uncarried::Id3v2DescriptionTrimmed { picture } => Self::Id3v2DescriptionTrimmed {
        at: at(Place::Picture(picture)),
      },
      Uncarried::Id3v1 => Self::Id3v1,
      Uncarried::Id3v1Cut { field: of } => Self::Id3v1Cut { field: field(of) },
      Uncarried::Id3v1Respelled { field: of } => Self::Id3v1Respelled { field: field(of) },
      Uncarried::Id3v1Misread { field: of } => Self::Id3v1Misread { field: field(of) },
      Uncarried::Id3v1Unread => Self::Id3v1Unread,
      other => Self::Unnamed(Unnamed::new(Said::MpegLoss(other))),
    }
  }
}

#[cfg(test)]
mod tests;
