// compile_pool.h on the caller's thread: compile_pool_wait starts, polls and stores. (Only in a build with RUST_RT=0: the app has the Rust one.)
#include "compile_pool.h"
#include "platform.h"

#include <stdlib.h>
#include <string.h>

typedef struct { int kind; uint64_t cost, mem, bytes; bool taken; } PoolUnit;
struct CompilePool {
    CompilePoolOps ops;
    PoolUnit *u;
    int n, cap, taken, jobs, nrun, nretry;
    struct { intptr_t p; int unit; bool shared; } run[64];  // shared: ran at the same time as another
    int retry[64];                                          // compiles the system killed for memory
    uint64_t mem_used, mem_budget;
    CompilePoolStatus s;
};

CompilePool *compile_pool_new(const CompilePoolOps *ops, int jobs, uint64_t mem_budget) {
    CompilePool *c = calloc(1, sizeof *c);
    if (!c) return NULL;
    c->ops = *ops, c->mem_budget = mem_budget, c->jobs = jobs < 1 ? 1 : jobs > 64 ? 64 : jobs;
    return c;
}
void compile_pool_add(CompilePool *c, int kind, uint64_t cost, uint64_t mem, uint64_t bytes) {
    if (c->n == c->cap) {
        c->cap = c->cap ? c->cap * 2 : 256;
        c->u = realloc(c->u, sizeof *c->u * c->cap);
    }
    c->u[c->n++] = (PoolUnit){kind, cost, mem, bytes, false};
    c->s.left++;
}
static void fail(CompilePool *c, int error, int unit, int code) {
    if (!c->s.error) c->s.error = error, c->s.unit = unit, c->s.code = code;
}
static void done(CompilePool *c, int unit, bool reused) {
    c->s.done_bytes += c->u[unit].bytes, c->s.left--;
    if (reused) c->s.reused++; else c->s.compiled++;
}
static int costliest(const CompilePool *c) {
    int best = -1;
    for (int i = 0; i < c->n; i++)
        if (!c->u[i].taken && (best < 0 || c->u[i].cost > c->u[best].cost)) best = i;
    return best;
}
static void start_some(CompilePool *c) {
    while (!c->s.error && c->nrun < c->jobs && (c->nretry || c->taken < c->n)) {
        const bool again = c->nretry > 0;
        const int i = again ? c->retry[c->nretry - 1] : costliest(c);
        PoolUnit *u = &c->u[i];
        const int good = again ? 0 : u->kind == POOL_REUSE ? 1 : c->ops.check(c->ops.ctx, i);
        if (good < 0) { fail(c, POOL_NO_SOURCE, i, 0); return; }
        if (good && u->kind != POOL_ALWAYS) { u->taken = true, c->taken++; done(c, i, true); continue; }
        if (c->nrun > 0 && c->mem_budget && c->mem_used + u->mem > c->mem_budget) return;  // when a running one has ended
        const intptr_t p = c->ops.start(c->ops.ctx, i);
        if (!p) { fail(c, POOL_NO_START, i, 0); return; }
        if (again) c->nretry--; else u->taken = true, c->taken++;
        for (int j = 0; j < c->nrun; j++) c->run[j].shared = true;
        c->run[c->nrun].p = p, c->run[c->nrun].unit = i, c->run[c->nrun].shared = c->nrun > 0;
        c->mem_used += u->mem, c->nrun++;
    }
}
void compile_pool_wait(CompilePool *c, int ms, CompilePoolStatus *status) {
    start_some(c);
    for (int k = 0; k < c->nrun && !c->s.error; k++) {
        const int r = c->ops.poll(c->run[k].p), i = c->run[k].unit;
        if (r < 0) continue;
        const bool shared = c->run[k].shared;
        const int were = c->nrun;
        c->mem_used -= c->u[i].mem;
        c->run[k--] = c->run[--c->nrun];
        if (r != 0 && (shared || c->jobs > 1) && c->nretry < 64 && c->ops.no_memory(c->ops.ctx, i, r)) {
            // not a fault of this file: too many compilers for this machine's memory. Fewer at a time, this one again.
            if (c->jobs > 1) c->jobs = were > 2 ? were / 2 : 1, c->ops.fewer(c->ops.ctx, i, c->jobs);
            c->retry[c->nretry++] = i;
        } else if (r != 0) fail(c, POOL_FAILED, i, r);
        else if (!c->ops.keep(c->ops.ctx, i, c->s.why, sizeof c->s.why)) fail(c, POOL_NOT_KEPT, i, 0);
        else done(c, i, false);
    }
    if (!c->s.error && c->s.left) plat_sleep_until_ns(plat_now_ns() + (uint64_t)ms * 1000000ull);
    *status = c->s;
}
void compile_pool_free(CompilePool *c) {
    if (!c) return;
    for (int k = 0; k < c->nrun; k++) c->ops.stop(c->run[k].p);
    free(c->u);
    free(c);
}
