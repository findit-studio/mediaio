//! What a configuration says to a file's readers, and what of it is refused
//! or reported (Codex final reviews of bebd091, 103, 104 and 106 to 113, and of
//! 8d58d67, 201, 202 and 208; findit-studio/mediaio#94): their counterexamples,
//! each a law.
//!
//! Where a set changes, and how a track goes on after it, is the product's
//! ([`super::held_sets`], L277), which the laws here name the refusals of.

use super::{
  held_sets::{Shown, sampled, samples_of, seen_file, seen_raw},
  *,
};
use ffmpeg_next::ffi::{
  AVCodecID::{self, AV_CODEC_ID_H264 as H264, AV_CODEC_ID_HEVC as HEVC, AV_CODEC_ID_VVC as VVC},
  AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA as NEW,
};
use mediaencode::mediaspine::nal::{
  LengthSize,
  annexb::{prefixed_units, units},
  record::{RecordError, SetRef, UnitKind},
};

/// What `unit` of `codec` is to a configuration: `None` of a picture.
fn kind_of(codec: AVCodecID, unit: &[u8]) -> Option<UnitKind> {
  Some(match (codec, unit[0]) {
    (H264, first) => match first & 0x1F {
      7 => UnitKind::Sps,
      8 => UnitKind::Pps,
      13 => UnitKind::SpsExtension,
      6 => UnitKind::PrefixSei,
      _ => return None,
    },
    (HEVC, first) => match first >> 1 & 0x3F {
      32 => UnitKind::Vps,
      33 => UnitKind::Sps,
      34 => UnitKind::Pps,
      39 => UnitKind::PrefixSei,
      _ => return None,
    },
    _ => match unit[1] >> 3 {
      14 => UnitKind::Vps,
      15 => UnitKind::Sps,
      16 => UnitKind::Pps,
      17 => UnitKind::PrefixAps,
      23 => UnitKind::PrefixSei,
      _ => return None,
    },
  })
}

/// Whether `unit` is a parameter set.
fn is_set(codec: AVCodecID, unit: &[u8]) -> bool {
  matches!(
    kind_of(codec, unit),
    Some(UnitKind::Vps | UnitKind::Sps | UnitKind::Pps | UnitKind::SpsExtension)
  )
}

/// `stream`'s units but those `out` says.
fn without(stream: &[u8], out: impl Fn(&[u8]) -> bool) -> Vec<u8> {
  start_coded(&units(stream).filter(|unit| !out(unit)).collect::<Vec<_>>())
}

/// `stream`'s units, each behind its length.
fn behind_lengths(stream: &[u8]) -> Vec<u8> {
  length_prefixed_units(&units(stream).collect::<Vec<_>>())
}

/// x264's or x265's stream of ten pictures of `width` by 64, an IDR every
/// five holding its sets, of `more` parameters: its configuration and its
/// packets.
fn ten(
  corpus: &Corpus,
  codec: AVCodecID,
  (name, width, more): (&'static str, u32, &str),
) -> (Encoded, Vec<u8>) {
  let (encoder, option, params) = if codec == H264 {
    (
      "libx264",
      "-x264-params",
      "keyint=5:min-keyint=5:bframes=0:scenecut=0",
    )
  } else {
    (
      "libx265",
      "-x265-params",
      "log-level=error:keyint=5:min-keyint=5:bframes=0:repeat-headers=1:open-gop=0:info=0",
    )
  };
  let input = format!("testsrc2=size={width}x64:rate=25:duration=0.4");
  let params = format!("{params}{more}");
  let path = generated(
    corpus,
    &format!("configurations-{name}.ts"),
    &[
      "-f", "lavfi", "-i", &input, "-c:v", encoder, option, &params,
    ],
  );
  let stream = Encoded::of(name, codec, path);
  assert_eq!(stream.packets.len(), 10, "{name}: the premise: ten packets");
  let config = stream_extradata_of(&(stream.row)(None));
  (stream, config)
}

/// `packet`, of `bytes`, at `index` pictures of 40 ms, bringing the new
/// extradata `beside`.
fn offered(
  packet: &Video,
  (bytes, index): (&[u8], usize),
  beside: Option<&[u8]>,
) -> VideoTrackPacket<Ffmpeg, FfmpegBytes> {
  let mut packet = video_holding(packet, bytes);
  if let Some(config) = beside {
    packet.extra_mut().set_side_data(vec![side(NEW, config)]);
  }
  let at = 40 * index as i64;
  video_at(&packet, Some(at), at)
}

/// Asserts that `muxer` refuses `offered` by `rule`, and hands it back
/// untouched.
fn refused(
  muxer: &mut FfmpegOwnedMuxer<File>,
  offered: &VideoTrackPacket<Ffmpeg, FfmpegBytes>,
  rule: PayloadRule,
  what: &str,
) {
  let (refusal, back) = by_container(refusing!(muxer.write_video(offered.clone())));
  assert_eq!(refusal, payload(rule), "{what}");
  untouched!(*offered, back);
}

/// **L275 — a new configuration is a picture's only where it holds the sets
/// the picture reads** (Codex final review of bebd091, 103). Two streams of
/// x264's, and two of x265's, of 64x64 and of 96x64, spliced at the second's
/// second IDR picture, whose slices read PPS 0. Offered without its sets,
/// beside a configuration of the second's whose PPS is 1 — which parses, and
/// which bebd091 took —, it is refused by name
/// ([`PayloadRule::ParameterSetUnheld`]), as the picture after it is; and so,
/// where the entry holds its sets out of band, after the splice's own packet
/// was refused for its sets, beside the first's configuration restated, of
/// which a reader decodes another picture. Beside its own configuration it is
/// taken, and the file's ten pictures are the two sources'. Of bebd091's
/// files FFmpeg made ten pictures of x264's, five of them right, and five of
/// x265's.
///
/// PLANT: a record that parses taken for the picture's.
#[test]
fn l275_a_new_configuration_is_held_to_the_sets_its_picture_reads() {
  let Some(corpus) = Corpus::new() else { return };
  type Roads = [(&'static str, ContainerName, Option<&'static [u8; 4]>, bool); 3];
  let roads: [(AVCodecID, Roads); 2] = [
    (
      H264,
      [
        ("avc1.mp4", ContainerName::MP4, Some(b"avc1"), true),
        ("avc3.mp4", ContainerName::MP4, Some(b"avc3"), false),
        ("flv", ContainerName::new("flv"), None, false),
      ],
    ),
    (
      HEVC,
      [
        ("hvc1.mp4", ContainerName::MP4, Some(b"hvc1"), true),
        ("hev1.mp4", ContainerName::MP4, Some(b"hev1"), false),
        ("flv", ContainerName::new("flv"), None, false),
      ],
    ),
  ];
  for (codec, roads) in roads {
    let names = if codec == H264 {
      ["h264-64", "h264-96"]
    } else {
      ["hevc-64", "hevc-96"]
    };
    let (a, config_a) = ten(&corpus, codec, (names[0], 64, ""));
    let (b, config_b) = ten(&corpus, codec, (names[1], 96, ""));
    let renumbered: Vec<Vec<u8>> = units(&config_b)
      .map(|unit| match kind_of(codec, unit) {
        Some(UnitKind::Pps) => naming_pps(unit, if codec == H264 { 1 } else { 2 }, |_| 0, 1),
        _ => unit.to_vec(),
      })
      .collect();
    let another = start_coded(&renumbered.iter().map(Vec::as_slice).collect::<Vec<_>>());
    let expected = read_back(&a.source)
      .zip(read_back(&b.source))
      .map(|(a, b)| [&a.pictures[..5], &b.pictures[5..]].concat());
    for (road, container, tag, out_of_band) in roads {
      let target = output(&corpus, &format!("l275-{road}"));
      let mut muxer = muxer_into(&target, container, vec![(a.row)(tag)]);
      for (index, packet) in a.packets[..5].iter().enumerate() {
        let packet = packet.packet();
        wrote(
          muxer.write_video(offered(packet, (packet.data().as_ref(), index), None)),
          road,
        );
      }
      let whole = b.packets[5].packet();
      let bare = without(whole.data().as_ref(), |unit| is_set(codec, unit));
      let beside = |config| offered(whole, (&bare, 5), Some(config));
      let unheld = PayloadRule::ParameterSetUnheld;
      if out_of_band {
        let in_band = if codec == H264 { "avc3" } else { "hev1" };
        refused(
          &mut muxer,
          &offered(whole, (whole.data().as_ref(), 5), None),
          PayloadRule::ParameterSetChanged { in_band },
          road,
        );
        refused(&mut muxer, &beside(&config_a), unheld, road);
      }
      refused(&mut muxer, &beside(&another), unheld, road);
      wrote(muxer.write_video(beside(&config_b)), road);
      for (index, packet) in b.packets.iter().enumerate().skip(6) {
        let packet = packet.packet();
        wrote(
          muxer.write_video(offered(packet, (packet.data().as_ref(), index), None)),
          road,
        );
      }
      muxer.finish().expect("finished");
      if let (Some(expected), Some(back)) = (&expected, read_back(&target)) {
        assert_eq!(&back.pictures, expected, "{road}: the sources' pictures");
      }

      // And with no packet that is right: the pictures before it alone.
      let target = output(&corpus, &format!("l275-none-{road}"));
      let container = match road {
        "flv" => ContainerName::new("flv"),
        _ => ContainerName::MP4,
      };
      let mut muxer = muxer_into(&target, container, vec![(a.row)(tag)]);
      for (index, packet) in a.packets[..5].iter().enumerate() {
        let packet = packet.packet();
        wrote(
          muxer.write_video(offered(packet, (packet.data().as_ref(), index), None)),
          road,
        );
      }
      refused(&mut muxer, &beside(&another), unheld, road);
      for (index, packet) in b.packets.iter().enumerate().skip(6) {
        let packet = packet.packet();
        let packet = offered(packet, (packet.data().as_ref(), index), None);
        refused(&mut muxer, &packet, unheld, road);
      }
      muxer.finish().expect("finished");
      if let (Some(expected), Some(back)) = (&expected, read_back(&target)) {
        assert_eq!(back.pictures, expected[..5], "{road}: the first's pictures");
      }
    }
  }
}

/// **L276 — a VVC configuration that changes beside its packets alone is
/// refused in every container** (Codex final review of bebd091, 104;
/// `vvc/dec.c` 1280–1284: FFmpeg's decoder reads a record once). VVenC's
/// pictures of 176x144, then of 128x96 ([`vvc_splice`]), the sets of the
/// second's IDR picture its new extradata and in no packet: under `vvc1`,
/// `vvi1` and no tag, in Matroska and in FLV, it is refused by name
/// ([`PayloadRule::ParameterSetUnheld`]), and each picture after it, which
/// reads the same; the file's four pictures are the first's. Of bebd091's
/// `vvi1` and FLV files FFmpeg made two pictures of eight. With its sets in
/// band too, the eight, where the samples may hold them.
///
/// PLANT: a new configuration taken for one every decoder reads.
#[test]
fn l276_a_vvc_configuration_that_changes_beside_its_packets_alone_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, ..) = h264_fixture(&corpus);
  let stream = vvc_splice();
  let source = output(&corpus, "l276.266");
  std::fs::write(&source, &stream).expect("the raw stream");
  let pictures: Vec<Vec<u8>> = access_units(&stream)
    .iter()
    .map(|units| start_coded(units))
    .collect();
  assert_eq!(pictures.len(), 8, "the premise: eight pictures");
  let sets = |at: usize| without(&pictures[at], |unit| !is_set(VVC, unit));
  let (first, second) = (sets(0), sets(4));
  assert!(
    !second.is_empty() && first != second,
    "the premise: two configurations"
  );
  let expected = read_back(&source).map(|back| back.pictures);
  for (road, container, tag, complete) in roads(VVC) {
    for in_band in [false, true] {
      if in_band && complete {
        continue;
      }
      let what = format!("{road}, in band {in_band}");
      let target = output(&corpus, &format!("l276-{in_band}.{road}"));
      let mut muxer = muxer_into(
        &target,
        container.clone(),
        vec![restated(&row, VVC, &first, tag, None)],
      );
      let mut taken = 0;
      for (index, picture) in pictures.iter().enumerate() {
        let bytes = match index {
          4 if !in_band => without(picture, |unit| is_set(VVC, unit)),
          _ => picture.clone(),
        };
        let key = matches!(index, 0 | 4);
        let frame = frames[0].clone().with_flags(if key {
          PacketFlags::KEY
        } else {
          PacketFlags::empty()
        });
        let packet = offered(&frame, (&bytes, index), (index == 4).then_some(&second));
        if index < 4 || in_band {
          wrote(muxer.write_video(packet), &what);
          taken += 1;
        } else {
          refused(&mut muxer, &packet, PayloadRule::ParameterSetUnheld, &what);
        }
      }
      muxer.finish().expect("finished");
      if let (Some(expected), Some(back)) = (&expected, read_back(&target)) {
        assert_eq!(expected.len(), 8, "the premise: the splice decodes");
        assert_eq!(back.pictures, expected[..taken], "{what}");
      }
    }
  }
}

