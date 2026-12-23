// Checks for the HUD/scene boundary census classifier (no GPU, no game files). builder/crates/repotests/tests/ctests.rs compiles and
// runs this against runtime/nvn/vulkan/hud_census.c.
#include "nvn/vulkan/hud_census.h"

#include <stddef.h>
#include <stdio.h>
#include <string.h>

static int fails;
#define CHECK(x)                                                                                                       \
    do {                                                                                                               \
        if (!(x)) {                                                                                                    \
            printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #x);                                                        \
            fails++;                                                                                                   \
        }                                                                                                              \
    } while (0)

// A key buffer whose last key ends flush against an inaccessible page: a read past it faults instead of returning
// adjacent memory. test_caller_over_capacity hands exactly the kept tail (as exec.c does) and so proves the add never
// reads past what it was handed.
#if defined(_WIN32)
#include <windows.h>
static uint64_t *guarded_keys(size_t nkeys) {
    SYSTEM_INFO si;
    GetSystemInfo(&si);
    size_t bytes = ((nkeys * sizeof(uint64_t) + si.dwPageSize - 1) / si.dwPageSize) * si.dwPageSize;
    char *base = VirtualAlloc(NULL, bytes + si.dwPageSize, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
    DWORD old;
    if (!base || !VirtualProtect(base + bytes, si.dwPageSize, PAGE_NOACCESS, &old)) {
        printf("FAIL %s:%d: guard page (error %lu)\n", __FILE__, __LINE__, (unsigned long)GetLastError());
        fails++;
        return NULL;
    }
    return (uint64_t *)(base + bytes - nkeys * sizeof(uint64_t));
}
#else
#include <sys/mman.h>
#include <unistd.h>
#ifndef MAP_ANONYMOUS
#define MAP_ANONYMOUS MAP_ANON
#endif
static uint64_t *guarded_keys(size_t nkeys) {
    size_t page = (size_t)sysconf(_SC_PAGESIZE);
    size_t bytes = ((nkeys * sizeof(uint64_t) + page - 1) / page) * page;
    char *base = mmap(NULL, bytes + page, PROT_READ | PROT_WRITE, MAP_PRIVATE | MAP_ANONYMOUS, -1, 0);
    if (base == MAP_FAILED || mprotect(base + bytes, page, PROT_NONE) != 0) {
        printf("FAIL %s:%d: guard page\n", __FILE__, __LINE__);
        fails++;
        return NULL;
    }
    return (uint64_t *)(base + bytes - nkeys * sizeof(uint64_t));
}
#endif

// One frame: `prefix` draws whose keys the caller varies, then the stable tail. Returns nothing; fills keys/n.
static int frame(uint64_t *keys, int prefix, uint64_t seed, const uint64_t *tail, int ntail) {
    int n = 0;
    for (int i = 0; i < prefix; i++) keys[n++] = seed + (uint64_t)i;
    for (int i = 0; i < ntail; i++) keys[n++] = tail[i];
    return n;
}

// The renderer's handoff (exec.c hud_census_present): a HUD_CENSUS_MAX_DRAWS-entry ring collects a frame's post-world
// draws; at the present the kept tail is copied out (m keys) and the history gets both that length and the frame's true
// draw count (hud_boundary = ndraws - tail_len, so the true count must survive). A frame over the cap keeps its last
// keys unshifted; the guarded tail proves the add never reads past what it was handed.
static void test_caller_over_capacity(void) {
    static uint64_t ring[HUD_CENSUS_MAX_DRAWS];
    const int cap = HUD_CENSUS_MAX_DRAWS, n = 1768;
    HudCensusHistory h;
    for (int i = 0; i < n; i++) ring[i % cap] = 0x100000 + (uint64_t)i;
    int m = n < cap ? n : cap;
    uint64_t *tail = guarded_keys((size_t)m);
    if (!tail) return;
    for (int i = 0; i < m; i++) tail[i] = ring[(n - m + i) % cap];
    CHECK(tail[0] == 0x100000 + (uint64_t)(n - m));      // the first of the last cap draws, not shifted
    CHECK(tail[m - 1] == 0x100000 + (uint64_t)(n - 1));  // the frame's last draw
    hud_census_history_reset(&h);
    CHECK(hud_census_history_add(&h, tail, m, n));
    CHECK(h.ndraws[0] == n);  // (the true count, for hud_boundary = ndraws - tail_len)
    for (int i = 0; i < m; i++) CHECK(h.keys[0][cap - m + i] == 0x100000 + (uint64_t)(n - m + i));
    printf("caller over capacity: %d draws keep %d..%d unshifted, ndraws %d\n", n, n - m, n - 1, h.ndraws[0]);
}

// A frame at the plan's 768-draw mark and one past it: the stable 3-key tail still classifies and the boundary exec.c
// computes (true ndraws minus tail_len) points at the tail's first draw. The kept window stays HUD_CENSUS_MAX_DRAWS.
static void test_long_frame_classification(void) {
    static const int counts[2] = {768, 1768};
    static const uint64_t tail3[3] = {0xA1, 0xB2, 0xC3};
    static uint64_t ring[HUD_CENSUS_MAX_DRAWS], tail[HUD_CENSUS_MAX_DRAWS];
    for (int c = 0; c < 2; c++) {
        int n = counts[c], m = n < HUD_CENSUS_MAX_DRAWS ? n : HUD_CENSUS_MAX_DRAWS;
        HudCensusHistory h;
        hud_census_history_reset(&h);
        for (int f = 0; f < HUD_CENSUS_FRAMES; f++) {
            for (int i = 0; i < n; i++)
                ring[i % HUD_CENSUS_MAX_DRAWS] =
                    i >= n - 3 ? tail3[i - (n - 3)] : 0x200000 + (uint64_t)f * 4096 + (uint64_t)i;
            for (int i = 0; i < m; i++) tail[i] = ring[(n - m + i) % HUD_CENSUS_MAX_DRAWS];
            hud_census_history_add(&h, tail, m, n);
        }
        HudCensusVerdict v = hud_census_classify(&h);
        CHECK(v.decided);
        CHECK(v.separable);
        CHECK(v.tail_len == 3);
        CHECK(v.family == 0xC3);
        CHECK(h.ndraws[HUD_CENSUS_FRAMES - 1] == n);
        CHECK(h.ndraws[HUD_CENSUS_FRAMES - 1] - v.tail_len == n - 3);  // exec.c's boundary, from the true count
        printf("long frame: %d draws, tail %d, boundary %d from the true count\n", n, v.tail_len, n - v.tail_len);
    }
}

int main(void) {
    uint64_t keys[HUD_CENSUS_MAX_DRAWS];
    HudCensusHistory h;

    // (a) No frames at all: NOT-SEPARABLE, with a reason (never a silent pass).
    hud_census_history_reset(&h);
    HudCensusVerdict v = hud_census_classify(&h);
    CHECK(!v.decided);
    CHECK(!v.separable);
    CHECK(v.frames == 0);
    CHECK(v.why && *v.why);
    printf("empty: %s\n", v.why);

    // (b) A stable 3-draw tail in all 60 frames -> SEPARABLE, tail 3, the tail's last key is the family.
    static const uint64_t tail3[3] = {0xA1, 0xB2, 0xC3};
    hud_census_history_reset(&h);
    for (int f = 0; f < HUD_CENSUS_FRAMES; f++) {
        int n = frame(keys, 7, 0x1000 + (uint64_t)f * 16, tail3, 3);
        hud_census_history_add(&h, keys, n, n);
    }
    v = hud_census_classify(&h);
    CHECK(v.decided);
    CHECK(v.separable);
    CHECK(v.tail_len == 3);
    CHECK(v.family == 0xC3);
    CHECK(v.frames == HUD_CENSUS_FRAMES);
    CHECK(v.why && *v.why);
    printf("stable tail: len %d family %016llx (%s)\n", v.tail_len, (unsigned long long)v.family, v.why);

    // (c) The tail changes every frame -> NOT-SEPARABLE, with a reason.
    hud_census_history_reset(&h);
    for (int f = 0; f < HUD_CENSUS_FRAMES; f++) {
        for (int i = 0; i < 4; i++) keys[i] = 0x2000 + (uint64_t)i;
        keys[4] = 0x9000 + (uint64_t)f;
        hud_census_history_add(&h, keys, 5, 5);
    }
    v = hud_census_classify(&h);
    CHECK(v.decided);
    CHECK(!v.separable);
    CHECK(v.tail_len == 0);
    CHECK(v.why && *v.why);
    printf("changing tail: %s\n", v.why);

    // (d) Fewer than 60 frames: no verdict yet (the census must not guess early).
    hud_census_history_reset(&h);
    for (int f = 0; f < HUD_CENSUS_FRAMES - 1; f++) {
        int n = frame(keys, 7, 0x3000 + (uint64_t)f * 16, tail3, 3);
        hud_census_history_add(&h, keys, n, n);
    }
    v = hud_census_classify(&h);
    CHECK(!v.decided);
    CHECK(!v.separable);
    CHECK(v.frames == HUD_CENSUS_FRAMES - 1);
    CHECK(v.why && *v.why);
    printf("short window: %s\n", v.why);

    // (e) Counts vary but the 3-draw suffix repeats: still SEPARABLE, boundary found from the end.
    hud_census_history_reset(&h);
    for (int f = 0; f < HUD_CENSUS_FRAMES; f++) {
        int n = frame(keys, 3 + (f % 8), 0x4000 + (uint64_t)f * 32, tail3, 3);
        hud_census_history_add(&h, keys, n, n);
    }
    v = hud_census_classify(&h);
    CHECK(v.decided);
    CHECK(v.separable);
    CHECK(v.tail_len == 3);
    printf("varying counts: len %d\n", v.tail_len);

    // (f) A frame with no post-world draw: NOT-SEPARABLE, with the reason naming it.
    hud_census_history_reset(&h);
    for (int f = 0; f < HUD_CENSUS_FRAMES; f++) {
        int n = f == 17 ? 0 : frame(keys, 7, 0x5000 + (uint64_t)f * 16, tail3, 3);
        hud_census_history_add(&h, keys, n, n);
    }
    v = hud_census_classify(&h);
    CHECK(v.decided);
    CHECK(!v.separable);
    CHECK(v.why && strstr(v.why, "no draw"));
    printf("empty frame: %s\n", v.why);

    // (g) The window caps at 60 frames: a 61st add is refused and does not disturb the verdict window.
    hud_census_history_reset(&h);
    bool more = true;
    for (int f = 0; f < HUD_CENSUS_FRAMES; f++) {
        int n = frame(keys, 7, 0x6000 + (uint64_t)f * 16, tail3, 3);
        more = hud_census_history_add(&h, keys, n, n);
    }
    CHECK(!more);
    keys[0] = 0x7777;
    CHECK(!hud_census_history_add(&h, keys, 1, 1));
    CHECK(h.frames == HUD_CENSUS_FRAMES);

    // (h) The pipeline key is deterministic and separates different shader pairs.
    uint64_t k1 = hud_census_pipeline_key(0x1111, 0x2222), k2 = hud_census_pipeline_key(0x1111, 0x2222);
    uint64_t k3 = hud_census_pipeline_key(0x1111, 0x3333);
    CHECK(k1 == k2);
    CHECK(k1 != k3);

    test_caller_over_capacity();
    test_long_frame_classification();

    if (fails) {
        printf("%d check(s) failed\n", fails);
        return 1;
    }
    printf("OK: HUD census classifier\n");
    return 0;
}
