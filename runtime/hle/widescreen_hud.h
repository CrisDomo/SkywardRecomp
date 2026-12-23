// Ultrawide HUD at the screen edges (SKY-85): the pure placement rule, header-only so tools/test_widescreen_hud.c runs it
// headless. A layout (ui2d) pane is measured in the 16:9 box's clip space (-1 left .. 1 right, y up); the renderers put the
// box where the result says for that one draw.
//
// Two kinds of picture:
//  - play: the HUD sits in groups at the sides (hearts, the D-pad and rupees, the item buttons). A group is many panes, so
//    every pane of a side moves by the same whole distance; a distance that depended on the pane tore the rows apart.
//  - a menu (Quest Logs, the pause screens): one picture made of panes that touch each other. Nothing moves; the bands that
//    run to the edge of the 16:9 box are drawn on to the edge of the window. A frame is a menu when such a band spans the box.
#pragma once
#include <math.h>
#include <stdbool.h>
#include <stdint.h>
#include <string.h>

typedef struct { float xl, xh, yl, yh; } HudPane;

// SS's 192-byte (48-float) layout uniforms: an orthographic projection (floats 0-15) and a 3x4 model-view (16-27). The pane's
// corners are in the vertices (x, y first): count of them, stride bytes apart. Without vertices the pane is its origin.
static inline bool widescreen_hud_pane_192(const float *u, const uint8_t *verts, uint32_t stride, uint32_t count, HudPane *p) {
    if (!u || u[15] != 1.0f || u[12] != 0.0f || u[13] != 0.0f || !(u[0] > 0.0f) || u[5] == 0.0f) return false;
    HudPane r = {1e9f, -1e9f, 1e9f, -1e9f};
    if (!verts || stride < 8) count = 0;
    for (uint32_t i = 0; i < (count ? count : 1); i++) {
        float v[2] = {0, 0};
        if (count) memcpy(v, verts + (uint64_t)i * stride, sizeof v);
        const float X = u[16] * v[0] + u[17] * v[1] + u[19], Y = u[20] * v[0] + u[21] * v[1] + u[23];
        const float x = u[0] * X + u[3], y = u[5] * Y + u[7];
        if (!isfinite(x) || !isfinite(y)) return false;
        r.xl = fminf(r.xl, x), r.xh = fmaxf(r.xh, x), r.yl = fminf(r.yl, y), r.yh = fmaxf(r.yh, y);
    }
    *p = r;
    return true;
}

// A band: low and long, reaching the box's edge on a side (1), the other (2) or both (3); 0 = not one.
static inline int widescreen_hud_band(const HudPane *p) {
    if (p->yh - p->yl > 0.35f || fminf(p->xh, 1.0f) - fmaxf(p->xl, -1.0f) < 0.7f) return 0;
    return (p->xl <= -0.98f ? 1 : 0) | (p->xh >= 0.98f ? 2 : 0);
}

// Which side's group a pane in play belongs to: -1 left, 1 right, 0 none (it stays). The row of hearts reaches further to the
// middle than anything else (ten of them, to -0.46), so the top left counts from there; the message box and its ornaments
// (to 0.65) stay.
static inline int widescreen_hud_side(const HudPane *p) {
    const float cx = 0.5f * (p->xl + p->xh), cy = 0.5f * (p->yl + p->yh);
    if (!(p->xh - p->xl <= 0.7f)) return 0;
    if (cx <= (cy > 0.6f ? -0.42f : -0.72f)) return -1;
    return cx >= 0.72f ? 1 : 0;
}

// Where the box goes for this pane's draw: its left and right edge, in units of half the box, 0 the window's middle (-1 and 1:
// it stays). wide: the window's width / the box's.
static inline void widescreen_hud_box(const HudPane *p, bool menu, float wide, float *lo, float *hi) {
    *lo = -1.0f, *hi = 1.0f;
    if (!(wide > 1.0f)) return;
    const int band = widescreen_hud_band(p);
    if (band == 3) {
        *lo = -wide, *hi = wide;
    } else if (band && menu) {  // one end stays where it is, the other goes on to the window's edge
        const float s = band == 2 ? 1.0f : -1.0f, fix = band == 2 ? p->xl : p->xh;
        const float k = (s * wide - fix) / (s - fix);
        *lo = fix + (-1.0f - fix) * k, *hi = fix + (1.0f - fix) * k;
    } else if (!menu) {
        const float d = (float)widescreen_hud_side(p) * (wide - 1.0f);
        *lo += d, *hi += d;
    }
}