/// **L278 — a configuration says once what each identifier is, and names
/// what it holds** (Codex final review of bebd091, 106, 107 and 109), or is
/// refused by name at open ([`MuxOpenError::ConfigurationRecord`]), nothing
/// written, and as a packet's new extradata ([`PayloadRule::NewExtradata`]),
/// the packet handed back, in every container that holds a record of it:
///
/// - two configurations of x264's, or x265's, of one identifier each and of
///   64x64 and 96x64, one after the other ([`RecordError::Conflicting`]):
///   FFmpeg decoded every picture of bebd091's file by the last;
/// - a VVC configuration of two APSs of the key 7, of other filters;
/// - x264's PPS cut to its header, `68`, and VVenC's
///   ([`RecordError::Unidentified`]): of bebd091's file FFmpeg made no
///   picture;
/// - a PPS of an SPS the configuration does not hold, and x265's
///   configuration without its VPS ([`RecordError::Unresolved`]; under
///   `hvc1`, whose record holds one always, [`RecordError::Missing`]).
///
/// The configuration twice over, byte for byte, says nothing twice: taken,
/// and the source's pictures read back.
///
/// PLANT: the second of an identifier passed over; a PPS unread past its
/// header; the set it names unasked for; a repetition refused.
#[test]
fn l278_a_configuration_of_two_contents_or_of_a_set_it_lacks_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let (h264, avc) = ten(&corpus, H264, ("h264-64", 64, ""));
  let (_, avc_other) = ten(&corpus, H264, ("h264-96", 96, ""));
  let (x265, hevc) = ten(&corpus, HEVC, ("hevc-64", 64, ""));
  let (_, hevc_other) = ten(&corpus, HEVC, ("hevc-96", 96, ""));
  let (row, ..) = h264_fixture(&corpus);
  let alf = unhex(VVENC_ALF_STREAM);
  let vvc_units: Vec<&[u8]> = units(&alf).take(3).collect();
  let vvc = start_coded(&vvc_units);
  let switch = unhex(VVC_SWITCH_A);
  let aps = units(&switch)
    .find(|unit| kind_of(VVC, unit) == Some(UnitKind::PrefixAps))
    .expect("an APS");
  assert!(
    aps[2] == 7 && vvc_units[2][2] == 7 && aps != vvc_units[2],
    "the premise: two APSs of the key 7"
  );
  let cut = |codec, config: &[u8], header: usize| {
    let cut: Vec<&[u8]> = units(config)
      .map(|unit| match kind_of(codec, unit) {
        Some(UnitKind::Pps) => &unit[..header],
        _ => unit,
      })
      .collect();
    start_coded(&cut)
  };
  // The PPS 0 of the SPS 1: pic_parameter_set_id's one bit, then
  // seq_parameter_set_id.
  let astray: Vec<Vec<u8>> = units(&avc)
    .map(|unit| match kind_of(H264, unit) {
      Some(UnitKind::Pps) => naming_pps(unit, 1, |_| 1, 1),
      _ => unit.to_vec(),
    })
    .collect();
  let astray = start_coded(&astray.iter().map(Vec::as_slice).collect::<Vec<_>>());
  let set = |kind, id| SetRef { kind, id };
  let conflicting = |kind, id| RecordError::Conflicting { kind, id };
  let cases: Vec<(AVCodecID, &str, Vec<u8>, Option<RecordError>)> = vec![
    (
      H264,
      "two",
      [&avc[..], &avc_other].concat(),
      Some(conflicting(UnitKind::Sps, 0)),
    ),
    (
      HEVC,
      "two",
      [&hevc[..], &hevc_other].concat(),
      Some(conflicting(UnitKind::Sps, 0)),
    ),
    (
      VVC,
      "two APSs",
      [&vvc[..], &start_coded(&[aps])].concat(),
      Some(conflicting(UnitKind::PrefixAps, 7)),
    ),
    (
      H264,
      "a PPS cut",
      cut(H264, &avc, 1),
      Some(RecordError::Unidentified(UnitKind::Pps)),
    ),
    (
      VVC,
      "a PPS cut",
      cut(VVC, &vvc, 2),
      Some(RecordError::Unidentified(UnitKind::Pps)),
    ),
    (
      H264,
      "a PPS of another SPS",
      astray,
      Some(RecordError::Unresolved {
        set: set(UnitKind::Pps, 0),
        names: set(UnitKind::Sps, 1),
      }),
    ),
    (
      HEVC,
      "no VPS",
      without(&hevc, |unit| kind_of(HEVC, unit) == Some(UnitKind::Vps)),
      Some(RecordError::Unresolved {
        set: set(UnitKind::Sps, 0),
        names: set(UnitKind::Vps, 0),
      }),
    ),
    (H264, "twice", [&avc[..], &avc].concat(), None),
    (HEVC, "twice", [&hevc[..], &hevc].concat(), None),
    (VVC, "twice", [&vvc[..], &vvc].concat(), None),
  ];
  let alf_source = output(&corpus, "l278.266");
  std::fs::write(&alf_source, &alf).expect("the raw stream");
  let (_, frames, ..) = h264_fixture(&corpus);
  let alf_packets: Vec<Video> = units(&alf)
    .skip(3)
    .enumerate()
    .map(|(index, unit)| {
      let flags = if index == 0 {
        PacketFlags::KEY
      } else {
        PacketFlags::empty()
      };
      video_holding(&frames[0], &start_coded(&[unit])).with_flags(flags)
    })
    .collect();
  let bare = |stream: &Encoded, codec| -> Vec<Video> {
    stream
      .packets
      .iter()
      .map(|packet| {
        let packet = packet.packet();
        video_holding(
          packet,
          &without(packet.data().as_ref(), |unit| is_set(codec, unit)),
        )
      })
      .collect()
  };
  for (codec, name, config, refusal) in cases {
    let (good, packets, source) = match codec {
      H264 => (&avc, bare(&h264, codec), &h264.source),
      HEVC => (&hevc, bare(&x265, codec), &x265.source),
      _ => (&vvc, alf_packets.clone(), &alf_source),
    };
    let row = |config: &[u8], tag| match codec {
      H264 => restated(&(h264.row)(tag), codec, config, tag, None),
      HEVC => restated(&(x265.row)(tag), codec, config, tag, None),
      _ => restated(&row, codec, config, tag, None),
    };
    let expected = read_back(source).map(|back| back.pictures);
    for (road, container, tag, complete) in roads(codec) {
      let what = format!("{codec:?}, {name}, {road}");
      let file = format!("l278-{codec:?}-{}.{road}", name.replace(' ', "-"));
      let target = output(&corpus, &file);
      let opened = FfmpegOwnedMuxer::open(
        File::create(&target).expect("create"),
        container.clone(),
        vec![row(&config, tag)],
        &[],
        PacketLimits::default(),
      );
      match &refusal {
        None => {
          let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{what}: {error:?}"));
          for (index, packet) in packets.iter().enumerate() {
            let packet = offered(packet, (packet.data().as_ref(), index), None);
            wrote(muxer.write_video(packet), &what);
          }
          muxer.finish().expect("finished");
          if let (Some(expected), Some(back)) = (&expected, read_back(&target)) {
            assert_eq!(&back.pictures, expected, "{what}: the source's pictures");
          }
        }
        Some(named) => {
          match opened {
            Err(MuxOpenError::ConfigurationRecord { refusal, .. }) => {
              // `hvc1`'s complete arrays hold a VPS, whatever names it.
              let named = match named {
                RecordError::Unresolved { names, .. } if complete => {
                  RecordError::Missing(names.kind)
                }
                named => *named,
              };
              assert_eq!(refusal, named, "{what}");
            }
            other => panic!("{what}: {:?}", other.map(drop)),
          }
          let written = std::fs::metadata(&target).expect("the sink").len();
          assert_eq!(written, 0, "{what}: nothing written");
        }
      }
      // Beside the first packet, which Matroska reads of no packet.
      if road == "mkv" {
        continue;
      }
      let target = output(&corpus, &format!("new-{file}"));
      let mut muxer = muxer_into(&target, container, vec![row(good, tag)]);
      let first = offered(&packets[0], (packets[0].data().as_ref(), 0), Some(&config));
      if refusal.is_some() {
        refused(&mut muxer, &first, PayloadRule::NewExtradata, &what);
      } else {
        wrote(muxer.write_video(first), &what);
      }
      muxer.finish().expect("finished");
    }
  }
}

/// **L279 — a configuration's SEI that FFmpeg's decoder hands back from no
/// part of the file is said** (Codex final review of bebd091, 108). A
/// content light level of 1000 and 400 stated in the configuration alone: of
/// VVenC's, which `vvcC` keeps and FFmpeg's VVC decoder reads of packets
/// alone (`vvc/dec.c` 744); and x264's own SEI — its user data, and a light
/// level — which `avcC` has no place for. The raw stream's frames hold it as
/// side data, and none of the file's, every picture its source's, pixel for
/// pixel: so the report names it ([`Rewrite::ConfigurationSeiUnread`]),
/// at open, and at the packet whose new extradata states it. x265's light
/// level, which `hvcC` keeps and FFmpeg's HEVC decoder reads there
/// (`hevc/parse.c` 59–60): the file's frames hold it, and nothing is said.
/// Nor is it of any of them whose first packet holds it.
///
/// PLANT: unsaid; said of HEVC's.
#[test]
fn l279_a_configurations_sei_no_reader_is_handed_is_said() {
  let Some(corpus) = Corpus::new() else { return };
  let unread = Uncarried::Rewritten {
    track: TrackIndex::new(0),
    rewrite: Rewrite::ConfigurationSeiUnread,
  };
  let (h264, avc) = ten(&corpus, H264, ("h264-light", 64, ":cll=1000,400"));
  let (x265, hevc) = ten(&corpus, HEVC, ("hevc-light", 64, ":max-cll=1000,400"));
  let (row, frames, ..) = h264_fixture(&corpus);
  let alf = unhex(VVENC_ALF_STREAM);
  let light = [0, 23 << 3 | 1, 144, 4, 3, 232, 1, 144, 128];
  // Each codec's configuration without its SEI, its SEI, and its packets'
  // units without either.
  let sei = |codec, packet: &Video| -> Vec<u8> {
    without(packet.data().as_ref(), |unit| {
      kind_of(codec, unit) != Some(UnitKind::PrefixSei)
    })
  };
  let bare = |codec, stream: &Encoded| -> Vec<Video> {
    stream
      .packets
      .iter()
      .map(|packet| {
        let packet = packet.packet();
        let kept = without(packet.data().as_ref(), |unit| {
          is_set(codec, unit) || kind_of(codec, unit) == Some(UnitKind::PrefixSei)
        });
        video_holding(packet, &kept)
      })
      .collect()
  };
  let units_of: Vec<&[u8]> = units(&alf).collect();
  let vvc_packets: Vec<Video> = units_of[3..]
    .iter()
    .enumerate()
    .map(|(index, unit)| {
      let flags = if index == 0 {
        PacketFlags::KEY
      } else {
        PacketFlags::empty()
      };
      video_holding(&frames[0], &start_coded(&[unit])).with_flags(flags)
    })
    .collect();
  for (codec, sets, sei, packets, lost) in [
    (
      H264,
      without(&avc, |unit| !is_set(H264, unit)),
      sei(H264, h264.packets[0].packet()),
      bare(H264, &h264),
      true,
    ),
    (
      HEVC,
      without(&hevc, |unit| !is_set(HEVC, unit)),
      sei(HEVC, x265.packets[0].packet()),
      bare(HEVC, &x265),
      false,
    ),
    (
      VVC,
      start_coded(&units_of[..3]),
      start_coded(&[&light]),
      vvc_packets,
      true,
    ),
  ] {
    assert!(!sei.is_empty(), "{codec:?}: the premise: an SEI unit");
    let stating = [&sets[..], &sei].concat();
    // The raw stream, its SEI before its first picture, as FFmpeg reads it.
    let raw: Vec<(Vec<u8>, (i64, i64))> = packets
      .iter()
      .enumerate()
      .map(|(index, packet)| {
        let head = if index == 0 { &stating[..] } else { &[] };
        let at = 40 * index as i64;
        ([head, packet.data().as_ref()].concat(), (at, at))
      })
      .collect();
    let expected = seen_raw(codec, &raw).pictures;
    assert!(
      expected.len() == packets.len() && !expected[0].beside.is_empty(),
      "{codec:?}: the premise: the first frame holds it"
    );
    for (road, container, tag, _) in roads(codec) {
      for how in ["at open", "beside", "in band"] {
        // Matroska reads no packet's, and VVC's decoder none.
        if how == "beside" && road == "mkv" {
          continue;
        }
        let what = format!("{codec:?}, {road}, {how}");
        let target = output(
          &corpus,
          &format!("l279-{codec:?}-{}.{road}", how.replace(' ', "-")),
        );
        let stated = if how == "at open" { &stating } else { &sets };
        let table = match codec {
          H264 => restated(&(h264.row)(tag), codec, stated, tag, None),
          HEVC => restated(&(x265.row)(tag), codec, stated, tag, None),
          _ => restated(&row, codec, stated, tag, None),
        };
        let (mut muxer, report) = FfmpegOwnedMuxer::open(
          File::create(&target).expect("create"),
          container.clone(),
          vec![table],
          &[],
          PacketLimits::default(),
        )
        .unwrap_or_else(|error| panic!("{what}: {error:?}"));
        let at_open = report.uncarried().contains(&unread);
        for (index, packet) in packets.iter().enumerate() {
          let bytes = if index == 0 && how == "in band" {
            [&sei[..], packet.data().as_ref()].concat()
          } else {
            packet.data().as_ref().to_vec()
          };
          let beside = (index == 0 && how == "beside").then_some(&stating[..]);
          wrote(
            muxer.write_video(offered(packet, (&bytes, index), beside)),
            &what,
          );
        }
        let after = muxer.report().uncarried().contains(&unread);
        muxer.finish().expect("finished");
        let (seen, _) = seen_file(&target, None);
        let plain = |shown: &[Shown]| -> Vec<_> {
          shown
            .iter()
            .map(|shown| (shown.at, shown.size, shown.picture))
            .collect()
        };
        assert_eq!(
          plain(&seen.pictures),
          plain(&expected),
          "{what}: the source's pictures"
        );
        let held = |shown: &Shown, whole: &Shown| {
          whole
            .beside
            .iter()
            .all(|entry| shown.beside.contains(entry))
        };
        let handed = seen
          .pictures
          .iter()
          .zip(&expected)
          .all(|(shown, whole)| held(shown, whole));
        assert_eq!(
          handed,
          how == "in band" || !lost,
          "{what}: the premise: what FFmpeg hands back of it"
        );
        assert_eq!(after, !handed, "{what}: said where it is not handed back");
        assert_eq!(
          at_open,
          after && how == "at open",
          "{what}: where it is said"
        );
      }
    }
  }
}

