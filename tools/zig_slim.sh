#!/bin/bash
# usage: tools/zig_slim.sh <game code flags>: the Windows release's compiler, build/zig-slim/ packed as build/zig-slim.7z (shipped as zig.7z), made
# from tools/fetch_zig.sh's build/zig/. The full zig compiles the MinGW C runtime and its own runtime library from
# ~4000 source files on the player's machine at the first link; here they are built once, ahead of time, and only
# what building the game code reads is kept:
#   zig.exe, lib/std/std.zig (how zig finds its lib folder), the headers the game code includes (from the compiler's
#   dependency lists of a probe), rt/ = the runtime libraries a `zig cc -shared` link uses and rt/link.rsp = that
#   link's flags and libraries (runtime/gamebuild.c links with `zig lld-link @rt/link.rsp -LIBPATH:rt`).
# Checked at the end: a probe compiled and linked with the slim copy and an empty cache builds nothing from source.
set -euo pipefail
cd "$(dirname "$0")/.."
Z=build/zig O=build/zig-slim W=build/zig-slim-work OA=$PWD/build/zig-slim
[ -x $Z/zig.exe ] || { echo "tools/fetch_zig.sh first (the compiler)"; exit 1; }
rm -rf $O $W
mkdir -p $W/cache $O/lib/std $O/rt
export ZIG_GLOBAL_CACHE_DIR="$(cygpath -w "$PWD/$W/cache")" ZIG_LOCAL_CACHE_DIR="$(cygpath -w "$PWD/$W/cache")"
mkdir -p $W/tmp
export TMPDIR="$(cygpath -w "$PWD/$W/tmp")" TMP="$(cygpath -w "$PWD/$W/tmp")" TEMP="$(cygpath -w "$PWD/$W/tmp")"  # (MSYS's /c/... TMPDIR: not for zig)
flags=()  # (the game code's flags as gamebuild.c add_cflags passes them to zig)
for f in "$@"; do
    case $f in -march=*) c=${f#-march=}; flags+=("-mcpu=${c//-/_}") ;; *) flags+=("$f") ;; esac
done
# the import library's machine: x64 by default, arm64 when make dist is cross-building Windows ARM64
MACHINE=${ZIG_MACHINE:-i386:x86-64}

# 1. the headers: what the generated C (cpu.h, simd.h) and tools/gamelib_entry.c include
printf '#include "cpu.h"\n#include "simd.h"\n' > $W/probe.c
$Z/zig.exe cc "${flags[@]}" -Iruntime -c $W/probe.c -o $W/probe.o -MD -MF $W/probe.d
$Z/zig.exe cc "${flags[@]}" -Iruntime '-DGAMELIB_ID="0"' -c tools/gamelib_entry.c -o $W/entry.o -MD -MF $W/entry.d
n=0
for h in $(cat $W/probe.d $W/entry.d | tr ' ' '\n' | tr -d '\r' | sed -n 's|^build/zig/lib/|lib/|p' | sort -u); do
    mkdir -p "$O/$(dirname "$h")"
    cp "$Z/$h" "$O/$h"
    n=$((n + 1))
done
cp $Z/zig.exe $Z/LICENSE $O/
cp $Z/lib/std/std.zig $O/lib/std/

# 2. the runtime: a probe DLL importing from the exe, linked the way the full zig does it (-v: its lld-link line);
#    -s: the runtime is built without debug info (it would name this machine's folders)
printf 'LIBRARY skywardrecomp.exe\nEXPORTS\nprobe_host\n' > $W/host.def
printf 'void probe_host(void);\n__declspec(dllexport) void probe(void) { probe_host(); }\n' > $W/dll.c
ZA=$PWD/$Z/zig.exe
(cd $W && $ZA dlltool -d host.def -l host.a -m "$MACHINE" && $ZA cc "${flags[@]}" -c dll.c -o dll.o &&
    $ZA cc -shared -s -o probe.dll dll.o host.a -v 2> link.log) || { echo "tools/zig_slim.sh: probe link failed ($W/link.log)"; exit 1; }
line=$(grep '^lld-link ' $W/link.log | tail -1 | tr -d '\r')
[ -n "$line" ] || { echo "tools/zig_slim.sh: no lld-link line in $W/link.log"; exit 1; }
: > $O/rt/link.rsp
for t in $line; do
    case $t in
        lld-link) ;;
        -OUT:*|-PDB:*|-PDBALTPATH:*|-DEBUG|-IMPLIB:*) ;;  # (gamebuild.c: -OUT; no debug info, no import library)
        -*) echo "$t" >> $O/rt/link.rsp ;;
        *ubsan_rt*) ;;  # (the sanitizer runtime: the game code is built with -fno-sanitize=undefined (zig cc enables UBSan at -O0))
        *.lib|*.obj)
            if [[ $t == *cache* ]]; then  # (paths relative to the folder the probe linked in)
                p=$(cygpath -u "$t"); [[ $p == /* ]] || p=$W/$p
                cp "$p" $O/rt/
                basename "$p" >> $O/rt/link.rsp
            fi ;;
    esac
done
echo "-NOIMPLIB" >> $O/rt/link.rsp

# 3. check: the probe again with the slim copy and an empty cache
rm -rf $W/cache2
export ZIG_GLOBAL_CACHE_DIR="$(cygpath -w "$PWD/$W/cache2")" ZIG_LOCAL_CACHE_DIR="$(cygpath -w "$PWD/$W/cache2")"
$O/zig.exe cc "${flags[@]}" -Iruntime -c $W/probe.c -o $W/probe2.o
$O/zig.exe cc "${flags[@]}" -Iruntime '-DGAMELIB_ID="0"' -c tools/gamelib_entry.c -o $W/entry2.o
(cd $W && "$OA/zig.exe" lld-link "@$(cygpath -w "$OA/rt/link.rsp")" "-LIBPATH:$(cygpath -w "$OA/rt")" \
    -OUT:probe2.dll dll.o host.a) || { echo "tools/zig_slim.sh: the slim zig's link failed"; exit 1; }
built=$(find $W/cache2 -name '*.lib' | wc -l)
[ "$built" = 0 ] || { echo "tools/zig_slim.sh: the slim zig still built $built libraries"; exit 1; }
# 4. one archive for the release: 7z (LZMA2, ~33 MB; bsdtar's 7z writer is ~39 MB) keeps the 190 MB compiler small
rm -f "$O.7z"
Z7=
if command -v 7z >/dev/null 2>&1; then Z7=7z
elif command -v 7za >/dev/null 2>&1; then Z7=7za
elif [ -x "/c/Program Files/7-Zip/7z.exe" ]; then Z7="/c/Program Files/7-Zip/7z.exe"
elif [ -x "/c/Program Files (x86)/7-Zip/7z.exe" ]; then Z7="/c/Program Files (x86)/7-Zip/7z.exe"
fi
if [ -n "$Z7" ]; then
    (cd "$(dirname "$O")" && "$Z7" a -t7z -m0=LZMA2 -mx=9 -mmt="$(nproc 2>/dev/null || echo 1)" "$(basename "$O").7z" "$(basename "$O")" >/dev/null)
elif command -v bsdtar >/dev/null 2>&1; then
    bsdtar --format=7zip -cf "$O.7z" -C "$(dirname "$O")" "$(basename "$O")"
else
    echo "tools/zig_slim.sh: need 7z or bsdtar to pack $(basename "$O").7z" >&2; exit 1
fi
[ -s "$O.7z" ] || { echo "tools/zig_slim.sh: packing $O.7z failed" >&2; exit 1; }
echo "build/zig-slim: $n headers, $(ls $O/rt | wc -l) runtime files, $(find $O -type f | wc -l) files, $(du -sh $O | cut -f1); archive $(du -h $O.7z | cut -f1)"
