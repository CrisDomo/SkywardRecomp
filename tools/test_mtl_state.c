// The Metal state filter (runtime/nvn/mtl_state.h) against an encoder that is told everything: for random draws, with
// encoders ending at random, both must hold the same state at every draw, and the filter must send less.
#include <assert.h>
#include <stdio.h>
#include <stdlib.h>

#include "nvn/mtl_state.h"

typedef struct { const void *obj; uint64_t off; uint8_t bytes[64]; uint32_t len; } Slot;  // (len: set with setBytes)
typedef struct {
    const void *pipeline, *depth_stencil, *texture[2][64], *sampler[2][16];
    Slot buffer[2][31];
    MtlFixed fixed;
} Encoder;  // what the GPU would see

static uint64_t seed = 0x9E3779B97F4A7C15ull;
static uint32_t rnd(uint32_t n) {
    seed ^= seed << 13, seed ^= seed >> 7, seed ^= seed << 17;
    return (uint32_t)(seed >> 20) % n;
}
static char pool[8];  // (addresses to use as objects)
static const void *obj(void) { return &pool[rnd(4)]; }

static uint64_t full, sent;
static void count(bool send) { full++, sent += send; }

static void set_buffer(MtlState *s, Encoder *have, Encoder *want, int stage, int i, const void *b, uint64_t off) {
    Slot now;
    memset(&now, 0, sizeof now), now.obj = b, now.off = off;
    want->buffer[stage][i] = now;
    MtlBufferSet how = mtl_state_buffer(s, stage, i, b, off);
    if (how == MTL_SET) have->buffer[stage][i] = now;
    else if (how == MTL_OFFSET) {
        assert(have->buffer[stage][i].obj);  // (Metal: an offset needs a buffer that is there)
        have->buffer[stage][i].off = off;
    }
    count(how != MTL_SAME);
}

static void run(bool off) {
    static MtlState s;
    static Encoder have, want;
    s.off = off;
    full = sent = 0;
    for (int draw = 0; draw < 200000; draw++) {
        if (draw == 0 || rnd(40) == 0) {  // a new encoder: nothing is set on it
            mtl_state_reset(&s);
            assert(s.off == off);
            memset(&have, 0, sizeof have), memset(&want, 0, sizeof want);
        }
#define OBJECT(slot) do { const void *o = obj(); bool send = mtl_state_object(&s, &s.slot, o); \
                          want.slot = o; if (send) have.slot = o; count(send); } while (0)
#define FIELD(bit, name, ...) do { __typeof__(want.fixed.name) v = __VA_ARGS__; bool send = mtl_state_field(&s, bit, &s.fixed.name, &v, sizeof v); \
                                   memcpy(&want.fixed.name, &v, sizeof v); if (send) memcpy(&have.fixed.name, &v, sizeof v); count(send); } while (0)
        OBJECT(pipeline);
        OBJECT(depth_stencil);
        for (int k = 0; k < 6; k++) {
            int g = (int)rnd(2), t = (int)rnd(64), p = (int)rnd(16);
            OBJECT(texture[g][t]);
            OBJECT(sampler[g][p]);
            set_buffer(&s, &have, &want, (int)rnd(2), (int)rnd(31), obj(), rnd(3) * 256);
        }
        FIELD(MTL_K_VIEWPORT, viewport, {0, 0, 1280.0 / (1 + rnd(2)), 720, 0, 1});
        FIELD(MTL_K_SCISSOR, scissor, {rnd(2), 0, 1280, 720});
        FIELD(MTL_K_BLEND, blend, {(float)rnd(2), 0, 0, 0});
        FIELD(MTL_K_BIAS, bias, {0, (float)rnd(2), 0});
        FIELD(MTL_K_STENCIL, stencil, {rnd(2), 0});
        { uint32_t v = rnd(3); bool send = mtl_state_field(&s, MTL_K_RASTER, &s.fixed.raster, &v, sizeof v);
          want.fixed.raster = v; if (send) have.fixed.raster = v; count(send); }
        // bytes take the slot of a buffer, and the other way round
        const int at = 17 + (int)rnd(2);
        uint8_t data[64] = {(uint8_t)rnd(2)};
        const uint32_t len = 16u << rnd(3);
        Slot b;
        memset(&b, 0, sizeof b), b.len = len;  // (compared with memcmp: no stray padding)
        memcpy(b.bytes, data, len);
        want.buffer[1][at] = b;
        const bool send = mtl_state_bytes(&s, at, data, len);
        if (send) have.buffer[1][at] = b;
        count(send);
        assert(!memcmp(&have, &want, sizeof have));
    }
}

// What a repeated draw sends: nothing, and only the offset when a buffer's data moved on.
static void repeats(void) {
    static MtlState s;
    mtl_state_reset(&s);
    const float blend[4] = {1, 0, 0, 0};
    assert(mtl_state_field(&s, MTL_K_BLEND, s.fixed.blend, blend, sizeof blend));
    assert(!mtl_state_field(&s, MTL_K_BLEND, s.fixed.blend, blend, sizeof blend));
    assert(mtl_state_object(&s, &s.pipeline, pool) && !mtl_state_object(&s, &s.pipeline, pool));
    assert(mtl_state_buffer(&s, 0, 3, pool, 0) == MTL_SET && mtl_state_buffer(&s, 0, 3, pool, 0) == MTL_SAME);
    assert(mtl_state_buffer(&s, 0, 3, pool, 256) == MTL_OFFSET);
    assert(mtl_state_bytes(&s, 18, blend, 16) && !mtl_state_bytes(&s, 18, blend, 16));
}

int main(void) {
    repeats();
    run(true);
    assert(sent == full);
    run(false);
    assert(sent < full);  // (random state repeats little; the game repeats 70% of it)
    printf("mtl state: ok (%llu of %llu calls sent)\n", (unsigned long long)sent, (unsigned long long)full);
    return 0;
}
