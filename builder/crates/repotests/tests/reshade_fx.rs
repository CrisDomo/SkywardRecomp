//! ReShade import (runtime/reshade_import.h): scan lists presets and shaders/textures, stage copies a dropped bundle, refuses
//! one over the file cap, accepts a bundle with no presets, skips .ini files without Techniques=. Second half
//! (tools/test_reshade_fx_compile.cpp): the FX compile path (fx_compile/fx_preset over third_party/reshade_fx) with no GPU:
//! one-pass and two-pass synthetic .fx compile, a missing include and a missing preset technique are reported by name, and a
//! .fx that calls ReShade 6's add-on-only ray tracing API is refused with the symbol named. Needs SPIR-V headers
//! (spirv/unified1; SPIRV_INC overrides). Synthetic fixtures only.

use skyward_repotests::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn write(path: &Path, bytes: impl AsRef<[u8]>) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
fn s(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

fn bundle(base: &Path, presets: bool) -> PathBuf {
    let rs = base.join("reshade-shaders");
    write(&rs.join("Shaders/Fake.fx"), "technique Fake { }");
    write(&rs.join("Shaders/CShade/Common.fxh"), "#pragma once");
    write(&rs.join("Shaders/readme.txt"), "not a shader");
    write(&rs.join("Textures/lut.png"), b"\x89PNG fake");
    if presets {
        write(&base.join("B_Preset.ini"), "Techniques=Fake@Fake.fx\n[Fake.fx]\nA=1\n");
        write(&base.join("A_Preset.ini"), "Techniques=Fake@Fake.fx\n");
        write(&base.join("ReShade.ini"), "[GENERAL]\nEffectSearchPaths=.\\\n"); // no Techniques= on line 1: skipped
    }
    base.to_path_buf()
}

const GRADE: &str = "uniform float Amount < ui_min = 0.0; > = 0.5;
texture Scene : COLOR;
sampler SceneSampler { Texture = Scene; };
void Fullscreen(uint id : SV_VertexID, out float4 position : SV_Position, out float2 uv : TEXCOORD0)
{
    uv = float2((id << 1) & 2, id & 2);
    position = float4(uv * float2(2.0, -2.0) + float2(-1.0, 1.0), 0.0, 1.0);
}
float4 Grade(float4 position : SV_Position, float2 uv : TEXCOORD0) : SV_Target
{
    return float4(tex2D(SceneSampler, uv).rgb * Amount, 1.0);
}
technique Grade { pass { VertexShader = Fullscreen; PixelShader = Grade; } }
";

fn two_pass() -> String {
    let head = GRADE.split_once('\n').unwrap().1.split("float4 Grade").next().unwrap();
    format!(
        "{head}
texture Half {{ Width = BUFFER_WIDTH / 2; Height = BUFFER_HEIGHT / 2; Format = RGBA16F; }};
sampler HalfSampler {{ Texture = Half; }};
float4 Down(float4 position : SV_Position, float2 uv : TEXCOORD0) : SV_Target {{ return tex2D(SceneSampler, uv); }}
float4 Up(float4 position : SV_Position, float2 uv : TEXCOORD0) : SV_Target {{ return tex2D(HalfSampler, uv) * 0.5; }}
technique TwoPass {{
    pass Down {{ VertexShader = Fullscreen; PixelShader = Down; RenderTarget = Half; }}
    pass Up {{ VertexShader = Fullscreen; PixelShader = Up; }}
}}
"
    )
}

/// ReShade 6 added hardware ray tracing as an add-on (C++) API, not an FX function; a preset that calls it must be
/// refused by the compiler instead of being half understood.
fn rt_addon() -> String {
    let head = GRADE.split("float4 Grade").next().unwrap();
    format!(
        "{head}
float4 Trace(float4 position : SV_Position, float2 uv : TEXCOORD0) : SV_Target
{{
    reshade::api::command_list::dispatch_rays(0);
    return tex2D(SceneSampler, uv);
}}
technique HardwareRT {{ pass {{ VertexShader = Fullscreen; PixelShader = Trace; }} }}
"
    )
}

fn spirv_dir() -> String {
    let mut cands: Vec<String> = vec![std::env::var("SPIRV_INC").unwrap_or_default()];
    let cxx_name = std::env::var("CXX")
        .ok()
        .and_then(|v| v.split_whitespace().last().map(str::to_string))
        .unwrap_or_else(|| "clang++".into());
    if let Some(path) = std::env::var_os("PATH").and_then(|p| {
        std::env::split_paths(&p)
            .flat_map(|d| [d.join(&cxx_name), d.join(format!("{cxx_name}.exe"))])
            .find(|c| c.is_file())
    }) {
        if let Ok(real) = real(&path) {
            if let Some(prefix) = real.parent().and_then(|p| p.parent()) {
                cands.push(s(&prefix.join("include/spirv/unified1")));
            }
        }
    }
    cands.extend(
        ["/usr/include/spirv/unified1", "/opt/homebrew/include/spirv/unified1", "/usr/local/include/spirv/unified1"]
            .map(String::from),
    );
    cands
        .into_iter()
        .find(|c| !c.is_empty() && Path::new(c).join("spirv.hpp").is_file())
        .expect("SPIR-V headers (spirv/unified1/spirv.hpp) not found: install spirv-headers or set SPIRV_INC")
}

/// Compile the vendored parser + the runtime's fx_compile/fx_files/fx_preset + the probe, objects in parallel.
fn build_fx(dir: &Scratch) -> PathBuf {
    let exe = dir.path(&format!("fx_compile_probe{}", exe_suffix()));
    let cxx: Vec<String> = std::env::var("CXX")
        .ok()
        .filter(|v| !v.trim().is_empty())
        .map(|v| v.split_whitespace().map(str::to_string).collect())
        .unwrap_or_else(|| vec!["clang++".into()]);
    let mut flags: Vec<String> =
        ["-std=c++17", "-O0", "-Iruntime/nvn/vulkan/reshade", "-Ithird_party/reshade_fx/source"]
            .map(String::from)
            .to_vec();
    flags.push(format!("-I{}", spirv_dir()));
    if cfg!(windows) {
        flags.extend(["-include".into(), "share.h".into()]);
    } // MinGW needs it for the vendored _fsopen use
    let mut srcs: Vec<String> = walk_files(&root().join("third_party/reshade_fx/source"), &[])
        .into_iter()
        .filter(|p| {
            p.extension().is_some_and(|e| e == "cpp")
                && p.parent() == Some(root().join("third_party/reshade_fx/source").as_path())
        })
        .map(|p| rel(&p))
        .collect();
    srcs.sort();
    srcs.extend(["fx_compile.cpp", "fx_files.cpp", "fx_preset.cpp"].map(|n| format!("runtime/nvn/vulkan/reshade/{n}")));
    srcs.push("tools/test_reshade_fx_compile.cpp".into());
    let objs: Vec<PathBuf> = (0..srcs.len()).map(|i| dir.path(&format!("{i}.o"))).collect();
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|sc| {
        for _ in 0..std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if i >= srcs.len() {
                    break;
                }
                let out = Command::new(&cxx[0])
                    .args(&cxx[1..])
                    .args(&flags)
                    .arg("-c")
                    .arg(&srcs[i])
                    .arg("-o")
                    .arg(&objs[i])
                    .current_dir(root())
                    .output()
                    .unwrap();
                assert!(out.status.success(), "{}: {}", srcs[i], String::from_utf8_lossy(&out.stderr));
            });
        }
    });
    let out =
        Command::new(&cxx[0]).args(&cxx[1..]).args(&objs).arg("-o").arg(&exe).current_dir(root()).output().unwrap();
    assert!(out.status.success(), "link: {}", String::from_utf8_lossy(&out.stderr));
    exe
}

