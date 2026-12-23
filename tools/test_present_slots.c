// present_slots.h: the presenter's N-present schedule. Built and run by builder/crates/repotests/tests/ctests.rs.
#include <stdio.h>
#include <string.h>
#include "nvn/vulkan/present_slots.h"

static int fails, cases;

static void plan_is(const char *what, int slots, uint32_t stale, int cursor, int want, int n, const int *slot,
                    const bool *dropped, int next, PresentSlotStatus status) {
    cases++;
    PresentPlan p = present_slots_plan(slots, stale, cursor, want);
    if (p.n != n || p.status != status) {
        printf("FAIL %s: n %d status %d, wanted n %d status %d (%s)\n", what, p.n, (int)p.status, n, (int)status,
               p.why ? p.why : "(no reason)");
        fails++;
        return;
    }
    for (int i = 0; i < n; i++) {
        if (p.slot[i] != slot[i] || p.dropped[i] != (dropped ? dropped[i] : false)) {
            printf("FAIL %s: present %d slot %d dropped %d, wanted slot %d dropped %d\n", what, i, p.slot[i],
                   (int)p.dropped[i], slot[i], (int)(dropped ? dropped[i] : false));
            fails++;
            return;
        }
    }
    if (p.n == n && p.next != next) {
        printf("FAIL %s: next %d, wanted %d\n", what, p.next, next);
        fails++;
        return;
    }
    if (n == 0 && (!p.why || !*p.why)) {
        printf("FAIL %s: no reason with no presents\n", what);
        fails++;
    }
}

int main(void) {
    // happy: 3 slots cycle in order, the real frame first
    const int order3[3] = {0, 1, 2}, order_wrap[2] = {2, 0}, order_drop[2] = {2, 0}, order_fit[2] = {2, 3};
    const bool drop1[2] = {true, false};
    plan_is("3 slots in order", 3, 0, 0, 3, 3, order3, NULL, 0, PRESENT_SLOT_OK);
    plan_is("3 slots wrap", 3, 0, 2, 2, 2, order_wrap, NULL, 1, PRESENT_SLOT_OK);
    // staleness: slot 1 still in flight: present 1 takes 2 (a drop), present 2 takes 0
    plan_is("stale slot dropped", 3, 1u << 1, 1, 2, 2, order_drop, drop1, 1, PRESENT_SLOT_OK);
    // a plan that fits fewer than asked still returns what fits, with its reason
    plan_is("partial fit", 4, 0x3u, 0, 4, 2, order_fit, drop1, 0, PRESENT_SLOT_OK);
    // failure: every slot stale, no present planned (never a wait or a spin)
    plan_is("all stale", 3, 0x7u, 0, 2, 0, NULL, NULL, 0, PRESENT_SLOT_ALL_STALE);
    plan_is("zero slots", 0, 0, 0, 1, 0, NULL, NULL, 0, PRESENT_SLOT_NO_SLOTS);
    plan_is("negative slots", -2, 0, 0, 1, 0, NULL, NULL, 0, PRESENT_SLOT_NO_SLOTS);
    plan_is("overflow slots", PRESENT_SLOTS_MAX + 1, 0, 0, 1, 0, NULL, NULL, 0, PRESENT_SLOT_OVERFLOW);
    plan_is("overflow presents", 3, 0, 0, 4, 0, NULL, NULL, 0, PRESENT_SLOT_OVERFLOW);
    plan_is("huge request", 3, 0, 0, 1000000, 0, NULL, NULL, 0, PRESENT_SLOT_OVERFLOW);
    plan_is("huge table", 1000000, 0, 0, 1, 0, NULL, NULL, 0, PRESENT_SLOT_OVERFLOW);
    plan_is("no presents", 3, 0, 1, 0, 0, NULL, NULL, 1, PRESENT_SLOT_OK);
    // the full table: 8 slots, 8 presents
    {
        const int eight[8] = {0, 1, 2, 3, 4, 5, 6, 7};
        plan_is("eight presents", PRESENT_SLOTS_MAX, 0, 0, PRESENT_SLOTS_MAX, PRESENT_SLOTS_MAX, eight, NULL, 0,
                PRESENT_SLOT_OK);
    }
    printf("%s (%d cases)\n", fails ? "FAILED" : "OK", cases);
    return fails != 0;
}
