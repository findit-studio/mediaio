# Changelog

All notable changes to the [`mediaio-ffmpeg`](https://crates.io/crates/mediaio-ffmpeg)
crate are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this crate adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
The FFmpeg-dependent crates — `mediaio-ffmpeg`, `mediadecode-ffmpeg`,
`mediaencode-ffmpeg` and `mediaio` — release in lockstep; every other
crate moves only when it changes.

## [0.22.0] - unreleased

### Added

- **A packet, and a stream's extradata, written in place** (for the
  muxer's own configuration records and length-prefixed packets,
  findit-studio/mediaio#94). `InPlace` is a length and a writer of exactly
  that many bytes. `OutputPacket::VideoWritten` builds the one packet
  libavformat is handed at the payload's stated size — `av_new_packet`
  once, its body zeroed, then written by the caller's writer where it
  lies, the packet's own payload never copied — and, where it names one,
  writes the packet's entry of new extradata the same way, in that
  entry's place; every other entry, the times and the flags go as the
  copy road's. `check_packet_build_written` judges such a packet before
  anything is allocated, as `check_packet_build` judges a copy.
  `Output::write_stream_extradata` replaces a stream's extradata, while
  the context is being built (`OutputCall::StreamExtradata`), with bytes
  written in place into the one padded allocation libavutil makes of
  them: a refused allocation is `Ffmpeg(ENOMEM)` and the stream holds
  what it held. A writer that does not fill its room is answered
  `Ffmpeg(Bug)`, the packet never built, the stream untouched.
  `StreamSpec::without_extradata` adds a stream with none, for the caller
  that writes it so, and `Output::stream_codec_stated` answers the stream's
  parameters with the extradata its caller stated in place of the form the
  stream holds: libavformat never holds the configuration a record is made
  of. `add_stream` allocates a stream's extradata once, as the stream's,
  where it copied the ticket's twice, and once more where its caller
  replaced it. `StreamCodec::into_extradata` hands back what it holds.
- **The tap on the write crossing** (hidden, for the muxer's write audit,
  findit-studio/mediaio#95): `writer_guard::SinkTap`, handed every run of
  bytes the caller's sink takes, at libavformat's offset, in the order the
  sink takes them — on the one road R27's latch leaves standing, a write
  answered `Ok(n)` with `0 < n ≤ len`, and with those `n` bytes alone —
  and told once when a seek leaves libavformat's absolute offsets
  (`SinkTap::lost`). `Output::set_tap` sets one, while the context is
  being built and once (`OutputCall::Tap`); `Output::with_tap` lends it
  back as its own type for a closure's extent, refusing by name a tap
  that panicked (`OutputError::TapPanicked`), none set
  (`OutputError::NoTap`) and one of another type
  (`OutputError::TapMismatch`). The tap runs under a `catch_unwind` of its
  own inside libavformat's callback: a tap that panics is not called
  again, and the sink's write stands. The tap's lock, its box and the slot
  the guard shares stay private, and the road allocates nothing. With
  `test-support`, `Output::set_write_plant` changes the bytes libavformat
  hands the sink, in place and keeping their length, before the sink and
  the tap see them, and `Output::set_write_hook` runs a closure around
  libavformat's take of each packet, after the packet is built.
- **`hdr_metadata`** (hidden, for the muxer): `check_hdr10_plus` and
  `check_smpte2094_app5` hold an HDR10+ or SMPTE ST 2094 APP5 side-data
  entry — libavutil's struct, not bytes — to everything Matroska's writer
  and libavutil's serializer assume of it, and to what the reader takes:
  the linked libavutil's struct size, asked of its allocator once and
  required to be the `repr(C)` mirror's (ffmpeg-sys-next 9.0.1 binds no
  part of `libavutil/hdr_dynamic_metadata.h`), every count within its
  array, every denominator nonzero, no overflow in C's `int`, every value
  within its bits and a whole number of its unit, every flag 0 or 1, and
  the writer's and the reader's syntaxes in agreement
  (`HdrMetadataError`) — allocating nothing, as a muxer's judgment of a
  packet before its refusals requires: `LinkedSizes::resolve` asks the
  linked struct sizes once, and `check_hdr10_plus_sized` and
  `check_smpte2094_app5_sized` judge against them, calling into no
  library. `hdr10_plus_from_t35` and
  `smpte2094_app5_from_t35` answer the struct libavutil parses from a
  T.35 payload, as a demuxer delivers it.
- `CodecId::media_type`: the media type libavcodec's descriptor gives a
  codec, as the integer it stores, or `None` where the build has no
  descriptor for the id.

- **The write crossing**: `output::Output`, libavformat's muxing
  context owned in Rust over a caller's `Write + Seek`, for
  `mediaencode-ffmpeg`'s muxer. It takes no pointer from a caller, so
  nothing in it is `unsafe`; `contracts` gains "Writing a container" and
  "`AVOutputFormat`" for what it keeps with libavformat: the context
  freed before its I/O context, the call order kept at run time
  (`OutputError::OutOfOrder`), packets copied in on the copy road,
  parameters rebuilt from a `CodecTicket`, ids crossing as integers.
- **`writer_guard::GuardedWriter`**: a caller's sink behind the reader
  guard's panic latch. A panic inside it becomes a latched I/O error,
  named by the context (`OutputError::SinkPanic`), and a sink that
  panicked is never called again.
- Both guards reduce an error the stream returns to its OS code or its
  kind inside their `catch_unwind`, dropping its payload there:
  ffmpeg-next drops a returned error inside its `extern "C"` callback,
  where a payload whose `Drop` panics aborted the process. That panic is
  now latched and named like any other.
- A write the sink fails is named the sink's at the call that met it
  (`OutputError::SinkWrite`): the I/O context keeps it and writes nothing
  after it, and every `Output` call that reached libavformat — the header,
  a packet, the trailer — reads it there once libavformat returns, after
  a panic and a failed seek and before libavformat's own error. The
  header answers success over a write its own last flush failed, and a
  packet and the trailer answer it as libavformat's code; both are now
  the sink's. `Output::into_sink` reads it once more after the last
  flush, so it hands the sink back only when every byte reached it,
  whatever the sink's own flush answers — before the trailer it frees the
  context as dropping it does and hands back a container without its
  trailer; after a call that failed, never (below).
- **`Output::audio_frame_samples` (R24).** The samples libavcodec counts
  of an audio packet of a size on a stream (`av_get_audio_frame_duration2`),
  which libavformat adds to its count of the stream's next decode time —
  the muxer's mirror of that count.
- **A call that failed ends the output failed (R20–R22).** Every call
  that reached libavformat, or libavutil on what the context holds, and
  failed — a stream half added, a chapter its array did not take, the
  header, a packet's write, the trailer — leaves the context
  `OutputPhase::Failed`, `Finished` set on a trailer's success alone:
  libavformat's error kept, every later call refused by name before
  libavformat is reached (`OutputError::FailedEarlier`, new), and the
  teardown closed — the guard shut before the muxer's `deinit`, what the
  I/O context buffers discarded, no flush asked of it or of the sink.
  `Output::into_sink` then drops the sink and answers the error kept, the
  sink's fault first (`OutputCall::IntoSink`, new), never `Ok`; dropping
  a context still being built asks nothing of the sink.
  `Output::abandon` (new) ends an output as a failed call does, for a
  caller whose own judgment ends it — a trailer it refuses by name.
- **A sink that failed a write is not called again (R27).** The writer
  guard latches every failed write but an interrupted one — one that
  takes no byte of a buffer of some, or more than it was handed, among
  them — and every failed flush, and refuses every later write, seek and
  flush without reaching the sink: `avio_seek` seeks after the flush it
  failed, and `avio_size` asks the size, inside the same call.
- `Output::guessed_audio_duration`: the duration libavformat gives an
  audio packet that states none (`guess_pkt_duration`), of the stream's
  parameters and the packet's size, for a muxer that counts durations as
  libavformat hands them.
- `Output::set_write_btrt`: the MOV family's `write_btrt` option, set
  while the context is being built (`OutputCall::MuxerOption`, new).
- `OutputPacket::AudioFramed`: an audio packet behind a header its caller
  made, the two copied into the one packet built — MPEG-TS's raw AAC,
  which `mediaencode-ffmpeg`'s muxer frames in ADTS itself.
- A seek the sink fails is kept by the writer guard
  (`writer_guard::SeekRecord`, the third handle `GuardedWriter::new`
  answers), which libavformat does not do: a muxer going back to patch
  its header may ignore the answer and write on. The guard writes and
  seeks nothing after it, and every `Output` call that reached
  libavformat — the header, a packet, the trailer, `into_sink` — names
  it once libavformat returns, whatever libavformat answered
  (`OutputError::SinkSeek`), after a panic and before libavformat's own
  error.
- `CodecId::mime_type` — the descriptor's first MIME type — and the
  `PNG`, `BMP`, `TTF`, `OTF` and `TEXT` ids.
- What libavformat's packet path reads of a stream, for a muxer that
  keeps each packet from a rule libavformat would apply only after
  taking it: `Output::stream_codec` answers a stream's `StreamCodec` — its
  codec, video delay, sample rate, channels, frame size, the samples its
  codec fixes in each frame, block alignment, initial padding, profile,
  codec tag, format, bits per coded sample and extradata — once `add_stream` made it; `Output::shifts_early_times`
  whether libavformat moves every stream's times for an early first one;
  `Output::position` the bytes written so far, the header's size once it
  is written;
  and `Output::set_automatic_filters` turns its automatic bitstream
  filters on or off — on by default, as libavformat's own — so that a
  caller who wants every packet to reach the muxer as handed over can
  have it (`OutputCall::AutomaticFilters`).
- `CodecId::intra_only` — whether libavformat takes every packet of the
  codec for a key frame — and `CodecId::bits_per_sample`, with the
  `LCEVC`, `EVC`, `APV`, `WAVPACK`, `TRUEHD` and `TTML` ids; the
  big-endian `PCM_S24BE`, `PCM_S32BE`, `PCM_F32BE` and `PCM_F64BE`, and
  `ATRAC3`, `COOK`, `RA_288`, `SIPR`, `RV10`, `RV20` and `RV30`.
- `extras::packet_side_data_name`: libavcodec's name for a packet
  side-data type, asked as the integer it is on the wire, or `None`
  where this build names no such type.
- `CodecTicket::with_sample_aspect_ratio` (hidden): the ticket of another
  sample aspect ratio — for the FFmpeg demuxer's rows, libavformat's own
  guess of the stream's (`av_guess_sample_aspect_ratio`).
- `ffi::pix_fmt_sampling`: what libavutil's descriptor of a pixel format
  states of its sampling (`ffi::PixFmtSampling`) — its chroma planes'
  subsampling and its first component's depth — or `None` where it keeps
  no descriptor for the integer asked, any integer a valid question
  (`av_pix_fmt_desc_get`).
- **`CodecTicket::content_key`: whether the stream declared a content
  key**, with the builder `CodecTicket::with_content_key`. The FFmpeg
  demuxer's rows state it where the stream's metadata holds `enc_key_id`
  — libavformat's name for a Matroska track's `ContentEncKeyID`, whose
  blocks it hands out as the file stores them, in packets nothing tells
  from clear ones. It says the stream names a key and not that a payload
  is ciphertext: a signed track, a track whose encryption is scoped to
  its `CodecPrivate` and a track with a tag of that name carry it with
  clear blocks. `CodecTicket::mirror` leaves it `false` and
  `CodecTicket::rebuild` does not read it; no muxer of this release
  reads it either.
- **`ticket::layout_agreement`: whether everything a track states of its
  channel layout is one layout** — the ticket's (`ChannelLayoutTicket`)
  and the portable `ChannelLayoutDescription`, both borrowed, answered as
  a `LayoutAgreement`: `Contradiction`, `BeyondCount` or `CountAlone`. It
  reads the structures (no order, native, ambisonic, custom), the 43
  closed names in FFmpeg's spelling and the family's, the rendering
  "N channels" and other text, and holds two layouts equal by
  `av_channel_layout_compare`'s rule; a part that makes no layout is a
  contradiction. It allocates nothing and renders nothing. The name table
  is pinned against `av_channel_layout_from_string` by the tests.

### Changed

- **BREAKING: smol-bytes 0.2 / mediaframe 0.13.** The text this crate
  hands out is `smol-bytes` 0.2's `Utf8Bytes` (`CodecId::name`,
  `ContainerFormat::new`, `lossy_text` and the rest), and the frames and
  vocabulary it converts are `mediaframe` 0.13's and `mediaspine` 0.2's.
  The FFmpeg crates release in lockstep, so `mediadecode-ffmpeg`,
  `mediaencode-ffmpeg` and `mediaio` are 0.22.0 as well.

