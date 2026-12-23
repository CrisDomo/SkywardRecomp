// See game_guards.h. Test: tools/test_game_guards.c (the recompiled functions on made-up objects).
#include "game_guards.h"

#include <stdbool.h>
#include <stdio.h>

#include "../game_addresses.h"

#define AT64(p) (*(uint64_t *)(uintptr_t)(p))
#define AT8(p) (*(uint8_t *)(uintptr_t)(p))

// The sound sources of one kind of enemy form a group, and the group remembers which one is nearest: at +0x88 for its
// music (valid while +0x98 is set) and at +0x90 for its voice (+0x99). Only the sound tick forgets both. A source's
// destructor (f_7000f4afcc) takes it off the group's list but not out of these two, so until the next tick the group
// can still name a source that is gone; f_7000f639e0 hands it out and its caller calls through the freed memory (the
// stage audit's crash in D200 and D201: "no function at ffffffffffffffe8"). x20: the source, x8: its group.
static void source_gone(uint64_t group, uint64_t source) {
    for (int k = 0; k < 2; k++)
        if (AT64(group + 0x88 + 8 * k) == source) AT64(group + 0x88 + 8 * k) = 0, AT8(group + 0x98 + k) = 0;
}

int game_guard_hook(Cpu *c, uint64_t site) {
    if (!g_ga) return 0;
    if (GA(SOUND_SOURCE_GONE_SITE) && site == GA(SOUND_SOURCE_GONE_SITE)) source_gone(c->x[8], c->x[20]);
    // The Wing Ceremony's clock (f_700060021c) shows its time on the HUD, which it takes for granted. Without one
    // (x21: it isn't made yet when the stage is entered another way than the story's) it reads a null pointer. It has a
    // way past the display, for the times it isn't running: that way then, and what it had to show waits for the HUD.
    if (GA(RACE_CLOCK_HUD_SITE) && site == GA(RACE_CLOCK_HUD_SITE) && !c->x[21]) {
        static bool told;
        if (!told) fprintf(stderr, "[guard] the race clock ran without a HUD\n");
        told = true;
        return 2;
    }
    return 0;
}
