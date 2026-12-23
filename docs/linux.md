# SkywardRecomp on Linux (x86-64, aarch64)

Status: builds and runs the game on Vulkan (with your own game files) on x86-64, checked before
each release on the maintainer's machine. aarch64 is **experimental**: cross-compiled, its start screen checked under emulation,
the game itself untested on real hardware - community reports decide (see the end). `make appimage` / `make appimages`
package the release AppImages.

## Running the AppImage
    chmod +x SkywardRecomp-<version>-linux-x86_64.AppImage
    ./SkywardRecomp-<version>-linux-x86_64.AppImage

Needs: a distribution with glibc 2.35 or newer (Ubuntu 22.04, Debian 12, Fedora 36, Arch, ...), a Vulkan 1.3 driver
(Mesa RADV / ANV / NVK / Turnip / Asahi Honeykrisp, or NVIDIA's), and on x86-64 a CPU with AVX2 (2013 or newer; a build with `GAME_ISA=v2` runs on AVX-only CPUs, Sandy Bridge / 2011 or newer).
On Linux 6.7 or newer the renderer also gets page write tracking (userfaultfd + PAGEMAP_SCAN, as Windows' write watch):
its vertex cache, and textures re-checked only where the game wrote. Older kernels run without it (the log says
`[plat] no page write tracking: ...`); `LARECOMP_WRITE_TRACKING=0` turns it off.
The start screen asks for the folder with your own game files and sets them up.

Everything the app writes lives in `~/.local/share/skywardrecomp` (`$XDG_DATA_HOME/skywardrecomp`): game files (`extracted/`),
saves, seeds, settings (`skywardrecomp.ini`), shader caches, imported fonts. Started without a terminal the log is
`~/.local/share/skywardrecomp/skywardrecomp.log`, always the latest run; up to five recent runs are kept as
`skywardrecomp-backup-*.log` (from a terminal it prints there instead). `LARECOMP_DATA_ROOT=<dir>` uses
another folder.

Controllers work as on the other systems (SDL3's gamepad support, bundled): Xbox, PlayStation (DualShock 4,
DualSense), Switch Pro / Joy-Con, 8BitDo and other pads through the kernel's drivers, plugged in or paired while the
game runs; the button prompts follow the controller. For SDL's own drivers (rumble, LEDs and gyro on PlayStation /
Switch pads) the user needs access to `/dev/hidraw*`, which most distributions give with Steam's udev rules
(`steam-devices`, or Steam installed); without them the controller still works through the kernel driver. Started from
Steam with Steam Input on, the game sees Steam's virtual Xbox controller (Xbox prompts).

### Rumble: HD Rumble, and controllers that show no rumble

The Linux x86-64 build translates the game's HD Rumble with RenHDrum (embedded; [rumble.md](rumble.md)) for the Switch Pro
Controller, DualSense, Xbox pads and any other controller SDL can vibrate. The **Controls** tab, HD Rumble section, says what
it found for the controller you have.

Some controllers have a rumble motor the kernel and SDL don't drive. A GameSir G7 Pro in its HID mode (USB id `3537:6700`)
is one: it has the standard HID rumble report but no force feedback in the kernel, and its `/dev/hidraw*` node is root-only
until the system is told your user may open it. Linux gives no way around that for an ordinary program, so SkywardRecomp
offers it as one explicit step: the **Enable controller rumble** button in the Controls tab (HD Rumble section), shown only
for such a controller. Pressing it asks the system, through its own authorization prompt (polkit's `pkexec`), to write one
udev rule for that maker's controllers (`/etc/udev/rules.d/70-skywardrecomp-gamepad-<vendor>.rules`: the controller's HID
device becomes openable by the logged-in user, as `steam-devices` does for many) and applies it at once; after that the
controller works every time it is plugged in. Nothing is asked at start-up or without the click, and nothing else changes.
Where the prompt can't be shown (no `pkexec`, or the app was started with "no new privileges", as some sandboxes do), the
tab offers **Copy fix command** for the same step in a terminal. Or put the controller in its Xbox / XInput mode (the
kernel's `xpad` then gives it force feedback) and nothing is needed.

If the tab says a controller "reports no rumble in this mode", it really has none to drive in that mode: put it in its Xbox /
XInput mode (the kernel's `xpad` then gives it force feedback) or use another mode with rumble.

If the AppImage won't start with a FUSE error, install your distribution's `fuse3` package, or run it with
`APPIMAGE_EXTRACT_AND_RUN=1`. On a Steam Deck, put `APPIMAGE_EXTRACT_AND_RUN=1 %command%` in the game's launch options.

## Fedora, Bazzite and other immutable distributions
The AppImage needs no installation, so it runs on Bazzite as is (`chmod +x`, then run it from your home folder; if it fails with a
FUSE error use `APPIMAGE_EXTRACT_AND_RUN=1`). Mesa's RADV (Radeon RX 6000 series) provides Vulkan 1.3. Keep the game files and the
data folder (`~/.local/share/skywardrecomp`) on a drive with a normal Linux filesystem and about 15 GB free; NTFS / exFAT mounts
can refuse the executable permissions the compiled game code needs. The game code is compiled on first start with the compiler
bundled in the AppImage, so no development packages are needed. To build from source on an immutable system, do it inside a
`distrobox` / `toolbox` container with the Fedora equivalents of the packages below (`sudo dnf install clang lld make
pkgconf-pkg-config cargo SDL3-devel ffmpeg-free-devel vulkan-loader-devel shaderc-devel ...`; SDL3 3.4+ is required: use
`tools/linux/build_deps.sh` if Fedora's is older). Not verified on a real Bazzite install by the maintainers: please report results.

## Building from source
Ubuntu / Debian packages (other distributions: the same libraries under their names). SDL3 must be 3.4 or newer
(SkywardRecomp loads and saves PNGs through it); where the distribution ships an older one (Debian 13 has 3.2), build SDL3
3.4 from source first - `tools/linux/build_deps.sh` builds the pinned version the AppImage uses (into
`build/linux/<arch>/deps`).

    sudo apt install clang lld make pkg-config cargo libsdl3-dev libavformat-dev libavcodec-dev \
        libavutil-dev libswscale-dev libvulkan-dev libshaderc-dev libvulkan-memory-allocator-dev glslc vulkan-tools \
        libarchive-dev libcurl4-openssl-dev

Rust (`cargo`, from the distribution or [rustup](https://rustup.rs)) builds the game code generator and the runtime
pieces written in Rust (builder/crates/runtime, linked into the executable). No Python is needed.

shaderc is linked the way its pkg-config file says (`libshaderc_shared` on Arch, Fedora, AOSC...); to choose
yourself: `make SHADERC=-lshaderc_shared` (or `-lshaderc`).

Then from the repo root:

    make -j         # the start screen only (no game code yet): set up the game files there, or put extracted/ here
    make gen        # once: recompile the game from your own game files
    make -j         # -> build/skywardrecomp and the game code library build/skywardgame.so

Run `./build/skywardrecomp` from the repo root: with `extracted/` in the starting folder it uses that folder for
everything (dev mode) instead of `~/.local/share/skywardrecomp`.

`ARCH` picks the target, separately from the OS: the generated code differs per arch (aarch64 runs the guest's
FP/SIMD as inline asm, like Apple Silicon; x86-64 lowers it to C with `-march=x86-64-v3`, like Windows). `make gen`
passes the matching `--simd`. A cross build (`ARCH=aarch64` on an x86-64 machine, `SYSROOT=<arm64 root filesystem>`)
keeps its own `generated-aarch64/` and `build/aarch64/`. Distributions that name shaderc's library
`libshaderc_shared.so` need `SHADERC=-lshaderc_shared`.

NVIDIA DLSS / DLAA (optional, RTX GPUs, x86-64): `tools/fetch_ngx.sh build/ngx-sdk-linux linux` downloads NVIDIA's
DLSS SDK at its pinned release (not committed: NVIDIA's license); the build uses it with
`LARECOMP_NGX_SDK=$PWD/build/ngx-sdk-linux`. The runtime libraries are **not shipped**: put
`libnvidia-ngx-dlss.so.*` (and `libnvidia-ngx-dlssg.so.*` for Frame Generation) next to the executable or in the data
folder, or point `LARECOMP_VK_DLSS_DIR` at them. NVIDIA's NGX takes only ASCII paths there.

AMD FSR 4 (optional, x86-64): AMD ships it for Windows only, so the AppImage does not carry it. Under **Settings, Video,
Upscaling** (start screen or in-game menu) the **AMD FSR 3.1 / 4** row says "AMD FidelityFX DLLs not found" and an **Install
FSR 4** row appears: it downloads a native library (about 70 MB) from this project's `fsr4-native-*` release, checks it
against that release's `SHA256SUMS`, and puts it in `~/.local/share/skywardrecomp/fsr/`; no restart. A source checkout uses
`<repo>/fsr/`. By hand: `LARECOMP_VK_FSR_DIR=<folder with amd_fidelityfx_upscaler_vk.so>`. The library is made by
`tools/build_fsr_native.sh` (AMD's own SDK DLL, sha256-pinned, plus the MIT-licensed fsr4up-vk at a pinned commit) and
published once per build by the manual workflow `.github/workflows/fsr-native.yml`. Needs a GPU and driver with the Vulkan
features its shaders use (RDNA 4: FP8 cooperative matrices; other GPUs run its INT8 networks); the row says why when not.
Once installed, FSR is the default upscaler on a card with 8 GB or more of video memory (README, Settings menu) - no pick needed.

## AppImages
Needs podman, and for the other arch's AppImage QEMU user emulation with binfmt (`sudo apt install podman qemu-user
qemu-user-binfmt`).

    make appimage                # this machine's arch -> build/dist/SkywardRecomp-<version>-linux-<arch>.AppImage
    make appimage ARCH=aarch64   # on x86-64: cross-compiled
    make appimages               # both

Everything is built in Ubuntu 22.04 containers (`tools/linux/Containerfile`), so the result runs on glibc 2.35+:
SDL3, an LGPL-only FFmpeg (only the movie codecs, as on Windows / macOS), and shaderc from pinned sources
(`tools/linux/build_deps.sh`), then the game against them (`tools/linux/package.sh`). This machine's arch is built
natively in one container of that arch (the release does both archs that way, on an arm64 runner for aarch64).
aarch64 on an x86-64 machine is cross-compiled in the amd64 container against the arm64 image's root filesystem
(`build/linux/aarch64/sysroot`), with only the seed generator helper (`tools/linux/rando_helper.sh`, PyInstaller
builds for the machine it runs on) frozen in the arm64 container under QEMU, where pip also builds oead and
keystone-engine from source the first time (no arm64 wheels on PyPI; cached in `build/linux/aarch64/wheels`). The
generated game code comes from the host (`generated/`, `generated-aarch64/`; `make appimage` runs `make gen` for it
when missing).

The AppImage holds `skywardrecomp`, the start screen font and the bundled libraries (SDL3,
FFmpeg, shaderc). Not bundled: glibc, libstdc++, the Vulkan loader and the GPU drivers (always the system's). No game
files or fonts.

## Differences from macOS / Windows
- Platform layer `runtime/platform/linux.c`: like macOS, the guest window (0x70_0000_0000..0x73_2000_0000) is one
  read/write mapping (`MAP_NORESERVE`), crashes are caught with `sigaction` on an alternate stack.
- The HLE / service / reset tables are ELF sections found through the linker's `__start_` / `__stop_` symbols.
- Renderer: the Windows Vulkan backend unchanged.
- Without the user's Switch fonts the game text uses the bundled BIZ UDPGothic (`third_party/fonts/BIZUDPGothic`),
  sized like the console's font, where macOS / Windows use Hiragino / Yu Gothic; the in-game menu and button letters
  use DejaVu Sans, the system's or the bundled copy (`third_party/fonts/DejaVu`). TrueType is required; the game's font
  engine can't use CFF fonts such as Noto Sans CJK.
- Pages: 4K and 16K kernels (Asahi) work; 64K-page kernels (some ARM servers) are not supported.

## Testing on ARM (aarch64): what to report
The aarch64 AppImage is experimental: built on x86-64, only its start screen has run (emulated): reports from real hardware
(Asahi Linux, Snapdragon laptops, Raspberry Pi 5 and other boards) are what tells whether it works. Please include:

1. **Distribution and kernel**: `cat /etc/os-release | head -3; uname -r; getconf PAGESIZE`
2. **GPU and Vulkan driver**: `vulkaninfo --summary` (package `vulkan-tools`); at least the devices section with
   `deviceName`, `driverName` and `driverInfo`.
3. **What happened**: start screen? extraction? in game? where it stopped, any visual problems (screenshots help).
   With a controller: its model, and whether it works (the log names it: `[input] gamepad: ...`).
4. **The log**: `~/.local/share/skywardrecomp/skywardrecomp.log` (or the terminal output when started from a terminal).
   A crash writes `*** signal ...` and a backtrace there; attach the whole file (or if the problem was in
   an earlier run, that run's `skywardrecomp-backup-*.log`, by date modified).
5. **A crash backtrace with gdb** when the log's isn't enough:

       ./SkywardRecomp-<version>-linux-aarch64.AppImage --appimage-extract    # -> squashfs-root/
       cd ~/.local/share/skywardrecomp
       gdb -batch -ex 'handle SIGSEGV nostop noprint pass' -ex run -ex 'thread apply all bt 20' \
           --args ~/squashfs-root/usr/bin/skywardrecomp > gdb.txt 2>&1

   (Adjust the `squashfs-root` path to where you extracted it. The game itself uses SIGSEGV for memory watches, hence
   the `handle` line; a real crash still ends in the backtrace. Attach `gdb.txt`.)
