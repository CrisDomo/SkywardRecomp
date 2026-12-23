# Rust LLVM Builder — Phase 2 Extractor Lane Milestone

Lane exit note for the extractor lane (Tasks 1–9, base `c97b06fa` plus the Task 9
packaging commit). The frozen Python extractor (`extract.py` +
`nup_reader.py`, shipped as `skywardextract`) is replaced in the player path by the
native Rust binary from `builder/crates/extractor` (package `skyward-extractor`, bin
`skywardextract`): same CLI, same resource name, same output tree, byte-proven against
the Python oracle on a synthetic corpus. Zero Python remains in the player extraction
path once `make extract-helper` builds the helper.

## Scope vs the coverage sibling

This lane covers **only** the extractor: the new crate, its parity harness and fixtures,
and the extractor side of the packaging files. The sibling Phase-2 coverage lane owns
everything lifter-side (a64/cfg/sem/mir/passes/llvm/lift crates, `builder/coverage.tsv`,
`tools/gen.py`); this lane touches none of those. No `runtime/` file changes: the
launcher (`runtime/ui/launcher.mm` `extract_nsp`), `runtime/ui/extract_current.h` and
`runtime/gamebuild.c` consumption of `extracted/` are untouched — the Rust binary is a
drop-in at the same resource path (`skywardextract/skywardextract[.exe]`, spec M1).

## Shared-file hunks (merge coordination with the coverage lane)

Only these files are shared, and only in the hunks listed; whichever lane lands second
rebases them:

- `Makefile` — `extract-helper` recipe (cargo build + staging, Task 9), the rando-venv
  comment (generator-only wording, Task 9), `.extract-ok` stamp retired (Task 9),
  `.PHONY` gains `extract-helper` (Task 9), `test-builder` gains
  `python3 builder/crates/extractor/tests/` and `python3 builder/crates/extractor/tests/`
  (Task 9). The `gen-helper` recipe is unchanged.
- `builder/Cargo.toml` / `builder/Cargo.lock` — workspace member `crates/extractor` and
  its locked deps (`sha2` reuse, `aes`, `xts`, `zstd`; Tasks 1/3/7). Task 9 changes
  neither.
- `docs/rust-llvm-builder-design.md` §13 — crate rows appended by the introducing tasks
  (sha2 reuse Task 1, aes/xts Task 3, zstd Task 7). Task 9 adds no row.
- `tools/bundle_macos.sh`, `tools/linux/package.sh`, `Makefile:456` (dist copy),
  workflows — **no hunks** (verified unchanged below; same helper directory and exe name).
- `tools/linux/Containerfile` — no hunk in this lane, but see the CI-resume gap below.

## Parity results (oracle vs Rust binary, same input path+mtime per case)

Harness: `builder/crates/extractor/tests/` over fixtures from `extract_fixture.py`
(plus `nup_fixture.py`). Local run at the Task 9 commit: **20 passed, 0 skipped,
0 failed**, against both the debug build and the `make extract-helper`-staged release
binary. Per format:

| Case | Format | Result |
|---|---|---|
| 1 | plain NSP base (`.dnsp`, no keys), `--flat` | pass |
| 2 | encrypted NSP base (XTS header, CTR ExeFS+RomFS, fixture prod.keys), `v0/` | pass |
| 3 | encrypted rights-managed NSP (ticket + `titlekek`), `--flat` | pass |
| 4a/4b | plain XCI, secure partition at 0x1000 and at 0 prefixes | pass |
| 5/5b | encrypted update pair (BKTR merge, CTR-EX patched subsections), `v101/` and `--flat` | pass |
| 6 | NUP raw base, `nup/` tree | pass |
| 7 | NUP zstd base + embedded update, `--flat` | pass |
| 8 | NUP update in a second file | pass |
| 9 | plain base with no expected hashes (write-back into fixture DATA) | pass |
| r1 | encrypted NSP, no keys file | pass (same refusal, same empty tree) |
| r2 | wrong `prod.keys` header key | pass |
| r3 | tampered IVFC level-5 block | pass (partial-tree shape matches) |
| r4 | unknown update `main` hash | pass (whole `v101/` tree removed, both) |
| r5/r5b | NUP damaged file, raw and zstd | pass (partial-tree shape matches) |
| r6/r7 | NSP/NUP mix, both directions | pass |
| r8 | bad hex in prod.keys (line 3) | pass |

