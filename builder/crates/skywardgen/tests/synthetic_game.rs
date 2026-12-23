//! End-to-end synthetic game: a small AArch64 NSO goes through the real `skywardgen` binary (discovery -> sem -> MIR
//! passes -> LLVM IR), clang compiles the emitted unit with a tiny C harness, and the program runs. A second build
//! after one instruction changed must produce different IR and run to the new result. Skips cleanly when clang is
//! absent (like the llvm crate's exec tests).
use std::path::PathBuf;
use std::process::Command;

const BASE: u64 = 0x7000_0000_0000;

fn put32(b: &mut [u8], off: usize, v: u32) {
    b[off..off + 4].copy_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut [u8], off: usize, v: u64) {
    b[off..off + 8].copy_from_slice(&v.to_le_bytes());
}

/// Uncompressed NSO with TEXT 0x200 (MOD0 at 0x80), RODATA 0x200, DATA 0x800 (dynamic, hash, strtab, FUNC symbols).
/// `fns` are (text offset, words); each is padded with NOPs to a 0x10 slot; the rest of text is NOP-filled.
fn synthetic_nso(fns: &[(u32, &[u32])]) -> Vec<u8> {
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
    put32(&mut image, HASH + 4, 1 + fns.len() as u32);
    let mut strtab = vec![0u8];
    let mut names = Vec::new();
    for i in 0..fns.len() {
        names.push(strtab.len() as u32);
        strtab.extend_from_slice(format!("f{i}\0").as_bytes());
    }
    image[STRTAB..STRTAB + strtab.len()].copy_from_slice(&strtab);
    for (i, (off, words)) in fns.iter().enumerate() {
        let sym = SYMTAB + (i + 1) * 24;
        put32(&mut image, sym, names[i]);
        image[sym + 4] = 0x12; // GLOBAL FUNC
        image[sym + 6..sym + 8].copy_from_slice(&1u16.to_le_bytes());
        put64(&mut image, sym + 8, u64::from(*off));
        put64(&mut image, sym + 16, 0x10);
        for j in 0..4 {
            let w = words.get(j).copied().unwrap_or(0xD503_201F);
            put32(&mut image, *off as usize + 4 * j, w);
        }
    }
    let fill_from = fns.iter().map(|(o, _)| *o as usize + 0x10).max().unwrap_or(0x100);
    for off in (fill_from..TEXT).step_by(4) {
        put32(&mut image, off, 0xD503_201F);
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
    raw
}

/// main(): x0=5, x1=3; calls f_700000000100; checks x2 and prints it.
fn harness(want: u64) -> String {
    let f = |off: u32| format!("f_{:x}", BASE + u64::from(off));
    format!(
        r#"
#include <stdio.h>
#include <stdint.h>
#include <string.h>
typedef struct __attribute__((aligned(16))) Cpu {{
    uint64_t x[32], sp, pc, nzcv, tpidr, tpidrro, excl_addr, excl_val;
    void *thread; uint64_t fpcr, fpsr; uint8_t pad[176]; __int128 v[32];
}} Cpu;
int g_fnprof;
void fnprof_hit(uint64_t a, uint64_t lr, uint64_t x0) {{ (void)a; (void)lr; (void)x0; }}
void rt_dispatch(Cpu *c) {{ (void)c; }}
void rt_udf(Cpu *c, uint64_t pc) {{ (void)c; (void)pc; }}
void {f100}(Cpu *);
void {f110}(Cpu *);
int main(void) {{
    Cpu c; memset(&c, 0, sizeof c);
    c.x[0] = 5; c.x[1] = 3;
    {f100}(&c);
    printf("x2=%llu\n", (unsigned long long)c.x[2]);
    return c.x[2] == {want}ull ? 0 : 1;
}}
"#,
        f100 = f(0x100),
        f110 = f(0x110)
    )
}

fn build_and_run(case: &str, nso_bytes: &[u8], want: u64) -> Option<(String, String)> {
    let dir: PathBuf = std::env::temp_dir().join(format!("skyward-synth-game-{}-{case}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let nso = dir.join("synth.nso");
    std::fs::write(&nso, nso_bytes).unwrap();
    let outdir = dir.join("gen");
    let gen = Command::new(env!("CARGO_BIN_EXE_skywardgen"))
        .args(["synth", nso.to_str().unwrap(), &format!("0x{BASE:x}"), outdir.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        gen.status.success(),
        "skywardgen failed:\n{}\n{}",
        String::from_utf8_lossy(&gen.stdout),
        String::from_utf8_lossy(&gen.stderr)
    );
    let ll_path = outdir.join("lifted_synth_000.ll");
    let ir = std::fs::read_to_string(&ll_path).unwrap_or_else(|e| panic!("{}: {e}", ll_path.display()));
    assert!(ir.contains("define void @f_700000000100(ptr noalias %cpu)"));
    assert!(ir.contains("define void @f_700000000110(ptr noalias %cpu)"));
    let main_c = dir.join("main.c");
    std::fs::write(&main_c, harness(want)).unwrap();
    let exe = dir.join("prog");
    let cc = Command::new("clang").args(["-O1"]).arg(&ll_path).arg(&main_c).arg("-o").arg(&exe).output();
    let cc = match cc {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let _ = std::fs::remove_dir_all(&dir);
            return None;
        }
        Err(e) => panic!("spawn clang: {e}"),
    };
    assert!(cc.status.success(), "clang failed:\n{}\nIR:\n{ir}", String::from_utf8_lossy(&cc.stderr));
    let run = Command::new(&exe).output().unwrap();
    let text = format!("{}{}", String::from_utf8_lossy(&run.stdout), String::from_utf8_lossy(&run.stderr));
    assert!(run.status.success(), "synthetic program failed: {text}");
    let _ = std::fs::remove_dir_all(&dir);
    Some((ir, text))
}

#[test]
fn synthetic_game_runs_and_rebuilds_after_one_instruction() {
    // f100: x2 = (x0 + x1) - 1; bl f110; ret      f110: x2 = x2 * 2; ret  ->  x2 = 14
    const ADD: u32 = 0x8B01_0002; // add x2, x0, x1
    const SUB1: u32 = 0xD100_0442; // sub x2, x2, #1
    const BL_110: u32 = 0x9400_0002; // bl +8 (0x108 -> 0x110)
    const RET: u32 = 0xD65F_03C0;
    const ADD_X2: u32 = 0x8B02_0042; // add x2, x2, x2
    const ADD1: u32 = 0x9100_0442; // add x2, x2, #1
    let first = synthetic_nso(&[(0x100, &[ADD, SUB1, BL_110, RET]), (0x110, &[ADD_X2, RET])]);
    let Some((ir1, out1)) = build_and_run("first", &first, 14) else {
        eprintln!("synthetic_game: clang absent, skipping");
        return;
    };
    assert!(out1.contains("x2=14"), "{out1}");
    // Rebuild after one instruction changed: f110 now adds 1 instead of doubling -> x2 = 7 + 1 = 8.
    let second = synthetic_nso(&[(0x100, &[ADD, SUB1, BL_110, RET]), (0x110, &[ADD1, RET])]);
    let (ir2, out2) = build_and_run("second", &second, 8).expect("clang present");
    assert!(out2.contains("x2=8"), "{out2}");
    assert_ne!(ir1, ir2, "the one-instruction change must change the lifted IR");
}
