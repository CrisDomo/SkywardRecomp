//! The game-address tables of every game version (runtime/game_addresses/*.h) and the native code that selects them by
//! build ID, without any game files. Optional real-file check: SKYWARD_GAME_V1_0_0=<folder> (and V1_0_1) with the
//! extracted game files (exefs/ + romfs/): every RomFS file must be one of that version's (romfs_files.h).

use regex::Regex;
use skyward_repotests::*;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const SS_NAMES: [&str; 96] = [
    "FRAME_CTRL_INTERVAL_SITE",
    "FRAME_TIMESTEP",
    "G3D_CULL_ASPECT_SITE",
    "ACTOR_CULL_ASPECT_SITE",
    "SS_INVINCIBLE_SITE",
    "SS_LIGHT_ENV_CUR_SPF",
    "SS_MOVE_SPEED_SITE",
    "SS_RUN_SPEED_SITE",
    "SS_BEETLE_TIME_SITE",
    "SS_HIT_RANGE_SITE",
    "SS_GAME_SPEED_SITE",
    "SS_RAM_HEARTS_CUR",
    "SS_RAM_HEARTS_MAX",
    "SS_RAM_RUPEES",
    "SS_RAM_TYCOON_WALLET",
    "SS_RAM_STAMINA",
    "SS_RAM_SHIELD_SLOT",
    "SS_RAM_MOONJUMP_Y",
    "SS_RAM_SKYWARD_A",
    "SS_RAM_SKYWARD_B",
    "SS_RAM_SKYWARD_C",
    "SS_BIRD_PTR",
    "SS_BIRD_VTABLE",
    "SS_RAM_PLAYER",
    "SS_PLAYER_VTABLE",
    "SOUND_LIST_WALK_1",
    "SOUND_LIST_WALK_2",
    "SOUND_LIST_WALK_3",
    "SOUND_LIST_WALK_4",
    "SOUND_LIST_WALK_5",
    "NPC_SOUND_INFO_APPEND_SITE",
    "GAME_SCENE_PTR",
    "SOUND_PLAYER_VOLUME_APPLY_SITE",
    "SOUND_PLAYER_VOLUME_LOAD_SITE",
    "BATTLE_BGM_LEVEL_SITE",
    "GAME_STAGE_NAME",
    "SS_TRIGGER_ENTRANCE",
    "SS_GAME_SCENE_THIS",
    "MOUSELOOK_POLAR_SITE",
    "SOUND_SOURCE_GONE_SITE",
    "RACE_CLOCK_HUD_SITE",
    // Arabic text writer hooks and runtime data
    "AR_READER",
    "AR_TAG",
    "AR_GLYPH",
    "AR_PRINT_IMPL",
    "AR_CHAR_PRINT",
    "AR_SUBMIT",
    "AR_QUAD_COUNT",
    "AR_BUTTON_MANAGER",
    "AR_MODE",
    "AR_SCALE",
    "AR_VECTOR",
    "AR_ALIGN1",
    "AR_ALIGN2",
    "AR_ALIGN3",
    "AR_ALIGN4",
    "AR_ALIGN5",
    "AR_ALIGN6",
    "AR_ALIGN7",
    "AR_ALIGN8",
    "AR_ALIGN9",
    "AR_ALIGN10",
    "AR_ALIGN11",
    "AR_ALIGN12",
    "AR_ALIGN13",
    "AR_ALIGN14",
    "AR_ALIGN15",
    "AR_ALIGN16",
    "AR_ALIGN17",
    "AR_ALIGN18",
    "AR_ALIGN19",
    "AR_ALIGN20",
    "AR_ALIGN21",
    "AR_ALIGN22",
    "AR_ALIGN23",
    "AR_ALIGN24",
    "AR_ALIGN25",
    "AR_ALIGN26",
    "AR_ALIGN27",
    "AR_PRINT1",
    "AR_PRINT2",
    "AR_PRINT3",
    "AR_PRINT4",
    "AR_PRINT5",
    "AR_PRINT6",
    "AR_PRINT7",
    "AR_PRINT8",
    "AR_PRINT9",
    "AR_FLUSH1",
    "AR_FLUSH2",
    "AR_FLUSH3",
    "AR_FLUSH4",
    "AR_FLUSH5",
    "AR_FLUSH6",
    "AR_FLUSH7",
    "AR_FLUSH8",
];

