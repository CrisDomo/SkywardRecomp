//! `patchdump <words.bin> <base-hex> <version-key> <vanilla|modded>`
//! -> JSON `{"applied":[..],"skipped":[[addr,py_name,why],..]}` on
//! stdout (applied/skipped addresses as decimal integers).
//! Vanilla mismatch: `PatchError ...` on stderr, exit 3. Usage and
//! I/O errors: exit 2. `words.bin` is little-endian u32 words;
//! a trailing partial word is ignored.

use std::process::ExitCode;

use skyward_sem::patch_table::PATCH_VERSIONS;
use skyward_sem::patches::{resolve_patches, PatchError};

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn parse_base(s: &str) -> Option<u64> {
    let hex = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")).unwrap_or(s);
    u64::from_str_radix(hex, 16).ok()
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() != 4 {
        eprintln!("usage: patchdump <words.bin> <base-hex> <version-key> <vanilla|modded>");
        return ExitCode::from(2);
    }
    let (words_path, base_s, version_key, mode) = (&args[0], &args[1], &args[2], &args[3]);
    let Some(base) = parse_base(base_s) else {
        eprintln!("patchdump: bad base-hex {base_s:?}");
        return ExitCode::from(2);
    };
    let modded_main = match mode.as_str() {
        "vanilla" => false,
        "modded" => true,
        other => {
            eprintln!("patchdump: bad mode {other:?} (want vanilla|modded)");
            return ExitCode::from(2);
        }
    };
    let Some(version) = PATCH_VERSIONS.iter().find(|v| v.key == version_key) else {
        eprintln!("patchdump: unknown version-key {version_key:?}");
        return ExitCode::from(2);
    };
    let bytes = match std::fs::read(words_path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("patchdump: cannot read {words_path}: {e}");
            return ExitCode::from(2);
        }
    };
    let words: Vec<u32> =
        bytes.as_chunks::<4>().0.iter().map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]])).collect();
    match resolve_patches(&words, base, version, modded_main) {
        Ok(set) => {
            let applied: Vec<String> = set.applied.keys().map(u64::to_string).collect();
            let skipped: Vec<String> = set
                .skipped
                .iter()
                .map(|(addr, name, why)| format!("{addr},\"{}\",\"{}\"", json_escape(name), json_escape(why)))
                .collect();
            println!(
                "{{\"applied\":[{}],\"skipped\":[{}]}}",
                applied.join(","),
                skipped.iter().map(|s| format!("[{s}]")).collect::<Vec<_>>().join(",")
            );
            ExitCode::SUCCESS
        }
        Err(e @ PatchError::VanillaMismatch { .. }) => {
            eprintln!("{e}");
            ExitCode::from(3)
        }
        Err(e) => {
            eprintln!("{e}");
            ExitCode::from(3)
        }
    }
}
