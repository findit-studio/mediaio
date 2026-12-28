# Changelog

All notable changes to the [`mediaio`](https://crates.io/crates/mediaio)
crate are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this crate adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
The FFmpeg-dependent crates — `mediaio-ffmpeg`, `mediadecode-ffmpeg`,
`mediaencode-ffmpeg` and `mediaio` — release in lockstep; every other
crate moves only when it changes.

## [Unreleased]

## [0.23.0] - 2026-12-28

### Changed

- **BREAKING: `packvec` 0.3 / `mediaframe` 0.15.** Every member this
  crate re-exports moves with them: `spine` is `mediaspine` 0.3, `decode`
  and `encode` are `mediadecode` and `mediaencode` 0.21, `timeline` is
  `mediaio-timeline` 0.6, the `ffmpeg` adapters are 0.23, and `frame` is
  `mediaframe` 0.15. No source line or MSRV (`1.100.0`) changes.

## [0.22.0] - 2026-12-25

### Added

- **The `ffmpeg` feature's write adapter is `mediaencode-ffmpeg` 0.22.0,
  with the FFmpeg muxer** (`ffmpeg::encode`): open a container by name,
  refusals by name, a report of what a container drops, and packets by
  copy. `encode` is `mediaencode` 0.20.0, whose muxers refuse a packet
  presented before it is decoded (`MuxRefusal::PtsBeforeDts`,
  `check_presentation_order`). See their changelogs.

### Changed

- **BREAKING: packvec 0.2 / mediaframe 0.14 / MSRV 1.100.0.** Every
  member this crate re-exports moves with them: `spine` is `mediaspine`
  0.2, `decode` and `encode` are `mediadecode` and `mediaencode` 0.20,
  `timeline` is `mediaio-timeline` 0.5, the `ffmpeg` adapters are 0.22,
  `webcodecs` is `mediadecode-webcodecs` 0.20, `frame` is `mediaframe`
  0.14 (whose text is `packvec` 0.2's), and the workspace MSRV moves from
  Rust 1.95.0 to 1.100.0.

## [0.21.0] - 2026-10-24

### Changed

- **BREAKING: the `ffmpeg` feature's adapters are `mediaio-ffmpeg`,
  `mediadecode-ffmpeg` and `mediaencode-ffmpeg` 0.21.** `ffmpeg::decode`
  is `mediadecode-ffmpeg` 0.21: its hardware probe ends in
  `ProbeExhausted` (it was `AllBackendsFailed`), a backend whose download
  chooses a layout a `Frame` cannot carry is unfit for the stream rather
  than failed, a hardware decoder that libavcodec's `ENOMEM` leaves unsure
  whether it took a packet ends with `Error::AmbiguousSend`, handing back
  what it may not have taken, and the video decoders take `DecoderOptions`
  through open requests. See its changelog. The default, pure-Rust build
  is untouched.

## [0.20.0] - 2026-10-23

### Changed

- **BREAKING: the `ffmpeg` feature needs FFmpeg 9 or newer.** Its adapters
  are `mediaio-ffmpeg`, `mediadecode-ffmpeg` and `mediaencode-ffmpeg`
  0.20, whose base refuses an older FFmpeg by name in its build script. The
  default, pure-Rust build is untouched.
- **BREAKING: `timeline` is `mediaio-timeline` 0.4** (`mediaio::timeline`):
  markers, on the timeline too; `otio::from_otio`; other readers' own
  metadata (`ReaderMetadata`); and an OpenTimelineIO export that now carries
  the exact-readback metadata and spells every number so OpenTimelineIO
  0.17's reader reads it exactly.

## [0.19.0] - 2026-10-16

### Added

- **The family in one dependency.** Default features: `core`
  (`mediaspine`, as `mediaio::spine`), `decode` (`mediadecode`),
  `encode` (`mediaencode`), `timeline` (`mediaio-timeline`) — pure Rust,
  no FFmpeg. Opt-in: `ffmpeg` (the base and both FFmpeg adapters, under
  `mediaio::ffmpeg`), `webcodecs`, `time` (`mediatime`) and `frame`
  (`mediaframe`); `render` is reserved.
