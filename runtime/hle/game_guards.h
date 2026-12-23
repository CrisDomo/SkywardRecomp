// Guards against crashes in the game's own code: places where it trusts something that can be gone or not there yet.
// Called by rt_hook (hooks.c) at the sites in builder/crates/sem/src/patch_table.rs; the return value is rt_hook's.
#pragma once
#include <stdint.h>

#include "../cpu.h"

int game_guard_hook(Cpu *c, uint64_t site);
