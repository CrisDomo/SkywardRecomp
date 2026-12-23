//! Deep per-archive mod audit: opens one `.arc.LZ` (or plain U8 `.arc`), decompresses, lists its entries
//! recursively, scans BRRES texture headers (TEX0) for versions the engine cannot read, and — when a vanilla
//! archive from the player's own extraction is given — diffs the entry list against it.
//!
//! Why: the launcher's C audit cannot cheaply unpack archives on the render thread. This command supplies static
//! entry and TEX0 evidence for curator review; archive differences and texture-name gaps do not prove what rendered
//! incorrectly in game.
//!
//! Player files only: archives come from the player's own extracted game / downloaded mods on their machine.
//! Nothing here downloads, and no game/mod bytes belong in the repo (tests use synthetic fixtures).
use crate::linkle_mod_fix::{lz11_decode, u8_entries};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    Ok,
    Warn,
    Broken,
}

impl Verdict {
    pub fn as_str(self) -> &'static str {
        match self {
            Verdict::Ok => "OK",
            Verdict::Warn => "WARN",
            Verdict::Broken => "BROKEN",
        }
    }
}

/// One leaf entry of an archive, flattened through nested U8 containers.
pub struct FlatEntry {
    pub path: String,
    pub size: usize,
    pub hash: u64,
    /// Entry bytes, retained only for `.brres` entries (the TEX0 scan's input).
    pub brres: Option<Vec<u8>>,
}

const U8_MAGIC: [u8; 4] = [0x55, 0xaa, 0x38, 0x2d];
const MAX_DEPTH: usize = 3;
const TINY_ARCHIVE_BYTES: usize = 128;
/// Issue lines printed per class stay readable; the counts carry the rest.
const MAX_LISTED: usize = 10;

fn flatten(raw: &[u8], prefix: &str, depth: usize, out: &mut Vec<FlatEntry>) -> Result<(), String> {
    for e in u8_entries(raw)? {
        // some packers put every entry under a "." folder; the game finds those files all the same
        let name = e.name.strip_prefix("./").unwrap_or(&e.name);
        let path = if prefix.is_empty() { name.to_owned() } else { format!("{prefix}/{name}") };
        let data = &raw[e.start..e.end];
        if depth < MAX_DEPTH && data.starts_with(&U8_MAGIC) {
            flatten(data, &path, depth + 1, out)?;
        } else {
            let brres = path.ends_with(".brres").then(|| data.to_vec());
            out.push(FlatEntry { path, size: data.len(), hash: archive_fnv64(data), brres });
        }
    }
    Ok(())
}

