# What Longshot's builder does that ours does not (study, 2026-12-17)

Read from a shallow clone of `git.magicbean.dev/MagicBeanDev/Longshot` (`6ab0675`, ~717k lines of Rust, one Cargo
workspace, ~40k lines in the builder's lifter crates). This is a reading of their docs and source (`AGENTS.md`,
`docs/dev/reference/builder.md`, crate READMEs, `cfg/src/table.rs`, `build-compile/src/{key,schedule}.rs`); nothing
from it has been run here and no Longshot code was copied.

## Why it is faster

Their measured numbers (Ryzen 9 7900X, 12c/24t, NVMe):

- first build 180 s: lift 5 s (cached) / 76 s single core cold, compile 164 s for ~1,000 units, finish 9 s;
- whole lift is ~5.7 GB of IR in 495 units, gen/ is 26 MB because unit texts are not kept; an unchanged build is 2 s;
- never-run functions at `-O0` (guest profile): first build 124 s vs 183 s at `-O1`, compiler time 1,858 s vs 3,233 s;
- link order from the profile's call graph (`lld --call-graph-ordering-file`, hfsort): 0.9 s against 11.4 s with cdsort.

Our comparison point: the game-code build through the Rust driver took 366 s for 1,361 objects, and 43k of 113k
functions still go to Python (`indirect_br` 23.4k, family `Other` 19.6k).

## The design choices behind it

1. **No fallback language on the player path.** Their Python (`requirements.txt`: numpy, pillow, unicorn, zstandard) is
   for dev scripts and tests only; "no player needs Python". Every discovered function is lifted. An instruction that
   does not decode, is undefined, or has no semantics yet becomes a **trap at its address** (`sem::Fault`): the guest
   stops there if it ever reaches it, the build goes on. Jump tables are recovered statically by evaluating the
   straight-line code before the `BR` symbolically (`cfg/src/table.rs`: bounds from `CMP` + `B.HI`/`B.HS`, masked
   indices, tables found through predecessors, unbounded tables read until an entry leaves the function); discovery of
   the whole game is 2 s. An unresolved indirect call goes through a runtime site cache, not an interpreter.
2. **A mid IR that is cheap to compile.** `mir`: blocks of typed SSA values over the guest state's locations, with the
   rule that **no value crosses a block** (state flows in `Loc`s, so no phis, and edits/splits cannot break SSA).
   Passes before the LLVM writer: `share_marks` (stores to one base in a straight run mark the span once),
   `simplify` (forward a location read after its write, share pure ops, remove dead writes/values), `split` (functions
   too big for the compiler cut at block boundaries into tail-call pieces).
3. **Sync only where it must.** `llvm::sync` is a dataflow over slots vs the context; a call spills/reloads only the
   registers the callee may read (whole-program read/write summaries per function, iterated to a fixed point). Without
   this every instruction round-trips its registers through the context. Fast paths (`Op::Checked`) inline the host's
   IEEE result and call a cold exact helper otherwise; interrupt polls are `preserve_mostcc` cold calls.
4. **Units by compile cost, not by count.** A function's cost is instructions + instr²/4096; a unit takes ~80k (hot
   20k, cold 240k), ends at stable places (hash of the next entry) so a change moves only its neighbours. Hot/cold come
   from a guest profile keyed by guest code. Our 1,500-function chunks make a single main unit of 95 MB.
5. **Keys all the way down.** `lift.key` hashes the lifter's own sources (into the binary by `build.rs`), edits' data,
   the image, options, site tables, the host sources the lift reads, npdm and the profile; a test fails if a dependency
   crate is missing from the key list. Each function, unit, object and link has its own key: an object's key is the
   compiler's identity (bytes, not path), flags, source content and **every header the depfile names** (direct mode
   like ccache, with a manifest per base key). Objects live in one content-addressed store shared across work folders,
   under one LRU budget with hard links. No path, builder version or build-wide option is in a key.
6. **The compile as a service.** Unit text is made lazily when the object is missing (text -> content hash -> store
   hit or `clang -x ir -` on **stdin**), so IR is never written; the scheduler starts the costliest jobs first under a
   memory gate that falls through to the next job that fits; a compile past an hour is treated as hung; child
   processes die with the builder; third-party objects ship prebuilt in the release pack; the IR writer has a "slim"
   mode (one-page marks, cold poll helpers, store-after-write sync, summaries) that shrinks the IR four ways.
7. **Tests that pin the design.** A `synthetic-game` crate builds a tiny AArch64 program end to end, runs it, rebuilds
   after a one-instruction change; every word's semantics is compared with Unicorn in game-free dev tests; the parity
   gates are scripted in-game runs that compare map/position/flags and the save files, with an explicit 2% noise band.
   Docs are per crate (parts, rules, tests) and the rules are enforced by tests where possible.

## What to take for SkywardRecomp, in order

1. **Lift every function in Rust: trap on an unsupported word, resolve jump tables statically.** This is the Python-
   free goal already agreed (docs/python-audit.md). Longshot's `cfg/src/table.rs` is the reference for the symbolic
   window; an unresolved indirect jump/call can route through the runtime like their `A64_IJUMP`/`A64_ICALL` caches,
   so no function needs an interpreter fallback.
2. **A simplify + sync pass over our MIR before the LLVM writer.** Our `lifted_*.ll` loads and stores `%struct.Cpu`
   per instruction and checks `@g_fnprof` (a `load volatile`) at every function entry. Forwarding/eliminating dead
   state writes and spilling only registers a callee may read would cut IR size and runtime cost at once. Even the
   cheap part (no volatile check per entry, one sync at calls) is a large win.
3. **Units by cost with a hot/cold split and per-unit keys.** Replace fixed 1,500-function chunks for the Rust-lifted
   set; keep an object store keyed by content+headers, and make the coverage/profile keyed by guest code (a hash of the
   function's words) instead of address + build ID. The address-table bug we just fixed (rows seeded from another
   build) is structurally impossible with code-hash keys.
4. **Compile from stdin, order links by a call-graph profile, and keep IR out of the output folder.** Our 1.8 GB of
   `.ll` is dead weight in every build; a content-hash store plus `clang -x ir -` removes it and makes rebuilds
   incremental per unit.
5. **A synthetic end-to-end game test in CI.** They build and run a made-up guest program, then rebuild after a one
   instruction change; we have per-crate unit tests and parity scripts but no end-to-end synthetic build.

## Caveats

Longshot targets one supported build with a much larger team and an existing modding/Rust host layer; its last 2 years
of tuning (summaries, slim IR, link order) is not portable overnight. The parts above are ordered by our measured
fallback and compile numbers, not by how polished Longshot's version is.
