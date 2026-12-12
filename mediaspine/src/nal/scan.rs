//! Where the start codes, `00 00 01`, begin in a run of bytes.
//!
//! An Annex B stream sets one before each NAL unit (Rec. ITU-T H.264 B.1;
//! H.265 B.2; H.266 B.2), and the split of a stream into its units
//! ([`annexb`](super::annexb)) is this search and little else: every byte
//! of every packet rewritten behind lengths passes through it, twice — once
//! to size the rewrite and once to write it. [`start_codes`] answers a
//! stream's codes in turn, and [`find_start_code`] the first.
//!
//! # The kernels
//!
//! | kernel | where the search runs it | how it is chosen |
//! |---|---|---|
//! | `scalar` | every other target; the reference | always compiled |
//! | `vector` | little-endian `aarch64` with NEON, `x86_64` | the target's own features, as the build is made |
//!
//! Both are plain Rust, and safe: the crate forbids `unsafe`. Both are
//! compiled on every target, and the laws run both on every target.
//!
//! The scalar kernel reads the third byte of a candidate first: a byte above
//! one rules out the three places it could lie in, so a run of ordinary
//! payload is passed three bytes at a step.
//!
//! The vector kernel is written for the compiler to make vectors of: loops
//! with no branch in them, over a step of sixty-four places, which the
//! compiler turns into sixteen-byte compares on the target's own baseline —
//! NEON on `aarch64`, SSE2 on `x86_64`. It looks for the code's last byte,
//! the `01`, a step at a time. Most payload holds a `01` one byte in 256, so
//! most steps find none and read nothing more. A step that holds one reads
//! the two bytes before every place as well and keeps the places where both
//! are zero, so that no bytes, however dense in `01`, cost a step more than
//! three reads of its places. What a step finds is every code that begins
//! in it, kept a bit a place and answered a code at a call: **a step is
//! searched once, however many codes it holds.** A search begun anew behind
//! each code would read a step again for every code in it, and over units a
//! few bytes long that costs more than the scalar kernel does.
//!
//! Where a target's baseline holds no such vectors, the same loops read
//! every byte where the scalar kernel reads one in three, so the search runs
//! the vector kernel only where it is made of vectors, and the scalar one
//! elsewhere and in any build made with `--cfg mediaspine_force_scalar`.
//!
//! The scalar kernel searches what the steps leave: the places past the last
//! whole one, and so the whole of a run shorter than a step.
//!
//! **Every kernel answers what the scalar one answers.** The laws hold the
//! vector kernel to it at every length from none to past three steps, at
//! every offset into its allocation, with a code at every place, with codes
//! at every density, and over bytes that are all zeros, all ones and a mix
//! of the three bytes a code is made of (`scan/tests.rs`). `benches/nal.rs`
//! measures the gain.

use core::iter::FusedIterator;

// The laws build their bytes in a `Vec`, so they need an allocator.
#[cfg(all(test, any(feature = "std", feature = "alloc")))]
mod tests;

/// The places the vector kernel searches at a step, and the most a search
/// holds found at a time: a bit of a `u64` each.
const STEP: usize = 64;

/// Where the first start code, `00 00 01`, begins in `bytes`; `None` where
/// they hold none: the first [`start_codes`] answers.
///
/// A code is found wherever its three bytes lie, the last three among them:
/// a caller that needs a byte after it — a NAL unit's header — asks for it
/// itself.
#[cfg_attr(not(tarpaulin), inline)]
pub fn find_start_code(bytes: &[u8]) -> Option<usize> {
  start_codes(bytes).next()
}

/// Where each start code, `00 00 01`, begins in `bytes`, in order.
///
/// No two overlap — a code's last byte is a one, and its first two are not
/// — so these are the codes a search begun anew past each would find, and
/// the bytes are read once for all of them. The search runs by the fastest
/// kernel this build has, and every kernel answers alike.
#[cfg_attr(not(tarpaulin), inline)]
pub fn start_codes(bytes: &[u8]) -> StartCodes<'_> {
  StartCodes::by(bytes, Kernel::fastest())
}

/// The kernel a search runs by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kernel {
  /// The reference, on every target.
  Scalar,
  /// The one the compiler makes vectors of. Named by [`Kernel::fastest`]
  /// where the target's own features make it vectors, and by the laws on
  /// every target.
  Vector,
}

