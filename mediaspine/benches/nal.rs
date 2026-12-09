//! What the start-code search and the Annex B rewrite cost
//! (`mediaspine::nal::scan`, `mediaspine::nal::annexb`), and what the vector
//! kernel gains over the scalar one.
//!
//! The search runs by the fastest kernel the build has, so the two kernels
//! are measured by two runs of the same benchmarks: one as built, one with
//! the scalar kernel forced. Criterion's baselines hold one
//! against the other:
//!
//! ```sh
//! RUSTFLAGS="--cfg mediaspine_force_scalar" \
//!   cargo bench -p mediaspine --bench nal -- --save-baseline scalar
//! cargo bench -p mediaspine --bench nal -- --baseline scalar
//! ```
//!
//! The second run prints each benchmark's change against the scalar
//! kernel's. On a target where the search runs the scalar kernel the two
//! runs are the same.
//!
//! The bytes are made here, by a fixed generator, as an encoder's are: a
//! payload of every byte value in which `00 00` is never followed by a byte
//! below four — the emulation prevention the standards require (Rec. ITU-T
//! H.264 7.4.1) — so that a payload holds no start code, and zero bytes as
//! often as entropy-coded data does. Nothing is read from a file.

// Criterion drives a clock and the file system; Miri runs the laws, not
// the measurements.
#[cfg(miri)]
fn main() {}

#[cfg(not(miri))]
use core::hint::black_box;

#[cfg(not(miri))]
use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
#[cfg(not(miri))]
use mediaspine::nal::{annexb, scan};

/// `len` bytes of an encoder's payload: every byte value, and after two
/// zero bytes none below four.
#[cfg(not(miri))]
fn payload(len: usize, seed: u64) -> Vec<u8> {
  let mut state = seed | 1;
  let mut zeros = 0;
  (0..len)
    .map(|_| {
      // xorshift64*: fixed, so every run measures the same bytes.
      state ^= state >> 12;
      state ^= state << 25;
      state ^= state >> 27;
      let mut byte = (state.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 56) as u8;
      if zeros >= 2 && byte < 4 {
        byte = 4;
      }
      zeros = if byte == 0 { zeros + 1 } else { 0 };
      byte
    })
    .collect()
}

/// An Annex B stream of `total` bytes or a few more: units of `unit` bytes
/// of payload, each behind a four-byte start code.
#[cfg(not(miri))]
fn stream(unit: usize, total: usize) -> Vec<u8> {
  let mut bytes = Vec::with_capacity(total + unit + 4);
  let mut seed = 0x9E37_79B9_7F4A_7C15;
  while bytes.len() < total {
    bytes.extend_from_slice(&[0, 0, 0, 1]);
    let mut body = payload(unit, seed);
    // A unit does not end in a zero byte (H.264 7.4.1: its last byte is
    // the RBSP's trailing bits).
    if let Some(last) = body.last_mut() {
      *last |= 0x80;
    }
    bytes.extend_from_slice(&body);
    seed = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
  }
  bytes
}

/// The search over bytes that hold no start code: the whole run is read.
#[cfg(not(miri))]
fn find_start_code(c: &mut Criterion) {
  let mut group = c.benchmark_group("find_start_code");
  for len in [64_usize, 1 << 10, 1 << 16, 1 << 20] {
    let bytes = payload(len, 0xA076_1D64_78BD_642F);
    assert_eq!(scan::find_start_code(&bytes), None);
    group.throughput(Throughput::Bytes(len as u64));
    group.bench_with_input(BenchmarkId::new("payload", len), &bytes, |b, bytes| {
      b.iter(|| scan::find_start_code(black_box(bytes)));
    });
  }
  // The kernels' own worst bytes: zeros, where the scalar kernel moves a
  // place at a step; ones, where every place is the vector kernel's
  // candidate; and zeros and ones mixed with no code among them.
  let len = 1_usize << 16;
  let mixed: Vec<u8> = (0..len).map(|at| u8::from(at % 2 == 0)).collect();
  for (name, bytes) in [
    ("zeros", vec![0_u8; len]),
    ("ones", vec![1_u8; len]),
    ("zero-one", mixed),
  ] {
    assert_eq!(scan::find_start_code(&bytes), None);
    group.throughput(Throughput::Bytes(len as u64));
    group.bench_with_input(BenchmarkId::new(name, len), &bytes, |b, bytes| {
      b.iter(|| scan::find_start_code(black_box(bytes)));
    });
  }
  group.finish();
}

/// The search for every start code of a stream, at every density of them:
/// a megabyte of one unit, of slices an MTU long, and of units down to four
/// bytes, where a step of the vector kernel holds several codes.
#[cfg(not(miri))]
fn start_codes(c: &mut Criterion) {
  let mut group = c.benchmark_group("start_codes");
  for unit in [1_usize << 20, 1_400, 256, 64, 16, 4] {
    let bytes = stream(unit, 1 << 20);
    assert_eq!(
      scan::start_codes(&bytes).count(),
      annexb::units(&bytes).count()
    );
    group.throughput(Throughput::Bytes(bytes.len() as u64));
    group.bench_with_input(
      BenchmarkId::new("1MiB/units-of", unit),
      &bytes,
      |b, bytes| {
        b.iter(|| scan::start_codes(black_box(bytes)).count());
      },
    );
  }
  group.finish();
}

/// The rewrite of an access unit from start codes to lengths, as a muxer
/// makes it: the size counted, then the units written into room of that
/// size — the search run twice over every byte, and one copy.
#[cfg(not(miri))]
fn rewrite(c: &mut Criterion) {
  let mut group = c.benchmark_group("annexb_rewrite");
  // A megabyte of one unit, of slices an MTU long, and of units of 64 and
  // of 16 bytes; and a packet of a few kilobytes.
  for (name, unit, total) in [
    ("1MiB/one-unit", 1 << 20, 1_usize << 20),
    ("1MiB/1400-byte-units", 1_400, 1 << 20),
    ("1MiB/64-byte-units", 64, 1 << 20),
    ("1MiB/16-byte-units", 16, 1 << 20),
    ("4KiB/1400-byte-units", 1_400, 4 << 10),
  ] {
    let bytes = stream(unit, total);
    let need = annexb::length_prefixed_len(annexb::units(&bytes)).expect("counted");
    let mut out = vec![0_u8; need];
    group.throughput(Throughput::Bytes(bytes.len() as u64));
    group.bench_with_input(BenchmarkId::new("count", name), &bytes, |b, bytes| {
      b.iter(|| annexb::length_prefixed_len(annexb::units(black_box(bytes))));
    });
    group.bench_with_input(
      BenchmarkId::new("count-and-write", name),
      &bytes,
      |b, bytes| {
        b.iter(|| {
          let bytes = black_box(bytes);
          let need = annexb::length_prefixed_len(annexb::units(bytes)).expect("counted");
          annexb::write_length_prefixed(annexb::units(bytes), &mut out[..need])
        });
      },
    );
  }
  group.finish();
}

#[cfg(not(miri))]
criterion_group!(benches, find_start_code, start_codes, rewrite);
#[cfg(not(miri))]
criterion_main!(benches);
