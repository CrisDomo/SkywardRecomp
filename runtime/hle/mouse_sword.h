#pragma once
// Mouse as a sword (setting kbm input). Pure and single-threaded: the caller serializes motion and step with
// one mutex. Mouse motion becomes a virtual right stick: camera velocity, a drag-to-slash gesture on LMB (hold,
// drag, release: the line from press to release is snapped to one of 8 slash directions and flicked on release;
// a click without a drag is a thrust), a thrust pulse on MMB, ZL+R on RMB and an analog aim on M4. While LMB is
// held, and for the flick or thrust that follows, the camera does not turn (MouseOut.no_look; raw_dx/raw_dy are
// discarded). No SDL and no libm (see ms_len, ms_snap).
#include <stdbool.h>
#include <stdint.h>

// All tunable (Task 7). MS_NEUTRAL_MS: the stick rests at centre this long before a flick (two frames at 60 Hz).
enum { MS_CAM_WINDOW_MS = 50, MS_SLASH_WINDOW_MS = 100, MS_NEUTRAL_MS = 33, MS_FLICK_MS = 70, MS_THRUST_MS = 60,
       MS_BASH_MS = 60, MS_BASH_COOLDOWN_MS = 220, MS_BUFFER_WINDOW_MS = 180,
       MS_SWING_LOCKOUT_MS = 250,  // after a flick or thrust: no camera (no synthesized L, no look) while it resolves
       MS_ZIG_PX = 40,  // special moves: each back-and-forth stroke of the drag must be this long...
       MS_ZIG_MAX_MS = 1000,  // ...and three of them made within this long (LMB down to LMB up)
       MS_SEQ_REST_MS = 33,  // between the flicks of a special move the stick rests at centre this long
       MS_POINT_PX = 200,  // sword pointing: this much mouse travel is full stick deflection (at sens 1)
       MS_POINT_RAMP_MS = 300,  // the stick takes at least this long from centre to full (or back): faster reads as a swing
       MS_WHEEL_PX = 100,  // item wheel (R held): this much mouse travel is full stick deflection (at sens 1)
       MS_WHEEL_HOLD_MS = 40,  // after R comes up the stick stays put this long, so the game reads the item as chosen
       MS_SHIELD_LOCKOUT_MS = 250, // after a slash flick: the shield (R, with RMB held) stays down while the swing resolves
       MS_MAX_DELTA = 200, MS_RING = 128, MS_CAM_FLOOR = 8000 };

#define MS_DEFAULT_DEADZONE  4.0f    // (vanilla: the old fixed 4 px threshold)
#define MS_DEFAULT_DIAG_SNAP 0.4142f  // (tan 22.5 deg: the old fixed sector split)
#define MS_MIN_DEADZONE 2.0f
#define MS_MAX_DEADZONE 32.0f
#define MS_MIN_DIAG_SNAP 0.25f
#define MS_MAX_DIAG_SNAP 0.80f

typedef enum {
    SWORD_DIR_NONE = 0,
    SWORD_DIR_UP, SWORD_DIR_UP_RIGHT, SWORD_DIR_RIGHT, SWORD_DIR_DOWN_RIGHT,
    SWORD_DIR_DOWN, SWORD_DIR_DOWN_LEFT, SWORD_DIR_LEFT, SWORD_DIR_UP_LEFT
} SwordDir;

// aim = M4 held, wheel = R or ZR held (an item wheel is open), point = sword pointing mode (a held or toggled key)
typedef struct { bool lmb, mmb, rmb, aim, wheel, point; } MouseBtns;
// rmb_r: RMB also sends R. Off by default: in the game's button-only scheme R opens the Adventure Pouch; ZL alone targets.
typedef struct { bool camera, combat; float sens; float deadzone_px; float diag_snap; bool rmb_bash; bool rmb_r; } MouseCfg;
typedef struct {
    int32_t rx, ry;     // virtual right stick, pad scale, up = +ry
    bool no_cam;        // flick or aim in flight: Free Camera must not add L
    bool rstick_click;  // thrust (MMB)
    bool lstick_click;  // shield bash / parry pulse (RMB when rmb_bash is enabled)
    bool zl, r;         // RMB
    bool use_item;      // LMB while aiming
    bool no_look;       // LMB held, or a flick / thrust in flight: native mouse look must not turn the camera
    bool look;
    int32_t cam_rx, cam_ry;
} MouseOut;

