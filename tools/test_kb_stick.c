// Keyboard stick scaling (runtime/kb_stick.h, used by runtime/hle/input.c recompute_keyboard): the invariant
// behind 7f536640 — a diagonal held-key pair must land on the unit circle, because (32767, 32767) is outside the
// stick's range and the game does not read it as northeast.
// The input domain is finite and tiny (each axis is a held-key difference in {-1, 0, 1}), so this test is
// exhaustive over all 9 pairs: a proof over the whole domain, not a sample.
// Build: clang -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_kb_stick.c && ./a.out
#include "kb_stick.h"

#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>

static int g_fail, g_checks;
#define CHECK(c, ...) do { g_checks++; if (!(c)) { g_fail++; printf("FAIL %s:%d: %s -- ", __FILE__, __LINE__, #c); printf(__VA_ARGS__); printf("\n"); } } while (0)

int main(void) {
    for (int x = -1; x <= 1; x++) for (int y = -1; y <= 1; y++) {
        const kb_stick_xy p = kb_stick_pair(x, y);
        const int32_t ox = p.x, oy = p.y;
        const int32_t m = x && y ? 23170 : 32767;
        CHECK(ox == x * m && oy == y * m, "(%d,%d) -> (%d,%d), want (%d,%d)", x, y, ox, oy, x * m, y * m);
        const int64_t mag2 = (int64_t)ox * ox + (int64_t)oy * oy;
        CHECK(mag2 <= (int64_t)32768 * 32768, "(%d,%d) magnitude^2 %lld exceeds the unit circle", x, y, (long long)mag2);
        CHECK(labs(ox) <= 32767 && labs(oy) <= 32767, "(%d,%d) -> (%d,%d) outside int16 stick range", x, y, ox, oy);
        CHECK((x == 0) == (ox == 0) && (y == 0) == (oy == 0), "(%d,%d) -> (%d,%d) axis not preserved", x, y, ox, oy);
        CHECK((x == 0 || ((ox > 0) == (x > 0))) && (y == 0 || ((oy > 0) == (y > 0))), "(%d,%d) -> (%d,%d) sign flipped", x, y, ox, oy);
    }
    printf("%d checks, %d failed\n", g_checks, g_fail);
    if (g_fail) return 1;
    printf("kb_stick: all cases passed\n");
    return 0;
}
