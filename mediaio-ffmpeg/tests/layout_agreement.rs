//! **One rule for a channel layout stated in more than one place**
//! (`layout_agreement`; RT12 of the MXF design, findit-studio/mediaio#93).
//! Its own test binary, so that its allocator counts: every allocation
//! through Rust's global allocator is counted on the thread that makes it,
//! and every row of every matrix below is judged inside a counted interval
//! that must count none.
//!
//! **The expectations are FFmpeg's, not this crate's.** Every layout here
//! is built or parsed by libavutil, every ticket is mirrored from one, and
//! whether two of them are one layout is asked of
//! `av_channel_layout_compare`. The crate's private name table is not
//! consulted: the 43 names are `ChannelLayout::ROSTER`'s, each parsed by
//! `av_channel_layout_from_string`.

use std::{
  alloc::{GlobalAlloc, Layout, System},
  cell::Cell,
  ffi::CString,
  ptr::{addr_of_mut, write_unaligned},
};

use ffmpeg_next::{codec::Parameters, ffi};
use mediaframe::audio::{ChannelLayout, ChannelLayoutDescription, ChannelOrder, ChannelSpec};
use mediaio_ffmpeg::{
  ChannelLayoutTicket, CodecTicket, LayoutAgreement,
  channel_layout::{channel_layout_description_from_raw_ptr, channel_order_from_raw},
  layout_agreement,
};
use packvec::Utf8Bytes;

use LayoutAgreement::{BeyondCount, Contradiction, CountAlone};

// ---------------------------------------------------------------------------
//  The counting allocator.
// ---------------------------------------------------------------------------

/// Rust's global allocator, counting each allocation on the thread that
/// makes it.
struct Counting;

thread_local! {
  // A `const` initializer and no destructor: reading it allocates nothing,
  // so the allocator can.
  static ALLOCATIONS: Cell<u64> = const { Cell::new(0) };
}

fn count() {
  let _ = ALLOCATIONS.try_with(|count| count.set(count.get() + 1));
}

fn allocations() -> u64 {
  ALLOCATIONS.with(Cell::get)
}

// SAFETY: every call is forwarded to the system allocator with the
// caller's own arguments; counting touches a thread-local `Cell` only.
unsafe impl GlobalAlloc for Counting {
  unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
    count();
    // SAFETY: the caller's contract, forwarded.
    unsafe { System.alloc(layout) }
  }
  unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
    count();
    // SAFETY: the caller's contract, forwarded.
    unsafe { System.alloc_zeroed(layout) }
  }
  unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
    count();
    // SAFETY: the caller's contract, forwarded.
    unsafe { System.realloc(ptr, layout, new_size) }
  }
  unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
    // SAFETY: the caller's contract, forwarded.
    unsafe { System.dealloc(ptr, layout) }
  }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

// ---------------------------------------------------------------------------
//  Layouts, as libavutil makes them.
// ---------------------------------------------------------------------------

const UNSPEC: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC as i32;
const CUSTOM: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_CUSTOM as i32;
const AMBISONIC: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_AMBISONIC as i32;
const AMBISONIC_BASE: i32 = ffi::AVChannel::AV_CHAN_AMBISONIC_BASE as i32;
const FRONT_LEFT: i32 = ffi::AVChannel::AV_CHAN_FRONT_LEFT as i32;
const FRONT_RIGHT: i32 = ffi::AVChannel::AV_CHAN_FRONT_RIGHT as i32;
/// The id FFmpeg gives a channel whose speaker it does not know: a
/// channel of a layout all the same, and not the id of no channel.
const UNKNOWN: i32 = ffi::AVChannel::AV_CHAN_UNKNOWN as i32;

/// An `AVChannelLayout` this file owns, uninitialized on drop.
struct Av(ffi::AVChannelLayout);

impl Drop for Av {
  fn drop(&mut self) {
    // SAFETY: the layout is libavutil's own or was filled as one, and
    // nothing else holds its map.
    unsafe { ffi::av_channel_layout_uninit(&mut self.0) }
  }
}

impl Av {
  /// An all-zero layout: no order and no channels, and what every
  /// libavutil initializer below starts from.
  fn zeroed() -> Self {
    // SAFETY: an all-zero `AVChannelLayout` is `AV_CHANNEL_ORDER_UNSPEC`
    // with no channels, a valid value.
    Self(unsafe { core::mem::zeroed() })
  }

  /// What `av_channel_layout_from_string` reads `spelling` as, where it
  /// reads it.
  fn parsed(spelling: &str) -> Option<Self> {
    let mut layout = Self::zeroed();
    let spelling = CString::new(spelling).expect("no NUL in a spelling");
    // SAFETY: a live layout to fill and a NUL-terminated string.
    let rc = unsafe { ffi::av_channel_layout_from_string(&mut layout.0, spelling.as_ptr()) };
    (rc == 0).then_some(layout)
  }

  /// A native order of `mask`'s channels.
  fn native(mask: u64) -> Self {
    let mut layout = Self::zeroed();
    // SAFETY: a live layout to fill.
    assert_eq!(
      unsafe { ffi::av_channel_layout_from_mask(&mut layout.0, mask) },
      0,
      "av_channel_layout_from_mask({mask:#x})",
    );
    layout
  }

  /// No order, and `channels` channels.
  fn unordered(channels: i32) -> Self {
    let mut layout = Self::zeroed();
    layout.0.nb_channels = channels;
    layout
  }

  /// An ambisonic order of `channels` channels, the last of them `mask`'s.
  fn ambisonic(channels: i32, mask: u64) -> Self {
    let mut layout = Self::zeroed();
    layout.0.order = ffi::AVChannelOrder::AV_CHANNEL_ORDER_AMBISONIC;
    layout.0.nb_channels = channels;
    layout.0.u.mask = mask;
    layout.checked()
  }

  /// A custom order of `ids`, each under the name beside it — none where
  /// `names` is shorter.
  fn custom(ids: &[i32], names: &[&[u8]]) -> Self {
    let mut layout = Self::zeroed();
    // SAFETY: a live layout to fill; `av_channel_layout_custom_init`
    // allocates a zeroed map of `ids.len()` entries, each written below
    // within it — the id as the integer it is stored as, the name within
    // its sixteen bytes and short of the last, which stays NUL.
    unsafe {
      assert_eq!(
        ffi::av_channel_layout_custom_init(&mut layout.0, ids.len() as i32),
        0,
        "av_channel_layout_custom_init",
      );
      for (index, id) in ids.iter().enumerate() {
        let entry = layout.0.u.map.add(index);
        write_unaligned(addr_of_mut!((*entry).id).cast::<i32>(), *id);
        let name = names.get(index).copied().unwrap_or(b"");
        assert!(name.len() < 16, "a name and its terminator");
        core::ptr::copy_nonoverlapping(
          name.as_ptr(),
          addr_of_mut!((*entry).name).cast::<u8>(),
          name.len(),
        );
      }
    }
    layout.checked()
  }

  /// This layout again, by libavutil's own copy.
  fn copy(&self) -> Self {
    let mut copy = Self::zeroed();
    // SAFETY: a live layout to fill from a live one.
    assert_eq!(
      unsafe { ffi::av_channel_layout_copy(&mut copy.0, &self.0) },
      0,
      "av_channel_layout_copy",
    );
    copy
  }

  /// This layout, which `av_channel_layout_check` takes.
  fn checked(self) -> Self {
    // SAFETY: a live layout, its map as long as its count.
    assert_eq!(
      unsafe { ffi::av_channel_layout_check(&self.0) },
      1,
      "a layout libavutil takes",
    );
    self
  }

  fn order(&self) -> i32 {
    self.0.order as i32
  }

  fn channels(&self) -> i32 {
    self.0.nb_channels
  }

