//! The muxing context: libavformat's `AVFormatContext` for output, owned
//! in Rust and writing through the [writer guard](crate::writer_guard)
//! into a caller's sink.
//!
//! [`Output`] is the one place this family hands libavformat a packet to
//! write, and every pointer it gives libavformat is one it owns: the
//! context, the I/O context over the guarded sink, the streams and
//! chapters it adds, and packets it builds from the portable carriers on
//! the **copy road** ([`BodyRoute::Copy`]) — `av_interleaved_write_frame`
//! keeps a packet in its interleaving queue past the call, so nothing a
//! caller holds is ever lent to it. Nothing here takes a pointer from a
//! caller, so nothing here is an `unsafe fn`: what libavformat is owed is
//! established inside, and each `unsafe` block says how.
//!
//! # A context's life
//!
//! [`Output::open`] names the container; streams and chapters are added
//! while the context is being built; [`Output::write_header`] ends that
//! and starts the writing; packets are written; [`Output::write_trailer`]
//! completes the file; [`Output::into_sink`] frees the context and hands
//! the sink back. libavformat leaves a call out of that order undefined
//! — `av_write_trailer` twice runs a muxer's trailer over state its first
//! run freed — so the order is kept here, at run time, and a call out of
//! it is refused by name ([`OutputError::OutOfOrder`]).
//!
//! A step that failed is not continued from: every call that reached
//! libavformat, or libavutil on what the context holds, and failed — a
//! stream libavformat did not add or half added, a chapter its array did
//! not take, a failed header, a write libavformat answered with a failure
//! (a packet's, and the interleaving queue's flush with it), and a failed
//! trailer (R22, Codex R21 1) — leaves the context [`OutputPhase::Failed`],
//! libavformat's error kept, and every call after, a write or the trailer,
//! is refused by name before libavformat is reached
//! ([`OutputError::FailedEarlier`]); [`Output::into_sink`] answers the
//! failure again, never the sink. A refusal made before any of that — a
//! call out of order, a text holding a NUL, extradata too large, a stream
//! not in the context, and the parameters' and a packet's build, which
//! allocate only what the context does not hold yet and free it on their
//! failure — leaves the context as it was (R20's and R15's rulings), and so
//! [`OutputPhase::Finished`] is the trailer's success alone: a muxer whose write failed may hold
//! state that is unsafe to go on from — NUT's key frame index, a failed
//! growth of which frees one stream's array and leaves the next ones
//! short, is written past them by the next key frame and read through the
//! freed one by the trailer (`nutenc.c` 1055–1066, 1171–1172, 636–655 in
//! FFmpeg 9.0.1). The failure is answered once, at the call that met it;
//! what the context holds is freed at [`Output::into_sink`] or `Drop`, by
//! `avformat_free_context`, which runs the muxer's `deinit` and frees the
//! interleaving queue and the streams (`avformat.c` 148–200) — the road
//! libavformat's own failures take. And nothing more reaches the sink
//! (R21, Codex R20 3; R22, Codex R21 1): the guard is closed before the
//! context is freed, what the I/O context still buffers is discarded, and
//! no flush of the I/O context's or the sink's own runs on the way out, so
//! that the sink holds the bytes written into it before the failure, and
//! nothing after it — a failed trailer's among them, and a context dropped
//! before its header, which wrote nothing, and one its caller abandons
//! ([`Output::abandon`]). The one exception is libavformat's own, inside
//! the failing call: `av_write_trailer` runs the muxer's `deinit` and
//! flushes the I/O context whatever the trailer answered (`mux.c`
//! 1267–1272 in FFmpeg 9.0.1), so that what the muxer wrote before its
//! trailer failed reaches the sink within the call — a write the sink
//! fails excepted, which the I/O context keeps and writes nothing after.
//!
//! # The sink
//!
//! libavformat drives the sink from `extern "C"` callbacks, so every call
//! into it runs under the writer guard: a panic is caught there, latched,
//! and reported to libavformat as an I/O error, and every FFmpeg error
//! this context reports is checked against the latch first, so a panic is
//! named as one ([`OutputError::SinkPanic`]) rather than as the error C
//! folded it into. A panicked sink is never called again.
//!
//! A write the sink fails is kept by the I/O context, which writes
//! nothing after it (`writeout`, `libavformat/aviobuf.c` 136–166 in FFmpeg
//! 9.0.1). libavformat answers it as its own error where it reads it — a
//! packet's write and the trailer do (`mux.c` 751–752, 1270–1272) — and
//! answers success where it does not: the header flushes its bytes only
//! after it has read it (`mux.c` 482–486). Every call that reached
//! libavformat reads it once libavformat returns, and names it the sink's
//! ([`OutputError::SinkWrite`]), and [`Output::into_sink`] reads it once
//! more after its last flush — so a sink missing bytes is never handed
//! back as a whole one, nor its failure named libavformat's.
//!
//! A seek the sink fails is kept by the guard, which libavformat does not
//! do ([`SeekRecord`](crate::writer_guard::SeekRecord)): a muxer going
//! back to patch a header may ignore the answer and write on, into the
//! wrong place. The guard writes nothing after it, and every call that
//! reached libavformat names it once libavformat returns, whatever
//! libavformat answered ([`OutputError::SinkSeek`]) — so a container
//! whose patches went missing never ends in `Ok`.
//!
//! **A tap reads what the sink takes.** [`Output::set_tap`] sets a
//! [`SinkTap`] the guard hands each run of bytes the sink took, at
//! libavformat's offset, in the order it took them — what a muxer audits
//! of what libavformat wrote. It costs a writer that sets none nothing
//! but a load at each write ([the guard](crate::writer_guard)).
//!
//! **The order, at every call that reached libavformat:** a panic first,
//! then a failed seek, then a failed write, then libavformat's own error.
//! The guard refuses every write after a panic or a failed seek, and the
//! I/O context keeps that refusal as its failed write, so the cause is
//! named ahead of its echo. On the containers this family writes,
//! nothing but the sink's write sets the I/O context's error: the one
//! other writer of it, an allocation `avio_vprintf` fails (`aviobuf.c`
//! 1185–1203), is reached on the sink's context only by muxers that print
//! into it — MP4's ISMV manifest (`movenc.c` 5457–5496) and text muxers,
//! none of them Matroska's or MP4's.
//!
//! # Ownership and lifetime
//!
//! Every allocation an [`Output`] makes or hands libavformat, who owns it,
//! and what frees it:
//!
//! | what | allocated by | owned by | freed by |
//! |---|---|---|---|
//! | the `AVFormatContext` (`ctx`) | `avformat_alloc_output_context2`, in [`Output::open`] | the `Output`, alone (`NonNull`) | `avformat_free_context`, exactly once: in `Drop`, or in [`Output::into_sink`], which holds `self` in `ManuallyDrop` so `Drop` never runs after it. Always before the I/O context: a muxer's `deinit` may still reach `pb` |
//! | the rebuilt `AVCodecParameters` a stream's parameters are copied from | `avcodec_parameters_alloc` and its copies, inside [`CodecTicket::rebuild`]'s of no extradata (null-checked there) | this crate, for the length of [`Output::add_stream`] (the ticket's `Parameters`) | `avcodec_parameters_free`, in `Parameters`' `Drop`: just after the copy, or on each early return before it |
//! | each stream, its `codecpar`, its metadata | `avformat_new_stream`; `avcodec_parameters_copy` (side data, channel map); `av_dict_set` (a copy of each key and value) | the context | `avformat_free_context` |
//! | a stream's extradata | `av_mallocz`, padded, in `give_extradata`: once, the rebuilt parameters holding none | the stream's `codecpar` | `avformat_free_context` |
//! | a stream's extradata written anew ([`Output::write_stream_extradata`]) | `av_mallocz`, padded, once, and written in place ([`InPlace`]) | this crate until it is whole — freed by `av_free` where its writer does not fill it; then the stream's `codecpar`, an extradata it replaces freed by `av_freep` first | `avformat_free_context` |
//! | a chapter and its title | `av_mallocz` (zeroed, as `avpriv_new_chapter` makes one) and `av_dict_set`, in [`Output::add_chapter`] | this crate until `av_dynarray_add_nofree` takes it; then the context | before that, `free_chapter` (`av_dict_free`, `av_free`) on each failure; after, `avformat_free_context`, which frees each chapter and the array |
//! | the `AVIOContext` and its buffer | `StreamIo::from_write_seek` (ffmpeg-next): `av_mallocz` (32 KiB), `avio_alloc_context` | the `StreamIo`, held in `ManuallyDrop` by the `Output`; `ctx.pb` borrows it, and `AVFMT_FLAG_CUSTOM_IO` keeps libavformat from closing or freeing it | `StreamIo`'s `Drop` (`avio_flush`, the sink's flush through the guard, `av_freep` of the buffer, `avio_context_free`), dropped after the context; or `StreamIo::into_inner` in [`Output::into_sink`] |
//! | the opaque: the boxed [`GuardedWriter`] over the caller's sink | `Box::into_raw`, inside `StreamIo` | the `StreamIo` | `Box::from_raw` in `StreamIo`'s `Drop`, dropping the sink; or in `into_inner`, which hands the sink back |
//! | the panic latch and the seek record | `GuardedWriter::new` | shared by the guard and the `Output` (`Arc`: two owners) | the last of the two |
//! | the tap's slot, and the tap in it | `GuardedWriter::new`; the tap boxed by [`Output::set_tap`] | shared by the guard and the `Output` (`Arc`: two owners), the tap behind the slot's lock | the last of the two, the tap with it |
//! | a packet | the boundary's builders on the copy road ([`BodyRoute::Copy`]): `av_new_packet` and the payload copied — or written in place, at its exact size ([`OutputPacket::VideoWritten`]) — `av_packet_new_side_data` for each entry | this crate, until `av_interleaved_write_frame` takes its reference into the interleaving queue, which leaves the packet blank, even on error | the blank `Packet` drops; libavformat frees the queued reference when it writes it, at the trailer, or in `avformat_free_context` |
//!
//! **Every road out:**
//!
//! | road | what runs, in order | why nothing is freed twice or read after it is freed |
//! |---|---|---|
//! | a refusal in `open` | before `avformat_alloc_output_context2`, nothing is allocated; after a failed one, the guard is closed (R22, Codex R21 1) and the `StreamIo` drops — it flushes nothing, its call of the sink's flush the guard refuses, then it frees — and the sink with it | `ctx` is null on failure and owns nothing of this crate's |
//! | the file finished: `write_trailer`, then `into_sink` | the context freed; `avio_flush`; `AVIOContext.error` read; `into_inner` frees the buffer and the I/O context and hands back the guard; the sink's flush; then the latch, the seek record, the write error and the flush error are named, in that order, or the sink is handed back | each field is moved out of the `ManuallyDrop<Self>` once (`ptr::read`) and never used through it again; `pb` is read after the context that pointed at it is gone, and before `into_inner` frees it |
//! | `into_sink` before the trailer — from `Building` or `Writing` | exactly the file-finished road: the context freed (from `Writing`, the muxer's `deinit` and the queued packets with it, as in `Drop`), then the I/O context flushed, read and freed, and the sink handed back holding what was written — a container without its trailer, which no phase check refuses: the call is the caller's way to take the sink back | as above |
//! | `into_sink` from `Failed` (R21, Codex R20 3; R22, Codex R21 1) | the guard closed; the context freed; what the I/O context buffers discarded (`discard_buffered`); `into_inner` frees it, flushing nothing, and calls no `flush` of the sink's; the guard and the sink dropped; the sink's fault, else libavformat's error the failed call answered, kept — never the sink | as the file-finished road; the guard, closed, refuses whatever the `deinit` writes |
//! | `into_sink`, its final flush failing — a write the sink fails, a panic, a failed seek | the guard closed before the sink's `flush` is asked (R22, Codex R21 1); the sink dropped; the fault named | as the file-finished road |
//! | an error from any call | the call answers it. A call that reached libavformat, or libavutil on what the context holds, and failed — `avformat_new_stream`, `avcodec_parameters_copy`, the stream's extradata and metadata, the chapters' array, the header, a write, the trailer — leaves the context `Failed`, libavformat's error kept (R22, Codex R21 1); a refusal made before it — a call out of order, or after a failure; a text holding a NUL; extradata too large; a stream not in the context; the parameters' rebuild and a packet's build, and a chapter's own allocations, each freed on its failure before the context holds it — leaves the context as it was (R20, r1; R15) | the phase |
//! | a trailer that failed (R22, Codex R21 1) | `av_write_trailer` runs the muxer's `deinit`, flushes the I/O context and frees the muxer's private data whatever it answered (`mux.c` 1238–1283); the context `Failed`, libavformat's error kept; the teardown then closed, as from any failure | the `deinit` resets the context's `initialized`, so that `avformat_free_context` runs it no second time (`mux.c` 436–444) |
//! | `abandon`, from any phase (R22, Codex R21 1) | the context marked `Failed`, then dropped: the closed teardown | as `Drop`'s |
//! | a panic in the sink, in any callback | caught by the guard under `catch_unwind`, latched, answered to C as an I/O error; every later call into the sink answers an error without reaching it; the context names the panic first | the panic never reaches the `extern "C"` frame; nothing is freed while a callback runs |
//! | an error whose payload panics when dropped | reduced inside the guard's `catch_unwind` to its OS code or kind, the payload dropped there and its panic latched | what reaches C owns nothing |
//! | a failed seek | kept by the guard; every later write and seek refused; named by every call that reached libavformat, whatever libavformat answered | — |
//! | the `Output` dropped, at any point — mid-file, after an error, while the caller unwinds | `avformat_free_context` (the muxer's `deinit`, the queued packets freed); from `Writing` or `Finished`, the buffered bytes flushed through the guard, which writes nothing after a panic or a failed seek, and the guard closed where that write failed (R22, Codex R21 1); then the `StreamIo` drops — the sink's flush, then the frees. From `Failed` (R21, Codex R20 3), and from `Building`, whose header wrote nothing (R22), the guard is closed first and what the I/O context buffers discarded after the context is freed, so that the `StreamIo` writes nothing and the guard refuses its call of the sink's flush | the context is freed before the I/O context its `pb` points at, and each exactly once |
//!
//! # Every `unsafe` read and write
//!
//! No `unsafe fn` is public here; each block's contract is established
//! inside the block's function, and its `SAFETY` comment says how. By
//! site:
//!
//! | site | what is read or written | the contract |
//! |---|---|---|
//! | `open` | `av_guess_format`; the static muxer's `flags`; `avformat_alloc_output_context2`; `ctx.pb` and `ctx.flags` written | a NUL-terminated name live for the call; a non-null static muxer; a valid out-pointer, null on failure; the I/O context outlives the context, and is the caller's (`AVFMT_FLAG_CUSTOM_IO`) |
//! | `container`, `container_mime_type`, `strict_decode_times`, `shifts_early_times` | the static muxer's `name` and `mime_type` (each bounded, `table_text`, the MIME type null where unstated) and `flags` | `oformat` is never null on a context `open` returned |
//! | `sink_fault` | the I/O context's `error` (`pb`, kept from `open`) | the I/O context the `Output` owns, live as long as it is; a plain `int` libavformat writes only inside the `&mut self` calls, read after they return |
//! | `position` | `avio_seek` of 0 from the current position (`pb`) | as `sink_fault`'s; `SEEK_CUR` of 0 answers the position from the context's own fields and calls no callback (`aviobuf.c` 258–261 in FFmpeg 9.0.1) |
//! | `query_codec` | `avformat_query_codec` through a shim taking the codec id as `c_int` | no bindgen enum formed from an integer; libavformat searches its tag tables, never indexes them |
//! | `streams`, `stream`, `stream_time_base` | `nb_streams`; `streams[index]`; a stream's `time_base` | `index < nb_streams`, checked first |
//! | `stream_codec` | a stream's `codecpar` fields, the codec id and media type as integers, the extradata as `extradata_size` bytes; `av_get_audio_frame_duration2` | libavutil's allocation, null when empty; the call reads plain fields and writes nothing |
//! | `guessed_audio_duration` | a stream's `codecpar` and `time_base`; `av_get_audio_frame_duration2` of a packet's size; `av_rescale_q` | `index < nb_streams`, checked first; the call reads plain fields and the extradata's pointer, compared with null, and writes nothing; the size an `int`, saturated |
//! | `set_automatic_filters` | `ctx.flags` (`AVFMT_FLAG_AUTO_BSF`) | read by libavformat only when it writes a packet |
//! | `set_write_btrt` | `av_opt_set_int` on the context's `priv_data`, the option `write_btrt` | the private context the context's allocation made, or null, which libavutil answers as an option not found; a NUL-terminated literal name; read by the muxer only at its start |
//! | `add_stream` | `avformat_new_stream`; `avcodec_parameters_copy`; the media type written as an integer; `give_extradata`; `settle_codec_tag`; `stream_copy_audio_rule`; the stream's `time_base`, `disposition`, `sample_aspect_ratio`, `avg_frame_rate`; `av_dict_set` | the stream just added, its `codecpar` its own; the ticket's parameters live and null-checked; extradata whose size with its padding fits an `int`, judged first; no `DONT_STRDUP`, so the texts are copied |
//! | `give_extradata` | `av_mallocz`; the copy | the parameters' extradata null; a fresh allocation of `bytes.len()` plus the padding, which cannot overlap `bytes` |
//! | `write_stream_extradata` | `av_mallocz`; the room written through its writer ([`InPlace`]); `av_free` of a room not filled; `av_freep` of the stream's old extradata; the stream's `extradata` and `extradata_size` written | `index < nb_streams`, checked first; a fresh zeroed allocation of the size and its padding, reached through nothing else and initialized before the writer sees it; the old extradata null or libavutil's; the size with its padding an `int`, checked first; the context still being built, so that nothing has read the stream's parameters |
//! | `settle_codec_tag` | the parameters' tag and codec id; the muxer's `codec_tag` list; `av_codec_get_id`, `av_codec_get_tag2` through shims taking integers; the tag cleared | the list null or libavformat's static, null-terminated tables |
//! | `stream_copy_audio_rule` | the media type, the codec id and `block_align` | plain fields, the enums read as integers |
//! | `add_chapter` | `nb_chapters`; `av_mallocz`; the chapter's fields; `av_dict_set`; `av_dynarray_add_nofree`; `nb_chapters` written | the count as the `int` the call takes, `c_int::MAX` refused; the chapter ours alone until the array takes it |
//! | `free_chapter` | `av_dict_free`, `av_free` | a chapter this module allocated and no array took |
//! | `write_header`, `write_trailer` | `avformat_write_header`, `av_write_trailer` | the phase allows exactly one of each, in order |
//! | `write_packet` | the boundary's builders, on the copy road — an audio packet framed (`OutputPacket::AudioFramed`), its header and its payload copied into one `av_new_packet` allocation; a video packet written (`OutputPacket::VideoWritten`), its payload written in place into one `av_new_packet` allocation of its size, and its entry of new extradata into one `av_packet_new_side_data` allocation of its own, zeroed first; the packet's `stream_index`; `av_interleaved_write_frame` | every builder copies or writes into its own allocation, so nothing a caller holds is lent; a stream of this context; the reference taken over, the packet left blank |
//! | `into_sink` | the fields moved out of `ManuallyDrop`; `avformat_free_context`; `avio_flush`; `AVIOContext.error`; from `Failed`, `discard_buffered` in place of the flush | each field moved once; the context freed before the I/O context; `pb` live until `into_inner` |
//! | `Drop` | `avformat_free_context`; from `Failed`, `discard_buffered`; `ManuallyDrop::drop` of the I/O context | each exactly once, the context first |
//! | `discard_buffered` | the write context's `buf_ptr` and `buf_ptr_max` set to its `buffer` | the context live, no call using it; the buffer its own, freed with it |
//! | `unsafe impl Send` | — | the context and the I/O context are heap allocations reached only through `&mut self`; the sink is `W: Send` |
//!
//! And the other reads of FFmpeg the muxer reaches, outside this module:
//!
//! | site | what is read | the contract |
//! |---|---|---|
//! | `CodecId::mime_type` (`codec_id.rs`) | the codec descriptor's `mime_types`, its first entry, the text | the descriptor a static table entry of libavcodec's or null; a non-null list holds at least its terminating null; the text bounded (`table_text`) |
//! | `CodecId::intra_only` | the descriptor's media type and `props` | as above, the media type read as an integer |
//! | `CodecId::media_type` | the descriptor's media type | as above |
//! | `CodecId::bits_per_sample` | `av_get_bits_per_sample` through a shim taking `c_int` | no bindgen enum formed; libavcodec answers 0 for a codec it does not know |
//! | `packet_side_data_name` (`extras.rs`) | `av_packet_side_data_name` through a shim taking `c_int` | as above; null for a type it does not name, the text bounded |
//! | `hdr_metadata::check_hdr10_plus`, `check_smpte2094_app5` | the linked libavutil's struct size, through its allocator (redeclared shims), the struct freed at once; the entry itself read through the mirrors' offsets as integers, with no `unsafe` | the allocator answers a zeroed struct or null, and writes its size to a valid out-pointer |
//! | `hdr_metadata::hdr10_plus_from_t35`, `smpte2094_app5_from_t35` | the struct libavutil parses from a payload, copied out as its bytes | the payload live for the call, its length passed; the struct zeroed by its allocator and freed exactly once |
//! | the boundary's builders, `build_data_packet` and `build_attachment_packet` among them (`boundary.rs`) | the carrier's payload, copied (`packet_body` on the copy road), its side data attached | each builder's contract, forwarded: on the copy road nothing is lent, so there is nothing to prove |
//!
//! # Every FFmpeg call, its failures, and whose they are
//!
//! An [`OutputError`] says whose a failure is: the caller's sink
//! (`SinkPanic`, `SinkSeek`, `SinkWrite`, `Sink`), libavformat's own
//! answer (`Ffmpeg`), the tap's (`TapPanicked`), or a refusal this crate
//! makes of the caller's input before libavformat is reached
//! (`UnknownContainer`, `NoByteStream`, `Nul`, `ExtradataTooLarge`,
//! `TooManyChapters`, `NoSuchStream`, `OutOfOrder`, `FailedEarlier`,
//! `TimeBase`, `Build`, `Parameters`, `NoTap`, `TapMismatch`). A call that reached
//! the sink names the sink's fault before libavformat's answer: a panic
//! first, then a failed seek, then a failed write, whatever libavformat
//! answered.
//!
//! | call | reached from | its failures | named as |
//! |---|---|---|---|
//! | `av_guess_format` | `open` | null | `UnknownContainer` |
//! | `StreamIo::from_write_seek`: `av_mallocz`, `avio_alloc_context` | `open` | `ENOMEM` | `Ffmpeg` |
//! | `avformat_alloc_output_context2` | `open` | a negative code, or a null context | `Ffmpeg` (`AVERROR_UNKNOWN` were it to answer success with no context, which `mux.c` 95–159 never does) |
//! | `avformat_query_codec` | `query_codec` | a negative code: libavformat cannot tell | `CodecQuery::Unknown` |
//! | `av_opt_set_int` | `set_write_btrt` | a negative code: a muxer of no such option | `Ffmpeg`, before anything changes: the context as it was |
//! | `avformat_new_stream` | `add_stream` | null: an allocation, or the context's `max_streams` reached (`options.c` 252–257) | `Ffmpeg(ENOMEM)`; nothing added; the context `Failed` (R22, Codex R21 1) |
//! | `avcodec_parameters_copy` | `add_stream` | a negative code (an allocation) | `Ffmpeg`; the context `Failed`, a stream half made |
//! | `av_mallocz` | `give_extradata` | null | `Ffmpeg(ENOMEM)`; `Failed` |
//! | `av_mallocz` | `write_stream_extradata` | null | `Ffmpeg(ENOMEM)`, before the stream is touched: the context still being built, the stream holding the extradata it held |
//! | `av_free`, `av_freep` | `write_stream_extradata` | none | — |
//! | `av_codec_get_id`, `av_codec_get_tag2` | `settle_codec_tag` | none: an answer | — |
//! | `av_dict_set` | `add_stream`, `add_chapter` | a negative code (an allocation) | `Ffmpeg`; in `add_stream` the context `Failed`; in `add_chapter` the chapter not yet taken is freed, and the context still being built |
//! | `av_mallocz`, `av_dynarray_add_nofree` | `add_chapter` | null; a negative code | `Ffmpeg(ENOMEM)`, the context still being built; `Ffmpeg`, the chapter freed and the context `Failed` (R22, Codex R21 1) |
//! | `av_get_audio_frame_duration2` | `stream_codec`, `guessed_audio_duration` | none: zero for a codec it does not know | — |
//! | `av_rescale_q` | `guessed_audio_duration` | none: arithmetic, `INT64_MIN` of a sample rate below zero, as libavformat's own guess answers | — |
//! | the ticket's rebuild (`avcodec_parameters_alloc` and its copies) | `add_stream` | its allocations, its limits | `Parameters`, before any stream is added |
//! | `avcodec_parameters_free`, in the rebuilt `Parameters`' `Drop` | `add_stream` | none | — |
//! | the copy road: `av_new_packet`, `av_packet_new_side_data` | `write_packet` | an allocation; a limit; side data libavcodec cannot name; of a packet written in place, a writer that does not fill its room (`ffmpeg_next::Error::Bug`) | `Build`, before libavformat is reached |
//! | `avformat_write_header` | `write_header` | a negative code; the sink's panic, failed seek or failed write — the last read from the I/O context, as the header's own flush follows its check of it (`mux.c` 482–486) | the sink's fault, else `Ffmpeg`; the context `Failed` |
//! | `av_interleaved_write_frame` | `write_packet` | a negative code; the sink's panic, failed seek or failed write (`mux.c` 751–752 answers the last as its own) | the sink's fault, else `Ffmpeg`; the context `Failed` |
//! | `av_packet_unref`, in the blank `Packet`'s `Drop` | `write_packet` | none: a no-op on the packet `av_interleaved_write_frame` left blank | — |
//! | `av_write_trailer` | `write_trailer` | a negative code; the sink's panic, failed seek or failed write (`mux.c` 1270–1272 answers the last as its own) | the sink's fault, else `Ffmpeg`; the context `Finished` on success alone, `Failed` on a failure, libavformat's error kept (R22, Codex R21 1) |
//! | `avio_flush` and `AVIOContext.error` | `into_sink`, `Drop` | the first failed write, which the I/O context keeps | `SinkWrite`, after a panic and a failed seek, the guard closed before the sink's `flush` is asked (R22); in `Drop`, unreportable, the guard closed all the same |
//! | `avio_seek`, of 0 from the current position | `position` | none: `SEEK_CUR` of 0 answers before any check that can fail (`aviobuf.c` 258–261) | — |
//! | the sink's `flush`, through the guard | `into_sink` | its `io::Error` | `Sink`, last |
//! | `av_dict_free`, `av_free`, in `free_chapter` | `add_chapter`, on each failure before the array takes the chapter | none | — |
//! | `avformat_free_context`, `StreamIo`'s `Drop` and `into_inner` (`av_freep`, `avio_context_free`) | `into_sink`, `Drop` | none | — |

