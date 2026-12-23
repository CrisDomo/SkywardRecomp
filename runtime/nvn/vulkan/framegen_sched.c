// The frame-generation scheduler's Vulkan side (plan todo 10; the pure half is framegen_sched.h). It owns nothing of
// the game's: the presenter owns the picture and the window images, and a maker (the FrameGenMaker table below) owns
// its interpolation resources. What it owns is the decision - the mode, the multiplier the maker and the image budget
// allow, the reset rules and the idle release - and the per-frame flow:
//
//   framegen_sched_begin_frame   (backend_present_now, before vk_frame_begin) -> the presenter path?
//   framegen_sched_scene         (exec.c's post_process, once a rendered frame) -> the maker's scene inputs
//   framegen_sched_record        (vk_frame_end, after the picture is drawn) -> the made frames, into the picture's
//                                submission, so the presenter's copies wait on the same timeline value
//   framegen_sched_note_present  (backend_present_now, after the present) -> the idle release
//
// Maker precedence is the table's order: DLSS-G first when its runtime can run (todo 16 adds that row), FI otherwise.
// On any failure the caller shows the real frame only - record returns 0 and nothing is queued after it.
//
// LARECOMP_INTERP_FAIL=1 (test hook, the plan's verify-only maker failure): every record returns 0, one line, the
// real frame only - the fallback path an owner QA run sees when a maker actually breaks.
#include <stdlib.h>
#include <string.h>

#include "../../rt.h"  // LOG
#include "../../settings.h"
#include "framegen_sched.h"
#include "frameinterp.h"
#include "record.h"

bool framegen_push_descriptor;
PFN_vkCmdPushDescriptorSetKHR framegen_push_descriptor_set;
uint32_t framegen_max_push_descriptors;

static struct {
    bool inited;
    FrameGenEnv env;              // LARECOMP_INTERP
    FrameGenState plan;           // the pure mode state
    FrameGenIdle idle;
    const FrameGenMaker *maker;   // selected once (the first whose init says yes)
    bool maker_tried;
    FrameGenFrame frame;          // this frame's decision
    FrameGenScene scene;          // this frame's scene inputs, when framegen_sched_scene brought them
    bool scene_valid;
    bool scene_prev;              // the frame before had one (a gap resets the sequence)
    uint64_t sequence;            // frames handed to the maker, in a row
    bool reset_pending;           // a re-present / menu / resize / swapchain / dynres step: the history goes
    const char *reset_why;
    VkImage made[PRESENT_SLOTS_MAX];  // the images record handed out, in present order
    bool fail_injected;           // LARECOMP_INTERP_FAIL
    int zero_run;                 // make frames in a row the maker made nothing of (a real failure after 5)
    bool maker_dead;              // the maker failed: Off with the reason, the real frame only
    const char *dead_why;
} fg;

// ---- the FI maker (AMD FSR 3.1, Longshot's port; frameinterp.c) ----

static FrameInterpSpan fi_host_transient(uint64_t size, uint64_t align) {
    VkSpan s = vk_transient(size, align);
    return (FrameInterpSpan){s.buf, s.off, s.ptr};
}

static bool fi_maker_init(void) {
    // frameinterp_init keeps the host by pointer: it lives as long as the process.
    static FrameInterpHost host;
    if (!framegen_push_descriptor || !framegen_push_descriptor_set) {
        LOG("[framegen] the device has no VK_KHR_push_descriptor, which the FSR 3.1 passes need\n");
        return false;
    }
    host = (FrameInterpHost){.physical = g_vk.phys, .device = g_vk.dev, .queue = g_vk.queue,
                             .queue_family = g_vk.qfam, .allocator = g_vk.vma, .pipeline_cache = g_vk.pcache,
                             .push_descriptor = framegen_push_descriptor,
                             .cmd_push_descriptor_set = framegen_push_descriptor_set,
                             .max_push_descriptors = framegen_max_push_descriptors,
                             .transient = fi_host_transient, .defer_image = vk_defer_image,
                             .defer_view = vk_defer_view};
    if (!frameinterp_init(&host)) return false;
    return frameinterp_capable();  // (its own probe and one line: formats, features, push descriptors)
}

