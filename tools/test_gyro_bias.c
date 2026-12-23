/* Game-free check of the gyro bias tracker (runtime/hle/gyro_bias.h): a resting pad's bias is found, a swing and a
 * shaken pad leave it alone, a drifted bias is followed, and a broken timestamp cannot poison it. No SDL, no pad. */
#include <assert.h>
#include <math.h>
#include <stdio.h>

#include "../runtime/hle/gyro_bias.h"

static const double R2D = 57.29577951308232, D2R = 1.0 / 57.29577951308232;
static const float REST[3] = {0.0f, 0.0f, 1.0f};  // (g: a pad lying still reads 1 g on z)

// Deterministic noise, -1..1: no libc rand, so the test says the same thing on every machine.
static float noise(int i) {
    unsigned h = (unsigned)i * 2654435761u;
    h ^= h >> 13, h *= 2246822519u, h ^= h >> 16;
    return (float)(h % 2001) / 1000.0f - 1.0f;
}
static void still(float g[3], const double bias_dps[3], int sample, float noise_dps) {
    for (int i = 0; i < 3; i++) g[i] = (float)(bias_dps[i] * D2R) + noise(sample * 3 + i) * (float)(noise_dps * D2R);
}
static double dist_dps(const float a[3], const double b_dps[3]) {
    double s = 0;
    for (int i = 0; i < 3; i++) {
        const double d = (a[i] - b_dps[i] * D2R) * R2D;
        s += d * d;
    }
    return sqrt(s);
}

int main(void) {
    const float dt = 1.0f / 60.0f;
    float g[3];

    // 1. A pad resting with a 3 deg/s bias: the tracker finds it from zero, and says it calibrated.
    {
        GyroBias b;
        gyro_bias_init(&b);
        const double truth[3] = {3.0, -2.0, 1.0};
        for (int s = 0; s < 60 * 6; s++) still(g, truth, s, 0.2), gyro_bias_update(&b, g, REST, dt);
        assert(b.calibrated && b.ease > 0.99f);
        assert(dist_dps(b.bias, truth) < 0.4);  // (deg/s: the flick threshold is 150, so this is noise)
        float out[3];
        still(g, truth, 0, 0.0), gyro_bias_apply(&b, g, out);
        assert(fabsf(out[0]) * (float)R2D < 0.5f && fabsf(out[1]) * (float)R2D < 0.5f);
    }

    // 2. A swing (60 deg/s, 1 Hz, all axes) must not be mistaken for a bias: the tracker stays at zero.
    {
        GyroBias b;
        gyro_bias_init(&b);
        for (int s = 0; s < 60 * 4; s++) {
            const double ph = 2 * M_PI * (double)s / 60.0;
            const double swing[3] = {60.0 * sin(ph), 60.0 * cos(ph), 60.0 * sin(ph * 2)};
            still(g, swing, s, 0.2), gyro_bias_update(&b, g, REST, dt);
        }
        assert(!b.calibrated);
        const double zero[3] = {0, 0, 0};
        assert(dist_dps(b.bias, zero) < 0.1);
    }

    // 3. Shaken (gravity away from 1 g): nothing counts, even a steady gyro.
    {
        GyroBias b;
        gyro_bias_init(&b);
        const float shaken[3] = {0.9f, 0.4f, 0.9f};  // (|a| ~ 1.33 g)
        const double truth[3] = {4.0, 4.0, 4.0};
        for (int s = 0; s < 60 * 4; s++) still(g, truth, s, 0.2), gyro_bias_update(&b, g, shaken, dt);
        assert(!b.calibrated);
        const double zero[3] = {0, 0, 0};
        assert(dist_dps(b.bias, zero) < 0.1);
    }

    // 4. Temperature drift: seeded from "Calibrate motion", the bias follows a 1.5 deg/s drift.
    {
        GyroBias b;
        gyro_bias_init(&b);
        const float seed[3] = {0, 0, 0};
        gyro_bias_seed(&b, seed);
        const double drifted[3] = {1.5, 0.0, -1.5};
        for (int s = 0; s < 60 * 6; s++) still(g, drifted, s, 0.2), gyro_bias_update(&b, g, REST, dt);
        assert(dist_dps(b.bias, drifted) < 0.4);
    }

    // 5. A broken timestamp (zero, negative, NaN, a long stall) never turns into a huge bias step or a NaN.
    {
        GyroBias b;
        gyro_bias_init(&b);
        const float bad[4] = {0.0f, -1.0f, NAN, 3600.0f};
        const double truth[3] = {5.0, 5.0, 5.0};
        for (int s = 0; s < 60 * 6; s++) {
            still(g, truth, s, 0.2);
            gyro_bias_update(&b, g, REST, bad[s % 4]);
        }
        for (int i = 0; i < 3; i++) assert(isfinite(b.bias[i]));
        assert(dist_dps(b.bias, truth) < 0.5);
    }

    // 6. A non-finite gyro sample is ignored, not integrated.
    {
        GyroBias b;
        gyro_bias_init(&b);
        const float junk[3] = {NAN, 0.0f, 0.0f};
        gyro_bias_update(&b, junk, REST, dt);
        for (int i = 0; i < 3; i++) assert(isfinite(b.bias[i]));
    }

    printf("gyro bias: ok\n");
    return 0;
}
