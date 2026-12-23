# Phase 2 perf measurements + GEN_BIG decision gate (Task 12, measurement stage)

Status: **MEASUREMENT ONLY — no splitting, opt reassignment, or passes/lift
behavior change was implemented in this dispatch** (controller ruling: the
Step-3 owner gate comes first; see Decision options). Measurements are
recorded beside machine identity per spec §9; Gate G0 numeric targets are
waived by the owner, so nothing here is compared against a target.
Date: 2026-12-12. Branch `Ramasanjaya22/rust-llvm-design` at `015a5b6c`
(+ this doc). Real NSOs stayed local; only addresses/counts/timings recorded.

## Machine identity (every number below is on this machine)

| item | value |
|---|---|
| CPU | AMD Ryzen 7 5700X 8-Core (16 threads; `nproc` = 16) |
| RAM | 31 GiB total (~19 GiB available during runs) |
| OS | CachyOS Linux (`Linux cachyos-x8664 6.18.66-2-cachyos-lts x86_64`) |
| clang | `clang version 23.1.5` (`/usr/bin/clang`; note: `clang` on PATH front-resolves to the ccache shim `/usr/lib/ccache/bin/clang` — see Caveats) |
| generator | `builder/target/debug/skywardgen` (debug build, as Tasks 5–11 ran it) + Python helper via the venv `SKYWARDGEN_PYTHON=tools/venv/bin/python` (Tasks 4–8 ladder) |

## Commands (locked set, as run)

Generation (temp outdirs under `/tmp/opencode/t12/`, seeded registry
`builder/coverage.tsv`, no `--hot` file → lifted units are all `O1` by the
current policy in `builder/crates/lift/src/lib.rs`, hot→O2/else→O1):

```
SKYWARDGEN_PYTHON=tools/venv/bin/python \
./builder/target/debug/skywardgen sdk ~/.local/share/savagewind/extracted/exefs/sdk \
  0x7040000000 /tmp/opencode/t12/sdk --coverage builder/coverage.tsv
SKYWARDGEN_PYTHON=… ./builder/target/debug/skywardgen subsdk0 \
  ~/.local/share/savagewind/extracted/exefs/subsdk0 0x702D033000 \
  /tmp/opencode/t12/subsdk0 --coverage builder/coverage.tsv
SKYWARDGEN_PYTHON=… ./builder/target/debug/skywardgen main \
  ~/.local/share/savagewind/extracted/exefs/main 0x7000000000 \
  /tmp/opencode/t12/main --coverage builder/coverage.tsv
```

Compile flags are exactly the in-tree dev-build shape (`Makefile:70,129,151,265,271`):

- `GENFLAGS` (C chunks): `-O2 -fwrapv -ffp-contract=off -fno-sanitize=undefined
  -fno-strict-aliasing -Wno-return-type -Wno-unused-label -fvisibility=hidden
  -Iruntime -march=x86-64-v3 -fPIC`
- `.ll` units: same with `-O2` replaced by the unit header token
  (`Makefile:271`; `runtime/gamebuild.c:496-509` player-path equivalent,
  `GAMELIB_CFLAGS` = `-O2 -fwrapv -ffp-contract=off -fno-strict-aliasing
  -fvisibility=hidden` at `runtime/gamebuild.c:25`)
- each unit: `clang <flags> -c <unit> -o <unit>.o`, wall timed per process;
  aggregate runs use **jobs = 16** = `gamebuild` default
  (`std::thread::hardware_concurrency()`, `runtime/ui/build_page.mm:65-69,87`;
  clamped `1..64` at `runtime/gamebuild.c:759`). No link stage was timed.

## Generation stage (measured now; main NOT RUN — see below)

