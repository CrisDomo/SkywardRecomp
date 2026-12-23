//! Compile-and-run C checks: each is a tools/test_*.c harness against the real runtime headers/sources.
//! (Formerly one tools/test_*.py wrapper each.) No game files, no GPU.

use skyward_repotests::*;

macro_rules! ct {
    ($name:ident, [$($c:expr),* $(,)?], [$($r:expr),* $(,)?], [$($e:expr),* $(,)?]) => {
        #[test]
        fn $name() { ctest(stringify!($name), &[$($c),*], &[$($r),*], &[$($e),*]); }
    };
}

ct!(
    actor_census,
    [
        "-std=gnu11",
        "-O1",
        "-Wall",
        "-Wextra",
        "-Iruntime",
        "runtime/nvn/vulkan/actor_census.c",
        "tools/test_actor_census.c",
        "-lm"
    ],
    [],
    []
);
ct!(audio_downmix, ["-std=gnu11", "-I.", "-x", "c", "tools/test_audio_downmix.c", "-lm"], [], ["audio downmix: ok"]);
ct!(bridge_proto, ["-std=gnu11", "-I.", "-x", "c", "tools/test_bridge_proto.c", "-lm"], [], ["bridge proto: ok"]);
ct!(dlss_guard, ["-std=gnu11", "-Wall", "-Wextra", "-Iruntime", "tools/test_dlss_guard.c"], ["@SCRATCH"], []);
ct!(
    fps_target,
    ["-std=gnu11", "-Iruntime", "-Iruntime/hle", "tools/test_fps_target.c", "-lm"],
    [],
    ["all checks passed"]
);
ct!(
    framegen_sched,
    ["-std=gnu11", "-O1", "-Wall", "-Wextra", "-DFRAMEGEN_SCHED_PURE_ONLY", "-Iruntime", "tools/test_framegen_sched.c"],
    [],
    ["test_framegen_sched: OK"]
);
ct!(
    frameinterp,
    [
        "-std=gnu11",
        "-DFRAMEINTERP_SCHED_ONLY",
        "-Wall",
        "-Wextra",
        "runtime/nvn/vulkan/frameinterp.c",
        "tools/test_frameinterp.c",
        "-lm"
    ],
    [],
    ["test_frameinterp: OK", "17 passes", "reset 0"]
);
ct!(
    fsr,
    ["-std=gnu11", "-O1", "-Wall", "-Wextra", "-Iruntime", "runtime/nvn/vulkan/fsr_why.c", "tools/test_fsr.c", "-lm"],
    [],
    []
);
ct!(
    game_find,
    ["-std=gnu11", "-Wall", "-Iruntime", "runtime/game_find.c", "tools/test_game_find.c"],
    ["@SCRATCH"],
    ["all checks passed"]
);
ct!(game_scene, ["-std=gnu11", "-Wall", "-Wextra", "-Iruntime", "tools/test_game_scene.c"], [], []);
ct!(
    freecam,
    ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-Iruntime", "tools/test_freecam.c"],
    [],
    ["all cases passed"]
);
ct!(
    kb_stick,
    ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-Iruntime", "tools/test_kb_stick.c"],
    [],
    ["all cases passed"]
);
ct!(
    hud_census,
    [
        "-std=gnu11",
        "-O1",
        "-Wall",
        "-Wextra",
        "-Iruntime",
        "runtime/nvn/vulkan/hud_census.c",
        "tools/test_hud_census.c"
    ],
    [],
    []
);
ct!(mouse_sword, ["-std=gnu11", "-Iruntime", "tools/test_mouse_sword.c"], [], []);
ct!(mouse_drag, ["-std=gnu11", "-O1", "-Wall", "-I.", "-Iruntime", "tools/test_mouse_drag.c", "-lm"], [], []);
ct!(prompt_mouse, ["-std=gnu11", "-Wall", "-Werror", "tools/test_prompt_mouse.c"], [], ["prompt mouse ok"]);
ct!(pcache, ["-std=gnu11", "-Iruntime", "tools/test_pcache.c"], [], ["all checks passed"]);
ct!(present_measure, ["-std=gnu11", "-O1", "-Wall", "-Wextra", "-Iruntime", "tools/test_present_measure.c"], [], []);
ct!(present_slots, ["-std=gnu11", "-O1", "-Wall", "-Wextra", "-Iruntime", "tools/test_present_slots.c"], [], []);
ct!(sound_mix, ["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-Iruntime", "tools/test_sound_mix.c"], [], []);
ct!(ss_cheats, ["-std=gnu11", "-Wall", "-Iruntime", "tools/test_ss_cheats.c", "-lm"], [], []);

// What a fatal error is, for the crash dialog (runtime/crash_class.c).
ct!(
    crash_class,
    ["-std=gnu11", "-O1", "-Wall", "-Wextra", "-Iruntime", "runtime/crash_class.c", "tools/test_crash_class.c"],
    [],
    ["crash class: ok"]
);

