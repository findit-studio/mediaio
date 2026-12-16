//! The laws of the configuration records: each record against the one
//! FFmpeg's own muxer wrote of a real encoder's parameter sets, the two
//! passes against each other, a record's sameness against its bytes, every
//! refusal by its name, and the places the record holds the standard where
//! FFmpeg's writer does not.

use std::{format, vec, vec::Vec};

use super::{
  super::{LengthSize, annexb, sets::SetCodec},
  *,
};

/// The bytes a string of hexadecimal digits writes.
fn hex(digits: &str) -> Vec<u8> {
  let nibbles: Vec<u8> = digits
    .chars()
    .map(|digit| digit.to_digit(16).expect("a hexadecimal digit") as u8)
    .collect();
  assert!(nibbles.len().is_multiple_of(2), "a whole byte a pair");
  nibbles
    .chunks(2)
    .map(|pair| pair[0] << 4 | pair[1])
    .collect()
}

/// A record's kind, and whether its parameter sets' arrays are declared
/// complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
  Avcc,
  Hvcc { complete: bool },
  Vvcc { complete: bool },
}

/// A record of any kind.
#[allow(clippy::large_enum_variant)]
#[derive(Debug)]
enum Made<'a> {
  Avcc(Avcc<'a>),
  Hvcc(Hvcc<'a>),
  Vvcc(Vvcc<'a>),
}

impl Kind {
  fn of(self, config: &[u8]) -> Result<Made<'_>, RecordError> {
    Ok(match self {
      Self::Avcc => Made::Avcc(Avcc::of(config)?),
      Self::Hvcc { complete } => Made::Hvcc(Hvcc::of(config, complete)?),
      Self::Vvcc { complete } => Made::Vvcc(Vvcc::of(config, complete)?),
    })
  }

  /// The record's bytes, or what refuses the configuration.
  fn record(self, config: &[u8]) -> Result<Vec<u8>, RecordError> {
    self.of(config).map(|made| made.bytes())
  }

  /// The refusal of `config`.
  fn refusal(self, config: &[u8]) -> RecordError {
    self
      .record(config)
      .expect_err("the configuration is refused")
  }
}

impl Made<'_> {
  fn len(&self) -> usize {
    match self {
      Self::Avcc(record) => record.len(),
      Self::Hvcc(record) => record.len(),
      Self::Vvcc(record) => record.len(),
    }
  }

  fn is_empty(&self) -> bool {
    match self {
      Self::Avcc(record) => record.is_empty(),
      Self::Hvcc(record) => record.is_empty(),
      Self::Vvcc(record) => record.is_empty(),
    }
  }

  fn write(&self, out: &mut [u8]) -> Result<usize, ShortBuffer> {
    match self {
      Self::Avcc(record) => record.write(out),
      Self::Hvcc(record) => record.write(out),
      Self::Vvcc(record) => record.write(out),
    }
  }

  fn feed(&self, sink: impl FnMut(&[u8])) {
    match self {
      Self::Avcc(record) => record.feed(sink),
      Self::Hvcc(record) => record.feed(sink),
      Self::Vvcc(record) => record.feed(sink),
    }
  }

  /// The units the record holds.
  fn units(&self) -> Vec<&[u8]> {
    match self {
      Self::Avcc(record) => record.units().collect(),
      Self::Hvcc(record) => record.units().collect(),
      Self::Vvcc(record) => record.units().collect(),
    }
  }

  fn same_record(&self, other: &Self) -> bool {
    match (self, other) {
      (Self::Avcc(record), Self::Avcc(other)) => record.same_record(other),
      (Self::Hvcc(record), Self::Hvcc(other)) => record.same_record(other),
      (Self::Vvcc(record), Self::Vvcc(other)) => record.same_record(other),
      _ => panic!("two records of one kind"),
    }
  }

  /// The record, written: into a buffer longer than it by a few bytes,
  /// which are held untouched, and its length held to what was counted.
  fn bytes(&self) -> Vec<u8> {
    const PAST: usize = 5;
    let len = self.len();
    let mut out = vec![0xA5_u8; len + PAST];
    assert_eq!(self.write(&mut out), Ok(len), "the length written");
    assert_eq!(out[len..], [0xA5; PAST], "nothing past the record touched");
    out.truncate(len);
    out
  }
}

/// Bits as the standards' syntax writes them.
#[derive(Clone, Default)]
struct Syntax(Vec<bool>);

impl Syntax {
  /// `u(n)`.
  fn u(mut self, value: u64, count: u32) -> Self {
    for bit in (0..count).rev() {
      self.0.push((value >> bit) & 1 == 1);
    }
    self
  }

  /// `ue(v)`.
  fn ue(self, value: u32) -> Self {
    let code = u64::from(value) + 1;
    let len = 64 - code.leading_zeros();
    self.u(0, len - 1).u(code, len)
  }

  /// Zeros to the byte's end.
  fn aligned(mut self) -> Self {
    while !self.0.len().is_multiple_of(8) {
      self.0.push(false);
    }
    self
  }

  /// The syntax so far, `more` applied to it `count` times.
  fn times(self, count: u32, more: impl Fn(Self) -> Self) -> Self {
    (0..count).fold(self, |syntax, _| more(syntax))
  }

  /// The bits so far and zeros to their byte's end, as bytes.
  fn bytes(self) -> Vec<u8> {
    self
      .aligned()
      .0
      .chunks(8)
      .map(|byte| byte.iter().fold(0, |acc, &bit| (acc << 1) | u8::from(bit)))
      .collect()
  }

  /// The RBSP: its stop bit and zeros to its byte's end.
  fn rbsp(mut self) -> Vec<u8> {
    self.0.push(true);
    self.bytes()
  }
}

/// A NAL unit of `header` and the RBSP `syntax` writes, an emulation
/// prevention byte before every byte of 3 or less that two zeros precede.
fn unit(header: &[u8], syntax: Syntax) -> Vec<u8> {
  let mut out = header.to_vec();
  let mut zeros = 0;
  for byte in syntax.rbsp() {
    if zeros >= 2 && byte <= 3 {
      out.push(3);
      zeros = 0;
    }
    out.push(byte);
    zeros = if byte == 0 { zeros + 1 } else { 0 };
  }
  out
}

/// `units`, each behind a start code of `zeros` zeros and a one.
fn coded(units: &[&[u8]], zeros: usize) -> Vec<u8> {
  let mut out = Vec::new();
  for unit in units {
    out.extend(core::iter::repeat_n(0, zeros));
    out.push(1);
    out.extend_from_slice(unit);
  }
  out
}

/// `units`, each behind a four-byte start code.
fn annex_b(units: &[&[u8]]) -> Vec<u8> {
  coded(units, 3)
}

/// `count` copies of `unit`.
fn copies(unit: &[u8], count: usize) -> Vec<&[u8]> {
  vec![unit; count]
}

/// A unit of `header` and as many bytes of 0x11 after it as make `len`.
fn sized(header: &[u8], len: usize) -> Vec<u8> {
  let mut unit = header.to_vec();
  unit.resize(len, 0x11);
  unit
}

/// Each encoder's Annex B configuration and the record FFmpeg's own muxer
/// wrote of it (`ffmpeg -i <the elementary stream> -c copy`, FFmpeg 9.0.2;
/// the record read back off the file's sample entry): x264's and x265's
/// through FFmpeg's `libx264` and `libx265`, Apple VideoToolbox's (`vt_`)
/// through `h264_videotoolbox` and `hevc_videotoolbox`, and VVenC 1.13.1's
/// through `vvencapp`. A complete `hvcC` is MP4's under `hvc1` and an
/// incomplete one under `hev1`; a complete `vvcC` MP4's under `vvc1` and an
/// incomplete one under `vvi1`.
const VECTORS: &[(&str, Kind, &str, &str)] = &[
  (
    "x264_baseline",
    Kind::Avcc,
    "000000016742c00bd902c4ec0440000003004000000c83c50a92000000000168cb83cb20",
    "0142c00bffe100166742c00bd902c4ec0440000003004000000c83c50a9201000568cb83cb20",
  ),
  (
    "x264_main",
    Kind::Avcc,
    "00000001674d400beca162760220000003002000000641e28532c0000000000168ebe3cb20",
    "014d400bffe10017674d400beca162760220000003002000000641e28532c001000568ebe3cb20",
  ),
  (
    "x264_high",
    Kind::Avcc,
    "000000016764000bacd942c4ec0440000003004000000c83c50a6580000000000168ebe3cb22c0",
    "0164000bffe100186764000bacd942c4ec0440000003004000000c83c50a658001000668ebe3cb22c0fdf8f8\
     00",
  ),
  (
    "x264_high10",
    Kind::Avcc,
    "00000001676e000ba6cd942c4ec044000003000400000300c83c50a658000000000168ebe3cb22c0",
    "016e000bffe10019676e000ba6cd942c4ec044000003000400000300c83c50a65801000668ebe3cb22c0fdfa\
     fa00",
  ),
  (
    "x264_high422_10",
    Kind::Avcc,
    "00000001677a000bb6cd942c4ec044000003000400000300c83c50a658000000000168ebe3cb22c0",
    "017a000bffe10019677a000bb6cd942c4ec044000003000400000300c83c50a65801000668ebe3cb22c0fefa\
     fa00",
  ),
  (
    "x264_high444",
    Kind::Avcc,
    "0000000167f4000b919b28589d80880000030008000003019078a14cb0000000000168ebe3c44844",
    "01f4000bffe1001967f4000b919b28589d80880000030008000003019078a14cb001000668ebe3c44844fff8\
     f800",
  ),
  (
    "x264_gray",
    Kind::Avcc,
    "000000016764000bf3650b13b016c80000030008000003019078a14cb0000000000168ebe3cb22c0",
    "0164000bffe100196764000bf3650b13b016c80000030008000003019078a14cb001000668ebe3cb22c0fcf8\
     f800",
  ),
  (
    "x264_cqm_jvt",
    Kind::Avcc,
    "000000016764000bacd942c4ec0440000003004000000c83c50a6580000000000168ebe3cb3002c0",
    "0164000bffe100186764000bacd942c4ec0440000003004000000c83c50a658001000768ebe3cb3002c0fdf8\
     f800",
  ),
  (
    "x264_vui",
    Kind::Avcc,
    "000000016764000dacd942c4ec05a808080a00000300020000030064c04003d08000f425261803c50a658000\
     0000000168ebe3cb22c0",
    "0164000dffe100276764000dacd942c4ec05a808080a00000300020000030064c04003d08000f425261803c5\
     0a658001000668ebe3cb22c0fdf8f800",
  ),
  (
    "vt_h264",
    Kind::Avcc,
    "000000012764000cac568304f89d000000000128ee3cb000",
    "0164000cffe1000a2764000cac568304f89d01000428ee3cb0fdf8f800",
  ),
  (
    "vt_h264_baseline",
    Kind::Avcc,
    "000000012742000cab41827c4e80000000000128ce3c8000",
    "0142000cffe1000a2742000cab41827c4e8001000428ce3c80",
  ),
  (
    "x265_main",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924caf016808000003000800000300c84000000000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030090000003\
     000003003c959809a10001002a42010101600000030090000003000003003ca0162024596566924caf016808\
     000003000800000300c840a2000100074401c172b46240",
  ),
  (
    "x265_main",
    Kind::Hvcc { complete: false },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924caf016808000003000800000300c84000000000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800000f03200001001840010c01ffff01600000030090000003\
     000003003c959809210001002a42010101600000030090000003000003003ca0162024596566924caf016808\
     000003000800000300c84022000100074401c172b46240",
  ),
  (
    "x265_main10",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff02200000030090000003000003003c95980900000000014201010220000003009000\
     0003000003003ca01620244d96566924caf0168080000003008000000c8400000000014401c172b46240",
    "0102200000009000000000003cf000fcfdfafa00000f03a00001001840010c01ffff02200000030090000003\
     000003003c959809a10001002942010102200000030090000003000003003ca01620244d96566924caf01680\
     80000003008000000c84a2000100074401c172b46240",
  ),
  (
    "x265_hdr10",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff02200000030090000003000003003c95980900000000014201010220000003009000\
     0003000003003ca01620244d96566924caf016a122012080000003008000000c8400000000014401c172b462\
     40",
    "0102200000009000000000003cf000fcfdfafa00000f03a00001001840010c01ffff02200000030090000003\
     000003003c959809a10001002c42010102200000030090000003000003003ca01620244d96566924caf016a1\
     22012080000003008000000c84a2000100074401c172b46240",
  ),
  (
    "x265_444_12",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff040800000300980800000300003c9598090000000001420101040800000300980800\
     000300003c9002c40488a52cacd24995e02d01000003000100000300190800000000014401c172860c4624",
    "0104080000009808000000003cf000fcfffcfc00000f03a00001001740010c01ffff04080000030098080000\
     0300003c959809a10001002a420101040800000300980800000300003c9002c40488a52cacd24995e02d0100\
     00030001000003001908a2000100084401c172860c4624",
  ),
  (
    "x265_gray",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff0408000003009fc800000300003c95980900000000014201010408000003009fc800\
     000300003cc058809165959a4932bc05b0200000030020000003032100000000014401c172b46240",
    "0104080000009fc8000000003cf000fcfcf8f800000f03a00001001740010c01ffff0408000003009fc80000\
     0300003c959809a1000100284201010408000003009fc800000300003cc058809165959a4932bc05b0200000\
     0300200000030321a2000100074401c172b46240",
  ),
  (
    "x265_wpp",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924caf016808000003000800000300c84000000000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030090000003\
     000003003c959809a10001002a42010101600000030090000003000003003ca0162024596566924caf016808\
     000003000800000300c840a2000100074401c172b46240",
  ),
  (
    "x265_nowpp",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924caf016808000003000800000300c84000000000014401c172b42240",
    "0101600000009000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030090000003\
     000003003c959809a10001002a42010101600000030090000003000003003ca0162024596566924caf016808\
     000003000800000300c840a2000100074401c172b42240",
  ),
  (
    "x265_hrd",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924caf016808000003000800000300cb0064b2f000f420003d0910000000\
     00014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030090000003\
     000003003c959809a10001003442010101600000030090000003000003003ca0162024596566924caf016808\
     000003000800000300cb0064b2f000f420003d0910a2000100074401c172b46240",
  ),
  (
    "x265_temporal",
    Kind::Hvcc { complete: true },
    "0000000140010c04ffff01600000030090000003000003003c00009594aca565024000000000014201040160\
     0000030090000003000003003c0000a01620245965652b295964932bc05a0200000300020000030032100000\
     0000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800001b03a00001001e40010c04ffff01600000030090000003\
     000003003c00009594aca5650240a10001002f42010401600000030090000003000003003c0000a016202459\
     65652b295964932bc05a020000030002000003003210a2000100074401c172b46240",
  ),
  (
    "x265_temporal",
    Kind::Hvcc { complete: false },
    "0000000140010c04ffff01600000030090000003000003003c00009594aca565024000000000014201040160\
     0000030090000003000003003c0000a01620245965652b295964932bc05a0200000300020000030032100000\
     0000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800001b03200001001e40010c04ffff01600000030090000003\
     000003003c00009594aca5650240210001002f42010401600000030090000003000003003c0000a016202459\
     65652b295964932bc05a02000003000200000300321022000100074401c172b46240",
  ),
  (
    "x265_scaling",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924e5780b404000003000400000300642000000000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030090000003\
     000003003c959809a10001002a42010101600000030090000003000003003ca0162024596566924e5780b404\
     0000030004000003006420a2000100074401c172b46240",
  ),
  (
    "x265_ltr",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924caf016808000003000800000300c84000000000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030090000003\
     000003003c959809a10001002a42010101600000030090000003000003003ca0162024596566924caf016808\
     000003000800000300c840a2000100074401c172b46240",
  ),
  (
    "x265_noamp_pcm",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030090000003000003003c95980900000000014201010160000003009000\
     0003000003003ca0162024596566924d2b016808000003000800000300c84000000000014401c172b46240",
    "0101600000009000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030090000003\
     000003003c959809a10001002a42010101600000030090000003000003003ca0162024596566924d2b016808\
     000003000800000300c840a2000100074401c172b46240",
  ),
  (
    "x265_interlace",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff01600000030040000003000003003c95980900000000014201010160000003004000\
     0003000003003ca0162024596566924caf016868000003000800000300c84000000000014401c172b46240",
    "0101600000004000000000003cf000fcfdf8f800000f03a00001001840010c01ffff01600000030040000003\
     000003003c959809a10001002a42010101600000030040000003000003003ca0162024596566924caf016868\
     000003000800000300c840a2000100074401c172b46240",
  ),
  (
    "vt_hevc",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff016000000300b0000003000003003c1702400000000001420101016000000300b000\
     0003000003003ca016202458817b916452ffcb9fc4feb016a04040401000000000014401c072f4536400",
    "010160000000b000000000003cf000fcfdf8f800000f03a00001001840010c01ffff016000000300b0000003\
     000003003c170240a100010028420101016000000300b0000003000003003ca016202458817b916452ffcb9f\
     c4feb016a040404010a2000100074401c072f45364",
  ),
  (
    "vt_hevc",
    Kind::Hvcc { complete: false },
    "0000000140010c01ffff016000000300b0000003000003003c1702400000000001420101016000000300b000\
     0003000003003ca016202458817b916452ffcb9fc4feb016a04040401000000000014401c072f4536400",
    "010160000000b000000000003cf000fcfdf8f800000f03200001001840010c01ffff016000000300b0000003\
     000003003c1702402100010028420101016000000300b0000003000003003ca016202458817b916452ffcb9f\
     c4feb016a04040401022000100074401c072f45364",
  ),
  (
    "vt_hevc_main10",
    Kind::Hvcc { complete: true },
    "0000000140010c01ffff022000000300b0000003000003003c1702400000000001420101022000000300b000\
     0003000003003ca01620244d8817b916452ffcb9fc4feb016a0404040100000000014401c072f4536400",
    "010220000000b000000000003cf000fcfdfafa00000f03a00001001840010c01ffff022000000300b0000003\
     000003003c170240a100010028420101022000000300b0000003000003003ca01620244d8817b916452ffcb9\
     fc4feb016a04040401a2000100074401c072f45364",
  ),
  (
    "vvenc_default",
    Kind::Vvcc { complete: true },
    "00000001007900ab0220800000805880911a801cdffeb084d958c10209c00ca0c5842183110819220d487a3d\
     5a92f249a92c9116a22f1126a22452444992224d4659210b5085e10bd5a92f25ea19418b100c588081081010\
     2a102020690810102c408081104040b2080812101064081108102c8408122041a081241070832045a1049087\
     10d09723950cc118f140000003004000000646200000000001008100002c404888907d0400",
    "ff00655f01022080000000b000900000028f00010094007900ab0220800000805880911a801cdffeb084d958\
     c10209c00ca0c5842183110819220d487a3d5a92f249a92c9116a22f1126a22452444992224d4659210b5085\
     e10bd5a92f25ea19418b100c5880810810102a102020690810102c408081104040b208081210106408110810\
     2c8408122041a081241070832045a104908710d09723950cc118f14000000300400000064620900001000b00\
     8100002c404888907d04",
  ),
  (
    "vvenc_default",
    Kind::Vvcc { complete: false },
    "00000001007900ab0220800000805880911a801cdffeb084d958c10209c00ca0c5842183110819220d487a3d\
     5a92f249a92c9116a22f1126a22452444992224d4659210b5085e10bd5a92f25ea19418b100c588081081010\
     2a102020690810102c408081104040b2080812101064081108102c8408122041a081241070832045a1049087\
     10d09723950cc118f140000003004000000646200000000001008100002c404888907d0400",
    "ff00655f01022080000000b000900000020f00010094007900ab0220800000805880911a801cdffeb084d958\
     c10209c00ca0c5842183110819220d487a3d5a92f249a92c9116a22f1126a22452444992224d4659210b5085\
     e10bd5a92f25ea19418b100c5880810810102a102020690810102c408081104040b208081210106408110810\
     2c8408122041a081241070832045a104908710d09723950cc118f14000000300400000064620100001000b00\
     8100002c404888907d04",
  ),
];

