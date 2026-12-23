//! The mods / randomizer / texture-pack C checks that need fixtures built here (a RomFS image, JSON files, PNGs).
//! Game-free.

use skyward_repotests::*;
use std::fs;

fn skip_no_cc() -> bool {
    if have_cc() {
        return false;
    }
    eprintln!("SKIP no C compiler");
    true
}

/// Files a mod adds to the game's RomFS (runtime/services/fs.c mods_add_files, SKY-90).
#[test]
fn romfs_add() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("romfsadd");
    let game: [(&str, &[u8]); 8] = [
        ("Object/NX/Old.arc", b"old"),
        ("Object/NX/Pack.arc.LZ", b"packed"),
        ("Extra/Case.arc", b"case"),
        ("Extra/Lower.arc.LZ", b"packed too"),
        ("Stage/Voice.brsar", b"voices"),
        ("Stage/a.arc", b"stage a"),
        ("Object/NX/Keep.arc", b"keep"),
        ("r.bin", b"root"),
    ];
    fs::write(dir.path("romfs.bin"), build_romfs_image(&game)).unwrap();
    let modd = dir.path("mod");
    let mod_files: [(&str, &[u8]); 12] = [
        ("Object/NX/Old.arc", b"OLD REPLACED"),
        ("Object/NX/New1.arc.LZ", b"new one"),
        ("Object/NX/New2.arc.LZ", b"new two, longer"),
        ("Object/NX/New3.arc.LZ", b"3"),
        ("Object/NX/New4.arc.LZ", b"four"),
        ("Stage/b.arc", b"stage b"),
        ("extra.bin", b"in the root"),
        ("Newdir/x.bin", b"no folder for it"),
        ("Object/NX/Pack.arc", b"unpacked"),
        ("Stage/Voice", b"renamed"),
        ("extra/case.ARC", b"other case"),
        ("extra/lower.arc", b"lower case"),
    ];
    for (rel, data) in mod_files {
        let p = modd.join(rel);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, data).unwrap();
    }
    let exe = compile(
        &dir,
        "romfs-add-test",
        // (game_find.c: fs.c's base_open gates on game_is_romfs_dir; plain C, no runtime dependencies)
        &[
            "-std=gnu11",
            "-I.",
            "-Iruntime",
            "-x",
            "c",
            "tools/test_romfs_add.c",
            "runtime/game_find.c",
            "runtime/mods/linkle_repair.c",
            "-x",
            "none",
            "-lpthread",
            "-lm",
        ],
    );
    let r = run(&exe, &[&dir.path("romfs.bin").to_string_lossy(), &modd.to_string_lossy()]);
    expect_ok("romfs_add", &r, &["romfs add: ok"]);
}

/// Two mods that change one file: the game finds the one first in the load order (the other's copy used to be added in
/// front of it, which turned the order around).
#[test]
fn romfs_shared_file() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("romfsshared");
    let game: [(&str, &[u8]); 4] =
        [("Stage/a.arc", b"stage a"), ("r.bin", b"root"), ("Stage/p.arc.LZ", b"packed"), ("Stage/q.arc.LZ", b"packed")];
    fs::write(dir.path("romfs.bin"), build_romfs_image(&game)).unwrap();
    for (name, extra) in [("first", "f.arc"), ("second", "s.arc")] {
        let stage = dir.path(name).join("Stage");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("a.arc"), name).unwrap();
        fs::write(stage.join(extra), name).unwrap();
        fs::write(stage.join("both.arc"), name).unwrap();
        // one ships the archive packed, the other unpacked: the order decides here too
        fs::write(stage.join(if name == "first" { "p.arc.LZ" } else { "p.arc" }), name).unwrap();
        fs::write(stage.join(if name == "first" { "q.arc" } else { "q.arc.LZ" }), name).unwrap();
    }
    let src = ["tools/test_romfs_add.c", "runtime/game_find.c", "runtime/mods/linkle_repair.c"];
    let exe = compile(
        &dir,
        "romfs-shared",
        &[&["-std=gnu11", "-DSHARED", "-I.", "-Iruntime"][..], &src, &["-lpthread", "-lm"]].concat(),
    );
    let args = [dir.path("romfs.bin"), dir.path("first"), dir.path("second")];
    let args: Vec<_> = args.iter().map(|p| p.to_string_lossy()).collect();
    let r = run(&exe, &[&args[0], &args[1], &args[2]]);
    expect_ok("romfs_shared_file", &r, &["romfs shared: ok"]);
}

