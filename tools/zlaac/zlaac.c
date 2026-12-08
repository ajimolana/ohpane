/*
 * zlaac.dll for ohpane: decodes the iPhone's AAC-ELD audio to 16-bit PCM
 * with FFmpeg's AAC decoder. It keeps the C interface that
 * vendor/iphone-link-audio loads (zl_aac_open, zl_aac_decode, zl_aac_close,
 * zl_aac_avcodec_version), so it is a drop-in replacement.
 *
 * Copyright (C) 2026 the ohpane authors.
 * ohpane is free software: GPL-3.0-or-later (see LICENSE at the repository
 * root). FFmpeg is LGPL-2.1-or-later; build.sh builds it from the official
 * release source.
 */

#include <stdint.h>
#include <stdlib.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavutil/channel_layout.h>
#include <libavutil/mem.h>
#include <libavutil/opt.h>
#include <libswresample/swresample.h>

#define EXPORT __declspec(dllexport)

typedef struct {
    AVCodecContext *codec;
    AVPacket *packet;
    AVFrame *frame;
    SwrContext *swr;
    int out_rate;
    int out_channels;
} Decoder;

static void destroy(Decoder *d) {
    if (!d) return;
    swr_free(&d->swr);
    av_frame_free(&d->frame);
    av_packet_free(&d->packet);
    avcodec_free_context(&d->codec);
    free(d);
}

/* cookie: the AudioSpecificConfig (AAC-ELD) the iPhone announced.
 * Output is interleaved s16 with `channels` channels at `out_rate` Hz. */
EXPORT void *zl_aac_open(const uint8_t *cookie, int cookie_len, int sample_rate, int channels, int out_rate) {
    if (!cookie || cookie_len <= 0 || sample_rate <= 0 || channels <= 0 || channels > 8 || out_rate <= 0)
        return NULL;
    const AVCodec *aac = avcodec_find_decoder(AV_CODEC_ID_AAC);
    if (!aac) return NULL;

    Decoder *d = calloc(1, sizeof *d);
    if (!d) return NULL;
    d->out_rate = out_rate;
    d->out_channels = channels;
    d->codec = avcodec_alloc_context3(aac);
    d->packet = av_packet_alloc();
    d->frame = av_frame_alloc();
    if (!d->codec || !d->packet || !d->frame) goto fail;

    d->codec->extradata = av_mallocz(cookie_len + AV_INPUT_BUFFER_PADDING_SIZE);
    if (!d->codec->extradata) goto fail;
    memcpy(d->codec->extradata, cookie, cookie_len);
    d->codec->extradata_size = cookie_len;
    d->codec->sample_rate = sample_rate;
    av_channel_layout_default(&d->codec->ch_layout, channels);

    if (avcodec_open2(d->codec, aac, NULL) < 0) goto fail;
    return d;

fail:
    destroy(d);
    return NULL;
}

/* The resampler is set up from the first decoded frame, whose format and
 * layout are only known then. */
static int ensure_swr(Decoder *d, const AVFrame *f) {
    if (d->swr) return 0;
    AVChannelLayout out_layout;
    av_channel_layout_default(&out_layout, d->out_channels);
    int r = swr_alloc_set_opts2(&d->swr, &out_layout, AV_SAMPLE_FMT_S16, d->out_rate,
                                &f->ch_layout, (enum AVSampleFormat)f->format, f->sample_rate, 0, NULL);
    av_channel_layout_uninit(&out_layout);
    if (r < 0) return r;
    return swr_init(d->swr);
}

/* Decodes one access unit into `out` (room for `out_len` int16 values).
 * Returns the number of frames (samples per channel) written, as the
 * original zlaac.dll did, or a negative FFmpeg error code. */
EXPORT int zl_aac_decode(void *handle, const uint8_t *data, int len, int16_t *out, int out_len) {
    Decoder *d = handle;
    if (!d || !data || len <= 0 || !out || out_len <= 0) return AVERROR(EINVAL);

    d->packet->data = (uint8_t *)data;
    d->packet->size = len;
    int r = avcodec_send_packet(d->codec, d->packet);
    d->packet->data = NULL;
    d->packet->size = 0;
    if (r < 0) return r;

    int written = 0;
    for (;;) {
        r = avcodec_receive_frame(d->codec, d->frame);
        if (r == AVERROR(EAGAIN) || r == AVERROR_EOF) break;
        if (r < 0) return r;
        if ((r = ensure_swr(d, d->frame)) < 0) {
            av_frame_unref(d->frame);
            return r;
        }
        int room = (out_len - written) / d->out_channels;
        uint8_t *dst = (uint8_t *)(out + written);
        int got = swr_convert(d->swr, &dst, room, (const uint8_t **)d->frame->extended_data, d->frame->nb_samples);
        av_frame_unref(d->frame);
        if (got < 0) return got;
        written += got * d->out_channels;
    }
    return written / d->out_channels;
}

EXPORT void zl_aac_close(void *handle) {
    destroy(handle);
}

EXPORT unsigned zl_aac_avcodec_version(void) {
    return avcodec_version();
}
