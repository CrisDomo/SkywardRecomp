# Python audit: finished (the repo's own Python is gone)

`git ls-files '*.py'` is empty and `tools/pyfree.allow` lists no file. `tools/pyfree.sh` keeps it that way (CI job `pyfree`):
no new Python file, and the count of lines that run or name Python outside docs may not grow.

What replaced each former script (names only: the files no longer exist):

| Former Python | Now |
|---|---|
| `extract.py`, `nup_reader.py`, `extract_fixture.py`, `nup_fixture.py`, `test_extract_*.py`, `test_nup.py` | `builder/crates/extractor` (`skywardextract`); its tests in `builder/crates/extractor/tests/` (a frozen corpus of the former Python oracle's behaviour, the launcher's C header check, mutation robustness, an opt-in real-dump test) |
| `gen.py`, `lifter.py`, `genopt.py` and the other generator modules | `builder/crates/{a64,cfg,sem,mir,passes,llvm,lift,skywardgen}` |
| `nso.py`, `analyze.py` | `builder/crates/image`, `cfg`, `lift` (`eh_frame_starts`) |
| `patches.py`, `gen_patch_table.py`, `game_addresses.py` | `builder/crates/sem/src/patch_table.rs` (hand-maintained now) and `patches.rs`; the C tables in `runtime/game_addresses/` stay the source of the addresses |
| `version_map.py` | `skytools version-map` (output identical to the Python tool on the real 1.0.0 and 1.0.1 builds) |
| `log_triage.py` | `skytools log-triage` (identical output on real logs; HTTP through `curl`), run by `.github/workflows/log_triage.yml` |
| `pe_no_cfg.py`, `transients.py` | deleted: the PyInstaller bootloader and the ad-hoc image analysis they served are gone |
| every `test_*.py` (84) | `builder/crates/repotests/tests/*.rs`, one `#[test]` each (see the table in that crate's `tests/`); `make test-builder`, and `cargo test -p skyward-repotests` for the whole set |

Not ported, on purpose: `test_builder_image_parity` (its oracle `nso.py` is gone; `skyward-image` has its own synthetic-NSO
test), `test_modded_main` (its Python `patches.resolve` is gone; `builder/crates/sem/src/patches.rs` tests group skip, single
skip, short image and the stop-the-lift path), the patched-walk half of `test_sound_list` and the patch-emission half of
`test_game_addresses` (they checked the C emitter of the removed Python generator), and `test_builder_gamebuild_ll`'s
mixed-era scenarios (a Python-shaped generator without the coverage marker, the coverage-registry invalidation, the stub
Python fallback helper): `gamebuild_ll.rs` keeps the rest.

Still Python, and not this repo's: the randomizer's seed generator is a third-party program shipped frozen
(`tools/linux/Containerfile`, `release*.yml`, `build_deps*.sh` fetch a CPython for it), and a few container/CI package
lists name `python3` for build tools (SDL, shaderc, the FSR build). The mixed-era Python fallback hook in
`skywardgen` (`SKYWARDGEN_PY`, `skywardgen-py`) and the coverage registry (`builder/coverage.tsv`) are gone: every
discovered function is a lift candidate, and a function the Rust lifter cannot lower fails generation naming it.
