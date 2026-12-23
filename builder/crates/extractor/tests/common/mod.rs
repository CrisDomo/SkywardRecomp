//! Shared helpers for the extractor integration tests (std + sha2 only: no Python anywhere).
#![allow(dead_code)]

use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

pub const BIN: &str = env!("CARGO_BIN_EXE_skywardextract");

pub fn corpus_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests").join("corpus")
}

pub fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("skyward-extractor-it-{tag}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    // (the extractor writes resolved paths: macOS' /var is /private/var, a Windows TEMP can hold a short name, RUNNER~1)
    let full = dir.canonicalize().unwrap();
    match full.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) if plain.as_bytes().get(1) == Some(&b':') => PathBuf::from(plain),
        _ => full,
    }
}

pub fn hex_sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

pub fn replace_bytes(data: &[u8], from: &[u8], to: &[u8]) -> Vec<u8> {
    if from.is_empty() {
        return data.to_vec();
    }
    let mut out = Vec::with_capacity(data.len());
    let mut i = 0;
    while i < data.len() {
        if data[i..].starts_with(from) {
            out.extend_from_slice(to);
            i += from.len();
        } else {
            out.push(data[i]);
            i += 1;
        }
    }
    out
}

pub fn set_mtime(path: &Path, secs: u64) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.set_modified(UNIX_EPOCH + Duration::new(secs, 0)).unwrap();
}

pub fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    if !from.exists() {
        return;
    }
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Every path under `root` (relative, '/'-separated) with `true` for directories.
pub fn walk(root: &Path) -> Vec<(String, bool)> {
    fn rec(base: &Path, dir: &Path, out: &mut Vec<(String, bool)>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        let mut entries: Vec<_> = rd.map(|e| e.unwrap()).collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            let p = e.path();
            let rel = p.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
            let is_dir = e.file_type().unwrap().is_dir();
            out.push((rel, is_dir));
            if is_dir {
                rec(base, &p, out);
            }
        }
    }
    let mut out = Vec::new();
    rec(root, root, &mut out);
    out
}

/// relative path -> sha256 of the file bytes with `token_from` replaced by `@IN@`.
pub fn file_hashes(root: &Path, token_from: &[u8]) -> std::collections::BTreeMap<String, String> {
    walk(root)
        .into_iter()
        .filter(|(_, d)| !d)
        .map(|(rel, _)| {
            let mut bytes = fs::read(root.join(&rel)).unwrap();
            if cfg!(windows) {
                // (a path inside JSON there: C:\\folder\\base.nsp)
                let escaped = String::from_utf8_lossy(token_from).replace('\\', r"\\");
                bytes = replace_bytes(&bytes, format!(r"\\\\?\\{escaped}").as_bytes(), escaped.as_bytes());
                bytes = replace_bytes(&bytes, format!(r"{escaped}\\").as_bytes(), b"@IN@/");
                bytes = replace_bytes(&bytes, escaped.as_bytes(), b"@IN@");
            }
            (rel, hex_sha256(&replace_bytes(&bytes, token_from, b"@IN@")))
        })
        .collect()
}
