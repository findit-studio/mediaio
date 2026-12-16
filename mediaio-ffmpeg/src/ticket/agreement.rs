//! One rule for a channel layout stated in more than one place.
//!
//! A writer is handed a track's channel layout up to four times over. The
//! [`ChannelLayoutTicket`] states it as FFmpeg held it: an order, with its
//! mask or its map. The portable [`ChannelLayoutDescription`] states it
//! three more ways, in six fields that hold no invariant among them: an
//! order with its mask or its channel list, a closed name
//! ([`known_kind`](ChannelLayoutDescription::known_kind)), and a
//! rendering ([`text`](ChannelLayoutDescription::text)). A file holds one
//! layout, so a writer has one question to ask of the four before it
//! writes any of them, and [`layout_agreement`] is where that question is
//! answered once, for every writer in the family.
//!
//! Nothing here calls into FFmpeg, allocates, or renders a layout to
//! compare it: the fields are read where they lie, the names are a static
//! table, and FFmpeg's rules are evaluated on the borrowed values. The
//! crate's conversion
//! ([`channel_layout_description_from_raw_ptr`](crate::channel_layout::channel_layout_description_from_raw_ptr))
//! is not on this road, because it renders the layout before it names it
//! and so allocates for native stereo.

use derive_more::IsVariant;
use ffmpeg_next::ffi::{AVChannel, AVChannelOrder};
use mediaframe::audio::{ChannelLayout, ChannelLayoutDescription, ChannelOrder, ChannelSpec};

use super::{ChannelLayoutTicket, CustomChannel};

/// What a codec ticket's channel layout and a portable description of it
/// state between them — [`layout_agreement`]'s answer.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, IsVariant)]
pub enum LayoutAgreement {
  /// They do not state one layout of the ticket's channel count: two of
  /// the places name different layouts or different counts, or the parts
  /// of one make no layout at all. A file could hold only one of what
  /// was stated.
  Contradiction,
  /// Everything stated is one layout of the ticket's channel count, and
  /// something is stated past the count: an order with its channels, a
  /// name, or text that names nothing this crate can compare. It is not
  /// a promise that the channels are known: text alone gets this answer.
  BeyondCount,
  /// Nothing is stated but the channel count, and both state the same
  /// one.
  CountAlone,
}