/// Load one archive file (LZ11-compressed or plain U8) into flattened leaf entries.
pub fn load_archive(path: &Path) -> Result<Vec<FlatEntry>, String> {
    let packed = fs::read(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let raw = if packed.starts_with(&U8_MAGIC) { packed } else { lz11_decode(&packed)? };
    let mut out = Vec::new();
    flatten(&raw, "", 0, &mut out)?;
    Ok(out)
}

fn be32(b: &[u8], p: usize) -> Option<u32> {
    b.get(p..p + 4).map(|s| u32::from_be_bytes([s[0], s[1], s[2], s[3]]))
}

fn be16(b: &[u8], p: usize) -> Option<u16> {
    b.get(p..p + 2).map(|s| u16::from_be_bytes([s[0], s[1]]))
}

fn rel_offset(base: usize, rel: i32) -> Option<usize> {
    if rel >= 0 {
        base.checked_add(rel as usize)
    } else {
        base.checked_sub(rel.unsigned_abs() as usize)
    }
}

fn brres_group(b: &[u8], base: usize) -> Result<Vec<(String, usize)>, String> {
    let total = be32(b, base).ok_or("truncated BRRES group")? as usize;
    let declared = be32(b, base + 4).ok_or("truncated BRRES group")? as usize;
    if total < 0x18 {
        return Err("invalid BRRES group size".into());
    }
    let count = ((total - 0x18) / 0x10).min(declared);
    if count > 100_000 || base.checked_add(total).is_none_or(|e| e > b.len()) {
        return Err("invalid BRRES group bounds".into());
    }
    let mut out = Vec::with_capacity(count);
    for i in 0..count {
        let p = base.checked_add(0x18 + i * 0x10).ok_or("BRRES node overflow")?;
        if be16(b, p) == Some(0xffff) {
            break;
        }
        let name_rel = be32(b, p + 8).ok_or("truncated BRRES node")? as i32;
        let data_rel = be32(b, p + 12).ok_or("truncated BRRES node")? as i32;
        let name_at = rel_offset(base, name_rel).ok_or("BRRES name offset overflow")?;
        let name_tail = b.get(name_at..).ok_or("BRRES name outside file")?;
        let end = name_tail.iter().position(|x| *x == 0).ok_or("unterminated BRRES name")?;
        let name = String::from_utf8_lossy(&name_tail[..end]).into_owned();
        let data_at = rel_offset(base, data_rel).ok_or("BRRES data offset overflow")?;
        if data_at >= b.len() {
            return Err("BRRES data outside file".into());
        }
        out.push((name, data_at));
    }
    Ok(out)
}

/// Names and TEX0 versions from BRRES's named Textures(NW4R) resource group.
fn brres_texture_names(b: &[u8]) -> Result<Vec<(String, u32)>, String> {
    if b.get(..4) != Some(b"bres") {
        return Ok(Vec::new());
    }
    let root = be16(b, 12).ok_or("truncated BRRES header")? as usize + 8;
    let top = brres_group(b, root)?;
    let Some((_, group)) = top.iter().find(|(name, _)| name == "Textures(NW4R)") else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for (name, at) in brres_group(b, *group)? {
        if b.get(at..at + 4) != Some(b"TEX0") {
            continue;
        }
        let version = be32(b, at + 8).ok_or("truncated TEX0 header")?;
        out.push((name, version));
    }
    Ok(out)
}

/// Scan BRRES bytes for TEX0 headers. A candidate counts as a real header only if its header length and
/// dimensions are plausible (the same bytes occur inside pixel data); a real header whose version is
/// neither 1 nor 3 is one the engine reads differently than the mod author intended — a missing-texture
/// cause. Returns (real headers found, issue lines).
pub fn tex0_issues(entry: &str, data: &[u8]) -> (usize, Vec<String>) {
    let mut real = 0usize;
    let mut issues = Vec::new();
    for pos in 0..data.len().saturating_sub(3) {
        if &data[pos..pos + 4] != b"TEX0" {
            continue;
        }
        let (Some(hdrlen), Some(dims)) = (be32(data, pos + 4), be32(data, pos + 0x1c)) else {
            continue;
        };
        let (w, h) = (dims >> 16, dims & 0xffff);
        if !(0x40..=0x200).contains(&hdrlen) || w == 0 || h == 0 || w > 8192 || h > 8192 {
            continue; // signature bytes inside pixel data, not a header
        }
        real += 1;
        match be32(data, pos + 8) {
            Some(1) | Some(3) => {}
            other => issues.push(format!("TEX0_VERSION {entry}@{pos:#x}: version {other:?}, engine expects 1 or 3")),
        }
    }
    (real, issues)
}

/// Entry-list diff against vanilla: missing paths and entries whose bytes changed (including same-size edits).
pub fn entry_diff(mods: &[FlatEntry], vanilla: &[FlatEntry]) -> (Vec<String>, Vec<String>) {
    let mine: BTreeMap<&str, &FlatEntry> = mods.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut missing = Vec::new();
    let mut changed = Vec::new();
    for v in vanilla {
        match mine.get(v.path.as_str()) {
            None => missing.push(format!("MISSING_ENTRY {}", v.path)),
            Some(entry) if entry.hash != v.hash => {
                changed.push(format!("ENTRY_CHANGED {} (mod {} bytes, vanilla {} bytes)", v.path, entry.size, v.size))
            }
            _ => {}
        }
    }
    (missing, changed)
}

/// Whether a BRRES leaves texture data to the `.xtx` beside it: the HD game's own models carry 1x1 stand-ins (data at
/// 0x60). A mod model with every texture inside needs no `.xtx`.
fn needs_xtx(brres: &[u8]) -> bool {
    let stand_in = |at: usize| be32(brres, at + 0x10) == Some(0x60) && be32(brres, at + 0x1c) == Some(0x0001_0001);
    let textures = || -> Option<Vec<(String, usize)>> {
        let top = brres_group(brres, be16(brres, 12)? as usize + 8).ok()?;
        brres_group(brres, top.iter().find(|(name, _)| name == "Textures(NW4R)")?.1).ok()
    };
    textures().is_none_or(|t| t.iter().any(|(_, at)| stand_in(*at)))
}

fn missing_is_critical(lines: &[String]) -> bool {
    lines.iter().any(|l| {
        let p = l.strip_prefix("MISSING_ENTRY ").unwrap_or(l).to_ascii_lowercase();
        p.ends_with(".xtx") || p.ends_with(".tpl") || p.ends_with("/stage.brres")
    })
}

fn brres_texture_diff(mods: &[FlatEntry], vanilla: &[FlatEntry]) -> (Vec<String>, Vec<String>) {
    let mine: BTreeMap<&str, &FlatEntry> = mods.iter().map(|e| (e.path.as_str(), e)).collect();
    let mut missing = Vec::new();
    let mut bad_versions = Vec::new();
    for v in vanilla {
        let Some(vbytes) = &v.brres else {
            continue;
        };
        let Some(m) = mine.get(v.path.as_str()) else {
            continue;
        };
        let Some(mbytes) = &m.brres else {
            continue;
        };
        let (Ok(vtex), Ok(mtex)) = (brres_texture_names(vbytes), brres_texture_names(mbytes)) else {
            continue;
        };
        if vtex.is_empty() || mtex.is_empty() {
            continue;
        }
        let m_by_name: BTreeMap<&str, u32> = mtex.iter().map(|(n, ver)| (n.as_str(), *ver)).collect();
        for (name, _) in vtex {
            match m_by_name.get(name.as_str()) {
                None => missing.push(format!("MISSING_TEXTURE {}/{}", v.path, name)),
                Some(&got) if !matches!(got, 1 | 3) => {
                    bad_versions.push(format!("TEX0_VERSION {}/{}: unsupported mod v{got}", v.path, name))
                }
                _ => {}
            }
        }
    }
    (missing, bad_versions)
}

pub struct Audit {
    pub verdict: Verdict,
    pub lines: Vec<String>,
}

fn capped(lines: &mut Vec<String>, mut issues: Vec<String>, total_note: &str) {
    let total = issues.len();
    issues.truncate(MAX_LISTED);
    lines.extend(issues);
    if total > MAX_LISTED {
        lines.push(format!("{total_note}: {total} total, first {MAX_LISTED} shown"));
    }
}

/// Audit one mod archive, optionally against its vanilla counterpart.
pub fn audit_archive(path: &Path, vanilla: Option<&Path>) -> Audit {
    let packed_len = fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let entries = match load_archive(path) {
        Ok(e) => e,
        Err(e) => return Audit { verdict: Verdict::Broken, lines: vec![format!("TRUNCATED_OR_UNREADABLE {e}")] },
    };
    let mut lines = Vec::new();
    let mut verdict = Verdict::Ok;
    if entries.is_empty() {
        return Audit { verdict: Verdict::Broken, lines: vec!["EMPTY_ARCHIVE no entries".into()] };
    }
    if packed_len < TINY_ARCHIVE_BYTES as u64 {
        verdict = Verdict::Warn;
        lines.push(format!("TINY_ARCHIVE {packed_len} bytes (under {TINY_ARCHIVE_BYTES})"));
    }
    let mut tex0_bad = Vec::new();
    let mut tex0_real = 0usize;
    for e in &entries {
        if let Some(data) = &e.brres {
            let (real, mut bad) = tex0_issues(&e.path, data);
            tex0_real += real;
            tex0_bad.append(&mut bad);
        }
    }
    lines.push(format!("INFO entries={} tex0_headers={tex0_real}", entries.len()));
    if !tex0_bad.is_empty() {
        verdict = Verdict::Broken;
        capped(&mut lines, tex0_bad, "TEX0_VERSION");
    }
    if let Some(vp) = vanilla {
        match load_archive(vp) {
            Ok(vanilla_entries) => {
                let (mut missing, changed) = entry_diff(&entries, &vanilla_entries);
                missing.retain(|l| {
                    let model = l.strip_prefix("MISSING_ENTRY ").and_then(|p| p.strip_suffix(".xtx"));
                    let sibling = model.and_then(|m| entries.iter().find(|e| e.path == format!("{m}.brres")));
                    sibling.and_then(|e| e.brres.as_deref()).is_none_or(needs_xtx)
                });
                if !missing.is_empty() {
                    if missing_is_critical(&missing) {
                        verdict = Verdict::Broken;
                    } else if verdict == Verdict::Ok {
                        verdict = Verdict::Warn;
                    }
                    capped(&mut lines, missing, "MISSING_ENTRY");
                }
                if !changed.is_empty() {
                    if verdict == Verdict::Ok {
                        verdict = Verdict::Warn;
                    }
                    lines.push(format!(
                        "INFO whole-archive replacement: {} entr{} changed vs vanilla — visual check required",
                        changed.len(),
                        if changed.len() == 1 { "y" } else { "ies" }
                    ));
                    capped(&mut lines, changed, "ENTRY_CHANGED");
                }
                let (missing_textures, bad_tex0) = brres_texture_diff(&entries, &vanilla_entries);
                if !missing_textures.is_empty() {
                    if verdict == Verdict::Ok {
                        verdict = Verdict::Warn;
                    }
                    capped(&mut lines, missing_textures, "MISSING_TEXTURE");
                }
                if !bad_tex0.is_empty() {
                    verdict = Verdict::Broken;
                    capped(&mut lines, bad_tex0, "TEX0_VERSION");
                }
            }
            Err(e) => lines.push(format!("INFO vanilla archive unreadable ({e}); entry diff skipped")),
        }
    }
    Audit { verdict, lines }
}

fn archive_fnv64(bytes: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for b in bytes {
        h ^= *b as u64;
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn line_is_critical_missing(line: &str) -> bool {
    let Some((_, p)) = line.split_once("MISSING_ENTRY ") else {
        return false;
    };
    let p = p.to_ascii_lowercase();
    p.ends_with(".xtx") || p.ends_with(".tpl") || p.ends_with("/stage.brres")
}

fn issue_class(audit: &Audit) -> &'static str {
    if audit.lines.iter().any(|l| line_is_critical_missing(l)) {
        "missing_texture_entry"
    } else if audit.lines.iter().any(|l| l.contains("MISSING_TEXTURE")) {
        "brres_texture_name_missing"
    } else if audit.lines.iter().any(|l| l.contains("TEX0_VERSION")) {
        "tex0_version"
    } else if audit.lines.iter().any(|l| l.contains("TRUNCATED_OR_UNREADABLE")) {
        "corrupt_archive"
    } else if audit.lines.iter().any(|l| l.contains("MISSING_FILE")) {
        "missing_file"
    } else if audit.lines.iter().any(|l| l.contains("MISSING_MANIFEST_FILES")) {
        "missing_manifest"
    } else if audit.lines.iter().any(|l| l.contains("MISSING_MOD_ROOT")) {
        "missing_mod_root"
    } else if audit.lines.iter().any(|l| l.contains("INVALID_MANIFEST_PATH")) {
        "invalid_manifest_path"
    } else if audit.lines.iter().any(|l| l.contains("EMPTY_MOD")) {
        "empty_mod"
    } else if audit.lines.iter().any(|l| l.contains("MISSING_ENTRY")) {
        "missing_archive_entry"
    } else if audit.lines.iter().any(|l| l.contains("ENTRY_CHANGED")) {
        "archive_diff"
    } else if audit.verdict == Verdict::Warn {
        "review_needed"
    } else {
        "none"
    }
}

fn primary_reason(audit: &Audit) -> String {
    let critical_missing = audit.lines.iter().find(|l| line_is_critical_missing(l));
    let line = critical_missing
        .or_else(|| audit.lines.iter().find(|l| l.contains("TRUNCATED_OR_UNREADABLE")))
        .or_else(|| audit.lines.iter().find(|l| l.contains("TEX0_VERSION")))
        .or_else(|| {
            audit.lines.iter().find(|l| {
                l.contains("MISSING_MANIFEST_FILES") || l.contains("MISSING_MOD_ROOT") || l.contains("MISSING_FILE")
            })
        })
        .or_else(|| audit.lines.iter().find(|l| l.contains("INVALID_MANIFEST_PATH") || l.contains("EMPTY_MOD")))
        .or_else(|| audit.lines.iter().find(|l| l.contains("MISSING_ENTRY")))
        .or_else(|| audit.lines.iter().find(|l| l.contains("MISSING_TEXTURE")))
        .or_else(|| audit.lines.iter().find(|l| l.contains("CHANGED_SINCE_AUDIT")))
        .or_else(|| audit.lines.iter().find(|l| l.contains("ENTRY_CHANGED")));
    line.map(|l| l.chars().take(180).collect())
        .unwrap_or_else(|| "clean static structure; visual game test not implied".into())
}

fn write_curator_values(audit: &mut Audit, hash: u64, bytes: u64, hash_key: &str, out: &Path) -> Result<(), String> {
    let prefix = format!("{hash_key}=");
    let old = fs::read_to_string(out)
        .ok()
        .and_then(|s| s.lines().find_map(|l| l.strip_prefix(&prefix).and_then(|v| u64::from_str_radix(v, 16).ok())));
    if let Some(previous) = old.filter(|v| *v != hash) {
        if audit.verdict == Verdict::Ok {
            audit.verdict = Verdict::Warn;
        }
        audit.lines.push(format!("CHANGED_SINCE_AUDIT previous={previous:016x} current={hash:016x}"));
    }
    let reason = primary_reason(audit);
    let class = issue_class(audit);
    let seconds = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock: {e}"))?
        .as_secs();
    if let Some(parent) = out.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| format!("{}: {e}", parent.display()))?;
    }
    let record = format!("{} {reason}\naudited_at_unix={seconds}\ndecision=review\nissue_class={class}\n{hash_key}={hash:016x}\nsource_bytes={bytes}\n", audit.verdict.as_str());
    fs::write(out, record).map_err(|e| format!("{}: {e}", out.display()))
}

