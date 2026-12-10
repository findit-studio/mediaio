//! Each of oggoat's variants maps to this crate's of its name, every field
//! carried to the field of its name: each field is given a value of its
//! own, so two fields swapped in a mapping read back swapped.

use mediaencode::mediaspine::demuxer::TrackIndex;
use oggoat::page::{GranulePosition, Serial};

use super::*;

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
fn header_refusals_map_by_name() {
  use HeaderRefusal as W;
  use OggHeaderRule as O;
  each(
    &[
      (
        W::OpusHeadTooShort {
          bytes: 1,
          needed: 2,
        },
        O::OpusHeadTooShort {
          bytes: 1,
          needed: 2,
        },
      ),
      (
        W::OpusHeadTooLong {
          version: 3,
          bytes: 4,
          fields: 5,
        },
        O::OpusHeadTooLong {
          version: 3,
          bytes: 4,
          fields: 5,
        },
      ),
      (
        W::OpusHeadPastFirstPage { bytes: 6, most: 7 },
        O::OpusHeadPastFirstPage { bytes: 6, most: 7 },
      ),
      (W::OpusHeadSignature, O::OpusHeadSignature),
      (
        W::OpusHeadVersion { version: 8 },
        O::OpusHeadVersion { version: 8 },
      ),
      (W::OpusChannelMapping, O::OpusChannelMapping),
      (W::XiphHeaders, O::XiphHeaders),
      (W::VorbisIdentification, O::VorbisIdentification),
      (W::VorbisSetup, O::VorbisSetup),
      (W::FlacStreamInfo, O::FlacStreamInfo),
      (
        W::FlacCommentTooLong { bytes: 9 },
        O::FlacCommentTooLong { bytes: 9 },
      ),
      (W::TheoraIdentification, O::TheoraIdentification),
      (
        W::TheoraHeaderTooLong { bytes: 10 },
        O::TheoraHeaderTooLong { bytes: 10 },
      ),
      (W::TheoraSetup, O::TheoraSetup),
      (
        W::Vp8Dimensions {
          width: 11,
          height: 12,
        },
        O::Vp8Dimensions {
          width: 11,
          height: 12,
        },
      ),
      (
        W::Vp8FrameRate {
          numerator: 13,
          denominator: 14,
        },
        O::Vp8FrameRate {
          numerator: 13,
          denominator: 14,
        },
      ),
      (
        W::Vp8AspectRatio {
          numerator: 15,
          denominator: 16,
        },
        O::Vp8AspectRatio {
          numerator: 15,
          denominator: 16,
        },
      ),
    ],
    O::of,
  );
}

#[test]
fn comment_refusals_map_by_name() {
  use CommentRefusal as W;
  use OggCommentRule as O;
  each(
    &[
      (W::FieldName { index: 1 }, O::FieldName { index: 1 }),
      (W::TooLong, O::TooLong),
      (
        W::ChapterNumber { number: 2 },
        O::ChapterNumber { number: 2 },
      ),
      (
        W::ChapterOrder {
          index: 3,
          number: 4,
        },
        O::ChapterOrder {
          index: 3,
          number: 4,
        },
      ),
      (
        W::ChapterStart {
          number: 5,
          start_ms: 6,
        },
        O::ChapterStart {
          number: 5,
          start_ms: 6,
        },
      ),
      (
        W::ChapterField {
          index: 7,
          number: 8,
        },
        O::ChapterField {
          index: 7,
          number: 8,
        },
      ),
      (
        W::BufferTooSmall {
          needed: 9,
          bytes: 10,
        },
        O::BufferTooSmall {
          needed: 9,
          bytes: 10,
        },
      ),
    ],
    O::of,
  );
}