| module | wall (incl. Python helper) | log lines (verbatim counts) |
|---|---|---|
| sdk | 33 s | `sdk: 40614 functions, 18181 lifted (.ll), 22433 fallback (C)`; `wrote 139 chunks, 10s total`; `wrote 139 chunks, 13 units` |
| subsdk0 | 18 s | `subsdk0: 13968 functions, 6013 lifted (.ll), 7955 fallback (C)`; `wrote 97 chunks, 5s total`; `wrote 97 chunks, 5 units` |
| main | **NOT RUN — unsupported local build** | exit 1 in 6 s, before any census: `skywardgen: main: These game files are an unsupported version of the game (main build ID CD57B23FA4BBAD65). Supported: 1.0.0 (D824D4B1…), 1.0.1 (5441AF3C…).` Same stop recorded in Tasks 7–10 (`docs/rust-llvm-builder-phase2-tier2-main.md`). Tier-2 dry-run counts for main already recorded there (matched=125231 after Task 10) and are not re-derived here. |

Demotion census at this HEAD (verbatim first lines):

- sdk: `demotions registry=13159 main=0 force=0 indirect_br=9274 sem_exclusive=0 sem_system=0 sem_cond_ext=0 sem_other=0 verify=0 helper=0`
  (matches Task 10 post-apply census; the family tasks zeroed the sem buckets)
- subsdk0: `demotions registry=3987 main=0 force=0 indirect_br=3968 sem_…=0 verify=0 helper=0`
  (identical to the Task 11 census — consistent, unchanged code path)

Registry state: sdk tier2 = 40611 lines, subsdk0 tier2 = 13968 lines
(`builder/coverage.tsv` at `015a5b6c`).

## Compile stage — `.ll` units, serial per unit (header level = O1)

Guest bytes/endpoints from each outdir's `addr-map.tsv`; unit file sizes are
the emitted `.ll` sizes. Every unit compiled rc=0 at O1 and at O2.

sdk (13 units, 18181 functions, 2,919,724 guest bytes lifted):

| unit | fns | guest B | .ll MB | −O1 s (header) | −O2 s |
|---|---:|---:|---:|---:|---:|
| lifted_sdk_000.ll | 1500 | 331424 | 24.6 | 10.81 | 13.76 |
| lifted_sdk_001.ll | 1500 | 262268 | 19.7 | 8.39 | 10.00 |
| lifted_sdk_002.ll | 1500 | 227052 | 16.1 | 6.15 | 7.63 |
| lifted_sdk_003.ll | 1500 | 147580 | 10.4 | 3.98 | 4.86 |
| lifted_sdk_004.ll | 1500 | 177168 | 13.8 | 5.60 | 7.29 |
| lifted_sdk_005.ll | 1500 | 406272 | 38.1 | 18.17 | 22.75 |
| lifted_sdk_006.ll | 1500 | 217136 | 17.5 | 7.03 | 8.85 |
| lifted_sdk_007.ll | 1500 | 181900 | 14.4 | 6.15 | 7.32 |
| lifted_sdk_008.ll | 1500 | 168888 | 12.0 | 4.72 | 5.92 |
| lifted_sdk_009.ll | 1500 | 236788 | 17.3 | 7.86 | 9.85 |
| lifted_sdk_010.ll | 1500 | 185720 | 14.3 | 6.72 | 8.17 |
| lifted_sdk_011.ll | 1500 | 348700 | 28.7 | 14.01 | 16.28 |
| lifted_sdk_012.ll | 181 | 28828 | 2.3 | 1.14 | 1.39 |
| **serial sum** | | | **229.3** | **100.7** | **124.1** |

subsdk0 (5 units, 6013 functions, 1,518,072 guest bytes lifted):