fn safe_relative(s: &str) -> bool {
    !s.is_empty() && Path::new(s).components().all(|c| matches!(c, std::path::Component::Normal(_)))
}

fn audit_mod(root: &Path, name: &str, vanilla_root: &Path) -> (Audit, u64, u64) {
    let manifest = root.join("mods/manifests").join(format!("{name}.files"));
    let text = match fs::read_to_string(&manifest) {
        Ok(t) => t,
        Err(e) => {
            return (
                Audit {
                    verdict: Verdict::Broken,
                    lines: vec![format!("MISSING_MANIFEST_FILES {}: {e}", manifest.display())],
                },
                0,
                0,
            )
        }
    };
    let title = "01002DA013484000";
    let bases = [
        root.join("load").join(title).join(name).join("romfs"),
        root.join("load").join(title).join(format!("off_{name}")).join("romfs"),
        root.join("load").join(title).join(format!("{name}.disabled")).join("romfs"),
        root.join("mods").join(name).join("romfs"),
        root.join("mods").join(format!("off_{name}")).join("romfs"),
    ];
    let Some(base) = bases.iter().find(|p| p.is_dir()).cloned() else {
        return (Audit { verdict: Verdict::Broken, lines: vec![format!("MISSING_MOD_ROOT {name}")] }, 0, 0);
    };
    let mut audit = Audit { verdict: Verdict::Ok, lines: Vec::new() };
    let mut hash = 0xcbf29ce484222325u64;
    let mut bytes_total = 0u64;
    let mut files = 0usize;
    let mut archives = 0usize;
    for rel in text.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if !safe_relative(rel) {
            audit.verdict = Verdict::Broken;
            audit.lines.push(format!("INVALID_MANIFEST_PATH {rel}"));
            continue;
        }
        let path = base.join(rel);
        let bytes = match fs::read(&path) {
            Ok(b) => b,
            Err(e) => {
                audit.verdict = Verdict::Broken;
                audit.lines.push(format!("MISSING_FILE {rel}: {e}"));
                continue;
            }
        };
        files += 1;
        bytes_total += bytes.len() as u64;
        for b in rel.as_bytes().iter().chain(bytes.iter()) {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        let vanilla = vanilla_root.join(rel);
        if rel.ends_with(".arc") || rel.ends_with(".arc.LZ") {
            archives += 1;
            let a = audit_archive(&path, vanilla.is_file().then_some(vanilla.as_path()));
            if a.verdict as u8 > audit.verdict as u8 {
                audit.verdict = a.verdict;
            }
            for line in a.lines {
                audit.lines.push(format!("{rel}: {line}"));
            }
        }
    }
    audit.lines.insert(0, format!("INFO files={files} archives={archives} source_bytes={bytes_total}"));
    if files == 0 {
        audit.verdict = Verdict::Broken;
        audit.lines.push("EMPTY_MOD no manifest files found on disk".into());
    } else if archives == 0 && audit.verdict == Verdict::Ok {
        audit.verdict = Verdict::Warn;
        audit.lines.push("NO_ARCHIVES no .arc/.arc.LZ files to inspect; hashes and file presence only".into());
    }
    (audit, hash, bytes_total)
}

