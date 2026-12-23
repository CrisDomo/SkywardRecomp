// Controller input: SDL keyboard/gamepad -> nn::hid Npad state.
//
// Both go through the player's bindings (runtime/hle/bindings.c, defaults there: keyboard WASD left stick, arrows
// d-pad, K/J/L/I = A/B/X/Y, Q/E = L/R, 1/3 = ZL/ZR, Enter / Backspace = Plus / Minus, numpad 8/4/5/6 right stick;
// controller by position, Switch A = east).
#include <SDL3/SDL.h>
#include <ctype.h>
#include <math.h>
#include <stdatomic.h>
#include <stdlib.h>
#include <string.h>

#include "warp_test.h"
#include "../hle.h"
#include "../nvn/nvn.h"
#include "../nvn/renderer.h"
#include "../settings.h"
#include "../stick.h"
#include "../motion.h"
#include "sixaxis_motion.h"
#include "gyro_bias.h"  // the pad's resting gyro bias, kept right while it rests (runtime/hle/gyro_bias.h)
#include "../bridge.h"
#include "../dsu.h"
#include "../dolphinbar_map.h"
#include "../input_bind.h"
#include "zr_tap.h"
#include "mouse_sword.h"
#include "../freecam.h"
#include "../kb_stick.h"
#include "../rumble.h"
#include "../hd_rumble.h"
#include "../led.h"
#include "../ui/menu.h"

enum {
    BTN_A = 0, BTN_B, BTN_X, BTN_Y, BTN_LSTICK, BTN_RSTICK, BTN_L, BTN_R, BTN_ZL, BTN_ZR, BTN_PLUS, BTN_MINUS,
    BTN_LEFT, BTN_UP, BTN_RIGHT, BTN_DOWN
};

_Static_assert(BTN_DOWN == BIND_DOWN && BTN_ZL == BIND_ZL, "bindings follow the button bits");

char g_window_shot_request[256];  // the input script's shot step: the next frame is saved there (runtime/nvn/metal.m)
static _Atomic uint64_t key_buttons, pad_buttons;
static _Atomic int32_t key_lx, key_ly, key_rx, key_ry, pad_lx, pad_ly, pad_rx, pad_ry;
static void gyro_poll(void);  // (SKY-64, defined below recompute_pad)
static void dsu_flick_poll(void);  // (issue #48, defined below gyro_poll)
static uint8_t keys_down[SDL_SCANCODE_COUNT];
static SDL_Gamepad *pad;
static _Atomic int64_t sampling;
static bool host_test;  // scripted runs must not vibrate the user's controller

// Mouse as a sword (mouse_sword.h): SDL events (UI thread) feed it, fill_state (game thread) steps it; one lock for both.
// A click shorter than a poll would never be seen, so a press is latched until the next step.
static pthread_mutex_t mouse_lock = PTHREAD_MUTEX_INITIALIZER;
static MouseSword mouse;
static MouseBtns mouse_btns;
static bool mouse_lmb_latch, mouse_mmb_latch;
static _Atomic unsigned point_presses;  // presses of the sword pointing key since the last poll
static bool point_toggled;        // "Pointing key toggles": pointing is on
static void mouse_clear(void) {
    if (getenv("LARECOMP_INPUT")) LOG("[mouse] state reset (dragging=%d)\n", (int)mouse.dragging);
    pthread_mutex_lock(&mouse_lock);
    mouse_btns = (MouseBtns){0};
    mouse_lmb_latch = mouse_mmb_latch = false;
    mouse_sword_reset(&mouse);
    point_toggled = false;
    atomic_store(&point_presses, 0);
    pthread_mutex_unlock(&mouse_lock);
}
extern bool menu_input_captured(void);  // runtime/ui/menu.mm
// Scripted test runs ignore the user's own input (a key or stick touched while a test drives Link spoils it):
// LARECOMP_NO_USER_INPUT=1, on by default whenever LARECOMP_INPUT is set
// (or LARECOMP_HOST_INPUT / LARECOMP_BIND_TEST; LARECOMP_NO_USER_INPUT=0 lets it through again).
static bool scripted_run(void) {
    static int on = -1;
    if (on < 0) {
        const char *v = getenv("LARECOMP_NO_USER_INPUT");
        on = v ? atoi(v) != 0 : (getenv("LARECOMP_INPUT") ||
                                 getenv("LARECOMP_HOST_INPUT") || getenv("LARECOMP_BIND_TEST"));
        if (on) LOG("[input] scripted run: keyboard, mouse and controllers ignored\n");
    }
    return on;
}
// The window grabs the mouse (relative mode) while it steers the game; the device loops follow this. Scripted runs
// never grab the user's mouse (their pushed mouse: events still reach the handlers).
bool input_mouse_captured(void) {
    return (g_settings.mouse_camera || g_settings.mouse_combat) && !menu_input_captured() && !scripted_run();
}

// Guest IPC threads publish values; only the UI thread touches SDL's pad.
// The lock also makes paired value snapshots consistent with permission/reset.
static SDL_SpinLock rumble_lock;
static RumbleValue rumble_values[2];
static bool rumble_allowed = true;
static _Atomic uint64_t rumble_frame_ms;
static uint16_t rumble_last_lo, rumble_last_hi;
static uint16_t rumble_smooth_lo, rumble_smooth_hi;  // what SDL is given, one frame behind the game's step
static uint64_t rumble_smooth_ms;
static uint64_t rumble_last_ms;
static bool rumble_warned;
// RenHDrum (hd_rumble.h) gets the guest's values as they come, except while the poll below holds output back.
static _Atomic bool hd_muted;

static void rumble_log(uint64_t now, int side, const RumbleValue *v);  // (defined below the poll)
static void rumble_clear(void) {
    SDL_LockSpinlock(&rumble_lock);
    memset(rumble_values, 0, sizeof rumble_values);
    SDL_UnlockSpinlock(&rumble_lock);
}
void input_rumble_send(uint32_t h, const RumbleValue *v) {
    int side = rumble_side(h);
    SDL_LockSpinlock(&rumble_lock);
    if (side < 0) { SDL_UnlockSpinlock(&rumble_lock); return; }
    bool forward = rumble_allowed && !atomic_load(&hd_muted);
    if (rumble_allowed) rumble_values[side] = *v;
    SDL_UnlockSpinlock(&rumble_lock);
    rumble_log(SDL_GetTicks(), side, v);
    if (forward) hd_rumble_vibration(side, v->low_amp, v->low_hz, v->high_amp, v->high_hz);
}
RumbleValue input_rumble_get(uint32_t h) {
    RumbleValue v = {0, 160, 0, 320};
    int side = rumble_side(h);
    SDL_LockSpinlock(&rumble_lock);
    if (side >= 0 && rumble_allowed) v = rumble_values[side];
    SDL_UnlockSpinlock(&rumble_lock);
    return v;  // requested value, not physical motor feedback
}
void input_rumble_permit(bool allowed) {
    SDL_LockSpinlock(&rumble_lock);
    rumble_allowed = allowed;
    if (!allowed) memset(rumble_values, 0, sizeof rumble_values);
    SDL_UnlockSpinlock(&rumble_lock);
    if (!allowed) hd_rumble_silence();
}
bool input_rumble_permitted(void) {
    SDL_LockSpinlock(&rumble_lock);
    bool allowed = rumble_allowed;
    SDL_UnlockSpinlock(&rumble_lock);
    return allowed;
}
// LARECOMP_RUMBLE_LOG=<file>: every rumble value the game sends (ms, side, low amp, low Hz, high amp, high Hz), the
// stream the smoothing is tuned against. Logged at the guest command, before any host policy (a scripted run never
// vibrates the pad, but its values are still what the game asked for). Off unless the variable is set.
static void rumble_log(uint64_t now, int side, const RumbleValue *v) {
    static FILE *f = (FILE *)-1;
    if (f == (FILE *)-1) {
        const char *p = getenv("LARECOMP_RUMBLE_LOG");
        f = p && *p ? fopen(p, "w") : NULL;
    }
    if (!f) return;
    fprintf(f, "%llu %d %.3f %.1f %.3f %.1f\n", (unsigned long long)now, side, v->low_amp, v->low_hz, v->high_amp, v->high_hz);
    fflush(f);
}
void input_rumble_poll(void) {
    uint64_t now = SDL_GetTicks();
    uint64_t last_frame = atomic_load(&rumble_frame_ms);
    uint16_t lo = 0, hi = 0;
    // Switch values are latched until changed: they contain no duration.
    // Renew SDL's 250 ms effect every 100 ms while frames are progressing.
    // A stalled render/UI thread therefore cannot leave an infinite effect.
    // This watchdog is a host policy, not a duration supplied by the game.
    bool suppress = (now > last_frame && now - last_frame > 250) || !pad || host_test || !g_settings.rumble || menu_is_open() ||
                    !SDL_GetKeyboardFocus();
    if (atomic_exchange(&hd_muted, suppress) != suppress && suppress) hd_rumble_silence();
    SDL_LockSpinlock(&rumble_lock);
    if (suppress) memset(rumble_values, 0, sizeof rumble_values);
    else if (rumble_allowed) {
        rumble_mix(rumble_values, &lo, &hi);
        int pct = g_settings.rumble_strength;  // (Controls tab: Intensity)
        if (pct > 0 && pct < 100) lo = (uint16_t)(lo * pct / 100), hi = (uint16_t)(hi * pct / 100);
    }
    SDL_UnlockSpinlock(&rumble_lock);
    if (hd_rumble_active(pad)) lo = hi = 0;  // RenHDrum drives this pad (HD Rumble): SDL's rumble would fight it
    // SDL takes the value as a step; the game streams its own envelope (runtime/rumble.h). One short one-pole, the same
    // for the 100 ms renew below (a target already reached is no step).
    const float dt = rumble_smooth_ms ? (float)(now - rumble_smooth_ms) / 1000.0f : 1.0f / 60.0f;
    rumble_smooth_ms = now;
    rumble_smooth_lo = rumble_smooth_step(rumble_smooth_lo, lo, dt);
    rumble_smooth_hi = rumble_smooth_step(rumble_smooth_hi, hi, dt);
    lo = rumble_smooth_lo, hi = rumble_smooth_hi;
    if (pad && (lo != rumble_last_lo || hi != rumble_last_hi ||
                ((lo || hi) && now - rumble_last_ms >= 100))) {
        if (!SDL_RumbleGamepad(pad, lo, hi, (lo || hi) ? 250 : 0) && !rumble_warned) {
            LOG("[rumble] unavailable: %s\n", SDL_GetError());
            rumble_warned = true;  // keyboard/non-rumble pads are still usable
        }
        rumble_last_ms = now;
    }
    rumble_last_lo = lo; rumble_last_hi = hi;
}
void input_rumble_stop(void) {  // UI thread: also called before normal app exit
    rumble_clear();
    atomic_store(&rumble_frame_ms, 0);
    hd_rumble_silence();
    if (pad) SDL_RumbleGamepad(pad, 0, 0, 0);
    rumble_last_lo = rumble_last_hi = 0;
    rumble_smooth_lo = rumble_smooth_hi = 0, rumble_smooth_ms = 0;  // (no ramp out of a stopped motor)
}
bool input_pad_hd_rumble(void) { return hd_rumble_active(pad); }  // RenHDrum drives the game's controller
void input_rumble_shutdown(void) {  // UI thread, every exit path while playing (the window closed, the guest quit)
    input_rumble_stop();
    hd_rumble_shutdown();
}
RT_ON_RESET(input_rumble_reset) {
    input_rumble_stop();
    input_rumble_permit(true);
}