/// Whether everything `ticket` and `description` state about a track's
/// channels is one layout.
///
/// # What each place states
///
/// - **A structure**, on either side. A native order with its mask, an
///   ambisonic order with its optional mask of further channels, or a
///   custom order with its map or list states that layout. No order with
///   no mask and no list states nothing past the count.
/// - **A name.** Each of the 43 closed names of [`ChannelLayout`] states
///   the layout FFmpeg gives it: `Ch5_1`, `"5.1(side)"`, is the native
///   mask `0x60F`, and `Ambisonic1` the ambisonic order of four channels.
///   A name counts wherever it stands — as the closed `known_kind`, as
///   `Other(text)` or as `text` — and in either spelling, the family's
///   (`ChannelLayout::as_str`) or FFmpeg's. The two differ for the three
///   ambisonic names, which FFmpeg writes `"ambisonic 1"`, with a space.
///   Spellings are compared exactly, as `av_channel_layout_from_string`
///   compares them: `"Stereo"` is not a name.
/// - **A count alone.** Text of decimal digits and `" channels"` —
///   FFmpeg's rendering of a layout of no order — states the count its
///   digits spell and nothing more. Digits FFmpeg would not render are
///   read as it parses them: `"06 channels"` states six.
/// - **Other text** states something this crate cannot compare. It is
///   more than a count, and it contradicts nothing.
///
/// # The answer
///
/// [`LayoutAgreement::Contradiction`] where the two counts differ, where
/// a name or a rendering states another count than the ticket's, where
/// two of the layouts stated are not one, or where one place's parts make
/// no layout. Otherwise [`LayoutAgreement::BeyondCount`] where anything
/// past the count is stated, and [`LayoutAgreement::CountAlone`] where
/// nothing is. The answer does not depend on which place states a
/// layout: beside a ticket of no order and two channels, the name
/// `Stereo`, the text `"stereo"` and the description this crate makes of
/// native stereo are one statement and get one answer.
///
/// Two layouts are one by `av_channel_layout_compare`'s rule: the same
/// count, and then the same mask where both orders are native or both
/// ambisonic, else the same channel at every index, as
/// `av_channel_layout_channel_from_index` answers it of the mask, the
/// ambisonic count or the map. A ticket's custom map and a description's
/// custom list are held to one thing more, which FFmpeg's rule does not
/// read: each channel's label is the ticket's name as this crate decodes
/// it, the bytes before the first NUL read as `String::from_utf8_lossy`
/// reads them.
///
/// # Parts that make no layout
///
/// By `av_channel_layout_check`'s rule: a mask or a list without its
/// order, an order without its mask or list, a number of channels that
/// is not the layout's or not above zero, or a channel that is no channel
/// (`AV_CHAN_NONE`). Three more are refused that FFmpeg has no rule for,
/// as policy: a description's list whose entries are out of index order,
/// a ticket's order this FFmpeg does not name, and a closed name this
/// table does not hold, which only a later `mediaframe` can construct.
/// Neither FFmpeg nor this crate's conversion makes any of them, so no
/// demuxed track is answered [`LayoutAgreement::Contradiction`] for one.
///
/// # What it costs
///
/// No allocation and no call into FFmpeg. It reads the count and each of
/// the two texts against the table's 86 short spellings. A mask is
/// compared as the integer it is. A custom map or list is walked more
/// than once: once to see that it is whole, once for its channels at
/// each comparison with another layout — the other structure, and each
/// name stated — and once more for its labels where both sides are
/// custom. That is a few short walks over as many entries as the track
/// has channels, once per track: there is no loop here for a vector
/// instruction to shorten, and nothing worth keeping between them.
pub fn layout_agreement(
  ticket: &ChannelLayoutTicket,
  description: &ChannelLayoutDescription,
) -> LayoutAgreement {
  match stated_together(ticket, description) {
    Err(NotOne) => LayoutAgreement::Contradiction,
    Ok(true) => LayoutAgreement::BeyondCount,
    Ok(false) => LayoutAgreement::CountAlone,
  }
}

/// The places do not state one layout of the ticket's count.
struct NotOne;

/// [`layout_agreement`]'s walk over the four places, in the order the
/// module lists them: `Ok` says whether anything past the count was
/// stated.
fn stated_together(
  ticket: &ChannelLayoutTicket,
  description: &ChannelLayoutDescription,
) -> Result<bool, NotOne> {
  // The count first: it is the one thing every place states, and the
  // only one the two sides hold in different types.
  if i64::from(ticket.channels()) != i64::from(description.channels()) {
    return Err(NotOne);
  }
  let mut one = One {
    channels: description.channels(),
    layout: None,
    beyond: false,
  };

  // A ticket's mask is a plain integer, zero wherever its order has none.
  let mask = ticket.mask();
  one.structure(
    order_of(ticket.order()),
    (mask != 0).then_some(mask),
    Map::Ticket(ticket.map()),
  )?;
  one.structure(
    Some(description.order()),
    description.native_mask(),
    Map::Description(description.custom_channels()),
  )?;
  match description.known_kind() {
    // The open arm is a name where its text is one, and text otherwise.
    ChannelLayout::Other(text) => one.text(text.as_str())?,
    closed => one.layout(Named::of_kind(closed).ok_or(NotOne)?.layout)?,
  }
  one.text(description.text())?;
  Ok(one.beyond)
}

/// What the places read so far state: the count they must all have, the
/// first layout one of them stated, and whether anything past the count
/// has been.
struct One<'a> {
  channels: u32,
  layout: Option<Stated<'a>>,
  beyond: bool,
}

