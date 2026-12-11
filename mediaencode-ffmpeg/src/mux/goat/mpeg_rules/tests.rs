//! Each of mpegoat's variants maps to this crate's of its name, every
//! field carried to the field of its name, and each place in the ID3v2 tag
//! to what of the table it was made of: each field is given a value of its
//! own, so two fields swapped in a mapping read back swapped.

use mpegoat::FrameHeader;

use super::*;

/// The audio track and the cover's, apart, so a place named by the wrong
/// one reads wrong.
const PLACES: Places = Places {
  audio: TrackIndex::new(1),
  cover: Some(TrackIndex::new(4)),
};

/// The language's place, the cover's, and chapter 7's title's.
const LANGUAGE: Place = Place::Text(0);
const COVER: Place = Place::Picture(0);
const TITLE: Place = Place::ChapterText {
  chapter: 7,
  frame: 0,
};
const OUR_LANGUAGE: Id3v2Place = Id3v2Place::Language {
  track: TrackIndex::new(1),
};
const OUR_COVER: Id3v2Place = Id3v2Place::Cover {
  track: TrackIndex::new(4),
};
const OUR_TITLE: Id3v2Place = Id3v2Place::ChapterTitle { chapter: 7 };

/// Maps each case, and asserts it reads as the expected, and that the
/// rule renders as text, as the report prints it.
fn each<W: Copy, O: PartialEq + core::fmt::Debug + core::fmt::Display>(
  cases: &[(W, O)],
  of: impl Fn(W) -> O,
) {
  for (writer, ours) in cases {
    let mapped = of(*writer);
    assert_eq!(&mapped, ours);
    assert!(
      !mapped.to_string().is_empty(),
      "{mapped:?} renders as nothing"
    );
  }
}

#[test]
fn places_name_what_of_the_table_they_were_made_of() {
  assert_eq!(PLACES.of(LANGUAGE), OUR_LANGUAGE);
  assert_eq!(PLACES.of(COVER), OUR_COVER);
  assert_eq!(PLACES.of(TITLE), OUR_TITLE);
  // With no cover written, a picture is named by the audio track.
  let bare = Places {
    cover: None,
    ..PLACES
  };
  assert_eq!(
    bare.of(COVER),
    Id3v2Place::Cover {
      track: TrackIndex::new(1)
    }
  );
  assert_eq!(OUR_LANGUAGE.to_string(), "track 1's language");
  assert_eq!(OUR_COVER.to_string(), "the cover of track 4");
  assert_eq!(OUR_TITLE.to_string(), "chapter 7's title");
}

#[test]
fn header_and_frame_refusals_map_by_name() {
  use HeaderRefusal as H;
  use MpegHeaderRule as OH;
  each(
    &[
      (H::Sync, OH::Sync),
      (H::Version, OH::Version),
      (H::Layer, OH::Layer),
      (H::BitRate, OH::BitRate),
      (H::SampleRate, OH::SampleRate),
    ],
    OH::of,
  );
  // MPEG-1 layer III at 128 kb/s: one of 44.1 kHz, one of 48 kHz.
  let first = FrameHeader::from_bits(0xFFFB_9064).expect("a header");
  let offered = FrameHeader::from_bits(0xFFFB_9464).expect("a header");
  use FrameRefusal as W;
  use MpegFrameRule as O;
  each(
    &[
      (W::Truncated { len: 1 }, O::Truncated { len: 1 }),
      (W::Header(H::Sync), O::Header(OH::Sync)),
      (
        W::Layer {
          declared: Layer::II,
          offered: Layer::III,
        },
        O::Layer {
          declared: MpegLayer::II,
          offered: MpegLayer::III,
        },
      ),
      (
        W::Layer {
          declared: Layer::I,
          offered: Layer::II,
        },
        O::Layer {
          declared: MpegLayer::I,
          offered: MpegLayer::II,
        },
      ),
      (
        W::Mode {
          bit_rate: 2,
          mode: ChannelMode::Stereo,
        },
        O::Mode {
          bit_rate: 2,
          mode: MpegChannelMode::Stereo,
        },
      ),
      (
        W::Mode {
          bit_rate: 3,
          mode: ChannelMode::JointStereo,
        },
        O::Mode {
          bit_rate: 3,
          mode: MpegChannelMode::JointStereo,
        },
      ),
      (
        W::Mode {
          bit_rate: 4,
          mode: ChannelMode::DualChannel,
        },
        O::Mode {
          bit_rate: 4,
          mode: MpegChannelMode::DualChannel,
        },
      ),
      (
        W::Mode {
          bit_rate: 5,
          mode: ChannelMode::Mono,
        },
        O::Mode {
          bit_rate: 5,
          mode: MpegChannelMode::Mono,
        },
      ),
      (W::FreeFormat, O::FreeFormat),
      (W::Slots { len: 13 }, O::Slots { len: 13 }),
      (
        W::Length {
          expected: 6,
          offered: 7,
        },
        O::Length {
          expected: 6,
          offered: 7,
        },
      ),
      (
        W::Stream { first, offered },
        O::Stream {
          first: 0xFFFB_9064,
          offered: 0xFFFB_9464,
        },
      ),
      (
        W::XingFrame {
          signature: *b"Info",
        },
        O::XingFrame {
          signature: *b"Info",
        },
      ),
      (W::StreamTooLong { bytes: 8 }, O::StreamTooLong { bytes: 8 }),
    ],
    O::of,
  );
}

