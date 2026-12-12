use core::num::NonZeroI32;

use mediaio_ffmpeg::FfmpegBytes;

use super::*;

fn millis() -> Timebase {
  Timebase::new(1, NonZeroI32::new(1000).expect("non-zero"))
}

/// A packet's times on track 0 at `ms` milliseconds, as a filter's step is
/// handed them.
fn timed_at(ms: i64) -> Timed {
  let at = Timestamp::new(ms, millis());
  Timed {
    track: TrackIndex::new(0),
    pts: Some(at),
    dts: at,
    duration: None,
    pts_ticks: Some(ms),
    dts_ticks: ms,
    duration_ticks: 0,
  }
}

/// PGS's filter mirror over a packet at zero.
fn merge(
  state: PgsState,
  bytes: &[u8],
  side: u64,
  limit: u64,
) -> Result<(PgsState, Step), PayloadRule> {
  pgs_frame_merge(state, timed_at(0), bytes, side, limit)
}

/// The report table's language rule for a timed track of `family`.
fn language(family: Family, tag: &str) -> bool {
  kept(
    (family, audited_for(family)),
    Road::Timed,
    TrackKind::Audio,
    CodecId::AAC,
    TrackDisposition::empty(),
  )
  .language
  .keeps(tag)
}

/// The flags a timed track of `family`, `kind` and `codec` declaring
/// `flags` loses, by the report table.
fn timed_loses(
  family: Family,
  kind: TrackKind,
  codec: CodecId,
  flags: TrackDisposition,
) -> TrackDisposition {
  flags.difference(
    kept(
      (family, audited_for(family)),
      Road::Timed,
      kind,
      codec,
      flags,
    )
    .flags,
  )
}

/// **MP4 keeps a language only where its three letters pack and unpack
/// to themselves**: three bytes in `0x60..=0x7F`, the first not `0x60`
/// and not all three `0x7F`. Matroska and WebM keep any tag but an empty
/// one and `und`, which read back as none; another container is claimed
/// to keep everything.
#[test]
fn each_container_keeps_the_languages_that_read_back_as_themselves() {
  for carried in ["eng", "jpn", "und", "ger", "a``", "z\u{7f}\u{7f}"] {
    assert!(language(Family::Mp4, carried), "{carried:?}");
  }
  for dropped in [
    "en",
    "en-US",
    "engl",
    "ENG",
    "",
    "e1g",
    "`ab",
    "\u{7f}\u{7f}\u{7f}",
    "éng",
  ] {
    assert!(!language(Family::Mp4, dropped), "{dropped:?}");
  }
  for family in [Family::Matroska, Family::WebM] {
    for carried in ["eng", "en-US", "jpn"] {
      assert!(language(family, carried), "{family:?} {carried:?}");
    }
    for dropped in ["", "und"] {
      assert!(!language(family, dropped), "{family:?} {dropped:?}");
    }
  }
  for tag in ["", "und", "en-US"] {
    assert!(language(Family::Other, tag), "{tag:?}");
  }
}

/// **Each container drops the flags it has no field for on a timed
/// stream, and only those** — Matroska's text descriptions on a subtitle
/// track alone.
#[test]
fn each_container_reports_the_disposition_flags_it_drops() {
  use TrackDisposition as D;
  let every = D::DEFAULT | D::FORCED | D::COMMENT | D::KARAOKE | D::ORIGINAL;
  assert_eq!(
    timed_loses(Family::Matroska, TrackKind::Video, CodecId::H264, every),
    D::KARAOKE
  );
  // Original and dub at once: Matroska writes neither.
  assert_eq!(
    timed_loses(
      Family::Matroska,
      TrackKind::Audio,
      CodecId::AAC,
      D::ORIGINAL | D::DUB
    ),
    D::ORIGINAL | D::DUB
  );
  // Text descriptions: a subtitle track's alone.
  assert_eq!(
    timed_loses(
      Family::Matroska,
      TrackKind::Audio,
      CodecId::AAC,
      D::DESCRIPTIONS | D::VISUAL_IMPAIRED
    ),
    D::DESCRIPTIONS
  );
  assert_eq!(
    timed_loses(
      Family::Matroska,
      TrackKind::Subtitle,
      CodecId::SUBRIP,
      D::DESCRIPTIONS
    ),
    D::empty()
  );
  assert_eq!(
    timed_loses(Family::WebM, TrackKind::Video, CodecId::VP9, every),
    D::COMMENT | D::KARAOKE | D::ORIGINAL
  );
  // A WebVTT track's first kind travels in its codec id.
  assert_eq!(
    timed_loses(
      Family::WebM,
      TrackKind::Subtitle,
      CodecId::WEBVTT,
      D::CAPTIONS | D::METADATA
    ),
    D::METADATA
  );
  assert_eq!(
    timed_loses(Family::Mp4, TrackKind::Video, CodecId::H264, every),
    D::KARAOKE | D::ORIGINAL
  );
  // An attached picture on a timed track is dropped, so MP4 does not
  // take the track for a cover.
  assert_eq!(
    timed_loses(
      Family::Mp4,
      TrackKind::Video,
      CodecId::PNG,
      D::ATTACHED_PIC | D::DEFAULT
    ),
    D::ATTACHED_PIC
  );
  // An unnamed bit is no flag any container here writes.
  let unnamed = D::from_bits_retain(1 << 30);
  assert_eq!(
    timed_loses(Family::Matroska, TrackKind::Video, CodecId::H264, unnamed),
    unnamed
  );
  assert_eq!(
    timed_loses(
      Family::Other,
      TrackKind::Video,
      CodecId::H264,
      every | unnamed
    ),
    D::empty(),
    "nothing is claimed for a container this release does not know",
  );
}

/// **An attachment's road keeps fewer fields than a timed stream.** An
/// attachment Matroska writes keeps its filename, MIME type and language
/// but no flag; MP4's cover keeps its attached-picture flag alone.
#[test]
fn an_attachment_road_keeps_what_its_container_writes_for_it() {
  use TrackDisposition as D;
  let attachment = kept(
    (Family::Matroska, Audited::Matroska),
    Road::Attachment,
    TrackKind::Attachment,
    CodecId::TTF,
    D::DEFAULT | D::FORCED,
  );
  assert!(attachment.filename && attachment.mime_type);
  assert!(attachment.language.keeps("und") && attachment.language.keeps(""));
  assert_eq!(attachment.flags, D::empty());
  let cover = kept(
    (Family::Mp4, Audited::Mov(MovMode::Mp4)),
    Road::Cover,
    TrackKind::Attachment,
    CodecId::PNG,
    D::ATTACHED_PIC | D::DEFAULT | D::COMMENT,
  );
  assert!(!cover.filename && !cover.mime_type && !cover.language.keeps("eng"));
  assert_eq!(cover.flags, D::ATTACHED_PIC);
}

/// **Matroska labels an attachment with its codec's MIME type, or
/// `text/plain` for text, and nothing else.**
#[test]
fn matroska_names_an_attachments_mime_type_from_its_codec() {
  assert_eq!(
    matroska_mime_type(CodecId::TTF),
    Some("application/x-truetype-font")
  );
  assert_eq!(matroska_mime_type(CodecId::PNG), Some("image/png"));
  assert_eq!(matroska_mime_type(CodecId::TEXT), Some("text/plain"));
  assert_eq!(matroska_mime_type(CodecId::NONE), None);
  assert!(is_cover_codec(CodecId::PNG) && is_cover_codec(CodecId::MJPEG));
  assert!(!is_cover_codec(CodecId::TTF));
}

/// **A chapter's span is counted in its own time base, and one that
/// starts before zero or runs backwards is refused by name.**
#[test]
fn a_chapter_span_is_counted_in_its_own_ruler_and_judged() {
  let nanos = Timebase::new(1, NonZeroI32::new(1_000_000_000).expect("non-zero"));
  let chapter = Chapter::<Ffmpeg>::new(
    1,
    nanos,
    Timestamp::new(1500, millis()),
    Timestamp::new(3000, millis()),
  );
  assert_eq!(
    chapter_span(0, &chapter).expect("a span"),
    (1_500_000_000, 3_000_000_000)
  );
  let backwards = Chapter::<Ffmpeg>::new(
    2,
    millis(),
    Timestamp::new(30, millis()),
    Timestamp::new(10, millis()),
  );
  assert!(matches!(
    chapter_span(4, &backwards),
    Err(MuxOpenError::ChapterSpan { chapter: 4 })
  ));
  let early = Chapter::<Ffmpeg>::new(
    3,
    millis(),
    Timestamp::new(-1, millis()),
    Timestamp::new(10, millis()),
  );
  assert!(matches!(
    chapter_span(5, &early),
    Err(MuxOpenError::ChapterSpan { chapter: 5 })
  ));
  let titled = chapter.with_title(Some(Utf8Bytes::from("a\0b")));
  assert!(matches!(
    chapter_span(6, &titled),
    Err(MuxOpenError::ChapterTitleWithNul { chapter: 6 })
  ));
}

/// **An ADTS header is its first twelve bits set**, in a packet of more
/// than two bytes, as MP4 and Matroska read one.
#[test]
fn an_adts_header_is_read_as_mp4_and_matroska_read_one() {
  assert!(adts_header(&[0xFF, 0xF1, 0x50]));
  assert!(adts_header(&[0xFF, 0xF9, 0x00, 0x00]));
  assert!(!adts_header(&[0xFF, 0xF1]), "two bytes are not enough");
  assert!(!adts_header(&[0x21, 0x10, 0x05]), "raw AAC");
  assert!(!adts_header(&[0xFF, 0xE1, 0x00]));
}

/// **OBUs parse as libavcodec's `parse_obu_header` parses them**: a
/// header byte with its forbidden bit clear, an extension byte where
/// flagged, a LEB128 size where flagged — else the rest of the packet —
/// and a payload inside the packet, OBU after OBU.
#[test]
fn obus_parse_as_libavcodec_parses_them() {
  // A temporal delimiter (type 2, sized, 0 bytes), then a frame OBU
  // (type 6, sized, 3 bytes).
  assert!(obus_parse(&[0x12, 0x00, 0x32, 0x03, 1, 2, 3]));
  // An OBU without a size runs to the packet's end.
  assert!(obus_parse(&[0x30, 1, 2, 3, 4]));
  // With an extension byte.
  assert!(obus_parse(&[0x36, 0x08, 0x02, 9, 9]));
  // A two-byte LEB128 size: 128.
  let mut long = vec![0x32, 0x80, 0x01];
  long.extend([7u8; 128]);
  assert!(obus_parse(&long));
  assert!(obus_parse(&[]), "nothing to parse");
  // The forbidden bit, a size past the packet, a header cut short, a
  // LEB128 running past the packet.
  assert!(!obus_parse(&[0x92, 0x00]));
  assert!(!obus_parse(&[0x32, 0x05, 1, 2]));
  assert!(!obus_parse(&[0x36]));
  assert!(!obus_parse(&[0x32, 0x80, 0x80]));
  assert!(!obus_parse(&[0x36, 0x00, 0x80, 0x80]));
  // A LEB128 is read for eight bytes at most (`leb.h` 57–68): eight with
  // their continuation bits set end it, a size of nothing, and the ten
  // bytes are a whole header.
  assert!(obus_parse(&[
    0x36, 0x00, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x00
  ]));
}

/// A WavPack block of `payload` bytes after its 32-byte header.
fn wavpack_block(payload: usize) -> Vec<u8> {
  let mut block = b"wvpk".to_vec();
  block.extend(u32::try_from(payload + 24).expect("small").to_le_bytes());
  block.extend([0u8; 24]);
  block.extend(vec![5u8; payload]);
  block
}

/// **WavPack blocks parse as Matroska's reformatter parses them, whole**:
/// each tagged `wvpk`, its size in 24..=2^20, and nothing left over.
#[test]
fn wavpack_blocks_parse_whole() {
  let mut two = wavpack_block(10);
  two.extend(wavpack_block(0));
  assert!(wavpack_parse(&two));
  assert!(wavpack_parse(&[]));
  let mut over = wavpack_block(10);
  over.extend([1, 2, 3]);
  assert!(
    !wavpack_parse(&over),
    "bytes left over after the last block"
  );
  let mut short = wavpack_block(10);
  short.truncate(40);
  assert!(!wavpack_parse(&short), "a block cut short");
  let mut tag = wavpack_block(4);
  tag[0] = b'W';
  assert!(!wavpack_parse(&tag));
  let mut size = wavpack_block(4);
  size[4..8].copy_from_slice(&23u32.to_le_bytes());
  assert!(!wavpack_parse(&size), "a size below the header's");
}

/// **Skip-samples side data shortens an MP4 sample as MP4 shortens it**:
/// the longer of a frame and the packet's duration, less the samples to
/// drop from its end, each rounded to the nearest tick.
#[test]
fn skip_samples_shorten_an_mp4_sample_as_mp4_does() {
  let side = |end: u32| {
    let mut bytes = 0u32.to_le_bytes().to_vec();
    bytes.extend(end.to_le_bytes());
    bytes.extend([0, 0]);
    vec![SideDataEntry::new(
      AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32,
      FfmpegBytes::try_copy_from_slice(&bytes).expect("a copy"),
    )]
  };
  // AAC at 48 kHz, in milliseconds: a frame is 21 ms.
  let aac = (1024, 48_000);
  assert!(!skips_below_nothing(&side(1024), 0, aac, millis()));
  assert!(skips_below_nothing(&side(2048), 0, aac, millis()));
  assert!(!skips_below_nothing(&side(2048), 43, aac, millis()));
  assert!(!skips_below_nothing(&[], 0, aac, millis()), "no side data");
  let short = vec![SideDataEntry::new(
    AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32,
    FfmpegBytes::try_copy_from_slice(&[0; 9]).expect("a copy"),
  )];
  assert!(
    !skips_below_nothing(&short, 0, aac, millis()),
    "under 10 bytes"
  );
}

/// **Rescaling rounds to the nearest, half away from zero**, as
/// `av_rescale_q` does.
#[test]
fn a_rescale_rounds_as_av_rescale_q_does() {
  // 1024 samples at 48 kHz: 21.33 ms.
  assert_eq!(rescale_nearest(1024, 1000, 48_000), 21);
  // 312 samples at 48 kHz: 6.5 ms, half away from zero.
  assert_eq!(rescale_nearest(312, 1000, 48_000), 7);
  assert_eq!(rescale_nearest(0, 1000, 48_000), 0);
}

/// **MP4 configures from the extradata a stream will hold**: H.264 with
/// none is refused, with an `avcC` written as offered, with an Annex B
/// configuration rewritten as length prefixes — in Matroska too, which
/// reads Annex B by its start code.
#[test]
fn a_configuration_is_judged_and_its_rewrite_reported() {
  let rewrites_of = |family, _kind: TrackKind, codec, extradata: &[u8]| {
    rewrites(
      (family, audited_for(family), TrackKind::Video),
      codec,
      extradata,
      true,
    )
    .collect::<Vec<_>>()
  };
  assert!(configuration_missing(
    Family::Mp4,
    CodecId::H264,
    &[],
    (true, false)
  ));
  assert!(configuration_missing(
    Family::Mp4,
    CodecId::HEVC,
    &[],
    (true, false)
  ));
  assert!(!configuration_missing(
    Family::Mp4,
    CodecId::H264,
    &[1, 2],
    (true, false)
  ));
  assert!(configuration_missing(
    Family::Matroska,
    CodecId::AV1,
    &[],
    (true, false)
  ));
  assert!(configuration_missing(
    Family::WebM,
    CodecId::AV1,
    &[],
    (true, false)
  ));
  assert!(!configuration_missing(
    Family::Other,
    CodecId::H264,
    &[],
    (true, false)
  ));
  // MP4's AAC, AV1, FLAC and MPEG-4 ALS, and Matroska's AAC, take their
  // first packet's new extradata as their configuration (R9: ruling 4a);
  // not AVIF's, nor WebM's.
  for (family, audited, codec, takes) in [
    (Family::Mp4, Audited::Mov(MovMode::Mp4), CodecId::AAC, true),
    (Family::Mp4, Audited::Mov(MovMode::Mp4), CodecId::AV1, true),
    (Family::Mp4, Audited::Mov(MovMode::Mp4), CodecId::FLAC, true),
    (Family::Mp4, Audited::Mov(MovMode::Mp4), MP4ALS, true),
    (Family::Mp4, Audited::Mov(MovMode::Mov), CodecId::AAC, true),
    (
      Family::Mp4,
      Audited::Mov(MovMode::Mp4),
      CodecId::H264,
      false,
    ),
    (
      Family::Mp4,
      Audited::Mov(MovMode::Mp4),
      CodecId::OPUS,
      false,
    ),
    (
      Family::Mp4,
      Audited::Mov(MovMode::Avif),
      CodecId::AV1,
      false,
    ),
    (Family::Matroska, Audited::Matroska, CodecId::AAC, true),
    (Family::Matroska, Audited::Matroska, CodecId::AV1, true),
    (Family::WebM, Audited::WebM, CodecId::AV1, true),
  ] {
    assert_eq!(
      first_packet_configures(family, audited, codec),
      takes,
      "{audited:?} {codec:?}"
    );
    assert_eq!(
      configuration_missing(family, codec, &[], (false, takes)),
      !takes,
      "{audited:?} {codec:?}"
    );
  }
  // AAC's comes from its first ADTS header with the automatic filters on;
  // with them off MP4 and Matroska need it stated, or brought by the first
  // packet.
  for family in [Family::Mp4, Family::Matroska] {
    assert!(
      configuration_missing(family, CodecId::AAC, &[], (false, false)),
      "{family:?}"
    );
    assert!(
      !configuration_missing(family, CodecId::AAC, &[], (true, false)),
      "{family:?}"
    );
    assert!(
      !configuration_missing(family, CodecId::AAC, &[0x11, 0x90], (false, false)),
      "{family:?}"
    );
  }
  let avcc = [1, 0x64, 0, 0x1F];
  let annex = [0, 0, 0, 1, 0x67];
  assert_eq!(
    rewrites_of(Family::Mp4, TrackKind::Video, CodecId::H264, &avcc),
    vec![]
  );
  assert_eq!(
    rewrites_of(Family::Mp4, TrackKind::Video, CodecId::H264, &annex),
    vec![Rewrite::LengthPrefixed]
  );
  assert_eq!(
    rewrites_of(Family::Matroska, TrackKind::Video, CodecId::H264, &annex),
    vec![Rewrite::LengthPrefixed]
  );
  assert_eq!(
    rewrites_of(Family::Matroska, TrackKind::Video, CodecId::H264, &avcc),
    vec![]
  );
  // HEVC needs more than six bytes.
  assert_eq!(
    rewrites_of(Family::Mp4, TrackKind::Video, CodecId::HEVC, &annex),
    vec![]
  );
  assert_eq!(
    rewrites_of(
      Family::Mp4,
      TrackKind::Video,
      CodecId::HEVC,
      &[0, 0, 1, 0x40, 1, 2, 3]
    ),
    vec![Rewrite::LengthPrefixed]
  );
  assert_eq!(
    rewrites_of(Family::WebM, TrackKind::Video, CodecId::AV1, &[0x81]),
    vec![Rewrite::ObusFiltered]
  );
  assert_eq!(
    rewrites_of(Family::Mp4, TrackKind::Subtitle, CodecId::MOV_TEXT, &[]),
    vec![Rewrite::CueEnds]
  );
  assert_eq!(
    rewrites_of(
      Family::Mp4,
      TrackKind::Subtitle,
      CodecId::TTML,
      b"lavc-ttmlenc"
    ),
    vec![Rewrite::ParagraphsJoined]
  );
  assert_eq!(
    rewrites_of(Family::Mp4, TrackKind::Audio, CodecId::EAC3, &[]),
    vec![Rewrite::Ac3Parsed]
  );
  assert_eq!(
    rewrites_of(Family::Matroska, TrackKind::Audio, CodecId::WAVPACK, &[]),
    vec![Rewrite::WavPackHeaders]
  );
  // Table H's field rows: a raw stream writes no time and no key flag;
  // IVF the presentation time alone; WAV's PCM, whose every frame is a key
  // frame, loses no flag.
  let field_rows = |audited, codec| {
    rewrites((Family::Other, audited, TrackKind::Video), codec, &[], true).collect::<Vec<_>>()
  };
  assert_eq!(
    field_rows(Audited::Raw(CodecId::H264), CodecId::H264),
    vec![Rewrite::Timeline, Rewrite::SyncFromBitstream]
  );
  assert_eq!(
    field_rows(Audited::Ivf, CodecId::VP9),
    vec![Rewrite::Durations, Rewrite::SyncFromBitstream]
  );
  assert_eq!(
    field_rows(Audited::Wav { w64: false }, CodecId::PCM_S16LE),
    vec![Rewrite::Timeline]
  );
}

/// The audited muxer a family's unit laws stand for.
fn audited_for(family: Family) -> Audited {
  match family {
    Family::Mp4 => Audited::Mov(MovMode::Mp4),
    Family::Matroska => Audited::Matroska,
    Family::WebM => Audited::WebM,
    Family::Other => Audited::MpegTs,
  }
}

/// **The durations a container does not keep are reported at open**:
/// Matroska's and WebM's of a video or audio track with no default
/// duration. MP4's are reported while writing, where the packets do not
/// abut, so none is at open; APV's size prefix is not, as MP4's reader
/// takes it back off.
#[test]
fn a_duration_the_container_does_not_keep_is_reported() {
  let rewrites_of = |family, _kind: TrackKind, codec, default_duration| {
    rewrites(
      (family, audited_for(family), TrackKind::Video),
      codec,
      &[],
      default_duration,
    )
    .collect::<Vec<_>>()
  };
  for family in [Family::Matroska, Family::WebM] {
    assert_eq!(
      rewrites_of(family, TrackKind::Video, CodecId::VP9, false),
      vec![Rewrite::Durations],
      "{family:?}"
    );
    assert_eq!(
      rewrites_of(family, TrackKind::Audio, CodecId::OPUS, true),
      vec![],
      "{family:?}"
    );
  }
  assert_eq!(
    rewrites_of(Family::Mp4, TrackKind::Video, CodecId::H264, false),
    vec![],
    "MP4 keeps a video packet's duration as the distance to the next"
  );
  assert_eq!(
    rewrites_of(Family::Mp4, TrackKind::Video, CodecId::APV, true),
    vec![]
  );
  assert!(configuration_missing(
    Family::Mp4,
    CodecId::EVC,
    &[],
    (true, false)
  ));
  assert!(!configuration_missing(
    Family::Mp4,
    CodecId::VP9,
    &[],
    (true, false)
  ));
}

/// A ProRes frame of `len` bytes, opening on its atom.
fn prores_frame(len: usize) -> Vec<u8> {
  let mut frame = u32::try_from(len).expect("small").to_be_bytes().to_vec();
  frame.extend(b"icpf");
  frame.resize(len, 7);
  frame
}

/// **A ProRes packet reads back from Matroska only where it opens on its
/// own atom**: the packet's size and `icpf`, with no second atom after it.
#[test]
fn a_prores_packet_reads_back_from_matroska_only_on_its_own_atom() {
  assert!(prores_atom(&prores_frame(64)));
  assert!(prores_atom(&prores_frame(8)));
  let mut wrong_size = prores_frame(64);
  wrong_size[3] = 63;
  assert!(!prores_atom(&wrong_size));
  let mut wrong_tag = prores_frame(64);
  wrong_tag[4] = b'x';
  assert!(!prores_atom(&wrong_tag));
  assert!(!prores_atom(&prores_frame(64)[..7]), "shorter than an atom");
  let mut twice = prores_frame(64);
  twice[12..16].copy_from_slice(b"icpf");
  assert!(!prores_atom(&twice), "a second atom after the first");
}

/// **A WebVTT cue reads back from Matroska's lines only where none of its
/// parts breaks a line it should not**: an identifier and settings each a
/// line, not empty, and a text that does not end in a line break.
#[test]
fn a_webvtt_cue_reads_back_from_its_lines_as_itself() {
  let entry = |kind: AVPacketSideDataType, text: &[u8]| {
    SideDataEntry::new(
      kind as i32,
      FfmpegBytes::try_copy_from_slice(text).expect("a copy"),
    )
  };
  let id = |text: &[u8]| entry(AVPacketSideDataType::AV_PKT_DATA_WEBVTT_IDENTIFIER, text);
  let settings = |text: &[u8]| entry(AVPacketSideDataType::AV_PKT_DATA_WEBVTT_SETTINGS, text);
  assert!(webvtt_cue(b"hello", &[]));
  assert!(webvtt_cue(b"two\nlines", &[id(b"c1"), settings(b"line:0")]));
  assert!(webvtt_cue(b"", &[]), "an empty cue");
  assert!(
    !webvtt_cue(b"hello\n", &[]),
    "a text ending in a line break"
  );
  assert!(!webvtt_cue(b"hello\r", &[]));
  assert!(!webvtt_cue(b"hello", &[id(b"c\n1")]));
  assert!(!webvtt_cue(b"hello", &[settings(b"a\rb")]));
  assert!(
    !webvtt_cue(b"hello", &[id(b"")]),
    "an empty identifier given"
  );
}

/// An AC-3 frame header: bit stream id 8, 48 kHz, frame size code 14 —
/// 448 bytes.
const AC3: [u8; 8] = [0x0B, 0x77, 0, 0, 0x0E, 0x40, 0, 0];

/// An E-AC-3 frame header of `blocks_code` and `kind` — 0 independent, 1
/// dependent — substream 0, 768 bytes, stereo, bit stream id 16.
fn eac3(kind: u8, blocks_code: u8) -> Vec<u8> {
  vec![
    0x0B,
    0x77,
    (kind << 6) | 0x01,
    0x7F,
    (blocks_code << 4) | 0x04,
    0x80,
    0,
    0,
  ]
}

/// `header` padded to the frame size it states: `size` bytes.
fn frame(header: &[u8], size: usize) -> Vec<u8> {
  let mut frame = header.to_vec();
  frame.resize(size, 0);
  frame
}

/// **AC-3 and E-AC-3 headers parse as libavcodec's parser parses them**:
/// its sync word and bit stream id, AC-3's sample rate and frame size
/// codes, E-AC-3's frame type, size, sample rates, substream and a
/// dependent frame's channel map — reading zeros past the bytes it has.
#[test]
fn ac3_headers_parse_as_libavcodec_parses_them() {
  assert_eq!(
    ac3_header(&AC3),
    Some(Ac3Header {
      bsid: 8,
      frame_type: 2,
      size: 448,
      blocks: 6
    })
  );
  assert_eq!(
    ac3_header(&eac3(0, 3)),
    Some(Ac3Header {
      bsid: 16,
      frame_type: 0,
      size: 768,
      blocks: 6
    })
  );
  assert_eq!(ac3_header(&eac3(0, 1)).map(|header| header.blocks), Some(2));
  // Two bytes of sync and zeros past them: an AC-3 frame of 128 bytes.
  assert_eq!(
    ac3_header(&[0x0B, 0x77]).map(|header| header.size),
    Some(128)
  );
  let mut no_sync = AC3;
  no_sync[0] = 0x0C;
  assert_eq!(ac3_header(&no_sync), None);
  let mut bsid = AC3;
  bsid[5] = 17 << 3;
  assert_eq!(ac3_header(&bsid), None, "a bit stream id past 16");
  let mut rate = AC3;
  rate[4] = 0xC0 | 0x0E;
  assert_eq!(ac3_header(&rate), None, "AC-3's reserved sample rate");
  let mut size = AC3;
  size[4] = 38;
  assert_eq!(ac3_header(&size), None, "a frame size code past 37");
  let mut reserved = eac3(0, 3);
  reserved[2] |= 0xC0;
  assert_eq!(ac3_header(&reserved), None, "E-AC-3's reserved frame type");
  let mut substream = eac3(0, 3);
  substream[2] |= 1 << 3;
  assert_eq!(
    ac3_header(&substream),
    None,
    "a substream other than the first"
  );
  let mut tiny = eac3(0, 3);
  tiny[2..4].copy_from_slice(&[0x00, 0x02]);
  assert_eq!(ac3_header(&tiny), None, "a frame of 6 bytes");
  let mut rates = eac3(0, 3);
  rates[4] = 0xF4;
  assert_eq!(ac3_header(&rates), None, "both sample rate codes reserved");
  // A dependent frame's channel map: 22 channels is past 16; two is not.
  let mut wide = eac3(1, 3);
  wide.truncate(6);
  wide.extend([0x1F, 0xFF, 0xF0]);
  assert_eq!(ac3_header(&wide), None);
  let mut pair = eac3(1, 3);
  pair.truncate(6);
  pair.extend([0x1A, 0x00, 0x00]);
  assert_eq!(ac3_header(&pair).map(|header| header.frame_type), Some(1));
}

/// An AC-3 or E-AC-3 packet of `bytes` at decode time `dts`, of `duration`
/// ticks as offered and handed to MP4, without skip samples.
fn ac3_at(bytes: &[u8], dts: i64, duration: i64) -> Ac3Packet<'_> {
  Ac3Packet {
    bytes,
    dts,
    duration,
    offered: (duration > 0).then_some(duration),
    skip_end: None,
    cts: 0,
    discard: false,
  }
}

/// What MP4 learns of the track from `bytes`, at zero, of no duration, the
/// sample it joins unbounded.
fn take(state: Ac3State, eac3: bool, bytes: &[u8]) -> Result<Ac3State, PayloadRule> {
  ac3_packet(state, eac3, ac3_at(bytes, 0, 0), u64::MAX >> 1).map(|(state, _)| state)
}

