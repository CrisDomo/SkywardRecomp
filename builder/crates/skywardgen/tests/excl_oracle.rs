//! Exclusives parity for the S3 lowering (formerly a Python driver). A synthetic sdk NSO holds one tiny guest
//! function per plain exclusive form plus the clrex / dc zva sequences; the real skywardgen lifts them to a .ll unit,
//! which clang links with runtime/excl_ffi.c and tests/excl_harness.c. The harness runs each scenario twice on identical
//! `Cpu` state (runtime/cpu.h EXCL macros vs the lifted functions) and compares the end state: ldx sets the monitor,
//! stx succeeds once then fails, stx at a wrong address fails, lda does not set the monitor, stl stores, two-CPU
//! contention, sizes 8/16/32, clrex then stx fails, dc zva zeroes the aligned 64 B block only.
//! Skipped (passes with a note) when the C compiler (CC, default clang) is missing.
use std::path::{Path, PathBuf};
use std::process::Command;

const SDK_BASE: u64 = 0x70_4000_0000;
const RET: u32 = 0xD65F_03C0;
const NOP: u32 = 0xD503_201F;
const BUILD_ID: &[u8] = b"skyward-excl-fixture-build-id-00";

/// (guest offset, words, label): Rn = x1 (buffer), Rt = x0, Rs = w2 (stx status).
fn forms() -> Vec<(u64, Vec<u32>, &'static str)> {
    let plain = [
        (0x100, 0xC842_0020, "ldx64"), // ldxr x0, [x1]
        (0x110, 0xC802_0020, "stx64"), // stxr w2, x0, [x1]
        (0x120, 0x8842_0020, "ldx32"),
        (0x130, 0x8802_0020, "stx32"),
        (0x140, 0x4842_0020, "ldx16"),
        (0x150, 0x4802_0020, "stx16"),
        (0x160, 0x0842_0020, "ldx8"),
        (0x170, 0x0802_0020, "stx8"),
        (0x180, 0xC8C2_0020, "lda64"), // ldaxr x0, [x1]
        (0x190, 0xC882_0020, "stl64"), // stlxr x0, [x1]
        (0x1A0, 0x08C2_0020, "lda8"),
        (0x1B0, 0x0882_0020, "stl8"),
    ];
    let mut out: Vec<(u64, Vec<u32>, &'static str)> = plain.iter().map(|&(o, w, l)| (o, vec![w, RET], l)).collect();
    out.push((0x1C0, vec![0xD503_305F, 0xC802_0020, RET], "clrex_stx")); // clrex; stxr w2, x0, [x1]
    out.push((0x1D0, vec![0xD50B_7421, RET], "dc_zva")); // dc zva, x1
    out
}

fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Uncompressed NSO: TEXT 0x200 (MOD0 at 0x80), RODATA 0x200, DATA 0x800 holding the dynamic section, hash, strtab
/// and one GLOBAL FUNC symbol of size 0x10 per form; text slots are padded with NOPs.
fn synthetic_nso(forms: &[(u64, Vec<u32>, &'static str)]) -> Vec<u8> {
    const TEXT: usize = 0x200;
    const RODATA: usize = 0x200;
    const DATA_OFF: usize = 0x400;
    const DATA: usize = 0x800;
    const BSS: usize = 0x100;
    const HEADER: usize = 0x100;
    const MOD0: usize = 0x80;
    const DYNAMIC: usize = 0x400;
    const HASH: usize = 0x460;
    const STRTAB: usize = 0x468;
    const SYMTAB: usize = 0x480;
    let bss_start = DATA_OFF + DATA;
    let mut image = vec![0u8; 0x1000];
    put32(&mut image, 4, MOD0 as u32);
    image[MOD0..MOD0 + 4].copy_from_slice(b"MOD0");
    for (i, target) in [DYNAMIC, bss_start, bss_start + BSS, 0, 0, 0x100].iter().enumerate() {
        put32(&mut image, MOD0 + 4 + i * 4, (*target as i64 - MOD0 as i64) as i32 as u32);
    }
    for (i, (tag, val)) in [(5u64, STRTAB as u64), (4, HASH as u64), (6, SYMTAB as u64), (0, 0)].iter().enumerate() {
        put64(&mut image, DYNAMIC + i * 16, *tag);
        put64(&mut image, DYNAMIC + i * 16 + 8, *val);
    }
    put32(&mut image, HASH, 0);
    put32(&mut image, HASH + 4, 1 + forms.len() as u32);
    let mut strtab = vec![0u8];
    let mut names = Vec::new();
    for i in 0..forms.len() {
        names.push(strtab.len() as u32);
        strtab.extend_from_slice(format!("f{i}\0").as_bytes());
    }
    image[STRTAB..STRTAB + strtab.len()].copy_from_slice(&strtab);
    for (i, (off, words, _)) in forms.iter().enumerate() {
        let sym = SYMTAB + i * 24;
        put32(&mut image, sym, names[i]);
        image[sym + 4] = 0x12; // GLOBAL FUNC
        image[sym + 6..sym + 8].copy_from_slice(&1u16.to_le_bytes());
        put64(&mut image, sym + 8, *off);
        put64(&mut image, sym + 16, 0x10);
        for j in 0..4 {
            put32(&mut image, *off as usize + 4 * j, *words.get(j).unwrap_or(&NOP));
        }
    }
    let fill_from = forms.iter().map(|(o, _, _)| *o as usize + 0x10).max().unwrap();
    for off in (fill_from..TEXT).step_by(4) {
        put32(&mut image, off, NOP);
    }
    let mut raw = vec![0u8; HEADER + TEXT + RODATA + DATA];
    raw[0..4].copy_from_slice(b"NSO0");
    let segs = [(HEADER, 0, TEXT), (HEADER + TEXT, 0x200, RODATA), (HEADER + TEXT + RODATA, DATA_OFF, DATA)];
    for (i, (file_off, mem_off, size)) in segs.iter().enumerate() {
        put32(&mut raw, 0x10 + i * 0x10, *file_off as u32);
        put32(&mut raw, 0x14 + i * 0x10, *mem_off as u32);
        put32(&mut raw, 0x18 + i * 0x10, *size as u32);
        put32(&mut raw, 0x60 + i * 4, *size as u32);
        raw[*file_off..file_off + size].copy_from_slice(&image[*mem_off..mem_off + size]);
    }
    put32(&mut raw, 0x3C, BSS as u32);
    raw[0x40..0x40 + BUILD_ID.len()].copy_from_slice(BUILD_ID);
    raw
}

fn guest_fn(off: u64) -> String {
    format!("f_{:x}", SDK_BASE + off)
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..").canonicalize().unwrap()
}

#[test]
fn exclusives_match_the_cpu_h_oracle() {
    let cc = std::env::var("CC").unwrap_or_else(|_| "clang".to_string());
    if Command::new(&cc).arg("--version").output().is_err() {
        eprintln!("excl_oracle: SKIP, no C compiler {cc:?}");
        return;
    }
    let root = repo_root();
    let work = std::env::temp_dir().join(format!("skywardgen-excl-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    std::fs::create_dir_all(work.join("game/exefs")).unwrap();
    let forms = forms();
    let nso = work.join("game/exefs/sdk");
    std::fs::write(&nso, synthetic_nso(&forms)).unwrap();
    let outdir = work.join("gen");
    let gen = Command::new(env!("CARGO_BIN_EXE_skywardgen"))
        .args(["sdk", nso.to_str().unwrap(), &format!("0x{SDK_BASE:x}"), outdir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        gen.status.success(),
        "skywardgen failed:\n{}\n{}",
        String::from_utf8_lossy(&gen.stdout),
        String::from_utf8_lossy(&gen.stderr)
    );
    let ll = outdir.join("lifted_sdk_000.ll");
    let ll_text = std::fs::read_to_string(&ll).unwrap_or_else(|e| panic!("{}: {e}", ll.display()));
    for (off, _, label) in &forms {
        if !matches!(*label, "clrex_stx" | "dc_zva") {
            assert!(ll_text.contains(&format!("@excl_{label}(")), "unit does not call @excl_{label}");
        } else {
            assert!(
                ll_text.contains(&format!("define void @{}(", guest_fn(*off))),
                "unit does not define {label} ({})",
                guest_fn(*off)
            );
        }
    }

    let exe = work.join(if cfg!(windows) { "excl_harness.exe" } else { "excl_harness" });
    let mut cmd = Command::new(&cc);
    cmd.args(["-O1", "-fno-strict-aliasing", "-Wno-unused-label", "-I"]).arg(root.join("runtime"));
    if cfg!(target_arch = "x86_64") {
        cmd.arg("-march=x86-64-v3");
    }
    cmd.arg(root.join("builder/crates/skywardgen/tests/excl_harness.c"))
        .arg(root.join("runtime/excl_ffi.c"))
        .arg(&ll)
        .arg("-o")
        .arg(&exe);
    if !cfg!(windows) {
        cmd.arg("-lm");
    }
    let build = cmd.output().unwrap();
    assert!(
        build.status.success(),
        "harness compile/link failed:\n{}\n{}",
        String::from_utf8_lossy(&build.stdout),
        String::from_utf8_lossy(&build.stderr)
    );
    let run = Command::new(&exe).output().unwrap();
    let out = String::from_utf8_lossy(&run.stdout);
    assert!(run.status.success(), "harness failed:\n{out}\n{}", String::from_utf8_lossy(&run.stderr));
    assert!(out.contains("all exclusives scenarios PASS"), "{out}");
    let _ = std::fs::remove_dir_all(&work);
}
