//! Checks that cut a function out of a runtime source, wrap it in a small C harness (crates/repotests/harness/*.c) and
//! compile and run it: the production code under test is the repo's own text, not a copy. No GPU, no game files.

use skyward_repotests::*;

macro_rules! h {
    ($f:literal) => {
        include_str!(concat!("../harness/", $f))
    };
}

/// The fence sequence of an empty queue never names an unsubmitted ring generation.
#[test]
fn fence_sequence() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/nvn/vulkan/exec.c");
    // (f2be371e inserted renderer_wait_gpu, which names wait_why and calls vk_wait_seq — exec.c internals the
    // harness does not provide — between fence_seq and wait_seq; extract renderer_fence_seq on its own)
    let function = between(&source, "uint64_t renderer_fence_seq(void) {", "\nvoid renderer_wait_gpu(");
    let dir = Scratch::new("fence");
    let exe = compile_text(
        &dir,
        "fence.c",
        &format!("{}{}{}", h!("fence_pre.c"), function, h!("fence_post.c")),
        &["-std=gnu11", "-pthread"],
        &[],
    );
    let r = run_env(&exe, &[], &[], &[], 5);
    expect_ok("fence_sequence", &r, &["PASS"]);
}

/// The guest heap goes lazy where its system memory heap can't hold one import (issue #205), and only there.
#[test]
fn gmem_lowmem() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/nvn/vulkan/device.c");
    let helper =
        between(&source, "typedef struct { uint64_t size, budget;", "\n// Whether one import of the whole heap fits");
    let rt = read("runtime/rt.h");
    let at = rt.find("#define HEAP_MAX").expect("HEAP_MAX in rt.h") + "#define HEAP_MAX".len();
    let rest = rt[at..].trim_start_matches([' ', '\t']);
    let hex_len = rest
        .char_indices()
        .find(|&(i, c)| !(c.is_ascii_hexdigit() || (i == 1 && c == 'x')))
        .map(|(i, _)| i)
        .unwrap_or(rest.len());
    let heap_max = &rest[..hex_len];
    assert!(heap_max.starts_with("0x") && rest[hex_len..].starts_with("ull"), "HEAP_MAX literal: {heap_max:?}");
    let dir = Scratch::new("lowmem");
    let text = format!("{}{}ull\n#define MB (1ull << 20)\n{}{}", h!("gmem_pre.c"), heap_max, helper, h!("gmem_post.c"));
    let exe = compile_text(&dir, "lowmem.c", &text, &["-std=gnu11"], &[]);
    expect_ok("gmem_lowmem", &run_env(&exe, &[], &[], &[], 5), &["PASS"]);
}

/// The window's crop at the present (output_scale.c output_window_crop).
#[test]
fn window_crop() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let dir = Scratch::new("crop");
    let exe = compile_text(
        &dir,
        "t.c",
        h!("window_crop.c"),
        &["-std=gnu11", "-O1", "-Iruntime"],
        &["runtime/nvn/output_scale.c", "runtime/nvn/gpu_caps.c", "runtime/nvn/fg_account.c", "-lm"],
    );
    let r = run(&exe, &[]);
    assert!(r.ok(), "{}", r.both());
    let got: Vec<&str> = r.stdout.lines().collect();
    let want = [
        "0.0000 0.0000 1.0000 1.0000",
        "0.0000 0.0000 1.0000 1.0000",
        "0.0000 0.0000 0.8333 0.8333",
        "0.1042 0.0000 0.6250 0.8333",
        "0.1000 0.1000 0.5000 0.5000",
    ];
    assert_eq!(got, want);
}

/// Shader variant record text-form regression checks.
#[test]
fn shader_rec() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/nvn/shader_prep.c");
    let form = between(
        &source,
        "// ------------------------------------------------------------------ text form",
        "// ------------------------------------------------------------------ recorder",
    );
    let dir = Scratch::new("shaderrec");
    let text = format!("#include <inttypes.h>\n#include <stdbool.h>\n#include <stdint.h>\n#include <stdio.h>\n#include <stdlib.h>\n#include <string.h>\n#include \"nvn/shader_prep.h\"\n{form}");
    let exe = compile_text(&dir, "form.c", &text, &["-std=gnu11", "-Iruntime"], &["tools/test_shader_rec.c", "-lm"]);
    let r = run(&exe, &[]);
    expect_ok("shader_rec", &r, &[]);
}

