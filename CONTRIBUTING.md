# Contributing to SkywardRecomp

Thanks for wanting to help! Bug reports, randomizer logic fixes, testing on different hardware and code
contributions are all welcome.

> [!NOTE]
> This project is developed mostly with AI (see the README). Contributions written by hand, with AI assistance or
> anything in between are equally welcome - what matters is that a change works, is tested, and follows the rules
> below.

If you work with a coding agent, point it at [AGENTS.md](AGENTS.md) too.

## The one hard rule: no Nintendo files

Nothing owned by Nintendo may ever be committed or attached to an issue or pull request:

- no copies of the game in any form
- no extracted game files (`extracted/`), no generated code (`generated/`), no fonts (`.bfttf` / Switch `.ttf`)
- no game assets of any kind: textures, models, music, text, level files - also not "just one file for testing"

Pull requests that include Nintendo files can't be merged. Screenshots and short clips of the game in bug reports are fine.

## Reporting bugs

Report bugs as a [GitHub issue](https://github.com/Ramasanjaya22/SkywardRecomp/issues). Please include:

- your platform (macOS / Windows / Linux), hardware (CPU, GPU) and window size / aspect ratio
- what you did, what happened, and what you expected
- for randomizer problems: the **seed ID** (Randomizer tab, Copy button), the settings, and where you got stuck
  (area / room, which items you had). A seed ID reproduces the exact seed on the same SkywardRecomp version.
- a screenshot or short clip if it's visual
- the log: `skywardrecomp.log` in the data folder (see "Where files live" in the README), always the latest run - or if
  the problem was in an earlier run, that run's `skywardrecomp-backup-*.log` (by date modified)

## Which branch to work from

Base your branch on `main` and open your pull request against it. Before you start, and again before opening the
pull request, check what's already on `main`: the fix or feature you have in mind may already be there or in
progress. Rebase onto it if it has moved since you branched.

## Building

See the README's "Building from source" for macOS and [docs/BUILD-windows.md](docs/BUILD-windows.md) for Windows.
In short: set up your own game files (v1.0.0, or v1.0.1 from the base + update .nsp) on the start screen, `make gen` once to recompile the game code from
them, then `make -j10`.

## More documentation

- [docs/architecture.md](docs/architecture.md): how the parts fit together, from the game files to the renderer
- [docs/debug-hooks.md](docs/debug-hooks.md): the `LARECOMP_*` environment variables for testing and debugging
- [docs/vulkan-gpu-defaults.md](docs/vulkan-gpu-defaults.md): Vulkan settings that differ per GPU, and their switches
- [docs/save-format.md](docs/save-format.md): the save file layout and checksums

## Project layout

- `builder/` - the recompiler and the repo's tools, in Rust. `crates/skywardgen` translates the game's executables
  (generated code is never committed); code patches applied while generating are in `crates/sem/src/patches.rs`, and
  every patch site checks the original instruction word, so a wrong address fails loudly instead of silently.
- `runtime/game_addresses/` - the game's addresses, one table per game version: `versions.h` lists the versions
  by the main program's build ID (1.0.1 and 1.1.0 share one), `patches_<version>.h` holds the addresses used by the
  patch generator (part of the game-library identity) and `runtime_<version>.h`
  the runtime-only ones (adding one does not invalidate generated code). Every version has the same names. The
  generator and the runtime pick the table by build ID (unknown IDs are refused); runtime code reads an address as
  `GA(NAME)`. Add a name to `*_v1_0_0.h`, then regenerate the others with ``skytools version-map`` (it maps code
  addresses through identical functions and refuses anything it can't map). Guest memory layout constants and
  object field offsets are separate. Instruction checks still guard patch sites.
- `runtime/` - the host side:
  - `kernel.c`, `loader.c`, `services/` - the Switch OS replacement
  - `hle/` - replacements and features (door jumps, keysanity, pots / bushes, souls, warps, input, ...)
  - `nvn/` - the graphics layer: command recording (`cmdbuf.c`), Metal (`renderer.m`, `metal.m`) and Vulkan
    (`vulkan/`) backends, the shader translator (`maxwell/translate.c`)
  - `ui/` - the ImGui overlay menu and the start screen

## Testing your change

- Build cleanly on your platform (`make -j10`). If you touch shared rendering code, say which backend you tested -
  a Metal change usually needs a Vulkan counterpart and the other way round.
- Test in game, and look at the result: a fix isn't verified until you've seen it work.
- Scripted test runs: `tools/shot.sh <frame> [seconds]` runs the game with `LARECOMP_*` environment hooks (scripted
  input, warps, seeds, scratch saves via `tools/fresh_save.sh`) and saves a screenshot. Many debug hooks are
  documented where they're defined - grep for `getenv("LARECOMP_`. Test runs use a scratch copy of the settings
  file; give them a scratch save folder too (`LARECOMP_SAVE_DIR`) so your own saves stay untouched.
- State that belongs to a seed must be reset when the player switches seeds in place: use an `RT_ON_RESET` hook
  (see `runtime/hle.h`).
- For an automated Vulkan validation run, set `LARECOMP_VK_VALIDATION_STOP=1`. This requires the Khronos validation
  layer and its debug callback, and exits with a failure status on the first validation error. Warnings continue.
  `LARECOMP_VK_VALIDATION=1` keeps the existing best-effort, log-only behavior.

Run the Rust tests from the repository root:

```
cargo test --release --manifest-path builder/Cargo.toml --workspace
```

For address-table changes, `-p skyward-repotests --test game_addresses` checks that every version has the same names
and that no address is left outside the tables, without game files. With `SKYWARD_GAME_V1_0_0=<folder>` and
`SKYWARD_GAME_V1_0_1=<folder>` (your extracted game files) it also checks every RomFS file against the version's list.

Build-cache regression tests use synthetic inputs and the production scheduler:
`-p skyward-repotests --test native_tests` and `--test gamebuild_resume`. On Windows, also run `--test windows_only`
to check independent helper process trees, descendant cleanup and crash exit codes. `CC` / `CXX` select
the native compiler (defaults: `clang` / `clang++`). For a release smoke test,
cancel a real game-code build after some objects finish, resume it, inspect the
reused/compiled counts in the log, and launch the resulting game library.

## Code style

- No new Python: tools, tests and build glue are Rust (or bash for short glue). The repo is moving off Python
  (`docs/python-audit.md`); `tools/pyfree.sh` (CI job `pyfree`) fails on a new `.py` file or Python call. When you
  remove Python, run `tools/pyfree.sh --shrink` in the same commit.
- Match the surrounding code: its naming, structure and comment density. Comments explain *why* (what the game does,
  what an address is, which seed or bug showed the problem), not what the next line does.
- Keep randomizer and game-facing text in the game's own style: pickup messages go through the game's message box,
  not custom pop-ups; settings get short labels, not paragraphs.
- New randomizer options must keep older seed IDs loading (see the seed ID notes in `runtime/ui/rando_tab.mm`).
- A new UI colour goes into `runtime/ui/palette.h`, never a literal in a `.mm`; `builder/crates/repotests/tests/text_checks2.rs` checks the
tokens, the contrast and the type scale.

## Pull requests

- Target the current development branch (see "Which branch to work from"), not `main`.
- Keep each pull request focused on one change; small is easier to review.
- Describe what changed, why, and how you tested it (platform, seeds, screenshots).
- Don't include personal paths or information in code, comments or commit messages.

## License

By contributing, you agree that your contributions are licensed under the project's [MIT License](LICENSE).
