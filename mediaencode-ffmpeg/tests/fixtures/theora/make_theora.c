/* Writes the Theora fixture of the goat_ogg laws: 12 frames of 64x48
 * 4:2:0 at 24000/1001, a keyframe forced every 4th, each packet on a
 * page of its own, so every packet's granule position is on disk.
 *
 * Built and run as README.md says, against libtheora 1.2.0 and libogg
 * 1.3.6; the output is deterministic. */
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <ogg/ogg.h>
#include <theora/theoraenc.h>

enum { W = 64, H = 48, FRAMES = 12 };

static void write_page(FILE *out, const ogg_page *page) {
  fwrite(page->header, 1, page->header_len, out);
  fwrite(page->body, 1, page->body_len, out);
}

static void flush(FILE *out, ogg_stream_state *os) {
  ogg_page page;
  while (ogg_stream_flush(os, &page) > 0) write_page(out, &page);
}

int main(int argc, char **argv) {
  if (argc != 2) {
    fprintf(stderr, "usage: %s out.ogv\n", argv[0]);
    return 2;
  }
  FILE *out = fopen(argv[1], "wb");
  if (!out) return 1;

  th_info info;
  th_info_init(&info);
  info.frame_width = W;
  info.frame_height = H;
  info.pic_width = W;
  info.pic_height = H;
  info.pic_x = 0;
  info.pic_y = 0;
  info.colorspace = TH_CS_UNSPECIFIED;
  info.pixel_fmt = TH_PF_420;
  info.target_bitrate = 0;
  info.quality = 32;
  info.fps_numerator = 24000;
  info.fps_denominator = 1001;
  info.aspect_numerator = 1;
  info.aspect_denominator = 1;
  info.keyframe_granule_shift = 6;
  th_enc_ctx *enc = th_encode_alloc(&info);
  if (!enc) return 1;
  int every = 4;
  th_encode_ctl(enc, TH_ENCCTL_SET_KEYFRAME_FREQUENCY_FORCE, &every, sizeof every);

  ogg_stream_state os;
  ogg_stream_init(&os, 0x7468656f);
  th_comment comment;
  th_comment_init(&comment);
  ogg_packet packet;
  /* The identification header alone on the first page, the other two
   * on the next. */
  int first = 1;
  while (th_encode_flushheader(enc, &comment, &packet) > 0) {
    ogg_stream_packetin(&os, &packet);
    if (first) flush(out, &os);
    first = 0;
  }
  flush(out, &os);

  static unsigned char y[W * H], cb[W * H / 4], cr[W * H / 4];
  th_ycbcr_buffer planes = {
    {W, H, W, y},
    {W / 2, H / 2, W / 2, cb},
    {W / 2, H / 2, W / 2, cr},
  };
  for (int f = 0; f < FRAMES; f++) {
    for (int r = 0; r < H; r++)
      for (int c = 0; c < W; c++) y[r * W + c] = (unsigned char)((c * 3 + r * 2 + f * 9) & 255);
    memset(cb, 128 + f * 4, sizeof cb);
    memset(cr, 128 - f * 4, sizeof cr);
    if (th_encode_ycbcr_in(enc, planes) != 0) return 1;
    while (th_encode_packetout(enc, f == FRAMES - 1, &packet) > 0) {
      ogg_stream_packetin(&os, &packet);
      flush(out, &os);
    }
  }
  th_comment_clear(&comment);
  th_encode_free(enc);
  ogg_stream_clear(&os);
  return fclose(out) == 0 ? 0 : 1;
}
