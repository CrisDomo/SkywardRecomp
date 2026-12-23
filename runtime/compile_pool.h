// Runs the game code's compilers side by side (runtime/gamebuild.c): which unit is next, how many fit in memory, what
// is tried again when the system ran out of it. In Rust (builder/crates/runtime compile_pool.rs, one thread per
// compiler); runtime/compile_pool.c, on the caller's thread, for a build without the Rust library (make RUST_RT=0).
#pragma once
#include <stdbool.h>
#include <stdint.h>

// What the pool asks of its owner. With the Rust pool check, start, poll, stop, keep, no_memory and fewer run on its
// threads, several at once (never two at a time for one unit). `unit` counts from 0 in the order of compile_pool_add.
typedef struct {
    void *ctx;
    int (*check)(void *ctx, int unit);                          // 1: its object is there and good, 0: compile it, -1: no source
    intptr_t (*start)(void *ctx, int unit);                     // starts its compiler; 0: it didn't start
    int (*poll)(intptr_t proc);                                 // the exit code, -1 while it runs
    void (*stop)(intptr_t proc);                                // ends it
    bool (*keep)(void *ctx, int unit, char *why, int why_size); // checks and stores the finished object
    bool (*no_memory)(void *ctx, int unit, int code);           // whether it failed for lack of memory
    void (*fewer)(void *ctx, int unit, int jobs);               // told: from now on only `jobs` at a time
} CompilePoolOps;

enum { POOL_COMPILE = 0, POOL_ALWAYS = 1, POOL_REUSE = 2 };  // ALWAYS: compiled even when its object is good; REUSE: it is
enum { POOL_OK = 0, POOL_NO_SOURCE = 1, POOL_NO_START = 2, POOL_FAILED = 3, POOL_NOT_KEPT = 4 };

typedef struct {
    uint64_t done_bytes;       // of the units done
    int left, reused, compiled;
    int error, unit, code;     // POOL_*: the first failure, its unit, the compiler's exit code (then nothing more starts)
    char why[512];             // POOL_NOT_KEPT: keep's reason
} CompilePoolStatus;

typedef struct CompilePool CompilePool;
CompilePool *compile_pool_new(const CompilePoolOps *ops, int jobs, uint64_t mem_budget);  // budget 0: no limit. NULL: failed
// cost: the higher, the earlier. mem: what its compiler is expected to need.
void compile_pool_add(CompilePool *pool, int kind, uint64_t cost, uint64_t mem, uint64_t bytes);
// Lets the compilers work for `ms`; back at once after a failure or when every unit is done.
void compile_pool_wait(CompilePool *pool, int ms, CompilePoolStatus *status);
void compile_pool_free(CompilePool *pool);  // ends the compilers still running
