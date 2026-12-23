//! Native settings regression checks (runtime/settings.c): the ini parser, clamps, defaults and round trips, run through
//! tools/test_settings.c. No game files or player settings are used.

use regex::Regex;
use skyward_repotests::*;
use std::fs;
use std::path::Path;

struct Ctx {
    ini: std::path::PathBuf,
}
impl Ctx {
    /// Write the ini (`lines` joined by "\n" plus a final one), run `exe args` with LARECOMP_SETTINGS pointing at it and
    /// `env` added; exit 0 is required. Returns (the ini afterwards, the run).
    fn case(&self, exe: &Path, lines: &[&str], args: &[&str], env: &[(&str, &str)]) -> (String, Ran) {
        fs::write(&self.ini, format!("{}\n", lines.join("\n"))).unwrap();
        self.run(exe, args, env)
    }
    fn run(&self, exe: &Path, args: &[&str], env: &[(&str, &str)]) -> (String, Ran) {
        let ini_s = self.ini.to_string_lossy().into_owned();
        let mut set: Vec<(&str, &str)> = vec![("LARECOMP_SETTINGS", ini_s.as_str())];
        set.extend_from_slice(env);
        let r = run_env(exe, args, &set, &[], 60);
        assert!(r.ok(), "{args:?}: exit {:?}\n{}", r.code, r.stderr);
        (fs::read_to_string(&self.ini).unwrap(), r)
    }
    fn has(&self, saved: &str, lines: &[&str], wanted: &[String]) {
        for w in wanted {
            assert!(saved.contains(&format!("{w}\n")), "{lines:?} -> {saved:?} lacks {w:?}");
        }
    }
}