typedef struct { uint64_t ms; float dx, dy; } MouseSample;
// One axis of a drag, counted in strokes: a stroke is a run of motion one way of at least MS_ZIG_PX, ended by the same
// travel back (so left, right, left is three strokes, however far each goes beyond that).
typedef struct { float p, base, ext; int dir, first, strokes; } MsZig;
static inline void ms_zig_track(MsZig *z, float d) {
    z->p += d;
    if (z->dir == 0) {
        if (z->p - z->base >= (float)MS_ZIG_PX) z->dir = z->first = 1, z->strokes = 1, z->ext = z->p;
        else if (z->base - z->p >= (float)MS_ZIG_PX) z->dir = z->first = -1, z->strokes = 1, z->ext = z->p;
    } else if (z->dir > 0) {
        if (z->p > z->ext) z->ext = z->p;
        else if (z->ext - z->p >= (float)MS_ZIG_PX) z->dir = -1, z->strokes++, z->ext = z->p;
    } else {
        if (z->p < z->ext) z->ext = z->p;
        else if (z->p - z->ext >= (float)MS_ZIG_PX) z->dir = 1, z->strokes++, z->ext = z->p;
    }
}

typedef struct MouseSword {
    MouseSample ring[MS_RING];  // recent motion, newest at head-1; samples in the same ms are merged
    uint32_t head, count;
    float pend_x, pend_y;       // motion since the last step, for the aim position
    float raw_dx, raw_dy;       // raw motion since the last drain, for native mouse look (no window, no stick);
                                // step() clears it while no_look, so a drain after step sees nothing to turn by
    bool dragging;              // LMB is down and the drag line is being drawn
    float drag_x, drag_y;       // motion since the press (screen axes: mouse up = -y)
    MsZig zig_x, zig_y;         // the same drag as strokes, for the special moves (spin attack, fatal blow)
    int32_t seq_x[3], seq_y[3]; // the flicks of a special move in flight, each axis -1/0/1 (up = +y)
    int seq_n, seq_i;           // how many, and which is next
    uint64_t press_ms;          // when step() saw the press
    // The last release, for the debug log (input.c, LARECOMP_INPUT): the drag line, the deadzone it was held to, how
    // long the press lasted and how many motion events it saw. rel_n counts releases.
    float rel_x, rel_y, rel_dz;
    int rel_zx, rel_zy;         // strokes counted on each axis
    uint64_t rel_ms;
    uint32_t rel_n, drag_events;
    float aim_x, aim_y;         // aim stick, up = +y
    int32_t flick_x, flick_y;   // direction of the flick in flight, -1/0/1
    uint64_t flick_start, flick_until, thrust_until;  // the flick deflects from flick_start; before it the stick rests
    uint64_t bash_until, bash_cooldown_until;
    uint64_t wheel_until;       // the item wheel's stick is held until here (R just came up)
    bool wheel_open;            // the wheel is held: opening resets the stick to centre
    float point_x, point_y;     // sword pointing: the stick as the game gets it (it chases point_tx/ty at a limited speed)
    float point_tx, point_ty;   // ... and where the mouse has put it
    uint64_t point_ms;          // the last step in or ramping out of pointing mode
    bool queued_slash;
    int32_t queued_x, queued_y; // (0, 0) queued = a thrust
    uint64_t queued_until;
    int32_t last_x, last_y;     // last slash direction, each -1/0/1, up = +y
    bool has_last;
    int32_t live_x, live_y;     // direction of the live swing while LMB is held, -1/0/1
    uint64_t live_rest_until;   // a direction change rests the stick at centre first, so the game sees a new flick
    bool lmb, mmb, rmb;         // previous poll, for the press edges
} MouseSword;

enum { MS_STICK = 32767, MS_DIAG = 23170 };  // 32767 / sqrt(2)

static inline void mouse_sword_reset(MouseSword *m) { *m = (MouseSword){0}; }