/// **MP4's AC-3 handling is held as MP4 holds it**: a header that does not
/// parse; an E-AC-3 track's first packet tiled by dependent frames; a
/// second independent frame ending the first set; frames of fewer than six
/// blocks joined into sixes, and none past.
#[test]
fn mp4s_ac3_handling_is_mirrored() {
  let start = Ac3State::default();
  let alone = Some(Ac3Sample {
    duration: 0,
    closing: 0,
  });
  let ac3 = frame(&AC3, 448);
  let learned = take(start, false, &ac3).expect("an AC-3 frame");
  assert_eq!(
    learned,
    Ac3State {
      done: true,
      bsid: 8,
      run: None,
      last: alone,
    }
  );
  assert_eq!(
    take(learned, false, &[1, 2, 3]),
    Err(PayloadRule::Ac3Header)
  );
  // E-AC-3: the first packet, alone or with a dependent frame after it.
  let independent = frame(&eac3(0, 3), 768);
  let first = take(start, true, &independent).expect("one frame");
  assert_eq!(
    first,
    Ac3State {
      done: false,
      bsid: 16,
      run: None,
      last: alone,
    }
  );
  let mut with_dependent = independent.clone();
  with_dependent.extend(frame(&eac3(1, 3), 768));
  assert!(take(start, true, &with_dependent).is_ok());
  let mut with_independent = independent.clone();
  with_independent.extend(frame(&eac3(0, 3), 768));
  assert_eq!(
    take(start, true, &with_independent),
    Err(PayloadRule::Ac3Substreams)
  );
  let mut left_over = independent.clone();
  left_over.extend([1, 2, 3]);
  assert_eq!(
    take(start, true, &left_over),
    Err(PayloadRule::Ac3Substreams)
  );
  // The second independent frame ends the first set: no tiling is asked
  // of it.
  let second = take(first, true, &left_over).expect("the second packet");
  assert!(second.done);
  // Two-block frames join into sixes; a three-block frame after four
  // blocks, or a six-block frame after two, runs past.
  let two = frame(&eac3(0, 1), 768);
  let three = frame(&eac3(0, 2), 768);
  let mut state = second;
  for held in [2, 4, 0] {
    state = take(state, true, &two).expect("two blocks");
    assert_eq!(state.run.map_or(0, |run| run.blocks), held);
  }
  let four = take(take(state, true, &two).expect("two"), true, &two).expect("four");
  assert_eq!(take(four, true, &three), Err(PayloadRule::Ac3Blocks));
  let held = take(state, true, &two).expect("two");
  assert_eq!(take(held, true, &independent), Err(PayloadRule::Ac3Blocks));
}

/// **Every filter table B names is settled where its muxer inserts it, and
/// named for the track where open decides it** (E″ of the census): every
/// `check_bitstream` answers 1 or the insertion's answer, so libavformat
/// decides a muxer's filters at a track's first packet, never later
/// (`mux.c` 1063–1068); a muxer's start inserts the rest whatever the
/// option says. `av1_metadata` in IVF at its start and in OBU at the first
/// packet; `extract_extradata` in FLV where the track states no
/// configuration; the Annex B conversions, undecided until the first
/// packet, in MPEG-TS — and RTP MPEG-TS's nested one, the option aside —
/// and in each raw muxer for its codec.
#[test]
fn every_filter_table_b_names_is_settled_where_its_muxer_inserts_it() {
  use AutomaticFilter as A;
  let settle = |muxer: &str, codec, extradata: &[u8], on| {
    Filter::settle(
      Sites::of(muxer, None),
      Family::of(muxer),
      codec,
      extradata,
      on,
    )
  };
  let named =
    |muxer: &str, codec, extradata: &[u8], on| settle(muxer, codec, extradata, on).named();
  for on in [true, false] {
    assert_eq!(named("ivf", CodecId::AV1, &[], on), Some(A::Av1Metadata));
  }
  assert_eq!(named("wav", CodecId::PCM_S16LE, &[], true), None);
  assert_eq!(named("obu", CodecId::AV1, &[], true), Some(A::Av1Metadata));
  assert_eq!(named("obu", CodecId::AV1, &[], false), None);
  assert_eq!(named("mp4", CodecId::AV1, &[1], true), None);
  for codec in [
    CodecId::H264,
    CodecId::HEVC,
    CodecId::VVC,
    CodecId::AV1,
    CodecId::MPEG4,
  ] {
    assert_eq!(
      named("flv", codec, &[], true),
      Some(A::ExtractExtradata),
      "{codec:?}"
    );
    assert_eq!(
      named("flv", codec, &[1, 2], true),
      None,
      "{codec:?}: configured"
    );
    assert_eq!(named("flv", codec, &[], false), None, "{codec:?}: off");
  }
  let undecided = |filter, configured| Filter::AnnexBUndecided { filter, configured };
  for (codec, filter) in [
    (CodecId::H264, A::H264Mp4ToAnnexB),
    (CodecId::HEVC, A::HevcMp4ToAnnexB),
    (CodecId::VVC, A::VvcMp4ToAnnexB),
  ] {
    assert_eq!(settle("mpegts", codec, &[], true), undecided(filter, false));
    assert_eq!(settle("mpegts", codec, &[], false), Filter::None);
    assert_eq!(
      settle("rtp_mpegts", codec, &[], false),
      undecided(filter, false),
      "nested"
    );
    let raw = match codec {
      CodecId::H264 => "h264",
      CodecId::HEVC => "hevc",
      _ => "vvc",
    };
    assert_eq!(
      settle(raw, codec, &[1], true),
      undecided(filter, false),
      "{raw}"
    );
    assert_eq!(
      settle(raw, codec, &[], true).named(),
      None,
      "{raw}: undecided at open"
    );
  }
  // MPEG-TS asks the configuration's first byte: `configurationVersion` 1,
  // or VVC's reserved `11111`.
  assert_eq!(
    settle("mpegts", CodecId::H264, &[1, 0x64], true),
    undecided(A::H264Mp4ToAnnexB, true)
  );
  assert_eq!(
    settle("mpegts", CodecId::H264, &[0, 0, 0, 1], true),
    undecided(A::H264Mp4ToAnnexB, false)
  );
  assert_eq!(
    settle("mpegts", CodecId::VVC, &[0xFF], true),
    undecided(A::VvcMp4ToAnnexB, true)
  );
  assert_eq!(
    settle("mpegts", CodecId::VVC, &[0x01], true),
    undecided(A::VvcMp4ToAnnexB, false)
  );
  assert_eq!(A::Av1Metadata.name(), "av1_metadata");
  assert_eq!(A::ExtractExtradata.name(), "extract_extradata");
  assert_eq!(A::H264Mp4ToAnnexB.name(), "h264_mp4toannexb");
  assert_eq!(A::HevcMp4ToAnnexB.name(), "hevc_mp4toannexb");
  assert_eq!(A::VvcMp4ToAnnexB.name(), "vvc_mp4toannexb");
}

/// **A filter the first packet decides is inserted, and named, at the
/// packet that decides it, and never after** (E″ of the census): AAC's at
/// an ADTS header of more than two bytes (`flvenc.c` 1491–1493;
/// `latmenc.c` 255–257); the Annex B conversions at a packet of five bytes
/// or more opening on no 4-byte start code, nor on a 3-byte one but where
/// MPEG-TS finds the configuration length-prefixed (`mpegtsenc.c`
/// 2326–2331). A packet that inserts none leaves none to insert.
///
/// PLANT: without `Step::inserted`, the write that inserts the filter
/// names none.
#[test]
fn a_first_packet_filter_is_named_at_the_packet_that_inserts_it() {
  use AutomaticFilter as A;
  let adts = adts(16, false, 3, 2, 0, 0x11);
  let raw = [0x21, 0x10, 0x05];
  let undecided = Filter::AdtsUndecided {
    configured: false,
    parses: false,
    whole: false,
  };
  let (after, step) = undecided
    .step(timed_at(0), &adts, 0, PACKET_BYTES_MAX)
    .expect("converted");
  assert_eq!(step.inserted, Some(A::AacAdtsToAsc));
  assert_eq!(after.named(), Some(A::AacAdtsToAsc));
  let (_, step) = after
    .step(timed_at(0), &adts, 0, PACKET_BYTES_MAX)
    .expect("converted");
  assert_eq!(step.inserted, None, "once");
  let (after, step) = undecided
    .step(timed_at(0), &raw, 0, PACKET_BYTES_MAX)
    .expect("passed");
  assert_eq!((after, step.inserted), (Filter::None, None));
  let annexb = |configured| Filter::AnnexBUndecided {
    filter: A::H264Mp4ToAnnexB,
    configured,
  };
  let length_prefixed = [0, 0, 0, 2, 0x65, 0x88];
  for (bytes, configured, inserted) in [
    (&length_prefixed[..], false, true),
    (&[0, 0, 0, 1, 0x65, 0x88][..], false, false),
    (&[0, 0, 1, 0x65, 0x88][..], false, false),
    (&[0, 0, 1, 0x65, 0x88][..], true, true),
    (&[0, 0, 0, 2][..], false, false),
  ] {
    let (after, step) = annexb(configured)
      .step(timed_at(0), bytes, 0, PACKET_BYTES_MAX)
      .expect("passed");
    assert_eq!(
      step.inserted,
      inserted.then_some(A::H264Mp4ToAnnexB),
      "{bytes:?}, configured {configured}"
    );
    assert_eq!(
      after,
      if inserted {
        Filter::Unmirrored(A::H264Mp4ToAnnexB)
      } else {
        Filter::None
      }
    );
    assert!(step.owns, "the filter holds nothing");
  }
  let (after, _) = annexb(false)
    .step(timed_at(0), &length_prefixed, 0, PACKET_BYTES_MAX)
    .expect("inserted");
  let (_, step) = after
    .step(timed_at(0), &length_prefixed, 0, PACKET_BYTES_MAX)
    .expect("passed");
  assert_eq!(step.inserted, None, "once");
}

/// **MP4 joins E-AC-3 frames of fewer than six blocks into the sample it
/// writes when they make six, and writes nothing before** (`handle_eac3`,
/// `movenc.c` 577–606; table C″ of the census): the sample takes its first
/// packet's decode time and skip samples, its packets' durations summed and
/// their bytes joined — within `av_grow_packet`'s bound, a byte past the
/// largest packet — and its last packet's own duration ends the track's
/// edit list where it is the last. A frame of six blocks is a sample of its
/// own.
#[test]
fn mp4_joins_e_ac3s_short_frames_into_the_sample_it_writes() {
  let one = frame(&eac3(0, 0), 768);
  let six = frame(&eac3(0, 3), 768);
  let mut state = take(Ac3State::default(), true, &six).expect("the first set");
  let (alone, step) = ac3_packet(state, true, ac3_at(&six, 10, 6), 1 << 20).expect("six");
  assert_eq!(step, Ac3Step::Alone);
  assert_eq!(
    alone.last,
    Some(Ac3Sample {
      duration: 6,
      closing: 6,
    })
  );
  state = alone;
  let mut skipped = ac3_at(&one, 100, 1);
  skipped.skip_end = Some(2000);
  let (opened, step) = ac3_packet(state, true, skipped, 1 << 20).expect("one block");
  assert_eq!(step, Ac3Step::Opens);
  assert_eq!(opened.last, alone.last, "nothing written");
  state = opened;
  for at in 101..105 {
    let (joined, step) = ac3_packet(state, true, ac3_at(&one, at, 2), 1 << 20).expect("one");
    assert_eq!(step, Ac3Step::Joins);
    assert_eq!(joined.last, alone.last, "nothing written");
    state = joined;
  }
  let (completed, step) = ac3_packet(state, true, ac3_at(&one, 105, 3), 1 << 20).expect("six");
  let run = Ac3Run {
    blocks: 6,
    packets: 6,
    dts: 100,
    duration: 1 + 4 * 2 + 3,
    offered: Some(12),
    bytes: 6 * 768,
    skip_end: Some(2000),
    cts: 0,
    discard: false,
  };
  assert_eq!(step, Ac3Step::Completes(run));
  assert_eq!(completed.run, None);
  assert_eq!(
    completed.last,
    Some(Ac3Sample {
      duration: 12,
      closing: 3,
    })
  );
  // A packet offering no duration leaves the sum's offer unknown.
  let (opened, _) = ac3_packet(completed, true, ac3_at(&one, 200, 0), 1 << 20).expect("one");
  assert_eq!(opened.run.and_then(|run| run.offered), None);
  // The bytes: five frames of 768 joined, a sixth taking them to the bound
  // and a byte past it, then a byte more.
  let mut state = completed;
  for at in 300..305 {
    state = ac3_packet(state, true, ac3_at(&one, at, 1), 6 * 768 - 1)
      .expect("within the bound")
      .0;
  }
  assert!(ac3_packet(state, true, ac3_at(&one, 305, 1), 6 * 768 - 1).is_ok());
  assert_eq!(
    ac3_packet(state, true, ac3_at(&one, 305, 1), 6 * 768 - 2).map(|(_, step)| step),
    Err(PayloadRule::Ac3SampleSize)
  );
}

/// An MP4 E-AC-3 track at 48 kHz, counted in its samples, with a frame of
/// `frame_size` samples stated — which MP4 reads skip samples by (`movenc.c`
/// 7311–7312), and which no demuxer's ticket of AC-3 or E-AC-3 states:
/// libavcodec's parser and decoder set none, and `avformat_find_stream_info`
/// asks it of MPEG audio and Codec 2 alone (`demux.c` 2076–2087).
fn eac3_track(frame_size: i32) -> TrackState {
  let time_base = Timebase::new(1, NonZeroI32::new(48_000).expect("non-zero"));
  TrackState {
    kind: TrackKind::Audio,
    stream: Some((0, time_base)),
    strict: true,
    last: None,
    last_ticks: None,
    handed: None,
    pending: Vec::new(),
    keyed: false,
    sample: None,
    rules: PacketRules {
      mp4: true,
      no_empty: true,
      skip_samples: (frame_size != 0).then_some((frame_size, 48_000)),
      ac3: Some(Ac3Rules {
        eac3: true,
        guessed: if frame_size > 1 {
          i64::from(frame_size)
        } else {
          0
        },
        durations_read: frame_size != 1,
      }),
      ..PacketRules::default()
    },
    filter: Filter::None,
    sides: SideRules {
      family: Family::Mp4,
      audited: Some(Audited::Mov(MovMode::Mp4)),
      kind: TrackKind::Audio,
      codec: CodecId::EAC3,
      sample_rate: 48_000,
      frame_size,
      initial_padding: 0,
      extradata: Vec::new(),
    },
    written: false,
    in_band: Vec::new(),
    changed: None,
    aps_replaced: 0,
    cues: Cues::default(),
    ac3: Ac3State::default(),
    remainder: 0,
    adts: None,
    bytes: 0,
    ts_held: 0,
    ts_trim: 0,
    ts_pce: Vec::new(),
    ts_pce_pending: false,
    mp4_place: None,
    mp4_samples: 0,
    mp4_entries: 0,
    descriptions: Descriptions::default(),
    first_held: Vec::new(),
    moov: None,
    stsd: 0,
    apv: Vec::new(),
    buffered: 0,
    flv_rewrites: false,
    unconverted: false,
    presented: None,
    wav_last: None,
    configured: false,
    ivf_frames: 0,
    mp4_counts: Mp4Counts::default(),
    ttml: None,
    rates: None,
    edit: EditSpan::default(),
    samples: SampleMirror::default(),
    carried: Carried::default(),
    roll: OpusRoll::default(),
    user_data: 0,
    flags: FlagsMirror::default(),
    flv: FlvMirror::default(),
    mkv: MkvPrivate::Unjudged,
    flac_mask: (0, CONFIG_SEED),
  }
}

/// Skip samples dropping `end` samples from a packet's end.
fn skipping(end: u32) -> Vec<SideDataEntry> {
  let mut bytes = [0u8; 10];
  bytes[4..8].copy_from_slice(&end.to_le_bytes());
  vec![SideDataEntry::new(
    AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32,
    FfmpegBytes::try_copy_from_slice(&bytes).expect("a copy"),
  )]
}

/// Holds an E-AC-3 packet of `bytes` and `side`, at `dts` of `duration`
/// ticks, to `state`'s rules, and settles what MP4 learns from it as the
/// muxer does: the rules' answer, and the report's lines.
fn admit_eac3(
  state: &mut TrackState,
  bytes: &[u8],
  side: &[SideDataEntry],
  (dts, duration): (i64, i64),
) -> Result<Vec<Uncarried>, FfmpegMuxRefusal> {
  let (_, time_base) = state.stream.expect("a stream");
  let track = TrackIndex::new(0);
  let at = |ticks: i64| Timestamp::new(ticks, time_base);
  let payload = Payload {
    bytes,
    key: true,
    flags: PacketFlags::KEY,
    side_data: side,
  };
  let timed = Timed {
    track,
    pts: Some(at(dts)),
    dts: at(dts),
    duration: Some(at(duration)),
    pts_ticks: Some(dts),
    dts_ticks: dts,
    duration_ticks: duration,
  };
  let step = Step {
    owns: true,
    emits: Emits::OWN,
    largest: Some(bytes.len() as u64),
    out: Some(bytes.len() as u64),
    held: None,
    inserted: None,
  };
  let (learned, _) = check_packet_rules(
    state,
    time_base,
    Neighbours::default(),
    (
      timed,
      Outputs {
        held: &[],
        emits: Emits::OWN,
        own: timed,
      },
      (0, None),
    ),
    (payload, 0),
    step,
    Bounds::REAL,
  )?;
  let mut lines = Vec::new();
  learned_losses(state, track, &[], payload, &learned, true, &mut lines).expect("room");
  if let Some(sample) = learned.sample {
    state.sample = Some(sample);
  }
  if let Some(ac3) = learned.ac3 {
    state.ac3 = ac3;
  }
  state.written = true;
  Ok(lines)
}

/// **MP4 judges a joined E-AC-3 sample's skip samples at the packet that
/// completes it, against that packet's own duration, and drops a joined
/// packet's own** (table C″ of the census): the sample takes its first
/// packet's side data (`handle_eac3`, `movenc.c` 586–603), and MP4 reads
/// its skip samples once it writes it, its end counted with the duration of
/// the packet it was handed last (6940, 7311–7320). With a frame of 1536
/// samples stated, a first packet dropping 2000 — past its duration and
/// its frame — is taken, its skip samples reported as possibly dropped, as
/// on any sample; a joined packet's skip samples are reported dropped; a
/// completing packet of one tick is refused, one of 2000 taken.
///
/// PLANT: the skip samples judged at every packet with its own, as before:
/// the first packet is refused.
#[test]
fn a_joined_samples_skip_samples_are_judged_at_its_last_packet() {
  use SideDataFate::{Dropped, PossiblyDropped};
  let one = frame(&eac3(0, 0), 768);
  let mut state = eac3_track(1536);
  let line = |fate| Uncarried::SideData {
    track: TrackIndex::new(0),
    kind: AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32,
    name: packet_side_data_name(AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES as i32),
    fate,
  };
  assert_eq!(
    admit_eac3(&mut state, &one, &skipping(2000), (0, 1)),
    Ok(vec![line(PossiblyDropped)]),
    "held: its skip samples ride on the sample"
  );
  assert_eq!(
    admit_eac3(&mut state, &one, &skipping(10), (1, 1)),
    Ok(vec![line(Dropped)]),
    "joined: never read"
  );
  for dts in 2..5 {
    assert_eq!(admit_eac3(&mut state, &one, &[], (dts, 1)), Ok(vec![]));
  }
  let before = state.clone();
  assert_eq!(
    admit_eac3(&mut state, &one, &[], (5, 1)),
    Err(FfmpegMuxRefusal::Payload {
      track: TrackIndex::new(0),
      rule: PayloadRule::SkipSamples
    })
  );
  assert_eq!(state.ac3, before.ac3, "nothing learned of a refused packet");
  assert_eq!(admit_eac3(&mut state, &one, &[], (5, 2000)), Ok(vec![]));
  assert_eq!(
    state.sample,
    Some(Sample {
      dts: 0,
      offered: Some(1 + 4 + 2000),
    }),
    "the sample, at its first packet's decode time"
  );
  // Without a frame size, as every demuxer's ticket has it, MP4 reads no
  // skip samples, and drops them.
  let mut state = eac3_track(0);
  assert_eq!(
    admit_eac3(&mut state, &one, &skipping(2000), (0, 1)),
    Ok(vec![line(Dropped)])
  );
}

/// **MP4 marks a `mov_text` cue's end with an empty sample only where the
/// next cue starts past it** (`movenc.c` 7646–7653; table C″ of the
/// census): at zero before a first cue past zero; at the last cue's end,
/// counted from the track's first sample, before a cue past it; none before
/// a cue at or before it, whose gap `check_pkt` counts from the last cue. A
/// first cue before zero starts the track, and every end after it is
/// counted from there.
#[test]
fn mp4_marks_a_cues_end_only_where_the_next_starts_past_it() {
  let start = Cues::default();
  let first = start.take(50, 100);
  assert_eq!(first.reference, Some(0), "the empty sample at zero first");
  assert!(!first.early);
  assert_eq!(
    first.next,
    Cues {
      start: Some(0),
      end: 150,
      last: Some(50),
      ended: false,
      cue: Some((50, 100)),
    }
  );
  let past = first.next.take(200, 10);
  assert_eq!(
    past.reference,
    Some(150),
    "the empty sample at the end first"
  );
  assert!(!past.early);
  let at = first.next.take(150, 10);
  assert_eq!(
    at.reference,
    Some(50),
    "no empty sample: the gap from the cue"
  );
  assert!(!at.early);
  let before = first.next.take(100, 10);
  assert_eq!(before.reference, Some(50));
  assert!(before.early, "before the end MP4 marks");
  assert_eq!(before.next.end, 110);
  let zero = start.take(0, 10);
  assert_eq!(zero.reference, None, "the track's first sample");
  assert!(!zero.early);
  let negative = start.take(-30, 10);
  assert_eq!(negative.reference, None);
  assert!(negative.early, "before zero");
  assert_eq!(
    negative.next,
    Cues {
      start: Some(-30),
      end: 10,
      last: Some(-30),
      ended: false,
      cue: Some((-30, 10)),
    }
  );
  // The end is counted from the track's first sample, and read as a
  // decode time: the empty sample at 10, not at the cue's end, -20.
  let after = negative.next.take(20, 5);
  assert_eq!(after.reference, Some(10));
  assert_eq!(after.next.end, 20 + 30 + 5);
}

/// An ADTS frame `len` bytes long: its header — a CRC after it where `crc`,
/// MPEG-4 AAC LC at the sample rate index `rate`, the channel configuration
/// `channels`, `blocks` raw data blocks less one — then `payload` to the
/// frame's end.
fn adts(len: usize, crc: bool, rate: u8, channels: u8, blocks: u8, payload: u8) -> Vec<u8> {
  let fields: [(u64, u32); 15] = [
    (0xFFF, 12),
    (0, 1),
    (0, 2),
    (u64::from(!crc), 1),
    (1, 2),
    (u64::from(rate), 4),
    (0, 1),
    (u64::from(channels), 3),
    (0, 1),
    (0, 1),
    (0, 1),
    (0, 1),
    (len as u64, 13),
    (0x7FF, 11),
    (u64::from(blocks), 2),
  ];
  let header = fields
    .iter()
    .fold(0u64, |bits, &(value, width)| (bits << width) | value);
  let mut frame = header.to_be_bytes()[1..].to_vec();
  frame.resize(len, payload);
  frame
}

/// **An ADTS frame is one the automatic filter converts whole**: its sync
/// word, a sample rate the table names, a frame length of the packet's
/// own, no CRC over several raw data blocks, bytes after the header and
/// its CRC, and on the track's first frame a channel configuration or a
/// program config element opening the payload.
#[test]
fn an_adts_frame_is_one_the_automatic_filter_converts_whole() {
  let frame = adts(20, false, 3, 2, 0, 0x21);
  assert!(adts_frame(&frame, true));
  assert!(adts_frame(&frame, false));
  assert!(!adts_frame(&frame[..6], false), "shorter than its header");
  let mut sync = frame.clone();
  sync[0] = 0x7F;
  assert!(!adts_frame(&sync, false), "no sync word");
  assert!(
    !adts_frame(&adts(20, false, 13, 2, 0, 0x21), false),
    "a sample rate the table does not name"
  );
  assert!(
    !adts_frame(&adts(21, false, 3, 2, 0, 0x21)[..20], false),
    "a frame longer than its packet"
  );
  let mut two = frame.clone();
  two.extend(adts(20, false, 3, 2, 0, 0x21));
  assert!(
    !adts_frame(&two, false),
    "two frames: the filter strips the first header alone"
  );
  assert!(
    !adts_frame(&adts(20, true, 3, 2, 1, 0x21), false),
    "a CRC over two raw data blocks"
  );
  assert!(
    adts_frame(&adts(20, true, 3, 2, 0, 0x21), false),
    "a CRC over one"
  );
  assert!(
    !adts_frame(&adts(9, true, 3, 2, 0, 0x21), false),
    "nothing after the header and its CRC"
  );
  assert!(
    !adts_frame(&adts(7, false, 3, 2, 0, 0x21), false),
    "nothing after the header"
  );
  // A first frame whose channels are its program config element's opens
  // its payload with one, element id 5, whole and with bytes after it; a
  // later frame is not asked.
  let with = |payload: &[u8]| {
    let mut frame = adts(7 + payload.len(), false, 3, 0, 0, 0);
    frame[7..].copy_from_slice(payload);
    frame
  };
  let element = pce(&[], b"");
  assert_eq!(pce_span(&element), Some(element.len()));
  assert!(adts_frame(
    &with(&[element.as_slice(), &[0x21; 6]].concat()),
    true
  ));
  assert!(
    !adts_frame(&with(&element), true),
    "a program config element that ends the payload leaves it empty"
  );
  assert!(
    !adts_frame(&with(&element[..element.len() - 1]), true),
    "one that runs past it"
  );
  let commented = pce(&[], b"a comment of 22 bytes.");
  assert!(
    !adts_frame(
      &with(&[&commented[..commented.len() - 4], &[0x21; 3]].concat()),
      true
    ),
    "a comment longer than what is left"
  );
  assert!(adts_frame(
    &with(&[commented.as_slice(), &[0x21]].concat()),
    true
  ));
  assert!(
    !adts_frame(&adts(20, false, 3, 0, 0, 0x21), true),
    "no element id 5"
  );
  assert!(adts_frame(&adts(20, false, 3, 0, 0, 0x21), false));
}

/// A program config element, as AAC writes one into a raw data block: its
/// element id, tag 0, AAC LC at sample rate index 3, the front, side,
/// back, LFE, data and coupling elements `counts` names — each written as
/// zeros — no mixdown, the byte alignment, then `comment`.
fn pce(counts: &[u32], comment: &[u8]) -> Vec<u8> {
  fn put(bits: &mut Vec<bool>, value: u64, width: u32) {
    for bit in (0..width).rev() {
      bits.push(value >> bit & 1 == 1);
    }
  }
  let mut bits: Vec<bool> = Vec::new();
  put(&mut bits, 5, 3);
  put(&mut bits, 0, 4);
  put(&mut bits, 1, 2);
  put(&mut bits, 3, 4);
  // Front, side, back (4 bits), LFE (2), data (3), coupling (4).
  let widths = [4, 4, 4, 2, 3, 4];
  let mut elements = 0;
  for (index, width) in widths.into_iter().enumerate() {
    let count = counts.get(index).copied().unwrap_or(0);
    put(&mut bits, u64::from(count), width);
    elements += count * if index == 3 || index == 4 { 4 } else { 5 };
  }
  put(&mut bits, 0, 3);
  for _ in 0..elements {
    bits.push(false);
  }
  while bits.len() % 8 != 0 {
    bits.push(false);
  }
  put(&mut bits, comment.len() as u64, 8);
  for &byte in comment {
    put(&mut bits, u64::from(byte), 8);
  }
  bits
    .chunks(8)
    .map(|byte| byte.iter().fold(0u8, |acc, &bit| acc << 1 | u8::from(bit)))
    .collect()
}

/// **A program config element's span is read as the filter reads it**:
/// through every element its counts name, the byte alignment and its
/// comment.
#[test]
fn a_program_config_elements_span_is_read_as_the_filter_reads_it() {
  // 37 bits before the elements, then 5 front elements of 5 bits and 2
  // LFE ones of 4: 70 bits, aligned to 72; then the comment's size, and
  // its 3 bytes.
  let element = pce(&[5, 0, 0, 2], b"abc");
  assert_eq!(element.len(), 9 + 1 + 3);
  assert_eq!(pce_span(&element), Some(13));
  assert_eq!(pce_span(&[0x21, 0, 0]), None, "element id 1");
}

/// **VP9's hidden frames are held and joined as the superframe filter holds
/// and joins them**: a frame shown passes, or joins those held; a hidden
/// one is held, its times dropped; a superframe or an empty packet passes
/// where none is held and is refused where some are; a seventh hidden frame
/// in a row is refused.
#[test]
fn vp9_hidden_frames_are_held_and_joined_as_the_filter_holds_them() {
  // The frame marker, profile 0, then show-existing, frame type and show
  // bits: `0x82` is shown, `0x80` hidden, `0x88` shows an existing frame.
  let (shown, hidden, existing) = ([0x82, 1], [0x80, 1], [0x88, 1]);
  // Profile 3 reads a reserved bit before the rest.
  let (hidden_3, shown_3) = ([0xB0, 1], [0xB1, 1]);
  // Two frames of two bytes, then the index: its marker, two sizes of one
  // byte, its marker again.
  let superframe = [0x80, 1, 0x82, 2, 0xC1, 2, 2, 0xC1];
  assert_eq!(vp9_superframe(0, &shown), Ok((0, true)));
  assert_eq!(vp9_superframe(0, &existing), Ok((0, true)));
  assert_eq!(vp9_superframe(0, &hidden), Ok((1, false)));
  assert_eq!(vp9_superframe(0, &hidden_3), Ok((1, false)));
  assert_eq!(vp9_superframe(1, &shown_3), Ok((0, true)), "joined");
  assert_eq!(vp9_superframe(0, &superframe), Ok((0, true)));
  assert_eq!(vp9_superframe(1, &superframe), Err(PayloadRule::Superframe));
  assert_eq!(vp9_superframe(0, &[]), Ok((0, true)));
  assert_eq!(vp9_superframe(2, &[]), Err(PayloadRule::Superframe));
  assert_eq!(vp9_superframe(5, &hidden), Ok((6, false)));
  assert_eq!(
    vp9_superframe(6, &hidden),
    Err(PayloadRule::Superframe),
    "a seventh in a row"
  );
  assert_eq!(vp9_superframe(6, &shown), Ok((0, true)), "seven joined");
  // An index whose first marker does not match is no superframe: a frame
  // shown, of any bytes.
  assert_eq!(vp9_superframe(1, &[0x82, 1, 2, 0xC1]), Ok((0, true)));
}

/// One PGS segment of `kind` with `payload` bytes after its header.
fn segment(kind: u8, payload: usize) -> Vec<u8> {
  let mut bytes = vec![kind];
  bytes.extend(u16::try_from(payload).expect("small").to_be_bytes());
  bytes.extend(vec![0x40; payload]);
  bytes
}

