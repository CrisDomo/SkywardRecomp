//! Per-module lift driver.
//!
//! Pipeline order (coordinator ruling, Task 7): for each discovered
//! function the driver runs `sem::lower_function`, then `mir::verify`,
//! then `passes::run`, then `llvm::emit_module`. Verify-before-passes
//! is load-bearing: v1 `passes` const-folding is dominance-blind and
//! is sound only on verified MIR (Task 4 review Minor). The order is
//! enforced here in [`run_module`], not left to callers.
//!
//! Every discovered function is a lift candidate (the coverage registry
//! is retired). [`run_module`] demotes functions it cannot actually
//! lift — `sem` rejects the word (exclusives, System beyond hints),
//! `mir::verify` rejects the MIR, a `CallHelper` fails registry/arity
//! pre-validation ([`helpers_valid`]), the function contains an
//! indirect `br` the cfg does not structure, or a caller forces it
//! into the fallback set — so the final lifted ∪ fallback is always
//! the whole cfg function set, disjoint. The skywardgen driver treats
//! any remaining fallback function as a hard error: there is no C
//! fallback generator.
//!
//! Patch sites: module `main` lowers via
//! `sem::lower_function_patched` only when the skywardgen driver
//! resolves the patch set by build ID and passes `Some(..)` through
//! [`run_module_with_patches`] / [`run_module_with_cold`]; patched
//! lowering is guarded to `cfg.module == "main"` here. Calling
//! [`run_module`] directly with `None` keeps the old all-fallback
//! default for main.
//!
//! Units: lifted functions are grouped by opt level (`--hot` at O2,
//! `--cold` at O0, everything else O1) into `.ll` units of at most
//! `chunk_functions` functions, named by `skyward_llvm::unit_file_name`
//! with a global sequence across the groups. Tables (`<name>_table.c`,
//! plus `main_build_id.txt` for the main module) are produced here from
//! the cfg union set.
//!
//! Addr-map (spec §11): [`addr_map_rows`] emits one TSV row per cfg
//! function naming its `.ll` unit (a fallback row has an empty
//! unit/path; successful generation has no fallback functions). Rows
//! are per module; skywardgen merges them sorted by (module, guest_lo)
//! into `<outdir>/addr-map.tsv` under the [`ADDR_MAP_HEADER`] line plus
//! a `# base` line per module so `skywardgen sym` derives bases/ranges
//! from the map itself (spec D5 — no hardcoded module bases).

/// Big functions to optimise anyway, for the writer (skywardgen --opt-big).
pub use skyward_llvm::set_opt_big;
use std::collections::{BTreeMap, BTreeSet};
// Re-exported so the `skywardgen sym` consumer can disassemble via
// `a64::decode` through its existing `skyward-lift` dependency.
use skyward_a64::Family;
pub use skyward_a64::{decode, Decoded, InsnKind};
use skyward_cfg::{CfgFunction, CfgModule};
use skyward_image::NsoImage;
use skyward_llvm::{emit_module_with, is_opt_big, too_costly, unit_file_name, FlagReaders, UnitMeta};
use skyward_mir::{helper_sig, HelperTy, Instr, MirFunction};
pub use skyward_passes::OptLevel;

/// Why `sem::lower_function` rejected a function, sub-classified
/// from the rejected word for the demotion census (Phase-2 coverage
/// order follows these counts). `Other` covers decode failures,
/// `Unsupported(0)` (word lookup miss), and every remaining reject.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum SemRejectKind {
    Exclusive,
    System,
    ConditionalExternal,
    Other,
}

/// First-reason-wins demotion order (locked): a function counts
/// under exactly the first reason that takes it out of the lifted
/// set, so `lifted + demotions.sum() == cfg total` and the demoted
/// reasons partition `fallback_addrs` exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum DemoteReason {
    MainAllFallback,
    ForceFallback,
    IndirectBr,
    SemReject(SemRejectKind),
    VerifyReject,
    HelperInvalid,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DemoteCounts(pub BTreeMap<DemoteReason, usize>);

fn bump(counts: &mut DemoteCounts, reason: DemoteReason, n: usize) {
    if n > 0 {
        *counts.0.entry(reason).or_insert(0) += n;
    }
}

/// Classify a `sem` rejection from the rejected word + cfg. The cfg
/// carries addresses only, so a conditional-branch word's pc is
/// recovered by shape: in `cfg::discover` output a `Bcond` is the
/// last insn of its block and its target is recorded in
/// `branch_targets` -- candidate pcs are block-final addrs matching
/// that target (all block-final addrs when no targets are recorded,
/// e.g. hand-built test cfgs). External means the taken target or
/// the fallthrough is not a block head, mirroring the `sem` reject.
pub fn sem_reject_kind(cfg: &CfgFunction, err: &skyward_a64::Unsupported) -> SemRejectKind {
    let word = err.0;
    if word == 0 {
        return SemRejectKind::Other;
    }
    let Ok(d) = decode(word, 0) else {
        return SemRejectKind::Other;
    };
    if (word >> 24) & 0x3F == 0b001000 {
        return SemRejectKind::Exclusive;
    }
    if d.family == Family::System {
        return SemRejectKind::System;
    }
    // Only the three conditional subforms `sem::branch` accepts
    // (b.cond / cbz-cbnz / tbz-tbnz) can reject as external.
    let cond_subform =
        (word >> 25) & 0x7F == 0b0101010 || (word >> 25) & 0x3F == 0b011010 || (word >> 25) & 0x3F == 0b011011;
    if d.kind == InsnKind::Bcond && cond_subform {
        for insns in cfg.blocks.values() {
            let Some(&pc) = insns.last() else { continue };
            let target = pc.wrapping_add(d.imm as u64);
            if !cfg.branch_targets.is_empty() && !cfg.branch_targets.contains(&target) {
                continue;
            }
            let fall = pc.wrapping_add(4);
            if !cfg.blocks.contains_key(&target) || !cfg.blocks.contains_key(&fall) {
                return SemRejectKind::ConditionalExternal;
            }
        }
    }
    SemRejectKind::Other
}

/// One emitted `.ll` unit (Shared types).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LlUnit {
    pub module: String,
    pub file_name: String,
    pub text: String,
    pub functions: BTreeSet<u64>,
    pub opt: OptLevel,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiftOutcome {
    pub units: Vec<LlUnit>,
    /// Functions not lifted to `.ll` (generation fails on a non-empty set):
    /// every cfg function not in any unit, exactly.
    pub fallback_addrs: BTreeSet<u64>,
    /// Table file contents in write order: `[0]` is `<module>_table.c`;
    /// `[1]` (main module only) is `main_build_id.txt`.
    pub tables: Vec<String>,
    /// Per-reason demotion census: `lifted + demotions sum == cfg
    /// total`, and the demoted reasons partition `fallback_addrs`.
    pub demotions: DemoteCounts,
}

/// `<name>_table.c` content exactly as `tools/gen.py:840-852` emits it
/// for the given (sorted) address set: declarations, `fn_addrs`,
/// `fn_ptrs`, `fn_count`, with `hx()`-style `0x<hex>ull` addresses.
pub fn table_text(module: &str, addrs: &BTreeSet<u64>) -> String {
    let mut out = String::from("#include \"cpu.h\"\n");
    for a in addrs {
        out.push_str(&format!("void f_{a:x}(Cpu *c);\n"));
    }
    out.push_str(&format!("const uint64_t {module}_fn_addrs[] = {{\n"));
    let addr_list: Vec<String> = addrs.iter().map(|a| format!("0x{a:x}ull")).collect();
    out.push_str(&addr_list.join(",\n"));
    out.push_str("};\n");
    out.push_str(&format!("const GuestFn {module}_fn_ptrs[] = {{\n"));
    let ptr_list: Vec<String> = addrs.iter().map(|a| format!("f_{a:x}")).collect();
    out.push_str(&ptr_list.join(",\n"));
    out.push_str("};\n");
    out.push_str(&format!("const uint64_t {module}_fn_count = {};\n", addrs.len()));
    out
}

