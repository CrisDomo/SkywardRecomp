//! The Calibrate sticks page owns the left stick: launcher.mm / menu.mm do NOT turn the stick's axis events into
//! Dpad / LStick nav keys while the page is open, so the row focus stays put while the preview reads the raw stick.
//! Source-level check: the gate is wired in three places (shell.mm claim, launcher.mm + menu.mm event handlers skip
//! on claimed, controls_ui.mm stick_preview calls the claim).

use skyward_repotests::*;

#[test]
fn stick_ownership_gate_is_wired() {
    // The claim API lives in shell.h/shell.mm.
    let sh = read("runtime/ui/shell.h");
    assert!(sh.contains("sf_pad_claim_stick"), "shell.h no longer declares sf_pad_claim_stick");
    assert!(sh.contains("sf_pad_stick_claimed"), "shell.h no longer declares sf_pad_stick_claimed");
    let sm = read("runtime/ui/shell.mm");
    assert!(sm.contains("void sf_pad_claim_stick"), "shell.mm no longer defines sf_pad_claim_stick");
    assert!(sm.contains("bool sf_pad_stick_claimed"), "shell.mm no longer defines sf_pad_stick_claimed");

    // The stick preview (the only widget that reads the raw stick in a page) claims each frame.
    let cui = read("runtime/ui/controls_ui.mm");
    let preview_at = cui.find("static void stick_preview").expect("stick_preview missing");
    let preview_body = &cui[preview_at..preview_at + 600];
    assert!(
        preview_body.contains("sf_pad_claim_stick()"),
        "controls_ui.mm stick_preview does not claim the stick before reading it"
    );

    // launcher.mm gates the dpad / LStick synthesis in its AXIS_MOTION handler.
    let lm = read("runtime/ui/launcher.mm");
    let axis_at = lm.find("SDL_EVENT_GAMEPAD_AXIS_MOTION").expect("launcher axis handler missing");
    let axis = &lm[axis_at..axis_at + 1600];
    assert!(axis.contains("sf_pad_stick_claimed"), "launcher.mm axis handler has no claim gate");
    assert!(
        axis.contains("!owned") && axis.matches("!owned").count() >= 3,
        "launcher.mm axis handler does not skip all three synthesis blocks (dpad, LX, LY) on claim"
    );

    // The in-game menu's dispatcher gates the LStick analog push too.
    let mm = read("runtime/ui/menu.mm");
    let axis_at = mm.find("SDL_EVENT_GAMEPAD_AXIS_MOTION").expect("menu axis handler missing");
    let axis = &mm[axis_at..axis_at + 1200];
    assert!(axis.contains("sf_pad_stick_claimed"), "menu.mm axis handler has no claim gate");
    assert!(
        axis.matches("if (stick_owned) break").count() >= 2,
        "menu.mm axis handler does not skip both LEFTX and LEFTY on claim"
    );
}
