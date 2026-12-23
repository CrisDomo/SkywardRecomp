// runtime/hle/sound_list.c: SS HD's actor sound list walks (issues #56, #62, #69), against lists built in memory.
// An actor's sound list: sentinel at owner+0xd8, tail at sentinel+0x20, head at sentinel+0x28, count at sentinel+0x30;
// a node (SoundInfo) has its actor at +0x08, its source at +0x10, prev at +0x20 and next at +0x28.
// Built by builder/crates/repotests/tests/ctests.rs with the real sound_list.c; this file stands in for the kernel's region list.
#include <stdint.h>
#include <stdio.h>
#include <string.h>

uint64_t rt_sound_list_first(uint64_t head, uint64_t end);
uint64_t rt_sound_list_next(uint64_t cur, uint64_t end);
void rt_sound_info_append_check(uint64_t node, uint64_t actor, uint64_t caller);

static _Alignas(16) uint8_t arena[0x4000];  // the "guest memory" the kernel reports as mapped
int kernel_data_regions(uint64_t *addr, uint64_t *size, int max) {
    if (max < 1) return 0;
    addr[0] = (uint64_t)(uintptr_t)arena;
    size[0] = sizeof arena;
    return 1;
}

// runtime/hle/heaps.c gives unit heaps (object pools) buffers of host memory, outside the kernel's regions: a node in
// one is guest-readable all the same. This stands in for them.
static _Alignas(16) uint8_t unit_pool[0x400];
int rt_unit_heap_contains(uint64_t p, uint64_t len) {
    return p >= (uint64_t)(uintptr_t)unit_pool && p + len <= (uint64_t)(uintptr_t)unit_pool + sizeof unit_pool;
}

static int ok = 1;
#define CHECK(c, ...) do { if (!(c)) { printf("FAIL %s:%d: ", __FILE__, __LINE__); printf(__VA_ARGS__); printf("\n"); ok = 0; } } while (0)

static uint64_t A(int off) { return (uint64_t)(uintptr_t)(arena + off); }
static uint64_t *W(uint64_t p) { return (uint64_t *)(uintptr_t)p; }

enum { OWNER_A = 0x0000, OWNER_B = 0x1000, NODES = 0x2000 };
static uint64_t end_of(int owner) { return A(owner) + 0xd8; }
static uint64_t node(int i) { return A(NODES + i * 0x40); }

static void list_init(int owner) {
    uint64_t e = end_of(owner);
    W(e)[4] = e, W(e)[5] = e, W(e)[6] = 0;
}
static void append(int owner, uint64_t n) {  // TList::append through the node's actor, as the game does
    uint64_t e = end_of(owner);
    W(n)[1] = A(owner);
    W(n)[2] = 0x5000 + n % 0x1000;  // (a source; never read)
    uint64_t tail = W(e)[4];
    W(n)[4] = tail, W(n)[5] = e;
    if (tail == e) W(e)[5] = n; else W(tail)[5] = n;
    W(e)[4] = n, W(e)[6]++;
}
// One walk as the game's loops do it (patched at the head select and the next load): the nodes visited, in order.
static int walk(int owner, uint64_t *seen, int max) {
    uint64_t e = end_of(owner), p = rt_sound_list_first(W(e)[5], e);
    int n = 0;
    while (p != e && n < max) { seen[n++] = p; p = rt_sound_list_next(p, e); }
    return n;
}

