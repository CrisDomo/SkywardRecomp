// The guards against crashes in the game's own code (runtime/hle/game_guards.c), on the recompiled game itself but
// without starting it: its functions are called on made-up objects in memory laid out like the game's.
//   test_game_guards GAME LIB [off]
// GAME: the extracted game files (1.0.1); LIB: the game library built from them. off: the hooks do nothing, to see that
// each case really crashes without its guard. Needs the player's own game files, so CI doesn't run it.
//   clang -std=gnu2x -rdynamic -Iruntime tools/test_game_guards.c runtime/hle/game_guards.c runtime/game_addresses.c -o t
#define _GNU_SOURCE
#include <dlfcn.h>
#include <setjmp.h>
#include <signal.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/mman.h>

#include "../runtime/game_addresses.h"
#include "../runtime/gamelib.h"
#include "../runtime/hle/game_guards.h"

#define BASE 0x7000000000ull
#define SPAN 0x5000000ull      // the image with its bss
#define HEAP 0x7010000000ull   // the made-up objects
#define STACK 0x7020000000ull
#define M64(a) (*(uint64_t *)(uintptr_t)(a))
#define M32(a) (*(uint32_t *)(uintptr_t)(a))
#define M16(a) (*(uint16_t *)(uintptr_t)(a))
#define M8(a) (*(uint8_t *)(uintptr_t)(a))

// The game's functions and globals the cases use (1.0.1).
enum : uint64_t {
    SOURCE_DTOR = 0x7000f4afcc, NEAREST = 0x7000f639e0, SOUND_MANAGER = 0x7002bfec78, GROUP_NAME = 0x700132d5dd,
    STRCMP_IMPORT = 0x700181c028, RACE_EXECUTE = 0x700060021c, HUD = 0x700183ca10, EVENT_MANAGER = 0x7001826ad0,
};

static const GameLibTables *g_t;
static bool g_off;
static sigjmp_buf g_back;
static uint64_t g_fault;
static void on_fault(int s, siginfo_t *i, void *u) { (void)s, (void)u; g_fault = (uint64_t)(uintptr_t)i->si_addr; siglongjmp(g_back, 1); }

// ---- what the game library wants from the runtime (the rest, which no case here reaches, stays unresolved)
volatile int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a, (void)b, (void)c; }
static uint64_t g_fake;  // a virtual function of a made-up object: returns 0 (and 0.0)
#define REACHED (g_fake + 0x80)  // (one that ends the call: the function got this far)
#define STRCMP (g_fake + 0x100)  // (the C library's, which main imports)
void rt_dispatch(Cpu *c) {
    if (c->pc == g_fake) { c->x[0] = 0; c->v[0] = 0; return; }
    if (c->pc == REACHED) siglongjmp(g_back, 3);
    if (c->pc == STRCMP) { c->x[0] = (uint64_t)(int64_t)strcmp((char *)(uintptr_t)c->x[0], (char *)(uintptr_t)c->x[1]); return; }
    size_t lo = 0, hi = *g_t->main_count;
    while (lo < hi) { size_t m = (lo + hi) / 2; if (g_t->main_addrs[m] < c->pc) lo = m + 1; else hi = m; }
    if (lo == *g_t->main_count || g_t->main_addrs[lo] != c->pc) { g_fault = c->pc; siglongjmp(g_back, 2); }
    g_t->main_fns[lo](c);
}
int rt_hook(Cpu *c, uint64_t site) { return g_off ? 0 : game_guard_hook(c, site); }

void rt_log(const char *f, ...) { (void)f; }
const char *game_release_label(const char *d, char *b, size_t n) { (void)d, (void)b, (void)n; return NULL; }

static Cpu g_c;
// Calls a game function; false: it crashed (g_fault: at which address).
static bool call(uint64_t f, uint64_t x0, uint64_t x1) {
    const int how = sigsetjmp(g_back, 1);
    if (how) return how == 3;
    memset(&g_c, 0, sizeof g_c);
    g_c.x[0] = x0, g_c.x[1] = x1, g_c.sp = STACK + 0x80000, g_c.pc = f;
    rt_dispatch(&g_c);
    return true;
}

