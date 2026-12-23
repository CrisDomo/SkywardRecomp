#!/bin/bash
# tools/linux/rando_helper.sh <x86_64|aarch64> (inside the build container of that arch, tools/linux/appimage.sh):
# the game code generator, the Rust skywardgen binary (builder/crates/skywardgen, built by cargo, as `make gen-helper`),
# into build/linux/<arch>/helper/skywardgen, and the Rust .nsp extractor built by cargo (as `make extract-helper`) into
# helper/skywardextract — the directory package.sh copies, with tools/data/ beside the exe. (The inherited seed
# generator, rando-gen, is not built: its randomizer sources are not in this repository; package.sh ships it only when
# it exists.)
set -euo pipefail
cd "$(dirname "$0")/../.."
L=$PWD/build/linux/$1
RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo" cargo build --profile dist --locked --manifest-path builder/Cargo.toml -p skywardgen
rm -rf "$L/helper/skywardgen" && mkdir -p "$L/helper/skywardgen"
cp builder/target/dist/skywardgen "$L/helper/skywardgen/"
du -sh "$L/helper/skywardgen"
RUSTFLAGS="--remap-path-prefix=${CARGO_HOME:-$HOME/.cargo}=cargo" cargo build --profile dist --locked --manifest-path builder/Cargo.toml -p skyward-extractor
rm -rf "$L/helper/skywardextract" && mkdir -p "$L/helper/skywardextract/tools/data"
cp builder/target/dist/skywardextract "$L/helper/skywardextract/"
cp tools/data/expected-v*.json "$L/helper/skywardextract/tools/data/"
du -sh "$L/helper/skywardextract"