use core::{
  ffi::{c_int, c_uint, c_void},
  marker::PhantomData,
  mem::ManuallyDrop,
  num::NonZeroI32,
  ptr::{self, NonNull, addr_of, addr_of_mut, read_unaligned, write_unaligned},
};
use std::{
  any::Any,
  ffi::CString,
  io::{self, Seek, Write},
  sync::Arc,
};

use ffmpeg_next::{
  Packet,
  ffi::{
    AV_DISPOSITION_ATTACHED_PIC, AV_INPUT_BUFFER_PADDING_SIZE, AVChapter, AVCodecParameters,
    AVFMT_FLAG_AUTO_BSF, AVFMT_FLAG_CUSTOM_IO, AVFMT_NOFILE, AVFMT_NOTIMESTAMPS, AVFMT_TS_NEGATIVE,
    AVFMT_TS_NONSTRICT, AVFormatContext, AVIOContext, AVRational, AVStream, av_dict_free,
    av_dict_set, av_dynarray_add_nofree, av_free, av_freep, av_get_audio_frame_duration2,
    av_guess_format, av_interleaved_write_frame, av_mallocz, av_opt_set_int, av_rescale_q,
    av_write_trailer, avcodec_parameters_copy, avformat_alloc_output_context2,
    avformat_free_context, avformat_new_stream, avformat_write_header, avio_flush, avio_seek,
  },
  format::context::StreamIo,
  packet::Mut,
};
use mediaspine::{
  Timebase,
  demuxer::{AttachmentPacket, DataPacket},
  packet::{AudioPacket, SubtitlePacket, VideoPacket},
};
use smol_bytes::Utf8Bytes;

