// The frame-generation scheduler (plan todo 10): the mode (Off / Auto / Fixed), the multiplier the maker and the
// present slots allow, the idle release, and the frame pacing rules, in a pure core that needs no Vulkan
// (builder/crates/repotests/tests/ctests.rs compiles tools/test_framegen_sched.c against this header alone), and a thin Vulkan
// side in framegen_sched.c that owns the maker's resources and hands its made frames to the presenter.
//
// Invariants, all of them checked by the pure core or by the presenter it drives:
// - a game frame always presents its real frame first; made frames follow, one window image each, in order. No made
//   frame is ever presented without the real frame in front of it (framegen_present_count returns 0 rather than drop
//   the real one, and presenter_present_frames' first present is always the picture).
// - while a maker runs the swapchain is FIFO (device.c present_mode): the display shows every queued image in order,
//   so a made frame is never dropped by a MAILBOX present.
// - Auto needs refresh headroom over the game's cadence (the game paces itself at 60 Hz); without it Auto is Off and
//   says why, which is what a 60 Hz player must see instead of a broken picture.
// - the multiplier is capped by the maker's own maximum and by the image budget (PRESENT_SLOTS_MAX window images),
//   with one reason line.
// - a mode, display-refresh or multiplier change, a re-present, the menu, a resize, a swapchain recreation and a
//   dynamic-resolution step reset the maker's history and record no made frame that frame.
// - after FRAMEGEN_IDLE_PRESENTS presents in a row with frame generation off, the maker's images and pipelines are
//   released (Longshot's framegen_idle.h: kIdlePresents, credited below).
#pragma once
#include <stdbool.h>
#include <stdint.h>
#include "present_slots.h"  // PRESENT_SLOTS_MAX: the image budget

// settings.h FRAMEGEN_*: the stored value. 1 is Auto, 2..8 a fixed made-frames multiplier.
enum { FRAMEGEN_SETTING_OFF = 0, FRAMEGEN_SETTING_AUTO = 1 };

// Longshot's gpu/vk/framegen_idle.h (GPL-3.0, used here under MIT with the copyright owner's permission):
// kIdlePresents = 120, about two seconds at 60 Hz. A present that recorded made frames counts as on whatever the row
// says by then: its set is busy until the display thread shows it. Longshot's frame generation idle rule.
#define FRAMEGEN_IDLE_PRESENTS 120

// The image budget: one window image per present, and the presenter holds PRESENT_SLOTS_MAX of them. An 8x maker's
// seven made frames plus the real one fit exactly.
#define FRAMEGEN_IMAGE_BUDGET PRESENT_SLOTS_MAX

// LARECOMP_INTERP: unset follows the saved setting, "off"/"0" forces it off, "on" forces it on (the saved mode, or
// Auto when the setting is Off), "measure" is the presenter diagnostic of plan todo 5 (no made frames: every present
// after the first is the real picture again). Anything else follows the setting, with one log line.
typedef enum {
    FRAMEGEN_ENV_SETTING = 0,
    FRAMEGEN_ENV_OFF,
    FRAMEGEN_ENV_ON,
    FRAMEGEN_ENV_MEASURE,
    FRAMEGEN_ENV_BAD,  // an unknown value: the caller logs it once and uses the setting
} FrameGenEnv;

static inline bool framegen_streq(const char *a, const char *b) {  // (case-insensitive: an env value's case is free)
    while (*a && *b) {
        if ((*a | 32) != (*b | 32)) return false;  // (ASCII letters and digits only reach here)
        a++, b++;
    }
    return !*a && !*b;
}

static inline FrameGenEnv framegen_env_of(const char *v) {
    if (!v || !*v) return FRAMEGEN_ENV_SETTING;
    if (framegen_streq(v, "off") || framegen_streq(v, "0")) return FRAMEGEN_ENV_OFF;
    if (framegen_streq(v, "on") || framegen_streq(v, "1")) return FRAMEGEN_ENV_ON;
    if (framegen_streq(v, "measure")) return FRAMEGEN_ENV_MEASURE;
    return FRAMEGEN_ENV_BAD;
}

