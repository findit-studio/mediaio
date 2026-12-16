#!/bin/sh
# Writes the channel-layout fixtures beside this file. See README.md.
#
# Usage: sh make.sh
#
# Needs the `ffmpeg` tool on the PATH. Each file is 48 samples of 16-bit
# PCM at 48 kHz, FFmpeg's `sine` source spread over the layout asked for,
# written by FFmpeg's own WAV or MOV muxer.
set -eu
cd "$(dirname "$0")"

fixture() {
  ffmpeg -nostdin -v error -y \
    -f lavfi -i "sine=frequency=431:sample_rate=48000:duration=0.001" \
    -ch_layout "$1" -c:a pcm_s16le -fflags +bitexact -flags:a +bitexact "$2"
}

# Native orders whose masks FFmpeg has no name for.
fixture "FL+FR+TC" fl-fr-tc.wav
fixture "FL+FR+TC" fl-fr-tc.mov
fixture "FC+LFE" fc-lfe.wav
fixture "FL+FR+SL+SR+TFL+TFR" quad-side-tops.wav
# Named layouts, in the mask's own order.
fixture "stereo" stereo.mov
fixture "3.0" 3.0.wav
# The same speakers in another order: a custom map, which MOV's `chan`
# atom carries.
fixture "FR+FL" fr-fl.mov
fixture "FC+FL+FR" fc-fl-fr.mov
# The same speaker at two positions: dual mono, a custom map whose two
# ids are equal.
fixture "FC+FC" fc-fc.mov

shasum -a 256 *.wav *.mov