use crate::{
  CodecId,
  boundary::{
    PacketBuildError, build_attachment_packet, build_audio_packet, build_audio_packet_framed,
    build_data_packet, build_subtitle_packet, build_video_packet, build_video_packet_written,
  },
  carrier::BodyRoute,
  error::ParametersError,
  extras::{
    AttachmentPacketExtra, AudioPacketExtra, DataPacketExtra, SubtitlePacketExtra, VideoPacketExtra,
  },
  ffi::c_shims,
  limits::PacketLimits,
  reader_guard::PanicLatch,
  ticket::CodecTicket,
  writer_guard::{GuardedWriter, SeekRecord, SinkClosed, SinkTap, TapSlot},
};

pub use crate::boundary::InPlace;

/// `AVMEDIA_TYPE_VIDEO`, as the integer `AVCodecParameters.codec_type`
/// stores it.
const MEDIA_VIDEO: i32 = ffmpeg_next::ffi::AVMediaType::AVMEDIA_TYPE_VIDEO as i32;
/// `AVMEDIA_TYPE_AUDIO`, likewise.
const MEDIA_AUDIO: i32 = ffmpeg_next::ffi::AVMediaType::AVMEDIA_TYPE_AUDIO as i32;
/// `AVMEDIA_TYPE_ATTACHMENT`, likewise.
const MEDIA_ATTACHMENT: i32 = ffmpeg_next::ffi::AVMediaType::AVMEDIA_TYPE_ATTACHMENT as i32;

/// Where a context is in its life — see [the module](self).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutputPhase {
  /// Streams and chapters are being added; nothing is written yet.
  Building,
  /// The header is written; packets may be written.
  Writing,
  /// The trailer was written: the muxer is done.
  Finished,
  /// A call that reached libavformat, or libavutil on what the context
  /// holds, failed: the header, the addition of a stream or a chapter, a
  /// write it answered with a failure — a packet's, the interleaving
  /// queue's flush with it — or the trailer (R22, Codex R21 1). No call
  /// but [`Output::into_sink`] reaches libavformat after it
  /// ([`OutputError::FailedEarlier`]), and nothing more reaches the sink.
  Failed,
}

/// A call [`Output`] refused for being out of order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutputCall {
  /// [`Output::add_stream`].
  AddStream,
  /// [`Output::add_chapter`].
  AddChapter,
  /// [`Output::write_header`].
  WriteHeader,
  /// [`Output::write_packet`].
  WritePacket,
  /// [`Output::write_trailer`].
  WriteTrailer,
  /// [`Output::set_automatic_filters`].
  AutomaticFilters,
  /// [`Output::set_write_btrt`].
  MuxerOption,
  /// [`Output::into_sink`], after a call that failed: the context freed,
  /// and the sink not handed back as a whole one.
  IntoSink,
  /// [`Output::set_tap`]: once, while the context is being built.
  Tap,
  /// [`Output::write_stream_extradata`]: while the context is being built.
  StreamExtradata,
}

/// A text handed to libavformat as a C string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OutputText {
  /// The container's short name.
  ContainerName,
  /// A stream's language.
  Language,
  /// An attachment's filename.
  Filename,
  /// An attachment's MIME type.
  MimeType,
  /// A chapter's title.
  ChapterTitle,
}