/// **PGS segments are joined into display sets as the filter joins them**:
/// a whole set passes as it is; a set across packets is held to its end,
/// timed by its presentation segment's packet and put out with that
/// packet's side data; a set completed with no presentation segment,
/// segments that do not parse, and an empty packet are refused.
#[test]
fn pgs_segments_are_joined_into_display_sets_as_the_filter_joins_them() {
  let start = PgsState::default();
  let (pcs, end, ods) = (segment(0x16, 8), segment(0x80, 0), segment(0x15, 4));
  let whole = [pcs.clone(), ods.clone(), end.clone()].concat();
  let out = |owns, emits, largest: Option<usize>, held: Option<usize>| Step {
    owns,
    emits,
    largest: largest.map(|bytes| bytes as u64),
    out: None,
    held: held.map(|bytes| bytes as u64),
    inserted: None,
  };
  assert_eq!(
    merge(start, &whole, 0, PACKET_BYTES_MAX),
    Ok((start, out(true, Emits::OWN, Some(whole.len()), None)))
  );
  // The presentation segment's packet, at 100, carries 100 bytes of side
  // data: the set is put out at its end segment's packet, at 200, timed at
  // 100 and with that side data.
  let held = PgsState {
    holding: true,
    presentation: true,
    bytes: pcs.len() as u64,
    side: 100,
    times: Some(timed_at(100)),
    packets: 1,
  };
  assert_eq!(
    pgs_frame_merge(start, timed_at(100), &pcs, 100, PACKET_BYTES_MAX),
    Ok((
      held,
      out(true, Emits::NONE, None, Some(pcs.len() + 3 + 100))
    )),
    "held: nothing put out"
  );
  assert_eq!(
    pgs_frame_merge(
      held,
      timed_at(200),
      &[ods.clone(), end.clone()].concat(),
      7,
      PACKET_BYTES_MAX
    ),
    Ok((
      start,
      out(
        false,
        Emits {
          held: Some(timed_at(100)),
          own: false
        },
        Some(whole.len() + 100),
        None
      )
    )),
    "the set is put out now, timed by its presentation segment's packet"
  );
  assert_eq!(
    pgs_frame_merge(
      held,
      timed_at(200),
      &[ods.clone(), end.clone(), whole.clone()].concat(),
      7,
      PACKET_BYTES_MAX
    )
    .map(|(_, step)| step.emits),
    Ok(Emits {
      held: Some(timed_at(100)),
      own: true
    }),
    "the held set first, then a whole one at the packet's own times"
  );
  let unpresented = PgsState {
    holding: true,
    presentation: false,
    bytes: ods.len() as u64,
    side: 0,
    times: None,
    packets: 1,
  };
  assert_eq!(
    merge(start, &ods, 9, PACKET_BYTES_MAX),
    Ok((
      unpresented,
      out(false, Emits::NONE, None, Some(ods.len() + 3))
    ))
  );
  assert_eq!(
    merge(
      PgsState {
        packets: 2,
        bytes: 2 * ods.len() as u64,
        ..unpresented
      },
      &pcs,
      5,
      PACKET_BYTES_MAX
    ),
    Ok((
      PgsState {
        holding: true,
        presentation: true,
        bytes: (2 * ods.len() + pcs.len()) as u64,
        side: 5,
        times: Some(timed_at(0)),
        packets: 3,
      },
      out(
        true,
        Emits::NONE,
        None,
        Some(2 * ods.len() + pcs.len() + 3 + 5)
      )
    )),
    "a third packet joins the set, its presentation segment with it"
  );
  assert_eq!(
    merge(unpresented, &end, 0, PACKET_BYTES_MAX),
    Err(PayloadRule::PgsSegments)
  );
  assert_eq!(
    merge(
      start,
      &[ods.clone(), end.clone()].concat(),
      0,
      PACKET_BYTES_MAX
    ),
    Err(PayloadRule::PgsSegments),
    "a whole set with no presentation segment"
  );
  assert_eq!(
    merge(start, &pcs[..6], 0, PACKET_BYTES_MAX),
    Err(PayloadRule::PgsSegments),
    "a segment past the packet"
  );
  assert_eq!(
    merge(
      start,
      &[pcs.clone(), pcs.clone(), end.clone()].concat(),
      0,
      PACKET_BYTES_MAX
    ),
    Err(PayloadRule::PgsSegments),
    "two presentation segments in a set"
  );
  assert_eq!(
    merge(
      start,
      &[segment(0x16, 2), end.clone()].concat(),
      0,
      PACKET_BYTES_MAX
    ),
    Err(PayloadRule::PgsSegments),
    "a presentation segment shorter than 11 bytes"
  );
  assert_eq!(
    merge(
      start,
      &[whole.clone(), whole.clone()].concat(),
      4,
      PACKET_BYTES_MAX
    ),
    Ok((start, out(true, Emits::OWN, Some(whole.len() + 4), None))),
    "two sets in one packet, each put out with its side data"
  );
  // A set completed, and the start of the next held, from one packet.
  assert_eq!(
    merge(
      held,
      &[ods.clone(), end.clone(), pcs.clone()].concat(),
      2,
      PACKET_BYTES_MAX
    ),
    Ok((
      PgsState {
        side: 2,
        times: Some(timed_at(0)),
        ..held
      },
      out(
        true,
        Emits {
          held: Some(timed_at(100)),
          own: false
        },
        Some(whole.len() + 100),
        Some(pcs.len() + 3 + 2)
      )
    )),
    "the held set put out at its presentation's times; the next opened at this packet's"
  );
  assert_eq!(
    merge(start, &[], 0, PACKET_BYTES_MAX),
    Err(PayloadRule::Empty)
  );
}

/// **MP4's PCM takes the channel layouts its `chnl` box writes**: every
/// channel one ISO/IEC 23001-8 gives a position; an unspecified layout
/// names none, and a downmix's or an ambisonic layout's channels have none.
/// One channel writes no `chnl`, and another codec none either.
#[test]
fn mp4_pcm_takes_the_layouts_its_chnl_box_writes() {
  use AVChannelOrder as Order;
  let native = |mask: u64, channels: i32| LayoutView {
    order: Order::AV_CHANNEL_ORDER_NATIVE as i32,
    channels,
    mask,
    map: &[],
  };
  let unspecified = LayoutView {
    order: Order::AV_CHANNEL_ORDER_UNSPEC as i32,
    channels: 2,
    mask: 0,
    map: &[],
  };
  assert!(mp4_pcm_layout_written(CodecId::PCM_S16LE, native(0b11, 2)));
  // 5.1 (side): FL FR FC LFE SL SR.
  assert!(mp4_pcm_layout_written(CodecId::PCM_S24LE, native(0x60F, 6)));
  assert!(!mp4_pcm_layout_written(CodecId::PCM_S16LE, unspecified));
  assert!(mp4_pcm_layout_written(
    CodecId::PCM_S16LE,
    LayoutView {
      channels: 1,
      ..unspecified
    }
  ));
  // The stereo downmix's two channels.
  assert!(!mp4_pcm_layout_written(
    CodecId::PCM_F32LE,
    native((1 << 29) | (1 << 30), 2)
  ));
  let custom = |channels: &[AVChannel]| {
    channels
      .iter()
      .map(|&channel| CustomChannel::new(channel as i32, [0; 16]))
      .collect::<Vec<_>>()
  };
  let front = custom(&[
    AVChannel::AV_CHAN_FRONT_LEFT,
    AVChannel::AV_CHAN_FRONT_RIGHT,
  ]);
  let unknown = custom(&[AVChannel::AV_CHAN_UNKNOWN, AVChannel::AV_CHAN_FRONT_RIGHT]);
  let of = |map| LayoutView {
    order: Order::AV_CHANNEL_ORDER_CUSTOM as i32,
    channels: 2,
    mask: 0,
    map,
  };
  assert!(mp4_pcm_layout_written(CodecId::PCM_S32LE, of(&front)));
  assert!(!mp4_pcm_layout_written(CodecId::PCM_S32LE, of(&unknown)));
  let ambisonic = LayoutView {
    order: Order::AV_CHANNEL_ORDER_AMBISONIC as i32,
    channels: 6,
    mask: 0b11,
    map: &[],
  };
  assert!(!mp4_pcm_layout_written(CodecId::PCM_S16LE, ambisonic));
  assert!(mp4_pcm_layout_written(CodecId::AAC, unspecified));
  // As `av_channel_layout_channel_from_index` names each channel.
  assert_eq!(native(0b1010, 2).channel_at(1), Some(3));
  assert_eq!(native(0b1010, 2).channel_at(2), None);
  assert_eq!(unspecified.channel_at(0), None);
  assert_eq!(
    ambisonic.channel_at(3),
    Some(AVChannel::AV_CHAN_AMBISONIC_BASE as i32 + 3)
  );
  assert_eq!(ambisonic.channel_at(4), Some(0));
  assert_eq!(ambisonic.channel_at(5), Some(1));
}

/// **Each container keeps the packet side data it has a place for**, by
/// the side-data table: MP4 its new extradata — but where the codec's
/// sample entry reads none of it, AC-3's, E-AC-3's, APV's, PCM's and
/// TTML's (grep G19) — and its skip samples possibly; Matroska and WebM an audio block's end skip and its first
/// start skip, a WebVTT cue's lines, a block addition of id 1, a video
/// block's T.35 additions; neither anything else; another container
/// nothing claimed.
#[test]
fn each_container_keeps_the_side_data_it_has_a_place_for() {
  use AVPacketSideDataType as T;
  use SideDataFate::{Dropped, PossiblyDropped};
  let entry = |kind: T, data: &[u8]| {
    SideDataEntry::new(
      kind as i32,
      FfmpegBytes::try_copy_from_slice(data).expect("a copy"),
    )
  };
  let rules = |family, kind, codec| SideRules {
    family,
    audited: Some(audited_for(family)),
    kind,
    codec,
    sample_rate: 48_000,
    frame_size: 1024,
    initial_padding: 1024,
    extradata: vec![0x11, 0x90],
  };
  let skip = |start: u32, end: u32| {
    let mut bytes = start.to_le_bytes().to_vec();
    bytes.extend(end.to_le_bytes());
    bytes.extend([0, 0]);
    bytes
  };
  let mp4 = rules(Family::Mp4, TrackKind::Audio, CodecId::AAC);
  let skipping = entry(T::AV_PKT_DATA_SKIP_SAMPLES, &skip(0, 100));
  assert_eq!(
    mp4.fate(&entry(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x12, 0x10]), false),
    None
  );
  for (kind, codec) in [
    (TrackKind::Video, CodecId::H264),
    (TrackKind::Audio, CodecId::OPUS),
    (TrackKind::Subtitle, CodecId::MOV_TEXT),
  ] {
    assert_eq!(
      rules(Family::Mp4, kind, codec).fate(&entry(T::AV_PKT_DATA_NEW_EXTRADATA, &[1, 2]), false),
      None,
      "{codec:?}: its sample entry is written from it"
    );
  }
  for (kind, codec) in [
    (TrackKind::Audio, CodecId::AC3),
    (TrackKind::Audio, CodecId::EAC3),
    (TrackKind::Audio, CodecId::PCM_S16LE),
    (TrackKind::Audio, CodecId::PCM_F64BE),
    (TrackKind::Video, CodecId::APV),
    (TrackKind::Subtitle, CodecId::TTML),
  ] {
    let parsed = rules(Family::Mp4, kind, codec);
    assert_eq!(
      parsed.fate(&entry(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x12, 0x10]), false),
      Some(Dropped),
      "{codec:?}: its sample entry reads none of it"
    );
    assert_eq!(
      parsed.fate(&entry(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x11, 0x90]), false),
      None,
      "{codec:?}: the track's own says nothing new"
    );
  }
  assert_eq!(mp4.fate(&skipping, false), Some(PossiblyDropped));
  assert_eq!(
    mp4.fate(&entry(T::AV_PKT_DATA_SKIP_SAMPLES, &skip(0, 0)), false),
    None,
    "it says nothing"
  );
  let unframed = SideRules {
    frame_size: 0,
    ..mp4.clone()
  };
  assert_eq!(unframed.fate(&skipping, false), Some(Dropped));
  assert_eq!(
    mp4.fate(&entry(T::AV_PKT_DATA_PRFT, &[1; 24]), false),
    Some(Dropped)
  );
  assert_eq!(
    mp4.fate(&entry(T::AV_PKT_DATA_A53_CC, &[1]), false),
    Some(Dropped)
  );

  let mkv = rules(Family::Matroska, TrackKind::Audio, CodecId::AAC);
  let start = entry(T::AV_PKT_DATA_SKIP_SAMPLES, &skip(1024, 0));
  assert_eq!(mkv.fate(&skipping, false), None, "as discard padding");
  assert_eq!(mkv.fate(&start, true), None, "as the codec delay");
  assert_eq!(mkv.fate(&start, false), Some(Dropped), "after the first");
  assert_eq!(
    mkv.fate(&entry(T::AV_PKT_DATA_SKIP_SAMPLES, &skip(100, 0)), true),
    Some(Dropped),
    "another than the stream's padding"
  );
  let mut reasons = skip(0, 100);
  reasons[8] = 1;
  assert_eq!(
    mkv.fate(&entry(T::AV_PKT_DATA_SKIP_SAMPLES, &reasons), false),
    Some(Dropped)
  );
  assert_eq!(
    mkv.fate(&entry(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x12, 0x10]), false),
    Some(PossiblyDropped)
  );
  assert_eq!(
    mkv.fate(&entry(T::AV_PKT_DATA_NEW_EXTRADATA, &[0x11, 0x90]), false),
    None,
    "the track's own"
  );

  let video = rules(Family::WebM, TrackKind::Video, CodecId::VP9);
  assert_eq!(
    video.fate(&entry(T::AV_PKT_DATA_NEW_EXTRADATA, &[1, 2]), false),
    Some(Dropped)
  );
  for kind in [
    T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS,
    T::AV_PKT_DATA_DYNAMIC_HDR_SMPTE_2094_APP5,
    T::AV_PKT_DATA_LCEVC,
  ] {
    assert_eq!(video.fate(&entry(kind, &[1]), false), None, "{kind:?}");
    assert_eq!(
      mkv.fate(&entry(kind, &[1]), false),
      Some(Dropped),
      "{kind:?} on an audio track"
    );
  }
  let addition = |id: u64| {
    let mut bytes = id.to_be_bytes().to_vec();
    bytes.push(7);
    entry(T::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL, &bytes)
  };
  assert_eq!(video.fate(&addition(1), false), None);
  assert_eq!(video.fate(&addition(2), false), Some(Dropped));
  let webvtt = rules(Family::Matroska, TrackKind::Subtitle, CodecId::WEBVTT);
  let identifier = entry(T::AV_PKT_DATA_WEBVTT_IDENTIFIER, b"id");
  assert_eq!(webvtt.fate(&identifier, false), None);
  assert_eq!(mkv.fate(&identifier, false), Some(Dropped));
  assert_eq!(mp4.fate(&identifier, false), Some(Dropped));
  assert_eq!(
    SideRules::unclaimed().fate(&entry(T::AV_PKT_DATA_A53_CC, &[1]), false),
    None,
    "nothing is claimed of another container"
  );
}

/// **The filters are those each muxer inserts, by grep 1 and 2 of the
/// census** (table B): IVF's VP9 at its start, the filters on or off;
/// Matroska's, WebM's and the MOV family's at the first packet, with them
/// on; AVIF's none; AAC's in the MOV family and Matroska for a track with
/// no configuration, and in FLV and LATM undecided until the first packet;
/// PGS's in Matroska's video muxer, and neither AAC's nor PGS's in its
/// audio one.
#[test]
fn the_filters_are_those_each_muxer_inserts() {
  use AutomaticFilter as A;
  let settle = |muxer: &str, mime: Option<&str>, codec, extradata: &[u8], on| {
    Filter::settle(
      Sites::of(muxer, mime),
      Family::of(muxer),
      codec,
      extradata,
      on,
    )
  };
  let vp9 = Filter::Vp9 {
    held: 0,
    bytes: 0,
    largest: 0,
  };
  for on in [true, false] {
    assert_eq!(
      settle("ivf", None, CodecId::VP9, &[], on),
      vp9,
      "IVF, on {on}"
    );
  }
  for muxer in ["matroska", "webm", "mov", "mp4", "ipod"] {
    assert_eq!(settle(muxer, None, CodecId::VP9, &[], true), vp9, "{muxer}");
    assert_eq!(
      settle(muxer, None, CodecId::VP9, &[], false),
      Filter::None,
      "{muxer}"
    );
  }
  for muxer in ["avif", "mpegts", "flv"] {
    assert_eq!(
      settle(muxer, None, CodecId::VP9, &[], true),
      Filter::None,
      "{muxer}"
    );
  }
  for muxer in ["mp4", "matroska", "mov", "ipod"] {
    // A track of no configuration's first packet decides too: an ADTS one
    // inserts the filter, a configuration's packet none (R9: ruling 4a).
    assert_eq!(
      settle(muxer, None, CodecId::AAC, &[], true),
      Filter::AdtsUndecided {
        configured: false,
        parses: false,
        whole: true,
      },
      "{muxer}: no configuration, the first packet decides"
    );
    assert_eq!(
      settle(muxer, None, CodecId::AAC, &[0x11, 0x90], true),
      Filter::AdtsUndecided {
        configured: true,
        parses: true,
        whole: true,
      },
      "{muxer}: a configured track's first packet decides"
    );
    assert_eq!(
      settle(muxer, None, CodecId::AAC, &[0x11, 0x90], false),
      Filter::None,
      "{muxer}: no filter with them off"
    );
  }
  for muxer in ["flv", "latm"] {
    assert_eq!(
      settle(muxer, None, CodecId::AAC, &[0x11, 0x90], true),
      Filter::AdtsUndecided {
        configured: true,
        parses: true,
        whole: false,
      },
      "{muxer}"
    );
    assert_eq!(
      settle(muxer, None, CodecId::AAC, &[], true).named(),
      None,
      "{muxer}: undecided at open"
    );
  }
  assert_eq!(
    settle(
      "matroska",
      Some("audio/x-matroska"),
      CodecId::AAC,
      &[],
      true
    ),
    Filter::None,
    "Matroska's audio muxer, reached only without the video one"
  );
  assert_eq!(
    settle(
      "matroska",
      Some("video/x-matroska"),
      CodecId::HDMV_PGS_SUBTITLE,
      &[],
      true
    )
    .named(),
    Some(A::PgsFrameMerge)
  );
  assert_eq!(
    settle(
      "matroska",
      Some("audio/x-matroska"),
      CodecId::HDMV_PGS_SUBTITLE,
      &[],
      true
    ),
    Filter::None
  );
  assert_eq!(
    settle("mp4", None, CodecId::HDMV_PGS_SUBTITLE, &[], true),
    Filter::None
  );
  assert_eq!(A::AacAdtsToAsc.name(), "aac_adtstoasc");
  assert_eq!(A::Vp9Superframe.to_string(), "vp9_superframe");
  assert_eq!(A::PgsFrameMerge.name(), "pgs_frame_merge");
  // The headers that refuse what the query admits.
  assert!(header_refuses(Family::Mp4, CodecId::TRUEHD));
  assert!(!header_refuses(Family::Matroska, CodecId::TRUEHD));
  for codec in [CodecId::COOK, CodecId::RV10, CodecId::RV30, CodecId::ATRAC3] {
    assert!(header_refuses(Family::Matroska, codec), "{codec:?}");
    assert!(header_refuses(Family::WebM, codec), "{codec:?}");
  }
  assert!(!header_refuses(Family::Other, CodecId::TRUEHD));
  // AAC's configuration made by its filter only where it is inserted.
  assert!(!configuration_missing(
    Family::Matroska,
    CodecId::AAC,
    &[],
    (true, false)
  ));
  assert!(configuration_missing(
    Family::Matroska,
    CodecId::AAC,
    &[],
    (false, false)
  ));
}

/// **AAC's filter is mirrored as it converts, in every container it is
/// inserted in**: a configured track's raw packet passes; a frame is
/// stripped of its header; the first converted, of channel configuration 0,
/// of its program config element too — which, running past its payload,
/// would be put out at a negative size, and is refused in every container,
/// while one that ends it is refused in MP4 and Matroska alone, which take
/// a frame whole; the track's first packet decides elsewhere.
#[test]
fn aacs_filter_is_mirrored_as_it_converts() {
  let frame = adts(20, false, 3, 2, 0, 0x21);
  assert_eq!(
    aac_conversion(&frame, true, false),
    Some(AacConversion::Frame {
      frame: 20,
      output: 13
    })
  );
  assert_eq!(
    aac_conversion(&[0x21, 0x10, 0x05], true, true),
    Some(AacConversion::Passed),
    "raw, on a configured track"
  );
  assert_eq!(
    aac_conversion(&[0x21], true, true),
    None,
    "too small to pass"
  );
  assert_eq!(aac_conversion(&frame[..6], false, false), None);
  // Two frames in a packet: converted, the second's header kept — the
  // filter's own way, which MP4 and Matroska refuse.
  let two = [frame.clone(), frame.clone()].concat();
  assert_eq!(
    aac_conversion(&two, false, false),
    Some(AacConversion::Frame {
      frame: 20,
      output: 33
    })
  );
  let with = |payload: &[u8]| {
    let mut frame = adts(7 + payload.len(), false, 3, 0, 0, 0);
    frame[7..].copy_from_slice(payload);
    frame
  };
  let element = pce(&[], b"");
  let past = with(&element[..element.len() - 1]);
  assert_eq!(
    aac_conversion(&past, true, false),
    Some(AacConversion::Frame {
      frame: past.len(),
      output: -1
    }),
    "a program config element a byte past its payload"
  );
  let ends = with(&element);
  let some = |filter: Filter, bytes: &[u8]| filter.step(timed_at(0), bytes, 0, PACKET_BYTES_MAX);
  let elsewhere = Filter::AdtsUndecided {
    configured: false,
    parses: false,
    whole: false,
  };
  let known = Filter::Adts {
    converted: false,
    configured: false,
    whole: true,
  };
  for filter in [elsewhere, known] {
    assert_eq!(
      some(filter, &past).map(|_| ()),
      Err(PayloadRule::AdtsFrame),
      "{filter:?}"
    );
  }
  assert!(some(elsewhere, &ends).is_ok(), "put out empty, elsewhere");
  assert_eq!(
    some(known, &ends).map(|_| ()),
    Err(PayloadRule::AdtsFrame),
    "MP4 and Matroska take a frame whole"
  );
  // Elsewhere, a first packet that opens with no ADTS header inserts no
  // filter, for good; one that does inserts it, converted.
  let (next, step) = some(elsewhere, &[0x21, 0x10, 0x05]).expect("raw");
  assert_eq!((next, step.owns), (Filter::None, true));
  let (next, _) = some(elsewhere, &frame).expect("a frame");
  assert_eq!(
    next,
    Filter::Adts {
      converted: true,
      configured: false,
      whole: false
    }
  );
  assert!(some(next, &two).is_ok(), "two frames, the filter's own way");
  // A configuration libavcodec does not parse fails the filter's start.
  assert_eq!(
    some(
      Filter::AdtsUndecided {
        configured: true,
        parses: false,
        whole: false,
      },
      &frame
    )
    .map(|_| ()),
    Err(PayloadRule::AdtsFrame)
  );
  assert!(
    some(
      Filter::AdtsUndecided {
        configured: true,
        parses: false,
        whole: false,
      },
      &[0x21, 0x10, 0x05]
    )
    .is_ok(),
    "a raw first packet inserts no filter"
  );
  // The first conversion's new extradata is the filter's.
  assert!(first_conversion(elsewhere, &frame));
  assert!(!first_conversion(elsewhere, &[0x21, 0x10, 0x05]));
  assert!(!first_conversion(next, &frame));
}

#[test]
fn a_tracks_kind_agrees_with_its_media_type_as_table_d_says() {
  use ffmpeg_next::ffi::AVMediaType as M;
  let (video, audio, subtitle, data, attachment) = (
    M::AVMEDIA_TYPE_VIDEO as i32,
    M::AVMEDIA_TYPE_AUDIO as i32,
    M::AVMEDIA_TYPE_SUBTITLE as i32,
    M::AVMEDIA_TYPE_DATA as i32,
    M::AVMEDIA_TYPE_ATTACHMENT as i32,
  );
  for (kind, media) in [
    (TrackKind::Video, video),
    (TrackKind::Audio, audio),
    (TrackKind::Subtitle, subtitle),
    (TrackKind::Data, data),
  ] {
    assert!(media_type_agrees(kind, media, Some(media)), "{kind:?}");
    assert!(
      media_type_agrees(kind, media, None),
      "{kind:?}: no descriptor"
    );
    for other in [video, audio, subtitle, data, attachment] {
      if other != media {
        assert!(
          !media_type_agrees(kind, other, Some(media)),
          "{kind:?}: the ticket's {other}"
        );
        assert!(
          !media_type_agrees(kind, media, Some(other)),
          "{kind:?}: the codec's {other}"
        );
      }
    }
  }
  // An attachment: its road makes its stream's media type, whatever its
  // ticket's and its codec's.
  for media in [attachment, video, audio, -1] {
    assert!(media_type_agrees(TrackKind::Attachment, media, Some(media)));
    assert!(media_type_agrees(TrackKind::Attachment, media, None));
  }
  assert!(!media_type_agrees(TrackKind::Unknown, video, Some(video)));
}

/// **A VP9 run is refused at the frame that decides its superframe would
/// pass the limit** — table B of the census, the limit lowered from
/// libavcodec's largest packet to 100 bytes (the seam): `merge_superframe`
/// sums the frames in 32 bits and allocates by the sum, so past the limit
/// the sum wraps or the allocation is refused after the frames were taken.
/// A hidden frame is refused where no frame shown after it could join the
/// run within the limit; a frame shown, where its superframe passes it.
///
/// PLANT: counting the held frames alone, as before, admits all three.
#[test]
fn a_vp9_run_past_the_limit_is_refused_at_the_frame_that_decides_it() {
  // Frames of 40 bytes: a size byte each in the index, marker twice.
  assert_eq!(superframe_bytes(80 + 10, 40, 3), 90 + 2 + 3);
  // A frame of 300 bytes: two bytes a size.
  assert_eq!(superframe_bytes(300, 300, 1), 300 + 2 + 2);
  // Past 16 MiB, four bytes a size; and no wrap at 4 GiB.
  assert_eq!(superframe_bytes(5 << 30, 1 << 30, 5), (5 << 30) + 2 + 4 * 5);
  let limit = 100;
  let held = vp9_run((0, 0, 0), 1, 40, limit).expect("one hidden frame of 40");
  assert_eq!(held, (40, 40));
  let held =
    vp9_run((1, held.0, held.1), 2, 40, limit).expect("two: 80, and a byte could join them");
  assert_eq!(held, (80, 40));
  assert_eq!(
    vp9_run((2, held.0, held.1), 3, 40, limit),
    Err(PayloadRule::SuperframeSize),
    "a third: no frame shown after it could join them within 100"
  );
  assert_eq!(
    vp9_run((2, held.0, held.1), 0, 20, limit),
    Err(PayloadRule::SuperframeSize),
    "a frame shown of 20 joins them at 105"
  );
  assert_eq!(
    vp9_run((2, held.0, held.1), 0, 10, limit),
    Ok((0, 0)),
    "a frame shown of 10 joins them at 95"
  );
  assert_eq!(
    vp9_run((0, 0, 0), 0, 1000, limit),
    Ok((0, 0)),
    "a frame shown alone passes"
  );
  // At the real limit, three frames of a gigabyte: the third is refused.
  let gib = 1 << 30;
  let held = vp9_run((0, 0, 0), 1, gib, PACKET_BYTES_MAX).expect("a gigabyte");
  let held = vp9_run((1, held.0, held.1), 2, gib - 1024, PACKET_BYTES_MAX).expect("two");
  assert_eq!(
    vp9_run((2, held.0, held.1), 3, gib, PACKET_BYTES_MAX),
    Err(PayloadRule::SuperframeSize)
  );
}

/// **A PGS display set past the limit is refused at the packet that would
/// grow it there, or that leaves it no room for its end segment** — the
/// limit lowered to 20 bytes (the seam).
#[test]
fn a_pgs_display_set_past_the_limit_is_refused() {
  let (pcs, end, ods) = (segment(0x16, 8), segment(0x80, 0), segment(0x15, 4));
  let start = PgsState::default();
  // 11 bytes held, then 7 more and the end's 3: 21.
  let (held, _) = merge(start, &pcs, 0, 20).expect("the presentation segment, held");
  assert_eq!(
    merge(held, &[ods.clone(), end.clone()].concat(), 0, 20),
    Err(PayloadRule::DisplaySetSize)
  );
  assert!(merge(held, &[ods.clone(), end.clone()].concat(), 0, 21).is_ok());
  // 11 and 7 held leave 2 bytes, where no end segment fits.
  assert_eq!(merge(held, &ods, 0, 20), Err(PayloadRule::DisplaySetSize));
  assert!(merge(held, &ods, 0, 21).is_ok());
  // A whole set passes as it is, held by nothing.
  let whole = [pcs, ods, end].concat();
  assert!(merge(start, &whole, 0, 20).is_ok());
}

/// **VP9's filter puts out each superframe sized with the hidden frames it
/// holds, its index and the shown frame's side data, and what it holds is
/// sized at the least it can come to** — the outputs Matroska's block
/// bound is held to.
#[test]
fn vp9s_filter_puts_out_superframes_sized_with_what_it_holds() {
  let vp9 = Filter::Vp9 {
    held: 0,
    bytes: 0,
    largest: 0,
  };
  let hidden = [0x80, 1, 1, 1];
  let shown = [0x82, 2, 2];
  let (vp9, step) = vp9
    .step(timed_at(0), &hidden, 50, PACKET_BYTES_MAX)
    .expect("held");
  assert_eq!(
    step,
    Step {
      owns: false,
      emits: Emits::NONE,
      largest: None,
      out: None,
      held: Some(4 + 1 + 2 + 2),
      inserted: None,
    },
    "four bytes held and a byte shown, their index of two sizes"
  );
  let (vp9, step) = vp9
    .step(timed_at(0), &shown, 30, PACKET_BYTES_MAX)
    .expect("joined");
  assert_eq!(
    step,
    Step {
      owns: true,
      emits: Emits::OWN,
      largest: Some(4 + 3 + 2 + 2 + 30),
      out: Some(4 + 3 + 2 + 2),
      held: None,
      inserted: None,
    },
    "the superframe, with the shown frame's side data"
  );
  let (_, step) = vp9
    .step(timed_at(0), &shown, 30, PACKET_BYTES_MAX)
    .expect("alone");
  assert_eq!(
    step.largest,
    Some(3 + 30),
    "a frame shown alone passes as it is"
  );
}

/// **The Annex B rewrite is counted exactly** (R22, the census of
/// exactness; `nal_parse_units`, `nal.c` 74–111): each unit behind a
/// 4-byte length, a 4-byte start code's leading zero its own, nothing of
/// bytes before the first start code; summed in the `int` it counts them in.
#[test]
fn the_annex_b_rewrite_is_counted_exactly() {
  assert_eq!(
    nal_rewritten_bytes(&[0, 0, 1, 9, 9, 0, 0, 1, 8]),
    4 + 2 + 4 + 1
  );
  assert_eq!(nal_rewritten_bytes(&[0, 0, 0, 1, 9]), 4 + 1);
  assert_eq!(nal_rewritten_bytes(&[1, 2, 3]), 0);
  assert_eq!(super::Bounds::REAL.sum, i32::MAX as u64);
}

