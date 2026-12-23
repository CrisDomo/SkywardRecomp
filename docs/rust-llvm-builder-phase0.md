# Rust LLVM builder — phase 0 record

Phase 0 of `docs/rust-llvm-builder-design.md` (base `development` e55b9772), executed
2026-12-11 in the `rust-llvm-design` worktree. Plan:
`docs/superpowers/plans/2026-12-11-rust-llvm-builder-phase0.md` (gitignored, on disk).

Machine of record for the numbers below: Linux x86_64 (CachyOS, kernel 6.18.66),
16 CPUs, 31 GB RAM, clang 23.1.5 (ccache shim), Python 3.14.10. This worktree has **no**
`extracted/exefs/` and **no** `generated/` tree, so every measurement that needs the
player's game files is recorded as NOT MEASURED with the exact owner-run command.
No game was launched; no full build was run.

## Baseline

| Metric (design §9) | Value | How measured |
|---|---|---|
| M1 clean-build time per stage | NOT MEASURED — needs owner's generated tree. Command: `python3 tools/phase0/measure.py --out baseline.json -- make gen` then a scripted clean compile/link with the same harness per stage | Harness ready + tested on fixture generators (`tools/test_phase0_measure.py`, incl. partial-failure case) |
| M2 one-function incremental | NOT MEASURED — needs owner's build. Command: same harness around a one-word change to a copy of the extracted module | Harness ready (Task 2) |
| M3 bundle + toolchain download size | NOT MEASURED — release artifact sizes come from CI (`release-auto.yml` SHA256SUMS listing); slimmed-clang repack size needs the S2 repack (phase 1) | `tools/fetch_zig.sh:47` prints today's slim-zig size as the baseline reference |
| M4 test-suite wall time | NOT MEASURED here — read from CI job timings (105 files on `development`, `git ls-files tools/test_*.py`) | Per-step `python3 tools/test_*.py` in `.github/workflows/ci.yml` |
| M5 runtime perf proxy (GEN_BIG count) | NOT MEASURED — printed by the generator on the owner's machine: `gen.py` line `<name>: N of M functions over ... stay -O0 (GEN_BIG)` (parseable by `tools/phase0/measure.py`) | Harness parses it (Task 2 test) |

Synthetic census sanity (this host, `--words` over 7 hand-picked words):
7/7 classified `op`, 1 FP helper call (fadd), 0 unsupported — the classifier path works.

## Spike outcomes

- **S1 (optimizer blowup / splitting): synthetic only, gate NOT cleared.**
  `tools/phase0/bigfn_probe.py` on this host (200 / 2000 diamond blocks):
  -O0 0.12s/0.81s, -O1 0.29s/2.43s, -O2 0.39s/3.97s — superlinear growth is visible even
  synthetically, but these numbers are **not representative** of real `GEN_BIG`
  functions (labelled `representative: false` in the tool output). Gate remains:
  compile the census's largest real functions at -O2 within budget, or adopt
  outlined-block splitting (design §5.6), measured on the owner's generated tree.
- **S2 (.ll→object→link): host scope green.** `tools/phase0/probe_ll.py` compiled a
  trivial `.ll` unit + calling `.c` unit and linked `libprobe.so` with clang 23.1.5 on
  Linux x64. Windows implib and macOS `dynamic_lookup` shapes are **not** probed by
  this run (the probe output says so); they need CI-runner probes per platform.
- **S3 (atomics/exclusives): open.** No probe yet; phase 1 must include
  exclusive-monitor cases in the parity corpus before those families retire C fallback.
- **S4 (FP/SIMD helper coverage): census tooling ready, real census NOT MEASURED.**
  Owner run: `python3 tools/phase0/census.py extracted/exefs/main` (and sdk), which
  classifies with `Lifter(simd='c')` and counts helper-call instructions.
- **S5 (subsdk modules): decision record.** The game's own subsdk0/subsdk1 are not
  generated or tabled today: player gens are main+sdk (+ a code mod's `extra` module),
  tables are main/sdk/`extra_*` (`runtime/gamelib.h`, `GAMELIB_ABI 2`), dispatch is
  `tables[3]`, and only `MAIN_BASE`/`SDK_BASE` exist (`runtime/rt.h:33-34`). Proposed
  route for the implementation plan: generalize the `extra` machinery (named gens +
  table triplets + loader slots) to subsdk0/subsdk1 once their bases are confirmed by
  the owner-run census. Recorded here; no code change in phase 0.
- **S6 (--modded-main): preserve-spec frozen.** Semantics to reproduce exactly are
  already in-tree: `patches.resolve()` (`patches.py:302-321`, skip changed sites
  with their `GROUPS` group, log skips at `tools/gen.py:690-696`, unmodded mismatch
  stops the lift), flag passed only for modded main (`runtime/gamebuild.c:528`),
  modded-sdk input switch (`:440,518`), `extra` module (`:442-444,500-503`). Parity
  tests: the codemod scenarios in `builder/crates/repotests/tests/gamebuild_resume.rs:197-223` must pass
  against the Rust path in phase 1 before modded builds count as covered.
- **S7 (CFG without Unicorn): open.** Census tooling avoids capstone/unicorn (uses
  `lifter.py` directly), but boundary-set equivalence with the Python lifter's
  Unicorn-assisted discovery still has to be proven in phase 1 on real modules.

## Fixture freeze

`tools/phase0/fixtures/alu-ldst.json` — 7 synthetic cases (movz, add, adds, sub-imm,
ldr, str, fadd), expectations frozen by running the Python lifter's C oracle on this
host, regenerated deterministically (`tools/phase0/freeze_fixtures.py`), verified by
`tools/phase0/run_fixtures.py` (7 PASS) and `tools/test_phase0_fixtures.py`. Memory
cases canonicalize the harness buffer address register to 0 (ASLR is not guest
semantics). This satisfies the freeze-before-deletion requirement for the covered
families (design §8.5/§10); real-module corpora extend it in phase 1.

## Open owner-run items (phase-0 exit blockers for targets)

1. Baseline numbers (M1/M2/M5) on the owner's machine with the real generated tree —
   commands in the Baseline table above.
2. Real-module census (M3-input, S4): `python3 tools/phase0/census.py <extracted/exefs/main|sdk>`.
3. Subsdk bases + S5 confirmation (above).
4. Numeric targets for M1–M5 proposed from (1)–(2) for owner approval before phase 1
   scale-up (design §9; deliberately not invented here).

## D1 fix

`docs/architecture.md` claimed v1.1.0 support; `runtime/game_addresses/versions.h`
supports only v1.0.0 and v1.0.1. Corrected in this change (docs-only).