impl<'a> One<'a> {
  /// Holds a layout a place states to the count and to the first layout
  /// stated. `av_channel_layout_compare`'s rule is an equivalence over
  /// well-formed layouts, so being one with the first is being one with
  /// all.
  fn layout(&mut self, stated: Stated<'a>) -> Result<(), NotOne> {
    if stated.channels() != u64::from(self.channels) {
      return Err(NotOne);
    }
    match &self.layout {
      Some(first) if !first.is(&stated) => return Err(NotOne),
      Some(_) => {}
      None => self.layout = Some(stated),
    }
    self.beyond = true;
    Ok(())
  }

  /// Reads what an order, a mask and a map state together — a layout,
  /// or nothing past the count — and refuses parts that make neither:
  /// one rule for the ticket's three fields and the description's.
  fn structure(
    &mut self,
    order: Option<ChannelOrder>,
    mask: Option<u64>,
    map: Map<'a>,
  ) -> Result<(), NotOne> {
    let channels = self.channels;
    let stated = match (order, mask) {
      // No order: nothing past the count, and so no mask and no list.
      (Some(ChannelOrder::Unspecified), None) if map.is_empty() => return Ok(()),
      // `av_channel_layout_check`, by order: a layout has channels; a
      // native order has a mask and an ambisonic one may, which leaves at
      // least one channel for the ambisonic part; a custom order has a
      // map, every entry a channel. That a native mask and a custom map
      // name exactly the count's channels is `layout`'s to hold, as it
      // holds every layout stated.
      (Some(ChannelOrder::Native), Some(mask)) if map.is_empty() && channels > 0 => {
        Stated::Native(mask)
      }
      (Some(ChannelOrder::Ambisonic), mask)
        if map.is_empty() && mask.unwrap_or(0).count_ones() < channels =>
      {
        Stated::Ambisonic {
          channels,
          mask: mask.unwrap_or(0),
        }
      }
      (Some(ChannelOrder::Custom), None) if channels > 0 && map.is_whole() => Stated::Custom(map),
      // An order FFmpeg does not name, and every part without its
      // counterpart.
      _ => return Err(NotOne),
    };
    self.layout(stated)
  }

  /// Reads what a name's or a rendering's text states: a named layout,
  /// a count, something that cannot be compared, or — empty — nothing.
  fn text(&mut self, text: &str) -> Result<(), NotOne> {
    if text.is_empty() {
      return Ok(());
    }
    if let Some(named) = Named::of_text(text) {
      return self.layout(named.layout);
    }
    match rendered_count(text) {
      Some(count) if count == u64::from(self.channels) => Ok(()),
      Some(_) => Err(NotOne),
      None => {
        self.beyond = true;
        Ok(())
      }
    }
  }
}

/// The order a ticket's raw `AVChannelOrder` is, or `None` for one this
/// FFmpeg does not name. Not
/// [`channel_order_from_raw`](crate::channel_layout::channel_order_from_raw),
/// which folds such an order into no order at all: here it is a
/// statement nobody can read, not the absence of one.
const fn order_of(raw: i32) -> Option<ChannelOrder> {
  if raw == AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC as i32 {
    Some(ChannelOrder::Unspecified)
  } else if raw == AVChannelOrder::AV_CHANNEL_ORDER_NATIVE as i32 {
    Some(ChannelOrder::Native)
  } else if raw == AVChannelOrder::AV_CHANNEL_ORDER_CUSTOM as i32 {
    Some(ChannelOrder::Custom)
  } else if raw == AVChannelOrder::AV_CHANNEL_ORDER_AMBISONIC as i32 {
    Some(ChannelOrder::Ambisonic)
  } else {
    None
  }
}

/// The count `text` states where it is FFmpeg's rendering of a layout of
/// no order, `"N channels"` (`av_channel_layout_describe`): decimal
/// digits, then that suffix. Read from the digits without formatting a
/// count to compare them with; digits that spell more than a `u64` holds
/// read as `u64::MAX`, which is no layout's count.
fn rendered_count(text: &str) -> Option<u64> {
  let digits = text.strip_suffix(" channels")?.as_bytes();
  if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
    return None;
  }
  Some(digits.iter().fold(0u64, |count, digit| {
    count
      .saturating_mul(10)
      .saturating_add(u64::from(digit - b'0'))
  }))
}