/// `main_build_id.txt` content exactly as `tools/gen.py:853-854`:
/// the canonical 40-uppercase-hex build ID from `versions.h` (for a
/// supported version this is `img.build_id` uppercased and zero-padded
/// to 40 digits) plus a newline.
fn main_build_id_text(img: &NsoImage) -> String {
    let mut bid: String =
        img.build_id.chars().filter(|c| c.is_ascii_hexdigit()).take(40).collect::<String>().to_ascii_uppercase();
    while bid.len() < 40 {
        bid.push('0');
    }
    format!("{bid}\n")
}

/// `(text_lo, words)` for `img` — the word slice patch resolution
/// (`sem::patches::resolve_patches`) verifies against (guest base =
/// text lo). Shared with the generation driver (Task 6 wiring).
pub fn text_words(img: &NsoImage) -> (u64, Vec<u32>) {
    let lo = u64::try_from(img.base as u128 + img.text.0 as u128).expect("text range overflows u64");
    let nwords = (img.text.1 / 4) as usize;
    let words: Vec<u32> = (0..nwords).map(|i| img.word(lo + 4 * i as u64)).collect();
    (lo, words)
}

/// Pre-emit helper validation (demote-on-unsupported, like the
/// `sem`/`verify` gates): every `CallHelper` in `mir` must name a
/// symbol registered in `mir::HELPER_SIGS` and carry exactly as
/// many MIR args as the signature has explicit params. `CpuPtr`
/// params are implicit -- the writer supplies `%cpu` for them and
/// they consume no MIR arg (Task 5/6 convention) -- and a `Void`
/// param would panic in the writer, so it also fails here. This
/// keeps any future sem/helper drift a one-function demotion to
/// fallback instead of a panic across the `emit_module` boundary;
/// `emit_module`'s own panic contract is unchanged.
fn helpers_valid(mir: &MirFunction) -> bool {
    for block in &mir.blocks {
        for instr in &block.instrs {
            if let Instr::CallHelper { symbol, args } = instr {
                let Some(sig) = helper_sig(symbol) else {
                    return false;
                };
                if sig.params.contains(&HelperTy::Void) {
                    return false;
                }
                let explicit = sig.params.iter().filter(|p| **p != HelperTy::CpuPtr).count();
                if args.len() != explicit {
                    return false;
                }
            }
        }
    }
    true
}

/// `f` over `items` on every processor, `grain` items at a time; the results come back in the items' order, so the
/// output never depends on how the threads were scheduled.
pub fn par_map<T: Sync, R: Send>(items: &[T], grain: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let grain = grain.max(1);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(items.len().div_ceil(grain));
    if threads <= 1 {
        return items.iter().map(f).collect();
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    let mut parts: Vec<(usize, Vec<R>)> = std::thread::scope(|s| {
        let work = || {
            let mut done = Vec::new();
            loop {
                let at = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed) * grain;
                if at >= items.len() {
                    return done;
                }
                let end = (at + grain).min(items.len());
                done.push((at, items[at..end].iter().map(&f).collect::<Vec<R>>()));
            }
        };
        let running: Vec<_> = (0..threads).map(|_| s.spawn(work)).collect();
        running.into_iter().flat_map(|t| t.join().unwrap_or_else(|e| std::panic::resume_unwind(e))).collect()
    });
    parts.sort_unstable_by_key(|(at, _)| *at);
    parts.into_iter().flat_map(|(_, r)| r).collect()
}

/// Lift one module: partition, then lower/verify/passes/emit each
/// covered function (see module docs for the enforced order), demoting
/// anything that does not survive to the fallback set. `hot` lists
/// functions that get O2 units; `force_fallback` demotes regardless of
/// liftability; `chunk_functions` caps functions per `.ll` unit (0
/// means 1). Via this entry point module `main` is all-fallback (None
/// set; module docs: patch-site rule) — the generation driver passes
/// `Some(..)` for main via [`run_module_with_patches`].
pub fn run_module(
    img: &NsoImage,
    cfg: &CfgModule,
    hot: &BTreeSet<u64>,
    force_fallback: &BTreeSet<u64>,
    chunk_functions: usize,
) -> LiftOutcome {
    run_module_with_patches(img, cfg, hot, force_fallback, chunk_functions, None)
}

/// [`run_module`] with an optional resolved patch set: `None`
/// reproduces the Phase-1 behavior exactly (module `main` demoted
/// `MainAllFallback`); `Some(set)` lifts
/// main via `sem::lower_function_patched` with the set's applied
/// map (skipped sites lower as their original instructions).
/// Guard (controller ruling, Task 6): patched lowering applies
/// ONLY when `cfg.module == "main"`; any other module handed
/// `Some(set)` lowers unpatched (main patches must never apply
/// to sdk/extra on address overlap — pinned by
/// `sdk_with_patch_set_lowers_unpatched`).
pub fn run_module_with_patches(
    img: &NsoImage,
    cfg: &CfgModule,
    hot: &BTreeSet<u64>,
    force_fallback: &BTreeSet<u64>,
    chunk_functions: usize,
    patches: Option<&skyward_sem::patches::PatchSet>,
) -> LiftOutcome {
    run_module_full(img, cfg, hot, &BTreeSet::new(), force_fallback, chunk_functions, patches)
}

/// [`run_module_with_patches`] plus a cold set (addresses from a profile, like `hot`): a cold function gets its own
/// O0 unit group (compiled at -O0, much cheaper for code that rarely runs).
#[allow(clippy::too_many_arguments)]
pub fn run_module_with_cold(
    img: &NsoImage,
    cfg: &CfgModule,
    hot: &BTreeSet<u64>,
    cold: &BTreeSet<u64>,
    force_fallback: &BTreeSet<u64>,
    chunk_functions: usize,
    patches: Option<&skyward_sem::patches::PatchSet>,
) -> LiftOutcome {
    run_module_full(img, cfg, hot, cold, force_fallback, chunk_functions, patches)
}