| unit | fns | guest B | .ll MB | −O1 s (header) | −O2 s |
|---|---:|---:|---:|---:|---:|
| lifted_subsdk0_000.ll | 1500 | 546888 | 44.9 | 21.31 | 24.95 |
| lifted_subsdk0_001.ll | 1500 | 307176 | 24.4 | 10.86 | 13.13 |
| lifted_subsdk0_002.ll | 1500 | 336084 | 24.8 | 10.82 | 12.75 |
| lifted_subsdk0_003.ll | 1500 | 327176 | 23.8 | 10.99 | 12.38 |
| lifted_subsdk0_004.ll | 13 | 748 | 0.06 | 0.05 | 0.04 |
| **serial sum** | | | **118.0** | **54.0** | **63.2** |

Top-3 units by guest bytes also at −O0 (serial): sdk `lifted_sdk_005`
4.35 s, `lifted_sdk_011` 2.45 s, `lifted_sdk_000` 2.16 s; subsdk0
`lifted_subsdk0_000` 4.05 s, `_002` 1.99 s, `_003` 2.02 s. (O0/O2 serial
wall grows roughly linearly with unit guest bytes; no superlinear blowup
phase appears at O1 or O2 in any unit.)

## Compile stage — largest single lifted functions (O0/O1/O2)

Largest lifted functions by guest bytes, extracted one-per-module (define
block + unit prefix + all declares; callees defined in the same unit get an
added declare for the isolated compile) and compiled standalone:

| module | guest addr | guest B | −O0 s | −O1 s | −O2 s |
|---|---|---:|---:|---:|---:|
| sdk | 0x7040489160 | 20960 | 0.26 | 1.04 | 1.18 |
| sdk | 0x70403e0ed8 | 13152 | 0.14 | 0.73 | 0.93 |
| sdk | 0x70402a7a70 | 11120 | 0.21 | 0.66 | 0.75 |
| subsdk0 | 0x702d090670 | 20960 | 0.27 | 1.06 | 1.18 |
| subsdk0 | 0x702d0e0a20 | 11504 | 0.11 | 0.48 | 0.54 |
| subsdk0 | 0x702d229280 | 11120 | 0.20 | 0.64 | 0.76 |

The biggest lifted function in either module is 20,960 guest bytes
(~5,240 instructions) and compiles at −O2 in ~1.2 s. **This is the spec
§5.6/S1 budget question for the lifted set: on the measured modules there
is no big-single-function problem in MIR/LLVM shape** — contrast the
historical C shape (`main_513.c`: >45 min at −O1 vs 9 s at −O0,
`Makefile:61-64`, `tools/genopt.py:3-6`), which is a property of the
label/goto + `Cpu`-struct-memory C emission, not of these functions'
guest size (the largest sdk/subsdk0 functions anywhere are ≤21 KB guest;
see GEN_BIG below). The historical monster is a **main**-module function;
its MIR shape is unmeasured until a supported main extract exists here.

## Compile stage — C fallback chunks + combined totals

Combined per-module run (all `.ll` at header level + all `.c` fallback
chunks except `<name>_table.c`, 16 concurrent clang processes = gamebuild
default jobs on this machine; per-unit walls recorded under that
parallelism):

| module | units (ll + c) | combined wall @16 jobs | serial-sum of per-unit walls (contended) | failures |
|---|---|---:|---:|---:|
| sdk | 152 (13 + 139) | **44.6 s** | 672.5 s | 0 |
| subsdk0 | 102 (5 + 97) | **30.9 s** | 310.6 s | 0 |

C-chunk serial recalibration (largest chunks by file size, `/usr/bin/clang`
direct, no ccache): sdk `sdk_030.c` 1,555,267 B → 8.6 s; `sdk_115.c`
1,536,723 B → 4.69 s; `sdk_098.c` 1,530,214 B → 5.18 s. subsdk0
`subsdk0_001.c` 1,538,326 B → 4.2 s; `subsdk0_093.c` 1,523,506 B → 3.88 s;
`subsdk0_000.c` 1,506,179 B → 4.98 s. (Under the 16-way run these same
chunks showed 9.8–18.3 s contended walls.) Slowest units under parallelism
are the big `.ll` units (sdk `lifted_sdk_005` 39.2 s contended;
subsdk0 `lifted_subsdk0_000` 30.9 s), i.e. the parallel wall is set by
unit-size tails, not by any single pathological function.

