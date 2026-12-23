//! Data-folder tests built on the real runtime/paths.c: save backups (create, restore, import, retention, emulator
//! discovery and export) and moving the data folder (a move cut off at any step never loses data). Scratch folders only.

use skyward_repotests::*;
use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

fn put_file(root: &Path, rel: &str, data: &[u8]) {
    let p = root.join(rel);
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, data).unwrap();
}
fn p(x: &Path) -> String {
    x.to_string_lossy().into_owned()
}
fn rglob_names(root: &Path, ends: &[&str]) -> Vec<PathBuf> {
    walk_files(root, &[]).into_iter().filter(|f| ends.iter().any(|e| f.to_string_lossy().ends_with(e))).collect()
}

// ------------------------------------------------------------------------------------------------ save backups

/// Save data backups (runtime/save_backup.c): create, list, restore (with an automatic backup first), import, the
/// newest 20 kept, emulator discovery and export.
#[test]
fn save_backup() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    const SAVE: &str = "save/save_0/savedata0.bin";
    const SEED: &str = "rando/My Seed/save/save_0/savedata0.bin";
    const SIZE: usize = 300_000;
    let plat = plat();
    let s = Scratch::new("savebackup");
    let sdir = real(&s.0).unwrap();
    let mut args = vec!["-std=gnu11", "-Iruntime", "runtime/save_backup.c", "runtime/paths.c", "runtime/save_emu.c"];
    let platform_c = format!("runtime/platform/{plat}.c");
    args.push(&platform_c);
    args.push("tools/test_save_backup.c");
    let flags = sdl_and_platform_flags();
    args.extend(flags.iter().map(String::as_str));
    let exe = compile(&s, "save-backup-test", &args);
    let data = sdir.join("data");
    let data_s = p(&data);
    let rng = &mut Rng::from_time();
    let run_lines = |env: &[(&str, &str)], a: &[&str]| -> Vec<String> {
        let mut argv = vec![data_s.as_str()];
        argv.extend_from_slice(a);
        let r = run_env(&exe, &argv, env, &[], 120);
        assert!(r.ok(), "{a:?}: exit {:?}\n{}", r.code, r.stderr);
        r.stdout.lines().map(str::to_string).collect()
    };
    let go = |a: &[&str]| run_lines(&[], a);
    let backups = || -> Vec<Vec<String>> {
        go(&["list"])
            .iter()
            .filter(|l| l.starts_with("BACKUP"))
            .map(|l| l.split_whitespace().map(str::to_string).collect())
            .collect()
    };
    let ok_of = |line: &str, tag: &str| -> (bool, String) {
        assert!(line.starts_with(&format!("{tag} ")), "{line}");
        let rest = &line[tag.len() + 1..];
        let (flag, why) = rest.split_once('|').unwrap();
        (flag.split_whitespace().next().unwrap() == "1", why.to_string())
    };
    let tree = |top: &str| -> BTreeMap<String, Vec<u8>> {
        files_map(&data.join(top)).into_iter().map(|(k, v)| (format!("{top}/{k}"), v)).collect()
    };
    let normal = || tree("save");
    let rando0 = || tree("rando");
    let (a, b) = (rng.bytes(SIZE), rng.bytes(SIZE));
    put_file(&data, SAVE, &a);
    put_file(&data, "save/save_0/savedata0.bin.flagsx", b"flags");
    put_file(&data, SEED, &b);
    put_file(&data, "skywardrecomp.ini", &[b'x'; 100]);
    let want = normal();
    let rando_want = rando0();
    // nothing to back up
    let empty = sdir.join("none");
    fs::create_dir_all(&empty).unwrap();
    let r = run(&exe, &[&p(&empty), "create"]);
    assert!(r.stdout.starts_with("CREATE 0 |"), "{}", r.stdout);
    // create: one backup, with the right byte count and the same relative paths
    let (ok, why) = ok_of(&go(&["create"])[0], "CREATE");
    assert!(ok, "{why}");
    let lst = backups();
    assert_eq!(lst.len(), 1, "{lst:?}");
    let name = lst[0][1].clone();
    assert_eq!(lst[0][3].parse::<usize>().unwrap(), SIZE + 5, "{lst:?}"); // (this save set only: the normal save)
    assert_eq!(fs::read(data.join("backups").join(&name).join(SAVE)).unwrap(), a);
    assert!(!data.join("backups").join(&name).join(SEED).exists(), "another save set was mixed into the backup");
    assert!(!data.join("backups").join(&name).join("skywardrecomp.ini").exists());
    // restore: the old content is back, and an -auto backup of what was replaced
    put_file(&data, SAVE, &rng.bytes(SIZE));
    put_file(&data, "save/save_1/savedata1.bin", b"new slot");
    let changed = fs::read(data.join(SAVE)).unwrap();
    let (ok, why) = ok_of(&go(&["restore", &name])[0], "RESTORE");
    assert!(ok, "{why}");
    assert_eq!(normal(), want);
    assert_eq!(rando0(), rando_want, "a randomizer save was touched by a normal restore");
    let auto: Vec<Vec<String>> = backups().into_iter().filter(|x| x[1].ends_with("-auto")).collect();
    assert!(
        auto.len() == 1 && fs::read(data.join("backups").join(&auto[0][1]).join(SAVE)).unwrap() == changed,
        "{:?}",
        backups()
    );
    assert!(rglob_names(&data, &[".restoring", ".replaced"]).is_empty());
    // delete: one backup folder removed, the others kept
    let keep = backups().len();
    let victim = backups().into_iter().map(|b| b[1].clone()).find(|n| *n != name && n.ends_with("-auto")).unwrap();
    assert_eq!(go(&["delete", &victim])[0], "DELETE_OK");
    assert!(!data.join("backups").join(&victim).exists() && backups().len() == keep - 1);
    // import: an empty folder, a wrong-size save, a right one
    let before = tree("save");
    fs::create_dir_all(sdir.join("emptydir")).unwrap();
    let (ok, why) = ok_of(&go(&["import", &p(&sdir.join("emptydir"))])[0], "IMPORT");
    assert!(!ok && !why.is_empty() && tree("save") == before, "{why}");
    put_file(&sdir.join("bad"), "zelda.sav", &rng.bytes(SIZE - 1));
    let (ok, why) = ok_of(&go(&["import", &p(&sdir.join("bad"))])[0], "IMPORT");
    assert!(!ok && !why.is_empty() && tree("save") == before, "{why}");
    put_file(&sdir.join("bad0"), "zelda.sav", b"");
    assert!(!ok_of(&go(&["import", &p(&sdir.join("bad0"))])[0], "IMPORT").0 && tree("save") == before);
    let c = rng.bytes(SIZE);
    put_file(&sdir.join("good"), "zelda.sav", &c);
    let (ok, why) = ok_of(&go(&["import", &p(&sdir.join("good"))])[0], "IMPORT");
    assert!(ok, "{why}");
    assert!(fs::read(data.join(SAVE)).unwrap() == c && data.join("save/save_0/savedata0.bin.flagsx").exists());
    // a backup folder (as copied out of backups/) is taken as it is
    let (ok, why) = ok_of(&go(&["import", &p(&data.join("backups").join(&name))])[0], "IMPORT");
    assert!(ok, "{why}");
    assert_eq!(fs::read(data.join(SAVE)).unwrap(), a);
    // Windows only: a file held open refuses a restore (a folder with an open file cannot be renamed)
    #[cfg(windows)]
    for held in [SAVE] {
        let before = normal();
        let f = fs::File::open(data.join(held)).unwrap();
        let (ok, why) = ok_of(&go(&["restore", &name])[0], "RESTORE");
        drop(f);
        assert!(!ok && !why.is_empty(), "restore with {held} open should fail");
        assert_eq!(normal(), before, "rollback left the saves changed");
        assert!(rglob_names(&data, &[".restoring", ".replaced"]).is_empty());
    }
    // retention: 21 backups -> the newest 20
    fs::remove_dir_all(data.join("backups")).unwrap();
    for _ in 0..21 {
        let (ok, why) = ok_of(&go(&["create"])[0], "CREATE");
        assert!(ok, "{why}");
    }
    let lst = backups();
    assert_eq!(lst.len(), 20);
    let names: Vec<String> = lst.iter().map(|x| x[1].clone()).collect();
    let mut sorted = names.clone();
    sorted.sort_by(|x, y| y.cmp(x));
    sorted.dedup();
    assert!(names == sorted && sorted.len() == 20, "{names:?}");
    // at the cap, restoring the oldest: the auto backup must not prune the backup being read
    let oldest = lst.last().unwrap()[1].clone();
    put_file(&data, SAVE, &rng.bytes(SIZE));
    let (ok, why) = ok_of(&go(&["restore", &oldest])[0], "RESTORE");
    assert!(ok, "{why}");
    assert!(
        data.join("backups").join(&oldest).is_dir() && fs::read(data.join(SAVE)).unwrap() == a,
        "oldest backup lost"
    );
    assert_eq!(backups().len(), 20);
    // an update: one -auto backup when the saves changed, none when they didn't or the version is the same
    let n0 = backups().len();
    let changed = rng.bytes(SIZE);
    put_file(&data, SAVE, &changed);
    let line = go(&["update", "9.9.0"])[0].clone();
    let made = line.split_whitespace().nth(2).unwrap().trim_end_matches('|').to_string();
    assert!(ok_of(&line, "UPDATE").0 && made.ends_with("-auto") && backups().len() == (n0 + 1).min(20), "{line}");
    assert_eq!(fs::read(data.join("backups").join(&made).join(SAVE)).unwrap(), changed);
    assert!(!ok_of(&go(&["update", "9.9.0"])[0], "UPDATE").0 && backups().len() == (n0 + 1).min(20));
    assert!(
        !ok_of(&go(&["update", "9.9.1"])[0], "UPDATE").0 && backups().len() == (n0 + 1).min(20),
        "unchanged saves duplicated"
    );
    assert!(!run(&exe, &[&p(&empty), "update", "1"]).stdout.starts_with("UPDATE 1"));
    // a session's automatic backup: one when the saves changed since the newest backup that matches them, none when not
    let n0 = backups().len();
    put_file(&data, SAVE, &rng.bytes(SIZE));
    let line = go(&["auto"])[0].clone();
    let made = line.split_whitespace().nth(2).unwrap().trim_end_matches('|').to_string();
    assert!(ok_of(&line, "AUTO").0 && made.ends_with("-auto") && backups().len() == (n0 + 1).min(20), "{line}");
    assert!(data.join("backups").join(&made).join(SAVE).exists());
    assert!(!ok_of(&go(&["auto"])[0], "AUTO").0 && backups().len() == (n0 + 1).min(20), "unchanged saves duplicated");
    put_file(&data, SEED, &rng.bytes(SIZE)); // another save set (rando): not this set's change
    assert!(
        !ok_of(&go(&["auto"])[0], "AUTO").0 && backups().len() == (n0 + 1).min(20),
        "another save set made a normal backup"
    );
    // import from an emulator's save folder: wiiking2.sav (size-checked), skip.dat, N.screenshot (may be empty)
    let w_path = "save/save_0/wiiking2.sav";
    put_file(&data, w_path, &rng.bytes(SIZE));
    let emu = sdir.join("emu-save");
    let w = rng.bytes(SIZE);
    put_file(&emu, "wiiking2.sav", &w);
    put_file(&emu, "skip.dat", &[b's'; 160]);
    put_file(&emu, "0.screenshot", &[b'p'; 1000]);
    put_file(&emu, "2.screenshot", b"");
    let (ok, why) = ok_of(&go(&["import", &p(&emu)])[0], "IMPORT");
    assert!(ok, "{why}");
    assert!(
        fs::read(data.join(w_path)).unwrap() == w
            && fs::read(data.join("save/save_0/skip.dat")).unwrap() == [b's'; 160]
    );
    assert_eq!(fs::read(data.join("save/save_0/2.screenshot")).unwrap(), b"");
    put_file(&sdir.join("emu-bad"), "wiiking2.sav", &rng.bytes(SIZE + 1));
    let before = tree("save");
    assert!(!ok_of(&go(&["import", &p(&sdir.join("emu-bad"))])[0], "IMPORT").0 && tree("save") == before);
    put_file(&sdir.join("emu-big"), "wiiking2.sav", b"w");
    put_file(&sdir.join("emu-big"), "skip.dat", &vec![b'x'; (4 << 20) + 1]);
    assert!(!ok_of(&go(&["import", &p(&sdir.join("emu-big"))])[0], "IMPORT").0 && tree("save") == before);
    // importing from a nested emulator save folder must keep the player's other slots
    let other = rng.bytes(SIZE);
    put_file(&data, "save/save_1/savedata1.bin", &other);
    let emu_folder = sdir.join("emu-folder");
    put_file(&emu_folder, "Ryujinx/wiiking2.sav", &w);
    let (ok, why) = ok_of(&go(&["import", &p(&emu_folder)])[0], "IMPORT");
    assert!(ok, "{why}");
    assert_eq!(fs::read(data.join("save/save_1/savedata1.bin")).unwrap(), other);
    assert_eq!(tree("save")[w_path], w);
    // discovery: a fake home with Eden (both layouts), Fritchii, Ryujinx, and an Eden profile with no save
    let h = sdir.join("home");
    let ap = h.join("AppData/Roaming");
    let env: Vec<(String, String)> = vec![
        ("APPDATA".into(), p(&ap)),
        ("XDG_DATA_HOME".into(), p(&h.join(".local/share"))),
        ("XDG_CONFIG_HOME".into(), p(&h.join(".config"))),
        ("HOME".into(), p(&h)),
        ("USERPROFILE".into(), p(&h)),
        ("LARECOMP_SAVE_VOLUMES".into(), p(&sdir.join("no-drives"))),
    ];
    let envr = |e: &[(String, String)]| -> Vec<(String, String)> { e.to_vec() };
    let run_env_pairs = |e: &[(String, String)], a: &[&str]| {
        let r: Vec<(&str, &str)> = e.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
        run_lines(&r, a)
    };
    let base = match plat {
        "windows" => ap.clone(),
        "linux" => h.join(".local/share"),
        _ => h.join("Library/Application Support"),
    };
    let ryu = match plat {
        "windows" => ap.join("Ryujinx"),
        "linux" => h.join(".config/Ryujinx"),
        _ => base.join("Ryujinx"),
    };
    const T: &str = "01002DA013484000";
    put_file(&base.join(format!("eden/nand/user/save/0000000000000000/AAAA/{T}")), "wiiking2.sav", &w);
    fs::create_dir_all(base.join(format!("eden/nand/user/save/0000000000000000/BBBB/{T}"))).unwrap(); // no save: no hit
    put_file(&base.join(format!("fritchii/nand/user/save/account/CCCC/{T}/0")), "wiiking2.sav", &w);
    put_file(&base.join(format!("citron/nand/user/save/0000000000000000/DDDD/{T}")), "wiiking2.sav", &w);
    put_file(&ryu.join("bis/user/save/0000000000000005/0"), "wiiking2.sav", &w);
    put_file(&ryu.join("bis/user/save/0000000000000006/0"), "other.bin", b"x"); // another game: no hit
    let hits = |e: &[(String, String)]| -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = run_env_pairs(e, &["emu-list"])
            .iter()
            .filter(|l| l.starts_with("EMU "))
            .map(|l| {
                let f: Vec<&str> = l.split_once(' ').unwrap().1.split('|').collect();
                (f[0].to_string(), f[1].to_string())
            })
            .collect();
        v.sort();
        v
    };
    let expect_hits: Vec<(String, String)> =
        [("citron", "DDDD"), ("eden", "AAAA"), ("fritchii", "CCCC"), ("ryujinx", "0000000000000005")]
            .iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect();
    assert_eq!(hits(&envr(&env)), expect_hits);
    // a picked data folder is searched: importing %APPDATA%\eden takes AAAA's save
    let (ok, why) = ok_of(&go(&["import", &p(&base.join("eden"))])[0], "IMPORT");
    assert!(ok && fs::read(data.join(w_path)).unwrap() == w, "{why}");
    // a Windows drive mounted on Linux / macOS (a dual-boot PC): Eden under Users/<name>/AppData/Roaming, and a portable one
    if plat != "windows" {
        let (drive, drive2) = (sdir.join("wdrive"), sdir.join("wdrive2")); // (drive2 spells the folders in lower case)
        put_file(
            &drive2.join(format!("users/bob/appdata/roaming/Eden/nand/user/save/0000000000000000/IIII/{T}")),
            "wiiking2.sav",
            &w,
        );
        put_file(
            &drive.join(format!("Users/Bob/AppData/Roaming/eden/nand/user/save/0000000000000000/GGGG/{T}")),
            "wiiking2.sav",
            &w,
        );
        put_file(&drive.join("Users/Bob/AppData/Roaming/eden/shader"), "cache.bin", b"c");
        put_file(
            &drive.join(format!("Emulators/Eden/user/nand/user/save/0000000000000000/FFFF/{T}")),
            "wiiking2.sav",
            &w,
        );
        put_file(
            &sdir.join(format!("plain/Games/eden/user/nand/user/save/0000000000000000/HHHH/{T}")),
            "wiiking2.sav",
            &w,
        ); // (no Users/Windows: not searched)
        let mut env2 = env.clone();
        env2.retain(|(k, _)| k != "LARECOMP_SAVE_VOLUMES");
        env2.push(("LARECOMP_SAVE_VOLUMES".into(), format!("{}:{}:{}", p(&drive), p(&sdir.join("plain")), p(&drive2))));
        let got = hits(&env2);
        for want in [("eden", "GGGG"), ("eden", "FFFF"), ("eden", "IIII")] {
            assert!(got.contains(&(want.0.to_string(), want.1.to_string())), "{got:?}");
        }
        assert!(!got.iter().any(|(_, pth)| pth == "HHHH"), "{got:?}");
    }
    let r = go(&["running", "save-backup-test"])[0].clone();
    assert!(r.starts_with("RUNNING 1|save-backup-test"), "{r}");
    assert!(go(&["running", "no-such-process-zq"])[0].starts_with("RUNNING 0|"), "bogus process found");
    // export: Ryujinx's save replaced, the old one backed up, its working folder 1/ backed up and removed
    let rsave = ryu.join("bis/user/save/0000000000000005/0");
    let old = fs::read(rsave.join("wiiking2.sav")).unwrap();
    let mine = fs::read(data.join(w_path)).unwrap();
    put_file(&rsave.parent().unwrap().join("1"), "wiiking2.sav", b"working");
    put_file(&data, "save/save_0/wiiking2.sav.pending", b"junk");
    let (ok, why) = ok_of(&go(&["emu-export", &p(&rsave), "ryujinx"])[0], "EXPORT");
    assert!(ok, "{why}");
    assert!(fs::read(rsave.join("wiiking2.sav")).unwrap() == mine && !rsave.join("wiiking2.sav.pending").exists());
    assert!(fs::read(rsave.join("2.screenshot")).unwrap().is_empty() && !rsave.parent().unwrap().join("1").exists());
    let bk: Vec<PathBuf> = fs::read_dir(data.join("backups"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|q| q.is_dir() && q.file_name().unwrap().to_string_lossy().starts_with("export-ryujinx-"))
        .collect();
    assert!(
        bk.len() == 1
            && fs::read(bk[0].join("0/wiiking2.sav")).unwrap() == old
            && bk[0].join("1/wiiking2.sav").exists()
    );
    assert!(fs::read_dir(rsave.parent().unwrap())
        .unwrap()
        .flatten()
        .all(|e| !e.file_name().to_string_lossy().contains("skyrecomp-")));
    // a folder with no save is refused, nothing made
    let (ok, why) = ok_of(&go(&["emu-export", &p(&sdir.join("nowhere")), "eden"])[0], "EXPORT");
    assert!(!ok && !why.is_empty() && !sdir.join("nowhere").exists());
    // overflow: more backups than the old fixed 256-entry scan could see, all pruned down to the cap
    let old_b = data.join("backups/save-20200101-000000");
    fs::create_dir_all(&old_b).unwrap();
    put_file(&old_b, w_path, b"old");
    for i in 1..300 {
        let n = data.join(format!("backups/save-20200101-{:02}{:02}{:02}", i / 3600 % 24, i / 60 % 60, i % 60));
        fs::create_dir_all(&n).unwrap();
        put_file(&n, w_path, b"old");
    }
    put_file(&data, SAVE, &rng.bytes(SIZE)); // different from every synthetic backup
    let (ok, why) = ok_of(&go(&["update", "9.9.2"])[0], "UPDATE");
    assert!(ok, "{why}");
    assert_eq!(backups().len(), 20);
    assert!(!data.join("backups/save-20200101-000000").exists(), "an old backup survived the cap");

    // ---- randomizer save set: a code mod (runtime/codemods.h) puts this run on rando/<seed>/save, apart from save/
    let mod_main = data.join("extracted/load/01002DA013484000/My Seed/exefs/main");
    put_file(&data, "extracted/load/01002DA013484000/My Seed/exefs/main", b"code");
    put_file(
        &data,
        "extracted/codemods.txt",
        format!("LASCODE2\nkey 0123456789abcdef0123456789abcdef\nmain {}\n", p(&mod_main)).as_bytes(),
    );
    let setline = go(&["set"])[0].clone();
    assert!(setline.contains("SET rando/My Seed/save|My Seed|1"), "{setline}");
    const RANDO_SAVE: &str = "rando/My Seed/save/save_0/savedata0.bin";
    let rv = rng.bytes(SIZE);
    put_file(&data, RANDO_SAVE, &rv);
    let norm_before = tree("save");
    let line = go(&["create"])[0].clone();
    let (ok, why) = ok_of(&line, "CREATE");
    assert!(ok, "{why}");
    let rname = line.split_whitespace().nth(2).unwrap().trim_end_matches('|').to_string();
    let rb = data.join("backups").join(&rname);
    assert!(rb.join(RANDO_SAVE).exists() && !rb.join("save").exists(), "backup mixed the save sets");
    assert_eq!(fs::read(rb.join(RANDO_SAVE)).unwrap(), rv);
    // a normal backup cannot be restored while the randomizer save set is in use, and the normal saves stay put
    let norm_name = backups().into_iter().map(|b| b[1].clone()).find(|n| *n != rname).unwrap();
    let (ok, why) = ok_of(&go(&["restore", &norm_name])[0], "RESTORE");
    assert!(!ok && why.contains("Normal"), "{why}");
    assert_eq!(tree("save"), norm_before, "a refused restore changed the normal saves");
    // restoring the randomizer backup puts its saves back, normal saves untouched
    put_file(&data, RANDO_SAVE, &rng.bytes(SIZE));
    let (ok, why) = ok_of(&go(&["restore", &rname])[0], "RESTORE");
    assert!(ok, "{why}");
    assert_eq!(fs::read(data.join(RANDO_SAVE)).unwrap(), rv);
    assert_eq!(tree("save"), norm_before);
    // back on the normal game (no code mod): the normal backup works again, the randomizer one is refused
    fs::remove_file(data.join("extracted/codemods.txt")).unwrap();
    assert!(go(&["set"])[0].contains("SET save|Normal|0"));
    let (ok, why) = ok_of(&go(&["restore", &rname])[0], "RESTORE");
    assert!(!ok && why.contains("My Seed"), "{why}");
    assert_eq!(tree("save"), norm_before);
}