/// **L280 — Matroska's block is held to its bound with the APSs copied into
/// it** (Codex final review of bebd091, 110): VVenC's first picture, whose
/// APS its configuration alone holds, so that this muxer writes the APS
/// before it. Under a bound a byte below the two it is refused by name
/// ([`PayloadRule::ClusterSize`]), as under the picture's own size, at which
/// bebd091 took it; at the two's, taken, and the packet read back is of that
/// many bytes.
///
/// PLANT: the block counted without the copy.
#[test]
fn l280_a_matroska_block_is_counted_with_the_apss_copied_into_it() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, ..) = h264_fixture(&corpus);
  let alf = unhex(VVENC_ALF_STREAM);
  let all: Vec<&[u8]> = units(&alf).take(4).collect();
  let (config, picture) = (start_coded(&all[..3]), start_coded(&[all[3]]));
  let frame = video_holding(&frames[0], &picture).with_flags(PacketFlags::KEY);
  let (picture, aps) = (picture.len() as u64, all[2].len() as u64 + 4);
  for (bound, taken) in [
    (picture - 1, false),
    (picture, false),
    (picture + aps - 1, false),
    (picture + aps, true),
  ] {
    let target = output(&corpus, &format!("l280-{bound}.mkv"));
    let mut muxer = muxer_with(
      &target,
      ContainerName::MATROSKA,
      vec![restated(&row, VVC, &config, None, None)],
      MuxOptions::new().with_lowered_bounds(u64::MAX, bound),
    );
    let packet = video_at(&frame, Some(0), 0);
    if !taken {
      let what = format!("a bound of {bound}");
      refused(&mut muxer, &packet, PayloadRule::ClusterSize, &what);
      continue;
    }
    wrote(muxer.write_video(packet), "the picture and its APS");
    muxer.finish().expect("finished");
    let sample = packets_of_track(&target, 0).swap_remove(0);
    assert_eq!(sample.len() as u64, bound, "the packet read back");
  }
}

/// **L281 — the laws that compare two Matroska files see a byte of their
/// packets** (Codex final review of bebd091, 111): x264's stream, its first
/// picture's user data of the UUID `73c58842-0a11-4000-8000-123456789abc`,
/// whose first bytes are a track's UID's own, and that stream with one byte
/// of that UUID another. Written twice, one stream's two files are one
/// ([`differing`]), their UIDs drawn at random; the two streams' are not,
/// the CRC-32 of each cluster set apart, which tells them apart by itself.
///
/// PLANT: the drawn fields looked for by their bytes alone, wherever they
/// stand: two files of other packets taken for one.
#[test]
fn l281_two_matroska_files_of_other_packets_are_told_apart() {
  let Some(corpus) = Corpus::new() else { return };
  let (stream, _) = ten(&corpus, H264, ("h264-64", 64, ""));
  // user_data_unregistered (5), seventeen bytes: the UUID and one more.
  let uuid = [
    0x73, 0xC5, 0x88, 0x42, 0x0A, 0x11, 0x40, 0x00, 0x80, 0x00, 0x12, 0x34, 0x56, 0x78, 0x9A, 0xBC,
  ];
  let written = |name: &str, byte: u8| {
    let mut uuid = uuid;
    uuid[9] ^= byte;
    let sei = escaped(&[6], &[&[5, 17], &uuid[..], &[1, 0x80]].concat());
    let target = output(&corpus, name);
    let mut muxer = muxer_into(&target, ContainerName::MATROSKA, vec![(stream.row)(None)]);
    for (index, packet) in stream.packets.iter().enumerate() {
      let packet = packet.packet();
      let bytes = if index == 0 {
        [&start_coded(&[&sei])[..], packet.data().as_ref()].concat()
      } else {
        packet.data().as_ref().to_vec()
      };
      wrote(
        muxer.write_video(offered(packet, (&bytes, index), None)),
        name,
      );
    }
    muxer.finish().expect("finished");
    // Its clusters' CRC-32s, zeros.
    let mut bytes = std::fs::read(&target).expect("the file");
    for place in ebml(&bytes, &[&[SEGMENT, CLUSTER, CRC_32]]) {
      bytes[place].fill(0);
    }
    std::fs::write(&target, bytes).expect("the file");
    target
  };
  let (a, again) = (written("l281-a.mkv", 0), written("l281-again.mkv", 0));
  let b = written("l281-b.mkv", 0x10);
  assert_ne!(
    std::fs::read(&a).expect("a file"),
    std::fs::read(&again).expect("a file"),
    "the premise: UIDs drawn at random"
  );
  assert_eq!(differing(&a, &again), None, "one stream, twice");
  let (of_a, of_b) = (packets_of_track(&a, 0), packets_of_track(&b, 0));
  let apart: usize = of_a[0].iter().zip(&of_b[0]).filter(|(a, b)| a != b).count();
  assert!(
    apart == 1 && of_a[0].len() == of_b[0].len() && of_a[1..] == of_b[1..],
    "the premise: one byte of one packet"
  );
  assert!(differing(&a, &b).is_some(), "that byte is told");
}

/// **L282 — FFmpeg is handed the record a track's configuration is made
/// into, and never the configuration** (Codex final review of bebd091, 113;
/// the owner: no unnecessary allocation): an H.264, an HEVC and a VVC
/// configuration of 256 KiB of filler data beside its sets, which no record
/// keeps, libavutil's every allocation held to 128 KiB while the track is
/// opened ([`cap`], in a process of its own). Opened in every container, and
/// its pictures written and read back. bebd091 copied the configuration into
/// the stream, then freed it for the record of 45 bytes: its open fails.
///
/// PLANT: the stream added with its ticket's extradata.
#[test]
fn l282_ffmpeg_is_never_handed_the_configuration_a_record_is_made_of() {
  in_its_own_process("configurations::l282_in_a_process_of_its_own");
}

/// L282's body, in the process [`in_its_own_process`] gives it.
#[test]
fn l282_in_a_process_of_its_own() {
  if !alone_for("configurations::l282_in_a_process_of_its_own") {
    return;
  }
  const FILLED: usize = 256 << 10;
  let Some(corpus) = Corpus::new() else { return };
  let (h264, avc) = ten(&corpus, H264, ("h264-64", 64, ""));
  let (x265, hevc) = ten(&corpus, HEVC, ("hevc-64", 64, ""));
  let vvenc = Encoded::vvenc(&corpus);
  let vvc = stream_extradata_of(&(vvenc.row)(None));
  for (stream, config, header) in [
    (&h264, avc, &[12_u8][..]),
    (&x265, hevc, &[38 << 1, 1]),
    (&vvenc, vvc, &[0, 25 << 3 | 1]),
  ] {
    // Filler data: bytes of 0xFF, and a stop bit.
    let mut filler = header.to_vec();
    filler.resize(FILLED, 0xFF);
    filler.push(0x80);
    let config = [config, start_coded(&[&filler])].concat();
    let expected = read_back(&stream.source).map(|back| back.pictures);
    for (road, container, tag, _) in roads(stream.codec) {
      let what = format!("{}, {road}", stream.name);
      let target = output(&corpus, &format!("l282-{}.{road}", stream.name));
      let row = restated(&(stream.row)(tag), stream.codec, &config, tag, None);
      let sink = File::create(&target).expect("create");
      cap(FILLED / 2);
      let opened = FfmpegOwnedMuxer::open(sink, container, vec![row], &[], PacketLimits::default());
      uncap();
      let (mut muxer, _) = opened.unwrap_or_else(|error| panic!("{what}: {error:?}"));
      for packet in &stream.packets {
        wrote(muxer.write_video(packet.clone()), &what);
      }
      muxer.finish().expect("finished");
      if let (Some(expected), Some(back)) = (&expected, read_back(&target)) {
        assert_eq!(&back.pictures, expected, "{what}: the source's pictures");
      }
    }
  }
}

/// **L283 — FFmpeg's stream-copy filter refuses a record that holds a prefix
/// APS, which 14496-15 allows `vvcC`** (Codex final review of bebd091, 115;
/// `vvc_mp4toannexb.c` 148–155, FFmpeg 9.0.2): the limit this muxer's
/// documentation and `mediaspine`'s name, held here so that neither outlives
/// it. VVenC's SPS and PPS read; the same record with its APS, which FFmpeg's
/// decoder reads the file of (L260), refused as it opens.
#[test]
fn l283_ffmpegs_vvc_stream_copy_filter_refuses_a_record_of_an_aps() {
  let alf = unhex(VVENC_ALF_STREAM);
  let all: Vec<&[u8]> = units(&alf).take(3).collect();
  for (held, opens) in [(2, true), (3, false)] {
    let record = pure_record(VVC, &start_coded(&all[..held]), true);
    let Some(made) = vvc_mp4toannexb(&record) else {
      eprintln!("skip: this libavcodec holds no vvc_mp4toannexb");
      return;
    };
    assert_eq!(
      made.is_ok(),
      opens,
      "{held} units: {made:?}; where it opens now, the documentation's limit is gone"
    );
  }
}

/// The lines of `report` on what of a track's sets, its configuration's SEI and
/// its pictures' references a file's readers lack.
fn of_sets(report: &mediaencode_ffmpeg::MuxReport) -> Vec<Uncarried> {
  let told = |line: &&Uncarried| {
    matches!(
      line,
      Uncarried::RandomAccess { .. }
        | Uncarried::AdaptationSetsUnread { .. }
        | Uncarried::ReferencesRefused { .. }
        | Uncarried::Rewritten {
          rewrite: Rewrite::ConfigurationSeiUnread | Rewrite::ConfigurationSeiRepeated,
          ..
        }
    )
  };
  report.uncarried().iter().filter(told).cloned().collect()
}

