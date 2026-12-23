//! The production C build scheduler (runtime/gamebuild.c) with tiny generated programs and a real compiler. Only process
//! launching and resource lookup are bridged (harness/gamebuild_bridge.cpp, callbacks below); generation, cancellation,
//! receipts, repair, linking and publication run through runtime/gamebuild.c and the real cache. No game assets or
//! downloaded toolchains are needed (CC/CXX default to clang/clang++). Unix only (the scheduler is loaded with dlopen).
#![cfg(unix)]

use skyward_repotests::*;
use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

#[cfg_attr(target_os = "linux", link(name = "dl"))]
extern "C" {
    fn dlopen(path: *const c_char, flags: c_int) -> *mut c_void;
    fn dlsym(h: *mut c_void, name: *const c_char) -> *mut c_void;
    fn dlerror() -> *const c_char;
    fn kill(pid: i32, sig: i32) -> i32;
}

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

#[derive(Default)]
struct State {
    processes: HashMap<isize, (Child, Vec<String>)>,
    launched: Vec<Vec<String>>,
    next_id: isize,
    fail_compile: bool,
    fail_link: bool,
    oom_compiles: u32,
    max_parallel: usize,
    generator: String,
    compiler: String,
    relocated: String,
}
static STATE: Mutex<Option<State>> = Mutex::new(None);
static CANCEL_ENABLED: AtomicBool = AtomicBool::new(true);
static WORK: OnceLock<PathBuf> = OnceLock::new();

fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    let mut g = STATE.lock().unwrap();
    f(g.as_mut().expect("state"))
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
        let has_c = |c: &[String]| c.iter().any(|a| a == "-c");
        // The relocated compiler has identical bytes; invoke the installed copy with its platform resources.
        if command[0] == st.relocated {
            command[0] = st.compiler.clone();
        }
        if command[0] == st.generator {
            // the generator is an executable script: run it as it is
        } else if (st.fail_compile && has_c(&command)) || (st.fail_link && !has_c(&command)) {
            st.fail_compile = false;
            st.fail_link = false;
            command = vec![
                "sh".into(),
                "-c".into(),
                "echo 'noise line'; echo 'unit.c:3:5: error: synthetic failure'; echo '1 error generated.'; exit 7"
                    .into(),
            ];
        } else if st.oom_compiles > 0 && has_c(&command) {
            // the compiler gives up for lack of memory
            st.oom_compiles -= 1;
            command = vec![
                "sh".into(),
                "-c".into(),
                "sleep 1; echo 'fatal error: out of memory allocating 1 bytes'; exit 9".into(),
            ];
        }
        if has_c(&command) {
            let mut running = 0; // compilers only (the generator runs too)
            for (c, args) in st.processes.values_mut() {
                if c.try_wait().ok().flatten().is_none() && has_c(args) {
                    running += 1;
                }
            }
            st.max_parallel = st.max_parallel.max(1 + running);
        }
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
        st.processes.insert(id, (child, command));
        id
    })
}

extern "C" fn wait_cb(pid: isize, block: bool) -> c_int {
    loop {
        let done = with(|st| {
            let (child, _) = st.processes.get_mut(&pid).expect("known pid");
            match child.try_wait().unwrap() {
                Some(status) => {
                    st.processes.remove(&pid);
                    Some(status.code().unwrap_or_else(|| -status.signal().unwrap_or(1)))
                }
                None => None,
            }
        });
        match done {
            Some(code) => return code,
            None if !block => return -1,
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
}

fn kill_pid(pid: isize) {
    if let Some((mut child, _)) = with(|st| st.processes.remove(&pid)) {
        if child.try_wait().unwrap().is_none() {
            unsafe { kill(-(child.id() as i32), 9) };
        }
        let _ = child.wait();
    }
}
extern "C" fn kill_cb(pid: isize) {
    kill_pid(pid)
}
extern "C" fn progress_cb(_f: f64, _s: *const c_char) {}
extern "C" fn cancelled_cb() -> bool {
    let work = WORK.get().unwrap();
    CANCEL_ENABLED.load(Ordering::Relaxed)
        && work.join("main.generation").exists()
        && work.join("sdk.generation").exists()
        && fs::read_dir(work)
            .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == "receipt")).count())
            .unwrap_or(0)
            >= 2
}

