# Building SkywardRecomp on Windows (x86-64 and ARM64)

Status: x86-64 is part of main and runs the game on Vulkan. Windows ARM64 is experimental: it cross-builds from x64
with `aarch64-windows-gnu`, and has not been validated on a Snapdragon X device. `make dist` packages the release zip.

## One-time setup
Run in PowerShell from the repo root:

    powershell -ExecutionPolicy Bypass -File tools\setup_windows.ps1

This installs MSYS2 (UCRT64: clang, lld, make, SDL3, FFmpeg, Vulkan loader + headers, shaderc, Vulkan Memory
Allocator, validation layers) and switches the clone to LF line endings.

## Build
From an MSYS2 UCRT64 shell, or Git Bash with MSYS2 first on PATH:

    export PATH="/c/msys64/ucrt64/bin:/c/msys64/usr/bin:$PATH"
    make gen        # once: recompile the game from extracted/exefs (your own game files; see the start screen)
    make -j         # -> build/skywardrecomp.exe and the game code library build/skywardgame.dll

Without `generated/` only the app is built: the start screen builds the game code itself when you set up the game
files (as for players), given the generator and the compiler (`make gen-helper`, `tools/fetch_zig.sh`).
`make runtime-objs` compiles the runtime only (quick check).

Run from a shell that has `C:\msys64\ucrt64\bin` on PATH (SDL3, FFmpeg, Vulkan, shaderc DLLs).

NVIDIA DLSS / DLAA (optional, RTX GPUs, x86-64): `tools/fetch_ngx.sh` downloads NVIDIA's DLSS SDK at its pinned
release into `build/ngx-sdk` (not committed: NVIDIA's license). Then `export LARECOMP_NGX_SDK=$(cygpath -m build/ngx-sdk)`
before `make` to compile the engine in. The DLLs are not shipped in the zip: players put `nvngx_dlss.dll` /
`nvngx_dlssg.dll` beside the exe or in the data folder themselves. AMD's FSR DLLs likewise stay out of the zip.

## Windows ARM64 (experimental, cross-built from x64)

The build uses clang's `aarch64-windows-gnu` target and an ARM64 dependency prefix (`SYSROOT`) with the MinGW-w64
CRT, headers and import libraries from MSYS2's `clangarm64` repo. The x86-64 install above is left untouched;
`tools/setup_windows_arm64.sh` downloads the ARM64 packages into `build/win-arm64-sysroot/`. The generator
and the helper executables stay x86-64: they produce C for the target CPU (`--simd=asm`) but run on the build machine.

    tools/setup_windows_arm64.sh                       # local prefix, no system pacman changes
    export PATH="/c/msys64/ucrt64/bin:/c/msys64/usr/bin:$PATH"
    make ARCH=aarch64 SYSROOT=$PWD/build/win-arm64-sysroot/clangarm64 -j   # -> build/aarch64/skywardrecomp.exe
    make ARCH=aarch64 runtime-objs                     # quick compile check

## Native ARM64 CI (build/package only)

`.github/workflows/ci-arm64.yml` runs on the native `windows-11-arm` GitHub-hosted runner (workflow_dispatch only
until validated). It verifies the host is ARM64, builds the app, helpers and LGPL FFmpeg prefix natively, runs
`make dist ARCH=aarch64`, audits every PE binary, smoke-checks the shipped generator and Zig, and uploads the ZIP,
checksums, architecture report and build manifest. It does **not** prove gameplay: game code is built by the player
from their own game files, and no runtime log is fabricated.

Limits while experimental: the exe has no icon resource (MSYS2 windres cannot emit ARM64 COFF), CPU timing uses
`GetThreadTimes` (15.6 ms grid, no x64 TSC path), and `make dist` needs a separate LGPL FFmpeg prefix at
`build/deps-win-aarch64/` — it refuses to package a mixed-architecture zip. That prefix is built locally from
FFmpeg 9.0.2 with `--arch=aarch64 --target-os=mingw32 --enable-cross-compile --toolchain=llvm`; its four DLLs are
ARM64 and LGPL-only. A native ARM64 host is required for the PyInstaller helpers and for `tools/zig_slim.sh`, which
runs the ARM64 `zig.exe`; the x64 host can still cross-build the app itself. Game code uses Zig 0.17.0's
`aarch64-windows` archive; fetch it on the device with `ZIG_TARGET=aarch64-windows tools/fetch_zig.sh`.

## Package
    make gen-helper     # the game code generator without Python (build/helper/skywardgen)
    tools/fetch_zig.sh  # the compiler the start screen builds the game code with (build/zig)
    make dist           # -> build/dist/SkywardRecomp-<version>-windows.zip (no game code inside)

The zip's `SkywardRecomp/` folder holds `skywardrecomp.exe` (icon from `docs/icon/icon.ico`, via windres),
the generator helpers and the MSYS2 DLLs. No installer: game files, saves and settings are kept next to the exe, so
the folder must be writable (the app says so and quits if it isn't, e.g. under Program Files). A source checkout
with `extracted/` in the starting folder keeps using that folder instead.

RecompLauncher is an external app: this repository ships only `recomplauncher.json`, which tells it to start
`skywardrecomp.exe` and build the game code from the player's own files. No launcher executable is built or bundled
by this repo, so an ARM64 launcher binary is out of scope here.

## Differences from macOS
- Guest window 0x70_0000_0000..0x73_2000_0000 is reserved with VirtualAlloc and committed per region
  (kernel regions, modules, HLE heap); stray first touches are committed by a vectored exception handler.
- AArch64 FP/SIMD instructions are lowered to C (`skywardgen --simd=c`, the default on non-arm64 hosts) or passed
  through as inline asm (`--simd=asm`, used for ARM64 targets) instead of the x86-64 C path.
- Renderer: Vulkan (runtime/nvn/vulkan) instead of Metal; shaders are translated to GLSL and compiled with
  shaderc. macOS keeps Metal.
- Seed switches and "Title screen" reboot the game in place on both (runtime/main.c); the only re-exec left is
  the startup retry when the guest window is taken, which on Windows starts a new process and exits.

## Tests
- `tools/test_translate.sh`: shader translator fuzz (MSL output unchanged, GLSL compiles and validates).
- `tools/test_vk_pipelines.sh`: fuzzed shaders through the backend's compile/reflection into real pipelines.
- `LARECOMP_VK_VALIDATION=1` with `VK_ADD_LAYER_PATH` pointing at `C:\msys64\ucrt64\bin`: Khronos validation layer.
- Run test windows directly, not under MSYS `timeout` (it stalls the window).
