// Approximate Switch HD Rumble with a conventional two-motor gamepad.
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include <math.h>

typedef struct { float low_amp, low_hz, high_amp, high_hz; } RumbleValue;
_Static_assert(sizeof(RumbleValue) == 16, "HID vibration wire layout");

static inline uint16_t rumble_amplitude(float a) {
    if (!isfinite(a) || a <= 0) return 0;
    if (a >= 1) return 65535;
    return (uint16_t)(a * 65535.0f + 0.5f);
}

// Current HLE uses native HID handles: style | player<<8 | side<<16.
// Accept the older synthetic 0x03000000 | player<<8 | side for compatibility.
static inline int rumble_side(uint32_t h) {
    if ((h & ~1u) == 0x03000000u) return h & 1;
    if ((h & 0xff00ff00u) == 0 && (h & 255) >= 3 && (h & 255) <= 5 && ((h >> 16) & 255) <= 1)
        return (h >> 16) & 1;
    return -1;  // this runtime exposes player 1 only
}

// The motors follow the game's own envelope with a short one-pole: no added ramp, only the step taken off. Measured on
// Skyward Sword's own stream (LARECOMP_RUMBLE_LOG during a scripted run: one value per 16-17 ms frame, 160 Hz low /
// 120 Hz high, amplitudes stepping 0.07..0.14 and bursts of ~5 frames), so the fall must follow the game's cut, not
// trail it: a 60 ms-style ramp (as N64 rumble paks need) lags every 5-frame burst here. Attack 8 ms keeps 70%+ of a
// step in its first frame; release 40 ms smooths the cut to zero instead of a click. RenHDrum is not smoothed: it gets
// the game's raw values and decodes HD Rumble itself.
enum { RUMBLE_ATTACK_MS = 8, RUMBLE_RELEASE_MS = 40 };

// No frequency control exists in SDL_RumbleGamepad: low/high amplitudes map linearly to its large/small motors. Mix L/R
// devices by maximum, not sum, avoiding clipping when the game sends the same effect to both Joy-Cons.
static inline void rumble_mix(const RumbleValue v[2], uint16_t *lo, uint16_t *hi) {
    uint16_t a = rumble_amplitude(v[0].low_amp), b = rumble_amplitude(v[1].low_amp);
    *lo = a > b ? a : b;
    a = rumble_amplitude(v[0].high_amp); b = rumble_amplitude(v[1].high_amp);
    *hi = a > b ? a : b;
}

// One frame of the one-pole above: cur towards target, dt in seconds (RUMBLE_ATTACK_MS / RUMBLE_RELEASE_MS).
static inline uint16_t rumble_smooth_step(uint16_t cur, uint16_t target, float dt) {
    if (!(dt > 0.0f) || dt > 0.1f) dt = 1.0f / 60.0f;  // (a stall is one frame, never a jump)
    const float tau = target > cur ? RUMBLE_ATTACK_MS / 1000.0f : RUMBLE_RELEASE_MS / 1000.0f;
    const float alpha = 1.0f - expf(-dt / tau);
    const float v = cur + alpha * ((float)target - (float)cur);
    if (!isfinite(v)) return target;
    if (v <= 0.0f) return 0;
    if (v >= 65535.0f) return 65535;
    return (uint16_t)(v + 0.5f);
}

void input_rumble_send(uint32_t handle, const RumbleValue *value);
RumbleValue input_rumble_get(uint32_t handle);
void input_rumble_permit(bool permitted);
bool input_rumble_permitted(void);
void input_rumble_poll(void);  // UI thread, same owner as pad open/close