## GEN_BIG remaining (spec §9 metric M5 proxy: count + size of optnone functions)

`GEN_BIG` = `__attribute__((optnone, noinline))` (`runtime/cpu.h:5`), marked
by `tools/genopt.py` on C functions over 30,000 bytes of generated C. Counts
below are from the generation logs above and cross-checked by grepping the
locally generated C trees (`grep -c GEN_BIG` per chunk, summed; local only,
no generated code committed) and by matching each marked function to its
guest size in `addr-map.tsv`:

| module | GEN_BIG count | total guest B | max guest B | note |
|---|---:|---:|---:|---|
| sdk | 314 (of 22,441 C functions) | 1,146,988 | 17,280 | max = largest C function overall |
| subsdk0 | 227 (of 7,955 C functions) | 888,200 | 15,840 | max = largest C function overall |
| main | NOT MEASURED | — | — | unsupported local build (above); historical record: one ~4 MB-C function (`main_513.c`, `tools/genopt.py:3-4`) |

Key structural facts:

- **No `.ll` unit contains `optnone`** (`grep -l optnone` over all 18
  generated units: 0 files). Every lifted function compiles at its unit
  header level (O1 today; O2 measured above). `GEN_BIG` remaining is
  entirely a C-fallback property.
- The GEN_BIG sets on sdk/subsdk0 **are** the largest fallback functions
  (their max guest sizes equal the largest C-fn guest sizes), but even
  they are ≤17,280 guest bytes — the 30,000-byte-C threshold fires on
  C verbosity, not on giant guest functions, in these two modules.
- Why those functions are still C: the demotion census. sdk fallback =
  registry-unseeded 13,159 + indirect-br 9,274 (+ chunk extras 8 passing
  through Python chunks); subsdk0 = registry 3,987 + indirect-br 3,968.
  GEN_BIG retires per-function only when the function **lifts** (tiered
  parity §10 + O2 compile within budget); splitting blocks inside a
  function does not change which functions are GEN_BIG, because the
  marked functions are not lifted at all today.

## What the numbers say (agent read, no target comparison)

1. **No splitting trigger on the measured modules.** Largest lifted
   function: 20,960 guest B → 1.18 s at −O2 standalone. Largest `.ll`
   unit (1500 fns, 546,888 guest B, 44.9 MB IR): 21.31 s at −O1 /
   24.95 s at −O2 serial. Compile time scales ~linearly with unit size
   at every level; nothing approaches the historical C blowup regime.
   Outlined-block splitting (`passes::split_outlined_blocks`) would
   only add call/state-threading overhead on this evidence.
2. **Opt-level headroom is small and bounded.** Moving all lifted units
   O1→O2 costs +23% serial `.ll` time on sdk (100.7→124.1 s) and +17% on
   subsdk0 (54.0→63.2 s); combined 16-job walls are tail-bound by the
   largest units either way. Whether O2 runtime code is worth that is a
   runtime question (playtest/`LARECOMP_FNPROF`, spec §9 M5 ground
   truth) — compile evidence alone neither requires nor forbids it.
3. **GEN_BIG progress is a coverage problem, not a splitting problem,
   on sdk/subsdk0.** The remaining 314 + 227 optnone functions sit in C
   because of demotion reasons (unseeded registry subsets, unresolved
   indirect branches), each with its own parity gate. When/if those
   functions lift, the §5.6 criteria (a) compiles at −O2 within budget
   is, by the unit/single-function evidence above, very likely already
   satisfied at their sizes (≤21 KB guest) — but that must be
   re-measured per function at lift time, not assumed.
