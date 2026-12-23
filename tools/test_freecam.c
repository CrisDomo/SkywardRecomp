// Free camera's stick decision (runtime/freecam.h, used by runtime/hle/input.c): which right-stick input turns the
// camera (L synthesized) and which stays a sword action.
//   #76: a slow stick deflection just past the deadzone used to reach the game with no L and swung the sword;
//        any deadzone-surviving deflection is camera now.
//   #91: a motion swing is a right-stick flick; synthesizing L for it turned every sword swing into a camera pan
//        when Free camera was on. A flick frame never synthesizes L.
// Build: clang -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_freecam.c && ./a.out
#include "freecam.h"

#include <stdio.h>

static int g_fail, g_checks;
#define CHECK(c, ...) do { g_checks++; if (!(c)) { g_fail++; printf("FAIL %s:%d: %s -- ", __FILE__, __LINE__, #c); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    // #76: a deflection just past the deadzone (the stick's own deadzone already ran, so this is what reaches input.c)
    CHECK(freecam_camera(false, false, false, 3000, 0), "a small stick deflection turns the camera");
    CHECK(freecam_camera(false, false, false, 0, 2500), "a small vertical deflection turns the camera");
    CHECK(freecam_camera(false, false, false, 20000, -9000), "a strong deflection still turns the camera");
    // rest: no deflection, no mouse camera
    CHECK(!freecam_camera(false, false, false, 0, 0), "a stick at rest does nothing");
    // #91: a motion swing's flick frame is a sword action, however strong
    CHECK(!freecam_camera(false, true, false, 0, 0), "a gyro flick alone swings the sword, no camera");
    CHECK(!freecam_camera(false, true, false, 12000, 0), "a gyro flick during a stick deflection is the sword's frame");
    // the mouse's camera keeps working (its own hook carries the motion, L is synthesized for it)
    CHECK(freecam_camera(false, false, true, 0, 0), "the mouse's camera synthesizes L");
    CHECK(!freecam_camera(true, false, true, 5000, 0), "a held L / ZR / ZL / R or a mouse sword action withholds the camera");
    // the mouse's sword flick (no_cam) withholds too
    CHECK(!freecam_camera(true, false, false, 0, 0), "a withheld frame does nothing");
    // Exhaustive over the decision's equivalence classes: every boolean combination, and stick values across
    // the classes that matter (rest, just past the deadzone, the old 8000 threshold, full deflection).
    // The old threshold logic (|stick| > 8000, flicks ignored) fails this block: small deflections and flicks.
    const int32_t vals[] = {0, 1, -1, 3000, -3000, 7999, 8000, 8001, 32767, -32767, -32768};
    for (int s = 0; s < 2; s++) for (int f = 0; f < 2; f++) for (int m = 0; m < 2; m++)
        for (unsigned i = 0; i < sizeof vals / sizeof *vals; i++) for (unsigned j = 0; j < sizeof vals / sizeof *vals; j++) {
            const int32_t rx = vals[i], ry = vals[j];
            const bool want = !s && !f && (m || rx || ry);
            const bool got = freecam_camera(s, f, m, rx, ry);
            CHECK(got == want, "synth_off=%d flicking=%d mouse_cam=%d stick=(%d,%d): got %d want %d", s, f, m, rx, ry, got, want);
            if (s || f) CHECK(!got, "a withheld or flick frame never turns the camera (s=%d f=%d)", s, f);
            if (!m && !rx && !ry) CHECK(!got, "rest with no mouse camera does nothing");
        }
    printf("%d checks, %d failed\n", g_checks, g_fail);
    if (g_fail) return 1;
    printf("freecam: all cases passed\n");
    return 0;
}