#[test]
fn lame_refusals_map_by_name() {
  use LameRefusal as W;
  use LameRule as O;
  each(
    &[
      (W::EncoderLen { len: 1 }, O::EncoderLen { len: 1 }),
      (W::Delay { samples: 2 }, O::Delay { samples: 2 }),
      (W::Skip { samples: 3 }, O::Skip { samples: 3 }),
      (W::Padding { samples: 4 }, O::Padding { samples: 4 }),
      (W::Gain { tenths: -5 }, O::Gain { tenths: -5 }),
      (W::EncoderNul { at: 6 }, O::EncoderNul { at: 6 }),
      (
        W::GainMicrobels {
          microbels: -5_110_001,
        },
        O::GainMicrobels {
          microbels: -5_110_001,
        },
      ),
    ],
    O::of,
  );
  // The rule as `write` reports it, of the frame or of the trim.
  assert!(
    !MpegRule::Gapless(O::Skip { samples: 3 })
      .to_string()
      .is_empty()
  );
  assert!(
    !MpegRule::Frame(MpegFrameRule::FreeFormat)
      .to_string()
      .is_empty()
  );
}

#[test]
fn id3v2_refusals_map_by_name_and_place() {
  use Id3v2Refusal as W;
  use Id3v2Rule as O;
  let cover = TrackIndex::new(4);
  let cases = [
    (W::Empty, O::Empty),
    (W::FrameId { at: LANGUAGE }, O::FrameId { at: OUR_LANGUAGE }),
    (W::NotText { at: TITLE }, O::NotText { at: OUR_TITLE }),
    (W::Nul { at: LANGUAGE }, O::Nul { at: OUR_LANGUAGE }),
    (W::Newline { at: TITLE }, O::Newline { at: OUR_TITLE }),
    (
      W::Supplementary { at: LANGUAGE },
      O::Supplementary { at: OUR_LANGUAGE },
    ),
    (
      W::DescriptionLen {
        picture: 0,
        chars: 65,
      },
      O::DescriptionLen {
        track: cover,
        chars: 65,
      },
    ),
    (
      W::ValueCount {
        at: TITLE,
        values: 2,
      },
      O::ValueCount {
        at: OUR_TITLE,
        values: 2,
      },
    ),
    (
      W::EmptyValue { at: LANGUAGE },
      O::EmptyValue { at: OUR_LANGUAGE },
    ),
    (W::MimeType { picture: 0 }, O::MimeType { track: cover }),
    (
      W::EmptyPicture { picture: 0 },
      O::EmptyPicture { at: OUR_COVER },
    ),
    (W::FileIcon { picture: 0 }, O::FileIcon { at: OUR_COVER }),
    (
      W::Repeated {
        at: COVER,
        first: TITLE,
      },
      O::Repeated {
        at: OUR_COVER,
        first: OUR_TITLE,
      },
    ),
    (
      W::ChapterCount { chapters: 256 },
      O::ChapterCount { chapters: 256 },
    ),
    (W::ChapterSpan { chapter: 3 }, O::ChapterSpan { chapter: 3 }),
    (W::TooLarge { bytes: 9 }, O::TooLarge { bytes: 9 }),
  ];
  each(&cases, |refusal| O::of(refusal, PLACES));
  let opened = MpegOpenRule::of(OpenError::Id3v2(W::Empty), PLACES);
  assert_eq!(opened, MpegOpenRule::Id3v2(O::Empty));
  assert!(!opened.to_string().is_empty());
}

