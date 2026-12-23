#!/bin/bash
# Long-stride random walk (prints LARECOMP_INPUT): leaves the starting screen; SEED / STEPS env.
cd "$(dirname "$0")/.."
SK=builder/target/release/skytools; [ -x "$SK" ] || SK="cargo run -q --release --manifest-path builder/Cargo.toml -p skyward-tools --"
exec $SK explore-far