## [0.21.0] - 2026-10-24

Released in lockstep with `mediadecode-ffmpeg` 0.21.0.

### Fixed

- **`try_clone_packet` copies a packet with no payload with none**, its
  properties and side data alone. `av_packet_ref` and
  `av_packet_make_writable` gave the copy of a side-data-only packet a
  buffer of padding and data with no size, which `avcodec_send_packet`
  refuses (`AVERROR(EINVAL)`, `libavcodec/decode.c` 742–743 in FFmpeg
  9.0.1) where it takes the source: `mediadecode-ffmpeg`'s hardware probe,
  which records such copies, replayed one into the next backend and failed
  it.

### Added

- **`options`: how a decoder decodes, beside what it may spend.**
  `DecoderOptions` carries libavcodec's three `AVDiscard` settings —
  `skip_frame`, `skip_loop_filter` and `skip_idct` — each a `Discard`,
  FFmpeg's seven values (`Nothing`, `Default`, `NonReference`,
  `Bidirectional`, `NonIntra`, `NonKey`, `All`), written and read as
  FFmpeg's option constants (`none` … `all`, any case on reading;
  `ParseDiscardError` for any other name). The defaults are libavcodec's.
  `DecoderLimits` stays what a decoder may spend; these are decode
  behaviour, and `mediadecode-ffmpeg` writes them into every video
  `AVCodecContext` a decoder opened with them opens, through each video
  decoder's open request (`VideoStreamDecoderOpen`, `VideoDecoderOpen`).
  Which levels a decoder reads is the decoder's: a level is a request,
  never a promise that no picture comes.

