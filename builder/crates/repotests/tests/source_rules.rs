//! Whole-tree source rules: module boundaries and game-address rules, the frozen settings keys, and the rule that
//! engine availability is only decided in the gpu_caps table. No game files.

use regex::Regex;
use skyward_repotests::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

// ------------------------------------------------------------------------------------------------ boundaries

/// The text with C / C++ comments blanked (line count kept) and string literals left as they are.
fn strip_comments(text: &str) -> String {
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let find = |from: usize, pat: &[char]| -> Option<usize> {
        (from..n.saturating_sub(pat.len() - 1)).find(|&k| t[k..k + pat.len()] == *pat)
    };
    let (mut out, mut i) = (String::new(), 0);
    while i < n {
        let c = t[i];
        if c == '"' || c == '\'' {
            let mut j = i + 1;
            while j < n && t[j] != c && t[j] != '\n' {
                j += if t[j] == '\\' { 2 } else { 1 };
            }
            out.extend(&t[i..(j + 1).min(n)]);
            i = j + 1;
        } else if i + 1 < n && t[i] == '/' && t[i + 1] == '/' {
            let mut j = find(i, &['\n']).unwrap_or(n);
            while j < n && t[j - 1] == '\\' {
                j = find(j + 1, &['\n']).unwrap_or(n);
            }
            i = j;
        } else if i + 1 < n && t[i] == '/' && t[i + 1] == '*' {
            let j = find(i + 2, &['*', '/']).map(|e| e + 2).unwrap_or(n);
            out.extend(t[i..j].iter().map(|&ch| if ch == '\n' { '\n' } else { ' ' }));
            i = j;
        } else {
            out.push(c);
            i += 1;
        }
    }
    out
}

fn runtime_files() -> Vec<PathBuf> {
    let exts = ["c", "h", "cpp", "m", "mm"];
    walk_files(&root().join("runtime"), &[])
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| exts.contains(&e.to_string_lossy().as_ref())))
        .collect()
}

/// A folder's key is its first path part under runtime/ ('' for runtime/*.c itself; nvn/maxwell and nvn/vulkan are
/// their own modules).
fn module_of(path: &Path) -> String {
    let rel = path.strip_prefix(root().join("runtime")).unwrap();
    let parts: Vec<String> = rel.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if parts.len() == 1 {
        return String::new();
    }
    if parts[0] == "nvn" && parts.len() > 2 && (parts[1] == "maxwell" || parts[1] == "vulkan") {
        return format!("nvn/{}", parts[1]);
    }
    if parts[0] == "nvn" && parts.len() > 2 {
        return "nvn".into();
    }
    parts[0].clone()
}

