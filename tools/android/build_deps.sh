#!/bin/bash
# tools/android/build_deps.sh [arm64]: the Android (arm64) dependencies of tools/android/README.md, from the
# same pinned sources as the Linux AppImage build (tools/linux/build_deps.sh), into build/android/arm64/deps.
# Needs ANDROID_NDK_HOME (the NDK), cmake/ninja/meson, and the usual host tools. Each part is skipped when its
# output exists (delete deps/ to redo). The APK uses SDL's Android Java Activity template, copied by package.sh.
set -euo pipefail
cd "$(dirname "$0")/../.."
: "${ANDROID_NDK_HOME:=${ANDROID_NDK_ROOT:-}}"
[ -n "$ANDROID_NDK_HOME" ] || { echo "set ANDROID_NDK_HOME to an installed Android NDK" >&2; exit 2; }
for tool in cmake ninja meson curl tar sha256sum git; do
    command -v "$tool" >/dev/null || { echo "missing build tool: $tool" >&2; exit 2; }
done
API=${ANDROID_API:-33}
ABI=${ANDROID_ABI:-arm64-v8a}
case "$ABI" in
    arm64-v8a) ARCH=arm64; TRIPLE=aarch64-linux-android; FF_ARCH=aarch64; CPU_FAMILY=aarch64; CPU_NAME=armv8 ;;
    x86_64) ARCH=x86_64; TRIPLE=x86_64-linux-android; FF_ARCH=x86_64; CPU_FAMILY=x86_64; CPU_NAME=x86_64 ;;
    *) echo "ANDROID_ABI must be arm64-v8a or x86_64" >&2; exit 2 ;;
esac
HOST_TAG=$(case "$(uname -s)-$(uname -m)" in Linux-x86_64) echo linux-x86_64 ;; Linux-aarch64|Linux-arm64) echo linux-aarch64 ;; Darwin-arm64) echo darwin-arm64 ;; Darwin-x86_64) echo darwin-x86_64 ;; *) echo "unsupported NDK host: $(uname -s)-$(uname -m)" >&2; exit 2 ;; esac)
TC=$ANDROID_NDK_HOME/toolchains/llvm/prebuilt/$HOST_TAG
[ -x "$TC/bin/${TRIPLE}${API}-clang" ] || { echo "NDK API $API toolchain for $ABI not found under $TC" >&2; exit 2; }
REV=$(sed -n 's/^Pkg.Revision = \([0-9]*\).*/\1/p' "$ANDROID_NDK_HOME/source.properties")
[ -n "$REV" ] && [ "$REV" -ge 28 ] || { echo "Android NDK r28 or newer is required for 16 KB page support" >&2; exit 2; }
S=$PWD/build/android/src
P=$PWD/build/android/$ARCH/deps
W=$PWD/build/android/$ARCH/deps-build
mkdir -p "$S" "$P/include" "$P/lib" "$W"
JOBS=$(getconf _NPROCESSORS_ONLN 2>/dev/null || echo 4)

fetch() {  # url sha256 file
    [ -f "$S/$3" ] || { curl -fsSL --retry 5 --retry-delay 5 --retry-all-errors -o "$S/$3.part" "$1" && mv "$S/$3.part" "$S/$3"; }
    echo "$2  $S/$3" | sha256sum -c --quiet
}
unpack() { rm -rf "$W/$2" && mkdir -p "$W/$2" && tar -xf "$S/$1" -C "$W/$2" --strip-components 1; }

fetch https://github.com/libsdl-org/SDL/releases/download/release-3.4.16/SDL3-3.4.16.tar.gz \
      7322236cd12090c3eb40b9728be4d49c76f66ad17d04369584d4ecad5cf77c68 SDL3-3.4.16.tar.gz
fetch https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz \
      8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e ffmpeg-9.0.2.tar.xz
fetch https://github.com/videolan/dav1d/archive/refs/tags/1.5.4.tar.gz \
      a1d5b63d2d38ec9bd03acf643caa51fa22edd1e89c5a109c4807717216bbec07 dav1d-1.5.4.tar.gz
fetch https://github.com/tukaani-project/xz/releases/download/v5.8.4/xz-5.8.4.tar.xz \
      4ce24038fd4221e0d13bc1a2de7a4db56e90b92b3bf75321f6c14be73f65de4b xz-5.8.4.tar.xz
fetch https://github.com/libarchive/libarchive/releases/download/v3.8.11/libarchive-3.8.11.tar.xz \
      a3dc0872b1b39da34dc18ef1b944f0f11ffd37425d70ae04be679279f1cf43d2 libarchive-3.8.11.tar.xz
fetch https://github.com/KhronosGroup/Vulkan-Headers/archive/refs/tags/vulkan-sdk-1.4.350.1.tar.gz \
      6d1bb65e49520344cc0a48af3dc02e993781efff14c7ebdcb8ae9fa23ddf7e83 Vulkan-Headers-1.4.350.1.tar.gz