/// `GA_ADDR(NAME, 0x..)` lines of a table header, in order. Err on a malformed or duplicate definition or an empty table.
fn load_table(path: &Path) -> Result<Vec<(String, u64)>, String> {
    let re = Regex::new(r"^GA_ADDR\(([A-Z][A-Z0-9_]*),\s+(0x[0-9a-f]+)\)$").unwrap();
    let mut out: Vec<(String, u64)> = Vec::new();
    for line in String::from_utf8_lossy(&fs::read(path).map_err(|e| e.to_string())?).lines() {
        if !line.starts_with("GA_ADDR") {
            continue;
        }
        let m = re
            .captures(line)
            .filter(|m| !out.iter().any(|(n, _)| n == &m[1]))
            .ok_or_else(|| format!("Invalid or duplicate game-address definition: {line}"))?;
        out.push((m[1].to_string(), u64::from_str_radix(&m[2][2..], 16).unwrap()));
    }
    if out.is_empty() {
        return Err("Empty game-address table".into());
    }
    Ok(out)
}

/// `GA_VERSION(key, "label", "BUILDID")` lines: (key, label, build id as 40 upper-case hex digits), in file order.
fn load_versions(path: &Path) -> Result<Vec<(String, String, String)>, String> {
    let re = Regex::new(r#"^GA_VERSION\((v\d+_\d+_\d+),\s+"([^"]+)",\s+"([0-9A-F]{40})"\)$"#).unwrap();
    let mut out: Vec<(String, String, String)> = Vec::new();
    for line in String::from_utf8_lossy(&fs::read(path).map_err(|e| e.to_string())?).lines() {
        if !line.starts_with("GA_VERSION") {
            continue;
        }
        let m = re
            .captures(line)
            .filter(|m| !out.iter().any(|(k, _, _)| k == &m[1]))
            .ok_or_else(|| format!("Invalid or duplicate game version: {line}"))?;
        out.push((m[1].to_string(), m[2].to_string(), m[3].to_string()));
    }
    if out.is_empty() {
        return Err("No game versions".into());
    }
    Ok(out)
}

fn names(t: &[(String, u64)]) -> Vec<&str> {
    t.iter().map(|(n, _)| n.as_str()).collect()
}

/// The loaders themselves refuse malformed headers (a check that never fails is no check).
#[test]
fn table_loaders_refuse_malformed_headers() {
    let dir = Scratch::new("gatables");
    let bad = dir.path("bad.h");
    for content in ["", "GA_ADDR(BAD, 123)\n", "GA_ADDR(DUP, 0x123)\nGA_ADDR(DUP, 0x123)\n"] {
        fs::write(&bad, content).unwrap();
        assert!(load_table(&bad).is_err(), "Malformed table accepted: {content:?}");
    }
    for content in ["", "GA_VERSION(v1_0_0, \"1.0.0\", \"AE16\")\n"] {
        fs::write(&bad, content).unwrap();
        assert!(load_versions(&bad).is_err(), "Malformed version list accepted: {content:?}");
    }
}

struct Native {
    exe: PathBuf,
    dir: Scratch,
}
impl Native {
    fn new() -> Option<Native> {
        if !have_cc() || !on_path(&cxx()[0]) {
            return None;
        }
        let dir = Scratch::new("gaffi");
        let src = dir.path("addresses.c");
        fs::write(&src, include_str!("../harness/ga_addresses.c")).unwrap();
        let mut objs = Vec::new();
        for (i, (compiler, file, std)) in [
            (cc(), src.to_string_lossy().into_owned(), "-std=gnu11"),
            (cc(), "runtime/game_addresses.c".to_string(), "-std=gnu11"),
            (cxx(), "runtime/game_release.cpp".to_string(), "-std=c++17"),
        ]
        .into_iter()
        .enumerate()
        {
            let obj = dir.path(&format!("{i}.o"));
            let out = Command::new(&compiler[0])
                .args(&compiler[1..])
                .args([std, "-Wall", "-Werror", "-Iruntime", "-c", &file, "-o"])
                .arg(&obj)
                .current_dir(root())
                .output()
                .unwrap();
            assert!(out.status.success(), "{file}: {}", String::from_utf8_lossy(&out.stderr));
            objs.push(obj);
        }
        let exe = dir.path(&format!("addresses{}", exe_suffix()));
        let cxx = cxx();
        let out =
            Command::new(&cxx[0]).args(&cxx[1..]).args(&objs).arg("-o").arg(&exe).current_dir(root()).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        Some(Native { exe, dir })
    }
    fn go(&self, args: &[&str]) -> Vec<String> {
        let out = Command::new(&self.exe).args(args).current_dir(root()).output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
        String::from_utf8_lossy(&out.stdout).split_whitespace().map(str::to_string).collect()
    }
    fn romfs(&self, build_id: &str, files: &[(&str, u64)], game: Option<&Path>) -> (Vec<String>, i64) {
        let mut cmd = Command::new(&self.exe);
        cmd.arg("romfs").arg(build_id);
        if let Some(g) = game {
            cmd.arg(g);
        }
        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .current_dir(root())
            .spawn()
            .unwrap();
        {
            use std::io::Write;
            let mut stdin = child.stdin.take().unwrap();
            for (p, n) in files {
                stdin.write_all(format!("{n} {p}\n").as_bytes()).unwrap();
            }
        }
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success());
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
        let last = lines.pop().unwrap();
        assert!(last.starts_with("missing "), "{lines:?} {last}");
        (lines, last.split_whitespace().nth(1).unwrap().parse().unwrap())
    }
}