#[test]
fn losses_map_by_name_and_place() {
  use MpegLoss as O;
  use Uncarried as W;
  let cases = [
    (W::FrameCount, O::FrameCount),
    (W::SeekTable, O::SeekTable),
    (W::AudioChecksum, O::AudioChecksum),
    (W::Encoder, O::Encoder),
    (
      W::Gapless {
        delay: 1,
        padding: 2,
      },
      O::Gapless {
        delay: 1,
        padding: 2,
      },
    ),
    (
      W::GaplessUnheeded {
        delay: 3,
        padding: 4,
      },
      O::GaplessUnheeded {
        delay: 3,
        padding: 4,
      },
    ),
    (
      W::FrameCountUnheeded { bytes: 5 },
      O::FrameCountUnheeded { bytes: 5 },
    ),
    (
      W::GaplessPastStream {
        delay: 6,
        padding: 7,
        samples: 8,
      },
      O::GaplessPastStream {
        delay: 6,
        padding: 7,
        samples: 8,
      },
    ),
    (
      W::PaddingBelowDecoderDelay { padding: 9 },
      O::PaddingBelowDecoderDelay { padding: 9 },
    ),
    (W::ReplayGain, O::ReplayGain),
    (W::ReplayGainUnheeded, O::ReplayGainUnheeded),
    (W::ReplayGainRaised, O::ReplayGainRaised),
    (
      W::ReplayGainOverridden {
        reader: Reader::Ffmpeg,
      },
      O::ReplayGainOverridden {
        reader: MpegReader::Ffmpeg,
      },
    ),
    (
      W::ReplayGainPeakUnread {
        reader: Reader::Mpg123,
      },
      O::ReplayGainPeakUnread {
        reader: MpegReader::Mpg123,
      },
    ),
    (W::ShortStream { frames: 10 }, O::ShortStream { frames: 10 }),
    (
      W::FramesSkipped { frames: 11 },
      O::FramesSkipped { frames: 11 },
    ),
    (W::FreeFormat, O::FreeFormat),
    (W::Id3v2, O::Id3v2),
    (W::Id3v2Unsynchronised, O::Id3v2Unsynchronised),
    (W::Id3v2Skipped, O::Id3v2Skipped),
    (
      W::Id3v2EmptyText { at: LANGUAGE },
      O::Id3v2EmptyText { at: OUR_LANGUAGE },
    ),
    (
      W::Id3v2ValuesUnread { at: TITLE },
      O::Id3v2ValuesUnread { at: OUR_TITLE },
    ),
    (
      W::Id3v2GenreRenamed { at: LANGUAGE },
      O::Id3v2GenreRenamed { at: OUR_LANGUAGE },
    ),
    (
      W::Id3v2KeyShared {
        at: TITLE,
        first: COVER,
      },
      O::Id3v2KeyShared {
        at: OUR_TITLE,
        first: OUR_COVER,
      },
    ),
    (
      W::Id3v2ChapterMisread { at: TITLE },
      O::Id3v2ChapterMisread { at: OUR_TITLE },
    ),
    (
      W::Id3v2ChapterUntitled { chapter: 12 },
      O::Id3v2ChapterUntitled { chapter: 12 },
    ),
    (W::Id3v1, O::Id3v1),
    (
      W::Id3v1Cut {
        field: mpegoat::Id3v1Field::Title,
      },
      O::Id3v1Cut {
        field: Id3v1Field::Title,
      },
    ),
    (
      W::Id3v1Cut {
        field: mpegoat::Id3v1Field::Artist,
      },
      O::Id3v1Cut {
        field: Id3v1Field::Artist,
      },
    ),
    (
      W::Id3v1Respelled {
        field: mpegoat::Id3v1Field::Album,
      },
      O::Id3v1Respelled {
        field: Id3v1Field::Album,
      },
    ),
    (
      W::Id3v1Respelled {
        field: mpegoat::Id3v1Field::Year,
      },
      O::Id3v1Respelled {
        field: Id3v1Field::Year,
      },
    ),
    (
      W::Id3v1Misread {
        field: mpegoat::Id3v1Field::Comment,
      },
      O::Id3v1Misread {
        field: Id3v1Field::Comment,
      },
    ),
    (
      W::Id3v1Misread {
        field: mpegoat::Id3v1Field::Genre,
      },
      O::Id3v1Misread {
        field: Id3v1Field::Genre,
      },
    ),
    (W::Id3v1Unread, O::Id3v1Unread),
    (
      W::ReplayGainCut {
        track: -13,
        album: 14,
      },
      O::ReplayGainCut {
        track: -13,
        album: 14,
      },
    ),
    (W::Unsynced, O::Unsynced),
    (
      W::Id3v2ByteOrderMark { at: TITLE },
      O::Id3v2ByteOrderMark { at: OUR_TITLE },
    ),
    (
      W::Id3v2EmptyValuesDropped { at: LANGUAGE },
      O::Id3v2EmptyValuesDropped { at: OUR_LANGUAGE },
    ),
    (W::Id3v2ChaptersUnread, O::Id3v2ChaptersUnread),
    (
      W::Id3v2PictureUnread { picture: 0 },
      O::Id3v2PictureUnread { at: OUR_COVER },
    ),
    (
      W::Id3v2DescriptionTrimmed { picture: 0 },
      O::Id3v2DescriptionTrimmed { at: OUR_COVER },
    ),
  ];
  for (writer, ours) in cases {
    assert_eq!(O::of(writer, PLACES), ours);
  }
}