  /// `av_channel_layout_compare`: whether libavutil holds the two for one
  /// layout.
  fn is(&self, other: &Self) -> bool {
    // SAFETY: two live layouts, each `av_channel_layout_check` takes or
    // of no order.
    unsafe { ffi::av_channel_layout_compare(&self.0, &other.0) == 0 }
  }

  /// The channel at every index, for a layout with an order: the mask's
  /// bits lowest first, behind the ambisonic channels where the order has
  /// them, or the map's ids. Written here a second time, apart from the
  /// crate's, and held to libavutil's by [`Self::as_custom`].
  fn ids(&self) -> Vec<i32> {
    // SAFETY: the union's arm is read as its order names it.
    unsafe {
      match self.order() {
        CUSTOM => (0..self.channels() as usize)
          .map(|index| {
            core::ptr::read_unaligned(
              core::ptr::addr_of!((*self.0.u.map.add(index)).id).cast::<i32>(),
            )
          })
          .collect(),
        order => {
          let mask = self.0.u.mask;
          let of_mask = (0..64).filter(|bit| mask >> bit & 1 == 1);
          let ambisonic = match order {
            AMBISONIC => self.channels() - mask.count_ones() as i32,
            _ => 0,
          };
          (0..ambisonic)
            .map(|index| AMBISONIC_BASE + index)
            .chain(of_mask)
            .collect()
        }
      }
    }
  }

  /// The same channels in a custom order, under `names`: one layout with
  /// this one by libavutil's own comparison.
  fn as_custom(&self, names: &[&[u8]]) -> Self {
    let custom = Self::custom(&self.ids(), names);
    assert!(
      custom.is(self),
      "a custom order of a layout's channels is that layout",
    );
    custom
  }

  /// The sixteen name bytes of each entry of a custom map; none for
  /// another order.
  fn names(&self) -> Vec<[u8; 16]> {
    if self.order() != CUSTOM {
      return Vec::new();
    }
    (0..self.channels() as usize)
      .map(|index| {
        // SAFETY: a custom order's map holds its count of entries.
        unsafe {
          core::ptr::read_unaligned(
            core::ptr::addr_of!((*self.0.u.map.add(index)).name).cast::<[u8; 16]>(),
          )
        }
      })
      .collect()
  }

  /// The ticket mirrored from a PCM stream of this layout, as the demuxer
  /// mirrors one.
  fn ticket(&self) -> CodecTicket {
    let mut parameters = Parameters::new();
    // SAFETY: `Parameters::new` allocated a live `AVCodecParameters` (it
    // is checked non-null first) that nothing else holds; the enums are
    // written as the integers they are stored as, and the layout by
    // libavutil's own copy.
    unsafe {
      let par = parameters.as_mut_ptr();
      assert!(!par.is_null(), "avcodec_parameters_alloc");
      write_unaligned(
        addr_of_mut!((*par).codec_type).cast::<i32>(),
        ffi::AVMediaType::AVMEDIA_TYPE_AUDIO as i32,
      );
      write_unaligned(
        addr_of_mut!((*par).codec_id).cast::<i32>(),
        ffi::AVCodecID::AV_CODEC_ID_PCM_S24LE as i32,
      );
      (*par).sample_rate = 48_000;
      assert_eq!(
        ffi::av_channel_layout_copy(addr_of_mut!((*par).ch_layout), &self.0),
        0,
        "av_channel_layout_copy",
      );
    }
    CodecTicket::mirror(&parameters, 0, 1 << 20).expect("a ticket")
  }

  /// The description the crate's own conversion makes of this layout.
  fn described(&self) -> ChannelLayoutDescription {
    // SAFETY: a live layout libavutil filled or checked, its map as long
    // as its count.
    unsafe { channel_layout_description_from_raw_ptr(&self.0) }.expect("a description")
  }
}

// ---------------------------------------------------------------------------
//  The 43 names, and the places a description states one in.
// ---------------------------------------------------------------------------

/// One of the family's closed names, with the layout libavutil gives it.
struct Name {
  kind: ChannelLayout,
  /// FFmpeg's spelling; the family's is `kind.as_str()`.
  ffmpeg: &'static str,
  layout: Av,
  /// The layout's order and mask, as the crate's conversion states them.
  structure: ChannelLayoutDescription,
  /// The same channels as a custom order's list, without labels.
  list: Vec<ChannelSpec>,
}

/// `ChannelLayout::ROSTER`, each name parsed by libavutil under FFmpeg's
/// spelling of it.
fn names() -> Vec<Name> {
  let names: Vec<Name> = ChannelLayout::ROSTER
    .iter()
    .map(|kind| {
      let ffmpeg = match kind {
        ChannelLayout::Ambisonic1 => "ambisonic 1",
        ChannelLayout::Ambisonic2 => "ambisonic 2",
        ChannelLayout::Ambisonic3 => "ambisonic 3",
        kind => kind.as_str(),
      };
      let layout = Av::parsed(ffmpeg).unwrap_or_else(|| panic!("FFmpeg parses {ffmpeg:?}"));
      let structure = layout
        .described()
        .with_known_kind(ChannelLayout::default())
        .with_text("");
      let list = layout.as_custom(&[]).described().custom_channels().to_vec();
      Name {
        kind: kind.clone(),
        ffmpeg,
        layout,
        structure,
        list,
      }
    })
    .collect();
  assert_eq!(names.len(), 43, "the family's closed names");
  names
}

/// Where a description states a layout.
#[derive(Copy, Clone, Debug)]
enum Place {
  /// The closed `known_kind`.
  Kind,
  /// `Other(text)`, in the family's spelling and in FFmpeg's.
  OtherFamily,
  OtherFfmpeg,
  /// `text`, in both.
  TextFamily,
  TextFfmpeg,
  /// The order with its mask.
  Structure,
  /// A custom order with its list.
  List,
}

const PLACES: [Place; 7] = [
  Place::Kind,
  Place::OtherFamily,
  Place::OtherFfmpeg,
  Place::TextFamily,
  Place::TextFfmpeg,
  Place::Structure,
  Place::List,
];

/// `description`, stating `name` in `place` as well.
fn stating(
  description: ChannelLayoutDescription,
  name: &Name,
  place: Place,
) -> ChannelLayoutDescription {
  match place {
    Place::Kind => description.with_known_kind(name.kind.clone()),
    Place::OtherFamily => description.with_known_kind(ChannelLayout::Other(
      Utf8Bytes::copy_from_str(name.kind.as_str()),
    )),
    Place::OtherFfmpeg => {
      description.with_known_kind(ChannelLayout::Other(Utf8Bytes::from(name.ffmpeg)))
    }
    Place::TextFamily => description.with_text(Utf8Bytes::copy_from_str(name.kind.as_str())),
    Place::TextFfmpeg => description.with_text(name.ffmpeg),
    Place::Structure => description
      .with_order(name.structure.order())
      .with_native_mask(name.structure.native_mask()),
    Place::List => description
      .with_order(ChannelOrder::Custom)
      .with_custom_channels(name.list.clone()),
  }
}

/// The layout a description of `count` channels states with `name` in
/// `place`: the name's own, in every place but one. An ambisonic order
/// holds no count of its own, so as a structure it is the ambisonic layout
/// of the description's count — the name's at the name's count, and
/// another layout, whole, at any other.
fn stated_by(name: &Name, place: Place, count: i32) -> Av {
  match place {
    Place::Structure if name.layout.order() == AMBISONIC => Av::ambisonic(count, 0),
    _ => name.layout.copy(),
  }
}

/// A description of `channels` channels that states nothing else.
fn bare(channels: i32) -> ChannelLayoutDescription {
  ChannelLayoutDescription::new(channels as u32)
}

