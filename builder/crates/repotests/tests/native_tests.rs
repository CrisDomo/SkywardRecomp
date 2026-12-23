//! The remaining compile-and-run checks: ones that loop over cases, need a scratch folder, an environment, a library
//! (curl, FFmpeg) or a few extra assertions beyond the C harness's exit code. Game-free, GPU-free.

use skyward_repotests::*;
use std::fs;

fn skip_no_cc() -> bool {
    if have_cc() {
        return false;
    }
    eprintln!("SKIP no C compiler");
    true
}

/// Code-mod state and the game code library id (runtime/codemods.h, runtime/gamelib.h, SKY-92).
#[test]
fn codemods() {
    ctest("codemods", &["-std=gnu11", "-I.", "-x", "c", "tools/test_codemods.c", "-lm"], &[], &["codemods: ok"]);
    let rt = read("runtime/rt.h");
    let cm = read("runtime/codemods.h");
    let a = define_hex(&rt, "MAIN_BASE").expect("MAIN_BASE in rt.h");
    let b = define_hex(&cm, "CODEMODS_MAIN_BASE").expect("CODEMODS_MAIN_BASE in codemods.h");
    assert_eq!(a, b, "rt.h MAIN_BASE and codemods.h CODEMODS_MAIN_BASE must agree");
}

fn cases_loop(name: &str, cflags: &[&str], strip_env: &dyn Fn(&str) -> bool, label: &str) {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new(name);
    let exe = compile(&dir, name, cflags);
    let n: usize = run(&exe, &[]).stdout.trim().parse().expect("case count on stdout");
    let unset: Vec<String> = std::env::vars().map(|(k, _)| k).filter(|k| strip_env(k)).collect();
    let unset_refs: Vec<&str> = unset.iter().map(String::as_str).collect();
    let mut failed = Vec::new();
    for i in 0..n {
        let r = run_env(&exe, &[&i.to_string()], &[], &unset_refs, 60);
        print!("{}", r.stdout);
        if !r.ok() {
            failed.push(format!("case {i}: {}{}", r.stdout, r.stderr));
        }
    }
    println!("{} of {n} {label} cases passed", n - failed.len());
    assert!(n > 0 && failed.is_empty(), "{failed:#?}");
}

/// Dynamic resolution's controller (runtime/nvn/output_scale.c) against a simulated GPU: each case's factor path.
#[test]
fn dynres() {
    cases_loop(
        "dynres",
        &[
            "-std=gnu11",
            "-O1",
            "-Iruntime",
            "runtime/nvn/output_scale.c",
            "runtime/nvn/gpu_caps.c",
            "runtime/nvn/fg_account.c",
            "tools/test_dynres.c",
            "-lm",
        ],
        &|k| k == "LARECOMP_LOG_DYNRES",
        "dynamic resolution",
    );
}

/// Frame pacing (runtime/nvn/pace.c): each case with no LARECOMP_* setting in the environment.
#[test]
fn pace() {
    cases_loop(
        "pace",
        &[
            "-std=gnu11",
            "-O1",
            "-DPACE_TEST",
            "-Iruntime",
            "runtime/nvn/pace.c",
            "runtime/nvn/fg_account.c",
            "tools/test_pace.c",
            "-lm",
        ],
        &|k| k.starts_with("LARECOMP_"),
        "frame pacing",
    );
}

/// Slow-frame log (runtime/nvn/slowframe.c): load-window frames are only counted unless LARECOMP_SLOW_FRAME_LOADS=1.
#[test]
fn slowframe() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("slowframe");
    let exe = compile(
        &dir,
        "slowframe-test",
        &[
            "-std=gnu11",
            "-D_FILE_OFFSET_BITS=64",
            "-Iruntime",
            "-Iruntime/nvn",
            "tools/test_slowframe.c",
            "runtime/nvn/slowframe.c",
        ],
    );
    let lines = |mode: &[&str]| {
        let r = run(&exe, mode);
        assert!(r.ok(), "{}", r.stderr);
        r.both().lines().filter(|l| l.starts_with("[slow] frame")).map(str::to_string).collect::<Vec<_>>()
    };
    let default = lines(&[]);
    assert!(default.len() == 1 && default[0].contains("Dungeon") && !default[0].contains("(load)"), "{default:?}");
    let loads = lines(&["loads"]);
    assert_eq!(loads.len(), 2, "{loads:?}");
    assert!(loads[0].contains("(load)") && loads[0].contains("Dungeon") && !loads[1].contains("(load)"), "{loads:?}");
}

