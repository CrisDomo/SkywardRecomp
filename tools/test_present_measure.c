// interp_measure.h: the LARECOMP_INTERP=measure present count. Built and run by builder/crates/repotests/tests/ctests.rs.
#include <stdio.h>

#include "nvn/vulkan/interp_measure.h"

static int fails, cases;

static void expect(int refresh_hz, int presents, int has_reason) {
    const char *why = "stale";
    int n = interp_measure_presents(refresh_hz, &why);
    cases++;
    if (n != presents) {
        printf("FAIL: %d Hz -> %d presents, wanted %d\n", refresh_hz, n, presents);
        fails++;
    }
    if (!!why != has_reason || (why && !*why)) {
        printf("FAIL: %d Hz -> reason %s, wanted %s\n", refresh_hz, why ? (why[0] ? why : "(empty)") : "(none)",
               has_reason ? "one" : "none");
        fails++;
    }
}

int main(void) {
    expect(60, 2, 0);       // the acceptance case: a fixed 60 Hz window presents twice per game frame
    expect(144, 2, 0);
    expect(24, 2, 0);
    expect(480, 2, 0);
    expect(0, 1, 1);        // no refresh reported: one present and a reason, never a scale by zero
    expect(-60, 1, 1);
    expect(23, 1, 1);
    expect(100000, 1, 1);
    expect(481, 1, 1);
    printf("%s (%d cases)\n", fails ? "FAILED" : "OK", cases);
    return fails != 0;
}