pub fn main(args: &[String]) -> Result<(), String> {
    let mut archive: Option<&str> = None;
    let mut mod_name: Option<&str> = None;
    let mut root: Option<&str> = None;
    let mut vanilla: Option<&str> = None;
    let mut vanilla_root: Option<&str> = None;
    let mut curator_out: Option<&str> = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--root" => {
                i += 1;
                root = Some(args.get(i).ok_or("--root needs a path")?);
            }
            "--mod" => {
                i += 1;
                mod_name = Some(args.get(i).ok_or("--mod needs an installed mod name")?);
            }
            "--vanilla" => {
                i += 1;
                vanilla = Some(args.get(i).ok_or("--vanilla needs a path")?);
            }
            "--vanilla-root" => {
                i += 1;
                vanilla_root = Some(args.get(i).ok_or("--vanilla-root needs a romfs folder")?);
            }
            "--curator-out" => {
                i += 1;
                curator_out = Some(args.get(i).ok_or("--curator-out needs a path")?);
            }
            other if !other.starts_with("--") && archive.is_none() => archive = Some(other),
            other => return Err(format!("unexpected argument: {other}")),
        }
        i += 1;
    }
    let (mut audit, target, hash, bytes, hash_key) = if let Some(name) = mod_name {
        if name.contains('/') || name.contains('\\') || name == "." || name == ".." {
            return Err("--mod name must be one manifest basename".into());
        }
        let root = root.ok_or("--mod requires --root <data-root>")?;
        let vanilla = vanilla_root.ok_or("--mod requires --vanilla-root <romfs-root>")?;
        let (audit, hash, bytes) = audit_mod(Path::new(root), name, Path::new(vanilla));
        (audit, format!("mod {name}"), hash, bytes, "mod_fnv64_v3")
    } else {
        let path = archive.ok_or("mods-audit needs an archive path or --root DATA --mod NAME --vanilla-root ROMFS")?;
        let b = fs::read(path).map_err(|e| format!("{path}: {e}"))?;
        let hash = archive_fnv64(&b);
        let size = b.len() as u64;
        (audit_archive(Path::new(path), vanilla.map(Path::new)), path.to_string(), hash, size, "archive_fnv64_v2")
    };
    if let Some(out) = curator_out {
        write_curator_values(&mut audit, hash, bytes, hash_key, Path::new(out))?;
        println!("{} curator decision=review (label only): {}", audit.verdict.as_str(), out);
    }
    println!("{} {target}", audit.verdict.as_str());
    for line in &audit.lines {
        println!("  {line}");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tex0(version: u32) -> Vec<u8> {
        let mut v = vec![0u8; 0x80];
        v[0..4].copy_from_slice(b"TEX0");
        v[4..8].copy_from_slice(&0x60u32.to_be_bytes());
        v[8..12].copy_from_slice(&version.to_be_bytes());
        v[0x1c..0x20].copy_from_slice(&(0x00ff_00ffu32).to_be_bytes());
        v
    }

    #[test]
    fn brres_texture_group_reads_named_tex0_resources() {
        assert_eq!(brres_texture_names(&tiny_brres_texture(3)).unwrap(), vec![("headTex".into(), 3)]);
    }

    #[test]
    fn brres_version_1_and_3_are_both_accepted_against_vanilla() {
        let mods =
            vec![FlatEntry { path: "model.brres".into(), size: 0x120, hash: 1, brres: Some(tiny_brres_texture(1)) }];
        let vanilla =
            vec![FlatEntry { path: "model.brres".into(), size: 0x120, hash: 2, brres: Some(tiny_brres_texture(3)) }];
        assert_eq!(brres_texture_diff(&mods, &vanilla), (Vec::new(), Vec::new()));
    }

    #[test]
    fn tex0_versions_1_and_3_pass_others_flag() {
        for ver in [1u32, 3] {
            let (real, issues) = tex0_issues("m.brres", &tex0(ver));
            assert_eq!(real, 1);
            assert!(issues.is_empty(), "v{ver}: {issues:?}");
        }
        let (real, issues) = tex0_issues("m.brres", &tex0(7));
        assert_eq!(real, 1);
        assert_eq!(issues.len(), 1);
        assert!(issues[0].starts_with("TEX0_VERSION"), "{issues:?}");
    }

    #[test]
    fn tex0_signature_in_pixel_data_is_ignored() {
        let mut v = vec![0xabu8; 0x100];
        v[16..20].copy_from_slice(b"TEX0"); // implausible header length / dims follow
        let (real, issues) = tex0_issues("m.brres", &v);
        assert_eq!(real, 0);
        assert!(issues.is_empty());
    }

    fn entry(path: &str, size: usize) -> FlatEntry {
        FlatEntry { path: path.into(), size, hash: size as u64, brres: None }
    }

    fn tiny_brres_texture(version: u32) -> Vec<u8> {
        fn put16(b: &mut [u8], p: usize, v: u16) {
            b[p..p + 2].copy_from_slice(&v.to_be_bytes());
        }
        fn put32(b: &mut [u8], p: usize, v: u32) {
            b[p..p + 4].copy_from_slice(&v.to_be_bytes());
        }
        let mut b = vec![0u8; 0x120];
        b[..4].copy_from_slice(b"bres");
        put16(&mut b, 12, 0x18);
        put32(&mut b, 0x20, 0x28);
        put32(&mut b, 0x24, 1);
        put32(&mut b, 0x40, 0x28);
        put32(&mut b, 0x44, 0x40);
        b[0x48..0x57].copy_from_slice(b"Textures(NW4R)\0");
        put32(&mut b, 0x60, 0x28);
        put32(&mut b, 0x64, 1);
        put32(&mut b, 0x80, 0x40);
        put32(&mut b, 0x84, 0x50);
        b[0xa0..0xa8].copy_from_slice(b"headTex\0");
        b[0xb0..0xb4].copy_from_slice(b"TEX0");
        put32(&mut b, 0xb4, 0x20);
        put32(&mut b, 0xb8, version);
        b
    }

    fn tiny_u8(payload: u8) -> Vec<u8> {
        // U8 with one file `x.bin`; enough structure to exercise the real archive reader.
        let mut b = vec![0u8; 0x3e + 128];
        b[0..4].copy_from_slice(&U8_MAGIC);
        b[4..8].copy_from_slice(&0x20u32.to_be_bytes());
        b[8..12].copy_from_slice(&30u32.to_be_bytes()); // 2 nodes + six-byte name
        b[12..16].copy_from_slice(&0x3e_u32.to_be_bytes());
        b[0x20..0x24].copy_from_slice(&0x0100_0000u32.to_be_bytes());
        b[0x28..0x2c].copy_from_slice(&2u32.to_be_bytes()); // end of root dir
        b[0x2c..0x30].copy_from_slice(&0u32.to_be_bytes()); // file, name offset 0
        b[0x30..0x34].copy_from_slice(&0x3e_u32.to_be_bytes());
        b[0x34..0x38].copy_from_slice(&128u32.to_be_bytes());
        b[0x38..0x3d].copy_from_slice(b"x.bin");
        b[0x3d] = 0;
        b[0x3e] = payload;
        b
    }

    #[test]
    fn curator_sidecar_records_class_time_hash_and_changed_content() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sky-mod-audit-{}-{id}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let archive = dir.join("mod.arc");
        let sidecar = dir.join("mod.audit");
        fs::write(&archive, tiny_u8(1)).unwrap();
        let mut first = audit_archive(&archive, None);
        assert_eq!(first.verdict, Verdict::Ok);
        let first_bytes = fs::read(&archive).unwrap();
        write_curator_values(
            &mut first,
            archive_fnv64(&first_bytes),
            first_bytes.len() as u64,
            "archive_fnv64_v2",
            &sidecar,
        )
        .unwrap();
        let record = fs::read_to_string(&sidecar).unwrap();
        assert!(record.starts_with("OK "), "{record}");
        assert!(record.contains("audited_at_unix="), "{record}");
        assert!(record.contains("decision=review"), "{record}");
        assert!(record.contains("issue_class=none"), "{record}");
        assert!(record.contains("archive_fnv64_v2="), "{record}");

        fs::write(&archive, tiny_u8(2)).unwrap();
        let mut second = audit_archive(&archive, None);
        let second_bytes = fs::read(&archive).unwrap();
        write_curator_values(
            &mut second,
            archive_fnv64(&second_bytes),
            second_bytes.len() as u64,
            "archive_fnv64_v2",
            &sidecar,
        )
        .unwrap();
        assert_eq!(second.verdict, Verdict::Warn);
        assert!(second.lines.iter().any(|l| l.starts_with("CHANGED_SINCE_AUDIT")), "{:?}", second.lines);
        let record = fs::read_to_string(&sidecar).unwrap();
        assert!(record.starts_with("WARN CHANGED_SINCE_AUDIT"), "{record}");
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn mod_manifest_audit_checks_all_archives_and_fingerprints_files() {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(100);
        let id = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("sky-mod-tree-{}-{id}", std::process::id()));
        let root = dir.join("data");
        let vanilla = dir.join("vanilla");
        let moddir = root.join("load/01002DA013484000/demo/romfs/Object");
        fs::create_dir_all(&moddir).unwrap();
        fs::create_dir_all(vanilla.join("Object")).unwrap();
        fs::create_dir_all(root.join("mods/manifests")).unwrap();
        fs::write(root.join("mods/manifests/demo.files"), "Object/Test.arc\nObject/readme.txt\n").unwrap();
        fs::write(moddir.join("Test.arc"), tiny_u8(1)).unwrap();
        fs::write(moddir.join("readme.txt"), b"mod data").unwrap();
        fs::write(vanilla.join("Object/Test.arc"), tiny_u8(1)).unwrap();
        let (mut first, first_hash, bytes) = audit_mod(&root, "demo", &vanilla);
        assert_eq!(first.verdict, Verdict::Ok, "{:?}", first.lines);
        assert!(first.lines[0].contains("files=2 archives=1"));
        assert!(bytes > 128);
        let sidecar = root.join("mods/manifests/demo.audit");
        write_curator_values(&mut first, first_hash, bytes, "mod_fnv64", &sidecar).unwrap();

        fs::write(moddir.join("readme.txt"), b"changed mod data").unwrap();
        let (mut second, second_hash, _) = audit_mod(&root, "demo", &vanilla);
        assert_ne!(first_hash, second_hash);
        write_curator_values(&mut second, second_hash, bytes, "mod_fnv64", &sidecar).unwrap();
        assert_eq!(second.verdict, Verdict::Warn);
        assert!(second.lines.iter().any(|l| l.starts_with("CHANGED_SINCE_AUDIT")));
        let _ = fs::remove_dir_all(dir);
    }

    #[test]
    fn a_model_with_its_textures_inside_needs_no_xtx() {
        let mut b = tiny_brres_texture(1);
        assert!(!needs_xtx(&b));
        let at = b.windows(4).position(|w| w == b"TEX0").unwrap();
        b.resize(b.len().max(at + 0x60), 0);
        b[at + 0x10..at + 0x14].copy_from_slice(&0x60u32.to_be_bytes());
        b[at + 0x1c..at + 0x20].copy_from_slice(&0x0001_0001u32.to_be_bytes());
        assert!(needs_xtx(&b));
    }

    #[test]
    fn entries_under_a_dot_folder_match_plain_ones() {
        // root > "." > "a": the same file as root > "a"
        let mut b = vec![0u8; 0x60];
        let mut put = |p: usize, v: u32| b[p..p + 4].copy_from_slice(&v.to_be_bytes());
        for (p, v) in [(0, 0x55aa382d), (4, 0x20), (8, 36 + 5), (12, 0x50), (0x20, 1 << 24), (0x28, 3)] {
            put(p, v);
        }
        for (p, v) in [(0x2c, (1 << 24) | 1), (0x34, 3), (0x38, 3), (0x3c, 0x50), (0x40, 4)] {
            put(p, v);
        }
        b[0x44..0x49].copy_from_slice(b"\0.\0a\0");
        let mut out = Vec::new();
        flatten(&b, "", 0, &mut out).unwrap();
        assert_eq!(out.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), ["a"]);
    }

    #[test]
    fn archive_fingerprint_uses_fnv1a_64() {
        assert_eq!(archive_fnv64(b"hello"), 0xa430d84680aabd0b);
    }

    #[test]
    fn entry_diff_reports_missing_and_changed() {
        let mods = vec![entry("a/b.arc", 10), entry("a/c.brres", 5)];
        let vanilla = vec![entry("a/b.arc", 10), entry("a/c.brres", 9), entry("a/d.brres", 3)];
        let (missing, changed) = entry_diff(&mods, &vanilla);
        assert_eq!(missing, vec!["MISSING_ENTRY a/d.brres"]);
        assert_eq!(changed.len(), 1);
        assert!(changed[0].starts_with("ENTRY_CHANGED a/c.brres"), "{changed:?}");
        let mut same_size_mod = vec![entry("a/c.brres", 9)];
        same_size_mod[0].hash = 123;
        let same_size_vanilla = vec![entry("a/c.brres", 9)];
        let (missing, changed) = entry_diff(&same_size_mod, &same_size_vanilla);
        assert!(missing.is_empty());
        assert_eq!(changed.len(), 1, "same-size content changes must be detected");
    }

    #[test]
    fn issue_classes_keep_texture_proof_separate_from_other_archive_gaps() {
        let broken = Audit {
            verdict: Verdict::Broken,
            lines: vec!["ObjectPack.arc.LZ: MISSING_ENTRY oarc/Alink.arc/g3d/model.xtx".into()],
        };
        assert_eq!(issue_class(&broken), "missing_texture_entry");
        let incomplete = Audit { verdict: Verdict::Warn, lines: vec!["stage.arc: MISSING_ENTRY dat/stage.bzs".into()] };
        assert_eq!(issue_class(&incomplete), "missing_archive_entry");
        let brres = Audit { verdict: Verdict::Warn, lines: vec!["MISSING_TEXTURE model.brres/head".into()] };
        assert_eq!(issue_class(&brres), "brres_texture_name_missing");
    }

    #[test]
    fn missing_texture_assets_are_critical_but_other_missing_entries_need_review() {
        assert!(missing_is_critical(&["MISSING_ENTRY oarc/Alink.arc/g3d/model.xtx".into()]));
        assert!(missing_is_critical(&["MISSING_ENTRY stage/g3d/stage.brres".into()]));
        assert!(!missing_is_critical(&["MISSING_ENTRY dat/stage.bzs".into()]));
    }
}
