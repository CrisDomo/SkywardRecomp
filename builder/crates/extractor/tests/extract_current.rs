//! The launcher keeps an existing extraction only when `runtime/ui/extract_current.h` accepts
//! its manifest, index and romfs.bin. This compiles that C header and (1) runs its own unit
//! checks (tools/test_extract_current.c) and (2) feeds it the Rust extractor's flat output
//! for a base-only and an update extraction. Skips (loudly) when no C compiler is on PATH.

mod common;
use common::*;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn repo_root() -> PathBuf {
    // (as cargo spells it: `canonicalize` on Windows gives a \\?\ path, which clang takes no `/` in)
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).ancestors().nth(3).unwrap().to_path_buf()
}

fn compiler() -> Option<String> {
    [std::env::var("CC").ok(), Some("clang".into()), Some("cc".into()), Some("gcc".into())]
        .into_iter()
        .flatten()
        .find(|c| Command::new(c).arg("--version").output().is_ok())
}

fn build(cc: &str, src: &std::path::Path, exe: &std::path::Path) {
    let out = Command::new(cc)
        .args(["-std=gnu11", "-I"])
        .arg(repo_root().join("runtime"))
        .arg(src)
        .arg("-o")
        .arg(exe)
        .output()
        .unwrap();
    assert!(out.status.success(), "C build failed: {}", String::from_utf8_lossy(&out.stderr));
}

#[test]
fn header_unit_checks() {
    let Some(cc) = compiler() else { return eprintln!("SKIP: no C compiler") };
    let tmp = temp_dir("cur-unit");
    let exe = tmp.join("unit");
    build(&cc, &repo_root().join("tools/test_extract_current.c"), &exe);
    let out = Command::new(&exe).output().unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).contains("all checks passed"),
        "{}{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
}

#[test]
fn rust_flat_output_is_kept_by_the_launcher_check() {
    let Some(cc) = compiler() else { return eprintln!("SKIP: no C compiler") };
    let tmp = temp_dir("cur-flat");
    let exe = tmp.join("check");
    build(&cc, &corpus_dir().join("extract_current_check.c"), &exe);
    for (name, has_update) in [("1-plain-nsp-base-flat", false), ("5b-encrypted-update-pair-flat", true)] {
        let dir = corpus_dir().join(name);
        let case = fs::read_to_string(dir.join("case.txt")).unwrap();
        let get = |k: &str| case.lines().find_map(|l| l.strip_prefix(&format!("{k} "))).map(str::to_string).unwrap();
        let work = tmp.join(format!("{name}-work"));
        let (inputs, data) = (tmp.join(format!("{name}-in")), tmp.join(format!("{name}-data")));
        copy_dir(&dir.join("inputs"), &inputs);
        copy_dir(&dir.join("data"), &data);
        let mut cmd = Command::new(BIN);
        cmd.env("SKYWARDEXTRACT_DATA", &data)
            .env_remove("SKYWARDEXTRACT_CONFIG")
            .arg("--config")
            .arg(tmp.join("none.toml"))
            .arg("--base")
            .arg(inputs.join(get("base")))
            .arg("--work")
            .arg(&work)
            .arg("--flat");
        if has_update {
            cmd.arg("--update").arg(inputs.join(get("update")));
        }
        if get("keys") != "-" {
            cmd.arg("--keys").arg(inputs.join(get("keys")));
        }
        assert!(cmd.output().unwrap().status.success(), "{name}: extraction failed");
        let ex = work.join("extracted");
        let source = inputs.join(if has_update { get("update") } else { get("base") });
        let out = Command::new(&exe)
            .arg(ex.join("extraction-manifest.json"))
            .arg(ex.join("index.json"))
            .arg(fs::metadata(ex.join("romfs.bin")).unwrap().len().to_string())
            .arg(source.file_name().unwrap())
            .arg(fs::metadata(&source).unwrap().len().to_string())
            .arg(if has_update { "1" } else { "0" })
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.split_whitespace().collect::<Vec<_>>() == ["1", "0"],
            "{name}: same package must be kept (1), changed size refused (0); got {text:?}"
        );
    }
}
