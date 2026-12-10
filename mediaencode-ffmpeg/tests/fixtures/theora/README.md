# The Theora fixture of the goat_ogg laws

`theora-12f.ogv` is Theora as libtheora writes it, for law O18 of
`tests/goat_ogg.rs` (findit-studio/mediaio#97): the FFmpeg that CI builds has
Theora's decoder and Ogg's demuxer but no Theora encoder, so the stream
is made here once and committed (5174 bytes).

- 12 frames, 64x48, 4:2:0, at 24000/1001, quality 32;
- a keyframe forced every 4th frame (frames 0, 4 and 8), the granule
  shift 6;
- the identification header alone on the first page, the comment and
  setup headers on the second, and each frame's packet on a page of its
  own, so every frame's granule position is on disk;
- the comment header is libtheora's vendor string alone.

It was made by `make_theora.c`, beside this file, built against
**libtheora 1.2.0** and **libogg 1.3.6** (Homebrew's `theora` and
`libogg`, macOS arm64):

```sh
cc -O2 -Wall -o make_theora make_theora.c $(pkg-config --cflags --libs theoraenc ogg)
./make_theora theora-12f.ogv
shasum -a 256 theora-12f.ogv
# e68add0d623a6bd85e1e156cc5e73986040c95d6cce5817f7998fd810eb10466  theora-12f.ogv
```

The output is deterministic: two runs write the same bytes.
