//! **`layout_agreement` on files opened directly**
//! (findit-studio/mediaio#93): the ticket of a track beside the
//! description this crate's demuxer makes of the same track, and beside
//! the description of every other file's.
//!
//! Three kinds of layout that real writers produce and that a matrix built
//! from FFmpeg's named layouts in their own order does not reach:
//!
//! - **a native order whose mask has no name** — `FL+FR+TC`, which a WAV's
//!   channel mask or a MOV's `chan` atom states as readily as stereo. Its
//!   description has no closed name, and its rendering is text no table
//!   holds;
//! - **a custom order** — the same speakers as a named layout in another
//!   order, as MOV's `chan` atom carries `FR+FL`. Its map's ids do not
//!   ascend, and it is another layout than the one its speakers would make
//!   as a mask;
//! - **a custom order that holds one speaker twice** — dual mono, `FC+FC`.
//!   Its two positions have the same id, which no mask can say.
//!
//! What each file holds is written down here, checked first against
//! libavformat's own reading of the file, and only then asked of the
//! crate. The files are committed and made by
//! `tests/fixtures/channel_layout/make.sh`; the README beside them says
//! how.

use std::path::{Path, PathBuf};

use ffmpeg_next::ffi;
use mediadecode::demuxer::{Demuxer, TrackParams};
use mediadecode_ffmpeg::{
  ChannelLayoutTicket, FfmpegDemuxer, FfmpegOwnedDemuxer, LayoutAgreement, layout_agreement,
};
use mediaframe::audio::{ChannelLayout, ChannelLayoutDescription, ChannelOrder};

const NATIVE: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE as i32;
const CUSTOM: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_CUSTOM as i32;

// The speakers these files use, as libavutil numbers them (`AVChannel`).
const FL: i32 = 0;
const FR: i32 = 1;
const FC: i32 = 2;
const LFE: i32 = 3;
const SL: i32 = 9;
const SR: i32 = 10;
const TC: i32 = 11;
const TFL: i32 = 12;
const TFR: i32 = 14;

/// What one fixture's one track states, written down.
struct Fixture {
  name: &'static str,
  /// The raw `AVChannelOrder`.
  order: i32,
  /// The channel at each index.
  channels: &'static [i32],
  /// The closed name the crate's description gives it, or the open arm's
  /// default where FFmpeg has no name for it.
  kind: ChannelLayout,
  /// FFmpeg's rendering of it, which the description carries as text.
  text: &'static str,
}

fn fixtures() -> Vec<Fixture> {
  let unnamed = ChannelLayout::default;
  vec![
    Fixture {
      name: "fl-fr-tc.wav",
      order: NATIVE,
      channels: &[FL, FR, TC],
      kind: unnamed(),
      text: "3 channels (FL+FR+TC)",
    },
    Fixture {
      name: "fl-fr-tc.mov",
      order: NATIVE,
      channels: &[FL, FR, TC],
      kind: unnamed(),
      text: "3 channels (FL+FR+TC)",
    },
    Fixture {
      name: "fc-lfe.wav",
      order: NATIVE,
      channels: &[FC, LFE],
      kind: unnamed(),
      text: "2 channels (FC+LFE)",
    },
    Fixture {
      name: "quad-side-tops.wav",
      order: NATIVE,
      channels: &[FL, FR, SL, SR, TFL, TFR],
      kind: unnamed(),
      text: "6 channels (FL+FR+SL+SR+TFL+TFR)",
    },
    Fixture {
      name: "stereo.mov",
      order: NATIVE,
      channels: &[FL, FR],
      kind: ChannelLayout::Stereo,
      text: "stereo",
    },
    Fixture {
      name: "3.0.wav",
      order: NATIVE,
      channels: &[FL, FR, FC],
      kind: ChannelLayout::Ch3_0,
      text: "3.0",
    },
    Fixture {
      name: "fr-fl.mov",
      order: CUSTOM,
      channels: &[FR, FL],
      kind: unnamed(),
      text: "2 channels (FR+FL)",
    },
    Fixture {
      name: "fc-fl-fr.mov",
      order: CUSTOM,
      channels: &[FC, FL, FR],
      kind: unnamed(),
      text: "3 channels (FC+FL+FR)",
    },
    Fixture {
      name: "fc-fc.mov",
      order: CUSTOM,
      channels: &[FC, FC],
      kind: unnamed(),
      text: "2 channels (FC+FC)",
    },
  ]
}

fn path(name: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("tests/fixtures/channel_layout")
    .join(name)
}