Compared per case: exit codes, stdout lines, output trees byte-for-byte on success
(manifests included), stderr reason substring and post-failure tree shape on refusal,
and the fixture DATA dirs afterwards (write-back files byte-identical).

Suite alongside the harness, all green locally: `cargo test --workspace --locked`
(builder workspace; extractor 76 tests), `builder/crates/extractor/tests/`, and the
pre-existing Python extractor suites (`test_extract_plain/xci/update/nup.py`, unchanged,
run against the oracle in Tasks 2–7).

### Reuse-path (second-run) parity — added in Task 9, before the packaging switch

The first-run harness alone never exercised re-running into the same `--work` dir. Task 9
adds `SECOND_RUN_CASES` to the harness: each listed case runs **both** extractors a
second time into their own (now populated) work dirs, comparing per run. Covered
branches: base ExeFS/manifest reuse and the flat report-hit (case 1), the non-flat
`romfs/` report-hit (case 2), update-manifest reuse in both layouts (5, 5b), NUP
re-extraction over its own tree (6, 8 — `extract_nup` removes the output first), the
write-back file now present (9), and second-run refusals over partial trees (r3 tampered
IVFC, r4 unknown update, r5 damaged NUP). **Outcome: all 20 cases pass on both runs; no
oracle/Rust divergence was found, so no Rust fix was needed.** The packaging switch below
rests on this result.

### C `extract_current` check over Rust output (standing, wired in Task 9)

The parity harness now also feeds the Rust flat output of cases 1 (base-only) and 5b
(update) through the C checks of `runtime/ui/extract_current.h`: it compiles a small
checker against that header and asserts the launcher's keep-extraction predicate accepts
the Rust manifest/index/romfs.bin for the same package and refuses a changed source size
(`CURRENT_CHECK_CASES` in `builder/crates/extractor/tests/`; skips only when no C compiler
exists on the machine). `make test-builder` additionally runs the pre-existing header
unit checks in `builder/crates/extractor/tests/`. Both pass locally.

## Packaging: changed points

- **`Makefile` `extract-helper`** is now:
  `cargo build --release --locked --manifest-path builder/Cargo.toml -p skyward-extractor`,
  staged to `build/helper/skywardextract/skywardextract[.exe]` (`.exe` on Windows) with
  `tools/data/expected-v*.json` copied to `build/helper/skywardextract/tools/data/` —
  the first layout the binary's data-dir resolution prefers (`<exe_dir>/tools/data`).
  Verified locally in full: `make extract-helper` builds and stages (1.2M helper dir),
  the staged binary runs `--help` (exit 0), and a staged-layout smoke (helper copy with
  fixture `tools/data` beside the exe, no env override) extracts a synthetic plain
  package successfully, proving exe-relative data resolution in the shipped layout.
