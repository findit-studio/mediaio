#!/usr/bin/env bash
# The compile-time guard over the family writers' `#[non_exhaustive]` types
# (findit-studio/mediaio#97, #98; `mediaencode-ffmpeg/src/mux/goat.rs`).
#
# Every match `mediaencode-ffmpeg` makes over an oggoat or mpegoat type
# names each variant the pinned revision has, beside the wildcard stable
# Rust requires. On nightly, `--cfg goat_exhaustive` turns on the
# `non_exhaustive_omitted_patterns` lint those matches deny, so that a
# revision that adds a variant no arm names fails this build.
#
# Then the control: one explicit arm removed, the build must fail, naming
# the variant left out — the guard shown to have teeth. The file is
# restored whatever happens.
set -euo pipefail

export RUSTFLAGS="${RUSTFLAGS:-} --cfg goat_exhaustive"

echo "::group::every variant has its own arm"
cargo +nightly check -p mediaencode-ffmpeg
echo "::endgroup::"

# One arm of each writer's, left out in turn.
control() {
  local rules=$1 arm=$2 named=$3
  grep -qF -- "$arm" "$rules" || { echo "the control's arm is gone from $rules"; exit 1; }
  local backup
  backup=$(mktemp)
  cp "$rules" "$backup"
  trap 'cp "'"$backup"'" "'"$rules"'"; rm -f "'"$backup"'"' EXIT
  grep -vF -- "$arm" "$backup" > "$rules"

  echo "::group::control: $named left out"
  local out
  if out=$(cargo +nightly check -p mediaencode-ffmpeg 2>&1); then
    echo "$out"
    echo "the control built: the guard does not catch an arm left out"
    exit 1
  fi
  echo "$out" | grep -F "$named" | grep -F "not covered" \
    || { echo "$out"; echo "the control failed, but not for the arm left out"; exit 1; }
  echo "::endgroup::"
  cp "$backup" "$rules"
  rm -f "$backup"
  trap - EXIT
}

control mediaencode-ffmpeg/src/mux/goat/ogg_rules.rs \
  '      HeaderRefusal::TheoraSetup => Self::TheoraSetup,' 'HeaderRefusal::TheoraSetup'
control mediaencode-ffmpeg/src/mux/goat/mpeg_rules.rs \
  '      Uncarried::FreeFormat => Self::FreeFormat,' 'Uncarried::FreeFormat'
echo "the guard catches an arm left out, of either writer"
