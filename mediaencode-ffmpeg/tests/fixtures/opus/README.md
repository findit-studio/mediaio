# `libopus-312.mkv`

Opus from libopus in Matroska, for law O21 of `tests/goat_ogg.rs`: its
encoder's pre-skip is 312 samples (6.5 ms), which Matroska's
milliseconds cannot state, so FFmpeg's reader hands the first packet
over at -7 ms with skip-samples side data of 312, and each later one at
the millisecond nearest `-312 + 960 n` samples (14 ms, 34 ms, …). CI's
FFmpeg is built without libopus, hence a committed file.

Made with FFmpeg 9.0.2 and libopus 1.6.1:

```sh
ffmpeg -f lavfi -i "sine=frequency=440:sample_rate=48000:duration=0.4" \
  -c:a libopus -b:a 32k -fflags +bitexact -flags:a +bitexact libopus-312.mkv
```

2433 bytes, SHA-256
`0716dc773da744a16d49082299f622344ad04995455452a0014ed721fe24ad7f`.