fn run_fx(exe: &Path, args: &[&str]) -> (Option<i32>, String, String) {
    let r = run_env(exe, args, &[], &[], 120);
    (r.code, r.stdout, r.stderr)
}

fn check_fx(dir: &Scratch) {
    let exe = build_fx(dir);
    let exe = exe.as_path();
    let sh = dir.path("fxroot");
    write(&sh.join("grade.fx"), GRADE);
    write(&sh.join("two.fx"), two_pass());
    write(&sh.join("bad.fx"), "#include \"missing.fxh\"\n");
    let shs = s(&sh);
    let (code, out, err) = run_fx(exe, &["compile", &shs, "grade.fx"]);
    assert!(code == Some(0) && out.contains("technique Grade 1") && out.contains("pass 0 1 1"), "{out} {err}");
    let (code, out, err) = run_fx(exe, &["compile", &shs, "two.fx"]);
    assert!(
        code == Some(0) && out.contains("technique TwoPass 2") && out.contains("texture Half 960x540"),
        "{out} {err}"
    );
    assert_eq!(out.matches("pass ").count(), 2, "{out}");
    // Shipped shaders (CAS, SMAA, MotionEstimation) use the older tex2Doffset spelling.
    write(&sh.join("off.fx"), GRADE.replace("tex2D(SceneSampler, uv)", "tex2Doffset(SceneSampler, uv, int2(1, 0))"));
    let (code, out, err) = run_fx(exe, &["compile", &shs, "off.fx"]);
    assert!(code == Some(0) && out.contains("technique Grade 1"), "{out} {err}");
    write(&sh.join("rt.fx"), rt_addon());
    let (code, out, err) = run_fx(exe, &["compile", &shs, "rt.fx"]);
    assert!(
        code == Some(1) && err.contains("dispatch_rays") && err.contains("undeclared identifier"),
        "{code:?} {out} {err}"
    );
    let (code, _, err) = run_fx(exe, &["compile", &shs, "bad.fx"]);
    assert!(code == Some(1) && err.contains("missing.fxh"), "{code:?} {err}");
    write(&sh.join("ok.ini"), "Techniques=Grade@grade.fx,TwoPass@two.fx\n");
    let (code, out, err) = run_fx(exe, &["preset", &shs, "ok.ini"]);
    assert!(
        code == Some(0) && out.split_whitespace().collect::<Vec<_>>() == ["ok", "Grade", "ok", "TwoPass"],
        "{out} {err}"
    );
    write(&sh.join("gone.ini"), "Techniques=Grade@grade.fx,Gone@grade.fx\n");
    let (code, out, _) = run_fx(exe, &["preset", &shs, "gone.ini"]);
    assert!(code == Some(1) && out.contains("Missing technique Gone in grade.fx"), "{out}");
    write(&sh.join("noshader.ini"), "Techniques=Grade@nothere.fx\n");
    let (code, out, _) = run_fx(exe, &["preset", &shs, "noshader.ini"]);
    assert!(code == Some(1) && out.contains("Missing shader nothere.fx"), "{out}");
    write(&sh.join("empty.ini"), "[grade.fx]\nAmount=1\n");
    let (code, out, _) = run_fx(exe, &["preset", &shs, "empty.ini"]);
    assert!(code == Some(1) && out.contains("missing Techniques"), "{out}");
    check_defaults(exe);
}