/// The randomizer generator runner (runtime/mods/rando_run.c, SKY-95) against a fake generator program. POSIX only.
#[cfg(unix)]
#[test]
fn rando_run() {
    use std::os::unix::fs::PermissionsExt;
    if skip_no_cc() {
        return;
    }
    const FAKE: &str = r#"#!/bin/sh
# a stand-in for the generator: reads config.yaml and sshd_extract from its working folder, like the real one
echo "Verifying game extract"
[ -f config.yaml ] || { echo "Error: no config.yaml"; exit 2; }
[ -f sshd_extract/exefs/main ] && [ -f sshd_extract/romfs/Layout/a.arc ] || { echo "Error: the extract is wrong"; exit 3; }
[ -f FAIL ] && { echo "Error: the extract is wrong"; exit 3; }
[ -f UNLUCKY ] && { echo "logic.fill.FillError: no place left"; exit 1; }
[ -f SLOW ] && sleep 30
echo "Patching 100-Event.msbf"
echo "Applying asm patches"
mkdir -p sshdr_output/exefs sshdr_output/romfs/Layout logs
echo main > sshdr_output/exefs/main
echo arc > sshdr_output/romfs/Layout/a.arc
echo spoiler > "logs/Seed Spoiler Log.txt"
echo "Patching completed"
echo "Randomization complete!"
"#;
    let dir = Scratch::new("randorun");
    let data = dir.path("data");
    fs::create_dir_all(data.join("extracted/exefs")).unwrap();
    fs::write(data.join("extracted/exefs/main"), b"MAIN".repeat(100)).unwrap();
    fs::write(data.join("extracted/exefs/main.npdm"), b"npdm").unwrap();
    fs::create_dir_all(data.join("extracted/romfs/Layout")).unwrap();
    fs::write(data.join("extracted/romfs/Layout/a.arc"), b"arc".repeat(50)).unwrap();
    fs::create_dir_all(data.join("extracted/romfs/Sound")).unwrap();
    fs::write(data.join("extracted/romfs/Sound/s.bin"), b"music").unwrap();
    let app = data.join("randomizer/app");
    fs::create_dir_all(&app).unwrap();
    let gen = app.join("Skyward Sword HD Randomizer 2_2");
    fs::write(&gen, FAKE).unwrap();
    fs::set_permissions(&gen, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(app.join("README.txt"), "not the program").unwrap();
    // a second setup: only the image of an earlier version
    let data2 = dir.path("data2");
    fs::create_dir_all(data2.join("extracted/exefs")).unwrap();
    fs::write(data2.join("extracted/exefs/main"), b"MAIN".repeat(100)).unwrap();
    fs::write(
        data2.join("extracted/romfs.bin"),
        build_romfs_image(&[
            ("Layout/a.arc", b"arc"),
            ("Object/NX/b.arc", b"b-bytes"),
            ("Sound/s.bin", b"music"),
            ("r.bin", b"root"),
        ]),
    )
    .unwrap();
    let app2 = data2.join("randomizer/app");
    fs::create_dir_all(&app2).unwrap();
    fs::copy(&gen, app2.join(gen.file_name().unwrap())).unwrap();
    let exe = compile(
        &dir,
        "rando-run-test",
        &[
            "-std=gnu11",
            "-D_GNU_SOURCE",
            "-I.",
            "-Iruntime",
            "tools/test_rando_run.c",
            "runtime/mods/rando_run.c",
            "runtime/romfs_build.c",
            "runtime/mods/mods_json.c",
            "-lpthread",
        ],
    );
    let r = run(&exe, &[&data.to_string_lossy(), &data2.to_string_lossy()]);
    expect_ok("rando_run", &r, &["rando run: ok"]);
}

/// A restart inside the process reads the mods again (runtime/services/fs.c): switched on, switched off, reordered.
#[test]
fn mods_reboot() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modsreboot");
    let game: [(&str, &[u8]); 2] = [("Stage/a.arc", b"stage a"), ("r.bin", b"root")];
    fs::write(dir.path("romfs.bin"), build_romfs_image(&game)).unwrap();
    let data = dir.path("data");
    fs::create_dir_all(data.join("mods")).unwrap();
    for name in ["one", "off_two"] {
        let stage = data.join("load/01002DA013484000").join(name).join("romfs/Stage");
        fs::create_dir_all(&stage).unwrap();
        fs::write(stage.join("a.arc"), name).unwrap();
    }
    let src = ["tools/test_mods_reboot.c", "runtime/game_find.c", "runtime/mods/linkle_repair.c"];
    let exe =
        compile(&dir, "mods-reboot", &[&["-std=gnu11", "-I.", "-Iruntime"][..], &src, &["-lpthread", "-lm"]].concat());
    let r = run(&exe, &[&dir.path("romfs.bin").to_string_lossy(), &data.to_string_lossy()]);
    expect_ok("mods_reboot", &r, &["mods reboot: ok"]);
}

