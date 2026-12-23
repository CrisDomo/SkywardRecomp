// Extern shim TU for Rust-builder (.ll) units: noinline wrappers
// around the EXCL inline macros in cpu.h:79-103 (Phase-2 Task 8,
// mirror of simd_ffi.c). Each wrapper calls the macro body with the
// same arguments the Python lifter emits (tools/lifter.py:386-399),
// so monitor set/clear/compare semantics match the C fallback
// bit-exactly, including under contention between Cpus.
#include "excl_ffi.h"

#define NI __attribute__((noinline))

// ---- exclusive load (cpu.h EXCL ldx##N): atomic load-acquire into
// the monitor (excl_addr = a, excl_val = loaded value), returns it.
NI uint64_t excl_ldx8(Cpu *c, uint64_t a) { return ldx8(c, a); }
NI uint64_t excl_ldx16(Cpu *c, uint64_t a) { return ldx16(c, a); }
NI uint64_t excl_ldx32(Cpu *c, uint64_t a) { return ldx32(c, a); }
NI uint64_t excl_ldx64(Cpu *c, uint64_t a) { return ldx64(c, a); }

// ---- exclusive store (cpu.h EXCL stx##N): fails (1, monitor
// unchanged) when the monitor address differs; otherwise clears
// the monitor to ~0 first, then CASes against excl_val.
NI uint32_t excl_stx8(Cpu *c, uint64_t a, uint64_t v) { return stx8(c, a, v); }
NI uint32_t excl_stx16(Cpu *c, uint64_t a, uint64_t v) { return stx16(c, a, v); }
NI uint32_t excl_stx32(Cpu *c, uint64_t a, uint64_t v) { return stx32(c, a, v); }
NI uint32_t excl_stx64(Cpu *c, uint64_t a, uint64_t v) { return stx64(c, a, v); }

// ---- load-acquire (cpu.h EXCL lda##N): atomic load, no monitor.
NI uint64_t excl_lda8(uint64_t a) { return lda8(a); }
NI uint64_t excl_lda16(uint64_t a) { return lda16(a); }
NI uint64_t excl_lda32(uint64_t a) { return lda32(a); }
NI uint64_t excl_lda64(uint64_t a) { return lda64(a); }

// ---- store-release (cpu.h EXCL stl##N): atomic store, no monitor.
NI void excl_stl8(uint64_t a, uint64_t v) { stl8(a, v); }
NI void excl_stl16(uint64_t a, uint64_t v) { stl16(a, v); }
NI void excl_stl32(uint64_t a, uint64_t v) { stl32(a, v); }
NI void excl_stl64(uint64_t a, uint64_t v) { stl64(a, v); }

// ---- exclusive pairs (ldxp/stxp 32 and 64 bit): both words under one monitor, kept in the Cpu (excl_addr/excl_val for
// the low word - shared with the single-word monitor - plus excl_pair_addr/excl_val2 for the pair). The small lock
// keeps two guest threads' pair load/store of the same words from tearing.
static uint32_t excl_pair_lock;
static void pair_lock(void) {
    while (__atomic_exchange_n(&excl_pair_lock, 1u, __ATOMIC_ACQUIRE)) {
    }
}
static void pair_unlock(void) { __atomic_store_n(&excl_pair_lock, 0u, __ATOMIC_RELEASE); }

NI uint64_t excl_ldxp64(Cpu *c, uint64_t a) {
    pair_lock();
    const uint64_t lo = __atomic_load_n((const uint64_t *)(uintptr_t)a, __ATOMIC_ACQUIRE);
    const uint64_t hi = __atomic_load_n((const uint64_t *)(uintptr_t)(a + 8), __ATOMIC_ACQUIRE);
    c->excl_addr = a, c->excl_val = lo, c->excl_pair_addr = a, c->excl_val2 = hi;
    pair_unlock();
    return lo;
}
NI uint64_t excl_ldxp64_hi(Cpu *c) { return c->excl_pair_addr == c->excl_addr ? c->excl_val2 : 0; }
NI uint32_t excl_stxp64(Cpu *c, uint64_t a, uint64_t lo, uint64_t hi) {
    pair_lock();
    if (c->excl_addr != a || c->excl_pair_addr != a) {
        pair_unlock();
        return 1;
    }
    const uint64_t elo = c->excl_val, ehi = c->excl_val2;
    const uint64_t cur_lo = __atomic_load_n((const uint64_t *)(uintptr_t)a, __ATOMIC_ACQUIRE);
    const uint64_t cur_hi = __atomic_load_n((const uint64_t *)(uintptr_t)(a + 8), __ATOMIC_ACQUIRE);
    c->excl_addr = ~0ull, c->excl_pair_addr = ~0ull;
    if (cur_lo != elo || cur_hi != ehi) {
        pair_unlock();
        return 1;
    }
    __atomic_store_n((uint64_t *)(uintptr_t)a, lo, __ATOMIC_RELEASE);
    __atomic_store_n((uint64_t *)(uintptr_t)(a + 8), hi, __ATOMIC_RELEASE);
    pair_unlock();
    return 0;
}

NI uint64_t excl_ldxp32(Cpu *c, uint64_t a) {
    pair_lock();
    const uint32_t lo = __atomic_load_n((const uint32_t *)(uintptr_t)a, __ATOMIC_ACQUIRE);
    const uint32_t hi = __atomic_load_n((const uint32_t *)(uintptr_t)(a + 4), __ATOMIC_ACQUIRE);
    c->excl_addr = a, c->excl_val = lo, c->excl_pair_addr = a, c->excl_val2 = hi;
    pair_unlock();
    return lo;
}
NI uint64_t excl_ldxp32_hi(Cpu *c) { return c->excl_pair_addr == c->excl_addr ? c->excl_val2 : 0; }
NI uint32_t excl_stxp32(Cpu *c, uint64_t a, uint64_t lo, uint64_t hi) {
    pair_lock();
    if (c->excl_addr != a || c->excl_pair_addr != a) {
        pair_unlock();
        return 1;
    }
    const uint32_t elo = (uint32_t)c->excl_val, ehi = (uint32_t)c->excl_val2;
    const uint32_t cur_lo = __atomic_load_n((const uint32_t *)(uintptr_t)a, __ATOMIC_ACQUIRE);
    const uint32_t cur_hi = __atomic_load_n((const uint32_t *)(uintptr_t)(a + 4), __ATOMIC_ACQUIRE);
    c->excl_addr = ~0ull, c->excl_pair_addr = ~0ull;
    if (cur_lo != elo || cur_hi != ehi) {
        pair_unlock();
        return 1;
    }
    __atomic_store_n((uint32_t *)(uintptr_t)a, (uint32_t)lo, __ATOMIC_RELEASE);
    __atomic_store_n((uint32_t *)(uintptr_t)(a + 4), (uint32_t)hi, __ATOMIC_RELEASE);
    pair_unlock();
    return 0;
}

// ---- barrier fence (Phase-2 Task 9): the lifter's barrier op is
// __atomic_thread_fence(__ATOMIC_SEQ_CST) (tools/lifter.py:327);
// CLREX is a plain excl_addr store and needs no wrapper.
NI void ffi_fence(void) { __atomic_thread_fence(__ATOMIC_SEQ_CST); }