fn fake_game(dir: &Scratch, name: &str, bid: &str) -> PathBuf {
    let d = dir.path(name).join("exefs");
    fs::create_dir_all(&d).unwrap();
    let mut main = b"NSO0".to_vec();
    main.extend(vec![0u8; 0x3c]);
    main.extend((0..20).map(|i| u8::from_str_radix(&bid[i * 2..i * 2 + 2], 16).unwrap()));
    main.extend(vec![0u8; 0x0c]);
    main.extend(vec![0u8; 0x20]);
    fs::write(d.join("main"), main).unwrap();
    fs::write(d.join("main.npdm"), b"fixture npdm").unwrap();
    d.parent().unwrap().to_path_buf()
}

#[test]
fn game_addresses() {
    let gd = root().join("runtime/game_addresses");
    let versions = load_versions(&gd.join("versions.h")).unwrap();
    let want_names: BTreeSet<&str> = SS_NAMES.iter().copied().collect();
    // ---- every version: the same names, one header each, distinct non-zero values
    assert_eq!(versions.iter().map(|v| v.0.as_str()).collect::<Vec<_>>(), ["v1_0_0", "v1_0_1"]);
    let mut tables = Vec::new();
    for (key, _, _) in &versions {
        let patch = load_table(&gd.join(format!("patches_{key}.h"))).unwrap();
        let runtime = load_table(&gd.join(format!("runtime_{key}.h"))).unwrap();
        let (pn, rn): (BTreeSet<&str>, BTreeSet<&str>) =
            (names(&patch).into_iter().collect(), names(&runtime).into_iter().collect());
        assert!(pn.is_disjoint(&rn), "{key}: define each address in one header");
        let all: BTreeSet<&str> = pn.union(&rn).copied().collect();
        assert_eq!(
            all,
            want_names,
            "{key}: only verified SS names (extra {:?}, missing {:?})",
            all.difference(&want_names).collect::<Vec<_>>(),
            want_names.difference(&all).collect::<Vec<_>>()
        );
        let later_only: BTreeSet<&str> = [
            "MOUSELOOK_POLAR_SITE",
            "SOUND_SOURCE_GONE_SITE",
            "RACE_CLOCK_HUD_SITE",
            "SS_TRIGGER_ENTRANCE",
            "SS_GAME_SCENE_THIS",
        ]
        .into_iter()
        .collect();
        // SS_LIGHT_ENV_CUR_SPF is verified on 1.0.0 and deliberately 0 (source off) on 1.0.1 until mapped there.
        let zero_in_101: BTreeSet<&str> = ["SS_LIGHT_ENV_CUR_SPF"].into_iter().collect();
        assert!(
            patch.iter().chain(&runtime).all(|(n, v)| *v != 0
                || (key == "v1_0_0" && later_only.contains(n.as_str()))
                || (key == "v1_0_1" && zero_in_101.contains(n.as_str()))),
            "{key}: every name needs a verified non-zero value (only later-build names are 0, and only in v1_0_0)"
        );
        assert!(
            key == "v1_0_0" || patch.iter().chain(&runtime).all(|(n, v)| *v != 0 || !later_only.contains(n.as_str())),
            "{key}: later-only names need their own address"
        );
        let vals: Vec<u64> = patch.iter().chain(&runtime).map(|(_, v)| *v).filter(|v| *v != 0).collect();
        assert_eq!(
            vals.iter().collect::<BTreeSet<_>>().len(),
            vals.len(),
            "{key}: use the existing name for shared addresses"
        );
        if let Some((p0, r0)) = tables.first() {
            // same names in the same order (the C struct is laid out from v1_0_0's)
            type Named = Vec<(String, u64)>;
            let (p0, r0): (&Named, &Named) = (p0, r0);
            assert_eq!(names(&patch), names(p0), "patches_{key}.h names differ from v1_0_0");
            assert_eq!(names(&runtime), names(r0), "runtime_{key}.h names differ from v1_0_0");
        }
        tables.push((patch, runtime));
    }
    assert_eq!(versions.iter().map(|v| &v.2).collect::<BTreeSet<_>>().len(), versions.len());
    // ---- the native side: the same values, selected by build ID; release labels
    let Some(n) = Native::new() else { return eprintln!("SKIP no C/C++ compiler for the native half") };
    for ((key, _, bid), (patch, runtime)) in versions.iter().zip(&tables) {
        let out = n.go(&["id", bid]);
        assert_eq!(&out[0], key);
        let got: Vec<u64> = out[1..].iter().map(|x| u64::from_str_radix(x, 16).unwrap()).collect();
        let want: Vec<u64> = patch.iter().chain(runtime).map(|(_, v)| *v).collect();
        assert_eq!(got, want, "{key}");
    }
    assert_eq!(n.go(&["id", "D824D4B1BBD45D03668380D6D041BA4CA00A64FF"])[0], "v1_0_0");
    assert_eq!(n.go(&["id", "5441AF3C89F97E1D25A8CCF14C742BF82336D8A8"])[0], "v1_0_1"); // the update's main
    for bad in [
        "",
        "ae16f71e002af8cb",
        &"00".repeat(20),
        "ae16f71e002af8cb059a9a74c4d90f34ba984892",
        "ae16f71e002af8cb059a9a74c4d90f34ba98489200000001",
    ] {
        let out = Command::new(&n.exe).args(["id", bad]).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "none", "An unknown build ID was accepted: {bad:?}");
    }
    assert_eq!(n.go(&["id", &"00".repeat(20)]), ["none"]);
    // game folders made up for the selection and the labels: an NSO header with the build ID, an npdm
    let g0 = fake_game(&n.dir, "g0", &versions[0].2);
    let gx = fake_game(&n.dir, "gx", &"11".repeat(20));
    let g1 = fake_game(&n.dir, "g1", &versions[1].2);
    let s = |p: &Path| p.to_string_lossy().into_owned();
    assert_eq!(n.go(&["label", &s(&g0.join("exefs"))]), ["1.0.0"]);
    assert_eq!(n.go(&["label", &s(&g1.join("exefs"))]), ["1.0.1"]);
    assert_eq!(n.go(&["select", &s(&g1)])[..2], ["1", "v1_0_1"]);
    assert_eq!(n.go(&["select", &s(&g0)])[..2], ["1", "v1_0_0"]);
    assert_eq!(n.go(&["label", &s(&gx.join("exefs"))]), ["none"]);
    assert_eq!(n.go(&["label", &s(&n.dir.path("missing"))]), ["none"]);
    assert_eq!(n.go(&["id", "ae16f71e002af8cb059a9a74c4d90f34ba984892"]), ["none"]); // LA's 1.0.0 is refused
    let out = n.go(&["select", &s(&gx)]);
    assert!(out[0] == "0" && out.join(" ").contains("unsupported version"), "{out:?}");
    assert_eq!(n.go(&["select", &s(&n.dir.path("missing"))])[0], "0");
    // ---- the RomFS file check (romfs_files.h, from skytools romfs-files): hashes only
    let entry_hash = |rel: &str, size: u64| fnv64(&[rel.as_bytes(), b"\0", size.to_string().as_bytes()].concat());
    let header = read("runtime/game_addresses/romfs_files.h");
    let entries: Vec<(u64, u64)> = Regex::new(r"(?m)^\{0x([0-9a-f]{16})ull, ([0-9]+)\},$")
        .unwrap()
        .captures_iter(&header)
        .map(|c| (u64::from_str_radix(&c[1], 16).unwrap(), c[2].parse().unwrap()))
        .collect();
    let hashes: Vec<u64> = entries.iter().map(|e| e.0).collect();
    let mut sorted = hashes.clone();
    sorted.sort();
    sorted.dedup();
    assert_eq!(hashes, sorted, "romfs_files.h: not sorted, or a hash twice");
    let totals: Vec<(String, u64, u64)> = Regex::new(r"X\((v\d+_\d+_\d+), (\d+), (\d+)ull\)")
        .unwrap()
        .captures_iter(&header)
        .map(|c| (c[1].to_string(), c[2].parse().unwrap(), c[3].parse().unwrap()))
        .collect();
    assert_eq!(
        totals.iter().map(|t| t.0.as_str()).collect::<Vec<_>>(),
        versions.iter().map(|v| v.0.as_str()).collect::<Vec<_>>(),
        "romfs_files.h: one total per version of versions.h"
    );
    for (bit, (key, files, size)) in totals.iter().enumerate() {
        assert_eq!(
            entries.iter().filter(|(_, m)| m >> bit & 1 == 1).count() as u64,
            *files,
            "romfs_files.h: {key} file count"
        );
        assert_eq!(n.go(&["totals", &versions[bit].2]), [files.to_string(), size.to_string()], "{key}: native totals");
    }
    assert!(entries.iter().all(|(_, m)| m >> totals.len() == 0), "romfs_files.h: a bit of no version");
    assert_eq!(n.go(&["totals", &"00".repeat(20)]), ["0", "0"]); // (unknown version: no check)
    for (rel, size) in [("region_common/event/x.bfevfl", 2712u64), ("a", 0), ("b c/d.bin", 6232003695)] {
        assert_eq!(
            u64::from_str_radix(&n.go(&["hash", rel, &size.to_string()])[0], 16).unwrap(),
            entry_hash(rel, size),
            "{rel}"
        );
    }
    let made_up = [("region_common/made_up.bin", 12u64), ("Ä/ü.bin", 3)];
    assert_eq!(n.romfs("-", &made_up, None), (vec![], 0)); // (no version: no check)
    for (_, _, bid) in &versions {
        assert_eq!(n.romfs(bid, &made_up, None), (vec![], 0));
    } // (romfs_files.h is LA's list: no SS version is checked yet)
      // copies of the game code's six exefs files at the romfs root (#389: 3842 files) are skipped, only when each is the
      // same file as its exefs one; any other extra there is still odd
    const EXEFS: [&str; 6] = ["main", "main.npdm", "rtld", "sdk", "subsdk0", "subsdk1"];
    let gc = n.dir.path("gc");
    fs::create_dir_all(gc.join("exefs")).unwrap();
    fs::create_dir_all(gc.join("romfs/region_common")).unwrap();
    for (i, name) in EXEFS.iter().enumerate() {
        let data = vec![i as u8; 70000 * i + 5]; // (main.npdm etc. of several sizes, past one compare chunk)
        fs::write(gc.join("exefs").join(name), &data).unwrap();
        fs::write(gc.join("romfs").join(name), &data).unwrap();
    }
    let copies: Vec<(&str, u64)> =
        EXEFS.iter().map(|n| (*n, fs::metadata(gc.join("romfs").join(n)).unwrap().len())).collect();
    let bid0 = versions[0].2.as_str();
    let copy_lines: Vec<String> = EXEFS.iter().map(|n| format!("copy {n}")).collect();
    assert_eq!(n.romfs(bid0, &copies, Some(&gc)), (copy_lines.clone(), 0));
    assert_eq!(n.romfs(bid0, &copies, None), (vec![], 0)); // (no game folder: not checked)
    assert_eq!(n.romfs("-", &copies, Some(&gc)), (copy_lines, 0));
    let mut sdk = fs::read(gc.join("exefs/sdk")).unwrap();
    sdk[0] = 0xff;
    fs::write(gc.join("romfs/sdk"), sdk).unwrap(); // same size, other bytes
    let mut rtld = fs::read(gc.join("exefs/rtld")).unwrap();
    rtld.push(b'!');
    fs::write(gc.join("romfs/rtld"), rtld).unwrap(); // longer
    fs::remove_file(gc.join("romfs/subsdk1")).unwrap(); // listed but not there
    fs::copy(gc.join("exefs/subsdk1"), gc.join("romfs/subsdk2")).unwrap(); // not one of the six names
    fs::copy(gc.join("exefs/main"), gc.join("romfs/region_common/main")).unwrap(); // not at the root
    fs::remove_file(gc.join("exefs/subsdk0")).unwrap(); // no exefs file to match
    let mut others: Vec<(&str, u64)> = ["sdk", "rtld", "subsdk1", "subsdk2", "region_common/main", "subsdk0"]
        .iter()
        .map(|n| (*n, fs::metadata(gc.join("romfs").join(n)).map(|m| m.len()).unwrap_or(9)))
        .collect();
    others.push(("main", copies[0].1));
    others.push(("main", copies[0].1 + 1));
    assert_eq!(n.romfs(bid0, &others, Some(&gc)), (vec!["copy main".to_string()], 0));
    // ---- runtime sources use the shared table: no new hard-coded sites
    let values: BTreeSet<String> = tables[0].0.iter().chain(&tables[0].1).map(|(n, _)| n.clone()).collect();
    let strip_c = Regex::new(r#"(?s)/\*.*?\*/|//[^\n]*|"(?:\\.|[^"\\])*""#).unwrap();
    let misuse = Regex::new(r"\bGA_(?:[A-Z])").unwrap();
    let allowed_ga = Regex::new(r"\bGA_(?:ADDR|VERSION|RELEASE|FIELD|AT)\b").unwrap();
    let ga_use = Regex::new(r"\bGA(?:_FIELD)?\(([A-Z][A-Z0-9_]*)\)").unwrap();
    let guest = Regex::new(r"0x(700[0-9a-fA-F]{7})").unwrap();
    let base_plus = Regex::new(r"(?:MAIN_BASE|SDK_BASE)\s*\+\s*0x[0-9a-fA-F]+").unwrap();
    let exts = ["c", "h", "m", "mm", "cpp"];
    for path in walk_files(&root().join("runtime"), &[]) {
        if !path.extension().is_some_and(|e| exts.contains(&e.to_string_lossy().as_ref()))
            || path.parent().unwrap().file_name().unwrap() == "game_addresses"
        {
            continue;
        }
        let code = strip_c.replace_all(&String::from_utf8_lossy(&fs::read(&path).unwrap()), "").into_owned();
        for m in misuse.find_iter(&code) {
            let tail = &code[m.start()..];
            assert!(allowed_ga.find(tail).is_some_and(|a| a.start() == 0), "{}: use GA(NAME)", rel(&path));
        }
        for c in ga_use.captures_iter(&code) {
            assert!(values.contains(&c[1]), "{}: {} is not in the table", rel(&path), &c[1]);
        }
        for m in guest.captures_iter(&code) {
            let v = u64::from_str_radix(&m[1], 16).unwrap();
            assert!(v == 0x7000000000 || v == 0x7004000000, "{}: {v:#x}", rel(&path));
        }
        assert!(!base_plus.is_match(&code), "{}: a base plus a literal", rel(&path));
    }
}

