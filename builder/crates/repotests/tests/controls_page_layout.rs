//! The Controls tab separates its three jobs with icon tabs (Controller / Mouse & keyboard / Gyro & motion), so the
//! page reads before a row is read; the remap page explains its columns and flow. Source-level guards for that layout.

use skyward_repotests::*;

#[test]
fn controls_page_has_three_icon_domains() {
    let c = read("runtime/ui/controls_ui.mm");

    // The three domain tabs, each with its drawn icon and its title, drawn before the rows.
    for icon in ["SHELL_ICON_GAMEPAD", "SHELL_ICON_MOUSE", "SHELL_ICON_GYRO"] {
        assert!(c.contains(icon), "the Controls domain tabs lost {icon}");
    }
    for title in ["\"Controller\"", "\"Mouse & keyboard\"", "\"Gyro & motion\""] {
        assert!(c.contains(title), "the Controls domain tabs lost the title {title}");
    }
    assert!(c.contains("static void domain_tabs"), "domain_tabs is gone");
    assert!(c.contains("shell_icon(dl,"), "the domain tabs no longer draw their icons");
    let tabs_at = c.find("domain_tabs(scale);").expect("controls_tab_draw no longer calls domain_tabs");
    let rows_at = c.find("opt_begin(\"##controls\"").expect("the Controls rows are gone");
    assert!(tabs_at < rows_at, "the domain tabs must come before the rows");
    // Every domain has its own rows.
    for sec in [
        "opt_section(\"Buttons\")",
        "opt_section(\"Sticks and camera\")",
        "opt_section(\"Vibration and prompts\")",
        "opt_section(\"Keyboard\")",
        "opt_section(\"Mouse\")",
        "opt_section(\"Sword swings\")",
        "opt_section(\"Aim\")",
    ] {
        assert!(c.contains(sec), "the Controls page lost the section {sec}");
    }

    // The two main actions carry their state in the value column.
    assert!(
        c.contains("opt_action(\"Remap buttons\", val, desc)"),
        "Remap buttons no longer shows the controller in its value"
    );
    assert!(
        c.contains("snprintf(val, sizeof val, \"L %.0f%% / R %.0f%%\""),
        "Calibrate sticks no longer summarises the deadzones"
    );
    assert!(c.contains("(%d changed)"), "Remap buttons no longer says how many bindings changed");

    // Remap page: the columns are explained, a pending capture is announced at the top, and the flow is written down.
    assert!(c.contains("Game input / button on this controller"), "the remap list lost its column legend");
    assert!(c.contains("Press a button for %s..."), "a pending rebind is no longer announced above the list");
    assert!(
        c.contains("A on a binding, then the new button. A button in use swaps; B goes back."),
        "the rebind hint is gone"
    );
    assert!(c.contains("Conflicting bindings"), "duplicate bindings are no longer called out");
    assert!(c.contains("(%d changed)\", k_cat_name[c]"), "categories no longer show how many bindings changed");
}

#[test]
fn shell_has_the_mouse_and_gyro_icons() {
    let sh = read("runtime/ui/shell.mm");
    assert!(sh.contains("case SHELL_ICON_MOUSE:"), "shell.mm lost the mouse icon");
    assert!(sh.contains("case SHELL_ICON_GYRO:"), "shell.mm lost the gyro icon");
    assert!(sh.contains("void shell_icon(void *dl"), "shell.mm no longer exposes shell_icon");
}