/// **L285 — an HEVC configuration's SEI is said to come back with every
/// picture** (Codex final review of 8d58d67, 201). x265 puts the SEI that names
/// its options among its headers (`x265_encoder_headers`), so that FFmpeg's
/// encoder, and any caller of x265's, states it in the configuration; `hvcC`
/// holds it, this muxer's as FFmpeg's, and FFmpeg's decoder puts what a
/// record's SEI says beside each frame it makes (`hevc/hevcdec.c` 4112–4159,
/// 4184; `decode.c` 1607–1612). Of ten pictures of x265's, in every container
/// that holds a record of them, stated Annex B and as the record — and what is
/// handed beside a frame, its user data's UUID and payload byte for byte, the
/// encoder's own as FFmpeg reads them of its stream (Codex final review of
/// 5477665, 403: a writer that changed the UUID passed):
///
/// - the SEI in the configuration at open: beside each of the ten frames, where
///   the stream's was beside the first alone, and said once, at open
///   ([`Rewrite::ConfigurationSeiRepeated`]); not of the record, which reads
///   as its source did;
/// - in the first picture's packet, as it was coded: beside that frame alone,
///   and nothing said;
/// - in a configuration the second key brings, of twenty pictures, a key every
///   five: beside that key's frame alone (`hevc/hevcdec.c` 3864–3866), and
///   nothing said; but in FLV, whose reader that starts at that key opens with
///   the header, of none, and is handed it with no frame, where MP4's and
///   MOV's is handed it with that key's, that key is said
///   ([`Uncarried::RandomAccess`]; Codex final review of 8fbd3e0, 301: what
///   else of the record a reader takes from the opening one). 8fbd3e0 said
///   nothing. Not the keys after it, whose frames the reader that read on is
///   handed it with no more, and one that starts there neither: from each,
///   FLV's reader makes what it makes reading on (Codex final review of
///   5477665, 402: 5477665 said both). MP4's reader that starts there is handed
///   it again, as stock FFmpeg's copy is: an issue of its own, older than #94
///   (401), not judged here.
///
/// And of the messages the decoder keeps in a stream too, nothing is said (Codex
/// final review of 8fbd3e0, 302): x265's HDR10 encode states a mastering display
/// colour volume and a content light level before every key, which FFmpeg's
/// decoder keeps for the coded video sequence (`hevc/hevcdec.c` 3074–3082), so
/// that every frame of the stream has both. Stated in the configuration as well,
/// Annex B and as the record, in every container: nothing said, and every frame
/// of the copy has what the stream's has, beside the same pictures.
///
/// PLANT: the line left out, or said of a configuration of no SEI, or of a
/// packet's, or of HDR10's alone; a copied record's SEI not handed to the
/// state; the record's user data's UUID changed; a key after the one the SEI
/// came with said.
#[test]
fn l285_an_hevc_configurations_sei_is_said_to_come_back_with_every_picture() {
  let Some(corpus) = Corpus::new() else { return };
  let (stream, config) = ten(&corpus, HEVC, ("hevc-named", 64, ":info=1"));
  // What FFmpeg reads beside the encoder's frames: its user data, each
  // entry's kind and bytes, folded — beside the first, and the key it states
  // its headers again at.
  let (source, _) = seen_file(&stream.source, None);
  let named = source.pictures[0].beside.clone();
  assert!(
    !named.is_empty()
      && source
        .pictures
        .iter()
        .all(|shown| shown.beside.is_empty() || shown.beside == named),
    "the premise: x265's user data: {:?}",
    source
      .pictures
      .iter()
      .map(|shown| &shown.beside)
      .collect::<Vec<_>>()
  );
  let sets = without(&config, |unit| !is_set(HEVC, unit));
  let is_sei = |unit: &[u8]| kind_of(HEVC, unit) == Some(UnitKind::PrefixSei);
  let first = stream.packets[0].packet();
  let sei = without(first.data().as_ref(), |unit| !is_sei(unit));
  assert!(!sei.is_empty(), "the premise: x265's SEI");
  let stating = [&sets[..], &sei].concat();
  // Its pictures without it: each as the packet holds it, its sets with it.
  let bare: Vec<Vec<u8>> = stream
    .packets
    .iter()
    .map(|packet| without(packet.packet().data().as_ref(), is_sei))
    .collect();
  for (road, container, tag, complete) in roads(HEVC) {
    for given in [false, true] {
      for (how, held) in [
        ("at open", &(0..20).collect::<Vec<_>>()[..]),
        ("in band", &[0]),
        ("at a key", &[5]),
        ("nowhere", &[]),
      ] {
        // Matroska takes no new record.
        if how == "at a key" && road == "mkv" {
          continue;
        }
        let what = format!("{road}, a record {given}, its SEI {how}");
        let target = output(
          &corpus,
          &format!("l285-{given}-{}.{road}", how.replace(' ', "-")),
        );
        let written = |stated: &[u8]| {
          if given {
            pure_record(HEVC, stated, complete)
          } else {
            stated.to_vec()
          }
        };
        let stated = written(if how == "at open" { &stating } else { &sets });
        let (mut muxer, report) = FfmpegOwnedMuxer::open(
          File::create(&target).expect("create"),
          container.clone(),
          vec![restated(&(stream.row)(tag), HEVC, &stated, tag, None)],
          &[],
          PacketLimits::default(),
        )
        .unwrap_or_else(|error| panic!("{what}: {error:?}"));
        // Of the SEI a key brings, two clips' worth: keys after it.
        let count = if how == "at a key" { 20 } else { 10 };
        let said: &[Uncarried] = if how == "at open" && !given {
          &[Uncarried::Rewritten {
            track: TrackIndex::new(0),
            rewrite: Rewrite::ConfigurationSeiRepeated,
          }]
        } else {
          &[]
        };
        assert_eq!(of_sets(&report), said, "{what}: at open");
        for (index, packet) in stream.packets.iter().cycle().take(count).enumerate() {
          let bytes = if index == 0 && how == "in band" {
            packet.packet().data().as_ref()
          } else {
            &bare[index % 10][..]
          };
          let bytes = if given {
            behind_lengths(bytes)
          } else {
            bytes.to_vec()
          };
          let beside = (index == 5 && how == "at a key").then(|| written(&stating));
          wrote(
            muxer.write_video(offered(packet.packet(), (&bytes, index), beside.as_deref())),
            &what,
          );
        }
        // The points said, in microseconds.
        let points: Vec<i64> = of_sets(muxer.report())
          .iter()
          .filter_map(|line| match line {
            Uncarried::RandomAccess { track, at } => {
              assert_eq!(track.get(), 0, "{what}");
              Some(
                at.pts() * 1_000_000 * i64::from(at.timebase().num())
                  / i64::from(at.timebase().den().get()),
              )
            }
            _ => None,
          })
          .collect();
        // The key the SEI came with alone, not the two after it.
        let second_key: &[i64] = if how == "at a key" && road == "flv" {
          &[200_000]
        } else {
          &[]
        };
        assert_eq!(points, second_key, "{what}: the points said");
        let mut lines = of_sets(muxer.report());
        lines.retain(|line| !matches!(line, Uncarried::RandomAccess { .. }));
        assert_eq!(lines, said, "{what}");
        muxer.finish().expect("finished");
        let (seen, _) = seen_file(&target, None);
        assert_eq!(seen.pictures.len(), count, "{what}: the pictures");
        // The encoder's user data, byte for byte, beside the frames it is
        // handed with, and nothing beside the others.
        for (at, shown) in seen.pictures.iter().enumerate() {
          let beside = if held.contains(&at) { &named[..] } else { &[] };
          assert_eq!(shown.beside, beside, "{what}: beside frame {at}");
        }
        if how == "at a key" {
          let (later, _) = seen_file(&target, Some(200_000));
          assert_eq!(later.pictures.len(), 15, "{what}: from the second key");
          let first = if road == "flv" { &[][..] } else { &named[..] };
          assert_eq!(
            later.pictures[0].beside, first,
            "{what}: from the second key, beside its first frame"
          );
          // FLV's reader that starts at a later key makes what one that read
          // on does.
          if road == "flv" {
            for from in [400_000, 600_000] {
              let (later, _) = seen_file(&target, Some(from));
              let skipped = usize::try_from(from / 40_000).expect("an index");
              assert_eq!(
                later.pictures,
                seen.pictures[skipped..],
                "{what}: from {from} µs, as read on"
              );
            }
          }
        }
      }
    }
  }

  // HDR10's.
  let hdr = ":hdr10=1:max-cll=1000,400:master-display=\
    G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)";
  let (stream, config) = ten(&corpus, HEVC, ("hevc-hdr10", 64, hdr));
  let sets = without(&config, |unit| !is_set(HEVC, unit));
  let first = stream.packets[0].packet();
  let sei = without(first.data().as_ref(), |unit| !is_sei(unit));
  assert_eq!(
    sei_types(&sei),
    [137, 144],
    "the premise: a mastering display and a content light level"
  );
  let stating = [&sets[..], &sei].concat();
  let shown = |shown: &[Shown]| -> Vec<_> {
    shown
      .iter()
      .map(|shown| (shown.size, shown.picture, shown.beside.clone()))
      .collect()
  };
  let (source, _) = seen_file(&stream.source, None);
  let source = shown(&source.pictures);
  assert_eq!(source.len(), 10, "the premise: ten pictures");
  assert!(
    source.iter().all(|(.., beside)| beside.len() == 2),
    "the premise: both beside every frame of the stream"
  );
  for (road, container, tag, complete) in roads(HEVC) {
    for given in [false, true] {
      let what = format!("HDR10, {road}, a record {given}");
      let target = output(&corpus, &format!("l285-hdr10-{given}.{road}"));
      let stated = if given {
        pure_record(HEVC, &stating, complete)
      } else {
        stating.clone()
      };
      let (mut muxer, report) = FfmpegOwnedMuxer::open(
        File::create(&target).expect("create"),
        container.clone(),
        vec![restated(&(stream.row)(tag), HEVC, &stated, tag, None)],
        &[],
        PacketLimits::default(),
      )
      .unwrap_or_else(|error| panic!("{what}: {error:?}"));
      assert_eq!(of_sets(&report), [], "{what}: at open");
      for (index, packet) in stream.packets.iter().enumerate() {
        let packet = packet.packet();
        let bytes = if given {
          behind_lengths(packet.data().as_ref())
        } else {
          packet.data().as_ref().to_vec()
        };
        wrote(
          muxer.write_video(offered(packet, (&bytes, index), None)),
          &what,
        );
      }
      assert_eq!(of_sets(muxer.report()), [], "{what}");
      muxer.finish().expect("finished");
      let (seen, _) = seen_file(&target, None);
      assert_eq!(shown(&seen.pictures), source, "{what}: as the stream's");
    }
  }
}

/// The payload types of the SEI messages of the units of `stream`, in their
/// order: each unit's RBSP read as H.265, 7.3.5, has it, its emulation
/// prevention dropped and its last byte its trailing bits.
fn sei_types(stream: &[u8]) -> Vec<u32> {
  let mut types = Vec::new();
  for unit in units(stream) {
    let (mut rbsp, mut zeros) = (Vec::new(), 0);
    for &byte in &unit[2..] {
      if zeros >= 2 && byte == 3 {
        zeros = 0;
        continue;
      }
      zeros = if byte == 0 { zeros + 1 } else { 0 };
      rbsp.push(byte);
    }
    let value = |at: &mut usize| {
      let mut value = 0;
      loop {
        let byte = rbsp[*at];
        *at += 1;
        value += u32::from(byte);
        if byte != 0xFF {
          return value;
        }
      }
    };
    let mut at = 0;
    while at + 1 < rbsp.len() {
      types.push(value(&mut at));
      at += value(&mut at) as usize;
    }
  }
  types.sort_unstable();
  types
}

/// **L292 — a record's mastering display and content light level are said where
/// they outlive the coded video sequences that state them** (Codex final review
/// of 5477665, 405). FFmpeg's decoder hands those of the record a file opens
/// with beside every frame of the file that has none of its own
/// (`hevc/hevcdec.c` 4112–4159, 4184; `decode.c` 1604–1612), and a stream's
/// beside the frames of the coded video sequence each is stated in (3074–3082).
/// FFmpeg's own writer makes, of the same packets and configurations, the same
/// records, which its reader reads so; stock `ffmpeg -c copy` of the joined
/// stream keeps them to the first clip only because its record holds no SEI
/// (`extract_extradata.c` 172–174). Of five pictures of x265's HDR10 encode
/// and five of its encode of neither, each with its configuration, Annex B, and
/// the other way round, and two HDR10 clips — the second clip's configuration
/// beside its key, or in band alone, as x265 codes it — in every container:
/// the pictures as the stream's, and what is handed beside each frame as the
/// stream's but where the line is said, which it is where they differ alone
/// ([`Rewrite::ConfigurationSeiRepeated`]):
///
/// - the HDR10 clip first: in MP4, MOV, Matroska and FLV, which hold its
///   record, the plain clip's frames handed its two, and said. 5477665 said
///   nothing. In MPEG-TS and the raw stream, which hold none, as the stream;
/// - the plain clip first, or two HDR10 clips: as the stream, nothing said.
///
/// PLANT: the line left out; said where each key restates them; an IDR picture
/// not taken to start a sequence; a configuration a packet brings not read.
#[test]
fn l292_a_records_lasting_sei_is_said_where_it_outlives_the_sequences_that_state_it() {
  let Some(corpus) = Corpus::new() else { return };
  let hdr = ":hdr10=1:max-cll=1000,400:master-display=\
    G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1)";
  let is_sei = |unit: &[u8]| kind_of(HEVC, unit) == Some(UnitKind::PrefixSei);
  // Each clip's configuration as x265 states it: its sets and its SEI.
  let clip = |name, more| {
    let (stream, config) = ten(&corpus, HEVC, (name, 64, more));
    let sets = without(&config, |unit| !is_set(HEVC, unit));
    let sei = without(stream.packets[0].packet().data().as_ref(), |unit| {
      !is_sei(unit)
    });
    let stated = [&sets[..], &sei].concat();
    (stream, stated)
  };
  let lit = clip("hevc-hdr10", hdr);
  let plain = clip("hevc-64", "");
  let sei_of = |stated: &[u8]| sei_types(&without(stated, |unit| !is_sei(unit)));
  assert_eq!(sei_of(&lit.1), [137, 144], "the premise: HDR10's");
  assert_eq!(sei_of(&plain.1), [], "the premise: none");
  let mut containers = roads(HEVC);
  containers.push(("ts", ContainerName::new("mpegts"), None, false));
  containers.push(("hevc", ContainerName::new("hevc"), None, false));
  for (pair, first, second, outlives) in [
    ("HDR10, then none", &lit, &plain, true),
    ("none, then HDR10", &plain, &lit, false),
    ("HDR10, then HDR10", &lit, &lit, false),
  ] {
    for beside in [true, false] {
      // The two clips' packets, as offered, and the stream they make.
      let offers: Vec<(&Video, Option<&[u8]>)> = [first, second]
        .iter()
        .enumerate()
        .flat_map(|(at, (stream, stated))| {
          stream.packets[..5]
            .iter()
            .enumerate()
            .map(move |(index, packet)| {
              let brought = (at == 1 && index == 0 && beside).then_some(&stated[..]);
              (packet.packet(), brought)
            })
        })
        .collect();
      let stream: Vec<(Vec<u8>, (i64, i64))> = offers
        .iter()
        .enumerate()
        .map(|(index, (packet, brought))| {
          let stated = if index == 0 {
            Some(&first.1[..])
          } else {
            *brought
          };
          let bytes = [stated.unwrap_or_default(), packet.data().as_ref()].concat();
          let at = index as i64 * 40;
          (bytes, (at, at))
        })
        .collect();
      let source = seen_raw(HEVC, &stream);
      assert_eq!(
        source.pictures.len(),
        10,
        "{pair}: the premise: ten pictures"
      );
      for (road, container, tag, _) in &containers {
        let what = format!("{pair}, the second's configuration beside its key {beside}, {road}");
        let target = output(
          &corpus,
          &format!("l292-{}-{beside}.{road}", pair.replace([',', ' '], "")),
        );
        let (mut muxer, report) = FfmpegOwnedMuxer::open(
          File::create(&target).expect("create"),
          container.clone(),
          vec![restated(&(first.0.row)(*tag), HEVC, &first.1, *tag, None)],
          &[],
          PacketLimits::default(),
        )
        .unwrap_or_else(|error| panic!("{what}: {error:?}"));
        assert_eq!(of_sets(&report), [], "{what}: at open");
        for (index, (packet, brought)) in offers.iter().enumerate() {
          wrote(
            muxer.write_video(offered(packet, (packet.data().as_ref(), index), *brought)),
            &what,
          );
        }
        let holds = !matches!(*road, "ts" | "hevc");
        let said: &[Uncarried] = if outlives && holds {
          &[Uncarried::Rewritten {
            track: TrackIndex::new(0),
            rewrite: Rewrite::ConfigurationSeiRepeated,
          }]
        } else {
          &[]
        };
        assert_eq!(of_sets(muxer.report()), said, "{what}");
        muxer.finish().expect("finished");
        // A raw stream's, of no times, as its packets come.
        let seen = if *road == "hevc" {
          let packets: Vec<_> = samples_of(&target)
            .into_iter()
            .enumerate()
            .map(|(index, sample)| (sample.bytes, (40 * index as i64, 40 * index as i64)))
            .collect();
          seen_raw(HEVC, &packets)
        } else {
          seen_file(&target, None).0
        };
        let pictures =
          |shown: &[Shown]| shown.iter().map(|shown| shown.picture).collect::<Vec<_>>();
        assert_eq!(
          pictures(&seen.pictures),
          pictures(&source.pictures),
          "{what}: the pictures"
        );
        let beside = |shown: &[Shown]| {
          shown
            .iter()
            .map(|shown| {
              let mut beside = shown.beside.clone();
              beside.sort_unstable();
              beside
            })
            .collect::<Vec<_>>()
        };
        let (read, stated) = (beside(&seen.pictures), beside(&source.pictures));
        if said.is_empty() {
          assert_eq!(read, stated, "{what}: beside each frame");
        } else {
          // Its frames handed the first's two, which the stream's are not.
          assert_eq!(read[..5], stated[..5], "{what}: the first clip's");
          assert!(
            read[5..].iter().all(|beside| *beside == read[0])
              && stated[5..].iter().all(Vec::is_empty),
            "{what}: the second's handed the first's: {read:?} {stated:?}"
          );
        }
      }
    }
  }
}