/// The channels of a custom order, as each side holds them.
#[derive(Copy, Clone)]
enum Map<'a> {
  /// The ticket's map: FFmpeg's `AVChannelCustom` entries, mirrored.
  Ticket(&'a [CustomChannel]),
  /// The description's list.
  Description(&'a [ChannelSpec]),
}

impl Map<'_> {
  fn len(&self) -> usize {
    match self {
      Self::Ticket(map) => map.len(),
      Self::Description(list) => list.len(),
    }
  }

  fn is_empty(&self) -> bool {
    self.len() == 0
  }

  /// Whether every entry names a channel, and — for a description's
  /// list, whose entries state their own positions — stands at the index
  /// it states.
  fn is_whole(&self) -> bool {
    const NONE: i32 = AVChannel::AV_CHAN_NONE as i32;
    match self {
      Self::Ticket(map) => map.iter().all(|channel| channel.id() != NONE),
      Self::Description(list) => list
        .iter()
        .enumerate()
        .all(|(index, spec)| spec.index() as usize == index && spec.raw_id() as i32 != NONE),
    }
  }
}

/// One layout, as a place states it: an order other than none, with its
/// mask or its map. Well formed by construction — [`One::structure`] and
/// the name table are its only makers.
#[derive(Copy, Clone)]
enum Stated<'a> {
  /// A native order: the channels of the mask, lowest bit first.
  Native(u64),
  /// An ambisonic order: `channels` in all, of which the last are the
  /// mask's, lowest bit first, and the ones before them ambisonic.
  Ambisonic { channels: u32, mask: u64 },
  /// A custom order.
  Custom(Map<'a>),
}

impl Stated<'_> {
  fn channels(&self) -> u64 {
    match self {
      Self::Native(mask) => u64::from(mask.count_ones()),
      Self::Ambisonic { channels, .. } => u64::from(*channels),
      Self::Custom(map) => map.len() as u64,
    }
  }

  /// `av_channel_layout_compare` of two layouts with an order
  /// (`libavutil/channel_layout.c` 811–839 in FFmpeg 9.0.1), and the
  /// labels of two custom ones.
  fn is(&self, other: &Self) -> bool {
    if self.channels() != other.channels() {
      return false;
    }
    match (self, other) {
      (Self::Native(mine), Self::Native(theirs)) => mine == theirs,
      (Self::Ambisonic { mask: mine, .. }, Self::Ambisonic { mask: theirs, .. }) => mine == theirs,
      (Self::Custom(Map::Ticket(map)), Self::Custom(Map::Description(list)))
      | (Self::Custom(Map::Description(list)), Self::Custom(Map::Ticket(map))) => {
        self.ids().eq(other.ids())
          && map
            .iter()
            .zip(*list)
            .all(|(channel, spec)| label_is(channel.name_bytes(), spec.label()))
      }
      _ => self.ids().eq(other.ids()),
    }
  }

  /// The channel at every index, in order:
  /// `av_channel_layout_channel_from_index` (673–701), for each.
  fn ids(&self) -> Ids<'_> {
    match self {
      Self::Native(mask) => Ids::Mask {
        ambisonic: 0..0,
        mask: *mask,
      },
      Self::Ambisonic { channels, mask } => Ids::Mask {
        ambisonic: 0..i64::from(*channels - mask.count_ones()),
        mask: *mask,
      },
      Self::Custom(Map::Ticket(map)) => Ids::Ticket(map.iter()),
      Self::Custom(Map::Description(list)) => Ids::Description(list.iter()),
    }
  }
}

