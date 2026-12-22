// Keep libvpx's versioned structs, variadic controls and borrowed packets
// on the C side. One synchronous input, one visible output, no retained data.
#include <stdlib.h>
#include <string.h>
#include <vpx/vp8cx.h>
#include <vpx/vpx_encoder.h>

enum { EDGE = 384, I420_SIZE = EDGE * EDGE * 3 / 2 };

void call_vp8_free(vpx_codec_ctx_t *ctx) {
    vpx_codec_destroy(ctx);
    free(ctx);
}

vpx_codec_ctx_t *call_vp8_encoder(void) {
    vpx_codec_enc_cfg_t cfg;
    vpx_codec_iface_t *codec = vpx_codec_vp8_cx();
    if (vpx_codec_enc_config_default(codec, &cfg, 0)) return NULL;
    cfg.g_w = cfg.g_h = EDGE;
    cfg.g_timebase = (vpx_rational_t){1, 10};
    cfg.g_threads = 1;
    cfg.g_lag_in_frames = 0;
    cfg.rc_target_bitrate = 160;
    cfg.rc_dropframe_thresh = 0;
    cfg.rc_min_quantizer = cfg.rc_max_quantizer = 8;
    cfg.kf_mode = VPX_KF_DISABLED;
    vpx_codec_ctx_t *ctx = calloc(1, sizeof(*ctx));
    if (!ctx || vpx_codec_enc_init(ctx, codec, &cfg, 0)) {
        free(ctx);
        return NULL;
    }
    if (vpx_codec_control(ctx, VP8E_SET_ENABLEAUTOALTREF, 0u)) {
        call_vp8_free(ctx);
        return NULL;
    }
    return ctx;
}

size_t call_vp8_encode(vpx_codec_ctx_t *ctx, uint8_t *data, size_t size,
                       uint32_t tick, uint8_t *out, size_t capacity) {
    vpx_image_t img;
    if (size != I420_SIZE ||
        !vpx_img_wrap(&img, VPX_IMG_FMT_I420, EDGE, EDGE, 1, data)) return 0;
    int flags = tick % 10 == 0 ? VPX_EFLAG_FORCE_KF : 0;
    if (vpx_codec_encode(ctx, &img, tick, 1, flags, VPX_DL_REALTIME)) return 0;
    vpx_codec_iter_t iter = NULL;
    const vpx_codec_cx_pkt_t *pkt;
    size_t len = 0;
    while ((pkt = vpx_codec_get_cx_data(ctx, &iter))) {
        if (pkt->kind != VPX_CODEC_CX_FRAME_PKT) continue;
        if (len || pkt->data.frame.sz > capacity ||
            (pkt->data.frame.flags & VPX_FRAME_IS_INVISIBLE)) return 0;
        len = pkt->data.frame.sz;
        memcpy(out, pkt->data.frame.buf, len);
    }
    return len;
}

#ifdef DECODE_TESTS
#include <vpx/vp8dx.h>
#include <vpx/vpx_decoder.h>

vpx_codec_ctx_t *call_vp8_decoder(void) {
    vpx_codec_ctx_t *ctx = calloc(1, sizeof(*ctx));
    if (!ctx || vpx_codec_dec_init(ctx, vpx_codec_vp8_dx(), NULL, 0)) {
        free(ctx);
        return NULL;
    }
    return ctx;
}

int call_vp8_decode(vpx_codec_ctx_t *ctx, const uint8_t *packet, size_t len,
                    uint8_t *out, size_t capacity) {
    if (!len || len > UINT32_MAX || capacity != I420_SIZE ||
        vpx_codec_decode(ctx, packet, (unsigned int)len, NULL, 0)) return 0;
    vpx_codec_iter_t iter = NULL;
    vpx_image_t *img = vpx_codec_get_frame(ctx, &iter);
    if (!img || img->d_w != EDGE || img->d_h != EDGE ||
        img->fmt != VPX_IMG_FMT_I420) return 0;
    for (int plane = 0; plane < 3; plane++) {
        int width = plane == 0 ? EDGE : EDGE / 2;
        for (int y = 0; y < width; y++, out += width)
            memcpy(out, img->planes[plane] + y * img->stride[plane], width);
    }
    return 1;
}
#endif
