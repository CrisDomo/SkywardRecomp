//! `skywardgen` binary: the game-code generator (same command shape as
//! the retired `tools/gen.py`, now the only generator).
//!
//! Generation argv:
//!   skywardgen [generate|generation|gen] <name> <nso> <base> <outdir>
//!     [--chunk N] [--hot F] [--cold F] [--opt-big F] [--fn-hash-map F]
//!     [--limit N] [--modded-main] [--simd asm|c]
//! Every discovered function is a lift candidate: functions the Rust
//! lifter cannot lower stay in the fallback set and fail generation
//! naming them (data starts get trapping stubs instead). There is no C
//! fallback generator and no Python helper.
//! `--hle`, `--chunk-bytes`, `--big-fn`, `--noopt-fn` and `--hot-max-bytes`
//! are accepted and ignored (legacy command lines).
//! `--simd` is accepted and ignored with a warning (M3: FP/SIMD
//! helpers are unconditional). For module `main` the driver resolves
//! the MIR patch set by build ID (word-verified with gen.py/`resolve()`
//! semantics; vanilla mismatch or unknown version stops generation) and
//! lifts via patched lowering; `--modded-main` selects group-skip
//! resolution.
//!
//! Progress lines keep gen.py's `: progress a/b files n` shape with an
//! additive trailing `ll m`: `files` is the cold `.c` chunk count (0 —
//! no C chunks are emitted any more), `ll` is the `.ll` unit count the
//! build queues separately.
//!
//! Stale outputs (mirroring gen.py's chunk cleanup): after writing
//! units, `lifted_<module>_NNN.ll` files with seq ≥ the current unit
//! count are deleted, and stale `<name>_NNN.c` / `<name>_hot_NNN.c`
//! chunks from older builds are removed. Deletions are scoped strictly
//! to this module's prefixes in the given outdir.
//!
//! Addr-map (spec §11): generation ends by merging this module's
//! `skyward-lift` rows into `<outdir>/addr-map.tsv` (replacing any
//! rows/bases for this module, keeping other modules'), sorted by
//! (module, guest_lo). The map is player-local build state and ships
//! nowhere.
//!
//! `toolchain ensure` subcommand (spec §7.3, C2 — provisioning owned
//! here, build ownership stays with `gamebuild.c`):
//!   skywardgen toolchain ensure --target <triple> [--manifest F] [--cache DIR]
//! prints the clang path (`<toolchain-dir>/bin/clang[.exe]`) as the
//! only stdout line, why-lines on stderr, exit
//! ≠ 0 on failure, so `gamebuild.c` can parse it (Task 10). The
//! manifest defaults to `SKYWARDGEN_TOOLS_LOCK`, then
//! `builder/tools.lock` relative to the executable, then
//! `./builder/tools.lock`, then `./tools.lock`. The cache defaults to
//! `--cache`, then `$LARECOMP_TOOLCHAIN_DIR` (gamebuild.c points it at
//! `<data>/toolchains/`, M5), then `./toolchains` (dev default).
//! `$LARECOMP_LL` (dev override, C5/M2: a clang binary or a toolchain
//! dir) bypasses manifest and download entirely, with a stderr warning.
//!
//! `sym` subcommand (spec §11, replaces `tools/sym.py`):
//!   skywardgen sym <addr>... [--dis N] [--map <file>]
//! prints `<addr>: <module>+<off>  <name>+<delta>` per address
//! (`<addr>: ?` when no map row contains it), bisecting over the map
//! rows — bases/ranges come from the map (its `# base` lines, else
//! each module's first row), never hardcoded (spec D5). Names come
//! from the module's NSO symtab when an extracted NSO is found by
//! convention (`<map-dir>/../extracted/exefs/<module>`, its parent
//! variant, or the same paths relative to the cwd — `sym.py`'s
//! convention), demangled via `c++filt` when available (raw name
//! otherwise); without an NSO the map's `f_<addr>` symbol is the name.
//! `--dis N` disassembles N words from the NSO image via the Rust
//! `a64` decoder (no capstone), annotating `b`/`bl` targets.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Command as ProcCommand;

use skyward_image::NsoImage;
use skyward_lift::{Decoded, DemoteReason, InsnKind, SemRejectKind};

const USAGE: &str = "\
usage: skywardgen <name> <nso> <base> <outdir> [options]\n\
       skywardgen generate <name> <nso> <base> <outdir> [options]\n\
options:\n\
  --chunk N          functions per .ll unit (default 1500)\n\
  --hot F            profile list: listed functions get O2 .ll units\n\
  --cold F           profile list: listed functions get O0 .ll units\n\
  --opt-big F        profile list: listed functions are optimised even above the big-function (optnone) size\n\
                     (default: the built-in list, src/opt_big_default.txt; an empty file turns it off)\n\
  --fn-hash-map F    write <addr>\\t<fn words hash> for every cfg function\n\
  --limit N          generate only the first N functions\n\
  --modded-main      main is a mod's patched copy (patch resolve mode)\n\
  --simd asm|c       accepted and ignored (warning)\n\
  --hle F, --chunk-bytes N, --big-fn N, --noopt-fn N, --hot-max-bytes N\n\
                     accepted and ignored (legacy generator flags)\n\
toolchain subcommand:\n\
  skywardgen toolchain ensure --target <triple> [--manifest F] [--cache DIR]\n\
                     provision the pinned toolchain for <triple>; prints\n\
                     the clang path (bin/clang[.exe]) on stdout\n\
sym subcommand:\n\
  skywardgen sym <addr>... [--dis N] [--map F]\n\
                     symbolize guest addresses from addr-map.tsv\n\
                     (default map: ./addr-map.tsv)\n";

const SYM_USAGE: &str = "\
usage: skywardgen sym <addr>... [--dis N] [--map <file>]\n\
  <addr>...   guest addresses, hex (0x prefix optional)\n\
  --dis N     also disassemble N instructions at each address (needs the NSO)\n\
  --map F     addr-map.tsv to read (default: ./addr-map.tsv)";

#[derive(Debug, Default)]
struct GenArgs {
    name: String,
    nso: PathBuf,
    base: u64,
    outdir: PathBuf,
    chunk: Option<usize>,
    hot: Option<PathBuf>,
    cold: Option<PathBuf>,
    opt_big: Option<PathBuf>,
    fn_hash_map: Option<PathBuf>,
    limit: usize,
    modded_main: bool,
    simd: Option<String>,
}

fn parse_u64_arg(s: &str) -> Result<u64, String> {
    // Mirrors gen.py's int(s, 0): 0x-prefixed is hex, otherwise decimal.
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).map_err(|_| format!("bad number {s:?}"))
    } else {
        s.parse::<u64>().map_err(|_| format!("bad number {s:?}"))
    }
}

fn bad_value<'a>(args: &'a [String], i: &mut usize, flag: &str) -> Result<&'a str, String> {
    *i += 1;
    args.get(*i).map(|s| s.as_str()).ok_or_else(|| format!("{flag} needs a value\n{USAGE}"))
}

fn parse_generation_args(argv: &[String]) -> Result<GenArgs, String> {
    let mut args = GenArgs::default();
    let mut positionals: Vec<String> = Vec::new();
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        match tok {
            // Legacy generator flags: consume the value, no effect in the Rust lifter.
            "--hle" | "--chunk-bytes" | "--big-fn" | "--noopt-fn" | "--hot-max-bytes" => {
                let _ = bad_value(argv, &mut i, tok)?;
            }
            "--chunk" => {
                args.chunk = Some(
                    bad_value(argv, &mut i, tok)?
                        .parse::<usize>()
                        .map_err(|_| format!("bad --chunk value {:?}", argv[i]))?,
                )
            }
            "--hot" => args.hot = Some(PathBuf::from(bad_value(argv, &mut i, tok)?)),
            "--cold" => args.cold = Some(PathBuf::from(bad_value(argv, &mut i, tok)?)),
            "--opt-big" => args.opt_big = Some(PathBuf::from(bad_value(argv, &mut i, tok)?)),
            "--fn-hash-map" => args.fn_hash_map = Some(PathBuf::from(bad_value(argv, &mut i, tok)?)),
            "--limit" => {
                args.limit = bad_value(argv, &mut i, tok)?
                    .parse::<usize>()
                    .map_err(|_| format!("bad --limit value {:?}", argv[i]))?;
            }
            "--modded-main" => args.modded_main = true,
            "--simd" => {
                let v = bad_value(argv, &mut i, tok)?;
                if !matches!(v, "asm" | "c") {
                    return Err(format!("--simd expects asm|c, got {v:?}"));
                }
                args.simd = Some(v.to_string());
            }
            "--help" | "-h" => return Err(USAGE.to_string()),
            _ if tok.starts_with("--") => {
                return Err(format!("unknown option {tok:?}\n{USAGE}"));
            }
            _ => positionals.push(tok.to_string()),
        }
        i += 1;
    }
    if positionals.len() != 4 {
        return Err(format!("expected <name> <nso> <base> <outdir>, got {} positional(s)\n{USAGE}", positionals.len()));
    }
    args.name = positionals[0].clone();
    args.nso = PathBuf::from(positionals[1].clone());
    args.base = parse_u64_arg(&positionals[2])?;
    args.outdir = PathBuf::from(positionals[3].clone());
    Ok(args)
}

/// A hot/cold profile: address lines (`0x<guest address> <samples>`, the perf_sweep hot list) and/or
/// version-independent `code <hash>` lines (the FNV-1a 64 of the function's words, see `--fn-hash-map`).
#[derive(Default, Clone)]
struct Profile {
    addrs: BTreeSet<u64>,
    hashes: BTreeSet<u64>,
}

/// The default `--opt-big` list (see the file's header).
const OPT_BIG_DEFAULT: &str = include_str!("opt_big_default.txt");

