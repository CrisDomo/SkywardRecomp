#!/bin/bash
# The settings menu's controller cursor on every page: tools/menu_focus_sweep.sh. One hidden, muted run on a scratch
# save, in game. The menu opens with Back + Start.
#  1. Every page: Down through every row and past the bottom, then Up through every row and past the top onto the nav
#     rail (STEPS presses each way, default 75).
#  2. From every page to every other page, both ways (R / L, wrapping round) and every distance: a switch with the
#     shoulder buttons - half the cases after holding Down on the page it leaves (the cursor deep in a scrolled page),
#     half from the nav rail - then Down once and Up once.
#  3. The menu closes and opens again (Home), then Down once.
# The game checks every fresh Down / Up press (LARECOMP_MENU_FOCUS_LOG, runtime/ui/shell.mm) against the page's rows in
# drawing order: the first Down after a switch or the menu opening lands on the first enabled row, Down on the next row
# (the last one stays), Up on the row before, Up from the top row on the nav rail.
# Result: the checks and an OK / FAIL count; the log is build/run_shot_focus_sweep.log. A heavily loaded Mac (a few fps)
# can show a held key's repeat as a step too many.
cd "$(dirname "$0")/.."
N=8  # pages in game: Video, Audio, Cheats, General, Controls, Saves, Mods, Quit
SK=builder/target/release/skytools; [ -x "$SK" ] || SK="cargo run -q --release --manifest-path builder/Cargo.toml -p skyward-tools --"
read -r END SPEC < <($SK menu-focus-events "$N" "${STEPS:-75}")
tools/fresh_save.sh focus_sweep >/dev/null
LARECOMP_HIDDEN=1 LARECOMP_NO_AUDIO=1 LARECOMP_NO_MOVIE_AUDIO=1 LARECOMP_SAVE_DIR=build/focus_sweep LARECOMP_WINDOW=960x540 \
LARECOMP_MENU_FOCUS_LOG=1 SHOT_ID=focus_sweep \
LARECOMP_INPUT="400:A:6,520:A:6,900:ZL:8,900:ZR:8,1300:A:6,1600:A:6,1900:A:6,2200:A:6" \
LARECOMP_HOST_INPUT="$SPEC" tools/shot.sh "$END" $((120 + END / 30)) </dev/null
L=build/run_shot_focus_sweep.log
grep "\[menu\] focus check" "$L"
echo "$(grep -c '\[menu\] focus check.* OK$' "$L") OK / $(grep -c '\[menu\] focus check.* FAIL$' "$L") FAIL /" \
     "$(grep -c '\[menu\] focus check.*SKIP' "$L") without option rows (checked by eye)"
