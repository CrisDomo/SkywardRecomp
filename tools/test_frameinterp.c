// The FSR 3.1 frame interpolation schedule, without a GPU: the pure dispatch-order function (frameinterp_plan) and the
// camera derivation, over fixed synthetic inputs. Ported after Longshot's pass order (GPL-3.0, used under MIT with the
// copyright owner's permission): Longshot's FSR 3.1 frame interpolation. The shaders are AMD's MIT-licensed SPIR-V.
//
// Compiled by builder/crates/repotests/tests/ctests.rs with -DFRAMEINTERP_SCHED_ONLY.
#include "../runtime/nvn/vulkan/frameinterp.h"

#include <math.h>
#include <stdio.h>
#include <string.h>

// One expected dispatch of the golden frame: 1920x1080 presented from 1280x720 render inputs, one made frame.
static const FrameInterpDispatch GOLDEN_1080P[] = {
    {0, 0, 60, 34, 1},   /// of prepare_luma
    {1, 0, 30, 17, 1},   /// of luminance_pyramid
    {2, 0, 5, 16, 9},    /// of scd_histogram
    {3, 0, 9, 3, 1},     /// of scd_divergence
    {4, 6, 2, 1, 1},     /// of search, level 6
    {5, 6, 1, 1, 1},     /// of filter, level 6
    {6, 6, 2, 2, 1},     /// of scale, level 6
    {4, 5, 4, 3, 1},
    {5, 5, 1, 2, 1},
    {6, 5, 4, 3, 1},
    {4, 4, 8, 5, 1},
    {5, 4, 1, 3, 1},
    {6, 4, 8, 5, 1},
    {4, 3, 15, 9, 1},
    {5, 3, 2, 5, 1},
    {6, 3, 15, 9, 1},
    {4, 2, 30, 17, 1},
    {5, 2, 4, 9, 1},
    {6, 2, 30, 17, 1},
    {4, 1, 60, 34, 1},
    {5, 1, 8, 17, 1},
    {6, 1, 60, 34, 1},
    {4, 0, 120, 68, 1},
    {5, 0, 15, 34, 1},
    {7, 0, 160, 90, 1},    /// of reconstruct_and_dilate
    {8, 0, 160, 90, 1},    /// fi setup
    {9, 0, 160, 90, 1},    /// fi reconstruct_previous_depth
    {10, 0, 160, 90, 1},   /// fi game_motion_vector_field
    {11, 0, 20, 12, 1},    /// fi game_vector_field_pyramid
    {12, 0, 30, 17, 1},    /// fi optical_flow_vector_field
    {13, 0, 160, 90, 1},   /// fi disocclusion_mask
    {14, 0, 240, 135, 1},  /// fi interpolate
    {15, 0, 30, 17, 1},    /// fi inpainting_pyramid
    {16, 0, 240, 135, 1},  /// fi inpainting
};

// FNV-1a 64 over the record's fields (each a little-endian uint32), so a reordered or resized dispatch changes it.
#define GOLDEN_1080P_HASH 0x7371b70ad446a7b6ull

static uint64_t hash_record(const FrameInterpDispatch *d, uint32_t n)
{
    uint64_t h = 1469598103934665603ull;
    for (uint32_t i = 0; i < n; i++) {
        const uint32_t fields[5] = {d[i].pass, d[i].level, d[i].gx, d[i].gy, d[i].gz};
        for (int f = 0; f < 5; f++)
            for (int b = 0; b < 4; b++) {
                h ^= (uint8_t)(fields[f] >> (8 * b));
                h *= 1099511628211ull;
            }
    }
    return h;
}

/// Compares a record with what the golden frame says, naming the pass on every difference. Returns the number of
/// findings: the negative cases below prove a missing pass or a wrong extent is one, with the pass named. `lead` is
/// the word each finding starts with, so a passing run's expected findings do not read as failures.
static int check_record(const char *lead, const char *what, const FrameInterpDispatch *got, uint32_t n,
                        const FrameInterpDispatch *want, uint32_t want_n)
{
    int bad = 0;
    for (uint32_t i = 0; i < n && i < want_n; i++) {
        if (got[i].pass != want[i].pass || got[i].level != want[i].level) {
            printf("%s %s: dispatch %u is '%s' (level %u), expected '%s' (level %u)\n", lead, what, i,
                   frameinterp_pass_name(got[i].pass), got[i].level, frameinterp_pass_name(want[i].pass), want[i].level);
            bad++;
        } else if (got[i].gx != want[i].gx || got[i].gy != want[i].gy || got[i].gz != want[i].gz) {
            printf("%s %s: pass '%s' dispatch %u extent %ux%ux%u, expected %ux%ux%u\n", lead, what,
                   frameinterp_pass_name(want[i].pass), i, got[i].gx, got[i].gy, got[i].gz, want[i].gx,
                   want[i].gy, want[i].gz);
            bad++;
        }
    }
    if (n < want_n) {
        printf("%s %s: missing pass '%s' (dispatch %u of %u)\n", lead, what, frameinterp_pass_name(want[n].pass), n,
               want_n);
        bad++;
    } else if (n > want_n) {
        printf("%s %s: %u dispatches, expected %u\n", lead, what, n, want_n);
        bad++;
    }
    return bad;
}