/// The install queue (runtime/mods/mods_manager.c): two at once, pause / resume / cancel / retry, with stand-ins for the
/// network and the installer. POSIX only (the stand-ins use rm and usleep).
#[cfg(unix)]
#[test]
fn mods_manager() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modsmanager");
    let data = dir.path("data");
    fs::create_dir_all(&data).unwrap();
    let src = ["tools/test_mods_manager.c", "runtime/mods/mods_manager.c"];
    let exe = compile(
        &dir,
        "mods_manager",
        &[&["-std=gnu11", "-D_GNU_SOURCE", "-O1", "-Iruntime"][..], &src, &["-lpthread"]].concat(),
    );
    expect_ok("mods_manager", &run(&exe, &[&data.to_string_lossy()]), &["mods manager: ok"]);
}

/// The developer's Verified list (runtime/mods/mods_verified.c): shipped, kept and online copies, exact files only.
#[test]
fn mods_verified() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modsverified");
    let data = dir.path("data");
    fs::create_dir_all(data.join("cache/mods")).unwrap();
    let src = ["tools/test_mods_verified.c", "runtime/mods/mods_verified.c", "runtime/mods/mods_json.c"];
    let exe =
        compile(&dir, "mods_verified", &[&["-std=gnu11", "-D_GNU_SOURCE", "-O1", "-Iruntime"][..], &src].concat());
    expect_ok("mods_verified", &run(&exe, &[&data.to_string_lossy()]), &["mods verified: ok"]);
}

/// A mod's page from the site's JSON (runtime/mods/mods_catalog.c).
#[test]
fn mods_catalog() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modscatalog");
    let src = ["tools/test_mods_catalog.c", "runtime/mods/mods_catalog.c", "runtime/mods/mods_json.c"];
    let exe = compile(&dir, "mods_catalog", &[&["-std=gnu11", "-D_GNU_SOURCE", "-O1", "-Iruntime"][..], &src].concat());
    expect_ok("mods_catalog", &run(&exe, &[]), &["mods catalog: ok"]);
}

/// The Rust downloader (builder/crates/runtime/src/http.rs, Makefile RUST_RT) behind mods_http.h: the same probe as the
/// C one (native_tests.rs mods_http). What it does on a bad line is tested in the crate itself (http_tests.rs).
#[cfg(target_os = "linux")]
#[test]
fn mods_http_rust_probe() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modshttp-rs");
    let lib = runtime_lib(&dir);
    let exe = compile(
        &dir,
        "mods_http_rust",
        &[
            "-std=gnu11",
            "-O1",
            "-Iruntime",
            "tools/test_mods_http.c",
            &lib,
            "-lpthread",
            "-ldl",
            "-lm",
            "-lrt",
            "-lutil",
        ],
    );
    let r = run(&exe, &[]);
    assert!(r.ok(), "{}{}", r.stderr.trim(), r.stdout.trim());
}

/// The crash journal and its helper process (runtime/crash_detect.c, builder/crates/runtime/src/crash_watch*.rs) in a
/// small program that crashes, is killed, or ends: who says what, and what the next start is told.
#[cfg(target_os = "linux")]
#[test]
fn crash_helper_process() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("crashhelper");
    let lib = runtime_lib(&dir);
    let src = ["-std=gnu11", "-O1", "-Wall", "-Iruntime", "tools/test_crash_detect.c", "runtime/crash_detect.c", &lib];
    let exe = compile(&dir, "crash_detect", &[&src[..], &["-lpthread", "-ldl", "-lm", "-lrt", "-lutil"]].concat());
    let r = run(&exe, &[&dir.path("data").to_string_lossy()]);
    expect_ok("crash_helper_process", &r, &["crash detect: ok"]);
}

