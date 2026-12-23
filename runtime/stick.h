// Analog stick deadzone (issue #25): the pad's raw axes (SDL units) minus a calibrated resting centre, with a radial
// deadzone and a linear rescale past it up to an outer range, so a drifting stick rests and a worn stick still reaches
// the full range. Pure math: tools/test_stick.c, builder/crates/repotests/tests/ctests.rs.
#pragma once
#include <math.h>
#include <stdbool.h>
#include <stdint.h>

#define STICK_DZ_DEFAULT     0.15f  // share of the axis range ignored around the centre
#define STICK_DZ_MAX         0.50f
#define STICK_OUTER_DEFAULT  1.00f  // radius that reaches full output
#define STICK_OUTER_MIN      0.70f
#define STICK_OUTER_MAX      1.00f
#define STICK_CAPTURE_MAX    0.25    // a resting centre may not be further out than this (capture is refused)

typedef struct {
    float inner;     // radial deadzone as a share of the axis range (0..STICK_DZ_MAX)
    float outer;     // radius mapped to full output (STICK_OUTER_MIN..STICK_OUTER_MAX)
    int32_t cx, cy;  // resting centre, raw SDL units (game sign: up = +y)
} StickCfg;

static inline float stick_finite(float v, float fallback) { return isfinite(v) ? v : fallback; }

// x, y: raw SDL axes (y up = +y). One axis normalised to -1..1 with the centre subtracted, then the radial deadzone and
// the rescale to the outer range; the output never leaves -32767..32767.
static inline void stick_apply(int32_t *x, int32_t *y, StickCfg c) {
    double din = stick_finite(c.inner, 0.0f);
    double dout = stick_finite(c.outer, STICK_OUTER_DEFAULT);
    if (din < 0) din = 0;
    if (din > STICK_DZ_MAX) din = STICK_DZ_MAX;
    if (dout < STICK_OUTER_MIN) dout = STICK_OUTER_MIN;
    if (dout > STICK_OUTER_MAX) dout = STICK_OUTER_MAX;
    if (dout < din + 0.05) dout = din + 0.05;  // (the scale's denominator stays away from zero)
    double ax = ((double)*x - c.cx) / 32767.0, ay = ((double)*y - c.cy) / 32767.0;
    ax = ax < -1 ? -1 : ax > 1 ? 1 : ax;
    ay = ay < -1 ? -1 : ay > 1 ? 1 : ay;
    double r = sqrt(ax * ax + ay * ay);
    if (r <= din) {
        *x = *y = 0;
        return;
    }
    double k = (r - din) / (dout - din);
    if (k > 1) k = 1;
    double s = k * 32767.0 / r;
    double ox = ax * s, oy = ay * s;
    *x = (int32_t)lround(ox > 32767 ? 32767 : ox < -32767 ? -32767 : ox);
    *y = (int32_t)lround(oy > 32767 ? 32767 : oy < -32767 ? -32767 : oy);
}

// Whether a stick's raw pair is near enough to rest to become the calibrated centre (both sticks must pass).
static inline bool stick_can_capture(int32_t x, int32_t y) {
    return sqrt((double)x * x + (double)y * y) <= STICK_CAPTURE_MAX * 32767.0;
}