/// Why an [`Output`] call failed.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OutputError {
  /// libavformat has no muxer by that short name.
  #[error("libavformat has no muxer named {name:?}")]
  UnknownContainer {
    /// The name asked for.
    name: Utf8Bytes,
  },
  /// The muxer writes no byte stream of its own (`AVFMT_NOFILE` — an
  /// image sequence, a device), so a caller's sink would never receive
  /// its output.
  #[error("the {name:?} muxer writes no byte stream, so it cannot write into a sink")]
  NoByteStream {
    /// The muxer's name.
    name: Utf8Bytes,
  },
  /// A text holds a NUL byte, which a C string cannot carry.
  #[error("the {text:?} holds a NUL byte, which a C string cannot carry")]
  Nul {
    /// Which text.
    text: OutputText,
  },
  /// Extradata, or an attachment's file, too large for an
  /// `AVCodecParameters` to hold (`extradata_size` is a C `int`, and the
  /// padding libavcodec reads past it is allocated with it).
  #[error("{bytes} bytes of extradata do not fit an AVCodecParameters")]
  ExtradataTooLarge {
    /// The size offered.
    bytes: usize,
  },
  /// More chapters than libavformat's `int` count can hold.
  #[error("libavformat cannot count another chapter")]
  TooManyChapters,
  /// The stream index names no stream of this context.
  #[error("stream {stream} is not in the context")]
  NoSuchStream {
    /// The index offered.
    stream: usize,
  },
  /// A call out of the order libavformat defines — see [the
  /// module](self).
  #[error("{call:?} is out of order: the context is {phase:?}")]
  OutOfOrder {
    /// The call refused.
    call: OutputCall,
    /// Where the context was.
    phase: OutputPhase,
  },
  /// A call after a step that failed — the header, a stream's addition, a
  /// write — refused before libavformat is reached: the context is
  /// [`OutputPhase::Failed`], its failure answered once, at its call, and
  /// libavformat is not asked to go on from what it left.
  #[error("{call:?} refused: an earlier call failed, which libavformat is not asked to go on from")]
  FailedEarlier {
    /// The call refused.
    call: OutputCall,
  },
  /// A time base libavformat chose that this family cannot carry (a
  /// zero or negative part).
  #[error("libavformat chose the time base {num}/{den} for stream {stream}")]
  TimeBase {
    /// The stream.
    stream: usize,
    /// The numerator libavformat chose.
    num: i32,
    /// The denominator libavformat chose.
    den: i32,
  },
  /// The caller's sink panicked. libavformat saw an I/O error; this is
  /// what it was.
  #[error("the sink panicked: {message}")]
  SinkPanic {
    /// The panic's message.
    message: Utf8Bytes,
  },
  /// The caller's sink failed its final flush.
  #[error("the sink failed its final flush: {0}")]
  Sink(#[source] io::Error),
  /// A seek into the caller's sink failed, so what libavformat placed
  /// after it — a header it went back to patch, an index at the end — is
  /// not where it belongs. libavformat keeps no record of a failed seek,
  /// and a muxer may ignore the answer and write on; the writer guard
  /// keeps the first failure and writes nothing after it, and every call
  /// that reached libavformat names it
  /// ([`SeekRecord`](crate::writer_guard::SeekRecord)).
  #[error("a seek into the sink failed, so what libavformat placed after it is missing: {0}")]
  SinkSeek(#[source] io::Error),
  /// A write into the caller's sink failed, so bytes meant for it are
  /// not in it — whatever its own flush says. The I/O context keeps the
  /// first failed write's error (`AVIOContext.error`) and writes nothing
  /// after it; every call that reached libavformat reads it there once
  /// libavformat returns, and [`Output::into_sink`] once more after its
  /// last flush. The error is the sink's, as ffmpeg-next's write callback
  /// handed it to C (see [the module](self)).
  #[error("a write into the sink failed, so bytes meant for it are missing: {0}")]
  SinkWrite(#[source] ffmpeg_next::Error),
  /// The tap panicked in a call the writer guard made of it: the guard
  /// calls it no more, and what it saw of the sink stops where it
  /// panicked ([`SinkTap`]; the [guard](crate::writer_guard)). A panic in
  /// the closure [`Output::with_tap`] lends it to poisons it the same way:
  /// the guard taps nothing after it, and this answers every later lend.
  #[error("the sink's tap panicked, and was not called again")]
  TapPanicked,
  /// [`Output::with_tap`] asked for a tap, and none was set.
  #[error("no tap was set on the output")]
  NoTap,
  /// [`Output::with_tap`] asked for a tap of another type than the one
  /// set.
  #[error("the tap set on the output is not of the type asked for")]
  TapMismatch,
  /// libavformat's own error.
  #[error(transparent)]
  Ffmpeg(#[from] ffmpeg_next::Error),
  /// A packet could not be built from its carrier.
  #[error(transparent)]
  Build(#[from] PacketBuildError),
  /// A stream's codec parameters could not be rebuilt from its ticket.
  #[error(transparent)]
  Parameters(#[from] ParametersError),
}

/// What a muxer can say about carrying a codec, asked before the header
/// rather than learned from its failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodecQuery {
  /// The muxer can store the codec.
  Carried,
  /// The muxer cannot store the codec.
  NotCarried,
  /// The muxer cannot tell: the header is where it will say.
  Unknown,
}

/// How a stream's packets reach the container — what kind of stream
/// [`Output::add_stream`] makes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StreamMedia {
  /// A timed stream of the ticket's own media type, written packet by
  /// packet.
  Timed,
  /// An `AVMEDIA_TYPE_ATTACHMENT` stream whose extradata is the file —
  /// how Matroska carries an attachment, with its header. It never takes
  /// a packet.
  Attachment,
  /// A video stream whose disposition is exactly
  /// `AV_DISPOSITION_ATTACHED_PIC`, its picture written as its one
  /// packet after the header — how MP4 keeps cover art (`movenc.c`
  /// 184–189, 7606–7618 in FFmpeg 9.0.1).
  Cover,
}

/// Where a stream's extradata comes from ([`StreamSpec`]).
#[derive(Debug, Clone, Copy)]
enum Extradata<'a> {
  /// The ticket's own.
  Ticket,
  /// These bytes, in place of the ticket's.
  Stated(&'a [u8]),
  /// None: its caller writes it ([`Output::write_stream_extradata`]).
  Written,
}

/// What [`Output::add_stream`] needs to make one stream.
///
/// The codec parameters come from a [`CodecTicket`], rebuilt and copied
/// into the stream, but for the extradata, which is allocated once, as the
/// stream's; everything else the stream carries is set beside them. Texts
/// are Rust strings, refused by name if they hold a NUL.
#[derive(Debug, Clone, Copy)]
pub struct StreamSpec<'a> {
  ticket: &'a CodecTicket,
  time_base: Timebase,
  media: StreamMedia,
  extradata: Extradata<'a>,
  disposition: i32,
  frame_rate: Option<Timebase>,
  language: Option<&'a str>,
  filename: Option<&'a str>,
  mime_type: Option<&'a str>,
}

impl<'a> StreamSpec<'a> {
  /// A timed stream over `ticket`'s parameters, its packets stamped in
  /// `time_base` — the hint libavformat starts from; it may choose
  /// another at the header ([`Output::stream_time_base`]).
  pub const fn new(ticket: &'a CodecTicket, time_base: Timebase) -> Self {
    Self {
      ticket,
      time_base,
      media: StreamMedia::Timed,
      extradata: Extradata::Ticket,
      disposition: 0,
      frame_rate: None,
      language: None,
      filename: None,
      mime_type: None,
    }
  }

  /// Makes the stream of `media`'s kind.
  #[must_use]
  pub const fn with_media(mut self, media: StreamMedia) -> Self {
    self.media = media;
    self
  }

  /// Replaces the ticket's extradata — with an attachment's file, for
  /// [`StreamMedia::Attachment`]; `None` keeps the ticket's.
  #[must_use]
  pub const fn with_extradata(mut self, extradata: Option<&'a [u8]>) -> Self {
    self.extradata = match extradata {
      Some(bytes) => Extradata::Stated(bytes),
      None => Extradata::Ticket,
    };
    self
  }

  /// Adds the stream with no extradata, the ticket's neither: for the caller
  /// that writes it itself, before the header
  /// ([`Output::write_stream_extradata`]) — a record it makes of the
  /// configuration it holds — so that libavformat never holds the
  /// configuration the record is made of.
  #[must_use]
  pub const fn without_extradata(mut self) -> Self {
    self.extradata = Extradata::Written;
    self
  }

  /// The `AV_DISPOSITION_*` bits the stream declares. A
  /// [`StreamMedia::Cover`] stream declares exactly
  /// `AV_DISPOSITION_ATTACHED_PIC`, whatever is given here.
  #[must_use]
  pub const fn with_disposition(mut self, disposition: i32) -> Self {
    self.disposition = disposition;
    self
  }

  /// The average frame rate a video stream declares.
  #[must_use]
  pub const fn with_frame_rate(mut self, frame_rate: Option<Timebase>) -> Self {
    self.frame_rate = frame_rate;
    self
  }

  /// The stream's `language` metadata.
  #[must_use]
  pub const fn with_language(mut self, language: Option<&'a str>) -> Self {
    self.language = language;
    self
  }

  /// An attachment's `filename` metadata.
  #[must_use]
  pub const fn with_filename(mut self, filename: Option<&'a str>) -> Self {
    self.filename = filename;
    self
  }

  /// An attachment's `mimetype` metadata.
  #[must_use]
  pub const fn with_mime_type(mut self, mime_type: Option<&'a str>) -> Self {
    self.mime_type = mime_type;
    self
  }
}

/// One packet for [`Output::write_packet`], by kind, on carrier `C`.
#[non_exhaustive]
pub enum OutputPacket<'a, C: crate::FfmpegCarrier> {
  /// A video packet.
  Video(&'a VideoPacket<VideoPacketExtra, C::Buffer>),
  /// An audio packet.
  Audio(&'a AudioPacket<AudioPacketExtra, C::Buffer>),
  /// An audio packet behind a header its caller made: `header`, then the
  /// packet's payload, copied into the one packet built — MPEG-TS's raw
  /// AAC, which `mediaencode-ffmpeg`'s muxer frames in ADTS itself, so
  /// that MPEG-TS takes it as it is.
  AudioFramed {
    /// The packet: its payload, side data, times, flags and stream.
    packet: &'a AudioPacket<AudioPacketExtra, C::Buffer>,
    /// The bytes put before its payload.
    header: &'a [u8],
  },
  /// A video packet whose payload its caller writes, in place of the
  /// packet's own — and its entry of new extradata too, where it names
  /// one: H.264's, HEVC's and VVC's units behind their lengths, and their
  /// configuration record, which `mediaencode-ffmpeg`'s muxer makes of an
  /// Annex B stream itself, so that libavformat is handed the form it
  /// converts nothing of. The one packet built is allocated at the
  /// payload's size and written in place ([`InPlace`]).
  VideoWritten {
    /// The packet: its side data, times, flags and stream. Its payload is
    /// not copied.
    packet: &'a VideoPacket<VideoPacketExtra, C::Buffer>,
    /// The payload, written in place.
    payload: InPlace<'a>,
    /// The bytes written in place of the packet's entry of new extradata
    /// (`AV_PKT_DATA_NEW_EXTRADATA`), where it holds one; `None` to copy
    /// it as it is.
    new_extradata: Option<InPlace<'a>>,
  },
  /// A subtitle packet.
  Subtitle(&'a SubtitlePacket<SubtitlePacketExtra, C::Buffer>),
  /// A timed-data packet.
  Data(&'a DataPacket<DataPacketExtra, C::Buffer>),
  /// A [`StreamMedia::Cover`] stream's one picture.
  Cover(&'a AttachmentPacket<AttachmentPacketExtra, C::Buffer>),
}

/// A packet's timestamps in its stream's time base, as the caller
/// rescaled them — what libavformat is handed, in place of the
/// carrier's own.
///
/// `i64::MIN` is libavformat's `AV_NOPTS_VALUE`: a presentation or decode
/// time of that count reads as none at all, so a caller refuses such a
/// time before building these — `mediaencode-ffmpeg`'s muxer does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PacketTimes {
  pts: Option<i64>,
  dts: Option<i64>,
  duration: i64,
}

impl PacketTimes {
  /// The presentation and decode timestamps, and the duration (`0` for
  /// unknown), each counted in the stream's time base.
  pub const fn new(pts: Option<i64>, dts: Option<i64>, duration: i64) -> Self {
    Self { pts, dts, duration }
  }
}

/// What libavformat's packet path reads of a stream's codec parameters,
/// as the stream holds them once [`Output::add_stream`] made it — the
/// facts a caller needs to keep a packet from a rule libavformat would
/// apply only after taking it ([`Output::stream_codec`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamCodec {
  codec: CodecId,
  video_delay: i32,
  sample_rate: i32,
  channels: i32,
  frame_size: i32,
  frame_duration: i32,
  block_align: i32,
  initial_padding: i32,
  profile: i32,
  codec_tag: u32,
  format: i32,
  bits_per_coded_sample: i32,
  extradata: Vec<u8>,
}

impl StreamCodec {
  /// The stream's codec.
  pub const fn codec(&self) -> CodecId {
    self.codec
  }

  /// How many frames a video stream's decoder holds back before the
  /// first comes out (`video_delay`): above zero for a stream that
  /// reorders, whose packets' presentation times libavformat cannot
  /// make up from their decode times.
  pub const fn video_delay(&self) -> i32 {
    self.video_delay
  }

  /// An audio stream's sample rate, or `0`.
  pub const fn sample_rate(&self) -> i32 {
    self.sample_rate
  }

  /// An audio stream's channel count, or `0`.
  pub const fn channels(&self) -> i32 {
    self.channels
  }

  /// The samples in each of an audio stream's frames where the codec
  /// fixes them, or `0`.
  pub const fn frame_size(&self) -> i32 {
    self.frame_size
  }

  /// The samples every frame of an audio stream's codec holds, as
  /// libavcodec tells them from its parameters alone
  /// (`av_get_audio_frame_duration2` of no bytes), or `0` where the codec
  /// does not fix them.
  pub const fn frame_duration(&self) -> i32 {
    self.frame_duration
  }

  /// An audio stream's bytes per block, or `0`.
  pub const fn block_align(&self) -> i32 {
    self.block_align
  }

  /// The stream's codec profile, as libavformat's writers compare it
  /// (`AVCodecParameters.profile`) — MP4 writes its sync-sample table for
  /// an AAC track whose profile is USAC's (`movenc.c` 3412–3418 in FFmpeg
  /// 9.0.1) — or `AV_PROFILE_UNKNOWN`, `-99`, where none is stated.
  pub const fn profile(&self) -> i32 {
    self.profile
  }

  /// The codec tag the stream is written with, as the muxer's tag table
  /// and libavformat's stream-copy rule settled it — `H264` for H.264 into
  /// AVI where the source stated none — or `0`.
  pub const fn codec_tag(&self) -> u32 {
    self.codec_tag
  }

  /// A video stream's pixel format, or an audio stream's sample format,
  /// as the integer it is stored as (`AVCodecParameters.format`).
  pub const fn format(&self) -> i32 {
    self.format
  }

  /// The bits a coded sample takes (`bits_per_coded_sample`): a raw
  /// picture's bits per pixel, or `0`.
  pub const fn bits_per_coded_sample(&self) -> i32 {
    self.bits_per_coded_sample
  }

  /// The samples an audio stream's encoder put before its first, or
  /// `0`.
  pub const fn initial_padding(&self) -> i32 {
    self.initial_padding
  }

  /// The stream's extradata — its codec's configuration — as the stream
  /// holds it, without the padding.
  pub fn extradata(&self) -> &[u8] {
    &self.extradata
  }

  /// The extradata, taken.
  pub fn into_extradata(self) -> Vec<u8> {
    self.extradata
  }
}

/// libavformat's muxing context over a caller's sink — see [the
/// module](self).
pub struct Output<W> {
  /// The context, owned: allocated by [`Self::open`], freed exactly once
  /// — by `Drop`, or by [`Self::into_sink`] — and always before `io`.
  ctx: NonNull<AVFormatContext>,
  /// The I/O context over the guarded sink. `ctx.pb` points at it, and
  /// `AVFMT_FLAG_CUSTOM_IO` keeps libavformat from closing it.
  io: ManuallyDrop<StreamIo>,
  /// The `AVIOContext` `io` owns — `ctx.pb` — kept so that `&self` can
  /// read the failed write it keeps. Owns nothing: freed with `io`.
  pb: NonNull<AVIOContext>,
  /// The writer guard's latch, to name a sink's panic.
  latch: Arc<PanicLatch>,
  /// The writer guard's record of a failed seek, to name it.
  seeks: Arc<SeekRecord>,
  /// The word that closes the sink, said as a context whose call failed is
  /// torn down ([`SinkClosed`]).
  closed: Arc<SinkClosed>,
  /// The tap's slot, shared with the guard ([`Self::set_tap`]).
  tap: Arc<TapSlot>,
  phase: OutputPhase,
  /// libavformat's error the call that failed answered, kept for
  /// [`Self::into_sink`] (R22, Codex R21 1); the sink's own faults are read
  /// again where they are kept — the latch, the seek record, the I/O
  /// context's error.
  failure: Option<ffmpeg_next::Error>,
  /// The sink's type, held by `io` type-erased.
  _sink: PhantomData<fn(W) -> W>,
}

// SAFETY: the context and the I/O context are heap allocations tied to no
// thread, and every access to either goes through `&mut self` — `&self`
// methods read fields libavformat writes only inside `&mut self` calls —
// so moving an `Output` to another thread moves exclusive ownership of
// both. The sink inside the I/O context is a `W: Send` (`open` demands
// it), and the tap the guard and this value share a `SinkTap: Send`
// behind a lock. `Sync` is not implemented.
unsafe impl<W: Send> Send for Output<W> {}

impl<W> Output<W> {
  /// The phase the context is in.
  pub const fn phase(&self) -> OutputPhase {
    self.phase
  }

  /// The muxer's short name — `"matroska"`, `"mp4"`.
  pub fn container(&self) -> &'static str {
    // SAFETY: `ctx` is live, and its `oformat` is the static muxer
    // `open` found, never null on a context `open` returned; its `name`
    // is a NUL-terminated literal in libavformat's static tables.
    unsafe {
      let oformat = (*self.ctx.as_ptr()).oformat;
      crate::ffi::table_text((*oformat).name, 256).unwrap_or("")
    }
  }

  /// The muxer's MIME type — `"video/x-matroska"` — where it states one:
  /// what tells apart two muxers of one name, as libavformat's two
  /// `"matroska"` muxers are told apart (`matroskaenc.c` 3715–3800 in FFmpeg
  /// 9.0.1).
  pub fn container_mime_type(&self) -> Option<&'static str> {
    // SAFETY: as [`Self::container`]; `mime_type` is null or a
    // NUL-terminated literal in libavformat's static tables, and
    // `table_text` answers `None` for null.
    unsafe {
      let oformat = (*self.ctx.as_ptr()).oformat;
      crate::ffi::table_text((*oformat).mime_type, 256)
    }
  }

  /// Whether the muxer refuses a packet whose decode time equals the
  /// last one written on its stream — libavformat's rule for every muxer
  /// without `AVFMT_TS_NONSTRICT`, on every stream but a subtitle or data
  /// stream, and only after a stream's first nonzero decode time
  /// (`compute_muxer_pkt_fields`, `libavformat/mux.c` 557–566 in FFmpeg
  /// 9.0.1). A muxer with `AVFMT_NOTIMESTAMPS` ignores the check, and
  /// answers `false` here.
  pub fn strict_decode_times(&self) -> bool {
    // SAFETY: as [`Self::container`] — a plain integer field of the
    // static muxer.
    let flags = unsafe { (*(*self.ctx.as_ptr()).oformat).flags };
    flags & (AVFMT_TS_NONSTRICT | AVFMT_NOTIMESTAMPS) == 0
  }

  /// Whether the muxer can store `codec`, asked of libavformat
  /// (`avformat_query_codec`) before the header rather than learned from
  /// its failure.
  pub fn query_codec(&self, codec: CodecId) -> CodecQuery {
    // SAFETY: `ctx` is live and `oformat` is its static muxer; the
    // redeclared shim takes the codec id as a plain `c_int`, so no
    // bindgen enum is formed from it, and libavformat answers every
    // integer (its tag tables are searched, never indexed).
    let answer = unsafe {
      let ctx = self.ctx.as_ptr();
      c_shims::avformat_query_codec((*ctx).oformat, codec.raw(), (*ctx).strict_std_compliance)
    };
    match answer {
      1.. => CodecQuery::Carried,
      0 => CodecQuery::NotCarried,
      _ => CodecQuery::Unknown,
    }
  }

  /// The time base libavformat chose for `stream` — after the header,
  /// the one its packets must be counted in.
  pub fn stream_time_base(&self, stream: usize) -> Result<Timebase, OutputError> {
    let st = self.stream(stream)?;
    // SAFETY: `st` is a live stream of the live context.
    let AVRational { num, den } = unsafe { (*st).time_base };
    match (num > 0, NonZeroI32::new(den)) {
      (true, Some(nz)) if den > 0 => Ok(Timebase::new(num, nz)),
      _ => Err(OutputError::TimeBase { stream, num, den }),
    }
  }

  /// The samples libavcodec counts of a packet of `frame_bytes` bytes on
  /// the audio stream `stream`, of the stream's parameters and the packet's
  /// size (`av_get_audio_frame_duration2`, `libavcodec/utils.c` 578–833 in
  /// FFmpeg 9.0.1) — what libavformat adds to its count of the stream's
  /// next decode time (`compute_muxer_pkt_fields`, `libavformat/mux.c`
  /// 581–590); `0` where it counts none. Of the parameters as they stand;
  /// nothing allocated.
  pub fn audio_frame_samples(&self, stream: usize, frame_bytes: usize) -> Result<i32, OutputError> {
    let st = self.stream(stream)?;
    // A packet's size is an `int`: none larger is built.
    let bytes = c_int::try_from(frame_bytes).unwrap_or(c_int::MAX);
    // SAFETY: `st` is a live stream of the live context and its
    // `codecpar` the stream's own. libavcodec reads the parameters' plain
    // fields, and compares the extradata's pointer with null, writing
    // nothing.
    Ok(unsafe { av_get_audio_frame_duration2((*st).codecpar, bytes) })
  }

  /// The duration libavformat gives a packet of `frame_bytes` bytes on the
  /// audio stream `stream` that states none, in the stream's time base
  /// (`guess_pkt_duration`, `libavformat/mux.c` 624–631 in FFmpeg 9.0.1):
  /// libavcodec's count of the packet's samples, of the stream's parameters
  /// and the packet's size (`av_get_audio_frame_duration2`,
  /// `libavcodec/utils.c` 578–833), at the stream's sample rate as
  /// `av_rescale_q` rounds it — `0` where it counts none or the stream
  /// states no sample rate. Of the parameters as they stand; nothing
  /// allocated.
  pub fn guessed_audio_duration(
    &self,
    stream: usize,
    frame_bytes: usize,
  ) -> Result<i64, OutputError> {
    let st = self.stream(stream)?;
    // A packet's size is an `int`: none larger is built.
    let bytes = c_int::try_from(frame_bytes).unwrap_or(c_int::MAX);
    // SAFETY: `st` is a live stream of the live context and its
    // `codecpar` the stream's own. libavcodec reads the parameters' plain
    // fields, and compares the extradata's pointer with null, writing
    // nothing; `av_rescale_q` is arithmetic on the values passed.
    unsafe {
      let par = (*st).codecpar;
      let samples = av_get_audio_frame_duration2(par, bytes);
      let rate = (*par).sample_rate;
      Ok(if samples != 0 && rate != 0 {
        av_rescale_q(
          i64::from(samples),
          AVRational { num: 1, den: rate },
          (*st).time_base,
        )
      } else {
        0
      })
    }
  }

  /// The bytes libavformat has written into the sink so far, those its I/O
  /// context still buffers among them — `avio_tell`, the position it
  /// writes at next (`libavformat/avio.h` 494–497 in FFmpeg 9.0.1). Asked
  /// after the header, the header's size: what a muxer that counts its
  /// file in 32 bits counts it from.
  pub fn position(&self) -> i64 {
    // SAFETY: `pb` is the I/O context `io` owns, live for as long as this
    // value is; `avio_seek` with `SEEK_CUR` and an offset of 0 reads the
    // context's position and buffer pointers and answers without calling
    // the sink or writing a field (`aviobuf.c` 236–261).
    unsafe { avio_seek(self.pb.as_ptr(), 0, ffmpeg_next::ffi::SEEK_CUR) }
  }

  /// The number of streams added so far.
  pub fn streams(&self) -> usize {
    // SAFETY: a plain integer field of the live context.
    unsafe { (*self.ctx.as_ptr()).nb_streams as usize }
  }

  /// The panic the sink raised, if it raised one.
  pub fn sink_panic(&self) -> Option<Utf8Bytes> {
    self.latch.message()
  }

  /// Sets the tap over every byte the sink takes ([`SinkTap`]): from the
  /// header's first byte to the last the output writes, each run at
  /// libavformat's offset, in the order the sink takes them.
  ///
  /// Only while the context is being built, and once — the header writes
  /// the first byte — otherwise refused, the tap dropped:
  /// [`OutputError::OutOfOrder`] of [`OutputCall::Tap`], or
  /// [`OutputError::FailedEarlier`] after a call that failed.
  pub fn set_tap<T: SinkTap>(&mut self, tap: T) -> Result<(), OutputError> {
    self.require(OutputCall::Tap, OutputPhase::Building)?;
    // Judged before the tap is boxed, so that a refusal allocates nothing;
    // `&mut self` keeps the slot as judged until it is filled.
    if self.tap.tap().is_some() || !self.tap.fill(Box::new(tap)) {
      return Err(OutputError::OutOfOrder {
        call: OutputCall::Tap,
        phase: self.phase,
      });
    }
    Ok(())
  }

  /// Lends the tap [`Self::set_tap`] set to `f`, as its own type `T`, and
  /// answers what `f` does — in any phase, for the extent of `f` alone.
  ///
  /// The tap's lock, which the writer guard takes at each write, is held
  /// only while `f` runs, and `&mut self` keeps every other call of this
  /// value out of it: the guard writes only within those calls, so the lock
  /// is never contended.
  ///
  /// A panic in `f` unwinds to the caller and poisons the tap, as a panic
  /// in the guard's call of it does: the guard taps nothing after it, and
  /// every later call answers [`OutputError::TapPanicked`]. That fails
  /// closed; a caller that judges the file in `f` keeps `f` from
  /// panicking.
  ///
  /// Refused by name: no tap set ([`OutputError::NoTap`]); a tap that
  /// panicked in a call the guard made of it ([`OutputError::TapPanicked`]),
  /// whose state its panic may have left anywhere; a tap of another type
  /// ([`OutputError::TapMismatch`]).
  pub fn with_tap<T: SinkTap, R>(&mut self, f: impl FnOnce(&mut T) -> R) -> Result<R, OutputError> {
    let tap = self.tap.tap().ok_or(OutputError::NoTap)?;
    let mut tap = tap.lock().map_err(|_| OutputError::TapPanicked)?;
    let tap: &mut dyn Any = &mut **tap;
    let tap = tap.downcast_mut::<T>().ok_or(OutputError::TapMismatch)?;
    Ok(f(tap))
  }

  /// Test support: runs `hook` around libavformat's take of each packet
  /// [`Self::write_packet`] writes — with `true` just before
  /// `av_interleaved_write_frame`, the packet built, and with `false` as
  /// it answers — so that a law holds libavutil's allocations to a size
  /// during a packet's write alone (the write audit's design gate,
  /// condition 5). Set once: a second is ignored. An output of none locks
  /// and allocates nothing for it.
  #[cfg(any(test, feature = "test-support"))]
  #[doc(hidden)]
  pub fn set_write_hook(&mut self, hook: impl FnMut(bool) + Send + 'static) {
    // A second hook is a law's error; the first stands.
    let _ = self.tap.set_hook(Box::new(hook));
  }

  /// Test support: `change` rewrites the bytes libavformat hands the sink,
  /// in place and keeping their length, before the sink and the tap see
  /// them — libavformat writing otherwise, as a muxer's laws make it. It
  /// is handed each write's offset (as [`SinkTap::took`] is) and its bytes,
  /// a copy of libavformat's, and should depend on nothing else: the part
  /// of a write the sink did not take is handed again at its own offset.
  ///
  /// From the next write on, in any phase; a second replaces the first. A
  /// change that panics is named as the sink's panic
  /// ([`OutputError::SinkPanic`]), and nothing more reaches the sink. Once
  /// the position is lost ([`SinkTap::lost`]) no offset is left to hand it,
  /// and the writes pass unchanged.
  #[cfg(any(test, feature = "test-support"))]
  #[doc(hidden)]
  pub fn set_write_plant(&mut self, change: impl FnMut(u64, &mut [u8]) + Send + 'static) {
    self.tap.plant(Box::new(change));
  }

  /// Whether libavformat moves every stream's times when the first one it
  /// writes lies below the lowest its stream allows
  /// (`handle_avoid_negative_ts`, `libavformat/mux.c` 636–717; the mode,
  /// 411–421, in FFmpeg 9.0.1). A muxer that takes negative times as they
  /// are (`AVFMT_TS_NEGATIVE`: MP4) or writes none
  /// (`AVFMT_NOTIMESTAMPS`) is left alone.
  pub fn shifts_early_times(&self) -> bool {
    // SAFETY: as [`Self::container`] — a plain integer field of the
    // static muxer.
    let flags = unsafe { (*(*self.ctx.as_ptr()).oformat).flags };
    flags & (AVFMT_TS_NEGATIVE | AVFMT_NOTIMESTAMPS) == 0
  }

  /// What libavformat's packet path reads of `stream`'s codec parameters,
  /// as the stream holds them ([`StreamCodec`]).
  pub fn stream_codec(&self, stream: usize) -> Result<StreamCodec, OutputError> {
    self.stream_codec_of(stream, None)
  }

  /// [`Self::stream_codec`], with `extradata` in place of the stream's,
  /// which is not copied: the stream as its caller stated it, where it holds
  /// another form of the same configuration that the caller made of it
  /// ([`Self::write_stream_extradata`]) — for the caller whose rules read the
  /// configuration as stated, and whose file is the one it would be of that.
  pub fn stream_codec_stated(
    &self,
    stream: usize,
    extradata: Vec<u8>,
  ) -> Result<StreamCodec, OutputError> {
    self.stream_codec_of(stream, Some(extradata))
  }

  fn stream_codec_of(
    &self,
    stream: usize,
    stated: Option<Vec<u8>>,
  ) -> Result<StreamCodec, OutputError> {
    let st = self.stream(stream)?;
    // SAFETY: `st` is a live stream of the live context and its
    // `codecpar` the stream's own; plain integer fields are read, the
    // codec id and media type as the integers they are stored as, and the
    // extradata as the `extradata_size` bytes libavutil allocated (null
    // when there is none). `av_get_audio_frame_duration2` reads the same
    // parameters' plain fields and writes nothing.
    unsafe {
      let par = (*st).codecpar;
      let extradata = match (
        stated,
        (*par).extradata,
        usize::try_from((*par).extradata_size),
      ) {
        (Some(stated), ..) => stated,
        (None, data, Ok(len)) if !data.is_null() && len > 0 => {
          core::slice::from_raw_parts(data, len).to_vec()
        }
        _ => Vec::new(),
      };
      // libavcodec reads only the parameters' plain fields, and answers
      // zero for a codec it does not know.
      let audio = read_unaligned(addr_of!((*par).codec_type).cast::<i32>())
        == ffmpeg_next::ffi::AVMediaType::AVMEDIA_TYPE_AUDIO as i32;
      let frame_duration = if audio {
        ffmpeg_next::ffi::av_get_audio_frame_duration2(par, 0)
      } else {
        0
      };
      Ok(StreamCodec {
        codec: CodecId::from_raw(read_unaligned(addr_of!((*par).codec_id).cast::<i32>())),
        video_delay: (*par).video_delay,
        sample_rate: (*par).sample_rate,
        channels: (*par).ch_layout.nb_channels,
        frame_size: (*par).frame_size,
        frame_duration,
        block_align: (*par).block_align,
        initial_padding: (*par).initial_padding,
        profile: (*par).profile,
        codec_tag: (*par).codec_tag,
        format: (*par).format,
        bits_per_coded_sample: (*par).bits_per_coded_sample,
        extradata,
      })
    }
  }

  /// The stream at `index`, or a refusal naming it.
  fn stream(&self, index: usize) -> Result<*mut AVStream, OutputError> {
    if index >= self.streams() {
      return Err(OutputError::NoSuchStream { stream: index });
    }
    // SAFETY: `streams` holds `nb_streams` live stream pointers, and
    // `index` is below that count.
    Ok(unsafe { *(*self.ctx.as_ptr()).streams.add(index) })
  }

  /// libavformat's `code`, named — the sink's panic first, if it raised
  /// one, then a seek it failed, then a write it failed: libavformat
  /// reports each as the I/O error the guard or the sink answered, folded
  /// into whatever it was doing, or not at all.
  fn fault(&self, code: c_int) -> OutputError {
    self
      .sink_fault()
      .unwrap_or_else(|| OutputError::Ffmpeg(ffmpeg_next::Error::from(code)))
  }

  /// What the sink did that libavformat cannot be trusted to report: a
  /// panic, else a failed seek, else a failed write — the first the I/O
  /// context kept (see [the module](self)).
  fn sink_fault(&self) -> Option<OutputError> {
    if let Some(message) = self.latch.message() {
      return Some(OutputError::SinkPanic { message });
    }
    if let Some(error) = self.seeks.failure() {
      return Some(OutputError::SinkSeek(error));
    }
    // SAFETY: `pb` is the I/O context `io` owns, live for as long as this
    // value is (it is freed only by `Drop` or `into_sink`, which consume
    // it); `error` is a plain `int` field libavformat writes only inside
    // the calls this type makes through `&mut self`, which have returned.
    let written = unsafe { (*self.pb.as_ptr()).error };
    (written < 0).then(|| OutputError::SinkWrite(ffmpeg_next::Error::from(written)))
  }

  /// libavformat's answer `status` to a call that reached the sink, named:
  /// the sink's own fault first, whatever libavformat answered — a muxer
  /// may carry on past a seek it failed and answer success, and the
  /// header answers success over a write its own last flush failed — then
  /// libavformat's error.
  fn settled(&self, status: c_int) -> Result<(), OutputError> {
    match self.sink_fault() {
      Some(fault) => Err(fault),
      None if status < 0 => Err(OutputError::Ffmpeg(ffmpeg_next::Error::from(status))),
      None => Ok(()),
    }
  }

  /// Leaves the context failed by `error`, the failure of a call that
  /// reached libavformat (R22, Codex R21 1): [`OutputPhase::Failed`], and
  /// libavformat's own error kept for [`Self::into_sink`] — the first such,
  /// should a later call fail as well.
  fn failed(&mut self, error: OutputError) -> OutputError {
    self.phase = OutputPhase::Failed;
    if let OutputError::Ffmpeg(code) = &error {
      self.failure.get_or_insert(*code);
    }
    error
  }

  /// Refuses `call` unless the context is `phase`.
  fn require(&self, call: OutputCall, phase: OutputPhase) -> Result<(), OutputError> {
    if self.phase == phase {
      Ok(())
    } else if self.phase == OutputPhase::Failed {
      Err(OutputError::FailedEarlier { call })
    } else {
      Err(OutputError::OutOfOrder {
        call,
        phase: self.phase,
      })
    }
  }
}

impl<W: Write + Seek + Send + 'static> Output<W> {
  /// Opens a context for the muxer libavformat names `container` — its
  /// short name, `"matroska"` or `"mp4"` — writing into `sink`.
  ///
  /// Refused by name: a name libavformat does not know, a name holding a
  /// NUL, and a muxer that writes no byte stream of its own. `sink` is
  /// dropped with a refusal: nothing was written into it.
  pub fn open(sink: W, container: &str) -> Result<Self, OutputError> {
    let name = CString::new(container).map_err(|_| OutputError::Nul {
      text: OutputText::ContainerName,
    })?;
    // SAFETY: `name` is a NUL-terminated string live for the call; the
    // other two arguments may be null. libavformat answers a static
    // muxer or null.
    let oformat = unsafe { av_guess_format(name.as_ptr(), ptr::null(), ptr::null()) };
    if oformat.is_null() {
      return Err(OutputError::UnknownContainer {
        name: Utf8Bytes::from(container),
      });
    }
    // SAFETY: `oformat` is a non-null static muxer; `flags` is a plain
    // integer field of it.
    if unsafe { (*oformat).flags } & AVFMT_NOFILE != 0 {
      return Err(OutputError::NoByteStream {
        name: Utf8Bytes::from(container),
      });
    }

    let (guarded, latch, seeks) = GuardedWriter::new(sink);
    let closed = guarded.closer();
    let tap = guarded.tap_slot();
    let mut io = StreamIo::from_write_seek(guarded)?;
    // `from_write_seek` answers a live I/O context or an error, so the
    // pointer is never null; checked rather than assumed, before anything
    // else is allocated.
    let Some(pb) = NonNull::new(io.as_mut_ptr()) else {
      // Nothing written: the sink is shut before the I/O context drops,
      // so that its call of the sink's flush is refused (R22, Codex R21 1).
      closed.close();
      return Err(OutputError::Ffmpeg(ffmpeg_next::Error::Other {
        errno: libc::ENOMEM,
      }));
    };
    let mut ctx: *mut AVFormatContext = ptr::null_mut();
    // SAFETY: `ctx` is a valid out-pointer; `oformat` is the static muxer
    // just found, so the two names may be null. On failure libavformat
    // leaves `ctx` null and owns nothing of ours.
    let status =
      unsafe { avformat_alloc_output_context2(&mut ctx, oformat, ptr::null(), ptr::null()) };
    let Some(ctx) = NonNull::new(ctx).filter(|_| status >= 0) else {
      // A success with no context is one `avformat_alloc_output_context2`
      // never answers (`mux.c` 95–159); named as libavformat's unknown
      // error, not as an errno it did not report.
      let code = if status < 0 {
        status
      } else {
        ffmpeg_next::ffi::AVERROR_UNKNOWN
      };
      // As above: nothing written, the sink shut before the I/O context
      // drops (R22, Codex R21 1).
      closed.close();
      return Err(OutputError::Ffmpeg(ffmpeg_next::Error::from(code)));
    };
    // SAFETY: `ctx` is the live context just allocated, and nothing else
    // holds it. `pb` is set to the I/O context this value keeps alive
    // longer than the context — `Drop` and `into_sink` free the context
    // first — and `AVFMT_FLAG_CUSTOM_IO` tells libavformat the I/O
    // context is the caller's, so it never closes or frees it.
    unsafe {
      (*ctx.as_ptr()).pb = pb.as_ptr();
      (*ctx.as_ptr()).flags |= AVFMT_FLAG_CUSTOM_IO;
    }
    Ok(Self {
      ctx,
      io: ManuallyDrop::new(io),
      pb,
      latch,
      seeks,
      closed,
      tap,
      phase: OutputPhase::Building,
      failure: None,
      _sink: PhantomData,
    })
  }

  /// Turns libavformat's automatic bitstream filters on or off
  /// (`AVFMT_FLAG_AUTO_BSF`, on by default: `libavformat/options_table.h`
  /// 42 in FFmpeg 9.0.1). With them on, a muxer may filter a stream's
  /// packets before it writes them (`check_bitstream`, `mux.c` 1056–1073)
  /// — strip AAC's ADTS headers, join VP9 frames into superframes or PGS
  /// segments into display sets — so what reaches the file is not what
  /// was handed over; with them off, every packet is written as it was
  /// handed over, or refused by the muxer.
  ///
  /// Only while the context is being built: libavformat decides at the
  /// first packet.
  pub fn set_automatic_filters(&mut self, on: bool) -> Result<(), OutputError> {
    self.require(OutputCall::AutomaticFilters, OutputPhase::Building)?;
    // SAFETY: a plain integer field of the live context, read by
    // libavformat only when it writes a packet, after the header.
    unsafe {
      let ctx = self.ctx.as_ptr();
      if on {
        (*ctx).flags |= AVFMT_FLAG_AUTO_BSF;
      } else {
        (*ctx).flags &= !AVFMT_FLAG_AUTO_BSF;
      }
    }
    Ok(())
  }

  /// Sets the MOV family's `write_btrt` option — whether its sample entries
  /// hold a `btrt` box of their track's bit rates (`movenc.c` 125, 1550,
  /// 2284, 3047 in FFmpeg 9.0.1), by default MP4's mode alone (8335–8337).
  ///
  /// Only while the context is being built: the muxer reads it at its
  /// start. A muxer of no such option refuses it, the context as it was
  /// (`AVERROR_OPTION_NOT_FOUND`, [`OutputError::Ffmpeg`]).
  pub fn set_write_btrt(&mut self, on: bool) -> Result<(), OutputError> {
    self.require(OutputCall::MuxerOption, OutputPhase::Building)?;
    // SAFETY: `ctx` is live and being built; its `priv_data` is the
    // muxer's private context, allocated with its options' defaults at
    // `avformat_alloc_output_context2`, or null of a muxer of none, which
    // `av_opt_set_int` answers as an option it does not find. The name is
    // a NUL-terminated literal; nothing is searched but the context itself.
    let status = unsafe {
      av_opt_set_int(
        (*self.ctx.as_ptr()).priv_data,
        c"write_btrt".as_ptr(),
        i64::from(on),
        0,
      )
    };
    if status < 0 {
      return Err(OutputError::Ffmpeg(ffmpeg_next::Error::from(status)));
    }
    Ok(())
  }

  /// Adds one stream, as `spec` describes it, and answers its index.
  ///
  /// Only while the context is being built. The texts are refused by
  /// name before anything is added; a failure after the stream was
  /// added leaves the context [`OutputPhase::Failed`], since libavformat
  /// would write a header for a stream half made.
  pub fn add_stream(&mut self, spec: &StreamSpec<'_>) -> Result<usize, OutputError> {
    self.require(OutputCall::AddStream, OutputPhase::Building)?;
    let language = optional_text(spec.language, OutputText::Language)?;
    let filename = optional_text(spec.filename, OutputText::Filename)?;
    let mime_type = optional_text(spec.mime_type, OutputText::MimeType)?;
    let extradata = match spec.extradata {
      Extradata::Ticket => spec.ticket.extradata(),
      Extradata::Stated(bytes) => bytes,
      Extradata::Written => &[],
    };
    if extradata.len() > (c_int::MAX - AV_INPUT_BUFFER_PADDING_SIZE) as usize {
      return Err(OutputError::ExtradataTooLarge {
        bytes: extradata.len(),
      });
    }
    // Rebuilt before the stream exists, so its failure adds nothing; without
    // the extradata, which the stream is given below, its one allocation.
    let parameters = spec.ticket.rebuild_without_extradata()?;

    let ctx = self.ctx.as_ptr();
    // SAFETY: `ctx` is live and still being built; a null codec is
    // allowed. libavformat answers the new stream, owned by the context,
    // or null.
    let st = unsafe { avformat_new_stream(ctx, ptr::null()) };
    if st.is_null() {
      // libavformat added nothing — an allocation, or its `max_streams`
      // reached — and is not asked to go on (R22, Codex R21 1).
      return Err(self.failed(OutputError::Ffmpeg(ffmpeg_next::Error::Other {
        errno: libc::ENOMEM,
      })));
    }
    // From here a failure leaves a stream libavformat would write.
    self.phase = OutputPhase::Failed;

    // SAFETY: `st` is the live stream just added, its `codecpar`
    // allocated by `avformat_new_stream`; `parameters` owns a live
    // `AVCodecParameters` (rebuilt and null-checked by the ticket). The
    // copy allocates the stream's own side data and channel map.
    let status = unsafe { avcodec_parameters_copy((*st).codecpar, parameters.as_ptr()) };
    if status < 0 {
      let error = self.fault(status);
      return Err(self.failed(error));
    }
    drop(parameters);
    // SAFETY: `st` is live, and its `codecpar` is the stream's own,
    // filled just above; nothing else holds either.
    let par = unsafe { (*st).codecpar };

    match spec.media {
      StreamMedia::Timed => {}
      // SAFETY: `par` is the stream's own parameters; the media type is
      // stored as the integer it is, so no bindgen enum is formed.
      StreamMedia::Attachment => unsafe {
        write_unaligned(
          addr_of_mut!((*par).codec_type).cast::<i32>(),
          MEDIA_ATTACHMENT,
        );
      },
      // SAFETY: as above.
      StreamMedia::Cover => unsafe {
        write_unaligned(addr_of_mut!((*par).codec_type).cast::<i32>(), MEDIA_VIDEO);
      },
    }
    // SAFETY: `par` is the stream's own, its extradata null: the parameters
    // it was copied from hold none. `extradata` fits the `int` size with its
    // padding (judged above).
    if let Err(code) = unsafe { give_extradata(par, extradata) } {
      let error = self.fault(code);
      return Err(self.failed(error));
    }
    // SAFETY: `par` is the stream's own, and `ctx` the live context
    // whose static muxer's tag table is read.
    unsafe { settle_codec_tag(ctx, par) };
    if spec.media == StreamMedia::Timed {
      // SAFETY: `par` is the stream's own; plain fields.
      unsafe { stream_copy_audio_rule(par) };
    }

    let disposition = match spec.media {
      StreamMedia::Cover => AV_DISPOSITION_ATTACHED_PIC,
      _ => spec.disposition,
    };
    // SAFETY: `st` is live and the context is still being built: these
    // are the plain fields libavformat reads at the header — the time
    // base it starts from, the disposition, the sample aspect ratio the
    // header checks against the parameters' (`mux.c`'s init_muxer), and
    // the frame rate.
    unsafe {
      (*st).time_base = rational(spec.time_base);
      (*st).disposition = disposition;
      (*st).sample_aspect_ratio = (*par).sample_aspect_ratio;
      if let Some(rate) = spec.frame_rate {
        (*st).avg_frame_rate = rational(rate);
      }
    }
    for (key, value) in [
      (c"language", &language),
      (c"filename", &filename),
      (c"mimetype", &mime_type),
    ] {
      if let Some(value) = value {
        // SAFETY: `st` is live; `av_dict_set` copies key and value (no
        // `DONT_STRDUP` flag), both NUL-terminated and live for the call.
        let status = unsafe {
          av_dict_set(
            addr_of_mut!((*st).metadata),
            key.as_ptr(),
            value.as_ptr(),
            0,
          )
        };
        if status < 0 {
          let error = self.fault(status);
          return Err(self.failed(error));
        }
      }
    }

    self.phase = OutputPhase::Building;
    // SAFETY: a plain integer field of the live stream.
    Ok(unsafe { (*st).index } as usize)
  }

  /// Adds one chapter: `start` and `end` counted in `time_base`.
  ///
  /// Only while the context is being built. libavformat does not judge a
  /// chapter here; a muxer that cannot write one fails its header
  /// instead, so a caller judges the span first.
  pub fn add_chapter(
    &mut self,
    id: i64,
    time_base: Timebase,
    start: i64,
    end: i64,
    title: Option<&str>,
  ) -> Result<(), OutputError> {
    self.require(OutputCall::AddChapter, OutputPhase::Building)?;
    let title = optional_text(title, OutputText::ChapterTitle)?;
    let ctx = self.ctx.as_ptr();
    // SAFETY: a plain integer field of the live context.
    let count = unsafe { (*ctx).nb_chapters };
    let Ok(mut count) = c_int::try_from(count) else {
      return Err(OutputError::TooManyChapters);
    };
    if count == c_int::MAX {
      return Err(OutputError::TooManyChapters);
    }
    // SAFETY: a zeroed allocation the size of an `AVChapter`, the way
    // libavformat allocates its own (`avpriv_new_chapter`); null on
    // failure, checked before any write.
    let chapter = unsafe { av_mallocz(size_of::<AVChapter>()) }.cast::<AVChapter>();
    if chapter.is_null() {
      return Err(OutputError::Ffmpeg(ffmpeg_next::Error::Other {
        errno: libc::ENOMEM,
      }));
    }
    // SAFETY: `chapter` is the live, zeroed allocation just made, and
    // nothing else holds it; plain fields.
    unsafe {
      (*chapter).id = id;
      (*chapter).time_base = rational(time_base);
      (*chapter).start = start;
      (*chapter).end = end;
    }
    if let Some(title) = &title {
      // SAFETY: `chapter` is live and its metadata null; `av_dict_set`
      // copies the NUL-terminated key and value.
      let status = unsafe {
        av_dict_set(
          addr_of_mut!((*chapter).metadata),
          c"title".as_ptr(),
          title.as_ptr(),
          0,
        )
      };
      if status < 0 {
        // SAFETY: the chapter is still ours alone: its dictionary and the
        // chapter itself are freed, each exactly once.
        unsafe { free_chapter(chapter) };
        return Err(self.fault(status));
      }
    }
    // SAFETY: `chapters` is the context's array of `nb_chapters` pointers
    // (null while empty), allocated by libavutil; `count` mirrors that
    // count as the `int` the call takes. `av_dynarray_add_nofree` grows
    // the array and appends `chapter`, or leaves both untouched and fails.
    let status = unsafe {
      av_dynarray_add_nofree(
        addr_of_mut!((*ctx).chapters).cast::<c_void>(),
        &mut count,
        chapter.cast::<c_void>(),
      )
    };
    if status < 0 {
      // SAFETY: the array did not take the chapter, so it is still ours.
      unsafe { free_chapter(chapter) };
      // The context's own array failed to grow (R22, Codex R21 1).
      let error = self.fault(status);
      return Err(self.failed(error));
    }
    // SAFETY: the array now holds `count` chapters; the context frees each
    // with it (`avformat_free_context`).
    unsafe { (*ctx).nb_chapters = count as c_uint };
    Ok(())
  }

  /// Gives `stream` the extradata `extradata` writes: the one allocation
  /// libavutil makes of it, padded with the zeroes libavcodec reads past it,
  /// written in place — a configuration its caller makes, a record of
  /// parameter sets, of a stream added with none
  /// ([`StreamSpec::without_extradata`]), so that libavformat holds no other
  /// before it; or in place of the one the stream holds.
  ///
  /// Only while the context is being built. Refused by name before
  /// anything is allocated: a stream not in the context, and extradata too
  /// large. An allocation that fails, and a writer that does not fill its
  /// room, leave the stream holding the extradata it held and the context
  /// as it was: nothing of the stream is touched before the new extradata
  /// is whole.
  pub fn write_stream_extradata(
    &mut self,
    stream: usize,
    extradata: InPlace<'_>,
  ) -> Result<(), OutputError> {
    self.require(OutputCall::StreamExtradata, OutputPhase::Building)?;
    let st = self.stream(stream)?;
    let len = extradata.len();
    if len > (c_int::MAX - AV_INPUT_BUFFER_PADDING_SIZE) as usize {
      return Err(OutputError::ExtradataTooLarge { bytes: len });
    }
    let no_memory = OutputError::Ffmpeg(ffmpeg_next::Error::Other {
      errno: libc::ENOMEM,
    });
    // SAFETY: a zeroed allocation of the extradata and its padding, null
    // on failure; the zeroes past `len` are the padding, and those before
    // it what the writer is handed, initialized.
    let data = unsafe { av_mallocz(len + AV_INPUT_BUFFER_PADDING_SIZE as usize) }.cast::<u8>();
    if data.is_null() {
      return Err(no_memory);
    }
    // SAFETY: `data` holds `len` bytes and its padding, a fresh allocation
    // nothing else reaches, live until it is freed below or attached.
    let filled = extradata.fill(unsafe { core::slice::from_raw_parts_mut(data, len) });
    if !filled {
      // SAFETY: `data` is libavutil's allocation, attached to nothing.
      unsafe { av_free(data.cast::<c_void>()) };
      return Err(OutputError::Ffmpeg(ffmpeg_next::Error::Bug));
    }
    // SAFETY: `st` is a live stream of the live context, still being built,
    // and its `codecpar` the stream's own, which nothing else holds; its
    // `extradata` is null or libavutil's allocation, freed by `av_freep`,
    // and `data` takes its place, freed with the parameters. `len` fits a
    // C `int` with its padding (judged above).
    unsafe {
      let par = (*st).codecpar;
      av_freep(addr_of_mut!((*par).extradata).cast::<c_void>());
      (*par).extradata = data;
      (*par).extradata_size = len as c_int;
    }
    Ok(())
  }

  /// Writes the header: the end of building, the start of writing.
  ///
  /// A failure leaves the context [`OutputPhase::Failed`]: libavformat
  /// takes no packet and no trailer after a header it did not write — nor
  /// after one whose sink failed a seek, which nothing more reaches.
  pub fn write_header(&mut self) -> Result<(), OutputError> {
    self.require(OutputCall::WriteHeader, OutputPhase::Building)?;
    // SAFETY: `ctx` is live, its `oformat` and `pb` set and its streams
    // complete; the muxer's options are its defaults (null dictionary).
    let status = unsafe { avformat_write_header(self.ctx.as_ptr(), ptr::null_mut()) };
    if let Err(error) = self.settled(status) {
      return Err(self.failed(error));
    }
    self.phase = OutputPhase::Writing;
    Ok(())
  }

  /// Writes one packet to `stream`, with `times` in place of the
  /// carrier's own timestamps.
  ///
  /// The packet is built on the **copy road** — its payload and side data
  /// copied into an allocation libavformat alone then holds — and handed
  /// to `av_interleaved_write_frame`, which takes it and may keep it
  /// queued past the call. Nothing the caller holds is lent.
  ///
  /// A failure libavformat answers — the packet's write, or the
  /// interleaving queue's flush with it, the sink's fault among them —
  /// leaves the context [`OutputPhase::Failed`]: every later write, and
  /// the trailer, is refused ([`OutputError::FailedEarlier`]). A packet the
  /// builder refuses never reached libavformat, and leaves the phase as it
  /// was.
  pub fn write_packet<C: crate::FfmpegCarrier + crate::CarrierOps>(
    &mut self,
    stream: usize,
    packet: OutputPacket<'_, C>,
    times: PacketTimes,
    limits: PacketLimits,
  ) -> Result<(), OutputError> {
    self.require(OutputCall::WritePacket, OutputPhase::Writing)?;
    let index = c_int::try_from(stream).map_err(|_| OutputError::NoSuchStream { stream })?;
    self.stream(stream)?;
    // SAFETY: `BodyRoute::Copy` — every builder copies the payload into
    // a packet of its own, so there is nothing to prove; the packet goes
    // to libavformat, which may keep it.
    let mut av_packet: Packet = unsafe {
      match packet {
        OutputPacket::Video(p) => build_video_packet::<C>(p, limits, BodyRoute::Copy),
        OutputPacket::Audio(p) => build_audio_packet::<C>(p, limits, BodyRoute::Copy),
        OutputPacket::AudioFramed { packet, header } => {
          build_audio_packet_framed(packet, header, limits)
        }
        OutputPacket::VideoWritten {
          packet,
          payload,
          new_extradata,
        } => build_video_packet_written(packet, payload, new_extradata, limits),
        OutputPacket::Subtitle(p) => build_subtitle_packet::<C>(p, limits, BodyRoute::Copy),
        OutputPacket::Data(p) => build_data_packet::<C>(p, limits, BodyRoute::Copy),
        OutputPacket::Cover(p) => build_attachment_packet::<C>(p, limits, BodyRoute::Copy),
      }
    }?;
    av_packet.set_pts(times.pts);
    av_packet.set_dts(times.dts);
    av_packet.set_duration(times.duration);
    // SAFETY: `av_packet` owns a live `AVPacket`; `stream_index` is a
    // plain field, set to a stream of this context.
    unsafe { (*av_packet.as_mut_ptr()).stream_index = index };
    #[cfg(any(test, feature = "test-support"))]
    self.tap.hook(true);
    // SAFETY: `ctx` is live and writing; `av_packet` is a refcounted
    // packet this call built, which `av_interleaved_write_frame` takes
    // over — it moves the reference into its queue and leaves the packet
    // blank, which then drops here.
    let status = unsafe { av_interleaved_write_frame(self.ctx.as_ptr(), av_packet.as_mut_ptr()) };
    #[cfg(any(test, feature = "test-support"))]
    self.tap.hook(false);
    drop(av_packet);
    // A failed write is not continued from: the muxer's state may be one
    // no later write or trailer is safe over (see [the module](self)).
    self.settled(status).map_err(|error| self.failed(error))
  }

  /// Writes the trailer: the packets still queued for interleaving, then
  /// whatever the muxer writes last.
  ///
  /// Asked once: libavformat ends the muxer either way — its `deinit` run
  /// and its private data freed, the I/O context flushed (`mux.c`
  /// 1238–1283 in FFmpeg 9.0.1) — so that no second trailer is asked. The
  /// context is [`OutputPhase::Finished`] after a trailer that succeeded,
  /// and [`OutputPhase::Failed`] after one that failed, libavformat's error
  /// kept (R22, Codex R21 1): torn down closed, nothing more reaching the
  /// sink, and [`Self::into_sink`] answering the failure, never the sink.
  /// Refused after a failed step ([`OutputError::FailedEarlier`]): no
  /// trailer runs over the state a failure left.
  pub fn write_trailer(&mut self) -> Result<(), OutputError> {
    self.require(OutputCall::WriteTrailer, OutputPhase::Writing)?;
    // SAFETY: `ctx` is live and its header was written; this is the one
    // trailer call the phase allows.
    let status = unsafe { av_write_trailer(self.ctx.as_ptr()) };
    match self.settled(status) {
      Ok(()) => {
        self.phase = OutputPhase::Finished;
        Ok(())
      }
      Err(error) => Err(self.failed(error)),
    }
  }

  /// Tears the context down as after a failed call, whatever its phase
  /// (R22, Codex R21 1): the guard closed first, so that nothing the
  /// muxer's `deinit` writes reaches the sink; the context freed; what the
  /// I/O context still buffers discarded; no flush asked of the I/O context
  /// or of the sink, which is dropped holding what was written into it
  /// before. For a caller whose own judgment ends the output in failure —
  /// a trailer it refuses, a stream it cannot go on with — so that its
  /// failure ends the output as a failed call of this type's does.
  pub fn abandon(mut self) {
    self.phase = OutputPhase::Failed;
  }

  /// Frees the context and hands the sink back, flushed — and only when
  /// every byte libavformat wrote reached it.
  ///
  /// The bytes still buffered in the I/O context are written through
  /// the guard first. A write into the sink that failed — then or at any
  /// earlier point — is reported ([`OutputError::SinkWrite`]): the I/O
  /// context keeps the first failed write's error and writes nothing
  /// after it, so the sink is missing bytes however its own `flush`
  /// answers. Then the sink's `flush` runs and its error is reported
  /// ([`OutputError::Sink`]). A panic the sink raised, at any point, is
  /// reported before either ([`OutputError::SinkPanic`]): a sink that
  /// panicked is not called again; whatever state it is in, the error
  /// says so. A seek it failed, at any point, comes next
  /// ([`OutputError::SinkSeek`]): what libavformat placed after it is
  /// missing, however the rest went.
  ///
  /// **From any phase.** Called before the trailer — while the context is
  /// being built, or while it is writing — it frees the context exactly as
  /// dropping it does (from [`OutputPhase::Writing`], the muxer's `deinit`
  /// and the packets still queued for interleaving go with it), and hands
  /// back the sink holding what was written: a container without its
  /// trailer, answered `Ok` when nothing failed. This is how a caller
  /// takes its sink back from wherever the context is, and the muxer above
  /// writes the trailer first.
  ///
  /// **After a call that failed** ([`OutputPhase::Failed`]; R21, Codex R20
  /// 3) it frees the context closed: the guard shut first, so that nothing
  /// the muxer's `deinit` writes reaches the sink, then what the I/O
  /// context still buffers discarded, and no flush asked of it or of the
  /// sink. The sink, holding the bytes written into it before the failure
  /// and nothing after, is dropped, not handed back as a whole one: its
  /// own fault is named as above — the panic, the failed seek, the failed
  /// write the I/O context kept, read before the teardown — and else
  /// libavformat's error the failed call answered, kept (R22, Codex R21
  /// 1): a trailer that failed among them, never the sink.
  ///
  /// **A fault of the final flush** — a write the sink fails, a panic, a
  /// failed seek — shuts the sink before its `flush` is asked (R22): the
  /// sink is dropped, the fault named.
  pub fn into_sink(self) -> Result<W, OutputError> {
    let this = ManuallyDrop::new(self);
    let failed = this.phase == OutputPhase::Failed;
    let failure = this.failure;
    // The first failed write the I/O context keeps, read before anything
    // of the teardown can touch it (`writeout`, `aviobuf.c` 136–166).
    // SAFETY: `pb` is the live I/O context `io` owns; `error` a plain field.
    let kept = unsafe { (*this.pb.as_ptr()).error };
    // SAFETY: `this` is never dropped, so each field is moved out exactly
    // once here, and none is used through `this` again. The tap's slot is
    // moved out only to be dropped with this call's other handles.
    let (ctx, io, latch, seeks, closed, _tap) = unsafe {
      (
        this.ctx,
        ptr::read(&this.io),
        ptr::read(&this.latch),
        ptr::read(&this.seeks),
        ptr::read(&this.closed),
        ptr::read(&this.tap),
      )
    };
    // A context whose call failed is torn down closed (R21, Codex R20 3):
    // the sink shut before the muxer's `deinit` can write into it.
    if failed {
      closed.close();
    }
    // SAFETY: the context is this value's, freed exactly once — before
    // the I/O context its `pb` points at, which `AVFMT_FLAG_CUSTOM_IO`
    // keeps libavformat from touching.
    unsafe { avformat_free_context(ctx.as_ptr()) };
    let mut io = ManuallyDrop::into_inner(io);
    let pb = io.as_mut_ptr();
    if failed {
      // SAFETY: `pb` is the live write context `io` owns, which no format
      // context points at any more.
      unsafe { discard_buffered(pb) };
      // `into_inner` flushes nothing — nothing is buffered — and calls no
      // `flush` of the sink's; the sink is dropped with the guard, holding
      // the bytes written before the failure. The sink's own fault is
      // named, as on every road, the panic first; else the call is refused,
      // the failure answered at its call.
      drop(io.into_inner::<GuardedWriter<W>>());
      if let Some(message) = latch.message() {
        return Err(OutputError::SinkPanic { message });
      }
      if let Some(error) = seeks.failure() {
        return Err(OutputError::SinkSeek(error));
      }
      if kept < 0 {
        return Err(OutputError::SinkWrite(ffmpeg_next::Error::from(kept)));
      }
      return Err(match failure {
        Some(code) => OutputError::Ffmpeg(code),
        None => OutputError::FailedEarlier {
          call: OutputCall::IntoSink,
        },
      });
    }
    // SAFETY: `pb` is the live I/O context `io` owns, a write context
    // (`open` built it over the sink), and no format context points at it
    // any more. `avio_flush` writes what is still buffered through the
    // guarded sink; `error` is the plain field in which `writeout` keeps
    // the first failed write's code (`aviobuf.c` 136–166 in FFmpeg
    // 9.0.1), read before `into_inner` frees the context. ffmpeg-next's
    // `into_inner` flushes once more, and finds nothing buffered.
    let written = unsafe {
      avio_flush(pb);
      (*pb).error
    };
    // A fault met by now is the sink's last word: it is shut before its
    // `flush` is asked (R22, Codex R21 1).
    let fault = if let Some(message) = latch.message() {
      Some(OutputError::SinkPanic { message })
    } else if let Some(error) = seeks.failure() {
      Some(OutputError::SinkSeek(error))
    } else {
      (written < 0).then(|| OutputError::SinkWrite(ffmpeg_next::Error::from(written)))
    };
    if fault.is_some() {
      closed.close();
    }
    let guarded = match io.into_inner::<GuardedWriter<W>>() {
      Ok(guarded) => guarded,
      // `open` built the I/O context over exactly this type.
      Err(_) => unreachable!("the I/O context holds the guarded sink it was built over"),
    };
    if let Some(fault) = fault {
      drop(guarded);
      return Err(fault);
    }
    let mut guarded = guarded;
    let flushed = guarded.flush();
    if let Some(message) = latch.message() {
      return Err(OutputError::SinkPanic { message });
    }
    flushed.map_err(OutputError::Sink)?;
    Ok(guarded.into_inner())
  }
}

impl<W> Drop for Output<W> {
  fn drop(&mut self) {
    // A context whose call failed is torn down closed (R21, Codex R20 3;
    // R22, Codex R21 1), and so is one whose header was never written,
    // which wrote nothing: the sink shut before the muxer's `deinit` can
    // write into it, and what the I/O context still buffers discarded
    // after it, so that nothing more reaches the sink — `StreamIo`'s
    // `Drop` then flushes nothing, and its call of the sink's `flush` the
    // guard refuses.
    let closed = matches!(self.phase, OutputPhase::Failed | OutputPhase::Building);
    if closed {
      self.closed.close();
    }
    // SAFETY: the context is this value's, freed exactly once — here, or
    // in `into_sink`, which does not drop `self`. Freed before the I/O
    // context: `avformat_free_context` may run the muxer's `deinit`,
    // which must find `pb` alive, and leaves `pb` alone.
    unsafe { avformat_free_context(self.ctx.as_ptr()) };
    if closed {
      // SAFETY: `pb` is the live write context `io` owns, which no format
      // context points at any more.
      unsafe { discard_buffered(self.pb.as_ptr()) };
    } else {
      // What the I/O context still buffers, written through the guard; a
      // write the sink fails here shuts it before `StreamIo`'s `Drop` asks
      // its flush (R22, Codex R21 1).
      // SAFETY: as above; `avio_flush` writes through the guarded sink,
      // and `error` is the plain field in which `writeout` keeps the first
      // failed write's code (`aviobuf.c` 136–166).
      let written = unsafe {
        avio_flush(self.pb.as_ptr());
        (*self.pb.as_ptr()).error
      };
      if written < 0 {
        self.closed.close();
      }
    }
    // SAFETY: dropped exactly once, after the context. Its `Drop` flushes
    // the buffered bytes and the sink through the guard, then frees.
    unsafe { ManuallyDrop::drop(&mut self.io) };
  }
}

/// Discards what the write context `pb` still buffers: its pointers set
/// back to its buffer's start, as `flush_buffer` leaves them once it has
/// written (`libavformat/aviobuf.c` 168–182 in FFmpeg 9.0.1), so that a
/// later `avio_flush` finds nothing to write and nothing to seek back over
/// (228–234).
///
/// # Safety
///
/// `pb` is a live write context that no call is using.
unsafe fn discard_buffered(pb: *mut AVIOContext) {
  // SAFETY: the caller's: `pb` is live; `buffer` is its own allocation,
  // which the two pointers point into.
  unsafe {
    (*pb).buf_ptr = (*pb).buffer;
    (*pb).buf_ptr_max = (*pb).buffer;
  }
}

impl<W> core::fmt::Debug for Output<W> {
  fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
    f.debug_struct("Output")
      .field("container", &self.container())
      .field("phase", &self.phase)
      .field("streams", &self.streams())
      .finish_non_exhaustive()
  }
}

