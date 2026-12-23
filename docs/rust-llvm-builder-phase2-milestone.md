# Phase 2 milestone — coverage exit report (Task 13) + Task 6 gate record

Status: **agent scope complete (Tasks 1–12 at `29c7ecb3`); the
Phase-2 coverage playtest below is NOT RUN — owner action
required.** This doc began as the Task 6 owner-playtest gate:
Step 0 (a)/(b) verified, real sdk generation exited 0, and the
owner's sdk-seeded playtest **passed 2026-12-11** (verdict block
below, preserved verbatim — it is the Task 6 checkpoint, *not*
the Phase-2 coverage playtest). Task 6 Steps 1–5 then resumed
on that verdict. Tasks 7–12 are finalized in the sections after
the gate record. Local verification only (owner decision 4):
no push, no workflow dispatch, no publish in this task; agents
never launch the game.

## Step 0 evidence (agent-verified, 2026-12-11)

- (a) `cargo test --workspace` (in `builder/`): green, 135 passed,
  0 failed. `python3 tools/test_builder_patch_parity.py`: OK
  (both versions: table parity, patchdump parity, modded-main).
- (b) sdk tier2 lines present in `builder/coverage.tsv`:
  40439 `function sdk … tier2 pass` lines; 0 main tier2 lines.
- Generation (temp outdir, real sdk NSO read-only; the game was
  not launched): **exit 0**. Census verbatim
  `sdk: demotions registry=13199 main=0 force=0 indirect_br=9383 sem_exclusive=512 sem_system=141 sem_cond_ext=4 sem_other=0 verify=0 helper=0`,
  plus `sdk: chunk_extras=77 chunk-defined functions outside cfg union included in dispatch tables`;
  progress `17306/40545 … ll 12` (12 `.ll` units), final
  `40545/40545 files 164 ll 12`, `sdk_fn_count = 40622` in the
  emitted table. Command used:
  `SKYWARDGEN_PYTHON=<venv python with unicorn> cargo run -q --manifest-path builder/Cargo.toml -p skywardgen -- sdk ~/.local/share/savagewind/extracted/exefs/sdk 0x7040000000 <temp-outdir> --coverage builder/coverage.tsv`

## Generation notes (Task 6 gate prep, two fixes)

1. Chunk scanner: `GEN_BIG void f_…` definitions (359 post-seed)
   are now recognized (`tools/genopt.py` `mark_big` prefix; see
   `docs/rust-llvm-builder-phase2-tier2-sdk.md`). The
   missing-definition F6 check stays hard-fail.
2. Chunk extras (controller ruling): the Python helper's chunks
   define 77 functions outside the Rust cfg union — exactly the
   tier-2 `python_only=77` set (plain definitions, all in the
   Python boundary dump; Rust `cfg::discover` misses these
   entries, suspected jump-table boundaries tracked to Task 10).
   These extras are now unioned into the dispatch tables (their
   symbols exist in the chunks, as in gen.py's own tables; table
   count 40622 = Rust union 40545 + 77) and counted loudly every
   run via the `chunk_extras=` line above. Known gap: extras have
   no addr-map rows (the row shape needs cfg `guest_hi` data the
   chunk scan cannot supply), so `skywardgen sym` lookup for
   those 77 degrades until Task 10 discover parity — deliberate,
   no fabricated ranges.

## Owner playtest checklist (owner-run; all checked by owner)

Build a sdk-seeded gamelib locally (instructions below), launch
it yourself, and record the verdict + date here. Agents never
launch or test the game.

- [x] Boot: app starts and reaches the start screen with the
      sdk-seeded game library built (no build/link failure).
- [x] Title: title screen reached and displayed correctly.
- [x] Gameplay smoke: entered gameplay; basic movement/input and
      rendering behave (no crash/hang observed in the smoke).

Verdict: **passed** (date: 2026-12-11, by: owner, notes:
boot/title/gameplay smoke on the sdk-seeded build — recorded
via item by the owner)