// ------------------------------------------------------------------------------------------------ data move

const ENTRIES: [&str; 6] = ["save", "rando", "skywardrecomp.ini", "fonts", "cache", "extracted"];
const NOTES: [&str; 3] = [".skywardrecomp_move_to", ".skywardrecomp_move_from", ".skywardrecomp_incomplete"];

fn populate(d: &Path) {
    let rng = &mut Rng::seeded(295);
    let mut put = |rel: &str, n: usize| put_file(d, rel, &rng.bytes(n));
    put("save/slot0/zelda.sav", 300_000);
    put("rando/My Seed/settings.json", 2_000);
    put("rando/My Seed/save/slot0/zelda.sav", 300_000);
    put("skywardrecomp.ini", 1_500);
    put("fonts/nintendo_udsg-r_std_003.bfttf", 50_000);
    put("cache/shaders.bin", 3_000_000);
    for i in 0..24 {
        put(&format!("extracted/romfs/Data/file{i:02}.bin"), 400_000);
    }
    put("extracted/exefs/main", 1_000_000);
    put("extracted/.gamebuild/obj/a.o", 200_000);
    #[cfg(unix)]
    std::os::unix::fs::symlink("romfs/Data", d.join("extracted/data_link")).unwrap();
}

fn snapshot(d: &Path) -> BTreeMap<String, String> {
    fn rec(base: &Path, dir: &Path, out: &mut BTreeMap<String, String>) {
        let mut entries: Vec<_> = fs::read_dir(dir).unwrap().flatten().collect();
        entries.sort_by_key(|e| e.file_name());
        for e in entries {
            visit(base, &e.path(), out);
        }
    }
    fn visit(base: &Path, path: &Path, out: &mut BTreeMap<String, String>) {
        let rel = path.strip_prefix(base).unwrap().to_string_lossy().replace('\\', "/");
        if path.file_name().unwrap().to_string_lossy().starts_with("._") {
            return;
        } // (macOS metadata on drives without extended attributes)
        let md = fs::symlink_metadata(path).unwrap();
        if md.file_type().is_symlink() {
            out.insert(rel, format!("link:{}", fs::read_link(path).unwrap().to_string_lossy()));
        } else if md.is_file() {
            out.insert(rel, sha256_hex(&fs::read(path).unwrap()));
        } else if md.is_dir() {
            out.insert(rel, "dir".into());
            rec(base, path, out);
        }
    }
    let mut out = BTreeMap::new();
    for e in ENTRIES {
        let top = d.join(e);
        if top.exists() || fs::symlink_metadata(&top).is_ok() {
            visit(d, &top, &mut out);
        }
    }
    out
}

