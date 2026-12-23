// SS HD's actor sound list walks (issues #56, #62, #69): builder/crates/sem/src/patches.rs SOUND_LIST_WALK_1..5.
//
// Every actor keeps a list of its sound infos (the SS decomp's dAcBase_c::mSoundList, a TList<SoundInfo>): the
// sentinel is owner+0xd8, its tail owner+0xf8, head owner+0x100, count owner+0x108; a node (SoundInfo) holds its actor
// at +0x08, its sound source at +0x10, prev at +0x20 and next at +0x28. SoundInfo::initSource appends a node to the list
// of the node's own actor, so every node of an actor's list has that actor at +0x08.
//
// The reporters' logs (#56, #62, #69, three releases, the same addresses each time) show the Bazaar fortune teller's
// (NPC_SHA) own node at the head of its list with its next pointing at the sentinel of another actor that was gone (its
// memory zeroed): the node had been appended to that actor's list after its own. The game's five walks of the list
// (postExecute's calc in three classes, preDelete's stop and shutdown) follow next to the sentinel without a check and
// call the sound source they find at +0x10, so they ran into the dead actor's memory and faulted. What linked the node
// twice is not known yet (it was seen only with that player's save). So each walk accepts a node only when it is one of
// this actor's own (mapped, and its actor is the owner), ends the walk at the last good node otherwise, and repairs the
// list there: next and tail back to this sentinel, the count what is in it, and each visited node's prev the node before
// it, so that a later removal unlinks the node from this list and writes into no other memory. A list the game built
// right is only read: every check passes and nothing is written.
#include <pthread.h>
#include <stdbool.h>
#include <stdint.h>
#include <stdio.h>

int kernel_data_regions(uint64_t *addr, uint64_t *size, int max);  // (kernel.c: writable guest memory)
int rt_unit_heap_contains(uint64_t p, uint64_t len);                // (heaps.c: unit heaps' host buffers)

enum { OWNER_SENTINEL = 0xd8, PREV = 0x20, NEXT = 0x28, COUNT = 0x30, NODE_SIZE = 0x30, ACTOR = 0x08 };
#define AT(p, off) (*(uint64_t *)(uintptr_t)((p) + (off)))

// Is [p, p + len) memory the game can use: writable guest memory the kernel has mapped, or one of the unit heap buffers
// heaps.c gives the game in host memory? The region list changes seldom and a node is almost always in a region found
// before: a miss reloads it once.
static bool mapped(uint64_t p, uint64_t len) {
    static pthread_mutex_t lock = PTHREAD_MUTEX_INITIALIZER;
    static uint64_t ra[256], rs[256];
    static int n = -1;
    bool found = false;
    pthread_mutex_lock(&lock);
    for (int pass = 0; pass < 2 && !found; pass++) {
        if (pass || n < 0) n = kernel_data_regions(ra, rs, 256);
        for (int k = 0; k < n && !found; k++) found = p >= ra[k] && p + len <= ra[k] + rs[k];
    }
    pthread_mutex_unlock(&lock);
    return found || rt_unit_heap_contains(p, len);
}

static bool own_node(uint64_t p, uint64_t end) {
    return p && !(p & 7) && mapped(p, NODE_SIZE) && AT(p, ACTOR) == end - OWNER_SENTINEL;
}

static void report(const char *what, uint64_t end, uint64_t at, uint64_t bad) {
    static int n;
    if (__atomic_fetch_add(&n, 1, __ATOMIC_RELAXED) >= 20) return;
    uint64_t owner = end - OWNER_SENTINEL, bad_actor = bad && !(bad & 7) && mapped(bad, NODE_SIZE) ? AT(bad, ACTOR) : 0;
    fprintf(stderr, "[soundlist] %s (issues #56 #62 #69): actor %llx (class %llx), after %llx (its actor %llx): %llx "
            "(its actor %llx); the walk ends there and the list is repaired\n", what, (unsigned long long)owner,
            (unsigned long long)(mapped(owner, 8) ? AT(owner, 0) : 0), (unsigned long long)at,
            (unsigned long long)(at == end ? owner : AT(at, ACTOR)), (unsigned long long)bad, (unsigned long long)bad_actor);
}

// The walk's first node (the game's `csel node, sentinel, head, eq`): the head, or the sentinel when the list is empty
// or its head is not one of this actor's nodes (the list is then emptied).
uint64_t rt_sound_list_first(uint64_t head, uint64_t end) {
    if (head == end) return end;
    if (!own_node(head, end)) {
        report("head is not this actor's", end, end, head);
        AT(end, PREV) = end, AT(end, NEXT) = end, AT(end, COUNT) = 0;
        return end;
    }
    if (AT(head, PREV) != end) AT(head, PREV) = end;
    return head;
}

// The node after cur (the game's `ldr node, [node, #0x28]`): the next node, or the sentinel at the end of the list or
// when the next is not one of this actor's nodes (the list then ends at cur).
uint64_t rt_sound_list_next(uint64_t cur, uint64_t end) {
    uint64_t next = AT(cur, NEXT);
    if (next == end) {
        if (AT(end, PREV) != cur) AT(end, PREV) = cur;
        return end;
    }
    if (own_node(next, end)) {
        if (AT(next, PREV) != cur) AT(next, PREV) = cur;
        return next;
    }
    report("a node that is not this actor's", end, cur, next);
    AT(cur, NEXT) = end, AT(end, PREV) = cur;
    uint64_t count = 1;  // (the nodes from the head to cur: they were checked on the way here)
    for (uint64_t p = AT(end, NEXT); p != cur && p != end && count < 4096; p = AT(p, NEXT)) count++;
    AT(end, COUNT) = count;
    return end;
}

// The NPC's SoundInfo::initSource (builder/crates/sem/src/patches.rs NPC_SOUND_INFO_APPEND_SITE), just before it appends its node to the
// list of the node's actor. A node is appended once, when its source is made: one that is already linked here is the
// double link the walks above repair, and this names who did it (the NPC, the actor whose list it goes into, where it
// is linked now, and initSource's caller). It only reports: it changes nothing the game does.
void rt_sound_info_append_check(uint64_t node, uint64_t actor, uint64_t caller) {
    if (!node || (node & 7) || !mapped(node, NODE_SIZE)) return;
    uint64_t prev = AT(node, PREV), next = AT(node, NEXT);
    if (!prev && !next) return;
    static int n;
    if (__atomic_fetch_add(&n, 1, __ATOMIC_RELAXED) >= 20) return;
    fprintf(stderr, "[soundlist] initSource on a node that is already linked (issue #69): npc %llx (class %llx), node "
            "%llx into the list of actor %llx, linked now after %llx before %llx; called from %llx\n",
            (unsigned long long)(node - 0x428), (unsigned long long)(mapped(node - 0x428, 8) ? AT(node - 0x428, 0) : 0),
            (unsigned long long)node, (unsigned long long)actor, (unsigned long long)prev, (unsigned long long)next,
            (unsigned long long)caller);
}
