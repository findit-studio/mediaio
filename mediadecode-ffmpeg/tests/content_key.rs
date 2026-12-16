//! **A content key declared at a stream's open reaches the row's ticket**
//! (`CodecTicket::content_key`, findit-studio/mediaio#93), read here from
//! real Matroska and Ogg files, each opened by this crate's demuxer.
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
//!
//! The rule asks one thing, whether a tag of that name is on the stream.
//! So three things are varied that it must not ask: **which stream**
//! (two tracks, a track that is neither sound nor picture, the file's own
//! tags), **how the name is spelled** (capitals from Matroska, small
//! letters and mixed case from Ogg, and every casing of it written here),
//! and **what the value is** (a key id, a word, text that is not ASCII,
//! one character, and values at and past the length this crate reads a
//! metadata value to).
//!
//! And one thing the fact must leave alone: the stream's own sample
//! aspect ratio, which the row's ticket takes beside it
//! (`a_track_that_declares_a_key_keeps_its_streams_aspect_ratio`).

use std::path::{Path, PathBuf};

use mediadecode::demuxer::{DemuxedPacket, Demuxer};
use mediadecode_ffmpeg::{CodecTicket, FfmpegDemuxer, FfmpegOwnedDemuxer};

/// The name libavformat gives a Matroska track's content key, and the
/// one the rule asks for.
const NAME: &str = "enc_key_id";

fn fixture(name: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("tests/fixtures/content_key")
    .join(name)
}

/// Every fixture, and whether each of its tracks declares a content key,
/// by index.
const DECLARED: [(&str, &[bool]); 14] = [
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
  // The name in mixed case, which Ogg keeps as written.
  ("mixed-case.ogg", &[true]),
  // A value that is not ASCII.
  ("unicode.mka", &[true]),
  // The sound track clear, and the tag on a track of text.
  ("subtitle.mka", &[false, true]),
  // Two picture tracks, each of its own shape, the tag on the second.
  ("tagged-video.mkv", &[false, true]),
];

/// The sample aspect ratio of each track of `tagged-video.mkv`, as the
/// README beside it says the file was made: 16:15, and 4:3 on the track
/// that declares a key.
const SHAPES: [(i32, i32); 2] = [(16, 15), (4, 3)];

/// How the file itself spells the name on each track that declares a
/// key, as libavformat hands the entry over: Matroska's own key id comes
/// in small letters, a tag FFmpeg's Matroska muxer wrote in capitals, and
/// an Ogg comment as it was given.
const SPELLED: [(&str, usize, &str); 11] = [
  ("encrypted.mka", 0, "enc_key_id"),
  ("scope2.mka", 0, "enc_key_id"),
  ("signed.mka", 0, "enc_key_id"),
  ("tag-only.mka", 0, "ENC_KEY_ID"),
  ("first.mka", 0, "ENC_KEY_ID"),
  ("second.mka", 1, "ENC_KEY_ID"),
  ("tagged.ogg", 0, "enc_key_id"),
  ("mixed-case.ogg", 0, "EnC_KeY_Id"),
  ("unicode.mka", 0, "ENC_KEY_ID"),
  ("subtitle.mka", 1, "ENC_KEY_ID"),
  ("tagged-video.mkv", 1, "ENC_KEY_ID"),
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
  tickets_at(&fixture(name), name)
}

