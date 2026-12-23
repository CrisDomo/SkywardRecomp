# Releasing SkywardRecomp

A release is a pushed tag. `.github/workflows/release-auto.yml` then tests, builds the Windows zip and the Linux
AppImages, checks the packages, and publishes them on a GitHub release with a `SHA256SUMS` file and notes. No manual step.

## Cut a release

1. **Bump the version** in one place: `#define LARECOMP_VERSION "v0.8.2"` in `runtime/ui/launcher.mm`. The Makefile,
   the package scripts and the file names read it from there. The new value must not be an existing tag
   (`git tag`; `v0.8.1` is taken).
2. Merge that change to `main` (PR). A real release is only built from a commit on `main`, so everything merged
   before it - including the UBSan fix `8a58be68` - is in the files.
3. Tag the merge commit and push the tag:
   ```
   git checkout main && git pull
   git tag v0.8.1
   git push origin v0.8.1
   ```
4. Watch *Actions -> Release (auto)*. When it is green the release is live (marked *latest*) with:
   `SkywardRecomp-v0.8.1-windows.zip`, `...-windows-aarch64.zip` (Windows ARM64, experimental),
   `...-linux-x86_64.AppImage`, `...-linux-aarch64.AppImage`, `...-macOS.dmg` (unsigned), `SHA256SUMS`, and notes
   (the merged PRs since the previous release, the download table, the checksums).

## What the workflow does

| Job | What |
|---|---|
| `check` | tag == `LARECOMP_VERSION` at the commit (else it fails with the two values); the commit is on `main`; an existing tag points at this commit; the Makefile still has `-fno-sanitize=undefined` |
| `tests` | `builder/crates/repotests/tests/ctests.rs`, `builder/crates/repotests/tests/gamebuild_resume.rs`, `builder/crates/repotests/tests/native_tests.rs`, `builder/crates/repotests/tests/native_tests.rs`, `builder/crates/extractor/tests/` (the 1.0.1 update merge) in the CI container |
| `windows` | the same tests under MSYS2 (real junctions), `make dist`, no-game-code scan, package smoke check, then 0.9.0's own updater over 0.9.0's package (`tools/test_update_from_090.sh`) |
| `windows-arm64` | native `windows-11-arm`: `make ARCH=aarch64 dist`, `skytools arm64-pe-audit` on the app, helpers and the whole package, smoke check (also required to publish) |
| `linux` (x86_64 + aarch64) | `make appimage`, no-game-code scan, package smoke check on the unpacked AppImage |
| `macos` | GitHub-hosted `macos-15`: `make deps`, `make dmg`, no-game-code scan (also required to publish) |
| `publish` | only when all of the above passed: `SHA256SUMS`, generated notes, `gh release create` |

The package smoke check is `tools/smoke_package.sh`: the shipped generator starts, and the shipped `zig` compiles the
shipped `gamelib-src/` with the Makefile's `GENFLAGS` and leaves no `__ubsan_handle_*` in the objects. It needs no game
files and no GPU. A run with the game files stays on the
maintainer's machine; CI cannot have the files.

If any job fails, nothing is published. The release notes are `docs/release-notes/<tag>.md` when it exists, else the merged pull requests.

## Re-run, dry run, other starts

- **Re-run** a failed release: *Actions -> Release (auto) -> Run workflow*, `tag` = the tag (or "Re-run failed jobs" on
  the run). If the release exists, its files are replaced (`--clobber`) and the notes rewritten.
- **Build every package of a branch without a tag or a release:** `gh workflow run release-auto.yml --ref <branch> -f tag=ci-test-<anything> -f publish=false`; the files are the run's artifacts.
- **Dry run** of the workflow itself: push a tag `ci-test-<anything>` on the commit to try (works from any branch), or, once the file is on `main`, run it with `tag` = `ci-test-<anything>` and `ref` = a branch. The tag may
  differ from `LARECOMP_VERSION`, need not be on `main`, and the release is a *prerelease*, not *latest*. `test-*` tags
  are prereleases too. Delete the test release and tag afterwards.
- **A release made by hand** on GitHub (tag = `LARECOMP_VERSION`): the workflow attaches the files and appends its notes
  below yours. One that already has a Windows zip is left alone.

## Before publishing: players on older versions

The update button of an installed version is code you can no longer change. Before a tag goes out:

- **No newer-looking release with its own `SHA256SUMS`.** v0.9.0 takes the first `SHA256SUMS` in the releases list, whatever release it belongs to. Delete `ci-test-*` releases (and their tags) before you tag, and after publishing check that the new release is first in `https://api.github.com/repos/Ramasanjaya22/SkywardRecomp/releases`.
- **Windows updates copy the new zip over the old folder** (v0.9.0: `robocopy /E`): files a version no longer ships stay. Test an update over the previous release's folder, not only a fresh unzip (0.9.0's `zig/` was once used instead of the new `zig.7z`: no game code).
- Publishing is what offers the update: every release tagged `v*` is shown to older versions at once, prereleases too. `ci-test-*` and `test-*` tags are never offered.

## Rules

- Never put game files, keys (`prod.keys`) or credentials in the repo or in a release; both build jobs scan for game
  code and fail.
- The workflow needs the `skywardrecomp-ci` image on `ghcr.io` (built by `ci-image.yml`) for the `tests` job.

## RecompLauncher

`recomplauncher.json` (repo root) is what [RecompLauncher](https://recomplauncher.com/sdk) reads to install and start the game. It ships in every release: next to the exe in the Windows zip, at the AppDir root of the AppImages (`make dist`, `tools/linux/package.sh`), and `tools/smoke_package.sh` fails a package without it. It starts the game with `LARECOMP_DATA_ROOT={data}`, so saves, settings and the game files built from the player's copy live in RecompLauncher's data folder (the start screen's "change data folder" is then off). Check it against the schema after editing: https://recomplauncher.com/schema/recomplauncher.json
