#![doc = include_str!("../README.md")]
#![cfg_attr(docsrs, feature(doc_cfg))]
#![cfg_attr(docsrs, allow(unused_attributes))]
#![deny(missing_docs)]
#![forbid(unsafe_code)]
// CI's nightly step: every match over a writer's `#[non_exhaustive]` types
// names each of its variants (see `mux::goat`).
#![cfg_attr(goat_exhaustive, feature(non_exhaustive_omitted_patterns_lint))]

pub mod catalogue;
pub mod mux;

pub use catalogue::{Admitted, CATALOGUE, EncoderRefusal, Entry, License, encoder_by_name, lookup};
pub use mux::{
  AutomaticFilter, BitRateBox, CarrierMuxer, CodedSideDataReadBack, ContainerName, Counts,
  FfmpegMuxRefusal, FfmpegMuxer, FfmpegOwnedMuxer, Found, GoatWriter, Id3v1Field, Id3v2Place,
  Id3v2Rule, LameRule, LayoutReadBack, MpegChannelMode, MpegFrameRule, MpegHeaderRule, MpegLayer,
  MpegLoss, MpegOpenRule, MpegReader, MpegRule, MuxFault, MuxOpenError, MuxOptions, MuxReport,
  MuxStage, OggCommentAt, OggCommentLoss, OggCommentRule, OggEndRule, OggHeaderRule, OggLoss,
  OggOpenRule, OggPacketRule, OggPageRule, OggReader, OggRule, PayloadRule, Rewrite, SideDataFate,
  Uncarried, Unfollowed, Unnamed, Why, WriteBtrt, WrittenOtherwise, WrittenPart,
};
// What a fault and a refusal name, from the base's muxing context. That
// module is hidden from the base's documentation, but these four are this
// crate's public face: the FFmpeg crates move in lockstep, and a change to
// them is a change to this crate's API, the hidden marking there
// notwithstanding.
pub use mediaio_ffmpeg::output::{OutputCall, OutputError, OutputPhase, OutputText};

// The faces this adapter implements, and the vocabulary they speak.
pub use mediaencode;