// The scheduler's per-frame input (the Vulkan side fills it from the settings, the display and the frame's events).
typedef struct {
    int setting;      // g_settings.framegen: 0 Off, 1 Auto, 2..8 fixed
    int maker_cap;    // the maker's own maximum multiplier (2..8); < 2: no maker can run
    int image_budget; // window images one game frame may present (FRAMEGEN_IMAGE_BUDGET)
    int game_hz;      // the game's cadence (its frame pacing target, 60 with Auto)
    int display_hz;   // the display's refresh (0: unknown)
    bool blocked;     // this frame must show the real frame only (re-present, menu, loading, a dynres step, ...)
} FrameGenRequest;

typedef struct {
    bool active;      // the mode is on and a maker can run: the owner's picture path is used
    bool enabled;     // made frames may be recorded this frame
    int multiplier;   // window images per game frame while enabled (1 otherwise)
    int made;         // multiplier - 1
    bool reset;       // the maker's history belongs to a scene that is gone: drop it
    const char *why;  // one short line when off or cut (NULL: nothing to say)
} FrameGenPlan;

// The previous decision, so a change of mode, effective multiplier or display refresh resets the maker and makes this
// frame the real one only (the first call never does: last_setting < 0).
typedef struct {
    int last_setting;     // -1: never asked
    int last_multiplier;  // -1: never asked
    int last_display_hz;
} FrameGenState;

static inline void framegen_state_init(FrameGenState *st) {
    st->last_setting = -1;
    st->last_multiplier = -1;
    st->last_display_hz = 0;
}

// The frame's plan. Pure: a function of the request and the previous call's state (no clocks, no waiting).
static inline FrameGenPlan framegen_plan(FrameGenState *st, const FrameGenRequest *r) {
    FrameGenPlan p = {0};
    p.multiplier = 1;
    int setting = r->setting;
    if (setting <= 0) {
        if (st->last_setting > 0) p.reset = true;  // (turned off: the history is not the next run's)
        st->last_setting = 0, st->last_multiplier = 1, st->last_display_hz = r->display_hz;
        return p;
    }
    if (r->maker_cap < 2) {
        p.why = "no frame generation maker can run on this device";
        st->last_setting = setting, st->last_multiplier = 1, st->last_display_hz = r->display_hz;
        return p;
    }
    const bool auto_mode = setting == FRAMEGEN_SETTING_AUTO;
    const bool had_prev = st->last_setting >= 0;
    int want = setting, cap_why = 0;
    if (auto_mode) {
        if (r->game_hz < 1 || r->display_hz < 24) {
            p.why = "the display refresh is unknown";
            p.reset = had_prev && (setting != st->last_setting || r->display_hz != st->last_display_hz);
            st->last_setting = setting, st->last_multiplier = 1, st->last_display_hz = r->display_hz;
            return p;
        }
        // As many window images as the display fits between two game frames, rounded down: a present cadence over the
        // display's refresh (90 fps on 144 or 240 Hz, rounded up) falls behind every vblank (presents late, uneven).
        want = r->display_hz / r->game_hz;
        if (want < 2) {
            p.why = "no refresh headroom (the game runs at 60 Hz)";
            p.reset = had_prev && (setting != st->last_setting || r->display_hz != st->last_display_hz ||
                                   st->last_multiplier != 1);
            st->last_setting = setting, st->last_multiplier = 1, st->last_display_hz = r->display_hz;
            return p;
        }
    }
    int multiplier = want;
    if (multiplier > r->maker_cap) {
        multiplier = r->maker_cap;
        cap_why = 1;  // the maker's cap
    }
    int budget = r->image_budget >= 1 ? r->image_budget : 1;
    if (multiplier > budget) {
        multiplier = budget;
        cap_why = 2;  // the image budget
    }
    if (multiplier < 2) {
        p.why = "the image budget holds one window image";
        st->last_setting = setting, st->last_multiplier = multiplier, st->last_display_hz = r->display_hz;
        return p;
    }
    p.active = true;
    p.enabled = true;
    p.multiplier = multiplier;
    p.made = multiplier - 1;
    if (cap_why == 1) p.why = "the maker's maximum caps this multiplier";
    else if (cap_why == 2) p.why = "the image budget caps this multiplier";
    // A change of mode, of the effective multiplier or of the display's cadence: the history is not the new mode's.
    if (st->last_setting >= 0 &&
        (setting != st->last_setting || multiplier != st->last_multiplier || r->display_hz != st->last_display_hz)) {
        p.enabled = false;
        p.multiplier = 1;
        p.made = 0;
        p.reset = true;
        p.why = "a frame generation change resets it";
    }
    st->last_setting = setting, st->last_multiplier = multiplier, st->last_display_hz = r->display_hz;
    if (r->blocked && p.active) {
        // The frame shows something the history does not describe (a re-present, the menu, a loading frame, a resize,
        // a dynamic-resolution step): reset it and record nothing. Not a "why": it repeats while it lasts.
        p.enabled = false;
        p.multiplier = 1;
        p.made = 0;
        p.reset = true;
    }
    return p;
}

