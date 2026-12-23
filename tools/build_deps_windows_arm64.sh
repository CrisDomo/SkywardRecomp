#!/bin/bash
# Native Windows ARM64 (MSYS2 CLANGARM64) build of the LGPL FFmpeg prefix used by make dist.
# Mirrors tools/build_deps_windows.sh: no GPL codecs, neutral --prefix so no machine path ships in the DLLs.
set -euo pipefail
cd "$(dirname "$0")/.."
P=$PWD/build/deps-win-aarch64
S=$PWD/build/ffmpeg-arm64-src
mkdir -p "$S"
JOBS=$(nproc)
NEUTRAL=/opt/skywardrecomp-deps

fetch() {  # url sha256 file
    [ -f "$S/$3" ] || curl -fsSL --retry 5 --retry-delay 5 --retry-all-errors -o "$S/$3.part" "$1" && { [ -f "$S/$3" ] || mv "$S/$3.part" "$S/$3"; }
    echo "$2  $S/$3" | sha256sum -c --quiet
}
fetch https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz \
      8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e ffmpeg-9.0.2.tar.xz
fetch https://github.com/videolan/dav1d/archive/refs/tags/1.5.4.tar.gz \
      a1d5b63d2d38ec9bd03acf643caa51fa22edd1e89c5a109c4807717216bbec07 dav1d-1.5.4.tar.gz

# dav1d (BSD-2-Clause): the CPU AV1 decoder FFmpeg's libdav1d decoder uses (shared: libdav1d.dll ships with the zip).
if [ ! -f "$P/lib/pkgconfig/dav1d.pc" ]; then
    rm -rf "$S/dav1d" && mkdir -p "$S/dav1d"
    tar -xf "$S/dav1d-1.5.4.tar.gz" -C "$S/dav1d" --strip-components 1
    (cd "$S/dav1d" && meson setup build --prefix="$P" --libdir=lib --buildtype=release --default-library=shared \
        -Denable_tools=false -Denable_tests=false -Denable_examples=false -Db_ndebug=true \
        && ninja -C build install)
    cp "$S/dav1d/COPYING" "$P/dav1d-COPYING"
fi

if [ ! -f "$P/lib/libavcodec.dll.a" ]; then
    rm -rf "$S/ffmpeg" && mkdir -p "$S/ffmpeg"
    tar -xf "$S/ffmpeg-9.0.2.tar.xz" -C "$S/ffmpeg" --strip-components 1
    # a native build (MSYS2 CLANGARM64 on the ARM64 runner), with NEON as MSYS2's own clangarm64 FFmpeg has it.
    # (--arch / --target-os stay: MSYS2's uname -m says x86_64 there. --disable-asm still built the aarch64 .S files,
    # with the arch-level check skipped: "unknown arch name" for AS_ARCH_LEVEL.)
    (cd "$S/ffmpeg" && PKG_CONFIG_PATH="$P/lib/pkgconfig" ./configure --prefix="$NEUTRAL" --cc=clang --cxx=clang++ --host-cc=clang --toolchain=llvm \
        --arch=aarch64 --target-os=mingw32 --disable-debug \
        --enable-shared --disable-static \
        --disable-autodetect --disable-programs --disable-doc --disable-network --disable-avdevice --disable-avfilter \
        --disable-swresample --disable-everything \
        --enable-protocol=file --enable-demuxer=matroska,mov,image2,image_jpeg_pipe,image_png_pipe \
        --enable-libdav1d --enable-decoder=vp9,vp8,vorbis,opus,h264,aac,mjpeg,png,libdav1d \
        --enable-parser=vp9,vp8,vorbis,opus,h264,aac,mjpeg,png,av1 \
        && make -j"$JOBS" && rm -rf "$S/root" && make install DESTDIR="$S/root")
    mkdir -p "$P"
    cp -R "$S/root$NEUTRAL"/. "$P"/
    sed -i "s|$NEUTRAL|$P|g" "$P"/lib/pkgconfig/lib{avformat,avcodec,avutil,swscale}.pc
fi

grep -qiE 'GPL version 3|--enable-gpl' "$P/lib/pkgconfig/libavcodec.pc" && { echo "deps-win-aarch64: FFmpeg is not LGPL"; exit 1; }
cargo build -q --release --locked --manifest-path builder/Cargo.toml -p skyward-tools
for f in "$P"/bin/*.dll; do
    builder/target/release/skytools arm64-pe-audit --file "$f" || { echo "deps-win-aarch64: $f is not ARM64"; exit 1; }
done
echo "deps-win-aarch64: $(ls "$P/bin"/*.dll | xargs -n1 basename | tr '\n' ' ')"