/// The vectors' configurations of the family `kind` is of.
fn configurations(kind: Kind) -> Vec<Vec<u8>> {
  let mut configurations: Vec<Vec<u8>> = Vec::new();
  for &(_, of, config, _) in VECTORS {
    let config = hex(config);
    if core::mem::discriminant(&of) == core::mem::discriminant(&kind)
      && !configurations.contains(&config)
    {
      configurations.push(config);
    }
  }
  configurations
}

/// The kinds the laws run over.
const KINDS: [Kind; 5] = [
  Kind::Avcc,
  Kind::Hvcc { complete: true },
  Kind::Hvcc { complete: false },
  Kind::Vvcc { complete: true },
  Kind::Vvcc { complete: false },
];

/// FFmpeg's record of a vector, as this writes it: but for a `vvcC` of a
/// profile, tier and level, whose `constant_frame_rate` FFmpeg writes 1 and
/// this 0 ([the module](super)'s table) — the third byte's bits 3 and 2.
fn as_written(kind: Kind, mut record: Vec<u8>) -> Vec<u8> {
  if matches!(kind, Kind::Vvcc { .. }) && record[0] & 1 == 1 {
    assert_eq!(record[2] >> 2 & 3, 1, "FFmpeg's constant frame rate");
    record[2] &= !0x0C;
  }
  record
}

#[test]
fn every_record_is_the_one_ffmpeg_writes() {
  for &(name, kind, config, record) in VECTORS {
    assert_eq!(
      kind.record(&hex(config)),
      Ok(as_written(kind, hex(record))),
      "{name}, {kind:?}"
    );
  }
}

/// The vectors cover each kind, and each encoder the corpus names.
#[test]
fn the_vectors_cover_every_kind_and_encoder() {
  for kind in KINDS {
    assert!(VECTORS.iter().any(|&(_, of, ..)| of == kind), "{kind:?}");
  }
  for encoder in ["x264_", "x265_", "vt_h264", "vt_hevc", "vvenc_"] {
    assert!(
      VECTORS.iter().any(|(name, ..)| name.starts_with(encoder)),
      "{encoder}"
    );
  }
}

#[test]
fn a_record_is_never_empty_and_a_shorter_buffer_is_refused() {
  for &(name, kind, config, _) in VECTORS {
    let config = hex(config);
    let made = kind.of(&config).expect("a record");
    let len = made.len();
    assert!(!made.is_empty() && len > 0, "{name}");
    let mut short = vec![0xA5_u8; len - 1];
    let refused = made.write(&mut short).expect_err("a shorter buffer");
    assert_eq!((refused.need(), refused.have()), (len, len - 1), "{name}");
    assert!(
      short.iter().all(|&byte| byte == 0xA5),
      "{name}: nothing written"
    );
  }
}

/// A record handed to a sink is the record written, in order, and its runs
/// come to its length.
#[test]
fn a_record_fed_is_the_record_written() {
  for &(name, kind, config, _) in VECTORS {
    let config = hex(config);
    let made = kind.of(&config).expect("a record");
    let mut fed = Vec::new();
    made.feed(|bytes| fed.extend_from_slice(bytes));
    assert_eq!(fed, made.bytes(), "{name}, {kind:?}");
  }
}

/// Configurations that differ from `config` in what a record does not hold,
/// and ones that differ in what it does: its units behind three-byte start
/// codes, and behind five; each unit with zeros after it; a unit no record
/// keeps before them and after; the units in the reverse order; the
/// configuration twice; and its last unit's last byte another.
fn variants(config: &[u8], dropped: &[u8]) -> Vec<Vec<u8>> {
  let units: Vec<&[u8]> = annexb::units(config).collect();
  let padded: Vec<Vec<u8>> = units
    .iter()
    .map(|unit| [unit, &[0_u8, 0][..]].concat())
    .collect();
  let padded: Vec<&[u8]> = padded.iter().map(Vec::as_slice).collect();
  let reversed: Vec<&[u8]> = units.iter().rev().copied().collect();
  let mut changed: Vec<Vec<u8>> = units.iter().map(|unit| unit.to_vec()).collect();
  if let Some(byte) = changed.last_mut().and_then(|unit| unit.last_mut()) {
    *byte ^= 0x40;
  }
  let changed: Vec<&[u8]> = changed.iter().map(Vec::as_slice).collect();
  vec![
    config.to_vec(),
    coded(&units, 2),
    coded(&units, 4),
    annex_b(&padded),
    annex_b(&[&[dropped][..], &units[..], &[dropped][..]].concat()),
    annex_b(&reversed),
    annex_b(&[&units[..], &units[..]].concat()),
    annex_b(&changed),
  ]
}

/// A record's units are those it writes, in the order it writes them, each
/// behind its length, and no others: of every vector, and of its units in the
/// reverse order with one no record keeps before them.
///
/// PLANT: the units in the configuration's order, not the record's; one left
/// out that the record writes, or given that it does not.
#[test]
fn a_records_units_are_those_it_writes_in_its_order() {
  for &(name, kind, config, _) in VECTORS {
    let config = hex(config);
    let dropped: &[u8] = match kind {
      Kind::Avcc => &[0x09, 0xF0],
      Kind::Hvcc { .. } => &[0x46, 0x01, 0x50],
      Kind::Vvcc { .. } => &[0x00, 0xA1, 0x18],
    };
    let mut units: Vec<&[u8]> = annexb::units(&config).collect();
    units.push(dropped);
    units.reverse();
    for config in [config.clone(), annex_b(&units)] {
      let made = kind.of(&config).expect("a record");
      let written = made.bytes();
      let mut rest = &written[..];
      for unit in made.units() {
        let framed = [&(unit.len() as u16).to_be_bytes()[..], unit].concat();
        let at = rest
          .windows(framed.len())
          .position(|window| window == framed)
          .unwrap_or_else(|| panic!("{name}: {unit:02x?} in its order"));
        rest = &rest[at + framed.len()..];
      }
      // Every unit of the vectors' is kept: they hold no other.
      assert_eq!(made.units().len(), units.len() - 1, "{name}");
    }
  }
}

/// The codec of a vector's record.
fn codec_of(kind: Kind) -> SetCodec {
  match kind {
    Kind::Avcc => SetCodec::Avc,
    Kind::Hvcc { .. } => SetCodec::Hevc,
    Kind::Vvcc { .. } => SetCodec::Vvc,
  }
}

/// `record`, read back: its lengths' size, and its units.
fn read_back(codec: SetCodec, record: &[u8]) -> Option<(LengthSize, Vec<&[u8]>)> {
  read(codec, record).map(|(size, units)| (size, units.collect()))
}

/// **A record is read back as the units it was made of**, in its order,
/// whoever wrote it: every vector, FFmpeg's bytes and this writer's. Its
/// lengths are of the size its field says, less one. Cut short, it is read as
/// the arrays that are whole, where the cut leaves no unit in two, or not at
/// all, and never past its end; and one of another version, or the Annex B
/// configuration itself, is none.
///
/// PLANT: an array's count taken for its units' bytes; the lengths of four
/// bytes whatever the record says; a unit cut short given; the profile, tier
/// and level of a `vvcC` not stepped over.
#[test]
fn a_record_is_read_back_as_the_units_it_holds() {
  for &(name, kind, config, written) in VECTORS {
    let (config, codec) = (hex(config), codec_of(kind));
    let made = kind.of(&config).expect("a record");
    // The SPS extensions follow the PPSs, where no decoder reads on.
    let units: Vec<&[u8]> = made
      .units()
      .into_iter()
      .filter(|unit| codec != SetCodec::Avc || unit[0] & 0x1F != 13)
      .collect();
    for record in [made.bytes(), hex(written)] {
      let expected = Some((LengthSize::Four, units.clone()));
      assert_eq!(read_back(codec, &record), expected, "{name}");
      // The bytes of each unit it counts, where they lie.
      let bytes: Vec<_> = read(codec, &record)
        .into_iter()
        .flat_map(|(_, units)| units)
        .map(<[u8]>::as_ptr_range)
        .collect();
      for len in 0..record.len() {
        let cut = &record[..len];
        let end = cut.as_ptr_range().end;
        let read = read_back(codec, cut);
        if bytes.iter().any(|unit| unit.contains(&end)) {
          assert_eq!(read, None, "{name}: a unit in two at {len} bytes");
        } else if let Some((_, read)) = read {
          assert!(units.starts_with(&read), "{name}: {len} bytes");
          assert!(read.len() < units.len() || codec == SetCodec::Avc, "{name}");
        }
      }
      // The field: two bits, at the fifth byte, at the 22nd, and in the first.
      let (at, shift) = match codec {
        SetCodec::Avc => (4, 0),
        SetCodec::Hevc => (21, 0),
        SetCodec::Vvc => (0, 1),
      };
      for (value, size) in [
        (0, LengthSize::One),
        (1, LengthSize::Two),
        (2, LengthSize::Three),
      ] {
        let mut record = record.clone();
        record[at] = record[at] & !(3 << shift) | value << shift;
        assert_eq!(read_back(codec, &record), Some((size, units.clone())));
      }
      // `configurationVersion`, or the `vvcC`'s reserved bits.
      let mut other = record.clone();
      other[0] = if codec == SetCodec::Vvc { 0x07 } else { 2 };
      assert_eq!(read_back(codec, &other), None, "{name}");
    }
    // An Annex B configuration is none.
    assert!(read(codec, &config).is_none(), "{name}");
    assert!(read(codec, &[]).is_none(), "{name}");
  }
}

/// A `vvcC` of a profile, tier and level is read past it whatever it holds:
/// constraint information, sub-layers' levels and sub-profiles of every count;
/// and the DCI's array, whose one unit is not counted, with the rest.
///
/// PLANT: the sub-layers' levels counted from the low bit; the levels taken to
/// be there of every sub-layer; the DCI's array read with a count.
#[test]
fn a_vvccs_units_are_read_past_every_profile() {
  for lower in 0..=6_u32 {
    for present in 0..1_u32 << lower {
      let levels: Vec<Option<u8>> = (0..lower)
        .map(|i| (present >> i & 1 == 1).then_some(16 + i as u8))
        .collect();
      for (gci, sub_profiles) in [(None, &[][..]), (Some(GCIS[1]), &[7, 9][..])] {
        let vps = vvc_vps_of(&levels, gci, sub_profiles);
        let sps = VvcSps::PLAIN.unit();
        let dci = [0, 13 << 3 | 1, 0x10, 0x80];
        let units = [&dci[..], &vps, &sps, VVC_PPS];
        let record = vvcc_of(&units).expect("a record");
        let (size, read) = read_back(SetCodec::Vvc, &record).expect("a record");
        assert_eq!((size, read), (LengthSize::Four, units.to_vec()));
      }
    }
  }
}

/// A `vvcC`'s prefix APSs are the units of type 17 it holds, in its order,
/// byte for byte — none of a record that holds none: what a caller whose
/// decoder reads no APS of the record writes in band too.
#[test]
fn a_vvcc_names_the_adaptation_parameter_sets_it_holds() {
  for &(name, kind, config, _) in VECTORS {
    if !matches!(kind, Kind::Vvcc { .. }) {
      continue;
    }
    let config = hex(config);
    let aps: &[u8] = &[0x00, 0x89, 0x01, 0x23, 0x80];
    let other: &[u8] = &[0x00, 0x89, 0x45, 0x67, 0x80];
    let with = [&config[..], &[0, 0, 1], aps, &[0, 0, 0, 1], other].concat();
    for complete in [true, false] {
      let none = Vvcc::of(&config, complete).expect("a record");
      assert_eq!(none.adaptation_parameter_sets().count(), 0, "{name}");
      let made = Vvcc::of(&with, complete).expect("a record");
      assert_eq!(
        made.adaptation_parameter_sets().collect::<Vec<_>>(),
        [aps, other],
        "{name}"
      );
      let units: Vec<&[u8]> = made.units().collect();
      assert!(units.contains(&aps) && units.contains(&other), "{name}");
    }
  }
}