impl Kernel {
  /// The fastest this build has: the vector kernel where the target's
  /// baseline holds the vectors it compiles to — NEON on little-endian
  /// `aarch64`, SSE2 on `x86_64` — and the scalar one elsewhere and under
  /// `--cfg mediaspine_force_scalar`. Known as the build is made: the
  /// baseline is the target's, so no machine it runs on lacks it.
  #[cfg_attr(not(tarpaulin), inline)]
  const fn fastest() -> Self {
    if cfg!(all(
      not(mediaspine_force_scalar),
      any(
        all(
          target_arch = "aarch64",
          target_endian = "little",
          target_feature = "neon"
        ),
        all(target_arch = "x86_64", target_feature = "sse2"),
      )
    )) {
      Self::Vector
    } else {
      Self::Scalar
    }
  }
}

/// The start codes [`start_codes`] finds.
// The fields' order is the layout's, and the layout is measured: `at` and
// `found` are written together after a step, `at` known as soon as the
// step is counted and `found` only once its bytes are compared. Side by
// side they are stored as a pair, and the next search — which begins at
// `at` — waits on the whole pair, so each search waits on the one before
// it; apart, the searches of a stream overlap. Over units of 1 400 bytes
// that is a quarter of the split's time (`scan/tests.rs`, the timing).
#[derive(Debug, Clone)]
#[repr(C)]
pub struct StartCodes<'a> {
  bytes: &'a [u8],
  /// The first place not yet searched.
  at: usize,
  kernel: Kernel,
  /// The codes found and not yet answered: a bit a place, of the [`STEP`]
  /// places before `at`. None but the vector kernel's.
  found: u64,
}

impl<'a> StartCodes<'a> {
  /// The codes of `bytes`, searched by `kernel`.
  const fn by(bytes: &'a [u8], kernel: Kernel) -> Self {
    Self {
      bytes,
      at: 0,
      kernel,
      found: 0,
    }
  }

  /// Answers the lowest of the codes found and not yet answered: one there
  /// is, of the step that ends at `at`.
  #[cfg_attr(not(tarpaulin), inline(always))]
  fn answer(&mut self) -> usize {
    let place = self.at - STEP + self.found.trailing_zeros() as usize;
    self.found &= self.found - 1;
    place
  }

  /// Searches on from `at`, none of the codes found left to answer, and
  /// answers the next code.
  fn search(&mut self) -> Option<usize> {
    match self.kernel {
      Kernel::Scalar => {}
      // While a whole step is left to search.
      Kernel::Vector => {
        if self.bytes.len() - self.at >= STEP + 2 {
          let (at, found) = vector::search(self.bytes, self.at);
          (self.at, self.found) = (at, found);
          if found != 0 {
            return Some(self.answer());
          }
        }
      }
    }
    // What no step covers: the reference kernel's, a code at a time.
    match scalar::find_start_code(&self.bytes[self.at..]) {
      Some(found) => {
        let place = self.at + found;
        self.at = place + 3;
        Some(place)
      }
      None => {
        self.at = self.bytes.len();
        None
      }
    }
  }
}

impl Iterator for StartCodes<'_> {
  type Item = usize;

  #[cfg_attr(not(tarpaulin), inline(always))]
  fn next(&mut self) -> Option<usize> {
    if self.found == 0 {
      return self.search();
    }
    Some(self.answer())
  }
}

impl FusedIterator for StartCodes<'_> {}

/// The reference kernel: plain Rust, on every target.
pub(crate) mod scalar {
  /// Where the first `00 00 01` begins in `bytes`.
  ///
  /// The candidate's third byte is read first. One above one is no part of
  /// a code beginning at the candidate or at either place after it, so the
  /// candidate moves three places; a zero or a one behind a byte that is not
  /// zero moves it two.
  pub(crate) fn find_start_code(bytes: &[u8]) -> Option<usize> {
    let mut at = 0;
    while at + 2 < bytes.len() {
      let third = bytes[at + 2];
      if third > 1 {
        at += 3;
      } else if bytes[at + 1] != 0 {
        at += 2;
      } else if bytes[at] != 0 || third != 1 {
        at += 1;
      } else {
        return Some(at);
      }
    }
    None
  }
}

