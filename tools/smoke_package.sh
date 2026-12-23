#!/bin/bash
# tools/smoke_package.sh <package folder> [zig target]: the release check that needs no game files and no GPU, run by
# .github/workflows/release-auto.yml on the unpacked package (Windows: the unzipped SkywardRecomp/, Linux: the AppImage's
# usr/bin). It runs what the player's PC runs first: the shipped game code generator starts, and the shipped compiler
# builds the shipped gamelib-src/ entry with the Makefile's GENFLAGS and leaves no UBSan handler behind (the failure
# of old releases: undefined __ubsan_handle_* at link, commit 8a58be68). A run on a machine with the game
# files is the maintainer's own check; the release is not blocked on it.
set -euo pipefail
cd "$(dirname "$0")/.."
PKG=$(cd "${1:?usage: tools/smoke_package.sh <package folder> [zig target]}" && pwd)
TARGET=${2:-}  # (Linux: x86_64-linux-gnu / aarch64-linux-gnu, as runtime/gamebuild.c passes it)
X=; [ -e "$PKG/skywardrecomp.exe" ] && X=.exe
fail() { echo "smoke: $*" >&2; exit 1; }

T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
ZIG_DIR="$PKG/zig"
# (zig.7z first, as the app: after an update from 0.9.0 that version's zig/ folder is still there)
if [ -f "$PKG/zig.7z" ]; then
    mkdir -p "$T/zigx"
    if command -v bsdtar >/dev/null 2>&1; then
        bsdtar -xf "$PKG/zig.7z" -C "$T/zigx"
    elif command -v 7z >/dev/null 2>&1; then
        7z x -y -o"$T/zigx" "$PKG/zig.7z" >/dev/null
    elif command -v 7za >/dev/null 2>&1; then
        7za x -y -o"$T/zigx" "$PKG/zig.7z" >/dev/null
    else
        fail "no bsdtar or 7z to unpack zig.7z"
    fi
    ZIG_DIR="$T/zigx/zig-slim"
fi
for f in skywardrecomp$X skywardgen/skywardgen$X skywardextract/skywardextract$X gamelib-src/gamelib_entry.c gamelib-src/gamelib.h; do
    [ -e "$PKG/$f" ] || fail "package lacks $f"
done
[ -e "$ZIG_DIR/zig$X" ] || fail "package lacks zig/zig$X or zig.7z"
# the starter ReShade set the app copies into the data root (runtime/main.c asks rt_resource for this folder)
[ -e "$PKG/reshade-defaults/version.txt" ] && [ -e "$PKG/reshade-defaults/NOTICES.md" ] && [ -e "$PKG/reshade-defaults/shaders/ReShade.fxh" ] ||
    fail "package lacks reshade-defaults/ (version.txt, NOTICES.md, shaders/ReShade.fxh)"
M=$PKG/recomplauncher.json; [ -e "$M" ] || M=$PKG/../../recomplauncher.json  # (Linux: the AppDir root, two up from usr/bin)
grep -q '"format": *1' "$M" 2>/dev/null || fail "package lacks recomplauncher.json"
"$PKG/skywardgen/skywardgen$X" --help >/dev/null || fail "skywardgen does not start"
"$PKG/skywardextract/skywardextract$X" --help >/dev/null || fail "skywardextract does not start (the .nsp extractor Set Up Game runs)"

# the flags of the game code, from the one place that defines them (the same ones gamebuild.c puts in its id)
GENFLAGS=$(sed -n 's/^GENFLAGS := //p' Makefile | sed 's/-Iruntime//')
case $GENFLAGS in *-fno-sanitize=undefined*) ;; *) fail "Makefile GENFLAGS lacks -fno-sanitize=undefined" ;; esac

export ZIG_GLOBAL_CACHE_DIR=$T/gc ZIG_LOCAL_CACHE_DIR=$T/lc
printf 'int smoke_f(int a, int b) { return a + b; }\n' > "$T/t.c"  # (signed overflow: UBSan's first handler)
ZIG=("$ZIG_DIR/zig$X" cc ${TARGET:+-target "$TARGET"} $GENFLAGS -I"$PKG/gamelib-src")
"${ZIG[@]}" -c "$T/t.c" -o "$T/t.o" || fail "the shipped compiler does not compile"
"${ZIG[@]}" -c "$PKG/gamelib-src/gamelib_entry.c" -o "$T/e.o" || fail "gamelib-src does not compile"
# a unit of the game code (LLVM IR, from stdin), as runtime/gamebuild.c ll_compiler and ll_level compile it
printf 'define i64 @smoke_ir(i64 %%a) {\n  %%b = add i64 %%a, 1\n  ret i64 %%b\n}\n' > "$T/u.ll"
MACHINE=  # (Windows: what the package's own .exe is built for, from its PE header)
if [ -n "$X" ]; then pe=$(od -An -tu4 -j60 -N4 "$PKG/skywardrecomp.exe"); MACHINE=$(od -An -tx2 -j$((pe + 4)) -N2 "$PKG/skywardrecomp.exe" | tr -d ' '); fi
case ${TARGET:-$X$MACHINE} in aarch64-linux*) LT=aarch64-linux-gnu ;; *linux*) LT=x86_64-linux-gnu ;; aarch64-windows*|.exeaa64) LT=aarch64-w64-windows-gnu ;;
    .exe*|*windows*) LT=x86_64-w64-windows-gnu ;; *) LT=arm64-apple-macosx15.0 ;; esac
for opt in "-O2" "-O1" "-O0 -Xclang -disable-llvm-passes"; do
    "$ZIG_DIR/zig$X" clang --target=$LT $opt -fwrapv -ffp-contract=off -x ir -c - -o "$T/u.o" < "$T/u.ll" && [ -s "$T/u.o" ] ||
        fail "the shipped compiler does not compile the game code's units ($opt)"
done
# (Windows: gamebuild.c c_compiler_plain compiles the C units without zig's cache, with the headers the package has)
case $LT in *windows*)
    CF=(); for f in $GENFLAGS; do case $f in *'$'*|*')') ;; *) CF+=("$f") ;; esac; done
    for c in gamelib_entry simd_ffi excl_ffi; do
        "$ZIG_DIR/zig$X" clang --target=$LT -nostdinc -isystem "$ZIG_DIR/lib/include" -isystem "$ZIG_DIR/lib/libc/include/any-windows-any" \
            "${CF[@]}" -D_FILE_OFFSET_BITS=64 -I"$PKG/gamelib-src" -c "$PKG/gamelib-src/$c.c" -o "$T/$c.o" || fail "the shipped compiler does not compile $c.c without its cache"
    done ;;
esac
! grep -qa __ubsan_handle "$T/t.o" "$T/e.o" || fail "UBSan handlers in the game code objects"
echo "smoke: $PKG ok (generator starts, shipped zig compiles gamelib-src and LLVM units, no UBSan)"
