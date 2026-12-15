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

use std::path::{Path, PathBuf};

use mediadecode::demuxer::{DemuxedPacket, Demuxer};
use mediadecode_ffmpeg::{CodecTicket, FfmpegDemuxer, FfmpegOwnedDemuxer};

fn fixture(name: &str) -> PathBuf {
  Path::new(env!("CARGO_MANIFEST_DIR"))
    .join("tests/fixtures/content_key")
    .join(name)
}

/// The fixtures' samples, clear: 240 of 24 bits, little-endian, sample
/// `i` is `257 i`.
fn plain() -> Vec<u8> {
  (0..240u32)
    .flat_map(|sample| (257 * sample).to_le_bytes().into_iter().take(3))
    .collect()
}

/// What this crate's demuxer reads of a fixture: its one track's ticket,
/// and its one packet's payload. Both lanes are opened, and must read the
/// same.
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

  let view = FfmpegDemuxer::open(&path).unwrap_or_else(|e| panic!("open {name}: {e}"));
  assert_eq!(
    view.tracks()[0].extra().ticket().content_key(),
    ticket.content_key(),
    "{name}: the two lanes build one row",
  );
  (ticket, payloads.remove(0))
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

/// LAW: **the fact is the stream's, not the parameters'**: the parameters
/// rebuilt from a ticket that states it are the clear twin's, and a ticket
/// mirrored from them states none.
///
/// PLANT: `rebuild` writing the fact into a field of the parameters turns
/// this red at "the clear twin's"; a mirror that states one of bare
/// parameters, at "states none".
#[test]
fn the_fact_is_not_in_the_parameters_a_ticket_rebuilds() {
  let (encrypted, _) = read("encrypted.mka");
  let (clear, _) = read("clear.mka");
  let rebuilt = encrypted.rebuild().expect("the parameters");
  let again = CodecTicket::mirror(&rebuilt, 0, 1 << 20).expect("a ticket");
  assert!(
    !again.content_key(),
    "bare parameters: a ticket states none"
  );

  let of_clear = clear.rebuild().expect("the parameters");
  // SAFETY: each is a live `AVCodecParameters` of this test's own, with
  // no extradata, no coded side data and a native layout — no pointer
  // among its fields — allocated zeroed, padding and all, and written
  // field by field; read as the bytes it is.
  let bytes = |parameters: &ffmpeg_next::codec::Parameters| unsafe {
    let par = parameters.as_ptr();
    assert!((*par).extradata.is_null() && (*par).coded_side_data.is_null());
    std::slice::from_raw_parts(
      par.cast::<u8>(),
      core::mem::size_of::<ffmpeg_next::ffi::AVCodecParameters>(),
    )
    .to_vec()
  };
  assert_eq!(bytes(&rebuilt), bytes(&of_clear), "the clear twin's");
}