/// The fatal path's watchdog (runtime/fatal_timeout.c, issue #19): armed for 1 s, a blocked process must be ended by the OS.
#[test]
fn fatal_timeout() {
    if skip_no_cc() {
        return;
    }
    const ARMED_SECS: f64 = 1.0;
    const MAX_SECS: u64 = 5;
    let dir = Scratch::new("fatalto");
    let exe = compile(
        &dir,
        "fatal-timeout-test",
        &["-std=gnu11", "-Wall", "-I.", "-x", "c", "tools/test_fatal_timeout.c", "runtime/fatal_timeout.c"],
    );
    let start = std::time::Instant::now();
    let mut cmd = std::process::Command::new(&exe);
    cmd.current_dir(root())
        .env_remove("LARECOMP_FATAL_DIALOG_SECS")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(
            start.elapsed().as_secs() < MAX_SECS * 2,
            "still blocked after {} s, the watchdog did not fire",
            MAX_SECS * 2
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    };
    let elapsed = start.elapsed().as_secs_f64();
    // The watchdog's own kill only: SIGALRM on POSIX, TerminateProcess(..., 3) on Windows.
    #[cfg(unix)]
    let killed = {
        use std::os::unix::process::ExitStatusExt;
        status.signal() == Some(14) || status.code() == Some(128 + 14)
    };
    #[cfg(not(unix))]
    let killed = status.code() == Some(3);
    assert!(killed, "ended with {status:?}, not the watchdog's kill");
    assert!(elapsed < MAX_SECS as f64, "ended after {elapsed:.1} s, armed for {ARMED_SECS} s");
}

/// Game-files delete guard (runtime/paths.c): links and folders outside the data root are never deleted through.
#[test]
fn delete_guard() {
    if skip_no_cc() {
        return;
    }
    let plat = if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    };
    let mut flags: Vec<String> = Vec::new();
    if let Ok(deps) = std::env::var("DEPS") {
        flags = vec![
            format!("-I{deps}/include"),
            format!("-L{deps}/lib"),
            format!("-Wl,-rpath,{deps}/lib"),
            "-lSDL3".into(),
        ];
    } else if let Some(f) = pkg_config(&["sdl3"]) {
        flags = f;
    } else if cfg!(target_os = "macos") {
        let brew = std::process::Command::new("brew")
            .arg("--prefix")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or("/opt/homebrew".into());
        flags = vec![format!("-I{brew}/include"), format!("-L{brew}/lib"), "-lSDL3".into()];
    }
    let extra: &[&str] = match plat {
        "macos" => &["-framework", "CoreFoundation"],
        "linux" => &["-pthread", "-ldl"],
        _ => &[
            "-D_FILE_OFFSET_BITS=64",
            "-D_POSIX_THREAD_SAFE_FUNCTIONS",
            "-D_CRT_RAND_S",
            "-DWIN32_LEAN_AND_MEAN",
            "-DNOMINMAX",
            "-lwinmm",
            "-lole32",
            "-lshell32",
            "-lcomdlg32",
            "-luuid",
            "-ladvapi32",
        ],
    };
    let platform_c = format!("runtime/platform/{plat}.c");
    let mut args: Vec<&str> =
        vec!["-std=gnu11", "-Iruntime", "runtime/paths.c", &platform_c, "tools/test_delete_guard.c"];
    args.extend(flags.iter().map(String::as_str));
    args.extend(extra);
    let dir = Scratch::new("delguard");
    let exe = compile(&dir, "delete-guard-test", &args);
    let scratch = dir.path("scratch");
    fs::create_dir_all(&scratch).unwrap();
    expect_ok(plat, &run(&exe, &[&scratch.to_string_lossy()]), &["all checks passed"]);
}

/// The Shadows setting (issue #602) against the production translator and scale code.
#[test]
fn shadow_map() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("shadowmap");
    let exe = compile(
        &dir,
        "shadow-map-test",
        &[
            "-std=gnu11",
            "-O1",
            "-w",
            "-Iruntime",
            "runtime/nvn/output_scale.c",
            "runtime/nvn/gpu_caps.c",
            "runtime/nvn/fg_account.c",
            "runtime/nvn/maxwell/translate.c",
            "tools/test_shadow_map.c",
            "-lm",
        ],
    );
    let r = run_env(&exe, &[], &[], &["LARECOMP_SHADOW_SCALE"], 60);
    expect_ok("shadow_map", &r, &[]);
}