static void *map(uint64_t at, uint64_t n) { return mmap((void *)(uintptr_t)at, n, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE | MAP_NORESERVE, -1, 0); }

static void lz4(const uint8_t *s, const uint8_t *end, uint8_t *o) {
    while (s < end) {
        const uint8_t t = *s++;
        size_t n = t >> 4;
        if (n == 15) do n += *s; while (*s++ == 255);
        while (n--) *o++ = *s++;
        if (s >= end) return;
        const size_t back = s[0] | s[1] << 8;
        s += 2, n = t & 15;
        if (n == 15) do n += *s; while (*s++ == 255);
        for (n += 4; n--; o++) *o = o[-(ptrdiff_t)back];
    }
}

// The main program at its address, its pointers (R_AARCH64_RELATIVE) filled in as the loader does.
static bool load(const char *game) {
    char path[1100];
    snprintf(path, sizeof path, "%s/exefs/main", game);
    FILE *f = fopen(path, "rb");
    if (!f || map(BASE, SPAN) == MAP_FAILED || map(HEAP, 1 << 24) == MAP_FAILED || map(STACK, 1 << 20) == MAP_FAILED) return false;
    static uint8_t nso[64 << 20];
    const size_t n = fread(nso, 1, sizeof nso, f);
    fclose(f);
    if (n < 0x100) return false;
    const uint32_t *h = (const uint32_t *)nso;
    for (int k = 0; k < 3; k++) {  // text, rodata, data: file offset, address, size; packed size at 0x60; flags: packed
        const uint32_t *g = h + 4 + 4 * k;
        uint8_t *to = (uint8_t *)(uintptr_t)(BASE + g[1]);
        if (h[3] >> k & 1) lz4(nso + g[0], nso + g[0] + h[0x18 + k], to); else memcpy(to, nso + g[0], g[2]);
    }
    const uint64_t mod = BASE + M32(BASE + 4), dyn = mod + M32(mod + 4);
    uint64_t rela = 0, size = 0;
    for (uint64_t d = dyn; M64(d); d += 16) { if (M64(d) == 7) rela = M64(d + 8); if (M64(d) == 8) size = M64(d + 8); }
    for (uint64_t r = BASE + rela; r < BASE + rela + size; r += 24)
        if ((uint32_t)M64(r + 8) == 1027) M64(BASE + M64(r)) = BASE + M64(r + 16);
    return rela && size;
}

static int g_failed;
static void check(const char *what, bool ok) { printf("%s %s\n", ok ? "ok  " : "FAIL", what); g_failed += !ok; }