#[allow(clippy::too_many_arguments)]
fn run_module_full(
    img: &NsoImage,
    cfg: &CfgModule,
    hot: &BTreeSet<u64>,
    cold: &BTreeSet<u64>,
    force_fallback: &BTreeSet<u64>,
    chunk_functions: usize,
    patches: Option<&skyward_sem::patches::PatchSet>,
) -> LiftOutcome {
    let (lo, words) = text_words(img);

    // Demotion census (first-reason-wins, see DemoteReason): counting
    // only -- each demote site below keeps its existing behavior.
    let mut demotions = DemoteCounts::default();

    let addrs: Vec<u64> = cfg.functions.keys().copied().collect();
    let lift_one = |addr: &u64| -> Result<(u64, OptLevel, MirFunction), DemoteReason> {
        if cfg.module == "main" && patches.is_none() {
            return Err(DemoteReason::MainAllFallback); // patch sites: main stays fully in fallback (module docs)
        }
        if force_fallback.contains(addr) {
            return Err(DemoteReason::ForceFallback);
        }
        let f = &cfg.functions[addr];
        let opt = if cold.contains(addr) {
            OptLevel::O0
        } else if hot.contains(addr) || is_opt_big(*addr) {
            OptLevel::O2
        } else {
            OptLevel::O1
        };
        // Guard: patched lowering only for module main (see doc
        // comment); sdk/extra with Some(set) lower unpatched.
        let lowered = match patches {
            Some(set) if cfg.module == "main" => skyward_sem::lower_function_patched(f, &words, lo, &set.applied),
            _ => skyward_sem::lower_function(f, &words, lo),
        };
        let mut mir = lowered.map_err(|e| {
            let reason = DemoteReason::SemReject(sem_reject_kind(f, &e));
            if std::env::var_os("SKYWARDGEN_DEBUG_REJECT").is_some() {
                let d = skyward_a64::decode(e.0, *addr);
                eprintln!(
                    "[reject] module={} addr={:#x} word={:#010x} reason={:?} decode={:?}",
                    cfg.module, addr, e.0, reason, d
                );
            }
            reason // exclusives, System beyond hints, ...
        })?;
        if skyward_mir::verify(&mir).is_err() {
            return Err(DemoteReason::VerifyReject);
        }
        // Verify-before-passes (module docs): passes run only here,
        // on already-verified MIR.
        skyward_passes::run(&mut mir, opt);
        let opt = if too_costly(&mir, opt == OptLevel::O2) { OptLevel::O0 } else { opt };
        // Helper pre-validation (see helpers_valid): demote to
        // fallback rather than letting emit_module panic on an
        // unregistered symbol or arity drift. Fallback is
        // cfg - lifted, computed below.
        if !helpers_valid(&mir) {
            return Err(DemoteReason::HelperInvalid);
        }
        Ok((*addr, opt, mir))
    };
    let mut lifted: Vec<(u64, OptLevel, MirFunction)> = Vec::with_capacity(addrs.len());
    for r in par_map(&addrs, 64, lift_one) {
        match r {
            Ok(f) => lifted.push(f),
            Err(reason) => bump(&mut demotions, reason, 1),
        }
    }

    let lifted_addrs: BTreeSet<u64> = lifted.iter().map(|(a, _, _)| *a).collect();
    let union: BTreeSet<u64> = cfg.functions.keys().copied().collect();
    let fallback_addrs: BTreeSet<u64> = union.difference(&lifted_addrs).copied().collect();

    let chunk = chunk_functions.max(1);
    let mut plan = Vec::new(); // (unit, its functions), numbered in order before any text is written
    for opt in [OptLevel::O2, OptLevel::O1, OptLevel::O0] {
        let group: Vec<&(u64, OptLevel, MirFunction)> = lifted.iter().filter(|(_, o, _)| *o == opt).collect();
        for chunk_fns in split_units(&group, chunk) {
            plan.push((UnitMeta { module: cfg.module.clone(), seq: plan.len() as u32, opt }, chunk_fns));
        }
    }
    let mirs: Vec<&MirFunction> = lifted.iter().map(|(_, _, f)| f).collect();
    // (every function of the module must be known: one left to the fallback could read anything)
    let readers = fallback_addrs.is_empty().then(|| FlagReaders::new(&mirs));
    if let Some(r) = &readers {
        eprintln!(
            "[skywardgen] {}: {} function(s) read the flags they are entered with",
            cfg.module,
            r.entries().len()
        );
    }
    let units = par_map(&plan, 1, |(meta, chunk_fns)| {
        let fns: Vec<&MirFunction> = chunk_fns.iter().map(|(_, _, f)| f).collect();
        LlUnit {
            module: cfg.module.clone(),
            file_name: unit_file_name(meta),
            text: emit_module_with(meta, &fns, readers.as_ref()),
            functions: chunk_fns.iter().map(|(a, _, _)| *a).collect(),
            opt: meta.opt,
        }
    });

    drop(plan);
    std::thread::spawn(move || drop(lifted)); // (close to a second for main's MIR; nothing waits for it)

    let mut tables = vec![table_text(&cfg.module, &union)];
    if cfg.module == "main" {
        tables.push(main_build_id_text(img));
    }

    LiftOutcome { units, fallback_addrs, tables, demotions }
}

// ---------------------------------------------------------------------
// Addr-map emission (spec §11, TSV v1): one row per cfg function,
// `module \t guest_lo \t guest_hi \t symbol(f_<addr>) \t unit_file
// \t kind(ll|c) \t path`, sorted by (module, guest_lo) once merged by
// skywardgen generation. `path` is the unit/chunk file name relative
// to the outdir the map lives in.

/// First line of every `addr-map.tsv` (format version marker).
pub const ADDR_MAP_HEADER: &str = "# skyward-addr-map v1";

/// `# base\t<module>\t0x<base:x>` comment line recording the module
/// base the builder used, so `skywardgen sym` never hardcodes bases
/// (spec D5).
pub fn addr_map_base_line(module: &str, base: u64) -> String {
    format!("# base\t{module}\t0x{base:x}\n")
}

/// One addr-map row (Shared types signature), newline-terminated.
pub fn addr_map_row(module: &str, f: &CfgFunction, unit_file: &str, kind: &str, path: &str) -> String {
    format!("{module}\t0x{lo:x}\t0x{hi:x}\tf_{lo:x}\t{unit_file}\t{kind}\t{path}\n", lo = f.entry, hi = f.end,)
}

/// Per-module addr-map rows for one [`run_module`] outcome, sorted by
/// guest_lo (cfg iteration order): every cfg function exactly once.
/// Lifted functions are `ll` rows naming their unit file; the rest
/// are fallback rows with empty unit/path (successful generation has
/// no fallback functions).
pub fn addr_map_rows(cfg: &CfgModule, outcome: &LiftOutcome) -> Vec<String> {
    let mut ll_unit: BTreeMap<u64, &str> = BTreeMap::new();
    for unit in &outcome.units {
        for addr in &unit.functions {
            ll_unit.insert(*addr, unit.file_name.as_str());
        }
    }
    cfg.functions
        .values()
        .map(|f| {
            if let Some(file) = ll_unit.get(&f.entry) {
                addr_map_row(&cfg.module, f, file, "ll", file)
            } else {
                addr_map_row(&cfg.module, f, "", "c", "")
            }
        })
        .collect()
}

// ---------------------------------------------------------------------
// EH-frame function starts: port of tools/analyze.py:28-51
// (`eh_frame_functions` / `read_encoded`), reading MOD0's eh_start from
// the loaded image (the image crate does not surface it). Image
// offsets, as `cfg::discover` expects. Malformed headers yield no
// starts (see module docs).

fn bytes_at(img: &NsoImage, off: usize, len: usize) -> Option<&[u8]> {
    img.image.get(off..off.checked_add(len)?)
}

fn read_encoded(img: &NsoImage, off: usize, enc: u8, pc_base: usize) -> Option<(i128, usize)> {
    let fmt = enc & 0x0F;
    let app = enc & 0x70;
    let (mut v, size): (i128, usize) = match fmt {
        0x0B => (i32::from_le_bytes(bytes_at(img, off, 4)?.try_into().ok()?) as i128, 4),
        0x03 => (u32::from_le_bytes(bytes_at(img, off, 4)?.try_into().ok()?) as i128, 4),
        0x0C => (i64::from_le_bytes(bytes_at(img, off, 8)?.try_into().ok()?) as i128, 8),
        0x04 => (u64::from_le_bytes(bytes_at(img, off, 8)?.try_into().ok()?) as i128, 8),
        _ => return None,
    };
    if app == 0x10 {
        v += off as i128;
    } else if app == 0x30 {
        v += pc_base as i128;
    }
    Some((v, size))
}

fn eh_start(img: &NsoImage) -> Option<usize> {
    let mod0_bytes = bytes_at(img, 4, 4)?;
    let mod0 = u32::from_le_bytes(mod0_bytes.try_into().ok()?) as usize;
    if bytes_at(img, mod0, 4)? != b"MOD0" {
        return None;
    }
    // rel(3) is the 4th MOD0 relative pointer, at MOD0+4+3*4.
    let rel = i32::from_le_bytes(bytes_at(img, mod0 + 16, 4)?.try_into().ok()?) as i128;
    usize::try_from(mod0 as i128 + rel).ok()
}

