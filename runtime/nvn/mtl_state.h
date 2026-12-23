// What the Metal render encoder already has set, so that a draw sends only what changed (renderer.m). The game sets up
// every draw in full and most of it repeats; each repeat is an Objective-C call and a command in the encoder. Apple's
// Best Practices Guide ("Buffer Bindings"): a slot that keeps its buffer takes just the new offset. Plain C without
// Metal: tools/test_mtl_state.c checks it on every platform.
//
// An object is known by its address. That is safe within one encoder only: its command buffer retains what was set, so
// no other object can take the address meanwhile. mtl_state_reset at every new encoder.
#pragma once
#include <stdbool.h>
#include <stddef.h>
#include <stdint.h>
#include <string.h>

enum { MTL_ST_BUFFERS = 31, MTL_ST_TEXTURES = 64, MTL_ST_SAMPLERS = 16, MTL_ST_BYTES = 1040 };
typedef enum { MTL_SAME, MTL_OFFSET, MTL_SET } MtlBufferSet;  // nothing to do / setBufferOffset / setBuffer or setBytes

typedef struct { const void *obj; uint64_t off; } MtlBufferSlot;  // (obj NULL: unknown)
typedef struct {
    double viewport[6];
    uint64_t scissor[4];
    float blend[4], bias[3];
    uint32_t stencil[2];
    uint32_t raster;  // cull | winding << 8 | fill << 16 | depth clamp << 24
} MtlFixed;
typedef struct {
    const void *pipeline, *depth_stencil;
    const void *texture[2][MTL_ST_TEXTURES], *sampler[2][MTL_ST_SAMPLERS];  // [0] vertex, [1] fragment
    MtlBufferSlot buffer[2][MTL_ST_BUFFERS];
    MtlFixed fixed;
    uint32_t known;       // MTL_K_*: which fields of `fixed` were set on this encoder
    uint32_t bytes_len;   // the fragment bytes kept below (0: none)
    int bytes_index;
    uint8_t bytes[MTL_ST_BYTES];
    bool off;             // (A/B test) everything is sent, as before
} MtlState;
enum { MTL_K_VIEWPORT = 1, MTL_K_SCISSOR = 2, MTL_K_BLEND = 4, MTL_K_BIAS = 8, MTL_K_STENCIL = 16, MTL_K_RASTER = 32 };

static inline void mtl_state_reset(MtlState *s) {
    const bool off = s->off;
    memset(s, 0, offsetof(MtlState, bytes));
    s->off = off;
}

// true: set it. `slot` is &s->pipeline, &s->depth_stencil, &s->texture[stage][i] or &s->sampler[stage][i].
static inline bool mtl_state_object(MtlState *s, const void **slot, const void *obj) {
    if (*slot == obj && obj && !s->off) return false;
    *slot = obj;
    return true;
}

static inline bool mtl_state_field(MtlState *s, uint32_t bit, void *have, const void *want, size_t size) {
    if ((s->known & bit) && !s->off && !memcmp(have, want, size)) return false;
    memcpy(have, want, size);
    s->known |= bit;
    return true;
}

// Constant bytes (setBytes of a static array) count as a buffer: obj is the array, the offset 0.
static inline MtlBufferSet mtl_state_buffer(MtlState *s, int stage, int index, const void *obj, uint64_t off) {
    MtlBufferSlot *b = &s->buffer[stage][index];
    const MtlBufferSet r = b->obj != obj || !obj || s->off ? MTL_SET : b->off != off ? MTL_OFFSET : MTL_SAME;
    b->obj = obj, b->off = off;
    if (stage == 1 && index == s->bytes_index) s->bytes_len = 0;  // (the bytes that were there are gone)
    return r;
}

// Fragment bytes that differ from draw to draw (the resolution scales). true: setFragmentBytes.
static inline bool mtl_state_bytes(MtlState *s, int index, const void *data, uint32_t len) {
    if (s->bytes_len == len && s->bytes_index == index && len && !s->off && !memcmp(s->bytes, data, len)) return false;
    s->buffer[1][index].obj = NULL;
    s->bytes_len = len <= MTL_ST_BYTES ? len : 0;
    s->bytes_index = index;
    if (s->bytes_len) memcpy(s->bytes, data, len);
    return true;
}