// ---- the sound of the nearest enemy of a kind (D200, D201)
enum : uint64_t { MANAGER = HEAP, GROUP = HEAP + 0x10000, SRC_A = HEAP + 0x20000, SRC_B = HEAP + 0x21000, SRC_C = HEAP + 0x22000, VT = HEAP + 0x30000 };
static void link_source(uint64_t s) {  // (as the constructor's end does: 0x7000f4af6c)
    const uint64_t link = s + M16(GROUP + 0x6a), tail = M64(GROUP + 0x60);
    M64(link) = tail, M64(link + 8) = 0;
    if (tail) M64(tail + M16(GROUP + 0x6a) + 8) = s; else M64(GROUP + 0x58) = s;
    M64(GROUP + 0x60) = s;
    M16(GROUP + 0x68)++;
    M64(s) = VT, M64(s + 8) = VT, M64(s + 0x1f0) = GROUP;
    for (int k = 0x18; k < 0x98; k += 0x20) M64(s + 8 + k) = M64(s + 16 + k) = s + 8 + k;  // (its empty lists)
    M8(s + 0xe2) = 1;  // (already off the manager's playing list)
}
static void sound_scene(void) {
    memset((void *)(uintptr_t)HEAP, 0, 0x40000);
    for (int i = 0; i < 0x100; i++) M64(VT + 8 * i) = g_fake;
    M64(SOUND_MANAGER) = MANAGER;
    M64(MANAGER + 0x30) = GROUP, M16(MANAGER + 0x42) = 0;
    strcpy((char *)(uintptr_t)(GROUP + 0x2e), (const char *)(uintptr_t)GROUP_NAME);
    M16(GROUP + 0x6a) = 0x1e0;
    link_source(SRC_A), link_source(SRC_B), link_source(SRC_C);
}
static void sounds(void) {
    sound_scene();
    check("the nearest of three sources is found", call(NEAREST, MANAGER, GROUP_NAME) && g_c.x[0] == SRC_A && M8(GROUP + 0x99));
    // the nearest goes, and before the next sound tick another actor asks
    const bool gone = call(SOURCE_DTOR, SRC_A, 0);
    if (!gone) printf("     (crashed at %llx)\n", (unsigned long long)g_fault);
    check("its destructor runs and takes it off the list", gone && M64(GROUP + 0x58) == SRC_B && M16(GROUP + 0x68) == 2);
    const bool found = call(NEAREST, MANAGER, GROUP_NAME);
    const uint64_t n = g_c.x[0];
    check("the next question gets a living source", found && n == SRC_B);
    // (what the callers do with it: f_7000f41e90)
    const bool asked = found && n && call(M64(M64(n + 8) + 0x70), n + 8, 0);
    if (!asked) printf("     (crashed at %llx)\n", (unsigned long long)g_fault);
    check("which can be asked its distance", asked);
    sound_scene();
    M64(GROUP + 0x90) = SRC_B, M64(GROUP + 0x88) = SRC_B, M16(GROUP + 0x98) = 0x0101;
    check("another source goes: the known nearest stays known",
          call(SOURCE_DTOR, SRC_C, 0) && M64(GROUP + 0x90) == SRC_B && M64(GROUP + 0x88) == SRC_B && M16(GROUP + 0x98) == 0x0101);
}

// ---- the Wing Ceremony's clock before the HUD exists (F000, layer 12)
static void race(void) {
    enum : uint64_t { CLOCK = HEAP + 0x40000, HUD_OBJ = HEAP + 0x50000 };
    memset((void *)(uintptr_t)HEAP, 0, 0x60000);
    for (int i = 0; i < 0x100; i++) M64(VT + 8 * i) = g_fake;
    M64(EVENT_MANAGER) = HEAP + 0x31000, M64(HEAP + 0x31000) = VT;
    M64(CLOCK) = VT, M64(VT + 0x398) = REACHED;  // (the first call of f_7000a08d7c, the step every actor ends its tick with)
    M32(CLOCK + 0xc) = 0x100;   // running
    M64(CLOCK + 0x1650) = 5000;  // its time
    M8(CLOCK + 0xf78 + 0x64) = 1;  // (nothing to collide with)
    M64(HUD) = 0;
    const bool ran = call(RACE_EXECUTE, CLOCK, 0);
    if (!ran) printf("     (crashed at %llx)\n", (unsigned long long)g_fault);
    check("the race clock runs to its end without a HUD", ran);
    M64(HUD) = HUD_OBJ, M32(HUD_OBJ + 0x1ef8) = 0;
    check("and with one", call(RACE_EXECUTE, CLOCK, 0));
}

int main(int argc, char **argv) {
    if (argc < 3) return 2;
    g_off = argc > 3 && !strcmp(argv[3], "off");
    void *h = dlopen(argv[2], RTLD_LAZY | RTLD_LOCAL);
    GameLibEntry entry = h ? (GameLibEntry)dlsym(h, GAMELIB_ENTRY) : NULL;
    if (!entry) { printf("%s\n", dlerror()); return 2; }
    g_t = entry();
    char why[512];
    if (!load(argv[1])) { printf("no main program\n"); return 2; }
    if (!game_version_select(argv[1], why, sizeof why)) { printf("%s\n", why); return 2; }
    g_fake = HEAP + 0xfff000;
    M64(STRCMP_IMPORT) = STRCMP;
    struct sigaction sa = {.sa_sigaction = on_fault, .sa_flags = SA_SIGINFO | SA_NODEFER};
    sigaction(SIGSEGV, &sa, NULL), sigaction(SIGBUS, &sa, NULL);
    sounds(), race();
    printf(g_failed ? "%d failed\n" : "game guards: ok\n", g_failed);
    return g_failed != 0;
}
