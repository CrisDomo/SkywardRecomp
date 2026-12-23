//! Vulkan backend logic extracted from the production sources by marker comments and run against stubs, with no GPU:
//! the overlay's command buffer (device.c), and the CPU / GPU overlap state machines (exec.c).

use skyward_repotests::*;

macro_rules! h {
    ($f:literal) => {
        include_str!(concat!("../harness/", $f))
    };
}

/// The overlay's command buffer (device.c vk_overlay_begin / vk_overlay_end): ImGui records into a secondary command
/// buffer while the recorder thread is on, and the window image's command buffer only after a drain.
#[test]
fn vulkan_overlay() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read_at_ref("runtime/nvn/vulkan/device.c");
    let block = between(&source, "// ---- the overlay (menu.mm menu_render", "static void save_window_image(");
    let dir = Scratch::new("overlay");
    let exe = compile_text(
        &dir,
        "overlay.c",
        &format!("{}{}{}", h!("overlay_pre.c"), block, h!("overlay_post.c")),
        &["-std=gnu11", "-O1", "-Wall"],
        &[],
    );
    for mode in ["on", "off", "direct"] {
        let r = run_env(&exe, &[mode], &[], &["LARECOMP_VK_OVERLAY_DIRECT"], 10);
        assert!(r.ok() && r.stdout == "ok\n", "{mode}: {:?} {}", r.code, r.both());
    }
}

/// CPU / GPU overlap (exec.c): the deferred frame fence and the storage snapshot state machine.
#[test]
fn vulkan_overlap() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/nvn/vulkan/exec.c");
    let defer = between(&source, "static uint64_t overlap_defer(", "\nuint64_t renderer_fence_seq(");
    let snap = between(&source, "#define SNAP_HALF", "// (debug) LARECOMP_LOG_BINDS=1:");
    let gmap = between(
        &source,
        "// ---- gmap_build (builder/crates/repotests/tests/vulkan_harness.rs",
        "// ---- end gmap_build",
    );
    let decide = between(&source, "#define VK_OVERLAP_DEFAULT", "static _Atomic uint64_t g_last_gpu_frame_ticks;");
    assert!(decide.contains("VK_OVERLAP_DEFAULT 1"), "the default is on where the write watch is available (Beta 5)");
    assert!(snap.contains("static void snap_ring_import_tail(void);"));
    let defer_harness = format!("{}{}{}", h!("overlap_defer_pre.c"), defer, h!("overlap_defer_post.c"));
    // overlap_on: the switch, the default, and the automatic off without page write tracking
    let decide_harness = format!("{}{}{}", h!("overlap_decide_pre.c"), decide, h!("overlap_decide_post.c"));
    let snap_harness = format!("{}{}{}", h!("overlap_snap_pre.c"), snap, h!("overlap_snap_post.c"));
    // gmap_build: the fast-copy table and the store report's bit mapping
    let gmap_harness = format!("{}{}{}", h!("overlap_gmap_pre.c"), gmap, h!("overlap_gmap_post.c"));
    let dir = Scratch::new("overlap");
    let nvn = root().join("runtime/nvn/maxwell");
    let nvn_s = nvn.to_string_lossy().into_owned();
    // the GLSL the translator emits for a compute store: gfindw at the store, gfind at the load, and gfindw's report
    let gl = compile_text(
        &dir,
        "glsl_store.c",
        h!("overlap_glsl_driver.c"),
        &["-std=gnu11", "-O1", "-w", "-I", &nvn_s],
        &[&format!("{nvn_s}/translate.c"), "-lm"],
    );
    let r = run_env(&gl, &[], &[], &[], 30);
    assert!(r.ok(), "{}", r.both());
    let out = r.stdout;
    let flag = format!("gfast_.w[{}u + i] = gmap[16].y;", (32u64 << 20) / 4 - 64);
    assert!(
        out.contains("fw = ok ? gfindw(uint(ga))") && out.contains("fw = ok ? gfind(uint(ga))"),
        "the store looks up with gfindw, the load with gfind"
    );
    let want = format!("uint gfindw(uint g) {{ uint n = gmap[16].x; for (uint i = 0u; i < n; i++) {{ uint o = g - gmap[i].x; if (g >= gmap[i].x && o < gmap[i].y) {{ if (o >= (gmap[i].w & 0xFFu) && (o >> 2) < (gmap[i].w >> 8)) {flag}");
    assert!(out.contains(&want), "gfindw reports table entry i (only inside its bound bytes) with the stamp: the mapping gmap_build / gfast_flags_poll read");
    for (name, harness) in
        [("defer", defer_harness), ("decide", decide_harness), ("snap", snap_harness), ("gmap", gmap_harness)]
    {
        let exe = compile_text(
            &dir,
            &format!("{name}.c"),
            &harness,
            &["-std=gnu11", "-O1", "-Wall", "-Wno-unused-function", "-Wno-unused-variable", "-I", &nvn_s],
            &[],
        );
        let go = |args: &[&str], set: &[(&str, &str)], unset: &[&str]| {
            let mut un = vec!["LARECOMP_OVERLAP_WATCH"];
            un.extend_from_slice(unset);
            let set: Vec<(&str, &str)> = set.to_vec();
            let r = run_env(
                &exe,
                args,
                &set,
                &un.iter().filter(|u| !set.iter().any(|(k, _)| k == *u)).copied().collect::<Vec<_>>(),
                10,
            );
            assert!(r.ok(), "{name} {args:?}: {}", r.both());
        };
        if name == "decide" {
            // default on with tracking, off without (unless forced), =0 off
            go(&["tracked", "on"], &[], &["LARECOMP_GPU_OVERLAP"]);
            go(&["untracked", "off"], &[], &["LARECOMP_GPU_OVERLAP"]);
            go(&["untracked", "on"], &[("LARECOMP_GPU_OVERLAP", "1")], &[]);
            go(&["tracked", "off"], &[("LARECOMP_GPU_OVERLAP", "0")], &[]);
            go(&["tracked", "off"], &[("LARECOMP_OVERLAP_WATCH", "0")], &[]);
            continue;
        }
        if name == "snap" {
            // the hash probe (watch off), the write watch, no tracking
            go(&[], &[("LARECOMP_OVERLAP_WATCH", "0")], &[]);
            go(&["watch"], &[], &[]);
            go(&["notrack"], &[], &[]);
        } else {
            go(&[], &[], &[]);
        }
    }
}
