//! The Randomizer page (runtime/ui/randomizer.mm): one button from a style to a game that runs, every setting behind
//! Customize, and the tools (the randomizer itself, the Archipelago bridge) out of the way. Plain text checks, so a
//! rewrite that brings back the wall of rows or drops the ways in fails here.
use skyward_repotests::*;

#[test]
fn randomizer_page_is_one_button_and_a_customize_page() {
    let r = read("runtime/ui/randomizer.mm");
    // One primary action on the first page; it makes, installs and builds the game by itself.
    for tok in [
        "primary(\"Create my game\"",
        "static void style_cards",
        "pick_style(p.id)",
        "static void customize(",
        "static void tools(",
        "void randomizer_tick(void)",
        "install_kept(",
        "launcher_request_game_code_build()",
        "rando_lists_start(",
        "copy_code(",
        "paste_code(",
        "rando_yaml_read(",
        "rando_code_make(",
    ] {
        assert!(r.contains(tok), "randomizer.mm lost {tok}");
    }
    // The beginner path is the first page: styles, Customize, Create my game, the games already made.
    let home = r.find("static void home(float sc)").expect("home() is gone");
    let cust = r.find("static void customize(float sc)").expect("customize() is gone");
    let home_body = &r[home..r.find("static const char *const basics[]").expect("the basics list is gone")];
    assert!(home_body.contains("style_cards(sc);"), "the style cards are no longer on the first page");
    assert!(home_body.contains("create_area(sc, blocked);"), "Create my game is no longer on the first page");
    assert!(home_body.contains("kept_games(snap, sc);"), "the games made earlier are no longer on the first page");
    // No wall of settings on the first page: the generator's settings are only drawn in customize().
    assert!(!home_body.contains("setting_row("), "the first page draws settings again");
    // Every generator setting is reachable: the subjects, the search and the curated basics.
    assert!(r.contains("static void setting_row(int i, float sc"), "setting_row is gone");
    assert!(r.contains("static const char *const basics[]"), "the curated basics list is gone");
    assert!(r.contains("Find a setting"), "the settings search is gone");
    assert!(r.contains("rando_category(&g_r.schema, i) == g_r.tab"), "the subject tabs no longer filter settings");
    // The player's own lists: starting gear and skipped checks, with the generator's defaults kept when untouched.
    assert!(r.contains("static void item_rows("), "the starting gear list is gone");
    assert!(r.contains("static void skip_rows("), "the skipped checks list is gone");
    // Customize does not need the randomizer program: the lists alone are under 1 MB.
    assert!(cust < r.find("static void tools(float scale)").unwrap(), "customize must come before the tools");
    // Dialogs finish their popup before returning (the ImGui pop balance test covers the pushes).
    assert!(r.contains("static void dialogs(float sc)"), "the save / delete dialogs are gone");
    assert!(r.contains("if (g_r.view == TOOLS) return tools(sc);"), "the tools view is no longer separate");
    // Advanced tools: plain words first, the port / code / memory ranges behind Show connection details.
    let tools_at = r.find("static void tools(float scale)").expect("tools() is gone");
    let tools_body = &r[tools_at..r.find("static bool dialog_cancel").expect("dialogs are gone")];
    for tok in [
        "Play with friends (Archipelago)",
        "Archipelago connection",
        "Show connection details",
        "if (show_details) {",
        "Go to the Mods page",
    ] {
        assert!(tools_body.contains(tok), "tools() lost {tok}");
    }
    assert!(
        tools_body.find("Show connection details").unwrap() < tools_body.find("Bridge port").unwrap_or(usize::MAX)
            || !tools_body.contains("Bridge port"),
        "the bridge details are no longer behind the toggle"
    );
}

#[test]
fn randomizer_page_wires_the_background_run() {
    let l = read("runtime/ui/launcher.mm");
    assert!(l.contains("extern \"C\" void randomizer_tick(void)"), "launcher.mm no longer calls randomizer_tick");
    assert!(l.contains("        randomizer_tick();"), "the launcher loop does not tick the randomizer run");
}
