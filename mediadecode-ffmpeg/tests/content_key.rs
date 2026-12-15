//! **A content key declared at a stream's open reaches the row's ticket**
//! (`CodecTicket::content_key`, findit-studio/mediaio#93), read here from
//! real Matroska files, each opened by this crate's demuxer.
//!
//! libavformat's Matroska demuxer exports a track's `ContentEncKeyID` as
//! the stream's `enc_key_id` metadata, takes no key and marks no packet.
//! So an encrypted track reaches a caller as packets of the track's own
//! codec whose payloads are the stored blocks, and the stream's metadata
//! is the only thing that says so. The demuxer already reads it to end its
//! own bitstream reading; the ticket carries it to a writer.
//!
//! The files are committed, small, and made by
//! `tests/fixtures/content_key/make.py`; the README beside them says how.
//!
//! **Every row is held to an expectation written down here**
//! ([`DECLARED`]): which tracks of which file declare a key, by file and
//! by index, for each carrier lane on its own. The two lanes agreeing
//! with each other is no part of it.

use std::path::{Path, PathBuf};

use mediadecode::demuxer::{DemuxedPacket, Demuxer};
use mediadecode_ffmpeg::{CodecTicket, FfmpegDemuxer, FfmpegOwnedDemuxer};

fn fixture(name: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("tests/fixtures/content_key")
    .join(name)
}

/// Every fixture, and whether each of its tracks declares a content key,
/// by index.
const DECLARED: [(&str, &[bool]); 10] = [
  ("clear.mka", &[false]),
  ("encrypted.mka", &[true]),
  ("scope2.mka", &[true]),
  ("signed.mka", &[true]),
  ("tag-only.mka", &[true]),
  // Two tracks of the same samples, the tag on one of them.
  ("first.mka", &[true, false]),
  ("second.mka", &[false, true]),
  // The tag on the file, on neither track.
  ("global.mka", &[false, false]),
  // A tag whose name begins with the name, and one whose name ends with
  // it.
  ("near.mka", &[false, false]),
  // Another container, the tag spelled in small letters.
  ("tagged.ogg", &[true]),
];

/// The fixtures' samples, clear: 240 of 24 bits, little-endian, sample
/// `i` is `257 i`.
fn plain() -> Vec<u8> {
  (0..240u32)
    .flat_map(|sample| (257 * sample).to_le_bytes().into_iter().take(3))
    .collect()
}

/// The ticket of every track of a fixture as each carrier lane's demuxer
/// builds it: the owned lane's rows, then the view lane's.
fn tickets(name: &str) -> [Vec<CodecTicket>; 2] {
  let path = fixture(name);
  macro_rules! rows {
    ($lane:ty) => {{
      let demuxer = <$lane>::open(&path).unwrap_or_else(|e| panic!("open {name}: {e}"));
      demuxer
        .tracks()
        .iter()
        .map(|track| track.extra().ticket().clone())
        .collect::<Vec<_>>()
    }};
  }
  [rows!(FfmpegOwnedDemuxer), rows!(FfmpegDemuxer)]
}

/// What the owned lane reads of a fixture of one track: the track's
/// ticket, and its one packet's payload.
fn read(name: &str) -> (CodecTicket, Vec<u8>) {
  let path = fixture(name);
  let mut owned = FfmpegOwnedDemuxer::open(&path).unwrap_or_else(|e| panic!("open {name}: {e}"));
  assert_eq!(owned.tracks().len(), 1, "{name}: one track");
  let ticket = owned.tracks()[0].extra().ticket().clone();
  let mut payloads = Vec::new();
  while let Some(packet) = owned.next_packet().expect("a packet") {
    let DemuxedPacket::Audio(packet) = packet else {
      panic!("{name}: an audio packet");
    };
    payloads.push(packet.packet().data().as_ref().to_vec());
  }
  assert_eq!(payloads.len(), 1, "{name}: one packet");
  (ticket, payloads.remove(0))
}

/// The value libavformat itself reads under `key` in a dictionary of a
/// fixture, compared as `av_dict_get` compares keys: without regard to
/// case, and whole.
fn tag(metadata: &ffmpeg_next::DictionaryRef<'_>, key: &str) -> Option<String> {
  metadata.get(key).map(str::to_owned)
}

