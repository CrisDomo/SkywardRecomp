// Widescreen: the renderer sets the wide factor (output aspect / 16:9) each frame; SS's culling frustums widen with it
// (builder/crates/sem/src/patches.rs G3D_CULL_ASPECT_SITE / ACTOR_CULL_ASPECT_SITE).
#include "../game_addresses.h"
#include <string.h>
#include <math.h>
#include <stdbool.h>
#include <stdlib.h>

#include "../hle.h"
#include "../platform.h"
#include "../settings.h"
#include "widescreen_hud.h"

bool widescreen_allowed(void);
static float g_wide = 1.0f;  // output aspect divided by 16:9 (1 = normal)

void widescreen_set_factor(float f) { g_wide = f; }

// Effects drawn as a mesh around the camera, sized to cover a 16:9 view: with the widened camera their outer edge
// shows (Mysterious Woods fog ring: a hard-edged oval at 32:9, a stray cloud piece at the far left). Their draws
// get a viewport widened by the widescreen factor (centred), so they cover the window as they cover 16:9.
// Identified by fragment shader hash (both backends hash the shader code the same way).
float widescreen_effect_stretch(uint64_t fs_hash) {
    static const uint64_t k[] = {
        0xffad3b2d795231a7ull,  // Mysterious Woods fog ring (Field 06C...; found 2026-10-09 by skipping shaders)
        0xd66b33b13b2eac29ull,  // Mysterious Woods haze layer
        0x1372d4fe34dd4bb4ull,  // Mysterious Woods light-shaft boxes (their sides: vertical streaks at the far left)
    };
    if (g_wide <= 1.0f) return 1.0f;
    for (size_t i = 0; i < sizeof k / sizeof k[0]; i++)
        if (k[i] == fs_hash) return g_wide;
    return 1.0f;
}

// Untextured quads drawn with a full-screen viewport are taken for fades and flashes and fill the window
// (runtime/nvn/renderer.m), but a layout pane draws that way too, whatever its size: the speaker-less message box's
// dark band (622x46 behind the rounded box, "Wow! This looks pretty heavy!...") came out stretched to the window's
// width, two dark bars beside the box at 32:9 (user 2026-10-20). A layout (ui2d) draw's vertex uniforms hold the
// projection (floats 0-15), the pane's model-view rows (16-27) and its rect (132-135: width, height, left, top; y up):
// true when they describe a pane that doesn't cover the screen (such a draw stays in the 16:9 box).
// A layout pane's horizontal extent in the 16:9 image's clip space (-1 left .. 1 right); false when the uniforms aren't
// a layout (ui2d) draw's.
static bool ui_pane_extent(const float *u, uint64_t size, float *x_lo, float *x_hi, float *y_lo, float *y_hi) {
    if (!u) return false;
    if (u[15] != 1 || u[12] != 0 || u[13] != 0 || !(u[0] > 0) || u[5] == 0) return false;  // (orthographic projection)
    if (size != 560) return false;
    float w = u[132], h = u[133], l = u[134], t = u[135];
    if (!(w > 0) || !(h > 0) || !(w < 1e5f) || !(h < 1e5f)) return false;
    float lo[2] = {1e9f, 1e9f}, hi[2] = {-1e9f, -1e9f};
    for (int i = 0; i < 4; i++) {
        float x = l + (i & 1 ? w : 0), y = t - (i & 2 ? h : 0);
        float X = u[16] * x + u[17] * y + u[19], Y = u[20] * x + u[21] * y + u[23], Z = u[24] * x + u[25] * y + u[27];
        float n[2] = {u[0] * X + u[1] * Y + u[2] * Z + u[3], u[4] * X + u[5] * Y + u[6] * Z + u[7]};
        for (int k = 0; k < 2; k++) lo[k] = fminf(lo[k], n[k]), hi[k] = fmaxf(hi[k], n[k]);
    }
    *x_lo = lo[0], *x_hi = hi[0], *y_lo = lo[1], *y_hi = hi[1];
    return true;
}

bool widescreen_ui_pane_partial(const float *u, uint64_t size) {
    float xl, xh, yl, yh;
    if (!ui_pane_extent(u, size, &xl, &xh, &yl, &yh)) return false;
    return xl > -0.99f || xh < 0.99f || yl > -0.99f || yh < 0.99f;
}

