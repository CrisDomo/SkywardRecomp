
// The game's frame loop: SyncWait on each frame's fence, each a new submission; `done` is what the GPU completed.
static uint64_t d;  // deferred_seq
int main(void) {
    // frame 1 submitted, nothing done: nothing was deferred before, so return at once and defer 1
    assert(overlap_defer(1, 0, &d) == 0 && d == 1);
    // frame 2 submitted, 1 not done yet: wait for 1, defer 2
    assert(overlap_defer(2, 0, &d) == 1 && d == 2);
    // frame 3, 2 done already (a fast GPU): no wait, nothing deferred any more
    assert(overlap_defer(3, 3, &d) == 0 && d == 0);
    // frame 4, nothing newer done: deferred
    assert(overlap_defer(4, 3, &d) == 0 && d == 4);
    // frame 5, 4 done meanwhile: no wait (4 was complete: a deferred fence already complete is never waited for)
    assert(overlap_defer(5, 4, &d) == 0 && d == 5);
    // the same fence again (the game waits twice): a real wait, nothing deferred after it
    assert(overlap_defer(5, 4, &d) == 5 && d == 0);
    // an older fence than the deferred one: waited for, the deferred one stays
    assert(overlap_defer(7, 5, &d) == 0 && d == 7);
    assert(overlap_defer(6, 5, &d) == 6 && d == 7);
    // the deferred one once done: cleared
    assert(overlap_defer(7, 7, &d) == 0 && d == 0);
    // a completed older fence while a newer one is deferred: the deferral stays (seq < prev)
    assert(overlap_defer(9, 7, &d) == 0 && d == 9);
    assert(overlap_defer(8, 8, &d) == 0 && d == 9);
    assert(overlap_defer(10, 8, &d) == 9 && d == 10);
    // at most two frames queued: with the GPU never finishing, each call waits for the previous frame
    d = 0;
    uint64_t done = 0;
    for (uint64_t f = 20; f < 40; f++) {
        uint64_t w = overlap_defer(f, done, &d);
        assert(w == (f == 20 ? 0 : f - 1) && d == f);
        if (w) done = w;  // (the wait completes it)
    }
    puts("PASS: overlap_defer - first fence, defer / wait-previous, done fences, repeats, older fences, two in flight");
}