int main(void)
{
    int failures = 0;
    FrameInterpPlanIn in = {1920, 1080, 1280, 720, 1, false};
    FrameInterpDispatch got[FRAMEINTERP_MAX_DISPATCHES];
    const uint32_t want_n = (uint32_t)(sizeof GOLDEN_1080P / sizeof GOLDEN_1080P[0]);

    // ---- the seventeen passes exist, in AMD's order ----
    for (uint32_t p = 0; p < FRAMEINTERP_PASS_COUNT; p++)
        if (!frameinterp_pass_name((uint8_t)p) || !strcmp(frameinterp_pass_name((uint8_t)p), "unknown")) {
            printf("FAIL: pass %u has no name\n", p);
            failures++;
        }

    // ---- the golden record ----
    uint32_t n = frameinterp_plan(&in, got, FRAMEINTERP_MAX_DISPATCHES);
    failures += check_record("FAIL", "golden 1920x1080", got, n, GOLDEN_1080P, want_n);
    if (n != want_n) printf("FAIL: golden 1920x1080 recorded %u dispatches, expected %u\n", n, want_n), failures++;
    if (hash_record(got, n) != GOLDEN_1080P_HASH) {
        printf("FAIL: golden 1920x1080 hash %016llx, expected %016llx\n", (unsigned long long)hash_record(got, n),
               (unsigned long long)GOLDEN_1080P_HASH);
        failures++;
    }

    // Every one of the seventeen passes runs, and the first time each pass runs is in AMD's order: the flow's
    // per-level search/filter/scale interleave, so a pass's dispatches are not one contiguous run.
    {
        uint32_t seen = 0;
        int next = 0;
        for (uint32_t i = 0; i < n; i++) {
            if ((int)got[i].pass == next) next++;
            seen |= 1u << got[i].pass;
        }
        if (next != FRAMEINTERP_PASS_COUNT || seen != (1u << FRAMEINTERP_PASS_COUNT) - 1u) {
            printf("FAIL: %u of %d passes first run in AMD's order (0x%08x seen)\n", next, FRAMEINTERP_PASS_COUNT,
                   seen);
            failures++;
        }
    }

    // ---- a reset records nothing (and clears history in frameinterp_generate) ----
    {
        FrameInterpPlanIn r = in;
        r.reset = true;
        FrameInterpDispatch none[FRAMEINTERP_MAX_DISPATCHES];
        memset(none, 0xa5, sizeof none);
        if (frameinterp_plan(&r, none, FRAMEINTERP_MAX_DISPATCHES) != 0) {
            printf("FAIL: a reset recorded dispatches\n");
            failures++;
        }
    }

    // ---- a set with no made frame keeps the history (the whole optical-flow chain, 24 dispatches) and nothing else --
    {
        FrameInterpPlanIn h = in;
        h.made_count = 0;
        n = frameinterp_plan(&h, got, FRAMEINTERP_MAX_DISPATCHES);
        if (n != 24 || got[0].pass != FRAMEINTERP_PASS_OF_PREPARE_LUMA ||
            got[n - 1].pass != FRAMEINTERP_PASS_OF_FILTER || got[n - 1].level != 0) {
            printf("FAIL: made_count 0 recorded %u dispatches (expected the 24 optical-flow ones)\n", n);
            failures++;
        }
    }

    // ---- more made frames repeat the nine per-frame passes, never the flow ----
    {
        FrameInterpPlanIn m = in;
        m.made_count = 3;
        n = frameinterp_plan(&m, got, FRAMEINTERP_MAX_DISPATCHES);
        if (n != 24 + 1 + 9 * 3) {
            printf("FAIL: made_count 3 recorded %u dispatches, expected %u\n", n, 24 + 1 + 9 * 3);
            failures++;
        }
        int setups = 0;
        for (uint32_t i = 0; i < n; i++)
            if (got[i].pass == FRAMEINTERP_PASS_FI_SETUP) setups++;
        if (setups != 3) {
            printf("FAIL: made_count 3 ran fi setup %d times, expected 3\n", setups);
            failures++;
        }
    }

    // ---- the 8x maximum fits the record exactly: 24 flow + 1 dilated + 9 x 7 ----
    {
        FrameInterpPlanIn m = in;
        m.made_count = FRAMEINTERP_MAX_MADE;
        n = frameinterp_plan(&m, got, FRAMEINTERP_MAX_DISPATCHES);
        if (n != FRAMEINTERP_MAX_DISPATCHES || n != 24 + 1 + 9 * FRAMEINTERP_MAX_MADE) {
            printf("FAIL: made_count %d recorded %u dispatches, expected %u (the record's size)\n",
                   FRAMEINTERP_MAX_MADE, n, FRAMEINTERP_MAX_DISPATCHES);
            failures++;
        }
        if (got[n - 1].pass != FRAMEINTERP_PASS_FI_INPAINTING) {
            printf("FAIL: the 8x record ends with '%s', not 'fi inpainting'\n",
                   frameinterp_pass_name(got[n - 1].pass));
            failures++;
        }
    }

    // ---- extents follow the content, not a constant ----
    {
        FrameInterpPlanIn small = {640, 360, 426, 240, 1, false};
        n = frameinterp_plan(&small, got, FRAMEINTERP_MAX_DISPATCHES);
        const FrameInterpDispatch *interp = NULL;
        for (uint32_t i = 0; i < n; i++)
            if (got[i].pass == FRAMEINTERP_PASS_FI_INTERPOLATE) interp = &got[i];
        if (!interp || interp->gx != 80 || interp->gy != 45) {
            printf("FAIL: 640x360 interpolate extent %ux%u, expected 80x45\n", interp ? interp->gx : 0,
                   interp ? interp->gy : 0);
            failures++;
        }
    }

    // ---- a short buffer reports only what it held ----
    {
        FrameInterpDispatch half[10];
        uint32_t w = frameinterp_plan(&in, half, 10);
        if (w != 10) {
            printf("FAIL: capacity 10 reported %u dispatches\n", w);
            failures++;
        }
    }

    // ---- the negative cases: a missing pass and a wrong extent each fail with the pass named ----
    {
        FrameInterpDispatch missing[FRAMEINTERP_MAX_DISPATCHES];
        memcpy(missing, GOLDEN_1080P, sizeof GOLDEN_1080P);
        // (drop the last dispatch: the inpainting that finishes the made frame)
        if (check_record("expected", "negative missing pass", missing, want_n - 1, GOLDEN_1080P, want_n) != 1) {
            printf("FAIL: a missing pass did not fail exactly once\n");
            failures++;
        }
        FrameInterpDispatch wrong[FRAMEINTERP_MAX_DISPATCHES];
        memcpy(wrong, GOLDEN_1080P, sizeof GOLDEN_1080P);
        wrong[31].gx = 999;   // (fi interpolate)
        if (check_record("expected", "negative wrong extent", wrong, want_n, GOLDEN_1080P, want_n) != 1) {
            printf("FAIL: a wrong extent did not fail exactly once\n");
            failures++;
        }
    }

    // ---- the camera, from an NVN-style perspective ----
    {
        // A finite projection (p22 -3, p23 -2, the w row 0 0 -1 0): reversed depth, near 0.5, far 1.
        float p[16] = {1.0f, 0, 0, 0, 0, 1.0f, 0, 0, 0, 0, -3.0f, -2.0f, 0, 0, -1.0f, 0};
        FrameInterpCamera c;
        if (!frameinterp_camera_from_projection(p, &c)) {
            printf("FAIL: a perspective projection was rejected\n");
            failures++;
        } else {
            if (!c.flip_depth || fabsf(c.near_plane - 0.5f) > 1e-5f || fabsf(c.far_plane - 1.0f) > 1e-5f ||
                fabsf(c.device_to_view_depth[0] + 1.0f) > 1e-6f ||
                fabsf(c.device_to_view_depth[1] - 1.0f) > 1e-6f || fabsf(c.tan_half_fov_x - 1.0f) > 1e-6f ||
                fabsf(c.fov_y - 1.5707964f) > 1e-5f) {
                printf("FAIL: camera near %.4f far %.4g d0 %.4f d1 %.4f tan %.4f fov %.4f flip %d\n", c.near_plane,
                       c.far_plane, c.device_to_view_depth[0], c.device_to_view_depth[1], c.tan_half_fov_x, c.fov_y,
                       (int)c.flip_depth);
                failures++;
            }
        }
        // An infinite projection (p22 0): FSR's factor 0 is the SDK's -FLT_EPSILON, so distances stay finite.
        float infinite[16] = {1.0f, 0, 0, 0, 0, 1.0f, 0, 0, 0, 0, 0, -2.0f, 0, 0, -1.0f, 0};
        if (!frameinterp_camera_from_projection(infinite, &c) ||
            !c.flip_depth || fabsf(c.device_to_view_depth[0]) > 1e-6f || fabsf(c.near_plane - 1.0f) > 1e-5f ||
            c.far_plane < 1e30f) {
            printf("FAIL: infinite camera near %.4f far %.4g d0 %.4f flip %d\n", c.near_plane, c.far_plane,
                   c.device_to_view_depth[0], (int)c.flip_depth);
            failures++;
        }
        float bad[16] = {1.0f, 0, 0, 0, 0, 1.0f, 0, 0, 0, 0, 0, -2.0f, 0, 1.0f, -1.0f, 0};
        if (frameinterp_camera_from_projection(bad, &c)) {
            printf("FAIL: a projection without the perspective w row was accepted\n");
            failures++;
        }
    }

    if (failures) {
        printf("test_frameinterp: %d failure(s)\n", failures);
        return 1;
    }
    printf("test_frameinterp: OK (%u dispatches, %u at the 8x maximum, 17 passes, hash %016llx, reset 0)\n", want_n,
           FRAMEINTERP_MAX_DISPATCHES, (unsigned long long)GOLDEN_1080P_HASH);
    return 0;
}
