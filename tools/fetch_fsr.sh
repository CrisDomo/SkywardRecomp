#!/bin/bash
# tools/fetch_fsr.sh [folder]: AMD's signed FSR 3.1 / 4 DLLs for the Vulkan upscaler (runtime/nvn/vulkan/fsr.c), from
# the pinned FidelityFX SDK v2.4.0 (github.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK, MIT, the same tag as
# third_party/fidelityfx), each file's sha256 checked. Into <folder> (default build/, next to the dev exe, where fsr.c
# looks for local dev builds; the release does not ship them: players download AMD's DLLs themselves. AMD ships Windows x64 DLLs only: no Linux or ARM64 build.
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=${1:-build}
BASE=https://raw.githubusercontent.com/GPUOpen-LibrariesAndSDKs/FidelityFX-SDK/v2.4.0/Kits/FidelityFX
FILES="
signedbin/amd_fidelityfx_loader_vk.dll 38a56a01fb3565c0757d9f5c1e4e69de4b65e5f2e5769b323b200dc1f142bab9 amd_fidelityfx_loader_vk.dll
signedbin/amd_fidelityfx_upscaler_vk.dll 4a7e895af6e0b615d40a84d59eb8c2b1054ad91cdd0c739567940270d51bdab7 amd_fidelityfx_upscaler_vk.dll
docs/license.md 32357259b965d6a8001e9e508ba60eda6034027c5923a7d226ffbaff813c2bfb AMD-FidelityFX-LICENSE.md
"
echo "$FILES" | while read -r src sha dst; do
    [ -n "$src" ] || continue
    f="$OUT/$dst"
    have() { [ -f "$f" ] && [ "$( (sha256sum 2>/dev/null || shasum -a 256) < "$f" | cut -d' ' -f1)" = "$sha" ]; }
    have && continue
    mkdir -p "$OUT"
    curl -fsSL --proto '=https' --retry 3 -o "$f.part" "$BASE/$src"
    mv "$f.part" "$f"
    have || { echo "$src: sha256 mismatch"; rm -f "$f"; exit 1; }
    echo "fsr: $dst"
done
