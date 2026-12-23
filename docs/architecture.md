# How SkywardRecomp works

A one-page map of the code. CONTRIBUTING.md lists the files and how to build and test; this explains how the parts
fit together. File names are on the current development branch.

## From the game files to a running game

1. **Game files.** The player picks a folder with their own extracted game files (`exefs/` and `romfs/`). The start
   screen (`runtime/ui/launcher.mm`) checks the game version by the main program's build ID (v1.0.0 and
   v1.0.1 are supported — the tables in `runtime/game_addresses/versions.h`) and keeps the files in the
   data folder. Nothing from the game ships with the app.
2. **Recompiling.** `skywardgen` (`builder/crates/`, Rust) turns the AArch64 code of
   `exefs/main` and `exefs/sdk` into C, one C function per game function. Indirect calls go through a lookup table
   from guest address to function (`runtime/dispatch.c`). FP and SIMD instructions become C helpers
   (`runtime/simd.h`, `simd_fp.h`) that match the Switch CPU's results, fused multiply-add included.
3. **Code patches.** While generating, `builder/crates/sem/src/patches.rs` changes or hooks specific instructions. Every patch checks
   the original instruction word first, so a wrong address or version fails the build instead of patching the wrong
   thing. A hook site calls `rt_hook()` (`runtime/hle/hooks.c`), so what a hook does can change without rebuilding
   the game code.
4. **Building on the player's machine.** In a release, the start screen runs the generator and a bundled
   compiler (zig) to build the game code library from the player's files (`runtime/gamebuild.c`). The pieces are
   cached, so an update only rebuilds what changed. In a source checkout, `make gen` and `make` do the same.
5. **Loading.** `runtime/loader.c` loads the game code library (`runtime/gamelib.c`) and binds its imports, host
   (HLE) replacements first. `runtime/romfs_build.c` lays out the game's RomFS from the player's `romfs/` folder
   without copying the data.

## The host: standing in for the Switch

- **Kernel** (`runtime/kernel.c`): threads, mutexes, condition variables, events and memory, mapped onto host
  threads and memory. Guest threads are ordinary host threads.
- **Services** (`runtime/services/`): file system and saves (`fs.c`), controllers (`hid_set.c`), audio, time,
  accounts, applet messages and amiibo, enough for this game.
- **HLE** (`runtime/hle/`): replacements for SDK functions (libc, heaps, input, movies) plus the game features that
  hook into the game's code: door jumps, keysanity, pots and bushes, warps, quality-of-life changes and the
  randomizer's runtime side.
- **Addresses**: everything that touches the game's memory or code by address reads it from the version tables in
  `runtime/game_addresses/` through `GA(NAME)`, so one source supports every game version.

## Graphics

The game draws through NVN, the Switch's GPU API, with shaders compiled for the Switch GPU (Maxwell).

1. **Recording** (`runtime/nvn/cmdbuf.c`, `objects.c`): the game's NVN calls are recorded into command lists, with
   its textures, buffers and state.
2. **Render thread** (`runtime/nvn/rqueue.c`): the lists are translated and run on a thread of our own, so the game
   can start the next frame meanwhile.
3. **Backends**: Metal on macOS (`renderer.m`, `metal.m`) and Vulkan on Windows and Linux (`runtime/nvn/vulkan/`,
   with the Vulkan Memory Allocator). Each turns the recorded commands into its own render passes, pipelines and
   draws.
4. **Shaders** (`runtime/nvn/maxwell/translate.c`): one translator turns Maxwell shader code into Metal Shading
   Language or GLSL for Vulkan. It's the most delicate part of the renderer: most GPU-specific bugs end up here.
5. **Shader preparation** (`runtime/nvn/shader_prep.c`): on first launch the game's shader variants are found in
   the player's files, translated and built into pipelines before play, so there are no compile hitches later. Only a
   list of variant records ships (`shader_variants.txt`), never shader code.
6. **Output** (`output_scale.c`, `pace.c`): resolution and dynamic resolution, the upscalers (MetalFX on Mac,
   AMD FSR 1 on Windows and Linux), SMAA, and frame pacing, including the game's own drop to 30 fps when frames
   don't fit 60.

Per-GPU defaults in the Vulkan backend are listed in [vulkan-gpu-defaults.md](vulkan-gpu-defaults.md).

**Texture packs.** The start screen's **Textures** page (`runtime/ui/textures.mm`) manages Kenji-NX packs. A pack is
a mod: its files sit flat in `<data root>/textures/`, the list of files moves to the `mods/manifests/<name>.files`
sidecar, and turning the pack off moves those files to `mods/off_<name>/`. Replacement is Vulkan only:
`runtime/nvn/texpack_packs.c` finds a file by the texture's XXH3-128 hash, and `runtime/nvn/vulkan/textures.c`
uploads a PNG at the pack's size, clamps it to the size cap, and skips the lookup when the switch is off. Nothing
from a pack ships with the app, and the launcher never downloads one.

