
#include <stdio.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <errno.h>
#include "rt.h"
#include "gamelib.h"
#ifdef __linux__
#include <sys/mman.h>
// The `load` scenarios below run the real loader_load on synthetic
// NSOs, so the fixed guest bases must be backed (anonymous, lazy —
// only the small synthetic footprints are touched). Elsewhere the
// overlap-predicate tests never call plat_commit; keep the no-op.
void plat_commit(uint64_t a, uint64_t s) {
    uintptr_t lo = (uintptr_t)(a & ~0xFFFull);
    uintptr_t hi = (uintptr_t)((a + s + 0xFFF) & ~0xFFFull);
    if (hi <= lo) return;
    if (mmap((void *)lo, hi - lo, PROT_READ | PROT_WRITE,
             MAP_PRIVATE | MAP_ANONYMOUS | MAP_FIXED_NOREPLACE, -1, 0) == MAP_FAILED && errno != EEXIST) {
        fprintf(stderr, "harness plat_commit mmap failed at %llx: %s\n",
                (unsigned long long)a, strerror(errno));
        _Exit(43);
    }
}
#else
void plat_commit(uint64_t a, uint64_t s) { (void)a; (void)s; }
#endif
// stubs for loader.c's host references (the predicate never calls them)
static HostFn host_impl;  // the binding test: every import has this host function
HostFn hle_lookup_impl(const char *n) { (void)n; return host_impl; }
uint64_t hle_register(const char *n, HostFn f) { (void)n; return f ? 0xB057 : 0; }
static const GameLibTables *lib_tables;
const GameLibTables *gamelib_tables(void) { return lib_tables; }
void rt_fatal_msg(const char *fmt, ...) { (void)fmt; }
void rt_fatal_trace(void) { printf("FATAL\n"); fflush(stdout); _Exit(42); }
#include "loader.c"
static int fails;
static void expect(const char *what, int got, int want) {
    if (got != want) { printf("FAIL %s got=%d want=%d\n", what, got, want); fails++; }
    else printf("ok %s\n", what);
}
static void some_host_fn(Cpu *c) { (void)c; }
// The game's shader compiler (glslc*, subsdk0) binds to the game's own code when the library has it: a mod's object whose
// shader only that compiler can make is invisible otherwise. Every other import keeps the host's function.
static void compiler_binding(void) {
    static const char names[] = "\0glslcCompile\0nvnOther";
    static Elf64Sym in_main[3], in_sub[3];
    in_main[1].name = in_sub[1].name = 1, in_main[2].name = in_sub[2].name = 14;
    in_sub[1].shndx = in_sub[2].shndx = 1, in_sub[1].value = 0x40, in_sub[2].value = 0x80;
    g_modules[0] = (Module){.name = "main", .base = MAIN_BASE, .symtab = (uint64_t)(uintptr_t)in_main, .strtab = (uint64_t)(uintptr_t)names, .nsyms = 3};
    g_modules[1] = (Module){.name = "subsdk0", .base = SUBSDK0_BASE, .symtab = (uint64_t)(uintptr_t)in_sub, .strtab = (uint64_t)(uintptr_t)names, .nsyms = 3};
    g_nmodules = 2;
    host_impl = some_host_fn;
    static uint64_t n = 5;
    static GameLibTables t;
    expect("no library: the stand-in", resolve(&g_modules[0], 1) == 0xB057, 1);
    lib_tables = &t;
    expect("a library without subsdk0: the stand-in", resolve(&g_modules[0], 1) == 0xB057, 1);
    t.subsdk0_count = &n;
    expect("the game's own compiler", resolve(&g_modules[0], 1) == SUBSDK0_BASE + 0x40, 1);
    expect("another import: the host's", resolve(&g_modules[0], 2) == 0xB057, 1);
    g_nmodules = 0, host_impl = NULL, lib_tables = NULL;
}
int main(int argc, char **argv) {
    if (argc >= 3 && !strcmp(argv[1], "load")) {
        // Real loader_load over a synthetic exefs dir (argv[2]), with
        // an optional extra module file/base (argv[3]/argv[4]).
        const char *extra = argc > 3 && strcmp(argv[3], "-") ? argv[3] : NULL;
        uint64_t ebase = argc > 4 ? strtoull(argv[4], NULL, 0) : 0;
        loader_load(argv[2], NULL, NULL, extra ? "extra" : NULL, extra, ebase);
        printf("LOAD_OK nmodules=%d names=", g_nmodules);
        for (int i = 0; i < g_nmodules; i++) printf("%s%s", i ? "," : "", g_modules[i].name);
        printf("\n");
        return 0;
    }
    Module main_m = {.name = "main", .base = MAIN_BASE, .size = 0x2D034000ull, .total = 0x2D033000ull};
    Module sub0 = {.name = "subsdk0", .base = SUBSDK0_BASE, .size = 0x9CA000ull, .total = 0x9C8000ull};
    Module sub1 = {.name = "subsdk1", .base = SUBSDK1_BASE, .size = 0x6A7000ull, .total = 0x6A6000ull};
    Module sub8 = {.name = "subsdk8", .base = 0x702E0A1000ull, .size = 0x4000ull, .total = 0x4000ull};
    Module clash = {.name = "clash", .base = SUBSDK0_BASE - 0x1000ull, .size = 0x4000ull, .total = 0x4000ull};
    expect("main/subsdk0 adjacent totals do not overlap", modules_overlap(&main_m, &sub0), 0);
    expect("subsdk0/subsdk0 symmetric no overlap", modules_overlap(&sub0, &main_m), 0);
    expect("subsdk0/subsdk1 adjacent totals do not overlap", modules_overlap(&sub0, &sub1), 0);
    expect("subsdk1/subsdk8 adjacent totals do not overlap", modules_overlap(&sub1, &sub8), 0);
    expect("genuine overlap inside main total detected", modules_overlap(&main_m, &clash), 1);
    compiler_binding();
    printf(fails ? "LOADER_HARNESS_FAIL %d\n" : "LOADER_HARNESS_OK\n", fails);
    return fails ? 1 : 0;
}