/// **The configurations MP4's trailer refuses are known at open**: FLAC's
/// one 34-byte STREAMINFO, Opus's OpusHead and its mapping table, the
/// header strings of libavcodec's TTML encoder; and a frame cropping that
/// leaves no picture.
#[test]
fn the_configurations_mp4s_trailer_refuses_are_known_at_open() {
  const MP4: (Family, Audited) = (Family::Mp4, Audited::Mov(MovMode::Mp4));
  const MATROSKA: (Family, Audited) = (Family::Matroska, Audited::Matroska);
  // A stream of no tag, no pixel format, an unknown profile, not flagged
  // multilayer, its records libavformat's.
  const NONE: ((u32, i32, i32), bool, Option<OwnRecords>) = ((0, -1, -99), false, None);
  let flac = [0u8; 34];
  assert!(!configuration_invalid(MP4, CodecId::FLAC, NONE, &flac));
  assert!(configuration_invalid(MP4, CodecId::FLAC, NONE, &flac[..33]));
  assert!(configuration_invalid(
    MP4,
    CodecId::FLAC,
    NONE,
    &[flac.as_slice(), &[0; 4]].concat()
  ));
  assert!(
    !configuration_invalid(MATROSKA, CodecId::FLAC, NONE, &flac[..33]),
    "Matroska's header writes it"
  );
  // An OpusHead of 19 bytes, mapping family 0; of family 1, two bytes and
  // one a channel after them.
  let mut head = b"OpusHead".to_vec();
  head.extend([1, 2, 0x38, 0x01, 0x80, 0xBB, 0, 0, 0, 0, 0]);
  assert_eq!(head.len(), 19);
  assert!(opus_head_written(&head));
  assert!(!opus_head_written(&head[..18]));
  head[18] = 1;
  assert!(!opus_head_written(&head), "family 1 with no table");
  head.extend([1, 0, 0, 1]);
  assert!(opus_head_written(&head));
  assert!(configuration_invalid(MP4, CodecId::OPUS, NONE, &head[..10]));
  // TTML's header strings: none, or a terminated string and another.
  assert!(ttml_header_strings(b""));
  assert!(ttml_header_strings(b"a\0b\0"));
  assert!(ttml_header_strings(b"\0\0"));
  assert!(!ttml_header_strings(b"a"));
  assert!(!ttml_header_strings(b"a\0"));
  assert!(!ttml_header_strings(b"a\0b"));
  assert!(configuration_invalid(
    MP4,
    CodecId::TTML,
    NONE,
    b"lavc-ttmlenca\0"
  ));
  assert!(!configuration_invalid(MP4, CodecId::TTML, NONE, b"<tt/>"));
  // Frame cropping: 16 bytes of top, bottom, left and right.
  let crop = |top: u32, bottom: u32, left: u32, right: u32| {
    [top, bottom, left, right]
      .iter()
      .flat_map(|count| count.to_le_bytes())
      .collect::<Vec<_>>()
  };
  assert!(!crop_leaves_no_picture(Some(&crop(1, 1, 2, 2)), 64, 48));
  assert!(crop_leaves_no_picture(Some(&crop(0, 0, 32, 32)), 64, 48));
  assert!(crop_leaves_no_picture(Some(&crop(24, 24, 0, 0)), 64, 48));
  assert!(
    crop_leaves_no_picture(Some(&crop(0, 0, 0, 0)), 0, 48),
    "no width"
  );
  assert!(!crop_leaves_no_picture(
    Some(&crop(0, 0, 32, 32)[..15]),
    64,
    48
  ));
  assert!(!crop_leaves_no_picture(None, 0, 0));
  // No configuration where MP4 needs one.
  for codec in [CodecId::AV1, CodecId::FLAC, CodecId::OPUS, CodecId::ALAC] {
    assert!(
      configuration_missing(Family::Mp4, codec, &[], (true, false)),
      "{codec:?}"
    );
  }
}

/// **An AudioSpecificConfig parses as libavcodec parses it**: it fails on
/// no bytes, a channel configuration past 14, and an ALS configuration
/// short of its header.
#[test]
fn an_audio_specific_config_parses_as_libavcodec_parses_it() {
  // AAC LC, 48 kHz, stereo: 00010 0011 0010 000.
  assert!(audio_specific_config_parses(&[0x11, 0x90]));
  // Channel configuration 15.
  assert!(!audio_specific_config_parses(&[0x11, 0xF8]));
  assert!(!audio_specific_config_parses(&[]));
  // An escaped object type, 32 + 4 = 36, ALS: 11111 000100, rate index 3,
  // channels 2, then nothing of its 112 bits.
  assert!(!audio_specific_config_parses(&[0xF8, 0x86, 0x40, 0x00]));
}

/// **MP4's AC-3 takes no first frame its `dac3` does not define**: a bit
/// stream id of 9 or 10 on the frame MP4 writes `dac3` from is refused; on
/// a later frame it is not asked.
#[test]
fn mp4s_ac3_refuses_a_first_frame_dac3_does_not_define() {
  // AC-3 at 48 kHz, frame size code 0 (64 words), bit stream id `id`.
  let frame = |id: u8| {
    let mut bytes = vec![0x0B, 0x77, 0, 0, 0x00, id << 3, 0, 0];
    bytes.resize(128, 0);
    bytes
  };
  assert!(take(Ac3State::default(), false, &frame(8)).is_ok());
  for id in [9, 10] {
    assert_eq!(
      take(Ac3State::default(), false, &frame(id)),
      Err(PayloadRule::Ac3BitStreamId),
      "{id}"
    );
  }
  let after = take(Ac3State::default(), false, &frame(8)).expect("the first");
  assert!(take(after, false, &frame(9)).is_ok(), "a later frame");
  // E-AC-3's dec3 carries no such bound.
  assert!(take(Ac3State::default(), true, &frame(9)).is_ok());
}

/// **MP4's movie timescale is `mov_init`'s fold of `av_gcd_q`**: the least
/// common multiple of the streams' denominators below `INT_MAX`, at least
/// 1000, none for good once it passes.
#[test]
fn mp4s_movie_timescale_is_mov_inits_fold() {
  let of = |dens: &[i64]| movie_timescale(dens.iter().copied());
  assert_eq!(of(&[]), 1000, "no stream: MOV_TIMESCALE");
  assert_eq!(of(&[1000]), 1000);
  assert_eq!(of(&[25]), 1000, "at least 1000");
  assert_eq!(of(&[90_000, 48_000]), 720_000);
  assert_eq!(of(&[90_000, 44_100]), 4_410_000);
  assert_eq!(of(&[1_000_000, 48_000, 30_000]), 6_000_000);
  // Past `INT_MAX` the fold keeps `{1, 0}`: 1000, whatever follows.
  assert_eq!(of(&[2_147_483_629, 2]), 1000);
  assert_eq!(of(&[2_147_483_629, 2, 90_000]), 1000);
}

/// **MP4's chapter track refuses or moves the samples `check_pkt` would**:
/// counted in the movie timescale, a duration past `INT_MAX`, a start
/// `INT_MAX` or more after the last — the first's after zero — or before it.
#[test]
fn mp4s_chapter_samples_are_held_to_check_pkt() {
  let chapter = |start: i64, end: i64| {
    Chapter::<Ffmpeg>::new(
      0,
      millis(),
      Timestamp::new(start, millis()),
      Timestamp::new(end, millis()),
    )
  };
  let refused = |spans: &[(i64, i64)], timescale: i64| {
    let chapters: Vec<_> = spans
      .iter()
      .map(|&(start, end)| chapter(start, end))
      .collect();
    mp4_chapter_sample_refused(&chapters, spans, timescale)
  };
  let edge = i64::from(i32::MAX);
  assert_eq!(refused(&[(0, edge)], 1000), None, "INT_MAX ticks long");
  assert_eq!(refused(&[(0, edge + 1)], 1000), Some(0));
  assert_eq!(refused(&[(edge - 1, edge)], 1000), None);
  assert_eq!(
    refused(&[(edge, edge)], 1000),
    Some(0),
    "INT_MAX after zero"
  );
  assert_eq!(
    refused(&[(0, 10), (edge, edge)], 1000),
    Some(1),
    "INT_MAX after the last's start"
  );
  assert_eq!(
    refused(&[(5, 10), (3, 20)], 1000),
    Some(1),
    "before the last"
  );
  assert_eq!(
    refused(&[(5, 10), (5, 20)], 1000),
    None,
    "at the last's start"
  );
  // At 90 kHz, INT_MAX ticks are 23 860.93 s.
  assert_eq!(refused(&[(0, 23_860_000)], 90_000), None);
  assert_eq!(refused(&[(0, 23_861_000)], 90_000), Some(0));
}

/// **What a filter holds at the end is reported by its count**: VP9's
/// hidden frames; nothing for a filter that holds nothing, nor for PGS,
/// whose open display sets this muxer holds itself and counts at the end.
#[test]
fn what_a_filter_holds_at_the_end_is_counted() {
  assert_eq!(
    held_at_end(Filter::Vp9 {
      held: 3,
      bytes: 30,
      largest: 10
    }),
    Some((AutomaticFilter::Vp9Superframe, 3))
  );
  assert_eq!(
    held_at_end(Filter::Vp9 {
      held: 0,
      bytes: 0,
      largest: 0
    }),
    None
  );
  let holding = PgsState {
    holding: true,
    presentation: true,
    bytes: 40,
    side: 0,
    times: Some(timed_at(0)),
    packets: 2,
  };
  assert_eq!(held_at_end(Filter::Pgs(holding)), None, "the muxer's own");
  assert_eq!(held_at_end(Filter::Pgs(PgsState::default())), None);
  assert_eq!(held_at_end(Filter::None), None);
}

/// **libavformat's move of every stream's times is mirrored where its
/// first write settles it** (`handle_avoid_negative_ts`, `mux.c` 636–717;
/// table G): MP4 makes none; Matroska beside a video track of no native id
/// is not mirrored; Matroska judges presentation times, but
/// decode times beside JPEG 2000, and another container decode times. With
/// one stream interleaved — SMPTE 2038 data not counted — the first packet
/// is written as it comes. With two: once as many hold a packet as are
/// interleaved, SMPTE 2038 data's counted among those holding; or once the
/// packets held span more than 10 s, every stream that holds none one that
/// may be lacked — not VP8 — the subtitles' span left aside. Each stream's
/// distance is rounded up to its own tick, and after the write a packet the
/// move leaves before the earliest is refused.
#[test]
fn libavformats_move_of_early_times_is_settled_by_its_first_write() {
  let ms = millis();
  let ninety = Timebase::new(1, NonZeroI32::new(90_000).expect("non-zero"));
  let video = (TrackKind::Video, CodecId::H264, true);
  let audio = (TrackKind::Audio, CodecId::AAC, true);
  let subtitle = (TrackKind::Subtitle, CodecId::SUBRIP, true);
  let data = (TrackKind::Data, SMPTE_2038, true);
  let of = |family, muxer: &str, tracks: &[(TrackKind, CodecId, bool)]| {
    Shift::of(family, muxer, true, tracks)
  };

  assert_eq!(Shift::of(Family::Mp4, "mp4", false, &[video]), None);
  assert_eq!(
    Shift::of(Family::Other, "ac3", false, &[audio]),
    None,
    "a container that writes no time"
  );
  assert!(
    of(Family::Matroska, "matroska", &[video, audio])
      .expect("mirrored")
      .now
      .by_pts
  );
  assert!(
    !of(
      Family::Matroska,
      "matroska",
      &[(TrackKind::Video, CodecId::JPEG2000, true), audio]
    )
    .expect("mirrored")
    .now
    .by_pts,
    "VFW mode"
  );
  assert_eq!(
    of(
      Family::Matroska,
      "matroska",
      &[
        (
          TrackKind::Video,
          CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H263 as i32),
          true,
        ),
        audio
      ]
    )
    .map(|shift| shift.now.by_pts),
    Some(false),
    "VFW mode, by the tables mirrored (R25)"
  );
  assert_eq!(
    of(
      Family::Matroska,
      "matroska",
      &[
        (
          TrackKind::Video,
          CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_QTRLE as i32),
          true,
        ),
        audio
      ]
    )
    .map(|shift| shift.now.by_pts),
    Some(true),
    "QuickTime mode (R25)"
  );
  assert!(
    !of(Family::Other, "flv", &[video])
      .expect("mirrored")
      .now
      .by_pts
  );

  // One stream interleaved, beside SMPTE 2038 data: the first packet is
  // the first write, and settles the move.
  let alone = of(Family::Other, "mpegts", &[video, data]).expect("mirrored");
  assert!(alone.now.passthrough);
  let moved = alone
    .take_alone(0, (-40, -40, 0), Some(0), ms)
    .expect("before the write");
  assert!(moved.now.written);
  assert_eq!(moved.now.earliest, Some(Timestamp::new(-40, ms)));
  assert!(
    moved.take_alone(1, (-40, -40, 0), Some(0), ms).is_ok(),
    "lifted to zero"
  );
  assert_eq!(
    moved.take_alone(1, (-41, -41, 0), Some(0), ms),
    Err(Early::BeforeEarliest),
    "left before it"
  );

  // Two: written once both hold a packet, the early one moving the other.
  let both = of(Family::Matroska, "matroska", &[video, audio]).expect("mirrored");
  assert!(!both.now.passthrough);
  let held = both.take_alone(0, (0, 0, 0), Some(0), ms).expect("video");
  assert!(!held.now.written, "the audio may still come earlier");
  let moved = held
    .take_alone(1, (-30, -30, -21), Some(-21), ms)
    .expect("before the write");
  assert!(moved.now.written);
  assert_eq!(moved.now.earliest, Some(Timestamp::new(-9, ms)));
  assert!(moved.take_alone(0, (-9, -9, 0), Some(0), ms).is_ok());
  assert_eq!(
    moved.take_alone(0, (-10, -10, 0), Some(0), ms),
    Err(Early::BeforeEarliest)
  );

  // Each stream's distance rounded up to its own tick.
  let mixed = of(Family::Other, "mpegts", &[video, audio]).expect("mirrored");
  let fine = mixed
    .take_alone(0, (-1, -1, 0), Some(0), ninety)
    .and_then(|shift| shift.take_alone(1, (0, 0, 0), Some(0), ms))
    .expect("both held");
  assert!(fine.now.written);
  assert!(
    fine.take_alone(1, (-1, -1, 0), Some(0), ms).is_ok(),
    "a tick of 90 kHz lifts a millisecond"
  );
  assert_eq!(
    fine.take_alone(1, (-2, -2, 0), Some(0), ms),
    Err(Early::BeforeEarliest)
  );
  let coarse = mixed
    .take_alone(1, (-1, -1, 0), Some(0), ms)
    .and_then(|shift| shift.take_alone(0, (0, 0, 0), Some(0), ninety))
    .expect("both held");
  assert!(
    coarse.take_alone(0, (-90, -90, 0), Some(0), ninety).is_ok(),
    "a millisecond is 90 ticks"
  );
  assert_eq!(
    coarse.take_alone(0, (-91, -91, 0), Some(0), ninety),
    Err(Early::BeforeEarliest)
  );

  // The delay: written once the packets held span more than 10 s.
  let spanned = both
    .take_alone(0, (0, 0, 0), Some(0), ms)
    .and_then(|shift| shift.take_alone(0, (10_000, 10_000, 0), Some(0), ms))
    .expect("video");
  assert!(!spanned.now.written, "10 s is not past the delay");
  let late = spanned
    .take_alone(0, (10_001, 10_001, 0), Some(0), ms)
    .expect("video");
  assert!(late.now.written);
  assert_eq!(
    late.take_alone(1, (-22, -22, -21), Some(-21), ms),
    Err(Early::BeforeEarliest),
    "the audio's, after it"
  );
  // ... but not where the stream that holds none may not be lacked.
  let vp8 = of(
    Family::WebM,
    "webm",
    &[(TrackKind::Video, CodecId::VP8, true), audio],
  )
  .expect("mirrored");
  let waiting = vp8
    .take_alone(1, (0, 0, -21), Some(-21), ms)
    .and_then(|shift| shift.take_alone(1, (20_000, 20_000, -21), Some(-21), ms))
    .expect("audio");
  assert!(!waiting.now.written, "the interleaving waits on VP8");
  // ... and not by a subtitle's span.
  let cues = of(Family::Matroska, "matroska", &[video, audio, subtitle]).expect("mirrored");
  let waiting = cues
    .take_alone(0, (0, 0, 0), Some(0), ms)
    .and_then(|shift| shift.take_alone(2, (20_000, 20_000, 0), Some(0), ms))
    .expect("video and a cue");
  assert!(!waiting.now.written, "a subtitle's span is left aside");

  // SMPTE 2038 data, not interleaved, still counts among those holding.
  let counted = of(Family::Other, "mpegts", &[video, audio, data]).expect("mirrored");
  assert!(!counted.now.passthrough);
  let written = counted
    .take_alone(0, (0, 0, 0), Some(0), ms)
    .and_then(|shift| shift.take_alone(2, (0, 0, 0), Some(0), ms))
    .expect("video and data");
  assert!(
    written.now.written,
    "two hold a packet, as two are interleaved"
  );

  // FLV keeps the first packet it wrote as its reference, moved: a packet
  // of the stream the delay left behind, before it, it refuses; another
  // container takes it.
  for (muxer, refused) in [("flv", true), ("mpegts", false)] {
    let first = of(Family::Other, muxer, &[video, audio])
      .expect("mirrored")
      .take_alone(0, (5_000, 5_000, 0), Some(0), ms)
      .and_then(|shift| shift.take_alone(0, (15_001, 15_001, 0), Some(0), ms))
      .expect("video, past the delay");
    assert!(first.now.written);
    assert_eq!(
      first.take_alone(1, (2_000, 2_000, 0), Some(0), ms).err(),
      refused.then_some(Early::BeforeFirst),
      "{muxer}"
    );
    assert!(
      first.take_alone(1, (5_000, 5_000, 0), Some(0), ms).is_ok(),
      "{muxer}"
    );
  }
  let moved = of(Family::Other, "flv", &[video, audio])
    .expect("mirrored")
    .take_alone(0, (-100, -100, 0), Some(0), ms)
    .and_then(|shift| shift.take_alone(0, (9_901, 9_901, 0), Some(0), ms))
    .expect("video, past the delay");
  assert!(
    moved.take_alone(1, (-50, -50, 0), Some(0), ms).is_ok(),
    "moved past zero, the first"
  );
  assert_eq!(
    moved.take_alone(1, (-150, -150, 0), Some(0), ms),
    Err(Early::BeforeEarliest),
    "before zero, moved"
  );
}

/// **MP4's sync-sample table is decided by movenc's own test** (Codex R7
/// 1): its video, TrueHD, MPEG-H 3D Audio and USAC AAC tracks, USAC by the
/// stream's profile alone (`movenc.c` 3412–3418) — USAC's profile gets the
/// table whatever the configuration says; another profile, or none, gets
/// none, a USAC configuration notwithstanding (the configuration is not an
/// argument: movenc reads none).
#[test]
fn mp4s_sync_table_is_decided_by_the_streams_profile() {
  const USAC: i32 = 41;
  assert!(mp4_syncs(TrackKind::Video, CodecId::H264, -99));
  assert!(mp4_syncs(TrackKind::Audio, CodecId::TRUEHD, -99));
  assert!(
    mp4_syncs(TrackKind::Audio, CodecId::AAC, USAC),
    "USAC's profile"
  );
  for profile in [-99, 0, 1, 4, 28] {
    assert!(
      !mp4_syncs(TrackKind::Audio, CodecId::AAC, profile),
      "AAC of profile {profile}"
    );
  }
  assert!(
    !mp4_syncs(TrackKind::Audio, CodecId::OPUS, USAC),
    "the number is AAC's alone"
  );
  assert!(!mp4_syncs(TrackKind::Subtitle, CodecId::MOV_TEXT, -99));
}

/// **Matroska's header reserves an AAC track's output sampling frequency
/// only where its configuration states an extension sample rate, or none
/// is stated** (`get_aac_sample_rates`, `matroskaenc.c` 1116–1150;
/// 2129–2135): explicit SBR, a sync extension whose SBR flag is set; not
/// AAC LC, nor libavcodec's encoder's sync extension whose flag is clear.
#[test]
fn matroska_reserves_aacs_output_rate_as_its_header_writes_it() {
  assert!(aac_output_rate_reserved(&[]), "none stated");
  assert!(
    !aac_output_rate_reserved(&[0x11, 0x90]),
    "AAC LC, 48 kHz, stereo"
  );
  assert!(
    !aac_output_rate_reserved(&[0x11, 0x90, 0x56, 0xE5, 0x00]),
    "libavcodec's: a sync extension of SBR, its flag clear"
  );
  assert!(
    aac_output_rate_reserved(&[0x13, 0x10, 0x56, 0xE5, 0x98]),
    "a sync extension of SBR at 48 kHz, its flag set"
  );
  assert!(
    aac_output_rate_reserved(&[0x2B, 0x11, 0x88, 0x00]),
    "explicit SBR: 24 kHz, its extension 48 kHz"
  );
}

/// **MPEG-TS's descriptors' codes, as its loops write them** (R9: Codex R8
/// [high]; `mpegtsenc.c` 696–797): the ISO 639 descriptor's, each run of
/// three bytes before a comma or three bytes left in all — a comma among
/// them — any other run skipped, 63 at most; the DVB subtitle and teletext
/// descriptors', three bytes and one skipped while three are left. A tag
/// is kept where it reads back as its codes joined by commas.
#[test]
fn mpeg_ts_writes_a_languages_codes_as_its_loops_do() {
  let iso = |tag: &str| mpeg_ts_iso639_codes(tag.as_bytes()).join(&b","[..]);
  let dvb = |tag: &str| mpeg_ts_dvb_codes(tag.as_bytes()).join(&b","[..]);
  assert_eq!(iso("eng,fra"), b"eng,fra");
  assert_eq!(iso("english,fr,deu"), b"deu", "runs not of three skipped");
  assert_eq!(iso("eng,"), b"eng");
  assert_eq!(
    iso("eng,a,b"),
    b"eng,a,b",
    "three bytes left, a comma among them"
  );
  let many = (0..64)
    .map(|index: u8| {
      format!(
        "a{}{}",
        char::from(b'a' + index / 26),
        char::from(b'a' + index % 26)
      )
    })
    .collect::<Vec<_>>()
    .join(",");
  assert_eq!(
    mpeg_ts_iso639_codes(many.as_bytes()).len(),
    63,
    "255 / 4 codes"
  );
  assert_eq!(dvb("english"), b"eng,ish");
  assert_eq!(dvb("eng,fra"), b"eng,fra");
  assert_eq!(dvb("eng-fra"), b"eng,fra", "any byte skipped");
  assert!(mpeg_ts_dvb_codes(b"en").is_empty());
  assert!(LanguageRule::Iso639Codes.keeps("eng,fra"));
  assert!(!LanguageRule::Iso639Codes.keeps("english"));
  assert!(!LanguageRule::Iso639Codes.keeps(&many));
  assert!(LanguageRule::DvbCodes.keeps("eng,fra"));
  assert!(!LanguageRule::DvbCodes.keeps("eng-fra"));
  assert!(!LanguageRule::DvbCodes.keeps("en"));
}

/// AV1's configurations as `ff_isom_write_av1c` takes them (R9: ruling 4c;
/// `av1.c` 125–502 in FFmpeg 9.0.1): an `av1C` record of version 1 and four
/// bytes or more; or OBUs whose headers parse, holding one sequence header
/// `parse_sequence_header` reads to its last bit — SVT-AV1's, a reduced
/// still picture's, a monochrome one's, a twelve-bit Professional one's,
/// and one of timing information, a `uvlc`, a decoder model, an operating
/// point of a tier, frame ids, order hints, screen content tools and sRGB
/// colour — and no empty metadata. The configuration FLV's
/// `extract_extradata` makes is the unit's sequence headers, one of no
/// bits split off unread.
///
/// PLANT: the exact bit count dropped takes a header of a bit to spare.
#[test]
fn av1c_is_refused_where_ff_isom_write_av1c_would_fail() {
  /// `fields`' bits from the front, then AV1's trailing bits: a one, and
  /// zeros to the byte.
  fn trailed(fields: &[(u32, u32)]) -> Vec<u8> {
    let mut bits = Vec::new();
    for &(value, count) in fields {
      for bit in (0..count).rev() {
        bits.push(((value >> bit) & 1) == 1);
      }
    }
    bits.push(true);
    while bits.len() % 8 != 0 {
      bits.push(false);
    }
    bits
      .chunks(8)
      .map(|byte| {
        byte
          .iter()
          .fold(0_u8, |acc, &bit| (acc << 1) | u8::from(bit))
      })
      .collect()
  }
  /// A sequence header OBU of `payload`, its size one LEB128 byte.
  fn sequence(payload: &[u8]) -> Vec<u8> {
    let mut obu = vec![0x0A, u8::try_from(payload.len()).expect("short")];
    obu.extend_from_slice(payload);
    obu
  }
  // SVT-AV1's, of the temporal unit the integration tests' fixture holds.
  let svt = [
    0x02, 0x00, 0x00, 0x05, 0x15, 0x7F, 0xFC, 0x4A, 0xF9, 0x00, 0x40,
  ];
  // Profile, still picture, reduced header, level; four bits each of the
  // dimensions' bits less one, then one bit each of the dimensions less
  // one; the six tool flags; then the colour.
  let reduced = |profile: u32| {
    [
      (profile, 3),
      (1, 1),
      (1, 1),
      (0, 5),
      (0, 4),
      (0, 4),
      (0, 1),
      (0, 1),
      (0, 3),
      (0, 3),
    ]
  };
  let with = |head: &[(u32, u32)], tail: &[(u32, u32)]| [head, tail].concat();
  // 8-bit 4:2:0: no high bit depth, not monochrome, no colour description,
  // a colour range, a chroma sample position, no separate UV delta, no
  // film grain.
  let still = trailed(&with(
    &reduced(0),
    &[(0, 1), (0, 1), (0, 1), (0, 1), (0, 2), (0, 1), (0, 1)],
  ));
  // Monochrome: a colour range, and no separate UV delta.
  let mono = trailed(&with(
    &reduced(0),
    &[(0, 1), (1, 1), (0, 1), (0, 1), (0, 1)],
  ));
  let mono_spare = trailed(&with(
    &reduced(0),
    &[(0, 1), (1, 1), (0, 1), (0, 1), (0, 1), (0, 1)],
  ));
  // Professional, twelve bits, chroma subsampled both ways and its sample
  // position read.
  let professional = trailed(&with(
    &reduced(2),
    &[
      (1, 1),
      (1, 1),
      (0, 1),
      (0, 1),
      (0, 1),
      (1, 1),
      (1, 1),
      (0, 2),
      (0, 1),
      (0, 1),
    ],
  ));
  #[rustfmt::skip]
  let timed = trailed(&[
    (0, 3), (0, 1), (0, 1),
    // Timing information; an equal picture interval, its `uvlc` of three
    // leading zeros; a decoder model of 4-bit buffer delays.
    (1, 1), (1, 32), (30, 32), (1, 1), (0, 3), (1, 1), (0b101, 3),
    (1, 1), (3, 5), (1, 32), (0, 10),
    // A display delay; one operating point of level 8, so a tier bit, its
    // decoder model and its display delay.
    (1, 1), (0, 5), (0, 12), (8, 5), (1, 1), (1, 1), (5, 4), (6, 4), (0, 1), (1, 1), (2, 4),
    // Four-bit dimensions; frame ids.
    (3, 4), (3, 4), (15, 4), (15, 4), (1, 1), (0, 7),
    // Tools; order hints; screen content tools chosen, integer motion
    // vectors chosen; the order hint's bits.
    (0, 3), (0, 4), (1, 1), (0, 2), (1, 1), (1, 1), (6, 3), (0, 3),
    // BT.709 primaries, sRGB transfer, the identity matrix: no colour
    // range, no subsampling.
    (0, 1), (0, 1), (1, 1), (1, 8), (13, 8), (0, 8), (0, 1), (0, 1),
  ]);
  let cat = |parts: &[&[u8]]| parts.concat();
  for (name, config, written) in [
    ("none", Vec::new(), false),
    ("an av1C record", vec![0x81, 0, 0, 0], true),
    ("a short record", vec![0x81, 0, 0], false),
    ("a record of version 2", vec![0x82, 0, 0, 0], false),
    ("SVT-AV1's", sequence(&svt), true),
    ("a reduced still picture's", sequence(&still), true),
    ("a monochrome one's", sequence(&mono), true),
    (
      "a monochrome one of a bit to spare",
      sequence(&mono_spare),
      false,
    ),
    ("a Professional one's", sequence(&professional), true),
    ("a timed one's", sequence(&timed), true),
    ("two", cat(&[&sequence(&svt), &sequence(&svt)]), false),
    (
      "empty metadata first",
      cat(&[&[0x2A, 0x00], &sequence(&svt)]),
      false,
    ),
    (
      "metadata first",
      cat(&[&[0x2A, 0x01, 0x01], &sequence(&svt)]),
      true,
    ),
    (
      "a delimiter, padding",
      cat(&[&[0x12, 0x00], &sequence(&svt), &[0x7A, 0x00]]),
      true,
    ),
    ("a delimiter alone", vec![0x12, 0x00], false),
    ("an empty sequence header", vec![0x0A, 0x00], false),
    ("a one bit past", sequence(&cat(&[&svt, &[0x80]])), false),
    ("a zero byte past", sequence(&cat(&[&svt, &[0x00]])), true),
    (
      "no trailing one",
      sequence(&cat(&[&svt[..10], &[0x00]])),
      false,
    ),
    ("of no size field", cat(&[&[0x08], &svt]), true),
    ("a header cut", vec![0x0A], false),
    ("an extension and no size", vec![0x0E, 0x00], false),
    ("a size past the end", cat(&[&[0x0A, 0x0C], &svt]), false),
  ] {
    assert_eq!(av1c_written(&config), written, "{name}");
  }
  let frame: &[u8] = &[0x32, 0x01, 0x10];
  let unit = cat(&[&[0x12, 0x00], &sequence(&svt), frame]);
  assert_eq!(
    av1_extracted_written(&unit),
    Some(av1c_written(&sequence(&svt))),
    "the unit's sequence header, as written of itself"
  );
  assert_eq!(av1_extracted_written(&unit), Some(true));
  assert_eq!(av1_extracted_written(&cat(&[&[0x12, 0x00], frame])), None);
  // A sequence header of no bits split off unread: the configuration made
  // of the rest written, where the unit as a configuration is not.
  let unread = cat(&[&[0x0A, 0x01, 0x00], &sequence(&svt)]);
  assert!(!av1c_written(&unread));
  assert_eq!(av1_extracted_written(&unread), Some(true));
  assert_eq!(
    av1_extracted_written(&cat(&[&sequence(&svt), frame, &sequence(&svt)])),
    Some(false),
    "two sequence headers"
  );
}