/// An optional text as a C string, refused by name if it holds a NUL.
fn optional_text(text: Option<&str>, which: OutputText) -> Result<Option<CString>, OutputError> {
  text
    .map(|text| CString::new(text).map_err(|_| OutputError::Nul { text: which }))
    .transpose()
}

/// A [`Timebase`] as libavformat's `AVRational`.
fn rational(timebase: Timebase) -> AVRational {
  AVRational {
    num: timebase.num(),
    den: timebase.den().get(),
  }
}

/// Gives `par` the extradata `bytes`, padded with the zeroes libavcodec
/// reads past it, and answers an FFmpeg error code on failure.
///
/// # Safety
///
/// `par` must be a live `AVCodecParameters` nothing else holds, whose
/// `extradata` is null; `bytes.len()` plus the padding must fit a C `int`.
unsafe fn give_extradata(par: *mut AVCodecParameters, bytes: &[u8]) -> Result<(), c_int> {
  if bytes.is_empty() {
    return Ok(());
  }
  let size = bytes.len() + AV_INPUT_BUFFER_PADDING_SIZE as usize;
  // SAFETY: a zeroed allocation of `size` bytes, null on failure; the
  // zeroes past `bytes` are the padding.
  let data = unsafe { av_mallocz(size) }.cast::<u8>();
  if data.is_null() {
    return Err(ffmpeg_next::ffi::AVERROR(libc::ENOMEM));
  }
  // SAFETY: `data` holds `size >= bytes.len()` bytes, a fresh allocation
  // that cannot overlap `bytes`; then attached to `par`, which frees it
  // with itself. `bytes.len()` fits a C `int` (this function's contract).
  unsafe {
    ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
    (*par).extradata = data;
    (*par).extradata_size = bytes.len() as c_int;
  }
  Ok(())
}

