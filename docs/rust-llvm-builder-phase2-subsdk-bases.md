# Subsdk0/subsdk1 bases — S5 evidence record (Phase-2 Task 11, Step 0)

No constant in this record is invented: every value below cites an in-tree
source or a local-file dump (addresses/counts/sizes only — no game bytes).

## (a) In-tree absence (before this task)

- `runtime/rt.h:33-34`: `MAIN_BASE`/`SDK_BASE` only; no subsdk base exists.
- `runtime/loader.c:178`: `mods[]` loads main+sdk only (`g_modules[4]` at
  `runtime/loader.c:7` / `runtime/rt.h:55`).
- `runtime/gamelib.h:32`: `GAMELIB_ABI 2`; tables are main/sdk/`extra_*`
  (`runtime/gamelib.h:57-60`), the code-mod module precedent.
- `runtime/gamebuild.c:623,701-704`: gens are main/sdk (+`extra`); bases are
  main/sdk/mod-base only.
- `Makefile:76,78`: `GEN_SRC`/`GEN_LL_SRC` already wildcard
  `subsdk0/*.c|*.ll` and `subsdk1/*.c|*.ll` into the dev gamelib link, but
  `make gen` (`Makefile:402-406`) generates only sdk+main.

## (b) Local exefs presence (`ls` on this machine)

`~/.local/share/savagewind/extracted/exefs/`:

| file | bytes |
|---|---|
| main | 18,782,505 |
| sdk | 6,204,231 |
| subsdk0 | 3,367,524 |
| subsdk1 | **absent** (no file under `~/.local/share/savagewind` either; recorded, not worked around) |

Local header build IDs (first 16 hex digits): main `cd57b23f…`, sdk
`574284b4…`, subsdk0 `f39f4c43…`. `runtime/game_addresses/versions.h:12-13`
lists **main** build IDs only (v1_0_0 `D824D4B1…`, v1_0_1 `5441AF3C…`), so
the supported-version conclusion stands via main's ID (`cd57b23f…` matches
neither) — this extract is the unsupported build already recorded in
`docs/rust-llvm-builder-phase2-tier2-main.md`. Comparing per module
against `ss-reference/expected-1.0.1.json` (which records per-module IDs:
main `5441af3c…`, sdk `b39add63…`, subsdk0 `4dd097b4…`, subsdk1
`535249a5…`) independently shows the local sdk and subsdk0 also differ
from v1.0.1's. Its totals therefore differ from the supported layout in
(c) and are not used as constants.

## (c) NSO reloc/import evidence (`nso.py` dumps, local files)

| module | image size | DT_NEEDED | syms / imports / exports | relocs by type |
|---|---|---|---|---|
| main | 0x1E98000 | multimedia.nss, nnSdk.nss | 510 / 487 / 22 | ABS64 1137, GLOB_DAT 25, JUMP_SLOT 459 |
| sdk | 0xC55000 | — | 0 / 0 / 0 (no dynsym) | ABS64 10135, GLOB_DAT 1079, JUMP_SLOT 7832 |
| subsdk0 | 0x66C000 | — | 0 / 0 / 0 (no dynsym) | ABS64 10927, GLOB_DAT 905, JUMP_SLOT 3817 |

Main's imports include the 8 `glslc*` symbols; `runtime/hle/glslc.c:1`
states glslc is subsdk0, so main reaches subsdk0 by symbolic import
(consistent with `multimedia.nss` in DT_NEEDED). Reloc addends are
module-relative, so placement comes from the loader layout below, not
from reloc values.

