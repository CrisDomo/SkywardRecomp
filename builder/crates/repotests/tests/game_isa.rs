//! The GAME_ISA option (AVX2 x86-64-v3 default, AVX1 x86-64-v2 alternative): the Makefile wires it into GENARCH and the
//! platform CPU check, the default is unchanged, and a bad value is a make error. No game files are used.

use skyward_repotests::*;
use std::path::PathBuf;
use std::process::Command;

fn make_n(repo: &std::path::Path, extra: &[&str]) -> (Option<i32>, String) {
    let mut cmd = Command::new("make");
    // -B: -n alone prints only the outdated commands, so the platform CPU-check object's line would be missing.
    cmd.arg("-n")
        .arg("-B")
        .args(extra)
        .arg("build/skywardrecomp")
        .current_dir(repo)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let out = cmd.output().unwrap();
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    (out.status.code(), s)
}

#[test]
fn game_isa_option() {
    let repo = root();
    let mf = std::fs::read_to_string(repo.join("Makefile")).unwrap();
    // the option exists, defaults to v3, and reaches both x64 GENARCH lines and the platform CPU check
    assert!(mf.contains("GAME_ISA ?= v3"), "Makefile must define GAME_ISA ?= v3");
    assert!(mf.contains("$(if $(filter v2 v3,$(GAME_ISA)),,$(error GAME_ISA must be v2 or v3))"));
    assert_eq!(mf.matches("-march=x86-64-$(GAME_ISA)").count(), 2, "both Linux and Windows GENARCH follow GAME_ISA");
    assert!(mf.contains("-DGAMELIB_REQUIRE_AVX2=$(if $(filter v3,$(GAME_ISA)),1,0)"));

    // make must be present for the command-line checks (CI without it: skip)
    if Command::new("make").arg("--version").output().is_err() {
        return eprintln!("SKIP make not available");
    }

    // default: v3 flags, the CPU check requires AVX2
    let (rc, out) = make_n(&repo, &[]);
    assert_eq!(rc, Some(0), "{out}");
    assert!(out.contains("-DGAMELIB_REQUIRE_AVX2=1"), "default must require AVX2: {out}");
    assert!(out.contains("-march=x86-64-v3"), "default GENARCH must be x86-64-v3: {out}");

    // v2: AVX baseline, the CPU check only asks for AVX, and the player build carries the v2 flags
    let (rc, out) = make_n(&repo, &["GAME_ISA=v2"]);
    assert_eq!(rc, Some(0), "{out}");
    assert!(out.contains("-march=x86-64-v2"), "GAME_ISA=v2 must select x86-64-v2: {out}");
    assert!(out.contains("-DGAMELIB_REQUIRE_AVX2=0"), "GAME_ISA=v2 must relax the CPU check: {out}");
    assert!(out.contains("-march=x86-64-v2 -fPIC"), "the player build must inherit the v2 baseline: {out}");

    // an invalid value fails at make time with the stated message
    let (rc, out) = make_n(&repo, &["GAME_ISA=v9"]);
    assert!(rc != Some(0) && out.contains("GAME_ISA must be v2 or v3"), "{rc:?} {out}");
}

/// Compile the Linux CPU-check object under both baselines (the real code path of the #if), when a C
/// compiler and make are available on x86-64 Linux.
#[test]
fn game_isa_platform_object_compiles() {
    if !cfg!(target_os = "linux") || !cfg!(target_arch = "x86_64") || !have_cc() {
        return eprintln!("SKIP requires Linux x86-64 and a C compiler");
    }
    if Command::new("make").arg("--version").output().is_err() {
        return eprintln!("SKIP make not available");
    }
    let repo = root();
    for isa in ["v3", "v2"] {
        let mut cmd = Command::new("make");
        cmd.arg("-B")
            .arg(format!("GAME_ISA={isa}"))
            .arg("build/rt/platform/linux.o")
            .current_dir(&repo)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let out = cmd.output().unwrap();
        let s = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.status.code(), Some(0), "GAME_ISA={isa}: {s}");
        let want = if isa == "v2" { "AVX2=0" } else { "AVX2=1" };
        assert!(s.contains(want), "GAME_ISA={isa}: {s}");
    }
}

/// The FP/SIMD shim that the game code links (runtime/simd_ffi.c, the only place the lifted FP ops touch
/// __builtin_elementwise_fma) must compile under the v2 baseline too: no 'requires target feature' errors.
#[test]
fn game_isa_simd_shim_compiles_v2() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let dir = Scratch::new("game-isa-simd");
    let src = root().join("runtime/simd_ffi.c");
    let out = dir.path("simd_ffi_v2.o");
    let r = run_env(
        &PathBuf::from("clang"),
        &["-O2", "-march=x86-64-v2", "-Iruntime", "-fPIC", "-c", src.to_str().unwrap(), "-o", out.to_str().unwrap()],
        &[],
        &[],
        120,
    );
    assert!(r.ok(), "simd_ffi.c must compile with -march=x86-64-v2:\n{}", r.stderr);
}