/// The answer the rule gives a ticket of `ticket`'s layout beside a
/// description of the same count that states each layout of `stated`, and
/// text that is none where `other_text`: asked of libavutil, layout by
/// layout.
fn rule(ticket: &Av, stated: &[&Av], other_text: bool) -> LayoutAgreement {
  let ordered = (ticket.order() != UNSPEC).then_some(ticket);
  let mut all = ordered.into_iter().chain(stated.iter().copied());
  let Some(first) = all.next() else {
    return if other_text { BeyondCount } else { CountAlone };
  };
  let one = first.channels() == ticket.channels() && all.all(|layout| first.is(layout));
  if one { BeyondCount } else { Contradiction }
}

// ---------------------------------------------------------------------------
//  The judges, and the matrix that holds one.
// ---------------------------------------------------------------------------

type Judge = dyn Fn(&ChannelLayoutTicket, &ChannelLayoutDescription) -> LayoutAgreement;

/// **Round 18's judge, one way round**: a description's structure refused
/// for differing from the ticket's order, though the ticket has none.
fn structure_first(
  ticket: &ChannelLayoutTicket,
  description: &ChannelLayoutDescription,
) -> LayoutAgreement {
  if !description.order().is_unspecified()
    && description.order() != channel_order_from_raw(ticket.order())
  {
    return Contradiction;
  }
  layout_agreement(ticket, description)
}

/// **Round 18's judge, the other way round**: beside a ticket of no order,
/// each statement held to the count and none to another.
fn counts_alone(
  ticket: &ChannelLayoutTicket,
  description: &ChannelLayoutDescription,
) -> LayoutAgreement {
  if ticket.order() != UNSPEC {
    return layout_agreement(ticket, description);
  }
  let count = ChannelLayoutDescription::new(description.channels());
  let apart = [
    count
      .clone()
      .with_order(description.order())
      .with_native_mask(description.native_mask())
      .with_custom_channels(description.custom_channels().to_vec()),
    count
      .clone()
      .with_known_kind(description.known_kind().clone()),
    count.with_text(Utf8Bytes::copy_from_str(description.text())),
  ]
  .map(|one| layout_agreement(ticket, &one));
  if apart.contains(&Contradiction) {
    Contradiction
  } else if apart.contains(&BeyondCount) {
    BeyondCount
  } else {
    CountAlone
  }
}

/// A judge held to rows: how many it was asked, which it answered
/// wrongly, and which it allocated to answer.
struct Held<'j> {
  judge: &'j Judge,
  rows: usize,
  wrong: Vec<String>,
  allocated: Vec<String>,
}

impl<'j> Held<'j> {
  fn new(judge: &'j Judge) -> Self {
    Self {
      judge,
      rows: 0,
      wrong: Vec::new(),
      allocated: Vec::new(),
    }
  }

  /// Asks the judge one row, its inputs built before the counted call.
  fn row(
    &mut self,
    what: impl FnOnce() -> String,
    ticket: &CodecTicket,
    description: &ChannelLayoutDescription,
    want: LayoutAgreement,
  ) {
    let layout = ticket.ch_layout();
    let before = allocations();
    let got = (self.judge)(layout, description);
    let made = allocations() - before;
    self.rows += 1;
    if got != want || made != 0 {
      let what = what();
      if got != want {
        self.wrong.push(format!("{what}: {got:?}, want {want:?}"));
      }
      if made != 0 {
        self.allocated.push(format!("{what}: {made} allocations"));
      }
    }
  }

  /// Whether a row whose label starts with `what` was answered wrongly.
  fn wrong_at(&self, what: &str) -> bool {
    self.wrong.iter().any(|row| row.starts_with(what))
  }
}

/// The label of the row a judge that reads the structure first must get
/// wrong, and of the one a judge that compares counts alone must.
const NATIVE_STEREO_BESIDE_NO_ORDER: &str =
  "no order, two channels, beside the crate's description of native stereo";
const STEREO_AND_DOWNMIX: &str =
  "no order, two channels, beside `Stereo` with the text \"downmix\"";
/// The label of the row a judge that takes a native mask only where it
/// has a name must get wrong.
const UNNAMED_MASK_BESIDE_ITS_DESCRIPTION: &str =
  "FL+FR+TC, which has no name, beside the crate's description of it";
/// The label of the row a judge that stops reading once the ticket, the
/// description's structure and its closed name agree must get wrong.
const THREE_AGREE_AND_THE_TEXT_DOES_NOT: &str =
  "native stereo beside the crate's description of it, its text changed to \"downmix\"";
/// The label of the row a judge that compares two texts it cannot read
/// must get wrong.
const TWO_TEXTS_THAT_NAME_NOTHING: &str =
  "no order, two channels, beside `Other(\"film\")` with the text \"Lt/Rt\"";
/// The label of the row a judge that takes `AV_CHAN_UNKNOWN` for the id
/// of no channel must get wrong.
const UNKNOWN_CHANNEL_BESIDE_ITS_DESCRIPTION: &str =
  "FL and an unknown channel, a custom order, beside the crate's description of it";