fn count_ext(dir: &Path, ext: &str) -> usize {
    fs::read_dir(dir)
        .map(|d| d.flatten().filter(|e| e.path().extension().is_some_and(|x| x == ext)).count())
        .unwrap_or(0)
}
fn which(name: &str) -> PathBuf {
    std::env::split_paths(&std::env::var_os("PATH").unwrap())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| panic!("{name} not on PATH"))
}

const GENERATOR: &str = r#"#!/bin/sh
# a stand-in for the generator: <name> <source> <base> <outdir>
name=$1; out=$4
mkdir -p "$out"
for i in 0 1 2; do
    printf 'int %s_%03d(void) { return %d; }\n' "$name" "$i" "$i" > "$out/${name}_$(printf %03d $i).c"
    echo "$name: progress $((i+1))/3 files $((i+1))" >&2
    sleep 0.03
done
printf 'int %s_table(void) { return 3; }\n' "$name" > "$out/${name}_table.c"
"#;

#[test]
fn gamebuild_resume() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let scratch = Scratch::new("gbresume");
    let tmp = real(&scratch.0).unwrap();
    let (resources, game) = (tmp.join("resources"), tmp.join("game"));
    for d in [resources.join("runtime/hle"), resources.join("tools"), resources.join("build"), game.join("exefs")] {
        fs::create_dir_all(d).unwrap();
    }
    for n in ["cpu.h", "simd.h", "simd_fp.h", "gamelib.h"] {
        fs::write(resources.join("runtime").join(n), "/* fixture header */\n").unwrap();
    }
    fs::write(resources.join("tools/gamelib_entry.c"), "int cache_entry(void) { return 0; }\n").unwrap();
    fs::write(resources.join("runtime/hle/hle_symbols.txt"), "fixture\n").unwrap();
    let mut main: Vec<u8> = b"NSO0".to_vec();
    main.extend(vec![0u8; 0x3c]);
    main.extend([0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef]);
    main.extend(vec![0u8; 0x18]);
    main.extend(b"fixture main"); // (the build ID: the library id)
    fs::write(game.join("exefs/main"), &main).unwrap();
    fs::write(game.join("exefs/sdk"), b"fixture sdk").unwrap();
    let generator = tmp.join("generator.sh");
    fs::write(&generator, GENERATOR).unwrap();
    fs::set_permissions(&generator, fs::Permissions::from_mode(0o755)).unwrap();
    let compiler = which(&cc()[0]);
    let relocated = tmp.join("relocated").join(compiler.file_name().unwrap());
    // The scheduler: gamebuild.c with fixed ids, the C++ bridge and the real build cache, as a shared library.
    let gb_obj = scratch.path("gamebuild.o");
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
        .arg(&gb_obj)
        .current_dir(root())
        .status()
        .unwrap();
    assert!(st.success(), "compile gamebuild.c");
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
    fs::write(&bridge, include_str!("../harness/gamebuild_bridge.cpp")).unwrap();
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
            &gb_obj.to_string_lossy(),
            &extra_objs[0],
            &extra_objs[1],
            &extra_objs[2],
            &extra_objs[3],
            "-larchive",
            "-lz",
        ],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    std::env::set_var("LARECOMP_GEN", &generator);
    std::env::set_var("LARECOMP_CC", &compiler);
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
    let rebuild: extern "C" fn(*const c_char, *mut c_char, usize) -> bool =
        unsafe { std::mem::transmute(sym("build_cache_rebuild")) };
    let set_ram: extern "C" fn(u64) = unsafe { std::mem::transmute(sym("test_set_ram")) };
    *STATE.lock().unwrap() = Some(State {
        generator: generator.to_string_lossy().into_owned(),
        compiler: compiler.to_string_lossy().into_owned(),
        relocated: relocated.to_string_lossy().into_owned(),
        ..State::default()
    });
    let work = game.join(".gamebuild");
    WORK.set(work.clone()).unwrap();
    let res_c = CString::new(resources.to_string_lossy().as_bytes()).unwrap();
    test_init(res_c.as_ptr(), spawn_cb, wait_cb, kill_cb);
    let mut options = Options { progress: progress_cb, jobs: 1, cancelled: cancelled_cb };
    let game_c = CString::new(game.to_string_lossy().as_bytes()).unwrap();
    let mut why = vec![0u8; 1024];
    let mut run = |options: &Options| -> (bool, String) {
        with(|st| st.launched.clear());
        why[0] = 0;
        let ok = gamebuild_run(game_c.as_ptr(), options, why.as_mut_ptr() as *mut c_char, why.len());
        let n = why.iter().position(|&b| b == 0).unwrap_or(why.len());
        (ok, String::from_utf8_lossy(&why[..n]).into_owned())
    };
    let compiles =
        || with(|st| st.launched.iter().filter(|a| a.iter().any(|x| x == "-c")).cloned().collect::<Vec<_>>());
    let gens = |g: &str| with(|st| st.launched.iter().filter(|a| a[0] == g).cloned().collect::<Vec<_>>());
    let gen_s = generator.to_string_lossy().into_owned();
    let gen_by_name =
        || -> HashMap<String, Vec<String>> { gens(&gen_s).into_iter().map(|g| (g[1].clone(), g)).collect() };
    let ids = || -> Vec<PathBuf> {
        fs::read_dir(&game)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .filter(|p| {
                let n = p.file_name().unwrap().to_string_lossy().into_owned();
                n.starts_with("skywardgame.") && n.ends_with(".id")
            })
            .collect()
    };
    let id_has = |needle: &str| ids().iter().any(|p| String::from_utf8_lossy(&fs::read(p).unwrap()).contains(needle));
    let output = || -> PathBuf {
        fs::read_dir(&game)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| {
                let n = p.file_name().unwrap().to_string_lossy().into_owned();
                n.starts_with("skywardgame.") && !n.ends_with(".id")
            })
            .expect("library")
    };

    let (ok, why_s) = run(&options);
    assert!(!ok && why_s.contains("cancelled"), "{why_s}");
    assert!(work.join("in-progress").exists());
    let saved = count_ext(&work, "receipt");
    assert!(saved > 0 && saved < 9, "{saved}");
    CANCEL_ENABLED.store(false, Ordering::Relaxed);
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(gens(&gen_s).is_empty() && compiles().len() == 10 - saved, "{} compiles, {saved} saved", compiles().len());
    assert!(!work.join("main").exists() && !work.join("sdk").exists() && !work.join("in-progress").exists());
    let out = output();
    fs::write(work.join("main_000.o"), b"corrupt").unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(compiles().len() == 2 && gens(&gen_s).len() == 2);
    let before = sha256_hex(&fs::read(&out).unwrap());
    fs::create_dir_all(work.join("main")).unwrap();
    fs::write(work.join("main/main_000.c"), "corrupt source\n").unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    // the same generator, inputs and compiler: nothing is generated, the last build's objects are linked again (whatever
    // lies in the generated folder), into the same library
    assert!(gens(&gen_s).is_empty() && compiles().len() == 1);
    assert_eq!(sha256_hex(&fs::read(&out).unwrap()), before);
    with(|st| st.fail_link = true);
    let (ok, why_s) = run(&options);
    assert!(!ok && why_s.contains("link"), "{why_s}");
    assert!(!work.join("in-progress").exists());
    assert_eq!(sha256_hex(&fs::read(&out).unwrap()), before);
    fs::write(work.join("sdk_000.o"), b"corrupt").unwrap();
    with(|st| st.fail_compile = true);
    let (ok, why_s) = run(&options);
    assert!(!ok && why_s.contains("unit.c:3:5: error: synthetic failure"), "{why_s}"); // the first compiler error reaches the player, not "1 error generated."
    assert_eq!(sha256_hex(&fs::read(&out).unwrap()), before);
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert_eq!(compiles().len(), 2); // (the damaged one and the entry; the failure stopped the generators midway)
    let mut changed = main.clone();
    changed.extend(b"changed input");
    fs::write(game.join("exefs/main"), &changed).unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(gens(&gen_s).len() == 2 && compiles().len() == 1);
    fs::write(&generator, format!("{GENERATOR}# another generator version, the same functions\n")).unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(gens(&gen_s).len() == 2 && compiles().len() == 1); // (the entry only: an update keeps every chunk's object)
                                                               // A code mod's main (SKY-92, codemods.txt): the generator reads that file and is told it is a mod's (--modded-main), the
                                                               // sdk is untouched, the library gets an id of its own; without the file the game's own main is read again
    let modmain = tmp.join("modmain");
    fs::write(&modmain, [main.as_slice(), b"patched by a mod"].concat()).unwrap();
    let ms = modmain.to_string_lossy().into_owned();
    fs::write(game.join("codemods.txt"), format!("LASCODE1\nkey 0123456789abcdef0123456789abcdef\nmain {ms}\n"))
        .unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    let g = gen_by_name();
    assert!(g["main"][2] == ms && g["main"].iter().any(|a| a == "--modded-main"), "{g:?}");
    assert!(
        g["sdk"][2] == game.join("exefs/sdk").to_string_lossy() && !g["sdk"].iter().any(|a| a == "--modded-main"),
        "{g:?}"
    );
    assert!(id_has("-M01234567"));
    // ... with a patched sdk and a module of its own (SKY-90): generated as "extra" at the base the file names, in the entry's tables
    let modsdk = tmp.join("modsdk");
    fs::write(&modsdk, [main.as_slice(), b"sdk patched by a mod"].concat()).unwrap();
    let mod8 = tmp.join("modsub8");
    fs::write(&mod8, [main.as_slice(), b"the mod module"].concat()).unwrap();
    let (sds, m8s) = (modsdk.to_string_lossy().into_owned(), mod8.to_string_lossy().into_owned());
    fs::write(
        game.join("codemods.txt"),
        format!(
            "LASCODE2\nkey 89abcdef0123456789abcdef01234567\nmain {ms}\nsdk {sds}\nmodule subsdk8 702e0a1000 {m8s}\n"
        ),
    )
    .unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    let g = gen_by_name();
    let mut names: Vec<&String> = g.keys().collect();
    names.sort();
    assert_eq!(names, ["extra", "main", "sdk"], "{g:?}");
    assert!(
        g["sdk"][2] == sds && !g["sdk"].iter().any(|a| a == "--modded-main") && g["sdk"].iter().any(|a| a == "--hle"),
        "{g:?}"
    );
    assert!(
        g["extra"][2] == m8s && g["extra"][3] == "0x702e0a1000" && !g["extra"].iter().any(|a| a == "--hle"),
        "{g:?}"
    );
    assert!(compiles().iter().any(|c| c.iter().any(|a| a == "-DGAMELIB_EXTRA")), "{:?}", compiles()); // (the entry sees the module's tables)
    assert!(id_has("-M89abcdef"));
    fs::write(game.join("codemods.txt"), format!("LASCODE1\nkey 0123456789abcdef0123456789abcdef\nmain {ms}\n"))
        .unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    let mut names: Vec<String> = gens(&gen_s).into_iter().map(|g| g[1].clone()).collect();
    names.sort();
    assert!(names == ["main", "sdk"] && !compiles().iter().any(|c| c.iter().any(|a| a == "-DGAMELIB_EXTRA")));
    fs::remove_file(game.join("codemods.txt")).unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    let g = gen_by_name();
    assert!(
        g["main"][2] == game.join("exefs/main").to_string_lossy() && !g["main"].iter().any(|a| a == "--modded-main"),
        "{g:?}"
    );
    assert!(!ids().iter().any(|p| fs::read(p).unwrap().windows(2).any(|w| w == b"-M")));
    // Rebuild game code: the installed library stops counting, the objects stay
    let objs = |d: &Path| {
        let mut v: Vec<String> = fs::read_dir(d)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".o"))
            .collect();
        v.sort();
        v
    };
    let before_objs = objs(&work);
    assert!(!ids().is_empty());
    let mut why2 = vec![0u8; 1024];
    let ok = rebuild(game_c.as_ptr(), why2.as_mut_ptr() as *mut c_char, why2.len());
    assert!(ok);
    assert!(ids().is_empty() && objs(&work) == before_objs);
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(gens(&gen_s).len() == 2 && compiles().len() == 1 && !ids().is_empty()); // (asked for: generated and compared)
    fs::create_dir_all(relocated.parent().unwrap()).unwrap();
    fs::copy(&compiler, &relocated).unwrap(); // contents/mode only; macOS system file flags are not part of the identity
    std::env::set_var("LARECOMP_CC", &relocated);
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(gens(&gen_s).is_empty() && compiles().len() == 1); // moving the same binary does not recompile every object
    fs::write(resources.join("runtime/cpu.h"), "/* changed header */\n").unwrap();
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(gens(&gen_s).len() == 2 && compiles().len() == 9);
    fs::remove_file(work.join("sdk_table.receipt")).unwrap(); // a piece of the last build is gone: no shortcut
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(gens(&gen_s).len() == 2);
    // memory pressure: too many compilers at once is retried with fewer, not reported as the player's failure
    fs::write(resources.join("runtime/cpu.h"), "/* changed again */\n").unwrap();
    options.jobs = 4;
    with(|st| {
        st.oom_compiles = 2;
        st.max_parallel = 0;
    });
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert!(compiles().len() >= 9 + 2 && with(|st| st.oom_compiles) == 0);
    // on its own an out-of-memory compile is a real failure, and says so
    fs::write(resources.join("runtime/cpu.h"), "/* and again */\n").unwrap();
    options.jobs = 1;
    with(|st| st.oom_compiles = 1000);
    let (ok, why_s) = run(&options);
    assert!(!ok && why_s.contains("not enough memory") && why_s.contains("out of memory"), "{why_s}");
    with(|st| st.oom_compiles = 0);
    // the compilers running together are limited to what the RAM holds
    for pid in with(|st| st.processes.keys().copied().collect::<Vec<_>>()) {
        kill_pid(pid);
    } // (left behind by the failed run above)
    set_ram(300 << 20);
    options.jobs = 4;
    with(|st| st.max_parallel = 0);
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    assert_eq!(with(|st| st.max_parallel), 1);
    set_ram(0);
    // too little free disk is refused up front, with the numbers
    fs::write(resources.join("runtime/cpu.h"), "/* and the last */\n").unwrap();
    std::env::set_var("LARECOMP_BUILD_MIN_FREE", (1u64 << 62).to_string());
    let (ok, why_s) = run(&options);
    assert!(!ok && why_s.contains("free disk space"), "{why_s}");
    std::env::remove_var("LARECOMP_BUILD_MIN_FREE");
    let (ok, why_s) = run(&options);
    assert!(ok, "{why_s}");
    for pid in with(|st| st.processes.keys().copied().collect::<Vec<_>>()) {
        kill_pid(pid);
    }
}

/// The same with the scheduler in Rust, as the app has it.
#[cfg(target_os = "linux")]
#[test]
fn gamebuild_resume_rust_pool() {
    if have_cc() {
        again_with_the_rust_pool("gamebuild_resume");
    }
}