/// One fixture, read: libavformat's own layout of its one stream, kept
/// with the input that owns it, and the crate's ticket and description of
/// the same track from each carrier lane.
struct Read {
  input: ffmpeg_next::format::context::Input,
  /// The owned lane's row, then the view lane's.
  rows: [(ChannelLayoutTicket, ChannelLayoutDescription); 2],
}

impl Read {
  fn of(fixture: &Fixture) -> Self {
    let name = fixture.name;
    let path = path(name);
    let input = ffmpeg_next::format::input(&path)
      .unwrap_or_else(|e| panic!("{name}: libavformat could not open the fixture: {e}"));
    assert_eq!(input.streams().count(), 1, "{name}: one stream");
    // libavformat's own reading is held to what is written down before
    // the crate opens the file, so that a fixture that is not what this
    // file says fails as that.
    // SAFETY: the input owns one stream (asserted above) and keeps it and
    // its parameters live; the layout is read while `input` is.
    unsafe {
      let raw = core::ptr::addr_of!((*(**(*input.as_ptr()).streams).codecpar).ch_layout);
      assert_eq!(
        ffi::av_channel_layout_check(raw),
        1,
        "{name}: a layout libavutil takes"
      );
      assert_eq!(
        (*raw).order as i32,
        fixture.order,
        "{name}: libavformat's order"
      );
      assert_eq!(
        (*raw).nb_channels as usize,
        fixture.channels.len(),
        "{name}: its count",
      );
      let channels: Vec<i32> = (0..fixture.channels.len() as u32)
        .map(|index| ffi::av_channel_layout_channel_from_index(raw, index) as i32)
        .collect();
      assert_eq!(channels, fixture.channels, "{name}: its channels");
    }

    macro_rules! row {
      ($lane:ty) => {{
        let demuxer = <$lane>::open(&path).unwrap_or_else(|e| panic!("open {name}: {e}"));
        assert_eq!(demuxer.tracks().len(), 1, "{name}: one track");
        let track = &demuxer.tracks()[0];
        let TrackParams::Audio(params) = track.params() else {
          panic!("{name}: an audio track");
        };
        (
          track.extra().ticket().ch_layout().clone(),
          params.channel_layout().clone(),
        )
      }};
    }
    Self {
      rows: [row!(FfmpegOwnedDemuxer), row!(FfmpegDemuxer)],
      input,
    }
  }

  /// libavformat's layout of the stream, for as long as the input lives.
  fn raw(&self) -> *const ffi::AVChannelLayout {
    // SAFETY: the input owns one stream (asserted at the open) and keeps
    // it and its parameters live; the pointer is used while `self` is.
    unsafe { core::ptr::addr_of!((*(**(*self.input.as_ptr()).streams).codecpar).ch_layout) }
  }

  /// The channel libavutil answers for each index of the raw layout.
  fn raw_channels(&self) -> Vec<i32> {
    let raw = self.raw();
    // SAFETY: `raw` is live (above); `av_channel_layout_channel_from_index`
    // reads it and answers `AV_CHAN_NONE` past its count.
    unsafe {
      (0..(*raw).nb_channels.max(0) as u32)
        .map(|index| ffi::av_channel_layout_channel_from_index(raw, index) as i32)
        .collect()
    }
  }
}

/// The fixtures and what was read of each, **each held first to what is
/// written down for it** — by libavformat's reading ([`Read::of`], before
/// the crate opens the file), so that a fixture that is not what this
/// file says fails there and not as a wrong answer; then, here, by the
/// crate's ticket and description, in each lane.
fn read_and_held() -> Vec<(Fixture, Read)> {
  let all: Vec<(Fixture, Read)> = fixtures()
    .into_iter()
    .map(|fixture| {
      let read = Read::of(&fixture);
      (fixture, read)
    })
    .collect();
  for (fixture, read) in &all {
    let name = fixture.name;
    for (lane, (ticket, description)) in ["owned", "view"].iter().zip(&read.rows) {
      let what = format!("{name}, the {lane} lane");
      assert_eq!(ticket.order(), fixture.order, "{what}: the ticket's order");
      assert_eq!(
        ticket.channels() as usize,
        fixture.channels.len(),
        "{what}: the ticket's count",
      );
      if fixture.order == CUSTOM {
        let ids: Vec<i32> = ticket.map().iter().map(|channel| channel.id()).collect();
        assert_eq!(ids, fixture.channels, "{what}: the ticket's map");
        assert_eq!(description.order(), ChannelOrder::Custom, "{what}");
        let listed: Vec<i32> = description
          .custom_channels()
          .iter()
          .map(|spec| spec.raw_id() as i32)
          .collect();
        assert_eq!(listed, fixture.channels, "{what}: the description's list");
      } else {
        let mask = fixture
          .channels
          .iter()
          .fold(0u64, |mask, id| mask | 1 << id);
        assert_eq!(ticket.mask(), mask, "{what}: the ticket's mask");
        assert_eq!(description.order(), ChannelOrder::Native, "{what}");
        assert_eq!(description.native_mask(), Some(mask), "{what}");
      }
      assert_eq!(
        description.known_kind(),
        &fixture.kind,
        "{what}: the description's closed name",
      );
      assert_eq!(description.text(), fixture.text, "{what}: its rendering");
    }
  }
  all
}

