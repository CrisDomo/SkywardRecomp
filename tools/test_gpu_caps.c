// Static checks for the graphics engine capability table (no game files, no GPU). builder/crates/repotests/tests/source_rules.rs compiles and
// runs it once for this host and once with -D__APPLE__, so the macOS gate is checked on any machine.
#include "nvn/gpu_caps.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

// gpu_caps.c reads the stored selector value (gpu_caps_selected: g_settings.upscaler); settings.c owns the real one,
// so the harness provides it here for the link.
Settings g_settings;

static int fails;
#define CHECK(x) do { if (!(x)) { printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #x); fails++; } } while (0)
#define COUNT(a) ((int)(sizeof(a) / sizeof((a)[0])))
// The stored UPSCALE_* values come from settings.h's unnamed enum: cast at the few call sites so -Wenum-conversion
// stays quiet on the harness while the table keeps its typed id.
#define E(id) ((GpuEngine)(id))

// Every engine the table must hold, in order: the stored UPSCALE_* values, then the planned ones. XeSS is deferred.
static const GpuEngine g_want[] = {
    GPU_ENGINE_BILINEAR, GPU_ENGINE_METALFX, GPU_ENGINE_FSR1, GPU_ENGINE_FSR, GPU_ENGINE_DLSS,
    GPU_ENGINE_DLAA, GPU_ENGINE_FSR_AA, GPU_ENGINE_METALFX_TEMPORAL, GPU_ENGINE_METALFX_AA,
    GPU_ENGINE_FSR_FI, GPU_ENGINE_DLSS_G, GPU_ENGINE_ANTI_LAG2, GPU_ENGINE_REFLEX,
};

// The whole-table check, taking the rows explicitly: the QA switch below hands in a broken copy of the real table, so
// the checks themselves are seen to fail.
static int validate(const GpuCapsRow *rows, int n, bool report) {
    int bad = 0;
#define BAD(...) do { if (report) printf(__VA_ARGS__); bad++; } while (0)
    if (n != COUNT(g_want)) BAD("FAIL: %d rows, expected %d\n", n, COUNT(g_want));
    for (int i = 0; i < COUNT(g_want); i++) {
        int hits = 0;
        for (int j = 0; j < n; j++) if (rows[j].id == g_want[i]) hits++;
        if (hits != 1) BAD("FAIL: engine %d has %d rows, expected 1\n", (int)g_want[i], hits);
    }
    for (int j = 0; j < n; j++) {
        const GpuCapsRow *r = &rows[j];
        bool known = false;
        for (int i = 0; i < COUNT(g_want); i++) if (r->id == g_want[i]) known = true;
        if (!known) BAD("FAIL: row %d has unknown engine %d\n", j, (int)r->id);
        if (!r->name || !*r->name) BAD("FAIL: engine %d has no name\n", (int)r->id);
        const char *text = gpu_caps_reason_text(r->why);
        if (!r->available) {
            if (r->why == GPU_WHY_OK) BAD("FAIL: engine %d is unavailable with GPU_WHY_OK\n", (int)r->id);
            if (!text || !*text) BAD("FAIL: engine %d has no reason text\n", (int)r->id);
        } else if (r->why != GPU_WHY_OK) {
            BAD("FAIL: engine %d is available but says %d\n", (int)r->id, (int)r->why);
        }
#ifdef __APPLE__
        GpuEngine want = r->vulkan_only ? GPU_ENGINE_METALFX : r->id;
#else
        GpuEngine want = r->id;
#endif
        if (gpu_caps_gate(r->id) != want)
            BAD("FAIL: engine %d gates to %d, expected %d\n", (int)r->id, (int)gpu_caps_gate(r->id), (int)want);
    }
#undef BAD
    return bad;
}