fn parse_profile_file(path: Option<&Path>) -> Profile {
    let Some(path) = path else { return Profile::default() };
    let Ok(text) = std::fs::read_to_string(path) else {
        return Profile::default();
    };
    parse_profile_text(&text)
}

fn parse_profile_text(text: &str) -> Profile {
    let mut p = Profile::default();
    for line in text.lines() {
        let toks: Vec<&str> = line.split_whitespace().collect();
        let Some(first) = toks.first().copied() else { continue };
        if (first == "code" || first == "hash") && toks.len() >= 2 {
            let h = toks[1].strip_prefix("0x").or_else(|| toks[1].strip_prefix("0X")).unwrap_or(toks[1]);
            if let Ok(v) = u64::from_str_radix(h, 16) {
                p.hashes.insert(v);
            }
        } else {
            // `0x<addr> [count]` (the perf hot list) or `<addr> <count>` without the prefix (runtime/fnprof.c).
            let bare = !first.starts_with("0x") && !first.starts_with("0X");
            if !bare || toks.len() >= 2 {
                let hex = first.strip_prefix("0x").or_else(|| first.strip_prefix("0X")).unwrap_or(first);
                if let Ok(addr) = u64::from_str_radix(hex, 16) {
                    p.addrs.insert(addr);
                }
            }
        }
    }
    p
}

/// FNV-1a 64 over the function's words [entry, end): the stable code hash a profile's `code <hash>` line matches.
fn fn_words_hash(img: &NsoImage, entry: u64, end: u64) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64;
    let mut a = entry;
    while a < end {
        for b in img.word(a).to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x100_0000_01b3);
        }
        a += 4;
    }
    h
}

fn resolve_profile(img: &NsoImage, cfg: &skyward_cfg::CfgModule, p: &Profile) -> BTreeSet<u64> {
    let mut out = p.addrs.clone();
    if !p.hashes.is_empty() {
        for (&entry, f) in &cfg.functions {
            if p.hashes.contains(&fn_words_hash(img, entry, f.end)) {
                out.insert(entry);
            }
        }
    }
    out
}

fn write_if_changed(path: &Path, text: &str) -> Result<(), String> {
    if let Ok(existing) = std::fs::read_to_string(path) {
        if existing == text {
            return Ok(());
        }
    }
    std::fs::write(path, text).map_err(|e| format!("writing {}: {e}", path.display()))
}

/// gen.py chunk shape for this module: `<name>_NNN.c` or
/// `<name>_hot_NNN.c` (exactly three digits, as in gen.py's cleanup).
fn is_chunk_file(fname: &str, name: &str) -> bool {
    let Some(rest) = fname.strip_prefix(name).and_then(|r| r.strip_suffix(".c")).and_then(|r| r.strip_prefix('_'))
    else {
        return false;
    };
    let digits = rest.strip_prefix("hot_").unwrap_or(rest);
    digits.len() == 3 && digits.bytes().all(|b| b.is_ascii_digit())
}

fn count_chunk_files(outdir: &Path, name: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(outdir) else {
        return 0;
    };
    entries.filter_map(|e| e.ok()).filter(|e| is_chunk_file(&e.file_name().to_string_lossy(), name)).count()
}

/// Cold (non-hot) chunk files only, mirroring gen.py's progress `files`
/// count: gamebuild queues exactly `<name>_NNN.c` compiles from it, so
/// hot chunks must not inflate it (Task 10 progress contract below).
fn count_cold_chunk_files(outdir: &Path, name: &str) -> usize {
    let Ok(entries) = std::fs::read_dir(outdir) else {
        return 0;
    };
    entries
        .filter_map(|e| e.ok())
        .filter(|e| {
            let fname = e.file_name().to_string_lossy().into_owned();
            is_chunk_file(&fname, name) && !fname.contains("_hot_")
        })
        .count()
}

/// Seq of a `lifted_<module>_NNN.ll` unit file, if `fname` is one for
/// this module.
fn ll_unit_seq(fname: &str, module: &str) -> Option<u32> {
    let rest = fname.strip_prefix(&format!("lifted_{module}_"))?.strip_suffix(".ll")?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse().ok()
}

/// Mirror gen.py's stale-chunk cleanup for `.ll` units: delete this
/// module's `lifted_<module>_NNN.ll` files with seq ≥ `unit_count`
/// (a reused outdir with a shrunken covered set must not keep stale
/// units defining the same `f_<addr>` symbols).
fn remove_stale_units(outdir: &Path, module: &str, unit_count: usize) -> Result<(), String> {
    let entries = std::fs::read_dir(outdir).map_err(|e| format!("reading {}: {e}", outdir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("reading {}: {e}", outdir.display()))?;
        let fname = entry.file_name().to_string_lossy().into_owned();
        if let Some(seq) = ll_unit_seq(&fname, module) {
            if (seq as usize) >= unit_count {
                std::fs::remove_file(entry.path())
                    .map_err(|e| format!("removing stale {}: {e}", entry.path().display()))?;
            }
        }
    }
    Ok(())
}

/// Delete this module's stale C chunks from older builds (no C chunks
/// are emitted any more; left-over chunks would redefine the .ll symbols).
fn remove_stale_chunks(outdir: &Path, name: &str) -> Result<(), String> {
    let entries = std::fs::read_dir(outdir).map_err(|e| format!("reading {}: {e}", outdir.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("reading {}: {e}", outdir.display()))?;
        if is_chunk_file(&entry.file_name().to_string_lossy(), name) {
            std::fs::remove_file(entry.path())
                .map_err(|e| format!("removing stale {}: {e}", entry.path().display()))?;
        }
    }
    Ok(())
}

