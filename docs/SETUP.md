# Setting up SkywardRecomp

You supply your own, legally obtained copy of *The Legend of Zelda: Skyward Sword HD* (version 1.0.0, or 1.0.1 with its update package). This project contains
no game files, and does not help you obtain them.

## 1. What you need

| | |
|---|---|
| OS | Windows 10/11 (x86-64), or Linux x86-64 (glibc 2.35+; see [linux.md](linux.md), including Fedora / Bazzite) |
| CPU | x86-64 with AVX2 / FMA (about 2013 or newer); a build with `GAME_ISA=v2` runs on AVX-only CPUs (Sandy Bridge / 2011 or newer) |
| GPU | Vulkan 1.3 driver |
| Disk | about 12 GB free for the game files, plus about 2-3 GB for the compiler's work files |
| RAM | 8 GB or more; the one-time compile runs several compiler processes at once, each needs roughly 0.5-1.5 GB |
| Game | **either** the game's `.nsp` package, `.xci` cartridge image, `.dnsp` / `.dxci` or `.nup` (base game v1.0.0, plus the v1.0.1 update `.nsp` if you want 1.0.1) **or** its extracted `exefs` and `romfs` folders (1.0.0 only) |

The `.nca`, `.nsz` and `.xcz` formats and DLC `.nsp` files are not supported. The 1.0.1 update `.nsp` (title `01002DA013484800`, v65536) is only used together with the base game's package (it is a patch: the app applies it over the base game, so both are needed, in the same folder or below it, or choose the update in the window's **Update 1.0.1 (optional .nsp)** row); on its own it is skipped, with the reason shown.

## 2. Install and start

Download a release (Windows installer or Linux AppImage) and start it, or build from source:
[BUILD-windows.md](BUILD-windows.md) / [linux.md](linux.md). Nothing has to be copied by hand: the start screen sets everything up.

## 3. Point it at your game

1. Use the start screen's folder picker and choose the folder that holds your `.nsp`, `.xci`, `.nup`, `.dnsp` or `.dxci` (or your extracted `exefs` + `romfs`).
   Other files in that folder, in sub-folders, or several `.nsp` files are fine: every candidate is opened and checked, and
   the window says which one it uses and why it skipped the others (an update, a DLC, another game, a damaged file).
2. If several valid base-game packages are present, the same one is chosen every time: the one in the shallowest folder, then
   by name. Put only the one you want in the chosen folder, or pick its folder directly, to choose differently.
3. The checklist in the window shows what was found and whether anything else is needed.
4. The app extracts the game (a few minutes), then compiles the game code once on your PC (several minutes up to well over
   ten, depending on the CPU; the progress bar is shared between extraction and compiling). Compiled files are kept, so closing the app and
   starting it again resumes where it stopped.

## 4. Troubleshooting

Every failure in the window says what happened, why and what to do. The same text is in the log (`skywardrecomp.log`, and
`extract.log` for the extraction) in the data folder: the folder named in the launcher's log line on Windows (`LARECOMP_DATA_ROOT` overrides it),
`~/.local/share/skywardrecomp` on Linux.

| Message | What it means / what to do |
|---|---|
| "No game files found in that folder" | Nothing usable in the folder or below it. The window lists what it saw and why each candidate was skipped. Choose the folder that holds the `.nsp`/`.xci` or the `exefs` + `romfs` folders. |
| "Game files are packaged" | Only `.nca` / `.nsz` / `.xcz` files were found. Use the base game's `.nsp`, `.xci` or `.nup`, or its extracted folders. |
| Extraction failed (shows the last line of `extract.log`) | Read the reason the window shows. A damaged package is the usual cause (copy it again). |
| "Wrong version of the game" | Only v1.0.0 and v1.0.1 are supported. For 1.0.1 choose the folder with the base `.nsp` **and** the 1.0.1 update `.nsp` (the extracted folders of 1.0.1 aren't supported: the update is a patch that only the `.nsp` route merges). Another update, or a different game, is refused with its build ID in the message. |
| "Your game files are incomplete" | A copy that stopped partway. Copy the game files again. |
| "The game code didn't build" | The window shows the step and the compiler's **first** error (the later ones follow from it). The full log is in the data folder's build folder. Re-running resumes: finished files are kept. If the first error says out of memory or "killed", close other programs; a Linux system kills compiler processes when RAM runs out. If it names an undefined `__ubsan_handle_*` symbol, you are on a release older than the fix: update. |
| Linux: AppImage won't start | Install `fuse3`, or run it with `APPIMAGE_EXTRACT_AND_RUN=1`. |

If it still fails, report it on GitHub with `skywardrecomp.log` and `extract.log` attached.

## A `.nup`

A [`.nup`](https://github.com/a55uka/nup) is a container for game dumps: it holds the game's ExeFS and RomFS (and may hold its 1.0.1 update).
SkywardRecomp checks every file in it against the checksum the `.nup` stores, writes the game as `exefs` and `romfs` folders in the data folder, and, when the `.nup` holds the 1.0.1 update, applies it over the base game. An update in a separate `.nup` is used with a game in a `.nup`; an `.nsp` update goes with an `.nsp` or `.xci` game. A `.nup` with compressed files needs Zstandard support in the extractor; if a build lacks it, the setup says so.