/// builder/crates/runtime as a static library, built in a target dir of its own (no lock shared with the running test).
#[cfg(target_os = "linux")]
fn runtime_lib(dir: &Scratch) -> String {
    let target = dir.path("target");
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let built = std::process::Command::new(cargo)
        .args(["build", "-q", "--locked", "-p", "skyward-runtime", "--manifest-path"])
        .arg(root().join("builder/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .expect("run cargo");
    assert!(built.success(), "cargo build -p skyward-runtime");
    target.join("debug/libskyward_runtime.a").to_string_lossy().into_owned()
}

/// The Rust JSON reader (builder/crates/runtime, linked into the app in place of runtime/mods/mods_json.c,
/// Makefile RUST_RT) against the C one: tools/test_mods_json.c linked to each dumps byte-identical items (read from the
/// struct), get/has answers and errors for the repo's JSON files, the edge cases the port keeps (NUL cuts, surrogates,
/// the depth, length, item and path limits) and 400 seeded random documents.
#[cfg(target_os = "linux")]
#[test]
fn mods_json_rust_matches_c() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modsjson-rs");
    let lib = runtime_lib(&dir);
    let probe = ["-std=gnu11", "-O1", "-Iruntime", "tools/test_mods_json.c"];
    let c = compile(&dir, "mj_c", &[&probe[..], &["runtime/mods/mods_json.c"]].concat());
    let rust =
        compile(&dir, "mj_rust", &[&probe[..], &[lib.as_str(), "-lpthread", "-ldl", "-lm", "-lrt", "-lutil"]].concat());

    let mut docs: Vec<Vec<u8>> = Vec::new();
    for f in [
        "recomplauncher.json",
        "tools/data/expected-v1.0.0.json",
        "tools/data/expected-v1.0.1.json",
        "ss-reference/expected-1.0.1.json",
    ] {
        if let Ok(b) = fs::read(root().join(f)) {
            docs.push(b);
        }
    }
    for d in [
        "",
        " ",
        "{}",
        "[]",
        "0",
        "-0",
        "1e5",
        "-1.5E-3",
        "+1",
        "1.2.3",
        "true",
        "nullx",
        "truefalse",
        "{\"a\":1,}",
        "[1,]",
        "{\"a\" 1}",
        "{1:2}",
        "[1]x",
        "{\"\":1}",
        "{\"a\":1,\"a\":2}",
        "\"\\u0041\\u00e9\\u4e2d\"",
        "\"\\ud83d\\ude00\"",
        "\"\\ud83d\"",
        "\"\\ud83dx\"",
        "\"\\ud83d\\u0041\"",
        "\"\\ud83d\\uZZZZ\"",
        "\"\\ude00\"",
        "\"\\u00\"",
        "\"a\\u0000b\"",
        "{\"k\\u0000ey\":1}",
        "\"\\n\\r\\t\\b\\f\\/\\\\\\\"\\q\"",
        "\"a\nb\"",
        "\"\x01\"",
        "\"unterminated",
        "\"\\",
        "-",
        "12abc",
        "1\x002",
        "[1\x00]",
        "\x00",
        "[0x10]",
        "[1e999]",
    ] {
        docs.push(d.as_bytes().to_vec());
    }
    docs.push(b"\"\x7f\xff\xfe\"".to_vec());
    for n in [15usize, 16, 17] {
        docs.push(format!("{}{}", "[".repeat(n), "]".repeat(n)).into_bytes());
        docs.push(format!("{}1{}", "{\"a\":".repeat(n), "}".repeat(n)).into_bytes());
    }
    for n in [2044usize, 2045, 2046, 2047, 2048] {
        docs.push(format!("\"{}\"", "v".repeat(n)).into_bytes());
        docs.push(format!("{{\"{}\":1}}", "k".repeat(n)).into_bytes());
        docs.push(format!("\"{}\"", "\\u00e9".repeat(n / 2)).into_bytes());
        docs.push(format!("\"{}\\u4e2d\"", "a".repeat(n - 2)).into_bytes());
    }
    for n in [250usize, 254, 255, 256, 300] {
        docs.push(format!("{{\"{}\":1}}", "p".repeat(n)).into_bytes());
        docs.push(format!("{{\"{}\":1}}", "\u{e9}".repeat(n / 2)).into_bytes());
        docs.push(format!("{{\"{}\":[[[[[[[[[[1]]]]]]]]]]}}", "a".repeat(n - 6)).into_bytes());
    }
    for n in [126usize, 127, 128] {
        docs.push(format!("[{}]", "1".repeat(n)).into_bytes());
    }
    for n in [19999usize, 20000, 20001] {
        docs.push(format!("[{}]", vec!["1"; n].join(",")).into_bytes());
    }
    // seeded random documents mixing valid and broken structure, escapes, NULs and long keys and values
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = move |n: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % n
    };
    const ATOMS: [&str; 12] =
        ["0", "-1", "1.5e3", "1\x00", "-", "12abc", "true", "false", "null", "nul", "\"\"", "\"x\""];
    const ESC: [&str; 14] = [
        "\\n",
        "\\\"",
        "\\\\",
        "\\q",
        "\\u0041",
        "\\u00e9",
        "\\ud83d\\ude00",
        "\\ud83d",
        "\\ud83d\\u0041",
        "\\u0000",
        "\\u12",
        "\\",
        "\u{e9}",
        "\x01",
    ];
    fn string(next: &mut dyn FnMut(u64) -> u64, max: u64) -> String {
        let mut s = String::from("\"");
        for _ in 0..[0, 1, 3, 8, max][next(5) as usize] {
            s.push_str(if next(3) == 0 { ESC[next(ESC.len() as u64) as usize] } else { "ab" });
        }
        s + "\""
    }
    fn value(next: &mut dyn FnMut(u64) -> u64, depth: u32) -> String {
        let k = next(10);
        let limit = 6 + next(12) as u32;
        if depth > limit || k < 3 {
            if next(2) == 0 {
                return ATOMS[next(ATOMS.len() as u64) as usize].to_string();
            }
            let max = [4, 40, 1100][next(3) as usize];
            return string(next, max);
        }
        let n = next(5);
        let mut items = Vec::new();
        if k < 6 {
            for _ in 0..n {
                items.push(value(next, depth + 1));
            }
            let sep = [",", " , "][next(2) as usize];
            let end = ["]", "]", ",]", ""][next(4) as usize];
            return format!("[{}{end}", items.join(sep));
        }
        for _ in 0..n {
            let max = [3, 60, 300][next(3) as usize];
            let key = string(next, max);
            let colon = [":", " : ", ""][next(3) as usize];
            let v = value(next, depth + 1);
            items.push(format!("{key}{colon}{v}"));
        }
        let end = ["}", "}", ",}", ""][next(4) as usize];
        format!("{{{}{end}", items.join(","))
    }
    for _ in 0..400 {
        let tail = ["", " ", "x", "\x00"][next(4) as usize];
        docs.push(format!("{}{tail}", value(&mut next, 0)).into_bytes());
    }

    let dump = |exe: &std::path::Path, file: &std::path::Path| {
        let o = std::process::Command::new(exe).arg("--dump").arg(file).output().expect("run probe");
        (o.status.code(), o.stdout)
    };
    let mut items = 0usize;
    for (i, d) in docs.iter().enumerate() {
        let f = dir.path(&format!("doc{i}.json"));
        fs::write(&f, d).unwrap();
        let (cc, cout) = dump(&c, &f);
        let (rc, rout) = dump(&rust, &f);
        assert_eq!(cc, Some(0), "C probe on doc {i}");
        assert!(
            rc == cc && rout == cout,
            "doc {i} differs: {:?}\nC:    {:?}\nRust: {:?}",
            String::from_utf8_lossy(&d[..d.len().min(200)]),
            String::from_utf8_lossy(&cout[..cout.len().min(300)]),
            String::from_utf8_lossy(&rout[..rout.len().min(300)])
        );
        items += cout.iter().filter(|&&b| b == 0).count();
    }
    println!("mods_json Rust == C: {} documents, {items} dumped strings", docs.len());
}