/// Merge one module's fresh addr-map rows into `<outdir>/addr-map.tsv`:
/// rows and the `# base` line for `module` are replaced, other
/// modules' entries kept, everything re-sorted by (module, guest_lo).
/// An unparseable existing map is warned about and replaced with just
/// this module (it is a debug artifact; generation must not fail on it).
fn update_addr_map(outdir: &Path, module: &str, base: u64, row_texts: &[String]) -> Result<(), String> {
    let path = outdir.join("addr-map.tsv");
    let (mut bases, mut rows): (BTreeMap<String, u64>, Vec<AddrMapRow>) = match std::fs::read_to_string(&path) {
        Ok(text) => match parse_addr_map(&text) {
            Ok(existing) => (existing.bases, existing.rows),
            Err(e) => {
                eprintln!("skywardgen: warning: ignoring existing {} ({e})", path.display());
                (BTreeMap::new(), Vec::new())
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => (BTreeMap::new(), Vec::new()),
        Err(e) => return Err(format!("reading {}: {e}", path.display())),
    };
    let mut fresh_text = String::from(skyward_lift::ADDR_MAP_HEADER);
    fresh_text.push('\n');
    fresh_text.push_str(&skyward_lift::addr_map_base_line(module, base));
    for row in row_texts {
        fresh_text.push_str(row);
    }
    let fresh = parse_addr_map(&fresh_text).map_err(|e| format!("internal addr-map rows for {module}: {e}"))?;
    bases.insert(module.to_string(), base);
    rows.retain(|r| r.module != module);
    rows.extend(fresh.rows);
    write_if_changed(&path, &render_addr_map(&bases, &rows))
}

/// Normalize an NSO build ID to the 40-char uppercase form the
/// generated patch table keys on, mirroring
/// `tools/game_addresses.py` `version_for_build_id`: uppercase,
/// zero-pad right to the 32-byte header field, and require every
/// bit past the 20-byte ID to be zero. `None` = malformed shape
/// (caller surfaces it as `PatchError::UnknownVersion`).
fn build_id40(build_id: &str) -> Option<String> {
    let mut padded = build_id.to_ascii_uppercase();
    while padded.len() < 64 {
        padded.push('0');
    }
    if padded[40..].bytes().all(|b| b == b'0') {
        Some(padded[..40].to_string())
    } else {
        None
    }
}

/// Resolve module main's MIR patch set against `img`'s text words:
/// version by (normalized) build ID, then word-verified
/// `resolve_patches` with gen.py's vanilla/modded split. Unknown
/// version and vanilla mismatch are hard errors (generation stops,
/// exactly gen.py's unknown-build-ID / assert-stops).
fn main_patch_set(
    img: &NsoImage,
    modded_main: bool,
) -> Result<skyward_sem::patches::PatchSet, skyward_sem::patches::PatchError> {
    use skyward_sem::patches::{resolve_patches, version_for_build_id, PatchError};
    let version = build_id40(&img.build_id)
        .and_then(|b| version_for_build_id(&b))
        .ok_or_else(|| PatchError::UnknownVersion { build_id: img.build_id.clone() })?;
    let (lo, words) = skyward_lift::text_words(img);
    resolve_patches(&words, lo, version, modded_main)
}

fn run_generation(args: GenArgs) -> Result<(), String> {
    if args.simd.is_some() {
        eprintln!("{}: warning: --simd ignored in Rust generation (FP/SIMD helpers are unconditional)", args.name);
    }

    let img = NsoImage::load(&args.nso, &args.name, args.base).map_err(|e| format!("{}: {e}", args.nso.display()))?;
    let eh_starts = skyward_lift::eh_frame_starts(&img);
    let mut cfg = skyward_cfg::discover(&img, &eh_starts);
    // --limit truncates the union set here.
    if args.limit > 0 && args.limit < cfg.functions.len() {
        let keep: BTreeSet<u64> = cfg.functions.keys().take(args.limit).copied().collect();
        cfg.functions.retain(|addr, _| keep.contains(addr));
    }
    let total = cfg.functions.len();

    if let Some(path) = &args.fn_hash_map {
        let mut text = String::new();
        for (&entry, f) in &cfg.functions {
            text.push_str(&format!("0x{entry:x}\t{:016x}\n", fn_words_hash(&img, entry, f.end)));
        }
        write_if_changed(path, &text)?;
    }
    {
        // the built-in list unless --opt-big names another (an empty file turns it off)
        let profile = match args.opt_big.as_deref() {
            Some(path) => parse_profile_file(Some(path)),
            None => parse_profile_text(OPT_BIG_DEFAULT),
        };
        let set = resolve_profile(&img, &cfg, &profile);
        eprintln!("[skywardgen] opt-big: {} functions", set.len());
        skyward_lift::set_opt_big(set);
    }
    let hot = resolve_profile(&img, &cfg, &parse_profile_file(args.hot.as_deref()));
    let cold = resolve_profile(&img, &cfg, &parse_profile_file(args.cold.as_deref()));
    let force_fallback: BTreeSet<u64> = BTreeSet::new();
    // Main patch wiring (Task 6, patch-parity gate passed): resolve
    // the set by build ID before any lifting/table emission.
    // Vanilla mismatch / unknown version stop generation here
    // (no .ll units or tables for this run), mirroring gen.py's
    // stops; modded skips print in gen.py's exact line shape
    // (tools/gen.py:698-701). Only main gets Some(..); the lift
    // driver additionally guards patched lowering to main.
    let patch_set: Option<skyward_sem::patches::PatchSet> = if args.name == "main" {
        use skyward_sem::patches::PatchError;
        match main_patch_set(&img, args.modded_main) {
            Ok(set) => {
                if args.modded_main {
                    for (addr, py_name, why) in &set.skipped {
                        eprintln!("{}: modded main: hook {} at {:#x} skipped ({})", args.name, py_name, addr, why);
                    }
                    eprintln!(
                        "{}: modded main: {} of {} hook site(s) apply, {} skipped",
                        args.name,
                        set.applied.len(),
                        set.applied.len() + set.skipped.len(),
                        set.skipped.len()
                    );
                }
                Some(set)
            }
            Err(PatchError::VanillaMismatch { addr, py_name, expected, actual }) => {
                return Err(format!(
                    "{}: patch {} at {:#x} stopped the lift ({} vs {})",
                    args.name, py_name, addr, expected, actual
                ));
            }
            Err(e) => return Err(format!("{}: {}", args.name, e)),
        }
    } else {
        None
    };
    let outcome = skyward_lift::run_module_with_cold(
        &img,
        &cfg,
        &hot,
        &cold,
        &force_fallback,
        args.chunk.unwrap_or(1500),
        patch_set.as_ref(),
    );
    let mut outcome = outcome;
    // What is left in the fallback set. A start whose first word is not a decodable instruction is data - a string or
    // table the module's unwind table or symbol table also points at - so it gets a trapping stub (never called)
    // instead of failing the whole generation. Real code that the Rust lifter cannot lower stays an error and is named.
    let mut data_stubs: Vec<u64> = Vec::new();
    {
        // A start is data (not code) when a quarter or more of the words the scan reached are not instructions (at
        // least two: strings and tables decode as garbage almost everywhere). A single undecodable word is an
        // instruction this decoder does not know, not data - that still fails the build and is named.
        let is_data = |a: u64| -> bool {
            let Some(f) = cfg.functions.get(&a) else { return false };
            let mut total = 0usize;
            let mut bad = 0usize;
            for insns in f.blocks.values() {
                for &pc in insns {
                    total += 1;
                    if !matches!(
                        skyward_a64::decode(img.word(pc), pc),
                        Ok(d) if !matches!(d.kind, skyward_a64::InsnKind::Trap)
                    ) {
                        bad += 1;
                    }
                }
            }
            // A lone undecodable word that is plain ASCII text ("LAYO", "%d\0I") is a string entry, not an
            // instruction this decoder lacks (an unsupported instruction has machine-code bytes, not text).
            let w = img.word(a);
            let b = w.to_le_bytes();
            let ascii = b.iter().all(|c| (0x20..0x7f).contains(c));
            if std::env::var_os("SKYWARDGEN_DEBUG_STUB").is_some() {
                eprintln!("[stub?] {a:#x} words={total} bad={bad} ascii={ascii}");
            }
            (total >= 2 && bad >= 2 && bad * 4 >= total) || (bad == total && ascii)
        };
        let mut real: Vec<u64> = Vec::new();
        for &a in &outcome.fallback_addrs {
            if is_data(a) {
                data_stubs.push(a);
            } else {
                real.push(a);
            }
        }
        outcome.fallback_addrs = real.into_iter().collect();
    }
    if !data_stubs.is_empty() {
        let mut text = String::from("; unlifted data address (not code): traps if ever called O0\n\n");
        text.push_str("source_filename = \"lifted.ll\"\n\n");
        for &a in &data_stubs {
            text.push_str(&format!(
                "define void @f_{a:x}(ptr noalias %cpu) {{\nentry:\n  call void @rt_udf(ptr %cpu, i64 {a})\n  unreachable\n}}\n"
            ));
        }
        text.push_str("\ndeclare void @rt_udf(ptr, i64)\n");
        let n = outcome.units.len();
        outcome.units.push(skyward_lift::LlUnit {
            module: args.name.clone(),
            file_name: format!("lifted_{}_{:03}.ll", args.name, n),
            text,
            functions: data_stubs.iter().copied().collect(),
            opt: skyward_lift::OptLevel::O0,
        });
        eprintln!(
            "{}: {} unlifted data address(es) got trapping stubs (not code): {}",
            args.name,
            data_stubs.len(),
            data_stubs.iter().map(|a| format!("{a:#x}")).collect::<Vec<_>>().join(" ")
        );
    }
    let covered = total - outcome.fallback_addrs.len() - data_stubs.len();

    // Demotion census (Phase-2 coverage order follows these counts;
    // all keys printed, zeros included).
    let dc = |r: DemoteReason| outcome.demotions.0.get(&r).copied().unwrap_or(0);
    eprintln!(
        "{}: demotions main={} force={} indirect_br={} sem_exclusive={} sem_system={} sem_cond_ext={} sem_other={} verify={} helper={}",
        args.name,
        dc(DemoteReason::MainAllFallback),
        dc(DemoteReason::ForceFallback),
        dc(DemoteReason::IndirectBr),
        dc(DemoteReason::SemReject(SemRejectKind::Exclusive)),
        dc(DemoteReason::SemReject(SemRejectKind::System)),
        dc(DemoteReason::SemReject(SemRejectKind::ConditionalExternal)),
        dc(DemoteReason::SemReject(SemRejectKind::Other)),
        dc(DemoteReason::VerifyReject),
        dc(DemoteReason::HelperInvalid),
    );

    std::fs::create_dir_all(&args.outdir).map_err(|e| format!("{}: {e}", args.outdir.display()))?;
    skyward_lift::par_map(&outcome.units, 1, |unit| write_if_changed(&args.outdir.join(&unit.file_name), &unit.text))
        .into_iter()
        .collect::<Result<(), String>>()?;
    remove_stale_units(&args.outdir, &args.name, outcome.units.len())?;
    // Progress contract with gamebuild.c (Task 10): `files` is the COLD
    // .c chunk count gamebuild queues `<name>_NNN.c` compiles from —
    // never the .ll unit count (the Task 7 review poison). The .ll count
    // rides its own `ll` field. No C chunks are emitted any more, so
    // `files` is always 0.
    eprintln!("{}: progress {}/{} files {} ll {}", args.name, covered, total, 0, outcome.units.len());

    if !outcome.fallback_addrs.is_empty() {
        let list: Vec<String> = outcome.fallback_addrs.iter().map(|a| format!("f_{a:x}")).collect();
        return Err(format!(
            "{}: {} function(s) could not be lowered to .ll: {}",
            args.name,
            outcome.fallback_addrs.len(),
            list.join(", ")
        ));
    }
    // Left-over C chunks from an older build would redefine the .ll symbols.
    remove_stale_chunks(&args.outdir, &args.name)?;

    write_if_changed(&args.outdir.join(format!("{}_table.c", args.name)), &outcome.tables[0])?;
    // lift pushes the build-id text iff cfg.module == "main"; branch on
    // the outcome's shape rather than re-deriving it from args.name.
    if outcome.tables.len() > 1 {
        write_if_changed(&args.outdir.join("main_build_id.txt"), &outcome.tables[1])?;
    }

    // Final progress line (Task 10 contract above): restates the exact
    // cold .c chunk count and .ll unit count on disk, so gamebuild's
    // queue matches the files.
    eprintln!(
        "{}: progress {}/{} files {} ll {}",
        args.name,
        total,
        total,
        count_cold_chunk_files(&args.outdir, &args.name),
        outcome.units.len()
    );

    // Addr-map (spec §11).
    let row_texts = skyward_lift::addr_map_rows(&cfg, &outcome);
    update_addr_map(&args.outdir, &args.name, cfg.base, &row_texts)?;
    eprintln!(
        "{}: {} functions, {} lifted (.ll), {} fallback (C)",
        args.name,
        total,
        covered,
        outcome.fallback_addrs.len()
    );
    eprintln!(
        "{}: wrote {} chunks, {} units",
        args.name,
        count_chunk_files(&args.outdir, &args.name),
        outcome.units.len()
    );
    Ok(())
}

// ---------------------------------------------------------------------
// `skywardgen sym` (spec §11; replaces tools/sym.py). Map parsing and
// bisection live here; row emission lives in skyward-lift.

#[derive(Debug, Clone, PartialEq, Eq)]
struct AddrMapRow {
    module: String,
    lo: u64,
    hi: u64,
    symbol: String,
    unit_file: String,
    kind: String,
    path: String,
}

#[derive(Debug)]
struct AddrMap {
    /// Module bases from `# base` lines (builder-emitted, spec D5).
    bases: BTreeMap<String, u64>,
    /// Rows sorted by (module, guest_lo).
    rows: Vec<AddrMapRow>,
    /// Row indices sorted by (guest_lo, module), for bisect lookup.
    by_lo: Vec<usize>,
    /// First (lowest) guest_lo per module: the fallback base for maps
    /// without `# base` lines.
    module_min_lo: BTreeMap<String, u64>,
}

impl AddrMap {
    fn module_base(&self, module: &str) -> u64 {
        self.bases.get(module).copied().unwrap_or_else(|| self.module_min_lo.get(module).copied().unwrap_or(0))
    }
}

fn parse_map_addr(s: &str) -> Option<u64> {
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    u64::from_str_radix(hex, 16).ok()
}

fn parse_addr_map(text: &str) -> Result<AddrMap, String> {
    let mut lines = text.lines();
    match lines.next() {
        Some(l) if l == skyward_lift::ADDR_MAP_HEADER => {}
        other => return Err(format!("missing `{}` header (got {other:?})", skyward_lift::ADDR_MAP_HEADER)),
    }
    let mut bases: BTreeMap<String, u64> = BTreeMap::new();
    let mut rows: Vec<AddrMapRow> = Vec::new();
    for (i, raw) in lines.enumerate() {
        let line_no = i + 2;
        if raw.is_empty() {
            continue;
        }
        if let Some(rest) = raw.strip_prefix("# base\t") {
            let fields: Vec<&str> = rest.split('\t').collect();
            if fields.len() != 2 || fields[0].is_empty() {
                return Err(format!("addr-map line {line_no}: bad `# base` line {raw:?}"));
            }
            let Some(base) = parse_map_addr(fields[1]) else {
                return Err(format!("addr-map line {line_no}: bad base {:?}", fields[1]));
            };
            if bases.insert(fields[0].to_string(), base).is_some() {
                return Err(format!("addr-map line {line_no}: duplicate base for {:?}", fields[0]));
            }
            continue;
        }
        if raw.starts_with('#') {
            continue; // future comment/metadata lines are skipped
        }
        let f: Vec<&str> = raw.split('\t').collect();
        if f.len() != 7 {
            return Err(format!("addr-map line {line_no}: expected 7 TSV fields, got {}: {raw:?}", f.len()));
        }
        if f[0].is_empty() {
            return Err(format!("addr-map line {line_no}: empty module"));
        }
        let (Some(lo), Some(hi)) = (parse_map_addr(f[1]), parse_map_addr(f[2])) else {
            return Err(format!("addr-map line {line_no}: bad guest range {raw:?}"));
        };
        if f[5] != "ll" && f[5] != "c" {
            return Err(format!("addr-map line {line_no}: bad kind {:?} (want ll|c)", f[5]));
        }
        rows.push(AddrMapRow {
            module: f[0].to_string(),
            lo,
            hi,
            symbol: f[3].to_string(),
            unit_file: f[4].to_string(),
            kind: f[5].to_string(),
            path: f[6].to_string(),
        });
    }
    rows.sort_by(|a, b| (a.module.as_str(), a.lo).cmp(&(b.module.as_str(), b.lo)));
    for pair in rows.windows(2) {
        if pair[0].module == pair[1].module && pair[0].lo == pair[1].lo {
            return Err(format!("addr-map: duplicate row for {} {:#x}", pair[0].module, pair[0].lo));
        }
    }
    let mut by_lo: Vec<usize> = (0..rows.len()).collect();
    by_lo.sort_by_key(|&i| (rows[i].lo, rows[i].module.clone()));
    let mut module_min_lo: BTreeMap<String, u64> = BTreeMap::new();
    for row in &rows {
        module_min_lo.entry(row.module.clone()).or_insert(row.lo);
    }
    Ok(AddrMap { bases, rows, by_lo, module_min_lo })
}

fn render_addr_map(bases: &BTreeMap<String, u64>, rows: &[AddrMapRow]) -> String {
    let mut out = String::from(skyward_lift::ADDR_MAP_HEADER);
    out.push('\n');
    for (module, base) in bases {
        out.push_str(&skyward_lift::addr_map_base_line(module, *base));
    }
    let mut sorted: Vec<&AddrMapRow> = rows.iter().collect();
    sorted.sort_by(|a, b| (a.module.as_str(), a.lo).cmp(&(b.module.as_str(), b.lo)));
    for r in sorted {
        out.push_str(&format!(
            "{}\t0x{:x}\t0x{:x}\t{}\t{}\t{}\t{}\n",
            r.module, r.lo, r.hi, r.symbol, r.unit_file, r.kind, r.path
        ));
    }
    out
}

/// Bisect lookup: index (into `map.rows`) of the row with the greatest
/// guest_lo ≤ addr, if addr is within [lo, hi). Ranges are disjoint in
/// builder-emitted maps, so the candidate is the only possible hit.
fn lookup_row(map: &AddrMap, addr: u64) -> Option<usize> {
    let n = map.by_lo.partition_point(|&i| map.rows[i].lo <= addr);
    if n == 0 {
        return None;
    }
    let idx = map.by_lo[n - 1];
    (addr < map.rows[idx].hi).then_some(idx)
}

/// One loaded module NSO for names/disassembly: its instruction bytes
/// plus FUNC syms sorted by image-offset value (sym.py:17 filter).
struct ModuleNso {
    image: NsoImage,
    syms: Vec<(u64, String)>,
}

/// Extracted-NSO locations tried for `module`, in order: beside the
/// map file (both one- and two-levels-up `extracted/exefs/` layouts)
/// and the same paths relative to the cwd (sym.py's convention).
fn nso_candidates(module: &str, map_path: &Path) -> Vec<PathBuf> {
    let map_dir = map_path.parent().unwrap_or_else(|| Path::new("."));
    vec![
        map_dir.join("../extracted/exefs").join(module),
        map_dir.join("../../extracted/exefs").join(module),
        PathBuf::from("../extracted/exefs").join(module),
        PathBuf::from("extracted/exefs").join(module),
    ]
}

fn load_module_nso(module: &str, map_path: &Path, base: u64) -> Option<ModuleNso> {
    for candidate in nso_candidates(module, map_path) {
        if let Ok(image) = NsoImage::load(&candidate, module, base) {
            let mut syms: Vec<(u64, String)> = image
                .syms
                .iter()
                .filter(|s| s.shndx != 0 && (s.info & 0xF) == 2)
                .map(|s| (s.value, s.name.clone()))
                .collect();
            syms.sort();
            syms.dedup();
            return Some(ModuleNso { image, syms });
        }
    }
    None
}

fn nearest_sym(syms: &[(u64, String)], off: u64) -> Option<&(u64, String)> {
    let n = syms.partition_point(|(v, _)| *v <= off);
    if n == 0 {
        None
    } else {
        Some(&syms[n - 1])
    }
}

/// Demangle via `c++filt` subprocess (sym.py:22-23), degrading to the
/// raw name when c++filt is absent, fails, or answers empty.
fn demangle_via_cppfilt(name: &str) -> String {
    use std::io::Write;
    let mut child = match ProcCommand::new("c++filt")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
    {
        Ok(c) => c,
        Err(_) => return name.to_string(),
    };
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(name.as_bytes());
        drop(stdin);
    }
    match child.wait_with_output() {
        Ok(out) if out.status.success() => {
            let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if s.is_empty() {
                name.to_string()
            } else {
                s
            }
        }
        _ => name.to_string(),
    }
}

const COND_NAMES: [&str; 16] =
    ["eq", "ne", "cs", "cc", "mi", "pl", "vs", "vc", "hi", "ls", "ge", "lt", "gt", "le", "al", "nv"];

fn dis_line(pc: u64, mnemonic: &str, ops: &str, annotation: Option<String>) -> String {
    let mut s = format!("    {pc:x}: {mnemonic:8} {ops}");
    if let Some(name) = annotation {
        s.push_str(&format!("  ; {}", name.chars().take(80).collect::<String>()));
    }
    s
}

/// One disassembly line from the a64 decoder's classification.
fn format_dis_line(pc: u64, d: &Decoded, annotation: Option<String>) -> String {
    let target = u64::try_from(pc as i128 + d.imm as i128).ok();
    let target_ops = || target.map(|t| format!("#{t:x}")).unwrap_or_default();
    match d.kind {
        InsnKind::B => dis_line(pc, "b", &target_ops(), annotation),
        InsnKind::Bl => dis_line(pc, "bl", &target_ops(), annotation),
        InsnKind::Bcond => dis_line(pc, &format!("b.{}", COND_NAMES[d.cond as usize % 16]), &target_ops(), annotation),
        InsnKind::Ret => {
            dis_line(pc, "ret", &if d.rn == 30 { String::new() } else { format!("x{}", d.rn) }, annotation)
        }
        InsnKind::Br => dis_line(pc, "br", &format!("x{}", d.rn), annotation),
        InsnKind::Blr => dis_line(pc, "blr", &format!("x{}", d.rn), annotation),
        InsnKind::Op | InsnKind::Trap => dis_line(pc, ".word", &format!("0x{:08x}", d.word), annotation),
    }
}

/// Stateful `sym` resolver: lazy per-module NSO cache plus a demangle
/// cache. `demangle` is injected so tests never depend on c++filt.
struct SymResolver<'a> {
    map: &'a AddrMap,
    map_path: &'a Path,
    demangle: &'a dyn Fn(&str) -> String,
    demangled: HashMap<String, String>,
    nsos: HashMap<String, Option<ModuleNso>>,
}