/// The channels of a [`Stated`] layout by index, each as FFmpeg's
/// `AVChannel` integer — widened, so that an ambisonic channel past
/// `i32`'s range is still a number of its own.
enum Ids<'a> {
  /// The ambisonic channels, then the mask's.
  Mask {
    ambisonic: core::ops::Range<i64>,
    mask: u64,
  },
  Ticket(core::slice::Iter<'a, CustomChannel>),
  Description(core::slice::Iter<'a, ChannelSpec>),
}

impl Iterator for Ids<'_> {
  type Item = i64;

  fn next(&mut self) -> Option<i64> {
    match self {
      Self::Mask { ambisonic, mask } => {
        if let Some(index) = ambisonic.next() {
          return Some(AVChannel::AV_CHAN_AMBISONIC_BASE as i64 + index);
        }
        if *mask == 0 {
          return None;
        }
        let channel = mask.trailing_zeros();
        *mask &= *mask - 1;
        Some(i64::from(channel))
      }
      Self::Ticket(map) => map.next().map(|channel| i64::from(channel.id())),
      // The description holds FFmpeg's `int` id as its `u32` bits.
      Self::Description(list) => list.next().map(|spec| i64::from(spec.raw_id() as i32)),
    }
  }
}

/// Whether `label` is what the description road decodes a custom
/// channel's sixteen name bytes to
/// (`custom_channel_label_raw` in [`crate::channel_layout`]): the bytes
/// before the first NUL, lossily, and no label for none.
fn label_is(name: &[u8; 16], label: &str) -> bool {
  let end = name
    .iter()
    .position(|byte| *byte == 0)
    .unwrap_or(name.len());
  crate::text::lossy_eq(&name[..end], label)
}

/// One row of the name table: a closed name, FFmpeg's spelling of it,
/// and the layout FFmpeg gives that spelling.
struct Named {
  kind: ChannelLayout,
  /// As `av_channel_layout_from_string` reads it and
  /// `av_channel_layout_describe` writes it. The family's spelling is
  /// `kind.as_str()`, and is not written a second time here.
  ffmpeg: &'static str,
  layout: Stated<'static>,
}

impl Named {
  /// A row of FFmpeg's `channel_layout_map[]`: a native mask under the
  /// spelling the family shares.
  const fn native(kind: ChannelLayout, spelling: &'static str, mask: u64) -> Self {
    Self {
      kind,
      ffmpeg: spelling,
      layout: Stated::Native(mask),
    }
  }

  /// An ambisonic order of `channels` channels and no others, which
  /// FFmpeg spells with a space the family's slug does not have.
  const fn ambisonic(kind: ChannelLayout, spelling: &'static str, channels: u32) -> Self {
    Self {
      kind,
      ffmpeg: spelling,
      layout: Stated::Ambisonic { channels, mask: 0 },
    }
  }

  /// The row of a closed name; `None` for the open arm, and for a name
  /// a later `mediaframe` adds.
  fn of_kind(kind: &ChannelLayout) -> Option<&'static Self> {
    NAMED.iter().find(|named| named.kind == *kind)
  }

  /// The row `text` spells, in the family's spelling or FFmpeg's,
  /// exactly.
  fn of_text(text: &str) -> Option<&'static Self> {
    NAMED
      .iter()
      .find(|named| text == named.ffmpeg || text == named.kind.as_str())
  }
}