/// The set the app ships: every file has its license, is listed in NOTICES.md, and compiles with the real FX compiler.
fn check_defaults(exe: &Path) {
    let defaults = root().join("third_party/reshade_defaults");
    let notices = fs::read_to_string(defaults.join("NOTICES.md")).unwrap();
    let mut files = walk_files(&defaults.join("shaders"), &[]);
    files.sort();
    assert!(
        !files.is_empty() && files.iter().all(|p| p.extension().is_some_and(|e| e == "fx" || e == "fxh")),
        "{files:?}"
    );
    for p in &files {
        let text = String::from_utf8_lossy(&fs::read(p).unwrap()).into_owned();
        let r = p.strip_prefix(&defaults).unwrap().to_string_lossy().replace('\\', "/");
        assert!(
            notices.contains(&format!("`{r}`")) || r == "shaders/ReShade.fxh" || r == "shaders/ReShadeUI.fxh",
            "{r} is not in NOTICES.md"
        );
        let head: String = text.chars().take(200).collect();
        let own = head.contains("SkywardRecomp's own");
        assert!(
            own || (text.contains("Permission is hereby granted, free of charge") && text.contains("Copyright")),
            "{r}: no MIT text and copyright: not shippable"
        );
    }
    for name in ["ReShade.fxh", "ReShadeUI.fxh"] {
        assert!(notices.contains(&format!("`shaders/{name}`")), "{name}");
    }
    for p in &files {
        if p.extension().is_some_and(|e| e == "fx") {
            let (code, out, err) =
                run_fx(exe, &["compile", &s(&defaults.join("shaders")), &p.file_name().unwrap().to_string_lossy()]);
            assert!(code == Some(0) && out.contains("technique "), "{:?}: {out} {err}", p.file_name());
        }
    }
    let mut presets: Vec<PathBuf> = fs::read_dir(defaults.join("presets"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "ini"))
        .collect();
    presets.sort();
    assert!(!presets.is_empty(), "no preset in the default set");
    let tmp = Scratch::new("reshadedefaults"); // (the probe reads presets from inside its root)
    let roots = tmp.path("shaders");
    copy_tree(&defaults.join("shaders"), &roots);
    for ini in &presets {
        assert!(fs::read_to_string(ini).unwrap().starts_with("Techniques="), "{ini:?}");
        let name = ini.file_name().unwrap().to_string_lossy().into_owned();
        fs::copy(ini, roots.join(&name)).unwrap();
        let (code, out, err) = run_fx(exe, &["preset", &s(&roots), &name]);
        let toks: Vec<&str> = out.split_whitespace().collect();
        assert!(
            code == Some(0) && toks.iter().step_by(2).all(|t| *t == "ok") && !out.trim().is_empty(),
            "{name}: {out} {err}"
        );
    }
    assert!(fs::read_to_string(defaults.join("version.txt")).unwrap().trim().chars().all(|c| c.is_ascii_digit()));
}

