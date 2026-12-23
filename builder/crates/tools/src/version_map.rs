//! Map the game-address tables of one game version onto another build of the game's main program.
//!
//! Usage:
//!   skytools version-map OLD_GAME NEW_GAME [--from v1_0_0] [--to v1_0_1] [--check]
//!
//! OLD_GAME / NEW_GAME: folders with the extracted game files (exefs/main, exefs/sdk) of the version the tables exist for
//! and of the new one; their main build IDs must be the ones runtime/game_addresses/versions.h lists for --from / --to.
//! Writes runtime/game_addresses/patches_<to>.h and runtime_<to>.h from the <from> tables (same names, same layout, same
//! comments), or with --check only compares them with the files there. Nothing from the game files is written: only
//! addresses.
//!
//! How an address is mapped (anything else is an error, to be looked at by hand):
//! - code: the functions of both builds (exception-table entries, symbols, relative relocations, call targets) are
//!   compared with their pc-relative immediates masked and aligned in address order. An address inside a function that is
//!   identical in both builds moves with that function; one inside a changed function is refused.
//! - read-only data: kept when the bytes around it are identical in both builds and the segment starts at the same place.
//! - data / bss: kept when both segments have the same place and size.
//! - sdk addresses: kept when the sdk is byte-identical. Values outside the modules (limits, sizes) are copied.
//! - 0: the <from> build has no such address (found on the newer build only); the committed <to> value is kept as it is.
//!
//! Then check the result with `cargo test -p skyward-repotests --test game_addresses -- --ignored` (SKYWARD_GAME_<KEY>).

use regex::Regex;
use sha2::{Digest, Sha256};
use skyward_image::NsoImage;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};

const MAIN_BASE: u64 = 0x7000000000;
const SDK_BASE: u64 = 0x7040000000;
const RODATA_WINDOW: u64 = 32; // bytes on each side of a read-only data address that must match
const R_AARCH64_RELATIVE: u32 = 1027;

fn sext(v: u64, bits: u32) -> i64 {
    if v & (1 << (bits - 1)) != 0 {
        v as i64 - (1i64 << bits)
    } else {
        v as i64
    }
}

struct Nso {
    img: NsoImage,
    text: (u64, u64),
    rodata: (u64, u64),
    data: (u64, u64),
    size: u64,
}

fn load_nso(path: &Path) -> Result<Nso, String> {
    let img = NsoImage::load(path, "main", 0).map_err(|e| format!("{}: {e:?}", path.display()))?;
    let raw = std::fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let u32_at = |o: usize| u32::from_le_bytes(raw[o..o + 4].try_into().unwrap()) as u64;
    let seg = |i: usize| (u32_at(0x10 + i * 0x10 + 4), u32_at(0x10 + i * 0x10 + 8)); // (memory offset, decompressed size)
    let (text, rodata, data) = (seg(0), seg(1), seg(2));
    let size = img.image.len() as u64;
    Ok(Nso { img, text: (img_text(&text), text.1), rodata, data, size })
}
fn img_text(t: &(u64, u64)) -> u64 {
    t.0
}

fn text_words(n: &Nso) -> Vec<u32> {
    let (lo, len) = (n.text.0 as usize, n.text.1 as usize);
    n.img.image[lo..lo + len].as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes(*c)).collect()
}

fn function_starts(n: &Nso) -> (Vec<u64>, Vec<u32>) {
    let (lo, hi) = (n.text.0, n.text.0 + n.text.1);
    let ok = |a: u64| lo <= a && a < hi && a.is_multiple_of(4);
    let mut s: BTreeSet<u64> = skyward_lift::eh_frame_starts(&n.img).into_iter().filter(|a| ok(*a)).collect();
    for sym in &n.img.syms {
        if sym.shndx != 0 && (sym.info & 0xF) == 2 && ok(sym.value) {
            s.insert(sym.value);
        }
    }
    for r in &n.img.relocs {
        if r.typ == R_AARCH64_RELATIVE && r.addend >= 0 && ok(r.addend as u64) {
            s.insert(r.addend as u64);
        }
    }
    let words = text_words(n);
    for (i, w) in words.iter().enumerate() {
        if (w & 0xFC000000) == 0x94000000 {
            // BL
            let t = (lo as i64 + i as i64 * 4 + sext((w & 0x3FFFFFF) as u64, 26) * 4) as u64;
            if ok(t) {
                s.insert(t);
            }
        }
    }
    (s.into_iter().collect(), words)
}