/// ReShade grade helpers (exec.c): the color/depth sample rects.
#[test]
fn reshade_grade() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read("runtime/nvn/vulkan/exec.c");
    let regions = between_incl(&source, "// reshade grade regions: begin", "// reshade grade regions: end");
    let dir = Scratch::new("grade");
    let exe = compile_text(
        &dir,
        "grade.c",
        &format!("{}{}{}", h!("reshade_pre.c"), regions, h!("reshade_post.c")),
        &["-std=gnu11", "-O1", "-Wall", "-Wno-unused-function"],
        &[],
    );
    let r = run_env(&exe, &[], &[], &[], 30);
    assert!(r.ok(), "{}", r.both());
    let expected: [(&str, [f64; 8]); 3] = [
        ("regions1", [0., 0., 3440., 1440., 0., 0., 5160., 2160.]),
        ("regions2", [480., 270., 960., 540., 480., 270., 960., 540.]),
        ("regions3", [344., 144., 2752., 1152., 516., 216., 4128., 1728.]),
    ];
    let mut seen = 0;
    for line in r.stdout.lines() {
        let mut f = line.split_whitespace();
        let name = f.next().unwrap_or("");
        let values: Vec<f64> = f.map(|v| v.parse().expect("float")).collect();
        let (_, want) =
            expected.iter().find(|(n, _)| *n == name).unwrap_or_else(|| panic!("unexpected output line: {line:?}"));
        assert!(
            values.len() == 8 && values.iter().zip(want).all(|(g, w)| (g - w).abs() <= 1e-2),
            "{name}: got {values:?}, want {want:?}"
        );
        seen += 1;
    }
    assert_eq!(seen, expected.len(), "every case must print");
}

/// A failed timeline query or submission wait must not permit resource reuse.
#[test]
fn vulkan_sync_errors() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read_at_ref("runtime/nvn/vulkan/exec.c");
    let header = read_at_ref("runtime/nvn/vulkan/vk.h");
    let query = between(&source, "uint64_t vk_completed_seq(void) {", "// (LARECOMP_VK_PROF) waits");
    let wait = between(&source, "void vk_wait_seq(uint64_t seq) {", "uint64_t vk_pending_seq(void)");
    let check = between(&header, "#define VK_CHECK(x)", "\n\n");
    let text = format!("{}{}\n{}\n{}{}", h!("sync_pre.c"), check, query, wait, h!("sync_post.c"));
    let dir = Scratch::new("sync");
    let exe = compile_text(&dir, "sync.c", &text, &["-std=gnu11", "-O1"], &[]);
    let recorder = wait.contains("rec_submitted()");
    let mut ok = vec!["query-ok", "wait-zero", "wait-ok"];
    if recorder {
        ok.extend(["wait-recorder", "wait-unqueued"]);
    }
    let mut failures = Vec::new();
    for mode in ok.iter().copied().chain(["query-lost", "query-memory", "wait-timeout", "wait-lost"]) {
        let r = run_env(&exe, &[mode], &[], &[], 5);
        let success = ok.contains(&mode);
        if r.code != Some(if success { 0 } else { 17 }) || r.stdout != if success { "completed\n" } else { "" } {
            failures.push(format!("{mode}: exit {:?} stdout {:?} stderr {:?}", r.code, r.stdout, r.stderr));
            continue;
        }
        if mode == "wait-timeout" {
            assert!(r.stderr.contains("10 s") && r.stderr.contains('9'), "{}", r.stderr);
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Exercise the production validation setup/callback with simulated Vulkan failures, without a GPU.
#[test]
fn vulkan_validation() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let source = read_at_ref("runtime/nvn/vulkan/device.c");
    let production = between(&source, "static VKAPI_ATTR VkBool32 VKAPI_CALL debug_cb(", "static bool has_ext(");
    let dir = Scratch::new("validation");
    let exe = compile_text(
        &dir,
        "validation.c",
        &format!("{}{}{}", h!("validation_pre.c"), production, h!("validation_post.c")),
        &["-std=gnu11", "-O1"],
        &[],
    );
    let cases: [(&str, &str, i32, &str); 13] = [
        ("success", "off", 0, ""),
        ("success", "strict", 0, ""),
        ("warning", "strict", 0, ""),
        ("error", "optional", 0, ""),
        ("error", "strict", 1, "synthetic validation error"),
        ("limit-error", "strict", 1, "synthetic validation error"),
        ("success", "strict-alone", 0, ""),
        ("missing-layer", "optional", 0, ""),
        ("missing-layer", "strict", 1, "required validation"),
        ("missing-callback", "optional", 0, ""),
        ("missing-callback", "strict", 1, "required validation callback"),
        ("callback-error", "optional", 0, ""),
        ("callback-error", "strict", 1, "required validation callback"),
    ];
    for with_ngx in [false, true] {
        for (scenario, mode, status, diagnostic) in cases {
            let mut set: Vec<(&str, &str)> = Vec::new();
            if with_ngx {
                set.push(("HARNESS_NGX", "1"));
            }
            if mode.starts_with("strict") {
                set.push(("LARECOMP_VK_VALIDATION_STOP", "1"));
            }
            if mode == "optional" || mode == "strict" {
                set.push(("LARECOMP_VK_VALIDATION", "1"));
            }
            let r = run_env(
                &exe,
                &[scenario],
                &set,
                &["LARECOMP_VK_VALIDATION", "LARECOMP_VK_VALIDATION_STOP", "HARNESS_NGX"],
                5,
            );
            let ctx = format!("{scenario}/{mode}/ngx={with_ngx}: {:?} {:?}", r.stdout, r.stderr);
            assert_eq!(r.code, Some(status), "{ctx}");
            assert_eq!(r.stdout, if status != 0 { "" } else { "completed\ncleanup\n" }, "{ctx}");
            assert!(r.stderr.contains(diagnostic), "{ctx}");
        }
    }
}