static void fi_maker_reset(void) { frameinterp_reset(); }

static void fi_maker_release(void) { frameinterp_release(); }

static uint32_t fi_maker_record(VkCommandBuffer cb, VkImage color, VkImageView color_view, VkFormat format,
                                uint32_t width, uint32_t height, const FrameGenScene *scene, uint64_t sequence,
                                bool reset, uint32_t count) {
    FrameInterpInputs in = {0};
    in.color = color_view;
    in.color_image = color;
    in.color_format = format;
    in.width = width;
    in.height = height;
    in.depth = scene->depth;
    in.motion = scene->motion;
    in.render_width = scene->render_width;
    in.render_height = scene->render_height;
    in.motion_scale[0] = scene->motion_scale[0];
    in.motion_scale[1] = scene->motion_scale[1];
    in.jitter[0] = scene->jitter[0];
    in.jitter[1] = scene->jitter[1];
    if (!frameinterp_camera_from_projection(scene->projection, &in.camera)) return 0;  // (no scene camera this frame)
    in.frame_time_ms = scene->frame_time_ms;
    in.reset = reset || scene->reset;
    in.sequence = sequence;
    float times[FRAMEINTERP_MAX_MADE];  // the made frames' places between the frame before and this one
    for (uint32_t i = 0; i < count && i < FRAMEINTERP_MAX_MADE; i++) times[i] = (float)(i + 1) / (float)(count + 1);
    return frameinterp_generate(cb, &in, times, count);
}

static VkImage fi_maker_made(uint32_t i) { return frameinterp_made_image(i); }

// Maker precedence (todo 16 adds DLSS-G above FI): the first whose init says yes.
static const FrameGenMaker makers[] = {
    {"AMD FSR 3.1", FRAMEINTERP_MAX_MADE + 1, fi_maker_init, fi_maker_reset, fi_maker_release, fi_maker_record,
     fi_maker_made},
};

// The setting the env leaves in force (LARECOMP_INTERP=on means the saved mode, or Auto when the setting is Off).
static int fg_effective_setting(int setting) {
    if (fg.env == FRAMEGEN_ENV_OFF) return 0;
    if (fg.env == FRAMEGEN_ENV_ON && setting <= 0) return FRAMEGEN_SETTING_AUTO;
    return setting;
}

// Whether this run may want a maker at all: a default run (setting Off, no env) probes none and logs nothing, so it is
// exactly today's run; the setting turned on later (the Frame generation row, todo 13) probes then.
static bool fg_should_probe(void) {
    if (fg.env == FRAMEGEN_ENV_OFF || fg.env == FRAMEGEN_ENV_MEASURE) return false;
    return fg.env == FRAMEGEN_ENV_ON || g_settings.framegen > 0;
}

static void fg_select_maker(void) {
    if (fg.maker_tried) return;
    fg.maker_tried = true;
    for (uint32_t i = 0; i < sizeof makers / sizeof makers[0]; i++)
        if (makers[i].init()) {
            fg.maker = &makers[i];
            break;
        }
    LOG("[framegen] %s%s\n", fg.maker ? fg.maker->name : "off",
        fg.maker ? " ready" : ": no frame generation maker can run on this device");
}

static void fg_init(void) {
    if (fg.inited) return;
    fg.inited = true;
    framegen_state_init(&fg.plan);
    framegen_idle_init(&fg.idle);
    fg.env = framegen_env_of(getenv("LARECOMP_INTERP"));
    if (fg.env == FRAMEGEN_ENV_BAD) {
        const char *e = getenv("LARECOMP_INTERP");
        LOG("[framegen] LARECOMP_INTERP=%s: not on/off/measure; the frame generation setting is used\n", e ? e : "");
        fg.env = FRAMEGEN_ENV_SETTING;
    }
    fg.fail_injected = getenv("LARECOMP_INTERP_FAIL") && atoi(getenv("LARECOMP_INTERP_FAIL"));
    if (fg_should_probe()) fg_select_maker();
}