impl<'a> SymResolver<'a> {
    fn new(map: &'a AddrMap, map_path: &'a Path, demangle: &'a dyn Fn(&str) -> String) -> Self {
        SymResolver { map, map_path, demangle, demangled: HashMap::new(), nsos: HashMap::new() }
    }

    fn demangle_cached(&mut self, name: &str) -> String {
        if let Some(d) = self.demangled.get(name) {
            return d.clone();
        }
        let d = (self.demangle)(name);
        self.demangled.insert(name.to_string(), d.clone());
        d
    }

    fn nso(&mut self, module: &str, base: u64) -> Option<&ModuleNso> {
        if !self.nsos.contains_key(module) {
            let loaded = load_module_nso(module, self.map_path, base);
            self.nsos.insert(module.to_string(), loaded);
        }
        self.nsos.get(module).and_then(|o| o.as_ref())
    }

    /// (demangled name, delta) for `addr` via the NSO symtab, if an
    /// NSO is reachable and has a FUNC sym at or below the offset.
    fn nearest_name(&mut self, module: &str, base: u64, off: u64) -> Option<(String, u64)> {
        let nearest = {
            let nso = self.nso(module, base)?;
            nearest_sym(&nso.syms, off).cloned()
        };
        nearest.map(|(sym_off, name)| {
            let demangled = self.demangle_cached(&name);
            (demangled, off - sym_off)
        })
    }