// Controller light (runtime/led.h): the light bar of the game's controller shows Link's health. UI thread only.
// While the option is off (or nothing is in play) SDL_SetGamepadLED is never called: the one call that hands the
// light back is made when we stop owning it.
static SDL_JoystickID led_pad_id;      // the pad the state below is about
static bool led_capable, led_lit;      // it has an RGB light / we set its colour
static LedColor led_last;
static uint64_t led_last_ms, led_log_ms, led_hurt_ms;
static int led_prev_hp = -1, led_prev_max;

static void led_forget(void) { led_lit = false, led_prev_hp = -1, led_pad_id = 0; }
static void led_restore(const char *why) {
    if (led_lit && pad) {
        LedColor c = led_default_color(SDL_GetGamepadType(pad) == SDL_GAMEPAD_TYPE_PS4, SDL_GetGamepadPlayerIndex(pad));
        SDL_SetGamepadLED(pad, c.r, c.g, c.b);
        LOG("[led] %s: controller colour restored\n", why);
    }
    led_lit = false, led_prev_hp = -1;
}
void input_led_stop(void) { led_restore("quit"); }  // before exit / teardown
static void led_atexit(void) { led_restore("exit"); }
RT_ON_RESET(input_led_reset) { led_restore("reset"); }

void input_led_poll(void) {
    if (!pad || host_test) { led_forget(); return; }
    SDL_JoystickID id = SDL_GetGamepadID(pad);
    if (id != led_pad_id) {
        led_forget();
        led_pad_id = id;
        led_capable = SDL_GetBooleanProperty(SDL_GetGamepadProperties(pad), SDL_PROP_GAMEPAD_CAP_RGB_LED_BOOLEAN, false);
        if (led_capable) LOG("[led] %s has a light\n", SDL_GetGamepadName(pad));
    }
    if (!led_capable) return;
    if (!g_settings.controller_light) { led_restore("off"); return; }
    int max = 0, hp = -1;  // (no Link's health source for SS yet: the light stays off; the old read was LA's save)
    if (hp < 0 || max <= 0) { led_restore("not in play"); return; }
    uint64_t now = SDL_GetTicks();
    if (led_prev_hp >= 0 && hp < led_prev_hp && max == led_prev_max) led_hurt_ms = now;
    if (led_prev_hp < 0) led_hurt_ms = 0;  // (entering play: no flash)
    led_prev_hp = hp, led_prev_max = max;
    LedColor c = led_health_color(hp, max, now, led_hurt_ms ? now - led_hurt_ms : UINT64_MAX);
    if (led_lit && (led_equal(c, led_last) || now - led_last_ms < LED_MIN_INTERVAL_MS)) return;
    if (!SDL_SetGamepadLED(pad, c.r, c.g, c.b)) {
        LOG("[led] unavailable: %s\n", SDL_GetError());
        led_capable = false;
        return;
    }
    static bool registered;
    if (!registered) registered = true, atexit(led_atexit);
    if (!led_lit || now - led_log_ms >= 1000) {  // (the pulse changes it all the time: one line a second at most)
        LOG("[led] %d,%d,%d (health %d/%d quarter-hearts%s)\n", c.r, c.g, c.b, hp, max,
            led_hurt_ms && now - led_hurt_ms < LED_FLASH_MS ? ", hurt" : "");
        led_log_ms = now;
    }
    led_lit = true, led_last = c, led_last_ms = now;
}

// Host keys / buttons held by a test script (LARECOMP_HOST_INPUT, input_frame): they go through the bindings
static uint8_t test_keys[SDL_SCANCODE_COUNT];
static _Atomic uint32_t test_pad;
static _Atomic int32_t test_lx, test_ly;  // (a resting stick's drift: "lstick" in LARECOMP_HOST_INPUT)

static int held_key(int sc) { return sc > 0 && sc < SDL_SCANCODE_COUNT && (keys_down[sc] || test_keys[sc]); }

// Through the bindings (runtime/hle/bindings.c: g_bind_key), read on every key event, so a rebind applies at once.
static void recompute_keyboard(void) {
    uint64_t b = 0;
    for (int i = 0; i < BIND_PAD_COUNT; i++)
        if (held_key(g_bind_key[i])) b |= 1ull << i;
    key_buttons = b;
    // Two keys held make a diagonal: scale it onto the unit circle (runtime/kb_stick.h).
    const kb_stick_xy ls = kb_stick_pair(held_key(g_bind_key[BIND_LS_RIGHT]) - held_key(g_bind_key[BIND_LS_LEFT]),
                                         held_key(g_bind_key[BIND_LS_UP]) - held_key(g_bind_key[BIND_LS_DOWN]));
    const kb_stick_xy rs = kb_stick_pair(held_key(g_bind_key[BIND_RS_RIGHT]) - held_key(g_bind_key[BIND_RS_LEFT]),
                                         held_key(g_bind_key[BIND_RS_UP]) - held_key(g_bind_key[BIND_RS_DOWN]));
    key_lx = ls.x, key_ly = ls.y, key_rx = rs.x, key_ry = rs.y;
}

// Controller buttons (and the triggers as buttons) -> Switch buttons through g_bind_pad; the sticks stay the sticks.
static void recompute_pad(void) {
    uint32_t host = test_pad;
    if (pad && !host_test) {
        for (int i = 0; i < SDL_GAMEPAD_BUTTON_COUNT; i++)
            if (SDL_GetGamepadButton(pad, (SDL_GamepadButton)i)) host |= 1u << i;
        if (SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_LEFT_TRIGGER) > 16000) host |= 1u << PADB_LTRIGGER;
        if (SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_RIGHT_TRIGGER) > 16000) host |= 1u << PADB_RTRIGGER;
    }
    uint64_t b = 0;
    for (int i = 0; i < BIND_PAD_COUNT; i++)
        if (g_bind_pad[i] >= 0 && g_bind_pad[i] < PADB_HOST_COUNT && (host >> g_bind_pad[i] & 1)) b |= 1ull << i;
    pad_buttons = b;
    dsu_flick_poll();  // (before the early return: a DSU server works with no controller plugged in)
    if (!pad || host_test) { pad_lx = test_lx, pad_ly = test_ly, pad_rx = pad_ry = 0; return; }
    int32_t lx = SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_LEFTX);
    int32_t ly = -(int32_t)SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_LEFTY);
    int32_t rx = SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_RIGHTX);
    int32_t ry = -(int32_t)SDL_GetGamepadAxis(pad, SDL_GAMEPAD_AXIS_RIGHTY);
    // "Stick deadzone" / "Calibrate sticks" (#25, runtime/stick.h): the resting centre first, then each stick's radial
    // deadzone and its own outer range
    StickCfg lc = {g_settings.lstick_deadzone, g_settings.stick_outer_range, g_settings.stick_center[0],
                   g_settings.stick_center[1]};
    StickCfg rc = {g_settings.rstick_deadzone, g_settings.stick_outer_range, g_settings.stick_center[2],
                   g_settings.stick_center[3]};
    stick_apply(&lx, &ly, lc);
    stick_apply(&rx, &ry, rc);
    pad_lx = lx, pad_ly = ly, pad_rx = rx, pad_ry = ry;
    gyro_poll();  // (SKY-64) a swing becomes a right-stick flick, read in fill_state
}

// Motion controls (SKY-64, runtime/motion.h): the pad's gyro read in recompute_pad; a swing becomes a short right-stick
// flick, the same output the mouse's flick gives the game. UI thread writes, game thread reads (fill_state).
static struct { bool sensor; } gyro;
// The pad's gyro bias (runtime/hle/gyro_bias.h): "Calibrate motion" seeds it, stillness keeps it right afterwards (a
// bias drifts with temperature, and a pad with no calibration report starts anywhere). UI thread, like the read below.
static GyroBias gyro_bias_state;
static float gyro_bias_seeded[3];
static bool gyro_bias_have_seed;
static uint64_t gyro_bias_t;
// Seeds from "Calibrate motion" when that setting changed (the Controls tab writes it, then settings_save), then applies
// the tracked bias. track = false for the SixAxis read: the gyro poll below owns the tracking for both.
static void gyro_debias(const float in[3], bool track, const float accel_g[3], float out[3]) {
    if (!gyro_bias_have_seed || memcmp(gyro_bias_seeded, g_settings.motion_bias, sizeof gyro_bias_seeded)) {
        memcpy(gyro_bias_seeded, g_settings.motion_bias, sizeof gyro_bias_seeded);
        gyro_bias_seed(&gyro_bias_state, g_settings.motion_bias);
        gyro_bias_have_seed = true, gyro_bias_t = 0;
    }
    if (track) {
        const uint64_t now = SDL_GetTicksNS();
        const float dt = gyro_bias_t && now > gyro_bias_t ? (float)((double)(now - gyro_bias_t) * 1e-9) : 0.0f;
        gyro_bias_t = now;
        gyro_bias_update(&gyro_bias_state, in, accel_g, dt);
    }
    gyro_bias_apply(&gyro_bias_state, in, out);
}
static _Atomic uint64_t gyro_flick_until;
static _Atomic int32_t gyro_fx, gyro_fy;
static void gyro_poll(void) {
    bool want = g_settings.motion_controls && pad && SDL_GamepadHasSensor(pad, SDL_SENSOR_GYRO);
    if (want != gyro.sensor) {
        if (pad) SDL_SetGamepadSensorEnabled(pad, SDL_SENSOR_GYRO, want);
        gyro.sensor = want;
        if (!want) atomic_store(&gyro_flick_until, 0);
    }
    if (!want) return;
    float g[3];
    if (!SDL_GetGamepadSensorData(pad, SDL_SENSOR_GYRO, g, 3)) return;
    float a_g[3];
    bool have_a = false;
    if (SDL_GamepadHasSensor(pad, SDL_SENSOR_ACCEL)) {  // (g: stillness also needs the pad to feel 1 g)
        float a[3];
        if (SDL_GetGamepadSensorData(pad, SDL_SENSOR_ACCEL, a, 3)) {
            for (int i = 0; i < 3; i++) a_g[i] = a[i] / SDL_STANDARD_GRAVITY;
            have_a = true;
        }
    }
    float debiased[3];
    gyro_debias(g, true, have_a ? a_g : NULL, debiased);
    const double rad2deg = 57.29577951308232;
    double pitch = debiased[0] * rad2deg;
    double yaw = debiased[1] * rad2deg;
    int dir = motion_swing_dir(pitch, yaw, 150.0 * g_settings.motion_sens / 100.0);
    if (!dir) return;
    int32_t fx, fy;
    motion_dir_vec(dir, &fx, &fy);
    atomic_store(&gyro_fx, fx);
    atomic_store(&gyro_fy, fy);
    atomic_store(&gyro_flick_until, SDL_GetTicks() + MS_FLICK_MS);
}