/// A file of two clips joined, and of each picture what the file's reader gives
/// of it: from its start, and from its second key.
struct Joined {
  path: PathBuf,
  whole: Vec<Shown>,
  later: Vec<Shown>,
}

/// Ten pictures of 40 ms at `path`, as FFmpeg reads them from the file's start
/// and from 200 ms, its second key.
fn joined(path: PathBuf) -> Joined {
  let (seen, keys) = seen_file(&path, None);
  assert_eq!(keys, [0, 200_000], "{}: its two keys", path.display());
  let (later, _) = seen_file(&path, Some(200_000));
  Joined {
    path,
    whole: seen.pictures,
    later: later.pictures,
  }
}

/// `record`, an `avcC` or `hvcC`, and the packet `bytes` it describes, their
/// units behind lengths of two bytes and not four.
fn of_short_lengths(codec: AVCodecID, record: &[u8], bytes: &[u8]) -> (Vec<u8>, Vec<u8>) {
  let mut record = record.to_vec();
  let size = if codec == H264 { 4 } else { 21 };
  record[size] = record[size] & !3 | 1;
  let units = prefixed_units(bytes, LengthSize::Four);
  let bytes = units.flat_map(|unit| {
    let length = u16::try_from(unit.len()).expect("the premise: a small unit");
    [&length.to_be_bytes()[..], unit].concat()
  });
  (record, bytes.collect())
}

/// `path`'s track, of no tag, each container's own, and of BT.709 where it
/// states no matrix, which FLV is refused for (L143).
fn untagged(path: &Path) -> (Described, Vec<Video>) {
  use ffmpeg_next::ffi::AVColorSpace as Space;
  let (mut table, packets) = whole_track(path, TrackKind::Video);
  let row = reticketed(table.remove(0), |par| {
    par.codec_tag = 0;
    if par.color_space == Space::AVCOL_SPC_UNSPECIFIED {
      par.color_space = Space::AVCOL_SPC_BT709;
    }
  });
  (row, packets.iter().map(video_of).collect())
}

/// **L286 — a file of two clips joined is copied with both their sets, or not**
/// (Codex final review of 8d58d67, 202 and 203). Five pictures of x264's of
/// 64x64 and five of 96x64, of x265's too, joined in MP4, the second's
/// configuration beside its first key: each sample holds none of the sets its
/// entry, `avc1` or `hvc1`, holds out of band. Then that file, as its demuxer
/// hands it, its records made, its units behind lengths of four bytes or of two,
/// copied:
///
/// - into MP4: the same samples and pictures, from its start and from its
///   second key, and nothing said;
/// - into FLV, whose reader is handed the first record alone where it starts:
///   the same from its start; and from its second key pictures of 64x64, which
///   is said once, of that key ([`Uncarried::RandomAccess`]). 8d58d67 wrote that
///   file and said nothing;
/// - into Matroska, which takes one record: the second clip's pictures refused
///   by name ([`PayloadRule::ParameterSetUnheld`]), and the file the first's.
///   8d58d67 wrote them, five pictures decoded by the other's sets. In a file of
///   their own, of the record the first of them brought, they are theirs.
///
/// PLANT: the prebuilt record not read, or read of other bytes; the sets of a
/// packet's new record left in its sample.
#[test]
fn l286_a_file_of_two_clips_is_copied_with_both_their_sets_or_refused() {
  let Some(corpus) = Corpus::new() else { return };
  for (codec, tag, clips) in [
    (H264, b"avc1", [("h264-64", 64, ""), ("h264-96", 96, "")]),
    (HEVC, b"hvc1", [("hevc-64", 64, ""), ("hevc-96", 96, "")]),
  ] {
    let [(a, _), (b, config)] = clips.map(|clip| ten(&corpus, codec, clip));
    let name = a.name;
    let path = output(&corpus, &format!("l286-{name}.mp4"));
    let mut muxer = muxer_into(&path, ContainerName::MP4, vec![(a.row)(Some(tag))]);
    let of_two: Vec<&Video> = [&a, &b]
      .iter()
      .flat_map(|clip| &clip.packets[..5])
      .map(VideoTrackPacket::packet)
      .collect();
    for (index, packet) in of_two.iter().enumerate() {
      let beside = (index == 5).then_some(&config[..]);
      let packet = offered(packet, (packet.data().as_ref(), index), beside);
      wrote(muxer.write_video(packet), name);
    }
    let (_, report) = muxer.finish_into_sink().expect("finished");
    assert_eq!(of_sets(&report), [], "{name}: the join");
    let samples = samples_of(&path);
    for (index, (sample, packet)) in samples.iter().zip(&of_two).enumerate() {
      assert_eq!(sample.entry.as_ref(), Some(tag), "{name}: the premise");
      let units: Vec<Vec<u8>> = units(packet.data().as_ref()).map(<[u8]>::to_vec).collect();
      let wrong = sampled(codec, sample, &units, &[]);
      assert_eq!(wrong, None, "{name}: the sample of packet {index}");
    }
    let source = joined(path);
    let widths = |shown: &[Shown]| shown.iter().map(|shown| shown.size.0).collect::<Vec<_>>();
    assert_eq!(
      widths(&source.whole),
      [[64; 5], [96; 5]].concat(),
      "{name}: the premise: two sizes"
    );
    assert_eq!(source.later, source.whole[5..], "{name}: the premise");

    for (road, container, short) in [false, true].into_iter().flat_map(|short| {
      [
        ("mp4", ContainerName::MP4, short),
        ("flv", ContainerName::new("flv"), short),
        ("mkv", ContainerName::MATROSKA, short),
      ]
    }) {
      let what = format!("{name}, copied into {road}, short lengths {short}");
      let (mut row, mut packets) = untagged(&source.path);
      let new = |packet: &Video| {
        let mut entries = packet.extra().side_data().iter();
        entries
          .find(|entry| entry.kind() == NEW as i32)
          .map(|entry| entry.data().to_vec())
      };
      let mut record = new(&packets[5]).expect("the premise: the second's record");
      if short {
        let first = stream_extradata_of(&row);
        for packet in &mut packets {
          let (_, bytes) = of_short_lengths(codec, &first, packet.data().as_ref());
          *packet = video_holding(packet, &bytes);
        }
        let (first, _) = of_short_lengths(codec, &first, &[]);
        row = restated(&row, codec, &first, None, None);
        (record, _) = of_short_lengths(codec, &record, &[]);
        packets[5]
          .extra_mut()
          .set_side_data(vec![side(NEW, &record)]);
      }
      let target = output(&corpus, &format!("l286-{name}-copied.{road}"));
      let mut muxer = muxer_into(&target, container.clone(), vec![row]);
      for (index, packet) in packets.iter().enumerate() {
        let packet = VideoTrackPacket::new(TrackIndex::new(0), packet.clone());
        if road == "mkv" && index >= 5 {
          refused(&mut muxer, &packet, PayloadRule::ParameterSetUnheld, &what);
        } else {
          wrote(muxer.write_video(packet), &what);
        }
      }
      let lines = of_sets(muxer.report());
      muxer.finish().expect("finished");
      let of_packets = |from: usize, to: usize| -> Vec<Vec<u8>> {
        let packets = packets[from..to].iter();
        packets
          .map(|packet| packet.data().as_ref().to_vec())
          .collect()
      };
      let written = |path: &Path| -> Vec<Vec<u8>> {
        samples_of(path)
          .into_iter()
          .map(|sample| sample.bytes)
          .collect()
      };
      if road == "mkv" {
        assert_eq!(lines, [], "{what}");
        assert_eq!(written(&target), of_packets(0, 5), "{what}");
        let (seen, _) = seen_file(&target, None);
        assert_eq!(seen.pictures, source.whole[..5], "{what}: the first's");
        // What the refusal says to do: a file of its own from that key on.
        let target = output(&corpus, &format!("l286-{name}-second.{road}"));
        let row = restated(&untagged(&source.path).0, codec, &record, None, None);
        let mut muxer = muxer_into(&target, container, vec![row]);
        for packet in &packets[5..] {
          let packet = VideoTrackPacket::new(TrackIndex::new(0), packet.clone());
          wrote(muxer.write_video(packet), &what);
        }
        muxer.finish().expect("finished");
        assert_eq!(written(&target), of_packets(5, 10), "{what}");
        let (seen, _) = seen_file(&target, None);
        let shown = |shown: &[Shown]| -> Vec<_> {
          shown
            .iter()
            .map(|shown| (shown.size, shown.picture))
            .collect()
        };
        assert_eq!(shown(&seen.pictures), shown(&source.later), "{what}");
        continue;
      }
      assert_eq!(written(&target), of_packets(0, 10), "{what}");
      let copy = joined(target);
      assert_eq!(copy.whole, source.whole, "{what}: from its start");
      if road == "mp4" {
        assert_eq!(lines, [], "{what}");
        assert_eq!(copy.later, source.later, "{what}: from its second key");
      } else {
        let [Uncarried::RandomAccess { track, at }] = &lines[..] else {
          panic!("{what}: its second key, once: {lines:?}");
        };
        let micro = at.pts() * 1_000_000 * i64::from(at.timebase().num())
          / i64::from(at.timebase().den().get());
        assert_eq!((track.get(), micro), (0, 200_000), "{what}");
        assert_eq!(widths(&copy.later), [64; 5], "{what}: by the first's sets");
      }
    }
  }
}