/// The cases the design lists (§8.6), each by name.
fn the_listed_cases(held: &mut Held<'_>) {
  let stereo = Av::native(ffi::AV_CH_LAYOUT_STEREO);
  let back = Av::native(ffi::AV_CH_LAYOUT_5POINT1_BACK);
  let side = Av::native(ffi::AV_CH_LAYOUT_5POINT1);
  let two = Av::unordered(2);
  let six = Av::unordered(6);
  let labelled = side.as_custom(&[b"L", b"R", b"C", b"LFE", b"Ls", b"Rs"]);
  let relabelled = side.as_custom(&[b"L", b"R", b"C", b"LFE", b"Ls", b"Xs"]);
  let unnamed = Av::native(ffi::AV_CH_FRONT_LEFT | ffi::AV_CH_FRONT_RIGHT | ffi::AV_CH_TOP_CENTER);
  // Stereo's two speakers the other way round, as MOV's `chan` atom
  // carries `FR+FL`: a custom order, and another layout than stereo.
  let reversed = Av::custom(&[FRONT_RIGHT, FRONT_LEFT], &[]);
  // A custom order whose second channel is one FFmpeg calls unknown:
  // `AV_CHAN_UNKNOWN`, an id of its own and not `AV_CHAN_NONE`, the id of
  // no channel. `Av::custom` has held it to `av_channel_layout_check`
  // already; libavutil compares it as one layout with itself and as
  // another than stereo.
  let unknown = Av::custom(&[FRONT_LEFT, UNKNOWN], &[]);
  assert_ne!(UNKNOWN, ffi::AVChannel::AV_CHAN_NONE as i32);
  assert_eq!(unknown.ids(), [FRONT_LEFT, UNKNOWN]);
  assert!(unknown.is(&unknown) && !unknown.is(&stereo));
  let named = |kind: ChannelLayout, channels: i32| bare(channels).with_known_kind(kind);
  let other = |text: &str, channels: i32| {
    named(
      ChannelLayout::Other(Utf8Bytes::copy_from_str(text)),
      channels,
    )
  };
  // The crate's description of native stereo states it three times over:
  // by its structure, by its closed name and by its text. With the ticket
  // that is four declarations of one layout, and the row below changes
  // the last of them alone.
  let thrice = stereo.described();
  assert_eq!(thrice.order(), ChannelOrder::Native);
  assert_eq!(thrice.native_mask(), Some(ffi::AV_CH_LAYOUT_STEREO));
  assert_eq!(*thrice.known_kind(), ChannelLayout::Stereo);
  assert_eq!(thrice.text(), "stereo");

  let cases: Vec<(&str, &Av, ChannelLayoutDescription, LayoutAgreement)> = vec![
    (
      "native stereo beside the crate's description of it",
      &stereo,
      stereo.described(),
      BeyondCount,
    ),
    (
      "native stereo beside `Stereo` alone",
      &stereo,
      named(ChannelLayout::Stereo, 2),
      BeyondCount,
    ),
    ("a count alone on both sides", &six, bare(6), CountAlone),
    (
      "no order, six channels, beside `Ch5_1` alone",
      &six,
      named(ChannelLayout::Ch5_1, 6),
      BeyondCount,
    ),
    (
      "no order, two channels, beside `Stereo` alone",
      &two,
      named(ChannelLayout::Stereo, 2),
      BeyondCount,
    ),
    (
      "no order, two channels, beside the text \"stereo\" alone",
      &two,
      bare(2).with_text("stereo"),
      BeyondCount,
    ),
    (
      NATIVE_STEREO_BESIDE_NO_ORDER,
      &two,
      stereo.described(),
      BeyondCount,
    ),
    (
      STEREO_AND_DOWNMIX,
      &two,
      named(ChannelLayout::Stereo, 2).with_text("downmix"),
      Contradiction,
    ),
    (
      "`AV_CH_LAYOUT_5POINT1_BACK` beside `Ch5_1`",
      &back,
      named(ChannelLayout::Ch5_1, 6),
      Contradiction,
    ),
    (
      "`AV_CH_LAYOUT_5POINT1_BACK` beside the crate's description of 5.1(side)",
      &back,
      side.described(),
      Contradiction,
    ),
    (
      "a custom map of six labels beside the crate's description of it",
      &labelled,
      labelled.described(),
      BeyondCount,
    ),
    (
      "a custom map of six labels beside the same with one label different",
      &labelled,
      relabelled.described(),
      Contradiction,
    ),
    (
      "no order, six channels, beside the text \"6 channels\" alone",
      &six,
      bare(6).with_text("6 channels"),
      CountAlone,
    ),
    (
      "5.1 beside the text \"5.1(side)\"",
      &back,
      bare(6).with_text("5.1(side)"),
      Contradiction,
    ),
    (
      "5.1 beside the text \"5.1\"",
      &back,
      bare(6).with_text("5.1"),
      BeyondCount,
    ),
    (
      "5.1 beside the text \"2 channels\"",
      &back,
      bare(6).with_text("2 channels"),
      Contradiction,
    ),
    (
      "5.1 beside the text \"6 channels\"",
      &back,
      bare(6).with_text("6 channels"),
      BeyondCount,
    ),
    (
      "5.1 beside text that names nothing",
      &back,
      bare(6).with_text("film"),
      BeyondCount,
    ),
    (
      "FL+FR+TC, which has no name, beside `Ch3_0`",
      &unnamed,
      named(ChannelLayout::Ch3_0, 3),
      Contradiction,
    ),
    (
      UNNAMED_MASK_BESIDE_ITS_DESCRIPTION,
      &unnamed,
      unnamed.described(),
      BeyondCount,
    ),
    (
      "FR+FL, a custom order, beside the crate's description of it",
      &reversed,
      reversed.described(),
      BeyondCount,
    ),
    (
      "FR+FL beside the crate's description of native stereo",
      &reversed,
      stereo.described(),
      Contradiction,
    ),
    (
      "native stereo beside the crate's description of FR+FL",
      &stereo,
      reversed.described(),
      Contradiction,
    ),
    (
      "no order, two channels, beside the crate's description of FR+FL",
      &two,
      reversed.described(),
      BeyondCount,
    ),
    (
      "no order, six channels, beside `Other(\"6 channels\")` alone",
      &six,
      other("6 channels", 6),
      CountAlone,
    ),
    (
      "no order, six channels, beside `Other(\"2 channels\")` alone",
      &six,
      other("2 channels", 6),
      Contradiction,
    ),
    (
      "5.1 beside `Other(\"6 channels\")`",
      &back,
      other("6 channels", 6),
      BeyondCount,
    ),
    (
      "5.1 beside `Other(\"2 channels\")`",
      &back,
      other("2 channels", 6),
      Contradiction,
    ),
    (
      "no order, six channels, beside `Other` text that names nothing",
      &six,
      other("film", 6),
      BeyondCount,
    ),
    // Four declarations, three of them one layout: the ticket's order, the
    // description's structure and its closed name are stereo, and its
    // text is another layout of two channels.
    (
      THREE_AGREE_AND_THE_TEXT_DOES_NOT,
      &stereo,
      thrice.with_text("downmix"),
      Contradiction,
    ),
    // Two texts that state nothing comparable, and are not the same text:
    // neither is a name or a count, so neither contradicts the other.
    (
      TWO_TEXTS_THAT_NAME_NOTHING,
      &two,
      other("film", 2).with_text("Lt/Rt"),
      BeyondCount,
    ),
    (
      UNKNOWN_CHANNEL_BESIDE_ITS_DESCRIPTION,
      &unknown,
      unknown.described(),
      BeyondCount,
    ),
    (
      "FL and an unknown channel beside the crate's description of native stereo",
      &unknown,
      stereo.described(),
      Contradiction,
    ),
    (
      "native stereo beside the crate's description of FL and an unknown channel",
      &stereo,
      unknown.described(),
      Contradiction,
    ),
  ];
  for (what, layout, description, want) in &cases {
    held.row(|| what.to_string(), &layout.ticket(), description, *want);
  }
}

/// Each name alone in each place, at 1 to 24 channels beside a ticket of
/// no order: the count a name states is the ticket's or the answer is
/// contradiction. Then the renderings of a count, and text that is
/// neither.
fn each_name_alone_at_every_count(held: &mut Held<'_>, names: &[Name]) {
  for count in 1..=24 {
    let none = Av::unordered(count);
    let ticket = none.ticket();
    for name in names {
      for place in PLACES {
        held.row(
          || {
            format!(
              "no order, {count} channels, beside {} as {place:?}",
              name.ffmpeg
            )
          },
          &ticket,
          &stating(bare(count), name, place),
          rule(&none, &[&stated_by(name, place, count)], false),
        );
      }
    }
    for said in 0..=25 {
      held.row(
        || format!("no order, {count} channels, beside the text \"{said} channels\""),
        &ticket,
        &bare(count).with_text(format!("{said} channels")),
        if said == count {
          CountAlone
        } else {
          Contradiction
        },
      );
    }
    for text in [
      "Lt/Rt",
      "channels",
      " channels",
      "two channels",
      "stereo ",
      "Stereo",
    ] {
      held.row(
        || format!("no order, {count} channels, beside the text {text:?}"),
        &ticket,
        &bare(count).with_text(text),
        BeyondCount,
      );
    }
  }
}