## [0.20.0] - 2026-10-23

### Changed

- **BREAKING: FFmpeg 9 is the floor, for this crate and every crate of the
  family built on it** — `mediadecode-ffmpeg`, `mediaencode-ffmpeg`, and
  `mediaio`'s `ffmpeg` feature. The build script refuses an FFmpeg older
  than 9 by name, before any of the family's code is compiled against it:
  it reads the linked release from `ffmpeg-sys-next`'s `links` metadata
  (`DEP_FFMPEG_FFMPEG_9_0`, which `ffmpeg-sys-next` sets from libavcodec
  63.1, FFmpeg 9.0's), names the release it found instead, and says where
  to point the build. This crate now depends on `ffmpeg-sys-next` directly
  for that metadata alone, enabling no feature of it.

### Added

- **`DemuxerName`: a demuxer the linked FFmpeg registers, by its whole
  name** — an `AVInputFormat.name` exactly as libavformat spells it, the
  comma list where FFmpeg registers one demuxer for a family
  (`mov,mp4,m4a,3gp,3g2,mj2`), never a word of it. It is made only from
  a name the linked libavformat registers (`DemuxerName::registered`, and
  `FromStr`), found with `av_demuxer_iterate`, and borrows libavformat's
  own static text. Any other name is refused by name with
  `UnregisteredDemuxer`, which gives the whole name to use where the
  refused one is a word of it. `ContainerFormat::is` tells whether a
  session's format is that demuxer.

## [0.19.0] - 2026-10-16

### Added

- **The FFmpeg base of the mediaio family**: the crossings between
  FFmpeg's memory and the `mediaspine` vocabulary, moved out of
  `mediadecode-ffmpeg` (which re-exports them): the carriers and their
  operations, packet and frame conversion, codec tickets and
  identifiers, containers, limits, the AVFrame crossing, the allocator
  judge, and the FFmpeg resampler behind `resample`, with `Ffmpeg` and
  its adapter impls.
- **The crossing's contract.** Every function whose soundness rests on
  something its caller proves — a pointer's liveness, an extent, a claim
  about who else can write a buffer, a geometry a frame must keep — is
  an `unsafe fn` with a `# Safety` section; what a consumer holds is safe
  to use without any of that.
- `ParametersError`, what the codec-parameter copies answer, and
  `CrossingError`, what the AVFrame allocators, `Frame::empty` and the
  resampler's `Resample` arm carry.
- `try_clone_packet`: a deep copy of a packet that checks both
  `av_packet_ref` and `av_packet_make_writable`.
- **No safe function reads the storage of an `ffmpeg_next` frame,
  packet or subtitle.** `ffmpeg_next`'s safe API builds objects whose
  bytes were never written — `frame::Video::new` and `frame::Audio::new`
  (`av_frame_get_buffer`), `Packet::new` and `Packet::grow` — so every
  conversion from one is an `unsafe fn` whose caller vouches for the new
  `contracts` section, "Every exported byte initialised", and for the
  object's own: `convert::video_frame_from`, `image_frame_from`,
  `audio_frame_from` and `subtitle_frame_from`, and the thirteen
  `boundary` packet conversions (`*_packet_from_ffmpeg`, `*_in`,
  `owned_*`, `attachment_packet_from_ffmpeg`). Their named refusals stay.
  A call without `unsafe` does not compile (`compile_fail,E0133`).
  `try_clone_packet` joins them: its `av_packet_ref` and
  `av_packet_make_writable` copy every payload byte of the packet they
  are given.
- **A custom channel map is refused unread on the borrowed road.**
  `convert::audio_frame_from` answers
  `ConvertError::UnverifiableChannelMap` for a frame whose layout is a
  custom map, before reading it: its contract does not ask for the map.
  A frame libavcodec produced converts through the raw entries, whose
  `# Safety` states the map's extent.
- **The allocator judge has one door.** `judge_buffer` is private, and
  the plumbing's `ffi::install_allocator_judge` installs it together
  with the `CallbackState` it reads, under a contract that states the
  state's lifetime, that its pointer must not be invalidated (no `Box`
  it came from may move afterwards), and the threads the callbacks may
  run on.
