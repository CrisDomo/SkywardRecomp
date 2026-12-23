// Present slot scheduling (plan todo 8; builder/crates/repotests/tests/ctests.rs compiles tools/test_present_slots.c against this
// alone, no Vulkan). One game frame presents its real picture and, while a frame maker runs, the made frames: each
// present writes into a window image acquired through an acquire semaphore and a copy submission of its own. A slot's
// semaphore, fence and command buffer can be used again only once that submission completed; a slot whose previous
// submission is still running is stale and is skipped instead of waited for. The device asks this function which slots
// the frame may use, so the runtime never waits for a slot (a wait would couple the game frame to the presents the
// maker exists to decouple it from).
#pragma once
#include <stdbool.h>
#include <stdint.h>

// The most window images one game frame presents (an 8x maker); the presenter's slot table.
#define PRESENT_SLOTS_MAX 8

typedef enum {
    PRESENT_SLOT_OK = 0,
    PRESENT_SLOT_NO_SLOTS,   // the presenter holds no slot
    PRESENT_SLOT_OVERFLOW,   // more slots or presents than the table holds
    PRESENT_SLOT_ALL_STALE,  // every slot's previous submission is still running
} PresentSlotStatus;

typedef struct {
    int n;                           // presents planned (0 unless the status is OK)
    int slot[PRESENT_SLOTS_MAX];     // the slot of each present, in present order
    bool dropped[PRESENT_SLOTS_MAX]; // present i skipped a stale slot before it took slot[i]
    int next;                        // the slot after the last present: the next frame's cursor
    PresentSlotStatus status;
    const char *why;                 // why fewer presents than asked (always set when n == 0)
} PresentPlan;

// stale: bit i set when slot i's last submission has not completed. cursor: the slot the frame's first present takes
// (wraps). want: window images the frame wants, the real frame counted. Pure: no state, no waiting; every loop is
// bounded by the slot count.
static inline PresentPlan present_slots_plan(int slots, uint32_t stale, int cursor, int want) {
    PresentPlan p;
    p.n = 0;
    for (int i = 0; i < PRESENT_SLOTS_MAX; i++) p.slot[i] = -1, p.dropped[i] = false;
    p.next = cursor;
    p.status = PRESENT_SLOT_OK;
    p.why = 0;
    if (slots <= 0) {
        p.status = PRESENT_SLOT_NO_SLOTS;
        p.why = "no present slots";
        return p;
    }
    if (slots > PRESENT_SLOTS_MAX) {
        p.status = PRESENT_SLOT_OVERFLOW;
        p.why = "more present slots than the presenter holds";
        return p;
    }
    if (want > slots) {  // one window image per slot: a present reuses no slot before its copy completed
        p.status = PRESENT_SLOT_OVERFLOW;
        p.why = "more presents than present slots";
        return p;
    }
    if (want <= 0) {
        p.why = "no presents asked";
        return p;
    }
    int at = cursor % slots;  // (the presenter's cursor only ever grows by one; wrap it anyway)
    if (at < 0) at += slots;
    int free_slots = 0;
    for (int i = 0; i < slots; i++)
        if (!(stale & (1u << ((at + i) % slots)))) free_slots++;
    if (!free_slots) {
        p.status = PRESENT_SLOT_ALL_STALE;
        p.why = "every present slot is still in flight";
        p.next = at;
        return p;
    }
    for (int i = 0; i < slots && p.n < want; i++) {
        int s = (at + i) % slots;
        if (stale & (1u << s)) {
            p.dropped[p.n] = true;  // (this present took the next free slot)
            continue;
        }
        p.slot[p.n++] = s;
    }
    p.next = (p.slot[p.n - 1] + 1) % slots;
    if (p.n < want) p.why = "not enough free present slots";
    return p;
}
