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
//! | kernel | where it runs | how it is chosen |
//! |---|---|---|
//! | `scalar` | everywhere; the reference | always compiled |
//! | `neon` | little-endian `aarch64` | `is_aarch64_feature_detected!("neon")` with `std`; the target's own `neon` without |
//!
//! The scalar kernel reads the third byte of a candidate first: a byte above
//! one rules out the three places it could lie in, so a run of ordinary
//! payload is passed three bytes at a step.
//!
//! The NEON kernel looks for the code's last byte, the `01`, sixty-four
//! places at a step. Most payload holds a `01` one byte in 256, so most
//! steps find none and read nothing more. A step that holds one or two reads
//! the two bytes before each; one that holds more reads the two bytes before
//! every place as vectors, so that no bytes, however dense in `01`, cost a
//! step more than three reads of its places. What a step finds is every code
//! that begins in it, kept a bit a place and answered a code at a call: **a
//! step is searched once, however many codes it holds.** A search begun anew
//! behind each code would read a step again for every code in it, and over
//! units a few bytes long that costs more than the scalar kernel does.
//!
//! The scalar kernel searches what the steps leave: the places past the last
//! whole one, and so the whole of a run shorter than a step.
//!
//! **Every kernel answers what the scalar one answers.** The laws hold the
//! NEON kernel to it at every length from none to past three steps, at every
//! offset into its allocation, with a code at every place, with codes at
//! every density, and over bytes that are all zeros, all ones and a mix of
//! the three bytes a code is made of (`scan/tests.rs`). `benches/nal.rs`
//! measures the gain. A target with no kernel of its own runs the scalar
//! one, and so does any build made with `--cfg mediaspine_force_scalar`.
//!
//! # The one `unsafe`
//!
//! This crate denies `unsafe` everywhere but in this module's dispatch: a
//! kernel compiled for a target feature is called only once that feature is
//! known to be there, and Rust calls that call `unsafe`. The kernel itself
//! holds none — it reads its bytes through slices and arrays, every index
//! checked or proved by a type, and calls only the intrinsics that take
//! values, never pointers. So it cannot read or write past its bytes whatever
//! it is handed; the one obligation is the feature's presence, met at the one
//! call below.

use core::iter::FusedIterator;

// The laws build their bytes in a `Vec`, so they need an allocator.
#[cfg(all(test, any(feature = "std", feature = "alloc")))]
mod tests;

/// The places a vector kernel searches at a step, and the most a search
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
/// kernel this build and this machine have, and every kernel answers alike.
#[cfg_attr(not(tarpaulin), inline)]
pub fn start_codes(bytes: &[u8]) -> StartCodes<'_> {
  StartCodes::by(bytes, Kernel::fastest())
}

/// The kernel a search runs by.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kernel {
  /// The reference, on every target.
  Scalar,
  /// NEON's. Named by [`Kernel::fastest`] where NEON is present, and by
  /// the laws, which ask the same first.
  #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
  #[cfg_attr(mediaspine_force_scalar, allow(dead_code))]
  Neon,
}

impl Kernel {
  /// The fastest this build and this machine have.
  #[cfg_attr(not(tarpaulin), inline)]
  fn fastest() -> Self {
    #[cfg(all(
      target_arch = "aarch64",
      target_endian = "little",
      not(mediaspine_force_scalar)
    ))]
    if neon_available() {
      return Self::Neon;
    }
    Self::Scalar
  }
}

