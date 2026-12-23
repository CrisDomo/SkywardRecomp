//! More source-text checks: FSR packaging constants, prompt icon masks, launcher UI palette contrast.

use regex::Regex;
use skyward_repotests::*;
use std::collections::BTreeMap;
use std::fs;

/// The native FSR 4 for Linux: the app's constants, the build script, the release workflow, the loader and the CI all
/// name the same files and the same release.
#[test]
fn fsr_native_packaging() {
    let header = read("runtime/ui/fsr_install.h");
    let m: BTreeMap<String, String> = Regex::new(r#"(?m)^#define (FSR_NATIVE_\w+) "(.*)""#)
        .unwrap()
        .captures_iter(&header)
        .map(|c| (c[1].to_string(), c[2].to_string()))
        .collect();
    // header
    for k in ["FSR_NATIVE_TAG", "FSR_NATIVE_ASSET", "FSR_NATIVE_SUMS", "FSR_NATIVE_FILE", "FSR_NATIVE_DIR"] {
        assert!(m.get(k).is_some_and(|v| !v.is_empty()), "fsr_install.h lost {k}");
    }
    assert_eq!(m["FSR_NATIVE_FILE"], "amd_fidelityfx_upscaler_vk.so", "fsr.c loads amd_fidelityfx_upscaler_vk.so");
    assert!(m["FSR_NATIVE_ASSET"].ends_with("linux-x86_64.so"), "the asset is the x86-64 library");
    assert_eq!(m["FSR_NATIVE_SUMS"], "SHA256SUMS", "the update path's checksum file is named SHA256SUMS");
    assert!(
        !Regex::new(r"^(v\d|beta_\d)").unwrap().is_match(&m["FSR_NATIVE_TAG"]),
        "the component tag {} looks like an app release",
        m["FSR_NATIVE_TAG"]
    );
    // script
    let script = read("tools/build_fsr_native.sh");
    assert!(
        script.contains("FSR_NATIVE_ASSET")
            && script.contains("FSR_NATIVE_SUMS")
            && script.contains("runtime/ui/fsr_install.h"),
        "build_fsr_native.sh does not read the asset and checksum names from fsr_install.h"
    );
    for name in ["FSR4UP_COMMIT", "VULKAN_HEADERS_COMMIT"] {
        let c = Regex::new(&format!(r"(?m)^{name}=([0-9a-f]+)")).unwrap().captures(&script);
        assert!(c.is_some_and(|c| c[1].len() == 40), "{name} is not a full 40-hex commit pin");
    }
    let mut fetches: Vec<String> = Regex::new(r#"fetch -q --depth 1 origin "\$(\w+)""#)
        .unwrap()
        .captures_iter(&script)
        .map(|c| c[1].to_string())
        .collect();
    fetches.sort();
    assert_eq!(
        fetches,
        ["FSR4UP_COMMIT", "VULKAN_HEADERS_COMMIT"],
        "the sources are not fetched by their pinned commit"
    );
    assert!(script.matches("rev-parse HEAD").count() >= 4, "the fetched commits are not verified");
    assert!(script.contains("tools/fetch_fsr.sh"), "AMD's DLL does not come from the sha256-pinned fetch_fsr.sh");
    assert!(script.contains("VULKAN_HEADERS_DIR"), "the script no longer proves the pinned Vulkan headers were used");
    for sym in ["ffxCreateContext", "ffxDestroyContext", "ffxQuery", "ffxDispatch"] {
        assert!(script.contains(sym), "the script does not check the library exports {sym}");
    }
    // workflow
    let wf = read(".github/workflows/fsr-native.yml");
    assert!(
        wf.contains("workflow_dispatch") && wf.contains("on:\n  workflow_dispatch"),
        "the workflow is no longer manual"
    );
    assert!(
        wf.contains("runtime/ui/fsr_install.h") && wf.contains("FSR_NATIVE_TAG"),
        "the workflow does not read the tag from fsr_install.h"
    );
    assert!(wf.contains("tools/build_fsr_native.sh"), "the workflow does not run the build script");
    assert!(wf.contains(&m["FSR_NATIVE_ASSET"]), "the glibc check names another file than FSR_NATIVE_ASSET");
    assert!(
        wf.contains("--prerelease") && wf.contains("--latest=false"),
        "the component release must not become the latest app release"
    );
    assert!(
        !wf.contains("--clobber"),
        "the workflow replaces a published release: the app trusts that release's SHA256SUMS"
    );
    assert!(
        wf.contains("gh release view") && wf.contains("already exists"),
        "the workflow does not refuse an existing release"
    );
    assert!(
        wf.split("publish:").next().unwrap().contains("ubuntu-22.04"),
        "the library is not built on the oldest supported glibc"
    );
    assert!(wf.contains("2.35"), "the glibc floor check is gone");
    // loader
    let fsr_c = read("runtime/nvn/vulkan/fsr.c");
    let install_mm = read("runtime/ui/fsr_install.mm");
    assert!(fsr_c.contains("\"%s/fsr\"") && m["FSR_NATIVE_DIR"] == "fsr", "fsr.c does not probe <data folder>/fsr/");
    assert!(fsr_c.contains("amd_fidelityfx_upscaler_vk.so"), "fsr.c does not load the native library name");
    assert!(
        header.contains("VENDOR_FSR ? FSR_NATIVE_DIR")
            && install_mm.contains("vendor_dir")
            && install_mm.contains("FSR_NATIVE_FILE"),
        "the installer does not use the shared names"
    );
    assert!(
        header.contains("update_asset_url_ok"),
        "the download URL is no longer restricted to this project's releases"
    );
    assert!(read(".gitignore").lines().any(|l| l == "/fsr/"), ".gitignore lacks /fsr/ (a dev checkout's data folder)");
    assert!(
        read(".github/workflows/ci.yml").contains("test_fsr_install.cpp"),
        "ci.yml does not run tools/test_fsr_install.cpp"
    );
    assert!(
        read("THIRD_PARTY_NOTICES.md").to_lowercase().contains("fsr4up"),
        "THIRD_PARTY_NOTICES.md does not credit fsr4up-vk"
    );
}

/// Prompt icon masks (runtime/nvn/assets/prompt_icons_data.h): size, coverage, outline keycaps, equal mouse heights;
/// byte-identical regeneration when ffmpeg and bash are on PATH.
#[test]
fn prompt_icons() {
    const N: usize = 256;
    let header_path = "runtime/nvn/assets/prompt_icons_data.h";
    let text = read(header_path);
    let arr = Regex::new(r"(\w+)\[\]\s*=\s*\{([^}]*)\}").unwrap();
    let hex = Regex::new(r"0x[0-9a-fA-F]{2}").unwrap();
    let a: BTreeMap<String, Vec<u8>> = arr
        .captures_iter(&text)
        .map(|c| {
            (
                c[1].to_string(),
                hex.find_iter(&c[2]).map(|h| u8::from_str_radix(&h.as_str()[2..], 16).unwrap()).collect(),
            )
        })
        .collect();
    let rows = |mask: &[u8]| {
        let covered: Vec<usize> = (0..N).filter(|y| mask[y * N..(y + 1) * N].iter().any(|&b| b > 127)).collect();
        (covered[0], *covered.last().unwrap())
    };
    for name in
        ["kPromptIconLmb", "kPromptIconRmb", "kPromptIconMmb", "kPromptIconM4", "kPromptKeySquare", "kPromptKeyWide"]
    {
        let m = &a[name];
        assert_eq!(m.len(), N * N, "{name}");
        assert!(
            m[0] == 0 && m[N - 1] == 0 && m[N * (N - 1)] == 0 && m[N * N - 1] == 0,
            "{name}: corners not transparent"
        );
        let share = m.iter().filter(|&&b| b > 127).count() as f64 / (N * N) as f64;
        assert!((0.03..=0.60).contains(&share), "{name}: {share}");
    }
    for name in ["kPromptKeySquare", "kPromptKeyWide"] {
        // outlines: room inside for the key's name
        let m = &a[name];
        let n = (96..160).flat_map(|y| (96..160).map(move |x| (y, x))).filter(|&(y, x)| m[y * N + x] > 127).count();
        let centre = n as f64 / 64.0 / 64.0;
        assert!(centre < 0.05, "{name}: {centre}");
    }
    let mice = ["kPromptIconLmb", "kPromptIconRmb", "kPromptIconMmb", "kPromptIconM4"];
    let heights: Vec<usize> = mice
        .iter()
        .map(|n| {
            let (t, b) = rows(&a[*n]);
            b - t
        })
        .collect();
    assert!(heights.iter().max().unwrap() - heights.iter().min().unwrap() <= 4, "{heights:?}"); // the mouse body is the same size in every icon
    for i in 0..mice.len() {
        for j in i + 1..mice.len() {
            assert_ne!(a[mice[i]], a[mice[j]], "{} == {}", mice[i], mice[j]);
        }
    }
    if on_path("ffmpeg") && on_path("bash") {
        let dir = Scratch::new("promptico");
        let out = dir.path("out.h");
        let st = std::process::Command::new("bash")
            .args(["tools/gen_prompt_icons.sh"])
            .arg(&out)
            .current_dir(root())
            .status()
            .unwrap();
        assert!(st.success());
        assert_eq!(
            fs::read(&out).unwrap(),
            fs::read(root().join(header_path)).unwrap(),
            "regenerated header differs from the committed one"
        );
    } else {
        eprintln!("ffmpeg not found: regeneration check skipped");
    }
}

/// Launcher UI tokens: every colour comes from palette.h; text keeps its contrast over the brightest background.
#[test]
fn ui_palette() {
    let ui = root().join("runtime/ui");
    let pal = read("runtime/ui/palette.h");
    let mut problems: Vec<String> = Vec::new();
    let mut fail = |where_: &str, why: String| problems.push(format!("{where_}: {why}"));
    let rgb_re =
        |name: &str| Regex::new(&format!(r"#define\s+{name}\s+IM_COL32\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)")).unwrap();
    let rgba_re = |name: &str| {
        Regex::new(&format!(
            r"#define\s+{name}\s+ImVec4\(\s*([\d.]+)f?\s*,\s*([\d.]+)f?\s*,\s*([\d.]+)f?\s*,\s*([\d.]+)f?\s*\)"
        ))
        .unwrap()
    };
    let pal_rgb = |name: &str, fail: &mut dyn FnMut(&str, String)| -> Option<[f64; 3]> {
        match rgb_re(name).captures(&pal) {
            Some(c) => Some([c[1].parse().unwrap(), c[2].parse().unwrap(), c[3].parse().unwrap()]),
            None => {
                fail("palette.h", format!("{name} is not an IM_COL32 token"));
                None
            }
        }
    };
    let pal_rgba = |name: &str, fail: &mut dyn FnMut(&str, String)| -> Option<[f64; 4]> {
        match rgba_re(name).captures(&pal) {
            Some(c) => {
                let f = |i: usize| c[i].parse::<f64>().unwrap();
                Some([f(1) * 255.0, f(2) * 255.0, f(3) * 255.0, f(4)])
            }
            None => {
                fail("palette.h", format!("{name} is not an ImVec4 token"));
                None
            }
        }
    };
    let lum = |rgb: [f64; 3]| {
        let ch = |c: f64| {
            let c = c / 255.0;
            if c <= 0.03928 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * ch(rgb[0]) + 0.7152 * ch(rgb[1]) + 0.0722 * ch(rgb[2])
    };
    let contrast = |a: [f64; 3], b: [f64; 3]| {
        let (la, lb) = (lum(a), lum(b));
        (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
    };
    let over = |fg: [f64; 4], bg: [f64; 3]| {
        let a = fg[3];
        [0, 1, 2].map(|i| a * fg[i] + (1.0 - a) * bg[i])
    };
    let mm: Vec<_> = walk_files(&ui, &[]).into_iter().filter(|p| p.extension().is_some_and(|e| e == "mm")).collect();
    // 1. Effects and draw-time font scaling are gone.
    let scale = Regex::new(r"FontGlobalScale\s*=\s*([^;]+);").unwrap();
    for path in &mm {
        let text = String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
        for (i, line) in text.lines().enumerate() {
            for dead in ["text_fx", "sparkle", "SetWindowFontScale"] {
                if line.contains(dead) {
                    fail(&format!("{}:{}", rel(path), i + 1), format!("{dead} must not exist"));
                }
            }
            if let Some(m) = scale.captures(line) {
                let v = m[1].trim();
                if !["s", "scale", "s * 0.5f"].contains(&v) {
                    fail(
                        &format!("{}:{}", rel(path), i + 1),
                        format!("FontGlobalScale = {v:?} (allowed: s, scale, s * 0.5f)"),
                    );
                }
            }
        }
    }
    // 2. No numeric colour literal outside palette.h.
    let lit1 = Regex::new(r"\bIM_COL32\(\s*\d").unwrap();
    let lit2 = Regex::new(r"\bImVec4\(\s*[\d.]").unwrap();
    for path in &mm {
        let text = String::from_utf8_lossy(&fs::read(path).unwrap()).into_owned();
        for (i, line) in text.lines().enumerate() {
            if lit1.is_match(line) || lit2.is_match(line) {
                fail(&format!("{}:{}", rel(path), i + 1), "colour literal; use a palette.h token (PAL_*)".into());
            }
        }
    }
    // 3. The type scale exists and matches the contract.
    let launcher = read("runtime/ui/launcher.mm");
    let menu = read("runtime/ui/menu.mm");
    // (a size given to the surface's font loader, ui_font(size, ...), or to ImGui directly)
    let font = Regex::new(r"(?:AddFontFromFileTTF\([^,]+, |\bui_font\()(\d+(?:\.\d+)?)").unwrap();
    for (name, text, want) in
        [("launcher.mm", &launcher, vec!["34", "51", "69", "101", "160"]), ("menu.mm", &menu, vec!["26", "38", "52"])]
    {
        let sizes: Vec<String> = font.captures_iter(text).map(|c| c[1].to_string()).collect();
        for w in want {
            if !sizes.iter().any(|s| s == w) {
                let mut set = sizes.clone();
                set.sort();
                set.dedup();
                fail(name, format!("type scale size {w} px missing from the font atlas (found {set:?})"));
            }
        }
    }
    // 4. Contrast of the text tokens over the worst background each is used on.
    let bright = [0xE6 as f64, 0xF0 as f64, 0xFF as f64];
    let panel = pal_rgba("PAL_PANEL_V4", &mut fail);
    let home = pal_rgba("PAL_PANEL_HOME_V4", &mut fail);
    if let (Some(panel), Some(home)) = (panel, home) {
        let (bg_panel, bg_home) = (over(panel, bright), over(home, bright));
        for (name, want) in [("PAL_TEXT", 4.5), ("PAL_TEXT2", 4.5), ("PAL_DIM", 4.5)] {
            let Some(rgb) = pal_rgb(name, &mut fail) else { continue };
            for (where_, bg) in [("panel", bg_panel), ("home card", bg_home)] {
                let r = contrast(rgb, bg);
                if r < want {
                    fail("palette.h", format!("{name} on the {where_} over bright art is {r:.1}:1 (needs {want}:1)"));
                }
            }
        }
    }
    // 5. The bottom scrim covers the corner text.
    match Regex::new(r"kBottomScrim\[\]\[2\]\s*=\s*\{").unwrap().find(&launcher) {
        None => fail("launcher.mm", "no kBottomScrim table: corner text sits on bare artwork".into()),
        Some(m) => {
            let tail: String = launcher[m.end()..].chars().take(300).collect();
            let stops: Vec<(f64, f64)> = Regex::new(r"\{\s*([\d.]+)f?\s*,\s*([\d.]+)f?\s*\}")
                .unwrap()
                .captures_iter(&tail)
                .map(|c| (c[1].parse().unwrap(), c[2].parse().unwrap()))
                .collect();
            if stops.is_empty() {
                fail("launcher.mm", "kBottomScrim is empty".into());
            } else {
                if stops.windows(2).any(|w| w[0].1 > w[1].1) {
                    fail("launcher.mm", format!("kBottomScrim stops are not monotonic: {stops:?}"));
                }
                let last = stops.last().unwrap().1;
                if last < 0.70 {
                    fail("launcher.mm", format!("kBottomScrim ends at {last:.2} (needs >= 0.70)"));
                } else {
                    let bg = over([0.0, 0.0, 0.0, last], bright);
                    if let Some(rgb) = pal_rgb("PAL_TEXT2", &mut fail) {
                        if contrast(rgb, bg) < 4.5 {
                            fail(
                                "launcher.mm",
                                format!("corner text over the scrim is {:.1}:1 (needs 4.5:1)", contrast(rgb, bg)),
                            );
                        }
                    }
                }
            }
        }
    }
    assert!(problems.is_empty(), "{}\n\n{} problem(s)", problems.join("\n"), problems.len());
}

/// The launcher's "Install" rows download the same vendor files, by the same hashes, as the developer scripts.
#[test]
fn vendor_runtime_pins() {
    let header = read("runtime/ui/fsr_install.h");
    let scripts = read("tools/fetch_fsr.sh") + &read("tools/fetch_ngx.sh");
    let row = Regex::new(r"(?m)^(?:windows |linux )?(\S+) ([0-9a-f]{64}) \S+\s*$").unwrap();
    let pins: BTreeMap<&str, &str> =
        row.captures_iter(&scripts).map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str())).collect();
    let used = Regex::new(r#"/" "([^"]+)",\s*"[^"]+", "([0-9a-f]{64})""#).unwrap();
    let mut n = 0;
    for c in used.captures_iter(&header) {
        let (file, sha) = (&c[1], &c[2]);
        assert_eq!(pins.get(file).copied(), Some(sha), "fsr_install.h and the fetch script differ on {file}");
        n += 1;
    }
    assert_eq!(n, 9, "fsr_install.h lost a pinned file");
}

/// The 0.9.0 updater copies a release over the old folder, so that version's zig/ is still there: the package's own
/// compiler archive has to win over it.
#[test]
fn bundled_zig_archive_beats_leftover_folder() {
    let src = read("runtime/gamebuild.c");
    let archive = src.find("rt_resource(\"zig.7z\"").expect("gamebuild.c no longer looks for zig.7z");
    let folder = src.find("rt_resource(\"zig\" SEP \"zig\"").expect("gamebuild.c no longer looks for zig/");
    assert!(archive < folder, "a zig/ folder left by an older version would be used instead of the package's zig.7z");
}