- **`contracts`**: what the `unsafe` crossings read through the
  pointers they are handed, stated once per FFmpeg object. Every
  publicly reachable `unsafe fn` names, in its own `# Safety`, each
  pointer it dereferences and links the section for its object; a
  wrapper forwards its worker's contract whole.
- **The raw extern declarations are crate-private.** `ffi::c_shims` is
  `pub(crate)`; what `mediadecode-ffmpeg` needs goes through two
  documented doors, the safe `ffi::find_decoder_raw` and
  `ffi::visit_hwframe_download_formats`.
- **The borrowed roads refuse what they cannot bound, before reading.**
  `convert::audio_frame_from` answers `ConvertError::NullFrame` for a
  null-backed frame before reading any field, and
  `convert::subtitle_frame_from` refuses a bitmap rect carrying a plane
  (`ConvertError::UnverifiableBitmap`): an `AVSubtitleRect` records no
  plane size, and `ffmpeg_next`'s safe `BitmapMut::set_height` moves
  the height alone. Bitmaps convert through the raw entries, whose
  caller vouches for the extent.
- **`ffi::visit_hwframe_download_formats` frees its list on unwind.**
  The list libavutil allocates is owned by a guard from the moment it
  exists, so a visitor that panics no longer leaks it; on an FFmpeg
  error there is no list, and nothing is freed.
