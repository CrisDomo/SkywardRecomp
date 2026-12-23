// Slow-frame log (runtime/nvn/slowframe.c): a slow frame within 2 s of a level change is counted only, unless
// LARECOMP_SLOW_FRAME_LOADS=1 asks for its detail too. builder/crates/repotests/tests/native_tests.rs.
#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "nvn/slowframe.h"

static const char *g_level = "Field";
static int g_play = 1;
const char *game_level_name(void) { return g_level; }
int game_in_play(void) { return g_play; }
uint64_t renderer_present_count(void) { return 1; }
uint64_t rq_render_longest(const char **what) { *what = NULL; return 0; }
uint64_t rq_render_cpu_ns(void) { return 0; }
void renderer_slow_counters(uint64_t *submits, uint64_t *gpu_wait_ns, uint64_t *imports) { *submits = *gpu_wait_ns = *imports = 0; }
ShaderInfo *maxwell_translate(const uint8_t *code, size_t max_size, int stage, const ShaderKey *key) { (void)code, (void)max_size, (void)stage, (void)key; return NULL; }
uint64_t plat_now_ns(void) { return 0; }
__thread uint64_t g_rq_wait_ns, g_blocked_ns, g_present_ns;

int main(int argc, char **argv) {
    putenv("LARECOMP_SLOW_FRAME_MS=20");
    if (argc == 2 && !strcmp(argv[1], "loads")) putenv("LARECOMP_SLOW_FRAME_LOADS=1");
    uint64_t t = 1000000000ull;
    for (int i = 0; i < 40; i++) slow_frame_present(t += 8333333ull, 0);  // steady play
    g_level = "Dungeon";
    slow_frame_present(t += 60000000ull, 0);                              // a 60 ms frame as the level changes
    for (int i = 0; i < 40; i++) slow_frame_present(t += 8333333ull, 0);
    t += 3000000000ull;                                                   // 3 s later: the load window is over
    slow_frame_present(t += 60000000ull, 0);                              // a 60 ms frame in play
    return 0;
}