/// Function-start image offsets from `.eh_frame_hdr`'s binary search
/// table (`tools/analyze.py:28-51`). Empty when there is no usable
/// header.
pub fn eh_frame_starts(img: &NsoImage) -> Vec<u64> {
    fn go(img: &NsoImage) -> Option<Vec<u64>> {
        let hdr = eh_start(img)?;
        if hdr == 0 {
            return Some(Vec::new());
        }
        let header = bytes_at(img, hdr, 4)?;
        let (_ver, ptr_enc, cnt_enc, tbl_enc) = (header[0], header[1], header[2], header[3]);
        let mut off = hdr + 4;
        let (_, sz) = read_encoded(img, off, ptr_enc, hdr)?;
        off += sz;
        let (count, sz) = read_encoded(img, off, cnt_enc, hdr)?;
        off += sz;
        let count = usize::try_from(count).ok()?;
        let mut starts = Vec::new();
        for _ in 0..count {
            let (loc, sz) = read_encoded(img, off, tbl_enc, hdr)?;
            off += sz;
            let (_, sz) = read_encoded(img, off, tbl_enc, hdr)?;
            off += sz;
            if let Ok(start) = u64::try_from(loc) {
                starts.push(start);
            }
        }
        Some(starts)
    }
    go(img).unwrap_or_default()
}

/// Cost of one lifted function for unit packing: MIR ops plus their square over 4096 (LLVM's passes grow faster than
/// a function's size; Longshot's unit cost, scaled to our MIR). Empty functions cost 1.
fn unit_cost(f: &MirFunction) -> u64 {
    let ops: u64 = f.blocks.iter().map(|b| b.instrs.len() as u64 + 1).sum();
    let ops = ops.max(1);
    ops + ops * ops / 4096
}

/// A stable boundary cue: the entry address mixed, top four bits zero (~1 in 16 functions).
fn boundary_cue(addr: u64) -> bool {
    let mut x = addr.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    x ^= x >> 29;
    x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x >> 60 == 0
}

