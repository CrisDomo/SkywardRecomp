#!/usr/bin/env bash
# Cross compile-check for macOS sources with an osxcross clang (no Apple SDK required for these files).
# Usage: tools/ci-local/macos-check.sh <arm64-apple-darwin*-clang> [workdir]
# Verifies: a Mach-O arm64 hello binary links, and every source of the app compiles except the few that include Metal.
set -euo pipefail
cd "$(dirname "$0")/../.."
CLANG=${1:?usage: macos-check.sh <darwin clang> [workdir]}
WORK=${2:-build/ci-local/macos-check}
export PATH="$(dirname "$CLANG"):$PATH"  # the osxcross wrapper finds ld64 there
mkdir -p "$WORK"
printf 'int main(void) { return 42; }\n' > "$WORK/hello.c"
"$CLANG" -mmacosx-version-min=15.0 -o "$WORK/hello" "$WORK/hello.c"
file "$WORK/hello" | grep -q 'Mach-O 64-bit arm64' || { echo "macos-check: hello is not Mach-O arm64" >&2; exit 1; }
# every object of the app, with the Makefile's own flags (headers: the Android dependency prefix has the same libraries)
DEPS=$PWD/$WORK/deps; mkdir -p "$DEPS"; ln -sfn "$PWD/build/android/arm64/deps/include" "$DEPS/include"
MK=(PLATFORM=macos ARCH=arm64 "B=$WORK/obj" "DEPS=$DEPS" "CC=${CCACHE:-} $CLANG -mmacosx-version-min=15.0" "CXX=${CCACHE:-} ${CLANG}++ -mmacosx-version-min=15.0")
printf 'include Makefile\nlist-objs:\n\t@echo $(RT_OBJ) $(BACKEND_OBJ) $(UI_OBJ) $(IMGUI_OBJ)\n' > "$WORK/objs.mk"
read -ra OBJS < <(make -s -f "$WORK/objs.mk" "${MK[@]}" list-objs 2>/dev/null | tail -1)
[ "${#OBJS[@]}" -gt 100 ] || { echo "macos-check: only ${#OBJS[@]} objects listed" >&2; exit 1; }
make -k -j"${JOBS:-8}" "${MK[@]}" "${OBJS[@]}" > "$WORK/objs.log" 2>&1 || true
# (the open SDK lacks Metal's headers: those files, and only those, are left to the GitHub job)
if grep -E 'error:' "$WORK/objs.log" | grep -v "'Metal/Metal.h' file not found"; then exit 1; fi
echo "macos-check: $(ls "${OBJS[@]}" 2>/dev/null | wc -l) of ${#OBJS[@]} objects compile, $(grep -c "'Metal/Metal.h' file not found" "$WORK/objs.log") need Metal's headers"
# the Rust runtime library (Makefile RUST_RT) links with C into a Mach-O program (rustup target add aarch64-apple-darwin)
# (ring, the downloader's TLS, has C and assembly of its own: the same compiler, not this machine's)
CC_aarch64_apple_darwin=$CLANG AR_aarch64_apple_darwin=${CLANG%clang}ar MACOSX_DEPLOYMENT_TARGET=15.0 ${CARGO:-cargo} build -q --release --locked --manifest-path builder/Cargo.toml -p skyward-runtime \
  --target aarch64-apple-darwin --target-dir "$WORK/rust"
"$CLANG" -mmacosx-version-min=15.0 -std=gnu11 -Iruntime tools/test_compile_pool.c \
  "$WORK/rust/aarch64-apple-darwin/release/libskyward_runtime.a" -framework Security -framework CoreFoundation -liconv -lm -o "$WORK/test_compile_pool"
echo "macos-check: ok the Rust runtime library links"
# what the app's own objects still want must be in the Metal files, each defined once there: the real link is GitHub's
NM=${CLANG%clang}nm; METAL=(runtime/nvn/*.m runtime/ui/menu.mm runtime/ui/launcher.mm)
have=$("$NM" -g "${OBJS[@]}" "$WORK/rust/aarch64-apple-darwin/release/libskyward_runtime.a" 2>/dev/null | awk '$2 ~ /^[TDSBC]$/ {print $3}' | sort -u || true)  # (nm fails for the objects that need Metal)
want=$("$NM" -gu "${OBJS[@]}" 2>/dev/null | awk '/^ *(U )?_[a-z]/ {print $NF}' | sort -u || true)
bad=
SYS=$(cat "$(dirname "$CLANG")"/../SDK/*/usr/lib/libSystem.B.tbd)  # (what the system itself has)
for f in $(comm -23 <(echo "$want") <(echo "$have") | sed 's/^_//'); do
  grep -qE "(^|[^A-Za-z0-9_])_$f([^A-Za-z0-9_]|$)" <<< "$SYS" && continue
  case $f in _*|*[!A-Za-z0-9_]*) continue ;; esac
  grep -qE "(^|[^A-Za-z0-9_])$f(\(|;| =)" "${METAL[@]}" && continue
  grep -rqE "^[A-Za-z][A-Za-z0-9_ *]*[ *]$f\([^;]*\{" runtime && bad="$bad $f"
done
for m in runtime/nvn/*.m; do
  dup=$(grep -oE '^[A-Za-z_][A-Za-z0-9_ *]*[ *][a-z_0-9]+\([^;]*\) *\{' "$m" | grep -v '^else' | sed -E 's/\(.*//; s/.*[ *]//' | sort | uniq -d || true)
  [ -z "$dup" ] || bad="$bad $m:$dup(twice)"
done
# the Metal files themselves, preprocessed with empty Apple headers: what they call must not exist in the Vulkan backend only
grep -hoE '^ *#import <[^>]+>' "${METAL[@]}" | sed 's/.*<//; s/>//' | sort -u | while read -r h; do
  mkdir -p "$WORK/stub/${h%/*}" && : > "$WORK/stub/$h"
done
: > "$WORK/metal.ii"
for f in "${METAL[@]}"; do
  "$CLANG" -E -P -x objective-c++ -std=c++17 -I"$WORK/stub" -Iruntime -Iruntime/nvn -Ithird_party/imgui -Ithird_party/imgui/backends -I"$DEPS/include" \
    "$f" >> "$WORK/metal.ii" 2> "$WORK/metal.err" || { echo "macos-check: $f does not preprocess" >&2; tail -5 "$WORK/metal.err" >&2; exit 1; }
done
defs='^[A-Za-z][A-Za-z0-9_ *]*[ *][a-z_0-9]+\([^;]*\{'
names() { sed -E 's/\(.*//; s/.*[ *]//' | sort -u; }
calls=$(grep -oE '[a-z_][a-z_0-9]*\(' "$WORK/metal.ii" | tr -d '(' | sort -u)
for f in $(comm -12 <(cat runtime/nvn/vulkan/*.c runtime/nvn/vulkan/*.cpp | grep -hoE "$defs" | grep -v '^static' | names) <(echo "$calls")); do
  grep -qx "_$f" <<< "$have" || grep -qE "(^|[ *])$f\([^;]*\{" "$WORK/metal.ii" || bad="$bad $f"
done
[ -z "$bad" ] || { echo "macos-check: the macOS link would fail:$bad" >&2; exit 1; }
echo "macos-check: ok no function of the app is missing or defined twice"
