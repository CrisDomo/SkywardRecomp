#!/bin/bash
# Deterministic input script used for the exploration runs (prints LARECOMP_INPUT); SEED / STEPS env.
cd "$(dirname "$0")/.."
SK=builder/target/release/skytools; [ -x "$SK" ] || SK="cargo run -q --release --manifest-path builder/Cargo.toml -p skyward-tools --"
exec $SK explore-input