    /// Name/delta for a map hit: NSO symtab when reachable (no sym at
    /// or below the offset prints `?+0`, as sym.py), else the map's
    /// `f_<addr>` symbol with delta from the function entry.
    fn row_name_delta(&mut self, row: &AddrMapRow, addr: u64, base: u64) -> (String, u64) {
        let off = addr.saturating_sub(base);
        if let Some(found) = self.nearest_name(&row.module, base, off) {
            return found;
        }
        if self.nso(&row.module, base).is_some() {
            ("?".to_string(), 0)
        } else {
            (self.demangle_cached(&row.symbol), addr - row.lo)
        }
    }

    /// Demangled name for a branch target (dis annotation), following
    /// sym.py: only real names annotate — NSO present but no sym at or
    /// below the target means no annotation.
    fn name_at(&mut self, addr: u64) -> Option<String> {
        let idx = lookup_row(self.map, addr)?;
        let row = self.map.rows[idx].clone();
        let base = self.map.module_base(&row.module);
        let off = addr.saturating_sub(base);
        if let Some((name, _)) = self.nearest_name(&row.module, base, off) {
            return Some(name);
        }
        if self.nso(&row.module, base).is_some() {
            None
        } else {
            Some(self.demangle_cached(&row.symbol))
        }
    }

    fn dis_lines(&mut self, row: &AddrMapRow, addr: u64, base: u64, count: usize) -> Vec<String> {
        // Words first (owned), so annotations can re-borrow the resolver.
        let start = addr.saturating_sub(base) as usize;
        let words: Vec<Option<u32>> = {
            let Some(nso) = self.nso(&row.module.clone(), base) else {
                return Vec::new();
            };
            (0..count)
                .map(|i| {
                    nso.image
                        .image
                        .get(start + 4 * i..start + 4 * i + 4)
                        .map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
                })
                .collect()
        };
        let mut out = Vec::new();
        for (i, word) in words.iter().enumerate() {
            let Some(word) = word else { break };
            let pc = addr + 4 * i as u64;
            match skyward_lift::decode(*word, pc) {
                Ok(d) => {
                    let annotation = if matches!(d.kind, InsnKind::B | InsnKind::Bl) {
                        u64::try_from(pc as i128 + d.imm as i128).ok().and_then(|target| self.name_at(target))
                    } else {
                        None
                    };
                    out.push(format_dis_line(pc, &d, annotation));
                }
                Err(_) => out.push(dis_line(pc, ".word", &format!("0x{word:08x}"), None)),
            }
        }
        out
    }

    /// Output lines for one address: the symbolication line (sym.py:53
    /// shape) plus `--dis` lines when requested and an NSO is reachable.
    fn line(&mut self, addr: u64, dis: usize) -> Vec<String> {
        let Some(idx) = lookup_row(self.map, addr) else {
            return vec![format!("{addr:x}: ?")];
        };
        let row = self.map.rows[idx].clone();
        let base = self.map.module_base(&row.module);
        let off = addr.saturating_sub(base);
        let (name, delta) = self.row_name_delta(&row, addr, base);
        let mut out = vec![format!("{addr:x}: {}+{off:x}  {name}+{delta:x}", row.module)];
        if dis > 0 {
            out.extend(self.dis_lines(&row, addr, base, dis));
        }
        out
    }
}

fn sym_lines(
    map: &AddrMap,
    map_path: &Path,
    addrs: &[u64],
    dis: usize,
    demangle: &dyn Fn(&str) -> String,
) -> Vec<String> {
    let mut resolver = SymResolver::new(map, map_path, demangle);
    let mut out = Vec::new();
    for addr in addrs {
        out.extend(resolver.line(*addr, dis));
    }
    out
}

#[derive(Debug)]
struct SymArgs {
    addrs: Vec<u64>,
    dis: usize,
    map: PathBuf,
}

/// sym.py parses addresses with `int(a, 16)`: hex, 0x prefix optional.
fn parse_sym_addr(s: &str) -> Result<u64, String> {
    parse_map_addr(s).ok_or_else(|| format!("bad address {s:?}\n{SYM_USAGE}"))
}

fn parse_sym_args(argv: &[String]) -> Result<SymArgs, String> {
    let mut args = SymArgs { addrs: Vec::new(), dis: 0, map: PathBuf::from("addr-map.tsv") };
    let mut i = 0;
    while i < argv.len() {
        let tok = argv[i].as_str();
        match tok {
            "--dis" => {
                let v = bad_value(argv, &mut i, tok).map_err(|_| format!("--dis needs a value\n{SYM_USAGE}"))?;
                let n = parse_u64_arg(v).map_err(|_| format!("bad --dis value {v:?}\n{SYM_USAGE}"))?;
                args.dis = usize::try_from(n).map_err(|_| format!("bad --dis value {v:?}\n{SYM_USAGE}"))?;
            }
            "--map" => {
                let v = bad_value(argv, &mut i, tok).map_err(|_| format!("--map needs a file\n{SYM_USAGE}"))?;
                args.map = PathBuf::from(v);
            }
            "--help" | "-h" => return Err(SYM_USAGE.to_string()),
            _ if tok.starts_with("--") => {
                return Err(format!("unknown option {tok:?}\n{SYM_USAGE}"));
            }
            _ => args.addrs.push(parse_sym_addr(tok)?),
        }
        i += 1;
    }
    if args.addrs.is_empty() {
        return Err(format!("expected at least one <addr>\n{SYM_USAGE}"));
    }
    Ok(args)
}

fn run_sym(args: SymArgs) -> Result<(), String> {
    let text = std::fs::read_to_string(&args.map).map_err(|e| format!("{}: {e}", args.map.display()))?;
    let map = parse_addr_map(&text).map_err(|e| format!("{}: {e}", args.map.display()))?;
    for line in sym_lines(&map, &args.map, &args.addrs, args.dis, &demangle_via_cppfilt) {
        println!("{line}");
    }
    Ok(())
}

// ---------------------------------------------------------------------
// `skywardgen toolchain ensure` (spec §7.3, C2). Stdout contract
// (brief; the earlier P10 toolchain-DIR wording is superseded): the
// clang path (`installed_clang(dir)`) is the only — hence last —
// stdout line; why-lines go to stderr; exit ≠ 0 on failure. Task 10's
// gamebuild.c integration parses that line and derives the toolchain
// dir from the clang path if needed.

#[derive(Debug)]
struct ToolchainEnsureArgs {
    target: String,
    manifest: Option<PathBuf>,
    cache: Option<PathBuf>,
}

const TOOLCHAIN_USAGE: &str = "\
usage: skywardgen toolchain ensure --target <triple> [--manifest F] [--cache DIR]\n\
  --target <triple>  exact target triple (manifest `system` value)\n\
  --manifest F       tools.lock path (default: builder/tools.lock)\n\
  --cache DIR        toolchain cache dir (default: $LARECOMP_TOOLCHAIN_DIR,\n\
                     else ./toolchains; gamebuild.c sets the env var to\n\
                     <data>/toolchains/, M5)\n\
$LARECOMP_LL (a clang binary or a toolchain dir) bypasses the download.";

fn parse_toolchain_args(argv: &[String]) -> Result<ToolchainEnsureArgs, String> {
    if argv.first().map(|s| s.as_str()) != Some("ensure") {
        return Err(format!("expected `toolchain ensure`\n{TOOLCHAIN_USAGE}"));
    }
    let mut args = ToolchainEnsureArgs { target: String::new(), manifest: None, cache: None };
    let mut i = 1;
    while i < argv.len() {
        let tok = argv[i].as_str();
        match tok {
            "--target" => {
                args.target = bad_value(argv, &mut i, tok)?.to_string();
            }
            "--manifest" => args.manifest = Some(PathBuf::from(bad_value(argv, &mut i, tok)?)),
            "--cache" | "--toolchain-dir" => args.cache = Some(PathBuf::from(bad_value(argv, &mut i, tok)?)),
            "--help" | "-h" => return Err(TOOLCHAIN_USAGE.to_string()),
            _ => return Err(format!("unknown option {tok:?}\n{TOOLCHAIN_USAGE}")),
        }
        i += 1;
    }
    if args.target.is_empty() {
        return Err(format!("--target <triple> is required\n{TOOLCHAIN_USAGE}"));
    }
    Ok(args)
}