## Owner build instructions (sdk-seeded gamelib, from repo root)

Prerequisites: your extracted game files under `extracted/exefs/`
(`main`, `sdk`, …) as for a normal source build, and dep packages
per `docs/linux.md`. If system `python3` lacks unicorn/capstone,
point the generator at your venv python (see `make gen` comment
in the `Makefile`).

```
SKYWARDGEN_PYTHON=$PWD/tools/venv/bin/python make gen   # skywardgen when builder/ exists; generates generated/sdk + generated/main
make -j                                                  # app + game code library (build/skywardgame.so)
./build/skywardrecomp                                    # owner launches; agents do not
```

Note: sdk generation exit 0 is agent-verified (above) and the
owner playtest passed (checklist above, 2026-12-11). Task 6
Steps 1–5 (patch wiring + main seeding) resumed on that verdict.

## Resumed stage outcome (2026-12-11)

`main ⇒ all-fallback` retired in the generation driver: main
resolves its patch set by build ID (vanilla mismatch / unknown
version stop generation with a why-line; modded group-skip
semantics) and lifts via patched lowering; patched lowering is
guarded to module main in the lift driver. Main tier2 was
seeded via the tier2 tool (matched=125134, python_only=43; see
`docs/rust-llvm-builder-phase2-tier2-main.md`) but **withdrawn
in Task 6 fix round 1**: the seed came from this machine's
unsupported-build extract (build ID `cd57b23f…`; only
1.0.0/1.0.1 supported) and the version-blind registry must not
carry lines that can never lift their own build and are
unverified for supported builds. All 125,134 main lines were
dropped (sdk 40439 untouched); supported-build main generation
stays all-fallback until a supported extract is re-seeded in a
future task. Real main generation on this extract stops at the
unknown-version check — same stop shape as Python `gen.py`,
whose message now mirrors the Rust one verbatim (supported
list included, verified in-tree); the wiring itself is covered
by synthetic e2e tests. (Tier-2 `python_only=43` for main
bounds the same discover gap the sdk chunk-extras ruling
covers; a supported-build main generation census remains to be
recorded.)

---

## Phase-2 coverage exit (Tasks 7–12, finalized in Task 13)

Source of truth for counts/verdicts: the Phase-2 ledger
(`.superpowers/sdd/2026-12-11-rust-llvm-builder-phase2-coverage/progress.md`,
local/gitignored) and the per-task docs cited below. Registry
state at `29c7ecb3` (`builder/coverage.tsv`, verified by grep):
sdk tier2 40611 lines, subsdk0 tier2 13968 lines, main 0 lines.
Nothing from the game ships — addresses/counts only.

### Per-module coverage table (last census per module)

| module | cfg total (rust fn) | tier2 seeded | lifted at last census | demotion reasons remaining |
|---|---|---|---|---|
| sdk | 40614 | sdk tier2 seeded: 40611 (+172 jump-table reseed, Task 10) | 18181 lifted (.ll), 22433 fallback (C) | `registry=13159 indirect_br=9274 sem_exclusive=0 sem_system=0 sem_cond_ext=0 sem_other=0 verify=0 helper=0`, `chunk_extras=8` |
| subsdk0 | 13968 | subsdk0 tier2 seeded: 13968 | 6013 lifted (.ll), 7955 fallback (C) | `registry=3987 indirect_br=3968 sem_*=0 verify=0 helper=0`, `chunk_extras=0` |
| main | 125233 (dry-run) | main tier2 seeded: 0 | 0 on a supported build (generation stops at unknown-version) | unsupported local build `cd57b23f…` (only 1.0.0/1.0.1 supported); no census line reachable |
| subsdk1 | NOT RUN (file absent locally) | subsdk1 tier2 seeded: 0 (pending — file absent; base evidence-confirmed 0x702D9FB000) | NOT RUN | no local extract file; loader slot lands without the file (presence probe) |

Per-module evidence:

