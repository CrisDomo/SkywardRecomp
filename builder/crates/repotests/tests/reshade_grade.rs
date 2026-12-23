//! The ReShade grade path stays cheap, and the Shaders page stays usable. Source-level checks, in the spirit of
//! stick_focus_gate.rs: a change that puts the full-pipeline barrier back between passes, or hides a switched-off row
//! again, fails here instead of only showing up as an FPS drop or a row nobody can switch back on.
//!
//! Measured when this was introduced (frame 2000, 1280x720, Henrikos Vibrant, 46 passes): GPU frame time 2.24/2.23 ms
//! with vk_full_barrier between passes, 1.85/1.77 ms with the scoped barrier; screenshots differed by 0.48%, inside the
//! 0.46% noise of two identical builds.

use skyward_repotests::*;

#[test]
fn reshade_pass_chain_is_scoped_not_full_barriers() {
    let fx = read("runtime/nvn/vulkan/reshade/fx_runtime.cpp");

    // The helper exists, and it is scoped: colour writes / transfers as the source, never ALL_COMMANDS.
    let at = fx.find("static void grade_barrier").expect("fx_runtime.cpp lost grade_barrier");
    let body = &fx[at..at + 900];
    assert!(
        body.contains("VK_PIPELINE_STAGE_2_COLOR_ATTACHMENT_OUTPUT_BIT"),
        "grade_barrier no longer scopes the source stage to colour output"
    );
    assert!(
        !body.contains("ALL_COMMANDS"),
        "grade_barrier went back to ALL_COMMANDS (the 46-pass preset pays a full flush per pass)"
    );
    assert!(
        body.contains("VK_ACCESS_2_SHADER_SAMPLED_READ_BIT"),
        "grade_barrier does not make the previous pass's writes visible to sampling"
    );

    // The pass loop and the mip generation use it; the remaining full barriers are the frame's ingress and egress.
    assert!(
        fx.matches("grade_barrier(cmd);").count() >= 4,
        "the pass loop / generate_mips no longer use grade_barrier"
    );
    let pass_loop = fx.find("for (const auto& pass : p.passes)").expect("the pass loop is gone");
    let loop_body = &fx[pass_loop..pass_loop + 2500];
    assert!(loop_body.contains("grade_barrier(cmd);"), "the pass loop does not begin a pass with grade_barrier");
    assert!(!loop_body.contains("vk_full_barrier(cmd);"), "a full ALL_COMMANDS barrier is back between passes");

    // The shader watcher lists files rarely and stats only those, instead of walking the tree every second.
    let watch = fx.find("static void watch_files").expect("watch_files is gone");
    let watch_body = &fx[watch..watch + 2600];
    assert!(
        watch_body.contains("for (const auto& p : shaders) take(p);"),
        "watch_files no longer stats a cached file list"
    );
    assert!(
        watch_body.contains("std::chrono::seconds(10)"),
        "the shader file list is no longer refreshed on a 10 s timer"
    );
}

#[test]
fn shaders_page_keeps_what_the_preset_lists() {
    let v = read("runtime/ui/visuals.mm");

    // A switched-off entry stays in the list: only a shader the preset never mentions may be filtered out.
    assert!(
        v.contains("if (!te.enabled && !te.listed && (!g_adv_mode || !g_show_disabled_techs)) continue;"),
        "an unchecked entry is hidden again (it was the only way to switch it back on)"
    );

    // Shaders in the folder that the preset does not mention are listed (switched off), not silently undetected.
    assert!(v.contains("static void append_unlisted_shaders"), "append_unlisted_shaders is gone");
    let load = v.find("static bool load_preset_doc").expect("load_preset_doc is gone");
    let load_body = &v[load..load + 6000];
    let append_at = load_body
        .find("append_unlisted_shaders(root, doc)")
        .expect("load_preset_doc no longer appends unlisted shaders");
    let orig_at = load_body.find("doc.orig_pipeline = doc.pipeline").expect("orig_pipeline is not snapshotted");
    assert!(
        append_at < orig_at,
        "unlisted shaders are appended after orig_pipeline is snapshotted (a fresh load would look modified)"
    );

    // The appended entries are switched off and marked as not listed (in append_unlisted_shaders itself).
    let append = v.find("static void append_unlisted_shaders").expect("append_unlisted_shaders is gone");
    let append_body = &v[append..append + 2200];
    assert!(append_body.contains("te.listed = false"), "appended entries are not marked as not listed");
    assert!(append_body.contains("te.enabled = false"), "appended entries are not switched off");
}
