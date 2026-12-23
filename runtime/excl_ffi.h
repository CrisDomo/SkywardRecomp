// Extern exclusives shim for Rust-builder (.ll) units (design 5.4 / C3,
// Phase-2 Task 8; mirror of the simd_ffi shim pattern).
//
// Every prototype wraps one of the EXCL inline macros in
// runtime/cpu.h:79-103 (ldx/stx/lda/stl at 8/16/32/64 bits).
// Implementations are `noinline` wrappers in excl_ffi.c calling the
// macro bodies, so monitor semantics are bit-exact by construction;
// the names carry the `excl_` prefix so they cannot collide with
// the inline macro names (`ldx8`...). The pre-existing C fallback
// path (inline macros in .c units) is unchanged. Pair/CAS forms
// (tools/lifter.py:386-399, o1==1) stay fallback and have no
// wrapper here. `ffi_fence` (Phase-2 Task 9) is the one non-EXCL
// addition: the lifter barrier op as a plain extern.
#pragma once

#include "cpu.h"

// ---- exclusive load: sets c->excl_addr/excl_val, returns loaded value
uint64_t excl_ldx8(Cpu *c, uint64_t a);
uint64_t excl_ldx16(Cpu *c, uint64_t a);
uint64_t excl_ldx32(Cpu *c, uint64_t a);
uint64_t excl_ldx64(Cpu *c, uint64_t a);

// ---- exclusive store: 0 = stored (monitor cleared), 1 = failed
uint32_t excl_stx8(Cpu *c, uint64_t a, uint64_t v);
uint32_t excl_stx16(Cpu *c, uint64_t a, uint64_t v);
uint32_t excl_stx32(Cpu *c, uint64_t a, uint64_t v);
uint32_t excl_stx64(Cpu *c, uint64_t a, uint64_t v);

// ---- load-acquire: plain atomic load, monitor untouched
uint64_t excl_lda8(uint64_t a);
uint64_t excl_lda16(uint64_t a);
uint64_t excl_lda32(uint64_t a);
uint64_t excl_lda64(uint64_t a);

// ---- store-release: plain atomic store, monitor untouched
void excl_stl8(uint64_t a, uint64_t v);
void excl_stl16(uint64_t a, uint64_t v);
void excl_stl32(uint64_t a, uint64_t v);
void excl_stl64(uint64_t a, uint64_t v);

// ---- exclusive pairs (ldxp/stxp 32 and 64 bit): both words under one monitor. ldxp returns the low word and leaves
// the high one in c->excl_val2 (read back with _hi); stxp compares both and stores both (0 stored, 1 failed). A small
// process-wide spinlock around the pair keeps two guest threads' pair load/store from tearing.
uint64_t excl_ldxp32(Cpu *c, uint64_t a);
uint64_t excl_ldxp32_hi(Cpu *c);
uint32_t excl_stxp32(Cpu *c, uint64_t a, uint64_t lo, uint64_t hi);
uint64_t excl_ldxp64(Cpu *c, uint64_t a);
uint64_t excl_ldxp64_hi(Cpu *c);
uint32_t excl_stxp64(Cpu *c, uint64_t a, uint64_t lo, uint64_t hi);

// ---- barrier fence (Phase-2 Task 9): SEQ_CST thread fence for
// DMB/DSB/ISB-class barriers (CLREX lowers to a direct store).
void ffi_fence(void);
