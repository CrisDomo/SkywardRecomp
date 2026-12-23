//! Free camera is the Controls tab's setting and nothing else: no button toggles it in game (a short L / LB press used
//! to flip a session flag behind the setting's back, so pressing LB mid-play switched the camera on). Default off.
//! Source-level, like stick_focus_gate.rs: a change that brings back an input toggle, or flips the default, fails here.

use skyward_repotests::*;

#[test]
fn free_camera_is_the_setting_only() {
    let input = read("runtime/hle/input.c");

    // The session flag and its tap detector are gone; the state is the setting itself.
    assert!(!input.contains("static bool free_cam_on"), "a session free-cam flag is back in input.c");
    assert!(!input.contains("free_cam_on ="), "something assigns a session free-cam flag again");
    assert!(!input.contains("FREE_CAM_TAP_MS"), "the short-press tap detector is back in input.c");
    assert!(
        input.contains("bool input_free_cam_active(void) { return g_settings.free_cam; }"),
        "input_free_cam_active no longer reports the setting"
    );

    // The synthesis block is gated by the setting and by held buttons only.
    let at = input.find("if (g_settings.free_cam) {").expect("the free-camera block is gone");
    let body = &input[at..at + 1400];
    assert!(body.contains("const bool hold_off = l_now;"), "holding L no longer suspends the camera");
    assert!(
        !body.contains("free_cam_on =") && !body.contains("free_cam_l_ms"),
        "a press/hold timer is back in the free-camera block"
    );

    // Default off: the initializer keeps free_cam false (only the sensitivity has a value).
    let settings = read("runtime/settings.c");
    assert!(!settings.contains(".free_cam = true"), "free_cam is switched on in the defaults (it must default to off)");
    assert!(
        settings.contains(".free_cam_sens = 1.0f"),
        "the free-camera sensitivity default is gone (the slider would start at 0)"
    );

    // One switch turns both on: the Keyboard + Mouse preset (which needs the free camera for the mouse camera).
    let bindings = read("runtime/hle/bindings.c");
    assert!(
        bindings.contains("g_settings.mouse_camera = g_settings.mouse_combat = g_settings.free_cam = true;"),
        "the Keyboard + Mouse preset no longer turns the free camera (and the mouse camera) on"
    );
    // And the file can never hold a mouse camera without the free camera: loading switches it off (or, from the
    // Controls tab, turning Mouse camera on switches Free camera on with it).
    assert!(
        settings.contains("if (!g_settings.free_cam) g_settings.mouse_camera = false;"),
        "settings no longer clear a mouse camera that has no free camera behind it"
    );
    let ui_rows = read("runtime/ui/controls_ui.mm");
    assert!(
        ui_rows.contains("if (g_settings.mouse_camera) g_settings.free_cam = true;"),
        "turning Mouse camera on no longer turns Free camera on with it"
    );

    // The Controls tab says the switch is the only way in.
    let ui = read("runtime/ui/controls_ui.mm");
    assert!(
        ui.contains("only this switch turns it on"),
        "the Free camera look description no longer says the setting is the only switch"
    );
    assert!(!ui.contains("Tap L to switch it on or off"), "the description still tells the player to tap L");
}