// Present frames of one game frame, the real picture first: `slots` window images, `made` made frames asked for.
// 0 when the real frame has no window image (nothing is shown rather than a made frame without its real frame).
static inline int framegen_present_count(int slots, int made, const char **why) {
    if (why) *why = 0;
    if (slots < 1) {
        if (why) *why = "no window image for the real frame";
        return 0;
    }
    if (made < 0) made = 0;
    if (1 + made > slots) {
        if (why) *why = "not enough window images for the made frames";
        return slots;
    }
    return 1 + made;
}

// Longshot's framegen_idle_rule (see FRAMEGEN_IDLE_PRESENTS): presents in a row with frame generation off, reset by
// a present that was on or recorded made frames; released once the count reaches FRAMEGEN_IDLE_PRESENTS.
typedef struct {
    uint32_t off;       // presents in a row off
    bool has_images;    // the maker holds images (a release has something to release)
} FrameGenIdle;

static inline void framegen_idle_init(FrameGenIdle *i) { i->off = 0; i->has_images = false; }

static inline void framegen_idle_step(FrameGenIdle *i, bool on_now, bool recorded) {
    i->off = (on_now || recorded) ? 0 : i->off + 1;
}

static inline bool framegen_idle_release_due(const FrameGenIdle *i) {
    return i->has_images && i->off >= FRAMEGEN_IDLE_PRESENTS;
}

// ---- the Vulkan side (framegen_sched.c) ----
// ---- menu's three-way choice <-> the stored value (0 Off, 1 Auto, 2..8 fixed) ----
// Lives here, beside the caps the row reads, so the mapping has one home and a test can call it.
static inline int framegen_menu_mode(int value)
{
    return value <= 0 ? 0 : value == 1 ? 1 : 2;
}
static inline int framegen_menu_value(int mode, int prev)
{
    return mode <= 0 ? 0 : mode == 1 ? 1 : (prev > 1 ? prev : 2);
}

#ifndef FRAMEGEN_SCHED_PURE_ONLY
#include "vk.h"

// device.c fills these at create_device: VK_KHR_push_descriptor, through which the FSR 3.1 passes push every
// descriptor (frameinterp_capable refuses a device without it).
extern bool framegen_push_descriptor;
extern PFN_vkCmdPushDescriptorSetKHR framegen_push_descriptor_set;
extern uint32_t framegen_max_push_descriptors;