static inline void mouse_sword_press(MouseSword *m, uint64_t now_ms) {
    if (m->dragging) return;
    m->dragging = true;
    m->drag_x = m->drag_y = 0;
    m->zig_x = m->zig_y = (MsZig){0};
    m->drag_events = 0;
    m->press_ms = now_ms;
}

static inline float ms_abs(float v) { return v < 0 ? -v : v; }
static inline float ms_clampf(float v, float lim) { return v > lim ? lim : v < -lim ? -lim : v; }
static inline int32_t ms_i32(float v) {  // clamp to the stick range, round to nearest; NaN -> 0
    if (v != v) return 0;
    v = ms_clampf(v, (float)MS_STICK);
    return (int32_t)(v < 0 ? v - 0.5f : v + 0.5f);
}

// Vector length without libm: Newton from |x|+|y| (an upper bound within sqrt(2) of the answer).
static inline float ms_len(float x, float y) {
    float d = x * x + y * y, s = ms_abs(x) + ms_abs(y);
    if (s <= 0) return 0;
    for (int i = 0; i < 6; i++) s = 0.5f * (s + d / s);
    return s;
}

static inline void ms_dir_vec(SwordDir dir, int32_t *ox, int32_t *oy) {
    switch (dir) {
        case SWORD_DIR_UP:         *ox =  0; *oy =  1; break;
        case SWORD_DIR_UP_RIGHT:   *ox =  1; *oy =  1; break;
        case SWORD_DIR_RIGHT:      *ox =  1; *oy =  0; break;
        case SWORD_DIR_DOWN_RIGHT: *ox =  1; *oy = -1; break;
        case SWORD_DIR_DOWN:       *ox =  0; *oy = -1; break;
        case SWORD_DIR_DOWN_LEFT:  *ox = -1; *oy = -1; break;
        case SWORD_DIR_LEFT:       *ox = -1; *oy =  0; break;
        case SWORD_DIR_UP_LEFT:    *ox = -1; *oy =  1; break;
        default:                   *ox =  0; *oy =  0; break;
    }
}

// Resolve a motion sum to one of 8 canonical directions (up = +y; mouse up = sy < 0) with configurable
// deadzone and diagonal snap threshold (tan of half-sector; default 0.4142 = tan(22.5 deg), no atan2).
static inline SwordDir ms_resolve_dir(float sx, float sy, float deadzone_px, float diag_snap) {
    if (!(deadzone_px > 0.0f)) deadzone_px = 0.0f;
    if ((sx == 0.0f && sy == 0.0f) || sx != sx || sy != sy ||
        sx * sx + sy * sy < deadzone_px * deadzone_px) {
        return SWORD_DIR_NONE;
    }
    if (!(diag_snap > 0.0f)) diag_snap = MS_DEFAULT_DIAG_SNAP;
    else if (diag_snap < MS_MIN_DIAG_SNAP) diag_snap = MS_MIN_DIAG_SNAP;
    else if (diag_snap > MS_MAX_DIAG_SNAP) diag_snap = MS_MAX_DIAG_SNAP;

    float ax = ms_abs(sx), ay = ms_abs(sy);
    if (ay <= diag_snap * ax) return sx > 0 ? SWORD_DIR_RIGHT : SWORD_DIR_LEFT;
    if (ax <= diag_snap * ay) return sy < 0 ? SWORD_DIR_UP : SWORD_DIR_DOWN;
    if (sx > 0) return sy < 0 ? SWORD_DIR_UP_RIGHT : SWORD_DIR_DOWN_RIGHT;
    return sy < 0 ? SWORD_DIR_UP_LEFT : SWORD_DIR_DOWN_LEFT;
}

// Snap a motion sum to one of 8 directions (-1/0/1 each, up = +y) using default diag_snap and zero deadzone.
static inline void ms_snap(float sx, float sy, int32_t *ox, int32_t *oy) {
    ms_dir_vec(ms_resolve_dir(sx, sy, 0.0f, MS_DEFAULT_DIAG_SNAP), ox, oy);
}