/// (mask without the immediate, target) of a pc-relative instruction, else None.
#[expect(clippy::if_same_then_else, reason = "one arm per instruction class (B.cond, CBZ/CBNZ share the imm19 layout)")]
fn pc_relative(w: u32, pc: u64) -> Option<(u32, u64)> {
    let pc = pc as i64;
    let w64 = w as u64;
    let r = if (w & 0x7C000000) == 0x14000000 {
        (0xFC000000, pc + sext(w64 & 0x3FFFFFF, 26) * 4)
    }
    // B / BL
    else if (w & 0xFF000010) == 0x54000000 {
        (0xFF00001F, pc + sext((w64 >> 5) & 0x7FFFF, 19) * 4)
    }
    // B.cond
    else if (w & 0x7E000000) == 0x34000000 {
        (0xFF00001F, pc + sext((w64 >> 5) & 0x7FFFF, 19) * 4)
    }
    // CBZ / CBNZ
    else if (w & 0x7E000000) == 0x36000000 {
        (0xFFF8001F, pc + sext((w64 >> 5) & 0x3FFF, 14) * 4)
    }
    // TBZ / TBNZ
    else if (w & 0x9F000000) == 0x10000000 {
        (0x9F00001F, pc + sext(((w64 >> 5) & 0x7FFFF) << 2 | ((w64 >> 29) & 3), 21))
    }
    // ADR
    else if (w & 0x9F000000) == 0x90000000 {
        (0x9F00001F, (pc & !0xFFF) + (sext(((w64 >> 5) & 0x7FFFF) << 2 | ((w64 >> 29) & 3), 21) << 12))
    }
    // ADRP
    else if (w & 0x3B000000) == 0x18000000 {
        (0xFF00001F, pc + sext((w64 >> 5) & 0x7FFFF, 19) * 4)
    }
    // LDR (literal)
    else {
        return None;
    };
    Some((r.0, r.1 as u64))
}

/// A hash of a function's code that ignores where it and what it refers to are (internal branches kept).
fn signature(words: &[u32], lo: u64, a: u64, end: u64) -> String {
    let (mut out, mut adrp): (Vec<u32>, BTreeSet<u32>) = (Vec::new(), BTreeSet::new());
    let mut pc = a;
    while pc < end {
        let w = words[((pc - lo) / 4) as usize];
        if let Some((mask, t)) = pc_relative(w, pc) {
            if (w & 0x9F000000) == 0x90000000 {
                adrp.insert(w & 31);
                out.push(w & mask);
            } else {
                out.push(if a <= t && t < end { w } else { w & mask });
            }
            pc += 4;
            continue;
        }
        // the low 12 bits that go with an ADRP (ADD immediate, LDR/STR unsigned offset)
        if ((w & 0x7F800000) == 0x11000000 || (w & 0x3B000000) == 0x39000000) && adrp.contains(&((w >> 5) & 31)) {
            out.push(w & 0xFFC003FF);
        } else {
            out.push(w);
        }
        pc += 4;
    }
    let bytes: Vec<u8> = out.iter().flat_map(|w| w.to_le_bytes()).collect();
    Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect()
}

fn functions(n: &Nso) -> (Vec<u64>, Vec<(u64, String)>) {
    let (starts, words) = function_starts(n);
    let (lo, hi) = (n.text.0, n.text.0 + n.text.1);
    let sigs = starts
        .iter()
        .enumerate()
        .map(|(i, &a)| {
            let next = starts.get(i + 1).copied().unwrap_or(hi);
            (next.min(hi) - a, signature(&words, lo, a, next))
        })
        .collect();
    (starts, sigs)
}