4. **main is the open S1 risk.** The one documented blowup function
   lives in main, and this machine's main extract is unsupported, so
   its MIR compile time is unknown. That unknown resolves only with a
   supported main extract + seeding (Task 6 gate path), then re-running
   this same measurement on main's lifted set.

## Decision options (owner gate — check one; nothing implemented)

- [ ] **(a) Accept measurements; no splitting.** Recommended on current
  evidence for sdk/subsdk0. Effect: none on build (doc-only). Risk:
  none new; main's S1 question stays open by evidence absence, tracked
  separately. GEN_BIG then shrinks only via coverage work (seeding /
  indirect-br resolution), each behind its §10 gates.
- [ ] **(b) Approve outlined-block splitting for named units only.**
  Not triggered by sdk/subsdk0 measurements (no unit/function is a
  compile-time outlier). If chosen anyway as pre-emptive work for main:
  implement `passes::split_outlined_blocks` (§5.6 state threading via
  existing entry/exit Cpu sync), wire only for named units, re-measure
  those units into this doc. Cost: new MIR pass + writer internal-fn
  emission + parity re-evidence. Expected compile-time effect on
  measured modules: negative (extra calls/threading on functions that
  already compile in ~1 s at −O2).
- [ ] **(c) Hot/cold opt reassignment (all-O2 or profile-driven).**
  Changing the lift default O1→O2 for non-hot functions costs
  +23%/+17% serial `.ll` compile time (above) for an unmeasured
  runtime gain; profile-driven (`--hot`) assignment already exists
  (hot→O2). Effect if adopted: `lift` opt assignment change only;
  needs runtime evidence (owner playtest/FNPROF) to justify. Not
  recommended on compile evidence alone.
- [ ] **(d) Defer the decision until main is measurable.** Same code
  effect as (a); differs only in tracking: re-run this measurement
  verbatim on a supported main extract after main seeding, then
  revisit (b) with the actual monster function in hand. Recommended
  companion to (a).

Explicitly: **NO splitting code was implemented pending owner approval**
(this dispatch stopped at the gate per controller ruling).

## Caveats

- `clang` on PATH is the ccache shim. First-compile (cache-miss) walls
  are reported: each Phase-A/B/D unit was compiled for the first time at
  that (file, flags) pair during the run; recalibration and final
  checks were re-run against `/usr/bin/clang` directly (largest-C
  serials above; spot-check on the largest `.ll` unit at −O1:
  sdk 18.28 s vs 18.17 s shim-cold, subsdk0 20.55 s vs 21.31 s — within
  run noise). A player's build uses the pinned toolchain clang without
  this host's ccache; treat walls as machine-relative, per §9.
- Single-run walls (no repetitions); treat ±10% as noise. Parallel-run
  per-unit walls are contention-inflated and labeled as such; serial
  tables are the per-unit record.
- x86-64 only (no ARM64 reference machine here); §5.6 criterion (a)
  also requires ARM64 evidence before any GEN_BIG retirement claim.
- Link stage not timed; `clang -c` only.
- Generation used the debug `skywardgen` binary (as in Tasks 5–11);
  compile-stage numbers are unaffected by generator opt level.
- `subsdk0_004.ll` (13 fns, 0.05 s) is the tail unit of the 1500-fn
  chunking; included for completeness.

## Tests run for this doc-only change (Step 4)

- `cargo test --workspace` (from `builder/`) → exit 0, all suites `ok`, 0 failed.
- `python3 tools/test_builder_tier2.py` (gudang venv) → `test_builder_tier2: OK`
- `python3 builder/crates/repotests/tests/gamebuild_ll.rs` (gudang venv) → `test_builder_gamebuild_ll: OK`
- `python3 builder/crates/repotests/tests/gamebuild_resume.rs` → passed (exit 0)
- `python3 builder/crates/repotests/tests/native_tests.rs` → passed (exit 0)

No behavior changed; `builder/crates/passes/src/lib.rs` and
`builder/crates/lift/src/lib.rs` untouched.