fn resolve_tools_lock(flag: Option<&Path>) -> Result<PathBuf, String> {
    if let Some(path) = flag {
        return Ok(path.to_path_buf());
    }
    if let Ok(env) = std::env::var("SKYWARDGEN_TOOLS_LOCK") {
        if !env.is_empty() {
            return Ok(PathBuf::from(env));
        }
    }
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            candidates.push(dir.join("../../tools.lock"));
        }
    }
    candidates.push(PathBuf::from("builder/tools.lock"));
    candidates.push(PathBuf::from("tools.lock"));
    for candidate in &candidates {
        if candidate.exists() {
            return Ok(candidate.clone());
        }
    }
    Err(format!("tools.lock not found (tried {candidates:?}); pass --manifest <builder/tools.lock>"))
}

fn resolve_toolchain_cache(flag: Option<&Path>) -> PathBuf {
    if let Some(path) = flag {
        return path.to_path_buf();
    }
    if let Ok(env) = std::env::var("LARECOMP_TOOLCHAIN_DIR") {
        if !env.is_empty() {
            return PathBuf::from(env);
        }
    }
    PathBuf::from("toolchains")
}

/// `$LARECOMP_LL` (C5/M2 dev override): a clang binary (`.../bin/clang`)
/// or a toolchain directory containing `bin/clang`. Returns the
/// toolchain directory in both cases.
fn ll_override_dir(path: &Path) -> Result<PathBuf, String> {
    if skyward_build_tools::installed_clang(path).is_file() {
        return Ok(path.to_path_buf());
    }
    if path.is_file() {
        if let Some(bin) = path.parent() {
            if bin.file_name().map(|n| n == "bin").unwrap_or(false) {
                if let Some(root) = bin.parent() {
                    return Ok(root.to_path_buf());
                }
            }
            return Ok(bin.to_path_buf());
        }
    }
    Err(format!("LARECOMP_LL {}: not a clang binary and contains no bin/clang", path.display()))
}

fn run_toolchain_ensure(args: ToolchainEnsureArgs) -> Result<(), String> {
    if let Ok(ll) = std::env::var("LARECOMP_LL") {
        if !ll.is_empty() {
            let dir = ll_override_dir(Path::new(&ll))?;
            eprintln!(
                "skywardgen toolchain ensure: warning: LARECOMP_LL={ll} dev override: \
                 bypassing manifest/download, using {}",
                dir.display()
            );
            println!("{}", skyward_build_tools::installed_clang(&dir).display());
            return Ok(());
        }
    }
    let manifest_path = resolve_tools_lock(args.manifest.as_deref())?;
    let manifest =
        skyward_build_tools::Manifest::load(&manifest_path).map_err(|e| format!("{}: {e}", manifest_path.display()))?;
    let cache = resolve_toolchain_cache(args.cache.as_deref());
    let entry =
        manifest.select(&args.target).map_err(|e| format!("{e} (manifest {})", manifest_path.display()))?.clone();
    let dest = cache.join(&entry.dest);
    if skyward_build_tools::installed_clang(&dest).is_file() {
        eprintln!(
            "skywardgen toolchain ensure: {} {} for {} already in {} (no network)",
            entry.name,
            entry.version,
            args.target,
            cache.display()
        );
    } else {
        eprintln!(
            "skywardgen toolchain ensure: {} {} for {} not in {}; downloading from {}",
            entry.name,
            entry.version,
            args.target,
            cache.display(),
            entry.urls.join(", ")
        );
    }
    let dir = skyward_build_tools::ensure_toolchain(&args.target, &cache, &manifest).map_err(|e| {
        format!(
            "{e}; cache checked: {}; remediation: place the archive or set \
                 LARECOMP_TOOLCHAIN_DIR to a writable toolchain cache",
            cache.display()
        )
    })?;
    eprintln!("skywardgen toolchain ensure: {} ready at {}", args.target, dir.display());
    println!("{}", skyward_build_tools::installed_clang(&dir).display());
    Ok(())
}

