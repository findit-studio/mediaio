//! 128 bits of a set's bytes: SipHash-2-4, its 128-bit output.

/// The content of a parameter set, an APS or a picture, folded; or none, or
/// one that is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Digest(u128);

impl Digest {
  /// No set.
  pub(super) const NONE: Self = Self(0);

  /// A set whose content is not known: no digest of any.
  pub(super) const UNKNOWN: Self = Self(u128::MAX);

  /// Whether a set is held, known or not.
  pub(super) const fn is_some(self) -> bool {
    self.0 != Self::NONE.0
  }

  /// Of a whole NAL unit, its header with it: what a record and a packet
  /// hold byte for byte.
  pub(super) fn of(unit: &[u8]) -> Self {
    let mut digester = Digester::new();
    digester.write(unit);
    digester.finish()
  }

  /// Of an APS's content, the bytes after its two-byte header (H.266,
  /// 7.3.1.1): a prefix APS and a suffix APS of one content are one.
  pub(super) fn of_aps(unit: &[u8]) -> Self {
    Self::of(unit.get(2..).unwrap_or_default())
  }
}

/// SipHash-2-4 of 128 bits (Aumasson and Bernstein, "SipHash: a fast
/// short-input PRF", and its reference code's `outlen` 16), under a fixed
/// key.
pub(super) struct Digester {
  v: [u64; 4],
  /// The bytes past the last whole word, the first lowest.
  tail: u64,
  held: u32,
  len: u64,
}

impl Digester {
  pub(super) const fn new() -> Self {
    // The reference vectors' key, 00 01 … 0f.
    Self::keyed(0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908)
  }

  const fn keyed(k0: u64, k1: u64) -> Self {
    Self {
      v: [
        k0 ^ 0x736f_6d65_7073_6575,
        k1 ^ 0x646f_7261_6e64_6f6d ^ 0xee,
        k0 ^ 0x6c79_6765_6e65_7261,
        k1 ^ 0x7465_6462_7974_6573,
      ],
      tail: 0,
      held: 0,
      len: 0,
    }
  }

  fn round(&mut self) {
    let [v0, v1, v2, v3] = &mut self.v;
    *v0 = v0.wrapping_add(*v1);
    *v1 = v1.rotate_left(13) ^ *v0;
    *v0 = v0.rotate_left(32);
    *v2 = v2.wrapping_add(*v3);
    *v3 = v3.rotate_left(16) ^ *v2;
    *v0 = v0.wrapping_add(*v3);
    *v3 = v3.rotate_left(21) ^ *v0;
    *v2 = v2.wrapping_add(*v1);
    *v1 = v1.rotate_left(17) ^ *v2;
    *v2 = v2.rotate_left(32);
  }

  fn word(&mut self, word: u64) {
    self.v[3] ^= word;
    self.round();
    self.round();
    self.v[0] ^= word;
  }

  pub(super) fn write(&mut self, bytes: &[u8]) {
    self.len = self.len.wrapping_add(bytes.len() as u64);
    let mut rest = bytes;
    if self.held > 0 {
      while self.held < 8 {
        let Some((&byte, after)) = rest.split_first() else {
          return;
        };
        self.tail |= u64::from(byte) << (8 * self.held);
        self.held += 1;
        rest = after;
      }
      let word = self.tail;
      self.word(word);
      (self.tail, self.held) = (0, 0);
    }
    let (words, last) = rest.as_chunks::<8>();
    for word in words {
      self.word(u64::from_le_bytes(*word));
    }
    for &byte in last {
      self.tail |= u64::from(byte) << (8 * self.held);
      self.held += 1;
    }
  }

  pub(super) fn finish(mut self) -> Digest {
    let last = self.tail | (self.len & 0xff) << 56;
    self.word(last);
    self.v[2] ^= 0xee;
    let low = self.out();
    self.v[1] ^= 0xdd;
    let high = self.out();
    let digest = u128::from(low) | u128::from(high) << 64;
    // The two values kept for no set and for one not known are no set's.
    Digest(digest.clamp(1, u128::MAX - 1))
  }

  fn out(&mut self) -> u64 {
    for _ in 0..4 {
      self.round();
    }
    self.v.iter().fold(0, |out, v| out ^ v)
  }
}

#[cfg(test)]
mod tests {
  use super::{Digest, Digester};

  /// The digest is SipHash-2-4-128: its reference code's vectors
  /// (`vectors_sip128`, key 00 … 0f, input 00 01 … of 0 to 15 bytes; OpenSSL
  /// 3's `SipHash` of size 16 answers the same), whatever the pieces the
  /// input is written in.
  ///
  /// PLANT: a round fewer, the tail's bytes taken from the top, or the
  /// length left out of the last word fails a vector.
  #[test]
  fn the_digest_is_siphash_2_4_of_128_bits() {
    let input: [u8; 15] = core::array::from_fn(|byte| byte as u8);
    let vectors: [(usize, [u8; 16]); 3] = [
      (
        0,
        [
          0xa3, 0x81, 0x7f, 0x04, 0xba, 0x25, 0xa8, 0xe6, 0x6d, 0xf6, 0x72, 0x14, 0xc7, 0x55, 0x02,
          0x93,
        ],
      ),
      (
        1,
        [
          0xda, 0x87, 0xc1, 0xd8, 0x6b, 0x99, 0xaf, 0x44, 0x34, 0x76, 0x59, 0x11, 0x9b, 0x22, 0xfc,
          0x45,
        ],
      ),
      (
        15,
        [
          0x54, 0x93, 0xe9, 0x99, 0x33, 0xb0, 0xa8, 0x11, 0x7e, 0x08, 0xec, 0x0f, 0x97, 0xcf, 0xc3,
          0xd9,
        ],
      ),
    ];
    for (len, digest) in vectors {
      assert_eq!(
        Digest::of(&input[..len]),
        Digest(u128::from_le_bytes(digest))
      );
    }
    for split in 0..=15 {
      for second in split..=15 {
        let mut digester = Digester::new();
        for piece in [&input[..split], &input[split..second], &input[second..]] {
          digester.write(piece);
        }
        assert_eq!(digester.finish(), Digest::of(&input));
      }
    }
  }
}