/// Bits as the standards' syntax writes them, for the configuration
/// records' laws.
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

  /// `se(v)`.
  fn se(self, value: i32) -> Self {
    let mapped = if value > 0 {
      2 * value.unsigned_abs() - 1
    } else {
      2 * value.unsigned_abs()
    };
    self.ue(mapped)
  }

  /// Ones to the byte's end.
  fn aligned(mut self) -> Self {
    while self.0.len() % 8 != 0 {
      self.0.push(true);
    }
    self
  }

  /// The RBSP: its stop bit and zeros to its byte's end.
  fn rbsp(mut self) -> Vec<u8> {
    self.0.push(true);
    while self.0.len() % 8 != 0 {
      self.0.push(false);
    }
    self
      .0
      .chunks(8)
      .map(|byte| byte.iter().fold(0, |acc, &bit| (acc << 1) | u8::from(bit)))
      .collect()
  }
}

/// A NAL unit of `header` and `rbsp`, an emulation prevention byte after
/// every two zeros a byte of 3 or less follows.
fn escaped(header: &[u8], rbsp: &[u8]) -> Vec<u8> {
  let mut out = header.to_vec();
  let mut zeros = 0;
  for &byte in rbsp {
    if zeros >= 2 && byte <= 3 {
      out.push(3);
      zeros = 0;
    }
    out.push(byte);
    zeros = if byte == 0 { zeros + 1 } else { 0 };
  }
  out
}

/// `units`, each behind a 4-byte start code.
pub(super) fn start_coded(units: &[&[u8]]) -> Vec<u8> {
  units
    .iter()
    .flat_map(|unit| [&[0_u8, 0, 0, 1][..], unit].concat())
    .collect()
}

/// `count` copies of `unit`.
fn copies(unit: &[u8], count: usize) -> Vec<&[u8]> {
  vec![unit; count]
}

/// A NAL unit of `header` and `len - header.len()` bytes of 0x11.
fn sized(header: &[u8], len: usize) -> Vec<u8> {
  let mut unit = header.to_vec();
  unit.resize(len, 0x11);
  unit
}

#[test]
fn h264s_configuration_is_judged_as_ff_isom_write_avcc_writes_it() {
  use records::{Wrote, avcc};
  let sps: &[u8] = &[0x67, 0x64, 0x00, 0x1F, 0xAC, 0xD9, 0x40];
  let pps: &[u8] = &[0x68, 0xEB, 0xE3, 0xCB, 0x22, 0xC0];
  let extension: &[u8] = &[0x6D, 0x80];
  let with = |sps_n: usize, pps_n: usize, ext_n: usize| {
    let mut units = copies(sps, sps_n);
    units.extend(copies(pps, pps_n));
    units.extend(copies(extension, ext_n));
    start_coded(&units)
  };
  let big_sps = sized(&[0x67, 0x64], 65_536);
  let big_pps = sized(&[0x68], 65_536);
  let big_extension = sized(&[0x6D], 65_536);
  let largest_sps = sized(&[0x67, 0x64], 65_535);
  for (name, config, wrote) in [
    (
      "an avcC record",
      vec![1, 0x64, 0, 0x1F, 0xFF, 0xE1, 0x00],
      Wrote::Whole,
    ),
    (
      "a record of six bytes",
      vec![1, 0x64, 0, 0x1F, 0xFF, 0xE1],
      Wrote::Failed,
    ),
    (
      "six bytes of a start code",
      vec![0, 0, 0, 1, 0x67, 0x64],
      Wrote::Failed,
    ),
    ("an SPS and a PPS", with(1, 1, 0), Wrote::Whole),
    (
      "behind 3-byte start codes",
      [&[0, 0, 1][..], sps, &[0, 0, 1], pps].concat(),
      Wrote::Whole,
    ),
    ("31 SPSs", with(31, 1, 0), Wrote::Whole),
    ("32 SPSs", with(32, 1, 0), Wrote::Failed),
    ("255 PPSs", with(1, 255, 0), Wrote::Whole),
    ("256 PPSs", with(1, 256, 0), Wrote::Failed),
    ("255 SPS extensions", with(1, 1, 255), Wrote::Whole),
    ("256 SPS extensions", with(1, 1, 256), Wrote::Failed),
    (
      "an SPS of 65 535 bytes",
      start_coded(&[&largest_sps, pps]),
      Wrote::Whole,
    ),
    (
      "an SPS of 65 536 bytes",
      start_coded(&[&big_sps, pps]),
      Wrote::Failed,
    ),
    (
      "a PPS of 65 536 bytes",
      start_coded(&[sps, &big_pps]),
      Wrote::Failed,
    ),
    (
      "an SPS extension of 65 536 bytes",
      start_coded(&[sps, pps, &big_extension]),
      Wrote::Failed,
    ),
    ("no PPS", with(1, 0, 0), Wrote::Failed),
    ("no SPS", with(0, 2, 0), Wrote::Failed),
    (
      "an SPS of three bytes",
      start_coded(&[&[0x67, 0x64, 0x01], pps]),
      Wrote::Failed,
    ),
    (
      "an SPS of four bytes",
      start_coded(&[&[0x67, 0x64, 0x01, 0x1F], pps]),
      Wrote::Whole,
    ),
    (
      "an SPS's trailing zeros dropped",
      start_coded(&[&[0x67, 0x64, 0x01, 0x00, 0x00], pps]),
      Wrote::Failed,
    ),
  ] {
    assert_eq!(avcc(&config), wrote, "{name}");
  }
}

/// An HEVC NAL unit header: its type, its layer, a temporal id of zero.
fn hevc_header(kind: u8, layer: u8) -> [u8; 2] {
  ((u16::from(kind) << 9) | (u16::from(layer) << 3) | 1).to_be_bytes()
}

/// A general profile, tier and level: Main, level 3.1.
fn hevc_general_ptl(syntax: Syntax) -> Syntax {
  syntax
    .u(0, 2)
    .u(0, 1)
    .u(1, 5)
    .u(0x6000_0000, 32)
    .u(0x9000_0000_0000, 48)
    .u(93, 8)
}

/// An HEVC VPS `id` of one layer, or of two whose second, `alpha`, its
/// extension names an auxiliary alpha layer.
pub(super) fn hevc_vps(id: u8, alpha: Option<u8>) -> Vec<u8> {
  let syntax = Syntax::default()
    .u(u64::from(id), 4)
    .u(1, 1)
    .u(1, 1)
    .u(u64::from(alpha.is_some()), 6)
    .u(0, 3)
    .u(1, 1)
    .u(0xFFFF, 16);
  let syntax = hevc_general_ptl(syntax)
    .u(1, 1)
    .ue(4)
    .ue(0)
    .ue(0)
    .u(0, 6)
    .ue(0)
    .u(0, 1);
  let syntax = match alpha {
    None => syntax.u(0, 1),
    // The extension: the second layer's level, no splitting, the
    // auxiliary dimension alone, of one bit, its layer id given, alpha.
    Some(layer) => syntax
      .u(1, 1)
      .aligned()
      .u(93, 8)
      .u(0, 1)
      .u(0x1000, 16)
      .u(0, 3)
      .u(1, 1)
      .u(u64::from(layer), 6)
      .u(1, 1),
  };
  escaped(&hevc_header(32, 0), &syntax.rbsp())
}

/// An HEVC SPS of the base layer, or of `layer` as its VPS `vps`'s
/// multilayer extension, of `short_term` short-term reference picture
/// sets and `long_term` long-term reference pictures where any.
pub(super) fn hevc_sps(layer: u8, vps: u8, short_term: u32, long_term: Option<u32>) -> Vec<u8> {
  let mut syntax = Syntax::default().u(u64::from(vps), 4);
  if layer == 0 {
    syntax = hevc_general_ptl(syntax.u(0, 3).u(1, 1))
      .ue(0)
      .ue(1)
      .ue(64)
      .ue(64)
      .u(0, 1)
      .ue(0)
      .ue(0);
  } else {
    syntax = syntax.u(7, 3).ue(1).u(0, 1);
  }
  syntax = syntax.ue(4);
  if layer == 0 {
    syntax = syntax.u(1, 1).ue(4).ue(0).ue(0);
  }
  syntax = syntax
    .ue(0)
    .ue(1)
    .ue(0)
    .ue(1)
    .ue(0)
    .ue(0)
    .u(0, 4)
    .ue(short_term);
  for index in 0..short_term {
    if index > 0 {
      syntax = syntax.u(0, 1);
    }
    syntax = syntax.ue(1).ue(0).ue(0).u(1, 1);
  }
  syntax = match long_term {
    None => syntax.u(0, 1),
    Some(count) => {
      let mut syntax = syntax.u(1, 1).ue(count);
      for _ in 0..count {
        syntax = syntax.u(0, 8).u(1, 1);
      }
      syntax
    }
  };
  escaped(&hevc_header(33, layer), &syntax.u(0, 4).rbsp())
}

/// An HEVC PPS.
pub(super) fn hevc_pps() -> Vec<u8> {
  let syntax = Syntax::default()
    .ue(0)
    .ue(0)
    .u(0, 7)
    .ue(0)
    .ue(0)
    .se(0)
    .u(0, 3)
    .se(0)
    .se(0)
    .u(0, 6)
    .u(0, 4);
  escaped(&hevc_header(34, 0), &syntax.rbsp())
}

/// An `hvcC` of `arrays`, each its NAL unit type and units.
fn hvcc_record(arrays: &[(u8, Vec<Vec<u8>>)]) -> Vec<u8> {
  let mut record = vec![
    1, 0x01, 0x60, 0, 0, 0, 0x90, 0, 0, 0, 0, 0, 93, 0xF0, 0x00, 0xFC, 0xFD, 0xF8, 0xF8, 0x00,
    0x00, 0x0F,
  ];
  record.push(u8::try_from(arrays.len()).expect("arrays"));
  for (kind, units) in arrays {
    record.push(0x80 | kind);
    record.extend_from_slice(&u16::try_from(units.len()).expect("count").to_be_bytes());
    for unit in units {
      record.extend_from_slice(&u16::try_from(unit.len()).expect("length").to_be_bytes());
      record.extend_from_slice(unit);
    }
  }
  record
}

#[test]
fn hevcs_configuration_is_judged_as_ff_isom_write_hvcc_writes_it() {
  use records::{Wrote, hvcc};
  let (vps, sps, pps) = (hevc_vps(0, None), hevc_sps(0, 0, 1, None), hevc_pps());
  let sei = |len: usize| sized(&hevc_header(39, 0), len);
  let record = |vps_n: usize, sps_n: usize, pps_n: usize| {
    hvcc_record(&[
      (32, vec![vps.clone(); vps_n]),
      (33, vec![sps.clone(); sps_n]),
      (34, vec![pps.clone(); pps_n]),
    ])
  };
  let whole = record(1, 1, 1);
  let annex = |units: &[&[u8]]| start_coded(units);
  let base = annex(&[&vps, &sps, &pps]);
  let alpha_vps = hevc_vps(0, Some(1));
  let layered = hvcc_record(&[
    (32, vec![vps.clone()]),
    (
      33,
      [vec![sps.clone(); 16], vec![hevc_sps(1, 0, 0, None)]].concat(),
    ),
    (34, vec![pps.clone()]),
  ]);
  let seis = hvcc_record(&[(39, vec![Vec::new(); 65_535]), (39, vec![Vec::new()])]);
  #[rustfmt::skip]
  let cases: Vec<(&str, Vec<u8>, bool, Wrote)> = vec![
    ("five bytes", vec![1, 0, 0, 0, 0], false, Wrote::Failed),
    ("five bytes of a start code", vec![0, 0, 0, 1, 0x40], false, Wrote::Failed),
    ("a record", whole.clone(), true, Wrote::Whole),
    ("a record of 22 bytes", whole[..22].to_vec(), false, Wrote::Failed),
    ("a record whose unit runs past it", whole[..whole.len() - 1].to_vec(), false, Wrote::Corrupt),
    ("a record of no VPS, incomplete", record(0, 1, 1), false, Wrote::Whole),
    ("a record of no VPS, complete", record(0, 1, 1), true, Wrote::Failed),
    ("16 SPSs, complete", record(1, 16, 1), true, Wrote::Whole),
    ("17 SPSs, complete", record(1, 17, 1), true, Wrote::Failed),
    ("64 PPSs, complete", record(1, 1, 64), true, Wrote::Whole),
    ("65 PPSs, complete", record(1, 1, 65), true, Wrote::Failed),
    ("17 VPSs, complete", record(17, 1, 1), true, Wrote::Failed),
    ("no PPS, complete", record(1, 1, 0), true, Wrote::Failed),
    ("a layer's SPS beside 16, complete", layered, true, Wrote::Whole),
    ("65 536 SEIs over two arrays", seis, false, Wrote::Failed),
    ("of neither form", [&[2, 0, 0, 1][..], &vps].concat(), false, Wrote::Failed),
    ("Annex B", base.clone(), true, Wrote::Whole),
    (
      "an SPS of 31 long-term pictures",
      annex(&[&vps, &hevc_sps(0, 0, 1, Some(31)), &pps]), true, Wrote::Whole,
    ),
    (
      "an SPS of 32 long-term pictures",
      annex(&[&vps, &hevc_sps(0, 0, 1, Some(32)), &pps]), false, Wrote::Failed,
    ),
    (
      "an SPS of 65 short-term sets, the trust model's",
      annex(&[&vps, &hevc_sps(0, 0, 65, None), &pps]), false, Wrote::Whole,
    ),
    (
      "a layer's SPS no alpha names",
      annex(&[&vps, &sps, &hevc_sps(1, 0, 0, Some(32)), &pps]), true, Wrote::Whole,
    ),
    (
      "the alpha layer's SPS of 32 long-term pictures",
      annex(&[&alpha_vps, &sps, &hevc_sps(1, 0, 0, Some(32)), &pps]), true, Wrote::Failed,
    ),
    (
      "the alpha layer's SPS of 31",
      annex(&[&alpha_vps, &sps, &hevc_sps(1, 0, 0, Some(31)), &pps]), true, Wrote::Whole,
    ),
    (
      "the alpha layer's SPS of a VPS the record holds not",
      annex(&[&alpha_vps, &sps, &hevc_sps(1, 1, 0, None), &pps]), true, Wrote::Failed,
    ),
    ("an SEI of 65 535 bytes", annex(&[&vps, &sps, &pps, &sei(65_535)]), true, Wrote::Whole),
    ("an SEI of 65 536 bytes", annex(&[&vps, &sps, &pps, &sei(65_536)]), true, Wrote::Corrupt),
  ];
  for (name, config, complete, wrote) in cases {
    assert_eq!(hvcc(&config, complete), wrote, "{name}");
  }
  // What `init_get_bits8` takes: a record, and a unit's RBSP — of a layer
  // the record skips, which no other condition reaches.
  let mut record = vec![0_u8; records::GET_BITS_BYTES_MAX + 1];
  record[0] = 1;
  assert_eq!(
    hvcc(&record, false),
    Wrote::Failed,
    "a record past the reader"
  );
  record.pop();
  assert_eq!(
    hvcc(&record, false),
    Wrote::Whole,
    "a record of what the reader takes"
  );
  drop(record);
  let layered = |len: usize| {
    let mut config = start_coded(&[&vps, &sps, &pps]);
    config.extend_from_slice(&[0, 0, 0, 1]);
    config.extend_from_slice(&hevc_header(39, 1));
    config.resize(config.len() + len - 2, 0x11);
    config
  };
  assert_eq!(
    hvcc(&layered(records::GET_BITS_BYTES_MAX + 1), false),
    Wrote::Failed,
    "a skipped layer's unit past the reader"
  );
  assert_eq!(
    hvcc(&layered(records::GET_BITS_BYTES_MAX), false),
    Wrote::Whole,
    "a skipped layer's unit the reader takes"
  );
}

/// **A record this muxer makes is judged as its writer writes a record**
/// ([`records::Writer::writes_made`]; findit-studio/mediaio#94): `hvcC`'s
/// of the Annex B the record is made of, its units walked and none parsed
/// (`hevc.c` 917–919) — an SPS of 32 long-term reference pictures written
/// whole, which the Annex B road refuses (`hevc.c` 749–751) — complete
/// arrays judged by their counts (1087–1093), and a record under 23 bytes
/// or past `init_get_bits8` refused (1303–1312); `avcC`'s and `vvcC`'s
/// written as they are, of more than 6 bytes and of 6 or more (`avc.c`
/// 40–47; `vvc.c` 886–892).
#[test]
fn a_record_this_muxer_makes_is_judged_as_its_writer_writes_a_record() {
  use records::{GET_BITS_BYTES_MAX, Writer, Wrote, hvcc};
  let (vps, sps, pps) = (hevc_vps(0, None), hevc_sps(0, 0, 1, None), hevc_pps());
  let writer = |complete| Writer::Hvcc {
    complete,
    lhvc: false,
  };
  let made = |config: &[u8], complete: bool| {
    let record = super::nal::Form::Hvcc { complete }
      .record(config)
      .expect("a record");
    writer(complete).writes_made(config, record.len())
  };
  let long_term = start_coded(&[&vps, &hevc_sps(0, 0, 1, Some(32)), &pps]);
  assert_eq!(
    hvcc(&long_term, false),
    Wrote::Failed,
    "the premise: the Annex B road refuses 32 long-term pictures"
  );
  assert_eq!(
    made(&long_term, false),
    Wrote::Whole,
    "32 long-term pictures"
  );
  assert_eq!(
    made(&long_term, true),
    Wrote::Whole,
    "32 long-term pictures, complete"
  );
  let base = start_coded(&[&vps, &sps, &pps]);
  let len = super::nal::Form::Hvcc { complete: false }
    .record(&base)
    .expect("a record")
    .len();
  let of_no_vps = start_coded(&[&sps, &pps]);
  let seventeen = start_coded(&[&[&vps[..]][..], &[&sps[..]; 17], &[&pps[..]]].concat());
  #[rustfmt::skip]
  let cases: Vec<(&str, Writer, &[u8], usize, Wrote)> = vec![
    ("the record", writer(true), &base, len, Wrote::Whole),
    ("of no VPS, complete", writer(true), &of_no_vps, len, Wrote::Failed),
    ("of no VPS, incomplete", writer(false), &of_no_vps, len, Wrote::Whole),
    ("17 SPSs, complete", writer(true), &seventeen, len, Wrote::Failed),
    ("of 22 bytes", writer(false), &base, 22, Wrote::Failed),
    ("of 23 bytes", writer(false), &base, 23, Wrote::Whole),
    ("past the reader", writer(false), &base, GET_BITS_BYTES_MAX + 1, Wrote::Failed),
    ("of what the reader takes", writer(false), &base, GET_BITS_BYTES_MAX, Wrote::Whole),
    ("an avcC of 6 bytes", Writer::Avcc, &[], 6, Wrote::Failed),
    ("an avcC of 7 bytes", Writer::Avcc, &[], 7, Wrote::Whole),
    ("a vvcC of 5 bytes", Writer::Vvcc, &[], 5, Wrote::Failed),
    ("a vvcC of 6 bytes", Writer::Vvcc, &[], 6, Wrote::Whole),
  ];
  for (name, writer, config, len, wrote) in cases {
    assert_eq!(writer.writes_made(config, len), wrote, "{name}");
  }
}

/// A VVC NAL unit of `kind`, of a byte past its header.
pub(super) fn vvc_unit(kind: u8) -> Vec<u8> {
  vec![0x00, (kind << 3) | 1, 0x80]
}

#[test]
fn vvcs_configuration_is_judged_as_ff_isom_write_vvcc_writes_it() {
  use records::{Wrote, vvcc};
  let (vps, sps, pps, sei) = (vvc_unit(14), vvc_unit(15), vvc_unit(16), vvc_unit(23));
  let with = |vps_n: usize, sps_n: usize, pps_n: usize| {
    let mut units = copies(&vps, vps_n);
    units.extend(copies(&sps, sps_n));
    units.extend(copies(&pps, pps_n));
    start_coded(&units)
  };
  let big = sized(&[0x00, (23 << 3) | 1], 65_536);
  let largest = sized(&[0x00, (23 << 3) | 1], 65_535);
  #[rustfmt::skip]
  let cases: Vec<(&str, Vec<u8>, Wrote)> = vec![
    ("five bytes", vec![0xFF, 0, 0, 0, 0], Wrote::Failed),
    ("a record", vec![0xFF, 0, 0, 0, 0, 0], Wrote::Whole),
    ("of neither form", vec![0x02, 0, 0, 1, 0, 0x79], Wrote::Failed),
    ("an SPS and a PPS", with(0, 1, 1), Wrote::Whole),
    ("no SPS", with(1, 0, 1), Wrote::Failed),
    ("no PPS", with(1, 1, 0), Wrote::Failed),
    ("16 VPSs", with(16, 1, 1), Wrote::Whole),
    ("17 VPSs", with(17, 1, 1), Wrote::Failed),
    ("16 SPSs", with(0, 16, 1), Wrote::Whole),
    ("17 SPSs", with(0, 17, 1), Wrote::Failed),
    ("64 PPSs", with(0, 1, 64), Wrote::Whole),
    ("65 PPSs", with(0, 1, 65), Wrote::Failed),
    ("an SEI of 65 535 bytes", start_coded(&[&sps, &pps, &largest]), Wrote::Whole),
    ("an SEI of 65 536 bytes", start_coded(&[&sps, &pps, &big]), Wrote::Corrupt),
    (
      "65 535 SEIs",
      start_coded(&[&[&sps[..], &pps[..]][..], &copies(&sei, 65_535)].concat()),
      Wrote::Whole,
    ),
    (
      "65 536 SEIs",
      start_coded(&[&[&sps[..], &pps[..]][..], &copies(&sei, 65_536)].concat()),
      Wrote::Corrupt,
    ),
  ];
  for (name, config, wrote) in cases {
    assert_eq!(vvcc(&config), wrote, "{name}");
  }
  // An SEI past what `init_get_bits8` takes: refused, before its length is
  // cut.
  let mut config = start_coded(&[&sps, &pps]);
  config.extend_from_slice(&[0, 0, 0, 1, 0x00, (23 << 3) | 1]);
  config.resize(config.len() + records::GET_BITS_BYTES_MAX - 1, 0x11);
  assert_eq!(vvcc(&config), Wrote::Failed, "an SEI past the reader");
}

/// EVC units, each behind its 4-byte length.
pub(super) fn length_prefixed_units(units: &[&[u8]]) -> Vec<u8> {
  units
    .iter()
    .flat_map(|unit| {
      [
        &u32::try_from(unit.len()).expect("length").to_be_bytes()[..],
        unit,
      ]
      .concat()
    })
    .collect()
}

/// An EVC NAL unit header of `kind`.
pub(super) fn evc_header(kind: u8) -> [u8; 2] {
  [(kind + 1) << 1, 0]
}

/// An EVC SPS `id` of `chroma` and bit depths `luma` and `chroma_depth`
/// less eight.
pub(super) fn evc_sps(id: u32, chroma: u32, luma: u32, chroma_depth: u32) -> Vec<u8> {
  let syntax = Syntax::default()
    .ue(id)
    .u(1, 8)
    .u(51, 8)
    .u(0, 32)
    .u(0, 32)
    .ue(chroma)
    .ue(64)
    .ue(64)
    .ue(luma)
    .ue(chroma_depth)
    .u(0, 1);
  [&evc_header(24)[..], &syntax.rbsp()].concat()
}

#[test]
fn evcs_configuration_is_judged_as_ff_isom_write_evcc_writes_it() {
  use records::{Wrote, evcc};
  let sps = evc_sps(0, 1, 2, 2);
  let pps = [&evc_header(25)[..], &[0x80]].concat();
  let sei = [&evc_header(28)[..], &[0x80]].concat();
  let units = |units: &[&[u8]]| length_prefixed_units(units);
  let big = sized(&evc_header(28), 65_536);
  #[rustfmt::skip]
  let cases: Vec<(&str, Vec<u8>, Wrote)> = vec![
    ("seven bytes", vec![0, 0, 0, 3, 0x32, 0, 0x80], Wrote::Failed),
    ("a record", vec![1, 1, 51, 0, 0, 0, 0, 0], Wrote::Whole),
    ("an SPS and a PPS", units(&[&sps, &pps]), Wrote::Whole),
    ("no SPS", units(&[&pps, &pps]), Wrote::Failed),
    ("16 SPSs", units(&copies(&sps, 16)), Wrote::Whole),
    ("17 SPSs", units(&copies(&sps, 17)), Wrote::Failed),
    ("a bit depth of 14", units(&[&evc_sps(0, 1, 6, 6), &pps]), Wrote::Whole),
    ("a luma bit depth of 15", units(&[&evc_sps(0, 1, 7, 6), &pps]), Wrote::Failed),
    ("a chroma bit depth of 15", units(&[&evc_sps(0, 1, 6, 7), &pps]), Wrote::Failed),
    ("a bit depth held in 8 bits", units(&[&evc_sps(0, 1, 262, 6), &pps]), Wrote::Whole),
    ("an id past 15, the trust model's", units(&[&evc_sps(16, 1, 7, 7), &pps]), Wrote::Whole),
    ("a chroma format past 3, the trust model's", units(&[&evc_sps(0, 4, 7, 7), &pps]), Wrote::Whole),
    ("an SPS of a byte", units(&[&sps, &[0x32], &pps]), Wrote::Failed),
    ("a unit's header past what is left", units(&[&sps, &[0x34]]), Wrote::Failed),
    ("a unit of the forbidden bit", units(&[&sps, &[0xB2, 0x00]]), Wrote::Failed),
    ("a unit of no type", units(&[&sps, &[0x00, 0x00]]), Wrote::Failed),
    ("a unit past what is left, the walk stopped", [units(&[&sps]), vec![0, 0, 0, 9, 0x50, 0]].concat(), Wrote::Whole),
    ("an SEI of 65 536 bytes", units(&[&sps, &big]), Wrote::Corrupt),
    ("65 535 SEIs", units(&[&[&sps[..]][..], &copies(&sei, 65_535)].concat()), Wrote::Whole),
    ("65 536 SEIs", units(&[&[&sps[..]][..], &copies(&sei, 65_536)].concat()), Wrote::Corrupt),
  ];
  for (name, config, wrote) in cases {
    assert_eq!(evcc(&config), wrote, "{name}");
  }
}

/// An LCEVC unit of `kind` — 29 IDR, 28 non-IDR — of `blocks`, each a
/// payload's size type and type byte, then its bytes, and its stop byte.
fn lcevc_unit_of(kind: u8, blocks: &[&[u8]]) -> Vec<u8> {
  let mut unit = vec![0x40 | (kind << 1) | 1, 0xFF];
  for block in blocks {
    unit.extend_from_slice(block);
  }
  unit.push(0x80);
  unit
}

#[test]
fn lcevcs_configuration_is_judged_as_ff_isom_write_lvcc_writes_it() {
  use records::{Wrote, lvcc};
  // A sequence configuration of a byte; a global configuration of two, of
  // resolution type 17 — 1280 × 720 — or another.
  let sequence: &[u8] = &[0x20, 0x11];
  let global = |resolution: u8| vec![0x41, resolution << 1, 0x40];
  let idr = lcevc_unit_of(29, &[sequence, &global(17)]);
  let annex = |units: &[&[u8]]| start_coded(units);
  let info = |len: usize| {
    let mut block = vec![0xE5];
    let mut size = Vec::new();
    let mut left = len;
    loop {
      size.insert(0, u8::try_from(left & 0x7F).expect("seven bits"));
      left >>= 7;
      if left == 0 {
        break;
      }
    }
    let last = size.len() - 1;
    for byte in &mut size[..last] {
      *byte |= 0x80;
    }
    block.extend(size);
    block.resize(block.len() + len, 0x11);
    block
  };
  #[rustfmt::skip]
  let cases: Vec<(&str, Vec<u8>, Wrote)> = vec![
    ("six bytes", vec![0, 0, 0, 1, 0x7B, 0xFF], Wrote::Failed),
    ("an lvcC of six bytes", vec![1, 0, 0, 0, 0, 0], Wrote::Failed),
    ("an lvcC record", vec![1, 0, 0, 0, 0, 0, 0], Wrote::Whole),
    ("an IDR unit", annex(&[&idr]), Wrote::Whole),
    ("a non-IDR unit", annex(&[&lcevc_unit_of(28, &[sequence, &global(17)])]), Wrote::Whole),
    ("no IDR or non-IDR unit", annex(&[&lcevc_unit_of(1, &[sequence])]), Wrote::Failed),
    ("a unit of no global configuration", annex(&[&lcevc_unit_of(29, &[sequence])]), Wrote::Failed),
    ("a unit of no sequence configuration", annex(&[&lcevc_unit_of(29, &[&global(17)])]), Wrote::Failed),
    (
      "a global configuration of a reserved resolution, the trust model's",
      annex(&[&lcevc_unit_of(29, &[sequence, &global(50)])]), Wrote::Whole,
    ),
    ("a reserved size type, the trust model's", annex(&[&lcevc_unit_of(29, &[&[0xC0, 0, 0]])]), Wrote::Whole),
    // Written: 3 bytes, the sequence block's 2, the global block's 3, and
    // the information block's type byte, its 3 size bytes and payload.
    (
      "a unit of 65 535 bytes written",
      annex(&[&lcevc_unit_of(29, &[sequence, &info(65_535 - 3 - 2 - 3 - 4), &global(17)])]),
      Wrote::Whole,
    ),
    (
      "a unit of 65 536 bytes written",
      annex(&[&lcevc_unit_of(29, &[sequence, &info(65_536 - 3 - 2 - 3 - 4), &global(17)])]),
      Wrote::Corrupt,
    ),
  ];
  for (name, config, wrote) in cases {
    assert_eq!(lvcc(&config), wrote, "{name}");
  }
  // A unit of more bits than `init_get_bits` takes: the split refuses.
  let mut config = annex(&[&idr]);
  config.extend_from_slice(&[0, 0, 0, 1, 0x40 | (1 << 1) | 1, 0xFF]);
  config.resize(config.len() + records::GET_BITS_BYTES_MAX, 0x11);
  config.push(0x80);
  assert_eq!(lvcc(&config), Wrote::Failed, "a unit past the reader");
}

