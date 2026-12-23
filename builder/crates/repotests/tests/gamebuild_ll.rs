//! gamebuild.c with the Rust skywardgen's .ll units: they are compiled through gamebuild's scheduler, the FP/SIMD shim
//! objects join the link, the cache is reused, a corrupt cached object plus a touched shim header never link, the lift
//! artifacts are retained for symbolication, and the built library loads at ABI 3 with the right tables (also with
//! subsdk0/1 present). Plus the runtime pieces that read those tables: dispatch.c, the loader's overlap predicate and the
//! ABI-2 rejection in gamelib.c.
//!
//! Fixture: synthetic NSOs in a fake game dir, the real skywardgen binary as LARECOMP_GEN, host clang as LARECOMP_CC
//! (dev override), and the REAL runtime headers + simd_ffi.c + excl_ffi.c as the resource tree. Every fixture function
//! lifts (no coverage registry, no fallback helper). Only process launching
//! and resource lookup are bridged (harness/gbll_bridge.cpp); generation, scheduling, receipts and linking run through
//! the production runtime/gamebuild.c. No game files, no game launch. Unix only (dlopen).
#![cfg(unix)]

use skyward_repotests::*;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;

#[cfg_attr(target_os = "linux", link(name = "dl"))]
extern "C" {
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(h: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn kill(pid: i32, sig: i32) -> i32;
}
const RTLD_LAZY: c_int = 1;
const RTLD_GLOBAL: c_int = if cfg!(target_os = "macos") { 8 } else { 0x100 };

type SpawnFn = extern "C" fn(*const *const c_char, *const c_char, bool) -> isize;
type WaitFn = extern "C" fn(isize, bool) -> c_int;
type KillFn = extern "C" fn(isize);
type ProgressFn = extern "C" fn(f64, *const c_char);
type CancelFn = extern "C" fn() -> bool;
#[repr(C)]
struct Options {
    progress: ProgressFn,
    jobs: c_int,
    cancelled: CancelFn,
}

/// runtime/gamelib.h mirror at GAMELIB_ABI 3 (subsdk0/1 triplets appended after extra_*).
#[repr(C)]
struct GameLibTables {
    abi: u32,
    id: *const c_char,
    main_addrs: *const u64,
    sdk_addrs: *const u64,
    main_fns: *const *const c_void,
    sdk_fns: *const *const c_void,
    main_count: *const u64,
    sdk_count: *const u64,
    extra_addrs: *const u64,
    extra_fns: *const *const c_void,
    extra_count: *const u64,
    subsdk0_addrs: *const u64,
    subsdk1_addrs: *const u64,
    subsdk0_fns: *const *const c_void,
    subsdk1_fns: *const *const c_void,
    subsdk0_count: *const u64,
    subsdk1_count: *const u64,
}

#[derive(Default)]
struct State {
    processes: HashMap<isize, Child>,
    launched: Vec<Vec<String>>,
    next_id: isize,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);
static CANCEL: Mutex<Option<PathBuf>> = Mutex::new(None); // the game dir whose build is cancelled after generation, if any

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    f(STATE.lock().unwrap().as_mut().unwrap())
}

extern "C" fn spawn_cb(args: *const *const c_char, log: *const c_char, append: bool) -> isize {
    let mut command = Vec::new();
    unsafe {
        let mut i = 0;
        while !(*args.add(i)).is_null() {
            command.push(CStr::from_ptr(*args.add(i)).to_string_lossy().into_owned());
            i += 1;
        }
    }
    let log = unsafe { CStr::from_ptr(log) }.to_string_lossy().into_owned();
    with(|st| {
        st.launched.push(command.clone());
        let out = fs::OpenOptions::new().create(true).write(true).append(append).truncate(!append).open(&log).unwrap();
        let err = out.try_clone().unwrap();
        let child = Command::new(&command[0])
            .args(&command[1..])
            .stdout(Stdio::from(out))
            .stderr(Stdio::from(err))
            .process_group(0)
            .spawn()
            .unwrap_or_else(|e| panic!("{command:?}: {e}"));
        st.next_id += 1;
        let id = st.next_id;
        st.processes.insert(id, child);
        id
    })
}
extern "C" fn wait_cb(pid: isize, block: bool) -> c_int {
    loop {
        let done = with(|st| {
            let child = st.processes.get_mut(&pid).expect("known pid");
            child.try_wait().unwrap().map(|s| {
                st.processes.remove(&pid);
                s.code().unwrap_or_else(|| -s.signal().unwrap_or(1))
            })
        });
        match done {
            Some(c) => return c,
            None if !block => return -1,
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
}
extern "C" fn kill_cb(pid: isize) {
    if let Some(mut child) = with(|st| st.processes.remove(&pid)) {
        if child.try_wait().unwrap().is_none() {
            unsafe { kill(-(child.id() as i32), 9) };
        }
        let _ = child.wait();
    }
}
extern "C" fn progress_cb(_f: f64, _s: *const c_char) {}
extern "C" fn cancelled_cb() -> bool {
    let Some(dir) = CANCEL.lock().unwrap().clone() else { return false };
    let w = dir.join(".gamebuild");
    w.join("main.generation").exists()
        && w.join("sdk.generation").exists()
        && fs::read_dir(&w)
            .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "receipt")).count())
            .unwrap_or(0)
            >= 2
}