- **`.extract-ok` stamp retired**: the venv stamp target and its `cryptography` /
  `zstandard` pip installs are removed from the extractor path. The `gen-helper` venv
  (`build/rando-venv/.ok`, `.gen-ok`, PyInstaller) is untouched, as is the developer
  `tools-venv` (the launcher's source-checkout Python fallback still uses it).
- **`tools/linux/rando_helper.sh`**: `skywardgen` keeps its PyInstaller freeze; the
  extractor leaves the spec loop and is built by the same cargo command inside the
  container into `$L/helper/skywardextract/` (with `tools/data/` staged), the directory
  `tools/linux/package.sh:68-69` copies. `cryptography`/`zstandard` are dropped from the
  container venv install line.
- **`tools/test_extractor_packaging.py`** rewritten for the Rust layout: asserts the
  cargo recipe (locked, `-p skyward-extractor`, workspace manifest), PyInstaller/spec
  absent from the recipe, no `pe_no_cfg` on the extractor, helper exe name and
  `tools/data` staging line, the same asserts for `rando_helper.sh`, the spec file still
  in tree, plus the kept checks: macOS bundle lines, Linux `package.sh` consumer line,
  workflow helper steps, and the release SHA256SUMS ordering checks.

### Verified unchanged (grep asserts, no edits)

Consumer lines resolve the same directory and exe name, so they need no change:

- `tools/bundle_macos.sh:27` `EXTRACT_HELPER=build/helper/skywardextract`;
  `:31` `[ -x "$EXTRACT_HELPER/skywardextract" ] || { echo "no $EXTRACT_HELPER (make extract-helper)"; exit 1; }`;
  `:43` `cp -R "$EXTRACT_HELPER" "$C/Resources/skywardextract"`.
- `tools/linux/package.sh:68` `[ -d "$L/helper/skywardextract" ] || { echo "no .nsp extractor helper: tools/linux/rando_helper.sh $ARCH first"; exit 1; }`;
  `:69` `cp -R "$L/helper/skywardextract" "$APPDIR/usr/bin/"`.
- `Makefile:456` (dist copy) `[ -d build/helper/skywardextract ] && cp -R build/helper/skywardextract "$(DIST)/" || :`.
- Workflows call the unchanged target name `make extract-helper`:
  `ci-arm64.yml:111`, `release-auto.yml:188,318,437`, `release.yml:111,192`
  (no workflow file edited in this lane).
- Launcher resolution unchanged: `runtime/ui/launcher.mm:1166` resolves
  `skywardextract/skywardextract` + suffix.

### Spec retired from the player path (file stays)

`grep 'skywardextract\.spec' Makefile tools/linux/rando_helper.sh tools/bundle_macos.sh
tools/linux/package.sh` returns **nothing**: no packaging path references the spec any
more. The file `skywardextract.spec` itself stays in tree, unused (deletion is a
final-phase item), as do `extract.py` / `nup_reader.py` (dev-path oracle and
launcher fallback).

## CI-resume gap (recorded, not fixed in this lane)

CI is skipped by owner decision for this milestone: no workflow was run, edited or
published, and the target-name continuity above is the only workflow property this lane
claims. Before CI/AppImage/release builds resume, two prerequisites must land (outside
this lane's file list): the Linux build container (`tools/linux/Containerfile`, currently
no cargo) must gain a Rust toolchain so `rando_helper.sh`'s cargo step can run inside it,
and the macOS/Windows release jobs must install a Rust toolchain before `make
extract-helper` (only the builder test jobs install one today). Until then, `make
extract-helper` requires cargo on the building machine, which the local verification
above had.

## Remainder for the final Python-deletion plan (exact)

Delete `skywardextract.spec`, `extract.py`, `nup_reader.py`,
`nup_fixture.py`; remove `launcher.mm` venv-python/system-python extractor
fallbacks (keep `skywardextract` resource resolution); remove `.extract-ok` leftovers if
any, `zstandard`/`cryptography` from venv installs (`Makefile`,
`tools/linux/rando_helper.sh`, CI venv steps); port/retire `tools/test_extract_*.py` +
`builder/crates/extractor/tests/` + `tools/test_extractor_packaging.py` Python halves (parity harness
becomes the standing suite); spec §8 final-phase gate applies.

## Owner spot-check (agent-prepared, owner-run) — NOT RUN

Agents never launch or test the game, and real-package checks are owner-run only. The
milestone exit requires the results below to be recorded here by the owner.

On the owner's machine, with a small real package (base NSP or a `.dnsp` copy) and the
owner's own `prod.keys`:

1. Build both helpers in the checkout: `make extract-helper` (Rust binary staged at
   `build/helper/skywardextract/skywardextract`), and use the Python oracle from the
   checkout (`python3 extract.py`, unedited).
2. Run both extractors `--flat` into two work dirs against the **same** input file, e.g.
   `python3 extract.py --base <pkg> --keys <prod.keys> --work <work-py> --flat`
   and `build/helper/skywardextract/skywardextract --base <pkg> --keys <prod.keys>
   --work <work-rs> --flat`. Because both read the same input path and mtime, the
   manifests' `source` / `source_mtime_ns` must be identical too.
3. `diff -r <work-py>/extracted <work-rs>/extracted` — expect **empty** output; also
   compare the two stdout transcripts line by line (expect identical).
4. Deliberate wrong-keys run: copy `prod.keys` with a wrong `header_key` value and run
   both extractors on the same package. Expect both to refuse with
   `error: The package could not be decrypted: …` as the last line (stderr / the
   launcher's `extract.log` tail), and no other difference.
5. Paste the diff output (or "empty"), both stdout/stderr endings, and the wrong-keys
   last lines into the Results section below.

### Results

**NOT RUN** — owner-run only; no agent has run any real package through either extractor.
(Pending: paste owner results here.)

## Milestone exit

Parity green (first-run corpus, second-run reuse cases, C check over Rust output) plus
the packaging wiring above are done and verified locally. Remaining for exit: the owner
spot-check recorded above. No CI, push or publish happened in this lane (owner decision).