**ReShade presets.** The start screen's **Visuals** page (`runtime/ui/visuals.mm`) picks one of the player's own
ReShade presets. `runtime/reshade_import.c` keeps them under `<data root>/reshade/{presets,shaders,textures}`: a
texture-pack install also stages a dropped bundle's `reshade-shaders/` and every root `.ini` whose first line holds
`Techniques=`. The runtime (`runtime/nvn/vulkan/reshade/`, Vulkan only) compiles the `.fx` files with the vendored
ReShade FX compiler (`third_party/reshade_fx`) into its own passes; it injects nothing. The app ships only a small
MIT-licensed starter set, `third_party/reshade_defaults/` (packaged as `reshade-defaults/` next to the program):
`runtime/main.c` calls `reshade_import_seed` once per start, which copies the files the player lacks into
`<data root>/reshade/` and records the set's `version.txt` in `reshade/defaults.txt`, so a deleted file stays deleted
until the version is bumped. `builder/crates/repotests/tests/reshade_fx.rs` checks that each shipped shader has its MIT text, is listed in
`NOTICES.md` and compiles. Henriko's presets and shaders are never bundled. In
`backend_present_now`, before `vk_present_draw`, the pass grades a copy of the game picture, so the menu and OSD are
never graded and the temporal upscalers (FSR, DLSS) still take their colour from the graded image. SS draws its own
HUD, text and menus into that same picture after the world's post-processing, so by default (`exec.c`
`reshade_pre_ui_after_draw`) the preset grades the game image in place right after the world's last post-processing
draw, the full-screen bloom composite, with that frame's scene depth, and the present then shows it as it is: the
game's UI, drawn later, stays ungraded too. A frame without that draw (menus with nothing behind them) is not graded.
`LARECOMP_RESHADE_PRE_UI=0` grades the copy at the present instead. Disabled, the hook
costs two atomic loads. Ported from Longshot's native ReShade runtime; added for SS's presets: R8G8B8A8 and
RG16F/R16F render targets, up to four render targets per pass, mip chains for textures that declare `MipLevels`, and
the `source = "frametime" / "framecount" / "random"` uniforms rewritten every frame. SS-specific sources: `source =
"skyward_palette"` gives the game's own distance blur / softness ranges for the current area and time of day
(`dLightEnv_c::currentSpf`, `GA(SS_LIGHT_ENV_CUR_SPF)`; x, y: softness distance and transition, z, w: blur distance and
transition) and `"skyward_palette_flags"` whether they are valid and whether the palette turns the effects off; effects
can test `SKYWARD_GAME_PALETTE`. A preset that samples DEPTH
(DRME and most Henriko presets do) starts grading when a world draw gives the frame its camera depth, not on menus.
The chosen preset and the switch's on/off state are kept in `reshade/selected.txt` and `reshade/enabled.txt` and
restored at the next start, so the player's post-processing setting survives closing and reopening the app.

## Mods

A mod is a folder of RomFS files under `<data root>/load/01002DA013484000/` (or `mods/`). `runtime/services/fs.c` reads the
enabled ones at every boot, in the order of `mods/order.txt`: a file the game has is replaced, one it doesn't have is added,
names match in any letter case, and an unpacked `x.arc` goes beside the game's `x.arc.LZ`, never in its place. When two mods
change one file, the earlier one wins.

Character mods get two helps, whichever mod it is:

- **Model repair** (`runtime/mods/linkle_repair.c`), at install and at every start: objects without vertex colours or with a
  short matrix prefix, which the game skips, are rewritten to the layout of the game's own models. The original stays beside
  the file as `.bak-linkle`.
- **Shaders**: for a material and layout the game's files hold no shader for, the game calls its own compiler (subsdk0,
  `glslc`), and the result goes through the shader translator like any other (`runtime/loader.c`, `runtime/hle/glslc.c`).

The Verified badge comes from `mods-verified.json`, written by `skytools mods-verify`.

## Menus and settings

The overlay menu and the start screen use Dear ImGui (`runtime/ui/`, `third_party/imgui`). Settings live in
`runtime/settings.c` and are saved in `skywardrecomp.ini` in the data folder. Menu text is English in the code, with
translation tables per language. Every colour in `runtime/ui` comes from `runtime/ui/palette.h`; glow, gradient text, shadows and draw-time
font scaling are not allowed, and `builder/crates/repotests/tests/text_checks2.rs` enforces it.

## Debugging

Most debug and test switches are environment variables: see [debug-hooks.md](debug-hooks.md). The log is
`skywardrecomp.log` in the data folder. A crash names the guest address (`main+0x...`), which `skywardgen sym` maps to
the game's code.
