#!/usr/bin/env bash
# Game-free C tests that have no CI step of their own: build each with CC (default clang) and run it.
# SDL3 for the audio tests: SDL3_CFLAGS / SDL3_LIBS, else pkg-config sdl3. Windows-only tests run under MSYS2.
set -euo pipefail
cd "$(dirname "$0")/.."
CC=${CC:-clang}
out=$(mktemp -d)
trap 'rm -rf "$out"' EXIT
exe=""; case "$(uname -s)" in MINGW*|MSYS*) win=1; exe=.exe ;; *) win=0 ;; esac
pthread=-pthread; [ "$win" = 1 ] && pthread=""
sdl_cflags=${SDL3_CFLAGS:-$(pkg-config --cflags sdl3)}
sdl_libs=${SDL3_LIBS:-"$(pkg-config --libs-only-L sdl3) -lSDL3"}

# t NAME WANT -- CC-ARGS...: build NAME, run it (with $ENV_RUN / $ARGS_RUN), and require exit 0 and WANT in stdout
t() {
  local name=$1 want=$2; shift 3
  $CC "$@" -o "$out/$name$exe" || { echo "FAIL build $name" >&2; return 1; }
  local log
  log=$(env $ENV_RUN "$out/$name$exe" $ARGS_RUN 2>&1) || { echo "$log"; echo "FAIL $name (exit)" >&2; return 1; }
  grep -qF -- "$want" <<<"$log" || { echo "$log"; echo "FAIL $name: no \"$want\"" >&2; return 1; }
  echo "ok $name"
}
ENV_RUN="" ARGS_RUN=""
t fs_translate_fail "all cases passed" -- -std=gnu11 -Wall -Wextra -Wno-unused-function -Iruntime \
  tools/test_fs_translate_fail.c runtime/nvn/maxwell/translate.c
t nv_driver_version "all cases passed" -- -std=gnu11 -Wall -Wextra -Iruntime \
  tools/test_nv_driver_version.c runtime/nvn/vulkan/dlss_why.c
t dsu_client "all cases passed" -- -std=gnu11 -Wall -Wextra -Iruntime tools/test_dsu_client.c
t prompt_mouse "prompt mouse ok" -- -std=gnu11 -Wall -Werror tools/test_prompt_mouse.c
t ss_tpl "ss tpl ok" -- -std=gnu11 -Wall -Werror tools/test_ss_tpl.c
t motion "motion mapping: ok" -- -std=gnu11 -I. -x c tools/test_motion.c -lm
t freecam "all cases passed" -- -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_freecam.c
t kb_stick "all cases passed" -- -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_kb_stick.c
t gyro_bias "gyro bias: ok" -- -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_gyro_bias.c -lm
t glyph_roles "glyph roles: ok" -- -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_glyph_roles.c
t rumble_smooth "rumble smooth: ok" -- -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_rumble_smooth.c -lm
t bench_hud "bench hud: ok" -- -std=gnu11 -Wall -Wextra -Werror -Iruntime tools/test_bench_hud.c -lm
ARGS_RUN=$out t hotsample "ok" -- -std=gnu11 -O1 -DHOTSAMPLE_TEST -Iruntime runtime/hotsample.c tools/test_hotsample.c
ARGS_RUN=""
# shellcheck disable=SC2086
t audio_aux "send/return rings" -- -std=gnu11 -O1 tools/test_audio_aux.c $sdl_cflags $sdl_libs -lm $pthread
ENV_RUN=LARECOMP_AUDIO_NO_AUX=1 t audio_aux_off "NO_AUX leaves rings" -- -std=gnu11 -O1 tools/test_audio_aux.c \
  $sdl_cflags $sdl_libs -lm $pthread
ENV_RUN=""
t audio_splitter "stays left/right" -- -std=gnu11 -O1 tools/test_audio_splitter.c $sdl_cflags $sdl_libs -lm $pthread
if [ "$win" = 1 ]; then
  ARGS_RUN=$out/store t nv_core_find "all cases passed" -- -std=gnu11 -Wall -Wextra -Iruntime tools/test_nv_core_find.c
fi
echo "run_c_tests: all passed"