// DSU (runtime/dsu.c, issue #48): a DSU server's gyro makes the same flick as the pad's own gyro. The pad's gyro wins when
// it is in use; Motion controls must be on (the flick is read only then).
static void dsu_flick_poll(void) {
    const uint64_t now = SDL_GetTicks();
    dsu_poll(now);
    bridge_poll(now);  // (SKY-93: the localhost guest-memory bridge, off by default; same thread, never blocks)
    if (gyro.sensor || !g_settings.motion_controls) return;
    double pitch, yaw;
    if (!dsu_motion(&pitch, &yaw, now)) return;
    int dir = motion_swing_dir(pitch, yaw, 150.0 * g_settings.motion_sens / 100.0);
    if (!dir) return;
    int32_t fx, fy;
    motion_dir_vec(dir, &fx, &fy);
    atomic_store(&gyro_fx, fx);
    atomic_store(&gyro_fy, fy);
    atomic_store(&gyro_flick_until, now + MS_FLICK_MS);
}

// "Calibrate motion": the gyro's resting values, averaged over ~0.25 s of samples (SDL's rad/s, the unit the bias is
// stored in). False: no pad with a gyro, or it returned nothing.
bool input_capture_motion_bias(float out[3]) {
    if (!pad || !SDL_GamepadHasSensor(pad, SDL_SENSOR_GYRO)) return false;
    SDL_SetGamepadSensorEnabled(pad, SDL_SENSOR_GYRO, true);
    enum { N = 32 };
    float s[N * 3];
    int n = 0;
    for (int i = 0; i < N; i++) {
        if (SDL_GetGamepadSensorData(pad, SDL_SENSOR_GYRO, s + n * 3, 3)) n++;
        SDL_Delay(8);
    }
    if (!n) return false;
    motion_bias(s, n, out);
    return true;
}

// Live stick positions for the calibration preview: the raw axes and what the deadzone makes of them, read now (the
// menu can hold the game's own poll). False: no controller connected.
bool input_raw_sticks(int32_t raw[4], int32_t out[4]) {
    // LARECOMP_TEST_STICKS=<lx>,<ly>,<rx>,<ry> (test): these raw values (game sign: up = +y) instead of a controller
    static const char *test = (const char *)-1;
    if (test == (const char *)-1) test = getenv("LARECOMP_TEST_STICKS");
    SDL_Gamepad *g = pad;
    if (!g && !test) {  // the start screen: no game input yet, but the launcher opened every controller
        int n = 0;
        SDL_JoystickID *ids = SDL_GetGamepads(&n);
        for (int i = 0; ids && i < n && !g; i++) g = SDL_GetGamepadFromID(ids[i]);
        SDL_free(ids);
    }
    if (!g && !test) {
        for (int i = 0; i < 4; i++) raw[i] = out[i] = 0;
        return false;
    }
    if (test) {
        long v[4] = {0};
        sscanf(test, "%ld,%ld,%ld,%ld", &v[0], &v[1], &v[2], &v[3]);
        for (int i = 0; i < 4; i++) raw[i] = out[i] = (int32_t)(v[i] < -32768 ? -32768 : v[i] > 32767 ? 32767 : v[i]);
    } else {
        raw[0] = out[0] = SDL_GetGamepadAxis(g, SDL_GAMEPAD_AXIS_LEFTX);
        raw[1] = out[1] = -(int32_t)SDL_GetGamepadAxis(g, SDL_GAMEPAD_AXIS_LEFTY);
        raw[2] = out[2] = SDL_GetGamepadAxis(g, SDL_GAMEPAD_AXIS_RIGHTX);
        raw[3] = out[3] = -(int32_t)SDL_GetGamepadAxis(g, SDL_GAMEPAD_AXIS_RIGHTY);
    }
    stick_apply(&out[0], &out[1], (StickCfg){g_settings.lstick_deadzone, g_settings.stick_outer_range,
                                             g_settings.stick_center[0], g_settings.stick_center[1]});
    stick_apply(&out[2], &out[3], (StickCfg){g_settings.rstick_deadzone, g_settings.stick_outer_range,
                                             g_settings.stick_center[2], g_settings.stick_center[3]});
    return true;
}

// "Calibrate sticks": the pad's resting values as the game takes them (up = +y). 0: no controller; 2: a stick is held
// too far from rest to call it a centre (the menu asks for it to be released).
int input_capture_stick_center(int32_t out[4]) {
    int32_t raw[4], filtered[4];
    if (!input_raw_sticks(raw, filtered)) return 0;
    if (!stick_can_capture(raw[0], raw[1]) || !stick_can_capture(raw[2], raw[3])) return 2;
    memcpy(out, raw, sizeof raw);
    return 1;
}

// Every press reaches the game, however short. recompute_pad reads the pad as it is now, so a quick tap whose press
// and release SDL hands over together (a Bluetooth pad's reports often come batched), or that fell between two of the
// game's polls, never showed: the game's menus took a second press now and then. A press the game hasn't polled yet
// that is released is still given to the game's next polls (fill_state). UI thread: note_press; game thread: the rest.
static _Atomic uint64_t press_unseen;  // pressed (events), not yet in a state the game polled
static _Atomic uint64_t tap_buttons;   // released while unseen: the game's next poll gets them
static uint64_t pad_bits(int host) {   // the game buttons bound to host button `host` (SDL button / PADB_*TRIGGER)
    uint64_t b = 0;
    for (int i = 0; i < BIND_PAD_COUNT; i++)
        if (g_bind_pad[i] == host) b |= 1ull << i;
    return b;
}
static void note_press(uint64_t down, uint64_t up) {
    if (down) press_unseen |= down;
    if (up) {
        uint64_t u = atomic_fetch_and(&press_unseen, ~up) & up;
        if (u) tap_buttons |= u;
    }
}

// Forget held keys (the menu took focus); the gamepad is re-read on its next event.
void input_reset(void) {
    press_unseen = 0, tap_buttons = 0;
    rumble_clear();
    memset(keys_down, 0, sizeof keys_down);
    recompute_keyboard();
    mouse_clear();
}

volatile int g_debug_frame_request;  // F9: dump the next frame's passes (build/pass_*.png) + draw log

// Events a test pushes (LARECOMP_HOST_INPUT type: / sdlkey: / sdlpad: / mouse:) carry this device id: they go the whole way, menu first.
#define TEST_DEVICE 0x7E57u
static bool test_event(const SDL_Event *e) {
    switch (e->type) {
    case SDL_EVENT_KEY_DOWN: case SDL_EVENT_KEY_UP: return e->key.which == TEST_DEVICE;
    case SDL_EVENT_TEXT_INPUT: return e->text.windowID == TEST_DEVICE;
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN: case SDL_EVENT_GAMEPAD_BUTTON_UP: return e->gbutton.which == TEST_DEVICE;
    case SDL_EVENT_MOUSE_MOTION: return e->motion.which == TEST_DEVICE;
    case SDL_EVENT_MOUSE_BUTTON_DOWN: case SDL_EVENT_MOUSE_BUTTON_UP: return e->button.which == TEST_DEVICE;
    default: return false;
    }
}

// Scripted test runs (scripted_run, above) ignore the user's keyboard, mouse and controllers.
bool input_user_blocked(const SDL_Event *e) {
    if (!scripted_run()) return false;
    if (test_event(e)) return false;  // (LARECOMP_HOST_INPUT type: / sdlkey: / sdlpad: - the test's own presses)
    switch (e->type) {
    case SDL_EVENT_KEY_DOWN: case SDL_EVENT_KEY_UP: case SDL_EVENT_TEXT_INPUT: case SDL_EVENT_TEXT_EDITING:
    case SDL_EVENT_MOUSE_MOTION: case SDL_EVENT_MOUSE_BUTTON_DOWN: case SDL_EVENT_MOUSE_BUTTON_UP:
    case SDL_EVENT_MOUSE_WHEEL:
    case SDL_EVENT_GAMEPAD_ADDED: case SDL_EVENT_GAMEPAD_AXIS_MOTION: case SDL_EVENT_GAMEPAD_BUTTON_DOWN:
    case SDL_EVENT_GAMEPAD_BUTTON_UP: case SDL_EVENT_JOYSTICK_ADDED: case SDL_EVENT_JOYSTICK_AXIS_MOTION:
    case SDL_EVENT_JOYSTICK_BUTTON_DOWN: case SDL_EVENT_JOYSTICK_BUTTON_UP:
        return true;
    default:
        return false;
    }
}

// The last input device, for the prompts (texpatch.c, the overlays): a key, a mouse button or the wheel, or a few points
// of mouse motion (counted as the cursor counts them), makes it the keyboard / mouse; a controller button or a stick past
// the cursor's deadzone makes it the controller again. It starts as the controller: the game's own look.
static _Atomic bool kbm_last;
bool input_kbm_last(void) { return kbm_last; }
bool input_mouse_aim(void) { return mouse_btns.aim; }  // (the ZL glyph follows it: Mouse 4 holds ZL while aiming)
static void note_last_device(const SDL_Event *e) {
    static float nudge;  // (points the mouse moved since the last controller input)
    switch (e->type) {
    case SDL_EVENT_KEY_DOWN: if (!e->key.repeat) kbm_last = true; break;
    case SDL_EVENT_MOUSE_BUTTON_DOWN: case SDL_EVENT_MOUSE_WHEEL: kbm_last = true; break;
    case SDL_EVENT_MOUSE_MOTION:
        if ((nudge += fabsf(e->motion.xrel) + fabsf(e->motion.yrel)) > 6) kbm_last = true, nudge = 0;
        break;
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN: kbm_last = false, nudge = 0; break;
    case SDL_EVENT_GAMEPAD_AXIS_MOTION: if (abs(e->gaxis.value) > 12000) kbm_last = false, nudge = 0; break;
    default: break;
    }
}

// The mouse cursor during play: hidden as soon as a controller (a button, a stick or trigger past a small deadzone) or
// a key is used, shown again only when the mouse moves (a few points, so a bumped desk doesn't count), clicks or
// scrolls. Every window mode and platform: SDL hides it over our window only. Main thread (the event loops: the
// game's ui_run and the start screen).
static bool cursor_hidden;  // (the start screen keeps ImGui's backend from showing it again meanwhile)
bool input_cursor_hidden(void) { return cursor_hidden; }
void input_cursor_event(const SDL_Event *e) {
    static float moved;  // (points the mouse moved since the cursor was hidden)
    bool hide = false, show = false;
    note_last_device(e);
    switch (e->type) {
    case SDL_EVENT_KEY_DOWN:  // (a modifier alone - Cmd / Alt for switching apps - isn't play)
        hide = !e->key.repeat && !(e->key.scancode >= SDL_SCANCODE_LCTRL && e->key.scancode <= SDL_SCANCODE_RGUI);
        break;
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN: hide = true; break;
    case SDL_EVENT_GAMEPAD_AXIS_MOTION: hide = abs(e->gaxis.value) > 12000; break;  // (stick drift stays below)
    case SDL_EVENT_MOUSE_MOTION:
        moved += fabsf(e->motion.xrel) + fabsf(e->motion.yrel);
        show = moved > 6;
        break;
    case SDL_EVENT_MOUSE_BUTTON_DOWN: case SDL_EVENT_MOUSE_WHEEL: show = true; break;
    default: break;
    }
    if (input_mouse_captured()) show = false;  // the mouse is the sword, not a pointer
    if (hide && !cursor_hidden) {
        SDL_HideCursor();
        cursor_hidden = true, moved = 0;
        LOG("[cursor] hidden (%s): SDL cursor visible=%d\n", e->type == SDL_EVENT_KEY_DOWN ? "key" : "controller",
            SDL_CursorVisible());
    } else if (show && cursor_hidden) {
        SDL_ShowCursor();
        cursor_hidden = false;
        LOG("[cursor] shown (mouse %s): SDL cursor visible=%d\n",
            e->type == SDL_EVENT_MOUSE_MOTION ? "moved" : e->type == SDL_EVENT_MOUSE_WHEEL ? "wheel" : "button",
            SDL_CursorVisible());
    }
}

