
#include <assert.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
typedef struct { uint64_t addr, size; } Range;
static struct { Range sbuf[6][16]; } st;
static uint8_t *heap_mem;
#define HEAP_MAX (64ull << 20)
#define HEAP_BASE ((uint64_t)(uintptr_t)heap_mem)
#define LOG(...) fprintf(stderr, __VA_ARGS__)
static uint64_t heap_size = 16ull << 20;  // (the test ranges below sit under 8 MB; the ring follows at 16 MB)
static uint64_t kernel_heap_size(void) { return heap_size; }
static unsigned commits;
static void plat_commit(uint64_t addr, uint64_t size) { assert(addr == HEAP_BASE + heap_size && size == (16ull << 20)); commits++; }
// The OS's page write tracking (exec.c pages_cpu_written over plat_written_pages): 4 KB dirty bits the test sets
// as "the CPU wrote here", reset by a look, and the shared page generations a look stamps
static int track_off;  // (no tracking: -1)
static uint8_t page_dirty[HEAP_MAX / 4096];
static uint32_t page_gen[HEAP_MAX / 4096], pgen = 1;
static unsigned looks;
static uint64_t race_at, race_size, race_poke;  // (W14)
static void cpu_wrote(uint64_t addr) { page_dirty[(addr - HEAP_BASE) / 4096] = 1; }
static int pages_cpu_written(uint64_t addr, uint64_t size, uint32_t since, uint32_t *now) {
    if (track_off) return -1;
    assert(addr >= HEAP_BASE && addr - HEAP_BASE + size <= HEAP_MAX);
    looks++;
    uint64_t lo = (addr - HEAP_BASE) / 4096, hi = (addr - HEAP_BASE + size + 4095) / 4096;
    uint32_t g = ++pgen;
    int w = 0;
    for (uint64_t p = lo; p < hi; p++) {
        if (page_dirty[p]) { page_dirty[p] = 0; page_gen[p] = g; }
        if (page_gen[p] > since) w = 1;
    }
    *now = g;
    if (race_at && addr == race_at && size == race_size) {  // (a game-thread store right after this look, before the hash)
        heap_mem[race_poke - HEAP_BASE]++;
        page_dirty[(race_poke - HEAP_BASE) / 4096] = 1;
        race_at = 0;
    }
    return w;
}
static bool userptr;
static bool overlap_on(void) { return true; }
static uint64_t completed, pending = 1, issued, waited;
static uint64_t vk_completed_seq(void) { return completed; }
static uint64_t vk_pending_seq(void) { return pending; }
static uint64_t renderer_issued_seq(void) { return issued; }
static const char *wait_why;
static void vk_wait_seq(uint64_t seq) { assert(seq <= issued); waited = seq; completed = seq; }
static int pool_flags = 4;  // CPU_CACHED
int nvn_pool_flags_at(uint64_t addr) { (void)addr; return pool_flags; }
static uint64_t frame = 10;
uint64_t renderer_exec_frame(void) { return frame; }
static const char *level = "Field";
const char *game_level_name(void) { return level; }
static uint64_t stat_snap_bytes, stat_snap_copies;
