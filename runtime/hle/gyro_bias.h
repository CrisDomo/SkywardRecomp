// Stillness recalibration of a controller's gyro bias (runtime/hle/input.c).
//
// Ported from JibbSmart's GamepadMotionHelpers (MIT, https://github.com/JibbSmart/GamepadMotionHelpers), the library
// Zelda64Recomp uses for its gyro aim: GamepadMotion.hpp's MinStillnessSamples, MinStillnessCollectionTime,
// StillnessCalibrationEaseInTime and StillnessCalibrationHalfTime. One deviation, on purpose: upstream measures a
// sample's stillness as "how far from the bias we already have", which cannot find a bias that jumped (a pad that
// warms up, or one swapped in). This measures the window's spread instead, so a large bias is still found.
//
// SDL already applies the DualSense's own factory calibration (feature report 0x05, src/joystick/hidapi/
// SDL_hidapi_ps5.c: bias and sensitivity per axis), so what is left here is drift: a bias that moves with
// temperature, and pads that ship no calibration report at all. Radians per second in and out, as SDL reports gyro.
//
// Pure math: no SDL, no game (tools/test_gyro_bias.c, run by tools/run_c_tests.sh).
#pragma once
#include <math.h>
#include <stdbool.h>
#include <string.h>

#define GYRO_BIAS_RAD2DEG 57.29577951308232f
#define GYRO_BIAS_MIN_SAMPLES 10          // (upstream MinStillnessSamples)
#define GYRO_BIAS_MIN_STILL_SECONDS 0.5f  // (upstream MinStillnessCollectionTime)
#define GYRO_BIAS_EASE_IN_SECONDS 3.0f    // (upstream StillnessCalibrationEaseInTime)
#define GYRO_BIAS_HALF_TIME_SECONDS 0.1f  // (upstream StillnessCalibrationHalfTime)
#define GYRO_BIAS_STILL_SPREAD_DPS 0.75f  // a window this tight (deg/s, all axes together) is a resting stick... a resting pad
#define GYRO_BIAS_MAX_RATE_DPS 2.0f       // (upstream MaxStillnessError): the bias may move at most this fast
#define GYRO_BIAS_STILL_ACCEL_G 0.08f     // and gravity must read 1 g within this, or the pad is being swung
#define GYRO_BIAS_MAX_DT 0.1f             // (a stalled stream is not a long stillness)

typedef struct {
    float bias[3];     // rad/s, what is subtracted from the gyro
    float sum[3];      // the window of still samples, rad/s
    float sumsq[3];
    int samples;
    float still_s;
    float ease;        // 0..1: how far into trusting the estimate (upstream's ease-in)
    bool calibrated;   // the bias came from real stillness at least once
} GyroBias;

static inline void gyro_bias_init(GyroBias *b) { memset(b, 0, sizeof *b); }

// "Calibrate motion" in the Controls tab: the average of a held-still pad replaces the bias, and the tracker trusts it
// at once (ease 1), so the player sees their calibration take effect instead of waiting out the ease-in.
static inline void gyro_bias_seed(GyroBias *b, const float bias[3]) {
    for (int i = 0; i < 3; i++) b->bias[i] = isfinite(bias[i]) ? bias[i] : 0.0f;
    b->samples = 0, b->still_s = 0, b->ease = 1.0f, b->calibrated = true;
    memset(b->sum, 0, sizeof b->sum);
    memset(b->sumsq, 0, sizeof b->sumsq);
}

// One sample: gyro in rad/s, accel in g (|a| = 1 at rest; pass NULL when the pad has no accelerometer), dt in seconds.
// Still samples move the bias slowly (§half-time, with the ease-in on its first seconds); anything else is ignored.
static inline void gyro_bias_update(GyroBias *b, const float gyro[3], const float accel[3], float dt) {
    if (!(dt > 0.0f)) dt = 1.0f / 60.0f;  // (a bad timestamp counts as one frame, never as long stillness)
    if (dt > GYRO_BIAS_MAX_DT) dt = GYRO_BIAS_MAX_DT;
    if (accel) {
        const float n = sqrtf(accel[0] * accel[0] + accel[1] * accel[1] + accel[2] * accel[2]);
        if (!(fabsf(n - 1.0f) < GYRO_BIAS_STILL_ACCEL_G)) {  // being moved, or in free fall
            b->samples = 0, b->still_s = 0;
            memset(b->sum, 0, sizeof b->sum);
            memset(b->sumsq, 0, sizeof b->sumsq);
            return;
        }
    }
    for (int i = 0; i < 3; i++) {
        if (!isfinite(gyro[i])) return;
        b->sum[i] += gyro[i];
        b->sumsq[i] += gyro[i] * gyro[i];
    }
    b->samples++, b->still_s += dt;
    if (b->samples > 512) {  // keep the window fresh: halve it, so a long session cannot bury a new bias
        for (int i = 0; i < 3; i++) b->sum[i] *= 0.5f, b->sumsq[i] *= 0.5f;
        b->samples /= 2;
    }
    if (b->samples < GYRO_BIAS_MIN_SAMPLES || b->still_s < GYRO_BIAS_MIN_STILL_SECONDS) return;
    float mean[3], spread = 0.0f;
    for (int i = 0; i < 3; i++) {
        mean[i] = b->sum[i] / b->samples;
        const float var = b->sumsq[i] / b->samples - mean[i] * mean[i];
        spread += var > 0.0f ? var : 0.0f;
    }
    if (sqrtf(spread) * GYRO_BIAS_RAD2DEG > GYRO_BIAS_STILL_SPREAD_DPS) {  // the pad moved: this window says nothing
        b->samples = 0, b->still_s = 0;
        memset(b->sum, 0, sizeof b->sum);
        memset(b->sumsq, 0, sizeof b->sumsq);
        return;
    }
    if (b->ease < 1.0f && (b->ease += dt / GYRO_BIAS_EASE_IN_SECONDS) > 1.0f) b->ease = 1.0f;
    const float alpha = b->ease * (1.0f - expf(-dt * 0.6931472f / GYRO_BIAS_HALF_TIME_SECONDS));
    float step[3], len2 = 0.0f;
    for (int i = 0; i < 3; i++) step[i] = alpha * (mean[i] - b->bias[i]), len2 += step[i] * step[i];
    const float limit = GYRO_BIAS_MAX_RATE_DPS / GYRO_BIAS_RAD2DEG * dt;
    const float len = sqrtf(len2);
    const float k = len > limit && len > 0.0f ? limit / len : 1.0f;  // a step, not a jump: a real swing cannot drag it
    for (int i = 0; i < 3; i++) b->bias[i] += step[i] * k;
    b->calibrated = true;
}

static inline void gyro_bias_apply(const GyroBias *b, const float in[3], float out[3]) {
    for (int i = 0; i < 3; i++) out[i] = in[i] - b->bias[i];
}