fetch https://github.com/KhronosGroup/SPIRV-Headers/archive/29981f65241605e08b0ede4cfeb999fe3b723c6a.tar.gz \
      232899f1ad4104fb5bc377b94596c7621575eee62ad9a9e8f929b63a7dd8a7ad SPIRV-Headers-29981f6.tar.gz
fetch https://github.com/GPUOpen-LibrariesAndSDKs/VulkanMemoryAllocator/archive/refs/tags/v3.3.0.tar.gz \
      c4f6bbe6b5a45c2eb610ca9d231158e313086d5b1a40c9922cb42b597419b14e VulkanMemoryAllocator-3.3.0.tar.gz
fetch https://github.com/google/shaderc/archive/refs/tags/v2026.3.tar.gz \
      ee493ccf1b3038b4ef2fe024664c5eb2dc4bcc1f6b05b33e3909de0e19c81024 shaderc-2026.3.tar.gz

CC=$TC/bin/${TRIPLE}$API-clang
CXX=$TC/bin/${TRIPLE}$API-clang++
AR=$TC/bin/llvm-ar
SYSROOT=$TC/sysroot
TCFILE=$W/toolchain.cmake
cat > "$TCFILE" <<EOC
set(CMAKE_SYSTEM_NAME Android)
set(CMAKE_SYSTEM_VERSION $API)
set(CMAKE_ANDROID_ARCH_ABI $ABI)
set(CMAKE_ANDROID_NDK $ANDROID_NDK_HOME)
set(CMAKE_C_COMPILER $CC)
set(CMAKE_CXX_COMPILER $CXX)
set(CMAKE_AR $AR)
set(CMAKE_RANLIB $TC/bin/llvm-ranlib)
set(CMAKE_STRIP $TC/bin/llvm-strip)
set(CMAKE_BUILD_TYPE Release)
EOC
MC=$W/meson-cross.txt
cat > "$MC" <<EOM
[binaries]
c = '$CC'
cpp = '$CXX'
ar = '$AR'
strip = '$TC/bin/llvm-strip'
pkgconfig = 'pkg-config'

[host_machine]
system = 'android'
cpu_family = '$CPU_FAMILY'
cpu = '$CPU_NAME'
endian = 'little'
EOM
export PKG_CONFIG_LIBDIR=$P/lib/pkgconfig
export PKG_CONFIG_PATH=

if [ ! -f "$P/include/vulkan/vulkan.h" ]; then
    unpack Vulkan-Headers-1.4.350.1.tar.gz vulkan-headers
    cp -R "$W/vulkan-headers/include/vulkan" "$W/vulkan-headers/include/vk_video" "$P/include/"
fi
if [ ! -f "$P/include/spirv/unified1/spirv.hpp" ]; then
    unpack SPIRV-Headers-29981f6.tar.gz spirv-headers
    mkdir -p "$P/include/spirv" && cp -R "$W/spirv-headers/include/spirv/unified1" "$P/include/spirv/"
fi
if [ ! -f "$P/include/vma/vk_mem_alloc.h" ]; then
    unpack VulkanMemoryAllocator-3.3.0.tar.gz vma
    mkdir -p "$P/include/vma" && cp "$W/vma/include/vk_mem_alloc.h" "$P/include/vma/"
fi

if [ ! -f "$P/lib/liblzma.so" ]; then
    unpack xz-5.8.4.tar.xz xz
    cmake -S "$W/xz" -B "$W/xz/build" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$TCFILE" \
        -DCMAKE_INSTALL_PREFIX="$P" -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=ON -DXZ_TOOL_XZ=OFF \
        -DXZ_TOOL_XZDEC=OFF -DXZ_TOOL_LZMADEC=OFF -DXZ_TOOL_LZMAINFO=OFF -DXZ_TOOL_SCRIPTS=OFF -DXZ_DOXYGEN=OFF -DXZ_NLS=OFF
    cmake --build "$W/xz/build" -j"$JOBS" && cmake --install "$W/xz/build"
fi
if [ ! -f "$P/lib/libarchive.so" ]; then
    unpack libarchive-3.8.11.tar.xz libarchive
    cmake -S "$W/libarchive" -B "$W/libarchive/build" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$TCFILE" \
        -DCMAKE_INSTALL_PREFIX="$P" -DCMAKE_INSTALL_LIBDIR=lib -DCMAKE_PREFIX_PATH="$P" -DBUILD_SHARED_LIBS=ON \
        -DENABLE_TAR=OFF -DENABLE_CPIO=OFF -DENABLE_CAT=OFF -DENABLE_UNZIP=OFF -DENABLE_TEST=OFF \
        -DENABLE_ZLIB=ON -DENABLE_LZMA=ON -DENABLE_BZip2=OFF -DENABLE_LZ4=OFF -DENABLE_ZSTD=OFF -DENABLE_LZO=OFF \
        -DENABLE_LIBB2=OFF -DENABLE_OPENSSL=OFF -DENABLE_NETTLE=OFF -DENABLE_MBEDTLS=OFF -DENABLE_LIBXML2=OFF \
        -DENABLE_EXPAT=OFF -DENABLE_ICONV=OFF -DENABLE_ACL=OFF -DENABLE_XATTR=OFF -DENABLE_PCREPOSIX=OFF \
        -DENABLE_PCRE2POSIX=OFF -DENABLE_LIBGCC=OFF
    cmake --build "$W/libarchive/build" -j"$JOBS" && cmake --install "$W/libarchive/build"