/// The preset patch probe (C++).
#[test]
fn preset_patch() {
    if !on_path(&cxx()[0]) {
        return eprintln!("SKIP no C++ compiler");
    }
    let dir = Scratch::new("presetpatch");
    let exe = compile_with(
        &cxx(),
        &dir,
        "preset_patch_probe",
        &["-std=c++17", "-O1", "-Iruntime", "tools/test_preset_patch.cpp"],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    expect_ok("preset_patch", &run(&exe, &[]), &[]);
}

/// Save handling: every tools/test_save_*.c (save_backup has its own test) against a scratch save folder.
#[test]
fn save() {
    if skip_no_cc() {
        return;
    }
    let mut sources: Vec<String> = fs::read_dir(root().join("tools"))
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with("test_save_") && n.ends_with(".c") && n != "test_save_backup.c")
        .collect();
    sources.sort();
    assert!(!sources.is_empty());
    for name in sources {
        let dir = Scratch::new("save");
        let rel = format!("tools/{name}");
        // (game_find.c: test_host_fs.h pulls in fs.c, whose base_open gates on game_is_romfs_dir; plain C)
        let exe = compile(
            &dir,
            "test",
            &[
                "-std=gnu11",
                "-O2",
                "-D_FILE_OFFSET_BITS=64",
                "-pthread",
                "-Iruntime",
                &rel,
                "runtime/game_find.c",
                "runtime/mods/linkle_repair.c",
            ],
        );
        let save = dir.path("save");
        fs::create_dir_all(&save).unwrap();
        let r = run_env(&exe, &[&save.to_string_lossy()], &[], &[], 30);
        assert!(r.ok(), "{name}: {}{}", r.stdout, r.stderr);
    }
}

/// The mods HTTP client (runtime/mods/mods_http.c) against its probe; LARECOMP_MODS_LIVE=1 also talks to the network.
#[test]
fn mods_http() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modshttp");
    let lib = if cfg!(windows) { "-lwinhttp" } else { "-lcurl" };
    let exe = compile(
        &dir,
        "mods_http_probe",
        &["-std=gnu11", "-O1", "-Iruntime", "tools/test_mods_http.c", "runtime/mods/mods_http.c", lib],
    );
    let live = std::env::var("LARECOMP_MODS_LIVE").ok().filter(|v| v == "1");
    let set: Vec<(&str, &str)> = live.iter().map(|_| ("LARECOMP_MODS_LIVE", "1")).collect();
    let r = run_env(&exe, &[], &set, &[], 60);
    assert!(r.ok(), "{}{}", r.stderr.trim(), r.stdout.trim());
}

/// Movie audio (runtime/hle/movie.c): mime per codec, s16 for every sample format, on synthetic webm.
#[test]
fn movie_audio() {
    if skip_no_cc() {
        return;
    }
    let Some(libs) = pkg_config(&["libavformat", "libavcodec", "libavutil", "libswscale"]) else {
        return eprintln!("SKIP no pkg-config FFmpeg");
    };
    let dir = Scratch::new("movieaudio");
    let encoders = std::process::Command::new("ffmpeg")
        .args(["-hide_banner", "-encoders"])
        .output()
        .ok()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned());
    let mut names = Vec::new();
    for (name, codec) in [("vorbis.webm", "libvorbis"), ("opus.webm", "libopus")] {
        if !encoders.as_deref().is_some_and(|e| e.contains(codec)) {
            eprintln!("movie audio: SKIP {name}, ffmpeg or its {codec} encoder missing (synthetic formats still run)");
            continue;
        }
        let ok = std::process::Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1:sample_rate=48000",
                "-ac",
                "2",
                "-c:a",
                codec,
            ])
            .arg(dir.path(name))
            .status()
            .unwrap()
            .success();
        assert!(ok, "ffmpeg failed to make {name}");
        names.push(name);
    }
    let mut args: Vec<&str> = vec!["-std=gnu11", "-O1", "tools/test_movie_audio.c"];
    args.extend(libs.iter().map(String::as_str));
    if !cfg!(windows) {
        args.push("-pthread");
    }
    args.push("-lm");
    let exe = compile(&dir, "movie-audio-test", &args);
    let d = dir.0.to_string_lossy().into_owned();
    let mut run_args: Vec<&str> = vec![&d];
    run_args.extend(names.iter().copied());
    expect_ok("movie_audio", &run(&exe, &run_args), &["PASS"]);
}

/// NTSC movie frame rates are rounded, not truncated (movie track frame-rate metadata).
#[test]
fn movie_frame_rate() {
    let cc = cc_or("clang++");
    if !on_path(&cc[0]) {
        return eprintln!("SKIP no compiler");
    }
    let Some(libs) = pkg_config(&["libavformat", "libavcodec", "libavutil", "libswresample", "libswscale"]) else {
        return eprintln!("SKIP no pkg-config FFmpeg");
    };
    let dir = Scratch::new("movierate");
    let mut args: Vec<&str> = vec!["-std=gnu17", "-I.", "-x", "c", "tools/test_movie_frame_rate.c"];
    args.extend(libs.iter().map(String::as_str));
    args.push("-lm");
    let exe = compile_with(&cc, &dir, "movie-frame-rate-test", &args).unwrap_or_else(|e| panic!("{e}"));
    expect_ok("movie_frame_rate", &run(&exe, &[]), &["frame-rate metadata: ok"]);
}