// The overlay menu / name entry just opened: show the cursor at once. During play it is hidden (the mouse is the
// sword), and input_cursor_event only brings it back on the next mouse motion, so the first click in the menu had
// nothing on screen to aim by. Main thread, like input_cursor_event.
void input_cursor_show(void) {
    if (!cursor_hidden) return;
    SDL_ShowCursor();
    cursor_hidden = false;
    LOG("[cursor] shown (menu)\n");
}

// "Allow background inputs" (Controls tab, off by default): controllers keep working while the window isn't in front.
// SDL drops controller events without keyboard focus unless this hint is set; it reads the hint live. (On macOS the
// hint makes the system ask for Input Monitoring - reading HID input for a background app - so it was taken out as a
// default there; the player opts in here.)
SDL_JoystickID input_active_pad(void) { return pad ? SDL_GetGamepadID(pad) : 0; }
// The pad the game reads is a Mayflash DolphinBar in Game Controller mode (named by dolphinbar_map.h): a Wii Remote with
// no gyro for SDL, whose IR pointer is the right stick (Controls tab wording)
bool input_pad_is_dolphinbar(void) {
    const char *n = pad ? SDL_GetGamepadName(pad) : NULL;
    return n && strstr(n, "DolphinBar");
}
bool input_pad_has_gyro(void) { return pad && SDL_GamepadHasSensor(pad, SDL_SENSOR_GYRO); }  // (Controls tab: Motion controls)
void input_apply_background(void) {
    SDL_SetHint(SDL_HINT_JOYSTICK_ALLOW_BACKGROUND_EVENTS, g_settings.bg_input ? "1" : "0");
}

// A controller SDL has no mapping for (on macOS e.g. a generic Bluetooth HID pad, such as a phone app posing as one)
// is only a joystick to SDL, and the game reads gamepads only. gamecontrollerdb.txt in the data root holds the
// player's own mappings, in SDL's format (lines for other platforms are skipped, so SDL_GameControllerDB's file works
// as is). Called right after SDL_Init: a pad already connected becomes a gamepad then (SDL sends GAMEPAD_ADDED).
void input_load_user_mappings(void) {
    // The Mayflash DolphinBar in Game Controller mode, which SDL has no built-in entry for (dolphinbar_map.h, SKY-65):
    // first, so a line of the player's own file for the same pad wins.
    // (only this platform's line: a GUID carries the platform's bus / version bytes, and SDL's own loader skips the others)
    const char *platform = SDL_GetPlatform();
    for (size_t i = 0; i < sizeof k_dolphinbar_mappings / sizeof *k_dolphinbar_mappings; i++) {
        const char *tag = strstr(k_dolphinbar_mappings[i], "platform:");
        if (!tag || !platform || strncmp(tag + 9, platform, strlen(platform))) continue;
        if (SDL_AddGamepadMapping(k_dolphinbar_mappings[i]) < 0) LOG("[input] DolphinBar mapping: %s\n", SDL_GetError());
    }
    if (!SDL_GetPathInfo("gamecontrollerdb.txt", NULL)) return;
    int n = SDL_AddGamepadMappingsFromFile("gamecontrollerdb.txt");
    if (n < 0) LOG("[input] gamecontrollerdb.txt: %s\n", SDL_GetError());
    else LOG("[input] gamecontrollerdb.txt: %d controller mapping(s) added\n", n);
}

// Controller family for the button prompts (runtime/nvn/texpatch.c) and our menus' layout: 0 Nintendo / none, 1 Xbox
// (and every other pad SDL labels like one: generic / third-party pads with A on the bottom), 2 PlayStation.
// LARECOMP_PAD_TYPE=xbox|playstation|nintendo pretends one is attached (tests).
// By SDL's own face-button labels for the type: the bottom button reads B on Nintendo pads, A on Xbox-style ones,
// Cross on PlayStation ones.
int input_family_of_type(int type) {
    switch (SDL_GetGamepadButtonLabelForType((SDL_GamepadType)type, SDL_GAMEPAD_BUTTON_SOUTH)) {
    case SDL_GAMEPAD_BUTTON_LABEL_B: return 0;
    case SDL_GAMEPAD_BUTTON_LABEL_CROSS: return 2;
    default: return 1;
    }
}
static _Atomic int pad_family;
static void note_family(void) {
    int f = pad ? input_family_of_type(SDL_GetGamepadType(pad)) : 0;
    if (f != pad_family) LOG("[input] button prompts: %s controller\n", f == 1 ? "Xbox" : f == 2 ? "PlayStation" : "Nintendo");
    pad_family = f;
}
int input_pad_family(void) {
    static int env = -2;
    if (env == -2) {
        const char *e = getenv("LARECOMP_PAD_TYPE");
        env = !e ? -1 : !strcmp(e, "xbox") ? 1 : !strcmp(e, "playstation") || !strcmp(e, "ps") ? 2 : 0;
    }
    return env >= 0 ? env : pad_family;
}

// The game buttons held right now (the cheats' moonjump chord), from the last input poll.
uint64_t input_buttons(void) { return atomic_load(&key_buttons) | atomic_load(&pad_buttons); }

// Our menus' face buttons: the family whose button names they show, and (Confirm button = Controller convention, #172)
// whose layout they use - Nintendo (0): the right button confirms, the bottom one goes back; Xbox / PlayStation
// (1 / 2): the bottom one confirms, the right one goes back (runtime/ui/pad_nav.mm). "Button icons"
// forced to a style wins (icons and menus agree); Auto: the controller `which` that pressed (0, or not a connected
// gamepad - a test's pushed press: the game's controller / the first connected one, else Nintendo).
int input_menu_family(SDL_JoystickID which) {
    switch (g_settings.prompts) {
    case PROMPTS_NINTENDO: return 0;
    case PROMPTS_XBOX: return 1;
    case PROMPTS_PLAYSTATION: return 2;
    default: break;
    }
    if (getenv("LARECOMP_PAD_TYPE")) return input_pad_family();
    if (which && SDL_IsGamepad(which)) return input_family_of_type(SDL_GetGamepadTypeForID(which));
    return bind_label_family();
}

// The game reads one controller: the one the player is using (#455: a two-port adapter is two gamepads, and the
// working controller may be in port 2). Every connected gamepad is open, so its events arrive; a button press on
// another one makes it the game's, and so does a stick or trigger pushed well past drift while the game's own is at
// rest (a noisy idle stick can't take it from a player who's playing). The light and rumble go with it.
static bool pad_at_rest(void) {
    int32_t lx = pad_lx, ly = pad_ly, rx = pad_rx, ry = pad_ry;
    return !pad_buttons && abs(lx) < 8000 && abs(ly) < 8000 && abs(rx) < 8000 && abs(ry) < 8000;
}
// SixAxis sensor state (gyro aiming for bow, slingshot, beetle, etc.): written by SDL_EVENT_GAMEPAD_SENSOR_UPDATE on
// the main thread, read by nn::hid::GetSixAxisSensorState(s) on the game's.
static pthread_mutex_t sixaxis_lock = PTHREAD_MUTEX_INITIALIZER;
static struct { bool on; float acc[3], vel[3], angle[3], q[4]; uint64_t t; } sixaxis = {.q = {0, 0, 0, 1}};

static void sixaxis_reset(bool on) {
    pthread_mutex_lock(&sixaxis_lock);
    memset(&sixaxis, 0, sizeof sixaxis);
    sixaxis.q[3] = 1;
    sixaxis.on = on;
    pthread_mutex_unlock(&sixaxis_lock);
}

static const SixAxisMap *sixaxis_axes(void) {
    static SixAxisMap m;
    static bool done;
    if (!done) {
        done = true;
        const char *e = getenv("LARECOMP_GYRO_MAP");
        if (!e || !sixaxis_parse_map(e, &m)) {
            if (e) LOG("[input] LARECOMP_GYRO_MAP=%s: not like \"x,-z,y\", ignored\n", e);
            sixaxis_parse_map("x,-z,y", &m);
        }
    }
    return &m;
}

static void sixaxis_sample(const SDL_GamepadSensorEvent *s) {
    float raw[3] = {s->data[0], s->data[1], s->data[2]};
    if (s->sensor == SDL_SENSOR_GYRO) gyro_debias(raw, false, NULL, raw);  // (the gyro poll tracks the bias)
    float v[3];
    sixaxis_map(sixaxis_axes(), raw, v);
    bool menu = menu_input_captured() || !g_settings.gyro_aim;
    uint64_t t = s->sensor_timestamp ? s->sensor_timestamp : s->timestamp;
    pthread_mutex_lock(&sixaxis_lock);
    if (s->sensor == SDL_SENSOR_ACCEL) {
        for (int i = 0; i < 3; i++) sixaxis.acc[i] = -v[i] / SDL_STANDARD_GRAVITY;
    } else if (s->sensor == SDL_SENSOR_GYRO) {
        float dt = sixaxis.t && t > sixaxis.t ? (float)((double)(t - sixaxis.t) * 1e-9) : 0;
        if (dt > 0.1f) dt = 0;
        sixaxis.t = t;
        for (int i = 0; i < 3; i++) sixaxis.vel[i] = menu ? 0 : v[i] / (2 * (float)M_PI) * g_settings.gyro_sens;
        for (int i = 0; i < 3; i++) sixaxis.angle[i] += sixaxis.vel[i] * dt;
        sixaxis_integrate(sixaxis.q, sixaxis.vel, dt);
    }
    pthread_mutex_unlock(&sixaxis_lock);
}

static void pad_enable_sixaxis(SDL_Gamepad *g) {
    bool has_gyro = g && SDL_GamepadHasSensor(g, SDL_SENSOR_GYRO) && SDL_SetGamepadSensorEnabled(g, SDL_SENSOR_GYRO, true);
    if (has_gyro && SDL_GamepadHasSensor(g, SDL_SENSOR_ACCEL)) SDL_SetGamepadSensorEnabled(g, SDL_SENSOR_ACCEL, true);
    sixaxis_reset(has_gyro);
}

static void use_pad(SDL_JoystickID id, const char *why) {
    SDL_Gamepad *g = SDL_GetGamepadFromID(id);
    if (!g || g == pad) return;
    if (pad) {
        led_restore("controller changed");
        hd_rumble_detach(pad);
        SDL_RumbleGamepad(pad, 0, 0, 0);
        rumble_last_lo = rumble_last_hi = 0, rumble_warned = false;  // (the next poll starts it on the new one)
    }
    pad = g;
    hd_rumble_attach(pad);
    LOG("[input] gamepad: %s%s\n", SDL_GetGamepadName(pad), why);
    pad_enable_sixaxis(pad);
    note_family();
    recompute_pad();
}
static void open_pad(SDL_JoystickID id) {
    if (!SDL_GetGamepadFromID(id)) SDL_OpenGamepad(id);
    if (!pad) use_pad(id, "");
}