#[test]
fn vp9s_vpcc_is_judged_as_ff_isom_write_vpcc_writes_it() {
  use ffmpeg_next::ffi::AVPixelFormat as P;
  use records::{GET_BITS_BYTES_MAX, Wrote, vpcc};
  const UNKNOWN: i32 = -99;
  let past = GET_BITS_BYTES_MAX + 1;
  for (name, (len, format, profile), wrote) in [
    ("4:2:0", (0, P::AV_PIX_FMT_YUV420P as i32, 0), Wrote::Whole),
    ("4:2:2", (0, P::AV_PIX_FMT_YUV422P as i32, 1), Wrote::Whole),
    ("4:4:4", (0, P::AV_PIX_FMT_YUV444P as i32, 1), Wrote::Whole),
    ("RGB", (0, P::AV_PIX_FMT_GBRP as i32, 1), Wrote::Whole),
    ("4:4:0", (0, P::AV_PIX_FMT_YUV440P as i32, 1), Wrote::Failed),
    (
      "no format",
      (0, P::AV_PIX_FMT_NONE as i32, 0),
      Wrote::Failed,
    ),
    ("a format past the table", (0, i32::MAX, 0), Wrote::Failed),
    (
      "an unknown profile's configuration read whole",
      (GET_BITS_BYTES_MAX, P::AV_PIX_FMT_YUV420P as i32, UNKNOWN),
      Wrote::Whole,
    ),
    (
      "an unknown profile's configuration past the reader",
      (past, P::AV_PIX_FMT_YUV420P as i32, UNKNOWN),
      Wrote::Failed,
    ),
    (
      "a known profile's configuration not read",
      (past, P::AV_PIX_FMT_YUV420P as i32, 0),
      Wrote::Whole,
    ),
    (
      "a format of no depth's configuration past the reader",
      (past, P::AV_PIX_FMT_VIDEOTOOLBOX as i32, 0),
      Wrote::Failed,
    ),
  ] {
    assert_eq!(vpcc(len, format, profile), wrote, "{name}");
  }
}

#[test]
fn avs3s_and_vc1s_configurations_are_judged_as_mp4_writes_them() {
  use records::{Wrote, av3c, dvc1};
  let mut long = vec![0_u8; 65_536];
  long[0] = 0;
  for (name, config, wrote) in [
    ("three bytes", vec![1, 0, 0], Wrote::Failed),
    ("a record", [&[1][..], &[0; 70_000]].concat(), Wrote::Whole),
    (
      "a sequence header of 65 535 bytes",
      long[..65_535].to_vec(),
      Wrote::Whole,
    ),
    (
      "a sequence header of 65 536 bytes",
      long.clone(),
      Wrote::Corrupt,
    ),
  ] {
    assert_eq!(av3c(&config), wrote, "AVS3: {name}");
  }
  let header = |profile: u8| vec![0, 0, 1, 0x0F, profile << 6 | 0x08, 0x0A];
  let entry: &[u8] = &[0, 0, 1, 0x0E, 0x48, 0x80];
  for (name, config, wrote) in [
    (
      "a simple profile's STRUCT_C",
      vec![0x4E, 0x09, 0x30, 0x01],
      Wrote::Failed,
    ),
    ("an advanced sequence header", header(3), Wrote::Whole),
    (
      "an advanced sequence header and an entry point",
      [&header(3)[..], entry].concat(),
      Wrote::Whole,
    ),
    ("an entry point alone", entry.to_vec(), Wrote::Failed),
    (
      "a byte before the sequence header",
      [&[0x2B][..], &header(3)].concat(),
      Wrote::Whole,
    ),
    (
      "a sequence header of no byte",
      vec![0x2B, 0, 0, 1, 0x0F],
      Wrote::Failed,
    ),
    (
      "a sequence header cut by the next marker",
      [&[0, 0, 1, 0x0F][..], entry].concat(),
      Wrote::Failed,
    ),
    (
      "a main profile's sequence header, the trust model's",
      header(1),
      Wrote::Whole,
    ),
  ] {
    assert_eq!(dvc1(&config), wrote, "VC-1: {name}");
  }
}

#[test]
fn flvs_filter_makes_h26x_configurations_as_extract_extradata_makes_them() {
  use records::Units;
  let extracted_bytes = |units, bytes: &[u8]| {
    records::h2645_extracted(units, bytes, records::SplitLimits::SMALL_PADDING)
      .map(|made| made.map(records::Extracted::bytes))
  };
  let sps: &[u8] = &[0x67, 0x64, 0x00, 0x1F, 0xAC, 0xD9, 0x40];
  let pps: &[u8] = &[0x68, 0xEB, 0xE3, 0xCB, 0x22, 0xC0];
  let idr: &[u8] = &[0x65, 0x88, 0x84, 0x21];
  let packet = |units: &[&[u8]]| start_coded(units);
  // Each unit to the next start code, a 4-byte one's leading zero its own,
  // behind a 4-byte start code of its own.
  let made = |units: &[&[u8]]| -> Vec<u8> {
    units
      .iter()
      .flat_map(|unit| [&[0_u8, 0, 0, 1][..], unit, &[0]].concat())
      .collect()
  };
  assert_eq!(
    extracted_bytes(Units::H264, &packet(&[sps, pps, idr])),
    Ok(Some(made(&[sps, pps]))),
    "its parameter sets, each behind a 4-byte start code"
  );
  assert_eq!(
    extracted_bytes(Units::H264, &packet(&[sps, idr])),
    Ok(Some(made(&[sps]))),
    "an SPS alone"
  );
  assert_eq!(
    extracted_bytes(Units::H264, &packet(&[pps, idr])),
    Ok(None),
    "no SPS"
  );
  assert_eq!(
    extracted_bytes(Units::H264, &[0, 0, 0, 5, 0x65, 0x88, 0x84, 0x21, 0x10]),
    Err(records::SplitError::Units),
    "length-prefixed: no start code"
  );
  assert_eq!(
    extracted_bytes(Units::H264, &[0x65, 0x88, 0x84]),
    Ok(None),
    "three bytes"
  );
  assert_eq!(
    extracted_bytes(Units::H264, &packet(&[&[0x80, 0x01]])),
    Ok(None),
    "its one unit's header of the forbidden bit, too little after it to search"
  );
  assert_eq!(
    extracted_bytes(
      Units::H264,
      &[
        0, 0, 1, 0x80, 0x01, 0, 0, 3, 1, 0, 0, 2, 0x11, 0x11, 0x11, 0x11
      ]
    ),
    Err(records::SplitError::Units),
    "a unit an escape and `00 00 02` end, its header refused, then a search reaching the end"
  );
  assert_eq!(
    extracted_bytes(
      Units::H264,
      &[&[0, 0, 1][..], sps, &[0, 0, 1], pps, &[0, 0, 1], idr].concat()
    ),
    Ok(Some(packet(&[sps, pps]))),
    "3-byte start codes"
  );
  let (vps, hsps, hpps) = (hevc_vps(0, None), hevc_sps(0, 0, 1, None), hevc_pps());
  let slice = escaped(&hevc_header(19, 0), &[0xAF, 0x88]);
  assert_eq!(
    extracted_bytes(Units::Hevc, &packet(&[&vps, &hsps, &hpps, &slice])),
    Ok(Some(made(&[&vps, &hsps, &hpps]))),
  );
  assert_eq!(
    extracted_bytes(Units::Hevc, &packet(&[&hsps, &hpps, &slice])),
    Ok(None),
    "HEVC of no VPS"
  );
  let (vsps, vpps) = (vvc_unit(15), vvc_unit(16));
  assert_eq!(
    extracted_bytes(Units::Vvc, &packet(&[&vsps, &vpps, &vvc_unit(8)])),
    Ok(Some(made(&[&vsps, &vpps]))),
  );
}

/// **A track's channel layout reads back as each container writes it and
/// each decoder reads it** (table E, R10's L1): RIFF's extensible form
/// alone carries a mask, and that only below `0x40000`; Matroska and MP4
/// of no layout box write the count alone; FLAC's comment carries
/// what its own order does not name, and its decoder fills its own order
/// in where the container states none; FLV's multichannel configuration
/// drops the channels it has no bit or id for; a decoder of its own layout
/// keeps the declared one, a custom channel's name aside.
#[test]
fn channel_layouts_read_back_as_each_container_and_decoder_reads_them() {
  use AVChannelOrder as Order;
  use ffmpeg_next::ffi::AVCodecID as Id;
  const LFE2: u64 = 1 << 35;
  const WIDE_LEFT: i32 = 31;
  fn native(mask: u64) -> LayoutView<'static> {
    LayoutView {
      order: Order::AV_CHANNEL_ORDER_NATIVE as i32,
      channels: mask.count_ones() as i32,
      mask,
      map: &[],
    }
  }
  fn unordered(channels: i32) -> LayoutView<'static> {
    LayoutView {
      order: Order::AV_CHANNEL_ORDER_UNSPEC as i32,
      channels,
      mask: 0,
      map: &[],
    }
  }
  fn custom(map: &[CustomChannel]) -> LayoutView<'_> {
    LayoutView {
      order: Order::AV_CHANNEL_ORDER_CUSTOM as i32,
      channels: map.len() as i32,
      mask: 0,
      map,
    }
  }
  let id = |id: Id| CodecId::from_raw(id as i32);
  let unnamed = |channel: i32| CustomChannel::new(channel, [0; 16]);
  let reversed = [unnamed(1), unnamed(0)];
  let wide = [unnamed(1), unnamed(0), unnamed(WIDE_LEFT)];
  let mut left = [0; 16];
  left[..4].copy_from_slice(b"left");
  let named = [CustomChannel::new(0, left), unnamed(1)];
  // First-order ambisonics: four channels, no others.
  let ambisonic = LayoutView {
    order: Order::AV_CHANNEL_ORDER_AMBISONIC as i32,
    channels: 4,
    mask: 0,
    map: &[],
  };
  let at = |codec: CodecId, tag: u32, rate: i32| AudioStream { codec, tag, rate };
  let pcm = at(CodecId::PCM_S16LE, 1, 48_000);
  let flac = at(CodecId::FLAC, 0xF1AC, 48_000);
  let wav = Audited::Wav { w64: false };
  let mp4 = Audited::Mov(MovMode::Mp4);
  let alone = |channels: i32| LayoutReadBack::Unordered { channels };
  let mask = |mask: u64| LayoutReadBack::Native { mask };
  let order = |channels: &[i32]| LayoutReadBack::Custom {
    channels: channels.to_vec(),
  };
  // A codec this build has no decoder for keeps the container's.
  let mpegh = id(Id::AV_CODEC_ID_MPEGH_3D_AUDIO);
  let mpegh_back = if mediaio_ffmpeg::ffi::find_decoder_raw(mpegh.raw()).is_none() {
    alone(6)
  } else {
    mask(0x60F)
  };
  let unknown = AVChannel::AV_CHAN_UNKNOWN as i32;
  for (what, audited, stream, layout, back) in [
    ("WAV PCM mono", wav, pcm, native(0x4), alone(1)),
    ("WAV PCM stereo", wav, pcm, native(0x3), alone(2)),
    ("WAV PCM 2.1", wav, pcm, native(0xB), mask(0xB)),
    (
      "WAV PCM past 0x40000",
      wav,
      pcm,
      native(0x3 | LFE2),
      alone(3),
    ),
    ("WAV PCM custom", wav, pcm, custom(&reversed), alone(2)),
    ("WAV PCM unordered", wav, pcm, unordered(2), alone(2)),
    (
      "WAV PCM at 96 kHz",
      wav,
      at(CodecId::PCM_S16LE, 1, 96_000),
      native(0x3),
      mask(0x3),
    ),
    (
      "WAV PCM of 24 bits",
      wav,
      at(CodecId::PCM_S24LE, 1, 48_000),
      native(0x3),
      mask(0x3),
    ),
    (
      "WAV float",
      wav,
      at(CodecId::PCM_F32LE, 3, 48_000),
      native(0x3),
      alone(2),
    ),
    ("WAV ambisonic", wav, pcm, ambisonic, alone(4)),
    (
      "WAV WMA",
      wav,
      at(id(Id::AV_CODEC_ID_WMAV2), 0x161, 48_000),
      native(0x3),
      alone(2),
    ),
    (
      "WAV ADPCM",
      wav,
      at(id(Id::AV_CODEC_ID_ADPCM_MS), 2, 48_000),
      native(0x3),
      alone(2),
    ),
    (
      "WAV G.726, mono of its own",
      wav,
      at(id(Id::AV_CODEC_ID_ADPCM_G726), 0x45, 8_000),
      native(0x4),
      mask(0x4),
    ),
    (
      "WAV MP3, of its own",
      wav,
      at(CodecId::MP3, 0x55, 48_000),
      native(0x3),
      mask(0x3),
    ),
    ("WAV FLAC stereo", wav, flac, native(0x3), mask(0x3)),
    (
      "WAV FLAC past 0x40000",
      wav,
      flac,
      native(0x3 | LFE2),
      mask(0x7),
    ),
    (
      "Matroska PCM",
      Audited::Matroska,
      pcm,
      native(0x3),
      alone(2),
    ),
    (
      "Matroska FLAC 2.1",
      Audited::Matroska,
      flac,
      native(0xB),
      mask(0xB),
    ),
    (
      "Matroska FLAC stereo",
      Audited::Matroska,
      flac,
      native(0x3),
      mask(0x3),
    ),
    (
      "Matroska FLAC past 0x3FFFF",
      Audited::Matroska,
      flac,
      native(0x3 | LFE2),
      mask(0x7),
    ),
    ("MP4 PCM mono", mp4, pcm, native(0x4), alone(1)),
    ("MP4 PCM stereo", mp4, pcm, native(0x3), mask(0x3)),
    (
      "MP4 PCM custom",
      mp4,
      pcm,
      custom(&reversed),
      order(&[1, 0]),
    ),
    ("MP4 PCM named", mp4, pcm, custom(&named), mask(0x3)),
    ("MP4 FLAC 2.1", mp4, flac, native(0xB), mask(0x7)),
    (
      "MP4 MPEG-H, of no decoder here",
      mp4,
      at(mpegh, 0, 48_000),
      native(0x60F),
      mpegh_back,
    ),
    (
      "FLV FLAC, a wide channel",
      Audited::Flv,
      flac,
      native(0x3 | 1 << WIDE_LEFT),
      mask(0x7),
    ),
    (
      "FLV FLAC custom, a wide channel",
      Audited::Flv,
      flac,
      custom(&wide),
      order(&[1, 0, unknown]),
    ),
    (
      "FLV FLAC custom",
      Audited::Flv,
      flac,
      custom(&reversed),
      order(&[1, 0]),
    ),
    (
      "FLV FLAC of LFE2",
      Audited::Flv,
      flac,
      native(0x3 | LFE2),
      mask(0x3 | LFE2),
    ),
    (
      "FLV FLAC unordered",
      Audited::Flv,
      flac,
      unordered(3),
      mask(0xB),
    ),
    ("FLV PCM stereo", Audited::Flv, pcm, native(0x3), mask(0x3)),
    ("FLAC 2.1", Audited::Flac, flac, native(0xB), mask(0xB)),
    (
      "FLAC past 0x3FFFF",
      Audited::Flac,
      flac,
      native(0x3 | LFE2),
      mask(0x7),
    ),
    (
      "Matroska AAC named, of its own",
      Audited::Matroska,
      at(CodecId::AAC, 0, 48_000),
      custom(&named),
      mask(0x3),
    ),
  ] {
    let read = layout_read_back(audited, stream, layout);
    assert_eq!(read, back, "{what}");
    let named = layout
      .map
      .iter()
      .any(|channel| channel.name_bytes()[0] != 0);
    assert_eq!(
      layout_kept(layout, &read),
      !named && LayoutReadBack::canonical(layout) == read,
      "{what}: kept"
    );
  }
}

/// An APV PBU of type `kind`: its header, a frame header of a 16 by 16
/// picture of 4:2:2, `depth_minus8`, the capture time distance `distance`,
/// its reserved bits `reserved`, and one tile (`cbs_apv_syntax_template.c`
/// 19–330).
fn apv_pbu(kind: u8, depth_minus8: u8, distance: u8, reserved: u8) -> Vec<u8> {
  let mut header = vec![33, 30, reserved & 0x1F];
  header.extend_from_slice(&[0, 0, 16, 0, 0, 16]);
  header.extend_from_slice(&[0x20 | depth_minus8, distance, 0, 0]);
  // Colour description and quantization matrix absent, then the tile info,
  // 16 by 8 macroblocks, and the last reserved byte, aligned.
  header.extend_from_slice(&[0x00, 0x00, 0x40, 0x00, 0x02, 0x00, 0x00]);
  let mut tile = Vec::new();
  tile.extend_from_slice(&20_u16.to_be_bytes());
  tile.extend_from_slice(&0_u16.to_be_bytes());
  for _ in 0..3 {
    tile.extend_from_slice(&1_u32.to_be_bytes());
  }
  tile.extend_from_slice(&[22, 22, 22, 0, 0, 0, 0]);
  let mut pbu = vec![kind, 0, 1, 0];
  pbu.extend_from_slice(&header);
  pbu.extend_from_slice(&(tile.len() as u32).to_be_bytes());
  pbu.extend_from_slice(&tile);
  pbu
}

/// An APV access unit of `pbus`, each behind its size.
fn apv_access_unit(pbus: &[Vec<u8>]) -> Vec<u8> {
  let mut au = b"aPv1".to_vec();
  for pbu in pbus {
    au.extend_from_slice(&(pbu.len() as u32).to_be_bytes());
    au.extend_from_slice(pbu);
  }
  au
}

/// R11, ruling 2: MP4's parse of an APV access unit for `apvC`
/// (`ff_isom_parse_apvc`, `apv.c` 253–318) — each frame's information with
/// its PBU type, in order; none of a packet of no signature, of a PBU
/// that does not split or of a reserved field set, which its parse
/// refuses; none past a frame of an odd bit depth, where it stops; a
/// metadata PBU's none.
#[test]
fn apv_frame_infos_follow_mp4s_parse_of_the_access_unit() {
  let infos = |au: &[u8]| -> Vec<(u8, u8)> {
    records::apv_frame_infos(au)
      .into_iter()
      .map(|(kind, info)| (kind, format!("{info:?}").len() as u8))
      .collect()
  };
  let kinds = |au: &[u8]| -> Vec<u8> {
    records::apv_frame_infos(au)
      .into_iter()
      .map(|(kind, _)| kind)
      .collect()
  };
  let primary = apv_pbu(1, 2, 3, 0);
  let alpha = apv_pbu(27, 2, 3, 0);
  let metadata = vec![66, 0, 1, 0, 0, 0, 0, 0];
  assert_eq!(kinds(&apv_access_unit(&[primary.clone()])), [1]);
  assert_eq!(
    kinds(&apv_access_unit(&[
      primary.clone(),
      metadata.clone(),
      alpha.clone()
    ])),
    [1, 27]
  );
  // No signature, a PBU short of 8 bytes, a PBU past what is left.
  let mut unsigned = apv_access_unit(&[primary.clone()]);
  unsigned[0] = b'b';
  assert!(infos(&unsigned).is_empty());
  assert!(kinds(&apv_access_unit(&[primary.clone(), vec![1, 0, 1]])).is_empty());
  let mut long = apv_access_unit(&[primary.clone()]);
  long[7] = long[7].wrapping_add(1);
  assert!(kinds(&long).is_empty());
  // A reserved field set, or 8 bits a sample, fails the parse of the unit.
  assert!(kinds(&apv_access_unit(&[primary.clone(), apv_pbu(2, 2, 3, 1)])).is_empty());
  assert!(kinds(&apv_access_unit(&[apv_pbu(1, 0, 3, 0)])).is_empty());
  // An odd bit depth stops the parse: the frames after it unrecorded.
  assert_eq!(
    kinds(&apv_access_unit(&[
      primary.clone(),
      apv_pbu(2, 3, 3, 0),
      alpha.clone()
    ])),
    [1]
  );
  // Two distances, two informations; the same twice, equal.
  let a: Vec<_> = records::apv_frame_infos(&apv_access_unit(&[apv_pbu(1, 2, 3, 0)])).collect();
  let b: Vec<_> = records::apv_frame_infos(&apv_access_unit(&[apv_pbu(1, 2, 4, 0)])).collect();
  let c: Vec<_> = records::apv_frame_infos(&apv_access_unit(&[apv_pbu(1, 2, 3, 0)])).collect();
  assert_ne!(a, b);
  assert_eq!(a, c);
}

/// The MOV family's table of a track's samples holds what its allocation
/// does (R12; [`super::PayloadRule::SampleTable`]): movenc grows it 1024
/// entries of `MOVIentry` at a time, refused past `INT_MAX` bytes, so that
/// its last growth lies within them and the next past — 29 826 048 entries
/// of 72 bytes, or 33 553 408 of 64, as the target's C layout makes it.
#[test]
fn movs_sample_table_holds_what_its_allocation_does() {
  let entry = core::mem::size_of::<super::MovEntry>() as u64;
  assert!(
    entry == 72 || entry == 64,
    "MOVIentry's layout, {entry} bytes"
  );
  let max = super::MOV_SAMPLES_MAX;
  assert_eq!(max % 1024, 0, "a whole growth");
  assert!(
    max * entry <= i32::MAX as u64,
    "the last growth within INT_MAX"
  );
  assert!((max + 1024) * entry > i32::MAX as u64, "the next past it");
  assert_eq!(max, if entry == 72 { 29_826_048 } else { 33_553_408 });
}

/// The movie `udta` of two covers at the default packet budget passes the
/// dynamic buffer movenc makes it in, and one cover filling its bound to
/// the byte — `INT_MAX` less its header, R15 — comes to it exactly (R14b,
/// ruled; [`super::MuxOpenError::CoversTooLarge`]):
/// `meta`, `hdlr`, `ilst` and `©too` of libavformat's name, 77 bytes and
/// the name; `covr`, 8 and 16 a cover beside its picture, an empty one
/// skipped; the Nero list, 17 and 9 a chapter beside its title.
#[test]
fn the_movie_udta_of_two_gibibyte_covers_passes_its_buffer() {
  let version = ffmpeg_next::format::version();
  let name = format!(
    "Lavf{}.{}.{}",
    version >> 16,
    (version >> 8) & 0xFF,
    version & 0xFF
  );
  let own = super::udta_bytes(0, &[]);
  assert_eq!(own, 77 + name.len() as u64, "the iTunes metadata of {name}");
  let budget = mediaio_ffmpeg::DEFAULT_MAX_PACKET_BYTES as u64;
  let two = super::udta_bytes(super::covr_bytes([budget, budget].into_iter()), &[]);
  assert_eq!(two, own + 8 + 2 * (16 + budget));
  assert!(two > i32::MAX as u64, "two gibibyte covers pass INT_MAX");
  let filling = super::UDTA_BYTES_MAX - own - 24;
  let one = super::udta_bytes(super::covr_bytes([filling].into_iter()), &[]);
  assert_eq!(
    one,
    super::UDTA_BYTES_MAX,
    "one cover fills the bound to the byte"
  );
  assert_eq!(super::covr_bytes([0, 5].into_iter()), 24 + 5);
  assert_eq!(super::covr_bytes([5, 0, 7].into_iter()), 24 + 5 + 16 + 7);
  assert_eq!(
    super::covr_bytes([0, 0].into_iter()),
    0,
    "no picture, no covr"
  );
}

/// The movie `udta`'s last byte (R15, Codex R14 1;
/// [`super::UDTA_BYTES_MAX`]): movenc writes its size as the buffer's and 8
/// in an `int` (`movenc.c` 5113–5115), so a `udta` of `INT_MAX - 8` bytes
/// beside its header is taken and one of a byte more refused, at the cover
/// that brings it, by the bound the muxer holds — and two covers of the
/// default packet budget refused at the second.
#[test]
fn the_movie_udta_holds_int_max_less_its_header() {
  let bound = super::Bounds::REAL.user_data;
  assert_eq!(bound, i32::MAX as u64 - 8, "INT_MAX less the udta's header");
  let own = super::udta_bytes(0, &[]);
  let filling = bound - own - 24;
  assert_eq!(
    super::covers_too_large([(3, filling)].into_iter(), &[], bound),
    None,
    "the udta of INT_MAX - 8 bytes taken"
  );
  assert_eq!(
    super::covers_too_large([(3, filling + 1)].into_iter(), &[], bound),
    Some(3),
    "one byte more refused at its cover"
  );
  assert_eq!(
    super::covers_too_large([(1, filling - 16), (2, 0), (4, 16)].into_iter(), &[], bound),
    Some(4),
    "refused at the cover that passes, an empty one counting nothing"
  );
  let budget = mediaio_ffmpeg::DEFAULT_MAX_PACKET_BYTES as u64;
  assert_eq!(
    super::covers_too_large([(1, budget), (2, budget)].into_iter(), &[], bound),
    Some(2),
    "two gibibyte covers refused at the second"
  );
}

/// AVIF's `moov` is bounded at `INT_MAX`, the null buffer its trailer
/// measures it in (R19; [`super::avif_movie_bound`]): the real bound, the
/// `UINT32_MAX` of the box's size, lowered to it; a lower one kept.
#[test]
fn avifs_movie_box_holds_int_max() {
  assert_eq!(super::Bounds::REAL.movie, u64::from(u32::MAX));
  assert_eq!(
    super::avif_movie_bound(super::Bounds::REAL.movie),
    i32::MAX as u64
  );
  assert_eq!(
    super::avif_movie_bound(i32::MAX as u64 + 1),
    i32::MAX as u64
  );
  assert_eq!(super::avif_movie_bound(4096), 4096);
}

/// FLV's sequence header holds its 24 bits (R20, by the class): the real
/// bound; FLV's header bytes of each road of `flv_write_codec_header` (`flvenc.c` 807–914) — an
/// extended header and two more past a kind's first, AAC's legacy two,
/// H.264's legacy five — beside the record as its writer makes it.
#[test]
fn flvs_sequence_header_holds_its_bits() {
  let real = super::Bounds::REAL;
  assert_eq!(real.sequence, (1 << 24) - 1, "FLV's tag size, 24 bits");
  let aac = [0x12, 0x10];
  assert_eq!(
    super::flv_sequence_bytes(TrackKind::Audio, (CodecId::AAC, None), &aac, 0),
    Some(2 + 2),
    "AAC's legacy header"
  );
  assert_eq!(
    super::flv_sequence_bytes(TrackKind::Audio, (CodecId::AAC, None), &aac, 1),
    Some(7 + 2),
    "AAC past the first: extended, multitrack"
  );
  assert_eq!(
    super::flv_sequence_bytes(TrackKind::Audio, (CodecId::MP3, None), &[], 0),
    None,
    "the first MP3: no sequence header"
  );
  assert_eq!(
    super::flv_sequence_bytes(TrackKind::Audio, (CodecId::MP3, None), &[], 1),
    Some(7),
    "MP3 past the first: its header alone"
  );
  assert_eq!(
    super::flv_sequence_bytes(TrackKind::Audio, (CodecId::EAC3, None), &[], 0),
    Some(5),
    "E-AC-3's extended header, no record"
  );
  assert_eq!(
    super::flv_sequence_bytes(TrackKind::Video, (CodecId::VP9, None), &[], 0),
    Some(5 + 12),
    "VP9's vpcC"
  );
  // An `avcC` written as it is, behind H.264's legacy five bytes.
  let avcc = [
    1, 0x64, 0, 0x1F, 0xFF, 0xE1, 0, 2, 0x67, 0x64, 1, 0, 2, 0x68, 0xEE,
  ];
  assert_eq!(
    super::flv_sequence_bytes(TrackKind::Video, (CodecId::H264, None), &avcc, 0),
    Some(5 + avcc.len() as u64)
  );
  // Of Annex B units: six bytes, the SPS behind its length, the count and
  // the PPS so — profile 66, no extension's four bytes.
  let annex_b = [
    0, 0, 0, 1, 0x67, 66, 0, 30, 0xAB, 0, 0, 0, 1, 0x68, 0xCE, 0x38,
  ];
  assert_eq!(
    super::records::avcc_written_len(&annex_b),
    6 + (2 + 5) + 1 + (2 + 3)
  );
  // Profile 100: the four bytes and the extensions' count.
  let high = [
    0, 0, 0, 1, 0x67, 100, 0, 30, 0xAB, 0, 0, 0, 1, 0x68, 0xCE, 0x38,
  ];
  assert_eq!(
    super::records::avcc_written_len(&high),
    6 + (2 + 5) + 1 + (2 + 3) + 4
  );
}

/// The configuration writers' Annex B rewrite is judged where they make it
/// (R20, r2): the MOV family's, FLV's and Matroska's H.264, HEVC and VVC
/// writers, each of the configuration it reaches the rewrite of — H.264's
/// of more than 6 bytes, HEVC's and VVC's of 6 or more — its bytes each
/// unit behind a 4-byte length, against the bound; no other codec's or
/// container's, nor a record of its own form.
#[test]
fn configuration_rewrites_are_held_where_their_writers_make_them() {
  assert_eq!(super::Bounds::REAL.rewrite, i32::MAX as u64 - 64);
  let mp4 = (Family::Mp4, Audited::Mov(MovMode::Mp4));
  let flv = (Family::Other, Audited::Flv);
  let mkv = (Family::Matroska, Audited::Matroska);
  // Units every writer keeps: H.264's SPS (0x67), HEVC's PPS of the base
  // layer (0x44 0x01), VVC's SPS (0x00 0x79), each a kilobyte and more, 4 600
  // bytes rewritten.
  let unit = |head: &[u8]| {
    let mut unit = vec![0, 0, 0, 1];
    unit.extend_from_slice(head);
    unit.resize(1150, 0x55);
    unit
  };
  let kept = |codec: CodecId| match codec {
    c if c == CodecId::H264 => unit(&[0x67, 0x64]),
    c if c == CodecId::HEVC => unit(&[0x44, 0x01]),
    _ => unit(&[0x00, 0x79]),
  };
  let config = |codec: CodecId| [kept(codec), kept(codec), kept(codec), kept(codec)].concat();
  // A bound of 4 000: the buffer cut at 3 008 bytes, the third unit and the
  // fourth taken; of 4 600, whole.
  for family in [mp4, flv, mkv] {
    for codec in [CodecId::H264, CodecId::HEVC, CodecId::VVC] {
      assert!(
        super::rewrite_cut(family, codec, &config(codec), (4_000, false)),
        "{family:?} {codec:?}: cut"
      );
      assert!(
        !super::rewrite_cut(family, codec, &config(codec), (4_600, false)),
        "{family:?} {codec:?}: at it"
      );
    }
    assert!(
      !super::rewrite_cut(family, CodecId::AV1, &config(CodecId::H264), (0, false)),
      "AV1's none"
    );
  }
  assert!(
    !super::rewrite_cut(
      (Family::Other, Audited::MpegTs),
      CodecId::H264,
      &config(CodecId::H264),
      (0, false)
    ),
    "MPEG-TS writes no record"
  );
  // The cut taking only units the writer leaves out: taken. H.264's SEI
  // (0x06), HEVC's PPS of a layer neither the base's nor named the alpha's
  // (layer 1: 0x44 0x09), VVC's slice (0x00 0x08).
  for (codec, dropped) in [
    (CodecId::H264, &[0x06, 0x05][..]),
    (CodecId::HEVC, &[0x44, 0x09][..]),
    (CodecId::VVC, &[0x00, 0x08][..]),
  ] {
    let cut_after = [kept(codec), kept(codec), unit(dropped), unit(dropped)].concat();
    assert!(
      !super::rewrite_cut(mp4, codec, &cut_after, (4_000, false)),
      "{codec:?}: only units the record leaves out cut"
    );
  }
  // HEVC's upper layer, which `lhvC` writes in MP4 of a multilayer stream.
  let upper = [
    kept(CodecId::HEVC),
    kept(CodecId::HEVC),
    unit(&[0x44, 0x09]),
    unit(&[0x44, 0x09]),
  ]
  .concat();
  assert!(
    super::rewrite_cut(mp4, CodecId::HEVC, &upper, (4_000, true)),
    "the upper layer lhvC keeps"
  );
  assert!(
    !super::rewrite_cut(flv, CodecId::HEVC, &upper, (4_000, true)),
    "FLV writes no lhvC"
  );
  let avcc = [1, 0x64, 0, 0x1F, 0xFF, 0xE1, 0, 2, 0x67, 0x64];
  assert!(
    !super::rewrite_cut(mp4, CodecId::H264, &avcc, (0, false)),
    "an avcC as it is"
  );
  let six = [0, 0, 1, 0x67, 1, 2];
  assert!(
    !super::rewrite_cut(mp4, CodecId::H264, &six, (0, false)),
    "H.264's of 6 bytes refused first"
  );
  assert!(
    super::rewrite_cut(mp4, CodecId::HEVC, &[0, 0, 1, 0x44, 1, 2], (0, false)),
    "HEVC's of 6 rewritten"
  );
  assert!(
    super::rewrite_cut(mp4, CodecId::VVC, &[0, 0, 1, 0x00, 0x79, 2], (0, false)),
    "VVC's of 6 rewritten"
  );
  assert!(
    !super::rewrite_cut(mp4, CodecId::HEVC, &six[..5], (0, false)),
    "of 5 refused first"
  );
}