// ---- synthetic NSOs (layout mirrors the extractor/lifter fixtures)
const MAIN_BASE: u64 = 0x7000000000;
const SDK_BASE: u64 = 0x7040000000;
const RET: u32 = 0xD65F03C0;
const NOP: u32 = 0xD503201F;
const ADD_IMM1: u32 = 0x91000420; // add x0, x0, #1
const ADD_IMM2: u32 = 0x91000820; // add x0, x0, #2
const TEXT_SIZE: usize = 0x0200;
const BUILD_ID_HEX: &str = "D824D4B1BBD45D03668380D6D041BA4CA00A64FF";
const TOTAL_MAIN: u64 = 0x2D033000;
const TOTAL_SUBSDK0: u64 = 0x9C8000;
const TOTAL_SUBSDK1: u64 = 0x6A6000;
const SUBSDK0_BASE: u64 = MAIN_BASE + TOTAL_MAIN;
const SUBSDK1_BASE: u64 = SUBSDK0_BASE + TOTAL_SUBSDK0;
const SUBSDK8_BASE: u64 = 0x702E0A1000;

fn synthetic_nso(syms: &[(usize, u32, u32)]) -> Vec<u8> {
    let (dyn_addr, mod0, bss_start, bss_end, hash, strtab_a, symtab_a) =
        (0x0400usize, 0x0080usize, 0x0400 + 0x0800, 0x0400 + 0x0800 + 0x0100, 0x0460usize, 0x0468usize, 0x0480usize);
    let mut image = vec![0u8; 0x1000];
    le32(&mut image, 4, mod0 as u32);
    put(&mut image, mod0, b"MOD0");
    for (i, target) in [dyn_addr, bss_start, bss_end, 0, 0, 0x0100].iter().enumerate() {
        put(&mut image, mod0 + 4 + i * 4, &((*target as i64 - mod0 as i64) as i32).to_le_bytes());
    }
    for (i, (tag, val)) in [(5u64, strtab_a as u64), (4, hash as u64), (6, symtab_a as u64), (0, 0)].iter().enumerate()
    {
        le64(&mut image, dyn_addr + i * 16, *tag);
        le64(&mut image, dyn_addr + i * 16 + 8, *val);
    }
    le32(&mut image, hash, 0);
    le32(&mut image, hash + 4, 1 + syms.len() as u32);
    let mut strtab = vec![0u8];
    let mut offsets = Vec::new();
    for idx in 0..syms.len() {
        offsets.push(strtab.len());
        strtab.extend(format!("f{idx}\0").bytes());
    }
    put(&mut image, strtab_a, &strtab);
    for (i, (off, w1, w2)) in syms.iter().enumerate() {
        le32(&mut image, symtab_a + i * 24, offsets[i] as u32);
        image[symtab_a + i * 24 + 4] = 0x12; // GLOBAL FUNC
        le16(&mut image, symtab_a + i * 24 + 6, 1);
        le64(&mut image, symtab_a + i * 24 + 8, *off as u64);
        le64(&mut image, symtab_a + i * 24 + 16, 0x10);
        le32(&mut image, *off, *w1);
        le32(&mut image, off + 4, *w2);
        le32(&mut image, off + 8, NOP);
        le32(&mut image, off + 12, NOP);
    }
    let fill_from = syms.iter().map(|(o, _, _)| o + 0x10).max().unwrap();
    for off in (fill_from..TEXT_SIZE).step_by(4) {
        le32(&mut image, off, NOP);
    }
    let mut raw = vec![0u8; 0x100 + 0x200 + 0x200 + 0x800];
    put(&mut raw, 0, b"NSO0");
    for (i, (file_off, mem_off, size)) in
        [(0x100usize, 0usize, 0x200usize), (0x300, 0x200, 0x200), (0x500, 0x400, 0x800)].iter().enumerate()
    {
        le32(&mut raw, 0x10 + i * 0x10, *file_off as u32);
        le32(&mut raw, 0x14 + i * 0x10, *mem_off as u32);
        le32(&mut raw, 0x18 + i * 0x10, *size as u32);
        le32(&mut raw, 0x60 + i * 4, *size as u32);
        let seg = image[*mem_off..mem_off + size].to_vec();
        put(&mut raw, *file_off, &seg);
    }
    le32(&mut raw, 0xC, 0);
    le32(&mut raw, 0x3C, 0x100);
    put(&mut raw, 0x40, &hex_bytes(BUILD_ID_HEX));
    raw
}
fn hex_bytes(h: &str) -> Vec<u8> {
    (0..h.len() / 2).map(|i| u8::from_str_radix(&h[i * 2..i * 2 + 2], 16).unwrap()).collect()
}