// What the rule did, for the log: every 10 s while the setting is on and the window is wider than 16:9, one line.
static void hud_census(int kind) {
    static int n[4];
    static uint64_t last_ns;
    __atomic_fetch_add(&n[kind], 1, __ATOMIC_RELAXED);
    uint64_t now = plat_now_ns();
    if (!last_ns) last_ns = now;
    if (now - last_ns < 10000000000ull) return;
    LOG("[hud] last %.0f s, boxed UI draws: %d moved, %d drawn on to the edge, %d stayed, %d not a layout pane\n",
        (double)(now - last_ns) / 1e9, n[0], n[1], n[2], n[3]);
    memset(n, 0, sizeof n);
    last_ns = now;
}

// HUD at the screen edges (the setting): where the 16:9 box goes for one boxed UI draw (widescreen_hud.h widescreen_hud_box).
// u, size: the vertex uniforms; verts .. count: the draw's vertices (count 0: not known); wide: window width / box width.
// false: as it is.
bool widescreen_hud_place(const float *u, uint64_t size, const uint8_t *verts, uint32_t stride, uint32_t count, uint64_t frame,
                          float wide, float *lo, float *hi) {
    if (!g_settings.hud_edges || !widescreen_allowed() || wide <= 1.005f) return false;
    static long log_frame = -1;  // LARECOMP_LOG_HUD=<frame>: every boxed UI draw of that frame
    if (log_frame < 0) log_frame = ENV("LARECOMP_LOG_HUD") ? atol(ENV("LARECOMP_LOG_HUD")) : 0;
    const bool say = log_frame > 0 && (uint64_t)log_frame == frame;
    HudPane p;
    if (!(size == 192 ? widescreen_hud_pane_192(u, verts, stride, count, &p) : ui_pane_extent(u, size, &p.xl, &p.xh, &p.yl, &p.yh))) {
        hud_census(3);
        if (say) LOG("[hud] uniforms %llu bytes: not a layout pane, stays\n", (unsigned long long)size);
        return false;
    }
    // (a menu's bands may come after its first panes: the frame before counts too. One render thread draws)
    static uint64_t band_frame = ~0ull;
    if (widescreen_hud_band(&p) == 3) band_frame = frame;
    const bool menu = band_frame != ~0ull && frame - band_frame <= 1;
    widescreen_hud_box(&p, menu, wide, lo, hi);
    const bool moved = *lo != -1.0f || *hi != 1.0f;
    hud_census(!moved ? 2 : *hi - *lo > 2.001f ? 1 : 0);
    if (say) LOG("[hud] %s pane x %+.3f..%+.3f y %+.3f..%+.3f (%u vertices) -> box %+.3f..%+.3f\n", menu ? "menu" : "play", p.xl, p.xh, p.yl, p.yh, count, *lo, *hi);
    return moved;
}

bool widescreen_allowed(void) { return g_settings.aspect == ASPECT_UNLOCKED && !ENV("LARECOMP_NO_WIDESCREEN"); }

// SS's g3d culling frustum (builder/crates/sem/src/patches.rs G3D_CULL_ASPECT_SITE): the camera's aspect widened like the drawn view
// (Vulkan exec.c wide_k scales clip x by 1 / factor). Never narrowed: a tall output is not drawn narrower.
float rt_g3d_cull_aspect(float orig) { return g_wide > 1.0f ? orig * g_wide : orig; }

// SS's camera culling frustum, which actors such as doors test before they draw (builder/crates/sem/src/patches.rs
// ACTOR_CULL_ASPECT_SITE): widened the same way. LARECOMP_NO_WIDE_ACTOR_CULL=1 keeps it 16:9, to compare.
float rt_actor_cull_aspect(float orig) {
    return g_wide > 1.0f && !ENV("LARECOMP_NO_WIDE_ACTOR_CULL") ? orig * g_wide : orig;
}

// Presented part of the image (crop: uv origin and size): all of it. SS's whole image is drawn wide (exec.c wide_k), so no
// frame is boxed or cropped to 16:9 (the interior boxing was LA's: it read LA's level name and camera zone).
void widescreen_present_crop(uint64_t frame, double shape, float crop[4], double *vx, double *vy, double *vw, double *vh) {
    (void)frame, (void)shape, (void)vx, (void)vy, (void)vw, (void)vh;
    crop[0] = crop[1] = 0, crop[2] = crop[3] = 1;
}