#[test]
fn reshade_fx() {
    if !have_cc() || !on_path("clang++") && std::env::var("CXX").is_err() {
        return eprintln!("SKIP no compiler");
    }
    let dir = Scratch::new("reshadefx");
    let work = dir.0.clone();
    check_fx(&dir);
    let exe = compile(
        &dir,
        "fx_probe",
        &[
            "-std=gnu11",
            "-O1",
            "-D_FILE_OFFSET_BITS=64",
            "-Iruntime",
            "tools/test_reshade_fx.c",
            "runtime/reshade_import.c",
        ],
    );
    let exe = exe.as_path();
    let go = |a: &[&str]| {
        let r = run_env(exe, a, &[], &[], 60);
        (r.code, r.stdout.trim().to_string())
    };
    // First scan creates the folders and finds nothing.
    let data = work.join("data");
    fs::create_dir_all(&data).unwrap();
    let (code, out) = go(&["scan", &s(&data)]);
    assert!(code == Some(0) && out == "shaders|0\ntextures|0", "{out}");
    for sub in ["presets", "shaders", "textures"] {
        assert!(data.join("reshade").join(sub).is_dir(), "{sub}");
    }
    // Stage a bundle (also inside a wrapper folder, the way an extracted archive lands), then scan it.
    bundle(&work.join("drop/Henriko"), true);
    let (code, out) = go(&["stage", &s(&data), &s(&work.join("drop"))]);
    assert!(code == Some(0) && out == "OK|2", "{out}");
    assert!(data.join("reshade/shaders/CShade/Common.fxh").is_file());
    assert!(data.join("reshade/textures/lut.png").is_file());
    assert!(!data.join("reshade/shaders/readme.txt").exists());
    assert!(!data.join("reshade/presets/ReShade.ini").exists());
    let (_, out) = go(&["scan", &s(&data)]);
    assert_eq!(out, "preset|A_Preset\npreset|B_Preset\nshaders|2\ntextures|1");
    // The runtime selects presets by the exact name "<stem>.ini", so a "Foo.INI" must not be listed.
    write(&data.join("reshade/presets/C_Upper.INI"), "Techniques=Fake@Fake.fx\n");
    let (_, out) = go(&["scan", &s(&data)]);
    assert!(!out.contains("C_Upper") && out.contains("preset|B_Preset"), "{out}");
    // The ON/OFF choice survives a restart through reshade/enabled.txt; missing or garbled reads as off.
    let (code, out) = go(&["wanted", &s(&data)]);
    assert!(code == Some(0) && out == "wanted|0", "{out}");
    assert_eq!(go(&["remember", &s(&data), "1"]).0, Some(0));
    assert_eq!(fs::read(data.join("reshade/enabled.txt")).unwrap(), b"1");
    assert_eq!(go(&["wanted", &s(&data)]).1, "wanted|1");
    write(&data.join("reshade/enabled.txt"), "garbage");
    assert_eq!(go(&["wanted", &s(&data)]).1, "wanted|0");
    assert_eq!(go(&["remember", &s(&data), "0"]).0, Some(0));
    assert_eq!(go(&["wanted", &s(&data)]).1, "wanted|0");
    // The app's default set: copied once per version, never over a file, a deleted file stays deleted.
    let dset = work.join("defaults");
    write(&dset.join("version.txt"), "1\n");
    write(&dset.join("shaders/A.fx"), "a");
    write(&dset.join("shaders/sub/B.fxh"), "b");
    write(&dset.join("shaders/notes.txt"), "not a shader");
    write(&dset.join("textures/t.png"), b"x");
    write(&dset.join("presets/P.ini"), "Techniques=A@A.fx\n");
    write(&dset.join("NOTICES.md"), "notices");
    let sd = work.join("seeded");
    fs::create_dir_all(&sd).unwrap();
    write(&sd.join("reshade/shaders/A.fx"), "mine"); // the player's own file with the same name
    let (code, out) = go(&["seed", &s(&sd), &s(&dset)]);
    assert!(code == Some(0) && out == "seed|1|4", "{out}"); // B.fxh, t.png, P.ini, NOTICES.md; A.fx untouched
    assert_eq!(fs::read_to_string(sd.join("reshade/shaders/A.fx")).unwrap(), "mine");
    assert_eq!(fs::read_to_string(sd.join("reshade/shaders/sub/B.fxh")).unwrap(), "b");
    assert!(!sd.join("reshade/shaders/notes.txt").exists());
    assert_eq!(fs::read_to_string(sd.join("reshade/defaults.txt")).unwrap(), "1\n");
    fs::remove_file(sd.join("reshade/presets/P.ini")).unwrap(); // the player deletes a preset: same version, it stays deleted
    let (_, out) = go(&["seed", &s(&sd), &s(&dset)]);
    assert!(out == "seed|1|0" && !sd.join("reshade/presets/P.ini").exists(), "{out}");
    write(&dset.join("version.txt"), "2\n"); // a new version of the set brings back only what is missing
    write(&dset.join("shaders/C.fx"), "c");
    let (_, out) = go(&["seed", &s(&sd), &s(&dset)]);
    assert!(out == "seed|1|2" && sd.join("reshade/shaders/C.fx").is_file(), "{out}");
    assert_eq!(fs::read_to_string(sd.join("reshade/shaders/A.fx")).unwrap(), "mine");
    let (_, out) = go(&["seed", &s(&work.join("nowhere")), &s(&work.join("no_set"))]); // no set shipped: nothing, no error
    assert!(out == "seed|1|0" && !work.join("nowhere").exists(), "{out}");
    assert_eq!(go(&["scan", &s(&sd)]).1, "preset|P\nshaders|3\ntextures|1");
    // A bundle with shaders but no presets stages the shaders and is not an error.
    let data2 = work.join("data2");
    fs::create_dir_all(&data2).unwrap();
    bundle(&work.join("drop2"), false);
    let (code, out) = go(&["stage", &s(&data2), &s(&work.join("drop2"))]);
    assert!(code == Some(0) && out == "OK|0", "{out}");
    assert!(data2.join("reshade/shaders/Fake.fx").is_file());
    // A folder with no reshade files at all (a textures-only pack) is fine and copies nothing.
    let data3 = work.join("data3");
    fs::create_dir_all(&data3).unwrap();
    write(&work.join("plain/textures/a.png"), b"x");
    let (code, out) = go(&["stage", &s(&data3), &s(&work.join("plain"))]);
    assert!(code == Some(0) && out == "OK|0", "{out}");
    assert!(!data3.join("reshade").exists());
    // More than 4096 files is refused with a plain reason and nothing is copied.
    let data4 = work.join("data4");
    fs::create_dir_all(&data4).unwrap();
    let big = bundle(&work.join("big"), false);
    for i in 0..4100 {
        write(&big.join(format!("reshade-shaders/Shaders/s{i}.fx")), "x");
    }
    let (code, out) = go(&["stage", &s(&data4), &s(&big)]);
    assert!(code == Some(1) && out.contains("too big"), "{out}");
    assert!(!data4.join("reshade/shaders").exists());
}