/// Point gamebuild at a mod-carried copy of the synthetic main (codemods.txt LASCODE1): the generator then runs main
/// with --modded-main, so patch sites outside the tiny synthetic text skip instead of stopping generation.
fn drive_main_modded(game: &Path) {
    let modmain = game.join("modmain");
    fs::write(&modmain, synthetic_nso(&[(0x100, ADD_IMM1, RET)])).unwrap();
    fs::write(
        game.join("codemods.txt"),
        format!("LASCODE1\nkey 0123456789abcdef0123456789abcdef\nmain {}\n", modmain.display()),
    )
    .unwrap();
}
fn make_game(dir: &Path, subsdk: bool) {
    fs::create_dir_all(dir.join("exefs")).unwrap();
    fs::write(dir.join("exefs/main"), synthetic_nso(&[(0x100, ADD_IMM1, RET)])).unwrap();
    drive_main_modded(dir);
    fs::write(dir.join("exefs/sdk"), synthetic_nso(&[(0x100, ADD_IMM1, RET), (0x110, ADD_IMM2, RET)])).unwrap();
    if subsdk {
        fs::write(dir.join("exefs/subsdk0"), synthetic_nso(&[(0x100, ADD_IMM1, RET)])).unwrap();
        fs::write(dir.join("exefs/subsdk1"), synthetic_nso(&[(0x100, ADD_IMM2, RET)])).unwrap();
    }
}
fn which(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{name} not on PATH"))
}
fn skywardgen_binary() -> PathBuf {
    let st = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["build", "-q", "-p", "skywardgen"])
        .current_dir(root().join("builder"))
        .status()
        .unwrap();
    assert!(st.success(), "cargo build -p skywardgen");
    let target =
        std::env::var_os("CARGO_TARGET_DIR").map(PathBuf::from).unwrap_or_else(|| root().join("builder/target"));
    let bin = target.join("debug/skywardgen");
    assert!(bin.exists(), "{}", bin.display());
    bin
}
fn mtime(p: &Path) -> std::time::SystemTime {
    fs::metadata(p).unwrap().modified().unwrap()
}
fn glob_out(game: &Path) -> PathBuf {
    fs::read_dir(game)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| {
            let n = p.file_name().unwrap().to_string_lossy().into_owned();
            n.starts_with("skywardgame.") && !n.ends_with(".id")
        })
        .expect("library")
}
fn tables(lib: &Path) -> &'static GameLibTables {
    let h = unsafe { dlopen(CString::new(lib.to_string_lossy().as_bytes()).unwrap().as_ptr(), RTLD_LAZY) };
    assert!(!h.is_null(), "dlopen {}: {}", lib.display(), unsafe { CStr::from_ptr(dlerror()) }.to_string_lossy());
    let entry = unsafe { dlsym(h, c"skywardgame_tables".as_ptr()) };
    assert!(!entry.is_null());
    let f: extern "C" fn() -> *const GameLibTables = unsafe { std::mem::transmute(entry) };
    unsafe { &*f() }
}
fn read_u64(p: *const u64, i: usize) -> u64 {
    unsafe { *p.add(i) }
}