fn check_boundaries() -> Vec<String> {
    let allowed: BTreeMap<&str, Vec<&str>> = BTreeMap::from([
        ("", vec!["", "game_addresses", "platform", "services", "mods", "renhdrum"]), // the core: kernel, loader, settings, paths ...
        ("renhdrum", vec!["renhdrum"]),                                               // vendored HD rumble decoder
        ("game_addresses", vec!["game_addresses"]),                                   // tables only
        ("platform", vec!["platform", ""]), // OS shims: below everything but the core's types
        ("services", vec!["services", "", "game_addresses"]), // Switch OS services the host provides
        ("mods", vec!["mods", ""]),         // mod browser / installer
        ("nvn/maxwell", vec!["nvn/maxwell"]), // the shader translator stands alone
        ("nvn/vulkan", vec!["nvn/vulkan", "nvn/maxwell", "nvn", ""]), // graphics: no UI, no HLE above them
        ("nvn", vec!["nvn", "nvn/maxwell", ""]),
        ("hle", vec!["hle", "", "game_addresses"]), // game hooks: no UI, no graphics backend
        ("ui", vec!["ui", "", "mods", "game_addresses", "hle", "nvn", "nvn/vulkan", "nvn/maxwell"]), // the top: may use all of them
    ]);
    // (file, included header) -> why it breaks the rules. Remove the entry when the include is gone.
    let known: BTreeMap<(&str, &str), &str> = BTreeMap::from([
        (("runtime/dsu.c", "hle/dsu_client.h"), "the DSU client protocol header is shared with the core"),
        (("runtime/hd_rumble_setup.cpp", "ui/update_install.h"), "setup shares the updater installer types"),
        (("runtime/settings.c", "nvn/gpu_caps.h"), "settings validate against the graphics capability table"),
        (("runtime/settings.c", "hle/mouse_sword.h"), "settings hold the mouse-sword tuning"),
        (("runtime/services/fs.c", "../mods/mods_install.h"), "the file service resolves mod overlays"),
        (
            ("runtime/services/fs.c", "../mods/linkle_repair.h"),
            "character mods are repaired before the overlay is built",
        ),
        (("runtime/hle/input.c", "../nvn/nvn.h"), "input reads the window / renderer state"),
        (("runtime/hle/input.c", "../nvn/renderer.h"), "input reads the window / renderer state"),
        (("runtime/hle/input.c", "../ui/menu.h"), "menu_input_captured()"),
        (("runtime/mods/mods_install.c", "../nvn/texpack_packs.h"), "texture-pack installer uses the pack scanner"),
        (("runtime/nvn/gpu_caps.h", "vulkan/dlss_why.h"), "DLSS refusal reasons shown with the capability table"),
        (("runtime/nvn/metal.m", "ui/menu.h"), "menu overlay draw hook"),
        (("runtime/nvn/vulkan/device.c", "../../ui/menu.h"), "menu overlay draw hook"),
        (("runtime/nvn/vulkan/dlss.c", "../../hle/nv_core_find.h"), "DLSS probe shares the NV core finder"),
        (("runtime/nvn/vulkan/dlss.c", "../../hle/nv_driver_version.h"), "DLSS probe shares the driver-version parser"),
    ]);
    let known: BTreeMap<(String, String), &str> =
        known.into_iter().map(|((a, b), c)| ((a.to_string(), b.to_string()), c)).collect();
    let runtime = root().join("runtime");
    let files = runtime_files();
    let mut by_name: BTreeMap<String, Vec<PathBuf>> = BTreeMap::new();
    for p in &files {
        by_name.entry(p.file_name().unwrap().to_string_lossy().into_owned()).or_default().push(p.clone());
    }
    let inc = Regex::new(r#"(?m)^[ \t]*#[ \t]*include[ \t]+"([^"]+)""#).unwrap();
    let resolve = |owner: &Path, include: &str| -> Option<PathBuf> {
        for base in [owner.parent().unwrap().to_path_buf(), runtime.clone()] {
            if let Ok(c) = base.join(include).canonicalize() {
                if c.is_file() && c.starts_with(&runtime) && c != runtime {
                    return Some(c);
                }
            }
        }
        let name = Path::new(include).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        by_name.get(&name).filter(|v| v.len() == 1).map(|v| v[0].clone())
    };
    let (mut seen_known, mut problems) = (BTreeSet::new(), Vec::new());
    for p in &files {
        let mine = module_of(p);
        assert!(allowed.contains_key(mine.as_str()), "{}: module {mine:?} has no rule in ALLOWED", rel(p));
        for m in inc.captures_iter(&strip_comments(&String::from_utf8_lossy(&fs::read(p).unwrap()))) {
            let Some(target) = resolve(p, &m[1]) else { continue };
            let theirs = module_of(&target);
            if allowed[mine.as_str()].contains(&theirs.as_str()) {
                continue;
            }
            let key = (rel(p), m[1].to_string());
            if known.contains_key(&key) {
                seen_known.insert(key.clone());
            } else {
                problems.push(format!(
                    "{} includes \"{}\": module {:?} may not use {:?}",
                    key.0,
                    key.1,
                    if mine.is_empty() { "core" } else { &mine },
                    if theirs.is_empty() { "core" } else { &theirs }
                ));
            }
        }
    }
    for k in known.keys() {
        if !seen_known.contains(k) {
            problems.push(format!("KNOWN entry no longer needed: {} \"{}\"", k.0, k.1));
        }
    }
    problems
}

fn check_addresses() -> Vec<String> {
    let ga_use = Regex::new(r"\bGA(?:_FIELD|_AT)?\(\s*([A-Z][A-Z0-9_]*)\s*\)").unwrap();
    let guest = Regex::new(r"\b0[xX]7[0-2][0-9a-fA-F]{8}\b").unwrap();
    // code (not comments) that may hold such a literal: the memory map's bases, not a game address
    let literal_ok = [
        ("runtime/gamebuild.c", "0x7000000000"),
        ("runtime/gamebuild.c", "0x7040000000"),
        ("runtime/rt.h", "0x7040000000"),
    ];
    let mut names = BTreeSet::new();
    let ga_addr = Regex::new(r"(?m)^\s*GA_ADDR\(\s*([A-Z0-9_]+)\s*,").unwrap();
    for h in walk_files(&root().join("runtime/game_addresses"), &[]) {
        let n = h.file_name().unwrap().to_string_lossy().into_owned();
        if n.ends_with(".h") && n.contains("_v") {
            for c in ga_addr.captures_iter(&String::from_utf8_lossy(&fs::read(&h).unwrap())) {
                names.insert(c[1].to_string());
            }
        }
    }
    assert!(!names.is_empty(), "no GA_ADDR names found in runtime/game_addresses");
    let mut problems = Vec::new();
    for p in runtime_files() {
        let r = rel(&p);
        if r.starts_with("runtime/game_addresses/") {
            continue;
        }
        let code = strip_comments(&String::from_utf8_lossy(&fs::read(&p).unwrap()));
        for c in ga_use.captures_iter(&code) {
            if !names.contains(&c[1]) {
                problems.push(format!(
                    "{r}: GA({}) is not in the SS address table (add it with the feature that uses it)",
                    &c[1]
                ));
            }
        }
        for l in guest.find_iter(&code) {
            if !literal_ok.contains(&(r.as_str(), l.as_str())) {
                problems.push(format!(
                    "{r}: guest address literal {}: put it in runtime/game_addresses/ and use GA()",
                    l.as_str()
                ));
            }
        }
    }
    problems
}

/// Module boundaries and game-address rules (and the checks' own self-test: a seeded violation is caught).
#[test]
fn boundaries() {
    let ga_use = Regex::new(r"\bGA(?:_FIELD|_AT)?\(\s*([A-Z][A-Z0-9_]*)\s*\)").unwrap();
    let guest = Regex::new(r"\b0[xX]7[0-2][0-9a-fA-F]{8}\b").unwrap();
    assert_eq!(
        strip_comments("a // 0x7000000000\nb /* 0x7000000001 */ c \"0x7000000002\"").matches("0x70000000").count(),
        1
    );
    assert!(guest.is_match("x = 0x7000e2d0c8;") && !guest.is_match("x = 0x1000e2d0c8; y = 0x700;"));
    assert_eq!(
        ga_use
            .captures_iter("GA(FOO_1) + GA_FIELD(BAR) + GA_AT(baz) + MY_GA(QUX)")
            .map(|c| c[1].to_string())
            .collect::<Vec<_>>(),
        ["FOO_1", "BAR"]
    );
    let mut failures = check_boundaries();
    failures.extend(check_addresses());
    assert!(failures.is_empty(), "{}\n{} source rule violation(s)", failures.join("\n"), failures.len());
}

// ------------------------------------------------------------------------------------------------ settings keys

fn literals_with_positions(text: &str) -> Vec<(usize, String)> {
    let t: Vec<char> = text.chars().collect();
    let (mut result, mut i) = (Vec::new(), 0);
    while i < t.len() {
        if t[i] != '"' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        while j < t.len() && t[j] != '"' {
            if t[j] == '\\' {
                j += 1;
            }
            j += 1;
        }
        result.push((i, t[i + 1..j.min(t.len())].iter().collect()));
        i = j + 1;
    }
    result
}
fn string_literals(text: &str) -> Vec<String> {
    literals_with_positions(text).into_iter().map(|(_, l)| l).collect()
}
fn saved_keys(src: &str) -> Vec<String> {
    let save = &src[src.find("void settings_save").expect("settings_save")..];
    let mut entries: Vec<(usize, String)> = Vec::new();
    for (pos, literal) in literals_with_positions(save) {
        for line in literal.split("\\n") {
            let line = line.trim();
            if !line.contains(" = ") {
                continue;
            }
            let key = line.split_once(" = ").unwrap().0.trim();
            if key.chars().next().is_some_and(|c| c.is_alphabetic())
                && key.chars().all(|c| c.is_alphanumeric() || c == '_')
            {
                entries.push((pos, key.to_string()));
            }
        }
    }
    entries.sort_by_key(|e| e.0);
    let mut keys: Vec<String> = Vec::new();
    for (_, k) in entries {
        if !keys.contains(&k) {
            keys.push(k);
        }
    }
    keys
}

/// Frozen skywardrecomp.ini keys and saved value names: keys and strings may only be appended, never renamed,
/// removed or reordered.
#[test]
fn settings_keys() {
    let frozen_keys = [
        "aspect",
        "fullscreen",
        "volume",
        "reverb",
        "movie_audio",
        "show_fps",
        "fps",
        "anisotropy",
        "lod_bias",
        "upscaler",
        "antialias",
        "sharpen",
        "shadows",
        "ambient_occlusion",
        "resolution",
        "inv_keys",
        "dpad_move",
        "free_cam",
        "zr_attack",
        "free_cam_sens",
        "rumble",
        "rumble_strength",
        "controller_light",
        "background_input",
        "move_360",
        "prompts",
        "menu_confirm",
        "language",
        "game_isa",
        "tracker",
        "tracker_filters",
        "aspect_asked",
        "menu_tip_seen",
        "onedrive_kept",
        "chaos_letters",
        "cheat_hearts",
        "cheat_ammo",
        "cheat_rupees",
        "screen_filter",
        "vsync",
        "fullscreen_monitor",
        "anti_lag",
        "lstick_deadzone",
        "rstick_deadzone",
        "stick_outer_range",
        "stick_center",
        "motion_controls",
        "motion_sens",
        "motion_bias",
        "cheat_stamina",
        "cheat_invincible",
        "cheat_skyward_strike",
        "cheat_hit_range",
        "cheat_moonjump",
        "cheat_loftwing",
        "cheat_beetle",
        "cheat_move_speed",
        "cheat_run_speed",
        "cheat_game_speed",
        "texpack",
        "texpack_max",
        "framegen",
        "latency",
        "dsu_enabled",
        "dsu_host",
        "dsu_port",
        "recommended_pending",
        "music_volume",
        "effects_volume",
        "battle_music",
        "movie_av1",
    ];
    // Keys settings no longer reads or writes. An old ini that still holds one must load as if the line were not there.
    let removed_keys = [
        "cheat_hookshot",
        "no_buff_drops",
        "diff_damage",
        "diff_ohko",
        "diff_hero",
        "walk_speed",
        "walk_speed_dungeons",
        "timer_position",
        "timer",
        "livesplit",
        "livesplit_host",
        "mirror_mode",
        "blur_removal",
        "hide_hero_icon",
        "tunic",
        "hearts",
        "hair",
        "shield",
        "skin",
        "leaves",
        "grass",
        "sand",
        "enemy_colours",
    ];
    let frozen_values: Vec<(&str, Vec<&str>)> = vec![
        ("aspect", vec!["original", "unlocked"]),
        ("fps", vec!["unlocked", "auto"]),
        ("upscaler", vec!["auto", "metalfx", "fsr1", "bilinear", "fsr_aa"]),
        ("antialias", vec!["smaa", "off"]),
        ("shadows", vec!["high", "default"]),
        ("ambient_occlusion", vec!["high", "off", "switch"]),
        ("resolution", vec!["auto", "%dx", "dynamic", "75%", "50%", "25%", "match"]), // writes "auto" inline, then res_name()
        ("menu_confirm", vec!["controller", "game"]),
        (
            "g_language_codes",
            vec!["auto", "ja", "en-US", "es", "fr", "de", "it", "nl", "ru", "ko", "zh-Hans", "zh-Hant"],
        ),
        ("prompts", vec!["auto", "nintendo", "xbox", "playstation"]),
        ("letters", vec!["off", "explored", "map"]),
        ("k_screen_filter_keys", vec!["off", "grayscale", "vivid"]),
        ("framegen", vec!["off", "auto"]),
        ("k_latency_keys", vec!["off", "anti_lag", "reflex"]),
    ];
    let tables = ["g_language_codes", "k_screen_filter_keys", "k_latency_keys", "prompts", "letters"];
    // The loader maps any other value to these; they never appear in a comparison; %dx is a printf format.
    let fallback = ["%dx", "fsr1", "metalfx", "smaa", "default", "switch", "match", "controller", "left"];
    let src = read("runtime/settings.c");
    let keys = saved_keys(&src);
    let missing: Vec<_> = frozen_keys.iter().filter(|k| !keys.iter().any(|x| x == *k)).collect();
    assert!(missing.is_empty(), "ini keys removed or renamed: {missing:?}");
    for (name, frozen) in &frozen_values {
        let actual: Vec<String> = if tables.contains(name) {
            let start =
                src.find(&format!("const char *const {name}")).unwrap_or_else(|| panic!("missing value table {name}"));
            let brace = start + src[start..].find('{').expect("brace");
            let end = brace + src[brace..].find("};").expect("table end");
            string_literals(&src[brace..end])
        } else {
            let needle = format!("fprintf(f, \"{name} = %s");
            let start = src.find(&needle).unwrap_or_else(|| panic!("missing saved string for {name}"));
            let end = start + src[start..].find(");").expect("fprintf end");
            let mut v: Vec<String> = string_literals(&src[start..end]).into_iter().skip(1).collect();
            if *name == "resolution" {
                let s = src.find("res_name(int m)").expect("res_name()");
                let b = s + src[s..].find('{').unwrap();
                let e = b + src[b..].find("\n}").unwrap();
                v.extend(string_literals(&src[b..e]));
            }
            v
        };
        if tables.contains(name) {
            assert!(actual.len() >= frozen.len(), "{name}: value removed: {actual:?} (frozen {frozen:?})");
            assert_eq!(
                &actual[..frozen.len()],
                &frozen.iter().map(|s| s.to_string()).collect::<Vec<_>>()[..],
                "{name}: saved value renamed or reordered: {actual:?} (frozen {frozen:?})"
            );
        } else {
            let gone: Vec<_> = frozen.iter().filter(|v| !actual.iter().any(|a| a == *v)).collect();
            assert!(gone.is_empty(), "{name}: saved value removed or renamed: {gone:?}");
        }
    }
    let written: Vec<_> = removed_keys.iter().filter(|k| keys.iter().any(|x| x == *k)).collect();
    assert!(written.is_empty(), "removed ini keys are written again: {written:?}");
    let clash: Vec<_> = removed_keys.iter().filter(|k| frozen_keys.contains(k)).collect();
    assert!(clash.is_empty(), "a key is both frozen and removed: {clash:?}");
    // the load side
    let (s, e) = (src.find("void settings_load").unwrap(), src.find("void settings_save").unwrap());
    let literals = string_literals(&src[s..e]);
    let lost: Vec<_> = frozen_keys.iter().filter(|k| !literals.iter().any(|l| l == *k)).collect();
    assert!(lost.is_empty(), "load side lost ini keys: {lost:?}");
    let parsed: Vec<_> = removed_keys.iter().filter(|k| literals.iter().any(|l| l == *k)).collect();
    assert!(parsed.is_empty(), "load side parses removed ini keys again: {parsed:?}");
    for (name, frozen) in &frozen_values {
        if tables.contains(name) {
            continue;
        }
        let missing: Vec<_> =
            frozen.iter().filter(|v| !fallback.contains(v) && !literals.iter().any(|l| l == *v)).collect();
        assert!(missing.is_empty(), "load side lost saved values for {name}: {missing:?}");
    }
}

// ------------------------------------------------------------------------------------------------ gpu caps

const ENGINES: &str = r"UPSCALE_(?:BILINEAR|METALFX|FSR1|FSR_AA|FSR|DLSS|DLAA)";

fn engine_comparisons(text: &str) -> Vec<(usize, String)> {
    let re = Regex::new(&format!(r"(?:==|!=)\s*\b{ENGINES}\b|\b{ENGINES}\b\s*(?:==|!=)")).unwrap();
    text.lines().enumerate().filter(|(_, l)| re.is_match(l)).map(|(i, l)| (i + 1, l.to_string())).collect()
}

/// (bad, allowed) over every scanned source under `runtime`; accepted paths print as runtime/<rel>.
fn scan_tree(runtime: &Path) -> (Vec<String>, usize) {
    let scanned = ["c", "h", "m", "mm", "cpp"];
    let allowed_files = ["runtime/nvn/gpu_caps.c", "runtime/nvn/gpu_caps.h", "runtime/settings.c"];
    let (mut bad, mut allowed) = (Vec::new(), 0);
    for p in walk_files(runtime, &[]) {
        if !p.extension().is_some_and(|e| scanned.contains(&e.to_string_lossy().as_ref())) {
            continue;
        }
        let r = format!("runtime/{}", p.strip_prefix(runtime).unwrap().to_string_lossy().replace('\\', "/"));
        let hits = engine_comparisons(&fs::read_to_string(&p).unwrap());
        if allowed_files.contains(&r.as_str()) {
            allowed += hits.len();
        } else {
            bad.extend(hits.into_iter().map(|(n, l)| format!("{r}:{n}: {}", l.trim())));
        }
    }
    (bad, allowed)
}

/// The capability table: pure-C test on this host and with __APPLE__ defined (the macOS gate on a non-macOS machine),
/// plus the rule that no other renderer file re-derives engine availability from the stored UPSCALE_* value.
#[test]
fn gpu_caps() {
    // The scanner itself must flag a comparison and leave an assignment alone (a check that never fails is no check).
    assert!(!engine_comparisons("if (g_settings.upscaler == UPSCALE_DLSS) x;").is_empty());
    assert!(!engine_comparisons("if (UPSCALE_FSR_AA != g_settings.upscaler) x;").is_empty());
    assert!(engine_comparisons("g_settings.upscaler = ui == 0 ? UPSCALE_BILINEAR : UPSCALE_SHARP;").is_empty());
    // The walker must scan .m as well as .c/.h/.mm/.cpp, and not a non-source suffix.
    let dir = Scratch::new("gpucaps");
    let tree = dir.path("runtime");
    fs::create_dir_all(tree.join("nvn")).unwrap();
    fs::write(tree.join("nvn/metal.m"), "if (g_settings.upscaler == UPSCALE_FSR) return nil;\n").unwrap();
    assert!(!scan_tree(&tree).0.is_empty(), "an injected .m comparison was not caught");
    fs::write(tree.join("nvn/metal.txt"), "if (g_settings.upscaler == UPSCALE_FSR) return nil;\n").unwrap();
    assert_eq!(scan_tree(&tree).0.len(), 1, "(.txt is not source)");
    let (bad, allowed) = scan_tree(&root().join("runtime"));
    assert!(
        bad.is_empty(),
        "engine availability compared outside gpu_caps (use gpu_caps_selected*()):\n{}",
        bad.join("\n")
    );
    assert!(allowed > 0, "no engine comparison found in the named adapter files: the scan is broken, not the tree");
    println!("OK: {allowed} engine comparison lines, all in gpu_caps / settings.c");
    if !have_cc() {
        return eprintln!("SKIP no C compiler for the table test");
    }
    let src = [
        "-std=gnu11",
        "-O1",
        "-Wall",
        "-Wextra",
        "-Iruntime",
        "runtime/nvn/gpu_caps.c",
        "runtime/nvn/vulkan/dlss_why.c",
        "tools/test_gpu_caps.c",
    ];
    let exe = compile(&dir, "test_gpu_caps", &src);
    expect_ok("gpu_caps", &run(&exe, &[]), &[]);
    if !cfg!(target_os = "macos") {
        // the host build already has the gate on macOS
        let mut with_apple = src.to_vec();
        with_apple.push("-D__APPLE__");
        let exe = compile(&dir, "test_gpu_caps_macos", &with_apple);
        expect_ok("gpu_caps (__APPLE__)", &run(&exe, &[]), &[]);
    }
}
