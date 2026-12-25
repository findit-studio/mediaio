use std::ffi::CString;

use ffmpeg_next::ffi;

use super::*;

/// What `av_channel_layout_from_string` reads `spelling` as — its order,
/// its count and its mask — where it reads it. Every name FFmpeg parses
/// here is of a native or an ambisonic order, whose union arm is the
/// mask.
fn parsed(spelling: &str) -> Option<(i32, i32, u64)> {
  let spelling = CString::new(spelling).expect("no NUL in a spelling");
  // SAFETY: an all-zero `AVChannelLayout` is a valid one of no order, the
  // string is NUL-terminated, and the mask is read only of the two orders
  // whose arm it is; the layout is uninitialized before it is dropped.
  unsafe {
    let mut layout: ffi::AVChannelLayout = core::mem::zeroed();
    if ffi::av_channel_layout_from_string(&mut layout, spelling.as_ptr()) != 0 {
      return None;
    }
    let order = layout.order as i32;
    let mask = match crate::channel_layout::LayoutArm::of(order) {
      crate::channel_layout::LayoutArm::Mask => layout.u.mask,
      _ => panic!("{spelling:?} parses to an order with no mask"),
    };
    let read = (order, layout.nb_channels, mask);
    ffi::av_channel_layout_uninit(&mut layout);
    Some(read)
  }
}

/// A table row's layout, as [`parsed`] would answer it.
fn of_row(named: &Named) -> (i32, i32, u64) {
  match named.layout {
    Stated::Native(mask) => (
      ffi::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE as i32,
      mask.count_ones() as i32,
      mask,
    ),
    Stated::Ambisonic { channels, mask } => (
      ffi::AVChannelOrder::AV_CHANNEL_ORDER_AMBISONIC as i32,
      channels as i32,
      mask,
    ),
    Stated::Custom(_) => panic!("no name is a custom order"),
  }
}

/// LAW: **the name table is FFmpeg's and the family's**: a row for every
/// closed name of `ChannelLayout::ROSTER`, in its order and no other row;
/// each row's layout the one `av_channel_layout_from_string` parses its
/// FFmpeg spelling to; and that spelling the family's own but for the
/// three ambisonic names, whose family spelling FFmpeg does not parse.
/// A name a later `mediaframe` adds fails this before it reaches
/// [`layout_agreement`]'s refusal of it; a layout a later FFmpeg gives a
/// name fails it too.
///
/// PLANT (each planted and seen red here): `Ch5_1` under `Ch5_1Back`'s
/// mask, at "5.1(side)"; `"ambisonic2"` for FFmpeg's spelling, at "FFmpeg
/// parses"; a name found under one of its two spellings alone, at "finds
/// its own row".
#[test]
fn the_name_table_is_ffmpegs_and_the_familys() {
  let roster = ChannelLayout::ROSTER;
  assert_eq!(NAMED.len(), roster.len(), "a row for every closed name");
  for (named, kind) in NAMED.iter().zip(roster) {
    assert_eq!(&named.kind, kind, "the roster's order");
    let parsed = parsed(named.ffmpeg).unwrap_or_else(|| panic!("FFmpeg parses {:?}", named.ffmpeg));
    assert_eq!(
      of_row(named),
      parsed,
      "{:?}: the order, the count and the mask FFmpeg gives it",
      named.ffmpeg,
    );
    assert!(
      core::ptr::eq(Named::of_kind(kind).expect("a row"), named),
      "{kind:?} finds its own row",
    );
    for spelling in [named.ffmpeg, kind.as_str()] {
      assert!(
        core::ptr::eq(Named::of_text(spelling).expect("a row"), named),
        "{spelling:?} finds its own row",
      );
    }
  }

  let respelled: Vec<(&str, &str)> = NAMED
    .iter()
    .filter(|named| named.ffmpeg != named.kind.as_str())
    .map(|named| (named.kind.as_str(), named.ffmpeg))
    .collect();
  assert_eq!(
    respelled,
    [
      ("ambisonic1", "ambisonic 1"),
      ("ambisonic2", "ambisonic 2"),
      ("ambisonic3", "ambisonic 3"),
    ],
    "the spellings that differ, the family's and FFmpeg's",
  );
  for (family, _) in respelled {
    assert_eq!(parsed(family), None, "FFmpeg parses its own spelling only");
  }

  // The open arm has no row, whatever it holds: its text is read as text.
  assert!(Named::of_kind(&ChannelLayout::default()).is_none());
  assert!(Named::of_kind(&ChannelLayout::Other("stereo".into())).is_none());
  // A spelling is compared exactly.
  for stranger in [
    "",
    "Stereo",
    "stereo ",
    " stereo",
    "ambisonic  1",
    "ambisonic 4",
    "5.1 ",
  ] {
    assert!(
      Named::of_text(stranger).is_none(),
      "{stranger:?} is no name"
    );
  }

  // Every layout FFmpeg's own roster names is in the table under that
  // name: none of FFmpeg 9's names is missing from the family's.
  let mut cursor = core::ptr::null_mut();
  let mut standard = 0;
  loop {
    // SAFETY: `av_channel_layout_standard` walks libavutil's static
    // roster by a cursor that starts null; each entry is native.
    let mask = unsafe {
      let layout = ffi::av_channel_layout_standard(&mut cursor);
      if layout.is_null() {
        break;
      }
      (*layout).u.mask
    };
    standard += 1;
    assert!(
      NAMED
        .iter()
        .any(|named| matches!(named.layout, Stated::Native(of_name) if of_name == mask)),
      "FFmpeg's standard layout {mask:#x} has a row",
    );
  }
  assert_eq!(standard, 40, "FFmpeg 9's standard layouts");
}