void input_handle_event(const SDL_Event *e) {
    static bool scanned;  // pads present at startup: their ADDED event may have gone to the start screen's loop
    if (!scanned) {
        scanned = true;
        int n = 0;
        SDL_JoystickID *ids = SDL_GetGamepads(&n);
        for (int i = 0; ids && i < n; i++) open_pad(ids[i]);
        SDL_free(ids);
    }
    switch (e->type) {
    case SDL_EVENT_KEY_DOWN: case SDL_EVENT_KEY_UP: {
        if (e->type == SDL_EVENT_KEY_DOWN && e->key.scancode == SDL_SCANCODE_F9 && !e->key.repeat) g_debug_frame_request = 1;
        if (e->key.scancode < SDL_SCANCODE_COUNT) keys_down[e->key.scancode] = e->type == SDL_EVENT_KEY_DOWN;
        if (e->type == SDL_EVENT_KEY_DOWN && !e->key.repeat && g_bind_key[BIND_POINT] &&
            e->key.scancode == g_bind_key[BIND_POINT] && !menu_input_captured())
            atomic_fetch_add(&point_presses, 1);
        uint64_t before = key_buttons;
        recompute_keyboard();
        uint64_t now = key_buttons;
        note_press(now & ~before, before & ~now);
        break;
    }
    case SDL_EVENT_MOUSE_MOTION:
        pthread_mutex_lock(&mouse_lock);
        mouse_sword_motion(&mouse, e->motion.xrel, e->motion.yrel, SDL_GetTicks());
        pthread_mutex_unlock(&mouse_lock);
        break;
    case SDL_EVENT_MOUSE_BUTTON_DOWN: case SDL_EVENT_MOUSE_BUTTON_UP: {
        bool d = e->button.down;
        pthread_mutex_lock(&mouse_lock);
        switch (e->button.button) {
            case SDL_BUTTON_LEFT: mouse_btns.lmb = d; mouse_lmb_latch |= d;
                                  if (d) mouse_sword_press(&mouse, SDL_GetTicks()); break;
        case SDL_BUTTON_MIDDLE: mouse_btns.mmb = d; mouse_mmb_latch |= d; break;
        case SDL_BUTTON_RIGHT: mouse_btns.rmb = d; break;
        case SDL_BUTTON_X1: mouse_btns.aim = d; break;
        }
        pthread_mutex_unlock(&mouse_lock);
        break;
    }
    case SDL_EVENT_WINDOW_FOCUS_LOST:  // (a button released elsewhere would stay held)
        if (getenv("LARECOMP_INPUT")) LOG("[mouse] window focus lost\n");
        mouse_clear();
        break;
    case SDL_EVENT_GAMEPAD_ADDED:
        open_pad(e->gdevice.which);
        break;
    case SDL_EVENT_GAMEPAD_SENSOR_UPDATE:
        if (pad && e->gsensor.which == SDL_GetGamepadID(pad)) sixaxis_sample(&e->gsensor);
        break;
    case SDL_EVENT_GAMEPAD_REMOVED: {
        SDL_Gamepad *g = SDL_GetGamepadFromID(e->gdevice.which);
        if (g && g == pad) {
            hd_rumble_detach(pad);
            SDL_RumbleGamepad(pad, 0, 0, 0);
            pad = NULL;
            sixaxis_reset(false);
            led_forget();  // (gone: it shows its own colour when it comes back)
            rumble_clear(); rumble_last_lo = rumble_last_hi = 0; rumble_warned = false;
        }
        if (g) SDL_CloseGamepad(g);
        if (!pad) {  // another one still connected takes over
            int n = 0;
            SDL_JoystickID *ids = SDL_GetGamepads(&n);
            for (int i = 0; ids && i < n && !pad; i++)
                if (ids[i] != e->gdevice.which) open_pad(ids[i]);
            SDL_free(ids);
            note_family();
        }
        recompute_pad();
        break;
    }
    case SDL_EVENT_GAMEPAD_BUTTON_DOWN: case SDL_EVENT_GAMEPAD_BUTTON_UP:
        if (e->gbutton.down && e->gbutton.which != TEST_DEVICE && !host_test) use_pad(e->gbutton.which, " (switched)");
        if (pad && e->gbutton.which != TEST_DEVICE && e->gbutton.which != SDL_GetGamepadID(pad)) break;  // (another pad)
        if (!host_test || e->gbutton.which == TEST_DEVICE) {  // (the press as the event has it, before reading the pad)
            uint64_t b = pad_bits(e->gbutton.button);
            note_press(e->gbutton.down ? b : 0, e->gbutton.down ? 0 : b);
        }
        recompute_pad();
        break;
    case SDL_EVENT_GAMEPAD_AXIS_MOTION:
        if (!host_test && abs(e->gaxis.value) > 24000 && pad_at_rest()) use_pad(e->gaxis.which, " (switched)");
        if (pad && e->gaxis.which != SDL_GetGamepadID(pad)) break;  // (another pad's stick: not the game's)
        if ((e->gaxis.axis == SDL_GAMEPAD_AXIS_LEFT_TRIGGER || e->gaxis.axis == SDL_GAMEPAD_AXIS_RIGHT_TRIGGER) &&
            !host_test) {  // (the triggers as buttons: past half way)
            static bool trig[2];
            int t = e->gaxis.axis == SDL_GAMEPAD_AXIS_RIGHT_TRIGGER;
            bool on = e->gaxis.value > 16000;
            if (on != trig[t]) {
                uint64_t b = pad_bits(PADB_LTRIGGER + t);
                note_press(on ? b : 0, on ? 0 : b);
                trig[t] = on;
            }
        }
        recompute_pad();
        break;
    }
}

// Scripted input for testing: LARECOMP_INPUT="frame:BUTTON:frames,..." (BUTTON = A,B,X,Y,L,R,ZL,ZR,PLUS,
// MINUS,LEFT,UP,RIGHT,DOWN, or STICK_UP/DOWN/LEFT/RIGHT, RSTICK_UP/DOWN/LEFT/RIGHT, STICK_<degrees>: full tilt at
// that angle, 0 = right, 90 = up).
static _Atomic uint64_t script_buttons;
static _Atomic int32_t script_lx, script_ly, script_rx, script_ry;
static _Atomic float script_mx, script_my;  // per-frame mouse motion fed to native mouse look in scripted runs
static pthread_mutex_t look_lock = PTHREAD_MUTEX_INITIALIZER;
static float look_yaw, look_pitch;  // mouse yaw / pitch (rad) waiting for the camera hook
static void mouse_look_add(float dyaw, float dpitch) {
    pthread_mutex_lock(&look_lock);
    look_yaw += dyaw, look_pitch += dpitch;
    pthread_mutex_unlock(&look_lock);
}
static _Atomic uint64_t look_hook_frame;  // the presented frame the camera hook last ran in (hooks.c)
void mouse_look_hook_ran(void) {
    extern uint64_t renderer_present_count(void);
    atomic_store(&look_hook_frame, renderer_present_count());
}
void mouse_look_take(float *dyaw, float *dpitch) {  // read and clear in one step
    pthread_mutex_lock(&look_lock);
    *dyaw = look_yaw, *dpitch = look_pitch;
    look_yaw = look_pitch = 0;
    pthread_mutex_unlock(&look_lock);
}

// Tests of the bindings, through them like a real player:
// LARECOMP_HOST_INPUT="frame:key:<SDL key name>:frames,frame:pad:<button>:frames,..." holds a host key / controller
//   button (names as in skywardrecomp.ini's bind_* lines: "Z", "Keypad 0", "south", "ltrigger"...);
//   "frame:lstick:<x>/<y>:frames" holds the controller's left stick there (raw SDL units, y up: a drifting stick).
// "frame:type:<text>" types <text> as real key events (down, text, up per character), through the overlay menu / name
//   entry first like a player's typing; "{Escape}" (any SDL key name) presses that key. No ',' or ':' in <text>.
// "frame:sdlpad:<button>:frames" / "frame:sdlkey:<key>:frames" hold a controller button / key as real events (down
//   at frame, up `frames` later): they reach menus and the on-screen keyboard first, as a player's would.
// "frame:mouse:<dx>/<dy>" moves the mouse by that many points, "frame:mouse:click" clicks it (real events).
// "frame:shot:<name>" saves the window (game + menus) to build/<name>.png.
// "frame:resize:<W>x<H>" resizes the window to W x H points (menu_apply_window_requests: the main thread).
// LARECOMP_BIND_TEST="frame:pad|key:<input>:<host>,..." starts a rebind capture of <input> (bind_* name: a, zl,
//   ls_up...) at that frame (the Controls tab shows it waiting) and presses <host> 90 frames later ("esc" cancels,
//   "wait" lets it time out); "frame:reset:pad|key" resets to the defaults.
static void push_key(SDL_Scancode sc, SDL_Keymod mod, bool down) {
    SDL_Event e;
    memset(&e, 0, sizeof e);
    e.type = down ? SDL_EVENT_KEY_DOWN : SDL_EVENT_KEY_UP;
    e.key.which = TEST_DEVICE, e.key.scancode = sc, e.key.mod = mod, e.key.down = down;
    e.key.key = SDL_GetKeyFromScancode(sc, mod, false);
    SDL_PushEvent(&e);
}
uint32_t g_window_resize_request;  // (W << 16 | H: menu_apply_window_requests applies it)
static void test_push(uint64_t frame, unsigned long start, unsigned long len, const char *dev, const char *arg) {
    SDL_Event e;
    memset(&e, 0, sizeof e);
    if (!strcmp(dev, "resize")) {
        unsigned w = 0, h = 0;
        if (frame == start && sscanf(arg, "%ux%u", &w, &h) == 2 && w && h && w < 65536 && h < 65536) {
            LOG("[input] test: window to %ux%u\n", w, h);
            __atomic_store_n(&g_window_resize_request, w << 16 | h, __ATOMIC_RELAXED);
        }
        return;
    }
    if (!strcmp(dev, "shot")) {
        if (frame == start) snprintf(g_window_shot_request, sizeof g_window_shot_request, "build/%s.png", arg);
        return;
    }
    if (!strcmp(dev, "mouse")) {
        if (frame != start) return;
        float mx, my, dx = 0, dy = 0;
        SDL_GetMouseState(&mx, &my);
        if (!strcmp(arg, "click")) {
            e.type = SDL_EVENT_MOUSE_BUTTON_DOWN;
            e.button.which = TEST_DEVICE, e.button.button = SDL_BUTTON_LEFT, e.button.down = true, e.button.clicks = 1;
            e.button.x = mx, e.button.y = my;
            SDL_PushEvent(&e);
            e.type = SDL_EVENT_MOUSE_BUTTON_UP, e.button.down = false;
        } else {
            sscanf(arg, "%f/%f", &dx, &dy);
            e.type = SDL_EVENT_MOUSE_MOTION;
            e.motion.which = TEST_DEVICE, e.motion.x = mx + dx, e.motion.y = my + dy, e.motion.xrel = dx, e.motion.yrel = dy;
        }
        SDL_PushEvent(&e);
        return;
    }
    if (!strcmp(dev, "sdlkey")) {
        if (frame == start || frame == start + len) push_key(SDL_GetScancodeFromName(arg), SDL_KMOD_NONE, frame == start);
        return;
    }
    if (!strcmp(dev, "sdlpad")) {
        int b = bind_pad_from_name(arg);
        if (b < 0 || b >= SDL_GAMEPAD_BUTTON_COUNT || (frame != start && frame != start + len)) return;
        e.type = frame == start ? SDL_EVENT_GAMEPAD_BUTTON_DOWN : SDL_EVENT_GAMEPAD_BUTTON_UP;
        e.gbutton.which = TEST_DEVICE, e.gbutton.button = (Uint8)b, e.gbutton.down = frame == start;
        SDL_PushEvent(&e);
        return;
    }
    if (frame != start) return;
    LOG("[input] test: typing \"%s\"\n", arg);
    static char ascii[128][2];  // (a text event keeps a pointer to its text: these live on)
    for (const char *p = arg; *p; p++) {
        if (*p == '{' && strchr(p, '}')) {  // a named key
            char nm[32];
            size_t n = (size_t)(strchr(p, '}') - p - 1);
            snprintf(nm, sizeof nm, "%.*s", (int)(n < sizeof nm ? n : sizeof nm - 1), p + 1);
            SDL_Scancode sc = SDL_GetScancodeFromName(nm);
            push_key(sc, SDL_KMOD_NONE, true), push_key(sc, SDL_KMOD_NONE, false);
            p += n + 1;
            continue;
        }
        SDL_Keymod mod = SDL_KMOD_NONE;
        SDL_Scancode sc = SDL_GetScancodeFromKey((SDL_Keycode)tolower((unsigned char)*p), &mod);
        if (isupper((unsigned char)*p)) mod |= SDL_KMOD_LSHIFT;
        push_key(sc, mod, true);
        int c = *p & 0x7f;
        ascii[c][0] = (char)c;
        memset(&e, 0, sizeof e);
        e.type = SDL_EVENT_TEXT_INPUT, e.text.windowID = TEST_DEVICE, e.text.text = ascii[c];
        SDL_PushEvent(&e);
        push_key(sc, mod, false);
    }
}

