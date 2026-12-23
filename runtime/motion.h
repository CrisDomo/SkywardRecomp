// Motion controls (SKY-64, GitHub #26): a controller's gyro turned into sword swings, the way the mouse's flick works.
// Pure math: no SDL, no game (tools/test_motion.c, run by tools/run_c_tests.sh). The caller feeds degrees per second and applies the result as a
// short right-stick flick (runtime/hle/input.c), so the game's existing stick-driven slash takes it.
#pragma once
#include <math.h>
#include <stdbool.h>
#include <stdint.h>

enum { MOTION_NONE = 0, MOTION_UP, MOTION_UP_RIGHT, MOTION_RIGHT, MOTION_DOWN_RIGHT, MOTION_DOWN, MOTION_DOWN_LEFT,
       MOTION_LEFT, MOTION_UP_LEFT };

// A swing while the dominant angular speed is at least this (percent of the 150 deg/s base), and the direction from
// yaw (y) and pitch (x): the same 8 sectors as the mouse flick, diag at tan(22.5 deg) = 0.4142.
static inline int motion_swing_dir(double gx_dps, double gy_dps, double threshold_dps) {
    // gx: pitch (tilt up = positive), gy: yaw (turn right = positive), both after the resting bias is removed.
    double dx = gy_dps, dy = gx_dps;  // (yaw swings sideways, pitch up/down)
    double ax = fabs(dx), ay = fabs(dy);
    if (ax < threshold_dps && ay < threshold_dps) return MOTION_NONE;
    if (ay <= 0.4142 * ax) return dx > 0 ? MOTION_RIGHT : MOTION_LEFT;
    if (ax <= 0.4142 * ay) return dy > 0 ? MOTION_UP : MOTION_DOWN;
    if (dx > 0) return dy > 0 ? MOTION_UP_RIGHT : MOTION_DOWN_RIGHT;
    return dy > 0 ? MOTION_UP_LEFT : MOTION_DOWN_LEFT;
}

// The direction as the flick's stick values (32767 and 32767/sqrt(2)), up = +y.
static inline void motion_dir_vec(int dir, int32_t *x, int32_t *y) {
    enum { S = 32767, D = 23170 };
    *x = *y = 0;
    switch (dir) {
    case MOTION_UP: *y = S; break;
    case MOTION_UP_RIGHT: *x = D, *y = D; break;
    case MOTION_RIGHT: *x = S; break;
    case MOTION_DOWN_RIGHT: *x = D, *y = -D; break;
    case MOTION_DOWN: *y = -S; break;
    case MOTION_DOWN_LEFT: *x = -D, *y = -D; break;
    case MOTION_LEFT: *x = -S; break;
    case MOTION_UP_LEFT: *x = -D, *y = D; break;
    default: break;
    }
}

// The resting bias of a still controller: the mean of the samples (0 when none). A gyro that rests away from zero
// would otherwise swing on its own once the threshold is near its noise floor.
static inline void motion_bias(const float *samples, int n, float out[3]) {
    out[0] = out[1] = out[2] = 0;
    if (!samples || n <= 0) return;
    for (int i = 0; i < n; i++)
        out[0] += samples[i * 3], out[1] += samples[i * 3 + 1], out[2] += samples[i * 3 + 2];
    out[0] /= n, out[1] /= n, out[2] /= n;
}