// The scene inputs a maker interpolates between: exec.c's motion capture hands them once a rendered frame, before the
// present (a frame's depth and motion are the game's own render-size images; projection is the camera's clip-space
// matrix, row-major, as motion_capture got it from the scene UBO). The scheduler keeps the copy of the frame the
// maker last saw; this is only the current frame's half of the pair.
typedef struct {
    VkImageView depth;
    VkImageView motion;
    uint32_t render_width, render_height;
    float projection[16];   // view-projection, row-major, NVN clip depth (-1..1)
    float jitter[2];        // this frame's camera jitter in render pixels
    float motion_scale[2];  // motion to render pixels (1: the vectors are already in them)
    float frame_time_ms;
    bool reset;             // no world draw / a cut: this frame has no predecessor scene
} FrameGenScene;

typedef struct {
    int setting;       // g_settings.framegen
    int display_hz;    // the display's refresh (0: unknown)
    int game_hz;       // the game's cadence (rt_fps_target, 60 with Auto)
    bool blocked;      // re-present, menu, loading, ...
    bool scene_reset;  // the caller saw a cut/load/resize this frame
} FrameGenFrameIn;

typedef struct {
    bool presenter;   // compose into the presenter's picture (the mode is on and a maker can run)
    bool make;        // record made frames this frame
    int multiplier;   // window images planned (1: the real frame only)
    bool reset;       // the maker's history must go
    const char *why;  // one short line, logged when it changes (NULL: nothing to say)
} FrameGenFrame;

// One frame maker. The scheduler owns the mode, caps, resets, idle release and presents; a maker owns its resources
// and records its made frames. FI is the maker below; DLSS-G (todo 16) is another one, first in the table.
typedef struct {
    const char *name;  // "AMD FSR 3.1", "NVIDIA DLSS-G"
    int cap;           // the maker's own maximum multiplier (2..8)
    bool (*init)(void);
    void (*reset)(void);
    void (*release)(void);
    // Records `count` made frames between the frame before and this one; returns how many it made (0: none).
    uint32_t (*record)(VkCommandBuffer cb, VkImage color, VkImageView color_view, VkFormat format, uint32_t width,
                       uint32_t height, const FrameGenScene *scene, uint64_t sequence, bool reset, uint32_t count);
    VkImage (*made)(uint32_t i);
} FrameGenMaker;

// Called once after create_device (probes the makers and reads LARECOMP_INTERP). Idempotent.
void framegen_sched_init(void);
// The scheduling decision for this game frame, before vk_frame_begin chooses the presenter path.
FrameGenFrame framegen_sched_begin_frame(const FrameGenFrameIn *in);
// exec.c's post_process hands this frame's scene (see FrameGenScene). Ignored while no maker runs.
void framegen_sched_scene(const FrameGenScene *s);
// Whether the maker needs the scene this frame (exec.c's motion_on() ORs this in: FI needs the motion vectors).
bool framegen_sched_wants_scene(void);
// The maker's history is invalid: re-present / menu / resize / swapchain recreation / dynamic-resolution step.
void framegen_sched_reset(const char *why);
// Records the planned made frames into the frame maker's submission (device.c opens it with vk_framegen_cmd and
// drains the recorder first; the maker's passes are raw vkCmd* calls). `made` receives the made images in present
// order. Returns how many were made (0: the real frame only).
uint32_t framegen_sched_record(VkCommandBuffer cb, VkImage color, VkImageView color_view, VkFormat format,
                               uint32_t width, uint32_t height, const VkImage **made);
// One present happened: `recorded` when this frame recorded made frames (the idle release).
void framegen_sched_note_present(bool recorded);
// While a maker runs the swapchain must present in FIFO (never MAILBOX dropping made frames). Asks with the current
// display refresh, so create_swapchain/present_mode can decide before the first frame.
bool framegen_sched_wants_wait_present(int game_hz, int display_hz);
// The maker in use ("AMD FSR 3.1"), or "" when none can run. For the log and the menu row (todo 13).
const char *framegen_sched_maker(void);
// True once the maker probe has run, so the menu can tell "cannot run" from "not asked yet".
bool framegen_sched_probed(void);
#endif