static void host_test_frame(uint64_t frame) {
    static const char *hspec, *bspec;
    static int init;
    if (!init) { init = 1; hspec = getenv("LARECOMP_HOST_INPUT"); bspec = getenv("LARECOMP_BIND_TEST"); host_test = hspec; }
    static char *buf;  // (a copy to cut up; as long as the longest spec: a long scripted run is thousands of steps)
    static size_t cap;
    size_t need = 2048;
    if (hspec && strlen(hspec) + 1 > need) need = strlen(hspec) + 1;
    if (bspec && strlen(bspec) + 1 > need) need = strlen(bspec) + 1;
    if (need > cap) { free(buf); buf = malloc(need); cap = need; }
    if (hspec) {
        uint8_t keys[SDL_SCANCODE_COUNT] = {0};
        uint32_t padm = 0;
        int32_t sx = 0, sy = 0;
        snprintf(buf, cap, "%s", hspec);
        char *save = NULL;
        for (char *tok = strtok_r(buf, ",", &save); tok; tok = strtok_r(NULL, ",", &save)) {
            unsigned long start = 0, len = 10;
            char dev[8] = "", name[400] = "";
            if (sscanf(tok, "%lu:%7[a-z]:%399[^:]:%lu", &start, dev, name, &len) < 3) continue;
            if (!strcmp(dev, "type") || !strcmp(dev, "sdlpad") || !strcmp(dev, "sdlkey") || !strcmp(dev, "shot") ||
                !strcmp(dev, "resize") || !strcmp(dev, "mouse")) {
                test_push(frame, start, len, dev, name);
                continue;
            }
            if (frame < start || frame >= start + len) continue;
            if (!strcmp(dev, "key")) { SDL_Scancode sc = SDL_GetScancodeFromName(name); if (sc) keys[sc] = 1; }
            else if (!strcmp(dev, "lstick")) sscanf(name, "%d/%d", &sx, &sy);
            else { int h = bind_pad_from_name(name); if (h >= 0) padm |= 1u << h; }
        }
        bool kch = memcmp(keys, test_keys, sizeof keys) != 0, pch = padm != test_pad || sx != test_lx || sy != test_ly;
        memcpy(test_keys, keys, sizeof keys);
        test_pad = padm;
        test_lx = sx, test_ly = sy;
        if (kch) recompute_keyboard();
        if (pch) recompute_pad();
    }
    if (bspec) {
        snprintf(buf, cap, "%s", bspec);
        char *save = NULL;
        for (char *tok = strtok_r(buf, ",", &save); tok; tok = strtok_r(NULL, ",", &save)) {
            unsigned long start = 0;
            char dev[8] = "", in[16] = "", host[40] = "";
            if (sscanf(tok, "%lu:%7[a-z]:%15[a-z_]:%39[^:]", &start, dev, in, host) < 3) continue;
            if (!strcmp(dev, "reset")) { if (frame == start) bind_reset(!strcmp(in, "key") ? BIND_DEV_KEY : BIND_DEV_PAD); continue; }
            int d = !strcmp(dev, "key") ? BIND_DEV_KEY : BIND_DEV_PAD;
            if (frame == start) {
                LOG("[input] test: capture %s %s\n", dev, in);
                bind_capture_begin(d, bind_slot_from_name(in));
            }
            if (frame == start + 90 && strcmp(host, "wait")) {
                SDL_Event e;
                memset(&e, 0, sizeof e);
                if (!strcmp(host, "esc") || d == BIND_DEV_KEY) {
                    e.type = SDL_EVENT_KEY_DOWN;
                    e.key.scancode = !strcmp(host, "esc") ? SDL_SCANCODE_ESCAPE : SDL_GetScancodeFromName(host);
                } else {
                    int h = bind_pad_from_name(host);
                    if (h >= PADB_LTRIGGER) {
                        e.type = SDL_EVENT_GAMEPAD_AXIS_MOTION;
                        e.gaxis.axis = h == PADB_LTRIGGER ? SDL_GAMEPAD_AXIS_LEFT_TRIGGER : SDL_GAMEPAD_AXIS_RIGHT_TRIGGER;
                        e.gaxis.value = 32767;
                    } else {
                        e.type = SDL_EVENT_GAMEPAD_BUTTON_DOWN;
                        e.gbutton.button = (Uint8)h;
                    }
                }
                bind_capture_event(&e);
            }
        }
    }
}

static uint64_t g_pad_obj;
volatile int g_inject_plus;  // frames to hold Plus for the game (movie.c: A/B skip the opening on rando seeds)
RT_ON_RESET(input_reboot_reset) { g_pad_obj = 0; g_inject_plus = 0; }  // (reboot: the controller object was guest memory)
void input_frame(uint64_t frame) {
    atomic_store(&rumble_frame_ms, SDL_GetTicks());
    if (g_pad_obj && getenv("LARECOMP_DUMP_PAD") && frame % 600 == 0) {
        const uint8_t *m = (const uint8_t *)(uintptr_t)(g_pad_obj - 0x98);
        LOG("[pad] mgr %llx 4e0=%u 4e4=%u 4e8=%u 548=%#x 54c..=%02x %02x %02x 56c=%02x\n", g_pad_obj - 0x98,
            *(uint32_t *)(m + 0x4e0), *(uint32_t *)(m + 0x4e4), *(uint32_t *)(m + 0x4e8), *(uint32_t *)(m + 0x548),
            m[0x54c], m[0x54d], m[0x54e], m[0x56c]);
        for (int i = 0; i < 9; i++) {
            const uint8_t *o = m + 0x98 + 0x48 * i;
            uint64_t player = *(uint64_t *)(m + 0x10 * i);
            LOG("[pad]  ctl%d id %#x style %#x btn %#x conn %d %d | player %llx [8]=%u\n", i, *(uint32_t *)(o + 8),
                *(uint32_t *)(o + 0xc), *(uint32_t *)(o + 0x14), o[0x44], o[0x45], player,
                player ? *(uint32_t *)(uintptr_t)(player + 8) : 0);
        }
    }
    extern void watch_arm(void);
    watch_arm();
    host_test_frame(frame);
    {   // the stage audit's own walking (warp_test.c), in place of LARECOMP_INPUT once it runs
        uint64_t wb = 0;
        int32_t wx = 0, wy = 0;
        if (warp_test_input(&wb, &wx, &wy)) {
            script_buttons = wb, script_lx = wx, script_ly = wy, script_rx = script_ry = 0;
            return;
        }
    }
    const char *spec = getenv("LARECOMP_INPUT");
    if (!spec) return;
    static const char *const names[] = {"A", "B", "X", "Y", "LSTICK", "RSTICK", "L", "R", "ZL", "ZR", "PLUS",
                                        "MINUS", "LEFT", "UP", "RIGHT", "DOWN"};
    uint64_t b = 0;
    int32_t lx = 0, ly = 0, rx = 0, ry = 0;
    script_mx = 0, script_my = 0;
    static char buf[16384];  // (long scripted sessions: the perf walk is ~4 KB)
    snprintf(buf, sizeof buf, "%s", spec);
    for (char *tok = strtok(buf, ","); tok; tok = strtok(NULL, ",")) {
        if (!strncmp(tok, "frame:", 6)) tok += 6;  // the documented "frame:" prefix is optional: "frame:1800:A:10" = "1800:A:10"
        unsigned long start = 0, len = 10;
        char name[32] = "";
        if (sscanf(tok, "%lu:%31[A-Z_0-9]:%lu", &start, name, &len) < 2) continue;
        if (frame < start || frame >= start + len) continue;
        if (!strcmp(name, "STICK_UP")) ly = 32767;
        else if (!strcmp(name, "STICK_DOWN")) ly = -32767;
        else if (!strcmp(name, "STICK_LEFT")) lx = -32767;
        else if (!strcmp(name, "STICK_RIGHT")) lx = 32767;
        else if (!strcmp(name, "RSTICK_UP")) ry = 32767;
        else if (!strcmp(name, "RSTICK_DOWN")) ry = -32767;
        else if (!strcmp(name, "RSTICK_LEFT")) rx = -32767;
        else if (!strcmp(name, "RSTICK_RIGHT")) rx = 32767;
        else if (!strcmp(name, "MOUSE_R")) script_mx = 10;
        else if (!strcmp(name, "MOUSE_L")) script_mx = -10;
        else if (!strcmp(name, "MOUSE_U")) script_my = -10;
        else if (!strcmp(name, "MOUSE_D")) script_my = 10;
        else if (!strncmp(name, "STICK_", 6) && name[6] >= '0' && name[6] <= '9') {
            double r = atoi(name + 6) * 3.14159265358979 / 180;
            lx = (int32_t)lround(cos(r) * 32767), ly = (int32_t)lround(sin(r) * 32767);
        }
        for (int i = 0; i < 16; i++) if (!strcmp(name, names[i])) b |= 1ull << i;
    }
    script_buttons = b;
    script_lx = lx;
    script_ly = ly;
    script_rx = rx;
    script_ry = ry;
}

// (menu_input_captured, declared at the top: the overlay menu or name entry is up and has the keys / pad)

// Buttons held right now (keyboard, gamepad, test script), independent of whether the game polls (movies).
uint64_t input_buttons_now(void) { return (menu_input_captured() ? 0 : key_buttons | pad_buttons) | script_buttons; }

static int32_t clamp_axis(int32_t v) { return v > 32767 ? 32767 : v < -32767 ? -32767 : v; }

// Free camera: its state is the Controls tab's setting, and nothing else. A short L / LB press used to flip the
// session behind the setting's back, which switched the camera on in the middle of play just because LB was pressed.
static ZrTap zr_tap;  // (ZR tap: a right-stick click, runtime/zr_tap.h)
bool input_free_cam_active(void) { return g_settings.free_cam; }  // on-screen indicator state