/// LAW: **a native order whose mask FFmpeg has no name for is one layout
/// with the description this crate makes of it** — more than a count,
/// though no name is stated anywhere and the rendering is text no table
/// holds — and another layout than a named one of the same count.
///
/// PLANT: a native mask taken for a layout only where the name table
/// holds it turns this red at "fl-fr-tc.wav".
#[test]
fn a_native_mask_without_a_name_is_one_layout_with_its_own_description() {
  let all = read_and_held();
  let unnamed: Vec<&(Fixture, Read)> = all
    .iter()
    .filter(|(fixture, _)| fixture.order == NATIVE && fixture.kind == ChannelLayout::default())
    .collect();
  assert_eq!(
    unnamed
      .iter()
      .map(|(fixture, _)| fixture.name)
      .collect::<Vec<_>>(),
    [
      "fl-fr-tc.wav",
      "fl-fr-tc.mov",
      "fc-lfe.wav",
      "quad-side-tops.wav"
    ],
    "the files whose masks have no name",
  );
  for (fixture, read) in unnamed {
    for (lane, (ticket, description)) in ["owned", "view"].iter().zip(&read.rows) {
      assert_eq!(
        layout_agreement(ticket, description),
        LayoutAgreement::BeyondCount,
        "{}, the {lane} lane: beside its own description",
        fixture.name,
      );
    }
  }

  // The same mask from two containers is one layout; `FL+FR+TC` beside
  // `3.0`, three channels each, is two.
  let of = |name: &str| {
    let (_, read) = all
      .iter()
      .find(|(fixture, _)| fixture.name == name)
      .unwrap_or_else(|| panic!("{name} is a fixture"));
    &read.rows[0]
  };
  let (wav, mov, named) = (of("fl-fr-tc.wav"), of("fl-fr-tc.mov"), of("3.0.wav"));
  assert_eq!(
    layout_agreement(&wav.0, &mov.1),
    LayoutAgreement::BeyondCount
  );
  assert_eq!(
    layout_agreement(&mov.0, &wav.1),
    LayoutAgreement::BeyondCount
  );
  assert_eq!(
    layout_agreement(&wav.0, &named.1),
    LayoutAgreement::Contradiction
  );
  assert_eq!(
    layout_agreement(&named.0, &wav.1),
    LayoutAgreement::Contradiction
  );
}

/// LAW: **a custom map is its speakers in its own order**: MOV's `FR+FL`
/// is one layout with its own description, and another than ordinary
/// stereo — the same two speakers — whichever of the two the ticket is.
/// The same of `FC+FL+FR` beside `3.0`.
///
/// PLANT: a ticket's map required to ascend turns this red at "beside
/// its own description"; a custom list compared with a native mask as a
/// set of speakers, at "beside the description of stereo.mov".
#[test]
fn a_reversed_custom_map_agrees_with_itself_and_contradicts_the_mask_of_its_speakers() {
  let all = read_and_held();
  let of = |name: &str| {
    all
      .iter()
      .find(|(fixture, _)| fixture.name == name)
      .map(|(_, read)| read)
      .unwrap_or_else(|| panic!("{name} is a fixture"))
  };
  for (custom, native) in [("fr-fl.mov", "stereo.mov"), ("fc-fl-fr.mov", "3.0.wav")] {
    let (reversed, plain) = (of(custom), of(native));
    // The two hold the same speakers, and libavutil holds them for two
    // layouts.
    let (mut theirs, mut mine) = (reversed.raw_channels(), plain.raw_channels());
    assert_ne!(theirs, mine, "{custom}: another order than {native}");
    theirs.sort_unstable();
    mine.sort_unstable();
    assert_eq!(theirs, mine, "{custom}: the speakers of {native}");
    // SAFETY: both raw layouts are live with their inputs.
    assert_ne!(
      unsafe { ffi::av_channel_layout_compare(reversed.raw(), plain.raw()) },
      0,
      "libavutil: {custom} is not {native}",
    );

    for lane in 0..2 {
      let (ticket, description) = &reversed.rows[lane];
      let (plain_ticket, plain_description) = &plain.rows[lane];
      assert_eq!(
        layout_agreement(ticket, description),
        LayoutAgreement::BeyondCount,
        "{custom}, lane {lane}: beside its own description",
      );
      assert_eq!(
        layout_agreement(ticket, plain_description),
        LayoutAgreement::Contradiction,
        "{custom}'s ticket, lane {lane}: beside the description of {native}",
      );
      assert_eq!(
        layout_agreement(plain_ticket, description),
        LayoutAgreement::Contradiction,
        "{native}'s ticket, lane {lane}: beside the description of {custom}",
      );
    }
  }
}