// Motion of the last window ms, leaving out samples older than since.
static inline void ms_sum(const MouseSword *m, uint64_t now, uint64_t window, uint64_t since, float *sx, float *sy) {
    *sx = *sy = 0;
    for (uint32_t i = 0; i < m->count; i++) {
        const MouseSample *s = &m->ring[(m->head + MS_RING - 1 - i) % MS_RING];
        if (s->ms > now) continue;
        if (now - s->ms >= window || s->ms < since) break;  // older ones are older still
        *sx += s->dx;
        *sy += s->dy;
    }
}

// The mouse camera's floor: a slow mouse still reads as a real deflection. A stick shorter than MS_CAM_FLOOR scales up
// along its own direction (the mouse's, when the stick is centred), so a stick pushed the other way is never flipped.
static inline void ms_camera_floor(int32_t *rx, int32_t *ry, int32_t mx, int32_t my) {
    float x = (float)*rx, y = (float)*ry;
    if (x == 0 && y == 0) x = (float)mx, y = (float)my;
    const float len = ms_len(x, y);
    if (len <= 0 || len >= (float)MS_CAM_FLOOR) return;
    const float k = (float)MS_CAM_FLOOR / len;
    *rx = ms_i32(x * k);
    *ry = ms_i32(y * k);
}

// One SDL motion event; each axis is clamped to +-MS_MAX_DELTA so a warp or a spike cannot fling the stick.
static inline void mouse_sword_motion(MouseSword *m, float dx, float dy, uint64_t now_ms) {
    dx = ms_clampf(dx, (float)MS_MAX_DELTA);
    dy = ms_clampf(dy, (float)MS_MAX_DELTA);
    m->pend_x += dx;
    m->pend_y += dy;
    m->raw_dx += dx;
    m->raw_dy += dy;
    if (m->dragging) {
        m->drag_x += dx;
        m->drag_y += dy;
        ms_zig_track(&m->zig_x, dx);
        ms_zig_track(&m->zig_y, dy);
        m->drag_events++;
    }
    if (m->count) {
        MouseSample *last = &m->ring[(m->head + MS_RING - 1) % MS_RING];
        if (last->ms == now_ms) {
            last->dx += dx;
            last->dy += dy;
            return;
        }
    }
    // Samples in one ms merge, so a window holds at most one per ms: MS_RING must stay >= MS_SLASH_WINDOW_MS.
    // Only a non-monotonic now_ms (a clock that steps back) could still push the ring past that and drop the oldest.
    m->ring[m->head] = (MouseSample){now_ms, dx, dy};
    m->head = (m->head + 1) % MS_RING;
    if (m->count < MS_RING) m->count++;
}