/// Each name beside each other: a ticket of no order, of the name's own
/// order, and of a custom order of its channels, each beside a
/// description that states another name — in each place, as the crate's
/// whole description, and as two statements at once.
fn each_name_beside_each_other(held: &mut Held<'_>, names: &[Name]) {
  for mine in names {
    let count = mine.layout.channels();
    let tickets = [
      ("no order", Av::unordered(count)),
      ("its own order", mine.layout.copy()),
      ("a custom order", mine.layout.as_custom(&[])),
    ];
    for (form, layout) in &tickets {
      let ticket = layout.ticket();
      let beside = |what: &str| format!("{} in {form} beside {what}", mine.ffmpeg);
      for theirs in names {
        for place in PLACES {
          held.row(
            || beside(&format!("{} as {place:?}", theirs.ffmpeg)),
            &ticket,
            &stating(bare(count), theirs, place),
            rule(layout, &[&stated_by(theirs, place, count)], false),
          );
        }
        held.row(
          || beside(&format!("the crate's description of {}", theirs.ffmpeg)),
          &ticket,
          &theirs.layout.described(),
          rule(layout, &[&theirs.layout], false),
        );
        for (first, second) in [
          (Place::Kind, Place::TextFfmpeg),
          (Place::Structure, Place::Kind),
          (Place::List, Place::TextFamily),
          (Place::OtherFfmpeg, Place::TextFamily),
        ] {
          held.row(
            || {
              beside(&format!(
                "{} as {first:?} and {} as {second:?}",
                mine.ffmpeg, theirs.ffmpeg,
              ))
            },
            &ticket,
            &stating(stating(bare(count), mine, first), theirs, second),
            rule(
              layout,
              &[&mine.layout, &stated_by(theirs, second, count)],
              false,
            ),
          );
          held.row(
            || {
              beside(&format!(
                "{} as {first:?} and {} as {second:?}",
                theirs.ffmpeg, mine.ffmpeg,
              ))
            },
            &ticket,
            &stating(stating(bare(count), theirs, first), mine, second),
            rule(
              layout,
              &[&stated_by(theirs, first, count), &mine.layout],
              false,
            ),
          );
        }
      }
    }
  }
}

/// The parts that make no layout, each beside a ticket of no order and
/// beside native stereo, and beside each the same parts made whole.
fn parts_that_make_no_layout(held: &mut Held<'_>) {
  let (fl, fr) = (
    ffi::AVChannel::AV_CHAN_FRONT_LEFT as u32,
    ffi::AVChannel::AV_CHAN_FRONT_RIGHT as u32,
  );
  let none = ffi::AVChannel::AV_CHAN_NONE as i32 as u32;
  let list = |entries: &[(u32, u32)]| {
    entries
      .iter()
      .map(|(index, id)| ChannelSpec::new(*index, *id))
      .collect::<Vec<_>>()
  };
  let native = || bare(2).with_order(ChannelOrder::Native);
  let custom = || bare(2).with_order(ChannelOrder::Custom);
  let ambisonic = || bare(2).with_order(ChannelOrder::Ambisonic);

  let broken: Vec<(&str, ChannelLayoutDescription)> = vec![
    ("a native order and no mask", native()),
    ("a mask and no order", bare(2).with_native_mask(Some(3))),
    // A mask is a statement whatever it holds: the conversion states none
    // for a layout of no order, so an empty one is a part without its
    // order as any other is.
    (
      "an empty mask and no order",
      bare(2).with_native_mask(Some(0)),
    ),
    (
      "a native order and a mask of three",
      native().with_native_mask(Some(7)),
    ),
    (
      "a native order and a mask of one",
      native().with_native_mask(Some(1)),
    ),
    (
      "a native order, its mask and a list",
      native()
        .with_native_mask(Some(3))
        .with_custom_channels(list(&[(0, fl), (1, fr)])),
    ),
    ("a custom order and no list", custom()),
    (
      "a list and no order",
      bare(2).with_custom_channels(list(&[(0, fl), (1, fr)])),
    ),
    (
      "a custom order and a list of one",
      custom().with_custom_channels(list(&[(0, fl)])),
    ),
    (
      "a custom order and a list of three",
      custom().with_custom_channels(list(&[(0, fl), (1, fr), (2, 2)])),
    ),
    (
      "a custom order, its list and a mask",
      custom()
        .with_native_mask(Some(3))
        .with_custom_channels(list(&[(0, fl), (1, fr)])),
    ),
    (
      "a custom list with a channel that is none",
      custom().with_custom_channels(list(&[(0, fl), (1, none)])),
    ),
    (
      "a custom list out of index order",
      custom().with_custom_channels(list(&[(1, fl), (0, fr)])),
    ),
    (
      "a custom list with an index twice",
      custom().with_custom_channels(list(&[(0, fl), (0, fr)])),
    ),
    (
      "an ambisonic order whose mask leaves no channel",
      ambisonic().with_native_mask(Some(3)),
    ),
    (
      "an ambisonic order and a list",
      ambisonic().with_custom_channels(list(&[(0, fl), (1, fr)])),
    ),
  ];
  let whole: Vec<(&str, ChannelLayoutDescription, bool)> = vec![
    (
      "a native order and its mask",
      native().with_native_mask(Some(3)),
      true,
    ),
    (
      "a custom order and its list",
      custom().with_custom_channels(list(&[(0, fl), (1, fr)])),
      true,
    ),
    // Two channels of first-order ambisonics are no stereo: whole, and
    // another layout than the stereo ticket's.
    ("an ambisonic order and no mask", ambisonic(), false),
    (
      "an ambisonic order and an empty mask",
      ambisonic().with_native_mask(Some(0)),
      false,
    ),
  ];

  let unordered = Av::unordered(2);
  let stereo = Av::native(ffi::AV_CH_LAYOUT_STEREO);
  for (form, layout) in [("no order", &unordered), ("native stereo", &stereo)] {
    let ticket = layout.ticket();
    for (what, description) in &broken {
      held.row(
        || format!("{form} beside {what}"),
        &ticket,
        description,
        Contradiction,
      );
    }
    for (what, description, is_stereo) in &whole {
      let want = if layout.order() == UNSPEC || *is_stereo {
        BeyondCount
      } else {
        Contradiction
      };
      held.row(
        || format!("{form} beside {what}"),
        &ticket,
        description,
        want,
      );
    }
  }

  // A count of none: no order states it and no other can.
  let nothing = Av::unordered(0).ticket();
  held.row(
    || "no channels beside no channels".into(),
    &nothing,
    &bare(0),
    CountAlone,
  );
  for (what, description) in [
    (
      "a native order and an empty mask",
      bare(0)
        .with_order(ChannelOrder::Native)
        .with_native_mask(Some(0)),
    ),
    ("a custom order", bare(0).with_order(ChannelOrder::Custom)),
    (
      "an ambisonic order",
      bare(0).with_order(ChannelOrder::Ambisonic),
    ),
  ] {
    held.row(
      || format!("no channels beside {what} of no channels"),
      &nothing,
      &description,
      Contradiction,
    );
  }
}

/// RT12's rows, asked of `judge`.
fn matrix(judge: &Judge) -> Held<'_> {
  let names = names();
  let mut held = Held::new(judge);
  the_listed_cases(&mut held);
  each_name_alone_at_every_count(&mut held, &names);
  each_name_beside_each_other(&mut held, &names);
  parts_that_make_no_layout(&mut held);
  held
}

// ---------------------------------------------------------------------------
//  The laws.
// ---------------------------------------------------------------------------

/// LAW (RT12): **the answer is contradiction exactly where the layouts
/// stated are not all one layout of the ticket's count, or the parts make
/// none; otherwise more than a count where anything past it is stated,
/// and the count alone where nothing is** — and no row allocates. Tickets
/// of no order, of a native, an ambisonic and a custom one; the 43 names
/// alone in each place at 1 to 24 channels, and each beside each other;
/// the renderings of a count; text that names nothing; the parts that make
/// no layout.
///
/// PLANT (each planted in the rule and seen red here): a name read only
/// beside a ticket with an order; the closed name, the open arm's text or
/// the description's text left unread; a name read in one spelling alone;
/// a rendered count of another number taken, or a rendered count taken
/// for other text; two layouts of different orders held one by their
/// count; a stated layout not held to the count; each part of a
/// description that makes no layout taken for one or for nothing; the
/// description's text copied to be compared, at "rows allocated"; the
/// text left unread once the ticket, the description's structure and its
/// closed name agree, at [`THREE_AGREE_AND_THE_TEXT_DOES_NOT`]; two texts
/// that name nothing refused for differing, at
/// [`TWO_TEXTS_THAT_NAME_NOTHING`]; a ticket's map refused for holding
/// `AV_CHAN_UNKNOWN`, at [`UNKNOWN_CHANNEL_BESIDE_ITS_DESCRIPTION`].
#[test]
fn everything_stated_is_one_layout_or_the_answer_is_contradiction() {
  let held = matrix(&layout_agreement);
  assert!(
    held.wrong.is_empty(),
    "{} of {} rows answered wrongly, the first: {:#?}",
    held.wrong.len(),
    held.rows,
    held.wrong.iter().take(8).collect::<Vec<_>>(),
  );
  assert!(
    held.allocated.is_empty(),
    "{} of {} rows allocated, the first: {:#?}",
    held.allocated.len(),
    held.rows,
    held.allocated.iter().take(8).collect::<Vec<_>>(),
  );
  // 34 listed cases; 24 counts of 43 names in 7 places, 26 renderings and
  // 6 texts; 43 names in 3 forms beside 43 in 7 places, once whole and 8
  // times two at once; 2 tickets beside 16 broken parts and 4 whole, and 4
  // of no channels.
  assert_eq!(
    held.rows,
    34 + 24 * (43 * 7 + 26 + 6) + 43 * 3 * 43 * (7 + 1 + 8) + 2 * (16 + 4) + 4,
    "a row that is not asked holds nothing",
  );
}