/// Two configurations are of the same record exactly where the records
/// written of them are the same bytes — over every pair of the vectors'
/// configurations and their variants, of each kind.
#[test]
fn two_configurations_are_the_same_record_where_their_bytes_are() {
  for kind in KINDS {
    // A unit no record of the kind keeps: an access unit delimiter.
    let dropped: &[u8] = match kind {
      Kind::Avcc => &[0x09, 0xF0],
      Kind::Hvcc { .. } => &[0x46, 0x01, 0x50],
      Kind::Vvcc { .. } => &[0x00, 0xA1, 0x18],
    };
    let mut configurations = configurations(kind);
    // Fewer under Miri, which runs every pair a thousand times slower.
    if cfg!(miri) {
      configurations.truncate(2);
    }
    let family: Vec<Vec<u8>> = configurations
      .iter()
      .flat_map(|config| variants(config, dropped))
      .collect();
    let made: Vec<(Made<'_>, Vec<u8>)> = family
      .iter()
      .filter_map(|config| kind.of(config).ok())
      .map(|made| {
        let bytes = made.bytes();
        (made, bytes)
      })
      .collect();
    // The start codes, the zeros and the dropped unit change no record.
    assert!(
      made.len() >= configurations.len() * 5,
      "{kind:?}: the variants make records"
    );
    let (mut same, mut other) = (0, 0);
    for (record, bytes) in &made {
      for (against, against_bytes) in &made {
        let expected = bytes == against_bytes;
        assert_eq!(record.same_record(against), expected, "{kind:?}");
        if expected {
          same += 1;
        } else {
          other += 1;
        }
      }
    }
    assert!(
      same > made.len() && other > 0,
      "{kind:?}: pairs of both sorts, {same} and {other}"
    );
  }
}

// ---------------------------------------------------------------------------
//  H.264
// ---------------------------------------------------------------------------

/// An H.264 SPS of `profile`, of the chroma format and bit depths less 8
/// its syntax writes where the profile writes them.
fn avc_sps(profile: u8, chroma: u32, luma: u32, chroma_depth: u32) -> Vec<u8> {
  let mut syntax = Syntax::default()
    .u(u64::from(profile), 8)
    .u(0, 8)
    .u(31, 8)
    .ue(0);
  if ![66, 77, 88].contains(&profile) {
    syntax = syntax.ue(chroma);
    if chroma == 3 {
      syntax = syntax.u(0, 1);
    }
    syntax = syntax.ue(luma).ue(chroma_depth).u(0, 2);
  }
  unit(&[0x67], syntax.ue(0).ue(0).ue(0))
}

const AVC_PPS: &[u8] = &[0x68, 0xCE, 0x3C, 0x80];

/// A second SPS, of identifier 1, which ends past it: nothing after its
/// identifier is read.
#[test]
fn avcc_reads_the_first_sps_alone() {
  const SECOND: &[u8] = &[0x67, 0x64, 0, 40, 0x50];
  let config = annex_b(&[&avc_sps(100, 2, 2, 1), SECOND, AVC_PPS, &[0x6D, 0xAA]]);
  let record = Kind::Avcc.record(&config).expect("a record");
  let first = avc_sps(100, 2, 2, 1);
  let mut expected = vec![1, 100, 0, 31, 0xFF, 0xE2, 0, first.len() as u8];
  expected.extend_from_slice(&first);
  expected.extend_from_slice(&[0, 5]);
  expected.extend_from_slice(SECOND);
  expected.extend_from_slice(&[1, 0, 4]);
  expected.extend_from_slice(AVC_PPS);
  // 4:2:2, ten bits of luma and nine of chroma, and the SPS extension.
  expected.extend_from_slice(&[0xFE, 0xFA, 0xF9, 1, 0, 2, 0x6D, 0xAA]);
  assert_eq!(record, expected);
}

/// A profile whose SPS writes no chroma format ends its record at its PPSs,
/// and holds no SPS extension; one whose SPS writes it holds its format —
/// 135 among them, as H.264 lists it (7.3.2.1.1), where FFmpeg's writer
/// does not, and writes 4:2:0 at eight bits: 4:2:2, ten bits and nine here.
/// One that writes no other profile's format is written 4:2:0 at eight
/// bits.
#[test]
fn avcc_writes_the_format_its_profile_writes() {
  let plain = annex_b(&[&avc_sps(66, 0, 0, 0), AVC_PPS, &[0x6D, 0xAA]]);
  let record = Kind::Avcc.record(&plain).expect("a record");
  assert_eq!(record.last(), AVC_PPS.last(), "ended at its PPS");
  let listed = annex_b(&[&avc_sps(135, 2, 2, 1), AVC_PPS]);
  let record = Kind::Avcc.record(&listed).expect("a record");
  assert_eq!(record[record.len() - 4..], [0xFE, 0xFA, 0xF9, 0]);
  let unlisted = annex_b(&[&[0x67, 99, 0, 31, 0xFF, 0xFF], AVC_PPS]);
  let record = Kind::Avcc.record(&unlisted).expect("a record");
  assert_eq!(record[record.len() - 4..], [0xFD, 0xF8, 0xF8, 0]);
}

#[test]
fn avcc_leaves_out_every_other_unit() {
  let sets = annex_b(&[&avc_sps(66, 0, 0, 0), AVC_PPS]);
  let among = annex_b(&[
    &[0x09, 0xF0],
    &avc_sps(66, 0, 0, 0),
    &[0x06, 0x05, 0x01, 0x80],
    &[],
    AVC_PPS,
    &[0x65, 0x88, 0x84],
  ]);
  assert_eq!(Kind::Avcc.record(&among), Kind::Avcc.record(&sets));
}

#[test]
fn avcc_refuses_by_name() {
  use RecordError as E;
  use UnitKind::{Pps, Sps, SpsExtension};
  let sps = avc_sps(66, 0, 0, 0);
  let refusal = |units: &[&[u8]]| Kind::Avcc.refusal(&annex_b(units));
  assert_eq!(
    Kind::Avcc.refusal(&[1, 0x64, 0, 0x1F, 0xFF, 0xE1]),
    E::NotAnnexB
  );
  assert_eq!(Kind::Avcc.refusal(&[]), E::NotAnnexB);
  assert_eq!(refusal(&[AVC_PPS]), E::Missing(Sps));
  assert_eq!(refusal(&[&sps]), E::Missing(Pps));
  // A configuration that opens on a start code and holds no unit.
  assert_eq!(Kind::Avcc.refusal(&[0, 0, 1]), E::Missing(Sps));

  let many = |unit: &[u8], count: usize, other: &[u8]| {
    Kind::Avcc.record(&annex_b(&[&copies(unit, count)[..], &[other][..]].concat()))
  };
  assert!(many(&sps, 31, AVC_PPS).is_ok());
  assert_eq!(
    many(&sps, 32, AVC_PPS),
    Err(E::TooMany {
      kind: Sps,
      most: 31
    })
  );
  assert!(many(AVC_PPS, 255, &sps).is_ok());
  assert_eq!(
    many(AVC_PPS, 256, &sps),
    Err(E::TooMany {
      kind: Pps,
      most: 255
    })
  );
  let extension = [0x6D, 0xAA];
  let high = annex_b(&[&avc_sps(100, 1, 0, 0), AVC_PPS]);
  let extended =
    |count: usize| Kind::Avcc.record(&[&high[..], &annex_b(&copies(&extension, count))].concat());
  assert!(extended(255).is_ok());
  assert_eq!(
    extended(256),
    Err(E::TooMany {
      kind: SpsExtension,
      most: 255
    })
  );

  // A unit of the record's 16-bit length, and one byte past it.
  let long =
    |len: usize| Kind::Avcc.record(&annex_b(&[&sized(&[0x67, 66, 0, 31, 0x80], len), AVC_PPS]));
  assert!(long(65_535).is_ok());
  assert_eq!(
    long(65_536),
    Err(E::UnitTooLong {
      kind: Sps,
      len: 65_536
    })
  );
  assert_eq!(
    refusal(&[&sps, &sized(&[0x68], 65_536)]),
    E::UnitTooLong {
      kind: Pps,
      len: 65_536
    }
  );

  // An SPS that ends before its level, and one before the format its
  // profile writes: of profile 135 the review's, which ends at its level.
  assert_eq!(refusal(&[&[0x67, 66, 0], AVC_PPS]), E::Truncated(Sps));
  assert_eq!(refusal(&[&[0x67, 100, 0, 31], AVC_PPS]), E::Truncated(Sps));
  assert_eq!(
    Kind::Avcc.refusal(&hex("0000016787001f0000016880")),
    E::Truncated(Sps)
  );
  assert_eq!(
    refusal(&[&[0x67, 100, 0, 31, 0x80], AVC_PPS]),
    E::Truncated(Sps)
  );
  let invalid = |field| E::Invalid { kind: Sps, field };
  assert_eq!(
    refusal(&[&avc_sps(100, 4, 0, 0), AVC_PPS]),
    invalid(Field::ChromaFormat)
  );
  assert_eq!(
    refusal(&[&avc_sps(100, 1, 7, 0), AVC_PPS]),
    invalid(Field::BitDepth)
  );
  assert_eq!(
    refusal(&[&avc_sps(100, 1, 0, 7), AVC_PPS]),
    invalid(Field::BitDepth)
  );
  assert!(
    Kind::Avcc
      .record(&annex_b(&[&avc_sps(100, 3, 6, 6), AVC_PPS]))
      .is_ok()
  );
  // An Exp-Golomb code of 32 leading zeros.
  assert_eq!(
    refusal(&[&[0x67, 100, 0, 31, 0, 0, 0, 0, 0x80], AVC_PPS]),
    invalid(Field::ExpGolomb)
  );
}

/// Each kept unit's header as H.264 requires it (7.4.1): a
/// `forbidden_zero_bit` of 0 and, of a parameter set, a `nal_ref_idc` not
/// 0 — a field each, and each refused by its name; a unit the record
/// leaves out is not read.
#[test]
fn avcc_refuses_a_header_by_its_field() {
  let sps = avc_sps(66, 0, 0, 0);
  let with = |unit: &[u8], first: u8| {
    let mut unit = unit.to_vec();
    unit[0] = first;
    unit
  };
  let extension: &[u8] = &[0x6D, 0xAA];
  let high = avc_sps(100, 1, 0, 0);
  for (kind, units, at) in [
    (UnitKind::Sps, [&sps[..], AVC_PPS], 0),
    (UnitKind::Pps, [&sps[..], AVC_PPS], 1),
    (UnitKind::SpsExtension, [&high[..], extension], 1),
  ] {
    let refused = |first: u8| {
      let mut units: Vec<Vec<u8>> = units.iter().map(|unit| unit.to_vec()).collect();
      units[at] = with(&units[at], first);
      let mut all: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
      // Beside the PPS altered, its like unaltered would be another of its
      // identifier.
      if kind == UnitKind::SpsExtension {
        all.push(AVC_PPS);
      }
      Kind::Avcc.record(&annex_b(&all))
    };
    let kept = units[at][0] & 0x1F;
    let field = |field| Err(RecordError::Invalid { kind, field });
    assert_eq!(
      refused(0x80 | 0x60 | kept),
      field(Field::ForbiddenZeroBit),
      "{kind}"
    );
    assert_eq!(refused(kept), field(Field::NalRefIdc), "{kind}");
    for nal_ref_idc in 1..=3 {
      assert!(refused(nal_ref_idc << 5 | kept).is_ok(), "{kind}");
    }
  }
  // An SEI unit of each, which the record leaves out.
  for first in [0x86, 0x06] {
    assert!(
      Kind::Avcc
        .record(&annex_b(&[&sps, &[first, 0x05, 0x80], AVC_PPS]))
        .is_ok()
    );
  }
}

// ---------------------------------------------------------------------------
//  HEVC
// ---------------------------------------------------------------------------

/// An HEVC NAL unit header of `kind`, of the layer `layer`.
fn hevc_header(kind: u8, layer: u8) -> [u8; 2] {
  [kind << 1 | layer >> 5, (layer & 0x1F) << 3 | 1]
}

/// The laws' profile compatibility flags — Main's and Main 10's — and
/// constraint flags: progressive and frame only (H.265, 7.4.4).
const HEVC_FLAGS: (u32, u64) = (0x6000_0000, 0x9000_0000_0000);

/// `profile_tier_level(1, sub_layers)` (H.265, 7.3.3): Main at level 3.1,
/// no sub-layer's profile or level, of the profile compatibility flags and
/// the 48 constraint flags `flags`.
fn hevc_ptl_of(
  syntax: Syntax,
  sub_layers: u32,
  (compatibility, constraints): (u32, u64),
) -> Syntax {
  let syntax = syntax
    .u(0, 2)
    .u(0, 1)
    .u(1, 5)
    .u(u64::from(compatibility), 32)
    .u(constraints >> 32, 16)
    .u(constraints & 0xFFFF_FFFF, 32)
    .u(93, 8)
    .times(sub_layers, |syntax| syntax.u(0, 2));
  if sub_layers > 0 {
    syntax.u(0, (8 - sub_layers) * 2)
  } else {
    syntax
  }
}

/// An HEVC VPS of `sub_layers` sub-layers less one.
fn hevc_vps(sub_layers: u32) -> Vec<u8> {
  hevc_vps_of(sub_layers, HEVC_FLAGS)
}

/// [`hevc_vps`], its profile, tier and level of the flags `flags`
/// ([`hevc_ptl_of`]).
fn hevc_vps_of(sub_layers: u32, flags: (u32, u64)) -> Vec<u8> {
  let syntax = Syntax::default()
    .u(0, 4)
    .u(3, 2)
    .u(0, 6)
    .u(u64::from(sub_layers), 3)
    .u(1, 1)
    .u(0xFFFF, 16);
  unit(
    &hevc_header(32, 0),
    hevc_ptl_of(syntax, sub_layers, flags).u(0, 8),
  )
}

/// How an SPS's HRD parameters write a sub-layer's picture rate (H.265,
/// E.2.2).
#[derive(Clone, Copy)]
enum Rate {
  /// `fixed_pic_rate_general_flag` 1: `fixed_pic_rate_within_cvs_flag` is
  /// not written, and is 1.
  General,
  /// `fixed_pic_rate_general_flag` 0, `fixed_pic_rate_within_cvs_flag` 1.
  WithinCvs,
  /// Neither: `low_delay_hrd_flag` written, 0.
  Free,
  /// Neither, and `low_delay_hrd_flag` 1: no `cpb_cnt_minus1`.
  LowDelay,
}

/// What an HEVC SPS of the laws' writes.
#[derive(Clone, Copy)]
struct HevcSps {
  /// Its `sps_seq_parameter_set_id`.
  id: u32,
  sub_layers: u32,
  chroma: u32,
  luma: u32,
  chroma_depth: u32,
  order_count_bits: u32,
  short_term: u32,
  long_term: Option<u32>,
  /// Its VUI's HRD parameters, by their picture rate and `cpb_cnt_minus1`.
  hrd: Option<(Rate, u32)>,
  /// Its VUI's `min_spatial_segmentation_idc`.
  segmentation: Option<u32>,
  /// Its profile, tier and level's flags ([`hevc_ptl_of`]).
  flags: (u32, u64),
}

impl HevcSps {
  const PLAIN: Self = Self {
    id: 0,
    sub_layers: 0,
    chroma: 1,
    luma: 0,
    chroma_depth: 0,
    order_count_bits: 4,
    short_term: 1,
    long_term: None,
    hrd: None,
    segmentation: None,
    flags: HEVC_FLAGS,
  };

  /// The SPS (H.265, 7.3.2.2.1; its VUI, E.2.1; its HRD parameters, E.2.2).
  fn unit(self) -> Vec<u8> {
    let mut syntax = Syntax::default()
      .u(0, 4)
      .u(u64::from(self.sub_layers), 3)
      .u(1, 1);
    syntax = hevc_ptl_of(syntax, self.sub_layers, self.flags)
      .ue(self.id)
      .ue(self.chroma);
    if self.chroma == 3 {
      syntax = syntax.u(0, 1);
    }
    syntax = syntax
      .ue(64)
      .ue(64)
      .u(0, 1)
      .ue(self.luma)
      .ue(self.chroma_depth)
      .ue(self.order_count_bits)
      // Every sub-layer's ordering information.
      .u(1, 1)
      .times(self.sub_layers + 1, |syntax| syntax.ue(1).ue(0).ue(0))
      // The blocks' sizes; no scaling list, no AMP, no SAO, no PCM.
      .ue(0)
      .ue(1)
      .ue(0)
      .ue(1)
      .ue(0)
      .ue(0)
      .u(0, 4)
      .ue(self.short_term);
    for index in 0..self.short_term {
      if index > 0 {
        syntax = syntax.u(0, 1);
      }
      // One picture before, none after.
      syntax = syntax.ue(1).ue(0).ue(0).u(1, 1);
    }
    syntax = match self.long_term {
      None => syntax.u(0, 1),
      Some(count) => syntax.u(1, 1).ue(count).times(count, |syntax| {
        syntax.u(0, self.order_count_bits + 4).u(1, 1)
      }),
    };
    // No temporal motion vector prediction, no strong intra smoothing.
    syntax = syntax.u(0, 2);
    if self.hrd.is_none() && self.segmentation.is_none() {
      return unit(&hevc_header(33, 0), syntax.u(0, 2));
    }
    // The VUI: no aspect ratio, overscan, signal type or chroma location;
    // the three flags; no default display window.
    syntax = syntax.u(1, 1).u(0, 4).u(0, 3).u(0, 1);
    syntax = match self.hrd {
      None => syntax.u(0, 1),
      Some((rate, buffers)) => {
        // The timing, then the HRD parameters: the NAL's alone, no
        // sub-picture parameters, the scales and the lengths.
        let mut syntax = syntax
          .u(1, 1)
          .u(1, 32)
          .u(25, 32)
          .u(0, 1)
          .u(1, 1)
          .u(1, 1)
          .u(0, 1)
          .u(0, 1)
          .u(0, 8)
          .u(23, 15);
        for _ in 0..=self.sub_layers {
          syntax = match rate {
            Rate::General => syntax.u(1, 1).ue(0).ue(buffers),
            Rate::WithinCvs => syntax.u(0, 1).u(1, 1).ue(0).ue(buffers),
            Rate::Free => syntax.u(0, 2).u(0, 1).ue(buffers),
            Rate::LowDelay => syntax.u(0, 2).u(1, 1),
          };
          let buffers = if matches!(rate, Rate::LowDelay) {
            0
          } else {
            buffers
          };
          syntax = syntax.times(buffers + 1, |syntax| syntax.ue(999).ue(999).u(0, 1));
        }
        syntax
      }
    };
    syntax = match self.segmentation {
      None => syntax.u(0, 1),
      Some(idc) => syntax.u(1, 1).u(0, 3).ue(idc).ue(0).ue(0).ue(0).ue(0),
    };
    unit(&hevc_header(33, 0), syntax.u(0, 1))
  }
}

/// An HEVC PPS of identifier 0, of tiles or of wavefronts.
fn hevc_pps(tiles: bool, wavefronts: bool) -> Vec<u8> {
  hevc_pps_of(0, 0, tiles, wavefronts)
}

/// An HEVC PPS of identifier `id` and of SPS `sps`, of tiles or of
/// wavefronts (H.265, 7.3.2.3.1).
fn hevc_pps_of(id: u32, sps: u32, tiles: bool, wavefronts: bool) -> Vec<u8> {
  let syntax = Syntax::default()
    .ue(id)
    .ue(sps)
    .u(0, 7)
    .ue(0)
    .ue(0)
    .ue(0)
    .u(0, 3)
    .ue(0)
    .ue(0)
    .u(0, 4)
    .u(u64::from(tiles), 1)
    .u(u64::from(wavefronts), 1)
    .u(0, 8);
  unit(&hevc_header(34, 0), syntax)
}

/// The `hvcC` of `sps` between a VPS and a PPS, incomplete.
fn hvcc_of(sps: HevcSps) -> Result<Vec<u8>, RecordError> {
  Kind::Hvcc { complete: false }.record(&annex_b(&[
    &hevc_vps(sps.sub_layers),
    &sps.unit(),
    &hevc_pps(false, false),
  ]))
}

/// `min_spatial_segmentation_idc` and the parallelism type, as a record
/// holds them.
fn segmentation_of(record: &[u8]) -> (u16, u8) {
  (
    u16::from_be_bytes([record[13], record[14]]) & 0x0FFF,
    record[15] & 3,
  )
}

/// **Read by the standard.** An SPS whose HRD parameters set
/// `fixed_pic_rate_general_flag` writes no `fixed_pic_rate_within_cvs_flag`
/// — it is 1 — and writes `elemental_duration_in_tc_minus1` (H.265, E.2.2).
/// FFmpeg's writer reads a `low_delay_hrd_flag` there (`hevc.c` 269–279),
/// and every field after it out of place; the record holds the
/// `min_spatial_segmentation_idc` the stream holds, however its picture
/// rate is written.
#[test]
fn hvcc_reads_the_hrd_parameters_as_the_standard_writes_them() {
  for rate in [Rate::General, Rate::WithinCvs, Rate::Free, Rate::LowDelay] {
    for (sub_layers, buffers) in [(0, 0), (0, 3), (2, 1), (6, 31)] {
      let record = hvcc_of(HevcSps {
        sub_layers,
        hrd: Some((rate, buffers)),
        segmentation: Some(42),
        ..HevcSps::PLAIN
      })
      .expect("a record");
      assert_eq!(segmentation_of(&record).0, 42);
    }
  }
}

/// **Taken where FFmpeg refuses.** An SPS of 32 long-term reference
/// pictures, the most the standard allows (H.265, 7.4.3.2.1), which
/// FFmpeg's writer refuses (`hevc.c` 749–751); 33 is no SPS the standard
/// writes.
#[test]
fn hvcc_takes_the_standards_most_long_term_pictures() {
  let with = |count| {
    hvcc_of(HevcSps {
      long_term: Some(count),
      segmentation: Some(7),
      ..HevcSps::PLAIN
    })
  };
  // Read past them, to the VUI after.
  assert_eq!(segmentation_of(&with(32).expect("a record")).0, 7);
  assert_eq!(
    with(33),
    Err(RecordError::Invalid {
      kind: UnitKind::Sps,
      field: Field::LongTermRefPics
    })
  );
}

/// The parallelism type is the last PPS's — tiles 2, wavefronts 3, both 0,
/// neither 1 — and 0, with no segmentation, where no SPS declares one
/// within the record's twelve bits; the segmentation is the least declared.
/// **Read by the standard** at 4096, the first value past the field and
/// past the 4095 the standard allows (H.265, E.3.1): FFmpeg's writer takes
/// it for within the field (`MAX_SPATIAL_SEGMENTATION`, `hevc.c` 32),
/// writes its low twelve bits, 0, and keeps the parallelism type it writes
/// only of a segmentation (983–988); the record writes neither, and says
/// so ([`Hvcc::segmentation_dropped`]) — of the least past the field alone.
#[test]
fn hvcc_folds_the_segmentation_and_the_parallelism() {
  let record = |segmentations: &[Option<u32>], pps: &[(bool, bool)]| {
    let mut units = vec![hevc_vps(0)];
    units.extend(segmentations.iter().zip(0..).map(|(&segmentation, id)| {
      HevcSps {
        id,
        segmentation,
        ..HevcSps::PLAIN
      }
      .unit()
    }));
    units.extend(
      pps
        .iter()
        .zip(0..)
        .map(|(&(tiles, wavefronts), id)| hevc_pps_of(id, 0, tiles, wavefronts)),
    );
    let units: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
    let record = Kind::Hvcc { complete: true }
      .record(&annex_b(&units))
      .expect("a record");
    segmentation_of(&record)
  };
  assert_eq!(record(&[Some(9)], &[(false, false)]), (9, 1));
  assert_eq!(record(&[Some(9)], &[(true, false)]), (9, 2));
  assert_eq!(record(&[Some(9)], &[(false, true)]), (9, 3));
  assert_eq!(record(&[Some(9)], &[(true, true)]), (9, 0));
  assert_eq!(record(&[Some(9)], &[(true, false), (false, true)]), (9, 3));
  assert_eq!(
    record(&[Some(9), Some(4), Some(6)], &[(true, false)]),
    (4, 2)
  );
  assert_eq!(record(&[Some(9), None], &[(true, false)]), (9, 2));
  assert_eq!(record(&[Some(4095)], &[(true, false)]), (4095, 2));
  // None declared, none within the field, and none at all.
  assert_eq!(record(&[None], &[(true, false)]), (0, 0));
  assert_eq!(record(&[Some(4096)], &[(true, false)]), (0, 0));
  assert_eq!(record(&[Some(0)], &[(true, false)]), (0, 0));

  let dropped = |segmentations: &[Option<u32>]| {
    let mut units = vec![hevc_vps(0), hevc_pps(true, false)];
    units.extend(segmentations.iter().zip(0..).map(|(&segmentation, id)| {
      HevcSps {
        id,
        segmentation,
        ..HevcSps::PLAIN
      }
      .unit()
    }));
    let units: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
    let config = annex_b(&units);
    Hvcc::of(&config, true)
      .expect("a record")
      .segmentation_dropped()
  };
  assert!(dropped(&[Some(4096)]));
  assert!(dropped(&[Some(4096), None]));
  assert!(dropped(&[Some(5000), Some(4096)]));
  // The least within the field, or none declared: nothing dropped.
  for segmentations in [
    &[Some(4096), Some(4095)][..],
    &[Some(4096), Some(0)],
    &[Some(4095)],
    &[Some(0)],
    &[None],
  ] {
    assert!(!dropped(segmentations), "{segmentations:?}");
  }
}

/// **Every profile, tier and level's flags are folded, as FFmpeg folds
/// them** (`hvcc_update_ptl`, `hevc.c` 143, 149): a VPS and an SPS of other
/// profile compatibility and constraint flags — each of a flag the other
/// is not — make a record of the flags both hold. The record is the one
/// libavformat 63.1.102 (FFmpeg 9.0.2) writes of the configuration under
/// MP4's `hev1` and `hvc1` (`ff_isom_write_hvcc` through `movenc`).
///
/// PLANT: the record of the last one's flags (review 1's P11): the
/// compatibility and the constraints differ.
#[test]
fn hvcc_folds_every_profiles_flags_as_ffmpeg_folds_them() {
  let config = annex_b(&[
    &hevc_vps_of(0, (0x6000_0000, 0x9000_0000_0002)),
    &HevcSps {
      flags: (0x4000_0001, 0x9000_0000_0001),
      ..HevcSps::PLAIN
    }
    .unit(),
    &hevc_pps(false, false),
  ]);
  for (complete, record) in [
    (
      false,
      "0101400000009000000000005df000fcfdf8f800000f03200001001740010c01ffff01600000030090000003\
       000003025d0080210001001c42010101400000030190000003000003015da020810596baac12e08022000100\
       064401c0718001",
    ),
    (
      true,
      "0101400000009000000000005df000fcfdf8f800000f03a00001001740010c01ffff01600000030090000003\
       000003025d0080a10001001c42010101400000030190000003000003015da020810596baac12e080a2000100\
       064401c0718001",
    ),
  ] {
    let made = Kind::Hvcc { complete }.record(&config).expect("a record");
    assert_eq!(made, hex(record), "complete {complete}");
    // The compatibility flags, and the constraint flags, both PTLs hold.
    assert_eq!(made[2..6], 0x4000_0000_u32.to_be_bytes());
    assert_eq!(made[6..12], 0x9000_0000_0000_u64.to_be_bytes()[2..]);
  }
}

/// An incomplete record holds whatever parameter sets it is given, none
/// among them: one of a prefix SEI unit alone is its 23 bytes — every
/// compatibility and constraint flag set, as FFmpeg's writer leaves them
/// where no profile, tier and level lowered them (`hevc.c` 944–946) — and
/// the unit's array.
#[test]
fn hvcc_incomplete_holds_what_it_is_given() {
  let sei = [0x4E, 0x01, 0x05, 0x01, 0xAA, 0x80];
  let record = Kind::Hvcc { complete: false }
    .record(&annex_b(&[&sei]))
    .expect("a record");
  let mut expected = vec![1, 0];
  expected.extend_from_slice(&[0xFF; 10]);
  expected.extend_from_slice(&[0, 0xF0, 0, 0xFC, 0xFC, 0xF8, 0xF8, 0, 0, 3, 1]);
  expected.extend_from_slice(&[39, 0, 1, 0, 6]);
  expected.extend_from_slice(&sei);
  assert_eq!(record, expected);
  // Seventeen VPSs are more than a complete record holds, and no more than
  // an incomplete one counts.
  let many = annex_b(&copies(&hevc_vps(0), 17));
  assert!(Kind::Hvcc { complete: false }.record(&many).is_ok());
}

/// A prefix SEI unit of `messages`, each a payload type and its payload, its
/// RBSP's emulation prevention put in.
fn sei_unit(messages: &[(u32, &[u8])]) -> Vec<u8> {
  let mut rbsp = Vec::new();
  for &(kind, payload) in messages {
    for value in [kind as usize, payload.len()] {
      rbsp.extend(core::iter::repeat_n(0xFF, value / 255));
      rbsp.push((value % 255) as u8);
    }
    rbsp.extend_from_slice(payload);
  }
  rbsp.push(0x80);
  let mut unit = vec![0x4E, 0x01];
  let mut zeros = 0;
  for byte in rbsp {
    if zeros >= 2 && byte <= 3 {
      unit.push(3);
      zeros = 0;
    }
    unit.push(byte);
    zeros = if byte == 0 { zeros + 1 } else { 0 };
  }
  unit
}

/// **An HEVC record's SEI is said to come back with every picture where
/// FFmpeg's decoder hands it so, and only there** (Codex final review of
/// 8fbd3e0, 302): of a prefix SEI unit's messages, user data unregistered (5)
/// and 3D reference displays information (176), which it puts in its context
/// and on each frame, where a stream's it hands once or never; not the
/// mastering display (137), the content light level (144) nor the ambient
/// viewing environment (148), which it keeps for the pictures after them in a
/// stream too, nor any other, which it reads of a record as of a first packet.
/// Its messages read as FFmpeg reads them: the emulation prevention dropped,
/// types and sizes of more than one byte, user data of fewer than 16 bytes
/// refused, and a message that does not fit, or that the decoder refuses for
/// its bytes, ending the unit. A suffix SEI's messages FFmpeg hands none of.
/// Written out by hand.
///
/// PLANT: any SEI said; the kept ones said; a message after the first passed
/// over; the emulation prevention counted; a type's or a size's bytes of
/// `0xFF` read as one; a message refused for its bytes read on.
#[test]
fn hvcc_says_the_sei_ffmpeg_hands_with_every_picture() {
  let light: &[u8] = &[0x03, 0xE8, 0x01, 0x90];
  let display: &[u8] = &[0x33; 24];
  let ambient: &[u8] = &[0, 0, 0x7A, 0x12, 0x3D, 0x13, 0x40, 0x42];
  let user: &[u8] = &[0x2C; 20];
  let short: &[u8] = &[0x2C; 15];
  let zeros: &[u8] = &[0, 0, 0, 0];
  let long = [0x11; 300];
  for (what, messages, said) in [
    ("the light level", &[(144, light)][..], false),
    ("HDR10", &[(137, display), (144, light)], false),
    ("the ambient", &[(148, ambient)], false),
    ("user data", &[(5, user)], true),
    (
      "user data after HDR10",
      &[(137, display), (144, light), (5, user)],
      true,
    ),
    ("3D displays", &[(176, &[0x80, 0x40][..])], true),
    ("short user data", &[(5, short), (176, &[0x80][..])], false),
    ("zeros, then user data", &[(144, zeros), (5, user)], true),
    ("a type of two bytes", &[(255 + 5, user)], false),
    ("a size of two bytes", &[(144, &long[..]), (5, user)], true),
    // A message the decoder refuses for its bytes ends the unit.
    (
      "a short light level",
      &[(144, &light[..3]), (5, user)],
      false,
    ),
    (
      "a short display",
      &[(137, &display[..23]), (5, user)],
      false,
    ),
    ("no transfer", &[(147, &[][..]), (5, user)], false),
    ("a transfer", &[(147, &[16][..]), (5, user)], true),
    (
      "no illuminance",
      &[(148, &[0, 0, 0, 0, 0x3D, 0x13, 0x40, 0x42][..]), (5, user)],
      false,
    ),
    (
      "a light past",
      &[
        (148, &[0, 0, 0x7A, 0x12, 0xC3, 0x51, 0x40, 0x42][..]),
        (5, user),
      ],
      false,
    ),
    (
      "the ambient, then user data",
      &[(148, ambient), (5, user)],
      true,
    ),
    (
      "user data, then a short light level",
      &[(5, user), (144, &light[..3])],
      true,
    ),
  ] {
    let unit = sei_unit(messages);
    let config = annex_b(&[&unit]);
    let record = Hvcc::of(&config, false).expect("a record");
    assert!(record.holds_sei(), "{what}");
    assert_eq!(record.sei_repeated(), said, "{what}");
    // A suffix SEI's.
    let mut suffix = unit.clone();
    suffix[0] = 40 << 1;
    let config = annex_b(&[&suffix]);
    let record = Hvcc::of(&config, false).expect("a record");
    assert!(record.holds_sei(), "{what}: in a suffix SEI");
    assert!(!record.sei_repeated(), "{what}: in a suffix SEI");
  }
  // A message that does not fit ends the unit, the user data after it unread.
  let mut cut = sei_unit(&[(144, light)]);
  // Its size, four, made forty.
  cut[3] = 40;
  cut.pop();
  cut.extend(sei_unit(&[(5, user)])[2..].iter());
  let config = annex_b(&[&cut]);
  let record = Hvcc::of(&config, false).expect("a record");
  assert!(!record.sei_repeated());
}

/// A complete record declares its parameter sets' arrays complete, and no
/// other array; an incomplete one none.
#[test]
fn hvcc_declares_its_parameter_sets_arrays_complete() {
  let sei = [0x4E, 0x01, 0x05, 0x01, 0xAA, 0x80];
  let suffix = [0x50, 0x01, 0x05, 0x01, 0xAA, 0x80];
  let config = annex_b(&[
    &suffix,
    &sei,
    &hevc_pps(false, false),
    &HevcSps::PLAIN.unit(),
    &hevc_vps(0),
  ]);
  let arrays = |complete: bool| {
    let record = Kind::Hvcc { complete }.record(&config).expect("a record");
    let mut kinds = Vec::new();
    let mut at = 23;
    for _ in 0..record[22] {
      kinds.push(record[at]);
      let count = u16::from_be_bytes([record[at + 1], record[at + 2]]);
      at += 3;
      for _ in 0..count {
        at += 2 + usize::from(u16::from_be_bytes([record[at], record[at + 1]]));
      }
    }
    assert_eq!(at, record.len(), "the arrays fill the record");
    kinds
  };
  // In the record's order, whatever the configuration's.
  assert_eq!(arrays(true), [0x80 | 32, 0x80 | 33, 0x80 | 34, 39, 40]);
  assert_eq!(arrays(false), [32, 33, 34, 39, 40]);
}

#[test]
fn hvcc_refuses_by_name() {
  use RecordError as E;
  use UnitKind::{Pps, PrefixSei, Sps, Vps};
  let (vps, sps, pps) = (hevc_vps(0), HevcSps::PLAIN.unit(), hevc_pps(false, false));
  let complete = Kind::Hvcc { complete: true };
  let incomplete = Kind::Hvcc { complete: false };
  let refusal = |units: &[&[u8]]| complete.refusal(&annex_b(units));
  assert!(complete.record(&annex_b(&[&vps, &sps, &pps])).is_ok());
  // A record is no Annex B configuration.
  let record = complete
    .record(&annex_b(&[&vps, &sps, &pps]))
    .expect("a record");
  assert_eq!(complete.refusal(&record), E::NotAnnexB);
  assert_eq!(incomplete.refusal(&[]), E::NotAnnexB);

  assert_eq!(refusal(&[&sps, &pps]), E::Missing(Vps));
  assert_eq!(refusal(&[&vps, &pps]), E::Missing(Sps));
  assert_eq!(refusal(&[&vps, &sps]), E::Missing(Pps));
  for (unit, others, kind, most) in [
    (&vps, [&sps, &pps], Vps, 16),
    (&sps, [&vps, &pps], Sps, 16),
    (&pps, [&vps, &sps], Pps, 64),
  ] {
    let with = |count: usize| {
      let units = [&copies(unit, count)[..], &[&others[0][..], &others[1][..]]].concat();
      complete.record(&annex_b(&units))
    };
    assert!(with(most).is_ok(), "{kind:?}");
    assert_eq!(with(most + 1), Err(E::TooMany { kind, most }));
  }

  // A unit past the record's 16-bit length, and one more than its count.
  let sei = |len: usize| sized(&[0x4E, 0x01], len);
  assert!(incomplete.record(&annex_b(&[&sei(65_535)])).is_ok());
  assert_eq!(
    incomplete.refusal(&annex_b(&[&sei(65_536)])),
    E::UnitTooLong {
      kind: PrefixSei,
      len: 65_536
    }
  );
  if !cfg!(miri) {
    let many = |count: usize| incomplete.record(&annex_b(&copies(&[0x4E, 0x01, 0x80], count)));
    assert!(many(65_535).is_ok());
    assert_eq!(
      many(65_536),
      Err(E::TooMany {
        kind: PrefixSei,
        most: 65_535
      })
    );
  }

  // A unit of a layer above the base.
  let layered = |unit: &[u8]| [&hevc_header((unit[0] >> 1) & 0x3F, 1)[..], &unit[2..]].concat();
  assert_eq!(refusal(&[&vps, &layered(&sps), &pps]), E::UpperLayer(Sps));
  assert_eq!(
    refusal(&[&vps, &sps, &pps, &layered(&[0x4E, 0x01, 0x80])]),
    E::UpperLayer(PrefixSei)
  );
  // And one of a layer above it that no record keeps is no matter.
  assert!(
    complete
      .record(&annex_b(&[&vps, &sps, &pps, &hevc_header(19, 1)]))
      .is_ok()
  );

  // A parameter set that ends before the record's fields: of its header's
  // first byte alone, and cut short of them — a VPS before its level, which
  // is the last of it the record reads, an SPS and a PPS before their ends.
  assert_eq!(refusal(&[&vps, &[0x42], &pps]), E::Truncated(Sps));
  for (unit, kind, short) in [(&vps, Vps, 3), (&sps, Sps, 2), (&pps, Pps, 2)] {
    for len in [2, 3, unit.len() / 2, unit.len() - short] {
      let units: Vec<&[u8]> = [&vps, &sps, &pps]
        .into_iter()
        .map(|other| {
          if core::ptr::eq(other, unit) {
            &other[..len]
          } else {
            &other[..]
          }
        })
        .collect();
      assert_eq!(refusal(&units), E::Truncated(kind), "{kind:?} of {len}");
    }
  }

  let invalid = |sps: HevcSps, field| {
    assert_eq!(hvcc_of(sps), Err(E::Invalid { kind: Sps, field }));
  };
  let plain = HevcSps::PLAIN;
  invalid(HevcSps { chroma: 4, ..plain }, Field::ChromaFormat);
  invalid(HevcSps { luma: 9, ..plain }, Field::BitDepth);
  invalid(
    HevcSps {
      chroma_depth: 9,
      ..plain
    },
    Field::BitDepth,
  );
  invalid(
    HevcSps {
      order_count_bits: 13,
      ..plain
    },
    Field::PicOrderCntLsb,
  );
  invalid(
    HevcSps {
      short_term: 65,
      ..plain
    },
    Field::ShortTermRefPicSets,
  );
  invalid(
    HevcSps {
      hrd: Some((Rate::Free, 32)),
      ..plain
    },
    Field::CpbCount,
  );
  // Each at its most is taken.
  for sps in [
    HevcSps { chroma: 3, ..plain },
    HevcSps {
      luma: 7,
      chroma_depth: 7,
      ..plain
    },
    HevcSps {
      order_count_bits: 12,
      ..plain
    },
    HevcSps {
      short_term: 64,
      ..plain
    },
    HevcSps {
      sub_layers: 6,
      ..plain
    },
  ] {
    assert!(hvcc_of(sps).is_ok());
  }
  // Eight sub-layers, of a VPS and of an SPS: the three bits after the
  // VPS's twelve, and after the SPS's four.
  let mut eight = vps.clone();
  eight[3] |= 0x0E;
  assert_eq!(
    refusal(&[&eight, &sps, &pps]),
    E::Invalid {
      kind: Vps,
      field: Field::SubLayers
    }
  );
  let mut eight = sps.clone();
  eight[2] |= 0x0E;
  assert_eq!(
    refusal(&[&vps, &eight, &pps]),
    E::Invalid {
      kind: Sps,
      field: Field::SubLayers
    }
  );
}

/// Each kept unit's header as H.265 requires it (7.4.2.2) — a
/// `forbidden_zero_bit` of 0; a `nuh_layer_id` short of the reserved 63; a
/// `nuh_temporal_id_plus1` not 0, and of a VPS and an SPS 1 — a field each,
/// refused by its name, before a layer above the base is; a PPS and an SEI
/// unit may be of a higher sub-layer. The review's `bad-tid` configuration,
/// x265's of its SPS's `nuh_temporal_id_plus1` 0, is the SPS's here.
#[test]
fn hvcc_refuses_a_header_by_its_field() {
  use UnitKind::{Pps, PrefixSei, Sps, SuffixSei, Vps};
  let units = [
    hevc_vps(0),
    HevcSps::PLAIN.unit(),
    hevc_pps(false, false),
    vec![0x4E, 0x01, 0x05, 0x01, 0xAA, 0x80],
    vec![0x50, 0x01, 0x05, 0x01, 0xAA, 0x80],
  ];
  for (at, kind) in [Vps, Sps, Pps, PrefixSei, SuffixSei]
    .into_iter()
    .enumerate()
  {
    let with = |first: u8, second: u8| {
      let mut units = units.clone();
      units[at][0] = first;
      units[at][1] = second;
      let units: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
      Kind::Hvcc { complete: true }.record(&annex_b(&units))
    };
    let (first, second) = (units[at][0], units[at][1]);
    let field = |field| Err(RecordError::Invalid { kind, field });
    assert_eq!(
      with(first | 0x80, second),
      field(Field::ForbiddenZeroBit),
      "{kind}"
    );
    assert_eq!(
      with(first | 1, second | 0xF8),
      field(Field::LayerId),
      "{kind}"
    );
    assert_eq!(
      with(first, second & 0xF8),
      field(Field::TemporalId),
      "{kind}"
    );
    // Of a layer above the base, the field first.
    assert_eq!(
      with(first | 1, second & 0xF8),
      field(Field::TemporalId),
      "{kind}"
    );
    assert_eq!(
      with(first, second | 0x08),
      Err(RecordError::UpperLayer(kind)),
      "{kind}"
    );
    let higher = with(first, second & 0xF8 | 2);
    if at < 2 {
      assert_eq!(higher, field(Field::TemporalId), "{kind}");
    } else {
      assert!(higher.is_ok(), "{kind}");
    }
    assert!(with(first, second).is_ok(), "{kind}");
  }
}

/// The bit depths the record writes are the last SPS's, in three bits each:
/// sixteen bits there is past them, and sixteen bits before it is not.
#[test]
fn hvcc_holds_the_last_spss_bit_depths_to_its_field() {
  let deep = |id, luma, chroma_depth| {
    HevcSps {
      id,
      luma,
      chroma_depth,
      ..HevcSps::PLAIN
    }
    .unit()
  };
  let record = |spss: &[&[u8]]| {
    let (vps, pps) = (hevc_vps(0), hevc_pps(false, false));
    Kind::Hvcc { complete: true }.record(&annex_b(&[&[&vps[..]], spss, &[&pps[..]]].concat()))
  };
  let past = Err(RecordError::Unrepresentable {
    kind: UnitKind::Sps,
    field: Field::BitDepth,
  });
  assert_eq!(record(&[&deep(0, 8, 0)]), past);
  assert_eq!(record(&[&deep(0, 0, 8)]), past);
  assert_eq!(record(&[&deep(0, 2, 2), &deep(1, 8, 8)]), past);
  let record = record(&[&deep(0, 8, 8), &deep(1, 4, 2)]).expect("a record");
  assert_eq!(record[17..19], [0xF8 | 4, 0xF8 | 2]);
}

// ---------------------------------------------------------------------------
//  VVC
// ---------------------------------------------------------------------------

/// A VVC NAL unit header of `kind`.
fn vvc_header(kind: u8) -> [u8; 2] {
  [0, kind << 3 | 1]
}

/// A `general_constraints_info()` that writes its constraints (H.266,
/// 7.3.3.2: `gci_present_flag` 1).
#[derive(Clone, Copy, Debug)]
struct Gci {
  /// The 71 constraint bits, the first the highest.
  constraints: u128,
  /// `gci_num_additional_bits`: each bit it counts 1, but every third from
  /// the first.
  additional: u32,
}

impl Gci {
  /// `syntax`, then the structure's bits from its `gci_present_flag` to its
  /// last additional bit: its alignment is the caller's.
  fn syntax(self, syntax: Syntax) -> Syntax {
    let syntax = syntax
      .u(1, 1)
      .u((self.constraints >> 64) as u64, 7)
      .u(self.constraints as u64, 64)
      .u(u64::from(self.additional), 8);
    (0..self.additional).fold(syntax, |syntax, bit| syntax.u(u64::from(bit % 3 != 0), 1))
  }

  /// Its bits from its `gci_present_flag` to its last additional bit.
  fn bits(self) -> Vec<bool> {
    self.syntax(Syntax::default()).0
  }
}

/// The laws' general constraint information: of no constraint, and of
/// constraints whose first and last bits are 1 and of no additional bit,
/// of six — `gci_num_additional_bits` past 5, the six flags of H.266's
/// second edition — of thirteen, and of 255, the most.
const GCIS: [Gci; 5] = [
  Gci {
    constraints: 0,
    additional: 0,
  },
  Gci {
    constraints: 0x6C_D3A5_0F96_E187_2B4D,
    additional: 0,
  },
  Gci {
    constraints: 0x6C_D3A5_0F96_E187_2B4D,
    additional: 6,
  },
  Gci {
    constraints: 0x6C_D3A5_0F96_E187_2B4D,
    additional: 13,
  },
  Gci {
    constraints: 0x6C_D3A5_0F96_E187_2B4D,
    additional: 255,
  },
];

/// `profile_tier_level(1, max_tid)` (H.266, 7.3.3.1): Main 10 at level
/// 3.1, frame only, the general constraint information `gci` where it
/// writes one, the level of each sub-layer in `levels` — from the lowest —
/// and `sub_profiles`.
fn vvc_ptl(
  syntax: Syntax,
  gci: Option<Gci>,
  levels: &[Option<u8>],
  sub_profiles: &[u32],
) -> Syntax {
  let syntax = syntax.u(1, 7).u(0, 1).u(51, 8).u(1, 1).u(0, 1);
  let mut syntax = match gci {
    None => syntax.u(0, 1),
    Some(gci) => gci.syntax(syntax),
  }
  .aligned();
  for level in levels.iter().rev() {
    syntax = syntax.u(u64::from(level.is_some()), 1);
  }
  syntax = syntax.aligned();
  for level in levels.iter().rev().flatten() {
    syntax = syntax.u(u64::from(*level), 8);
  }
  syntax = syntax.u(sub_profiles.len() as u64, 8);
  for &sub_profile in sub_profiles {
    syntax = syntax.u(u64::from(sub_profile), 32);
  }
  syntax
}

/// A VVC VPS of one layer, of the sub-layers `levels` counts less one
/// (H.266, 7.3.2.3): neither `vps_default_ptl_dpb_hrd_max_tid_flag` nor a
/// `vps_ptl_max_tid` is written of one layer, and its profile, tier and
/// level is of every sub-layer.
fn vvc_vps(levels: &[Option<u8>]) -> Vec<u8> {
  vvc_vps_of(levels, None, &[])
}

/// [`vvc_vps`], its profile, tier and level of the general constraint
/// information `gci` where it writes one, and of `sub_profiles`.
fn vvc_vps_of(levels: &[Option<u8>], gci: Option<Gci>, sub_profiles: &[u32]) -> Vec<u8> {
  let syntax = Syntax::default()
    .u(1, 4)
    .u(0, 6)
    .u(levels.len() as u64, 3)
    .u(0, 6)
    .aligned();
  unit(
    &vvc_header(14),
    vvc_ptl(syntax, gci, levels, sub_profiles).u(0, 8),
  )
}

/// What a VVC SPS of the laws' writes.
#[derive(Clone, Copy)]
struct VvcSps {
  /// Its `sps_seq_parameter_set_id`; it names no VPS.
  id: u8,
  sub_layers: u32,
  /// Whether it writes a profile, tier and level.
  profile: bool,
  width: u32,
  height: u32,
  depth: u32,
  /// `sps_num_subpics_minus1`, where it writes subpicture information.
  subpictures: Option<u32>,
  /// Its profile, tier and level's sub-profiles, where it writes one.
  sub_profiles: &'static [u32],
  /// Its profile, tier and level's general constraint information, where
  /// it writes one.
  gci: Option<Gci>,
}

impl VvcSps {
  const PLAIN: Self = Self {
    id: 0,
    sub_layers: 0,
    profile: false,
    width: 64,
    height: 64,
    depth: 2,
    subpictures: None,
    sub_profiles: &[],
    gci: None,
  };

  /// The SPS (H.266, 7.3.2.4), 4:2:0 in coding tree blocks of 128.
  fn unit(self) -> Vec<u8> {
    let mut syntax = Syntax::default()
      .u(u64::from(self.id), 4)
      .u(0, 4)
      .u(u64::from(self.sub_layers), 3)
      .u(1, 2)
      .u(2, 2)
      .u(u64::from(self.profile), 1);
    if self.profile {
      let levels = vec![None; self.sub_layers as usize];
      syntax = vvc_ptl(syntax, self.gci, &levels, self.sub_profiles);
    }
    // No gradual decoding refresh, no reference picture resampling; the
    // picture; no conformance window.
    syntax = syntax.u(0, 2).ue(self.width).ue(self.height).u(0, 1);
    syntax = match self.subpictures {
      None => syntax.u(0, 1),
      // One subpicture: no layout, an id of one bit, no mapping.
      Some(0) => syntax.u(1, 1).ue(0).ue(0).u(0, 1),
      // More, each independent and of one size — the picture's one coding
      // tree block, so of no position written — of ids of ten bits, no
      // mapping.
      Some(subpictures) => syntax.u(1, 1).ue(subpictures).u(1, 1).u(1, 1).ue(9).u(0, 1),
    };
    unit(&vvc_header(15), syntax.ue(self.depth).u(0, 8))
  }
}

/// A VVC PPS of identifier 0 and of SPS 0, which ends past the two (H.266,
/// 7.3.2.5: six bits, then four).
const VVC_PPS: &[u8] = &[0, 16 << 3 | 1, 0x00, 0x20];

/// The `vvcC` of `units`, complete.
fn vvcc_of(units: &[&[u8]]) -> Result<Vec<u8>, RecordError> {
  Kind::Vvcc { complete: true }.record(&annex_b(units))
}

/// A record of no profile, tier and level is its first byte and its
/// arrays: neither the picture's size nor the bit depth is written, and
/// neither is held to a field.
#[test]
fn vvcc_without_a_profile_writes_no_picture() {
  let sps = VvcSps {
    width: 70_000,
    height: 70_000,
    depth: 8,
    ..VvcSps::PLAIN
  }
  .unit();
  let record = vvcc_of(&[&sps, VVC_PPS]).expect("a record");
  let mut expected = vec![0xFE, 2, 0x80 | 15, 0, 1, 0, sps.len() as u8];
  expected.extend_from_slice(&sps);
  expected.extend_from_slice(&[0x80 | 16, 0, 1, 0, VVC_PPS.len() as u8]);
  expected.extend_from_slice(VVC_PPS);
  assert_eq!(record, expected);
}

/// A record of a profile, tier and level writes the largest picture of its
/// SPSs and the last one's bit depth, each held to its field.
#[test]
fn vvcc_holds_the_picture_and_the_bit_depth_to_their_fields() {
  let sps = |sps: VvcSps| sps.unit();
  let profiled = VvcSps {
    profile: true,
    ..VvcSps::PLAIN
  };
  let past = |field| {
    Err(RecordError::Unrepresentable {
      kind: UnitKind::Sps,
      field,
    })
  };
  let wide = sps(VvcSps {
    width: 65_536,
    ..profiled
  });
  let tall = sps(VvcSps {
    height: 65_536,
    ..profiled
  });
  let deep = sps(VvcSps {
    depth: 8,
    ..profiled
  });
  let plain = sps(profiled);
  let second = VvcSps { id: 1, ..profiled };
  assert_eq!(vvcc_of(&[&wide, VVC_PPS]), past(Field::PictureWidth));
  assert_eq!(vvcc_of(&[&tall, VVC_PPS]), past(Field::PictureHeight));
  assert_eq!(vvcc_of(&[&deep, VVC_PPS]), past(Field::BitDepth));
  // The largest picture is any SPS's; the bit depth the last one's.
  assert_eq!(
    vvcc_of(&[&wide, &sps(second), VVC_PPS]),
    past(Field::PictureWidth)
  );
  assert_eq!(
    vvcc_of(&[&plain, &sps(VvcSps { depth: 8, ..second }), VVC_PPS]),
    past(Field::BitDepth)
  );
  assert!(vvcc_of(&[&deep, &sps(second), VVC_PPS]).is_ok());
  // A profile, tier and level any unit writes: a VPS's, beside an SPS that
  // writes none.
  let bare = sps(VvcSps {
    width: 65_536,
    ..VvcSps::PLAIN
  });
  assert_eq!(
    vvcc_of(&[&vvc_vps(&[]), &bare, VVC_PPS]),
    past(Field::PictureWidth)
  );
  // Each at its most.
  let most = sps(VvcSps {
    width: 65_535,
    height: 65_535,
    depth: 7,
    ..profiled
  });
  let record = vvcc_of(&[&most, VVC_PPS]).expect("a record");
  // One sub-layer, a frame rate not known constant, 4:2:0; then the bit
  // depth.
  assert_eq!(record[..4], [0xFF, 0x00, 0x11, 7 << 5 | 0x1F]);
  // A byte of constraint information; Main 10, level 3.1, frame only; no
  // sub-profile; the picture; no frame rate.
  assert_eq!(
    record[4..15],
    [1, 2, 51, 0x80, 0, 0xFF, 0xFF, 0xFF, 0xFF, 0, 0]
  );
}

/// **Read by the standard.** A VPS of one layer writes no
/// `vps_default_ptl_dpb_hrd_max_tid_flag`: it is 1, and its profile, tier
/// and level is of every sub-layer the VPS declares (H.266, 7.4.3.3).
/// FFmpeg's writer takes the flag for 0 and reads three bits of a
/// `vps_ptl_max_tid` no such VPS writes (`vvc.c` 260–263, 313–316); the
/// record holds the sub-layers' levels the stream holds.
#[test]
fn vvcc_reads_a_one_layer_vps_as_the_standard_writes_it() {
  let sps = VvcSps::PLAIN.unit();
  let record = vvcc_of(&[&vvc_vps(&[Some(35), None, Some(19)]), &sps, VVC_PPS]).expect("a record");
  // Four sub-layers; a byte of constraint information; the profile and
  // tier, the level, the flags.
  assert_eq!(record[..7], [0xFF, 0x00, 0x41, 2 << 5 | 0x1F, 1, 2, 51]);
  assert_eq!(record[7], 0x80);
  // The lower sub-layers' level flags, the highest's at bit 7 and on down,
  // and the levels from the highest written down.
  assert_eq!(record[8..11], [0b1010_0000, 19, 35]);
  // No sub-profile; the picture; no frame rate.
  assert_eq!(record[11..18], [0, 0, 64, 0, 64, 0, 0]);
}

/// A reader of a `vvcC`, transcribed by [`vvcc_reading`].
#[derive(Clone, Copy, Debug)]
enum VvccReader {
  /// `cbs_h266_split_fragment` (`libavcodec/cbs_h266.c` 274–320, FFmpeg
  /// 9.0.1 and 9.0.2): its decoder's, which skips what it does not need.
  Cbs,
  /// `vvc_extradata_to_annexb` (`libavcodec/bsf/vvc_mp4toannexb.c` 40–191,
  /// FFmpeg 9.0.1 and 9.0.2): its bitstream filter's, which reads the
  /// sub-layers' level flags and skips none of the levels they count.
  Bsf,
  /// `gf_odf_vvc_cfg_read_bs` (GPAC `src/odf/descriptors.c` 1295–1400, at
  /// 9477477031be).
  Gpac,
}

/// What a reader of a `vvcC` takes each field for: the bytes it reads
/// there, or skips.
#[derive(Debug, PartialEq, Eq)]
struct VvccReading {
  /// `num_bytes_constraint_info`.
  constraint_bytes: u8,
  /// `general_constraint_info` as GPAC holds it: its first
  /// `num_bytes_constraint_info - 1` bytes, then its last six bits. Empty
  /// of FFmpeg's readers, which hold none of it.
  constraints: Vec<u8>,
  /// The sub-layers' level flags, of a record of more than one sub-layer.
  flags: Option<u8>,
  /// The levels the flags count, from the highest sub-layer's down.
  levels: Vec<u8>,
  sub_profiles: Vec<u32>,
  /// The picture's width and height, and the average frame rate.
  picture: [u16; 3],
  /// Each array's type, and its units.
  arrays: Vec<(u8, Vec<Vec<u8>>)>,
}

/// `reader`'s reading of the `vvcC` `record`: `None` where it runs out of
/// bytes, refuses the record, or does not end at the record's end.
fn vvcc_reading(record: &[u8], reader: VvccReader) -> Option<VvccReading> {
  use VvccReader::{Bsf, Cbs, Gpac};
  // The record's bits, from the first byte's highest.
  let mut at = 0_usize;
  let mut bits = |count: usize| -> Option<u64> {
    let mut value = 0;
    for _ in 0..count {
      let bit = record.get(at / 8)? >> (7 - at % 8) & 1;
      value = value << 1 | u64::from(bit);
      at += 1;
    }
    Some(value)
  };
  let mut reading = VvccReading {
    constraint_bytes: 0,
    constraints: Vec::new(),
    flags: None,
    levels: Vec::new(),
    sub_profiles: Vec::new(),
    picture: [0; 3],
    arrays: Vec::new(),
  };
  // reserved, LengthSizeMinusOne, ptl_present_flag.
  if bits(8)? & 1 == 1 {
    // ols_idx, num_sublayers, constant_frame_rate, chroma_format_idc.
    let sub_layers = bits(16)? >> 4 & 7;
    bits(8)?; // bit_depth_minus8, reserved
    reading.constraint_bytes = (bits(8)? & 0x3F) as u8;
    let count = usize::from(reading.constraint_bytes);
    bits(16)?; // general_profile_idc, general_tier_flag, general_level_idc
    match reader {
      // The field by its count.
      Cbs => {
        bits(8 * count)?;
      }
      // The two flags' byte, then the field's count less one bytes.
      Bsf => {
        bits(8 * count.max(1))?;
      }
      // The two flags; then the field's first count less one bytes and its
      // last six bits; or, of a count of 0, six bits.
      Gpac => {
        bits(2)?;
        for _ in 1..count {
          reading.constraints.push(bits(8)? as u8);
        }
        let last = bits(6)? as u8;
        if count > 0 {
          reading.constraints.push(last);
        }
      }
    }
    if sub_layers > 1 {
      let flags = bits(8)? as u8;
      reading.flags = Some(flags);
      if !matches!(reader, Bsf) {
        // Of sub-layer `i` from the highest lower one down: its flag at
        // bit `7 - (num_sublayers - 2 - i)`, and its level where that is 1.
        let present = (0..sub_layers - 1).filter(|i| flags >> (7 - (sub_layers - 2 - i)) & 1 == 1);
        for _ in present {
          reading.levels.push(bits(8)? as u8);
        }
      }
    }
    for _ in 0..bits(8)? {
      reading.sub_profiles.push(bits(32)? as u32);
    }
    for field in &mut reading.picture {
      *field = bits(16)? as u16;
    }
  }
  for _ in 0..bits(8)? {
    // array_completeness, reserved, NAL_unit_type.
    let kind = (bits(8)? & 0x1F) as u8;
    if matches!(reader, Bsf) && !matches!(kind, 12..=16 | 23 | 24) {
      return None;
    }
    // Of the decoding capability information and the operating point
    // information, one unit and no count.
    let units = if matches!(kind, 12 | 13) {
      1
    } else {
      bits(16)?
    };
    let mut array = Vec::new();
    for _ in 0..units {
      let len = bits(16)? as usize;
      let refused = match reader {
        Cbs => false,
        Bsf => len == 0,
        Gpac => len < 2,
      };
      if refused {
        return None;
      }
      let mut unit = Vec::with_capacity(len);
      for _ in 0..len {
        unit.push(bits(8)? as u8);
      }
      array.push(unit);
    }
    reading.arrays.push((kind, array));
  }
  (at == 8 * record.len()).then_some(reading)
}

/// The arrays FFmpeg's decoder's reader finds in a `vvcC`, by their units'
/// type ([`VvccReader::Cbs`]).
fn ffmpegs_reading(record: &[u8]) -> Option<Vec<u8>> {
  let reading = vvcc_reading(record, VvccReader::Cbs)?;
  Some(reading.arrays.iter().map(|&(kind, _)| kind).collect())
}

/// **Written as 14496-15 writes it, and as FFmpeg reads it.** The lower
/// sub-layers' level flags of `VvcPTLRecord` are written from the highest
/// sub-layer's, at bit 7, down, then `ptl_reserved_zero_bit`s — as GPAC
/// writes them, and as FFmpeg's readers read them (`cbs_h266.c` 287–295,
/// `bsf/vvc_mp4toannexb.c` 103–109). FFmpeg's writer sets them at the low
/// bits (`vvc.c` 740–748), and its own reader then counts other levels than
/// it wrote and loses the parameter sets. Of every count of sub-layers and
/// every set of levels written, FFmpeg's reading of the record finds its
/// VPS, its SPS and its PPS, and nothing after them.
#[test]
fn vvcc_writes_the_sub_layers_level_flags_as_ffmpegs_readers_read_them() {
  let sps = VvcSps::PLAIN.unit();
  // One lower sub-layer to six, the most a parameter set declares less one.
  for lower in 1..=6 {
    for present in 0..1_u32 << lower {
      // Sub-layer `i`'s level, of those below the highest, where `present`
      // sets bit `i`.
      let levels: Vec<Option<u8>> = (0..lower)
        .map(|i| (present >> i & 1 == 1).then_some(16 + i as u8))
        .collect();
      let record = vvcc_of(&[&vvc_vps(&levels), &sps, VVC_PPS]).expect("a record");
      let what = format!("{} sub-layers, levels {levels:?}", lower + 1);
      assert_eq!(
        ffmpegs_reading(&record),
        Some(vec![14, 15, 16]),
        "{what}: FFmpeg's reader finds the parameter sets"
      );
      let expected_flags = (0..lower)
        .filter(|&i| levels[i].is_some())
        .fold(0_u8, |flags, i| flags | 0x80 >> (lower - 1 - i));
      assert_eq!(record[8], expected_flags, "{what}: the flags");
      let written: Vec<u8> = levels.iter().rev().flatten().copied().collect();
      assert_eq!(record[9..9 + written.len()], written, "{what}: the levels");
    }
  }
}

/// **The sub-profiles are FFmpeg's fold** (`vvcc_update_ptl`, `vvc.c`
/// 168–175): of two SPSs' profiles, tiers and levels, of two sub-profiles
/// and of one, the record holds as many as the most — the last one's, and
/// past its count the zeros its own array holds there. The record is the
/// one libavformat 63.1.102 (FFmpeg 9.0.2) writes of the configuration
/// under MP4's `vvc1` and `vvi1` (`ff_isom_write_vvcc` through `movenc`),
/// but its `constant_frame_rate`, 0 here and 1 there (the third byte).
///
/// PLANT: the fewest sub-profiles kept (review 1's P15): one.
#[test]
fn vvcc_holds_the_most_sub_profiles_as_ffmpeg_folds_them() {
  let first = VvcSps {
    profile: true,
    sub_profiles: &[0x1111_1111, 0x2222_2222],
    ..VvcSps::PLAIN
  }
  .unit();
  let second = VvcSps {
    id: 1,
    profile: true,
    sub_profiles: &[0x3333_3333],
    ..VvcSps::PLAIN
  }
  .unit();
  let config = annex_b(&[&first, &second, VVC_PPS]);
  for (complete, record) in [
    (
      true,
      "ff00115f01023380023333333300000000004000400000028f000200160079000d0233800211111111222222\
       2200820411804000120079100d0233800133333333008204118040900001000400810020",
    ),
    (
      false,
      "ff00115f01023380023333333300000000004000400000020f000200160079000d0233800211111111222222\
       2200820411804000120079100d0233800133333333008204118040100001000400810020",
    ),
  ] {
    let made = Kind::Vvcc { complete }.record(&config).expect("a record");
    assert_eq!(made, hex(record), "complete {complete}");
    // Two sub-profiles: the second SPS's, then a zero.
    assert_eq!(made[8..17], [2, 0x33, 0x33, 0x33, 0x33, 0, 0, 0, 0]);
  }
}

/// **Written as 14496-15 lays it out** (`VvcPTLRecord`: after the
/// frame-only and multilayer flags, `general_constraint_info` of
/// `8 * num_bytes_constraint_info - 2` bits): the general constraint
/// information of a profile, tier and level that writes it is
/// `general_constraints_info()` as the stream writes it (H.266, 7.3.3.2) —
/// its `gci_present_flag`, the 71 constraint bits,
/// `gci_num_additional_bits` and the bits it counts — then zeros to the
/// byte; and the fields past it, to the arrays, are those of the record of
/// the same stream with no general constraint information, moved. Of
/// several profiles, tiers and levels: [the fold's own
/// law](vvcc_folds_the_general_constraint_information_as_14496_15_folds_it).
///
/// PLANT: FFmpeg's nine bytes (`vvc.c` 194–202, 717–738); the count a byte
/// short; the additional bits dropped.
#[test]
fn vvcc_writes_the_general_constraint_information_as_14496_15_lays_it_out() {
  let sps = VvcSps::PLAIN.unit();
  let levels = [Some(35), None, Some(19)];
  let sub_profiles = [0x1234_5678, 0x9ABC_DEF0];
  let record_of = |gci| {
    let vps = vvc_vps_of(&levels, gci, &sub_profiles);
    vvcc_of(&[&vps, &sps, VVC_PPS]).expect("a record")
  };
  let without = record_of(None);
  // A byte of constraint information; Main 10, level 3.1; the flags' byte,
  // frame only. Then the sub-layers' level flags, two levels, the
  // sub-profiles' count and two, the picture and the frame rate: 18 bytes
  // to the arrays.
  assert_eq!(without[4..8], [1, 2, 51, 0x80]);
  let fields = &without[8..8 + 18];
  assert_eq!(fields[..4], [0b1010_0000, 19, 35, 2]);
  for (gci, count) in GCIS.into_iter().zip([11, 11, 11, 12, 43]) {
    let what = format!("{gci:?}");
    let record = record_of(Some(gci));
    assert_eq!(record[4], count as u8, "{what}: num_bytes_constraint_info");
    assert_eq!(
      record[5..7],
      [2, 51],
      "{what}: the profile and tier, the level"
    );
    // Frame only, not multilayer; then the structure's bits.
    let field = gci.syntax(Syntax::default().u(1, 1).u(0, 1)).bytes();
    assert_eq!(record[7..7 + count], field, "{what}: the field");
    let past = 7 + count;
    assert_eq!(
      record[past..past + 18],
      *fields,
      "{what}: the fields past it"
    );
  }
}

/// **The general constraint information is folded as 14496-15 folds it**
/// (11.2.4.2.3): of a VPS's and an SPS's profiles, tiers and levels, each
/// constraint bit is the record's where both set it, and one that writes
/// none sets none — so that the record is the same in either order, which
/// FFmpeg's writer's is not, keeping the last one's (`vvcc_update_ptl`,
/// `vvc.c` 133–141). Of two that write it: the 71 bits both set, the
/// fewer additional bits, and of those the ones both set. The review's
/// `review_gci_intersection` — a VPS's of no constraint and an SPS's of
/// the first bit, in either order — makes the record of no constraint.
///
/// PLANT: the last one's (the law this replaces): the orders differ, and
/// the review's makes the first bit the record's of one order.
#[test]
fn vvcc_folds_the_general_constraint_information_as_14496_15_folds_it() {
  let record = |vps: Option<Gci>, sps: Option<Gci>, vps_first: bool| {
    let vps = vvc_vps_of(&[], vps, &[]);
    let sps = VvcSps {
      profile: true,
      gci: sps,
      ..VvcSps::PLAIN
    }
    .unit();
    let units: [&[u8]; 3] = if vps_first {
      [&vps, &sps, VVC_PPS]
    } else {
      [&sps, &vps, VVC_PPS]
    };
    vvcc_of(&units).expect("a record")
  };
  // The field, from its count: of the fold `gci`, or of none.
  let field = |gci: Option<Gci>| match gci {
    Some(gci) => {
      let bytes = gci.syntax(Syntax::default().u(1, 1).u(0, 1)).bytes();
      [&[bytes.len() as u8, 2, 51][..], &bytes].concat()
    }
    None => vec![1, 2, 51, 0x80],
  };
  let gcis = core::iter::once(None).chain(GCIS.iter().copied().map(Some));
  for vps in gcis.clone() {
    for sps in gcis.clone() {
      let what = format!("{vps:?}, {sps:?}");
      let folded = match (vps, sps) {
        (Some(vps), Some(sps)) => Some(Gci {
          constraints: vps.constraints & sps.constraints,
          // The additional bits are each set alike, of both.
          additional: vps.additional.min(sps.additional),
        }),
        _ => None,
      };
      let made = record(vps, sps, true);
      assert_eq!(made, record(vps, sps, false), "{what}: either order");
      let field = field(folded);
      assert_eq!(made[4..4 + field.len()], field, "{what}");
    }
  }
  // The review's: no constraint, and the first bit, in either order.
  let none = Gci {
    constraints: 0,
    additional: 0,
  };
  let first = Gci {
    constraints: 1 << 70,
    additional: 0,
  };
  for vps_first in [true, false] {
    for (vps, sps) in [(none, first), (first, none)] {
      let made = record(Some(vps), Some(sps), vps_first);
      // Past the count, the profile and tier, the level: the two flags,
      // gci_present_flag 1, and the first constraint bit 0.
      assert_eq!(made[7] >> 4 & 3, 0b10, "{vps:?}, {sps:?}, {vps_first}");
    }
  }
  // Of two that set other bits, and other additional bits: the bits both
  // set, of the fewer.
  let one = Gci {
    constraints: 0x7F_FFFF_FFFF_FFFF_FFFF,
    additional: 13,
  };
  let other = Gci {
    constraints: 0x40_0000_0000_0000_0001,
    additional: 255,
  };
  let made = record(Some(one), Some(other), false);
  let field = field(Some(Gci {
    constraints: 0x40_0000_0000_0000_0001,
    additional: 13,
  }));
  assert_eq!(made[4..4 + field.len()], field);
}

/// **Read past in place, by FFmpeg's readers and GPAC's**, each of which
/// reads `num_bytes_constraint_info` and skips or holds the field by it
/// ([`VvccReader`]). Of each general constraint information of the laws —
/// under one sub-layer, under sub-layers of no level, and under levels
/// written; beside sub-profiles and not — FFmpeg's decoder's reader and
/// GPAC's read the sub-layers' level flags, the levels, the sub-profiles,
/// the picture and the arrays the stream writes, and GPAC holds the
/// constraint information's bits the stream writes. FFmpeg's bitstream
/// filter reads them so where no level is written; where one is, it reads
/// the levels for what follows them (it skips none, `vvc_mp4toannexb.c`
/// 110–115), and reads the record of the same stream of no general
/// constraint information as it reads this one: the layout moves nothing
/// it reads.
///
/// PLANT: FFmpeg's nine bytes; the count a byte short.
#[test]
fn vvcc_general_constraint_information_is_read_past_in_place() {
  use VvccReader::{Bsf, Cbs, Gpac};
  let sps = VvcSps::PLAIN.unit();
  let level_sets: [&[Option<u8>]; 3] = [&[], &[None, None], &[Some(35), None, Some(19)]];
  // A reading but its count, which the field's layout sets.
  let past = |reading: Option<VvccReading>| {
    reading.map(|reading| VvccReading {
      constraint_bytes: 0,
      ..reading
    })
  };
  for gci in GCIS {
    // GPAC's holding of the stream's bits: of the field's 8n − 2 bits past
    // the two flags, the first 8(n − 1) as bytes, then the last six.
    let mut bits = gci.bits();
    let count = (2 + bits.len()).div_ceil(8);
    bits.resize(8 * count - 2, false);
    bits.splice(8 * (count - 1)..8 * (count - 1), [false; 2]);
    let held = Syntax(bits).bytes();
    for levels in level_sets {
      for sub_profiles in [&[][..], &[0x1234_5678, 0x9ABC_DEF0]] {
        let what = format!("{gci:?}, levels {levels:?}, sub-profiles {sub_profiles:x?}");
        let vps = vvc_vps_of(levels, Some(gci), sub_profiles);
        let record = vvcc_of(&[&vps, &sps, VVC_PPS]).expect("a record");
        let lower = levels.len();
        let expected = |reader| VvccReading {
          constraint_bytes: count as u8,
          constraints: match reader {
            Gpac => held.clone(),
            Cbs | Bsf => Vec::new(),
          },
          flags: (lower > 0).then(|| {
            (0..lower)
              .filter(|&i| levels[i].is_some())
              .fold(0, |flags, i| flags | 0x80 >> (lower - 1 - i))
          }),
          levels: levels.iter().rev().flatten().copied().collect(),
          sub_profiles: sub_profiles.to_vec(),
          picture: [64, 64, 0],
          arrays: vec![
            (14, vec![vps.clone()]),
            (15, vec![sps.clone()]),
            (16, vec![VVC_PPS.to_vec()]),
          ],
        };
        for reader in [Cbs, Gpac] {
          assert_eq!(
            vvcc_reading(&record, reader),
            Some(expected(reader)),
            "{what}: {reader:?}"
          );
        }
        let reading = vvcc_reading(&record, Bsf);
        if levels.iter().all(Option::is_none) {
          assert_eq!(reading, Some(expected(Bsf)), "{what}: Bsf");
        } else {
          assert_ne!(reading, Some(expected(Bsf)), "{what}: Bsf");
          let vps = vvc_vps_of(levels, None, sub_profiles);
          let without = vvcc_of(&[&vps, &sps, VVC_PPS]).expect("a record");
          assert_eq!(
            past(reading),
            past(vvcc_reading(&without, Bsf)),
            "{what}: Bsf, of the stream of none"
          );
        }
      }
    }
  }
}

/// A VVC VPS of two layers, each its own output layer set, of two
/// sub-layers, and of two profiles, tiers and levels (H.266, 7.3.2.3): the
/// first's `vps_ptl_max_tid` 0, the second's `max_tid`, and each of
/// [`vvc_ptl`]'s of no constraint information.
fn vvc_vps_of_two(max_tid: u64) -> Vec<u8> {
  // Its id, its layers and sub-layers less one;
  // `vps_default_ptl_dpb_hrd_max_tid_flag` 0, the layers all independent;
  // their ids; each an output layer set; two profiles, tiers and levels,
  // the second's `vps_pt_present_flag` 1 before its `vps_ptl_max_tid`.
  let syntax = Syntax::default()
    .u(1, 4)
    .u(1, 6)
    .u(1, 3)
    .u(0, 1)
    .u(1, 1)
    .u(0, 6)
    .u(1, 6)
    .u(1, 1)
    .u(1, 8)
    .u(0, 3)
    .u(1, 1)
    .u(max_tid, 3)
    .aligned();
  let syntax = vvc_ptl(syntax, None, &[], &[]);
  let syntax = vvc_ptl(syntax, None, &[None; 2][..max_tid.min(2) as usize], &[]);
  unit(&vvc_header(14), syntax.u(0, 8))
}

/// **A VPS of more than one layer is refused by name**
/// ([`RecordError::Multilayer`]): the record's output layer set, and the
/// chroma format, bit depth, picture size and sub-layers of it, are
/// derived of no multilayer encoder's or decoder's stream here. Read to its
/// `vps_ptl_max_tid`s first, each refused past the VPS's
/// `vps_max_sublayers_minus1` ([`Field::PtlMaxTid`], H.266, 7.4.3.3;
/// `cbs_h266_syntax_template.c` 801), as the review's `ptl.py` VPS is — of
/// two layers, two sub-layers, and a `vps_ptl_max_tid` of 2.
#[test]
fn vvcc_refuses_a_vps_of_more_than_one_layer_by_name() {
  let sps = VvcSps::PLAIN.unit();
  for max_tid in [0, 1] {
    assert_eq!(
      vvcc_of(&[&vvc_vps_of_two(max_tid), &sps, VVC_PPS]),
      Err(RecordError::Multilayer(UnitKind::Vps)),
      "{max_tid}"
    );
  }
  let past = Err(RecordError::Invalid {
    kind: UnitKind::Vps,
    field: Field::PtlMaxTid,
  });
  for max_tid in 2..=7 {
    assert_eq!(
      vvcc_of(&[&vvc_vps_of_two(max_tid), &sps, VVC_PPS]),
      past,
      "{max_tid}"
    );
  }
  assert_eq!(
    vvcc_of(&[&hex("0071104a003004022080000080"), &sps, VVC_PPS]),
    past
  );
  // One layer is taken.
  assert!(vvcc_of(&[&vvc_vps(&[None]), &sps, VVC_PPS]).is_ok());
}

/// **The largest frame of a `vvcC`** — general constraint information of
/// 255 additional bits, 43 bytes of it; six sub-layers' levels; 255
/// sub-profiles; an array of each of the seven kinds — is 1 102 bytes, and
/// `same_record` frames it whole.
///
/// PLANT: `same_record`'s frame a byte short: it panics.
#[test]
fn vvcc_frames_its_largest_record_whole() {
  let sub_profiles: Vec<u32> = (0..255).collect();
  let vps = vvc_vps_of(&[Some(16); 6], Some(GCIS[4]), &sub_profiles);
  let other = |kind| unit(&vvc_header(kind), Syntax::default().u(0x55, 8));
  let units = [
    other(13),
    other(12),
    vps,
    VvcSps::PLAIN.unit(),
    VVC_PPS.to_vec(),
    other(17),
    other(23),
  ];
  let config = annex_b(&units.iter().map(Vec::as_slice).collect::<Vec<_>>());
  let record = Vvcc::of(&config, true).expect("a record");
  let held: usize = units.iter().map(|unit| 2 + unit.len()).sum();
  assert_eq!(record.len() - held, 1102, "the frame");
  assert!(record.same_record(&Vvcc::of(&config, true).expect("a record")));
}

#[test]
fn vvcc_refuses_by_name() {
  use RecordError as E;
  use UnitKind::{Dci, Opi, Pps, PrefixSei, Sps, Vps};
  let sps = VvcSps::PLAIN.unit();
  let vps = vvc_vps(&[]);
  assert!(vvcc_of(&[&vps, &sps, VVC_PPS]).is_ok());
  let record = vvcc_of(&[&sps, VVC_PPS]).expect("a record");
  assert_eq!(Kind::Vvcc { complete: true }.refusal(&record), E::NotAnnexB);
  assert_eq!(vvcc_of(&[&vps, VVC_PPS]), Err(E::Missing(Sps)));
  assert_eq!(vvcc_of(&[&vps, &sps]), Err(E::Missing(Pps)));
  // Complete or not, the record holds an SPS and a PPS.
  assert_eq!(
    Kind::Vvcc { complete: false }.refusal(&annex_b(&[&vps, &sps])),
    E::Missing(Pps)
  );

  let opi = vvc_header(12);
  let dci = vvc_header(13);
  for (unit, others, kind, most) in [
    (&dci[..], [&sps[..], VVC_PPS], Dci, 1),
    (&opi[..], [&sps[..], VVC_PPS], Opi, 1),
    (&vps[..], [&sps[..], VVC_PPS], Vps, 16),
    (&sps[..], [&vps[..], VVC_PPS], Sps, 16),
    (VVC_PPS, [&vps[..], &sps[..]], Pps, 64),
  ] {
    let with = |count: usize| vvcc_of(&[&copies(unit, count)[..], &others[..]].concat());
    assert!(with(most).is_ok(), "{kind:?}");
    assert_eq!(with(most + 1), Err(E::TooMany { kind, most }));
  }
  let sei = |len: usize| sized(&vvc_header(23), len);
  assert!(vvcc_of(&[&sps, VVC_PPS, &sei(65_535)]).is_ok());
  assert_eq!(
    vvcc_of(&[&sps, VVC_PPS, &sei(65_536)]),
    Err(E::UnitTooLong {
      kind: PrefixSei,
      len: 65_536
    })
  );

  // A parameter set that ends before the record's fields.
  assert_eq!(
    vvcc_of(&[&[0x00, 0x79, 0x80], VVC_PPS]),
    Err(E::Truncated(Sps))
  );
  assert_eq!(
    vvcc_of(&[&[0x00, 0x71, 0x80], &sps, VVC_PPS]),
    Err(E::Truncated(Vps))
  );
  for len in [2, 3, sps.len() - 2] {
    assert_eq!(
      vvcc_of(&[&sps[..len], VVC_PPS]),
      Err(E::Truncated(Sps)),
      "an SPS of {len}"
    );
  }
  let invalid = |sps: VvcSps, field| {
    assert_eq!(
      vvcc_of(&[&sps.unit(), VVC_PPS]),
      Err(E::Invalid { kind: Sps, field })
    );
  };
  let plain = VvcSps::PLAIN;
  invalid(
    VvcSps {
      sub_layers: 7,
      ..plain
    },
    Field::SubLayers,
  );
  invalid(VvcSps { depth: 9, ..plain }, Field::BitDepth);
  invalid(
    VvcSps {
      subpictures: Some(1000),
      ..plain
    },
    Field::Subpictures,
  );
  // The fewest and the most H.266 allows (7.4.3.4, Table A.1).
  for subpictures in [0, 1, 999] {
    let made = vvcc_of(&[
      &VvcSps {
        subpictures: Some(subpictures),
        ..plain
      }
      .unit(),
      VVC_PPS,
    ]);
    assert!(made.is_ok(), "{subpictures}: {made:?}");
  }
  // Eight sub-layers of a VPS: the three bits after its id and its layers.
  let mut eight = vps.clone();
  eight[3] |= 0x38;
  assert_eq!(
    vvcc_of(&[&eight, &sps, VVC_PPS]),
    Err(E::Invalid {
      kind: Vps,
      field: Field::SubLayers
    })
  );
}

/// **Every kind 14496-15 allows `vvcC`'s arrays** (11.2.4.2.3) — DCI,
/// OPI, VPS, SPS, PPS, prefix APS, prefix SEI — is held, in the order it
/// recommends, whatever the configuration's; a complete record declares
/// the arrays of DCI, VPS, SPS and PPS units complete, as it requires of
/// `vvc1`, and no other; the DCI's and the operating point information's
/// arrays hold no count (11.2.4.2.2). FFmpeg's writer drops the DCI and
/// the APS (`vvc.c` 914–916).
///
/// PLANT: the DCI or the APS left out; the DCI's array counted; the DCI's
/// not declared complete.
#[test]
fn vvcc_declares_its_parameter_sets_arrays_complete() {
  let sps = VvcSps::PLAIN.unit();
  let vps = vvc_vps(&[]);
  let opi = [0, 12 << 3 | 1, 0x80];
  let dci = [0, 13 << 3 | 1, 0x00, 0x80];
  let aps = [0, 17 << 3 | 1, 0x55, 0x80];
  let sei = [0, 23 << 3 | 1, 0x80];
  let config = annex_b(&[&sei, &aps, VVC_PPS, &sps, &dci, &vps, &opi]);
  let arrays = |complete: bool| {
    let record = Kind::Vvcc { complete }.record(&config).expect("a record");
    // Past the first byte and the profile, tier and level the VPS writes,
    // 14 bytes of it: the arrays' count.
    let mut at = 1 + 14;
    let count = record[at];
    at += 1;
    let mut kinds = Vec::new();
    for _ in 0..count {
      let kind = record[at];
      kinds.push(kind);
      at += 1;
      let units = if matches!(kind & 0x1F, 12 | 13) {
        1
      } else {
        at += 2;
        u16::from_be_bytes([record[at - 2], record[at - 1]])
      };
      for _ in 0..units {
        at += 2 + usize::from(u16::from_be_bytes([record[at], record[at + 1]]));
      }
    }
    assert_eq!(at, record.len(), "the arrays fill the record");
    kinds
  };
  assert_eq!(
    arrays(true),
    [0x80 | 13, 12, 0x80 | 14, 0x80 | 15, 0x80 | 16, 17, 23]
  );
  assert_eq!(arrays(false), [13, 12, 14, 15, 16, 17, 23]);
}

/// **No unit is left out unsaid** (14496-15, 11.2.4.2.3): a unit of a type
/// no array holds and of a decoding process is refused by its type
/// ([`RecordError::UnitType`]) — a VCL unit, a picture header, a suffix
/// APS, a suffix SEI unit, which FFmpeg's writer keeps in an array no
/// array may be, a reserved or unspecified type — and one of none — an
/// access unit delimiter, an end of sequence or of bitstream, filler data
/// — is left out, and said so ([`Vvcc::dropped_units`]); its record the
/// record of the configuration without it. A unit that ends inside its
/// header is refused ([`RecordError::Headerless`]).
///
/// PLANT: a suffix SEI unit kept, or left out unsaid; an access unit
/// delimiter refused, or left out unsaid.
#[test]
fn vvcc_leaves_out_no_unit_unsaid() {
  let sps = VvcSps::PLAIN.unit();
  let plain = annex_b(&[&sps, VVC_PPS]);
  let record = Vvcc::of(&plain, true).expect("a record");
  assert!(!record.dropped_units());
  for kind in [20, 21, 22, 25] {
    let with = annex_b(&[
      &unit(&vvc_header(kind), Syntax::default().u(0x50, 8)),
      &sps,
      VVC_PPS,
    ]);
    let made = Vvcc::of(&with, true).expect("a record");
    assert!(made.dropped_units(), "{kind}");
    assert!(made.same_record(&record), "{kind}");
    assert_eq!(made.len(), record.len(), "{kind}");
  }
  let kept = [12, 13, 14, 15, 16, 17, 23];
  for kind in (0..32).filter(|kind| !kept.contains(kind) && ![20, 21, 22, 25].contains(kind)) {
    let with = annex_b(&[
      &sps,
      VVC_PPS,
      &unit(&vvc_header(kind), Syntax::default().u(0x50, 8)),
    ]);
    assert_eq!(
      Kind::Vvcc { complete: true }.record(&with),
      Err(RecordError::UnitType(kind)),
      "{kind}"
    );
  }
  assert_eq!(
    Kind::Vvcc { complete: false }.record(&annex_b(&[&sps, &[0x08], VVC_PPS])),
    Err(RecordError::Headerless)
  );
  // An empty unit, between two start codes, is no unit.
  assert!(
    Kind::Vvcc { complete: false }
      .record(&annex_b(&[&sps, &[], VVC_PPS]))
      .is_ok()
  );
}

/// Each kept unit's header as H.266 requires it (7.4.2.2) — a
/// `forbidden_zero_bit` and a `nuh_reserved_zero_bit` of 0; a
/// `nuh_layer_id` of at most 55; a `nuh_temporal_id_plus1` not 0, and of a
/// DCI, an operating point information unit, a VPS and an SPS 1 — a field
/// each, refused by its name; a PPS, an APS and an SEI unit may be of a
/// higher sub-layer, and any of a layer above the first.
#[test]
fn vvcc_refuses_a_header_by_its_field() {
  use UnitKind::{Dci, Opi, Pps, PrefixAps, PrefixSei, Sps, Vps};
  let units = [
    vec![0, 13 << 3 | 1, 0x00, 0x80],
    vec![0, 12 << 3 | 1, 0x80],
    vvc_vps(&[]),
    VvcSps::PLAIN.unit(),
    VVC_PPS.to_vec(),
    vec![0, 17 << 3 | 1, 0x55, 0x80],
    vec![0, 23 << 3 | 1, 0x80],
  ];
  for (at, kind) in [Dci, Opi, Vps, Sps, Pps, PrefixAps, PrefixSei]
    .into_iter()
    .enumerate()
  {
    let with = |first: u8, second: u8| {
      let mut units = units.clone();
      units[at][0] = first;
      units[at][1] = second;
      let units: Vec<&[u8]> = units.iter().map(Vec::as_slice).collect();
      vvcc_of(&units)
    };
    let second = units[at][1];
    let field = |field| Err(RecordError::Invalid { kind, field });
    assert_eq!(with(0x80, second), field(Field::ForbiddenZeroBit), "{kind}");
    assert_eq!(with(0x40, second), field(Field::ReservedZeroBit), "{kind}");
    assert_eq!(with(56, second), field(Field::LayerId), "{kind}");
    assert_eq!(with(63, second), field(Field::LayerId), "{kind}");
    assert!(with(55, second).is_ok(), "{kind}");
    assert_eq!(with(0, second & 0xF8), field(Field::TemporalId), "{kind}");
    let higher = with(0, second & 0xF8 | 2);
    if at <= 3 {
      assert_eq!(higher, field(Field::TemporalId), "{kind}");
    } else {
      assert!(higher.is_ok(), "{kind}");
    }
  }
}

// ---------------------------------------------------------------------------
//  The identifiers
// ---------------------------------------------------------------------------

/// A set of each kind the three codecs' records hold, of identifier `id` and
/// of SPS or VPS `of`; `salt` tells two of one identifier apart past it.
fn named_set(codec: SetCodec, kind: UnitKind, id: u32, of: u32, salt: u8) -> Vec<u8> {
  use SetCodec::{Avc, Hevc, Vvc};
  let salt = u64::from(salt);
  match (codec, kind) {
    (Avc, UnitKind::Sps) => unit(
      &[0x67],
      Syntax::default()
        .u(66, 8)
        .u(0, 8)
        .u(31, 8)
        .ue(id)
        .u(salt, 8),
    ),
    (Avc, UnitKind::Pps) => unit(&[0x68], Syntax::default().ue(id).ue(of).u(salt, 8)),
    (Avc, UnitKind::SpsExtension) => unit(&[0x6D], Syntax::default().ue(id).u(salt, 8)),
    (Hevc, UnitKind::Vps) => {
      let mut vps = hevc_vps(0);
      vps[2] |= (id as u8) << 4;
      vps.push(salt as u8 | 0x80);
      vps
    }
    (Hevc, UnitKind::Sps) => {
      let mut sps = HevcSps {
        id,
        ..HevcSps::PLAIN
      }
      .unit();
      sps[2] |= (of as u8) << 4;
      sps.push(salt as u8 | 0x80);
      sps
    }
    (Hevc, UnitKind::Pps) => {
      let mut pps = hevc_pps_of(id, of, false, false);
      pps.push(salt as u8 | 0x80);
      pps
    }
    (Vvc, UnitKind::Dci) => unit(&vvc_header(13), Syntax::default().u(salt, 8)),
    (Vvc, UnitKind::Vps) => {
      let mut vps = vvc_vps(&[]);
      vps[2] = (id as u8) << 4 | vps[2] & 0x0F;
      vps.push(salt as u8 | 0x80);
      vps
    }
    (Vvc, UnitKind::Sps) => {
      let mut sps = VvcSps::PLAIN.unit();
      sps[2] = (id << 4 | of) as u8;
      sps.push(salt as u8 | 0x80);
      sps
    }
    (Vvc, UnitKind::Pps) => unit(
      &vvc_header(16),
      Syntax::default()
        .u(u64::from(id), 6)
        .u(u64::from(of), 4)
        .u(salt, 8),
    ),
    (Vvc, UnitKind::PrefixAps) => unit(
      &vvc_header(17),
      Syntax::default()
        .u(u64::from(of), 3)
        .u(u64::from(id), 5)
        .u(salt, 8),
    ),
    _ => panic!("{codec:?} holds no {kind}"),
  }
}

/// The record of `units` under `codec`, of either completeness the same.
fn record_under(codec: SetCodec, units: &[Vec<u8>]) -> Result<Vec<u8>, RecordError> {
  let config = annex_b(&units.iter().map(Vec::as_slice).collect::<Vec<_>>());
  let made = |complete| match codec {
    SetCodec::Avc => Kind::Avcc.record(&config),
    SetCodec::Hevc => Kind::Hvcc { complete }.record(&config),
    SetCodec::Vvc => Kind::Vvcc { complete }.record(&config),
  };
  let (complete, incomplete) = (made(true), made(false));
  assert_eq!(complete.as_ref().err(), incomplete.as_ref().err());
  complete
}

/// A set of each kind `codec`'s record is of, each of `salt`, the PPS last.
fn sets_of(codec: SetCodec, salt: u8) -> Vec<Vec<u8>> {
  let set = |kind| {
    // VVC's VPS 1: its SPS's 0 names none.
    let vps = u32::from(codec == SetCodec::Vvc);
    let (id, of) = match kind {
      UnitKind::Vps => (vps, 0),
      UnitKind::Sps => (0, vps),
      _ => (0, 0),
    };
    named_set(codec, kind, id, of, salt)
  };
  match codec {
    SetCodec::Avc => vec![set(UnitKind::Sps), set(UnitKind::Pps)],
    _ => vec![set(UnitKind::Vps), set(UnitKind::Sps), set(UnitKind::Pps)],
  }
}

/// **Two different units of one identifier make no record** (Codex final
/// review of `bebd091`, 106 and 107; the coordinator's ruling): of each kind
/// of parameter set, wherever the second lies among the others, by its name
/// and its identifier; a unit that is the first's, byte for byte, is written
/// again. Two APSs are of one key where their type and their identifier are
/// both one, and one of a reserved type, which no decoder reads, conflicts
/// with none.
///
/// PLANT: the last kept, unsaid; the APSs' type left out of their key; the
/// same unit twice refused.
#[test]
fn two_different_units_of_one_identifier_make_no_record() {
  for codec in [SetCodec::Avc, SetCodec::Hevc, SetCodec::Vvc] {
    let sets = sets_of(codec, 1);
    let others = sets_of(codec, 2);
    let alone = record_under(codec, &sets).expect("a record");
    for (at, set) in sets.iter().enumerate() {
      let named = codec.set_of(set).expect("a set");
      // Under Miri, at one place.
      for place in (0..=sets.len()).take(if cfg!(miri) { 1 } else { usize::MAX }) {
        let mut two = sets.clone();
        two.insert(place, others[at].clone());
        assert_eq!(
          record_under(codec, &two),
          Err(RecordError::Conflicting {
            kind: named.kind,
            id: named.id
          }),
          "{codec:?}: {named} at {place}"
        );
        let mut same = sets.clone();
        same.insert(place, set.clone());
        let record = record_under(codec, &same).expect("a unit repeated whole");
        assert_eq!(record.len(), alone.len() + 2 + set.len(), "{named}");
      }
    }
  }
  // H.264's SPS extension, of the SPS it extends.
  let high = avc_sps(100, 1, 0, 0);
  let extension = |salt| named_set(SetCodec::Avc, UnitKind::SpsExtension, 0, 0, salt);
  let with = |units: &[Vec<u8>]| {
    let sets = [high.clone(), AVC_PPS.to_vec()];
    record_under(SetCodec::Avc, &[&sets[..], units].concat())
  };
  assert!(with(&[extension(1), extension(1)]).is_ok());
  assert_eq!(
    with(&[extension(1), extension(2)]),
    Err(RecordError::Conflicting {
      kind: UnitKind::SpsExtension,
      id: 0
    })
  );
  // VVC's APSs, by type and identifier.
  let vvc = SetCodec::Vvc;
  let aps = |params, id, salt| named_set(vvc, UnitKind::PrefixAps, id, params, salt);
  let with = |units: &[Vec<u8>]| record_under(vvc, &[&sets_of(vvc, 1)[..], units].concat());
  // Under Miri, one key of a type decoders read and one of a reserved type.
  let few = cfg!(miri);
  for params in (0..8).filter(|params| !few || matches!(params, 2 | 7)) {
    for id in [0, 7, 31].into_iter().take(if few { 1 } else { 3 }) {
      let conflict = if params <= 2 {
        Err(RecordError::Conflicting {
          kind: UnitKind::PrefixAps,
          id: id as u8,
        })
      } else {
        Ok(())
      };
      let two = with(&[aps(params, id, 1), aps(params, id, 2)]);
      assert_eq!(two.map(|_| ()), conflict, "{params} {id}");
      assert!(with(&[aps(params, id, 1), aps(params, id, 1)]).is_ok());
      let apart = with(&[
        aps(params, id, 1),
        aps((params + 1) % 8, id, 2),
        aps(params, 5, 2),
      ]);
      assert!(apart.is_ok(), "{params} {id}");
    }
  }
}

/// **A parameter set names one its record holds** (Codex final review of
/// `bebd091`, 109; the coordinator's ruling): a PPS its SPS, HEVC's SPS its
/// VPS, VVC's where it names one — 0 names none — and an H.264 SPS extension
/// its SPS. Of one that names another, the record is refused by both names,
/// whatever else it holds; each PPS is asked, not the first.
///
/// PLANT: the first PPS alone asked; HEVC's VPS not asked for; VVC's VPS 0
/// asked for.
#[test]
fn a_parameter_set_names_one_its_record_holds() {
  use UnitKind::{Pps, Sps, SpsExtension, Vps};
  let set = |kind, id| SetRef { kind, id };
  for codec in [SetCodec::Avc, SetCodec::Hevc, SetCodec::Vvc] {
    let sets = sets_of(codec, 1);
    let mut more = sets.clone();
    more.push(named_set(codec, Pps, 3, 5, 1));
    assert_eq!(
      record_under(codec, &more),
      Err(RecordError::Unresolved {
        set: set(Pps, 3),
        names: set(Sps, 5)
      })
    );
    more.push(named_set(
      codec,
      Sps,
      5,
      u32::from(codec == SetCodec::Vvc),
      1,
    ));
    assert!(record_under(codec, &more).is_ok(), "{codec:?}");
  }
  for (codec, vps) in [(SetCodec::Hevc, 0), (SetCodec::Vvc, 1)] {
    // Beside another VPS; and beside none, of a record that is not complete.
    let mut sets = sets_of(codec, 1);
    sets[0] = named_set(codec, Vps, 4, 0, 1);
    let unresolved = Err(RecordError::Unresolved {
      set: set(Sps, 0),
      names: set(Vps, vps),
    });
    assert_eq!(record_under(codec, &sets), unresolved);
    let without = annex_b(&[&sets[1], &sets[2]]);
    let kind = match codec {
      SetCodec::Hevc => Kind::Hvcc { complete: false },
      _ => Kind::Vvcc { complete: false },
    };
    assert_eq!(kind.record(&without), unresolved);
  }
  let none = [
    named_set(SetCodec::Vvc, Sps, 0, 0, 1),
    named_set(SetCodec::Vvc, Pps, 0, 0, 1),
  ];
  assert!(record_under(SetCodec::Vvc, &none).is_ok());
  let extension = [
    avc_sps(100, 1, 0, 0),
    AVC_PPS.to_vec(),
    named_set(SetCodec::Avc, SpsExtension, 2, 0, 1),
  ];
  assert_eq!(
    record_under(SetCodec::Avc, &extension),
    Err(RecordError::Unresolved {
      set: set(SpsExtension, 2),
      names: set(Sps, 2)
    })
  );
}

/// **Every parameter set of a record is read to its identifiers** (Codex
/// final review of `bebd091`, 109; the coordinator's ruling), and no
/// further: the review's PPS of its header alone, and each cut before its
/// own identifier or before the one it names, or past its range, makes no
/// record, though a whole one lies before it; one cut after them makes one.
///
/// PLANT: the review's, taken; the one a PPS names not read.
#[test]
fn every_parameter_set_of_a_record_is_read_to_its_identifiers() {
  use SetCodec::{Avc, Hevc, Vvc};
  use UnitKind::{Pps, PrefixAps, Sps};
  let unidentified = |kind| Err(RecordError::Unidentified(kind));
  for (codec, kind, unit, made) in [
    (Avc, Pps, &[0x68][..], unidentified(Pps)),
    // pic_parameter_set_id 256; of PPS 1, seq_parameter_set_id cut, and 32.
    (Avc, Pps, &[0x68, 0x00, 0x80, 0x80], unidentified(Pps)),
    (Avc, Pps, &[0x68, 0x40], unidentified(Pps)),
    (Avc, Pps, &[0x68, 0x40, 0x86], unidentified(Pps)),
    (Avc, Pps, &[0x68, 0x58], Ok(())),
    // A second SPS cut before its identifier, and after it.
    (Avc, Sps, &[0x67, 66, 0, 31], unidentified(Sps)),
    (Avc, Sps, &[0x67, 66, 0, 31, 0x50], Ok(())),
    // HEVC's is read past them, to its parallelism.
    (Hevc, Pps, &[0x44, 1], Err(RecordError::Truncated(Pps))),
    (
      Hevc,
      Pps,
      &[0x44, 1, 0x40],
      Err(RecordError::Truncated(Pps)),
    ),
    (Vvc, Pps, &[0, 0x81], unidentified(Pps)),
    (Vvc, Pps, &[0, 0x81, 0x04], unidentified(Pps)),
    (Vvc, Pps, &[0, 0x81, 0x04, 0x20], Ok(())),
    (Vvc, PrefixAps, &[0, 0x89], unidentified(PrefixAps)),
    (Vvc, PrefixAps, &[0, 0x89, 0x07], Ok(())),
  ] {
    let mut sets = sets_of(codec, 1);
    sets.push(unit.to_vec());
    let record = record_under(codec, &sets).map(|_| ());
    assert_eq!(record, made, "{codec:?} {kind} {unit:02x?}");
  }
}

/// What a record leaves out or a decoder reads otherwise of it is said: an
/// H.264 configuration's SEI units, which `avcC` has no place for; a VVC one's
/// prefix SEI units, which FFmpeg's decoder reads of packets alone (Codex
/// final review of `bebd091`, 108); and an HEVC one's, prefix and suffix,
/// which it hands with every picture (Codex final review of `8d58d67`, 201).
///
/// PLANT: any said of every configuration, or of none; HEVC's suffix SEI
/// units not counted.
#[test]
fn a_configurations_sei_is_said_where_it_is_not_handed_back() {
  let avc = |units: &[&[u8]]| {
    let config = annex_b(&[&[&avc_sps(66, 0, 0, 0)[..], AVC_PPS], units].concat());
    Avcc::of(&config).expect("a record").sei_dropped()
  };
  assert!(!avc(&[]));
  assert!(!avc(&[&[0x09, 0xF0]]));
  assert!(avc(&[&[0x06, 0x05, 0x01, 0x80]]));
  let vvc = |units: &[&[u8]]| {
    let config = annex_b(&[&[&VvcSps::PLAIN.unit()[..], VVC_PPS], units].concat());
    Vvcc::of(&config, true).expect("a record").holds_sei()
  };
  assert!(!vvc(&[]));
  assert!(!vvc(&[
    &[0, 17 << 3 | 1, 0x07, 0x80],
    &[0, 20 << 3 | 1, 0x80]
  ]));
  assert!(vvc(&[&[0, 23 << 3 | 1, 0x90, 0x80]]));
  let sets = sets_of(SetCodec::Hevc, 1);
  let hevc = |units: &[&[u8]]| {
    let sets: Vec<&[u8]> = sets.iter().map(Vec::as_slice).collect();
    let config = annex_b(&[&sets[..], units].concat());
    Hvcc::of(&config, true).expect("a record").holds_sei()
  };
  assert!(!hevc(&[]));
  assert!(!hevc(&[&[35 << 1, 1, 0x50]]));
  for kind in [39, 40] {
    assert!(hevc(&[&[kind << 1, 1, 0x05, 0x01, 0xAA, 0x80]]), "{kind}");
  }
}

/// Each refusal says what it refuses.
#[test]
fn a_refusal_is_displayed_by_its_name() {
  use std::string::ToString;
  let sps = UnitKind::Sps;
  for (refusal, text) in [
    (
      RecordError::NotAnnexB,
      "the configuration does not open on a start code",
    ),
    (
      RecordError::Missing(UnitKind::Pps),
      "the configuration holds no picture parameter set",
    ),
    (
      RecordError::TooMany {
        kind: UnitKind::Vps,
        most: 16,
      },
      "the configuration holds more than 16 of its video parameter sets",
    ),
    (
      RecordError::UnitTooLong {
        kind: UnitKind::PrefixSei,
        len: 65_536,
      },
      "a prefix SEI unit of 65536 bytes is longer than a record's 16-bit length counts",
    ),
    (
      RecordError::Truncated(sps),
      "a sequence parameter set ends before the fields its record is made of",
    ),
    (
      RecordError::Invalid {
        kind: sps,
        field: Field::ShortTermRefPicSets,
      },
      "a sequence parameter set holds a count of short-term reference picture sets the standard \
       does not allow",
    ),
    (
      RecordError::Unrepresentable {
        kind: sps,
        field: Field::PictureWidth,
      },
      "a sequence parameter set holds a picture width past what the record's field holds",
    ),
    (
      RecordError::UpperLayer(UnitKind::SuffixSei),
      "a suffix SEI unit of a layer above the base, which this record does not hold",
    ),
    (
      RecordError::UnitType(24),
      "the configuration holds a NAL unit of type 24, which the record holds no array of",
    ),
    (RecordError::Headerless, "a NAL unit ends inside its header"),
    (
      RecordError::Unidentified(UnitKind::Pps),
      "a picture parameter set ends or breaks its syntax before the identifiers it is found by",
    ),
    (
      RecordError::Conflicting { kind: sps, id: 3 },
      "the configuration holds two sequence parameter sets of the identifier 3 and different \
       content",
    ),
    (
      RecordError::Unresolved {
        set: SetRef {
          kind: UnitKind::Pps,
          id: 1,
        },
        names: SetRef { kind: sps, id: 2 },
      },
      "the picture parameter set 1 names the sequence parameter set 2, which the configuration \
       does not hold",
    ),
    (
      RecordError::Multilayer(UnitKind::Vps),
      "a video parameter set of more than one layer, whose output layer sets this record does \
       not derive",
    ),
    (
      RecordError::Invalid {
        kind: UnitKind::Dci,
        field: Field::TemporalId,
      },
      "a decoding capability information unit holds a temporal id the standard does not allow",
    ),
    (
      RecordError::Invalid {
        kind: UnitKind::PrefixAps,
        field: Field::ForbiddenZeroBit,
      },
      "a prefix adaptation parameter set holds a forbidden zero bit the standard does not allow",
    ),
  ] {
    assert_eq!(refusal.to_string(), text);
  }
}

// ---------------------------------------------------------------------------
//  Which parameter set a unit is, and which it names
// ---------------------------------------------------------------------------

/// A set of `kind` and identifier `id`.
fn set(kind: UnitKind, id: u8) -> Option<SetRef> {
  Some(SetRef { kind, id })
}

/// Of every vector, every SPS, PPS and VPS is read as a set, and each names
/// one its configuration holds: an encoder's own chain, read in place.
#[test]
fn every_vectors_sets_name_the_sets_it_holds() {
  type SetOf = fn(&[u8]) -> Option<SetRef>;
  type NamedBy = fn(&[u8]) -> Result<Option<SetRef>, Unreadable>;
  let reads: [(Kind, SetOf, NamedBy); 3] = [
    (Kind::Avcc, Avcc::set_of, Avcc::named_by),
    (Kind::Hvcc { complete: true }, Hvcc::set_of, Hvcc::named_by),
    (Kind::Vvcc { complete: true }, Vvcc::set_of, Vvcc::named_by),
  ];
  for (kind, set_of, named_by) in reads {
    for config in configurations(kind) {
      let units: Vec<&[u8]> = annexb::units(&config).collect();
      let sets: Vec<SetRef> = units.iter().filter_map(|unit| set_of(unit)).collect();
      assert!(
        sets.iter().any(|set| set.kind == UnitKind::Sps)
          && sets.iter().any(|set| set.kind == UnitKind::Pps),
        "{kind:?}: an SPS and a PPS read"
      );
      for unit in &units {
        if let Some(named) = named_by(unit).expect("readable") {
          assert!(sets.contains(&named), "{kind:?}: {named:?} held");
        }
      }
    }
  }
}

#[test]
fn an_h264_unit_names_its_set_through_emulation_prevention() {
  // An SPS of identifier 9, a PPS of identifier 200 naming it.
  let sps = unit(&[0x67], Syntax::default().u(100, 8).u(0, 8).u(31, 8).ue(9));
  let pps = unit(&[0x68], Syntax::default().ue(200).ue(9).u(0, 8));
  assert_eq!(Avcc::set_of(&sps), set(UnitKind::Sps, 9));
  assert_eq!(Avcc::set_of(&pps), set(UnitKind::Pps, 200));
  assert_eq!(Avcc::named_by(&sps), Ok(None));
  assert_eq!(Avcc::named_by(&pps), Ok(set(UnitKind::Sps, 9)));
  // An IDR slice and another, whose first_mb_in_slice's 22 leading zeros
  // put an emulation prevention byte before the PPS's identifier.
  for (header, first_mb) in [(0x65, 0), (0x41, (1 << 22) - 1)] {
    let slice = unit(
      &[header],
      Syntax::default().ue(first_mb).ue(7).ue(200).u(0, 8),
    );
    assert_eq!(
      slice.windows(3).any(|window| window == [0, 0, 3]),
      first_mb > 0,
      "the premise"
    );
    assert_eq!(Avcc::named_by(&slice), Ok(set(UnitKind::Pps, 200)));
    assert_eq!(Avcc::set_of(&slice), None);
  }
  // A data partition B, an SEI and an AUD name none.
  for other in [[0x23, 0x80], [0x06, 0x80], [0x09, 0xF0]] {
    assert_eq!(Avcc::named_by(&other), Ok(None));
    assert_eq!(Avcc::set_of(&other), None);
  }
}

#[test]
fn an_h264_unit_that_breaks_before_its_name_is_unreadable() {
  for unit in [
    // Empty; a slice that ends at its type; a slice type past 9; a PPS
    // identifier past 255; an SPS identifier past 31.
    vec![],
    unit(&[0x65], Syntax::default().ue(0)),
    unit(&[0x65], Syntax::default().ue(0).ue(10).ue(0)),
    unit(&[0x65], Syntax::default().ue(0).ue(7).ue(256)),
    unit(&[0x68], Syntax::default().ue(0).ue(32)),
  ] {
    assert_eq!(Avcc::named_by(&unit), Err(Unreadable), "{unit:02x?}");
  }
  assert_eq!(Avcc::set_of(&[0x67, 0x64, 0x00]), None);
  assert_eq!(
    Avcc::set_of(&unit(&[0x67], Syntax::default().u(100, 24).ue(32))),
    None
  );
}

#[test]
fn an_hevc_unit_names_its_set() {
  assert_eq!(Hvcc::set_of(&hevc_vps(0)), set(UnitKind::Vps, 0));
  assert_eq!(Hvcc::set_of(&hevc_pps(false, false)), set(UnitKind::Pps, 0));
  // An SPS of VPS 3 and identifier 5, its sub-layers' profile and level
  // present where its flags say — the first's both, the second's its
  // level alone — and its constraint flags' zeros escaped.
  let ptl = hevc_ptl_of(Syntax::default().u(3, 4).u(2, 3).u(1, 1), 0, HEVC_FLAGS);
  let sps = unit(
    &hevc_header(33, 0),
    ptl
      .u(0b11, 2)
      .u(0b01, 2)
      .u(0, 12)
      // The first sub-layer's profile, 88 bits, and level; the second's
      // level.
      .u(0, 64)
      .u(0, 24)
      .u(0, 8)
      .u(0, 8)
      .ue(5)
      .ue(1),
  );
  assert!(
    sps.windows(3).any(|window| window == [0, 0, 3]),
    "the premise: escaped"
  );
  assert_eq!(Hvcc::set_of(&sps), set(UnitKind::Sps, 5));
  assert_eq!(Hvcc::named_by(&sps), Ok(set(UnitKind::Vps, 3)));
  assert_eq!(Hvcc::set_of(&HevcSps::PLAIN.unit()), set(UnitKind::Sps, 0));
  // An SPS of a layer above the base, of the same syntax, and of the one it
  // has where its sub-layers' field is 7: its identifier with no profile,
  // tier or level before it. Of the base, 7 is past the most H.265 allows.
  let mut upper = HevcSps::PLAIN.unit();
  upper[..2].copy_from_slice(&hevc_header(33, 1));
  assert_eq!(Hvcc::set_of(&upper), set(UnitKind::Sps, 0));
  let extended = Syntax::default().u(2, 4).u(7, 3).ue(6).u(0, 8);
  let upper = unit(&hevc_header(33, 1), extended.clone());
  assert_eq!(Hvcc::set_of(&upper), set(UnitKind::Sps, 6));
  assert_eq!(Hvcc::named_by(&upper), Ok(set(UnitKind::Vps, 2)));
  assert_eq!(Hvcc::set_of(&unit(&hevc_header(33, 0), extended)), None);
  let seven = unit(
    &hevc_header(33, 0),
    Syntax::default().u(0, 4).u(7, 3).u(1, 1),
  );
  assert_eq!(Hvcc::set_of(&seven), None);
  // A PPS of identifier 40 naming SPS 5.
  let pps = unit(&hevc_header(34, 0), Syntax::default().ue(40).ue(5).u(0, 8));
  assert_eq!(Hvcc::set_of(&pps), set(UnitKind::Pps, 40));
  assert_eq!(Hvcc::named_by(&pps), Ok(set(UnitKind::Sps, 5)));
  // A slice names its PPS after its first flag, an IRAP picture's after
  // its second too: the same bits read otherwise.
  let bits = Syntax::default().u(1, 1).u(1, 1).ue(40).u(0, 8);
  for (kind, named) in [(19, 40), (20, 40), (1, 0), (0, 0)] {
    let slice = unit(&hevc_header(kind, 0), bits.clone());
    let read = Hvcc::named_by(&slice);
    if kind >= 16 {
      assert_eq!(read, Ok(set(UnitKind::Pps, named)), "{kind}");
    } else {
      assert_ne!(read, Ok(set(UnitKind::Pps, 40)), "{kind}");
    }
  }
  // An AUD, an SEI and a reserved type name none.
  for kind in [35, 39, 22, 41] {
    assert_eq!(
      Hvcc::named_by(&unit(&hevc_header(kind, 0), Syntax::default().u(0, 8))),
      Ok(None),
      "{kind}"
    );
  }
  // A slice's PPS past 63; a PPS's SPS past 15; a slice that ends first.
  for unit in [
    unit(&hevc_header(19, 0), Syntax::default().u(1, 2).ue(64)),
    unit(&hevc_header(34, 0), Syntax::default().ue(0).ue(16)),
    hevc_header(19, 0).to_vec(),
  ] {
    assert_eq!(Hvcc::named_by(&unit), Err(Unreadable), "{unit:02x?}");
  }
}

#[test]
fn a_vvc_unit_names_its_set_where_it_holds_a_picture_header() {
  let vps = unit(&vvc_header(14), Syntax::default().u(2, 4).u(0, 8));
  let sps = |vps: u64| unit(&vvc_header(15), Syntax::default().u(4, 4).u(vps, 4).u(0, 8));
  let pps = unit(&vvc_header(16), Syntax::default().u(33, 6).u(4, 4).u(0, 8));
  assert_eq!(Vvcc::set_of(&vps), set(UnitKind::Vps, 2));
  assert_eq!(Vvcc::set_of(&sps(2)), set(UnitKind::Sps, 4));
  assert_eq!(Vvcc::set_of(&pps), set(UnitKind::Pps, 33));
  // An SPS of VPS 0 names none (H.266, 7.4.3.4).
  assert_eq!(Vvcc::named_by(&sps(2)), Ok(set(UnitKind::Vps, 2)));
  assert_eq!(Vvcc::named_by(&sps(0)), Ok(None));
  assert_eq!(Vvcc::named_by(&pps), Ok(set(UnitKind::Sps, 4)));
  // The picture header: of a GDR or IRAP picture its ph_gdr_pic_flag, and
  // of inter slices allowed its ph_intra_slice_allowed_flag.
  for (irap, inter) in [(false, false), (false, true), (true, false), (true, true)] {
    let mut header = Syntax::default().u(u64::from(irap), 1).u(0, 1);
    if irap {
      header = header.u(0, 1);
    }
    header = header.u(u64::from(inter), 1);
    if inter {
      header = header.u(1, 1);
    }
    let header = header.ue(33);
    let ph = unit(&vvc_header(19), header.clone().u(0, 8));
    assert_eq!(Vvcc::named_by(&ph), Ok(set(UnitKind::Pps, 33)));
    let mut in_slice = Syntax::default().u(1, 1);
    in_slice.0.extend(header.0);
    for kind in [8, 2] {
      let slice = unit(&vvc_header(kind), in_slice.clone().u(0, 8));
      assert_eq!(Vvcc::named_by(&slice), Ok(set(UnitKind::Pps, 33)));
    }
  }
  // A slice whose picture header is a unit of its own names none itself.
  let slice = unit(&vvc_header(7), Syntax::default().u(0, 1).u(0, 8));
  assert_eq!(Vvcc::named_by(&slice), Ok(None));
  // An APS, an AUD and a reserved type name none.
  for kind in [17, 20, 11, 27] {
    assert_eq!(
      Vvcc::named_by(&unit(&vvc_header(kind), Syntax::default().u(0, 8))),
      Ok(None),
      "{kind}"
    );
  }
  // A picture header's PPS past 63; a header that ends first.
  for unit in [
    unit(&vvc_header(19), Syntax::default().u(0, 3).ue(64)),
    vvc_header(19).to_vec(),
    vec![0],
  ] {
    assert_eq!(Vvcc::named_by(&unit), Err(Unreadable), "{unit:02x?}");
  }
  assert_eq!(Vvcc::set_of(&vvc_header(16)), None);
}
