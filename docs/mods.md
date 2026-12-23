# Mods

Texture and model mods load in game. Nothing below is shipped here; each is its author's work, and you get it from their
page.

- **[Henriko Magnifico](https://www.henrikomagnifico.com/zelda-skyward-sword-4k):** the 4K texture pack and the ReShade
  presets (see Texture packs below).
- **[Linkle of the Sky](https://gamebanana.com/mods/646616)** by Natalie_Inkwell: Linkle's model in place of Link's. The
  Mods page installs it in one click.

## Mods with game code (experimental)

A mod whose folder holds `exefs/main` (the game's own code, patched, as randomizers make) can be installed too. The Mods
list marks it "Game code mod". Switching one on or off makes the game code build again once, as the start screen says,
because the code is built on your PC from that file. Only one such mod can be on at a time, its `main` must be for the
game version you have. It may carry a patched `main` and `sdk` and one module of its own (`subsdk8` and the like, placed in
memory where the patched `main` expects it). A mod that replaces `rtld`, `subsdk0` or `subsdk1` is refused. Install it with
**From Folder** on the Mods page.

Two examples:

| | |
|---|---|
| ![Character model mod](media/mod-2b.png) | ![Character model mod](media/mod-cj.png) |

## Texture packs (Vulkan, experimental)

Download the pack from its author's page. The **Mods > Textures** tab links Henriko Magnifico's 4K pack in its
**Get the 4K pack** row; the app never downloads, bundles or ships a pack.

Open **Mods > Textures** on the start screen, press **Install from zip...** or **Install from folder...** and pick what you
downloaded. The whole download is fine: the launcher looks through it and keeps the texture files, so you don't have to
find the textures folder yourself. Restart the game afterwards. The log shows a `[texpack] N pack file(s) in ...` line,
then `[texpack] replaced ...` lines as textures swap in.

**Replace textures** turns replacement on or off. **Size cap** sets the largest uploaded image (Full, 2048 or 1024);
lower sizes save VRAM. Each installed pack has its own enable toggle, **Open folder** and **Remove**. The switch and the
cap apply at the next launch. Texture packs need the Vulkan renderer: they're experimental and don't load with Metal
yet.

Power users can skip the launcher. Put DDS or PNG files in `textures/` under the data root (next to `extracted/` and
`save/`); subfolders are scanned too. Filenames follow Kenji-NX: `<prefix>_<32 hex XXH3-128>_<w>x<h>x<d>.dds`, for
example `tex2d_99aa06d3014798d86001c324468d497f_1024x1024x1.dds`. A PNG is found by its hash and uploaded at the
pack's size (a smaller PNG stays at the game's size), with mips from the pack or resampled from level 0; the size cap
clamps it. A DDS uploads block for block at its own size, so its dimensions must be a power-of-two multiple of the game
texture's. Only BC1, BC3, BC5 and BC7 files matching the game texture's format are used; depth textures are never
replaced. The first 20 replacements are logged as `[texpack] replaced <texture> with <file>`, then the total at exit; a
missing file or a wrong format is logged once and the game texture is kept. Kenji-NX's level/slice form (`..._0x0.dds`)
is accepted too.

### ReShade presets (Vulkan, experimental)

The Henriko download also carries ReShade presets and their shaders. The same **Install from zip...** or **Install from
folder...** step copies them into `reshade/` under the data root; nothing from the download is bundled with the app.
The app itself ships a small MIT-licensed starter set (the **SkywardRecomp_Subtle** and **SkywardRecomp_Glamarye**
presets with the shaders they use: Deband, CAS and Glamarye Fast Effects), copied into `reshade/` the first time it runs
and never over a file you have. Its authors and licenses are in `reshade/NOTICES.md`.
Open **Mods > Shaders** on the start screen, switch **Post-processing** on and pick a preset by its file name. It applies live,
on the game picture only, so the menu and on-screen text are never graded. The line under the switch reports what
compiled and names any technique that failed. It's off at every launch and needs the Vulkan renderer; Metal has no
post-processing yet.

