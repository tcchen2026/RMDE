// SPDX-License-Identifier: Apache-2.0
// Keep libvpx's versioned structs, unions and variadic controls behind a small ABI.
#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#ifdef RMDE_ENCODER
#include <vpx/vp8cx.h>
#include <vpx/vpx_encoder.h>

struct encoder {
    vpx_codec_ctx_t ctx;
    vpx_codec_enc_cfg_t cfg;
    vpx_image_t image;
    int64_t pts;
};

void rmde_vp8_encoder_free(struct encoder *enc) {
    vpx_img_free(&enc->image);
    vpx_codec_destroy(&enc->ctx);
    free(enc);
}

struct encoder *rmde_vp8_encoder(unsigned w, unsigned h, unsigned kbps) {
    struct encoder *enc = calloc(1, sizeof(*enc));
    if (!enc) return NULL;
    vpx_codec_enc_cfg_t *cfg = &enc->cfg;
    vpx_codec_iface_t *codec = vpx_codec_vp8_cx();
    if (vpx_codec_enc_config_default(codec, cfg, 0)) {
        free(enc);
        return NULL;
    }
    cfg->g_w = w;
    cfg->g_h = h;
    cfg->g_threads = 1;
    cfg->g_lag_in_frames = 0;
    cfg->g_timebase.num = 1;
    cfg->g_timebase.den = 1000;
    cfg->rc_end_usage = VPX_CBR;
    cfg->rc_target_bitrate = kbps;
    cfg->rc_min_quantizer = 4;
    cfg->rc_max_quantizer = 63;
    cfg->rc_buf_sz = 500;
    cfg->rc_buf_initial_sz = 250;
    cfg->rc_buf_optimal_sz = 300;
    cfg->rc_dropframe_thresh = 0;
    cfg->kf_mode = VPX_KF_DISABLED;
    cfg->kf_max_dist = 9999;
    if (vpx_codec_enc_init(&enc->ctx, codec, cfg, 0)) {
        free(enc);
        return NULL;
    }
    if (!vpx_img_alloc(&enc->image, VPX_IMG_FMT_I420, w, h, 32) ||
        vpx_codec_control(&enc->ctx, VP8E_SET_ENABLEAUTOALTREF, 0u) ||
        vpx_codec_control(&enc->ctx, VP8E_SET_SCREEN_CONTENT_MODE, 1u) ||
        vpx_codec_control(&enc->ctx, VP8E_SET_MAX_INTRA_BITRATE_PCT, 500u)) {
        rmde_vp8_encoder_free(enc);
        return NULL;
    }
    return enc;
}

// Input is tightly packed Y, U, V with rounded-up chroma dimensions.
// Output belongs to the encoder and is copied by Rust before the next call.
size_t rmde_vp8_encode(struct encoder *enc, const uint8_t *src, unsigned ms,
                       int speed, unsigned kbps, const uint8_t **out) {
    if (kbps != enc->cfg.rc_target_bitrate) {
        enc->cfg.rc_target_bitrate = kbps;
        if (vpx_codec_enc_config_set(&enc->ctx, &enc->cfg)) return 0;
    }
    if (vpx_codec_control(&enc->ctx, VP8E_SET_CPUUSED, speed)) return 0;
    for (int p = 0; p < 3; ++p) {
        const unsigned w = p ? (enc->cfg.g_w + 1) / 2 : enc->cfg.g_w;
        const unsigned h = p ? (enc->cfg.g_h + 1) / 2 : enc->cfg.g_h;
        for (unsigned row = 0; row < h; ++row) {
            memcpy(enc->image.planes[p] + row * enc->image.stride[p], src, w);
            src += w;
        }
    }
    if (vpx_codec_encode(&enc->ctx, &enc->image, enc->pts, ms, 0, VPX_DL_REALTIME)) return 0;
    enc->pts += ms;
    vpx_codec_iter_t it = NULL;
    const vpx_codec_cx_pkt_t *pkt;
    while ((pkt = vpx_codec_get_cx_data(&enc->ctx, &it))) {
        if (pkt->kind != VPX_CODEC_CX_FRAME_PKT) continue;
        if (pkt->data.frame.flags & (VPX_FRAME_IS_INVISIBLE | VPX_FRAME_IS_FRAGMENT)) return 0;
        *out = pkt->data.frame.buf;
        return pkt->data.frame.sz;
    }
    return 0;
}
#endif

#ifdef RMDE_DECODER
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>

vpx_codec_ctx_t *rmde_vp8_decoder(void) {
    vpx_codec_ctx_t *ctx = calloc(1, sizeof(*ctx));
    if (!ctx) return NULL;
    vpx_codec_dec_cfg_t cfg = { .threads = 1 };
    if (vpx_codec_dec_init(ctx, vpx_codec_vp8_dx(), &cfg, 0)) {
        free(ctx);
        return NULL;
    }
    return ctx;
}

void rmde_vp8_decoder_free(vpx_codec_ctx_t *ctx) {
    vpx_codec_destroy(ctx);
    free(ctx);
}

int rmde_vp8_decode(vpx_codec_ctx_t *ctx, const uint8_t *data, unsigned len,
                    unsigned w, unsigned h, uint8_t *dst) {
    if (vpx_codec_decode(ctx, data, len, NULL, 0)) return 0;
    vpx_codec_iter_t it = NULL;
    const vpx_image_t *img = vpx_codec_get_frame(ctx, &it);
    int corrupt = 0;
    if (!img || img->fmt != VPX_IMG_FMT_I420 || img->d_w != w || img->d_h != h ||
        vpx_codec_control(ctx, VP8D_GET_FRAME_CORRUPTED, &corrupt) || corrupt) return 0;
    for (int p = 0; p < 3; ++p) {
        const unsigned cols = p ? (w + 1) / 2 : w;
        const unsigned rows = p ? (h + 1) / 2 : h;
        if (!img->planes[p] || img->stride[p] < (int)cols) return 0;
        for (unsigned row = 0; row < rows; ++row) {
            memcpy(dst, img->planes[p] + row * img->stride[p], cols);
            dst += cols;
        }
    }
    return vpx_codec_get_frame(ctx, &it) == NULL;
}
#endif