/// The 43 closed names, in `ChannelLayout::ROSTER`'s order, each with the
/// layout FFmpeg 9 gives it.
///
/// The masks are written out, not taken from the bindings' `AV_CH_LAYOUT_*`
/// constants, so that the table does not depend on which release of the
/// bindings a build resolves. `ffmpeg-sys-next` re-declares those
/// constants from a header of its own (`channel_layout_fixed.h`), and in
/// 9.0.0 and 9.0.1 — both within this crate's requirement, `"9"` — that
/// header gives `5.1.4` FFmpeg 8's formula, the back channels, where
/// FFmpeg 9 names the side ones (see `ffmpeg_nines_own_5_1_4_is_named`
/// in [`crate::channel_layout`]). 9.1.0 and 9.1.1 choose the formula by
/// libavutil's version and are right; a build here resolves 9.1.1 today,
/// and no lockfile is committed to keep it there. What holds the masks
/// to the linked library either way is
/// `the_name_table_is_ffmpegs_and_the_familys`, which parses every
/// spelling with `av_channel_layout_from_string` and compares the layout
/// it answers, and walks the roster for a name without a row.
static NAMED: [Named; 43] = [
  Named::native(ChannelLayout::Mono, "mono", 0x4),
  Named::native(ChannelLayout::Stereo, "stereo", 0x3),
  Named::native(ChannelLayout::StereoDownmix, "downmix", 0x6000_0000),
  Named::native(ChannelLayout::Binaural, "binaural", 0x6000_0000_0000_0000),
  Named::native(ChannelLayout::Ch2_1, "2.1", 0xB),
  Named::native(ChannelLayout::Ch3_0, "3.0", 0x7),
  Named::native(ChannelLayout::Ch3_0Back, "3.0(back)", 0x103),
  Named::native(ChannelLayout::Ch3_1, "3.1", 0xF),
  Named::native(ChannelLayout::Ch3_1_2, "3.1.2", 0x500F),
  Named::native(ChannelLayout::Ch4_0, "4.0", 0x107),
  Named::native(ChannelLayout::Ch4_1, "4.1", 0x10F),
  Named::native(ChannelLayout::Quad, "quad", 0x33),
  Named::native(ChannelLayout::QuadSide, "quad(side)", 0x603),
  Named::native(ChannelLayout::Ch5_0, "5.0(side)", 0x607),
  Named::native(ChannelLayout::Ch5_0Back, "5.0", 0x37),
  Named::native(ChannelLayout::Ch5_1, "5.1(side)", 0x60F),
  Named::native(ChannelLayout::Ch5_1Back, "5.1", 0x3F),
  Named::native(ChannelLayout::Ch5_1_2, "5.1.2", 0x560F),
  Named::native(ChannelLayout::Ch5_1_2Back, "5.1.2(back)", 0x503F),
  Named::native(ChannelLayout::Ch5_1_4Back, "5.1.4", 0x2_D60F),
  Named::native(ChannelLayout::Ch6_0, "6.0", 0x707),
  Named::native(ChannelLayout::Ch6_0Front, "6.0(front)", 0x6C3),
  Named::native(ChannelLayout::Ch6_1, "6.1", 0x70F),
  Named::native(ChannelLayout::Ch6_1Back, "6.1(back)", 0x13F),
  Named::native(ChannelLayout::Ch6_1Front, "6.1(front)", 0x6CB),
  Named::native(ChannelLayout::Ch7_0, "7.0", 0x637),
  Named::native(ChannelLayout::Ch7_0Front, "7.0(front)", 0x6C7),
  Named::native(ChannelLayout::Ch7_1, "7.1", 0x63F),
  Named::native(ChannelLayout::Ch7_1Wide, "7.1(wide-side)", 0x6CF),
  Named::native(ChannelLayout::Ch7_1WideBack, "7.1(wide)", 0xFF),
  Named::native(ChannelLayout::Ch7_1_2, "7.1.2", 0x563F),
  Named::native(ChannelLayout::Ch7_1_4Back, "7.1.4", 0x2_D63F),
  Named::native(ChannelLayout::Ch7_2_3, "7.2.3", 0x8_0001_563F),
  Named::native(ChannelLayout::Ch9_1_4Back, "9.1.4", 0x2_D6FF),
  Named::native(ChannelLayout::Ch9_1_6, "9.1.6", 0x30_0002_D6FF),
  Named::native(ChannelLayout::Ch22_2, "22.2", 0x1F8_0003_FFFF),
  Named::native(ChannelLayout::Hexagonal, "hexagonal", 0x137),
  Named::native(ChannelLayout::Octagonal, "octagonal", 0x737),
  Named::native(ChannelLayout::Hexadecagonal, "hexadecagonal", 0x1_8003_F737),
  Named::native(ChannelLayout::Cube, "cube", 0x2_D033),
  Named::ambisonic(ChannelLayout::Ambisonic1, "ambisonic 1", 4),
  Named::ambisonic(ChannelLayout::Ambisonic2, "ambisonic 2", 9),
  Named::ambisonic(ChannelLayout::Ambisonic3, "ambisonic 3", 16),
];

#[cfg(test)]
mod tests;
