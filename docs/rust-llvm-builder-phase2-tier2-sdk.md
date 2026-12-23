# Tier-2 comparison: `sdk`

- module: sdk
- base: 0x7040000000
- rust_functions=40545
- python_functions=40622
- matched=40439
- rust_only=0
- python_only=77
- end_mismatch=8
- blocks_mismatch=98
- calls_mismatch=0
- branches_mismatch=0
- apply: yes

Candidate iff entry in both sets and end, blocks, calls and
branches are all equal; mismatches bucket in the priority
order above and are never seeded.

## I6 enumeration (Phase-2 Task 5, before this seed landed)

Method: tier2 `--apply` against a scratch registry copy in /tmp
(the real `builder/coverage.tsv` was untouched at this point),
then real sdk generation to a temp outdir with that scratch
registry; collect distinct declared/called helper symbols from
the emitted `.ll` units (names only). Result: 64 declared
non-guest helpers — the 59 `ffi_*` below, plus `rt_dispatch`,
`fnprof_hit`, `rt_udf` (writer-declared in every unit) and the
`llvm.ctlz.i64` / `llvm.bitreverse.i64` intrinsics — of which the
59 `ffi_*`, `rt_dispatch` and `fnprof_hit` are also called.
5370 guest `f_<addr>` declares were present (addresses only;
not listed here). Every enumerated `ffi_*` declare line matches
its `mir::HELPER_SIGS` signature exactly; no sem-emitted symbol
was unregistered and no arity mismatched, so no registry fix was
needed. The committed I6 tests pin this for the whole registry:
`all_helper_sigs_declared` (all 128 `HELPER_SIGS` entries) and
`ffi_snippet_words_emit_registered_call_helpers` (one synthetic
snippet word per registered `ffi_*` symbol, all 104, asserting
the resolved-arg count sem emits equals the registry's).

Reachable `ffi_*` helpers from the sdk-matched set (59):
`ffi_abs_int`, `ffi_cmp0_int`, `ffi_dup_elem`, `ffi_dup_gp`,
`ffi_ext`, `ffi_fabs_d`, `ffi_fabs_s`, `ffi_fccmp_d`,
`ffi_fccmp_s`, `ffi_fcmp_d`, `ffi_fcmp_s`, `ffi_fcvt_d2s`,
`ffi_fcvt_s2d`, `ffi_fp_fma_d`, `ffi_fp_fma_s`,
`ffi_fp_idx_madd_s`, `ffi_fp_idx_mul_s`, `ffi_fp_op_d`,
`ffi_fp_op_s`, `ffi_frint_d`, `ffi_frint_s`,
`ffi_fromint_d_gp`, `ffi_fromint_s_gp`, `ffi_fromint_s_v`,
`ffi_logic3`, `ffi_mla_idx`, `ffi_not64`, `ffi_permute`,
`ffi_rev`, `ffi_scalar_cmp64`, `ffi_shr_expr`, `ffi_simd_crc32`,
`ffi_sl_across`, `ffi_sl_addlp`, `ffi_sl_gen`, `ffi_sl_ldm`,
`ffi_sl_ldr`, `ffi_sl_lds`, `ffi_sl_pmull64`, `ffi_sl_stm`,
`ffi_sl_sts`, `ffi_sli_expr`, `ffi_sv_aes`, `ffi_sv_fop_madd_s`,
`ffi_sv_fop_pair_s`, `ffi_sv_fop_s`, `ffi_sv_sha1hash`,
`ffi_sv_sha256hash`, `ffi_sv_sha_misc`, `ffi_sv_tbl`,
`ffi_three_same_int`, `ffi_toint_d_x`, `ffi_toint_s_v`,
`ffi_toint_s_x`, `ffi_vcmp0_s`, `ffi_vcmp_s`, `ffi_vfromint_s`,
`ffi_vrecpe_s`, `ffi_vtoint_s`.

## Generation sanity (real registry, temp outdir)

Post-seed census line (verbatim):
`sdk: demotions registry=13199 main=0 force=0 indirect_br=9383 sem_exclusive=512 sem_system=141 sem_cond_ext=4 sem_other=0 verify=0 helper=0`
with progress `17306/40545 ... ll 12` (12 `.ll` units on disk).
Pre-seed census (HEAD registry, same command) was
`registry=40545 ... ll 0`, so `registry=` fell by 27346 — the
partition-covered set (tier2 pass AND every family tier-1 pass);
the remaining 13093 matched-but-partition-fallback functions
contain a tier-1-fail family instruction, and `helper=0` in both
runs (no HelperInvalid demotion on the real module). Generation
exited 1 at skywardgen's F6 dispatch-table check both post-seed
and pre-seed. Root cause (found in Phase-2 Task 6 gate prep):
a scanner false positive, not chunk omission — `gen.py` marks
big functions by prefixing the definition line with `GEN_BIG `
(`tools/genopt.py` `mark_big`, applied per function at emit;
359 post-seed definitions), while `fallback_chunk_files`
required the trimmed line to start with `void f_`, so every
`GEN_BIG void f_…` definition read as missing. Fixed in Task 6
gate prep (scanner strips the optional `GEN_BIG ` prefix;
regression tests `fallback_chunk_files_recognizes_gen_big_definitions`
and `helper_gen_big_fallback_definition_recognized`).

Post-fix, generation hit the second F6 check (chunk-defined
functions outside the driver set): 77 plain definitions the
Python helper emits that the Rust driver's cfg union does not
contain — exactly the `python_only=77` set of this tier-2
comparison (chunk-defined total 23316 = rust fallback 23239 +
77; all 77 verified present in the Python dump). The Rust
`cfg::discover` boundary set misses these 77 functions
(suspected jump-table boundaries — Phase-2 Task 10 scope,
unproven). Controller ruling (mixed era): extras are unioned
into the dispatch tables and counted loudly every run
(`chunk_extras=77` line; emitted `sdk_fn_count = 40622`),
instead of failing generation; extras have no addr-map rows
until discover parity (row shape needs cfg `guest_hi`). Real
sdk generation now exits 0 end to end (census above plus
`chunk_extras=77`, tables written); the owner playtest
checkpoint in `docs/rust-llvm-builder-phase2-milestone.md`
remains outstanding and unchecked.

## Task 10 reseed (static jump tables, 2026-12-11)

With `cfg::resolve_jump_table` (no-Unicorn recovery mirroring
gen.py's fallthrough/taken/masked forms) the sdk comparison moved
from matched=40439 / python_only=77 / blocks_mismatch=98 /
end_mismatch=8 to matched=40611 / python_only=8 /
blocks_mismatch=2 / end_mismatch=1 (rust_functions 40545 -> 40614).
`--apply` seeded the 40611 matched set (+172 lines vs the Task 5
seed; strict equality unchanged, mismatches unseeded).

Per-form attribution (shape-classified resolved brs, scratch
counter over the new discover): sdk resolves 544 brs in total —
524 fallthrough-shaped, 19 taken-shaped, 1 masked-shaped. Of the
172 newly matched functions, 97 contain a resolved br (144 brs,
all fallthrough-shaped); the rest matched because recovered
targets added the missing case boundaries/blocks. All three
forms passed the synthetic Unicorn cross-check (Step 1 spike:
s32-offset fallthrough, u64-absolute taken, u8-offset masked
fixtures vs `Module.jump_table()`), so all three are enabled;
unresolved brs stay IndirectBr fallback.

Generation census (real sdk NSO, temp outdirs):
- Task 5/6 baseline (old code): `registry=13199 indirect_br=9383
  sem_exclusive=512 sem_system=141 sem_cond_ext=4`
- Task 10 code, pre-apply registry: `registry=13268
  indirect_br=9274 sem_exclusive=514 sem_system=141
  sem_cond_ext=8`
- Task 10 code, post-apply registry: `registry=13159
  indirect_br=9274 sem_exclusive=514 sem_system=141
  sem_cond_ext=24`, plus `chunk_extras=8` (was 77: the remaining
  python_only boundaries). Generation exits 0.

## Task 7 reseed (conditional branches to external targets, 2026-12-11)

Sem no longer rejects `b.cond`/`cbz`/`cbnz`/`tbz`/`tbnz` whose
taken or fallthrough target lies outside the function's blocks;
`mir::verify` accepts a cond target that names a block or lies
outside `[entry, highest block]` (in-range non-blocks still
`BadTerminatorTarget`), and the LLVM writer routes external sides
through synthesized dispatch blocks (`pc = target` store after
the flush sync, then `musttail call @rt_dispatch`) — the Phase-1
external-fallthrough `Call` shape. `direct_branch` (`b`) behavior
unchanged.

Tier-2 (`cfg::discover` untouched by this task; Python dumps
reused from Task 10): sdk dry-run matched=40611 (unchanged);
`--apply` added **0 lines** (`builder/coverage.tsv` byte-identical
— the cond-ext functions were already tier2-seeded; they demoted
at sem, not at partition).

Generation census (real sdk NSO, temp outdirs, exit 0):
- Before (666ae444 code, same registry): `registry=13159 main=0
  force=0 indirect_br=9274 sem_exclusive=514 sem_system=141
  sem_cond_ext=24 sem_other=0 verify=0 helper=0`; lifted 17502.
- After (Task 7 code, same registry): `registry=13159 main=0
  force=0 indirect_br=9274 sem_exclusive=514 sem_system=141
  sem_cond_ext=0 sem_other=0 verify=0 helper=0`; lifted **17526**
  (+24, exactly the former cond-ext set; no function moved into
  verify, so no in-range non-block cond targets occur on real
  sdk). `chunk_extras=8` unchanged.

Emitted units carry 66 synthesized `cond_ext` dispatch blocks
across 4 units; all 4 assemble cleanly under `llvm-as`.

## Task 8 reseed (exclusives via excl_ffi shim, 2026-12-11)

Plain (non-pair) exclusives now lower to the `runtime/excl_ffi.h`
shim helpers (`excl_ldx/stx/lda/stl{8,16,32,64}`, noinline
wrappers over the `cpu.h:79-103` EXCL macros). Pair/CAS forms
(o1==1) stay `Unsupported` fallback, never lowered.

Tier-2 (`cfg::discover` untouched by this task; Python dumps
reused from Task 10): sdk dry-run matched=40611 (unchanged);
`--apply` added **0 lines** (`builder/coverage.tsv`
byte-identical — the exclusive functions were already
tier2-seeded; they demoted at sem, not at partition).

Generation census (real sdk NSO, temp outdirs, exit 0 after):
- Before (253ac703 code, same registry): `registry=13159 main=0
  force=0 indirect_br=9274 sem_exclusive=514 sem_system=141
  sem_cond_ext=0 sem_other=0 verify=0 helper=0`; lifted 17526.
- After (Task 8 code, same registry): `registry=13159 main=0
  force=0 indirect_br=9274 sem_exclusive=0 sem_system=172
  sem_cond_ext=0 sem_other=0 verify=0 helper=0`; lifted **18009**
  (+483). Of the 514 former exclusive demotions, 483 lift and 31
  now demote later at a System word in the same function
  (first-reject-wins accounting). `verify=0`/`helper=0`
  unchanged — every newly lifted function passes MIR verify and
  helper validation. All 13 emitted units assemble under
  `llvm-as`.

## Task 9 reseed (System beyond hints, 2026-12-11)

System instructions now lower per `tools/lifter.py:317-358` on
the portable path: svc → `rt_svc(imm, pc)`, CLREX → excl_addr
store of `~0`, other barriers → `ffi_fence()` (SEQ_CST, new in
`runtime/excl_ffi.c`), SYS/DC ZVA → 8× 8 B zero stores at the
64 B-aligned-down address (other SYS → nop), and the MRS/MSR
key tables (tpidr/tpidrro/nzcv/fpcr/fpsr slots, `19200000` /
`4` / `0x8444c004` consts, `rt_ticks()` ×2; MSR masks nzcv
`0xf0000000`, fpcr `0x07c00000`, fpsr `0xf800009f`). Unknown
MRS/MSR keys stay `Unsupported` fallback. New MIR slots
34..38 map to Cpu offsets 296/280/288/320/328
(`runtime/cpu.h`).

Tier-2 (`cfg::discover` untouched by this task; Python dumps
reused from Task 10): sdk dry-run matched=40611 (unchanged);
`--apply` added **0 lines** (`builder/coverage.tsv`
byte-identical — the System functions were already
tier2-seeded; they demoted at sem, not at partition).

Generation census (real sdk NSO, temp outdirs, exit 0 after):
- Before (b1dad9e7 code, same registry; census line captured
  pre-change): `registry=13159 main=0 force=0 indirect_br=9274
  sem_exclusive=0 sem_system=172 sem_cond_ext=0 sem_other=0
  verify=0 helper=0`; progress `18009/40614 files 0 ll 13`
  (pre-change run then stopped at the Python helper: system
  `python3` has no unicorn; census line unaffected).
- After (Task 9 code, same registry, exit 0 with
  `SKYWARDGEN_PYTHON` = gudang venv): `registry=13159 main=0
  force=0 indirect_br=9274 sem_exclusive=0 sem_system=0
  sem_cond_ext=0 sem_other=0 verify=0 helper=0`; progress
  `18181/40614 files 0 ll 13`, `chunk_extras=8` unchanged.

So `sem_system` **172 → 0**: all 172 formerly
System-demoted functions now lift (+172 lifted exactly, no
function moved into verify/helper/other). All 13 emitted
units assemble under `llvm-as`. New helper call sites in the
emitted set: `rt_svc` 58 calls, `ffi_fence` 100 calls,
`rt_ticks` 15 calls (declares: `void @rt_svc(ptr, i32, i64)`,
`void @ffi_fence()`, `i64 @rt_ticks()`).