#[test]
fn gamebuild_ll() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let scratch = Scratch::new("gbll");
    let tmp = real(&scratch.0).unwrap();
    let gen = skywardgen_binary();
    let compiler = which(&cc()[0]);
    let (resources, game) = (tmp.join("resources"), tmp.join("game"));
    fs::create_dir_all(resources.join("runtime/hle")).unwrap();
    fs::create_dir_all(resources.join("tools")).unwrap();
    for n in [
        "cpu.h",
        "simd.h",
        "simd_fp.h",
        "gamelib.h",
        "codemods.h",
        "simd_ffi.h",
        "simd_ffi.c",
        "excl_ffi.h",
        "excl_ffi.c",
    ] {
        fs::copy(root().join("runtime").join(n), resources.join("runtime").join(n)).unwrap();
    }
    fs::copy(root().join("tools/gamelib_entry.c"), resources.join("tools/gamelib_entry.c")).unwrap();
    fs::copy(root().join("runtime/hle/hle_symbols.txt"), resources.join("runtime/hle/hle_symbols.txt")).unwrap();
    make_game(&game, false);
    std::env::set_var("LARECOMP_GEN", &gen);
    std::env::set_var("LARECOMP_CC", &compiler);
    std::env::remove_var("LARECOMP_LL");
    // the scheduler library: gamebuild.c + the bridge + the real build cache
    let obj = scratch.path("gamebuild.o");
    let st = Command::new(&cc()[0])
        .args(&cc()[1..])
        .args([
            "-std=gnu11",
            "-fPIC",
            "-Iruntime",
            "-DGAMELIB_ID=\"cache-fixture\"",
            "-DGAMELIB_CFLAGS=\"-O0 -fPIC\"",
            "-DGAMELIB_SHARED=\"-shared\"",
            "-c",
            "runtime/gamebuild.c",
            "-o",
        ])
        .arg(&obj)
        .current_dir(root())
        .status()
        .unwrap();
    assert!(st.success());
    let mut extra_objs = Vec::new();
    for src in ["runtime/zig_bundle.c", "runtime/mods/arch_safe.c", "runtime/zip_safe.c"] {
        let o = scratch.path(&format!("{}.o", src.replace('/', "_")));
        let st = Command::new(&cc()[0])
            .args(&cc()[1..])
            .args(["-std=gnu11", "-fPIC", "-Iruntime", "-c", src, "-o"])
            .arg(&o)
            .current_dir(root())
            .status()
            .unwrap();
        assert!(st.success(), "compile {src}");
        extra_objs.push(o.to_string_lossy().into_owned());
    }
    extra_objs.push(compile_pool_object(&scratch));
    let bridge = scratch.path("bridge.cpp");
    fs::write(&bridge, include_str!("../harness/gbll_bridge.cpp")).unwrap();
    let cxx_cmd: Vec<String> = std::env::var("CXX")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.split_whitespace().map(str::to_string).collect())
        .unwrap_or_else(|| vec!["clang++".into()]);
    let lib_path = compile_with(
        &cxx_cmd,
        &scratch,
        "scheduler.so",
        &[
            "-shared",
            "-fPIC",
            "-pthread",
            "-std=c++17",
            "-Iruntime",
            "-x",
            "c++",
            &bridge.to_string_lossy(),
            "runtime/build_cache.cpp",
            "-x",
            "none",
            &obj.to_string_lossy(),
            &extra_objs[0],
            &extra_objs[1],
            &extra_objs[2],
            &extra_objs[3],
            "-larchive",
            "-lz",
        ],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let lib = unsafe { dlopen(CString::new(lib_path.to_string_lossy().as_bytes()).unwrap().as_ptr(), 2) };
    assert!(!lib.is_null(), "dlopen: {}", unsafe { CStr::from_ptr(dlerror()) }.to_string_lossy());
    let sym = |n: &str| {
        let p = unsafe { dlsym(lib, CString::new(n).unwrap().as_ptr()) };
        assert!(!p.is_null(), "missing symbol {n}");
        p
    };
    let test_init: extern "C" fn(*const c_char, SpawnFn, WaitFn, KillFn) =
        unsafe { std::mem::transmute(sym("test_init")) };
    let gamebuild_run: extern "C" fn(*const c_char, *const Options, *mut c_char, usize) -> bool =
        unsafe { std::mem::transmute(sym("gamebuild_run")) };
    let clear_cache: extern "C" fn(*const c_char, *mut c_char, usize) -> bool =
        unsafe { std::mem::transmute(sym("build_cache_clear")) };
    *STATE.lock().unwrap() = Some(State::default());
    let res_c = CString::new(resources.to_string_lossy().as_bytes()).unwrap();
    test_init(res_c.as_ptr(), spawn_cb, wait_cb, kill_cb);
    let options = Options { progress: progress_cb, jobs: 2, cancelled: cancelled_cb };
    let run = |dir: &Path| -> (bool, String) {
        with(|st| st.launched.clear());
        let mut why = vec![0u8; 1024];
        let dc = CString::new(dir.to_string_lossy().as_bytes()).unwrap();
        let ok = gamebuild_run(dc.as_ptr(), &options, why.as_mut_ptr() as *mut c_char, why.len());
        let n = why.iter().position(|&b| b == 0).unwrap_or(why.len());
        (ok, String::from_utf8_lossy(&why[..n]).into_owned())
    };
    let compiles =
        || with(|st| st.launched.iter().filter(|a| a.iter().any(|x| x == "-c")).cloned().collect::<Vec<_>>());
    let compiled = |name: &str| compiles().iter().any(|a| a.iter().any(|x| x.ends_with(name)));
    let work = game.join(".gamebuild");

    // Run 1: .ll units compile (with the unit opt from the .ll header, not the -O0 of GAMELIB_CFLAGS), the shim builds and
    // links, the gamelib publishes. Nothing is queued as a C chunk: every unit is .ll.
    let (ok, why) = run(&game);
    assert!(ok, "{why}");
    for f in [
        "lifted_sdk_000.o",
        "lifted_main_000.o",
        "simd_ffi.o",
        "excl_ffi.o",
        "lifted_sdk_000.receipt",
        "simd_ffi.receipt",
        "excl_ffi.receipt",
    ] {
        assert!(
            work.join(f).exists(),
            "{f}: {:?}",
            fs::read_dir(&work).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>()
        );
    }
    let ll_compiles: Vec<Vec<String>> =
        compiles().into_iter().filter(|a| a.iter().any(|x| x.ends_with("lifted_sdk_000.ll"))).collect();
    assert!(!ll_compiles.is_empty(), "{:?}", compiles());
    let plain = |a: &&Vec<String>| a.iter().any(|x| x == "-O0") && a.iter().any(|x| x == "-disable-llvm-passes");
    assert!(ll_compiles.iter().any(|a| plain(&a)), "{ll_compiles:?}"); // the sdk unit (header O1): not hot, compiled quickly
    assert!(
        compiled("simd_ffi.c") && compiled("excl_ffi.c") && !compiled("sdk_000.c") && !compiled("main_000.c"),
        "{:?}",
        compiles()
    );
    let output = glob_out(&game);
    assert!(fs::metadata(&output).unwrap().len() > 1000);
    // The built gamelib references host data symbols (g_fnprof, cpu.h FN_ENTER) that the app exe normally provides; stub
    // them in a preloaded library so the tables can be read.
    let host_c = scratch.path("host_stub.c");
    fs::write(&host_c, "#include <stdint.h>\nvolatile int g_fnprof;\nvolatile int g_rt_unwind;\nvoid fnprof_hit(uint64_t a, uint64_t b, uint64_t c) { (void)a; (void)b; (void)c; }\n").unwrap();
    let host_so = scratch.path("host_stub.so");
    assert!(Command::new(&cc()[0])
        .args(&cc()[1..])
        .args(["-shared", "-fPIC"])
        .arg(&host_c)
        .arg("-o")
        .arg(&host_so)
        .status()
        .unwrap()
        .success());
    let hs = unsafe {
        dlopen(CString::new(host_so.to_string_lossy().as_bytes()).unwrap().as_ptr(), RTLD_LAZY | RTLD_GLOBAL)
    };
    assert!(!hs.is_null());
    // absent-subsdk shape: an ABI-3 entry with zero subsdk statics; main/sdk intact
    let t1 = tables(&output);
    assert_eq!(t1.abi, 3);
    assert_eq!(read_u64(t1.main_count, 0), 1);
    assert_eq!(read_u64(t1.sdk_count, 0), 2);
    assert_eq!(read_u64(t1.main_addrs, 0), MAIN_BASE + 0x100);
    assert_eq!(read_u64(t1.sdk_addrs, 1), SDK_BASE + 0x110);
    assert_eq!(read_u64(t1.subsdk0_count, 0), 0);
    assert_eq!(read_u64(t1.subsdk1_count, 0), 0);
    let id1 = unsafe { CStr::from_ptr(t1.id) }.to_string_lossy().into_owned();
    assert!(!id1.contains("-S"), "{id1}"); // the no-subsdk id is exactly the pre-fix id
                                           // §2.8 retention: publish cleans the generated sources, but this build's .ll unit + addr-map must survive under
                                           // .gamebuild/cache/lift/<module>/ for post-publish symbolication.
    let retained = work.join("cache/lift/sdk");
    assert!(retained.join("lifted_sdk_000.ll").exists() && retained.join("addr-map.tsv").exists());
    assert!(
        fs::read(retained.join("lifted_sdk_000.ll")).unwrap().windows(10).any(|w| w == b"; lifted O"),
        "unit header"
    );
    assert!(fs::read(retained.join("addr-map.tsv")).unwrap().windows(12).any(|w| w == b"f_7040000100"));
    let retained_main = work.join("cache/lift/main");
    assert!(retained_main.join("addr-map.tsv").exists());
    assert!(fs::read(retained_main.join("addr-map.tsv")).unwrap().windows(12).any(|w| w == b"f_7000000100"));
    // Run 2: cache reuse - generation re-runs after publish, but every object except the always-rebuilt entry is reused by
    // source-hash receipt: .ll/shim objects keep their mtimes.
    let mt = |n: &str| mtime(&work.join(n));
    let before = [
        ("lifted_sdk_000.o", mt("lifted_sdk_000.o")),
        ("simd_ffi.o", mt("simd_ffi.o")),
        ("excl_ffi.o", mt("excl_ffi.o")),
        ("lifted_main_000.o", mt("lifted_main_000.o")),
    ];
    let (ok, why) = run(&game);
    assert!(ok, "{why}");
    for (n, t) in &before {
        assert_eq!(mt(n), *t, "{n}");
    }
    assert!(!compiled("lifted_sdk_000.ll") && !compiled("simd_ffi.c") && !compiled("excl_ffi.c"), "{:?}", compiles());
    // Review Focus 5: corrupt one cached .o and touch simd.h (a cache identity input) - the next run must rebuild, never
    // link corrupt.
    fs::write(work.join("lifted_sdk_000.o"), b"corrupt").unwrap();
    use std::io::Write;
    fs::OpenOptions::new()
        .append(true)
        .open(resources.join("runtime/simd.h"))
        .unwrap()
        .write_all(b"\n/* touched by the fixture */\n")
        .unwrap();
    let before = [
        ("lifted_sdk_000.o", mt("lifted_sdk_000.o")),
        ("simd_ffi.o", mt("simd_ffi.o")),
        ("excl_ffi.o", mt("excl_ffi.o")),
    ];
    let (ok, why) = run(&game);
    assert!(ok, "{why}");
    assert_ne!(fs::read(work.join("lifted_sdk_000.o")).unwrap(), b"corrupt");
    for (n, t) in &before {
        assert_ne!(mt(n), *t, "{n} must be rebuilt");
    }
    assert!(compiled("lifted_sdk_000.ll"), "{:?}", compiles());
    assert!(output.exists() && fs::metadata(&output).unwrap().len() > 1000);
    assert!(
        work.join("cache/lift/sdk/lifted_sdk_000.ll").exists() && work.join("cache/lift/sdk/addr-map.tsv").exists()
    ); // retention survives the second publish too
       // F7: an identity change wipes the build tree at open but must exempt the retained cache/lift tree, so the
       // still-installed previous library keeps its symbolication artifacts during the upgrade build (observed here via a
       // cancelled upgrade run: publish - and with it re-retention - never happens).
    fs::OpenOptions::new()
        .append(true)
        .open(resources.join("runtime/simd.h"))
        .unwrap()
        .write_all(b"\n/* identity change for F7 fixture */\n")
        .unwrap();
    *CANCEL.lock().unwrap() = Some(game.clone());
    let (ok, why) = run(&game);
    *CANCEL.lock().unwrap() = None;
    assert!(!ok && why.contains("cancelled"), "{why}");
    assert!(work.join("cache/lift/sdk/lifted_sdk_000.ll").exists(), "identity wipe must exempt cache/lift");
    assert!(work.join("cache/lift/main/addr-map.tsv").exists());
    // present-subsdk shape: exefs/subsdk0 + exefs/subsdk1 generate both modules at their bases and the entry exposes their tables
    let game4 = tmp.join("game4");
    make_game(&game4, true);
    let (ok, why) = run(&game4);
    assert!(ok, "{why}");
    let t4 = tables(&glob_out(&game4));
    assert_eq!(t4.abi, 3);
    // the implementation's subsdk1 base (recovered from its table) must land subsdk8 exactly (runtime/codemods.h)
    let impl_sub1 = read_u64(t4.subsdk1_addrs, 0) - 0x100;
    assert_eq!(impl_sub1 + TOTAL_SUBSDK1, SUBSDK8_BASE, "{impl_sub1:#x}");
    assert_eq!(
        (
            read_u64(t4.main_count, 0),
            read_u64(t4.sdk_count, 0),
            read_u64(t4.subsdk0_count, 0),
            read_u64(t4.subsdk1_count, 0)
        ),
        (1, 2, 1, 1)
    );
    assert_eq!(read_u64(t4.subsdk0_addrs, 0), SUBSDK0_BASE + 0x100);
    assert_eq!(read_u64(t4.subsdk1_addrs, 0), SUBSDK1_BASE + 0x100);
    // both subsdk files present: the built library id carries -S11, and therefore differs from the no-subsdk library above
    let id4 = unsafe { CStr::from_ptr(t4.id) }.to_string_lossy().into_owned();
    assert!(id4.contains("-S11"), "{id4}");
    assert_ne!(id4, id1);
    let gens: Vec<Vec<String>> = with(|st| {
        st.launched.iter().filter(|a| a.len() > 3 && (a[1] == "subsdk0" || a[1] == "subsdk1")).cloned().collect()
    });
    assert!(
        gens.iter()
            .any(|a| a[1] == "subsdk0"
                && u64::from_str_radix(a[3].trim_start_matches("0x"), 16).unwrap() == SUBSDK0_BASE),
        "{gens:?}"
    );
    assert!(
        gens.iter()
            .any(|a| a[1] == "subsdk1"
                && u64::from_str_radix(a[3].trim_start_matches("0x"), 16).unwrap() == SUBSDK1_BASE),
        "{gens:?}"
    );
    // dispatch: the real dispatch.c resolves a subsdk0 address, keeps main/sdk, never matches the empty subsdk1 table.
    // (Linux harness only: the hle section bounds are ELF linker symbols.)
    if cfg!(target_os = "linux") {
        let disp_c = scratch.path("dispatch_harness.c");
        fs::write(&disp_c, include_str!("../harness/gbll_dispatch.c")).unwrap();
        let disp_so = scratch.path("dispatch_harness.so");
        assert!(Command::new(&cc()[0])
            .args(&cc()[1..])
            .args(["-shared", "-fPIC", "-pthread", "-std=gnu11", "-Iruntime"])
            .arg(&disp_c)
            .arg("runtime/dispatch.c")
            .arg("-o")
            .arg(&disp_so)
            .current_dir(root())
            .status()
            .unwrap()
            .success());
        let d = unsafe { dlopen(CString::new(disp_so.to_string_lossy().as_bytes()).unwrap().as_ptr(), 2) };
        assert!(!d.is_null(), "{}", unsafe { CStr::from_ptr(dlerror()) }.to_string_lossy());
        let f = |n: &str| -> extern "C" fn() -> *const c_void {
            unsafe { std::mem::transmute(dlsym(d, CString::new(n).unwrap().as_ptr())) }
        };
        let lookup: extern "C" fn(u64) -> *const c_void =
            unsafe { std::mem::transmute(dlsym(d, c"dispatch_lookup".as_ptr())) };
        let init: extern "C" fn() = unsafe { std::mem::transmute(dlsym(d, c"dispatch_init".as_ptr())) };
        init();
        assert_eq!(lookup(MAIN_BASE + 0x100), f("test_fn_main")());
        assert_eq!(lookup(SDK_BASE + 0x100), f("test_fn_sdk")());
        assert_eq!(lookup(SUBSDK0_BASE + 0x100), f("test_fn_sub0")(), "dispatch must resolve a subsdk0 address");
        assert!(lookup(SUBSDK1_BASE + 0x100).is_null(), "empty subsdk1 table must never match");
        assert!(lookup(MAIN_BASE + 0x200).is_null());
    }
    // loader adjacency: overlap checks run on 4 KiB-rounded totals, so the supported back-to-back layout must NOT fatal
    // despite 16 KiB-rounded loader sizes overhanging; a genuine overlap must still be caught.
    let lh_c = scratch.path("loader_harness.c");
    fs::write(&lh_c, include_str!("../harness/gbll_loader.c")).unwrap();
    let lh =
        compile(&scratch, "loader_harness", &["-O0", "-std=gnu11", "-Iruntime", &lh_c.to_string_lossy(), "-pthread"]);
    let r = run_env(&lh, &[], &[], &[], 60);
    assert!(r.ok() && r.stdout.contains("LOADER_HARNESS_OK"), "{:?} {}", r.code, r.both());
    // loader-level regressions (Linux: the harness backs the fixed guest bases with mmap): a corrupt/truncated/overlapping
    // subsdk must warn and be skipped - never FATAL at startup; a contractual extra-module overlap still FATALs.
    if cfg!(target_os = "linux") {
        let scenario = |name: &str, files: &[(&str, Vec<u8>)], extra: Option<(&Vec<u8>, u64)>| {
            let scen = tmp.join("loader_scen").join(name);
            fs::create_dir_all(&scen).unwrap();
            for (f, data) in files {
                fs::write(scen.join(f), data).unwrap();
            }
            let mut args = vec!["load".to_string(), scen.to_string_lossy().into_owned()];
            if let Some((data, base)) = extra {
                let ex = tmp.join("loader_scen").join(format!("{name}_extra"));
                fs::write(&ex, data).unwrap();
                args.push(ex.to_string_lossy().into_owned());
                args.push(format!("{base:#x}"));
            }
            let argv: Vec<&str> = args.iter().map(String::as_str).collect();
            run_env(&lh, &argv, &[], &[], 60)
        };
        let expect_boot = |r: &Ran, names: &[&str], skipping: Option<&str>| {
            assert!(r.ok(), "{:?} {}", r.code, r.both());
            assert!(
                r.stdout.contains(&format!("LOAD_OK nmodules={} names={}", names.len(), names.join(","))),
                "{}",
                r.both()
            );
            assert!(!r.stdout.contains("FATAL") && !r.stderr.contains("FATAL"), "{}", r.both());
            match skipping {
                Some(s) => assert!(r.stderr.contains(&format!("skipping {s}")), "{}", r.stderr),
                None => assert!(!r.stderr.contains("skipping"), "{}", r.stderr),
            }
        };
        let valid = synthetic_nso(&[(0x100, ADD_IMM1, RET)]);
        let mut bad_magic = valid.clone();
        bad_magic[0..4].copy_from_slice(b"NOPE");
        expect_boot(
            &scenario(
                "corrupt_magic",
                &[("main", valid.clone()), ("sdk", valid.clone()), ("subsdk0", bad_magic)],
                None,
            ),
            &["main", "sdk"],
            Some("subsdk0"),
        );
        expect_boot(
            &scenario(
                "truncated",
                &[("main", valid.clone()), ("sdk", valid.clone()), ("subsdk0", valid[..0x100].to_vec())],
                None,
            ),
            &["main", "sdk"],
            Some("subsdk0"),
        );
        let mut over = valid.clone();
        le32(&mut over, 0x3C, 0x12FCE000); // bss: subsdk0 total now reaches sdk
        expect_boot(
            &scenario("overlap", &[("main", valid.clone()), ("sdk", valid.clone()), ("subsdk0", over)], None),
            &["main", "sdk"],
            Some("subsdk0"),
        );
        expect_boot(
            &scenario(
                "valid",
                &[
                    ("main", valid.clone()),
                    ("sdk", valid.clone()),
                    ("subsdk0", valid.clone()),
                    ("subsdk1", valid.clone()),
                ],
                None,
            ),
            &["main", "sdk", "subsdk0", "subsdk1"],
            None,
        );
        let r =
            scenario("extra_overlap", &[("main", valid.clone()), ("sdk", valid.clone())], Some((&valid, MAIN_BASE)));
        assert!(
            r.code == Some(42) && format!("{}{}", r.stdout, r.stderr).contains("FATAL"),
            "{:?} {}",
            r.code,
            r.both()
        );
    }
    // ABI-2 rejection: a genuine ABI-2 entry (abi=2, matching id) fed through the real gamelib_load must be rejected by
    // the abi check, never silently loaded. (One shot per process: gamelib_load latches `tried`.)
    let game5 = tmp.join("game5");
    fs::create_dir_all(game5.join("exefs")).unwrap();
    fs::write(game5.join("exefs/main"), synthetic_nso(&[(0x100, ADD_IMM1, RET)])).unwrap();
    let abi2_c = scratch.path("abi2_entry.c");
    fs::write(&abi2_c, include_str!("../harness/gbll_abi2.c")).unwrap();
    let abi2_so = scratch.path("abi2game.so");
    assert!(Command::new(&cc()[0])
        .args(&cc()[1..])
        .args(["-shared", "-fPIC", "-pthread", "-std=gnu11"])
        .arg(&abi2_c)
        .arg("-o")
        .arg(&abi2_so)
        .status()
        .unwrap()
        .success());
    let gl_c = scratch.path("gamelib_stubs.c");
    fs::write(&gl_c, include_str!("../harness/gbll_gamelib_stubs.c")).unwrap();
    let gl_so = scratch.path("gamelib_harness.so");
    assert!(Command::new(&cc()[0])
        .args(&cc()[1..])
        .args(["-shared", "-fPIC", "-pthread", "-std=gnu11", "-Iruntime", "-DGAMELIB_ID=\"harness-id\""])
        .arg(&gl_c)
        .arg("runtime/gamelib.c")
        .arg("-o")
        .arg(&gl_so)
        .current_dir(root())
        .status()
        .unwrap()
        .success());
    let glh = unsafe { dlopen(CString::new(gl_so.to_string_lossy().as_bytes()).unwrap().as_ptr(), 2) };
    assert!(!glh.is_null(), "{}", unsafe { CStr::from_ptr(dlerror()) }.to_string_lossy());
    let gamelib_load: extern "C" fn(*const c_char, *mut c_char, usize) -> bool =
        unsafe { std::mem::transmute(dlsym(glh, c"gamelib_load".as_ptr())) };
    std::env::set_var("LARECOMP_GAME_LIB", &abi2_so);
    let mut why2 = vec![0u8; 256];
    let g5 = CString::new(game5.to_string_lossy().as_bytes()).unwrap();
    assert!(
        !gamelib_load(g5.as_ptr(), why2.as_mut_ptr() as *mut c_char, why2.len()),
        "an ABI-2 entry must be rejected, not silently loaded"
    );
    let w = String::from_utf8_lossy(&why2[..why2.iter().position(|&b| b == 0).unwrap_or(why2.len())]).into_owned();
    assert!(w.contains("another version"), "{w}");
    std::env::remove_var("LARECOMP_GAME_LIB");
    // The explicit clear-cache action clears the whole .gamebuild tree (except .lock), retained lift artifacts included.
    let mut cwhy = vec![0u8; 1024];
    let gc = CString::new(game.to_string_lossy().as_bytes()).unwrap();
    assert!(clear_cache(gc.as_ptr(), cwhy.as_mut_ptr() as *mut c_char, cwhy.len()));
    assert!(!work.join("cache").exists());
    for pid in with(|st| st.processes.keys().copied().collect::<Vec<_>>()) {
        kill_cb(pid);
    }
}

/// The same with the scheduler in Rust, as the app has it.
#[cfg(target_os = "linux")]
#[test]
fn gamebuild_ll_rust_pool() {
    if have_cc() {
        again_with_the_rust_pool("gamebuild_ll");
    }
}