static inline MouseOut mouse_sword_step(MouseSword *m, MouseBtns b, MouseCfg c, uint64_t now_ms) {
    MouseOut o = {0};
    // A bad sens (NaN, negative, inf from a hand-edited ini) must not reach the int cast: NaN/negative -> 0, cap at 8.
    c.sens = c.sens > 0 ? (c.sens > 8.0f ? 8.0f : c.sens) : 0;
    float dz = (c.deadzone_px > 0 && c.deadzone_px == c.deadzone_px)
                   ? ms_clampf(c.deadzone_px, MS_MAX_DEADZONE)
                   : MS_DEFAULT_DEADZONE;
    float snap = (c.diag_snap > 0 && c.diag_snap == c.diag_snap)
                     ? (c.diag_snap < MS_MIN_DIAG_SNAP ? MS_MIN_DIAG_SNAP
                        : c.diag_snap > MS_MAX_DIAG_SNAP ? MS_MAX_DIAG_SNAP : c.diag_snap)
                     : MS_DEFAULT_DIAG_SNAP;

    // The item wheel (R held) takes the mouse as a right stick, with or without the sword gestures.
    const bool wheel = b.wheel && (c.camera || c.combat);
    const bool point = b.point && (c.camera || c.combat);
    if (!c.combat) {
        b = (MouseBtns){0};  // also lets the edge state fall back so a re-enable starts clean
        m->queued_slash = false;
        m->seq_n = m->seq_i = 0;
        m->dragging = false;  // a drag cut short by turning combat off attacks with nothing
    }
    bool lmb_edge = b.lmb && !m->lmb, lmb_release = !b.lmb && m->lmb;
    bool mmb_edge = b.mmb && !m->mmb, rmb_edge = b.rmb && !m->rmb;
    m->lmb = b.lmb;
    m->mmb = b.mmb;
    m->rmb = b.rmb;

    if (mmb_edge && !wheel) {
        m->thrust_until = now_ms + MS_THRUST_MS;
        m->queued_slash = false;
        m->seq_n = m->seq_i = 0;
        if (now_ms < m->flick_start) {
            m->flick_until = m->flick_start = 0;
        }
    }
    if (c.rmb_bash && rmb_edge && !b.aim && now_ms >= m->bash_cooldown_until) {
        m->bash_until = now_ms + MS_BASH_MS;
        m->bash_cooldown_until = now_ms + MS_BASH_COOLDOWN_MS;
    }
    o.rstick_click = now_ms < m->thrust_until;
    o.lstick_click = c.combat && c.rmb_bash && now_ms < m->bash_until;
    o.zl = b.rmb;
    o.r = b.rmb && c.rmb_r;

    if (!wheel) m->wheel_open = false;
    if (b.aim || wheel) {
        // Aim / item wheel: motion since the last step moves a stick position clamped to the circle. 300 px = full
        // deflection when aiming; the wheel only needs a direction, so it takes MS_WHEEL_PX.
        const float k = c.sens * (float)MS_STICK / (wheel && !b.aim ? (float)MS_WHEEL_PX : 300.0f);
        if (wheel && !b.aim) {
            if (!m->wheel_open) {
                m->wheel_open = true;
                m->aim_x = m->aim_y = 0;
                m->dragging = false;
                m->queued_slash = false;
                m->seq_n = m->seq_i = 0;
            }
            m->aim_x += m->pend_x * k;
            m->aim_y -= m->pend_y * k;
            const float len = ms_len(m->aim_x, m->aim_y);
            if (len > (float)MS_STICK) {
                m->aim_x *= (float)MS_STICK / len;
                m->aim_y *= (float)MS_STICK / len;
            }
            m->pend_x = m->pend_y = 0;
            m->count = 0;
            m->raw_dx = m->raw_dy = 0;
            o.rx = ms_i32(m->aim_x);
            o.ry = ms_i32(m->aim_y);
            o.no_cam = o.no_look = true;
            o.use_item = false;
            m->wheel_until = now_ms + MS_WHEEL_HOLD_MS;
            return o;
        }
    }

    if (b.aim) {
        // Aim: motion since the last step moves a stick position clamped to the circle. 300 px = full deflection.
        const float k = c.sens * (float)MS_STICK / 300.0f;
        m->aim_x += m->pend_x * k;
        m->aim_y -= m->pend_y * k;
        float len = ms_len(m->aim_x, m->aim_y);
        if (len > (float)MS_STICK) {
            m->aim_x *= (float)MS_STICK / len;
            m->aim_y *= (float)MS_STICK / len;
        }
        m->pend_x = m->pend_y = 0;
        m->count = 0;  // the aim motion must not drive the camera once aim is released
        m->queued_slash = false;
        m->dragging = false;  // aiming owns LMB (use item): no drag, so no slash when it comes up
        m->seq_n = m->seq_i = 0;
        o.rx = ms_i32(m->aim_x);
        o.ry = ms_i32(m->aim_y);
        o.no_cam = true;
        o.no_look = true;  // the mouse is the stick now: the camera must not turn with it
        m->raw_dx = m->raw_dy = 0;
        o.use_item = b.lmb;
        return o;
    }
    if (now_ms < m->wheel_until) {
        // R just came up: the game picks the item with the stick where it is, so keep it for a moment.
        m->pend_x = m->pend_y = 0;
        m->count = 0;
        m->dragging = false;
        m->queued_slash = false;
        m->raw_dx = m->raw_dy = 0;
        o.rx = ms_i32(m->aim_x);
        o.ry = ms_i32(m->aim_y);
        o.no_cam = o.no_look = true;
        return o;
    }
    m->aim_x = m->aim_y = 0;
    // Sword pointing: the mouse moves a stick position (200 px = full), and the stick chases it at a limited speed. The
    // game reads a fast stick as a swing, so the stick is never allowed to move that fast, in or out of the mode: held
    // up it charges a skyward strike, held out it points the sword. The mouse buttons keep their other jobs (RMB
    // targets), the camera and the sword gestures are off.
    if (point || m->point_x != 0 || m->point_y != 0) {
        uint64_t dt = m->point_ms && now_ms > m->point_ms ? now_ms - m->point_ms : 0;
        if (dt > 50) dt = 50;
        m->point_ms = now_ms;
        if (point) {
            const float k = c.sens * (float)MS_STICK / (float)MS_POINT_PX;
            m->point_tx += m->pend_x * k;
            m->point_ty -= m->pend_y * k;
            const float len = ms_len(m->point_tx, m->point_ty);
            if (len > (float)MS_STICK) {
                m->point_tx *= (float)MS_STICK / len;
                m->point_ty *= (float)MS_STICK / len;
            }
        } else {
            m->point_tx = m->point_ty = 0;  // the mode ended: the stick eases back to centre
        }
        m->pend_x = m->pend_y = 0;
        float ex = m->point_tx - m->point_x, ey = m->point_ty - m->point_y;
        const float el = ms_len(ex, ey), step = (float)MS_STICK * (float)dt / (float)MS_POINT_RAMP_MS;
        if (el <= step) {
            m->point_x = m->point_tx;
            m->point_y = m->point_ty;
        } else {
            m->point_x += ex * step / el;
            m->point_y += ey * step / el;
        }
        m->dragging = m->queued_slash = false;
        m->count = 0;
        m->aim_x = m->aim_y = 0;
        m->raw_dx = m->raw_dy = 0;
        o.rx = ms_i32(m->point_x);
        o.ry = ms_i32(m->point_y);
        o.no_cam = o.no_look = true;
        if (!point && m->point_x == 0 && m->point_y == 0) m->point_ms = 0;
        return o;
    }
    m->aim_x = m->aim_y = m->pend_x = m->pend_y = 0;

    if (m->seq_i < m->seq_n && now_ms >= m->flick_until) {  // the next flick of a special move
        m->flick_x = m->seq_x[m->seq_i];
        m->flick_y = m->seq_y[m->seq_i];
        m->seq_i++;
        m->flick_start = m->flick_until + MS_SEQ_REST_MS;
        m->flick_until = m->flick_start + MS_FLICK_MS;
    }
    if (now_ms >= m->flick_until && m->queued_slash) {
        if (now_ms <= m->queued_until && now_ms >= m->thrust_until) {
            if (m->queued_x || m->queued_y) {
                m->flick_x = m->queued_x;
                m->flick_y = m->queued_y;
                m->flick_start = now_ms + MS_NEUTRAL_MS;
                m->flick_until = m->flick_start + MS_FLICK_MS;
            } else {
                m->thrust_until = now_ms + MS_THRUST_MS;
            }
        }
        m->queued_slash = false;
    }

    // Drag to slash: the press starts a line at the cursor, motion draws it, the release ends it. Only the line's
    // direction counts (not its length or speed): snapped to 8 directions, flicked on release. A line inside the
    // deadzone, a plain click, is a thrust.
    if (lmb_edge && !m->dragging) {
        m->dragging = true;
        m->drag_x = m->drag_y = 0;
        m->zig_x = m->zig_y = (MsZig){0};
        m->drag_events = 0;
        m->press_ms = now_ms;
    }
    if (lmb_release && m->dragging) {
        m->dragging = false;
        m->rel_x = m->drag_x, m->rel_y = m->drag_y, m->rel_dz = dz, m->rel_ms = now_ms - m->press_ms, m->rel_n++;
        m->rel_zx = m->zig_x.strokes, m->rel_zy = m->zig_y.strokes;
        int32_t sx, sy;
        ms_dir_vec(ms_resolve_dir(m->drag_x, m->drag_y, dz, snap), &sx, &sy);
        // Special moves: three quick strokes back and forth. Along the screen is the spin attack, up and down is the
        // fatal blow (the game checks that you are targeting); each stroke is one flick, in the order drawn.
        const bool zigged = now_ms - m->press_ms <= MS_ZIG_MAX_MS && now_ms >= m->flick_until;
        const bool zx = zigged && m->zig_x.strokes >= 3 && m->zig_x.strokes > m->zig_y.strokes;
        const bool zy = zigged && m->zig_y.strokes >= 3 && m->zig_y.strokes > m->zig_x.strokes;
        if (zx || zy) {
            for (int i = 0; i < 3; i++) {
                const int alt = (i & 1) ? -1 : 1;
                m->seq_x[i] = zx ? m->zig_x.first * alt : 0;
                m->seq_y[i] = zy ? -m->zig_y.first * alt : 0;  // (mouse up is -y, stick up is +y)
            }
            m->flick_x = m->seq_x[0];
            m->flick_y = m->seq_y[0];
            m->seq_n = 3, m->seq_i = 1;
            m->flick_start = now_ms + MS_NEUTRAL_MS;
            m->flick_until = m->flick_start + MS_FLICK_MS;
        } else if (now_ms < m->flick_until) {
            m->queued_slash = true;  // a swing still in flight: buffer this one (a thrust is (0, 0))
            m->queued_x = sx;
            m->queued_y = sy;
            m->queued_until = now_ms + MS_BUFFER_WINDOW_MS;
        } else if (sx || sy) {
            m->flick_x = sx;
            m->flick_y = sy;
            // The stick rests at centre first, so the game sees a new flick.
            m->flick_start = now_ms + MS_NEUTRAL_MS;
            m->flick_until = m->flick_start + MS_FLICK_MS;
        } else {
            m->thrust_until = now_ms + MS_THRUST_MS;
            o.rstick_click = true;
        }
    }
    // The swing resolves for a moment after the stick goes back to rest. The hand is usually still moving then, and
    // camera input (a synthesized L plus a stick) in that moment cancels the swing: the sword only twitches.
    const uint64_t swing_end = m->flick_until > m->thrust_until ? m->flick_until : m->thrust_until;
    const uint64_t quiet_until = swing_end ? swing_end + MS_SWING_LOCKOUT_MS : 0;
    if (now_ms < m->flick_until) {
        if (now_ms >= m->flick_start) {
            int32_t mag = (m->flick_x && m->flick_y) ? MS_DIAG : MS_STICK;
            o.rx = m->flick_x * mag;
            o.ry = m->flick_y * mag;
        }
        o.no_cam = true;  // resting and flicking alike: the camera must not add to either
    } else if (b.lmb) {
        o.no_cam = true;  // LMB held: the stick stays at centre while the drag is drawn, and the camera stays out
    } else if (now_ms < quiet_until) {
        o.no_cam = true;  // the swing is resolving: the camera stays out (see quiet_until)
    } else if (c.camera) {
        m->live_x = m->live_y = 0;
        // px over MS_CAM_WINDOW_MS is a velocity; 2 px/ms is full deflection, so full = sum * 32767 / (window * 2).
        float sx, sy;
        // Motion until a flick or thrust ended was that gesture, not a turn: counted, it lurches the camera after it.
        const uint64_t since = quiet_until > swing_end ? quiet_until : swing_end;
        ms_sum(m, now_ms, MS_CAM_WINDOW_MS, since, &sx, &sy);
        const float k = c.sens * (float)MS_STICK / (MS_CAM_WINDOW_MS * 2.0f);
        o.cam_rx = ms_i32(sx * k);
        o.cam_ry = ms_i32(-sy * k);
        o.look = (sx != 0 || sy != 0);   // camera motion present; deliberately no no_cam
    }
    o.no_look = b.lmb || now_ms < m->flick_until || now_ms < m->thrust_until || now_ms < quiet_until;
    if (o.no_look) m->raw_dx = m->raw_dy = 0;
    // RMB + LMB together: the shield (R) drops for the swing, ZL keeps the target; R returns once LMB is up.
    // The slash comes on release now, so the shield must stay down past the flick too: R coming back as the flick ends
    // cancels the swing.
    if (c.combat && (b.lmb || (m->flick_until && now_ms < m->flick_until + MS_SHIELD_LOCKOUT_MS))) o.r = false;
    return o;
}
