//! Ground truth on real game files, independent of any reimplementation: the extractor checks
//! every file against the SHA-256 tables in tools/data/expected-v*.json and all six IVFC levels.
//! Ignored by default (needs ~7.6 GB free and the user's own dump). Run with:
//!   SKYWARD_REAL_BASE=… SKYWARD_REAL_UPDATE=… SKYWARD_REAL_KEYS=… \
//!   cargo test -p skyward-extractor --test real_dump -- --ignored --nocapture

mod common;
use common::*;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn env_path(k: &str) -> PathBuf {
    PathBuf::from(std::env::var(k).unwrap_or_else(|_| panic!("set {k} to run this test")))
}

#[test]
#[ignore = "needs a real Skyward Sword HD base+update dump and ~7.6 GB of space"]
fn real_base_plus_update_verifies_as_1_0_1() {
    let (base, update, keys) =
        (env_path("SKYWARD_REAL_BASE"), env_path("SKYWARD_REAL_UPDATE"), env_path("SKYWARD_REAL_KEYS"));
    let tmp = std::env::var_os("SKYWARD_REAL_WORK").map(PathBuf::from).unwrap_or_else(|| temp_dir("real"));
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();
    let data = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tools/data");
    let out = Command::new(BIN)
        .env("SKYWARDEXTRACT_DATA", &data)
        .env_remove("SKYWARDEXTRACT_CONFIG")
        .arg("--config")
        .arg(tmp.join("none.toml"))
        .arg("--base")
        .arg(&base)
        .arg("--update")
        .arg(&update)
        .arg("--keys")
        .arg(&keys)
        .arg("--work")
        .arg(&tmp)
        .arg("--flat")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let _ = fs::remove_dir_all(&tmp);
    assert!(out.status.success(), "{}\n{stdout}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("IVFC level 5: 460945 blocks verified"), "{stdout}");
    assert!(stdout.contains("OK: ExeFS and RomFS verified for Skyward Sword HD 1.0.1 (01002DA013484000)"), "{stdout}");
    assert!(stdout.contains("\"file_count\": 876"), "{stdout}");
}
