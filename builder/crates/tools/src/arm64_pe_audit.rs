//! `skytools arm64-pe-audit <package-dir> [--report OUT.txt] [--allow LIST.json]` or `--file <exe|dll>`: audit every
//! .exe/.dll in a package by PE header, not by name or folder. Exit codes: 0 all binaries allowed, 1 a binary failed,
//! 2 bad arguments. The allow list is a JSON array of relative paths (forward slashes); use it only for a binary that
//! is intentionally x64 and documented as running under ARM64 emulation. ARM64EC is never allowed implicitly.
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use skyward_extractor::{json_parse, JsonValue};

fn machine_name(m: u16) -> &'static str {
    match m {
        0x014c => "x86",
        0x01c0 => "ARM",
        0x01c4 => "ARMNT",
        0x0200 => "IA64",
        0x8664 => "x64",
        0xaa64 => "ARM64",
        0xa641 => "ARM64EC",
        0xa64e => "ARM64X",
        _ => "unknown",
    }
}

/// (kind, detail) of one file, as the PE header says.
pub fn pe_machine(path: &Path) -> (String, String) {
    let invalid = |why: &str| ("invalid".to_string(), why.to_string());
    let read = || -> std::io::Result<(String, String)> {
        let mut f = File::open(path)?;
        let mut dos = Vec::with_capacity(64);
        (&mut f).take(64).read_to_end(&mut dos)?;
        if dos.len() < 64 || &dos[..2] != b"MZ" {
            return Ok(invalid("no MZ"));
        }
        let off = u32::from_le_bytes([dos[0x3c], dos[0x3d], dos[0x3e], dos[0x3f]]);
        if off == 0 || off > 1 << 24 {
            return Ok(invalid("bad e_lfanew"));
        }
        f.seek(SeekFrom::Start(u64::from(off)))?;
        let mut head = Vec::with_capacity(26);
        f.take(26).read_to_end(&mut head)?;
        if head.len() < 26 || &head[..4] != b"PE\0\0" {
            return Ok(invalid("no PE signature"));
        }
        let machine = u16::from_le_bytes([head[4], head[5]]);
        let magic = u16::from_le_bytes([head[24], head[25]]);
        let bits = match magic {
            0x10b => "PE32",
            0x20b => "PE32+",
            _ => return Ok(invalid(&format!("bad optional magic {magic:#x}"))),
        };
        Ok((machine_name(machine).to_string(), format!("{bits} machine=0x{machine:04x}")))
    };
    read().unwrap_or_else(|e| invalid(&os_error_text(&e, path)))
}

/// An OS error as the script showed it: `[Errno N] <strerror>: '<path>'` (Windows codes and texts differ).
fn os_error_text(e: &std::io::Error, path: &Path) -> String {
    match e.raw_os_error() {
        Some(code) => {
            let text = e.to_string();
            let msg = text.strip_suffix(&format!(" (os error {code})")).unwrap_or(&text);
            format!("[Errno {code}] {msg}: '{}'", path.display())
        }
        None => e.to_string(),
    }
}

/// Text as Python's text-mode output wrote it: CRLF line ends on Windows.
fn native_newlines(text: &str) -> String {
    if cfg!(windows) {
        text.replace('\n', "\r\n")
    } else {
        text.to_string()
    }
}

fn print_native(text: &str) {
    use std::io::Write;
    let _ = std::io::stdout().write_all(native_newlines(text).as_bytes());
}

/// Files of `dir` and its subfolders the way a sorted top-down os.walk visits them: a folder's files, then its
/// subfolders in name order. Links to folders are listed as folders but not entered.
fn walk(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let (mut dirs, mut files): (Vec<_>, Vec<_>) = (Vec::new(), Vec::new());
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        if e.path().is_dir() {
            let is_link = e.file_type().map(|t| t.is_symlink()).unwrap_or(false);
            dirs.push((name, e.path(), is_link));
        } else {
            files.push((name, e.path()));
        }
    }
    files.sort();
    dirs.sort();
    out.extend(files.into_iter().map(|(_, p)| p));
    for (_, p, is_link) in dirs {
        if !is_link {
            walk(&p, out);
        }
    }
}

pub fn main(args: &[String]) -> Result<i32, String> {
    let (mut package, mut file, mut report, mut allow_path) = (None, None, None, None);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let bad = |why: String| {
            eprintln!("skytools arm64-pe-audit: {why}");
            Ok(2) // (argparse's usage error)
        };
        let mut value = |name: &str| it.next().cloned().ok_or(format!("argument {name}: expected one argument"));
        let slot = match a.as_str() {
            "--file" => &mut file,
            "--report" => &mut report,
            "--allow" => &mut allow_path,
            s if s.starts_with('-') || package.is_some() => return bad(format!("unrecognized arguments: {s}")),
            s => {
                package = Some(s.to_string());
                continue;
            }
        };
        match value(a) {
            Ok(v) => *slot = Some(v),
            Err(e) => return bad(e),
        }
    }
    if let Some(f) = file {
        let (kind, detail) = pe_machine(Path::new(&f));
        print_native(&format!("ARM64 FILE AUDIT: {f} -> {kind} ({detail})\n"));
        return Ok(if kind == "ARM64" { 0 } else { 1 });
    }
    let package = match package {
        Some(p) if Path::new(&p).is_dir() => p,
        p => {
            print_native(&format!("ARM64 PACKAGE AUDIT FAIL: not a directory: {}\n", p.as_deref().unwrap_or("None")));
            return Ok(2);
        }
    };
    let mut allow = BTreeSet::new();
    if let Some(path) = allow_path {
        let text = std::fs::read_to_string(&path).map_err(|e| format!("{path}: {e}"))?;
        let Ok(JsonValue::Array(items)) = json_parse(&text) else {
            return Err(format!("{path}: not a JSON array"));
        };
        for item in items {
            allow.insert(item.as_str().ok_or(format!("{path}: not a list of paths"))?.to_string());
        }
    }

    let mut files = Vec::new();
    walk(Path::new(&package), &mut files);
    let mut groups: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut failures: Vec<(String, String, String)> = Vec::new();
    let mut total = 0usize;
    for full in files {
        let name = full.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
        if !(name.ends_with(".exe") || name.ends_with(".dll")) {
            continue;
        }
        total += 1;
        let rel = full.strip_prefix(&package).unwrap_or(&full).to_string_lossy().replace('\\', "/");
        let (kind, detail) = pe_machine(&full);
        groups.entry(kind.clone()).or_default().push(format!("{rel} ({detail})"));
        if kind != "ARM64" && !allow.contains(&rel) {
            failures.push((rel, kind, detail));
        }
    }
    let mut lines = vec!["ARM64 PACKAGE ARCHITECTURE AUDIT".to_string(), String::new()];
    for (kind, items) in &groups {
        lines.push(format!("{kind}:"));
        lines.extend(items.iter().map(|x| format!("  {x}")));
        lines.push(String::new());
    }
    lines.push(format!("TOTAL: {total}"));
    if !failures.is_empty() {
        lines.push("FAIL:".to_string());
        // (a failure is never on the allow list: the script's " [allowed]" marker could not appear)
        lines.extend(failures.iter().map(|(rel, kind, detail)| format!("  {rel} -> {kind} ({detail})")));
    }
    let text = lines.join("\n") + "\n";
    print_native(&text);
    if let Some(path) = report {
        std::fs::write(&path, native_newlines(&text)).map_err(|e| format!("{path}: {e}"))?;
    }
    Ok(if failures.is_empty() { 0 } else { 1 })
}