/// The matching blocks of Python's `difflib.SequenceMatcher(None, a, b, autojunk=False)`: (i, j, size) in order.
#[expect(clippy::needless_range_loop, reason = "difflib's longest-match loop, indices as in the original")]
fn matching_blocks<T: Eq + std::hash::Hash>(a: &[T], b: &[T]) -> Vec<(usize, usize, usize)> {
    let mut b2j: HashMap<&T, Vec<usize>> = HashMap::new();
    for (j, x) in b.iter().enumerate() {
        b2j.entry(x).or_default().push(j);
    }
    let longest = |alo: usize, ahi: usize, blo: usize, bhi: usize| -> (usize, usize, usize) {
        let (mut besti, mut bestj, mut bestsize) = (alo, blo, 0usize);
        let mut j2len: HashMap<usize, usize> = HashMap::new();
        for i in alo..ahi {
            let mut newj2len: HashMap<usize, usize> = HashMap::new();
            if let Some(js) = b2j.get(&a[i]) {
                for &j in js {
                    if j < blo {
                        continue;
                    }
                    if j >= bhi {
                        break;
                    }
                    let k = j2len.get(&j.wrapping_sub(1)).copied().unwrap_or(0) + 1;
                    newj2len.insert(j, k);
                    if k > bestsize {
                        besti = i + 1 - k;
                        bestj = j + 1 - k;
                        bestsize = k;
                    }
                }
            }
            j2len = newj2len;
        }
        while besti > alo && bestj > blo && a[besti - 1] == b[bestj - 1] {
            besti -= 1;
            bestj -= 1;
            bestsize += 1;
        }
        while besti + bestsize < ahi && bestj + bestsize < bhi && a[besti + bestsize] == b[bestj + bestsize] {
            bestsize += 1;
        }
        (besti, bestj, bestsize)
    };
    let mut queue = vec![(0usize, a.len(), 0usize, b.len())];
    let mut blocks = Vec::new();
    while let Some((alo, ahi, blo, bhi)) = queue.pop() {
        let (i, j, k) = longest(alo, ahi, blo, bhi);
        if k > 0 {
            blocks.push((i, j, k));
            if alo < i && blo < j {
                queue.push((alo, i, blo, j));
            }
            if i + k < ahi && j + k < bhi {
                queue.push((i + k, ahi, j + k, bhi));
            }
        }
    }
    blocks.sort();
    blocks
}

struct Mapper {
    a: Nso,
    b: Nso,
    sdk_same: bool,
    starts_a: Vec<u64>,
    starts_b: Vec<u64>,
    same: HashMap<u64, u64>,
    changed: Vec<u64>,
}

fn low12(w: u32, rd: u32) -> Option<u64> {
    if (w >> 5) & 31 != rd {
        return None;
    }
    if (w & 0x7FC00000) == 0x11000000 {
        return Some(((w >> 10) & 0xFFF) as u64);
    } // ADD (immediate, no shift)
    if (w & 0x3B000000) == 0x39000000 {
        // LDR / STR (unsigned offset); q registers: 16 bytes
        let scale = if (w >> 26 & 1) == 1 && (w >> 23 & 1) == 1 { 4 } else { w >> 30 };
        return Some((((w >> 10) & 0xFFF) as u64) << scale);
    }
    None
}

impl Mapper {
    fn new(old_dir: &Path, new_dir: &Path) -> Result<Mapper, String> {
        let a = load_nso(&old_dir.join("exefs/main"))?;
        let b = load_nso(&new_dir.join("exefs/main"))?;
        let sdk: Vec<PathBuf> = [old_dir, new_dir].iter().map(|d| d.join("exefs/sdk")).collect();
        let sdk_same = sdk.iter().all(|p| p.exists())
            && std::fs::read(&sdk[0]).map_err(|e| e.to_string())?
                == std::fs::read(&sdk[1]).map_err(|e| e.to_string())?;
        let (starts_a, sa) = functions(&a);
        let (starts_b, sb) = functions(&b);
        let mut same = HashMap::new();
        for (i, j, k) in matching_blocks(&sa, &sb) {
            for d in 0..k {
                same.insert(starts_a[i + d], starts_b[j + d]);
            }
        }
        let changed = starts_a.iter().copied().filter(|f| !same.contains_key(f)).collect();
        Ok(Mapper { a, b, sdk_same, starts_a, starts_b, same, changed })
    }