Placement (in-tree, production code): the console loader puts modules
back to back in the order rtld, main, subsdk0..9, sdk, each as long as
its data-end + bss rounded up to a page (`runtime/codemods.h:17-19`;
computed by `codemods_nso_total` `runtime/codemods.h:79-92` and
`codemods_module_base` `runtime/codemods.h:102-117`, used to place a code
mod's subsdk8 where the patched main reaches it). For the supported
build that layout is: total(main) = 0x2D033000, total(subsdk0) =
0x9C8000, total(subsdk1) = 0x6A6000, subsdk8 at main + 0x2E0A1000
(`runtime/codemods.h:19`). Cross-checks:

- `ss-reference/expected-1.0.1.json` mapped sizes: main 755183616 =
  0x2D033000, subsdk0 10256384 = 0x9C8000, subsdk1 6971392 = 0x6A6000.
- `builder/crates/repotests/tests/gamebuild_resume.rs:209` fixture and `runtime/codemods.h:19`
  use 0x702E0A1000 for that subsdk8 base.
- `runtime/rt.h:34`: "main + bss reaches 0x702d034000" — main's footprint
  ends at MAIN_BASE + 0x2D034000, one page past the page-rounded total.

Derived constants (same fixed-base style as `SDK_BASE`; loader and
generator use the same value, cross-module references are symbolic):

- `SUBSDK0_BASE = MAIN_BASE + 0x2D033000 = 0x702D033000` — **confirmed**.
- `SUBSDK1_BASE = SUBSDK0_BASE + 0x9C8000 = 0x702D9FB000` — **confirmed**
  by the same arithmetic (subsdk1's own total 0x6A6000 then lands subsdk8
  exactly at the recorded 0x702E0A1000), even though the local subsdk1
  file is absent. Caveat: the totals are the supported-build layout; the
  local unsupported extract's totals (main 0x1E98000, subsdk0 0x66C000 by
  its headers) differ. The loader's overlap checks run on these
  4 KiB-rounded totals (not the 16 KiB-rounded commit sizes), so the
  supported back-to-back adjacency — main's total ending exactly at
  SUBSDK0_BASE — does not fatal, while a genuine collision still does
  (`runtime/loader.c` `modules_overlap`; regression-pinned in
  `builder/crates/repotests/tests/gamebuild_ll.rs`).

## (d) `runtime/hle/glslc.c:1`

Since 2026-12-22 `glslc*` binds to the guest's own subsdk0 when the game code
library has its code (`runtime/loader.c` `resolve()`): the game compiles a
shader itself for a material and vertex layout its files don't hold, which only
mods need. The host functions in `runtime/hle/glslc.c` stand in only where
subsdk0 is missing; a mod's object without a shader is then not drawn.

## Tier-2 seeding (Task 4 tool)

- subsdk0: **seeded** (fix round 1, controller ruling: the Task 6
  withdrawal was main-specific — main generation is version-gated,
  subsdk0's is not; dry-run parity was exact). Applied 2026-12-12 with
  the python ladder's gudang venv (`SKYWARDGEN_PYTHON` interpreter for
  the dump is that venv's python; the dump inserts this worktree's
  `tools/` first on `sys.path`):
  `<venv-python> tools/tier2_python_dump.py subsdk0 <exefs/subsdk0> 0x702D033000 /tmp/opencode/sub0.json`
  then `builder/target/debug/skywardgen tier2 --module subsdk0 --nso <exefs/subsdk0> --base 0x702D033000 --python-json /tmp/opencode/sub0.json --registry builder/coverage.tsv --apply`.
  Result: **13,968 subsdk0 tier2 lines** added (only subsdk0 lines;
  main stays 0, subsdk1 gets none). The local subsdk0 build ID
  (`f39f4c43…`) differs from v1.0.1's (`4dd097b4…`) — accepted
  version-blind risk, same as the sdk precedent (lines retained from
  this extract family).
- subsdk1: file absent on this machine — seeding **pending**. Same
  commands with module/base `subsdk1` / `0x702D9FB000` once an extract
  provides the file. Loader/gamebuild absence is a valid state
  (file-existence probe), so the slot lands without the file.

Apply report (verbatim, exit 0):

```
# Tier-2 comparison: `subsdk0`

- module: subsdk0
- base: 0x702d033000
- rust_functions=13968
- python_functions=13968
- matched=13968
- rust_only=0
- python_only=0
- end_mismatch=0
- blocks_mismatch=0
- calls_mismatch=0
- branches_mismatch=0
- apply: yes
```

Generation sanity with the seeded registry (`skywardgen subsdk0
<exefs/subsdk0> 0x702D033000 <temp outdir>`, exit 0; census lines
verbatim):

```
subsdk0: demotions registry=3987 main=0 force=0 indirect_br=3968 sem_exclusive=0 sem_system=0 sem_cond_ext=0 sem_other=0 verify=0 helper=0
subsdk0: progress 6013/13968 files 0 ll 5
subsdk0: chunk_extras=0 chunk-defined functions outside cfg union included in dispatch tables
subsdk0: 13968 functions, 6013 lifted (.ll), 7955 fallback (C)
subsdk0: wrote 97 chunks, 5 units
```

(`subsdk0_fn_count = 13968` in the generated table; 6013 lifted +
3987 registry demotions + 3968 indirect_br = 13968.)
