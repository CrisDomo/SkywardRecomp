// Keyboard stick scaling (issue fix 7f536640): two held keys make a diagonal, and (32767, 32767) lies outside
// the stick's range — the game does not read it as northeast. Scale a diagonal onto the unit circle
// (32767 / sqrt 2, rounded to 23170, as the d-pad walk in runtime/hle/input.c does).
// Header-only C with no runtime dependency, so tools/test_kb_stick.c runs it headless (same pattern as freecam.h).
#pragma once
#include <stdint.h>

// x / y are the held-key differences in {-1, 0, 1}; the output domain is therefore exactly 9 pairs.
// Returned by value: input.c's stick axes are _Atomic int32_t.
typedef struct { int32_t x, y; } kb_stick_xy;
static inline kb_stick_xy kb_stick_pair(int x, int y) {
    const int32_t m = x && y ? 23170 : 32767;
    return (kb_stick_xy){x * m, y * m};
}
