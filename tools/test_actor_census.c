// The pure dynamic-object draw census classifier: builder/crates/repotests/tests/ctests.rs compiles this with cc and runs it.
// No GPU, no Vulkan, no game files.
#include <math.h>
#include <stdio.h>
#include <string.h>

#include "nvn/vulkan/actor_census.h"

static int failures;
#define CHECK(cond)                                                                     \
    do {                                                                                \
        if (!(cond)) {                                                                  \
            printf("FAIL %s:%d: %s\n", __FILE__, __LINE__, #cond);                      \
            failures++;                                                                 \
        }                                                                               \
    } while (0)

static ActorCensusHistory hist;  // (7 MB: not on the stack)
static ActorDraw frame[ACTOR_CENSUS_MAX_DRAWS + 2];

static ActorDraw mk(uint64_t vs, uint64_t fs, uint32_t slot_mask, uint32_t ssbo_mask, uint32_t attr_ints, int kind,
                    int index, uint32_t size, uint32_t rows, uint64_t digest) {
    ActorDraw d = {0};
    d.vs = vs;
    d.fs = fs;
    d.slot_mask = slot_mask;
    d.ssbo_mask = ssbo_mask;
    d.attr_ints = attr_ints;
    d.nslots = 1;
    d.slots[0] = (ActorSlot){.kind = (uint8_t)kind, .index = index, .size = size, .rows = rows, .digest = digest};
    return d;
}

static ActorDraw add_slot(ActorDraw d, int kind, int index, uint32_t size, uint32_t rows, uint64_t digest) {
    if (d.nslots < ACTOR_CENSUS_MAX_SLOTS)
        d.slots[d.nslots++] = (ActorSlot){.kind = (uint8_t)kind, .index = index, .size = size, .rows = rows, .digest = digest};
    return d;
}

static void test_helpers(void) {
    uint8_t a[8] = {1, 2, 3, 4, 5, 6, 7, 8}, b[8] = {1, 2, 3, 4, 5, 6, 7, 9};
    CHECK(actor_census_slot_digest(a, 8) != 0);
    CHECK(actor_census_slot_digest(a, 8) == actor_census_slot_digest(a, 8));
    CHECK(actor_census_slot_digest(a, 8) != actor_census_slot_digest(b, 8));
    CHECK(actor_census_slot_digest(NULL, 8) == 0);
    CHECK(actor_census_slot_digest(a, 0) == 0);
    static uint8_t big1[600], big2[600];
    memset(big1, 0x11, sizeof big1);
    memset(big2, 0x11, sizeof big2);
    big2[599] = 0x22;  // (past ACTOR_CENSUS_DIGEST_BYTES: not digested)
    CHECK(actor_census_slot_digest(big1, sizeof big1) == actor_census_slot_digest(big2, sizeof big2));

    float m[16] = {1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 2, 3, 4, 1};
    CHECK(actor_census_matrix_rows(m, sizeof m) == 4);
    CHECK(actor_census_matrix_rows(m, 15) == 0);
    float bad[16] = {NAN, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    CHECK(actor_census_matrix_rows(bad, sizeof bad) == 3);
    float huge[16] = {1e9f, 0, 0, 1, 0, 1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 1};
    CHECK(actor_census_matrix_rows(huge, sizeof huge) == 3);
    uint8_t z[64] = {0};
    CHECK(actor_census_matrix_rows(z, sizeof z) == 4);

    CHECK(actor_census_slot_is_camera(ACTOR_SLOT_CBUF, 8));
    CHECK(!actor_census_slot_is_camera(ACTOR_SLOT_CBUF, 7));
    CHECK(!actor_census_slot_is_camera(ACTOR_SLOT_SBUF, 8));

    char name[ACTOR_CENSUS_NAME];
    actor_census_family_name(name, sizeof name, 0xaa, 0xbb);
    CHECK(strcmp(name, "vs 00000000000000aa fs 00000000000000bb") == 0);
    printf("helpers: digest, matrix rows, camera slot and family name\n");
}

static void test_feasible(void) {
    actor_census_history_reset(&hist);
    for (int f = 0; f < ACTOR_CENSUS_FRAMES; f++) {
        ActorDraw a = mk(0x1000, 0x2000, (1u << 8) | (1u << 7), 0, 3, ACTOR_SLOT_CBUF, 7, 4096, 4, 0xAA00 + (uint64_t)f * 2);
        a = add_slot(a, ACTOR_SLOT_CBUF, 8, 320, 4, 0xCC00 + (uint64_t)f);  // the camera: changes, must not be the pose
        ActorDraw b = mk(0x1000, 0x2000, (1u << 8) | (1u << 7), 0, 3, ACTOR_SLOT_CBUF, 7, 4096, 4, 0xAA00 + (uint64_t)f * 2 + 1);
        int n = 0;
        frame[n++] = a;
        frame[n++] = b;
        if (f < 30) frame[n++] = mk(0x9000, 0x2000, 1u << 3, 0, 0, ACTOR_SLOT_CBUF, 3, 64, 4, 0xDD00);  // decoy, early frames
        actor_census_history_add(&hist, frame, n);
    }
    ActorCensusVerdict v = actor_census_classify(&hist);
    CHECK(v.decided);
    CHECK(v.feasible);
    CHECK(v.vs == 0x1000 && v.fs == 0x2000);
    CHECK(v.pose_kind == ACTOR_SLOT_CBUF && v.pose_index == 7);
    CHECK(v.pose_size == 4096 && v.pose_rows == 4);
    CHECK(v.family_frames == ACTOR_CENSUS_FRAMES);
    CHECK(v.family_draws == 2);
    CHECK(v.per_draw_frames == ACTOR_CENSUS_FRAMES);
    CHECK(v.per_frame_changes == ACTOR_CENSUS_FRAMES - 1);
    CHECK(strstr(v.why, "vs 0000000000001000") != NULL);
    CHECK(strstr(v.why, "c7") != NULL);
    CHECK(v.why[0] && v.why[strlen(v.why) - 1] == ')');  // (the reason is not truncated)
    printf("feasible: %s\n", v.why);
}

static void test_no_recurring_family(void) {
    actor_census_history_reset(&hist);
    for (int f = 0; f < ACTOR_CENSUS_FRAMES; f++) {
        frame[0] = mk(0x1000 + (uint64_t)f, 0x2000, 1u << 3, 0, 0, ACTOR_SLOT_CBUF, 3, 64, 4, 0x1111 + (uint64_t)f);
        actor_census_history_add(&hist, frame, 1);
    }
    ActorCensusVerdict v = actor_census_classify(&hist);
    CHECK(v.decided);
    CHECK(!v.feasible);
    CHECK(strstr(v.why, "no pipeline family recurs") != NULL);
    printf("no recurring family: %s\n", v.why);
}

static void test_constant_pose(void) {
    actor_census_history_reset(&hist);
    for (int f = 0; f < ACTOR_CENSUS_FRAMES; f++) {
        ActorDraw a = mk(0x1000, 0x2000, (1u << 8) | (1u << 7), 0, 0, ACTOR_SLOT_CBUF, 7, 4096, 4, 0x1234);
        a = add_slot(a, ACTOR_SLOT_CBUF, 8, 320, 4, 0xCC00 + (uint64_t)f);
        frame[0] = a;
        frame[1] = mk(0x1000, 0x2000, (1u << 8) | (1u << 7), 0, 0, ACTOR_SLOT_CBUF, 7, 4096, 4, 0x1234);
        actor_census_history_add(&hist, frame, 2);
    }
    ActorCensusVerdict v = actor_census_classify(&hist);
    CHECK(v.decided);
    CHECK(!v.feasible);
    CHECK(strstr(v.why, "never changed") != NULL);
    printf("constant pose: %s\n", v.why);
}

static void test_no_matrix_rows(void) {
    actor_census_history_reset(&hist);
    for (int f = 0; f < ACTOR_CENSUS_FRAMES; f++) {
        frame[0] = mk(0x1000, 0x2000, 1u << 7, 0, 0, ACTOR_SLOT_CBUF, 7, 4096, 1, 0xAA00 + (uint64_t)f);
        actor_census_history_add(&hist, frame, 1);
    }
    ActorCensusVerdict v = actor_census_classify(&hist);
    CHECK(v.decided);
    CHECK(!v.feasible);
    CHECK(v.pose_index == -1);
    CHECK(strstr(v.why, "matrix-like rows") != NULL);
    printf("no matrix rows: %s\n", v.why);
}

static void test_camera_slot_only(void) {
    actor_census_history_reset(&hist);
    for (int f = 0; f < ACTOR_CENSUS_FRAMES; f++) {
        frame[0] = mk(0x1000, 0x2000, 1u << 8, 0, 0, ACTOR_SLOT_CBUF, 8, 320, 4, 0xCC00 + (uint64_t)f);
        actor_census_history_add(&hist, frame, 1);
    }
    ActorCensusVerdict v = actor_census_classify(&hist);
    CHECK(v.decided);
    CHECK(!v.feasible);  // the camera's own motion must never count as per-object data
    CHECK(strstr(v.why, "matrix-like rows") != NULL);
    printf("camera slot only: %s\n", v.why);
}

static void test_short_and_empty(void) {
    actor_census_history_reset(&hist);
    ActorCensusVerdict v = actor_census_classify(&hist);
    CHECK(!v.decided && !v.feasible);
    CHECK(strstr(v.why, "no frames recorded") != NULL);
    for (int f = 0; f < 5; f++) {
        frame[0] = mk(0x1000, 0x2000, 1u << 7, 0, 0, ACTOR_SLOT_CBUF, 7, 4096, 4, 0xAA00 + (uint64_t)f);
        actor_census_history_add(&hist, frame, 1);
    }
    v = actor_census_classify(&hist);
    CHECK(!v.decided && !v.feasible);
    CHECK(strstr(v.why, "fewer than 60 frames") != NULL);
    printf("short window: %s\n", v.why);
}

static void test_per_frame_and_sbuf(void) {
    actor_census_history_reset(&hist);
    for (int f = 0; f < ACTOR_CENSUS_FRAMES; f++) {
        frame[0] = mk(0x3000, 0x4000, 0, 1u << 2, 4, ACTOR_SLOT_SBUF, 2, 8192, 8, 0xBB00 + (uint64_t)f);
        actor_census_history_add(&hist, frame, 1);
    }
    ActorCensusVerdict v = actor_census_classify(&hist);
    CHECK(v.decided);
    CHECK(v.feasible);  // one animated object per frame is enough (its own data changes every frame)
    CHECK(v.pose_kind == ACTOR_SLOT_SBUF && v.pose_index == 2);
    CHECK(v.per_draw_frames == 0 && v.per_frame_changes == ACTOR_CENSUS_FRAMES - 1);
    CHECK(strstr(v.why, "s2") != NULL);
    printf("per-frame animation in a storage buffer: %s\n", v.why);
}

static void test_history_ring(void) {
    actor_census_history_reset(&hist);
    int n = ACTOR_CENSUS_MAX_DRAWS + 2;
    for (int i = 0; i < n; i++) frame[i] = mk(0x1000, 0x2000, 1u << 7, 0, 0, ACTOR_SLOT_CBUF, 7, 4096, 4, 1 + (uint64_t)i);
    CHECK(actor_census_history_add(&hist, frame, n));
    CHECK(hist.ndraws[0] == n);
    CHECK(hist.draws[0][ACTOR_CENSUS_MAX_DRAWS - 1].slots[0].digest == (uint64_t)n);  // the last input is kept
    CHECK(hist.draws[0][0].slots[0].digest == 3);  // the first two were dropped
    for (int f = 1; f < ACTOR_CENSUS_FRAMES; f++) actor_census_history_add(&hist, frame, 1);
    CHECK(hist.frames == ACTOR_CENSUS_FRAMES);
    CHECK(!actor_census_history_add(&hist, frame, 1));  // the window is full
    CHECK(hist.frames == ACTOR_CENSUS_FRAMES);
    printf("history: right-aligned ring, full window refuses more\n");
}

// The renderer's handoff (exec.c actor_census_present): a ring of ACTOR_CENSUS_MAX_DRAWS entries collects the frame's
// draws; at the present the last kept draws are copied out to a tail of exactly that size and handed to the history
// with the tail's length (never the frame's: a longer count reads past the tail). A frame over the cap keeps its last
// draws unshifted; a frame at or under it keeps every draw, in order.
static void test_caller_over_capacity(void) {
    static ActorDraw ring[ACTOR_CENSUS_MAX_DRAWS], tail[ACTOR_CENSUS_MAX_DRAWS];
    const int cap = ACTOR_CENSUS_MAX_DRAWS, n = 1768;  // (a frame past the cap: the census keeps the last 768 draws)
    for (int i = 0; i < n; i++) ring[i % cap] = mk(0x1000, 0x2000, 1u << 7, 0, 0, ACTOR_SLOT_CBUF, 7, 4096, 4, (uint64_t)i);
    int m = n < cap ? n : cap;
    for (int i = 0; i < m; i++) tail[i] = ring[(n - m + i) % cap];
    CHECK(tail[0].slots[0].digest == 1000);  // the first of the last 768 draws, not shifted
    CHECK(tail[m - 1].slots[0].digest == 1767);
    actor_census_history_reset(&hist);
    CHECK(actor_census_history_add(&hist, tail, m));
    CHECK(hist.ndraws[0] == cap);
    CHECK(hist.draws[0][0].slots[0].digest == 1000);
    CHECK(hist.draws[0][cap - 1].slots[0].digest == 1767);
    for (int over = 0; over <= 1; over++) {  // (<= the cap: nothing is dropped, the row stays right-aligned)
        int k = cap - over;
        actor_census_history_reset(&hist);
        for (int i = 0; i < k; i++) tail[i] = mk(0x1000, 0x2000, 1u << 7, 0, 0, ACTOR_SLOT_CBUF, 7, 4096, 4, (uint64_t)i);
        CHECK(actor_census_history_add(&hist, tail, k));
        CHECK(hist.ndraws[0] == k);
        CHECK(hist.draws[0][cap - 1].slots[0].digest == (uint64_t)(k - 1));
        CHECK(hist.draws[0][cap - k].slots[0].digest == 0);
    }
    printf("caller over capacity: %d draws keep %d..%d unshifted\n", n, n - cap, n - 1);
}

int main(void) {
    test_helpers();
    test_feasible();
    test_no_recurring_family();
    test_constant_pose();
    test_no_matrix_rows();
    test_camera_slot_only();
    test_short_and_empty();
    test_per_frame_and_sbuf();
    test_history_ring();
    test_caller_over_capacity();
    if (failures) {
        printf("FAILED: %d assertion(s)\n", failures);
        return 1;
    }
    printf("OK: actor census classifier\n");
    return 0;
}