/// LAW: **each track's ticket says whether that track's stream declared a
/// content key** — every track of every fixture, by index, in each
/// carrier lane, against what is written down for it. A key on one track
/// of two is that track's and not its neighbour's, whichever comes first;
/// a tag on the file is no track's; a tag whose name only begins or ends
/// with the name is not the name.
///
/// The fixtures are held to the same list by libavformat's own reading
/// first, so that a file that is not what the list says fails as that.
///
/// PLANT: the fact taken from the first track alone turns this red at
/// "second.mka, track 1"; the key looked up as a prefix, at "near.mka,
/// track 0"; the file's tags read for a track's, at "global.mka"; the key
/// looked up with regard to case, at "tag-only.mka".
#[test]
fn each_tracks_ticket_says_whether_that_track_declared_a_key() {
  for (name, want) in &DECLARED {
    // libavformat's own reading of the file: the tag is on exactly the
    // streams the list names.
    let input = ffmpeg_next::format::input(&fixture(name))
      .unwrap_or_else(|e| panic!("{name}: libavformat could not open the fixture: {e}"));
    let tagged: Vec<bool> = input
      .streams()
      .map(|stream| tag(&stream.metadata(), "enc_key_id").is_some())
      .collect();
    assert_eq!(tagged, *want, "{name}: libavformat's own stream tags");

    for (lane, rows) in ["owned", "view"].iter().zip(tickets(name)) {
      assert_eq!(
        rows.len(),
        want.len(),
        "{name}, the {lane} lane: its tracks"
      );
      for (index, (ticket, want)) in rows.iter().zip(*want).enumerate() {
        assert_eq!(
          ticket.content_key(),
          *want,
          "{name}, track {index}, the {lane} lane",
        );
      }
    }
  }

  // The near misses are there to be missed: libavformat reads each tag
  // where the README says it is.
  let stream_tag = |name: &str, index: usize, key: &str| {
    let input = ffmpeg_next::format::input(&fixture(name)).expect("the fixture");
    tag(&input.stream(index).expect("the stream").metadata(), key)
  };
  let file_tag = |name: &str, key: &str| {
    let input = ffmpeg_next::format::input(&fixture(name)).expect("the fixture");
    tag(&input.metadata(), key)
  };
  assert_eq!(
    file_tag("global.mka", "enc_key_id").as_deref(),
    Some("global")
  );
  assert_eq!(
    stream_tag("near.mka", 0, "enc_key_id_alt").as_deref(),
    Some("near")
  );
  assert_eq!(
    stream_tag("near.mka", 1, "old_enc_key_id").as_deref(),
    Some("near")
  );
  assert_eq!(
    stream_tag("first.mka", 0, "enc_key_id").as_deref(),
    Some("first")
  );
  assert_eq!(
    stream_tag("second.mka", 1, "enc_key_id").as_deref(),
    Some("second")
  );
  assert_eq!(
    stream_tag("tagged.ogg", 0, "enc_key_id").as_deref(),
    Some("ogg")
  );
}

/// LAW: **every fixture in the directory has a row in the list**, so a
/// file added without an expectation is seen.
#[test]
fn every_fixture_has_a_row() {
  let mut listed: Vec<&str> = DECLARED.iter().map(|(name, _)| *name).collect();
  listed.sort_unstable();
  let mut present: Vec<String> = std::fs::read_dir(fixture(""))
    .expect("the fixtures")
    .map(|entry| {
      entry
        .expect("an entry")
        .file_name()
        .into_string()
        .expect("a name")
    })
    .filter(|name| name.ends_with(".mka") || name.ends_with(".ogg"))
    .collect();
  present.sort_unstable();
  assert_eq!(present, listed);
}

