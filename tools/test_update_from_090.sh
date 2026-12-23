#!/bin/bash
# tools/test_update_from_090.sh <0.9.0 zip> <new zip> <0.9.0's update_install.h>: what a 0.9.0 player's update does,
# on real Windows (MSYS2 shell). 0.9.0's own helper script (PowerShell + robocopy /E) copies the new release over the
# old folder; the result must still pass the package check and start.
set -euo pipefail
cd "$(dirname "$0")/.."
OLD_ZIP=$(cygpath -a "$1") NEW_ZIP=$(cygpath -a "$2") HDR=$(cygpath -a "$3")
T=build/update-test
rm -rf "$T"; mkdir -p "$T/old" "$T/new" "$T/cleanup"
unzip -q "$OLD_ZIP" -d "$T/old"
unzip -q "$NEW_ZIP" -d "$T/new"
printf '#include <stdio.h>\n#include "%s"\nint main(int, char **v) { FILE *f = fopen(v[1], "wb"); std::string s = update_windows_helper_script(); return !f || fwrite(s.data(), 1, s.size(), f) != s.size() || fclose(f); }\n' "$(cygpath -m "$HDR")" > "$T/helper.cpp"
clang++ -std=c++17 "$T/helper.cpp" -o "$T/helper.exe"
"$T/helper.exe" "$T/update.ps1"
w() { cygpath -w "$PWD/$1"; }
# (pid 999999: nobody to wait for; whoami.exe stands for the app the helper starts again)
/c/Windows/System32/WindowsPowerShell/v1.0/powershell.exe -NoProfile -ExecutionPolicy Bypass -File "$(w "$T/update.ps1")" \
    999999 "$(w "$T/new/SkywardRecomp")" "$(w "$T/old/SkywardRecomp")" 'C:\Windows\System32\whoami.exe' \
    "$(w "$T/update.log")" "$(w "$T/cleanup")"
cat "$T/update.log"
grep -q 'relaunched' "$T/update.log"
P=$T/old/SkywardRecomp
[ -d "$P/zig" ] || echo "note: 0.9.0 has no zig/ folder any more"
cmp "$P/skywardrecomp.exe" "$T/new/SkywardRecomp/skywardrecomp.exe"
tools/smoke_package.sh "$P"
# the updated exe starts with the leftover DLLs beside it: without game files --prepare says so and exits 2
rc=0; out=$(cd "$P" && LARECOMP_DATA_ROOT="$(cygpath -m "$PWD")/data" ./skywardrecomp.exe --prepare 2>/dev/null) || rc=$?
echo "$out"
[ "$rc" = 2 ] && grep -q 'No game files' <<<"$out" || { echo "the updated app did not start (exit $rc)"; exit 1; }
echo "update from 0.9.0: passed"
