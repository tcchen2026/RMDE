/* SPDX-License-Identifier: Apache-2.0 */
#ifndef LMS_COMPOSE_H
#define LMS_COMPOSE_H
#include <stdint.h>
#include <stddef.h>
struct lms_rect { int32_t x,y,w,h; };
struct lms_layer {
    const uint8_t *pixels; /* server-owned BGRA snapshot, not a released client buffer */
    int32_t x,y,width,height,stride;
    uint32_t format; /* 0 premultiplied ARGB8888, 1 XRGB8888 */
    struct lms_rect opaque[8]; /* surface-local, guaranteed opaque ONLY where cache is valid */
    uint32_t nopaque;
};
struct lms_comp_stats {
    uint64_t pixels_written, source_bytes, destination_read_bytes;
    uint64_t opaque_pixels, blended_pixels, transparent_pixels, layers_skipped;
};
/* dst is an opaque BGRA desktop. Dirty rect is clipped. Layers are bottom -> top:
 * at most 128 windows and two shadow bands (shadow-v1) for each.
 * mode=0 accurate integer premultiplied source-over; mode=1 experimental cutout.
 * Return 0, or -1 on invalid descriptors; counts are logical reads, not HW counters. */
int lms_compose(uint8_t *dst,int32_t width,int32_t height,int32_t stride,
    struct lms_rect dirty,const struct lms_layer *layers,size_t count,
    uint32_t bgra,int mode,struct lms_comp_stats *stats);
#endif
