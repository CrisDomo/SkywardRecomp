#!/usr/bin/env bash
# Local CI runner for SkywardRecomp. It reports PASS / FAIL / SKIP per platform and writes artifacts under build/ci-local/.
# No game files are required; extracted/ and generated/ are not packaged or committed.
set -uo pipefail
cd "$(dirname "$0")/../.."
ROOT=$PWD
OUT=$ROOT/build/ci-local
mkdir -p "$OUT"
JOBS=${JOBS:-8}
[ -f tools/ci-local/local.env ] && . tools/ci-local/local.env  # (this machine's toolchain folders; not in git)
ANDROID_HOME=${ANDROID_HOME:-$HOME/Android/Sdk}
ANDROID_NDK_HOME=${ANDROID_NDK_HOME:-$ANDROID_HOME/ndk/28.2.13676358}
JAVA_HOME=${JAVA_HOME:-/usr/lib/jvm/default}
MSYS2_PREFIX=${MSYS2_PREFIX:-$HOME/msys64/ucrt64}
STATUS=0
SUMMARY=$OUT/summary.tsv
: > "$SUMMARY"

# The app links Rust code (Makefile RUST_RT): cross builds need rustup's cargo and rustc with the target installed.
if command -v rustup >/dev/null 2>&1 && rustup which --toolchain stable cargo >/dev/null 2>&1; then
  CROSS_CARGO="env RUSTC=$(rustup which --toolchain stable rustc) $(rustup which --toolchain stable cargo)"
else
  CROSS_CARGO=cargo
fi

record() { printf '%-8s %-8s %s\n' "$1" "$2" "$3" | tee -a "$SUMMARY"; [ "$1" = FAIL ] && STATUS=1; return 0; }
run() {
  local name=$1 log=$2; shift 2
  echo "== $name =="
  if "$@" >"$log" 2>&1; then record PASS "$name" "$log"; else record FAIL "$name" "$log"; tail -30 "$log"; fi
}
skip() { record SKIP "$1" "$2"; }

# Common checks, no platform toolchain needed.
run pyfree "$OUT/pyfree.log" bash tools/pyfree.sh
run rust-format "$OUT/rust-format.log" cargo fmt --all --check --manifest-path builder/Cargo.toml
run rust-check "$OUT/rust-check.log" cargo check --workspace --locked --manifest-path builder/Cargo.toml
run rust-tests "$OUT/rust-tests.log" cargo test --workspace --exclude skyward-repotests --locked --manifest-path builder/Cargo.toml
run c-tests "$OUT/c-tests.log" bash tools/run_c_tests.sh

# Linux native: system packages are present on this PC.
if clang --version >/dev/null 2>&1 && pkg-config --exists sdl3 libarchive shaderc vulkan && { [ -f /opt/sdl3/include/vk_mem_alloc.h ] || [ -f "$ROOT/build/vma-inc/vk_mem_alloc.h" ]; }; then
  run linux-app "$OUT/linux-app.log" env CPATH="$ROOT/build/vma-inc${CPATH:+:$CPATH}" make -j"$JOBS" CCACHE=ccache B=build/ci-local/linux build/ci-local/linux/skywardrecomp DEPS=/opt/sdl3
  run linux-v2 "$OUT/linux-v2.log" env CPATH="$ROOT/build/vma-inc${CPATH:+:$CPATH}" make -j"$JOBS" CCACHE=ccache GAME_ISA=v2 B=build/ci-local/linux-v2 build/ci-local/linux-v2/skywardrecomp DEPS=/opt/sdl3
else
  skip linux-app "clang/pkg-config SDL3/libarchive/shaderc/vulkan/VMA missing"
  skip linux-v2 "clang/pkg-config SDL3/libarchive/shaderc/vulkan/VMA missing"
fi