- **sdk** (`docs/rust-llvm-builder-phase2-tier2-sdk.md`): Task 5
  seeded 40439 (I6 arg-pinning gate green first); Task 10
  jump-table reseed moved matched 40439 → 40611 (+172) and
  `chunk_extras` 77 → 8. Tasks 7/8/9 each applied +0 tier2 lines
  (their functions were already seeded; they demoted at sem, not
  at partition) — census moves: `sem_cond_ext` 24 → 0 (+24
  lifted), `sem_exclusive` 514 → 0 (+483 lifted, 31 moved to
  `sem_system`), `sem_system` 172 → 0 (+172 lifted). Final sdk
  census above; remaining demotions are the unseeded registry
  subset (13159, mostly tier-1-fail families) and unresolved
  indirect branches (9274).
- **subsdk0** (`docs/rust-llvm-builder-phase2-subsdk-bases.md`):
  base `0x702D033000` evidence-confirmed (supported-build layout
  arithmetic + subsdk8 landing cross-check); dry-run parity was
  exact (13968/13968, all mismatch buckets 0), then seeded
  13968 in Task 11 fix round 1. Generation exit 0 census above
  (6013 + 3987 + 3968 = 13968).
- **main** (`docs/rust-llvm-builder-phase2-tier2-main.md`): 0
  seeded lines — the Task 6 seed was withdrawn (unsupported
  build, version-blind registry) and no supported main extract
  exists on this machine. Dry-run only (no `--apply`, ever, on
  this extract): dry-run matched=125229 / `blocks_mismatch=4` at
  Tasks 7–9 HEADs (125231/2 was recorded at Task 10, before the
  Task 10 fix wave's cfg-interpreter changes; the −2/+2 drift is
  attributed to that wave — re-baseline before any future main
  `--apply`). The 125,134-line seed and its counts above are
  historical CFG-parity evidence for the unsupported extract
  only; the seed was withdrawn in Task 6 fix round 1 (above)
  and no main lines are retained.
- **subsdk1**: base `0x702D9FB000` evidence-confirmed in-tree
  (MAIN + total(main) + total(subsdk0); +total(subsdk1) lands
  subsdk8 exactly at `0x702E0A1000`), but the file is absent on
  this machine, so no tier2 dump/seed/generation was possible:
  subsdk1 seeding: NOT RUN — owner/file action required (run the
  Task 11 bases-doc commands once an extract provides the file).

Explicit NOT RUN lines (honesty convention):

- main supported-build generation census: NOT RUN — owner action required (needs a supported 1.0.0/1.0.1 main extract; this machine's `cd57b23f…` stops at the unknown-version check before any census).
- subsdk1 seeding: NOT RUN — owner action required (extract file absent locally; base 0x702D9FB000 confirmed, seeding commands in the bases doc).
- main perf measurement (S1): NOT RUN — owner action required (deferred per the perf decision below until a supported extract is measurable).

### Demotion census summary (Task 1 → exit)

Task 1's census ordered the work (`indirect_br=9383` was the
largest sdk bucket). Exit state per the table above: every
`sem_*` bucket is 0 on sdk and subsdk0 (Tasks 7–9 closed
cond-ext/exclusives/System; pair/CAS exclusives and unknown
MRS/MSR keys stay safe fallback inside those counts), `verify=0`
and `helper=0` hold, and the remaining demotions are
`registry=` (unseeded partition subset) and `indirect_br=`
(unresolved jump-table/indirect branches — Task 10 resolved
544 sdk / 1406 main dry-run brs across the three forms; the rest
stay fallback). `chunk_extras` fell 77 → 8 on sdk (the remaining
python_only boundaries; their `sym` rows still degrade — no
addr-map rows fabricated) and is 0 on subsdk0. GEN_BIG retires
per-function only when a function lifts, so it tracks this
census (see perf section).

### §9 measurements as recorded (G0 waived — no target comparisons)