/// **L287 — of a file of two `vvc1` descriptions, the second's pictures are
/// refused** (the coordinator's ruling on Codex's final review of 8d58d67, 202).
/// VVenC's pictures of 176x144, then of 128x96 ([`vvc_splice`]), each clip's
/// sets in a description of its own: a file libavformat writes, its own
/// conversion left to it. FFmpeg's decoder reads a record once, at open
/// (`vvc/dec.c` 1280–1284), and passes over the second: not one of the second
/// clip's pictures does it make of that file. Copied, in every container VVC
/// has, each is refused by name ([`PayloadRule::ParameterSetUnheld`]) and the
/// file is the first's four; 8d58d67 wrote them all, and said nothing.
///
/// PLANT: a new record taken for one VVC's decoder reads, or the first not read.
#[test]
fn l287_the_second_of_two_vvc1_descriptions_is_refused() {
  let Some(corpus) = Corpus::new() else { return };
  let (row, frames, ..) = h264_fixture(&corpus);
  let pictures: Vec<Vec<u8>> = access_units(&vvc_splice())
    .iter()
    .map(|units| start_coded(units))
    .collect();
  let sets = |at: usize| without(&pictures[at], |unit| !is_set(VVC, unit));
  let source = output(&corpus, "l287.mp4");
  let table = vec![restated(&row, VVC, &sets(0), Some(b"vvc1"), None)];
  let mut muxer = muxer_converting(&source, ContainerName::MP4, table);
  for (index, picture) in pictures.iter().enumerate() {
    let key = index % 4 == 0;
    let flags = if key {
      PacketFlags::KEY
    } else {
      PacketFlags::empty()
    };
    let frame = frames[0].clone().with_flags(flags);
    let bytes = without(picture, |unit| is_set(VVC, unit));
    let beside = (index == 4).then(|| sets(4));
    let packet = offered(&frame, (&bytes, index), beside.as_deref());
    wrote(muxer.write_video(packet), "the source");
  }
  muxer.finish().expect("finished");
  let entries: Vec<_> = samples_of(&source)
    .iter()
    .map(|sample| sample.entry)
    .collect();
  assert_eq!(entries, [Some(*b"vvc1"); 8], "the premise");
  let descriptions: usize = written_entries(&source, 78).iter().map(Vec::len).sum();
  assert_eq!(descriptions, 2, "the premise: two descriptions");
  // The stream itself, its sets in band: eight pictures.
  let raw: Vec<_> = pictures
    .iter()
    .zip([0, 40, 80, 120, 160, 200, 240, 280])
    .map(|(picture, at)| (picture.clone(), (at, at)))
    .collect();
  let (first, second): (Vec<Shown>, Vec<Shown>) = seen_raw(VVC, &raw)
    .pictures
    .into_iter()
    .partition(|shown| shown.at < Some(160_000));
  assert_eq!(
    (first.len(), second.len()),
    (4, 4),
    "the premise: the stream decodes"
  );
  let (seen, _) = seen_file(&source, None);
  assert!(
    second.iter().all(|shown| !seen.pictures.contains(shown)),
    "the premise: none of the second's of two descriptions"
  );
  for (road, container, tag, _) in roads(VVC) {
    let (row, packets) = untagged(&source);
    let row = reticketed(row, |par| {
      par.codec_tag = tag.map_or(0, |tag| u32::from_le_bytes(*tag));
    });
    let target = output(&corpus, &format!("l287-copied.{road}"));
    let mut muxer = muxer_into(&target, container, vec![row]);
    for (index, packet) in packets.iter().enumerate() {
      let packet = VideoTrackPacket::new(TrackIndex::new(0), packet.clone());
      if index < 4 {
        wrote(muxer.write_video(packet), road);
      } else {
        refused(&mut muxer, &packet, PayloadRule::ParameterSetUnheld, road);
      }
    }
    assert_eq!(of_sets(muxer.report()), [], "{road}");
    muxer.finish().expect("finished");
    let (copy, _) = seen_file(&target, None);
    assert_eq!(copy.pictures, first, "{road}: the first clip's four");
  }
}

/// **L288 — the pictures after a refused one are said to may refer to it, once,
/// up to the next IDR picture** (Codex final review of 8d58d67, 208). A caller
/// that goes on after a refusal that is not of the track's sets — here a decode
/// time gone by — leaves the file a picture short, and which pictures read that
/// one no packet says. Ten pictures of one encoder's, an IDR or, of x265's open
/// groups, a CRA every five, offered Annex B and, where the container takes it,
/// of a record; a letter each: written (`w`), refused (`r`), refused and then
/// offered again and written (`a`). The decode times at which
/// [`Uncarried::ReferencesRefused`] is said, once for each gap, whatever the
/// container, MPEG-TS and the raw streams too:
///
/// - none of a picture offered again, nor of a gap the next IDR ends;
/// - the first picture written after the gap, where it is no IDR: a CRA too,
///   whose leading pictures read what came before it;
/// - nothing is held back: each picture offered at its own time is written;
/// - the CRA picture that opens a second clip, refused with its sets and
///   offered again, where the picture before it was refused and was not: the
///   track is held from that CRA on and let go by it, and the one before it is
///   missing all the same; where that one was written, none.
///
/// And the pictures it speaks of: of x264's two clips, the first's first three
/// pictures and then the second's from the first whose time is not gone by, those
/// up to the second's next IDR are not the second's in the file, and those from
/// it on are. 8d58d67 said nothing of them.
///
/// PLANT: the line never said, said of every picture, or of each of one gap; the
/// gap not ended by an IDR, or ended by a CRA, or by the refused picture no
/// more; a picture refused before the one whose sets hold the track forgotten
/// when that one is written.
#[test]
fn l288_the_pictures_after_a_refused_one_are_said_to_may_refer_to_it() {
  let Some(corpus) = Corpus::new() else { return };
  let open = ":open-gop=1";
  let (h264, _) = ten(&corpus, H264, ("h264-64", 64, ""));
  let (hevc, _) = ten(&corpus, HEVC, ("hevc-64", 64, ""));
  let (cra, _) = ten(&corpus, HEVC, ("hevc-open", 64, open));
  let is_cra = |stream: &Encoded| {
    units(stream.packets[5].packet().data().as_ref()).any(|unit| unit[0] >> 1 & 0x3F == 21)
  };
  assert!(
    is_cra(&cra) && !is_cra(&hevc),
    "the premise: a CRA, and an IDR"
  );
  for (stream, plans) in [
    (
      &h264,
      &[
        ("wwwwwwwwww", &[][..]),
        ("wwawwwawww", &[]),
        ("wwwwrwwwww", &[]),
        ("wrrrrwwwww", &[]),
        ("wwwwwrwwww", &[6]),
        ("wrrwwwwrww", &[3, 8]),
        ("wrwrwwwwww", &[2, 4]),
        ("wrawwwwwww", &[2]),
      ][..],
    ),
    (&hevc, &[("wwwwrwwwww", &[]), ("wrwwwwrwww", &[2, 7])]),
    (
      &cra,
      &[
        ("wwwwawwwww", &[]),
        ("wwwwrwwwww", &[5]),
        ("wrwwwwwwww", &[2]),
      ],
    ),
  ] {
    let raw = if stream.codec == H264 { "h264" } else { "hevc" };
    let streams = ["mpegts", raw].map(|name| (name, ContainerName::new(name), None, false));
    for (road, container, tag, _) in roads(stream.codec).into_iter().chain(streams) {
      for &(plan, said) in plans {
        let what = format!("{}, {road}, {plan}", stream.name);
        let target = output(&corpus, &format!("l288-{}.{road}", stream.name));
        let mut muxer = muxer_into(&target, container.clone(), vec![(stream.row)(tag)]);
        let mut written = Vec::new();
        for (index, (packet, fate)) in stream.packets.iter().zip(plan.chars()).enumerate() {
          let packet = packet.packet();
          if fate != 'w' {
            // Before the first picture's time, which every container refuses.
            let late = video_at(packet, Some(40 * index as i64), -40);
            let error = muxer.write_video(late).expect_err("a time gone by");
            assert!(
              !matches!(
                error,
                MuxError::Backend {
                  refusal: FfmpegMuxRefusal::Payload { .. },
                  ..
                }
              ),
              "{what}: the premise: refused for its time"
            );
          }
          if fate != 'r' {
            let packet = offered(packet, (packet.data().as_ref(), index), None);
            wrote(muxer.write_video(packet), &what);
            written.push(index);
          }
        }
        let expected: Vec<Uncarried> = said
          .iter()
          .map(|&index: &i64| Uncarried::ReferencesRefused {
            track: TrackIndex::new(0),
            at: ms(40 * index),
          })
          .collect();
        assert_eq!(of_sets(muxer.report()), expected, "{what}");
        muxer.finish().expect("finished");
        assert_eq!(samples_of(&target).len(), written.len(), "{what}");
      }
    }
  }

  // A picture gone by, and then the CRA that opens a second clip, of other
  // sets, refused with them and offered again.
  let (wide, config) = ten(&corpus, HEVC, ("hevc-open-96", 96, open));
  assert!(is_cra(&wide), "the premise: a CRA");
  for (road, container, tag, _) in roads(HEVC) {
    for lost in [false, true] {
      let what = format!("{road}, two refused, the second again, the first lost: {lost}");
      let target = output(&corpus, &format!("l288-again-{lost}.{road}"));
      let mut muxer = muxer_into(&target, container.clone(), vec![(cra.row)(tag)]);
      let clips = cra.packets[..5].iter().chain(&wide.packets[5..]);
      for (index, packet) in clips.enumerate() {
        let packet = packet.packet();
        let beside = (index == 5).then_some(&config[..]);
        let packet = offered(packet, (packet.data().as_ref(), index), beside);
        if index == 5 || (lost && index == 4) {
          let late = video_at(packet.packet(), Some(40 * index as i64), -40);
          let written = muxer.write_video(late);
          assert!(written.is_err(), "{what}: the premise: a time gone by");
        }
        if !(lost && index == 4) {
          wrote(muxer.write_video(packet), &what);
        }
      }
      let mut said = of_sets(muxer.report());
      said.retain(|line| matches!(line, Uncarried::ReferencesRefused { .. }));
      let first = [Uncarried::ReferencesRefused {
        track: TrackIndex::new(0),
        at: ms(200),
      }];
      assert_eq!(said, first[usize::from(!lost)..], "{what}");
      muxer.finish().expect("finished");
      let (seen, _) = seen_file(&target, None);
      let widths: Vec<_> = seen.pictures.iter().map(|shown| shown.size.0).collect();
      let before = 5 - usize::from(lost);
      assert_eq!(widths, [vec![64; before], vec![96; 5]].concat(), "{what}");
    }
  }

  // Two clips of one configuration, the second a mirror of the first, whose
  // times overlap.
  let mirror = generated(
    &corpus,
    "l288-mirror.ts",
    &[
      "-f",
      "lavfi",
      "-i",
      "testsrc2=size=64x64:rate=25:duration=0.4,hflip",
      "-c:v",
      "libx264",
      "-x264-params",
      "keyint=5:min-keyint=5:bframes=0:scenecut=0",
    ],
  );
  let mirror = Encoded::of("h264-mirror", H264, mirror);
  let sets = |stream: &Encoded| stream_extradata_of(&(stream.row)(None));
  assert_eq!(sets(&h264), sets(&mirror), "the premise: one configuration");
  let raw = |stream: &Encoded| -> Vec<Shown> {
    let packets = stream.packets.iter().enumerate().map(|(index, packet)| {
      let at = 40 * index as i64;
      (packet.packet().data().as_ref().to_vec(), (at, at))
    });
    seen_raw(H264, &packets.collect::<Vec<_>>()).pictures
  };
  let (ours, theirs) = (raw(&h264), raw(&mirror));
  assert_eq!((ours.len(), theirs.len()), (10, 10), "the premise");
  for (road, container, tag, _) in roads(H264) {
    for given in [false, true] {
      let what = format!("{road}, a record {given}");
      let row = if given {
        let record = pure_record(H264, &sets(&h264), false);
        restated(&(h264.row)(tag), H264, &record, tag, None)
      } else {
        (h264.row)(tag)
      };
      let held = |packet: &Video| {
        let bytes = packet.data().as_ref();
        if given {
          behind_lengths(bytes)
        } else {
          bytes.to_vec()
        }
      };
      let target = output(&corpus, &format!("l288-overlap-{given}.{road}"));
      let mut muxer = muxer_into(&target, container.clone(), vec![row]);
      for (index, packet) in h264.packets[..3].iter().enumerate() {
        let packet = packet.packet();
        let packet = video_holding(packet, &held(packet));
        // Past the second's three first, of which Matroska takes a time again.
        let at = 40 * index as i64 + 10;
        wrote(muxer.write_video(video_at(&packet, Some(at), at)), &what);
      }
      for (index, packet) in mirror.packets.iter().enumerate() {
        let packet = packet.packet();
        let written = muxer.write_video(offered(packet, (&held(packet), index), None));
        assert_eq!(
          written.is_ok(),
          index > 2,
          "{what}: of the second's {index}"
        );
      }
      let said = [Uncarried::ReferencesRefused {
        track: TrackIndex::new(0),
        at: ms(120),
      }];
      assert_eq!(of_sets(muxer.report()), said, "{what}");
      muxer.finish().expect("finished");
      let (seen, _) = seen_file(&target, None);
      assert_eq!(seen.pictures.len(), 10, "{what}");
      for at in 0..3 {
        assert_eq!(seen.pictures[at].picture, ours[at].picture, "{what}: {at}");
      }
      for at in 3..10 {
        assert_eq!(
          seen.pictures[at] == theirs[at],
          at > 4,
          "{what}: picture {at}, and the line speaks of the IDR's before"
        );
      }
    }
  }
}