/// A ticket's layout of these parts, whether or not a mirror could make
/// it: the fields are this module's parent's.
fn ticket(order: i32, channels: i32, mask: u64, map: &[CustomChannel]) -> ChannelLayoutTicket {
  ChannelLayoutTicket {
    order,
    channels,
    mask,
    map: map.to_vec(),
  }
}

const UNSPEC: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_UNSPEC as i32;
const NATIVE: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_NATIVE as i32;
const CUSTOM: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_CUSTOM as i32;
const AMBISONIC: i32 = ffi::AVChannelOrder::AV_CHANNEL_ORDER_AMBISONIC as i32;

/// LAW: **a ticket whose parts make no layout is answered contradiction,
/// beside a description that states the count alone** — parts no mirror
/// makes, since [`CodecTicket::mirror`](crate::CodecTicket::mirror)
/// refuses each of them first, held here so that the judgment is whole
/// without that road: a mask or a map without its order, an order without
/// its mask or map, a count that is not the layout's or not above zero, a
/// channel that is none, and an order FFmpeg does not name. Beside each,
/// the same parts made whole.
///
/// PLANT (each planted and seen red here): an order FFmpeg does not name
/// read as no order, and `AV_CHAN_NONE` taken for a channel of a ticket's
/// map — the one test that sees either; a stated layout not held to the
/// count, at "a mask of three"; each other part taken for a layout or for
/// nothing.
#[test]
fn a_ticket_whose_parts_make_no_layout_is_a_contradiction() {
  let channel = |id: i32| CustomChannel::new(id, [0; 16]);
  let (fl, fr) = (channel(0), channel(1));
  let none = channel(ffi::AVChannel::AV_CHAN_NONE as i32);

  let broken: &[(&str, ChannelLayoutTicket)] = &[
    ("no order and a mask", ticket(UNSPEC, 2, 3, &[])),
    ("no order and a map", ticket(UNSPEC, 2, 0, &[fl, fr])),
    ("a native order and no mask", ticket(NATIVE, 2, 0, &[])),
    (
      "a native order and a mask of three",
      ticket(NATIVE, 2, 7, &[]),
    ),
    (
      "a native order and a mask of one",
      ticket(NATIVE, 2, 1, &[]),
    ),
    (
      "a native order, its mask and a map",
      ticket(NATIVE, 2, 3, &[fl, fr]),
    ),
    ("a custom order and no map", ticket(CUSTOM, 2, 0, &[])),
    (
      "a custom order and a map of one",
      ticket(CUSTOM, 2, 0, &[fl]),
    ),
    (
      "a custom order and a map of three",
      ticket(CUSTOM, 2, 0, &[fl, fr, fl]),
    ),
    (
      "a custom order, its map and a mask",
      ticket(CUSTOM, 2, 3, &[fl, fr]),
    ),
    ("a channel that is none", ticket(CUSTOM, 2, 0, &[fl, none])),
    (
      "an ambisonic order whose mask leaves no channel",
      ticket(AMBISONIC, 2, 3, &[]),
    ),
    (
      "an ambisonic order and a map",
      ticket(AMBISONIC, 2, 0, &[fl, fr]),
    ),
    ("an order of no name", ticket(4, 2, 0, &[])),
    ("an order of no name, negative", ticket(-1, 2, 0, &[])),
    ("an order of no name and a mask", ticket(99, 2, 3, &[])),
  ];
  let count = ChannelLayoutDescription::new(2);
  for (what, ticket) in broken {
    assert_eq!(
      layout_agreement(ticket, &count),
      LayoutAgreement::Contradiction,
      "{what}",
    );
  }
  let whole: &[(&str, ChannelLayoutTicket, LayoutAgreement)] = &[
    (
      "no order",
      ticket(UNSPEC, 2, 0, &[]),
      LayoutAgreement::CountAlone,
    ),
    (
      "a native order and its mask",
      ticket(NATIVE, 2, 3, &[]),
      LayoutAgreement::BeyondCount,
    ),
    (
      "a custom order and its map",
      ticket(CUSTOM, 2, 0, &[fl, fr]),
      LayoutAgreement::BeyondCount,
    ),
    (
      "an ambisonic order",
      ticket(AMBISONIC, 2, 0, &[]),
      LayoutAgreement::BeyondCount,
    ),
    (
      "an ambisonic order and one more channel",
      ticket(AMBISONIC, 2, 1, &[]),
      LayoutAgreement::BeyondCount,
    ),
  ];
  for (what, ticket, want) in whole {
    assert_eq!(layout_agreement(ticket, &count), *want, "{what}");
  }

  // A count no description can hold, and one that is none.
  for (what, ticket, channels) in [
    ("a negative count", ticket(UNSPEC, -1, 0, &[]), u32::MAX),
    ("a negative count, native", ticket(NATIVE, -2, 3, &[]), 2),
    ("no channels, native", ticket(NATIVE, 0, 0, &[]), 0),
    ("no channels, custom", ticket(CUSTOM, 0, 0, &[]), 0),
    ("no channels, ambisonic", ticket(AMBISONIC, 0, 0, &[]), 0),
  ] {
    assert_eq!(
      layout_agreement(&ticket, &ChannelLayoutDescription::new(channels)),
      LayoutAgreement::Contradiction,
      "{what}",
    );
  }
}

