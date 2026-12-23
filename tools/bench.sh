#!/bin/bash
# The performance benchmark of the Rust builder and the game: one script, no game data in the repo.
#
#   tools/bench.sh tests                    cargo test --workspace
#   tools/bench.sh lift                     release skywardgen on main+sdk: wall, RSS, .ll bytes, units by opt
#   tools/bench.sh build                    lift all modules into generated/ + make build/skywardgame.so:
#                                           lift wall, units, compile wall, object bytes, .so bytes
#   tools/bench.sh run <tag> [seconds]      gamescope headless 1920x1080@60, scripted input: fps, busy/period
#                                           percentiles (frames >= 3300), max; BENCH_PERF=1 also perf samples
#   tools/bench.sh ab <A> <B> [rounds] [s]  alternate A/B/A/B... on run, medians and run-to-run noise
#
# Environment:
#   BENCH_DIR   results and scratch (default $HOME/.cache/skybench)
#   EXTRACTED   extracted 1.0.1 game folder (default $HOME/.cache/skyrecomp-v089-test/extracted)
#   TEMPLATE    data root to copy per run (default $HOME/.cache/skyrecomp-v089-test: save, cache, fsr,
#               skywardrecomp.ini with fps=auto, vsync=0)
#   BENCH_LIB   library for `run`/`ab` (default build/skywardgame.so)
#   BENCH_INPUT input script (default $BENCH_DIR/input.txt, seeded from input_final.txt if present)
# Results: $BENCH_DIR/results/<tag>.txt (one key=value line each), ab in $BENCH_DIR/results/ab.txt.
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
BENCH=${BENCH_DIR:-$HOME/.cache/skybench}
EXTRACTED=${EXTRACTED:-$HOME/.cache/skyrecomp-v089-test/extracted}
TEMPLATE=${TEMPLATE:-$HOME/.cache/skyrecomp-v089-test}
BENCH_LIB=${BENCH_LIB:-$ROOT/build/skywardgame.so}
mkdir -p "$BENCH/results"
if [ ! -f "$BENCH/input.txt" ]; then
  if [ -f "$HOME/.cache/skyprof.nln7/artifacts/input_final.txt" ]; then cp "$HOME/.cache/skyprof.nln7/artifacts/input_final.txt" "$BENCH/input.txt";
  else echo "missing $BENCH/input.txt (and no recorded input_final.txt)" >&2; exit 1; fi
fi

pct() { # <file> <p>
  sort -n "$1" | awk -v p="$2" '{a[NR]=$1} END{ if(NR==0){print "nan"; exit} r=p/100*(NR-1); i=int(r);
    if(i>=NR-1) printf "%.2f\n", a[NR]; else printf "%.2f\n", a[i+1]+(a[i+2]-a[i+1])*(r-i) }'
}

time_run() { # <label> <cmd...> ; echoes "wall=<s> rss_mb=<peak>" and runs the command
  local label=$1; shift
  local t0=$(date +%s%N) pid rss=0
  "$@" & pid=$!
  while kill -0 $pid 2>/dev/null; do
    local v=$(awk '/VmHWM/{print int($2/1024)}' /proc/$pid/status 2>/dev/null || echo 0)
    [ "${v:-0}" -gt "$rss" ] && rss=$v
    sleep 0.1
  done
  wait $pid
  local rc=$?
  local ms=$(( ($(date +%s%N) - t0) / 1000000 ))
  echo "wall_ms=$ms rss_mb=$rss rc=$rc"
}

cmd_tests() {
  cargo test --workspace --locked --manifest-path builder/Cargo.toml 2>&1 | tail -30
}