    fn func_of(&self, off: u64) -> u64 {
        let i = self.starts_a.partition_point(|&s| s <= off);
        self.starts_a[i - 1]
    }

    /// (new value, how) or (None, why not).
    fn map(&self, value: u64) -> (Option<u64>, String) {
        let (a, b) = (&self.a, &self.b);
        if (SDK_BASE..SDK_BASE + 0x4000000).contains(&value) {
            return if self.sdk_same {
                (Some(value), "sdk: identical".into())
            } else {
                (None, "sdk: the sdk differs".into())
            };
        }
        if value < MAIN_BASE || value - MAIN_BASE >= a.size {
            return (Some(value), "not inside main: copied".into());
        }
        let o = value - MAIN_BASE;
        if a.text.0 <= o && o < a.text.0 + a.text.1 {
            let f = self.func_of(o);
            let Some(&nf) = self.same.get(&f) else {
                return (None, format!("code: inside the changed function main+{f:#x}"));
            };
            let d = nf as i64 - f as i64;
            return (
                Some((value as i64 + d) as u64),
                format!(
                    "code: identical function{}",
                    if d != 0 {
                        format!(", moved {}{:#x}", if d < 0 { "-" } else { "+" }, d.abs())
                    } else {
                        String::new()
                    }
                ),
            );
        }
        if a.rodata.0 <= o && o < a.rodata.0 + a.rodata.1 {
            if a.rodata.0 != b.rodata.0 {
                return (None, "rodata: the segment moved".into());
            }
            let lo = a.rodata.0.max(o.saturating_sub(RODATA_WINDOW));
            let hi = (a.rodata.0 + a.rodata.1).min(o + RODATA_WINDOW);
            let (lo, hi) = (lo as usize, hi as usize);
            if a.img.image[lo..hi.min(a.img.image.len())] != b.img.image[lo..hi.min(b.img.image.len())] {
                return (None, "rodata: the bytes around it differ".into());
            }
            return (Some(value), "rodata: identical".into());
        }
        if (a.data, a.size) == (b.data, b.size) && a.data.0 <= o {
            return (Some(value), "data/bss: same layout".into());
        }
        if let Some(new) = self.data_by_reference(o) {
            return (Some(MAIN_BASE + new), "data/bss: where identical code refers to it".into());
        }
        (None, "data/bss: the layout differs, and no identical code refers to it alike".into())
    }

    /// The new offset of the data at main+o that identical functions reach by ADRP + a low-12 offset (ADD, or a load /
    /// store's unsigned offset) within 8 instructions: what the same instructions reach in the new build, when every such
    /// reference agrees. Else None.
    fn data_by_reference(&self, o: u64) -> Option<u64> {
        let (wa, wb) = (text_words(&self.a), text_words(&self.b));
        let mut found: BTreeSet<u64> = BTreeSet::new();
        for (i, &w) in wa.iter().enumerate() {
            if (w & 0x9F000000) != 0x90000000 || pc_relative(w, i as u64 * 4).unwrap().1 != (o & !0xFFF) {
                continue;
            }
            let f = self.func_of(i as u64 * 4);
            let Some(&nf) = self.same.get(&f) else { continue };
            let j = ((i as i64 * 4 + nf as i64 - f as i64) / 4) as usize;
            for k in 1..9usize {
                let Some(&next) = wa.get(i + k) else { break };
                if low12(next, w & 31) == Some(o & 0xFFF) {
                    let (Some(&wj), Some(&wjk)) = (wb.get(j), wb.get(j + k)) else { break };
                    found.insert(pc_relative(wj, j as u64 * 4).unwrap().1 + low12(wjk, w & 31).unwrap_or(0));
                    break;
                }
            }
        }
        if found.len() == 1 {
            found.into_iter().next()
        } else {
            None
        }
    }
}