/// LAW: **text states a count where it is decimal digits and `"
/// channels"`, and the count is the one its digits spell** — read without
/// formatting one, whatever its length; anything else is not a count.
///
/// PLANT (each planted and seen red here): a count that wraps where it
/// should saturate — the one test that sees it; `" channels"` with no
/// digits taken for a count of none; a rendered count of another number
/// taken.
#[test]
fn a_rendered_count_is_its_digits() {
  for (text, count) in [
    ("0 channels", 0),
    ("1 channels", 1),
    ("6 channels", 6),
    ("24 channels", 24),
    ("65535 channels", 65_535),
    ("4294967295 channels", u64::from(u32::MAX)),
    ("4294967296 channels", u64::from(u32::MAX) + 1),
    ("18446744073709551615 channels", u64::MAX),
    // The digits spell the count, however many lead it.
    ("06 channels", 6),
    ("000 channels", 0),
    // A count past `u64` is no layout's, and reads as none could.
    ("18446744073709551616 channels", u64::MAX),
    ("99999999999999999999999999999999 channels", u64::MAX),
  ] {
    assert_eq!(rendered_count(text), Some(count), "{text:?}");
  }
  for text in [
    "",
    "channels",
    " channels",
    "6",
    "6 channel",
    "6 channels ",
    "6  channels",
    "6 Channels",
    "6channels",
    " 6 channels",
    "+6 channels",
    "-6 channels",
    "6.0 channels",
    "0x6 channels",
    "six channels",
    "٦ channels",
    "6 channels (FL+FR+FC+LFE+SL+SR)",
  ] {
    assert_eq!(rendered_count(text), None, "{text:?} is not a count");
  }

  // FFmpeg reads the digits the same way: `av_channel_layout_from_string`
  // takes "06 channels" for six channels of no order, as it takes "6
  // channels".
  for spelling in [c"6 channels", c"06 channels"] {
    // SAFETY: an all-zero `AVChannelLayout` is a valid one of no order to
    // fill, the string is NUL-terminated, and a layout of no order holds
    // nothing to free.
    let (rc, order, channels) = unsafe {
      let mut layout: ffi::AVChannelLayout = core::mem::zeroed();
      let rc = ffi::av_channel_layout_from_string(&mut layout, spelling.as_ptr());
      (rc, layout.order as i32, layout.nb_channels)
    };
    assert_eq!((rc, order, channels), (0, UNSPEC, 6), "{spelling:?}");
  }

  // And so beside a ticket: the count its digits spell is the ticket's,
  // or the two are a contradiction.
  let six = ticket(UNSPEC, 6, 0, &[]);
  let saying = |text: &str| {
    ChannelLayoutDescription::new(6).with_text(packvec::Utf8Bytes::copy_from_str(text))
  };
  assert_eq!(
    layout_agreement(&six, &saying("6 channels")),
    LayoutAgreement::CountAlone
  );
  assert_eq!(
    layout_agreement(&six, &saying("06 channels")),
    LayoutAgreement::CountAlone
  );
  assert_eq!(
    layout_agreement(&six, &saying("60 channels")),
    LayoutAgreement::Contradiction
  );
  assert_eq!(
    layout_agreement(&six, &saying("18446744073709551622 channels")),
    LayoutAgreement::Contradiction,
    "a count that wraps to six is not six",
  );
  assert_eq!(
    layout_agreement(&six, &saying("-6 channels")),
    LayoutAgreement::BeyondCount
  );
}

