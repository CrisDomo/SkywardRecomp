# Android build (experimental)

SkywardRecomp uses SDL3's Android Activity and Vulkan. The Snapdragon build is
`arm64-v8a`, with generic ARMv8-A guest code; the phone loads its own Adreno Vulkan
driver. An `x86_64` build is also available for Android Emulator smoke tests. It does
not validate the arm64 ABI or Adreno behavior.

The app cannot compile its game library on Android because its generator and Zig
compiler are desktop tools. Generate and cross-build the game library on a PC, or
run the app without game data to verify that the launcher opens. The experimental Android build has online mod downloads and ReShade effects disabled.

## Requirements

- Linux build host, Android SDK platform 35 and build-tools 35, Android NDK r28 or
  newer, JDK 17+, and Gradle (the SDL template supplies its wrapper).
- `cmake`, `ninja`, `meson`, `git`, `curl`, `tar`, `make`, and `cargo` from [rustup](https://rustup.rs) with the
  target's library: `rustup target add aarch64-linux-android x86_64-linux-android`. Where the system has a `cargo` of its
  own too, pass `CARGO="env RUSTC=$(rustup which rustc) $(rustup which cargo)"` to `make`.
- `ANDROID_HOME` and `ANDROID_NDK_HOME` set to the SDK and NDK.

## Build for Snapdragon

    tools/android/build_deps.sh
    make PLATFORM=android DEPS=build/android/arm64/deps build/android/game/libmain.so

To build game code from the player's own extracted files, first run `make PLATFORM=android DEPS=build/android/arm64/deps gen`, then the default `make` target also builds `skywardgame.so`. Keep the extracted files and generated code local; they do not go in Git.

Package/install the launcher, optionally copying the user's data folder:

    tools/android/package.sh --install
    tools/android/package.sh --install --push-data /path/to/user-data-folder

## Android Emulator smoke build

An x86_64 Linux host cannot boot an arm64 AVD image with Android Emulator. Build a
separate x86_64 ABI for the emulator:

    ANDROID_ABI=x86_64 tools/android/build_deps.sh
    make PLATFORM=android ANDROID_ABI=x86_64 DEPS=build/android/x86_64/deps build/android/x86_64/game/libmain.so
    ANDROID_ABI=x86_64 DEPS=build/android/x86_64/deps tools/android/package.sh --install

This verifies SDL startup and the launcher on the emulator's virtual GPU. A real
arm64 Snapdragon device is still needed to verify the production ABI and Adreno.

## Status

The build scripts target SDLActivity, 16 KB page alignment and API 33 and Vulkan 1.3 (needed by synchronization2 and dynamic-rendering entry points). Game-library
build on device, online mod downloads and app-process re-exec remain unsupported.
The launcher can run without game data; gameplay needs the user's extracted data
and a matching prebuilt Android `skywardgame.so`.