- **A side-data type is admitted by the linked library's word.** The
  write side refused every type at or above the bindings'
  `AV_PKT_DATA_NB`, though the read side carries a type a newer library
  hands it as the integer it is. It now asks the library it runs
  against — `av_packet_side_data_name`, redeclared over a plain `c_int`
  so no enum is formed — and refuses only what that library does not
  name. `UnknownSideData` carries the type alone; its `limit` is gone,
  since the bindings' count is no longer the judge.
- **A subtitle rect's fields are read only under its own kind.** The
  subtitle worker reads a rect's `type` first and alone, then a text
  rect's `text`, an ASS rect's `ass`, or a bitmap rect's plane, palette
  and geometry — never a field of another kind, which a producer need
  not have written. The `AVSubtitle` contract says so.
- **A decoder is handed a buffer by reference only where the library
  vouches for its padding.** libavcodec reads
  `AV_INPUT_BUFFER_PADDING_SIZE` bytes past every payload, and only a
  packet libavformat delivered — a demuxed packet, a stream's parked
  picture — comes with padding libavformat answers for. A caller's packet
  converted on the view lane claims nothing past its payload, whatever
  its buffer holds there — the claim is the provenance's
  (`PayloadProvenance`), never the buffer's — and its send copies it into
  a fresh allocation with the padding zeroed.
  The `AVPacket` contract states the padding clause for every road that
  hands a packet to libavcodec: the padding is zeroed or libavformat's
  own, and neither it nor the payload is written while the decoder may
  read them.
- `boundary::write_md_flags` is a safe fn: it writes one field of the
  `AVPacket` an `ffmpeg_next::Packet` keeps inline.
- A `test-support` feature (off by default): the fault-subprocess
  harness, the allocation cap and the callback-state hooks.