/// FFmpeg's own stream-copy rule for a codec tag (`fftools/
/// ffmpeg_mux_init.c` 1031–1039 in FFmpeg 9.0.1): keep the source's tag
/// where the muxer has no tag table, where its table maps that tag back
/// to the same codec, or where it names no tag for the codec at all;
/// otherwise clear it, so the muxer picks its own — the header refuses a
/// tag its table gives another codec (`mux.c`'s `validate_codec_tag`).
///
/// # Safety
///
/// `ctx` must be a live context with its muxer set, and `par` a live
/// `AVCodecParameters` nothing else holds.
unsafe fn settle_codec_tag(ctx: *mut AVFormatContext, par: *mut AVCodecParameters) {
  // SAFETY: plain fields of the live parameters; the codec id is read as
  // the integer it is stored as.
  let (tag, codec) = unsafe {
    (
      (*par).codec_tag,
      read_unaligned(addr_of!((*par).codec_id).cast::<i32>()),
    )
  };
  if tag == 0 {
    return;
  }
  // SAFETY: the static muxer's `codec_tag`: null, or a null-terminated
  // list of libavformat's static tag tables.
  let tables = unsafe { (*(*ctx).oformat).codec_tag };
  if tables.is_null() {
    return;
  }
  let mut found: c_uint = 0;
  // SAFETY: `tables` is the muxer's own list; the redeclared shims take
  // the codec id and tag as plain integers, so no bindgen enum is formed,
  // and search the tables without indexing them by either.
  let keep = unsafe {
    c_shims::av_codec_get_id(tables, tag) == codec
      || c_shims::av_codec_get_tag2(tables, codec, &mut found) == 0
  };
  if !keep {
    // SAFETY: a plain field of the live parameters.
    unsafe { (*par).codec_tag = 0 };
  }
}

