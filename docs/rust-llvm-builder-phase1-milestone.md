# Rust LLVM builder — Phase 1 milestone exit report

Status: **prepared, NOT exited.** The code-side work (Tasks 1–11 on branch
`Ramasanjaya22/rust-llvm-design`, code HEAD at preparation `30f564fc`) is complete
and locally verified (see "Local verification evidence" below). The remaining exit
steps are owner actions by design — pushing the branch, running the toolchain
repack workflow, committing the resulting `builder/tools.lock` lines, and the
manual playtest — so every such line below is marked **NOT RUN — owner action
required**, never a fabricated green. This milestone exits only when all of those
items are done and recorded here.

Date prepared: 2026-12-11. Spec: `docs/rust-llvm-builder-design.md`. Plan ledger:
`.superpowers/sdd/2026-12-11-rust-llvm-builder-phase1/progress.md` (local,
gitignored; summarized in "Known debt" below).

## Honest scope of this milestone

- The seed coverage registry (`builder/coverage.tsv`) has **no tier2 function
  lines** (8 `family … tier1 pass/fail` lines, one of them `Other … fail`). A
  function lifts to `.ll` only when every family it contains passes Tier 1 **and**
  its per-function Tier 2 line passes, so **on real modules the Rust lifter
  currently lifts 0 functions**. `main` is additionally all-fallback until
  MIR-level patch substitution lands (Task 7 ruling: substituting the vanilla
  PATCHES table into Rust-lifted `main` functions would silently drop patch
  semantics; Python reproduces the word asserts and `resolve()` skip semantics
  exactly).
- The mixed `.ll` + `.c` path is therefore proven on **synthetic/fixture
  modules** (`builder/crates/repotests/tests/gamebuild_ll.rs`: fixture NSOs, fixture coverage
  registry covering two sdk functions, real `runtime/gamebuild.c` scheduling and
  linking) and will be proven in CI once the owner runs it. It is **not** yet
  proven by lifting real game functions.
- The owner playtest below therefore validates the new driver/`gamebuild.c`
  integration on the **all-fallback path**, plus whatever sdk/extra coverage
  exists once tier2 lines are seeded — exactly that, no more. Per-function
  retirement of real functions begins in Phase 2 (coverage growth), per spec §8.
- `builder/tools.lock` is **header-only** (0 entries) until the first green
  toolchain repack. The follow-up commit adding the six printed manifest lines
  comes after that run; it is not in this doc's commit.

## Per-platform build/probe results

Source when run: `.github/workflows/toolchain.yml` (six-combo repack matrix,
SDK-free S2 probe per combo, all-six-required immutable publish). Nothing below
has run yet.

| Combo | Runner | System triple | Result |
|---|---|---|---|
| windows-x64 | `windows-2022` | `x86_64-pc-windows-msvc` | NOT RUN — owner action required |
| windows-arm64 | `windows-11-arm` | `aarch64-pc-windows-msvc` | NOT RUN — owner action required |
| linux-x64 | `ubuntu-24.04` | `x86_64-pc-linux-gnu` | NOT RUN — owner action required |
| linux-arm64 | `ubuntu-24.04-arm` | `aarch64-pc-linux-gnu` | NOT RUN — owner action required |
| macos-x64 | `macos-15-intel` | `x86_64-apple-darwin` | NOT RUN — owner action required |
| macos-arm64 | `macos-15` | `aarch64-apple-darwin` | NOT RUN — owner action required |

Builder CI job (`.github/workflows/ci.yml`, `builder` job on `ubuntu-24.04`):
**NOT RUN — owner action required** (push/PR or manual `ci.yml` dispatch; the
agent environment does not push or dispatch workflows).

Release-candidate toolchain artifacts: **none published yet.** The publish job
refuses a partial set and refuses to replace an existing `llvm-<version>-r<N>`
release tag, so a failed first run is safe to fix and re-run (if the tag was
already published, bump the `-r<N>` repack revision in `toolchain.yml` and in
`builder/tools.lock` together).

First-run checks flagged in `toolchain.yml` itself: verify each matrix entry's
upstream asset suffix against the llvmorg release page for the pinned version —
notably `windows-arm64` (no native ARM64 Windows asset is assumed; the x64 asset
cross-compiles the aarch64 probe and runs under x64 emulation on
`windows-11-arm`) and `macos-x64` (`macos-15-intel` runner availability). The
download step fails loudly naming the URL if an asset name is wrong.