int main(void) {
    // (a) Every stored UPSCALE_* value has exactly one row: a missing or duplicated one would answer a saved setting
    // with the wrong engine.
    for (int e = UPSCALE_BILINEAR; e <= UPSCALE_FSR_AA; e++) {
        int hits = 0;
        for (int i = 0; i < gpu_caps_count(); i++) if (gpu_caps_at(i)->id == E(e)) hits++;
        CHECK(hits == 1);
    }
    // The lookups agree with the rows.
    for (int i = 0; i < gpu_caps_count(); i++) {
        const GpuCapsRow *r = gpu_caps_at(i);
        CHECK(r && gpu_caps_row(r->id) == r);
        CHECK(gpu_caps_available(r->id) == r->available);
        CHECK(gpu_caps_why(r->id) == r->why);
        CHECK(gpu_caps_name(r->id) == r->name);
        CHECK(gpu_caps_key(r->id) == r->key && r->key && *r->key);
        // (b) An unavailable engine has a non-empty reason text.
        if (!r->available) CHECK(gpu_caps_reason_text(r->why) && *gpu_caps_reason_text(r->why));
    }
    // Every reason has text; unknown ids are answered without a row.
    for (int w = 0; w < GPU_WHY_COUNT; w++) {
        const char *t = gpu_caps_reason_text((GpuWhy)w);
        CHECK(t && *t);
    }
    // No two reasons share a text, and none falls to "unknown": one text for two causes made issue #34's reporters read
    // "not found beside the game" for a missing NVIDIA driver core.
    for (int a = 0; a < GPU_WHY_COUNT; a++) {
        CHECK(strcmp(gpu_caps_reason_text((GpuWhy)a), "unknown") != 0);
        for (int b = a + 1; b < GPU_WHY_COUNT; b++)
            CHECK(strcmp(gpu_caps_reason_text((GpuWhy)a), gpu_caps_reason_text((GpuWhy)b)) != 0);
    }
    // DLSS's own reasons map into the table: only DLSS_OK is OK, none is left at "not checked" (a new DlssWhy that the
    // mapping forgot would fall there), and the missing DLL and the missing driver core stay apart.
    for (int w = 0; w < DLSS_WHY_COUNT; w++) {
        GpuWhy g = gpu_why_of_dlss((DlssWhy)w);
        CHECK((w == DLSS_OK) == (g == GPU_WHY_OK));
        CHECK(g != GPU_WHY_NOT_CHECKED);
    }
    CHECK(gpu_why_of_dlss(DLSS_NO_RUNTIME) == GPU_WHY_NO_RUNTIME);
    CHECK(gpu_why_of_dlss(DLSS_NO_DRIVER_CORE) == GPU_WHY_NO_DRIVER_CORE);
    CHECK(gpu_why_of_dlss(DLSS_NO_RUNTIME) != gpu_why_of_dlss(DLSS_NO_DRIVER_CORE));
    // A driver that is too old is not "the GPU does not support the engine", and a non-RTX GPU is not either:
    // each DLSS verdict keeps its own reason and text (the ablation's recurring half-fix, pinned here).
    CHECK(gpu_why_of_dlss(DLSS_NEEDS_DRIVER) == GPU_WHY_NEEDS_DRIVER);
    CHECK(gpu_why_of_dlss(DLSS_NEEDS_RTX) == GPU_WHY_NEEDS_RTX);
    CHECK(gpu_why_of_dlss(DLSS_NEEDS_RTX) != GPU_WHY_NEEDS_GPU);
    CHECK(gpu_why_of_dlss(DLSS_NEEDS_DRIVER) != gpu_why_of_dlss(DLSS_NEEDS_RTX));
    // NGX not started (DLSS is not the chosen upscaler): its own reason, which the menu reads as "usable, applies at the next
    // start" (not as a failure), and which is not DLSS's OK: the renderer must not run an engine NGX never started.
    CHECK(gpu_why_of_dlss(DLSS_NOT_STARTED) == GPU_WHY_STARTS_AT_LAUNCH);
    CHECK(gpu_why_of_dlss(DLSS_NOT_STARTED) != GPU_WHY_OK);
    // an NGX call that never returned on an earlier start (the crash guard): its own reason, never usable, never "starts at launch"
    CHECK(gpu_why_of_dlss(DLSS_CRASHED) == GPU_WHY_VENDOR_CRASHED);
    CHECK(gpu_why_of_dlss(DLSS_CRASHED) != GPU_WHY_STARTS_AT_LAUNCH && gpu_why_of_dlss(DLSS_CRASHED) != GPU_WHY_OK);
    CHECK(strcmp(dlss_why_text(DLSS_CRASHED), "unknown") != 0);
    CHECK(strcmp(dlss_why_text(DLSS_NOT_STARTED), "unknown") != 0);
    // Does this run start NGX at all: only for a player who can use DLSS (it chosen, "auto", the first-run preset to apply,
    // or the switch forced on). Anyone else never reaches NVIDIA's init, where one player's log ended in a crash.
    CHECK(!dlss_ngx_wanted(false, false, false, false));
    CHECK(dlss_ngx_wanted(true, false, false, false));
    CHECK(dlss_ngx_wanted(false, true, false, false));
    CHECK(dlss_ngx_wanted(false, false, true, false));
    CHECK(dlss_ngx_wanted(false, false, false, true));
    CHECK(strstr(gpu_caps_reason_text(GPU_WHY_NEEDS_DRIVER), "driver"));
    CHECK(strstr(gpu_caps_reason_text(GPU_WHY_NEEDS_RTX), "RTX"));
    CHECK(strcmp(gpu_caps_reason_text(GPU_WHY_NEEDS_RTX), gpu_caps_reason_text(GPU_WHY_NEEDS_GPU)) != 0);
    // NGX's answer, with the folders that hold the runtime: the driver verdict wins when the runtime is somewhere;
    // "available" is OK; "no" with the runtime nowhere is the missing runtime, not the GPU (nor the driver: issue #34,
    // a current driver was told it was too old while nvngx_dlss.dll sat in no folder NGX looks); "no" with it somewhere stays the GPU.
    CHECK(dlss_why_of_caps(true, false, 0) == DLSS_NO_RUNTIME);
    CHECK(dlss_why_of_caps(true, true, 1) == DLSS_NEEDS_DRIVER);
    CHECK(dlss_why_of_caps(false, true, 0) == DLSS_OK);
    CHECK(dlss_why_of_caps(true, true, 0) == DLSS_OK);  // (available: NGX found a runtime itself)
    CHECK(dlss_why_of_caps(false, false, 0) == DLSS_NO_RUNTIME);
    CHECK(dlss_why_of_caps(false, false, 2) == DLSS_NEEDS_RTX);
    CHECK(!strstr(gpu_caps_reason_text(GPU_WHY_NO_DRIVER_CORE), "beside the game"));
    CHECK(!gpu_caps_row((GpuEngine)999));
    CHECK(!gpu_caps_available((GpuEngine)999));
    CHECK(gpu_caps_why((GpuEngine)999) == GPU_WHY_COUNT);
    CHECK(!*gpu_caps_name((GpuEngine)999));
    CHECK(!*gpu_caps_key((GpuEngine)999));
    CHECK(!gpu_caps_set_available((GpuEngine)999, true, GPU_WHY_OK));

    // (c) The per-OS gate: Vulkan-only ids clamp to the macOS fallback, everything else stays.
#ifdef __APPLE__
    CHECK(gpu_caps_gate(E(UPSCALE_DLSS)) == GPU_ENGINE_METALFX);
    CHECK(gpu_caps_gate(E(UPSCALE_FSR1)) == GPU_ENGINE_METALFX);
    CHECK(gpu_caps_gate(GPU_ENGINE_REFLEX) == GPU_ENGINE_METALFX);
    CHECK(gpu_caps_gate(E(UPSCALE_BILINEAR)) == E(UPSCALE_BILINEAR));
    CHECK(gpu_caps_gate(E(UPSCALE_METALFX)) == E(UPSCALE_METALFX));
#else
    CHECK(gpu_caps_gate(E(UPSCALE_DLSS)) == E(UPSCALE_DLSS));
    CHECK(gpu_caps_gate(E(UPSCALE_METALFX)) == E(UPSCALE_METALFX));
#endif

    // The runtime bit: device init promotes a probed engine, and an available engine never keeps a stale reason.
    GpuWhy before = gpu_caps_why(E(UPSCALE_DLSS));
    CHECK(gpu_caps_set_available(E(UPSCALE_DLSS), true, GPU_WHY_OK));
    CHECK(gpu_caps_available(E(UPSCALE_DLSS)));
    CHECK(gpu_caps_why(E(UPSCALE_DLSS)) == GPU_WHY_OK);
    CHECK(gpu_caps_set_available(E(UPSCALE_DLSS), false, GPU_WHY_OK));  // normalized: never a blank reason
    CHECK(!gpu_caps_available(E(UPSCALE_DLSS)));
    CHECK(gpu_caps_why(E(UPSCALE_DLSS)) == GPU_WHY_NOT_CHECKED);
    CHECK(gpu_caps_set_available(E(UPSCALE_DLSS), false, before));

    // The selector: the stored value is what the menu keeps showing, while the path / native-AA answers require this
    // device to run it. A saved engine that cannot run keeps its id and answers GPU_PATH_NONE: nothing runs, nothing
    // is rewritten (the renderer takes the plain path and the log says the value was kept).
    memset(&g_settings, 0, sizeof g_settings);
    static const char *const keys[] = {"bilinear", "metalfx", "fsr1", "fsr", "dlss", "dlaa", "fsr_aa", "metalfx_temporal", "metalfx_aa"};
    for (int e = UPSCALE_BILINEAR; e <= UPSCALE_METALFX_AA; e++) CHECK(!strcmp(gpu_caps_key(E(e)), keys[e]));
    g_settings.upscaler = E(UPSCALE_BILINEAR);
    CHECK(gpu_caps_selected_is(GPU_ENGINE_BILINEAR));
    CHECK(gpu_caps_selected_path() == GPU_PATH_NONE);
    CHECK(!gpu_caps_selected_native_aa());
    CHECK(gpu_caps_sharp_base() == E(UPSCALE_SHARP));
#ifdef __APPLE__
    g_settings.upscaler = E(UPSCALE_DLSS);
    CHECK(gpu_caps_selected_is(GPU_ENGINE_METALFX));  // gated: a Vulkan-only value is never asked of this OS
    CHECK(gpu_caps_selected_path() == GPU_PATH_NONE);
#else
    GpuWhy dlss_before = gpu_caps_why(E(UPSCALE_DLSS));
    GpuWhy dlaa_before = gpu_caps_why(E(UPSCALE_DLAA));
    g_settings.upscaler = E(UPSCALE_DLSS);
    CHECK(gpu_caps_selected_is(E(UPSCALE_DLSS)));       // the menu shows the stored value, available or not
    CHECK(gpu_caps_selected_path() == GPU_PATH_NONE);   // not probed yet: nothing runs and nothing is rewritten
    CHECK(!gpu_caps_selected_temporal());
    CHECK(gpu_caps_set_available(GPU_ENGINE_DLSS, true, GPU_WHY_OK));
    CHECK(gpu_caps_set_available(GPU_ENGINE_DLAA, true, GPU_WHY_OK));  // device init probes both rows together
    CHECK(gpu_caps_selected_path() == GPU_PATH_NVIDIA_TEMPORAL);
    CHECK(gpu_caps_selected_temporal());
    g_settings.upscaler = E(UPSCALE_DLAA);
    CHECK(gpu_caps_selected_native_aa());
    CHECK(gpu_caps_set_available(GPU_ENGINE_DLAA, false, dlaa_before));
    CHECK(gpu_caps_set_available(GPU_ENGINE_DLSS, false, dlss_before));  // back to the table's own state
    CHECK(!gpu_caps_selected_native_aa());               // DLAA stays stored, but does not run or lock the resolution
#endif
    memset(&g_settings, 0, sizeof g_settings);

    // A copy of the real table. The negative cases first: the validator must reject a duplicated row and a missing one
    // (a check that never fails is not a check).
    int n = gpu_caps_count(), nc = n < GPU_ENGINE_COUNT ? n : GPU_ENGINE_COUNT;
    CHECK(n == COUNT(g_want));
    GpuCapsRow real[GPU_ENGINE_COUNT] = {0};
    for (int i = 0; i < nc; i++) real[i] = *gpu_caps_at(i);
    GpuCapsRow dup[GPU_ENGINE_COUNT] = {0};
    memcpy(dup, real, sizeof dup);
    if (nc > 0) dup[nc - 1] = dup[0];
    CHECK(validate(dup, nc, false) > 0);
    CHECK(validate(real, nc - 1, false) > 0);

    // Manual QA switch: run the real checks over a deliberately broken copy, so the harness must fail (evidence
    // .omo/evidence/skyrecomp-graphics-vendor-parity/task-2-gpu-caps.txt). Unset: the real table is validated.
    const char *qa = getenv("LARECOMP_TEST_GPU_CAPS");
    if (qa && !strcmp(qa, "duplicate")) {
        printf("QA: validating a copy of the table with a duplicated row (must fail)\n");
        fails += validate(dup, nc, true);
    } else if (qa && !strcmp(qa, "missing")) {
        printf("QA: validating a copy of the table with a missing row (must fail)\n");
        fails += validate(real, nc - 1, true);
    } else {
        fails += validate(real, nc, true);
    }

    printf("gpu_caps: %d checks failed, %d engines%s\n", fails, n,
#ifdef __APPLE__
           " (macOS gate build)"
#else
           " (host build)"
#endif
    );
    return fails != 0;
}