#[test]
fn settings() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let dir = Scratch::new("settings");
    let build = |name: &str, extra: &[&str]| {
        let mut args = vec!["-std=gnu11", "-Iruntime"];
        args.extend_from_slice(extra);
        args.extend(["runtime/settings.c", "runtime/nvn/gpu_caps.c", "tools/test_settings.c", "-lm"]);
        compile(&dir, name, &args)
    };
    let exe_buf = build("settings-test", &[]);
    let exe = exe_buf.as_path();
    // The macOS gate, built on this machine too: a Vulkan-only stored value clamps.
    let gate_buf =
        if cfg!(target_os = "macos") { exe_buf.clone() } else { build("settings-test-macos", &["-D__APPLE__"]) };
    let gate_exe = gate_buf.as_path();
    let c = Ctx { ini: dir.path("test.ini") };
    let mut count = 0;
    let s = |x: &str| x.to_string();

    // free camera: the toggle and right-stick scale round-trip; out-of-range scales clamp to 0.25..2.0
    for (lines, enabled, sens) in [
        (vec!["free_cam = 1"], "1", "1.00"),
        (vec!["free_cam = 1", "free_cam_sens = 1.50"], "1", "1.50"),
        (vec!["free_cam = 1", "free_cam_sens = 5.0"], "1", "2.00"),
        (vec!["free_cam = 1", "free_cam_sens = 0.01"], "1", "0.25"),
        (vec!["free_cam = 0"], "0", "1.00"),
        (vec!["free_cam = 1", "free_cam_sens = nan"], "1", "1.00"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["free-cam", enabled, sens], &[]);
        c.has(&saved, &lines, &[format!("free_cam = {enabled}"), format!("free_cam_sens = {sens}")]);
        count += 1;
    }
    // keyboard+mouse: both toggles default off and round-trip; sensitivity clamps to 0.25..4.0, nan -> 1.0
    for (lines, camera, combat, sens) in [
        (vec![], "0", "0", "1.00"),
        (vec!["mouse_camera = 1", "mouse_combat = 1"], "0", "1", "1.00"), // (no free camera: camera loads off)
        (vec!["free_cam = 1", "mouse_camera = 1", "mouse_combat = 1"], "1", "1", "1.00"),
        // (a mouse camera with no free camera behind it is switched off when the file loads)
        (vec!["mouse_camera = 1"], "0", "0", "1.00"),
        (vec!["free_cam = 1", "mouse_camera = 1"], "1", "0", "1.00"),
        (vec!["mouse_combat = 1"], "0", "1", "1.00"),
        (vec!["mouse_sens = 1.50"], "0", "0", "1.50"),
        (vec!["mouse_sens = 5.0"], "0", "0", "4.00"),
        (vec!["mouse_sens = 0.01"], "0", "0", "0.25"),
        (vec!["mouse_sens = nan"], "0", "0", "1.00"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["mouse", camera, combat, sens], &[]);
        c.has(
            &saved,
            &lines,
            &[format!("mouse_camera = {camera}"), format!("mouse_combat = {combat}"), format!("mouse_sens = {sens}")],
        );
        count += 1;
    }
    // free camera and the mouse camera together: the mouse camera cannot be on alone
    for (lines, free, camera) in [
        (vec![], "0", "0"),
        (vec!["free_cam = 1"], "1", "0"),
        (vec!["free_cam = 1", "mouse_camera = 1"], "1", "1"),
        (vec!["mouse_camera = 1"], "0", "0"),
        (vec!["free_cam = 0", "mouse_camera = 1"], "0", "0"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["free-cam-mouse", free, camera], &[]);
        c.has(&saved, &lines, &[format!("free_cam = {free}"), format!("mouse_camera = {camera}")]);
        count += 1;
    }
    // mouse combat settings: deadzone (2..32, vanilla default 4.0), diag snap (0.25..0.80, vanilla default 0.4142), rmb bash (default 0)
    for (lines, dz, snap, bash) in [
        (vec![], "4.0", "0.41", "0"),
        (vec!["mouse_deadzone = 12.0", "mouse_diag_snap = 0.65", "mouse_rmb_bash = 1"], "12.0", "0.65", "1"),
        (vec!["mouse_deadzone = 0.5", "mouse_diag_snap = 0.10", "mouse_rmb_bash = 2"], "2.0", "0.25", "1"),
        (vec!["mouse_deadzone = 99.0", "mouse_diag_snap = 1.50", "mouse_rmb_bash = 0"], "32.0", "0.80", "0"),
        (vec!["mouse_deadzone = 0", "mouse_diag_snap = 0"], "4.0", "0.41", "0"),
        (vec!["mouse_deadzone = -5", "mouse_diag_snap = -0.2"], "4.0", "0.41", "0"),
        (vec!["mouse_deadzone = nan", "mouse_diag_snap = inf"], "4.0", "0.41", "0"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["mouse-combat", dz, snap, bash], &[]);
        c.has(
            &saved,
            &lines,
            &[
                format!("mouse_deadzone = {dz}"),
                format!("mouse_diag_snap = {snap}"),
                format!("mouse_rmb_bash = {bash}"),
            ],
        );
        count += 1;
    }
    // stick deadzones (0..0.5, default 0.15), outer range (0.7..1.0, default 1.0) and the calibrated centre; the old
    // single stick_deadzone (percent) carries into both sticks when the new keys are absent
    for (lines, ldz, rdz, outer, centre) in [
        (vec![], "0.15", "0.15", "1.00", "0,0,0,0"),
        (
            vec![
                "lstick_deadzone = 0.30",
                "rstick_deadzone = 0.20",
                "stick_outer_range = 0.80",
                "stick_center = 100,-200,300,-400",
            ],
            "0.30",
            "0.20",
            "0.80",
            "100,-200,300,-400",
        ),
        (vec!["stick_deadzone = 25"], "0.25", "0.25", "1.00", "0,0,0,0"),
        (vec!["lstick_deadzone = 0.40", "stick_deadzone = 25"], "0.40", "0.15", "1.00", "0,0,0,0"),
        (
            vec!["lstick_deadzone = -1", "rstick_deadzone = 0.9", "stick_outer_range = 0.1"],
            "0.00",
            "0.50",
            "0.70",
            "0,0,0,0",
        ),
        (
            vec!["lstick_deadzone = nan", "rstick_deadzone = inf", "stick_outer_range = nan"],
            "0.15",
            "0.15",
            "1.00",
            "0,0,0,0",
        ),
    ] {
        let (saved, _) = c.case(exe, &lines, &["stick", ldz, rdz, outer, centre], &[]);
        c.has(
            &saved,
            &lines,
            &[
                format!("lstick_deadzone = {ldz}"),
                format!("rstick_deadzone = {rdz}"),
                format!("stick_outer_range = {outer}"),
                format!("stick_center = {centre}"),
            ],
        );
        assert!(!format!("\n{saved}").contains("\nstick_deadzone = "), "{lines:?}: {saved}"); // (the old key is not written back)
        count += 1;
    }
    // ZR sword jab: the toggle round-trips and stays off unless the file asks for it
    for (lines, enabled) in
        [(vec!["zr_attack = 1"], "1"), (vec!["zr_attack = 0"], "0"), (vec![], "0"), (vec!["zr_attack = 2"], "1")]
    {
        let (saved, _) = c.case(exe, &lines, &["zr-attack", enabled], &[]);
        assert!(saved.contains(&format!("zr_attack = {enabled}\n")), "{lines:?}: {saved}");
        count += 1;
    }
    // Lines of removed features: an old ini loads as if they were not there - the lines around them apply, nothing is said
    // about them (no log line, no crash), and the next save drops them
    let removed = [
        "cheat_hookshot = 1",
        "no_buff_drops = 1",
        "diff_damage = 2.00",
        "diff_ohko = 1",
        "diff_hero = 1",
        "walk_speed = 1.50",
        "walk_speed_dungeons = 1",
        "timer_position = right",
        "timer = 1",
        "livesplit = 1",
        "livesplit_host = localhost:16834",
        "mirror_mode = 1",
        "hide_hero_icon = 1",
        "tunic = Gold",
        "hearts = Pink",
        "hair = #12ab34",
        "shield = Default",
        "skin = Random",
        "leaves = Gold",
        "grass = Pink",
        "sand = Random",
        "enemy_colours = seed",
        "blur_removal = 1",
    ];
    let keys: Vec<&str> = removed.iter().map(|l| l.split(" = ").next().unwrap()).collect();
    let variants: Vec<Vec<&str>> = vec![
        ["show_fps = 1"].into_iter().chain(removed).chain(["zr_attack = 1"]).collect(),
        ["show_fps = 1", "zr_attack = 1"].into_iter().chain(removed).collect(),
        removed.into_iter().chain(["show_fps = 1", "zr_attack = 1"]).collect(),
    ];
    for lines in variants {
        let (saved, r) = c.case(exe, &lines, &["removed-keys"], &[]);
        let said: Vec<String> = format!("{}{}", r.stdout, r.stderr)
            .lines()
            .filter(|l| keys.iter().any(|k| Regex::new(&format!(r"\b{k}\b")).unwrap().is_match(l)))
            .map(str::to_string)
            .collect();
        assert!(said.is_empty(), "{said:?}");
        assert!(!keys.iter().any(|k| Regex::new(&format!(r"(?m)^{k} =")).unwrap().is_match(&saved)), "{saved}");
        assert!(saved.contains("show_fps = 1\n") && saved.contains("zr_attack = 1\n"), "{saved}");
        count += 1;
    }
    // Frame rate: each value round-trips; none or an unknown one is Auto (the game's own 60 / 30)
    for (lines, fps, saved_as) in [
        (vec!["fps = 30"], "30", "30"),
        (vec!["fps = 60"], "60", "60"),
        (vec!["fps = 90"], "90", "90"),
        (vec!["fps = 120"], "120", "120"),
        (vec!["fps = 144"], "144", "144"),
        (vec!["fps = 240"], "240", "240"),
        (vec!["fps = 45"], "45", "45"),
        (vec!["fps = unlocked"], "-1", "unlocked"),
        (vec!["fps = auto"], "0", "auto"),
        (vec![], "0", "auto"),
        (vec!["fps = 10"], "0", "auto"),
        (vec!["fps = 500"], "0", "auto"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["fps", fps], &[]);
        assert!(saved.contains(&format!("fps = {saved_as}\n")), "{lines:?}: {saved}");
        count += 1;
    }
    // Screen filter: each key round-trips (Vivid = 2); none, a removed key or an unknown one is Off
    for (lines, index, saved_as) in [
        (vec!["screen_filter = grayscale"], "1", "grayscale"),
        (vec!["screen_filter = vivid"], "2", "vivid"),
        (vec!["screen_filter = civer"], "0", "off"), // (the removed "4K Mod" filter)
        (vec!["screen_filter = gameboy"], "0", "off"),
        (vec![], "0", "off"),
        (vec!["screen_filter = neon"], "0", "off"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["screen-filter", index], &[]);
        assert!(saved.contains(&format!("screen_filter = {saved_as}\n")), "{lines:?}: {saved}");
        count += 1;
    }
    // movie AV1 CPU option: default off; 1 / cpu / on round-trip, 0 / anything else off
    for (lines, on) in [
        (vec![], "0"),
        (vec!["movie_av1 = 1"], "1"),
        (vec!["movie_av1 = cpu"], "1"),
        (vec!["movie_av1 = on"], "1"),
        (vec!["movie_av1 = 0"], "0"),
        (vec!["movie_av1 = nope"], "0"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["movie-av1", on], &[]);
        c.has(&saved, &lines, &[format!("movie_av1 = {on}")]);
        count += 1;
    }
    // language: the stored name and the auto locale mapping, with LF and CRLF files
    type Case = (String, Vec<(String, String)>, String);
    let mut cases: Vec<Case> = Vec::new();
    for (setting, code) in [
        ("zh-CN", "zh-Hans"),
        ("zh-TW", "zh-Hant"),
        ("zh-Hans", "zh-Hans"),
        ("zh-Hant", "zh-Hant"),
        ("en-US", "en-US"),
        ("ja", "ja"),
        ("ar", "en-US"),
        ("unknown", "en-US"),
    ] {
        cases.push((s(setting), vec![], s(code)));
    }
    if cfg!(target_os = "linux") {
        for l in ["zh_CN.UTF-8", "zh_SG.UTF-8", "zh-Hans", "zh-Hans-HK", "zh_Hans_CN", "zh"] {
            cases.push((s("auto"), vec![(s("LC_ALL"), s(l))], s("zh-Hans")));
        }
        for l in [
            "zh_TW.UTF-8",
            "zh_HK.UTF-8",
            "zh_MO.UTF-8",
            "zh-HK",
            "zh-MO",
            "zh-Hant",
            "zh-Hant-TW",
            "zh_Hant_CN",
            "zh_hant",
            "zh_hk.UTF-8",
        ] {
            cases.push((s("auto"), vec![(s("LC_ALL"), s(l))], s("zh-Hant")));
        }
        cases.push((
            s("auto"),
            vec![(s("LC_MESSAGES"), s("zh_HK.UTF-8")), (s("LANG"), s("zh_CN.UTF-8"))],
            s("zh-Hant"),
        ));
        cases.push((s("auto"), vec![(s("LANG"), s("zh_MO.UTF-8"))], s("zh-Hant")));
        cases.push((
            s("auto"),
            vec![(s("LC_ALL"), s("zh_CN.UTF-8")), (s("LC_MESSAGES"), s("zh_HK.UTF-8"))],
            s("zh-Hans"),
        ));
        cases.push((s("auto"), vec![(s("LC_ALL"), s("ja_JP.UTF-8"))], s("ja")));
        cases.push((s("auto"), vec![(s("LC_ALL"), s("C"))], s("en-US")));
    }
    for newline in ["\n", "\r\n"] {
        for (setting, locale, code) in &cases {
            // (rando_seed / rando_options: LA's randomizer keys, gone - an older file still loads and drops them)
            let lines = [
                format!("language = {setting}"),
                s("aspect = original"),
                s("upscaler = bilinear"),
                s("prompts = xbox"),
                s("volume = 1.25"),
                s("volume ="),
                s("language ="),
                s("rando_seed = X"),
                s("rando_options = 50000-00004"),
            ];
            fs::write(&c.ini, format!("{}{newline}", lines.join(newline))).unwrap();
            let mut env: Vec<(&str, &str)> = vec![("LC_ALL", ""), ("LC_MESSAGES", ""), ("LANG", "C")];
            for (k, v) in locale {
                env.retain(|(ek, _)| ek != k);
                env.push((k, v));
            }
            let (saved, _) = c.run(exe, &[code], &env);
            let expected = if setting == "auto" || setting == "unknown" {
                "auto"
            } else if setting == "ar" {
                "ar"
            } else {
                code
            };
            assert!(saved.contains(&format!("language = {expected}\n")), "{setting}/{locale:?}: {saved}");
            assert!(!saved.contains("rando_"), "{saved}");
            count += 1;
        }
    }
    // the upscaler's default follows the GPU until the player picks one (settings_resolve_defaults)
    let sharp = if cfg!(target_os = "macos") { "metalfx" } else { "fsr1" };
    for (lines, mode) in [
        (vec!["upscaler = auto".to_string()], "upscaler-auto"),
        (vec!["volume = 1".to_string()], "upscaler-auto"),
        (vec![format!("upscaler = {sharp}")], "upscaler-chosen"),
    ] {
        let l: Vec<&str> = lines.iter().map(String::as_str).collect();
        let (saved, _) = c.case(exe, &l, &[mode], &[]);
        if mode == "upscaler-auto" {
            assert!(saved.contains("upscaler = auto\n"), "{saved}");
        }
        count += 1;
    }
    // issue #46: the start screen queues the recommended settings; the game applies them
    let (saved, _) = c.case(exe, &["recommended_pending = 1"], &["recommended"], &[]);
    assert!(saved.contains("recommended_pending = 0\n"), "{saved}"); // (applied once: saved as done)
    c.case(gate_exe, &["recommended_pending = 1"], &["recommended"], &[]); // (the macOS presets, on this machine too)
    count += 1;
    // "auto" is the best temporal engine on a High-tier card on every start; a named upscaler is never touched
    for (line, chosen) in
        [("upscaler = auto", "0"), ("volume = 1", "0"), ("upscaler = bilinear", "1"), ("upscaler = fsr1", "1")]
    {
        let (saved, _) = c.case(exe, &[line], &["temporal-default", chosen], &[]);
        assert_eq!(saved.contains("upscaler = auto\n"), chosen == "0", "{line}: {saved}");
        count += 1;
    }
    // The macOS gate's clamp: a Vulkan-only value saved on another OS is kept (the ini is not rewritten) and MetalFX runs
    let ids = [("bilinear", 0), ("metalfx", 1), ("fsr1", 2), ("fsr", 3), ("dlss", 4), ("dlaa", 5), ("fsr_aa", 6)];
    let clamp = |binary: &Path, value: &str| -> Vec<String> {
        let id = ids.iter().find(|(n, _)| *n == value).unwrap().1.to_string();
        let line = format!("upscaler = {value}\n");
        fs::write(&c.ini, &line).unwrap();
        let (saved, r) = c.run(binary, &["upscaler-clamp", &id], &[]);
        assert_eq!(saved, line, "kept as saved, not rewritten");
        r.stderr
            .lines()
            .filter(|l| l.starts_with("[settings] upscaler ") && l.contains(" kept: "))
            .map(str::to_string)
            .collect()
    };
    for value in ["fsr", "dlss"] {
        let l = clamp(gate_exe, value);
        assert_eq!(l.len(), 1, "{value}: {l:?}"); // exactly one line from the load path and the gate-time call
        assert!(l[0].contains(&format!("upscaler {value} kept: ")) && l[0].ends_with("using metalfx"), "{}", l[0]);
        count += 1;
    }
    for value in ["metalfx", "bilinear"] {
        // the gate keeps these values: nothing to say
        assert!(clamp(gate_exe, value).is_empty(), "{value}");
        count += 1;
    }
    if !cfg!(target_os = "macos") {
        // without the gate the same saved value runs: no line
        assert!(clamp(exe, "fsr").is_empty());
        count += 1;
    }
    // likewise the resolution: Match display until the player picks one (also on integrated GPUs); a saved one is kept
    for (lines, mode, saved_as) in [
        (vec!["resolution = auto"], "res-auto", "auto"),
        (vec!["volume = 1"], "res-auto", "auto"),
        (vec!["resolution = match"], "res-chosen", "match"),
        (vec!["resolution = 1x"], "res-chosen", "1x"),
        (vec!["resolution = 75%"], "res-chosen", "75%"),
        (vec!["resolution = dynamic"], "res-chosen", "dynamic"),
        (vec!["resolution = 4x"], "res-chosen", "4x"),
        (vec!["resolution = 3x"], "res-chosen", "3x"),
        (vec!["resolution = 8x"], "res-chosen", "4x"),
    ] {
        fs::write(&c.ini, format!("{}\n", lines.join("\n"))).unwrap();
        let ini_s = c.ini.to_string_lossy().into_owned();
        let r = run_env(exe, &[mode], &[("LARECOMP_SETTINGS", &ini_s)], &["LARECOMP_INTEGRATED"], 60);
        assert!(r.ok(), "{}", r.stderr);
        assert!(fs::read_to_string(&c.ini).unwrap().contains(&format!("resolution = {saved_as}\n")), "{lines:?}");
        count += 1;
    }
    // "Reset this page" restores one page's rows to the build's defaults and nothing else
    c.case(exe, &[""], &["resets"], &[]);
    count += 1;
    // Shadows (issue #602): Default unless the file says High, and written back the same way
    for (lines, saved_as) in [
        (vec![], "default"),
        (vec!["shadows = default"], "default"),
        (vec!["shadows = high"], "high"),
        (vec!["shadows = ultra"], "default"),
    ] {
        let mut l = vec!["resolution = 1x"];
        l.extend(lines);
        let (saved, _) = c.case(exe, &l, &["res-chosen"], &[]);
        assert!(saved.contains(&format!("shadows = {saved_as}\n")), "{l:?}: {saved}");
        count += 1;
    }
    // Skip start screen: persisted bool round-trips, defaults off.
    for (desired, expected) in [(vec![], "0"), (vec!["skip_launcher = 1"], "1")] {
        fs::write(&c.ini, desired.iter().map(|l: &&str| format!("{l}\n")).collect::<String>()).unwrap();
        let (saved, _) = c.run(exe, &["skip-launcher", expected], &[]);
        assert!(saved.contains(&format!("skip_launcher = {expected}\n")), "{saved}");
        count += 1;
    }
    // SS HD cheats: a toggle round-trips, the speed rows clamp to 1.00..2.00 (nan and out-of-range too)
    for (lines, expected) in [
        (vec![], ["0", "1.00", "1.00", "1.00"]),
        (
            vec!["cheat_stamina = 1", "cheat_move_speed = 1.50", "cheat_run_speed = 2.00", "cheat_game_speed = 1.25"],
            ["1", "1.50", "2.00", "1.25"],
        ),
        (
            vec!["cheat_stamina = 0", "cheat_move_speed = 0.1", "cheat_run_speed = 9.0", "cheat_game_speed = nan"],
            ["0", "1.00", "2.00", "1.00"],
        ),
    ] {
        let mut args = vec!["ss-cheats"];
        args.extend(expected);
        let (saved, _) = c.case(exe, &lines, &args, &[]);
        for (k, v) in ["cheat_stamina", "cheat_move_speed", "cheat_run_speed", "cheat_game_speed"].iter().zip(expected)
        {
            assert!(saved.contains(&format!("{k} = {v}\n")), "{lines:?}: {saved}");
        }
        count += 1;
    }
    // The music / effects levels (#66) and the battle music switch (#67): defaults 1.00 / 1.00 / on, round-trip, the
    // levels clamp to 0..2 (nan reads as 1.00)
    for (lines, expected) in [
        (vec![], ["1.00", "1.00", "1"]),
        (vec!["music_volume = 0.35", "effects_volume = 1.80", "battle_music = 0"], ["0.35", "1.80", "0"]),
        (vec!["music_volume = -1", "effects_volume = 9", "battle_music = 1"], ["0.00", "2.00", "1"]),
        (vec!["music_volume = nan", "effects_volume = inf"], ["1.00", "1.00", "1"]),
    ] {
        let mut args = vec!["audio-mix"];
        args.extend(expected);
        let (saved, _) = c.case(exe, &lines, &args, &[]);
        for (k, v) in ["music_volume", "effects_volume", "battle_music"].iter().zip(expected) {
            assert!(saved.contains(&format!("{k} = {v}\n")), "{lines:?}: {saved}");
        }
        count += 1;
    }
    // The localhost bridge (SKY-93): off, port 38660 by default; round-trips; a port below 1024 or above 65535 is the default
    for (lines, on, port) in [
        (vec![], "0", "38660"),
        (vec!["bridge = 1", "bridge_port = 40000"], "1", "40000"),
        (vec!["bridge = 1", "bridge_port = 80"], "1", "38660"),
        (vec!["bridge_port = 70000"], "0", "38660"),
        (vec!["bridge = 0", "bridge_port = abc"], "0", "38660"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["bridge", on, port], &[]);
        assert!(
            saved.contains(&format!("bridge = {on}\n")) && saved.contains(&format!("bridge_port = {port}\n")),
            "{lines:?}: {saved}"
        );
        count += 1;
    }
    // HUD at the screen edges (SKY-85): off by default, round-trips
    for (lines, expected) in [(vec![], "0"), (vec!["hud_edges = 1"], "1"), (vec!["hud_edges = 0"], "0")] {
        let (saved, _) = c.case(exe, &lines, &["hud-edges", expected], &[]);
        assert!(saved.contains(&format!("hud_edges = {expected}\n")), "{lines:?}: {saved}");
        count += 1;
    }
    // CPU baseline (game_isa): v3 (0) default; v2 (1) round-trips; anything else reads as v3
    for (lines, expected, name) in
        [(vec![], "0", "v3"), (vec!["game_isa = v2"], "1", "v2"), (vec!["game_isa = banana"], "0", "v3")]
    {
        let (saved, _) = c.case(exe, &lines, &["isa", expected], &[]);
        assert!(saved.contains(&format!("game_isa = {name}\n")), "{lines:?}: {saved}");
        count += 1;
    }
    // Sound output (SKY-84): stereo by default; mono / 5.1 / 7.1 round-trip by name; anything else reads as stereo
    for (lines, expected, name) in [
        (vec![], "0", "stereo"),
        (vec!["audio_output = mono"], "1", "mono"),
        (vec!["audio_output = 5.1"], "2", "5.1"),
        (vec!["audio_output = 7.1"], "3", "7.1"),
        (vec!["audio_output = 9.2"], "0", "stereo"),
        (vec!["audio_output = surround"], "0", "stereo"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["audio-output", expected], &[]);
        assert!(saved.contains(&format!("audio_output = {name}\n")), "{lines:?}: {saved}");
        count += 1;
    }
    // Texture packs: the switch defaults on, the cap defaults Full; both round-trip; a cap other than 1024/2048 is Full
    for (lines, enabled, cap) in [
        (vec![], "1", "0"),
        (vec!["texpack = 0", "texpack_max = 2048"], "0", "2048"),
        (vec!["texpack = 1", "texpack_max = 1024"], "1", "1024"),
        (vec!["texpack_max = 512"], "1", "0"),
    ] {
        let (saved, _) = c.case(exe, &lines, &["texpack", enabled, cap], &[]);
        c.has(&saved, &lines, &[format!("texpack = {enabled}"), format!("texpack_max = {cap}")]);
        count += 1;
    }
    // Frame generation (Off / Auto / 2..8 fixed multiplier) and the latency axis migrated from the old anti_lag bool
    for (lines, framegen, latency, expect) in [
        (vec!["framegen = 3", "anti_lag = 1"], "3", "1", vec!["framegen = 3", "latency = anti_lag", "anti_lag = 1"]),
        (vec!["framegen = 9"], "8", "1", vec!["framegen = 8", "latency = anti_lag"]),
        (vec!["framegen = banana"], "0", "1", vec!["framegen = off", "latency = anti_lag"]),
        (vec!["framegen = 1"], "1", "1", vec!["framegen = auto"]),
        (vec!["framegen = auto"], "1", "1", vec!["framegen = auto"]),
        (vec!["framegen = 3x"], "3", "1", vec!["framegen = 3"]),
        (vec!["anti_lag = 1"], "0", "1", vec!["framegen = off", "latency = anti_lag", "anti_lag = 1"]),
        (vec!["anti_lag = 0"], "0", "0", vec!["latency = off", "anti_lag = 0"]),
        (vec!["latency = reflex"], "0", "2", vec!["latency = reflex", "anti_lag = 0"]),
        (vec!["latency = anti_lag"], "0", "1", vec!["latency = anti_lag", "anti_lag = 1"]),
        (vec![], "0", "1", vec!["framegen = off", "latency = anti_lag", "anti_lag = 1"]),
    ] {
        let (saved, _) = c.case(exe, &lines, &["framegen", framegen, latency], &[]);
        c.has(&saved, &lines, &expect.iter().map(|x| x.to_string()).collect::<Vec<_>>());
        count += 1;
    }
    // In-place game reboot: settings_load() rereads the ini, so a language change written to disk takes effect
    let (saved, r) = c.case(exe, &["language = es"], &["reload"], &[]);
    assert!(saved.contains("language = de\n"), "{saved:?}");
    assert!(r.ok());
    count += 1;
    println!("{count} parser, locale, upscaler / resolution default and roundtrip cases passed (LF/CRLF, empty/nonempty seeds)");
    let least = if cfg!(target_os = "linux") { 190 } else { 145 }; // (the locale variables are read on Linux only)
    assert!(count >= least, "{count} cases ran");
}