/// LAW: **an encrypted Matroska track's ticket says its stream declared a
/// content key, and its clear twin's says none** — and that is all that
/// tells the two apart: both are `pcm_s24le` of one channel at 48 kHz, and
/// the encrypted one's packet is the stored block, a signal byte, an
/// 8-byte IV and 720 bytes that are not the samples. 729 is a multiple of
/// the 3 bytes a sample takes, so a writer that copied it would write 243
/// samples of noise.
///
/// PLANT: the demuxer's row built without the reading — its
/// `with_content_key` dropped — turns this red at "declared a content
/// key"; the fact set on every row, at "its clear twin".
#[test]
fn an_encrypted_track_declares_a_content_key_and_its_clear_twin_none() {
  let plain = plain();
  let (encrypted, stored) = read("encrypted.mka");
  let (clear, samples) = read("clear.mka");

  assert!(encrypted.content_key(), "the stream declared a content key");
  assert!(!clear.content_key(), "its clear twin declared none");

  assert_eq!(samples, plain, "the clear twin's packet is the samples");
  assert_eq!(stored.len(), 1 + 8 + plain.len(), "the stored block");
  assert_eq!(stored[0], 1, "WebM's signal byte: encrypted");
  assert_eq!(stored[1..9], [1, 2, 3, 4, 5, 6, 7, 8], "the IV");
  assert_ne!(stored[9..], plain[..], "and ciphertext");
  assert_eq!(stored.len() % 3, 0, "a whole number of 24-bit samples");

  // Nothing else on the ticket says so: the two are the same parameters.
  for (what, of_encrypted, of_clear) in [
    ("codec id", encrypted.codec_id(), clear.codec_id()),
    ("sample rate", encrypted.sample_rate(), clear.sample_rate()),
    (
      "channels",
      encrypted.ch_layout().channels(),
      clear.ch_layout().channels(),
    ),
    (
      "bits",
      encrypted.bits_per_raw_sample(),
      clear.bits_per_raw_sample(),
    ),
    ("block align", encrypted.block_align(), clear.block_align()),
    (
      "side data",
      encrypted.coded_side_data().len() as i32,
      clear.coded_side_data().len() as i32,
    ),
    (
      "extradata",
      encrypted.extradata().len() as i32,
      clear.extradata().len() as i32,
    ),
  ] {
    assert_eq!(of_encrypted, of_clear, "{what}");
  }
  assert_eq!(encrypted.sample_rate(), 48_000);
  assert_eq!(encrypted.ch_layout().channels(), 1);
  assert_eq!(encrypted.bits_per_raw_sample(), 24);
}

/// LAW: **the fact is that the stream names a key, not that a payload is
/// ciphertext**: three tracks whose blocks are stored clear carry it too —
/// one whose encryption is scoped to its `CodecPrivate` alone, one whose
/// encoding is of the encryption type and encrypts nothing, and one with
/// no encoding at all and a tag of that name, in capitals. Each reads as
/// the 720 clear bytes of its twin.
///
/// PLANT: the key looked up with regard to case turns this red at
/// "tag-only.mka"; looked up under another name, or the row built without
/// the reading, at each of the three.
#[test]
fn three_tracks_with_clear_blocks_declare_a_content_key_too() {
  let plain = plain();
  for name in ["scope2.mka", "signed.mka", "tag-only.mka"] {
    let (ticket, samples) = read(name);
    assert!(ticket.content_key(), "{name}: the stream names a key");
    assert_eq!(samples, plain, "{name}: and its block is stored clear");
  }
}

/// LAW: **the fact is the stream's, not the parameters'**: a ticket
/// mirrored from the parameters a key-declaring ticket rebuilds states
/// none. That those parameters are the stream's own, field for field, is
/// `codec_ticket_parity.rs`'s to hold
/// (`a_declared_content_key_changes_nothing_a_ticket_rebuilds`).
///
/// PLANT: a mirror that states one of bare parameters turns this red at
/// "states none".
#[test]
fn a_ticket_mirrored_from_rebuilt_parameters_states_no_key() {
  for (name, want) in &DECLARED {
    let [rows, _] = tickets(name);
    for (index, (ticket, want)) in rows.iter().zip(*want).enumerate() {
      assert_eq!(ticket.content_key(), *want, "{name}, track {index}");
      let rebuilt = ticket.rebuild().expect("the parameters");
      let again = CodecTicket::mirror(&rebuilt, index, 1 << 20).expect("a ticket");
      assert!(
        !again.content_key(),
        "{name}, track {index}: bare parameters, and a ticket of them states none",
      );
    }
  }
}