int main(void) {
    uint64_t seen[16];
    uint8_t before[sizeof arena];

    // a sound list as the game builds it: every node visited in order, and nothing written
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    for (int i = 0; i < 3; i++) append(OWNER_A, node(i));
    memcpy(before, arena, sizeof arena);
    int n = walk(OWNER_A, seen, 16);
    CHECK(n == 3 && seen[0] == node(0) && seen[1] == node(1) && seen[2] == node(2), "valid list: %d nodes", n);
    CHECK(!memcmp(before, arena, sizeof arena), "a valid list was written to");

    // an empty list: nothing visited
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    CHECK(walk(OWNER_A, seen, 16) == 0, "empty list visited a node");

    // issue #69: the actor's own node was linked into another actor's list after its own, and that actor is gone (its
    // memory zeroed): the node's next is the dead actor's sentinel. The walk ends after the real node, and the list is
    // whole again: next and tail back to the owner's sentinel, the count what is in it.
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    append(OWNER_A, node(0));
    W(node(0))[5] = end_of(OWNER_B);  // (OWNER_B: all zeros)
    n = walk(OWNER_A, seen, 16);
    CHECK(n == 1 && seen[0] == node(0), "dead foreign sentinel: %d nodes", n);
    CHECK(W(node(0))[5] == end_of(OWNER_A) && W(end_of(OWNER_A))[4] == node(0) && W(end_of(OWNER_A))[6] == 1,
          "dead foreign sentinel: list not repaired (next %llx tail %llx count %llu)", (unsigned long long)W(node(0))[5],
          (unsigned long long)W(end_of(OWNER_A))[4], (unsigned long long)W(end_of(OWNER_A))[6]);
    n = walk(OWNER_A, seen, 16);  // (and the next walk finds it whole)
    CHECK(n == 1 && seen[0] == node(0), "after the repair: %d nodes", n);

    // the same while the other actor is alive: its own node after ours is not walked (it would never reach our
    // sentinel), and the other actor's memory is left alone
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    list_init(OWNER_B);
    append(OWNER_A, node(0));
    append(OWNER_A, node(1));
    append(OWNER_B, node(2));
    W(node(1))[5] = node(2);  // (node 1 then linked on into B's list)
    uint8_t b_before[0x200];
    memcpy(b_before, arena + OWNER_B, sizeof b_before);
    uint64_t n2_before[8];
    memcpy(n2_before, W(node(2)), sizeof n2_before);
    n = walk(OWNER_A, seen, 16);
    CHECK(n == 2 && seen[0] == node(0) && seen[1] == node(1), "live foreign node: %d nodes", n);
    CHECK(W(node(1))[5] == end_of(OWNER_A) && W(end_of(OWNER_A))[4] == node(1) && W(end_of(OWNER_A))[6] == 2,
          "live foreign node: list not repaired");
    CHECK(!memcmp(b_before, arena + OWNER_B, sizeof b_before) && !memcmp(n2_before, W(node(2)), sizeof n2_before),
          "the other actor's list was written to");

    // a zeroed node in the middle, and a pointer outside guest memory: the walk ends at the last good node
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    append(OWNER_A, node(0));
    append(OWNER_A, node(1));
    memset(W(node(1)), 0, 0x40);
    n = walk(OWNER_A, seen, 16);
    CHECK(n == 1 && seen[0] == node(0) && W(node(0))[5] == end_of(OWNER_A), "zeroed node: %d nodes", n);
    W(node(0))[5] = 0x10;  // (unmapped: must not be read)
    n = walk(OWNER_A, seen, 16);
    CHECK(n == 1 && W(node(0))[5] == end_of(OWNER_A), "unmapped next: %d nodes", n);

    // the head itself is not a node of this actor: the list is emptied, nothing visited
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    append(OWNER_A, node(0));
    W(end_of(OWNER_A))[5] = end_of(OWNER_B);
    n = walk(OWNER_A, seen, 16);
    CHECK(n == 0 && W(end_of(OWNER_A))[5] == end_of(OWNER_A) && W(end_of(OWNER_A))[4] == end_of(OWNER_A) &&
          W(end_of(OWNER_A))[6] == 0, "foreign head: %d nodes, list not emptied", n);

    // a good node whose prev is stale (left over from a list it was linked into): prev set to the node before it, so
    // a later removal unlinks it from this list and writes nowhere else
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    append(OWNER_A, node(0));
    append(OWNER_A, node(1));
    W(node(0))[4] = end_of(OWNER_B), W(node(1))[4] = node(3);
    n = walk(OWNER_A, seen, 16);
    CHECK(n == 2 && W(node(0))[4] == end_of(OWNER_A) && W(node(1))[4] == node(0), "stale prev not repaired");

    // a node in a unit heap's (host) buffer is the actor's own all the same: walked, not cut
    memset(arena, 0, sizeof arena);
    memset(unit_pool, 0, sizeof unit_pool);
    list_init(OWNER_A);
    append(OWNER_A, node(0));
    append(OWNER_A, (uint64_t)(uintptr_t)unit_pool);
    append(OWNER_A, node(1));
    n = walk(OWNER_A, seen, 16);
    CHECK(n == 3 && seen[1] == (uint64_t)(uintptr_t)unit_pool && W(end_of(OWNER_A))[6] == 3, "unit heap node cut: %d nodes", n);

    // the append check (the NPC's SoundInfo::initSource): it only reports a node that is already linked, and writes
    // nothing, linked or not
    memset(arena, 0, sizeof arena);
    list_init(OWNER_A);
    append(OWNER_A, node(0));
    memcpy(before, arena, sizeof arena);
    rt_sound_info_append_check(node(0), A(OWNER_A), 0x7000123450);
    rt_sound_info_append_check(node(1), A(OWNER_A), 0x7000123450);
    rt_sound_info_append_check(0x10, A(OWNER_A), 0x7000123450);
    CHECK(!memcmp(before, arena, sizeof arena), "the append check wrote to memory");

    printf(ok ? "all checks passed\n" : "FAILED\n");
    return ok ? 0 : 1;
}