#[test]
fn open_refusals_map_by_name_with_their_tracks() {
  use MuxOpenError as W;
  use OggOpenRule as O;
  // The writer's tracks are this crate's at an offset, so a mapping that
  // took one for the other reads wrong.
  let first = |writer: usize| TrackIndex::new(writer + 100);
  let cases = [
    (W::NoTracks, (None, O::NoTracks)),
    (
      W::SerialRepeated {
        first: 1,
        track: 2,
        serial: Serial::new(3),
      },
      (
        Some(2),
        O::SerialRepeated {
          first: TrackIndex::new(101),
          serial: 3,
        },
      ),
    ),
    (
      W::Comment {
        track: 4,
        refusal: CommentRefusal::TooLong,
      },
      (Some(4), O::Comment(OggCommentRule::TooLong)),
    ),
    (
      W::Header {
        track: 5,
        refusal: HeaderRefusal::VorbisSetup,
      },
      (Some(5), O::Header(OggHeaderRule::VorbisSetup)),
    ),
    (
      W::OutOfMemory { bytes: 6 },
      (None, O::OutOfMemory { bytes: 6 }),
    ),
  ];
  for (writer, ours) in cases {
    let mapped = O::of(writer, first);
    assert_eq!(mapped, ours);
    assert!(!mapped.1.to_string().is_empty());
  }
}

#[test]
fn packet_refusals_map_by_name() {
  use OggPacketRule as O;
  use PacketRefusal as W;
  each(
    &[
      (
        W::Unrepresentable {
          pts: -1,
          duration: 2,
        },
        O::Unrepresentable {
          pts: -1,
          duration: 2,
        },
      ),
      (
        W::TimeWentBack {
          last: 3,
          offered: 4,
        },
        O::TimeWentBack {
          last: 3,
          offered: 4,
        },
      ),
      (
        W::DurationDisagrees {
          stated: 5,
          samples: 6,
        },
        O::DurationDisagrees {
          stated: 5,
          samples: 6,
        },
      ),
      (
        W::Gap {
          expected: 7,
          offered: 8,
        },
        O::Gap {
          expected: 7,
          offered: 8,
        },
      ),
      (
        W::Overlap {
          expected: 9,
          offered: 10,
        },
        O::Overlap {
          expected: 9,
          offered: 10,
        },
      ),
      (
        W::AfterCut {
          stated: 11,
          samples: 12,
        },
        O::AfterCut {
          stated: 11,
          samples: 12,
        },
      ),
      (W::OpusPacket, O::OpusPacket),
      (
        W::OpusBelowPreSkip {
          samples: 13,
          pre_skip: 14,
        },
        O::OpusBelowPreSkip {
          samples: 13,
          pre_skip: 14,
        },
      ),
      (
        W::OpusLateCut {
          begin: 15,
          stated: 16,
          samples: 17,
        },
        O::OpusLateCut {
          begin: 15,
          stated: 16,
          samples: 17,
        },
      ),
      (W::VorbisNotAudio, O::VorbisNotAudio),
      (W::FlacNotAFrame, O::FlacNotAFrame),
      (W::TheoraNotAFrame, O::TheoraNotAFrame),
      (W::StartsOnInterFrame, O::StartsOnInterFrame),
      (
        W::KeyFrameDistance {
          frames: 18,
          most: 19,
        },
        O::KeyFrameDistance {
          frames: 18,
          most: 19,
        },
      ),
      (W::FrameRepeated { pts: 20 }, O::FrameRepeated { pts: 20 }),
      (
        W::FrameLastsNothing { pts: 21 },
        O::FrameLastsNothing { pts: 21 },
      ),
      (
        W::GapAfterFirstFrame { pts: 22 },
        O::GapAfterFirstFrame { pts: 22 },
      ),
      (W::GapAfterGap { pts: 23 }, O::GapAfterGap { pts: 23 }),
      (
        W::GapFrameTooLarge {
          pts: 24,
          bytes: 25,
          most: 26,
        },
        O::GapFrameTooLarge {
          pts: 24,
          bytes: 25,
          most: 26,
        },
      ),
      (
        W::FlacStartsElsewhere { pts: 27 },
        O::FlacStartsElsewhere { pts: 27 },
      ),
      (
        W::VorbisShortBlockAtZero { pts: 28 },
        O::VorbisShortBlockAtZero { pts: 28 },
      ),
      (W::Vp8KeyInRun { pts: 29 }, O::Vp8KeyInRun { pts: 29 }),
      (W::Vp8RunTooLong { pts: 30 }, O::Vp8RunTooLong { pts: 30 }),
      (W::Vp8GapAfterRun { pts: 31 }, O::Vp8GapAfterRun { pts: 31 }),
      (W::Vp8Empty, O::Vp8Empty),
      (W::Vp8FrameCount { end: 32 }, O::Vp8FrameCount { end: 32 }),
    ],
    O::of,
  );
}