/// With the player's own extracted game files (SKYWARD_GAME_V1_0_0 / SKYWARD_GAME_V1_0_1 = a folder holding exefs/ and
/// romfs/): every RomFS file is one of its version's, every one of them there.
#[test]
#[ignore = "needs the player's extracted game files (SKYWARD_GAME_<KEY>=folder)"]
fn game_files() {
    let versions = load_versions(&root().join("runtime/game_addresses/versions.h")).unwrap();
    let n = Native::new().expect("compilers");
    let mut ran = 0;
    for (key, _, bid) in &versions {
        let Ok(folder) = std::env::var(format!("SKYWARD_{}", key.to_uppercase().replace("V", "GAME_V"))) else {
            continue;
        };
        let folder = PathBuf::from(folder);
        let romfs = folder.join("romfs");
        let files: Vec<(String, u64)> = walk_files(&romfs, &[])
            .into_iter()
            .map(|p| {
                (p.strip_prefix(&romfs).unwrap().to_string_lossy().replace('\\', "/"), fs::metadata(&p).unwrap().len())
            })
            .collect();
        let refs: Vec<(&str, u64)> = files.iter().map(|(p, s)| (p.as_str(), *s)).collect();
        let (out, missing) = n.romfs(bid, &refs, Some(&folder));
        assert!(
            out.iter().all(|l| l.starts_with("copy ")) && missing == 0,
            "{key}: {:?} missing {missing}",
            &out[..out.len().min(20)]
        );
        ran += 1;
    }
    assert!(ran > 0, "set SKYWARD_GAME_V1_0_0 and/or SKYWARD_GAME_V1_0_1");
}
