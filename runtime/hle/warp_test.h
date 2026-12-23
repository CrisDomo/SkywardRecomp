// The stage audit (debug; docs/debug-hooks.md LARECOMP_WARP_LIST): the game's own dScGame_c::triggerEntrance, called for
// one place after the other, with some walking and button presses in each. warp_test.c
#pragma once
#include <stdbool.h>
#include <stdint.h>

#include "../cpu.h"

void warp_test_poll(Cpu *c);  // a guest thread, once per pad poll
bool warp_test_input(uint64_t *buttons, int32_t *lx, int32_t *ly);  // what the audit presses (false: it isn't running)