/// [`tickets`], of the file at `path`.
fn tickets_at(path: &Path, name: &str) -> [Vec<CodecTicket>; 2] {
  macro_rules! rows {
    ($lane:ty) => {{
      let demuxer = <$lane>::open(path).unwrap_or_else(|e| panic!("open {name}: {e}"));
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

/// Every entry of a dictionary whose name is [`NAME`] in some casing, as
/// the dictionary spells it, with its value: read entry by entry, by no
/// lookup, so that the spelling is the file's and not the asker's.
fn named_entries(metadata: &ffmpeg_next::DictionaryRef<'_>) -> Vec<(String, String)> {
  metadata
    .iter()
    .filter(|(key, _)| key.eq_ignore_ascii_case(NAME))
    .map(|(key, value)| (key.to_owned(), value.to_owned()))
    .collect()
}

/// A copy of the one track of the fixture `source`, written to `to` by
/// libavformat's own muxer for `to`'s extension — the track's parameters
/// and its packets as they are — with one tag on the stream: `key`,
/// holding `value`.
fn copied_with_tag(source: &str, to: &Path, key: &str, value: &str) {
  let mut input = ffmpeg_next::format::input(&fixture(source))
    .unwrap_or_else(|e| panic!("{source}: libavformat could not open the fixture: {e}"));
  let (parameters, time_base) = {
    let stream = input.stream(0).expect("the fixture's track");
    (stream.parameters(), stream.time_base())
  };
  let mut output = ffmpeg_next::format::output(to).expect("the copy's muxer");
  {
    let mut stream = output
      .add_stream(None::<ffmpeg_next::Codec>)
      .expect("a stream");
    stream.set_parameters(parameters);
    stream.set_time_base(time_base);
    let mut tags = ffmpeg_next::Dictionary::new();
    tags.set(key, value);
    stream.set_metadata(tags);
  }
  output.write_header().expect("the header");
  let written = output.stream(0).expect("the stream").time_base();
  for (_, mut packet) in input.packets() {
    packet.set_stream(0);
    packet.set_position(-1);
    packet.rescale_ts(time_base, written);
    packet.write_interleaved(&mut output).expect("a packet");
  }
  output.write_trailer().expect("the trailer");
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
/// looked up with regard to case, at "tag-only.mka"; the key looked up
/// under the two spellings `enc_key_id` and `ENC_KEY_ID` alone, at
/// "mixed-case.ogg"; a value that must be ASCII, at "unicode.mka"; the
/// fact kept to sound and picture tracks, at "subtitle.mka, track 1".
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
  assert_eq!(
    stream_tag("unicode.mka", 0, "enc_key_id").as_deref(),
    Some("音声"),
    "a value that is not ASCII",
  );
  assert_eq!(
    stream_tag("subtitle.mka", 1, "enc_key_id").as_deref(),
    Some("text")
  );
}

/// LAW: **the name is found in whatever case the file spells it**, and
/// the files spell it three ways: [`SPELLED`] says how each declaring
/// track's file holds it, and libavformat's dictionary, read entry by
/// entry, holds exactly that. The mixed-case one is held to the file's
/// own bytes too: the comment is there as `EnC_KeY_Id=mixed`, and the
/// name stands in the file in no other casing.
///
/// PLANT: the key looked up under the spellings `enc_key_id` and
/// `ENC_KEY_ID` alone turns
/// `each_tracks_ticket_says_whether_that_track_declared_a_key` red at
/// "mixed-case.ogg"; this law is what says that file is mixed case.
#[test]
fn the_name_is_spelled_three_ways_in_the_files() {
  // Every track that declares a key has its spelling written down, and
  // no other track has one.
  let mut declaring: Vec<(&str, usize)> = DECLARED
    .iter()
    .flat_map(|(name, tracks)| {
      tracks
        .iter()
        .enumerate()
        .filter(|(_, declares)| **declares)
        .map(|(index, _)| (*name, index))
    })
    .collect();
  let mut spelled: Vec<(&str, usize)> = SPELLED
    .iter()
    .map(|(name, index, _)| (*name, *index))
    .collect();
  declaring.sort_unstable();
  spelled.sort_unstable();
  assert_eq!(spelled, declaring, "a spelling for each declaring track");

  for (name, index, spelling) in &SPELLED {
    let input = ffmpeg_next::format::input(&fixture(name)).expect("the fixture");
    let entries = named_entries(&input.stream(*index).expect("the stream").metadata());
    assert_eq!(entries.len(), 1, "{name}, track {index}: one such tag");
    assert_eq!(entries[0].0, *spelling, "{name}, track {index}: as spelled");
  }
  let spellings: std::collections::BTreeSet<&str> =
    SPELLED.iter().map(|(_, _, spelling)| *spelling).collect();
  assert_eq!(
    spellings.into_iter().collect::<Vec<_>>(),
    ["ENC_KEY_ID", "EnC_KeY_Id", "enc_key_id"],
    "capitals, mixed case and small letters",
  );

  // The file's own bytes, with no demuxer between.
  let bytes = std::fs::read(fixture("mixed-case.ogg")).expect("the fixture");
  let found: Vec<&[u8]> = bytes
    .windows(NAME.len())
    .filter(|window| window.eq_ignore_ascii_case(NAME.as_bytes()))
    .collect();
  assert_eq!(found, [b"EnC_KeY_Id"], "the name, once, in mixed case");
  assert!(
    bytes
      .windows(b"EnC_KeY_Id=mixed".len())
      .any(|window| window == b"EnC_KeY_Id=mixed"),
    "the comment as it was given",
  );
}

/// LAW: **every casing of the name declares a key.** For each of the 256
/// ways to case the eight letters of `enc_key_id`, libavformat's own Ogg
/// muxer writes `tagged.ogg`'s track with the tag under that spelling;
/// libavformat reads the file back with the name spelled exactly so; and
/// each lane's ticket says the stream declared a key.
///
/// PLANT: the key looked up with regard to case turns this red at every
/// spelling but one; looked up under a list of spellings, at every
/// spelling off the list.
#[test]
fn every_casing_of_the_name_declares_a_key() {
  let scratch = tempfile::tempdir().expect("a temp dir");
  let letters: Vec<usize> = NAME
    .bytes()
    .enumerate()
    .filter(|(_, byte)| byte.is_ascii_alphabetic())
    .map(|(at, _)| at)
    .collect();
  assert_eq!(letters.len(), 8, "eight letters and two underscores");
  let mut seen = std::collections::BTreeSet::new();
  for casing in 0..1u32 << letters.len() {
    let mut spelling = NAME.as_bytes().to_vec();
    for (bit, at) in letters.iter().enumerate() {
      if casing >> bit & 1 == 1 {
        spelling[*at] = spelling[*at].to_ascii_uppercase();
      }
    }
    let spelling = String::from_utf8(spelling).expect("ASCII");
    let path = scratch.path().join(format!("{casing}.ogg"));
    copied_with_tag("tagged.ogg", &path, &spelling, "cased");

    let input = ffmpeg_next::format::input(&path).expect("the copy");
    assert_eq!(
      named_entries(&input.stream(0).expect("the stream").metadata()),
      [(spelling.clone(), "cased".to_owned())],
      "libavformat reads the name as it was written",
    );
    for (lane, rows) in ["owned", "view"].iter().zip(tickets_at(&path, &spelling)) {
      assert_eq!(rows.len(), 1, "{spelling}, the {lane} lane: one track");
      assert!(rows[0].content_key(), "{spelling}, the {lane} lane");
    }
    seen.insert(spelling);
  }
  assert_eq!(seen.len(), 256, "every casing, each once");
}

/// What one written value comes to: the container it is written to, the
/// value, how many bytes of it libavformat reads back under the name
/// (`None` where it reads no such tag), and whether the track then
/// declares a key.
struct Valued {
  what: &'static str,
  source: &'static str,
  value: String,
  read: Option<usize>,
  declares: bool,
}

/// LAW: **the rule asks whether the name is there, and nothing of its
/// value.** A tag of that name declares a key whether its value is a key
/// id, one character, a space, text that is not ASCII, or longer than
/// this crate reads a metadata value to: 65,535 bytes is the longest
/// value whose end it finds, and 65,536 and 65,537 are past it, and all
/// three declare a key. So does an empty value where the file holds the
/// tag, as Matroska's does. Only where the file holds no such tag — the
/// same empty value through Ogg, whose file has no comment for it — is
/// there none.
///
/// Each file is written here by libavformat's own Matroska or Ogg muxer
/// from a committed fixture's track, and libavformat's own reading of it
/// — the length of the value it hands back — is held to what is written
/// down before the crate is asked.
///
/// Every row is asked before any is judged, so a wrong rule is told
/// every value it gets wrong and not the first alone.
///
/// PLANT: a value that must end within the reading limit turns this red
/// at each value past it, in both containers ("not ASCII, and long",
/// 90,000 bytes; "the reading limit"; "past the reading limit"); one that
/// must be ASCII where its end is found, at "not ASCII" (the long value
/// that is not ASCII ends past the limit, where that version reads
/// nothing to judge); one that must not be blank, at "a space" and at the
/// empty value Matroska keeps; one that must not read as no, at "one
/// character" and "a word that reads as no"; one that must be a key id,
/// at every value but the key id.
#[test]
fn a_tag_of_that_name_declares_a_key_whatever_its_value() {
  let long = "k".repeat(65_537);
  let mut rows = Vec::new();
  for source in ["clear.mka", "tagged.ogg"] {
    for (what, value) in [
      ("a key id in base64", "EBESExQVFhcYGRobHB0eHw=="),
      ("one character", "0"),
      ("a space", " "),
      ("a word that reads as no", "false"),
      ("not ASCII", "音声"),
      ("not ASCII, and long", &"音".repeat(30_000)),
      ("one byte short of the reading limit", &long[..65_535]),
      ("the reading limit", &long[..65_536]),
      ("past the reading limit", &long[..65_537]),
    ] {
      rows.push(Valued {
        what,
        source,
        value: value.to_owned(),
        read: Some(value.len()),
        declares: true,
      });
    }
  }
  // An empty value: Matroska's file holds the tag, empty, and it names a
  // key as any other does; Ogg's file holds no such comment at all, and
  // that track declares none — the one row here where the name is not
  // there.
  rows.push(Valued {
    what: "empty",
    source: "clear.mka",
    value: String::new(),
    read: Some(0),
    declares: true,
  });
  rows.push(Valued {
    what: "empty",
    source: "tagged.ogg",
    value: String::new(),
    read: None,
    declares: false,
  });

  let scratch = tempfile::tempdir().expect("a temp dir");
  let mut wrong = Vec::new();
  for (
    at,
    Valued {
      what,
      source,
      value,
      read,
      declares,
    },
  ) in rows.iter().enumerate()
  {
    let extension = source.rsplit('.').next().expect("an extension");
    let path = scratch.path().join(format!("{at}.{extension}"));
    copied_with_tag(source, &path, NAME, value);
    let what = format!("{what}, as {extension}");

    let input = ffmpeg_next::format::input(&path).expect("the copy");
    let entries = named_entries(&input.stream(0).expect("the stream").metadata());
    assert_eq!(
      entries.first().map(|(_, value)| value.len()),
      *read,
      "{what}: the bytes libavformat reads back",
    );
    if read.is_some() {
      assert_eq!(entries[0].1, *value, "{what}: and they are the value");
    }
    for (lane, rows) in ["owned", "view"].iter().zip(tickets_at(&path, &what)) {
      assert_eq!(rows.len(), 1, "{what}, the {lane} lane: one track");
      if rows[0].content_key() != *declares {
        wrong.push(format!(
          "{what}, the {lane} lane: {}, want {declares}",
          rows[0].content_key(),
        ));
      }
    }
  }
  assert!(
    wrong.is_empty(),
    "{} of {} answers wrong: {wrong:#?}",
    wrong.len(),
    2 * rows.len(),
  );
  assert_eq!(rows.len(), 20, "ten values in each of two containers");
}

/// LAW: **every fixture in the directory has a row in the list**, so a
/// file added without an expectation is seen: every file there, whatever
/// its extension, but the script and the README.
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
    .filter(|name| name != "make.py" && name != "README.md")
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

/// LAW (§8.1: the key is set "beside the stream-level
/// `sample_aspect_ratio`"): **a track that declares a key keeps its
/// stream's sample aspect ratio**, as its untagged neighbour does. The two
/// picture tracks of `tagged-video.mkv` state their shapes where Matroska
/// states one, in the track's display size, so libavformat reads each on
/// the stream and leaves the codec parameters at 0:1 — a ticket that took
/// the parameters' would say 0:1. libavformat's own reading is held to
/// [`SHAPES`] first; then each lane's ticket, and the parameters it
/// rebuilds, state that ratio, with the key declared on the second track
/// alone.
///
/// PLANT: the stream's ratio and the key set as alternatives — the ratio
/// left as the parameters' on a track that declares a key — turns this
/// red at "track 1".
#[test]
fn a_track_that_declares_a_key_keeps_its_streams_aspect_ratio() {
  let name = "tagged-video.mkv";
  let declared = DECLARED
    .iter()
    .find(|(file, _)| *file == name)
    .expect("its row")
    .1;
  assert_eq!(declared, [false, true]);

  // libavformat's own reading: two picture tracks, the shape on the
  // stream, none in the parameters, and its guess the stream's.
  let input = ffmpeg_next::format::input(&fixture(name))
    .unwrap_or_else(|e| panic!("{name}: libavformat could not open the fixture: {e}"));
  assert_eq!(input.streams().count(), SHAPES.len(), "{name}: its tracks");
  for (index, stream) in input.streams().enumerate() {
    assert_eq!(
      stream.parameters().medium(),
      ffmpeg_next::media::Type::Video,
      "{name}, track {index}: a picture track",
    );
    // SAFETY: `input` and `stream` keep the context, the stream and its
    // parameters live; two ratios are read, and the guess reads through
    // its pointers and writes through none (a null frame asks for the
    // parameters' ratio where the stream states none).
    let (of_parameters, of_stream, guess) = unsafe {
      (
        (*stream.parameters().as_ptr()).sample_aspect_ratio,
        (*stream.as_ptr()).sample_aspect_ratio,
        ffmpeg_next::ffi::av_guess_sample_aspect_ratio(
          input.as_ptr().cast_mut(),
          stream.as_ptr().cast_mut(),
          std::ptr::null_mut(),
        ),
      )
    };
    assert_eq!(
      (of_parameters.num, of_parameters.den),
      (0, 1),
      "{name}, track {index}: the codec parameters state no shape",
    );
    assert_eq!(
      (of_stream.num, of_stream.den),
      SHAPES[index],
      "{name}, track {index}: the stream states it",
    );
    assert_eq!(
      (guess.num, guess.den),
      SHAPES[index],
      "{name}, track {index}: and libavformat's guess is the stream's",
    );
    assert_eq!(
      tag(&stream.metadata(), NAME).is_some(),
      declared[index],
      "{name}, track {index}: libavformat's own stream tags",
    );
  }

  for (lane, rows) in ["owned", "view"].iter().zip(tickets(name)) {
    assert_eq!(
      rows.len(),
      SHAPES.len(),
      "{name}, the {lane} lane: its tracks"
    );
    for (index, ticket) in rows.iter().enumerate() {
      assert_eq!(
        ticket.content_key(),
        declared[index],
        "{name}, track {index}, the {lane} lane: the key",
      );
      let ratio = ticket.sample_aspect_ratio();
      assert_eq!(
        (ratio.num(), ratio.den()),
        SHAPES[index],
        "{name}, track {index}, the {lane} lane: the stream's aspect ratio",
      );
      let rebuilt = ticket.rebuild().expect("the parameters");
      // SAFETY: `rebuilt` owns a live `AVCodecParameters`.
      let written = unsafe { (*rebuilt.as_ptr()).sample_aspect_ratio };
      assert_eq!(
        (written.num, written.den),
        SHAPES[index],
        "{name}, track {index}, the {lane} lane: and the parameters it rebuilds",
      );
    }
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