/// LAW (RT12, must fail): **a judge that refuses a description's
/// structure for differing from a ticket that has none does not pass the
/// matrix** — round 18's judgment, which refused the description this
/// crate's own conversion makes of native stereo beside a ticket of two
/// channels and no order.
#[test]
fn a_judge_that_reads_the_structure_first_fails_the_matrix() {
  let held = matrix(&structure_first);
  assert!(
    held.wrong_at(NATIVE_STEREO_BESIDE_NO_ORDER),
    "the matrix takes round 18's judge: {} rows wrong",
    held.wrong.len(),
  );
  assert!(
    held
      .wrong
      .iter()
      .all(|row| row.contains("want BeyondCount"))
  );
}

/// LAW (RT12, must fail): **a judge that compares two names by their
/// counts does not pass the matrix** — round 18's judgment the other way
/// round, which took `Stereo` beside the text "downmix" because both are
/// two channels.
#[test]
fn a_judge_that_compares_counts_alone_fails_the_matrix() {
  let held = matrix(&counts_alone);
  assert!(
    held.wrong_at(STEREO_AND_DOWNMIX),
    "the matrix takes round 18's judge: {} rows wrong",
    held.wrong.len(),
  );
  assert!(
    held
      .wrong
      .iter()
      .all(|row| row.contains("want Contradiction"))
  );
}

/// Native masks FFmpeg has no name for: `FL+FR+TC`, `FC+LFE`,
/// `FL+FR+SL+SR+TFL+TFR`, and `FL+BC`.
const UNNAMED_MASKS: [u64; 4] = [
  ffi::AV_CH_FRONT_LEFT | ffi::AV_CH_FRONT_RIGHT | ffi::AV_CH_TOP_CENTER,
  ffi::AV_CH_FRONT_CENTER | ffi::AV_CH_LOW_FREQUENCY,
  ffi::AV_CH_FRONT_LEFT
    | ffi::AV_CH_FRONT_RIGHT
    | ffi::AV_CH_SIDE_LEFT
    | ffi::AV_CH_SIDE_RIGHT
    | ffi::AV_CH_TOP_FRONT_LEFT
    | ffi::AV_CH_TOP_FRONT_RIGHT,
  ffi::AV_CH_FRONT_LEFT | ffi::AV_CH_BACK_CENTER,
];

/// FFmpeg's standard layouts, each in its native order, as a custom order
/// without names and as one with three; native masks that have no name,
/// and the same as custom orders; and the orders the roster does not
/// hold: ambisonic, whole and incomplete, with further channels, and as a
/// custom order.
fn ffmpegs_layouts() -> Vec<(String, Av)> {
  let mut layouts = Vec::new();
  let mut cursor = core::ptr::null_mut();
  loop {
    // SAFETY: `av_channel_layout_standard` walks libavutil's static
    // roster by a cursor that starts null.
    let standard = unsafe { ffi::av_channel_layout_standard(&mut cursor) };
    if standard.is_null() {
      break;
    }
    // SAFETY: an entry of the roster, live for the process and native.
    let native = Av::native(unsafe { (*standard).u.mask });
    let text = native.described().text().to_string();
    layouts.push((format!("{text}, custom"), native.as_custom(&[])));
    layouts.push((
      format!("{text}, custom and named"),
      native.as_custom(&[b"a", b"b", b"c"]),
    ));
    layouts.push((format!("{text}, native"), native));
  }
  assert_eq!(layouts.len(), 3 * 40, "FFmpeg 9's standard layouts");
  // Native orders whose masks FFmpeg has no name for, as a WAV's channel
  // mask or a MOV's `chan` atom states them: none is in the roster just
  // walked, and each renders as its count and its speakers.
  for mask in UNNAMED_MASKS {
    let native = Av::native(mask);
    let text = native.described().text().to_string();
    assert!(
      text.contains(" channels ("),
      "{mask:#x} has no name: {text:?}"
    );
    assert!(
      native.described().known_kind().is_other(),
      "{mask:#x} has no closed name",
    );
    layouts.push((format!("{text}, custom"), native.as_custom(&[])));
    layouts.push((format!("{text}, native"), native));
  }
  let stereo = ffi::AV_CH_LAYOUT_STEREO;
  for (what, layout) in [
    ("ambisonic 1", Av::ambisonic(4, 0)),
    ("ambisonic 2", Av::ambisonic(9, 0)),
    ("ambisonic 3", Av::ambisonic(16, 0)),
    ("ambisonic 1 and stereo", Av::ambisonic(6, stereo)),
    // As many further channels as the one above, and other ones: two
    // ambisonic layouts that differ in nothing but which speakers their
    // masks name.
    (
      "ambisonic 1 with FC and LFE",
      Av::ambisonic(6, ffi::AV_CH_FRONT_CENTER | ffi::AV_CH_LOW_FREQUENCY),
    ),
    ("ambisonic, five channels", Av::ambisonic(5, 0)),
    ("ambisonic, six channels", Av::ambisonic(6, 0)),
  ] {
    layouts.push((format!("{what}, custom"), layout.as_custom(&[])));
    layouts.push((what.to_string(), layout));
  }
  layouts
}