/// LAW: **a custom map may hold one speaker at two positions**: dual
/// mono, `FC+FC`, as FFmpeg's PCM encoder and MOV muxer write it. It is
/// one layout with the description this crate makes of it, and another
/// than ordinary stereo, two channels too, whichever of the two the ticket
/// is.
///
/// PLANT: a ticket's map refused where two neighbours have one id turns
/// this red at "beside its own description"; a description's list refused
/// so, the same.
#[test]
fn a_custom_map_may_hold_one_speaker_at_two_positions() {
  let all = read_and_held();
  let of = |name: &str| {
    all
      .iter()
      .find(|(fixture, _)| fixture.name == name)
      .map(|(_, read)| read)
      .unwrap_or_else(|| panic!("{name} is a fixture"))
  };
  let (dual, stereo) = (of("fc-fc.mov"), of("stereo.mov"));
  // Two positions, one speaker; and libavutil holds it for another
  // layout than stereo's two.
  assert_eq!(dual.raw_channels(), [FC, FC], "the same id twice");
  assert_eq!(stereo.raw_channels(), [FL, FR]);
  // SAFETY: both raw layouts are live with their inputs.
  unsafe {
    assert_eq!(
      ffi::av_channel_layout_compare(dual.raw(), dual.raw()),
      0,
      "libavutil: dual mono is itself",
    );
    assert_ne!(
      ffi::av_channel_layout_compare(dual.raw(), stereo.raw()),
      0,
      "libavutil: dual mono is not stereo",
    );
  }
  for lane in 0..2 {
    let (ticket, description) = &dual.rows[lane];
    let (stereo_ticket, stereo_description) = &stereo.rows[lane];
    assert_eq!(
      layout_agreement(ticket, description),
      LayoutAgreement::BeyondCount,
      "fc-fc.mov, lane {lane}: beside its own description",
    );
    assert_eq!(
      layout_agreement(ticket, stereo_description),
      LayoutAgreement::Contradiction,
      "fc-fc.mov's ticket, lane {lane}: beside the description of stereo.mov",
    );
    assert_eq!(
      layout_agreement(stereo_ticket, description),
      LayoutAgreement::Contradiction,
      "stereo.mov's ticket, lane {lane}: beside the description of fc-fc.mov",
    );
  }
}

/// LAW: **every file's ticket beside every file's description is one
/// layout exactly where libavutil holds the two files' layouts for one**
/// (`av_channel_layout_compare` of the two streams' own layouts, read by
/// libavformat) — and exactly where the channels written down for the two
/// are the same in the same order.
///
/// PLANT: each wrong version named above turns this red too, at the pair it
/// gets wrong.
#[test]
fn every_files_ticket_beside_every_files_description_is_as_libavutil_compares_them() {
  let all = read_and_held();
  let mut one = 0;
  for (mine, read) in &all {
    for (theirs, other) in &all {
      // SAFETY: both raw layouts are live with their inputs.
      let same = unsafe { ffi::av_channel_layout_compare(read.raw(), other.raw()) } == 0;
      assert_eq!(
        same,
        mine.channels == theirs.channels,
        "{} and {}: libavutil's comparison is the written channels'",
        mine.name,
        theirs.name,
      );
      let want = if same {
        LayoutAgreement::BeyondCount
      } else {
        LayoutAgreement::Contradiction
      };
      one += usize::from(same);
      for lane in 0..2 {
        assert_eq!(
          layout_agreement(&read.rows[lane].0, &other.rows[lane].1),
          want,
          "{}'s ticket beside {}'s description, lane {lane}",
          mine.name,
          theirs.name,
        );
      }
    }
  }
  // Each beside itself, and the one mask that two containers carry.
  assert_eq!(one, all.len() + 2, "the pairs that are one layout");
}
