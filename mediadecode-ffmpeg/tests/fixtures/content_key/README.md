# The content-key fixtures of `tests/content_key.rs`

Nine Matroska files and one Ogg, the same 240 samples of 24-bit mono PCM
at 48 kHz (720 bytes, sample *i* is 257 *i*) in every track, for the one
protection FFmpeg signals by stream and not by packet: a track's
`ContentEncKeyID`, which libavformat's Matroska demuxer exports as the
stream's `enc_key_id` metadata and which the demuxer's row carries on its
ticket (`CodecTicket::content_key`, findit-studio/mediaio#93).

| file | the track | its one block | `enc_key_id` |
|---|---|---|---|
| `clear.mka` | no `ContentEncodings` | the 720 bytes | none |
| `encrypted.mka` | an AES-128-CTR `ContentEncryption` over its blocks (`ContentEncodingScope` 1) | 729 bytes, as WebM stores an encrypted frame: the signal byte `01`, the 8-byte IV, the ciphertext | `EBESExQVFhcYGRobHB0eHw==` |
| `scope2.mka` | the same encryption over its `CodecPrivate` alone (`ContentEncodingScope` 2) | the 720 bytes, clear | the same |
| `signed.mka` | an encoding of the encryption type that encrypts nothing: `ContentEncAlgo` 0 with a key id, and the signature elements RFC 9559 lists as deprecated | the 720 bytes, clear | the same |
| `tag-only.mka` | no `ContentEncodings`; a tag named `ENC_KEY_ID` | the 720 bytes, clear | `tag-only`, under the name in capitals |

Five more hold the lookup to the track it is asked of and to the name it
is asked for. Each track is `clear.mka`'s, with no `ContentEncodings`:

| file | tracks | tags | which tracks declare a key |
|---|---|---|---|
| `first.mka` | two | `ENC_KEY_ID=first` on the first track | the first alone |
| `second.mka` | two | `ENC_KEY_ID=second` on the second track | the second alone |
| `global.mka` | two | `ENC_KEY_ID=global` on the file, on neither track | neither |
| `near.mka` | two | `ENC_KEY_ID_ALT=near` on the first track, `OLD_ENC_KEY_ID=near` on the second: a name that begins with the name, and one that ends with it | neither |
| `tagged.ogg` | one, the samples as FLAC | the Vorbis comment `enc_key_id=ogg`, which libavformat reads as the stream's, spelled as written | the one |

No encoder FFmpeg links writes a Matroska content encryption, and its
Matroska writer has none, so the first four are written element by
element by `make.py`, beside this file. `tag-only.mka` and the five of
the second table are `clear.mka` copied by the FFmpeg tool (`-c copy`,
its track mapped twice for the files of two, and encoded with FFmpeg's
own FLAC encoder for the Ogg), with the tags the tables name. The key is
`000102030405060708090a0b0c0d0e0f`, the key id
`101112131415161718191a1b1c1d1e1f`, the IV `0102030405060708`.

Made with Python 3, OpenSSL 4.1.0 and FFmpeg 9.0.2:

```sh
python3 make.py
```

The output is deterministic: two runs write the same bytes.

| file | bytes | SHA-256 |
|---|---|---|
| `clear.mka` | 865 | `4d9606bbb42a50975fa5e22105324cff624a047fe8aa0039fe8e645d36ebedbe` |
| `encrypted.mka` | 925 | `9dd3f775ebf277356fb7a428fa57e2341e6cffffa4d47911ab9ff4c1fedfb9cb` |
| `scope2.mka` | 940 | `2cdac5f73bcc6b10ac0dd19457b37713f599035534173a19969f7ad995096006` |
| `signed.mka` | 973 | `5beb5afb22ca989802382b8e6018c63a132dbd0a4eb0bdc2243ef1f51071bb2f` |
| `tag-only.mka` | 1202 | `72f49ed763477fe92308a27a8901cd9ae58229af8eb66b51435cc27b16777f35` |
| `first.mka` | 2068 | `fcec59269d035831b2cd2d3b8d7d1770b8a326f5c5675b9dbcabcaf51f2e1634` |
| `second.mka` | 2069 | `6197bff9856760c6832a173235407d87a7ed3964cf5d92d1ae93e21d2e55d7d5` |
| `global.mka` | 2075 | `f4b0f801db10d8cb5c68e084958d9caa2d8ce8ccb1eb88f8c7b3cd8e50519898` |
| `near.mka` | 2098 | `850704d5fa63cf9a0e892a341c9022acf65feab48f809458c9eda8eb433ff020` |
| `tagged.ogg` | 433 | `348857cc43b24493e5ddf593ce4d3e86e5f14c6451746935f292ead1e0fb6faa` |

What ffprobe 9.0.2 reads of each (`-show_packets -show_data_hash sha256
-show_entries stream_tags`) of the first table's five: one `pcm_s24le` key
packet at 0 with no side data — of 729 bytes, SHA-256 `1917eae3…`, for
`encrypted.mka`, and of the 720 clear bytes, SHA-256 `a6854b66…`, for the
other four. Of the second table's (`-show_entries
stream=index:stream_tags:format_tags`): the tags where the table puts
them and nowhere else.
