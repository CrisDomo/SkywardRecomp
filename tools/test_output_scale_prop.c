// Property test for runtime/nvn/output_scale.c viewport placement (the crop/letterbox math).
// Invariants searched for counterexamples over fuzzed window sizes and resolution modes:
//   1. The drawn image always fits inside the window: 0 <= vx, vy and vx+vw <= dw, vy+vh <= dh.
//   2. Without reshape (authentic 16:9) the box is exactly 16:9 and centered.
//   3. Allocation (ax, ay) respects the 16384 texture cap; render scale never exceeds allocation.
//   4. sx/ax == sy/ay (one dynamic factor for both axes).
// Build + run: builder/crates/repotests/tests/ctests.rs (output_scale_prop).
#include <math.h>
#include <stdio.h>
#include <stdlib.h>

#include "../runtime/settings.h"
#include "../runtime/nvn/output_scale.h"

Settings g_settings = {.res_mode = RES_MATCH};
bool g_gpu_integrated = false;
void pace_hitch(const char *why) { (void)why; }
void pace_settings_changed(const char *what) { (void)what; }

static int failures;
#define CHECK(cond, ...) do { if (!(cond)) { printf("FAIL " __VA_ARGS__); putchar('\n'); failures++; } } while (0)

static unsigned rng = 12345;
static double rnd01(void) { rng = rng * 1103515245u + 12345u; return ((rng >> 8) & 0xffff) / 65535.0; }

static void probe(double dw, double dh, bool reshape, double now) {
    OutScale o;
    output_scale(dw, dh, reshape, now, -1, -1, &o);
    CHECK(isfinite(o.sx) && isfinite(o.sy) && isfinite(o.ax) && isfinite(o.ay) && isfinite(o.vx) && isfinite(o.vy) &&
          isfinite(o.vw) && isfinite(o.vh), "non-finite output dw=%.0f dh=%.0f mode=%d", dw, dh, g_settings.res_mode);
    CHECK(o.sx > 0 && o.sy > 0 && o.ax > 0 && o.ay > 0 && o.vw > 0 && o.vh > 0, "non-positive dw=%.0f dh=%.0f", dw, dh);
    CHECK(o.vw <= dw + 1 && o.vh <= dh + 1, "box bigger than window dw=%.0f dh=%.0f vw=%.1f vh=%.1f", dw, dh, o.vw, o.vh);
    CHECK(o.vx >= -1 && o.vy >= -1 && o.vx + o.vw <= dw + 1 && o.vy + o.vh <= dh + 1,
          "box outside window dw=%.0f dh=%.0f vx=%.1f vy=%.1f vw=%.1f vh=%.1f", dw, dh, o.vx, o.vy, o.vw, o.vh);
    CHECK(1920.0 * o.ax <= 16384.0 + 1 && 1080.0 * o.ay <= 16384.0 + 1, "allocation cap dw=%.0f dh=%.0f ax=%.3f ay=%.3f", dw, dh, o.ax, o.ay);
    CHECK(o.sx <= o.ax + 1e-9 && o.sy <= o.ay + 1e-9, "render above allocation dw=%.0f dh=%.0f", dw, dh);
    CHECK(fabs(o.sx / o.ax - o.sy / o.ay) < 1e-9, "asymmetric dyn factor dw=%.0f dh=%.0f", dw, dh);
    if (!reshape) {
        double want_w = 1920.0 * (dw / 1920.0 < dh / 1080.0 ? dw / 1920.0 : dh / 1080.0);
        double want_h = 1080.0 * (dw / 1920.0 < dh / 1080.0 ? dw / 1920.0 : dh / 1080.0);
        CHECK(fabs(o.vw - want_w) < 1.5 && fabs(o.vh - want_h) < 1.5, "16:9 box wrong dw=%.0f dh=%.0f vw=%.1f vh=%.1f want %.1fx%.1f", dw, dh, o.vw, o.vh, want_w, want_h);
        CHECK(fabs(o.vx - (dw - o.vw) / 2) < 1.5 && fabs(o.vy - (dh - o.vh) / 2) < 1.5, "box not centered dw=%.0f dh=%.0f vx=%.1f vy=%.1f", dw, dh, o.vx, o.vy);
    }
}

int main(void) {
    static const int modes[] = {RES_MATCH, 1, 2, 4, RES_Q75, RES_Q50, RES_Q25};
    static const double fixed[][2] = {{1280, 720}, {1920, 1080}, {3440, 1440}, {1080, 2400}, {2400, 1080}, {800, 600},
                                      {640, 480}, {3840, 2160}, {5120, 1440}, {1024, 768}, {2560, 1080}, {720, 1280}};
    double now = 1.0;
    for (size_t m = 0; m < sizeof(modes) / sizeof(modes[0]); m++) {
        g_settings.res_mode = modes[m];
        for (size_t i = 0; i < sizeof(fixed) / sizeof(fixed[0]); i++) {
            probe(fixed[i][0], fixed[i][1], false, now += 0.016);
            probe(fixed[i][0], fixed[i][1], true, now += 0.016);
        }
        for (int k = 0; k < 300; k++) {
            double dw = 16 + rnd01() * 8000, dh = 16 + rnd01() * 4500;
            probe(dw, dh, (k & 1) != 0, now += 0.016);
        }
    }
    if (failures) { printf("output_scale_prop: %d failures\n", failures); return 1; }
    printf("output_scale_prop: ok\n");
    return 0;
}