fn load_table(path: &Path) -> Result<Vec<(String, u64)>, String> {
    let re = Regex::new(r"^GA_ADDR\(([A-Z][A-Z0-9_]*),\s+(0x[0-9a-f]+)\)$").unwrap();
    let mut out: Vec<(String, u64)> = Vec::new();
    for line in std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?.lines() {
        if !line.starts_with("GA_ADDR") {
            continue;
        }
        let m = re
            .captures(line)
            .filter(|m| !out.iter().any(|(n, _)| n == &m[1]))
            .ok_or_else(|| format!("Invalid or duplicate game-address definition: {line}"))?;
        out.push((m[1].to_string(), u64::from_str_radix(&m[2][2..], 16).unwrap()));
    }
    if out.is_empty() {
        return Err("Empty game-address table".into());
    }
    Ok(out)
}

/// {key: (label, build ID as 40 upper-case hex digits)} from versions.h, in file order.
fn load_versions(path: &Path) -> Result<Vec<(String, String, String)>, String> {
    let re = Regex::new(r#"^GA_VERSION\((v\d+_\d+_\d+),\s+"([^"]+)",\s+"([0-9A-F]{40})"\)$"#).unwrap();
    let mut out: Vec<(String, String, String)> = Vec::new();
    for line in std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?.lines() {
        if !line.starts_with("GA_VERSION") {
            continue;
        }
        let m = re
            .captures(line)
            .filter(|m| !out.iter().any(|(k, _, _)| k == &m[1]))
            .ok_or_else(|| format!("Invalid or duplicate game version: {line}"))?;
        out.push((m[1].to_string(), m[2].to_string(), m[3].to_string()));
    }
    if out.is_empty() {
        return Err("No game versions".into());
    }
    Ok(out)
}

/// The version key for a main build ID (hex, any case; trailing zero bytes are trimmed by the loader).
fn version_for_build_id(versions: &[(String, String, String)], build_id: &str) -> Result<String, String> {
    let want = build_id.to_uppercase();
    let padded = format!("{want:0<64}");
    for (key, _, bid) in versions {
        if padded[..40] == *bid && padded[40..].trim_matches('0').is_empty() {
            return Ok(key.clone());
        }
    }
    let supported =
        versions.iter().map(|(_, label, bid)| format!("{label} ({})", &bid[..16])).collect::<Vec<_>>().join(", ");
    Err(format!(
        "These game files are an unsupported version of the game (main build ID {}). Supported: {supported}.",
        if want.is_empty() { "missing".to_string() } else { want.chars().take(16).collect() }
    ))
}

fn map_header(
    text: &str,
    values: &[(String, u64)],
    mapper: &Mapper,
    label: &str,
    kept: Option<&[(String, u64)]>,
) -> Result<(String, Vec<String>), String> {
    let addr = Regex::new(r"^(GA_ADDR\(([A-Z][A-Z0-9_]*),\s+)(0x[0-9a-f]+)\)$").unwrap();
    let la = Regex::new(r"^// Link's Awakening [^:]+:").unwrap();
    let ss = Regex::new(r"^// SS [^:]+'s tables:").unwrap();
    let (mut lines, mut notes) = (Vec::new(), Vec::new());
    for line in text.lines() {
        let mut line = line.to_string();
        if let Some(m) = addr.captures(&line) {
            let old = values.iter().find(|(n, _)| n == &m[2]).map(|(_, v)| *v).ok_or("name missing from the table")?;
            if old == 0 {
                let own = kept.and_then(|k| k.iter().find(|(n, _)| n == &m[2]).map(|(_, v)| *v)).unwrap_or(0);
                line = format!("{}{:#0width$x})", &m[1], own, width = m[3].len());
                lines.push(line);
                continue;
            }
            let (new, how) = mapper.map(old);
            let Some(new) = new else {
                return Err(format!("GA_{} ({old:#x}) does not map: {how}. Find it by hand.", &m[2]));
            };
            if new != old {
                notes.push(format!("  GA_{:<32} {old:#x} -> {new:#x}  ({how})", &m[2]));
            }
            line = format!("{}{:#0width$x})", &m[1], new, width = m[3].len());
        } else if line.starts_with("// Link's Awakening ") {
            line = la.replace(&line, format!("// Link's Awakening {label}:").as_str()).into_owned();
        } else if line.starts_with("// SS ") {
            line = ss.replace(&line, format!("// SS {label}'s tables:").as_str()).into_owned();
        }
        lines.push(line);
    }
    Ok((lines.join("\n") + "\n", notes))
}

pub fn main(args: &[String]) -> Result<(), String> {
    let (mut pos, mut src, mut dst, mut check) = (Vec::new(), "v1_0_0".to_string(), "v1_0_1".to_string(), false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--from" => src = it.next().ok_or("--from needs a value")?.clone(),
            "--to" => dst = it.next().ok_or("--to needs a value")?.clone(),
            "--check" => check = true,
            _ => pos.push(PathBuf::from(a)),
        }
    }
    if pos.len() != 2 {
        return Err("usage: skytools version-map OLD_GAME NEW_GAME [--from v1_0_0] [--to v1_0_1] [--check]".into());
    }
    let (old_game, new_game) = (&pos[0], &pos[1]);
    let table_dir =
        PathBuf::from(std::env::var("SKYWARD_ROOT").unwrap_or_else(|_| ".".into())).join("runtime/game_addresses");
    let versions = load_versions(&table_dir.join("versions.h"))?;
    for (key, folder) in [(&src, old_game), (&dst, new_game)] {
        let n = NsoImage::load(&folder.join("exefs/main"), "main", 0)
            .map_err(|e| format!("{}: {e:?}", folder.display()))?;
        if version_for_build_id(&versions, &n.build_id.to_uppercase())? != *key {
            let label = versions.iter().find(|v| &v.0 == key).map(|v| v.1.clone()).unwrap_or_default();
            return Err(format!(
                "{}: main build ID {} is not {key} ({label})",
                folder.display(),
                n.build_id.chars().take(16).collect::<String>()
            ));
        }
    }
    let mapper = Mapper::new(old_game, new_game)?;
    println!(
        "{} / {} functions, {} identical, changed: {}",
        mapper.starts_a.len(),
        mapper.starts_b.len(),
        mapper.same.len(),
        if mapper.changed.is_empty() {
            "none".to_string()
        } else {
            mapper.changed.iter().map(|f| format!("main+{f:#x}")).collect::<Vec<_>>().join(", ")
        }
    );
    let dst_label = versions
        .iter()
        .find(|v| v.0 == dst)
        .map(|v| v.1.clone())
        .ok_or_else(|| format!("Unknown game version {dst}"))?;
    let mut stale = Vec::new();
    for kind in ["patches", "runtime"] {
        let src_path = table_dir.join(format!("{kind}_{src}.h"));
        let values = load_table(&src_path)?;
        let dst_path = table_dir.join(format!("{kind}_{dst}.h"));
        let kept = if dst_path.exists() { Some(load_table(&dst_path)?) } else { None };
        let (text, notes) = map_header(
            &std::fs::read_to_string(&src_path).map_err(|e| e.to_string())?,
            &values,
            &mapper,
            &dst_label,
            kept.as_deref(),
        )?;
        println!(
            "{}: {} addresses, {} moved",
            dst_path.file_name().unwrap().to_string_lossy(),
            values.len(),
            notes.len()
        );
        for n in &notes {
            println!("{n}");
        }
        if check {
            if !dst_path.exists() || std::fs::read_to_string(&dst_path).map_err(|e| e.to_string())? != text {
                stale.push(dst_path.file_name().unwrap().to_string_lossy().into_owned());
            }
        } else {
            std::fs::write(&dst_path, text).map_err(|e| e.to_string())?;
        }
    }
    if !stale.is_empty() {
        return Err(format!("Out of date: {} (run without --check)", stale.join(", ")));
    }
    Ok(())
}
