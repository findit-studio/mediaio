"""Writes the content-key fixtures beside this file. See README.md.

Usage: python3 make.py

Needs `openssl` (AES-128-CTR, for the ciphertext) and the `ffmpeg` tool
(for the files that are `clear.mka` copied with tags, for the two Ogg,
for the one with a track of text and for the one of two picture tracks)
on the PATH. The first four are the EBML written out below, element by
element (RFC 8794, RFC 9559).
"""

from hashlib import sha256
from pathlib import Path
from subprocess import run
from tempfile import TemporaryDirectory
import struct

HERE = Path(__file__).resolve().parent

# 240 samples of 24-bit little-endian mono at 48 kHz, 5 ms: sample i is
# 257 * i, a ramp no cipher would leave standing.
PLAIN = b"".join((257 * i).to_bytes(3, "little") for i in range(240))

KEY = bytes(range(0x00, 0x10))
KEY_ID = bytes(range(0x10, 0x20))
IV = bytes(range(0x01, 0x09))


def element(tag, data):
    """One EBML element: its id, its size as the shortest vint, its data."""
    if isinstance(data, int):
        data = data.to_bytes(max(1, (data.bit_length() + 7) // 8), "big")
    width = 1
    while len(data) >= (1 << (7 * width)) - 1:
        width += 1
    size = ((1 << (7 * width)) | len(data)).to_bytes(width, "big")
    return bytes.fromhex(tag) + size + data


def master(tag, *children):
    return element(tag, b"".join(children))


def aes_ctr(key, iv, data):
    """AES-128 in counter mode, the counter block the 8-byte IV and 8 zeros."""
    done = run(
        ["openssl", "enc", "-aes-128-ctr", "-K", key.hex(), "-iv", (iv + bytes(8)).hex()],
        input=data, capture_output=True, check=True,
    )
    return done.stdout


HEAD = master(
    "1a45dfa3",                      # EBML
    element("4286", 1),              # EBMLVersion
    element("42f7", 1),              # EBMLReadVersion
    element("42f2", 4),              # EBMLMaxIDLength
    element("42f3", 8),              # EBMLMaxSizeLength
    element("4282", b"matroska"),    # DocType
    element("4287", 4),              # DocTypeVersion
    element("4285", 2),              # DocTypeReadVersion
)
INFO = master(
    "1549a966",                      # Info
    element("2ad7b1", 1_000_000),    # TimestampScale: 1 ms
    element("4d80", b"mediaio"),     # MuxingApp
    element("5741", b"mediaio"),     # WritingApp
)
AUDIO = master(
    "e1",                            # Audio
    element("b5", struct.pack(">d", 48000.0)),  # SamplingFrequency
    element("9f", 1),                # Channels
    element("6264", 24),             # BitDepth
)


def encodings(scope, encryption):
    """ContentEncodings of one encoding, an encryption, over `scope`."""
    return master(
        "6d80",                      # ContentEncodings
        master(
            "6240",                  # ContentEncoding
            element("5031", 0),      # ContentEncodingOrder
            element("5032", scope),  # ContentEncodingScope: 1 blocks, 2 CodecPrivate
            element("5033", 1),      # ContentEncodingType: 1, encryption
            master("5035", *encryption),  # ContentEncryption
        ),
    )


AES = [
    element("47e1", 5),              # ContentEncAlgo: 5, AES
    element("47e2", KEY_ID),         # ContentEncKeyID
    master("47e7", element("47e8", 1)),  # ContentEncAESSettings: cipher mode 1, CTR
]
# No cipher at all: ContentEncAlgo 0, "not encrypted", with a key id, and
# the signature elements earlier Matroska versions defined (now
# deprecated, RFC 9559 Appendix A.36-A.39), which libavformat skips.
SIGNED = [
    element("47e1", 0),              # ContentEncAlgo: 0, not encrypted
    element("47e2", KEY_ID),         # ContentEncKeyID
    element("47e5", 1),              # ContentSigAlgo: 1, RSA
    element("47e6", 1),              # ContentSigHashAlgo: 1, SHA1-160
    element("47e4", KEY_ID),         # ContentSigKeyID
    element("47e3", bytes(range(0x40, 0x60))),  # ContentSignature
]


def matroska(block, *track_extra):
    """A file of one PCM track and one cluster of one SimpleBlock."""
    track = master(
        "ae",                        # TrackEntry
        element("d7", 1),            # TrackNumber
        element("73c5", 1),          # TrackUID
        element("83", 2),            # TrackType: audio
        element("86", b"A_PCM/INT/LIT"),  # CodecID
        AUDIO,
        *track_extra,
    )
    cluster = master(
        "1f43b675",                  # Cluster
        element("e7", 0),            # Timestamp
        # SimpleBlock: track 1, timestamp 0, keyframe.
        element("a3", bytes.fromhex("81000080") + block),
    )
    return HEAD + master("18538067", INFO, master("1654ae6b", track), cluster)


FILES = {
    # The clear twin: no ContentEncodings.
    "clear.mka": matroska(PLAIN),
    # Every block encrypted, under WebM's convention: a signal byte (1,
    # encrypted), the 8-byte IV, the ciphertext.
    "encrypted.mka": matroska(b"\x01" + IV + aes_ctr(KEY, IV, PLAIN), encodings(1, AES)),
    # The encryption scoped to the CodecPrivate alone: the blocks clear.
    "scope2.mka": matroska(
        PLAIN,
        element("63a2", b"\x01" + IV + aes_ctr(KEY, IV, b"private data")),  # CodecPrivate
        encodings(2, AES),
    ),
    # An encoding of the encryption type that encrypts nothing: signed.
    "signed.mka": matroska(PLAIN, encodings(1, SIGNED)),
}

for name, data in FILES.items():
    (HERE / name).write_bytes(data)

def ffmpeg(name, *arguments):
    """The FFmpeg tool's copy of `clear.mka`'s one track, as `arguments` say."""
    run(
        ["ffmpeg", "-nostdin", "-v", "error", "-y", "-i", str(HERE / "clear.mka"),
         *arguments, "-fflags", "+bitexact", str(HERE / name)],
        check=True,
    )


TWICE = ["-map", "0:a", "-map", "0:a", "-c", "copy"]
COPIES = {
    # No encoding at all, and a tag of that name: FFmpeg's Matroska writer
    # spells a tag in capitals.
    "tag-only.mka": ["-c", "copy", "-metadata:s:a:0", "enc_key_id=tag-only"],
    # Two tracks of the same samples, the tag on the first alone, then on
    # the second alone.
    "first.mka": [*TWICE, "-metadata:s:a:0", "enc_key_id=first"],
    "second.mka": [*TWICE, "-metadata:s:a:1", "enc_key_id=second"],
    # Two tracks and the tag on the file, on neither track.
    "global.mka": [*TWICE, "-metadata", "enc_key_id=global"],
    # Two tracks, each with a tag whose name is not that name: one that
    # begins with it, one that ends with it.
    "near.mka": [*TWICE, "-metadata:s:a:0", "enc_key_id_alt=near",
                 "-metadata:s:a:1", "old_enc_key_id=near"],
    # Another container: the samples as FLAC in Ogg, the tag a Vorbis
    # comment of the stream, spelled as given.
    "tagged.ogg": ["-c:a", "flac", "-flags:a", "+bitexact",
                   "-metadata:s:a:0", "enc_key_id=ogg"],
    # The name in mixed case, which Ogg keeps as given (Matroska's writer
    # would spell it in capitals).
    "mixed-case.ogg": ["-c:a", "flac", "-flags:a", "+bitexact",
                       "-metadata:s:a:0", "EnC_KeY_Id=mixed"],
    # A value that is not ASCII, and no key id of any kind.
    "unicode.mka": ["-c", "copy", "-metadata:s:a:0", "enc_key_id=音声"],
}
for name, arguments in COPIES.items():
    ffmpeg(name, *arguments)

# A track that is neither sound nor picture: the sound track, clear, and
# one line of SubRip text beside it with the tag.
with TemporaryDirectory() as scratch:
    text = Path(scratch) / "one.srt"
    text.write_text("1\n00:00:00,000 --> 00:00:00,005\nline\n")
    ffmpeg("subtitle.mka", "-f", "srt", "-i", str(text), "-map", "0", "-map", "1",
           "-c:a", "copy", "-c:s", "srt", "-metadata:s:s:0", "enc_key_id=text")

# Two picture tracks, one frame of FFV1 each, of 16 by 16 pixels that are
# not square: 16:15 on the first, 4:3 on the second, which has the tag.
# Matroska states the shape as the track's display size, so libavformat
# reads it on the stream and not in the codec parameters.
run(
    ["ffmpeg", "-nostdin", "-v", "error", "-y",
     "-f", "lavfi", "-i", "testsrc2=size=16x16:duration=0.04:rate=25",
     "-filter_complex", "[0:v]split[a][b];[a]setsar=16/15[x];[b]setsar=4/3[y]",
     "-map", "[x]", "-map", "[y]", "-c:v", "ffv1", "-flags:v", "+bitexact",
     "-metadata:s:v:1", "enc_key_id=policy",
     "-fflags", "+bitexact", str(HERE / "tagged-video.mkv")],
    check=True,
)

print(f"plain  {len(PLAIN):5}  {sha256(PLAIN).hexdigest()}")
for name in [*FILES, *COPIES, "subtitle.mka", "tagged-video.mkv"]:
    data = (HERE / name).read_bytes()
    print(f"{name:16} {len(data):5}  {sha256(data).hexdigest()}")
