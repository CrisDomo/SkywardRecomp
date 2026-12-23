/* Game-free check of the rumble smoothing (runtime/rumble.h, RUMBLE_ATTACK_MS / RUMBLE_RELEASE_MS) against the profile
 * measured from Skyward Sword itself: one value per 16.7 ms frame, steps of ~0.07 of full scale, bursts of ~5 frames,
 * then a cut to zero (LARECOMP_RUMBLE_LOG, a scripted run; the raw stream is in the commit message). No SDL, no pad. */
#include <assert.h>
#include <math.h>
#include <stdio.h>

#include "../runtime/rumble.h"

static const float FRAME = 1.0f / 60.0f;
static uint16_t step(uint16_t cur, uint16_t target, float dt) { return rumble_smooth_step(cur, target, dt); }

int main(void) {
    const uint16_t a07 = rumble_amplitude(0.07f), a14 = rumble_amplitude(0.14f);

    // A step is most of the way there in its first frame (the game's own onset is one frame wide).
    {
        uint16_t v = step(0, a07, FRAME);
        assert(v > a07 * 8 / 10);  // (8 ms attack, 16.7 ms frame: 87%)
        // And it settles at the target, not above it.
        for (int i = 0; i < 20; i++) v = step(v, a07, FRAME);
        assert(v == a07);
    }

    // A burst of ~5 frames then the game's cut: the fall follows it within ~3 frames, not 1/4 second.
    {
        uint16_t v = 0;
        for (int i = 0; i < 5; i++) v = step(v, (i == 2) ? a14 : a07, FRAME);
        assert(v >= a07);
        v = step(v, 0, FRAME), v = step(v, 0, FRAME), v = step(v, 0, FRAME);
        assert(v <= a14 / 3);  // (40 ms release: 3 frames leave ~29%)
        for (int i = 0; i < 6; i++) v = step(v, 0, FRAME);
        assert(v <= a14 / 20);  // (gone within 150 ms, so the next burst starts from silence)
    }

    // No overshoot in either direction, and the range is kept.
    {
        uint16_t v = 0;
        for (int i = 0; i < 100; i++) {
            v = step(v, (i % 2) ? 0 : (uint16_t)65535, FRAME);
            assert(v <= 65535);
        }
        v = step(65535, 0, FRAME);
        assert(v < 65535);
    }

    // A broken frame time (zero, negative, NaN, a stall) is one frame, never a jump or a NaN.
    {
        const float bad[4] = {0.0f, -1.0f, NAN, 5.0f};
        uint16_t v = 0;
        for (int i = 0; i < 12; i++) v = step(v, a07, bad[i % 4]);
        assert(v <= a14);
        assert((v = step(0, a07, NAN)) > 0 && v <= a07);
    }

    printf("rumble smooth: ok\n");
    return 0;
}