/// The MOV family's `esds` is counted where it writes one (R20, r2): an
/// entry of `mp4v` or `mp4a`, MOV's AAC through its `wave`, MOV's MPEG-4
/// Part 2 of its own tag where that is `mp4v` or none — not another tag's,
/// written with a `glbl`; DVD subtitles' holds the palette, not their
/// configuration.
#[test]
fn an_esds_is_counted_where_the_mov_family_writes_one() {
  use super::{MovMode as M, esds_carries};
  assert_eq!(super::Bounds::REAL.descriptor, (1 << 28) - 1);
  let mp4v = u32::from_le_bytes(*b"mp4v");
  let xvid = u32::from_le_bytes(*b"XVID");
  let mov = |mode| Audited::Mov(mode);
  assert!(esds_carries(mov(M::Mp4), CodecId::AAC, 0));
  assert!(
    esds_carries(mov(M::Mp4), CodecId::MP3, 0),
    "MP4's MP3, mp4a"
  );
  assert!(
    esds_carries(mov(M::Mp4), CodecId::MJPEG, 0),
    "MP4's MJPEG, mp4v"
  );
  assert!(!esds_carries(mov(M::Mp4), CodecId::H264, 0), "an avcC");
  assert!(
    !esds_carries(mov(M::Mp4), CodecId::DVD_SUBTITLE, 0),
    "the palette's"
  );
  assert!(esds_carries(mov(M::Ipod), CodecId::MPEG4, 0));
  assert!(esds_carries(mov(M::Mov), CodecId::AAC, xvid), "MOV's wave");
  assert!(
    esds_carries(mov(M::Mov), CodecId::MPEG4, 0),
    "mp4v, its first"
  );
  assert!(esds_carries(mov(M::Mov), CodecId::MPEG4, mp4v));
  assert!(!esds_carries(mov(M::Mov), CodecId::MPEG4, xvid), "a glbl");
  assert!(!esds_carries(mov(M::Avif), CodecId::AV1, 0));
  assert!(!esds_carries(Audited::Matroska, CodecId::AAC, 0));
}

/// A VC-1 unit's bits are counted where their `int` wraps, and a sequence
/// header's where its reader stops (R20, r2): each unit's bytes unescaped,
/// a `3` after two zeros and before a byte below 4 dropped; a unit of the
/// wrap's bytes or more past it, of any type; a sequence header past the
/// reader's; and a sequence header of another profile than the advanced
/// one ends the walk.
#[test]
fn a_vc1_units_bits_are_counted_where_their_int_wraps() {
  use records::{GET_BITS_BYTES_MAX, VC1_UNIT_BYTES_WRAP, dvc1_reads_past};
  assert_eq!(VC1_UNIT_BYTES_WRAP, 1 << 28);
  // `init_get_bits` takes eight bits a byte of the most, refuses a byte's
  // more (`get_bits.h` 522).
  let limit = i64::from(i32::MAX) - 512;
  assert!((GET_BITS_BYTES_MAX as i64) * 8 < limit);
  assert!((GET_BITS_BYTES_MAX as i64 + 1) * 8 >= limit);
  assert_eq!(
    super::Bounds::REAL.reader,
    GET_BITS_BYTES_MAX as u64,
    "the reader's"
  );
  let wrap = 1 << 28;
  let header = [0, 0, 1, 0x0F, 0xC8, 0x0A];
  assert!(!dvc1_reads_past(&header, 2, wrap));
  assert!(dvc1_reads_past(&header, 1, wrap));
  let escaped = [0, 0, 1, 0x0F, 0xC8, 0x0A, 0, 0, 3, 1, 0x0A];
  assert!(!dvc1_reads_past(&escaped, 6, wrap), "its escape dropped");
  assert!(dvc1_reads_past(&escaped, 5, wrap));
  // An entry point of four bytes, its bits' count past a wrap of four.
  let entry = [0, 0, 1, 0x0E, 0x48, 0x80, 0x11, 0x22];
  assert!(dvc1_reads_past(&entry, 0, 4), "any unit's count");
  assert!(!dvc1_reads_past(&entry, 0, 5), "no sequence header read");
  // A simple profile's sequence header ends the walk; an advanced one's
  // goes on to the entry point.
  let walk = |profile: u8| [&[0, 0, 1, 0x0F, profile, 0x0A][..], &entry].concat();
  assert!(!dvc1_reads_past(&walk(0x08), 2, 4), "the walk ended");
  assert!(dvc1_reads_past(&walk(0xC8), 2, 4), "the walk went on");
  assert!(
    dvc1_reads_past(&walk(0x08), 1, 4),
    "read before its profile"
  );
}

/// LCEVC's split is held to what libavcodec allocates of it (R20, r2): its
/// RBSP buffer, the configuration's bytes and `MAX_MBPAIR_SIZE` and the
/// padding, within `INT_MAX`; its unit list, a slot asked for each unit
/// after a kept one, refused at `INT_MAX` over an `H2645NAL`'s bytes; and
/// each slot's emulation prevention positions, 1024 at first, doubled as a
/// unit's outrun them, their bytes within `INT_MAX` — `2^28` at most.
#[test]
fn lcevcs_split_is_held_to_what_libavcodec_allocates() {
  use records::{SplitLimits, Wrote, lvcc_within};
  let real = SplitLimits::REAL;
  assert_eq!(real.bytes, i32::MAX as usize - 64 - 256 * 1024);
  #[cfg(target_pointer_width = "64")]
  assert_eq!(real.slots, i32::MAX as u64 / 88, "an H2645NAL of 88 bytes");
  assert_eq!(real.positions, i32::MAX as u64);
  let mut positions = 1024_u64;
  while positions * 2 * 4 <= real.positions {
    positions *= 2;
  }
  assert_eq!(positions, 1 << 28, "the most a unit's positions hold");
  let sequence: &[u8] = &[0x20, 0x11];
  let global: &[u8] = &[0x41, 17 << 1, 0x40];
  let idr = lcevc_unit_of(29, &[sequence, global]);
  let other = lcevc_unit_of(1, &[sequence]);
  let config = start_coded(&[&idr, &other, &other]);
  let within = |limits: SplitLimits| lvcc_within(&config, limits);
  assert_eq!(within(real), Wrote::Whole, "the premise");
  assert_eq!(
    within(SplitLimits {
      bytes: config.len(),
      ..real
    }),
    Wrote::Whole
  );
  assert_eq!(
    within(SplitLimits {
      bytes: config.len() - 1,
      ..real
    }),
    Wrote::Failed
  );
  // Three units kept, the third's slot the third asked for.
  assert_eq!(within(SplitLimits { slots: 4, ..real }), Wrote::Whole);
  assert_eq!(within(SplitLimits { slots: 3, ..real }), Wrote::Failed);
  // A unit of 1025 emulation prevention bytes: its slot's 1024 positions
  // doubled to 2048, 8192 bytes.
  let escapes: Vec<u8> = (0..1025).flat_map(|_| [0, 0, 3, 0x11]).collect();
  let escaped = [&[0x40 | (1 << 1) | 1, 0xFF][..], &escapes, &[0x80]].concat();
  let config = start_coded(&[&idr, &escaped]);
  let within = |limits: SplitLimits| lvcc_within(&config, limits);
  assert_eq!(within(real), Wrote::Whole);
  assert_eq!(
    within(SplitLimits {
      positions: 2048 * 4,
      ..real
    }),
    Wrote::Whole
  );
  assert_eq!(
    within(SplitLimits {
      positions: 2048 * 4 - 1,
      ..real
    }),
    Wrote::Failed
  );
}

/// FLV's `extract_extradata` split is held to what libavcodec allocates
/// of it (R20, part 2b-i): its RBSP buffer of small padding, the packet's
/// bytes and the padding within `INT_MAX`; its list of H.264's, HEVC's and
/// VVC's units, and of AV1's OBUs, a slot asked for before the first unit
/// and before each after a kept one — an unkept one's too — refused at
/// `INT_MAX` over a slot's bytes; a unit's emulation prevention positions
/// as LCEVC's split holds them. Each the filter's failure of memory, apart
/// from its refusal of what it cannot split; and every packet that reaches
/// a limit is past the 24 bits of FLV's tag.
#[test]
fn flvs_filter_split_is_held_to_what_libavcodec_allocates() {
  use super::{AV1_OBU_SLOTS, av1_split};
  use records::{SplitError, SplitLimits, Units, h2645_extracted};
  let small = SplitLimits::SMALL_PADDING;
  assert_eq!(small.bytes, i32::MAX as usize - 64);
  assert_eq!(
    (small.slots, small.positions),
    (SplitLimits::REAL.slots, SplitLimits::REAL.positions)
  );
  assert_eq!(
    (
      Bounds::REAL.units,
      Bounds::REAL.positions,
      Bounds::REAL.obus
    ),
    (small.slots, small.positions, AV1_OBU_SLOTS)
  );
  #[cfg(target_pointer_width = "64")]
  assert_eq!(AV1_OBU_SLOTS, i32::MAX as u64 / 48, "an AV1OBU of 48 bytes");
  // Past FLV's tag: a kept H.264 unit is a start code and a byte at least,
  // an OBU two bytes, an emulation prevention byte three.
  assert!(4 * (small.slots - 1) >= 1 << 24);
  assert!(2 * (AV1_OBU_SLOTS - 1) >= 1 << 24);
  assert!(3 * (1_u64 << 28) >= 1 << 24);
  let sps: &[u8] = &[0x67, 0x64, 0x00, 0x1F, 0xAC, 0xD9, 0x40];
  let pps: &[u8] = &[0x68, 0xEB, 0xE3, 0xCB, 0x22, 0xC0];
  let idr: &[u8] = &[0x65, 0x88, 0x84, 0x21];
  let forbidden: &[u8] = &[0x80, 0x01];
  let split = |bytes: &[u8], limits: SplitLimits| {
    h2645_extracted(Units::H264, bytes, limits).map(|made| made.is_some())
  };
  let packet = start_coded(&[sps, pps, idr]);
  assert_eq!(split(&packet, small), Ok(true), "the premise");
  assert_eq!(
    split(
      &packet,
      SplitLimits {
        bytes: packet.len(),
        ..small
      }
    ),
    Ok(true)
  );
  assert_eq!(
    split(
      &packet,
      SplitLimits {
        bytes: packet.len() - 1,
        ..small
      }
    ),
    Err(SplitError::Allocation)
  );
  // Three units kept, the third's slot the third asked for.
  assert_eq!(split(&packet, SplitLimits { slots: 4, ..small }), Ok(true));
  assert_eq!(
    split(&packet, SplitLimits { slots: 3, ..small }),
    Err(SplitError::Allocation)
  );
  // An unkept unit after them asks for a fourth.
  let unkept = start_coded(&[sps, pps, idr, forbidden]);
  assert_eq!(split(&unkept, SplitLimits { slots: 5, ..small }), Ok(true));
  assert_eq!(
    split(&unkept, SplitLimits { slots: 4, ..small }),
    Err(SplitError::Allocation)
  );
  // A packet the filter cannot split refused as before, whatever the list.
  assert_eq!(
    split(
      &[0, 0, 0, 5, 0x65, 0x88, 0x84, 0x21, 0x10],
      SplitLimits { slots: 1, ..small }
    ),
    Err(SplitError::Units)
  );
  // A unit of 1025 emulation prevention bytes: its slot's 1024 positions
  // doubled to 2048, 8192 bytes.
  let escapes: Vec<u8> = (0..1025).flat_map(|_| [0, 0, 3, 0x11]).collect();
  let sei = [&[0x06][..], &escapes, &[0x80]].concat();
  let escaped = start_coded(&[sps, pps, &sei, idr]);
  assert_eq!(split(&escaped, small), Ok(true));
  assert_eq!(
    split(
      &escaped,
      SplitLimits {
        positions: 2048 * 4,
        ..small
      }
    ),
    Ok(true)
  );
  assert_eq!(
    split(
      &escaped,
      SplitLimits {
        positions: 2048 * 4 - 1,
        ..small
      }
    ),
    Err(SplitError::Allocation)
  );
  // AV1: temporal delimiters, kept of no bits as padding is, and a frame
  // header of none, unkept.
  let td: &[u8] = &[0x12, 0x00];
  let padding: &[u8] = &[0x7A, 0x00];
  let header: &[u8] = &[0x1A, 0x00];
  let unit = [td, td, td].concat();
  assert_eq!(av1_split(&unit, AV1_OBU_SLOTS), Ok(()));
  assert_eq!(av1_split(&unit, 4), Ok(()));
  assert_eq!(av1_split(&unit, 3), Err(PayloadRule::SplitSize));
  let unkept = [td, td, td, header].concat();
  assert_eq!(av1_split(&unkept, 5), Ok(()));
  assert_eq!(av1_split(&unkept, 4), Err(PayloadRule::SplitSize));
  let padded = [td, padding, td].concat();
  assert_eq!(av1_split(&padded, 4), Ok(()));
  assert_eq!(av1_split(&padded, 3), Err(PayloadRule::SplitSize));
  // An OBU that does not parse, refused so — but where its slot is asked
  // for past the list.
  let unparsed = [td, td, &[0x80][..]].concat();
  assert_eq!(av1_split(&unparsed, 4), Err(PayloadRule::Obus));
  assert_eq!(av1_split(&unparsed, 3), Err(PayloadRule::SplitSize));
}

/// FLV's sequence header of the configuration `extract_extradata` makes of
/// an AV1 unit is counted as FLV writes it (R20, part 2b-i, item 4): its
/// extended header — five bytes, seven past the first track — then the
/// `av1C`'s four bytes and the unit's global OBUs, each one its split
/// keeps: its sequence header, and each metadata OBU `metadata_is_global`
/// takes, its type read as `get_leb` reads one through the checked reader
/// of its bits — an HDR content light level's or mastering display's.
#[test]
fn flvs_av1_sequence_header_is_counted_as_its_filter_makes_it() {
  use super::{av1_extracted_made, av1_metadata_global, flv_sequence_header};
  assert_eq!(
    flv_sequence_header(TrackKind::Video, CodecId::AV1, 0),
    Some(5)
  );
  assert_eq!(
    flv_sequence_header(TrackKind::Video, CodecId::AV1, 1),
    Some(7)
  );
  // The HDR types taken, ITU-T T.35's not.
  assert!(av1_metadata_global(
    &[0x01, 0x03, 0xE8, 0x01, 0x90, 0x80],
    40
  ));
  assert!(av1_metadata_global(&[0x02, 0x80], 8));
  assert!(!av1_metadata_global(&[0x04, 0x80], 8));
  // A type of two bytes, 1 and none beside.
  assert!(av1_metadata_global(&[0x81, 0x00, 0x80], 16));
  // Of seven bits, the reader stands at bit 15 after its second byte and
  // reads from there, again and again: 0x00, a type of 1. Read on bytewise,
  // its third byte would add `1 << 14`.
  assert!(av1_metadata_global(&[0x81, 0x80, 0x01], 7));
  // A reader `init_get_bits` refuses takes none.
  assert!(!av1_metadata_global(&[0x01], i32::MAX as usize - 512));
  let td: &[u8] = &[0x12, 0x00];
  let sequence: &[u8] = &[
    0x0A, 0x0B, 0x02, 0x00, 0x00, 0x05, 0x15, 0x7F, 0xFC, 0x4A, 0xF9, 0x00, 0x40,
  ];
  let light: &[u8] = &[0x2A, 0x06, 0x01, 0x03, 0xE8, 0x01, 0x90, 0x80];
  let t35: &[u8] = &[0x2A, 0x02, 0x04, 0x80];
  let unkept: &[u8] = &[0x2A, 0x01, 0x00];
  let frame: &[u8] = &[
    0x32, 0x0C, 0x10, 0x00, 0xF3, 0x82, 0x3F, 0xFE, 0x69, 0x83, 0x00, 0x00, 0x05, 0x80,
  ];
  assert_eq!(
    av1_extracted_made(&[td, sequence, light, t35, unkept, frame].concat()).0,
    4 + 13 + 8,
    "the sequence header and the light level, whole"
  );
  assert_eq!(av1_extracted_made(&[sequence, frame].concat()).0, 4 + 13);
}

/// MPEG-TS reads a unit's type as its start code search leaves it, and
/// adds a delimiter and the configuration as it reads them (R20, r2):
/// `avpriv_find_start_code` past the byte after each start code, its state
/// the four bytes before; H.264's delimiter added, or moved before the
/// configuration where the picture has its own; an SPS before dropping the
/// configuration; HEVC's configuration only before a random access
/// picture; VVC's first type read as 0, a delimiter of its own among them.
#[test]
fn mpeg_ts_reads_a_units_type_as_its_start_code_search_leaves_it() {
  use super::{TsVideo, find_start_code, ts_extradd, ts_prefixed_bytes};
  let bytes = [0, 0, 0, 1, 0x65, 0x88, 0, 0, 1, 0x41, 0x9A];
  let mut state = u32::MAX;
  let at = find_start_code(&bytes, 0, &mut state);
  assert_eq!((at, state), (5, 0x0000_0165));
  let at = find_start_code(&bytes, at, &mut state);
  assert_eq!((at, state), (10, 0x0000_0141));
  assert_eq!(find_start_code(&bytes, at, &mut state), 11, "the end");
  let config = 20;
  let idr = [0, 0, 0, 1, 0x65, 0x88, 0x84];
  assert_eq!(
    ts_prefixed_bytes(TsVideo::H264, &idr, true, config),
    7 + 6 + 20
  );
  assert_eq!(ts_prefixed_bytes(TsVideo::H264, &idr, false, config), 7 + 6);
  let delimited = [0, 0, 0, 1, 9, 0xF0, 0, 0, 0, 1, 0x65, 0x88, 0x84];
  assert_eq!(
    ts_prefixed_bytes(TsVideo::H264, &delimited, true, config),
    13 + 1 + 20,
    "moved"
  );
  assert_eq!(
    ts_prefixed_bytes(TsVideo::H264, &delimited, false, config),
    13
  );
  let with_sps = [0, 0, 0, 1, 0x67, 0x42, 0, 0, 0, 1, 0x65, 0x88, 0x84];
  assert_eq!(
    ts_prefixed_bytes(TsVideo::H264, &with_sps, true, config),
    13 + 6
  );
  let hevc = |kind: u8| [0, 0, 0, 1, kind << 1, 1, 0xAF];
  assert_eq!(
    ts_prefixed_bytes(TsVideo::Hevc, &hevc(19), true, config),
    7 + 7 + 20
  );
  assert_eq!(
    ts_prefixed_bytes(TsVideo::Hevc, &hevc(1), true, config),
    7 + 7
  );
  assert_eq!(ts_prefixed_bytes(TsVideo::Hevc, &hevc(35), true, config), 7);
  let vvc_delimiter = [0, 0, 0, 1, 0, (20 << 3) | 1, 0x80];
  assert_eq!(
    ts_prefixed_bytes(TsVideo::Vvc, &vvc_delimiter, true, config),
    7 + 7 + 20,
    "VVC's first type read as 0"
  );
  assert_eq!(ts_extradd(&[0, 0, 0, 1, 0x67]), 5);
  assert_eq!(ts_extradd(&[0, 0, 1, 0x67]), 4);
  assert_eq!(ts_extradd(&[0]), 1, "read on into the padding's zeros");
  assert_eq!(ts_extradd(&[0, 0, 2]), 0);
  assert_eq!(ts_extradd(&[1, 0x64, 0]), 0, "an avcC");
  assert_eq!(ts_extradd(&[]), 0);
}

/// Opus's control header is counted with its trims (R20, r2): two bytes, a
/// byte for each 255 of the packet and one more; two while a start trim is
/// left, the packet's samples trimmed off it; two for an end trim its side
/// data makes, of 32 unsigned bits; none for a packet of its own control
/// header. The start trim's count exact: a padding whose `int` wraps is
/// refused at open (R20, part 2b-i), at most 44 739 samples either way.
#[test]
fn opus_control_headers_are_counted_with_their_trims() {
  use super::{opus_control_bytes, opus_ts_end_trim, opus_ts_samples, opus_ts_trim};
  // Hybrid fullband, 20 ms, code 0: 960 samples.
  let mut packet = vec![15 << 3];
  packet.resize(300, 0x11);
  assert_eq!(opus_ts_samples(&packet), 960);
  assert_eq!(opus_ts_samples(&[(15 << 3) | 3, 3]), 2880);
  assert_eq!(opus_ts_samples(&[(15 << 3) | 3, 7]), 0, "past 120 ms");
  assert_eq!(opus_ts_samples(&[(15 << 3) | 3]), 0, "no count byte");
  assert_eq!(opus_control_bytes(&packet, 0, false), (304, 0));
  assert_eq!(opus_control_bytes(&packet, 312, false), (306, 0));
  assert_eq!(opus_control_bytes(&packet, 2000, false), (306, 1040));
  assert_eq!(opus_control_bytes(&packet, 0, true), (306, 0));
  let own = [0x7F, 0xE0, 0x11];
  assert_eq!(opus_control_bytes(&own, 312, true), (3, 312));
  assert_eq!(opus_ts_trim(312, 48_000), 312);
  assert_eq!(opus_ts_trim(44_739, 48_000), 44_739);
  assert_eq!(opus_ts_trim(-44_739, 48_000), -44_739);
  assert_eq!(
    super::OPUS_TS_PADDING,
    -44_739..=44_739,
    "the int's range at 48 kHz"
  );
  assert!(i64::from(*super::OPUS_TS_PADDING.end()) * 48_000 <= i64::from(i32::MAX));
  assert!((i64::from(*super::OPUS_TS_PADDING.end()) + 1) * 48_000 > i64::from(i32::MAX));
  assert!(i64::from(*super::OPUS_TS_PADDING.start()) * 48_000 >= i64::from(i32::MIN));
  assert!((i64::from(*super::OPUS_TS_PADDING.start()) - 1) * 48_000 < i64::from(i32::MIN));
  let skip = |end: u32| {
    let mut data = vec![0; 10];
    data[4..8].copy_from_slice(&end.to_le_bytes());
    data
  };
  assert!(!opus_ts_end_trim(Some(&skip(0)), 48_000));
  assert!(opus_ts_end_trim(Some(&skip(1)), 48_000));
  assert!(opus_ts_end_trim(Some(&skip(89_478)), 48_000));
  assert!(
    !opus_ts_end_trim(Some(&skip(89_479)), 48_000),
    "its 32 bits wrapped below the rate"
  );
  assert!(
    !opus_ts_end_trim(Some(&skip(1)[..9]), 48_000),
    "of fewer than 10 bytes"
  );
  assert!(!opus_ts_end_trim(None, 48_000));
}

/// MPEG-TS's raw AAC is framed as FFmpeg's ADTS writer frames it (R20,
/// r3): the header's fields — the sync word, MPEG-4, no CRC, the profile,
/// the sampling index, the channel configuration across two bytes, the
/// 13-bit length, the fullness `0x7FF`, one block — and the program
/// config element behind its element id 5, the writer aligned with zeros,
/// the comment's count and bytes, its length the mirror's.
#[test]
fn adts_frames_are_made_as_ffmpegs_adts_writer_makes_them() {
  use super::{AdtsFields, AdtsFraming, adts_configuration, adts_frame_header, adts_pce_bytes};
  // AAC LC, 44.1 kHz, stereo.
  let config = adts_configuration(&[0x12, 0x10]).expect("LC");
  assert_eq!(
    config.fields,
    AdtsFields {
      profile: 1,
      sampling: 4,
      channels: 2,
    }
  );
  assert_eq!(
    adts_frame_header(config.fields, 7 + 300),
    [0xFF, 0xF1, 0x50, 0x80, 0x26, 0x7F, 0xFC]
  );
  // A length of 13 bits, its top two bits in the fourth byte.
  let long = adts_frame_header(config.fields, 8191);
  assert_eq!(
    (usize::from(long[3] & 3) << 11) | (usize::from(long[4]) << 3) | usize::from(long[5] >> 5),
    8191
  );
  // Seven channels' configuration, its top bit in the third byte.
  let seven = adts_frame_header(
    AdtsFields {
      profile: 1,
      sampling: 3,
      channels: 7,
    },
    7,
  );
  assert_eq!((seven[2] & 1, seven[3] >> 6), (1, 3));
  // Channel configuration 0 and a program config element of one front
  // pair, no comment: 39 bits of fields behind the element id's 3, aligned,
  // and the comment's count — 7 bytes.
  let pce_config = [0x12, 0x00, 0x05, 0x04, 0x00, 0x00, 0x20, 0x00];
  let config = adts_configuration(&pce_config).expect("a PCE");
  assert_eq!(config.pce, 7);
  let pce = adts_pce_bytes(&pce_config, config.pce_at);
  assert_eq!(pce, [0xA0, 0xA0, 0x80, 0x00, 0x04, 0x00, 0x00]);
  let framing = AdtsFraming::of(config.fields, 7 + 7 + 10, &pce);
  assert!(framing.pce);
  assert_eq!(&framing.bytes()[7..], &pce[..]);
  assert_eq!(framing.bytes().len(), 14);
}

/// A VVC SPS stating its profile, tier and level, of a picture of 1920 by
/// 1080 in coding tree blocks of 128, of two subpictures of one size, their
/// positions' bits `layout` as written, then an id length of one, no id
/// mapping, and the bit depth less 8 `depth`.
fn vvc_subpicture_sps(layout: u32, depth: u32) -> Vec<u8> {
  let syntax = Syntax::default()
    .u(0, 8)
    .u(0, 3)
    .u(1, 2)
    .u(2, 2)
    .u(1, 1)
    .u(1, 7)
    .u(0, 1)
    .u(83, 8)
    .u(1, 1)
    .u(0, 1)
    .u(0, 1)
    .aligned()
    .u(0, 8)
    .u(0, 2)
    .ue(1920)
    .ue(1080)
    .u(0, 1)
    .u(1, 1)
    .ue(1)
    .u(1, 1)
    .u(1, 1)
    .u(0, layout)
    .ue(0)
    .u(0, 1)
    .ue(depth)
    .u(0, 8);
  escaped(&[0x00, (15 << 3) | 1], &syntax.rbsp())
}

/// **The VVC record's SPS is read as `vvcc_parse_sps` reads it** (R21,
/// census R20-5): its subpictures' positions take `av_ceil_log2` of
/// `AV_CEIL_RSHIFT` of the picture's `unsigned` size — the negation's
/// shift the wrong way, 31 bits each where the standard's take 4
/// (`vvc.c` 383–388) — so that the bit depth FFmpeg writes is the one 62
/// bits on; of 16 bits, its 3-bit field cuts it.
///
/// PLANT: the positions' bits as the standard counts them.
#[test]
fn vvcs_subpictures_are_read_as_ffmpeg_reads_them() {
  use records::{Wrote, vvcc};
  let config = |depth: u32| start_coded(&[&vvc_subpicture_sps(62, depth), &vvc_unit(16)]);
  assert_eq!(vvcc(&config(8)), Wrote::Corrupt, "sixteen bits, cut");
  assert_eq!(vvcc(&config(2)), Wrote::Whole, "ten bits");
}