/// FFmpeg's own stream-copy rule for an audio stream's `block_align`
/// (`fftools/ffmpeg_mux_init.c` 1076–1083 in FFmpeg 9.0.1): an MP3
/// stream's value of 1, 576 or 1152 is a frame size some demuxers report
/// there, and an AC-3 stream's is none a muxer should write; both are
/// cleared.
///
/// # Safety
///
/// `par` must be a live `AVCodecParameters` nothing else holds.
unsafe fn stream_copy_audio_rule(par: *mut AVCodecParameters) {
  // SAFETY: plain fields of the live parameters, the enums read as the
  // integers they are stored as.
  unsafe {
    let media = read_unaligned(addr_of!((*par).codec_type).cast::<i32>());
    let codec = read_unaligned(addr_of!((*par).codec_id).cast::<i32>());
    if media != MEDIA_AUDIO {
      return;
    }
    let block_align = (*par).block_align;
    if (codec == CodecId::MP3.raw() && matches!(block_align, 1 | 576 | 1152))
      || codec == CodecId::AC3.raw()
    {
      (*par).block_align = 0;
    }
  }
}

/// Frees a chapter this module allocated and no array took.
///
/// # Safety
///
/// `chapter` must be a live `av_mallocz` allocation of an `AVChapter`
/// that nothing else holds, its `metadata` null or libavutil's own.
unsafe fn free_chapter(chapter: *mut AVChapter) {
  // SAFETY: this function's contract: the dictionary and the chapter are
  // libavutil's allocations, each freed exactly once.
  unsafe {
    av_dict_free(addr_of_mut!((*chapter).metadata));
    av_free(chapter.cast::<c_void>());
  }
}

/// A text the context may hand libavformat, as the bytes it reads.
///
/// Kept for the laws: what `av_dict_set` was given comes back out of the
/// stream's own dictionary.
#[cfg(test)]
fn metadata_value(
  dict: *const ffmpeg_next::ffi::AVDictionary,
  key: &core::ffi::CStr,
) -> Option<String> {
  // SAFETY: `dict` is null or a live dictionary of the test's own
  // context; the entry's value is a NUL-terminated copy it owns.
  unsafe {
    let entry = ffmpeg_next::ffi::av_dict_get(dict, key.as_ptr(), ptr::null(), 0);
    if entry.is_null() {
      return None;
    }
    let value: *const core::ffi::c_char = (*entry).value;
    Some(
      core::ffi::CStr::from_ptr(value)
        .to_string_lossy()
        .into_owned(),
    )
  }
}

#[cfg(test)]
mod tests;
