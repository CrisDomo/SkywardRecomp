//! The first-run calibration (runtime/autocal.h) is measured, saved with its evidence, repeatable from the Video tab,
//! never runs on the start screen for nothing, and never touches ReShade (a preset is the player's own choice).
//! Source-level, like the other wiring tests; the numbers are checked by hand from a run's log.

use skyward_repotests::*;

#[test]
fn calibration_is_measured_saved_and_off_the_launcher() {
    let cal = read("runtime/autocal.c");
    assert!(cal.contains("AUTOCAL_VERSION"), "autocal.c lost its version constant");
    assert!(cal.contains("renderer_present_count"), "autocal.c no longer waits for the game's own frames");
    assert!(
        !cal.contains("reshade") && !cal.contains("ReShade"),
        "the calibration touches ReShade (it must leave the player's preset alone)"
    );
    // Uncapped while measuring, then the player's own target back: a capped rate hides the headroom.
    assert!(cal.contains("FPS_UNLOCKED"), "autocal.c measures under the frame rate cap");
    assert!(cal.contains("g.saved_fps"), "autocal.c does not restore the frame rate target");

    // Wired from the present path with the display's refresh.
    let dev = read("runtime/nvn/vulkan/device.c");
    assert!(dev.contains("autocal_frame("), "device.c no longer drives the calibration");
    assert!(dev.contains("int renderer_display_hz(void)"), "device.c no longer exports the display refresh");

    // The evidence is saved, and the row exists to measure again.
    let settings = read("runtime/settings.c");
    for key in ["autocal_version", "autocal_plan", "autocal_fps"] {
        assert!(settings.contains(key), "settings.c no longer saves {key}");
    }
    let ui = read("runtime/ui/menu.mm");
    assert!(ui.contains("Recalibrate video settings"), "the Video tab lost the Recalibrate row");
    assert!(ui.contains("autocal_request()"), "the Recalibrate row does not request a measurement");
}