/// **The MOV family's bit rates are cut as `calculate_mpeg4_bit_rates` cuts
/// them** (R22, the coordinator's ruling on W21; `movenc.c` 703–763 in
/// FFmpeg 9.0.1): the computed average's product past 64 bits and its
/// quotient past 32; the fallback of no average counted, the first rate
/// not zero, below zero or past 32 bits; the maximum, a stated rate below
/// zero ignored; the CPB average of none — the track variable-rate — no
/// cut; the buffer's eighth in the `esds`'s 24 bits and the `btrt`'s 32,
/// C's division; and nothing judged where no box is written.
#[test]
fn bit_rates_are_cut_where_movenc_cuts_them() {
  let cpb = |max: i64, avg: i64, buffer: i64| Cpb {
    max_bitrate: max,
    avg_bitrate: avg,
    buffer_size: buffer,
  };
  let input = |bytes: u128, duration: i128, cpb: Option<Cpb>, stated: i64| BitRateInputs {
    bytes,
    duration,
    timescale: 90_000,
    stated,
    cpb,
  };
  let max = i64::from(u32::MAX);
  // The computed average: its product, its quotient.
  assert_eq!(
    bit_rates_cut(input(1 << 61, 1 << 40, None, 0), true, false),
    Some(BitRateBox::Btrt),
    "the product past 64 bits"
  );
  assert_eq!(
    bit_rates_cut(input(5966, 1, None, 0), true, false),
    Some(BitRateBox::Btrt),
    "the quotient past 32 bits"
  );
  assert_eq!(
    bit_rates_cut(input(5965, 1, None, 0), true, false),
    None,
    "the quotient within them"
  );
  // Of no duration: the fallback, its first rate not zero.
  assert_eq!(
    bit_rates_cut(input(1, 0, Some(cpb(0, max + 1, 0)), 0), true, false),
    Some(BitRateBox::Btrt),
    "the CPB average past 32 bits"
  );
  assert_eq!(
    bit_rates_cut(input(1, 0, Some(cpb(0, -1, 0)), 0), true, false),
    Some(BitRateBox::Btrt),
    "the CPB average below zero"
  );
  assert_eq!(
    bit_rates_cut(input(1, 0, Some(cpb(max + 1, 0, 0)), 0), true, false),
    Some(BitRateBox::Btrt),
    "the CPB maximum, the last fallback, past 32 bits"
  );
  assert_eq!(
    bit_rates_cut(input(1, 0, None, -5), true, false),
    Some(BitRateBox::Btrt),
    "a stated rate below zero, the fallback"
  );
  // Counted, the CPB average unread; the maximum of a stated rate below
  // zero, the average.
  assert_eq!(
    bit_rates_cut(
      input(1000, 90_000, Some(cpb(0, max + 1, 0)), -5),
      true,
      false
    ),
    None,
    "the CPB average unread"
  );
  assert_eq!(
    bit_rates_cut(input(1000, 90_000, Some(cpb(5, 0, 0)), 0), true, true),
    None,
    "the CPB average of none: the average written as zero"
  );
  // The buffer: 24 bits in the `esds`, 32 in the `btrt`, C's division.
  assert_eq!(
    bit_rates_cut(
      input(1000, 90_000, Some(cpb(0, 1, (1 << 24) * 8)), 0),
      false,
      true
    ),
    Some(BitRateBox::Esds)
  );
  assert_eq!(
    bit_rates_cut(
      input(1000, 90_000, Some(cpb(0, 1, (1 << 24) * 8)), 0),
      true,
      false
    ),
    None
  );
  assert_eq!(
    bit_rates_cut(input(1000, 90_000, Some(cpb(0, 1, -7)), 0), true, false),
    None,
    "-7 over 8 is 0, toward zero"
  );
  assert_eq!(
    bit_rates_cut(input(1000, 90_000, Some(cpb(0, 1, -8)), 0), true, false),
    Some(BitRateBox::Btrt),
    "-8 over 8 is -1, cut"
  );
  // No box, no judgment.
  assert_eq!(
    bit_rates_cut(input(1 << 61, 1, None, 0), false, false),
    None
  );
}

/// **The MOV family's edit list is counted as movenc counts it** (R22, the
/// census of exactness; `ff_mov_write_packet`, `movenc.c` 7289–7333;
/// `av_rescale_rnd`, `libavutil/mathematics.c` 58–130, in FFmpeg 9.0.1):
/// `start_cts` the first sample's offset, replaced by a later one's only of
/// a decode time not after zero and smaller; `end_pts` the latest end;
/// `elst_end_pts` that end as of the last sample not marked discarded, zero
/// before one; the rescales rounded toward each infinity, a value below
/// zero by its magnitude's opposite rounding, past `INT64_MAX` answered
/// `INT64_MIN`.
#[test]
fn edit_spans_are_counted_as_movenc_counts_them() {
  let span = EditSpan::default()
    .with(-100, 30, 10, false)
    .with(-90, 20, 10, false)
    .with(5, 1, 10, false);
  assert_eq!(span.first, Some(-100));
  assert_eq!(
    span.start_cts, 20,
    "a smaller offset at a decode time not after zero"
  );
  assert_eq!(span.end, 16, "the latest end");
  assert_eq!(span.elst_end, 16);
  let later = span.with(10, 0, 100, true);
  assert_eq!(later.start_cts, 20, "not of a decode time after zero");
  assert_eq!(later.end, 110);
  assert_eq!(
    later.elst_end, 16,
    "a discarded sample's end not the edit's"
  );
  assert_eq!(
    EditSpan::default().with(1000, 0, 40, true).elst_end,
    0,
    "zero before a sample not discarded"
  );
  assert_eq!(rescale_rounded(-1, 1000, 16_000, true), 0);
  assert_eq!(rescale_rounded(-1, 1000, 16_000, false), -1);
  assert_eq!(rescale_rounded(17, 1000, 16_000, true), 2);
  assert_eq!(rescale_rounded(17, 1000, 16_000, false), 1);
  assert_eq!(rescale_rounded(16, 1000, 16_000, true), 1);
  assert_eq!(
    rescale_rounded(i128::from(i64::MAX), 2, 1, true),
    i128::from(i64::MIN),
    "past INT64_MAX"
  );
}

/// Every stream of `alphabet`'s bytes of `most` bytes or fewer.
fn streams(alphabet: &[u8], most: u32) -> impl Iterator<Item = Vec<u8>> + '_ {
  (0..=most).flat_map(move |len| {
    (0..alphabet.len().pow(len)).map(move |mut index| {
      (0..len)
        .map(|_| {
          let byte = alphabet[index % alphabet.len()];
          index /= alphabet.len();
          byte
        })
        .collect()
    })
  })
}

/// `bytes`' units as the mirror read them of FFmpeg's source, each behind
/// its 4-byte length: `ff_nal_parse_units_buf`'s buffer (`nal.c` 74–111,
/// 133–144).
fn rewritten_reference(bytes: &[u8]) -> Vec<u8> {
  records::nal_units_reference(bytes)
    .flat_map(|unit| [&(unit.len() as u32).to_be_bytes()[..], unit].concat())
    .collect()
}

/// `ff_hevc_annexb2mp4`'s walk where it filters the parameter sets, read of
/// its source a line at a time (`hevc.c` 1215–1244): the rewrite's buffer
/// walked while more than four bytes are left, a unit's type read of the
/// byte after its length, and a VPS, an SPS and a PPS passed over.
fn hevc_sample_reference(bytes: &[u8]) -> Vec<u8> {
  let rewritten = rewritten_reference(bytes);
  let mut out = Vec::new();
  let mut at = 0;
  while rewritten.len() - at > 4 {
    let stated = u32::from_be_bytes([
      rewritten[at],
      rewritten[at + 1],
      rewritten[at + 2],
      rewritten[at + 3],
    ]);
    let len = (stated as usize).min(rewritten.len() - at - 4);
    let kind = (rewritten[at + 4] >> 1) & 0x3F;
    at += 4;
    if !(32..=34).contains(&kind) {
      out.extend_from_slice(&(len as u32).to_be_bytes());
      out.extend_from_slice(&rewritten[at..at + len]);
    }
    at += len;
  }
  out
}

/// **The split the muxer writes by is the split its mirror read** (#94).
/// The records and the packets this muxer makes are written by the pure
/// layer's split ([`records::nal_units`], `mediaspine`'s `annexb::units`),
/// and every rule counts by it; the mirror's own reading of FFmpeg's
/// splitter, a byte at a time (`nal.c` 31–111), is held to it over every
/// stream of nine bytes or fewer of a zero, a one and another byte —
/// every arrangement of start codes, of the zeros before and after them,
/// and of a start code the stream's end cuts.
#[test]
fn the_split_written_by_is_the_split_the_mirror_read() {
  let mut units = 0;
  for stream in streams(&[0, 1, 0x42], 9) {
    assert!(
      records::nal_units(&stream).eq(records::nal_units_reference(&stream)),
      "{stream:?}"
    );
    units += records::nal_units(&stream).count();
  }
  assert!(units > 5_000, "the streams hold units: {units}");
}

/// A packet's rewrite with nothing put before it ([`nal::write_prefixed`]).
fn write_rewritten(bytes: &[u8], kept: nal::Kept, room: &mut [u8]) -> bool {
  nal::write_prefixed(bytes, kept, 0, |_| false, room)
}

/// **A rewrite fills the room counted of it, and no other** (#94). The
/// decision counts a packet's rewrite ([`nal::rewritten_len`]) and the
/// write fills the one packet allocated at that count
/// ([`nal::write_prefixed`]): what is written is FFmpeg's rewrite
/// (`ff_nal_parse_units`), byte for byte, and a room a byte longer or
/// shorter is answered, not written past nor left short.
#[test]
fn a_rewrite_fills_the_room_counted_of_it_and_no_other() {
  for stream in streams(&[0, 1, 0x26], 9) {
    let expected = rewritten_reference(&stream);
    let len = nal::rewritten_len(&stream, nal::Kept::All);
    assert_eq!(len, expected.len() as u64, "{stream:?}");
    assert_eq!(len, nal_rewritten_bytes(&stream), "{stream:?}");
    let mut room = vec![0xA5_u8; expected.len()];
    assert!(write_rewritten(&stream, nal::Kept::All, &mut room));
    assert_eq!(room, expected, "{stream:?}");
    let mut long = vec![0xA5_u8; expected.len() + 1];
    assert!(!write_rewritten(&stream, nal::Kept::All, &mut long));
    assert_eq!(long[expected.len()], 0xA5, "nothing past the rewrite");
    if let Some(short) = expected.len().checked_sub(1) {
      assert!(!write_rewritten(
        &stream,
        nal::Kept::All,
        &mut vec![0; short]
      ));
    }
  }
}

/// **MP4's `hvc1` sample holds the units FFmpeg's walk keeps** (#94; A22).
/// Under `hvc1` movenc writes a packet's units but its VPSs, SPSs and PPSs
/// (`ff_hevc_annexb2mp4`, `hevc.c` 1204–1250), by a walk of the rewrite's
/// buffer that reads an empty unit's type of the next unit's length and
/// leaves an empty last unit unwalked. What this muxer counts and writes
/// of the packet is that walk's output, over every stream of eight bytes or
/// fewer of a zero, a one, and the first bytes of a VPS, a PPS and a slice.
#[test]
fn mp4s_hvc1_sample_holds_the_units_ffmpegs_walk_keeps() {
  let kept = nal::Kept::HevcSample;
  let written = |stream: &[u8]| {
    let mut room = vec![0xA5_u8; nal::rewritten_len(stream, kept) as usize];
    assert!(write_rewritten(stream, kept, &mut room), "{stream:?}");
    room
  };
  let (mut dropped, mut empty) = (0, 0);
  for stream in streams(&[0, 1, 0x40, 0x44, 0x26], 8) {
    let expected = hevc_sample_reference(&stream);
    assert_eq!(written(&stream), expected, "{stream:?}");
    dropped += usize::from(expected.len() < rewritten_reference(&stream).len());
    empty += usize::from(expected.windows(4).any(|len| len == [0; 4]));
  }
  assert!(
    dropped > 1000 && empty > 50,
    "the streams reach the walk's turns: {dropped} dropped of, {empty} of an empty unit"
  );

  // The parameter sets dropped, the units around them kept in their order.
  let aud = [0x46, 0x01, 0x50];
  let slice = [0x26, 0x01, 0xAF, 0x08];
  let sei = [0x4E, 0x01, 0x05];
  let stream = start_coded(&[
    &aud,
    &[0x40, 0x01, 0x0C],
    &[0x42, 0x01, 0x01],
    &sei,
    &[0x44, 0x01, 0xC0],
    &slice,
  ]);
  assert_eq!(
    written(&stream),
    [
      &[0, 0, 0, 3][..],
      &aud,
      &[0, 0, 0, 3],
      &sei,
      &[0, 0, 0, 4],
      &slice
    ]
    .concat()
  );
  // An empty unit before a VPS: its type is read of the VPS's length, whose
  // first byte is zero, and it is written, of no bytes; the VPS is not.
  assert_eq!(written(&[0, 0, 1, 0, 0, 1, 0x40, 0x01]), [0, 0, 0, 0]);
  // An empty last unit — a start code and a zero at the stream's end — is
  // not walked, and one before it is.
  assert_eq!(
    written(&[0, 0, 1, 0x26, 0, 0, 1, 0]),
    [0, 0, 0, 1, 0x26],
    "the last, of no bytes, not written"
  );
  assert_eq!(
    nal::rewritten_len(&[0, 0, 1, 0x26, 0, 0, 1, 0], nal::Kept::All),
    5 + 4,
    "which the whole rewrite writes"
  );
  // A packet of parameter sets alone writes a sample of no bytes.
  assert_eq!(
    nal::rewritten_len(
      &start_coded(&[&[0x40, 0x01], &[0x42, 0x01], &[0x44, 0x01]]),
      kept
    ),
    0
  );
}

/// **A configuration is identified by the record libavformat holds**
/// (#94). libavformat holds a track's record where this muxer makes it,
/// and compares a packet's new configuration with it as records
/// (`movenc.c` 7047–7054; `flvenc.c` 1259): two Annex B configurations
/// that differ in what a record does not hold — a start code's length, a
/// unit it leaves out — are one ([`nal::Form::same`]), and FLV's fold of a
/// configuration is the fold of its record, never held
/// ([`record_identity`]).
#[test]
fn a_configuration_is_identified_by_the_record_libavformat_holds() {
  let sps: &[u8] = &[0x67, 66, 0, 31, 0xAA];
  let pps: &[u8] = &[0x68, 0xCE];
  let three = [&[0, 0, 1][..], sps, &[0, 0, 1], pps].concat();
  let four = start_coded(&[sps, pps]);
  let delimited = start_coded(&[&[0x09, 0xF0], sps, pps]);
  let other = start_coded(&[sps, &[0x68, 0xCF]]);
  let bare = start_coded(&[sps]);
  let form = nal::Form::Avcc;
  assert!(form.same(&three, &four) && form.same(&delimited, &four));
  assert!(!form.same(&other, &four));
  assert!(!form.same(&bare, &bare), "no record, none the same");

  let own = Some(OwnRecords {
    form,
    converts_new: true,
    out_of_band: None,
  });
  let identity = |config: &[u8]| record_identity(own, CodecId::H264, config);
  let as_it_is = |config: &[u8]| (config.len() as u64, config_fold(CONFIG_SEED, config));
  let made = form.record(&four).expect("a record");
  let mut record = vec![0_u8; made.len()];
  assert!(made.write(&mut record));
  // The record's, folded in the runs it is written in.
  assert_eq!(identity(&four), as_it_is(&record));
  assert_eq!(identity(&three), identity(&four));
  assert_eq!(identity(&delimited), identity(&four));
  assert_ne!(identity(&other), identity(&four));
  // A record is held as it is, as is a configuration no record is made
  // of, and one of a track whose records are libavformat's.
  assert_eq!(identity(&record), as_it_is(&record));
  assert_eq!(identity(&bare), as_it_is(&bare));
  assert_eq!(record_identity(None, CodecId::H264, &four), as_it_is(&four));
}

/// `units`, each behind its 4-byte length.
fn length_prefixed(units: &[&[u8]]) -> Vec<u8> {
  units
    .iter()
    .flat_map(|unit| [&(unit.len() as u32).to_be_bytes()[..], unit].concat())
    .collect()
}

/// **The units an access unit opens on stay first** (Claude's review of
/// 66572c8, 19; H.266, 7.4.2.4.3: an AUD "shall be the first NAL unit of
/// the AU", an OPI "the first NAL unit following the AUD NAL unit, if any,
/// and otherwise ... the first NAL unit of the AU"): the units put before a
/// packet's own are written after its leading AUD and the OPI after it,
/// each kept, and before every other — an OPI that follows another unit,
/// an AUD that is not the first, a parameter set — the room filled
/// exactly, a byte short or long answered. With nothing put before them,
/// the packet's units are written in their order.
#[test]
fn the_units_an_access_unit_opens_on_stay_first() {
  let header = |kind: u8| [0, kind << 3 | 1];
  let (aud, opi) = (
    [&header(20)[..], &[0x28]].concat(),
    [&header(12)[..], &[0x80]].concat(),
  );
  let (sps, picture) = (
    [&header(15)[..], &[0x00, 0x80]].concat(),
    [&header(7)[..], &[0x5A, 0x80]].concat(),
  );
  let aps = [&header(17)[..], &[0x02, 0x80]].concat();
  let put = length_prefixed(&[&aps]);
  for (units, leading) in [
    (vec![&aud, &opi, &sps, &picture], 2),
    (vec![&aud, &sps, &picture], 1),
    (vec![&opi, &picture], 1),
    (vec![&sps, &picture], 0),
    (vec![&sps, &aud, &picture], 0),
    (vec![&aud, &sps, &opi, &picture], 1),
    (vec![&picture], 0),
  ] {
    let units: Vec<&[u8]> = units.into_iter().map(Vec::as_slice).collect();
    let bytes = start_coded(&units);
    assert_eq!(nal::leading(&bytes).count(), leading, "{units:?}");
    let expected = [
      length_prefixed(&units[..leading]),
      put.clone(),
      length_prefixed(&units[leading..]),
    ]
    .concat();
    let len = nal::rewritten_len(&bytes, nal::Kept::All) as usize + put.len();
    assert_eq!(len, expected.len(), "{units:?}");
    let prefix = |room: &mut [u8]| {
      room.copy_from_slice(&put);
      true
    };
    let mut room = vec![0xA5_u8; len];
    assert!(nal::write_prefixed(
      &bytes,
      nal::Kept::All,
      put.len(),
      prefix,
      &mut room
    ));
    assert_eq!(room, expected, "{units:?}");
    for wrong in [len - 1, len + 1] {
      let mut room = vec![0xA5_u8; wrong];
      assert!(
        !nal::write_prefixed(&bytes, nal::Kept::All, put.len(), prefix, &mut room),
        "{units:?}: a room of {wrong}"
      );
    }
    let mut room = vec![0xA5_u8; len - put.len()];
    assert!(nal::write_prefixed(
      &bytes,
      nal::Kept::All,
      0,
      |_| false,
      &mut room
    ));
    assert_eq!(room, length_prefixed(&units), "{units:?}: nothing put");
  }
  // Under an entry whose samples hold no set, the sets are dropped after
  // the leading units are written.
  let units: Vec<&[u8]> = vec![&aud, &sps, &picture];
  let bytes = start_coded(&units);
  let kept = nal::Kept::OutOfBand(nal::Sets::Vvc);
  let mut room = vec![0_u8; nal::rewritten_len(&bytes, kept) as usize + put.len()];
  assert!(nal::write_prefixed(
    &bytes,
    kept,
    put.len(),
    |room| {
      room.copy_from_slice(&put);
      true
    },
    &mut room
  ));
  assert_eq!(
    room,
    [
      length_prefixed(&[&aud]),
      put.clone(),
      length_prefixed(&[&picture])
    ]
    .concat()
  );
}

/// **A record's APS a packet replaces in band is named by its type and
/// identifier** (Claude's review of 66572c8, 23; H.266, 7.3.2.6, 7.4.3.5): a
/// prefix or suffix APS of a record APS's `aps_params_type` and
/// `aps_adaptation_parameter_set_id` whose content, the bytes after its header,
/// differs replaces it — its bit, of type `t` and identifier `i`, at
/// `t * 32 + i` — so that no later IRAP picture is written with the record's
/// copy; one of the same content, of another identifier or type, or of a
/// reserved type decoders ignore, replaces none. One of the record's content,
/// prefix or suffix, restores a key replaced before (Claude's review of
/// 33d2977, O1), the packet's APSs taken in order; the other keys replaced
/// before stay so.
#[test]
fn a_records_aps_a_packet_replaces_is_named_by_type_and_identifier() {
  let aps =
    |kind: u8, params: u8, id: u8, body: u8| vec![0, kind << 3 | 1, params << 5 | id, body, 0x80];
  let stated = length_prefixed(&[&aps(17, 0, 3, 0x11), &aps(17, 1, 0, 0x22)]);
  let after =
    |before: u128, units: &[&[u8]]| nal::stated_aps_replaced(&stated, before, &start_coded(units));
  let replaced = |units: &[&[u8]]| after(0, units);
  let picture: &[u8] = &[0, 7 << 3 | 1, 0x5A, 0x80];
  assert_eq!(replaced(&[picture]), 0);
  assert_eq!(
    replaced(&[&aps(17, 0, 3, 0x11), picture]),
    0,
    "the same bytes"
  );
  assert_eq!(replaced(&[&aps(17, 0, 3, 0x12), picture]), 1 << 3);
  assert_eq!(
    replaced(&[picture, &aps(18, 0, 3, 0x12)]),
    1 << 3,
    "a suffix APS"
  );
  assert_eq!(
    replaced(&[picture, &aps(18, 0, 3, 0x11)]),
    0,
    "a suffix APS of the record's content"
  );
  assert_eq!(replaced(&[&aps(17, 1, 0, 0x23)]), 1 << 32, "LMCS's");
  assert_eq!(
    replaced(&[&aps(17, 0, 3, 0x12), &aps(17, 1, 0, 0x23)]),
    1 << 3 | 1 << 32
  );
  assert_eq!(replaced(&[&aps(17, 0, 4, 0x12)]), 0, "another identifier");
  assert_eq!(replaced(&[&aps(17, 2, 3, 0x12)]), 0, "another type");
  assert_eq!(replaced(&[&aps(17, 7, 3, 0x12)]), 0, "a reserved type");
  assert_eq!(
    nal::stated_aps_replaced(&[], 0, &start_coded(&[&aps(17, 0, 3, 0x12)])),
    0
  );
  // Replaced before: restored by the record's content, prefix or suffix;
  // kept by another content, or by none.
  let both = 1 << 3 | 1 << 32;
  assert_eq!(after(both, &[picture]), both, "kept");
  assert_eq!(
    after(both, &[&aps(17, 0, 3, 0x11), picture]),
    1 << 32,
    "restored, the other kept"
  );
  assert_eq!(
    after(1 << 3, &[picture, &aps(18, 0, 3, 0x11)]),
    0,
    "restored by a suffix APS"
  );
  assert_eq!(
    after(1 << 3, &[&aps(17, 0, 3, 0x13), picture]),
    1 << 3,
    "replaced again"
  );
  assert_eq!(
    after(1 << 3, &[&aps(17, 0, 4, 0x11), &aps(17, 2, 3, 0x11)]),
    1 << 3,
    "another identifier or type of the record's content"
  );
  assert_eq!(
    after(0, &[&aps(17, 0, 3, 0x12), picture, &aps(18, 0, 3, 0x11)]),
    0,
    "replaced, then restored"
  );
  assert_eq!(
    after(
      1 << 3,
      &[&aps(17, 0, 3, 0x11), picture, &aps(18, 0, 3, 0x12)]
    ),
    1 << 3,
    "restored, then replaced"
  );
}

/// **A record's APSs are copied key by key** (Claude's review of 9672356,
/// 26; H.266, 7.4.3.5): of the stated APSs, a copy leaves out each whose
/// type and identifier the skip holds — its bytes counted and written
/// alike — and a packet's own keys are its prefix APSs', not its suffix
/// APSs' nor a reserved type's.
#[test]
fn a_copy_leaves_out_the_apss_of_the_keys_it_skips() {
  let aps =
    |kind: u8, params: u8, id: u8, body: u8| vec![0, kind << 3 | 1, params << 5 | id, body, 0x80];
  let (alf, lmcs, reserved) = (
    aps(17, 0, 3, 0x11),
    aps(17, 1, 0, 0x22),
    aps(17, 7, 3, 0x33),
  );
  let stated = length_prefixed(&[&alf, &lmcs, &reserved]);
  for (skip, kept) in [
    (0, vec![&alf, &lmcs, &reserved]),
    (1 << 3, vec![&lmcs, &reserved]),
    (1 << 32, vec![&alf, &reserved]),
    (1 << 3 | 1 << 32, vec![&reserved]),
    (1 << 4 | 1 << 64, vec![&alf, &lmcs, &reserved]),
  ] {
    let expected = length_prefixed(&kept.iter().map(|unit| unit.as_slice()).collect::<Vec<_>>());
    assert_eq!(
      nal::stated_in_band_len(&stated, skip),
      expected.len() as u64,
      "{skip:#x}"
    );
    let mut room = vec![0; expected.len()];
    assert!(nal::write_stated_in_band(&stated, skip, &mut room));
    assert_eq!(room, expected, "{skip:#x}");
    let mut short = vec![0; expected.len().saturating_sub(1)];
    assert!(
      expected.is_empty() || !nal::write_stated_in_band(&stated, skip, &mut short),
      "{skip:#x}: a room too short not filled"
    );
  }
  let picture: &[u8] = &[0, 7 << 3 | 1, 0x5A, 0x80];
  for (units, own) in [
    (vec![picture], 0),
    (vec![&alf, picture], 1 << 3),
    (vec![&alf, &lmcs, picture], 1 << 3 | 1 << 32),
    (vec![picture, &aps(18, 0, 3, 0x11)], 0),
    (vec![&reserved, picture], 0),
    (vec![&aps(17, 2, 7, 0x44), picture], 1 << 71),
  ] {
    let units: Vec<&[u8]> = units.iter().map(|unit| &unit[..]).collect();
    assert_eq!(nal::own_aps(&start_coded(&units)), own, "{units:02x?}");
  }
}

/// **An IRAP picture ends a hold where it carries every set it reads**
/// (Claude's review of 9672356, 25): the PPS its slices or picture header
/// name, the SPS that PPS names, and the VPS that SPS names — HEVC's
/// always, VVC's where it names one; not where any is missing, a slice
/// names another, no unit names a PPS, or a unit breaks before its name.
#[test]
fn an_irap_picture_shows_the_sets_it_reads() {
  type Case<'a> = (&'a str, Vec<&'a [u8]>, bool);
  let check = |sets: nal::Sets, cases: &[Case<'_>]| {
    for (what, units, carries) in cases {
      assert_eq!(
        sets.carries_what_it_reads(&start_coded(units)),
        *carries,
        "{sets:?}: {what}"
      );
    }
  };
  // H.264: SPSs 0 and 1; PPSs 0 and 1, each naming SPS 0; IDR slices of
  // first_mb_in_slice 0 and slice_type 7, reading PPS 0 or 1.
  let (sps0, sps1): (&[u8], &[u8]) = (&[0x67, 0x64, 0, 0x1F, 0x80], &[0x67, 0x64, 0, 0x1F, 0x40]);
  let (pps0, pps1): (&[u8], &[u8]) = (&[0x68, 0xCE], &[0x68, 0x58]);
  let (idr0, idr1): (&[u8], &[u8]) = (&[0x65, 0x88, 0x80], &[0x65, 0x88, 0x40]);
  let (aud, sei): (&[u8], &[u8]) = (&[0x09, 0xF0], &[0x06, 0x05, 0x80]);
  check(
    nal::Sets::Avc,
    &[
      ("its sets", vec![sps0, pps0, idr0], true),
      (
        "behind an AUD, an SEI between",
        vec![aud, sps0, pps0, sei, idr0, idr0],
        true,
      ),
      ("of no sets", vec![aud, idr0], false),
      ("its SPS alone", vec![sps0, idr0], false),
      ("its PPS alone", vec![pps0, idr0], false),
      ("a slice reading another PPS", vec![sps0, pps0, idr1], false),
      (
        "two slices, one reading another PPS",
        vec![sps0, pps0, idr0, idr1],
        false,
      ),
      ("that PPS, naming SPS 0", vec![sps0, pps1, idr1], true),
      ("SPS 1 alone", vec![sps1, pps1, idr1], false),
      ("no slice", vec![sps0, pps0], false),
      ("a slice that breaks", vec![sps0, pps0, &[0x65]], false),
      (
        "a later slice that breaks",
        vec![sps0, pps0, idr0, &[0x65]],
        false,
      ),
    ],
  );
  // HEVC: VPSs 0 and 1; an SPS of VPS 0 and identifier 0, of no zeros to
  // escape; PPSs 0 and 1 naming it; IDR slices reading PPS 0 or 1.
  let (vps0, vps1): (&[u8], &[u8]) = (&[0x40, 0x01, 0x0C, 0x01], &[0x40, 0x01, 0x1C, 0x01]);
  let sps: &[u8] = &[
    0x42, 0x01, 0x01, 0x01, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x5D, 0xA0,
  ];
  let (pps0, pps1): (&[u8], &[u8]) = (&[0x44, 0x01, 0xC0], &[0x44, 0x01, 0x58]);
  let (idr0, idr1): (&[u8], &[u8]) = (&[0x26, 0x01, 0xA0], &[0x26, 0x01, 0x90]);
  let aud: &[u8] = &[0x46, 0x01, 0x50];
  check(
    nal::Sets::Hevc,
    &[
      ("its sets", vec![aud, vps0, sps, pps0, idr0], true),
      ("of no VPS", vec![sps, pps0, idr0], false),
      ("of another VPS", vec![vps1, sps, pps0, idr0], false),
      ("of no PPS", vec![vps0, sps, idr0], false),
      ("of no sets", vec![aud, idr0], false),
      (
        "a slice reading another PPS",
        vec![vps0, sps, pps0, idr1],
        false,
      ),
      ("that PPS", vec![vps0, sps, pps1, idr1], true),
      (
        "a later slice that breaks",
        vec![vps0, sps, pps0, idr0, &[0x26, 0x01]],
        false,
      ),
    ],
  );
  // VVC: SPSs of VPS 0 and of VPS 2; VPS 2; PPSs 0 and 1 naming SPS 0;
  // IDR slices holding their picture headers, reading PPS 0 or 1; a
  // picture header unit reading PPS 0, and a slice that holds none. No
  // unit ends in a zero byte, which Annex B's reading takes for a
  // trailing zero.
  let (sps, sps_of_vps): (&[u8], &[u8]) = (&[0, 0x79, 0x00, 0x80], &[0, 0x79, 0x02, 0x80]);
  let vps: &[u8] = &[0, 0x71, 0x20];
  let (pps0, pps1): (&[u8], &[u8]) = (&[0, 0x81, 0x00, 0x08], &[0, 0x81, 0x04, 0x08]);
  let (idr0, idr1): (&[u8], &[u8]) = (&[0, 0x41, 0xC4], &[0, 0x41, 0xC2]);
  let (ph, bare): (&[u8], &[u8]) = (&[0, 0x99, 0x88], &[0, 0x41, 0x40]);
  check(
    nal::Sets::Vvc,
    &[
      ("its sets", vec![sps, pps0, idr0], true),
      ("of no sets", vec![idr0], false),
      ("its SPS alone", vec![sps, idr0], false),
      ("a slice reading another PPS", vec![sps, pps0, idr1], false),
      ("that PPS", vec![sps, pps1, idr1], true),
      ("its picture header a unit", vec![sps, pps0, ph, bare], true),
      (
        "its picture header a unit, of no PPS",
        vec![sps, ph, bare],
        false,
      ),
      ("no unit naming a PPS", vec![sps, pps0, bare], false),
      (
        "an SPS naming a VPS not carried",
        vec![sps_of_vps, pps0, idr0],
        false,
      ),
      ("that VPS carried", vec![vps, sps_of_vps, pps0, idr0], true),
      (
        "a later slice that breaks",
        vec![sps, pps0, idr0, &[0, 0x41]],
        false,
      ),
    ],
  );
}
