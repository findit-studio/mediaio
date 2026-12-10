//! The FFmpeg muxer: `mediaencode`'s [`Muxer`] face over libavformat.
//!
//! [`FfmpegMuxer`] writes a container — any libavformat names, by its
//! short name ([`ContainerName`]) — into a caller's `Write + Seek`, from
//! the track table a remux collects: one
//! [`TrackDescription`] per track, each carrying the [`CodecTicket`] its
//! codec parameters are rebuilt from, an attachment track carrying its
//! one file. Packets are copied into libavformat, never lent
//! ([`mediaio_ffmpeg::output`]) — or, of an H.264, HEVC or VVC track whose
//! Annex B this muxer converts itself, written into the packet libavformat
//! is handed, each unit behind its length ([`OwnRecords`]).
//!
//! **This module holds no `unsafe`.** It reaches FFmpeg through the base
//! alone: the muxing context ([`mediaio_ffmpeg::output::Output`], whose
//! documentation carries the census — what it owns and frees on every
//! road, every `unsafe` read and write, every FFmpeg call and whose its
//! failures are), the codec ids' descriptor reads (`CodecId::intra_only`,
//! `CodecId::bits_per_sample`), and the side-data names
//! ([`packet_side_data_name`](mediaio_ffmpeg::extras::packet_side_data_name)).
//! What it refuses before any of them is reached is its own, by name
//! ([`FfmpegMuxRefusal`], [`MuxOpenError`]).
//!
//! # Opening: refusals by name, losses in a report
//!
//! [`CarrierMuxer::open`] judges the whole table before it writes a byte.
//! What the container cannot take at all is refused by name, and nothing
//! is written ([`MuxOpenError`]): a codec the muxer says it cannot store,
//! an attachment Matroska could not label, a chapter whose span runs
//! backwards. What the container can take only by dropping something is
//! written, and what it drops is **reported** ([`MuxReport`]): an
//! attachment MP4 has no place for, a language MP4 cannot spell, a
//! disposition flag the container has no field for.
//!
//! The report follows each track's **road**, as the roads keep different
//! fields: a timed stream keeps its language and the flags its container
//! has fields for; an attachment Matroska writes keeps its file, filename,
//! MIME type and language, but no flag; MP4's cover keeps its picture
//! alone, and reads back as an attached picture — its filename, MIME
//! type, language and other flags are each reported
//! ([`Uncarried::Filename`], [`Uncarried::MimeType`]).
//!
//! A muxer opens only where this release writes it — the MOV family's MP4,
//! MOV, iPod and AVIF, Matroska and WebM, MPEG-TS, FLV, IVF, WAV and
//! Wave64, and the common raw streams (table H), the modern formats the
//! owner keeps (R21) — and any other is refused at open by the name
//! libavformat resolves it to ([`MuxOpenError::ContainerNotSupported`]);
//! Ogg and MP3, audited, are withheld, refused by name and the reason until
//! the project's own Ogg and MPEG audio writers land
//! ([`MuxOpenError::ContainerWithheld`]).
//! A container is known by that
//! muxer, never by the name's spelling: libavformat matches a name
//! case-insensitively, so `MP4` opens MP4's muxer and meets every rule
//! MP4's does. The report covers each by its census: tables A to G for
//! MP4 and Matroska, table H for each other, an attachment written by
//! Matroska alone, and MP4's cover.
//!
//! # Writing: the face's refusals, then the container's
//!
//! Every write keeps the face's rules — the track exists and is of the
//! packet's kind, it carries the decode time its track is ordered by,
//! which does not go back ([`check_decode_order`]), and it is not
//! presented before it is decoded — each refused as a [`MuxRefusal`]
//! with the packet handed back. The presentation rule is judged as
//! libavformat judges it, on the counts it is handed in the stream's own
//! time base ([`check_presentation_order`] over those counts), so two
//! times a hair apart that count to one tick are written, as a stream
//! copy writes them; its refusal names the times the packet carries.
//! The counts come first: a time the stream cannot count — past `i64`,
//! or landing on libavformat's no-timestamp value — is refused by the
//! muxer's own name ([`FfmpegMuxRefusal::Unrepresentable`], in
//! [`MuxError::Backend`]). Then the container's own rule: a container
//! without `AVFMT_TS_NONSTRICT` needs a video or audio stream's decode
//! times strictly increasing, which libavformat would refuse only after
//! taking the packet; this muxer refuses the repeat first, by its own
//! name ([`FfmpegMuxRefusal::RepeatedDts`]), and hands the packet back.
//!
//! # The packet-rule table
//!
//! libavformat interleaves the packets it is handed before its muxer sees
//! them, so a muxer that refuses a packet does so after taking it, and
//! often while writing another. This muxer accounts for every rule
//! libavformat applies on its packet path in the containers it knows —
//! the generic checks and timestamp computation (`libavformat/mux.c`),
//! MP4's (`movenc.c`) and Matroska's and WebM's (`matroskaenc.c`), at
//! FFmpeg 9.0.1 — and maps each to exactly one of three:
//!
//! - **refused by name**, before libavformat is handed anything, the
//!   packet untouched: a timing rule as a [`FfmpegMuxRefusal`] variant,
//!   a rule over the packet's bytes or side data as
//!   [`FfmpegMuxRefusal::Payload`] and its [`PayloadRule`], and a track
//!   the container cannot write at all as a [`MuxOpenError`] at open;
//! - **reported**, where the container writes a track's packets in its
//!   own form ([`Uncarried::Rewritten`] and its [`Rewrite`]): at open, or,
//!   for what only the packets show — MP4's durations, where they do not
//!   abut — as it is learned ([`CarrierMuxer::report`]);
//! - **passed through**, written and read back as handed over.
//!
//! Every other audited container keeps the generic rules — duration, key
//! frame and decode order, and libavformat's shift of early times — the
//! rules of every filter it inserts (table B), and its own, by its census
//! (table H).
//!
//! # The automatic filters
//!
//! libavformat's automatic bitstream filters are on, as libavformat and
//! `ffmpeg -c copy` have them (`AVFMT_FLAG_AUTO_BSF`,
//! `libavformat/options_table.h` 42): container-level conversions that lose
//! nothing of what a decoder reads, each named for its track
//! ([`Uncarried::Filtered`], [`AutomaticFilter`]) — at open, where open
//! decides it, else at the write of the packet that inserts it —
//!
//! - the MOV family — AVIF aside — and Matroska strip AAC's ADTS
//!   headers where the track states no configuration, making it from the
//!   first frame's header, and FLV and LATM where the track's first packet
//!   is ADTS;
//! - the MOV family — AVIF aside — Matroska, WebM and IVF join
//!   VP9's hidden frames, with the next frame the stream shows, into
//!   superframes;
//! - Matroska joins PGS segments into display sets;
//! - IVF and OBU put temporal delimiters before AV1's temporal units; FLV
//!   makes a configuration from the parameter sets of H.264, HEVC, VVC, AV1
//!   or MPEG-4 that states none; MPEG-TS and the raw muxers rewrite
//!   length-prefixed H.264, HEVC or VVC as Annex B.
//!
//! **The first packet decides.** libavformat inserts most filters when it
//! writes a track's first packet, and never later: every muxer's
//! `check_bitstream` answers 1 or the insertion's answer, which settles the
//! track (`check_bitstream`, `mux.c` 1056–1073; table B's greps): VP9's and
//! PGS's always, AAC's only where that packet opens with an ADTS header
//! (`movenc.c` 9138–9151; `matroskaenc.c` 3630–3646), the Annex B
//! conversions only where it is length-prefixed. On an AAC track the first
//! packet decides as it does for libavformat — an ADTS first packet
//! inserts the filter, which MP4 and Matroska take one ADTS frame a packet
//! of ([`PayloadRule::AdtsFrame`]); a raw one none, after which MP4 and
//! Matroska refuse an ADTS packet ([`PayloadRule::AdtsHeader`]) — on a
//! track with no configuration in MP4 and Matroska too, whose first packet
//! must then bring one: an ADTS frame, or a configuration's packet of new
//! extradata, which inserts no filter (R9: the coordinator's ruling 4a;
//! [`PayloadRule::ConfigurationAbsent`]) — and the filter it inserts is
//! named at its write, once. What a
//! filter would refuse after taking it is refused first, by name
//! ([`PayloadRule::Superframe`], [`PayloadRule::PgsSegments`],
//! [`PayloadRule::AdtsFrame`]), every packet it puts out is sized before any
//! of it is handed over (table B), and every mirror of libavformat's timing
//! and the container's moves on what a filter puts out now, in the times
//! each packet it puts out carries — never on what it takes ([`Emits`];
//! the mirrors, table B): a packet a filter holds meets none of the rules
//! of its times until a packet put out carries them — PGS's display set, at
//! its end segment's packet, in its presentation segment's packet's times
//! — and a hidden VP9 frame's are dropped. PGS's open display sets this
//! muxer holds itself, and hands to libavformat whole at the packet that
//! completes them, so that nothing reaches FFmpeg's filter that a later
//! refusal would leave there ([`CarrierMuxer::take_held`]).
//!
//! A caller turns them off ([`MuxOptions::set_automatic_filters`]), and no
//! filter is then inserted at a first packet: AAC with no configuration is
//! taken in MP4 and Matroska where its first packet brings its
//! configuration as new extradata ([`PayloadRule::ConfigurationAbsent`]
//! where it does not) and refused at open elsewhere
//! ([`MuxOpenError::ConfigurationMissing`]), an ADTS packet anywhere
//! ([`PayloadRule::AdtsHeader`]). A filter a muxer inserts at its
//! start runs either way — IVF's VP9 superframes (`ivf_init`, `ivfenc.c`
//! 42) — and is mirrored and reported either way.
//!
//! # The side-data table
//!
//! libavformat's generic packet path reads no packet side data
//! (`libavformat/mux.c` in FFmpeg 9.0.1); each container writes the kinds
//! it has a place for, and no other. A kind a container does not write so
//! that it reads back as itself is reported for its track, by name, when
//! the first packet carrying it is written ([`Uncarried::SideData`],
//! [`SideDataFate::Dropped`]); a kind whose fate the source does not settle
//! — where it depends on a later packet, or on where the packet lies — is
//! reported as possibly dropped ([`SideDataFate::PossiblyDropped`]). An
//! entry that says nothing — empty, or skip samples of zeros — loses
//! nothing.
//!
//! | kind | MP4 (`movenc.c`) | Matroska, WebM (`matroskaenc.c`) |
//! |---|---|---|
//! | new extradata | kept: a sample description from the packet on, or the configuration of a track that had none (7044–7074, 7412–7428); on a configuration's packet of no payload — MPEG-4 ALS's, AAC's, AV1's, FLAC's — the current description's configuration rewritten, the samples before it too, which a later one's replaces: possibly dropped, the packet's other side data dropped with it (7412–7441); dropped where the codec's sample entry reads none of it (grep G19): AC-3's and E-AC-3's, whose configuration is MP4's own parse of the frames (418–462, 612–666), APV's, its parse of the packets (1725–1738), PCM's, TTML's and GoPro metadata's, whose entries hold no configuration (1520–1528, 2259–2278, 3153–3163) | AAC, FLAC (Matroska): possibly dropped — it rewrites the track's one configuration, which a later packet's replaces (3065–3097), AAC's refused where the header reserved no output sampling frequency ([`PayloadRule::NewExtradata`]); a configuration's packet of no payload taken so, no block written (3266–3268); any other: dropped, unless it is the track's own (3098–3115) |
//! | skip samples | possibly dropped: the end skip trims the track's end in the edit list from the last packet alone, the start skip and the reasons are not read; dropped where the codec fixes no frame's samples (7311–7319, 7333–7342) | an audio track's end skip, as the block's discard padding (2922–2934), and its first packet's start skip where it is the stream's initial padding, written as the codec delay (2089–2104), which the reader puts back (`matroskadec.c` 2896–2901): kept; else dropped |
//! | producer reference time | dropped: written only into fragments, with `write_prft` set (6034–6102, 7365–7369) | dropped |
//! | WebVTT identifier, settings | dropped | a WebVTT cue's: kept, on lines of their own (2828–2855, 3591–3593); else dropped |
//! | Matroska block additional | dropped | kept where its id — its first eight bytes, big-endian — is 1 (2936–2946); else dropped |
//! | HDR10+, SMPTE 2094 APP5, LCEVC | dropped | a video track's: kept, as ITU-T T.35 block additions (2947–3006) the trailer maps (3418–3443), which the reader turns back into their kinds (`matroskadec.c` 4038–4130); else dropped |
//! | any other | dropped | dropped |
//!
//! **MP4's sample entries and new extradata** (grep G19 of #82): for every
//! codec MP4's tag table holds (`movenc.c` 9230–9290), the writer of its
//! sample entry's configuration and what it reads of the sample
//! description's extradata, which new extradata opens a new description
//! with from its packet on (7044–7074):
//!
//! | codecs | writer | reads the extradata | new extradata |
//! |---|---|---|---|
//! | MPEG-4 Part 2, MPEG-1 and MPEG-2 video, MJPEG, PNG, JPEG 2000, TSCC2 (`mp4v`); AAC, MPEG-4 ALS, MP3, MP2, DTS, Vorbis, QCELP, EVRC (`mp4a`); DVD subtitles (`mp4s`) | `esds` (765–816) | as its decoder-specific information; DVD subtitles' text palette as sixteen YUV colours, which the reader writes back as a palette text of its own (7976–8045; `dvdclut.c` 28–70): reported ([`Rewrite::Configuration`], or [`Rewrite::PaletteMoved`] where the conversion moves a colour), a palette line of fewer than sixteen, the rest written unset, refused ([`MuxOpenError::ConfigurationInvalid`]) — R10, Codex R9 2, L113 | kept; DVD subtitles' refused ([`PayloadRule::NewExtradata`]: a new sample description holds it unconverted) |
//! | H.264, HEVC, VVC, EVC, LCEVC, AVS3 | `avcC`, `hvcC` and `lhvC`, `vvcC`, `evcC`, `lvcC`, `av3c` (1584–1593, 1639–1674, 1706–1723, 1676–1704, 1618–1626) | whole, or parsed into the record; each writer's conditions table C′′′'s ([`MuxOpenError::ConfigurationInvalid`], [`PayloadRule::NewExtradata`]; R10 — L114–L118, L120) | kept |
//! | VP9, AV1, VC-1 | `vpcC`, `av1C`, `dvc1` (1628–1637, 1573–1582, 1186–1201) | parsed, or whole; each writer's conditions table C′′′'s — AV1's R9's ruling 4c (`av1.c` 399–502 — L109), VP9's and VC-1's R10's (L119, L120) | kept |
//! | ALAC, FLAC, Opus, TrueHD | `alac`, `dfLa`, `dOps`, `dmlp` (672–676, 857–938) | whole, or parsed | kept |
//! | Dirac, FFV1, MPEG-H 3D Audio | `glbl` (1203–1210) | whole | kept |
//! | `mov_text` | the entry itself (2281–2282) | whole | kept |
//! | AC-3, E-AC-3 | `dac3`, `dec3` (418–462, 612–666) | none: MP4's parse of the frames | dropped |
//! | APV | `apvC` (1725–1738) | none: its parse of the packets | dropped |
//! | PCM | `ipcm` and `fpcm`: `pcmC`, `chnl`, `srat` (1299–1377, 1520–1528) | none | dropped |
//! | TTML | its namespace alone (2259–2278) | none | dropped |
//! | GoPro metadata | `gpmd` (3153–3163) | none | dropped |
//!
//! A packet whose own side data an automatic filter drops — a hidden VP9
//! frame's, a PGS packet's that holds no presentation segment — has all of
//! it dropped (`vp9_superframe.c` 169; `pgs_frame_merge.c` 132–136), and the first
//! frame AAC's filter converts has its new extradata replaced by the
//! configuration the filter makes (`aac_adtstoasc.c` 98–103).
//!
//! # The preflight census
//!
//! **The rule:** for every byte this muxer hands libavformat, it
//! establishes before the handoff every precondition FFmpeg 9.0.1's
//! consuming code relies on. A check libavformat makes only after it has
//! taken a packet — in a muxer's write, in a bitstream filter, at the
//! trailer — is made here first, and refused by name with the packet
//! untouched; where the check needs the whole stream, the refusal comes at
//! the first packet that decides it. Every change a container makes that
//! the caller did not ask for is reported. The tables below are that
//! census, each row from the source; `movenc.c` and `matroskaenc.c` are
//! `libavformat/`'s, the filters `libavcodec/bsf/`'s.
//!
//! ## A. Packet side data, and what each writer assumes of it
//!
//! Every reader of packet side data in libavformat's writers, by kind; what
//! each assumes of the entry's bytes; and what is held to it here. Every
//! entry reaches libavformat as libavcodec allocates it, its size and 64
//! zeroed bytes of padding behind it (`av_packet_new_side_data`,
//! `libavcodec/packet.c` 231–250), one entry a kind (197–227). The report
//! of what each container keeps is the side-data table above.
//!
//! | kind | read by, and what it assumes | here |
//! |---|---|---|
//! | HDR10+ | Matroska and WebM, a video block's: cast to `AVDynamicHDRPlus` without asking the size (`matroskaenc.c` 2947–2969), then serialized by a function that trusts every count, divides by every denominator, multiplies in `int` and asserts its size (`hdr_dynamic_metadata.c` 237–395); the reader fails the packet over a payload it cannot parse (`matroskadec.c` 4057–4077) | checked exactly — the linked libavutil's size, every count, divisor, product, bit width, unit and flag; the bytes the serializer declares are the bytes it writes, a byte past them leaving Matroska's stack buffer unwritten; and the reader, run over what the writer's exact bit schedule writes, reads back every field ([`mediaio_ffmpeg::hdr_metadata`]) — nothing stricter: the laws hold it to libavutil's own round trip; refused by name, the packet untouched ([`PayloadRule::DynamicHdrPlus`]) |
//! | SMPTE 2094 APP5 | Matroska and WebM, a video block's: cast to `AVDynamicHDRSmpte2094App5` (2970–2990), serialized into an 855-byte buffer by a function that bounds one image's curve count of four (`hdr_dynamic_metadata.c` 563–706) | checked exactly, each image's count among it ([`PayloadRule::DynamicHdrApp5`]) |
//! | LCEVC | Matroska and WebM, a video block's: its size, plus four bytes, copied (2991–3006) | bytes, any size |
//! | Matroska block additional | Matroska and WebM: read at a size of 8 or more (2936–2946) | bytes |
//! | skip samples | Matroska: at 10 or more (2922–2934); MP4: at 10 or more, where the codec fixes a frame's samples (`movenc.c` 7311–7320), refused there below nothing after the packet is taken | bytes; MP4's refusal made first ([`PayloadRule::SkipSamples`]) |
//! | WebVTT identifier, settings | Matroska and WebM, a WebVTT block's: copied by size, their sum with the cue's against `INT_MAX` (2828–2853) | bytes; the cue rule ([`PayloadRule::WebVttCue`]); the sum within the cluster's bound (table B) |
//! | new extradata | MP4: a sample description from the packet on, written by the codec's writer at the trailer (`movenc.c` 7044–7074, 7406–7420), AC-3's, E-AC-3's, APV's, PCM's, TTML's and GoPro metadata's of none of its bytes (grep G19); Matroska: AAC's parsed and fitted to the space its header reserved, FLAC's of the track's length (3065–3097) | table C |
//! | producer reference time | MP4: copied only at its struct's exact size (7365–7369) | bytes |
//! | palette | MOV's raw video alone (7695–7700; `rawutils.c` 82–92, its size checked) — not MP4's | bytes |
//! | IAMF parameters | cast to `AVIAMFParamDefinition` (`iamf_writer.c` 1176–1184), reached only for a stream group's track (`movenc.c` 7594–7603); the muxing context adds no stream group | never reached |
//! | any other | read by no writer of these three containers | bytes |
//! | any, in another container | every reader in libavformat's byte-stream writers bounds its read by the entry's size, or reads inside its zeroed padding: `adtsenc.c` 182, `apngenc.c` 120, `flacenc.c` 291, `flvenc.c` 1256, `framecrcenc.c` 77–161 (each struct only at its exact size), `hashenc.c` 296–309, `latmenc.c` 186, `mp3enc.c` 366, `mpegtsenc.c` 1883 (one byte, inside the padding) and 2087, `nutenc.c` 866–915, `oggenc.c` 665–691, `rawutils.c` 82, `rtpenc.c` 629, `srtenc.c` 63, `webvttenc.c` 68–82; the muxers that write no byte stream of their own (DASH, HLS, segment, tee, FIFO, WHIP) are refused at open; HDR10+ and APP5 are read by none | forwarded as given |
//! | two entries of one kind | libavcodec keeps one: the later's bytes in the earlier's place (`packet.c` 197–227), the earlier dropped unsaid | refused in every container ([`PayloadRule::SideDataRepeated`]) |
//! | the stream's own, coded side data | the ticket's, mirrored from a demuxer's parameters ([`CodecTicket::mirror`] is its only constructor): libavformat's and libavcodec's structs at their own sizes; MP4 casts Dolby Vision's only under the strict compliance "unofficial" (`movenc.c` 2999–3006), which the context never sets; MP4's frame cropping is table C's | — |
//!
//! ## B. The bitstream filters, and the sizes libavformat counts
//!
//! **The filters**, found by the two mechanisms that insert one — every
//! `ff_stream_add_bitstream_filter` call in libavformat, by the function it
//! is in, and every muxer's `check_bitstream` (#82's R5 greps them, with
//! their output): in a muxer's `init` or header, whatever
//! `AVFMT_FLAG_AUTO_BSF` says; in its `check_bitstream`, at a track's first
//! packet and only with it set (`check_bitstream`, `mux.c` 1056–1073), one
//! filter a stream (1301). A filter's own refusals after it takes a packet
//! are silent: libavformat logs them and goes on (1132–1140). The muxers
//! that hand their packets on to others — DASH, segment, tee, WHIP, and
//! every other that writes no byte stream of its own — are refused at open;
//! the muxers nested in a byte stream's — MPEG-TS's ADTS and LATM for raw
//! AAC, RTP MPEG-TS's MPEG-TS, image2pipe's GIF, FITS and AVIF, MP4's TTML
//! writer — insert none this table does not name. Each filter is mirrored
//! by the muxer libavformat resolved ([`Audited::of`] names it), and every
//! packet it puts out is sized before any it is made of is handed over.
//!
//! | filter | inserted by | when, for | what it puts out, and its arithmetic | here |
//! |---|---|---|---|---|
//! | `vp9_superframe` | IVF (`ivf_init`, `ivfenc.c` 42) | its start, whatever the option; VP9 | a superframe of the frames it holds — at most six hidden and the one shown — and its index of their sizes, summed in `unsigned` and allocated by the sum (`vp9_superframe.c` 34–98, 151–155): past 4 GiB the sum wraps and the copy runs past the allocation, below it `av_new_packet` refuses after taking the frames | mirrored with the filters on or off: the run counted wide, a hidden frame refused where no frame shown after it could join the run within the bound, a frame shown where its superframe passes it ([`PayloadRule::SuperframeSize`]); the filter's own refusals ([`PayloadRule::Superframe`]); reported ([`AutomaticFilter::Vp9Superframe`]) |
//! | `vp9_superframe` | Matroska, WebM, the MOV family — MOV, MP4 and iPod, every mode written whose `check_bitstream` is MOV's (`mkv_check_bitstream`, `matroskaenc.c` 3639; `mov_check_bitstream`, `movenc.c` 9147) | the first packet, `AUTO_BSF`; VP9 | as above | as above, with the filters on |
//! | `aac_adtstoasc` | Matroska's video muxer, the MOV family, FLV, LATM (`matroskaenc.c` 3634–3637; `movenc.c` 9144–9145; `flvenc.c` 1491–1493; `latmenc.c` 255–257) | the first packet, `AUTO_BSF`, where it opens with an ADTS header of more than two bytes; AAC | each frame less its header and CRC; the first converted, of channel configuration 0, less the program config element opening its payload too, consumed with no check that it fits, so that a packet the element runs past is put out at a negative size (`aac_adtstoasc.c` 54–96); raw packets passed on a configured track (51–52); its start refuses a configuration libavcodec does not parse (130–144) | MP4 and Matroska: the first packet decides, on a track with no configuration too — ADTS frames alone after an ADTS first one, whole, a configuration's packet of new extradata inserting none (R9: ruling 4a); on a configured one the first packet decides, the frames converted whole, and Matroska's configuration the filter makes within the space its header reserved ([`PayloadRule::NewExtradata`]); another container: the first packet decides; each filter named at its write, its refusals and its output's size held to ([`PayloadRule::AdtsFrame`]) |
//! | `pgs_frame_merge` | Matroska's video muxer (`matroskaenc.c` 3640–3642) | the first packet, `AUTO_BSF`; PGS | display sets — the segments it holds and the packet's, several from one packet — grown by `av_grow_packet`, which refuses past the bound after taking them; each put out at the packet that ends it, in the times of the packet that held its presentation segment; what it holds at the end, written marked corrupt (`pgs_frame_merge.c` 77–83, 93–157) | mirrored: each set counted, with room for its end segment, refused at the packet past which none fits ([`PayloadRule::DisplaySetSize`]); an open set held by this muxer, not FFmpeg's filter, and handed to libavformat whole at the packet that completes it, judged then in the times it is put out in; one no packet completes, handed back on asking ([`CarrierMuxer::take_held`]), else not written, reported ([`Uncarried::Held`]) |
//! | `pcm_rechunk` | DAUD (`daud_init`, `daudenc.c` 44), GXF (`gxf_write_header`, `gxfenc.c` 724), MXF, MXF D-10, MXF OP-Atom (`mxf_init`, `mxfenc.c` 3081) | the start; an audio track — of PCM alone, which libavcodec admits to it (`av_bsf_init`, `libavcodec/bsf.c` 154–170) | packets of a fixed count of samples (`pcm_rechunk.c` 123–186); its start multiplies the channels by the bits per sample in `int`, and refuses a size past `INT_MAX` over it (49–58) | not reached: none of its muxers is written — MXF's three dropped in R21, DAUD and GXF never audited |
//! | `av1_metadata`, `td=insert` | IVF (`ivfenc.c` 46); OBU (`rawenc.c` 572) | IVF's start, whatever the option; OBU's first packet, `AUTO_BSF`; AV1 | the OBUs read and written back by CBS, each unit's write buffer at most `INT_MAX / 8` (`cbs.c` 342–372), the fragment summed in `size_t` (`cbs_av1.c` 1245–1265) and handed on as an `int` (`cbs.c` 472–474), which only shrinks it | nothing to hold; its refusals are the container's own; named at open ([`AutomaticFilter::Av1Metadata`]) |
//! | `eia608_to_smpte436m` | MCC (`mcc_init`, `mccenc.c` 434), MXF (`mxf_init`, `mxfenc.c` 3104) | the start; EIA-608 | one ANC packet of at most 255 bytes, of at most 80 triples (`eia608_to_smpte436m.c` 168–209, 227) | not reached: none of its muxers is written — MXF's dropped in R21, MCC never audited |
//! | `extract_extradata` | FLV (`flvenc.c` 1501) | the first packet, `AUTO_BSF`, no configuration; H.264, HEVC, VVC, AV1, MPEG-4 | the packet less its parameter sets, each sum within the packet's or against `INT_MAX` (`extract_extradata.c` 102–116, 412–419); AV1's unit whose OBUs do not parse refused (`av1_parse.c` 56–97); the configuration it makes replacing the packet's own (`packet.c` 197–212) | nothing to hold; named at open, which its configuration decides ([`AutomaticFilter::ExtractExtradata`]); AV1's refusal mirrored ([`PayloadRule::Obus`]), and the configuration it makes judged as the packet's would be (R9: ruling 4c — L109) |
//! | `h264_mp4toannexb`, `hevc_mp4toannexb`, `vvc_mp4toannexb` | MPEG-TS (`mpegtsenc.c` 2331) and RTP MPEG-TS's MPEG-TS, nested in a context of its own whose option stays on (`rtpenc_mpegts.c` 67); the raw H.264, VVC and HEVC muxers (`rawenc.c` 391, 416, 441) — MXF's and MXF OP-Atom's H.264 too (`mxfenc.c` 3636, 3707–3758), not reached, MXF dropped in R21 | the first packet, `AUTO_BSF` — the nested context's own — of five bytes or more opening on no start code, MPEG-TS's on a 3-byte one where the configuration is length-prefixed; H.264, HEVC, VVC | start codes for lengths, parameter sets before an IDR, counted in 64 bits against `INT_MAX` (`h264_mp4toannexb.c` 291, 420–424; `hevc_mp4toannexb.c` 199–206; `vvc_mp4toannexb.c` 287–294) | nothing to hold; named at the write of the packet that inserts it ([`AutomaticFilter::H264Mp4ToAnnexB`], [`HevcMp4ToAnnexB`](AutomaticFilter::HevcMp4ToAnnexB), [`VvcMp4ToAnnexB`](AutomaticFilter::VvcMp4ToAnnexB)) |
//!
//! **What moves each mirror** (grep G20 of #82): every mirror this muxer
//! keeps of libavformat's timing and of the container's moves on what the
//! track's filter puts out now, in the times each packet put out carries
//! ([`Emits`]) — what `write_packets_from_bsfs` hands on from the filter to
//! `write_packet_common` (`mux.c` 1094–1149) — and never on a packet the
//! filter takes and holds.
//!
//! | mirror | moved by | why |
//! |---|---|---|
//! | libavformat's equal-decode-time rule ([`FfmpegMuxRefusal::RepeatedDts`]) | each packet put out, its decode time | `compute_muxer_pkt_fields` runs on each packet a filter puts out (`mux.c` 557–566, 1094–1149) |
//! | the move of early times and the interleaving's first write ([`Shift`]) | each packet put out, in its times | `handle_avoid_negative_ts` and the interleaving see only what the filter puts out (636–717, 939–1003) |
//! | MP4's `check_pkt` reference (the last sample written, table C″) | the last packet put out, or the joined E-AC-3 sample | `check_pkt` judges each packet MP4 is handed (`movenc.c` 6897–6930) |
//! | the latest decode time handed beside a `mov_text` cue ([`Neighbours`]) | each packet put out | the interleaving's (`mux.c` 939–1003) |
//! | the container's first packet of a track | the first put out | Matroska's start skip (`matroskaenc.c` 2089–2104); MP4's AC-3 configuration (`movenc.c` 424–429) |
//! | the rules of a packet's times — MP4's 32-bit fields, a missing presentation time, a negative duration, a time before the earliest | each packet put out, in its times | the container judges what it is handed |
//! | Matroska's block bound (table B) | each packet put out, and what the filter holds at the least it can come to | the cluster's |
//! | a packet's flags' and side data's fates (the side-data table) | the packet whose own they are, put out now or later | the filter carries or drops them (`vp9_superframe.c` 169; `pgs_frame_merge.c` 132–136) |
//! | the face's decode order | every packet offered, held or not | the face's own rule, not libavformat's |
//!
//! A filter that holds packets inside FFmpeg can lose none to a later
//! refusal: VP9's superframe takes the times of the frame that completes it
//! (`vp9_superframe.c` 163–175), so no rule judged then depends on a held
//! frame's, each held frame's size is judged at its own packet against the
//! least a completion comes to, and the filter drops, never writes, what it
//! holds at the end (198–207, reported); MP4's E-AC-3 join is MP4's own,
//! judged at the run's first packet against a reference no other packet
//! moves (table C″), and freed at the trailer, reported at open. PGS's
//! filter writes what it holds at the end marked corrupt, in the times of a
//! packet a later refusal may leave before the earliest: so this muxer
//! holds PGS's open sets itself.
//!
//! **The sizes libavformat counts**, every size the packet path computes in
//! 32 bits, with the bound held here — libavcodec's largest packet
//! ([`PACKET_BYTES_MAX`], `INT_MAX` less the padding, less one) unless
//! another is named. Each bound is counted in `u64` before anything is
//! handed over.
//!
//! | what | where, and its arithmetic | here |
//! |---|---|---|
//! | the Annex B rewrite | MP4 (H.264, HEVC, VVC, LCEVC) and Matroska and WebM (H.264, HEVC, VVC) over an Annex B configuration: each start code becomes a 4-byte length, the size summed in an `int` (`nal_parse_units`, `nal.c` 74–111); MP4's HEVC under `hvc1` through a dynamic buffer of at most `INT_MAX` with its padding, walked, its parameter sets dropped (`aviobuf.c` 1281–1311; `hevc.c` 1203–1250) | counted exactly, held to the `int` — under `hvc1`, refused where the buffer's cut takes a unit the walk keeps ([`PayloadRule::RewrittenSize`]; R22, the census of exactness) |
//! | Matroska's cluster | written into a dynamic buffer of at most `INT_MAX`, refused past it and the cluster written cut; a new one once the last passes 5 MiB, two blocks at most written after that check (`matroskaenc.c` 2746–2749, 3213–3271) | each block — the packet as written, or each one its filter puts out, VP9's superframe and PGS's display set with the side data they take, and what the filter holds at the least it can come to — its payload and side data at most half of what is left beside 5 MiB and 64 KiB, less its own elements (`MATROSKA_BLOCK_BYTES_MAX`, [`PayloadRule::ClusterSize`]) |
//! | WebVTT's lines | Matroska and WebM: the cue, its identifier and its settings summed, refused past `INT_MAX` (`matroskaenc.c` 2828–2853) | within the cluster's bound |
//! | MP4's joined TTML | libavcodec's TTML encoder's paragraphs, joined at the trailer into one document in a dynamic buffer and then one packet (`movenc_ttml.c` 236–317) | the document's bytes counted — each paragraph and its element, and the header its configuration and language make — and refused at the paragraph that would pass the bound ([`PayloadRule::DocumentSize`]) |
//! | MPEG-TS's PES payloads (R20, r2) | an H.264, HEVC or VVC picture behind the access unit delimiter MPEG-TS adds and, before an IDR picture of no parameter set, the configuration (`h26x_prefix_aud`, `mpegtsenc.c` 1851–1864; 1958), and Opus behind its control header (2095–2099), each summed in an `int`; an audio packet of at most 2930 bytes held, the next one summed beside it before it is written (2205); and the PES length, the payload, its header's PTS and DTS and three bytes, in an `int` (1669) | each counted exactly as MPEG-TS reads the packet ([`ts_prefixed_bytes`], [`opus_control_bytes`]), and refused past `INT_MAX` ([`PayloadRule::PesSize`]) |
//! | the payload and side data copied in | the copy road's builder refuses a packet marked trusted, side data past 64 entries or 256 KiB, a payload past the muxer's budget ([`PacketLimits`]), and a side-data kind libavcodec does not name — the base's one judgment of what a packet alone decides (`mediaio_ffmpeg::boundary::check_packet_build`) — and `av_new_packet` and `av_packet_new_side_data` refuse past the bound (`libavcodec/packet.c` 83–95, 231–250) | each refused by name with the packet in hand ([`PayloadRule::Trusted`], [`PayloadRule::SideDataBudget`], [`PayloadRule::PayloadTooLarge`], [`PayloadRule::SideDataUnnamed`]); MP4's cover, built after the header, at open ([`MuxOpenError::Cover`]); what is left — an allocation's failure — a fault ([`OutputError::Build`]) |
//!
//! ## C. Each container's checks of each codec
//!
//! Every check MP4's and Matroska's writers make of a track's packets or
//! configuration, by where it is made. A check in a header is made before
//! any packet is taken: where this muxer does not refuse its input first,
//! it is libavformat's fault at open ([`MuxOpenError::Fault`] at
//! [`MuxStage::Header`]), and nothing of the caller's packets is lost. A
//! check on the packet path, or in a trailer — MP4 writes its `moov`
//! there, every codec's configuration box with it — is refused here
//! first, by name; where it needs the whole stream, at the first packet
//! that decides it. A configuration is held to what the writer that
//! writes it does with it: where MP4 and FLV write it through a writer and
//! ignore its answer, every failure a configuration of a stream the
//! standards allow can reach is refused by name, and one only a parameter
//! set the standard does not allow reaches rests on the trust model (table
//! C′′′).
//!
//! **MP4, the packet path** (`movenc.c`):
//!
//! | check | source | here |
//! |---|---|---|
//! | a duration or a decode gap past `i32::MAX` ticks — the gap from the last sample MP4 wrote on the track, none before the first; a subtitle's negative duration, which libavformat hands on as it is — another track's it writes as zero, or its own guess (`mux.c` 605–633), reported ([`Rewrite::Durations`]); a composition offset past `i32` | `check_pkt` 6897–6928; 6955–6959 | [`FfmpegMuxRefusal::DurationTooLong`], [`DtsGap`](FfmpegMuxRefusal::DtsGap), [`NegativeDuration`](FfmpegMuxRefusal::NegativeDuration), [`PresentationOffset`](FfmpegMuxRefusal::PresentationOffset); the last sample written, table C″ |
//! | a constant-size audio track's samples — PCM's, counted by its bytes, its bytes a sample by its channels — past `INT_MAX`, of no fragments: summed in an `int` into the sample-size table, and its sample table's one run counted in 32 bits | `ff_mov_write_packet` 7002–7005, 7372; `mov_write_stsz_tag` 228–241; `mov_write_stts_tag` 3241–3256 | [`PayloadRule::SampleCount`] (R11, Q869 L7 — L139); a track of samples of varying size counts one a sample MP4 writes, its packets |
//! | a track's table of samples past what movenc's array of its entries holds — grown 1024 entries at a time through `av_realloc_array`, which libavutil refuses past `INT_MAX` bytes (`max_alloc_size`): 29 826 048 entries of 72 bytes, 33 553 408 of 64 — the write failed after the packet's bytes are in the file; each sample MP4 writes takes an entry: a packet's, an E-AC-3 sample of the frames joined, a `mov_text` cue and the empty samples MP4 makes around it | 7228–7244; `mem.c` 74, 155–159, 217–223 | [`PayloadRule::SampleTable`] (R12, ruled — L149 and the unit law `movs_sample_table_holds_what_its_allocation_does`): a cue track keeping room for its trailer's empty sample, and before a first cue at zero for one another track's packet may make, stricter by that one at most; the chapter track's, a sample a chapter, refused at open ([`MuxOpenError::ChapterCount`]); within it, no box of one track's tables passes 32 bits (the sizes' table below) |
//! | AMR-NB: one frame a packet; ADPCM MS and IMA WAV: a frame size | 6983–7002 | not reached: MP4's tag table holds neither (`codec_mp4_tags`, 9230–9290), refused at open ([`MuxOpenError::CodecNotCarried`]); MOV's mode reaches it, its AMR and ADPCM booked (table H) |
//! | no samples: less than a frame of a sized codec | 7006–7010 | [`PayloadRule::PartialSample`], [`PayloadRule::Empty`] |
//! | the first packet taken as the configuration of H.264, HEVC, VVC, EVC, LCEVC, VP9, TrueHD or DNxHD where none is stated | 7024–7041 | H.264, HEVC, VVC, LCEVC and EVC refused at open ([`MuxOpenError::ConfigurationMissing`]); TrueHD refused at open; VP9's and DNxHD's boxes made from it, written |
//! | new extradata: a sample description from the packet on, each written by its codec's writer at the trailer — AC-3's and E-AC-3's, `dac3` and `dec3`, from MP4's parse of the frames, APV's `apvC` from its packets', PCM's, TTML's and GoPro metadata's entries of no configuration, none of its bytes; MPEG-4 ALS, AAC, AV1 and FLAC's overwriting a configuration stated as none | 7044–7074, 7406–7420; grep G19 | where none of its bytes is written, reported dropped (the side-data table); FLAC's of 34 bytes ([`PayloadRule::FlacStreamInfo`]); Opus's an OpusHead `dOps` takes, H.264's, HEVC's, VVC's and LCEVC's of the track's form — Annex B or not — as the rewrite reads it, AV1's one `ff_isom_write_av1c` writes (R9: ruling 4c — L109) ([`PayloadRule::NewExtradata`]); a track of MPEG-4 ALS, AAC, AV1 or FLAC that states none taken where its first packet brings one, which the trailer writes its sample entry of, and refused where it does not ([`PayloadRule::ConfigurationAbsent`]; R9: ruling 4a — L108) — not AVIF's; each description counted as movenc makes it — one a configuration none of the track's holds, byte for byte, the stream's the first, copied at the header (8745–8765), MPEG-4 ALS's, AAC's, AV1's and FLAC's rewritten in place by a configuration's packet, or by a packet's where the one in use holds none (7412–7429), VP9's of none its first sample (7024–7041), the superframe its filter makes of the frames it held, byte for byte (R14, Codex R13 2 — L152) — and the 1025th refused, which FFmpeg's reader refuses with the whole file past 1024 (`mov_read_stsd`, `mov.c` 3338) ([`PayloadRule::SampleDescriptions`]; R13, Codex R12 1 — L150); each packet judged on borrowed bytes, its refusals made before anything is allocated, the configuration it adds or changes owned alone and applied once it is written (R14, Codex R13 1 — L151) |
//! | AAC framed in ADTS | 7076–7086 | [`PayloadRule::AdtsHeader`], [`PayloadRule::AdtsFrame`] |
//! | the Annex B rewrite | 7087–7158 | reported ([`Rewrite::LengthPrefixed`]); its size, table B |
//! | AV1's OBUs | 7159–7174 | [`PayloadRule::Obus`]; reported ([`Rewrite::ObusFiltered`]) |
//! | AC-3 and E-AC-3: a frame header that parses, dependent frames that tile a first packet, blocks joined into samples of six | 7175–7181; `handle_eac3` 464–610 | [`PayloadRule::Ac3Header`], [`Ac3Substreams`](PayloadRule::Ac3Substreams) (at most 15, `dec3`'s four bits), [`Ac3Blocks`](PayloadRule::Ac3Blocks), [`Ac3SampleSize`](PayloadRule::Ac3SampleSize); the joined samples, table C″; reported ([`Rewrite::Ac3Parsed`]) |
//! | EIA-608's pairs into `cdat` | 7182–7197 | not reached: not in MP4's tag table |
//! | APV's packets read for `apvC` | 7198–7203 | written as given; each frame's information recorded, a PBU type's 256th refused ([`PayloadRule::ApvFrameInfo`]; R11, ruling 2 — L140) |
//! | skip samples that leave less than nothing | 7311–7320 | [`PayloadRule::SkipSamples`] — a joined E-AC-3 sample's at its last packet, table C″ |
//! | VC-1's and TrueHD's sync read from the bitstream | 7344–7348 | reported ([`Rewrite::SyncFromBitstream`]) |
//! | an empty packet, dropped | 7431–7441 | [`PayloadRule::Empty`]; but a configuration's packet — no payload, new extradata — of MPEG-4 ALS, AAC, AV1 or FLAC, whose extradata MP4 takes first as the current sample description's configuration (7412–7428), its duration alone judged (`check_pkt` at 7396): taken, its new extradata reported possibly dropped, no sample counted (L72) |
//! | a cover's one picture, a second ignored | 7606–7618 | the cover road writes one |
//! | `mov_text`'s cue ends | 7625–7656 | [`FfmpegMuxRefusal::CueOrder`]; the samples MP4 makes around the cues, tables C′ and C″; reported ([`Rewrite::CueEnds`]) |
//! | libavcodec's TTML paragraphs, held for one document | 7658–7684 | the one sample MP4 joins them into, table C′; its size, table B; reported ([`Rewrite::ParagraphsJoined`]) |
//! | IAMF's packets; MOV's raw video and palette | 7594–7603; 7688–7720 | not reached: no stream group; MOV's mode alone |
//!
//! **MP4, the trailer** — the `moov`, written at the end (`mov_write_trailer`, 9013–9140):
//!
//! | check | source | here |
//! |---|---|---|
//! | `dac3`: a frame parsed; a bit stream id of 8 or less; a bit rate code | `mov_write_ac3_tag` 424–445 | a track that took no frame refused at `finish` ([`FfmpegMuxRefusal::NoFrame`]) — of a track whose `trak` movenc writes alone (R27, Codex R26 [medium]: one of no sample, which a file of no fragments leaves out of its `moov`, its `dac3` with it, not judged); a first frame past 8 refused there ([`PayloadRule::Ac3BitStreamId`]); every AC-3 frame's code is its frame size code's (`ac3_parser.c` 324) |
//! | `dec3`: a frame parsed | 619–623 | [`FfmpegMuxRefusal::NoFrame`] |
//! | `dfLa`: one 34-byte STREAMINFO | 857–876 | none: the first packet's ([`PayloadRule::ConfigurationAbsent`]; R9: ruling 4a); another: [`MuxOpenError::ConfigurationInvalid`]; new extradata: [`PayloadRule::FlacStreamInfo`] |
//! | `dOps`: an OpusHead, its mapping table where its family names one | 877–910 | [`MuxOpenError::ConfigurationMissing`], [`ConfigurationInvalid`](MuxOpenError::ConfigurationInvalid), [`PayloadRule::NewExtradata`] |
//! | `dmlp`, TrueHD | 911–939 | refused at open: MP4 writes TrueHD only as an experiment ([`MuxOpenError::CodecNotCarried`]) |
//! | `chnl`, PCM's layout | 1299–1340 | [`MuxOpenError::ChannelLayout`] |
//! | `SA3D` | 940–997 | not reached: read from stream metadata the context never sets |
//! | the video configuration boxes — `avcC`, `hvcC`, `lhvC`, `vvcC`, `evcC`, `lvcC`, `apvC`, `vpcC`, `av1C`, `av3c`, `dvc1` | 2880–2930 | their writers' failures are ignored, the box left as far as it was written: each writer's every condition, table C′′′ — refused where a stream the standards allow reaches it, at open and at the packet bringing the configuration ([`MuxOpenError::ConfigurationInvalid`], [`PayloadRule::NewExtradata`]; R9: ruling 4c — L109; R10 — L114–L121); AV1's and MPEG-4 ALS's absence taken where the first packet brings the configuration ([`PayloadRule::ConfigurationAbsent`] where it does not; R9: ruling 4a), ALAC's and AVS3's refused at open ([`MuxOpenError::ConfigurationMissing`]; 672–676, 765–816, 1599–1626) |
//! | frame cropping that leaves no picture | 3024–3036 | [`MuxOpenError::Cropping`] |
//! | Opus's roll groups: each sample's roll distance — the samples before it whose durations reach 80 ms, 3 840 ticks — past 32 answered as invalid, the answer dropped and neither `sgpd` nor `sbgp` of the track written | `mov_preroll_write_stbl_atoms` 3330–3351; 3436 | refused at the packet whose sample passes it, counted as movenc counts it ([`PayloadRule::RollDistance`]; R2) |
//! | TTML's codec tag | 2259–2280 | not reached: the header refuses `dfxp` outside ISMV first (8603–8609), a fault at open |
//! | libavcodec's TTML joined into one document: its header strings, its size | `movenc_ttml.c` 236–317; `ttmlenc.c` 82–122 | [`MuxOpenError::ConfigurationInvalid`]; [`PayloadRule::DocumentSize`] |
//! | the cover: an empty picture skipped | 4823 | table E |
//! | the chapters: a text track and a Nero list | 7727–7815; 5040–5064 | the track's samples, table C′; the report, table E |
//!
//! **MP4, its sample tables' sizes** (R12, ruled: every 32-bit box size
//! movenc writes from a per-sample count, by mechanism) — each written by
//! `update_size`, which writes 32 bits of a size counted in 64 (`movenc.c`
//! 155–163), or of its own 32-bit or `int` sum; each bounded by the track's
//! table of samples ([`PayloadRule::SampleTable`]), so that none of one
//! track passes 32 bits and nothing is refused for its size; the offsets and
//! the `mdat` widen; the boxes that sum every track's do not:
//!
//! | box | its size | at the table's 29 826 048 entries | here |
//! |---|---|---|---|
//! | `stsz` | 20 bytes of samples of one size, else 20 and 4 a sample, its count summed in an `int` (225–259) | 119 304 212 bytes | the count's `int`, [`PayloadRule::SampleCount`] (R11) |
//! | `stco`, `co64` | 16 and 4 a chunk — 8 where the last chunk's offset passes `UINT32_MAX`, which widens every offset (`co64_required`, 177–182; 201–223) | 238 608 400 | widened: nothing refused |
//! | `stsc` | 16 and 12 a run of chunks (261–290) | 357 912 592 | — |
//! | `stts`, `ctts` | a `uint32_t` of 16 and 8 a run of durations, or of composition offsets — constant-size audio's one run (3200–3288) | 238 608 400 | — |
//! | `stss`, `stps` | 16 and 4 a sync, or partial sync, sample (292–314) | 119 304 208 | — |
//! | `sdtp` | 12 and 1 a sample (316–336) | 29 826 060 | — |
//! | `sgpd`, `sbgp`, AAC's and Opus's | an `int` of 24 and 2 a group, and of 20 and 8 a run of roll distances (3305–3400) | 59 652 120; 238 608 404, within `INT_MAX` | — |
//! | `stsd` | a sample entry a description, a distinct new extradata each (3165–3198; 7044–7074) | not bounded by the table: a description a configuration | refused at the 1025th, which FFmpeg's reader refuses with the whole file (`mov_read_stsd`, `mov.c` 3338; 11290–11295; [`PayloadRule::SampleDescriptions`]; R13) |
//! | `stbl`, `minf`, `mdia`, `trak` | one track's boxes, their sum (3402–3439, 3821–3856, 3957–3970, 4391–4445) | 1 342 172 272 at most — a video track's every table — beside its descriptions | — |
//! | `moov` | every track's boxes, their sum (5339–5453) | past 4 GiB, past `INT_MAX`, only of several tracks near the table's bound | judged by an upper bound, below ([`PayloadRule::MovieBox`]; R14, ruled) |
//! | `mdat` | a `wide` box before it, which the trailer turns into a 64-bit size past `UINT32_MAX` (6180–6189, 8990–9012); AVIF's of its track's buffer, its size an `int` of the buffer's and 8 ([`PayloadRule::FragmentSize`]; 9190–9191) | widened; within | — |
//!
//! **The `moov`'s bound** (R14, ruled: fail closed with
//! the tightest upper bound computable without libavformat's interleaving,
//! which this release does not mirror; Q870's exact mirror is booked to
//! replace it). A track's chunks — and so its `stco` or `co64` and its
//! `stsc` — are the runs of its samples that lie next to each other in the
//! file (`build_chunks`, 5212–5234), which the interleaving's order makes
//! (`ff_interleave_packet_per_dts`, `mux.c` 939–1019). The bound takes each
//! per-sample table at its worst for the samples a track has taken, and two
//! more a track, which a trailer may add — a cue track's end and the one
//! another track's packet may make before its first cue, or TTML's
//! document (9025–9037):
//!
//! | box | at its worst, of n samples | as movenc writes it |
//! |---|---|---|
//! | `stts` | 16 and 8 a sample; 24 of constant-size audio of a sample size past zero | a run a sample (3241–3288) |
//! | `ctts` | 16 and 8 a sample, of video | a run a sample (3200–3238) |
//! | `stss`, `stps` | 16 and 4 a sample, of a track that writes one — video, TrueHD, MPEG-H 3D Audio and USAC, and MOV's video | each sample a sync sample's entry (292–313; 3410–3423) |
//! | `sdtp` | 12 and 1 a sample, of video | (316–337) |
//! | `stsc` | 16 and 12 a sample | a chunk a sample, a run each (261–289) |
//! | `stsz` | 20 and 4 a sample; 20 of constant-size audio of a sample size past zero, whose packets are whole samples ([`PayloadRule::PartialSample`]) | (225–258) |
//! | `stco`, `co64` | 16 and 8 a sample | a chunk a sample, its offset in 64 bits (177–222) |
//! | `sgpd`, `sbgp` | AAC's 26 and 28; Opus's 24 and 2, and 20 and 8, a sample | a roll distance a sample (3305–3400) |
//! | `stsd` | 16, and each description's entry: a slack of 4096 bytes, 24 a channel, an ICC profile's `colr`, APV's `apvC` at its most, and each configuration box at twice its configuration's bytes and 256 — HEVC's two | each description counted at its growth, never its shrinking (3165–3198; 7024–7074) |
//!
//! Each table is taken at its own worst, as ruled. Two of them meet their
//! worsts together only where a chunk's samples or its description change
//! from chunk to chunk, a run of `stsc` each (261–289; 5212–5234): where
//! every packet is one sample — all but constant-size audio — and the
//! description never changes, `stsc`'s runs and the chunk offsets together
//! come to at most 40/3 bytes a sample and 7, not 20 a sample. That joint
//! bound was weighed and left for Q870's exact mirror (R14b, letter 2,
//! ruled): the per-table bound holds by construction, the joint one only
//! by a brute force over compositions, and its looseness — about a sixth
//! of a video track's tables — is the price, named here.
//!
//! Beside the tables, the boxes the open knows: each track's own, a slack
//! of 4096 bytes and 4 a track of its references (`tref`, 4241–4255); the
//! movie's own, a slack of 1024; the covers' `covr`, 8 and 16 a picture
//! beside its bytes, an empty one skipped (4815–4839); the Nero list, 17
//! and, of the first 255 chapters, 9 and a title of at most 255 bytes
//! (5040–5064) — both counted as the `udta`'s own bound counts them
//! (below); each stream's `pssh` boxes, of its encryption initialization's
//! parse (5175–5210, 5449–5451; [`pssh_bytes`]) — refused at open in R19,
//! counted again since R21 (the owner's ruling on letter 1, Q2); and the
//! chapter track, a sample a chapter, its entry the text stub's
//! (7727–7811). No timecode track is made (table E), and the Dolby Vision
//! and `hvcE` boxes are written only at a strictness below normal, which
//! the muxer never sets (3000–3018). Each slack is the sum its derivation
//! comes to, rounded up — the movie's 252 bytes taken as 1024, a track's
//! under 1.4 KB as 4096, a sample entry's under 700 as 4096 — at most
//! 8 KiB a track against 4 GiB. The packet after which the bound would
//! pass `UINT32_MAX` is refused before it is written
//! ([`PayloadRule::MovieBox`]): stricter than FFmpeg past the bound alone,
//! where a file FFmpeg could have written is refused.
//!
//! The movie's `udta`, every cover in it, is made in a dynamic buffer of
//! `INT_MAX` bytes (`mov_write_udta_tag`, 5066–5122; `dyn_buf_write`,
//! `aviobuf.c` 1281–1311), which refuses the writes past it, the `covr`
//! then written cut, its sizes counting bytes the file lacks — two covers
//! of the default packet budget's gibibyte pass it — and movenc writes its
//! size as the buffer's and 8 in an `int` (5113–5115), which overflows
//! past `INT_MAX - 8` (R15, Codex R14 1): its every other sum of sizes is
//! `update_size`'s, of 64 bits (155–163), but each cover's `16 + size`,
//! smaller. So the `udta` holds at most `INT_MAX - 8` bytes beside its
//! header ([`UDTA_BYTES_MAX`]). Its size is known at
//! open, and counted exactly ([`udta_bytes`]): in MP4's and iPod's modes,
//! the iTunes `meta` — `hdlr`, `ilst` and its `©too` of
//! libavformat's name and version — the covers' `covr` and the Nero list;
//! the table whose covers would take it past the buffer is refused at
//! open, nothing written, by the cover at which it passes
//! ([`MuxOpenError::CoversTooLarge`]; R14b, letter 1, ruled). MOV's `udta`
//! holds no cover, and at most the Nero list beside a string or two.
//!
//! **What a trailer writes whatever the packets** (R15, Codex R14 2): of
//! every bound judged at a packet, the MOV family's `moov` alone holds a
//! part no packet brings — the movie's own boxes, the covers, the
//! chapters and the chapter track, every stream's `pssh` boxes, each
//! track's descriptions and the tables its trailer may add — which a table
//! of no sample, or of no timed track, writes all the same: judged at open,
//! before the header, by the same bound ([`MuxOpenError::MovieBoxTooLarge`]),
//! and once more before the trailer runs ([`FfmpegMuxRefusal::MovieBox`]).
//! The other bounds' parts of no packet are their headers', judged at
//! open, or nothing: MP4's table of samples and its descriptions hold one
//! each a track at open; the `udta`
//! ([`MuxOpenError::CoversTooLarge`]) and the chapter track
//! ([`MuxOpenError::ChapterCount`], [`MuxOpenError::ChapterSample`]) are
//! judged at open; WAV's sizes and fact count, TTML's document — its
//! header strings judged at open — and Matroska's cues are of its packets
//! alone.
//!
//! **The tracks a `moov` holds** (R16, Codex R15): movenc writes a track's
//! `trak` of a sample at least, in a file of no fragments
//! (`mov_write_moov_tag`, `movenc.c` 5350–5351, 5430–5433), and the bound
//! charges the tracks it writes alone, at open and at every packet, the
//! `tref` slack counted of them ([`moov_track_fixed`]). Every road a timed
//! track of no sample of its packets takes, censused:
//!
//! | the track | its `trak` | the bound |
//! |---|---|---|
//! | audio, video, data or subtitles, of no packet, or of packets of no sample — configurations' packets, an E-AC-3 run its end frees (7951–7955) | none | none |
//! | `mov_text`, of no cue | of the end sample its trailer writes where its last sample is no end already (9025–9031) — always | its part, at open and after |
//! | TTML of libavcodec's encoder, of no paragraph | none: its document of none is skipped (`mov_write_squashed_packet`, 6579–6615) | none |
//! | the same, of paragraphs | of the document its trailer joins them into | its part, from the first paragraph judged |
//! | the chapter track | of its samples, a chapter each, made at the header (`mov_create_chapter_track`, 7727–7815) | its part, where it has chapters |
//! | AVIF's track | written whatever its samples, AVIF's mode writing each (5430–5433) | every part |
//! | a cover | none: its picture is the `udta`'s (4815–4839) | the `covr` alone |
//! | a timecode track, a hint track | none made: the base sets no timecode and no hinting | — |
//!
//! **Chapter titles, by mechanism** (R17, Codex R16; the class: a title
//! the chapter never had refused, a title lost reported). Every admitted
//! muxer that writes chapters, by grep `nb_chapters` over its writer, and
//! its reader, of a chapter untitled, titled empty, titled of whitespace
//! alone, and titled long — no reader trims a title:
//!
//! | container | untitled | empty | whitespace | long |
//! |---|---|---|---|---|
//! | MP4, MOV, iPod: the chapter track over the Nero list (`movenc.c` 7727–7815, 5040–5064; `mov.c` 10091–10188, 614–650) | refused: the track holds titled chapters alone ([`MuxOpenError::ChapterWithoutTitle`]) | kept: a sample of no title, read back empty (10164–10165) | kept | past 65535 bytes refused ([`MuxOpenError::ChapterTitleTooLong`]) |
//! | Matroska, WebM (`matroskaenc.c` 2411–2494; `matroskadec.c` 666, 1056–1078, 3548–3562) | kept: no `ChapterDisplay` | kept: a `ChapString` of no bytes, read back empty | kept | kept |
//! | the raw streams and the rest | — | — | — | no chapter written, each reported ([`Uncarried::Chapter`]) |
//!
//! **What a write allocates, and when** (R15, Codex R14 3: decide first,
//! pay after): a packet is judged before anything is allocated for it —
//! every rule of the face, of libavformat and of the container, over the
//! packet's borrowed bytes, counted lengths and the muxer's state read in
//! place — and only then paid for: what recording its write needs is
//! allocated fallibly, a failure refused by name with the packet handed
//! back and nothing recorded ([`FfmpegMuxRefusal::OutOfMemory`]). Then
//! libavformat writes it — the line: what it allocates of the packet,
//! through libavutil's allocator, is its own, and its failure a fault — and
//! the write is recorded into room the payment reserved, nothing allocated.
//! Every allocation the admission made before a refusal could come, by
//! census, and where it is now (L159: every refusal the laws make
//! allocates nothing, a plant a family of rules; L160: every allocation a
//! payment makes, refused alone, hands the packet back with nothing
//! recorded):
//!
//! | Where | What it allocated before the refusals | Now |
//! |---|---|---|
//! | the filter's outputs | the times of the packets the filter puts out with the packet, collected | read in place, the held times and the packet's own; the first and the last kept |
//! | libavformat's shift | the shift copied, its holdings a stream | its state and the one holding the packet moves copied, applied once the packet is written |
//! | FLV's AV1 | the sequence headers `extract_extradata` makes, listed | judged where they lie |
//! | FLV's H.264, HEVC and VVC | the units split off listed, each one's RBSP copied and its skipped bytes listed, the configuration made | the split walked in place, judged whole first; each RBSP a view; the configuration counted, never made |
//! | the configuration writers | the units listed, each RBSP copied, HEVC's profile flags and VPS listed | iterators over the units, RBSP views, fixed arrays |
//! | FLV's Annex B rewrite, its tag's size | the units listed | walked in place |
//! | APV's frame informations | each access unit's listed, then the ones its `apvC` lacks | an iterator over the units, judged whole first; the new ones listed at the payment |
//! | HDR10+'s tone mapping | its bits in a vector and its maps listed (`mediaio_ffmpeg::hdr_metadata::check_hdr10_plus`) | an array on the stack |
//! | the sample descriptions | the configuration a description takes copied, the first sample's or the superframe of the frames held, and the hidden frame VP9's filter holds — before the ProRes atom's, the cue's, the side data's, the sizes', the sample table's and the `moov`'s refusals | judged on borrowed bytes; each made at the payment |
//! | the report's lines | listed after the refusals, infallibly | listed at the payment |
//! | recording the write | the descriptions, the frame held, APV's informations, the report's lines, pushed as they came | into room the payment reserved |
//! | a PGS packet held | it and its outputs' times pushed | into room the payment reserved |
//! | the display set it completes | its packets partitioned out, their lines listed anew | taken out in place, their lines moved into room reserved |
//!
//! And what the judgment calls into FFmpeg (R18, Codex R17: the census of
//! C and libavutil allocations), by every call this module and [`records`]
//! make into `mediaio_ffmpeg` or `ffmpeg_next` that a packet's judgment
//! reaches:
//!
//! | the call | where the judgment makes it | what it allocates |
//! |---|---|---|
//! | `av_packet_side_data_name` | the build's rules: a side-data kind libavcodec names not (`check_packet_build`) | nothing: a pointer into a static table |
//! | `av_get_bits_per_sample` | MP4's constant-size audio (`mp4_sample_size`, `mp4_frame_bytes`) | nothing: a switch |
//! | `avcodec_descriptor_get` | a codec's descriptor: its intra-only property, its media type | nothing: a static table |
//! | `av_pix_fmt_desc_get` | VP9's `vpcC` at its first sample (`records::vpcc`) | nothing: a static table |
//! | `av_dynamic_hdr_plus_alloc`, `av_dynamic_hdr_smpte2094_app5_alloc`, `av_free` — the linked HDR structs' sizes | HDR10+'s and APP5's checks, at the first check of each until R18 | a struct each, and an allocation's failure taken for a malformed entry: now asked at open, before anything else ([`LinkedSizes`]), its failure the open's allocation fault, and the checks judge against the sizes ([`hdr_metadata_rule`]) — no call, no allocation, no allocation's failure |
//!
//! Every other call into FFmpeg is the open's or the write's. libavutil
//! offers no hook to count its allocations — `av_malloc`, `av_mallocz` and
//! `av_realloc` call the system's (`mem.c` 98–153, 155–171, 256) — and
//! interposing the system's allocator would count every library's; its
//! one control, `av_max_alloc`, caps every allocation of the process (74–78,
//! 102). L164 holds the judgment to it in a process of its own, the cap
//! zero so that libavutil refuses every allocation: each refusal it makes
//! is the refusal made without the cap.
//!
//! **What FFmpeg's writers do with an allocation's failure, and a size past
//! their `int`** (R19, Codex R18; the class's third finding, closed by
//! mechanism) — every function the admitted muxers' callbacks reach, by
//! four greps over their sources and the helpers they call (#82's R19
//! comments): **R16** every dynamic and null buffer, each open and how its
//! failure is met, each size taken of one and how its error is met;
//! **R17** every allocation and every parse that allocates, each failure's
//! road; **R18** every length held or summed in an `int`; **R19** every
//! call whose result its caller discards — the road by which a failure a
//! callee does return is still swallowed. Each of the 1066 lines they
//! print is classified (404 pass, 137 reported, 140 unreachable, 126
//! bounded, 120 the sink's, 139 a finding below), none left out — R20
//! correcting two, AVI's frame count and NUT's key frame index, and its
//! part 2b-i two more, ISMV's live manifest. The counts are of the muxers
//! then admitted; R21 dropped AVI, ASF, NUT and ISMV, and with them their
//! rows (A19, A20, A24, N1, S4, S5), A12 left a note (Q5); and it withheld
//! Ogg, and with it S1, its comment header's bound (Q3). Two mechanisms
//! carry most findings. A dynamic buffer holds its first 1024
//! bytes in the context its open allocates, and grows past them by
//! `av_reallocp`, whose failure — or a write past `INT_MAX` — sets the
//! buffer's own error and drops every later write; that error reaches no
//! caller but one that reads it, and `avio_get_dyn_buf` answers 0 bytes
//! and a null pointer after a failed growth, `avio_close_dyn_buf` `-64`
//! (`aviobuf.c` 1281–1311, 1377–1436). A null buffer allocates nothing
//! past its open, but measures within `INT_MAX`, its refusal answered as
//! the size (1450–1483). Matroska reads every buffer's error and returns
//! it; movenc, ID3v2 (MP3's, withheld since R21), MPEG-TS's nested ADTS
//! muxer and the helpers read none. And movenc discards what most of its `moov`'s
//! writers return — 265 of R19's lines — so that a failure a writer does
//! report leaves its box out, the file written all the same.
//!
//! Each finding, and its disposition — refused at open by name, bounded
//! exactly at open, judged at every packet, or reported — each with its
//! law; the rest are R19's letter 1, which the owner ruled in R21 (the
//! premise below, now retired by the write audit, and each row's own
//! ruling). R20 (Codex R19 1:
//! A14's memory fault) classes each row by source, and gives each its
//! sizes. A **memory fault** is an access through a null or an
//! out-of-bounds pointer, or a length wrapped to `size_t` handed to
//! `memset`, `memcpy` or a write; an **omission** or a **misreport** is
//! what is left out or written otherwise, success answered — `avio_write`
//! writes nothing of a size of zero or less (`aviobuf.c` 208–209), and a
//! dynamic buffer whose growth failed answers 0 bytes and a null pointer
//! (`avio_get_dyn_buf`), or a null pointer and `-64` (`avio_close_dyn_buf`;
//! 1377–1397, 1410–1436). The sizes: every allocation of the row's road
//! that an admitted table or packet can push past libavutil's limit
//! (`INT_MAX`, `max_alloc_size`, `mem.c` 74, 98–102, 155–159) or past a
//! dynamic buffer's (`INT_MAX`, `dyn_buf_write`, 1281–1311) — the same
//! failure, deterministic — refused by name where its size becomes known,
//! or out of reach by the arithmetic given; and with them, by the class,
//! each length that wraps on the row's road:
//!
//! | | where | what is lost, and how | class | its sizes | disposition |
//! |---|---|---|---|---|---|
//! | A1 | the MOV family's `pssh` boxes (`mov_write_pssh_tag`, `movenc.c` 5175–5210; 5449–5451) | the encryption initialization parsed again at the `moov`, its allocation's failure answered as none, 0 returned and discarded besides: the file written without its DRM initialization | omission: no entry, no box (5184–5206) | out of reach: the parse's allocations, each within the side data's own bytes — its key ids' array a pointer a key id, of CENC's 16-byte ids at most an eighth of the ticket's budget (`encryption_info.c` 176–211, 231–290; `mov.c` 8082–8083); a key id of no bytes leaves that array null, the parse copying each key id through it and the free reading it again (190, 280, 216–229): refused at open by name before any of it is parsed ([`MuxOpenError::KeyIdWithoutBytes`]; R22, the coordinator's ruling: a bad declaration, refused) — L194 | detected at `finish` by the write audit (#95): the `moov`'s `pssh` boxes, their count and bytes against each stream's initializations as libavutil parses them, all or none ([`WrittenPart::ProtectionHeaders`]; [`pssh_written`]) — L225; lifted by R21, the owner's ruling on letter 1, Q2 (refused at open since R19), its boxes counted in the `moov`'s bound ([`pssh_bytes`]) — L165, L153, L158 |
//! | A2 | the MOV family's `stts` (`mov_write_stts_tag`, 3241–3288; discarded at 3411) | its 8 bytes a sample, their allocation's failure returned and discarded: the track written without its time-to-sample table — every track but constant-size audio's, whose one entry's allocation the same | omission: returned before any write (3249–3251, 3257–3259) | out of reach: the table's entries, at most [`MOV_SAMPLES_MAX`] — 29 826 048 × 8 = 238 608 384 bytes, 33 553 408 × 8 = 268 427 264 of 64-byte entries — and `ctts`'s one more (3208) | detected at `finish` by the write audit (#95): every `stbl` written holds its `stts`, its runs folded against the muxer's ([`WrittenPart::TimeToSample`]) — L217 |
//! | A3 | AAC's and Opus's roll groups (`mov_preroll_write_stbl_atoms`, 3305–3400; 3436) | `sgpd` and `sbgp` left out | omission: returned before any write (3326–3328) | out of reach: 12 bytes an entry, 357 912 576 at the table's bound, 402 640 896 of 64-byte entries | detected at `finish` by the write audit (#95): each `stbl`'s `sgpd` and `sbgp`, against AAC's one group or Opus's distances as movenc counts them ([`WrittenPart::RollGroups`]) — L233 |
//! | A4 | the MOV family's configuration records, FLV's beside them (A22) | the helpers' allocations — `hvcC`'s every configuration parsed again, `lhvC`'s arrays as `hvcC`'s, its failure answered by a seek back over its open box (1665–1671; F6), `av1C`'s OBU buffer, `avcC`'s, `vvcC`'s, `evcC`'s and `lvcC`'s of an Annex B configuration, `dvc1`'s unescaped copy — their failures returned to `mov_write_*_tag`, which answers its box's size whatever (1573–1738), and `mov_write_video_tag` discards that besides (2880–2930): the box written empty or cut, the track undecodable; Matroska returns them, its fault at the header — `avcC`'s growth there named a malformed configuration — but for `av1C`'s OBU buffer's growth, its record written cut | omission: each helper returns before it writes, or writes what it parsed; after an Annex B buffer's failed close, `avcC`'s, `hvcC`'s and `vvcC`'s walks sum a null pointer and `-64` (`avc.c` 53–54; `hevc.c` 1377–1378; `vvc.c` 904–905) — arithmetic ISO C leaves undefined, no access: each loop's guard reads `-64` | reachable past a budget the caller raises (`CodecTicket::mirror_with`), a configuration of up to `INT_MAX` less its padding, each bounded exactly at open (r2): the Annex B rewrite, its dynamic buffer's `INT_MAX` with its padding (S7); `dvc1`'s units' bits and its sequence header's reader (S9); LCEVC's split — its RBSP buffer, its list of `INT_MAX` over an `H2645NAL`'s 88 bytes, its units' emulation prevention positions (`h2645_parse.c` 480–606; S10); `hvcC`'s read whole within `init_get_bits8`'s 268 435 391 bytes, mirrored ([`records`]); out of reach whatever the budget: `av1C`'s OBUs, `evcC`'s arrays and `dvc1`'s unescaped copy, each within the configuration's own `int` and the allocation it was copied in | Q6's ruling (R21), which the write audit cannot lift — it catches the outcome at `finish`, not the arithmetic: after an Annex B buffer's failed close, the walks' arithmetic on the null pointer and `-64` is undefined in ISO C; no memory is read or written, each loop's guard reading `-64`; the record written empty, success answered — the MOV family's part detected at `finish` by the write audit (#95): each sample description's record, present and as long as its writer makes it of the description's configuration, `vvcC` and `evcC` longer than their header, AVIF's item's `av1C` of no sequence header among them ([`WrittenPart::Configuration`]) — L221, L222, L223; `lhvC`'s rewind past its flushed header unfollowed (F6); Matroska's and WebM's cut `av1C` detected too: the AV1 track's CodecPrivate, read as the trailer writes Tracks again, as long as its writer makes it ([`WrittenPart::Configuration`]) — L237. **The Annex B road of `avcC`, `hvcC` and `vvcC` is retired** (findit-studio/mediaio#94; [`OwnRecords`]): the record is this muxer's, made at open and of a packet's new configuration at its write, so their writers are handed a record — `avcC`'s and `vvcC`'s written as it is, nothing allocated (`avc.c` 43–48; `vvc.c` 889–892), `hvcC`'s walked again, each unit's RBSP copy and its array's entry allocated, none of its parameter sets parsed (`hevc.c` 1303–1365, 840–860, 877–899, 917–919), a failure answered as before, the record written empty and named at `finish`; no dynamic buffer opened and none of the walks' arithmetic reached — L249, L250, L221. Left on the road, as they were: the configurations no record is made of ([`OwnRecords::of`]; L251), and `lhvC`, `lvcC`, `av1C`, `evcC` and `dvc1` |
//! | A5 | APV's `apvC` entries (`ff_isom_parse_apvc`, `apv.c` 217–245; discarded at `movenc.c` 7199) | an entry's allocation at a packet: the record written without it | omission: the array kept, returned before the write (`apv.c` 474–478, 496–500) | out of reach: five entries (473) of 255 informations (493) | detected at `finish` by the write audit (#95): the `apvC`'s length, of every frame information the packets recorded ([`WrittenPart::Configuration`]) — L227 |
//! | A6 | MP4's track `udta` (4358–4389; discarded at 4441) | its buffer's open: the DASH roles left out, the dispositions read back without them | omission: no box (4369–4371, 4381) | out of reach: the roles' fixed strings alone — the base sets a stream no title (`Output::add_stream`) | detected at `finish` by the write audit (#95): each `trak`'s `udta`, of its DASH roles' `kind` boxes exactly, or none ([`WrittenPart::TrackUserData`]) — L232 |
//! | A7 | the movie `udta` (5066–5122; discarded at 5448) | its buffer's open, its growth past 1024 bytes read as none (5114): the covers, the Nero list and the iTunes metadata left out; its `INT_MAX` bounded exactly at open ([`MuxOpenError::CoversTooLarge`]) | omission: no box (5114) | bounded exactly at open ([`UDTA_BYTES_MAX`]) | detected at `finish` by the write audit (#95): the `moov`'s `udta` — MP4's and iPod's of exactly [`udta_bytes`], MOV's of its Nero list, libavformat's `©swr` beside it or not by the owner's ruling on letter 1, (b) ([`WrittenPart::MovieUserData`]) — L231 |
//! | A8 | MOV's `wave` (1059–1100) | E-AC-3's `dec3`, its allocation discarded (1087) | omission: returned before any write (627–630) | out of reach: at most 36 bytes (626) | detected at `finish` by the write audit (#95): each E-AC-3 description's `wave` holds a `dec3` as long as its own fields say ([`WrittenPart::Configuration`]) — L226 |
//! | A9 | the chapter track's samples (`mov_create_chapter_track`, 7727–7815) | each sample's write discarded (7807): the track of fewer samples than chapters | omission: the sample's allocation checked (7799–7803), its write's answer dropped | out of reach: a title of at most 65 535 bytes ([`MuxOpenError::ChapterTitleTooLong`]), its sample 65 549; the samples within the table ([`MuxOpenError::ChapterCount`]) | detected at `finish` by the write audit (#95): the chapter track's `trak`, its samples' sizes and durations as movenc makes them at its header ([`WrittenPart::ChapterTrack`]); the `mdat`'s size, which the lost samples' bytes leave short (F10) — L229 |
//! | A10 | `mov_text`'s end sample (9025–9031) | its write discarded: the last cue's end lost | omission: a 2-byte sample (7484–7494) | out of reach: its entry within the table's bound, which keeps its room ([`PayloadRule::SampleTable`]) | detected at `finish` by the write audit (#95): the cue track's tables, read by R5's rule, their last sample the trailer's end ([`WrittenPart::TimeToSample`]); the `mdat`'s size, which its 2 bytes leave short (F10) — L230 |
//! | A11 | DVD subtitles' palette (8000–8048; discarded at 8752) | the `esds` written of no palette — and the size line's width and height left unset, the return at 8037 before 8044–8045, the `tkhd` taking the codec parameters' dimensions (F9) | omission: returned before any write (8035–8037) | out of reach: 128 bytes | detected at `finish` by the write audit (#95): the `esds`'s decoder-specific information, its sixteen colours as movenc converts them ([`WrittenPart::Palette`]) — L228 |
//! | — | a note: the `tfra` index of a fragmented MOV-family output — A12, ISMV's fragments, gone with ISMV (R21, the owner's ruling on letter 1, Q5) | every fragmented output of the MOV family collects the same `tfra` index: its count raised before the growth whose failure frees and nulls it, the answer discarded, the trailer's `mfra` reading every entry through the null index (`mov_add_tfra_entries`, `movenc.c` 5803–5840; 6107, 6850, 9127–9129) | memory fault | — | none written: no mode this release writes fragments. The pending fragmented-MP4 design meets it, `+skip_trailer` — no `mfra` written — the road there |
//! | A13 | AVIF (9154–9213) | its sample buffer's growth read as none, an `mdat` of no sample written; its `moov`'s null buffer's open answered as the size, every chunk's offset moved by it | omission and misreport: 0 bytes and a null buffer written as none (9189–9198); the open's code taken as the size (8911–8912, 9179–9181) | bounded: the samples ([`FRAGMENT_BYTES_MAX`]), the `moov` (S2) | detected at `finish` by the write audit (#95): the `mdat`'s payload against the bytes the track's samples were written of, its first item's extent offset and an animated track's first chunk offset against the payload's first byte ([`WrittenPart::MediaData`], [`WrittenPart::ItemLocation`], [`WrittenPart::ChunkOffsets`]) — L219, L220 |
//! | A14 | Ogg's pages (`ogg_buffer_page`, `oggenc.c` 189–212) | a page's list node, its failure discarded at every call: the page left full and the next segment count, less one, handed to `memset` as `SIZE_MAX` (247–253) | memory fault: `memset` of `SIZE_MAX` bytes past the page's segments (252), then `segments[255]` (256) — every page buffered through `ogg_buffer_page` (233–234, 239–242, 275–280, 285–286), a page whose buffering fails taking the next segments until it is full: no road avoids it | out of reach: the node's and the page's fixed sizes; the comment header bounded exactly at open until R21 (S1), Ogg withheld since | Ogg withheld at open (R21, the owner's ruling on letter 1, Q3: [`MuxOpenError::ContainerWithheld`], [`Withheld::OggPageBuffering`]) until the project's own Ogg writer, findit-studio/oggoat, lands — the row its evidence |
//! | A15 | the metadata conversion every Vorbis-comment, ID3v2 and Matroska writer runs (`ff_metadata_conv`, `metadata.c` 26–57) | a tag dropped where its `av_dict_set` fails: Ogg's language and MP3's chapter titles; of Matroska, its ENCODER alone — its chapter titles each written before their own conversion, its tracks' and attachments' language, file name and MIME type read before the context's, and kept out of its Tags (`mkv_write_chapters`, `matroskaenc.c` 2457–2467; `mkv_check_tag_name`, 2293–2305; 2355; F3) | omission: the tag dropped (`av_dict_set`) | out of reach: each value one the base set through `av_dict_set` with its own copy, under the same limit, refused first there, the open's fault | Matroska's part outside the contract by the owner's ruling on letter 1 (b): libavformat's own ENCODER, which carries no byte the caller handed, the base setting no other context metadata; Ogg's part and MP3's withheld muxers' (Q3, Q4), their evidence |
//! | A16 | MPEG-TS's raw AAC, through its nested ADTS muxer (`mpegtsenc.c` 1980–2003) | the nested buffer closed unchecked: a null buffer and `-64` bytes copied into the PES payload (2232) | memory fault: `memcpy` of a null buffer and `SIZE_MAX - 63` bytes (2232) — avoided where the muxer frames each packet in ADTS itself, which MPEG-TS takes as it is (1977) | out of reach: an ADTS frame of at most 8191 bytes ([`PayloadRule::AdtsFrame`]) | closed by r3 (R20, ruled): this muxer frames each raw packet in ADTS itself, of the configuration, as FFmpeg's ADTS writer frames it, and MPEG-TS takes the frame as it is, its nested muxer never fed ([`AdtsFraming`]) — L179, L180, `adts_frames_are_made_as_ffmpegs_adts_writer_makes_them` |
//! | A17 | MP3's Xing frame (`mp3enc.c` 145–286; discarded at 632) | its buffer's open discarded after the frame's offset is set, its close unchecked: the trailer writing into a null frame (400–469) | memory fault: the frame's fields written through the null frame and its offset (412–466), its CRC read through it (465) — avoided by `write_xing` off (161–162, 515–516) | out of reach: one frame of at most 1440 bytes (205–220) | MP3 withheld at open (R21, the owner's ruling on letter 1, Q4: [`MuxOpenError::ContainerWithheld`], [`Withheld::Mp3XingFrame`]) until the project's own MPEG audio writer, findit-studio/mpegoat, lands — the row its evidence; no Xing reservation built |
//! | A18 | MP3's ID3v2 frames (`id3v2enc.c` 66–98, 259–329) | each frame made in a dynamic buffer, its growth read as none: a title's frame and the table of contents written empty; a chapter written empty while the tag's size, the writers' own sum (`ff_id3v2_finish`, 421–443), counts its element id, times and title — the reader taking the first audio frames as the tag's; a text frame's open failure taken for no match and written again as a `TXXX` frame | omission and misreport: 0 bytes and a null buffer written as none (85–94, 279–285, 317–323) | bounded exactly at open until R21, MP3 withheld since | a withheld muxer's (Q4), its evidence |
//! | A21 | Matroska's FLAC channel mask (`matroskaenc.c` 1077–1114) | `av_dict_set` discarded: the comment block of no count and no mask, the layout read back otherwise | misreport: a block of no comment | out of reach: a mask of 18 bits | detected at `finish` by the write audit (#95): the FLAC track's CodecPrivate, read as the trailer writes Tracks again, its comment block's length and bytes against the muxer's ([`WrittenPart::ChannelMask`]) — L236, L241 |
//! | A22 | FLV's configuration records (`flv_write_codec_header`, `flvenc.c` 807–914) | as A4's, the record written empty | omission, as A4's | the helpers' as A4's, the Annex B rewrite bounded exactly at open (S7, r2); the sequence header's 24-bit size: reachable, bounded exactly at open (S6) | Q6's ruling (R21), which the write audit cannot lift — it catches the outcome at `finish`, not the arithmetic: after an Annex B buffer's failed close, the walks' arithmetic on the null pointer and `-64` is undefined in ISO C; no memory is read or written, each loop's guard reading `-64`; FLV's record written empty, success answered — detected at `finish` by the write audit (#95): each track's sequence headers, every one FLV writes — the header's and each new configuration's that differs from the current, the caller's or a filter's (R12) — their records' lengths folded against the muxer's, VVC's by their emptiness ([`WrittenPart::Configuration`]) — L234. **Retired with A4's** (findit-studio/mediaio#94; [`OwnRecords`]): an H.264, HEVC or VVC track that states a configuration is handed this muxer's record, and each Annex B configuration a packet brings is made a record of at its write — L249, L250. Left on the road, as they were: a track of no configuration, whose record `extract_extradata` makes inside libavformat, and the configurations no record is made of (L251) |
//! | A23 | raw FLAC's channel mask (`flacenc.c` 244–259) | as A21 | misreport, as A21's | out of reach, as A21's | detected at `finish` by the write audit (#95): the VORBIS_COMMENT's channel mask entries, one where `flac_init` sets it, its bytes folded against the muxer's; libavformat's own `encoder` entry outside the contract (letter 1 (b)) ([`WrittenPart::ChannelMask`]) — L238 |
//! | A25 | MP4's joined TTML (`movenc_ttml.c` 289–317) | its buffer's close unchecked — the one growth no one reads, for its 64 bytes of padding (`avio_close_dyn_buf`, `aviobuf.c` 1410–1436): a packet of a null payload and `-64` bytes written as the sample; every write's failure before it the inner TTML muxer reads, at each paragraph and at its trailer (`mux.c` 748–752, 1268–1272), the trailer then failing, its fault reported (R7) | misreport: `avio_write` of `-64` bytes writes none (`movenc.c` 7231), the sample counted of them | bounded: the document ([`PayloadRule::DocumentSize`]) | detected at `finish` by the write audit (#95): the TTML sample's size against the document's exact bytes ([`WrittenPart::SampleSizes`]; [`TtmlCounts`]); the `mdat`'s size against the payload the sink took, short by 64 (F8; [`WrittenPart::MediaData`]) — L218 |
//! | A26 | FLV's Annex B packets (`flvenc.c` 1318–1327; `ff_nal_parse_units_buf`, `nal.c` 133–144; HEVC's `ff_hevc_annexb2mp4_buf`, `hevc.c` 1252–1271, and VVC's `ff_vvc_annexb2mp4_buf`, `vvc.c` 858–877, each closing its buffer unchecked as `nal.c` 142 does: F7) | the rewrite's buffer closed unchecked, `-64` bytes and a null buffer answered: a tag of a 24-bit size of `-59` (1348–1355, 1454) | misreport: the packet's own bytes handed for the null buffer and `-64` written as none (1452) | out of reach: a tag under 2^24 bytes ([`PayloadRule::TagSize`]) | detected at `finish` by the write audit (#95): every tag's PreviousTagSize its size and 11, the walk ending at the file's end — the road's tag of a size of 0xFFFFC5 leaves it inside, named at the tag ([`Why::Truncated`]) — and each track's frames' data sizes folded against the muxer's ([`WrittenPart::Frames`]) — L235. **Retired** for a track whose records are this muxer's (findit-studio/mediaio#94; [`OwnRecords`]): the stream's configuration is a record, by whose first byte FLV rewrites nothing (1317, 1321, 1325), and the packet's units are put behind their lengths here, counted first and written once into the one packet libavformat is handed ([`nal::write_rewritten`]) — L249, L254. Left on the road: a track of no configuration, and a packet under a configuration no record is made of (L251) |
//! | A27 | MP4's HEVC of the `hvc1` tag and an Annex B configuration (`ff_hevc_annexb2mp4`, `hevc.c` 1203–1250) | each packet parsed into a dynamic buffer first, closed unchecked: the frame written as a sample of no bytes (`movenc.c` 7126) | misreport: a sample of no bytes; the walk sums a null pointer and `-64` (`hevc.c` 1220–1221), as A4's, no access | bounded: the rewrite ([`PayloadRule::RewrittenSize`]) | Q6's ruling (R21), which the write audit cannot lift — it catches the outcome at `finish`, not the arithmetic: the walk's arithmetic on the null pointer and `-64` undefined in ISO C; no memory read or written, its loop's guard reading `-64`; a sample of no bytes written, success answered — detected at `finish` by the write audit (#95): the track's sample sizes against the bytes movenc writes of each ([`WrittenPart::SampleSizes`]; [`mp4_sample_bytes`]) — L224. **Retired** for a track whose records are this muxer's (findit-studio/mediaio#94; [`OwnRecords`]): the `hvc1` sample is made here — the walk's units kept, its parameter sets dropped, counted as the packet is judged and written once into the one packet libavformat is handed, whose allocation is of that size and fallible ([`nal::Kept::HevcSample`]) — so movenc rewrites nothing and opens no buffer: L249, L253, L254, L224. Left on the road: a packet under an HEVC configuration of a layer above the base (L251) |
//! | S2 | AVIF's `moov` (`get_moov_size`, `movenc.c` 8905–8916; 9179–9181) | measured in a null buffer of `INT_MAX`, its refusal taken as the size | misreport | bounded | judged at every packet and at open, bounded at `INT_MAX` ([`avif_movie_bound`]) — L167, `avifs_movie_box_holds_int_max` |
//! | S3 | VP9's `vpcC`, MP4's and FLV's (`get_vp9_level`, `vpcc.c` 77–122) | a level of the width times the height in an `int`, where the ticket's is unknown | misreport | bounded | refused at open ([`MuxOpenError::Dimensions`]; [`vp9_picture_overflows`]) — L168 |
//! | S6 | FLV's sequence header (`flv_write_codec_header`, `flvenc.c` 807–914; R20, by the class) | the header's bytes and the record its codec's writer makes, their size written in the tag's 24 bits, cut past them: within the ticket's default budget a configuration of 16 MiB passes them — an `hvcC` of large SEI arrays, an `av1C` of metadata OBUs, which the standards allow | misreport | counted exactly ([`flv_sequence_bytes`]), VVC's `vvcC` of Annex B units at its profile, tier and level's most ([`records::vvcc_written_bound`]) | refused at open ([`MuxOpenError::ConfigurationInvalid`]) — L172 |
//! | S7 | the configuration writers' Annex B rewrite: the MOV family's `avcC`, `hvcC`, `lhvC` and `vvcC`, FLV's, Matroska's (`ff_nal_parse_units_buf`, `nal.c` 133–144; R20, r2) | an Annex B configuration rewritten, each unit behind a 4-byte length, into a dynamic buffer closed with its 64 bytes of padding unchecked: past `INT_MAX` less them, the buffer cut and its close answering `2^31 - 1088` bytes, the walk reading the unit it cuts short and none past it, success answered — past a budget the caller raises (`CodecTicket::mirror_with`), a configuration of 1.6 GiB and more | misreport | counted exactly, the buffer's ([`REWRITE_BYTES_MAX`], [`nal_rewritten_bytes`]); refused all the same where the cut takes only units the writer leaves out, which its record would not miss | refused at open ([`MuxOpenError::ConfigurationInvalid`]) — L174, `configuration_rewrites_are_held_where_their_writers_make_them` |
//! | S8 | the MOV family's `esds` (`mov_write_esds_tag`, `movenc.c` 765–816; `put_descr`, 694–701; R20, r2) | its ES descriptor's length, the configuration and 32 bytes, written in four bytes of seven bits, the bits past 28 lost — past a budget the caller raises, a configuration of a quarter gibibyte | misreport | counted exactly, of each entry that writes one ([`DESCRIPTOR_BYTES_MAX`], [`esds_carries`]) | refused at open ([`MuxOpenError::ConfigurationInvalid`]) — L175, `an_esds_is_counted_where_the_mov_family_writes_one` |
//! | S9 | MP4's `dvc1` (`mov_write_dvc1_structs`, `movenc.c` 1102–1184; R20, r2) | each VC-1 unit's bits counted `8 * size` in an `int` for `init_get_bits` (1134–1135), wrapped from `2^28` bytes; a sequence header past the 268 435 391 bytes the reader takes, read through the reader of no buffer `init_get_bits` answers, unchecked (1136–1149; `get_bits.h` 517–534) — past a budget the caller raises | memory fault: the sequence header's fields read through a null pointer; the wrap undefined | counted exactly, each unit unescaped as `vc1_unescape_buffer` unescapes it ([`records::dvc1_reads_past`]) | refused at open ([`MuxOpenError::ConfigurationInvalid`]) — L176, `a_vc1_units_bits_are_counted_where_their_int_wraps` |
//! | S10 | MP4's `lvcC` (`ff_isom_write_lvcc`, `lcevc.c` 251–339; `ff_h2645_packet_split`, `h2645_parse.c` 480–665; R20, r2) | the split's RBSP buffer past `INT_MAX` with `MAX_MBPAIR_SIZE` and the padding, its unit list past `INT_MAX` over an `H2645NAL`'s 88 bytes — 24 403 222 units kept and one more found — a unit's emulation prevention positions past `2^28`: each the split's failure, which MP4 discards (1700), the `lvcC` written empty — past a budget the caller raises | omission, as A4's | counted exactly ([`records::SplitLimits`]) | refused at open ([`MuxOpenError::ConfigurationInvalid`]) — `lcevcs_split_is_held_to_what_libavcodec_allocates` |
//! | S11 | MPEG-TS's PES payloads (`mpegts_write_packet_internal`, `mpegts_write_pes`, `mpegtsenc.c` 1669–1678, 1851–1864, 1907–2070, 2095–2099, 2205; R20, r2) | an H.264, HEVC or VVC picture behind the delimiter and the configuration MPEG-TS adds (`h26x_prefix_aud`; 1958), an Opus packet behind its control header, an audio packet beside the one held, each summed in an `int`, past it undefined — a wrapped size `av_malloc` refuses, answered `ENOMEM` — and the PES length of them in another, an audio packet's written wrapped — past a budget the caller raises ([`PacketLimits`], `CodecTicket::mirror_with`), a packet and the configuration beside it of two gibibytes | misreport; undefined | counted exactly ([`ts_prefixed_bytes`], [`opus_control_bytes`]), Opus's start trim among them — its padding's count refused at open where it wraps (S12; R20, part 2b-i) | refused at the packet ([`PayloadRule::PesSize`]) — L177, L178, `mpeg_ts_reads_a_units_type_as_its_start_code_search_leaves_it`, `opus_control_headers_are_counted_with_their_trims` |
//! | S12 | MPEG-TS's Opus start trim (`mpegts_init`, `mpegtsenc.c` 1277–1279; R20, part 2b-i) | a stream's initial padding counted at 48 kHz as `initial_padding * 48000` in an `int`: past 44 739 samples either way a signed overflow, undefined — the trim its control headers write then any | misreport; undefined | exact ([`OPUS_TS_PADDING`]) | refused at open ([`MuxOpenError::InitialPaddingTooLong`]) — L182 |
//! | S13 | FLV's `extract_extradata` split (`ff_h2645_packet_split`, `h2645_parse.c` 534–540, 590–610, 113–125; `ff_av1_packet_split`, `av1_parse.c` 67–80; R20, part 2b-i) | on a track of no configuration, each packet split into a list, a slot a unit — H.264's, HEVC's and VVC's `H2645NAL`, 88 bytes, refused past 24 403 222 kept and one more asked for; AV1's `AV1OBU`, 48, past 44 739 241 — and a NAL unit's emulation prevention positions past `2^28`, the RBSP buffer of small padding past `INT_MAX` less 64, past any packet: each the filter's failure of memory, which libavformat returns (`mux.c` 1132–1140) — a write failed by a size alone | misreport | the lists exact: their slots outlive the packet, but none is asked for past a limit unless the packet's kept units reach it; the positions as a fresh filter's, at `2^28` a unit — stricter than FFmpeg only where an earlier packet's unit, near that packet's end, made the slot at a size not a power of two ([`records::SplitLimits::SMALL_PADDING`], [`av1_split`]) | refused at the packet, judged as libavformat runs the filter, before FLV's tag and configuration — the times, as every container's, judged first ([`PayloadRule::SplitSize`]) — L183, `flvs_filter_split_is_held_to_what_libavcodec_allocates`; every packet that reaches a list or the positions, of 89 MB and more, is past the 24 bits of FLV's tag too, and was refused before the write as [`PayloadRule::TagSize`] or a rule before it — never a fault |
//! | S14 | FLV's sequence header at the packet (`flv_write_packet`, `flvenc.c` 1250–1263; `flv_write_codec_header`, 807–914; R20, part 2b-i, item 4) | the configuration `extract_extradata` makes of an AV1 unit — its sequence header and its global metadata OBUs, HDR content light level and mastering display (`extract_extradata.c` 64–164) — written as a new sequence header before the packet's own tag is judged (1346): its extended header, five bytes or seven past the first track, the `av1C`'s four and those OBUs, four bytes more than the packet's tag holds beside them, their size written in 24 bits, cut past them — within the default budget, a unit of nothing else, its tag within 4 bytes below 2^24: a metadata OBU padded to 16 MiB, as its trailing bits allow | misreport | exact ([`flv_sequence_header`], [`av1_extracted_made`], [`av1_metadata_global`]: each metadata type read as `get_leb` reads it, through the checked reader); the track's configuration never one this refuses, so each it is judged of FLV writes as new. Out of reach, by source: H.264's `avcC` (`avc.c` 32–142) — at most 31 SPSs and 255 PPSs, each of 65 535 bytes at most behind a 16-bit length, 11 bytes beside — makes a header past 2^24 − 1 of 256 units at least, while the packet's tag holds each behind a 4-byte length, the record's at most a byte longer (the zero of a 4-byte start code the configuration keeps): the tag past the header by 256 − 11 = 245 bytes at least, refused first ([`PayloadRule::TagSize`]); HEVC's `hvcC`, of no array completeness in FLV (`flvenc.c` 889; `hevc.c` 1084–1150), 32 bytes beside: by 256 − 32 = 224, the same; VVC's `vvcC`, of completeness (`flvenc.c` 891; `vvc.c` 679–687), at most 16 VPSs, 16 SPSs and 64 PPSs: 1 060 + 96 × 65 537 = 6 292 612 bytes at most, never; MPEG-4 Part 2's refused at FLV's start ([`MuxOpenError::CodecNotCarried`] — L133); the caller's own new extradata within the side data's 256 KiB, its largest record — VVC's, 1 069 bytes beside its units — far below | refused at the packet, before the tag ([`PayloadRule::NewExtradata`]) — L184, `flvs_av1_sequence_header_is_counted_as_its_filter_makes_it` |
//! | S15 | `extract_extradata`'s sums of an H.264, HEVC or VVC packet (`extract_extradata_h2645`, `extract_extradata.c` 181, 206, 217–218, 238; R20, part 2b-i, item 5) | the configuration's bytes — each parameter set and 4 — and the rest's — each unit, 3 and a zero byte — summed in `int`s, and the configuration's with 64 bytes of padding for `av_malloc`: past `INT_MAX` a signed overflow, undefined | undefined | unreachable: each kept unit's bytes lie in the packet behind a start code of three bytes at least, so that each sum is at most the packet's bytes and one a unit, P + N, the padding's 64 beside; past `INT_MAX` only of a packet of more than 2^31 − 65 − N bytes, N at most 24 403 222 ([`PayloadRule::SplitSize`] past it) — 2 123 080 362 bytes and more, whose tag holds each kept unit behind a 4-byte length, past FLV's 24 bits: refused before libavformat sees it ([`PayloadRule::TagSize`], or [`PayloadRule::SplitSize`]), the filter never run on it. AV1's sums, of its OBUs' bytes alone (96–164), within the packet's: never | none needed |
//! | — | every failure FFmpeg returns through a callback: an open's, a header's, a packet's, a trailer's | — | — | — | reported, the muxer's fault ([`MuxFault`]), once: the output then failed, no later write or trailer reaching what the failure left (r1; [`FfmpegMuxRefusal::OutputFailed`]) — L164 (the open), L169 (a cluster's growth, at the trailer), L173 (a packet's) |
//!
//! **The premise, retired (findit-studio/mediaio#95).** R21 (the owner's
//! ruling on letter 1, Q1) rested the muxer on the premise that
//! libavutil's allocations succeed, until the write-side audit landed: a
//! row of the omission or misreport class above is what FFmpeg writes when
//! an allocation fails and the failure is never returned, or is returned
//! to a caller that drops it — a box, a tag or a field left out or written
//! otherwise, and success answered. The audit now reads every byte the
//! writer guard passes, in constant memory and allocating nothing a
//! packet, and judges at `finish` what each row leaves out or writes
//! otherwise ([`audit`]): each row's disposition names its check and its
//! law, and a file written otherwise ends in a named fault
//! ([`MuxFault::written_otherwise`]), the output abandoned — never in `Ok`.
//! No row rests on the premise. Every size that would take one of these
//! allocations past libavutil's limit — a deterministic failure, the same
//! on every run — is still refused by name before it is reached, at open or
//! at the packet that would pass it, as each row's sizes say. Outside the
//! contract, by the owner's ruling on letter 1 (b): libavformat's own
//! name — the context's `encoder` (`mux.c` 352–356, its answer unread:
//! F1), MOV's `©swr`, Matroska's ENCODER (A15), raw FLAC's `encoder`
//! entry, WAV's INFO (`ff_riff_write_info`, `riffenc.c` 357–377, through
//! A15's conversion: F2) — judged present or absent alike, as it carries
//! no byte the caller handed. Its one upstream row stays a courtesy:
//! FFmpeg propagating `ENOMEM` at every row would make each an ordinary
//! fault of the call.
//!
//! No ruling covers a memory fault — an access through a null or an
//! out-of-bounds pointer, or a length wrapped to `size_t` and handed to
//! `memset`, `memcpy` or a write: undefined behaviour reached through this
//! crate's safe API. Each such row's road is avoided, or its muxer refused
//! at open, as its row says.
//!
//! Why an audit after the fact, and not a refusal: the muxer cannot see a
//! dynamic buffer's own error, nor a result movenc drops, and refusing the
//! rows' containers outright would refuse the MOV family's every
//! non-fragmented file (A2), every HEVC and AV1 track of MP4, AVIF and FLV
//! (A4, A22), and AVIF itself (A13). The census (R16–R20) is the audit's
//! map: 1066 lines and their roads, each classified, by mechanism, from
//! FFmpeg 9.0.1's sources.
//!
//! **The Annex B conversion, this muxer's own (findit-studio/mediaio#94).**
//! Rows A4, A22, A26 and A27 are each what libavformat's conversion of an
//! Annex B stream does with a dynamic buffer whose failure it never
//! answers. An H.264, HEVC or VVC track whose configuration is Annex B
//! takes that road no longer ([`OwnRecords`]). The muxer makes the `avcC`,
//! `hvcC` or `vvcC` itself: the parameter sets read where they lie by the
//! pure layer (`mediaspine::nal::record`, which performs no I/O, allocates
//! nothing and knows nothing of FFmpeg), the record's size counted first,
//! the record written once into the stream's extradata, whose one
//! allocation is libavutil's and fallible — at open, and of a packet's new
//! configuration at its write. And it rewrites each packet's start codes
//! as length prefixes itself ([`nal`]): the rewrite counted as the packet
//! is judged, nothing allocated, then written once into the one packet
//! libavformat is handed, allocated at that size, fallibly — a refused
//! allocation a fault of the write, the packet never built, the output not
//! failed (L253); under MP4's `hvc1` the units movenc's walk keeps. So
//! libavformat is handed a record and length-prefixed packets and converts
//! nothing, and the file is the one its conversion writes, byte for byte,
//! on real encoders' streams (L249–L254) — but where the record holds the
//! standard, below. What the record's writers do with it, and what the
//! write audit expects of it, are judged of the record handed them
//! ([`handed_writes`], [`audit::Carried::Made`]); every other rule of the
//! track's reads the configuration as its caller stated it, Annex B.
//!
//! What takes libavformat's conversion still, as it did, each row's
//! detection at `finish` standing for it: a track that states no
//! configuration; H.264's configuration that is neither a record nor
//! Annex B; MP4's HEVC handed the multilayer flag, whose `lhvC` this muxer
//! does not make; an HEVC configuration of a layer above the base, at open
//! or brought by a packet, the packets under it libavformat's to rewrite
//! (L251); and LCEVC. `hvcC`'s writer, handed a record, walks it again
//! (`write_configuration_record`, `hevc.c` 1303–1365 in FFmpeg 9.0.2): it
//! reads the record's fields back as they are, and of each unit allocates
//! a copy of its RBSP and its array's entry, a failure returned to the
//! caller that drops it, as A4 says — the record written empty, named at
//! `finish` — but parses none of its parameter sets (917–919); no dynamic
//! buffer, and no arithmetic on a null pointer.
//!
//! What the conversion's retirement changes of what is taken: a
//! configuration the pure layer makes no record of is refused by name, at
//! open ([`MuxOpenError::ConfigurationInvalid`]) and as a packet's new
//! extradata ([`PayloadRule::NewExtradata`]) — a parameter set that ends
//! before the fields its record is made of among them, which FFmpeg's
//! writer read as zeros past its end; and MP4's packet of bytes whose
//! rewrite is none is refused ([`PayloadRule::NoUnit`]; L252). Where the
//! pure layer holds the standard and FFmpeg's writer does not
//! (`mediaspine::nal::record`) — HEVC's HRD parameters of a fixed picture
//! rate and its `min_spatial_segmentation_idc` of 4096, VVC's VPS of one
//! layer or one sub-layer, VVC's VPS's profile, tier and level of no
//! profile and tier, whose constraint information and sub-profiles are
//! the one before it's, VVC's sub-layers' level flags, written as
//! FFmpeg's own readers read them (L255), and VVC's general constraint
//! information, written as 14496-15 lays it out and read past in place by
//! FFmpeg's readers (L256) — the record is not the conversion's, and the
//! file holds it as this muxer made it: `hvcC`'s writer reads its fields
//! back as they are, and `vvcC`'s writes it as it is. HEVC's is as long as
//! the conversion's; VVC's of a one-layer VPS is of another length where
//! the conversion reads its profile, tier and level otherwise, and so is
//! VVC's of general constraint information — `num_bytes_constraint_info`
//! bytes of it, where the conversion's are nine — and the write audit
//! expects the record's own. An SPS of
//! 32 long-term reference pictures, which the standard allows and the pure
//! layer takes, is taken in MP4, FLV and Matroska alike (L115j): `hvcC`'s
//! writer refuses it only as it parses Annex B (`hevc.c` 749–751), which
//! it is not handed. Where the open's hook leaves libavformat its
//! conversion, MP4 and FLV refuse it as before. A configuration of fewer
//! than 6 bytes, which `hvcC`'s and `vvcC`'s writers refuse unread, is
//! never made a record of, though it holds no unit the pure layer
//! refuses: left to the writer, and refused in every container, at open
//! and as a packet's new extradata (L115a).
//!
//! **R20's rulings** (the coordinator's, under the class rules ruled
//! before). **r1, the write-failure poison:** a write that failed — the
//! header's, a packet's, the interleaving queue's flush with it — leaves
//! the output failed (`OutputPhase::Failed`): the failure is answered
//! once, at that write, and no later write and no trailer reaches
//! libavformat, each refused by name ([`FfmpegMuxRefusal::OutputFailed`];
//! the base's `OutputError::FailedEarlier`) — closing every failure a
//! writer returns whose state a later call could not go on from: NUT's key
//! frame index (R20's N1), the one row of the census that needed a write
//! after a returned failure, went with NUT in R21; the A rows' faults are
//! each a failure swallowed, which the next write and the trailer reach
//! unreturned (L173). And, refined in
//! R21 (Codex R20 3: fail closed), nothing more reaches the sink: the base
//! closes the writer guard before the context is freed, discards what the
//! I/O context still buffers, and runs no flush of its or of the sink's
//! own, by either road out — so that the sink holds the bytes written
//! into it before the failure, and nothing after it
//! (`mediaio_ffmpeg::output`; `a_failed_context_writes_nothing_more_into_its_sink`).
//! What a failed write leaves is freed at the drop:
//!
//! | muxer | what frees what it holds, past the stream's own parameters, at `avformat_free_context` (`avformat.c` 148–200: the `deinit` where its start ran, 158–159; then every stream — its parameters, its private data, its automatic filter — the interleaving queue's packets, the chapters, the metadata) | what its trailer frees, which a failed write skips |
//! |---|---|---|
//! | the MOV family (`movenc.c`) | `mov_free` (7925–7982): every track's sample table, its written table and fragment index, its configurations, its cover, E-AC-3's held packet, its encryption, its fragment buffer, APV's record, TTML's queue; the movie's buffer | the hybrid fragmented file's tables alone (9058), a flag this muxer never sets |
//! | Matroska, WebM (`matroskaenc.c`) | `mkv_deinit` (880–894): the cluster's and the masters' buffers, the block's unit list, the cues, the tracks | the cues' buffer the trailer itself makes (3326–3369) |
//! | MPEG-TS (`mpegtsenc.c`) | `mpegts_deinit` (2284–2308): each stream's payload and AC-3 descriptor, its nested ADTS context, the services | nothing |
//! | FLV (`flvenc.c`) | `flv_deinit` (1505–1521): the key frame positions, the last times, the metadata flags, the track map | nothing |
//! | WAV, Wave64 (`wavenc.c`) | `wav_deinit` (148–155): the peak buffers | nothing |
//! | FLAC (`flacenc.c`) | `flac_deinit` (350–357): the queued packets, each stream's | nothing |
//! | IVF, ADTS, the raw muxers (`ivfenc.c`, `adtsenc.c`, `rawenc.c`) | none needed: they allocate nothing past the stream's own parameters — ADTS's new extradata is the stream's (`adtsenc.c` 188) | nothing |
//!
//! **The terminal state on every failing call** (R22, Codex R21 1, closed
//! by class: `Finished` set on success alone, every failure ending the
//! output failed, its error kept, nothing more reaching the sink): every
//! fallible call in the life of the base's output and of this muxer, each
//! road out of it, the state it leaves, and its law. A call that reached
//! libavformat, or libavutil on what the context holds, and failed leaves
//! the context failed (`OutputPhase::Failed`), libavformat's error kept and
//! answered again at the hand-back, and the teardown closed: the guard shut
//! before the muxer's `deinit`, what the I/O context buffers discarded, no
//! flush asked of it or of the sink. A refusal made before any of it — a
//! call out of order, a text holding a NUL, a size refused by name, the
//! parameters' or a packet's build, a chapter's own allocations, each
//! freed on its failure before the context holds it — leaves the context
//! as it was (R20, r1; R15). Within the one failing call libavformat makes
//! that cannot be so closed, `av_write_trailer`, which flushes the I/O
//! context after a trailer that failed (`mux.c` 1267–1272), the bytes the
//! muxer wrote before its failure reach the sink; after it, nothing.
//!
//! | the call | its road out | the state it leaves | its law |
//! |---|---|---|---|
//! | `Output::open` | a name libavformat does not know, of a NUL, of no byte stream | no context; the sink dropped as given, nothing asked of it | `an_unknown_container_and_one_without_a_byte_stream_are_refused_by_name` |
//! | `Output::open` | the I/O context's buffer refused | no context; ffmpeg-next drops the sink, nothing asked of it | `an_allocations_failure_leaves_the_context_as_its_road_says` |
//! | `Output::open` | the context's allocation refused | no context; the guard closed before the I/O context drops, nothing asked of the sink | none: unreached — a cap that refuses the context's allocations refuses the I/O context's 32 KiB buffer, allocated first and no smaller than any of them on the muxers this release writes |
//! | `add_stream`, `add_chapter`, `set_automatic_filters`, `write_header`, `write_packet`, `write_trailer` | out of order, or after a failure | refused by name, as it was | `a_call_out_of_order_is_refused_by_name`, `a_failed_write_is_named_the_sinks_at_the_header_a_packet_and_the_trailer` |
//! | `add_stream` | a text holding a NUL; extradata too large; the parameters' rebuild | refused, as it was | `a_context_before_its_header_calls_nothing_of_its_sink`, `a_streams_metadata_disposition_and_attached_file_reach_it` |
//! | `add_stream` | `avformat_new_stream`: past `max_streams`, or an allocation | failed | `a_context_before_its_header_calls_nothing_of_its_sink` |
//! | `add_stream` | `avcodec_parameters_copy` | failed | none: unreached — its allocations are the rebuild's own, of the same sizes, made just before and refused first |
//! | `add_stream` | the replaced extradata; the metadata's copy | failed | `an_allocations_failure_leaves_the_context_as_its_road_says` |
//! | `add_chapter` | the chapter's own allocation; its title's copy | refused, the chapter freed, as it was | `an_allocations_failure_leaves_the_context_as_its_road_says` |
//! | `add_chapter` | the chapters' array's growth | failed | `an_allocations_failure_leaves_the_context_as_its_road_says` |
//! | `write_header` | the sink's fault; libavformat's | failed | `a_failed_write_is_named_the_sinks_at_the_header_a_packet_and_the_trailer`, `a_seek_the_sink_refuses_is_named_and_never_ends_in_ok`, `a_sink_that_panics_is_named_and_never_called_again`, L164 |
//! | `write_packet` | the packet's build | refused, as it was | `a_packet_reaches_libavformat_as_a_copy_never_the_callers_buffer` |
//! | `write_packet` | `av_interleaved_write_frame`: the sink's fault; libavformat's | failed | `a_failed_write_is_named_the_sinks_at_the_header_a_packet_and_the_trailer`, `a_failed_context_writes_nothing_more_into_its_sink`, L173 |
//! | `write_trailer` | the sink's fault; libavformat's — MP4's Opus of a configuration shorter than an `OpusHead` (`movenc.c` 877–887); Matroska's cluster's growth | failed (`Finished` on success alone) | `a_failed_trailer_ends_the_context_failed_and_writes_nothing_more`, L169 |
//! | `into_sink` | from `Failed` | the sink dropped, nothing asked of it; the sink's fault, else libavformat's error kept, never the sink | `a_failed_context_writes_nothing_more_into_its_sink`, `a_failed_trailer_ends_the_context_failed_and_writes_nothing_more`, `a_context_before_its_header_calls_nothing_of_its_sink` |
//! | `into_sink` | from `Writing` or `Finished`, its last flush failing | the guard closed before the sink's flush is asked; the sink dropped; the fault named | none: unreached — every call that succeeds flushes the I/O context at its end (`flush_if_needed`, `mux.c` 426–434; the trailer's, 1270), so that the last flush finds nothing to write |
//! | `into_sink` | the sink's own flush failing | the sink dropped; `Sink` named | `a_failed_write_is_reported_when_the_sink_is_handed_back` |
//! | `Drop` | from `Building`, whose header wrote nothing; from `Failed` | closed: nothing asked of the sink | `a_context_before_its_header_calls_nothing_of_its_sink`, `a_failed_context_writes_nothing_more_into_its_sink`, `a_failed_trailer_ends_the_context_failed_and_writes_nothing_more` |
//! | `Drop` | from `Writing` or `Finished` | what the I/O context buffers flushed, the guard closed where that write fails, then the sink's flush | `a_context_dropped_mid_file_frees_once_and_writes_nothing_it_held`, L37; the failing write unreached, as `into_sink`'s |
//! | `Output::abandon` | any phase | closed, as from a failure | `an_abandoned_context_writes_nothing_more_into_its_sink` |
//! | the muxer's open | a refusal or failure before the header | the output dropped while built or failed: closed | L73, L194 and every law of a refusal at open (`opened_in`: nothing written) |
//! | the muxer's open | a failure after the header — a stream's time base or parameters unread, the cover's packet | the output abandoned | L196; the time base and parameters unreached — no muxer this release writes sets a time base of no positive numerator and denominator (`avpriv_set_pts_info` refuses one) |
//! | the muxer's writes | a refusal by name, the packet handed back | as it was (R15; R20, r1) | the packet-rule laws |
//! | the muxer's writes | a failure the base answers | failed | L173 |
//! | the muxer's finish | after a failure | refused by name, the output dropped failed: closed | L173 |
//! | the muxer's finish | a trailer refused by name before it runs — no frame, a last sample too long, the `moov` past its bound, a bit rate its box cuts, an edit list it writes cut, a fact chunk it counts cut | the output abandoned | L195, L198, L188, L104, L186 |
//! | the muxer's finish | the trailer's failure; the hand-back's | failed; as the base's `into_sink` | L169 and the base's laws |
//!
//! **r2, sizes under budgets the caller raises** (a length that wraps is
//! refused): a configuration is within the ticket's budget — 16 MiB by
//! default, the caller's to raise to `INT_MAX` less its padding
//! (`CodecTicket::mirror_with`) — and a packet within the muxer's
//! [`PacketLimits`] — a gibibyte by default, the caller's to raise to
//! [`PACKET_BYTES_MAX`]. Past the defaults, the configuration writers'
//! Annex B rewrite reaches its dynamic buffer's `INT_MAX` (A4, A22; S7),
//! the `esds`'s descriptors their 28 bits (S8), `dvc1`'s units their
//! bits' `int` and its reader's bound (S9), LCEVC's split what libavcodec
//! allocates of it (A4; S10) — each bounded exactly at open — and MPEG-TS
//! sums a packet, the delimiter and configuration it adds to a picture,
//! Opus's control header, the audio payload it holds, and the PES length,
//! each in an `int` (S11) — bounded exactly at the packet. Each by its
//! seam a law shows at its bound ([`MuxOptions::with_lowered_rewrite_bound`],
//! [`MuxOptions::with_lowered_descriptor_bound`],
//! [`MuxOptions::with_lowered_reader_bound`],
//! [`MuxOptions::with_lowered_pes_bound`]; LCEVC's split by its limits).
//! Within the defaults none is reached. The configuration's other sizes
//! are out of reach whatever the budget: each a walk of the
//! configuration's own `int`, which only shrinks, or an allocation of its
//! size, as large as the configuration's own (the census's `av1.c`,
//! `evc.c`, `hevc.c`, `vvc.c`, `lcevc.c`, `riffenc.c` and Matroska's lines,
//! corrected). Matroska's dynamic buffers return their errors: its
//! header's past `INT_MAX`, FFmpeg's own answer, reported at open.
//!
//! **r3, MPEG-TS's raw AAC** (A16): MPEG-TS writes a raw AAC packet of a
//! configured track through its nested ADTS muxer, into a dynamic buffer
//! it closes unchecked — a failed growth there a null buffer and `-64`
//! bytes, copied into its payload, a memory fault (`mpegtsenc.c`
//! 1980–2003, 2232). This muxer frames each such packet in ADTS itself:
//! the 7-byte header its configuration makes and, before the first frame,
//! the program config element, as FFmpeg's ADTS writer makes them
//! (`adts_write_frame_header`, `adts_write_packet`, `adtsenc.c` 130–208;
//! [`adts_frame_header`], [`adts_pce_bytes`]), decided on the stack at the
//! packet's judgment ([`AdtsFraming`]), copied before the payload into the
//! one packet its write builds — a fallible build, its failure the write's
//! fault, nothing handed over. MPEG-TS takes a frame opening on its sync
//! word as it is (1977): its nested muxer, made at its start of the
//! configuration and freed at its `deinit`, is never fed. What ADTS cannot
//! carry is refused by name as FFmpeg's writer refuses it: at open, an
//! object type past 4, the escape sampling index, a frame of 960 samples,
//! the core coder, the extension flag ([`MuxOpenError::ConfigurationInvalid`]);
//! at the packet, a frame past the 8191 bytes its 13-bit length counts
//! ([`PayloadRule::AdtsFrameLength`]) — FFmpeg's writer checks 16 383,
//! the length then written into the fields before it. The frames read back
//! byte for byte as FFmpeg's ADTS writer makes them (L179), and a frame is
//! written whole where libavutil's allocations are held below the nested
//! muxer's buffer (L180).
//!
//! **Part 2b-i, MPEG-TS's Opus padding** (S12): MPEG-TS counts an Opus
//! track's start trim as `initial_padding * 48000` in an `int`, a signed
//! overflow past 44 739 samples either way; such a track is refused at
//! open by name ([`MuxOpenError::InitialPaddingTooLong`]; L182). With it,
//! S11 counts Opus's start trim exactly, no case left to take it as left.
//!
//! **Part 2b-i, FLV's filter split** (S13): FLV's `extract_extradata`
//! splits a packet with the limits S10 holds LCEVC's split to at open —
//! its list of units, a slot each, refused at 24 403 223 slots of
//! `H2645NAL`, and a unit's emulation prevention positions past `2^28` —
//! and an AV1 packet with its list of OBUs, refused at 44 739 242 slots of
//! `AV1OBU`; each the filter's failure of memory, which libavformat
//! returns. Each judged at the packet as the filter walks it, before FLV's
//! tag and configuration (the times, as every container's, judged first),
//! and refused by name ([`PayloadRule::SplitSize`]; L183, by its seams
//! [`MuxOptions::with_lowered_split_bounds`] and
//! [`MuxOptions::with_lowered_obu_bound`]). Part 2a reported such a packet
//! coming back as a fault; it never did: every packet that reaches a list
//! or the positions holds 89 MB and more, past the 24 bits of FLV's tag,
//! and was refused before the write — as [`PayloadRule::TagSize`], or a
//! rule before it. It is now refused by the limit FFmpeg meets first.
//!
//! **Part 2b-i, FLV's sequence header at the packet** (S14, S15): FLV
//! writes the configuration `extract_extradata` makes of an AV1 unit — its
//! sequence header and global metadata OBUs — as a new sequence header
//! before it judges the packet's own tag, four bytes more than the tag
//! holds of them, its size in 24 bits. It is judged at the packet as S6
//! judges the stream's at open, and refused by name
//! ([`PayloadRule::NewExtradata`]; L184, at 2^24 itself). H.264's, HEVC's
//! and VVC's never reach it — the first two of 256 units at least, their
//! tag past it, the third within its counts below it — and MPEG-4 Part 2
//! is refused at FLV's start: S14's arithmetic. The filter's own `int`
//! sums of an H.264, HEVC or VVC packet are unreachable, past FLV's tag
//! more than a hundredfold (S15).
//!
//! **The durations FFmpeg derives** (R21, Codex R20 2: the library's
//! question, a length that wraps refused): every duration this muxer
//! mirrors that FFmpeg derives rather than takes — by grep of `duration`
//! over libavformat's packet path (`mux.c`) and the admitted muxers'
//! writers — judged by FFmpeg's own derivation:
//!
//! | where FFmpeg derives it | of what | mirrored for | how |
//! |---|---|---|---|
//! | libavformat's guess for a packet that states none, a negative one zeroed (`guess_pkt_duration`, `mux.c` 605–633) | audio: libavcodec's count of the packet's samples, of the stream's parameters and the packet's size (`av_get_audio_frame_duration2`, `libavcodec/utils.c` 578–833), at the sample rate | WAV's and Wave64's fact chunk ([`PayloadRule::FileSize`], [`FfmpegMuxRefusal::DurationTooLong`]) | exact: asked of libavformat's own stream at the packet's judgment ([`guessed_duration`]), allocating nothing ([`Output::guessed_audio_duration`]) — no filter takes these tracks' packets, so that the packet's size is the one libavformat guesses of. Before R21 an audio guess was the frame size alone: AC-3 of none, whose guess is 1536, and PCM, whose guess is its bytes over its sample's, guessed none — L186 |
//! | the same, on MP4's AC-3 and E-AC-3 tracks | AC-3's 1536 whatever its bytes (`utils.c` 612); E-AC-3's frame size where above one, of a packet of bytes (797–798): no other branch reaches either codec | MP4's E-AC-3 join and its checks ([`Ac3Rules`]) | exact: MP4 refuses an empty packet first ([`PayloadRule::Empty`]) |
//! | the duration WAV keeps of the last packet, an `int` (`wavenc.c` 82, 412) | the duration libavformat hands | WAV's and Wave64's fact chunk | a stated one past `INT_MAX` refused ([`FfmpegMuxRefusal::DurationTooLong`]); a guess a count of samples at the sample rate its time base is of, within it |
//! | Matroska's default duration (`mkv_write_track`, `matroskaenc.c` 2058–2065, 2119–2124) | video: `avg_frame_rate` above zero in both, else `r_frame_rate`, which the base leaves unset; audio: `av_get_audio_frame_duration2` of no bytes, else the frame size, where not zero | the report's durations line ([`Rewrite::Durations`]) | exact ([`default_duration`]; R21: the rate's denominator judged, and no sample rate, as Matroska judges them) |
//! | MP4's own: a constant-size audio track's samples by its bytes (`mov_init`, 8538–8560), the E-AC-3 sample's durations summed (597), `mov_text`'s cue to the next sample (7646–7656), TTML's document to its latest end (6579–6615) | the packets | [`Mp4Place`], [`Ac3Run`], [`Cues`], TTML's span | as tables C′ and C″ |
//! | MPEG-TS's Opus samples, of each packet's table of contents (`opus_get_packet_samples`, `mpegtsenc.c` 1803–1849) | the packet | S11, S12 ([`opus_ts_samples`]) | exact (r2; part 2b-i) |
//! | `compute_muxer_pkt_fields` (`mux.c` 509–600) | derives no duration: a presentation time of the decode time where the stream reorders not | — | — |
//! | FLV's and Matroska's file durations, written as doubles | the latest end, each packet's duration as libavformat hands it | — | a guess a count of samples at a sample rate, or a frame, within each bound by arithmetic |
//!
//! **The narrow writes** (R21, Codex R20 4: the class closed by mechanism
//! — a length that wraps is refused, and refused where FFmpeg loses it):
//! every `avio_w8`, `avio_wb16`, `avio_wl16`, `avio_wb24`, `avio_wl24`,
//! `avio_wb32` and `avio_wl32`, every `put_bits` of a fixed width, every
//! `AV_W*` and every `bytestream_put_*`, over the muxers R21 keeps — the
//! MOV family's MP4, MOV, iPod and AVIF, Matroska and WebM, MPEG-TS, FLV,
//! IVF, WAV and Wave64, ADTS, FLAC and the raw AC-3, E-AC-3, DTS, H.264,
//! HEVC and AV1 streams — and every helper their callbacks reach (grep
//! R20-5). Each of the 1384 lines it prints is classified by the range of
//! what it writes: 560 constants; 409 bounded by their source, a value only
//! a stream the standards do not allow carries among them (the trust
//! model's), the `pssh` box's since A1's lift (Q2); 310 unreachable, on a
//! road no admitted table or packet takes;
//! 65 refused by an existing row; 1 out of reach by arithmetic; 18 that
//! write nothing — a comment, a bit writer opened or flushed; and 21
//! findings, below, each bounded exactly and refused by name — W16 and
//! W21, whose values are the whole track's, at `finish` (R22, the
//! coordinator's ruling on W21). The findings keep the numbers they were
//! found by: those of the muxers R21 drops, and of MP3, withheld at open,
//! went with them (W2, W3, W7–W10, W12, W14, W15, W20).
//!
//! | | where | what is written, and how it is lost | here |
//! |---|---|---|---|
//! | W1 | IVF's frames (`ivf_write_packet`, `ivf_write_trailer`, `ivfenc.c` 84, 100) | an `unsigned` raised at each packet, written at the trailer in its header's 32 bits and read back as the stream's frames and its length (`ivfdec.c` 57–65): wrapped past `UINT32_MAX` | refused at the packet that would pass ([`PayloadRule::FrameCount`]) — L189, by its seam [`MuxOptions::with_lowered_ivf_frame_bound`] |
//! | W4 | `hvcC`'s and `vvcC`'s bit depths (`hevc.c` 698–699, 1137–1148; `vvc.c` 413, 711) | the bit depths less 8 in 3 bits, which H.265 and H.266 allow to 8 — sixteen bits — read back as 0 | refused in MP4 and FLV, at open and as new extradata ([`MuxOpenError::ConfigurationInvalid`], [`PayloadRule::NewExtradata`]; table C‴) — L193 |
//! | W5 | `vvcC`'s picture (`vvc.c` 364–368, 767–771) | the SPSs' largest width and height, `uint16_t`s written in 16 bits, which H.266's level 15.5, of no limits, allows past 65 535 | as W4 — L193 |
//! | W6 | the RIFF format of WAV and Wave64 (`ff_put_wav_header`, `riffenc.c` 54–233; 149–151, 182, 195) | the block alignment — AAC's 768 a channel among them — the bits a sample and IMA ADPCM's samples a block in 16 bits; the bytes a second in 32, PCM's an `int` product, a signed overflow, another's an `int64_t` narrowed into an `int` | refused at open ([`MuxOpenError::ConfigurationInvalid`]; [`riff_format_cut`]) — L190 |
//! | W11 | FLV's tag time (`put_timestamp`, `flvenc.c` 255–258) | 31 bits of milliseconds, the top bit of the extended byte masked off | refused at the packet ([`FfmpegMuxRefusal::TimeWraps`]) — L187 |
//! | W13 | Matroska's JPEG 2000 (`matroskaenc.c` 2025–2030, 1258–1270; `ff_put_bmp_header`, `riffenc.c` 265) | the bitmap header's picture bytes in an `int`, a signed overflow past it | refused at open ([`MuxOpenError::Dimensions`]) — L192 |
//! | W16 | the MOV family's stated bit rates (`calculate_mpeg4_bit_rates`, `movenc.c` 714–763; 802, 1292–1293) | the stream's and its CPB properties' `int64_t`s in the `btrt`'s and the `esds`'s 32 bits, and the CPB buffer's eighth in the `btrt`'s 32 and the `esds`'s 24, which H.266's level 15.5 allows past them — each read where movenc reads it: the CPB average only where no average is counted, then the stated rate, then the CPB maximum; the maximum of the stated rate and the average, then of the CPB maximum; the average written as none of CPB properties of none | refused at `finish`, before the trailer runs, mirrored whole with W21 ([`FfmpegMuxRefusal::BitRates`], the box named; [`FfmpegMuxRefusal::CpbProperties`] of an entry shorter than the fields movenc reads; R22, the coordinator's ruling on W21; Codex R21 3) — the `btrt` where the `write_btrt` option resolves on ([`WriteBtrt`]: MP4's mode alone by default, `WriteBtrt::Off` the remedy), the `esds` of `mp4a`, `mp4v` and DVD subtitles; MP4's chapter track's at open ([`MuxOpenError::ChapterBitRate`]) — L198, `bit_rates_are_cut_where_movenc_cuts_them` |
//! | W18 | MP4's track header (`mov_write_tkhd_tag`, `movenc.c` 4064–4090) | the display width, the width by the aspect ratio in 16.16, past 32 bits replaced by the width alone; of a video's track and a subtitle's alike — a subtitle's width past 16 bits written as none, its height so, below zero wrapped, a DVD subtitle's of its configuration's size line (8000–8046; R22) | refused at open ([`MuxOpenError::Dimensions`]) — L191, L199 |
//! | W19 | the MOV family's edit list (`mov_write_edts_tag`, `movenc.c` 4135–4239) | the media time of version 0, the first decode time negated, in 32 bits — version 1 where the edit's span or its delay reaches `INT32_MAX` movie ticks, the whole track's; the span, its delay added, below zero — written wrapped, or of version 1 refused by FFmpeg's reader (`mov.c` 6554–6558) | refused at `finish`, before the trailer runs, of the whole track ([`FfmpegMuxRefusal::TimeWraps`], [`FfmpegMuxRefusal::NegativeSpan`]; R22, the census of exactness: judged at the first sample, as though the track ended there, until R22) — L188 |
//! | W21 | the MOV family's counted average (`compute_avg_bitrate`, `movenc.c` 703–712; 803, 1294) | the samples' bytes by 8 by the timescale over the duration, the product in a `uint64_t`, narrowed into an `unsigned`: cut past 4.29 Gb/s, raw video's among them, and of a product past 64 bits | refused at `finish`, before the trailer runs ([`FfmpegMuxRefusal::BitRates`]; R22, the coordinator's ruling: Codex R21 2): the product in 128 bits, its own wrap refused; the samples' bytes counted as movenc writes them — each rewrite mirrored exactly, read back against the written `stsz` and `stts` (L197) — and `track_duration`, the last sample's decode time and its duration as handed, from the first's — L197, L198 |
//!
//! W17, the MOV family's channels in 16 bits outside MOV, and W6's
//! channels are withdrawn: the base refuses a layout past 65 535 channels
//! before any ticket is made (`MAX_DECLARED_CHANNELS`). And `vvcC`'s parse
//! of an SPS's subpictures, which W4 and W5 read past, is mirrored as
//! FFmpeg reads it ([`records`]): `AV_CEIL_RSHIFT` of an `unsigned` width
//! (`vvc.c` 383–388), its negation shifted as unsigned, so that the bits
//! of each position are counted otherwise than H.266 codes them, and the
//! fields after them read where FFmpeg reads them.
//!
//! **Exact both ways** (R22, Codex R21 3, closed by class: every predicate
//! that mirrors an FFmpeg computation neither looser — a value FFmpeg
//! wraps, taken — nor stricter — a value FFmpeg never writes, or writes
//! whole, refused). Each value this module judges was set against the
//! condition under which FFmpeg reads it, and each value FFmpeg writes
//! against the condition under which this module judges it: the narrow
//! writes' rows, the sizes' (S), the omissions' with a selection or a
//! fallback (A), and every judgment made before the value is whole — at a
//! packet, of a value the trailer computes of the whole track. Every
//! condition on the sink's seeking holds: the base's I/O context is made
//! with a seek callback, so that it seeks (`avio_alloc_context`,
//! `aviobuf.c`), and each trailer's seekable branch is taken. 32 rows: 10
//! fixed — 7 of R22, W11's held decode time of R24, and Matroska's shift
//! of a video codec of no native id and MPEG-TS's clock of R25; 19 shown
//! exact; 3 bounds named — one ruled (the `moov`), and two where exactness would
//! need libavformat's interleaving mirrored (the samples' table; Matroska's
//! cluster, ruled in R24).
//!
//! | | the value, and when FFmpeg reads it | here, before R22 | now |
//! |---|---|---|---|
//! | W16, W21 | the MOV family's bit rates, of the whole track, at its trailer: the counted average; the CPB average only where none is counted, then the stated rate, then the CPB maximum; the maximum; the buffer in the `btrt`'s 32 bits and the `esds`'s 24 (`movenc.c` 703–763) | the stated rates and the CPB properties at open, whatever the counted average — stricter (Codex R21 3); the counted average unjudged — looser (Codex R21 2) | fixed: mirrored whole at `finish` (the coordinator's ruling; L198) |
//! | W19 | the edit list's media time of version 0, the version the whole track's span and delay choose (4135–4239) | at the first sample, as though the track ended there — stricter where the track spans `INT32_MAX` movie ticks | fixed: at `finish` (L188) |
//! | W19′ | the edit list's span, its delay added where not above zero, and the track header's duration, below zero of a track ending before zero or of every sample marked discarded: written wrapped, or refused by FFmpeg's reader (4135–4239, 3990–3994; `mov.c` 6554–6558) | unjudged — looser | fixed: refused at `finish` ([`FfmpegMuxRefusal::NegativeSpan`]; L188) |
//! | WAV's fact chunk | the last packet's duration, an `int`, and the span with it, at the trailer (`wavenc.c` 409–420, 448–462) | each packet's duration and the span with it, as though each were the last — stricter where a later packet replaces it | fixed: the span alone at the packet, the last duration and the count at `finish` (L104, L186) |
//! | W18′ | the track header's width and height of a subtitle track, as of a video's — a DVD subtitle's of its configuration's size line (4064–4090; 8000–8046) | a video's alone — looser | fixed: refused at open ([`MuxOpenError::Dimensions`]; L199) |
//! | S7 | the configuration's Annex B rewrite, cut past its buffer: the record loses a unit only where the cut takes one its walk keeps (`nal.c` 133–144; `avc.c` 67–101; `hevc.c` 862–933; `vvc.c` 898–927) | the cut refused whatever it takes — stricter | fixed: refused where it takes a unit the record keeps, `lhvC`'s upper layers among them ([`records::rewrite_cut_keeps`]; L174, `configuration_rewrites_are_held_where_their_writers_make_them`) |
//! | the packet rewrite | MP4's and Matroska's Annex B rewrite of a packet, summed in an `int`; MP4's HEVC under `hvc1`, its dynamic buffer cut past `INT_MAX` with its padding, its walk keeping all but the parameter sets (`nal.c` 74–111; `hevc.c` 1203–1250; `movenc.c` 7087–7158) | a byte more counted for each `00 00 01`, held to libavcodec's largest packet — stricter | fixed: counted exactly, against the `int`; under `hvc1` the cut judged as the walk keeps (L200, L159, L164) |
//! | W4 | `hvcC`'s and `vvcC`'s bit depths, of the SPS the walk parses — the MOV family's, FLV's and Matroska's writers (`hevc.c` 1137–1148; `vvc.c` 711) | refused where the walk writes them, Matroska's too ([`configuration_invalid`]) | exact (L193) |
//! | W5 | `vvcC`'s picture, of the SPSs the walk parses (`vvc.c` 364–368, 767–771) | as W4 | exact (L193) |
//! | W1 | IVF's frames, raised at each packet, written at the trailer where the context seeks (`ivfenc.c` 84, 96–104) | at the packet that passes 32 bits | exact: the count only grows (L189) |
//! | W6 | the RIFF format's fields as `ff_put_wav_header` chooses them — the extensible header and its fields where it takes it (`riffenc.c` 54–233) | [`riff_format_cut`], of the same branches | exact (L190) |
//! | W11 | FLV's every tag's decode time, as libavformat's shift moves it (`flvenc.c` 255–258, 1356) | at each packet, of the shift as the packet showed it — looser where a packet before the first write moved the shift after a held one (R24, the re-audit of signed arithmetic) | fixed: a held packet's decode time judged again as the shift settles ([`Held::need`]; L187, L203) |
//! | Matroska's shift | libavformat's move of early times in a Matroska file of a video codec of no native id, by presentation or decode times as the track's VFW or QuickTime mode chooses (`matroskaenc.c` 2063–2081; `mux.c` 636–717) | refused before the earliest, the mode unmirrored — stricter | fixed (R25, ruled): the mode mirrored ([`MATROSKA_QT_VIDEO`]), the times moved as FFmpeg moves them (the unit law of the shift) |
//! | MPEG-TS's clock | the clock reference of the decode time, 300 times over, in `int64_t`, `max_delay` unset and so zero (`mpegtsenc.c` 1130–1131, 1283, 1526, 1890) | both times held to `i64::MAX / 600` — stricter (Codex R24) | fixed (R25): the decode time alone, moved by the shift, to `i64::MAX / 300` (L96, L209); and (R26, Codex R25 [high]) the first on the reference's stream to `(i64::MAX − period) / 300` (L210; the carried state's census below) |
//! | W13 | Matroska's bitmap header of a codec it names no codec id of, JPEG 2000's among them (`matroskaenc.c` 2025–2030, 1258–1270) | at open, of JPEG 2000 | exact (L192) |
//! | W18 | a video track's display width outside MOV and AVIF, of an aspect ratio stated (4066–4085); the width alone where the height read is not the coded one — D-10's tags, MOV's alone (8473–8483) | outside MOV and AVIF, of a ratio stated | exact (L191) |
//! | S3 | VP9's `vpcC` level, of the picture's samples in an `int` where the ticket's level is unknown — MP4's and FLV's records (`vpcc.c` 77–122) | where the level is unknown, in MP4 and FLV | exact (L168) |
//! | S6 | FLV's sequence header, its 24-bit size (`flvenc.c` 807–914) | of every configuration FLV writes as one | exact (L172) |
//! | S8 | the `esds` descriptor's 28-bit length, of each sample entry that writes one (`movenc.c` 765–816) | [`esds_carries`] | exact (L175) |
//! | S9, S10 | MP4's `dvc1` and `lvcC`, of the configurations they parse (`movenc.c` 1102–1184; `lcevc.c` 251–339) | where MP4 writes them | exact (L176) |
//! | S11, S12 | MPEG-TS's PES sizes and an Opus track's start trim (`mpegtsenc.c` 1277–1279, 1669–2205) | of the tracks it writes so | exact (L177, L178, L182) |
//! | S13 | FLV's `extract_extradata` split, its list's slots and a unit's positions (`h2645_parse.c` 534–610) | the positions as a fresh filter's — stricter only where an earlier packet's unit made the slot at a size not a power of two | exact in what it refuses: every packet that reaches either is past FLV's tag's 24 bits, refused all the same — the rule named the split's (L183) |
//! | S14, S15 | FLV's sequence header at the packet; `extract_extradata`'s sums | as their rows | exact (L184); unreachable |
//! | A1 | the `pssh` boxes of every stream of the MOV family whose coded side data holds encryption initialization, parsed at the `moov` (`movenc.c` 5175–5210, 5449–5451) | the key ids of no bytes refused at open, in the MOV family | exact (L194) |
//! | A9, A10 | the chapter track's samples, a sample a titled chapter; `mov_text`'s end sample (7727–7815; 9025–9031) | of the modes that make a chapter track; of a cue track | exact (L149) |
//! | A16 | MPEG-TS's raw AAC: a packet opening on an ADTS sync word taken as it is; any other framed by its nested muxer, of the configuration, else written as it is (`mpegtsenc.c` 1969–2004) | the sync word judged as FFmpeg judges it; framed here, of the configuration; of none, refused | exact (L179, L180) |
//! | A25 | MP4's TTML of libavcodec's encoder, its paragraphs joined into one document, by the configuration's prefix (`movenc_ttml.c` 289–317) | of that prefix | exact (L197) |
//! | A26 | FLV's Annex B rewrite, by the configuration as of the packet (`flvenc.c` 1318–1327) | [`flv_rewrites`] | exact (L106) |
//! | A27 | MP4's HEVC of the `hvc1` tag and an Annex B configuration (`hevc.c` 1203–1250) | as the packet rewrite's row | exact |
//! | the samples' table | a sample a table entry, the `mov_text` empty sample before a first cue at zero where another track's packet makes it first (7646–7653) | room kept for that sample whatever the interleaving | a bound, stricter by one entry at [`MOV_SAMPLES_MAX`] at most: exactness would mirror libavformat's interleaving, which this release does not ([`PayloadRule::SampleTable`]) |
//! | S2, the `moov` | the `moov`'s size, of every track's chunks as libavformat's interleaving makes them (5339–5453) | an upper bound | a bound, ruled (R14), stricter past the bound alone ([`PayloadRule::MovieBox`]) |
//! | Matroska's cluster | a cluster's bytes in its dynamic buffer, up to two blocks written after the size check that would close it, by the order libavformat's interleaving writes them (`matroskaenc.c` 2746–2749, 3213–3271) | a block held to half of what the buffer holds past the cluster's limit, with room for its elements | a bound, ruled (R24, Codex R23 3b), stricter past the bound alone: exactness would need libavformat's interleaving mirrored ([`PayloadRule::ClusterSize`]) |
//!
//! **Every duration a packet's judgment reads** (R23, Codex R22, closed by
//! class: a duration is the one libavformat hands the container). Before
//! any muxer sees a packet, libavformat gives one that states no duration,
//! or a negative one not a subtitle's, its guess (`guess_pkt_duration`,
//! `mux.c` 605–633, at 1102, after the track's filter): every predicate
//! here that reads a duration reads that one — the packet's own, else the
//! guess ([`handed_duration`] over [`Guess`]: a video frame at the frame
//! rate, or a tick of a millisecond's time base or coarser; an audio
//! packet's samples as libavcodec counts them, asked of libavformat's own
//! stream; none of a subtitle or data packet). By grep of `duration` over
//! `mux.c` and the kept muxers' writers, each consumer, what it reads, and
//! where it is judged. A judgment of a duration a later packet replaces
//! waits for `finish`; one of each packet's own is made at the packet.
//! 17 rows: 6 fixed — 2 of R23, 4 of R24 (Codex R23 [high], every sum a
//! duration takes in `int64_t`, below) — 5 shown exact, 1 written whole,
//! 1 unreached, 2 of no consumer, the guess itself, and the report's
//! lines.
//!
//! | consumer | the duration it reads | here | judged |
//! |---|---|---|---|
//! | the guess (`mux.c` 605–633, 1102) | the packet's own, a negative one not a subtitle's zeroed; else the frame rate's, a tick, or libavcodec's count | [`handed_duration`], [`guessed_duration`], `Output::guessed_audio_duration` (R21) — read by every row below that judges a duration | — |
//! | MOV `check_pkt` (`movenc.c` 6925–6928) | the one handed, of each packet the track's filter puts out | [`FfmpegMuxRefusal::DurationTooLong`], a guessed one stated in the stream's time base — of the offered duration alone before R23, a guess past `INT_MAX` failing the write: fixed (L201) | at the packet |
//! | MOV `check_pkt`, a subtitle's negative duration | the packet's own, which libavformat hands as it is | [`FfmpegMuxRefusal::NegativeDuration`] | at the packet; exact |
//! | MOV skip samples (7311–7320) | the one handed, at least a frame | [`PayloadRule::SkipSamples`] — of the offered duration alone before R23, a packet of none counted as a frame: fixed (L201) | at the packet |
//! | MOV E-AC-3's join (597) and its last sample (1248–1256) | the one handed, of each packet joined; the sum | [`Ac3Rules`] — [`PayloadRule::Ac3SampleSize`], [`PayloadRule::SkipSamples`]; [`FfmpegMuxRefusal::LastSampleTooLong`] | at the packet; the last sample at `finish`; exact |
//! | MOV `track_duration`, `end_pts`, `elst_end_pts` (7289–7333) | the one handed, the last sample's and the latest end | [`Mp4Counts`], [`EditSpan`] — [`FfmpegMuxRefusal::BitRates`], [`FfmpegMuxRefusal::TimeWraps`], [`FfmpegMuxRefusal::NegativeSpan`] (R22); `end_pts`'s own sum in `int64_t` at each sample, unjudged before R24: fixed ([`FfmpegMuxRefusal::DurationTooLong`]; L204) | at `finish`; `end_pts`'s sum at the packet; exact |
//! | MOV `mov_text`'s cues (7646–7656, 9025–9031) | a cue's own: a subtitle's, of no guess | [`Cues`] — the cue's room in [`FfmpegMuxRefusal::DurationTooLong`], [`FfmpegMuxRefusal::DtsGap`], [`FfmpegMuxRefusal::CueOrder`] | at the packet; exact |
//! | MOV TTML's joined document (`movenc_ttml.c` 127–188, 289–317; `movenc.c` 6579–6615) | each paragraph's own: a subtitle's | [`FfmpegMuxRefusal::DocumentSpan`]; [`TtmlCounts`] at `finish` | at the packet; at `finish`; exact |
//! | WAV's and Wave64's fact chunk (`wavenc.c` 82, 412, 448–462, 608–616) | the last packet's handed, which each packet's replaces | [`PayloadRule::FileSize`] of the span at the packet; with the duration, and [`FfmpegMuxRefusal::DurationTooLong`], at `finish` (R22) | at the packet and at `finish`; exact |
//! | Matroska's and WebM's `BlockDuration` and `CueDuration` (`matroskaenc.c` 2896–2911, 3134–3135) | the one handed, zero of a negative one | none needed: unsigned EBML integers, written whole | — |
//! | Matroska's file and track durations (3194–3195, 3409–3411, 3460–3461) | the latest end — the time written, its codec delay and the one handed, zero of a negative one — summed in `int64_t` | written as a float and a text; the sum, unjudged before R24, a signed overflow past `INT64_MAX`: fixed ([`EndSum::Matroska`] — [`FfmpegMuxRefusal::TimeWraps`], [`FfmpegMuxRefusal::DurationTooLong`]; L202) | at the packet, held as libavformat's shift settles |
//! | FLV's file duration (`flvenc.c` 1455–1456, 1195–1197) | the latest end — the presentation time, the delay and the one handed — summed in `int64_t` | written as a double; the sum, unjudged before R24: fixed ([`EndSum::Flv`] — [`FfmpegMuxRefusal::DurationTooLong`]; L203) | at the packet, held as FLV's first decode time settles |
//! | `compute_muxer_pkt_fields` (`mux.c` 545–553, 571–599) | a decode time made of a presentation time and the duration; its count of the decode time after each packet, of the frame's samples, not its duration | unreached: the face requires a decode time; the count, unjudged before R24: fixed ([`NextDts`]; L204, L205) | at the packet |
//! | the interleaver's chunks (`mux.c` 843–879) | each packet's, against `max_chunk_duration` | unreached: none asked, 0 | — |
//! | IVF (`ivfenc.c` 83) | the last packet's, kept | no consumer: its trailer reads none (96–104) | — |
//! | MPEG-TS, ADTS, FLAC, the raw AC-3, E-AC-3, DTS, H.264, HEVC and AV1 streams | none: MPEG-TS counts an Opus packet's samples of its table of contents (`mpegtsenc.c` 1816–1848) | no consumer | — |
//! | the report's durations lines ([`Rewrite::Durations`], [`Mp4Place`], a negative duration) | the offered duration, by design: what the caller offered and the file does not keep | reports, no judgment | — |
//!
//! **Every signed sum of a time** (R24, Codex R23 [high], closed by class:
//! a value that wraps is refused, where FFmpeg loses it, and nowhere
//! stricter). A sum in `int64_t` that leaves it is a signed overflow,
//! undefined in C whatever the compiler makes of it. By grep of each `+`,
//! `-` and `+=` on a time over `mux.c` and the kept muxers' writers, each
//! sum a packet's times meet, and how it is held. Before libavformat's first
//! write its shift may still move: a packet then is judged with the shift as
//! it stands, and what it holds of each bound is kept ([`Held::need`]) — a
//! later packet before that write whose time moves the shift, or FLV's
//! first decode time, past a bound a held packet's sum then passes is
//! refused by that time ([`FfmpegMuxRefusal::TimeWraps`]). 16 rows: 8
//! fixed, 5 shown exact, 1 unreached, 2 bounds named (R25, ruled). Each
//! multiplier and scale a bound uses is the one FFmpeg's line uses (R25,
//! the class of Codex R24): MPEG-TS's 300, `SYSTEM_CLOCK_FREQUENCY_DIVISOR`
//! (`mpegts.h` 38; `mpegtsenc.c` 1526, 1890), of a delay of zero; the
//! interleaving's microseconds, `AV_TIME_BASE_Q`, rounded to the nearest
//! as `av_rescale_q` rounds (`mux.c` 978–994); FLV's and Matroska's
//! milliseconds, their streams' own time base, of no scale (`flvenc.c`
//! 1074; `matroskaenc.c` 3604); FLV's 31 bits (255–258). The two named
//! bounds' own constants — ±2^62 microseconds, and `INT64_MAX + 2` less
//! the largest codec delay — are the rulings', not FFmpeg's.
//!
//! | the sum | of | here |
//! |---|---|---|
//! | libavformat's count of the decode time after a packet, `priv_pts`: a video packet's a tick after it, an audio packet's its samples (`mux.c` 571–599, 75–92) | every packet any container is handed, before the interleaving | fixed ([`NextDts`], the remainder carried; L204, L205) |
//! | libavformat's shift, its move added to each time, a move past `INT64_MAX` answered `INT64_MIN` (`mux.c` 677–679, 688–690) | every packet of a container it moves | fixed, held as it settles (L205) |
//! | libavformat's output offset added to each time (`mux.c` 731–738) | none: the muxer asks no `output_ts_offset` | unreached |
//! | the shift's earliest, a time less its stream's earliest (653, 663) | Matroska's codec delay, the one earliest below zero | exact: within Matroska's first sum below |
//! | Matroska's and WebM's time and codec delay; its end, the duration added (`matroskaenc.c` 3144, 3194–3195) | each block | fixed ([`EndSum::Matroska`], of [`MATROSKA_QT_VIDEO`] and VFW mode; L202) — since R27 below the DURATION tag's bound, which Matroska's millisecond time base (`matroskaenc.c` 3604) puts far below `INT64_MAX` (L211) |
//! | Matroska's cluster time, a packet's time less the open cluster's, its codec delay added (3214–3219) | each packet, of the cluster the interleaving's order has opened | a bound, ruled (R25): a block's time, its codec delay added, at `INT64_MAX + 2` less the file's largest codec delay or later refused, where that delay is 2 ticks or more; an empty audio packet — a configuration's, others refused empty — judged by Matroska's first sum: exactness would need libavformat's interleaving mirrored ([`EndSum::Matroska`]; L207) — kept, fail-closed, but beyond every time the DURATION tag admits since R27 (L207, L211) |
//! | Matroska's block reference, the track's last time less this one (3024) | each block in a group | exact: both written at zero and after |
//! | FLV's end, its delay the first decode time negated (`flvenc.c` 1268, 1455–1456) | each video and audio tag | fixed ([`EndSum::Flv`], held as FLV's first decode time settles; L203) |
//! | FLV's composition time, `pts − dts` (1415, 1448) | H.264 and MPEG-4 Part 2 | exact: of a decode time in 31 bits and an offset in 24 |
//! | FLV's decode time, moved by the shift (255–258) | each tag | fixed: held as the shift settles (W11; L203) |
//! | MPEG-TS's clock reference of the decode time, 300 times over — `first_pcr += dts * 300` and `(dts − delay) * 300`, `max_delay` unset and so zero (`mpegtsenc.c` 1130–1131, 1283, 1526, 1890) — and the delay, zero, added to both times (1896–1898) | each packet | fixed: the decode time, moved by the shift, held to `i64::MAX / 300` as the shift settles; the presentation time to `int64_t` alone (R25, Codex R24: both to `i64::MAX / 600` before, stricter; L96, L209); the reference's first sum, of its period, below (R26) |
//! | the MOV family's `end_pts` (`movenc.c` 7334–7340) | each sample | fixed (L204) |
//! | the MOV family's `track_duration` and presentation offset; its edit list and track header (7321, 7330; 4135–4239, 3990–3994) | each sample; at the trailer | exact: of decode-time gaps under `INT32_MAX` across at most [`MOV_SAMPLES_MAX`] samples, and an offset under it |
//! | WAV's and Wave64's `maxpts − minpts + last_duration` (`wavenc.c` 410–412, 451, 611) | at the trailer | fixed (R29, Codex R28 [high]): each of its own header's extrema ([`FactChunk`]) — Wave64's at zero, which R28 gave WAV's start — the span judged at each packet, the sum past `int64_t` and the count at `finish` (R22) |
//! | IVF's times (`ivfenc.c` 81–86) | each packet | none signed: `uint64_t` |
//! | libavformat's interleaving's delay, each stream's last decode time less the head's, in microseconds — a time past what they hold answered `INT64_MIN` (`mux.c` 978–994) | each packet it holds, of two streams it interleaves or more | a bound, ruled (R25): of two streams it interleaves or more, a decode time outside ±2^62 microseconds refused — exactness would need its interleaving mirrored (L208, of MP4 since R27: Matroska's DURATION tag holds its times below it) |
//!
//! **Every signed sum over a muxer's carried state** (R26, Codex R25
//! [high], closed by class: a sum over a value a muxer starts or carries
//! from packet to packet, into which a packet's times are fed, is held as
//! the packet's own sums are — refused where FFmpeg's would leave `int64_t`,
//! and nowhere stricter). By grep of each `int64_t` and time-carrying field
//! of the kept muxers' contexts — `mpegtsenc.c`, `matroskaenc.c`,
//! `flvenc.c`, `movenc.c`, `ivfenc.c`, `wavenc.c`, `adtsenc.c`, `rawenc.c`,
//! `flacenc.c` — and each `+`, `-` and `+=` over it. The muxer's options are
//! FFmpeg's defaults but `write_btrt` ([`MuxOptions`]): no `muxrate`,
//! `pcr_period`, `max_delay`, `movflags` or `cluster_time_limit` is set,
//! and the context is opened of no file name. A time a packet is judged in
//! is its time as libavformat's shift moves it, at or after the earliest
//! its container writes, zero but in MP4 ([`FfmpegMuxRefusal::BeforeZero`]);
//! no time is `INT64_MIN`, libavformat's unknown. 25 rows: 2 fixed, 15
//! shown exact, 3 held as the signed sums' table holds them, 1 bound named
//! there, 3 unreached, 1 of no signed state.
//!
//! | the state, and the sum over it | here |
//! |---|---|
//! | MPEG-TS's clock reference's period on the stream it chooses — the first video stream, else the first (`select_pcr_streams`, `mpegtsenc.c` 1072–1100) — the highest multiple of a frame within 100 ms, else a tick (1046–1065), and its reference before the first, `last_pcr = first_pcr − pcr_period`, `first_pcr` zero then (1069, 1283); `pcr − last_pcr` at each PES packet's first TS packet (1569–1571) | fixed (R26, Codex R25 [high]): the stream's first decode time held to `(i64::MAX − period) / 300` ([`ts_pcr_period`]; L210) — R25 held it to `i64::MAX / 300` alone, looser |
//! | MPEG-TS's reference after the first: `last_pcr = FFMAX(pcr − pcr_period, last_pcr + pcr_period)` (1571), and the next `pcr − last_pcr` | exact: the first answer is at zero or after, every decode time at zero or after, so that each sum lies within `int64_t` |
//! | MPEG-TS's tables' times, `last_pat_ts`, `last_sdt_ts`, `last_nit_ts`, unknown at the start (1287–1289); `pcr − last_*_ts` (1323–1345) | exact: the first test is of the unknown alone, `||` stopping there; each later time a clock reference at zero or after |
//! | MPEG-TS's tables' periods (1290–1292) | exact: `av_rescale` of the defaults |
//! | MPEG-TS's `first_pcr += dts * 300` (1890) | exact: of a zero and the first decode time, within `i64::MAX / 300` (R25) |
//! | MPEG-TS's delays of `max_delay` (1503, 1877–1878), and the times they move (1896–1898) | exact: zero |
//! | MPEG-TS's held audio, `dts − payload_dts` against the audio delay (2206–2207) | exact: two decode times at zero or after |
//! | MPEG-TS's held Opus samples, `opus_queued_samples + opus_samples` (2208, 2231) | exact: at most 5760 and a packet's samples, of 120 ms |
//! | MPEG-TS's nested ADTS muxer, the decode time rescaled into its stream's time base and libavformat's count after it (1981–2001; `mux.c` 571–599) | exact: of a decode time within `i64::MAX / 300`, at a rate of 96 kHz at most |
//! | MPEG-TS's clock of the bytes written, `get_pcr`, and the null packets of a set `muxrate` (966–969, 1534–1567); the M2TS arrival times (975–980) | unreached: `muxrate` its default of one, and M2TS mode chosen by a file name, of none (1109–1113) |
//! | Matroska's cluster time, the block's time less the cluster's, `cluster_pts` the cluster's first time at zero or after (`matroskaenc.c` 3147, 3161–3163, 2888) | exact: of times at zero or after |
//! | Matroska's cluster time of the interleaving's order, its codec delay added (3214–3219) | a bound, ruled (R25), above |
//! | Matroska's `last_timestamp − ts` (3024), `duration` and `track->duration` (3194–3195) | exact and fixed, as above |
//! | Matroska's cues, each block's time and duration (962–990, 3185–3187) | exact: written as they are, compared, unsummed |
//! | Matroska's chapters, rescaled into nanoseconds (2439–2445) | exact: `av_rescale_q`, compared; each chapter at zero or after and ending no earlier ([`MuxOpenError::ChapterSpan`]) |
//! | Matroska's DASH cluster limit, `cluster_time_limit` (2746–2752, 3227–3234) | unreached: WebM's `dash` option unset; the limit compared alone |
//! | FLV's delay, the first decode time negated, and `pkt->dts < −delay` (`flvenc.c` 1267–1270) | exact: of decode times at zero or after |
//! | FLV's `last_ts`, at −1 before each stream's first (1075), and Speex's `ts − last_ts` (1340) | exact: of a decode time in FLV's 31 bits |
//! | FLV's file duration, `lasttimestamp` and the keyframes' times (1197, 1455–1467, 925) | fixed (the end, above); doubles and the index's flag, unset, else |
//! | the MOV family's sample gaps, `pkt->dts − ref`, `ref` the last sample's decode time (`movenc.c` 6901–6915), and `pkt->dts − cluster[0].dts` at each packet (7444) | exact: each gap within `INT32_MAX`, refused past it ([`FfmpegMuxRefusal::DtsGap`]), across at most [`MOV_SAMPLES_MAX`] samples |
//! | the MOV family's `start_dts`, `start_cts`, `track_duration`, `end_pts` and the edit list's and track header's sums over them (7289–7342, 1249, 3875, 3880–3895, 4141–4214) | exact and fixed, as above: `start_dts + start_cts` a presentation time; `−FFMIN(start_dts, 0)` of no `INT64_MIN`; the last sample's end within `end_pts`'s bound (L204) |
//! | the MOV family's chapter track, `end − pkt->dts` (7788–7790) | exact: of chapters at zero or after and ending no earlier |
//! | the MOV family's fragments and negative offsets — `dts_shift`, the fragments' times, `sidx`, `tfdt`, `mfra`, `prft` (6703–6733, 7255–7275, 7406–7409, 7432–7469, 5747–5952) | unreached: no `movflags` set, no fragmenting mode written |
//! | WAV's `minpts`, at `INT64_MAX` before the first, and `maxpts` at zero (`wavenc.c` 364–365); Wave64's both at zero, its header setting neither (565–593); the span over them (410–412, 451, 611) | fixed (R29, Codex R28 [high]): each muxer's own start ([`FactChunk`]); the span judged at each packet, its sum with the last duration at `finish`, WAV's of no packet refused (R28) |
//! | IVF's last time and duration (`ivfenc.c` 83–85); ADTS's, FLAC's and the raw writers' contexts | none signed: `uint64_t`; no time carried |
//!
//! **Every narrowing conversion a value of the inputs feeds** (R27, Codex
//! R26 [high], closed by class: a conversion that is undefined out of
//! range — a `double` to an integer (C11 6.3.1.4), a signed overflow of an
//! `int` product — refused where FFmpeg's would leave its type; one that
//! is implementation-defined or unsigned, as GCC and Clang define it, and
//! read as written). By grep of every cast to an integer type, every
//! `double` or `float` the kept muxers make, and every integer they format,
//! over `mpegtsenc.c`, `matroskaenc.c`, `flvenc.c`, `movenc.c`,
//! `movenc_ttml.c` with `ttmlenc.c`, `ivfenc.c`, `wavenc.c`, `adtsenc.c`,
//! `rawenc.c` and `flacenc.c`. The narrowing at a call — an `int64_t`
//! handed to `avio_wb32` — is the narrow writes' census's (R21). 21 rows:
//! 2 fixed, 15 shown exact, 4 unreached.
//!
//! | the conversion | here |
//! |---|---|
//! | Matroska's DURATION tag: each track's latest end in seconds as a `double`, cut to an `int` for its hours and minutes (`matroskaenc.c` 3456–3478), on every timed track where `IS_SEEKABLE` holds — `AVIO_SEEKABLE_NORMAL` and no `live` (90–91, 2351–2375) | fixed (R27, Codex R26 [high]): an end whose seconds pass `INT_MAX` refused at its packet, by its duration, or by its time where that alone passes ([`matroska_tag_room`]; L211). Applied on every road, which is FFmpeg's condition exactly (R28, ruled): the one road open, `Output::open` (`mediaio-ffmpeg/src/output.rs` 1053), builds its I/O context over `StreamIo::from_write_seek` (1076), which hands `avio_alloc_context` a seek callback (ffmpeg-next 9.0.0 `stream_io.rs` 148–160), so that `seekable` is `AVIO_SEEKABLE_NORMAL` (`aviobuf.c` 79), never cleared — the context's `flags` gain `AVFMT_FLAG_CUSTOM_IO` alone (`output.rs` 1115); no private option but `write_btrt` is set (1171), the header asked of none (1401), so that Matroska's `live` keeps its default of zero (`matroskaenc.c` 3680; `is_live` set nowhere else, 257, 91, 2643) and WebM's `dash` sets no `is_live`. The dominated bounds — the R24 end sum and R25's cluster bound (ruling 1a), L202's and L207's — stay as the guard of a road that does not seek or is live, should one open; until then no law reaches them, and their plants (P576, P586) cannot catch |
//! | the MOV family's XDCAM compressor name: the frame rate cut to an `int` (`defined_frame_rate`, `movenc.c` 1898–1905) and doubled for an interlaced picture, `%d` (2761–2763) | fixed (R27): the doubled rate past `INT_MAX` refused at open ([`MuxOpenError::ConfigurationInvalid`]; L212) |
//! | `defined_frame_rate` itself, and its comparisons in the XDCAM and AVC-Intra codec tags (1912–1960, 1974–2060) | exact: of a rate not below zero over a denominator above zero, at most `INT32_MAX` |
//! | the MOV family's compressor height, `%d` (2761) | exact: an `int` |
//! | the MOV family's composition offset, `(int32_t)` of an unsigned difference (6955–6959) | exact: mirrored ([`FfmpegMuxRefusal::PresentationOffset`]) |
//! | AVIF's extent offsets, `(uint32_t)` (9203) | exact: an unsigned test |
//! | the MOV family's `gama`, `lrint` of a `double` (2589–2600) | unreached: no `gamma` option set |
//! | the MOV family's `loci`, `(int32_t)` of three `double`s (4714–4743) | unreached: no `location` tag; the base sets the streams' language, file name and MIME type alone |
//! | the MOV family's SDP and ISMV manifest lines, `%d` (4285, 5457–5530) | unreached: no hint track, no ISMV |
//! | Matroska's EBML bytes, `(uint8_t)` of shifts (323, 370, 414, 751) | exact: unsigned |
//! | Matroska's stereo mode, `(unsigned)` (1704) | exact: an unsigned test |
//! | Matroska's cluster time, `(int16_t)` (3148) | exact: the test itself, of a sum held to `int64_t` (above), implementation-defined as GCC and Clang define it |
//! | Matroska's colour, mastering and projection values, and its float elements (1425–1446, 1559–1588, 421, 742) | exact: `double`s written as `double`s, of no integer |
//! | FLV's frame rate, times and duration as `double`s (`flvenc.c` 1001, 1197, 1463, 925) | exact: written as `double`s, of no integer |
//! | MPEG-TS's text test, `(unsigned)` of a `char` (`mpegtsenc.c` 940), and its service name, `%02d` (1006) | exact: unsigned; one service |
//! | WAV's file size, `(uint32_t)` (`wavenc.c` 444) | exact: written where it is at most `UINT32_MAX` (442) |
//! | WAV's `bext` time and its peak values, `(int)` and `(int16_t)` (274, 394–395) | unreached: no `write_bext` or `write_peak` option set |
//! | ADTS's frame size, `(unsigned)` (`adtsenc.c` 135) | exact: within its 13 bits ([`PayloadRule::AdtsFrameLength`]) |
//! | TTML's times, `%02"PRId64` (`ttmlenc.c` 67–80) | exact: `int64_t`s formatted whole ([`ttml_paragraph_bytes`]) |
//! | FLAC's and Matroska's channel masks, `PRIx64` (`flacenc.c` 256; `matroskaenc.c` 1097) | exact |
//! | IVF's, the raw writers' and the MPEG-TS tables' other fields | exact: no cast but the narrow writes' |
//!
//! **Every judgment at `finish`, against what each muxer writes** (R27,
//! Codex R26 [medium], closed by class: a trailer's refusal made of what
//! that trailer writes alone — never of a track, a box or a chunk it leaves
//! out). Each judgment `finish` makes before the trailer, and the omission
//! rule of the writer it mirrors. 7 rows: 3 fixed, 3 shown exact, and
//! the report's lines.
//!
//! | the judgment | the writer, and what it leaves out | here |
//! |---|---|---|
//! | [`FfmpegMuxRefusal::NoFrame`], [`FfmpegMuxRefusal::LastSampleTooLong`]: MP4's `dac3` and `dec3`, its last E-AC-3 sample's duration | `mov_write_ac3_tag`, `mov_write_eac3_tag`, `get_cluster_duration` (`movenc.c` 418–445, 612–623, 1240–1258), of a `trak` written: a file of no fragments leaves a track of no sample out of its `moov` (5350–5351, 5430–5433) | fixed (R27, Codex R26 [medium]): of a track whose `trak` movenc writes ([`TrackState::trak_written`]; L213, L41) — every AC-3 and E-AC-3 track before |
//! | [`FfmpegMuxRefusal::MovieBox`]: the `moov`'s bound | the `trak`s written, and the chapter track (5339–5453) | exact: [`TrackState::trak_written`] |
//! | [`FfmpegMuxRefusal::BitRates`], [`FfmpegMuxRefusal::CpbProperties`]: the `btrt`s and `esds`s | of the `trak`s written; AVIF's `moov` of a track of more than one sample (5441–5448) | exact |
//! | [`FfmpegMuxRefusal::NegativeSpan`], [`FfmpegMuxRefusal::TimeWraps`]: the edit lists | `mov_write_edts_tag`, of a track of a sample — `start_dts` set — `use_editlist` on in a file of no fragments (4406–4419, 8201–8212); AVIF's of its own | exact: of a track of a sample, AVIF aside |
//! | [`FfmpegMuxRefusal::DurationTooLong`], [`PayloadRule::FileSize`]: WAV's and Wave64's fact chunk | of a track of any codec but integer PCM — float PCM and the compressed alike (`wavenc.c` 347–349, 455–462, 583, 608–616) — of a sink that seeks, each of its own header's extrema (364–365; 565–593) | fixed (R29, Codex R28 [high]): of such a track of a packet, Wave64's extrema at zero, its sum held to `int64_t` and its count to `av_rescale`'s ([`FactChunk`]; L215) |
//! | WAV's fact chunk of no packet; Wave64's | WAV: `maxpts − minpts + last_duration` of `minpts` at `INT64_MAX`, `−INT64_MAX` samples, written cut — one sample in its 32 bits (364–365, 451–462); Wave64: of extrema at zero, zero samples, written whole (565–593, 611–616) | fixed (R28, ruled; Codex R27 [medium]: WAV's, a value FFmpeg writes wrong, refused at `finish`, float PCM and the compressed alike, [`FfmpegMuxRefusal::NoFrame`]; L214). R28 refused Wave64's too, on the premise that it shared WAV's start — the coordinator's error, corrected (R29, Codex R28 [high]): Wave64 of no packet finishes, its count zero (L214) |
//! | the report's lines at `finish` — the held packets, MP4's unjoined E-AC-3, its key frames, its last sample's duration | what each writer drops or rewrites | reports, no refusal |
//!
//! **Every state two kept muxers share and start otherwise** (R29, Codex
//! R28 [high], closed by class: a mirror of state that two muxers' shared
//! packet or trailer code carries starts as each muxer's own header starts
//! it, never as a sibling's). By grep of the kept muxers' `FFOutputFormat`s
//! for a `write_packet`, `write_trailer` or `init` one shares with another,
//! and of each one's header and `init` for what it sets of the shared
//! context. 5 rows: 1 fixed, 3 shown exact, 1 of no state.
//!
//! | the shared code, and its muxers | the state | each muxer's start | here |
//! |---|---|---|---|
//! | `wav_write_packet` (`wavenc.c` 383–415): WAV and Wave64 (533, 633) | `minpts`, `maxpts`, `last_duration` | WAV: `INT64_MAX`, 0, 0 (`wav_write_header`, 364–365); Wave64: none set — its context zeroed, all 0 (`w64_write_header`, 565–593) | fixed (R29, Codex R28 [high]): [`FactChunk::start`] — R28 gave Wave64 WAV's start, refusing an empty Wave64 that FFmpeg counts zero, and leaving its sum unjudged against `int64_t` (L214, L215) |
//! | `mov_init`, `ff_mov_write_packet`, `mov_write_trailer` (`movenc.c`): MP4, MOV, iPod and AVIF | each track's `start_dts`, `start_cts`, `end_pts`, `dts_shift` (8471–8474); its timescale (8590–8630); `use_editlist` (8201–8212); the fragment flags (8153–8184) | the same for every kept mode: the times unknown, the timescale the stream's — ISM's of 10 000 000 alone otherwise, not kept — no fragments; AVIF's edit list only where animated (4418–4419) | exact: the stream's time base read after the header; AVIF's own rows ([`MovMode::Avif`]) |
//! | `mkv_init`, `mkv_write_header`, `mkv_write_packet`, `mkv_write_trailer` (`matroskaenc.c`): Matroska and WebM | `cluster_pos` −1, `cluster_pts`, `duration`, each track's `ts_offset`, `last_timestamp`, `duration` (2741, 2089–2104, 3134–3195); the cluster limits, of `IS_SEEKABLE` (2745–2755) | the same for both: `IS_WEBM` changes the header's elements and the codecs taken (1842–1979, 2157–2172, 2377–2427, 3607), no packet state | exact |
//! | `mpegts_init`, `mpegts_write_packet`: MPEG-TS, its M2TS mode one muxer's (1109–1113) | the clock, the tables' times (above) | one muxer; M2TS unreached (no file name) | exact |
//! | `ff_raw_write_packet` (`rawenc.c` 31–35): the raw writers | none | — | no state |
//!
//! **MP4 and FLV, the configuration writers whose answers they ignore**
//! (table C′′′; R10, Codex R9 [high]) — every writer the MOV family's
//! sample entry calls for a video configuration (`mov_write_video_tag`,
//! `movenc.c` 2880–2930) and FLV's sequence header calls
//! (`flv_write_codec_header`, `flvenc.c` 886–899), by grep —
//! `ff_isom_write_[a-z0-9]*(` over the admitted muxers, and the dispatch's
//! own writers beside it — and each failure condition of each, by
//! mechanism ([`records`]), of one of two classes. **(a)**: a condition a
//! configuration of a stream the standards allow can reach — and one whose
//! class is unclear: mirrored exactly, and refused by name before anything
//! is handed over, at open ([`MuxOpenError::ConfigurationInvalid`]) and as a
//! packet's new extradata ([`PayloadRule::NewExtradata`]), FLV's
//! configuration its `extract_extradata` makes of a packet among them,
//! which replaces the packet's own. **(b)**: a condition only a parameter
//! set the standard does not allow reaches — a value past a range the
//! standard caps, syntax that runs out or does not parse: it rests on the
//! trust model ("a stream is one the standards allow"), as Q805's HEVC
//! stops do, and is not refused; where an (a) condition's parse passes one,
//! the parse stops there and the configuration is taken. A writer that
//! answers success and writes the record otherwise — a unit's 16-bit length
//! cut, a 16-bit count wrapped, an `hvcC` whose array runs past it left
//! empty — is refused alike, Matroska's too, whose header answers the
//! writers' failures itself (libavformat's fault at open, as `av1C`'s). New
//! extradata past the side data's 256 KiB budget is refused by that first
//! ([`PayloadRule::SideDataBudget`]): the conditions only so many bytes
//! reach have their open road alone.
//!
//! | writer | called by | condition | class | here |
//! |---|---|---|---|---|
//! | `ff_isom_write_avcc` (`avc.c` 32–143) | MP4's `avcC` (1584–1593), FLV (897); Matroska (1173) | fewer than 7 bytes, of either form | a | refused — L114a |
//! | | | an `avcC`, opening on no start code | — | written as it is |
//! | | | Annex B: an SPS, a PPS or an SPS extension past 65 535 bytes, its 16-bit length | a | refused — L114e–g |
//! | | | Annex B: a 32nd SPS, a 256th PPS, a 256th SPS extension, which H.264's identifier ranges allow | a | refused — L114b–d |
//! | | | Annex B: the SPSs with their lengths fewer than 6 bytes — none among them; no PPS, which may come in band | a | refused — L114h, L114i |
//! | | | `ff_avc_decode_sps` (196–313): its checked reader over at most 31 sets of 65 535 bytes, which cannot fail | — | none |
//! | `ff_isom_write_hvcc` (`hevc.c` 1293–1406) | MP4's `hvcC`, complete under `hvc1` (1639–1652), FLV (889), not complete; Matroska (1176) | fewer than 6 bytes | a | refused, at open and as new extradata, whatever it holds — Matroska's header answering it — and never made a record of ([`OwnRecords::makes`]) — L115a |
//! | | | an `hvcC` of fewer than 23 bytes, or of more than `init_get_bits8` takes | a | refused — L115b; the unit law |
//! | | | an `hvcC` whose array's unit runs past it: success answered, nothing written | a | refused, Matroska's too — L115c |
//! | | | a 65 536th unit of an array, its 16-bit count | a | refused — L115d |
//! | | | neither an `hvcC` nor Annex B | a | refused — L115g |
//! | | | Annex B: a unit of the five kept types — VPS, SPS, PPS, SEI — whose RBSP `init_get_bits8` takes not | a | refused — the unit law |
//! | | | Annex B: a kept unit past 65 535 bytes, its 16-bit length cut, success answered | a | refused, Matroska's too — L115h |
//! | | | a unit of a layer but the base's and the alpha layer's a VPS extension names before it, of Annex B — of an `hvcC`, of any layer but the base's, its VPSs unparsed — skipped, the record written without it, the layer's parameter sets lost (888–889, 393–458, 1340–1360) | a | refused, Matroska's and FLV's too — but in MP4 of a stream flagged multilayer, whose `lhvC` writes them, below (R11, ruling 1; [`records::hvcc_drops_layers`]) — L141 |
//! | | | Annex B: a multilayer SPS whose VPS the record holds not before it (642–652) | a | refused — L115i |
//! | | | Annex B: an SPS of more than 31 long-term reference pictures, which the standard allows to 32 (750–751; `hevc/ps.c` 1524) | a | refused where libavformat converts; of a record this muxer makes, unparsed (917–919), taken — L115j |
//! | | | Annex B: an SPS of more than 64 short-term reference picture sets, or of a set whose pictures' bits run past it (739–740, 609–610) | b | not refused — L122 |
//! | | | Annex B: a set predicted from one past the count; the VPS's, PPS's and VUI's parses, whose failures are read and ignored | — | never reached; none |
//! | | | complete: no VPS, SPS or PPS, or more than 16, 16 and 64 (1087–1093) | a | refused — L115e, L115f |
//! | | | Annex B: the last SPS's luma or chroma bit depth less 8 past 7 — sixteen bits, which H.265's 4:4:4 16 Intra profile allows — held in a `uint8_t` and written in 3 bits, read back as 0, a depth of 8 (698–699, 1137–1148; R21, census R20-5) | a | refused — L193 |
//! | `ff_isom_write_lhvc` (`hevc.c` 1408–1413) | MP4's `lhvC` (1654–1674), for a stream flagged multilayer (2893–2898) — handed the flag, which MP4 keeps where `lhvC` is written ([`kept`], [`handed_multilayer`]; R11, ruling 1) | its answer read: logged, the box not written — every layer's units walked and parsed, the record of the units of a layer past the base's: complete, of no such SPS or PPS, or of more than 16 and 64 | a | where `hvcC` drops a layer's units: refused, the layer lost — L141; of none: the flag lost, reported ([`Uncarried::Disposition`]) — L141 |
//! | | | a unit written past 65 535 bytes, its length cut; a record whose arrays take fewer than 8 bytes — of no unit past the base layer's — which FFmpeg's reader refuses, the file with it (`mov.c` 8907–8914, 2248–2253) | a | refused ([`records::lhvc`]) — L141 |
//! | `ff_isom_write_vvcc` (`vvc.c` 879–936) | MP4's `vvcC` (1706–1723), FLV (891); Matroska (1179) | fewer than 6 bytes | a | refused — L116a |
//! | | | a `vvcC`, its first five bits set | — | written as it is |
//! | | | neither a `vvcC` nor Annex B | a | refused — L116b |
//! | | | Annex B: a kept unit — OPI, VPS, SPS, PPS, SEI — whose RBSP `init_get_bits8` takes not | a | refused — the unit law |
//! | | | Annex B: a 65 536th unit of a type, its 16-bit count wrapped; a unit past 65 535 bytes, its length cut — success answered (464–466) | a | refused, Matroska's too — L116g, L116f |
//! | | | more than 16 VPSs; no SPS or more than 16; no PPS or more than 64 (683–688) | a | refused — L116c–e |
//! | | | a VPS or SPS of eight sub-layers, which the standard caps at seven: arrays indexed past their end, the 3-bit count wrapped (146–150, 208–216, 706) | b | not refused |
//! | | | where a VPS is parsed or an SPS states its profile, tier and level — the record then writing them and the fields beside: the last SPS's bit depth less 8 past 7, sixteen bits, written in 3 bits; the SPSs' largest picture past 65 535, `uint16_t`s written in 16 bits, which H.266's level 15.5 allows (333–416; 711, 767–771; R21, census R20-5) | a | refused — L193 |
//! | | | an SPS of subpictures: their positions counted of `AV_CEIL_RSHIFT` of an `unsigned` width, whose negation shifts as unsigned (383–388), so that the bits FFmpeg skips are not the ones H.266 codes, and the fields after them read where FFmpeg reads them | — | mirrored as FFmpeg reads it ([`records`]) — the unit law |
//! | | | an SPS of a subpicture id length past 16, which the standard caps, or that runs out before the fields the record writes | b | not refused |
//! | `ff_isom_write_evcc` (`evc.c` 298–385) | MP4's `evcC` (1676–1691) | fewer than 8 bytes | a | refused — L117a |
//! | | | an `evcC`, of version 1 | — | written as it is |
//! | | | a unit whose header has the forbidden bit or no type, or of fewer than two bytes left (`evc.h` 32–46) | a | refused — L117b |
//! | | | a unit's length of zero, or past what is left | — | the walk stopped, what it holds written |
//! | | | an SPS too short for its reader, or longer than it takes (86–90) | a | refused — L117e |
//! | | | an SPS of an id past 15, or a chroma format past 3 (95–96, 112–113) | b | not refused |
//! | | | an SPS of a bit depth past 14, which the record's three bits hold not (121–122) | a | refused — L117d |
//! | | | a 65 536th unit of a type, its 16-bit count wrapped; a unit past 65 535 bytes, its length cut | a | refused — L117g, L117f |
//! | | | no SPS, or more than 16 (226–227) | a | refused — L117c |
//! | `ff_isom_write_lvcc` (`lcevc.c` 251–339) | MP4's `lvcC` (1693–1704) | at most 6 bytes | a | refused — L118a |
//! | | | an `lvcC`, opening on no start code | — | written as it is |
//! | | | the units' split failing: one of more bits than `init_get_bits` takes (`h2645_parse.c` 637–639) | a | refused — the unit law |
//! | | | no IDR or non-IDR unit | a | refused — L118b |
//! | | | an IDR or non-IDR unit of no sequence or no global configuration (167–168) | a | refused — L118c |
//! | | | a block of a reserved size type, of a size past `INT_MAX`, or running to its unit's end; a global configuration of a reserved resolution type or of no dimensions (64–74, 147–148) | b | not refused |
//! | | | a unit written past 65 535 bytes, its 16-bit length cut; 65 536 IDR or non-IDR units, their 16-bit count | a | refused — L118d, L118e |
//! | `ff_isom_write_vpcc` (`vpcc.c` 157–227) | MP4's `vpcC` (1628–1637), of the first sample where none is stated (7024–7041), FLV (895) | the stream's pixel format of no descriptor | a | refused — L119a |
//! | | | of chroma subsampled otherwise than 4:2:0, 4:2:2 or 4:4:4 — VP9's 4:4:0 among them | a | refused — L119b |
//! | | | where the profile is unknown or the format's depth none, a configuration past what `init_get_bits8` takes | a | refused, at open and at MP4's first sample — L119c |
//! | | | a profile neither stated nor derived, written as `AV_PROFILE_UNKNOWN`'s low byte (192–197): a format of no depth alone, a hardware frame's, which no demuxer's ticket holds | — | outside the trust model |
//! | `ff_isom_write_av1c` (`av1.c` 399–502) | MP4's `av1C` (1573–1582), FLV (893); Matroska (1162) | every condition (R9: ruling 4c) | a | refused — L109 |
//! | `mov_write_av3c` (`movenc.c` 1599–1616) | MP4's `av3c` (1618–1626) | fewer than 4 bytes — none among them | a | refused, none as missing — L120a |
//! | | | a sequence header, of no record's version, past 65 535 bytes, its 16-bit length cut | a | refused — L120b |
//! | `mov_write_dvc1_tag` (`movenc.c` 1102–1201) | MP4's `dvc1` (2915–2916), of a configuration | no sequence header — VC-1's simple and main profiles' `STRUCT_C` among them | a | refused — L120c |
//! | | | a sequence header of another profile than the advanced one | b | not refused |
//! | `ff_isom_write_apvc` (`apv.c` 80–205) | MP4's `apvC` (1725–1738) | no answer: it returns none | — | none; its record is MP4's parse of the packets (`ff_isom_parse_apvc`, 253–318; `movenc.c` 7199), whose answer MP4 ignores |
//! | `ff_isom_parse_apvc` (`apv.c` 253–318), of each packet | MP4's `apvC` | a frame's information past a PBU type's 255, its 8-bit count (`apv_add_frameinfo`, 233–250): the parse failed there, the record written without it | a | refused at the packet ([`PayloadRule::ApvFrameInfo`]; R11, ruling 2) — L140 |
//! | | | a packet of fewer than 8 bytes or of no signature; a PBU that does not split; a frame header of a reserved field set, of 4:2:0 or a chroma format past 4, of a bit depth below 10 or past 16, or its tiles not parsing (`cbs_apv.c` 162–244; `cbs_apv_syntax_template.c` 19–330): nothing of the packet recorded | b | not refused |
//! | | | a frame of an odd bit depth, which no profile allows: the parse stops there | b | not refused, mirrored ([`records::apv_frame_infos`]) |
//! | | | a sixth PBU type's entry (`av_assert0`, 214) | — | never reached: five types are recorded |
//! | FLV's `extract_extradata` (`extract_extradata.c` 166–275) | FLV, a track of no configuration (1495–1501) | a packet of no unit `ff_h2645_packet_split` splits off: the filter refuses it, and libavformat drops it | a | refused ([`PayloadRule::NalUnits`]) — L121 |
//! | | | a packet whose split passes what libavutil allocates — its list of H.264's, HEVC's or VVC's units past 24 403 222 kept, of AV1's OBUs past 44 739 241, or a unit's emulation prevention positions past `2^28` (`h2645_parse.c` 590–610, 113–125; `av1_parse.c` 67–80): the filter's failure of memory, which libavformat returns (`mux.c` 1132–1140) — a packet past FLV's 24-bit tag too (R20, part 2b-i) | a | refused by the filter's name, judged before the tag's ([`PayloadRule::SplitSize`]; S13) — L183 |
//! | | | the configuration it makes of a packet's parameter sets, which the writer writes | a | judged as the writer's, above — L121 |
//! | each writer | — | an allocation (R19: no longer outside the trust model) | — | MP4's and FLV's callers discard the answer, the record written empty or cut — R19's census, A4 and A22, each detected at `finish` by the write audit (#95); Matroska's returns it, its fault at the header |
//!
//! **MP4, the packets it makes itself** (table C′) — every place MP4's
//! writer makes or hands on a packet of its own, by grep (#82's R5 lists
//! each `ff_mov_write_packet`, `mov_write_single_packet` and
//! `mov_write_subtitle_end_packet` call, every `av_new_packet`,
//! `av_packet_alloc` and `av_packet_ref` in `movenc.c` and `movenc_ttml.c`,
//! by the function it is in). Each meets `check_pkt` as a caller's packet
//! does (6897–6930), and is held here to it, or reported:
//!
//! | packet | made by, and when | its times, and the rules it meets | here |
//! |---|---|---|---|
//! | a chapter's sample | `mov_create_chapter_track`, at the header (7727–7815, from 8851–8853) | each titled chapter's start and end counted in the movie timescale — `av_gcd_q` of the streams' time bases, at least 1000 (8427–8446) — its duration their distance; the first counted from zero, the track's start being 0 (8448–8474), each later one from the last; `ff_mov_write_packet`'s answer ignored (7807): a duration past `INT_MAX` loses the sample, a start before the last or `INT_MAX` or more after it is moved | refused at open ([`MuxOpenError::ChapterSample`]), the movie timescale mirrored |
//! | an empty `mov_text` sample | `mov_write_subtitle_end_packet` (7479–7497), from `mov_write_packet` before a packet past the track's end (7646–7653) — at zero before the first cue — and from the trailer after the last (9025–9031) | `track_duration`, the last cue's end counted from the track's first sample, its decode time; `check_pkt` counts its gap from that cue's decode time, and the next cue's from it | table C″; reported ([`Rewrite::CueEnds`]) |
//! | TTML's joined sample | `mov_write_squashed_packet` at the trailer (6579–6615, from 9036–9037), its bytes `ff_mov_generate_squashed_ttml_packet`'s document (`movenc_ttml.c` 236–317) | from zero to the latest paragraph's end (108–110, 178, 212–213, 305–306); no paragraph meets `check_pkt` itself; refused past `INT_MAX` ticks, failing the trailer and the file | a paragraph ending past `INT_MAX` refused ([`FfmpegMuxRefusal::DocumentSpan`]); its bytes, table B; reported ([`Rewrite::ParagraphsJoined`]) |
//! | a timecode track's sample | `mov_create_timecode_track` (7827–7870), at the header, for a video stream with `timecode` metadata, or the context's (8339–8369, 8865–8885) | — | never made: the context and its streams carry no `timecode` ([`Output`] writes a stream's language, filename and MIME type alone) |
//! | E-AC-3's joined samples | `handle_eac3` (577–606) | table C″ | table C″ |
//! | the cover's picture | held by `mov_write_packet` (7606–7618), written by `mov_write_covr` at the trailer (4815–4839) | — | the cover road writes one |
//! | an RTP hint packet | `ff_mov_add_hinted_packet` (`movenchint.c` 405–429), with `-movflags rtphint` alone | — | never made: no flag is set |
//!
//! Matroska makes no packet of its own.
//!
//! **MP4 and Matroska, what they write of what they take** (table C″) —
//! every road on which a writer takes a packet without writing it at once
//! as a sample of its own, by grep (#82's R6 lists every `goto end`,
//! `return 0`, `av_packet_ref`, `av_grow_packet`, `av_packet_move_ref`,
//! `ff_packet_list_put` and `mov_write_subtitle_end_packet` on MP4's packet
//! path, and every `cur_audio_pkt` on Matroska's, by the function it is
//! in). The writer's own checks run against what it has written:
//! `check_pkt` counts a packet's gap from the last sample MP4 wrote on the
//! track, none before the first (6897–6930), and that sample moves only
//! where MP4 writes one. Each check here is made against the same, and
//! moves only there.
//!
//! | road | the mechanism | what is written | here | law |
//! |---|---|---|---|---|
//! | E-AC-3's frames of fewer than six blocks | `handle_eac3` (577–606): held in `info->pkt`, joined by `av_grow_packet` until six, then written as one sample; nothing written before | one sample: the first packet's decode and presentation times, flags and side data (588); the bytes joined (593–595); the durations summed (597); the last packet's own duration for its skip samples and the edit list's end (6940, 7311–7342) | each packet's gap counted from the last sample written, none before the first ([`FfmpegMuxRefusal::DtsGap`]); libavformat's own rules on every packet as taken, which meet it before the hold ([`FfmpegMuxRefusal::RepeatedDts`]); the joined bytes within `av_grow_packet`'s bound ([`PayloadRule::Ac3SampleSize`]); the run's skip samples judged at its last packet, against that packet's duration, a held packet's never ([`PayloadRule::SkipSamples`]) — where a frame size is stated, which no demuxer's AC-3 or E-AC-3 ticket states (`demux.c` 2076–2087); a joined packet's side data reported dropped, and its new extradata, which MP4 reads before holding it (7044–7074) into a sample entry made from its parse (612–666); the durations counted between the samples written ([`Rewrite::Durations`]) | L57, L58; the unit laws |
//! | the last sample, joined | the trailer reads its duration from the sum and asserts it within `INT_MAX` (`get_cluster_duration`, 1248–1256: `av_assert0` ends the process), and ends the edit list at its last packet's duration (7329–7342) | — | refused at `finish` past `INT_MAX` ([`FfmpegMuxRefusal::LastSampleTooLong`]); its end reported at `finish` ([`Rewrite::Durations`]) | L59, L60 |
//! | E-AC-3's blocks short of six at the end | `mov_free` frees the run (7951–7955) | dropped | reported at open ([`Rewrite::Ac3Parsed`]) | L61 |
//! | an AC-3 frame that does not parse | `handle_eac3` (481–493): dropped before the track's first sample, refused after | — | refused ([`PayloadRule::Ac3Header`]) | L25 |
//! | `mov_text`'s empty samples | `mov_write_packet` (7646–7653): before a packet of any track whose decode time, in its own ticks, passes the cue track's `track_duration`, where the track's last sample is a cue or it has none; the trailer's after the last (9025–9031) | an empty sample at `track_duration` — the last cue's end counted from the track's first sample, read as a decode time — the one at zero first; none before a cue at or before it, so that the last cue is shortened to it ([`Cues::take`]) | each cue's gap counted from the sample before it, the empty one where MP4 writes it first ([`FfmpegMuxRefusal::DtsGap`]); a cue's duration within `INT_MAX` of its empty sample's ([`FfmpegMuxRefusal::DurationTooLong`]); a cue before the end MP4 marks taken as MP4 writes it, the last cue's shortening reported ([`Rewrite::Durations`]) — but where another track's packet can make MP4 mark the end first, one counted in finer ticks or one handed more than libavformat's 10 s of interleaving past the end; and a first cue before zero, which MP4's reader drops, counting the samples after it from the edit list's start (`mov_fix_index`, `mov.c` 4374–4682): refused ([`FfmpegMuxRefusal::CueOrder`]) | L15, L53, L65, L66; the unit law |
//! | TTML's paragraphs | `mov_write_packet` (7658–7684): queued by `ff_packet_list_put`, joined at the trailer | table C′ | table C′ | L54 |
//! | the cover's picture | `mov_write_packet` (7606–7619): held by `av_packet_ref`, a second ignored | its one picture, at the trailer (4815–4839) | the cover road writes one | L10 |
//! | an empty packet | `mov_write_single_packet` (7431–7441) | dropped — a configuration's, of MPEG-4 ALS, AAC, AV1 or FLAC, after its new extradata is taken (7412–7428) | refused ([`PayloadRule::Empty`]); a configuration's taken, no sample counted, so no reference moved | L17, L72 |
//! | a timed ID3 packet | `mov_write_packet` (7586–7589) | an `emsg` box, no sample | not reached: MP4's tag tables hold no timed ID3, refused at open ([`MuxOpenError::CodecNotCarried`]) | — |
//! | IAMF's packets | `mov_build_iamf_packet` (7594–7603) | — | not reached: no stream group | — |
//! | a fragment's | `mov_flush_fragment` (6673–6881) | none: no mode this release writes fragments — ISMV's, which its start made fragmented (8177–8179), dropped in R21 | not reached | — |
//! | Matroska's audio packet | `mkv_write_packet` (3254–3271): held by `av_packet_ref` until the next packet, or the trailer (3300–3306) | the packet as taken, one packet later, its cluster's checks made then (3122–3200) | the rules its own write met, its block's bound counting the block before it (table B) | L1, L49 |
//! | libavformat's interleaving | `ff_interleave_packet_per_dts` (`mux.c` 940–1003): every packet queued, written in decode-time order across the streams, each stream's own in its order | every packet as taken | a track's rules are its own; across tracks, MP4's `mov_text` empty samples, above | L66 |
//! | the automatic filters | table B | table B | table B | table B's |
//!
//! **MP4, the header** (`mov_init`, 8129–8700; `mov_write_header`): refused
//! by name first — TrueHD's experiment (8580–8587), a picture past 65535
//! (8494–8497), MPEG audio layer III below 16 kHz (8562–8574), TTML's
//! `dfxp` tag (8597–8611), and each mode's own (table H); libavformat's own
//! faults at open otherwise.
//!
//! **Matroska and WebM, the header** (`mkv_init`, 3513–3560;
//! `mkv_write_header`, 2662 on, each codec's private data assembled,
//! 1150–1300): refused by name first — what Matroska does not yet write
//! (3518–3530, [`MuxOpenError::CodecNotCarried`]), an attachment without a
//! filename or a MIME type (2538–2543, 3606–3613), a chapter's span
//! (2445–2451, [`MuxOpenError::ChapterSpan`]); a configuration its private
//! data's parser refuses, frame cropping its track entry refuses
//! (1857–1870), is libavformat's fault at open.
//!
//! **Matroska and WebM, the packet path** (`matroskaenc.c`):
//!
//! | check | source | here |
//! |---|---|---|
//! | new extradata: AAC's an AudioSpecificConfig libavcodec parses, within the space reserved for it — the configuration's length, or `MAX_PCE_SIZE` where there was none — and none where the header reserved no output sampling frequency, which every update rewrites after the sampling frequency, the header writing it only where the stated configuration has an extension sample rate or none is stated | `mkv_check_new_extra_data` 3065–3082; `mkv_update_codecprivate` 1334–1365; `get_aac_sample_rates` 1116–1150; 2129–2135 | [`PayloadRule::NewExtradata`] — on the first frame AAC's filter converts, the configuration the filter makes in its place, held to the same space and the same reservation ([`aac_output_rate_reserved`]) |
//! | new extradata: FLAC's of the configuration's length | 3084–3097 | [`PayloadRule::FlacStreamInfo`] |
//! | AV1 or AAC with no configuration: every packet refused but one bringing new extradata, which configures the track (3065–3087, 3098–3115); AV1's written into the CodecPrivate room the header reserved, `(AV1_SANE_SEQUENCE_HEADER_MAX_BITS + 7) / 8 + 100` bytes, as `ff_isom_write_av1c` writes it, past which only its first four bytes are written, its OBUs lost (1160–1165, 1334–1369), and every later one ignored | taken where the first packet brings one — AAC's an ADTS frame or new extradata, AV1's new extradata whose `av1C` fits the room ([`PayloadRule::ConfigurationAbsent`] where it brings none; [`PayloadRule::NewExtradata`] where it does not fit, or `ff_isom_write_av1c` fails on it; R9: ruling 4a — L108; R10, L4 — L124) |
//! | a packet with no timestamp | 3140–3143 | a reordering stream's refused ([`FfmpegMuxRefusal::MissingPts`]); libavformat fills it otherwise |
//! | a time before the earliest written, which libavformat's first write moves every stream's times past (`mux.c` 636–717) | 2089–2104, 3538–3541 | mirrored, reported ([`Uncarried::TimesShifted`]); a packet after that write the move leaves before it refused ([`FfmpegMuxRefusal::BeforeZero`]) — every one where a video track of no native id makes the times judged uncertain (2025–2081) |
//! | the Annex B rewrite | 3574–3582 | reported ([`Rewrite::LengthPrefixed`]); its size, table B |
//! | WavPack's blocks | 2775–2816 | [`PayloadRule::WavPackBlocks`]; reported ([`Rewrite::WavPackHeaders`]) |
//! | ProRes's atom | 3584–3587 | [`PayloadRule::ProResAtom`] |
//! | AV1's OBUs | 3589–3590 | [`PayloadRule::Obus`] |
//! | WebVTT's lines | 2828–2853 | [`PayloadRule::WebVttCue`]; their size within the cluster's |
//! | an empty audio packet, dropped | 3266–3268 | [`PayloadRule::Empty`]; but a configuration's packet of AAC or FLAC, whose new extradata Matroska takes first (3065–3097): taken, no block (L72) |
//! | a subtitle's negative duration, written as zero | 3134 | reported ([`Rewrite::Durations`]) |
//! | the block's side data | 2864–3010 | table A |
//! | the cluster's buffer | 2746–2749, 3213–3271 | table B |
//!
//! **Matroska and WebM, the trailer** (3292 on): the audio packet held back
//! is written (3300–3306) under the rules its own write met; the cues, the
//! seek head and the reserved track entries are patched in place — a seek
//! the sink fails is named ([`OutputError::SinkSeek`]); nothing of the
//! caller's is judged there.
//!
//! **Another container:** its checks are its own, and libavformat's fault
//! where it refuses after taking a packet; what is claimed of it is
//! memory's — tables A and B.
//!
//! ## D. A track's kind and its media type
//!
//! Judged before any stream is added ([`MuxOpenError::MediaTypeMismatch`]):
//! a timed track's stream is made of its ticket's media type, and its
//! packets are judged by the track's kind, so the two must agree, and the
//! codec's own descriptor with them (`avcodec_get_type`).
//!
//! | kind | the ticket's media type | the codec's descriptor |
//! |---|---|---|
//! | video | video | video, or none in this build |
//! | audio | audio | audio, or none |
//! | subtitle | subtitle | subtitle, or none |
//! | data | data | data, or none |
//! | attachment | any: its road makes its stream's media type itself — an attachment stream, or a cover's video stream ([`StreamMedia::Attachment`], [`StreamMedia::Cover`]); libavformat's demuxers deliver a font as an attachment stream and cover art as a video one (`ff_add_attached_pic`, `demux_utils.c` 107–140) | any: the codec names the file |
//! | unknown | refused by its own name ([`MuxOpenError::UnknownTrackKind`]) | — |
//!
//! ## E. The report: what a container adds, reinterprets or drops
//!
//! What reads back otherwise than the table and the packets state, beyond
//! the report table, the packet-rule table's reported rows and the
//! side-data table above — each from the writer's source and its reader's.
//!
//! | what | where | here |
//! |---|---|---|
//! | the default flag MP4 adds | MP4 enables the first video, audio and subtitle track of each type where none of the type declares the default flag, a cover excepted (`enable_tracks`, `movenc.c` 7883–7923); its reader reads the enabled flag as the default | reported at open ([`Uncarried::DispositionAdded`]) |
//! | the attached picture a cover reads back as | MP4's cover, read back as an attached picture (`mov_write_covr`, 4815–4839); a Matroska attachment of a GIF, JPEG, PNG or TIFF MIME type, which its reader turns into one (`matroskadec.c` 817–824, 3509–3533) | the flag kept where declared, reported where added ([`Uncarried::DispositionAdded`]) |
//! | MP4's paired roles | one DASH role, `caption`, for the hearing impaired or captions, and one, `description`, for the visual impaired or descriptions — written for either flag, read back as both (`mov_write_track_kinds`, `movenc.c` 4338–4356; `isom.c` 450–462; `mov.c` 8994–9004) | the partner reported where added ([`Uncarried::DispositionAdded`]) |
//! | Matroska's default flag | written as declared: its `default_mode` is `passthrough` (`matroskaenc.c` 3684) | — |
//! | an attachment of no bytes | Matroska's reader drops it as incomplete (`matroskadec.c` 3510–3512); MP4 skips the cover (`movenc.c` 4823) | not written, and reported at open ([`Uncarried::Attachment`]) |
//! | a chapter's id | MP4 keeps none: its reader numbers chapters by position (`mov.c`'s `chpl` and chapter track); Matroska renumbers every chapter from 1 where one's id is 0 or repeats (`matroskaenc.c` 2399–2442) | reported at open ([`Uncarried::ChapterId`]) |
//! | a chapter's span | MP4 counts it in its movie timescale (table C′) and its reader ends each chapter where the next starts (`movenc.c` 7727–7815); Matroska counts it in nanoseconds (2439–2440), each rounded to the nearest | reported at open where an instant moves ([`Uncarried::ChapterSpan`]) |
//! | a chapter without a title, a title past 65535 bytes | MP4 writes every chapter into its Nero list but a titled one alone into its chapter track, which its reader lays over the list by position; a title with a 16-bit length (`movenc.c` 7791–7807) | refused at open ([`MuxOpenError::ChapterWithoutTitle`], [`ChapterTitleTooLong`](MuxOpenError::ChapterTitleTooLong)) |
//! | a chapter's title, read back otherwise (R17, Codex R16; the census of chapter titles below) | the MOV family's untitled chapter read back titled empty; a title past its chapter track's 16 bits read back cut | a title the chapter never had refused at open ([`MuxOpenError::ChapterWithoutTitle`], [`ChapterTitleTooLong`](MuxOpenError::ChapterTitleTooLong)); a title lost reported — none of the muxers written since R21 loses one |
//! | VP9's hidden frames, still held at the stream's end | dropped by the filter, which no later frame shows (`vp9_superframe.c` 198–207) | reported at `finish` ([`Uncarried::Held`], with the report [`CarrierMuxer::finish_into_sink`] hands back): the muxer cannot know at a held frame that none will follow, and does not refuse the file for it |
//! | PGS segments, still held at the stream's end | written as one packet marked corrupt (`pgs_frame_merge.c` 77–83) | held by this muxer, not FFmpeg's filter: handed back on asking ([`CarrierMuxer::take_held`]), else not written, reported at `finish` ([`Uncarried::Held`]) |
//! | MP4's durations, where packets do not abut | kept only as the distance to the next decode time (`movenc.c` 1241–1259), counted between the samples MP4 writes (table C″); a constant-size audio track's, PCM's, as its samples, its sample table counting each sample one tick from the track's first, so that a packet's time is its place, the samples before it (`mov_write_stts_tag`, 3241–3256; `mov_build_index`, `mov.c` 5015–5100) | reported as learned ([`Rewrite::Durations`]); PCM's moved packet as the timeline it moves ([`Rewrite::Timeline`]; R11, Q869 L7 — L138), its duration where it is not its samples |
//! | an E-AC-3 track's last sample, joined | the edit list ends it at its last packet's duration (`movenc.c` 6940, 7329–7342), short of the frames it joins | reported at `finish` ([`Rewrite::Durations`]) |
//! | an E-AC-3 track's frames short of a sample at its end | freed unwritten, the run MP4 joins them in (`mov_free`, `movenc.c` 7951–7955) | reported at `finish` ([`Uncarried::Unjoined`]), the packets counted, as VP9's held frames are (the Fable delta gate's R3); the joining reported at open ([`Rewrite::Ac3Parsed`]) |
//! | an audio track's channel layout (R10, L1; grep L1) | RIFF's formats — WAV and Wave64 — write a channel mask in their extensible form alone, for a native layout but mono and stereo, above 48 kHz, for E-AC-3 and DFPWM, and above 16 bits a sample but IEEE float's, and that mask only below `0x40000` (`riffenc.c` 79–84, 188–197), read back as its layout where it names the stream's channels, else as the count (`riffdec.c` 62–92, 141–275); Matroska and WebM, and MP4 of no layout box, write the count alone (`matroskaenc.c` 2130; `movenc.c` 1438–1449), MP4's PCM of two channels and more its `chnl` box, read back as written (1299–1339, 1524–1525; `mov_chan.c` 768–859); raw FLAC and Matroska write FLAC's mask comment for a native layout within `0x3FFFF` its own order does not name (`flacenc.c` 244–259; `matroskaenc.c` 1077–1114); FLV a legacy codec's mono or stereo flag, read back as `av_channel_layout_default`'s, and an extended codec's multichannel configuration, of its first 18 mask bits and six from `AV_CHAN_LOW_FREQUENCY_2`, a custom map's channels of those, `AV_CHAN_UNKNOWN` for any other, and the default for another order (`flvenc.c` 722–761, 910–913; `flvdec.c` 1657–1669, 1706–1745); the decoder `avformat_find_stream_info` opens on the first packets keeps that or sets its own — every PCM, ADPCM and DPCM decoder but DVD PCM's, Blu-ray PCM's, SMPTE 302M's, G.722's, G.726's and VIMA's keeps it, as do 34 others and a codec of no decoder in the build, and FLAC's fills its own order in where the container states none of the stream's count (`libavcodec/flac.c` 173–185) — and a codec's own reads back as it is, which the trust model holds the declared layout to be — a decoder's convention for a count, DVD PCM's `av_channel_layout_default`, Speex's and SBC's of no order, the speech codecs' mono, among them (`libavcodec/pcm-dvd.c` 96–97, `speexdec.c` 1503–1505, `sbcdec.c` 349–351; [`LayoutDecoder::Own`]): the decoder's, not a change the muxer makes, accepted under the trust model and not reported (R11, ruling 3); no container writes a custom channel's name | reported at open, once the header has settled the stream's codec tag, where it reads back otherwise ([`Uncarried::ChannelLayout`], [`LayoutReadBack`]) — L125–L131 and the unit law `channel_layouts_read_back_as_each_container_and_decoder_reads_them`; refused at open where the reader refuses what the writer writes, before any decoder could set a layout its own: FLV's native mask of no channel its configuration keeps, written as zero, which its reader refuses at the first audio tag, the stream read back of no channels, which no decoder takes (`flvdec.c` 1733–1742; [`MuxOpenError::ChannelLayout`]; R11, Codex R10 1 — L135) — the one reader's refusal a written layout reaches, by grep of every reader's layout calls that can refuse (R11): RIFF's mask, its answer ignored (`riffdec.c` 73); FLAC's comment, checked and warned (`flacdec.c` 210–216, `matroskadec.c` 2189–2194); MP4's and MOV's boxes, their readers' refusals ignored (`mov.c` 1236, 1261; 897, 1160, 1211, 8826, 9018–9100 the same); FLV's custom count of none (`flvdec.c` 1715), past 255 channels, which no codec FLV takes reaches; FLV's legacy codec of a layout but mono and stereo, whose multichannel header asserts, stays refused (L105), MP4's PCM of a layout its `chnl` box cannot write too ([`MuxOpenError::ChannelLayout`]), and every other container writes a count it holds whole |
//! | FLV's coded side data (R12, Codex R11) | FLV writes an HEVC, AV1, VP9 or VVC track's content light level and mastering display into its metadata packet at the track's first packet, whole — the light level's two counts, the display's primaries and luminance each as its flag states, a rational as `av_q2d`'s double (`flv_write_metadata_packet`, `flvenc.c` 611–662); its reader keeps the counts in 16 bits and the display's values in floats, and rebuilds the light level only of both counts nonzero, the display's primaries only of all eight coordinates above zero, and its luminance only of both bounds above zero (`flvdec.c` 49–68, 776–806, 1246–1321): a light level of a zero count, and a display of a zero coordinate or bound, or of neither part, read back without it — the file true, the packets as written; and each value its reader keeps in a float, made a rational again by `av_d2q`, reads back as that rational — 17/25 as 11408507/16777216 — reported as read back where not the one declared, however near (R13, Codex R12 3 and the ruled letter); a value FLV keeps in fewer bits is refused first ([`MuxOpenError::CodedSideData`]); the colour description's fields, which its reader takes but a reserved value no stream the standards allow states (1261–1268), read back as written, an unspecified matrix refused ([`MuxOpenError::ColourDescription`]) | reported at open ([`Uncarried::CodedSideData`], [`CodedSideDataReadBack`]) — L147 |
//!
//! The report covers these fields and those of the tables above; a codec's
//! parameters beyond its configuration — its color properties, its field
//! order, its bit rate — are each container's track entry's to write, and
//! are not claimed of, nor is a track's coded side data beyond FLV's row
//! above, the report's first line of it ([`Uncarried::CodedSideData`]),
//! which a later release extends to the other containers and kinds.
//!
//! ## F. AAC's program config element
//!
//! MP4's and Matroska's AAC the automatic filter converts — with no
//! configuration, or a configured track whose first packet is ADTS:
//! `aac_adtstoasc` makes the track's configuration from its first frame, and where that frame's channel configuration is 0, from the
//! program config element opening its payload — which it consumes with
//! no check that it fits (`aac_adtstoasc.c` 80–95; `mpeg4audio_copy_pce.h`
//! 38–67). Its reader reads zeros past the packet, inside the padding
//! every packet carries, so nothing is read out of bounds; what it leaves
//! is the packet's size less the span it read.
//!
//! | what the filter reads | what it assumes | here ([`PayloadRule::AdtsFrame`]) |
//! |---|---|---|
//! | the element id, 3 bits | 5, a program config element | refused otherwise |
//! | the element — its tag, object type and sampling index, the front, side, back, LFE, data and coupling counts, the three mixdowns, 5 bits for each front, side, back and coupling element and 4 for each LFE and data one — then the byte alignment, the comment's size and its bytes | that the span fits the payload: past it, the packet is left a negative size, written so | the span bound-parsed as the filter reads it ([`pce_span`]), refused where it runs past the payload |
//! | the raw data after it | that some is left: a span that ends the payload leaves an empty packet | refused where nothing is left |
//!
//! ## G. Each refusal, against what FFmpeg does without it
//!
//! A refusal stands only where FFmpeg 9.0.1, handed the packet or the
//! track, would refuse it after taking it, lose it, corrupt it, end the
//! process, or change it in a way the report has no name for; a change the
//! report names is written and reported. Every refusal rounds 3 to 6 of
//! #82 added or changed, and round 2's, judged again, with its cause:
//!
//! | refusal | without it, FFmpeg | so |
//! |---|---|---|
//! | [`PayloadRule::AdtsFrame`] | `aac_adtstoasc` refuses a frame it cannot parse after taking it, and libavformat drops it unsaid (`mux.c` 1132–1140); of a packet longer than its frame, it strips the first header alone; a program config element past the payload leaves a negative size (`aac_adtstoasc.c` 39–128) | loses, or corrupts |
//! | [`PayloadRule::AdtsHeader`], on a configured MP4 or Matroska track | where no filter converts it: MP4 refuses the first after taking it and writes the rest with their headers inside (`movenc.c` 7076–7086); Matroska writes them into a raw track. An ADTS first packet inserts the filter, which converts it, taken and named (round 6) | refuses after taking, or corrupts |
//! | [`PayloadRule::Superframe`] | `vp9_superframe` refuses after taking, dropped unsaid; a seventh hidden frame refuses every packet after it, and the seven are dropped at the end (`vp9_superframe.c` 111–161, 198–207) | loses |
//! | [`PayloadRule::PgsSegments`] | `pgs_frame_merge` writes a set without its presentation segment, or of segments it cannot parse, marked corrupt (`pgs_frame_merge.c` 59–68, 93–130) | corrupts |
//! | [`PayloadRule::Empty`], a PGS packet's | `pgs_frame_merge` drops an empty packet unsaid, and with it the time it marks (`pgs_frame_merge.c` 87–90) | loses |
//! | [`PayloadRule::Empty`], not a configuration's packet (R8, Codex R7 2) | MP4 takes an MPEG-4 ALS, AAC, AV1 or FLAC configuration of no payload as the current sample description's configuration, `check_pkt` judging its duration alone, and writes no sample (`movenc.c` 7396, 7412–7441); Matroska an AAC or FLAC one as the track's CodecPrivate, and writes no block (`matroskaenc.c` 3065–3097, 3266–3268): taken, its new extradata reported possibly dropped, its other side data dropped, no sample counted and no reference moved — L72; PLANT: the road closed, L72's FLAC configuration refused as empty; the road counting a sample, L72's frame after it taken. An empty packet of another codec, or with no new extradata, MP4 and Matroska's audio drop: refused, as before | nothing refused where FFmpeg takes it |
//! | [`PayloadRule::ConfigurationAbsent`], a track of no configuration MP4 or Matroska takes its first packet's for, the packet bringing none (R9: ruling 4a) | MP4 writes raw AAC with no configuration to read it by, and an empty `av1C`, `dfLa` or `esds`; Matroska refuses every packet after taking it (`matroskaenc.c` 3083–3087, 3108–3109) | refuses after taking, or loses |
//! | [`PayloadRule::SuperframeSize`], [`PayloadRule::DisplaySetSize`], [`PayloadRule::Ac3SampleSize`], [`PayloadRule::RewrittenSize`], [`PayloadRule::ClusterSize`], [`PayloadRule::DocumentSize`], [`PayloadRule::PayloadTooLarge`] | a size past what libavcodec allocates or a buffer holds: the sum wraps and the copy runs past its allocation (`vp9_superframe.c` 52–98), `av_new_packet` or `av_grow_packet` refuses after taking the packets (`packet.c` 83–127), the rewriter counts in an `int` (`nal.c` 74–111), the cluster is written cut (`matroskaenc.c` 2746–2749), the trailer fails (`movenc_ttml.c` 236–317) | memory, loses, or refuses after taking |
//! | [`PayloadRule::DynamicHdrPlus`], [`PayloadRule::DynamicHdrApp5`] | Matroska casts the entry and serializes it trusting every count and divisor (`matroskaenc.c` 2947–2990; `hdr_dynamic_metadata.c` 237–706) | memory |
//! | [`PayloadRule::NewExtradata`] | MP4's trailer refuses an Opus configuration `dOps` cannot write (`movenc.c` 877–910); an H.264, HEVC, VVC or LCEVC one of the other form turns the length-prefix rewrite on or off for the packets after it (7087–7158); Matroska refuses an AAC one it cannot parse or fit after taking the packet — the caller's, or the one AAC's filter makes (`matroskaenc.c` 3065–3082, 1334–1365); and rewrites the sampling frequency and the output one with any AAC one, over bytes its header reserved for the second only where the stated configuration has an extension sample rate (3076–3081, 2129–2135, 1116–1150): elsewhere 11 bytes run over the track entry's next elements, and the file reads back corrupt — ffprobe reads its track entry broken (R8) — L67, L72; PLANT: the reservation held, L72's AAC LC configuration taken | refuses after taking, or corrupts |
//! | [`PayloadRule::SideDataRepeated`] | libavcodec keeps one entry a kind, the earlier one's bytes replaced (`packet.c` 197–227): the copy road cannot carry both | loses |
//! | [`PayloadRule::Trusted`], [`PayloadRule::SideDataBudget`], [`PayloadRule::SideDataUnnamed`] | the base's packet builder refuses them (`mediaio_ffmpeg::boundary::check_packet_build`): the write would fail with the packet taken | refuses after taking |
//! | [`PayloadRule::Ac3BitStreamId`], [`FfmpegMuxRefusal::NoFrame`] | MP4's trailer fails without `dac3`'s or `dec3`'s frame, or over a bit stream id past 8 (`movenc.c` 424–445, 619–623) | refuses after taking: the file |
//! | [`FfmpegMuxRefusal::DocumentSpan`] | the joined TTML sample past `INT_MAX` fails `check_pkt` at the trailer (`movenc.c` 6925–6928, 9036–9037) | refuses after taking: the file |
//! | [`FfmpegMuxRefusal::LastSampleTooLong`] | the trailer's `av_assert0` on the last joined E-AC-3 sample's duration (`movenc.c` 1248–1256) | ends the process (round 6) |
//! | [`PayloadRule::RollDistance`] (R2, the coordinator's ruling on the write audit's F4) | MP4's trailer answers an Opus sample's roll distance past 32 as invalid, and `mov_write_stbl_tag` drops the answer: the track's roll groups are not written, and a reader seeking it decodes with no preroll (`movenc.c` 3330–3351, 3436) | loses |
//! | [`FfmpegMuxRefusal::DtsGap`], as rounds 5 and 6 count it | `check_pkt` moves the packet one tick past the last sample written and drops its presentation time (`movenc.c` 6897–6923) — a `mov_text` cue's from the empty sample before it, an E-AC-3 packet's from the last sample, not a held packet | corrupts |
//! | [`FfmpegMuxRefusal::DurationTooLong`], a `mov_text` cue's | `check_pkt` moves the empty sample marking its end where that lies `INT_MAX` or more after it, its duration and the track's start before zero, so that the cue shows one tick (`movenc.c` 6917–6923, 7321, 7652): at the next cue past it, or at the trailer, which the cue alone decides | loses |
//! | [`FfmpegMuxRefusal::CueOrder`] | an overlapping or replacing cue is written as it is, the last cue shortened (`movenc.c` 7646–7653) — taken and reported (round 6) — unless another track's packet makes MP4 mark the end first and then move the cue (6917–6923), as the `ffmpeg` CLI does beside video: "Packet duration: -1000 / dts: 2000 in stream 1 is out of range". A first cue before zero MP4's writer takes, and its reader drops: its edit list starts the track at zero (4133–4239), and `mov_fix_index` marks a sample before an edit's start discarded and counts every later one from it (`mov.c` 4374–4682) — `ffprobe` reads the CLI's cues at −30 and 20 (`-itsoffset -0.03`) back at −40, marked discarded, and 10. Judged by the round trip, not the writer alone (ruled) | corrupts, or loses, where it is refused |
//! | [`FfmpegMuxRefusal::NegativeDuration`], a subtitle's outside Matroska and WebM | libavformat hands a subtitle's on as it is (`guess_pkt_duration`, `mux.c` 605–611): MP4 refuses it after taking the packet (`check_pkt`, `movenc.c` 6925–6928), or joins a TTML paragraph into its document ending before it starts (`ttmlenc.c` 172); SRT drops the cue (`srtenc.c` 71–75); WebVTT and ASS write it ending before it starts (`webvttenc.c` 80, `assenc.c` 160). Any other track's libavformat writes as zero, or its own guess (605–633), and Matroska and WebM a subtitle's as zero (`matroskaenc.c` 3134): taken, reported ([`Rewrite::Durations`]) — L11; PLANT: refused on every track, L11's video packet refused; on none, MP4 refuses L11's cue after taking it | refuses after taking, loses, or corrupts, where it is refused |
//! | round 2's `KeyFrameUnmarked`, removed (R8, the Fable delta gate's C1): taken and reported ([`Rewrite::KeyFramesMarked`]) | libavformat marks a packet a key frame only where its codec descriptor counts every frame one, or for any subtitle or data codec (`ff_is_intra_only`, `avformat.c` 903–912; `mux.c` 820–821) — the library's own claim, PCM's and MP3's among them (`codec_desc.c` 1998–2002, 2792–2796) — L16; PLANT: unreported, L16's line missing. A codec without the property, AAC's (2799–2803), libavformat leaves as it is, and MP4 writes no sync-sample table for an audio track but TrueHD's, MPEG-H 3D Audio's and USAC AAC's by the stream's profile (`movenc.c` 3412–3418), whatever the flags: the file is the same for the packet unmarked as marked, every sample a key frame, so nothing is refused, and the change is reported; Matroska keeps the flag; a video track none of whose packets is marked gets no table, reported at `finish` — L71; PLANT: the profile test made of the configuration again, L71's USAC-profiled track without its table's report | nothing refused |
//! | [`FfmpegMuxRefusal::BeforeZero`] | libavformat moves every stream's times later at its first write, by the earliest distance before its stream's earliest of the packet it writes or of one its interleaving holds then (`handle_avoid_negative_ts`, `mux.c` 636–717): mirrored ([`Shift`]), taken, reported ([`Uncarried::TimesShifted`]). A packet after that write the move leaves before the earliest it hands the container as it is, warning it "failed to avoid negative timestamp" (692–715): FLV refuses it after taking it (`flvenc.c` 1267–1274); Matroska writes it with no cue, its block time a 16-bit count from its cluster's, which starts no earlier than zero, so that one more than 32768 ticks before zero wraps (`matroskaenc.c` 969–970, 3146–3163, 2888), and a block before zero at all reads back with no timestamp (`matroskadec.c` 4322–4323; the Fable delta gate's R2) — refused. Where the move is not mirrored — Matroska's times uncertain beside a video track of no native id — every time before the earliest is refused, as round 2 refused it — L14, L46; PLANT: the move unmirrored, L14's early packets refused; after the first write unjudged, L14's late packets taken. Each packet is judged in the times of what its track's filter puts out, when it puts it out (table B's mirrors; Codex R6 [high]): a PGS display set at the packet that ends it, in its presentation segment's packet's times — L69; PLANT: the mirrors moved on what the filter takes, L69's held presentation segment moving every stream | refuses after taking, or corrupts, where it is refused |
//! | [`FfmpegMuxRefusal::BeforeFirstDts`] | FLV keeps the first packet it writes as its reference and refuses every later packet decoded before it after taking it — "Packets are not in the proper order with respect to DTS" (`flvenc.c` 1267–1274): a packet of a stream the interleaving's 10 s delay wrote ahead of (`mux.c` 939–1003) — L70; PLANT: unmirrored, L70's audio at 2 s taken, FLV refusing it after taking it (`Invalid argument`) | refuses after taking |
//! | [`MuxOpenError::ChannelLayout`], [`MuxOpenError::ConfigurationInvalid`], [`MuxOpenError::Cropping`] | MP4's trailer refuses the box (`movenc.c` 1299–1340, 857–910, 3024–3036; `movenc_ttml.c` 236–317) | refuses after taking: the file |
//! | [`MuxOpenError::Cover`] | the cover's builder fails after the header (`packet.c` 83–95) | refuses: the file |
//! | [`FfmpegMuxRefusal::OutputFailed`] (R20, r1) | a write that failed may leave a muxer's state unsafe to go on from — R20's case, NUT's key frame index written past an array a failed growth left short, read through a freed one at the trailer (`nutenc.c` 1055–1066, 1171–1172, 636–655); NUT dropped in R21, the rule kept for every muxer, as ruled | a memory fault, NUT's |
//! | [`MuxOpenError::CoversTooLarge`] | the movie's `udta`, every cover in it, passes the dynamic buffer movenc makes it in, the `covr` written cut (`movenc.c` 5066–5122, 4815–4839; `aviobuf.c` 1281–1311; R14b) | corrupts: the file's metadata |
//! | [`PayloadRule::FrameCount`] (R21); FLV's sequence header's [`MuxOpenError::ConfigurationInvalid`] (R20, by the class) | IVF counts its frames in an `unsigned`, written at its trailer in 32 bits (`ivfenc.c` 84, 100); FLV writes its sequence header's size cut into 24 bits (`flvenc.c` 807–914) | corrupts, success answered |
//! | [`PayloadRule::PesSize`]; the configurations' [`MuxOpenError::ConfigurationInvalid`] of S7–S10 (R20, r2) | past a budget the caller raises: MPEG-TS sums a packet and what it adds before it in an `int`, a signed overflow, and writes an audio packet's PES length wrapped (`mpegtsenc.c` 1669–1678, 1851–1864, 1958, 2095, 2205); the configuration writers' Annex B rewrite cut in its dynamic buffer, the walk reading what is left (`nal.c` 133–144); the `esds`'s lengths cut into 28 bits (`movenc.c` 694–701); `dvc1`'s sequence header read through a null reader, a unit's bits wrapped (1134–1149); LCEVC's split failing, its `lvcC` written empty (1700) | corrupts, success answered; a memory fault (`dvc1`) |
//! | [`MuxOpenError::MediaTypeMismatch`] | a stream of one media type whose packets this muxer would judge as another's | corrupts |
//! | [`MuxOpenError::ChapterWithoutTitle`], [`MuxOpenError::ChapterTitleTooLong`], [`MuxOpenError::ChapterSample`] | MP4 writes every chapter into its Nero list but a titled one alone into its chapter track, which its reader lays over the list by position, with a 16-bit title length (`movenc.c` 7791–7807); `ff_mov_write_packet`'s answer for a chapter's sample ignored, a sample past `INT_MAX` lost, one out of range moved (7807) | corrupts, or loses |
//!
//! **Below a time a muxer keeps** (grep G18 of #82): every time a muxer
//! keeps from a packet, and every comparison that holds a later packet's
//! time below a kept or a fixed one, with what each does:
//!
//! | muxer | the rule | here |
//! |---|---|---|
//! | FLV | the first packet it wrote is its reference; a packet decoded before it, refused after taking it (`flvenc.c` 1267–1274) | mirrored ([`FfmpegMuxRefusal::BeforeFirstDts`]) |
//! | Matroska | a block below zero written with no cue (`matroskaenc.c` 969–970) | [`FfmpegMuxRefusal::BeforeZero`] |
//! | MP4 | `check_pkt`'s reference, the last sample written (`movenc.c` 6897–6930) | table C″ |
//! | AVIF | MP4's writer, of no `AVFMT_TS_NEGATIVE`: libavformat's move first (`movenc.c` 9500–9520) | its one track's first packet the first written, moved by the move: no later decode time falls before it |
//! | MPEG-TS | a decode time below the clock reference: a warning (`mpegtsenc.c` 1606–1607) | nothing refused |
//! | every other time G18 finds kept | a duration, a page's, a cue's or an index's start, a maximum, a base for RTP's clock — or a muxer refused at open (DASH, HDS, HLS, segment, smooth streaming) | nothing held below it |
//!
//! ## H. The audited containers
//!
//! A muxer opens only where this release audited it and the owner keeps it
//! (the owner's rulings, R8 and R21 of #82): libavformat resolves the name,
//! and a muxer whose name is not one of these is refused at open by that
//! name, before any stream is added, nothing written
//! ([`MuxOpenError::ContainerNotSupported`]). Of the 185 muxers FFmpeg
//! 9.0.1 registers, these 19 names — 20 muxers, two of them `matroska` —
//! are written. Audited and withheld, refused by name and the reason
//! ([`MuxOpenError::ContainerWithheld`]): Ogg's four, `ogg`, `oga`, `ogv`
//! and `opus`, whose page buffering can corrupt memory on an allocation
//! failure (A14), until the project's own Ogg writer, findit-studio/oggoat,
//! lands ([`Withheld::OggPageBuffering`]; R21, the owner's ruling on letter
//! 1, Q3); `mp3`, whose Xing frame can (A17), until its own MPEG audio
//! writer, findit-studio/mpegoat, does ([`Withheld::Mp3XingFrame`]; Q4);
//! and `mp2`, the raw MPEG audio layer II stream, which the owner keeps for
//! that writer ([`Withheld::Mp2AwaitsMpegoat`]; R22) — both until
//! findit-studio/mediaio#98. R21 keeps the modern formats alone: PSP's,
//! 3GP's, 3G2's, ISMV's and F4V's modes, the MPEG program stream's five
//! names, AVI, ASF and its streaming form, NUT, Speex in Ogg, the MXF
//! family's three, and the raw MPEG-4 Part 2 and MPEG-2 video streams,
//! which this release wrote before it, are refused with every other.
//!
//! | family | the names | source |
//! |---|---|---|
//! | MOV | `mov`, `mp4`, `ipod`, `avif` | `movenc.c` |
//! | Matroska | `matroska` (two muxers), `webm` | `matroskaenc.c` |
//! | MPEG-TS | `mpegts` | `mpegtsenc.c` |
//! | FLV | `flv` | `flvenc.c` |
//! | IVF, WAV | `ivf`; `wav`, `w64` | `ivfenc.c`, `wavenc.c` |
//! | the raw streams | `adts`; `ac3`, `eac3`, `dts`, `h264`, `hevc`, `obu`; `flac` | `adtsenc.c`, `rawenc.c`, `flacenc.c` |
//!
//! The census of each, by mechanism — every error its `init`,
//! `write_header`, `write_packet`, `write_trailer`, `check_bitstream`,
//! `deinit` and `interleave_packet` make or pass on, every assertion,
//! every silent change, every field it writes or leaves out (greps R1–R12
//! of #82), and — R9's class, a rule's every conjunct and every size its
//! loops write — every gate on a codec, a media type, a codec tag, a flag,
//! a disposition or the compliance level, every loop and split of a text
//! into a list, and every length or count written in 8, 16 or 24 bits
//! (greps R13–R15, over MP4's and Matroska's writers and the helpers each
//! calls too), each row one of: a refusal by name, the packet untouched; a
//! report line; unreachable by source; outside the trust model, said why —
//! is #82's R8 and R9 comments, one table a source file. Its rows this
//! muxer acts on:
//!
//! **What each writes of a packet beside its bytes** (grep R8): a time,
//! a duration or a key flag a container leaves out, a reader makes up, and
//! the report says so ([`Rewrite::Timeline`], [`Rewrite::Durations`],
//! [`Rewrite::DecodeTimes`], [`Rewrite::PresentationTimes`],
//! [`Rewrite::SyncFromBitstream`]); side data it does not read is reported
//! dropped ([`Uncarried::SideData`]); a language, a disposition flag or a
//! chapter it writes nowhere, reported ([`Uncarried::Language`],
//! [`Uncarried::Disposition`], [`Uncarried::Chapter`]).
//!
//! | container | times | duration | key flag | side data kept | language, flags | chapters |
//! |---|---|---|---|---|---|---|
//! | the raw streams, ADTS, FLAC (`rawenc.c` 31–35; `adtsenc.c` 154–208; `flacenc.c` 283–301) | none | none | none | FLAC: a 34-byte STREAMINFO, the last, written into the header at the trailer; ADTS: a configuration-less track's first new extradata, its fields in every header | none | none |
//! | IVF (`ivfenc.c` 75–88) | the presentation time | none | none | none | none | none |
//! | WAV, Wave64 (`wavenc.c` 378–416) | none | none | none | none | none | none |
//! | FLV (`flvenc.c` 1209–1486) | the decode time, 31 bits of milliseconds (R21: the top bit of its extended byte masked off, `put_timestamp`, 255–258); a composition time for H.264, MPEG-4 Part 2, HEVC and VVC alone, 24 bits | none | a video tag's; every audio tag reads back a key frame ([`Rewrite::KeyFramesMarked`]) | new extradata of AAC, H.264, MPEG-4, HEVC, VVC, AV1, VP9, Opus and FLAC, a new sequence header — H.264's, HEVC's and VVC's, the caller's or the one `extract_extradata` makes of a track that states none, deciding the packets' rewrite from Annex B to length prefixes (`flvenc.c` 1250–1263, 1315–1327; [`Rewrite::LengthPrefixed`], at open or at the packet that turns it on) — L106 | none | none |
//! | MPEG-TS (`mpegtsenc.c` 537–2240) | a video, subtitle or data packet's times in a PES packet of its own, 33 bits of 90 kHz; audio gathered into PES packets of a few, the first one's times alone ([`Rewrite::Timeline`]) | none | none: a random-access mark the reader's parser judges again ([`Rewrite::SyncFromBitstream`]) | the PES stream id; Opus's end trim, in its control header | an audio stream's language as the codes its ISO 639 descriptor writes — each run of three bytes between commas, 63 at most — read back joined by commas, so that `eng,fra` reads back whole, and the first of its clean-effects, hearing-impaired and visual-impaired flags, a visually impaired one read back with descriptions too ([`Uncarried::DispositionAdded`]); a DVB subtitle's or teletext's language as its descriptor's codes, three bytes each and one skipped; a DVB subtitle's hearing-impaired flag read back of its configuration's subtitling types (R9: Codex R8 [high] — L107) | none |
//! | the MOV family's modes beside MP4 — MOV, iPod, AVIF (`movenc.c`) | MP4's, its sample tables and edit list — a constant-size audio track's, PCM's, as its places, each sample one tick ([`Rewrite::Timeline`]; R11, Q869 L7), in MP4's mode too; AVIF's moved by libavformat, of no `AVFMT_TS_NEGATIVE` ([`Uncarried::TimesShifted`]) | MP4's | MP4's | MP4's | MOV's language through the Macintosh table, every other's packed; the enabled flag, MP4's mode its DASH roles too, and HEVC's multilayer flag in `lhvC` (R11, ruling 1) | MOV's and iPod's chapter track and Nero list, as MP4's; AVIF's none |
//!
//! **What each refuses**:
//!
//! | container | refused | without it, FFmpeg | here |
//! |---|---|---|---|
//! | the raw streams, ADTS, FLAC, IVF, WAV | an empty packet | written as nothing, or IVF's as a header its reader's parser drops (`demux.c` 1192–1203) | [`PayloadRule::Empty`] — L75, L76, L79 |
//! | raw H.264, HEVC | a packet not opening on a start code no filter converts | written length-prefixed into an Annex B stream | [`PayloadRule::StartCode`] — L79 |
//! | the raw streams | a first packet that carries none of the configuration the track states | the stream reads back without it | [`PayloadRule::InBandConfiguration`] — L79 |
//! | ADTS | a configuration ADTS cannot write in its headers; on a configured track an ADTS frame, and a frame past 13 bits of length; on one with no configuration a frame without a header, and new extradata the writer refuses | refused at the header; a second header written; the length refused past 16383 after taking the packet, and below it cut into the field; the frame written headless; refused after taking the packet (`adtsenc.c` 52–190) | [`MuxOpenError::ConfigurationInvalid`], [`PayloadRule::AdtsHeader`], [`PayloadRule::AdtsFrameLength`], [`PayloadRule::AdtsFrame`], [`PayloadRule::NewExtradata`] — L75 |
//! | FLAC | a video track; no configuration, or one opening with its `fLaC` marker | a video stream taken for an attached picture, one packet of it, the rest ignored, which this muxer makes none of there; refused at the header, or the marker written as the STREAMINFO (`flacenc.c` 203–270; `flacenc_header.c` 28–45) | [`MuxOpenError::CodecNotCarried`], [`MuxOpenError::ConfigurationMissing`], [`MuxOpenError::ConfigurationInvalid`] — L76 |
//! | IVF | a dimension past 65535 | written cut into its 16-bit field (`ivfenc.c` 65–66) | [`MuxOpenError::Dimensions`] — L77 |
//! | WAV | a packet past 4 GiB of file; of every codec tag but integer PCM's, a packet past 2^32 samples of presentation span, its duration counted | the sizes left at their placeholders, the file broken; the fact chunk's count cut, read back as the stream's length (`wavenc.c` 409–495) | [`PayloadRule::FileSize`] — L78, L104 |
//! | FLV | a reordering H.264, MPEG-4, HEVC, AV1, VP9 or VVC packet with no presentation time; a decode time past 31 bits of milliseconds (R21); a composition time past 24 bits; a tag past 24 bits of size; ADTS AAC no filter converts; AAC with no configuration whose first packet brings none; AV1's new configuration — the packet's, or the one `extract_extradata` makes of its sequence headers — `ff_isom_write_av1c` fails on, or the one that filter makes whose sequence header passes its tag's 24 bits (R20, part 2b-i, item 4), and under that filter a unit whose OBUs do not parse; and a unit whose split under it passes what libavutil allocates — its list of units or OBUs, or a unit's emulation prevention positions (R20, part 2b-i) | refused after taking the packet; written cut; written cut; refused after taking the packet; refused after taking the first, the rest written with their headers in; an empty sequence header, unreadable; an empty sequence header, or one of its size cut, written before the packet's tag is judged; refused by the filter; the write failed by a size (`flvenc.c` 1252–1352, 807–914; `av1_parse.c` 56–97; `mux.c` 1132–1140) | [`FfmpegMuxRefusal::MissingPts`], [`FfmpegMuxRefusal::TimeWraps`], [`FfmpegMuxRefusal::PresentationOffset`], [`PayloadRule::TagSize`], [`PayloadRule::AdtsHeader`], [`PayloadRule::ConfigurationAbsent`], [`PayloadRule::NewExtradata`], [`PayloadRule::Obus`], [`PayloadRule::SplitSize`] — L50, L82, L109, L183, L184 |
//! | FLV, at open | Opus or FLAC with no configuration; H.264, HEVC, VVC, AV1, MPEG-4 or AAC with none and the filters off; AV1's configuration `ff_isom_write_av1c` fails on | the header's `av_assert0` ends the process; written behind an empty sequence header; an empty sequence header (`flvenc.c` 853, 1491–1503, 892–893) | [`MuxOpenError::ConfigurationMissing`], [`MuxOpenError::ConfigurationInvalid`] — L82, L109 |
//! | FLV, at open | big-endian PCM; an audio codec of no extended header — PCM, Swiff ADPCM, Nellymoser, G.711, Speex — of a layout not exactly mono or stereo; PCM's and Swiff ADPCM's 8 and 16 kHz, G.711's every rate but 8 kHz | its code the host's own order, read back little-endian; the multichannel header names the codec's fourcc, which it has none of, and `av_assert0` ends the process; written as the 5.5 kHz code, and G.711 read back at 8 kHz, with no metadata read before the stream exists (`flvenc.c` 140–240, 910–913, 497–540; `flvdec.c` 314–360, 1657–1670) | [`MuxOpenError::CodecNotCarried`], [`MuxOpenError::ChannelLayout`], [`MuxOpenError::ConfigurationInvalid`] — L105 |
//! | FLV, at open (R11, ruling 4: every refusal of its start, by grep `return AVERROR\|unsupported_codec\|goto error` over `get_audio_flags` and `flv_init`, 141–240 and 971–1081; its allocation and the keyframe index's flag, never set, aside) | MPEG-4 Part 2 and H.263; an audio codec at a rate its flags' table names no code for — MP3 but at 48, 44.1, 22.05 and 11.025 kHz, its other codecs of no extended header but at 44.1, 22.05, 11.025, 16, 8 and 5.512 kHz, Speex but at 16 kHz — and Speex of more than one channel; a native layout of no channel its multichannel configuration keeps, which its reader refuses (R11, Codex R10 1; table E); a video track past the first of another codec than VP9, AV1, H.264, HEVC and VVC, an audio track past the first of another than AAC, MP3, Opus, FLAC, AC-3 and E-AC-3; a codec of none of its tables, a data or subtitle stream but text — refused by `avformat_query_codec`, its tables naming neither; a video or audio track past the 256th of its kind (R21, Codex R20 1: a length that wraps is refused) | refused at its start, the header unwritten, as no part of the official specification, "FLV does not support sample rate", "FLV only supports mono Speex audio", "Unsupported multi-track video codec" / "audio codec" (`flv_init`, `flvenc.c` 985–1066; `get_audio_flags`, 141–240); the layout written as a mask of zero, which its reader refuses, the stream read back of no channels (739–744; `flvdec.c` 1733–1742); the track's number among its kind's, an `int` (1003, 1044), written in 8 bits behind each of its headers and packets (`avio_w8`: 800, 848, 881, 1413, 1425), the 257th read back as the first, its reader finding the stream of the same type, codec and number (`flvdec.c` 1466, 1506, 1578–1590) | [`MuxOpenError::CodecNotCarried`], [`MuxOpenError::ConfigurationInvalid`], [`MuxOpenError::ChannelLayout`], [`MuxOpenError::TrackLayout`] — L133, L134, L135, L185 |
//! | FLV, at open (R11, Q868) | an HEVC, AV1, VP9 or VVC track of no matrix coefficients, or of one past its table | its metadata packet states the matrix where it is specified, and its reader, its colour information in a zeroed context, reads an absent one back as RGB — a false claim (`flvenc.c` 555–608; `flvdec.c` 1261–1262) | [`MuxOpenError::ColourDescription`] — L143 |
//! | FLV, at open (R20, by the class) | a sequence header — its flags or its extended header, and the record its codec's writer makes of the configuration — past the 24 bits its tag's size is written in: within the ticket's default budget, an `hvcC` of large SEI arrays, an `av1C` of metadata OBUs | its size written cut, the reader stepping into the record (`flv_write_codec_header`, `flvenc.c` 807–914) | [`MuxOpenError::ConfigurationInvalid`] ([`flv_sequence_bytes`]) — L172 |
//! | MP4, MOV and their modes, FLV, Matroska, at open (R20, r2) | an H.264, HEVC or VVC configuration of Annex B units whose rewrite, each unit behind a 4-byte length, passes `INT_MAX` with the padding its dynamic buffer's close writes — past a budget the caller raises | the buffer cut, the record written of the walk of what is left, success answered (`nal.c` 133–144; `avc.c` 50–101; `hevc.c` 1371–1393; `vvc.c` 898–927) | [`MuxOpenError::ConfigurationInvalid`] ([`REWRITE_BYTES_MAX`]) — L174 |
//! | the MOV family, at open (R20, r2) | a configuration its `esds` holds whose ES descriptor, it and 32 bytes, passes 28 bits; VC-1's of a unit of `2^28` bytes or more, or of a sequence header past the 268 435 391 bytes libavcodec's reader takes; LCEVC's whose split passes what libavcodec allocates of it — each past a budget the caller raises | the length written cut (`movenc.c` 694–701, 765–816); the bits' count wrapped, the sequence header read through a null reader (1134–1149); the split failed, the `lvcC` written empty (`lcevc.c` 270; `movenc.c` 1700) | [`MuxOpenError::ConfigurationInvalid`] ([`DESCRIPTOR_BYTES_MAX`], [`records::dvc1_reads_past`], [`records::SplitLimits`]) — L175, L176 |
//! | MPEG-TS (R20, r2) | a packet whose PES payload — an H.264, HEVC or VVC picture behind the delimiter and configuration MPEG-TS adds, an Opus packet behind its control header — or that payload beside the audio payload held, or its PES length, passes an `int` — past a budget the caller raises | a signed overflow, `av_malloc` refusing the wrapped size; an audio packet's PES length written wrapped (`mpegtsenc.c` 1669–1678, 1851–1864, 1958, 2095, 2205) | [`PayloadRule::PesSize`] — L177, L178 |
//! | MP4, MOV, FLV, at open (R11, Q868) | a coded side data value past its field: MP4's and MOV's content light level past 65 535, mastering display chromaticity past 65 535 fifty-thousandths and luminance past `INT_MAX` ten-thousandths, ambient illuminance past `INT_MAX` ten-thousandths and light past 65 535 fifty-thousandths; MOV's stereo field of view past `INT_MAX` thousandths of a degree and disparity past an `int`'s ten-thousandths; FLV's light level past 65 535 | written cut into its field, or read back into an `int` or 16 bits: another value, negative past `INT_MAX` (`movenc.c` 2384–2393, 2466–2476, 2659–2735; `mov.c` 6684–6814, 7286–7296, 7396–7423; `flvdec.c` 63–68, 785–787) | [`MuxOpenError::CodedSideData`] — L144 |
//! | WebM, at open (R11, Q868) | a video track's stereo 3D type of checkerboard, lines, columns or frame sequence | the first three written as Matroska stereo modes 4 to 9, which WebM defines not, its check wanting its bit mask; frame sequence's 13 and 14 failing the header (`matroskaenc.c` 1640–1731; `matroska.h` 402–424) | [`MuxOpenError::StereoMode`] — L145 |
//! | WAV, Wave64 | a configured AAC track's ADTS packet; at open, an audio configuration past the WAVEFORMATEX's 16-bit `cbSize` | written as it comes into a stream whose format declares raw AAC; written, its size cut (`riffenc.c` 193–223) | [`PayloadRule::AdtsHeader`], [`MuxOpenError::ConfigurationInvalid`] — L87, L88 |
//! | MPEG-TS | a reordering stream's packet with no presentation time; H.264, HEVC or VVC off a start code, or of fewer than 5 bytes, no filter converting it; AAC or Opus of fewer than 2 bytes; raw AAC on a track with no configuration, or past its ADTS header's 13 bits; an empty packet; a time past its clock reference's room | refused after taking the first, written without a time after; refused after taking the first, written as it is after; refused after taking it; written raw, unreadable, or cut; nothing of it, or a delimiter alone; an overflow (`mpegtsenc.c` 1869–2240) | [`FfmpegMuxRefusal::MissingPts`], [`PayloadRule::StartCode`], [`PayloadRule::TooShort`], [`PayloadRule::AdtsFrame`], [`PayloadRule::AdtsFrameLength`], [`PayloadRule::Empty`], [`FfmpegMuxRefusal::TimeWraps`] — L96 |
//! | MPEG-TS, at open | a codec it writes as private data its reader may not name; AAC of a configuration ADTS cannot write; Opus of a channel mapping its PMT cannot describe; ARIB captions of another profile than A and C; a stream its PMT section has no room for, each descriptor counted at the size its loop writes — 4 bytes an ISO 639 code, 8 a DVB subtitle's, 5 a teletext's; a DVB subtitle or teletext language past its descriptor's 8-bit length, 31 codes or 51; a DVB subtitle's or teletext's configuration of another size than the entries its codes take, five bytes or two a code, or none | written unnamed; its nested ADTS muxer's start refuses it; an unknown mapping, undecodable; no descriptor; written undeclared, or no PMT at all, success answered; the length wrapped, the PMT misread; read back as a configuration of its codes' entries — the defaults' page ids where it has none (`mpegtsenc.c` 216–848, 1240–1268; `mpegts.c` 2152–2255) | [`MuxOpenError::CodecNotCarried`], [`MuxOpenError::ConfigurationInvalid`], [`MuxOpenError::StreamIds`], [`MuxOpenError::LanguageTooLong`], [`MuxOpenError::ConfigurationMissing`] — L96, L107 |
//! | MPEG-TS, at open (R20, part 2b-i) | an Opus track's initial padding past 44 739 samples either way | its start trim counted at 48 kHz as `initial_padding * 48000` in an `int`, a signed overflow, undefined (`mpegts_init`, `mpegtsenc.c` 1277–1279) | [`MuxOpenError::InitialPaddingTooLong`] ([`OPUS_TS_PADDING`]) — L182 |
//! | the MOV family's modes | MP4's packet rules; AVIF's samples past the dynamic buffer they are written into, held until its trailer | as MP4's; the buffer refusing the write, the sample tables counting bytes the file lacks (`movenc.c` 6961–6981; `aviobuf.c` 1281–1311) | as MP4's — each mode's table of a track's samples ([`PayloadRule::SampleTable`]; R12); [`PayloadRule::FragmentSize`] — L103 |
//! | the MOV family's modes, at open | a codec this release admits not beside MP4's — MOV's raw video, DV, MPEG-2, H.263, DNxHD, ProRes, PCM, MP3, AMR, ADPCM, QDM2, G.726, iLBC, and H.264 of an intra profile or AVC-Intra tag; AVIF's alpha plane — booked; a picture past 65535, and in MOV's mode one of an aspect ratio stated and not 1 whose track aperture — its width, height and display width shifted left 16 in an `int` — passes 32767, every MOV video codec, H.264, HEVC and MPEG-4 among them (`mov_write_tapt_tag`, `movenc.c` 4098–4126, 4430–4436; R11, Q869 L6 — L136); MPEG audio layer III below 16 kHz outside MOV; TTML's `dfxp` tag, which the header refuses outside ISMV; AVIF's table of more than one track; MP4's and iPod's covers whose movie `udta` would pass its dynamic buffer of `INT_MAX` bytes, its size counted exactly (R14b, ruled) | refused at the start, written with no configuration box, or so that it reads back otherwise, or the `covr` written cut (`movenc.c` 1380–2140, 5040–5064, 5066–5122, 6431–6448, 8129–8650) | [`MuxOpenError::CodecNotCarried`], [`MuxOpenError::Dimensions`], [`MuxOpenError::ConfigurationInvalid`], [`MuxOpenError::TrackLayout`], [`MuxOpenError::CoversTooLarge`] — L102, L155 |
//! | MP4 and FLV, at open (R19) | VP9 of a level the ticket leaves unknown, whose width times its height passes `INT_MAX` | the record's level found of an `int`'s signed overflow (`vpcc.c` 77–122) | [`MuxOpenError::Dimensions`] — L168 |
//! | AVIF (R19) | the packet after which its `moov` would pass `INT_MAX`, and a table whose `moov` would at open | measured at the trailer in a null buffer of `INT_MAX` bytes, the refusal taken as the size, every chunk's offset moved by it (`movenc.c` 8905–8916, 9179–9181) | [`PayloadRule::MovieBox`], [`MuxOpenError::MovieBoxTooLarge`], at `INT_MAX` — L167 |
//! | IVF (R21, census R20-5) | a packet after which the file's frames pass 32 bits | their count wrapped in the header the trailer writes, read back as the stream's frames and its length (`ivfenc.c` 84, 100; `ivfdec.c` 57–65) | [`PayloadRule::FrameCount`] — L189 |
//! | WAV, Wave64, at open (R21, census R20-5) | a RIFF format's block alignment — AAC's 768 a channel among them — bits a sample or IMA ADPCM's samples a block past 16 bits; its bytes a second past 32 bits, PCM's of an `int` product; MS or IMA ADPCM of no samples a block | each written cut, or a signed overflow; refused at the header after the bytes before it (`riffenc.c` 54–233) | [`MuxOpenError::ConfigurationInvalid`] — L190 |
//! | the MOV family's modes, at open (R21, census R20-5) | outside MOV and AVIF, a video's width by its aspect ratio past 32 bits of 16.16 | the display width written as the width alone (`movenc.c` 4066–4085) | [`MuxOpenError::Dimensions`] — L191 |
//! | the MOV family's modes, at `finish` (R22, the coordinator's ruling on W21) | a track's bit rates as its trailer computes them — its counted average, the fallbacks, the maximum and the buffer — past the field its `btrt` or `esds` writes them in; CPB properties shorter than the fields it reads | each written cut; the entry read past (`movenc.c` 703–763) | [`FfmpegMuxRefusal::BitRates`], [`FfmpegMuxRefusal::CpbProperties`] — L198 |
//! | the MOV family's modes but AVIF, at `finish` (R21, census R20-5; R22) | a track's first sample decoded at `-2^31` ticks or before, of an edit list of version 0; a track whose edit list's span is below zero — one ending before zero, or of every sample marked discarded | its edit list's media time written wrapped in 32 bits; its span written wrapped, or of version 1 refused by FFmpeg's reader (`movenc.c` 4135–4239; `mov.c` 6554–6558) | [`FfmpegMuxRefusal::TimeWraps`], [`FfmpegMuxRefusal::NegativeSpan`] — L188 |
//! | Matroska, at open (R21, census R20-5) | JPEG 2000 whose bitmap header's picture bytes pass an `int` | a signed overflow (`matroskaenc.c` 2025–2030; `riffenc.c` 265) | [`MuxOpenError::Dimensions`] — L192 |
//! | MP4, FLV, at open and as new extradata (R21, census R20-5) | an HEVC SPS of a bit depth of sixteen; a VVC SPS so, or of a picture past 65 535 | the depth written in 3 bits, read back as a depth of 8; the picture cut (`hevc.c` 1137–1148; `vvc.c` 711, 767–771) | [`MuxOpenError::ConfigurationInvalid`], [`PayloadRule::NewExtradata`] — L193 |

use core::{fmt, marker::PhantomData};
use std::{
  collections::TryReserveError,
  io::{Seek, Write},
};

use ffmpeg_next::ffi::{AV_NOPTS_VALUE, AVChannel, AVChannelOrder, AVPacketSideDataType};
use mediaencode::{
  MuxError, MuxRefusal, Muxer, check_decode_order, check_presentation_order,
  mediaspine::{
    Timebase, Timestamp,
    demuxer::{
      AudioTrackPacket, Chapter, DataTrackPacket, SubtitleTrackPacket, TrackDisposition,
      TrackIndex, TrackKind, TrackParams, VideoTrackPacket,
    },
    mediatime::Rounding,
    packet::PacketFlags,
    track::TrackDescription,
  },
};
use mediaio_ffmpeg::{
  CarrierOps, ChannelLayoutTicket, CodecId, CodecTicket, CustomChannel, Ffmpeg, FfmpegCarrier,
  Owned, PacketLimits, PacketRefusal, Ratio, View,
  boundary::check_packet_build_written,
  extras::{SideDataEntry, packet_side_data_name},
  hdr_metadata::{LinkedSizes, check_hdr10_plus_sized, check_smpte2094_app5_sized},
  output::{
    CodecQuery, InPlace, Output, OutputError, OutputPacket, OutputPhase, OutputText, PacketTimes,
    StreamCodec, StreamMedia, StreamSpec,
  },
};
use smol_bytes::Utf8Bytes;

mod audit;
mod nal;
mod records;

use audit::{
  Audit, CONFIG_SEED, Carried, ExpectedFlv, ExpectedMovie, ExpectedTrak, FLAC_HEADER, FlagTables,
  FlagsMirror, FlvTrack, Handed, MkvPrivate, MkvTrack, MovieUserData, RollGroups, RollMirror, Runs,
  SampleMirror, config_fold,
};
pub use audit::{Counts, Found, Unfollowed, Why, WrittenOtherwise, WrittenPart};
use mediaencode::mediaspine::nal::record::RecordError;
use records::{Units, Writer, Wrote};

/// A libavformat muxer's short name — the container a muxer writes.
///
/// Any name `ffmpeg -f` takes, in any case — libavformat matches names
/// case-insensitively — and the muxer is known by the name libavformat
/// resolves it to, never by the caller's spelling. A muxer opens only
/// where this release writes it (table H of the census, see [the
/// module](self)); any other is refused at open, by its name
/// ([`MuxOpenError::ContainerNotSupported`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerName(Utf8Bytes);

impl ContainerName {
  /// Matroska (`.mkv`): every codec Matroska names, attachments with
  /// their filename and MIME type, chapters.
  pub const MATROSKA: Self = Self(Utf8Bytes::from_static("matroska"));
  /// WebM: the Matroska subset for VP8, VP9, AV1, Vorbis, Opus and
  /// WebVTT; no attachments.
  pub const WEBM: Self = Self(Utf8Bytes::from_static("webm"));
  /// MP4 (ISO base media): cover art, chapters; no other attachment.
  pub const MP4: Self = Self(Utf8Bytes::from_static("mp4"));

  /// The muxer libavformat names `name`.
  pub fn new(name: impl Into<Utf8Bytes>) -> Self {
    Self(name.into())
  }

  /// The short name.
  pub fn as_str(&self) -> &str {
    self.0.as_str()
  }
}

impl fmt::Display for ContainerName {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.as_str())
  }
}

/// A muxer this release writes, by the name libavformat resolves (table H
/// of the census, see [the module](self)): the MOV family's MP4, MOV, iPod
/// and AVIF, Matroska's and WebM's, MPEG-TS, FLV, IVF, WAV and Wave64, and
/// the raw streams of AAC (ADTS), AC-3, E-AC-3, DTS, FLAC, H.264, HEVC and
/// AV1 (OBU) — the modern formats the owner keeps (R21). Ogg's four, MP3
/// and MP2 are withheld ([`Withheld::of`]); any other is refused at open
/// ([`MuxOpenError::ContainerNotSupported`]): PSP's, 3GP's, 3G2's, ISMV's
/// and F4V's modes, the MPEG program stream's five, AVI, ASF and its
/// streaming form, NUT, Speex in Ogg, the MXF family's three, and the raw
/// MPEG-4 Part 2 and MPEG-2 video streams among them, which this release
/// wrote before R21.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Audited {
  /// `movenc.c` 9343–9512, by the mode each registers (`movenc.h` 38–46).
  Mov(MovMode),
  /// `matroskaenc.c` 3715–3800: two muxers are named `matroska`, the video
  /// one and the audio one, both Matroska's writer.
  Matroska,
  /// `matroskaenc.c` 3742–3776.
  WebM,
  /// `mpegtsenc.c`.
  MpegTs,
  /// `flvenc.c`.
  Flv,
  /// `ivfenc.c`.
  Ivf,
  /// `wavenc.c`: `wav`, and `w64`.
  Wav {
    /// `w64`.
    w64: bool,
  },
  /// `adtsenc.c`.
  Adts,
  /// `flacenc.c`.
  Flac,
  /// `rawenc.c`: the muxer of one codec's raw stream — `ac3`, `eac3`,
  /// `dts`, `h264`, `hevc`, `obu`.
  Raw(CodecId),
}

/// Why this release withholds a muxer it has audited
/// ([`MuxOpenError::ContainerWithheld`]), until the project's own writer for
/// the format lands: its FFmpeg writer can corrupt memory where an
/// allocation fails (Ogg, MP3: R21, the owner's ruling on letter 1), or the
/// owner keeps the format for the project's own writer (MP2: R22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Withheld {
  /// Ogg — `ogg`, `oga`, `ogv`, `opus`: its page buffering discards a page
  /// node's failed allocation and hands `memset` the next segment count,
  /// less one, as `SIZE_MAX` (`ogg_buffer_page`, `oggenc.c` 189–253; the
  /// census's A14). Lifted when the project's own Ogg writer,
  /// findit-studio/oggoat, lands.
  #[error(
    "FFmpeg's Ogg page buffering can corrupt memory on an allocation failure, until findit-studio/oggoat lands"
  )]
  OggPageBuffering,
  /// MP3 — `mp3`: its Xing frame's buffer open discarded after the frame's
  /// offset is set, its close unchecked, so that the trailer writes the
  /// frame's fields through a null pointer (`mp3enc.c` 145–286, 400–469;
  /// the census's A17). Lifted when the project's own MPEG audio writer,
  /// findit-studio/mpegoat, lands (findit-studio/mediaio#98).
  #[error(
    "FFmpeg's MP3 Xing frame can corrupt memory on an allocation failure, until findit-studio/mpegoat lands (findit-studio/mediaio#98)"
  )]
  Mp3XingFrame,
  /// MPEG audio layer II — `mp2`, its raw stream (`rawenc.c` 522–534): the
  /// owner keeps it for the project's own MPEG audio writer (R22). Lifted
  /// when findit-studio/mpegoat lands (findit-studio/mediaio#98, which
  /// covers MP2 and MP3).
  #[error(
    "MPEG audio layer II is written by the project's own MPEG audio writer once findit-studio/mpegoat lands (findit-studio/mediaio#98)"
  )]
  Mp2AwaitsMpegoat,
}

impl Withheld {
  /// The reason this release withholds the muxer libavformat resolved a
  /// name to, by that muxer's own name, or `None` ([`Audited::of`] names
  /// those it writes).
  fn of(muxer: &str) -> Option<Self> {
    match muxer {
      "ogg" | "oga" | "ogv" | "opus" => Some(Self::OggPageBuffering),
      "mp3" => Some(Self::Mp3XingFrame),
      "mp2" => Some(Self::Mp2AwaitsMpegoat),
      _ => None,
    }
  }
}

/// What a container writes of each packet of a timed track beside its bytes
/// ([`Audited::written`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Written {
  /// The presentation time.
  pts: bool,
  /// The decode time.
  dts: bool,
  /// The duration.
  duration: bool,
  /// The key flag.
  key: bool,
}

/// MPEG audio layer II, which the base names no constant for.
const MP2: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_MP2 as i32);

/// The mode a muxer of the MOV family registers (`movenc.h` 38–46) that
/// this release writes: one writer, MP4's packet path, each mode's
/// differences its own rows of table H — its tag table and what of it this
/// release admits ([`mov_admitted`]), its language, roles, covers and
/// chapters, and AVIF's held samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MovMode {
  Mp4,
  Mov,
  Ipod,
  Avif,
}

impl Audited {
  /// The audited muxer libavformat resolved a name to, by that muxer's own
  /// name ([`Output::container`], its `AVOutputFormat.name`) — never by the
  /// caller's spelling — or `None`. `av_guess_format` matches a short name
  /// case-insensitively (`av_match_name`, `libavutil/avstring.c` 346–367;
  /// `format.c` 79–115 in FFmpeg 9.0.1), so `MP4` opens the muxer named
  /// `mp4` and meets its every rule. Two muxers are named `matroska`, the
  /// video one and the audio one (`matroskaenc.c` 3715–3741, 3777–3800);
  /// both are Matroska's writer, and the name reaches the second only in a
  /// build without the first (`allformats.c` 274–275: `av_guess_format`
  /// keeps the first of equal matches).
  fn of(muxer: &str) -> Option<Self> {
    Some(match muxer {
      "mov" => Self::Mov(MovMode::Mov),
      "mp4" => Self::Mov(MovMode::Mp4),
      "ipod" => Self::Mov(MovMode::Ipod),
      "avif" => Self::Mov(MovMode::Avif),
      "matroska" => Self::Matroska,
      "webm" => Self::WebM,
      "mpegts" => Self::MpegTs,
      "flv" => Self::Flv,
      "ivf" => Self::Ivf,
      "wav" => Self::Wav { w64: false },
      "w64" => Self::Wav { w64: true },
      "adts" => Self::Adts,
      "flac" => Self::Flac,
      "ac3" => Self::Raw(CodecId::AC3),
      "eac3" => Self::Raw(CodecId::EAC3),
      "dts" => Self::Raw(CodecId::DTS),
      "h264" => Self::Raw(CodecId::H264),
      "hevc" => Self::Raw(CodecId::HEVC),
      "obu" => Self::Raw(CodecId::AV1),
      _ => return None,
    })
  }

  /// What the muxer writes of a timed track's packets beside their bytes —
  /// `None` for the MOV family's and Matroska's, whose rules are their own
  /// (tables C to C″ of the census) — table H's field rows: what it leaves
  /// out, a reader makes up.
  fn written(self, kind: TrackKind, codec: CodecId) -> Option<Written> {
    const NOTHING: Written = Written {
      pts: false,
      dts: false,
      duration: false,
      key: false,
    };
    match self {
      Self::Mov(_) | Self::Matroska | Self::WebM => None,
      // `ff_raw_write_packet` (`rawenc.c` 31–35); `adts_write_packet`
      // (`adtsenc.c` 154–190); `flac_write_audio_packet` (`flacenc.c`
      // 283–301);
      // `wav_write_packet` (`wavenc.c` 378–416): the bytes alone.
      Self::Raw(_) | Self::Adts | Self::Flac | Self::Wav { .. } => Some(NOTHING),
      // `ivf_write_packet` (`ivfenc.c` 75–88): the size, the presentation
      // time, the bytes.
      Self::Ivf => Some(Written {
        pts: true,
        ..NOTHING
      }),
      // `flv_write_packet` (`flvenc.c` 1209–1486): the decode time; a
      // composition time for H.264, MPEG-4 Part 2, HEVC and VVC alone; no
      // duration; a video frame's key flag — an audio tag has none, and
      // the reader marks every one a key frame (`flvdec.c` 1893–1897),
      // which [`PacketRules::all_sync`] reports.
      Self::Flv => Some(Written {
        dts: true,
        pts: [CodecId::H264, CodecId::MPEG4, CodecId::HEVC, CodecId::VVC].contains(&codec),
        key: true,
        ..NOTHING
      }),
      // `mpegts_write_packet_internal` and `mpegts_write_pes` (`mpegtsenc.c`
      // 1449–1700, 1869–2240): a video, subtitle or data packet each in a
      // PES packet of its own, its times in 33 bits of 90 kHz; audio
      // gathered into PES packets of a few, the first one's times alone,
      // the reader's parser counting the others'; no duration and no key
      // flag but a random-access mark the reader's parser judges again.
      Self::MpegTs => Some(if kind == TrackKind::Audio {
        NOTHING
      } else {
        Written {
          pts: true,
          dts: true,
          ..NOTHING
        }
      }),
    }
  }

  /// What the muxer keeps of a timed track's fields — table E's row for a
  /// container of table H — or `None` where table E's own rows say: the
  /// MOV family's and Matroska's; MPEG-TS's, which depends on the track, is
  /// [`Self::kept_for`]'s.
  const fn kept(self) -> Option<Kept> {
    match self {
      // None of the raw streams' writers, nor IVF's, WAV's, Wave64's and
      // FLAC's, write a track's language or disposition: FLAC's tags are
      // the file's, not the track's (`flacenc.c` 148–177).
      // FLV writes none either: its metadata is the file's
      // (`write_metadata`, `flvenc.c` 316–450).
      Self::Raw(_) | Self::Adts | Self::Flac | Self::Wav { .. } | Self::Ivf | Self::Flv => {
        Some(Kept {
          filename: false,
          mime_type: false,
          language: LanguageRule::Dropped,
          flags: TrackDisposition::empty(),
        })
      }
      // MPEG-TS's depends on the track ([`Self::kept_for`]).
      Self::MpegTs | Self::Mov(_) | Self::Matroska | Self::WebM => None,
    }
  }

  /// What the muxer keeps of `description`'s fields: [`Self::kept`], but
  /// MPEG-TS's, which depends on the track (`mpegts_write_pmt`,
  /// `mpegtsenc.c` 537–848): an audio stream's language as the codes its
  /// ISO 639 descriptor writes of it ([`mpeg_ts_iso639_codes`]), with the
  /// first of its clean-effects, hearing-impaired and visual-impaired flags
  /// as each code's audio type — the descriptor written for a tag of fewer
  /// than three bytes as `und` where a flag is set, and not at all where no
  /// code is written; a DVB subtitle or teletext stream's language as its
  /// descriptor's codes ([`mpeg_ts_dvb_codes`]), a DVB subtitle's
  /// hearing-impaired flag read back of its configuration's subtitling
  /// types (`read_back`); no other stream's language or flag. The reader
  /// takes each back, the codes joined by commas (`mpegts.c` 2152–2283).
  fn kept_for<D>(self, description: &TrackDescription<Ffmpeg, D, CodecTicket>) -> Option<Kept>
  where
    D: AsRef<[u8]>,
  {
    use TrackDisposition as F;
    if self != Self::MpegTs {
      return self.kept();
    }
    let none = Kept {
      filename: false,
      mime_type: false,
      language: LanguageRule::Dropped,
      flags: F::empty(),
    };
    let declared = description.disposition();
    Some(match (description.kind(), description.codec()) {
      (TrackKind::Audio, _) => {
        let first = mpeg_ts_audio_type(declared);
        Kept {
          language: LanguageRule::Iso639Codes,
          flags: if mpeg_ts_iso639_written(description).is_empty() {
            F::empty()
          } else {
            first
          },
          ..none
        }
      }
      (TrackKind::Subtitle, codec) if codec == DVB_SUBTITLE || codec == DVB_TELETEXT => Kept {
        language: LanguageRule::DvbCodes,
        ..none
      },
      _ => none,
    })
  }

  /// The family whose packet rules the muxer meets: every mode of the
  /// MOV family MP4's, one packet path (`mov_write_single_packet`,
  /// `movenc.c` 6935–7445), each mode's differences its own rows (table H,
  /// [`MovMode`]).
  const fn family(self) -> Family {
    match self {
      Self::Mov(_) => Family::Mp4,
      Self::Matroska => Family::Matroska,
      Self::WebM => Family::WebM,
      _ => Family::Other,
    }
  }

  /// Whether this release admits `codec` in the muxer: every codec its tag
  /// table holds, but in the MOV family's modes beside MP4 those
  /// [`mov_admitted`] names (table H).
  fn admits(self, codec: CodecId) -> bool {
    match self {
      Self::Mov(mode) if mode != MovMode::Mp4 => mov_admitted(mode).contains(&codec),
      _ => true,
    }
  }

  /// Whether the MOV family's mode writes a cover: MP4's and iPod's iTunes
  /// metadata, written into the `moov` at the trailer (`mov_write_udta_tag`,
  /// `movenc.c` 5077–5103; `mov_write_covr`, 4815–4839). MOV's QuickTime
  /// strings hold none, and AVIF writes no `udta` (5445–5448).
  const fn writes_covers(self) -> bool {
    matches!(self, Self::Mov(MovMode::Mp4 | MovMode::Ipod))
  }

  /// Whether the MOV family's mode writes a chapter track, which its reader
  /// lays over the Nero list: MP4's, MOV's and iPod's (`mov_init`,
  /// `movenc.c` 8326–8327; `mov_create_chapter_track`, 7727–7815).
  const fn chapter_track(self) -> bool {
    matches!(self, Self::Mov(MovMode::Mp4 | MovMode::Mov | MovMode::Ipod))
  }
}

/// The containers this release knows the losses of, from the muxers'
/// source in FFmpeg 9.0.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
  Matroska,
  WebM,
  Mp4,
  Other,
}

#[cfg(test)]
impl Family {
  /// The family of the muxer named `muxer` ([`Audited::family`]); `Other`
  /// for one this release has not audited.
  fn of(muxer: &str) -> Self {
    Audited::of(muxer).map_or(Self::Other, Audited::family)
  }
}

/// The most bytes libavcodec allocates a packet of: `packet_alloc` refuses
/// `INT_MAX - AV_INPUT_BUFFER_PADDING_SIZE` and more (`libavcodec/packet.c`
/// 83–95 in FFmpeg 9.0.1), and `av_grow_packet` grows none more than a byte
/// past it (121–127). Every size this muxer's mirrors of libavformat's
/// arithmetic bound — a filter's every output, a rewritten packet, a joined
/// document — is held to it (table B of the census, see [the
/// module](self)).
const PACKET_BYTES_MAX: u64 = i32::MAX as u64 - 65;

/// The most bytes of a track's samples AVIF writes into a dynamic buffer,
/// held until its trailer ([`PayloadRule::FragmentSize`]): a dynamic buffer
/// refuses a write past `INT_MAX` and leaves the rest unwritten while the
/// sample tables count it (`dyn_buf_write`, `aviobuf.c` 1281–1311;
/// `mov_write_single_packet`, `movenc.c` 6961–6981), its close writes its
/// padding into it, and AVIF counts its `mdat`'s size in an `int` of the
/// buffer's and 8 (`avif_write_trailer`, 9190–9191).
const FRAGMENT_BYTES_MAX: u64 = i32::MAX as u64 - 128;

/// The most bytes Matroska and WebM take of one block — its payload as
/// written and the side data written with it — so that a cluster holds
/// them. Matroska writes a cluster into a dynamic buffer of at most
/// `INT_MAX` bytes (`dyn_buf_write`, `aviobuf.c` 1281–1311), which refuses
/// a write past it and leaves the cluster cut; it starts a new cluster once
/// the last passes 5 MiB (`matroskaenc.c` 2746–2749, 3213–3245), and
/// writes up to two blocks after that check — the audio packet it held
/// back, then the packet (3253–3271). So two blocks and 5 MiB fit, with 64 KiB to
/// spare for a cluster's own elements.
const MATROSKA_BLOCK_BYTES_MAX: u64 = (i32::MAX as u64 - 5 * 1024 * 1024 - 64 * 1024) / 2;

/// What a Matroska block adds to its payload and side data, at most: its
/// group, header, duration and padding elements, a WebVTT cue's two line
/// breaks, and each block addition's own elements (`mkv_write_block`,
/// `matroskaenc.c` 2864–3010).
const MATROSKA_BLOCK_OVERHEAD: u64 = 4 * 1024;

/// The bytes MP4's joined TTML document adds around its paragraphs
/// (`ttml_write_header`, `ttml_write_trailer`, `ttmlenc.c` 53–65,
/// 124–158, 196–204 in FFmpeg 9.0.1): the header, of the configuration's
/// two strings after libavcodec's 12-byte signature — the default
/// namespacing and none, of an old configuration that holds none — and of
/// the language, of which the writer's stream holds none, made of the
/// track's parameters and none of its metadata (`mov_init_ttml_writer`,
/// `movenc_ttml.c` 34–57); and the footer. A configuration whose strings do
/// not parse is refused at open ([`ttml_header_strings`]). Exactly (R22,
/// Codex R21 2).
fn ttml_document_frame(extradata: &[u8]) -> u64 {
  const HEADER: [&str; 4] = [
    "<?xml version=\"1.0\" encoding=\"utf-8\"?>\n<tt\n",
    "  xml:lang=\"",
    "\">\n",
    "  <body>\n    <div>\n",
  ];
  const FOOTER: &str = "    </div>\n  </body>\n</tt>\n";
  const DEFAULT_NAMESPACING: &str = "  xmlns=\"http://www.w3.org/ns/ttml\"\n  \
    xmlns:ttm=\"http://www.w3.org/ns/ttml#metadata\"\n  \
    xmlns:tts=\"http://www.w3.org/ns/ttml#styling\"\n  \
    xmlns:ttp=\"http://www.w3.org/ns/ttml#parameter\"\n";
  let strings = extradata.strip_prefix(b"lavc-ttmlenc").unwrap_or_default();
  let (element, pre_body) = if strings.is_empty() {
    (DEFAULT_NAMESPACING.len(), 0)
  } else {
    let first = strings
      .iter()
      .position(|&byte| byte == 0)
      .unwrap_or(strings.len());
    let rest = strings.get(first + 1..).unwrap_or_default();
    let second = rest
      .iter()
      .position(|&byte| byte == 0)
      .unwrap_or(rest.len());
    (first, second)
  };
  (HEADER.iter().map(|part| part.len()).sum::<usize>() + element + pre_body + FOOTER.len()) as u64
}

/// The bytes of the paragraph MP4's joined TTML document holds of a packet
/// of `bytes` at `pts` of `duration` ticks of `time_base`
/// (`ttml_write_packet`, `ttmlenc.c` 161–181 in FFmpeg 9.0.1): its times
/// rescaled to milliseconds, the duration where above zero
/// (`av_packet_rescale_ts`, `mov_write_ttml_document_from_queue`,
/// `movenc_ttml.c` 196–197), each written by `ttml_write_time`
/// ([`ttml_time_bytes`]). Exactly (R22, Codex R21 2).
fn ttml_paragraph_bytes(pts: i128, duration: i64, bytes: u64, time_base: Timebase) -> u64 {
  let millis = |ticks: i128| {
    i128::from(rescale_near_signed(
      ticks,
      i128::from(time_base.num()) * 1000,
      i128::from(time_base.den().get()),
    ))
  };
  let begin = millis(pts);
  let end = begin
    + if duration > 0 {
      millis(i128::from(duration))
    } else {
      i128::from(duration)
    };
  // `      <p\n`, the times, `>`, the text, `</p>\n`.
  9 + ttml_time_bytes(13, begin) + 1 + ttml_time_bytes(11, end) + 1 + bytes + 5
}

/// The bytes `ttml_write_time` writes of a tag of `tag` bytes and a time of
/// `millis` (`ttmlenc.c` 67–80 in FFmpeg 9.0.1): the tag, `="`, its hours,
/// minutes and seconds, each of two digits at least, and its milliseconds,
/// of three, each of C's division toward zero, a part below zero signed,
/// and `"`.
fn ttml_time_bytes(tag: u64, millis: i128) -> u64 {
  let digits = |value: i128, width: u64| {
    let magnitude = value.unsigned_abs();
    let count = u64::from(magnitude.checked_ilog10().map_or(1, |log| log + 1));
    (count + u64::from(value < 0)).max(width)
  };
  let seconds = millis / 1000;
  let millis = millis - 1000 * seconds;
  let minutes = seconds / 60;
  let seconds = seconds - 60 * minutes;
  let hours = minutes / 60;
  let minutes = minutes - 60 * hours;
  tag
    + 2
    + digits(hours, 2)
    + 1
    + digits(minutes, 2)
    + 1
    + digits(seconds, 2)
    + 1
    + digits(millis, 3)
    + 1
}

/// `av_rescale_q`'s rounding to the nearest, halves away from zero
/// (`AV_ROUND_NEAR_INF`, `libavutil/mathematics.c` 58–129), of `a` by
/// `b` over `c` — `INT64_MIN` past an `int64_t`, as libavutil answers.
fn rescale_near_signed(a: i128, b: i128, c: i128) -> i64 {
  if c <= 0 {
    return i64::MIN;
  }
  let product = a.saturating_mul(b);
  let magnitude = (product.unsigned_abs() + (c / 2) as u128) / c as u128;
  let rounded = if product < 0 {
    -i128::try_from(magnitude).unwrap_or(i128::MAX)
  } else {
    i128::try_from(magnitude).unwrap_or(i128::MAX)
  };
  i64::try_from(rounded).unwrap_or(i64::MIN)
}

/// How a muxer opens: the bound on what it copies of each packet, and
/// whether libavformat's automatic bitstream filters run (see [the
/// module](self)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct MuxOptions {
  limits: PacketLimits,
  automatic_filters: bool,
  write_btrt: WriteBtrt,
  bounds: Bounds,
  /// Whether the write audit runs ([`WrittenOtherwise`]): on, but where a
  /// law's seam turns it off.
  audit: bool,
}

/// The MOV family's `write_btrt` option: whether its sample entries hold a
/// `btrt` box of their track's bit rates (`movenc.c` 125; 1550, 2284,
/// 3047 in FFmpeg 9.0.1), its maximum and average rates and its buffer,
/// each in 32 bits ([`MuxOptions::with_write_btrt`]; R22, the
/// coordinator's ruling on W21). Another container writes no `btrt`, and
/// reads none of it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum WriteBtrt {
  /// FFmpeg's default: MP4's mode writes it, MOV's, iPod's and AVIF's do
  /// not (8335–8337).
  #[default]
  Auto,
  /// Every mode writes it.
  On,
  /// No mode writes it — the remedy for an MP4 track whose bit rates its
  /// `btrt` cannot hold ([`FfmpegMuxRefusal::BitRates`]).
  Off,
}

impl WriteBtrt {
  /// Whether `mode` writes the `btrt`, the option resolved as movenc
  /// resolves it at its start (8335–8337).
  const fn resolved(self, mode: MovMode) -> bool {
    match self {
      Self::Auto => matches!(mode, MovMode::Mp4),
      Self::On => true,
      Self::Off => false,
    }
  }
}

/// The sizes the muxer holds what libavformat makes of a packet to: a
/// filter's every output and a rewritten packet, at most libavcodec's
/// largest packet; a Matroska block's payload and side data, at most its
/// share of a cluster less the block's own elements (table B of the
/// census, see [the module](self)).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct Bounds {
  packet: u64,
  block: u64,
  /// The most a container counts its file in where it counts it in 32
  /// bits: WAV's bytes, and its fact chunk's samples
  /// ([`PayloadRule::FileSize`]).
  file: u64,
  /// The most bytes of a track's samples AVIF writes into a dynamic buffer
  /// ([`PayloadRule::FragmentSize`]).
  fragment: u64,
  /// The most samples the MOV family counts a constant-size audio track's
  /// in, an `int` ([`PayloadRule::SampleCount`]).
  samples: u64,
  /// The most entries the MOV family's table of a track's samples holds
  /// ([`MOV_SAMPLES_MAX`]; [`PayloadRule::SampleTable`]).
  table: u64,
  /// The most bytes the MOV family's `moov` counts its size in, 32 bits
  /// ([`PayloadRule::MovieBox`]).
  movie: u64,
  /// The most bytes the MOV family's movie `udta` holds beside its header
  /// ([`MuxOpenError::CoversTooLarge`], [`UDTA_BYTES_MAX`]).
  user_data: u64,
  /// The most bytes FLV's sequence header holds: its tag's 24-bit size
  /// ([`FLV_SEQUENCE_BYTES_MAX`]; [`MuxOpenError::ConfigurationInvalid`]).
  sequence: u64,
  /// The most bytes the configuration writers' Annex B rewrite of a
  /// configuration holds: the dynamic buffer it is made in, its padding
  /// beside it ([`REWRITE_BYTES_MAX`]; [`MuxOpenError::ConfigurationInvalid`]).
  rewrite: u64,
  /// The most bytes an MPEG-4 descriptor of the MOV family's `esds` counts
  /// in its length's 28 bits ([`DESCRIPTOR_BYTES_MAX`];
  /// [`MuxOpenError::ConfigurationInvalid`]).
  descriptor: u64,
  /// The most bytes of a VC-1 sequence header MP4's `dvc1` reads with
  /// libavcodec's bit reader ([`records::GET_BITS_BYTES_MAX`];
  /// [`MuxOpenError::ConfigurationInvalid`]).
  reader: u64,
  /// The most MPEG-TS sums a packet's PES payload in — with what it puts
  /// before an H.264, HEVC or VVC picture, Opus's control header, the
  /// payload it holds, or the PES header — an `int`
  /// ([`PayloadRule::PesSize`]).
  pes: u64,
  /// The slot count FLV's `extract_extradata` refuses of an H.264, HEVC or
  /// VVC packet's list of units: `INT_MAX` over an `H2645NAL`'s bytes
  /// ([`records::SplitLimits`]; [`PayloadRule::SplitSize`]).
  units: u64,
  /// The most bytes a unit's emulation prevention positions take in that
  /// split: libavutil's `INT_MAX` ([`PayloadRule::SplitSize`]).
  positions: u64,
  /// The slot count FLV's `extract_extradata` refuses of an AV1 packet's
  /// list of OBUs: `INT_MAX` over an `AV1OBU`'s bytes ([`AV1_OBU_SLOTS`];
  /// [`PayloadRule::SplitSize`]).
  obus: u64,
  /// The most frames IVF counts its file's in, an `unsigned` its trailer
  /// writes in its header's 32 bits ([`PayloadRule::FrameCount`]).
  ivf_frames: u64,
  /// The most bytes `nal_parse_units` counts a packet's rewrite in, the
  /// `int` it sums each unit's 4 and bytes in ([`PayloadRule::RewrittenSize`];
  /// R22).
  sum: u64,
}

impl Bounds {
  /// libavcodec's, Matroska's and WAV's own bounds.
  const REAL: Self = Self {
    packet: PACKET_BYTES_MAX,
    block: MATROSKA_BLOCK_BYTES_MAX - MATROSKA_BLOCK_OVERHEAD,
    file: u32::MAX as u64,
    fragment: FRAGMENT_BYTES_MAX,
    samples: i32::MAX as u64,
    table: MOV_SAMPLES_MAX,
    movie: u32::MAX as u64,
    user_data: UDTA_BYTES_MAX,
    sequence: FLV_SEQUENCE_BYTES_MAX,
    rewrite: REWRITE_BYTES_MAX,
    descriptor: DESCRIPTOR_BYTES_MAX,
    reader: records::GET_BITS_BYTES_MAX as u64,
    pes: i32::MAX as u64,
    units: records::SplitLimits::SMALL_PADDING.slots,
    positions: records::SplitLimits::SMALL_PADDING.positions,
    obus: AV1_OBU_SLOTS,
    ivf_frames: u32::MAX as u64,
    sum: i32::MAX as u64,
  };
}

/// The most bytes the MOV family's movie `udta` holds beside its 8-byte
/// header (R15, Codex R14 1): its dynamic buffer refuses a write past
/// `INT_MAX` (`dyn_buf_write`, `aviobuf.c` 1281–1311), and movenc writes the
/// box's size as `size + 8` in an `int`, the buffer's size (`movenc.c`
/// 5113–5115), which overflows — undefined — past `INT_MAX - 8`: every other
/// sum of the box's sizes is `update_size`'s, of 64 bits (155–163), but a
/// cover's `16 + size` in an `int` (4831), its picture smaller still.
pub(crate) const UDTA_BYTES_MAX: u64 = i32::MAX as u64 - 8;

/// AVIF's bound of its `moov`, of `bound` the movie's otherwise (R19, by
/// the class): its trailer measures the `moov` in a null buffer, which
/// refuses past `INT_MAX` (`get_moov_size`, `movenc.c` 8905–8916;
/// `null_buf_write`, `aviobuf.c` 1450–1460), and offsets every chunk by the
/// measure, a refusal's negative code among them (`avif_write_trailer`,
/// 9179–9181) — so at most `INT_MAX`, below the `UINT32_MAX` of the box's
/// size. A still picture's trailer writes no `moov`, but measures it all
/// the same; which the file is, its packets decide.
const fn avif_movie_bound(bound: u64) -> u64 {
  if bound < i32::MAX as u64 {
    bound
  } else {
    i32::MAX as u64
  }
}

/// The most bytes FLV's sequence header holds (R20, by the class): the
/// tag's size is written in 24 bits, of the bytes written after its
/// header — the flags or the extended header, and the configuration
/// record its writer makes — cut past them, the reader then stepping into
/// the record (`flv_write_codec_header`, `flvenc.c` 807–914).
const FLV_SEQUENCE_BYTES_MAX: u64 = (1 << 24) - 1;

/// The most bytes the configuration writers' Annex B rewrite of a
/// configuration holds (R20, r2: a length that wraps is refused):
/// `ff_isom_write_avcc`, `ff_isom_write_hvcc` and `ff_isom_write_lhvc`, and
/// `ff_isom_write_vvcc` rewrite an Annex B configuration, each unit behind
/// a 4-byte length, into a dynamic buffer closed with its 64 bytes of
/// padding, unchecked (`ff_nal_parse_units_buf`, `nal.c` 133–145): past
/// `INT_MAX` with them the buffer refuses the write and every later one,
/// and its close answers what it holds less the padding — the walk then
/// made of the first `2^31 - 1088` bytes, the unit it cuts read short, the
/// units past it lost (`dyn_buf_write`, `avio_close_dyn_buf`, `aviobuf.c`
/// 1281–1311, 1410–1436; `avc.c` 50–101; `hevc.c` 1371–1393; `vvc.c`
/// 898–927). Exact on the buffer: a rewrite of at most this many bytes is
/// held whole, and of one more cut — the cut refused whatever it takes,
/// though a record made of the walk of the units before it would be
/// whole where it takes only units the writer leaves out, an `avcC`'s
/// SEI among them.
pub(crate) const REWRITE_BYTES_MAX: u64 = i32::MAX as u64 - 64;

/// The most bytes an MPEG-4 descriptor of the MOV family's `esds` counts
/// (R20, r2: a length that wraps is refused): `put_descr` writes a
/// descriptor's length in four bytes of seven bits, the bits past 28 lost
/// (`movenc.c` 694–701), and the `esds`'s largest, its ES descriptor, holds
/// its configuration and 32 bytes beside it (765–816).
const DESCRIPTOR_BYTES_MAX: u64 = (1 << 28) - 1;

impl Default for MuxOptions {
  fn default() -> Self {
    Self::new()
  }
}

impl MuxOptions {
  /// The defaults: [`PacketLimits::new`], and the automatic filters on —
  /// libavformat's own default (`libavformat/options_table.h` 42 in FFmpeg
  /// 9.0.1), which `ffmpeg -c copy` runs with.
  pub const fn new() -> Self {
    Self {
      limits: PacketLimits::new(),
      automatic_filters: true,
      write_btrt: WriteBtrt::Auto,
      bounds: Bounds::REAL,
      audit: true,
    }
  }

  /// What one packet's payload may cost.
  pub const fn limits(&self) -> PacketLimits {
    self.limits
  }

  /// Whether libavformat's automatic bitstream filters run: on, a
  /// container converts the packets they convert, and each conversion is
  /// reported for its track ([`Uncarried::Filtered`]); off, no filter is
  /// inserted at a track's first packet. A filter a muxer inserts at its
  /// start runs either way — IVF's VP9 superframes, reported as on — and so
  /// does its every rule here (table B of the census, see [the
  /// module](self)).
  pub const fn automatic_filters(&self) -> bool {
    self.automatic_filters
  }

  /// The MOV family's `write_btrt` option ([`WriteBtrt`]): FFmpeg's
  /// default, MP4's mode alone, unless set.
  pub const fn write_btrt(&self) -> WriteBtrt {
    self.write_btrt
  }

  /// Sets what one packet's payload may cost (consuming builder).
  #[must_use]
  pub const fn with_limits(mut self, limits: PacketLimits) -> Self {
    self.limits = limits;
    self
  }

  /// Turns the automatic filters on or off (consuming builder).
  #[must_use]
  pub const fn with_automatic_filters(mut self, on: bool) -> Self {
    self.automatic_filters = on;
    self
  }

  /// Sets the MOV family's `write_btrt` option (consuming builder).
  #[must_use]
  pub const fn with_write_btrt(mut self, write_btrt: WriteBtrt) -> Self {
    self.write_btrt = write_btrt;
    self
  }

  /// Sets what one packet's payload may cost, in place.
  pub const fn set_limits(&mut self, limits: PacketLimits) -> &mut Self {
    self.limits = limits;
    self
  }

  /// Turns the automatic filters on or off, in place.
  pub const fn set_automatic_filters(&mut self, on: bool) -> &mut Self {
    self.automatic_filters = on;
    self
  }

  /// Sets the MOV family's `write_btrt` option, in place.
  pub const fn set_write_btrt(&mut self, write_btrt: WriteBtrt) -> &mut Self {
    self.write_btrt = write_btrt;
    self
  }

  /// Turns the write audit off, or back on: the laws' seam, which compares
  /// what a muxer allocates with the audit and without it. A muxer opened
  /// with it off answers success over a file FFmpeg wrote otherwise.
  #[doc(hidden)]
  #[must_use]
  pub const fn with_audit(mut self, on: bool) -> Self {
    self.audit = on;
    self
  }

  /// Lowers the bounds the muxer holds what libavformat makes of a packet
  /// to — libavcodec's largest packet, `packet`, and the bytes of a
  /// Matroska block's payload and side data, `block` — never raising either
  /// past its real one: the laws' seam, which shows a bound without
  /// gigabytes of packets. A muxer opened with it refuses what libavformat
  /// would take.
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_bounds(mut self, packet: u64, block: u64) -> Self {
    let real = Bounds::REAL;
    self.bounds = Bounds {
      packet: if packet < real.packet {
        packet
      } else {
        real.packet
      },
      block: if block < real.block {
        block
      } else {
        real.block
      },
      file: self.bounds.file,
      fragment: self.bounds.fragment,
      samples: self.bounds.samples,
      table: self.bounds.table,
      movie: self.bounds.movie,
      user_data: self.bounds.user_data,
      sequence: self.bounds.sequence,
      rewrite: self.bounds.rewrite,
      descriptor: self.bounds.descriptor,
      reader: self.bounds.reader,
      pes: self.bounds.pes,
      units: self.bounds.units,
      positions: self.bounds.positions,
      obus: self.bounds.obus,
      ivf_frames: self.bounds.ivf_frames,
      sum: self.bounds.sum,
    };
    self
  }

  /// Lowers what a container that counts its file in 32 bits takes — WAV's
  /// 4 GiB, and its fact chunk's 2^32 samples — to `bytes`, never raising
  /// it: the laws' seam, which shows the bound without gigabytes of packets
  /// ([`PayloadRule::FileSize`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_file_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.file {
      self.bounds.file = bytes;
    }
    self
  }

  /// Lowers the bytes of a track's samples AVIF writes into a dynamic
  /// buffer — `INT_MAX` less the buffer's padding and its `mdat` header —
  /// to `bytes`, never raising it: the laws' seam
  /// ([`PayloadRule::FragmentSize`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_fragment_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.fragment {
      self.bounds.fragment = bytes;
    }
    self
  }

  /// Lowers the samples the MOV family counts a constant-size audio
  /// track's in — `INT_MAX` — to `samples`, never raising it: the laws'
  /// seam, which shows the bound without hours of PCM
  /// ([`PayloadRule::SampleCount`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_sample_bound(mut self, samples: u64) -> Self {
    if samples < self.bounds.samples {
      self.bounds.samples = samples;
    }
    self
  }

  /// Lowers the entries the MOV family's table of a track's samples holds
  /// — [`MOV_SAMPLES_MAX`] — to `entries`, never raising it: the laws'
  /// seam, which shows the bound without tens of millions of packets
  /// ([`PayloadRule::SampleTable`], [`MuxOpenError::ChapterCount`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_table_bound(mut self, entries: u64) -> Self {
    if entries < self.bounds.table {
      self.bounds.table = entries;
    }
    self
  }

  /// Lowers the bytes the MOV family's `moov` may come to — `UINT32_MAX` —
  /// to `bytes`, never raising it: the laws' seam, which shows the bound
  /// without gigabytes of sample tables ([`PayloadRule::MovieBox`],
  /// [`MuxOpenError::MovieBoxTooLarge`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_movie_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.movie {
      self.bounds.movie = bytes;
    }
    self
  }

  /// Lowers the bytes the MOV family's movie `udta` may come to — its
  /// dynamic buffer's `INT_MAX` — to `bytes`, never raising it: the laws'
  /// seam, which shows the bound without gibibytes of covers
  /// ([`MuxOpenError::CoversTooLarge`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_user_data_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.user_data {
      self.bounds.user_data = bytes;
    }
    self
  }

  /// Lowers the bytes FLV's sequence header may hold — its tag's 24-bit
  /// size — to `bytes`, never raising it: the laws' seam, which shows the
  /// bound without 16 MiB of configuration
  /// ([`MuxOpenError::ConfigurationInvalid`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_sequence_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.sequence {
      self.bounds.sequence = bytes;
    }
    self
  }

  /// Lowers the bytes the configuration writers' Annex B rewrite of a
  /// configuration may come to — its dynamic buffer's `INT_MAX` less the
  /// padding its close writes — to `bytes`, never raising it: the laws'
  /// seam, which shows the bound without two gibibytes of configuration
  /// ([`MuxOpenError::ConfigurationInvalid`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_rewrite_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.rewrite {
      self.bounds.rewrite = bytes;
    }
    self
  }

  /// Lowers the bytes `nal_parse_units` may count a packet's Annex B rewrite
  /// in — the `int` it sums them in — to `bytes`, never raising it: the
  /// laws' seam, which shows the bound without two gibibytes of packet
  /// ([`PayloadRule::RewrittenSize`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_sum_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.sum {
      self.bounds.sum = bytes;
    }
    self
  }

  /// Lowers the bytes an MPEG-4 descriptor of the MOV family's `esds` may
  /// count — the `2^28 - 1` its length is written in — to `bytes`, never
  /// raising it: the laws' seam, which shows the bound without a quarter
  /// gibibyte of configuration ([`MuxOpenError::ConfigurationInvalid`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_descriptor_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.descriptor {
      self.bounds.descriptor = bytes;
    }
    self
  }

  /// Lowers the bytes of a VC-1 sequence header MP4's `dvc1` reads —
  /// those libavcodec's bit reader takes — to `bytes`, never raising it:
  /// the laws' seam, which shows the bound without a quarter gibibyte of
  /// configuration ([`MuxOpenError::ConfigurationInvalid`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_reader_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.reader {
      self.bounds.reader = bytes;
    }
    self
  }

  /// Lowers the most MPEG-TS may sum a packet's PES payload in — the
  /// `INT_MAX` of an `int` — to `bytes`, never raising it: the laws' seam,
  /// which shows the bound without two gibibytes of packets
  /// ([`PayloadRule::PesSize`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_pes_bound(mut self, bytes: u64) -> Self {
    if bytes < self.bounds.pes {
      self.bounds.pes = bytes;
    }
    self
  }

  /// Lowers what FLV's `extract_extradata` splits an H.264, HEVC or VVC
  /// packet into — the slot count its list of units refuses, `units`, and
  /// the bytes a unit's emulation prevention positions may take,
  /// `positions` — never raising either: the laws' seam, which shows the
  /// bounds without tens of millions of units ([`PayloadRule::SplitSize`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_split_bounds(mut self, units: u64, positions: u64) -> Self {
    if units < self.bounds.units {
      self.bounds.units = units;
    }
    if positions < self.bounds.positions {
      self.bounds.positions = positions;
    }
    self
  }

  /// Lowers the slot count FLV's `extract_extradata` refuses of an AV1
  /// packet's list of OBUs to `obus`, never raising it: the laws' seam,
  /// which shows the bound without tens of millions of OBUs
  /// ([`PayloadRule::SplitSize`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_obu_bound(mut self, obus: u64) -> Self {
    if obus < self.bounds.obus {
      self.bounds.obus = obus;
    }
    self
  }

  /// Lowers the frames IVF counts its file's in — `UINT32_MAX` — to
  /// `frames`, never raising it: the laws' seam, which shows the bound
  /// without four thousand million packets ([`PayloadRule::FrameCount`]).
  #[doc(hidden)]
  #[must_use]
  pub const fn with_lowered_ivf_frame_bound(mut self, frames: u64) -> Self {
    if frames < self.bounds.ivf_frames {
      self.bounds.ivf_frames = frames;
    }
    self
  }
}

/// `MOVIentry`, movenc's entry of one sample in a track's table, as
/// `libavformat/movenc.h` 49–64 in FFmpeg 9.0.1 lays it out — mirrored for
/// its size alone, which the target's C layout sets: 72 bytes, or 64 where
/// an `int64_t` is aligned to four, as on 32-bit x86 Linux.
#[repr(C)]
#[allow(dead_code)]
struct MovEntry {
  pos: u64,
  dts: i64,
  pts: i64,
  size: u32,
  stsd_index: u32,
  samples_in_chunk: u32,
  chunk_num: u32,
  entries: u32,
  cts: i32,
  flags: u32,
  prft: ProducerReferenceTime,
}

/// `AVProducerReferenceTime` (`libavcodec/defs.h` 331–339), the last field
/// of [`MovEntry`].
#[repr(C)]
#[allow(dead_code)]
struct ProducerReferenceTime {
  wallclock: i64,
  flags: i32,
}

/// The most entries movenc's table of a track's samples holds: it grows the
/// table `MOV_INDEX_CLUSTER_SIZE`, 1024 entries, at a time through
/// `av_realloc_array` (`ff_mov_write_packet`, `movenc.c` 7235–7244), which
/// refuses an allocation past libavutil's limit, `INT_MAX` bytes unless the
/// process raises it (`max_alloc_size`, `libavutil/mem.c` 74, 155–159,
/// 217–223) — the largest multiple of 1024 entries within it: 29 826 048,
/// or 33 553 408 of 64-byte entries. The trust model holds the limit
/// libavutil's own, which the base never changes.
pub(crate) const MOV_SAMPLES_MAX: u64 = {
  let step = 1024 * core::mem::size_of::<MovEntry>() as u64;
  (i32::MAX as u64 / step) * 1024
};

/// The most sample descriptions FFmpeg's reader reads a track of, refusing
/// the whole file past it (`mov_read_stsd`, `mov.c` 3338).
const MOV_DESCRIPTIONS_MAX: usize = 1024;

/// The movie's own boxes in a `moov`, at most (R14; the sizes table of the
/// census): its header (8), `mvhd` (120 of version 1, 4500–4563), `iods`
/// (24, 4447–4474), `udta` (8) and, in it, `meta` (12) with its `hdlr`
/// (33, 4565–4578) and `ilst` (8) holding `©too`, 24 bytes and
/// libavformat's name, at most 15 (4854–4857) — 252 bytes; MOV's `©swr`
/// in its stead, of the same name (5093); `loci`, written only of a
/// location, which the muxer hands not — taken as 1024. The covers' `covr` and the Nero list are counted
/// apart, exactly ([`covr_bytes`], [`chpl_bytes`]).
const MOOV_SLACK: u64 = 1024;

/// A track's own boxes in a `moov` beside its sample descriptions and its
/// per-sample tables, at most (R14): `trak` (8), `tkhd` (104 of version 1,
/// 3990–4096), MOV's `tapt` (68, 4098–4127), `edts` (24 and 20 an entry,
/// at most two, 4133–4239), `tref`'s header (8), `mdia` (8), `mdhd` (44,
/// 3920–3955), `hdlr` (33 and its description, at most 21 bytes, 3565–3648,
/// twice in MOV), `minf` (8), its media header (`gmhd` the largest, at most
/// 88, 3488–3538), `dinf` (36, 3441–3448), `stbl` (8), `stsd`'s header (16),
/// the per-sample tables' headers (at most 196, 201–336, 3200–3400), and
/// `udta` with its DASH kinds (8, and at most 66 a kind, 4312–4389) — under
/// 1.4 KB — taken as 4096; and `tref`'s references, 4 bytes a track
/// beside ([`moov_track_fixed`]).
const TRAK_SLACK: u64 = 4096;

/// A sample entry's own boxes beside its configuration, at most (R14): a
/// video entry's 86 bytes and `fiel` (10), `gama` (12), `colr` of
/// `nclx` (19), `clli` (12), `mdcv` (32), `amve` (16), `st3d` and `sv3d`,
/// MOV's `vexu` and `hfov`, `pasp` (16), `clap` (40), `btrt` (20), the
/// iPod's `uuid` (28), AVIF's `ccst` and `auxi` (2796–3063) — under 700;
/// an audio entry's 72 at most (version 2), MOV's `wave` around its
/// configuration (1059–1100), `dac3`, `dec3` of at most 15 substreams,
/// `dOps`, `dfLa`, `srat`, `pcmC`, `btrt` (1379–1559); a subtitle's
/// (2246–2289) — taken as 4096, and 24 bytes a channel beside for `chnl`,
/// `chan` and `SA3D` (998–1057, 1299–1339).
const ENTRY_SLACK: u64 = 4096;

/// APV's `apvC`, which MP4 makes of the packets, at most (R14): 14 bytes,
/// and at most five PBU types' entries of 2 bytes and 255 frame
/// informations of at most 19 (`ff_isom_write_apvc`, `apv.c`; R11, ruling
/// 2) — 24 249 — taken as 32 KiB, in each sample entry.
const APVC_MAX: u64 = 32 * 1024;

/// What the MOV family's `moov` holds of a track, by which its bound is
/// counted ([`PayloadRule::MovieBox`]; R14): the per-sample tables a track
/// of its kind and codec can write, and what each sample entry holds beside
/// its configuration.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct MoovShape {
  /// A video track's: `ctts`, `sdtp` (3402–3439).
  video: bool,
  /// Constant-size audio's one time-to-sample run and one sample size
  /// (3248–3256; 225–259): of a sample size past zero, whose packets are
  /// whole samples ([`PayloadRule::PartialSample`]), each sample's size the
  /// same; one of zero writes each packet's size.
  constant: bool,
  /// A sync-sample table (`mp4_syncs`).
  sync: bool,
  /// MOV's video: a partial-sync table (3423–3424).
  partial: bool,
  /// AAC's and Opus's roll groups (3305–3400).
  roll: Roll,
  /// A sample entry's own bytes beside its configuration ([`ENTRY_SLACK`],
  /// its channels', an ICC profile's `colr`, APV's `apvC`).
  entry: u64,
  /// The configuration boxes an entry writes of its configuration: HEVC's
  /// `hvcC` and `lhvC`, two; another codec's one.
  configurations: u64,
  /// Whether movenc writes the track's `trak` whatever samples its packets
  /// bring (R16, Codex R15; `mov_write_moov_tag`, 5350–5351, 5430–5433):
  /// every track's in AVIF's mode; and a `mov_text` track's, of the end sample its trailer writes
  /// where its last sample is no end already (9025–9031) — so always. Any
  /// other track's is written of a sample at least ([`TrackState::trak_written`]).
  always: bool,
}

/// A track's roll groups (`mov_preroll_write_stbl_atoms`, 3305–3400).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Roll {
  /// None written.
  #[default]
  None,
  /// AAC's one group: `sgpd` of 26 bytes, `sbgp` of 28.
  Aac,
  /// Opus's, a run of roll distances at most a sample.
  Opus,
}

/// A track's per-sample tables in the `moov` at their worst for `samples`
/// samples (R14, ruled): each box's type and its bytes — a chunk a sample,
/// its offset in 64 bits (`co64`, 16 and 8 a chunk) and its own `stsc` run
/// (16 and 12); a time-to-sample run a sample (16 and 8) but constant-size
/// audio's one (24); a composition-offset run a sample of video (16 and 8);
/// a sync sample a sample (16 and 4), MOV video's partial sync too; a
/// dependency byte a sample of video (12 and 1); a sample size a sample (20
/// and 4) but constant-size audio's one size (20); AAC's one roll group,
/// Opus's a run a sample (`sgpd` 24 and 2, `sbgp` 20 and 8) — each a bound
/// of what movenc writes of them (`movenc.c` 201–336, 3200–3400).
fn moov_tables(shape: MoovShape, samples: u64) -> [([u8; 4], u64); 10] {
  let n = samples;
  let video = |bytes: u64| if shape.video { bytes } else { 0 };
  [
    (*b"stts", if shape.constant { 24 } else { 16 + 8 * n }),
    (*b"ctts", video(16 + 8 * n)),
    (*b"stss", if shape.sync { 16 + 4 * n } else { 0 }),
    (*b"stps", if shape.partial { 16 + 4 * n } else { 0 }),
    (*b"sdtp", video(12 + n)),
    (*b"stsc", 16 + 12 * n),
    (*b"stsz", if shape.constant { 20 } else { 20 + 4 * n }),
    (*b"co64", 16 + 8 * n),
    (
      *b"sgpd",
      match shape.roll {
        Roll::None => 0,
        Roll::Aac => 26,
        Roll::Opus => 24 + 2 * n,
      },
    ),
    (
      *b"sbgp",
      match shape.roll {
        Roll::None => 0,
        Roll::Aac => 28,
        Roll::Opus => 20 + 8 * n,
      },
    ),
  ]
}

/// A sample entry's bytes at most, of a configuration of `len` bytes
/// (R14): its own ([`MoovShape::entry`]) and each configuration box movenc
/// writes of it — `avcC`, `hvcC`, `lhvC`, `vvcC`, `evcC`, `lvcC`, `av1C`,
/// `vpcC`, `dvc1`, `av3c`, `esds`, `dOps`, `dfLa`, `glbl` — each at most
/// twice its configuration's bytes and 256: a unit's start code of three
/// bytes at least made a length of two, beside an array's header of three
/// and a record's of at most 64 (`avc.c`, `hevc.c`, `vvc.c`, `evc.c`,
/// `lcevc.c`, `av1.c`, `vpcc.c`; `movenc.c` 765–816, 857–909, 1186–1210).
fn moov_entry(shape: MoovShape, len: usize) -> u64 {
  shape.entry + shape.configurations * (2 * len as u64 + 256)
}

/// What the `moov` holds of the chapter track movenc makes of the chapters
/// (`mov_create_chapter_track`, 7727–7811): a text track of a sample a
/// titled chapter (7783–7805), every chapter here titled
/// ([`MuxOpenError::ChapterWithoutTitle`]), its sample entry of the 43-byte
/// text stub (`stub_header`, 7729–7748) — taken as 64 — and no table but
/// the five every track writes.
const CHAPTER_SHAPE: MoovShape = MoovShape {
  video: false,
  constant: false,
  sync: false,
  partial: false,
  roll: Roll::None,
  entry: ENTRY_SLACK + 64,
  configurations: 1,
  always: true,
};

/// The `pssh` boxes movenc writes into the `moov` of a stream's encryption
/// initialization side data, at most (R14; R21, the owner's ruling on
/// letter 1, Q2): each initialization the side data's parse reads — a
/// count, then each of 16 bytes and its system id, key ids and data
/// (`av_encryption_init_info_get_side_data`, `libavutil/encryption_info.c`
/// 231–290) — one of neither key ids nor data skipped, another written in
/// 20 bytes and the same (`mov_write_pssh_tag`, `movenc.c` 5175–5210), for
/// every stream (5449–5451). A parse that fails midway writes none,
/// counted as far as it read.
fn pssh_bytes(bytes: &[u8]) -> u64 {
  let word = |at: usize| {
    bytes
      .get(at..at + 4)
      .map(|word| u64::from(u32::from_be_bytes([word[0], word[1], word[2], word[3]])))
  };
  let Some(count) = word(0) else { return 0 };
  let mut at = 4_usize;
  let mut total = 0_u64;
  for _ in 0..count {
    let (Some(system), Some(keys), Some(key), Some(data)) =
      (word(at), word(at + 4), word(at + 8), word(at + 12))
    else {
      break;
    };
    // At most `UINT64_MAX`, as libavutil's comment says.
    let payload = system + data + keys * key;
    if ((bytes.len() - at - 16) as u64) < payload {
      break;
    }
    if keys != 0 || data != 0 {
      total += 20 + payload;
    }
    at += 16 + payload as usize;
  }
  total
}

/// The `pssh` boxes movenc writes of a stream's encryption initialization
/// side data, exactly — each its payload's bytes, pushed into `boxes` in
/// order (A1; F5: [`pssh_bytes`] counts as far as a parse that fails
/// read). movenc parses the side data again at the `moov`, as
/// `av_encryption_init_info_get_side_data` parses it, all or none
/// (`libavutil/encryption_info.c` 231–290 in FFmpeg 9.0.1): a count, then
/// each initialization's four sizes and its bytes — one of fewer than 16
/// bytes left, or whose sizes run past them, fails the whole parse — and
/// writes each initialization of key ids or data as a box of 12 bytes
/// beside its system id, key ids and data: its version and flags, and its
/// two counts (`mov_write_pssh_tag`, `movenc.c` 5175–5210); one of
/// neither, none (5190). A count of none, none. The parse's allocation
/// refused, none: the road the write audit names.
fn pssh_written(bytes: &[u8], boxes: &mut Runs) {
  let parse = |each: &mut dyn FnMut(u64, u64, u64, u64)| -> bool {
    let word = |at: usize| {
      bytes
        .get(at..at + 4)
        .map(|word| u64::from(u32::from_be_bytes([word[0], word[1], word[2], word[3]])))
    };
    let Some(count) = word(0) else { return false };
    let mut at = 4_usize;
    for _ in 0..count {
      let (Some(system), Some(keys), Some(key), Some(data)) =
        (word(at), word(at + 4), word(at + 8), word(at + 12))
      else {
        return false;
      };
      // At most `UINT64_MAX`, as libavutil's comment says.
      let payload = system + data + keys * key;
      if ((bytes.len() - at - 16) as u64) < payload {
        return false;
      }
      each(system, keys, key, data);
      at += 16 + payload as usize;
    }
    true
  };
  if parse(&mut |_, _, _, _| {}) {
    parse(&mut |system, keys, key, data| {
      if keys != 0 || data != 0 {
        boxes.push(12 + system + keys * key + data, 1);
      }
    });
  }
}

/// The MOV family's `pssh` boxes, exactly ([`pssh_written`]): every
/// stream's in its order — a cover's among them — through the one map
/// `streams` ([`CarrierMuxer::streams`]), of each track's encryption
/// initialization side data (`mov_write_moov_tag`, `movenc.c` 5449–5451);
/// a track not written is no stream.
fn protection_written<D, S>(
  streams: &[TrackIndex],
  tracks: &[TrackDescription<Ffmpeg, D, S>],
) -> Runs
where
  D: AsRef<[u8]>,
  S: core::borrow::Borrow<CodecTicket>,
{
  let mut boxes = Runs::default();
  for description in streams.iter().map(|track| &tracks[track.get()]) {
    let ticket: &CodecTicket = description.side_data().borrow();
    if let Some(entry) = ticket
      .coded_side_data()
      .iter()
      .find(|entry| entry.kind() == AVPacketSideDataType::AV_PKT_DATA_ENCRYPTION_INIT_INFO as i32)
    {
      pssh_written(entry.data(), &mut boxes);
    }
  }
  boxes
}

/// Whether libavutil's parse of `bytes`, a stream's encryption
/// initialization side data, reaches an initialization of key ids of no
/// bytes ([`MuxOpenError::KeyIdWithoutBytes`]): each initialization in
/// turn — a count, then each of 16 bytes and its system id, key ids and
/// data (`av_encryption_init_info_get_side_data`,
/// `libavutil/encryption_info.c` 231–290 in FFmpeg 9.0.1) — until one of a
/// key id count above zero and a key id size of zero, whose key ids the
/// parse copies through the null array its allocation leaves (190, 280).
/// The parse stops before it, nothing read through a null pointer, at an
/// initialization of fewer than 16 bytes or whose sizes run past the bytes
/// (246–260).
fn key_ids_without_bytes(bytes: &[u8]) -> bool {
  let word = |at: usize| {
    bytes
      .get(at..at + 4)
      .map(|word| u64::from(u32::from_be_bytes([word[0], word[1], word[2], word[3]])))
  };
  let Some(count) = word(0) else { return false };
  let mut at = 4_usize;
  for _ in 0..count {
    let (Some(system), Some(keys), Some(key), Some(data)) =
      (word(at), word(at + 4), word(at + 8), word(at + 12))
    else {
      return false;
    };
    // At most `UINT64_MAX`, as libavutil's comment says.
    let payload = system + data + keys * key;
    if ((bytes.len() - at - 16) as u64) < payload {
      return false;
    }
    if keys != 0 && key == 0 {
      return true;
    }
    at += 16 + payload as usize;
  }
  false
}

/// The bytes the MOV family's movie `udta` holds in the dynamic buffer
/// movenc makes it in, beside its own 8-byte header, exactly, of `covers`
/// bytes of `covr` ([`covr_bytes`]) and `chapters` (R14b, ruled;
/// `mov_write_udta_tag`, `movenc.c` 5066–5122), in a mode that writes
/// covers — MP4's and iPod's iTunes metadata: `meta`'s 12 bytes,
/// `hdlr`'s 33 (4565–4578), `ilst`'s 8, and in it `©too`, 24 bytes and
/// libavformat's name, `Lavf` and the linked library's version
/// (4854–4857; `LIBAVFORMAT_IDENT`, `version.h` 45; no bit-exact flag set
/// here), and the covers' `covr`; then the Nero list ([`chpl_bytes`]).
/// Every other box it may hold is of the context's metadata, which holds
/// libavformat's `encoder` alone (`mux.c` 352–356), read by none of them
/// (4848–4880): its `loci`, of a location, none (4710–4758, 5108).
fn udta_bytes(covers: u64, chapters: &[Chapter<Ffmpeg>]) -> u64 {
  12 + 33 + 8 + 24 + libavformat_ident_bytes() + covers + chpl_bytes(chapters)
}

/// The MOV family's movie `udta` in `mode`, as the write audit expects it
/// (A7; `mov_write_udta_tag`, `movenc.c` 5066–5122): MP4's and iPod's of
/// exactly [`udta_bytes`], of the covers' `covr` ([`covr_bytes`]) and the
/// chapters; MOV's, of its string metadata — the context's, which holds
/// libavformat's `encoder` alone, written as `©swr`, a box of its 8 bytes,
/// the name's length and language and the name, `LIBAVFORMAT_IDENT`
/// (5093; 4581–4614) — and the Nero list ([`chpl_bytes`]), its name present
/// or absent by the owner's ruling on letter 1, (b), its covers none
/// (5076–5110); AVIF's none (5446–5447).
fn movie_user_data<D, S>(
  mode: MovMode,
  roads: &[Road],
  tracks: &[TrackDescription<Ffmpeg, D, S>],
  chapters: &[Chapter<Ffmpeg>],
) -> MovieUserData
where
  D: AsRef<[u8]>,
{
  match mode {
    MovMode::Mp4 | MovMode::Ipod => MovieUserData::Exact(udta_bytes(
      covr_bytes(
        roads
          .iter()
          .zip(tracks)
          .filter(|(road, _)| **road == Road::Cover)
          .filter_map(|(_, description)| description.file())
          .map(|file| file.payload().data().as_ref().len() as u64),
      ),
      chapters,
    )),
    MovMode::Mov => MovieUserData::NameOptional {
      len: chpl_bytes(chapters),
      name: 12 + libavformat_ident_bytes(),
    },
    MovMode::Avif => MovieUserData::None,
  }
}

/// MP4's track `udta`, its payload's bytes, of a stream of the disposition
/// `written` in the MOV family's `audited` mode (A6): in MP4's mode, a
/// `kind` box of each DASH role map entry whose dispositions it names — 8
/// bytes and its version and flags, the scheme `urn:mpeg:dash:role:2011`
/// and the role, each ended by a NUL (`mov_write_track_kind`, `movenc.c`
/// 4312–4356; `isom.c` 450–467; 4375–4378) — none of no role, as of another
/// mode: the base names no stream, and only a name writes MOV's (4373–4374).
fn track_user_data_bytes(audited: Audited, written: TrackDisposition) -> u64 {
  use TrackDisposition as D;
  const SCHEME: u64 = "urn:mpeg:dash:role:2011".len() as u64;
  if audited != Audited::Mov(MovMode::Mp4) {
    return 0;
  }
  [
    (D::HEARING_IMPAIRED | D::CAPTIONS, "caption"),
    (D::COMMENT, "commentary"),
    (D::VISUAL_IMPAIRED | D::DESCRIPTIONS, "description"),
    (D::DUB, "dub"),
    (D::FORCED, "forced-subtitle"),
  ]
  .into_iter()
  .filter(|(flags, _)| written.intersects(*flags))
  .map(|(_, role)| 12 + SCHEME + 1 + role.len() as u64 + 1)
  .sum()
}

/// The bytes of `LIBAVFORMAT_IDENT` (`version.h` 45): `Lavf` and the linked
/// library's `major.minor.micro`, the context's `encoder`, which
/// libavformat sets where no bit-exact flag is set, as here (`mux.c`
/// 352–356).
fn libavformat_ident_bytes() -> u64 {
  let version = ffmpeg_next::format::version();
  let digits = |value: u32| u64::from(value.checked_ilog10().map_or(1, |log| log + 1));
  4 + digits(version >> 16) + 1 + digits((version >> 8) & 0xFF) + 1 + digits(version & 0xFF)
}

/// The first of `covers` — each a cover's track and its picture's bytes, in
/// the table's order — at which the movie's `udta` of them and `chapters`
/// would pass `bound` ([`udta_bytes`], [`UDTA_BYTES_MAX`]), or `None`.
fn covers_too_large(
  covers: impl Iterator<Item = (usize, u64)>,
  chapters: &[Chapter<Ffmpeg>],
  bound: u64,
) -> Option<usize> {
  let own = udta_bytes(0, chapters);
  let mut covr = 0;
  for (index, bytes) in covers {
    if bytes > 0 {
      covr += if covr == 0 { 24 } else { 16 } + bytes;
    }
    if own + covr > bound {
      return Some(index);
    }
  }
  None
}

/// The covers' `covr` in the movie's `ilst`, exactly, of each cover's
/// bytes in the table's order (`mov_write_covr`, `movenc.c` 4815–4839): 8
/// bytes where any holds a picture, and 16 a cover beside its picture's —
/// an empty one skipped (4823).
fn covr_bytes(covers: impl Iterator<Item = u64>) -> u64 {
  covers.filter(|&bytes| bytes > 0).fold(0, |total, bytes| {
    total + if total == 0 { 24 } else { 16 } + bytes
  })
}

/// The Nero list in the movie's `udta`, exactly (`mov_write_chpl_tag`,
/// `movenc.c` 5040–5064): of a table that holds chapters, 17 bytes, and of
/// its first 255 each 9 and its title cut at 255 bytes.
fn chpl_bytes(chapters: &[Chapter<Ffmpeg>]) -> u64 {
  if chapters.is_empty() {
    return 0;
  }
  17 + chapters
    .iter()
    .take(255)
    .map(|chapter| {
      9 + chapter
        .title()
        .map_or(0, |title| title.as_str().len().min(255)) as u64
    })
    .sum::<u64>()
}

/// A track's own boxes in the `moov` ([`TRAK_SLACK`]), of a `moov` of
/// `tracks` tracks, and its `tref`'s references, 4 bytes an id — `chap` to
/// the chapter track, an audio track's `fall` to the track its fallback
/// side data names, and the first track's `tmcd` to each timecode track
/// copied in (8707–8719): at most one id a track and one more, their
/// types' 8 bytes each within the slack (4241–4255, 5359–5414). The base
/// makes no stream group, so no `sbas` reference and no other source
/// (8640–8701), and no timecode track, so that a track's ids are two at
/// most, `chap` and `fall`, within the count of the tracks the `moov`
/// holds and one more (R16).
const fn moov_track_fixed(tracks: u64) -> u64 {
  TRAK_SLACK + 4 * (tracks + 1)
}

/// What the MOV family's `moov` holds of a timed track of `kind` whose
/// stream holds `codec`, of `ticket` (R14): its tables' and its sample
/// entries' shape ([`MoovShape`]), the same before the header — the open's
/// bound of no sample (R15) — and after it.
fn moov_shape(
  audited: Audited,
  kind: TrackKind,
  codec: &StreamCodec,
  ticket: &CodecTicket,
) -> MoovShape {
  let id = codec.codec();
  let icc = ticket
    .coded_side_data()
    .iter()
    .find(|entry| entry.kind() == AVPacketSideDataType::AV_PKT_DATA_ICC_PROFILE as i32)
    .map_or(0, |entry| 12 + entry.data().len() as u64);
  let channels = u64::try_from(ticket.ch_layout().channels()).unwrap_or(0);
  MoovShape {
    video: kind == TrackKind::Video,
    // [`PacketRules::mp4_constant`].
    constant: kind == TrackKind::Audio && mp4_sample_size(codec).is_some_and(|size| size > 0),
    sync: mp4_syncs(kind, id, codec.profile()),
    partial: audited == Audited::Mov(MovMode::Mov) && kind == TrackKind::Video,
    roll: if id == CodecId::AAC {
      Roll::Aac
    } else if id == CodecId::OPUS {
      Roll::Opus
    } else {
      Roll::None
    },
    entry: ENTRY_SLACK + 24 * channels + icc + if id == CodecId::APV { APVC_MAX } else { 0 },
    configurations: if id == CodecId::HEVC { 2 } else { 1 },
    always: audited == Audited::Mov(MovMode::Avif) || id == CodecId::MOV_TEXT,
  }
}

/// The bound of a track's `stsd` at its start, the exact sum of its
/// descriptions' as the packets keep it ([`Descriptions`]): of DVD
/// subtitles', which none changes, the stream's configuration's.
fn moov_stsd(shape: MoovShape, codec: &StreamCodec) -> u64 {
  16 + moov_entry(
    shape,
    Descriptions::of(codec)
      .entries
      .first()
      .and_then(Option::as_ref)
      .map_or(codec.extradata().len(), Vec::len),
  )
}

/// The chapter track's part of the `moov`'s bound of `samples` chapters:
/// its tables ([`CHAPTER_SHAPE`]) and its `stsd`.
fn chapter_part(samples: u64) -> ([([u8; 4], u64); 10], u64) {
  (
    moov_tables(CHAPTER_SHAPE, samples),
    16 + moov_entry(CHAPTER_SHAPE, 0),
  )
}

/// The `moov`'s own boxes, its covers', its chapters' and its streams'
/// `pssh` boxes, at most (R14; [`PayloadRule::MovieBox`]): `covr`
/// ([`covr_bytes`]), the Nero list ([`chpl_bytes`]), and each stream's
/// encryption initialization's `pssh` boxes ([`pssh_bytes`]; `movenc.c`
/// 5175–5210, 5449–5451) — a track's that is written, a cover's among them;
/// a track not written is no stream — beside [`MOOV_SLACK`]. The chapter
/// track is its own ([`chapter_part`]).
fn movie_fixed<D, S>(
  roads: &[Road],
  tracks: &[TrackDescription<Ffmpeg, D, S>],
  chapters: &[Chapter<Ffmpeg>],
) -> u64
where
  D: AsRef<[u8]>,
  S: core::borrow::Borrow<CodecTicket>,
{
  let covers = covr_bytes(
    roads
      .iter()
      .zip(tracks)
      .filter(|(road, _)| **road == Road::Cover)
      .filter_map(|(_, description)| description.file())
      .map(|file| file.payload().data().as_ref().len() as u64),
  );
  let pssh = roads
    .iter()
    .zip(tracks)
    .filter(|(road, _)| **road != Road::NotWritten)
    .map(|(_, description)| {
      let ticket: &CodecTicket = description.side_data().borrow();
      ticket
        .coded_side_data()
        .iter()
        .find(|entry| entry.kind() == AVPacketSideDataType::AV_PKT_DATA_ENCRYPTION_INIT_INFO as i32)
        .map_or(0, |entry| pssh_bytes(entry.data()))
    })
    .sum::<u64>();
  MOOV_SLACK + covers + chpl_bytes(chapters) + pssh
}

/// The `moov`'s bound: its own boxes `fixed`, and each track's — its own
/// boxes in a `moov` of as many tracks as `parts` ([`moov_track_fixed`]),
/// its `stsd` and its per-sample tables — of `parts`, the tracks movenc
/// writes a `trak` of, the chapter track's among them (R16).
fn movie_total(
  fixed: u64,
  parts: impl Iterator<Item = ([([u8; 4], u64); 10], u64)> + Clone,
) -> u64 {
  let tracks = parts.clone().count() as u64;
  fixed
    + parts
      .map(|(tables, stsd)| {
        moov_track_fixed(tracks) + stsd + tables.iter().map(|&(_, bytes)| bytes).sum::<u64>()
      })
      .sum::<u64>()
}

/// One of libavformat's bitstream filters a muxer inserts for a track —
/// when it writes the track's first packet, or at its start
/// ([`Uncarried::Filtered`]; table B of the census, see [the
/// module](self)) — each from its source in FFmpeg 9.0.1.
///
/// Marked `#[non_exhaustive]`: a filter a later release learns of joins as
/// a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum AutomaticFilter {
  /// `aac_adtstoasc`, for MP4's and Matroska's AAC framed in ADTS headers
  /// with no configuration (`mov_check_bitstream`, `movenc.c` 9138–9151;
  /// `mkv_check_bitstream`, `matroskaenc.c` 3630–3646): each packet's
  /// header — and its CRC — is stripped, and the track's configuration is
  /// made from the first frame's, with its program config element where
  /// the header names none (`aac_adtstoasc.c` 39–128).
  AacAdtsToAsc,
  /// `vp9_superframe`, for VP9 in MP4, Matroska, WebM and MOV's other
  /// modes, the automatic filters on, and in IVF, which inserts it at its
  /// start whatever they say: a frame the
  /// stream does not show is held, and joined with the next frame it shows
  /// into one superframe, which takes that frame's times, flags and side
  /// data — the held frames' own are dropped — and any still held when the
  /// stream ends, which no later frame shows, are dropped
  /// (`vp9_superframe.c` 101–181, 198–207).
  Vp9Superframe,
  /// `pgs_frame_merge`, for PGS subtitles in Matroska: the segments of a
  /// display set are joined into one packet at its end segment, which
  /// takes the times, flags and side data of the packet holding its
  /// presentation segment — the other packets' own are dropped — and is
  /// marked a key frame by that segment's composition state; segments
  /// still held when the stream ends are written as one packet, marked
  /// corrupt (`pgs_frame_merge.c` 59–157).
  PgsFrameMerge,
  /// `av1_metadata`, inserting a temporal delimiter before each temporal
  /// unit that opens without one — IVF's AV1 at its start, whatever the
  /// automatic filters say, and the low-overhead OBU muxer's at a track's
  /// first packet (`ivfenc.c` 46; `rawenc.c` 572): each packet's OBUs read
  /// and written back.
  Av1Metadata,
  /// `extract_extradata`, for H.264, HEVC, VVC, AV1 and MPEG-4 video with
  /// no configuration in FLV, at a track's first packet (`flvenc.c`
  /// 1495–1501): the track's configuration made from the parameter sets
  /// its packets carry, handed to FLV as new extradata, the packets kept
  /// (`extract_extradata.c` 412–419).
  ExtractExtradata,
  /// `h264_mp4toannexb`, for H.264 whose first packet is length-prefixed,
  /// in MPEG-TS and the raw H.264 muxer, at that packet (`mpegtsenc.c`
  /// 2310–2334; `rawenc.c` 386–393):
  /// each length rewritten as a start code, the parameter sets put before
  /// each IDR frame.
  H264Mp4ToAnnexB,
  /// `hevc_mp4toannexb`, for HEVC whose first packet is length-prefixed,
  /// in MPEG-TS and the raw HEVC muxer (`mpegtsenc.c` 2310–2334;
  /// `rawenc.c` 436–443), as for H.264.
  HevcMp4ToAnnexB,
  /// `vvc_mp4toannexb`, for VVC whose first packet is length-prefixed, in
  /// MPEG-TS and the raw VVC muxer (`mpegtsenc.c` 2310–2334; `rawenc.c`
  /// 411–418), as for H.264.
  VvcMp4ToAnnexB,
}

impl AutomaticFilter {
  /// libavcodec's name for the filter.
  pub const fn name(self) -> &'static str {
    match self {
      Self::AacAdtsToAsc => "aac_adtstoasc",
      Self::Vp9Superframe => "vp9_superframe",
      Self::PgsFrameMerge => "pgs_frame_merge",
      Self::Av1Metadata => "av1_metadata",
      Self::ExtractExtradata => "extract_extradata",
      Self::H264Mp4ToAnnexB => "h264_mp4toannexb",
      Self::HevcMp4ToAnnexB => "hevc_mp4toannexb",
      Self::VvcMp4ToAnnexB => "vvc_mp4toannexb",
    }
  }
}

impl fmt::Display for AutomaticFilter {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(self.name())
  }
}

/// What became of packet side data a container does not keep whole
/// ([`Uncarried::SideData`]) — by the side-data table (see [the
/// module](self)).
///
/// Marked `#[non_exhaustive]`: a fate a later release tells apart joins as
/// a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum SideDataFate {
  /// The container writes nothing of it, or nothing that reads back as it.
  Dropped,
  /// The container writes it where whether it reads back as it depends on
  /// what the muxer cannot know while writing — a later packet's side data,
  /// or where the packet lies in the track — so the source does not settle
  /// its fate.
  PossiblyDropped,
}

/// Something the container could not carry, which the muxer was opened
/// without.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Uncarried {
  /// An attachment the container has no place for — a font in MP4, any
  /// attachment in WebM. Its track is not written.
  Attachment {
    /// The track, in the table the muxer was opened with.
    track: TrackIndex,
  },
  /// An attachment's filename its road does not keep: MP4 keeps a
  /// cover's picture and the type of its image, and nothing else
  /// (`mov_write_covr`, `movenc.c` 4815–4839 in FFmpeg 9.0.1).
  Filename {
    /// The track.
    track: TrackIndex,
    /// The filename the attachment declared.
    filename: Utf8Bytes,
  },
  /// An attachment's MIME type its road does not keep — MP4's cover, as
  /// for its filename.
  MimeType {
    /// The track.
    track: TrackIndex,
    /// The MIME type the attachment declared.
    mime_type: Utf8Bytes,
  },
  /// A language the track's road does not write so that it reads back as
  /// itself — the report table's language rule. Matroska and WebM write
  /// an empty tag as `und` (`matroskaenc.c` 1967–1969 in FFmpeg 9.0.1) and
  /// read `und` back as none (`matroskadec.c` 3280–3281). MP4 keeps only a
  /// code that packs and unpacks to itself: exactly three bytes in
  /// `0x60..=0x7F`, the first not `0x60`, which packs below `0x400` and
  /// unpacks through the Macintosh table, and not all three `0x7F`, which
  /// packs to "unspecified" (`isom.c` 233–280; `movenc.c` 8455–8458).
  /// MP4's cover, which no track carries, keeps none.
  Language {
    /// The track.
    track: TrackIndex,
    /// The tag the track declared.
    tag: Utf8Bytes,
  },
  /// Disposition flags the container has no field for on the track's
  /// road. An attachment Matroska writes has no track entry, and so no
  /// flag (`matroskaenc.c` 1957–1958); MP4's cover reads back as an
  /// attached picture and nothing more.
  Disposition {
    /// The track.
    track: TrackIndex,
    /// The flags not written.
    flags: TrackDisposition,
  },
  /// Packets the container rewrites on their way into the file: what it
  /// writes is the container's form of a packet, not the bytes offered —
  /// the packet-rule table's reported rows (see [the module](self)).
  Rewritten {
    /// The track.
    track: TrackIndex,
    /// What the container does to the track's packets.
    rewrite: Rewrite,
  },
  /// Packets one of libavformat's bitstream filters converts before the
  /// container sees them — the filter, named ([`AutomaticFilter`]).
  /// Reported at open, where open decides it: a muxer inserts it at its
  /// start, or libavformat at the track's first packet where the codec and
  /// the configuration settle it, or this muxer admits on the track only the
  /// packets that filter converts; else at the write of the first packet,
  /// which inserts it — AAC's in FLV and LATM, the Annex B conversions —
  /// once ([`CarrierMuxer::report`]; see [the module](self), table B).
  Filtered {
    /// The track.
    track: TrackIndex,
    /// The filter.
    filter: AutomaticFilter,
  },
  /// Disposition flags the track reads back with though it did not
  /// declare them — table E of the census (see [the module](self)). MP4
  /// enables the first video, audio and subtitle track of each type when
  /// none of the type declares the default flag, and its reader reads the
  /// enabled flag as the default (`enable_tracks`, `movenc.c` 7883–7923;
  /// `mov.c` 5732); MP4 reads a hearing-impaired or captions track back as
  /// both, and a visual-impaired or descriptions track as both
  /// (`movenc.c` 4338–4356; `isom.c` 450–462); MP4's cover, and a Matroska
  /// attachment of an image type, read back as attached pictures
  /// (`mov_write_covr`, `movenc.c` 4815–4839; `matroskadec.c` 3509–3533).
  DispositionAdded {
    /// The track.
    track: TrackIndex,
    /// The flags added.
    flags: TrackDisposition,
  },
  /// A chapter the container does not write at all — table H of the
  /// census: no raw stream's writer, nor IVF's, WAV's, Wave64's, ADTS's,
  /// FLAC's, FLV's, MPEG-TS's or AVIF's, writes a chapter (FLAC's comment
  /// block holds the file's tags alone, `flacenc.c` 72–80; `movenc.c`
  /// 5445–5448).
  Chapter {
    /// The chapter's position in the table the muxer was opened with.
    chapter: usize,
  },
  /// A chapter's id the container does not keep: it reads back with
  /// another — table E of the census. MP4 keeps no chapter id, its reader
  /// numbering chapters by their position (`mov.c`'s `chpl` and chapter
  /// track); Matroska numbers every chapter from 1 where one's id is 0 or
  /// repeats another's (`mkv_new_chapter_ids_needed`, `matroskaenc.c`
  /// 2399–2442).
  ChapterId {
    /// The chapter's position in the table the muxer was opened with.
    chapter: usize,
    /// The id it declared.
    id: i64,
  },
  /// A chapter's start or end the container does not keep: it reads back
  /// at another instant — table E of the census. MP4 counts a chapter's
  /// times in its movie timescale, which its streams' time bases make
  /// (`mov_init`, `movenc.c` 8427–8446), and its reader ends each chapter
  /// where the next starts (`mov_create_chapter_track`, `movenc.c`
  /// 7727–7815); Matroska counts them in nanoseconds (2439–2440). Each
  /// rescale rounds to the nearest
  /// (`av_rescale_q`).
  ChapterSpan {
    /// The chapter's position in the table.
    chapter: usize,
  },
  /// Packets held when the muxer finished, which the stream's end decides:
  /// VP9's hidden frames, which no later frame shows, dropped by its filter
  /// (`vp9_superframe.c` 198–207, its flush), and the packets of a PGS
  /// display set no packet completed, which this muxer held and does not
  /// write — FFmpeg's filter, holding them, would write them marked corrupt
  /// (`pgs_frame_merge.c` 77–83) — unless handed back first
  /// ([`CarrierMuxer::take_held`]): table E of the census (see [the
  /// module](self)). Reported by [`CarrierMuxer::finish_into_sink`], with
  /// the report it hands back.
  Held {
    /// The track.
    track: TrackIndex,
    /// The filter.
    filter: AutomaticFilter,
    /// How many packets it held — the packets as offered, whole: a PGS
    /// packet among them may carry display sets it completed besides the
    /// one it left open, which are not written either, and come back with
    /// it from [`CarrierMuxer::take_held`].
    packets: u64,
  },
  /// E-AC-3 packets MP4 was still joining into one sample when the muxer
  /// finished: frames of fewer than six audio blocks, held back until six
  /// make up a sample (`handle_eac3`, `movenc.c` 586–603 in FFmpeg 9.0.1),
  /// which its end frees unwritten (`mov_free`, 7951–7955) — as
  /// [`Self::Held`] counts what a filter holds at the end. Reported by
  /// [`CarrierMuxer::finish_into_sink`], with the report it hands back;
  /// the joining itself is reported at open ([`Rewrite::Ac3Parsed`]).
  Unjoined {
    /// The track.
    track: TrackIndex,
    /// How many packets MP4 held.
    packets: u64,
  },
  /// Every stream's times written at other times than offered — the
  /// chapters' not.
  /// libavformat moves them all where the first packet it writes — or one
  /// its interleaving holds then — lies before the earliest its stream's
  /// container writes, by that packet's distance before it, each stream's
  /// rounded up to its own tick (`handle_avoid_negative_ts`, `mux.c`
  /// 636–717 in FFmpeg 9.0.1): Matroska and WebM judge presentation times —
  /// decode times beside a video track written in VFW mode — below zero or
  /// below an audio track's codec delay before it; another container
  /// without `AVFMT_TS_NEGATIVE` decode times below zero. Reported once, at
  /// the first packet that makes it certain ([`CarrierMuxer::report`]); a
  /// packet after the first write that the move leaves before the earliest
  /// is refused ([`FfmpegMuxRefusal::BeforeZero`]).
  TimesShifted,
  /// Packet side data of a kind the container has no place for on the
  /// track, or keeps in part — the side-data table (see [the
  /// module](self)). Reported once per track, kind and fate, when the
  /// first packet carrying it is written ([`CarrierMuxer::report`]).
  SideData {
    /// The track.
    track: TrackIndex,
    /// The kind: FFmpeg's `AV_PKT_DATA_*` value, as the packet carries it.
    kind: i32,
    /// libavcodec's name for the kind, where this build names it
    /// ([`mediaio_ffmpeg::extras::packet_side_data_name`]).
    name: Option<&'static str>,
    /// What became of it.
    fate: SideDataFate,
  },
  /// An audio track's channel layout the file reads back otherwise than
  /// declared — table E of the census: what the container writes of it,
  /// as its reader reads that back, and as libavcodec's decoder of the
  /// codec, which `avformat_find_stream_info` opens on the first packets,
  /// keeps it or puts its own (`demux.c` 2926–2943, 3138–3163, 2566–2604
  /// in FFmpeg 9.0.1). RIFF's formats — WAV's, Wave64's and Matroska's
  /// `A_MS/ACM` — write a channel mask only in their
  /// extensible form, and that only below `0x40000`: mono and stereo read
  /// back of no order, as do a mask with a channel past it, a custom map
  /// and an ambisonic layout (`riffenc.c` 79–84, 188–197); Matroska writes
  /// the count alone, and MP4 the count of a codec of no
  /// layout box, mono PCM's among them; FLAC writes a mask comment only
  /// for what its own order does not name, within `0x3FFFF`, and its
  /// decoder puts its own order where the container states none. A codec
  /// whose decoder sets its own layout reads back that one whatever the
  /// container writes, and the trust model holds the declared layout to be
  /// it; no container writes a custom channel's name. Reported at open,
  /// once the header has settled the stream.
  ChannelLayout {
    /// The track.
    track: TrackIndex,
    /// What it reads back as.
    read_back: LayoutReadBack,
  },
  /// A coded side data entry of a track — an `AV_PKT_DATA_*` kind its
  /// parameters carry, which the container writes once for the stream —
  /// that the file reads back otherwise than declared, as the container's
  /// reader rebuilds it from what the container writes (R12, Codex R11).
  /// FLV writes an HEVC, AV1, VP9 or VVC track's content light level and
  /// mastering display into its metadata packet whole, and its reader
  /// rebuilds each only of what it takes as stated: the content light
  /// level only of both MaxCLL and MaxFALL nonzero, the mastering
  /// display's primaries only of each of the eight coordinates above zero
  /// and its luminance only of both bounds above zero, each value read into
  /// a float and made a rational again by `av_d2q`, so that a value reads
  /// back as another rational of it to a float's precision
  /// (`flv_write_metadata_packet`, `flvenc.c` 611–662;
  /// `flv_update_video_color_info`, `flvdec.c` 1246–1321 in FFmpeg 9.0.1;
  /// R13, ruled: the report says what reads back). The file stays true: it
  /// lacks what reads back lost, and the packets are written as they are.
  /// Reported at open.
  CodedSideData {
    /// The track.
    track: TrackIndex,
    /// The kind: FFmpeg's `AV_PKT_DATA_*` value, as the parameters carry it.
    kind: i32,
    /// libavcodec's name for the kind, where this build names it
    /// ([`mediaio_ffmpeg::extras::packet_side_data_name`]).
    name: Option<&'static str>,
    /// What it reads back as.
    read_back: CodedSideDataReadBack,
  },
}

/// The channel layout an audio track reads back with where it is not the
/// one the track declared ([`Uncarried::ChannelLayout`]), as an
/// `AVChannelLayout` states it.
///
/// Marked `#[non_exhaustive]`: an order a later release learns a container
/// reads a layout back in joins as a variant.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum LayoutReadBack {
  /// The channel count alone, of no order (`AV_CHANNEL_ORDER_UNSPEC`).
  Unordered {
    /// The channels.
    channels: i32,
  },
  /// The channels a mask names, in FFmpeg's native order
  /// (`AV_CHANNEL_ORDER_NATIVE`).
  Native {
    /// The mask, an `AV_CH_*` bit a channel.
    mask: u64,
  },
  /// Channels in an order of their own (`AV_CHANNEL_ORDER_CUSTOM`), none
  /// named.
  Custom {
    /// Each channel's `AVChannel` id, in order.
    channels: Vec<i32>,
  },
}

impl LayoutReadBack {
  /// How many channels it holds.
  pub fn channels(&self) -> i32 {
    match self {
      Self::Unordered { channels } => *channels,
      Self::Native { mask } => mask.count_ones() as i32,
      Self::Custom { channels } => i32::try_from(channels.len()).unwrap_or(i32::MAX),
    }
  }

  /// The channel at `index`, as `av_channel_layout_channel_from_index`
  /// names it: the mask's bits from the lowest, or the map's; none of a
  /// layout of no order.
  fn channel_at(&self, index: i32) -> Option<i32> {
    let index = usize::try_from(index).ok()?;
    match self {
      Self::Unordered { .. } => None,
      Self::Native { mask } => (0..64).filter(|bit| mask & (1 << bit) != 0).nth(index),
      Self::Custom { channels } => channels.get(index).copied(),
    }
  }

  /// `layout` as FFmpeg's canonical form of it: a custom map whose channels
  /// each name a bit of the mask, ascending, as that mask
  /// (`av_channel_layout_retype`, `channel_layout.c` 887–979), another as
  /// its map, unnamed; a native layout as its mask; an unspecified one by its
  /// count; an ambisonic one channel by channel.
  fn canonical(layout: LayoutView<'_>) -> Self {
    use AVChannelOrder as Order;
    if layout.order == Order::AV_CHANNEL_ORDER_UNSPEC as i32 {
      return Self::Unordered {
        channels: layout.channels,
      };
    }
    if layout.order == Order::AV_CHANNEL_ORDER_NATIVE as i32 {
      return Self::Native { mask: layout.mask };
    }
    let channels: Vec<i32> = (0..layout.channels)
      .map(|index| {
        layout
          .channel_at(index)
          .unwrap_or(AVChannel::AV_CHAN_NONE as i32)
      })
      .collect();
    let native = channels.windows(2).all(|pair| pair[0] < pair[1])
      && channels.iter().all(|&channel| (0..64).contains(&channel));
    if native {
      Self::Native {
        mask: channels
          .iter()
          .fold(0, |mask, &channel| mask | (1 << channel)),
      }
    } else {
      Self::Custom { channels }
    }
  }
}

/// What a track's coded side data entry reads back as where it is not the
/// entry the track declared ([`Uncarried::CodedSideData`]), as the
/// container's reader rebuilds it.
///
/// Marked `#[non_exhaustive]`: a reading a later release tells apart joins
/// as a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum CodedSideDataReadBack {
  /// No entry of the kind: the reader rebuilds none.
  Lost,
  /// A mastering display's entry as the reader rebuilds it, where it is not
  /// the one declared — a part it does not set, or a value it reads back as
  /// another rational, however near: each part it sets, of the values it
  /// rebuilds, `None` of a part it does not set, one part at least set.
  MasteringDisplay {
    /// The display's primaries — red, green and blue, each its x and y —
    /// and its white point's x and y, in `AVMasteringDisplayMetadata`'s
    /// order, as read back; `None` where `has_primaries` is not set.
    primaries: Option<[Ratio; 8]>,
    /// The display's minimum and maximum luminance, as read back; `None`
    /// where `has_luminance` is not set.
    luminance: Option<[Ratio; 2]>,
  },
}

/// What a container does to a track's packets on their way into the
/// file, reported at open ([`Uncarried::Rewritten`]) — each from the
/// muxer's source in FFmpeg 9.0.1.
///
/// Marked `#[non_exhaustive]`: a rewrite a later release learns of joins
/// as a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Rewrite {
  /// H.264, HEVC, VVC or LCEVC whose configuration is Annex B: each
  /// packet's start codes are rewritten as length prefixes, and MP4 drops
  /// an HEVC packet's parameter sets under `hvc1` (`movenc.c` 7087–7158;
  /// `matroskaenc.c` 3574–3582). The rewrite is this muxer's own where the
  /// track's configuration record is (findit-studio/mediaio#94) — the same
  /// bytes, made before libavformat is handed the packet — and
  /// libavformat's where the track is left to it.
  LengthPrefixed,
  /// AV1: each packet's temporal delimiters, redundant frame headers,
  /// tile lists and padding are dropped (`av1.c` 33–81; `movenc.c`
  /// 7159–7174; `matroskaenc.c` 3589–3590).
  ObusFiltered,
  /// MP4 AC-3 and E-AC-3: E-AC-3 frames of fewer than six blocks are
  /// joined into samples of six, each taking its first packet's times,
  /// flags and side data, and the blocks of a set the stream leaves
  /// incomplete at its end are dropped (`handle_eac3`, `movenc.c` 577–606;
  /// `mov_free`, 7951–7955; table C″ of the census). A packet MP4 would
  /// refuse or drop is refused by name ([`PayloadRule::Ac3Header`] and its
  /// neighbours).
  Ac3Parsed,
  /// MP4 `mov_text`: an empty sample is written at the end of each cue a
  /// later packet passes, and at zero before the first, each read back as
  /// a cue of its own (`movenc.c` 7625–7656).
  CueEnds,
  /// MP4 TTML from libavcodec's TTML encoder: the track's paragraphs are
  /// joined into one sample (`movenc.c` 7658–7684, 8596–8600).
  ParagraphsJoined,
  /// A packet's key flag is not the file's: MP4 reads a VC-1 or TrueHD
  /// sample's sync flag from its bitstream (`movenc.c` 7344–7348), and a
  /// container that writes no key flag — IVF, WAV, the raw streams and
  /// their kin (table H of the census) — leaves a reader to take it from
  /// the bitstream, where its parser marks one at all. Reported at open,
  /// where the codec does not count every frame a key frame
  /// ([`CodecId::intra_only`]): one that does reads back marked whatever
  /// the container writes.
  SyncFromBitstream,
  /// A packet not marked a key frame, written as one. libavformat marks
  /// every packet of a codec whose descriptor counts every frame a key
  /// frame — `AV_CODEC_PROP_INTRA_ONLY`, or any subtitle or data codec
  /// (`ff_is_intra_only`, `avformat.c` 903–912; `mux.c` 820–821 in FFmpeg
  /// 9.0.1; [`CodecId::intra_only`]) — the library's own claim, which the
  /// file keeps; Matroska and WebM write every subtitle block as one
  /// (`matroskaenc.c` 3132–3133). Reported at the first such packet. And
  /// MP4 writes its sync-sample table only for a track some but not all of
  /// whose samples are key frames (`movenc.c` 3412–3418): a video track
  /// none of whose packets is marked one gets none, every sample a key
  /// frame by the file — though a reader that parses the codec's own, as
  /// FFmpeg's does H.264's (`mov.c` 3159–3160), may find otherwise —
  /// reported at `finish` ([`CarrierMuxer::finish_into_sink`]); an audio
  /// track but TrueHD's, MPEG-H 3D Audio's and USAC AAC's — the stream's
  /// profile, as movenc compares it — gets none whatever its flags, every
  /// sample a key frame: an unmarked packet of it reported at the packet,
  /// whatever its codec, since the file is the same as for the packet
  /// marked.
  KeyFramesMarked,
  /// A packet's duration is not kept as given. MP4 keeps every sample's
  /// duration as the distance to the next one's decode time, the last
  /// one's from its packet (`get_cluster_duration`, `movenc.c` 1241–1259;
  /// 7321), so a track whose samples do not abut — a gap, or an overlap —
  /// loses the durations it offered there, counted between the samples MP4
  /// writes: a joined E-AC-3 sample's is its packets' sum (table C″ of the
  /// census). Reported for such a track when the first packet showing it is
  /// written ([`CarrierMuxer::report`]); samples that abut lose nothing and
  /// report nothing. MP4's constant-size audio, PCM, keeps each packet's
  /// duration as its samples, whatever lies between its packets — the
  /// moves its timeline makes are [`Rewrite::Timeline`]'s: a packet's
  /// offered duration that is not its samples is reported. `mov_text` marks each cue's end with an empty sample
  /// ([`Rewrite::CueEnds`]), but none before a cue that starts before that
  /// end, which shortens the last cue to it: reported at that cue. And MP4
  /// ends an E-AC-3 track's edit list at its last sample's last packet's
  /// duration (6940, 7329–7342): a last sample joined of several is
  /// presented short of its frames, reported at `finish`
  /// ([`CarrierMuxer::finish_into_sink`]). A negative duration libavformat
  /// writes as zero, or as its own guess (`guess_pkt_duration`, `mux.c`
  /// 605–633 in FFmpeg 9.0.1), and Matroska and WebM a subtitle's as zero
  /// (`matroskaenc.c` 3134): reported at the packet — a subtitle's another
  /// container is handed as it is, refused
  /// ([`FfmpegMuxRefusal::NegativeDuration`]). Matroska and WebM keep a
  /// video or audio packet's only where it differs from the track's default
  /// duration (`mkv_write_block`, `matroskaenc.c` 2895–2911), and a video
  /// track without a frame rate, or an audio track whose codec fixes no
  /// frame's samples, has none (1933–1940, 2058–2065, 2119–2124): reported
  /// at open.
  Durations,
  /// Matroska WavPack: each block's header is stripped to the fields
  /// Matroska keeps (`matroskaenc.c` 2775–2816, 3571–3572).
  WavPackHeaders,
  /// The container writes no time: a reader counts each packet's times from
  /// the stream itself — its samples, or a frame rate it finds — so a
  /// track's start, the gaps and overlaps between its packets, and their
  /// durations are not kept as given. The raw streams (`AVFMT_NOTIMESTAMPS`)
  /// and WAV and Wave64, which write none (`wavenc.c` 378–416): reported
  /// at open (table H of the census). And MPEG-TS's audio, gathered into PES packets of a few, the first one's
  /// times alone written (`mpegtsenc.c` 2205–2236): reported at open. And
  /// the MOV family's constant-size audio,
  /// PCM, of no fragments, whose sample table counts every sample one tick
  /// from the track's first packet's decode time, its reader grouping the
  /// samples into packets of its own (`mov_write_stts_tag`, `movenc.c`
  /// 3241–3256; `mov_build_index`, `mov.c` 5015–5100): a packet's time is
  /// the samples before it, so that a gap or an overlap moves the packet and
  /// every later one — reported at the first packet not at its place
  /// (R11, Q869 L7).
  Timeline,
  /// MP4's DVD subtitles: the configuration's text palette written as
  /// sixteen YUV colours, which the reader turns back into a palette text
  /// of its own, every colour as given (`mov_create_dvd_sub_decoder_specific_info`,
  /// `movenc.c` 7990–8045; `ff_dvdclut_yuv_to_rgb`, `dvdclut.c` 50–70; `mov.c`
  /// 11372–11389). Reported at open (R10, Codex R9 2).
  Configuration,
  /// MP4's DVD subtitles as [`Rewrite::Configuration`], a colour of the
  /// palette moved by the conversion's integer arithmetic there and back:
  /// read back as another colour. Reported at open (R10, Codex R9 2).
  PaletteMoved,
  /// The container writes a packet's presentation time and not its decode
  /// time, which a reader takes to be the presentation time: IVF
  /// (`ivf_write_packet`, `ivfenc.c` 75–88). Reported at the first packet
  /// whose two times differ, where the stream counts them.
  DecodeTimes,
  /// The container writes a packet's decode time and not its presentation
  /// time, which a reader takes to be the decode time — FLV but for the
  /// composition time of H.264, HEVC, VVC and MPEG-4 Part 2 (table H of the
  /// census). Reported at the first packet whose two times differ, where
  /// the stream counts them.
  PresentationTimes,
  /// AAC into ADTS, or into MPEG-TS, a configured track's raw frames
  /// framed by this muxer as its nested ADTS muxer would frame them
  /// (`mpegtsenc.c` 1253–1280, 1973–2005; R20, r3, [`AdtsFraming`]):
  /// each packet is written behind a header made of the
  /// configuration's object type, sampling frequency and channel
  /// configuration — the program config element written once, before the
  /// first (`adts_write_frame_header`, `adtsenc.c` 116–152, 157–190) — and
  /// nothing else of the configuration: an extension it states, SBR's or
  /// PS's, is left for a decoder to find. Reported at open, where the
  /// configuration is not the two bytes a reader makes of that header.
  AdtsHeaders,
  /// MPEG-TS H.264, HEVC and VVC: an access unit delimiter is put before
  /// each picture that carries none — before its first NAL unit, or in
  /// H.264's place of one found further in — and an IDR picture that
  /// carries no parameter sets in band is given the configuration's
  /// (`h26x_prefix_aud`, `mpegtsenc.c` 1845–1864, 1902–2070): each
  /// packet reads back with them. Reported at open.
  AccessUnitDelimiters,
}

/// What the container could not carry: what is known at open, and what
/// the muxer learns while it writes ([`CarrierMuxer::report`]).
///
/// Empty when the container keeps everything the table and the packets
/// state, as far as this release knows the container and as far as the
/// census's tables reach — a track's fields, its packets, their side data,
/// the chapters; not a codec's parameters beyond its configuration (see
/// [the module](self), table E).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MuxReport {
  uncarried: Vec<Uncarried>,
}

impl MuxReport {
  /// Each thing not carried. What is known at open comes first, in table
  /// order — and within a track, field by field: an attachment's filename,
  /// its MIME type, the language, the disposition flags dropped, then
  /// those added, then the automatic filter and the container's own
  /// rewrites; then the chapters, in table order, each its id and its
  /// span; then each audio track's channel layout that reads back
  /// otherwise, once the header has settled the stream. What is learned
  /// while writing follows, in the order it was
  /// learned: a track's durations, the side data of each kind a container
  /// drops; then, from [`CarrierMuxer::finish_into_sink`], the packets an
  /// automatic filter still held at the end, track by track.
  pub fn uncarried(&self) -> &[Uncarried] {
    &self.uncarried
  }

  /// Whether everything was carried.
  pub fn is_empty(&self) -> bool {
    self.uncarried.is_empty()
  }
}

/// Where a muxer's fault happened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MuxStage {
  /// Opening the muxing context.
  Open,
  /// Adding a track's stream.
  Stream {
    /// The track.
    track: TrackIndex,
  },
  /// Adding a chapter.
  Chapter {
    /// The chapter's position in the table it was opened with.
    chapter: usize,
  },
  /// Writing the header.
  Header,
  /// Writing a track's cover picture, just after the header.
  Cover {
    /// The track.
    track: TrackIndex,
  },
  /// Writing a packet.
  Write {
    /// The track.
    track: TrackIndex,
  },
  /// Writing the trailer.
  Trailer,
  /// Freeing the context and handing the sink back.
  Finish,
}

/// The muxer's own fault: where, and what — libavformat's or the sink's
/// account of it, or a refusal the muxer made where no packet could be
/// handed back. A fault may come after libavformat took the packet, so a
/// write's fault does not hand it back.
#[derive(Debug, thiserror::Error)]
#[error("{stage:?}: {cause}")]
pub struct MuxFault {
  stage: MuxStage,
  #[source]
  cause: FaultCause,
}

/// What a [`MuxFault`] was.
#[derive(Debug, thiserror::Error)]
enum FaultCause {
  /// The muxing context's account: libavformat's, or the sink's.
  #[error(transparent)]
  Output(OutputError),
  /// A refusal at `finish`, of a file the container's trailer would fail.
  #[error(transparent)]
  Refused(FfmpegMuxRefusal),
  /// What the write audit found FFmpeg wrote otherwise than it was handed,
  /// once the trailer was written.
  #[error(transparent)]
  Written(WrittenOtherwise),
}

impl MuxFault {
  const fn new(stage: MuxStage, error: OutputError) -> Self {
    Self {
      stage,
      cause: FaultCause::Output(error),
    }
  }

  const fn refused(stage: MuxStage, refusal: FfmpegMuxRefusal) -> Self {
    Self {
      stage,
      cause: FaultCause::Refused(refusal),
    }
  }

  const fn written(stage: MuxStage, found: WrittenOtherwise) -> Self {
    Self {
      stage,
      cause: FaultCause::Written(found),
    }
  }

  /// Where it happened.
  pub const fn stage(&self) -> MuxStage {
    self.stage
  }

  /// The muxing context's account of it — libavformat's, or the sink's —
  /// where that is what it was.
  pub const fn error(&self) -> Option<&OutputError> {
    match &self.cause {
      FaultCause::Output(error) => Some(error),
      FaultCause::Refused(_) | FaultCause::Written(_) => None,
    }
  }

  /// The refusal, where the muxer refused to finish a file the
  /// container's trailer would fail ([`FfmpegMuxRefusal::NoFrame`]): no
  /// packet could be handed back, and the trailer was not written.
  pub const fn refusal(&self) -> Option<FfmpegMuxRefusal> {
    match &self.cause {
      FaultCause::Refused(refusal) => Some(*refusal),
      FaultCause::Output(_) | FaultCause::Written(_) => None,
    }
  }

  /// What the write audit found FFmpeg wrote otherwise than it was handed,
  /// where that is what this was: an omission or a misreport the census
  /// names (findit-studio/mediaio#95), found once the trailer was written.
  /// The output was abandoned, and the sink, holding what FFmpeg wrote, was
  /// not handed back.
  pub const fn written_otherwise(&self) -> Option<WrittenOtherwise> {
    match &self.cause {
      FaultCause::Written(found) => Some(*found),
      FaultCause::Output(_) | FaultCause::Refused(_) => None,
    }
  }

  /// The panic the caller's sink raised, when that is what this was.
  pub fn sink_panic(&self) -> Option<&Utf8Bytes> {
    match &self.cause {
      FaultCause::Output(OutputError::SinkPanic { message }) => Some(message),
      _ => None,
    }
  }
}

/// A refusal of the container's own, beyond the face's — the packet
/// handed back in [`MuxError::Backend`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FfmpegMuxRefusal {
  /// A decode time equal to the last one written on its stream, in a
  /// container that needs them strictly increasing: libavformat's rule
  /// for every muxer without `AVFMT_TS_NONSTRICT`, on every stream but a
  /// subtitle or data stream, counted in the stream's own time base
  /// (`compute_muxer_pkt_fields`, `libavformat/mux.c` 557–566 in FFmpeg
  /// 9.0.1). The face admits the repeat; this container does not.
  #[error(
    "track {} already holds a packet at decode time {}: this container needs them increasing",
    .track.get(), .dts.pts()
  )]
  RepeatedDts {
    /// The track.
    track: TrackIndex,
    /// The decode time offered.
    dts: Timestamp,
  },
  /// A timestamp the stream's time base cannot count: past `i64` once
  /// rescaled, or — a presentation or decode time — landing on
  /// `i64::MIN`, which is `AV_NOPTS_VALUE`: libavformat reads that count
  /// as no timestamp at all, and would write the packet with timing of
  /// its own making, or refuse it after taking it (`mux.c` 531–572 in
  /// FFmpeg 9.0.1). Refused before libavformat is handed anything, the
  /// packet untouched.
  #[error("track {}: {} cannot be counted in the stream's time base", .track.get(), .timestamp.pts())]
  Unrepresentable {
    /// The track.
    track: TrackIndex,
    /// The timestamp.
    timestamp: Timestamp,
  },
  /// A subtitle's negative duration, where the container writes one but
  /// Matroska and WebM. libavformat hands a subtitle's on as it is
  /// (`guess_pkt_duration`, `mux.c` 605–611 in FFmpeg 9.0.1): MP4 refuses it
  /// after taking the packet (`check_pkt`, `movenc.c` 6925–6928), or joins
  /// a TTML paragraph into its document ending before it starts
  /// (`ttmlenc.c` 172). Any other track's libavformat writes as zero, or as
  /// its own guess (605–633), and Matroska and WebM a subtitle's as zero
  /// (`matroskaenc.c` 3134): taken, and reported ([`Rewrite::Durations`]);
  /// a container of table H that writes no duration ignores it, as the
  /// report says at open.
  #[error("track {}: the subtitle's duration {} is negative", .track.get(), .duration.pts())]
  NegativeDuration {
    /// The track.
    track: TrackIndex,
    /// The duration offered.
    duration: Timestamp,
  },
  /// A duration longer than the container counts: MP4's of more than
  /// `i32::MAX` ticks of the stream's time base — the duration libavformat
  /// hands it, the packet's own or, of a packet of none, its guess
  /// (`guess_pkt_duration`, `mux.c` 605–633; R23, Codex R22) — which MP4
  /// refuses after taking the packet (`movenc.c` 6925–6928); WAV's and Wave64's of more
  /// than `i32::MAX` ticks on a track whose trailer writes a fact chunk —
  /// every codec tag but integer PCM's — which WAV keeps the last packet's
  /// in, an `int`, and counts the fact chunk's samples with, cut
  /// (`wavenc.c` 82, 412, 451–462, 608–616; R21, Codex R20 2): the last
  /// packet's, judged at `finish`, before the trailer runs — a packet a
  /// later one follows has its duration replaced (R22, the census of
  /// exactness). And (R24, Codex R23 [high]) a duration that takes the
  /// end a container sums of the packet past `INT64_MAX`, a signed
  /// overflow: Matroska's and WebM's time, codec delay and duration
  /// (`matroskaenc.c` 3194–3195), FLV's presentation time, delay and
  /// duration (`flvenc.c` 1455–1456), the MOV family's sample end
  /// (`movenc.c` 7334–7340) — the duration offered, or the one handed in
  /// the stream's time base.
  #[error("track {}: the duration {} is longer than the container counts", .track.get(), .duration.pts())]
  DurationTooLong {
    /// The track.
    track: TrackIndex,
    /// The duration offered; of a packet of none, or of a negative one
    /// libavformat writes as none, libavformat's guess, in the stream's
    /// time base.
    duration: Timestamp,
  },
  /// MP4: a decode time `i32::MAX` ticks or more after the last sample
  /// MP4 wrote on the track — a packet MP4 holds back writes none, and an
  /// empty `mov_text` sample is one (table C″ of the census): MP4 would
  /// rewrite it to one tick after that sample and drop the presentation
  /// time, and write the packet so (`check_pkt`, `movenc.c` 6897–6923).
  /// Before the track's first sample, nothing is judged.
  #[error("track {}: the decode time {} lies too far after the last for MP4", .track.get(), .dts.pts())]
  DtsGap {
    /// The track.
    track: TrackIndex,
    /// The decode time offered.
    dts: Timestamp,
  },
  /// MP4 TTML from libavcodec's TTML encoder: a paragraph ending more than
  /// `i32::MAX` ticks after zero. MP4 joins the track's paragraphs at the
  /// trailer into one sample from zero to the latest end, and refuses a
  /// sample longer than `i32::MAX` ticks there, failing its trailer and the
  /// whole file (`movenc_ttml.c` 108–110, 212–213, 305–306; `check_pkt`,
  /// `movenc.c` 6925–6928; 9036–9037). Refused at the paragraph that would
  /// pass it.
  #[error("track {}: the paragraph at {} ends too far after zero for MP4's joined TTML", .track.get(), .pts.pts())]
  DocumentSpan {
    /// The track.
    track: TrackIndex,
    /// The paragraph's presentation time.
    pts: Timestamp,
  },
  /// A presentation further after its decode than the container's
  /// composition offset counts: MP4's 32 bits — more than `i32::MAX`
  /// ticks (`movenc.c` 6955–6959; the offset is an `int`, `movenc.h` 58) —
  /// and FLV's 24, signed, in milliseconds, written cut for H.264, HEVC,
  /// VVC and MPEG-4 Part 2 (`flv_write_packet`, `flvenc.c` 1412–1416,
  /// 1445–1449).
  #[error(
    "track {}: presented at {}, decoded at {}: too far apart for the container",
    .track.get(), .pts.pts(), .dts.pts()
  )]
  PresentationOffset {
    /// The track.
    track: TrackIndex,
    /// The presentation time offered.
    pts: Timestamp,
    /// The decode time offered.
    dts: Timestamp,
  },
  /// No presentation time on a stream that reorders — its parameters'
  /// `video_delay` above zero: libavformat makes none up there
  /// (`mux.c` 531–532), and MP4 then presents the packet at its decode
  /// time (`movenc.c` 7324–7327) while Matroska and WebM refuse it after
  /// taking it (`matroskaenc.c` 3137–3142), and so does FLV for H.264,
  /// MPEG-4 Part 2, HEVC, AV1, VP9 and VVC (`flvenc.c` 1276–1282).
  #[error("track {} reorders, and the packet has no presentation time", .track.get())]
  MissingPts {
    /// The track.
    track: TrackIndex,
  },
  /// A time the container counts in fewer bits than it takes: FLV writes
  /// each tag's decode time in 31 bits of milliseconds — 24, and 7 of its
  /// extended byte, whose top bit it masks off (`put_timestamp`,
  /// `flvenc.c` 255–258, 1356) — so one of 2^31 or more is written cut,
  /// read back as another (`flvdec.c` 1407–1408; R21, by the class); MPEG-TS its
  /// clock reference, 300 times each decode time, in `int64_t` — a decode
  /// time refused past `i64::MAX / 300` (`mpegtsenc.c` 1526, 1890; R25),
  /// and the first on the stream it writes the reference on past
  /// `(i64::MAX − period) / 300`, of the reference's period (1041–1069,
  /// 1569–1571; R26, Codex R25 [high]). And (R21, census R20-5) the MOV family but
  /// AVIF its edit list's media time, of version 0 the track's first
  /// sample's decode time negated, in 32 bits — a first sample at `-2^31`
  /// ticks or before, as libavformat's shift leaves it, written wrapped
  /// (`mov_write_edts_tag`, `movenc.c` 4135–4239): judged at `finish`, of
  /// the whole track, before the trailer runs (R22, the census of
  /// exactness) — of version 1, where the edit's span or its delay reaches
  /// `INT32_MAX` movie ticks, it is written in 64 bits, whole. And (R24,
  /// the re-audit of signed arithmetic) a time a sum in `int64_t` takes
  /// past it, a signed overflow: libavformat's count of the decode time
  /// after the packet (`mux.c` 571–599) and its shift's move added to each
  /// time (688–690); Matroska's and WebM's time with its codec delay
  /// (`matroskaenc.c` 3144). A packet before libavformat's first write
  /// whose time moves its shift — or FLV's first decode time — so that a
  /// packet held before it passes one of these bounds, or FLV's 31 bits or
  /// MPEG-TS's clock, is refused by that time.
  #[error("track {}: {} lies past what the container counts", .track.get(), .timestamp.pts())]
  TimeWraps {
    /// The track.
    track: TrackIndex,
    /// The time offered: the decode time, or the presentation time where
    /// the container counts that; the edit list's, its first sample's
    /// decode time.
    timestamp: Timestamp,
  },
  /// The MOV family but AVIF: a track whose span its trailer writes below
  /// zero (R22, the census of exactness): its edit list's duration — the
  /// end of its last sample not marked discarded, counted from its first
  /// sample's presentation time, and that time added where it lies before
  /// zero (`mov_write_edts_tag`, `movenc.c` 4135–4239 in FFmpeg 9.0.1) — of
  /// a track that ends before zero, or whose samples are all marked
  /// discarded, which leaves that end at zero: written wrapped in 32 bits,
  /// or in 64 of version 1, which FFmpeg's reader refuses with the whole
  /// file (`mov_read_elst`, `mov.c` 6554–6558). The track header's
  /// duration, the latest end counted from zero (`mov_write_tkhd_tag`,
  /// `movenc.c` 3990–3994), lies below zero only where that one does.
  /// Refused at `finish`, before the trailer runs.
  #[error("track {}: its span, as the container writes it, ends before zero", .track.get())]
  NegativeSpan {
    /// The track.
    track: TrackIndex,
  },
  /// A time libavformat would hand the container before the earliest it
  /// writes. At its first write libavformat moves every stream's times
  /// later, by the earliest distance before its stream's earliest of the
  /// packet it writes or of one its interleaving holds then
  /// (`handle_avoid_negative_ts`, `mux.c` 636–717 in FFmpeg 9.0.1): taken,
  /// and reported ([`Uncarried::TimesShifted`]). A packet after that write
  /// that the move leaves before the earliest it hands the container as it
  /// is, warning it "failed to avoid negative timestamp" (692–715): FLV
  /// refuses it after taking it (`flvenc.c` 1267–1274), and Matroska writes
  /// it with no cue (`matroskaenc.c` 969–970), its block time a 16-bit count
  /// from its cluster's, which starts no earlier than zero, so that one more
  /// than 32768 ticks before zero wraps (2888, 3146–3163) — and a block
  /// before zero at all FFmpeg's reader reads back with no timestamp
  /// (`matroskadec.c` 4322–4323) — refused.
  ///
  /// In Matroska and WebM the earliest is zero, or an audio track's codec
  /// delay before it (2089–2104), and the time judged a presentation time
  /// (3538–3541) — a decode time where a video track is written in VFW
  /// mode, as JPEG 2000 is (2025–2081); in another container without
  /// `AVFMT_TS_NEGATIVE`, zero, and a decode time. MP4 takes negative times
  /// as they are, and so AVIF, its writer's, after the first write. Where
  /// this muxer does not mirror the move — Matroska beside a video track of
  /// no native id, which libavformat may write in either mode — every time
  /// before the earliest is refused: both the presentation and the decode
  /// time.
  #[error("track {}: {} lies before the earliest time the container writes", .track.get(), .timestamp.pts())]
  BeforeZero {
    /// The track.
    track: TrackIndex,
    /// The time offered — a presentation time, or a decode time.
    timestamp: Timestamp,
  },
  /// FLV: a decode time before that of the first packet FLV wrote, which FLV
  /// keeps as its reference and refuses every later packet before after
  /// taking it (`flvenc.c` 1267–1274 in FFmpeg 9.0.1): a packet of a stream
  /// that held nothing when libavformat's interleaving made its first write
  /// past its 10 s delay (`mux.c` 939–1003). Judged after libavformat's move
  /// of early times, as FLV judges it, the decode times compared in ticks,
  /// every FLV stream's milliseconds (1074).
  #[error("track {}: decoded at {}, before the first packet FLV wrote", .track.get(), .dts.pts())]
  BeforeFirstDts {
    /// The track.
    track: TrackIndex,
    /// The decode time offered.
    dts: Timestamp,
  },
  /// MP4 `mov_text`: a first cue before zero, or, beside another timed
  /// track, a cue that starts before the end MP4 marks the last one with,
  /// where a packet of that track can make MP4 mark the end first (table C″
  /// of the census).
  ///
  /// MP4 writes the empty sample marking a cue's end before any packet, of
  /// any track, whose decode time, counted in its own track's ticks, passes
  /// the cue track's end (`movenc.c` 7646–7653), and then moves a cue
  /// before it — its decode time past the mark, its presentation time
  /// dropped (`check_pkt`, 6917–6923). A track counted in finer ticks than
  /// the cue track's can pass the end in ticks before it does in time; one
  /// at least as coarse can only after it, and libavformat's interleaving
  /// hands such a packet on first only where it was handed over more than
  /// 10 s past the end (`mux.c` 957–1003). Taken otherwise, as MP4 writes
  /// it: the last cue shortened to it ([`Rewrite::Durations`]).
  ///
  /// A first cue before zero MP4 writes, its edit list starting the track
  /// at zero (`mov_write_edts_tag`, 4133–4239); its reader marks a sample
  /// that starts before an edit's start discarded, and counts the samples
  /// after it from the edit's start, so that the cue is dropped and every
  /// later one moved (`mov_fix_index`, `mov.c` 4374–4682).
  #[error("track {}: a cue at {} starts before zero, or before the last one's end where another track can make MP4 mark it first", .track.get(), .pts.pts())]
  CueOrder {
    /// The track.
    track: TrackIndex,
    /// The cue's time.
    pts: Timestamp,
  },
  /// A packet whose bytes the container would refuse after taking it, or
  /// write otherwise than they are ([`PayloadRule`]).
  #[error("track {}: {rule}", .track.get())]
  Payload {
    /// The track.
    track: TrackIndex,
    /// What about its bytes.
    rule: PayloadRule,
  },
  /// A track that took no frame when the muxer finished, whose container
  /// fails its trailer — the whole file — without one: MP4 AC-3 or E-AC-3,
  /// whose configuration (`dac3`, `dec3`) MP4 writes from the first frame
  /// it parsed (`movenc.c` 424–429, 619–623 in FFmpeg 9.0.1), of a track
  /// whose `trak` it writes (R27, Codex R26 [medium]): a file of no
  /// fragments leaves a track of no sample out of its `moov` (5350–5351,
  /// 5430–5433). And (R28, ruled) WAV of a codec but integer PCM, whose
  /// fact chunk counts a track of no packet as `−INT64_MAX` samples,
  /// written cut (`wavenc.c` 364–365, 451–462); not Wave64, whose zeroed
  /// extrema count zero (565–593, 611–616; R29, Codex R28 [high]). Where a check
  /// needs the whole stream it is made at the
  /// first packet that decides it; this one no packet decides, so `finish`
  /// makes it, before the trailer, and names it in its fault
  /// ([`MuxFault::refusal`]).
  #[error("track {} took no frame, without which the container's trailer fails or writes it wrong", .track.get())]
  NoFrame {
    /// The track.
    track: TrackIndex,
  },
  /// What the muxer allocates to write an admitted packet — its report's
  /// lines, the configurations its sample descriptions take, a frame
  /// VP9's filter holds — could not be had (R15, Codex R14 3): every rule
  /// is judged before anything is allocated, and the packet handed back
  /// untouched where its write's allocation fails, nothing written.
  #[error("track {}'s packet could not be given the memory its write needs", .track.get())]
  OutOfMemory {
    /// The track.
    track: TrackIndex,
  },
  /// The MOV family, of no fragments: the `moov` its trailer would write
  /// past the 32 bits its size is written in (`update_size`, `movenc.c`
  /// 155–163; R15, Codex R14 2), by the bound every packet is judged by
  /// ([`PayloadRule::MovieBox`]), checked again before the trailer runs,
  /// which then writes nothing — beside the open's check of the table
  /// before any sample ([`MuxOpenError::MovieBoxTooLarge`]), so that
  /// neither a table of no sample nor any packet after reaches it
  /// unjudged ([`MuxFault::refusal`]).
  #[error("the movie box the trailer would write passes its 32-bit size")]
  MovieBox,
  /// A write, or `finish`, after a write that failed (R20, ruled: the
  /// write-failure poison). A failure libavformat answers at a write — a
  /// packet's, or the interleaving queue's flush with it, the sink's fault
  /// among them — leaves the output failed, as a failed header does: a
  /// muxer's state after it may be unsafe to go on from — R20 found NUT's
  /// key frame index so, a muxer R21 dropped — so no later write reaches
  /// libavformat and no trailer runs:
  /// the failure is answered once, at its write ([`MuxError::Fault`]), and
  /// each write after it is refused by name, its packet handed back
  /// untouched, nothing allocated; `finish` likewise, its trailer never
  /// asked for ([`MuxFault::refusal`]). The muxer frees what libavformat
  /// holds when it is dropped, by `avformat_free_context` and the muxer's
  /// `deinit` (`avformat.c` 148–200) — every admitted muxer's: its
  /// `deinit` frees what its start and its packets allocated, and its
  /// trailer frees only what it made itself (the census, see [the
  /// module](self)).
  #[error("the output failed at an earlier write, which libavformat is not asked to go on from")]
  OutputFailed,
  /// MP4 E-AC-3: the track's last sample, joined from frames of fewer than
  /// six blocks, lasting more than `i32::MAX` ticks of the stream's time
  /// base. MP4 joins such frames into one sample whose duration is the sum
  /// of its packets' (`handle_eac3`, `movenc.c` 597), each of which
  /// `check_pkt` held within `INT_MAX` alone, and its trailer reads the last
  /// sample's duration from that sum and asserts it fits `INT_MAX`
  /// (`get_cluster_duration`, 1248–1256): `av_assert0` ends the process.
  /// A later sample would take the duration from its own decode time, so
  /// no packet decides it: `finish` refuses it, before the trailer, and
  /// names it in its fault ([`MuxFault::refusal`]).
  #[error("track {}'s last sample lasts longer than MP4's trailer reads", .track.get())]
  LastSampleTooLong {
    /// The track.
    track: TrackIndex,
  },
  /// The MOV family: a track's bit rates, as its trailer computes them, past
  /// the fields its sample entry writes them in (R22, the coordinator's
  /// ruling on W21; Codex R21 2 and 3): the average it counts of the
  /// samples written — their bytes by 8 by the timescale, over the track's
  /// duration — past 32 bits, or its product past the 64 it is made in;
  /// else the stated or CPB rate it falls back on; the maximum; the CPB
  /// buffer's eighth (`calculate_mpeg4_bit_rates`, `movenc.c` 703–763 in
  /// FFmpeg 9.0.1; [`BitRateBox`]). FFmpeg writes each cut, success
  /// answered. Only `finish` knows the samples, so it refuses this before
  /// the trailer, which then writes nothing ([`MuxFault::refusal`]). Of
  /// the `btrt` alone, MP4's by default, [`WriteBtrt::Off`] writes none —
  /// the remedy.
  #[error("track {}'s bit rates pass what its {written} writes them in{}", .track.get(), if matches!(.written, BitRateBox::Btrt) { "; WriteBtrt::Off writes no btrt" } else { "" })]
  BitRates {
    /// The track.
    track: TrackIndex,
    /// The box that cuts them: the `esds`'s first, which no option leaves
    /// out.
    written: BitRateBox,
  },
  /// The MOV family: a track's CPB properties shorter than the fields
  /// `calculate_mpeg4_bit_rates` reads of them — the maximum, the average
  /// and the buffer, 32 bytes — which it reads all the same, past the
  /// entry's end (`movenc.c` 721–725 in FFmpeg 9.0.1), where its sample
  /// entry writes a `btrt` or an `esds` (R22, census of the class: a bad
  /// declaration, refused by name). Refused by `finish`, before the
  /// trailer, which then writes nothing ([`MuxFault::refusal`]).
  #[error("track {}'s CPB properties are shorter than the container reads", .track.get())]
  CpbProperties {
    /// The track.
    track: TrackIndex,
  },
}

/// The box of a MOV-family sample entry that writes a track's bit rates
/// ([`FfmpegMuxRefusal::BitRates`]; R22).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BitRateBox {
  /// The `btrt` (`mov_write_btrt_tag`, `movenc.c` 1280–1297 in FFmpeg
  /// 9.0.1): the buffer, the maximum and the average, each in 32 bits —
  /// written where the `write_btrt` option resolves on ([`WriteBtrt`]).
  Btrt,
  /// The `esds`'s decoder configuration (`mov_write_esds_tag`, 765–816):
  /// the buffer in 24 bits, the maximum and the average in 32 — written for
  /// the `mp4a` and `mp4v` tags' codecs and DVD subtitles, whatever the
  /// option.
  Esds,
}

impl fmt::Display for BitRateBox {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.write_str(match self {
      Self::Btrt => "btrt",
      Self::Esds => "esds",
    })
  }
}

/// What about a packet's bytes [`FfmpegMuxRefusal::Payload`] refuses — each
/// a rule of the muxer's in FFmpeg 9.0.1.
///
/// Marked `#[non_exhaustive]`: a rule a later release learns of joins as a
/// variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PayloadRule {
  /// No bytes: MP4 drops an empty packet (`movenc.c` 7431–7441), Matroska
  /// and WebM an empty audio packet (`matroskaenc.c` 3266–3268), and, with
  /// the automatic filters on, Matroska's PGS filter an empty PGS packet
  /// (`pgs_frame_merge.c` 87–90); the raw streams' writers and WAV's
  /// write it as nothing, ADTS's and FLAC's none of it, IVF its frame
  /// header alone, which FFmpeg's reader drops, and MPEG-TS a PES packet of no
  /// payload (table H). Not a
  /// configuration's packet, of no
  /// payload, whose new extradata the container takes first — MP4's MPEG-4
  /// ALS, AAC, AV1 and FLAC's (7412–7428), Matroska's AAC and FLAC's
  /// (3065–3097): taken, of no sample.
  #[error("the packet is empty, and the container drops it")]
  Empty,
  /// MPEG-TS: an AAC or Opus packet of fewer than the two bytes MPEG-TS
  /// reads its sync word of, refused after taking it
  /// (`mpegts_write_packet_internal`, `mpegtsenc.c` 1971–1975, 2072–2075).
  #[error("the packet is shorter than the container reads")]
  TooShort,
  /// AVIF: a sample that would take the track's samples past the dynamic
  /// buffer they are written into — `INT_MAX` bytes, past which the buffer
  /// refuses the write and the sample tables count bytes the file lacks
  /// (`mov_write_single_packet`, `movenc.c` 6961–6981; `dyn_buf_write`,
  /// `aviobuf.c` 1281–1311). AVIF holds every sample until its trailer.
  #[error("the sample would take what the container holds of the track past its buffer")]
  FragmentSize,
  /// AAC framed in an ADTS header on a track whose configuration is
  /// stated, into MP4 or Matroska, which take raw AAC, where no automatic
  /// filter converts it: MP4 refuses the first such packet after taking it
  /// and writes the rest with their headers inside (`movenc.c` 7076–7086),
  /// and Matroska writes them as they come into a track that declares raw
  /// AAC. The filter is inserted at the track's first packet where that
  /// packet is ADTS, whatever the configuration (`movenc.c` 9143–9145;
  /// `matroskaenc.c` 3635–3637), and then converts every ADTS packet: so
  /// this is refused with the filters off, and after a raw first packet.
  /// FLV refuses an ADTS packet no filter converts after taking it, and
  /// writes the rest with their headers in (`flvenc.c` 1331–1337); WAV and
  /// Wave64, inserting no filter, write it as it comes into a
  /// stream whose format declares raw AAC by its configuration
  /// (`ff_put_wav_header`, `riffenc.c` 193–223) — every packet of a
  /// configured track is refused so.
  #[error("the packet is AAC in an ADTS header, and the track takes raw AAC")]
  AdtsHeader,
  /// MP4 and Matroska AAC with no configuration, the automatic filters
  /// on: a packet that is not one ADTS frame the filter converts whole —
  /// its sync word, a sample rate the table names, a frame length of at
  /// least its header and the packet's own, no CRC over several raw data
  /// blocks, bytes after the header and its CRC and, on the track's first
  /// frame, a channel configuration, or a program config element opening
  /// its payload whole with bytes after it. The filter refuses any other
  /// after taking it (`aac_adtstoasc.c` 39–128; `adts_header.c` 30–74),
  /// or, of a packet longer than its frame, strips the first header alone
  /// (70–73), or, of a program config element running past its payload,
  /// writes the packet at a negative size (94–95).
  ///
  /// In another container whose first packet inserts the filter — FLV,
  /// LATM (table B) — a packet the filter refuses after
  /// taking it, one whose program config element runs past its payload,
  /// which it would put out at a negative size, and, on a configured
  /// track, the ADTS packet that inserts it where libavcodec does not parse
  /// the configuration, which fails the filter's start
  /// (`aac_adtstoasc.c` 130–144).
  #[error("the packet is not one ADTS frame the automatic filter converts whole")]
  AdtsFrame,
  /// AAC into ADTS: a frame whose header would count more bytes than the
  /// 13 bits of its frame length hold — 8191, the header's seven and, on
  /// the first, the program config element's among them. The writer checks
  /// the length against 16383, refusing past it after taking the packet,
  /// and below it writes the length cut into the field, its top bit over
  /// the copyright bits before it (`adts_write_frame_header`, `adtsenc.c`
  /// 116–152).
  #[error("the frame is longer than ADTS's 13-bit frame length counts")]
  AdtsFrameLength,
  /// A raw stream's first packet that carries none of the configuration
  /// the track states: a raw stream holds only what its packets hold
  /// (`ff_raw_write_packet`, `rawenc.c` 31–35), so it would read back
  /// without it, undecodable. H.264's and HEVC's sequence parameter set,
  /// AV1's sequence header OBU, in the packet — but where the filter the
  /// first packet inserts writes H.264's and HEVC's parameter sets (table
  /// B).
  #[error(
    "the stream's first packet carries none of the configuration the container does not write"
  )]
  InBandConfiguration,
  /// H.264 or HEVC into a raw stream: a packet not opening on a start code
  /// where no filter converts it — the first packet decided against the
  /// filter, or the automatic filters are off — written as it is,
  /// length-prefixed, into an Annex B stream (`ff_raw_write_packet`,
  /// `rawenc.c` 31–35; `h264_check_bitstream`, 386–393).
  #[error("the packet does not open on a start code, and no filter converts it")]
  StartCode,
  /// FLV: a tag whose data would pass the 24 bits its header counts — the
  /// packet as FLV writes it, H.264's, MPEG-4's, HEVC's and VVC's Annex B
  /// rewritten as length prefixes, and the codec's flags before it —
  /// refused after taking the packet (`flv_write_packet`, `flvenc.c`
  /// 1229–1252, 1314–1330, 1346–1352).
  #[error("the tag would pass the 24 bits FLV counts its size in")]
  TagSize,
  /// A track that states no configuration, whose first packet brings
  /// none, into a container that writes the track's configuration only from
  /// its own or from what a packet brings: FLV AAC's, with neither an ADTS
  /// header for the automatic filter to make one of nor new extradata,
  /// which FLV writes behind an empty sequence header, unreadable
  /// (`flv_write_codec_header`, `flvenc.c` 807–860; `flv_write_packet`,
  /// 1252–1263); and the tracks MP4 and Matroska take their first packet's
  /// new extradata as the configuration of (R9: the coordinator's ruling
  /// 4a) — MP4's AAC, AV1, FLAC and MPEG-4 ALS, which MP4 writes its sample
  /// description of at the trailer (`movenc.c` 7412–7428), Matroska's AAC
  /// and Matroska's and WebM's AV1, whose CodecPrivate their header
  /// reserved room for (`matroskaenc.c` 3065–3082, 3098–3115; R10, L4) —
  /// whose first packet, of no such side data, nor an ADTS header AAC's
  /// filter converts, leaves MP4 writing raw AAC of no configuration and an
  /// empty `av1C`, `dfLa` or `esds`, and Matroska refusing the packet after
  /// taking it (3083–3087, 3108–3109).
  #[error("the track states no configuration, and its first packet brings none")]
  ConfigurationAbsent,
  /// WAV: a packet after which the file would pass the 4 GiB its RIFF
  /// header counts in 32 bits. WAV writes no RF64 header unless asked
  /// (its `rf64` option, `never` by default), and past that size leaves
  /// the RIFF and data sizes at their placeholders, `0xFFFFFFFF`, logging
  /// that the file will be broken (`wav_write_trailer`, `wavenc.c`
  /// 418–495; `ff_start_tag`, `riffenc.c` 31–36): FFmpeg's own reader,
  /// warned, reads on to the end (`wavdec.c` 452–471), and a reader that
  /// takes the sizes as written stops at 4 GiB. And of every codec tag but
  /// integer PCM's, a packet after which the fact chunk's count of samples
  /// would pass its 32 bits: the presentation span, the earliest time to
  /// the latest, with the last packet's duration as libavformat hands it
  /// — which the trailer writes cut (`wav_write_packet`, 409–420;
  /// `wav_write_trailer`, 448–462), and FFmpeg's reader takes as the
  /// stream's length: the span alone at the packet that takes it past, and
  /// with the last packet's duration at `finish`, before the trailer runs,
  /// as [`FfmpegMuxRefusal::Payload`] (R22, the census of exactness).
  #[error("the packet would take the file past what its header's 32-bit fields count")]
  FileSize,
  /// IVF (R21, census R20-5; a length that wraps is refused): a packet
  /// after which the file's frames, an `unsigned` raised at each packet and
  /// written at its trailer in its header's 32 bits, would wrap — its
  /// reader taking them as the stream's frames and its length
  /// (`ivf_write_packet`, `ivf_write_trailer`, `ivfenc.c` 84, 100;
  /// `ivfdec.c` 57–65).
  #[error(
    "the packet would take a count the container keeps of its frames past what it counts it in"
  )]
  FrameCount,
  /// MPEG-TS: a packet whose PES payload MPEG-TS would sum past an `int`
  /// (R20, r2: a length that wraps is refused, under the budget the caller
  /// raises, [`PacketLimits`]): the bytes it writes of the packet — an
  /// H.264, HEVC or VVC picture behind the access unit delimiter it adds
  /// where the picture carries none, and an IDR picture behind the
  /// configuration where it carries no parameter set (`h26x_prefix_aud`,
  /// `mpegtsenc.c` 1851–1864; 1907–2070); Opus behind its control header,
  /// a byte for each 255 of the packet (2071–2140) — each summed in an
  /// `int`, past it undefined; an audio track's payload held from its last
  /// packet and the packet, summed before the held one is written (2205);
  /// and the PES packet's length, the payload, its header's PTS and DTS
  /// and three bytes, an `int` (1669–1678): an audio packet's written
  /// wrapped past it, a video packet's written as zero whatever its sum —
  /// MPEG-TS omits a video packet's length by default (2388–2389) — its
  /// sum undefined all the same. Each counted exactly, Opus's start trim
  /// among them — a padding whose count wraps refused at open
  /// ([`MuxOpenError::InitialPaddingTooLong`]; R20, part 2b-i).
  #[error("MPEG-TS would sum the packet's PES payload past an int")]
  PesSize,
  /// The MOV family, of no fragments: a constant-size audio track's packet
  /// — PCM's — after which the track's samples, which MP4 counts by its
  /// bytes and sums in an `int` into its sample-size table, would pass
  /// `INT_MAX`, a signed overflow, its sample table's one run of them
  /// counted in 32 bits (`mov_write_stsz_tag`, `movenc.c` 228–241;
  /// `ff_mov_write_packet`, 7002–7003, 7372; `mov_write_stts_tag`,
  /// 3241–3256): 12.4 hours at 48 kHz (R11, Q869 L7).
  #[error("the packet would take the track's samples past what MP4 counts them in")]
  SampleCount,
  /// The MOV family: a packet whose sample would take the track's table of
  /// samples past what movenc's array of its entries holds
  /// ([`MOV_SAMPLES_MAX`]: 29 826 048 entries of 72 bytes), which it grows
  /// 1024 entries at a time through an allocation libavutil refuses past
  /// `INT_MAX` bytes — after writing the packet's bytes, so that the file
  /// holds bytes no sample counts, and the muxer's write fails
  /// (`ff_mov_write_packet`, `movenc.c` 7228–7244). Each sample MP4 writes
  /// takes an entry: a packet's, each its automatic filter puts out, an
  /// E-AC-3 sample of the frames joined, a `mov_text` cue and the empty
  /// sample before it, a cue track keeping room for the one MP4's trailer
  /// writes at the last cue's end (9025–9031) — and, before a first cue at
  /// zero, for one another track's packet may make there first, stricter
  /// by that one at most. Within
  /// it, no sample table and no box of one track passes the 32 bits movenc
  /// counts their sizes in (R12; table C′′′ of the census).
  #[error("the packet's sample would take the track's sample table past what MP4 holds")]
  SampleTable,
  /// The MOV family: a packet whose new extradata would make the
  /// track's 1025th sample description. movenc makes a description of each
  /// configuration a packet brings that none of the track's holds, byte for
  /// byte (`ff_mov_write_packet`, `movenc.c` 7044–7074), and FFmpeg's
  /// reader refuses more than 1024 with the whole file (`mov_read_stsd`,
  /// `mov.c` 3338; `mov_read_header`, 11290–11295). Counted as movenc makes
  /// them: the stream's configuration the first, copied at its header
  /// (8745–8765); MPEG-4 ALS's, AAC's, AV1's and FLAC's rewritten in place
  /// by a configuration's packet, or by a packet's where it holds none
  /// (7412–7429); VP9's of no configuration its first sample (7024–7041)
  /// (R13, Codex R12 1 and the ruled letter).
  #[error("the packet's configuration would be the track's 1025th sample description")]
  SampleDescriptions,
  /// The MOV family, of no fragments: a packet after which the `moov` its
  /// trailer writes could pass the 32 bits `update_size` writes its size in
  /// (`movenc.c` 155–163), cut, the file unreadable — judged by an upper
  /// bound, as ruled (R14, Codex R12 2): each track's per-sample tables at
  /// their worst for the samples so far and two its trailer may add — a
  /// chunk a sample, its offset in 64 bits and its own `stsc` entry, a
  /// time-to-sample, composition offset, sync and dependency entry a sample
  /// — its sample descriptions each bounded by its configuration, the
  /// chapter track's tables, and every other box of the `moov` by what the
  /// open knows — covers, chapters, `pssh` boxes — with slacks derived from
  /// movenc's source (the bound's table in the census). Where the chunks a
  /// track's samples make rest on libavformat's interleaving, which this
  /// release does not mirror, the bound refuses a file FFmpeg could have
  /// written, and only past it; Q870's exact mirror is booked to replace
  /// it.
  #[error("the packet could take the moov the trailer writes past its 32-bit size")]
  MovieBox,
  /// MP4's APV: a packet whose frame brings a 256th frame information of
  /// its PBU type to the track's `apvC`, which MP4 makes of its parse of
  /// every packet and counts them in 8 bits (`apv_add_frameinfo`, `apv.c`
  /// 233–250; `ff_isom_parse_apvc`, 253–318): the parse fails there, its
  /// answer ignored (`movenc.c` 7199), the record written without the
  /// frame's information (R11, ruling 2).
  #[error("the packet's frame would be one too many for the APV configuration record")]
  ApvFrameInfo,
  /// The MOV family's Opus: a packet whose sample's roll distance — the
  /// samples before it whose durations reach its 80 ms of preroll, 3 840
  /// ticks at 48 kHz — passes 32, where movenc writes no roll group of the
  /// track at all, its answer dropped (`mov_preroll_write_stbl_atoms`,
  /// `movenc.c` 3330–3351; 3436): seeking then decodes the track with no
  /// preroll (R2, the coordinator's ruling on the write audit's F4). The
  /// distance is counted as movenc counts it, of each sample's duration —
  /// the next one's decode time less its own — so that a timeline of a
  /// distance of exactly 32, 2.5 ms packets, is taken.
  #[error("the packet's sample would need more than 32 samples of preroll")]
  RollDistance,
  /// MP4 PCM: not a whole number of frames — channels times bytes per
  /// sample. MP4 refuses a packet holding none after taking it, and counts
  /// only the whole frames of another, losing the rest (`movenc.c`
  /// 6999–7009, 8538–8560).
  #[error("the packet is not a whole number of the codec's frames")]
  PartialSample,
  /// AV1 whose OBUs do not parse: MP4 writes a sample of a negative size,
  /// and Matroska refuses the packet after taking it (`av1.c` 33–81, over
  /// libavcodec's `parse_obu_header`, `av1_parse.h` 92–134); FLV's
  /// `extract_extradata` refuses it (`ff_av1_packet_split`, `av1_parse.c`
  /// 56–97; R9: ruling 4c).
  #[error("the packet's OBUs do not parse")]
  Obus,
  /// H.264, HEVC or VVC on an FLV track of no configuration, under its
  /// `extract_extradata`: of no unit the filter splits off — no start code
  /// with a byte after it, or every unit's header one it refuses — or of a
  /// unit of more bits than its reader takes, the filter refuses the
  /// packet and libavformat drops it (`ff_h2645_packet_split`,
  /// `h2645_parse.c` 527–667; `mux.c` 1132–1140; R10).
  #[error("the packet holds no NAL unit FLV's filter splits off")]
  NalUnits,
  /// H.264, HEVC, VVC or AV1 on an FLV track of no configuration, under its
  /// `extract_extradata`: a packet whose split would ask libavutil for more
  /// than it allocates (R20, part 2b-i: a length that wraps is refused,
  /// and never a misreport) — the list of its units, a slot each, the next
  /// asked for before the first unit and before each one after a kept one,
  /// refused at `INT_MAX` over a slot's bytes: H.264's, HEVC's and VVC's
  /// `H2645NAL`, 24 403 223 slots of 88 bytes (`ff_h2645_packet_split`,
  /// `h2645_parse.c` 590–610), AV1's `AV1OBU`, 44 739 242 of 48
  /// (`ff_av1_packet_split`, `av1_parse.c` 67–80), each of the target's C
  /// layout; and a unit's emulation prevention positions, `int`s, at first
  /// `min(1024, b / 3 + 1)` of the `b` bytes left from the unit that asks
  /// for the slot, doubled as they are outrun, refused past `INT_MAX` bytes
  /// (`ff_h2645_extract_rbsp`, 113–125). The filter's failure, of memory,
  /// libavformat returns (`mux.c` 1132–1140), the write failed by a size
  /// alone — judged before FLV's tag and configuration, as libavformat runs
  /// the filter before FLV meets the packet (its times, as every
  /// container's, judged first), though a packet that reaches either list
  /// is past the 24 bits of FLV's tag ([`PayloadRule::TagSize`]) too. The
  /// lists are judged exactly — their slots outlive the packet, but no
  /// packet passes a list's limit unless it asks for a slot past it — and
  /// the positions as a fresh filter's: at `2^28` a unit, stricter than
  /// FFmpeg only where an earlier packet's unit, near that packet's end,
  /// made the unit's slot at a size not a power of two.
  #[error("the packet's units would pass what FLV's filter allocates to split them")]
  SplitSize,
  /// Matroska WavPack whose blocks do not parse whole: Matroska refuses
  /// the packet after taking it, and drops bytes left over after the last
  /// whole block (`matroskaenc.c` 2775–2816; `wv.c` 30–53).
  #[error("the packet's WavPack blocks do not parse whole")]
  WavPackBlocks,
  /// MP4: skip-samples side data that would shorten the packet below
  /// nothing, which MP4 refuses after taking it (`movenc.c` 7311–7320) —
  /// against the duration libavformat hands it, the packet's own or its
  /// guess (R23, Codex R22's class); a joined E-AC-3 sample's, its first
  /// packet's, against the duration of the packet that completes it,
  /// refused there (table C″ of the census).
  #[error("the packet's skip-samples side data leaves less than nothing")]
  SkipSamples,
  /// Matroska FLAC: new STREAMINFO side data of another length than the
  /// track's, which Matroska refuses after taking the packet
  /// (`matroskaenc.c` 3085–3093).
  #[error("the packet's new FLAC STREAMINFO is not the length of the track's")]
  FlacStreamInfo,
  /// Matroska ProRes not opening on its frame's atom — its size, the
  /// packet's, and `icpf` — or holding a second one where the first ends:
  /// Matroska drops a packet's first 8 bytes (`matroskaenc.c` 3584–3587,
  /// 695–696), and its reader puts an atom back only where none follows
  /// (`matroskadec.c` 3870–3889, 4176–4178), so such a packet reads back
  /// otherwise than it was written.
  #[error("the ProRes packet does not open on its own frame atom")]
  ProResAtom,
  /// Matroska and WebM WebVTT: a cue whose text ends in a line break, or
  /// whose identifier or settings hold one or are given empty. They are
  /// written on lines of their own (`webm_reformat_vtt`, `matroskaenc.c`
  /// 2828–2855) and read back by line, the text's last line breaks dropped
  /// and an empty identifier or settings not given (`matroska_parse_webvtt`,
  /// `matroskadec.c` 3890–3990).
  #[error("the WebVTT cue does not read back from its lines as itself")]
  WebVttCue,
  /// MP4 AC-3 and E-AC-3: a packet whose first frame's header libavcodec's
  /// parser refuses (`ff_ac3_parse_header`, `ac3_parser.c` 288–395 in
  /// FFmpeg 9.0.1). MP4 drops it at the stream's start and refuses it,
  /// after taking it, later (`handle_eac3`, `movenc.c` 481–493).
  #[error("the packet's AC-3 frame header does not parse")]
  Ac3Header,
  /// MP4 E-AC-3: a track's first packet whose frames after its first are
  /// not dependent frames that tile it, which MP4 refuses after taking it
  /// (`movenc.c` 551–575).
  #[error("the packet's E-AC-3 frames after the first are not dependent frames that tile it")]
  Ac3Substreams,
  /// MP4 E-AC-3: a frame whose blocks would take the sample MP4 is making
  /// of frames of fewer than six blocks past six, which MP4 refuses after
  /// taking it (`movenc.c` 577–585).
  #[error("the packet's E-AC-3 blocks run past a sample of six")]
  Ac3Blocks,
  /// MP4 E-AC-3: a frame of fewer than six blocks whose bytes would take
  /// the sample MP4 joins such frames into past the largest packet
  /// `av_grow_packet` grows — `INT_MAX` less the padding — which refuses it
  /// after taking the frame (`handle_eac3`, `movenc.c` 592–595;
  /// `libavcodec/packet.c` 121–127; table C″ of the census).
  #[error("the E-AC-3 frames MP4 would join into one sample are larger than a packet holds")]
  Ac3SampleSize,
  /// MP4 AC-3: the track's first frame — the one MP4 writes the track's
  /// `dac3` from — of a bit stream id past 8, which `dac3` does not define
  /// and MP4's trailer refuses, failing the whole file (`mov_write_ac3_tag`,
  /// `movenc.c` 431–437; `handle_eac3` keeps the first frame's id, 536–548).
  /// Refused at the first packet, which decides it.
  #[error("the AC-3 frame's bit stream id is past 8, which MP4's dac3 does not define")]
  Ac3BitStreamId,
  /// New extradata the container would write as a configuration it then
  /// refuses, or one that changes how it writes the packets after it
  /// (table C of the census): MP4 Opus's not an OpusHead its `dOps` writer
  /// takes (`movenc.c` 877–910) — MP4 makes a sample description of new
  /// extradata, its writer's at the trailer (7044–7074); MP4 H.264, HEVC,
  /// VVC or LCEVC new extradata of the other form than the track's — Annex
  /// B or not — which turns the length-prefix rewrite on or off for the
  /// packets after it (7087–7158); MP4 and FLV AV1's one
  /// `ff_isom_write_av1c` fails on, which both writers ignore, the `av1C`
  /// or the sequence header left empty (`movenc.c` 1573–1582; `flvenc.c`
  /// 892–893, 1250–1263) — FLV's the caller's, or the one
  /// `extract_extradata` makes of the unit's sequence headers, which
  /// replaces it (R9: ruling 4c); Matroska AAC's not an AudioSpecificConfig
  /// libavcodec parses, or larger than the space Matroska's header reserved
  /// for the track's configuration (`mkv_check_new_extra_data`,
  /// `matroskaenc.c` 3065–3082; `mkv_update_codecprivate`, 1334–1365) —
  /// the caller's, or the one AAC's filter makes of the first frame it
  /// converts — each refused after taking the packet; and any Matroska AAC
  /// configuration where the header reserved no output sampling frequency,
  /// which the update writes over the elements after the sampling
  /// frequency, corrupting the track entry (3076–3081, 2129–2135). And FLV
  /// AV1's that `extract_extradata` makes of a unit's sequence header and
  /// global metadata OBUs, which FLV writes as a new sequence header, before
  /// it judges the packet's own tag, past the 24 bits its size is written
  /// in, cut (`flvenc.c` 1250–1263, 807–914, 1346) — its extended header,
  /// the `av1C`'s four bytes and those OBUs, four bytes more than the tag
  /// holds of them (R20, part 2b-i, item 4: S6's bound at the packet; the
  /// census's S14 for why no other codec's reaches it).
  #[error(
    "the packet's new extradata is a configuration the container would refuse or write otherwise"
  )]
  NewExtradata,
  /// VP9, the automatic filters on: a packet the superframe filter would
  /// refuse after taking it — an empty one, or a superframe, while it
  /// holds hidden frames (`vp9_superframe.c` 111–118, 143–147) — or a
  /// seventh hidden frame in a row, which the filter would hold only to
  /// refuse every packet after it (151–161) and drop all seven when the
  /// stream ends (198–207).
  #[error("the VP9 packet cannot follow the hidden frames the automatic filter holds")]
  Superframe,
  /// Matroska PGS, the automatic filters on: segments the filter would
  /// write marked corrupt — a display set it completes with no
  /// presentation segment, or segments that do not parse
  /// (`pgs_frame_merge.c` 59–68, 93–130).
  #[error("the PGS segments do not make a display set the automatic filter writes whole")]
  PgsSegments,
  /// Matroska and WebM video: HDR10+ side data
  /// (`AV_PKT_DATA_DYNAMIC_HDR10_PLUS`) that is not an `AVDynamicHDRPlus`
  /// the writer serializes whole and the reader reads back as itself. The
  /// writer casts the entry's bytes to the struct without asking their
  /// size, and libavutil's serializer trusts every count and divides by
  /// every denominator (`matroskaenc.c` 2947–2969;
  /// `hdr_dynamic_metadata.c` 237–395): an entry of another size than the
  /// linked libavutil's struct, a count past its array, a zero
  /// denominator, a value its bits cannot hold — each rule in
  /// [`mediaio_ffmpeg::hdr_metadata::check_hdr10_plus`], table A of the
  /// census (see [the module](self)).
  #[error("the packet's HDR10+ side data is not a struct Matroska writes whole and reads back")]
  DynamicHdrPlus,
  /// Matroska and WebM video: SMPTE ST 2094 application 5 side data
  /// (`AV_PKT_DATA_DYNAMIC_HDR_SMPTE_2094_APP5`) that is not an
  /// `AVDynamicHDRSmpte2094App5` the writer serializes whole and the reader
  /// reads back as itself (`matroskaenc.c` 2970–2990;
  /// `hdr_dynamic_metadata.c` 563–706) — each rule in
  /// [`mediaio_ffmpeg::hdr_metadata::check_smpte2094_app5`].
  #[error(
    "the packet's SMPTE 2094 APP5 side data is not a struct Matroska writes whole and reads back"
  )]
  DynamicHdrApp5,
  /// VP9, wherever the superframe filter is inserted (table B): a frame
  /// whose superframe — with the hidden frames the filter holds — would pass
  /// the largest packet libavcodec allocates. The filter sums the frames'
  /// sizes in 32 bits and copies them into what it allocated by that sum
  /// (`merge_superframe`, `vp9_superframe.c` 52–98): past 4 GiB the sum
  /// wraps and the copy runs past the allocation, and below it
  /// `av_new_packet` refuses the superframe after the frames were taken.
  /// Refused at the frame that decides it: a hidden frame no frame shown
  /// after it could join within the bound, or the frame shown that would
  /// pass it.
  #[error("the VP9 superframe the automatic filter would join is larger than a packet holds")]
  SuperframeSize,
  /// Matroska PGS, the automatic filters on: segments whose display set,
  /// with what the filter holds of it, would pass the largest packet
  /// `av_grow_packet` makes, which refuses it after the segments were
  /// taken (`pgs_frame_merge.c` 137–140; `libavcodec/packet.c` 121–127) —
  /// or would leave it no room for its end segment, so that no packet after
  /// could complete it.
  #[error("the PGS display set the automatic filter would join is larger than a packet holds")]
  DisplaySetSize,
  /// MP4, Matroska and WebM, a track whose packets are rewritten from
  /// Annex B to length prefixes ([`Rewrite::LengthPrefixed`]): a packet
  /// whose rewritten size — each unit behind a 4-byte length, counted
  /// exactly — would pass what the rewriter counts in its `int`
  /// (`nal_parse_units`, `nal.c` 74–111); MP4's HEVC under `hvc1`, whose
  /// rewrite a dynamic buffer holds first, one that buffer would cut where
  /// the cut takes a unit its walk keeps, not a parameter set
  /// (`ff_hevc_annexb2mp4`, `hevc.c` 1203–1250; `aviobuf.c` 1281–1311;
  /// R22, the census of exactness).
  #[error("the packet, rewritten with length prefixes, is larger than the rewriter counts")]
  RewrittenSize,
  /// The MOV family, of a track whose packets this muxer rewrites from
  /// Annex B to length prefixes ([`Rewrite::LengthPrefixed`];
  /// [`OwnRecords`]): a packet of bytes that holds no unit — no start code
  /// a unit follows, or no unit MP4's `hvc1` keeps, a packet of parameter
  /// sets alone. Rewritten, it is a packet of no bytes, which movenc drops
  /// before it makes a sample of it (`mov_write_single_packet`, `movenc.c`
  /// 7433–7443), where its own rewrite, made after that, wrote a sample of
  /// none (`ff_mov_write_packet`, 7083–7160): the file would hold a sample
  /// fewer. FLV and Matroska write a tag or a block of no bytes of either,
  /// and take the packet.
  ///
  /// A caller whose encoder puts out its parameter sets as a packet of
  /// their own — refused so under `hvc1` alone, whose samples hold none,
  /// movenc's walk dropping them — drops that packet where they are the
  /// track's configuration already, which its record holds, and brings new
  /// ones as the next packet's new extradata, of which a sample description
  /// is made (L250).
  #[error("the packet holds no NAL unit the track's samples keep")]
  NoUnit,
  /// Matroska and WebM: a packet whose block — its payload as written and
  /// the side data written with it, or each block its track's filter puts
  /// out with it, VP9's superframe and PGS's display set, and what the
  /// filter holds at the least it can come to — is larger than a cluster's
  /// buffer takes beside the block before it (`MATROSKA_BLOCK_BYTES_MAX`;
  /// table B of the census): the buffer refuses the write after the
  /// filter took the packets, and the cluster is written cut.
  #[error("the packet is larger than a Matroska cluster holds")]
  ClusterSize,
  /// MP4 TTML from libavcodec's TTML encoder: a paragraph that would take
  /// the document MP4 joins the track's paragraphs into at the trailer
  /// ([`Rewrite::ParagraphsJoined`]) past the largest packet libavcodec
  /// allocates, which the trailer refuses (`movenc_ttml.c` 236–317).
  /// Refused at the paragraph that would pass it.
  #[error("the TTML paragraph would take the document MP4 joins past what a packet holds")]
  DocumentSize,
  /// Two side-data entries of one kind. libavcodec keeps one entry a kind:
  /// a later one's bytes replace the earlier one's in its place
  /// (`av_packet_add_side_data`, `libavcodec/packet.c` 197–227 in FFmpeg
  /// 9.0.1), so the earlier would be dropped unsaid. Refused in every
  /// container.
  #[error("the packet carries two side-data entries of one kind")]
  SideDataRepeated,
  /// A packet marked `AV_PKT_FLAG_TRUSTED`, whose payload libavcodec may
  /// follow pointers out of: no packet so marked is built into FFmpeg
  /// ([`mediaio_ffmpeg::TrustedPayload`]; the base's one judgment of what
  /// a packet alone decides, `mediaio_ffmpeg::boundary::check_packet_build`).
  #[error("the packet is marked trusted, which no packet into FFmpeg may be")]
  Trusted,
  /// A payload past the muxer's [`PacketLimits`], or past the largest
  /// packet libavcodec allocates (`packet_alloc`, `libavcodec/packet.c`
  /// 83–95 in FFmpeg 9.0.1), which the packet's builder refuses.
  #[error("the packet's payload is larger than the muxer's limits or than a packet holds")]
  PayloadTooLarge,
  /// Side data past the caps the read side keeps — 64 entries, 256 KiB in
  /// all — which the packet's builder refuses.
  #[error("the packet's side data passes the 64 entries or 256 KiB a packet carries")]
  SideDataBudget,
  /// A side-data kind the linked libavcodec does not name, which the
  /// packet's builder refuses rather than hand C a kind nothing downstream
  /// reads.
  #[error("the packet carries side data of a kind the linked libavcodec does not name")]
  SideDataUnnamed,
}

/// Why a muxer did not open. Nothing was written.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum MuxOpenError {
  /// libavformat has no muxer by that name.
  #[error("libavformat has no muxer named {name:?}")]
  UnknownContainer {
    /// The name.
    name: ContainerName,
  },
  /// A muxer this release does not write: libavformat resolved the name to
  /// a muxer whose header, packet path and trailer this release has not
  /// accounted for, by mechanism, from FFmpeg 9.0.1's source, or to one the
  /// owner does not keep — the formats R21 dropped among them (table H of
  /// the census, see [the module](self)). Refused by the name of the muxer
  /// libavformat resolved, before any stream is added, so nothing is
  /// written.
  #[error("the {name} muxer is not supported")]
  ContainerNotSupported {
    /// The name of the muxer libavformat resolved — `image2pipe`, `srt`,
    /// `avi`.
    name: ContainerName,
  },
  /// A muxer this release has audited and withholds until the project's
  /// own writer for the format lands: its FFmpeg writer can corrupt memory
  /// where an allocation fails — undefined behaviour, which no ruling
  /// admits (the census's memory-fault rows, see [the module](self); R21,
  /// the owner's ruling on letter 1) — or the owner keeps the format for
  /// that writer (R22). Refused by the name of the muxer libavformat
  /// resolved, and the reason ([`Withheld`]), before any stream is added,
  /// so nothing is written.
  #[error("the {name} muxer is withheld: {reason}")]
  ContainerWithheld {
    /// The name of the muxer libavformat resolved — `ogg`, `opus`, `mp2`.
    name: ContainerName,
    /// Why, and until when.
    reason: Withheld,
  },
  /// A video track whose width or height the container writes in fewer
  /// bits than it takes: IVF's header holds each in 16 (`ivf_write_header`,
  /// `ivfenc.c` 65–66), which a reader takes back as written; or the MOV
  /// family's past 65535, which its start refuses (`mov_init`, `movenc.c`
  /// 8494–8497), and MOV's past 32767 of a video whose aspect ratio is
  /// stated and not 1, its track aperture's widths and height shifted left
  /// 16 in an `int` (`mov_write_tapt_tag`, 4098–4126; R11, Q869 L6); or
  /// MP4's and FLV's VP9 of a level the ticket leaves unknown, whose
  /// configuration record finds one of the width times the height in an
  /// `int`, past `INT_MAX` a signed overflow (`get_vp9_level`, `vpcc.c`
  /// 77–122; R19, by the class). And (R21, census R20-5) Matroska's JPEG
  /// 2000, whose bitmap header counts its picture's bytes — its width by
  /// its height by its bits a sample — in an `int`, a signed overflow past
  /// it (`matroskaenc.c` 2025–2030, 1258–1270; `ff_put_bmp_header`,
  /// `riffenc.c` 265); and the MOV family's display
  /// width outside MOV and AVIF, the width by the aspect ratio in 16.16,
  /// which past 32 bits FFmpeg writes as the width alone, the aspect ratio
  /// as displayed lost (`mov_write_tkhd_tag`, `movenc.c` 4066–4085).
  #[error("track {}'s dimensions do not fit the container's header", .track.get())]
  Dimensions {
    /// The track.
    track: TrackIndex,
  },
  /// The muxer writes no byte stream of its own, so it cannot write into
  /// a sink.
  #[error("the {name:?} muxer writes no byte stream")]
  NoByteStream {
    /// The name.
    name: ContainerName,
  },
  /// A track the demuxer could not classify; there is no stream kind to
  /// write it as.
  #[error("track {} is of no kind a muxer can write", .track.get())]
  UnknownTrackKind {
    /// The track.
    track: TrackIndex,
  },
  /// The track's ticket names another codec than its description.
  #[error("track {}'s codec parameters are for another codec", .track.get())]
  TicketMismatch {
    /// The track.
    track: TrackIndex,
  },
  /// A track whose kind is not its parameters' media type, or not its
  /// codec's — a video track over an audio stream's parameters. Its stream
  /// would be made of the ticket's media type ([`StreamMedia::Timed`]),
  /// and its packets judged by the track's kind, so it is refused before
  /// any stream is added (table D of the census, see [the module](self)).
  /// An attachment is the exception: its road makes its stream's media
  /// type itself.
  #[error("track {}'s kind is not its parameters' media type", .track.get())]
  MediaTypeMismatch {
    /// The track.
    track: TrackIndex,
  },
  /// A codec the muxer says it cannot store (`avformat_query_codec`), or
  /// one whose header it refuses though the query admits it: TrueHD in
  /// MP4, experimental there (`mov_init`, `movenc.c` 8580–8587 in FFmpeg
  /// 9.0.1), and ATRAC3, Cook, RealAudio 2.0, SIPR and RealVideo 1.0, 2.0
  /// and 3.0 in Matroska, which it does not yet write (`mkv_init`,
  /// `matroskaenc.c` 3518–3530), and MPEG-4 Part 2 and H.263 in FLV, which
  /// its start refuses at the normal compliance (`flv_init`, `flvenc.c`
  /// 1017–1028; R11, ruling 4). Of table H, a codec the container's start
  /// or its reader takes not.
  #[error("the container cannot store track {}'s codec {codec:?}", .track.get())]
  CodecNotCarried {
    /// The track.
    track: TrackIndex,
    /// The codec.
    codec: CodecId,
  },
  /// A channel layout the container cannot write. MP4 PCM of more than one
  /// channel: a channel with no position in ISO/IEC 23001-8's table — any
  /// of an unspecified layout's among them — which fails the `chnl` box at
  /// the trailer, and the whole file with it (`mov_write_chnl_tag`,
  /// `movenc.c` 1299–1323, written for `ipcm` and `fpcm` from two channels,
  /// 1521–1528; `mov_chan.c` 653–766). FLV: a track of a codec of no
  /// extended header — PCM, Swiff ADPCM, Nellymoser, G.711, Speex — whose
  /// layout is not exactly mono or stereo, for which FLV writes a
  /// multichannel header naming the codec's fourcc, which such a codec has
  /// none of: `av_assert0` ends the process (`flv_write_codec_header`,
  /// `flvenc.c` 910–913; `write_codec_fourcc`, 497–540); FLV's Speex of
  /// more than one channel, which its start refuses (`get_audio_flags`,
  /// 156–159); and FLV's native layout of no channel its multichannel
  /// configuration keeps, written as a mask of zero, which its reader
  /// refuses, the stream read back of no channels (`flvdec.c` 1733–1742;
  /// R11, Codex R10 1).
  #[error("track {}'s channel layout is not one the container writes", .track.get())]
  ChannelLayout {
    /// The track.
    track: TrackIndex,
  },
  /// A video track whose colour description the container writes so that
  /// its reader reads back another, a false claim: FLV's HEVC, AV1, VP9 and
  /// VVC of no matrix coefficients — or of one past the table — which its
  /// metadata packet states not, and which its reader takes as zero, RGB
  /// (`flv_write_metadata_packet`, `flvenc.c` 594–608;
  /// `flv_update_video_color_info`, `flvdec.c` 1261–1262; R11, Q868).
  #[error("track {}'s colour description would read back as another", .track.get())]
  ColourDescription {
    /// The track.
    track: TrackIndex,
  },
  /// A track's coded side data of a value the container writes in fewer
  /// bits than it holds, or its reader reads back into fewer, so that it
  /// reads back as another (R11, Q868): MP4's and MOV's content light level
  /// past 65 535, its mastering display's chromaticities past 65 535
  /// fifty-thousandths and luminances past `INT_MAX` ten-thousandths, its
  /// ambient viewing environment's illuminance past `INT_MAX`
  /// ten-thousandths and light past 65 535 fifty-thousandths (`movenc.c`
  /// 2659–2735; `mov.c` 6684–6814) — and MOV's stereo field of view past
  /// `INT_MAX` thousandths of a degree and disparity past an `int`'s
  /// ten-thousandths (2384–2393, 2466–2476; 7286–7296, 7396–7423); FLV's
  /// content light level past 65 535, which its reader keeps in 16 bits
  /// (`flvdec.c` 63–68, 785–787).
  #[error("track {}'s coded side data of kind {kind} would read back as another", .track.get())]
  CodedSideData {
    /// The track.
    track: TrackIndex,
    /// The side data's kind: FFmpeg's `AV_PKT_DATA_*` value.
    kind: i32,
  },
  /// WebM: a video track's stereo 3D type of a Matroska stereo mode WebM
  /// defines not — checkerboard, lines and columns, which WebM's check, its
  /// bit mask missing, writes all the same, a false claim; frame sequence,
  /// which it refuses at its header (`mkv_write_stereo_mode`,
  /// `matroskaenc.c` 1640–1731; `matroska.h` 402–424; R11, Q868).
  #[error("track {}'s stereo mode is not one WebM defines", .track.get())]
  StereoMode {
    /// The track.
    track: TrackIndex,
  },
  /// MP4's cover, whose one packet its builder would refuse after the
  /// header is written ([`PayloadRule::Trusted`],
  /// [`PayloadRule::PayloadTooLarge`]): refused here, nothing written.
  #[error("cover track {}'s picture is one its packet's builder refuses: {rule}", .track.get())]
  Cover {
    /// The track.
    track: TrackIndex,
    /// What its packet breaks.
    rule: PayloadRule,
  },
  /// The MOV family's covers, whose movie `udta` would pass what movenc
  /// counts it in (R14b, ruled; R15, Codex R14 1): its iTunes metadata
  /// holds every cover (`mov_write_udta_tag`, `movenc.c` 5066–5122;
  /// `mov_write_covr`, 4815–4839), made in a dynamic buffer that refuses
  /// the writes past `INT_MAX` (`dyn_buf_write`, `aviobuf.c` 1281–1311),
  /// the `covr` then written cut, and its size and 8-byte header summed in
  /// an `int` (5113–5115), which overflows past `INT_MAX - 8`
  /// ([`UDTA_BYTES_MAX`]) — the `udta`'s size counted exactly
  /// ([`udta_bytes`]), the cover named the first of the table's at which it
  /// passes.
  #[error("cover track {} takes the covers past the movie metadata's buffer", .track.get())]
  CoversTooLarge {
    /// The track.
    track: TrackIndex,
  },
  /// The MOV family's `moov` before any sample would pass the 32 bits its
  /// size is written in (`update_size`, `movenc.c` 155–163; R15, Codex R14
  /// 2): what its trailer writes whatever the packets — the movie's own
  /// boxes, its covers, its chapters, every stream's `pssh` boxes, each
  /// timed track's sample descriptions and its
  /// tables at no sample but the two a trailer may add, and the chapter
  /// track, by the bound the packets are judged by
  /// ([`PayloadRule::MovieBox`]).
  #[error("the table's movie box would pass its 32-bit size before any sample")]
  MovieBoxTooLarge,
  /// An attachment with no filename, which Matroska requires
  /// (`matroskaenc.c` 2538–2543 in FFmpeg 9.0.1).
  #[error("attachment track {} has no filename, which Matroska requires", .track.get())]
  AttachmentWithoutFilename {
    /// The track.
    track: TrackIndex,
  },
  /// An attachment whose MIME type is neither stated nor known for its
  /// codec, which Matroska requires (`matroskaenc.c` 3606–3613).
  #[error("attachment track {} has no MIME type, which Matroska requires", .track.get())]
  AttachmentWithoutMimeType {
    /// The track.
    track: TrackIndex,
  },
  /// A track's text holding a NUL, which a C string cannot carry.
  #[error("track {}'s {text:?} holds a NUL byte", .track.get())]
  TextWithNul {
    /// The track.
    track: TrackIndex,
    /// Which text.
    text: OutputText,
  },
  /// A codec whose configuration — its extradata — the container needs and
  /// the track does not carry: MP4 would take an H.264, HEVC, VVC, LCEVC or
  /// EVC track's first packet as it and read every packet by it (`movenc.c`
  /// 7024–7041, 7087–7158); Matroska and WebM refuse every AV1 packet of a
  /// track with none (`matroskaenc.c` 3098–3109). An AAC track's comes,
  /// with the automatic filters on, from the ADTS header of its first
  /// frame ([`AutomaticFilter::AacAdtsToAsc`]); with them off — or in a
  /// build whose Matroska muxer is its audio one alone, which inserts no
  /// AAC filter (table B) — it is refused here: Matroska refuses every AAC
  /// packet of a track with none (3080–3083), and MP4 writes its decoder
  /// configuration from the track's alone (`mov_write_esds_tag`, `movenc.c`
  /// 765–816; 7412–7429).
  #[error("track {} carries no configuration for {codec:?}, which this container needs", .track.get())]
  ConfigurationMissing {
    /// The track.
    track: TrackIndex,
    /// The codec.
    codec: CodecId,
  },
  /// A configuration the container's writer refuses, or writes so that it
  /// reads back as another. At its trailer, after every packet was written
  /// — the whole file lost (table C of the census): MP4 FLAC's not one
  /// 34-byte STREAMINFO (`dfLa`, `movenc.c` 857–876), MP4 Opus's shorter
  /// than its OpusHead or than the channel mapping table it names (`dOps`,
  /// 877–910), MP4 TTML's from libavcodec's TTML encoder whose header
  /// strings are not two terminated strings
  /// (`ttml_set_header_values_from_extradata`, `ttmlenc.c` 82–122, which
  /// the trailer's joined document is written by), and MP4 AV1's one
  /// `ff_isom_write_av1c` fails on, the `av1C` left empty (`av1.c`
  /// 399–502; R9: ruling 4c). Of table H: FLV AV1's that function fails on,
  /// its sequence header left empty (`flvenc.c` 892–893); FLV's audio at a
  /// sample rate its flags name no code for, which its start refuses — MP3
  /// at another than 48, 44.1, 22.05 and 11.025 kHz, PCM, Swiff ADPCM,
  /// Nellymoser and G.711 at another than 44.1, 22.05, 11.025, 16, 8 and
  /// 5.512 kHz, Speex at another than 16 kHz (`get_audio_flags`, 141–200;
  /// `flv_init`, 1050–1051; R11, ruling 4) — or under a code it reads back
  /// otherwise; one ADTS
  /// cannot write in its headers, FLAC's opening with its `fLaC` marker,
  /// and one past the 16-bit size its header counts it in — the `cbSize`
  /// of the WAVEFORMATEX WAV and Wave64 write an audio stream's in
  /// (`ff_put_wav_header`, `riffenc.c` 54–233); the MOV family's MPEG audio
  /// layer III below 16 kHz outside MOV, and TTML of ISMV's `dfxp` tag,
  /// which its start refuses outside ISMV (`mov_init`, `movenc.c`
  /// 8562–8574, 8597–8611). And (R21,
  /// census R20-5) the RIFF format's fields WAV and Wave64 write: a block
  /// alignment, bits a sample or IMA ADPCM's samples a block past 16 bits,
  /// bytes a second past 32, PCM's of an `int` product, and MS or IMA ADPCM
  /// of no samples a block, which the header refuses after the bytes before
  /// it (`ff_put_wav_header`, `riffenc.c` 54–233); and the MOV family's
  /// stated bit rates past 32 bits where the `btrt` or the `esds` writes
  /// them (`movenc.c` 714–763).
  #[error("track {}'s configuration is not one {codec:?} in this container writes", .track.get())]
  ConfigurationInvalid {
    /// The track.
    track: TrackIndex,
    /// The codec.
    codec: CodecId,
  },
  /// MP4 video whose parameters state a frame cropping that leaves no
  /// picture — as wide as the frame, or as tall — which MP4's trailer
  /// refuses, failing the whole file (`mov_write_video_tag`, `movenc.c`
  /// 3024–3036).
  #[error("track {}'s frame cropping leaves no picture, which MP4's trailer refuses", .track.get())]
  Cropping {
    /// The track.
    track: TrackIndex,
  },
  /// A stream the container has no room to declare. MPEG-TS: one its PMT
  /// section has no room for —
  /// starting past its 988th byte, written undeclared, or making it pass
  /// 1012, the PMT then not written at all (`mpegtsenc.c` 216–222,
  /// 562–565, 845–848).
  #[error("track {} has no room to be declared in the container", .track.get())]
  StreamIds {
    /// The first track past it.
    track: TrackIndex,
  },
  /// A track the container has no place for where it lies in the table:
  /// AVIF's second track, its alpha plane's booked (`movenc.c` 8250–8270);
  /// FLV's video
  /// track past the first of another codec than VP9, AV1, H.264, HEVC and
  /// VVC, and its audio track past the first of another than AAC, MP3,
  /// Opus, FLAC, AC-3 and E-AC-3, which its start refuses (`flv_init`,
  /// `flvenc.c` 985–998, 1036–1046; R11, ruling 4), and its 257th video or
  /// audio track, whose number among its kind's FLV writes in 8 bits,
  /// read back as the first's (R21, Codex R20 1).
  #[error("track {} has no place where it lies in the container's table", .track.get())]
  TrackLayout {
    /// The first track out of place.
    track: TrackIndex,
  },
  /// A chapter whose title holds a NUL.
  #[error("chapter {chapter}'s title holds a NUL byte")]
  ChapterTitleWithNul {
    /// The chapter's position in the table.
    chapter: usize,
  },
  /// MP4: a chapter without a title. MP4 writes every chapter into its
  /// Nero list and only a titled one into its chapter track
  /// (`mov_create_chapter_track`, `movenc.c` 7791–7807), and its reader
  /// lays the track's chapters over the list's by position, so the
  /// chapters after it read back as others — table E of the census; MOV
  /// and iPod likewise.
  #[error("chapter {chapter} has no title, which the container writes none of untitled")]
  ChapterWithoutTitle {
    /// The chapter's position in the table.
    chapter: usize,
  },
  /// A chapter title longer than the length the container writes it with:
  /// MP4's, MOV's and iPod's chapter track's 16 bits (`movenc.c`
  /// 7797–7801), read back cut.
  #[error("chapter {chapter}'s title is longer than the container writes")]
  ChapterTitleTooLong {
    /// The chapter's position in the table.
    chapter: usize,
  },
  /// A chapter that starts before zero or ends before it starts — a
  /// span no container writes (Matroska fails its header on one,
  /// `matroskaenc.c` 2445–2451) — or one its own time base cannot count.
  #[error("chapter {chapter}'s span runs backwards or before zero")]
  ChapterSpan {
    /// The chapter's position in the table.
    chapter: usize,
  },
  /// MP4: a chapter whose sample in the chapter track MP4 makes at its
  /// header MP4 would refuse or rewrite — table C′ of the census (see [the
  /// module](self)). MP4 counts each chapter in its movie timescale, which
  /// its streams' time bases make, and hands each sample to its packet
  /// writer, ignoring its answer (`mov_create_chapter_track`, `movenc.c`
  /// 7727–7815): a chapter longer than `i32::MAX` ticks loses its sample and
  /// lays every later title over another chapter; one starting before the
  /// last chapter, or `i32::MAX` ticks or more after it, is moved to one tick
  /// after (`check_pkt`, 6897–6930).
  #[error("chapter {chapter}'s sample in MP4's chapter track would be refused or moved")]
  ChapterSample {
    /// The chapter's position in the table.
    chapter: usize,
  },
  /// More chapters than the container counts: MP4's, MOV's and iPod's
  /// chapter track,
  /// a sample a chapter, past what movenc's table of a track's samples
  /// holds, its writer's answer ignored, so that the chapters past it lose
  /// their titles (`mov_create_chapter_track`, `movenc.c` 7727–7815;
  /// [`PayloadRule::SampleTable`]; R12).
  #[error("the table's {count} chapters are more than the container counts")]
  ChapterCount {
    /// The chapters in the table.
    count: usize,
  },
  /// MPEG-TS: an Opus track whose initial padding MPEG-TS counts at 48 kHz
  /// in an `int` past its range (R20, part 2b-i, ruled: a length that
  /// wraps is refused): `initial_padding * 48000`, a signed overflow past
  /// 44 739 samples either way, the start trim its control headers write
  /// then undefined (`mpegts_init`, `mpegtsenc.c` 1277–1279;
  /// [`OPUS_TS_PADDING`]).
  #[error("track {}'s initial padding passes what MPEG-TS counts it in", .track.get())]
  InitialPaddingTooLong {
    /// The track.
    track: TrackIndex,
  },
  /// MP4's, MOV's and iPod's chapter track, which movenc makes of the
  /// chapters at its header — a sample a chapter, of its title's bytes and
  /// 14, at its start counted in the movie timescale and lasting to its end
  /// (`mov_create_chapter_track`, `movenc.c` 7727–7815 in FFmpeg 9.0.1) —
  /// whose average bit rate its `btrt` writes in 32 bits, past them: the
  /// titles' bytes by 8 by the timescale, over the last chapter's end
  /// (`calculate_mpeg4_bit_rates`, 703–763; [`FfmpegMuxRefusal::BitRates`];
  /// R22, the coordinator's ruling on W21). Known at open, and refused
  /// there; [`WriteBtrt::Off`] writes no `btrt`.
  #[error(
    "the chapter track's bit rate passes what its btrt writes it in; WriteBtrt::Off writes no btrt"
  )]
  ChapterBitRate,
  /// The MOV family: a stream whose encryption initialization
  /// (`AV_PKT_DATA_ENCRYPTION_INIT_INFO`) declares key ids of no bytes — a
  /// key id count above zero of a key id size of zero. libavutil's
  /// allocation leaves the key id array null for that size, and its parse
  /// copies each key id through it (`av_encryption_init_info_alloc`,
  /// `av_encryption_init_info_get_side_data`, `libavutil/encryption_info.c`
  /// 178–214, 231–290 in FFmpeg 9.0.1), its free reading through it again
  /// (216–229): a read through a null pointer, wherever movenc writes each
  /// stream's `pssh` boxes (`mov_write_pssh_tag`, `movenc.c` 5175–5210;
  /// 5449–5451), AVIF's measure of its `moov` among them (9178). Refused
  /// by name before any of it is parsed, nothing written (R22, the
  /// coordinator's ruling on A1: a bad declaration, refused); a container
  /// that parses the kind nowhere takes it.
  #[error("track {}'s encryption initialization declares key ids of no bytes", .track.get())]
  KeyIdWithoutBytes {
    /// The track.
    track: TrackIndex,
  },
  /// A language longer than the container writes: of more codes than
  /// MPEG-TS's descriptor counts — its DVB subtitle descriptor, eight bytes
  /// a three-byte code, and its teletext descriptor, five, each of an 8-bit
  /// length that wraps past 255 bytes, past 31 codes, past 51 — so that the
  /// PMT is misread (`mpegts_write_pmt`, `mpegtsenc.c` 725–798).
  #[error("track {}'s language is longer than the container writes", .track.get())]
  LanguageTooLong {
    /// The track.
    track: TrackIndex,
  },
  /// The muxer's own fault.
  #[error(transparent)]
  Fault(#[from] MuxFault),
}

/// What the muxer keeps of a track while it writes.
#[derive(Debug, Clone)]
struct TrackState {
  kind: TrackKind,
  /// The stream the track writes to, and libavformat's time base for it
  /// — `None` for a track that takes no packet.
  stream: Option<(usize, Timebase)>,
  /// Whether libavformat's equal-decode-time rule applies.
  strict: bool,
  /// The last decode time written, as an instant.
  last: Option<Timestamp>,
  /// The decode time, counted in the stream's time base, of the last
  /// packet libavformat was handed on the track: the last its automatic
  /// filter put out ([`Emits`]).
  last_ticks: Option<i64>,
  /// The decode time of that packet, as an instant.
  handed: Option<Timestamp>,
  /// PGS: what the packets this muxer holds of the track put out, once
  /// handed ([`Plan::pending`]).
  pending: Vec<Timed>,
  /// MP4: the last sample MP4 wrote on the track, which `check_pkt`
  /// counts the next packet's gap from — moved only where MP4 writes one,
  /// not by a packet it holds (table C″ of the census).
  sample: Option<Sample>,
  /// The rules the container's packet path holds this track's packets
  /// to (see [the module](self)).
  rules: PacketRules,
  /// The automatic filter libavformat inserts for the track, and what it
  /// holds.
  filter: Filter,
  /// Which side data the container writes on the track.
  sides: SideRules,
  /// Whether the track's filter has put out a packet yet: the container's
  /// first.
  written: bool,
  /// Whether a packet marked a key frame has reached the container.
  keyed: bool,
  /// MP4 `mov_text`: the samples MP4 has written of the track.
  cues: Cues,
  /// MP4 AC-3 and E-AC-3: what MP4 has learned of the track's frames.
  ac3: Ac3State,
  /// libavformat's remainder of the decode time it counts after the
  /// track's packets ([`NextDts`]).
  remainder: i128,
  /// ADTS: what the muxer knows of the track's configuration
  /// ([`AdtsMirror`]).
  adts: Option<AdtsMirror>,
  /// The bytes of the track's packets the container has written.
  bytes: u64,
  /// MPEG-TS: the bytes of an audio track's last packet it holds for the
  /// next one's PES packet ([`TsPes`]).
  ts_held: u64,
  /// MPEG-TS Opus: the start trim left to write ([`TsRules::Opus`]).
  ts_trim: i64,
  /// MPEG-TS's raw AAC: the program config element the first frame this
  /// muxer frames carries ([`AdtsFraming`]), and whether it is yet to be
  /// written (R20, r3).
  ts_pce: Vec<u8>,
  ts_pce_pending: bool,
  /// The MOV family's constant-size audio: the place the next packet's
  /// first sample lies at, from the track's first packet's decode time, in
  /// the track's ticks, its samples ([`PacketRules::mp4_constant`]).
  mp4_place: Option<i128>,
  /// The MOV family's constant-size audio: the samples MP4 has counted.
  mp4_samples: u64,
  /// The MOV family: the entries MP4 has made in the track's table of
  /// samples ([`PayloadRule::SampleTable`]).
  mp4_entries: u64,
  /// The MOV family: its sample descriptions ([`Descriptions`]).
  descriptions: Descriptions,
  /// MP4's VP9 of no configuration: the hidden frames its filter holds
  /// before the track's first sample, whose superframe that sample is
  /// (`merge_superframe`, `vp9_superframe.c` 52–98).
  first_held: Vec<Vec<u8>>,
  /// The MOV family, of no fragments: what its `moov` holds of the track
  /// ([`MoovShape`]), `None` of another container's.
  moov: Option<MoovShape>,
  /// The bound of the track's `stsd` (16 and each description's
  /// [`moov_entry`]), so far.
  stsd: u64,
  /// The MOV family's APV: the frame informations its `apvC` records so
  /// far, by PBU type, in the order the types came
  /// ([`records::apv_frame_infos`]).
  apv: Vec<(u8, Vec<records::ApvFrameInfo>)>,
  /// AVIF: the bytes of the track's samples written, from the first.
  buffered: u64,
  /// FLV: whether the track's configuration as of its last packet has its
  /// packets rewritten from Annex B to length prefixes ([`flv_rewrites`]).
  flv_rewrites: bool,
  /// A track whose records are this muxer's ([`OwnRecords`]): whether the
  /// configuration in use is one a packet brought that it made no record
  /// of — HEVC's of a layer above the base, or H.264's that is neither a
  /// record nor Annex B — and libavformat holds as it was stated: its
  /// record and its packets' rewrite are libavformat's own while it is in
  /// use, as they were.
  unconverted: bool,
  /// WAV's fact chunk: the earliest and latest presentation time written,
  /// in ticks ([`PacketRules::fact_samples`]).
  presented: Option<(i128, i128)>,
  /// WAV's fact chunk: the last packet's duration, as libavformat hands it
  /// and as offered, which its trailer counts the chunk with
  /// ([`PacketRules::fact_samples`]; R22).
  wav_last: Option<(i128, Option<Timestamp>)>,
  /// Whether a packet has brought the track's configuration — new
  /// extradata, or an ADTS header AAC's filter makes one of — where its
  /// first must ([`PayloadRule::ConfigurationAbsent`]): a configuration's
  /// packet, of which no sample is written, among them.
  configured: bool,
  /// IVF: the frames it has written ([`PacketRules::ivf`]).
  ivf_frames: u64,
  /// The MOV family: what its trailer counts the track's average bit rate
  /// of so far ([`Mp4Counts`]; R22, Codex R21 2).
  mp4_counts: Mp4Counts,
  /// MP4's TTML from libavcodec's TTML encoder: the bytes of the paragraphs
  /// its trailer joins into one document, exactly
  /// ([`ttml_paragraph_bytes`]), and the latest end of one, in the track's
  /// ticks; and the bytes the document adds around them
  /// ([`ttml_document_frame`]).
  ttml: Option<TtmlCounts>,
  /// The MOV family: the rates its sample entries write of the track
  /// ([`StatedRates`]; R22).
  rates: Option<StatedRates>,
  /// The MOV family but AVIF: its edit list's span of the track so far
  /// ([`EditSpan`]; R22).
  edit: EditSpan,
  /// The MOV family: what the write audit expects of the track's sample
  /// tables, of each sample movenc writes ([`SampleMirror`]).
  samples: SampleMirror,
  /// The MOV family: what its sample descriptions carry that the write
  /// audit judges ([`Carried`]).
  carried: Carried,
  /// The MOV family's Opus: each sample's roll distance, and the roll
  /// groups movenc writes of them ([`OpusRoll`]).
  roll: OpusRoll,
  /// MP4's track `udta`, its payload's bytes: its DASH roles' `kind`
  /// boxes; 0 where movenc writes none ([`track_user_data_bytes`]; A6).
  user_data: u64,
  /// The MOV family: each sample's sync flag and dependency, as movenc
  /// sets them ([`FlagsMirror`]).
  flags: FlagsMirror,
  /// FLV: what the write audit expects of the track's tags ([`FlvMirror`]).
  flv: FlvMirror,
  /// Matroska and WebM: what the write audit expects of the track's
  /// CodecPrivate ([`mkv_private`]).
  mkv: MkvPrivate,
  /// Raw FLAC: the channel mask entries the write audit expects of its
  /// VORBIS_COMMENT, and the fold of the last one's bytes
  /// ([`flac_mask_entry`]).
  flac_mask: (u64, u64),
}

/// FLV: what the write audit expects of a track's tags, kept at open and at
/// each packet in fields of the track's own, allocating nothing (A22, A26;
/// R12): its current configuration's length and fold, as FLV compares a
/// new one with it (`flvenc.c` 1250–1264); the records of the sequence
/// headers FLV writes, each its length ([`flv_record`]); whether one of
/// those configurations rests on the trust model, after which the track's
/// records are judged by their count alone (R8;
/// [`records::rests_on_trust_of`]); and its coded frames' tags, each its
/// data size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct FlvMirror {
  config: (u64, u64),
  sequences: Runs,
  trusted: bool,
  frames: Runs,
}

/// The MOV family's Opus: each sample's roll distance, counted as
/// `mov_preroll_write_stbl_atoms` counts it (`movenc.c` 3330–3351):
/// walking back from the sample over the durations before it — each the
/// next sample's decode time less its own — the samples until they reach
/// the preroll, 80 ms at 48 kHz; none, where every one before it reaches
/// it not. Past 32 movenc writes no roll group of the track, refused by
/// name at the packet (R2). Kept by two pointers over the last 32
/// durations: the newest that reach the preroll — the last sample's
/// distance — and their sum, the next sample's window never starting
/// before its own; and the sum of every duration, while it is short of
/// the preroll. Each settled sample's distance is folded into the track's
/// roll groups ([`RollMirror`]; A3). Fixed, allocating nothing, amortized
/// constant a packet.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct OpusRoll {
  ring: [u32; 32],
  head: usize,
  len: usize,
  /// The last sample's window: its newest `span` durations, and their sum;
  /// none, while every duration is short of the preroll.
  span: usize,
  sum: u64,
  /// Every duration's sum, saturating.
  total: u64,
  /// The roll groups of the samples settled.
  groups: RollMirror,
}

impl OpusRoll {
  /// The preroll movenc walks back over: 80 ms at 48 kHz (3324–3326).
  const PREROLL: u64 = 3_840;

  /// The `back`-th newest duration kept, from 1.
  fn back(&self, back: usize) -> u64 {
    u64::from(self.ring[(self.head + self.ring.len() - back) % self.ring.len()])
  }

  /// The roll distance of the sample after the last, whose duration is
  /// `last`, and its window's sum; `None` past 32 (R2).
  fn distance(&self, last: u32) -> Option<(usize, u64)> {
    let last = u64::from(last);
    if self.total.saturating_add(last) < Self::PREROLL {
      return Some((0, 0));
    }
    let (mut span, mut sum) = if self.span > 0 {
      (self.span + 1, self.sum + last)
    } else {
      // The first sample whose durations before it reach the preroll:
      // walked back from `last`, over the newest 31 kept at most.
      let (mut span, mut sum) = (1, last);
      while sum < Self::PREROLL && span < self.ring.len() {
        sum += self.back(span);
        span += 1;
      }
      (span, sum)
    };
    // The window shrunk from its oldest while what is left reaches the
    // preroll.
    while span > 1 && sum - self.back(span - 1) >= Self::PREROLL {
      sum -= self.back(span - 1);
      span -= 1;
    }
    (span <= self.ring.len() && sum >= Self::PREROLL).then_some((span, sum))
  }

  /// Whether the sample after the last, whose duration is `last`, needs
  /// more than 32 samples of preroll (R2).
  fn passes(&self, last: u32) -> bool {
    self.distance(last).is_none()
  }

  /// A sample settled, `last` the duration of the one before it — none of
  /// the first: its distance folded into the groups, `last` kept.
  fn settle(&mut self, last: Option<u32>) {
    let distance = match last {
      None => 0,
      Some(last) => {
        // A sample taken is of 32 at most: refused past it at its packet.
        let (span, sum) = self.distance(last).unwrap_or((0, 0));
        (self.span, self.sum) = (span, sum);
        self.ring[self.head] = last;
        self.head = (self.head + 1) % self.ring.len();
        self.len = (self.len + 1).min(self.ring.len());
        self.total = self.total.saturating_add(u64::from(last));
        span
      }
    };
    self.groups.samples(distance as u16, 1);
  }
}

/// MP4's joined TTML document, as its trailer writes it
/// ([`TrackState::ttml`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct TtmlCounts {
  /// The bytes the document adds around its paragraphs.
  frame: u64,
  /// The paragraphs' bytes so far.
  paragraphs: u64,
  /// The latest end of a paragraph, its time and its duration, in ticks.
  end: Option<i128>,
}

/// What the MOV family's sample entry writes of a track's bit rates beside
/// the average its trailer counts (`calculate_mpeg4_bit_rates`, `movenc.c`
/// 714–763 in FFmpeg 9.0.1; [`bit_rates_cut`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StatedRates {
  /// The stream's stated bit rate (`par->bit_rate`).
  stated: i64,
  /// Its CPB properties, where its coded side data holds them whole.
  cpb: Option<Cpb>,
  /// Whether its coded side data holds CPB properties shorter than the
  /// fields movenc reads of them ([`FfmpegMuxRefusal::CpbProperties`]).
  cpb_short: bool,
  /// Whether its sample entry writes an `esds`.
  esds: bool,
}

impl TrackState {
  /// What the MOV family's trailer counts the track's average bit rate of
  /// (`compute_avg_bitrate`, `movenc.c` 703–712 in FFmpeg 9.0.1; R22,
  /// Codex R21 2): its samples' bytes and `track_duration`, once the
  /// trailer has made its own (8999–9037). A `mov_text` track's empty
  /// sample at its last cue's end, of 2 bytes and no duration, at
  /// `track_duration` read as a decode time — moved by `check_pkt` one tick
  /// past the last sample where it lies before it, or `INT_MAX` ticks or
  /// more after it (6897–6930) — the track's start taken there before any
  /// cue (7289–7290); the same sample a later packet of another track
  /// writes first, where it does (7646–7653). TTML's joined document, of
  /// its paragraphs, at zero and lasting to the latest end of one, none
  /// before zero (`mov_write_ttml_document_from_queue`, `movenc_ttml.c`
  /// 105–117, 179–181), no sample of none (`mov_write_squashed_packet`,
  /// `movenc.c` 6579–6615).
  fn trailer_counts(&self) -> (u128, i128) {
    if self.rules.mov_text {
      let cues = self.cues;
      let mut at = cues.end;
      if let Some(last) = cues.last
        && (at < last || at - last >= i128::from(i32::MAX))
      {
        at = last + 1;
      }
      let start = cues.start.map_or(at, i128::from);
      return (self.mp4_counts.bytes + 2, at - start);
    }
    if let Some(ttml) = self.ttml {
      return match ttml.end {
        Some(end) => (u128::from(ttml.frame + ttml.paragraphs), end.max(0)),
        None => (0, 0),
      };
    }
    (self.mp4_counts.bytes, self.mp4_counts.duration())
  }

  /// What the write audit expects of the track's sample tables once the
  /// trailer has written its own samples (note §2.7): constant-size
  /// audio's one run each (`mov_write_stts_tag`, `movenc.c` 3248–3256;
  /// `mov_write_stsz_tag`, 225–259), of the samples MP4 counted; TTML's one
  /// joined document, at zero and lasting to the latest end of a paragraph
  /// ([`Self::trailer_counts`]); a `mov_text` track's end sample, 2 bytes of
  /// no duration at the last cue's end, moved one tick past the last sample
  /// where `check_pkt` moves it (6897–6930, 9025–9031); any other track's
  /// last sample lasting its own duration as libavformat handed it
  /// (`get_cluster_duration`, 1240–1258).
  /// The track's flag tables as movenc writes them ([`FlagsMirror`]);
  /// `None` of VC-1, whose flags movenc derives from the bitstream after
  /// the fact (`mov_parse_vc1_frame`, `movenc.c` 6475–6532): unjudged.
  fn flag_tables(&self) -> Option<FlagTables> {
    (self.sides.codec != CodecId::VC1).then(|| {
      self
        .flags
        .written(self.rules.syncs, self.kind == TrackKind::Video)
    })
  }

  /// The track's roll groups as movenc writes them, of its sample tables
  /// `samples` (A3; `mov_preroll_write_stbl_atoms`, `movenc.c` 3305–3400):
  /// AAC's one group of every sample, of a distance of 1 (3359–3366);
  /// Opus's, of each sample's distance ([`OpusRoll`]); none of another
  /// codec.
  fn roll_groups(&self, samples: &SampleMirror) -> Option<RollGroups> {
    if self.rules.opus_roll {
      return self.roll.groups.written();
    }
    if !(self.rules.mp4 && self.sides.codec == CodecId::AAC) {
      return None;
    }
    let mut groups = RollMirror::default();
    groups.samples(1, samples.count());
    groups.written()
  }

  fn finished_samples(&self) -> SampleMirror {
    if let Some(size) = self.rules.mp4_constant.filter(|size| *size > 0) {
      let mut mirror = SampleMirror::default();
      mirror.constant(size, self.mp4_samples);
      return mirror;
    }
    if let Some(ttml) = self.ttml {
      let mut mirror = SampleMirror::default();
      if let Some(end) = ttml.end {
        mirror.sample(0, ttml.frame + ttml.paragraphs);
        mirror.end(i64::try_from(end.max(0)).unwrap_or(i64::MAX));
      }
      return mirror;
    }
    let mut mirror = self.samples;
    if self.rules.mov_text {
      let cues = self.cues;
      let mut at = cues.end;
      if let Some(last) = cues.last
        && (at < last || at - last >= i128::from(i32::MAX))
      {
        at = last + 1;
      }
      mirror.sample(i64::try_from(at).unwrap_or(i64::MAX), 2);
      mirror.end(0);
      return mirror;
    }
    if let Some(last) = mirror.last() {
      mirror.end(i64::try_from(self.mp4_counts.end - i128::from(last)).unwrap_or(i64::MAX));
    }
    mirror
  }

  /// Whether movenc writes the track's `trak`, of `shape`, were the file to
  /// end with `entries` of its samples written — `judged`, a packet of it
  /// judged and taken (R16, Codex R15): a file of no fragments leaves a
  /// track of no sample out of its `moov` (`mov_write_moov_tag`, `movenc.c`
  /// 5350–5351, 5430–5433) but where its trailer makes one — a `mov_text`
  /// track's end ([`MoovShape::always`]), and TTML's document of the
  /// paragraphs it joins, of one at least (`mov_write_squashed_packet`,
  /// 6579–6615: a document of none skipped) — and AVIF writes its track's
  /// ([`MoovShape::always`]). No other sample is a trailer's: an
  /// E-AC-3 run its end frees is no sample (7951–7955), and the chapter
  /// track is its own ([`chapter_part`]).
  fn trak_written(&self, shape: MoovShape, entries: u64, judged: bool) -> bool {
    shape.always || entries > 0 || self.ttml.is_some_and(|ttml| judged || ttml.end.is_some())
  }
}

/// What the ADTS muxer knows of an AAC track's configuration
/// (`adts_write_packet`, `adtsenc.c` 154–190 in FFmpeg 9.0.1): whether it
/// has one — stated, or the first packet's new extradata on a track that
/// stated none (165–179) — and so writes a header before each packet, and
/// the bytes of the program config element the next frame's header still
/// carries, written once (186–189).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdtsMirror {
  configured: bool,
  pce: usize,
}

/// A sample MP4 wrote ([`TrackState::sample`]): its decode time, and its
/// duration as offered — a joined E-AC-3 sample's, the sum of its
/// packets', where each offered one — where above zero, in ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Sample {
  dts: i64,
  offered: Option<i128>,
}

/// MP4 `mov_text`: what MP4 has written of a track — the samples
/// `check_pkt` counts a cue's gap from, and the end it marks the last cue
/// with (`movenc.c` 7246–7322, 7646–7656; table C″ of the census).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Cues {
  /// The decode time of the track's first sample — zero, where MP4 wrote
  /// the empty one there before the first cue: `start_dts` (7288–7290).
  start: Option<i64>,
  /// `track_duration`: the last sample's decode time and duration,
  /// counted from `start` (7321) — zero before the first. MP4 writes the
  /// empty sample marking the last cue's end at this count, read as a
  /// decode time (7652, 9029).
  end: i128,
  /// The decode time of the last sample written — a cue, or the empty
  /// one after it (7252).
  last: Option<i128>,
  /// Whether the last sample is the empty one at a cue's end
  /// (`last_sample_is_subtitle_end`, 7322, 7653).
  ended: bool,
  /// The last cue written: its decode time and its duration as offered,
  /// in ticks.
  cue: Option<(i64, i64)>,
}

/// What MP4 does with a `mov_text` cue ([`Cues::take`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CueStep {
  /// The decode time `check_pkt` counts the cue's gap from: the last
  /// sample written, the empty one where MP4 writes it first — none
  /// before the track's first (6900–6909).
  reference: Option<i128>,
  /// Whether the cue starts before the end MP4 marks the last one with —
  /// zero, before the first (`end`): MP4 writes no empty sample before it,
  /// so the last cue is shortened to it; and a packet of another track
  /// whose decode time, counted in its own ticks, passes that end, which
  /// MP4 may take first (`mux.c` 957–1003), makes MP4 write the empty
  /// sample there first, and the cue's decode time is then moved past it
  /// and its presentation time dropped (6917–6923).
  early: bool,
  /// Whether MP4 writes the empty sample at the last cue's end — or at
  /// zero, before the first — before the cue: a sample of its own.
  ends: bool,
  /// The track after the cue.
  next: Cues,
}

impl Cues {
  /// What MP4 does with the track's next cue, at `dts` of `duration` ticks,
  /// where no packet of another track wrote the empty sample first: the
  /// empty sample at `end` first, where the cue starts past it and the last
  /// sample is not already one (7649–7653); then the cue.
  fn take(self, dts: i64, duration: i64) -> CueStep {
    let at = i128::from(dts);
    let mut track = self;
    let ends = track.end < at && (track.start.is_none() || !track.ended);
    if ends {
      // `mov_write_subtitle_end_packet` (7479–7497): a sample of its own at
      // `end`, its duration zero, which the cue follows at once. Before any,
      // `end` is zero, and the track starts there.
      track.start.get_or_insert(0);
      track.last = Some(track.end);
    }
    let reference = track.last;
    let start = *track.start.get_or_insert(dts);
    let next = Self {
      start: Some(start),
      end: at - i128::from(start) + i128::from(duration),
      last: Some(at),
      ended: false,
      cue: Some((dts, duration)),
    };
    CueStep {
      reference,
      early: at < self.end,
      ends,
      next,
    }
  }
}

/// What the other timed tracks of a file can make MP4 write before a
/// `mov_text` cue ([`CarrierMuxer::neighbours`]): MP4 writes the empty
/// sample marking the last cue's end before a packet, of any track, whose
/// decode time — counted in that track's own ticks — passes the cue
/// track's `track_duration`, counted in its own (`movenc.c` 7646–7653), in
/// the order libavformat's interleaving hands the packets on (`mux.c`
/// 940–1003; table C″ of the census).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Neighbours {
  /// Whether another track counts in finer ticks than the cue track's: a
  /// packet of it before the end in time may pass it in ticks.
  finer: bool,
  /// The latest decode time handed on another track.
  latest: Option<Timestamp>,
}

/// libavformat's `max_interleave_delta`, its default — the muxing context
/// keeps it — in microseconds: past it, the interleaving hands on the
/// earliest packet it holds before every stream holds one, the times it
/// compares each rounded to the microsecond (`mux.c` 970–1003;
/// `options_table.h` 87).
const INTERLEAVE_DELTA_MICROSECONDS: i128 = 10_000_000;

impl Neighbours {
  /// Whether no packet of another track can make MP4 mark the last cue's
  /// end — at `end` ticks of `time_base`, `track_duration` read as a decode
  /// time — before a cue that starts before it. None counts in finer ticks,
  /// so one past the end in ticks lies past it in time, and sorts after the
  /// cue (`interleave_compare_dts`, `mux.c` 909–937); and none handed lies
  /// past the end by more than the interleaving's delay, the one road on
  /// which libavformat hands on a packet before an earlier one it has not
  /// yet been handed (957–1003): a packet is handed on before every stream
  /// holds one only where the ones it holds span more than the delay.
  fn leave(self, end: i128, time_base: Timebase) -> bool {
    // Microseconds of `ticks` of `base`, rounded down: a count of `i64` or
    // of `track_duration`, times a numerator of `i32` and 10⁶, fits `i128`.
    let micros = |ticks: i128, base: Timebase| {
      (ticks * i128::from(base.num()) * 1_000_000).div_euclid(i128::from(base.den().get()))
    };
    // The latest within the end and the delay, two microseconds short of it
    // for the two roundings down and libavformat's own to the nearest.
    !self.finer
      && self.latest.is_none_or(|latest| {
        micros(i128::from(latest.pts()), latest.timebase()) + 2
          <= micros(end, time_base) + INTERLEAVE_DELTA_MICROSECONDS
      })
  }
}

/// libavformat's shift of every stream's times (`handle_avoid_negative_ts`,
/// `mux.c` 636–717; table G of the census): at the first packet it writes,
/// where that packet, or one its interleaving holds then, lies before the
/// earliest its stream's container writes, it moves every stream's times
/// later by the earliest one's distance before it, each stream's distance
/// rounded up to its own tick. A packet after that write that the shift
/// leaves before the earliest is written there ("failed to avoid negative
/// timestamp", 692–715).
#[derive(Debug, Clone, PartialEq, Eq)]
struct Shift {
  /// Its state but the interleaving's holdings.
  now: ShiftNow,
  /// What the interleaving holds before its first write, by track — none
  /// for a track whose stream takes no packet.
  held: Vec<Option<Held>>,
}

/// [`Shift`]'s state but the interleaving's holdings, which a packet's
/// judgment copies (R15, Codex R14 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShiftNow {
  /// The times judged: presentation times in Matroska and WebM (3538–3541),
  /// decode times in another container and where Matroska writes a video
  /// track in VFW mode (`matroskaenc.c` 2077–2081).
  by_pts: bool,
  /// Whether libavformat's interleaving hands every packet on as it comes:
  /// fewer than two streams it interleaves (`mux.c` 327–335).
  passthrough: bool,
  /// The earliest time handed before the first write, less its stream's
  /// earliest, where it lies before it: what the shift moves every stream
  /// by.
  earliest: Option<Timestamp>,
  /// Whether libavformat has made its first write, which settles the shift.
  written: bool,
  /// The earliest decode time it holds: its queue's head, which its first
  /// write writes (`mux.c` 1006–1016).
  head: Option<Timestamp>,
  /// FLV: whether the container refuses, after taking it, a packet whose
  /// decode time lies before that of the first packet it wrote, its
  /// reference (`flvenc.c` 1267–1274).
  first_floor: bool,
  /// The decode time of the first packet the container wrote, moved, in its
  /// own stream's ticks: FLV's reference, as FLV keeps it.
  first: Option<i128>,
  /// FLV: the latest end of a tag of what libavformat holds before its
  /// first write — its presentation time and its duration, unmoved, in
  /// milliseconds — whose sum with the delay the head makes FLV's
  /// (`flvenc.c` 1455–1456; [`EndSum::Flv`]; R24).
  flv_end: Option<i128>,
}

#[cfg(test)]
impl Shift {
  /// A packet of `track` alone: the shift after it, applied — the laws'
  /// seam.
  fn take_alone(
    &self,
    track: usize,
    times: (i64, i64, i64),
    floor: Option<i128>,
    time_base: Timebase,
  ) -> Result<Self, Early> {
    let step = self.take(self.step(track), times, floor, time_base)?;
    let mut next = self.clone();
    next.apply(step);
    Ok(next)
  }
}

/// What a packet's outputs do to libavformat's shift, judged over the shift
/// they found ([`Shift::take`]): its state as they leave it, and the one
/// holding of the packet's track they move — copied, nothing allocated,
/// applied once the packet is written (R15, Codex R14 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ShiftStep {
  now: ShiftNow,
  track: usize,
  /// The decode time of the last packet of the track the interleaving
  /// holds, in microseconds, where the step moves it.
  last_us: Option<i128>,
  /// What the packet leaves of the bounds of the track's sums the shift
  /// moves, unmoved, in the track's ticks ([`Held::need`]).
  need: Option<(i128, Timebase)>,
}

/// Why libavformat's container would write a packet before where it may
/// ([`Shift::take`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Early {
  /// Before its stream's earliest, after the first write's move
  /// ([`FfmpegMuxRefusal::BeforeZero`]).
  BeforeEarliest,
  /// FLV: before the first packet FLV wrote
  /// ([`FfmpegMuxRefusal::BeforeFirstDts`]).
  BeforeFirst,
}

/// What libavformat's interleaving holds of a stream before its first
/// write ([`Shift`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Held {
  /// Whether libavformat counts the stream among those it interleaves:
  /// any but SMPTE 2038 data (`mux.c` 327–329). A stream it does not count
  /// still counts among those that hold a packet (957–958).
  interleaved: bool,
  /// Whether it writes before every stream holds a packet, without one of
  /// this — any stream's but VP8's, VP9's and SMPTE 2038 data's (959–963).
  may_lack: bool,
  /// A subtitle stream, which the interleaving's delay leaves aside (988).
  subtitle: bool,
  /// The decode time of the last packet of it held, in microseconds.
  last_us: Option<i128>,
  /// The most a sum of a packet of it held lies past its bound, unmoved,
  /// in the stream's ticks (R24, the re-audit of signed arithmetic): each
  /// time and end the container or libavformat sums in `int64_t`, FLV's
  /// decode time in 31 bits, MPEG-TS's clock — every bound a time moved by
  /// the shift is held to ([`check_packet_rules`]). A packet before the
  /// first write that moves the shift so that a held one passes its bound
  /// is refused: judged with the shift as it then stood, the held packet's
  /// sums are judged again as the shift moves.
  need: Option<(i128, Timebase)>,
}

/// `ticks` of `time_base` in microseconds, as `av_rescale_q` rounds: to
/// the nearest, half away from zero.
fn micros(ticks: i64, time_base: Timebase) -> i128 {
  let numerator = i128::from(ticks) * i128::from(time_base.num()) * 1_000_000;
  let den = i128::from(time_base.den().get());
  let away = if numerator < 0 { -(den / 2) } else { den / 2 };
  (numerator + away) / den
}

impl Shift {
  /// The shift `family`'s muxer, named `muxer`, makes over `tracks` — each
  /// track's kind, codec, and whether it has a stream — where this muxer
  /// mirrors it; `None` where libavformat makes none (MP4's
  /// `AVFMT_TS_NEGATIVE`). Matroska's video tracks of no native id are
  /// written in VFW mode, of decode times, or in QuickTime mode
  /// ([`MATROSKA_QT_VIDEO`]; `matroskaenc.c` 2025–2081) — mirrored since
  /// R25, by ruling: their times before the earliest were refused before,
  /// stricter than FFmpeg.
  fn of(
    family: Family,
    muxer: &str,
    shifts: bool,
    tracks: &[(TrackKind, CodecId, bool)],
  ) -> Option<Self> {
    let by_pts = match family {
      // AVIF, of no `AVFMT_TS_NEGATIVE`, has libavformat's move by decode
      // times (`movenc.c` 9500–9520).
      Family::Mp4 if shifts => false,
      Family::Mp4 => return None,
      Family::Matroska | Family::WebM => {
        let mut by_pts = true;
        for &(kind, codec, _) in tracks {
          if kind != TrackKind::Video || MATROSKA_NATIVE_VIDEO.contains(&codec) {
            continue;
          }
          // JPEG 2000 is written in VFW mode whatever the table says
          // (2027–2030); any other codec of no native id in VFW or in
          // QuickTime mode, by the tables mirrored (R25: refused before).
          if !MATROSKA_QT_VIDEO.contains(&codec) {
            by_pts = false;
          }
        }
        by_pts
      }
      Family::Other if shifts => false,
      Family::Other => return None,
    };
    let held: Vec<_> = tracks
      .iter()
      .map(|&(kind, codec, stream)| {
        stream.then_some(Held {
          interleaved: codec != SMPTE_2038,
          may_lack: codec != CodecId::VP8 && codec != CodecId::VP9 && codec != SMPTE_2038,
          subtitle: kind == TrackKind::Subtitle,
          last_us: None,
          need: None,
        })
      })
      .collect();
    let interleaved = held
      .iter()
      .flatten()
      .filter(|held| held.interleaved)
      .count();
    Some(Self {
      now: ShiftNow {
        by_pts,
        passthrough: interleaved <= 1,
        earliest: None,
        written: false,
        head: None,
        first_floor: muxer == "flv",
        first: None,
        flv_end: None,
      },
      held,
    })
  }

  /// The step a packet of `track` starts from: the shift as it stands.
  const fn step(&self, track: usize) -> ShiftStep {
    ShiftStep {
      now: self.now,
      track,
      last_us: None,
      need: None,
    }
  }

  /// Applies a packet's step, once the packet is written.
  fn apply(&mut self, step: ShiftStep) {
    self.now = step.now;
    if let Some(Some(held)) = self.held.get_mut(step.track) {
      if let Some(last) = step.last_us {
        held.last_us = Some(last);
      }
      if let Some((need, time_base)) = step.need {
        held.need = Some((
          held.need.map_or(need, |(held, _)| held.max(need)),
          time_base,
        ));
      }
    }
  }

  /// Whether a packet's step before the first write, `next`, moves the
  /// shift so that a packet held before it passes a bound one of its sums
  /// is held to (R24): its move, to a held packet's [`Held::need`]; FLV's
  /// head, to the latest end of a tag held ([`ShiftNow::flv_end`]), the
  /// delay FLV adds to it the first decode time negated.
  fn moves_held_past(&self, next: ShiftStep) -> bool {
    let lifted = next.now.earliest != self.now.earliest
      && self
        .held
        .iter()
        .flatten()
        .filter_map(|held| held.need)
        .any(|(need, time_base)| need + next.now.lift(time_base) > 0);
    let headed = next.now.head != self.now.head
      && self
        .now
        .flv_end
        .zip(next.now.head)
        .is_some_and(|(end, head)| end - i128::from(head.pts()) > i128::from(i64::MAX));
    lifted || headed
  }
}

impl ShiftNow {
  /// Each stream's distance, rounded up to its own tick, `time_base`'s
  /// (`mux.c` 676–680): none before a time below the earliest is held.
  fn lift(&self, time_base: Timebase) -> i128 {
    self.earliest.map_or(0, |earliest| {
      let from = earliest.timebase();
      let numerator =
        -i128::from(earliest.pts()) * i128::from(from.num()) * i128::from(time_base.den().get());
      let den = i128::from(from.den().get()) * i128::from(time_base.num());
      if den <= 0 {
        0
      } else {
        (numerator + den - 1).div_euclid(den)
      }
    })
  }
}

impl Shift {
  /// What libavformat makes of a packet of `track` — its time judged `at`,
  /// its decode time `dts`, its stream's earliest `lowest`, each in ticks of
  /// `time_base`: the shift after it, or why the container would write it
  /// where it may not, which only a packet after the first write can be —
  /// one before it the shift lifts: before `floor`, the earliest the
  /// container writes then, none where it writes any time; or FLV's before
  /// the first packet FLV wrote, compared in ticks as FLV compares them
  /// (`flvenc.c` 1270), every FLV stream's milliseconds (1074).
  fn take(
    &self,
    step: ShiftStep,
    (at, dts, lowest): (i64, i64, i64),
    floor: Option<i128>,
    time_base: Timebase,
  ) -> Result<ShiftStep, Early> {
    let below = i128::from(at) - i128::from(lowest);
    let now = step.now;
    if now.written {
      let lift = now.lift(time_base);
      if floor.is_some_and(|floor| i128::from(at) - floor + lift < 0) {
        return Err(Early::BeforeEarliest);
      }
      if now.first_floor
        && now
          .first
          .is_some_and(|first| i128::from(dts) + lift < first)
      {
        return Err(Early::BeforeFirst);
      }
      return Ok(step);
    }
    let mut next = step;
    if below < 0 {
      let instant = Timestamp::new(i64::try_from(below).unwrap_or(i64::MIN), time_base);
      next.now.earliest = Some(
        next
          .now
          .earliest
          .map_or(instant, |earliest| earliest.min(instant)),
      );
    }
    if let Some(Some(_)) = self.held.get(step.track) {
      next.last_us = Some(micros(dts, time_base));
    }
    let decoded = Timestamp::new(dts, time_base);
    next.now.head = Some(next.now.head.map_or(decoded, |head| head.min(decoded)));
    next.now.written = next.now.passthrough || self.flushes(next);
    if next.now.written {
      // The first packet the container writes: the head, moved.
      next.now.first = next
        .now
        .head
        .map(|head| i128::from(head.pts()) + next.now.lift(head.timebase()));
    }
    Ok(next)
  }

  /// Whether the interleaving, holding what it holds — the step's track's
  /// holding as the step leaves it — writes its first packet
  /// (`ff_interleave_packet_per_dts`, `mux.c` 939–1003): as many streams
  /// hold one as it interleaves; or each that holds none may be lacked, and
  /// the packets held span more than `max_interleave_delta` — its default,
  /// the context keeping it — the subtitles' left aside.
  fn flushes(&self, step: ShiftStep) -> bool {
    let streams = self.held.iter().enumerate().filter_map(|(index, held)| {
      let mut held = (*held)?;
      if index == step.track
        && let Some(last) = step.last_us
      {
        held.last_us = Some(last);
      }
      Some(held)
    });
    let holding = streams
      .clone()
      .filter(|held| held.last_us.is_some())
      .count();
    let interleaved = streams.clone().filter(|held| held.interleaved).count();
    if holding == interleaved {
      return true;
    }
    let lacking = streams
      .clone()
      .filter(|held| held.last_us.is_none() && held.may_lack)
      .count();
    let Some(head) = step
      .now
      .head
      .map(|head| micros(head.pts(), head.timebase()))
    else {
      return false;
    };
    interleaved == holding + lacking
      && streams
        .filter(|held| !held.subtitle)
        .filter_map(|held| held.last_us)
        .any(|last| last - head > INTERLEAVE_DELTA_MICROSECONDS)
  }
}

/// The video codecs Matroska writes with ids of its own
/// (`ff_mkv_codec_tags`, `matroska.c` 80–105), JPEG 2000 but written in VFW
/// mode (`matroskaenc.c` 2027–2030); RealVideo 1.0 to 3.0 are refused at open.
const MATROSKA_NATIVE_VIDEO: [CodecId; 23] = [
  CodecId::AV1,
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_AVS2 as i32),
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_AVS3 as i32),
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_DIRAC as i32),
  CodecId::FFV1,
  CodecId::MJPEG,
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_MPEG1VIDEO as i32),
  CodecId::MPEG2VIDEO,
  CodecId::MPEG4,
  CodecId::H264,
  CodecId::HEVC,
  CodecId::VVC,
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_MSMPEG4V3 as i32),
  CodecId::PRORES,
  CodecId::RV10,
  CodecId::RV20,
  CodecId::RV30,
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_RV40 as i32),
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_SNOW as i32),
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_THEORA as i32),
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_RAWVIDEO as i32),
  CodecId::VP8,
  CodecId::VP9,
];

/// `AV_CODEC_ID_SMPTE_2038`, data libavformat's interleaving neither counts
/// nor waits on (`mux.c` 327–329, 959–963).
const SMPTE_2038: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_SMPTE_2038 as i32);

/// The video codecs of no native Matroska id that Matroska writes in
/// QuickTime mode, of their presentation times (`matroskaenc.c` 2063–2071
/// in FFmpeg 9.0.1): those `ff_codec_movvideo_tags` names (`isom_tags.c`)
/// and `ff_codec_bmp_tags` does not (`riff.c`), raw video aside, and SVQ1,
/// SVQ3 and Cinepak, which both name. Every other video codec of no native
/// id is written in VFW mode, of its decode times (2072–2077), JPEG 2000's
/// whatever the tables say (2027–2030). Made of the three tables by script
/// (R24, Codex R23 [high]).
const MATROSKA_QT_VIDEO: [CodecId; 27] = {
  use ffmpeg_next::ffi::AVCodecID as Id;
  [
    CodecId::from_raw(Id::AV_CODEC_ID_8BPS as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_AIC as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_APV as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_AVRP as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_AVUI as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_CDTOONS as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_CINEPAK as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_DNXHD as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_DXV as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_EXR as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_GIF as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_HAP as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_LCEVC as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_MEDIA100 as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_MJPEGB as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_PIXLET as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_PRORES_RAW as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_QDRAW as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_QTRLE as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_SGI as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_SGIRLE as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_SHEERVIDEO as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_SMC as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_SVQ1 as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_SVQ3 as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_TARGA_Y216 as i32),
    CodecId::from_raw(Id::AV_CODEC_ID_TIFF as i32),
  ]
};

/// The end a container sums, in `int64_t`, of each packet it writes (R24,
/// Codex R23 [high]): a sum that would leave `int64_t` is a signed
/// overflow, undefined, refused at the packet by name, the packet untouched
/// — exactly where the sum overflows, of the times libavformat hands the
/// container, moved by its shift, and the duration it hands
/// ([`handed_duration`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EndSum {
  /// Matroska and WebM (`mkv_write_packet_internal`, `matroskaenc.c`
  /// 3134–3195 in FFmpeg 9.0.1): the time the track writes — its decode
  /// time in VFW mode, else its presentation time (3137) — its codec delay
  /// added (3144; 2089–2104), then the duration handed, zero of a negative
  /// one (3134, 3194–3195): past `INT64_MAX`, the first sum
  /// [`FfmpegMuxRefusal::TimeWraps`], the second
  /// [`FfmpegMuxRefusal::DurationTooLong`]. Of no audio packet without
  /// bytes, which Matroska never writes (3264–3266).
  Matroska {
    /// The track's codec delay, in its ticks ([`matroska_codec_delay`]).
    delay: i64,
    /// The least time, its codec delay added, refused as a block's: a
    /// cluster opened there would take a later audio time below zero past
    /// `INT64_MIN` in `mkv_write_packet`'s cluster time (3214–3219) — a
    /// bound, ruled (R25), `INT64_MAX + 2` less the file's largest codec
    /// delay, where it is 2 ticks or more.
    top: Option<i128>,
    /// Whether the track writes its decode times: VFW mode.
    by_dts: bool,
    /// The latest end the trailer's DURATION tag counts, in the track's
    /// ticks ([`matroska_tag_room`]; R27, Codex R26 [high]).
    tag: i128,
  },
  /// FLV's file duration (`flvenc.c` 1455–1456): of a video or audio tag,
  /// its presentation time, the delay — the decode time of the first tag
  /// it wrote, negated (1267–1268) — and the duration handed. The first sum
  /// lies within FLV's 31 bits of milliseconds and its composition time's
  /// 24 ([`FfmpegMuxRefusal::TimeWraps`],
  /// [`FfmpegMuxRefusal::PresentationOffset`]); the second, past
  /// `INT64_MAX`, [`FfmpegMuxRefusal::DurationTooLong`].
  Flv,
}

/// libavformat's count of the decode time after each packet of a stream,
/// `priv_pts` (`compute_muxer_pkt_fields`, `mux.c` 571–599 in FFmpeg
/// 9.0.1; `frac_add`, 75–92; `init_pts`, 383–410), summed in `int64_t` of
/// every packet any container is handed: past `INT64_MAX` a signed
/// overflow, undefined, refused ([`FfmpegMuxRefusal::TimeWraps`]; R24, the
/// re-audit of signed arithmetic).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NextDts {
  /// A video stream's: a tick after the packet's decode time.
  Video,
  /// An audio stream's: the packet's samples, as libavcodec counts them
  /// (`av_get_audio_frame_duration2`), after its decode time — `scale` ×
  /// samples over `den`, the time base's denominator and its numerator ×
  /// the sample rate, the remainder carried from packet to packet,
  /// starting at half of `den`.
  Audio { den: i128, scale: i128 },
}

/// The rows of the packet-rule table one track's packets meet in its
/// container, settled at open from the container and the stream's own
/// parameters ([`PacketRules::settle`]); each is refused by name, the
/// packet untouched, before libavformat is handed anything.
#[derive(Debug, Clone, Copy, Default)]
struct PacketRules {
  /// MP4's `check_pkt` and composition-offset rules: a decode time at
  /// least `i32::MAX` ticks after the last, a duration past `i32::MAX`,
  /// a presentation more than `i32::MAX` after its decode.
  mp4: bool,
  /// The earliest time the container writes without moving every stream.
  earliest: Option<Earliest>,
  /// Whether a time before it is refused here, where this muxer does not
  /// mirror libavformat's shift ([`Shift`]) — and whether a decode time is
  /// judged too, where the shift may judge either.
  before_zero: Option<BeforeZero>,
  /// A negative duration is refused: a subtitle's outside Matroska and
  /// WebM, which libavformat hands the container as it is
  /// ([`FfmpegMuxRefusal::NegativeDuration`]); any other libavformat or
  /// the container writes as zero, or as libavformat's guess: reported.
  negative_duration: bool,
  /// An empty packet is dropped.
  no_empty: bool,
  /// A packet of no payload carrying new extradata is a configuration the
  /// container takes ([`Learned::writes`]): MP4's MPEG-4 ALS, AAC, AV1 and
  /// FLAC rewrite the current sample description's configuration with it
  /// (`movenc.c` 7412–7428), Matroska's AAC and FLAC the track's
  /// CodecPrivate (`matroskaenc.c` 3065–3097), and neither writes a sample
  /// or a block of it (7431–7441; 3266–3268).
  takes_config: bool,
  /// The stream reorders, and the container makes up or refuses a
  /// missing presentation time.
  needs_pts: bool,
  /// AAC whose configuration is stated must be raw: no ADTS header.
  raw_aac: bool,
  /// libavformat marks every packet of the codec a key frame: its
  /// descriptor counts every frame one ([`CodecId::intra_only`]).
  marks_key: bool,
  /// The container writes every sample of the track as a key frame: MP4's
  /// audio track but TrueHD's, MPEG-H 3D Audio's and USAC AAC's, which has
  /// no sync-sample table, and its subtitle and data tracks (`movenc.c`
  /// 3412–3418); a Matroska or WebM subtitle track (`matroskaenc.c`
  /// 3132–3133).
  all_sync: bool,
  /// MP4: the track has a sync-sample table where some but not all of its
  /// samples are key frames, and none where none is (`movenc.c` 3417).
  syncs: bool,
  /// MP4 PCM: the bytes of one frame.
  frame_bytes: Option<u32>,
  /// AV1: the OBUs are parsed.
  obus: bool,
  /// Matroska WavPack: the blocks are parsed.
  wavpack: bool,
  /// MP4 `mov_text`: the empty samples MP4 writes around the cues
  /// (table C″).
  mov_text: bool,
  /// MP4: skip-samples side data is applied, with the codec's frame size
  /// and sample rate.
  skip_samples: Option<(i32, i32)>,
  /// Matroska FLAC: the STREAMINFO length new extradata must keep.
  streaminfo_len: Option<usize>,
  /// Matroska ProRes: each packet opens on its frame's atom.
  prores: bool,
  /// Matroska and WebM WebVTT: each cue reads back from its lines.
  webvtt: bool,
  /// MP4 AC-3 and E-AC-3: each packet is one MP4's AC-3 handling writes,
  /// and how it takes them.
  ac3: Option<Ac3Rules>,
  /// Matroska and WebM video: HDR10+ and APP5 side data is a struct the
  /// writer serializes whole (table A of the census), judged against the
  /// linked libavutil's struct sizes, resolved at open (R18, Codex R17).
  hdr_metadata: Option<LinkedSizes>,
  /// MP4, Matroska and WebM: the packets are rewritten from Annex B to
  /// length prefixes, which the rewriter counts in an `int`.
  length_prefixed: bool,
  /// The record and the rewrite are this muxer's own, where they are
  /// ([`OwnRecords`]).
  own: Option<OwnRecords>,
  /// Matroska and WebM: each block fits a cluster's buffer.
  matroska_block: bool,
  /// MP4 TTML from libavcodec's TTML encoder: the bytes the joined
  /// document takes beside its paragraphs ([`ttml_document_frame`]).
  ttml_document: Option<u64>,
  /// What new extradata the container takes on the track (table C).
  new_extradata: ExtradataRule,
  /// The configuration writer the container calls for the track and
  /// ignores the answer of ([`Writer`]; R10, Codex R9 [high]): judged on
  /// new extradata (above), on the configuration FLV's
  /// `extract_extradata` makes of a packet, and on MP4's first VP9 sample
  /// where the track states no configuration.
  writer: Option<Writer>,
  /// MP4's VP9 of no configuration: the first sample MP4 writes is its
  /// configuration, which its `vpcC` reads (`movenc.c` 7024–7041).
  sample_configures: bool,
  /// What the container writes of each packet beside its bytes, where its
  /// rules are table H's ([`Audited::written`]).
  fields: Option<Written>,
  /// ADTS: the configuration the track states, as the muxer starts.
  adts: Option<AdtsMirror>,
  /// WAV: the most bytes of packets the file takes before its size passes
  /// what its RIFF header counts ([`PayloadRule::FileSize`]).
  file_bytes: Option<u64>,
  /// WAV and Wave64 of every codec tag but integer PCM's: the most samples
  /// the fact chunk counts at the trailer — the presentation span with the
  /// last packet's duration, cut past WAV's 32 bits with `rf64` never, its
  /// default (`wav_write_trailer`, `wavenc.c` 448–462), Wave64's 64 bits
  /// past none (608–616) — which its reader takes as the stream's length
  /// ([`PayloadRule::FileSize`]); the last packet's duration kept in an
  /// `int` beside it (82, 412; [`FfmpegMuxRefusal::DurationTooLong`]).
  /// Each of its own header's extrema ([`FactChunk`]; R29, Codex R28
  /// [high]).
  fact_samples: Option<FactChunk>,
  /// A raw stream's codec whose configuration the track states and the
  /// muxer does not write, so that its first packet must carry it in band
  /// ([`PayloadRule::InBandConfiguration`]): H.264's and HEVC's but where
  /// the filter the first packet inserts writes the parameter sets.
  in_band: Option<CodecId>,
  /// H.264 or HEVC into a raw stream, which writes each packet as it is:
  /// one not opening on a start code that no filter converts is written
  /// length-prefixed into an Annex B stream ([`PayloadRule::StartCode`]).
  start_codes: bool,
  /// The length of the one configuration a configuration's packet carries
  /// ([`PacketRules::takes_config`]), where only one is taken: raw FLAC's
  /// STREAMINFO (`flac_write_audio_packet`, `flacenc.c` 283–301).
  config_bytes: Option<usize>,
  /// The bits the container counts a decode time in, as it writes it —
  /// moved by libavformat's shift — past which it writes it cut: FLV's 31
  /// ([`FfmpegMuxRefusal::TimeWraps`]).
  dts_field: Option<u32>,
  /// The bits, signed, a composition offset is written in where it is not
  /// MP4's: FLV's 24 ([`FfmpegMuxRefusal::PresentationOffset`]).
  offset_bits: Option<u32>,
  /// FLV: the tag its packets are written in ([`FlvTag`]).
  flv_tag: Option<FlvTag>,
  /// FLV AAC with no configuration and its automatic filter: the first
  /// packet must bring one ([`PayloadRule::ConfigurationAbsent`]).
  configuration_absent: bool,
  /// The MOV family, of no fragments: a constant-size audio track's bytes
  /// a sample ([`mp4_sample_size`]), by which MP4 counts the samples of a
  /// packet — its place on the track's timeline, and the count
  /// [`PayloadRule::SampleCount`] judges.
  mp4_constant: Option<u64>,
  /// The MOV family's APV: the frame informations of each packet recorded
  /// into its `apvC` ([`PayloadRule::ApvFrameInfo`]).
  apv: bool,
  /// The MOV family's Opus: each sample's roll distance counted
  /// ([`PayloadRule::RollDistance`]).
  opus_roll: bool,
  /// The duration libavformat hands a packet that states none
  /// (`guess_pkt_duration`, `mux.c` 605–633), as the track's rules take it
  /// ([`Guess`]): WAV's fact chunk counts it.
  guessed: Option<Guess>,
  /// The end the container sums of each packet it writes ([`EndSum`]).
  end_sum: Option<EndSum>,
  /// Whether libavformat interleaves two streams or more, whose delay it
  /// counts in microseconds (R25).
  interleaves: bool,
  /// libavformat's count of the decode time after each packet
  /// ([`NextDts`]).
  next_dts: Option<NextDts>,
  /// MPEG-TS: what it does with the track's packets ([`TsRules`]).
  ts: Option<TsRules>,
  /// MPEG-TS: what it sums the track's PES payloads in ([`TsPes`]).
  ts_pes: Option<TsPes>,
  /// MPEG-TS: every decode time within its clock's room
  /// ([`FfmpegMuxRefusal::TimeWraps`]).
  ts_clock: bool,
  /// MPEG-TS: the period of its clock reference, in 27 MHz ticks, where the
  /// track's stream is the one it writes the reference on
  /// ([`ts_pcr_period`]; R26, Codex R25 [high]).
  ts_pcr_period: Option<i64>,
  /// AVIF: the track's samples counted against the buffer they are written
  /// into ([`PayloadRule::FragmentSize`]).
  buffered: bool,
  /// IVF: the file's frames, which its trailer writes in its header's 32
  /// bits ([`PayloadRule::FrameCount`]; R21, census R20-5).
  ivf: bool,
  /// The MOV family's modes that write an edit list — all but AVIF's —
  /// whose media time, of version 0, the track's first decode time
  /// negated, is written in 32 bits ([`FfmpegMuxRefusal::TimeWraps`]; R21,
  /// census R20-5), and whose span below zero is written wrapped
  /// ([`FfmpegMuxRefusal::NegativeSpan`]): judged at `finish`, of the whole
  /// track ([`EditSpan`]; R22).
  edit_list: bool,
  /// The MOV family: how it writes a sample of each packet it is handed,
  /// which its trailer counts the track's average bit rate of
  /// ([`SampleRule`]; R22, Codex R21 2).
  sample: SampleRule,
}

/// How the MOV family writes a sample of a packet it is handed, by the
/// track's codec and the sample description in use (`ff_mov_write_packet`,
/// `movenc.c` 7083–7232 in FFmpeg 9.0.1): the bytes its trailer counts the
/// track's average bit rate of ([`mp4_sample_bytes`]; R22, Codex R21 2).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum SampleRule {
  /// As it is handed — after the track's automatic filter, AAC's ADTS
  /// header stripped, VP9's hidden frames joined (7230–7232).
  #[default]
  AsIs,
  /// H.264 and LCEVC: its Annex B units behind 4-byte lengths, where the
  /// description in use does not open with an `avcC`'s or `lvcC`'s
  /// version, 1 (`ff_nal_parse_units`, 7083–7101, 7141–7158).
  NotRecord,
  /// HEVC and VVC: its units behind 4-byte lengths, where the description
  /// in use is Annex B of more than 6 bytes; HEVC's parameter sets dropped
  /// under `hvc1` (`ff_hevc_annexb2mp4`, `ff_vvc_annexb2mp4`, 7102–7140).
  AnnexB {
    /// HEVC under `hvc1`.
    parameter_sets_dropped: bool,
  },
  /// AV1: its temporal delimiters, redundant frame headers, tile lists and
  /// padding dropped (`ff_av1_filter_obus`, 7159–7173).
  Obus,
  /// EIA-608: a `cdat` box of its 0xFC triples' bytes (7182–7197).
  Cdat,
  /// APV: behind its 4-byte size (7198–7203).
  Apv,
}

impl SampleRule {
  /// The rule of a MOV-family track of `codec`, `hvc1` its tag.
  fn of(codec: CodecId, hvc1: bool) -> Self {
    if codec == CodecId::H264 || codec == CodecId::LCEVC {
      Self::NotRecord
    } else if codec == CodecId::HEVC {
      Self::AnnexB {
        parameter_sets_dropped: hvc1,
      }
    } else if codec == CodecId::VVC {
      Self::AnnexB {
        parameter_sets_dropped: false,
      }
    } else if codec == CodecId::AV1 {
      Self::Obus
    } else if codec == EIA_608 {
      Self::Cdat
    } else if codec == CodecId::APV {
      Self::Apv
    } else {
      Self::AsIs
    }
  }
}

/// EIA-608 captions, which the base names no constant for.
const EIA_608: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_EIA_608 as i32);

/// The bytes the MOV family writes of a sample of `bytes` — `out` of them
/// as the track's automatic filter puts them out — by `rule`, the sample
/// description in use `description` (`ff_mov_write_packet`, `movenc.c`
/// 7083–7232 in FFmpeg 9.0.1; R22, Codex R21 2), exactly.
fn mp4_sample_bytes(rule: SampleRule, description: &[u8], bytes: &[u8], out: u64) -> u64 {
  match rule {
    SampleRule::AsIs => out,
    SampleRule::NotRecord if description.first().is_some_and(|&first| first != 1) => {
      nal_rewritten_bytes(bytes)
    }
    SampleRule::AnnexB {
      parameter_sets_dropped,
    } if description.len() > 6 && annex_b(description) => {
      if parameter_sets_dropped {
        hevc_units_kept_bytes(bytes)
      } else {
        nal_rewritten_bytes(bytes)
      }
    }
    SampleRule::NotRecord | SampleRule::AnnexB { .. } => out,
    SampleRule::Obus => obus_kept_bytes(bytes),
    SampleRule::Cdat => cdat_bytes(bytes),
    SampleRule::Apv => out + 4,
  }
}

/// The bytes `ff_hevc_annexb2mp4` writes of `bytes` under `hvc1`
/// (`hevc.c` 1203–1250 in FFmpeg 9.0.1): the packet's units rewritten
/// behind 4-byte lengths ([`nal_rewritten_bytes`]), then walked while
/// more than 4 bytes are left — an empty last unit's length the last 4 —
/// each unit kept behind its length but a VPS, an SPS or a PPS, its type
/// read from the byte after its length: an empty unit's, the next one's
/// length's first.
fn hevc_units_kept_bytes(bytes: &[u8]) -> u64 {
  nal::rewritten_len(bytes, nal::Kept::HevcSample)
}

/// The bytes `ff_av1_filter_obus` writes of `bytes` (`av1.c` 33–81 in
/// FFmpeg 9.0.1): every OBU but a temporal delimiter, a redundant frame
/// header, a tile list and padding, header and payload, as libavcodec's
/// `parse_obu_header` reads it ([`obu_header`]); a packet it fails to parse
/// is refused before ([`PayloadRule::Obus`]).
fn obus_kept_bytes(bytes: &[u8]) -> u64 {
  let mut rest = bytes;
  let mut kept = 0_u64;
  while let Some(obu) = obu_header(rest) {
    if !matches!(obu.kind, 2 | 7 | 8 | 15) {
      kept += obu.len as u64;
    }
    rest = &rest[obu.len..];
  }
  kept
}

/// The bytes MP4 writes of an EIA-608 packet of `bytes` (`movenc.c`
/// 7182–7197): a `cdat` box, 8 bytes and 2 for each triple opening with
/// 0xFC.
fn cdat_bytes(bytes: &[u8]) -> u64 {
  8 + 2
    * bytes
      .iter()
      .step_by(3)
      .filter(|&&first| first == 0xFC)
      .count() as u64
}

/// What the MOV family's trailer counts a track's average bit rate of
/// (`compute_avg_bitrate`, `movenc.c` 703–712 in FFmpeg 9.0.1; R22, Codex
/// R21 2): the bytes of every sample it wrote (`cluster[i].size`, 7246),
/// and `track_duration` — the last sample's decode time and its duration
/// as MP4 was handed it, from the first sample's decode time, `start_dts`
/// (7289–7290, 7321).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Mp4Counts {
  bytes: u128,
  start: Option<i64>,
  end: i128,
}

impl Mp4Counts {
  /// The counts after a sample of `bytes`, at `dts` of `duration` ticks.
  fn with(self, bytes: u64, dts: i64, duration: i128) -> Self {
    Self {
      bytes: self.bytes + u128::from(bytes),
      start: Some(self.start.unwrap_or(dts)),
      end: i128::from(dts) + duration,
    }
  }

  /// `track_duration`: zero before the first sample.
  fn duration(self) -> i128 {
    self.start.map_or(0, |start| self.end - i128::from(start))
  }
}

/// The MOV family's edit list of a track, as `ff_mov_write_packet` counts
/// it sample by sample (`movenc.c` 7289–7333 in FFmpeg 9.0.1; R22, the
/// census of exactness), in the stream's ticks as libavformat hands them:
/// the first sample's decode time (`start_dts`, `cluster[0]`); `start_cts`,
/// the first sample's presentation offset, or a later one's of a decode
/// time not after zero where smaller (7324–7325); `end_pts`, the latest
/// end of a sample — its decode time, its offset and its duration, past the
/// skip samples MP4 reads (7311–7320, 7326–7331); and `elst_end_pts`, that
/// end as of the last sample not marked discarded, zero before one — the
/// track's own field, zeroed with it (7332–7333). Judged at `finish`
/// ([`CarrierMuxer::edit_lists_refused`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct EditSpan {
  first: Option<i128>,
  start_cts: i128,
  end: i128,
  elst_end: i128,
}

impl EditSpan {
  /// The span after a sample at `dts`, presented `cts` after it, of
  /// `duration` ticks as its end counts them, marked discarded where
  /// `discard` says so.
  fn with(self, dts: i128, cts: i128, duration: i128, discard: bool) -> Self {
    let end_here = dts + cts + duration;
    let (start_cts, end) = match self.first {
      None => (cts, end_here),
      Some(_) => (
        if dts <= 0 && self.start_cts > cts {
          cts
        } else {
          self.start_cts
        },
        self.end.max(end_here),
      ),
    };
    Self {
      first: Some(self.first.unwrap_or(dts)),
      start_cts,
      end,
      elst_end: if discard { self.elst_end } else { end },
    }
  }
}

/// `av_rescale_rnd(a, b, c, AV_ROUND_UP)` where `up`, else of
/// `AV_ROUND_DOWN` (`libavutil/mathematics.c` 58–130 in FFmpeg 9.0.1): `a`
/// by `b` over `c`, rounded toward positive or negative infinity, a value
/// below zero by the opposite rounding of its magnitude, negated; a result
/// past `INT64_MAX` answered `INT64_MIN`.
fn rescale_rounded(a: i128, b: i128, c: i128, up: bool) -> i128 {
  let product = a.saturating_mul(b);
  let (quotient, remainder) = (product.div_euclid(c), product.rem_euclid(c));
  let rounded = if up && remainder != 0 {
    quotient + 1
  } else {
    quotient
  };
  if (-i128::from(i64::MAX)..=i128::from(i64::MAX)).contains(&rounded) {
    rounded
  } else {
    i128::from(i64::MIN)
  }
}

/// What MPEG-TS does with a track's packets (`mpegts_write_packet_internal`,
/// `mpegtsenc.c` 1869–2240).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TsRules {
  /// H.264, HEVC or VVC: each packet opens on a start code, five bytes at
  /// least, where no filter converts it (`check_h26x_startcode`,
  /// 1777–1792); and is written behind an access unit delimiter where its
  /// picture carries none, and an IDR picture behind the configuration
  /// where it carries no parameter set, summed in an `int`
  /// ([`ts_prefixed_bytes`]; R20, r2).
  StartCodes {
    /// How MPEG-TS reads a unit's type.
    video: TsVideo,
    /// The bytes of the configuration MPEG-TS puts before an IDR picture:
    /// the stream's, where its first three bytes read as at most 1 — a
    /// start code's, or zeros — else none (1912–1918, 2009–2015,
    /// 2042–2048).
    extradd: u64,
  },
  /// AAC: two bytes at least; a packet opening on twelve set bits — an
  /// ADTS frame's sync word — written as it is; any other put behind an
  /// ADTS header the configuration makes, within its 13 bits, by this muxer
  /// itself, which MPEG-TS then takes as it is (R20, r3; [`AdtsFraming`]) —
  /// or, with no configuration, refused: MPEG-TS would write it as it is,
  /// unreadable (1969–2004).
  Aac {
    /// Whether the track states its configuration.
    configured: bool,
    /// What each frame's header holds of it, where ADTS takes it.
    fields: Option<AdtsFields>,
  },
  /// Opus: two bytes at least (2072–2075); a packet of no control header
  /// of its own written behind one, its size summed in an `int`
  /// ([`opus_control_bytes`]; R20, r2).
  Opus {
    /// The stream's sample rate, which MPEG-TS counts an end trim in.
    rate: i32,
    /// The start trim MPEG-TS writes into the first control headers, at
    /// 48 kHz: the stream's initial padding counted in an `int` at open
    /// (1277–1279), exactly — a padding whose count wraps refused
    /// ([`MuxOpenError::InitialPaddingTooLong`]).
    trim: i64,
  },
}

/// How MPEG-TS reads an H.264, HEVC or VVC unit's type from the state
/// `avpriv_find_start_code` leaves (`mpegtsenc.c` 1866–1868).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TsVideo {
  H264,
  Hevc,
  Vvc,
}

/// What MPEG-TS sums a track's PES payloads in, an `int`
/// ([`PayloadRule::PesSize`]; R20, r2): the PES packet length its header
/// counts, of the payload, the header's PTS and DTS, and three bytes
/// (`mpegts_write_pes`, `mpegtsenc.c` 1623–1669); and an audio track's
/// payload held for the next packet beside it (2205).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TsPes {
  /// An audio track, whose packets of at most [`TS_PES_PAYLOAD_BYTES`] are
  /// held and written with the next one's PES packet, the next one summed
  /// beside them first (2205–2236).
  audio: bool,
  /// Whether libavformat leaves a packet of no presentation time without
  /// one: the stream's video delay past zero (`mux.c` 531–532).
  delayed: bool,
}

/// MPEG-TS's PES payload size, its option's default as its start rounds it
/// (`mpegtsenc.c` 139, 1134): an audio packet of at most this many bytes is
/// held for the next.
const TS_PES_PAYLOAD_BYTES: u64 = 2930;

/// Whether an Annex B filter converts the track's packets, inserted at this
/// packet or before: MPEG-TS's `h264_mp4toannexb`, `hevc_mp4toannexb` or
/// `vvc_mp4toannexb` (`mpegtsenc.c` 2310–2334).
fn ts_annexb_filter(step: Step, state: &TrackState) -> bool {
  [step.inserted, state.filter.named()]
    .into_iter()
    .flatten()
    .any(|filter| {
      matches!(
        filter,
        AutomaticFilter::H264Mp4ToAnnexB
          | AutomaticFilter::HevcMp4ToAnnexB
          | AutomaticFilter::VvcMp4ToAnnexB
      )
    })
}

/// The bytes of the configuration `config` MPEG-TS puts before an IDR
/// picture that carries no parameter set (1912–1918, 2009–2015,
/// 2042–2048): all of them, where its first three bytes — read on into
/// the zeroed padding — come to at most 1, else none.
fn ts_extradd(config: &[u8]) -> u64 {
  let byte = |at: usize| u32::from(config.get(at).copied().unwrap_or(0));
  if !config.is_empty() && (byte(0) << 16 | byte(1) << 8 | byte(2)) <= 1 {
    config.len() as u64
  } else {
    0
  }
}

/// The start trim MPEG-TS makes of an Opus stream's initial padding
/// `padding` at its sample rate `rate` (`mpegts_init`, `mpegtsenc.c`
/// 1277–1279): `padding * 48000 / rate`, of `int`s, exactly — a padding
/// whose product wraps is refused at open
/// ([`MuxOpenError::InitialPaddingTooLong`]; [`OPUS_TS_PADDING`]), and
/// libavformat refuses a rate of none first (`init_muxer`, `mux.c`
/// 237–242).
fn opus_ts_trim(padding: i32, rate: i32) -> i64 {
  if rate > 0 {
    i64::from(padding) * 48_000 / i64::from(rate)
  } else {
    0
  }
}

/// The initial paddings MPEG-TS counts an Opus stream's start trim of at
/// 48 kHz in an `int` (R20, part 2b-i, ruled: a length that wraps is
/// refused): `initial_padding * 48000`, a signed overflow — undefined, the
/// trim then any — past `INT_MAX`, or below `INT_MIN` (`mpegts_init`,
/// `mpegtsenc.c` 1277–1279): at most 44 739 samples either way.
const OPUS_TS_PADDING: core::ops::RangeInclusive<i32> = (i32::MIN / 48_000)..=(i32::MAX / 48_000);

/// `avpriv_find_start_code` (`libavcodec/utils.c` 941–973 in FFmpeg
/// 9.0.1) over `bytes` from `at`, `state` the last four bytes read: the
/// place past the byte after the next start code — its first byte, its
/// type's — or the end, `state` then the four bytes before it.
fn find_start_code(bytes: &[u8], mut at: usize, state: &mut u32) -> usize {
  let end = bytes.len();
  if at >= end {
    return end;
  }
  for _ in 0..3 {
    let tmp = *state << 8;
    *state = tmp + u32::from(bytes[at]);
    at += 1;
    if tmp == 0x100 || at == end {
      return at;
    }
  }
  while at < end {
    if bytes[at - 1] > 1 {
      at += 3;
    } else if bytes[at - 2] != 0 {
      at += 2;
    } else if bytes[at - 3] != 0 || bytes[at - 1] != 1 {
      at += 1;
    } else {
      at += 1;
      break;
    }
  }
  let at = at.min(end) - 4;
  *state = u32::from_be_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
  at + 4
}

/// The bytes MPEG-TS writes of the H.264, HEVC or VVC packet `bytes` as
/// its PES payload — the packet as it reaches it, a key frame where `key`,
/// the configuration adding `extradd` bytes to an IDR picture
/// ([`ts_extradd`]) — summed in an `int` (`mpegts_write_packet_internal`,
/// `mpegtsenc.c` 1907–1966, 2006–2037, 2039–2070; R20, r2), each walk of
/// `avpriv_find_start_code` ([`find_start_code`]) as MPEG-TS reads a type
/// of its state. H.264's walk stops at an IDR or another slice, at its
/// end, or at a delimiter where no configuration is to be added; an SPS
/// before drops the configuration, as does a picture not IDR. No
/// delimiter: one of 2 bytes put first, behind a 4-byte start code, and
/// the configuration (`h26x_prefix_aud`, 1851–1864); a delimiter and a
/// configuration: the delimiter moved first, behind a zero byte, the
/// configuration after it (1953–1966). HEVC's walk passes VPS, SPS, PPS,
/// SEI and the other types from 32 up, a VPS dropping the configuration,
/// a picture not of the random access types 16 to 23 too; VVC's walk the
/// types from 12 up, a VPS dropping it, a picture of 12 or more too —
/// its type read of the state's bits 11 to 15, the start code's own 1 for
/// the first unit, type 0 — and each, its last type no delimiter, a
/// delimiter of 3 bytes put first behind a 4-byte start code, and the
/// configuration.
fn ts_prefixed_bytes(video: TsVideo, bytes: &[u8], key: bool, extradd: u64) -> u64 {
  let size = bytes.len() as u64;
  let end = bytes.len();
  let mut extradd = if key { extradd } else { 0 };
  let mut state = u32::MAX;
  let mut at = 0;
  match video {
    TsVideo::H264 => {
      let mut found = false;
      loop {
        at = find_start_code(bytes, at, &mut state);
        let kind = state & 0x1F;
        if kind == 7 {
          extradd = 0;
        }
        if kind == 9 {
          found = true;
        }
        if !(at < end && kind != 5 && kind != 1 && (extradd > 0 || !found)) {
          if kind != 5 {
            extradd = 0;
          }
          break;
        }
      }
      if !found {
        size + 4 + 2 + extradd
      } else if extradd != 0 {
        size + 1 + extradd
      } else {
        size
      }
    }
    TsVideo::Hevc => loop {
      at = find_start_code(bytes, at, &mut state);
      let kind = (state & 0x7E) >> 1;
      if kind == 32 {
        extradd = 0;
      }
      if !(at < end && kind != 35 && kind >= 32) {
        if !(16..24).contains(&kind) {
          extradd = 0;
        }
        break if kind != 35 {
          size + 4 + 3 + extradd
        } else {
          size
        };
      }
    },
    TsVideo::Vvc => loop {
      at = find_start_code(bytes, at, &mut state);
      let kind = (state >> 11) & 0x1F;
      if kind == 14 {
        extradd = 0;
      }
      if !(at < end && kind != 20 && kind >= 12) {
        if kind >= 12 {
          extradd = 0;
        }
        break if kind != 20 {
          size + 4 + 3 + extradd
        } else {
          size
        };
      }
    },
  }
}

/// The samples of the Opus packet `bytes` as MPEG-TS counts them
/// (`opus_get_packet_samples`, `mpegtsenc.c` 1803–1849): its frames'
/// duration, of its table-of-contents byte and, for a packet of code 3,
/// its count byte; none for a packet too short to read, or of more than
/// 120 ms.
fn opus_ts_samples(bytes: &[u8]) -> i64 {
  const DURATIONS: [i64; 32] = [
    480, 960, 1920, 2880, 480, 960, 1920, 2880, 480, 960, 1920, 2880, 480, 960, 480, 960, 120, 240,
    480, 960, 120, 240, 480, 960, 120, 240, 480, 960, 120, 240, 480, 960,
  ];
  let Some(&toc) = bytes.first() else {
    return 0;
  };
  let frames = match toc & 3 {
    0 => 1,
    1 | 2 => 2,
    _ => match bytes.get(1) {
      Some(&count) => i64::from(count & 63),
      None => return 0,
    },
  };
  let duration = frames * DURATIONS[usize::from(toc >> 3)];
  if duration > 5760 { 0 } else { duration }
}

/// The bytes MPEG-TS writes of the Opus packet `bytes` as its PES payload,
/// summed in an `int` (`mpegts_write_packet_internal`, `mpegtsenc.c`
/// 2071–2140; R20, r2), and the start trim left after it: a packet whose
/// first eleven bits are not its own control header's is put behind one —
/// two bytes, a byte for each 255 of its size and one more, two for the
/// start trim where one is left (`trim`), and two for an end trim, its side
/// data's (`end_trim`) — the start trim then less the packet's samples,
/// at most ([`opus_ts_samples`]). Exact: a start trim whose count wraps is
/// refused at open (R20, part 2b-i).
fn opus_control_bytes(bytes: &[u8], trim: i64, end_trim: bool) -> (u64, i64) {
  let size = bytes.len() as u64;
  if bytes.len() >= 2 && u16::from_be_bytes([bytes[0], bytes[1]]) >> 5 == 0x3FF {
    return (size, trim);
  }
  let header = 2 + size / 255 + 1 + if trim != 0 { 2 } else { 0 } + if end_trim { 2 } else { 0 };
  let next = if trim == 0 {
    0
  } else {
    trim - trim.min(opus_ts_samples(bytes))
  };
  (size + header, next)
}

/// Whether MPEG-TS writes an end trim into an Opus packet's control
/// header, of its skip-samples side data `skip` — at least ten bytes, the
/// end's samples at the stream's rate `rate` made 48 kHz's in 32 unsigned
/// bits, not zero (`mpegtsenc.c` 2087–2093).
fn opus_ts_end_trim(skip: Option<&[u8]>, rate: i32) -> bool {
  let Some(skip) = skip.filter(|skip| skip.len() >= 10) else {
    return false;
  };
  let end = u32::from_le_bytes([skip[4], skip[5], skip[6], skip[7]]);
  rate > 0 && end.wrapping_mul(48_000) / rate as u32 != 0
}

/// What MP4 counts of a constant-size audio track's packet — PCM's — whose
/// sample table counts every sample one tick from the track's first, and
/// whose reader groups the samples into packets of its own
/// (`mov_write_stts_tag`, `movenc.c` 3241–3256; `mov_build_index`,
/// `mov.c` 5015–5100): the packet's time is its place, the samples before
/// it from the track's first packet's decode time, which the edit list
/// keeps; its duration its samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Mp4Place {
  /// The place after the packet.
  next: i128,
  /// The samples MP4 has counted after the packet.
  samples: u64,
  /// Whether the packet's decode time is not its place, which moves it and
  /// every later packet ([`Rewrite::Timeline`]).
  moved: bool,
  /// Whether the packet's duration, offered, is not its samples
  /// ([`Rewrite::Durations`]).
  durations: bool,
}

/// MP4's sample descriptions of a track, as movenc keeps them
/// (`MOVTrack.extradata`, `stsd_count`, `last_stsd_index`; `movenc.c`
/// 7024–7074, 7412–7429, 8745–8765), for [`PayloadRule::SampleDescriptions`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Descriptions {
  /// Each description's configuration, the bytes movenc compares a
  /// packet's new extradata with, VP9's first sample's the superframe its
  /// filter makes of it (R14, Codex R13 2) — `None` of DVD subtitles'
  /// first, which movenc makes of their palette (8750–8752) and compares
  /// with nothing: their new extradata is refused
  /// ([`PayloadRule::NewExtradata`]).
  entries: Vec<Option<Vec<u8>>>,
  /// The description in use, the last made or matched.
  current: usize,
}

impl Descriptions {
  /// A track's one description at its start: the stream's configuration,
  /// which the header copies (8745–8765) — none of DNxHD's — and DVD
  /// subtitles' made of their palette. AVC-Intra's tags, which it copies
  /// none of either, are refused at open.
  fn of(codec: &StreamCodec) -> Self {
    let id = codec.codec();
    let first = if id == CodecId::DVD_SUBTITLE && !codec.extradata().is_empty() {
      None
    } else if id == CodecId::DNXHD {
      Some(Vec::new())
    } else {
      Some(codec.extradata().to_vec())
    };
    Self {
      entries: vec![first],
      current: 0,
    }
  }
}

/// The configuration AAC's filter makes of the first frame it converts,
/// `bytes` its ADTS frame, as `aac_adtstoasc` writes it
/// (`aac_adtstoasc.c` 80–119), into `made`, its length answered: the
/// object type, sampling index and channel configuration of its header,
/// then — of channel configuration 0 — the program config element
/// `ff_copy_pce_data` copies (`mpeg4audio_copy_pce.h` 38–67), which fits
/// `MAX_PCE_SIZE` (its fields at most 49 bytes aligned, its comment's size
/// and 255 bytes); `None` where the frame converts not. Nothing allocated.
fn made_configuration_into(bytes: &[u8], made: &mut [u8; 2 + MAX_PCE_SIZE]) -> Option<usize> {
  made_configuration(bytes)?;
  let mut header = Bits { bytes, at: 15 };
  let crc_absent = header.read(1) == 1;
  let object_type = header.read(2) + 1;
  let sampling = header.read(4);
  header.skip(1);
  let channels = header.read(3);
  made[0] = ((object_type << 3) | (sampling >> 1)) as u8;
  made[1] = (((sampling & 1) << 7) | (channels << 3)) as u8;
  let mut len = 2;
  if channels == 0 {
    let payload = &bytes[if crc_absent { 7 } else { 9 }..];
    let mut bits = Bits {
      bytes: payload,
      at: 0,
    };
    if bits.read(3) != 5 {
      return None;
    }
    // The element's fields, copied bit for bit from its tag, then aligned
    // from their own start (`align_put_bits`), as `pce_read` reads them.
    let start = bits.at;
    bits.skip(10);
    let mut five_bit = bits.read(4) + bits.read(4) + bits.read(4);
    let four_bit = bits.read(2) + bits.read(3);
    five_bit += bits.read(4);
    for width in [4, 4, 3] {
      if bits.read(1) == 1 {
        bits.skip(width);
      }
    }
    bits.skip(usize::try_from(five_bit * 5 + four_bit * 4).ok()?);
    let mut fields = Bits {
      bytes: payload,
      at: start,
    };
    let mut put = |byte: u8| -> Option<()> {
      *made.get_mut(len)? = byte;
      len += 1;
      Some(())
    };
    let (mut byte, mut filled) = (0_u8, 0);
    for _ in start..bits.at {
      byte = (byte << 1) | fields.read(1) as u8;
      filled += 1;
      if filled == 8 {
        put(byte)?;
        (byte, filled) = (0, 0);
      }
    }
    if filled > 0 {
      put(byte << (8 - filled))?;
    }
    // `align_get_bits`, then the comment's size and its bytes.
    bits.at = bits.at.div_ceil(8) * 8;
    let comment = bits.read(8);
    put(comment as u8)?;
    for _ in 0..comment {
      put(bits.read(8) as u8)?;
    }
  }
  Some(len)
}

/// The superframe `vp9_superframe` makes of the hidden frames `held` and the
/// frame shown after them, `shown`, its every byte (`merge_superframe`,
/// `vp9_superframe.c` 52–98): the frames as they are, then the index — its
/// marker, `0xC0` and the bytes each size takes less one, shifted 3, and
/// the frames less one; each size in that many bytes, little-endian; the
/// marker again.
fn superframe_index(held: &[Vec<u8>], shown: &[u8]) -> ([u8; 2 + 8 * 4], usize) {
  let sizes = || {
    held
      .iter()
      .map(Vec::len)
      .chain(core::iter::once(shown.len()))
  };
  let largest = sizes().max().unwrap_or(0) as u32;
  // `av_log2(max) >> 3`.
  let magnitude = largest.checked_ilog2().unwrap_or(0) as usize >> 3;
  let frames = held.len() + 1;
  let marker = 0xC0 + ((magnitude as u8) << 3) + (frames as u8 - 1);
  let mut index = [0_u8; 2 + 8 * 4];
  index[0] = marker;
  let mut at = 1;
  for size in sizes() {
    let size = (size as u32).to_le_bytes();
    index[at..at + magnitude + 1].copy_from_slice(&size[..magnitude + 1]);
    at += magnitude + 1;
  }
  index[at] = marker;
  (index, at + 1)
}

/// Whether `other` is, byte for byte, the superframe `vp9_superframe` makes
/// of `held` and `shown` ([`superframe_index`]) — compared in place,
/// nothing allocated.
fn superframe_matches(held: &[Vec<u8>], shown: &[u8], other: &[u8]) -> bool {
  let (index, index_len) = superframe_index(held, shown);
  let mut rest = other;
  for part in held
    .iter()
    .map(Vec::as_slice)
    .chain([shown, &index[..index_len]])
  {
    match rest.split_at_checked(part.len()) {
      Some((head, tail)) if head == part => rest = tail,
      _ => return false,
    }
  }
  rest.is_empty()
}

/// The superframe `vp9_superframe` makes of `held` and `shown`, owned
/// ([`superframe_index`]), allocated fallibly (R15).
fn superframe_of(held: &[Vec<u8>], shown: &[u8]) -> Result<Vec<u8>, TryReserveError> {
  let (index, index_len) = superframe_index(held, shown);
  let mut frame = Vec::new();
  frame.try_reserve_exact(held.iter().map(Vec::len).sum::<usize>() + shown.len() + index_len)?;
  for part in held {
    frame.extend_from_slice(part);
  }
  frame.extend_from_slice(shown);
  frame.extend_from_slice(&index[..index_len]);
  Ok(frame)
}

/// `bytes`, owned, allocated fallibly (R15, Codex R14 3).
fn try_vec(bytes: &[u8]) -> Result<Vec<u8>, TryReserveError> {
  let mut owned = Vec::new();
  owned.try_reserve_exact(bytes.len())?;
  owned.extend_from_slice(bytes);
  Ok(owned)
}

/// Pushes `item` into room reserved for it first, the reservation's failure
/// answered (R15, Codex R14 3).
fn try_push<T>(items: &mut Vec<T>, item: T) -> Result<(), TryReserveError> {
  items.try_reserve(1)?;
  items.push(item);
  Ok(())
}

/// The bytes of the superframe `vp9_superframe` makes of `held` and
/// `shown` ([`superframe_of`]), counted.
fn superframe_len(held: &[Vec<u8>], shown: &[u8]) -> usize {
  let (_, index_len) = superframe_index(held, shown);
  held.iter().map(Vec::len).sum::<usize>() + shown.len() + index_len
}

/// The frame informations of the access unit `bytes` MP4's parse records
/// into a track's `apvC` that `recorded` holds not, nor the unit before
/// them (`ff_isom_parse_apvc`, `apv.c` 253–318), in order — read in place,
/// nothing allocated (R15, Codex R14 3).
fn apv_added<'a>(
  recorded: &'a [(u8, Vec<records::ApvFrameInfo>)],
  bytes: &'a [u8],
) -> impl Iterator<Item = (u8, records::ApvFrameInfo)> + 'a {
  let infos = records::apv_frame_infos(bytes);
  infos
    .enumerate()
    .filter(move |&(at, (kind, info))| {
      let held = recorded
        .iter()
        .find(|(entry, _)| *entry == kind)
        .is_some_and(|(_, infos)| infos.contains(&info));
      !held && !infos.take(at).any(|seen| seen == (kind, info))
    })
    .map(|(_, added)| added)
}

/// The configuration of a packet that reaches movenc, read in place: its
/// own new extradata, or the one AAC's filter makes of its first frame,
/// held on the stack ([`made_configuration_into`]). Its made variant is
/// large by design: boxing it would allocate in the judgment, which
/// allocates nothing (R15), and the value lives one write.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, Copy)]
enum Reaching<'p> {
  Side(&'p [u8]),
  Made {
    bytes: [u8; 2 + MAX_PCE_SIZE],
    len: usize,
  },
}

impl Reaching<'_> {
  fn bytes(&self) -> &[u8] {
    match self {
      Self::Side(bytes) => bytes,
      Self::Made { bytes, len } => &bytes[..*len],
    }
  }
}

/// What a packet does to its track's sample descriptions ([`Descriptions`]),
/// decided on borrowed bytes, owning nothing (R15, Codex R14 3): what the
/// commit makes of them, the step ([`DescriptionStep`]).
#[derive(Debug, Clone, Copy)]
struct DescriptionChoice<'p> {
  /// The first description made of the first sample: of the packet's
  /// bytes, VP9's the superframe its filter makes of the frames it held
  /// and them.
  first: Option<&'p [u8]>,
  /// The configuration that reaches movenc.
  reaching: Option<Reaching<'p>>,
  /// The description in use rewritten in place with it.
  overwrite: bool,
  /// A new description of it.
  append: bool,
  /// The description in use after the packet.
  current: usize,
}

/// What a packet's judgment leaves the commit to make, borrowed (R15,
/// Codex R14 3).
#[derive(Debug, Clone, Copy, Default)]
struct Choices<'p> {
  /// The MOV family: what the packet does to its sample descriptions.
  descriptions: Option<DescriptionChoice<'p>>,
  /// MP4's VP9 of no configuration: the packet is a hidden frame the
  /// filter holds before the track's first sample
  /// ([`TrackState::first_held`]).
  holds_first: bool,
  /// The MOV family's APV: the packet brings frame informations its track's
  /// `apvC` holds not ([`apv_added`]).
  apv: bool,
  /// MPEG-TS's raw AAC: what this muxer puts before the packet (R20, r3).
  adts: Option<AdtsFraming>,
  /// A track whose records are this muxer's: the rewrite its write makes
  /// of the packet's payload ([`OwnRecords`]; #94).
  rewrite: Option<Rewriting>,
  /// Such a track: the record its write makes of the packet's new
  /// extradata, by its form and its size.
  record: Option<(nal::Form, usize)>,
}

/// The rewrite this muxer's write makes of a packet's Annex B payload, its
/// units behind their lengths, in place of libavformat's own
/// ([`OwnRecords`]; #94): the units kept, and the bytes they take with
/// their lengths, counted exactly while the packet is judged — the size the
/// one packet libavformat is handed is allocated at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rewriting {
  kept: nal::Kept,
  len: u64,
}

/// What a packet's commit made of its judgment's choices, owned, for its
/// settle (R15, Codex R14 3).
#[derive(Debug, Default)]
struct Paid {
  /// The MOV family: what the packet does to its sample descriptions.
  descriptions: Option<DescriptionStep>,
  /// MP4's VP9 of no configuration: the hidden frame the filter holds.
  first_held: Option<Vec<u8>>,
  /// The MOV family's APV: the frame informations the packet adds to the
  /// track's `apvC`, by PBU type, in order.
  apv: Vec<(u8, records::ApvFrameInfo)>,
  /// The PBU types among them the track holds none of, each with room
  /// for its informations.
  apv_kinds: Vec<(u8, Vec<records::ApvFrameInfo>)>,
}

/// What a packet does to its track's sample descriptions ([`Descriptions`]):
/// judged on borrowed bytes, the refusals made before anything is
/// allocated ([`DescriptionChoice`]), owning only the configurations it
/// adds or changes — made by the commit, applied once the packet is
/// written (R14, Codex R13 1; R15, Codex R14 3).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct DescriptionStep {
  /// The first description, made of the track's first sample where it
  /// held none (7024–7041): VP9's, the superframe its filter makes of the
  /// frames it held where it held any.
  first: Option<Vec<u8>>,
  /// The description in use rewritten in place with this configuration
  /// (7412–7429).
  overwrite: Option<Vec<u8>>,
  /// A new description of this configuration (7044–7074).
  append: Option<Vec<u8>>,
  /// The description in use after the packet.
  current: usize,
}

/// What FLV writes before a packet's bytes in its tag, and whether it
/// rewrites them (`flv_write_packet`, `flvenc.c` 1229–1252, 1314–1330):
/// the flags' bytes — five for an extended codec's, two for VP6's and
/// AAC's, five for H.264's, MPEG-4's, HEVC's, AV1's, VP9's and VVC's, one
/// for another's, two more in a track past the first of its kind — and
/// three more where HEVC, VVC or such an H.264 track's packet is presented
/// at another time than it is decoded; and whether an H.264, MPEG-4, HEVC
/// or VVC track's configuration at open has each packet's start codes
/// rewritten as length prefixes ([`flv_rewrites`]) — which a packet's new
/// extradata decides again for it and the packets after it, its codec
/// kept to judge it by, and the extradata `extract_extradata` makes of a
/// packet where the track states no configuration (`extracts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FlvTag {
  flags: u64,
  composition: bool,
  rewritten: bool,
  codec: CodecId,
  extracts: bool,
  /// The bytes of its sequence header before the record
  /// ([`flv_sequence_header`]), none where FLV writes none.
  sequence: u64,
}

impl FlvTag {
  /// The tag of a track of `kind` and `codec` whose configuration is
  /// `extradata`, the `index`-th of its kind, `extracts` where
  /// `extract_extradata` makes its configuration of its packets
  /// ([`records::h2645_extracted`]).
  fn of(kind: TrackKind, codec: CodecId, extradata: &[u8], index: usize, extracts: bool) -> Self {
    let multitrack = index > 0;
    let extended_audio = ((codec == CodecId::AAC || codec == CodecId::MP3) && multitrack)
      || [CodecId::OPUS, CodecId::FLAC, CodecId::AC3, CodecId::EAC3].contains(&codec);
    let mut flags = if extended_audio {
      5
    } else if [VP6F, VP6A, VP6, CodecId::AAC].contains(&codec) {
      2
    } else if [
      CodecId::H264,
      CodecId::MPEG4,
      CodecId::HEVC,
      CodecId::AV1,
      CodecId::VP9,
      CodecId::VVC,
    ]
    .contains(&codec)
    {
      5
    } else {
      1
    };
    if multitrack && matches!(kind, TrackKind::Video | TrackKind::Audio) {
      flags += 2;
    }
    Self {
      flags,
      composition: codec == CodecId::HEVC
        || codec == CodecId::VVC
        || (codec == CodecId::H264 && multitrack),
      rewritten: flv_rewrites(codec, extradata),
      codec,
      // The codecs `flv_check_bitstream` inserts it for (`flvenc.c`
      // 1495–1501).
      extracts: extracts
        && [
          CodecId::H264,
          CodecId::HEVC,
          CodecId::VVC,
          CodecId::AV1,
          CodecId::MPEG4,
        ]
        .contains(&codec),
      sequence: flv_sequence_header(kind, codec, index).unwrap_or(0),
    }
  }
}

/// The bytes FLV's sequence header holds — those its tag's 24-bit size
/// counts — of a track of `kind` and `codec`, the `index`-th of its kind,
/// whose configuration is `extradata`; `None` of a codec FLV writes none of
/// (`flv_write_codec_header`, `flvenc.c` 807–914). First its header: an
/// extended one — a byte and its codec's four, and two more in a track past
/// the first of its kind — of AAC and MP3 past the first, of Opus, FLAC,
/// AC-3 and E-AC-3, of H.264 past the first, of HEVC, VVC, AV1 and VP9;
/// else AAC's flags and packet type, or H.264's flags, packet type and
/// composition time. Then the record: AAC's, Opus's and FLAC's
/// configuration as it is; H.264's `avcC`, HEVC's `hvcC`, VVC's `vvcC` and
/// AV1's `av1C` as their writers make them ([`records::avcc_written_len`],
/// [`records::hvcc_written_len`], [`records::vvcc_written_bound`] — VVC's
/// of Annex B units at its most — [`av1c_written_len`]); VP9's `vpcC`,
/// twelve bytes (`ff_isom_write_vpcc`, `vpcc.c` 204–227); none of MP3's,
/// AC-3's or E-AC-3's. A record its writer would not make whole is refused
/// first, by the record's own rule.
fn flv_sequence_bytes(
  kind: TrackKind,
  (codec, own): (CodecId, Option<OwnRecords>),
  extradata: &[u8],
  index: usize,
) -> Option<u64> {
  let header = flv_sequence_header(kind, codec, index)?;
  Some(header + flv_record_bytes(own, codec, extradata))
}

/// The record FLV's sequence header holds of `codec`'s configuration
/// `extradata` ([`flv_sequence_bytes`]): AAC's, Opus's and FLAC's as it is;
/// H.264's `avcC`, HEVC's `hvcC`, VVC's `vvcC` — at its most — and AV1's
/// `av1C` as their writers make them; VP9's `vpcC`, twelve bytes; none of
/// another codec's. Of an Annex B configuration of a track whose records
/// are this muxer's (`own`), the record it makes, which the writer is
/// handed and writes as it is ([`records::Writer::writes_made`]).
fn flv_record_bytes(own: Option<OwnRecords>, codec: CodecId, extradata: &[u8]) -> u64 {
  if let Some(own) = own
    && flv_rewrites(codec, extradata)
    && let Ok(record) = own.form.record(extradata)
  {
    return record.len() as u64;
  }
  match codec {
    _ if [CodecId::AAC, CodecId::OPUS, CodecId::FLAC, CodecId::MPEG4].contains(&codec) => {
      extradata.len() as u64
    }
    _ if codec == CodecId::H264 => records::avcc_written_len(extradata),
    _ if codec == CodecId::HEVC => records::hvcc_written_len(extradata),
    _ if codec == CodecId::VVC => records::vvcc_written_bound(extradata),
    _ if codec == CodecId::AV1 && av1c_written(extradata) => {
      av1c_written_len(extradata, true) as u64
    }
    _ if codec == CodecId::VP9 => 12,
    _ => 0,
  }
}

/// The record of FLV's sequence header of `codec`'s configuration
/// `extradata` as the write audit folds it ([`flv_record_bytes`]): its
/// length; VVC's, whose length the muxer bounds alone, 1 of a record and 0
/// of none (A22).
fn flv_record(own: Option<OwnRecords>, codec: CodecId, extradata: &[u8]) -> u64 {
  let record = flv_record_bytes(own, codec, extradata);
  if codec == CodecId::VVC {
    u64::from(record > 0)
  } else {
    record
  }
}

/// The codecs whose new extradata FLV takes at a packet, writing a new
/// sequence header of it where it differs from the current (`flvenc.c`
/// 1246–1264).
const FLV_NEW_EXTRADATA: [CodecId; 9] = [
  CodecId::AAC,
  CodecId::H264,
  CodecId::MPEG4,
  CodecId::HEVC,
  CodecId::VVC,
  CodecId::AV1,
  CodecId::VP9,
  CodecId::OPUS,
  CodecId::FLAC,
];

/// The codec tag a stream of FLV's holds as libavformat's init leaves it
/// (`init_muxer`, `mux.c` 304–324 in FFmpeg 9.0.1): the tag the base
/// settled (`settle_codec_tag`) where it is one, else FLV's tables' tag for
/// the codec ([`flv_table_tag`]) — 5 of VP6A's, whatever its ticket said,
/// whose header's pre-tag FLV writes (`flvenc.c` 1096–1104; R11, as
/// amended). One function, read once a stream as it is added.
fn flv_header_codec_tag(settled: u32, codec: CodecId) -> u32 {
  if settled != 0 {
    settled
  } else {
    flv_table_tag(codec)
  }
}

/// FLV's tables' tag for `codec`, as `av_codec_get_tag` finds it — its
/// video table before its audio one (`flv_video_codec_ids`,
/// `flv_audio_codec_ids`, `flvenc.c` 47–80, 1554–1556) — or 0.
fn flv_table_tag(codec: CodecId) -> u32 {
  use ffmpeg_next::ffi::AVCodecID as Id;
  const TABLE: [(Id, u32); 27] = [
    (Id::AV_CODEC_ID_FLV1, 2),
    (Id::AV_CODEC_ID_H263, 8),
    (Id::AV_CODEC_ID_MPEG4, 9),
    (Id::AV_CODEC_ID_FLASHSV, 3),
    (Id::AV_CODEC_ID_FLASHSV2, 6),
    (Id::AV_CODEC_ID_VP6F, 4),
    (Id::AV_CODEC_ID_VP6, 4),
    (Id::AV_CODEC_ID_VP6A, 5),
    (Id::AV_CODEC_ID_H264, 7),
    (Id::AV_CODEC_ID_HEVC, u32::from_be_bytes(*b"hvc1")),
    (Id::AV_CODEC_ID_VVC, u32::from_be_bytes(*b"vvc1")),
    (Id::AV_CODEC_ID_AV1, u32::from_be_bytes(*b"av01")),
    (Id::AV_CODEC_ID_VP9, u32::from_be_bytes(*b"vp09")),
    (Id::AV_CODEC_ID_MP3, 2),
    (Id::AV_CODEC_ID_PCM_U8, 0),
    (Id::AV_CODEC_ID_PCM_S16BE, 0),
    (Id::AV_CODEC_ID_PCM_S16LE, 3),
    (Id::AV_CODEC_ID_ADPCM_SWF, 1),
    (Id::AV_CODEC_ID_AAC, 10),
    (Id::AV_CODEC_ID_NELLYMOSER, 6),
    (Id::AV_CODEC_ID_PCM_MULAW, 8),
    (Id::AV_CODEC_ID_PCM_ALAW, 7),
    (Id::AV_CODEC_ID_SPEEX, 11),
    (Id::AV_CODEC_ID_OPUS, u32::from_be_bytes(*b"Opus")),
    (Id::AV_CODEC_ID_FLAC, u32::from_be_bytes(*b"fLaC")),
    (Id::AV_CODEC_ID_AC3, u32::from_be_bytes(*b"ac-3")),
    (Id::AV_CODEC_ID_EAC3, u32::from_be_bytes(*b"ec-3")),
  ];
  TABLE
    .iter()
    .find(|(id, _)| CodecId::from_raw(*id as i32) == codec)
    .map_or(0, |&(_, tag)| tag)
}

/// The bytes of FLV's sequence header before its record, of a track of
/// `kind` and `codec`, the `index`-th of its kind — its extended header, or
/// its flags ([`flv_sequence_bytes`]); `None` of a codec FLV writes none of.
fn flv_sequence_header(kind: TrackKind, codec: CodecId, index: usize) -> Option<u64> {
  let multitrack = index > 0;
  let (extended, written) = match kind {
    TrackKind::Audio => {
      let extended = ((codec == CodecId::AAC || codec == CodecId::MP3) && multitrack)
        || [CodecId::OPUS, CodecId::FLAC, CodecId::AC3, CodecId::EAC3].contains(&codec);
      (extended, extended || codec == CodecId::AAC)
    }
    TrackKind::Video => (
      (codec == CodecId::H264 && multitrack)
        || [CodecId::HEVC, CodecId::VVC, CodecId::AV1, CodecId::VP9].contains(&codec),
      [
        CodecId::H264,
        CodecId::MPEG4,
        CodecId::HEVC,
        CodecId::AV1,
        CodecId::VP9,
        CodecId::VVC,
      ]
      .contains(&codec),
    ),
    _ => (false, false),
  };
  if !written {
    return None;
  }
  Some(if extended {
    5 + if multitrack { 2 } else { 0 }
  } else if kind == TrackKind::Audio {
    2
  } else {
    5
  })
}

/// Audio codecs FLV writes with no extended header beside PCM's two
/// orders, which the base names no constants for: unsigned 8-bit PCM,
/// Swiff ADPCM, and G.711's µ-law and A-law.
const PCM_U8: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_PCM_U8 as i32);
const ADPCM_SWF: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_ADPCM_SWF as i32);
const PCM_MULAW: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_PCM_MULAW as i32);
const PCM_ALAW: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_PCM_ALAW as i32);

/// Whether FLV writes an audio track of `codec` with no extended header,
/// its rate and channels in its tags' flags alone: every audio codec of its
/// table but AAC, Opus, FLAC, MP3, AC-3 and E-AC-3, the audio codecs
/// `write_codec_fourcc` names (`flvenc.c` 497–540).
fn flv_legacy_audio(codec: CodecId) -> bool {
  ![
    CodecId::AAC,
    CodecId::OPUS,
    CodecId::FLAC,
    CodecId::MP3,
    CodecId::AC3,
    CodecId::EAC3,
  ]
  .contains(&codec)
}

/// Whether `layout` is `AV_CHANNEL_LAYOUT_MONO` or `_STEREO` as
/// `av_channel_layout_compare` judges it (`channel_layout.c` 811–842 in
/// FFmpeg 9.0.1): as many channels, of an order specified — a native
/// layout's mask the reference's, any other's channels the reference's in
/// order: front centre, or front left and right.
fn mono_or_stereo(layout: LayoutView<'_>) -> bool {
  use AVChannel as Channel;
  use AVChannelOrder as Order;
  let wanted: &[Channel] = match layout.channels {
    1 => &[Channel::AV_CHAN_FRONT_CENTER],
    2 => &[Channel::AV_CHAN_FRONT_LEFT, Channel::AV_CHAN_FRONT_RIGHT],
    _ => return false,
  };
  if layout.order == Order::AV_CHANNEL_ORDER_UNSPEC as i32 {
    return false;
  }
  if layout.order == Order::AV_CHANNEL_ORDER_NATIVE as i32 {
    return layout.mask
      == wanted
        .iter()
        .fold(0_u64, |mask, &channel| mask | 1 << (channel as u32));
  }
  (0..layout.channels)
    .zip(wanted)
    .all(|(index, &channel)| layout.channel_at(index) == Some(channel as i32))
}

/// The bytes a sample of a constant-size audio track MP4 counts its
/// samples by, or `None` for a track of samples of varying size, as
/// `mov_init` decides it (`movenc.c` 8538–8559): a codec of no frame size
/// and no bits a sample is of varying size; MS and IMA WAV ADPCM, and
/// iLBC, take the block alignment, iLBC of varying size after all; a frame
/// size past one is compressed audio, of varying size; every other codec
/// its bits a sample, in whole bytes, by its channels — PCM's — and IMA QT
/// ADPCM is of varying size whatever its size. A size of zero — fewer than
/// eight bits a sample — counts a packet one sample (7002–7005). MS and
/// IMA WAV ADPCM, whose packet MP4 counts as its frame size instead
/// (6999–7001), reach no packet: MP4's tag table holds neither, and MOV's
/// mode books them at open (table H).
fn mp4_sample_size(codec: &StreamCodec) -> Option<u64> {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let id = codec.codec();
  let is = |of: Id| id == CodecId::from_raw(of as i32);
  let bits = id.bits_per_sample();
  if is(Id::AV_CODEC_ID_ILBC)
    || is(Id::AV_CODEC_ID_ADPCM_IMA_QT)
    || (codec.frame_size() == 0 && bits == 0)
  {
    None
  } else if is(Id::AV_CODEC_ID_ADPCM_MS) || is(Id::AV_CODEC_ID_ADPCM_IMA_WAV) {
    Some(u64::try_from(codec.block_align()).unwrap_or(0))
  } else if codec.frame_size() > 1 {
    None
  } else {
    Some(u64::from(bits >> 3) * u64::try_from(codec.channels()).unwrap_or(0))
  }
}

/// Whether FLV writes an audio track of `codec` at `rate` so that it reads
/// back at another: PCM's and Swiff ADPCM's 8 and 16 kHz as its flags'
/// 5.5 kHz code, read back so, and G.711's every rate but 8 kHz, which its
/// reader takes G.711 at — no metadata being read before the stream exists
/// (`get_audio_flags`, `flvenc.c` 177–186, 203–231; `flv_set_audio_codec`,
/// `flvdec.c` 354–360; 1657–1670). Nellymoser's 8 and 16 kHz have codes of
/// their own (218–225), and a rate of no code is [`flv_rate_uncoded`]'s.
fn flv_rate_read_otherwise(codec: CodecId, rate: i32) -> bool {
  if [PCM_U8, CodecId::PCM_S16LE, CodecId::PCM_S16BE, ADPCM_SWF].contains(&codec) {
    matches!(rate, 8_000 | 16_000)
  } else if codec == PCM_MULAW || codec == PCM_ALAW {
    rate != 8_000
  } else {
    false
  }
}

/// Whether FLV's start refuses an audio track of `codec` at `rate`, its
/// flags naming no code for it (`get_audio_flags`, `flvenc.c` 141–200;
/// `flv_init`, 1050–1051): AAC's state 44.1 kHz whatever its rate, and
/// Opus's, FLAC's, AC-3's and E-AC-3's are their extended header's; Speex
/// is wideband alone, 16 kHz; MP3 takes 48, 44.1, 22.05 and 11.025 kHz —
/// 48 under 44.1's code, its decoder reading each frame's own back — and
/// every other codec of FLV's table 44.1, 22.05 and 11.025 kHz, and 16, 8
/// and 5.512 under the 5.5 kHz code ([`flv_rate_read_otherwise`]).
fn flv_rate_uncoded(codec: CodecId, rate: i32) -> bool {
  if [
    CodecId::AAC,
    CodecId::OPUS,
    CodecId::FLAC,
    CodecId::AC3,
    CodecId::EAC3,
  ]
  .contains(&codec)
  {
    false
  } else if codec == SPEEX {
    rate != 16_000
  } else {
    match rate {
      48_000 => codec != CodecId::MP3,
      44_100 | 22_050 | 11_025 => false,
      16_000 | 8_000 | 5_512 => codec == CodecId::MP3,
      _ => true,
    }
  }
}

/// Whether FLV's metadata packet leaves a track's matrix coefficients
/// `space` unstated — unspecified, or past the table — which its reader,
/// keeping the colour information in a zeroed context, reads back as zero,
/// `AVCOL_SPC_RGB` (`flv_write_metadata_packet`, `flvenc.c` 594–608, for
/// HEVC, AV1, VP9 and VVC alone, 555–556; `flv_update_video_color_info`,
/// `flvdec.c` 1261–1262).
fn flv_matrix_unwritten(space: i32) -> bool {
  space == ffmpeg_next::ffi::AVColorSpace::AVCOL_SPC_UNSPECIFIED as i32
    || space >= ffmpeg_next::ffi::AVColorSpace::AVCOL_SPC_NB as i32
}

/// The first track FLV's start has no place for where it lies in the table
/// (`flv_init`, `flvenc.c` 985–998, 1036–1046): a video track past the
/// first of another codec than VP8 — which its tag table names not — VP9,
/// AV1, H.264, HEVC and VVC, which its multitrack tags carry; an audio
/// track past the first of another than AAC, MP3, Opus, FLAC, AC-3 and
/// E-AC-3. And a track whose number among its kind's FLV writes cut (R21,
/// Codex R20 1: a length that wraps is refused): FLV numbers each kind's
/// tracks from zero in an `int` — its video streams, and its audio
/// streams, apart (1003, 1044); a data or subtitle stream takes none — and
/// writes a track's number past the first in 8 bits behind every header and
/// packet of it (`avio_w8`: 800, 848, 881, 1413, 1425), which its reader
/// reads as a `uint8_t` and finds the stream of the same type, codec and
/// number by (`flvdec.c` 1466, 1506, 1578–1590): the 257th track of a kind
/// written as the first, its packets read back as the first's
/// ([`FLV_TRACK_NUMBER_MAX`]).
fn flv_misplaced<D, S>(
  tracks: &[TrackDescription<Ffmpeg, D, S>],
  roads: &[Road],
) -> Option<TrackIndex> {
  const VIDEO: [CodecId; 6] = [
    CodecId::VP8,
    CodecId::VP9,
    CodecId::AV1,
    CodecId::H264,
    CodecId::HEVC,
    CodecId::VVC,
  ];
  const AUDIO: [CodecId; 6] = [
    CodecId::AAC,
    CodecId::MP3,
    CodecId::OPUS,
    CodecId::FLAC,
    CodecId::AC3,
    CodecId::EAC3,
  ];
  let (mut video, mut audio) = (0_usize, 0_usize);
  for (index, (description, road)) in tracks.iter().zip(roads).enumerate() {
    if *road != Road::Timed {
      continue;
    }
    let (count, multitrack) = match description.kind() {
      TrackKind::Video => (&mut video, &VIDEO),
      TrackKind::Audio => (&mut audio, &AUDIO),
      _ => continue,
    };
    if (*count > 0 && !multitrack.contains(&description.codec())) || *count > FLV_TRACK_NUMBER_MAX {
      return Some(TrackIndex::new(index));
    }
    *count += 1;
  }
  None
}

/// The most a track's number among its kind's FLV writes whole: the 8 bits
/// of `avio_w8` ([`flv_misplaced`]).
const FLV_TRACK_NUMBER_MAX: usize = u8::MAX as usize;

/// Whether FLV rewrites an H.264, HEVC or VVC track's packets from Annex B
/// to length prefixes, as `configuration` — the track's as of the packet,
/// new extradata taken first — reads (`flv_write_packet`, `flvenc.c`
/// 1250–1263, 1315–1327): H.264's and HEVC's not opening on 1, an `avcC`'s
/// and an `hvcC`'s version, VVC's not opening on `0xF8`, a `vvcC`'s
/// reserved bits (MPEG-4 Part 2's too, refused at the start, 1017–1027);
/// none where there is none.
fn flv_rewrites(codec: CodecId, configuration: &[u8]) -> bool {
  flv_rewrites_first(codec, configuration.first().copied())
}

/// [`flv_rewrites`] of a configuration opening on `first`, `None` of an
/// empty one.
fn flv_rewrites_first(codec: CodecId, first: Option<u8>) -> bool {
  let Some(first) = first else {
    return false;
  };
  match codec {
    c if c == CodecId::H264 || c == CodecId::MPEG4 || c == CodecId::HEVC => first != 1,
    c if c == CodecId::VVC => first & 0xF8 != 0xF8,
    _ => false,
  }
}

/// VP6, which the base names no constant for, and its Flash and alpha
/// forms.
const VP6: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VP6 as i32);
const VP6F: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VP6F as i32);
const VP6A: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_VP6A as i32);

/// The bytes libavformat's Annex B rewriter makes of `bytes`, exactly
/// (`nal_parse_units`, `nal.c` 74–111): every NAL unit after a start code —
/// the bytes before the first dropped — to the next start code, a
/// four-byte start code's leading zero its own, less its trailing zeros,
/// behind a four-byte length (`ff_nal_find_startcode`, 30–72).
fn nal_rewritten_bytes(bytes: &[u8]) -> u64 {
  nal::rewritten_len(bytes, nal::Kept::All)
}

/// Whether a configuration writer's Annex B rewrite of `config`, the
/// configuration of a track of `codec` in `(family, audited)`, passes
/// `bound` ([`REWRITE_BYTES_MAX`]; R20, r2): the MOV family's `avcC`,
/// `hvcC` — `lhvC` beside it, a rewrite of the same bytes — and `vvcC`,
/// FLV's and Matroska's, each of the configuration as the stream holds it
/// (`movenc.c` 1584–1593, 1639–1674, 1706–1720; `flvenc.c` 886–899;
/// `matroskaenc.c` 1173–1180), each rewriting an Annex B configuration it
/// reaches the rewrite of: H.264's of more than 6 bytes, HEVC's and VVC's
/// of 6 or more (`avc.c` 40–50; `hevc.c` 1300–1371; `vvc.c` 886–898). Its
/// bytes are [`nal_rewritten_bytes`]'s, exactly; past the bound, the cut
/// refused where it takes a unit the writer's walk keeps
/// ([`records::rewrite_cut_keeps`]; R22, the census of exactness) —
/// `avcC`'s SPSs, PPSs and SPS extensions (`avc.c` 67–101); `hvcC`'s
/// parameter sets and SEI of the base layer and the alpha layer, of every
/// layer in MP4 of a stream handed the multilayer flag, whose `lhvC` walks
/// the same rewrite (`multilayer`; [`records::hvcc_kept`]); `vvcC`'s
/// (`vvc.c` 898–927) — and taken where it takes only units the record
/// leaves out, which it would not miss.
fn rewrite_cut(
  (family, audited): (Family, Audited),
  codec: CodecId,
  config: &[u8],
  (bound, multilayer): (u64, bool),
) -> bool {
  let writes = family == Family::Mp4 || family == Family::Matroska || audited == Audited::Flv;
  let reaches = if codec == CodecId::H264 {
    config.len() > 6
  } else if codec == CodecId::HEVC || codec == CodecId::VVC {
    config.len() >= 6
  } else {
    false
  };
  if !(writes && reaches && annex_b(config)) {
    return false;
  }
  if codec == CodecId::H264 {
    records::rewrite_cut_keeps(config, bound, |_, _, [first, _]| {
      matches!(first & 0x1F, 7 | 8 | 13)
    })
  } else if codec == CodecId::HEVC {
    let kept = records::hvcc_kept(config, family == Family::Mp4 && multilayer);
    records::rewrite_cut_keeps(config, bound, |index, _, _| {
      kept.get(index).copied().unwrap_or(false)
    })
  } else {
    records::rewrite_cut_keeps(config, bound, |_, _, [_, second]| {
      records::vvcc_keeps(second)
    })
  }
}

/// TSCC2, QCELP and EVRC, which the base names no constant for.
const TSCC2: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_TSCC2 as i32);
const QCELP: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_QCELP as i32);
const EVRC: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_EVRC as i32);

/// Whether the MOV family's sample entry of a track of `codec`, written
/// under the codec tag `tag` — the stream's, as the base settled it —
/// holds the track's configuration in an `esds` (`mov_write_esds_tag`,
/// `movenc.c` 765–816), whose descriptors count their lengths in 28 bits
/// ([`DESCRIPTOR_BYTES_MAX`]; R20, r2): an entry of the tag `mp4v`
/// (2880–2881) or `mp4a` (1499–1500), or MOV's AAC, through its `wave`
/// (1487–1498, 1072–1077). MP4's table spells MPEG-4 Part 2, MPEG-1 and
/// MPEG-2 video, MJPEG, PNG, JPEG 2000 and TSCC2 `mp4v`, and AAC, MPEG-4
/// ALS, MP3, MP2, DTS, Vorbis, QCELP and EVRC `mp4a`, each its codec's one
/// entry (9230–9290), as iPod's spells MPEG-4 Part 2 and AAC (9217–9226)
/// — the modes beside MP4 admit no other of them ([`mov_admitted`]).
/// MOV's mode writes a stream's own tag (2112–2160), its
/// MPEG-4 Part 2 `mp4v` where the tag is that or none — libavformat's
/// first for it (`mux.c` 304–325; `isom_tags.c` 82). DVD subtitles' `esds`
/// holds the 64-byte palette MP4 makes of their configuration
/// (8000–8048), not it; AVIF writes none.
fn esds_carries(audited: Audited, codec: CodecId, tag: u32) -> bool {
  let Audited::Mov(mode) = audited else {
    return false;
  };
  match mode {
    MovMode::Mp4 => [
      CodecId::MPEG4,
      CodecId::MPEG2VIDEO,
      MPEG1VIDEO,
      CodecId::MJPEG,
      CodecId::PNG,
      CodecId::JPEG2000,
      TSCC2,
      CodecId::AAC,
      MP4ALS,
      CodecId::MP3,
      MP2,
      CodecId::DTS,
      CodecId::VORBIS,
      QCELP,
      EVRC,
    ]
    .contains(&codec),
    MovMode::Ipod => codec == CodecId::MPEG4 || codec == CodecId::AAC,
    MovMode::Mov => {
      codec == CodecId::AAC
        || (codec == CodecId::MPEG4 && (tag == 0 || tag == u32::from_le_bytes(*b"mp4v")))
    }
    MovMode::Avif => false,
  }
}

/// Whether MP4's sample entry for a track of `codec` is written from the
/// track's extradata — the sample description's, which new extradata opens
/// a new one with from its packet on (`movenc.c` 7044–7074) — by the
/// dispatch of `mov_write_audio_tag`, `mov_write_video_tag` and
/// `mov_write_subtitle_tag` (1486–1530, 2880–2927, 2257–2283; grep G19 of
/// #82). Every codec MP4's tag table holds (9230–9290) does but AC-3 and
/// E-AC-3, whose `dac3` and `dec3` are MP4's own parse of the frames
/// (418–462, 612–666); APV, whose `apvC` is its parse of the packets
/// (1725–1738); PCM, whose `ipcm` and `fpcm` hold no configuration
/// (1520–1528: `pcmC`, `chnl`, `srat`, 1299–1377); TTML, whose entry holds
/// none (2259–2278); and GoPro metadata, whose `gpmd` holds none
/// (3153–3163).
fn mp4_entry_reads_extradata(codec: CodecId) -> bool {
  const BIN_DATA: CodecId =
    CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_BIN_DATA as i32);
  ![
    CodecId::AC3,
    CodecId::EAC3,
    CodecId::APV,
    CodecId::PCM_S16BE,
    CodecId::PCM_S16LE,
    CodecId::PCM_S24BE,
    CodecId::PCM_S24LE,
    CodecId::PCM_S32BE,
    CodecId::PCM_S32LE,
    CodecId::PCM_F32BE,
    CodecId::PCM_F32LE,
    CodecId::PCM_F64BE,
    CodecId::PCM_F64LE,
    CodecId::TTML,
    BIN_DATA,
  ]
  .contains(&codec)
}

/// Whether MP4 writes a sync-sample table for a track of `kind` whose
/// stream holds `codec` with `profile` — its video, TrueHD, MPEG-H 3D Audio
/// and USAC AAC tracks, where some but not all samples are key frames:
/// movenc's own comparison, the stream's profile against
/// `AV_PROFILE_AAC_USAC` (`movenc.c` 3412–3418; `defs.h` 76), whatever its
/// configuration's object type says.
fn mp4_syncs(kind: TrackKind, codec: CodecId, profile: i32) -> bool {
  const MPEGH_3D_AUDIO: CodecId =
    CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_MPEGH_3D_AUDIO as i32);
  /// `AV_PROFILE_AAC_USAC`.
  const USAC: i32 = 41;
  kind == TrackKind::Video
    || codec == CodecId::TRUEHD
    || codec == MPEGH_3D_AUDIO
    || (codec == CodecId::AAC && profile == USAC)
}

/// What a container takes of new extradata on a track, beside what the
/// side-data table reports of it (table C of the census, see [the
/// module](self)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum ExtradataRule {
  /// Whatever it is.
  #[default]
  Any,
  /// MP4 Opus: an OpusHead its `dOps` writer takes.
  OpusHead,
  /// One the container's configuration writer, whose answer it ignores,
  /// writes whole ([`Writer`]): MP4's `avcC`, `hvcC`, `vvcC`, `evcC`,
  /// `lvcC`, `vpcC`, `av1C`, `av3c` and `dvc1`, FLV's `avcC`, `hvcC`,
  /// `vvcC`, `vpcC` and `av1C` (R9: ruling 4c; R10, Codex R9 [high]) — FLV's
  /// where `extract_extradata` makes none of the packet to replace it; and
  /// MP4's H.264, HEVC, VVC and LCEVC of the track's `form` — the codec, and
  /// whether it is Annex B, which the packets after it are rewritten from.
  Writer {
    writer: Writer,
    form: Option<(CodecId, bool)>,
  },
  /// MP4 DVD subtitles: none — a new sample description holds it as it
  /// is, a text its reader takes for a palette of sixteen colours only at
  /// 64 bytes, its own conversion made at the start alone (`movenc.c`
  /// 7044–7074, 8751; R10, Codex R9 2).
  Refused,
  /// Matroska AAC: an AudioSpecificConfig libavcodec parses, within the
  /// space Matroska's header reserved — and none at all where the header
  /// reserved no output sampling frequency, which every new configuration
  /// rewrites over the bytes after the sampling frequency
  /// ([`aac_output_rate_reserved`]).
  AudioSpecificConfig {
    reserved: usize,
    output_reserved: bool,
  },
  /// Matroska and WebM AV1 of no configuration: the first packet's, which
  /// `mkv_check_new_extra_data` writes as the track's CodecPrivate where
  /// the stream holds none, every later one ignored (`matroskaenc.c`
  /// 3098–3115) — an `av1C` `ff_isom_write_av1c` writes, into the room the
  /// header reserved, past which Matroska writes the record's first four
  /// bytes alone, its OBUs and their sequence header lost
  /// (`mkv_update_codecprivate`, 1334–1369; [`MATROSKA_AV1_ROOM`]).
  MatroskaAv1,
}

/// The CodecPrivate room Matroska's header reserves for an AV1 track of no
/// configuration: `(AV1_SANE_SEQUENCE_HEADER_MAX_BITS + 7) / 8 + 100` bytes
/// (`mkv_assemble_native_codecprivate`, `matroskaenc.c` 1160–1165;
/// `libavcodec/av1.h` 190).
const MATROSKA_AV1_ROOM: usize = 3138_usize.div_ceil(8) + 100;

/// MP4 AC-3 and E-AC-3: how MP4's handling takes a track's packets
/// ([`ac3_packet`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ac3Rules {
  /// E-AC-3, whose frames of fewer than six blocks MP4 joins; else AC-3.
  eac3: bool,
  /// The duration, in ticks, libavformat gives a packet that states none
  /// before MP4 is handed it (`guess_pkt_duration`, `mux.c` 604–633):
  /// AC-3's 1536 samples, or an E-AC-3 track's frame size where above one
  /// (`get_audio_frame_duration`, `libavcodec/utils.c` 578–800), counted at
  /// its sample rate as `av_rescale_q` rounds; else none.
  guessed: i64,
  /// Whether MP4's trailer reads each sample's duration from its sample
  /// table: a frame size other than one makes the track's audio of
  /// variable rate (`mov_init`, `movenc.c` 8539–8553), whose every sample's
  /// duration `mov_write_stts_tag` reads (3247–3270) — the last one's from
  /// the sum `handle_eac3` made, asserted within `INT_MAX` (1248–1256).
  durations_read: bool,
}

impl Ac3Rules {
  /// The rules of an MP4 AC-3 or E-AC-3 track whose stream holds `codec`,
  /// counted in `time_base`.
  fn of(codec: &StreamCodec, time_base: Timebase) -> Self {
    let eac3 = codec.codec() == CodecId::EAC3;
    let frame_size = codec.frame_size();
    let samples = if eac3 {
      if frame_size > 1 { frame_size } else { 0 }
    } else {
      1536
    };
    let sample_rate = codec.sample_rate();
    let guessed = if samples != 0 && sample_rate != 0 {
      rescale_nearest(
        i128::from(samples),
        i128::from(time_base.den().get()),
        i128::from(sample_rate) * i128::from(time_base.num()),
      )
    } else {
      0
    };
    Self {
      eac3,
      guessed,
      durations_read: frame_size != 1,
    }
  }

  /// A packet's duration as MP4 is handed it: as offered where above zero,
  /// else libavformat's guess.
  const fn handed(self, offered: i64) -> i64 {
    if offered > 0 { offered } else { self.guessed }
  }
}

/// A time before the earliest a container writes, where this muxer does
/// not mirror libavformat's shift ([`Shift`]): refused, as the time judged,
/// or both times where the shift may judge either.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BeforeZero {
  Refused,
  RefusedEither,
}

/// The earliest time a container writes without moving every stream, in
/// the stream's ticks, and which of a packet's times it judges.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Earliest {
  /// Matroska and WebM judge the presentation time (`matroskaenc.c`
  /// 3538–3541) — the decode time where a packet states none, as
  /// libavformat fills it (`mux.c` 531–532).
  Presentation(i64),
  /// Another container judges the decode time (`mux.c` 647).
  Decode(i64),
}

impl PacketRules {
  /// The rules `audited`'s packet path, of `family`, applies to a timed
  /// track of `kind` whose stream holds `codec`, counted in `time_base`;
  /// `shifts` says whether libavformat moves early times in this container
  /// ([`Output::shifts_early_times`]); `header` is the bytes its header
  /// took ([`Output::position`]).
  fn settle(
    (family, audited): (Family, Audited),
    (kind, multilayer): (TrackKind, bool),
    codec: &StreamCodec,
    (time_base, shifts): (Timebase, bool),
    (header, file): (i64, u64),
    hdr: LinkedSizes,
  ) -> Self {
    let id = codec.codec();
    let raw = matches!(audited, Audited::Raw(_));
    let raw_flac = audited == Audited::Flac;
    let flv = audited == Audited::Flv;
    let mp4 = family == Family::Mp4;
    let matroska = family == Family::Matroska;
    let either_matroska = matroska || family == Family::WebM;
    let writer = config_writer(
      (family, audited),
      id,
      (codec.codec_tag(), codec.format(), codec.profile()),
      multilayer,
    );
    let earliest = if either_matroska {
      Some(Earliest::Presentation(-matroska_codec_delay(
        kind, codec, time_base,
      )))
    } else if matches!(family, Family::Other | Family::Mp4) && shifts {
      Some(Earliest::Decode(0))
    } else {
      None
    };
    Self {
      mp4,
      earliest,
      before_zero: None,
      // A container of table H that writes no duration ignores it, as the
      // report says at open ([`Rewrite::Durations`]).
      negative_duration: kind == TrackKind::Subtitle
        && !either_matroska
        && audited
          .written(kind, id)
          .is_none_or(|written| written.duration),
      // `ff_raw_write_packet` writes an empty packet as nothing, and so does
      // WAV's; ADTS returns before it, and FLAC writes none of it
      // (`rawenc.c` 31–35; `wavenc.c` 383–384;
      // `adtsenc.c` 161–162; `flacenc.c` 299–300); IVF writes its frame
      // header alone, which FFmpeg's reader hands its parser as an empty
      // packet, put out for Theora alone (`ivfenc.c` 80–82; `ivfdec.c`
      // 79–88; `parse_packet`, `demux.c` 1192–1203); MPEG-TS writes a PES
      // packet of no payload, which is
      // nothing, or a delimiter alone, and an audio one's time the next
      // one's (`mpegts_write_packet_internal`, `mpegtsenc.c` 2216–2232;
      // `mpegts_write_pes`, 1521).
      no_empty: mp4
        || (either_matroska && kind == TrackKind::Audio)
        || raw
        || audited == Audited::MpegTs
        || matches!(
          audited,
          Audited::Adts | Audited::Flac | Audited::Wav { .. } | Audited::Ivf
        ),
      takes_config: (mp4 && [MP4ALS, CodecId::AAC, CodecId::AV1, CodecId::FLAC].contains(&id))
        || (matroska && kind == TrackKind::Audio && [CodecId::AAC, CodecId::FLAC].contains(&id))
        || raw_flac,
      // FLV refuses a packet of these with no presentation time, which
      // libavformat makes up where the stream does not reorder
      // (`flvenc.c` 1276–1282; `mux.c` 531–532).
      needs_pts: (family != Family::Other
        || audited == Audited::MpegTs
        || (flv
          && [
            CodecId::H264,
            CodecId::MPEG4,
            CodecId::HEVC,
            CodecId::AV1,
            CodecId::VP9,
            CodecId::VVC,
          ]
          .contains(&id)))
        && codec.video_delay() > 0,
      // FLV refuses an ADTS first packet no filter converts after taking it,
      // and writes the rest with their headers in (`flvenc.c` 1331–1337);
      // WAV and Wave64 write a configured track's as they come, its format
      // declaring raw AAC (`riffenc.c` 193–223).
      // MP4's and Matroska's AAC whose first packet brings its
      // configuration is raw after it as one stated (R9: ruling 4a).
      raw_aac: ((matches!(audited, Audited::Wav { .. }) && !codec.extradata().is_empty())
        || mp4
        || matroska
        || flv)
        && id == CodecId::AAC,
      marks_key: id.intra_only(),
      all_sync: (mp4 && !mp4_syncs(kind, id, codec.profile()))
        || (either_matroska && kind == TrackKind::Subtitle)
        || (flv && kind == TrackKind::Audio),
      syncs: mp4 && mp4_syncs(kind, id, codec.profile()),
      frame_bytes: if mp4 {
        mp4_frame_bytes(kind, codec)
      } else {
        None
      },
      obus: (mp4 || either_matroska) && id == CodecId::AV1,
      wavpack: matroska && id == CodecId::WAVPACK,
      mov_text: mp4 && id == CodecId::MOV_TEXT,
      skip_samples: (mp4 && codec.frame_size() != 0 && codec.sample_rate() > 0)
        .then(|| (codec.frame_size(), codec.sample_rate())),
      // MP4's `dfLa` writes one 34-byte STREAMINFO — a track's that states
      // none, from its first packet's (R9: ruling 4a) — and Matroska takes
      // one of the configuration's own length (`matroskaenc.c` 3088–3098).
      streaminfo_len: if mp4 && id == CodecId::FLAC {
        Some(FLAC_STREAMINFO_BYTES)
      } else {
        (matroska && id == CodecId::FLAC).then(|| codec.extradata().len())
      },
      prores: matroska && id == CodecId::PRORES,
      webvtt: either_matroska && id == CodecId::WEBVTT,
      ac3: (mp4 && (id == CodecId::AC3 || id == CodecId::EAC3))
        .then(|| Ac3Rules::of(codec, time_base)),
      hdr_metadata: (either_matroska && kind == TrackKind::Video).then_some(hdr),
      length_prefixed: length_prefixed(family, id, codec.extradata()),
      // Settled by the open, which knows whose the track's record is.
      own: None,
      matroska_block: either_matroska,
      ttml_document: None,
      new_extradata: if mp4 && id == CodecId::OPUS {
        ExtradataRule::OpusHead
      } else if let Some(writer) = writer {
        ExtradataRule::Writer {
          writer,
          form: (mp4 && [CodecId::H264, CodecId::HEVC, CodecId::VVC, CodecId::LCEVC].contains(&id))
            .then(|| (id, length_prefixed(family, id, codec.extradata()))),
        }
      } else if mp4 && id == CodecId::DVD_SUBTITLE {
        ExtradataRule::Refused
      } else if matroska && id == CodecId::AAC {
        // `mkv_assemble_native_codecprivate` reserves `MAX_PCE_SIZE` for a
        // track with no configuration, and the configuration's own length
        // for one with it (`matroskaenc.c` 1192–1196, 2174–2183).
        ExtradataRule::AudioSpecificConfig {
          reserved: if codec.extradata().is_empty() {
            MAX_PCE_SIZE
          } else {
            codec.extradata().len()
          },
          output_reserved: aac_output_rate_reserved(codec.extradata()),
        }
      } else if either_matroska && id == CodecId::AV1 && codec.extradata().is_empty() {
        ExtradataRule::MatroskaAv1
      } else {
        ExtradataRule::Any
      },
      writer,
      sample_configures: mp4 && id == CodecId::VP9 && codec.extradata().is_empty(),
      fields: audited.written(kind, id),
      adts: (audited == Audited::Adts).then(|| AdtsMirror {
        configured: !codec.extradata().is_empty(),
        pce: adts_configuration(codec.extradata()).map_or(0, |config| config.pce),
      }),
      // The file's size less eight, the PCM data's pad byte among it,
      // within `UINT32_MAX` (`wavenc.c` 425–441).
      file_bytes: (audited == Audited::Wav { w64: false })
        .then(|| (file + 8).saturating_sub(u64::try_from(header).unwrap_or(0))),
      // The fact chunk of every tag but integer PCM's, 0x01 (`wavenc.c`
      // 347–352, 455–462, 583, 608–616): WAV's 32 bits the file bound's,
      // Wave64's `av_rescale`'s `INT64_MAX`.
      fact_samples: match audited {
        Audited::Wav { w64 } if codec.codec_tag() != 0x0001 => Some(FactChunk {
          limit: if w64 { i64::MAX as u64 } else { file },
          w64,
          scale: (
            i128::from(codec.sample_rate()) * i128::from(time_base.num()),
            i128::from(time_base.den().get()),
          ),
        }),
        _ => None,
      },
      in_band: (raw && !codec.extradata().is_empty()).then_some(id),
      start_codes: raw && (id == CodecId::H264 || id == CodecId::HEVC),
      config_bytes: raw_flac.then_some(FLAC_STREAMINFO_BYTES),
      dts_field: flv.then_some(31),

      offset_bits: (flv
        && [CodecId::H264, CodecId::MPEG4, CodecId::HEVC, CodecId::VVC].contains(&id))
      .then_some(24),
      flv_tag: None,
      configuration_absent: false,
      mp4_constant: (mp4 && kind == TrackKind::Audio)
        .then(|| mp4_sample_size(codec))
        .flatten(),
      apv: mp4 && id == CodecId::APV,
      opus_roll: mp4 && id == CodecId::OPUS,
      guessed: None,
      end_sum: if either_matroska {
        Some(EndSum::Matroska {
          delay: matroska_codec_delay(kind, codec, time_base),
          top: None,
          by_dts: kind == TrackKind::Video
            && !MATROSKA_NATIVE_VIDEO.contains(&id)
            && !MATROSKA_QT_VIDEO.contains(&id),
          tag: i128::from(matroska_tag_room(time_base)),
        })
      } else if flv && matches!(kind, TrackKind::Video | TrackKind::Audio) {
        Some(EndSum::Flv)
      } else {
        None
      },
      interleaves: false,
      next_dts: match kind {
        TrackKind::Video => Some(NextDts::Video),
        TrackKind::Audio => Some(NextDts::Audio {
          den: i128::from(time_base.num()) * i128::from(codec.sample_rate()),
          scale: i128::from(time_base.den().get()),
        }),
        _ => None,
      },
      ts: (audited == Audited::MpegTs)
        .then(|| match id {
          CodecId::H264 | CodecId::HEVC | CodecId::VVC => Some(TsRules::StartCodes {
            video: match id {
              CodecId::H264 => TsVideo::H264,
              CodecId::HEVC => TsVideo::Hevc,
              _ => TsVideo::Vvc,
            },
            extradd: ts_extradd(codec.extradata()),
          }),
          CodecId::AAC => Some(TsRules::Aac {
            configured: !codec.extradata().is_empty(),
            fields: adts_configuration(codec.extradata()).map(|config| config.fields),
          }),
          CodecId::OPUS => Some(TsRules::Opus {
            rate: codec.sample_rate(),
            trim: opus_ts_trim(codec.initial_padding(), codec.sample_rate()),
          }),
          _ => None,
        })
        .flatten(),
      ts_pes: (audited == Audited::MpegTs
        && (kind == TrackKind::Audio
          || [CodecId::H264, CodecId::HEVC, CodecId::VVC].contains(&id)))
      .then(|| TsPes {
        audio: kind == TrackKind::Audio,
        delayed: codec.video_delay() > 0,
      }),
      ts_clock: audited == Audited::MpegTs,
      ts_pcr_period: None,
      buffered: audited == Audited::Mov(MovMode::Avif),
      ivf: audited == Audited::Ivf,
      edit_list: mp4 && audited != Audited::Mov(MovMode::Avif),
      sample: if mp4 {
        SampleRule::of(id, hvc1(audited, codec.codec_tag()))
      } else {
        SampleRule::AsIs
      },
    }
  }
}

/// WAV's and Wave64's fact chunk (`wavenc.c` 347–352, 448–462, 583,
/// 608–616 in FFmpeg 9.0.1): `maxpts − minpts + last_duration` in
/// `int64_t`, the extrema of each packet's presentation time
/// (`wav_write_packet`, 409–414, which both muxers share), counted in
/// samples. Each muxer starts the extrema of its own header (R29, Codex R28
/// [high]): WAV's `minpts` at `INT64_MAX` and `maxpts` at zero (364–365);
/// Wave64's header sets neither, its zeroed context leaving both at zero
/// (`w64_write_header`, 565–593) — so that of no packet WAV counts
/// `−INT64_MAX` samples, written cut, and Wave64 zero, written whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FactChunk {
  /// The most samples the chunk counts: WAV's file bound's in its 32 bits;
  /// Wave64's `INT64_MAX`, past which `av_rescale` answers `INT64_MIN`
  /// (`mathematics.c` 115–116).
  limit: u64,
  /// Wave64: its extrema start at zero.
  w64: bool,
  /// Samples a tick, as a ratio: the stream's sample rate by its time
  /// base's numerator, over its denominator — Wave64's `av_rescale` (611–613)
  /// and WAV's `av_rescale_q` into its sample rate (451–453) alike, WAV's
  /// stream counting its sample rate (363).
  scale: (i128, i128),
}

impl FactChunk {
  /// The extrema before the first packet, each muxer's own.
  const fn start(self) -> (i128, i128) {
    if self.w64 {
      (0, 0)
    } else {
      (i64::MAX as i128, 0)
    }
  }

  /// `ticks` in samples, rounded to the nearest as `av_rescale` rounds,
  /// `INT64_MIN` past `int64_t`.
  fn count(self, ticks: i128) -> i128 {
    i128::from(rescale_near_signed(ticks, self.scale.0, self.scale.1))
  }

  /// Whether the chunk writes a count of `ticks` whole.
  fn holds(self, ticks: i128) -> bool {
    (0..=i128::from(self.limit)).contains(&self.count(ticks))
  }
}

/// `MAX_PCE_SIZE` (`libavcodec/mpeg4audio.h`): the most bytes of a program
/// config element, which Matroska reserves for an AAC track's
/// configuration where the track states none.
const MAX_PCE_SIZE: usize = 320;

/// The period, in 27 MHz ticks, at which MPEG-TS writes its clock reference
/// on the stream it chooses for it (`enable_pcr_generation_for_stream`,
/// `mpegtsenc.c` 1041–1070 in FFmpeg 9.0.1), `muxrate` and `pcr_period`
/// left at their defaults (2368, 2390–2391): the highest multiple of a
/// frame's duration within 100 ms — an audio frame of `frame_samples`, as
/// `av_get_audio_frame_duration2` counts one of no bytes, else 512, at
/// `sample_rate`; a video frame at `frame_rate`, the stream's
/// `avg_frame_rate`, which the base sets of the track's — each rounded up,
/// as `av_rescale_rnd` rounds; else, or past 100 ms, one tick.
fn ts_pcr_period(
  kind: TrackKind,
  (frame_samples, sample_rate): (i32, i32),
  frame_rate: Option<Timebase>,
) -> i64 {
  const PCR_TIME_BASE: i128 = 27_000_000;
  // `av_rescale_rnd(a, PCR_TIME_BASE, c, AV_ROUND_UP)`: `INT64_MIN` of a
  // divisor not above zero, below zero of `a` below zero (`mathematics.c`
  // 58–71) — none of them above zero.
  let up = |a: i128, c: i128| {
    if c <= 0 || a < 0 {
      0
    } else {
      (a * PCR_TIME_BASE + c - 1) / c
    }
  };
  let frame_period = match kind {
    TrackKind::Audio => up(
      i128::from(if frame_samples == 0 {
        512
      } else {
        frame_samples
      }),
      i128::from(sample_rate),
    ),
    TrackKind::Video => frame_rate.filter(|rate| rate.num() != 0).map_or(0, |rate| {
      up(i128::from(rate.den().get()), i128::from(rate.num()))
    }),
    _ => 0,
  };
  if frame_period > 0 && frame_period <= PCR_TIME_BASE / 10 {
    (frame_period * (PCR_TIME_BASE / 10 / frame_period)) as i64
  } else {
    1
  }
}

/// An audio track's codec delay in Matroska, in its stream's ticks: its
/// initial padding counted at its sample rate and rounded to the nearest
/// tick, as `av_rescale_q` rounds (`matroskaenc.c` 2089–2104) — the
/// distance before zero its earliest presentation may lie. Zero for any
/// other track.
/// The latest end, in ticks of `time_base`, whose seconds Matroska's
/// trailer can write in a track's DURATION tag (`mkv_write_trailer`,
/// `matroskaenc.c` 3456–3478 in FFmpeg 9.0.1): it counts the track's
/// latest end in seconds as a `double` — `track->duration *
/// av_q2d(st->time_base)` — and converts that to `int` for its hours and
/// minutes, undefined where the seconds, cut toward zero, pass `INT_MAX`
/// (C11 6.3.1.4). Every timed track's tag is reserved where `IS_SEEKABLE`
/// holds — the I/O context `AVIO_SEEKABLE_NORMAL`, and no `live` option
/// (90–91, 2351–2375) — which every road this muxer opens meets (R28,
/// ruled; the module's census of narrowing conversions). The seconds grow
/// with the ticks, in the same `double` arithmetic as C's, so the latest
/// is found by halving.
fn matroska_tag_room(time_base: Timebase) -> i64 {
  let scale = f64::from(time_base.num()) / f64::from(time_base.den().get());
  let fits = |ticks: i64| (ticks as f64) * scale < 2_147_483_648.0;
  if fits(i64::MAX) {
    return i64::MAX;
  }
  let (mut low, mut high) = (0_i64, i64::MAX);
  while high - low > 1 {
    let mid = low + (high - low) / 2;
    if fits(mid) {
      low = mid;
    } else {
      high = mid;
    }
  }
  low
}

fn matroska_codec_delay(kind: TrackKind, codec: &StreamCodec, time_base: Timebase) -> i64 {
  let padding = codec.initial_padding();
  if kind != TrackKind::Audio || padding <= 0 || codec.sample_rate() <= 0 {
    return 0;
  }
  // `padding / sample_rate` seconds in ticks of `num / den` seconds.
  rescale_nearest(
    i128::from(padding),
    i128::from(time_base.den().get()),
    i128::from(codec.sample_rate()) * i128::from(time_base.num()),
  )
}

/// `a × b / c` rounded to the nearest, half away from zero — `av_rescale`'s
/// `AV_ROUND_NEAR_INF` — for `a ≥ 0` and `b, c > 0`; saturated at `i64`.
fn rescale_nearest(a: i128, b: i128, c: i128) -> i64 {
  if c <= 0 {
    return 0;
  }
  let product = a.saturating_mul(b);
  i64::try_from((product.saturating_add(c / 2)) / c).unwrap_or(i64::MAX)
}

/// MP4's bytes per frame for a PCM-like audio codec — `bits per sample /
/// 8 × channels`, which `size / sample_size` counts a packet's samples by
/// — or `None` where MP4 counts samples otherwise (`movenc.c` 8538–8560):
/// a codec with frames of more than one sample, or of no fixed size.
fn mp4_frame_bytes(kind: TrackKind, codec: &StreamCodec) -> Option<u32> {
  if kind != TrackKind::Audio {
    return None;
  }
  let bits = codec.codec().bits_per_sample();
  let frame_size = codec.frame_size();
  if (frame_size == 0 && bits == 0) || frame_size > 1 {
    return None;
  }
  let bytes = (bits >> 3).checked_mul(u32::try_from(codec.channels()).ok()?)?;
  (bytes > 0).then_some(bytes)
}

/// What the packet rules read of a packet beside its times.
#[derive(Clone, Copy)]
struct Payload<'a> {
  bytes: &'a [u8],
  key: bool,
  flags: PacketFlags,
  side_data: &'a [SideDataEntry],
}

/// Whether `bytes` opens with an ADTS header — its first twelve bits set —
/// as MP4's and Matroska's checks read one (`movenc.c` 7076–7077;
/// `matroskaenc.c` 3636–3637).
fn adts_header(bytes: &[u8]) -> bool {
  bytes.len() > 2 && (u16::from_be_bytes([bytes[0], bytes[1]]) & 0xfff0) == 0xfff0
}

/// Whether `bytes` is a run of OBUs libavformat's AV1 filter parses whole
/// (`av1_filter_obus`, `av1.c` 33–81).
fn obus_parse(bytes: &[u8]) -> bool {
  let mut rest = bytes;
  while !rest.is_empty() {
    match obu_len(rest) {
      Some(len) => rest = &rest[len..],
      None => return false,
    }
  }
  true
}

/// The length of the OBU `buf` starts with — its header and its payload —
/// as libavcodec's `parse_obu_header` reads it ([`obu_header`]).
fn obu_len(buf: &[u8]) -> Option<usize> {
  obu_header(buf).map(|obu| obu.len)
}

/// An OBU's header as libavcodec's `parse_obu_header` reads it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ObuHeader {
  /// `obu_type`.
  kind: u8,
  /// The header's bytes, where the payload starts (`start_pos`).
  start: usize,
  /// The header's and the payload's bytes.
  len: usize,
}

/// `AV1_OBU_SEQUENCE_HEADER`, `AV1_OBU_METADATA`, and the tile group, the
/// frame and the tile list, of no trailing bits (`libavcodec/av1.h` 30–39
/// in FFmpeg 9.0.1).
const AV1_OBU_SEQUENCE_HEADER: u8 = 1;
const AV1_OBU_METADATA: u8 = 5;
const AV1_OBU_UNTRAILED: [u8; 3] = [4, 6, 8];

/// The header of the OBU `buf` starts with, as libavcodec's
/// `parse_obu_header` reads it (`av1_parse.h` 92–134 in FFmpeg 9.0.1), or
/// `None` where it refuses one: the forbidden bit set, a header running
/// past the ten bytes it reads or past the packet, or a payload running
/// past the packet. A header is a byte, an extension byte where flagged,
/// and a LEB128 size of up to eight bytes where flagged (`leb.h` 57–68);
/// without one the OBU runs to the packet's end.
fn obu_header(buf: &[u8]) -> Option<ObuHeader> {
  let window = &buf[..buf.len().min(10)];
  let first = *window.first()?;
  if first & 0x80 != 0 {
    return None;
  }
  let extension = first & 0x04 != 0;
  let has_size = first & 0x02 != 0;
  let mut header = 1;
  if extension {
    window.get(header)?;
    header += 1;
  }
  let payload = if has_size {
    let mut size: u64 = 0;
    for shift in 0..8 {
      let byte = *window.get(header)?;
      header += 1;
      size |= u64::from(byte & 0x7f) << (7 * shift);
      if byte & 0x80 == 0 {
        break;
      }
    }
    size
  } else {
    // The rest of the packet, as `buf_size - 1 - extension_flag` counts it.
    (buf.len() - header) as u64
  };
  let len = payload.checked_add(header as u64)?;
  if len > buf.len() as u64 {
    return None;
  }
  Some(ObuHeader {
    kind: (first >> 3) & 0x0F,
    start: header,
    len: usize::try_from(len).ok()?,
  })
}

/// The bits of the payload `payload` of an OBU of type `kind` libavcodec's
/// parsers read (`get_obu_bit_length`, `av1_parse.h` 136–166 in FFmpeg
/// 9.0.1): a tile group's, a tile list's and a frame's every bit; another
/// type's less its trailing zero bytes, then its last one bit and the zeros
/// after it, none where it is all zeros. `None` where it answers `ERANGE`,
/// past `INT_MAX / 8` bytes.
fn av1_obu_bits(payload: &[u8], kind: u8) -> Option<usize> {
  const LIMIT: usize = i32::MAX as usize / 8;
  if AV1_OBU_UNTRAILED.contains(&kind) {
    return (payload.len() <= LIMIT).then_some(payload.len() * 8);
  }
  let Some(last) = payload.iter().rposition(|&byte| byte != 0) else {
    return Some(0);
  };
  let size = last + 1;
  if size > LIMIT {
    return None;
  }
  Some(size * 8 - (payload[last].trailing_zeros() as usize + 1))
}

/// `AV1OBU`, libavcodec's entry of one OBU in a split packet, as
/// `libavcodec/av1_parse.h` 38–57 in FFmpeg 9.0.1 lays it out — mirrored
/// for its size alone, which the target's C layout sets: 48 bytes, or 32
/// where a pointer is four bytes.
#[repr(C)]
#[allow(dead_code)]
struct Av1Obu {
  size: i32,
  data: *const u8,
  size_bits: i32,
  raw_size: i32,
  raw_data: *const u8,
  kind: i32,
  temporal_id: i32,
  spatial_id: i32,
}

/// The slot count `ff_av1_packet_split` refuses of its list of OBUs:
/// `INT_MAX` over an `AV1OBU`'s bytes (`av1_parse.c` 67–80 in FFmpeg
/// 9.0.1) — 44 739 242 slots of 48 bytes.
const AV1_OBU_SLOTS: u64 = (i32::MAX as usize / core::mem::size_of::<Av1Obu>()) as u64;

/// `AV1_OBU_TEMPORAL_DELIMITER` and `AV1_OBU_PADDING` (`libavcodec/av1.h`
/// 30–39): the OBUs `ff_av1_packet_split` keeps of no bits.
const AV1_OBU_KEPT_EMPTY: [u8; 2] = [2, 15];

/// How `ff_av1_packet_split` (`av1_parse.c` 55–97 in FFmpeg 9.0.1) fares
/// with the OBUs of `bytes` under FLV's `extract_extradata`, `obus` the
/// slot count its list refuses, walked as it walks them: the list's next
/// slot asked for before the first OBU and before each after a kept one,
/// and refused there ([`PayloadRule::SplitSize`]); an OBU whose header does
/// not parse refused ([`PayloadRule::Obus`]); one of bits past `INT_MAX`,
/// or of none but a temporal delimiter or padding, skipped unkept. The
/// first refusal in that order is the filter's. The list's slots outlive
/// the packet, but none is asked for past the limit unless the packet's
/// kept OBUs reach it: exact.
fn av1_split(bytes: &[u8], obus: u64) -> Result<(), PayloadRule> {
  let mut rest = bytes;
  let mut kept: u64 = 0;
  while !rest.is_empty() {
    if kept + 1 >= obus {
      return Err(PayloadRule::SplitSize);
    }
    let Some(obu) = obu_header(rest) else {
      return Err(PayloadRule::Obus);
    };
    if av1_obu_bits(&rest[obu.start..obu.len], obu.kind)
      .is_some_and(|bits| bits > 0 || AV1_OBU_KEPT_EMPTY.contains(&obu.kind))
    {
      kept += 1;
    }
    rest = &rest[obu.len..];
  }
  Ok(())
}

/// Whether `ff_isom_write_av1c` writes `config` without failing (`av1.c`
/// 399–502 in FFmpeg 9.0.1): MP4's `av1C` writer and FLV's sequence header
/// ignore its failure, the box or the header left empty (`movenc.c`
/// 1573–1582; `flvenc.c` 892–893), and Matroska's header refuses the track
/// (`matroskaenc.c` 1160–1166) — R9: ruling 4c. Its conditions: an
/// `AV1CodecConfigurationRecord`, its marker bit set, of version 1 and at
/// least four bytes, written as it is; else a run of OBUs whose headers
/// parse ([`obu_header`]), holding one sequence header, of a payload
/// `parse_sequence_header` reads to its last bit
/// ([`av1_sequence_header_parses`]), and no metadata OBU of an empty
/// payload.
fn av1c_written(config: &[u8]) -> bool {
  let Some(&first) = config.first() else {
    return false;
  };
  if first & 0x80 != 0 {
    return first & 0x7F == 1 && config.len() >= 4;
  }
  let mut sequences = 0;
  let mut rest = config;
  while !rest.is_empty() {
    let Some(obu) = obu_header(rest) else {
      return false;
    };
    let payload = &rest[obu.start..obu.len];
    match obu.kind {
      AV1_OBU_SEQUENCE_HEADER => {
        sequences += 1;
        if payload.is_empty() || sequences > 1 || !av1_sequence_header_parses(payload) {
          return false;
        }
      }
      AV1_OBU_METADATA if payload.is_empty() => return false,
      _ => {}
    }
    rest = &rest[obu.len..];
  }
  sequences == 1
}

/// The bytes `ff_isom_write_av1c` writes of `config`, a configuration it
/// takes ([`av1c_written`]): a record as it is; of OBUs, the record's four
/// bytes, then the sequence header OBU where `sequence` — all but AVIF's
/// (`mov_write_av1c_tag`, `movenc.c` 1572–1581) — and every metadata OBU,
/// whole (`av1.c` 399–495).
fn av1c_written_len(config: &[u8], sequence: bool) -> usize {
  if config.first().is_some_and(|first| first & 0x80 != 0) {
    return config.len();
  }
  let mut len = 4;
  let mut rest = config;
  while let Some(obu) = obu_header(rest) {
    if (sequence && obu.kind == AV1_OBU_SEQUENCE_HEADER) || obu.kind == AV1_OBU_METADATA {
      len += obu.len;
    }
    rest = &rest[obu.len..];
  }
  len
}

/// Whether libavformat's `parse_sequence_header` reads the sequence header
/// OBU payload `payload` to exactly its last bit (`av1.c` 206–343, with
/// `uvlc` 125–138 and `parse_color_config` 140–203, in FFmpeg 9.0.1): its
/// bits counted as `get_obu_bit_length` counts them ([`av1_obu_bits`]),
/// within what `init_get_bits` takes, and read as it reads them — a read
/// past the last one running on, as the checked reader's does, so that
/// the count of bits left is no longer zero, which it refuses.
fn av1_sequence_header_parses(payload: &[u8]) -> bool {
  let Some(end) = av1_obu_bits(payload, AV1_OBU_SEQUENCE_HEADER) else {
    return false;
  };
  // `init_get_bits` refuses `INT_MAX - AV_INPUT_BUFFER_PADDING_SIZE * 8`
  // bits and more (`get_bits.h` 517–526).
  if end >= i32::MAX as usize - 64 * 8 {
    return false;
  }
  let mut bits = Bits {
    bytes: payload,
    at: 0,
  };
  let profile = bits.read(3);
  bits.skip(1); // still_picture
  let reduced = bits.read(1) == 1;
  if reduced {
    bits.skip(5); // seq_level_idx[0]
  } else {
    let mut decoder_model = false;
    let mut delay_bits = 0;
    if bits.read(1) == 1 {
      // timing_info: num_units_in_display_tick, time_scale.
      bits.skip(64);
      if bits.read(1) == 1 {
        // num_ticks_per_picture_minus_1, `uvlc`: its leading zeros, read
        // while a bit is left, at most 32, then its one bit and as many
        // bits as zeros — none past 31.
        let mut zeros = 0;
        while zeros < 32 {
          if bits.at >= end || bits.read(1) == 1 {
            break;
          }
          zeros += 1;
        }
        if zeros < 32 {
          bits.skip(zeros);
        }
      }
      decoder_model = bits.read(1) == 1;
      if decoder_model {
        delay_bits = bits.read(5) as usize + 1;
        // num_units_in_decoding_tick; buffer_removal_time_length_minus_1,
        // frame_presentation_time_length_minus_1.
        bits.skip(32 + 10);
      }
    }
    let display_delay = bits.read(1) == 1;
    let points = bits.read(5) + 1;
    for _ in 0..points {
      bits.skip(12); // operating_point_idc
      if bits.read(5) > 7 {
        bits.skip(1); // seq_tier
      }
      if decoder_model && bits.read(1) == 1 {
        // decoder_buffer_delay, encoder_buffer_delay, low_delay_mode_flag.
        bits.skip(2 * delay_bits + 1);
      }
      if display_delay && bits.read(1) == 1 {
        bits.skip(4); // initial_display_delay_minus_1
      }
    }
  }
  let width = bits.read(4) as usize + 1;
  let height = bits.read(4) as usize + 1;
  bits.skip(width + height);
  if !reduced && bits.read(1) == 1 {
    // delta_frame_id_length_minus_2, additional_frame_id_length_minus_1.
    bits.skip(7);
  }
  // use_128x128_superblock, enable_filter_intra, enable_intra_edge_filter.
  bits.skip(3);
  if !reduced {
    // enable_interintra_compound, enable_masked_compound,
    // enable_warped_motion, enable_dual_filter.
    bits.skip(4);
    let order_hint = bits.read(1) == 1;
    if order_hint {
      bits.skip(2); // enable_jnt_comp, enable_ref_frame_mvs
    }
    let screen_content = if bits.read(1) == 1 { 2 } else { bits.read(1) };
    if screen_content != 0 && bits.read(1) == 0 {
      bits.skip(1); // seq_force_integer_mv
    }
    if order_hint {
      bits.skip(3); // order_hint_bits_minus_1
    }
  }
  // enable_superres, enable_cdef, enable_restoration.
  bits.skip(3);
  // `parse_color_config`: profiles 0, 1 and 2 are Main, High and
  // Professional; BT.709 primaries, sRGB transfer and the identity matrix
  // read no colour range.
  let high_bitdepth = bits.read(1) == 1;
  let twelve_bit = profile == 2 && high_bitdepth && bits.read(1) == 1;
  let monochrome = profile != 1 && bits.read(1) == 1;
  let (primaries, transfer, matrix) = if bits.read(1) == 1 {
    (bits.read(8), bits.read(8), bits.read(8))
  } else {
    (2, 2, 2)
  };
  if monochrome {
    bits.skip(1); // color_range, and no separate_uv_delta_q
  } else {
    if !(primaries == 1 && transfer == 13 && matrix == 0) {
      bits.skip(1); // color_range
      let (x, y) = match profile {
        0 => (true, true),
        1 => (false, false),
        _ if twelve_bit => {
          let x = bits.read(1) == 1;
          (x, x && bits.read(1) == 1)
        }
        _ => (true, false),
      };
      if x && y {
        bits.skip(2); // chroma_sample_position
      }
    }
    bits.skip(1); // separate_uv_delta_q
  }
  bits.skip(1); // film_grain_params_present
  bits.at == end
}

/// The configuration FLV's `extract_extradata` makes of a packet, read in
/// place (R15, Codex R14 3): an H.264, HEVC or VVC packet's parameter sets
/// ([`records::Extracted`]), or what `ff_isom_write_av1c` does with an AV1
/// temporal unit's sequence headers ([`av1_extracted_written`]), the bytes
/// of the `av1C` it writes of them, and the configuration's length and fold
/// ([`av1_extracted_made`]).
#[derive(Clone, Copy)]
enum FlvMade<'a> {
  Sets(records::Extracted<'a>),
  Sequences {
    whole: bool,
    record: u64,
    made: (u64, u64),
  },
}

/// The bytes of the `av1C` `ff_isom_write_av1c` writes of the configuration
/// FLV's `extract_extradata` makes of the AV1 temporal unit `bytes`, one it
/// writes whole ([`av1_extracted_written`]): the record's four bytes, then
/// the unit's global OBUs as they are — its sequence header, and each
/// metadata OBU of an HDR type ([`av1_metadata_global`]) — each one its
/// split keeps, of bits (`extract_extradata_av1`, `extract_extradata.c`
/// 96–164; `obu_is_global`, 81–93; `av1.c` 399–495, which writes the one
/// sequence header, then every metadata OBU). And the configuration
/// `extract_extradata` makes of the unit — those OBUs' bytes, joined in
/// their order — as FLV compares it with its current one (R12): its length
/// and its fold ([`config_fold`]), made in the same pass. Of no allocation.
fn av1_extracted_made(bytes: &[u8]) -> (u64, (u64, u64)) {
  let (mut len, mut made, mut fold) = (4, 0, CONFIG_SEED);
  let mut at = 0;
  while let Some(obu) = obu_header(&bytes[at..]) {
    let start = at + obu.start;
    let payload = &bytes[start..at + obu.len];
    if let Some(bits) = av1_obu_bits(payload, obu.kind)
      && bits > 0
      && (obu.kind == AV1_OBU_SEQUENCE_HEADER
        || (obu.kind == AV1_OBU_METADATA && av1_metadata_global(&bytes[start..], bits)))
    {
      len += obu.len as u64;
      made += obu.len as u64;
      fold = config_fold(fold, &bytes[at..at + obu.len]);
    }
    at += obu.len;
  }
  (len, (made, fold))
}

/// Whether `metadata_is_global` takes the metadata OBU whose payload opens
/// `after` — the packet from there to its end — of `bits` counted
/// ([`av1_obu_bits`]) into the configuration `extract_extradata` makes
/// (`extract_extradata.c` 64–79): its type read as `get_leb` reads one
/// (`leb.h` 35–51), a byte at a time and eight at most, through the checked
/// reader `init_get_bits` makes of those bits — each byte read where the
/// reader stands, which then moves on eight bits but never more than eight
/// past the payload's bits (`get_bits.h`, `SKIP_COUNTER`), the bytes past
/// the packet its padding's zeros — and an HDR content light level or
/// mastering display colour volume taken, types 1 and 2 (`av1.h` 44–45). A
/// reader `init_get_bits` refuses, of `INT_MAX - 512` bits and more, takes
/// none.
fn av1_metadata_global(after: &[u8], bits: usize) -> bool {
  if bits >= i32::MAX as usize - 64 * 8 {
    return false;
  }
  let byte_at = |at: usize| {
    (0..8).fold(0_u32, |value, bit| {
      let index = at + bit;
      let byte = after.get(index / 8).copied().unwrap_or(0);
      (value << 1) | u32::from((byte >> (7 - index % 8)) & 1)
    })
  };
  let limit = bits + 8;
  let (mut at, mut kind) = (0, 0_u32);
  for i in 0..8 {
    let byte = byte_at(at);
    at = (at + 8).min(limit);
    if i <= 4 {
      kind |= (byte & 0x7F) << (7 * i);
    }
    if byte & 0x80 == 0 {
      break;
    }
  }
  matches!(kind, 1 | 2)
}

/// Whether `ff_isom_write_av1c` takes the configuration FLV's
/// `extract_extradata` makes of the AV1 temporal unit `bytes` — its
/// sequence headers, whole and in their order — or `None` where it holds
/// none (`extract_extradata_av1`, `extract_extradata.c` 96–164, over
/// `ff_av1_packet_split`, `av1_parse.c` 56–97, in FFmpeg 9.0.1): a sequence
/// header of no bits split off unread, as is every OBU of none but a
/// temporal delimiter or padding. The global metadata it adds too — HDR
/// content light level, mastering display colour volume (81–93) — never
/// fails `ff_isom_write_av1c`, as an OBU of no bits is never added and one
/// of bits has a payload. Answered as [`av1c_written`] answers of the
/// headers joined, each read where it lies in the packet, nothing made
/// (R15): a joined run reads back as its OBUs, each a whole OBU of the
/// packet's, one of no size field its last. The unit's OBUs parse, and
/// its list of them lies within its limit ([`av1_split`]), or the filter
/// refuses it.
fn av1_extracted_written(bytes: &[u8]) -> Option<bool> {
  let sequences = || {
    let mut rest = bytes;
    core::iter::from_fn(move || {
      while let Some(obu) = obu_header(rest) {
        let raw = &rest[..obu.len];
        rest = &rest[obu.len..];
        if obu.kind == AV1_OBU_SEQUENCE_HEADER
          && av1_obu_bits(&raw[obu.start..], obu.kind).is_some_and(|bits| bits > 0)
        {
          return Some(raw);
        }
      }
      None
    })
  };
  let first = *sequences().next()?.first()?;
  if first & 0x80 != 0 {
    return Some(first & 0x7F == 1 && sequences().map(<[u8]>::len).sum::<usize>() >= 4);
  }
  let mut count = 0;
  for raw in sequences() {
    let Some(obu) = obu_header(raw) else {
      return Some(false);
    };
    count += 1;
    let payload = &raw[obu.start..obu.len];
    if payload.is_empty() || count > 1 || !av1_sequence_header_parses(payload) {
      return Some(false);
    }
  }
  Some(count == 1)
}

/// Whether `bytes` is a run of WavPack blocks Matroska's reformatter
/// parses whole (`mkv_reformat_wavpack`, `matroskaenc.c` 2775–2816, over
/// `ff_wv_parse_header`, `wv.c` 30–53): each a 32-byte header tagged
/// `wvpk` whose block size lies in 24..=2^20, then the rest of its block,
/// and nothing left over.
fn wavpack_parse(bytes: &[u8]) -> bool {
  const HEADER: usize = 32;
  const BLOCK_LIMIT: u32 = 1 << 20;
  let mut rest = bytes;
  while !rest.is_empty() {
    if rest.len() < HEADER || &rest[..4] != b"wvpk" {
      return false;
    }
    let size = u32::from_le_bytes([rest[4], rest[5], rest[6], rest[7]]);
    if !(24..=BLOCK_LIMIT).contains(&size) {
      return false;
    }
    let block = (size - 24) as usize;
    match rest[HEADER..].get(block..) {
      Some(after) => rest = after,
      None => return false,
    }
  }
  true
}

/// The payload of `side_data`'s entry of `kind`, if the packet carries one.
fn side_data(side_data: &[SideDataEntry], kind: AVPacketSideDataType) -> Option<&[u8]> {
  side_data
    .iter()
    .find(|entry| entry.kind() == kind as i32)
    .map(SideDataEntry::data)
}

/// The samples MP4 drops from a packet's end by its skip-samples side
/// data, where the entry is one MP4 reads — of 10 bytes or more
/// (`movenc.c` 7311–7312): its second 32-bit field.
fn skip_end(side: &[SideDataEntry]) -> Option<u32> {
  let skip = side_data(side, AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES)?;
  (skip.len() >= 10).then(|| u32::from_le_bytes([skip[4], skip[5], skip[6], skip[7]]))
}

/// Whether MP4 would shorten the packet below nothing by its
/// skip-samples side data (`movenc.c` 7311–7320): its duration, at least
/// a frame of `frame_size` samples, less the samples to drop from its end,
/// each counted in `time_base` from `sample_rate` as `av_rescale_q`
/// rounds.
fn skips_below_nothing(
  side: &[SideDataEntry],
  duration: i64,
  skip: (i32, i32),
  time_base: Timebase,
) -> bool {
  skip_end(side).is_some_and(|end| end_below_nothing(end, duration, skip, time_base))
}

/// Whether MP4 would shorten a sample below nothing by skip samples that
/// drop `end` samples from its end, its end counted with `duration` — the
/// packet's own, or a joined E-AC-3 sample's last packet's (6940) — at
/// least a frame of `frame_size` samples, each counted in `time_base` from
/// `sample_rate` as `av_rescale_q` rounds (7311–7320).
fn end_below_nothing(end: u32, duration: i64, skip: (i32, i32), time_base: Timebase) -> bool {
  skip_trimmed(end, duration, skip, time_base) < 0
}

/// A sample's duration as MP4 counts its end by skip samples that drop
/// `end` samples from it, its duration as handed `duration` — at least a
/// frame of `frame_size` samples, less the samples dropped, each counted in
/// `time_base` from `sample_rate` as `av_rescale_q` rounds (`movenc.c`
/// 7311–7320).
fn skip_trimmed(
  end: u32,
  duration: i64,
  (frame_size, sample_rate): (i32, i32),
  time_base: Timebase,
) -> i128 {
  let ticks = |samples: i128| {
    rescale_nearest(
      samples,
      i128::from(time_base.den().get()),
      i128::from(sample_rate) * i128::from(time_base.num()),
    )
  };
  let longest = ticks(i128::from(frame_size)).max(duration);
  i128::from(longest) - i128::from(ticks(i128::from(end)))
}

/// A packet's duration as libavformat hands it to the container
/// (`guess_pkt_duration`, `mux.c` 605–633): as offered where above zero, or
/// below zero on a subtitle track; else its guess, `guessed`.
const fn handed_duration(offered: i64, kind: TrackKind, guessed: i64) -> i64 {
  if offered > 0 || (offered < 0 && matches!(kind, TrackKind::Subtitle)) {
    offered
  } else {
    guessed
  }
}

/// Whether a ProRes packet reads back from Matroska as itself: it opens on
/// its frame's atom — its size, the packet's, and `icpf` — which Matroska
/// drops (`matroskaenc.c` 3584–3587, 695–696) and its reader puts back,
/// unless the bytes after the atom open on one of their own
/// (`matroskadec.c` 3870–3889, 4176–4178).
fn prores_atom(bytes: &[u8]) -> bool {
  bytes.len() >= 8
    && usize::try_from(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
      .is_ok_and(|size| size == bytes.len())
    && &bytes[4..8] == b"icpf"
    && bytes.get(12..16) != Some(b"icpf".as_slice())
}

/// Whether a WebVTT cue reads back from Matroska's and WebM's lines as
/// itself (`webm_reformat_vtt`, `matroskaenc.c` 2828–2855;
/// `matroska_parse_webvtt`, `matroskadec.c` 3890–3990): its identifier
/// and settings each absent or a line of their own, not empty, and its
/// text not ending in a line break.
fn webvtt_cue(bytes: &[u8], side: &[SideDataEntry]) -> bool {
  let line = |kind| match side_data(side, kind) {
    None => true,
    Some(text) => !text.is_empty() && !text.iter().any(|byte| matches!(byte, b'\r' | b'\n')),
  };
  line(AVPacketSideDataType::AV_PKT_DATA_WEBVTT_IDENTIFIER)
    && line(AVPacketSideDataType::AV_PKT_DATA_WEBVTT_SETTINGS)
    && !matches!(bytes.last(), Some(b'\r' | b'\n'))
}

/// The bytes of an AC-3 frame, by its frame size code and sample rate
/// code, in 16-bit words (`ff_ac3_frame_size_tab`, `ac3tab.c` 36–75 in
/// FFmpeg 9.0.1).
const AC3_FRAME_WORDS: [[u16; 3]; 38] = [
  [64, 69, 96],
  [64, 70, 96],
  [80, 87, 120],
  [80, 88, 120],
  [96, 104, 144],
  [96, 105, 144],
  [112, 121, 168],
  [112, 122, 168],
  [128, 139, 192],
  [128, 140, 192],
  [160, 174, 240],
  [160, 175, 240],
  [192, 208, 288],
  [192, 209, 288],
  [224, 243, 336],
  [224, 244, 336],
  [256, 278, 384],
  [256, 279, 384],
  [320, 348, 480],
  [320, 349, 480],
  [384, 417, 576],
  [384, 418, 576],
  [448, 487, 672],
  [448, 488, 672],
  [512, 557, 768],
  [512, 558, 768],
  [640, 696, 960],
  [640, 697, 960],
  [768, 835, 1152],
  [768, 836, 1152],
  [896, 975, 1344],
  [896, 976, 1344],
  [1024, 1114, 1536],
  [1024, 1115, 1536],
  [1152, 1253, 1728],
  [1152, 1254, 1728],
  [1280, 1393, 1920],
  [1280, 1394, 1920],
];

/// The channels each bit of an E-AC-3 dependent frame's channel map adds,
/// from its most significant (`ff_eac3_custom_channel_map_locations`,
/// `ac3tab.c` 164–181): a pair where the location is one.
const EAC3_MAP_CHANNELS: [u32; 16] = [1, 1, 1, 1, 1, 2, 2, 1, 1, 2, 2, 2, 1, 2, 1, 1];

/// An AC-3 or E-AC-3 frame's header, as much of it as MP4's handling
/// reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ac3Header {
  /// The bit stream id.
  bsid: u8,
  /// `EAC3_FRAME_TYPE_*`: independent `0`, dependent `1`, an AC-3 frame
  /// `2`.
  frame_type: u8,
  /// The frame's bytes, as its header counts them.
  size: usize,
  /// The audio blocks it holds.
  blocks: u8,
}

/// Bits read from the front, as libavcodec's checked reader reads them:
/// past the end, zeros.
struct Bits<'a> {
  bytes: &'a [u8],
  at: usize,
}

impl Bits<'_> {
  fn read(&mut self, count: u32) -> u32 {
    let mut value = 0;
    for _ in 0..count {
      let byte = self.bytes.get(self.at / 8).copied().unwrap_or(0);
      value = (value << 1) | u32::from((byte >> (7 - self.at % 8)) & 1);
      self.at += 1;
    }
    value
  }

  fn skip(&mut self, count: usize) {
    self.at += count;
  }
}

/// The header of the AC-3 or E-AC-3 frame `bytes` opens with, or `None`
/// where libavcodec's parser refuses it (`ff_ac3_parse_header`,
/// `ac3_parser.c` 288–395, and `eac3_parse_header`, 130–288, in FFmpeg
/// 9.0.1): no sync word; a bit stream id past 16; for AC-3 a reserved
/// sample rate or a frame size code past 37; for E-AC-3 a reserved frame
/// type, a frame of fewer than 7 bytes, a reserved sample rate, a
/// substream other than the first, or a dependent frame's channel map of
/// more than 16 channels.
fn ac3_header(bytes: &[u8]) -> Option<Ac3Header> {
  let mut bits = Bits { bytes, at: 0 };
  if bits.read(16) != 0x0B77 {
    return None;
  }
  // The bit stream id sits at bits 40–44 in both.
  let bsid = u8::try_from(Bits { bytes, at: 40 }.read(5)).ok()?;
  if bsid > 16 {
    return None;
  }
  if bsid <= 10 {
    bits.skip(16);
    let sample_rate = bits.read(2);
    if sample_rate == 3 {
      return None;
    }
    let frame_size = usize::try_from(bits.read(6)).ok()?;
    let words = AC3_FRAME_WORDS.get(frame_size)?[usize::try_from(sample_rate).ok()?];
    return Some(Ac3Header {
      bsid,
      frame_type: 2,
      size: usize::from(words) * 2,
      blocks: 6,
    });
  }
  let frame_type = u8::try_from(bits.read(2)).ok()?;
  if frame_type == 3 {
    return None;
  }
  let substream = bits.read(3);
  let size = (usize::try_from(bits.read(11)).ok()? + 1) << 1;
  if size < 7 {
    return None;
  }
  let blocks = if bits.read(2) == 3 {
    if bits.read(2) == 3 {
      return None;
    }
    6
  } else {
    [1, 2, 3, 6][usize::try_from(bits.read(2)).ok()?]
  };
  let channel_mode = bits.read(3);
  bits.skip(1);
  if substream != 0 {
    return None;
  }
  // The bit stream id, then the volume fields — twice for dual mono —
  // before a dependent frame's channel map.
  bits.skip(5);
  for _ in 0..if channel_mode == 0 { 2 } else { 1 } {
    bits.skip(5);
    if bits.read(1) == 1 {
      bits.skip(8);
    }
  }
  if frame_type == 1 && bits.read(1) == 1 {
    let map = bits.read(16);
    let channels: u32 = (0..16)
      .filter(|bit| map & (1 << (15 - bit)) != 0)
      .map(|bit| EAC3_MAP_CHANNELS[bit])
      .sum();
    if channels > 16 {
      return None;
    }
  }
  Some(Ac3Header {
    bsid,
    frame_type,
    size,
    blocks,
  })
}

/// What MP4's AC-3 handling has learned of a track (`handle_eac3`,
/// `movenc.c` 464–610): whether it has read the stream's first frame set,
/// the bit stream id of its first frame, the run of E-AC-3 frames of fewer
/// than six blocks it holds back to make up a sample of six, and the last
/// sample it wrote, which the trailer reads.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Ac3State {
  done: bool,
  bsid: u8,
  run: Option<Ac3Run>,
  last: Option<Ac3Sample>,
}

/// The sample MP4 is joining E-AC-3 frames of fewer than six blocks into,
/// while it holds any (`handle_eac3`, `movenc.c` 586–603): it takes its
/// first packet's decode time, presentation time, flags and side data
/// (`av_packet_ref`, 588), the packets' bytes joined (`av_grow_packet`,
/// 593–595) and their durations summed (597).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ac3Run {
  /// Its blocks so far, below six.
  blocks: u8,
  /// Its packets so far, one a block at most.
  packets: u8,
  /// The first packet's decode time, in ticks: the sample's.
  dts: i64,
  /// The packets' durations as MP4 is handed them — libavformat's for a
  /// packet that states none ([`Ac3Rules::guessed`]) — summed: the
  /// sample's.
  duration: i128,
  /// The packets' durations as offered, summed, where each offered one
  /// above zero.
  offered: Option<i128>,
  /// The joined bytes.
  bytes: u64,
  /// The first packet's skip samples, which the sample carries: the samples
  /// to drop from its end, where the entry is one MP4 reads (7311–7312).
  skip_end: Option<u32>,
  /// The first packet's presentation offset and discard mark, which the
  /// sample carries (588; [`EditSpan`]).
  cts: i64,
  discard: bool,
}

/// The last sample MP4 wrote of an AC-3 or E-AC-3 track, as its trailer
/// reads it: the sample's duration as MP4 was handed it — a joined
/// sample's, its packets' sum — and the duration its edit list's end is
/// counted with, the last packet's own (`movenc.c` 6940, 7329–7342).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Ac3Sample {
  duration: i128,
  closing: i128,
}

/// What MP4 does with an AC-3 or E-AC-3 packet ([`ac3_packet`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ac3Step {
  /// It writes the packet as a sample of its own: a frame of six blocks,
  /// with none held (577–580).
  Alone,
  /// It holds the packet, opening a run of frames of fewer than six blocks
  /// (587–591).
  Opens,
  /// It holds the packet, joined to the run (592–599).
  Joins,
  /// It writes the run the packet completes as one sample (600–603): the
  /// run as completed.
  Completes(Ac3Run),
}

/// An AC-3 or E-AC-3 packet as MP4's handling reads it: its bytes, its
/// decode time and its duration as MP4 is handed them, in ticks, and its
/// skip samples' end ([`skip_end`]).
#[derive(Debug, Clone, Copy)]
struct Ac3Packet<'a> {
  bytes: &'a [u8],
  dts: i64,
  duration: i64,
  offered: Option<i64>,
  skip_end: Option<u32>,
  /// Its presentation offset, as libavformat hands it.
  cts: i64,
  /// Whether it is marked discarded.
  discard: bool,
}

/// Holds an MP4 AC-3 (`eac3` false) or E-AC-3 packet to MP4's handling of
/// it, from what MP4 has learned of the track (`handle_eac3`, `movenc.c`
/// 464–610), the sample it joins held to `limit`, libavcodec's largest
/// packet, which the laws lower: answers what MP4 learns of the track and
/// what it does with the packet ([`Ac3Step`]), or the rule it breaks.
fn ac3_packet(
  state: Ac3State,
  eac3: bool,
  packet: Ac3Packet<'_>,
  limit: u64,
) -> Result<(Ac3State, Ac3Step), PayloadRule> {
  let bytes = packet.bytes;
  let first = ac3_header(bytes).ok_or(PayloadRule::Ac3Header)?;
  let mut next = state;
  // 509–575: until the first set is read, a second independent frame ends
  // it; else the frame is the set's first, and an E-AC-3 track's first
  // packet must be that frame and dependent frames tiling the rest.
  let independent = first.frame_type != 1;
  if !state.done {
    if independent && state.bsid != 0 {
      next.done = true;
    } else {
      next.bsid = first.bsid;
      if !eac3 {
        // The frame `dac3` is written from, at the trailer, which refuses
        // an id past 8 (431–437).
        if first.bsid > 8 {
          return Err(PayloadRule::Ac3BitStreamId);
        }
        next.done = true;
      } else {
        // Dependent frames tiling the rest, counted into `dec3`'s 4 bits
        // (551–575; 644).
        let mut at = first.size;
        let mut dependents = 0;
        while at != bytes.len() {
          let dependent = bytes
            .get(at..)
            .and_then(ac3_header)
            .ok_or(PayloadRule::Ac3Substreams)?;
          if dependent.frame_type != 1 || dependents == 15 {
            return Err(PayloadRule::Ac3Substreams);
          }
          dependents += 1;
          at += dependent.size;
        }
      }
    }
  }
  // 577–606: a frame of six blocks is a sample of its own; fewer are held
  // back until six, joined into one sample.
  let len = bytes.len() as u64;
  let (run, step) = match state.run {
    None if first.blocks == 6 => (None, Ac3Step::Alone),
    None => (
      Some(Ac3Run {
        blocks: first.blocks,
        packets: 1,
        dts: packet.dts,
        duration: i128::from(packet.duration),
        offered: packet.offered.map(i128::from),
        bytes: len,
        skip_end: packet.skip_end,
        cts: packet.cts,
        discard: packet.discard,
      }),
      Ac3Step::Opens,
    ),
    Some(run) if run.blocks + first.blocks > 6 => return Err(PayloadRule::Ac3Blocks),
    Some(run) => {
      // `av_grow_packet` grows a packet to `INT_MAX` less the padding at
      // most, a byte past libavcodec's largest (`libavcodec/packet.c`
      // 121–127), and refuses after the frame was taken.
      if run.bytes + len > limit + 1 {
        return Err(PayloadRule::Ac3SampleSize);
      }
      let joined = Ac3Run {
        blocks: run.blocks + first.blocks,
        packets: run.packets + 1,
        duration: run.duration + i128::from(packet.duration),
        offered: run
          .offered
          .zip(packet.offered)
          .map(|(sum, own)| sum + i128::from(own)),
        bytes: run.bytes + len,
        ..run
      };
      if joined.blocks == 6 {
        (None, Ac3Step::Completes(joined))
      } else {
        (Some(joined), Ac3Step::Joins)
      }
    }
  };
  next.run = run;
  next.last = match step {
    Ac3Step::Alone => Some(Ac3Sample {
      duration: i128::from(packet.duration),
      closing: i128::from(packet.duration),
    }),
    Ac3Step::Completes(run) => Some(Ac3Sample {
      duration: run.duration,
      closing: i128::from(packet.duration),
    }),
    Ac3Step::Opens | Ac3Step::Joins => state.last,
  };
  Ok((next, step))
}

/// When libavformat inserts a filter for a track (table B of the census,
/// see [the module](self)): at the muxer's start — its `init`, or its
/// header — whatever `AVFMT_FLAG_AUTO_BSF` says; or at the track's first
/// packet, through the muxer's `check_bitstream`, only with it set
/// (`check_bitstream`, `mux.c` 1056–1073 in FFmpeg 9.0.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Insertion {
  Start,
  FirstPacket,
  /// At the first packet, by a context the muxer opens of its own, which
  /// keeps libavformat's default — the filters on — whatever the caller's
  /// option says: RTP MPEG-TS's MPEG-TS (`rtp_mpegts_write_header`,
  /// `rtpenc_mpegts.c` 67).
  Nested,
}

/// Where a muxer inserts a length-prefix-to-Annex-B filter, and how its
/// `check_bitstream` decides it at a track's first packet (table B).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AnnexBSite {
  /// The codecs it inserts one for: MPEG-TS's H.264, HEVC and VVC; a raw
  /// muxer's own codec.
  codecs: &'static [CodecId],
  /// MPEG-TS's rule: a packet opening on a 3-byte start code still inserts
  /// the filter where the track's configuration is of the length-prefixed
  /// form (`mpegtsenc.c` 2319–2330).
  configuration: bool,
  insertion: Insertion,
}

/// The filters the muxer libavformat resolved inserts that this muxer
/// mirrors — by the muxer's own name, and for the name two muxers share,
/// the MIME type that tells them apart (table B of the census, see [the
/// module](self)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Sites {
  /// `vp9_superframe`: IVF's at its start (`ivf_init`, `ivfenc.c` 42);
  /// Matroska's, WebM's and the MOV family's at a VP9 track's first packet
  /// (`mkv_check_bitstream`, `matroskaenc.c` 3639; `mov_check_bitstream`,
  /// `movenc.c` 9147).
  vp9: Option<Insertion>,
  /// `aac_adtstoasc`, at an AAC track's first packet where it opens with
  /// an ADTS header: Matroska's video muxer's, the MOV family's, FLV's and
  /// LATM's (`matroskaenc.c` 3634–3637; `movenc.c` 9144–9145; `flvenc.c`
  /// 1491–1493; `latmenc.c` 255–257).
  aac: bool,
  /// `pgs_frame_merge`, at a PGS track's first packet: Matroska's video
  /// muxer's (`matroskaenc.c` 3640–3642).
  pgs: bool,
  /// `av1_metadata`, `td=insert`: IVF's at its start (`ivfenc.c` 46); the
  /// OBU muxer's at the first packet (`rawenc.c` 572).
  av1: Option<Insertion>,
  /// `extract_extradata`, at the first packet of a track with no
  /// configuration: FLV's (`flvenc.c` 1495–1501).
  extract: bool,
  /// `h264_mp4toannexb` and its HEVC and VVC kin, at a length-prefixed
  /// first packet: MPEG-TS's, the raw muxers', and RTP MPEG-TS's nested
  /// MPEG-TS (`mpegtsenc.c` 2310–2334; `rawenc.c` 386–443).
  annexb: Option<AnnexBSite>,
}

impl Sites {
  /// The MOV family's modes this release writes whose `check_bitstream` is
  /// MOV's (`movenc.c` 9343–9512). AVIF's, the last of the file, has none;
  /// its delayed `moov` sets no empty one — the flag that would is derived
  /// before it is set (8152–8156) — so AVIF neither fragments nor clears
  /// the filters.
  const MOV: [&'static str; 3] = ["mov", "mp4", "ipod"];

  /// The filters the muxer named `muxer`, of MIME type `mime`, inserts. The
  /// audio muxer named `matroska` (`audio/x-matroska`) is reached only in a
  /// build without the video one, where `CONFIG_MATROSKA_MUXER` is 0 and
  /// `mkv_check_bitstream` inserts neither AAC's filter nor PGS's
  /// (`matroskaenc.c` 3634, 3640).
  fn of(muxer: &str, mime: Option<&str>) -> Self {
    let mov = Self::MOV.contains(&muxer);
    let matroska = muxer == "matroska";
    let matroska_video = matroska && mime != Some("audio/x-matroska");
    Self {
      vp9: if muxer == "ivf" {
        Some(Insertion::Start)
      } else if matroska || muxer == "webm" || mov {
        Some(Insertion::FirstPacket)
      } else {
        None
      },
      aac: matroska_video || mov || muxer == "flv" || muxer == "latm",
      pgs: matroska_video,
      av1: match muxer {
        "ivf" => Some(Insertion::Start),
        "obu" => Some(Insertion::FirstPacket),
        _ => None,
      },
      extract: muxer == "flv",
      annexb: Self::annexb(muxer),
    }
  }

  /// The muxer's length-prefix-to-Annex-B site: MPEG-TS's and RTP
  /// MPEG-TS's nested one for H.264, HEVC and VVC, the configuration asked,
  /// and each raw muxer's for its codec.
  fn annexb(muxer: &str) -> Option<AnnexBSite> {
    const TS: &[CodecId] = &[CodecId::H264, CodecId::HEVC, CodecId::VVC];
    let site = |codecs, configuration, insertion| {
      Some(AnnexBSite {
        codecs,
        configuration,
        insertion,
      })
    };
    match muxer {
      "mpegts" => site(TS, true, Insertion::FirstPacket),
      "rtp_mpegts" => site(TS, true, Insertion::Nested),
      "h264" => site(&[CodecId::H264], false, Insertion::FirstPacket),
      "hevc" => site(&[CodecId::HEVC], false, Insertion::FirstPacket),
      "vvc" => site(&[CodecId::VVC], false, Insertion::FirstPacket),
      _ => None,
    }
  }

  /// Whether a filter inserted so is inserted, the automatic filters `on`
  /// or off.
  const fn inserts(insertion: Option<Insertion>, on: bool) -> bool {
    match insertion {
      Some(Insertion::Start | Insertion::Nested) => true,
      Some(Insertion::FirstPacket) => on,
      None => false,
    }
  }
}

/// The automatic filter libavformat inserts for a track, and what it holds
/// between packets — mirrored, so that a packet the filter would refuse
/// after taking it is refused first, every packet it puts out is sized
/// before any it is made of is handed over, and the times, flags and side
/// data it drops are known (table B of the census, see [the module](self)).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Filter {
  /// None: every packet reaches the container as it was handed over.
  #[default]
  None,
  /// `aac_adtstoasc` not yet inserted — on a track with a configuration, or
  /// in another container than MP4 and Matroska: the track's first packet
  /// decides — the filter is inserted where it opens with an ADTS header of
  /// more than two bytes, and never otherwise (`check_bitstream`, `mux.c`
  /// 1063–1068). Whether the track has a configuration, and whether
  /// libavcodec parses it: the filter's start refuses one it does not
  /// (`aac_adtstoasc_init`, `aac_adtstoasc.c` 130–144); and whether each
  /// packet it converts must then be one frame whole (MP4's and Matroska's
  /// rule, table F).
  AdtsUndecided {
    configured: bool,
    parses: bool,
    whole: bool,
  },
  /// `aac_adtstoasc`: whether it has converted a frame — the first it
  /// converts takes the program config element's road — whether the track
  /// has a configuration, which raw packets then pass by, and whether each
  /// packet must be one frame whole (MP4's and Matroska's rule, table F).
  Adts {
    converted: bool,
    configured: bool,
    whole: bool,
  },
  /// `vp9_superframe`, and the hidden frames it holds: how many, their
  /// bytes, and the largest's.
  Vp9 { held: u8, bytes: u64, largest: u64 },
  /// `pgs_frame_merge`, and what it holds of a display set.
  Pgs(PgsState),
  /// A filter of another container that this muxer names and does not
  /// mirror: its packets reach it as handed over, and nothing is claimed
  /// of what it does with them but its name (table B).
  Unmirrored(AutomaticFilter),
  /// A length-prefix-to-Annex-B filter not yet inserted: the track's first
  /// packet decides — the filter is inserted where it holds five bytes or
  /// more and opens on no 4-byte start code, nor on a 3-byte one unless
  /// `configured` — the track's configuration of the length-prefixed form,
  /// asked by MPEG-TS alone — and never otherwise (`check_bitstream`,
  /// `mux.c` 1063–1068; `mpegtsenc.c` 2326–2331; `rawenc.c` 389–391).
  AnnexBUndecided {
    filter: AutomaticFilter,
    configured: bool,
  },
}

/// What a track's filter does with a packet ([`Filter::step`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Step {
  /// Whether the packet's own flags and side data reach the container, in a
  /// packet the filter puts out now or later: not where the filter drops
  /// them, with the packet's times.
  owns: bool,
  /// What the filter puts out now, by whose times each packet carries: what
  /// libavformat's interleaving and the container are handed at the
  /// packet's write, which every mirror of their timing moves on alone.
  emits: Emits,
  /// The largest packet the filter puts out with this one — its payload's
  /// bytes and its side data's — or `None` where it puts out none.
  largest: Option<u64>,
  /// The payload's bytes of the packet it puts out with this one's own
  /// times — `None` where it puts out none, or none of them — which the
  /// MOV family counts its average bit rate of (R22, Codex R21 2): AAC's
  /// frame past its ADTS header, VP9's superframe.
  out: Option<u64>,
  /// What the packets the filter holds after this one come to at the
  /// least, once put out — VP9's superframe of them and a frame of a byte,
  /// PGS's display set and its end segment — or `None` where it holds none.
  held: Option<u64>,
  /// The filter this packet inserts, where the track's first packet decides
  /// it: reported for the track at its write (table B).
  inserted: Option<AutomaticFilter>,
}

/// The packets a track's filter puts out with a packet, now, by whose times
/// each carries ([`Step::emits`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Emits {
  /// The display set the packet completes, held before it: it takes the
  /// times of the packet that held its presentation segment
  /// (`pgs_frame_merge.c` 132–136).
  held: Option<Timed>,
  /// Whether it puts out a packet with the packet's own times — one or
  /// more: the display sets one PGS packet holds whole share them.
  own: bool,
}

impl Emits {
  /// Nothing put out.
  const NONE: Self = Self {
    held: None,
    own: false,
  };

  /// The packet, as its own.
  const OWN: Self = Self {
    held: None,
    own: true,
  };

  /// The times of what is put out, in the order put out, the packet's own
  /// being `own`.
  fn times(self, own: Timed) -> impl Iterator<Item = Timed> + use<> {
    self.held.into_iter().chain(self.own.then_some(own))
  }
}

impl Filter {
  /// The filter the muxer libavformat resolved inserts for a timed track
  /// of `kind` and `codec` whose stream holds `extradata`, the automatic
  /// filters `on`, by `sites`, the muxer's (table B of the census). AAC's
  /// first packet decides: an ADTS one inserts the filter — MP4 and
  /// Matroska taking its frames one a packet, whole — and any other none,
  /// a configuration's packet of new extradata configuring a track that
  /// states none (R9: ruling 4a); raw AAC alone after it
  /// ([`PayloadRule::AdtsHeader`]).
  fn settle(sites: Sites, family: Family, codec: CodecId, extradata: &[u8], on: bool) -> Self {
    let annexb = sites
      .annexb
      .filter(|site| site.codecs.contains(&codec) && Sites::inserts(Some(site.insertion), on));
    if codec == CodecId::VP9 && Sites::inserts(sites.vp9, on) {
      Self::Vp9 {
        held: 0,
        bytes: 0,
        largest: 0,
      }
    } else if codec == CodecId::AAC && sites.aac && on {
      // The first packet decides, a track of no configuration's too: an
      // ADTS one inserts the filter, a configuration's packet of new
      // extradata configures the track and inserts none (R9: ruling 4a).
      Self::AdtsUndecided {
        configured: !extradata.is_empty(),
        parses: audio_specific_config_parses(extradata),
        whole: matches!(family, Family::Mp4 | Family::Matroska),
      }
    } else if codec == CodecId::HDMV_PGS_SUBTITLE && sites.pgs && on {
      Self::Pgs(PgsState::default())
    } else if codec == CodecId::AV1 && Sites::inserts(sites.av1, on) {
      Self::Unmirrored(AutomaticFilter::Av1Metadata)
    } else if sites.extract
      && on
      && extradata.is_empty()
      && [
        CodecId::H264,
        CodecId::HEVC,
        CodecId::VVC,
        CodecId::AV1,
        CodecId::MPEG4,
      ]
      .contains(&codec)
    {
      Self::Unmirrored(AutomaticFilter::ExtractExtradata)
    } else if let Some(site) = annexb {
      // The configuration's first byte, `configurationVersion` 1 for H.264
      // and HEVC, VVC's reserved `11111` (`mpegtsenc.c` 2319–2321).
      let (filter, mask, value) = match codec {
        CodecId::H264 => (AutomaticFilter::H264Mp4ToAnnexB, 0xff, 0x01),
        CodecId::HEVC => (AutomaticFilter::HevcMp4ToAnnexB, 0xff, 0x01),
        _ => (AutomaticFilter::VvcMp4ToAnnexB, 0xf8, 0xf8),
      };
      Self::AnnexBUndecided {
        filter,
        configured: site.configuration
          && extradata.first().is_some_and(|first| first & mask == value),
      }
    } else {
      Self::None
    }
  }

  /// The filter, named, where it is known at open.
  const fn named(self) -> Option<AutomaticFilter> {
    match self {
      Self::None | Self::AdtsUndecided { .. } | Self::AnnexBUndecided { .. } => None,
      Self::Adts { .. } => Some(AutomaticFilter::AacAdtsToAsc),
      Self::Vp9 { .. } => Some(AutomaticFilter::Vp9Superframe),
      Self::Pgs(_) => Some(AutomaticFilter::PgsFrameMerge),
      Self::Unmirrored(filter) => Some(filter),
    }
  }

  /// Holds a packet timed `timed`, of `bytes`, carrying `side` bytes of
  /// side data, to the filter, every packet it puts out held to `limit` —
  /// libavcodec's largest packet, which the laws lower: answers what the
  /// filter holds after it and what it puts out ([`Step`]), or the rule it
  /// breaks.
  fn step(
    self,
    timed: Timed,
    bytes: &[u8],
    side: u64,
    limit: u64,
  ) -> Result<(Self, Step), PayloadRule> {
    let len = bytes.len() as u64;
    let passed = Step {
      owns: true,
      emits: Emits::OWN,
      largest: Some(len + side),
      out: Some(len),
      held: None,
      inserted: None,
    };
    match self {
      Self::None | Self::Unmirrored(_) => Ok((self, passed)),
      // An ADTS header of more than two bytes inserts the filter, which
      // takes the packet (`mux.c` 1063–1068); anything else, never.
      Self::AdtsUndecided {
        configured,
        parses,
        whole,
      } => {
        if bytes.len() > 2 && u16::from_be_bytes([bytes[0], bytes[1]]) & 0xfff0 == 0xfff0 {
          if configured && !parses {
            return Err(PayloadRule::AdtsFrame);
          }
          let (filter, step) = Self::Adts {
            converted: false,
            configured,
            whole,
          }
          .step(timed, bytes, side, limit)?;
          Ok((
            filter,
            Step {
              inserted: Some(AutomaticFilter::AacAdtsToAsc),
              ..step
            },
          ))
        } else {
          Ok((Self::None, passed))
        }
      }
      Self::AnnexBUndecided { filter, configured } => {
        let start_code = |at: usize| {
          bytes
            .get(..at)
            .is_some_and(|code| code[..at - 1].iter().all(|&byte| byte == 0) && code[at - 1] == 1)
        };
        let inserts = bytes.len() >= 5 && !start_code(4) && (!start_code(3) || configured);
        Ok(if inserts {
          (
            Self::Unmirrored(filter),
            Step {
              inserted: Some(filter),
              ..passed
            },
          )
        } else {
          (Self::None, passed)
        })
      }
      Self::Adts {
        converted,
        configured,
        whole,
      } => match aac_conversion(bytes, !converted, configured) {
        Some(AacConversion::Passed) => Ok((self, passed)),
        Some(AacConversion::Frame { frame, output })
          if output >= 0 && (!whole || (frame == bytes.len() && output > 0)) =>
        {
          Ok((
            Self::Adts {
              converted: true,
              configured,
              whole,
            },
            Step {
              out: Some(output as u64),
              ..passed
            },
          ))
        }
        _ => Err(PayloadRule::AdtsFrame),
      },
      Self::Vp9 {
        held,
        bytes: sum,
        largest,
      } => {
        let (next, own) = vp9_superframe(held, bytes)?;
        let run = vp9_run((held, sum, largest), next, len, limit)?;
        let step = if own {
          // A frame shown alone, or a superframe, passes as it is; a frame
          // shown after hidden ones makes their superframe, which takes its
          // side data (`vp9_superframe.c` 148–150, 163–175).
          let out = if held == 0 {
            len
          } else {
            superframe_bytes(sum + len, largest.max(len), u64::from(held) + 1)
          };
          Step {
            owns: true,
            emits: Emits::OWN,
            largest: Some(out + side),
            out: Some(out),
            held: None,
            inserted: None,
          }
        } else {
          Step {
            owns: false,
            emits: Emits::NONE,
            largest: None,
            out: None,
            held: Some(superframe_bytes(
              run.0 + 1,
              run.1.max(1),
              u64::from(next) + 1,
            )),
            inserted: None,
          }
        };
        Ok((
          Self::Vp9 {
            held: next,
            bytes: run.0,
            largest: run.1,
          },
          step,
        ))
      }
      Self::Pgs(state) => pgs_frame_merge(state, timed, bytes, side, limit)
        .map(|(state, step)| (Self::Pgs(state), step)),
    }
  }
}

/// What `aac_adtstoasc` makes of a packet it takes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AacConversion {
  /// A raw packet on a configured track, passed as it is
  /// (`aac_adtstoasc.c` 51–52).
  Passed,
  /// One frame converted: its header's frame length, and the bytes put out
  /// — the payload after the header and its CRC, less, on the first frame
  /// converted with channel configuration 0, the program config element
  /// opening it, which the filter consumes with no check that it fits
  /// (80–95), so that the bytes put out may be fewer than none.
  Frame { frame: usize, output: i64 },
}

/// What `aac_adtstoasc` does with a packet of `bytes` (`aac_adtstoasc.c`
/// 39–128, over `ff_adts_header_parse`, `adts_header.c` 30–74, in FFmpeg
/// 9.0.1), the track `configured` or not, the packet the `first` it would
/// convert: [`AacConversion`], or `None` where the filter refuses it — a
/// packet shorter than a header (54–55); no sync word, a sample rate index
/// the table does not name (13 and past, `mpeg4audio_sample_rates.h`), a
/// frame length below the header's 7 bytes (`adts_header.c` 37–60); a CRC
/// over several raw data blocks (63–68); nothing after the header and its
/// CRC (70–72); on the first, a payload that does not open with a program
/// config element where the channel configuration is 0 (80–90).
fn aac_conversion(bytes: &[u8], first: bool, configured: bool) -> Option<AacConversion> {
  if configured && bytes.len() >= 2 && u16::from_be_bytes([bytes[0], bytes[1]]) >> 4 != 0xfff {
    return Some(AacConversion::Passed);
  }
  let mut bits = Bits { bytes, at: 0 };
  if bytes.len() < 7 || bits.read(12) != 0xFFF {
    return None;
  }
  // The id and the layer.
  bits.skip(3);
  let crc_absent = bits.read(1) == 1;
  // The profile.
  bits.skip(2);
  let sample_rate = bits.read(4);
  // The private bit.
  bits.skip(1);
  let channels = bits.read(3);
  // The originality, home and copyright bits.
  bits.skip(4);
  let frame = bits.read(13) as usize;
  // The buffer fullness.
  bits.skip(11);
  let blocks = bits.read(2);
  let header = if crc_absent { 7 } else { 9 };
  if sample_rate >= 13 || frame < 7 || (!crc_absent && blocks > 0) || bytes.len() <= header {
    return None;
  }
  let payload = (bytes.len() - header) as i64;
  let output = if first && channels == 0 {
    payload - pce_span(&bytes[header..])? as i64
  } else {
    payload
  };
  Some(AacConversion::Frame { frame, output })
}

/// Whether `bytes` is one ADTS frame `aac_adtstoasc` converts whole, as
/// MP4 and Matroska take AAC on a track with no configuration
/// (table F of the census, see [the module](self)): a frame the filter
/// converts ([`aac_conversion`]) whose length is the packet's own — the
/// filter strips the first header alone (`aac_adtstoasc.c` 70–73) — and
/// which leaves some bytes: on the track's `first` frame, the program
/// config element where the channel configuration names none is shorter
/// than its payload ([`pce_span`]). [`Filter::step`] holds such a track's
/// packets to it.
#[cfg(test)]
fn adts_frame(bytes: &[u8], first: bool) -> bool {
  matches!(
    aac_conversion(bytes, first, false),
    Some(AacConversion::Frame { frame, output }) if frame == bytes.len() && output > 0
  )
}

/// Whether a packet of `bytes` is the first frame AAC's `filter` converts —
/// the one whose new extradata the filter replaces with the configuration
/// it makes (`aac_adtstoasc.c` 98–103): an ADTS frame, where the filter has
/// converted none, or where the track's first packet inserts it.
fn first_conversion(filter: Filter, bytes: &[u8]) -> bool {
  match filter {
    Filter::Adts {
      converted: false,
      configured,
      ..
    } => matches!(
      aac_conversion(bytes, true, configured),
      Some(AacConversion::Frame { .. })
    ),
    Filter::AdtsUndecided { .. } => {
      bytes.len() > 2 && u16::from_be_bytes([bytes[0], bytes[1]]) & 0xfff0 == 0xfff0
    }
    _ => false,
  }
}

/// The bytes the program config element opening `payload` spans — its
/// element id, the element and its comment, through the byte alignment
/// before the comment — read as `aac_adtstoasc` and `ff_copy_pce_data`
/// read it (`aac_adtstoasc.c` 80–95; `mpeg4audio_copy_pce.h` 38–67 in
/// FFmpeg 9.0.1), or `None` where the payload opens with another element
/// than one, element id 5. The filter consumes exactly this span and no
/// more, with no check that it fits: a span past the payload leaves the
/// packet a negative size, and one that ends it leaves it empty (94–95),
/// so a first frame is converted whole only where the span is shorter
/// than its payload.
fn pce_span(payload: &[u8]) -> Option<usize> {
  pce_read(payload).map(|(span, _)| span)
}

/// The program config element opening `payload`, as `ff_copy_pce_data`
/// reads and writes it (`mpeg4audio_copy_pce.h` 38–67): the bytes it
/// consumes from the payload ([`pce_span`]) and the bytes it writes into
/// the configuration AAC's filter makes — the element's fields without its
/// id, aligned to a byte from their own start, then the comment's size and
/// its bytes — or `None` where the payload opens with another element.
fn pce_read(payload: &[u8]) -> Option<(usize, usize)> {
  let mut bits = Bits {
    bytes: payload,
    at: 0,
  };
  if bits.read(3) != 5 {
    return None;
  }
  // The element's tag, object type and sampling index.
  bits.skip(10);
  // Front, side and back elements, then LFE, data and coupling ones: five
  // bits each but LFE's and data's, four.
  let mut five_bit = bits.read(4) + bits.read(4) + bits.read(4);
  let four_bit = bits.read(2) + bits.read(3);
  five_bit += bits.read(4);
  // The mono, stereo and matrix mixdowns, each flagged.
  for width in [4, 4, 3] {
    if bits.read(1) == 1 {
      bits.skip(width);
    }
  }
  bits.skip(usize::try_from(five_bit * 5 + four_bit * 4).ok()?);
  // The fields copied, which `align_put_bits` aligns from the writer's own
  // start (61–62).
  let fields = bits.at - 3;
  // `align_get_bits`, over the reader that opened at the payload.
  bits.at = bits.at.div_ceil(8) * 8;
  let comment = usize::try_from(bits.read(8)).ok()?;
  bits.skip(comment * 8);
  Some((bits.at / 8, fields.div_ceil(8) + 1 + comment))
}

/// The bytes of the configuration AAC's filter makes of the ADTS frame
/// `bytes` it converts first: two of the header's fields, and the program
/// config element it copies where the channel configuration is 0
/// (`aac_adtstoasc.c` 75–117) — or `None` where the frame is not one the
/// filter converts ([`aac_conversion`]).
fn made_configuration(bytes: &[u8]) -> Option<usize> {
  let Some(AacConversion::Frame { .. }) = aac_conversion(bytes, true, false) else {
    return None;
  };
  let crc_absent = bytes[1] & 1 == 1;
  let channels = ((bytes[2] & 1) << 2) | (bytes[3] >> 6);
  let header = if crc_absent { 7 } else { 9 };
  if channels == 0 {
    pce_read(&bytes[header..]).map(|(_, copied)| 2 + copied)
  } else {
    Some(2)
  }
}

/// What VP9's automatic filter does with a packet of `bytes`, given the
/// hidden frames it `held` (`vp9_superframe_filter`, `vp9_superframe.c`
/// 101–181 in FFmpeg 9.0.1): answers how many it holds after it, and
/// whether the packet's own times, flags and side data reach the container
/// — a hidden frame's do not: it is held, and joined into the superframe of
/// the next frame the stream shows, which takes that frame's — or the rule
/// the packet breaks ([`PayloadRule::Superframe`]).
fn vp9_superframe(held: u8, bytes: &[u8]) -> Result<(u8, bool), PayloadRule> {
  // 111–118: an empty packet passes where nothing is held.
  let Some(&marker) = bytes.last() else {
    return if held == 0 {
      Ok((0, true))
    } else {
      Err(PayloadRule::Superframe)
    };
  };
  // 120–126: a superframe ends on its index, whose marker opens it too.
  let superframe = marker & 0xe0 == 0xc0 && {
    let frames = 1 + usize::from(marker & 0x7);
    let width = 1 + usize::from((marker >> 3) & 0x3);
    let index = 2 + frames * width;
    bytes.len() >= index && bytes[bytes.len() - index] == marker
  };
  // 131–141: the frame marker, the profile — a reserved bit after the
  // third — then whether it shows an existing frame, else its type and
  // whether it is shown.
  let mut bits = Bits { bytes, at: 0 };
  bits.skip(2);
  let profile = bits.read(1) | (bits.read(1) << 1);
  if profile == 3 {
    bits.skip(1);
  }
  let hidden = bits.read(1) == 0 && {
    bits.skip(1);
    bits.read(1) == 0
  };
  match (superframe, hidden) {
    // 143–147: a superframe after hidden frames.
    (true, _) if held > 0 => Err(PayloadRule::Superframe),
    // 148–150: a superframe, or a frame shown, passes where nothing is
    // held; a frame shown after hidden ones makes their superframe, timed
    // by it (163–175).
    (true, _) | (false, false) => Ok((0, true)),
    // 151–161: a seventh hidden frame in a row would be held only for the
    // filter to refuse whatever follows.
    (false, true) if held >= 6 => Err(PayloadRule::Superframe),
    (false, true) => Ok((held + 1, false)),
  }
}

/// The bytes the hidden frames VP9's filter holds come to after a packet of
/// `len` bytes: `before` the frames held, their bytes and the largest's,
/// and `after` how many it holds once it has taken the packet
/// ([`vp9_superframe`]) — or the superframe the run would make passing
/// `limit` ([`PayloadRule::SuperframeSize`]). A frame held is refused where
/// no frame shown after it — one byte at the least — could join the run
/// within the limit; a frame shown, where its superframe passes it. The
/// limit is [`PACKET_BYTES_MAX`]; the laws lower it.
fn vp9_run(
  (held, bytes, largest): (u8, u64, u64),
  after: u8,
  len: u64,
  limit: u64,
) -> Result<(u64, u64), PayloadRule> {
  if after > held {
    let (bytes, largest) = (bytes + len, largest.max(len));
    if superframe_bytes(bytes + 1, largest.max(1), u64::from(after) + 1) > limit {
      return Err(PayloadRule::SuperframeSize);
    }
    return Ok((bytes, largest));
  }
  if held > 0 && superframe_bytes(bytes + len, largest.max(len), u64::from(held) + 1) > limit {
    return Err(PayloadRule::SuperframeSize);
  }
  Ok((0, 0))
}

/// The bytes `merge_superframe` allocates for `frames` frames of `sum`
/// bytes, the largest `largest` (`vp9_superframe.c` 52–65): the frames,
/// then the index — a marker, each frame's size in as many bytes as the
/// largest's bit length needs (`av_log2(max) >> 3`, plus one), the marker
/// again. Counted wide: the filter's own `unsigned` sum wraps past 4 GiB.
fn superframe_bytes(sum: u64, largest: u64, frames: u64) -> u64 {
  let size_bytes = u64::from(largest.max(1).ilog2() / 8) + 1;
  sum + 2 + size_bytes * frames
}

/// What the PGS filter holds of a display set: whether it holds any of its
/// segments, whether one was its presentation segment, their bytes, the
/// side data's bytes and the times of the packet that held the
/// presentation segment — the set is put out with that packet's times and
/// side data (`pgs_frame_merge.c` 132–136) — and how many packets'
/// segments it holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct PgsState {
  holding: bool,
  presentation: bool,
  bytes: u64,
  side: u64,
  times: Option<Timed>,
  packets: u64,
}

/// The fewest bytes a held display set is completed with: an end segment,
/// its type and its 16-bit length of 0.
const PGS_END_SEGMENT_BYTES: u64 = 3;

/// What PGS's automatic filter does with a packet of `bytes`, carrying
/// `side` bytes of side data, given what it holds of a display set
/// (`frame_merge_filter`, `pgs_frame_merge.c` 70–157 in FFmpeg 9.0.1):
/// answers what it holds after it and what it puts out ([`Step`]) — a
/// display set takes the times, flags and side data of the packet holding
/// its presentation segment (132–136), and one packet may complete several
/// — or the rule the packet breaks: empty, which the filter drops (87–90),
/// or segments it would write marked corrupt — a display set it completes
/// with no presentation segment (59–68), or segments that do not parse
/// (93–130) — or a display set it would grow past `limit`
/// ([`PayloadRule::DisplaySetSize`]; `av_grow_packet`, 137–140), refused at
/// the packet after which no end segment fits. Each segment is a type byte
/// and a big-endian 16-bit length; a presentation segment, of type `0x16`,
/// is one per display set and at least 11 bytes; one of type `0x80` ends
/// the set. The limit is [`PACKET_BYTES_MAX`]; the laws lower it.
fn pgs_frame_merge(
  state: PgsState,
  timed: Timed,
  bytes: &[u8],
  side: u64,
  limit: u64,
) -> Result<(PgsState, Step), PayloadRule> {
  if bytes.is_empty() {
    return Err(PayloadRule::Empty);
  }
  let mut state = state;
  let mut own = false;
  // What the filter puts out of the packet, now: the set held before it,
  // which takes the times of the packet that held its presentation segment,
  // and the sets whose presentation segment it holds, which take its own.
  let mut emits = Emits::NONE;
  let mut largest: Option<u64> = None;
  let mut rest = bytes;
  // The filter takes a packet's display sets one at a time, the rest of
  // the packet after each (143–148).
  while !rest.is_empty() {
    let mut at = 0;
    let mut end = None;
    let mut presentation = false;
    while at + 3 <= rest.len() {
      let kind = rest[at];
      let len = usize::from(u16::from_be_bytes([rest[at + 1], rest[at + 2]])) + 3;
      if at + len > rest.len() {
        break;
      }
      if kind == 0x16 {
        if state.presentation || len < 11 {
          break;
        }
        state.presentation = true;
        presentation = true;
      }
      at += len;
      if kind == 0x80 {
        end = Some(at);
        break;
      }
    }
    match end {
      // 122–123: a whole display set, nothing held: put out as it is, with
      // the packet's own times and side data.
      Some(size) if !state.holding && size == rest.len() => {
        if !state.presentation {
          return Err(PayloadRule::PgsSegments);
        }
        largest = Some(largest.map_or(rest.len() as u64 + side, |most| {
          most.max(rest.len() as u64 + side)
        }));
        return Ok((
          PgsState::default(),
          Step {
            owns: true,
            emits: Emits { own: true, ..emits },
            largest,
            out: None,
            held: None,
            inserted: None,
          },
        ));
      }
      // 124–130: segments that stop parsing before the packet ends.
      None if at != rest.len() => return Err(PayloadRule::PgsSegments),
      _ => {}
    }
    own |= presentation;
    // The set takes the side data of the packet holding its presentation
    // segment: this one's, or the one the filter took it from.
    let set_side = if presentation { side } else { state.side };
    // The filter grows the set it holds by what it takes of the packet: the
    // segments to the set's end, or all of them (137–140).
    let held = state.bytes + end.unwrap_or(rest.len()) as u64;
    match end {
      Some(size) => {
        if held > limit {
          return Err(PayloadRule::DisplaySetSize);
        }
        if !state.presentation {
          return Err(PayloadRule::PgsSegments);
        }
        if presentation {
          emits.own = true;
        } else {
          emits.held = state.times;
        }
        largest = Some(largest.map_or(held + set_side, |most| most.max(held + set_side)));
        state = PgsState::default();
        rest = &rest[size..];
      }
      None => {
        // A set no end segment can complete within the limit is lost: the
        // packet that leaves it so decides it.
        if held + PGS_END_SEGMENT_BYTES > limit {
          return Err(PayloadRule::DisplaySetSize);
        }
        state = PgsState {
          holding: true,
          presentation: state.presentation,
          bytes: held,
          side: set_side,
          times: if presentation {
            Some(timed)
          } else {
            state.times
          },
          packets: state.packets + 1,
        };
        rest = &[];
      }
    }
  }
  let held = state
    .holding
    .then(|| state.bytes + PGS_END_SEGMENT_BYTES + if state.presentation { state.side } else { 0 });
  Ok((
    state,
    Step {
      owns: own,
      emits,
      largest,
      out: None,
      held,
      inserted: None,
    },
  ))
}

/// The channels ISO/IEC 23001-8 gives a position, as MP4's `chnl` box
/// writes them (`iso_channel_position`, `mov_chan.c` 652–703 in FFmpeg
/// 9.0.1): the rest of its table is reserved, positions with no channel of
/// libavutil's.
const ISO_CHANNEL_POSITIONS: [AVChannel; 32] = [
  AVChannel::AV_CHAN_FRONT_LEFT,
  AVChannel::AV_CHAN_FRONT_RIGHT,
  AVChannel::AV_CHAN_FRONT_CENTER,
  AVChannel::AV_CHAN_LOW_FREQUENCY,
  AVChannel::AV_CHAN_SIDE_LEFT,
  AVChannel::AV_CHAN_SIDE_RIGHT,
  AVChannel::AV_CHAN_FRONT_LEFT_OF_CENTER,
  AVChannel::AV_CHAN_FRONT_RIGHT_OF_CENTER,
  AVChannel::AV_CHAN_BACK_LEFT,
  AVChannel::AV_CHAN_BACK_RIGHT,
  AVChannel::AV_CHAN_BACK_CENTER,
  AVChannel::AV_CHAN_SURROUND_DIRECT_LEFT,
  AVChannel::AV_CHAN_SURROUND_DIRECT_RIGHT,
  AVChannel::AV_CHAN_SIDE_SURROUND_LEFT,
  AVChannel::AV_CHAN_SIDE_SURROUND_RIGHT,
  AVChannel::AV_CHAN_WIDE_LEFT,
  AVChannel::AV_CHAN_WIDE_RIGHT,
  AVChannel::AV_CHAN_TOP_FRONT_LEFT,
  AVChannel::AV_CHAN_TOP_FRONT_RIGHT,
  AVChannel::AV_CHAN_TOP_FRONT_CENTER,
  AVChannel::AV_CHAN_TOP_BACK_LEFT,
  AVChannel::AV_CHAN_TOP_BACK_RIGHT,
  AVChannel::AV_CHAN_TOP_BACK_CENTER,
  AVChannel::AV_CHAN_TOP_SIDE_LEFT,
  AVChannel::AV_CHAN_TOP_SIDE_RIGHT,
  AVChannel::AV_CHAN_TOP_CENTER,
  AVChannel::AV_CHAN_LOW_FREQUENCY_2,
  AVChannel::AV_CHAN_BOTTOM_FRONT_LEFT,
  AVChannel::AV_CHAN_BOTTOM_FRONT_RIGHT,
  AVChannel::AV_CHAN_BOTTOM_FRONT_CENTER,
  AVChannel::AV_CHAN_TOP_SURROUND_LEFT,
  AVChannel::AV_CHAN_TOP_SURROUND_RIGHT,
];

/// The codecs MP4 writes as ISO/IEC 23003-5 PCM, `ipcm` and `fpcm`
/// (`codec_mp4_tags`, `movenc.c` 9274–9285 in FFmpeg 9.0.1).
const MP4_PCM: [CodecId; 10] = [
  CodecId::PCM_S16BE,
  CodecId::PCM_S16LE,
  CodecId::PCM_S24BE,
  CodecId::PCM_S24LE,
  CodecId::PCM_S32BE,
  CodecId::PCM_S32LE,
  CodecId::PCM_F32BE,
  CodecId::PCM_F32LE,
  CodecId::PCM_F64BE,
  CodecId::PCM_F64LE,
];

/// What `av_channel_layout_channel_from_index` reads of a channel layout:
/// its order, its channels, its mask and its custom map.
#[derive(Debug, Clone, Copy)]
struct LayoutView<'a> {
  order: i32,
  channels: i32,
  mask: u64,
  map: &'a [CustomChannel],
}

impl<'a> LayoutView<'a> {
  /// The layout a ticket mirrors.
  fn of(layout: &'a ChannelLayoutTicket) -> Self {
    Self {
      order: layout.order(),
      channels: layout.channels(),
      mask: layout.mask(),
      map: layout.map(),
    }
  }

  /// The channel the layout names at `index`, as
  /// `av_channel_layout_channel_from_index` names it (`channel_layout.c`
  /// 673–701 in FFmpeg 9.0.1): a custom layout's from its map, an
  /// ambisonic one's ambisonic channels first, then — and a native
  /// layout's — the mask's bits from the lowest; none past the layout's
  /// channels, and none of an unspecified layout.
  fn channel_at(self, index: i32) -> Option<i32> {
    use AVChannelOrder as Order;
    if index < 0 || index >= self.channels {
      return None;
    }
    let mut index = index.unsigned_abs();
    if self.order == Order::AV_CHANNEL_ORDER_CUSTOM as i32 {
      return self.map.get(index as usize).map(CustomChannel::id);
    }
    if self.order == Order::AV_CHANNEL_ORDER_AMBISONIC as i32 {
      let ambisonic = self
        .channels
        .unsigned_abs()
        .saturating_sub(self.mask.count_ones());
      if index < ambisonic {
        return i32::try_from(index)
          .ok()
          .map(|index| AVChannel::AV_CHAN_AMBISONIC_BASE as i32 + index);
      }
      index -= ambisonic;
    } else if self.order != Order::AV_CHANNEL_ORDER_NATIVE as i32 {
      return None;
    }
    (0..64)
      .filter(|bit| self.mask & (1 << bit) != 0)
      .nth(index as usize)
  }
}

/// Whether MP4 writes PCM of `codec` laid out as `layout` whole: its
/// `chnl` box, written for `ipcm` and `fpcm` from two channels (`movenc.c`
/// 1521–1528), names one of ISO/IEC 23001-8's channel configurations or
/// each channel's position, and fails the trailer where neither is found
/// (`mov_write_chnl_tag`, 1299–1323). Every channel of a configuration has
/// a position (`iso_ch_layout_map`, `mov_chan.c` 244–259), so a layout
/// fails exactly where a channel has none (741–766).
fn mp4_pcm_layout_written(codec: CodecId, layout: LayoutView<'_>) -> bool {
  !MP4_PCM.contains(&codec)
    || layout.channels <= 1
    || (0..layout.channels).all(|index| {
      layout.channel_at(index).is_some_and(|channel| {
        ISO_CHANNEL_POSITIONS
          .iter()
          .any(|&position| position as i32 == channel)
      })
    })
}

/// What libavcodec's decoder of an audio codec does with the channel
/// layout its container reads back — the layout the track reads back
/// with, since `avformat_find_stream_info` opens the decoder on the track's
/// first packets and copies its layout into the stream (`demux.c`
/// 2926–2943, 3138–3163, 2566–2604 in FFmpeg 9.0.1): table E of the census,
/// each decoder's sources grepped for a write of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LayoutDecoder {
  /// It sets its own, from its bitstream, its configuration or its count —
  /// the stream's, which the trust model holds the declared layout to be.
  /// A decoder that sets one from the count by a convention of its own —
  /// DVD PCM's `av_channel_layout_default` (`libavcodec/pcm-dvd.c` 96–97),
  /// Speex's and SBC's of no order (`speexdec.c` 1503–1505, `sbcdec.c`
  /// 349–351), the speech codecs' mono, GSM's, QCELP's, EVRC's, iLBC's and
  /// the rest (by grep `ch_layout *= *(AVChannelLayout)AV_CHANNEL_LAYOUT_MONO`)
  /// — reads back that convention whatever the container writes: the
  /// decoder's, not a change the muxer makes, accepted under the trust
  /// model and not reported (R11, ruling 3).
  Own,
  /// It keeps the container's, or the build has none for the codec.
  Container,
  /// FLAC's: the container's, where it names as many channels as the
  /// stream holds; else FLAC's own order for the count
  /// (`ff_flac_set_channel_layout`, `libavcodec/flac.c` 173–185).
  Flac,
}

/// The audio codecs beside the PCM, ADPCM and DPCM blocks' whose decoder
/// keeps the container's channel layout: of no write of it (the census's
/// grep L1), or of one only where the container's count is not the
/// stream's (`adxdec.c` 76–81; `alsdec.c` 327–332; `qoadec.c` 98–102;
/// `shorten.c` 432–437), or where it states no count (`amrnbdec.c`
/// 174–177; `amrwbdec.c` 115–118).
const CONTAINER_LAYOUT_CODECS: [ffmpeg_next::ffi::AVCodecID; 34] = {
  use ffmpeg_next::ffi::AVCodecID as Id;
  [
    Id::AV_CODEC_ID_8SVX_EXP,
    Id::AV_CODEC_ID_8SVX_FIB,
    Id::AV_CODEC_ID_ACELP_KELVIN,
    Id::AV_CODEC_ID_APAC,
    Id::AV_CODEC_ID_APTX,
    Id::AV_CODEC_ID_APTX_HD,
    Id::AV_CODEC_ID_ATRAC1,
    Id::AV_CODEC_ID_ATRAC3,
    Id::AV_CODEC_ID_ATRAC3AL,
    Id::AV_CODEC_ID_BONK,
    Id::AV_CODEC_ID_DFPWM,
    Id::AV_CODEC_ID_DSD_LSBF,
    Id::AV_CODEC_ID_DSD_MSBF,
    Id::AV_CODEC_ID_DSD_LSBF_PLANAR,
    Id::AV_CODEC_ID_DSD_MSBF_PLANAR,
    Id::AV_CODEC_ID_DST,
    Id::AV_CODEC_ID_FASTAUDIO,
    Id::AV_CODEC_ID_FTR,
    Id::AV_CODEC_ID_G723_1,
    Id::AV_CODEC_ID_G729,
    Id::AV_CODEC_ID_HCA,
    Id::AV_CODEC_ID_HCOM,
    Id::AV_CODEC_ID_INTERPLAY_ACM,
    Id::AV_CODEC_ID_MACE3,
    Id::AV_CODEC_ID_MACE6,
    Id::AV_CODEC_ID_MISC4,
    Id::AV_CODEC_ID_FFWAVESYNTH,
    Id::AV_CODEC_ID_WMAV1,
    Id::AV_CODEC_ID_WMAV2,
    Id::AV_CODEC_ID_MP4ALS,
    Id::AV_CODEC_ID_QOA,
    Id::AV_CODEC_ID_SHORTEN,
    Id::AV_CODEC_ID_AMR_NB,
    Id::AV_CODEC_ID_AMR_WB,
  ]
};

/// The decoder `codec`'s layout meets ([`LayoutDecoder`]): FLAC's; the
/// container's for every PCM id but DVD's, Blu-ray's and SMPTE 302M's,
/// which read their own header (`pcm-dvd.c` 94–97; `pcm-bluray.c` 104–107;
/// `s302m.c` 74–93), for every ADPCM id but G.722's, G.726's and VIMA's,
/// which set mono or the count's default (`g722dec.c` 63–64; `g726.c`
/// 436–437; `vima.c` 151–152), for every DPCM id, for
/// [`CONTAINER_LAYOUT_CODECS`], and for a codec this build has no decoder
/// for; else the decoder's own.
fn layout_decoder(codec: CodecId) -> LayoutDecoder {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let raw = codec.raw();
  let within = |first: Id, last: Id| (first as i32..=last as i32).contains(&raw);
  let among = |ids: &[Id]| ids.iter().any(|&id| id as i32 == raw);
  if codec == CodecId::FLAC {
    LayoutDecoder::Flac
  } else if (within(Id::AV_CODEC_ID_PCM_S16LE, Id::AV_CODEC_ID_PCM_SGA)
    && !among(&[
      Id::AV_CODEC_ID_PCM_DVD,
      Id::AV_CODEC_ID_PCM_BLURAY,
      Id::AV_CODEC_ID_S302M,
    ]))
    || (within(
      Id::AV_CODEC_ID_ADPCM_IMA_QT,
      Id::AV_CODEC_ID_ADPCM_IMA_ESCAPE,
    ) && !among(&[
      Id::AV_CODEC_ID_ADPCM_G722,
      Id::AV_CODEC_ID_ADPCM_G726,
      Id::AV_CODEC_ID_ADPCM_G726LE,
      Id::AV_CODEC_ID_ADPCM_VIMA,
    ]))
    || within(Id::AV_CODEC_ID_ROQ_DPCM, Id::AV_CODEC_ID_CBD2_DPCM)
    || among(&CONTAINER_LAYOUT_CODECS)
    || mediaio_ffmpeg::ffi::find_decoder_raw(raw).is_none()
  {
    LayoutDecoder::Container
  } else {
    LayoutDecoder::Own
  }
}

/// FLAC's own channel order by count, one to eight (`flac_channel_layouts`,
/// `libavcodec/flac.c` 33–42): mono, stereo, 3.0, quad, 5.0 and 5.1 of side
/// channels, 6.1, 7.1 — the layouts its writers name in no comment
/// (`ff_flac_is_native_layout`, `flacenc_header.c` 50–62).
const FLAC_LAYOUTS: [u64; 8] = [0x4, 0x3, 0x7, 0x33, 0x607, 0x60F, 0x70F, 0x63F];

/// `av_channel_layout_default`'s layout by count, one to eight: the first
/// of `channel_layout_map` of as many channels (`channel_layout.c`
/// 190–231, 841–852) — mono, stereo, 2.1, 4.0, and 5.0 and 5.1 of back
/// channels, 6.1, 7.1.
const DEFAULT_LAYOUTS: [u64; 8] = [0x4, 0x3, 0xB, 0x107, 0x37, 0x3F, 0x70F, 0x63F];

/// The fields of an audio stream RIFF's format reads beside its layout.
#[derive(Debug, Clone, Copy)]
struct AudioStream {
  codec: CodecId,
  /// The codec tag the header settled.
  tag: u32,
  rate: i32,
}

/// RIFF's audio format, WAV's and Wave64's
/// (`ff_put_wav_header`, `riffenc.c` 54–232; `ff_get_wav_header`
/// and `parse_waveformatex`, `riffdec.c` 62–92, 141–275): a
/// WAVEFORMATEXTENSIBLE for a native layout but mono and stereo, above
/// 48 kHz, for E-AC-3 and DFPWM, and above 16 bits a sample but IEEE
/// float's (79–84), its channel mask the layout's below `0x40000`, else 0
/// (188–197) — a custom map's pointer never below it, an unspecified
/// layout's none — read back as the mask's layout where it names the
/// stream's channels; anything else, the count alone.
fn riff_layout(stream: AudioStream, layout: LayoutView<'_>) -> LayoutReadBack {
  use AVChannelOrder as Order;
  const DFPWM: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_DFPWM as i32);
  let native = layout.order == Order::AV_CHANNEL_ORDER_NATIVE as i32;
  let extensible = (native && layout.mask != 0x4 && layout.mask != 0x3)
    || stream.rate > 48_000
    || stream.codec == CodecId::EAC3
    || stream.codec == DFPWM
    || (stream.codec.bits_per_sample() > 16 && stream.tag != 0x0003);
  let mask = if native || layout.order == Order::AV_CHANNEL_ORDER_AMBISONIC as i32 {
    layout.mask
  } else {
    0
  };
  if extensible
    && mask != 0
    && mask < 0x4_0000
    && mask.count_ones() == layout.channels.unsigned_abs()
  {
    LayoutReadBack::Native { mask }
  } else {
    LayoutReadBack::Unordered {
      channels: layout.channels,
    }
  }
}

/// FLAC's channel mask comment, as raw FLAC and Matroska write it — for a
/// native layout within `0x3FFFF` that its own order does not name
/// (`flacenc.c` 244–259; `put_flac_codecpriv`, `matroskaenc.c` 1077–1114)
/// — and read it back (`flacdec.c` 207–219; `matroska_parse_flac`,
/// `matroskadec.c` 2183–2196); anything else, the count alone.
fn flac_comment_layout(layout: LayoutView<'_>) -> LayoutReadBack {
  if layout.order == AVChannelOrder::AV_CHANNEL_ORDER_NATIVE as i32
    && layout.mask & !0x3_FFFF == 0
    && !FLAC_LAYOUTS.contains(&layout.mask)
  {
    LayoutReadBack::Native { mask: layout.mask }
  } else {
    LayoutReadBack::Unordered {
      channels: layout.channels,
    }
  }
}

/// The channels of a native mask FLV's multichannel configuration keeps:
/// its first 18 bits, which FLV's own table shares, and the six from
/// `AV_CHAN_LOW_FREQUENCY_2`, which it moves to its bits 18–23
/// (`flv_write_multichannel_body`, `flvenc.c` 739–744; `flvdec.c`
/// 1736–1739).
const FLV_KEPT: u64 = 0x3_FFFF | (0x3F << AVChannel::AV_CHAN_LOW_FREQUENCY_2 as u64);

/// Whether FLV's reader refuses the multichannel configuration FLV writes
/// of `layout`, so that the stream reads back of no channels, which no
/// decoder takes, before one could set a layout its own: a native mask of
/// no channel the configuration
/// keeps ([`FLV_KEPT`]) — downmix's stereo, the wide and the surround
/// direct pairs, the side and top surround pairs, binaural — written as
/// zero, which `av_channel_layout_from_mask` refuses (`flvdec.c`
/// 1733–1742; R11, Codex R10 1). FLV writes the configuration for every
/// audio track of an extended header and of a layout neither mono nor
/// stereo (`flv_write_codec_header`, `flvenc.c` 910–913), which such a mask
/// never is. A custom map reads back whatever it holds, another order as
/// the count's default; the count, which FLV writes in 8 bits (726), past
/// 255 no codec FLV takes reaches — Opus's own count is 8 bits.
fn flv_layout_unreadable(layout: LayoutView<'_>) -> bool {
  layout.order == AVChannelOrder::AV_CHANNEL_ORDER_NATIVE as i32 && layout.mask & FLV_KEPT == 0
}

/// FLV's multichannel configuration, which it writes for an extended codec's
/// track (`flv_write_multichannel_body`, `flvenc.c` 722–761; 910–913) and
/// its reader takes (`flvdec.c` 1706–1745): a native mask of its first 18
/// bits and its six from `AV_CHAN_LOW_FREQUENCY_2`, the rest dropped; a
/// custom map's channels of those, `AV_CHAN_UNUSED`, and every other read
/// back as `AV_CHAN_UNKNOWN`; any other order as `av_channel_layout_default`'s
/// for the count — past eight channels, which FLAC's never are, the count
/// alone.
fn flv_multichannel_layout(layout: LayoutView<'_>) -> LayoutReadBack {
  use AVChannelOrder as Order;
  if layout.order == Order::AV_CHANNEL_ORDER_NATIVE as i32 {
    LayoutReadBack::Native {
      mask: layout.mask & FLV_KEPT,
    }
  } else if layout.order == Order::AV_CHANNEL_ORDER_CUSTOM as i32 {
    let low_2 = AVChannel::AV_CHAN_LOW_FREQUENCY_2 as i32;
    LayoutReadBack::Custom {
      channels: layout
        .map
        .iter()
        .map(|channel| match channel.id() {
          id @ (0..=17) => id,
          id if (low_2..=low_2 + 5).contains(&id) => id,
          id if id == AVChannel::AV_CHAN_UNUSED as i32 => id,
          _ => AVChannel::AV_CHAN_UNKNOWN as i32,
        })
        .collect(),
    }
  } else {
    default_layout(layout.channels)
  }
}

/// `av_channel_layout_default` of `channels`, one to eight
/// ([`DEFAULT_LAYOUTS`]); else the count alone.
fn default_layout(channels: i32) -> LayoutReadBack {
  usize::try_from(channels)
    .ok()
    .and_then(|channels| DEFAULT_LAYOUTS.get(channels.checked_sub(1)?))
    .map_or(LayoutReadBack::Unordered { channels }, |&mask| {
      LayoutReadBack::Native { mask }
    })
}

/// What `audited` writes of an audio track's channel layout `layout`, as
/// its reader reads it back, before a decoder (table E of the census, grep
/// L1): RIFF's format ([`riff_layout`]); Matroska's and WebM's Channels
/// element, the count alone (`matroskaenc.c` 2130; `matroskadec.c`
/// 2881–2887), but FLAC's comment ([`flac_comment_layout`]) — a codec
/// Matroska names not, which it would write as `A_MS/ACM` in RIFF's format,
/// its query refuses at the normal compliance (`mkv_query_codec`,
/// 3699–3713), the road unreached, every audio codec's open pinning it
/// (L142); raw FLAC's comment; MP4's PCM of two
/// channels or more its `chnl` box, a configuration or each channel's
/// position, read back as written (`mov_write_chnl_tag`, `movenc.c`
/// 1299–1339, 1524–1525; `ff_mov_read_chnl`, `mov_chan.c` 768–859) — a
/// layout it cannot write refused at open ([`MuxOpenError::ChannelLayout`]);
/// FLV's legacy flag of one or two channels, read back as
/// `av_channel_layout_default`'s (`flvdec.c` 1657–1669) — any other layout
/// refused at open — and its extended codecs' multichannel configuration
/// ([`flv_multichannel_layout`]); every other container's count alone —
/// MP4's other sample entries' (`movenc.c` 1438–1449; `mov.c` 2900–2901).
fn container_layout(
  audited: Audited,
  stream: AudioStream,
  layout: LayoutView<'_>,
) -> LayoutReadBack {
  let alone = LayoutReadBack::Unordered {
    channels: layout.channels,
  };
  match audited {
    Audited::Wav { .. } => riff_layout(stream, layout),
    Audited::Matroska | Audited::WebM | Audited::Flac if stream.codec == CodecId::FLAC => {
      flac_comment_layout(layout)
    }
    Audited::Mov(_) if MP4_PCM.contains(&stream.codec) && layout.channels > 1 => {
      LayoutReadBack::canonical(layout)
    }
    Audited::Flv if stream.codec == CodecId::FLAC => flv_multichannel_layout(layout),
    Audited::Flv => default_layout(layout.channels),
    _ => alone,
  }
}

/// The channel layout an audio track declared as `layout` reads back with
/// out of `audited`'s file ([`Uncarried::ChannelLayout`]): the decoder's
/// own, the stream's, which the trust model holds the declared one to be —
/// a custom channel's name aside, which no container writes; the
/// container's ([`container_layout`]); or FLAC's of it ([`LayoutDecoder`]).
fn layout_read_back(
  audited: Audited,
  stream: AudioStream,
  layout: LayoutView<'_>,
) -> LayoutReadBack {
  match layout_decoder(stream.codec) {
    LayoutDecoder::Own => LayoutReadBack::canonical(layout),
    LayoutDecoder::Container => container_layout(audited, stream, layout),
    LayoutDecoder::Flac => {
      let read = container_layout(audited, stream, layout);
      if !matches!(read, LayoutReadBack::Unordered { .. }) && read.channels() == layout.channels {
        read
      } else {
        usize::try_from(layout.channels)
          .ok()
          .and_then(|channels| FLAC_LAYOUTS.get(channels.checked_sub(1)?))
          .map_or(
            LayoutReadBack::Unordered {
              channels: layout.channels,
            },
            |&mask| LayoutReadBack::Native { mask },
          )
      }
    }
  }
}

/// Whether a track declared as `layout` reads back with it, channel by
/// channel as `av_channel_layout_compare` compares two (`channel_layout.c`
/// 811–839): two of no order alike, one of no order and another apart —
/// and no custom channel named.
fn layout_kept(layout: LayoutView<'_>, back: &LayoutReadBack) -> bool {
  use AVChannelOrder as Order;
  let unordered = layout.order == Order::AV_CHANNEL_ORDER_UNSPEC as i32;
  let named = layout.order == Order::AV_CHANNEL_ORDER_CUSTOM as i32
    && layout
      .map
      .iter()
      .any(|channel| channel.name_bytes()[0] != 0);
  !named
    && back.channels() == layout.channels
    && match back {
      LayoutReadBack::Unordered { .. } => unordered,
      _ => {
        !unordered
          && (0..layout.channels).all(|index| layout.channel_at(index) == back.channel_at(index))
      }
    }
}

/// Which packet side data a container writes on a track, and what it keeps
/// of it — the side-data table (see [the module](self)), from the muxers'
/// source in FFmpeg 9.0.1.
#[derive(Debug, Clone)]
struct SideRules {
  family: Family,
  /// The audited muxer, where the track takes packets.
  audited: Option<Audited>,
  kind: TrackKind,
  codec: CodecId,
  sample_rate: i32,
  frame_size: i32,
  initial_padding: i32,
  /// The stream's configuration: new extradata equal to it changes nothing.
  extradata: Vec<u8>,
}

impl SideRules {
  /// A track of which nothing is claimed: another container's, or one that
  /// takes no packet.
  const fn unclaimed() -> Self {
    Self {
      family: Family::Other,
      audited: None,
      kind: TrackKind::Unknown,
      codec: CodecId::NONE,
      sample_rate: 0,
      frame_size: 0,
      initial_padding: 0,
      extradata: Vec::new(),
    }
  }

  /// A timed track of `kind` in `audited`, of `family`, its stream held
  /// as `codec`.
  fn of((family, audited): (Family, Audited), kind: TrackKind, codec: &StreamCodec) -> Self {
    Self {
      family,
      audited: Some(audited),
      kind,
      codec: codec.codec(),
      sample_rate: codec.sample_rate(),
      frame_size: codec.frame_size(),
      initial_padding: codec.initial_padding(),
      extradata: codec.extradata().to_vec(),
    }
  }

  /// What the container makes of `entry` on a packet of the track whose own
  /// side data reaches it — `None` where it keeps it, or where the entry says
  /// nothing; `first` says whether the packet is the track's first.
  fn fate(&self, entry: &SideDataEntry, first: bool) -> Option<SideDataFate> {
    use AVPacketSideDataType as T;
    use SideDataFate::{Dropped, PossiblyDropped};
    let is = |kind: T| entry.kind() == kind as i32;
    let data = entry.data();
    let either_matroska = self.family == Family::Matroska || self.family == Family::WebM;
    if self.family == Family::Other {
      self
        .audited
        .and_then(|audited| self.audited_fate(audited, entry))
    } else if is(T::AV_PKT_DATA_NEW_EXTRADATA) {
      // MP4 writes new extradata as a sample description from the packet
      // on, or as the configuration of a track that had none (`movenc.c`
      // 7044–7074, 7412–7429); Matroska rewrites an AAC or FLAC track's
      // configuration with it, which a later packet's replaces in turn
      // (`matroskaenc.c` 3065–3097), and ignores any other (3098–3115).
      if data.is_empty() || data == self.extradata {
        None
      } else if self.family == Family::Mp4 {
        // MP4 writes its sample entry's configuration box from the sample
        // description's extradata, which new extradata replaces from the
        // packet on — but where the codec's writer reads none of it
        // ([`mp4_entry_reads_extradata`]).
        (!mp4_entry_reads_extradata(self.codec)).then_some(Dropped)
      } else if self.family == Family::Matroska
        && (self.codec == CodecId::AAC || self.codec == CodecId::FLAC)
      {
        Some(PossiblyDropped)
      } else if either_matroska && self.codec == CodecId::AV1 && self.extradata.is_empty() && first
      {
        // An AV1 track of no configuration takes its first packet's as its
        // CodecPrivate (3098–3115).
        None
      } else {
        Some(Dropped)
      }
    } else if is(T::AV_PKT_DATA_SKIP_SAMPLES) {
      if data.iter().all(|&byte| byte == 0) {
        return None;
      }
      if data.len() != 10 || self.sample_rate <= 0 {
        return Some(Dropped);
      }
      if self.family == Family::Mp4 {
        // MP4 reads the end skip alone, and only to trim the track's end in
        // its edit list — which the last packet's sets — where the codec
        // fixes a frame's samples (`movenc.c` 7311–7319, 7333–7342).
        return Some(if self.frame_size == 0 {
          Dropped
        } else {
          PossiblyDropped
        });
      }
      // Matroska writes an audio block's end skip as its discard padding
      // (`matroskaenc.c` 2922–2934), and a start skip only as the stream's
      // codec delay, from its initial padding (2089–2104), which its reader
      // gives back to the track's first packet (`matroskadec.c`
      // 2896–2901); the reasons, never.
      let start = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
      let start_kept = start == 0 || (first && i64::from(start) == i64::from(self.initial_padding));
      let kept = self.kind == TrackKind::Audio && start_kept && data[8] == 0 && data[9] == 0;
      (!kept).then_some(Dropped)
    } else if either_matroska
      && (is(T::AV_PKT_DATA_WEBVTT_IDENTIFIER) || is(T::AV_PKT_DATA_WEBVTT_SETTINGS))
    {
      // A WebVTT cue's lines (`matroskaenc.c` 2828–2855, 3591–3593).
      (self.codec != CodecId::WEBVTT).then_some(Dropped)
    } else if either_matroska && is(T::AV_PKT_DATA_MATROSKA_BLOCKADDITIONAL) {
      // The codec's own block addition, id 1, alone (2936–2946).
      let id = data.first_chunk::<8>().map(|id| u64::from_be_bytes(*id));
      (id != Some(1)).then_some(Dropped)
    } else if either_matroska
      && (is(T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS)
        || is(T::AV_PKT_DATA_DYNAMIC_HDR_SMPTE_2094_APP5)
        || is(T::AV_PKT_DATA_LCEVC))
    {
      // A video block's ITU-T T.35 additions (2947–3006), which the reader
      // turns back into their kinds (`matroskadec.c` 4038–4130).
      (self.kind != TrackKind::Video).then_some(Dropped)
    } else {
      Some(Dropped)
    }
  }

  /// What a container of table H makes of `entry` (the side-data rows of
  /// table H of the census): what its writer reads of a packet's side data
  /// is kept, or possibly; the rest is dropped. An entry that says nothing
  /// — empty new extradata or new extradata equal to the stream's, skip
  /// samples of none — is no loss.
  fn audited_fate(&self, audited: Audited, entry: &SideDataEntry) -> Option<SideDataFate> {
    use AVPacketSideDataType as T;
    use SideDataFate::{Dropped, PossiblyDropped};
    let is = |kind: T| entry.kind() == kind as i32;
    let data = entry.data();
    if is(T::AV_PKT_DATA_NEW_EXTRADATA) {
      if data.is_empty() || data == self.extradata {
        return None;
      }
      // FLV writes a new sequence header of it for these, at the packet
      // (`flvenc.c` 1252–1263).
      if audited == Audited::Flv
        && [
          CodecId::AAC,
          CodecId::H264,
          CodecId::MPEG4,
          CodecId::HEVC,
          CodecId::VVC,
          CodecId::AV1,
          CodecId::VP9,
          CodecId::OPUS,
          CodecId::FLAC,
        ]
        .contains(&self.codec)
      {
        return None;
      }
      return Some(match audited {
        // The STREAMINFO the trailer rewrites the header's with, the last
        // packet's carrying one of its length (`flacenc.c` 283–301,
        // 341–350).
        Audited::Flac if data.len() == FLAC_STREAMINFO_BYTES => PossiblyDropped,
        // A track that states no configuration takes the first as its
        // configuration, its fields written in each frame's header
        // (`adtsenc.c` 165–179); with one, every one is ignored.
        Audited::Adts if self.extradata.is_empty() => PossiblyDropped,
        _ => Dropped,
      });
    }
    // MPEG-TS writes a packet's PES stream id as its PES packet's, which its
    // reader puts on each packet it reads, and an Opus packet's end trim in
    // its control header beside the start the initial padding makes
    // (`mpegtsenc.c` 1883–1886, 2079–2111).
    if audited == Audited::MpegTs
      && (is(T::AV_PKT_DATA_MPEGTS_STREAM_ID)
        || (is(T::AV_PKT_DATA_SKIP_SAMPLES) && self.codec == CodecId::OPUS))
    {
      return None;
    }
    if is(T::AV_PKT_DATA_SKIP_SAMPLES) {
      if data.iter().all(|&byte| byte == 0) {
        return None;
      }
      return Some(Dropped);
    }
    Some(Dropped)
  }
}

/// How a track reaches the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Road {
  Timed,
  Attachment,
  Cover,
  NotWritten,
}

/// The write side's two vocabularies of refusal.
enum Refusal {
  Portable(MuxRefusal),
  Container(FfmpegMuxRefusal),
}

impl Refusal {
  fn with_packet<P>(self, packet: P) -> MuxError<MuxFault, FfmpegMuxRefusal, P> {
    match self {
      Self::Portable(refusal) => MuxError::Refused { refusal, packet },
      Self::Container(refusal) => MuxError::Backend { refusal, packet },
    }
  }
}

/// A packet admitted: where it goes and what libavformat is told.
struct Plan {
  track: TrackIndex,
  stream: usize,
  /// What the packet does to libavformat's shift, where this muxer mirrors
  /// it.
  shift: Option<ShiftStep>,
  dts: Timestamp,
  times: PacketTimes,
  /// The last of what libavformat's interleaving is handed at the packet's
  /// write, by the times it carries: what the track's filter puts out
  /// ([`Emits`]).
  last: Option<Timed>,
  /// Whether this muxer holds the packet, with its display set, handing
  /// libavformat nothing.
  holds: bool,
  /// What the filter puts out with the packet, and its own times: of a
  /// held one, what its track's packets put out once handed.
  emits: Emits,
  own: Timed,
  /// Whether the packet reaches the container marked a key frame.
  key: bool,
  /// What the track's automatic filter holds after the packet.
  filter: Filter,
  /// What the container learns of the track from the packet.
  learned: Learned,
  /// What the commit made of the judgment's choices (R15).
  paid: Paid,
  /// MPEG-TS's raw AAC: what its write puts before the payload (R20, r3).
  adts: Option<AdtsFraming>,
  /// A track whose records are this muxer's: the rewrite its write makes
  /// of the payload, and the record of its new extradata (#94).
  rewrite: Option<Rewriting>,
  record: Option<(nal::Form, usize)>,
  /// What the report learns from the packet, once it is written.
  uncarried: Vec<Uncarried>,
}

/// A timed packet judged ([`CarrierMuxer::decide`]): every rule met,
/// nothing allocated for it — its commit's to make (R15, Codex R14 3).
struct Decided<'p> {
  track: TrackIndex,
  stream: usize,
  shift: Option<ShiftStep>,
  dts: Timestamp,
  times: PacketTimes,
  last: Option<Timed>,
  holds: bool,
  emits: Emits,
  own: Timed,
  pts_ticks: Option<i64>,
  dts_ticks: i64,
  step: Step,
  filter: Filter,
  learned: Learned,
  choices: Choices<'p>,
}

/// What a track's filter puts out with a packet, read in place: the times
/// of what the packets this muxer held of the track put out, then the
/// packet's own ([`Emits`]) — nothing allocated (R15, Codex R14 3).
#[derive(Debug, Clone, Copy)]
struct Outputs<'a> {
  held: &'a [Timed],
  emits: Emits,
  own: Timed,
}

impl<'a> Outputs<'a> {
  /// Nothing put out: of a packet this muxer holds, of `own` times.
  const fn none(own: Timed) -> Self {
    Self {
      held: &[],
      emits: Emits::NONE,
      own,
    }
  }

  fn iter(self) -> impl Iterator<Item = Timed> + 'a {
    self.held.iter().copied().chain(self.emits.times(self.own))
  }

  fn len(self) -> usize {
    self.iter().count()
  }

  fn is_empty(self) -> bool {
    self.iter().next().is_none()
  }

  fn last(self) -> Option<Timed> {
    self.iter().last()
  }
}

/// What a container learns of a track from a packet it writes, for the
/// next one's judgment.
#[derive(Debug, Clone, Default)]
struct Learned {
  /// MP4: the sample MP4 writes with the packet, where it writes one —
  /// not where it holds the packet (table C″ of the census).
  sample: Option<Sample>,
  /// Whether the container writes a sample or a block of the packet: not
  /// of a configuration's packet ([`PacketRules::takes_config`]).
  writes: bool,
  /// MP4 `mov_text`: the samples MP4 has written of the track after the
  /// cue.
  cues: Option<Cues>,
  /// MP4 AC-3 and E-AC-3: what MP4 has learned of the frames.
  ac3: Option<Ac3State>,
  /// MP4 E-AC-3: a packet joined to the sample MP4 makes of the frames it
  /// holds, which takes the run's first packet's side data: the packet's
  /// own is never written, but its new extradata, which MP4 reads before
  /// holding it (`movenc.c` 7044–7074, 7175–7181).
  joined: bool,
  /// libavformat's remainder of the decode time it counts after the
  /// track's packets, after the packet ([`NextDts`]).
  remainder: Option<i128>,
  /// What the packet leaves of the bounds of the sums libavformat's shift
  /// moves, before its first write, unmoved ([`Held::need`]).
  need: Option<i128>,
  /// FLV: the latest end of the packet's tags, unmoved ([`ShiftNow::flv_end`]).
  flv_end: Option<i128>,
  /// The packet's duration as offered is not kept — a negative one, which
  /// libavformat or the container writes as zero, or as libavformat's
  /// guess; or a `mov_text` cue shortens the duration MP4 keeps of the last
  /// one (table C″).
  durations: bool,
  /// ADTS: what the muxer knows of the configuration after the packet.
  adts: Option<AdtsMirror>,
  /// The bytes the container writes of the packet.
  bytes: u64,
  /// MPEG-TS: the bytes of an audio track's packets it holds after the
  /// packet ([`TsPes`]).
  ts_held: Option<u64>,
  /// MPEG-TS Opus: the start trim left after the packet.
  ts_trim: Option<i64>,
  /// MPEG-TS's raw AAC: the packet's frame carries the program config
  /// element, which no later frame does (R20, r3).
  ts_pce_sent: bool,
  /// The MOV family's constant-size audio: what MP4 counts of the packet
  /// ([`Mp4Place`]).
  mp4_place: Option<Mp4Place>,
  /// The MOV family: the entries MP4 has made in the track's table of
  /// samples after the packet ([`PayloadRule::SampleTable`]).
  mp4_entries: Option<u64>,
  /// The MOV family: the bound of the track's `stsd` after the packet,
  /// where its descriptions grow ([`TrackState::stsd`]).
  stsd: Option<u64>,
  /// The bytes the container writes of the packet's sample.
  written: u64,
  /// FLV: whether the track's configuration after the packet has its
  /// packets rewritten to length prefixes ([`flv_rewrites`]).
  flv_rewrites: Option<bool>,
  /// A track whose records are this muxer's: whether the configuration in
  /// use after the packet is one it made no record of
  /// ([`TrackState::unconverted`]), where the packet brings one.
  unconverted: Option<bool>,
  /// WAV's fact chunk: the earliest and latest presentation times after the
  /// packet.
  presented: Option<(i128, i128)>,
  /// WAV's fact chunk: the packet's duration as handed and as offered,
  /// the last.
  wav_last: Option<(i128, Option<Timestamp>)>,
  /// Whether the packet brings the track's configuration
  /// ([`TrackState::configured`]).
  configured: bool,
  /// IVF: the frames after the packet.
  ivf_frames: Option<u64>,
  /// The MOV family: what its trailer counts the track's average bit rate
  /// of after the packet ([`Mp4Counts`]).
  mp4_counts: Option<Mp4Counts>,
  /// MP4's joined TTML: the paragraphs' bytes and latest end after the
  /// packet.
  ttml: Option<TtmlCounts>,
  /// The MOV family but AVIF: its edit list's span after the packet
  /// ([`EditSpan`]).
  edit: Option<EditSpan>,
  /// The MOV family: the samples movenc writes with the packet, each its
  /// decode time and bytes — a `mov_text` cue's empty sample before it, and
  /// the cue — for the write audit's tables ([`SampleMirror`]).
  mov_samples: [Option<(i64, u64)>; 2],
  /// The MOV family: whether the sample the packet makes on its own road,
  /// one a packet, is a sync sample and whether it is disposable — for the
  /// write audit's flag tables ([`FlagsMirror`]).
  mov_flag: Option<(bool, bool)>,
  /// FLV: the data size of the tag it writes of the packet (A26).
  flv_frame: Option<u64>,
  /// FLV: the configuration reaching it with the packet — its length, its
  /// fold, its sequence header's record ([`flv_record`]) and whether that
  /// rests on the trust model (R8) — which it writes a sequence header of
  /// where it differs from its current one (R12).
  flv_config: Option<(u64, u64, u64, bool)>,
  /// Matroska and WebM AV1 of no configuration: what the write audit
  /// expects of the CodecPrivate the packet's new extradata makes
  /// ([`ExtradataRule::MatroskaAv1`]).
  mkv_private: Option<MkvPrivate>,
}

/// The write audit's walk of a written file (findit-studio/mediaio#95):
/// the MOV family's, in its mode, FLV's, Matroska's and WebM's, or raw
/// FLAC's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Walked {
  Mov(MovMode),
  Flv,
  Mkv,
  Flac,
}

/// The runs the write audit's tables have been pushed on this thread — a
/// table's entry or run each on the walk's side, a sample or a run of them
/// on the muxer's: the laws' seam, which counts the trailer's work (L240).
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub fn audit_pushes() -> u64 {
  audit::pushes()
}

/// The FFmpeg muxer, on carrier `C` — see [the module](self).
pub struct CarrierMuxer<W, C: FfmpegCarrier> {
  output: Output<W>,
  container: ContainerName,
  tracks: Vec<TrackState>,
  /// The one map from the output's streams back to the table, made at
  /// open: each stream's track at its ordinal, as `add_stream` answered
  /// it — libavformat numbers each new stream the count before it
  /// (`avformat_new_stream`, `options.c` 305, 322 in FFmpeg 9.0.1). Every
  /// crossing between the table and an order libavformat makes of the
  /// streams goes through it (Codex R2).
  streams: Box<[TrackIndex]>,
  limits: PacketLimits,
  bounds: Bounds,
  /// What the open answered, then what writing has learned.
  report: MuxReport,
  /// libavformat's shift of every stream's times, where it makes one and
  /// this muxer mirrors it.
  shift: Option<Shift>,
  /// PGS: the packets of each display set left open, in the order offered,
  /// which no packet has completed ([`Self::take_held`]).
  held: Vec<HeldPacket<C::Buffer>>,
  /// The MOV family: the bound of the `moov`'s own boxes, its covers', its
  /// chapters' and its streams' `pssh` boxes ([`PayloadRule::MovieBox`]);
  /// `None` of another container.
  movie: Option<u64>,
  /// The MOV family: the samples of the chapter track its mode makes of the
  /// chapters, one a chapter; `None` where it makes none.
  chapter_samples: Option<u64>,
  /// The MOV family: its mode, and whether its sample entries write the
  /// `btrt` ([`WriteBtrt`]); `None` of another container.
  bit_rates: Option<(MovMode, bool)>,
  /// The MOV family's chapter track: what its trailer counts its average
  /// bit rate of, its samples' bytes and its duration
  /// ([`chapter_track_inputs`]); `None` where its mode makes none.
  chapter_counts: Option<(u128, i128)>,
  /// The MOV family: its movie timescale ([`mp4_movie_timescale`]), which
  /// its edit lists count their spans in; `None` of another container.
  movie_timescale: Option<i64>,
  /// The write audit's walk, where its tap is on the output ([`Audit`]).
  audit: Option<Walked>,
  /// The MOV family's chapter track as the write audit expects it, made at
  /// open from the chapters; `None` where its mode makes none.
  chapter_trak: Option<ExpectedTrak>,
  /// The MOV family's movie `udta` as the write audit expects it, made at
  /// open ([`movie_user_data`]; A7).
  movie_user_data: MovieUserData,
  /// The MOV family's `pssh` boxes as the write audit expects them, made at
  /// open ([`pssh_written`]; A1).
  protection: Runs,
  /// The chapter track's samples as the write audit expects them, for the
  /// laws' seam ([`Self::expected_chapter_samples`]).
  #[cfg(feature = "test-support")]
  chapter_track: Vec<(i64, u64, i64)>,
  _carrier: PhantomData<fn() -> C>,
}

/// What a muxer's open runs for a law: around its header
/// ([`OpenHooks`]); nothing, outside one.
#[derive(Default)]
struct Hooks {
  header: Option<Box<dyn FnMut(bool)>>,
  /// Leaves libavformat its own conversion of an Annex B stream
  /// ([`OpenHooks::with_ffmpeg_conversion`]).
  ffmpeg_converts: bool,
  /// A plant over the bytes libavformat hands the sink
  /// ([`Output::set_write_plant`]).
  #[cfg(feature = "test-support")]
  plant: Option<WritePlant>,
  /// What runs around libavformat's take of each packet
  /// ([`Output::set_write_hook`]).
  #[cfg(feature = "test-support")]
  packets: Option<Box<dyn FnMut(bool) + Send>>,
}

/// A plant over the bytes libavformat hands the sink: each run's offset,
/// and its bytes, rewritten in place ([`Output::set_write_plant`]).
#[cfg(feature = "test-support")]
type WritePlant = Box<dyn FnMut(u64, &mut [u8]) + Send>;

/// Test support: what a law runs inside a muxer's open
/// ([`CarrierMuxer::open_hooked`]).
#[cfg(feature = "test-support")]
#[doc(hidden)]
#[derive(Default)]
pub struct OpenHooks(Hooks);

#[cfg(feature = "test-support")]
impl OpenHooks {
  /// Runs `header` just before libavformat writes the header, with `true`,
  /// and just after it answers, with `false`: where a law holds libavutil's
  /// allocations to a size around the header alone.
  #[must_use]
  pub fn with_header(mut self, header: impl FnMut(bool) + 'static) -> Self {
    self.0.header = Some(Box::new(header));
    self
  }

  /// Plants `change` over the bytes libavformat hands the sink, from the
  /// header on, before the sink and the write audit's tap see them
  /// ([`Output::set_write_plant`]): where a law writes a file otherwise
  /// than FFmpeg does, to show the audit names it.
  #[must_use]
  pub fn with_plant(mut self, change: impl FnMut(u64, &mut [u8]) + Send + 'static) -> Self {
    self.0.plant = Some(Box::new(change));
    self
  }

  /// Leaves libavformat its own conversion of an Annex B stream — the
  /// configuration record its writers make and the packets its rewriters
  /// rewrite — in place of the records and packets this muxer makes itself
  /// (findit-studio/mediaio#94): the road every release before took, kept
  /// for the law that writes one stream both ways and holds the two files
  /// to each other, byte for byte.
  #[must_use]
  pub fn with_ffmpeg_conversion(mut self) -> Self {
    self.0.ffmpeg_converts = true;
    self
  }

  /// Runs `hook` around libavformat's take of each packet the muxer
  /// writes, with `true` just before `av_interleaved_write_frame` — the
  /// packet built — and with `false` as it answers
  /// ([`Output::set_write_hook`]): where a law holds libavutil's
  /// allocations to a size during a packet's write alone (the design
  /// gate's condition 5).
  #[must_use]
  pub fn with_packets(mut self, hook: impl FnMut(bool) + Send + 'static) -> Self {
    self.0.packets = Some(Box::new(hook));
    self
  }
}

/// The bound the MOV family's `moov` is judged by, as it stands
/// ([`PayloadRule::MovieBox`]; R14): the laws' seam.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MovieBoxBound {
  /// The `moov`'s, in bytes.
  pub total: u64,
  /// Each track's per-sample tables, of the tracks its `moov` holds, in
  /// their order, and the chapter track's last: each box's type and its
  /// bound ([`moov_tables`]); `co64` stands for `stco` too.
  pub tables: Vec<Vec<([u8; 4], u64)>>,
  /// Each such track's `stsd` bound, in the same order.
  pub stsd: Vec<u64>,
  /// The most bytes the `moov` may come to: the `UINT32_MAX` of its size,
  /// AVIF's `INT_MAX` ([`avif_movie_bound`]; R19), or lower where a seam
  /// lowered it.
  pub limit: u64,
}

/// The FFmpeg muxer over the **view** lane's packets — what
/// `mediadecode-ffmpeg`'s `FfmpegDemuxer` delivers.
pub type FfmpegMuxer<W> = CarrierMuxer<W, View>;

/// The FFmpeg muxer over the **owned** lane's packets.
pub type FfmpegOwnedMuxer<W> = CarrierMuxer<W, Owned>;

impl<W, C> CarrierMuxer<W, C>
where
  W: Write + Seek + Send + 'static,
  C: FfmpegCarrier + CarrierOps,
{
  /// Opens a muxer for `container` writing into `sink`, with one track
  /// per description in `tracks` — the track at `TrackIndex::new(i)` is
  /// the `i`-th — and `chapters`, each packet's payload bounded by `limits`
  /// and libavformat's automatic filters on: [`Self::open_with`] with
  /// [`MuxOptions::new`] and those limits.
  pub fn open(
    sink: W,
    container: ContainerName,
    tracks: Vec<TrackDescription<Ffmpeg, C::Buffer, CodecTicket>>,
    chapters: &[Chapter<Ffmpeg>],
    limits: PacketLimits,
  ) -> Result<(Self, MuxReport), MuxOpenError> {
    Self::open_with(
      sink,
      container,
      tracks,
      chapters,
      MuxOptions::new().with_limits(limits),
    )
  }

  /// Opens a muxer for `container` writing into `sink`, with one track
  /// per description in `tracks` — the track at `TrackIndex::new(i)` is
  /// the `i`-th — and `chapters`, as `options` say.
  ///
  /// Judges the whole table first and writes nothing on a refusal
  /// ([`MuxOpenError`]); then writes the header, an attachment Matroska
  /// keeps with it and any cover picture, and answers what the container
  /// could not carry, as far as it is known at open ([`MuxReport`]): the
  /// muxer's own report grows as it writes ([`Self::report`]). `sink` is
  /// dropped with a refusal or a fault.
  pub fn open_with(
    sink: W,
    container: ContainerName,
    tracks: Vec<TrackDescription<Ffmpeg, C::Buffer, CodecTicket>>,
    chapters: &[Chapter<Ffmpeg>],
    options: MuxOptions,
  ) -> Result<(Self, MuxReport), MuxOpenError> {
    Self::open_inner(
      sink,
      container,
      tracks,
      chapters,
      options,
      &mut Hooks::default(),
    )
  }

  /// Test support: [`Self::open_with`], running `hooks` inside the open —
  /// what the laws hold libavutil's allocations to around the header
  /// ([`OpenHooks`]).
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn open_hooked(
    sink: W,
    container: ContainerName,
    tracks: Vec<TrackDescription<Ffmpeg, C::Buffer, CodecTicket>>,
    chapters: &[Chapter<Ffmpeg>],
    options: MuxOptions,
    hooks: OpenHooks,
  ) -> Result<(Self, MuxReport), MuxOpenError> {
    let OpenHooks(mut hooks) = hooks;
    Self::open_inner(sink, container, tracks, chapters, options, &mut hooks)
  }

  /// [`Self::open_with`], `hooks` run inside it.
  fn open_inner(
    sink: W,
    container: ContainerName,
    tracks: Vec<TrackDescription<Ffmpeg, C::Buffer, CodecTicket>>,
    chapters: &[Chapter<Ffmpeg>],
    options: MuxOptions,
    hooks: &mut Hooks,
  ) -> Result<(Self, MuxReport), MuxOpenError> {
    let limits = options.limits();
    let filters = options.automatic_filters();
    let bounds = options.bounds;
    // The linked libavutil's sizes of the HDR structs a packet's side data
    // is judged against, asked of its allocators here, before anything
    // else, so that the judgment of a packet calls into no library and
    // allocates nothing (R18, Codex R17): its failure the open's
    // allocation fault, named so.
    let hdr_sizes = LinkedSizes::resolve().map_err(|_| {
      MuxOpenError::Fault(MuxFault::new(
        MuxStage::Open,
        OutputError::Ffmpeg(ffmpeg_next::Error::Other {
          errno: ffmpeg_next::error::ENOMEM,
        }),
      ))
    })?;
    let mut output = Output::open(sink, container.as_str()).map_err(|error| match error {
      OutputError::UnknownContainer { .. } | OutputError::Nul { .. } => {
        MuxOpenError::UnknownContainer {
          name: container.clone(),
        }
      }
      OutputError::NoByteStream { .. } => MuxOpenError::NoByteStream {
        name: container.clone(),
      },
      error => MuxOpenError::Fault(MuxFault::new(MuxStage::Open, error)),
    })?;
    // The muxer libavformat resolved the name to, by its own name: the
    // caller's spelling is matched case-insensitively. A muxer this release
    // withholds is refused by that name and the reason, one it does not
    // write by its name, before any stream is added (table H of the census).
    if let Some(reason) = Withheld::of(output.container()) {
      return Err(MuxOpenError::ContainerWithheld {
        name: ContainerName(Utf8Bytes::from_static(output.container())),
        reason,
      });
    }
    let Some(audited) = Audited::of(output.container()) else {
      return Err(MuxOpenError::ContainerNotSupported {
        name: ContainerName(Utf8Bytes::from_static(output.container())),
      });
    };
    let family = audited.family();
    // The write audit's walk of the container, where it audits one
    // (findit-studio/mediaio#95).
    let audit_mode = match audited {
      Audited::Mov(mode) if options.audit => Some(Walked::Mov(mode)),
      Audited::Flv if options.audit => Some(Walked::Flv),
      Audited::Matroska | Audited::WebM if options.audit => Some(Walked::Mkv),
      Audited::Flac if options.audit => Some(Walked::Flac),
      _ => None,
    };
    // AVIF measures its `moov` in a null buffer of `INT_MAX` bytes at its
    // trailer, to place its samples after it (`get_moov_size`, `movenc.c`
    // 8905–8916; `avif_write_trailer`, 9179–9181): past `INT_MAX`, the
    // buffer's refusal is taken as the size and every chunk's offset moved
    // by it. So AVIF's `moov` is bounded at `INT_MAX`, not the `UINT32_MAX`
    // of its 32-bit size, at open and at every packet (R19, by the class;
    // [`avif_movie_bound`]).
    let bounds = if audited == Audited::Mov(MovMode::Avif) {
      Bounds {
        movie: avif_movie_bound(bounds.movie),
        ..bounds
      }
    } else {
      bounds
    };
    // The filters that muxer inserts (table B).
    let sites = Sites::of(output.container(), output.container_mime_type());
    let mut report = MuxReport::default();
    // The automatic filters as the caller chose: on unless turned off, as
    // libavformat and `ffmpeg -c copy` have them. In a container whose
    // packet path this release accounts for, each filter is mirrored and
    // its conversion reported for its track (see the module); another
    // container's are its own.
    output
      .set_automatic_filters(filters)
      .map_err(|error| MuxFault::new(MuxStage::Open, error))?;
    // The MOV family's `btrt` as the caller chose (R22, the coordinator's
    // ruling on W21): FFmpeg's own resolution where left to it.
    let btrt = match audited {
      Audited::Mov(mode) => {
        let write_btrt = options.write_btrt();
        if write_btrt != WriteBtrt::Auto {
          output
            .set_write_btrt(write_btrt == WriteBtrt::On)
            .map_err(|error| MuxFault::new(MuxStage::Open, error))?;
        }
        write_btrt.resolved(mode)
      }
      _ => false,
    };

    // **The whole table is judged before anything is added**, so a
    // refusal leaves nothing written.
    let mut roads = Vec::with_capacity(tracks.len());
    let mut lost = Vec::with_capacity(tracks.len());
    for (index, description) in tracks.iter().enumerate() {
      let track = TrackIndex::new(index);
      let (road, losses) = judge(
        &output,
        (family, audited),
        sites,
        track,
        description,
        (filters, hooks.ffmpeg_converts),
        limits,
      )?;
      // FLV's sequence header, its tag's size written in 24 bits, cut past
      // them (R20, by the class; [`FLV_SEQUENCE_BYTES_MAX`]).
      if audited == Audited::Flv
        && road == Road::Timed
        && flv_sequence_bytes(
          description.kind(),
          (
            description.codec(),
            OwnRecords::of_track((family, audited), description, hooks.ffmpeg_converts),
          ),
          stream_extradata(description),
          kind_index(&tracks, index),
        )
        .is_some_and(|bytes| bytes > bounds.sequence)
      {
        return Err(MuxOpenError::ConfigurationInvalid {
          track,
          codec: description.codec(),
        });
      }
      roads.push(road);
      lost.push(losses);
    }
    // The MOV family's chapter track, a sample a chapter, holds no more
    // than its table of samples does (R12; [`PayloadRule::SampleTable`]).
    if audited.chapter_track() && chapters.len() as u64 > bounds.table {
      return Err(MuxOpenError::ChapterCount {
        count: chapters.len(),
      });
    }
    let mut spans = Vec::with_capacity(chapters.len());
    for (index, chapter) in chapters.iter().enumerate() {
      spans.push(chapter_span(index, chapter)?);
      // The chapter track's titles of a 16-bit length, and an untitled
      // chapter's read back titled empty (`mov_create_chapter_track`,
      // `movenc.c` 7727–7815; `mov_read_chpl`, `mov.c` 614–650).
      if audited.chapter_track() {
        match chapter.title() {
          None => return Err(MuxOpenError::ChapterWithoutTitle { chapter: index }),
          Some(title) if title.as_str().len() > usize::from(u16::MAX) => {
            return Err(MuxOpenError::ChapterTitleTooLong { chapter: index });
          }
          Some(_) => {}
        }
      }
    }
    // MP4's chapter track, whose samples MP4 makes at its header from the
    // chapters, counted in the movie timescale its streams' time bases make
    // (table C′ of the census).
    let movie_timescale = mp4_movie_timescale(
      tracks
        .iter()
        .zip(&roads)
        .filter(|(_, road)| !matches!(road, Road::NotWritten))
        .map(|(description, _)| description),
    );
    if audited.chapter_track()
      && let Some(chapter) = mp4_chapter_sample_refused(chapters, &spans, movie_timescale)
    {
      return Err(MuxOpenError::ChapterSample { chapter });
    }
    // The chapter track's average bit rate, which its `btrt` writes where
    // the option resolves on (R22, the coordinator's ruling on W21): known
    // at open, its samples made at the header.
    let chapter_inputs = (audited.chapter_track() && !chapters.is_empty())
      .then(|| chapter_track_inputs(chapters, &spans, movie_timescale));
    if btrt
      && let Some(inputs) = chapter_inputs
      && let Some(written) = bit_rates_cut(inputs, true, false)
    {
      debug_assert_eq!(written, BitRateBox::Btrt);
      return Err(MuxOpenError::ChapterBitRate);
    }
    let chapter_counts = chapter_inputs.map(|inputs| (inputs.bytes, inputs.duration));
    // The movie's `udta`, every cover in it, within the dynamic buffer
    // movenc makes it in, counted exactly (R14b, letter 1, ruled): the
    // cover at which it would pass refused, nothing written.
    if audited.writes_covers()
      && let Some(index) = covers_too_large(
        roads
          .iter()
          .zip(&tracks)
          .enumerate()
          .filter(|(_, (road, _))| **road == Road::Cover)
          .filter_map(|(index, (_, description))| {
            description
              .file()
              .map(|file| (index, file.payload().data().as_ref().len() as u64))
          }),
        chapters,
        bounds.user_data,
      )
    {
      return Err(MuxOpenError::CoversTooLarge {
        track: TrackIndex::new(index),
      });
    }
    // MP4's default selection, which needs the whole table (table E).
    let defaults_added = mp4_defaults_added(family, &tracks, &roads);
    // MPEG-TS declares every stream in one PMT section.
    if audited == Audited::MpegTs
      && let Some(track) = mpeg_ts_pmt_overflow(&tracks, &roads)
    {
      return Err(MuxOpenError::StreamIds { track });
    }
    // AVIF places its one track.
    if let Audited::Mov(mode) = audited
      && let Some(track) = mov_misplaced(mode, &tracks, &roads)
    {
      return Err(MuxOpenError::TrackLayout { track });
    }
    if audited == Audited::Flv
      && let Some(track) = flv_misplaced(&tracks, &roads)
    {
      return Err(MuxOpenError::TrackLayout { track });
    }

    let strict = output.strict_decode_times();
    let mut states = Vec::with_capacity(tracks.len());
    // FLV's VP6A pre-tags: one a stream of codec tag 5 (R11).
    let mut flv_pre_tags = 0_usize;
    for (index, (description, road)) in tracks.iter().zip(&roads).enumerate() {
      let track = TrackIndex::new(index);
      let kind = description.kind();
      let mut own = None;
      let stream = match road {
        Road::NotWritten => None,
        road => {
          let spec = stream_spec((family, audited), description, *road);
          let stream = output
            .add_stream(&spec)
            .map_err(|error| MuxFault::new(MuxStage::Stream { track }, error))?;
          let codec = output
            .stream_codec(stream)
            .map_err(|error| MuxFault::new(MuxStage::Stream { track }, error))?;
          if audited == Audited::Flv && flv_header_codec_tag(codec.codec_tag(), codec.codec()) == 5
          {
            flv_pre_tags += 1;
          }
          // A configuration past the 16-bit size its header counts it in:
          // the WAVEFORMATEX's `cbSize` WAV and Wave64 write an audio
          // stream's in (`ff_put_wav_header`) — written whole, its size cut,
          // so that a reader takes another length.
          let riff_audio = kind == TrackKind::Audio && matches!(audited, Audited::Wav { .. });
          if riff_audio
            && riff_extension_bytes(&codec, LayoutView::of(description.side_data().ch_layout()))
              > usize::from(u16::MAX)
          {
            return Err(MuxOpenError::ConfigurationInvalid {
              track,
              codec: codec.codec(),
            });
          }
          // The format's other fields WAV and Wave64 write, each in fewer
          // bits than FFmpeg counts it (R21, census R20-5;
          // [`riff_format_cut`]).
          if riff_audio && riff_format_cut(&codec, description.side_data().bit_rate()) {
            return Err(MuxOpenError::ConfigurationInvalid {
              track,
              codec: codec.codec(),
            });
          }
          // A configuration's lengths that wrap on its writer's road, as the
          // stream holds it (R20, r2: a length that wraps is refused, under
          // a budget the caller raises): the configuration writers' Annex B
          // rewrite of an H.264, HEVC or VVC configuration — MP4's, FLV's,
          // Matroska's — in a dynamic buffer cut past `INT_MAX` with its
          // padding ([`REWRITE_BYTES_MAX`]); the MOV family's `esds`, its ES
          // descriptor of the configuration and 32 bytes, its length in 28
          // bits (`movenc.c` 765–816; [`DESCRIPTOR_BYTES_MAX`]); MP4's `dvc1`,
          // a VC-1 unit's bits counted in an `int`, a sequence header read
          // through a reader of no buffer past what it takes
          // ([`records::dvc1_reads_past`]).
          if *road == Road::Timed
            && (rewrite_cut(
              (family, audited),
              codec.codec(),
              codec.extradata(),
              (
                bounds.rewrite,
                handed_multilayer((family, audited), *road, description),
              ),
            ) || (esds_carries(audited, codec.codec(), codec.codec_tag())
              && !codec.extradata().is_empty()
              && 32 + codec.extradata().len() as u64 > bounds.descriptor)
              || (family == Family::Mp4
                && codec.codec() == CodecId::VC1
                && records::dvc1_reads_past(
                  codec.extradata(),
                  usize::try_from(bounds.reader).unwrap_or(usize::MAX),
                  records::VC1_UNIT_BYTES_WRAP,
                )))
          {
            return Err(MuxOpenError::ConfigurationInvalid {
              track,
              codec: codec.codec(),
            });
          }
          // The configuration record this muxer makes itself, of an H.264,
          // HEVC or VVC track's Annex B configuration (#94; [`OwnRecords`]):
          // read in place and its size counted first, then written once
          // into the stream's extradata, the one allocation of it
          // libavutil's and fallible, so that libavformat's writers are
          // handed a record and convert nothing. A parameter set the record
          // cannot be made of is refused by name; an HEVC unit of a layer
          // above the base leaves the track to libavformat, as it was.
          if *road == Road::Timed
            && !hooks.ffmpeg_converts
            && let Some(records) = OwnRecords::of(
              (family, audited),
              &codec,
              handed_multilayer((family, audited), *road, description),
            )
          {
            own = Some(records);
            if annex_b(codec.extradata()) {
              match records.form.record(codec.extradata()) {
                Ok(record) => {
                  let write = |room: &mut [u8]| record.write(room);
                  output
                    .write_stream_extradata(stream, InPlace::new(record.len(), &write))
                    .map_err(|error| MuxFault::new(MuxStage::Stream { track }, error))?;
                }
                Err(RecordError::UpperLayer(_)) => own = None,
                Err(_) => {
                  return Err(MuxOpenError::ConfigurationInvalid {
                    track,
                    codec: codec.codec(),
                  });
                }
              }
            }
          }
          Some((stream, codec))
        }
      };
      // The report, track by track: what the road drops of the track's
      // fields and the flags it adds, then the automatic filter that
      // converts its packets, then what the container does to them, judged
      // from the stream as libavformat holds it.
      if defaults_added[index] {
        // One line of added flags a track: the default joins those the
        // road adds.
        match lost[index].last_mut() {
          Some(Uncarried::DispositionAdded { flags, .. }) => *flags |= TrackDisposition::DEFAULT,
          _ => lost[index].push(Uncarried::DispositionAdded {
            track,
            flags: TrackDisposition::DEFAULT,
          }),
        }
      }
      report.uncarried.append(&mut lost[index]);
      let mut filter = Filter::None;
      if let (Road::Timed, Some((_, codec))) = (road, &stream) {
        filter = Filter::settle(sites, family, codec.codec(), codec.extradata(), filters);
        report.uncarried.extend(
          filter
            .named()
            .map(|filter| Uncarried::Filtered { track, filter }),
        );
        let frame_rate = match description.params() {
          TrackParams::Video(params) => params.frame_rate(),
          _ => None,
        };
        report.uncarried.extend(
          rewrites(
            (family, audited, kind),
            codec.codec(),
            codec.extradata(),
            default_duration(kind, codec, frame_rate),
          )
          .map(|rewrite| Uncarried::Rewritten { track, rewrite }),
        );
      }
      states.push((kind, stream, *road, filter, own));
    }
    // The one map, from `add_stream`'s answers: each stream's track at its
    // ordinal ([`CarrierMuxer::streams`]).
    let streams: Box<[TrackIndex]> = {
      let mut streams: Vec<(usize, TrackIndex)> = states
        .iter()
        .enumerate()
        .filter_map(|(index, (_, stream, ..))| {
          stream
            .as_ref()
            .map(|(stream, _)| (*stream, TrackIndex::new(index)))
        })
        .collect();
      streams.sort_unstable_by_key(|&(stream, _)| stream);
      streams.into_iter().map(|(_, track)| track).collect()
    };
    // The MOV family's `moov` before any sample (R15, Codex R14 2): what its
    // trailer writes whatever the packets — the movie's own boxes, the
    // covers', the chapters', every stream's `pssh`, each timed track's `stsd` and its tables of no sample but the two a
    // trailer may add, and the chapter track: past the 32 bits of its size,
    // the table refused, nothing written ([`MuxOpenError::MovieBoxTooLarge`]).
    // Of a file of no fragments, a track of no sample is left out of it
    // but where its trailer makes one: a `mov_text` track's end (R16, Codex
    // R15; [`MoovShape::always`]).
    if family == Family::Mp4 {
      let parts = states
        .iter()
        .enumerate()
        .filter_map(|(index, (kind, stream, road, ..))| {
          let (_, codec) = stream.as_ref().filter(|_| *road == Road::Timed)?;
          let shape = moov_shape(audited, *kind, codec, tracks[index].side_data());
          shape
            .always
            .then(|| (moov_tables(shape, 2), moov_stsd(shape, codec)))
        });
      let chapters_part = (audited.chapter_track() && !chapters.is_empty())
        .then(|| chapter_part(chapters.len() as u64));
      if movie_total(
        movie_fixed(&roads, &tracks, chapters),
        parts.chain(chapters_part),
      ) > bounds.movie
      {
        return Err(MuxOpenError::MovieBoxTooLarge);
      }
    }
    report.uncarried.extend(chapter_losses(
      (family, audited),
      chapters,
      &spans,
      movie_timescale,
    ));
    // The chapter track the write audit expects: its samples made here, as
    // movenc makes them at its header, its id the streams' count — the one
    // map's — and one (`mov_init`, `movenc.c` 8324–8327;
    // `mov_setup_track_ids`, 5270–5279).
    let chapter_trak = audit_mode
      .filter(|_| audited.chapter_track() && !chapters.is_empty())
      .map(|_| ExpectedTrak {
        track: None,
        id: u32::try_from(streams.len() + 1).unwrap_or(u32::MAX),
        samples: chapter_samples_expected(chapters, &spans, movie_timescale),
        flags: Some(FlagTables::default()),
        ..ExpectedTrak::default()
      });
    #[cfg(feature = "test-support")]
    let chapter_track = if chapter_trak.is_some() {
      chapter_track_samples(chapters, &spans, movie_timescale).collect()
    } else {
      Vec::new()
    };
    for (index, (chapter, (start, end))) in chapters.iter().zip(spans).enumerate() {
      output
        .add_chapter(
          chapter.id(),
          chapter.timebase(),
          start,
          end,
          chapter.title().map(Utf8Bytes::as_str),
        )
        .map_err(|error| MuxFault::new(MuxStage::Chapter { chapter: index }, error))?;
    }
    // The write audit's tap, before the header writes the first byte: of
    // the MOV family, its table made here for every track and the chapter
    // track; of FLV, its audio and video tracks — each its tags' type, its
    // number among its kind's and its sequence header's bytes before its
    // record — and the pre-tags it writes (findit-studio/mediaio#95; R11);
    // of Matroska and WebM, its TrackEntries — a stream's each, but an
    // attachment's — each the offset its CodecPrivate is folded from; of
    // raw FLAC, none. FLV's tracks and Matroska's TrackEntries in the
    // streams' order, through the one map.
    match audit_mode {
      Some(Walked::Mov(mode)) => output.set_tap(Audit::mov(mode, tracks.len() + 1)),
      Some(Walked::Flv) => {
        let flv_tracks: Vec<FlvTrack> = streams
          .iter()
          .enumerate()
          .filter(|(_, track)| {
            roads[track.get()] == Road::Timed
              && matches!(
                tracks[track.get()].kind(),
                TrackKind::Audio | TrackKind::Video
              )
          })
          .map(|(ordinal, track)| {
            let description = &tracks[track.get()];
            let number = flv_number(&tracks, &streams[..ordinal], description.kind());
            FlvTrack {
              kind: if description.kind() == TrackKind::Audio {
                8
              } else {
                9
              },
              index: u8::try_from(number).unwrap_or(u8::MAX),
              header: flv_sequence_header(description.kind(), description.codec(), number)
                .unwrap_or(0),
              emptiness: description.codec() == CodecId::VVC,
            }
          })
          .collect();
        output.set_tap(Audit::flv(&flv_tracks, flv_pre_tags))
      }
      Some(Walked::Mkv) => {
        let mkv_tracks: Vec<MkvTrack> = streams
          .iter()
          .filter(|track| roads[track.get()] == Road::Timed)
          .map(|track| {
            let description = &tracks[track.get()];
            MkvTrack {
              fold_from: mkv_comment_mask(
                audited,
                description.codec(),
                LayoutView::of(description.side_data().ch_layout()),
              )
              .map(|_| FLAC_HEADER),
            }
          })
          .collect();
        output.set_tap(Audit::mkv(&mkv_tracks))
      }
      Some(Walked::Flac) => output.set_tap(Audit::flac()),
      None => Ok(()),
    }
    .map_err(|error| MuxFault::new(MuxStage::Open, error))?;
    #[cfg(feature = "test-support")]
    if let Some(plant) = hooks.plant.take() {
      output.set_write_plant(plant);
    }
    #[cfg(feature = "test-support")]
    if let Some(packets) = hooks.packets.take() {
      output.set_write_hook(packets);
    }
    if let Some(header) = hooks.header.as_mut() {
      header(true);
    }
    let headed = output.write_header();
    if let Some(header) = hooks.header.as_mut() {
      header(false);
    }
    headed.map_err(|error| MuxFault::new(MuxStage::Header, error))?;
    let header = output.position();
    let shifts = output.shifts_early_times();
    let mut track_states = Vec::with_capacity(states.len());
    // MPEG-TS: each track's period of the clock reference on its stream, by
    // the track (R26, Codex R25 [high]).
    let mut ts_pcr: Vec<Option<i64>> = vec![None; states.len()];
    for (index, (kind, stream, road, filter, own)) in states.into_iter().enumerate() {
      let track = TrackIndex::new(index);
      let mut rules = PacketRules::default();
      let mut sides = SideRules::unclaimed();
      let mut descriptions = Descriptions::default();
      let mut carried = Carried::default();
      let mut moov = None;
      let mut ttml = None;
      let mut rates = None;
      let mut stsd = 0;
      let mut user_data = 0;
      let mut flv = FlvMirror::default();
      let mut mkv = MkvPrivate::Unjudged;
      let mut flac_mask = (0, CONFIG_SEED);
      let mut ts_pce = Vec::new();
      let stream = match (stream, road) {
        (Some((stream, stated)), Road::Timed) => {
          // A failure after the header ends the output closed: nothing more
          // reaches the sink (R22, Codex R21 1).
          let time_base = match output.stream_time_base(stream) {
            Ok(time_base) => time_base,
            Err(error) => {
              output.abandon();
              return Err(MuxFault::new(MuxStage::Header, error).into());
            }
          };
          // The stream as the header left it: libavformat settles a codec
          // tag of none at its start (`init_muxer`, `mux.c` 288–312), and
          // a muxer's start may set more.
          let codec = match output.stream_codec(stream) {
            Ok(codec) => codec,
            Err(error) => {
              output.abandon();
              return Err(MuxFault::new(MuxStage::Header, error).into());
            }
          };
          // A track whose record this muxer made (#94): libavformat holds
          // the record, and every rule below reads the configuration as its
          // caller stated it — what the file is written of, the one
          // FFmpeg's own conversion would write ([`OwnRecords`]).
          let codec = if own.is_some() {
            codec.with_extradata(stated.into_extradata())
          } else {
            codec
          };
          // What the file reads the track's channel layout back as, by the
          // codec tag the header settled (table E).
          if kind == TrackKind::Audio {
            let layout = LayoutView::of(tracks[index].side_data().ch_layout());
            let stream = AudioStream {
              codec: codec.codec(),
              tag: codec.codec_tag(),
              rate: codec.sample_rate(),
            };
            let read_back = layout_read_back(audited, stream, layout);
            if !layout_kept(layout, &read_back) {
              report
                .uncarried
                .push(Uncarried::ChannelLayout { track, read_back });
            }
          }
          rules = PacketRules::settle(
            (family, audited),
            (
              kind,
              handed_multilayer((family, audited), road, &tracks[index]),
            ),
            &codec,
            (time_base, shifts),
            (header, bounds.file),
            hdr_sizes,
          );
          rules.own = own;
          // MPEG-TS's clock reference: its period on the stream, were it the
          // one MPEG-TS chose, of the parameters as its start read them.
          if audited == Audited::MpegTs {
            let samples = if kind == TrackKind::Audio {
              match output.audio_frame_samples(stream, 0) {
                Ok(samples) => samples,
                Err(error) => {
                  output.abandon();
                  return Err(MuxFault::new(MuxStage::Header, error).into());
                }
              }
            } else {
              0
            };
            let frame_rate = match tracks[index].params() {
              TrackParams::Video(params) => params.frame_rate(),
              _ => None,
            };
            ts_pcr[index] = Some(ts_pcr_period(
              kind,
              (samples, codec.sample_rate()),
              frame_rate,
            ));
          }
          // WAV's fact chunk counts the last duration libavformat hands
          // (table H), and the MOV family's trailer every sample's (R22,
          // Codex R21 2); Matroska and FLV sum it into each packet's end
          // (R24, Codex R23 [high]; [`EndSum`]).
          if rules.fact_samples.is_some() || family == Family::Mp4 || rules.end_sum.is_some() {
            let frame_rate = match tracks[index].params() {
              TrackParams::Video(params) => params.frame_rate(),
              _ => None,
            };
            rules.guessed = Some(guessed_duration(kind, time_base, frame_rate));
          }
          // MP4's and Matroska's tracks of no configuration their first
          // packet configures (R9: ruling 4a).
          if codec.extradata().is_empty() && first_packet_configures(family, audited, codec.codec())
          {
            rules.configuration_absent = true;
          }
          if audited == Audited::Flac && kind == TrackKind::Audio {
            flac_mask = flac_mask_entry(LayoutView::of(tracks[index].side_data().ch_layout()));
          }
          if matches!(audited, Audited::Matroska | Audited::WebM) {
            mkv = mkv_private(
              audited,
              codec.codec(),
              codec.extradata(),
              LayoutView::of(tracks[index].side_data().ch_layout()),
            );
          }
          if audited == Audited::Flv {
            // The stream's number among its kind's, through the one map.
            let number = flv_number(&tracks, &streams[..stream], kind);
            rules.flv_tag = Some(FlvTag::of(
              kind,
              codec.codec(),
              codec.extradata(),
              number,
              filters && codec.extradata().is_empty(),
            ));
            rules.configuration_absent =
              codec.codec() == CodecId::AAC && codec.extradata().is_empty() && filters;
            // What the write audit expects of the track's tags: its
            // configuration as the stream holds it, and the sequence header
            // the header writes of it (A22; R12).
            let extradata = codec.extradata();
            flv.config = record_identity(own, codec.codec(), extradata);
            if flv_sequence_header(kind, codec.codec(), number).is_some() {
              flv
                .sequences
                .push(flv_record(own, codec.codec(), extradata), 1);
              flv.trusted = rules
                .writer
                .is_some_and(|writer| records::rests_on_trust(writer, extradata));
            }
          }
          // MP4 joins the paragraphs of libavcodec's TTML encoder into one
          // document at the trailer, its header made of the configuration's
          // strings and the language (`ttmlenc.c` 124–158).
          if family == Family::Mp4
            && codec.codec() == CodecId::TTML
            && codec.extradata().starts_with(b"lavc-ttmlenc")
          {
            let frame = ttml_document_frame(codec.extradata());
            rules.ttml_document = Some(frame);
            ttml = Some(TtmlCounts {
              frame,
              paragraphs: 0,
              end: None,
            });
          }
          // What its sample entry writes of its bit rates beside the
          // average its trailer counts (R22, the coordinator's ruling on
          // W21).
          if family == Family::Mp4 {
            let ticket = tracks[index].side_data();
            rates = Some(StatedRates {
              stated: ticket.bit_rate(),
              cpb: cpb_properties(ticket),
              cpb_short: cpb_short(ticket),
              esds: esds_written(audited, codec.codec(), codec.codec_tag()),
            });
          }
          sides = SideRules::of((family, audited), kind, &codec);
          // MPEG-TS's raw AAC, which this muxer frames in ADTS: the program
          // config element its first frame carries (R20, r3).
          if audited == Audited::MpegTs
            && codec.codec() == CodecId::AAC
            && let Some(config) = adts_configuration(codec.extradata())
            && config.pce > 0
          {
            ts_pce = adts_pce_bytes(codec.extradata(), config.pce_at);
          }
          if family == Family::Mp4 {
            descriptions = Descriptions::of(&codec);
            carried = carried_of(audited, &codec, (rules.writer, own));
          }
          // What the `moov` its trailer writes holds of the track (R14), and
          // its `udta` (A6).
          if family == Family::Mp4 {
            let shape = moov_shape(audited, kind, &codec, tracks[index].side_data());
            moov = Some(shape);
            stsd = moov_stsd(shape, &codec);
            user_data = track_user_data_bytes(
              audited,
              written_disposition((family, audited), &tracks[index], road),
            );
          }
          Some((stream, time_base))
        }
        // An attachment stream takes no packet; a cover takes its one,
        // here, and nothing after it. (A description of an attachment
        // always carries its file; the guard is the type's, not ours.)
        (Some((stream, _)), Road::Cover) => {
          if let Some(file) = tracks[index].file()
            && let Err(error) = output.write_packet::<C>(
              stream,
              OutputPacket::Cover(file.payload()),
              PacketTimes::new(Some(0), Some(0), 0),
              limits,
            )
          {
            output.abandon();
            return Err(MuxFault::new(MuxStage::Cover { track }, error).into());
          }
          None
        }
        _ => None,
      };
      track_states.push(TrackState {
        kind,
        stream,
        strict: strict && !matches!(kind, TrackKind::Subtitle | TrackKind::Data),
        last: None,
        last_ticks: None,
        handed: None,
        pending: Vec::new(),
        keyed: false,
        sample: None,
        rules,
        filter,
        sides,
        written: false,
        cues: Cues::default(),
        ac3: Ac3State::default(),
        remainder: match rules.next_dts {
          Some(NextDts::Audio { den, .. }) => den >> 1,
          _ => 0,
        },
        adts: rules.adts,
        bytes: 0,
        ts_held: 0,
        ts_trim: match rules.ts {
          Some(TsRules::Opus { trim, .. }) => trim,
          _ => 0,
        },
        ts_pce_pending: !ts_pce.is_empty(),
        ts_pce,
        mp4_place: None,
        mp4_samples: 0,
        mp4_entries: 0,
        descriptions,
        first_held: Vec::new(),
        moov,
        stsd,
        apv: Vec::new(),
        buffered: 0,
        flv_rewrites: rules.flv_tag.is_some_and(|tag| tag.rewritten),
        unconverted: false,
        presented: None,
        wav_last: None,
        configured: false,
        ivf_frames: 0,
        mp4_counts: Mp4Counts::default(),
        ttml,
        rates,
        edit: EditSpan::default(),
        samples: if rules.mov_text {
          SampleMirror::cue_track()
        } else {
          SampleMirror::default()
        },
        carried,
        roll: OpusRoll::default(),
        user_data,
        flags: FlagsMirror::default(),
        flv,
        mkv,
        flac_mask,
      });
    }

    // libavformat's shift of early times, mirrored where it can be; where
    // not, a time before the earliest stays refused (table G).
    let shift = Shift::of(
      family,
      output.container(),
      shifts,
      &track_states
        .iter()
        .map(|state| (state.kind, state.sides.codec, state.stream.is_some()))
        .collect::<Vec<_>>(),
    );
    // The `moov`'s own boxes, its covers' and its chapters', at most (R14;
    // [`PayloadRule::MovieBox`]): `covr`, 8 bytes and 16 a picture beside
    // its bytes (4815–4839); `chpl`, 17 and, of the first 255 chapters, 9
    // and a title of at most 255 bytes each (5040–5064); each stream's
    // encryption initialization's `pssh` boxes ([`pssh_bytes`]; 5175–5210,
    // 5449–5451). The chapter track is its own
    // ([`CarrierMuxer::chapter_samples`]).
    let movie = (family == Family::Mp4).then(|| movie_fixed(&roads, &tracks, chapters));
    // The movie's `udta` and its `pssh` boxes, as the write audit expects
    // them (A7, A1).
    let (movie_user_data, protection) = match audited {
      Audited::Mov(mode) => (
        movie_user_data(mode, &roads, &tracks, chapters),
        protection_written(&streams, &tracks),
      ),
      _ => (MovieUserData::None, Runs::default()),
    };
    // The chapter track movenc makes of the chapters, a sample a chapter
    // ([`CHAPTER_SHAPE`]), where its mode makes one.
    let chapter_samples = (movie.is_some() && audited.chapter_track() && !chapters.is_empty())
      .then_some(chapters.len() as u64);
    let either = family != Family::Other
      && track_states.iter().any(|state| {
        state.kind == TrackKind::Video
          && state.stream.is_some()
          && !MATROSKA_NATIVE_VIDEO.contains(&state.sides.codec)
          && state.sides.codec != CodecId::JPEG2000
      });
    // R25's named bounds of the whole file: Matroska's cluster time, of its
    // largest codec delay; libavformat's interleaving's delay.
    let largest = track_states
      .iter()
      .filter(|state| state.kind == TrackKind::Audio)
      .filter_map(|state| match state.rules.end_sum {
        Some(EndSum::Matroska { delay, .. }) => Some(delay),
        _ => None,
      })
      .max()
      .filter(|&delay| delay >= 2);
    let interleaves = track_states
      .iter()
      .filter(|state| state.stream.is_some() && state.sides.codec != SMPTE_2038)
      .count()
      >= 2;
    // MPEG-TS writes its clock reference on one stream: the first video
    // stream, else the first (`select_pcr_streams`, `mpegtsenc.c`
    // 1072–1100; one service, of no program) — in the streams' order,
    // through the one map.
    let pcr = |video: bool| {
      streams.iter().copied().find(|track| {
        ts_pcr[track.get()].is_some()
          && (!video || track_states[track.get()].kind == TrackKind::Video)
      })
    };
    let pcr = pcr(true).or_else(|| pcr(false));
    if let Some(track) = pcr {
      track_states[track.get()].rules.ts_pcr_period = ts_pcr[track.get()];
    }
    for state in &mut track_states {
      state.rules.interleaves = interleaves;
      if let Some(EndSum::Matroska { top, .. }) = &mut state.rules.end_sum {
        *top = largest.map(|delay| i128::from(i64::MAX) + 2 - i128::from(delay));
      }
      if state.rules.earliest.is_some() && shift.is_none() {
        state.rules.before_zero = Some(if either {
          BeforeZero::RefusedEither
        } else {
          BeforeZero::Refused
        });
      }
    }

    Ok((
      Self {
        output,
        container,
        tracks: track_states,
        streams,
        limits,
        bounds,
        report: report.clone(),
        shift,
        held: Vec::new(),
        movie,
        chapter_samples,
        bit_rates: match audited {
          Audited::Mov(mode) => Some((mode, btrt)),
          _ => None,
        },
        chapter_counts,
        movie_timescale: matches!(audited, Audited::Mov(_)).then_some(movie_timescale),
        audit: audit_mode,
        chapter_trak,
        movie_user_data,
        protection,
        #[cfg(feature = "test-support")]
        chapter_track,
        _carrier: PhantomData,
      },
      report,
    ))
  }

  /// Each track's part of the `moov`'s bound, of the tracks it holds, in
  /// their order and the chapter track last — its per-sample tables
  /// ([`moov_tables`]) and its `stsd`'s bound — the track at `with`'s index,
  /// where given, at its samples and `stsd` bound there, the packet judged
  /// taken: each at its samples and two the trailer may add, a `mov_text`
  /// cue track's end and the one another track's packet may make first, or
  /// TTML's document (R14); of the tracks movenc writes a `trak` of alone
  /// ([`TrackState::trak_written`]; R16, Codex R15).
  fn movie_parts(
    &self,
    with: Option<(usize, u64, u64)>,
  ) -> impl Iterator<Item = ([([u8; 4], u64); 10], u64)> + Clone + '_ {
    let tracks = self
      .tracks
      .iter()
      .enumerate()
      .filter_map(move |(index, state)| {
        let shape = state.moov?;
        let (entries, stsd, judged) = match with {
          Some((at, entries, stsd)) if at == index => (entries, stsd, true),
          _ => (state.mp4_entries, state.stsd, false),
        };
        state
          .trak_written(shape, entries, judged)
          .then(|| (moov_tables(shape, entries + 2), stsd))
      });
    tracks.chain(self.chapter_samples.map(chapter_part))
  }

  /// The `moov`'s bound, the track at `with`'s index, where given, at its
  /// samples and `stsd` bound there: its own boxes, and each track's —
  /// its own boxes ([`moov_track_fixed`]), its `stsd` and its per-sample
  /// tables ([`Self::movie_parts`]) (R14).
  fn movie_bound(&self, with: Option<(usize, u64, u64)>) -> Option<u64> {
    let fixed = self.movie?;
    Some(movie_total(fixed, self.movie_parts(with)))
  }

  /// The bound the MOV family's `moov` is judged by, as the samples written
  /// leave it ([`PayloadRule::MovieBox`]): the laws' seam. `None` of another
  /// container.
  #[doc(hidden)]
  pub fn movie_box_bound(&self) -> Option<MovieBoxBound> {
    let total = self.movie_bound(None)?;
    let (tables, stsd) = self
      .movie_parts(None)
      .map(|(tables, stsd)| (tables.to_vec(), stsd))
      .unzip();
    Some(MovieBoxBound {
      total,
      tables,
      stsd,
      limit: self.bounds.movie,
    })
  }

  /// Lowers the bytes the `moov` may come to — `UINT32_MAX` — to `bytes`,
  /// never raising it, after the open has judged the table: the laws'
  /// seam, which shows the trailer's check without gigabytes of samples
  /// ([`FfmpegMuxRefusal::MovieBox`]).
  #[doc(hidden)]
  pub const fn lower_movie_bound(&mut self, bytes: u64) {
    if bytes < self.bounds.movie {
      self.bounds.movie = bytes;
    }
  }

  /// What the container could not carry: what the open answered, then what
  /// the muxer learned writing — a track's durations MP4 does not keep, the
  /// packet side data its container drops — in the order learned. What it
  /// learns comes from packets written, so it is whole once the last is,
  /// but for what only the end decides, which
  /// [`Self::finish_into_sink`] adds ([`Uncarried::Held`],
  /// [`Uncarried::Unjoined`]).
  pub const fn report(&self) -> &MuxReport {
    &self.report
  }

  /// The packets of every display set this muxer holds open, handed back in
  /// the order offered, each on its track. A PGS packet that leaves its
  /// display set without its end segment is held here, with the packets of
  /// the set before it, and not handed to libavformat — whose filter would
  /// hold it out of reach, and write it at the end marked corrupt
  /// (`pgs_frame_merge.c` 77–83, 132–151 in FFmpeg 9.0.1) — until a packet
  /// completes the set: a set whose completing packet is refused stays held,
  /// and this hands it back. Each track handed back starts a new display
  /// set, its last decode time what it was before the set. What
  /// [`Self::finish_into_sink`] still finds held is not written, and is
  /// reported ([`Uncarried::Held`]).
  pub fn take_held(&mut self) -> Vec<SubtitleTrackPacket<Ffmpeg, C::Buffer>> {
    let held = core::mem::take(&mut self.held);
    // Newest first, so that each track ends at its first held packet's.
    for entry in held.iter().rev() {
      let state = &mut self.tracks[entry.packet.track().get()];
      state.last = entry.last;
      state.filter = Filter::Pgs(PgsState::default());
      state.pending.clear();
    }
    held.into_iter().map(|entry| entry.packet).collect()
  }

  /// The container this muxer writes.
  pub const fn container(&self) -> &ContainerName {
    &self.container
  }

  /// Completes the container and hands the sink back, with the whole
  /// report — [`Muxer::finish`], keeping both. The report gains what only
  /// the stream's end decides: the packets an automatic filter still held
  /// ([`Uncarried::Held`]), the E-AC-3 packets MP4 still joined
  /// ([`Uncarried::Unjoined`]), where MP4 ends an E-AC-3 track's last
  /// joined sample short of its packets ([`Rewrite::Durations`]).
  pub fn finish_into_sink(mut self) -> Result<(W, MuxReport), MuxFault> {
    // A write failed (R20, ruled): no trailer runs over what the failure
    // left; dropping the muxer frees the context, its `deinit` with it.
    if self.output.phase() == OutputPhase::Failed {
      return Err(MuxFault::refused(
        MuxStage::Trailer,
        FfmpegMuxRefusal::OutputFailed,
      ));
    }
    // A trailer the container would fail for want of a frame no packet was
    // left to decide, or would end the process over the last sample's
    // duration, which only the stream's end decides: refused by name before
    // it runs, and the context dropped as it stands (tables C and C″ of the
    // census).
    let limit = i128::from(i32::MAX);
    for (index, state) in self.tracks.iter().enumerate() {
      let Some(rules) = state.rules.ac3 else {
        continue;
      };
      // Of a track whose `trak` movenc writes alone: a file of no fragments
      // leaves a track of no sample out of its `moov`, and its `dac3` or
      // `dec3` with it (R27, Codex R26 [medium]; [`TrackState::trak_written`]).
      if !state
        .moov
        .is_some_and(|shape| state.trak_written(shape, state.mp4_entries, false))
      {
        continue;
      }
      let track = TrackIndex::new(index);
      if !state.written {
        return Err(self.refuse_trailer(FfmpegMuxRefusal::NoFrame { track }));
      }
      if rules.durations_read && state.ac3.last.is_some_and(|sample| sample.duration > limit) {
        return Err(self.refuse_trailer(FfmpegMuxRefusal::LastSampleTooLong { track }));
      }
    }
    for (index, state) in self.tracks.iter().enumerate() {
      let track = TrackIndex::new(index);
      if let Some((filter, packets)) = held_at_end(state.filter) {
        self.report.uncarried.push(Uncarried::Held {
          track,
          filter,
          packets,
        });
      }
      // PGS: a display set no packet completed, which this muxer held and
      // does not write.
      let held = self
        .held
        .iter()
        .filter(|entry| entry.packet.track() == track)
        .count() as u64;
      if held > 0 {
        self.report.uncarried.push(Uncarried::Held {
          track,
          filter: AutomaticFilter::PgsFrameMerge,
          packets: held,
        });
      }
      // MP4: the E-AC-3 run it still joins, which its end frees unwritten
      // (`mov_free`, `movenc.c` 7951–7955).
      if let Some(run) = state.ac3.run {
        self.report.uncarried.push(Uncarried::Unjoined {
          track,
          packets: u64::from(run.packets),
        });
      }
      // MP4 writes no sync-sample table for a track none of whose samples
      // is a key frame, which then reads back as all key frames (`movenc.c`
      // 3417).
      let marked = Uncarried::Rewritten {
        track,
        rewrite: Rewrite::KeyFramesMarked,
      };
      if state.rules.syncs
        && state.written
        && !state.keyed
        && !self.report.uncarried.contains(&marked)
      {
        self.report.uncarried.push(marked);
      }
      // MP4 ends its edit list at the last sample's decode time and its last
      // packet's own duration (`movenc.c` 6940, 7329–7342): a joined E-AC-3
      // sample is presented short of the frames it joins.
      let ended_short = Uncarried::Rewritten {
        track,
        rewrite: Rewrite::Durations,
      };
      if state
        .ac3
        .last
        .is_some_and(|sample| sample.closing < sample.duration)
        && !self.report.uncarried.contains(&ended_short)
      {
        self.report.uncarried.push(ended_short);
      }
    }
    // The `moov` the trailer writes, by the bound every packet met, once
    // more before the trailer runs (R15, Codex R14 2).
    if self
      .movie_bound(None)
      .is_some_and(|bound| bound > self.bounds.movie)
    {
      return Err(self.refuse_trailer(FfmpegMuxRefusal::MovieBox));
    }
    // The MOV family's bit rates, as its trailer computes and writes them
    // (R22, the coordinator's ruling on W21; Codex R21 2 and 3).
    if let Some(refusal) = self.bit_rates_refused() {
      return Err(self.refuse_trailer(refusal));
    }
    // Its edit lists, as its trailer writes them of each whole track (R22,
    // the census of exactness).
    if let Some(refusal) = self.edit_lists_refused() {
      return Err(self.refuse_trailer(refusal));
    }
    // WAV's fact chunks, of the last packet's duration (R22, the census of
    // exactness).
    if let Some(refusal) = self.fact_chunks_refused() {
      return Err(self.refuse_trailer(refusal));
    }
    // The write audit's sample descriptions, moved into its tap before the
    // trailer writes them (R6).
    self.hand_descriptions();
    self
      .output
      .write_trailer()
      .map_err(|error| MuxFault::new(MuxStage::Trailer, error))?;
    // The write audit's verdict on what FFmpeg wrote, against what it was
    // handed (findit-studio/mediaio#95): a difference fails the file by
    // name, the output abandoned and the sink not handed back as a whole one.
    if let Some(found) = self.written_otherwise() {
      let Self { output, .. } = self;
      output.abandon();
      return Err(MuxFault::written(MuxStage::Trailer, found));
    }
    let Self { output, report, .. } = self;
    let sink = output
      .into_sink()
      .map_err(|error| MuxFault::new(MuxStage::Finish, error))?;
    Ok((sink, report))
  }

  /// The first track whose bit rates the MOV family's trailer would write
  /// cut ([`FfmpegMuxRefusal::BitRates`]), or whose CPB properties it would
  /// read past ([`FfmpegMuxRefusal::CpbProperties`]): of each track whose
  /// `trak` it writes ([`TrackState::trak_written`]) — AVIF's `moov` alone
  /// of an animated image, of more than one sample (`avif_write_trailer`,
  /// `movenc.c` 9156–9185 in FFmpeg 9.0.1) — where its sample entry writes a
  /// `btrt` — the option resolved on, an entry of a video, audio or
  /// subtitle track (1550, 2284, 3047) — or an `esds` ([`esds_written`]);
  /// of its samples as the trailer counts them ([`TrackState::trailer_counts`])
  /// and its timescale, its time base's denominator (`mov_init`, 8590–8700).
  fn bit_rates_refused(&self) -> Option<FfmpegMuxRefusal> {
    let (mode, btrt) = self.bit_rates?;
    for (index, state) in self.tracks.iter().enumerate() {
      let (Some(rates), Some(shape), Some((_, time_base))) =
        (state.rates, state.moov, state.stream)
      else {
        continue;
      };
      if !state.trak_written(shape, state.mp4_entries, false)
        || (mode == MovMode::Avif && state.mp4_entries <= 1)
      {
        continue;
      }
      let btrt = btrt
        && matches!(
          state.kind,
          TrackKind::Video | TrackKind::Audio | TrackKind::Subtitle
        );
      if !btrt && !rates.esds {
        continue;
      }
      let track = TrackIndex::new(index);
      if rates.cpb_short {
        return Some(FfmpegMuxRefusal::CpbProperties { track });
      }
      let (bytes, duration) = state.trailer_counts();
      let input = BitRateInputs {
        bytes,
        duration,
        timescale: u32::try_from(time_base.den().get()).unwrap_or(u32::MAX),
        stated: rates.stated,
        cpb: rates.cpb,
      };
      if let Some(written) = bit_rates_cut(input, btrt, rates.esds) {
        return Some(FfmpegMuxRefusal::BitRates { track, written });
      }
    }
    None
  }

  /// The first WAV or Wave64 track whose fact chunk its trailer would write
  /// cut (R22, the census of exactness; `wav_write_trailer`, `wavenc.c`
  /// 448–462, 608–616 in FFmpeg 9.0.1): the last packet's duration, which
  /// WAV keeps in an `int` (82, 412) — past it,
  /// [`FfmpegMuxRefusal::DurationTooLong`] — and the presentation span with
  /// it, past the samples the chunk counts ([`PayloadRule::FileSize`]).
  fn fact_chunks_refused(&self) -> Option<FfmpegMuxRefusal> {
    for (index, state) in self.tracks.iter().enumerate() {
      let track = TrackIndex::new(index);
      // Of no packet, WAV's chunk counts `maxpts − minpts + last_duration`
      // of `minpts` at `INT64_MAX` — `−INT64_MAX` samples, written cut
      // (`wavenc.c` 364–365, 451–462): refused (R28, ruled). Wave64's, of
      // extrema at zero, counts zero, written whole (R29, Codex R28 [high]:
      // refused in R28, the coordinator's error).
      if state.rules.fact_samples.is_some_and(|fact| !fact.w64) && state.wav_last.is_none() {
        return Some(FfmpegMuxRefusal::NoFrame { track });
      }
      let (Some(fact), Some((earliest, latest)), Some((handed, offered)), Some((_, time_base))) = (
        state.rules.fact_samples,
        state.presented,
        state.wav_last,
        state.stream,
      ) else {
        continue;
      };
      // The last duration past the `int` WAV keeps it in; the sum past
      // `int64_t`, a signed overflow (R29, Codex R28 [high]).
      if handed > i128::from(i32::MAX) || latest - earliest + handed > i128::from(i64::MAX) {
        return Some(FfmpegMuxRefusal::DurationTooLong {
          track,
          duration: offered.unwrap_or_else(|| {
            Timestamp::new(i64::try_from(handed).unwrap_or(i64::MAX), time_base)
          }),
        });
      }
      if !fact.holds(latest - earliest + handed) {
        return Some(FfmpegMuxRefusal::Payload {
          track,
          rule: PayloadRule::FileSize,
        });
      }
    }
    None
  }

  /// The first track whose edit list the MOV family's trailer would write
  /// cut, judged of the whole track (R22, the census of exactness;
  /// `mov_write_edts_tag`, `movenc.c` 4135–4239 in FFmpeg 9.0.1;
  /// [`EditSpan`]): of each track of a sample but `mov_text`'s and TTML's,
  /// whose samples lie at zero and after. The edit's span, `elst_end_pts`
  /// less the first presentation time, `start_dts` and `start_cts`
  /// (`calc_elst_duration`, `get_pts_range`, 3858–3909), counted in the
  /// movie timescale rounded up; the delay, that time rounded down; version
  /// 1 where either reaches `INT32_MAX`. Where the delay is not above zero,
  /// the media time is the first decode time negated, of version 0 in 32
  /// bits ([`FfmpegMuxRefusal::TimeWraps`]), and the delay is added to the
  /// span; the span below zero ([`FfmpegMuxRefusal::NegativeSpan`]).
  /// Movenc counts the delay of the first sample's own offset where that
  /// sample is decoded at zero or after and `start_cts` is another's
  /// (4145–4155): its presentation time then lies at zero or after, and
  /// `start_cts`'s too, so that no refusal turns on it. The track header's
  /// duration, `end_pts` from zero rounded up (3990–3994), lies below zero
  /// only where the edit's does: `end_pts` is no earlier than
  /// `elst_end_pts`, and `ceil(x − y) + floor(y) ≤ ceil(x)`.
  fn edit_lists_refused(&self) -> Option<FfmpegMuxRefusal> {
    let movie = i128::from(self.movie_timescale?);
    for (index, state) in self.tracks.iter().enumerate() {
      let (Some(first_dts), Some((_, time_base))) = (state.edit.first, state.stream) else {
        continue;
      };
      let track = TrackIndex::new(index);
      let scale = i128::from(time_base.den().get());
      let span = state.edit;
      // `start_dts` and `start_cts`: the first presentation time.
      let start = first_dts + span.start_cts;
      let elst = rescale_rounded(span.elst_end - start, movie, scale, true);
      let delay = rescale_rounded(start, movie, scale, false);
      let version = elst >= i128::from(i32::MAX) || delay >= i128::from(i32::MAX);
      let written = if delay > 0 { elst } else { elst + delay };
      if written < 0 {
        return Some(FfmpegMuxRefusal::NegativeSpan { track });
      }
      if delay <= 0 && !version && first_dts < -i128::from(i32::MAX) {
        return Some(FfmpegMuxRefusal::TimeWraps {
          track,
          timestamp: Timestamp::new(i64::try_from(first_dts).unwrap_or(i64::MIN), time_base),
        });
      }
    }
    None
  }

  /// What the MOV family's trailer would count each track's average bit
  /// rate of, as it stands — its samples' bytes and its duration
  /// ([`TrackState::trailer_counts`]) — and the chapter track's last;
  /// `None` of a track not timed, or of another container: the laws' seam,
  /// which reads the written file's sample tables back against it (R22).
  #[doc(hidden)]
  pub fn bit_rate_counts(&self) -> Vec<Option<(u128, i128)>> {
    self
      .tracks
      .iter()
      .map(|state| {
        (self.bit_rates.is_some() && state.rates.is_some()).then(|| state.trailer_counts())
      })
      .chain(self.chapter_counts.map(Some))
      .collect()
  }

  /// Which tracks' configuration records and packets this muxer makes
  /// itself ([`OwnRecords`]; findit-studio/mediaio#94), and of each whether
  /// the configuration in use is one it made the record of
  /// ([`TrackState::unconverted`]); `None` of a track left to libavformat:
  /// the laws' seam, which holds the file such a track writes to the one
  /// libavformat's own conversion writes.
  #[doc(hidden)]
  pub fn records_made(&self) -> Vec<Option<bool>> {
    self
      .tracks
      .iter()
      .map(|state| state.rules.own.map(|_| !state.unconverted))
      .collect()
  }

  /// What the write audit found FFmpeg wrote otherwise than it was handed,
  /// once the trailer is written: the tap, its lock uncontended, judged
  /// against the tracks' expectations ([`audit::mov_verdict`]). A tap that
  /// panicked saw the file no further: the file is not passed.
  fn written_otherwise(&mut self) -> Option<WrittenOtherwise> {
    let walked = self.audit?;
    let at = u64::try_from(self.output.position()).unwrap_or(0);
    // A tap that panicked, or one that cannot be read back — none, or of
    // another type, which no output reaches — named at the file's end
    // ([`Why::Panicked`]), never `Ok`.
    let panicked = || {
      Some(WrittenOtherwise::new(
        None,
        WrittenPart::Structure,
        Found::Unfollowed(Unfollowed::new(at, Why::Panicked)),
      ))
    };
    if walked == Walked::Flac {
      // Raw FLAC's one audio stream's track, through the one map; of none,
      // which `flac_init` refuses, a structure no writer makes, never `Ok`
      // ([`audit::flac_verdict`]).
      let expected = in_stream_order(&self.tracks, &self.streams)
        .find(|(_, state)| state.stream.is_some() && state.kind == TrackKind::Audio)
        .map(|(track, state)| (track, state.flac_mask));
      return self
        .output
        .with_tap(|audit: &mut Audit| audit::flac_verdict(audit, expected))
        .unwrap_or_else(|_| panicked());
    }
    if walked == Walked::Mkv {
      // Matroska's TrackEntries, in the streams' order through the one map:
      // a timed stream's each — an attachment's stream writes none.
      let written = || {
        in_stream_order(&self.tracks, &self.streams)
          .filter(|(_, state)| state.stream.is_some() && state.kind != TrackKind::Attachment)
      };
      let entries = written().count() as u64;
      let expected = written().map(|(track, state)| (track, state.mkv));
      return self
        .output
        .with_tap(|audit: &mut Audit| audit::mkv_verdict(audit, expected, entries))
        .unwrap_or_else(|_| panicked());
    }
    if walked == Walked::Flv {
      let expected = flv_walked(&self.tracks, &self.streams).map(|(track, state)| ExpectedFlv {
        track,
        sequences: state.flv.sequences.summary(),
        records: !state.flv.trusted,
        frames: state.flv.frames.summary(),
      });
      return self
        .output
        .with_tap(|audit: &mut Audit| audit::flv_verdict(audit, expected))
        .unwrap_or_else(|_| panicked());
    }
    // A still AVIF writes no `moov`: its first stream of one frame — the
    // track behind the first output stream, through the one map, as movenc
    // reads `s->streams[0]` (`avif_write_trailer`, `movenc.c` 9164,
    // 9183–9187; Codex R2 [1]).
    let still = walked == Walked::Mov(MovMode::Avif)
      && self
        .streams
        .first()
        .and_then(|track| self.tracks.get(track.get()))
        .is_none_or(|state| state.mp4_entries <= 1);
    let streams = if still { &[][..] } else { &self.streams[..] };
    let expected = expected_traks(&self.tracks, streams, self.chapter_trak);
    // AVIF's payload: the bytes movenc writes of its track's samples, as
    // their sizes count them ([`SampleMirror`]; `TrackState::buffered`
    // counts the packets as handed, AV1's temporal delimiters among them,
    // for the buffer's bound alone).
    let media = (walked == Walked::Mov(MovMode::Avif))
      .then(|| self.tracks.iter().map(|state| state.samples.bytes()).sum());
    // The movie's `udta` and `pssh` boxes, in its `moov`: none of a still
    // AVIF. AVIF's items, of a still file or an animated one, each its
    // stream's: named through the one map.
    let movie = ExpectedMovie {
      media,
      user_data: if still {
        MovieUserData::None
      } else {
        self.movie_user_data
      },
      protection: if still {
        Runs::default()
      } else {
        self.protection
      },
      streams: &self.streams,
    };
    self
      .output
      .with_tap(|audit: &mut Audit| audit::mov_verdict(audit, expected, &movie))
      .unwrap_or_else(|_| panicked())
  }

  /// Moves each written `trak`'s sample descriptions into the write audit's
  /// tap, in the order movenc writes the `trak`s — the streams', through
  /// the one map — and the chapter track's last ([`Handed`]; R6): their
  /// configurations and APV's frame informations, nothing copied and
  /// nothing allocated. Nothing reads them here after: the trailer writes
  /// the descriptions from libavformat's own, and the report is whole
  /// before it. A tap that panicked takes none, and the verdict names it
  /// ([`Self::written_otherwise`]).
  fn hand_descriptions(&mut self) {
    if !matches!(self.audit, Some(Walked::Mov(_))) {
      return;
    }
    let Self {
      output,
      tracks,
      streams,
      chapter_trak,
      audit: mode,
      ..
    } = self;
    let chapter = chapter_trak.is_some();
    // AVIF's one track is its item's, written as a `trak` of its own or
    // not: its place the item's, its stream's ordinal.
    let avif = *mode == Some(Walked::Mov(MovMode::Avif));
    let _ = output.with_tap(|audit: &mut Audit| {
      let mut place = 0;
      for track in streams.iter() {
        let state = &mut tracks[track.get()];
        if !(writes_trak(state) || (avif && state.stream.is_some())) {
          continue;
        }
        audit.hand(
          place,
          Handed::new(
            state.carried,
            core::mem::take(&mut state.descriptions.entries),
            core::mem::take(&mut state.apv),
          ),
        );
        place += 1;
      }
      if chapter {
        audit.hand(place, Handed::chapter_track());
      }
    });
  }

  /// The record boxes the write audit expects of each track's sample
  /// descriptions, those it mirrors exactly — of each track and
  /// description, the FourCC and the payload's bytes its writer makes
  /// ([`audit::entry_expected`]) — or of none once `finish` has moved them:
  /// the laws' seam, which reads the written records back against them
  /// (the design gate's condition 7).
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn expected_records(&self) -> Vec<(TrackIndex, u32, [u8; 4], u64)> {
    self
      .tracks
      .iter()
      .enumerate()
      .flat_map(|(index, state)| {
        state
          .descriptions
          .entries
          .iter()
          .enumerate()
          .flat_map(move |(entry, config)| {
            audit::entry_expected(state.carried, config.as_deref(), &state.apv)
              .records()
              .map(move |(fourcc, len)| {
                (
                  TrackIndex::new(index),
                  u32::try_from(entry).unwrap_or(u32::MAX),
                  fourcc,
                  len,
                )
              })
          })
      })
      .collect()
  }

  /// The palette the write audit expects of each DVD subtitle track's
  /// description, its sixteen colours as movenc converts and writes them,
  /// four bytes each ([`dvd_sub_palette_yuv`]): the laws' seam.
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn expected_palettes(&self) -> Vec<(TrackIndex, [u8; 64])> {
    self
      .tracks
      .iter()
      .enumerate()
      .filter_map(|(index, state)| match state.carried {
        Carried::Palette(colours) => {
          let mut bytes = [0; 64];
          for (word, colour) in bytes.as_chunks_mut::<4>().0.iter_mut().zip(colours) {
            *word = colour.to_be_bytes();
          }
          Some((TrackIndex::new(index), bytes))
        }
        _ => None,
      })
      .collect()
  }

  /// The chapter track's samples the write audit expects, as movenc makes
  /// them at its header — each its start counted in the movie timescale,
  /// its bytes and its end ([`chapter_track_samples`]) — none where it
  /// expects no chapter track: the laws' seam (the design gate's condition
  /// 7).
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn expected_chapter_samples(&self) -> &[(i64, u64, i64)] {
    &self.chapter_track
  }

  /// The payload bytes of the movie `udta` the write audit expects of MP4
  /// and iPod, exactly ([`udta_bytes`]); `None` of another mode: the laws'
  /// seam (the design gate's condition 7).
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn expected_movie_user_data(&self) -> Option<u64> {
    match self.movie_user_data {
      MovieUserData::Exact(len) => Some(len),
      _ => None,
    }
  }

  /// The `pssh` boxes the write audit expects, their count and their
  /// payloads' bytes ([`pssh_written`]): the laws' seam (the design gate's
  /// condition 7).
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn expected_protection(&self) -> (u64, u64) {
    let boxes = self.protection.summary();
    (boxes.count(), boxes.sum())
  }

  /// FLV: each audio and video track's sequence headers the write audit
  /// expects, in the order its walk is told them — the bytes before each
  /// one's record, as the walk's table states them, the records' count and
  /// bytes summed, and whether a configuration of the track's rests on the
  /// trust model, its records then judged by their count alone
  /// ([`FlvMirror`]; R13); none where no FLV walk is on the output: the
  /// laws' seam, which reads the written headers back against them (the
  /// design gate's condition 7).
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn expected_flv_sequences(&mut self) -> Vec<(TrackIndex, u64, u64, u64, bool)> {
    let mirrors: Vec<(TrackIndex, audit::Summary, bool)> = flv_walked(&self.tracks, &self.streams)
      .map(|(track, state)| (track, state.flv.sequences.summary(), state.flv.trusted))
      .collect();
    self
      .output
      .with_tap(|audit: &mut Audit| {
        audit.flv_walk().map_or_else(Vec::new, |walk| {
          walk
            .table()
            .zip(&mirrors)
            .map(|(table, (track, records, trusted))| {
              (
                *track,
                table.header,
                records.count(),
                records.sum(),
                *trusted,
              )
            })
            .collect()
        })
      })
      .unwrap_or_default()
  }

  /// Each track's roll groups the write audit expects, where movenc writes
  /// them: its `sgpd`'s groups and its `sbgp`'s runs ([`OpusRoll`]): the
  /// laws' seam (the design gate's condition 7).
  #[cfg(feature = "test-support")]
  #[doc(hidden)]
  pub fn expected_roll_groups(&self) -> Vec<(TrackIndex, u64, u64)> {
    self
      .tracks
      .iter()
      .enumerate()
      .filter_map(|(index, state)| {
        let groups = state.roll_groups(&state.finished_samples())?;
        Some((TrackIndex::new(index), groups.groups(), groups.runs()))
      })
      .collect()
  }

  /// The bytes the write audit's tap has walked so far, or `None` where
  /// no tap is on the output: the laws' seam, which shows the audit runs.
  #[doc(hidden)]
  pub fn audited_bytes(&mut self) -> Option<u64> {
    self.audit?;
    self
      .output
      .with_tap(|audit: &mut Audit| audit.frontier())
      .ok()
  }

  /// A trailer refused by name before it runs: the output abandoned closed
  /// — nothing more reaching the sink (R22, Codex R21 1) — and the refusal
  /// answered.
  fn refuse_trailer(self, refusal: FfmpegMuxRefusal) -> MuxFault {
    let Self { output, .. } = self;
    output.abandon();
    MuxFault::refused(MuxStage::Trailer, refusal)
  }

  /// Admits a timed packet: judges it ([`Self::decide`]), then pays for its
  /// write ([`Self::commit`]) — decide first, pay after (R15, Codex R14 3):
  /// every rule is met before anything is allocated for the packet, and
  /// what its write needs is allocated fallibly after, a failure handing
  /// the packet back untouched ([`FfmpegMuxRefusal::OutOfMemory`]). The
  /// line falls at libavformat's write: what it allocates of the packet is
  /// its own; what settling the write records goes into room the commit
  /// reserved, allocating nothing.
  fn admit(
    &mut self,
    track: TrackIndex,
    offered: TrackKind,
    pts: Option<Timestamp>,
    dts: Option<Timestamp>,
    duration: Option<Timestamp>,
    payload: Payload<'_>,
  ) -> Result<Plan, Refusal> {
    let decided = self.decide(track, offered, (pts, dts, duration), payload)?;
    self
      .commit(decided, payload)
      .map_err(|_| Refusal::Container(FfmpegMuxRefusal::OutOfMemory { track }))
  }

  /// Judges a timed packet: the face's rules — the presentation rule on
  /// the counts libavformat is handed — then the container's, in the
  /// packet-rule table's order (see [the module](self)); over borrowed
  /// bytes and counted lengths alone, nothing allocated (R15, Codex R14 3).
  fn decide<'p>(
    &self,
    track: TrackIndex,
    offered: TrackKind,
    (pts, dts, duration): (Option<Timestamp>, Option<Timestamp>, Option<Timestamp>),
    payload: Payload<'p>,
  ) -> Result<Decided<'p>, Refusal> {
    // A write after a failed one, refused before anything (R20, ruled).
    if self.output.phase() == OutputPhase::Failed {
      return Err(Refusal::Container(FfmpegMuxRefusal::OutputFailed));
    }
    let state = self
      .tracks
      .get(track.get())
      .ok_or(Refusal::Portable(MuxRefusal::UnknownTrack { track }))?;
    if state.kind != offered {
      return Err(Refusal::Portable(MuxRefusal::KindMismatch {
        track,
        expected: state.kind,
        offered,
      }));
    }
    let dts = dts.ok_or(Refusal::Portable(MuxRefusal::MissingDts { track }))?;
    check_decode_order(track, state.last, dts).map_err(Refusal::Portable)?;
    // A timed track of a known kind always has its stream: only an
    // attachment track takes none, and its kind is refused above.
    let Some((stream, time_base)) = state.stream else {
      return Err(Refusal::Portable(MuxRefusal::KindMismatch {
        track,
        expected: state.kind,
        offered,
      }));
    };
    // Each time counted in the stream's time base, as libavformat is
    // handed it — or refused by name, the packet untouched.
    let unrepresentable = |timestamp: Timestamp| {
      Refusal::Container(FfmpegMuxRefusal::Unrepresentable { track, timestamp })
    };
    let count = |timestamp: Timestamp| {
      timestamp
        .checked_rescale_with(time_base, Rounding::Nearest)
        .map(|rescaled| rescaled.pts())
        .ok_or_else(|| unrepresentable(timestamp))
    };
    // A presentation or decode time may not land on `AV_NOPTS_VALUE`, the
    // count libavformat reads as no timestamp at all. A duration has no
    // such count: libavformat zeroes a negative one (`mux.c` 607–611).
    let stamp = |timestamp: Timestamp| -> Result<i64, Refusal> {
      match count(timestamp)? {
        ticks if ticks == AV_NOPTS_VALUE => Err(unrepresentable(timestamp)),
        ticks => Ok(ticks),
      }
    };
    let dts_ticks = stamp(dts)?;
    let pts_ticks = pts.map(stamp).transpose()?;
    // The face's presentation rule, applied as the container applies it:
    // to the counts libavformat is handed, in the stream's time base
    // (`mux.c` 567–572). Two instants a hair apart may count to one tick,
    // and a packet whose presentation and decode times do is one
    // libavformat writes — as a stream copy of a file with sub-tick
    // jitter does — so it is admitted. The refusal names the times the
    // packet carries, not their counts.
    if let (Some(pts), Some(pts_ticks)) = (pts, pts_ticks) {
      let stored = |ticks: i64| Timestamp::new(ticks, time_base);
      if check_presentation_order(track, Some(stored(pts_ticks)), stored(dts_ticks)).is_err() {
        return Err(Refusal::Portable(MuxRefusal::PtsBeforeDts {
          track,
          pts,
          dts,
        }));
      }
    }
    let duration_ticks = duration.map(count).transpose()?.unwrap_or(0);
    // The packet as libavcodec builds it holds one entry a kind.
    if side_data_repeated(payload.side_data) {
      return Err(Refusal::Container(FfmpegMuxRefusal::Payload {
        track,
        rule: PayloadRule::SideDataRepeated,
      }));
    }
    // What the packet's builder refuses that the packet alone decides, and
    // the largest packet the copy road allocates (table B): refused with
    // the packet in hand, where the builder would fail the write after it
    // was taken.
    if let Some(rule) = build_refusal(
      payload.flags,
      (payload.bytes.len(), None),
      payload.side_data,
      self.limits,
    ) {
      return Err(Refusal::Container(FfmpegMuxRefusal::Payload {
        track,
        rule,
      }));
    }
    // The track's automatic filter takes the packet before libavformat's
    // timing does (`write_packets_common`, `mux.c` 1151–1174): its own
    // refusals come first, and what libavformat's timing and the container
    // meet is what the filter puts out now ([`Emits`]) — a packet it holds
    // meets nothing until a packet it puts out carries its times, and every
    // mirror of their timing moves on what is put out alone.
    let side: u64 = payload
      .side_data
      .iter()
      .map(|entry| entry.data().len() as u64)
      .sum();
    let own = Timed {
      track,
      pts,
      dts,
      duration,
      pts_ticks,
      dts_ticks,
      duration_ticks,
    };
    let (filter, step) = state
      .filter
      .step(own, payload.bytes, side, self.bounds.packet)
      .map_err(|rule| Refusal::Container(FfmpegMuxRefusal::Payload { track, rule }))?;
    // PGS: a packet that leaves its display set open is held by this muxer,
    // with every packet of the set before it, and nothing of them reaches
    // libavformat until a packet completes the set — inside FFmpeg the
    // filter would hold them out of reach of a later refusal, and write
    // them at the end marked corrupt (`pgs_frame_merge.c` 77–83, 132–151;
    // [`Self::take_held`]). What they put out is put out when the packet
    // that completes the set hands them over.
    let holds =
      offered == TrackKind::Subtitle && matches!(filter, Filter::Pgs(next) if next.holding);
    // What the filter puts out now, read in place: what the packets this
    // muxer held of the track put out, then the packet's own — nothing of
    // a packet it holds, whose own wait with those held.
    let outputs = if holds {
      Outputs::none(own)
    } else {
      Outputs {
        held: &state.pending,
        emits: step.emits,
        own,
      }
    };
    // libavformat's rule, exactly, on every packet it is handed: nothing is
    // checked while the last decode time is zero — its counter starts there
    // — and a repeat is refused after any other.
    let mut last_ticks = state.last_ticks;
    for output in outputs.iter() {
      if state.strict && matches!(last_ticks, Some(last) if last != 0 && last >= output.dts_ticks) {
        return Err(Refusal::Container(FfmpegMuxRefusal::RepeatedDts {
          track,
          dts: output.dts,
        }));
      }
      last_ticks = Some(output.dts_ticks);
    }
    // libavformat's shift of early times, which its first write settles
    // (table G), met by every packet its interleaving is handed: one before
    // that write is lifted with every stream; one after it the shift leaves
    // before the earliest is written there.
    let shift = match &self.shift {
      Some(current) => {
        let lowest = match state.rules.earliest {
          Some(Earliest::Presentation(lowest) | Earliest::Decode(lowest)) => lowest,
          None => 0,
        };
        // The earliest the container writes after that write: the
        // stream's, and none of MP4's — AVIF's, which libavformat moves —
        // MP4 taking negative times as they are (Fable R8 R3).
        let floor = (!state.rules.mp4).then_some(i128::from(lowest));
        let mut next = current.step(track.get());
        for output in outputs.iter() {
          // A reordering stream's packet without the presentation time
          // judged is refused below ([`FfmpegMuxRefusal::MissingPts`]), and
          // would move nothing: libavformat judges no packet without its
          // time (`mux.c` 650–651).
          if next.now.by_pts && output.pts.is_none() && state.rules.needs_pts {
            continue;
          }
          let (at, timestamp) = if next.now.by_pts {
            (
              output.pts_ticks.unwrap_or(output.dts_ticks),
              output.pts.unwrap_or(output.dts),
            )
          } else {
            (output.dts_ticks, output.dts)
          };
          next = current
            .take(next, (at, output.dts_ticks, lowest), floor, time_base)
            .map_err(|early| {
              Refusal::Container(match early {
                Early::BeforeEarliest => FfmpegMuxRefusal::BeforeZero { track, timestamp },
                Early::BeforeFirst => FfmpegMuxRefusal::BeforeFirstDts {
                  track,
                  dts: output.dts,
                },
              })
            })?;
        }
        Some(next)
      }
      None => None,
    };
    // A packet before libavformat's first write that moves its shift moves
    // every packet the interleaving holds with it, judged with the shift as
    // it stood (R24, the re-audit of signed arithmetic): one whose sums the
    // move takes past their bounds — a time or an end out of `int64_t`,
    // FLV's 31 bits, MPEG-TS's clock, FLV's end of its delay — refuses the
    // packet that moves it, by its time, which moves it.
    if let (Some(current), Some(next)) = (&self.shift, shift)
      && !current.now.written
      && current.moves_held_past(next)
    {
      return Err(Refusal::Container(FfmpegMuxRefusal::TimeWraps {
        track,
        timestamp: if next.now.by_pts {
          pts.unwrap_or(dts)
        } else {
          dts
        },
      }));
    }
    let neighbours = if state.rules.mov_text {
      self.neighbours(track, time_base)
    } else {
      Neighbours::default()
    };
    let lift = shift.map_or(0, |step| step.now.lift(time_base));
    // libavformat's guess of the packet's duration where it states none
    // (`guess_pkt_duration`, `mux.c` 605–633): of the tracks whose rules
    // count it, which no filter takes, of the packet's own bytes.
    let guessed = match state.rules.guessed {
      Some(Guess::Fixed(ticks)) => ticks,
      Some(Guess::Audio) if duration_ticks <= 0 => self
        .output
        .guessed_audio_duration(stream, payload.bytes.len())
        .map_err(|_| Refusal::Portable(MuxRefusal::UnknownTrack { track }))?,
      _ => 0,
    };
    // FLV's reference: the decode time of the first packet it writes,
    // moved; before the first write, the head of what libavformat holds, as
    // the shift then stands ([`EndSum::Flv`]).
    let reference = shift.and_then(|step| {
      step.now.first.or_else(|| {
        step
          .now
          .head
          .map(|head| i128::from(head.pts()) + step.now.lift(head.timebase()))
      })
    });
    let (mut learned, choices) = check_packet_rules(
      state,
      time_base,
      neighbours,
      (own, outputs, (lift, reference)),
      (payload, guessed),
      step,
      self.bounds,
    )
    .map_err(Refusal::Container)?;
    // What the packet leaves held before the first write ([`Held::need`]).
    let shift = shift.map(|mut next| {
      if !next.now.written {
        next.need = learned.need.map(|need| (need, time_base));
        next.now.flv_end = next.now.flv_end.max(learned.flv_end);
      }
      next
    });
    // libavformat's count of the decode time after each packet it is
    // handed, in `int64_t`, before its interleaving (`compute_muxer_pkt_fields`,
    // `mux.c` 571–599; [`NextDts`]): a video packet's a tick after its decode
    // time, an audio packet's its samples after it, the remainder carried —
    // past `INT64_MAX` a signed overflow, undefined, refused (R24, the
    // re-audit of signed arithmetic).
    match state.rules.next_dts {
      Some(NextDts::Video) => {
        if let Some(output) = outputs.iter().find(|output| output.dts_ticks == i64::MAX) {
          return Err(Refusal::Container(FfmpegMuxRefusal::TimeWraps {
            track,
            timestamp: output.dts,
          }));
        }
      }
      Some(NextDts::Audio { den, scale }) if den > 0 => {
        let samples = i128::from(
          self
            .output
            .audio_frame_samples(stream, payload.bytes.len())
            .map_err(|_| Refusal::Portable(MuxRefusal::UnknownTrack { track }))?,
        );
        let mut remainder = state.remainder;
        for output in outputs.iter() {
          // libavformat skips its count of an empty packet at zero before
          // any count (589–593).
          if samples >= 0
            && (!payload.bytes.is_empty() || remainder != den >> 1 || output.dts_ticks != 0)
          {
            let num = remainder + scale * samples;
            if i128::from(output.dts_ticks) + num / den > i128::from(i64::MAX) {
              return Err(Refusal::Container(FfmpegMuxRefusal::TimeWraps {
                track,
                timestamp: output.dts,
              }));
            }
            remainder = num % den;
          }
        }
        learned.remainder = Some(remainder);
      }
      _ => {}
    }
    // MPEG-TS's raw AAC, framed here (R20, r3): the packet its write builds
    // holds the frame's header before the payload, judged as the builder
    // judges it.
    if let Some(framing) = choices.adts
      && let Some(rule) = build_refusal(
        payload.flags,
        (framing.len + payload.bytes.len(), None),
        payload.side_data,
        self.limits,
      )
    {
      return Err(Refusal::Container(FfmpegMuxRefusal::Payload {
        track,
        rule,
      }));
    }
    // A track whose records are this muxer's (#94): the packet its write
    // builds holds the payload's units behind their lengths, and its new
    // extradata's record, judged as the builder judges it — of the sizes
    // counted above, with nothing made.
    if choices.rewrite.is_some() || choices.record.is_some() {
      let len = choices.rewrite.map_or(payload.bytes.len(), |rewrite| {
        usize::try_from(rewrite.len).unwrap_or(usize::MAX)
      });
      if let Some(rule) = build_refusal(
        payload.flags,
        (len, choices.record.map(|(_, len)| len)),
        payload.side_data,
        self.limits,
      ) {
        return Err(Refusal::Container(FfmpegMuxRefusal::Payload {
          track,
          rule,
        }));
      }
    }
    // The `moov`'s bound after the packet (R14).
    let entries = learned.mp4_entries.unwrap_or(state.mp4_entries);
    if self
      .movie_bound(Some((
        track.get(),
        entries,
        learned.stsd.unwrap_or(state.stsd),
      )))
      .is_some_and(|bound| bound > self.bounds.movie)
    {
      return Err(Refusal::Container(FfmpegMuxRefusal::Payload {
        track,
        rule: PayloadRule::MovieBox,
      }));
    }
    Ok(Decided {
      track,
      stream,
      shift,
      dts,
      times: PacketTimes::new(pts_ticks, Some(dts_ticks), duration_ticks),
      last: outputs.last(),
      holds,
      emits: step.emits,
      own,
      pts_ticks,
      dts_ticks,
      step,
      filter,
      learned,
      choices,
    })
  }

  /// Pays for a packet's write, judged ([`Self::decide`]): its report's
  /// lines, the configurations its descriptions take, the frame VP9's
  /// filter holds, APV's frame informations — each allocated fallibly —
  /// and room for what settling the write records, reserved, so that the
  /// settle allocates nothing. `Err` where an allocation fails, nothing
  /// recorded (R15, Codex R14 3).
  fn commit(
    &mut self,
    decided: Decided<'_>,
    payload: Payload<'_>,
  ) -> Result<Plan, TryReserveError> {
    let Decided {
      track,
      stream,
      shift,
      dts,
      times,
      last,
      holds,
      emits,
      own,
      pts_ticks,
      dts_ticks,
      step,
      filter,
      learned,
      choices,
    } = decided;
    let state = &self.tracks[track.get()];
    let mut uncarried = Vec::new();
    // The filter this packet's write inserts, where the first packet
    // decides it: named for the track then, once (table B).
    if let Some(filter) = step.inserted {
      let line = Uncarried::Filtered { track, filter };
      if !self.report.uncarried.contains(&line) {
        try_push(&mut uncarried, line)?;
      }
    }
    learned_losses(
      state,
      track,
      &self.report.uncarried,
      payload,
      &learned,
      step.owns,
      &mut uncarried,
    )?;
    // Table H's field rows the packet shows: MP4's PCM time not its place;
    // a time the container does not write, where its two differ.
    if learned.mp4_place.is_some_and(|mp4| mp4.moved) {
      try_push(
        &mut uncarried,
        Uncarried::Rewritten {
          track,
          rewrite: Rewrite::Timeline,
        },
      )?;
    }
    // FLV's Annex B rewrite, which a packet's new extradata can turn on
    // (`flvenc.c` 1250–1263, 1315–1327): reported once, at open or here.
    if learned.flv_rewrites == Some(true) {
      try_push(
        &mut uncarried,
        Uncarried::Rewritten {
          track,
          rewrite: Rewrite::LengthPrefixed,
        },
      )?;
    }
    if let Some(fields) = state.rules.fields
      && step.owns
      && pts_ticks.is_some_and(|pts| pts != dts_ticks)
    {
      if fields.pts && !fields.dts {
        try_push(
          &mut uncarried,
          Uncarried::Rewritten {
            track,
            rewrite: Rewrite::DecodeTimes,
          },
        )?;
      }
      if fields.dts && !fields.pts {
        try_push(
          &mut uncarried,
          Uncarried::Rewritten {
            track,
            rewrite: Rewrite::PresentationTimes,
          },
        )?;
      }
    }

    // The shift, once a packet before the earliest makes it certain,
    // reported once.
    if shift.is_some_and(|step| step.now.earliest.is_some())
      && self
        .shift
        .as_ref()
        .is_some_and(|shift| shift.now.earliest.is_none())
      && !self.report.uncarried().contains(&Uncarried::TimesShifted)
    {
      try_push(&mut uncarried, Uncarried::TimesShifted)?;
    }
    // PGS: the lines of the display set this packet completes, written
    // before it ([`Muxer::write_subtitle`]).
    let held_lines = if holds {
      0
    } else {
      self
        .held
        .iter()
        .filter(|entry| entry.packet.track() == track)
        .map(|entry| entry.uncarried.len())
        .sum()
    };
    uncarried.try_reserve(held_lines)?;
    let paid = self.pay(
      track,
      choices,
      payload,
      (holds, emits.times(own).count()),
      uncarried.len() + held_lines,
    )?;
    Ok(Plan {
      track,
      stream,
      shift,
      dts,
      times,
      last,
      holds,
      emits,
      own,
      key: step.owns && payload.key,
      filter,
      learned,
      paid,
      adts: choices.adts,
      rewrite: choices.rewrite,
      record: choices.record,
      uncarried,
    })
  }

  /// Makes what a judged packet's `choices` leave to be made — the
  /// configurations its descriptions take, the hidden frame VP9's filter
  /// holds, APV's frame informations — each allocated fallibly, and
  /// reserves room for what its settle records: a description, a held
  /// frame, informations of a PBU type, `lines` of the report, and of a
  /// packet this muxer holds — `held` — its outputs' times and itself
  /// (R15, Codex R14 3). Nothing is recorded: room is not a record.
  fn pay(
    &mut self,
    track: TrackIndex,
    choices: Choices<'_>,
    payload: Payload<'_>,
    (holds, emitted): (bool, usize),
    lines: usize,
  ) -> Result<Paid, TryReserveError> {
    let mut paid = Paid::default();
    let state = &mut self.tracks[track.get()];
    if let Some(choice) = choices.descriptions {
      let reaching = choice.reaching.as_ref().map(Reaching::bytes);
      let configuration = || try_vec(reaching.unwrap_or(&[]));
      let first = match choice.first {
        Some(shown) if state.first_held.is_empty() => Some(try_vec(shown)?),
        Some(shown) => Some(superframe_of(&state.first_held, shown)?),
        None => None,
      };
      let step = DescriptionStep {
        first,
        overwrite: choice.overwrite.then(configuration).transpose()?,
        append: choice.append.then(configuration).transpose()?,
        current: choice.current,
      };
      if step.append.is_some() {
        state.descriptions.entries.try_reserve(1)?;
      }
      paid.descriptions = Some(step);
    }
    if choices.holds_first {
      paid.first_held = Some(try_vec(payload.bytes)?);
      state.first_held.try_reserve(1)?;
    }
    if choices.apv {
      for (kind, info) in apv_added(&state.apv, payload.bytes) {
        try_push(&mut paid.apv, (kind, info))?;
      }
      for &(kind, _) in &paid.apv {
        let count = paid.apv.iter().filter(|&&(entry, _)| entry == kind).count();
        match state.apv.iter_mut().find(|(entry, _)| *entry == kind) {
          Some((_, infos)) => infos.try_reserve(count)?,
          None if !paid.apv_kinds.iter().any(|(entry, _)| *entry == kind) => {
            let mut infos = Vec::new();
            infos.try_reserve_exact(count)?;
            try_push(&mut paid.apv_kinds, (kind, infos))?;
          }
          None => {}
        }
      }
      state.apv.try_reserve(paid.apv_kinds.len())?;
    }
    if holds {
      state.pending.try_reserve(emitted)?;
      self.held.try_reserve(1)?;
    }
    self.report.uncarried.try_reserve(lines)?;
    Ok(paid)
  }

  /// What the file's other timed tracks can make MP4 write before a cue of
  /// `track`, whose stream counts in `time_base` ([`Neighbours`]).
  fn neighbours(&self, track: TrackIndex, time_base: Timebase) -> Neighbours {
    let mut neighbours = Neighbours::default();
    for (index, other) in self.tracks.iter().enumerate() {
      let Some((_, base)) = other.stream else {
        continue;
      };
      if index == track.get() {
        continue;
      }
      // A tick of `base` shorter than one of `time_base`.
      if i128::from(base.num()) * i128::from(time_base.den().get())
        < i128::from(time_base.num()) * i128::from(base.den().get())
      {
        neighbours.finer = true;
      }
      neighbours.latest = neighbours.latest.max(other.handed);
    }
    neighbours
  }

  /// Records a written packet, or names the fault.
  fn settle<P>(
    &mut self,
    plan: Plan,
    written: Result<(), OutputError>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, P>> {
    written.map_err(|error| {
      MuxError::Fault(MuxFault::new(MuxStage::Write { track: plan.track }, error))
    })?;
    // Into room the commit reserved: nothing allocated (R15).
    if let Some(step) = plan.shift
      && let Some(shift) = &mut self.shift
    {
      shift.apply(step);
    }
    let state = &mut self.tracks[plan.track.get()];
    state.last = Some(plan.dts);
    state.filter = plan.filter;
    state.pending.clear();
    // What libavformat was handed moves every mirror of its timing and the
    // container's: the last packet the filter put out.
    if let Some(last) = plan.last {
      state.last_ticks = Some(last.dts_ticks);
      state.handed = Some(last.dts);
      if plan.learned.writes {
        state.written = true;
        state.keyed |= plan.key;
      }
    }
    if let Some(adts) = plan.learned.adts {
      state.adts = Some(adts);
    }
    state.bytes += plan.learned.bytes;
    if let Some(held) = plan.learned.ts_held {
      state.ts_held = held;
    }
    if let Some(trim) = plan.learned.ts_trim {
      state.ts_trim = trim;
    }
    if plan.learned.ts_pce_sent {
      state.ts_pce_pending = false;
    }
    if let Some(mp4) = plan.learned.mp4_place {
      state.mp4_place = Some(mp4.next);
      state.mp4_samples = mp4.samples;
    }
    if let Some(entries) = plan.learned.mp4_entries {
      state.mp4_entries = entries;
    }
    // The sample descriptions' step, applied as movenc applies it: the first
    // made of the first sample, the one in use rewritten, a new one, then
    // the one in use.
    if let Some(step) = plan.paid.descriptions {
      let descriptions = &mut state.descriptions;
      if let Some(first) = step.first {
        descriptions.entries[0] = Some(first);
        state.first_held.clear();
      }
      if let Some(configuration) = step.overwrite {
        descriptions.entries[descriptions.current] = Some(configuration);
      }
      if let Some(configuration) = step.append {
        descriptions.entries.push(Some(configuration));
      }
      descriptions.current = step.current;
    }
    if let Some(frame) = plan.paid.first_held {
      state.first_held.push(frame);
    }
    if let Some(stsd) = plan.learned.stsd {
      state.stsd = stsd;
    }
    let Paid {
      apv, mut apv_kinds, ..
    } = plan.paid;
    for (kind, info) in apv {
      match state.apv.iter_mut().find(|(entry, _)| *entry == kind) {
        Some((_, infos)) => infos.push(info),
        None => {
          if let Some((_, infos)) = apv_kinds.iter_mut().find(|(entry, _)| *entry == kind) {
            infos.push(info);
          }
        }
      }
    }
    state.apv.append(&mut apv_kinds);
    state.buffered += plan.learned.written;
    if let Some(rewrites) = plan.learned.flv_rewrites {
      state.flv_rewrites = rewrites;
    }
    if let Some(unconverted) = plan.learned.unconverted {
      state.unconverted = unconverted;
    }
    if let Some(presented) = plan.learned.presented {
      state.presented = Some(presented);
    }
    if let Some(last) = plan.learned.wav_last {
      state.wav_last = Some(last);
    }
    state.configured |= plan.learned.configured;
    if let Some(frames) = plan.learned.ivf_frames {
      state.ivf_frames = frames;
    }
    if let Some(counts) = plan.learned.mp4_counts {
      state.mp4_counts = counts;
    }
    // The MOV family's Opus: the sample's roll distance, of the last one's
    // duration — the distance from its decode time to this one's (R2; A3).
    if state.rules.opus_roll
      && let Some((dts, _)) = plan.learned.mov_samples[0]
    {
      let last = state.samples.last();
      state
        .roll
        .settle(last.map(|last| dts.wrapping_sub(last) as u32));
    }
    // The sample's flags.
    if let Some((sync, disposable)) = plan.learned.mov_flag {
      state.flags.sample(sync, disposable);
    }
    // FLV: the packet's tag, and a new configuration's sequence header,
    // where it differs from the current one, which it then is (A22, A26;
    // R12).
    if let Some(frame) = plan.learned.flv_frame {
      state.flv.frames.push(frame, 1);
    }
    if let Some(private) = plan.learned.mkv_private {
      state.mkv = private;
    }
    if let Some((len, fold, record, trusted)) = plan.learned.flv_config
      && (len, fold) != state.flv.config
    {
      state.flv.config = (len, fold);
      state.flv.sequences.push(record, 1);
      state.flv.trusted |= trusted;
    }
    // The write audit's mirror of the sample tables, but constant-size
    // audio's, which its end makes whole (note §2.7).
    if !state.rules.mp4_constant.is_some_and(|size| size > 0) {
      for (dts, bytes) in plan.learned.mov_samples.into_iter().flatten() {
        state.samples.sample(dts, bytes);
      }
    }
    if let Some(ttml) = plan.learned.ttml {
      state.ttml = Some(ttml);
    }
    if let Some(edit) = plan.learned.edit {
      state.edit = edit;
    }
    if let Some(sample) = plan.learned.sample {
      state.sample = Some(sample);
    }
    if let Some(cues) = plan.learned.cues {
      state.cues = cues;
    }
    if let Some(ac3) = plan.learned.ac3 {
      state.ac3 = ac3;
    }
    if let Some(remainder) = plan.learned.remainder {
      state.remainder = remainder;
    }
    for line in plan.uncarried {
      if !self.report.uncarried.contains(&line) {
        self.report.uncarried.push(line);
      }
    }
    Ok(())
  }

  /// Holds a PGS packet `plan` admitted, with the display set it leaves
  /// open: nothing of it reaches libavformat, and its report waits for the
  /// write that hands it over ([`Self::take_held`]).
  fn hold(&mut self, plan: Plan, packet: SubtitleTrackPacket<Ffmpeg, C::Buffer>) {
    let state = &mut self.tracks[plan.track.get()];
    let last = state.last;
    state.last = Some(plan.dts);
    state.filter = plan.filter;
    // Into room the commit reserved: nothing allocated (R15).
    state.pending.extend(plan.emits.times(plan.own));
    self.held.push(HeldPacket {
      packet,
      times: plan.times,
      uncarried: plan.uncarried,
      last,
    });
  }
}

/// A PGS packet this muxer holds, with the display set it leaves open,
/// until a packet completes the set ([`CarrierMuxer::take_held`]).
struct HeldPacket<B> {
  packet: SubtitleTrackPacket<Ffmpeg, B>,
  /// What libavformat is told of it, once handed.
  times: PacketTimes,
  /// What the report learns from it, once written.
  uncarried: Vec<Uncarried>,
  /// Its track's last decode time before it, which handing it back
  /// restores.
  last: Option<Timestamp>,
}

/// What the report learns from a packet of `track` once it is written —
/// each line once ([`Uncarried`]), `reported` the report so far, `learned`
/// what the container learns of the track from it:
///
/// - MP4 keeps a duration only as the distance to the next decode time
///   ([`Rewrite::Durations`]), so a sample MP4 writes that does not abut
///   the last one it wrote loses that one's offered duration — counted
///   between the samples MP4 writes, not the packets it holds (table C″);
/// - the packet's side data the container drops, by the side-data table
///   ([`SideRules::fate`]) — all of it, where the automatic filter drops it
///   with the packet's times, or where MP4 joins it to a sample of E-AC-3 frames, which
///   takes the run's first packet's (all but its new extradata, which MP4
///   reads first), and its new extradata, on the first frame AAC's filter
///   converts, which the filter replaces with the configuration it makes
///   (`aac_adtstoasc.c` 98–103).
fn learned_losses(
  state: &TrackState,
  track: TrackIndex,
  reported: &[Uncarried],
  payload: Payload<'_>,
  learned: &Learned,
  owns: bool,
  lines: &mut Vec<Uncarried>,
) -> Result<(), TryReserveError> {
  let (payload_bytes, side_data) = (payload.bytes, payload.side_data);
  let mut push = |line: Uncarried| {
    if !reported.contains(&line) && !lines.contains(&line) {
      try_push(lines, line)
    } else {
      Ok(())
    }
  };
  if owns
    && learned.writes
    && !learned.joined
    && !payload.key
    && (state.rules.marks_key || state.rules.all_sync)
  {
    push(Uncarried::Rewritten {
      track,
      rewrite: Rewrite::KeyFramesMarked,
    })?;
  }
  // MP4's constant-size audio keeps each packet's duration as its samples,
  // whatever lies between its packets — its timeline's moves are
  // [`Rewrite::Timeline`]'s ([`Mp4Place`]).
  let unkept = match learned.mp4_place {
    Some(mp4) => mp4.durations,
    None => matches!((learned.sample, state.sample), (Some(sample), Some(last))
      if last.offered.is_some_and(|duration| i128::from(sample.dts) - i128::from(last.dts) != duration)),
  };
  if learned.durations || unkept {
    push(Uncarried::Rewritten {
      track,
      rewrite: Rewrite::Durations,
    })?;
  }
  for entry in side_data {
    let new_extradata = entry.kind() == AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA as i32;
    let replaced = first_conversion(state.filter, payload_bytes) && new_extradata;
    let fate = if !learned.writes {
      // A configuration's packet: its new extradata rewrites the track's
      // configuration — the samples or blocks before it too — which a
      // later one's replaces in turn; the rest goes with the packet,
      // which writes nothing (`movenc.c` 7412–7441; `matroskaenc.c`
      // 3065–3097, 3266–3268).
      Some(if new_extradata && !entry.data().is_empty() {
        SideDataFate::PossiblyDropped
      } else {
        SideDataFate::Dropped
      })
    } else if !owns || replaced || (learned.joined && !new_extradata) {
      Some(SideDataFate::Dropped)
    } else {
      state.sides.fate(entry, !state.written)
    };
    if let Some(fate) = fate {
      push(Uncarried::SideData {
        track,
        kind: entry.kind(),
        name: packet_side_data_name(entry.kind()),
        fate,
      })?;
    }
  }
  Ok(())
}

/// A timed packet's times, as offered and as counted in its stream's time
/// base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Timed {
  track: TrackIndex,
  pts: Option<Timestamp>,
  dts: Timestamp,
  duration: Option<Timestamp>,
  pts_ticks: Option<i64>,
  dts_ticks: i64,
  duration_ticks: i64,
}

/// What MP4's `check_pkt` judges a packet's times against (`movenc.c`
/// 6897–6930; table C″ of the census): the decode time of the last sample
/// MP4 wrote on the track — a sample, not a packet MP4 holds; for a
/// `mov_text` cue, the empty sample where MP4 writes it first — none before
/// the first; and the longest duration the packet may offer: `INT_MAX`
/// ticks, or a `mov_text` cue's, whose end MP4 marks with an empty sample
/// that `check_pkt` moves where it lies `INT_MAX` or more after it — the
/// cue's duration after it, and the track's first sample's distance before
/// zero (7321, 7652, 9029).
#[derive(Clone, Copy)]
struct Mp4Times {
  last: Option<i128>,
  longest: i128,
  /// Whether MP4 writes a sample of the packet: not a configuration's
  /// packet of no payload, which `check_pkt` judges for its duration alone
  /// before MP4 drops it (`mov_write_single_packet`, `movenc.c` 7396,
  /// 7431–7441) — the decode time `check_pkt` would move is a packet's MP4
  /// then discards, and `ff_mov_write_packet`'s pairing of the times is
  /// never reached (6954–6958).
  sampled: bool,
}

/// Holds a packet's times to the rows of the packet-rule table that judge
/// them, in the table's order: a subtitle's negative duration, where the
/// container is handed it as it is; MP4's 32-bit fields, against `mp4`,
/// what `check_pkt` judges them by — or, for TTML's paragraphs, against
/// the one sample MP4 joins them into; a missing presentation time on a
/// stream that reorders; a time before the earliest the container writes,
/// where this muxer does not mirror libavformat's move of every stream's
/// times ([`Shift`]), which judges it where it does. A duration is the one
/// libavformat hands the container (R23, Codex R22): the packet's own, or
/// of a packet of none, or a negative one not a subtitle's, the guess
/// `guessed` of a track of `kind` ([`handed_duration`]), stated in
/// `time_base`, the stream's, where it is libavformat's.
fn check_times(
  rules: &PacketRules,
  mp4: Mp4Times,
  timed: Timed,
  (kind, guessed, time_base): (TrackKind, i64, Timebase),
) -> Result<(), FfmpegMuxRefusal> {
  let Timed {
    track,
    pts,
    dts,
    duration,
    pts_ticks,
    dts_ticks,
    duration_ticks,
  } = timed;
  let limit = i128::from(i32::MAX);
  if let Some(duration) = duration
    && duration_ticks < 0
    && rules.negative_duration
  {
    return Err(FfmpegMuxRefusal::NegativeDuration { track, duration });
  }
  if rules.mp4 && rules.ttml_document.is_some() {
    // MP4 holds libavcodec's TTML paragraphs back, and joins them at the
    // trailer into one sample from zero to the latest end (`movenc.c`
    // 7658–7684; `movenc_ttml.c` 108–110, 178, 212–213, 305–306): no
    // paragraph meets `check_pkt`, and the joined sample meets it with that
    // end for its duration, refused past `INT_MAX` with the trailer — the
    // whole file (6925–6928, 9036–9037).
    if i128::from(pts_ticks.unwrap_or(dts_ticks)) + i128::from(duration_ticks) > limit {
      return Err(FfmpegMuxRefusal::DocumentSpan {
        track,
        pts: pts.unwrap_or(dts),
      });
    }
  } else if rules.mp4 {
    // `check_pkt` reads the duration libavformat hands MP4, after its guess
    // (`guess_pkt_duration`, `mux.c` 605–633, 1102; R23, Codex R22).
    let handed = handed_duration(duration_ticks, kind, guessed);
    if i128::from(handed) > mp4.longest {
      return Err(FfmpegMuxRefusal::DurationTooLong {
        track,
        duration: match duration {
          Some(offered) if handed == duration_ticks => offered,
          _ => Timestamp::new(handed, time_base),
        },
      });
    }
    if mp4.sampled
      && let Some(last) = mp4.last
      && i128::from(dts_ticks) - last >= limit
    {
      return Err(FfmpegMuxRefusal::DtsGap { track, dts });
    }
    if mp4.sampled
      && let (Some(pts), Some(pts_ticks)) = (pts, pts_ticks)
      && i128::from(pts_ticks) - i128::from(dts_ticks) > limit
    {
      return Err(FfmpegMuxRefusal::PresentationOffset { track, pts, dts });
    }
  }
  if rules.needs_pts && pts.is_none() {
    return Err(FfmpegMuxRefusal::MissingPts { track });
  }
  // FLV's composition offset, 24 bits signed (table H).
  if let (Some(bits), Some(pts), Some(pts_ticks)) = (rules.offset_bits, pts, pts_ticks)
    && i128::from(pts_ticks) - i128::from(dts_ticks) >= 1 << (bits - 1)
  {
    return Err(FfmpegMuxRefusal::PresentationOffset { track, pts, dts });
  }
  let Some(before_zero) = rules.before_zero else {
    return Ok(());
  };
  match rules.earliest {
    Some(Earliest::Presentation(earliest)) if pts_ticks.unwrap_or(dts_ticks) < earliest => {
      Err(FfmpegMuxRefusal::BeforeZero {
        track,
        timestamp: pts.unwrap_or(dts),
      })
    }
    Some(Earliest::Presentation(earliest))
      if before_zero == BeforeZero::RefusedEither && dts_ticks < earliest =>
    {
      Err(FfmpegMuxRefusal::BeforeZero {
        track,
        timestamp: dts,
      })
    }
    Some(Earliest::Decode(earliest)) if dts_ticks < earliest => Err(FfmpegMuxRefusal::BeforeZero {
      track,
      timestamp: dts,
    }),
    _ => Ok(()),
  }
}

/// Holds a packet the face admitted to the rows of the packet-rule table
/// its track meets ([`PacketRules`]), in the table's order — `step` what
/// its track's filter does with it, `bounds` the sizes held to (table B);
/// answers what the container learns of the track from it, for the next
/// one's judgment.
fn check_packet_rules<'p>(
  state: &TrackState,
  time_base: Timebase,
  neighbours: Neighbours,
  (own, outputs, (lift, reference)): (Timed, Outputs<'_>, (i128, Option<i128>)),
  (payload, guessed): (Payload<'p>, i64),
  step: Step,
  bounds: Bounds,
) -> Result<(Learned, Choices<'p>), FfmpegMuxRefusal> {
  let owns = step.owns;
  let rules = &state.rules;
  let Timed {
    track,
    dts,
    dts_ticks,
    duration_ticks,
    ..
  } = own;
  let limit = i128::from(i32::MAX);
  // A configuration's packet: of no payload, carrying new extradata the
  // container takes as the track's configuration, of which it writes no
  // sample or block ([`PacketRules::takes_config`]).
  let config_only = rules.takes_config
    && payload.bytes.is_empty()
    && side_data(
      payload.side_data,
      AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
    )
    .is_some_and(|new| !new.is_empty() && rules.config_bytes.is_none_or(|len| new.len() == len));
  // MP4 `mov_text`: the samples MP4 writes around the cue (table C″).
  let cues = rules
    .mov_text
    .then(|| state.cues.take(dts_ticks, duration_ticks));
  // The rules of a packet's times, met by each packet the track's filter
  // puts out with it, in that packet's times ([`Emits`]): a packet the
  // filter holds meets none, its times reaching libavformat's timing and
  // the container only with what the filter puts out.
  let mut last_sample = state.sample.map(|sample| i128::from(sample.dts));
  // What the packet's outputs leave of the bounds of the sums libavformat's
  // shift moves, unmoved, and FLV's latest end of them: held until the
  // first write settles the shift (R24; [`Held::need`]).
  let mut needs: Option<i128> = None;
  let mut flv_end: Option<i128> = None;
  // Whether the output is the first the container takes of the track.
  let mut first = !state.written;
  for output in outputs.iter() {
    let opening = first;
    first = false;
    // `check_pkt` counts a packet's gap from the last sample MP4 wrote on the
    // track — not from a packet MP4 holds — and a `mov_text` cue's from the
    // empty sample where MP4 writes it first (table C″).
    let mp4 = match cues {
      Some(cue) => Mp4Times {
        last: cue.reference,
        // The empty sample after the cue lies its duration after it, and the
        // track's first sample's distance before zero (7321, 7652, 9029).
        longest: limit - 1 + i128::from(cue.next.start.unwrap_or(0)),
        sampled: true,
      },
      None => Mp4Times {
        last: last_sample,
        longest: limit,
        sampled: !config_only,
      },
    };
    check_times(rules, mp4, output, (state.kind, guessed, time_base))?;
    last_sample = Some(i128::from(output.dts_ticks));
    let max = i128::from(i64::MAX);
    let presented = output.pts_ticks.unwrap_or(output.dts_ticks);
    let latest = i128::from(presented).max(i128::from(output.dts_ticks));
    // libavformat's shift adds its move to both times in `int64_t`
    // (`handle_avoid_negative_ts`, `mux.c` 688–690), a move past `INT64_MAX`
    // answered `INT64_MIN` (`av_rescale_q_rnd`, 677–679): a sum out of
    // `int64_t` a signed overflow, undefined, refused (R24, the re-audit of
    // signed arithmetic). Each bound below a moved time is held to, a packet
    // before the first write holds with the shift as it settles
    // ([`Held::need`]).
    let moved = if lift > max {
      i128::from(i64::MIN)
    } else {
      lift
    };
    if [output.dts_ticks, presented]
      .into_iter()
      .any(|time| !(i128::from(i64::MIN)..=max).contains(&(i128::from(time) + moved)))
    {
      return Err(FfmpegMuxRefusal::TimeWraps {
        track,
        timestamp: output.pts.unwrap_or(output.dts),
      });
    }
    let mut need = latest - max;
    // A decode time the container counts in fewer bits, as it writes it:
    // moved by libavformat's shift.
    if let Some(bits) = rules.dts_field {
      let written = i128::from(output.dts_ticks) + lift;
      if !(0..1 << bits).contains(&written) {
        return Err(FfmpegMuxRefusal::TimeWraps {
          track,
          timestamp: output.dts,
        });
      }
      need = need.max(i128::from(output.dts_ticks) - ((1 << bits) - 1));
    }
    // MPEG-TS counts its clock reference of the decode time, 300 times over,
    // in `int64_t` — `first_pcr += dts * 300` from `max_delay`'s clock, and
    // `(dts - delay) * 300` (`mpegtsenc.c` 1283, 1890, 1526) — and adds the
    // delay to both times (1896–1898): `max_delay`, which this muxer leaves
    // unset, is zero (1130–1131), so that the decode time is held to
    // `i64::MAX / 300` and the presentation time to `int64_t` alone (R25,
    // Codex R24: `i64::MAX / 600` of both before, stricter).
    if rules.ts_clock {
      let dts = i128::from(output.dts_ticks);
      if dts + lift > i128::from(i64::MAX / 300) {
        return Err(FfmpegMuxRefusal::TimeWraps {
          track,
          timestamp: output.dts,
        });
      }
      need = need.max(dts - i128::from(i64::MAX / 300));
      // On the stream it writes the reference on, MPEG-TS counts the first
      // PES packet's from a reference a period before zero — `last_pcr`
      // starts at `first_pcr − pcr_period`, `first_pcr` zero then (1069,
      // 1283) — summing `pcr − last_pcr` in `int64_t` (1569–1571): the
      // first decode time held to `(i64::MAX − period) / 300`. Every later
      // one's reference lies at zero or after (1571), its sum within
      // `int64_t` (R26, Codex R25 [high]).
      if let Some(period) = rules.ts_pcr_period
        && opening
      {
        let room = (i128::from(i64::MAX) - i128::from(period)).div_euclid(300);
        if dts + lift > room {
          return Err(FfmpegMuxRefusal::TimeWraps {
            track,
            timestamp: output.dts,
          });
        }
        need = need.max(dts - room);
      }
    }
    // The end the container sums of the packet, in `int64_t` (R24, Codex
    // R23 [high]; [`EndSum`]), of the duration libavformat hands it.
    let handed = handed_duration(output.duration_ticks, state.kind, guessed);
    let too_long = || FfmpegMuxRefusal::DurationTooLong {
      track,
      duration: match output.duration {
        Some(offered) if handed == output.duration_ticks => offered,
        _ => Timestamp::new(handed, time_base),
      },
    };
    match rules.end_sum {
      // An empty audio packet, of which Matroska writes no block, meets the
      // first sum alone (R25, ruled).
      Some(EndSum::Matroska { delay, .. })
        if state.kind == TrackKind::Audio && payload.bytes.is_empty() =>
      {
        let time = i128::from(presented) + i128::from(delay);
        if time + lift > max {
          return Err(FfmpegMuxRefusal::TimeWraps {
            track,
            timestamp: output.pts.unwrap_or(output.dts),
          });
        }
        need = need.max(time - max);
      }
      Some(EndSum::Matroska {
        delay,
        by_dts,
        top,
        tag,
      }) => {
        let (at, timestamp) = if by_dts {
          (output.dts_ticks, output.dts)
        } else {
          (presented, output.pts.unwrap_or(output.dts))
        };
        let time = i128::from(at) + i128::from(delay);
        if time + lift > max || top.is_some_and(|top| time + lift >= top) {
          return Err(FfmpegMuxRefusal::TimeWraps { track, timestamp });
        }
        if let Some(top) = top {
          need = need.max(time - (top - 1));
        }
        let end = time + i128::from(handed.max(0));
        if end + lift > max {
          return Err(too_long());
        }
        need = need.max(end - max);
        // The track's latest end, as its trailer's DURATION tag counts it
        // in seconds cast to `int` (R27, Codex R26 [high];
        // [`matroska_tag_room`]): refused by the time where the time alone
        // passes it, else by the duration.
        if end + lift > tag {
          return Err(if time + lift > tag {
            FfmpegMuxRefusal::TimeWraps { track, timestamp }
          } else {
            too_long()
          });
        }
        need = need.max(end - tag);
      }
      Some(EndSum::Flv) => {
        // The presentation time and the delay, within FLV's bits; then the
        // duration. Before the first write, the delay as the head of what
        // libavformat holds makes it ([`ShiftNow::flv_end`]).
        let end = i128::from(presented) + i128::from(handed);
        if reference.is_some_and(|reference| end + lift - reference > max) {
          return Err(too_long());
        }
        flv_end = flv_end.max(Some(end));
      }
      _ => {}
    }
    // libavformat's interleaving's delay, each stream's last decode time
    // less the head's in microseconds (`mux.c` 978–994): a bound, ruled
    // (R25), of two streams it interleaves or more — a decode time outside
    // ±2^62 microseconds refused.
    if rules.interleaves
      && !(-(1_i128 << 62) + 1..1 << 62).contains(&micros(output.dts_ticks, time_base))
    {
      return Err(FfmpegMuxRefusal::TimeWraps {
        track,
        timestamp: output.dts,
      });
    }
    needs = needs.max(Some(need));
  }
  // A cue before the end MP4 marks the last one with, which MP4 takes as
  // it is — the last cue shortened to it — unless another track's packet
  // can make MP4 mark that end first, moving the cue; and a first cue before
  // zero, which MP4 writes and its reader drops (table C″).
  if let Some(cue) = cues
    && cue.early
    && (state.cues.start.is_none() || !neighbours.leave(state.cues.end, time_base))
  {
    return Err(FfmpegMuxRefusal::CueOrder { track, pts: dts });
  }
  let refused = |rule| Err(FfmpegMuxRefusal::Payload { track, rule });
  if rules.no_empty && payload.bytes.is_empty() && !config_only {
    return refused(PayloadRule::Empty);
  }
  // MPEG-TS's packets (`mpegts_write_packet_internal`, `mpegtsenc.c`
  // 1869–2240).
  let mut ts_framing = None;
  match rules.ts {
    Some(TsRules::StartCodes { .. }) => {
      if !ts_annexb_filter(step, state) && (payload.bytes.len() < 5 || !annex_b(payload.bytes)) {
        return refused(PayloadRule::StartCode);
      }
    }
    Some(TsRules::Aac { .. } | TsRules::Opus { .. }) if payload.bytes.len() < 2 => {
      return refused(PayloadRule::TooShort);
    }
    Some(TsRules::Aac { configured, fields }) if !ts_adts(payload.bytes) => {
      let Some(fields) = fields.filter(|_| configured) else {
        return refused(PayloadRule::AdtsFrame);
      };
      // The frame: the header, the program config element before the
      // first, the packet (R20, r3) — framed here, on the stack.
      let pce: &[u8] = if state.ts_pce_pending {
        &state.ts_pce
      } else {
        &[]
      };
      let frame = ADTS_HEADER_BYTES + pce.len() + payload.bytes.len();
      if frame > ADTS_FRAME_BYTES_MAX {
        return refused(PayloadRule::AdtsFrameLength);
      }
      ts_framing = Some(AdtsFraming::of(fields, frame, pce));
    }
    _ => {}
  }
  // MPEG-TS's sums of a PES payload in an `int` (R20, r2: a length that
  // wraps is refused, under a budget the caller raises; [`TsPes`]): the
  // bytes it writes of the packet — an H.264, HEVC or VVC picture behind a
  // delimiter and the configuration ([`ts_prefixed_bytes`]), Opus behind
  // its control header ([`opus_control_bytes`]), raw AAC behind its ADTS
  // header — each summed in an `int` (`mpegtsenc.c` 1855, 1958, 2095);
  // an audio track's payload held from its last packet, summed beside
  // them before it is written (2205); and the PES packet's length, of
  // them, its header's PTS and DTS, and three bytes (1669). Where a filter
  // converts the track's packets its configuration is length-prefixed —
  // none added — and its output within `INT_MAX` by the filter's own
  // count, its delimiter's and header's 20 bytes more within it, not
  // judged here (`h264_mp4toannexb.c` 420–424; `hevc_mp4toannexb.c`
  // 199–206; `vvc_mp4toannexb.c` 287–294).
  let (mut ts_held, mut ts_trim) = (None, None);
  if let Some(pes) = rules.ts_pes {
    let (written, trim) = match rules.ts {
      Some(TsRules::StartCodes { video, extradd }) => {
        let passed = extradd > 0 || !ts_annexb_filter(step, state);
        (
          passed.then(|| ts_prefixed_bytes(video, payload.bytes, payload.key, extradd)),
          None,
        )
      }
      Some(TsRules::Opus { rate, .. }) => {
        let end = opus_ts_end_trim(
          side_data(
            payload.side_data,
            AVPacketSideDataType::AV_PKT_DATA_SKIP_SAMPLES,
          ),
          rate,
        );
        let (written, trim) = opus_control_bytes(payload.bytes, state.ts_trim, end);
        (Some(written), Some(trim))
      }
      // Raw AAC, framed here (R20, r3).
      Some(TsRules::Aac { .. }) if ts_framing.is_some() => (
        ts_framing.map(|framing| (framing.len + payload.bytes.len()) as u64),
        None,
      ),
      _ => (Some(payload.bytes.len() as u64), None),
    };
    if let Some(written) = written {
      let limit = bounds.pes;
      // The PES header's PTS and DTS, as libavformat hands them: a missing
      // presentation time made the decode time where the stream delays not
      // (`mux.c` 531–532; `mpegtsenc.c` 1634–1641).
      let header = match own.pts_ticks.or((!pes.delayed).then_some(own.dts_ticks)) {
        None => 0,
        Some(pts) if pts != own.dts_ticks => 10,
        Some(_) => 5,
      };
      let held = if pes.audio { state.ts_held } else { 0 };
      let alone = !pes.audio || written > TS_PES_PAYLOAD_BYTES;
      if written > limit
        || (held > 0 && held + written > limit)
        || (alone && written + header + 3 > limit)
      {
        return refused(PayloadRule::PesSize);
      }
      if pes.audio {
        ts_held = Some(if alone { 0 } else { written });
      }
    }
    ts_trim = trim;
  }
  // AAC's filter converts the packet where it is inserted — at the track's
  // first packet, or at this one.
  let converted = matches!(state.filter, Filter::Adts { .. })
    || step.inserted == Some(AutomaticFilter::AacAdtsToAsc);
  if rules.raw_aac && adts_header(payload.bytes) && !converted {
    return refused(PayloadRule::AdtsHeader);
  }
  // ADTS (`adts_write_packet`, `adtsenc.c` 154–190): a track that states
  // no configuration takes the first packet's new extradata as one, which
  // the writer parses and refuses as it refuses a stated one (165–179);
  // with one, each packet is written behind a header of its own, the
  // program config element before the first, the frame's length within
  // the header's 13 bits ([`PayloadRule::AdtsFrameLength`]); without, as
  // it is — so it must be an ADTS frame already.
  let adts = match state.adts {
    Some(mirror) => {
      let mut next = mirror;
      if !mirror.configured
        && let Some(new) = side_data(
          payload.side_data,
          AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
        )
        .filter(|new| !new.is_empty())
      {
        let Some(config) = adts_configuration(new) else {
          return refused(PayloadRule::NewExtradata);
        };
        next = AdtsMirror {
          configured: true,
          pce: config.pce,
        };
      }
      if next.configured {
        if adts_header(payload.bytes) {
          return refused(PayloadRule::AdtsHeader);
        }
        if ADTS_HEADER_BYTES + payload.bytes.len() + next.pce > ADTS_FRAME_BYTES_MAX {
          return refused(PayloadRule::AdtsFrameLength);
        }
        next.pce = 0;
      } else if !adts_header(payload.bytes) {
        return refused(PayloadRule::AdtsFrame);
      }
      Some(next)
    }
    None => None,
  };
  // A raw stream (table H): H.264 or HEVC not opening on a start code that
  // no filter converts — the filter inserted at this packet or before —
  // is written length-prefixed into an Annex B stream; and the stream's
  // first packet must carry the configuration the track states, which the
  // muxer does not write, but where that filter writes the parameter sets
  // (`ff_raw_write_packet`, `rawenc.c` 31–35).
  let annexb_filter = [step.inserted, state.filter.named()]
    .into_iter()
    .any(|filter| {
      matches!(
        filter,
        Some(AutomaticFilter::H264Mp4ToAnnexB | AutomaticFilter::HevcMp4ToAnnexB)
      )
    });
  if rules.start_codes && !annexb_filter && !annex_b(payload.bytes) {
    return refused(PayloadRule::StartCode);
  }
  if let Some(codec) = rules.in_band
    && !state.written
    && !annexb_filter
    && !in_band_configuration(codec, payload.bytes)
  {
    return refused(PayloadRule::InBandConfiguration);
  }
  // FLV under `extract_extradata`, on a track of no configuration: the
  // configuration the filter makes of each packet replaces the packet's own
  // new extradata (`av_packet_add_side_data`, `libavcodec/packet.c`
  // 197–212), and FLV writes it through its codec's configuration writer,
  // ignoring the answer (`flvenc.c` 886–899, 1250–1263). A packet the
  // filter refuses, libavformat drops (`mux.c` 1132–1140): AV1's whose OBUs
  // do not parse (`ff_av1_packet_split`, `av1_parse.c` 56–97), H.264's,
  // HEVC's or VVC's of no unit it splits off (`ff_h2645_packet_split`;
  // R9: ruling 4c; R10, Codex R9 [high]). One whose split asks libavutil
  // for more than it allocates, libavformat returns the failure of: refused
  // by its name (R20, part 2b-i).
  let flv_made = match rules.flv_tag {
    Some(tag) if tag.extracts && tag.codec == CodecId::AV1 => {
      if let Err(rule) = av1_split(payload.bytes, bounds.obus) {
        return refused(rule);
      }
      av1_extracted_written(payload.bytes).map(|whole| {
        let (record, made) = av1_extracted_made(payload.bytes);
        FlvMade::Sequences {
          whole,
          record,
          made,
        }
      })
    }
    Some(tag) if tag.extracts => match h26x_units(tag.codec) {
      Some(units) => match records::h2645_extracted(
        units,
        payload.bytes,
        records::SplitLimits {
          slots: bounds.units,
          positions: bounds.positions,
          ..records::SplitLimits::SMALL_PADDING
        },
      ) {
        Ok(made) => made.map(FlvMade::Sets),
        Err(records::SplitError::Units) => return refused(PayloadRule::NalUnits),
        Err(records::SplitError::Allocation) => return refused(PayloadRule::SplitSize),
      },
      None => None,
    },
    _ => None,
  };
  if let (Some(made), Some(writer)) = (flv_made, rules.writer)
    && !match made {
      FlvMade::Sets(sets) => writer
        .writes_config(records::Config::Extracted(sets))
        .whole(),
      FlvMade::Sequences { whole, .. } => whole,
    }
  {
    return refused(PayloadRule::NewExtradata);
  }
  // FLV writes the configuration `extract_extradata` makes of an AV1 unit
  // as a new sequence header before it judges the packet's own tag, its
  // size in the tag's 24 bits, cut past them (`flvenc.c` 1250–1263,
  // 807–914, 1346): judged as S6 judges the stream's at open (R20, part
  // 2b-i, item 4; S14). The track's configuration is never one this
  // refuses, so FLV writes each it is judged of as new. H.264's and HEVC's
  // reach the bound only past their packet's own tag, refused below
  // ([`PayloadRule::TagSize`]); VVC's never (S14's arithmetic).
  if let (Some(tag), Some(FlvMade::Sequences { record, .. })) = (rules.flv_tag, flv_made)
    && tag.sequence + record > bounds.sequence
  {
    return refused(PayloadRule::NewExtradata);
  }
  // MP4's VP9 of no configuration: the first sample MP4 writes — the
  // packet, or the superframe its filter makes of it — is its
  // configuration, which its `vpcC` reads (`movenc.c` 7024–7041).
  if rules.sample_configures
    && !state.written
    && step.emits.own
    && let (Some(Writer::Vpcc { format, profile }), Some(largest)) = (rules.writer, step.largest)
  {
    let side: u64 = payload
      .side_data
      .iter()
      .map(|entry| entry.data().len() as u64)
      .sum();
    let sample = usize::try_from(largest - side).unwrap_or(usize::MAX);
    if !records::vpcc(sample, format, profile).whole() {
      return refused(PayloadRule::NewExtradata);
    }
  }
  // FLV: the tag's data in its 24 bits — the packet as FLV writes it, its
  // flags before it (`flvenc.c` 1229–1252, 1314–1330, 1346–1352) — rewritten
  // as the configuration as of the packet reads, its new extradata taken
  // first (1250–1263): `extract_extradata`'s where it makes one, which
  // replaces the packet's own (`av_packet_add_side_data`,
  // `libavcodec/packet.c` 197–212), else the packet's.
  let flv_rewrites = rules.flv_tag.map(|tag| {
    if let Some(made) = flv_made {
      // The configuration opens on a start code, or on a sequence header's
      // OBU, whatever FLV's AV1 makes of it.
      return flv_rewrites_first(
        tag.codec,
        Some(match made {
          FlvMade::Sets(_) => 0,
          FlvMade::Sequences { .. } => AV1_OBU_SEQUENCE_HEADER << 3,
        }),
      );
    }
    match side_data(
      payload.side_data,
      AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
    ) {
      Some(new) if !new.is_empty() => flv_rewrites(tag.codec, new),
      _ => state.flv_rewrites,
    }
  });
  let mut flv_frame = None;
  // FLV: the packet's bytes rewritten, where its configuration has them so.
  let mut flv_rewritten = None;
  if let (Some(tag), Some(rewrites)) = (rules.flv_tag, flv_rewrites) {
    let bytes = if rewrites {
      nal_rewritten_bytes(payload.bytes)
    } else {
      payload.bytes.len() as u64
    };
    flv_rewritten = rewrites.then_some(bytes);
    let composition = tag.composition && own.pts_ticks.is_some_and(|pts| pts != own.dts_ticks);
    if bytes + tag.flags + if composition { 3 } else { 0 } >= 1 << 24 {
      return refused(PayloadRule::TagSize);
    }
    // The tag's data size as FLV writes it, the write audit's (A26): the
    // packet as its filter puts it out — AAC's frame past its ADTS header —
    // rewritten as length prefixes where the configuration says, its flags
    // and its composition time before it (`flvenc.c` 1229–1252, 1314–1330,
    // 1346–1352).
    let written = if rewrites {
      bytes
    } else {
      step.out.unwrap_or(bytes)
    };
    flv_frame = Some(written + tag.flags + if composition { 3 } else { 0 });
  }
  // FLV: the configuration reaching it with the packet, which it writes a
  // sequence header of where it differs from its current one in size or
  // bytes (`flvenc.c` 1250–1264; R12) — of AAC, H.264, HEVC, VVC, AV1, VP9,
  // Opus and FLAC: the one AAC's filter makes of the first frame it
  // converts, else the one `extract_extradata` makes, else the packet's own
  // new extradata — each replacing the packet's own (`libavcodec/packet.c`
  // 197–212). Its fold made in place ([`config_fold`]).
  let flv_config = rules
    .flv_tag
    .filter(|tag| FLV_NEW_EXTRADATA.contains(&tag.codec))
    .and_then(|tag| {
      if first_conversion(state.filter, payload.bytes) {
        let mut made = [0_u8; 2 + MAX_PCE_SIZE];
        let len = made_configuration_into(payload.bytes, &mut made)?;
        let made = &made[..len];
        return Some((
          len as u64,
          config_fold(CONFIG_SEED, made),
          flv_record(None, tag.codec, made),
          false,
        ));
      }
      let trusted = |config| {
        rules
          .writer
          .is_some_and(|writer| records::rests_on_trust_of(writer, config))
      };
      match flv_made {
        Some(FlvMade::Sets(sets)) => {
          let (len, fold) = sets.made();
          let record = match tag.codec {
            codec if codec == CodecId::H264 => {
              records::avcc_written_len_of(records::Config::Extracted(sets))
            }
            codec if codec == CodecId::HEVC => {
              records::hvcc_written_len_of(records::Config::Extracted(sets))
            }
            // VVC's record, of a configuration of an SPS: not empty.
            _ => 1,
          };
          Some((len, fold, record, trusted(records::Config::Extracted(sets))))
        }
        Some(FlvMade::Sequences { made, record, .. }) => Some((made.0, made.1, record, false)),
        None if owns => side_data(
          payload.side_data,
          AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
        )
        .filter(|new| !new.is_empty())
        .map(|new| {
          // As libavformat holds it: the record this muxer makes of it,
          // where it makes one (#94).
          let (len, fold) = record_identity(rules.own, tag.codec, new);
          (
            len,
            fold,
            flv_record(rules.own, tag.codec, new),
            trusted(records::Config::Bytes(new)),
          )
        }),
        None => None,
      }
    });
  // Matroska and WebM AV1 of no configuration: the first packet's new
  // extradata, which Matroska writes as the track's CodecPrivate, every
  // later one ignored (`mkv_check_new_extra_data`, `matroskaenc.c`
  // 3098–3108; A4) — an `av1C` of the room's, judged above.
  let mkv_private =
    (owns && rules.new_extradata == ExtradataRule::MatroskaAv1 && !state.configured)
      .then(|| {
        side_data(
          payload.side_data,
          AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
        )
      })
      .flatten()
      .filter(|new| !new.is_empty())
      .map(|new| MkvPrivate::Length(av1c_written_len(new, true) as u64));
  // FLV AAC with no configuration, and the tracks MP4 and Matroska take
  // their first packet's configuration for: the first packet must bring
  // one — an ADTS header the filter it inserts makes one of, or new
  // extradata.
  if rules.configuration_absent
    && !state.written
    && !state.configured
    && step.inserted != Some(AutomaticFilter::AacAdtsToAsc)
    && side_data(
      payload.side_data,
      AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
    )
    .is_none_or(<[u8]>::is_empty)
  {
    return refused(PayloadRule::ConfigurationAbsent);
  }
  // The MOV family's constant-size audio, PCM: the packet's samples, as MP4
  // counts them by its bytes (`ff_mov_write_packet`, `movenc.c` 7002–7005,
  // 7372) — their sum within the `int` its sample-size table counts them
  // in (`mov_write_stsz_tag`, 228–241; [`PayloadRule::SampleCount`]) — and
  // the packet's place on the timeline the sample table keeps, one tick a
  // sample from the track's first packet's decode time (3241–3256)
  // ([`Mp4Place`]). A configuration's packet writes no sample.
  let mp4_place = match rules.mp4_constant {
    Some(size) if !config_only => {
      let samples = (payload.bytes.len() as u64).checked_div(size).unwrap_or(1);
      let counted = state.mp4_samples.saturating_add(samples);
      if counted > bounds.samples {
        return refused(PayloadRule::SampleCount);
      }
      let dts = i128::from(dts_ticks) + lift;
      let place = state.mp4_place.unwrap_or(dts);
      Some(Mp4Place {
        next: place + i128::from(samples),
        samples: counted,
        moved: dts != place,
        durations: duration_ticks > 0 && i128::from(duration_ticks) != i128::from(samples),
      })
    }
    _ => None,
  };
  // The MOV family's APV: each frame's information MP4's parse of the
  // packet records into `apvC`, a type's 256th past its 8-bit count
  // (`ff_isom_parse_apvc`, `apv.c` 253–318; [`PayloadRule::ApvFrameInfo`]).
  let apv = rules.apv && !config_only && {
    for (index, (kind, _)) in apv_added(&state.apv, payload.bytes).enumerate() {
      let recorded = state
        .apv
        .iter()
        .find(|(entry, _)| *entry == kind)
        .map_or(0, |(_, infos)| infos.len());
      let added = apv_added(&state.apv, payload.bytes)
        .take(index)
        .filter(|&(entry, _)| entry == kind)
        .count();
      if recorded + added >= usize::from(u8::MAX) {
        return refused(PayloadRule::ApvFrameInfo);
      }
    }
    apv_added(&state.apv, payload.bytes).next().is_some()
  };
  // WAV: the file's size, less eight, its data's pad byte among it, within
  // the 32 bits its RIFF header counts (`wav_write_trailer`, `wavenc.c`
  // 425–441).
  if let Some(limit) = rules.file_bytes {
    let bytes = state.bytes + payload.bytes.len() as u64;
    if bytes + (bytes & 1) > limit {
      return refused(PayloadRule::FileSize);
    }
  }
  // WAV's fact chunk: the presentation span, its earliest to its latest
  // time, with the last packet's duration as libavformat hands it — a
  // missing one its guess (`mux.c` 605–633) — in samples, WAV's stream
  // counting its sample rate (`wav_write_packet`, `wavenc.c` 409–420;
  // 448–462). The span alone, which only grows, refused at the packet that
  // takes it past the count — the duration added, whatever it is, the
  // count passes it or that duration is past the `int` WAV keeps it in,
  // and either is cut. The duration — WAV keeps the last packet's, each
  // replacing the one before (82, 412) — and the count with it, judged at
  // `finish` ([`CarrierMuxer::fact_chunks_refused`]; R22, the census of
  // exactness: judged at each packet as though it were the last, a
  // duration a later packet replaced was refused).
  let (presented, wav_last) = match rules.fact_samples {
    Some(fact) => {
      let pts = i128::from(own.pts_ticks.unwrap_or(dts_ticks)) + lift;
      // Of each muxer's own start (R29, Codex R28 [high]; [`FactChunk`]).
      let (earliest, latest) = state.presented.unwrap_or(fact.start());
      let (earliest, latest) = (earliest.min(pts), latest.max(pts));
      if !fact.holds(latest - earliest) {
        return refused(PayloadRule::FileSize);
      }
      let handed = i128::from(if duration_ticks > 0 {
        duration_ticks
      } else {
        guessed
      });
      (Some((earliest, latest)), Some((handed, own.duration)))
    }
    None => (None, None),
  };
  if let Some(frame) = rules.frame_bytes
    && !payload.bytes.len().is_multiple_of(frame as usize)
  {
    return refused(PayloadRule::PartialSample);
  }
  if rules.obus && !config_only && !obus_parse(payload.bytes) {
    return refused(PayloadRule::Obus);
  }
  if rules.wavpack && !wavpack_parse(payload.bytes) {
    return refused(PayloadRule::WavPackBlocks);
  }
  // MP4's AC-3 handling, which runs before the skip samples are read
  // (`movenc.c` 7175–7181, 7311–7320): the duration MP4 is handed, and what
  // it does with the packet — a sample of its own, held, or the joined
  // sample it completes.
  let ac3 = match rules.ac3 {
    Some(ac3_rules) => {
      let duration = ac3_rules.handed(duration_ticks);
      let packet = Ac3Packet {
        bytes: payload.bytes,
        dts: dts_ticks,
        duration,
        offered: (duration_ticks > 0).then_some(duration_ticks),
        skip_end: skip_end(payload.side_data),
        cts: own.pts_ticks.map_or(0, |pts| pts - dts_ticks),
        discard: payload.flags.contains(PacketFlags::DISCARD),
      };
      match ac3_packet(state.ac3, ac3_rules.eac3, packet, bounds.packet) {
        Ok((learned, ac3_step)) => Some((learned, ac3_step, duration)),
        Err(rule) => return refused(rule),
      }
    }
    None => None,
  };
  if let Some(skip) = rules.skip_samples.filter(|_| !config_only) {
    let below = match ac3 {
      // A joined sample carries its first packet's skip samples, judged at
      // the packet that completes it against that packet's own duration
      // (6940, 7311–7320); a packet MP4 holds meets no such check.
      Some((_, Ac3Step::Opens | Ac3Step::Joins, _)) => false,
      Some((_, Ac3Step::Completes(run), duration)) => run
        .skip_end
        .is_some_and(|end| end_below_nothing(end, duration, skip, time_base)),
      Some((_, Ac3Step::Alone, duration)) => {
        skips_below_nothing(payload.side_data, duration, skip, time_base)
      }
      // The duration libavformat hands MP4, its guess for a packet of none
      // (R23, Codex R22's class).
      None => skips_below_nothing(
        payload.side_data,
        handed_duration(duration_ticks, state.kind, guessed),
        skip,
        time_base,
      ),
    };
    if below {
      return refused(PayloadRule::SkipSamples);
    }
  }
  if let Some(len) = rules.streaminfo_len
    && side_data(
      payload.side_data,
      AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
    )
    .is_some_and(|new| !new.is_empty() && new.len() != len)
  {
    return refused(PayloadRule::FlacStreamInfo);
  }
  // The record this muxer's write makes of the packet's new extradata,
  // where the track's records are its own (#94); and whether the packet
  // brings such a track a configuration, and one no record is made of
  // ([`TrackState::unconverted`]).
  let mut record = None;
  let mut brought = None;
  if owns
    && let Some(new) = side_data(
      payload.side_data,
      AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
    )
    .filter(|new| !new.is_empty())
  {
    // AAC's filter replaces the first frame's with the configuration it
    // makes (`aac_adtstoasc.c` 98–103).
    let replaced = first_conversion(state.filter, payload.bytes);
    let taken = match rules.new_extradata {
      ExtradataRule::Any => true,
      ExtradataRule::OpusHead => opus_head_written(new),
      // FLV's, unless `extract_extradata` replaces it with its own, judged
      // above. Of a track whose records are this muxer's, the record made
      // of it below, which the writer is handed ([`handed_writes`]).
      ExtradataRule::Writer { writer, form } => {
        let own = rules
          .own
          .filter(|own| own.converts_new && (rules.mp4 || flv_rewrites == Some(true)));
        form.is_none_or(|(codec, annex_b)| length_prefixed(Family::Mp4, codec, new) == annex_b)
          && (flv_made.is_some() || handed_writes(own, writer, new).whole())
      }
      ExtradataRule::Refused => false,
      ExtradataRule::AudioSpecificConfig {
        reserved,
        output_reserved,
      } => {
        output_reserved
          && (replaced || (new.len() <= reserved && audio_specific_config_parses(new)))
      }
      ExtradataRule::MatroskaAv1 => {
        state.configured || (av1c_written(new) && av1c_written_len(new, true) <= MATROSKA_AV1_ROOM)
      }
    };
    if !taken {
      return refused(PayloadRule::NewExtradata);
    }
    // A track whose records are this muxer's (#94): an Annex B
    // configuration that reaches a writer of the container's — MP4's every
    // one, of the track's form; FLV's that it would rewrite the packets by
    // — is made a record of at the packet's write, so that libavformat
    // holds no Annex B configuration of the track. Two are left as they
    // are, each taken by the writer's mirror above: HEVC's of a layer above
    // the base, whose record libavformat's writer makes; and H.264's that
    // is neither a record nor Annex B, which it writes as it is (`avc.c`
    // 43–48). libavformat rewrites the packets while one is in use, as it
    // did ([`TrackState::unconverted`]). Any other no record is made of is
    // refused by name.
    if let Some(own) = rules.own.filter(|own| own.converts_new) {
      if rules.mp4 || flv_rewrites == Some(true) {
        match own.form.record(new) {
          Ok(made) => {
            record = Some((own.form, made.len()));
            brought = Some(false);
          }
          Err(RecordError::UpperLayer(_) | RecordError::NotAnnexB) => brought = Some(true),
          Err(_) => return refused(PayloadRule::NewExtradata),
        }
      } else {
        // FLV's of a record: as it is, and no packet rewritten by it.
        brought = Some(false);
      }
    }
  }
  // Matroska rewrites an AAC track's configuration with the one AAC's
  // filter makes of the first frame it converts, within the space its
  // header reserved — the configuration's own length, or `MAX_PCE_SIZE`
  // where there was none — and refuses one past it after taking the packet
  // (`mkv_check_new_extra_data`, `matroskaenc.c` 3065–3082;
  // `mkv_update_codecprivate`, 1334–1365); and its sampling frequencies
  // with it, over an output one its header reserved only where the stated
  // configuration has an extension sample rate ([`aac_output_rate_reserved`]).
  if let ExtradataRule::AudioSpecificConfig {
    reserved,
    output_reserved,
  } = rules.new_extradata
    && first_conversion(state.filter, payload.bytes)
    && made_configuration(payload.bytes).is_some_and(|made| made > reserved || !output_reserved)
  {
    return refused(PayloadRule::NewExtradata);
  }
  // The MOV family's sample descriptions (R13, Codex R12 1; R14, Codex
  // R13 1 and 2): what reaches movenc of the packet's configuration — the
  // one AAC's filter makes of the first frame it converts, which replaces
  // the packet's own, else the packet's own new extradata, where it reaches
  // the container — taken as movenc takes it ([`Descriptions`]), judged on
  // borrowed bytes, nothing allocated before its refusals.
  let (descriptions, holds_first, stsd, described) = if rules.mp4
    && rules.ttml_document.is_none()
    && state.descriptions.current < state.descriptions.entries.len()
  {
    let codec = state.sides.codec;
    let entries = &state.descriptions.entries;
    let current = state.descriptions.current;
    let configuration: Option<Reaching<'p>> = if first_conversion(state.filter, payload.bytes) {
      let mut made = [0_u8; 2 + MAX_PCE_SIZE];
      made_configuration_into(payload.bytes, &mut made)
        .map(|len| Reaching::Made { bytes: made, len })
    } else if owns {
      side_data(
        payload.side_data,
        AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
      )
      .filter(|new| !new.is_empty())
      .map(Reaching::Side)
    } else {
      None
    };
    let reaching = configuration.as_ref().map(Reaching::bytes);
    let writes = !config_only && !outputs.is_empty();
    let empty = |entry: &Option<Vec<u8>>| entry.as_ref().is_some_and(Vec::is_empty);
    // `mov_write_single_packet`: MPEG-4 ALS's, AAC's, AV1's and FLAC's
    // configuration rewritten in place, by a configuration's packet or by a
    // packet's where the description holds none (7412–7429).
    let overwrite = reaching.filter(|_| {
      [MP4ALS, CodecId::AAC, CodecId::AV1, CodecId::FLAC].contains(&codec)
        && (config_only || empty(&entries[current]))
    });
    // `ff_mov_write_packet`: the first sample as the configuration of a
    // codec of none (7024–7041) — VP9's alone, the others refused at open
    // ([`MuxOpenError::ConfigurationMissing`]) — the superframe its filter
    // makes of the frames it held, where it held any.
    let first_frame = empty(&entries[0])
      && [
        CodecId::DNXHD,
        CodecId::H264,
        CodecId::HEVC,
        CodecId::VVC,
        CodecId::VP9,
        CodecId::EVC,
        CodecId::LCEVC,
        CodecId::TRUEHD,
      ]
      .contains(&codec);
    let capture = writes && first_frame;
    let first_is = |other: &[u8]| {
      if state.first_held.is_empty() {
        payload.bytes == other
      } else {
        superframe_matches(&state.first_held, payload.bytes, other)
      }
    };
    // Each description as the packet leaves it before the search, compared
    // on borrowed bytes.
    let holds = |index: usize, new: &[u8]| match (index == current, index == 0) {
      (true, _) if overwrite.is_some() => overwrite == Some(new),
      (_, true) if capture => first_is(new),
      // A track whose records are this muxer's (#94): movenc holds the
      // records, and finds a configuration by its record's bytes.
      _ => entries[index]
        .as_deref()
        .is_some_and(|held| held == new || rules.own.is_some_and(|own| own.form.same(held, new))),
    };
    // The description of the packet's configuration: one the track holds,
    // byte for byte, from the first, else a new one (7044–7074).
    let found = match reaching {
      Some(new) if writes => Some((0..entries.len()).find(|&index| holds(index, new))),
      _ => None,
    };
    let append = matches!(found, Some(None));
    let overwritten = overwrite.is_some_and(|new| entries[current].as_deref() != Some(new));
    if append && entries.len() >= MOV_DESCRIPTIONS_MAX {
      return refused(PayloadRule::SampleDescriptions);
    }
    let choice = DescriptionChoice {
      first: capture.then_some(payload.bytes),
      reaching: configuration,
      overwrite: overwritten,
      append,
      current: match found {
        Some(Some(index)) => index,
        Some(None) => entries.len(),
        None => current,
      },
    };
    let holds_first =
      first_frame && codec == CodecId::VP9 && !writes && !config_only && !payload.bytes.is_empty();
    let changes =
      choice.first.is_some() || choice.overwrite || choice.append || choice.current != current;
    // The `stsd`'s bound after it, the exact sum of its descriptions' as
    // the packet leaves them (R15, Codex R14 4): a description rewritten in
    // place counted at its new bytes instead of its old, the first made of
    // the first sample instead of none, and a new one beside them — each
    // by its length, nothing made.
    let stsd = state.moov.filter(|_| changes).map(|shape| {
      let old = |index: usize| moov_entry(shape, entries[index].as_ref().map_or(0, Vec::len));
      let reached = reaching.map_or(0, <[u8]>::len);
      let mut sum = state.stsd;
      if choice.first.is_some() {
        let first = if state.first_held.is_empty() {
          payload.bytes.len()
        } else {
          superframe_len(&state.first_held, payload.bytes)
        };
        sum = sum - old(0) + moov_entry(shape, first);
      }
      if choice.overwrite {
        sum = sum - old(current) + moov_entry(shape, reached);
      }
      if choice.append {
        sum += moov_entry(shape, reached);
      }
      sum
    });
    (
      changes.then_some(choice),
      holds_first,
      stsd,
      found.is_some(),
    )
  } else {
    (None, false, None, false)
  };
  // The configuration in use after the packet, of a track whose records
  // are this muxer's: the one the packet brings, where the container takes
  // it — FLV's every one (`flvenc.c` 1250–1264), the MOV family's with a
  // packet it writes a sample of (`movenc.c` 7046–7074) — and whether it
  // is one no record was made of.
  let unconverted = brought.filter(|_| rules.flv_tag.is_some() || described);
  let converts = !unconverted.unwrap_or(state.unconverted);
  if rules.prores && !prores_atom(payload.bytes) {
    return refused(PayloadRule::ProResAtom);
  }
  if rules.webvtt && !webvtt_cue(payload.bytes, payload.side_data) {
    return refused(PayloadRule::WebVttCue);
  }
  // The side data the container's writer casts to libavutil's structs, on
  // a packet whose side data reaches it.
  if let Some(sizes) = rules.hdr_metadata
    && owns
  {
    for entry in payload.side_data {
      if let Some(rule) = hdr_metadata_rule(entry, sizes) {
        return refused(rule);
      }
    }
  }
  // The sizes the container's arithmetic holds the packet to, as written.
  // A packet rewritten from Annex B, each unit behind a 4-byte length,
  // counted exactly (R22, the census of exactness): MP4's H.264, LCEVC, VVC
  // and HEVC under `hev1`, and Matroska's, written as the rewriter goes,
  // its bytes summed in an `int` (`nal_parse_units`, `nal.c` 74–111;
  // `movenc.c` 7087–7158; `mkv_reformat_h2645`, `matroskaenc.c` 2793–2808);
  // MP4's HEVC under `hvc1` rewritten into a dynamic buffer first, its
  // parameter sets dropped as it is walked (`ff_hevc_annexb2mp4`,
  // `hevc.c` 1203–1250) — cut where the buffer's cut takes a unit the walk
  // keeps ([`records::rewrite_cut_keeps`]).
  let len = payload.bytes.len() as u64;
  let filtered = matches!(
    rules.sample,
    SampleRule::AnnexB {
      parameter_sets_dropped: true
    }
  );
  let written = if rules.length_prefixed {
    if filtered {
      if records::rewrite_cut_keeps(payload.bytes, bounds.rewrite, |_, _, [first, _]| {
        !matches!((first >> 1) & 0x3F, 32..=34)
      }) {
        return refused(PayloadRule::RewrittenSize);
      }
      hevc_units_kept_bytes(payload.bytes)
    } else {
      let rewritten = nal_rewritten_bytes(payload.bytes);
      if rewritten > bounds.sum {
        return refused(PayloadRule::RewrittenSize);
      }
      rewritten
    }
  } else {
    len
  };
  // A track whose records are this muxer's (#94), under a configuration it
  // made the record of: the rewrite is its write's, of the size counted
  // here. MP4 drops a packet of no bytes before it makes a sample of it
  // (`movenc.c` 7433–7443), where its own rewrite, made after, wrote a
  // sample of none: a packet of bytes whose rewrite is none is refused by
  // name.
  let mut rewrite = None;
  if rules.own.is_some() && converts {
    if rules.length_prefixed {
      if rules.mp4 && written == 0 && len > 0 {
        return refused(PayloadRule::NoUnit);
      }
      rewrite = Some(Rewriting {
        kept: if filtered {
          nal::Kept::HevcSample
        } else {
          nal::Kept::All
        },
        len: written,
      });
    } else if let Some(len) = flv_rewritten {
      rewrite = Some(Rewriting {
        kept: nal::Kept::All,
        len,
      });
    }
  }
  // AVIF writes the track's samples into a dynamic buffer, counted from the
  // first — AV1's OBUs filtered, never longer
  // (`ff_av1_filter_obus`).
  if rules.buffered && state.buffered + written > bounds.fragment {
    return refused(PayloadRule::FragmentSize);
  }
  if rules.matroska_block && !config_only {
    // Every block the container writes of the packet — the packet as
    // written, or each packet the track's filter puts out with it — and
    // what the filter holds, at the least it can come to (table B).
    let blocks = match state.filter {
      Filter::None => {
        let side: u64 = payload
          .side_data
          .iter()
          .map(|entry| entry.data().len() as u64)
          .sum();
        [Some(written + side), None]
      }
      _ => [step.largest, step.held],
    };
    if blocks
      .into_iter()
      .flatten()
      .any(|block| block > bounds.block)
    {
      return refused(PayloadRule::ClusterSize);
    }
  }
  // MP4's joined TTML: the paragraph's exact bytes, and its end. The
  // document, of its exact bytes (R22's mirror; R24, Codex R23 3a — of an
  // upper bound of each paragraph before R24), is one packet the trailer
  // makes, past the largest packet failing it (`av_packet_from_data`,
  // `movenc_ttml.c` 300–305; `packet.c` 172–175): refused at the paragraph
  // that takes it past.
  let ttml = state.ttml.filter(|_| !config_only).map(|ttml| {
    let pts = i128::from(own.pts_ticks.unwrap_or(dts_ticks));
    let at = pts + i128::from(duration_ticks);
    TtmlCounts {
      paragraphs: ttml.paragraphs + ttml_paragraph_bytes(pts, duration_ticks, len, time_base),
      end: Some(ttml.end.map_or(at, |end| end.max(at))),
      ..ttml
    }
  });
  if ttml.is_some_and(|ttml| ttml.frame + ttml.paragraphs > bounds.packet) {
    return refused(PayloadRule::DocumentSize);
  }
  // The sample MP4 writes with the packet, where it writes one: the last
  // packet the track's filter puts out with it, and none where the filter
  // puts out none; not where MP4 holds the packet — a frame of fewer than
  // six E-AC-3 blocks — and a joined sample at the packet that completes
  // it, with its first packet's decode time (table C″). `mov_text`'s and
  // TTML's samples are their own.
  let sample = if !rules.mp4 || rules.mov_text || rules.ttml_document.is_some() || config_only {
    None
  } else {
    match ac3 {
      Some((_, Ac3Step::Opens | Ac3Step::Joins, _)) => None,
      Some((_, Ac3Step::Completes(run), _)) => Some(Sample {
        dts: run.dts,
        offered: run.offered,
      }),
      _ => outputs.last().map(|output| Sample {
        dts: output.dts_ticks,
        offered: (output.duration_ticks > 0).then(|| i128::from(output.duration_ticks)),
      }),
    }
  };
  // The sample the MOV family writes with the packet, as libavformat hands
  // it: its decode time, its presentation offset, its end's duration — as
  // handed, past the skip samples MP4 reads (7311–7320) — and whether it is
  // marked discarded; an E-AC-3 sample its first packet's, its end its last
  // packet's own duration (6940). Of no TTML paragraph, which the trailer
  // joins (table C″).
  let mov_sample = if rules.mp4 && rules.ttml_document.is_none() && !config_only {
    let ends = |own: i64, end: Option<u32>| match (rules.skip_samples, end) {
      (Some(skip), Some(end)) => skip_trimmed(end, own, skip, time_base),
      _ => i128::from(own),
    };
    let discard = payload.flags.contains(PacketFlags::DISCARD);
    match ac3 {
      Some((_, Ac3Step::Opens | Ac3Step::Joins, _)) => None,
      Some((_, Ac3Step::Completes(run), duration)) => Some((
        i128::from(run.dts) + lift,
        i128::from(run.cts),
        ends(duration, run.skip_end),
        run.discard,
      )),
      Some((_, Ac3Step::Alone, duration)) => Some((
        i128::from(dts_ticks) + lift,
        i128::from(own.pts_ticks.unwrap_or(dts_ticks)) - i128::from(dts_ticks),
        ends(duration, skip_end(payload.side_data)),
        discard,
      )),
      None => outputs.last().map(|output| {
        (
          i128::from(output.dts_ticks) + lift,
          i128::from(output.pts_ticks.unwrap_or(output.dts_ticks)) - i128::from(output.dts_ticks),
          ends(
            handed_duration(output.duration_ticks, state.kind, guessed),
            skip_end(payload.side_data),
          ),
          discard,
        )
      }),
    }
  } else {
    None
  };
  // Its `end_pts`, the sample's decode time, offset and duration summed in
  // `int64_t` at the packet (`movenc.c` 7334–7340): past `INT64_MAX` a
  // signed overflow, undefined (R24, the re-audit of signed arithmetic —
  // judged at `finish` alone before R24). The decode time and the offset
  // make the presentation time, which `int64_t` holds.
  if let Some((dts, cts, duration, _)) = mov_sample
    && dts + cts + duration > i128::from(i64::MAX)
  {
    return Err(FfmpegMuxRefusal::DurationTooLong {
      track,
      duration: match own.duration {
        Some(offered) if i128::from(duration_ticks) == duration => offered,
        _ => Timestamp::new(i64::try_from(duration).unwrap_or(i64::MAX), time_base),
      },
    });
  }
  // The MOV family's edit list, as its trailer writes it of the whole
  // track: judged at `finish` (R22, the census of exactness — judged here,
  // as though the track ended at its first sample, it refused a track whose
  // span its version writes in 64 bits; [`EditSpan`]), of each sample's
  // times above. `mov_text`'s samples lie at zero and after, and are not
  // counted.
  let edit = mov_sample
    .filter(|_| rules.edit_list && !rules.mov_text)
    .map(|(dts, cts, duration, discard)| state.edit.with(dts, cts, duration, discard));
  // IVF's frames, an `unsigned` raised at each packet it writes — each its
  // track's filter puts out — and written at its trailer in its header's 32
  // bits (`ivf_write_packet`, `ivfenc.c` 84; `ivf_write_trailer`, 100; R21,
  // census R20-5).
  let ivf_frames = if rules.ivf {
    let after = state.ivf_frames + outputs.len() as u64;
    if after > bounds.ivf_frames {
      return refused(PayloadRule::FrameCount);
    }
    Some(after)
  } else {
    None
  };
  // The MOV family: the entries MP4 makes in the track's table of samples
  // with the packet — each sample it writes ([`PayloadRule::SampleTable`]):
  // each packet the track's filter puts out; an E-AC-3 or AC-3 sample at
  // the packet that writes it; a `mov_text` cue, and the empty sample MP4
  // writes before it, the cue track keeping room for the one its trailer
  // writes at the last cue's end and, before a first cue at zero, for one
  // another track's packet may make there first. TTML's paragraphs MP4
  // joins into one sample at its trailer, and a configuration's packet
  // writes none.
  let mp4_entries = if rules.mp4 && !config_only && rules.ttml_document.is_none() {
    let (entries, reserved) = match (cues, ac3) {
      (Some(cue), _) => (
        1 + u64::from(cue.ends),
        1 + u64::from(state.mp4_entries == 0 && dts_ticks == 0),
      ),
      (None, Some(_)) => (u64::from(sample.is_some()), 0),
      (None, None) => (outputs.len() as u64, 0),
    };
    let after = state.mp4_entries.saturating_add(entries);
    if entries > 0 && after.saturating_add(reserved) > bounds.table {
      return refused(PayloadRule::SampleTable);
    }
    Some(after)
  } else {
    None
  };
  // A negative duration libavformat or the container writes as zero, on a
  // packet put out; and `mov_text`: MP4 keeps a cue's duration as the
  // distance to the next sample — the empty one at its end, or a cue before
  // that end (table C″): a cue before the end shortens the last one.
  // The MOV family's average bit rate, which its trailer counts (R22, Codex
  // R21 2; [`Mp4Counts`]): the bytes of each sample the packet makes, as MP4
  // writes it by the sample description in use after the packet
  // ([`mp4_sample_bytes`]), and the sample's decode time and duration as MP4
  // is handed them — libavformat's guess where the packet states none, or
  // states one below zero of a track not of subtitles (`guess_pkt_duration`,
  // `mux.c` 605–633). A `mov_text` cue and the empty sample MP4 writes
  // before it count their bytes, the track's duration its cues' own
  // ([`Cues`]); an E-AC-3 run its bytes and its packets' durations, at the
  // packet that completes it ([`Ac3Run`]); TTML's paragraphs MP4 joins at
  // its trailer theirs ([`TtmlCounts`]).
  let mut mov_samples = [None; 2];
  let mp4_counts = if !rules.mp4 || config_only || rules.ttml_document.is_some() {
    None
  } else {
    let counts = state.mp4_counts;
    let handed = |offered: i64| i128::from(handed_duration(offered, state.kind, guessed));
    let in_use: &[u8] = match &descriptions {
      Some(choice) if choice.overwrite || choice.append => {
        choice.reaching.as_ref().map_or(&[], Reaching::bytes)
      }
      Some(choice) if choice.current == 0 && choice.first.is_some() => {
        choice.first.unwrap_or_default()
      }
      Some(choice) => state
        .descriptions
        .entries
        .get(choice.current)
        .and_then(Option::as_deref)
        .unwrap_or_default(),
      None => state
        .descriptions
        .entries
        .get(state.descriptions.current)
        .and_then(Option::as_deref)
        .unwrap_or_default(),
    };
    Some(match (cues, ac3) {
      (Some(cue), _) => {
        // The empty sample movenc writes at the last cue's end, before the
        // cue (7646–7653), then the cue.
        if cue.ends {
          mov_samples[0] = Some((i64::try_from(state.cues.end).unwrap_or(i64::MAX), 2));
        }
        mov_samples[1] = Some((dts_ticks, len));
        Mp4Counts {
          bytes: counts.bytes + u128::from(len) + if cue.ends { 2 } else { 0 },
          ..counts
        }
      }
      (None, Some((_, Ac3Step::Alone, duration))) => {
        mov_samples[0] = Some((dts_ticks, len));
        counts.with(len, dts_ticks, i128::from(duration))
      }
      (None, Some((_, Ac3Step::Completes(run), _))) => {
        mov_samples[0] = Some((run.dts, run.bytes));
        counts.with(run.bytes, run.dts, run.duration)
      }
      (None, Some(_)) => counts,
      (None, None) => match outputs.last() {
        Some(output) => {
          let bytes =
            mp4_sample_bytes(rules.sample, in_use, payload.bytes, step.out.unwrap_or(len));
          mov_samples[0] = Some((output.dts_ticks, bytes));
          counts.with(bytes, output.dts_ticks, handed(output.duration_ticks))
        }
        None => counts,
      },
    })
  };
  // The MOV family: the flags movenc gives the sample the packet makes on
  // its own road, as `ff_mov_write_packet` sets them (`movenc.c`
  // 7344–7363): a sync sample of a packet reaching it marked a key frame —
  // libavformat marks every one of an intra-only codec (`mux.c` 820–821) —
  // and disposable where marked so. MOV's MPEG-2, whose key packets movenc
  // scans (7349–7353), is refused at open ([`mov_admitted`]); VC-1's and
  // TrueHD's flags movenc reads from their bitstream, VC-1's unjudged and
  // TrueHD refused at open.
  let mov_flag = (cues.is_none() && ac3.is_none() && mov_samples[0].is_some()).then(|| {
    (
      owns && (payload.key || rules.marks_key),
      owns && payload.flags.contains(PacketFlags::DISPOSABLE),
    )
  });
  // The MOV family's Opus: the roll distance of the sample the packet makes,
  // past 32 refused by name (R2).
  if rules.opus_roll
    && let (Some((dts, _)), Some(last)) = (mov_samples[0], state.samples.last())
    && state.roll.passes(dts.wrapping_sub(last) as u32)
  {
    return refused(PayloadRule::RollDistance);
  }
  let durations = outputs.iter().any(|output| output.duration_ticks < 0)
    || cues.is_some_and(|cue| {
      cue.early
        && state.cues.cue.is_some_and(|(at, offered)| {
          i128::from(dts_ticks) - i128::from(at) != i128::from(offered)
        })
    });
  let choices = Choices {
    descriptions,
    holds_first,
    apv,
    adts: ts_framing,
    rewrite,
    record,
  };
  Ok((
    Learned {
      sample,
      writes: !config_only,
      cues: cues.map(|cue| cue.next),
      ac3: ac3.map(|(learned, _, _)| learned),
      joined: matches!(ac3, Some((_, Ac3Step::Joins | Ac3Step::Completes(_), _))),
      remainder: None,
      need: needs,
      flv_end,
      durations,
      adts,
      bytes: payload.bytes.len() as u64,
      ts_held,
      ts_trim,
      ts_pce_sent: ts_framing.is_some_and(|framing| framing.pce),
      mp4_place,
      mp4_entries,
      stsd,
      written,
      flv_rewrites,
      unconverted,
      presented,
      wav_last,
      configured: step.inserted == Some(AutomaticFilter::AacAdtsToAsc)
        || side_data(
          payload.side_data,
          AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
        )
        .is_some_and(|new| !new.is_empty()),
      ivf_frames,
      mp4_counts,
      ttml,
      edit,
      mov_samples,
      mov_flag,
      flv_frame,
      flv_config,
      mkv_private,
    },
    choices,
  ))
}

/// Whether `bytes`, the first packet of a raw stream of `codec`, carries the
/// configuration a decoder needs before anything else
/// ([`PayloadRule::InBandConfiguration`]): H.264's sequence parameter set
/// (NAL unit type 7) or HEVC's (33) behind a start code; AV1's sequence
/// header OBU (type 1). Any other codec's bitstream states its own
/// parameters frame by frame.
fn in_band_configuration(codec: CodecId, bytes: &[u8]) -> bool {
  let after_start_codes = || {
    bytes
      .windows(4)
      .filter(|window| window[..3] == [0, 0, 1])
      .map(|window| window[3])
  };
  match codec {
    c if c == CodecId::H264 => after_start_codes().any(|header| header & 0x1F == 7),
    c if c == CodecId::HEVC => after_start_codes().any(|header| (header >> 1) & 0x3F == 33),
    c if c == CodecId::AV1 => av1_sequence_header(bytes),
    _ => true,
  }
}

/// Whether the AV1 temporal unit `bytes` holds a sequence header OBU (type
/// 1), its OBUs walked by their headers and sizes (`av1_parse.h` 92–134);
/// an OBU without a size runs to the end.
fn av1_sequence_header(bytes: &[u8]) -> bool {
  let mut rest = bytes;
  while let Some((&header, after)) = rest.split_first() {
    let obu_type = (header >> 3) & 0x0F;
    if obu_type == 1 {
      return true;
    }
    let mut after = if header & 0x04 != 0 {
      after.get(1..).unwrap_or(&[])
    } else {
      after
    };
    if header & 0x02 == 0 {
      return false;
    }
    // The size, LEB128.
    let mut size: u64 = 0;
    let mut shift = 0;
    loop {
      let Some((&byte, next)) = after.split_first() else {
        return false;
      };
      after = next;
      size |= u64::from(byte & 0x7F) << shift;
      shift += 7;
      if byte & 0x80 == 0 || shift >= 56 {
        break;
      }
    }
    let Some(next) = usize::try_from(size)
      .ok()
      .and_then(|size| after.get(size..))
    else {
      return false;
    };
    rest = next;
  }
  false
}

/// An ADTS frame's header, without a CRC: seven bytes (`ADTS_HEADER_SIZE`,
/// `adtsenc.c` 36).
const ADTS_HEADER_BYTES: usize = 7;

/// The most bytes an ADTS frame's header counts in its 13-bit frame length.
const ADTS_FRAME_BYTES_MAX: usize = (1 << 13) - 1;

/// An AAC configuration the ADTS muxer takes (`adts_decode_extradata`,
/// `adtsenc.c` 52–108): the bytes of the program config element it writes
/// before the first frame, and the two-byte configuration a reader makes of
/// the header it writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdtsConfig {
  pce: usize,
  rebuilt: [u8; 2],
  /// What each frame's header holds of it.
  fields: AdtsFields,
  /// Where in it, in bits, its program config element opens, of a channel
  /// configuration of 0.
  pce_at: usize,
}

/// What an ADTS frame's header holds of the configuration
/// (`adts_write_frame_header`, `adtsenc.c` 130–166): its object type less
/// one, of 2 bits — AAC Main, LC, SSR or LTP — its sampling index, its
/// channel configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct AdtsFields {
  profile: u8,
  sampling: u8,
  channels: u8,
}

/// Whether MPEG-TS takes an AAC packet of two bytes or more as an ADTS
/// frame, as it is: its first twelve bits set (`mpegtsenc.c` 1977).
fn ts_adts(bytes: &[u8]) -> bool {
  bytes.len() >= 2 && u16::from_be_bytes([bytes[0], bytes[1]]) & 0xFFF0 == 0xFFF0
}

/// What this muxer puts before a raw AAC packet of an MPEG-TS track, its
/// frame then one MPEG-TS takes as it is (R20, r3: A16, MPEG-TS's nested
/// ADTS muxer never fed): the 7-byte header its configuration makes, and
/// before the first frame the program config element — as the nested
/// muxer writes them (`adts_write_packet`, `adtsenc.c` 168–208), made on
/// the stack at the packet's judgment, copied into the packet its write
/// builds before the payload.
#[derive(Debug, Clone, Copy)]
struct AdtsFraming {
  bytes: [u8; ADTS_HEADER_BYTES + MAX_PCE_SIZE],
  len: usize,
  /// Whether the program config element is among them.
  pce: bool,
}

impl AdtsFraming {
  /// The header of a frame of `frame` bytes of `fields`, and `pce`.
  fn of(fields: AdtsFields, frame: usize, pce: &[u8]) -> Self {
    let mut bytes = [0; ADTS_HEADER_BYTES + MAX_PCE_SIZE];
    bytes[..ADTS_HEADER_BYTES].copy_from_slice(&adts_frame_header(fields, frame));
    bytes[ADTS_HEADER_BYTES..ADTS_HEADER_BYTES + pce.len()].copy_from_slice(pce);
    Self {
      bytes,
      len: ADTS_HEADER_BYTES + pce.len(),
      pce: !pce.is_empty(),
    }
  }

  fn bytes(&self) -> &[u8] {
    &self.bytes[..self.len]
  }
}

/// The 7-byte header the ADTS muxer writes before a frame of `frame`
/// bytes, its header and its program config element among them, of a
/// configuration's `fields` (`adts_write_frame_header`, `adtsenc.c`
/// 130–166 in FFmpeg 9.0.1, its `mpeg_id` 0 — its option's default, which
/// MPEG-TS's nested muxer keeps): the sync word, MPEG-4, layer 0, no CRC,
/// the profile, sampling index and channel configuration, no private,
/// original, home or copyright bits, the frame's 13-bit length, the
/// buffer fullness `0x7FF`, one raw data block. A length past 13 bits is
/// refused before ([`PayloadRule::AdtsFrameLength`]).
fn adts_frame_header(fields: AdtsFields, frame: usize) -> [u8; ADTS_HEADER_BYTES] {
  let length = frame as u32 & 0x1FFF;
  [
    0xFF,
    0xF1,
    (fields.profile << 6) | (fields.sampling << 2) | (fields.channels >> 2),
    ((fields.channels & 3) << 6) | (length >> 11) as u8,
    (length >> 3) as u8,
    (((length & 7) << 5) as u8) | 0x1F,
    0xFC,
  ]
}

/// The program config element the ADTS muxer writes before its first
/// frame, of the configuration `config` whose element opens at bit `at`
/// (`adts_decode_extradata`, `adtsenc.c` 95–101; `ff_copy_pce_data`,
/// `mpeg4audio_copy_pce.h` 38–67): its three-bit element id, 5, then the
/// element's fields as they are, the writer aligned with zeros, the
/// reader to the configuration's next byte, the comment's count and its
/// bytes.
fn adts_pce_bytes(config: &[u8], at: usize) -> Vec<u8> {
  let mut bits = Bits { bytes: config, at };
  let mut out = BitWriter::default();
  out.put(3, 5);
  let copy = |out: &mut BitWriter, bits: &mut Bits<'_>, count: u32| {
    let value = bits.read(count);
    out.put(count, value);
    value
  };
  // The tag, object type and sampling index; the front, side and back
  // elements; the LFE and data elements; the coupling elements.
  copy(&mut out, &mut bits, 10);
  let mut five =
    copy(&mut out, &mut bits, 4) + copy(&mut out, &mut bits, 4) + copy(&mut out, &mut bits, 4);
  let four = copy(&mut out, &mut bits, 2) + copy(&mut out, &mut bits, 3);
  five += copy(&mut out, &mut bits, 4);
  // The mono, stereo and matrix mixdowns, each its flag and its index.
  for width in [4, 4, 3] {
    if copy(&mut out, &mut bits, 1) == 1 {
      copy(&mut out, &mut bits, width);
    }
  }
  let mut left = five * 5 + four * 4;
  while left > 16 {
    copy(&mut out, &mut bits, 16);
    left -= 16;
  }
  if left > 0 {
    copy(&mut out, &mut bits, left);
  }
  // The writer aligned with zeros, the reader to its next byte.
  out.align();
  bits.at = bits.at.div_ceil(8) * 8;
  let comment = copy(&mut out, &mut bits, 8);
  for _ in 0..comment {
    copy(&mut out, &mut bits, 8);
  }
  out.out
}

/// Bits written as libavcodec's writer writes them, high bit first
/// (`put_bits.h`).
#[derive(Default)]
struct BitWriter {
  out: Vec<u8>,
  acc: u32,
  used: u32,
}

impl BitWriter {
  fn put(&mut self, count: u32, value: u32) {
    for bit in (0..count).rev() {
      self.acc = (self.acc << 1) | ((value >> bit) & 1);
      self.used += 1;
      if self.used == 8 {
        self.out.push(self.acc as u8);
        (self.acc, self.used) = (0, 0);
      }
    }
  }

  /// `align_put_bits`: zeros to the next byte.
  fn align(&mut self) {
    if self.used > 0 {
      self.put(8 - self.used, 0);
    }
  }
}

/// The configuration the ADTS muxer makes of the AudioSpecificConfig
/// `config`, or `None` where it refuses it (`adts_decode_extradata`,
/// `adtsenc.c` 52–108 in FFmpeg 9.0.1): where libavcodec does not parse it
/// ([`aac_extension_rate`]), where its object type — past SBR's or PS's,
/// the core's — is not AAC Main, LC, SSR or LTP, its sampling index is the
/// escape, its channel configuration past 7, or its GASpecificConfig sets
/// the 960-sample frame, the core coder or the extension flag. A channel
/// configuration of 0 has the muxer copy the program config element that
/// follows, to its byte alignment and its comment (`ff_copy_pce_data`,
/// `mpeg4audio_copy_pce.h` 38–67), behind its own three-bit element id.
fn adts_configuration(config: &[u8]) -> Option<AdtsConfig> {
  aac_extension_rate(config)?;
  let mut bits = Bits {
    bytes: config,
    at: 0,
  };
  let object_type = |bits: &mut Bits<'_>| match bits.read(5) {
    31 => 32 + bits.read(6),
    other => other,
  };
  let index = |bits: &mut Bits<'_>| {
    let index = bits.read(4);
    if index == 15 {
      bits.skip(24);
    }
    index
  };
  let show = |at: usize, count: u32| Bits { bytes: config, at }.read(count);
  let mut object = object_type(&mut bits);
  let sampling = index(&mut bits);
  let channels = bits.read(4);
  if object == 5
    || (object == 29 && !(show(bits.at, 3) & 0x03 != 0 && show(bits.at, 9) & 0x3F == 0))
  {
    index(&mut bits);
    object = object_type(&mut bits);
    if object == 22 {
      bits.skip(4);
    }
  }
  if !(1..=4).contains(&object) || sampling == 15 || channels > 7 {
    return None;
  }
  // The frame length, core coder and extension flags.
  if bits.read(3) != 0 {
    return None;
  }
  let pce_at = bits.at;
  let pce = if channels == 0 {
    // The element's fields, as `ff_copy_pce_data` copies them behind the
    // three bits of its id: the tag, object type and sampling index, the
    // counts, the mixdowns, the elements.
    let start = bits.at;
    bits.skip(10);
    let mut five_bit = bits.read(4) + bits.read(4) + bits.read(4);
    let four_bit = bits.read(2) + bits.read(3);
    five_bit += bits.read(4);
    for width in [4, 4, 3] {
      if bits.read(1) == 1 {
        bits.skip(width);
      }
    }
    bits.skip(usize::try_from(five_bit * 5 + four_bit * 4).ok()?);
    let fields = bits.at - start;
    // The reader aligned from the configuration's start, the writer from
    // the element id's.
    bits.at = bits.at.div_ceil(8) * 8;
    let comment = usize::try_from(bits.read(8)).ok()?;
    (3 + fields).div_ceil(8) + 1 + comment
  } else {
    0
  };
  let object = u8::try_from(object).ok()?;
  let sampling = u8::try_from(sampling).ok()?;
  let channels = u8::try_from(channels).ok()?;
  Some(AdtsConfig {
    pce,
    rebuilt: [
      (object << 3) | (sampling >> 1),
      ((sampling & 1) << 7) | (channels << 3),
    ],
    fields: AdtsFields {
      profile: object - 1,
      sampling,
      channels,
    },
    pce_at,
  })
}

/// The rule an HDR metadata entry Matroska's writer would cast breaks, if
/// it breaks one (table A of the census, see [the module](self)) — judged
/// against `sizes`, the linked libavutil's struct sizes the open resolved:
/// no call into libavutil, nothing allocated, so that the only answers are
/// the entry's own and none an allocation's (R18, Codex R17).
fn hdr_metadata_rule(entry: &SideDataEntry, sizes: LinkedSizes) -> Option<PayloadRule> {
  use AVPacketSideDataType as T;
  if entry.kind() == T::AV_PKT_DATA_DYNAMIC_HDR10_PLUS as i32 {
    check_hdr10_plus_sized(entry.data(), sizes)
      .is_err()
      .then_some(PayloadRule::DynamicHdrPlus)
  } else if entry.kind() == T::AV_PKT_DATA_DYNAMIC_HDR_SMPTE_2094_APP5 as i32 {
    check_smpte2094_app5_sized(entry.data(), sizes)
      .is_err()
      .then_some(PayloadRule::DynamicHdrApp5)
  } else {
    None
  }
}

/// What the copy road's packet builder would refuse of a packet with
/// `flags`, a payload of `len` bytes and `side_data`, under `limits` — the
/// base's one judgment of what the packet alone decides
/// ([`check_packet_build_written`]) — and the payload past the largest
/// packet `av_new_packet` allocates ([`PACKET_BYTES_MAX`]), which the copy
/// road fails on (`libavcodec/packet.c` 83–95 in FFmpeg 9.0.1). The packet
/// is judged as it is built: `len` the payload's as this muxer writes it,
/// and `new_extradata` the size its entry of new extradata is written at,
/// where this muxer makes a record of it ([`OwnRecords`]).
fn build_refusal(
  flags: PacketFlags,
  (len, new_extradata): (usize, Option<usize>),
  side_data: &[SideDataEntry],
  limits: PacketLimits,
) -> Option<PayloadRule> {
  match check_packet_build_written(flags, len, side_data, new_extradata, limits) {
    Ok(()) if len as u64 > PACKET_BYTES_MAX => Some(PayloadRule::PayloadTooLarge),
    Ok(()) => None,
    Err(PacketRefusal::TrustedPayload(_)) => Some(PayloadRule::Trusted),
    Err(PacketRefusal::SendPayloadTooLarge(_)) => Some(PayloadRule::PayloadTooLarge),
    Err(PacketRefusal::SendSideDataTooLarge(_)) => Some(PayloadRule::SideDataBudget),
    Err(PacketRefusal::UnknownSideData(_)) => Some(PayloadRule::SideDataUnnamed),
  }
}

/// Whether two of `side_data`'s entries are of one kind, which libavcodec
/// would fold into one (`av_packet_add_side_data`, `libavcodec/packet.c`
/// 197–227 in FFmpeg 9.0.1).
fn side_data_repeated(side_data: &[SideDataEntry]) -> bool {
  side_data.iter().enumerate().any(|(at, entry)| {
    side_data[..at]
      .iter()
      .any(|earlier| earlier.kind() == entry.kind())
  })
}

impl<W, C> Muxer for CarrierMuxer<W, C>
where
  W: Write + Seek + Send + 'static,
  C: FfmpegCarrier + CarrierOps,
{
  type Adapter = Ffmpeg;
  type Buffer = C::Buffer;
  type Refusal = FfmpegMuxRefusal;
  type Error = MuxFault;

  fn write_video(
    &mut self,
    packet: VideoTrackPacket<Ffmpeg, C::Buffer>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, VideoTrackPacket<Ffmpeg, C::Buffer>>> {
    let p = packet.packet();
    let payload = Payload {
      bytes: p.data().as_ref(),
      key: p.flags().contains(PacketFlags::KEY),
      flags: p.flags(),
      side_data: p.extra().side_data(),
    };
    let plan = match self.admit(
      packet.track(),
      TrackKind::Video,
      p.pts(),
      p.dts(),
      p.duration(),
      payload,
    ) {
      Ok(plan) => plan,
      Err(refusal) => return Err(refusal.with_packet(packet)),
    };
    let written = match (plan.rewrite, plan.record) {
      (None, None) => {
        self
          .output
          .write_packet::<C>(plan.stream, OutputPacket::Video(p), plan.times, self.limits)
      }
      // A track whose records are this muxer's (#94): the one packet
      // libavformat is handed, allocated at the size the judgment counted
      // and written in place — the payload's units behind their lengths,
      // and its new extradata's record in the entry's place.
      (rewrite, record) => {
        let bytes = p.data().as_ref();
        let payload = |room: &mut [u8]| match rewrite {
          Some(rewrite) => nal::write_rewritten(bytes, rewrite.kept, room),
          None => {
            room.copy_from_slice(bytes);
            true
          }
        };
        let payload_len = rewrite.map_or(bytes.len(), |rewrite| {
          usize::try_from(rewrite.len).unwrap_or(usize::MAX)
        });
        let new = side_data(
          p.extra().side_data(),
          AVPacketSideDataType::AV_PKT_DATA_NEW_EXTRADATA,
        )
        .unwrap_or_default();
        let made = record.and_then(|(form, _)| form.record(new).ok());
        let new_extradata = |room: &mut [u8]| made.as_ref().is_some_and(|made| made.write(room));
        self.output.write_packet::<C>(
          plan.stream,
          OutputPacket::VideoWritten {
            packet: p,
            payload: InPlace::new(payload_len, &payload),
            new_extradata: record.map(|(_, len)| InPlace::new(len, &new_extradata)),
          },
          plan.times,
          self.limits,
        )
      }
    };
    self.settle(plan, written)
  }

  fn write_audio(
    &mut self,
    packet: AudioTrackPacket<Ffmpeg, C::Buffer>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, AudioTrackPacket<Ffmpeg, C::Buffer>>> {
    let p = packet.packet();
    let payload = Payload {
      bytes: p.data().as_ref(),
      key: p.flags().contains(PacketFlags::KEY),
      flags: p.flags(),
      side_data: p.extra().side_data(),
    };
    let plan = match self.admit(
      packet.track(),
      TrackKind::Audio,
      p.pts(),
      p.dts(),
      p.duration(),
      payload,
    ) {
      Ok(plan) => plan,
      Err(refusal) => return Err(refusal.with_packet(packet)),
    };
    // MPEG-TS's raw AAC, behind the ADTS header this muxer made of it, which
    // MPEG-TS takes as it is (R20, r3).
    let framed = match &plan.adts {
      Some(framing) => OutputPacket::AudioFramed {
        packet: p,
        header: framing.bytes(),
      },
      None => OutputPacket::Audio(p),
    };
    let written = self
      .output
      .write_packet::<C>(plan.stream, framed, plan.times, self.limits);
    self.settle(plan, written)
  }

  // A subtitle or data packet is decoded when it is presented.
  fn write_subtitle(
    &mut self,
    packet: SubtitleTrackPacket<Ffmpeg, C::Buffer>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, SubtitleTrackPacket<Ffmpeg, C::Buffer>>> {
    let p = packet.packet();
    let payload = Payload {
      bytes: p.data().as_ref(),
      key: p.flags().contains(PacketFlags::KEY),
      flags: p.flags(),
      side_data: p.extra().side_data(),
    };
    let plan = match self.admit(
      packet.track(),
      TrackKind::Subtitle,
      p.pts(),
      p.pts(),
      p.duration(),
      payload,
    ) {
      Ok(plan) => plan,
      Err(refusal) => return Err(refusal.with_packet(packet)),
    };
    if plan.holds {
      self.hold(plan, packet);
      return Ok(());
    }
    // The packets held of the display set this one completes go first, in
    // the order offered: the filter puts the set out at this one. Each
    // taken out where it lies, its lines before the packet's own — in room
    // the commit reserved, nothing allocated (R15).
    let track = plan.track;
    let mut plan = plan;
    let own = plan.uncarried.len();
    let mut at = 0;
    while at < self.held.len() {
      if self.held[at].packet.track() != track {
        at += 1;
        continue;
      }
      let entry = self.held.remove(at);
      self
        .output
        .write_packet::<C>(
          plan.stream,
          OutputPacket::Subtitle(entry.packet.packet()),
          entry.times,
          self.limits,
        )
        .map_err(|error| MuxError::Fault(MuxFault::new(MuxStage::Write { track }, error)))?;
      plan.uncarried.extend(entry.uncarried);
    }
    plan.uncarried.rotate_left(own);
    let written = self.output.write_packet::<C>(
      plan.stream,
      OutputPacket::Subtitle(p),
      plan.times,
      self.limits,
    );
    self.settle(plan, written)
  }

  fn write_data(
    &mut self,
    packet: DataTrackPacket<Ffmpeg, C::Buffer>,
  ) -> Result<(), MuxError<MuxFault, FfmpegMuxRefusal, DataTrackPacket<Ffmpeg, C::Buffer>>> {
    let p = packet.packet();
    let payload = Payload {
      bytes: p.data().as_ref(),
      key: p.flags().contains(PacketFlags::KEY),
      flags: p.flags(),
      side_data: p.extra().side_data(),
    };
    let plan = match self.admit(
      packet.track(),
      TrackKind::Data,
      p.pts(),
      p.pts(),
      p.duration(),
      payload,
    ) {
      Ok(plan) => plan,
      Err(refusal) => return Err(refusal.with_packet(packet)),
    };
    let written =
      self
        .output
        .write_packet::<C>(plan.stream, OutputPacket::Data(p), plan.times, self.limits);
    self.settle(plan, written)
  }

  fn finish(self) -> Result<(), MuxFault> {
    self.finish_into_sink().map(drop)
  }
}

/// What `filter` still holds inside FFmpeg when the stream ends, which the
/// end decides ([`Uncarried::Held`]): the filter, and how many packets it
/// holds. PGS's display sets this muxer holds itself
/// ([`CarrierMuxer::take_held`]).
fn held_at_end(filter: Filter) -> Option<(AutomaticFilter, u64)> {
  match filter {
    Filter::Vp9 { held, .. } if held > 0 => Some((AutomaticFilter::Vp9Superframe, u64::from(held))),
    _ => None,
  }
}

impl<W, C: FfmpegCarrier> fmt::Debug for CarrierMuxer<W, C> {
  fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    f.debug_struct("CarrierMuxer")
      .field("container", &self.container)
      .field("tracks", &self.tracks.len())
      .field("output", &self.output)
      .finish_non_exhaustive()
  }
}

/// Judges one track for `family`, its automatic filters on where `filters`
/// says: refused by name, or the road it takes and what that road drops of
/// its fields.
fn judge<W, D: AsRef<[u8]>>(
  output: &Output<W>,
  (family, audited): (Family, Audited),
  sites: Sites,
  track: TrackIndex,
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
  (filters, converts): (bool, bool),
  limits: PacketLimits,
) -> Result<(Road, Vec<Uncarried>), MuxOpenError> {
  let codec = description.codec();
  if codec.raw() != description.side_data().codec_id() {
    return Err(MuxOpenError::TicketMismatch { track });
  }
  if description.kind() != TrackKind::Unknown
    && !media_type_agrees(
      description.kind(),
      description.side_data().codec_type(),
      codec.media_type(),
    )
  {
    return Err(MuxOpenError::MediaTypeMismatch { track });
  }
  let nul = |text: Option<&Utf8Bytes>, which: OutputText| match text {
    Some(text) if text.as_str().contains('\0') => {
      Err(MuxOpenError::TextWithNul { track, text: which })
    }
    _ => Ok(()),
  };
  nul(description.language(), OutputText::Language)?;

  let road = match description.kind() {
    TrackKind::Unknown => return Err(MuxOpenError::UnknownTrackKind { track }),
    // A file of no bytes: Matroska's reader drops the attachment
    // (`matroskadec.c` 3510–3512), and MP4 skips the cover (4823) — not
    // written, and reported (table E of the census).
    TrackKind::Attachment
      if description
        .file()
        .is_none_or(|file| file.payload().data().as_ref().is_empty()) =>
    {
      Road::NotWritten
    }
    TrackKind::Attachment => match family {
      Family::Matroska => {
        let file = description.file();
        let filename = file.and_then(|file| file.filename());
        if filename.is_none() {
          return Err(MuxOpenError::AttachmentWithoutFilename { track });
        }
        nul(filename, OutputText::Filename)?;
        let stated = file.and_then(|file| file.mime_type());
        nul(stated, OutputText::MimeType)?;
        if stated.is_none() && matroska_mime_type(codec).is_none() {
          return Err(MuxOpenError::AttachmentWithoutMimeType { track });
        }
        Road::Attachment
      }
      Family::Mp4 if is_cover_codec(codec) && audited.writes_covers() => {
        // Its one packet is built after the header is written; what its
        // builder would refuse is refused here, nothing written.
        if let Some(file) = description.file()
          && let Some(rule) = build_refusal(
            file.payload().flags(),
            (file.payload().data().as_ref().len(), None),
            &[],
            limits,
          )
        {
          return Err(MuxOpenError::Cover { track, rule });
        }
        Road::Cover
      }
      _ => Road::NotWritten,
    },
    _ => {
      if output.query_codec(codec) == CodecQuery::NotCarried
        || header_refuses(family, codec)
        || !audited.admits(codec)
      {
        return Err(MuxOpenError::CodecNotCarried { track, codec });
      }
      if configuration_missing(
        family,
        codec,
        stream_extradata(description),
        (
          sites.aac && filters,
          first_packet_configures(family, audited, codec),
        ),
      ) {
        return Err(MuxOpenError::ConfigurationMissing { track, codec });
      }
      let ticket = description.side_data();
      let multilayer = handed_multilayer((family, audited), Road::Timed, description);
      let own = OwnRecords::of_track((family, audited), description, converts);
      if configuration_invalid(
        (family, audited),
        codec,
        (
          (ticket.codec_tag(), ticket.format(), ticket.profile()),
          multilayer,
          own,
        ),
        stream_extradata(description),
      ) {
        return Err(MuxOpenError::ConfigurationInvalid { track, codec });
      }
      if let Some(kind) = coded_side_data_wraps(audited, description) {
        return Err(MuxOpenError::CodedSideData { track, kind });
      }
      if audited == Audited::WebM && webm_stereo_mode_refused(description.side_data()) {
        return Err(MuxOpenError::StereoMode { track });
      }
      if family == Family::Mp4
        && description.kind() == TrackKind::Video
        && crops_away(description.side_data())
      {
        return Err(MuxOpenError::Cropping { track });
      }
      let layout = LayoutView::of(description.side_data().ch_layout());
      if audited == Audited::Mov(MovMode::Mp4) && !mp4_pcm_layout_written(codec, layout) {
        return Err(MuxOpenError::ChannelLayout { track });
      }
      if let Some(refusal) = audited_refusal(audited, track, description, (filters, own)) {
        return Err(refusal);
      }
      Road::Timed
    }
  };
  // Every stream the MOV family writes has its encryption initialization
  // parsed at its trailer, a cover's among them (`movenc.c` 5449–5451;
  // R22, the coordinator's ruling on A1).
  if family == Family::Mp4
    && road != Road::NotWritten
    && description
      .side_data()
      .coded_side_data()
      .iter()
      .any(|entry| {
        entry.kind() == AVPacketSideDataType::AV_PKT_DATA_ENCRYPTION_INIT_INFO as i32
          && key_ids_without_bytes(entry.data())
      })
  {
    return Err(MuxOpenError::KeyIdWithoutBytes { track });
  }
  Ok((road, losses((family, audited), road, track, description)))
}

/// The `cbSize` `ff_put_wav_header` writes for `stream` in 16 bits — the
/// bytes after the WAVEFORMATEX's own 18 — as a count that may pass them
/// (`riffenc.c` 54–233): the WAVEFORMATEXTENSIBLE's 22 beside the extension
/// where its layout is native but not mono or stereo, its sample rate past
/// 48 kHz, its codec E-AC-3 or DFPWM, or its samples past 16 bits but under
/// the IEEE float tag; HE-AAC's 12 beside the configuration for its tag
/// `0x1610`; else the extension alone. The extension is what the writer
/// makes for MP3 (12 bytes), MPEG audio layer II (22), G.723.1 (10), GSM
/// and IMA ADPCM (2), and the configuration for any other codec.
fn riff_extension_bytes(stream: &StreamCodec, layout: LayoutView<'_>) -> usize {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let codec = stream.codec();
  let is = |id: Id| codec == CodecId::from_raw(id as i32);
  let extension = if codec == CodecId::MP3 {
    12
  } else if codec == MP2 {
    22
  } else if is(Id::AV_CODEC_ID_G723_1) {
    10
  } else if is(Id::AV_CODEC_ID_GSM_MS) || is(Id::AV_CODEC_ID_ADPCM_IMA_WAV) {
    2
  } else {
    stream.extradata().len()
  };
  // `AV_CHANNEL_LAYOUT_MONO` and `_STEREO`: native, of one front centre
  // channel, and of front left and right.
  let native = layout.order == AVChannelOrder::AV_CHANNEL_ORDER_NATIVE as i32;
  let mono_or_stereo =
    (layout.channels == 1 && layout.mask == 0x4) || (layout.channels == 2 && layout.mask == 0x3);
  let extensible = (native && !mono_or_stereo)
    || stream.sample_rate() > 48_000
    || codec == CodecId::EAC3
    || is(Id::AV_CODEC_ID_DFPWM)
    || (codec.bits_per_sample() > 16 && stream.codec_tag() != 0x0003);
  if extensible {
    extension + 22
  } else if stream.codec_tag() == 0x1610 {
    stream.extradata().len() + 12
  } else {
    extension
  }
}

/// The block alignment libavformat's start gives an audio stream that
/// states none: its channels by its codec's bits a sample, shifted right 3,
/// in an `int` (`init_muxer`, `mux.c` 243–246) — counted here wide, an
/// overflow of it the caller's to refuse. The open's judgments read the
/// stream before its header; the packet rules, the stream as the header
/// left it, the start's own.
fn started_block_align(stream: &StreamCodec) -> i128 {
  match stream.block_align() {
    0 => (i128::from(stream.channels()) * i128::from(stream.codec().bits_per_sample())) >> 3,
    stated => i128::from(stated),
  }
}

/// What `get_audio_frame_duration` answers for IMA ADPCM's and MS ADPCM's
/// WAV forms of `bytes`, a block of `block` bytes (`libavcodec/utils.c`
/// 578–833: `frame_bytes`'s branch, its channels below `INT_MAX / 16`):
/// the samples of each block, of its bits a coded sample, 2 to 5, for
/// IMA's; a count past an `int` none; `None` for another codec.
fn adpcm_wav_samples(stream: &StreamCodec, block: i128) -> Option<i128> {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let codec = stream.codec();
  let ima = codec == CodecId::from_raw(Id::AV_CODEC_ID_ADPCM_IMA_WAV as i32);
  let ms = codec == CodecId::from_raw(Id::AV_CODEC_ID_ADPCM_MS as i32);
  if !ima && !ms {
    return None;
  }
  let channels = i128::from(stream.channels());
  let bits = i128::from(stream.bits_per_coded_sample());
  // C's division, toward zero.
  let divide = |a: i128, b: i128| if b == 0 { 0 } else { a / b };
  let samples = if block <= 0 || !(1..i128::from(i32::MAX / 16)).contains(&channels) {
    0
  } else if ima {
    if !(2..=5).contains(&bits) {
      return Some(0);
    }
    1 + divide(block - 4 * channels, bits * channels) * 8
  } else {
    2 + divide((block - 7 * channels) * 2, channels)
  };
  Some(if i32::try_from(samples).is_ok() {
    samples
  } else {
    0
  })
}

/// Whether `ff_put_wav_header` writes a field of `stream`'s format cut, or
/// counts one past its `int` — the format WAV and Wave64 write an audio
/// stream's in (`riffenc.c` 54–233; R21, census R20-5) — or
/// refuses the stream at the header, after the bytes before it are
/// written: its block alignment, its bits a sample and IMA ADPCM's samples
/// a block, 16 bits each — its channels, 16 bits too, the base's preflight
/// holds within them; its bytes a second in 32, of
/// PCM's rate times its block alignment in an `int`, a signed overflow,
/// and of another codec an `int64_t` narrowed into its `int`; MS's and
/// IMA's of no samples a block refused. Every one of them is written as
/// FFmpeg counts it, of the block alignment libavformat's start makes of
/// none ([`started_block_align`]) and the stream's bit rate.
fn riff_format_cut(stream: &StreamCodec, bit_rate: i64) -> bool {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let codec = stream.codec();
  let is = |id: Id| codec == CodecId::from_raw(id as i32);
  let sixteen = 0..=i128::from(u16::MAX);
  let int = i128::from(i32::MIN)..=i128::from(i32::MAX);
  let thirty_two = 0..=i128::from(u32::MAX);
  // The channels, written in 16 bits, are at most 65 535: the base's
  // preflight of every layout (`MAX_DECLARED_CHANNELS`).
  let channels = i128::from(stream.channels());
  let sample_rate = i128::from(stream.sample_rate());
  let block_align = started_block_align(stream);
  if !int.contains(&block_align) {
    return true;
  }
  // Its bits a sample (93–106).
  let codec_bits = i128::from(codec.bits_per_sample());
  let bps = if [
    Id::AV_CODEC_ID_ATRAC3,
    Id::AV_CODEC_ID_G723_1,
    Id::AV_CODEC_ID_G728,
    Id::AV_CODEC_ID_MP2,
    Id::AV_CODEC_ID_MP3,
    Id::AV_CODEC_ID_GSM_MS,
  ]
  .into_iter()
  .any(is)
  {
    0
  } else if codec_bits != 0 {
    codec_bits
  } else if stream.bits_per_coded_sample() != 0 {
    i128::from(stream.bits_per_coded_sample())
  } else {
    16
  };
  // Its block alignment (115–128), an `int`.
  let gcd = |a: i128, b: i128| {
    let (mut a, mut b) = (a.abs(), b.abs());
    while b != 0 {
      (a, b) = (b, a % b);
    }
    a
  };
  let blkalign = if is(Id::AV_CODEC_ID_MP2) {
    if sample_rate == 0 {
      return true;
    }
    (144 * i128::from(bit_rate) - 1) / sample_rate + 1
  } else if is(Id::AV_CODEC_ID_MP3) {
    576
      * if sample_rate <= (24_000 + 32_000) / 2 {
        1
      } else {
        2
      }
  } else if is(Id::AV_CODEC_ID_AC3) {
    3840
  } else if is(Id::AV_CODEC_ID_AAC) {
    768 * channels
  } else if is(Id::AV_CODEC_ID_G723_1) {
    24
  } else if block_align != 0 {
    block_align
  } else {
    let product = bps * channels;
    if !int.contains(&product) {
      return true;
    }
    product / gcd(8, bps)
  };
  if !sixteen.contains(&blkalign) || !sixteen.contains(&bps) {
    return true;
  }
  // Its bytes a second (129–149), an `int`.
  let frame_size = adpcm_wav_samples(stream, block_align);
  let bytes = if [
    Id::AV_CODEC_ID_PCM_U8,
    Id::AV_CODEC_ID_PCM_S24LE,
    Id::AV_CODEC_ID_PCM_S32LE,
    Id::AV_CODEC_ID_PCM_F32LE,
    Id::AV_CODEC_ID_PCM_F64LE,
    Id::AV_CODEC_ID_PCM_S16LE,
  ]
  .into_iter()
  .any(is)
  {
    let product = sample_rate * blkalign;
    if !int.contains(&product) {
      return true;
    }
    product
  } else if is(Id::AV_CODEC_ID_G723_1) {
    800
  } else if let Some(frame_size) = frame_size {
    if frame_size <= 0 {
      return true;
    }
    sample_rate * blkalign / frame_size
  } else {
    i128::from(bit_rate) / 8
  };
  // Narrowed into the `int`, written as its 32 bits.
  if !thirty_two.contains(&bytes) {
    return true;
  }
  // IMA ADPCM's samples a block (179–182); GSM's are 320.
  is(Id::AV_CODEC_ID_ADPCM_IMA_WAV) && frame_size.is_some_and(|samples| !sixteen.contains(&samples))
}

/// The mask of FLAC's channel mask comment Matroska writes in a track's
/// CodecPrivate — for a native layout within `0x3FFFF` FLAC's own order
/// does not name (`put_flac_codecpriv`, `matroskaenc.c` 1077–1114;
/// [`flac_comment_layout`]) — or `None`: WebM carries no FLAC.
fn mkv_comment_mask(audited: Audited, codec: CodecId, layout: LayoutView<'_>) -> Option<u64> {
  match flac_comment_layout(layout) {
    LayoutReadBack::Native { mask } if audited == Audited::Matroska && codec == CodecId::FLAC => {
      Some(mask)
    }
    _ => None,
  }
}

/// What the write audit expects of a Matroska or WebM track's CodecPrivate
/// as the header writes it ([`MkvPrivate`]): AV1's `av1C` of the stream's
/// configuration (A4; `mkv_assemble_native_codecprivate`, `matroskaenc.c`
/// 1160–1165) — of none, nothing until the first packet brings one; FLAC's
/// channel mask comment where Matroska writes one (A21;
/// [`mkv_comment_mask`], [`flac_mask_comment`]); nothing of another codec.
fn mkv_private(
  audited: Audited,
  codec: CodecId,
  extradata: &[u8],
  layout: LayoutView<'_>,
) -> MkvPrivate {
  if codec == CodecId::AV1 && !extradata.is_empty() {
    return MkvPrivate::Length(av1c_written_len(extradata, true) as u64);
  }
  match mkv_comment_mask(audited, codec, layout) {
    Some(mask) => {
      let (len, fold) = flac_mask_comment(mask);
      MkvPrivate::Comment { len, fold }
    }
    None => MkvPrivate::Unjudged,
  }
}

/// FLAC's channel mask comment as Matroska writes it in a track's
/// CodecPrivate after `fLaC` and the STREAMINFO block (`put_flac_codecpriv`,
/// `matroskaenc.c` 1077–1114; `ff_vorbiscomment_write`, `vorbiscomment.c`
/// 62–100): the block's header — 0x84, the last block, a VORBIS_COMMENT —
/// and its length in 24 bits; then the vendor, `LIBAVFORMAT_IDENT`, after
/// its length; the count, 1; and the entry
/// `WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x…`, the mask in lowercase
/// hexadecimal (`PRIx64`), after its length — each length 32 bits,
/// little-endian. The CodecPrivate's length, and the fold of those bytes
/// ([`config_fold`]), made on the stack.
fn flac_mask_comment(mask: u64) -> (u64, u64) {
  let version = ffmpeg_next::format::version();
  let mut ident = [0_u8; 32];
  let ident = formatted(
    &mut ident,
    format_args!(
      "Lavf{}.{}.{}",
      version >> 16,
      (version >> 8) & 0xFF,
      version & 0xFF
    ),
  );
  let mut entry = [0_u8; 64];
  let entry = flac_mask_text(&mut entry, mask);
  let block = 4 + ident.len() + 4 + 4 + entry.len();
  let length = |len: usize| u32::try_from(len).unwrap_or(u32::MAX).to_le_bytes();
  let mut fold = config_fold(CONFIG_SEED, &[0x84]);
  fold = config_fold(
    fold,
    &u32::try_from(block).unwrap_or(u32::MAX).to_be_bytes()[1..],
  );
  fold = config_fold(fold, &length(ident.len()));
  fold = config_fold(fold, ident);
  fold = config_fold(fold, &1_u32.to_le_bytes());
  fold = config_fold(fold, &length(entry.len()));
  fold = config_fold(fold, entry);
  (FLAC_HEADER + 4 + block as u64, fold)
}

/// The channel mask entries raw FLAC's VORBIS_COMMENT holds of a stream
/// of `layout`, and the fold of the last one's bytes ([`config_fold`]):
/// one, of its mask ([`flac_mask_text`]), where `flac_init` sets it — a
/// native layout within `0x3FFFF` FLAC's own order does not name
/// (`flacenc.c` 244–259; [`flac_comment_layout`]) — else none.
fn flac_mask_entry(layout: LayoutView<'_>) -> (u64, u64) {
  match flac_comment_layout(layout) {
    LayoutReadBack::Native { mask } => {
      let mut entry = [0_u8; 64];
      (
        1,
        config_fold(CONFIG_SEED, flac_mask_text(&mut entry, mask)),
      )
    }
    _ => (0, CONFIG_SEED),
  }
}

/// FLAC's channel mask comment of `mask`, as raw FLAC and Matroska write
/// it: `WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x…`, the mask in lowercase
/// hexadecimal (`PRIx64`; `flacenc.c` 256; `matroskaenc.c` 1097).
fn flac_mask_text(buf: &mut [u8; 64], mask: u64) -> &[u8] {
  formatted(
    buf,
    format_args!("WAVEFORMATEXTENSIBLE_CHANNEL_MASK=0x{mask:x}"),
  )
}

/// `args` written into `buf`, which they fit, as text: its bytes.
fn formatted<'a>(buf: &'a mut [u8], args: core::fmt::Arguments<'_>) -> &'a [u8] {
  use std::io::Write as _;
  let mut cursor = std::io::Cursor::new(&mut *buf);
  // The caller's buffer holds the text: no write runs out of room.
  let written = cursor.write_fmt(args).map_or(0, |()| cursor.position());
  &buf[..usize::try_from(written).unwrap_or(0)]
}

/// The tracks behind the output's streams, in the streams' order, through
/// the one map `streams` ([`CarrierMuxer::streams`]): each its index and
/// its state.
fn in_stream_order<'a>(
  tracks: &'a [TrackState],
  streams: &'a [TrackIndex],
) -> impl Iterator<Item = (TrackIndex, &'a TrackState)> + Clone + 'a {
  streams
    .iter()
    .map(move |&track| (track, &tracks[track.get()]))
}

/// FLV's audio and video tracks — of a stream FLV writes, each — in the
/// streams' order through the one map, the order its write audit's walk is
/// told them at open.
fn flv_walked<'a>(
  tracks: &'a [TrackState],
  streams: &'a [TrackIndex],
) -> impl Iterator<Item = (TrackIndex, &'a TrackState)> + 'a {
  in_stream_order(tracks, streams).filter(|(_, state)| {
    state.stream.is_some()
      && state.rules.flv_tag.is_some()
      && matches!(state.kind, TrackKind::Audio | TrackKind::Video)
  })
}

/// FLV's number of a stream among its kind's, through the one map: the
/// streams of `kind` among `before`, those the map holds before it — FLV's
/// `track_idx_map`, which counts each media type's streams in their order
/// (`flvenc.c` 993–1060). FLV writes no cover and no attachment: its
/// streams are its timed tracks'.
fn flv_number<D, S>(
  tracks: &[TrackDescription<Ffmpeg, D, S>],
  before: &[TrackIndex],
  kind: TrackKind,
) -> usize {
  before
    .iter()
    .filter(|track| tracks[track.get()].kind() == kind)
    .count()
}

/// FLV's number of the track at `index` among its kind's, judged on the
/// table before any stream exists (its sequence header's bound, R20): the
/// table's tracks of its kind before it. Each of them is a stream once the
/// streams are added, in the table's order — a track of FLV's kinds is
/// timed or refused — so that the count is [`flv_number`]'s through the one
/// map: FLV's `track_idx_map` (`flvenc.c` 993–1060).
fn kind_index<D, S>(tracks: &[TrackDescription<Ffmpeg, D, S>], index: usize) -> usize {
  let kind = tracks[index].kind();
  tracks[..index]
    .iter()
    .filter(|track| track.kind() == kind && kind != TrackKind::Attachment)
    .count()
}

/// What a container of table H refuses of a timed track at open, by name,
/// where its writer would refuse it in its header or its packets, or lose
/// it (table H of the census, see [the module](self)): FLAC writes one
/// audio track, and a video stream only as an attached picture, one packet
/// of it — this muxer makes none there — ignoring the rest of its packets
/// (`flac_init`, `flacenc.c` 239–270; `flac_write_packet`, 363–389);
/// IVF's header holds a dimension in 16 bits (`ivfenc.c` 65–66); ADTS
/// refuses a configuration it cannot write in its headers
/// ([`adts_configuration`]); FLAC writes a STREAMINFO from the first 34
/// bytes of the configuration, refusing fewer (`ff_flac_write_header`,
/// `flacenc_header.c` 28–45), so that one opening with the `fLaC` marker,
/// which libavcodec also takes (`flac.c` 35–55), is written cut.
fn audited_refusal<D>(
  audited: Audited,
  track: TrackIndex,
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
  (filters, own): (bool, Option<OwnRecords>),
) -> Option<MuxOpenError>
where
  D: AsRef<[u8]>,
{
  let codec = description.codec();
  let extradata = stream_extradata(description);
  let ticket = description.side_data();
  match audited {
    // FLV's start refuses MPEG-4 Part 2 and H.263 at the normal
    // compliance, as no part of FLV's specification (`flv_init`,
    // `flvenc.c` 1017–1028).
    Audited::Flv if codec == CodecId::MPEG4 || codec == H263 => {
      Some(MuxOpenError::CodecNotCarried { track, codec })
    }
    // FLV asserts an Opus or FLAC track's configuration at its header
    // (`av_assert0`, `flvenc.c` 853); writes H.264's, HEVC's, VVC's, AV1's,
    // MPEG-4's and AAC's only from it, or from what the filter makes of the
    // first packet — `extract_extradata`'s, `aac_adtstoasc`'s — so that
    // with the filters off a track with none is written unreadable
    // (1491–1503).
    Audited::Flv
      if extradata.is_empty()
        && ([CodecId::OPUS, CodecId::FLAC].contains(&codec)
          || (!filters
            && [
              CodecId::H264,
              CodecId::HEVC,
              CodecId::VVC,
              CodecId::AV1,
              CodecId::MPEG4,
              CodecId::AAC,
            ]
            .contains(&codec))) =>
    {
      Some(MuxOpenError::ConfigurationMissing { track, codec })
    }
    // FLV's PCM of code 0 is the host's own order, which its reader takes
    // as little-endian on a little-endian host (`get_audio_flags`,
    // `flvenc.c` 209–210; `flv_set_audio_codec`, `flvdec.c` 314–321): big-
    // endian PCM reads back as another codec.
    Audited::Flv if codec == CodecId::PCM_S16BE => {
      Some(MuxOpenError::CodecNotCarried { track, codec })
    }
    // FLV writes H.264's, HEVC's, VVC's, VP9's and AV1's configuration
    // through libavformat's writers, ignoring their answers, the sequence
    // header left short or empty (`flvenc.c` 886–899; R9: ruling 4c; R10,
    // Codex R9 [high]): one they would not write whole is refused — VP9's
    // `vpcC` read of the stream's pixel format, configured or not; a
    // track's whose records are this muxer's judged of the record it hands
    // them ([`handed_writes`]); a track of none is the filter's, or refused
    // as missing, above.
    Audited::Flv
      if config_writer(
        (Family::Other, audited),
        codec,
        (ticket.codec_tag(), ticket.format(), ticket.profile()),
        false,
      )
      .is_some_and(|writer| {
        (!extradata.is_empty() || matches!(writer, Writer::Vpcc { .. }))
          && !handed_writes(own, writer, extradata).whole()
      }) =>
    {
      Some(MuxOpenError::ConfigurationInvalid { track, codec })
    }
    // FLV's metadata packet states an HEVC, AV1, VP9 or VVC track's matrix
    // where it is specified and of its table, and its reader takes an
    // absent one as RGB ([`flv_matrix_unwritten`]).
    Audited::Flv
      if description.kind() == TrackKind::Video
        && [CodecId::HEVC, CodecId::AV1, CodecId::VP9, CodecId::VVC].contains(&codec)
        && flv_matrix_unwritten(ticket.color_space()) =>
    {
      Some(MuxOpenError::ColourDescription { track })
    }
    // FLV's start refuses Speex of more than one channel (`get_audio_flags`,
    // `flvenc.c` 156–159).
    Audited::Flv
      if description.kind() == TrackKind::Audio
        && flv_legacy_audio(codec)
        && (!mono_or_stereo(LayoutView::of(ticket.ch_layout()))
          || (codec == SPEEX && ticket.ch_layout().channels() != 1)) =>
    {
      Some(MuxOpenError::ChannelLayout { track })
    }
    // FLV's reader refuses a native mask of no channel its multichannel
    // configuration keeps ([`flv_layout_unreadable`]), before any decoder
    // could set the layout its own (R11, Codex R10 1).
    Audited::Flv
      if description.kind() == TrackKind::Audio
        && flv_layout_unreadable(LayoutView::of(ticket.ch_layout())) =>
    {
      Some(MuxOpenError::ChannelLayout { track })
    }
    Audited::Flv
      if description.kind() == TrackKind::Audio
        && (flv_rate_uncoded(codec, ticket.sample_rate())
          || flv_rate_read_otherwise(codec, ticket.sample_rate())) =>
    {
      Some(MuxOpenError::ConfigurationInvalid { track, codec })
    }
    Audited::Flac if description.kind() != TrackKind::Audio => {
      Some(MuxOpenError::CodecNotCarried { track, codec })
    }
    // FLV writes VP9's configuration record as MP4 does, its level of the
    // picture's samples counted in an `int` ([`vp9_picture_overflows`]).
    Audited::Flv
      if description.kind() == TrackKind::Video && vp9_picture_overflows(codec, ticket) =>
    {
      Some(MuxOpenError::Dimensions { track })
    }
    Audited::Ivf
      if ticket.width() > i32::from(u16::MAX) || ticket.height() > i32::from(u16::MAX) =>
    {
      Some(MuxOpenError::Dimensions { track })
    }
    // MPEG-TS names a codec of its list alone (`get_dvb_stream_type`,
    // `mpegtsenc.c` 352–455), makes a configured AAC track's nested ADTS
    // muxer at its start, which refuses a configuration ADTS cannot write
    // (1240–1268) — this muxer framing the track's raw packets behind the
    // headers that muxer would make (R20, r3) — describes an Opus
    // stream's channels where its mapping is one it knows (607–679), and
    // ARIB captions of profile A or C (299–320).
    Audited::MpegTs
      if !MPEG_TS_CODECS
        .iter()
        .any(|&id| codec == CodecId::from_raw(id as i32)) =>
    {
      Some(MuxOpenError::CodecNotCarried { track, codec })
    }
    // The DVB subtitle and teletext descriptors' 8-bit lengths, 8 and 5
    // bytes a code, which wrap past 31 and 51 codes (`mpegtsenc.c` 767,
    // 798).
    Audited::MpegTs
      if (codec == DVB_SUBTITLE && mpeg_ts_dvb_codes(mpeg_ts_language(description)).len() > 31)
        || (codec == DVB_TELETEXT
          && mpeg_ts_dvb_codes(mpeg_ts_language(description)).len() > 51) =>
    {
      Some(MuxOpenError::LanguageTooLong { track })
    }
    // Opus's start trim, its initial padding counted at 48 kHz in an `int`
    // (`mpegts_init`, `mpegtsenc.c` 1277–1279; R20, part 2b-i).
    Audited::MpegTs
      if codec == CodecId::OPUS && !OPUS_TS_PADDING.contains(&ticket.initial_padding()) =>
    {
      Some(MuxOpenError::InitialPaddingTooLong { track })
    }
    // Each code of a DVB subtitle's descriptor takes an entry of its
    // configuration — five bytes — while one is left, a default after,
    // and a teletext's two bytes; the reader rebuilds a configuration of
    // as many entries as codes (`mpegtsenc.c` 745–763, 785–796; `mpegts.c`
    // 2163–2181, 2212–2247): one of another size reads back otherwise —
    // none, as the defaults' page ids, which the decoder keeps to.
    Audited::MpegTs if (codec == DVB_SUBTITLE || codec == DVB_TELETEXT) && extradata.is_empty() => {
      Some(MuxOpenError::ConfigurationMissing { track, codec })
    }
    Audited::MpegTs
      if (codec == DVB_SUBTITLE
        && extradata.len() != 5 * mpeg_ts_dvb_codes(mpeg_ts_language(description)).len())
        || (codec == DVB_TELETEXT
          && extradata.len() != 2 * mpeg_ts_dvb_codes(mpeg_ts_language(description)).len()) =>
    {
      Some(MuxOpenError::ConfigurationInvalid { track, codec })
    }
    Audited::MpegTs
      if (codec == CodecId::AAC
        && !extradata.is_empty()
        && adts_configuration(extradata).is_none())
        || (codec == CodecId::OPUS
          && !mpeg_ts_opus_mapped(extradata, ticket.ch_layout().channels()))
        || (codec == ARIB_CAPTION
          && ![
            ffmpeg_next::ffi::AV_PROFILE_ARIB_PROFILE_A,
            ffmpeg_next::ffi::AV_PROFILE_ARIB_PROFILE_C,
          ]
          .contains(&ticket.profile())) =>
    {
      Some(MuxOpenError::ConfigurationInvalid { track, codec })
    }
    // The bitmap header Matroska writes JPEG 2000's picture with, in VFW
    // mode (`matroskaenc.c` 2025–2030, 1258–1270; R21, census R20-5),
    // counts its bytes in an `int`: its width by its height by its bits a
    // sample — 24 where it states none — and 7, over 8
    // (`ff_put_bmp_header`, `riffenc.c` 265), past it a signed overflow.
    Audited::Matroska
      if description.kind() == TrackKind::Video
        && codec == CodecId::JPEG2000
        && i128::from(ticket.width())
          * i128::from(ticket.height())
          * i128::from(match ticket.bits_per_coded_sample() {
            0 => 24,
            bits => bits,
          })
          + 7
          > i128::from(i32::MAX) =>
    {
      Some(MuxOpenError::Dimensions { track })
    }
    Audited::Adts if !extradata.is_empty() && adts_configuration(extradata).is_none() => {
      Some(MuxOpenError::ConfigurationInvalid { track, codec })
    }
    Audited::Flac if extradata.is_empty() => {
      Some(MuxOpenError::ConfigurationMissing { track, codec })
    }
    Audited::Flac if extradata.len() < FLAC_STREAMINFO_BYTES || extradata.starts_with(b"fLaC") => {
      Some(MuxOpenError::ConfigurationInvalid { track, codec })
    }
    Audited::Mov(mode) => mov_refusal(mode, track, description),
    _ => None,
  }
}

/// The codecs this release admits in each mode of the MOV family beside
/// MP4, whose codecs are its tag table's and tables C to C″'s: of the
/// codecs each mode's tag table holds, those its paths write as MP4's do —
/// a sample entry of the codec's own configuration box, the packets as
/// MP4 writes them (`mov_write_video_tag`, `mov_write_audio_tag`,
/// `mov_write_single_packet`). The rest are booked, each to be admitted by
/// an audit of its own: MOV's raw video, DV, MPEG-2's XDCAM labels and
/// partial sync samples, H.263, DNxHD, ProRes and its labels, PCM's
/// QuickTime descriptions, AMR, ADPCM, QDM2, G.726 and iLBC (`movenc.c`
/// 1380–1560, 1940–2140, 7348–7356, 7686–7720); AVIF's alpha plane.
const fn mov_admitted(mode: MovMode) -> &'static [CodecId] {
  match mode {
    MovMode::Mp4 => &[],
    MovMode::Mov => &[
      CodecId::H264,
      CodecId::HEVC,
      CodecId::MPEG4,
      CodecId::AAC,
      CodecId::ALAC,
      CodecId::AC3,
      CodecId::EAC3,
      CodecId::MOV_TEXT,
    ],
    MovMode::Ipod => &[
      CodecId::H264,
      CodecId::MPEG4,
      CodecId::AAC,
      CodecId::ALAC,
      CodecId::AC3,
      CodecId::MOV_TEXT,
    ],
    MovMode::Avif => &[CodecId::AV1],
  }
}

/// Whether MOV's track aperture overflows (`mov_write_tapt_tag`,
/// `movenc.c` 4098–4126), which MOV's mode writes for a video track whose
/// aspect ratio — the stream's, which the context sets to the ticket's —
/// is stated and not 1 (4430–4436): the coded width, the height, and the
/// display width — `av_rescale` of the ratio's numerator, the width and its
/// denominator, rounded to the nearest, `INT64_MIN` for a denominator of
/// none, into an `int32_t` — each shifted left 16 in an `int`, past 32767
/// a signed overflow, past 65535 the 16.16 field wrapped (R11, Q869 L6).
/// FFmpeg's reader reads no `tapt`; QuickTime's does.
fn mov_aperture_overflows(ticket: &CodecTicket) -> bool {
  let ratio = ticket.sample_aspect_ratio();
  let (num, den) = (i128::from(ratio.num()), i128::from(ratio.den()));
  if num == 0 || num == den {
    return false;
  }
  let width = i128::from(ticket.width());
  let rescaled = if den <= 0 || width < 0 {
    i128::from(i64::MIN)
  } else if num < 0 {
    -((-num * width + den / 2) / den)
  } else {
    (num * width + den / 2) / den
  };
  // The `int64_t` into an `int32_t`: its low 32 bits.
  let display = i128::from(rescaled as i64 as i32);
  let shifts = |value: i128| (0..=0x7FFF).contains(&value);
  !shifts(display) || !shifts(width) || !shifts(i128::from(ticket.height()))
}

/// Whether VP9's configuration record, which MP4 and FLV write, would count
/// the picture's samples past C's `int` (R19, by the class): of a level
/// the ticket leaves unknown, the record's is found of the width times the
/// height, multiplied in an `int` — a signed overflow past `INT_MAX`, the
/// level then of a wrapped count (`get_vp9_level`, `vpcc.c` 77–122;
/// `ff_isom_get_vpcc_features`, 158–163; `ff_isom_write_vpcc`, 204–230;
/// `mov_write_vpcc_tag`, `movenc.c` 1628–1636; `flv_write_codec_header`,
/// `flvenc.c` 895). VP9's width and height each reach 65536, so the product
/// passes it from 46341 square.
fn vp9_picture_overflows(codec: CodecId, ticket: &CodecTicket) -> bool {
  codec == CodecId::VP9
    && ticket.level() == ffmpeg_next::ffi::AV_LEVEL_UNKNOWN
    && i64::from(ticket.width()) * i64::from(ticket.height()) > i64::from(i32::MAX)
}

/// What the MOV family's start refuses of a timed track, by mode
/// (`mov_init`, `movenc.c` 8448–8650), and the codecs a mode beside MP4
/// admits ([`mov_admitted`]): in every mode a picture wider or taller
/// than 65535 (8494–8497, [`MuxOpenError::Dimensions`]), and in MOV's a
/// video of an aspect ratio not 1 whose track aperture overflows
/// ([`mov_aperture_overflows`]); MPEG audio layer
/// III below 16 kHz outside MOV (8562–8574); TTML of ISMV's `dfxp` tag,
/// refused outside ISMV (8597–8611); MOV's H.264 of an intra profile, or an
/// AVC-Intra tag, written with no `avcC` (1970–2030, 2899–2903) —
/// booked ([`MuxOpenError::CodecNotCarried`]).
/// Whether the MOV family's compressor name of an XDCAM picture — MPEG-2
/// video of 1280×720, 1440×1080 or 1920×1080, of no `encoder` tag, which
/// the base sets none of — counts its rate past an `int` (`find_compressor`,
/// `movenc.c` 2737–2765 in FFmpeg 9.0.1): the frame rate cut to an `int`
/// (`defined_frame_rate`, 1898–1905), doubled where the picture is
/// interlaced, a signed overflow past `INT_MAX` (R27, the class of Codex
/// R26 [high]). The rate is the stream's `avg_frame_rate`, which the base
/// sets of the track's, its parts not below zero.
fn xdcam_rate_overflows(
  codec: CodecId,
  ticket: &CodecTicket,
  params: &TrackParams<Ffmpeg>,
) -> bool {
  let xdcam = matches!(
    (ticket.width(), ticket.height()),
    (1280, 720) | (1440, 1080) | (1920, 1080)
  );
  let interlaced =
    ticket.field_order() > ffmpeg_next::ffi::AVFieldOrder::AV_FIELD_PROGRESSIVE as i32;
  let rate = match params {
    TrackParams::Video(params) => params.frame_rate().map_or(0, |rate| {
      (f64::from(rate.num()) / f64::from(rate.den().get())) as i64
    }),
    _ => 0,
  };
  codec == CodecId::MPEG2VIDEO && xdcam && interlaced && rate * 2 > i64::from(i32::MAX)
}

fn mov_refusal<D: AsRef<[u8]>>(
  mode: MovMode,
  track: TrackIndex,
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
) -> Option<MuxOpenError> {
  const DFXP: u32 = u32::from_le_bytes(*b"dfxp");
  const AVC_INTRA: [&[u8; 4]; 13] = [
    b"ai5p", b"ai5q", b"ai52", b"ai53", b"ai55", b"ai56", b"ai1p", b"ai1q", b"ai12", b"ai13",
    b"ai15", b"ai16", b"AVin",
  ];
  let codec = description.codec();
  let ticket = description.side_data();
  if description.kind() == TrackKind::Video
    && (ticket.width() > i32::from(u16::MAX)
      || ticket.height() > i32::from(u16::MAX)
      || vp9_picture_overflows(codec, ticket))
  {
    return Some(MuxOpenError::Dimensions { track });
  }
  if mode == MovMode::Mov
    && description.kind() == TrackKind::Video
    && mov_aperture_overflows(ticket)
  {
    return Some(MuxOpenError::Dimensions { track });
  }
  if mode == MovMode::Mov
    && codec == CodecId::H264
    && (ticket.profile() & ffmpeg_next::ffi::AV_PROFILE_H264_INTRA != 0
      || AVC_INTRA
        .iter()
        .any(|tag| u32::from_le_bytes(**tag) == ticket.codec_tag()))
  {
    return Some(MuxOpenError::CodecNotCarried { track, codec });
  }
  if (mode != MovMode::Mov && codec == CodecId::MP3 && ticket.sample_rate() < 16_000)
    || (codec == CodecId::TTML && ticket.codec_tag() == DFXP)
    || xdcam_rate_overflows(codec, ticket, description.params())
  {
    return Some(MuxOpenError::ConfigurationInvalid { track, codec });
  }
  // The track header's dimensions, of a video's track and a subtitle's
  // alike (`mov_write_tkhd_tag`, `movenc.c` 4064–4090): outside MOV and
  // AVIF, the display width is the width by the aspect ratio in 16.16, and
  // FFmpeg writes the width alone where that passes 32 bits — or is none,
  // or below zero, as `av_rescale` answers a ratio of no denominator: the
  // aspect ratio as displayed lost (R21, census R20-5). A ratio of no
  // numerator is none, and its width the width. The width alone in 16.16
  // past 32 bits is written as none, the height past 16 bits so, and
  // either below zero wrapped: a video's picture past 65535 is refused
  // above as the start refuses it, of none libavformat's own refusal at
  // its start (`init_muxer`, `mux.c` 248–254); a subtitle's here, of the
  // size a DVD subtitle track's configuration states, which MP4 gives its
  // stream ([`dvd_sub_size`]; R22, the census of exactness).
  let size = match description.kind() {
    TrackKind::Video => Some((ticket.width(), ticket.height())),
    TrackKind::Subtitle => {
      let config = stream_extradata(description);
      if codec == CodecId::DVD_SUBTITLE && !config.is_empty() {
        match dvd_sub_size(config) {
          Some(size) => Some(size),
          None => return Some(MuxOpenError::Dimensions { track }),
        }
      } else {
        Some((ticket.width(), ticket.height()))
      }
    }
    _ => None,
  };
  if let Some((width, height)) = size {
    let held = |value: i32| (0..=i32::from(u16::MAX)).contains(&value);
    let ratio = ticket.sample_aspect_ratio();
    if !held(width)
      || !held(height)
      || (!matches!(mode, MovMode::Mov | MovMode::Avif)
        && ratio.num() != 0
        && !(1..=i64::from(u32::MAX)).contains(&rescale_near(
          i64::from(ratio.num()),
          i64::from(width) * 0x10000,
          i64::from(ratio.den()),
        )))
    {
      return Some(MuxOpenError::Dimensions { track });
    }
  }
  // The bit rates its sample entries write — the `btrt`'s and the
  // `esds`'s — are judged at the trailer, which computes them of the
  // samples written (R22, the coordinator's ruling on W21; Codex R21 2 and
  // 3; [`bit_rates_cut`]).
  None
}

/// Whether the MOV family's sample entry of a track of `codec`, under the
/// codec tag `tag`, writes an `esds` and the bit rates in it
/// (`mov_write_esds_tag`, `movenc.c` 765–816 in FFmpeg 9.0.1): of the
/// codecs whose configuration it holds ([`esds_carries`]), and DVD
/// subtitles', which holds their palette (2257–2258).
fn esds_written(audited: Audited, codec: CodecId, tag: u32) -> bool {
  esds_carries(audited, codec, tag)
    || (matches!(audited, Audited::Mov(_)) && codec == CodecId::DVD_SUBTITLE)
}

/// A track's CPB properties (`AVCPBProperties`, `libavcodec/defs.h`
/// 282–313): its maximum, average and buffer, `int64_t`s, of the coded
/// side data entry its struct makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Cpb {
  max_bitrate: i64,
  avg_bitrate: i64,
  buffer_size: i64,
}

/// Whether the ticket's coded side data holds CPB properties shorter than
/// the fields `calculate_mpeg4_bit_rates` reads of them — the maximum, the
/// average and the buffer, 32 bytes — which it reads all the same, past
/// the entry (`movenc.c` 721–725 in FFmpeg 9.0.1;
/// [`FfmpegMuxRefusal::CpbProperties`]).
fn cpb_short(ticket: &CodecTicket) -> bool {
  let kind = AVPacketSideDataType::AV_PKT_DATA_CPB_PROPERTIES as i32;
  ticket
    .coded_side_data()
    .iter()
    .find(|entry| entry.kind() == kind)
    .is_some_and(|entry| entry.data().len() < 32)
}

/// What the MOV family's trailer computes a track's bit rates of
/// (`calculate_mpeg4_bit_rates`, `movenc.c` 714–763 in FFmpeg 9.0.1;
/// [`bit_rates_cut`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BitRateInputs {
  /// The bytes of every sample written, summed (`cluster[i].size`).
  bytes: u128,
  /// `track_duration`, in the track's ticks.
  duration: i128,
  /// The track's timescale.
  timescale: u32,
  /// The stream's stated bit rate (`par->bit_rate`).
  stated: i64,
  /// Its CPB properties, where its coded side data holds them.
  cpb: Option<Cpb>,
}

/// The box whose field cuts a value `calculate_mpeg4_bit_rates` computes
/// of `input` — the `esds`'s first, which no option leaves out — where
/// `btrt` and `esds` say which the track's sample entry writes; `None`
/// where every value written is the one computed (R22, the coordinator's
/// ruling on W21; Codex R21 2 and 3). Mirrored whole (`movenc.c` 703–763
/// in FFmpeg 9.0.1):
/// - the average `compute_avg_bitrate` counts: none of a duration of
///   zero; else the samples' bytes by 8 by the timescale in a `uint64_t`,
///   over the duration as a `uint64_t`, narrowed into an `unsigned` — cut
///   where the product passes 64 bits or the quotient 32;
/// - where it counts none, the CPB properties' average, else the stated
///   rate, else the CPB properties' maximum, the first not zero, an
///   `int64_t` narrowed into a `uint32_t` — cut past it, or below zero; the
///   CPB properties' average read there alone (Codex R21 3);
/// - the maximum: the stated rate or that average, the greater, narrowed;
///   then, of CPB properties, it or their maximum, the greater, narrowed —
///   cut past 32 bits;
/// - of CPB properties of no average, the average written as zero, the
///   track variable-rate — no value a field cuts;
/// - the buffer, the CPB properties' buffer over 8, C's division, in the
///   `btrt`'s 32 bits and the `esds`'s 24 — cut past either, or below zero.
///
/// A `btrt` of three zeros is skipped (1284–1287): a value cut to zero is
/// cut all the same, the rate lost.
fn bit_rates_cut(input: BitRateInputs, btrt: bool, esds: bool) -> Option<BitRateBox> {
  if !btrt && !esds {
    return None;
  }
  let cut = if esds {
    BitRateBox::Esds
  } else {
    BitRateBox::Btrt
  };
  let fits = |value: i128| (0..=i128::from(u32::MAX)).contains(&value);
  let computed = if input.duration == 0 {
    0
  } else {
    let Ok(duration) = i64::try_from(input.duration) else {
      return Some(cut);
    };
    let product = input
      .bytes
      .checked_mul(8)
      .and_then(|bits| bits.checked_mul(u128::from(input.timescale)))
      .filter(|&product| product <= u128::from(u64::MAX));
    let Some(product) = product else {
      return Some(cut);
    };
    // `track_duration`, an `int64_t`, made the `uint64_t` the division is
    // made in.
    let quotient = product as u64 / duration as u64;
    if quotient > u64::from(u32::MAX) {
      return Some(cut);
    }
    i128::from(quotient)
  };
  let average = if computed != 0 {
    computed
  } else if let Some(cpb) = input.cpb.filter(|cpb| cpb.avg_bitrate != 0) {
    i128::from(cpb.avg_bitrate)
  } else if input.stated != 0 {
    i128::from(input.stated)
  } else if let Some(cpb) = input.cpb.filter(|cpb| cpb.max_bitrate != 0) {
    i128::from(cpb.max_bitrate)
  } else {
    0
  };
  let maximum = i128::from(input.stated).max(average);
  if !fits(average) || !fits(maximum) {
    return Some(cut);
  }
  let cpb = input.cpb?;
  if !fits(maximum.max(i128::from(cpb.max_bitrate))) {
    return Some(cut);
  }
  let buffer = i128::from(cpb.buffer_size / 8);
  if esds && !(0..=0xFF_FFFF).contains(&buffer) {
    return Some(BitRateBox::Esds);
  }
  if btrt && !fits(buffer) {
    return Some(BitRateBox::Btrt);
  }
  None
}

/// The ticket's CPB properties, where its coded side data's first entry of
/// them (`av_packet_side_data_get`) holds the fields movenc reads — the
/// maximum, the average and the buffer, at 0, 16 and 24 of the struct's 40
/// bytes; a shorter one [`cpb_short`] judges.
fn cpb_properties(ticket: &CodecTicket) -> Option<Cpb> {
  let kind = AVPacketSideDataType::AV_PKT_DATA_CPB_PROPERTIES as i32;
  let bytes = ticket
    .coded_side_data()
    .iter()
    .find(|entry| entry.kind() == kind)?
    .data();
  let word = |at: usize| -> Option<i64> {
    let bytes: [u8; 8] = bytes.get(at..at + 8)?.try_into().ok()?;
    Some(i64::from_ne_bytes(bytes))
  };
  Some(Cpb {
    max_bitrate: word(0)?,
    avg_bitrate: word(16)?,
    buffer_size: word(24)?,
  })
}

/// The first track the MOV family's mode has no place for where it lies in
/// the table: AVIF writes one video track, its alpha plane's second booked
/// (`mov_init`, `movenc.c` 8250–8270).
fn mov_misplaced<D, S>(
  mode: MovMode,
  tracks: &[TrackDescription<Ffmpeg, D, S>],
  roads: &[Road],
) -> Option<TrackIndex> {
  if mode != MovMode::Avif {
    return None;
  }
  tracks
    .iter()
    .zip(roads)
    .enumerate()
    .filter(|(_, (_, road))| **road == Road::Timed)
    .enumerate()
    .find(|(position, (_, (description, _)))| {
      *position > 0 || description.kind() != TrackKind::Video
    })
    .map(|(_, (index, _))| TrackIndex::new(index))
}

/// Whether a track of `kind` agrees with its ticket's media type
/// `ticket` and its codec's `codec` (`None` where libavcodec has no
/// descriptor for it) — table D of the census (see [the module](self)):
/// a timed track's stream is made of its ticket's media type, so its kind
/// is both. An attachment's road makes its stream's media type itself —
/// an attachment stream, or a cover's video stream
/// ([`StreamMedia::Attachment`], [`StreamMedia::Cover`]) — so its ticket's
/// is not asked: libavformat's demuxers deliver a font as an attachment
/// stream and cover art as a video one (`ff_add_attached_pic`,
/// `demux_utils.c` 107–140 in FFmpeg 9.0.1).
fn media_type_agrees(kind: TrackKind, ticket: i32, codec: Option<i32>) -> bool {
  use ffmpeg_next::ffi::AVMediaType as M;
  let media = match kind {
    TrackKind::Video => M::AVMEDIA_TYPE_VIDEO,
    TrackKind::Audio => M::AVMEDIA_TYPE_AUDIO,
    TrackKind::Subtitle => M::AVMEDIA_TYPE_SUBTITLE,
    TrackKind::Data => M::AVMEDIA_TYPE_DATA,
    TrackKind::Attachment => return true,
    _ => return false,
  } as i32;
  ticket == media && codec.is_none_or(|codec| codec == media)
}

/// The extradata a timed track's stream will hold: the description's
/// own, else its ticket's ([`stream_spec`]).
fn stream_extradata<D: AsRef<[u8]>>(
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
) -> &[u8] {
  match description.extradata() {
    Some(bytes) => bytes.as_ref(),
    None => description.side_data().extradata(),
  }
}

/// Whether `family` needs a configuration `codec`'s track does not carry
/// ([`MuxOpenError::ConfigurationMissing`]): AAC's only where its automatic
/// filter is not inserted (`aac_filtered`), as where it is its first ADTS
/// header makes one; none where the track's first packet can bring it
/// (`by_first_packet`, [`first_packet_configures`]).
fn configuration_missing(
  family: Family,
  codec: CodecId,
  extradata: &[u8],
  (aac_filtered, by_first_packet): (bool, bool),
) -> bool {
  if !extradata.is_empty() || by_first_packet {
    return false;
  }
  let aac = codec == CodecId::AAC && !aac_filtered;
  match family {
    // H.264, HEVC, VVC, LCEVC and EVC take the first packet as their
    // configuration (`movenc.c` 7024–7041); AV1's `av1C` and ALAC's atom
    // are written from the configuration alone, empty without one
    // (1573–1582, 672–676), AVS3's `av3c` too, its writer refusing fewer
    // than four bytes (1599–1626; R10); FLAC's `dfLa` and Opus's `dOps`
    // refuse its absence at the trailer (857–910); MPEG-4 ALS's decoder
    // configuration is its `esds`'s alone (765–816).
    Family::Mp4 => {
      aac
        || [
          CodecId::H264,
          CodecId::HEVC,
          CodecId::VVC,
          CodecId::LCEVC,
          CodecId::EVC,
          CodecId::AV1,
          AVS3,
          CodecId::FLAC,
          CodecId::OPUS,
          CodecId::ALAC,
          MP4ALS,
        ]
        .contains(&codec)
    }
    Family::Matroska => aac || codec == CodecId::AV1,
    Family::WebM => codec == CodecId::AV1,
    Family::Other => false,
  }
}

/// Whether `audited`, of `family`, takes a track of `codec` that states no
/// configuration and has its first packet bring one, new extradata (R9: the
/// coordinator's ruling 4a, judged by the round trip): MP4's AAC, AV1, FLAC
/// and MPEG-4 ALS in every mode that writes its `moov` at the trailer —
/// `mov_write_single_packet` takes a packet's new extradata as the
/// description's configuration where the description has none (`movenc.c`
/// 7412–7428), and the trailer writes the sample entry of it, so that the
/// track reads back configured; not AVIF's, as R8 left it (the owner's
/// word, Q870) — and
/// Matroska's AAC, whose CodecPrivate and sampling frequencies the first
/// packet's new extradata rewrites in the room the header reserved
/// (`mkv_check_new_extra_data`, `matroskaenc.c` 3065–3082), and Matroska's
/// and WebM's AV1, whose CodecPrivate the first packet's new extradata
/// writes into the room the header reserved, the stream's extradata set
/// from it (3098–3115, 1360–1364; R10, L4).
fn first_packet_configures(family: Family, audited: Audited, codec: CodecId) -> bool {
  match family {
    Family::Mp4 => {
      audited != Audited::Mov(MovMode::Avif)
        && [CodecId::AAC, CodecId::AV1, CodecId::FLAC, MP4ALS].contains(&codec)
    }
    Family::Matroska => codec == CodecId::AAC || codec == CodecId::AV1,
    Family::WebM => codec == CodecId::AV1,
    Family::Other => false,
  }
}

/// AVS3, which the base names no constant for.
const AVS3: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_AVS3 as i32);

/// The configuration writer `audited`, of `family`, calls for a track of
/// `codec` whose stream holds the codec tag `tag`, the pixel format
/// `format` and the profile `profile`, ignoring its answer (table C′′′ of
/// the census; `movenc.c` 2880–2930; `flvenc.c` 886–899): the MOV
/// family's `avcC`, `hvcC` — its arrays complete under the `hvc1` tag
/// (1645), and `lhvC` beside it where `multilayer`, the stream handed the
/// multilayer flag (2893–2898; [`handed_multilayer`]) — `vvcC`, `evcC`,
/// `lvcC`, `vpcC`, `av1C`, `av3c` and `dvc1`;
/// FLV's `avcC`, `hvcC`, `vvcC`, `vpcC` and `av1C`. APV's `apvC` is MP4's
/// parse of the packets, its writer of no answer (`apv.c` 80); Matroska's
/// writers answer its header ([`configuration_invalid`]).
fn config_writer(
  (family, audited): (Family, Audited),
  codec: CodecId,
  (tag, format, profile): (u32, i32, i32),
  multilayer: bool,
) -> Option<Writer> {
  let flv = audited == Audited::Flv;
  if family != Family::Mp4 && !flv {
    return None;
  }
  Some(match codec {
    c if c == CodecId::H264 => Writer::Avcc,
    c if c == CodecId::HEVC => Writer::Hvcc {
      complete: !flv && hvc1(audited, tag),
      lhvc: !flv && multilayer,
    },
    c if c == CodecId::VVC => Writer::Vvcc,
    c if c == CodecId::VP9 => Writer::Vpcc { format, profile },
    c if c == CodecId::AV1 => Writer::Av1c,
    c if !flv && c == CodecId::EVC => Writer::Evcc,
    c if !flv && c == CodecId::LCEVC => Writer::Lvcc,
    c if !flv && c == AVS3 => Writer::Av3c,
    c if !flv && c == CodecId::VC1 => Writer::Dvc1,
    _ => return None,
  })
}

/// Whether the MOV family's mode writes an HEVC track of the codec tag
/// `tag` under `hvc1`, its parameter set arrays complete: MOV's mode keeps
/// the stream's own tag as it is (`mov_get_codec_tag`, `movenc.c`
/// 2112–2160), every other the spelling of the table entry the tag
/// matches, in letters of either case (`validate_codec_tag`, 2174–2192);
/// a tag of none, or of no HEVC entry, is cleared to the table's first,
/// `hev1` (`mux.c` 324; [`Output::add_stream`]'s stream-copy rule).
fn hvc1(audited: Audited, tag: u32) -> bool {
  if audited == Audited::Mov(MovMode::Mov) {
    tag == u32::from_le_bytes(*b"hvc1")
  } else {
    tag.to_le_bytes().map(|byte| byte.to_ascii_uppercase()) == *b"HVC1"
  }
}

/// Whether the MOV family's mode writes a VVC track of the codec tag `tag`
/// under `vvc1`, its parameter set arrays complete (`movenc.c` 1716–1721):
/// as [`hvc1`] reads HEVC's, but that a tag of none, or of no VVC entry, is
/// cleared to the table's first, which is `vvc1` (`movenc.c` 9239–9240;
/// `isom_tags.c` 121–122; `mux.c` 324).
fn vvc1(audited: Audited, tag: u32) -> bool {
  if audited == Audited::Mov(MovMode::Mov) {
    tag == 0 || tag == u32::from_le_bytes(*b"vvc1")
  } else {
    tag == 0 || tag.to_le_bytes().map(|byte| byte.to_ascii_uppercase()) == *b"VVC1"
  }
}

/// The units `ff_h2645_packet_split` reads of `codec`, where FLV's
/// `extract_extradata` splits its packets: H.264's, HEVC's and VVC's.
fn h26x_units(codec: CodecId) -> Option<Units> {
  match codec {
    c if c == CodecId::H264 => Some(Units::H264),
    c if c == CodecId::HEVC => Some(Units::Hevc),
    c if c == CodecId::VVC => Some(Units::Vvc),
    _ => None,
  }
}

/// `av_rescale(a, b, c)`: `a` by `b` over `c`, rounded to the nearest, half
/// away from zero, `INT64_MIN` for a `c` of none or a `b` below zero
/// (`av_rescale_rnd`, `libavutil/mathematics.c` 58–100), of terms an
/// `AVRational` holds.
fn rescale_near(a: i64, b: i64, c: i64) -> i64 {
  if c <= 0 || b < 0 {
    return i64::MIN;
  }
  let magnitude = (i128::from(a).abs() * i128::from(b) + i128::from(c / 2)) / i128::from(c);
  let rounded = if a < 0 { -magnitude } else { magnitude };
  i64::try_from(rounded).unwrap_or(i64::MIN)
}

/// What FLV's reader rebuilds of a coded side data entry of `kind`, the
/// libavutil struct `bytes`, of an HEVC, AV1, VP9 or VVC track, where it
/// is not the entry declared ([`Uncarried::CodedSideData`]; R12, Codex
/// R11; R13). FLV's metadata packet writes the content light level whole
/// and the mastering display's primaries and luminance each as its flag
/// states, a rational as `av_q2d`'s double (`flv_write_metadata_packet`,
/// `flvenc.c` 611–662); its reader keeps each count in 16 bits and each
/// value in a float, and rebuilds the content light level only of both
/// counts nonzero, the display's primaries only of all eight coordinates
/// above zero and its luminance only of both bounds above zero, each value
/// the rational `av_d2q` makes of its float (`flvdec.c` 49–68, 776–806,
/// 1246–1321) — asked of libavutil's own (`av_d2q`, through
/// `ffmpeg_next::Rational::from`), each compared as a rational with the
/// one declared. A value FLV keeps in fewer bits is refused at open first
/// ([`MuxOpenError::CodedSideData`]); FLV writes no other kind.
fn flv_coded_read_back(kind: i32, bytes: &[u8]) -> Option<CodedSideDataReadBack> {
  use AVPacketSideDataType as T;
  let word = |at: usize| {
    bytes
      .get(at..at + 4)
      .map(|word| i32::from_ne_bytes([word[0], word[1], word[2], word[3]]))
  };
  if kind == T::AV_PKT_DATA_CONTENT_LIGHT_LEVEL as i32 {
    let (cll, fall) = (word(0)? as u32, word(4)? as u32);
    return (cll == 0 || fall == 0).then_some(CodedSideDataReadBack::Lost);
  }
  if kind != T::AV_PKT_DATA_MASTERING_DISPLAY_METADATA as i32 {
    return None;
  }
  // Each value as declared, and as written: its double, `av_q2d`'s; its
  // reader keeps it in a float, takes it where above zero — a NaN not, a
  // positive infinity so — and makes a rational of that float by
  // `av_d2q(…, INT_MAX)`.
  let value = |at: usize| -> Option<(Ratio, f64)> {
    let (num, den) = (word(at)?, word(at + 4)?);
    Some((Ratio::new(num, den), f64::from(num) / f64::from(den)))
  };
  let kept = |written: f64| written as f32;
  let back = |written: f64| {
    let ratio = ffmpeg_next::Rational::from(f64::from(kept(written)));
    Ratio::new(ratio.numerator(), ratio.denominator())
  };
  let same = |a: Ratio, b: Ratio| {
    (a.den() == 0) == (b.den() == 0)
      && i64::from(a.num()) * i64::from(b.den()) == i64::from(b.num()) * i64::from(a.den())
  };
  let part = |stated: bool, at: &[usize]| -> Option<Option<(Vec<Ratio>, Vec<Ratio>)>> {
    let values: Vec<(Ratio, f64)> = at.iter().map(|&at| value(at)).collect::<Option<_>>()?;
    let rebuilt = stated && values.iter().all(|&(_, written)| kept(written) > 0.0);
    Some(rebuilt.then(|| {
      (
        values.iter().map(|&(declared, _)| declared).collect(),
        values.iter().map(|&(_, written)| back(written)).collect(),
      )
    }))
  };
  let primaries = part(word(80)? != 0, &[0, 8, 16, 24, 32, 40, 48, 56])?;
  let luminance = part(word(84)? != 0, &[64, 72])?;
  let declared = (word(80)? != 0, word(84)? != 0);
  // An entry of neither part is written as none, and lost too.
  if primaries.is_none() && luminance.is_none() {
    return Some(CodedSideDataReadBack::Lost);
  }
  let whole = |part: &Option<(Vec<Ratio>, Vec<Ratio>)>, stated: bool| match part {
    Some((declared, back)) => declared.iter().zip(back).all(|(&a, &b)| same(a, b)),
    None => !stated,
  };
  if whole(&primaries, declared.0) && whole(&luminance, declared.1) {
    return None;
  }
  Some(CodedSideDataReadBack::MasteringDisplay {
    primaries: primaries.and_then(|(_, back)| back.try_into().ok()),
    luminance: luminance.and_then(|(_, back)| back.try_into().ok()),
  })
}

/// The coded side data of a track the container writes in fewer bits than
/// it holds, or its reader reads back into fewer — its kind, the first such
/// ([`MuxOpenError::CodedSideData`]; R11, Q868). Each entry's bytes are the
/// libavutil struct it names, as the base holds them.
fn coded_side_data_wraps<D, S>(
  audited: Audited,
  description: &TrackDescription<Ffmpeg, D, S>,
) -> Option<i32>
where
  S: core::borrow::Borrow<CodecTicket>,
{
  use AVPacketSideDataType as T;
  let ticket: &CodecTicket = description.side_data().borrow();
  let int = |bytes: &[u8], at: usize| -> Option<i64> {
    bytes
      .get(at..at + 4)
      .map(|word| i64::from(i32::from_ne_bytes([word[0], word[1], word[2], word[3]])))
  };
  let unsigned = |bytes: &[u8], at: usize| -> Option<u64> {
    bytes
      .get(at..at + 4)
      .map(|word| u64::from(u32::from_ne_bytes([word[0], word[1], word[2], word[3]])))
  };
  let ratio = |bytes: &[u8], at: usize, by: i64| -> Option<i64> {
    Some(rescale_near(int(bytes, at)?, by, int(bytes, at + 4)?))
  };
  let within = |value: Option<i64>, bounds: core::ops::RangeInclusive<i64>| {
    value.is_none_or(|value| bounds.contains(&value))
  };
  let sixteen = 0..=i64::from(u16::MAX);
  let positive = 0..=i64::from(i32::MAX);
  let video = description.kind() == TrackKind::Video;
  let codec = description.codec();
  for entry in ticket.coded_side_data() {
    let kind = entry.kind();
    let bytes = entry.data();
    let is = |of: T| kind == of as i32;
    let wraps = match audited {
      // `clli`, `mdcv` and `amve`, MP4's and MOV's modes alone (2958–2962).
      Audited::Mov(MovMode::Mp4 | MovMode::Mov)
        if video && is(T::AV_PKT_DATA_CONTENT_LIGHT_LEVEL) =>
      {
        unsigned(bytes, 0).is_some_and(|cll| cll > 0xFFFF)
          || unsigned(bytes, 4).is_some_and(|fall| fall > 0xFFFF)
      }
      Audited::Mov(MovMode::Mp4 | MovMode::Mov)
        if video
          && is(T::AV_PKT_DATA_MASTERING_DISPLAY_METADATA)
          && int(bytes, 80).is_some_and(|primaries| primaries != 0)
          && int(bytes, 84).is_some_and(|luminance| luminance != 0) =>
      {
        (0..8).any(|index| !within(ratio(bytes, index * 8, 50_000), sixteen.clone()))
          || [64, 72]
            .into_iter()
            .any(|at| !within(ratio(bytes, at, 10_000), positive.clone()))
      }
      Audited::Mov(MovMode::Mp4 | MovMode::Mov)
        if video
          && is(T::AV_PKT_DATA_AMBIENT_VIEWING_ENVIRONMENT)
          && int(bytes, 0).is_some_and(|illuminance| illuminance != 0) =>
      {
        !within(ratio(bytes, 0, 10_000), positive.clone())
          || [8, 16]
            .into_iter()
            .any(|at| !within(ratio(bytes, at, 50_000), sixteen.clone()))
      }
      // MOV's `hfov`, and its `dadj` where the eyes are written — a stereo
      // type but 2D (2466–2501, 2996–2997).
      Audited::Mov(MovMode::Mov) if video && is(T::AV_PKT_DATA_STEREO3D) => {
        let two_d = int(bytes, 0) == Some(ffmpeg_next::ffi::AVStereo3DType::AV_STEREO3D_2D as i64);
        (int(bytes, 28).is_some_and(|fov| fov != 0)
          && !within(ratio(bytes, 28, 1000), positive.clone()))
          || (!two_d
            && int(bytes, 20).is_some_and(|adjustment| adjustment != 0)
            && !within(
              ratio(bytes, 20, 10_000),
              i64::from(i32::MIN)..=i64::from(i32::MAX),
            ))
      }
      Audited::Flv
        if video
          && [CodecId::HEVC, CodecId::AV1, CodecId::VP9, CodecId::VVC].contains(&codec)
          && is(T::AV_PKT_DATA_CONTENT_LIGHT_LEVEL) =>
      {
        unsigned(bytes, 0).is_some_and(|cll| cll > 0xFFFF)
          || unsigned(bytes, 4).is_some_and(|fall| fall > 0xFFFF)
      }
      _ => false,
    };
    if wraps {
      return Some(kind);
    }
  }
  None
}

/// Whether WebM writes a track's stereo 3D coded side data as a Matroska
/// stereo mode it defines not ([`MuxOpenError::StereoMode`]): the type and
/// its inversion map to a mode by `STEREOMODE_STEREO3D_MAPPING`
/// (`matroska.h` 402–424) — checkerboard to 4 and 5, lines to 6 and 7,
/// columns to 8 and 9, frame sequence to 13 and 14 — of which WebM's bit
/// field names 0 to 3 and 11 alone; its test, `!(webm_bitfield >>
/// format)`, wants its mask, so that 4 to 10 pass it and are written, and
/// 12 to 14 fail it, the header with them (`mkv_write_stereo_mode`,
/// `matroskaenc.c` 1640–1731). Another type, or 2D inverted, maps to none
/// and is not written.
fn webm_stereo_mode_refused(ticket: &CodecTicket) -> bool {
  use ffmpeg_next::ffi::AVStereo3DType as Type;
  ticket
    .coded_side_data()
    .iter()
    .filter(|entry| entry.kind() == AVPacketSideDataType::AV_PKT_DATA_STEREO3D as i32)
    .any(|entry| {
      entry.data().get(..4).is_some_and(|word| {
        let kind = i32::from_ne_bytes([word[0], word[1], word[2], word[3]]);
        [
          Type::AV_STEREO3D_CHECKERBOARD,
          Type::AV_STEREO3D_LINES,
          Type::AV_STEREO3D_COLUMNS,
          Type::AV_STEREO3D_FRAMESEQUENCE,
        ]
        .iter()
        .any(|&refused| kind == refused as i32)
      })
    })
}

/// Whether the container's writer refuses `codec`'s configuration
/// `extradata` — its stream's codec tag, pixel format and profile `stream`
/// — at its trailer, or writes it otherwise than it is
/// ([`MuxOpenError::ConfigurationInvalid`]; table C of the census): MP4
/// FLAC's not one 34-byte STREAMINFO (`dfLa`, `movenc.c` 857–876), MP4
/// Opus's not an OpusHead `dOps` takes ([`opus_head_written`]), MP4 TTML's
/// from libavcodec's TTML encoder whose header strings do not parse
/// ([`ttml_header_strings`]); one MP4's configuration writer would not
/// write whole, ignoring its answer ([`config_writer`]; table C′′′; R9:
/// ruling 4c; R10, Codex R9 [high]) — VP9's `vpcC` read of the stream's
/// pixel format, configured or not. Matroska's header answers its writers'
/// failures itself, libavformat's fault at open as its other private
/// data's parsers' (`matroskaenc.c` 1160–1180): what they answer success
/// of and write otherwise — an HEVC record whose array runs past it, an
/// HEVC or VVC unit past its 16-bit length, a VVC count wrapped — is
/// refused here. MP4's track whose records are this muxer's (`own`) is
/// judged of the record its writer is handed ([`handed_writes`]). A
/// missing configuration is [`configuration_missing`]'s; FLV's are
/// [`audited_refusal`]'s.
fn configuration_invalid(
  (family, audited): (Family, Audited),
  codec: CodecId,
  (stream, multilayer, own): ((u32, i32, i32), bool, Option<OwnRecords>),
  extradata: &[u8],
) -> bool {
  if family == Family::Matroska {
    // Judged of the Annex B whoever makes the record. What Matroska
    // refuses is what the writer corrupts on that road — a unit past its
    // 16-bit length, a count wrapped, a bit depth past its 3 bits, a
    // picture past `vvcC`'s 16 — each of which the pure layer refuses by
    // name ([`RecordError`]), so that no record this muxer makes is refused
    // here; and a unit of a layer above the base leaves the track to
    // libavformat.
    let wrote = if codec == CodecId::HEVC {
      records::hvcc(extradata, false)
    } else if codec == CodecId::VVC {
      records::vvcc(extradata)
    } else {
      Wrote::Whole
    };
    // HEVC: a layer's units the record skips, which Matroska writes no
    // `lhvC` of (R11, ruling 1).
    return wrote == Wrote::Corrupt
      || (codec == CodecId::HEVC && wrote.whole() && records::hvcc_drops_layers(extradata));
  }
  if family != Family::Mp4 {
    return false;
  }
  if let Some(writer) = config_writer((family, audited), codec, stream, multilayer)
    && (!extradata.is_empty() || matches!(writer, Writer::Vpcc { .. }))
    && !handed_writes(own, writer, extradata).whole()
  {
    return true;
  }
  if extradata.is_empty() {
    return false;
  }
  match codec {
    c if c == CodecId::FLAC => extradata.len() != FLAC_STREAMINFO_BYTES,
    c if c == CodecId::OPUS => !opus_head_written(extradata),
    // DVD subtitles: a palette line of fewer than sixteen colours, the rest
    // written from the stack unset (`movenc.c` 7998–8016).
    c if c == CodecId::DVD_SUBTITLE => {
      dvd_sub_palette_colours(extradata).is_some_and(|colours| colours.len() < 16)
    }
    c if c == CodecId::TTML => extradata
      .strip_prefix(b"lavc-ttmlenc")
      .is_some_and(|strings| !ttml_header_strings(strings)),
    _ => false,
  }
}

/// The colours of the last palette line MP4's DVD subtitle writer parses
/// of `config`, as it parses them, or `None` where it finds none
/// (`mov_create_dvd_sub_decoder_specific_info`, `movenc.c` 7990–8045): its
/// lines split at carriage returns and line feeds, a line opening with
/// `palette:` read by `sscanf` as up to sixteen hexadecimal colours of six
/// digits at most, each after `, ` but the first — the scan stopping at
/// the first that does not parse — and the walk stopping once a palette
/// and a `size:` line are both seen.
fn dvd_sub_palette_colours(config: &[u8]) -> Option<Vec<u32>> {
  let text = config.split(|&byte| byte == 0).next().unwrap_or(&[]);
  let (mut palette, mut size) = (None, false);
  for line in text.split(|&byte| byte == b'\n' || byte == b'\r') {
    if let Some(rest) = line.strip_prefix(b"palette:") {
      let mut colours = Vec::new();
      let mut at = 0;
      while colours.len() < 16 {
        if !colours.is_empty() {
          if rest.get(at) != Some(&b',') {
            break;
          }
          at += 1;
        }
        while rest.get(at).is_some_and(u8::is_ascii_whitespace) {
          at += 1;
        }
        let digits = rest[at.min(rest.len())..]
          .iter()
          .take(6)
          .take_while(|byte| byte.is_ascii_hexdigit())
          .count();
        if digits == 0 {
          break;
        }
        let hex = core::str::from_utf8(&rest[at..at + digits]).ok()?;
        colours.push(u32::from_str_radix(hex, 16).ok()?);
        at += digits;
      }
      palette = Some(colours);
    } else if line.starts_with(b"size:") {
      size = true;
    }
    if palette.is_some() && size {
      break;
    }
  }
  palette
}

/// The picture size MP4 gives a DVD subtitle track of the configuration
/// `config`, which its track header writes (`mov_create_dvd_sub_decoder_specific_info`,
/// `movenc.c` 8000–8046 in FFmpeg 9.0.1; R22, the census of exactness):
/// 720 × 480; each line opening on `size:` before the walk has seen a
/// palette and a size scanned as `sscanf`'s `%dx%d` from after it — white
/// space skipped, across lines too, a sign, the digits; the `x` at once;
/// the height so — each value it converts replacing the one before. A
/// value past an `int`, of which `sscanf` is undefined, answers `None`.
fn dvd_sub_size(config: &[u8]) -> Option<(i32, i32)> {
  let text = config.split(|&byte| byte == 0).next().unwrap_or(&[]);
  let (mut width, mut height) = (720, 480);
  let (mut palette, mut size) = (false, false);
  let mut at = 0;
  while at < text.len() {
    let end = text[at..]
      .iter()
      .position(|&byte| byte == b'\n' || byte == b'\r')
      .map_or(text.len(), |len| at + len);
    let line = &text[at..end];
    if line.starts_with(b"palette:") {
      palette = true;
    } else if line.starts_with(b"size:") {
      let mut scan = at + 5;
      if let Some(scanned) = scan_int(text, &mut scan)? {
        width = scanned;
        if text.get(scan) == Some(&b'x') {
          scan += 1;
          if let Some(scanned) = scan_int(text, &mut scan)? {
            height = scanned;
          }
        }
      }
      size = true;
    }
    if palette && size {
      break;
    }
    at = end;
    while text
      .get(at)
      .is_some_and(|&byte| byte == b'\n' || byte == b'\r')
    {
      at += 1;
    }
  }
  Some((width, height))
}

/// `sscanf`'s `%d` of `text` from `at`, moved past what it converts: white
/// space skipped (`isspace`), a sign, the digits — `Some(None)` where none
/// convert, `None` of a value past an `int`, of which `sscanf` is
/// undefined.
fn scan_int(text: &[u8], at: &mut usize) -> Option<Option<i32>> {
  let mut next = *at;
  while text
    .get(next)
    .is_some_and(|byte| b" \t\n\x0b\x0c\r".contains(byte))
  {
    next += 1;
  }
  let negative = match text.get(next) {
    Some(b'-') => {
      next += 1;
      true
    }
    Some(b'+') => {
      next += 1;
      false
    }
    _ => false,
  };
  let digits = text
    .get(next..)
    .unwrap_or(&[])
    .iter()
    .take_while(|byte| byte.is_ascii_digit())
    .count();
  if digits == 0 {
    return Some(None);
  }
  let mut value: i64 = 0;
  for &digit in &text[next..next + digits] {
    value = value * 10 + i64::from(digit - b'0');
    if value > i64::from(i32::MAX) + 1 {
      return None;
    }
  }
  let value = i32::try_from(if negative { -value } else { value }).ok()?;
  *at = next + digits;
  Some(Some(value))
}

/// Whether MP4's DVD subtitle palette reads back with a colour moved, or
/// `None` where MP4 writes no palette or one of fewer than sixteen colours
/// ([`dvd_sub_palette_colours`]): each colour converted to YUV as
/// `rgb_to_yuv` converts it (`movenc.c` 7976–7988) and back as
/// `ff_dvdclut_yuv_to_rgb` (`dvdclut.c` 50–70, `colorspace.h` 30–42).
fn dvd_sub_palette(config: &[u8]) -> Option<bool> {
  let colours = dvd_sub_palette_colours(config).filter(|colours| colours.len() == 16)?;
  let fix = |x: f64| (x * 1024.0 + 0.5) as i32;
  let clip = |v: i32| v.clamp(0, 255);
  Some(colours.iter().any(|&rgb| {
    let yuv = rgb_to_yuv(rgb);
    let y = (yuv >> 16) as i32;
    let cr = ((yuv >> 8) & 0xFF) as i32 - 128;
    let cb = (yuv & 0xFF) as i32 - 128;
    let r_add = fix(1.402 * 255.0 / 224.0) * cr + 512;
    let g_add = -fix(0.34414 * 255.0 / 224.0) * cb - fix(0.71414 * 255.0 / 224.0) * cr + 512;
    let b_add = fix(1.772 * 255.0 / 224.0) * cb + 512;
    let y = (y - 16) * fix(255.0 / 219.0);
    let back = [r_add, g_add, b_add].map(|add| clip((y + add - 1024) >> 10) as u32);
    (back[0] << 16 | back[1] << 8 | back[2]) != rgb
  }))
}

/// A colour's luma and two chroma as movenc's `rgb_to_yuv` makes them of
/// its red, green and blue (`movenc.c` 7976–7988 in FFmpeg 9.0.1), packed
/// as it packs them: luma, then red chroma, then blue chroma, a byte each,
/// each clipped to its byte — which no colour of 8-bit channels passes:
/// luma lies within 16 to 235, chroma within 16 to 239.
fn rgb_to_yuv(rgb: u32) -> u32 {
  let [r, g, b] = [(rgb >> 16) & 0xFF, (rgb >> 8) & 0xFF, rgb & 0xFF].map(|c| c as i32);
  let clip = |v: i32| v.clamp(0, 255) as u32;
  let y = clip((16_000 + 257 * r + 504 * g + 98 * b) / 1000);
  let cb = clip((128_000 - 148 * r - 291 * g + 439 * b) / 1000);
  let cr = clip((128_000 + 439 * r - 368 * g - 71 * b) / 1000);
  (y << 16) | (cr << 8) | cb
}

/// The sixteen colours MP4's DVD subtitle writer makes of `config`'s
/// palette line, as it converts them ([`rgb_to_yuv`]), or `None` where it
/// writes none or fewer ([`dvd_sub_palette_colours`]): the palette its
/// `esds` carries (8037–8043).
fn dvd_sub_palette_yuv(config: &[u8]) -> Option<[u32; 16]> {
  let colours = dvd_sub_palette_colours(config).filter(|colours| colours.len() == 16)?;
  let mut converted = [0; 16];
  for (slot, &rgb) in converted.iter_mut().zip(&colours) {
    *slot = rgb_to_yuv(rgb);
  }
  Some(converted)
}

/// MPEG-4 ALS, which the base names no constant for.
const MP4ALS: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_MP4ALS as i32);

/// `FLAC_STREAMINFO_SIZE`, the one metadata block MP4's `dfLa` writes.
const FLAC_STREAMINFO_BYTES: usize = 34;

/// Whether MP4's `dOps` writes `config` — an Ogg OpusHead — without refusing
/// it (`mov_write_dops_tag`, `movenc.c` 877–910): its 19 bytes, and where
/// its channel mapping family (byte 18) is not 0, the table after them —
/// two bytes and one a channel (byte 9).
fn opus_head_written(config: &[u8]) -> bool {
  config.len() >= 19 && (config[18] == 0 || config.len() >= 21 + usize::from(config[9]))
}

/// Whether the header strings after the 12-byte signature of libavcodec's
/// TTML encoder's configuration parse as the TTML writer parses them
/// (`ttml_set_header_values_from_extradata`, `ttmlenc.c` 82–122): none, the
/// old form; or a terminated string followed by another.
fn ttml_header_strings(strings: &[u8]) -> bool {
  if strings.is_empty() {
    return true;
  }
  let Some(first) = strings.iter().position(|&byte| byte == 0) else {
    return false;
  };
  let rest = &strings[first + 1..];
  !rest.is_empty() && rest.contains(&0)
}

/// Whether MP4's video writer refuses the frame cropping `ticket`'s coded
/// side data states ([`crop_leaves_no_picture`]).
fn crops_away(ticket: &CodecTicket) -> bool {
  let crop = ticket
    .coded_side_data()
    .iter()
    .find(|entry| entry.kind() == AVPacketSideDataType::AV_PKT_DATA_FRAME_CROPPING as i32)
    .map(SideDataEntry::data);
  crop_leaves_no_picture(crop, ticket.width(), ticket.height())
}

/// Whether MP4's video writer refuses `crop`, frame cropping side data, on
/// a picture of `width` by `height` (`mov_write_video_tag`, `movenc.c`
/// 3024–3036): four little-endian 32-bit counts — top, bottom, left,
/// right — read from 16 bytes or more, whose left and right meet the
/// width, or top and bottom the height, compared as C compares a
/// `uint64_t` with an `int`.
fn crop_leaves_no_picture(crop: Option<&[u8]>, width: i32, height: i32) -> bool {
  let Some(crop) = crop.filter(|crop| crop.len() >= 16) else {
    return false;
  };
  let at = |offset: usize| {
    u64::from(u32::from_le_bytes([
      crop[offset],
      crop[offset + 1],
      crop[offset + 2],
      crop[offset + 3],
    ]))
  };
  let (top, bottom, left, right) = (at(0), at(4), at(8), at(12));
  left + right >= width as u64 || top + bottom >= height as u64
}

/// Whether Matroska's header reserved an AAC track's output sampling
/// frequency, whose configuration it states as `stated`: Matroska rewrites
/// the sampling frequency and the output one at its offset at every new
/// configuration, the output one its sampling frequency where the new
/// configuration states no other (`mkv_check_new_extra_data`,
/// `matroskaenc.c` 3065–3083 in FFmpeg 9.0.1) — but its header writes the
/// output one only where the stated configuration's parse gives an
/// extension sample rate, or where none is stated, which reserves it as
/// the track's sampling frequency, never zero (`get_aac_sample_rates`,
/// 1116–1150; 2129–2135; `mux.c` 238–241): elsewhere the rewrite runs 11
/// bytes over the elements after it, and the file reads back corrupt. A
/// stated configuration libavcodec does not parse fails the header
/// (1128–1132), and never reaches a packet.
fn aac_output_rate_reserved(stated: &[u8]) -> bool {
  stated.is_empty() || aac_extension_rate(stated).is_some_and(|rate| rate != 0)
}

/// Whether `config` is an MPEG-4 AudioSpecificConfig libavcodec parses
/// ([`aac_extension_rate`]).
fn audio_specific_config_parses(config: &[u8]) -> bool {
  aac_extension_rate(config).is_some()
}

/// An MPEG-4 AudioSpecificConfig's extension sample rate, as libavcodec
/// parses it with its sync extension read (`ff_mpeg4audio_get_config_gb`,
/// `mpeg4audio.c` 92–209; its entry point, 212–226, in FFmpeg 9.0.1) —
/// SBR's or PS's own (108–118), or a sync extension's of SBR whose flag is
/// set, scanned for bit by bit after the object type's own bits (184–200);
/// zero where neither is — or `None` where the parse fails: on no bytes,
/// on a channel configuration past its table of 15, or on an ALS
/// configuration short of 112 bits, without `ALS\0`, or of no sample rate
/// (32–57). Any other it reads to the end, zeros past it.
fn aac_extension_rate(config: &[u8]) -> Option<u32> {
  /// `ff_mpeg4audio_sample_rates`, its last three zero
  /// (`mpeg4audio_sample_rates.h` 30–33).
  const RATES: [u32; 16] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350, 0, 0,
    0,
  ];
  if config.is_empty() {
    return None;
  }
  let object_type = |bits: &mut Bits<'_>| match bits.read(5) {
    31 => 32 + bits.read(6),
    other => other,
  };
  let sample_rate = |bits: &mut Bits<'_>| match bits.read(4) {
    15 => bits.read(24),
    index => RATES[index as usize],
  };
  let show = |at: usize, count: u32| Bits { bytes: config, at }.read(count);
  let total = config.len() * 8;
  let mut bits = Bits {
    bytes: config,
    at: 0,
  };
  let mut object = object_type(&mut bits);
  sample_rate(&mut bits);
  if bits.read(4) >= 15 {
    return None;
  }
  // SBR, or PS but for the MP3onMP4 draft's signature (108–110).
  let explicit = (object == 5
    || (object == 29 && !(show(bits.at, 3) & 0x03 != 0 && show(bits.at, 9) & 0x3F == 0)))
    .then(|| {
      let rate = sample_rate(&mut bits);
      object = object_type(&mut bits);
      if object == 22 {
        bits.skip(4);
      }
      rate
    });
  if object == 36 {
    bits.skip(5);
    if show(bits.at, 24) != 0x0041_4C53 {
      bits.skip(24);
    }
    let left = total as i64 - bits.at as i64;
    if left < 112 || bits.read(32) != 0x414C_5300 {
      return None;
    }
    // The sample rate, as the `int` it is stored in; the samples, then the
    // channels.
    if bits.read(32) as i32 <= 0 {
      return None;
    }
    bits.skip(48);
  }
  if let Some(rate) = explicit {
    return Some(rate);
  }
  match object {
    1..=4 | 17 | 23 | 39 => bits.skip(1),
    42 => {
      if bits.read(5) == 0x1F {
        bits.skip(24);
      }
      bits.skip(3);
    }
    _ => {}
  }
  while total.saturating_sub(bits.at) > 15 {
    if show(bits.at, 11) == 0x2B7 {
      bits.skip(11);
      return Some(if object_type(&mut bits) == 5 && bits.read(1) == 1 {
        sample_rate(&mut bits)
      } else {
        0
      });
    }
    bits.skip(1);
  }
  Some(0)
}

/// Whether `family`'s header refuses `codec`, though the muxer's query
/// admits it ([`MuxOpenError::CodecNotCarried`]): MP4 writes TrueHD only
/// as an experiment, and refuses it otherwise (`mov_init`, `movenc.c`
/// 8580–8587 in FFmpeg 9.0.1); Matroska and WebM do not yet write ATRAC3,
/// Cook, RealAudio 2.0, SIPR or RealVideo 1.0, 2.0 and 3.0 (`mkv_init`,
/// `matroskaenc.c` 3518–3530).
fn header_refuses(family: Family, codec: CodecId) -> bool {
  match family {
    Family::Mp4 => codec == CodecId::TRUEHD,
    Family::Matroska | Family::WebM => [
      CodecId::ATRAC3,
      CodecId::COOK,
      CodecId::RA_288,
      CodecId::SIPR,
      CodecId::RV10,
      CodecId::RV20,
      CodecId::RV30,
    ]
    .contains(&codec),
    Family::Other => false,
  }
}

/// Whether `extradata` is Annex B — starts with a 3- or 4-byte start code
/// — as MP4 and Matroska judge an HEVC or VVC configuration
/// (`movenc.c` 7108–7140; `matroskaenc.c` 3575–3580).
fn annex_b(extradata: &[u8]) -> bool {
  extradata.starts_with(&[0, 0, 1]) || extradata.starts_with(&[0, 0, 0, 1])
}

/// Whether `family` rewrites a track of `codec` whose configuration is
/// `extradata` from Annex B to length prefixes ([`Rewrite::LengthPrefixed`]).
/// MP4 reads an H.264 or LCEVC configuration whose first byte is not 1 —
/// an `avcC`'s version — as Annex B (`movenc.c` 7087–7089, 7141–7142), and
/// an HEVC or VVC one longer than 6 bytes opening on a start code
/// (7108–7109, 7129–7130); Matroska an H.264 one opening on a start code,
/// an HEVC one so longer than 6 bytes, a VVC one 6 or more
/// (`matroskaenc.c` 3574–3582).
fn length_prefixed(family: Family, codec: CodecId, extradata: &[u8]) -> bool {
  match family {
    Family::Mp4 => match codec {
      c if c == CodecId::H264 || c == CodecId::LCEVC => {
        extradata.first().is_some_and(|&first| first != 1)
      }
      c if c == CodecId::HEVC || c == CodecId::VVC => extradata.len() > 6 && annex_b(extradata),
      _ => false,
    },
    Family::Matroska | Family::WebM => match codec {
      c if c == CodecId::H264 => annex_b(extradata),
      c if c == CodecId::HEVC => extradata.len() > 6 && annex_b(extradata),
      c if c == CodecId::VVC => extradata.len() >= 6 && annex_b(extradata),
      _ => false,
    },
    Family::Other => false,
  }
}

/// A track whose configuration record and whose packets' length prefixes
/// this muxer makes itself, of the Annex B its caller states
/// (findit-studio/mediaio#94; [`nal`]): an H.264, HEVC or VVC track of the
/// MOV family, Matroska, WebM or FLV, which libavformat is handed in the
/// form it converts nothing of — the stream's extradata the record, each
/// packet its units behind their lengths — so that its own conversion, its
/// dynamic buffers and their unanswered failures (rows A4, A22, A26 and A27
/// of the census) are never reached.
///
/// The file is the one FFmpeg's conversion writes, byte for byte, but
/// where the record holds the standard and FFmpeg's writer does not
/// (`mediaspine::nal::record`; see [the module](self)). What the record's
/// writers do with it and what the write audit expects of it are judged of
/// the record ([`handed_writes`], [`flv_record_bytes`],
/// [`audit::Carried::Made`]); every other rule of the track's reads the
/// configuration as its caller stated it, Annex B, and counts the packets
/// as rewritten ([`length_prefixed`], [`flv_rewrites`],
/// [`mp4_sample_bytes`]).
/// libavformat holds the records, and compares two configurations as their
/// records; where the muxer mirrors that comparison, it compares the
/// records too ([`nal::Form::same`]; [`record_identity`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct OwnRecords {
  /// The record the track's configuration is made into.
  form: nal::Form,
  /// Whether a packet's new extradata reaches a writer of the container's,
  /// and is made a record of in its turn: the MOV family's, a new sample
  /// description (`movenc.c` 7046–7074), and FLV's, a new sequence header
  /// (`flvenc.c` 1250–1264). Matroska and WebM ignore an H.264, HEVC or
  /// VVC track's (`mkv_check_new_extra_data`, `matroskaenc.c` 3114–3118),
  /// and take it as it is.
  converts_new: bool,
}

impl OwnRecords {
  /// The track of `codec`'s stream in `audited`, of `family`, where its
  /// record and its packets' rewrite are this muxer's: an H.264, HEVC or
  /// VVC track whose configuration opens on a start code and is one the
  /// container converts by — the one [`length_prefixed`] reads as Annex B,
  /// and FLV's every one that does not open as a record does
  /// ([`flv_rewrites`]); FLV's track of a record too, for the Annex B
  /// configuration a packet may bring it. FLV's track of one of fewer than
  /// 6 bytes is refused at open, of the writer's mirror ([`Self::makes`]).
  ///
  /// Left to libavformat, as they were: a track of no configuration, which
  /// states nothing to make a record of — FLV's `extract_extradata` makes
  /// its own inside libavformat; an H.264 configuration that is neither a
  /// record nor Annex B, which MP4 and FLV write as it is and rewrite the
  /// packets by (`avc.c` 43–48); MP4's HEVC handed the multilayer flag,
  /// whose `lhvC` this muxer does not make (`multilayer`); and LCEVC.
  fn of(
    (family, audited): (Family, Audited),
    codec: &StreamCodec,
    multilayer: bool,
  ) -> Option<Self> {
    Self::stated(
      (family, audited),
      (codec.codec(), codec.codec_tag(), codec.extradata()),
      multilayer,
    )
  }

  /// [`Self::of`] the timed track `description`, as its caller states it —
  /// what the open judges the track by, before its stream is added — whose
  /// writers are handed the record this muxer makes, not the Annex B
  /// stated; none where the open's hook leaves the conversion to
  /// libavformat (`converts`).
  fn of_track<D: AsRef<[u8]>>(
    (family, audited): (Family, Audited),
    description: &TrackDescription<Ffmpeg, D, CodecTicket>,
    converts: bool,
  ) -> Option<Self> {
    if converts {
      return None;
    }
    Self::stated(
      (family, audited),
      (
        description.codec(),
        description.side_data().codec_tag(),
        stream_extradata(description),
      ),
      handed_multilayer((family, audited), Road::Timed, description),
    )
  }

  /// [`Self::of`] the stream of `id`, of the codec tag `tag` and the
  /// configuration `config`.
  fn stated(
    (family, audited): (Family, Audited),
    (id, tag, config): (CodecId, u32, &[u8]),
    multilayer: bool,
  ) -> Option<Self> {
    let flv = audited == Audited::Flv;
    let mp4 = family == Family::Mp4;
    let converted = if flv {
      !config.is_empty() && (!flv_rewrites(id, config) || annex_b(config))
    } else {
      length_prefixed(family, id, config) && annex_b(config)
    };
    if !converted {
      return None;
    }
    let form = match id {
      id if id == CodecId::H264 => nal::Form::Avcc,
      id if id == CodecId::HEVC && !(mp4 && multilayer) => nal::Form::Hvcc {
        complete: mp4 && hvc1(audited, tag),
      },
      id if id == CodecId::VVC => nal::Form::Vvcc {
        complete: flv || (mp4 && vvc1(audited, tag)),
      },
      _ => return None,
    };
    Some(Self {
      form,
      converts_new: mp4 || flv,
    })
  }

  /// Whether this muxer makes the record of `config` — a track's stated
  /// configuration, or a packet's new one — rather than the container's
  /// writer: an Annex B one of 6 bytes or more, which every writer reads.
  /// `hvcC`'s and `vvcC`'s refuse one of fewer unread (`hevc.c` 1300–1302,
  /// `vvc.c` 886–888), and `avcC`'s one of 6 or fewer (`avc.c` 40–41), too
  /// short to hold the SPS and PPS its record is made of; the pure layer
  /// makes an incomplete `hvcC` of no array of a configuration of no unit,
  /// which the writer, handed it, would write. So such a configuration is
  /// judged as the writer is handed it, and refused in every container as
  /// it was (review 2, 12): MP4's and Matroska's tracks of one are
  /// libavformat's ([`length_prefixed`]); FLV's, and a packet's, are
  /// judged so ([`Self::made_len`], which [`handed_writes`] and Matroska's
  /// judgement ask) — the one gate, which the open and the packet pass
  /// before any record is made, sized or folded of the configuration, so
  /// that none is of one it refuses.
  fn makes(config: &[u8]) -> bool {
    config.len() >= 6 && annex_b(config)
  }

  /// The length of the record this muxer makes of `config`, where it makes
  /// one ([`Self::makes`]) and the pure layer does: what the writer is
  /// handed in `config`'s stead.
  fn made_len(own: Option<Self>, config: &[u8]) -> Option<usize> {
    own
      .filter(|_| Self::makes(config))
      .and_then(|own| own.form.record(config).ok())
      .map(|record| record.len())
  }
}

/// What `writer` does with the configuration libavformat holds of a
/// track's stated one, `config`. Of a track whose records are this
/// muxer's (`own`), where it makes one of `config`, that record, which the
/// writer is handed ([`records::Writer::writes_made`]): so that what
/// FFmpeg's Annex B conversion alone refuses, a conversion that is never
/// run, refuses nothing here — an HEVC SPS of 32 long-term reference
/// pictures, which the pure layer takes and `hvcC`'s writer parses only
/// of Annex B (`hevc.c` 749–751, 917–919). Else `config` itself
/// ([`records::Writer::writes`]): the track's whose records are
/// libavformat's; a configuration the writer is handed as it is, of fewer
/// than 6 bytes or no Annex B ([`OwnRecords::makes`]); an HEVC
/// configuration of a layer above the base, whose record libavformat's
/// writer makes; and one the pure layer makes no record of, refused by
/// name besides, at the stream's creation and at the packet.
fn handed_writes(own: Option<OwnRecords>, writer: Writer, config: &[u8]) -> Wrote {
  match OwnRecords::made_len(own, config) {
    Some(len) => writer.writes_made(config, len),
    None => writer.writes(config),
  }
}

/// A configuration's size and fold as libavformat holds it, which FLV
/// compares a new one with (`flvenc.c` 1259; [`FlvMirror`]): of an Annex B
/// configuration of a track whose records are this muxer's, the record's —
/// folded as it is written, never held; of any other, its own.
fn record_identity(own: Option<OwnRecords>, codec: CodecId, config: &[u8]) -> (u64, u64) {
  if let Some(own) = own
    && flv_rewrites(codec, config)
    && let Ok(record) = own.form.record(config)
  {
    let mut fold = CONFIG_SEED;
    record.feed(|bytes| fold = config_fold(fold, bytes));
    return (record.len() as u64, fold);
  }
  (config.len() as u64, config_fold(CONFIG_SEED, config))
}

/// Whether Matroska writes a default duration for a timed track of `kind`
/// whose stream libavformat holds as `stream`, at `frame_rate`
/// (`matroskaenc.c` 2058–2065, 2119–2124): a video track's of its
/// `avg_frame_rate` — the base's of the track's frame rate — where its
/// numerator and denominator are above zero, its `r_frame_rate`, which the
/// base leaves unset, else; an audio track's of libavcodec's count of a
/// frame's samples of no bytes, else of its frame size, where not zero
/// (R21's census of durations: exactly, the video rate's denominator and
/// no sample rate judged as Matroska judges them). A subtitle's duration is
/// written with every block (2895–2898), as if it had one.
fn default_duration(kind: TrackKind, stream: &StreamCodec, frame_rate: Option<Timebase>) -> bool {
  match kind {
    TrackKind::Video => frame_rate.is_some_and(|rate| rate.num() > 0 && rate.den().get() > 0),
    TrackKind::Audio => stream.frame_duration() != 0 || stream.frame_size() != 0,
    _ => true,
  }
}

/// What `audited`, of `family`, does to the packets of a timed track of
/// `codec` whose stream holds `extradata`, with or without a
/// [`default_duration`] — the packet-rule table's rows reported at open, in
/// the table's order, then table H's field rows. MP4's durations are
/// reported as they are lost, while writing.
fn rewrites(
  (family, audited, kind): (Family, Audited, TrackKind),
  codec: CodecId,
  extradata: &[u8],
  default_duration: bool,
) -> impl Iterator<Item = Rewrite> {
  let written = audited.written(kind, codec);
  let mp4 = family == Family::Mp4;
  let matroska = family == Family::Matroska;
  let either_matroska = matroska || family == Family::WebM;
  // FLV's rewrite is its configuration's at open ([`flv_rewrites`]); a
  // packet whose new extradata — the caller's, or `extract_extradata`'s —
  // turns it on reports it there.
  let annex = length_prefixed(family, codec, extradata)
    || (audited == Audited::Flv && flv_rewrites(codec, extradata));
  let ttml_encoder = extradata.starts_with(b"lavc-ttmlenc");
  [
    (annex, Rewrite::LengthPrefixed),
    (
      (mp4 || either_matroska) && codec == CodecId::AV1,
      Rewrite::ObusFiltered,
    ),
    (
      mp4 && (codec == CodecId::AC3 || codec == CodecId::EAC3),
      Rewrite::Ac3Parsed,
    ),
    (mp4 && codec == CodecId::MOV_TEXT, Rewrite::CueEnds),
    (
      mp4 && codec == CodecId::TTML && ttml_encoder,
      Rewrite::ParagraphsJoined,
    ),
    (
      mp4 && codec == CodecId::DVD_SUBTITLE && dvd_sub_palette(extradata) == Some(false),
      Rewrite::Configuration,
    ),
    (
      mp4 && codec == CodecId::DVD_SUBTITLE && dvd_sub_palette(extradata) == Some(true),
      Rewrite::PaletteMoved,
    ),
    (
      mp4 && (codec == CodecId::VC1 || codec == CodecId::TRUEHD),
      Rewrite::SyncFromBitstream,
    ),
    (either_matroska && !default_duration, Rewrite::Durations),
    (
      matroska && codec == CodecId::WAVPACK,
      Rewrite::WavPackHeaders,
    ),
    (
      (audited == Audited::Adts || (audited == Audited::MpegTs && codec == CodecId::AAC))
        && !extradata.is_empty()
        && adts_configuration(extradata).is_some_and(|rebuilt| rebuilt.rebuilt != extradata),
      Rewrite::AdtsHeaders,
    ),
    (
      audited == Audited::MpegTs && [CodecId::H264, CodecId::HEVC, CodecId::VVC].contains(&codec),
      Rewrite::AccessUnitDelimiters,
    ),
    (
      written.is_some_and(|written| !written.pts && !written.dts),
      Rewrite::Timeline,
    ),
    (
      written.is_some_and(|written| (written.pts || written.dts) && !written.duration),
      Rewrite::Durations,
    ),
    (
      written.is_some_and(|written| !written.key) && !codec.intra_only(),
      Rewrite::SyncFromBitstream,
    ),
  ]
  .into_iter()
  .filter_map(|(applies, rewrite)| applies.then_some(rewrite))
}

/// What `road` drops of `description` in `family`, in the report's
/// order: the whole attachment where it is not written; else, by the
/// report table ([`kept`]), an attachment's filename and MIME type, the
/// language and the disposition flags the road keeps no field for.
fn losses<D: AsRef<[u8]>>(
  (family, audited): (Family, Audited),
  road: Road,
  track: TrackIndex,
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
) -> Vec<Uncarried> {
  if road == Road::NotWritten {
    return vec![Uncarried::Attachment { track }];
  }
  let kept = match audited.kept_for(description) {
    Some(kept) => kept,
    None => kept(
      (family, audited),
      road,
      description.kind(),
      description.codec(),
      description.disposition(),
    ),
  };
  let mut lost = Vec::new();
  if let Some(file) = description.file() {
    if let Some(filename) = file.filename()
      && !kept.filename
    {
      lost.push(Uncarried::Filename {
        track,
        filename: filename.clone(),
      });
    }
    if let Some(mime_type) = file.mime_type()
      && !kept.mime_type
    {
      lost.push(Uncarried::MimeType {
        track,
        mime_type: mime_type.clone(),
      });
    }
  }
  if let Some(tag) = description.language()
    && !kept.language.keeps(tag.as_str())
  {
    lost.push(Uncarried::Language {
      track,
      tag: tag.clone(),
    });
  }
  let back =
    read_back(family, road, description, kept.flags) | mpeg_ts_read_back(audited, description);
  let mut flags = description.disposition().difference(kept.flags | back);
  // MP4's `lhvC`, which its multilayer flag reads back of, not written:
  // a stream of no layer's units past the base's under `hvc1`, whose
  // arrays it holds complete (R11, ruling 1; [`records::lhvc`]).
  if handed_multilayer((family, audited), road, description)
    && !records::lhvc(
      stream_extradata(description),
      hvc1(audited, description.side_data().codec_tag()),
    )
    .whole()
  {
    flags |= MULTILAYER;
  }
  if !flags.is_empty() {
    lost.push(Uncarried::Disposition { track, flags });
  }
  let added = back.difference(description.disposition());
  if !added.is_empty() {
    lost.push(Uncarried::DispositionAdded {
      track,
      flags: added,
    });
  }
  // FLV's coded side data its reader rebuilds otherwise (R12, Codex R11).
  if audited == Audited::Flv
    && road == Road::Timed
    && description.kind() == TrackKind::Video
    && [CodecId::HEVC, CodecId::AV1, CodecId::VP9, CodecId::VVC].contains(&description.codec())
  {
    for entry in description.side_data().coded_side_data() {
      if let Some(read_back) = flv_coded_read_back(entry.kind(), entry.data()) {
        lost.push(Uncarried::CodedSideData {
          track,
          kind: entry.kind(),
          name: packet_side_data_name(entry.kind()),
          read_back,
        });
      }
    }
  }
  lost
}

/// The flags `road` reads `description` back with in `family`, whether it
/// declared them or not — table E of the census: MP4's cover reads back as
/// an attached picture (`mov_write_covr`, `movenc.c` 4815–4839), and so
/// does a Matroska attachment whose MIME type opens with an image type its
/// reader turns into one — GIF, JPEG, PNG or TIFF (`mkv_image_mime_tags`,
/// `matroskadec.c` 817–824, read at 3524–3533; `ff_add_attached_pic`,
/// `demux_utils.c` 107–140); MP4 writes one DASH role for the hearing
/// impaired and captions, and one for the visual impaired and
/// descriptions, for either flag of the pair, and its reader reads each
/// role back as both (`mov_write_track_kinds`, `movenc.c` 4338–4356;
/// `isom.c` 450–462; `mov.c` 8994–9004). `kept` is what the road writes of
/// the declared flags ([`kept`]).
fn read_back<D>(
  family: Family,
  road: Road,
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
  kept: TrackDisposition,
) -> TrackDisposition {
  use TrackDisposition as F;
  match (family, road) {
    (_, Road::Cover) => F::ATTACHED_PIC,
    (Family::Matroska, Road::Attachment)
      if description
        .file()
        .and_then(|file| file.mime_type())
        .map(Utf8Bytes::as_str)
        .or_else(|| matroska_mime_type(description.codec()))
        .is_some_and(|mime| {
          ["image/gif", "image/jpeg", "image/png", "image/tiff"]
            .iter()
            .any(|image| mime.starts_with(image))
        }) =>
    {
      F::ATTACHED_PIC
    }
    (Family::Mp4, Road::Timed) => {
      let written = description.disposition().intersection(kept);
      [
        F::HEARING_IMPAIRED | F::CAPTIONS,
        F::VISUAL_IMPAIRED | F::DESCRIPTIONS,
      ]
      .into_iter()
      .filter(|role| written.intersects(*role))
      .fold(F::empty(), |back, role| back | role)
    }
    _ => F::empty(),
  }
}

/// What a road keeps of a track's own fields in a container: one row of
/// the report table (see [the module](self)), which the report and the
/// stream's disposition both read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Kept {
  filename: bool,
  mime_type: bool,
  language: LanguageRule,
  flags: TrackDisposition,
}

/// Which languages a road writes so that they read back as themselves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LanguageRule {
  /// Any, as given.
  AsGiven,
  /// A Matroska or WebM track entry's: as given, but an empty tag is
  /// written as `und` (`matroskaenc.c` 1967–1969) and `und` reads back as
  /// none (`matroskadec.c` 3280–3281).
  Determined,
  /// MP4's packed code: exactly three bytes in `0x60..=0x7F` that pack
  /// and unpack to themselves — not a first byte of `0x60`, which packs
  /// below `0x400` and unpacks through the Macintosh table, and not
  /// `0x7F7F7F`, which packs to "unspecified" (`isom.c` 233–280;
  /// `movenc.c` 8455–8458). An empty tag is written as `und`.
  Packed,
  /// MPEG-TS's audio: the codes its ISO 639 descriptor writes of the tag
  /// ([`mpeg_ts_iso639_codes`]), read back joined by commas — a tag that
  /// reads back as itself where it is its codes so joined, `eng,fra` among
  /// them; a shorter one written as `und`.
  Iso639Codes,
  /// MPEG-TS's DVB subtitles and teletext: the codes their descriptors
  /// write of the tag ([`mpeg_ts_dvb_codes`]), read back joined by commas;
  /// a shorter one written as `und`.
  DvbCodes,
  /// MOV's: a tag the Macintosh language table holds, written as its code
  /// and read back as the table's first entry of it — itself; any other
  /// written as "unspecified", which reads back as none
  /// (`ff_mov_iso639_to_lang`, `isom.c` 233–258, 260–280, 91–231;
  /// `movenc.c` 8455–8458).
  Macintosh,
  /// None.
  Dropped,
}

impl LanguageRule {
  /// Whether the road writes `tag` so that it reads back as `tag`.
  fn keeps(self, tag: &str) -> bool {
    match self {
      Self::AsGiven => true,
      Self::Determined => !tag.is_empty() && tag != "und",
      Self::Packed => {
        let bytes = tag.as_bytes();
        bytes.len() == 3
          && bytes.iter().all(|byte| (0x60..=0x7F).contains(byte))
          && bytes[0] != 0x60
          && bytes != [0x7F; 3]
      }
      Self::Iso639Codes => {
        tag.len() >= 3 && mpeg_ts_iso639_codes(tag.as_bytes()).join(&b","[..]) == tag.as_bytes()
      }
      Self::DvbCodes => {
        tag.len() >= 3 && mpeg_ts_dvb_codes(tag.as_bytes()).join(&b","[..]) == tag.as_bytes()
      }
      Self::Macintosh => !tag.is_empty() && MAC_LANGUAGES.contains(&tag),
      Self::Dropped => false,
    }
  }
}

/// The Macintosh language table's tags, by code (`mov_mdhd_language_map`,
/// `isom.c` 91–231): a code's entry empty where it names none.
const MAC_LANGUAGES: [&str; 139] = [
  "eng", "fra", "ger", "ita", "dut", "sve", "spa", "dan", "por", "nor", "heb", "jpn", "ara", "fin",
  "gre", "ice", "mlt", "tur", "hr ", "chi", "urd", "hin", "tha", "kor", "lit", "pol", "hun", "est",
  "lav", "smi", "fo ", "per", "rus", "chi", "", "iri", "alb", "ron", "ces", "slk", "slv", "yid",
  "sr ", "mac", "bul", "ukr", "bel", "uzb", "kaz", "aze", "aze", "arm", "geo", "mol", "kir", "tgk",
  "tuk", "mon", "", "pus", "kur", "kas", "snd", "tib", "nep", "san", "mar", "ben", "asm", "guj",
  "pa ", "ori", "mal", "kan", "tam", "tel", "sin", "bur", "khm", "lao", "vie", "ind", "tgl", "may",
  "may", "amh", "tir", "orm", "som", "swa", "kin", "run", "nya", "mlg", "epo", "", "", "", "", "",
  "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "", "",
  "", "", "", "", "wel", "baq", "cat", "lat", "que", "grn", "aym", "tat", "uig", "dzo", "jav",
];

/// The duration libavformat hands a packet that states none — a negative
/// one zeroed first — as a track's rules take it (`guess_pkt_duration`,
/// `mux.c` 605–633 in FFmpeg 9.0.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Guess {
  /// A video track's, in its ticks — a frame at the frame rate
  /// libavformat holds as the stream's (`avg_frame_rate`, which the base
  /// sets of the track's), or a tick where the time base is a millisecond
  /// or coarser — the same for every packet; a track of another kind but
  /// audio, none.
  Fixed(i64),
  /// An audio track's: libavcodec's count of each packet's samples, of the
  /// stream's parameters and the packet's size
  /// (`av_get_audio_frame_duration2`, `libavcodec/utils.c` 578–833), at
  /// the stream's sample rate — asked of libavformat's own stream at the
  /// packet's judgment ([`Output::guessed_audio_duration`]), exactly (R21,
  /// Codex R20 2).
  Audio,
}

/// How libavformat guesses the duration of a packet of `kind` that states
/// none, in ticks of `time_base` ([`Guess`]; `guess_pkt_duration`, `mux.c`
/// 605–633 in FFmpeg 9.0.1), of a stream of the frame rate `frame_rate`
/// (its `avg_frame_rate`, which the base sets of the track's): libavcodec's
/// count of an audio packet's samples; a video frame at the frame rate,
/// rounded to the nearest, where both its parts are above zero, else a
/// tick where the time base is a millisecond or coarser; none of another
/// kind.
fn guessed_duration(kind: TrackKind, time_base: Timebase, frame_rate: Option<Timebase>) -> Guess {
  let (num, den) = (
    i128::from(time_base.num()),
    i128::from(time_base.den().get()),
  );
  match kind {
    TrackKind::Audio => Guess::Audio,
    TrackKind::Video => match frame_rate.filter(|rate| rate.num() > 0 && rate.den().get() > 0) {
      // `av_rescale_q(1, av_inv_q(avg_frame_rate), time_base)`.
      Some(rate) => Guess::Fixed(rescale_nearest(
        i128::from(rate.den().get()) * den,
        1,
        i128::from(rate.num()) * num,
      )),
      None if num * 1000 > den => Guess::Fixed(1),
      None => Guess::Fixed(0),
    },
    _ => Guess::Fixed(0),
  }
}

/// MPEG-TS's codecs the base names no constants for.
const DVB_SUBTITLE: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_DVB_SUBTITLE as i32);
const DVB_TELETEXT: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_DVB_TELETEXT as i32);
const ARIB_CAPTION: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_ARIB_CAPTION as i32);

/// The codecs MPEG-TS writes so that its reader names them again — a
/// stream type of their own, or a registration or other descriptor — every
/// other written as private data "that may not be recognized upon
/// reading" (`get_dvb_stream_type`, `mpegtsenc.c` 352–455).
const MPEG_TS_CODECS: [ffmpeg_next::ffi::AVCodecID; 27] = {
  use ffmpeg_next::ffi::AVCodecID as Id;
  [
    Id::AV_CODEC_ID_MPEG1VIDEO,
    Id::AV_CODEC_ID_MPEG2VIDEO,
    Id::AV_CODEC_ID_MPEG4,
    Id::AV_CODEC_ID_H264,
    Id::AV_CODEC_ID_HEVC,
    Id::AV_CODEC_ID_VVC,
    Id::AV_CODEC_ID_CAVS,
    Id::AV_CODEC_ID_AVS2,
    Id::AV_CODEC_ID_AVS3,
    Id::AV_CODEC_ID_DIRAC,
    Id::AV_CODEC_ID_VC1,
    Id::AV_CODEC_ID_MP2,
    Id::AV_CODEC_ID_MP3,
    Id::AV_CODEC_ID_AAC,
    Id::AV_CODEC_ID_AAC_LATM,
    Id::AV_CODEC_ID_AC3,
    Id::AV_CODEC_ID_EAC3,
    Id::AV_CODEC_ID_DTS,
    Id::AV_CODEC_ID_TRUEHD,
    Id::AV_CODEC_ID_OPUS,
    Id::AV_CODEC_ID_S302M,
    Id::AV_CODEC_ID_TIMED_ID3,
    Id::AV_CODEC_ID_SMPTE_2038,
    Id::AV_CODEC_ID_SMPTE_KLV,
    Id::AV_CODEC_ID_DVB_SUBTITLE,
    Id::AV_CODEC_ID_DVB_TELETEXT,
    Id::AV_CODEC_ID_ARIB_CAPTION,
  ]
};

/// Whether MPEG-TS's PMT describes an Opus stream's channels: its OpusHead's
/// mapping family 0 of up to two, family 1 of up to eight in Vorbis's order
/// or its own, or none stated for up to two (`mpegts_write_pmt`,
/// `mpegtsenc.c` 607–679) — any other written as an unknown mapping, which
/// its reader cannot decode by.
fn mpeg_ts_opus_mapped(extradata: &[u8], channels: i32) -> bool {
  const COUPLED: [u8; 9] = [1, 0, 1, 1, 2, 2, 2, 3, 3];
  const MAP_A: [[u8; 8]; 8] = [
    [0, 0, 0, 0, 0, 0, 0, 0],
    [0, 1, 0, 0, 0, 0, 0, 0],
    [0, 2, 1, 0, 0, 0, 0, 0],
    [0, 1, 2, 3, 0, 0, 0, 0],
    [0, 4, 1, 2, 3, 0, 0, 0],
    [0, 4, 1, 2, 3, 5, 0, 0],
    [0, 4, 1, 2, 3, 5, 6, 0],
    [0, 6, 1, 2, 3, 4, 5, 7],
  ];
  let Ok(ch) = usize::try_from(channels) else {
    return false;
  };
  if extradata.len() < 19 {
    return ch <= 2;
  }
  match extradata[18] {
    0 => ch <= 2,
    1 if (1..=8).contains(&ch) && extradata.len() >= 21 + ch => {
      let map = &extradata[21..21 + ch];
      (usize::from(extradata[19]) == ch - usize::from(COUPLED[ch])
        && extradata[20] == COUPLED[ch]
        && map == &MAP_A[ch - 1][..ch])
        || (ch >= 2
          && usize::from(extradata[19]) == ch
          && extradata[20] == 0
          && map.iter().copied().eq(0..ch as u8))
    }
    _ => false,
  }
}

/// The bytes MPEG-TS's PMT takes for a stream: its entry's 5 and its
/// descriptors (`mpegts_write_pmt`, `mpegtsenc.c` 558–848) — AC-3's,
/// E-AC-3's and SMPTE 302M's registration, Opus's registration and channel
/// descriptor, an audio stream's ISO 639 descriptor of 4 bytes a code it
/// writes ([`mpeg_ts_iso639_written`]), a DVB subtitle's of 8 bytes and a
/// teletext's of 5 a code ([`mpeg_ts_dvb_codes`]), ARIB captions', a video
/// codec's registration, KLV's, SMPTE 2038's and timed ID3's.
fn mpeg_ts_pmt_bytes<D: AsRef<[u8]>>(
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
) -> usize {
  use ffmpeg_next::ffi::AVCodecID as Id;
  let codec = description.codec();
  let is = |id: Id| codec == CodecId::from_raw(id as i32);
  let codes = || mpeg_ts_dvb_codes(mpeg_ts_language(description)).len();
  5 + match description.kind() {
    TrackKind::Audio => {
      let registration =
        if is(Id::AV_CODEC_ID_AC3) || is(Id::AV_CODEC_ID_EAC3) || is(Id::AV_CODEC_ID_S302M) {
          6
        } else if codec == CodecId::OPUS {
          10
        } else {
          0
        };
      // The descriptor's tag and length, removed where no code is written
      // (720–721).
      let codes = mpeg_ts_iso639_written(description).len();
      registration + if codes == 0 { 0 } else { 2 + 4 * codes }
    }
    TrackKind::Subtitle if codec == DVB_SUBTITLE => 2 + 8 * codes(),
    TrackKind::Subtitle if codec == DVB_TELETEXT => 2 + 5 * codes(),
    TrackKind::Subtitle if codec == ARIB_CAPTION => 8,
    TrackKind::Video
      if is(Id::AV_CODEC_ID_DIRAC)
        || is(Id::AV_CODEC_ID_VC1)
        || codec == CodecId::HEVC
        || is(Id::AV_CODEC_ID_CAVS)
        || is(Id::AV_CODEC_ID_AVS2)
        || is(Id::AV_CODEC_ID_AVS3) =>
    {
      6
    }
    TrackKind::Data if is(Id::AV_CODEC_ID_SMPTE_KLV) || is(Id::AV_CODEC_ID_SMPTE_2038) => 6,
    TrackKind::Data if is(Id::AV_CODEC_ID_TIMED_ID3) => 15,
    _ => 0,
  }
}

/// The first track MPEG-TS's PMT has no room for: one that starts past its
/// section's 988 bytes, written undeclared, or that makes it pass 1012,
/// which `mpegts_write_section1` refuses, the PMT not written at all
/// (`mpegtsenc.c` 216–222, 562–565, 845–848).
fn mpeg_ts_pmt_overflow<D: AsRef<[u8]>>(
  tracks: &[TrackDescription<Ffmpeg, D, CodecTicket>],
  roads: &[Road],
) -> Option<TrackIndex> {
  let mut at = 4;
  for (index, (description, road)) in tracks.iter().zip(roads).enumerate() {
    if *road != Road::Timed {
      continue;
    }
    at += mpeg_ts_pmt_bytes(description);
    if at - mpeg_ts_pmt_bytes(description) > 988 || at > 1012 {
      return Some(TrackIndex::new(index));
    }
  }
  None
}

/// The language MPEG-TS's PMT writes a stream's descriptors of: its tag,
/// or `und` for a tag of fewer than three bytes or none (`mpegts_write_pmt`,
/// `mpegtsenc.c` 541–543).
fn mpeg_ts_language<D>(description: &TrackDescription<Ffmpeg, D, CodecTicket>) -> &[u8] {
  match description.language().map(|tag| tag.as_str().as_bytes()) {
    Some(tag) if tag.len() >= 3 => tag,
    _ => b"und",
  }
}

/// The first of an audio stream's clean-effects, hearing-impaired and
/// visual-impaired flags, which MPEG-TS's ISO 639 descriptor writes as
/// each code's audio type (`mpegtsenc.c` 708–715).
fn mpeg_ts_audio_type(declared: TrackDisposition) -> TrackDisposition {
  use TrackDisposition as F;
  [F::CLEAN_EFFECTS, F::HEARING_IMPAIRED, F::VISUAL_IMPAIRED]
    .into_iter()
    .find(|flag| declared.contains(*flag))
    .unwrap_or(F::empty())
}

/// The codes MPEG-TS's ISO 639 descriptor writes of `language`, in order
/// (`mpegts_write_pmt`, `mpegtsenc.c` 696–719): each run before a comma of
/// three bytes, or three bytes left in all — any other run skipped — and 63
/// at most, the descriptor's `255 / 4 * 4` bytes; the reader joins them by
/// commas (`mpegts.c` 2257–2283).
fn mpeg_ts_iso639_codes(language: &[u8]) -> Vec<&[u8]> {
  let mut codes = Vec::new();
  let mut rest = language;
  while codes.len() < 255 / 4 {
    let next = rest.iter().position(|&byte| byte == b',');
    if rest.len() == 3 || next == Some(3) {
      codes.push(&rest[..3]);
    }
    match next {
      Some(at) => rest = &rest[at + 1..],
      None => break,
    }
  }
  codes
}

/// The codes an audio stream's ISO 639 descriptor writes: of its language
/// where its tag is three bytes or more, or a clean-effects,
/// hearing-impaired or visual-impaired flag asks for one; none else
/// (`mpegtsenc.c` 686–722).
fn mpeg_ts_iso639_written<D>(description: &TrackDescription<Ffmpeg, D, CodecTicket>) -> Vec<&[u8]> {
  let stated = description
    .language()
    .is_some_and(|tag| tag.as_str().len() >= 3);
  if stated || !mpeg_ts_audio_type(description.disposition()).is_empty() {
    mpeg_ts_iso639_codes(mpeg_ts_language(description))
  } else {
    Vec::new()
  }
}

/// The codes MPEG-TS's DVB subtitle and teletext descriptors write of
/// `language` (`mpegts_write_pmt`, `mpegtsenc.c` 733–797): three bytes,
/// then one skipped, while three are left; the reader joins them by commas
/// (`mpegts.c` 2152–2255).
fn mpeg_ts_dvb_codes(language: &[u8]) -> Vec<&[u8]> {
  let mut codes = Vec::new();
  let mut rest = language;
  while rest.len() >= 3 {
    codes.push(&rest[..3]);
    rest = rest.get(4..).unwrap_or(&[]);
  }
  codes
}

/// The flags MPEG-TS's reader reads `description` back with whether it
/// declared them or not (`mpegts.c` 2208–2216, 2262–2271): a visually
/// impaired audio stream's descriptions too, where its descriptor is
/// written; a DVB subtitle's hearing-impaired flag where a subtitling type
/// of its configuration's — five bytes a code, the type the fifth — is
/// one for the hard of hearing, `0x20` to `0x25`.
fn mpeg_ts_read_back<D: AsRef<[u8]>>(
  audited: Audited,
  description: &TrackDescription<Ffmpeg, D, CodecTicket>,
) -> TrackDisposition {
  use TrackDisposition as F;
  if audited != Audited::MpegTs {
    return F::empty();
  }
  match description.kind() {
    TrackKind::Audio
      if mpeg_ts_audio_type(description.disposition()) == F::VISUAL_IMPAIRED
        && !mpeg_ts_iso639_written(description).is_empty() =>
    {
      F::VISUAL_IMPAIRED | F::DESCRIPTIONS
    }
    TrackKind::Subtitle
      if description.codec() == DVB_SUBTITLE
        && stream_extradata(description)
          .as_chunks::<5>()
          .0
          .iter()
          .any(|entry| (0x20..=0x25).contains(&entry[4])) =>
    {
      F::HEARING_IMPAIRED
    }
    _ => F::empty(),
  }
}

/// MPEG-1 video, which the base names no constant for.
const MPEG1VIDEO: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_MPEG1VIDEO as i32);

/// Speex and H.263, which the base names no constants for.
const SPEEX: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_SPEEX as i32);
const H263: CodecId = CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_H263 as i32);

/// The report table: what `road` keeps in `family` of a track of `kind`
/// and `codec` declaring `flags` — from each muxer's source in FFmpeg
/// 9.0.1, and its demuxer's for what reads back. A container this release
/// does not know keeps everything, as far as anything is claimed.
fn kept(
  (family, audited): (Family, Audited),
  road: Road,
  kind: TrackKind,
  codec: CodecId,
  flags: TrackDisposition,
) -> Kept {
  use TrackDisposition as D;
  // Every bit, an unnamed one among them.
  let everything = Kept {
    filename: true,
    mime_type: true,
    language: LanguageRule::AsGiven,
    flags: D::from_bits_retain(u32::MAX),
  };
  match (family, road) {
    (Family::Other, _) | (_, Road::NotWritten) => everything,
    // An attachment Matroska writes keeps its file, filename and MIME
    // type (`mkv_write_attachments`, `matroskaenc.c` 2513–2561) and its
    // language, among the tags written for it (`mkv_write_tags`,
    // 2377–2390), but no flag: it has no track entry (1957–1958). One of
    // an image type reads back as an attached picture ([`read_back`]),
    // which keeps that flag; `losses` reads it there.
    (_, Road::Attachment) => Kept {
      flags: D::empty(),
      ..everything
    },
    // MP4's cover keeps its picture and the type of its image
    // (`mov_write_covr`, `movenc.c` 4815–4839), and reads back as an
    // attached picture and nothing more.
    (_, Road::Cover) => Kept {
      filename: false,
      mime_type: false,
      language: LanguageRule::Dropped,
      flags: D::ATTACHED_PIC,
    },
    // `matroskaenc.c` 1967–2003, 2149–2150: the default and forced flags,
    // the commentary and impairment flags, original or dub — one of them;
    // both at once write neither — and text descriptions on a subtitle
    // track alone.
    (Family::Matroska, Road::Timed) => {
      let mut kept = D::DEFAULT | D::FORCED | D::COMMENT | D::HEARING_IMPAIRED | D::VISUAL_IMPAIRED;
      if !flags.contains(D::ORIGINAL | D::DUB) {
        kept |= D::ORIGINAL | D::DUB;
      }
      if kind == TrackKind::Subtitle {
        kept |= D::DESCRIPTIONS;
      }
      Kept {
        language: LanguageRule::Determined,
        flags: kept,
        ..everything
      }
    }
    // WebM: the default and forced flags, and a WebVTT track's kind
    // through its codec id — the first of captions, descriptions or
    // metadata it declares (`matroskaenc.c` 1974–2002).
    (Family::WebM, Road::Timed) => {
      let mut kept = D::DEFAULT | D::FORCED;
      if codec == CodecId::WEBVTT
        && let Some(first) = [D::CAPTIONS, D::DESCRIPTIONS, D::METADATA]
          .into_iter()
          .find(|kind| flags.contains(*kind))
      {
        kept |= first;
      }
      Kept {
        language: LanguageRule::Determined,
        flags: kept,
        ..everything
      }
    }
    // The track's enabled flag (`enable_tracks`, `movenc.c` 7883–7923)
    // and, MP4's mode alone, the DASH role `kind` boxes (4338–4356,
    // 4375–4378; `isom.c` 450–462); MOV's language through the Macintosh
    // table, every other mode's packed (8455–8458); and HEVC's multilayer
    // flag, of which every mode writes `lhvC`, its reader flagging the
    // stream again where it reads one (2893–2898; `mov.c` 8878–8925) —
    // where it is written ([`losses`]; R11, ruling 1).
    (Family::Mp4, Road::Timed) => Kept {
      language: if audited == Audited::Mov(MovMode::Mov) {
        LanguageRule::Macintosh
      } else {
        LanguageRule::Packed
      },
      flags: (if audited == Audited::Mov(MovMode::Mp4) {
        D::DEFAULT
          | D::HEARING_IMPAIRED
          | D::CAPTIONS
          | D::COMMENT
          | D::VISUAL_IMPAIRED
          | D::DESCRIPTIONS
          | D::DUB
          | D::FORCED
      } else {
        D::DEFAULT
      }) | if codec == CodecId::HEVC {
        MULTILAYER
      } else {
        D::empty()
      },
      ..everything
    },
  }
}

/// `AV_DISPOSITION_MULTILAYER`: the stream holds more layers than one —
/// MV-HEVC's views — which MP4 writes HEVC's `lhvC` for (`avformat.h`
/// 719; `movenc.c` 2893–2898), and the base's flags name not.
const MULTILAYER: TrackDisposition = TrackDisposition::from_bits_retain(1 << 21);

/// Whether the stream a track becomes on `road` in `audited`, of
/// `family`, is handed the multilayer flag: one it declares and the report
/// table keeps — an MP4 HEVC track's, which MP4 writes into `lhvC`
/// ([`kept`]; R11, ruling 1).
fn handed_multilayer<D, S>(
  (family, audited): (Family, Audited),
  road: Road,
  description: &TrackDescription<Ffmpeg, D, S>,
) -> bool {
  let declared = description.disposition();
  declared.contains(MULTILAYER)
    && kept(
      (family, audited),
      road,
      description.kind(),
      description.codec(),
      declared,
    )
    .flags
    .contains(MULTILAYER)
}

/// The disposition handed to libavformat of a track on its road: what the
/// report table keeps of it ([`kept`]).
fn written_disposition<D, S>(
  (family, audited): (Family, Audited),
  description: &TrackDescription<Ffmpeg, D, S>,
  road: Road,
) -> TrackDisposition {
  let declared = description.disposition();
  declared.intersection(
    kept(
      (family, audited),
      road,
      description.kind(),
      description.codec(),
      declared,
    )
    .flags,
  )
}

/// The stream a track becomes, on its road. The disposition handed to
/// libavformat is what the report table keeps of it ([`kept`]), so that no
/// flag the report names as dropped acts on the stream — MP4 would make a
/// timed video stream marked as an attached picture into a cover
/// (`is_cover_image`, `movenc.c` 7606–7620).
fn stream_spec<'a, D: AsRef<[u8]>>(
  (family, audited): (Family, Audited),
  description: &'a TrackDescription<Ffmpeg, D, CodecTicket>,
  road: Road,
) -> StreamSpec<'a> {
  let ticket = description.side_data();
  let written = written_disposition((family, audited), description, road);
  let language = description.language().map(Utf8Bytes::as_str);
  let time_base = description.timebase();
  let spec = StreamSpec::new(ticket, time_base)
    .with_disposition(written.bits() as i32)
    .with_language(language)
    .with_extradata(description.extradata().map(|bytes| bytes.as_ref()));
  let spec = match description.params() {
    TrackParams::Video(params) => spec.with_frame_rate(params.frame_rate()),
    _ => spec,
  };
  match road {
    Road::Attachment => {
      let file = description.file();
      let mime_type = file
        .and_then(|file| file.mime_type())
        .map(Utf8Bytes::as_str)
        .or_else(|| matroska_mime_type(description.codec()));
      spec
        .with_media(StreamMedia::Attachment)
        .with_extradata(file.map(|file| file.payload().data().as_ref()))
        .with_filename(file.and_then(|file| file.filename()).map(Utf8Bytes::as_str))
        .with_mime_type(mime_type)
    }
    Road::Cover => spec.with_media(StreamMedia::Cover),
    Road::Timed | Road::NotWritten => spec,
  }
}

/// The MIME type Matroska writes for an attachment that states none: its
/// codec's, or `text/plain` for plain text (`get_mimetype`,
/// `matroskaenc.c` 2496–2511 in FFmpeg 9.0.1).
fn matroska_mime_type(codec: CodecId) -> Option<&'static str> {
  match codec.mime_type() {
    Some(mime) => Some(mime),
    None if codec == CodecId::TEXT => Some("text/plain"),
    None => None,
  }
}

/// The still-image codecs MP4 keeps as cover art (`movenc.c` 2167–2172
/// in FFmpeg 9.0.1).
fn is_cover_codec(codec: CodecId) -> bool {
  codec == CodecId::MJPEG || codec == CodecId::PNG || codec == CodecId::BMP
}

/// The timed tracks of `tracks` MP4 enables though they declare no default
/// flag, and its reader reads back as default (`enable_tracks`, `movenc.c`
/// 7883–7923): the first video, audio and subtitle track of each type
/// where none of the type declares it. A cover is not among them, nor a
/// data track. Each track's stream is of its kind's media type (table D).
fn mp4_defaults_added<D>(
  family: Family,
  tracks: &[TrackDescription<Ffmpeg, D, CodecTicket>],
  roads: &[Road],
) -> Vec<bool> {
  let mut added = vec![false; tracks.len()];
  if family != Family::Mp4 {
    return added;
  }
  for kind in [TrackKind::Video, TrackKind::Audio, TrackKind::Subtitle] {
    let mut timed = (0..tracks.len())
      .filter(|&index| roads[index] == Road::Timed && tracks[index].kind() == kind);
    let first = timed.clone().next();
    if let Some(first) = first
      && !timed.any(|index| {
        tracks[index]
          .disposition()
          .contains(TrackDisposition::DEFAULT)
      })
    {
      added[first] = true;
    }
  }
  added
}

/// Whether `count` ticks of `time_base` are a whole number of `1 / units`
/// seconds — an instant a container counting in those units keeps.
fn counts_exactly(count: i64, time_base: Timebase, units: i64) -> bool {
  (i128::from(count) * i128::from(time_base.num()) * i128::from(units))
    .checked_rem(i128::from(time_base.den().get()))
    == Some(0)
}

/// Whether `a` ticks of `a_base` and `b` ticks of `b_base` are one instant.
fn same_instant(a: i64, a_base: Timebase, b: i64, b_base: Timebase) -> bool {
  i128::from(a) * i128::from(a_base.num()) * i128::from(b_base.den().get())
    == i128::from(b) * i128::from(b_base.num()) * i128::from(a_base.den().get())
}

/// What `family` does not keep of `chapters`, each counted as `spans` in
/// its own time base — table E of the census: MP4 numbers chapters by
/// position and counts them in its movie timescale, `movie_timescale`
/// ([`mp4_movie_timescale`]), each ending where the next starts; Matroska
/// renumbers them all from 1 where an id is 0 or repeats, and counts them in
/// nanoseconds; every other container of table H writes none, each chapter
/// reported.
fn chapter_losses(
  (family, audited): (Family, Audited),
  chapters: &[Chapter<Ffmpeg>],
  spans: &[(i64, i64)],
  movie_timescale: i64,
) -> Vec<Uncarried> {
  let mut lost = Vec::new();
  match family {
    Family::Mp4 if !audited.chapter_track() => {
      lost.extend((0..chapters.len()).map(|chapter| Uncarried::Chapter { chapter }));
    }
    Family::Mp4 => {
      let movie_units = movie_timescale;
      for (index, (chapter, &(start, end))) in chapters.iter().zip(spans).enumerate() {
        if chapter.id() != index as i64 {
          lost.push(Uncarried::ChapterId {
            chapter: index,
            id: chapter.id(),
          });
        }
        let base = chapter.timebase();
        // Where the next starts as written: a start the timescale does not
        // count moves this chapter's end with it.
        let ends_where_the_next_starts = match (chapters.get(index + 1), spans.get(index + 1)) {
          (Some(next), Some(&(next_start, _))) => {
            same_instant(end, base, next_start, next.timebase())
              && counts_exactly(next_start, next.timebase(), movie_units)
          }
          _ => counts_exactly(end, base, movie_units),
        };
        if !counts_exactly(start, base, movie_units) || !ends_where_the_next_starts {
          lost.push(Uncarried::ChapterSpan { chapter: index });
        }
      }
    }
    Family::Matroska | Family::WebM => {
      const NANOSECONDS: i64 = 1_000_000_000;
      let renumbered = chapters.iter().enumerate().any(|(index, chapter)| {
        chapter.id() == 0
          || chapters[..index]
            .iter()
            .any(|earlier| earlier.id() == chapter.id())
      });
      for (index, (chapter, &(start, end))) in chapters.iter().zip(spans).enumerate() {
        if renumbered && chapter.id() != index as i64 + 1 {
          lost.push(Uncarried::ChapterId {
            chapter: index,
            id: chapter.id(),
          });
        }
        let base = chapter.timebase();
        if !counts_exactly(start, base, NANOSECONDS) || !counts_exactly(end, base, NANOSECONDS) {
          lost.push(Uncarried::ChapterSpan { chapter: index });
        }
      }
    }
    // None of the other muxers writes a chapter (table H).
    Family::Other => {
      lost.extend((0..chapters.len()).map(|chapter| Uncarried::Chapter { chapter }));
    }
  }
  lost
}

/// `AV_CODEC_ID_TIMED_ID3`, whose stream MP4 makes no track of (`mov_init`,
/// `movenc.c` 8309–8313).
const TIMED_ID3: CodecId =
  CodecId::from_raw(ffmpeg_next::ffi::AVCodecID::AV_CODEC_ID_TIMED_ID3 as i32);

/// MP4's movie timescale for the streams `written` describes, as `mov_init`
/// makes it from their time bases before any track's own is chosen
/// (`movenc.c` 8427–8446 in FFmpeg 9.0.1): `av_gcd_q` over every stream but
/// a timed ID3 one — the least common multiple of their denominators while
/// it stays below `INT_MAX`, else none, for good (`libavutil/rational.c`
/// 188–195) — and at least 1000, `MOV_TIMESCALE`. A time base of numerator
/// 0 is libavformat's to give first: an audio stream's its sample rate's,
/// another's 90 kHz (`init_muxer`, `mux.c` 228–234). The chapter track's
/// samples, and the chapters MP4 reads back, are counted in it (7758,
/// 7788–7789).
fn mp4_movie_timescale<'a, D: AsRef<[u8]> + 'a>(
  written: impl Iterator<Item = &'a TrackDescription<Ffmpeg, D, CodecTicket>>,
) -> i64 {
  use ffmpeg_next::ffi::AVMediaType as M;
  movie_timescale(
    written
      .filter(|description| description.codec() != TIMED_ID3)
      .map(|description| {
        let ticket = description.side_data();
        let time_base = description.timebase();
        let rate = ticket.sample_rate();
        if time_base.num() != 0 {
          i64::from(time_base.den().get())
        } else if ticket.codec_type() == M::AVMEDIA_TYPE_AUDIO as i32 && rate > 0 {
          i64::from(rate)
        } else if ticket.codec_type() == M::AVMEDIA_TYPE_AUDIO as i32 && rate < 0 {
          // `avpriv_set_pts_info` ignores a rate that is not positive.
          i64::from(time_base.den().get())
        } else {
          90_000
        }
      }),
  )
}

/// `mov_init`'s fold of `av_gcd_q` over the time bases' denominators
/// `dens`, from `{0, 1}` (`movenc.c` 8427–8446): their least common
/// multiple while it stays below `INT_MAX`, else none for good
/// (`libavutil/rational.c` 188–195), and at least 1000.
fn movie_timescale(dens: impl Iterator<Item = i64>) -> i64 {
  // `av_gcd`: the positive greatest common divisor, a zero argument
  // answering the other (`libavutil/mathematics.c` 37–55).
  fn gcd(a: i64, b: i64) -> i64 {
    let (mut a, mut b) = (a.unsigned_abs(), b.unsigned_abs());
    while b != 0 {
      (a, b) = (b, a % b);
    }
    a as i64
  }
  let mut den: i64 = 1;
  for stream_den in dens {
    if den == 0 {
      break;
    }
    let lcm = (den / gcd(den, stream_den)) * stream_den;
    den = if lcm < i64::from(i32::MAX) { lcm } else { 0 };
  }
  if den == 0 {
    den = 1000;
  }
  den.max(1000)
}

/// The first of `chapters`, counted as `spans` in their own time bases,
/// whose sample in MP4's chapter track MP4 would refuse or rewrite. MP4
/// makes one sample a titled chapter at its header — its start and end each
/// counted in the movie timescale `movie_timescale`, rounded to the nearest
/// (`av_rescale_q`), its duration their distance — and hands each to
/// `ff_mov_write_packet`, ignoring its answer (`mov_create_chapter_track`,
/// `movenc.c` 7727–7815): `check_pkt` refuses a duration past `INT_MAX`,
/// which loses the sample and lays every later title over another chapter,
/// and moves a start before the last, or `INT_MAX` or more after it, to one
/// tick after (6897–6930) — the first's counted from zero, as no track past
/// the streams is given `AV_NOPTS_VALUE` for its start (8448–8474).
fn mp4_chapter_sample_refused(
  chapters: &[Chapter<Ffmpeg>],
  spans: &[(i64, i64)],
  movie_timescale: i64,
) -> Option<usize> {
  let limit = i128::from(i32::MAX);
  let mut last = 0i128;
  for (index, (chapter, &(start, end))) in chapters.iter().zip(spans).enumerate() {
    let base = chapter.timebase();
    let count = |ticks: i64| {
      i128::from(rescale_nearest(
        i128::from(ticks),
        i128::from(base.num()) * i128::from(movie_timescale),
        i128::from(base.den().get()),
      ))
    };
    let (start, end) = (count(start), count(end));
    if start < last || start - last >= limit || end - start > limit || end < start {
      return Some(index);
    }
    last = start;
  }
  None
}

/// The `trak`s the write audit expects of `tracks`, in the order movenc
/// writes them (`mov_write_moov_tag`, `movenc.c` 5430–5433) — the streams',
/// through the one map `streams` ([`CarrierMuxer::streams`]): each track's
/// whose `trak` movenc writes ([`TrackState::trak_written`]), its id its
/// stream's ordinal and one (`mov_setup_track_ids`, 5270–5279); then the
/// chapter track, `chapter`.
fn expected_traks<'a>(
  tracks: &'a [TrackState],
  streams: &'a [TrackIndex],
  chapter: Option<ExpectedTrak>,
) -> impl Iterator<Item = ExpectedTrak> + Clone + 'a {
  streams
    .iter()
    .enumerate()
    .filter_map(move |(ordinal, &track)| {
      let state = &tracks[track.get()];
      writes_trak(state).then(|| {
        let samples = state.finished_samples();
        ExpectedTrak {
          track: Some(track),
          id: u32::try_from(ordinal + 1).unwrap_or(u32::MAX),
          flags: state.flag_tables(),
          rolls: state.roll_groups(&samples),
          user_data: state.user_data,
          samples,
        }
      })
    })
    .chain(chapter)
}

/// Whether movenc writes `state`'s track a `trak` of its own: a timed
/// track of the MOV family whose `trak` it writes
/// ([`TrackState::trak_written`]), in the order of the tracks.
fn writes_trak(state: &TrackState) -> bool {
  state.stream.is_some()
    && state
      .moov
      .is_some_and(|shape| state.trak_written(shape, state.mp4_entries, false))
}

/// What a track of `codec` writes in its sample descriptions that the write
/// audit judges in `audited`, the MOV family's ([`Carried`]): AVIF's AV1, its
/// `av1C` of no sequence header; of MP4, MOV and iPod, APV's `apvC`; E-AC-3's `dec3` in MOV's `wave` alone —
/// MP4's mode reads its writer's answer (`movenc.c` 1530–1531); DVD
/// subtitles' palette, where movenc makes one ([`dvd_sub_palette_yuv`]);
/// and the record its configuration writer makes ([`config_writer`]) — of
/// the record this muxer makes, where the track's records are its own
/// (`own`; [`Carried::Made`]).
fn carried_of(
  audited: Audited,
  codec: &StreamCodec,
  (writer, own): (Option<Writer>, Option<OwnRecords>),
) -> Carried {
  let id = codec.codec();
  if audited == Audited::Mov(MovMode::Avif) {
    if id == CodecId::AV1 {
      Carried::ItemAv1c
    } else {
      Carried::Count
    }
  } else if !matches!(
    audited,
    Audited::Mov(MovMode::Mp4 | MovMode::Mov | MovMode::Ipod)
  ) {
    Carried::Count
  } else if id == CodecId::APV {
    Carried::Apv
  } else if id == CodecId::EAC3 {
    if audited == Audited::Mov(MovMode::Mov) {
      Carried::Dec3
    } else {
      Carried::Count
    }
  } else if id == CodecId::DVD_SUBTITLE {
    dvd_sub_palette_yuv(codec.extradata()).map_or(Carried::Count, Carried::Palette)
  } else {
    writer.map_or(Carried::Count, |writer| match own {
      Some(own) => Carried::Made(own.form, writer),
      None => Carried::Record(writer),
    })
  }
}

/// The chapter track's sample tables, as movenc makes them at its header
/// (`mov_create_chapter_track`, `movenc.c` 7727–7815): a sample a titled
/// chapter — every chapter is titled in a mode that makes the track
/// ([`MuxOpenError::ChapterWithoutTitle`]) — of its title's bytes and 14,
/// at its start counted in `movie_timescale`, rounded to the nearest, but
/// the first, stored at zero ([`chapter_track_samples`]); the last lasting
/// to its end. `check_pkt` moves no sample [`mp4_chapter_sample_refused`]
/// takes.
fn chapter_samples_expected(
  chapters: &[Chapter<Ffmpeg>],
  spans: &[(i64, i64)],
  movie_timescale: i64,
) -> SampleMirror {
  let mut mirror = SampleMirror::default();
  let mut last_end = None;
  for (start, bytes, end) in chapter_track_samples(chapters, spans, movie_timescale) {
    mirror.sample(start, bytes);
    last_end = Some(end);
  }
  if let (Some(end), Some(last)) = (last_end, mirror.last()) {
    mirror.end(end.saturating_sub(last));
  }
  mirror
}

/// The chapter track's samples as movenc makes them at its header
/// ([`chapter_samples_expected`]): of each titled chapter its start and its
/// end, counted in `movie_timescale` and rounded to the nearest, and its
/// sample's bytes, its title's and 14 — the first's start stored at zero.
/// movenc's chapter track is zero-initialized: `mov_init` sets `start_dts`
/// to `AV_NOPTS_VALUE` for the streams' tracks alone (`movenc.c` 8448–8474),
/// so `ff_mov_write_packet` stores the track's first sample at
/// `start_dts + track_duration`, 0 (7254–7261), its duration running to the
/// next chapter's start, and counts `track_duration` of each sample's own
/// decode time and duration (7313), the last's end the chapter's (Codex
/// R1 [1]).
fn chapter_track_samples<'c>(
  chapters: &'c [Chapter<Ffmpeg>],
  spans: &'c [(i64, i64)],
  movie_timescale: i64,
) -> impl Iterator<Item = (i64, u64, i64)> + 'c {
  chapters
    .iter()
    .zip(spans)
    .filter_map(move |(chapter, &(start, end))| {
      let title = chapter.title()?;
      let base = chapter.timebase();
      let count = |ticks: i64| {
        rescale_nearest(
          i128::from(ticks),
          i128::from(base.num()) * i128::from(movie_timescale),
          i128::from(base.den().get()),
        )
      };
      Some((count(start), title.as_str().len() as u64 + 14, count(end)))
    })
    .enumerate()
    .map(|(index, (start, bytes, end))| (if index == 0 { 0 } else { start }, bytes, end))
}

/// What MP4's trailer computes the chapter track's bit rates of
/// ([`bit_rates_cut`]; R22): its samples, one a chapter of its title's
/// bytes and 14 — the title behind its 16-bit length, then an `encd` box
/// of 12 (`mov_create_chapter_track`, `movenc.c` 7783–7805 in FFmpeg
/// 9.0.1) — and its duration, the last chapter's end counted in
/// `movie_timescale`, from zero: no track past the streams is given a
/// start of its own (8448–8474), and a sample `check_pkt` would move is
/// refused first ([`mp4_chapter_sample_refused`]). Its parameters state no
/// rate, and it has no stream to hold CPB properties.
fn chapter_track_inputs(
  chapters: &[Chapter<Ffmpeg>],
  spans: &[(i64, i64)],
  movie_timescale: i64,
) -> BitRateInputs {
  let bytes = chapters
    .iter()
    .map(|chapter| {
      u128::from(
        chapter
          .title()
          .map_or(0, |title| title.as_str().len() as u64)
          + 14,
      )
    })
    .sum();
  let duration = chapters
    .last()
    .zip(spans.last())
    .map_or(0, |(chapter, &(_, end))| {
      let base = chapter.timebase();
      i128::from(rescale_nearest(
        i128::from(end),
        i128::from(base.num()) * i128::from(movie_timescale),
        i128::from(base.den().get()),
      ))
    });
  BitRateInputs {
    bytes,
    duration,
    timescale: u32::try_from(movie_timescale).unwrap_or(u32::MAX),
    stated: 0,
    cpb: None,
  }
}

/// A chapter's span in its own time base, or a refusal naming it.
fn chapter_span(index: usize, chapter: &Chapter<Ffmpeg>) -> Result<(i64, i64), MuxOpenError> {
  if chapter
    .title()
    .is_some_and(|title| title.as_str().contains('\0'))
  {
    return Err(MuxOpenError::ChapterTitleWithNul { chapter: index });
  }
  let count = |timestamp: Timestamp| {
    timestamp
      .checked_rescale_with(chapter.timebase(), Rounding::Nearest)
      .map(|rescaled| rescaled.pts())
  };
  match (count(chapter.start()), count(chapter.end())) {
    (Some(start), Some(end)) if start >= 0 && end >= start => Ok((start, end)),
    _ => Err(MuxOpenError::ChapterSpan { chapter: index }),
  }
}

#[cfg(test)]
mod tests;