Full record: `docs/rust-llvm-builder-phase2-perf.md` (Task 12,
machine: Ryzen 7 5700X 16 threads, 31 GiB RAM, clang 23.1.5;
numbers are machine-relative, single-run ±10% noise):

- Combined compile @16 jobs: sdk 44.6 s (152 units, 0 failures),
  subsdk0 30.9 s (102 units, 0 failures). Serial `.ll` O1 sums:
  sdk 100.7 s, subsdk0 54.0 s; all-O2 would cost +23%/+17%.
- Biggest lifted function: 20960 guest B compiles at -O2 in
  1.18 s standalone (both modules) — no big-single-function
  problem in MIR/LLVM shape on the measured modules.
- GEN_BIG remaining sdk 314 (1,146,988 guest B) and
  GEN_BIG remaining subsdk0 227 (888,200 guest B), all C-side
  fallback; 0 of 18 `.ll` units contain `optnone`.
- Generation walls: sdk 33 s, subsdk0 18 s (incl. Python helper).
  main: NOT RUN — unsupported build (see NOT RUN lines above).

### Perf decision (owner gate, Task 12 Step 3)

**owner approved (a)+(d) 2026-12-13** (Phase-2 ledger): accept
current perf, no splitting/opt code; main S1 deferred until a
supported extract is measurable, then re-run the Task 12
measurement verbatim on main's lifted set and revisit splitting
with the actual monster function in hand. Options (b) splitting
and (c) O1→O2 were priced in the perf doc and *not* taken; no
splitting or opt-assignment code exists in this lane. (The perf
doc's option checkboxes are the pre-decision gate record; this
section + the ledger are the decision record.)

### Known debt (deferred minors — grouped, superseded corrected)

