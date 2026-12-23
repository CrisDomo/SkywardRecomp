# Third-party notices

SkywardRecomp is derived from [LAS Recomp](https://github.com/peiikai/LASRecomp) (MIT, Peiikai) and its upstream projects.
Each component below keeps its own license file inside the repository.

| Component | Path | License |
|---|---|---|
| LAS Recomp (base of this project) | repository root, `runtime/`, `tools/` | MIT, see `LICENSE` |
| nxnative runtime / MacNativeGames target layer | `runtime/`, `ss-reference/` | MIT (see `ss-reference/COPIES-mac-port.md`) |
| Ryujinx shader translator sources | `third_party/ryujinx/` | MIT |
| Dear ImGui | `third_party/imgui/` | MIT |
| SMAA | `third_party/smaa/` | MIT-style, see `third_party/smaa/LICENSE.txt` |
| RenderDoc in-application API header | `third_party/renderdoc/` | MIT |
| ReShade FX (parser, preprocessor and SPIR-V generator, Patrick Mours; upstream commit 7bf9de8b) | `third_party/reshade_fx/` | BSD-3-Clause, see `third_party/reshade_fx/LICENSE.md` |
| ReShade FX runtime (ported from Longshot's `fx_*` files, same author) | `runtime/nvn/vulkan/reshade/` | MIT |
| Starter ReShade set: Glamarye Fast Effects (Robert Jessop), Deband (Niklas Haas), CAS (AMD, ported by SLSNe / Marty McFly); `ReShade.fxh` / `ReShadeUI.fxh` and two presets written for this project | `third_party/reshade_defaults/` (shipped as `reshade-defaults/`) | MIT, each shader keeps its own copyright and license text; see `third_party/reshade_defaults/NOTICES.md` |
| libarchive (7z/rar mod unpacking, linked) | `-larchive` | BSD-2-Clause |
| Rust crates linked into the native Linux app by `builder/crates/runtime` (the downloader): ureq, rustls, rustls-webpki, rustls-platform-verifier, ring, md-5 and what they use | not in the repository: pinned in `builder/Cargo.lock` | MIT, Apache-2.0, ISC and BSD-3-Clause (subtle) |
| dav1d (AV1 video decoding on the CPU; linked through FFmpeg's `libdav1d` decoder) | not in the repository: `tools/*/build_deps*.sh` fetch the pinned release | BSD-2-Clause, shipped as `dav1d-COPYING` |
| AMD FidelityFX SDK FSR API headers (v2.4.0) | `third_party/fidelityfx/` | MIT, see `third_party/fidelityfx/LICENSE.md` |
| AMD FidelityFX SDK v2.4.0 signed DLLs (`amd_fidelityfx_loader_vk.dll`, `amd_fidelityfx_upscaler_vk.dll`, shipped in the Windows x64 release) | not in the repository: `tools/fetch_fsr.sh` | AMD's binary redistribution license, shipped as `AMD-FidelityFX-LICENSE.md` |
| fsr4up-vk (Austin; commit `bef0104`, built into the native FSR 4 library for Linux x86-64) | not in the repository: `tools/build_fsr_native.sh` fetches it by commit | MIT; the library embeds AMD's shaders and data taken from AMD's DLL (AMD's MIT license), and its release carries `FSR4-NOTICES.md` |
| NVIDIA DLSS SDK v310.9.16 (static NGX loader linked; `nvngx_dlss.dll` / `libnvidia-ngx-dlss.so` shipped in the Windows x64 and Linux x86_64 releases) | not in the repository: `tools/fetch_ngx.sh` | NVIDIA RTX SDKs license, shipped as `NVIDIA-DLSS-LICENSE.txt` |
| RenHDrum `recomp-c` bridge and C header (Three-Dola; with a POSIX port) | `runtime/renhdrum/` | MIT OR Apache-2.0 (MIT used), see `runtime/renhdrum/LICENSE-MIT` |
| RenHDrum v0.7.2 prebuilt library (`renhdrum.dll` / `librenhdrum.so`, embedded in the Windows x64 and Linux x86-64 exe) | not in the repository: `tools/fetch_renhdrum.sh` (sha256 pinned) | MIT OR Apache-2.0 (MIT used), shipped as `RenHDrum-LICENSE.txt` |
| Fonts (BIZ UDPGothic, Baloo 2, DejaVu) | `third_party/fonts/` | SIL OFL / Bitstream Vera, see the font folders |

No Nintendo code, assets, fonts, keys or game data are included in this repository.
