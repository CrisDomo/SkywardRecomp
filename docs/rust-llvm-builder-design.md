# Rust LLVM builder for SkywardRecomp: design

Status: revised after builder check (7 questions verified against `development`;
coordinator calls C1–C5, owner decisions A/B recorded in §16), pending owner final
approval. No product code in this change.
**Update (2026-12-18):** the coverage registry (`builder/coverage.tsv`), the `skywardgen tier2` seeding subcommand
and the transitional Python fallback hook are retired. Every discovered function is a lift candidate; functions the
Rust lifter cannot lower fail generation naming them, and generation is Rust-only end to end.

Date: 2026-12-11. Base: the owner's active `development` branch at
`e55b9772a347b74998613d785b2e2fe625565961` (SKY-90/91/92 code-mod work included).
This revision corrects an earlier draft that was based on `origin/main` (`34c9c211`)
and therefore described the wrong tree; all citations below were re-verified against
`development`. The doc lives at `docs/rust-llvm-builder-design.md` (tracked) because
`docs/superpowers/` is gitignored on `development` (commits `e53fbcbc`, `799e630e`).

This document designs the replacement of the Python builder/lifter/extractor path with a
Rust builder that emits LLVM IR directly, following the locked owner decisions in §2.
Numeric performance targets are deliberately **not** set here: phase 0 measures the
baseline, targets are proposed to the owner, and only then does scale-up start (§9).

How to read the evidence: load-bearing claims cite `path:line` in the `development`
tree at `e55b9772`. Where the code contradicts a locked decision or another doc, this
design does not silently pick a side — it records a phase-0 resolution item (§3) with
a decision gate (§12).

---

## 1. Intent: why

SkywardRecomp today recompiles the player's own Switch game files into C on the player's
machine, then compiles that C with a bundled compiler. The pipeline works and the game
runs, but its builder shape costs time and size in five measurable places:

1. **Clean build time.** The Python generator (`tools/gen.py`, 860 lines) plus
   `tools/lifter.py` (728), `tools/simd_c.py` (1156), `patches.py` (321),
   `analyze.py` (105), `nso.py` (98) and `tools/genopt.py` (17) — 3,285
   lines of lifter core — emit per-instruction C. Boundary discovery in `tools/gen.py`
   (`boundaries()` at `tools/gen.py:73`, the fixpoint scan at `tools/gen.py:707-756`,
   `scan()` at `tools/gen.py:456`) and Unicorn-based jump-table emulation
   (`tools/gen.py:17-18,109`) produce chunks of `<name>_NNN.c` files (default 1,500
   functions / ~1.5 MB of C per file, `tools/gen.py:665-668,794-836`). LLVM's time on the
   biggest generated functions blows up superlinearly: `main_513.c` took >45 min at `-O1`
   and 9 s at `-O0` (`Makefile:61-64`, `tools/genopt.py:3-6`). The current workaround
   marks any function over 30,000 bytes of C `GEN_BIG` (`optnone,noinline`,
   `runtime/cpu.h:5`, `tools/genopt.py:8-17`) so it stays at `-O0` while the rest builds
   at `-O2` (`Makefile:69`). Game code at `-O2` ran 3–5× faster than at `-O0`
   (`Makefile:61`), so every `GEN_BIG` function is simultaneously a build-time and a
   runtime-speed debt.
2. **Incremental rebuild time.** The player-side builder (`runtime/gamebuild.c`) already
   caches per chunk and resumes (`runtime/gamebuild.c:429-470`; tested synthetically by
   `builder/crates/repotests/tests/gamebuild_resume.rs:1-6` and `builder/crates/repotests/tests/native_tests.rs:1-2`), but a
   one-function change still re-lifts and re-emits whole C chunks, and chunk boundaries
   shift when sizes change.
3. **Player bundle/download size.** A release ships the frozen PyInstaller generator
   (`tools/skywardgen.spec:1-3,21-48`, bundling capstone and unicorn at
   `tools/skywardgen.spec:24-27`), the frozen extractor (`skywardextract.spec:1-5`),
   and a slimmed zig (`tools/fetch_zig.sh:36-47`, `tools/zig_slim.sh:2-9`). Python,
   unicorn and capstone are dead weight in the bundle once the lifter is native.
4. **Test-suite wall time.** CI runs each `tools/test_*.py` as a separate `python3` step
   (`.github/workflows/ci.yml:52-53` and throughout). The suite is a large set of small
   Python probes; on `development` it is **105 files** (`git ls-files tools/test_*.py`;
   the earlier main-based draft counted 95 there — see §3, item D4).
5. **Runtime game-code performance.** Indirect calls go through an address→function table
   (`runtime/dispatch.c:1,11-12`), every lifted instruction reads/writes the `Cpu` struct
   (`runtime/cpu.h:10-24`), and `GEN_BIG` functions run unoptimized. A typed SSA MIR over
   guest CPU state lets LLVM optimize register values in SSA form instead of through
   memory-resident struct fields — within the v1 conservative contract that all live
   guest registers are materialized to the `Cpu` struct around **every** call (direct,
   indirect/dispatch, HLE, helper), so the v1 optimization win comes from call-free
   regions between sync points, not from a custom inter-function ABI (C4, §5.3/§16).
   Hot/cold code can still be built at different opt levels.

The Longshot project (GPL-3.0) demonstrates the target shape: a Rust lifter
(`builder/crates/{a64,cfg,mir,sem,passes,llvm,lift}` in the reference clone) emitting
`lifted_*.ll` units, a `build-compile` crate with hot/cold unit splitting
(`builder/crates/build-compile/src/plan.rs:33-37,290`), and a `build-tools` crate driven
by a pinned `tools.lock` with per-arch SHA-256-pinned toolchain archives. Longshot's own
runtime (`builder/rt/`) is C — which is why this design rewrites only the
builder/lifter/extractor/toolchain path, not the runtime (§2, decision 3).

Goal, in one sentence: **Longshot-level builder performance — faster full build, faster
incremental rebuild, lighter player bundle/download, faster test suite, faster runtime
game code — reached by gradual migration with a playable mixed `.ll` + `.c` gamelib at
every milestone, with no deadline.**

## 2. Locked decisions (owner, 2026-12-11 — not reopened here)

1. **Goal and stopping rule.** No deadline. The loop stops when the five metric gates
   (§9) pass, not on a date. Numeric targets are set only after the phase-0 baseline,
   with owner approval (§9).
2. **Approach: direct LLVM, gradual.** Rust lifter core (AArch64 decoder → CFG discovery
   → typed SSA MIR over guest CPU state → passes → LLVM IR writer) emitting `.ll` units
   from the start. **No throwaway C emitter.** Per-function fallback: a function not yet
   parity-proven keeps its existing Python-generated C chunk; a mixed `.ll` + `.c`
   gamelib stays playable at every milestone. A function retires its C fallback only
   after its parity corpus passes (§10).
3. **Runtime stays C.** This rewrites builder/lifter/extractor/toolchain only. A full
   runtime Rust rewrite is an explicit non-goal. Nothing from the game ships; game code
   is still built on the player's machine from the player's files (`README.md:12-15`,
   `runtime/gamelib.h:1-3`).
4. **Coverage target: all modules at once** — main, sdk, subsdk0, subsdk1 — and code-mod
   exefs support (`--modded-main` semantics) is mandatory from phase 1. Supported game
   versions = whatever `runtime/game_addresses/versions.h` supports. On `development`
   the code-mod half of this lock **already exists and must be preserved**: `--modded-main`
   (`tools/gen.py:672`, `runtime/gamebuild.c:528`), hook-skip-with-group semantics
   (`patches.py:292-321`), and a code mod's own module generated as `extra`
   (`runtime/gamebuild.c:442-444,500-503`). What does **not** exist yet is lifting the
   game's own subsdk0/subsdk1 into gamelib tables — recorded as D2/S5 in §3/§12. The
   lock stands; phase 0 resolves the subsdk route, and S6 becomes a preserve-exactly
   requirement (§12).
5. **Platforms:** all current release platforms from the first playable milestone —
   Windows/Linux/macOS × x64 and ARM64 (`.github/workflows/release.yml`,
   `release-auto.yml`, `ci-arm64.yml`; runners include `windows-11-arm` and
   `ubuntu-24.04-arm`).
6. **Toolchain:** pinned clang/LLVM repacked upstream by Skyward CI per platform, slimmed,
   published with `SHA256SUMS`; the builder downloads it first-use, verifies SHA-256, and
   caches it. No system-compiler fallback as the primary path. Cache layout, offline
   behavior and versioning are designed in §7.
7. **FP/SIMD:** keep calling the existing C helpers (`runtime/simd.h`, `simd_fp.h`, LD/ST
   helpers in `runtime/cpu.h:70-77`) via LLVM declarations — bit-exact by construction.
   Native LLVM vector lowering only later if profiling demands it. The current asm-vs-c
   split (host-arch dependent, `Makefile:27,47`; `tools/lifter.py:3-6`) is addressed in
   §5.4.
8. **Debug artifacts:** per-unit `.ll` retained in the player's build cache, plus an
   addr→unit/function map replacing `tools/sym.py` (§11).
9. **Python removal definition:** zero Python in the build/player path is the release
   gate (builder + extractor native). The extractor Rust lane runs in parallel from
   phase 1 (replaces `extract.py`, 788 lines, frozen as `skywardextract`; same
   CLI/paths, cf. `extract.py:687-694`). The legacy Python test suite stays until
   the final phase, then is ported; new Rust parity tests for the lifter exist from
   phase 1 against oracle fixtures frozen from the Python lifter **before** it is
   deleted (existing method: `tools/proofs/` Unicorn/Z3 comparisons,
   `tools/proofs/prove_alu.py:1-9`, `tools/proofs/run.sh:1-8`).
10. **Metrics gates (all five, every milestone):** clean-build time per stage
    (lift/compile/link), incremental rebuild time for a one-function change, player
    bundle+toolchain download size, test-suite wall time, runtime game-code performance
    (`GEN_BIG` optnone retirement as proxy + owner manual playtest). Phase 0 measures the
    baseline; targets are proposed to the owner before scale-up (§8 phase 0, §9).
11. **Verification roles:** agents/workers loop on parity + timing via tests and builds;
    the owner manually playtests each playable milestone. Agents never launch/test the
    game automatically.
12. **License:** Skyward is MIT (`README.md:208`); Longshot is GPL-3.0. The owner accepts
    GPL obligations for any part actually copied from Longshot. Default is reimplement
    from ideas/docs/behavior; copied components get a provenance header + a license
    register entry (§13). Nothing is pre-approved for copying.

## 3. Evidence contradictions → phase-0 resolution items

The brief instructed: if repo evidence contradicts a lock, flag it instead of silently
changing it. Phase 0 resolves each item below from code, then the implementation plan
records the resolution. None of these change the locks in §2.

