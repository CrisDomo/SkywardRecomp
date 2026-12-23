<h1 align="center"><img alt="SkywardRecomp" src="docs/media/logo.svg" height="56"></h1>

Static recompilation of *The Legend of Zelda: Skyward Sword HD* (Switch, v1.0.0 and v1.0.1) into a native
app with a Vulkan renderer (Metal on macOS). Derived from [LAS Recomp](https://github.com/peiikai/LASRecomp).

<a href="https://recomplauncher.com/game/skywardrecomp"><picture><source media="(prefers-color-scheme: dark)" srcset="https://recomplauncher.com/assets/press/launcher/badge-light.svg"><img alt="Get it on RecompLauncher" src="https://recomplauncher.com/assets/press/launcher/badge-dark.svg" height="48"></picture></a>

<a href="https://ko-fi.com/ramaas8"><img alt="Support on Ko-fi" src="https://ko-fi.com/img/githubbutton_sm.svg" height="32"></a>
<a href="https://github.com/sponsors/Ramasanjaya22"><img alt="Sponsor on GitHub" src="https://img.shields.io/badge/Sponsor-GitHub-EA4AAA?logo=githubsponsors&logoColor=white&style=for-the-badge" height="32"></a>
<a href="https://recompedia.com"><img alt="Listed on Recompedia" src="https://img.shields.io/badge/Listed_on-Recompedia-1F6FEB?style=for-the-badge" height="32"></a>

> **Unofficial fan project, not affiliated with or endorsed by Nintendo.** This repository and its downloads contain **no**
> game code, assets or keys. You need your own legally obtained copy of the game; the app builds the game code on your PC.

[![Watch the demo on YouTube](docs/media/thumbnail.jpg)](https://youtu.be/9IO_0E08EZA)

## Features

- **Randomizer:** a new game of shuffled items, dungeons and entrances in one press.
- **Mods:** a built-in browser and installer, Linkle of the Sky and older character models included.
- **4K textures and ReShade:** Henriko Magnifico's pack and presets.
- **Sharper and faster:** 30 to 120 fps or unlocked, up to 4x resolution, 21:9 ultrawide, AMD FSR 1 / 3.1 / 4, NVIDIA DLSS / DLAA.
- **Play your way:** controller with gyro, or keyboard + mouse with mouse-drawn sword strikes.
- **Runs on older PCs:** AVX1 CPUs are supported (see below).

## How to play

Download from **[Releases](https://github.com/Ramasanjaya22/SkywardRecomp/releases/latest)**:

| System | File | Then |
|---|---|---|
| Windows x64 | `*-windows.zip` | unzip, run `SkywardRecomp/skywardrecomp.exe` |
| Linux x86_64 / aarch64 | `*.AppImage` | `chmod +x`, run |
| Windows ARM64, macOS (Apple Silicon) | `*-windows-aarch64.zip`, `*.dmg` | experimental |

On the start screen, choose your copy of *Skyward Sword HD*, **1.0.0 base game** (`01002DA013484000`, `v0`):

- an `.nsp`, `.xci`, `.nup`, `.dnsp` or `.dxci`, or
- a folder with its `exefs` and `romfs`.

The first setup builds the game code and takes a few minutes. You need a GPU with Vulkan 1.3 (Metal on macOS).

- **RecompLauncher:** install SkywardRecomp there and it sets everything up and keeps it updated
  ([`recomplauncher.json`](recomplauncher.json)).
- **AVX1 CPU** (no AVX2, such as Sandy / Ivy Bridge): choose **Settings > Game > CPU baseline > AVX1** *before* setting
  the game up.
- **Without a window:** `skywardrecomp --prepare --game=<copy>`, then `skywardrecomp --play`.

Full guide: [docs/SETUP.md](docs/SETUP.md). Saves and transfers: [docs/saves.md](docs/saves.md).

## Randomizer (experimental)

Open **Mods > Randomizer** on the start screen (or F1 in game). It uses
[sshd-rando](https://github.com/mint-choc-chip-skyblade/sshd-rando), needs the game's **1.0.1 update**, and works on
your own files.

1. Pick a style: **Beginner, Classic, Adventure** or **Chaos**.
2. Press **Create my game**. The first time it downloads the randomizer (about 100 MB) and prepares about 3 GB of files.
3. Play. Your normal saves are not touched: each randomized game keeps its own.

**Customize** has every generator option, share codes let a friend play the same world, and there is an Archipelago
connection for tools. Details: [docs/randomizer.md](docs/randomizer.md).

## Mods

Open **Mods** to browse, download and switch mods on. Nothing below is shipped here; each is its author's work.

- **[Linkle of the Sky](https://gamebanana.com/mods/646616)** by Natalie_Inkwell installs in one click. Character mods
  such as Twilight Princess Link, Hero of Time and Capless work too.
- **[Henriko Magnifico's 4K textures](https://www.henrikomagnifico.com/zelda-skyward-sword-4k)** and ReShade presets:
  download from the author, then **Install from zip** under **Mods > Textures**.
- Your own: **From Folder** on the Mods page, including mods with patched game code.

| | |
|---|---|
| ![Character model mod](docs/media/mod-2b.png) | ![Character model mod](docs/media/mod-cj.png) |

Details: [docs/mods.md](docs/mods.md).

## Screenshots

| | |
|---|---|
| ![Skyloft field](docs/media/screenshot-1.png) | ![Skyloft bell](docs/media/screenshot-2.png) |
| ![Fighting a Deku Baba in Faron Woods](docs/media/shot-baba-fight.jpg) | ![Faron Woods meadow](docs/media/shot-pouch-meadow.jpg) |

## More

- **Settings:** F1 in game, or on the start screen.
- **Controls:** [keyboard + mouse and Wii Remote](docs/controls.md).
- **DLSS and FSR:** press **Install** under the switch in Settings > Graphics ([details](docs/upscalers.md)).

## Legal

- Code in this repository: MIT, see [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).
- The license does not cover Nintendo's game or trademarks.
- The start screen background is fan artwork, not official Nintendo art (since v0.9.1). The characters in it belong to Nintendo.
- Do not open issues or PRs containing game files, keys, extracted data or instructions for obtaining them.

## Credits

SkywardRecomp stands on the work of these projects. Thank you.

- **[LAS Recomp](https://github.com/peiikai/LASRecomp)** by Peiikai: the base of this project (recompiler pipeline,
  runtime, HLE services, Vulkan backend). MIT.
- **[sshd-rando](https://github.com/mint-choc-chip-skyblade/sshd-rando)**: the Skyward Sword HD randomizer behind the Randomizer page; downloaded by the app when you use it, not bundled.
- **nxnative** and **MacNativeGames**: the runtime and target layer that LAS Recomp builds on (see
  `ss-reference/COPIES-mac-port.md` for exact sources). MIT.
- **Ryujinx**: Maxwell shader translator sources (`third_party/ryujinx`). MIT.
- **[Kenji-NX](https://git.ryujinx.app/projects/Kenji-NX)**: texture-pack filename scheme and XXH3-128 identity (`runtime/nvn/xxh3_128.c`). MIT.
- **[Dear ImGui](https://github.com/ocornut/imgui)** by Omar Cornut. MIT.
- **[SMAA](https://github.com/iryoku/smaa)** by Jorge Jimenez et al.
- **[NVIDIA DLSS](https://github.com/NVIDIA/DLSS)**: the DLSS / DLAA upscaler; its runtime (`nvngx_dlss.dll`,
  `nvngx_dlssg.dll`, `libnvidia-ngx-dlss*.so.*`) is downloaded by the player, not bundled; it is under NVIDIA's license.
- **[AMD FidelityFX SDK](https://github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK)**: the FSR 3.1 / 4 upscaler; the Windows x64
  build loads the player's signed `amd_fidelityfx_*_vk.dll` (downloaded separately, under AMD's license). On Linux x86_64 the
  start screen installs a native library built from that DLL with **[fsr4up-vk](https://github.com/auz466/fsr4up-vk)** by
  Austin (MIT; `tools/build_fsr_native.sh`, published on its own release by `.github/workflows/fsr-native.yml`).
- **[RenHDrum](https://github.com/trzz1214/RenHDrum)** by Three-Dola: Switch HD Rumble for Pro Controller, DualSense and Xbox pads;
  the Windows x64 and Linux x86_64 builds embed its prebuilt library (v0.7.2, MIT OR Apache-2.0; `RenHDrum-LICENSE.txt`).
- **[RenderDoc](https://renderdoc.org)** by Baldur Karlsson: used for GPU capture debugging.
- **[libnx / switchbrew](https://github.com/switchbrew/libnx)**: Switch OS structures and service references.
- **BIZ UDPGothic, Baloo 2, DejaVu** fonts: see `third_party/fonts/`.
- **[dav1d](https://code.videolan.org/videolan/dav1d)**: the CPU AV1 video decoder (BSD-2-Clause), linked through FFmpeg for
  the optional AV1 movie video setting.
- **[SDL_GameControllerDB](https://github.com/mdqinc/SDL_GameControllerDB)**: the gamepad mappings for the Mayflash DolphinBar
  (`runtime/dolphinbar_map.h`; zlib licence, Copyright (C) 1997-2025 Sam Lantinga).
- **[Kenney's Cursor Pack](https://kenney.nl/assets/cursor-pack)** by Kenney. CC0: the in-app mouse cursor (`runtime/ui/assets/cursor.png`).

Not affiliated with any of the above or with Nintendo.

## Support

SkywardRecomp is free and always will be. If it is useful to you, you can buy me a coffee:

- Ko-fi: <https://ko-fi.com/ramaas8>
- GitHub Sponsors: <https://github.com/sponsors/Ramasanjaya22>

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).