/// Cut one opt-level group into units by compile cost (budget 80,000, about 11 MB of IR): a unit ends after half the
/// budget at a boundary cue, or before a function that would take it past the budget; `max_fns` (the --chunk flag) is
/// also a hard cap. A function over the budget is a unit by itself.
fn split_units<'a>(
    group: &[&'a (u64, OptLevel, MirFunction)],
    max_fns: usize,
) -> Vec<Vec<&'a (u64, OptLevel, MirFunction)>> {
    const BUDGET: u64 = 80_000;
    let mut out: Vec<Vec<&'a (u64, OptLevel, MirFunction)>> = Vec::new();
    let mut cur: Vec<&'a (u64, OptLevel, MirFunction)> = Vec::new();
    let mut cost = 0u64;
    for item in group {
        let c = unit_cost(&item.2);
        let cut = !cur.is_empty()
            && (cur.len() >= max_fns || cost + c > BUDGET || (cost >= BUDGET / 2 && boundary_cue(item.0)));
        if cut {
            out.push(std::mem::take(&mut cur));
            cost = 0;
        }
        cur.push(*item);
        cost += c;
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use skyward_cfg::{CfgFunction, CfgModule};
    use skyward_image::NsoImage;
    use std::collections::{BTreeMap, BTreeSet};

    const BASE: u64 = 0x7000_0000_0000;
    const NOP: u32 = 0xD503_201F;
    const RET: u32 = 0xD65F_03C0;
    const ADD_IMM: u32 = 0x9100_0420; // add x0, x0, #1
    const FADD: u32 = 0x1E22_2820; // fadd s0, s1, s2
    const SVC: u32 = 0xD400_0001; // svc #0
    const LDXR: u32 = 0xC842_0020; // ldxr x0, [x1] (exclusive, Phase 2)
    const BR_X0: u32 = 0xD61F_0000; // br x0 (indirect, jump tables)
    const BCOND_EXT_EQ: u32 = 0x5400_0200; // b.eq .+0x40 (target outside the function)
    const BL_PLUS10: u32 = 0x9400_0004; // bl .+0x10
    const MOVWIDE_BAD_OPC: u32 = 0xB280_0020; // move-wide opc=01 (decode Err -> Other)

    fn image(words: &[u32], name: &str, build_id: &str) -> NsoImage {
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for w in words {
            bytes.extend_from_slice(&w.to_le_bytes());
        }
        NsoImage {
            name: name.to_string(),
            base: BASE,
            build_id: build_id.to_string(),
            text: (0, (words.len() * 4) as u32),
            image: bytes,
            syms: Vec::new(),
            relocs: Vec::new(),
        }
    }

    fn cfg_fn(entry: u64, insns: &[u64]) -> CfgFunction {
        let end = *insns.last().unwrap() + 4;
        let mut blocks = BTreeMap::new();
        blocks.insert(entry, insns.to_vec());
        CfgFunction {
            entry,
            end,
            blocks,
            call_targets: BTreeSet::new(),
            branch_targets: BTreeSet::new(),
            jump_tables: Default::default(),
        }
    }

    fn cfg_module(module: &str, fns: Vec<CfgFunction>) -> CfgModule {
        CfgModule { module: module.to_string(), base: BASE, functions: fns.into_iter().map(|f| (f.entry, f)).collect() }
    }

    fn one_fn_module(words: &[u32], module: &str) -> (NsoImage, CfgModule) {
        let img = image(words, module, "");
        let cfg = cfg_module(module, vec![cfg_fn(BASE, &[BASE, BASE + 4])]);
        (img, cfg)
    }

    #[test]
    fn lifts_covered_add_and_ret() {
        let (img, cfg) = one_fn_module(&[ADD_IMM, RET], "synth");
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert!(out.fallback_addrs.is_empty());
        assert_eq!(out.units.len(), 1);
        let unit = &out.units[0];
        assert_eq!(unit.module, "synth");
        assert_eq!(unit.file_name, "lifted_synth_000.ll");
        assert_eq!(unit.functions, BTreeSet::from([BASE]));
        assert_eq!(unit.opt, OptLevel::O1);
        assert!(
            unit.text.contains("define void @f_700000000000(ptr"),
            "unit text must define the guest function:\n{}",
            unit.text
        );
        assert_eq!(
            out.tables,
            vec![concat!(
                "#include \"cpu.h\"\n",
                "void f_700000000000(Cpu *c);\n",
                "const uint64_t synth_fn_addrs[] = {\n",
                "0x700000000000ull};\n",
                "const GuestFn synth_fn_ptrs[] = {\n",
                "f_700000000000};\n",
                "const uint64_t synth_fn_count = 1;\n",
            )
            .to_string()]
        );
    }

    #[test]
    fn hot_function_gets_o2_unit() {
        let (img, cfg) = one_fn_module(&[ADD_IMM, RET], "synth");
        let out = run_module(&img, &cfg, &BTreeSet::from([BASE]), &BTreeSet::new(), 1500);
        assert_eq!(out.units.len(), 1);
        assert_eq!(out.units[0].opt, OptLevel::O2);
    }

    const LDXP_PAIR: u32 = 0xC862_0020; // exclusive pair/CAS form (o1=1)

    #[test]
    fn exclusive_pair_lifts_via_excl_helpers() {
        // Exclusive pair/CAS lifts since 6ebfca2d (the pair monitor lives in Cpu): ldxp lowers to
        // excl_ldxp64 + excl_ldxp64_hi instead of falling back.
        let (img, cfg) = one_fn_module(&[LDXP_PAIR, RET], "synth");
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(out.units.len(), 1);
        assert!(out.fallback_addrs.is_empty());
        assert!(out.units[0].text.contains("@excl_ldxp64"), "pair must lower to its helpers:\n{}", out.units[0].text);
    }

    fn mir_with_helper(symbol: &str, nargs: usize) -> MirFunction {
        use skyward_mir::{Instr, MirBlock, Terminator, Value};
        let mut instrs: Vec<Instr> = (0..nargs).map(|i| Instr::Const(i as u64, 8)).collect();
        instrs.push(Instr::CallHelper { symbol: symbol.to_string(), args: (0..nargs as u32).map(Value).collect() });
        MirFunction { entry: BASE, blocks: vec![MirBlock { addr: BASE, instrs, terminator: Terminator::Ret }] }
    }

    #[test]
    fn unregistered_helper_fails_lift_prevalidation() {
        // A CallHelper naming a symbol absent from mir::HELPER_SIGS
        // must fail lift pre-validation, so run_module demotes the
        // function to fallback instead of panicking in emit_module.
        let mir = mir_with_helper("ffi_no_such_helper_xyz", 0);
        assert!(!helpers_valid(&mir));
    }

    #[test]
    fn mismatched_helper_arity_fails_lift_prevalidation() {
        // rt_udf sig: [CpuPtr, I64] -- CpuPtr is implicit (writer
        // supplied), so exactly 1 explicit MIR arg is correct.
        assert!(helpers_valid(&mir_with_helper("rt_udf", 1)));
        assert!(!helpers_valid(&mir_with_helper("rt_udf", 0)));
        assert!(!helpers_valid(&mir_with_helper("rt_udf", 2)));
        // ffi_fp_op_s is CpuPtr + 4 x I32: exactly 4 explicit args.
        assert!(helpers_valid(&mir_with_helper("ffi_fp_op_s", 4)));
        assert!(!helpers_valid(&mir_with_helper("ffi_fp_op_s", 3)));
        assert!(!helpers_valid(&mir_with_helper("ffi_fp_op_s", 5)));
    }

    #[test]
    fn registered_helper_still_lifts() {
        // Correct case end-to-end: fadd lowers to ffi_fp_op_s
        // (registered, arity 4 explicit) and must still lift.
        let (img, cfg) = one_fn_module(&[FADD, RET], "synth");
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(out.units.len(), 1, "registered helper must lift");
        assert!(out.fallback_addrs.is_empty());
        assert!(
            out.units[0].text.contains("@ffi_fp_op_s"),
            "unit must call the registered helper:\n{}",
            out.units[0].text
        );
    }

    #[test]
    fn svc_and_hints_lift() {
        // Phase-2 Task 9: svc lowers to rt_svc and lifts (the
        // System bucket now counts zero for svc; the classifier
        // itself is pinned by `sem_reject_kind_classifies_words`).
        let (img, cfg) = one_fn_module(&[SVC, RET], "synth");
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(out.units.len(), 1, "svc must lift via rt_svc");
        assert!(out.fallback_addrs.is_empty());
        assert!(out.units[0].text.contains("@rt_svc"), "unit must call rt_svc:\n{}", out.units[0].text);

        // A hint (nop) is System-family and lifts fine.
        let img = image(&[NOP, ADD_IMM, RET], "synth", "");
        let cfg = cfg_module("synth", vec![cfg_fn(BASE, &[BASE, BASE + 4, BASE + 8])]);
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(out.units.len(), 1, "nop+add+ret must lift");
        assert!(out.fallback_addrs.is_empty());
    }

    #[test]
    fn unresolved_br_lifts_via_dispatch() {
        // An unresolved br (no jump_tables entry) lifts: sem stores pc and
        // ends in Indirect, the writer emits musttail rt_dispatch (the old generator's
        // br_dispatch form), and no function falls back for it.
        let (img, cfg) = one_fn_module(&[BR_X0, RET], "synth");
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert!(out.fallback_addrs.is_empty());
        assert_eq!(out.units.len(), 1);
        assert_eq!(demote_count(&out, DemoteReason::IndirectBr), 0);
        let text = &out.units[0].text;
        assert!(text.contains("musttail"), "dispatch must tail-call:\n{text}");
        assert!(text.contains(""), "dispatch call:\n{text}");
    }

    #[test]
    fn trap_word_function_lifts_with_rt_udf() {
        // Family Other (a padding/trap word such as 0x0) is tier-1: sem lowers
        // it to Terminator::Trap (lifter rt_udf(c, pc), same as the generator), the
        // writer emits rt_udf, and the function lifts instead of falling back.
        let img = image(&[0, RET], "synth", "");
        let cfg = cfg_module("synth", vec![cfg_fn(BASE, &[BASE, BASE + 4])]);
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert!(out.fallback_addrs.is_empty());
        assert_eq!(out.units.len(), 1);
        assert!(out.units[0].text.contains(""), "trap word emits rt_udf:\n{}", out.units[0].text);
    }

    #[test]
    fn resolved_jump_table_br_lifts() {
        // br x0 with cfg.jump_tables resolving it to the case block:
        // lifts via Switch instead of demoting IndirectBr (Task 10).
        let img = image(&[BR_X0, RET], "synth", "");
        let mut blocks = BTreeMap::new();
        blocks.insert(BASE, vec![BASE]);
        blocks.insert(BASE + 4, vec![BASE + 4]);
        let mut f = CfgFunction {
            entry: BASE,
            end: BASE + 8,
            blocks,
            call_targets: BTreeSet::new(),
            branch_targets: BTreeSet::new(),
            jump_tables: BTreeMap::new(),
        };
        f.jump_tables.insert(BASE, BTreeSet::from([BASE + 4]));
        let cfg = cfg_module("synth", vec![f]);
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(demote_count(&out, DemoteReason::IndirectBr), 0);
        assert!(out.fallback_addrs.is_empty());
        assert_eq!(out.units.len(), 1);
        assert!(out.units[0].text.contains("switch i64"), "Switch emitted:\n{}", out.units[0].text);
    }

    #[test]
    fn cold_function_gets_o0_unit() {
        // A function in the cold set is grouped into its own O0 unit group (--cold, like --hot for O2).
        let (img, cfg) = one_fn_module(&[ADD_IMM, RET], "synth");
        let out =
            run_module_with_cold(&img, &cfg, &BTreeSet::new(), &BTreeSet::from([BASE]), &BTreeSet::new(), 1500, None);
        assert_eq!(out.units.len(), 1);
        assert_eq!(out.units[0].opt, OptLevel::O0);
    }

    #[test]
    fn main_table_and_build_id() {
        let mut img = image(&[ADD_IMM, RET], "main", "d824d4b1bbd45d03668380d6d041ba4ca00a64ff");
        img.name = "main".to_string();
        let cfg = cfg_module("main", vec![cfg_fn(BASE, &[BASE, BASE + 4])]);
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(out.tables.len(), 2);
        assert!(out.tables[0].contains("const uint64_t main_fn_addrs[]"));
        assert_eq!(
            out.tables[1], "D824D4B1BBD45D03668380D6D041BA4CA00A64FF\n",
            "main_build_id.txt content must match gen.py (versions.h entry)"
        );
    }

    #[test]
    fn main_all_fallback_without_patch_set() {
        // Patch-site rule: without a patch set (the `run_module`
        // default), a tier2-pass main function lands in fallback
        // while its identical sdk twin lifts. The retire of this
        // rule lives in `run_module_with_patches(Some(..))` (Task 6
        // gate wiring passes Some only for main).

        let (img, cfg) = one_fn_module(&[ADD_IMM, RET], "main");
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert!(out.units.is_empty(), "main without a patch set must stay all-fallback (run_module default)");
        assert_eq!(out.fallback_addrs, BTreeSet::from([BASE]));
        assert_eq!(out.tables.len(), 2, "tables still come from the union set");

        let (img, cfg) = one_fn_module(&[ADD_IMM, RET], "sdk");
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(out.units.len(), 1, "the sdk twin must lift");
        assert!(out.fallback_addrs.is_empty());
    }

    #[test]
    fn main_lifts_with_patch_set() {
        // Phase-2 Task 6 Step 1: with Some(set), main lifts via
        // patched lowering (FrameAvg site -> rt_frame_interval_avg).
        // The None default is pinned by
        // main_all_fallback_without_patch_set above.
        use skyward_sem::patch_table::PatchKind;
        use skyward_sem::patches::{PatchSet, ResolvedPatch};
        const FRAME_AVG: u32 = 0x1E21_1800; // fdiv s0, s0, s1
        let (img, cfg) = one_fn_module(&[FRAME_AVG, RET], "main");

        let mut applied = BTreeMap::new();
        applied.insert(BASE, ResolvedPatch { kind: PatchKind::FrameAvg, py_name: "_frame_avg" });
        let set = PatchSet { applied, skipped: Vec::new() };
        let out = run_module_with_patches(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500, Some(&set));
        assert_eq!(out.units.len(), 1, "main with a patch set must lift");
        assert!(out.fallback_addrs.is_empty());
        assert!(
            out.units[0].text.contains("@rt_frame_interval_avg"),
            "patched unit must call the patch helper:\n{}",
            out.units[0].text
        );
    }

    /// Synthetic 3-site patch version (sound-volume pair + battle
    /// bgm) at synthetic addrs, with words laid out from BASE:
    /// [0] load neighbor `ldr x8,[x0]` (0xF9401008), [1] add,
    /// [2] LOAD site (mutated to a csel w0,w1,w2,ne in img words),
    /// [3] BGM site word (0xB9422A60, unmutated), [4] ret,
    /// [6] apply neighbor (0x1E214800), [8] APPLY site (0xBD005100).
    /// Returns (words_for_img, version, load_addr, apply_addr, bgm_addr).
    fn sound_volume_synthetic() -> (Vec<u32>, skyward_sem::patch_table::PatchVersion, u64, u64, u64) {
        use skyward_sem::patch_table::{PatchKind, PatchSite, PatchVersion};
        const CSEL_W0_W1_W2_NE: u32 = 0x1A82_1020;
        let load = BASE + 8;
        let bgm = BASE + 12;
        let apply = BASE + 0x20;
        static SITES: &[PatchSite] = &[
            PatchSite { addr: BASE + 8, kind: PatchKind::SoundPlayerVolumeLoad, py_name: "_sound_player_volume_load" },
            PatchSite { addr: BASE + 12, kind: PatchKind::BattleBgmLevel, py_name: "_battle_bgm_level" },
            PatchSite {
                addr: BASE + 0x20,
                kind: PatchKind::SoundPlayerVolumeApply,
                py_name: "_sound_player_volume_apply",
            },
        ];
        static GROUPS: &[&[u64]] = &[&[BASE + 8, BASE + 0x20]];
        let version = PatchVersion {
            key: "synthetic",
            build_id: "",
            frame_timestep: 0,
            sites: SITES,
            hooks: &[],
            groups: GROUPS,
        };
        let mut words = vec![NOP; 0x24 / 4];
        words[0] = 0xF940_1008; // load neighbor check word (ldr x8, [x0])
        words[1] = ADD_IMM;
        words[2] = CSEL_W0_W1_W2_NE; // mutated load word (was 0xBD405101)
        words[3] = 0xB942_2A60; // battle bgm expected word
        words[4] = RET;
        words[6] = 0x1E21_4800; // apply neighbor check word
        words[8] = 0xBD00_5100; // apply expected word
        (words, version, load, apply, bgm)
    }

    #[test]
    fn modded_group_skip_lifts_original() {
        // Task 6 Step 1: sound-volume load word mutated (modded) ->
        // resolve skips the whole volume group; main lifts with the
        // original csel lowered unpatched and the unrelated
        // BattleBgmLevel patch applied.
        use skyward_sem::patches::resolve_patches;
        let (words, version, load, apply, bgm) = sound_volume_synthetic();
        let set = resolve_patches(&words, BASE, &version, true).unwrap();
        assert!(!set.applied.contains_key(&load), "mutated load must skip");
        assert!(!set.applied.contains_key(&apply), "group apply must skip");
        assert!(set.applied.contains_key(&bgm), "bgm must apply");

        let img = image(&words, "main", "");
        let cfg = cfg_module("main", vec![cfg_fn(BASE, &[BASE, BASE + 4, BASE + 8, BASE + 12, BASE + 16])]);
        let out = run_module_with_patches(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500, Some(&set));
        assert_eq!(out.units.len(), 1, "main must lift with the group skipped");
        assert!(out.fallback_addrs.is_empty());
        let text = &out.units[0].text;
        assert!(
            !text.contains("@rt_sound_player_gain") && !text.contains("@rt_sound_player_seen"),
            "skipped volume patches must be absent (original insns lowered):\n{text}"
        );
        assert!(text.contains("@rt_battle_music_level"), "unrelated bgm patch must be applied:\n{text}");
    }

    #[test]
    fn vanilla_mismatch_is_patch_error() {
        // Task 6 Step 1: vanilla resolve against the mutated load
        // word is a hard PatchError naming the site.
        use skyward_sem::patches::{resolve_patches, PatchError};
        let (words, version, load, _apply, _bgm) = sound_volume_synthetic();
        match resolve_patches(&words, BASE, &version, false) {
            Err(PatchError::VanillaMismatch { addr, py_name, expected, actual }) => {
                assert_eq!(addr, load);
                assert_eq!(py_name, "_sound_player_volume_load");
                assert!(expected.contains("0xbd405101"), "expected {expected}");
                assert!(actual.contains("0x1a821020"), "actual {actual}");
            }
            other => panic!("expected VanillaMismatch at load, got {other:?}"),
        }
    }

    #[test]
    fn sdk_with_patch_set_lowers_unpatched() {
        // Controller addition (Task 3 review Minor): patched
        // lowering is guarded to module main only. An sdk module
        // handed Some(set) still lowers unpatched -- main patches
        // must never apply to sdk on address overlap.
        use skyward_sem::patch_table::PatchKind;
        use skyward_sem::patches::{PatchSet, ResolvedPatch};
        const FRAME_AVG: u32 = 0x1E21_1800; // fdiv s0, s0, s1
        let (img, cfg) = one_fn_module(&[FRAME_AVG, RET], "sdk");
        let mut applied = BTreeMap::new();
        applied.insert(BASE, ResolvedPatch { kind: PatchKind::FrameAvg, py_name: "_frame_avg" });
        let set = PatchSet { applied, skipped: Vec::new() };
        let out = run_module_with_patches(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500, Some(&set));
        assert_eq!(out.units.len(), 1, "sdk twin must lift (unpatched)");
        assert!(out.fallback_addrs.is_empty());
        assert!(
            !out.units[0].text.contains("@rt_frame_interval_avg"),
            "sdk must NOT get main patch substitution:\n{}",
            out.units[0].text
        );
        assert!(
            out.units[0].text.contains("@ffi_fp_op_s"),
            "sdk fdiv must lower via the ordinary FP shim:\n{}",
            out.units[0].text
        );
    }

    #[test]
    fn units_chunk_by_opt_level() {
        // 3 covered functions, chunk=2, middle one hot: hot O2 unit first,
        // then the cold functions grouped into one O1 unit.
        let words = [ADD_IMM, RET, NOP, NOP, ADD_IMM, RET, NOP, NOP, ADD_IMM, RET, NOP, NOP];
        let img = image(&words, "synth", "");
        let fns: Vec<CfgFunction> = (0..3)
            .map(|i| {
                let e = BASE + 0x10 * i as u64;
                cfg_fn(e, &[e, e + 4])
            })
            .collect();
        let cfg = cfg_module("synth", fns);
        let out = run_module(&img, &cfg, &BTreeSet::from([BASE + 0x10]), &BTreeSet::new(), 2);
        assert!(out.fallback_addrs.is_empty());
        assert_eq!(out.units.len(), 2);
        assert_eq!(out.units[0].opt, OptLevel::O2);
        assert_eq!(out.units[0].functions, BTreeSet::from([BASE + 0x10]));
        assert_eq!(out.units[0].file_name, "lifted_synth_000.ll");
        assert_eq!(out.units[1].opt, OptLevel::O1);
        assert_eq!(out.units[1].functions, BTreeSet::from([BASE, BASE + 0x20]));
        assert_eq!(out.units[1].file_name, "lifted_synth_001.ll");
    }

    #[test]
    fn addr_map_rows_sorted_and_complete() {
        // Three synthetic functions: fn0 covered (ll), fn1 unknown
        // MRS (3,3,13,0,6) -> sem rejects -> fallback (c, chunk file
        // supplied by the caller), fn2 covered (ll). (svc lifted
        // since Phase-2 Task 9, so the fallback row is pinned with
        // an unknown System key instead.) Rows must cover every cfg
        // function exactly once, sorted by guest_lo, with the kind
        // column following the final lifted/fallback partition.
        let mut words = vec![NOP; 12];
        words[0] = ADD_IMM;
        words[1] = RET;
        words[4] = 0xD53B_D0C0;
        words[5] = RET;
        words[8] = ADD_IMM;
        words[9] = RET;
        let img = image(&words, "synth", "");
        let fns: Vec<CfgFunction> = (0..3)
            .map(|i| {
                let e = BASE + 0x10 * i as u64;
                cfg_fn(e, &[e, e + 4])
            })
            .collect();
        let cfg = cfg_module("synth", fns);
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert_eq!(out.fallback_addrs, BTreeSet::from([BASE + 0x10]));

        let rows = addr_map_rows(&cfg, &out);
        assert_eq!(
            rows,
            vec![
                "synth\t0x700000000000\t0x700000000008\tf_700000000000\tlifted_synth_000.ll\tll\tlifted_synth_000.ll\n",
                "synth\t0x700000000010\t0x700000000018\tf_700000000010\t\tc\t\n",
                "synth\t0x700000000020\t0x700000000028\tf_700000000020\tlifted_synth_000.ll\tll\tlifted_synth_000.ll\n",
            ]
        );
        // Exactly-once coverage + sorted, parsed back from the rows.
        let los: Vec<u64> = rows
            .iter()
            .map(|r| {
                let lo = r.split('\t').nth(1).unwrap();
                u64::from_str_radix(lo.strip_prefix("0x").unwrap(), 16).unwrap()
            })
            .collect();
        assert_eq!(
            los,
            vec![BASE, BASE + 0x10, BASE + 0x20],
            "rows sorted by guest_lo, every cfg function exactly once"
        );

        assert_eq!(ADDR_MAP_HEADER, "# skyward-addr-map v1");
        assert_eq!(addr_map_base_line("synth", BASE), "# base\tsynth\t0x700000000000\n");
    }

    fn demote_count(out: &LiftOutcome, reason: DemoteReason) -> usize {
        out.demotions.0.get(&reason).copied().unwrap_or(0)
    }

    fn demote_total(out: &LiftOutcome) -> usize {
        out.demotions.0.values().sum()
    }

    #[test]
    fn sem_reject_kind_classifies_words() {
        use skyward_a64::Unsupported;
        // Plain cfg: one block at BASE; branch_targets empty (the
        // exclusive/System/Other classifications need no pc).
        let cfg = cfg_fn(BASE, &[BASE, BASE + 4]);
        assert_eq!(sem_reject_kind(&cfg, &Unsupported(LDXR)), SemRejectKind::Exclusive);
        assert_eq!(sem_reject_kind(&cfg, &Unsupported(SVC)), SemRejectKind::System);
        assert_eq!(sem_reject_kind(&cfg, &Unsupported(0xFFFF_FFFF)), SemRejectKind::Other);
        assert_eq!(sem_reject_kind(&cfg, &Unsupported(0)), SemRejectKind::Other);

        // b.eq .+0x40 with the target block absent: taken side external.
        let ext_entry = BASE;
        let mut blocks = BTreeMap::new();
        blocks.insert(ext_entry, vec![ext_entry]);
        blocks.insert(ext_entry + 4, vec![ext_entry + 4]);
        let ext_cfg = CfgFunction {
            entry: ext_entry,
            end: ext_entry + 8,
            blocks,
            call_targets: BTreeSet::new(),
            branch_targets: BTreeSet::from([ext_entry + 0x40]),
            jump_tables: Default::default(),
        };
        assert_eq!(sem_reject_kind(&ext_cfg, &Unsupported(BCOND_EXT_EQ)), SemRejectKind::ConditionalExternal);

        // Same word, but target and fallthrough are both block heads
        // (as `cfg::discover` would lay out): not external.
        let mut blocks = BTreeMap::new();
        blocks.insert(ext_entry, vec![ext_entry]);
        blocks.insert(ext_entry + 4, vec![ext_entry + 4]);
        blocks.insert(ext_entry + 0x40, vec![ext_entry + 0x40]);
        let int_cfg = CfgFunction {
            entry: ext_entry,
            end: ext_entry + 0x44,
            blocks,
            call_targets: BTreeSet::new(),
            branch_targets: BTreeSet::from([ext_entry + 0x40]),
            jump_tables: Default::default(),
        };
        assert_eq!(sem_reject_kind(&int_cfg, &Unsupported(BCOND_EXT_EQ)), SemRejectKind::Other);
    }

    #[test]
    fn demotion_census_counts_each_reason() {
        // One synthetic function per reachable demote reason in a
        // single synth module (slots are 0x20 = 8 words apart):
        //   0 and 1 lift, 2 force-fallback, 3 unresolved br
        //   (lifts via dispatch since 2026-12-17),
        //   4 plain ldxr (lifts since Phase-2 Task 8 via excl_ldx64;
        //   Exclusive counts zero now -- pair/CAS is pinned by
        //   exclusive_pair_lifts_via_excl_helpers), 5 svc (lifts since
        //   Phase-2 Task 9 via rt_svc; System counts zero now),
        //   6 b.cond-to-external (lifts since Phase-2 Task 7: the
        //   external side dispatches; ConditionalExternal counts
        //   zero now),
        //   7 decode-bad move-wide (Other), 8 bl whose internal
        //   fallthrough is not a block (verify rejects).
        // HelperInvalid has no word trigger today (sem only emits
        // registered helpers; see the helpers_valid unit tests), so
        // it must count zero here.
        let e = |i: u64| BASE + 0x20 * i;
        let mut words = vec![NOP; 9 * 8];
        let put = |words: &mut Vec<u32>, slot: u64, off: usize, w: u32| {
            words[(slot * 8) as usize + off] = w;
        };
        put(&mut words, 0, 0, ADD_IMM);
        put(&mut words, 0, 1, RET);
        put(&mut words, 1, 0, ADD_IMM);
        put(&mut words, 1, 1, RET);
        put(&mut words, 2, 0, BR_X0);
        put(&mut words, 2, 1, RET);
        put(&mut words, 3, 0, BR_X0);
        put(&mut words, 3, 1, RET);
        put(&mut words, 4, 0, LDXR);
        put(&mut words, 4, 1, RET);
        put(&mut words, 5, 0, SVC);
        put(&mut words, 5, 1, RET);
        put(&mut words, 6, 0, BCOND_EXT_EQ);
        put(&mut words, 6, 1, RET);
        put(&mut words, 7, 0, MOVWIDE_BAD_OPC);
        put(&mut words, 7, 1, RET);
        put(&mut words, 8, 0, BL_PLUS10);
        put(&mut words, 8, 4, RET);
        let img = image(&words, "synth", "");

        let mut fns: Vec<CfgFunction> = (0..6).map(|i| cfg_fn(e(i), &[e(i), e(i) + 4])).collect();
        fns.push(cfg_fn(e(7), &[e(7), e(7) + 4]));
        // Slot 6: b.cond block, fallthrough block; target +0x40 absent
        // (external taken — lifts via dispatch since Task 7).
        let mut blocks6 = BTreeMap::new();
        blocks6.insert(e(6), vec![e(6)]);
        blocks6.insert(e(6) + 4, vec![e(6) + 4]);
        fns.push(CfgFunction {
            entry: e(6),
            end: e(6) + 8,
            blocks: blocks6,
            call_targets: BTreeSet::new(),
            branch_targets: BTreeSet::from([e(6) + 0x40]),
            jump_tables: Default::default(),
        });
        // Slot 8: bl block + a block at entry+0x10, so bl's pc+4
        // fallthrough is internal but names no block (verify rejects).
        let mut blocks8 = BTreeMap::new();
        blocks8.insert(e(8), vec![e(8)]);
        blocks8.insert(e(8) + 0x10, vec![e(8) + 0x10]);
        fns.push(CfgFunction {
            entry: e(8),
            end: e(8) + 0x14,
            blocks: blocks8,
            call_targets: BTreeSet::from([e(8) + 0x10]),
            branch_targets: BTreeSet::new(),
            jump_tables: Default::default(),
        });
        let cfg = cfg_module("synth", fns);

        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::from([e(2)]), 1500);

        let lifted: usize = out.units.iter().map(|u| u.functions.len()).sum();
        assert_eq!(lifted, 6, "slots 0, 1, 3 (unresolved br via dispatch), 4 (exclusive), 5 (svc) and 6 lift");
        assert_eq!(out.units[0].functions, BTreeSet::from([e(0), e(1), e(3), e(4), e(5), e(6)]));
        assert_eq!(demote_count(&out, DemoteReason::MainAllFallback), 0);
        assert_eq!(demote_count(&out, DemoteReason::ForceFallback), 1);
        assert_eq!(demote_count(&out, DemoteReason::IndirectBr), 0);
        // Task 8: plain ldxr lifts via excl_ldx64, so the Exclusive
        // bucket counts zero here (the classifier itself is pinned
        // by `sem_reject_kind_classifies_words`, and pair/CAS
        // lifting by `exclusive_pair_lifts_via_excl_helpers`).
        assert_eq!(demote_count(&out, DemoteReason::SemReject(SemRejectKind::Exclusive)), 0);
        // Task 9: svc lifts via rt_svc, so the System bucket counts
        // zero here (the classifier itself is pinned by
        // `sem_reject_kind_classifies_words`).
        assert_eq!(demote_count(&out, DemoteReason::SemReject(SemRejectKind::System)), 0);
        // Task 7: sem no longer rejects external cond targets, so
        // the ConditionalExternal bucket counts zero (the classifier
        // itself is pinned by `sem_reject_kind_classifies_words`).
        assert_eq!(demote_count(&out, DemoteReason::SemReject(SemRejectKind::ConditionalExternal)), 0);
        assert_eq!(demote_count(&out, DemoteReason::SemReject(SemRejectKind::Other)), 1);
        assert_eq!(demote_count(&out, DemoteReason::VerifyReject), 1);
        assert_eq!(demote_count(&out, DemoteReason::HelperInvalid), 0);

        // Invariant: lifted + demotions == cfg total, and the demoted
        // count partitions fallback_addrs exactly.
        assert_eq!(lifted + demote_total(&out), cfg.functions.len());
        assert_eq!(demote_total(&out), out.fallback_addrs.len());
        assert_eq!(out.fallback_addrs, BTreeSet::from([e(2), e(7), e(8)]));
    }

    #[test]
    fn demotion_census_main_all_fallback() {
        // Main module without a patch set: every function demotes as
        // MainAllFallback (first-reason-wins).
        let mut words = vec![NOP; 16];
        words[0] = ADD_IMM;
        words[1] = RET;
        words[8] = ADD_IMM;
        words[9] = RET;
        let img = image(&words, "main", "");
        let cfg =
            cfg_module("main", vec![cfg_fn(BASE, &[BASE, BASE + 4]), cfg_fn(BASE + 0x20, &[BASE + 0x20, BASE + 0x24])]);
        let out = run_module(&img, &cfg, &BTreeSet::new(), &BTreeSet::new(), 1500);
        assert!(out.units.is_empty());
        assert_eq!(demote_count(&out, DemoteReason::MainAllFallback), 2);
        assert_eq!(demote_total(&out), 2);
        let lifted: usize = out.units.iter().map(|u| u.functions.len()).sum();
        assert_eq!(lifted + demote_total(&out), cfg.functions.len());
        assert_eq!(demote_total(&out), out.fallback_addrs.len());
        assert_eq!(out.fallback_addrs, BTreeSet::from([BASE, BASE + 0x20]));
        assert_eq!(out.tables.len(), 2);
    }

    #[test]
    fn eh_frame_starts_parsed() {
        // MOD0 at 0x80, eh_frame_hdr at 0x100: ver=1, ptr=sdata4/pcrel,
        // count=udata4, table=sdata4/pcrel; two starts {0x0, 0x20}.
        let mut img = image(&[NOP; 0x80], "synth", "");
        let put32 = |img: &mut NsoImage, off: usize, v: u32| {
            img.image[off..off + 4].copy_from_slice(&v.to_le_bytes());
        };
        put32(&mut img, 4, 0x80);
        img.image[0x80..0x84].copy_from_slice(b"MOD0");
        // rel(3): eh_start = MOD0 + i32 at MOD0+16 -> 0x100.
        put32(&mut img, 0x84, 0x180); // dynamic rel (unused here)
        put32(&mut img, 0x90, 0x100 - 0x80);
        img.image[0x100] = 1; // version (analyze.py does not check it)
        img.image[0x101] = 0x1B; // ptr_enc: sdata4, pcrel
        img.image[0x102] = 0x03; // cnt_enc: udata4, absolute
        img.image[0x103] = 0x1B; // tbl_enc: sdata4, pcrel
        put32(&mut img, 0x104, 0); // initial location (discarded)
        put32(&mut img, 0x108, 2); // count
        put32(&mut img, 0x10C, (0i32 - 0x10C).cast_unsigned()); // loc0 -> 0x0
        put32(&mut img, 0x110, 0); // pcref (discarded)
        put32(&mut img, 0x114, (0x20i32 - 0x114).cast_unsigned()); // loc1 -> 0x20
        put32(&mut img, 0x118, 0);
        assert_eq!(eh_frame_starts(&img), vec![0x0, 0x20]);

        // No MOD0 pointer (word at 4 is a NOP here) -> no starts.
        let bare = image(&[NOP; 4], "synth", "");
        assert!(eh_frame_starts(&bare).is_empty());
    }
}