/// The vector kernel: plain Rust the compiler makes vectors of, on every
/// target. Each loop below runs over a step's sixty-four bytes, holds no
/// branch, and reads and writes only arrays whose length is the step's, so
/// the compiler drops every bounds check in it and compares sixteen bytes
/// an instruction where the target has the vectors.
pub(crate) mod vector {
  use super::STEP;

  /// The step of bytes from the place `from`: one bounds check, and none
  /// in the loops that read it.
  #[cfg_attr(not(tarpaulin), inline(always))]
  fn step(bytes: &[u8], from: usize) -> &[u8; STEP] {
    &bytes[from..from + STEP].as_chunks::<STEP>().0[0]
  }

  /// Whether any of a step's bytes is a `01`: a compare a byte, and the
  /// answers `or`ed together.
  #[cfg_attr(not(tarpaulin), inline(always))]
  fn any_one(bytes: &[u8; STEP]) -> bool {
    let mut any = 0_u8;
    for &byte in bytes {
      any |= u8::from(byte == 1);
    }
    any != 0
  }

  /// A flag a place, one where a code begins — its first two bytes zero
  /// and its third a one — and zero elsewhere.
  #[cfg_attr(not(tarpaulin), inline(always))]
  fn codes(firsts: &[u8; STEP], seconds: &[u8; STEP], thirds: &[u8; STEP]) -> [u8; STEP] {
    let mut codes = [0_u8; STEP];
    for (((code, &first), &second), &third) in codes.iter_mut().zip(firsts).zip(seconds).zip(thirds)
    {
      *code = u8::from(first | second == 0) & u8::from(third == 1);
    }
    codes
  }

  /// Whether any of a step's flags is set: read eight to a word, as
  /// [`packed`] reads them, and the words `or`ed together.
  #[cfg_attr(not(tarpaulin), inline(always))]
  fn any(flags: &[u8; STEP]) -> bool {
    let words = flags.as_chunks::<8>().0.iter();
    words.fold(0, |any, eight| any | u64::from_le_bytes(*eight)) != 0
  }

  /// A step's flags, each a zero or a one, as a bit a place: place `n`'s
  /// is bit `n`. Each eight flags are read as one little-endian word, and
  /// one multiply gathers them into its top byte in their order: the flag
  /// of byte `i`, at bit `8i`, meets the multiplier's byte `7 - i`, at bit
  /// `7 + 7(7 - i)`, at bit `56 + i`. Every other product lands on a bit of
  /// its own below bit 56 or past bit 63, so none carries into the top byte.
  #[cfg_attr(not(tarpaulin), inline(always))]
  fn packed(flags: &[u8; STEP]) -> u64 {
    let mut found = 0_u64;
    for (eighth, flags) in flags.as_chunks::<8>().0.iter().enumerate() {
      let word = u64::from_le_bytes(*flags);
      found |= (word.wrapping_mul(0x0102_0408_1020_4080) >> 56) << (8 * eighth);
    }
    found
  }

  /// Searches `bytes` from the place `from`, a whole step at a time, to the
  /// first step that holds a code: answers the place after that step, and
  /// one bit a place of the step that begins a code. Where no whole step is
  /// left, or none of them holds a code, it answers the place after the
  /// last whole step and no bit.
  ///
  /// A code beginning at a place has its `01` two bytes on, so a step is
  /// read first as its places' third bytes, and searched for a `01`. A step
  /// that finds none reads nothing more; one that finds any reads the two
  /// bytes before every place and keeps the places where both are zero —
  /// so that bytes dense in `01`, which no encoder writes and anyone may,
  /// cost a step three reads of its places and no more.
  pub(crate) fn search(bytes: &[u8], from: usize) -> (usize, u64) {
    let (steps, _) = bytes
      .get(from + 2..)
      .unwrap_or_default()
      .as_chunks::<STEP>();
    for (step, thirds) in steps.iter().enumerate() {
      if !any_one(thirds) {
        continue;
      }
      // The step's places begin at `base`: their first bytes lie from
      // there, their second a byte on, and their third — `thirds` — two on.
      let base = from + step * STEP;
      let codes = codes(self::step(bytes, base), self::step(bytes, base + 1), thirds);
      if any(&codes) {
        return (base + STEP, packed(&codes));
      }
    }
    (from + steps.len() * STEP, 0)
  }
}