/// LAW (the second oracle): **a ticket judged against the description
/// this crate makes of the same layout is one layout with it**, over
/// FFmpeg's standard layouts in native and custom form, native masks it
/// has no name for, and ambisonic ones; and against the description of
/// every other, exactly where
/// `av_channel_layout_compare` holds the two for one — and, for two
/// custom maps, their names are the same. No row allocates, while the
/// conversion beside it does.
///
/// PLANT (each planted and seen red here): the labels of two custom maps
/// unread; two ambisonic layouts held one whatever their masks, or where
/// their masks name as many speakers — the one test that sees either;
/// two layouts of different orders held one by their count; a mask's
/// channels walked highest bit first.
#[test]
fn the_crates_own_description_is_one_layout_with_its_ticket() {
  let layouts = ffmpegs_layouts();
  let made: Vec<(CodecTicket, ChannelLayoutDescription)> = layouts
    .iter()
    .map(|(_, layout)| (layout.ticket(), layout.described()))
    .collect();
  let mut held = Held::new(&layout_agreement);
  for ((mine, layout), (ticket, _)) in layouts.iter().zip(&made) {
    for ((theirs, other), (_, description)) in layouts.iter().zip(&made) {
      let (mine_named, theirs_named) = (layout.names(), other.names());
      let labels = mine_named.is_empty() || theirs_named.is_empty() || mine_named == theirs_named;
      let want = if layout.is(other) && labels {
        BeyondCount
      } else {
        Contradiction
      };
      held.row(
        || format!("{mine} beside the description of {theirs}"),
        ticket,
        description,
        want,
      );
    }
  }
  assert!(
    held.wrong.is_empty(),
    "{:#?}",
    &held.wrong[..held.wrong.len().min(8)]
  );
  assert!(
    held.allocated.is_empty(),
    "{:#?}",
    &held.allocated[..held.allocated.len().min(8)]
  );
  assert_eq!(held.rows, layouts.len() * layouts.len());
  // The 40 standard layouts in three forms (native, custom, custom with
  // names), the four masks without a name in two (native, custom) and
  // the seven ambisonic ones in two (their own order, custom): 142
  // layouts, 20,164 pairs.
  assert_eq!(layouts.len(), 3 * 40 + 2 * 4 + 2 * 7);
  // Each beside its own, and something other than that.
  let own = layouts.len();
  let one: usize = layouts
    .iter()
    .map(|(_, mine)| layouts.iter().filter(|(_, theirs)| mine.is(theirs)).count())
    .sum();
  assert!(one > own, "the forms of one layout are one layout");
  assert!(one < held.rows / 8, "most pairs are two layouts");

  // A layout of no order states a count, and the conversion says no more:
  // at seven counts, none and one, two ordinary ones, the widest the
  // matrix goes to, and the two either side of a mask's width.
  for count in [0, 1, 2, 6, 24, 64, 65] {
    let none = Av::unordered(count);
    held.row(
      || format!("no order, {count} channels, beside the crate's description of it"),
      &none.ticket(),
      &none.described(),
      CountAlone,
    );
  }
  assert!(held.wrong.is_empty(), "{:#?}", held.wrong);
  assert!(held.allocated.is_empty(), "{:#?}", held.allocated);

  // The counter counts: the conversion this judgment does without
  // allocates for native stereo, on this thread, in the same interval.
  let stereo = Av::native(ffi::AV_CH_LAYOUT_STEREO);
  let before = allocations();
  drop(stereo.described());
  assert!(
    allocations() > before,
    "the conversion renders, and the counter sees it",
  );
}

/// LAW: **two custom maps are one layout where their labels are too, each
/// label read as this crate decodes a name** — the bytes before the first
/// NUL, lossily — **and a label is held to nothing where the other side
/// has no map.**
///
/// PLANT (each planted and seen red here): the labels unread; an invalid
/// sequence taken without its replacement character; a truncated tail
/// that ends the comparison as equal; a label that may run past the name;
/// two labels taken for one without regard to case; a label read to the
/// last byte that is not NUL.
#[test]
fn two_custom_maps_agree_in_their_labels_as_the_crate_decodes_them() {
  let side = Av::native(ffi::AV_CH_LAYOUT_5POINT1);
  let plain = side.as_custom(&[]);
  let labelled = side.as_custom(&[b"L", b"R", b"C", b"LFE", b"Ls", b"Rs"]);
  let odd = side.as_custom(&[
    b"L\xff",
    b"\xe2\x82",
    b"FrontLeftSurrnd",
    b"",
    b"\xf0\x9f\x92\xa9",
  ]);
  // Stereo's speakers the other way round, each under its own name, and
  // under the other's: a label belongs to its place in the map, not to
  // its speaker.
  let reversed = Av::custom(&[FRONT_RIGHT, FRONT_LEFT], &[b"R", b"L"]);
  let mislabelled = Av::custom(&[FRONT_RIGHT, FRONT_LEFT], &[b"L", b"R"]);
  // A name whose sixteen bytes hold more after its first NUL: the label
  // is what stands before it.
  let cut = Av::custom(&[FRONT_LEFT, FRONT_RIGHT], &[b"L\0x", b"R"]);
  let relabel = |layout: &Av, index: usize, label: &str| {
    let mut list = layout.described().custom_channels().to_vec();
    list[index] = list[index]
      .clone()
      .with_label(Utf8Bytes::copy_from_str(label));
    layout.described().with_custom_channels(list)
  };

  let mut held = Held::new(&layout_agreement);
  let cases: Vec<(&str, &Av, ChannelLayoutDescription, LayoutAgreement)> = vec![
    (
      "labels beside themselves",
      &labelled,
      labelled.described(),
      BeyondCount,
    ),
    (
      "labels beside none",
      &labelled,
      plain.described(),
      Contradiction,
    ),
    (
      "no labels beside labels",
      &plain,
      labelled.described(),
      Contradiction,
    ),
    (
      "no labels beside none",
      &plain,
      plain.described(),
      BeyondCount,
    ),
    (
      "labels beside a native order",
      &labelled,
      side.described(),
      BeyondCount,
    ),
    (
      "a native order beside labels",
      &side,
      labelled.described(),
      BeyondCount,
    ),
    (
      "a name that is not UTF-8 beside its decoding",
      &odd,
      odd.described(),
      BeyondCount,
    ),
    (
      "a name that is not UTF-8 beside the byte it replaced",
      &odd,
      relabel(&odd, 0, "L?"),
      Contradiction,
    ),
    (
      "a name that is not UTF-8 beside its valid part alone",
      &odd,
      relabel(&odd, 0, "L"),
      Contradiction,
    ),
    (
      "a truncated sequence beside two replacements",
      &odd,
      relabel(&odd, 1, "\u{FFFD}\u{FFFD}"),
      Contradiction,
    ),
    (
      "fifteen bytes of name beside fourteen",
      &odd,
      relabel(&odd, 2, "FrontLeftSurrn"),
      Contradiction,
    ),
    (
      "no name beside a label",
      &odd,
      relabel(&odd, 3, "LFE"),
      Contradiction,
    ),
    (
      "the last label's case",
      &labelled,
      relabel(&labelled, 5, "rs"),
      Contradiction,
    ),
    (
      "a rearranged map and its labels beside themselves",
      &reversed,
      reversed.described(),
      BeyondCount,
    ),
    (
      "a rearranged map beside the same map, its two labels exchanged",
      &reversed,
      mislabelled.described(),
      Contradiction,
    ),
    (
      "a name with bytes after its first NUL beside the label before it",
      &cut,
      cut.described(),
      BeyondCount,
    ),
    (
      "a name with bytes after its first NUL beside a label of them all",
      &cut,
      relabel(&cut, 0, "Lx"),
      Contradiction,
    ),
  ];
  assert_eq!(cut.described().custom_channels()[0].label(), "L");
  assert_eq!(
    cut.ticket().ch_layout().map()[0].name_bytes()[..4],
    *b"L\0x\0",
    "the ticket holds the bytes after the NUL",
  );
  assert_eq!(odd.described().custom_channels()[0].label(), "L\u{FFFD}");
  assert_eq!(odd.described().custom_channels()[1].label(), "\u{FFFD}");
  for (what, layout, description, want) in &cases {
    held.row(|| what.to_string(), &layout.ticket(), description, *want);
  }
  assert!(held.wrong.is_empty(), "{:#?}", held.wrong);
  assert!(held.allocated.is_empty(), "{:#?}", held.allocated);
}

