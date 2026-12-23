#include "warp_test.h"

#include <stdio.h>
#include <stdlib.h>
#include <string.h>

#include "../game_addresses.h"
#include "../rt.h"

void guest_call(Cpu *c, uint64_t addr);
uint64_t renderer_present_count(void);

// dScGame_c::SpawnInfo, from its stage name on (the same layout as in the Wii game: zeldaret/ss d_sc_game.h)
typedef struct { char stage[32]; uint16_t fade; uint8_t room, layer, entrance, night, trial, type; int8_t unk; } SpawnInfo;
typedef struct { char stage[32]; unsigned room, layer, entrance, night; } Place;

enum { IDLE, ASKED, THERE, DONE };
static int g_on = -1, g_state, g_n, g_at;
static Place *g_places;
static uint64_t g_since, g_step = 600;

static bool init(void) {
    if (g_on >= 0) return g_on;
    const char *path = getenv("LARECOMP_WARP_LIST"), *step = getenv("LARECOMP_WARP_STEP");
    g_on = 0;
    FILE *f = path && *path ? fopen(path, "r") : NULL;
    if (!f) return false;
    if (step && atoi(step) > 0) g_step = (uint64_t)atoi(step);
    char line[128];
    while (fgets(line, sizeof line, f)) {
        Place p = {.night = 2};
        if (sscanf(line, "%31[A-Za-z0-9_] %u %u %u %u", p.stage, &p.room, &p.layer, &p.entrance, &p.night) < 4) continue;
        Place *more = realloc(g_places, sizeof *more * (size_t)(g_n + 1));
        if (!more) break;
        g_places = more;
        g_places[g_n++] = p;
    }
    fclose(f);
    LOG("[warp] %d places, %llu frames in each\n", g_n, (unsigned long long)g_step);
    return g_on = g_n > 0;
}

static void ask(Cpu *c, const Place *p) {
    static char stage[32];
    memcpy(stage, p->stage, sizeof stage);
    if (!g_at) LOG("[warp] scene %llx, this %llx, reload %x\n", (unsigned long long)*(uint64_t *)(uintptr_t)GA(GAME_SCENE_PTR), (unsigned long long)*(uint64_t *)(uintptr_t)GA(SS_GAME_SCENE_THIS), *(uint16_t *)(uintptr_t)(*(uint64_t *)(uintptr_t)GA(SS_GAME_SCENE_THIS) + 0x350));
    LOG("[warp] %d/%d %s room %u layer %u entrance %u night %u\n", g_at + 1, g_n, p->stage, p->room, p->layer, p->entrance, p->night);
    static Cpu saved;
    saved = *c;
    c->sp = (c->sp - 64) & ~15ull;
    c->x[0] = *(uint64_t *)(uintptr_t)GA(SS_GAME_SCENE_THIS);
    c->x[1] = (uint64_t)(uintptr_t)stage;
    c->x[2] = p->room, c->x[3] = p->layer, c->x[4] = p->entrance, c->x[5] = p->night;
    c->x[6] = 2;                                       // (the trial state stays)
    c->x[7] = 0;                                       // (a black fade)
    *(uint64_t *)(uintptr_t)c->sp = 15;                // of 15 frames
    *(uint64_t *)(uintptr_t)(c->sp + 8) = 0xff;
    guest_call(c, GA(SS_TRIGGER_ENTRANCE));
    *c = saved;
}

void warp_test_poll(Cpu *c) {
    extern int game_in_play(void);
    if (!init() || g_state == DONE || !GA(SS_TRIGGER_ENTRANCE) || !*(uint64_t *)(uintptr_t)GA(SS_GAME_SCENE_THIS)) return;
    const uint64_t f = renderer_present_count();
    const SpawnInfo *now = (const SpawnInfo *)(uintptr_t)GA(GAME_STAGE_NAME);
    // (the title and the file select run in a game scene too: Skyloft's layer 28)
    if (!game_in_play() || (!strcmp(now->stage, "F000") && now->layer == 28)) { if (g_state == IDLE) g_since = f; return; }
    const Place *p = &g_places[g_at];
    switch (g_state) {
    case IDLE:
        if (f - g_since < g_step) return;  // (the save's own place first)
        break;
    case ASKED:
        // (the game may send Link on at once, to another layer or stage: that counts as there after a while)
        if (strcmp(now->stage, p->stage) && f - g_since < 4 * g_step) return;
        if (strcmp(now->stage, p->stage)) LOG("[warp] %s: never came up, the game is in %.31s\n", p->stage, now->stage);
        g_state = THERE, g_since = f;
        return;
    case THERE:
        if (f - g_since < g_step) return;
        LOG("[warp] ok %d %s -> %.31s room %u layer %u entrance %u\n", g_at + 1, p->stage, now->stage, now->room, now->layer, now->entrance);
        if (++g_at == g_n) {
            g_state = DONE;
            LOG("[warp] done\n");
            return;
        }
        break;
    }
    ask(c, &g_places[g_at]);
    g_state = ASKED, g_since = f;
}

bool warp_test_input(uint64_t *buttons, int32_t *lx, int32_t *ly) {
    if (g_on <= 0 || g_state != THERE) return false;
    // half a second each: walk one way, swing or roll, turn; A now and then answers texts and doors
    static const int32_t dir[8][2] = {{0, 1}, {0, 1}, {1, 0}, {0, -1}, {-1, 0}, {0, 1}, {1, 0}, {0, -1}};
    static const uint8_t press[8] = {0, 0, 1, 0, 3, 0, 1, 2};  // A B X Y
    const uint64_t t = renderer_present_count() - g_since, k = t / 30 % 8;
    *lx = dir[k][0] * 32767, *ly = dir[k][1] * 32767;
    if (t % 30 < 8 && t > 60) *buttons |= 1ull << press[k];
    return true;
}
