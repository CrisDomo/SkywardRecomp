//! The mod install mapper (runtime/mods/mods_install.h): Eden/yuzu layout, manifest and .files, enable/disable, removal,
//! conflicts, order, texture packs, code mods and refusals. Builds tools/test_mods_install.c with the real mapper;
//! fixtures are synthetic folders with no game data.

use skyward_repotests::*;
use std::fs;
use std::path::{Path, PathBuf};

fn s(x: &Path) -> String {
    x.to_string_lossy().into_owned()
}
fn write(path: &Path, bytes: &[u8]) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}
fn text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}
fn lines(path: &Path) -> Vec<String> {
    text(path).lines().map(str::to_string).collect()
}

macro_rules! r {
    ($exe:expr, $($a:expr),+ $(,)?) => {{
        let args: Vec<String> = vec![$($a.to_string()),+];
        let argv: Vec<&str> = args.iter().map(String::as_str).collect();
        let r = run_env($exe, &argv, &[], &[], 30);
        (r.code, r.stdout.trim().to_string())
    }};
}

fn nso(build: u8, data_off: u32, size: u32, bss: u32) -> Vec<u8> {
    let mut h = vec![0u8; 0x140];
    put(&mut h, 0, b"NSO0");
    le32(&mut h, 0x30, 0);
    le32(&mut h, 0x34, data_off);
    le32(&mut h, 0x38, size);
    le32(&mut h, 0x3c, bss);
    put(&mut h, 0x40, &[build; 0x20]);
    h
}
fn nso_default(build: u8) -> Vec<u8> {
    nso(build, 0x1000, 0x100, 0)
}
fn cat(a: &[u8], b: &[u8]) -> Vec<u8> {
    [a, b].concat()
}
fn total(h: &[u8]) -> u64 {
    let u = |at: usize| u32::from_le_bytes(h[at..at + 4].try_into().unwrap()) as u64;
    (u(0x34) + u(0x38) + u(0x3c) + 0xfff) & !0xfff
}