fn main() {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let Some(first) = argv.first() else {
        eprintln!("{USAGE}");
        std::process::exit(2);
    };
    let gen_argv: &[String] = match first.as_str() {
        "--help" | "-h" => {
            println!("{USAGE}");
            return;
        }
        "generate" | "generation" | "gen" => &argv[1..],
        "toolchain" => {
            let tc_args = match parse_toolchain_args(&argv[1..]) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(2);
                }
            };
            if let Err(e) = run_toolchain_ensure(tc_args) {
                eprintln!("skywardgen toolchain ensure: {e}");
                std::process::exit(1);
            }
            return;
        }
        "sym" => {
            let sym_args = match parse_sym_args(&argv[1..]) {
                Ok(a) => a,
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(2);
                }
            };
            if let Err(e) = run_sym(sym_args) {
                eprintln!("skywardgen sym: {e}");
                std::process::exit(1);
            }
            return;
        }
        _ => &argv,
    };
    match parse_generation_args(gen_argv).and_then(run_generation) {
        Ok(()) => {}
        Err(e) => {
            eprintln!("skywardgen: {e}");
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    /// The built-in --opt-big list parses to its 375 code hashes and nothing else (comments and the trailing address
    /// notes are not read as entries).
    #[test]
    fn opt_big_default_parses() {
        let p = parse_profile_text(OPT_BIG_DEFAULT);
        assert_eq!(p.hashes.len(), 375);
        assert!(p.addrs.is_empty(), "{:x?}", p.addrs);
    }

    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_generation_positional_and_flags() {
        let args = parse_generation_args(&argv(&[
            "synth",
            "synth.nso",
            "0x7000000000",
            "out",
            "--simd",
            "c",
            "--chunk",
            "10",
            "--modded-main",
            "--hot",
            "hot.txt",
        ]))
        .unwrap();
        assert_eq!(args.name, "synth");
        assert_eq!(args.base, 0x70_0000_0000);
        assert_eq!(args.chunk, Some(10));
        assert_eq!(args.simd.as_deref(), Some("c"));
        assert!(args.modded_main);
        assert_eq!(args.hot, Some(PathBuf::from("hot.txt")));
    }

    #[test]
    fn build_id40_normalizes_like_game_addresses() {
        // tools/game_addresses.py version_for_build_id: any case,
        // trailing zero bytes stripped by the NSO reader, zero-pad
        // to the 64-hex-digit field; bits past digit 40 must be 0.
        let real = "D824D4B1BBD45D03668380D6D041BA4CA00A64FF";
        assert_eq!(build_id40(real), Some(real.to_string()));
        assert_eq!(build_id40(&real.to_lowercase()), Some(real.to_string()));
        assert_eq!(
            build_id40(&real[..20]),
            Some(format!("{}{}", &real[..20], "0".repeat(20))),
            "short ID zero-pads right (shape only; table lookup decides)"
        );
        assert_eq!(build_id40(&format!("{real}1")), None, "nonzero tail past 40");
        assert_eq!(build_id40(""), Some("0".repeat(40)));
    }

    #[test]
    fn parse_generation_accepts_subcommand_word() {
        // main() strips a leading generate/generation/gen before parsing;
        // the parser itself sees the bare generation argv.
        assert!(parse_generation_args(&argv(&["a", "b", "0x10", "out"])).is_ok());
        assert!(parse_generation_args(&argv(&["a", "b"])).is_err());
        assert!(parse_generation_args(&argv(&["a", "b", "0x10", "out", "--nope"])).is_err());
    }

    #[test]
    fn parse_toolchain_ensure_args() {
        let args = parse_toolchain_args(&argv(&[
            "ensure",
            "--target",
            "x86_64-pc-linux-gnu",
            "--manifest",
            "builder/tools.lock",
            "--cache",
            "tcache",
        ]))
        .unwrap();
        assert_eq!(args.target, "x86_64-pc-linux-gnu");
        assert_eq!(args.manifest, Some(PathBuf::from("builder/tools.lock")));
        assert_eq!(args.cache, Some(PathBuf::from("tcache")));
        // --target is required; only `ensure` is a subcommand.
        assert!(parse_toolchain_args(&argv(&["ensure"])).is_err());
        assert!(parse_toolchain_args(&argv(&["download", "--target", "x"])).is_err());
        assert!(parse_toolchain_args(&argv(&["ensure", "--target", "x", "--nope"])).is_err());
    }

    #[test]
    fn ll_override_dir_accepts_binary_and_toolchain_dir() {
        let dir = std::env::temp_dir().join(format!("skywardgen-ll-override-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let bin = dir.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let clang = bin.join("clang");
        std::fs::write(&clang, b"fake\n").unwrap();
        // A toolchain dir and its clang binary resolve to the same dir.
        assert_eq!(ll_override_dir(&dir).unwrap(), dir);
        assert_eq!(ll_override_dir(&clang).unwrap(), dir);
        assert!(ll_override_dir(&dir.join("missing")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn hot_and_exclude_file_parsing() {
        let dir = std::env::temp_dir().join(format!("skywardgen-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let hot_path = dir.join("hot.txt");
        std::fs::write(&hot_path, "0x700000000100 42\n# 0x700000000200 1\n0x700000000300\n").unwrap();
        let p = parse_profile_file(Some(&hot_path));
        assert_eq!(p.addrs, BTreeSet::from([0x7000_0000_0100, 0x7000_0000_0300]));
        assert!(p.hashes.is_empty());
        let hpath = dir.join("profile_hash.txt");
        std::fs::write(&hpath, "code 0123456789abcdef 9\nhash 0xfedcba9876543210\n0x700000000500\n").unwrap();
        let hp = parse_profile_file(Some(&hpath));
        assert_eq!(hp.hashes, BTreeSet::from([0x0123_4567_89ab_cdef, 0xfedc_ba98_7654_3210]));
        assert_eq!(hp.addrs, BTreeSet::from([0x7000_0000_0500]));
        assert!(parse_profile_file(Some(&dir.join("missing.txt"))).addrs.is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    fn synthetic_nso(fns: &[(u32, u32, u32)]) -> Vec<u8> {
        // Layout mirrors tools/test_builder_gen_exclude.py: TEXT 0x200
        // with MOD0 at 0x80 (eh_start = 0), FUNC syms identify functions.
        fn put32(buf: &mut [u8], off: usize, v: u32) {
            buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
        fn put64(buf: &mut [u8], off: usize, v: u64) {
            buf[off..off + 8].copy_from_slice(&v.to_le_bytes());
        }
        const TEXT_OFF: u64 = 0x0000;
        const TEXT_SIZE: u64 = 0x0200;
        const RODATA_OFF: u64 = 0x0200;
        const RODATA_SIZE: u64 = 0x0200;
        const DATA_OFF: u64 = 0x0400;
        const DATA_SIZE: u64 = 0x0800;
        const HEADER_SIZE: u64 = 0x0100;
        const MOD0_ADDR: u64 = 0x0080;
        const DYNAMIC_ADDR: u64 = 0x0400;
        const HASH_ADDR: u64 = 0x0460;
        const STRTAB_ADDR: u64 = 0x0468;
        const SYMTAB_ADDR: u64 = 0x0480;

        let mut image = vec![0u8; 0x1000];
        put32(&mut image, 4, MOD0_ADDR as u32);
        image[MOD0_ADDR as usize..MOD0_ADDR as usize + 4].copy_from_slice(b"MOD0");
        for (i, target) in
            [DYNAMIC_ADDR, DATA_OFF + DATA_SIZE, DATA_OFF + DATA_SIZE + 0x100, 0, 0, 0x100].iter().enumerate()
        {
            put32(&mut image, MOD0_ADDR as usize + 4 + i * 4, (*target as i64 - MOD0_ADDR as i64) as u32);
        }
        for (i, (tag, val)) in [(5u64, STRTAB_ADDR), (4, HASH_ADDR), (6, SYMTAB_ADDR), (0, 0)].iter().enumerate() {
            put64(&mut image, DYNAMIC_ADDR as usize + i * 16, *tag);
            put64(&mut image, DYNAMIC_ADDR as usize + i * 16 + 8, *val);
        }
        put32(&mut image, HASH_ADDR as usize + 4, (fns.len() + 1) as u32);
        let mut strtab = vec![0u8];
        let mut offsets = Vec::new();
        for (idx, _) in fns.iter().enumerate() {
            offsets.push(strtab.len() as u32);
            let name = format!("f{idx}\0");
            strtab.extend_from_slice(name.as_bytes());
        }
        image[STRTAB_ADDR as usize..STRTAB_ADDR as usize + strtab.len()].copy_from_slice(&strtab);
        for (i, (off, _w1, _w2)) in fns.iter().enumerate() {
            let sym = SYMTAB_ADDR as usize + (i + 1) * 24;
            put32(&mut image, sym, offsets[i]);
            image[sym + 4] = 0x12;
            image[sym + 6..sym + 8].copy_from_slice(&1u16.to_le_bytes());
            put64(&mut image, sym + 8, *off as u64);
            put64(&mut image, sym + 16, 0x10);
        }
        for (off, w1, w2) in fns {
            put32(&mut image, *off as usize, *w1);
            put32(&mut image, *off as usize + 4, *w2);
            // Fill the rest of the 0x10 slot with nops (the functions'
            // cfg ranges end at the next sym, padding included).
            put32(&mut image, *off as usize + 8, 0xD503_201F);
            put32(&mut image, *off as usize + 12, 0xD503_201F);
        }
        // The last function's cfg range runs to the end of text:
        // pad the rest with nops (zero words would decode as traps).
        let fill_from = fns.iter().map(|(o, _, _)| *o + 0x10).max().unwrap_or(0x100);
        let mut off = fill_from;
        while (off as usize) + 4 <= TEXT_SIZE as usize {
            put32(&mut image, off as usize, 0xD503_201F);
            off += 4;
        }

        let mut raw = vec![0u8; (HEADER_SIZE + TEXT_SIZE + RODATA_SIZE + DATA_SIZE) as usize];
        raw[0..4].copy_from_slice(b"NSO0");
        for (i, (file_off, mem_off, size)) in [
            (HEADER_SIZE, TEXT_OFF, TEXT_SIZE),
            (HEADER_SIZE + TEXT_SIZE, RODATA_OFF, RODATA_SIZE),
            (HEADER_SIZE + TEXT_SIZE + RODATA_SIZE, DATA_OFF, DATA_SIZE),
        ]
        .iter()
        .enumerate()
        {
            let hdr = 0x10 + i * 0x10;
            put32(&mut raw, hdr, *file_off as u32);
            put32(&mut raw, hdr + 4, *mem_off as u32);
            put32(&mut raw, hdr + 8, *size as u32);
            put32(&mut raw, hdr + 12, 0);
            put32(&mut raw, 0x60 + i * 4, *size as u32);
            let (f, m, s) = (*file_off as usize, *mem_off as usize, *size as usize);
            raw[f..f + s].copy_from_slice(&image[m..m + s]);
        }
        put32(&mut raw, 0xC, 0);
        put32(&mut raw, 0x3C, 0x0100);
        raw
    }

    #[cfg(unix)]
    #[test]
    fn unlifted_function_fails_generation_naming_it() {
        // A function the Rust lifter cannot lower stays in the fallback set; there is no C fallback
        // generator any more, so generation fails loudly naming it before any dispatch table is written.
        const BASE: u64 = 0x7000_0000_0000;
        const ADD_IMM: u32 = 0x9100_0420;
        const UNKNOWN_MRS: u32 = 0xD53B_D0C0;
        const RET: u32 = 0xD65F_03C0;

        let dir = std::env::temp_dir().join(format!("skywardgen-nofallback-{}-{BASE}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let nso = dir.join("synth.nso");
        std::fs::write(&nso, synthetic_nso(&[(0x100, ADD_IMM, RET), (0x110, ADD_IMM, RET), (0x120, UNKNOWN_MRS, RET)]))
            .unwrap();
        let outdir = dir.join("out");
        let args =
            parse_generation_args(&argv(&["synth", nso.to_str().unwrap(), "0x700000000000", outdir.to_str().unwrap()]))
                .unwrap();
        let err = run_generation(args).expect_err("an unlifted function must fail generation");
        assert!(err.contains(&format!("f_{:x}", BASE + 0x120)), "{err}");
        assert!(!err.contains(&format!("f_{:x}", BASE + 0x100)), "lifted functions must not be reported: {err}");
        assert!(!outdir.join("synth_table.c").exists(), "dispatch tables must not be emitted on a failed lift");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn main_generation_resolves_version_and_lifts() {
        // Task 6 wiring e2e (synthetic): a main NSO carrying the
        // v1_0_0 build ID resolves its patch version by build ID.
        // Vanilla: every real site is out of the synthetic text
        // range -> hard stop naming the first sorted site, no
        // tables. Modded: all sites skip, main lifts via Some(..).
        const ADD_IMM: u32 = 0x9100_0420;
        const RET: u32 = 0xD65F_03C0;
        const BASE: u64 = 0x7000_0000_0000;
        let dir = std::env::temp_dir().join(format!("skywardgen-mainpatch-{}-{}", std::process::id(), BASE));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut raw = synthetic_nso(&[(0x100, ADD_IMM, RET)]);
        // NSO header build-ID field (0x40, 20 bytes) := v1_0_0.
        let hex = "D824D4B1BBD45D03668380D6D041BA4CA00A64FF";
        for i in 0..20 {
            raw[0x40 + i] = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).unwrap();
        }
        let nso = dir.join("main.nso");
        std::fs::write(&nso, &raw).unwrap();
        let gen_args = |outdir: &Path, modded: bool| {
            let mut a = vec![
                "main".to_string(),
                nso.to_str().unwrap().to_string(),
                "0x700000000000".to_string(),
                outdir.to_str().unwrap().to_string(),
            ];
            if modded {
                a.push("--modded-main".to_string());
            }
            parse_generation_args(&a).unwrap()
        };

        // Vanilla: first sorted v1_0_0 site stops the lift.
        let out_vanilla = dir.join("out-vanilla");
        let err =
            run_generation(gen_args(&out_vanilla, false)).expect_err("vanilla out-of-range sites must stop generation");
        assert!(
            err.contains("_ss_beetle_time") && err.contains("0x7000279ce4") && err.contains("stopped the lift"),
            "{err}"
        );
        assert!(!out_vanilla.join("main_table.c").exists(), "no tables on patch stop");

        // Modded: all sites skip, applied empty, main lifts.
        let out_modded = dir.join("out-modded");
        run_generation(gen_args(&out_modded, true)).unwrap();
        let unit = std::fs::read_to_string(out_modded.join("lifted_main_000.ll")).unwrap();
        assert!(unit.contains(&format!("@f_{:x}", BASE + 0x100)), "{unit}");
        let table = std::fs::read_to_string(out_modded.join("main_table.c")).unwrap();
        assert!(table.contains("const uint64_t main_fn_count = 1;"), "{table}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn main_generation_unknown_version_stops() {
        // Task 6 fix round (Minor 2): a main NSO whose build ID
        // matches no supported version stops generation before any
        // emission — Err carries gen.py's message shape (tools/
        // gen.py:691-692 + game_addresses.py supported list), and
        // the outdir is never created (no tables, no .ll units).
        const ADD_IMM: u32 = 0x9100_0420;
        const RET: u32 = 0xD65F_03C0;
        const BASE: u64 = 0x7000_0000_0000;
        let dir = std::env::temp_dir().join(format!("skywardgen-mainunknown-{}-{}", std::process::id(), BASE));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut raw = synthetic_nso(&[(0x100, ADD_IMM, RET)]);
        for i in 0..20 {
            raw[0x40 + i] = 0xAA; // unknown build ID (synthetic)
        }
        let nso = dir.join("main.nso");
        std::fs::write(&nso, &raw).unwrap();
        let outdir = dir.join("out");
        let args =
            parse_generation_args(&argv(&["main", nso.to_str().unwrap(), "0x700000000000", outdir.to_str().unwrap()]))
                .unwrap();
        let err = run_generation(args).expect_err("unknown build ID must stop generation");
        assert!(err.starts_with("main: "), "{err}");
        assert!(
            err.contains("These game files are an unsupported version of the game (main build ID AAAAAAAAAAAAAAAA)"),
            "{err}"
        );
        assert!(err.contains("Supported: 1.0.0 (D824D4B1BBD45D03), 1.0.1 (5441AF3C89F97E1D)."), "{err}");
        assert!(!outdir.exists(), "no outdir emission on unknown-version stop");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn stale_outputs_cleaned_on_rerun() {
        // Review finding: a reused outdir must not keep stale units or
        // chunks from an earlier, larger generation (duplicate-symbol
        // link failure). Two runs, second with a smaller covered set
        // (no hot split -> one unit instead of two). Stale chunk
        // shapes are seeded before each run (as a previous mixed run
        // would have left them); foreign-module files must survive.
        const BASE: u64 = 0x7000_0000_0000;
        const ADD_IMM: u32 = 0x9100_0420;
        const RET: u32 = 0xD65F_03C0;

        let dir = std::env::temp_dir().join(format!("skywardgen-stale-{}-{}", std::process::id(), BASE));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let nso = dir.join("synth.nso");
        std::fs::write(&nso, synthetic_nso(&[(0x100, ADD_IMM, RET), (0x110, ADD_IMM, RET)])).unwrap();

        let hot = dir.join("hot.txt");
        std::fs::write(&hot, format!("0x{:x} 7\n", BASE + 0x110)).unwrap();

        let outdir = dir.join("out");
        std::fs::create_dir_all(&outdir).unwrap();
        let seed_stale = |outdir: &Path| {
            for f in ["synth_000.c", "synth_hot_000.c"] {
                std::fs::write(outdir.join(f), "/* stale chunk */\n").unwrap();
            }
            // Foreign module outputs: must never be touched.
            std::fs::write(outdir.join("other_000.c"), "/* foreign */\n").unwrap();
            std::fs::write(outdir.join("lifted_other_005.ll"), "; foreign\n").unwrap();
        };
        let assert_foreign_survives = |outdir: &Path| {
            assert!(outdir.join("other_000.c").exists(), "foreign chunk deleted");
            assert!(outdir.join("lifted_other_005.ll").exists(), "foreign unit deleted");
        };

        // Run 1: hot f1 -> two units (000 hot, 001 cold), fallback empty.
        seed_stale(&outdir);
        let args1 = parse_generation_args(&argv(&[
            "synth",
            nso.to_str().unwrap(),
            "0x700000000000",
            outdir.to_str().unwrap(),
            "--hot",
            hot.to_str().unwrap(),
        ]))
        .unwrap();
        run_generation(args1).unwrap();
        assert!(outdir.join("lifted_synth_000.ll").exists());
        assert!(outdir.join("lifted_synth_001.ll").exists());
        assert!(!outdir.join("synth_000.c").exists(), "stale chunk must be cleaned when fallback is empty");
        assert!(!outdir.join("synth_hot_000.c").exists(), "stale hot chunk must be cleaned when fallback is empty");
        assert_foreign_survives(&outdir);

        // Run 2: no hot split -> one unit; seq-001 unit is now stale.
        seed_stale(&outdir);
        let args2 =
            parse_generation_args(&argv(&["synth", nso.to_str().unwrap(), "0x700000000000", outdir.to_str().unwrap()]))
                .unwrap();
        run_generation(args2).unwrap();
        assert!(outdir.join("lifted_synth_000.ll").exists());
        assert!(!outdir.join("lifted_synth_001.ll").exists(), "stale unit seq >= current count must be deleted");
        assert!(!outdir.join("synth_000.c").exists(), "stale chunk must be cleaned when fallback is empty");
        assert!(!outdir.join("synth_hot_000.c").exists(), "stale hot chunk must be cleaned when fallback is empty");
        assert_foreign_survives(&outdir);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn addr_map_merge_replaces_module_keeps_others() {
        let dir = std::env::temp_dir().join(format!("skywardgen-mapmerge-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("addr-map.tsv"),
            concat!(
                "# skyward-addr-map v1\n",
                "# base\tmain\t0x700000000000\n",
                "# base\tsynth\t0x700000000000\n",
                "main\t0x700000000100\t0x700000000110\tf_700000000100\tlifted_main_000.ll\tll\tlifted_main_000.ll\n",
                "synth\t0x700000000100\t0x700000000110\tf_700000000100\tstale.ll\tll\tstale.ll\n",
            ),
        )
        .unwrap();

        update_addr_map(
            &dir,
            "synth",
            0x7000_0000_0000,
            &["synth\t0x700000000200\t0x700000000210\tf_700000000200\tlifted_synth_000.ll\tll\tlifted_synth_000.ll\n"
                .to_string()],
        )
        .unwrap();

        let text = std::fs::read_to_string(dir.join("addr-map.tsv")).unwrap();
        assert_eq!(
            text,
            concat!(
                "# skyward-addr-map v1\n",
                "# base\tmain\t0x700000000000\n",
                "# base\tsynth\t0x700000000000\n",
                "main\t0x700000000100\t0x700000000110\tf_700000000100\tlifted_main_000.ll\tll\tlifted_main_000.ll\n",
                "synth\t0x700000000200\t0x700000000210\tf_700000000200\tlifted_synth_000.ll\tll\tlifted_synth_000.ll\n",
            ),
            "stale synth row replaced, main kept, sorted by (module, guest_lo)"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sym_lookup() {
        const BASE: u64 = 0x7000_0000_0000;
        let text = concat!(
            "# skyward-addr-map v1\n",
            "# base\tmain\t0x700000000000\n",
            "main\t0x700000000100\t0x700000000110\tf_700000000100\tlifted_main_000.ll\tll\tlifted_main_000.ll\n",
            "main\t0x700000000110\t0x700000000120\tf_700000000110\tmain_000.c\tc\tmain_000.c\n",
        );
        let map = parse_addr_map(text).unwrap();
        assert_eq!(lookup_row(&map, BASE + 0x104), Some(0));
        assert_eq!(lookup_row(&map, BASE + 0x110), Some(1));
        assert_eq!(lookup_row(&map, 0x9999), None);

        // No NSO reachable from this map path: names fall back to the
        // map's symbol column, delta relative to the function entry.
        let lines =
            sym_lines(&map, Path::new("missing/addr-map.tsv"), &[BASE + 0x104, BASE + 0x110, 0x9999], 0, &|s: &str| {
                s.to_string()
            });
        assert_eq!(
            lines,
            vec![
                "700000000104: main+104  f_700000000100+4".to_string(),
                "700000000110: main+110  f_700000000110+0".to_string(),
                "9999: ?".to_string(),
            ]
        );
    }

    #[test]
    fn parse_sym_args_shape() {
        let args = parse_sym_args(&argv(&["0x700000000104", "700000000110", "--dis", "2", "--map", "m.tsv"])).unwrap();
        assert_eq!(args.addrs, vec![0x7000_0000_0104, 0x7000_0000_0110]);
        assert_eq!(args.dis, 2);
        assert_eq!(args.map, PathBuf::from("m.tsv"));
        assert!(parse_sym_args(&argv(&[])).is_err());
        assert!(parse_sym_args(&argv(&["--dis"])).is_err());
        assert!(parse_sym_args(&argv(&["nothex"])).is_err());
        assert!(parse_sym_args(&argv(&["0x10", "--bogus"])).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn sym_uses_nso_names_and_dis() {
        const BASE: u64 = 0x7000_0000_0000;
        const BL_NEXT: u32 = 0x9400_0004; // bl BASE+0x110, from BASE+0x100
        const ADD_IMM: u32 = 0x9100_0420;
        const RET: u32 = 0xD65F_03C0;

        let dir = std::env::temp_dir().join(format!("skywardgen-sym-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let exefs = dir.join("extracted/exefs");
        std::fs::create_dir_all(&exefs).unwrap();
        // synthetic_nso names its FUNC syms f0 (0x100) and f1 (0x110).
        std::fs::write(exefs.join("synth"), synthetic_nso(&[(0x100, BL_NEXT, RET), (0x110, ADD_IMM, RET)])).unwrap();
        let generated = dir.join("generated");
        std::fs::create_dir_all(&generated).unwrap();
        let map_path = generated.join("addr-map.tsv");
        let text = concat!(
            "# skyward-addr-map v1\n",
            "# base\tsynth\t0x700000000000\n",
            "synth\t0x700000000100\t0x700000000110\tf_700000000100\tlifted_synth_000.ll\tll\tlifted_synth_000.ll\n",
            "synth\t0x700000000110\t0x700000000120\tf_700000000110\tlifted_synth_000.ll\tll\tlifted_synth_000.ll\n",
        );
        let map = parse_addr_map(text).unwrap();

        // NSO found beside the map (<map-dir>/../extracted/exefs/<mod>):
        // the name comes from the NSO symtab, delta from the sym.
        let lines = sym_lines(&map, &map_path, &[BASE + 0x100], 2, &|s: &str| s.to_string());
        assert_eq!(lines[0], "700000000100: synth+100  f0+0");
        assert!(
            lines[1].starts_with("    700000000100: bl") && lines[1].contains("; f1"),
            "bl dis line with target annotation: {:?}",
            lines[1]
        );
        assert!(lines[2].contains(": ret"), "ret dis line: {:?}", lines[2]);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