fi
if [ ! -f "$P/lib/libSDL3.so" ]; then
    unpack SDL3-3.4.16.tar.gz sdl
    cmake -S "$W/sdl" -B "$W/sdl/build" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$TCFILE" \
        -DCMAKE_INSTALL_PREFIX="$P" -DCMAKE_INSTALL_LIBDIR=lib -DSDL_SHARED=ON -DSDL_STATIC=OFF -DSDL_TESTS=OFF \
        -DSDL_EXAMPLES=OFF -DSDL_RPATH=OFF
    cmake --build "$W/sdl/build" -j"$JOBS" && cmake --install "$W/sdl/build"
fi
if [ ! -f "$P/lib/libdav1d.so" ]; then
    unpack dav1d-1.5.4.tar.gz dav1d
    DAV1D_ASM=(-Denable_asm=true)
    [ "$ABI" != x86_64 ] || DAV1D_ASM=(-Denable_asm=false)  # emulator smoke build: avoid an extra NASM dependency
    (cd "$W/dav1d" && meson setup build --prefix="$P" --libdir=lib --buildtype=release --default-library=shared \
        --cross-file "$MC" "${DAV1D_ASM[@]}" -Denable_tools=false -Denable_tests=false -Denable_examples=false -Db_ndebug=true \
        && ninja -C build install)
    cp "$W/dav1d/COPYING" "$P/dav1d-COPYING"
fi
if [ ! -f "$P/lib/libshaderc_shared.so" ]; then
    unpack shaderc-2026.3.tar.gz shaderc
    cmake -S "$W/shaderc" -B "$W/shaderc/build" -G Ninja -DCMAKE_TOOLCHAIN_FILE="$TCFILE" \
        -DCMAKE_INSTALL_PREFIX="$P" -DCMAKE_INSTALL_LIBDIR=lib -DSHADERC_SKIP_TESTS=ON -DSHADERC_SKIP_EXAMPLES=ON \
        -DSHADERC_SKIP_COPYRIGHT_CHECK=ON -DSPIRV_SKIP_TESTS=ON -DSPIRV_SKIP_EXECUTABLES=ON -DENABLE_GLSLANG_BINARIES=OFF \
        -DSPIRV_TOOLS_BUILD_STATIC=ON -DBUILD_SHARED_LIBS=OFF
    cmake --build "$W/shaderc/build" --target shaderc_shared -j"$JOBS"
    mkdir -p "$P/include/shaderc"
    cp "$W/shaderc/libshaderc/include/shaderc/"*.h "$P/include/shaderc/"
    cp -P "$W/shaderc/build/libshaderc/libshaderc_shared.so"* "$P/lib/"
fi
if [ ! -f "$P/lib/libavcodec.so" ]; then
    unpack ffmpeg-9.0.2.tar.xz ffmpeg
    FF_ASM=()
    [ "$ABI" != x86_64 ] || FF_ASM=(--disable-x86asm)  # emulator smoke build: do not require NASM
    (cd "$W/ffmpeg" && PKG_CONFIG_LIBDIR="$P/lib/pkgconfig" PKG_CONFIG_PATH= \
        ./configure --prefix="$P" --enable-cross-compile --arch="$FF_ARCH" --target-os=android "${FF_ASM[@]}" \
        --cc="$CC" --cxx="$CXX" --ar="$AR" --nm="$TC/bin/llvm-nm" --ranlib="$TC/bin/llvm-ranlib" --strip="$TC/bin/llvm-strip" \
        --sysroot="$SYSROOT" \
        --enable-shared --disable-static --enable-pic \
        --disable-autodetect --disable-programs --disable-doc --disable-network --disable-avdevice --disable-avfilter \
        --disable-swresample --disable-everything \
        --enable-protocol=file --enable-demuxer=matroska,mov,image2,image_jpeg_pipe,image_png_pipe \
        --enable-libdav1d --enable-decoder=vp9,vp8,vorbis,opus,h264,aac,mjpeg,png,libdav1d \
        --enable-parser=vp9,vp8,vorbis,opus,h264,aac,mjpeg,png,av1 \
        && make -j"$JOBS" && make install)
fi
# C++ shared objects built by shaderc may need the NDK runtime; ship it when present.
CXX_RUNTIME=$SYSROOT/usr/lib/$TRIPLE/libc++_shared.so
[ ! -f "$CXX_RUNTIME" ] || cp "$CXX_RUNTIME" "$P/lib/"
echo "android deps ($ABI): $(cd "$P/lib" && ls *.so 2>/dev/null | tr '\n' ' ')"