void framegen_sched_init(void)
{
    fg_init();
    // The Video row has to know whether a maker can run BEFORE the player turns frame generation on, and the
    // menu disables itself when none can. Probing here is nearly free: frameinterp_init only records the
    // device, its buffers are made on the first record.
    fg_select_maker();
}

FrameGenFrame framegen_sched_begin_frame(const FrameGenFrameIn *in) {
    fg_init();
    if (!fg.maker && fg_should_probe()) fg_select_maker();  // (the setting was turned on after start)
    fg.frame = (FrameGenFrame){0};
    if (fg.env == FRAMEGEN_ENV_MEASURE) return fg.frame;  // (measure is device.c's own diagnostic)
    FrameGenRequest r = {.setting = fg_effective_setting(in->setting),
                         .maker_cap = fg.maker ? fg.maker->cap : 0,
                         .image_budget = FRAMEGEN_IMAGE_BUDGET,
                         .game_hz = in->game_hz > 0 ? in->game_hz : 60,
                         .display_hz = in->display_hz,
                         .blocked = in->blocked || in->scene_reset};
    FrameGenPlan p = framegen_plan(&fg.plan, &r);
    // A reset the device saw outside the plan (a resize, a swapchain recreation, a dynres step): the frame it
    // happened on shows the real frame only, and the maker's history goes before the next record.
    if (fg.reset_pending) {
        p.reset = true;
        p.enabled = false;
        p.multiplier = 1;
        p.made = 0;
        static const char *last;
        if (fg.reset_why && fg.reset_why != last) {
            LOG("[framegen] %s: frame generation resets\n", fg.reset_why);
            last = fg.reset_why;
        }
        if (fg.maker) fg.maker->reset();
        fg.reset_pending = false;
        fg.scene_prev = false;  // (the next record starts the history over)
    }
    fg.frame.presenter = p.active;
    fg.frame.make = p.enabled;
    fg.frame.multiplier = p.multiplier;
    fg.frame.reset = p.reset;
    fg.frame.why = p.why;
    if (p.reset && fg.maker) fg.maker->reset();  // (a mode change: the history is not the new mode's)
    if (fg.maker_dead) {
        // The maker returned nothing with a scene five frames in a row: it cannot run here. Off, with one reason,
        // rather than a presenter path that costs a submission every frame for nothing.
        fg.frame.presenter = false;
        fg.frame.make = false;
        fg.frame.multiplier = 1;
        fg.frame.why = fg.dead_why;
    }
    if (!fg.frame.presenter) fg.scene_valid = false;
    return fg.frame;
}

void framegen_sched_scene(const FrameGenScene *s) {
    if (!fg.inited || !s) return;
    fg.scene = *s;
    fg.scene_valid = s->depth && s->motion && s->render_width && s->render_height;
}

bool framegen_sched_wants_scene(void) {
    fg_init();
    return fg.env != FRAMEGEN_ENV_MEASURE && fg.env != FRAMEGEN_ENV_OFF && fg.maker && fg.frame.presenter;
}

void framegen_sched_reset(const char *why) {
    if (!fg.inited) return;
    fg.reset_pending = true;
    fg.reset_why = why;
}