/// LAW: **an ambisonic order's channels are its count less its mask's,
/// then its mask's** (`av_channel_layout_channel_from_index`), at any
/// count a ticket can hold: one layout with the custom map of the same
/// channels, and another with any map that differs in one.
///
/// PLANT (each planted and seen red here): an ambisonic channel numbered
/// from nothing instead of `AV_CHAN_AMBISONIC_BASE`; a mask's channels
/// walked highest bit first; a later layout never compared with the
/// first.
#[test]
fn an_ambisonic_order_is_its_ambisonic_channels_then_its_masks() {
  let base = ffi::AVChannel::AV_CHAN_AMBISONIC_BASE as i32;
  let channel = |id: i32| CustomChannel::new(id, [0; 16]);
  // Four ambisonic channels, then FL and FR.
  let ambisonic = ticket(AMBISONIC, 6, 3, &[]);
  let ids = [base, base + 1, base + 2, base + 3, 0, 1];
  let listed = |ids: &[i32]| {
    ChannelLayoutDescription::new(ids.len() as u32)
      .with_order(ChannelOrder::Custom)
      .with_custom_channels(
        ids
          .iter()
          .enumerate()
          .map(|(index, id)| ChannelSpec::new(index as u32, *id as u32))
          .collect(),
      )
  };
  assert_eq!(
    layout_agreement(&ambisonic, &listed(&ids)),
    LayoutAgreement::BeyondCount,
    "ambisonic, then the mask's",
  );
  assert_eq!(
    layout_agreement(&ticket(CUSTOM, 6, 0, &ids.map(channel)), &listed(&ids)),
    LayoutAgreement::BeyondCount,
  );
  for index in 0..ids.len() {
    let mut other = ids;
    other[index] += 1;
    assert_eq!(
      layout_agreement(&ambisonic, &listed(&other)),
      LayoutAgreement::Contradiction,
      "channel {index} is another",
    );
  }
  assert_eq!(
    layout_agreement(
      &ambisonic,
      &listed(&[0, 1, base, base + 1, base + 2, base + 3])
    ),
    LayoutAgreement::Contradiction,
    "the mask's channels come last",
  );

  // The widest count a mirror admits: every channel is still a number of
  // its own, and the walk ends.
  let wide = ticket(AMBISONIC, 65_535, 0, &[]);
  let wide_ids: Vec<i32> = (0..65_535).map(|index| base + index).collect();
  assert_eq!(
    layout_agreement(&wide, &listed(&wide_ids)),
    LayoutAgreement::BeyondCount
  );
  let mut one_off = wide_ids;
  *one_off.last_mut().expect("a channel") += 1;
  assert_eq!(
    layout_agreement(&wide, &listed(&one_off)),
    LayoutAgreement::Contradiction
  );
}