/// Movie output-buffer mode (runtime/hle/movie.c): texture buffer renders into the texture; a byte buffer stays NV12.
#[test]
fn movie_texture_output() {
    if skip_no_cc() {
        return;
    }
    let Some(libs) = pkg_config(&["libavformat", "libavcodec", "libavutil", "libswscale"]) else {
        return eprintln!("SKIP no pkg-config FFmpeg");
    };
    let dir = Scratch::new("movietex");
    let mut args: Vec<&str> = vec!["-std=gnu17", "-I.", "-x", "c", "tools/test_movie_texture_output.c"];
    args.extend(libs.iter().map(String::as_str));
    args.push("-lm");
    let exe = compile(&dir, "movie-texture-test", &args);
    expect_ok("movie_texture_output", &run(&exe, &[]), &["movie texture output: ok"]);
}

/// The mod static audit (runtime/mods/mods_audit.c): valid/broken/warn fixtures and the tested flag.
#[test]
fn mods_audit() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modsaudit");
    let exe = compile(
        &dir,
        "mods-audit-test",
        &["-std=gnu11", "-O1", "-Iruntime", "tools/test_mods_audit.c", "runtime/mods/mods_audit.c"],
    );
    expect_ok("mods_audit", &run(&exe, &[]), &["fixtures: ok"]);
}

/// The install-time character model repair (runtime/mods/linkle_repair.c): malformed input and a made-up head model;
/// the byte-compare against the Rust pipeline on a real archive is a local check (no game files in CI).
#[test]
fn linkle_repair() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("linklerepair");
    let exe = compile(
        &dir,
        "linkle-repair-test",
        &["-std=gnu11", "-O1", "-Iruntime", "tools/test_linkle_repair.c", "runtime/mods/linkle_repair.c"],
    );
    expect_ok("linkle_repair", &run(&exe, &[]), &["linkle_repair fixtures ok"]);
}

/// AV1 CPU movie option (runtime/hle/movie.c): off refuses AV1; on picks the CPU decoder (dav1d / libaom) when built in.
#[test]
fn movie_av1() {
    if skip_no_cc() {
        return;
    }
    let Some(libs) = pkg_config(&["libavformat", "libavcodec", "libavutil", "libswscale"]) else {
        return eprintln!("SKIP no pkg-config FFmpeg");
    };
    let dir = Scratch::new("movieav1");
    let mut args: Vec<&str> = vec!["-std=gnu17", "-I.", "-x", "c", "tools/test_movie_av1.c"];
    args.extend(libs.iter().map(String::as_str));
    args.push("-lm");
    if !cfg!(windows) {
        args.push("-pthread");
    }
    let exe = compile(&dir, "movie-av1-test", &args);
    expect_ok("movie_av1", &run(&exe, &[]), &["movie AV1 CPU option: ok"]);
}

/// The compile scheduler (runtime/compile_pool.h) in Rust, as the app links it, from C and with real processes: order,
/// memory, retries, failures, giving up (tools/test_compile_pool.c). The C one runs in gamebuild_resume and gamebuild_ll.
#[test]
fn compile_pool() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let dir = Scratch::new("compilepool");
    let (lib, after) = rust_runtime_library(&dir);
    let args = [&["-std=gnu11", "-O1", "-Iruntime", "tools/test_compile_pool.c", lib.as_str()][..], after].concat();
    let exe = compile(&dir, "compile_pool", &args);
    expect_ok("compile_pool", &run(&exe, &[]), &["compile_pool: ok (processes"]);
}

/// The build cache (runtime/build_cache.cpp) against its probe. (The Windows reparse-tag harness is Windows-only.)
#[test]
fn build_cache() {
    let cxx = cxx();
    if !on_path(&cxx[0]) {
        return eprintln!("SKIP no C++ compiler");
    }
    let dir = Scratch::new("buildcache");
    let exe = compile_with(
        &cxx,
        &dir,
        "cache-test",
        &["-x", "c++", "-std=c++17", "-pthread", "-Iruntime", "runtime/build_cache.cpp", "tools/test_build_cache.cpp"],
    )
    .unwrap_or_else(|e| panic!("{e}"));
    let data = dir.path("data");
    let r = run(&exe, &[&data.to_string_lossy()]);
    assert!(r.ok(), "{}", r.both());
}