# Android: both APKs from the already-built dependency prefixes.
if [ -x "$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/linux-x86_64/bin/clang" ] && [ -x "$JAVA_HOME/bin/java" ] && [ -d "$ANDROID_HOME/platforms/android-35" ]; then
  export ANDROID_HOME ANDROID_SDK_ROOT=$ANDROID_HOME ANDROID_NDK_HOME JAVA_HOME
  export PATH="$JAVA_HOME/bin:$ANDROID_HOME/platform-tools:$PATH"
  run android-arm64-runtime "$OUT/android-arm64-runtime.log" env ANDROID_API=33 ANDROID_ABI=arm64-v8a DEPS=build/android/arm64/deps make -j"$JOBS" PLATFORM=android CARGO="$CROSS_CARGO" build/android/game/libmain.so
  run android-arm64-apk "$OUT/android-arm64-apk.log" env ANDROID_API=33 ANDROID_ABI=arm64-v8a DEPS=build/android/arm64/deps tools/android/package.sh
  run android-x86-runtime "$OUT/android-x86-runtime.log" env ANDROID_API=33 ANDROID_ABI=x86_64 DEPS=build/android/x86_64/deps make -j"$JOBS" PLATFORM=android CARGO="$CROSS_CARGO" build/android/x86_64/game/libmain.so
  run android-x86-apk "$OUT/android-x86-apk.log" env ANDROID_API=33 ANDROID_ABI=x86_64 DEPS=build/android/x86_64/deps tools/android/package.sh
else
  skip android-arm64-runtime "Android SDK/NDK/JDK missing"
  skip android-arm64-apk "Android SDK/NDK/JDK missing"
  skip android-x86-runtime "Android SDK/NDK/JDK missing"
  skip android-x86-apk "Android SDK/NDK/JDK missing"
fi

# Windows: only when a real MSYS2 UCRT64 prefix is available.
MSYS2_ROOT=${MSYS2_PREFIX%/ucrt64}
if [ -x "$MSYS2_ROOT/usr/bin/bash.exe" ] && [ -x "$MSYS2_PREFIX/bin/clang.exe" ] && [ -x "$MSYS2_PREFIX/bin/windres.exe" ]; then
  REPO_Z=${REPO_Z:-/z${ROOT}}
  run windows-app "$OUT/windows-app.log" "$MSYS2_ROOT/usr/bin/bash.exe" -lc \
    "export MSYSTEM=UCRT64; cd '$REPO_Z' && export PATH=/ucrt64/bin:/usr/bin:\$PATH && make -j$JOBS B=build/ci-local/windows build/ci-local/windows/skywardrecomp.exe"
else
  skip windows-app "MSYS2 UCRT64 not found at $MSYS2_PREFIX"
fi

# Windows ARM64: a cross build with this machine's clang against MSYS2's clangarm64 libraries (the packages
# tools/setup_windows_arm64.sh lists, plus libarchive) unpacked in build/win-arm64-sysroot/.
ARM_SYS=${ARM_SYS:-$ROOT/build/win-arm64-sysroot/clangarm64}
if [ -f "$ARM_SYS/lib/libSDL3.dll.a" ] && rustup target list --toolchain stable --installed 2>/dev/null | grep -q aarch64-pc-windows-gnullvm; then
  run windows-arm64 "$OUT/windows-arm64.log" env CC_aarch64_pc_windows_gnullvm=clang AR_aarch64_pc_windows_gnullvm=llvm-ar \
    CFLAGS_aarch64_pc_windows_gnullvm="--target=aarch64-windows-gnu --sysroot=$ARM_SYS" \
    make -j"$JOBS" PLATFORM=windows ARCH=aarch64 SYSROOT="$ARM_SYS" CARGO="$CROSS_CARGO" B=build/ci-local/windows-arm64 build/ci-local/windows-arm64/skywardrecomp.exe
else
  skip windows-arm64 "no $ARM_SYS, or rustup target add --toolchain stable aarch64-pc-windows-gnullvm"
fi

# macOS: native full build on Darwin. On Linux, an osxcross install gives a compile-check instead:
# Mach-O arm64 hello + core sources. The Metal backend needs Apple's proprietary SDK headers.
OSX_CROSS_ROOT=${OSX_CROSS_ROOT:-$HOME/osxcross}
if [ "$(uname -s)" = Darwin ] && command -v clang >/dev/null 2>&1; then
  run macos-app "$OUT/macos-app.log" make -j"$JOBS" build/skywardrecomp
elif [ -x "$OSX_CROSS_ROOT/target/bin/arm64-apple-darwin24.5-clang" ]; then
  run macos-cross-check "$OUT/macos-cross-check.log" env CARGO="$CROSS_CARGO" tools/ci-local/macos-check.sh "$OSX_CROSS_ROOT/target/bin/arm64-apple-darwin24.5-clang" "$OUT/macos-check"
else
  skip macos-app "set OSX_CROSS_ROOT to an osxcross install (Apple SDK for the full Metal build), or run on macOS"
fi
echo
echo "== local CI summary =="
cat "$SUMMARY"
exit "$STATUS"