/// **L289 — a track whose record is not read is copied as it is** (the
/// coordinator's ruling on Codex's final review of 8d58d67, 202). Ten pictures
/// of x264's, two keys, and their record cut a byte short of its PPS's end.
/// What the sets of such a track are is not known, so nothing is judged: in
/// each container every sample is the packet offered, no picture is refused and
/// no line is said of its sets,
///
/// - the cut record stated at open, the sets in band with each key, or with the
///   first alone, where a record of no set would have the second said: FFmpeg's
///   decoder learns no size of the packets' lengths from it (`h264_parse.c`
///   487–519), and makes no picture of the source or of its copy;
/// - the record stated at open, the cut one brought by the second packet, and
///   by the second key another, which is read, and holds the PPS under another
///   identifier alone: FFmpeg's decoder holds the first record's PPS all the
///   while, which the pictures read, and they are the stream's.
///
/// Of x265's, whose record libavformat's writers parse, a cut one is refused by
/// name at open ([`MuxOpenError::ConfigurationInvalid`]), and of VVC's FFmpeg's
/// decoder opens on none.
///
/// PLANT: a record that is not read taken for one of no set, at open or beside a
/// packet.
#[test]
fn l289_a_track_whose_record_is_not_read_is_copied_as_it_is() {
  let Some(corpus) = Corpus::new() else { return };
  // `record` of `config`, up to the last byte of its PPS, and not that one.
  let cut = |codec, config: &[u8], record: &[u8]| -> Vec<u8> {
    let is_pps = |unit: &&[u8]| kind_of(codec, unit) == Some(UnitKind::Pps);
    let pps = units(config).find(is_pps).expect("a PPS");
    let at = record.windows(pps.len()).position(|held| held == pps);
    record[..at.expect("held") + pps.len() - 1].to_vec()
  };
  let (stream, config) = ten(&corpus, H264, ("h264-64", 64, ""));
  let record = pure_record(H264, &config, false);
  let unread = cut(H264, &config, &record);
  let renumbered: Vec<Vec<u8>> = units(&config)
    .map(|unit| match kind_of(H264, unit) {
      Some(UnitKind::Pps) => naming_pps(unit, 1, |_| 0, 1),
      _ => unit.to_vec(),
    })
    .collect();
  let renumbered = renumbered.iter().map(Vec::as_slice).collect::<Vec<_>>();
  let another = pure_record(H264, &start_coded(&renumbered), false);
  let raw: Vec<_> = stream
    .packets
    .iter()
    .enumerate()
    .map(|(index, packet)| {
      let at = 40 * index as i64;
      (packet.packet().data().as_ref().to_vec(), (at, at))
    })
    .collect();
  let expected = seen_raw(H264, &raw).pictures;
  assert_eq!(expected.len(), 10, "the premise");
  for (road, container, tag, _) in roads(H264) {
    for (how, stated, in_band, brought) in [
      ("at each key", unread.clone(), &[0, 5][..], [None, None]),
      ("at the first", unread.clone(), &[0], [None, None]),
      (
        "beside",
        record.clone(),
        &[],
        [Some(unread.clone()), Some(another.clone())],
      ),
    ] {
      let what = format!("{road}, {how}");
      let target = output(&corpus, &format!("l289-{}.{road}", how.replace(' ', "-")));
      let row = restated(&(stream.row)(tag), H264, &stated, tag, None);
      let mut muxer = muxer_into(&target, container.clone(), vec![row]);
      let mut offers = Vec::new();
      for (index, (bytes, _)) in raw.iter().enumerate() {
        let bytes = if in_band.contains(&index) {
          behind_lengths(bytes)
        } else {
          behind_lengths(&without(bytes, |unit| is_set(H264, unit)))
        };
        let beside = match index {
          1 => brought[0].as_deref(),
          5 => brought[1].as_deref(),
          _ => None,
        };
        let packet = offered(stream.packets[index].packet(), (&bytes, index), beside);
        wrote(muxer.write_video(packet), &what);
        offers.push(bytes);
      }
      assert_eq!(of_sets(muxer.report()), [], "{what}");
      muxer.finish().expect("finished");
      let samples = samples_of(&target).into_iter();
      let samples: Vec<Vec<u8>> = samples.map(|sample| sample.bytes).collect();
      assert_eq!(samples, offers, "{what}");
      let (seen, _) = seen_file(&target, None);
      let read = if how == "beside" { &expected[..] } else { &[] };
      assert_eq!(seen.pictures, read, "{what}");
    }
  }

  let (stream, config) = ten(&corpus, HEVC, ("hevc-64", 64, ""));
  for (road, container, tag, complete) in roads(HEVC) {
    let record = cut(HEVC, &config, &pure_record(HEVC, &config, complete));
    let opened = FfmpegOwnedMuxer::open(
      File::create(output(&corpus, &format!("l289-hevc.{road}"))).expect("create"),
      container,
      vec![restated(&(stream.row)(tag), HEVC, &record, tag, None)],
      &[],
      PacketLimits::default(),
    );
    assert!(
      matches!(opened, Err(MuxOpenError::ConfigurationInvalid { .. })),
      "{road}: refused at open"
    );
  }
}

/// The kind of the picture of the packet `bytes`, of `codec`, as its first
/// slice's unit header names it: of H.264, `IDR`, else its slice type — `P`,
/// `B` or `I` — in lower case where its `nal_ref_idc` is 0, which no picture
/// refers to (H.264, 7.3.3, 7.4.1); of HEVC and VVC, its unit type's name
/// (H.265, Table 7-1; H.266, Table 5).
fn picture_kind(codec: AVCodecID, bytes: &[u8]) -> &'static str {
  let slice = units(bytes)
    .find(|unit| match codec {
      H264 => matches!(unit[0] & 0x1F, 1 | 5),
      HEVC => unit[0] >> 1 & 0x3F < 32,
      _ => unit[1] >> 3 < 12,
    })
    .expect("a slice");
  match codec {
    H264 if slice[0] & 0x1F == 5 => "IDR",
    H264 => {
      // first_mb_in_slice and slice_type, each ue(v).
      let mut bits = slice[1..]
        .iter()
        .flat_map(|byte| (0..8).rev().map(move |at| byte >> at & 1));
      let mut ue = || {
        let mut zeros = 0;
        while bits.next() == Some(0) {
          zeros += 1;
        }
        (0..zeros).fold(1_u32, |value, _| {
          value << 1 | u32::from(bits.next().unwrap_or(0))
        }) - 1
      };
      ue();
      match (ue() % 5, slice[0] & 0x60 != 0) {
        (0, true) => "P",
        (0, false) => "p",
        (1, true) => "B",
        (1, false) => "b",
        (2, true) => "I",
        (2, false) => "i",
        _ => "switching",
      }
    }
    HEVC => match slice[0] >> 1 & 0x3F {
      0 => "TRAIL_N",
      1 => "TRAIL_R",
      2 => "TSA_N",
      3 => "TSA_R",
      4 => "STSA_N",
      5 => "STSA_R",
      6 => "RADL_N",
      7 => "RADL_R",
      8 => "RASL_N",
      9 => "RASL_R",
      16 => "BLA_W_LP",
      17 => "BLA_W_RADL",
      18 => "BLA_N_LP",
      19 => "IDR_W_RADL",
      20 => "IDR_N_LP",
      21 => "CRA",
      _ => "reserved",
    },
    _ => match slice[1] >> 3 {
      0 => "TRAIL",
      1 => "STSA",
      2 => "RADL",
      3 => "RASL",
      7 => "IDR_W_RADL",
      8 => "IDR_N_LP",
      9 => "CRA",
      10 => "GDR",
      _ => "reserved",
    },
  }
}

/// VVenC's stream `hex`, its access units a packet each — a key each IRAP
/// picture's — presented in the order FFmpeg's decoder shows them, `shown`,
/// and each decoded `delay` pictures before: the track stating its first
/// unit's SPS and PPS. Its order the decoder's, asserted.
fn vvc_shown(
  corpus: &Corpus,
  name: &'static str,
  hex: &str,
  (shown, delay): (&[i64], i64),
) -> Encoded {
  let stream = unhex(hex);
  let units = access_units(&stream);
  assert_eq!(
    units.len(),
    shown.len(),
    "{name}: the premise: its pictures"
  );
  let stated: Vec<&[u8]> = units[0]
    .iter()
    .copied()
    .filter(|unit| matches!(unit[1] >> 3, 15 | 16))
    .collect();
  let stated = start_coded(&stated);
  let times = |index: usize| (40 * shown[index], 40 * (index as i64 - delay));
  let raw: Vec<_> = units
    .iter()
    .enumerate()
    .map(|(index, units)| (start_coded(units), times(index)))
    .collect();
  let seen: Vec<_> = seen_raw(VVC, &raw)
    .pictures
    .iter()
    .map(|shown| shown.at)
    .collect();
  let ordered: Vec<_> = (0..units.len() as i64)
    .map(|rank| Some(40_000 * rank))
    .collect();
  assert_eq!(seen, ordered, "{name}: the premise: shown in that order");
  let (row, frames, ..) = h264_fixture(corpus);
  let packets = raw
    .iter()
    .zip(&units)
    .map(|((bytes, (pts, dts)), units)| {
      let irap = units.iter().any(|unit| matches!(unit[1] >> 3, 7..=9));
      let flags = if irap {
        PacketFlags::KEY
      } else {
        PacketFlags::empty()
      };
      video_at(
        &video_holding(&frames[0], bytes).with_flags(flags),
        Some(*pts),
        *dts,
      )
    })
    .collect();
  let source = output(corpus, &format!("l290-{name}.266"));
  std::fs::write(&source, &stream).expect("the raw stream");
  Encoded {
    name,
    codec: VVC,
    row: Box::new(move |tag| restated(&row, VVC, &stated, tag, None)),
    packets,
    source,
  }
}

