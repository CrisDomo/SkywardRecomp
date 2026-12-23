# Tier-2 comparison: `main`

- module: main
- base: 0x7000000000
- rust_functions=125190
- python_functions=125233
- matched=125134
- rust_only=0
- python_only=43
- end_mismatch=6
- blocks_mismatch=50
- calls_mismatch=0
- branches_mismatch=0
- apply: yes

Candidate iff entry in both sets and end, blocks, calls and
branches are all equal; mismatches bucket in the priority
order above and are never seeded.

**Seed withdrawn (Task 6 fix round 1).** The counts above are
truthful CFG-parity evidence for this machine's extracted main
(build ID `cd57b23f…`), which is NOT a supported version
(`versions.h` supports only v1_0_0 `D824D4B1…` / v1_0_1
`5441AF3C…`). The registry is version-blind (module+address
only), so those 125,134 lines could never lift their own build
(generation stops at the unknown-version check) and were
unverified for supported builds. All main tier2 lines have
been dropped from `builder/coverage.tsv` (sdk lines untouched);
supported-build main stays all-fallback until a supported
extract is re-seeded by re-running this tool in a future task.

## Task 10 dry-run (static jump tables, 2026-12-11; NO apply)

Dry-run only (this machine's main build stays unsupported, see
above; no main lines seeded). With `cfg::resolve_jump_table` the
main comparison moved from matched=125134 / python_only=43 /
blocks_mismatch=50 / end_mismatch=6 to matched=125231 /
python_only=0 / blocks_mismatch=2 / end_mismatch=0
(rust_functions 125190 -> 125233, now equal to python_functions).
Shape-classified resolved brs over the new discover: 1406 total
(1354 fallthrough, 51 taken, 1 masked). Per-form delta for main
was not measured (no registry A/B for main in this task).

## Task 7 dry-run (conditional branches to external targets, 2026-12-11; NO apply)

Dry-run only (unsupported build `cd57b23f…`, see above; no main
lines seeded). At this task's HEAD the comparison is
matched=125229 / python_only=0 / blocks_mismatch=4 /
end_mismatch=0 (rust_functions=125233, python_functions=125233).
Task 10 recorded 125231/2 at b0b19994; this task does not touch
`cfg::discover`, so the tier2 comparison is unaffected by Task 7
changes. Main generation census is not measurable here:
generation stops at the unsupported-version check (`skywardgen:
main: These game files are an unsupported version of the game
(main build ID CD57B23FA4BBAD65). Supported: 1.0.0
(D824D4B1BBD45D03), 1.0.1 (5441AF3C89F97E1D).`) before any census
line. The sdk census for the same change is in the sdk report
(`sem_cond_ext` 24 -> 0 measured there).

## Task 8 dry-run (exclusives via excl_ffi shim, 2026-12-11; NO apply)

Dry-run only (unsupported build `cd57b23f…`, see above; no main
lines seeded). At this task's HEAD the comparison is
matched=125229 / python_only=0 / blocks_mismatch=4 /
end_mismatch=0 (rust_functions=125233, python_functions=125233)
— unchanged from Task 7; this task does not touch
`cfg::discover`, so the tier2 comparison is unaffected. Main
generation census is not measurable here (unsupported-version
stop before any census line, as in Task 7). The sdk census for
the same change is in the sdk report (`sem_exclusive` 514 -> 0
measured there).

## Task 9 dry-run (System beyond hints, 2026-12-11; NO apply)

Dry-run only (unsupported build `cd57b23f…`, see above; no main
lines seeded). At this task's HEAD the comparison is
matched=125229 / python_only=0 / blocks_mismatch=4 /
end_mismatch=0 (rust_functions=125233, python_functions=125233)
— unchanged from Task 8; this task does not touch
`cfg::discover`, so the tier2 comparison is unaffected. Main
generation census is not measurable here (unsupported-version
stop before any census line, as in Task 7/8). The sdk census
for the same change is in the sdk report (`sem_system` 172 ->
0 measured there).
