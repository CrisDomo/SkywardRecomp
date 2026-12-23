// Hook points: instructions of the game's code that call into the runtime (builder/crates/sem/src/patches.rs HOOKS). The generated
// code at a hook site runs `rt_hook(c, site)` first; what a hook does lives here, so changing it rebuilds the app,
// not the game code.
//
// rt_hook returns 0: run the site's own instruction, 1: the hook did it all, 2..: jump to the site's targets
// (HOOKS[site][1], in order).
#include "../cpu.h"
#include "../game_addresses.h"
#include "../rt.h"
#include "../settings.h"
#include "game_guards.h"
#include "ss_cheats.h"
#include <math.h>
#include <stdlib.h>

// Native mouse look (builder/crates/sem/src/patches.rs HOOKS at GA(MOUSELOOK_POLAR_SITE), f_7000b51e38's polar->position conversion). The mouse
// motion built up since the last frame (taken from runtime/hle/input.c) is added to the stack pitch/yaw before they are
// converted to the camera position, so it turns the camera 1:1 with no easing and persists across frames (next frame
// re-derives the angles from the written position).
extern void mouse_look_take(float *dyaw, float *dpitch);  // runtime/hle/input.c
extern void mouse_look_hook_ran(void);                    // runtime/hle/input.c: the camera is in the mode this hook turns
extern int game_in_play(void);                            // runtime/hle/warp.c

static void rt_mouselook_polar(Cpu *c) {
    static int off = -1;
    if (off < 0) off = getenv("LARECOMP_NO_MOUSELOOK") != NULL;  // (to tell whether this hook is what a camera problem is)
    if (off) return;
    float dyaw, dpitch;
    mouse_look_take(&dyaw, &dpitch);  // (always: off-play deltas are dropped, so nothing jumps on return)
    if (!game_in_play()) return;
    mouse_look_hook_ran();            // (input.c sends the mouse as a stick instead whenever this is not running)
    if (dyaw == 0.0f && dpitch == 0.0f) return;  // nothing to add: the game's own angles are left exactly as they are
    float *pitch = (float *)(uintptr_t)(c->sp + 0x15c);
    float *yaw   = (float *)(uintptr_t)(c->sp + 0x160);
    // +yaw orbits the camera left around the target (the polar conversion's x = r cos(v) sin(yaw)): mouse right is -yaw.
    *yaw = remainderf(*yaw - dyaw * 57.29578f, 360.0f);
    // The mouse may not push the pitch past +-60 degrees, but a pitch the game has put beyond that is never pulled back.
    const float dp = dpitch * 57.29578f;
    float np = *pitch + dp;
    if (dp > 0.0f && np > 60.0f) np = fmaxf(*pitch, 60.0f);
    if (dp < 0.0f && np < -60.0f) np = fminf(*pitch, -60.0f);
    *pitch = np;
}

extern bool g_arabic_active;
int arabic_hook(Cpu *c, uint64_t site);

int rt_hook(Cpu *c, uint64_t site) {
    if (g_arabic_active) {
        int r = arabic_hook(c, site);
        if (r) return r;
    }
    if (g_ga && GA(MOUSELOOK_POLAR_SITE) && site == GA(MOUSELOOK_POLAR_SITE)) rt_mouselook_polar(c);
    return game_guard_hook(c, site);  // (mostly 0: the site's own instruction still runs)
}

// builder/crates/sem/src/patches.rs's SS HD cheat sites: each keeps its own instruction when the menu's setting is off.
int rt_ss_invincible(void) { return g_settings.cheat_invincible; }
float rt_ss_move_speed(void) { return ss_speed(g_settings.cheat_move_speed); }
float rt_ss_run_speed(void) { return ss_speed(g_settings.cheat_run_speed); }
int rt_ss_beetle(void) { return g_settings.cheat_beetle; }
int rt_ss_hit_range(void) { return g_settings.cheat_hit_range; }
float rt_ss_game_speed(void) { return ss_game_speed(g_settings.cheat_game_speed); }