#[test]
fn mods_install() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let scratch = Scratch::new("modsinstall");
    let work = scratch.0.clone();
    let exe = compile(
        &scratch,
        "mods_probe",
        &[
            "-std=gnu11",
            "-O1",
            "-D_FILE_OFFSET_BITS=64",
            "-Iruntime",
            "tools/test_mods_install.c",
            "runtime/mods/mods_install.c",
            "runtime/mods/linkle_repair.c",
            "runtime/nvn/texpack_packs.c",
            "-lz",
        ],
    );
    let exe = exe.as_path();
    let data = work.join("data");
    fs::create_dir_all(&data).unwrap();
    let load = data.join("load/01002DA013484000");
    let ds = s(&data);
    let ok = |name: &str| (Some(0), name.to_string());

    // A plain romfs mod lands in load/<title id>/<id-title>/romfs, with a manifest and its file list.
    let stage = work.join("stage-romfs");
    write(&stage.join("romfs/Streaming/TitleScreen.bfarc"), b"romfs bytes");
    let (code, out) = r!(exe, "install", ds, s(&stage), "No HUD", 741857, 1892964);
    assert_eq!(code, Some(0), "{out}");
    let name = "741857-no-hud";
    assert_eq!(fs::read(load.join(name).join("romfs/Streaming/TitleScreen.bfarc")).unwrap(), b"romfs bytes");
    assert_eq!(r!(exe, "list", ds).1, format!("{name}|No HUD|741857|1892964|1|on"));
    assert_eq!(r!(exe, "files", ds, name), (Some(0), "Streaming/TitleScreen.bfarc".to_string()));
    // Disable renames the folder (the runtime's mod scanner skips the off_ prefix); re-enable restores it.
    assert_eq!(r!(exe, "skip", name), (Some(0), "load".to_string()));
    assert_eq!(r!(exe, "toggle", ds, name, 0), ok("OK"));
    assert!(!load.join(name).exists() && load.join(format!("off_{name}")).exists());
    assert_eq!(r!(exe, "skip", format!("off_{name}")), (Some(0), "skip".to_string()));
    assert!(r!(exe, "list", ds).1.contains("|off"));
    assert_eq!(r!(exe, "toggle", ds, name, 1), ok("OK"));
    assert!(load.join(name).exists() && !load.join(format!("off_{name}")).exists());
    // Atmosphere and SD-root layouts normalize into the same place.
    for (index, prefix) in ["atmosphere/contents/01002DA013484000", "contents/01002DA013484000"].iter().enumerate() {
        let stage = work.join(format!("stage-atmo-{index}"));
        write(&stage.join(prefix).join("romfs/Actor/Link.bfres"), b"voice");
        assert_eq!(r!(exe, "install", ds, s(&stage), format!("Atlas {index}"), 100 + index, 200 + index).0, Some(0));
        assert!(load.join(format!("{}-atlas-{index}", 100 + index)).join("romfs/Actor/Link.bfres").exists());
    }
    // A plain GameBanana zip wraps the mod in its own folder: <stage>/<Mod>/romfs.
    let stage = work.join("stage-wrapped");
    write(&stage.join("My Mod/romfs/Actor/Link.bfres"), b"wrapped");
    assert_eq!(r!(exe, "install", ds, s(&stage), "Wrapped Mod", 300, 400).0, Some(0));
    assert_eq!(fs::read(load.join("300-wrapped-mod/romfs/Actor/Link.bfres")).unwrap(), b"wrapped");
    // A zip that wraps the mod twice (<Mod>/<Sub>/romfs) still installs.
    let stage = work.join("stage-nested");
    write(&stage.join("Linkle - HW/Linkle/romfs/Layout/Map2D.arc"), b"nested");
    assert_eq!(r!(exe, "install", ds, s(&stage), "Nested Pack", 646616, 1729175).0, Some(0));
    assert_eq!(fs::read(load.join("646616-nested-pack/romfs/Layout/Map2D.arc")).unwrap(), b"nested");
    // A yuzu package (yuzu/load/<title id>/<Mod>/romfs, GameBanana's Hero of Time) installs too.
    let stage = work.join("stage-yuzu");
    write(&stage.join("yuzu/load/01002DA013484000/OOTLink/romfs/Object/NX/ObjectPack.arc"), b"yuzu");
    assert_eq!(r!(exe, "install", ds, s(&stage), "Yuzu Pack", 387107, 823989).0, Some(0));
    assert_eq!(fs::read(load.join("387107-yuzu-pack/romfs/Object/NX/ObjectPack.arc")).unwrap(), b"yuzu");
    // A romfs of empty folders (the mod's real file is a separate download) is refused, not installed as nothing.
    let stage = work.join("stage-empty");
    fs::create_dir_all(stage.join("romfs/Sound")).unwrap();
    let (code, out) = r!(exe, "install", ds, s(&stage), "Empty Voice", 950, 951);
    assert!(code != Some(0) && out.contains("no files"), "{code:?} {out}");
    assert!(!load.join("950-empty-voice").exists());
    // Two mods that place one path conflict; the first in the list wins, and a mod just installed goes first.
    let stage = work.join("stage-clash");
    write(&stage.join("romfs/Actor/Link.bfres"), b"other voice");
    assert_eq!(r!(exe, "install", ds, s(&stage), "Clash", 900, 901).0, Some(0));
    let (code, out) = r!(exe, "conflicts", ds);
    assert_eq!(code, Some(0), "{out}");
    let order = data.join("mods/order.txt");
    assert_eq!(lines(&order)[0], "900-clash");
    assert!(out.contains("Actor/Link.bfres|900-clash|") && out.contains("mod|900-clash|3|0"), "{out}");
    // Moving a mod down flips the conflict winner; turning it off and on again puts it back on top.
    for _ in 0..12 {
        r!(exe, "order", ds, "900-clash", 1);
    }
    assert_eq!(lines(&order).last().unwrap(), "900-clash");
    let (_, out) = r!(exe, "conflicts", ds);
    assert!(out.contains("Actor/Link.bfres|300-wrapped-mod|") && out.contains("mod|900-clash|0|"), "{out}");
    assert!(r!(exe, "toggle", ds, "900-clash", 0).0 == Some(0) && r!(exe, "toggle", ds, "900-clash", 1).0 == Some(0));
    assert_eq!(lines(&order)[0], "900-clash");
    // A texture pack lands in textures/; disabling moves its files aside, removing deletes them and the manifest.
    let hashed = format!("tex2d_{}_1024x1024x1.dds", "a".repeat(32));
    let stage = work.join("stage-tex");
    write(&stage.join("textures").join(&hashed), b"DDSDATA");
    assert_eq!(r!(exe, "install", ds, s(&stage), "4K Pack", 700646, 1234).0, Some(0));
    let texname = "700646-4k-pack";
    assert_eq!(fs::read(data.join("textures").join(&hashed)).unwrap(), b"DDSDATA");
    assert_eq!(r!(exe, "toggle", ds, texname, 0), ok("OK"));
    assert!(!data.join("textures").join(&hashed).exists());
    assert_eq!(fs::read(data.join("mods").join(format!("off_{texname}")).join(&hashed)).unwrap(), b"DDSDATA");
    assert_eq!(r!(exe, "toggle", ds, texname, 1), ok("OK"));
    assert!(data.join("textures").join(&hashed).exists());
    assert_eq!(r!(exe, "remove", ds, texname), ok("OK"));
    assert!(!data.join("textures").join(&hashed).exists());
    assert!(!data.join(format!("mods/manifests/{texname}.txt")).exists());
    // The size line: a pack of real PNGs reports its disk bytes and each PNG's full RGBA8 footprint as VRAM.
    let png_pack = work.join("PNG Pack");
    let png_names: Vec<String> =
        ['c', 'd'].iter().map(|c| format!("tex2d_{}_4x4x1.png", c.to_string().repeat(32))).collect();
    for n in &png_names {
        write(&png_pack.join("textures").join(n), &png_bytes(4, 4));
    }
    assert_eq!(r!(exe, "install", ds, s(&png_pack), "PNG Pack", 5, 6), ok("OK"));
    let png_disk: u64 = png_names.iter().map(|n| fs::metadata(png_pack.join("textures").join(n)).unwrap().len()).sum();
    assert_eq!(r!(exe, "bytes", ds, "5-png-pack"), (Some(0), format!("{png_disk}|{}", 2 * (4 * 4 * 4))));
    // The estimate follows the pack's files into mods/off_<name>/ while it is switched off.
    assert_eq!(r!(exe, "toggle", ds, "5-png-pack", 0), ok("OK"));
    assert_eq!(r!(exe, "bytes", ds, "5-png-pack"), (Some(0), format!("{png_disk}|{}", 2 * (4 * 4 * 4))));
    assert_eq!(r!(exe, "toggle", ds, "5-png-pack", 1), ok("OK"));
    // One texture pack often repeats a hash-named file in two folders; install it once, not twice.
    let stage = work.join("stage-dupe");
    let dup = format!("tex2d_{}_512x512x1.dds", "b".repeat(32));
    write(&stage.join("a").join(&dup), b"DUP");
    write(&stage.join("b").join(&dup), b"DUP");
    assert_eq!(r!(exe, "install", ds, s(&stage), "Dup Pack", 777, 888), ok("OK"));
    assert_eq!(fs::read(data.join("textures").join(&dup)).unwrap(), b"DUP");
    // A DDS is block-compressed: it counts on disk and as 0 VRAM (the estimate says so).
    assert_eq!(r!(exe, "bytes", ds, "777-dup-pack"), (Some(0), "3|0".to_string()));
    // A real 4K pack: 600 Kenji-named files inside the Ryujinx portable bundle, over the old inline 16 KB list.
    let big_names: Vec<String> = (0..600).map(|i| format!("tex2d_{i:032x}_1024x1024x1.png")).collect();
    let portable = work.join("Zelda 4K download");
    let texdir = portable.join("portable/mods/contents/01002da013484000/textures");
    for n in &big_names {
        write(&texdir.join(n), b"PNG!");
    }
    write(&portable.join("Ryujinx.exe"), b"not textures");
    write(&portable.join("presets/Ultra.ini"), b"not textures");
    let big_title = "Zelda Skyward Sword 4K 1.1.0c (Switch) (4K)";
    let big_name = "0-zelda-skyward-sword-4k-1-1-0c-switch-4k";
    let (code, out) = r!(exe, "install", ds, s(&portable), big_title, 0, 0);
    assert_eq!(code, Some(0), "{out}");
    assert!(big_names.iter().all(|n| fs::read(data.join("textures").join(n)).unwrap() == b"PNG!"));
    let side = data.join(format!("mods/manifests/{big_name}.files"));
    assert_eq!(lines(&side).len(), 600);
    let manifest = text(&data.join(format!("mods/manifests/{big_name}.txt")));
    assert!(!manifest.contains("files="), "{manifest}");
    assert_eq!(r!(exe, "stats", ds, big_name), (Some(0), "600|2400".to_string()));
    // Reinstalling the same pack updates in place: 598 files, the two orphans go, the first file is overwritten.
    let update = work.join("Zelda 4K update");
    let updated = &big_names[..598];
    for (i, n) in updated.iter().enumerate() {
        write(
            &update.join("portable/mods/contents/01002da013484000/textures").join(n),
            if i == 0 { b"NEW!!" } else { b"PNG!" },
        );
    }
    let (code, out) = r!(exe, "install", ds, s(&update), big_title, 0, 0, 1);
    assert_eq!(code, Some(0), "{out}");
    assert_eq!(fs::read(data.join("textures").join(&big_names[0])).unwrap(), b"NEW!!");
    assert!(
        !data.join("textures").join(&big_names[598]).exists() && !data.join("textures").join(&big_names[599]).exists()
    );
    assert_eq!(lines(&side).len(), 598);
    assert_eq!(r!(exe, "stats", ds, big_name), (Some(0), "598|2393".to_string())); // 5 bytes + 597 x 4
    assert!(text(&data.join(format!("mods/manifests/{big_name}.txt"))).contains("enabled=1"));
    // Without replace the same install still refuses and touches nothing.
    let (code, out) = r!(exe, "install", ds, s(&update), big_title, 0, 0);
    assert!(code == Some(1) && out.contains("already installed"), "{out}");
    assert_eq!(fs::read(data.join("textures").join(&big_names[0])).unwrap(), b"NEW!!");
    // Disable moves every listed file, not just one; enable moves them all back.
    assert_eq!(r!(exe, "toggle", ds, big_name, 0), ok("OK"));
    let off_dir = data.join("mods").join(format!("off_{big_name}"));
    assert!(!updated.iter().any(|n| data.join("textures").join(n).exists()));
    assert!(updated.iter().all(|n| off_dir.join(n).exists()));
    assert_eq!(r!(exe, "stats", ds, big_name), (Some(0), "598|2393".to_string()));
    // Another pack can't claim a basename this one owns, even while it is switched off.
    let overlap = work.join("stage-overlap");
    write(&overlap.join(&big_names[0]), b"other");
    let (code, out) = r!(exe, "install", ds, s(&overlap), "Overlap Pack", 701, 1, 1);
    assert!(code == Some(1) && out.contains("already installed"), "{out}");
    // Updating while switched off keeps it off: the files land in off_<name>/, not in textures/.
    let (code, out) = r!(exe, "install", ds, s(&update), big_title, 0, 0, 1);
    assert_eq!(code, Some(0), "{out}");
    assert!(!data.join("textures").join(&big_names[0]).exists() && off_dir.join(&big_names[0]).exists());
    assert!(text(&data.join(format!("mods/manifests/{big_name}.txt"))).contains("enabled=0"));
    assert_eq!(r!(exe, "stats", ds, big_name), (Some(0), "598|2393".to_string()));
    assert_eq!(r!(exe, "toggle", ds, big_name, 1), ok("OK"));
    assert!(updated.iter().all(|n| data.join("textures").join(n).exists()));
    assert!(!updated.iter().any(|n| off_dir.join(n).exists()));
    // Remove drops the record and the sidecar but keeps the pack's files (moved to cache/removed), never deleting them.
    assert_eq!(r!(exe, "remove", ds, big_name), ok("OK"));
    assert!(!big_names.iter().any(|n| data.join("textures").join(n).exists()));
    assert!(!off_dir.exists());
    let kept: Vec<PathBuf> = fs::read_dir(data.join("cache/removed"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().unwrap().to_string_lossy().starts_with(&format!("{big_name}-tex-")))
        .collect();
    assert!(kept.len() == 1 && updated.iter().all(|n| kept[0].join(n).exists()), "{kept:?}");
    assert!(!data.join(format!("mods/manifests/{big_name}.txt")).exists() && !side.exists());
    // Old installs kept the list inline in the manifest; two overlapping packs still report their shared basename,
    // and loading migrates each inline list to the .files sidecar.
    let old_a = ["shared-tex.png", "a.png"];
    let old_b = ["shared-tex.png", "b.png"];
    for (old_name, files) in [("0-old-a", old_a), ("0-old-b", old_b)] {
        write(
            &data.join(format!("mods/manifests/{old_name}.txt")),
            format!("name={old_name}\ntitle=Old {old_name}\ntype=2\nenabled=1\nfiles={}\n", files.join(";")).as_bytes(),
        );
    }
    let (code, out) = r!(exe, "conflicts", ds);
    assert_eq!(code, Some(0), "{out}");
    assert!(out.contains("shared-tex.png|0-old-a|0-old-b"), "{out}");
    assert_eq!(lines(&data.join("mods/manifests/0-old-a.files")), old_a);
    assert_eq!(lines(&data.join("mods/manifests/0-old-b.files")), old_b);
    // Unsupported layouts, exefs-only packs and another title id are refused in plain words, leaving nothing behind.
    let stage = work.join("stage-bad");
    write(&stage.join("readme.txt"), b"not a mod");
    let before = r!(exe, "list", ds).1;
    let (code, out) = r!(exe, "install", ds, s(&stage), "Broken", 999, 999);
    assert!(code == Some(1) && out.contains("isn't a romfs mod or a texture pack"), "{out}");
    // A refused layout from a catalog download names where the archive was kept; a local file has no download.
    let (_, out) = r!(exe, "kept", "this mod isn't a romfs mod or a texture pack", 646616, 1892964);
    assert_eq!(
        out,
        "this mod isn't a romfs mod or a texture pack (the download is kept in cache/downloads/mods/646616-1892964)"
    );
    assert_eq!(r!(exe, "kept", "x", 0, 0).1, "x");
    let stage = work.join("stage-exefs");
    write(&stage.join("exefs/main"), b"code"); // (not an NSO: no game code SkywardRecomp can use)
    let (code, out) = r!(exe, "install", ds, s(&stage), "Code Mod", 998, 998);
    assert!(code == Some(1) && out.contains("isn't game code"), "{out}");
    // Code mods (SKY-92): a mod that carries its own main (an NSO of the installed game's build) ...
    let game_main = nso_default(0x11);
    write(&data.join("extracted/exefs/main"), &game_main);
    let cm = data.join("extracted/codemods.txt");
    assert!(!cm.exists());
    let stage = work.join("stage-code");
    write(&stage.join("exefs/main"), &cat(&nso_default(0x11), b"patched"));
    let (code, out) = r!(exe, "install", ds, s(&stage), "Rando Code", 5001, 1);
    assert_eq!(code, Some(0), "{out}");
    let cname = "5001-rando-code";
    assert_eq!(fs::read(load.join(cname).join("exefs/main")).unwrap(), cat(&nso_default(0x11), b"patched"));
    assert!(!load.join(cname).join("romfs").exists()); // (game code only: no romfs folder)
    assert_eq!(r!(exe, "code", ds), (Some(0), format!("{cname}|on|health 0")));
    let l = lines(&cm);
    assert!(l[0] == "LASCODE2" && l[1].starts_with("key ") && l[1].len() == 4 + 32 && l.len() == 3, "{l:?}");
    assert_eq!(l[2], format!("main {}", s(&load.join(cname).join("exefs/main"))));
    let key = l[1].clone();
    // a second code mod can't be on at once: refused at install, and on switching it on
    let stage = work.join("stage-code2");
    write(&stage.join("exefs/main"), &cat(&nso_default(0x11), b"other"));
    write(&stage.join("romfs/Layout/a.arc"), b"with romfs");
    let (code, out) = r!(exe, "install", ds, s(&stage), "Other Code", 5002, 1);
    assert!(code == Some(1) && out.contains("already replaces the game") && out.contains("Rando Code"), "{out}");
    assert_eq!(r!(exe, "toggle", ds, cname, 0), ok("OK")); // off: the game's own main again
    assert!(!cm.exists() && load.join(format!("off_{cname}")).join("exefs/main").exists());
    assert_eq!(r!(exe, "code", ds), (Some(0), format!("{cname}|off|health 0")));
    let (code, out) = r!(exe, "install", ds, s(&stage), "Other Code", 5002, 1); // now it can come in, with its romfs too
    assert_eq!(code, Some(0), "{out}");
    let oname = "5002-other-code";
    assert!(load.join(oname).join("exefs/main").exists() && load.join(oname).join("romfs/Layout/a.arc").exists());
    assert!(cm.exists() && lines(&cm)[1] != key); // (another main: another key, another library id)
    let (code, out) = r!(exe, "toggle", ds, cname, 1);
    assert!(code == Some(1) && out.contains("already replaces the game"), "{out}");
    assert!(load.join(format!("off_{cname}")).exists()); // (and nothing moved)
    assert!(r!(exe, "toggle", ds, oname, 0) == ok("OK") && !cm.exists());
    assert_eq!(r!(exe, "toggle", ds, cname, 1), ok("OK"));
    assert_eq!(lines(&cm)[1], key); // (the same main: the same key, so the same library comes back)
                                    // removing the one that is on puts the game's own main back
    assert_eq!(r!(exe, "remove", ds, cname), ok("OK"));
    assert!(!cm.exists());
    assert_eq!(r!(exe, "remove", ds, oname), ok("OK"));
    // a main of another game build, an extra module and a main-less exefs are refused in plain words
    let stage = work.join("stage-code-other");
    write(&stage.join("exefs/main"), &nso_default(0x22));
    let (code, out) = r!(exe, "install", ds, s(&stage), "Wrong Build", 5003, 1);
    assert!(code == Some(1) && out.contains("another game version"), "{out}");
    // rtld and the game's own subsdk0 / subsdk1 are refused, and so are two modules of its own
    for bad in ["rtld", "subsdk1"] {
        let stage = work.join(format!("stage-code-{bad}"));
        write(&stage.join("exefs/main"), &nso_default(0x11));
        write(&stage.join("exefs").join(bad), &nso_default(0x11));
        let (code, out) = r!(exe, "install", ds, s(&stage), format!("Replaces {bad}"), 5004, 1);
        assert!(code == Some(1) && out.contains(&format!("replaces the game's {bad}")), "{out}");
    }
    let stage = work.join("stage-code-two");
    write(&stage.join("exefs/subsdk8"), &nso_default(0x33));
    write(&stage.join("exefs/subsdk9"), &nso_default(0x33));
    let (code, out) = r!(exe, "install", ds, s(&stage), "Two Modules", 5004, 1);
    assert!(code == Some(1) && out.contains("more than one code module"), "{out}");
    let stage = work.join("stage-code-notnso");
    write(&stage.join("exefs/subsdk8"), b"not an nso");
    let (code, out) = r!(exe, "install", ds, s(&stage), "Not NSO", 5004, 1);
    assert!(code == Some(1) && out.contains("isn't game code"), "{out}");
    // a mod of the sshd-rando shape: a patched main and sdk, and a module of its own. The module goes where the patched
    // main expects it: main + the totals of the game's main, subsdk0 and subsdk1; its build id is its own
    let (g_main, g_s0, g_s1) =
        (nso(0x11, 0x4000, 0x200, 0x1000), nso(0x44, 0x3000, 0x10, 0), nso(0x55, 0x2000, 0x10, 0));
    write(&data.join("extracted/exefs/main"), &g_main);
    write(&data.join("extracted/exefs/subsdk0"), &g_s0);
    write(&data.join("extracted/exefs/subsdk1"), &g_s1);
    write(&data.join("extracted/exefs/sdk"), &nso_default(0x66));
    let stage = work.join("stage-code-rando");
    write(&stage.join("exefs/main"), &cat(&g_main, b"rando"));
    write(&stage.join("exefs/sdk"), &cat(&nso_default(0x66), b"rando sdk"));
    write(&stage.join("exefs/subsdk8"), &cat(&nso_default(0x55), b"additions"));
    write(&stage.join("exefs/main.npdm"), b"META"); // (not needed: ignored)
    write(&stage.join("romfs/Layout/r.arc"), b"rando romfs");
    let (code, out) = r!(exe, "install", ds, s(&stage), "Rando Real", 5007, 1);
    assert_eq!(code, Some(0), "{out}");
    let rname = "5007-rando-real";
    let l = lines(&cm);
    let want = 0x7000000000u64 + total(&g_main) + total(&g_s0) + total(&g_s1);
    assert!(total(&g_main) == 0x6000 && want == 0x700000d000, "{want:#x}");
    assert!(l[0] == "LASCODE2" && l.len() == 5, "{l:?}");
    let m = load.join(rname).join("exefs");
    assert!(l[2] == format!("main {}", s(&m.join("main"))) && l[3] == format!("sdk {}", s(&m.join("sdk"))), "{l:?}");
    assert_eq!(l[4], format!("module subsdk8 {want:x} {}", s(&m.join("subsdk8"))));
    assert!(load.join(rname).join("romfs/Layout/r.arc").exists());
    assert_eq!(r!(exe, "code", ds), (Some(0), format!("{rname}|on|health 0")));
    assert!(r!(exe, "toggle", ds, rname, 0) == ok("OK") && !cm.exists());
    assert!(load.join(format!("off_{rname}")).join("exefs/subsdk8").exists());
    assert!(r!(exe, "toggle", ds, rname, 1) == ok("OK") && cm.exists());
    assert!(r!(exe, "remove", ds, rname) == ok("OK") && !cm.exists());
    write(&data.join("extracted/exefs/main"), &game_main);
    for gone in ["subsdk0", "subsdk1", "sdk"] {
        fs::remove_file(data.join("extracted/exefs").join(gone)).unwrap();
    }
    let stage = work.join("stage-code-nomain");
    write(&stage.join("exefs/main.npdm"), b"META");
    let (code, out) = r!(exe, "install", ds, s(&stage), "No Main", 5005, 1);
    assert!(code == Some(1) && out.contains("no game code"), "{out}");
    assert!(!cm.exists() && r!(exe, "code", ds) == (Some(0), String::new()));
    // without a game set up there is no library to build: nothing is written
    fs::remove_dir_all(data.join("extracted")).unwrap();
    let stage = work.join("stage-code");
    let (code, out) = r!(exe, "install", ds, s(&stage), "Rando Late", 5006, 1); // (a new name: a second removal in the same second would reuse the aside name)
    assert_eq!(code, Some(0), "{out}");
    assert!(!data.join("extracted").exists());
    assert_eq!(r!(exe, "remove", ds, "5006-rando-late"), ok("OK"));
    let stage = work.join("stage-other");
    write(&stage.join("atmosphere/contents/01007EF00011E000/romfs/a.bfarc"), b"not ours");
    let (code, out) = r!(exe, "install", ds, s(&stage), "Other Game", 997, 997);
    assert!(code == Some(1) && out.contains("isn't a romfs mod or a texture pack"), "{out}");
    assert_eq!(r!(exe, "list", ds).1, before);
    let stage = work.join("stage-collision");
    write(&stage.join(&hashed), b"other pack");
    write(&data.join("textures").join(&hashed), b"KEEP");
    let (code, out) = r!(exe, "install", ds, s(&stage), "Collision", 888, 777);
    assert!(code == Some(1) && out.contains("already installed"), "{out}");
    assert_eq!(fs::read(data.join("textures").join(&hashed)).unwrap(), b"KEEP");
    let (code, out) = r!(exe, "install", ds, s(&work.join("stage-romfs")), "No HUD", 741857, 1892964);
    assert!(code == Some(1) && out.contains("already installed"), "{out}");
    // Removing a romfs mod deletes its folder and its manifest.
    assert_eq!(r!(exe, "remove", ds, name), ok("OK"));
    assert!(!load.join(name).exists());
    assert!(
        !data.join(format!("mods/manifests/{name}.txt")).exists()
            && !data.join(format!("mods/manifests/{name}.files")).exists()
    );
    // A folder put in by hand has no install record: it is still listed, its GameBanana id read from its name.
    write(&load.join("676564-female-voice/romfs/Sound/WZSound.brsar"), b"RSAR");
    let listed = r!(exe, "list", ds).1;
    assert!(listed.lines().any(|l| l == "676564-female-voice|676564-female-voice|676564|0|1|on"), "{listed}");
}