## Owner-run instructions (exact)

Run from a clone/checkout of this branch. Steps 1–5 publish nothing themselves
except the deliberate toolchain release in step 3.

1. Push the branch:

   ```bash
   git push origin Ramasanjaya22/rust-llvm-design
   ```

2. Dispatch the builder CI on the branch (the `builder` job must go green; `ci.yml`
   triggers on push only for `main`, on PRs, and on manual dispatch):

   ```bash
   gh workflow run ci.yml --ref Ramasanjaya22/rust-llvm-design
   gh run watch   # or open the printed run URL; require the `builder` job green
   ```

3. Dispatch the toolchain repack with its pinned version input (default
   `19.1.7`; pass it explicitly so the run is reproducible):

   ```bash
   gh workflow run toolchain.yml --ref Ramasanjaya22/rust-llvm-design -f llvm_version=19.1.7
   gh run watch   # require all six `repack (<combo>)` jobs AND the publish job green
   ```

   Publish happens only when all six combos are green (the publish job verifies
   the full platform set and per-archive checksums before creating the immutable
   `llvm-19.1.7-r1` release with `SHA256SUMS`).

4. Paste the printed `tools.lock` lines back for the follow-up manifest commit.
   The publish job prints the six ready-to-paste lines in its step summary and
   in the release notes (`tool llvm 19.1.7-r1 <system> <sha256> <size> …`).
   Append exactly those six lines to `builder/tools.lock` (hashes/sizes come
   from that output only — never from a download server), then:

   ```bash
   git add builder/tools.lock
   git commit -m "toolchain: pin llvm 19.1.7-r1 archives in builder/tools.lock"
   git push origin Ramasanjaya22/rust-llvm-design
   ```

   Record the six archive sizes from the publish output into the M3 row below.

5. Owner playtest: work through the checklist at the end of this doc (agents
   never launch the game), tick each item, fill its verdict blank, and record
   the real-module M1/M2/M5 numbers from your machine's build logs.

**Milestone exit rule:** this milestone is exited only when (a) all six toolchain
combos are green and published, (b) the `tools.lock` follow-up commit is pushed,
(c) the builder CI job is green, (d) playtest items 1–5 pass, and (e) the §9
measurements below are recorded. Gate G0 was **waived by the owner on
2026-12-11** ("Waive G0, lanjut tanpa target"): there are no numeric targets, so
measurements are recorded as measured with **no target comparison** — G0 waiver
is the recorded ruling, not a missing target table.

## §9 measurements (M1–M5, as measured; G0 targets waived)

Machine of record for the local lines: AMD Ryzen 7 5700X (8-core/16-thread),
31 GiB RAM, Linux `cachyos-x8664` 6.18.66-2-cachyos-lts x86_64, NVMe; Python
3.14.10, cargo 1.100.1, clang 23.1.5. CI numbers and dev-box numbers are never
averaged together (spec §9).