fn ours_left(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = ENTRIES
        .iter()
        .chain(NOTES.iter())
        .filter(|e| d.join(e).exists() || fs::symlink_metadata(d.join(e)).is_ok())
        .map(|e| e.to_string())
        .collect();
    v.sort();
    v
}

/// Moving the data folder (runtime/paths.c): copy, check, switch, remove the old copy - and a move cut off at any step
/// never loses data: the next start finds all of it in the old or the new folder, and tidies up the other.
/// `LARECOMP_TEST_OTHER_FS=<folder on another drive>`: also moves there (a real copy, not hard links).
#[test]
fn data_move() {
    if !have_cc() {
        return eprintln!("SKIP no C compiler");
    }
    let plat = plat();
    let s = Scratch::new("datamove");
    let sdir = real(&s.0).unwrap();
    let platform_c = format!("runtime/platform/{plat}.c");
    let flags = sdl_and_platform_flags();
    let mut args = vec!["-std=gnu11", "-Iruntime", "runtime/paths.c", platform_c.as_str(), "tools/test_data_move.c"];
    args.extend(flags.iter().map(String::as_str));
    let exe = compile(&s, "data-move-test", &args);
    let (start, home) = (sdir.join("start"), sdir.join("home"));
    fs::create_dir_all(&start).unwrap();
    fs::create_dir_all(&home).unwrap();
    populate(&home);
    let want = snapshot(&home);
    let mut env: BTreeMap<String, String> = BTreeMap::from([
        ("LARECOMP_DATA_HOME".into(), p(&home)),
        ("LOCALAPPDATA".into(), p(&sdir.join("localappdata"))),
    ]);
    let run = |env: &BTreeMap<String, String>,
               a: &[&str],
               stall: bool,
               extra: &[(&str, String)]|
     -> BTreeMap<String, String> {
        let mut cmd = Command::new(&exe);
        cmd.args(a).current_dir(&start).env_remove("LARECOMP_DATA_ROOT").stdout(Stdio::piped()).stderr(Stdio::piped());
        for (k, v) in env {
            cmd.env(k, v);
        }
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let mut child = cmd.spawn().unwrap();
        if stall {
            let mut line = String::new();
            BufReader::new(child.stdout.take().unwrap()).read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "STALL", "{a:?}: no stall ({line:?})");
            let _ = child.kill(); // (cut off partway, like a crash or a pulled plug)
            let _ = child.wait();
            return BTreeMap::new();
        }
        let r = wait_with_timeout(child, 300);
        assert!(r.ok(), "{a:?}: exit {:?}\n{}", r.code, r.stderr);
        r.stdout
            .lines()
            .map(|l| {
                let (k, v) = l.split_once(' ').unwrap_or((l, ""));
                (k.to_string(), v.to_string())
            })
            .collect()
    };
    let go = |env: &BTreeMap<String, String>, a: &[&str]| run(env, a, false, &[]);
    let root_of = |env: &BTreeMap<String, String>| PathBuf::from(go(env, &["root"])["ROOT"].clone());
    let check_in = |env: &BTreeMap<String, String>, wherep: &Path, why: &str| {
        assert_eq!(root_of(env), real(wherep).unwrap(), "{why}: data root");
        let got = snapshot(wherep);
        assert_eq!(got, want, "{why}: data in {} differs", wherep.display());
    };
    assert_eq!(root_of(&env), home);
    // the offer for a picked folder
    fs::create_dir_all(sdir.join("misc")).unwrap();
    fs::write(sdir.join("misc/notes.txt"), "mine").unwrap();
    fs::create_dir_all(sdir.join("empty")).unwrap();
    let t = go(&env, &["target", &p(&home)]);
    assert_eq!(t["REFUSE"], "That's the data folder already.", "{t:?}");
    let t = go(&env, &["target", &p(&home.join("save"))]);
    assert_eq!(t["REFUSE"], "That folder is inside the data folder.", "{t:?}");
    let t = go(&env, &["target", &p(&sdir.join("misc"))]);
    assert!(
        t["PATH"] == sdir.join("misc").join("SkywardRecomp") && t["REFUSE"].is_empty() && t["HAS_DATA"] == "0",
        "{t:?}"
    );
    let t = go(&env, &["target", &p(&sdir.join("empty"))]);
    assert!(
        t["PATH"] == sdir.join("empty") && t["REFUSE"].is_empty() && t["BYTES"].parse::<u64>().unwrap() > 10_000_000,
        "{t:?}"
    );
    let mut sorted_entries: Vec<String> = ENTRIES.iter().map(|s| s.to_string()).collect();
    sorted_entries.sort();
    for links in [true, false] {
        // (same drive: hard links; LARECOMP_MOVE_NO_LINKS: copied as to another drive)
        if !links {
            env.insert("LARECOMP_MOVE_NO_LINKS".into(), "1".into());
        }
        let how = if links { "hard links" } else { "copies" };
        let dst = sdir.join(if links { "dst_links" } else { "dst_copy" });
        // cut off while copying, then while checking: the old folder stays in use, the unfinished copy goes
        for step in ["0", "1"] {
            run(&env, &["move", &p(&dst), step], true, &[]);
            check_in(&env, &home, &format!("{how}: move cut off at step {step}"));
            assert!(
                ours_left(&dst).is_empty() && ours_left(&home) == sorted_entries,
                "{:?} {:?}",
                ours_left(&dst),
                ours_left(&home)
            );
        }
        // cut off while removing the old copy: the new folder is in use, and the next start finishes the removal
        run(&env, &["move", &p(&dst), "2"], true, &[]);
        check_in(&env, &dst, &format!("{how}: move cut off while removing the old copy"));
        assert!(
            ours_left(&home).is_empty() && ours_left(&dst) == sorted_entries,
            "{:?} {:?}",
            ours_left(&home),
            ours_left(&dst)
        );
        assert!(home.join("data_root.txt").exists());
        // and back, uninterrupted: no pointer left
        let r = go(&env, &["move", &p(&home)]);
        assert!(r["MOVE"].starts_with("ok"), "{r:?}");
        check_in(&env, &home, &format!("{how}: moved back"));
        assert!(ours_left(&dst).is_empty() && !home.join("data_root.txt").exists());
    }
    env.remove("LARECOMP_MOVE_NO_LINKS");
    if let Ok(other) = std::env::var("LARECOMP_TEST_OTHER_FS") {
        let dst = Path::new(&other).join(format!("skywardrecomp-move-test-{}", std::process::id()));
        run(&env, &["move", &p(&dst), "0"], true, &[]);
        check_in(&env, &home, "other drive: cut off while copying");
        assert!(ours_left(&dst).is_empty());
        let r = go(&env, &["move", &p(&dst)]);
        assert!(r["MOVE"].starts_with("ok"), "{r:?}");
        check_in(&env, &dst, "other drive: moved");
        let r = go(&env, &["move", &p(&home)]);
        assert!(r["MOVE"].starts_with("ok"), "{r:?}");
        check_in(&env, &home, "other drive: moved back");
        let _ = fs::remove_dir_all(&dst);
    }
    // start fresh elsewhere: the old data is kept; switching back uses it as it is
    let fresh = sdir.join("fresh");
    let r = go(&env, &["use", &p(&fresh)]);
    assert!(r["USE"].starts_with("ok"), "{r:?}");
    assert!(
        root_of(&env) == real(&fresh).unwrap_or(fresh.clone())
            && ours_left(&fresh).is_empty()
            && snapshot(&home) == want
    );
    let t = go(&env, &["target", &p(&home)]);
    assert!(t["HAS_DATA"] == "1" && t["REFUSE"].is_empty(), "{t:?}");
    let r = go(&env, &["move", &p(&home)]);
    assert!(r["MOVE"].starts_with("failed") && r["MOVE"].contains("already has"), "{r:?}"); // (never merged into other data)
    assert!(root_of(&env) == real(&fresh).unwrap_or(fresh.clone()) && snapshot(&home) == want);
    let r = go(&env, &["use", &p(&home)]);
    assert!(r["USE"].starts_with("ok"), "{r:?}");
    check_in(&env, &home, "switched back");
    // pull (the launcher's "Move here" for the folder used before): the data in A moves into this install's folder B
    for fresh_ini in [false, true] {
        let (a, b) = (sdir.join(format!("pull_a{fresh_ini}")), sdir.join(format!("pull_b{fresh_ini}")));
        populate(&a);
        fs::create_dir_all(&b).unwrap();
        if fresh_ini {
            fs::write(b.join("skywardrecomp.ini"), "[fresh]").unwrap();
        } // (this start's own settings: not data)
        let wa = snapshot(&a);
        let r = run(&env, &["pull", &p(&a)], false, &[("LARECOMP_DATA_HOME", p(&b))]);
        assert!(r["PULL"].starts_with("ok"), "{r:?}");
        assert!(snapshot(&b) == wa && ours_left(&a).is_empty() && !ENTRIES.iter().any(|e| a.join(e).exists()), "{r:?}");
    }
    let (c, d) = (sdir.join("pull_c"), sdir.join("pull_d"));
    populate(&c);
    put_file(&d, "save/mine.sav", b"mine");
    let (wc, wd) = (snapshot(&c), snapshot(&d));
    let r = run(&env, &["pull", &p(&c)], false, &[("LARECOMP_DATA_HOME", p(&d))]);
    assert!(r["PULL"].starts_with("failed") && r["PULL"].contains("already has"), "{r:?}"); // (never merged into other data)
    assert!(snapshot(&c) == wc && snapshot(&d) == wd);
    // a new version in another folder (Windows portable: the data folder is the program's): the last one is offered
    assert_eq!(go(&env, &["previous"])["PREV"], ""); // (this is the last one)
    let new_ver = ("LARECOMP_DATA_HOME", p(&sdir.join("new_version")));
    for _ in 0..2 {
        // (an empty folder's start doesn't forget it)
        let prev = run(&env, &["previous"], false, &[(new_ver.0, new_ver.1.clone())])["PREV"].clone();
        if cfg!(windows) {
            assert_eq!(PathBuf::from(&prev), home, "{prev}");
        } else {
            assert_eq!(prev, "");
        }
    }
    populate(&sdir.join("new_version")); // (this folder has data too: alternating between two installs is not asked again)
    assert_eq!(run(&env, &["previous"], false, &[(new_ver.0, new_ver.1.clone())])["PREV"], "");
    fs::remove_dir_all(sdir.join("new_version")).unwrap();
    fs::rename(&home, sdir.join("home_gone")).unwrap();
    assert_eq!(run(&env, &["previous"], false, &[(new_ver.0, new_ver.1.clone())])["PREV"], "");
}