/// **L290 — whether the pictures after a refused one are said to may refer to
/// it is the units' headers' to tell, whatever the order of their times**
/// (Codex final review of 8fbd3e0, 303 and 304). Real encoders' streams, their
/// packets at their own times: x264's of P pictures alone; of non-reference B
/// pictures, `b`, which no picture refers to, presented before the P pictures
/// decoded before them; of reference B pictures too, `B`, as its pyramid has
/// them; x265's of trailing pictures alone; of open groups, whose CRA pictures
/// lead RASL pictures, after the sub-layer non-reference `TRAIL_N` ones; of
/// closed ones leading RADL pictures; and VVenC's of RADL pictures, of RASL
/// pictures, and of STSA ones. Each row loses its pictures to a time gone by,
/// writes every other at its own, and says at the first written after them
/// whether [`Uncarried::ReferencesRefused`] is said there — its kinds and
/// whether its times are reordered written out, and held to the stream — in
/// every container of the codec, MPEG-TS and the raw stream too:
///
/// - said where a lost picture may be read by it: one of H.264's of a
///   `nal_ref_idc` not 0; any of HEVC's or VVC's not leading, `TRAIL_N` among
///   them, which a picture of a higher sub-layer may read; a leading one, where
///   the picture written is a leading one too, or VVC's STSA;
/// - not said where no picture after can be read it: an H.264 picture of
///   `nal_ref_idc` 0; leading pictures, where the picture written is a trailing
///   or an IRAP one; or where the picture written is an IDR one.
///
/// 8fbd3e0 said every row but those the IDR ends. A writer that says it only
/// where the picture written is presented when it is decoded fails the rows
/// marked reordered and said (Codex's `mut-gap.py`).
///
/// PLANT: the line said where the presentation time is the decode time alone;
/// of a non-reference H.264 picture; a leading one before a trailing one not
/// ended, or ended before a leading one; `TRAIL_N` taken for a picture none
/// reads; an STSA taken to end VVC's leading pictures.
#[test]
fn l290_the_kinds_of_the_pictures_lost_and_written_say_whether_one_may_read_another() {
  let Some(corpus) = Corpus::new() else { return };
  type Row = (&'static [usize], &'static str, bool);
  let h264 = |name, more| ten(&corpus, H264, (name, 64, more)).0;
  let hevc = |name, more| ten(&corpus, HEVC, (name, 64, more)).0;
  let table: Vec<(Encoded, &str, &[Row])> = vec![
    (
      h264("h264-p", ""),
      "IDR P P P P IDR P P P P",
      &[
        (&[2], "P → P", true),
        (&[4], "P → IDR", false),
        (&[1, 2, 3], "P P P → P", true),
      ],
    ),
    (
      h264(
        "h264-b",
        ":keyint=10:min-keyint=10:bframes=2:b-pyramid=none:b-adapt=0",
      ),
      "IDR P b b P b b P b b",
      &[
        (&[2], "b → b", false),
        (&[3], "b → P, reordered", false),
        (&[1], "P → b", true),
        (&[1, 2, 3], "P b b → P, reordered", true),
      ],
    ),
    (
      h264(
        "h264-pyramid",
        ":keyint=10:min-keyint=10:bframes=3:b-pyramid=normal:b-adapt=0",
      ),
      "IDR P B b b P B b b P",
      &[
        (&[1], "P → B, reordered", true),
        (&[2], "B → b", true),
        (&[3], "b → b, reordered", false),
        (&[3, 4], "b b → P, reordered", false),
        (&[6], "B → b", true),
      ],
    ),
    (
      hevc("hevc-p", ""),
      "IDR_N_LP TRAIL_R TRAIL_R TRAIL_R TRAIL_R IDR_N_LP TRAIL_R TRAIL_R TRAIL_R TRAIL_R",
      &[
        (&[2], "TRAIL_R → TRAIL_R", true),
        (&[4], "TRAIL_R → IDR_N_LP", false),
      ],
    ),
    (
      hevc("hevc-open", ":bframes=2:b-adapt=0:b-pyramid=0:open-gop=1"),
      "IDR_N_LP TRAIL_R TRAIL_N TRAIL_N CRA RASL_N TRAIL_R TRAIL_N TRAIL_N TRAIL_R",
      &[
        (&[2], "TRAIL_N → TRAIL_N", true),
        (&[3], "TRAIL_N → CRA, reordered", true),
        (&[4], "CRA → RASL_N", true),
        (&[5], "RASL_N → TRAIL_R, reordered", false),
      ],
    ),
    (
      hevc(
        "hevc-open-3",
        ":keyint=3:min-keyint=3:bframes=2:b-adapt=0:b-pyramid=0:open-gop=1",
      ),
      "IDR_N_LP CRA RASL_N RASL_N CRA RASL_N RASL_N CRA RASL_N RASL_N",
      &[
        (&[2], "RASL_N → RASL_N", true),
        (&[3], "RASL_N → CRA, reordered", false),
        (&[2, 3], "RASL_N RASL_N → CRA, reordered", false),
      ],
    ),
    (
      hevc(
        "hevc-open-pyramid",
        ":keyint=4:min-keyint=4:bframes=3:b-adapt=0:b-pyramid=1:open-gop=1",
      ),
      "IDR_N_LP CRA RASL_R RASL_N RASL_N CRA RASL_R RASL_N RASL_N TRAIL_R",
      &[
        (&[2], "RASL_R → RASL_N", true),
        (&[8], "RASL_N → TRAIL_R, reordered", false),
        (
          &[6, 7, 8],
          "RASL_R RASL_N RASL_N → TRAIL_R, reordered",
          false,
        ),
      ],
    ),
    (
      hevc("hevc-radl", ":bframes=2:b-adapt=0:b-pyramid=0:radl=2"),
      "IDR_N_LP TRAIL_R TRAIL_N IDR_W_RADL RADL_N RADL_N TRAIL_R TRAIL_N TRAIL_R TRAIL_N",
      &[
        (&[2], "TRAIL_N → IDR_W_RADL, reordered", false),
        (&[3], "IDR_W_RADL → RADL_N", true),
        (&[4], "RADL_N → RADL_N", true),
        (&[5], "RADL_N → TRAIL_R, reordered", false),
      ],
    ),
    (
      vvc_shown(
        &corpus,
        "vvc-radl-rasl",
        VVC_SWITCH_A,
        (&[3, 1, 0, 2, 7, 5, 4, 6], 2),
      ),
      "IDR_W_RADL RADL RADL RADL CRA RASL RASL RASL",
      &[
        (&[1], "RADL → RADL", true),
        (&[3], "RADL → CRA, reordered", false),
        (&[5], "RASL → RASL", true),
      ],
    ),
    (
      vvc_shown(
        &corpus,
        "vvc-stsa",
        held_sets::VVENC_A,
        (&[0, 4, 2, 1, 3, 8, 6, 5, 7, 10, 9], 2),
      ),
      "IDR_N_LP TRAIL STSA STSA STSA CRA RASL RASL RASL STSA STSA",
      &[
        (&[1], "TRAIL → STSA, reordered", true),
        (&[4], "STSA → CRA, reordered", true),
        (&[8], "RASL → STSA, reordered", true),
      ],
    ),
    (
      vvc_shown(
        &corpus,
        "vvc-radl-stsa",
        VVENC_ALF_STREAM,
        (&[7, 3, 1, 0, 2, 5, 4, 6, 11, 9, 8, 10], 3),
      ),
      "IDR_W_RADL RADL RADL RADL RADL RADL RADL RADL STSA STSA STSA STSA",
      &[
        (&[2], "RADL → RADL", true),
        (&[7], "RADL → STSA, reordered", true),
      ],
    ),
  ];
  for (stream, kinds, rows) in &table {
    let name = stream.name;
    let codec = stream.codec;
    let packets: Vec<&Video> = stream
      .packets
      .iter()
      .map(VideoTrackPacket::packet)
      .collect();
    let named: Vec<&str> = packets
      .iter()
      .map(|packet| picture_kind(codec, packet.data().as_ref()))
      .collect();
    assert_eq!(named.join(" "), *kinds, "{name}: the premise: its pictures");
    let mut containers = roads(codec);
    containers.push(("ts", ContainerName::new("mpegts"), None, false));
    if codec != VVC {
      let raw = if codec == H264 { "h264" } else { "hevc" };
      containers.push((raw, ContainerName::new(raw), None, false));
    }
    for &(lost, row, said) in *rows {
      let next = lost.last().expect("a picture lost") + 1;
      let reordered = packets[next].pts() != packets[next].dts();
      let lost_kinds: Vec<&str> = lost.iter().map(|&at| named[at]).collect();
      let premise = format!(
        "{} → {}{}",
        lost_kinds.join(" "),
        named[next],
        if reordered { ", reordered" } else { "" }
      );
      assert_eq!(premise, row, "{name}: the premise of the row");
      for (road, container, tag, _) in &containers {
        let what = format!("{name}, {road}, {row}");
        let target = output(&corpus, &format!("l290-{name}-{}.{road}", lost[0]));
        let mut muxer = muxer_into(&target, container.clone(), vec![(stream.row)(*tag)]);
        let mut written = 0;
        for (index, packet) in stream.packets.iter().enumerate() {
          if lost.contains(&index) {
            let late = video_at(packet.packet(), Some(-10_000), -10_000);
            let error = muxer.write_video(late).expect_err("a time gone by");
            assert!(
              !matches!(
                error,
                MuxError::Backend {
                  refusal: FfmpegMuxRefusal::Payload { .. },
                  ..
                }
              ),
              "{what}: the premise: refused for its time"
            );
          } else {
            wrote(muxer.write_video(packet.clone()), &what);
            written += 1;
          }
        }
        let mut lines = of_sets(muxer.report());
        lines.retain(|line| matches!(line, Uncarried::ReferencesRefused { .. }));
        let at = packets[next].dts().expect("a decode time");
        let expected: Vec<Uncarried> = said
          .then_some(Uncarried::ReferencesRefused {
            track: TrackIndex::new(0),
            at,
          })
          .into_iter()
          .collect();
        assert_eq!(lines, expected, "{what}");
        muxer.finish().expect("finished");
        assert_eq!(samples_of(&target).len(), written, "{what}");
      }
    }
  }
}

/// **L291 — a packet behind lengths of another size than the file's reader
/// splits its units by is refused by name, or its point said** (Codex final
/// review of 8fbd3e0, 301 and 307). Two clips of the same ten pictures of
/// x264's, and of x265's, of the same sets, joined at the second key: one's
/// units behind lengths of four bytes and the other's of two, each its record
/// declaring its own, the first's stated and the second's beside its first key
/// — both ways round. FFmpeg's decoders take the size of a record with its sets,
/// and the Annex B filters of MPEG-TS and the raw streams theirs:
///
/// - MP4 writes the second record as a description of its own: the copy reads
///   as the stream, from its start and from the second key, nothing said;
/// - FLV writes it as a header, which a reader from the start takes, and one
///   that starts at the second key does not: the copy reads as the stream from
///   its start, and that key is said ([`Uncarried::RandomAccess`]); from it,
///   it does not. 8fbd3e0 said nothing;
/// - Matroska writes no second record: the second clip refused by name
///   ([`PayloadRule::LengthSizeChanged`]), the copy the first's; 8fbd3e0 wrote
///   it, read as nothing past the first;
/// - MPEG-TS and the raw stream, under the filter: H.264's takes the new
///   `avcC`, and the copy reads as the stream; HEVC's does not, and the second
///   clip is refused by name, the copy the first's, the file finished. 8fbd3e0
///   handed the packet to libavformat, whose write failed, and every write
///   after it. And of H.264, where the packet that brings the record is lost
///   to its time, the filter never has it: the packets after it are refused
///   alike.
///
/// What the refusal says to do — a new file at that key, of the second's
/// record — reads as the stream's second clip.
///
/// PLANT: the lengths' size not taken of a record, or of a new one; a reader
/// that starts at a later point taken to hold the new size; the filter's size
/// taken of a new `hvcC`, or not of a new `avcC`.
#[test]
fn l291_a_packet_behind_lengths_of_another_size_is_refused_or_its_point_said() {
  let Some(corpus) = Corpus::new() else { return };
  let shown = |shown: &[Shown]| -> Vec<_> {
    shown
      .iter()
      .map(|shown| (shown.size, shown.picture))
      .collect()
  };
  // A file's pictures from its start; a raw stream's, of no times, as its
  // packets come.
  let read = |codec: AVCodecID, path: &Path| {
    let raw = path
      .extension()
      .is_some_and(|ending| ending == "h264" || ending == "hevc");
    if !raw {
      return shown(&seen_file(path, None).0.pictures);
    }
    let packets: Vec<_> = samples_of(path)
      .into_iter()
      .enumerate()
      .map(|(index, sample)| (sample.bytes, (40 * index as i64, 40 * index as i64)))
      .collect();
    shown(&seen_raw(codec, &packets).pictures)
  };
  for (codec, clip, raw) in [
    (H264, ("h264-64", 64, ""), "h264"),
    (HEVC, ("hevc-64", 64, ""), "hevc"),
  ] {
    let (stream, config) = ten(&corpus, codec, clip);
    let (source, _) = seen_file(&stream.source, None);
    let source = shown(&source.pictures);
    assert_eq!(source.len(), 10, "the premise: ten pictures");
    let four = pure_record(codec, &config, false);
    let (two, _) = of_short_lengths(codec, &four, &[]);
    let followed = codec == H264;
    for first_short in [false, true] {
      let (opening, second) = if first_short {
        (&two, &four)
      } else {
        (&four, &two)
      };
      let packet = |index: usize| {
        let video = stream.packets[index].packet();
        let bytes = behind_lengths(video.data().as_ref());
        let bytes = if (index < 5) == first_short {
          of_short_lengths(codec, &four, &bytes).1
        } else {
          bytes
        };
        let beside = (index == 5).then_some(&second[..]);
        offered(video, (&bytes, index), beside)
      };
      for (road, container) in [
        ("mp4", ContainerName::MP4),
        ("flv", ContainerName::new("flv")),
        ("mkv", ContainerName::MATROSKA),
        ("ts", ContainerName::new("mpegts")),
        (raw, ContainerName::new(raw)),
      ] {
        let what = format!("{raw}, the first of short lengths {first_short}, {road}");
        let target = output(&corpus, &format!("l291-{raw}-{first_short}.{road}"));
        let row = restated(&(stream.row)(None), codec, opening, None, None);
        let mut muxer = muxer_into(&target, container.clone(), vec![row]);
        let refuses = road == "mkv" || (matches!(road, "ts" | "h264" | "hevc") && !followed);
        for index in 0..10 {
          if index >= 5 && refuses {
            refused(
              &mut muxer,
              &packet(index),
              PayloadRule::LengthSizeChanged,
              &what,
            );
          } else {
            wrote(muxer.write_video(packet(index)), &what);
          }
        }
        let lines = of_sets(muxer.report());
        muxer.finish().expect("finished");
        let seen = read(codec, &target);
        if refuses {
          assert_eq!(lines, [], "{what}");
          assert_eq!(seen, source[..5], "{what}: the first's");
          // What the refusal says to do: a file of its own from that key on.
          let target = output(&corpus, &format!("l291-{raw}-{first_short}-second.{road}"));
          let row = restated(&(stream.row)(None), codec, second, None, None);
          let mut muxer = muxer_into(&target, container, vec![row]);
          for index in 5..10 {
            wrote(muxer.write_video(packet(index)), &what);
          }
          muxer.finish().expect("finished");
          assert_eq!(read(codec, &target), source[5..], "{what}: the second's");
          continue;
        }
        assert_eq!(seen, source, "{what}: from its start");
        if matches!(road, "ts" | "h264" | "hevc") {
          assert_eq!(lines, [], "{what}");
          continue;
        }
        let (later, _) = seen_file(&target, Some(200_000));
        if road == "mp4" {
          assert_eq!(lines, [], "{what}");
          assert_eq!(
            shown(&later.pictures),
            source[5..],
            "{what}: from its second key"
          );
        } else {
          let [Uncarried::RandomAccess { track, at }] = &lines[..] else {
            panic!("{what}: its second key, once: {lines:?}");
          };
          let micro = at.pts() * 1_000_000 * i64::from(at.timebase().num())
            / i64::from(at.timebase().den().get());
          assert_eq!((track.get(), micro), (0, 200_000), "{what}");
          assert_ne!(
            shown(&later.pictures),
            source[5..],
            "{what}: the premise: from the second key, by the first record's lengths"
          );
        }
      }
      // H.264's filter where the packet that brings the record is lost: the
      // packets after it are refused.
      if followed {
        for (road, container) in [
          ("ts", ContainerName::new("mpegts")),
          (raw, ContainerName::new(raw)),
        ] {
          let what =
            format!("{raw}, the first of short lengths {first_short}, {road}, its record lost");
          let target = output(&corpus, &format!("l291-{raw}-{first_short}-lost.{road}"));
          let row = restated(&(stream.row)(None), codec, opening, None, None);
          let mut muxer = muxer_into(&target, container, vec![row]);
          for index in 0..10 {
            if index == 5 {
              let late = video_at(packet(index).packet(), Some(-10_000), -10_000);
              muxer.write_video(late).expect_err("a time gone by");
            } else if index > 5 {
              refused(
                &mut muxer,
                &packet(index),
                PayloadRule::LengthSizeChanged,
                &what,
              );
            } else {
              wrote(muxer.write_video(packet(index)), &what);
            }
          }
          muxer.finish().expect("finished");
          assert_eq!(read(codec, &target), source[..5], "{what}: the first's");
        }
      }
    }
  }
}