#[test]
fn end_and_page_refusals_map_by_name() {
  each(
    &[
      (
        EndRefusal::OpusBelowPreSkip {
          samples: 1,
          pre_skip: 2,
        },
        OggEndRule::OpusBelowPreSkip {
          samples: 1,
          pre_skip: 2,
        },
      ),
      (
        EndRefusal::OpusEmpty { pre_skip: 3 },
        OggEndRule::OpusEmpty { pre_skip: 3 },
      ),
    ],
    OggEndRule::of,
  );
  let position = |value| GranulePosition::new(value).expect("a position");
  use OggPageRule as O;
  use PageRefusal as W;
  each(
    &[
      (
        W::BufferTooSmall { bytes: 1 },
        O::BufferTooSmall { bytes: 1 },
      ),
      (
        W::FirstPacketTooLarge { bytes: 2, most: 3 },
        O::FirstPacketTooLarge { bytes: 2, most: 3 },
      ),
      (
        W::PositionWentBack {
          last: position(4),
          offered: position(5),
        },
        O::PositionWentBack {
          last: 4,
          offered: 5,
        },
      ),
      (W::SequenceExhausted, O::SequenceExhausted),
      (W::NoPacketToJoin, O::NoPacketToJoin),
      (
        W::JoinTooLarge { bytes: 6, most: 7 },
        O::JoinTooLarge { bytes: 6, most: 7 },
      ),
      (W::Ended, O::Ended),
      (W::Failed, O::Failed),
    ],
    O::of,
  );
}

#[test]
fn call_refusals_map_by_name_with_their_tracks() {
  use MuxRefusal as W;
  use OggRule as O;
  let cases = [
    (W::HeadersPending, (None, O::HeadersPending)),
    (W::HeadersWritten, (None, O::HeadersWritten)),
    (
      W::UnknownTrack {
        track: 1,
        tracks: 2,
      },
      (Some(1), O::UnknownTrack { tracks: 2 }),
    ),
    (W::TrackEnded { track: 3 }, (Some(3), O::TrackEnded)),
    (W::Finished, (None, O::Finished)),
    (W::Failed, (None, O::Failed)),
    (
      W::Packet {
        track: 4,
        refusal: PacketRefusal::OpusPacket,
      },
      (Some(4), O::Packet(OggPacketRule::OpusPacket)),
    ),
    (
      W::TrackEnd {
        track: 5,
        refusal: EndRefusal::OpusEmpty { pre_skip: 6 },
      },
      (Some(5), O::TrackEnd(OggEndRule::OpusEmpty { pre_skip: 6 })),
    ),
    (W::NothingWritten, (None, O::NothingWritten)),
    (
      W::Page {
        track: 7,
        refusal: PageRefusal::Ended,
      },
      (Some(7), O::Page(OggPageRule::Ended)),
    ),
  ];
  for (writer, ours) in cases {
    let mapped = O::of(writer);
    assert_eq!(mapped, ours);
    assert!(!mapped.1.to_string().is_empty());
  }
}

#[test]
fn losses_map_by_name_with_their_tracks() {
  use OggLoss as O;
  use Uncarried as W;
  let cases = [
    (
      W::EncoderComment { track: 1, bytes: 2 },
      (Some(1), O::EncoderComment { bytes: 2 }),
    ),
    (
      W::FlacBlocks { track: 3, bytes: 4 },
      (Some(3), O::FlacBlocks { bytes: 4 }),
    ),
    (
      W::InvisibleFrameTimes { track: 5 },
      (Some(5), O::InvisibleFrameTimes),
    ),
    (W::FrameDurations { track: 6 }, (Some(6), O::FrameDurations)),
    (W::CommentNul { track: 7 }, (Some(7), O::CommentNul)),
    (W::NoPackets { track: 8 }, (Some(8), O::NoPackets)),
    (
      W::VorbisOnePacket { track: 9 },
      (Some(9), O::VorbisOnePacket),
    ),
    (W::PagesLate { track: 10 }, (Some(10), O::PagesLate)),
  ];
  for (writer, ours) in cases {
    assert_eq!(O::of(writer), ours);
  }
}