/// JSON reader (runtime/mods/mods_json.h): flattened paths for the GameBanana response shape, plain parse errors.
#[test]
fn mods_json() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("modsjson");
    let exe = compile(
        &dir,
        "mods_json_probe",
        &["-std=gnu11", "-O1", "-Iruntime", "tools/test_mods_json.c", "runtime/mods/mods_json.c"],
    );
    let w = |name: &str, text: &str| {
        let p = dir.path(name);
        fs::write(&p, text).unwrap();
        p.to_string_lossy().into_owned()
    };
    let fixture = w("list.json", r#"[["Mod",741857],["Mod",731272]]"#);
    let detail = w(
        "mod.json",
        r#"{"name":"Caf\u00e9 \u00fcber","Files().aFiles()":{"823988":{"_idRow":"823988","_sFile":"atmosphere_b1e0d.zip","_sDownloadUrl":"https:\/\/gamebanana.com\/dl\/823988","_tsDateAdded":1656821584}}}"#,
    );
    let v11 = w(
        "v11.json",
        r#"{"_aMetadata":{"_nRecordCount":34},"_aRecords":[{"_idRow":700302,"_sName":"Skyward Sword HD Texture pack"}]}"#,
    );
    let get = |path: &str, key: &str| {
        let r = run_env(&exe, &[path, key], &[], &[], 20);
        assert!(r.ok(), "{}", r.stdout);
        r.stdout.trim().to_string()
    };
    assert_eq!(get(&fixture, "[1][1]"), "731272");
    assert_eq!(get(&fixture, "[0][0]"), "Mod");
    assert_eq!(get(&detail, "name"), "Café über");
    assert_eq!(get(&detail, "Files().aFiles()/823988/_sFile"), "atmosphere_b1e0d.zip");
    assert_eq!(get(&detail, "Files().aFiles()/823988/_sDownloadUrl"), "https://gamebanana.com/dl/823988");
    assert_eq!(get(&detail, "missing"), "MISSING");
    assert_eq!(get(&v11, "_aRecords[0]/_idRow"), "700302");
    assert_eq!(get(&v11, "_aRecords[0]/_sName"), "Skyward Sword HD Texture pack");
    let broken = w("bad.json", r#"{"name":"#);
    let r = run_env(&exe, &[&broken, "name"], &[], &[], 20);
    assert!(r.code == Some(1) && r.stdout.starts_with("ERR "), "{}", r.stdout);
}

/// Pack-size plan (runtime/nvn/texpack_packs.h) and PNG dimensions, with no game files and no image library.
#[test]
fn texpack_packs() {
    if skip_no_cc() {
        return;
    }
    let dir = Scratch::new("texpack");
    let exe = compile(
        &dir,
        "texpack_probe",
        &[
            "-std=c11",
            "-O1",
            "-Wall",
            "-I.",
            "-Iruntime",
            "-Iruntime/nvn",
            "tools/test_texpack_packs.c",
            "runtime/nvn/texpack_packs.c",
            "-lz",
        ],
    );
    let go = |args: &[&str]| {
        let r = run_env(&exe, args, &[], &[], 30);
        (r.code, r.stdout.trim().to_string())
    };
    let expect = |want: (i32, &str), args: &[&str]| {
        let got = go(args);
        assert_eq!(got, (Some(want.0), want.1.to_string()), "{args:?}");
    };
    // An upscaled pack uploads at its own level-0 size and keeps its own chain: 512 has 10 levels.
    expect((0, "plan|512|512|10"), &["plan", "128", "128", "8", "512", "512", "10", "0"]);
    // The cap clamps the pack and the mips are recomputed for the capped size: 2048 has 12 levels.
    expect((0, "plan|2048|2048|12"), &["plan", "128", "128", "8", "4096", "4096", "13", "2048"]);
    // A pack built from per-mip files keeps the chain it provides, even when the size would allow more.
    expect((0, "plan|1024|1024|5"), &["plan", "128", "128", "8", "1024", "1024", "5", "0"]);
    // A DDS needs an exact 1/2/4/8 multiple of the guest: 4 is accepted, 3 is refused.
    expect((0, "plan|512|512|10"), &["plan", "128", "128", "8", "512", "512", "10", "0"]);
    expect((1, "refuse"), &["plan", "128", "128", "8", "384", "384", "9", "0"]);
    // The cap never upscales a pack smaller than the guest texture: upload stays guest-sized.
    let (code, out) = go(&["plan", "512", "512", "10", "128", "128", "8", "2048"]);
    assert!(code == Some(0) && out.split('|').take(3).collect::<Vec<_>>() == ["plan", "512", "512"], "{out}");
    // PNG dimensions come from the IHDR; a file that is not a PNG is refused.
    let write_png = |name: &str, w: u32, h: u32| {
        let p = dir.path(name);
        fs::write(&p, png_bytes(w, h)).unwrap();
        p.to_string_lossy().into_owned()
    };
    let (one, four) = (write_png("one.png", 1, 1), write_png("four.png", 4, 4));
    let bad = dir.path("bad.png");
    fs::write(&bad, b"not a png at all").unwrap();
    expect((0, "png|1|1"), &["pngdims", &one]);
    expect((0, "png|4|4"), &["pngdims", &four]);
    expect((1, "refuse"), &["pngdims", &bad.to_string_lossy()]);
}
