# Changelog

All notable changes to the [`mediaspine`](https://crates.io/crates/mediaspine)
crate are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this crate adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
Its versions are its own: they do not move with the rest of the family's.

## [0.2.0] - unreleased

### Added

- **The declared disposition on the track row and its description**:
  `TrackInfo::disposition` and `TrackDescription::disposition` (with
  their `with_` and `set_` builders) carry the container's
  `AV_DISPOSITION_*` bits as `mediaframe`'s `TrackDisposition`,
  re-exported from `mediaspine::demuxer`, whole — an unnamed bit
  included. `from_track_info` copies it. `into_parts` keeps its shape and
  drops the disposition, which `disposition()` reads before the split;
  `TrackDescription::into_parts_with_disposition` splits a description
  into every part, the disposition among them, losslessly.
- **`nal`: interlaced H.264, read field by field.** Where a sequence
  parameter set lets a picture be a field (`frame_mbs_only_flag` 0),
  `NalStream` no longer keeps every packet. It reads each slice's
  `field_pic_flag` and `bottom_field_flag` as FFmpeg's decoder does: by the
  sequence parameter set the slice's picture parameter set was read on,
  from FFmpeg's parameter-set lists, each entry as far as the reading
  knows it. It marks a packet that holds a frame — an MBAFF frame among
  them — or both fields of a pair FFmpeg joins, while no first field may
  wait at it, and a pair only while no field may have gone unmatched. A
  pair split across packets, as FFmpeg's parser splits a raw or MPEG-TS
  stream's, is kept whole, both halves: dropping one moves the other's
  pairing, and the next frame's. Two slices' parameter sets are held to
  each other by what FFmpeg compares — a second field's picture parameter
  set to the active one's `sps_id`, `transform_8x8_mode` and sequence
  parameter set object, an object FFmpeg keeps only for a set read again
  byte for byte — never by their ids; and a picture whose sequence
  parameter set gives the decoder another size, bit depth, chroma format,
  sample aspect ratio or colour matrix is taken as FFmpeg takes it, its
  context set up again and flushed.
- `KeptReason::UnpairedField`, `KeptReason::PendingField` and
  `KeptReason::UnmatchedFields`: an interlaced packet kept for its fields.
- **`nal::record`: the `avcC`, `hvcC` and `vvcC` of ISO/IEC 14496-15, made
  of an Annex B configuration** (findit-studio/mediaio#94). `Avcc::of`,
  `Hvcc::of` and `Vvcc::of` read a configuration's parameter sets where
  they lie and answer a record in two steps: `len`, its exact size, and
  `write`, into bytes of that size (`feed` hands the same bytes to a
  closure, `same_record` compares two configurations as their records).
  Pure functions over bytes: no I/O, nothing allocated — the modules
  compile with neither `std` nor `alloc` — and nothing of FFmpeg's. Each
  record is, byte for byte, the one libavformat's writer makes of the
  same configuration (FFmpeg 9.0.2), held to it on x264's, x265's,
  VideoToolbox's and VVenC's output. Where that writer reads a field
  otherwise than the standard writes it, or writes one otherwise than
  14496-15 lays it out, the record holds the standard — eight cases,
  tabled in the module, and there the record is not FFmpeg's byte for
  byte: HEVC's HRD parameters of a fixed picture rate, an HEVC SPS of 32
  long-term reference pictures, an HEVC `min_spatial_segmentation_idc` of
  4096, a VVC VPS of one layer or one sub-layer, a VVC SPS of subpictures
  — whose positions FFmpeg's writer counts in 31 bits each, of
  `AV_CEIL_RSHIFT` of an `unsigned`, reading the bit depth out of place,
  where H.266 codes them in Ceil(Log2) of the picture's columns and rows
  and FFmpeg's own CBS reads them so — a VVC VPS's profile, tier and level
  that writes no profile and tier, whose general constraint information
  and sub-profiles are the one before it's, which FFmpeg's writer folds
  as none and as zeros; VVC's sub-layer level
  flags, written from the high bit down as 14496-15's `VvcPTLRecord`
  writes them and FFmpeg's readers read them, where FFmpeg's writer sets
  them at the low bits — so that, but where the flags' count comes out
  the same, FFmpeg's decoder reads its record's arrays out of place and
  finds no parameter set; and VVC's general constraint information,
  written whole as `VvcPTLRecord` holds it — its `gci_present_flag`,
  every constraint bit, `gci_num_additional_bits` and the bits it counts,
  `num_bytes_constraint_info` bytes — where FFmpeg's writer keeps nine
  bytes, dropping the flag, the 65th constraint bit and the additional
  bits; FFmpeg's readers and GPAC's skip it by its count either way. A
  configuration no sound record is made of is refused by name
  (`RecordError`: `NotAnnexB`, `Missing`, `Truncated`, `Invalid`, `UnitTooLong`,
  `TooMany`, `Unrepresentable`, `UpperLayer`, `UnitType`, `Headerless`,
  `Multilayer`), where FFmpeg reads zeros
  past a parameter set's end or cuts a unit's length to 16 bits.
- **`nal::record`, as 14496-15 and H.264/H.265/H.266 rule it** (the Codex
  final review of 843c176, findit-studio/mediaio#94). Four more cases
  where the record holds the standard and not FFmpeg's writer, tabled
  with the others: `vvcC` keeps a DCI and a prefix APS (types 13 and 17)
  in arrays of their own, the DCI's of no count and declared complete
  where the record is, as 14496-15 (11.2.4.2.3) allows and FFmpeg's
  writer drops them; a VVC record's general constraint information sets
  a bit only where every profile, tier and level sets it, an absent one
  counting as none set, so that the record no longer turns on the order
  of the parameter sets; `vvcC`'s `constant_frame_rate` is 0, which a
  configuration alone cannot say otherwise of, as `hvcC`'s is; and an
  H.264 SPS of profile 135 writes its chroma format and bit depths
  (7.3.2.1.1). Refused by name where FFmpeg's writer keeps or misreads
  them: a VVC unit no array of `vvcC` holds that has a decoding process —
  a suffix SEI unit among them (`RecordError::UnitType`); a unit that ends
  inside its header (`RecordError::Headerless`); a VVC VPS of more than
  one layer, whose output layer set no stream here derives
  (`RecordError::Multilayer`); and, each by its field
  (`RecordError::Invalid`), a kept unit's `forbidden_zero_bit`
  (`Field::ForbiddenZeroBit`), H.266's `nuh_reserved_zero_bit`
  (`ReservedZeroBit`), a reserved `nuh_layer_id` (`LayerId`), a
  `nuh_temporal_id_plus1` of 0 or, of a parameter set that must be of
  TemporalId 0, past 1 (`TemporalId`), H.264's `nal_ref_idc` of 0 for a
  parameter set (`NalRefIdc`), a VVC VPS's `vps_ptl_max_tid` past its
  `vps_max_sublayers_minus1` (`PtlMaxTid`), and an SPS of profile 135
  that ends before its chroma format (`RecordError::Truncated`). VVC's AUD,
  EOS, EOB and filler units, of no decoding meaning, are left out and said
  so (`Vvcc::dropped_units`), and an HEVC `min_spatial_segmentation_idc`
  of 4096 written as none is said so too (`Hvcc::segmentation_dropped`).
  `UnitKind::Dci` and `UnitKind::PrefixAps` name the new kinds.
  `Avcc::units`, `Hvcc::units` and `Vvcc::units` yield the units a record
  holds, in its order, and `Vvcc::adaptation_parameter_sets` its APSs; none
  of them allocates. `Avcc::set_of`, `Hvcc::set_of`
  and `Vvcc::set_of` say which parameter set a unit is — its kind and
  identifier, a `SetRef` — and `Avcc::named_by`, `Hvcc::named_by` and
  `Vvcc::named_by` which one it names: a slice's or a picture header's
  PPS, a PPS's SPS, an SPS's VPS, each identifier read in place before any
  field that depends on another parameter set, emulation prevention
  dropped, nothing allocated; a unit that breaks before its name is
  `Unreadable` (Claude's review of 9672356, 25). Every set of a record is
  read so far (the Codex final review of bebd091): one that ends before its
  identifiers is refused (`RecordError::Unidentified`), as are two contents
  of one identifier, or of one APS's type and identifier
  (`RecordError::Conflicting`), and a set that names one the configuration
  does not hold (`RecordError::Unresolved`); a unit repeated whole is
  taken, and nothing deeper is checked. `Avcc::sei_dropped` and
  `Vvcc::holds_sei` say of an SEI unit that a decoder is handed from no
  part of the record, and `Hvcc::holds_sei` of one that FFmpeg's hands back
  with every picture (the Codex final review of 8d58d67). `Hvcc::sei_repeated`
  says whether its prefix SEI holds a message FFmpeg 9.0.2's decoder hands
  with every picture from a record and once, or never, from a stream — user
  data unregistered and the 3D reference displays information — its
  messages read as that decoder reads them, up to the first it refuses (the
  Codex final review of 8fbd3e0, 302). `record::read`
  reads a record that is there already, of any of the three codecs: the
  size of its packets' lengths and its units, in order, where they lie;
  `None` of one a unit of which does not lie in it.
- **`nal::sets`: which parameter sets a decoder holds at each packet** (the
  Codex final review of bebd091, findit-studio/mediaio#94). `HeldSets` is
  the state a writer of H.264, HEVC or VVC keeps of a track: by the rules
  of FFmpeg's decoders, which sets and APSs one that reads the file from
  its start holds, and one that starts at this random access point, under a
  description that every reader is handed, that only one reading on is, or
  that none is (`Route`, `Readers`). `judge` answers a packet with what it
  may be written as — its length, the record's APSs to copy before it,
  whether a decoder that starts there lacks a set or an APS, or may, and
  whether its picture may read one that was refused before it
  (`Judgment`) — or why it may not be
  (`Refusal`: `Changed`, `Unheld`, `Held`); `written` and `refused` take
  what became of it. It performs no I/O, holds no set's bytes but 128 bits
  of each (SipHash-2-4), is of one size, some 27 KB, and allocates nothing.
  A `Packet` says how it holds its units (`Framing`): behind start codes, to
  be rewritten, or behind lengths, to be written as it is, whose sets stay
  in the file and are judged by what its source's own decoder has read (the
  Codex final review of 8d58d67, 202). `HeldSets::unknown` is the state of a
  track whose record is not known, of which nothing is judged
  (`HeldSets::unjudged`, `HeldSets::forget`) but that gap.
  Each decoder's description holds the size of the lengths it reads a
  sample's units behind, which `HeldSets::new` and `Brought::Record` take of
  the record, and an HEVC record's SEI, which FFmpeg's decoder hands beside
  the pictures (`SetCodec::is_handed`): a packet behind other lengths than
  the decoder from the start reads is refused (`Refusal::LengthSize`), and a
  point whose decoder opened with other lengths is said (the Codex final
  review of 8fbd3e0, 301), and the first picture after a record a packet
  brought, where the decoder that starts there opened with other SEI and the
  packet holds not the same in band: the one from the start is handed that
  record's user data beside that picture alone (the Codex final review of
  5477665, 402). The gap is not said where the refused
  pictures' unit headers show no picture after them reads one: H.264's of
  `nal_ref_idc` 0, and leading pictures before a trailing or an IRAP one
  (303). `RefusedPictures`, 48 bytes, keeps that gap alone for a track whose
  file holds no record of it (309); a packet of such a track is looked at
  only while a refused picture is outstanding (406).
  `RecordSei`, 4 bytes, follows what FFmpeg 9.0.2's decoder gives each
  picture of the mastering display and the content light level an HEVC
  record opens the stream with: it keeps each stated in band for the coded
  video sequence, and hands the record's beside every picture that has none,
  so that a sequence that does not state one the record does — a clip
  without HDR10 joined after one with it — reads as though it did. `after`
  says of each packet whether its picture is the first so handed (the Codex
  final review of 5477665, 405).
- **`nal::annexb`**: `units` splits an Annex B stream into its NAL units
  as libavformat's splitter does (`nal_parse_units`), and
  `length_prefixed_len` and `write_length_prefixed` rewrite them behind
  four-byte lengths in two passes — the size, then the bytes into room of
  that size — allocating nothing. `prefixed_units` splits a packet whose
  units lie behind lengths of one to four bytes.
- **`nal::scan`**: `start_codes`, the search for every `00 00 01` of a
  run of bytes, and `find_start_code`, the first of them. Beside the
  scalar kernel, the reference, a vector kernel in plain, safe Rust — the
  crate still forbids `unsafe` — written as loops with no branch over a
  step of sixty-four places, which the compiler makes sixteen-byte
  compares of on the target's own baseline: NEON on little-endian
  `aarch64`, SSE2 on `x86_64`. The search runs it there, chosen by the
  target's features as the build is made, and the scalar kernel on every
  other target, where the same loops would read every byte. A step keeps
  every code it holds, so a stream is read once however many units it
  holds. Both kernels are compiled and held equal on every target, at
  every length and alignment and at every density of codes;
  `benches/nal.rs` measures the gain, and a build made with
  `--cfg mediaspine_force_scalar` runs the scalar kernel on every target.
  `annexb::units` runs by it; `NalStream`'s own reading is as it was.

### Changed

- **BREAKING: smol-bytes 0.2 / mediaframe 0.13.** The `mediaframe` this
  crate re-exports (`cfa`, `color`, `frame`, `demuxer`'s
  `TrackDisposition`) and whose types its vocabulary carries is 0.13, and
  its public `smol-bytes` is 0.2, so a caller holding a `mediaframe` 0.12
  or `smol-bytes` 0.1 value no longer type-checks against this release.
  This is why the release is 0.2.0 rather than 0.1.2.
- `KeptReason::MaybeField` names, after a sequence parameter set that lets
  fields in, a slice the reading cannot read for its field, where it named
  every picture of `nal_ref_idc` 0.
- The reference picture and the intra slice an H.264 reading awaits are
  counted only where FFmpeg decodes them — a picture it starts or joins at
  a slice before any unit it may stop at under `AV_EF_EXPLODE`, a slice it
  refuses none — under every sequence parameter set, and the reference
  picture is awaited again after a picture at which the decoder may set its
  context up again, which flushes it (`KeptReason::AwaitingReference`).
- An H.264 sequence parameter set's id is read as FFmpeg's
  `get_ue_golomb_31` reads it, 31 among the ids FFmpeg takes.
- An H.264 slice of a picture parameter set that carries redundant counts
  is read on to its `redundant_pic_cnt`, as FFmpeg reads it, where every
  such slice was one the reading could not read: a primary picture's
  slice is counted, and a redundant one, which FFmpeg discards, is no
  reference picture, no intra slice and no field. A packet of redundant
  slices alone is marked whatever their `nal_ref_idc`, but where a first
  field may wait at it, or an IDR slice keeps it.
- A slice FFmpeg refuses in its header — one naming a picture parameter
  set it does not hold, among them — makes no picture, and its
  `nal_ref_idc` counts for nothing, as a discarded redundant slice's: a
  packet of such slices, or of discarded ones, alone is marked, no rule of
  a picture holding it (`KeptReason::Referenced`, `AwaitingReference`,
  `AwaitingIntraSlice`, `IntraOnly`, `FrameNumGaps`, `ReorderUnfixed`, and
  before any sequence parameter set `MaybeField`), but where a first field
  may wait at it, or an IDR unit keeps it.
- The reference picture is awaited again at an IDR unit, which FFmpeg
  resets at whatever it makes of the slice, and after a packet not read
  whole that may hold one, or a start that may set the decoder's context
  up again (`KeptReason::AwaitingReference`); and a packet of slices that
  start no picture is kept while a first field may wait, which FFmpeg ends
  again at it (`KeptReason::PendingField`).

## [0.1.1] - 2026-10-23

### Added

- **`nal`: what an H.264 or HEVC packet's NAL units say about its
  picture.** `NalStream` reads each of a track's packets (`read`) and
  answers `Verdict::Disposable` only where the bitstream proves that
  nothing references the packet's picture and nothing beside it is needed
  later:
  - H.264: at least one slice, every slice of `nal_ref_idc` 0, none an
    IDR, and nothing beside them but access unit delimiters, filler data
    and SEI units of picture timing and filler payload alone — and only
    while every sequence parameter set FFmpeg's decoder may read codes
    frames only (`frame_mbs_only_flag` 1), since FFmpeg joins a frame's two
    fields across packets, lets `frame_num` jump nowhere
    (`gaps_in_frame_num_value_allowed_flag` 0) and fixes the reorder depth
    (`bitstream_restriction_flag`, a `max_num_reorder_frames` of 15 at
    most), in each of the three readings it may adopt of one: before one is
    read, and from the first that does not, nothing is marked
    (`frames_only` says whether fields are let in). Not a picture of intra
    slices alone, at which FFmpeg's frame threads reset the film grain
    seed's offset; and, since the opening or the last seek, only after a
    reference picture the decoder decodes and, for a picture holding an
    intra slice, a kept packet holding one;
  - HEVC: every slice a sub-layer non-reference type FFmpeg decodes
    (TRAIL_N, TSA_N, STSA_N, RADL_N, RASL_N) of layer 0 at the highest
    temporal sub-layer, learned from every SPS and VPS FFmpeg's splitter
    may read and from the record's `numTemporalLayers`, and nothing beside
    them but delimiters, filler data and SEI units of filler payload alone;
    not in the first packet after the opening, a seek or an end of
    sequence, which takes up FFmpeg's `eos`, while a recovery point (of
    any layer) may be pending, or while SEI state or a Dolby Vision RPU
    may be pending for the next picture decoded — left by an earlier
    packet, or by a configuration record: the one the decoder opens with,
    which a decoder opened afresh at a seek reads again, and one a packet
    carries, read before it. A packet that follows an HEVC record leaves
    pending whatever was pending before it, since a record that fails
    returns before the decoder reads its packet.
    Unlike FFmpeg's own `AVDISCARD_NONREF`, which skips sub-layer
    non-reference pictures at every sub-layer, it never marks one a higher
    sub-layer may reference.

  Parameter sets are learned from every packet a decoder reads, one the
  reading cannot frame included: that one in every framing a decoder may
  read it in. It reads plaintext only: a caller feeds it no encrypted
  payload, and none of the track's packets after one.

  The framing is FFmpeg's decoder's own state — whether lengths are read,
  and their size, kept apart — moved where FFmpeg moves it: by the
  configuration record at the opening (`new`) and mid-stream
  (`reconfigure`, and `read_with_record`, which takes a packet's record
  as the decoder takes it), by an H.264 packet that is an `avcC`, and by
  H.264's four-byte probe; a packet that moves it is kept. A seek after the
  framing moved (`seeked`), an `avcC` whose reading turns on whether a
  parameter set decodes, and a mid-stream `hvcC` of other than two-byte
  lengths leave the framing unknown, and nothing is marked. `LengthSize`
  is one to four bytes, as FFmpeg reads them.

  Anything else keeps the packet, with the reason (`KeptReason`): a
  reference or random-access picture, a parameter set, an SEI unit of any
  other message, or an end, an extension's NAL unit, a picture below the
  highest sub-layer or before any SPS, an H.264 picture that may be a
  field, where `frame_num` may jump or the reorder depth is not fixed, of
  intra slices alone, or before the reference picture or the intra slice
  it awaits; an HEVC packet a sequence may start at, or a picture while a
  recovery point or what an earlier packet left may be pending; a packet
  that does not parse — a length-framed unit holding a start code among
  them — a configuration record, a switch of framing, and a framing
  unknown or unset. `NalCodec` names the two codecs read; every other
  codec is unclassified.

### Changed

- **`PacketFlags::DISPOSABLE` is the container's mark or the
  bitstream's**: nothing references this picture. Its contract is
  unchanged — absent means unknown — and a demuxer that reads the
  bitstream sets it on more H.264 and HEVC packets than the container
  marks. Where a demuxer reads a track, the bitstream's verdict decides:
  the container's mark is cleared on every other verdict. Its promise is pixels: dropping a marked packet changes no later
  picture's pixels, and promises nothing of a later frame's best-effort
  timestamp, which a decoder may guess from every frame before; a frame's
  own pts is the exact one. A container's bitstream is read for it only
  where the caller declares its demuxer's inputs plaintext: by default the
  raw `h264` and `hevc` streams alone are read, since FFmpeg cannot prove a
  container's payload plaintext — an MP4 track under OMA DRM 2's PDCF
  reaches the demuxer as ciphertext with nothing to say so. The
  declaration is the caller's assertion, and its risk; inside a declared
  demuxer every encryption signal FFmpeg gives still ends a reading. The
  container's own mark reaches a packet only on a track libavformat does
  not parse as it reads: never on an H.264 track of MP4.

## [0.1.0] - 2026-10-16

### Added

- **The shared vocabulary of the mediaio family**, carved out of
  `mediadecode` 0.18 unchanged but for one name: `frame`, `packet`
  (`PacketFlags` with `DISPOSABLE`), `subtitle`, `rhythm`, the demuxer's
  types with `DemuxAdapter`, the adapter traits, the resampler face, and
  the `pixel_format`, `color` and `cfa` re-exports from `mediaframe`.
  `mediadecode` re-exports all of it under its old paths.
- **`Received::Produced`**, the answer that delivers output — a frame
  from a decoder or a resampler, a packet from an encoder. It was
  `Received::Frame` in `mediadecode`.
- **`hdr`**: `MasteringDisplay` and `ContentLightLevel`, lifted from
  `mediadecode-ffmpeg`'s extras so a write backend can take them too.
- **`track::TrackDescription`**: what a muxer needs to open one output
  track — the timebase, the codec and its parameters (`TrackParams`),
  optional extradata and the backend's side data, and the portable
  track metadata the read side states: the declared language, and for
  an attachment track its file (`AttachedFile` — the payload the
  demuxer delivered, its filename and MIME type). An attachment track
  carries exactly one file, by construction: `TrackDescription::attachment`
  takes one, and `TrackDescription::new` refuses an attachment's
  parameters by name (`AttachmentWithoutFile`).
- **`TrackDescription::from_track_info`**: the lossless conversion
  from a demuxed `TrackInfo` and the payload delivered for it, for a
  remux. It **borrows** the row, so a remux describes each track from
  the handle `Demuxer::tracks` hands out and the session keeps its rows;
  the portable fields are copied explicitly. What only the read side
  states (the library's duration, the backend's extras) stays on the
  row. A row that does not fit — an attachment without its payload, a
  payload for another kind, an attachment's identity claimed by another
  kind — is refused by name, the row's kind named and the payload and
  side data handed back (`TrackMismatch`, `MismatchReason`).
- **`TrackParams::duplicate`**: a field-by-field copy of a track's
  parameters, by name — the message-carrier law keeps `Clone` off the
  type, and a consumer that needs parameters of its own spells the copy
  out.
- **`DemuxAdapter::Text` is `Clone`**: a copy of `&'static str` or a
  refcount bump of a shared string, how the conversion takes a row's
  text from a row it borrows.
- `no_std` with no allocator required; `alloc`, `std`, `serde`,
  `arbitrary` and `quickcheck` as in `mediadecode`.