uint32_t framegen_sched_record(VkCommandBuffer cb, VkImage color, VkImageView color_view, VkFormat format,
                               uint32_t width, uint32_t height, const VkImage **made) {
    if (made) *made = fg.made;
    memset(fg.made, 0, sizeof fg.made);
    if (!fg.frame.make || !fg.maker) return 0;
    if (fg.fail_injected) {
        static int logged;
        if (logged++ < 3) LOG("[framegen] the frame maker failed (LARECOMP_INTERP_FAIL): the real frame only\n");
        fg.scene_valid = false;
        return 0;
    }
    if (!fg.scene_valid) {
        // No world draw this frame (a loading screen, a menu page, the start screen): there is no pair to
        // interpolate between. The next frame with a scene starts the history over.
        fg.scene_prev = false;
        return 0;
    }
    {   // No scene camera this frame (the title screen's 2D scene, a menu): nothing to interpolate either, and not a
        // maker failure (counting it killed frame generation for the rest of the session at the title screen).
        FrameInterpCamera cam;
        if (!frameinterp_camera_from_projection(fg.scene.projection, &cam)) {
            fg.scene_prev = false;
            return 0;
        }
    }
    // A frame was skipped between two records (blocked, no scene, the maker off): the sequence is not consecutive,
    // so the maker's kept frame is not this one's predecessor.
    const bool reset = fg.frame.reset || !fg.scene_prev;
    uint32_t count = (uint32_t)(fg.frame.multiplier - 1);
    if (count > PRESENT_SLOTS_MAX - 1) count = PRESENT_SLOTS_MAX - 1;
    uint32_t n = fg.maker->record(cb, color, color_view, format, width, height, &fg.scene, fg.sequence, reset, count);
    if (n > count) n = count;
    if (n == 0 && !reset) {
        if (++fg.zero_run >= 5 && !fg.maker_dead) {
            fg.maker_dead = true;
            fg.dead_why = "the frame maker failed; the real frame only";
            LOG("[framegen] %s made no frame five game frames in a row; frame generation is off\n", fg.maker->name);
            fg.maker->release();
            framegen_idle_init(&fg.idle);
            fg.sequence = 0;
            fg.scene_prev = false;
        }
    } else if (n > 0) {
        fg.zero_run = 0;
    }
    for (uint32_t i = 0; i < n && i < PRESENT_SLOTS_MAX; i++) fg.made[i] = fg.maker->made(i);
    fg.sequence++;
    fg.scene_prev = true;
    fg.idle.has_images = true;  // (the maker holds frames and history now: the idle release has something to drop)
    fg.scene_valid = false;     // (one record consumes one scene: the next frame must bring its own)
    return n;
}

void framegen_sched_note_present(bool recorded) {
    if (!fg.inited) return;
    framegen_idle_step(&fg.idle, fg.frame.presenter, recorded);
    if (!framegen_idle_release_due(&fg.idle)) return;
    if (fg.maker) fg.maker->release();
    LOG("[framegen] %d presents off: the maker's images are released\n", FRAMEGEN_IDLE_PRESENTS);
    framegen_idle_init(&fg.idle);
    fg.sequence = 0;
    fg.scene_prev = false;
}

bool framegen_sched_wants_wait_present(int game_hz, int display_hz) {
    fg_init();
    if (!fg.maker && fg_should_probe()) fg_select_maker();
    if (fg.env == FRAMEGEN_ENV_MEASURE || fg.env == FRAMEGEN_ENV_OFF || !fg.maker || fg.maker_dead) return false;
    FrameGenRequest r = {.setting = fg_effective_setting(g_settings.framegen), .maker_cap = fg.maker->cap,
                         .image_budget = FRAMEGEN_IMAGE_BUDGET, .game_hz = game_hz > 0 ? game_hz : 60,
                         .display_hz = display_hz, .blocked = false};
    FrameGenState st = fg.plan;  // (a scratch copy: this question must not move the mode state)
    FrameGenPlan p = framegen_plan(&st, &r);
    return p.active;  // (the mode asks for made frames on this display: FIFO, never MAILBOX dropping them)
}

bool framegen_sched_probed(void) { return fg.maker_tried; }

const char *framegen_sched_maker(void) { return fg.maker ? fg.maker->name : ""; }