// NpadFullKeyState / NpadHandheldState / NpadJoy*State share this layout (0x28 bytes):
// {int64 sampling, u64 buttons, AnalogStick L {x,y}, AnalogStick R {x,y}, u32 attributes}
static void fill_state(Cpu *c) {
    warp_test_poll(c);
    uint8_t *s = (uint8_t *)(uintptr_t)c->x[0];
    uint32_t id = *(uint32_t *)(uintptr_t)c->x[1];
    memset(s, 0, 0x28);
    *(int64_t *)s = ++sampling;
    static int nlog;
    if (nlog < 6 && (sampling % 600) == 1) { nlog++; LOG("[input] GetNpadState id %#x lr %llx\n", id, c->x[30]); }
    if (id != 0) return;  // docked: only player 1 (FullKey); Handheld stays disconnected
    // LA per-frame ticks (warp, give-item, digs, pets, ...) are not run in SS: they read LA addresses.
    extern uint64_t g_watch_lo, g_watch_hi;
    if (id == 0 && !g_pad_obj) g_pad_obj = c->x[1] - 8;
    if (id == 0 && !g_watch_lo && getenv("LARECOMP_WATCH_PAD")) {
        unsigned lo = 0x98 + 0x10, hi = 0x98 + 0x48;  // offsets from the controller manager
        sscanf(getenv("LARECOMP_WATCH_PAD"), "%x,%x", &lo, &hi);
        g_watch_lo = c->x[1] - 8 - 0x98 + lo;
        g_watch_hi = c->x[1] - 8 - 0x98 + hi;
        LOG("[input] watching controller object %llx\n", c->x[1] - 8);
    }
    bool menu = menu_input_captured();  // the overlay menu / name entry has the controls (typing there isn't for the game)
    uint64_t held = key_buttons | pad_buttons;
    atomic_fetch_and(&press_unseen, ~held);  // (the game sees these now)
    static uint64_t tap, tap_frame;  // (pressed and released since the last poll: held for the rest of this frame)
    {
        extern uint64_t renderer_present_count(void);
        uint64_t t = atomic_exchange(&tap_buttons, 0), f = renderer_present_count();
        if (t) {
            tap |= t, tap_frame = f;
            if (getenv("LARECOMP_INPUT")) LOG("[input] short press %#llx\n", (unsigned long long)t);
        } else if (f > tap_frame) tap = 0;
    }
    MouseOut mo = {0};  // the mouse as sword / camera (zero while a menu is up)
    if (!menu) {
        pthread_mutex_lock(&mouse_lock);
        MouseBtns mb = mouse_btns;
        mb.lmb |= mouse_lmb_latch, mb.mmb |= mouse_mmb_latch;
        // R (the adventure pouch) or ZR (the equipment wheel) held: the mouse is the right stick
        mb.wheel = ((held | tap | script_buttons) & ((1ull << BTN_R) | (1ull << BTN_ZR))) != 0;
        {   // sword pointing: the key held, or switched on and off with each press
            extern int game_in_play(void);  // runtime/hle/warp.c
            const bool down = held_key(g_bind_key[BIND_POINT]);
            const unsigned presses = atomic_exchange(&point_presses, 0);
            if (g_settings.point_toggle && (presses & 1)) point_toggled = !point_toggled;
            if (!g_settings.point_toggle || !game_in_play()) point_toggled = false;
            mb.point = g_settings.point_toggle ? point_toggled : down;
        }
        mouse_lmb_latch = mouse_mmb_latch = false;
        MouseCfg mc = {g_settings.mouse_camera, g_settings.mouse_combat, g_settings.mouse_sens,
                       g_settings.mouse_deadzone, g_settings.mouse_diag_snap, g_settings.mouse_rmb_bash};
        uint64_t now = SDL_GetTicks();
        float dx = mouse.raw_dx, dy = mouse.raw_dy;
        if (g_settings.mouse_camera) {
            if (g_settings.mouse_invert_x) dx = -dx;
            if (g_settings.mouse_invert_y) dy = -dy;
        }
        mo = mouse_sword_step(&mouse, mb, mc, now);
        mouse.raw_dx = mouse.raw_dy = 0;
        // Native mouse look: raw per-frame motion (no 50 ms smoothing window) is queued with mouse_look_add and taken by
        // rt_mouselook_polar at the camera's polar->position conversion (hooks.c).
        if (g_settings.mouse_camera) {
            float smx = script_mx, smy = script_my;
            if (smx || smy) mouse_sword_motion(&mouse, smx, smy, now);
            // The motion turns the camera through the hook: added to the game's own polar angles before they become
            // the camera position.
            if (!scripted_run() && !mo.no_look && g_settings.free_cam) {
                float msens = g_settings.mouse_sens;
                //validate mouse sensitivity as a real and non-negative float
                if (!isfinite(msens) || msens <= 0.0f) {
                    msens = 1.0f;
                }
                //clamp sensitivity at 4.0
                msens = msens < 4.0f ? msens : 4.0f;
                float k = 0.0017f * msens;  // rad per pixel at sens 1 (~5.9 deg / 100 px; 0.8x of 0.002125)
                mouse_look_add(dx * k, dy * k);
            }
        }
        else {
            mouse.raw_dx = mouse.raw_dy = 0;
        }
        static bool thrust_was, bash_was;
        static uint64_t flick_seen;
        if (getenv("LARECOMP_INPUT")) {
            if (mo.rstick_click && !thrust_was) LOG("[mouse] thrust\n");
            if (mo.lstick_click && !bash_was) LOG("[mouse] shield bash\n");
            if (mouse.flick_until != flick_seen && now < mouse.flick_until) LOG("[mouse] slash dir=(%d,%d)\n", (int)mouse.flick_x, (int)mouse.flick_y);
        }
        thrust_was = mo.rstick_click, bash_was = mo.lstick_click, flick_seen = mouse.flick_until;
        // mouse sword tests
        static uint32_t rel_seen;
        if (getenv("LARECOMP_INPUT")) {
            if (mouse.rel_n < rel_seen) rel_seen = 0;  // the state was reset since
            if (mouse.rel_n > rel_seen) {
                rel_seen = mouse.rel_n;
                float len = ms_len(mouse.rel_x, mouse.rel_y);
                LOG("[mouse] release drag=(%.1f,%.1f) len=%.1f deadzone=%.1f held=%llums events=%u -> %s\n",
                    mouse.rel_x, mouse.rel_y, len, mouse.rel_dz, (unsigned long long)mouse.rel_ms,
                    (unsigned)mouse.drag_events, len < mouse.rel_dz ? "thrust" : "slash");
            }
        }
        if (mc.combat && mb.aim) mo.zl = true;  // (aiming is assumed to need ZL: unverified, Task 7)
        pthread_mutex_unlock(&mouse_lock);
    }
    uint64_t b = menu ? script_buttons : held | tap | script_buttons;
    if (mo.zl) b |= 1ull << BTN_ZL;
    if (mo.r) b |= 1ull << BTN_R;
    if (mo.lstick_click) b |= 1ull << BTN_LSTICK;
    if (mo.rstick_click) b |= 1ull << BTN_RSTICK;
    if (mo.use_item) b |= 1ull << BTN_Y;
    {   // injected Plus: held for ~10 presented frames (the game polls several times per frame)
        extern uint64_t renderer_present_count(void);
        static uint64_t until;
        if (g_inject_plus > 0) { until = renderer_present_count() + 10; g_inject_plus = 0; }
        if (renderer_present_count() < until) b |= 1ull << BTN_PLUS;
    }
    int32_t lx = clamp_axis((menu ? 0 : key_lx + pad_lx) + script_lx), ly = clamp_axis((menu ? 0 : key_ly + pad_ly) + script_ly);
    // The mouse's camera velocity is a camera only through Free Camera's synthesized L (added in that block below, or
    // dropped): on its own it is a raw right stick, a sword swing. Flick / aim output (no_cam) passes as it is.
    const int32_t msword_x = mo.rx, msword_y = mo.ry;  // flick / aim / wheel / pointing
    // The mouse turns the camera through the hook, which only runs while the game's camera is in the mode it sits in.
    // In a state that reads the right stick instead (aiming the slingshot or bow, first person) that does nothing, so
    // there the mouse is sent as a right stick, as it used to be: once it has moved for a few polls with the hook idle.
    static unsigned unhooked;
    {
        extern uint64_t renderer_present_count(void);
        const bool hook_live = renderer_present_count() - atomic_load(&look_hook_frame) <= 3;
        if (mo.look && !hook_live) { if (unhooked < 1000) unhooked++; } else unhooked = 0;
    }
    const bool cam_stick = unhooked > 6;
    const int32_t mcam_x = cam_stick ? mo.cam_rx : 0, mcam_y = cam_stick ? mo.cam_ry : 0;
    // The player's right stick after its deadzone, kept apart from the sword flicks that join it below (issues #76, #91).
    const int32_t stick_rx = menu ? 0 : key_rx + pad_rx + script_rx, stick_ry = menu ? 0 : key_ry + pad_ry + script_ry;
    int32_t rx = clamp_axis(stick_rx + msword_x), ry = clamp_axis(stick_ry + msword_y);
    const bool gyro_flicking = !menu && g_settings.motion_controls && SDL_GetTicks() < atomic_load(&gyro_flick_until);
    if (gyro_flicking) {
        rx = clamp_axis(rx + atomic_load(&gyro_fx));
        ry = clamp_axis(ry + atomic_load(&gyro_fy));
    }
    // d-pad / arrow keys walk (setting) while the stick is at rest. "At rest" has a dead zone: a controller's stick
    // never reads exactly 0 (a DualSense rests at a few hundred), which used to turn the d-pad off altogether.
    if (!menu && g_settings.dpad_move && (int64_t)lx * lx + (int64_t)ly * ly < 8000ll * 8000) {
        uint64_t d = key_buttons | pad_buttons | script_buttons;
        int dx = (int)((d >> BTN_RIGHT) & 1) - (int)((d >> BTN_LEFT) & 1);
        int dy = (int)((d >> BTN_UP) & 1) - (int)((d >> BTN_DOWN) & 1);
        int32_t m = dx && dy ? 23170 : 32767;  // diagonals: same speed (32767 / sqrt 2)
        if (dx || dy) lx = dx * m, ly = dy * m;
    }
    // stick directions also appear as buttons (bits 16-23)
    if (lx < -16000) b |= 1ull << 16;
    if (ly > 16000) b |= 1ull << 17;
    if (lx > 16000) b |= 1ull << 18;
    if (ly < -16000) b |= 1ull << 19;
    if (rx < -16000) b |= 1ull << 20;
    if (ry > 16000) b |= 1ull << 21;
    if (rx > 16000) b |= 1ull << 22;
    if (ry < -16000) b |= 1ull << 23;
    // ZR tap -> the game's own jab (right-stick click). In the button-only scheme ZR is the item wheel, so a
    // tap of it is free; a hold still opens the wheel, and R / ZL keep their own action.
    if (g_settings.zr_attack) {
        const bool zr_now = (b >> BTN_ZR) & 1;
        const bool held_elsewhere = menu || ((b >> BTN_R) & 1) || ((b >> BTN_ZL) & 1);
        if (zr_tap_step(&zr_tap, zr_now, held_elsewhere, SDL_GetTicks())) b |= 1ull << BTN_RSTICK;
    } else zr_tap = (ZrTap){0};
    *(uint64_t *)(s + 8) = b;
    static uint64_t last_b;
    if (b != last_b && getenv("LARECOMP_INPUT")) LOG("[input] id %#x buttons %#llx (sampling %lld, lr %llx)\n", id, (unsigned long long)b, (long long)sampling, c->x[30]);
    last_b = b;
    // Free camera: right-stick motion implies L, so the camera turns without holding L. On only when the Controls tab's
    // "Free camera look" is on: no button toggles it (LB used to, mid-game). Holding L withholds L and suspends the
    // camera so the stick swings the sword. ZR/ZL/R held keep it off; free_cam_sens scales the camera stick only.
    if (g_settings.free_cam) {
        const bool l_now = (b >> BTN_L) & 1;
        const bool hold_off = l_now;  // held L suspends the camera and stays withheld
        const bool r_held = (b >> BTN_R) & 1;
        const bool zl_held = (b >> BTN_ZL) & 1;
        const bool zr_held = (b >> BTN_ZR) & 1;
        if (hold_off) b &= ~(1ull << BTN_L);  // held L: withhold it so the stick swings the sword
        // Setting off or those buttons held: only skip synthesis, vanilla L + right stick still works.
        const bool synth_off = hold_off || r_held || zl_held || zr_held || mo.no_cam;
        // The mouse holds L, and the native look turns the camera; only with the hook idle does it also send the stick.
        const bool mouse_cam = !synth_off && mo.look;
        if (mouse_cam && cam_stick) rx = clamp_axis(rx + mcam_x), ry = clamp_axis(ry + mcam_y);
        // The stick decision (runtime/freecam.h, issues #76 #91): any deflection past the deadzone pans the camera
        // (used to be |rx| > 8000, so slow deflections reached the game unsynthesized and swung the sword), and a
        // motion swing's flick frame never does (it is a sword action, not a camera pan).
        if (freecam_camera(synth_off, gyro_flicking, mouse_cam, stick_rx, stick_ry)) {
            b |= 1ull << BTN_L;
            const float sens = g_settings.free_cam_sens;
            rx = clamp_axis((int32_t)(rx * sens));
            ry = clamp_axis((int32_t)(ry * sens));
            if (mouse_cam && cam_stick) ms_camera_floor(&rx, &ry, mcam_x, mcam_y);  // a slow mouse still reads as a deflection
        }
    }
    *(uint64_t *)(s + 8) = b;  // (stored once above; re-stored here with the blocks' own changes)
    *(int32_t *)(s + 16) = lx;
    *(int32_t *)(s + 20) = ly;
    *(int32_t *)(s + 24) = rx;
    *(int32_t *)(s + 28) = ry;
    if (getenv("LARECOMP_INPUT")) {
        static uint64_t last_poll;
        uint64_t t = SDL_GetTicks();
        if (t + 150 >= mouse.flick_start && t <= mouse.flick_until + 150)
            LOG("[pad] t=%+lld rx=%d ry=%d L=%d ZL=%d R=%d gap=%llums\n", (long long)t - (long long)mouse.flick_start,
                rx, ry, (int)((b >> BTN_L) & 1), (int)((b >> BTN_ZL) & 1), (int)((b >> BTN_R) & 1),
                (unsigned long long)(t - last_poll));
        last_poll = t;
    }
    *(uint32_t *)(s + 32) = 1;  // IsConnected
}

