# The channel-layout fixtures of `tests/layout_files.rs`

Nine files of one sound track each — 48 samples of 16-bit PCM at 48 kHz
— for three kinds of layout that real writers produce and that FFmpeg's
named layouts in their own order do not reach
(`layout_agreement`, findit-studio/mediaio#93):

| file | what libavformat reads of its track | the kind |
|---|---|---|
| `fl-fr-tc.wav` | native, `FL+FR+TC` (mask `0x803`), "3 channels (FL+FR+TC)" | a mask with no name, from a WAV's channel mask |
| `fl-fr-tc.mov` | the same | the same mask, from a MOV's `chan` atom |
| `fc-lfe.wav` | native, `FC+LFE` (mask `0xC`), "2 channels (FC+LFE)" | a mask with no name |
| `quad-side-tops.wav` | native, `FL+FR+SL+SR+TFL+TFR` (mask `0x5603`), "6 channels (FL+FR+SL+SR+TFL+TFR)" | a mask with no name |
| `stereo.mov` | native, `stereo` | a named layout, the control for `fr-fl.mov` |
| `3.0.wav` | native, `3.0` (`FL+FR+FC`) | a named layout, the control for `fc-fl-fr.mov` and for `fl-fr-tc.*` |
| `fr-fl.mov` | custom, `FR` then `FL`, "2 channels (FR+FL)" | stereo's speakers the other way round |
| `fc-fl-fr.mov` | custom, `FC`, `FL`, `FR`, "3 channels (FC+FL+FR)" | `3.0`'s speakers in another order |
| `fc-fc.mov` | custom, `FC` then `FC`, "2 channels (FC+FC)" | dual mono: one speaker at two positions, which no mask can state |

Made with FFmpeg 9.0.2's tool, its `sine` source spread over the layout
asked for and written by its own WAV and MOV muxers:

```sh
sh make.sh
```

The output is deterministic: two runs write the same bytes.

| file | bytes | SHA-256 |
|---|---|---|
| `3.0.wav` | 356 | `e5ae5501077efef0f885ebe658dbfdeefd5d8b0e0792aad04a9fc1af8a076451` |
| `fc-lfe.wav` | 260 | `e8a37fb21bd9019a754b5e613cc5e02b81289ed77dc56e35bb547f32cd6f4c09` |
| `fl-fr-tc.wav` | 356 | `743272600e4418eb0d65a8d23d2e6321d043f16365e7edf6aa698c3afbe85d30` |
| `quad-side-tops.wav` | 644 | `575764a9ff55c17141bcd707a9bd6cc2f9c84de2d02287abe1d16683db878205` |
| `fc-fc.mov` | 885 | `c89aad1ddec5adc657e8291dd352a2b8fd2c602fee9b5792fb5f8087350e9df8` |
| `fc-fl-fr.mov` | 1037 | `9e81daca1a8640c639df44a8c121818b4c6a02337040eec1c85c56f565cf7b5e` |
| `fl-fr-tc.mov` | 977 | `de175fbd3f628e05738b4e2b261383c9b05dd9545eb66636dc2b3c8d3635df4f` |
| `fr-fl.mov` | 885 | `a2d4a402b17b97d1d91c883ef225a2675448f02c5a116b43f0da512f0250f5f4` |
| `stereo.mov` | 845 | `890f4d97bf9686ca0f3b16ce5ae687477a10d87d3a009e1e99bb9002f840c011` |

The test writes down the order and the channels of each and holds
libavformat's own reading of the file to them before it asks the crate
anything.