| # | Lock / claim | Evidence in this tree | Phase-0 resolution |
|---|---|---|---|
| D1 | Supported versions | `runtime/game_addresses/versions.h:12-13` lists exactly two: `v1_0_0` (1.0.0) and `v1_0_1` (1.0.1), with tables `patches_v1_0_0.h`/`patches_v1_0_1.h` (`versions.h:7-10`). `README.md:3` agrees (v1.0.0 and v1.0.1). `docs/architecture.md:9-10` claims v1.1.0 is also supported — stale. | Authoritative set = `versions.h` (code). Fix `docs/architecture.md` drift in phase 0 (docs-only), independent of the builder work. |
| D2 | All modules + `--modded-main` from phase 1 | **Code-mod half already exists on `development`** (SKY-90/91/92, commits `afdebaad`, `e45ce4fb`, `9a20d904`): `--modded-main` flag at `tools/gen.py:672-674`, applied at `tools/gen.py:690-696` via `patches.resolve()`; `patches.py:292-321` defines `GROUPS` and `resolve()` (skip patch sites whose instruction a mod changed, together with their group; on the game's own main a mismatch stops the lift); `runtime/gamebuild.c:528` passes `--modded-main` only for a modded main (i==0), `:440,518` switch the sdk input path for a modded sdk (no flag), and `:442-444,500-503` generate a code mod's own module (e.g. subsdk8) as `extra` at the base its main expects; `builder/crates/repotests/tests/gamebuild_resume.rs:197-223` covers modded main+args, modded sdk, extra module, and the unmodded return. **Still missing:** the game's *own* subsdk0/subsdk1 are not lifted — player gens are main+sdk (+ mod `extra`) at `runtime/gamebuild.c:500-503`, tables are main/sdk/`extra_*` (`runtime/gamelib.h:51-61`, `GAMELIB_ABI 2` at `:32`; `runtime/dispatch.c:12` `tables[3]`), `runtime/loader.c:175-190` loads main+sdk (+`extra_name` when a mod brings one), `runtime/ui/build_page.mm:79` still says "Modules: main, sdk", and `Makefile:372-374` (`make gen`) generates only sdk+main even though `Makefile:75` wildcards `subsdk0/*.c`/`subsdk1/*.c` into `GEN_SRC`. `runtime/hle/glslc.c:1` notes subsdk0 is bound as HLE stubs today. | Phase-0 spike S5 (§12): decide how the game's subsdk0/subsdk1 enter generation/dispatch — most plausibly by generalizing the existing `extra` machinery (third table triplet, `NG` gens, loader slot) to named modules with their bases — and record their bases (only `MAIN_BASE`/`SDK_BASE` exist at `runtime/rt.h:33-34`). S6 (§12) is no longer "what does the flag mean" but "preserve `--modded-main` semantics exactly" with the resume-test codemod scenarios as parity tests. The design in §5–§6 assumes the locked target (all four modules + modded path); S5 decides the subsdk route. |
| D3 | `tools/passes.py` is part of the lifter | In this tree `tools/passes.py` is a 22-line draw-log summarizer, not a lifter pass. Actual "passes" today live inside `tools/gen.py` (boundary fixpoint, jump-table emulation, chunking, `--hot` split at `tools/gen.py:650-655`) and `tools/genopt.py` (GEN_BIG marking). `docs/architecture.md:11` naming `passes.py` as a lifter input is stale. | §5 maps today's passes to Rust crates by function, not by filename. Phase 0 confirms no other consumer of `tools/passes.py` before the final Python deletion. |
| D4 | Legacy suite = 105 `tools/test_*.py` | **Resolved on `development`:** `git ls-files tools/test_*.py` = **105**. (The earlier main-based draft counted 95 on `origin/main` `34c9c211`; `development` adds ten.) | No recount needed. The final-phase port list is generated from `git ls-files`, not hand-counted. |
| D5 | `tools/sym.py` bases | **Still true on `development`:** `tools/sym.py:10` hardcodes sdk base `0x7004000000`, but the authoritative bases are `runtime/rt.h:33-34` (`MAIN_BASE 0x7000000000`, `SDK_BASE 0x7040000000`, echoed at `runtime/gamebuild.c:503`). The sym.py sdk base disagrees with both. | The addr→unit map (§11) is emitted by the builder from the same base constants; no second hardcoded copy. Phase 0 verifies which base the extracted sdk actually uses before freezing fixtures. |
| D6 | Hook sites | **Still true on `development`:** `docs/architecture.md:15-18` and `runtime/cpu.h:37-39` describe `rt_hook()` sites from `patches.py` `HOOKS`, but `HOOKS` is still empty (`patches.py:4,9` — inside a docstring that now also documents the modded-main skipping). Only `PATCHES` (word-verified replacements, `patches.py:20-29` pattern) is populated; SKY-91 added `GROUPS`/`resolve()` (`patches.py:292-321`) around those same patch sites, and `--modded-main` help text calls them "hooks" (`tools/gen.py:672-674`). | Phase 0 confirms whether any `rt_hook` site is active for the supported versions; the MIR design (§5.3) supports hook sites either way, but parity fixtures only freeze what exists. Independently, `resolve()` skip semantics must be preserved exactly (S6) regardless of the HOOKS question. |

Also noted, not a contradiction of a lock: `generated/main/main_513.c` is **not present**
in this worktree (untracked local state on the coordinator machine). Statements about
generated-C shape in this doc rest on `tools/gen.py`/`tools/lifter.py` emit paths and
`tools/genopt.py` measurements, not on inspecting that file.

## 4. Approaches considered

### 4.1 A — Rust lifter emitting C (drop-in replacement)

Rewrite `gen.py`+`lifter.py`+`simd_c.py` in Rust, keep emitting per-instruction-label C
chunks, keep compiling with the bundled zig as today.

- Pros: smallest behavioral delta; generated C stays readable/debuggable; gamebuild.c
  chunk pipeline unchanged; parity is textual-ish.
- Cons: keeps the two biggest costs — LLVM optimizer blowup on huge C functions (the
  `GEN_BIG` problem is a property of the C shape: labels/gotos + struct memory traffic,
  `Makefile:61-64`) and C compile time per chunk. No SSA, so LLVM cannot optimize guest
  registers as values. Bundle shrinks (no Python/unicorn in the generator) but compile
  stage does not improve. This approach spends the whole migration budget to save only
  the lift stage.

### 4.2 B — Direct LLVM, big-bang cutover

Rust lifter → `.ll` for everything; delete the C path in one cutover; all modules at once.

- Pros: no mixed-format complexity; fastest path to the end state if it worked.
- Cons: unplayable until the last function lifts; parity risk concentrates into one
  unreviewable change; no fallback for unsupported instructions (today `tools/gen.py:67-69`
  traps unsupported words to `rt_udf` per instruction — a big-bang lifter must be
  *complete* before it is *testable in game*); violates locked decision 2 (gradual,
  playable at every milestone) and decision 11 (owner playtests each milestone — there
  would be no milestone to playtest until the end).

### 4.3 C — Direct LLVM, gradual migration (**chosen**, locked decision 2)

Rust lifter emits `.ll` units from the first milestone; per-function, a function with a
passing parity corpus retires its Python-C fallback; mixed `.ll`+`.c` gamelib links and
plays throughout.

- Pros: playable at every milestone (owner playtest gate stays meaningful); parity is
  proven per function/instruction-family against frozen oracle fixtures before the C
  fallback for that function is deleted; SSA MIR attacks the `GEN_BIG` blowup at its
  cause (values, not memory + labels); unit-level caching gives the incremental-rebuild
  win; Longshot's crate split (`a64/cfg/mir/sem/passes/llvm/lift/build-compile`) is a
  proven shape to reimplement from behavior (§13).
- Cons: two emitters coexist during migration (Python C + Rust LL) — mitigated by the
  per-function retirement rule (§10) and by the partition mechanism in C1 (§16): the
  Rust `skywardgen` is the single entry point and invokes the frozen Python generator
  helper with a new transitional `--exclude-functions` flag for the fallback set (the
  only planned change to `tools/gen.py` during migration; deleted in the final phase).
  Note the correction this makes to earlier wording: `tools/gen.py` has no
  include/exclude flag today (`tools/gen.py:660-675`), so the Python lifter is **not**
  literally untouched during the mixed era — exactly one transitional flag is added.
  Mixed linking must be proven per platform early (spike S2, §12); symbol/map
  bookkeeping spans two unit kinds (§11 covers both).

### 4.4 D — Full Rust runtime rewrite

Rewrite `runtime/` in Rust as well as the builder.

- Pros: one language end-to-end (Longshot's host is Rust).
- Cons: explicitly a non-goal (locked decision 3). The Skyward runtime is ~everything
  that is *not* the builder (`docs/architecture.md:26-36`: kernel, services, HLE, NVN,
  Vulkan/Metal backends) and it is C today with platforms x64+ARM64×3 OS already working.
  Longshot's reference runtime being C (`builder/rt/*.c`) shows a C runtime is not the
  bottleneck for builder performance. Rewriting the runtime would put the playable
  milestones at risk for no metric in §9.

| Criterion | A: Rust→C | B: LLVM big-bang | C: LLVM gradual ✓ | D: Full Rust |
|---|---|---|---|---|
| Full-build time | lift improves; compile unchanged | best if it lands | best, incrementally | unchanged builder cost |
| Incremental rebuild | chunk-granular (today) | unit-granular | unit-granular | unchanged |
| GEN_BIG blowup | remains | gone (if complete) | gone per retired function | remains |
| Playable every milestone | yes | **no** | yes | at risk |
| Parity risk | low | concentrated, late | per-function, early | unrelated risk added |
| Bundle size | Python gen. removed | same | same | same |
| Matches locks | no (no `.ll` from start) | no (not gradual) | **yes** | no (non-goal) |

## 5. Architecture

### 5.1 Crate layout (new `builder/` workspace; binary keeps the `skywardgen` name)

The workspace is additive: nothing in `runtime/` changes except the integration points in
§5.5. Crate boundaries mirror functions the Python pipeline already has, so parity ports
one Python module at a time:

| Crate | Replaces today | Responsibility |
|---|---|---|
| `image` | `nso.py` (`Nso` at `nso.py:11-35`, MOD0/dynamic/syms/relocs at `:40-77`) | Parse NSO0 headers, LZ4 segments, MOD0, dynsym, relocations; produce the memory image + module metadata (name, base, build ID, text/rodata/data ranges). |
| `a64` | decode half of `tools/lifter.py` (`Insn`, `Lifter.lift`, `tools/gen.py:62-71`) | AArch64 decoder: word → typed instruction enum with decoded operands. No C/LLVM knowledge. Unsupported words are a typed outcome, not a trap string. |
| `cfg` | `tools/gen.py:73-85` boundaries, `:707-756` fixpoint, `:456` scan; `analyze.py` EH-frame starts | Function-boundary discovery (EH frame, dynsym funcs, RELATIVE relocs — cf. `tools/gen.py:73-85`), branch/call target fixpoint, ADR/ADRP-ADD materialized-address discovery (`tools/gen.py:715-736`), jump-table target recovery. **Today this uses Unicorn emulation (`tools/gen.py:109-137`); the Rust cfg crate must replace that** — see spike S7 (§12). Output: per-function basic-block graph over guest addresses. |
| `sem` | semantics half of `tools/lifter.py` (incl. `decode_bit_masks` at `tools/lifter.py:49-68`), `tools/simd_c.py` classification | Instruction semantics: for each decoded instruction, the MIR operations it performs, which FP/SIMD/CRC instructions become helper calls (§5.4), and which become native MIR ops. |
| `mir` | (new — today semantics are C text) | Typed SSA MIR over guest CPU state (§5.3): values for x/sp/pc/nzcv/v registers, memory ops, calls, hooks/patches as MIR sites. Includes a verifier (SSA dominance, typedness) run in debug/test builds. |
| `passes` | today's in-`gen.py` transforms + `tools/genopt.py` policy | Semantics-preserving MIR passes: constant folding/propagation over guest register values, dead-code elimination, NZCV lazy materialization where provably safe, block layout. Also the *policy* that used to be `GEN_BIG`: unit opt-level assignment (§5.6), hot/cold split input (`tools/gen.py:650-655` today). |
| `llvm` | (new — today clang consumes C) | MIR → LLVM IR writer: one module per unit, `Cpu` struct type mirroring `runtime/cpu.h:10-24`, declarations for runtime functions and for the FP/SIMD **shim** symbols only (C3, §5.4 — there are no extern helper symbols to declare today: `runtime/simd.h:16` helpers are `static inline always_inline`), debug-location attachment (guest addr per instruction) feeding §11. `GuestFn` callees are declared without `nocapture`/`readonly`/memory-effect attributes (C4, §5.3). Textual `.ll` out; no `llvm-sys` dependency in v1 (see §5.6 note). |
| `lift` | `tools/gen.py` driver (`main()` at `tools/gen.py:658-856`) | Per-module driver **and mixed-era partition owner** (C1, §16): load image → cfg → per-function MIR → passes → units; computes the covered/fallback partition from the versioned coverage registry (a function is covered iff every instruction family it contains passes Tier 1 and its Tier 2 CFG parity passes, §10); invokes the frozen Python helper with `--exclude-functions <file>` for the fallback set during migration; emits units + dispatch tables (§5.5) + symbol map (§11); progress lines on stderr in today's format (`tools/gen.py:757-758,828,855-856`, plus the `--modded-main` skip lines at `:690-696`) so `gamebuild.c`'s log scraping still works. |
| `build-compile` | unit-manifest producer for the Makefile/dev workflow (the player-path compile loop stays in `runtime/gamebuild.c`, C2) | **Rescoped (C2): not the player-path compile owner.** Produces the unit manifest (unit list, content keys §6, opt levels) consumed by `gamebuild.c`'s existing scheduler, and may serve the dev/`make` workflow. It does not own player-path scheduling, resume, or link publication — `runtime/gamebuild.c` keeps those (§6 regression tests unchanged). |
| `build-tools` | `tools/fetch_zig.sh` + `tools/zig_slim.sh` precedent | Toolchain manifest consumption: download, SHA-256 verify, slimmed-cache layout, version selection, offline behavior (§7). |
| `skywardgen` (binary) | frozen `skywardgen` (`tools/skywardgen.spec`) | CLI-compatible drop-in (§5.5) and the single entry point in the player bundle during the mixed era (C1): generation subcommand (today's `gen.py` argv) plus `skywardgen toolchain ensure --target <triple>` for toolchain provisioning (C2, §7.3). During migration it internally invokes the frozen Python helper under a separate resource name (`skywardgen-py`, removed in the final phase). Same primary resource name the runtime already looks for (`runtime/gamebuild.c:146`). |
| `skywardextract` (binary, `extractor` crate) | `extract.py` | Same CLI (`--base/--update/--keys/--work/--flat`, `extract.py:687-694`), same output paths; crypto/zstd via Rust crates whose licenses pass §13 review. Parallel lane from phase 1 (§8). |
| `symtool` (binary or `skywardgen sym` subcommand) | `tools/sym.py` | Addr→unit/function symbolication from the §11 map; subcommand chosen in §11 (minor call M6). |

Longshot's crate names (`a64, cfg, mir, sem, passes, llvm, lift, build-compile,
build-tools` in the reference clone) are the same function split; §13 governs what, if
anything, may be copied vs reimplemented. The split itself is an idea, not copied code.

### 5.2 Pipeline

```
exefs/<module> ──► image ──► cfg ──► sem ──► mir ──► passes ──► llvm ──► <unit>.ll ──► gamebuild.c loop ──► .o ──► gamelib.so/.dll/.dylib
                      ▲            │                                    ▲                      ▲
        patches/hooks tables ──────┘                       C fallback units (Python gen.py, per-function, until retired)
        hle_symbols.txt ─────────► lift driver ──► dispatch tables + addr map (§11)
```

1. `image` parses the NSO (as `nso.py:11-35` does today) and yields text words plus
   metadata. Module bases come from one constants table shared with the runtime
   (`runtime/rt.h:33-34` values today: main `0x7000000000`, sdk `0x7040000000`); subsdk
   bases are a phase-0 spike output (S5).
2. `cfg` discovers function boundaries and basic blocks using the same sources as today
   (`tools/gen.py:73-85`, `:707-756`) minus Unicorn (S7).
3. `sem`+`mir` lower each instruction to typed SSA MIR over guest state (§5.3).
   Patches/hooks are MIR-level substitutions at guest addresses, preserving today's
   word-verification rule (`patches.py:20-29`: assert the original word before
   replacing; a mismatch fails the build, `docs/architecture.md:15-17`) **and**, for a
   modded main, today's skip semantics (`patches.py:303-321`: a site whose
   instruction a mod changed is skipped with its reason, together with the rest of its
   `GROUPS` group, and the original instruction is lifted as-is; S6, §12).
4. `passes` optimize MIR and assign each unit an opt level (§5.6).
5. `llvm` writes one `.ll` module per unit. Guest functions keep today's symbol names
   (`f_<addr>`, `tools/gen.py:34-35`) so dispatch tables and HLE binding are unchanged.
6. `gamebuild.c`'s compile loop (C2 owner, §5.5) compiles `.ll` units with the pinned
   clang from the toolchain cache and `.c` fallback units as today (manifest produced
   by the Rust `build-compile` crate for the dev/`make` workflow), then links the mixed
   object set plus the shim support object (§5.4).

### 5.3 MIR over guest CPU state

Guest state is exactly the C `Cpu` struct (`runtime/cpu.h:10-24`, offsets statically
asserted at `runtime/cpu.h:26-31` and mirrored in `tools/lifter.py:10-15`):

- `x[0..31]` at offset 0 (x30 = LR; x31 is SP-or-zero depending on instruction —
  semantics owned by `sem`, as today), `sp` @256, `pc` @264, `nzcv` @272 (flags in bits
  31..28), `tpidr`/`tpidrro` @280/288, `excl_addr`/`excl_val` @296/304, `thread` @312,
  `fpcr`/`fpsr` @320/328 (portable path only, `runtime/cpu.h:20-21`), `v[32]` @512 as
  `__uint128_t` lanes.

MIR design rules:

- **Registers are SSA values inside a function.** At function entry, MIR loads the guest
  registers it will use from the `Cpu*` argument; at every exit (ret, tail-call via
  dispatch, hook, trap) it stores back exactly the registers the ABI requires. Within
  the function, LLVM sees values, not struct fields — this is the optimization opening
  the C shape (`c->x[]` everywhere) denies it, and the structural fix for `GEN_BIG`.
- **NZCV is a value, packed identically** (`MKFLAGS` layout, `runtime/cpu.h:125-126`):
  flag-setting ops produce the packed word; conditionals consume bits. Flag helpers in
  `runtime/cpu.h:128-168` (`adds64`, `logic64`, `adcs64`…) are today C inline helpers
  the generated C calls; in MIR they become either inline MIR op sequences (preferred:
  LLVM then optimizes them) or helper calls if parity testing (§10) shows a mismatch.
  The choice per helper is data from the oracle corpus, not a guess — phase 1 starts
  with inline MIR for ops whose Python-C form is already a pure function of SSA inputs.
- **Memory is explicit.** LD/ST lower to LLVM loads/stores through `inttoptr` of the
  guest address (guest addresses *are* host addresses, `runtime/cpu.h:59-77`), with the
  same widths/alignments as `LD8..LD64`/`ST8..ST64`. Exclusives keep today's
  compare-and-swap emulation shape (`runtime/cpu.h:79-103`) as MIR intrinsics or helper
  calls (parity corpus decides; atomics are a known LLVM-lowering risk, spike S3).
- **Control flow:** direct branches/calls become LLVM branches/calls to `f_<addr>`;
  indirect calls go through the existing dispatch (`runtime/cpu.h:36`, `runtime/dispatch.c`)
  by setting `pc` and calling `rt_dispatch`, exactly as the C shape does; conditional
  branches consume NZCV bits. Basic blocks carry their guest address as debug location
  (§11).
- **Entry/exit contract unchanged:** `GuestFn` is `void (*)(Cpu*)` (`runtime/cpu.h:33`),
  plus today's function-entry profiler hook shape (`FN_ENTER`, `runtime/cpu.h:65-68`) —
  the LLVM writer emits the same predicated call so `LARECOMP_FNPROF` behavior is kept.
- **Call sync contract (v1, C4):** conservative **full sync at every call** — MIR
  materializes all live guest registers to the `Cpu` struct before every call of any
  kind (direct `f_<addr>`, indirect/dispatch via `rt_dispatch`, HLE replacements, and
  shim calls taking `Cpu*`) and reloads them after, in addition to the entry/exit sync
  above. LLVM declarations for `GuestFn` callees carry no
  `nocapture`/`readonly`/memory-effect attributes that would let LLVM hoist loads
  across calls. Optimization wins in v1 come from call-free regions between sync
  points; a custom inter-function ABI / cross-function LTO is an explicit non-goal for
  v1 unless phase-0/1 measurements — including per-function call density, added to the
  census in §8 — justify revisiting it.

### 5.4 FP/SIMD: helper calls now, vectors later (locked decision 7)

Today the split is host-dependent: on AArch64 hosts, FP/SIMD/CRC32 are emitted as guest
inline asm (bit-exact by executing on the same kind of core), elsewhere as portable C
helpers (`tools/lifter.py:3-6`; selected by `Makefile:27` Linux / `:47` Windows
`GENSIMD := --simd asm|c`; `runtime/cpu.h:199-203` includes the portable helpers only off
AArch64).

Design:

- The Rust lifter **always** lowers FP/SIMD/CRC instructions to calls through an
  additive **extern shim** (C3). There are no extern helper symbols to declare today:
  the helpers in `runtime/simd.h` are `static inline always_inline` (`runtime/simd.h:16`,
  `SI` macro) and the `VREG` macros operate directly on `c->v[n]`. So a new shim
  translation unit (`runtime/simd_ffi.c` plus matching header declarations) `#include`s
  `simd.h`/`simd_fp.h` and exposes stable extern, `noinline` symbols with exactly the
  signatures `tools/simd_c.py` emits calls to. The shim TU compiles with the pinned
  clang into a gamelib **support object** linked whenever any `.ll` unit is present
  (§5.5); LLVM declares shim symbols only. Current `.c` fallback units keep using the
  always_inline helpers unchanged — the shim is additive and existing tests must pass
  with it present. Bit-exact by construction (same helper bodies); no host-arch fork in
  the lifter, and the `--simd asm` mode retires with the Python lifter. The asm path's
  one advantage — running guest FP on a real AArch64 FPU — is a performance property,
  not a correctness one, and the helpers are already the correctness reference on x64.
- **Exact helper-call coverage is a phase-0 census output** (spike S4): every FP/SIMD
  instruction mnemonic in the supported modules must map to exactly one of
  {MIR-native, helper call, unsupported→C-fallback}. The census is generated from
  `tools/simd_c.py` classification + a decode histogram over the real modules (§8).
- Native LLVM vector lowering is explicitly deferred: only if phase-2+ profiling (§9,
  metric 5) shows helper-call overhead in hot functions does a later design revisit it,
  per-instruction, still behind the parity corpus.
- FPCR/FPSR: on the portable path these live in `Cpu` (`runtime/cpu.h:20-21,51-56`);
  MIR follows the same rule (state in `fpcr`/`fpsr` fields), so x64 and ARM64 builds of
  the same `.ll` are semantically identical.

### 5.5 Integration with `runtime/gamebuild.c` and the Makefile

No runtime rewrite; the C builder keeps its job, its cache semantics (§6) and its
progress/cancel/resume UX. **Build ownership (C2, §16): `runtime/gamebuild.c` remains
the owner of the player-path build** — tool discovery, §6 cache keys/resume/cancel,
job scheduling and memory budget, progress scraping, link publication, and the "why"
error channel. The §6 regression tests (`builder/crates/repotests/tests/gamebuild_resume.rs`,
`builder/crates/repotests/tests/native_tests.rs`) must pass unchanged; that is a locked constraint, not a
migration task. Rust owns only generation (lift driver, partition, tables, addr-map)
and toolchain provisioning via `skywardgen toolchain ensure` (§7.3). Changes are
integration-shaped:

- **Tool discovery.** `find_tools()` (`runtime/gamebuild.c:142-184`) today resolves, in
  order: `LARECOMP_GEN` env (`:144`), bundled frozen `skywardgen` (`:146`), source-checkout
  venv-python + `tools/gen.py` (`:147-148`); and `LARECOMP_CC` (`:150`), bundled zig
  (`:152`), or dev clang (`:155-164`). Target state: `LARECOMP_GEN` → bundled native
  `skywardgen` binary (same resource name, so `:146` resolves unchanged) → source
  `cargo run` fallback during migration; during the mixed era the bundle also carries
  the frozen Python helper under a separate resource name (`skywardgen-py`, C1) which
  the Rust driver invokes for the fallback set (in a source checkout it resolves as
  today's venv python + `tools/gen.py`, same flag). Before the compile stage,
  `gamebuild.c` invokes `skywardgen toolchain ensure --target <triple>` (C2); its exit
  code and stderr why-lines ride the existing error channel. `LARECOMP_CC` remains a
  dev override (§7) but the primary compiler becomes the pinned toolchain provisioned
  by that subcommand (§7.3); the zig resource (`:152`) is retired when the toolchain
  cache supersedes it (final phase, §8). Minor call M2 (§16) fixes the exact env-var
  additions.
- **CLI compatibility.** The Rust `skywardgen` accepts today's `gen.py` argv shape
  (`tools/gen.py:658-676`: positional `name nso base outdir`, `--hle`, `--chunk`,
  `--chunk-bytes`, `--big-fn`, `--noopt-fn`, `--hot`, `--hot-max-bytes`, `--limit`,
  `--modded-main` (`:672`), `--simd`) so `runtime/gamebuild.c:500-530` and
  `Makefile:372-374` invocations keep working during migration. `--modded-main` is a
  **semantic** flag, not ignored: `gamebuild.c:528` passes it only when generating a
  mod's patched main, and the lifter must reproduce `patches.resolve()`'s skip sets
  (S6, §12). `--simd` is accepted and ignored-with-warning in Rust mode (helpers are
  unconditional, §5.4) — minor call M3. New flags (`--llvm`, `--units`, `--toolchain`)
  are additive. Progress lines stay on stderr in today's formats
  (`tools/gen.py:757-758,828` and the modded-skip lines at `:690-696`) because
  `gamebuild.c` parses them for the progress bar. **Partition (C1):** the Rust driver
  is the single entry point both helpers sit behind — it computes the covered set
  from its versioned coverage registry (tier standard §10: every family Tier 1 +
  function Tier 2) and invokes the frozen Python helper for the complement set with a
  new transitional `--exclude-functions <file>` flag (the only planned `tools/gen.py`
  change during migration; today’s CLI at `tools/gen.py:660-675` has no such flag).
  The mixed-era bundle ships both helpers and M3 counts both honestly (§9); the Python
  helper resource is removed in the final phase.
- **Mixed `.ll` + `.c` linking.** `gamebuild.c`'s existing compile loop is extended to
  compile each `.ll` unit with the pinned clang from the toolchain cache — same
  scheduler, memory budget and retry-with-fewer (§6) — and each fallback `.c` chunk as
  today; the link then takes all objects **plus the FP/SIMD shim support object**
  (`runtime/simd_ffi.c` compiled with the pinned clang, C3/§5.4) as a named link input
  whenever any `.ll` unit is present. The Rust `build-compile` crate produces the unit
  manifest and serves the dev/`make` workflow only (C2, §5.1). Link shape per platform
  is otherwise as today:
  Windows implib from the app's import library (`runtime/gamebuild.c:173-181`,
  `tools/zig_slim.sh:39-63` precedent for the prebuilt link response), macOS
  `-dynamiclib -undefined dynamic_lookup` (`Makefile:118-119`), Linux shared link.
  Function symbols are `f_<addr>` in both unit kinds, so the link sees one symbol space;
  a function is in exactly one kind (fallback XOR `.ll`) — enforced by the lift driver
  and checked at link time (duplicate symbol = build error, not silent override). A
  modded main/sdk or a mod's `extra` module needs no new link shape: they are inputs to
  the same per-module generation (`runtime/gamebuild.c:500-530`) whose tables the entry
  unit aggregates (`GAMELIB_EXTRA`, `runtime/gamebuild.c:403`).
- **Dispatch tables.** Today `gen.py` emits `<name>_table.c` with
  `<name>_fn_addrs/fn_ptrs/fn_count` (`tools/gen.py:840-852`) plus `main_build_id.txt`
  (`:853-854`); the runtime entry aggregates the tables into `GameLibTables`
  (`runtime/gamelib.h:51-61`, entry symbol `skywardgame_tables` at `:64-65`). The
  struct already carries a third triplet, `extra_*` (`runtime/gamelib.h:57-60`), for a
  code mod's own module (SKY-90): `runtime/gamebuild.c:442-444,500-503` generates it as
  `extra` at the mod's base, `:403` defines `GAMELIB_EXTRA` for the entry unit when
  present, and `runtime/dispatch.c:12,118-121` keeps `tables[3]` (main, sdk, extra).
  The Rust lifter emits the same tables (as a tiny `.ll` or generated `.c` unit —
  implementation plan's choice; the *contract* is the tables). **Subsdk route (owner
  decision B, §16):** generalize this existing `extra` mechanism with named
  subsdk0/subsdk1 slots added in **Phase 2** (ABI bump then, from `GAMELIB_ABI 2` at
  `runtime/gamelib.h:32`); subsdk bases are derived by spike S5 from loader/exefs
  evidence, not supplied as constants — if S5 cannot derive them it reports back
  instead of guessing. Phase 1 scope is explicitly main+sdk+mod-extra only.
- **Makefile.** `make gen` (`Makefile:372-374`) and `GEN_SRC` (`Makefile:75`) evolve:
  the gen invocations point at the Rust binary once it covers a module; `GEN_OBJ`
  gains `.ll→.o` rules mirroring today's `.c→.o`. During migration both rules coexist.
  `GENFLAGS` semantics (`Makefile:69`) map to LLVM: `-O2` opt level, `-fwrapv` ⇒
  integer ops without `nsw`/`nuw` poisoning assumptions, `-ffp-contract=off` ⇒ no FMADD
  fusion except guest `fmadd` instructions lowered explicitly, `-fno-strict-aliasing`
  ⇒ `!alias.scope` relaxed / TBAA off for guest-memory ops (guest addresses are raw
  pointers, `runtime/cpu.h:59-77`). The exact flag mapping table is a phase-1 deliverable
  verified by parity tests, because a wrong mapping is a silent-semantics bug class.
- **macOS.** The dylib shape today (`Makefile:117-119`) is unchanged; the pinned
  toolchain must compile+link `.ll` units for both macOS archs (spike S2). Nothing about
  app signing/notarization changes in this design (out of scope, §14).

### 5.6 Opt levels, unit splitting, and `GEN_BIG` retirement

- **Units, not files-of-1500-functions.** C chunks are sized by C bytes
  (`tools/gen.py:665-667`); LLVM units are sized by the scheduler's measured compile
  budget (functions and MIR size), because LLVM compile time is the resource being
  managed. Initial sizing inherits today's chunk counts as a starting point and is
  tuned from phase-0/1 measurements (minor call M4) — the *mechanism* (per-function
  units, grouped into compile units under a size budget) is the design; exact numbers
  are implementation-plan data.
- **Big functions.** A function too large for one unit is split at guest-function
  boundaries it calls, and — for the truly huge single functions behind today's
  `GEN_BIG` (e.g. the 4 MB function in `tools/genopt.py:3-4`) — at MIR block level into
  outlined internal functions called with explicit state threading. Splitting strategy
  and its compile-time budget are spike S1 (§12) with a decision gate before scale-up.
- **Hot/cold.** The `--hot` profile split exists today (`tools/gen.py:650-655,669-670`;
  Makefile builds hot units at `GENFLAGS_HOT`, `Makefile:167-177,258`). In the Rust
  design, hot units compile at `-O2`, cold at `-O0`/`-O1` policy from measurements
  (Longshot's reference uses O2/O1/O0 hot/ir/cold levels,
  `builder/crates/build-compile/src/options.rs:373` — a behavior to evaluate, not copy).
- **`GEN_BIG` retirement criteria** (per function, all required): (a) its `.ll` unit
  compiles at `-O2` within the phase-0-derived per-unit budget on x64 **and** ARM64
  reference machines; (b) tiered parity passes (§10, owner decision A): every
  instruction family it contains passes Tier 1, Tier 2 passes for that function
  (Tier 3 additionally where applicable); (c) owner playtest of the milestone
  containing it passes (§10). Metric 5 (§9) tracks the count/size of remaining optnone
  functions as the runtime-performance proxy until it reaches zero. There is no date;
  the retirement set shrinks as spikes S1–S3 clear functions. Performance expectations
  are bounded by the v1 call-sync contract (C4, §5.3): wins come from call-free
  regions between sync points, so per-function call density (census, §8) is part of
  judging whether a function's `.ll` version actually improves its runtime code.

## 6. Cache design

Today's cache already has the right instincts, and the Rust design keeps them.
Ownership (C2, §5.5): `runtime/gamebuild.c` remains the owner of this cache, its keys,
resume/cancel and the `builder/crates/repotests/tests/gamebuild_resume.rs` / `builder/crates/repotests/tests/native_tests.rs`
regression tests — those pass unchanged through the migration:

- `runtime/gamebuild.c` works in `<game_dir>/.gamebuild` (`runtime/gamebuild.c:429`),
  keys the whole build with a spec string (`LASBUILD3` at `:451-453`: base ID + CFLAGS +
  shared-link flags + zig/target/pointer-size), and treats compiler identity by content
  hash so relocating the app does not discard objects (`:448-449`). Any spec/compiler/
  header change drops objects and forces rebuild (`:466-483`), generation is cached per
  module (`build_cache_generation`, `:510-514`), cancelled builds resume from kept files
  (`:455-464`, `:555`), and link publication is via a `.tmp` sibling swapped in
  (`:430`). These behaviors are covered by `builder/crates/repotests/tests/gamebuild_resume.rs` (synthetic
  end-to-end, including the codemod scenarios at `:197-223`) and
  `builder/crates/repotests/tests/native_tests.rs` (production cache logic) and **must keep passing
  unchanged** through the migration — they are the regression harness for §6.
- The library id identity is `GAMELIB_ID-<main build ID hex>` (`runtime/gamelib.h:25-27,36-49`);
  a library built under another id is rebuilt, not loaded. On `development` a modded
  main appends a codemods id suffix so modded and unmodded builds never share an id
  (`runtime/gamelib.h:47`, SKY-92).

Rust-era cache (additive, inside the same `.gamebuild` tree):

- **Content keys.** Every unit's key is a hash of its semantic inputs:
  (1) the guest instruction bytes of its functions (the exact words lifted — for a
  modded build, the mod's patched main/sdk words, which `gamebuild.c` already feeds in
  as generation inputs at `runtime/gamebuild.c:440-441,479,518-519`);
  (2) module name + base + build ID;
  (3) the patch/hook table version affecting those addresses (word-verification inputs,
  `patches.py:20-29`, plus the `resolve()` skip set for modded mains,
  `patches.py:303-321`);
  (4) hash of `runtime/simd_ffi.c` + `runtime/simd.h` + `runtime/simd_fp.h` (+ relevant
  `runtime/cpu.h` sections) — the shim **implementation** version, not signature only
  (C3, §5.4);
  (5) opt level + flag-mapping version (§5.5);
  (6) toolchain version (§7) and target triple;
  (7) lifter version (MIR semantics version).
  A key change in any input is a miss, never a stale hit. Keys are recorded in a
  per-unit manifest (text, inspectable) next to the object.
- **Lift cache.** MIR/`ll` emission is cached by the same key minus (5)–(6) where safe:
  changing only opt level or toolchain must not re-lift. Cache layout:
  `.gamebuild/cache/lift/<key>.ll`, `.gamebuild/cache/obj/<key>.o`, with the retained
  `.ll` files doubling as the debug artifacts of §11. Disk budget: the existing
  free-space floor check (`runtime/gamebuild.c:456-464`, `BUILD_DISK_NEED`) gains the
  measured `.ll` retention cost from phase 0; retention is capped by an LRU on
  last-used key with pinned entries for the currently linked unit set (minor call M5).
- **Resume/corruption.** Units publish atomically (write `<key>.tmp`, fsync, rename —
  the `write_if_changed` pattern at `tools/gen.py:638-647` generalized). A corrupt or
  truncated cache entry (hash mismatch on read-back, missing manifest) is a **miss**:
  the unit is rebuilt and the bad entry overwritten; corruption never poisons the build
  and never silently links. A cancelled/killed build resumes from completed units
  exactly as today (`builder/crates/repotests/tests/gamebuild_resume.rs` scenarios ported forward).
  Manifests carry their own checksum so a torn manifest is detected, not trusted.
- **Locations.** All player-side state stays under the game data folder's `.gamebuild`
  (today's convention, `runtime/gamebuild.c:429`); toolchain cache is the sibling
  `toolchains/` dir (§7). Nothing writes to the install directory (read-only on macOS
  bundles / some Windows installs) and nothing needs admin rights.

## 7. Toolchain design

### 7.1 What ships where

- **Upstream repack in Skyward CI (owner decision, C5).** Skyward CI **repacks official
  upstream per-platform clang/LLVM archives; it does not build LLVM from source.** A
  dedicated workflow (modeled on `.github/workflows/fsr-native.yml`, whose rule is "a
  published build is never replaced because the app trusts its SHA256SUMS",
  `fsr-native.yml:8,82`) packs a pinned clang+LLVM(+LLD) per release platform —
  Windows/Linux/macOS × x64/ARM64, matching the release matrix
  (`.github/workflows/release.yml`, `ci-arm64.yml`) — slims it (§7.2),
  and publishes each archive immutably on its own release with `SHA256SUMS`
  (precedent: `release-auto.yml:491` writes `SHA256SUMS` over the release artifacts;
  `ci-arm64.yml:135` does the same for the ARM64 zip set).
- **Manifest.** A `tools.lock`-style manifest lives in this repo (Longshot's
  `builder/crates/build-tools` + top-level `tools.lock` is the reference shape: one line
  per archive with version, system, SHA-256, size, destination). Bumping a tool is a
  PR editing the manifest; a published version's bytes never change. The manifest is
  the *only* source of expected hashes — the builder never trusts a server-provided hash.

### 7.2 Slimming rules (precedent: zig)

Today's zig slimming is the template (`tools/fetch_zig.sh:36-47` keeps only the host
OS's libc headers/sources; `tools/zig_slim.sh:26-37` keeps only headers the game code
provably includes, derived from a probe compile's dependency list; `:39-63` prebuilds
the link runtime once and records the exact `lld-link` line as `rt/link.rsp`; `:65-73`
verifies the slim copy builds the probe with an **empty cache** — nothing rebuilt from
source on the player's machine). The LLVM repack follows the same rules:

1. Keep: `clang`, `ld.lld`/`lld-link`, `llvm-ar` (if the link shape needs it), clang
   builtin headers, the target sysroot bits the gamelib link actually reads (derived
   from probe links, per platform), compiler-rt builtins for the target.
2. Drop: other targets' backends/runtimes, debuggers, sanitizer runtimes (matching
   today's `-fno-sanitize=undefined` reality, `Makefile:67-69`), docs, test tools.
3. Verify in CI: probe = compile one `.ll` unit + one `.c` unit + link a mixed gamelib
   stub per platform (Windows incl. implib shape), with an empty toolchain cache,
   exactly as `tools/zig_slim.sh:65-73` does. The probe is spike S2's deliverable,
   promoted to a CI gate.
4. Size budget: the phase-0 baseline records today's slim-zig size; the toolchain
   download size is metric 3 (§9) and its target is set after baseline (locked
   decision 10 — targets deferred by design).
5. **SDK-free probe + minimal sysroot (C5, spike-governed):** the S2 probe (§7.2 item 3)
   must run **SDK-free** — empty toolchain cache *and* no host SDK include/lib paths
   beyond the probe environment, modeled on `tools/zig_slim.sh:65-73` (which proves the
   slim zig builds the probe from an empty cache). The slim archive carries only the
   minimal sysroot bits derived from that probe. Redistribution/license eligibility of
   the included sysroot bits is an explicit **S2 deliverable recorded in §13** — a
   sysroot component whose license forbids redistribution is dropped and the probe
   must still pass, or S2 reports blocked for that platform.

### 7.3 Builder download / verify / cache / versioning

- **Selection.** Provisioning runs through `skywardgen toolchain ensure --target
  <triple>` (C2) backed by `build-tools`: it reads the manifest, picks the line for the
  **exact target triple**, and checks the local cache before any network use. The
  toolchain cache is keyed by exact target triple. **Host ≠ target is supported in v1
  only via the `LARECOMP_CC`/`LARECOMP_LL` developer override** (C5) — player installs
  are host = target (today they coincide except cross builds, cf.
  `runtime/gamebuild.c:194-207` `ZIG_TARGET` logic); cross provisioning for players is
  a later decision if ever needed.
- **Cache layout.** `<data root>/toolchains/llvm-<version>-<target>/` beside
  `.gamebuild/` (minor call M5: overridable by `LARECOMP_TOOLCHAIN_DIR`, accepted also
  from `LARECOMP_CC`'s directory in dev). A version directory is immutable once
  verified; updates install side-by-side and flip a pointer file, so a failed update
  leaves the working version usable. Old versions are GC'd only by the explicit
  clear-cache action (today's zig-cache handling at `runtime/gamebuild.c:485-495` is the
  precedent).
- **Verify.** Download to a temp file, check size + SHA-256 against the manifest,
  unpack to a temp dir, run the §7.2 probe smoke (version print + trivial `.ll`
  compile), then atomically rename into place. Any failure deletes the temp artifacts
  and reports the failing step; a partially-present version dir is never used.
- **Offline / failure UX.** If the cache already holds the selected version, no network
  is needed (the common case after first build). If it does not and the network fails:
  the build stops *before* lifting, with the game's existing "why" string channel
  (`runtime/gamebuild.c:414-464` style) naming the missing toolchain version, the cache
  path checked, and the manual remediation (place the archive at path X, or set
  `LARECOMP_TOOLCHAIN_DIR`). No silent fallback to a system clang in release flow
  (locked decision 6); `LARECOMP_CC` remains as an explicit developer override that
  logs a warning and keys the cache to that compiler's content hash (today's
  relocation-tolerant rule, `runtime/gamebuild.c:448-449`).
- **Versioning.** Toolchain version ≠ app version. The manifest pins exact versions;
  the cache key (§6) includes the toolchain version, so a toolchain bump rebuilds
  objects but not lifts. Minimum-cache policy: the builder requires the manifest's
  selected version; if a newer cached version exists it is used only if the manifest
  allows the range (default: exact — reproducibility first).

## 8. Phases and gates

Every phase exits only when **all five metrics** (§9) are measured and either improved
or explicitly waived by the owner for that milestone. Numeric pass thresholds do not
exist until phase 0 proposes them and the owner approves (§9); until then a gate is
"measured, recorded, no regression beyond measurement noise" plus the phase's
functional criteria below. No phase launches the game from agents (locked decision 11);
"playable" gates mean the owner playtests (§10).

### Phase 0 — Baseline, census, spikes, fixture freeze (no lifter yet)

Deliverables:

1. **Authoritative version set** resolved from code (D1) and the `docs/architecture.md`
   v1.1.0 drift corrected (docs-only change).
2. **Baseline measurement** (§9 method) on the reference machines: clean-build stage
   times (lift / compile / link), one-function incremental time, bundle+toolchain sizes,
   test-suite wall time. Machines: the coordinator's Linux x64 dev box (primary,
   recorded CPU/RAM/OS) plus the CI runners per platform (`ubuntu-24.04`,
   `ubuntu-24.04-arm`, `windows-2022`, `windows-11-arm`, `macos-15`). How, without
   launching the game: `make gen` timing per module (the generator prints its own
   elapsed time today, `tools/gen.py:757-758,856`), per-chunk compile timings from a
   scripted clean build, link timing, and `tools/test_*.py` wall times from CI logs.
   Game bytes stay on the owner's machine; only numbers (counts, sizes, seconds) are
   recorded in the repo results doc.
3. **Instruction-family census:** decode histogram over each supported module's text
   (counts by mnemonic/family, FP/SIMD share, unsupported-in-Python-lifter share —
   today those trap to `rt_udf`, `tools/gen.py:67-69`), **including per-function call
   density** (calls per function) — needed to judge the v1 call-sync contract's cost
   (C4, §5.3) and whether a custom ABI is ever justified.
4. **Function-size census:** distribution of function sizes (guest bytes and current C
   bytes), count of `GEN_BIG` functions per module, largest-function compile time at
   `-O0/-O1/-O2` (reproducing the `Makefile:61-64` data point on the record).
5. **Oracle fixture freeze** (§10): for a census-selected corpus (every instruction
   family × representative functions × size classes), freeze inputs (guest words,
   initial `Cpu` state templates, memory fixtures) and Python-lifter outputs *now*,
   while the Python lifter still exists. Corpus lives in `tools/proofs/`-style fixtures
   with a generator script; no game bytes beyond instruction words already handled the
   same way as existing proofs.
6. **Toolchain `.ll` spike (S2):** per platform, compile+link trivial `.ll`+`.c` mixed
   gamelib stubs with a locally repacked clang, incl. Windows implib and macOS
   `dynamic_lookup`. Exit: probe passes on all six platform combos or the blocking
   platform issue is characterized with a workaround decision.
7. **Subsdk/record spikes (S5/S6, D2):** (S5) how the game's own subsdk0/subsdk1 should
   enter generation — they are not generated or tabled today (only a code mod's `extra`
   module is, `runtime/gamebuild.c:442-444,500-503`); record their bases and the table
   extension route (generalize `extra_*`?). (S6) Freeze the **existing** `--modded-main`
   semantics as the written spec the Rust lifter must reproduce exactly:
   `patches.resolve()` (`patches.py:303-321`) skips patch sites whose instruction
   a mod changed, together with their `GROUPS` group (`patches.py:292-300`),
   logs each skip (`tools/gen.py:690-696`), and applies the rest; on the game's own
   main the same mismatch stops the lift. Word verification
   (`patches.py:20-29`) is thus already decided — S6 is a preservation spec plus
   fixtures, not a new decision. Output: decision/spec records the implementation plan
   consumes.
8. **Numeric targets proposed to the owner** for all five metrics, derived from (2).
   Scale-up (phase 1+) does not start until approved.

Phase-0 exit: baseline doc merged; censuses recorded; fixtures frozen and green against
the *Python* lifter (sanity: fixtures reproduce today's behavior); spikes S1–S7 each
have a written outcome (proceed / proceed-with-design / blocked-with-workaround); targets
approved.

### Phase 1 — Skeleton + first parity families + extractor lane start

- `builder/` workspace skeleton: `image`, `a64`, `cfg` (boundaries without Unicorn for
  the covered families — S7 outcome), `sem`/`mir`/`passes`/`llvm`/`lift` for integer
  ALU, moves, loads/stores, branches/calls and NZCV ops; `build-compile` (manifest
  producer, C2) + `build-tools` (`skywardgen toolchain ensure`, §7.3) behind
  `LARECOMP_GEN`/`LARECOMP_CC`. **Phase 1 scope is
  main+sdk+mod-extra only** (owner decision B); the game's subsdk0/subsdk1 slots land
  in Phase 2.
- Mixed linking proven in a real (owner-playtested) build: covered functions in `.ll`,
  everything else Python-C. First playable milestone on all release platforms.
- **Code-mod path mandatory from phase 1 (locked decision 4): port existing
  `--modded-main` semantics exactly** — `patches.resolve()` hook-skip groups and word
  checks (`patches.py:292-321`, applied at `tools/gen.py:690-696`), `gamebuild.c`
  passing the flag only for a modded main (`runtime/gamebuild.c:528`), the modded-sdk
  input switch (`:440,518`), and the mod's own `extra` module at its expected base
  (`:442-444,500-503`) — **with the existing codemod scenarios as parity tests**
  (`builder/crates/repotests/tests/gamebuild_resume.rs:197-223`: modded main+args, modded sdk, extra
  module, unmodded return). No new skip-vs-fail semantics are invented (S6).
- Extractor lane starts in parallel: `extractor` crate reproducing `skywardextract`'s CLI
  and output tree against the existing extractor tests
  (`tools/test_extract_*.py` run against both binaries during the lane).
- Parity harness (§10) green for covered families; per-function retirement begins.

### Phase 2+ — Coverage growth, passes/perf loop, GEN_BIG retirement

- Coverage expands by census order (most-frequent families first, then long tail):
  FP/SIMD helper-call families (§5.4, S4 list), atomics/exclusives (S3), system/ctx
  instructions, jump-table-heavy functions (S7 follow-ups).
- Passes/perf loop: hot/cold unit split from `build/hot_funcs.txt`-style profiles
  (today `Makefile:374`, `tools/gen.py:669-670`); per-unit opt levels; big-function
  splitting from S1; `GEN_BIG` retirement per §5.6 criteria until the optnone set is
  empty. Each milestone playtested by the owner.
- Subsdk coverage per owner decision B: named subsdk0/subsdk1 slots generalize the
  `extra` mechanism (ABI bump in this phase; bases derived by S5 — if S5 cannot derive
  them it reports back instead of guessing). Modules retire their C/stub state
  module-by-module.
- Extractor lane finishes: Rust `skywardextract` ships in releases; Python extractor
  deleted from the player path (dev-path deletion follows in the final phase).

### Final phase — Test port + Python deletion

- Port the legacy Python suite (105 files on `development`, `git ls-files
  tools/test_*.py` — D4 resolved) to Rust tests or equivalent harness checks; the
  pure-core C-header tests (today's style, cf.
  `builder/crates/repotests/tests/native_tests.rs:1-2`) port as compiled-fixture tests, not as Python.
- **Python deletion gate (all required):** (a) zero Python in the build/player path —
  `grep`/CI check over release artifacts and `gamebuild.c` resolution paths
  (`runtime/gamebuild.c:142-165` must have no venv-python branch left); (b) every
  function's parity corpus green without its C fallback; (c) extractor parity green;
  (d) owner playtest of the Python-free build; (e) `tools/gen.py`, `tools/lifter.py`,
  `tools/simd_c.py`, `patches.py`, `analyze.py`, `nso.py`,
  `tools/genopt.py`, `extract.py`, `tools/sym.py` (replaced by §11) deleted in one
  reviewed commit with the fixture corpus — frozen beforehand (§8 phase 0) — as the
  standing regression suite. Dev-only Python (release tooling outside the
  build/player path) is out of this gate's scope and named explicitly in the
  implementation plan.

## 9. Metrics, measurement, and targets

| # | Metric | Definition (exactly what is measured) | Instrument (no game launch) | Gate |
|---|---|---|---|---|
| M1 | Clean-build time per stage | Wall seconds for lift, compile, link stages of a from-empty `.gamebuild` for the supported version set, per platform-arch | `make gen` + scripted clean build with per-stage timestamps; generator's own elapsed prints (`tools/gen.py:856`) | Every milestone; target approved after phase 0 |
| M2 | Incremental rebuild (one function) | Wall seconds to change one guest function (one word) and relink the gamelib, cache warm | Scripted one-word patch to a *fixture* module in tests; real-module measurement on owner machine, numbers only recorded | Every milestone |
| M3 | Player bundle + toolchain download size | Bytes: release artifact(s) + first-use toolchain archive for the platform | CI artifact sizes (`release-auto.yml:491` SHA256SUMS listing gives sizes); slim-zig size today as baseline (`tools/fetch_zig.sh:47` prints it) | Every milestone |
| M4 | Test-suite wall time | Wall seconds for the full test suite (105 `tools/test_*.py` files on `development`) as CI runs it | CI job timings per `python3 tools/test_*.py` step (`.github/workflows/ci.yml:52-53` pattern), later the Rust harness equivalent | Every milestone |
| M5 | Runtime game-code performance | Proxy: count + total size of `GEN_BIG` optnone functions remaining; opt-level distribution of units. Ground truth: owner manual playtest feel + `LARECOMP_FNPROF` (`runtime/cpu.h:65-68`) data the owner collects | Build logs (today: `tools/gen.py:855` prints the GEN_BIG count); owner playtest report | Every milestone; zero-optnone is the terminal criterion (§5.6) |

Rules: measurements record machine (CPU, RAM, OS, storage) beside every number; CI
numbers and dev-box numbers are never averaged together. **No numeric target is invented
by this design** — phase 0 (§8) produces the targets table for owner approval before
scale-up, per locked decision 1.

## 10. Verification and roles

- **Tiered parity standard (owner decision A — the retirement gate).** Parity is proven
  in three tiers, because Tier-3 whole-function execution is impossible for most real
  functions (their callees are HLE/services with unbounded side effects):
  - **Tier 1 — instruction-family differential snippets.** Precedent:
    `test_lift.py:1-40` (one-instruction differential vs Unicorn with
    synthetic/random `Cpu` states) and `tools/proofs/` (`tools/proofs/diff_alu.c`,
    `tools/proofs/prove_alu.py:1-9` Z3 models). Fixtures are **synthetic instruction
    encodings + state vectors, committed to the repo and runnable in CI**; retail
    instruction streams stay local-only (the census records numbers only, §2 decision 3
    / §8 phase 0). Where the harness executes both sides it compares end state (`x`,
    `sp`, `nzcv`, `v`, `fpcr`/`fpsr`, touched memory) and call/dispatch traces.
    Corpus generation without Unicorn in Rust is spike S7b: fixtures are generated
    **while Python+Unicorn still exist** (phase 0), so the Rust harness never needs
    Unicorn. Symbol collision (oracle and candidate both define `f_<addr>`) is handled
    by executing them in isolated processes/link units (mechanics are plan detail).
  - **Tier 2 — per-function CFG parity.** The Rust `cfg` block graph and branch/call
    target set are **identical** to the Python lifter's output for that function —
    a static diff harness over both lifters' structure, not execution.
  - **Tier 3 — selective whole-function execution.** Only where the call closure is
    stubbable (callees stubbed/recorded, no HLE/service side effects): additional
    evidence where feasible, **never a prerequisite** for functions outside that set.
- **Retirement rule.** A function retires its C fallback when **every instruction
  family it contains passes Tier 1 AND Tier 2 passes for that function** (Tier 3
  additionally where applicable). The lift driver records the decision per function in
  the unit manifest (§6) and the versioned coverage registry (C1) so the mixed build
  is auditable.
- **Agent/owner split (locked decision 11).** Agents run: unit/parity tests, fixture
  builds, timing runs, CI-equivalent checks — headless, no game launch. The owner
  playtests each playable milestone and reports feel/crashes; crash addresses are
  symbolicated with §11. Repository rule restated: deterministic replay harnesses the
  repo already sanctions (`tools/shot.sh`, `tools/run.sh`, `capture_*_auto.sh` with
  `LARECOMP_INPUT`/`LARECOMP_HIDDEN`) are owner-run verification tools; this design does
  not add agent-driven game launching.
- **Existing suites as regression harness.** `builder/crates/repotests/tests/gamebuild_resume.rs`
  (including its codemod scenarios, `:197-223` — S6 parity tests),
  `builder/crates/repotests/tests/native_tests.rs`, `test_gen_opt.py` (GEN_BIG marking,
  `tools/genopt.py` behavior) and the extractor tests must pass against the Rust path
  at each milestone they touch; they port only in the final phase (§8).

## 11. Debug artifacts and symbolication

- **Retained `.ll`.** Every linked unit's `.ll` stays in the build cache (§6 layout) for
  the life of that gamelib build; the cache-clear action removes them with everything
  else (today's clear also removes zig caches, `runtime/gamebuild.c:485-495`).
- **Addr→unit/function map.** The lift driver emits, beside the gamelib,
  `addr-map.tsv` (v1 format, minor call M6): one sorted line per function —
  `module <tab> guest-lo <tab> guest-hi <tab> symbol(f_<addr>) <tab> unit-file <tab>
  kind(ll|c) <tab> ll-path-or-c-path`. Sorted TSV is chosen over JSON for v1 because the
  consumer is a bisect lookup and the file is diffable; format versioning is a header
  comment line.
- **Symbolication tool** replaces `tools/sym.py`: same UX (`sym.py <addr>... [--dis N]`
  today, `tools/sym.py:38-62`) via `skywardgen sym` (minor call M6), reading the map
  instead of re-parsing NSOs — which also fixes D5 (sdk base) structurally: bases and
  ranges come from the builder that emitted the code, and demangling uses the NSO symtab
  only for names, with `--dis` disassembly via the Rust `a64` decoder instead of capstone.
- **Crash flow.** The runtime log already names guest addresses (`docs/architecture.md:96-98`);
  the owner (or an agent, from logs alone) runs the sym tool against the retained map.
  The map ships nowhere — it is player-local build state, like the `.ll` files.

## 12. Risks and unknowns as spikes with decision gates

| # | Spike / risk | Question | Gate (owner-visible decision before scale-up) |
|---|---|---|---|
| S1 | LLVM optimizer blowup on huge functions | The C-shape blowup (`Makefile:61-64`) — does SSA MIR actually fix it, and what's the unit-splitting budget for the largest functions? | Phase 1 must compile the census's largest functions at `-O2` within the approved budget, or adopt outlined-block splitting (§5.6) with measured overhead. No coverage scale-up on hope. |
| S2 | `.ll`→object→link per platform (+ SDK-free sysroot, C5) | Does the repacked pinned clang compile+link mixed `.ll`/`.c` gamelibs on all six combos (Windows implib, macOS `dynamic_lookup`, ARM64×3) **SDK-free** (empty toolchain cache, no host SDK paths — §7.2 item 5), and may the minimal sysroot bits the probe needs be redistributed? | Phase-0/1 exit gate: SDK-free probe green per platform (§7.2 items 3+5) **and** sysroot redistribution eligibility recorded in §13; blocked platform gets a named workaround or a delayed milestone for that platform only. |
| S3 | Atomics/exclusives in LLVM | LDAXR/STXR-family emulation (`runtime/cpu.h:79-103`) as intrinsics vs helper calls — lowering correctness/perf on x64+ARM64. | Parity corpus must include exclusive-monitor cases before those families retire their C fallback. |
| S4 | Exact FP/SIMD helper coverage | Complete mnemonic→{native, helper, fallback} census (§5.4). | Census table reviewed in phase 0; any "fallback" entry is a tracked coverage item, not a silent trap. |
| S5 | Subsdk bases (D2; route decided by owner B) | **Route is decided:** generalize the `extra` mechanism (third table triplet `runtime/gamelib.h:57-60`, `tables[3]` at `runtime/dispatch.c:12`, loader `extra` slot at `runtime/loader.c:175-190`) with named subsdk0/subsdk1 slots in Phase 2. Open only: the subsdk **bases** — none exist in `runtime/rt.h:33-34` (main/sdk only) — to be derived from loader/exefs evidence. | Phase-2 entry gate: bases recorded from evidence, or S5 reports back that it cannot derive them (no guessing, no owner-supplied constants). |
| S6 | Preserve `--modded-main` semantics exactly (D2) | Semantics already exist and are the spec: `patches.resolve()` (`patches.py:303-321`) skips patch sites whose instruction a mod changed, together with their `GROUPS` group (`:292-300`), logs the skips (`tools/gen.py:690-696`); unmodded mismatch stops the lift; `gamebuild.c:528` passes the flag only for modded main, `:440,518` switch the sdk path. | Phase-1 gate: Rust lifter reproduces the skip sets on frozen fixtures, and the codemod scenarios in `builder/crates/repotests/tests/gamebuild_resume.rs:197-223` pass against the Rust path, before modded builds count as covered. Any deviation is a parity failure, not a design choice. |
| S7 | CFG discovery without Unicorn | Jump tables today need Unicorn emulation (`tools/gen.py:109-137`) plus capstone in the frozen bundle (`tools/skywardgen.spec:24`). Can static analysis (table-shape recognition, `tools/gen.py:89-107` heuristics + fixpoint) recover the same targets? | Phase 1 exit: boundary set identical to Python's on the census corpus, or differences enumerated with per-function C-fallback retention. S7b: oracle corpus generation is frozen in phase 0 (§10) so Rust never needs Unicorn. |
| S8 | Toolchain size/download failure | Slimmed clang+LLD per platform large enough to hurt M3, or first-use download fails on player networks (§7.3 UX). | Phase-0 baseline includes a repack size measurement; target set with M3. Offline UX is a phase-1 acceptance test (simulated offline run). |
| S9 | Cache poisoning (§6) | Torn/corrupt manifests or `.ll` files linking silently. | Hash-verified read-back is a phase-1 test (corrupt-entry injection, modeled on `builder/crates/repotests/tests/gamebuild_resume.rs` scenarios). |

## 13. License register

Skyward is MIT. Longshot is GPL-3.0. Default: **reimplement from ideas, docs, and
observed behavior**; copy only with the owner's explicit acceptance of GPL obligations
for that component, a provenance header in the copied file, preserved GPL notices in
distribution, and an entry below (locked decision 12). Precedent in this repo: Longshot
snippets already present carry per-file written permission from the copyright holder
(e.g. the frame-interpolation port credited in `runtime/nvn/vulkan/frameinterp.h` —
see the gap-analysis note in the reference material); any new copy follows the same
pattern: permission or GPL acceptance, recorded. **No candidate below is pre-approved.**

Register template (one row per candidate, filled before any copy):

| Field | Meaning |
|---|---|
| Candidate | Component + upstream path/commit |
| Upstream license | e.g. GPL-3.0 |
| Decision | reimplement / copy-with-GPL / copy-with-permission / reject |
| Provenance | header text + notices to preserve |
| Surface | files/functions touched; segregation notes |

Initial candidates to evaluate (recommendation: reimplement all; copy none by default):

| Candidate (Longshot reference) | What it does | Reimplement-vs-copy recommendation |
|---|---|---|
| `builder/crates/a64` (decoder) | AArch64 decode | **Reimplement** from the ARM ARM + `tools/lifter.py` decode behavior; decoder tables are the highest-risk copy surface. |
| `builder/crates/cfg` | Boundary/CFG discovery | **Reimplement**; semantics already specified by `tools/gen.py:73-85,707-756` behavior. |
| `builder/crates/mir` (+ verify) | Typed SSA MIR | **Reimplement**; this repo's `Cpu` contract (§5.3) differs from Longshot's runtime anyway. |
| `builder/crates/sem`, `builder/crates/passes` | Semantics + passes | **Reimplement** per-instruction from `tools/lifter.py`/`tools/simd_c.py` behavior + parity corpus. |
| `builder/crates/llvm` (IR writer) | MIR→LLVM IR | **Reimplement**; writer is mostly mechanical given the MIR. |
| `builder/crates/build-compile` | Unit manifest producer + dev/`make` compile workflow; hot/cold levels (`plan.rs:33-37`, `options.rs:373`) as behavior reference | **Reimplement** the manifest/hot-cold *policy* only (C2): the player-path scheduler stays `gamebuild.c` (§6), so no schedule/cache code is copied. |
| `builder/crates/build-tools` + `tools.lock` | Pinned toolchain download/verify/cache | **Reimplement** the mechanism (§7.3); the manifest *format* is an idea, and its license obligations are nil if no code/text is copied. |
| Longshot docs (`builder/README.md`, crate docs) | Behavior descriptions | **Read freely** as behavioral spec; quote only short factual references (as this doc does). |
| Third-party Rust crates for extractor (crypto, zstd, lz4) | `extract.py` equivalents (`skywardextract.spec:15`) | Each crate license-checked at adoption (MIT/Apache/BSD preferred); recorded here before use. |
| clang/LLVM toolchain itself | Compiler | Apache-2.0 with LLVM Exception (same terms noted for zig's bundled clang/lld at `tools/fetch_zig.sh:2-3`); notices shipped with the repack (§7.2). |
| Minimal sysroot bits in the slim toolchain archive (C5/S2) | Target headers/libs the SDK-free probe proves necessary (§7.2 item 5) | **Unevaluated — S2 deliverable:** per-component redistribution eligibility recorded here before any sysroot bit ships; ineligible bits are dropped (probe must still pass) or S2 reports that platform blocked. No sysroot bit is pre-approved. |

Adopted crates (extractor lane; one row per crate at adoption):

| Candidate | Upstream license | Decision | Provenance | Surface |
|---|---|---|---|---|
| `sha2 0.10` (RustCrypto; 0.10.9 in `builder/Cargo.lock`, already used by `build-tools`/`build-compile`) | MIT OR Apache-2.0 | adopt (reuse, not new) | n/a — library use only, no copied code | `builder/crates/extractor`: streaming SHA-256 for the RomFS/ExeFS digests that `extract.py` computes with `hashlib` |
| `aes 0.8` (RustCrypto; 0.8.4 in `builder/Cargo.lock`) | MIT OR Apache-2.0 | adopt | n/a — library use only, no copied code; block traits via the `aes::cipher` re-export (no separate `cipher` dep needed) | `builder/crates/extractor`: AES block primitive for the manual ECB key derivation and AES-CTR section reads `extract.py` computes with `cryptography` |
| `xts` (RustCrypto XTS; no `0.2` exists on crates.io — the name carries only a 0.0.0 placeholder, verified against the registry at adoption) | MIT OR Apache-2.0 (placeholder crate) | not adopted as a crate — XTS sector glue reimplemented in-crate over `aes` (deviation from the plan's crate table, recorded here) | n/a — library use only, no copied code | `builder/crates/extractor`: AES-XTS decrypt of the six 512-byte NCA header sectors only (tweak `i` big-endian), pinned by known-answer vectors generated from Python `cryptography` (tweaks 0 and 5) |
| `zstd 0.13` (resolved `zstd 0.13.6` + `zstd-safe 7.4.2` + `zstd-sys 2.2.0+zstd.1.6.0`, in `builder/Cargo.lock`; `default-features = false`, no optional features enabled — `stream::Decoder`/`encode_all` are unconditional in 0.13.6) | `zstd`/`zstd-safe`: BSD-3-Clause; `zstd-sys`: BSD-3-Clause AND BSD-2-Clause, incl. bundled libzstd under BSD-2-Clause (Meta `zstd/LICENSE` adopted terms; plan table's "crate MIT" corrected against the resolved crates' metadata) | adopt (decode-only in production; `encode_all` test code only) | n/a — library use only, no copied code | `builder/crates/extractor`: NUP codec-1 (zstd) streaming decompression for `nup_reader.py` (reference libzstd decoder, same frame-acceptance class as Python `zstandard`/stdlib), 1 MiB pieces with the pending-piece SHA check |

Segregation: copied components (if any are ever approved) live in their own crates with
no Skyward-original code interleaved, so the GPL surface stays separable and removable.

## 14. Explicitly out of scope / left to the implementation plan

This design deliberately does **not** decide (the implementation plan — written after
owner approval of this doc, per the brief — owns these):

- Exact pass list and ordering in `passes` (beyond §5.3–§5.6 rules), unit-size budgets
  (M4), and retained-`.ll` retention caps (M5) — all set from phase-0/1 measurements.
- Exact CI workflow layout for the toolchain repack (§7.1 mechanism is decided; job
  names/triggers are plan detail).
- Extractor internals beyond CLI/output compatibility (crate choices pass §13).
- Exact new env-var names beyond those listed as minor calls (§16), and whether
  `skywardgen sym` is a subcommand or a sibling binary (M6).
- App signing/notarization, store/launcher integration, and any runtime feature work.
- Whether `GEN_BIG` the C macro is deleted or repurposed during the mixed era (the
  retirement *criteria* are §5.6; the mechanism follows S1).

Also out of scope permanently here: shipping game code or assets in any form (§2.3);
agent-driven game launching (§10); a C emitter as the Rust lifter's output (§4.1 rejected
as the *end state*, though Python C remains the per-function fallback during migration).

## 15. Open questions for the owner (surfaced, not silently decided)

Resolved by coordinator call (owner may veto at final approval; see §16):

1. **Measurement machine of record (was Q1): coordinator call — the dev box is primary
   for M1/M2, CI numbers advisory**, per the §9 machine-recording rules (numbers are
   never averaged across machines).
2. **Toolchain cache location (was Q3): answered by M5 as a coordinator call** —
   data-root `toolchains/` (§7.3), overridable via `LARECOMP_TOOLCHAIN_DIR`.

Decided by owner (recorded in §16, no longer open):

3. ~~Subsdk route / `--modded-main` semantics (was Q2)~~ — decided: B (generalize
   `extra`, Phase 2) and S6 preserve-exactly (§12).

Still open (the one future owner decision):

4. **Numeric targets after phase 0 (§9)** — proposed from the measured baseline for
   owner approval before scale-up. This is the remaining approval gate; everything
   above it in this section is settled.

## 16. Minor calls made where the brief was silent

Recorded here and in the worker report, per the brief:

- **M1 — Binary names kept.** Rust binaries keep the frozen-helper names `skywardgen` and
  `skywardextract`, so `runtime/gamebuild.c:146` resource resolution and current packaging
  (`tools/skywardgen.spec:43-48`, `skywardextract.spec:27-32`) work unchanged.
- **M2 — New env vars.** `LARECOMP_TOOLCHAIN_DIR` (toolchain cache override, §7.3) and
  `LARECOMP_LL` (path to a specific pinned-clang for dev, mirroring `LARECOMP_CC` at
  `runtime/gamebuild.c:150`) are proposed as additive; `LARECOMP_GEN`/`LARECOMP_CC`
  semantics unchanged.
- **M3 — `--simd` accepted-and-ignored** in Rust mode with a stderr warning (§5.4/§5.5),
  preserving CLI compatibility instead of failing old invocations.
- **M4 — Unit sizing starts from today's chunk shape** (1,500 functions / 1.5 MB C,
  `tools/gen.py:665-666`) as the initial `.ll` grouping, then is tuned from S1
  measurements; the mechanism, not the numbers, is the design (§5.6).
- **M5 — Cache locations.** Toolchains under `<data root>/toolchains/`, lift/obj cache
  under `.gamebuild/cache/` (§6–§7); LRU retention with the linked set pinned.
- **M6 — Symbol map format/tool.** TSV v1 (`addr-map.tsv`, §11) consumed by a
  `skywardgen sym` subcommand (not a new binary), UX-compatible with `tools/sym.py`.
- **M7 — Textual `.ll` is the compile input** (not bitcode), because retained `.ll` is a
  locked debug artifact (§2.8) and textual diffing aids parity debugging; bitcode, if
  ever adopted, is a cache-internal derivative keyed identically (§6).
- **M8 — macOS arch handling** is treated as two toolchain targets (x64, ARM64) matching
  the release matrix, with the universal-vs-separate question left to spike S2's probe
  results.

### Builder-check resolutions (verified against development)

A builder-check subagent returned 7 questions; the coordinator verified them against
`development` and sorted them, and the owner answered the two owner-owned ones on
2026-12-11. The resolutions below are already folded into §§4–15 above; this subsection
is the record. C1–C5 are coordinator calls — the owner may veto any of them at final
doc approval.

**Already answered (owner):**

- **Toolchain origin:** repack official upstream per-platform archives in Skyward CI;
  **no LLVM source build** (C5/§7.1).
- **Subsdk additive-ABI timing:** **Phase 2** (§8); Phase 1 scope is
  **main+sdk+mod-extra only**.

**Coordinator calls:**

- **C1 — Mixed partition mechanism.** Fixes the contradiction that §4.3 claimed the
  Python lifter stays untouched while `tools/gen.py` has no exclude/include flag
  (`tools/gen.py:660-675`). Resolution: the Rust `skywardgen` is the single entry point
  in the player bundle during the mixed era. Its lift driver computes the partition
  per module from a versioned coverage registry it owns (covered = every family Tier 1
  + Tier 2 pass, decision A below; fallback = complement) and invokes the frozen
  Python helper under a separate resource name (`skywardgen-py`) with a new
  transitional `--exclude-functions <file>` flag — the only planned `tools/gen.py`
  change during migration, deleted in the final phase (§4.3 corrected, §5.1/§5.5). The
  mixed-era bundle ships both helpers; M3 (§9) counts both honestly. In a source
  checkout the Rust driver resolves the Python helper as today's venv python +
  `tools/gen.py` (same flag).
- **C2 — Build ownership.** `runtime/gamebuild.c` remains the owner of the player-path
  build: tool discovery, §6 cache keys/resume/cancel, job scheduling and memory
  budget, progress scraping, link publication, the "why" channel. The §6 regression
  tests must pass **unchanged** — a locked constraint, not a migration task. Rust owns
  only (a) generation (lift driver, partition, tables, addr-map) and (b) toolchain
  provisioning via `skywardgen toolchain ensure --target <triple>`, invoked by
  `gamebuild.c` before the compile stage. The compile loop is extended to compile
  `.ll` units with the pinned clang from the toolchain cache (same scheduler/budget/
  retry). The Rust `build-compile` crate is rescoped to the unit manifest + dev/`make`
  workflow — **not** the player-path compile owner (§5.1/§5.5/§6).
- **C3 — FP/SIMD helper provisioning.** Verified: `runtime/simd.h:16` helpers are
  `static inline always_inline`, `VREG` macros operate directly on `c->v[n]`; there
  are **no extern symbols to declare**. Resolution: an additive extern shim TU
  (`runtime/simd_ffi.c` + matching header declarations) including `simd.h`/`simd_fp.h`,
  exposing stable extern `noinline` symbols with exactly the signatures
  `tools/simd_c.py` emits. It compiles with the pinned clang into a gamelib support
  object linked whenever any `.ll` unit is present; LLVM declares shim symbols only.
  `.c` fallback units keep using the always_inline helpers unchanged (shim additive;
  existing tests pass with it present). §6 key (4) becomes the hash of `simd_ffi.c` +
  `simd.h` + `simd_fp.h` (+ relevant `cpu.h` sections) — implementation version, not
  signature only (§5.1/§5.4/§5.5/§6).
- **C4 — `Cpu` state sync at calls.** Verified `GuestFn` is `void (*)(Cpu*)`
  (`runtime/cpu.h:33`). v1 resolution: conservative **full sync** — MIR materializes
  all live guest registers to the `Cpu` struct before every call of any kind (direct,
  indirect/dispatch, HLE, shim calls taking `Cpu*`) and reloads after; `GuestFn`
  declarations carry no `nocapture`/`readonly`/memory-effect attributes. v1 wins come
  from call-free regions between sync points; aggressive custom-ABI/LTO across lifted
  functions is an explicit non-goal for v1 unless phase-0/1 measurements (per-function
  call density added to the §8 census) justify revisiting. §1/§5.6 tempered to match.
- **C5 — Toolchain sysroot/cross (spike-governed defaults).** Origin wording §7.1:
  "CI repacks official upstream per-platform archives; Skyward CI does not build LLVM
  from source" (owner decision). §7.2: the S2 probe must run SDK-free (empty toolchain
  cache and no host SDK paths, modeled on `tools/zig_slim.sh:65-73`); the slim archive
  carries the minimal sysroot bits derived from that probe; redistribution/license
  eligibility is an S2 deliverable recorded in §13. §7.3: toolchain cache keyed by
  exact target triple; host ≠ target in v1 only via the `LARECOMP_CC`/`LARECOMP_LL`
  developer override (player installs are host = target).

**Owner decisions:**

- **A — Tiered parity standard** (§10 rewritten, §5.6 criterion (b) references it):
  Tier 1 instruction-family differential snippets (precedent `test_lift.py:1-40`;
  synthetic encodings + state vectors committed and CI-runnable; retail streams
  local-only); Tier 2 per-function CFG parity (block graph + branch/call targets
  identical to the Python lifter, static diff); Tier 3 selective whole-function
  execution only where the call closure is stubbable (never a prerequisite elsewhere).
  Retirement: every family Tier 1 + Tier 2 for the function (+ Tier 3 where
  applicable). Oracle/candidate symbol collision handled by isolated processes/link
  units in the harness (plan detail).
- **B — Subsdk route = generalize the `extra` mechanism** (§5.5/§8/S5/§15): precedent
  `GAMELIB_ABI 2` (`runtime/gamelib.h:32`), `extra_addrs/extra_fns/extra_count`
  (`:58-60`), `tables[3]` (`runtime/dispatch.c:12,120-121`), loader extra slot
  (`runtime/loader.c:175-190`); named subsdk0/subsdk1 slots added in Phase 2 (ABI bump
  then); bases derived by spike S5 from loader/exefs evidence — if S5 cannot derive
  them it reports back instead of guessing. Phase 1 scope is explicitly
  main+sdk+mod-extra.

## 17. Evidence index (primary citations used above)

- Pipeline today (all re-verified on `development` `e55b9772`):
  `tools/gen.py:17-22,73-85,109-137,456,517,658-676,707-756,794-856`;
  `tools/lifter.py:1-15,49-68`; `tools/genopt.py:3-17`; `nso.py:11-77`;
  `patches.py:4-29`; `extract.py:687-694`.
- Code mods on `development` (SKY-90/91/92; commits `afdebaad`, `e45ce4fb`, `9a20d904`):
  `tools/gen.py:672-674` (`--modded-main` flag), `:690-696` (resolve applied, skips
  logged); `patches.py:292-321` (`GROUPS` + `resolve()`, def at `:302`);
  `runtime/gamebuild.c:440-444` (modded sdk path, `extra` module), `:500-503`
  (`gens[3]`/bases), `:528` (`--modded-main` passed), `:403` (`GAMELIB_EXTRA`);
  `runtime/gamelib.h:32` (`GAMELIB_ABI 2`), `:51-61` (main/sdk/`extra_*` tables);
  `runtime/dispatch.c:12,118-121` (`tables[3]`); `runtime/loader.c:175-190` (extra slot);
  `builder/crates/repotests/tests/gamebuild_resume.rs:197-223` (codemod scenarios).
- Build pain: `Makefile:27,47` (GENSIMD), `Makefile:61-69` (GEN_BIG/-O2 data),
  `Makefile:75` (GEN_SRC incl. subsdk wildcards), `Makefile:167-177,258` (hot units),
  `Makefile:372-374` (gen invocations).
- Player build: `runtime/gamebuild.c:142-184` (find_tools, env overrides, implib),
  `:194-207` (targets), `:373-409` (flags/compile), `:429-470` (work dir, spec string,
  cache/resume), `:485-495` (zig caches), `:500-530` (gens + modded flag),
  `:537-546` (job/memory budget);
  `runtime/gamelib.h:13-32,36-65`; `runtime/dispatch.c:1,11-12`; `runtime/loader.c:175-190`;
  `runtime/cpu.h:5,10-33,59-103,125-168,199-203`; `runtime/rt.h:33-34`.
- Versions/docs drift: `runtime/game_addresses/versions.h:7-13`; `README.md:3,12-15,208`;
  `docs/architecture.md:9-21,96-98`; `tools/sym.py:10,26,38-62`.
- Test count: `git ls-files tools/test_*.py` on `development` = 105 (95 on `origin/main`).
- Frozen helpers & pinned tools: `tools/skywardgen.spec:1-3,21-48`;
  `skywardextract.spec:1-5,12-32`; `tools/fetch_zig.sh:2-3,8-10,17-47`;
  `tools/zig_slim.sh:2-9,26-73`; `.github/workflows/release-auto.yml:491`;
  `.github/workflows/fsr-native.yml:8,82`; `.github/workflows/ci.yml:52-53`.
- Tests/proofs: `builder/crates/repotests/tests/gamebuild_resume.rs:1-6,81-82`; `builder/crates/repotests/tests/native_tests.rs:1-2`;
  `tools/proofs/run.sh:1-8`; `tools/proofs/prove_alu.py:1-9`.
- Builder-check resolutions (§16, verified against `development`): `runtime/simd.h:16`
  (always_inline `SI` helpers; `VREG` macros on `c->v[n]` — no extern symbols);
  `runtime/cpu.h:33` (`GuestFn` is `void (*)(Cpu*)`); `runtime/gamelib.h:32`
  (`GAMELIB_ABI 2`), `:58-60` (`extra_addrs/extra_fns/extra_count`);
  `runtime/dispatch.c:12,120-121` (`tables[3]`, extra slot); `runtime/loader.c:175-190`
  (loader extra slot); `test_lift.py:1-40` (Tier-1 differential precedent);
  `tools/gen.py:660-675` (current CLI — no exclude/include flag exists).
- Longshot reference (behavior only, §13): clone `builder/crates/{a64,cfg,mir,sem,passes,llvm,lift,build-compile,build-tools}`,
  `builder/crates/build-compile/src/plan.rs:33-37,290`,
  `builder/crates/build-compile/src/options.rs:373`, top-level `tools.lock`,
  `builder/rt/*.c` (C runtime), and
  a local gap analysis (not in the repo)
  (selective-port-with-permission precedent).