lift_one() { # <module> <nso> <base> <outdir> [extra args...]; prints metrics
  local mod=$1 nso=$2 base=$3 out=$4; shift 4
  rm -rf "$out"; mkdir -p "$out"
  local m; m=$(time_run "lift-$mod" "$ROOT/builder/target/release/skywardgen" "$mod" "$nso" "$base" "$out" "$@")
  local ll=$(du -sb "$out" | cut -f1)
  local units=$(ls "$out"/*.ll 2>/dev/null | wc -l)
  local o0=$(grep -l '; lifted O0' "$out"/*.ll 2>/dev/null | wc -l)
  local o1=$(grep -l '; lifted O1' "$out"/*.ll 2>/dev/null | wc -l)
  local o2=$(grep -l '; lifted O2' "$out"/*.ll 2>/dev/null | wc -l)
  echo "lift.$mod: $m ll_bytes=$ll units=$units O0=$o0 O1=$o1 O2=$o2"
}

cmd_lift() {
  cargo build --release --locked -q --manifest-path builder/Cargo.toml -p skywardgen
  lift_one sdk "$EXTRACTED/exefs/sdk" 0x7040000000 "$BENCH/lift/sdk" --hle runtime/hle/hle_symbols.txt ${BENCH_OPTBIG:+--opt-big "$BENCH_OPTBIG"}
  local extra=(); [ -n "${BENCH_HOT:-}" ] && extra+=(--hot "$BENCH_HOT"); [ -n "${BENCH_COLD:-}" ] && extra+=(--cold "$BENCH_COLD"); [ -n "${BENCH_OPTBIG:-}" ] && extra+=(--opt-big "$BENCH_OPTBIG")
  lift_one main "$EXTRACTED/exefs/main" 0x7000000000 "$BENCH/lift/main" --hle runtime/hle/hle_symbols.txt "${extra[@]}"
}

cmd_build() {
  cargo build --release --locked -q --manifest-path builder/Cargo.toml -p skywardgen
  local g="$BENCH/build/gen"; rm -rf "$g"; mkdir -p "$g"
  local out=()
  out+=("$(lift_one sdk "$EXTRACTED/exefs/sdk" 0x7040000000 "$g/sdk" --hle runtime/hle/hle_symbols.txt ${BENCH_OPTBIG:+--opt-big "$BENCH_OPTBIG"})")
  local extra=(); [ -n "${BENCH_HOT:-}" ] && extra+=(--hot "$BENCH_HOT"); [ -n "${BENCH_COLD:-}" ] && extra+=(--cold "$BENCH_COLD"); [ -n "${BENCH_OPTBIG:-}" ] && extra+=(--opt-big "$BENCH_OPTBIG")
  out+=("$(lift_one main "$EXTRACTED/exefs/main" 0x7000000000 "$g/main" --hle runtime/hle/hle_symbols.txt "${extra[@]}")")
  local s=$(time_run lift-subsdk0 "$ROOT/builder/target/release/skywardgen" subsdk0 "$EXTRACTED/exefs/subsdk0" 0x702d033000 "$g/subsdk0" --hle runtime/hle/hle_symbols.txt)
  local s1=$(time_run lift-subsdk1 "$ROOT/builder/target/release/skywardgen" subsdk1 "$EXTRACTED/exefs/subsdk1" 0x702d9fb000 "$g/subsdk1" --hle runtime/hle/hle_symbols.txt)
  rm -rf generated && mv "$g" generated
  local mc; mc=$(time_run make-gamelib make -j"$(nproc)" build/skywardgame.so)
  local objbytes=$(find build/obj -name '*.o' -printf '%s\n' 2>/dev/null | awk '{s+=$1} END{print s+0}')
  local objn=$(find build/obj -name '*.o' 2>/dev/null | wc -l)
  local sobytes=$(stat -c %s build/skywardgame.so 2>/dev/null || echo 0)
  for l in "${out[@]}"; do echo "$l"; done
  echo "lift.subsdk0: $s"; echo "lift.subsdk1: $s1"
  echo "compile.make: $mc objects=$objn obj_bytes=$objbytes lib_bytes=$sobytes"
}

cmd_run() {
  local tag=$1 dur=${2:-90}
  local lib=${BENCH_LIB}; [ -f "$lib.id" ] || { echo "missing $lib.id" >&2; exit 1; }
  local r="$BENCH/run_$tag"; rm -rf "$r"; mkdir -p "$r"
  for d in save cache fsr load; do [ -d "$TEMPLATE/$d" ] && cp -r "$TEMPLATE/$d" "$r/$d"; done
  cp "$TEMPLATE/skywardrecomp.ini" "$r/skywardrecomp.ini"
  sed -i 's/^fps = .*/fps = auto/; s/^vsync = .*/vsync = 0/' "$r/skywardrecomp.ini"
  grep -q '^vsync = ' "$r/skywardrecomp.ini" || echo 'vsync = 0' >> "$r/skywardrecomp.ini"
  ln -s "$EXTRACTED" "$r/extracted"
  # The app only loads a library whose id it was built for (runtime/gamelib.c): one app per library id prefix,
  # built once into $BENCH/apps/<prefix> with that GAMELIB_ID.
  local prefix; prefix=$(cut -d- -f1 "$lib.id")
  local appdir="$BENCH/apps/$prefix" bin="$BENCH/apps/$prefix/skywardrecomp"
  if [ ! -x "$bin" ]; then
    make -j"$(nproc)" B="$appdir" GAMELIB_ID="$prefix" "$bin" >"$BENCH/apps/$prefix.log" 2>&1 \
      || { echo "app build for $prefix failed: $BENCH/apps/$prefix.log" >&2; exit 1; }
  fi
  (
    cd "$r"
    export LARECOMP_DATA_ROOT="$r" LARECOMP_SETTINGS="$r/skywardrecomp.ini" LARECOMP_SAVE_DIR="$r/save"
    export LARECOMP_NO_LAUNCHER=1 LARECOMP_NO_AUDIO=1 LARECOMP_NO_MOVIE_AUDIO=1 LARECOMP_NO_UPDATE_CHECK=1
    export LARECOMP_FPS_INTERVAL=1 LARECOMP_WINDOW=1920x1080 LARECOMP_PAD_TYPE=nintendo LARECOMP_LOG_PACE=1 LARECOMP_LOG_HITCH_MS=33
    export LARECOMP_GAME_LIB="$lib" LARECOMP_INPUT="$(cat "$BENCH/input.txt")"
    gamescope --backend headless -W 1920 -H 1080 -r 60 -- "$bin" extracted > "$r/game.log" 2>&1 &
    local gp=$!
    # Less noise from the rest of the machine: the game's threads on fixed cores, at a higher priority (sudo -n; skipped
    # when not allowed). BENCH_CPUS=<list> (default 4-11).
    ( for _ in $(seq 1 100); do
        local gpid; gpid=$(pgrep -f "^$bin extracted" | head -1 || true)
        if [ -n "$gpid" ]; then
          taskset -a -p -c "${BENCH_CPUS:-4-11}" "$gpid" >/dev/null 2>&1 || true
          sudo -n renice -n -10 -p $(ls /proc/$gpid/task) >/dev/null 2>&1 || true
          break
        fi
        sleep 0.2
      done ) &
    if [ "${BENCH_STAT:-0}" = 1 ]; then
      sleep 50
      local pid; pid=$(pgrep -f "^$bin extracted" | head -1 || true)
      [ -n "$pid" ] && perf stat -x, -e instructions:u,cycles:u -p "$pid" -o "$r/stat.csv" -- sleep 50 >/dev/null 2>&1 || true
      sleep $((dur - 100))
    elif [ "${BENCH_PERF:-0}" = 1 ]; then
      sleep 50
      local pid; pid=$(pgrep -f "^$bin extracted" | head -1 || true)
      [ -n "$pid" ] && perf record -q -F 1999 -p "$pid" -o "$r/perf.data" -- sleep $((dur - 55)) >/dev/null 2>&1 || true
    else
      sleep "$dur"
    fi
    pkill -TERM -f "^$bin extracted" 2>/dev/null || true; sleep 4; pkill -KILL -f "^$bin extracted" 2>/dev/null || true
    wait $gp 2>/dev/null || true
  )
  local log="$r/skywardrecomp.log"
  grep -q "^\[gamelib\] $lib " "$log" || { echo "run $tag: $lib was not the library loaded: $(grep -m1 '^\[gamelib\]' "$log")" >&2; exit 1; }
  local pl="$r/pace.txt"; grep '^\[pace\]' "$log" | tail -n +3301 > "$pl" || true
  local n=$(wc -l < "$pl")
  if [ "$n" -lt 100 ]; then echo "run $tag: too few gameplay pace lines ($n); see $r/game.log" >&2; exit 1; fi
  awk '{print $3}' "$pl" > "$r/period.txt"; awk '{print $7}' "$pl" > "$r/busy.txt"; awk '{v=$15; sub(/,/,"",v); print v}' "$pl" > "$r/cpu.txt"
  local p50 b50 b95 b99 pmax fps over20 over33 c50
  c50=$(pct "$r/cpu.txt" 50)
  p50=$(pct "$r/period.txt" 50); pmax=$(sort -n "$r/period.txt" | tail -1)
  b50=$(pct "$r/busy.txt" 50); b95=$(pct "$r/busy.txt" 95); b99=$(pct "$r/busy.txt" 99)
  fps=$(awk '{s+=$1} END{printf "%.2f", 1000/(s/NR)}' "$r/period.txt")
  over20=$(awk '$1>20' "$r/period.txt" | wc -l); over33=$(awk '$1>33' "$r/period.txt" | wc -l)
  local fatal=$(grep -cE 'FATAL|\[crash\]' "$log" || true)
  local out="$BENCH/results/$tag.txt"
  printf 'tag=%s frames=%s fps=%s period_p50=%s period_max=%s busy_p50=%s busy_p95=%s busy_p99=%s cpu_p50=%s over20ms=%s over33ms=%s fatal=%s load=%s\n' \
    "$tag" "$n" "$fps" "$p50" "$pmax" "$b50" "$b95" "$b99" "$c50" "$over20" "$over33" "$fatal" "$(cut -d' ' -f1 /proc/loadavg)" | tee "$out"
  if [ -f "$r/stat.csv" ]; then
    local ins cyc
    ins=$(awk -F, '$3 ~ /instructions/ {print $1}' "$r/stat.csv"); cyc=$(awk -F, '$3 ~ /cycles/ {print $1}' "$r/stat.csv")
    echo "stat: instr_per_frame=$(awk -v i="$ins" 'BEGIN{printf "%.0f", i/3000}') cycles_per_frame=$(awk -v c="$cyc" 'BEGIN{printf "%.0f", c/3000}')" | tee -a "$out"
  fi
  if [ -f "$r/perf.data" ]; then
    perf report -i "$r/perf.data" --stdio --no-children --sort dso,sym --percent-limit 0.2 > "$r/perf.txt" 2>/dev/null || true
    local libpct top
    libpct=$(awk -v so="skywardgame.so" '$0 ~ /%/ && $0 ~ so { for(i=1;i<=NF;i++) if($i ~ /%$/){ v=$i; sub(/%/,"",v); s+=v } } END{printf "%.1f", s+0}' "$r/perf.txt")
    top=$(grep -E 'skywardgame\.so' "$r/perf.txt" | head -1 | sed -E 's/^ *//; s/ +/ /g' | cut -c1-80)
    echo "perf: lib_pct=$libpct top=$top" | tee -a "$out"
  fi
}

cmd_ab() {
  local a=$1 b=$2 rounds=${3:-3} dur=${4:-90}
  local out="$BENCH/results/ab.txt"; : > "$out"
  for i in $(seq 1 "$rounds"); do
    for v in A B; do
      local lib=$a; [ "$v" = B ] && lib=$b
      BENCH_LIB=$lib cmd_run "ab${i}${v}" "$dur" >> "$out"
    done
  done
  echo "--- medians A vs B ---" | tee -a "$out"
  awk '
    { tag=$1; for(i=2;i<=NF;i++){ split($i,kv,"="); if(kv[1]=="busy_p50") b[tag]=kv[2]; if(kv[1]=="busy_p95") b95[tag]=kv[2]; if(kv[1]=="fps") fps[tag]=kv[2] } }
    END { for (t in b) { side=substr(t,length(t),1); bb[side]=bb[side]" "b[t]; bb95[side]=bb95[side]" "b95[t]; ff[side]=ff[side]" "fps[t] }
          for (s in bb) { n=split(bb[s],x," "); asort(x); printf "%s busy_p50 med=%.3f (runs:%s)\n", s, x[int((n+1)/2)], bb[s] }
          for (t in b) if (substr(t,length(t),1)=="A") { u=substr(t,1,length(t)-1) "B"; if (u in b) { d[++nd]=b[u]-b[t]; dl=dl sprintf(" %+.2f", b[u]-b[t]) } }
          if (nd) { asort(d); printf "paired B-A busy_p50: median %+.3f (rounds:%s)\n", d[int((nd+1)/2)], dl } }' "$out" | sort | tee -a "$out"
}

case "${1:-}" in
  tests) cmd_tests ;;
  lift) cmd_lift ;;
  build) cmd_build ;;
  run) shift; cmd_run "$@" ;;
  ab) shift; cmd_ab "$@" ;;
  *) sed -n '2,22p' "$0"; exit 2 ;;
esac
