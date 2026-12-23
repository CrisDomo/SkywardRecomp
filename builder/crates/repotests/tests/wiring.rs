//! Wiring checks: the launcher's windowless --prepare on the built app, and the builder CI/milestone documents.

use skyward_repotests::*;
use std::fs;
use std::path::Path;

// ------------------------------------------------------------------------------------------------ --prepare

fn prepare(exe: &Path, data: &Path, args: &[&str]) -> (Option<i32>, String) {
    let data_s = data.to_string_lossy().into_owned();
    let mut set: Vec<(String, String)> =
        vec![("LARECOMP_DATA_ROOT".into(), data_s), ("LARECOMP_NO_UPDATE_CHECK".into(), "1".into())];
    if let (Ok(deps), false) = (std::env::var("DEPS"), cfg!(windows)) {
        // (the Linux build has no rpath for it)
        let old = std::env::var("LD_LIBRARY_PATH").unwrap_or_default();
        set.push((
            "LD_LIBRARY_PATH".into(),
            if old.is_empty() { format!("{deps}/lib") } else { format!("{deps}/lib:{old}") },
        ));
    }
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("--prepare")
        .args(args)
        .current_dir(data)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    cmd.env_remove("LASRECOMP_LOG_FILE").env_remove("LASRECOMP_LOG_APPEND");
    for (k, v) in &set {
        cmd.env(k, v);
    }
    let child = cmd.spawn().unwrap();
    let out = child.wait_with_output().unwrap();
    (out.status.code(), String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n"))
}

/// --prepare (RecompLauncher's setup step, runtime/ui/launcher.mm launcher_prepare) on the built app, with no game files:
/// it runs without a window in a scratch data folder, writes its "progress <0..1> <step>" lines and its reason to the
/// stdout it was started with, and exits 2 / 1 as documented. The player's own data folder is never touched.
/// Needs `make build/skywardrecomp` first (DEPS=<dir>: the SDL3 the app was built against); skips without the app.
#[test]
fn prepare_windowless() {
    let app = root().join("build").join(format!("skywardrecomp{}", exe_suffix()));
    if !app.exists() {
        return eprintln!("SKIP {} is not built (make build/skywardrecomp)", app.display());
    }
    let dir = Scratch::new("prepare");
    let data = dir.path("data");
    fs::create_dir_all(&data).unwrap();
    let s = |p: &Path| p.to_string_lossy().into_owned();
    // nothing given, nothing set up
    let (rc, out) = prepare(&app, &data, &[]);
    assert!(rc == Some(2) && out.contains("No game files set up yet"), "{rc:?} {out}");
    // a folder without the game: the start screen's own failure
    let empty = dir.path("empty");
    fs::create_dir_all(&empty).unwrap();
    let (rc, out) = prepare(&app, &data, &[&format!("--game={}", s(&empty))]);
    assert_eq!(rc, Some(1), "{out}");
    assert!(out.contains("No game files found"), "{out}"); // (the headline; its hint says 'in that folder')
    let mut outs = vec![out];
    // a damaged .xci (no gamecard header): refused as a package, with the reason
    let xci = dir.path("game.xci");
    fs::write(&xci, vec![0u8; 64]).unwrap();
    let (rc, out) = prepare(&app, &data, &["--game", &s(&xci), "--keys", &s(&dir.path("missing.keys"))]);
    assert!(rc == Some(1) && out.contains("No game files found"), "{rc:?} {out}");
    outs.push(out);
    // a cartridge image with a gamecard header: a package now, so it reaches the extractor, which rejects this tiny
    // synthetic one in its own .xci parsing (no real game data anywhere)
    let cart = dir.path("cartridge.xci");
    let mut bytes = vec![0u8; 0x1100];
    bytes.extend(b"HEAD");
    fs::write(&cart, bytes).unwrap();
    let keys = dir.path("prod.keys");
    fs::write(&keys, format!("header_key = {}\n", "00".repeat(32))).unwrap();
    let (rc, out) = prepare(&app, &data, &["--game", &s(&cart), "--keys", &s(&keys)]);
    let has_extractor = ["build/helper/skywardextract", "builder/target/release"]
        .iter()
        .any(|rel| root().join(rel).join(format!("skywardextract{}", exe_suffix())).exists());
    if has_extractor {
        // (the Rust extractor: `make extract-helper` or cargo build --release -p skyward-extractor)
        assert!(rc == Some(1) && out.contains("cartridge image"), "{rc:?} {out}");
    } else {
        assert!(rc == Some(1) && out.contains("extractor is missing"), "{rc:?} {out}");
        eprintln!(
            "SKIP: no Rust extractor built here; the launcher reported it missing (cartridge refusal not exercised)"
        );
    }
    outs.push(out);
    // every progress line has the launcher's shape
    let shape = regex::Regex::new(r"^progress (0|1)(\.\d+)? .+$").unwrap();
    for line in outs.join("\n").lines().filter(|l| l.starts_with("progress")) {
        assert!(shape.is_match(line), "{line}");
    }
    assert!(!data.join("extracted").exists(), "a failed setup left game files");
}

// ------------------------------------------------------------------------------------------------ builder CI wiring

/// Builder CI wiring: the Rust builder's tests (the cargo workspace, which includes this crate) actually run in CI;
/// toolchain.yml's repack matrix covers all six platform combos; the Makefile offers the same local entry point
/// (`make test-builder`); and the milestone exit reports carry their per-platform result lines, M1-M5 measurements,
/// coverage lines and owner playtest checklist items (verdicts are filled in by the owner afterward).
#[test]
fn builder_ci_wiring() {
    const MILESTONE_DOC: &str = "docs/rust-llvm-builder-phase1-milestone.md";
    const PHASE2_MILESTONE_DOC: &str = "docs/rust-llvm-builder-phase2-milestone.md";
    const PHASE2_MARKERS: [&str; 22] = [
        "sdk tier2 seeded: 40611",
        "subsdk0 tier2 seeded: 13968",
        "main tier2 seeded: 0",
        "dry-run matched=125229",
        "cd57b23f",
        "subsdk1 tier2 seeded: 0 (pending",
        "0x702D9FB000",
        "owner approved (a)+(d) 2026-12-13",
        "44.6",
        "30.9",
        "1.18",
        "GEN_BIG remaining sdk 314",
        "GEN_BIG remaining subsdk0 227",
        "Verdict: **passed** (date: 2026-12-11",
        "clean build → boot → title",
        "gameplay smoke (move/combat/save)",
        "modded build via codemod shapes",
        "--modded-main` skips logged",
        "deliberate crash",
        "skywardgen sym",
        "subsdk0 present/absent boot sanity",
        "incremental rebuild sanity",
    ];
    // Unrun items: each label must share a line with NOT RUN (honesty pairing).
    const NOT_RUN: [&str; 4] = [
        "main supported-build generation census",
        "subsdk1 seeding",
        "main perf measurement (S1)",
        "Overall Phase-2 coverage playtest verdict",
    ];
    const METRICS: [&str; 5] = ["M1", "M2", "M3", "M4", "M5"];
    const PLAYTEST: [&str; 5] = [
        "clean install",
        "gameplay smoke",
        "modded-main build via the codemod scenario",
        "skywardgen sym",
        "incremental one-function rebuild",
    ];
    const COMBOS: [(&str, &str); 6] = [
        ("windows-x64", "windows-2022"),
        ("windows-arm64", "windows-11-arm"),
        ("linux-x64", "ubuntu-24.04"),
        ("linux-arm64", "ubuntu-24.04-arm"),
        ("macos-x64", "macos-15-intel"),
        ("macos-arm64", "macos-15"),
    ];
    let mut failures: Vec<String> = Vec::new();
    let ci = read(".github/workflows/ci.yml");
    if !ci.contains("cargo test --workspace") {
        failures.push("ci.yml: no `cargo test --workspace` step (builder workspace tests never run)".into());
    }
    if !ci.contains("builder-check:") || !ci.contains("cargo check --workspace --locked") {
        failures.push("ci.yml: no compile-only builder-check job (windows/macos builder code never compiles)".into());
    }
    let toolchain = read(".github/workflows/toolchain.yml");
    for (label, runner) in COMBOS {
        if !toolchain.contains(&format!("label: {label}")) {
            failures.push(format!("toolchain.yml: matrix has no `{label}` entry"));
        }
        if !toolchain.contains(&format!("runner: {runner}")) {
            failures.push(format!("toolchain.yml: matrix has no runner `{runner}` for {label}"));
        }
    }
    if !root().join(MILESTONE_DOC).is_file() {
        failures.push(format!("milestone doc missing: {MILESTONE_DOC}"));
    } else {
        let text = read(MILESTONE_DOC);
        for (label, _) in COMBOS {
            if !text.contains(label) {
                failures.push(format!("{MILESTONE_DOC}: no per-platform result line for `{label}`"));
            }
        }
        for m in METRICS {
            if !text.contains(m) {
                failures.push(format!("{MILESTONE_DOC}: no §9 measurement line for {m}"));
            }
        }
        for m in PLAYTEST {
            if !text.contains(m) {
                failures.push(format!("{MILESTONE_DOC}: owner playtest checklist is missing `{m}`"));
            }
        }
    }
    if !root().join(PHASE2_MILESTONE_DOC).is_file() {
        failures.push(format!("phase2 milestone doc missing: {PHASE2_MILESTONE_DOC}"));
    } else {
        let t2 = read(PHASE2_MILESTONE_DOC);
        for m in PHASE2_MARKERS {
            if !t2.contains(m) {
                failures.push(format!("{PHASE2_MILESTONE_DOC}: missing phase-2 line `{m}`"));
            }
        }
        for label in NOT_RUN {
            if !t2.lines().any(|l| l.contains(label) && l.contains("NOT RUN")) {
                failures.push(format!("{PHASE2_MILESTONE_DOC}: no NOT RUN pairing for `{label}`"));
            }
        }
        // The Phase-2 coverage playtest is owner-run and starts unchecked; ticking a box later keeps the markers green.
        let heading = "## Phase-2 coverage playtest checklist";
        match t2.split_once(heading) {
            None => failures.push(format!("{PHASE2_MILESTONE_DOC}: no Phase-2 coverage playtest checklist section")),
            Some((_, section)) => {
                if !section.contains("Verdict: ______") {
                    failures.push(format!("{PHASE2_MILESTONE_DOC}: Phase-2 playtest has no verdict blanks"));
                }
            }
        }
    }
    let makefile = read("Makefile");
    if !makefile.contains("\ntest-builder:") {
        failures.push("Makefile: no `test-builder` target".into());
    } else if !makefile.contains("cargo test --workspace") {
        failures.push("Makefile: `test-builder` target does not run cargo test --workspace".into());
    }
    assert!(failures.is_empty(), "{}\n\nbuilder CI wiring: {} check(s) FAILED", failures.join("\n"), failures.len());
}