| # | Metric | Result |
|---|---|---|
| M1 | Clean-build time per stage (lift / compile / link) | **NOT RUN — owner action required.** Needs a from-empty `.gamebuild` build of the real game on the owner's machine (this worktree has no extracted/generated game files, so no real clean build was measurable here). Record per-stage wall seconds + machine beside the numbers when run. |
| M2 | Incremental one-function rebuild | **NOT RUN (real module) — owner action required** via checklist item 5 (one-function change, warm cache, relink; record seconds + machine). Local synthetic evidence only: cache/resume behavior is covered by `builder/crates/repotests/tests/gamebuild_resume.rs` and `builder/crates/repotests/tests/native_tests.rs`, both passing locally (see evidence below) — that proves the cache mechanism, not a real-module timing. |
| M3 | Player bundle + toolchain download size | **NOT RUN — owner action required.** No toolchain archive exists yet (`builder/tools.lock` header-only, 0 entries); sizes are whatever the step-3 publish prints. Fill from the publish job's `SHA256SUMS`/asset list; do not estimate. |
| M4 | Test-suite wall time | **Measured locally (builder-relevant subset): ~21 s total** on the machine above — `cargo test --workspace --locked` 0.9 s (warm build cache; 99 tests passed, 0 failed), `builder/crates/repotests/tests/gamebuild_resume.rs` 11.0 s, `builder/crates/repotests/tests/native_tests.rs` 1.8 s, `the Rust tests of builder/crates` 0.1 s, `tools/test_builder_cfg_parity.py` 0.1 s, `tools/test_builder_shim.py` 1.0 s, `builder/crates/repotests/tests/gamebuild_ll.rs` 6.3 s. Full 105-file suite wall time as CI runs it: **NOT RUN — owner/CI action required** (read it from the CI run's per-step timings). |
| M5 | Runtime game-code performance (proxy: remaining `GEN_BIG` count) | **NOT RUN locally — owner action required.** No generated tree or gen log exists in this worktree. Proxy source: the generator's stderr line `<name>: N of M functions over … bytes stay -O0 (GEN_BIG)` (`tools/gen.py:870`) from the owner's build. Expectation to verify, not a measurement: with 0 real functions retired from fallback this phase, the count should match the Python-only baseline; record the actual N/M per module when run. Runtime feel itself is checklist items 1–2. |

## Local verification evidence (run by the agent, 2026-12-11, this worktree)

All of these actually ran here; outputs were checked, not assumed. The
milestone-doc assertion in `builder/crates/repotests/tests/wiring.rs` was written failing-first
(RED: `FAIL milestone doc missing: docs/rust-llvm-builder-phase1-milestone.md`)
before this doc existed, and passes with it.

- `python3 builder/crates/repotests/tests/wiring.rs` — PASS (builder CI wiring + this doc's
  per-platform / M1–M5 / playtest lines).
- `cargo test --workspace --locked` (from `builder/`) — PASS, 99 passed / 0 failed
  across 21 suites, 0.9 s warm-cache.
- `python3 builder/crates/repotests/tests/gamebuild_resume.rs` — PASS (11.0 s; legacy §6 resume/cache
  suite unchanged, including the codemod scenarios at `:197-223`).
- `python3 builder/crates/repotests/tests/native_tests.rs` — PASS (1.8 s; legacy §6 cache suite
  unchanged).
- `python3 the Rust tests of builder/crates` — PASS. `python3 tools/test_builder_cfg_parity.py` — PASS.
- `python3 tools/test_builder_shim.py` — PASS (25 shim cases × 4 fpcr variants).
- `python3 builder/crates/repotests/tests/gamebuild_ll.rs` — PASS (6.3 s; synthetic mixed
  `.ll`+`.c` gamebuild integration, the only real `.ll` end-to-end evidence this
  phase — see honest scope above).

Not run by the agent (owner/CI only): any GitHub workflow, any toolchain
download/publish, and any game launch or playtest. No green is claimed for them.

## Known debt (deferred minors — not hidden)

The plan ledger carries 53 tagged `minor (deferred)` lines marked for
final-review triage (`.superpowers/sdd/2026-12-11-rust-llvm-builder-phase1/progress.md`;
49 at this doc's first preparation plus 4 Task 12 review minors added since).
Six of the 53 are already superseded by landed fixes — verified in-tree, not
counted as live debt:

- ledger :72 (Task 4 Trap/brk-imm) — fixed by pre-merge I1 (`002faf08`):
  `rt_brk(cpu, imm, pc)` emitted with imm, `rt_brk` registered noreturn.
- ledger :110 (Task 7 progress-line `files` count) — fixed by Task 10:
  `files` is the cold `.c` chunk count via `count_chunk_files`.
- ledger :97 (Task 6 `three_same_scalar` sz guard) — fixed by pre-merge
  one-liners (`e92a1807`, regression test `three_same_scalar_cmp64_rejects_sz_ne_3`).
- ledger :86 (Task 5 writer Branch/Fallthrough/CondBranch target assert) —
  fixed by pre-merge one-liners (`e92a1807`, `blocks.contains` asserts).
- ledger :79 (Task 4 `block_targets()` docstring; pipeline-order half enforced
  in `lift`) — docstring corrected by pre-merge one-liners (`e92a1807`).
- ledger :85 (Task 5 helper-registry rt_svc/rt_brk seeding + noreturn
  hard-coded by name) — fixed by Task 6: `HelperSig.noreturn` in the mir
  registry with `rt_svc`/`rt_brk` registered; the llvm writer consumes
  `sig.noreturn` instead of hard-coding by symbol name.

Net live deferred debt: **47 = 53 tagged − 6 superseded.** Summary by area:

- Tasks 3–4 (cfg/sem/mir): missing negative/isolation tests (table-base guard,
  leader-after-`bl`), conditional-external and exclusives/System fallback gaps
  (safe, tracked for Phase 2 coverage), test-semantics gaps (cbz/tbnz polarity,
  adc/sbcs carry, csel, dp1), reserved-shift modulo-vs-EXTR inconsistency,
  dominance-blind const-fold (verify-before-passes order is enforced in `lift`),
  clippy nits, single-file size watch items.
- Task 5 (llvm writer): sync-test coverage gaps, FN_ENTER branch hint,
  `no_fma` proxy. (Helper-registry seeding/noreturn and external-branch
  target asserts are fixed — see superseded list above, not live debt.)
- Task 6 (shim): lane-MIR per-form differentials and sem arg-value pinning
  rest on uncommitted differentials — the Phase-2 gate requires a committed
  sem→LLVM arg-pinning test before the first tier2 line lands (ledger I6
  ruling). (The `three_same_scalar` sz guard is fixed — see superseded list.)
- Task 7 (lift/partition): `main_build_id_text` truncation, `tables[1]` naming
  divergence risk, silent demotion reasons, lift-level test gaps, exeexclude-flag
  naming footgun (`--exclude-functions` = force-fallback set on the driver).
- Task 9 (toolchain): cache-hit smoke completeness, download size cap,
  symlink/setuid hardening, `ureq` feature trim, missing traversal/size/smoke
  failure tests, Windows-path `ensure` untested, `LARECOMP_LL` shape restriction.
- Task 10 (gamebuild): ensure ordering vs disk check/lock, `find_tools`
  strict-cc before ensure (final-phase restructure), `.ll` header opt-token
  parsing leniency, dual receipt/queue sources on the gen-script path, dead
  fields, no committed ensure success/failure test, Makefile `.ll` rule flags.
- Task 11 (CI): clang/clang++ guard leniency, whole-file substring assertions in
  `builder/crates/repotests/tests/wiring.rs`, manifest golden-vector and `pub`-field gaps,
  `make test-builder` local python/lz4 dependence.
- Task 12 (this report, from its review): milestone assertions are whole-file
  substrings (no label↔NOT-RUN pairing, no unchecked-box assert), bare
  `gh run watch` may fail non-interactively (printed-URL fallback exists),
  no CI re-dispatch instructed after the tools.lock follow-up push (exit
  condition (c) ambiguity), and cosmetic machine-string / suite-count nits.
- Pre-merge batch: `AllocTooLarge` payload misreports the requested size on two
  overflow branches (typed error still returned; message number only).
- Final fix wave F5 (explicit deferral, not a silent gap): the unit-manifest
  producer (`skyward-build-compile`: `UnitManifest::build`/`write_to`) is not
  yet wired into `run_generation`/the dev workflow — no `units.json` is
  written in Phase 1 and nothing consumes the manifest. The crate is retained
  tested for the planned consumer; harmless to players (C2), wiring deferred.

## Owner playtest checklist

Fill in after the steps above. Agents do not run any of this. Milestone exits
only when every item passes.

- [ ] 1. (clean install → title screen) Fresh install/build from empty cache reaches the title screen.
  Verdict: ______  Date: ______  Notes: ______
- [ ] 2. (gameplay smoke — move/combat/save) Title → gameplay: move, one combat encounter, save, quit, relaunch, load.
  Verdict: ______  Date: ______  Notes: ______
- [ ] 3. (modded-main build via the codemod scenario — `builder/crates/repotests/tests/gamebuild_resume.rs:197-223` shapes) A code-mod build (modded main, and modded sdk + mod `extra` module if available) boots and plays the same smoke as item 2.
  Verdict: ______  Date: ______  Notes: ______
- [ ] 4. Deliberate crash address → `skywardgen sym` resolves it via the retained addr-map (+ retained `.ll` in the build cache where a `.ll` unit exists, `.gamebuild/cache/lift/<module>/`).
  Verdict: ______  Date: ______  Notes: ______
- [ ] 5. (incremental one-function rebuild timing sanity) Change one guest function, rebuild warm, record wall seconds + machine; confirm only the affected unit recompiles.
  Verdict: ______  Date: ______  Notes: ______

Overall milestone verdict (owner): ______  Date: ______  Recorded by: ______
