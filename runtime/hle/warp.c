// The game's state as the runtime sees it, and the C++ exceptions it throws. (LA's warp and give-item machinery lived
// here: its level-jump request and AddItem addresses have no SS counterpart.)
#include "../game_addresses.h"
#include <stdint.h>
#include <string.h>
#include "../crash_detect.h"

#include "../hle.h"
#include "game_scene.h"

int g_start_screen;  // runtime/ui/launcher.mm: the start screen is up - before the first boot nothing is loaded here

// The game is in play: its scene object exists, from a loaded file until the return to the title (cutscenes and the pause
// menu included; the title, the file select and a reboot are not). SS's scene is dScGame_c, and the game keeps its pointer
// in GA(GAME_SCENE_PTR). 0 where the table has no address for the build.
int game_in_play(void) {
    static int last = -1;
    int in = game_scene_alive(GA(GAME_SCENE_PTR), g_start_screen);
    if (in != last) {  // (a change, from any thread: said once, so a log shows what the game was doing)
        last = in;
        LOG("[game] %s\n", in ? "the game scene is up: in play" : "no game scene: title, file select or loading");
    }
    return in;
}

// The current stage name ("F000", "F020"...; dScGame_c::currentSpawnInfo.stageName) and camera zone. Frame pacing
// (runtime/nvn/pace.c) hashes them as the scene a frame shows, the slow-frame log and the renderers' level-change checks
// compare the name; the crash note keeps the stage. "-" before the game is in play or where the table has no address.
static char g_stage[16];
const char *game_level_name(void) {
    if (!g_ga || !GA(GAME_STAGE_NAME)) return "-";
    const char *s = (const char *)(uintptr_t)GA(GAME_STAGE_NAME);
    char tmp[16];
    int i = 0;
    for (; i < 15 && s[i]; i++) {
        unsigned char ch = (unsigned char)s[i];
        if (ch < 0x20 || ch > 0x7e) return "-";
        tmp[i] = (char)ch;
    }
    tmp[i] = 0;
    if (!i) return "-";
    if (strcmp(tmp, g_stage)) {
        memcpy(g_stage, tmp, sizeof g_stage);
        LOG("[stage] %s\n", g_stage);
        crash_detect_stage(g_stage);
    }
    return g_stage;
}
uint64_t game_camera_zone(void) { return 0; }

// Debug: who calls vector::at() out of range? Log the guest return address and frame chain, then stop.
HLE_FUNC("_ZNKSt3__120__vector_base_commonILb1EE20__throw_out_of_rangeEv", rt_vector_oor) {
    LOG("[oor] vector::at out of range: lr %llx\n", (unsigned long long)c->x[30]);
    uint64_t fp = c->x[29];
    for (int i = 0; i < 12 && fp; i++) {
        uint64_t next = *(uint64_t *)(uintptr_t)fp, ret = *(uint64_t *)(uintptr_t)(fp + 8);
        LOG("[oor]   frame %d ret %llx\n", i, (unsigned long long)ret);
        fp = next;
    }
    LOG("[oor] regs x0 %llx x1 %llx x2 %llx x8 %llx x9 %llx x19 %llx x20 %llx x21 %llx\n", (unsigned long long)c->x[0],
        (unsigned long long)c->x[1], (unsigned long long)c->x[2], (unsigned long long)c->x[8], (unsigned long long)c->x[9],
        (unsigned long long)c->x[19], (unsigned long long)c->x[20], (unsigned long long)c->x[21]);
    FATAL("vector::at out of range (see [oor] lines)\n");
}

// Any C++ exception the game throws ends the game here: recompiled code can't unwind to a catch, so a throw always
// ended in std::terminate - "no function at <heap address> (lr=... get_terminate+20)", which says nothing about what
// was thrown or where (issues #41, #60, #155: an empty event handler, caught by the game on the Switch; hooks.c skips
// that call now). Name the exception (its type_info, x1) and the game code that threw it, then stop as before.
HLE_FUNC("__cxa_throw", rt_cxa_throw) {
    uint64_t ti = c->x[1], nm = ti >= GUEST_LO && ti < GUEST_HI ? LD64(ti + 8) : 0;  // (type_info: vtable, name)
    nm &= ~(1ull << 63);  // (libc++ marks non-unique type names in bit 63)
    const char *type = nm >= GUEST_LO && nm < GUEST_HI ? (const char *)(uintptr_t)nm : "?";
    LOG("[throw] uncaught C++ exception %.80s thrown at %llx\n", type, (unsigned long long)c->x[30]);
    uint64_t fp = c->x[29];
    for (int i = 0; i < 12 && fp >= GUEST_LO && fp < GUEST_HI; i++, fp = LD64(fp))
        LOG("[throw]   frame %d ret %llx\n", i, (unsigned long long)LD64(fp + 8));
    FATAL("uncaught C++ exception %.80s thrown at %llx (see [throw] lines)\n", type, (unsigned long long)c->x[30]);
}
