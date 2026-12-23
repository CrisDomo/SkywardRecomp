#ifndef SKYWARD_GAME_SCENE_H
#define SKYWARD_GAME_SCENE_H

// Whether SS's game scene is up (runtime/hle/warp.c game_in_play). The scene is dScGame_c, the one the game runs from a
// loaded file until it returns to the title; the game keeps its pointer in a global (GA(GAME_SCENE_PTR): set when the scene
// is created, cleared when it is destroyed). Header-only, no game types: builder/crates/repotests/tests/ctests.rs runs it.
//
// holder: the guest address of that global (0: this build has none). start_screen: the start screen is up, so no game is
// loaded and nothing there may be read.
#include <stdint.h>

static inline int game_scene_alive(uint64_t holder, int start_screen) {
    if (start_screen || !holder) return 0;
    return *(const volatile uint64_t *)(uintptr_t)holder != 0;
}

#endif