/// Arrangements of `ids`: every one of them for at most four channels;
/// for more, the order given, its reverse, each rotation, each swap of
/// two neighbours and eight shuffles drawn from a fixed sequence. The
/// order given comes first.
fn arrangements(ids: &[i32]) -> Vec<Vec<i32>> {
  fn every(ids: &mut Vec<i32>, from: usize, out: &mut Vec<Vec<i32>>) {
    if from + 1 >= ids.len() {
      out.push(ids.clone());
      return;
    }
    for index in from..ids.len() {
      ids.swap(from, index);
      every(ids, from + 1, out);
      ids.swap(from, index);
    }
  }
  let mut out = vec![ids.to_vec()];
  if ids.len() <= 4 {
    every(&mut ids.to_vec(), 0, &mut out);
  } else {
    out.push(ids.iter().rev().copied().collect());
    for by in 1..ids.len() {
      let mut rotated = ids.to_vec();
      rotated.rotate_left(by);
      out.push(rotated);
      let mut swapped = ids.to_vec();
      swapped.swap(by - 1, by);
      out.push(swapped);
    }
    // A linear congruential sequence (Knuth's MMIX multiplier) and a
    // Fisher–Yates shuffle from it: the same eight orders on every run.
    let mut state = 0x9E37_79B9_7F4A_7C15_u64;
    for _ in 0..8 {
      let mut shuffled = ids.to_vec();
      for last in (1..shuffled.len()).rev() {
        state = state
          .wrapping_mul(6_364_136_223_846_793_005)
          .wrapping_add(1_442_695_040_888_963_407);
        shuffled.swap(last, (state >> 33) as usize % (last + 1));
      }
      out.push(shuffled);
    }
  }
  // The order given, once; every other, once.
  let mut seen: Vec<Vec<i32>> = Vec::new();
  out.retain(|order| {
    let new = !seen.contains(order);
    if new {
      seen.push(order.clone());
    }
    new
  });
  out
}

/// LAW: **a custom map is its channels in its own order**: over the
/// arrangements of several layouts' channels — named masks, a mask with
/// no name, an ambisonic order with two further channels — each as a
/// custom map, and the layout in its own order beside them, a ticket of
/// one beside the description this crate makes of another is one layout
/// exactly where `av_channel_layout_compare` holds the two for one. That
/// is where the two have the same channel at every index, and nowhere
/// else: the same speakers in another order are another layout, whichever
/// side holds the map and whatever order its ids come in.
///
/// **And a map may hold one speaker more than once**, as dual mono does
/// (`FC+FC`): three lists with a repeated speaker are arranged the same
/// way, beside the named layout of as many channels. No mask can state
/// one, so each is one layout with itself alone.
///
/// The matrix and the label law have a few rows with a rearranged map
/// (the reversed stereo map; a rearranged map with labels). This law is
/// where the order is varied, and where a speaker stands twice.
///
/// PLANT: a ticket's map required to ascend turns this red at a map
/// beside its own description; a custom list compared with a native mask
/// as a set of speakers, at a rearranged map beside the mask; a map
/// refused where two neighbours have one id, at "FC twice".
#[test]
fn a_custom_map_is_its_channels_in_its_own_order() {
  const FC: i32 = ffi::AVChannel::AV_CHAN_FRONT_CENTER as i32;
  let layouts = [
    ("stereo", Av::native(ffi::AV_CH_LAYOUT_STEREO)),
    ("3.0", Av::native(ffi::AV_CH_LAYOUT_SURROUND)),
    ("quad", Av::native(ffi::AV_CH_LAYOUT_QUAD)),
    ("5.1(side)", Av::native(ffi::AV_CH_LAYOUT_5POINT1)),
    ("7.1", Av::native(ffi::AV_CH_LAYOUT_7POINT1)),
    ("FL+FR+TC", Av::native(UNNAMED_MASKS[0])),
    (
      "ambisonic 1 and stereo",
      Av::ambisonic(6, ffi::AV_CH_LAYOUT_STEREO),
    ),
  ];
  // Lists in which a speaker stands twice, each beside the named layout
  // of as many channels, and how many ways each can be arranged.
  let repeated = [
    (
      "FC twice",
      vec![FC, FC],
      Av::native(ffi::AV_CH_LAYOUT_STEREO),
      1,
    ),
    (
      "FL twice and FR",
      vec![FRONT_LEFT, FRONT_LEFT, FRONT_RIGHT],
      Av::native(ffi::AV_CH_LAYOUT_SURROUND),
      3,
    ),
    (
      "FL and FR, each twice",
      vec![FRONT_LEFT, FRONT_LEFT, FRONT_RIGHT, FRONT_RIGHT],
      Av::native(ffi::AV_CH_LAYOUT_QUAD),
      6,
    ),
  ];
  let mut held = Held::new(&layout_agreement);
  let mut rows = 0;
  // Every form beside every form, each row's expectation libavutil's;
  // answers how many pairs it holds for one layout.
  let mut each_beside_each = |forms: &[(String, Av)]| {
    let made: Vec<(CodecTicket, ChannelLayoutDescription)> = forms
      .iter()
      .map(|(_, form)| (form.ticket(), form.described()))
      .collect();
    let mut one = 0;
    for ((mine, form), (ticket, _)) in forms.iter().zip(&made) {
      for ((theirs, other), (_, description)) in forms.iter().zip(&made) {
        let same = form.is(other);
        // libavutil's comparison is the channels', index by index.
        assert_eq!(
          same,
          form.ids() == other.ids(),
          "{mine} and {theirs}: `av_channel_layout_compare`",
        );
        one += usize::from(same);
        held.row(
          || format!("{mine} beside the description of {theirs}"),
          ticket,
          description,
          if same { BeyondCount } else { Contradiction },
        );
      }
    }
    rows += forms.len() * forms.len();
    one
  };
  for (name, layout) in &layouts {
    let orders = arrangements(&layout.ids());
    let expected = match layout.channels() {
      2 => 2,
      3 => 6,
      4 => 24,
      // The order given, its reverse, a rotation and a swap for each of
      // the others, and eight shuffles, no two of them the same.
      count => 2 + 2 * (count as usize - 1) + 8,
    };
    assert_eq!(orders.len(), expected, "{name}: its arrangements");
    // The layout in its own order, then each arrangement as a custom map.
    let mut forms: Vec<(String, Av)> = vec![(format!("{name}, its own order"), layout.copy())];
    for order in &orders {
      forms.push((format!("{name} as {order:?}"), Av::custom(order, &[])));
    }
    // Each form beside itself, and the layout's own order beside the
    // custom map of the same order, either way round: no two
    // arrangements are one layout.
    assert_eq!(
      each_beside_each(&forms),
      forms.len() + 2,
      "{name}: the pairs that are one"
    );
  }
  for (name, ids, named, ways) in &repeated {
    let mut distinct = ids.clone();
    distinct.sort_unstable();
    distinct.dedup();
    assert!(distinct.len() < ids.len(), "{name}: a speaker stands twice");
    let orders = arrangements(ids);
    assert_eq!(orders.len(), *ways, "{name}: its arrangements");
    assert_eq!(named.channels() as usize, ids.len(), "{name}: as many");
    // The named layout of as many channels, then each arrangement.
    let mut forms: Vec<(String, Av)> = vec![(format!("{name}: the named layout"), named.copy())];
    for order in &orders {
      forms.push((format!("{name} as {order:?}"), Av::custom(order, &[])));
    }
    // Each form beside itself and no other: no mask holds a speaker
    // twice.
    assert_eq!(
      each_beside_each(&forms),
      forms.len(),
      "{name}: the pairs that are one"
    );
  }
  assert!(
    held.wrong.is_empty(),
    "{} of {} rows answered wrongly, the first: {:#?}",
    held.wrong.len(),
    held.rows,
    held.wrong.iter().take(8).collect::<Vec<_>>(),
  );
  assert!(
    held.allocated.is_empty(),
    "{:#?}",
    &held.allocated[..held.allocated.len().min(8)]
  );
  assert_eq!(held.rows, rows, "a row that is not asked holds nothing");
  // 3, 7, 25, 21, 25, 7 and 21 forms, each beside each; then 2, 4 and 7
  // of the lists with a repeated speaker.
  assert_eq!(rows, 9 + 49 + 625 + 441 + 625 + 49 + 441 + 4 + 16 + 49);
}
