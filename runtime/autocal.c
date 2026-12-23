// The calibration itself (runtime/autocal.h): candidates measured back to back on the game's own frames, then the
// heaviest one that holds the display's rate, written once with what was measured.
#include "autocal.h"

#include <math.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "rt.h"
#include "settings.h"

uint64_t renderer_present_count(void);  // device.c (the game thread's frames; 0 on the start screen)
int renderer_display_hz(void);          // device.c: the display's refresh (LARECOMP_INTERP_HZ overrides it)

enum { CAND_N = 3 };  // 75%, match, 2x the Switch's 1080p
static const int cand_mode[CAND_N] = {RES_Q75, RES_MATCH, 2};
static const char *const cand_name[CAND_N] = {"75%", "match", "2x"};

static struct {
    int state;  // 0 idle, 1 waiting for the game, 2 warm-up, 3 measuring a candidate, 4 done
    long frames;
    int cand;
    int settle;
    float samples[128];
    int n;
    float p50[CAND_N], p95[CAND_N];
    int chosen;
    uint64_t last_ns;
    int saved_fps, saved_fg;  // the player's frame rate target and frame generation, restored after the measurement
} g;

static int pending = -1;  // -1: decide at the first frame (autocal_version, or LARECOMP_AUTOCAL)

bool autocal_pending(void) {
    if (pending < 0) {
        const char *e = getenv("LARECOMP_AUTOCAL");
        if (e && !atoi(e) && strcmp(e, "force")) pending = 0;
        else pending = (e && !strcmp(e, "force")) || g_settings.autocal_version < AUTOCAL_VERSION;
    }
    return pending != 0;
}

void autocal_request(void) {
    pending = 1;
    g.state = 0, g.frames = 0, g.cand = 0, g.settle = 0, g.n = 0;
}

const char *autocal_plan_name(void) {
    return g.chosen >= 0 && g.chosen < CAND_N ? cand_name[g.chosen] : "-";
}

static float pct(const float *v, int n, float p) {
    float s[128];
    if (n <= 0) return 0.0f;
    memcpy(s, v, (size_t)n * sizeof *s);
    for (int i = 1; i < n; i++)  // (insertion sort: at most 128)
        for (int j = i; j > 0 && s[j - 1] > s[j]; j--) {
            const float t = s[j];
            s[j] = s[j - 1], s[j - 1] = t;
        }
    int k = (int)((float)(n - 1) * p + 0.5f);
    if (k < 0) k = 0;
    if (k >= n) k = n - 1;
    return s[k];
}

static void choose(void) {
    int hz = renderer_display_hz();
    if (hz < 60) hz = 60;
    if (hz > 240) hz = 240;
    const double target_ms = 1000.0 / hz;
    int best = 0;  // (75%: the smallest, always acceptable as a floor)
    for (int i = 0; i < CAND_N; i++)
        if (g.p95[i] > 0.0f && g.p95[i] <= target_ms * 1.05) best = i;
    g.chosen = best;
    g_settings.res_mode = cand_mode[best];
    g_settings.res_auto = false;
    // Anti-aliasing only with headroom left (SMAA was nearly free in the A/B here, but it is not free with a preset on).
    const bool room = g.p95[best] > 0.0f && g.p95[best] <= target_ms * 0.80;
    if (g_settings.antialias != AA_OFF || room) g_settings.antialias = room ? AA_SMAA : AA_OFF;
    g_settings.fps_target = g.saved_fps, g_settings.framegen = g.saved_fg;  // (the measurement's uncapped rate)
    g_settings.autocal_version = AUTOCAL_VERSION;
    snprintf(g_settings.autocal_plan, sizeof g_settings.autocal_plan, "%s", cand_name[best]);
    g_settings.autocal_fps = g.p95[best] > 0.0f ? (float)(1000.0 / g.p95[best]) : 0.0f;
    settings_save();
    LOG("[autocal] display %d Hz (target %.2f ms): p50/p95 75%% %.2f/%.2f, match %.2f/%.2f, 2x %.2f/%.2f -> %s, AA %s\n",
        hz, target_ms, g.p50[0], g.p95[0], g.p50[1], g.p95[1], g.p50[2], g.p95[2], cand_name[best],
        g_settings.antialias == AA_SMAA ? "SMAA" : "off");
    g.state = 4;
    pending = 0;
}

void autocal_frame(uint64_t now_ns) {
    if (!autocal_pending()) return;
    if (!renderer_present_count()) return;  // (the start screen: nothing to measure there)
    if (g.state == 0) {
        g.state = 2, g.frames = 0, g.last_ns = 0;
        // A capped frame rate hides the headroom the choice is about (every candidate reads the cap): measure uncapped,
        // then put the player's own target and frame generation back.
        g.saved_fps = g_settings.fps_target, g.saved_fg = g_settings.framegen;
        g_settings.fps_target = FPS_UNLOCKED, g_settings.framegen = FRAMEGEN_OFF;
    }
    if (g.state == 2) {  // warm-up: shader/pipeline warm, the menu settled
        if (++g.frames < 45) return;
        g_settings.res_mode = cand_mode[0], g_settings.res_auto = false;
        g.cand = 0, g.settle = 15, g.n = 0, g.frames = 0;
        g.state = 3;
        return;
    }
    if (g.state != 3) return;
    if (g.last_ns && now_ns > g.last_ns) {
        const float ms = (float)((double)(now_ns - g.last_ns) * 1e-6);
        if (g.settle > 0) g.settle--;  // (the resolution change is settling: not a sample)
        else if (ms > 0.5f && ms < 200.0f && g.n < (int)(sizeof g.samples / sizeof *g.samples)) g.samples[g.n++] = ms;
    }
    g.last_ns = now_ns;
    if (g.n < 90) return;
    g.p50[g.cand] = pct(g.samples, g.n, 50);
    g.p95[g.cand] = pct(g.samples, g.n, 95);
    if (++g.cand < CAND_N) {
        g_settings.res_mode = cand_mode[g.cand], g_settings.res_auto = false;
        g.settle = 15, g.n = 0;  // (the next candidate; the current one stays up meanwhile)
        return;
    }
    choose();
}