HLE_FUNC("_ZN2nn3hid12GetNpadStateEPNS0_16NpadFullKeyStateERKj", hid_state_fullkey) { fill_state(c); }
HLE_FUNC("_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyDualStateERKj", hid_state_dual) { fill_state(c); }
HLE_FUNC("_ZN2nn3hid12GetNpadStateEPNS0_16NpadJoyLeftStateERKj", hid_state_left) { fill_state(c); }
HLE_FUNC("_ZN2nn3hid12GetNpadStateEPNS0_17NpadHandheldStateERKj", hid_state_handheld) { fill_state(c); }
HLE_FUNC("_ZN2nn3hid12GetNpadStateEPNS0_17NpadJoyRightStateERKj", hid_state_right) { fill_state(c); }

// FullKey for player 1 only (we report docked mode, where Handheld is unavailable)
HLE_FUNC("_ZN2nn3hid15GetNpadStyleSetERKj", hid_style_set) {
    uint32_t id = *(uint32_t *)(uintptr_t)c->x[0];
    static int nlog;
    if (nlog++ < 4) LOG("[input] GetNpadStyleSet id %#x\n", id);
    c->x[0] = id == 0 ? 1 : 0;  // docked: no handheld controller
}

// BindNpadStyleSetUpdateEvent(id, SystemEventType*, clear mode): signaled once so the game sees a
// controller connected.
#include "../kernel.h"
HLE_FUNC("_ZN2nn3hid27BindNpadStyleSetUpdateEventERKjPNS_2os15SystemEventTypeENS3_14EventClearModeE", hid_bind_style_event) {
    uint32_t w, r;
    KEvent *ev = kernel_create_event_pair(&w, &r);
    pthread_mutex_lock(&g_klock);
    kernel_signal(ev);
    pthread_mutex_unlock(&g_klock);
    uint64_t clear_mode = c->x[2];
    c->x[0] = c->x[1];
    c->x[1] = r;
    c->x[2] = 0;
    c->x[3] = clear_mode;
    guest_call(c, guest_sym("_ZN2nn2os33AttachReadableHandleToSystemEventEPNS0_15SystemEventTypeEjbNS0_14EventClearModeE"));
    LOG("[input] style set update event bound\n");
}

// The SDK vibration node graph stays recompiled; HID IPC 201/206 sends its
// output to rumble.h / SDL using the native-layout handles below.
HLE_FUNC("_ZN2nn3hid25InitializeVibrationDeviceERKNS0_21VibrationDeviceHandleE", hid_init_vibration) { (void)c; }
HLE_FUNC("_ZN2nn3hid25GetVibrationDeviceHandlesEPNS0_21VibrationDeviceHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", hid_vibration_handles) {
    uint32_t *out = (uint32_t *)(uintptr_t)c->x[0];
    int n = (int)c->x[1] < 2 ? (int)c->x[1] : 2;
    uint32_t id = *(uint32_t *)(uintptr_t)c->x[2];
    // Native wire layout is style, player, device index, padding (one byte each).
    // The old synthetic handles placed the style byte in padding.
    for (int i = 0; i < n; i++) out[i] = 3u | ((id & 0xFF) << 8) | ((uint32_t)i << 16);
    c->x[0] = (uint64_t)n;
}
HLE_FUNC("_ZN2nn3hid22GetVibrationDeviceInfoEPNS0_19VibrationDeviceInfoERKNS0_21VibrationDeviceHandleE", hid_vibration_info) {
    uint32_t *info = (uint32_t *)(uintptr_t)c->x[0];
    uint32_t h = *(uint32_t *)(uintptr_t)c->x[1];
    info[0] = 1;        // VibrationDeviceType_LinearResonantActuator
    int side = rumble_side(h);
    info[1] = side < 0 ? 0 : (uint32_t)side + 1;  // None=0, Left=1, Right=2
}

// SixAxisSensor HLE (Pro Controller / FullKey has 1 handle)
static void sixaxis_fill_state(uint8_t *s) {
    static int64_t sixaxis_samp;
    int fps = g_settings.fps_target > 0 ? g_settings.fps_target : 60;
    memset(s, 0, 0x60);
    *(int64_t *)(s + 0x00) = 1000000000LL / fps;  // deltaTimeNanoSeconds
    *(int64_t *)(s + 0x08) = ++sixaxis_samp;        // samplingNumber
    pthread_mutex_lock(&sixaxis_lock);
    if (sixaxis.on && g_settings.gyro_aim) {
        memcpy(s + 0x10, sixaxis.acc, 12);    // acceleration
        memcpy(s + 0x1C, sixaxis.vel, 12);    // angularVelocity
        memcpy(s + 0x28, sixaxis.angle, 12);  // angle
        sixaxis_dir_from_q(sixaxis.q, (float *)(s + 0x34));  // direction
    } else {
        *(float *)(s + 0x14) = -1.0f;  // acceleration.y = -1g
        *(float *)(s + 0x34) = 1.0f;   // direction[0][0]
        *(float *)(s + 0x44) = 1.0f;   // direction[1][1]
        *(float *)(s + 0x54) = 1.0f;   // direction[2][2]
    }
    pthread_mutex_unlock(&sixaxis_lock);
    *(uint32_t *)(s + 0x58) = 1;  // attributes = IsConnected
}

HLE_FUNC("_ZN2nn3hid23GetSixAxisSensorHandlesEPNS0_19SixAxisSensorHandleEiRKjNS_4util10BitFlagSetILi32ENS0_12NpadStyleTagEEE", hid_sixaxis_handles) {
    uint32_t *out = (uint32_t *)(uintptr_t)c->x[0];
    int count = (int)c->x[1];
    uint32_t id = *(uint32_t *)(uintptr_t)c->x[2];
    if (id == 0 && count >= 1 && out) {
        out[0] = 1;
        c->x[0] = 1;
    } else {
        c->x[0] = 0;
    }
}
HLE_FUNC("_ZN2nn3hid18StartSixAxisSensorERKNS0_19SixAxisSensorHandleE", hid_start_sixaxis) { c->x[0] = 0; }
HLE_FUNC("_ZN2nn3hid17StopSixAxisSensorERKNS0_19SixAxisSensorHandleE", hid_stop_sixaxis) { c->x[0] = 0; }
HLE_FUNC("_ZN2nn3hid25EnableSixAxisSensorFusionERKNS0_19SixAxisSensorHandleEb", hid_enable_sixaxis_fusion) { c->x[0] = 0; }
HLE_FUNC("_ZN2nn3hid32SetSixAxisSensorFusionParametersERKNS0_19SixAxisSensorHandleEff", hid_set_sixaxis_fusion) { c->x[0] = 0; }
HLE_FUNC("_ZN2nn3hid25SetGyroscopeZeroDriftModeERKNS0_19SixAxisSensorHandleERKNS0_22GyroscopeZeroDriftModeE", hid_set_gyro_drift) { c->x[0] = 0; }
HLE_FUNC("_ZN2nn3hid21GetSixAxisSensorStateEPNS0_18SixAxisSensorStateERKNS0_19SixAxisSensorHandleE", hid_get_sixaxis_state) {
    sixaxis_fill_state((uint8_t *)(uintptr_t)c->x[0]);
    c->x[0] = 0;
}
HLE_FUNC("_ZN2nn3hid22GetSixAxisSensorStatesEPNS0_18SixAxisSensorStateEiRKNS0_19SixAxisSensorHandleE", hid_get_sixaxis_states) {
    uint8_t *out = (uint8_t *)(uintptr_t)c->x[0];
    int count = (int)c->x[1];
    if (count >= 1 && out) {
        sixaxis_fill_state(out);
        c->x[0] = 1;
    } else {
        c->x[0] = 0;
    }
}
HLE_FUNC("_ZNK2nn3hid18SixAxisSensorState13GetQuaternionEPNS_4util4neon12Vector4fTypeE", hid_sixaxis_quat) {
    float *q = (float *)(uintptr_t)c->x[1];
    if (q) sixaxis_q_from_dir((const float *)(uintptr_t)(c->x[0] + 0x34), q);
    c->x[0] = 0;
}