Phase-1 accounting (from `docs/rust-llvm-builder-phase1-milestone.md`,
verified there): 53 tagged `minor (deferred)` lines − 6
superseded by landed Phase-1 fixes = **47 net live at Phase-1
exit**. Phase 2 closed whole Phase-1 groups (census evidence
above): conditional-external fallback (Task 7, `sem_cond_ext`
24 → 0), exclusives deferral (Task 8, `sem_exclusive` 514 → 0;
pair/CAS remains fallback by design), System-beyond-hints
deferral (Task 9, `sem_system` 172 → 0), and the I6 sem→LLVM
arg-pinning obligation (Task 5 committed tests green *before*
the first seed — the Phase-1 ledger's gating ruling, discharged).
Those groups are **not** re-listed as live debt below. No
combined exact net total is claimed: the Phase-1 grouped summary
does not separate those groups into tagged-line counts, so this
section regroups rather than inventing arithmetic.

Still-live Phase-1 groups (carried, unchanged by Phase 2 except
where noted): reserved-shift modulo-vs-EXTR semantics
inconsistency; lane-MIR per-form exec differentials (SMOV/UMOV/
INS/modimm halves/fp forms — manual audit only) and related
test-semantics gaps (cbz/tbnz polarity, adc/sbcs carry, csel,
dp1); post-terminator drop / empty-block self-fallthrough
(unreachable via cfg), `word_at` `Unsupported(0)` diagnostics,
`word()` panic message; dominance-blind const-fold (pipeline
order verify-before-passes enforced in `lift`); cfg test gaps
(table-base negative test, leader-after-`bl` isolation); llvm
sync-test gaps and `no_fma` proxy; toolchain hardening
(cache-hit smoke, download cap, symlink/setuid, `ureq` trim,
traversal/size/smoke tests, Windows `ensure` untested,
`LARECOMP_LL` shape); gamebuild ordering/dual-source nits;
CI substring-assertion weakness (this doc's assertions included);
unit-manifest player-path wiring (Phase-1 F6 deferral, still
unwired); final-wave residuals (F6 union-form duplicate-symbol
shape is loud, TOCTOU window accepted).

Phase-2 additions (Phase-2 ledger tagged `minor (deferred)`
lines + review-parked minors, grouped): FP shim FPCR≠0
divergence bounded/documented at `patches.rs` (pin-or-accept at
final triage); patch OOB reason-text overclaim, implicit
sorted-site invariant, dead-code leftovers from Task 3's first
cut, symbol-presence-only patch execution tests (Tasks 2–3);
tier2 tool hardening (temp+rename registry writes, `--apply`
ordering, duplicate-key JSON, TSV module validation, literal
parse cost — Task 4); coverage-header rationale now only in git
history, weak call-site-only helper check (Task 5); milestone/
tier2 doc wording nits, stale-outdir table hardening (Task 6
stage-1); main dry-run re-baseline wording, stale
`sem_reject_kind` doc comment (retained `ConditionalExternal`
kind at census 0), mir test-matrix partiality (Task 7);
`excl_ffi` header↔registry parity unmechanized for
lda16/32/stl16/32, stale gamebuild_ll docstring (Task 8);
`system_reg_offsets_pinned` set-not-mapping assertion, shape-
level-only MRS/DC-ZVA tests (Task 9); cfg interpreter residuals
(unknown-EA store alias hole and SIMD-store abandon completeness
— both fail-safe direction; logical-imm Rd=31 discards,
decode duplication, interpreter coverage gaps — Task 10);
loader fixture overstatement, 16 KiB `loader_symbol_at` bound
(pre-existing — Task 11); perf-doc nits (O0 top-3-only rationale,
storage line, citation slips, ccache mechanism — Task 12).
Two Phase-2 tagged minors are **superseded inside Phase 2** and
not counted live: Task 3's `Some(patch_set)` applies-to-every-
module guard (main-only guard + sdk test landed in Task 6) and
Task 11's bases-doc citation defects (fixed in Task 11 fix
round 1). Ledger-parked counts by task (review-complete lines):
T1 2, T2 4, T4 5, T5 4, T6-stage1 4, T7 5, T8 3, T9 2, T11 2,
T12 6 — the groups above are their summary, not a second count.

## Phase-2 coverage playtest checklist (owner-run; agents never launch the game)

**This is the NEW Phase-2 coverage playtest** — a
coverage-seeded build (sdk 40611 + subsdk0 13968 tier2 lines).
It is separate from and does not alter the Task 6 sdk-seeded
verdict recorded above (passed 2026-12-11). Build a
coverage-seeded gamelib locally, launch it yourself, tick each
item, and record the verdict + date. Agent-verified preparation
only: generation/compile evidence is in the perf doc; no agent
has launched the game.

- [ ] 1. clean build → boot → title screen on the coverage-seeded build (sdk+subsdk0 seeded; no build/link failure).
  Verdict: ______  Date: ______  Notes: ______
- [ ] 2. gameplay smoke (move/combat/save): move, one combat encounter, save, quit, relaunch, load.
  Verdict: ______  Date: ______  Notes: ______
- [ ] 3. modded build via codemod shapes (`builder/crates/repotests/tests/gamebuild_resume.rs:197-223`): modded-main build boots with `--modded-main` skips logged (and the same smoke as item 2).
  Verdict: ______  Date: ______  Notes: ______
- [ ] 4. deliberate crash → `skywardgen sym <addr>` resolves via retained `.ll`/addr-map in the build cache (`.gamebuild/cache/lift/<module>/`).
  Verdict: ______  Date: ______  Notes: ______
- [ ] 5. subsdk0 present/absent boot sanity: boot with the subsdk0 file present, then with it absent (loader presence probe; glslc is the guest's own when present, the HLE stand-in when absent).
  Verdict: ______  Date: ______  Notes: ______
- [ ] 6. incremental rebuild sanity: change one guest function, rebuild warm, record wall seconds + machine; confirm only the affected unit recompiles.
  Verdict: ______  Date: ______  Notes: ______

Overall Phase-2 coverage playtest verdict: NOT RUN — owner action required
Verdict: ______  Date: ______  Recorded by: ______