/// Whether the NEON kernel may run: asked of the machine where `std` can
/// ask, and of the target this build is for where it cannot.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[cfg_attr(mediaspine_force_scalar, allow(dead_code))]
#[cfg_attr(not(tarpaulin), inline)]
fn neon_available() -> bool {
  #[cfg(feature = "std")]
  {
    std::arch::is_aarch64_feature_detected!("neon")
  }
  #[cfg(not(feature = "std"))]
  {
    cfg!(target_feature = "neon")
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
  /// places before `at`. None but a vector kernel's.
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
      #[cfg(all(target_arch = "aarch64", target_endian = "little"))]
      Kernel::Neon => {
        if self.bytes.len() - self.at >= STEP + 2 {
          // SAFETY: the kernel is `Neon` only where NEON was found present
          // — at run time, or as part of the target this build is for
          // (`Kernel::fastest`). The kernel holds no `unsafe` of its own
          // and reads `bytes` through checked indexes alone.
          #[allow(unsafe_code)]
          let (at, found) = unsafe { neon::search(self.bytes, self.at) };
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

/// The NEON kernel.
// Compiled under `mediaspine_force_scalar` too, where nothing but the laws
// calls it: they hold it to the scalar kernel on every build.
#[cfg(all(target_arch = "aarch64", target_endian = "little"))]
#[cfg_attr(mediaspine_force_scalar, allow(dead_code))]
pub(crate) mod neon {
  use core::arch::aarch64::{
    uint8x16_t, vandq_u8, vceqq_u8, vceqzq_u8, vcombine_u64, vcreate_u64, vdupq_n_u8, vdupq_n_u64,
    vget_lane_u64, vgetq_lane_u64, vorrq_u8, vpaddq_u8, vreinterpret_u64_u8, vreinterpretq_u8_u64,
    vreinterpretq_u16_u8, vreinterpretq_u64_u8, vshrn_n_u16,
  };

  use super::STEP;

  /// The places one vector covers.
  const LANES: usize = 16;

  /// The most `01` bytes of a step whose places are read one at a time: a
  /// step of more reads the two bytes before every place as vectors. Two,
  /// because payload seldom sets more in a step — a `01` in 256 bytes is
  /// three in sixty-four once in some five hundred steps — and a step that
  /// holds more is as likely one of several codes, which the vectors read
  /// at one cost for all of them.
  const FEW: u32 = 2;

  /// Sixteen bytes as a vector: two eight-byte words set side by side,
  /// which compiles to the one load.
  #[inline]
  #[target_feature(enable = "neon")]
  fn load(bytes: &[u8; LANES]) -> uint8x16_t {
    let (low, high) = bytes.split_at(LANES / 2);
    let word = |half: &[u8]| {
      let mut word = [0_u8; LANES / 2];
      word.copy_from_slice(half);
      u64::from_le_bytes(word)
    };
    vreinterpretq_u8_u64(vcombine_u64(
      vcreate_u64(word(low)),
      vcreate_u64(word(high)),
    ))
  }

  /// The step's sixteen-byte vectors, of the sixty-four bytes from `from`.
  #[inline]
  #[target_feature(enable = "neon")]
  fn vectors(bytes: &[u8], from: usize) -> &[[u8; LANES]] {
    bytes[from..from + STEP].as_chunks::<LANES>().0
  }

  /// Whether none of a vector's bytes, each all ones or all zeros, is set:
  /// each narrowed to a nibble, and the sixteen read as one word.
  #[inline]
  #[target_feature(enable = "neon")]
  fn none(places: uint8x16_t) -> bool {
    let nibbles = vshrn_n_u16::<4>(vreinterpretq_u16_u8(places));
    vget_lane_u64::<0>(vreinterpret_u64_u8(nibbles)) == 0
  }

  /// One bit a place, of a step's four vectors of bytes each all ones or
  /// all zeros: place `n`'s is bit `n`.
  #[inline]
  #[target_feature(enable = "neon")]
  fn bits(places: [uint8x16_t; STEP / LANES]) -> u64 {
    // Each byte keeps the bit of its place among its eight; three sums of
    // neighbours then gather eight places to a byte, in the places' order.
    let weights = vreinterpretq_u8_u64(vdupq_n_u64(0x8040_2010_0804_0201));
    let [a, b, c, d] = places.map(|places| vandq_u8(places, weights));
    let fours = vpaddq_u8(vpaddq_u8(a, b), vpaddq_u8(c, d));
    vgetq_lane_u64::<0>(vreinterpretq_u64_u8(vpaddq_u8(fours, fours)))
  }

  /// Searches `bytes` from the place `from`, a whole step at a time, to the
  /// first step that holds a code: answers the place after that step, and
  /// one bit a place of the step that begins a code. Where no whole step is
  /// left, or none of them holds a code, it answers the place after the
  /// last whole step and no bit.
  ///
  /// A code beginning at a place has its `01` two bytes on, so a step is
  /// read as its places' third bytes, and searched for a `01`. A step that
  /// finds none reads nothing more; one that finds one or two reads the two
  /// bytes before each; one that finds more reads the two bytes before
  /// every place as vectors and keeps the places where both are zero — so
  /// that bytes dense in `01`, which no encoder writes and anyone may, cost
  /// a step three reads of its places and no more.
  #[target_feature(enable = "neon")]
  pub(crate) fn search(bytes: &[u8], from: usize) -> (usize, u64) {
    let (steps, _) = bytes
      .get(from + 2..)
      .unwrap_or_default()
      .as_chunks::<STEP>();
    let one = vdupq_n_u8(1);
    for (step, thirds) in steps.iter().enumerate() {
      let (vectors, _) = thirds.as_chunks::<LANES>();
      let mut ones = [vdupq_n_u8(0); STEP / LANES];
      for (ones, vector) in ones.iter_mut().zip(vectors) {
        *ones = vceqq_u8(load(vector), one);
      }
      if none(vorrq_u8(
        vorrq_u8(ones[0], ones[1]),
        vorrq_u8(ones[2], ones[3]),
      )) {
        continue;
      }
      // The step's places begin at `base`: their first bytes lie from
      // there, their second a byte on, and their third — `thirds` — two on.
      let base = from + step * STEP;
      let mut found = bits(ones);
      if found.count_ones() <= FEW {
        let mut left = found;
        while left != 0 {
          let place = base + left.trailing_zeros() as usize;
          let lowest = left & left.wrapping_neg();
          if bytes[place] != 0 || bytes[place + 1] != 0 {
            found ^= lowest;
          }
          left ^= lowest;
        }
      } else {
        let (firsts, seconds) = (self::vectors(bytes, base), self::vectors(bytes, base + 1));
        let mut codes = ones;
        for ((codes, first), second) in codes.iter_mut().zip(firsts).zip(seconds) {
          let zeros = vandq_u8(vceqzq_u8(load(first)), vceqzq_u8(load(second)));
          *codes = vandq_u8(*codes, zeros);
        }
        found = bits(codes);
      }
      if found != 0 {
        return (base + STEP, found);
      }
    }
    (from + steps.len() * STEP, 0)
  }
}