ct!(stick, ["-std=gnu11", "-I.", "-x", "c", "tools/test_stick.c", "-lm"], [], ["stick deadzone: ok"]);
ct!(
    temporal,
    ["-std=gnu11", "-O1", "-w", "-Iruntime", "runtime/nvn/temporal.c", "tools/test_temporal.c", "-lm"],
    [],
    []
);
ct!(
    temporal_chain,
    [
        "-std=gnu11",
        "-O1",
        "-w",
        "-Iruntime",
        "runtime/nvn/temporal.c",
        "runtime/nvn/temporal_chain.c",
        "tools/test_temporal_chain.c",
        "-lm"
    ],
    [],
    []
);
ct!(widescreen_hud, ["-std=gnu11", "-I.", "-x", "c", "tools/test_widescreen_hud.c", "-lm"], [], ["widescreen hud: ok"]);
ct!(zr_tap, ["-std=gnu11", "-Iruntime", "tools/test_zr_tap.c"], [], []);
ct!(
    perfstat,
    [
        "-std=gnu11",
        "-D_FILE_OFFSET_BITS=64",
        "-Iruntime",
        "tools/test_perfstat.c",
        "runtime/perfstat.c",
        "-lm",
        "-lpthread"
    ],
    [],
    ["busy p50 12.0 p95 12.0 p99 12.0", "all checks passed"]
);
ct!(rando, ["-std=gnu11", "-I.", "-x", "c", "tools/test_rando.c"], [], ["rando: ok"]);

// SS HD's actor sound list walks (runtime/hle/sound_list.c; issues #56, #62, #69): a valid list is walked whole and never
// written to; a node that is not the actor's own (another actor's, zeroed, unmapped) ends the walk and the list is
// repaired. (The patched-walk half of the former Python test exercised the removed Python C emitter; the Rust lifter's
// patch lowering is covered in builder/crates/sem.)
ct!(
    sound_list,
    ["-std=gnu11", "-Wall", "-Werror", "-O1", "-Iruntime", "tools/test_sound_list.c", "runtime/hle/sound_list.c"],
    [],
    ["all checks passed"]
);

// Arabic text writer: host-only C++ test (tools/test_arabic.cpp) against the real runtime/hle/arabic.cpp and hooks.c.
#[test]
fn arabic() {
    if !have_cc() || !on_path(&cxx()[0]) {
        return eprintln!("arabic: SKIP no C++ compiler");
    }
    let dir = Scratch::new("arabic");
    let exe = compile_with(&cxx(), &dir, "arabic", &["-std=c++17", "-O1", "-Iruntime", "tools/test_arabic.cpp", "-lm"])
        .unwrap();
    expect_ok("arabic", &run(&exe, &[]), &["Arabic reader, layout, icon measurement and replay passed"]);
}

// Build-cache digest properties (tools/test_cache_sha256_prop.cpp against runtime/cache_sha256.h):
// streaming == one-shot for every split, FIPS vectors, padding-boundary lengths.
#[test]
fn cache_sha256_prop() {
    if !have_cc() || !on_path(&cxx()[0]) {
        return eprintln!("cache_sha256_prop: SKIP no C++ compiler");
    }
    let dir = Scratch::new("cache_sha256_prop");
    let exe = compile_with(
        &cxx(),
        &dir,
        "cache_sha256_prop",
        &["-std=c++17", "-O1", "-Wall", "-Wextra", "-Iruntime", "tools/test_cache_sha256_prop.cpp"],
    )
    .unwrap();
    expect_ok("cache_sha256_prop", &run(&exe, &[]), &["cache_sha256_prop: ok"]);
}

// Viewport placement properties (tools/test_output_scale_prop.c against runtime/nvn/output_scale.c):
// the drawn image always fits the window; the authentic-16:9 box is exact and centered.
ct!(
    output_scale_prop,
    [
        "-std=gnu11",
        "-O1",
        "-Wall",
        "-Wextra",
        "-Iruntime",
        "runtime/nvn/output_scale.c",
        "runtime/nvn/gpu_caps.c",
        "runtime/nvn/fg_account.c",
        "tools/test_output_scale_prop.c",
        "-lm"
    ],
    [],
    ["output_scale_prop: ok"]
);

// The Metal state filter sends only changes and never leaves the encoder with something else (runtime/nvn/mtl_state.h).
ct!(mtl_state, ["-std=gnu11", "-O1", "-Wall", "-Wextra", "-Iruntime", "tools/test_mtl_state.c"], [], ["mtl state: ok"]);

// The DLSS / FSR files of an older version are found and kept (tools/test_upscaler_cache.cpp, runtime/upscaler_cache.cpp).
#[test]
fn upscaler_cache() {
    if !have_cc() || !on_path(&cxx()[0]) {
        return eprintln!("upscaler_cache: SKIP no C++ compiler");
    }
    let dir = Scratch::new("upscaler");
    let args = [
        "-std=c++17",
        "-O1",
        "-Wall",
        "-Wextra",
        "-Iruntime",
        "runtime/upscaler_cache.cpp",
        "tools/test_upscaler_cache.cpp",
    ];
    let exe = compile_with(&cxx(), &dir, "upscaler_cache", &args).unwrap();
    expect_ok("upscaler_cache", &run(&exe, &[&dir.path("t").to_string_lossy()]), &["upscaler cache: ok"]);
}

// The shipped compiler archive (zig.7z): extracted once into the data folder cache (runtime/zig_bundle.c).

ct!(
    zig_bundle,
    [
        "-std=gnu11",
        "-O1",
        "-Wall",
        "-Iruntime",
        "runtime/zig_bundle.c",
        "runtime/mods/arch_safe.c",
        "runtime/zip_safe.c",
        "tools/test_zig_bundle.c",
        "-larchive",
        "-lz"
    ],
    ["@SCRATCH"],
    ["zig bundle: ok"]
);
