//! `skytools mods-verify`: puts a mod the developer has played on the list behind the launcher's "Verified" badge
//! (mods-verified.json, runtime/mods/mods_verified.h).
//!
//! The entry comes from what happened, not from a hand-written line: the mod's own record says which GameBanana file it
//! is, the kept download gives that file's MD5, and a session log must show the mod loaded, played for a while and no
//! crash. Whether it looked right is the developer's to say; running the command says it.
use md5::{Digest, Md5};
use skyward_extractor::{json_parse, JsonValue};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const LIST: &str = "mods-verified.json";
const HEADER: &str = "runtime/mods/mods_verified_data.h";
const MINUTES: u64 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Entry {
    id: u64,
    file: u64,
    name: String,
    md5: String,
    app: String,
    at: u64,
    note: String,
}

/// One boot of the game in a session log: when it read the mods, which ones, how long it ran, and whether it broke.
#[derive(Debug, PartialEq, Eq)]
struct Boot {
    app: String,
    start: u64,
    end: u64,
    mods: Vec<String>,
    crashed: bool,
}

/// `end`: when the log was last written, the end of its last boot.
fn boots(log: &str, end: u64) -> Vec<Boot> {
    let mut out: Vec<Boot> = Vec::new();
    let mut app = String::new();
    for line in log.lines() {
        if let Some(rest) = line.strip_prefix("[info] SkywardRecomp ") {
            app = rest.split(',').next().unwrap_or("").trim_start_matches('v').to_owned();
        } else if let Some(at) = line
            .strip_prefix("[fs] mods: ")
            .and_then(|r| r.split_once(" on, read at "))
            .and_then(|(_, t)| t.trim().parse().ok())
        {
            if let Some(last) = out.last_mut() {
                last.end = at;
            }
            out.push(Boot { app: app.clone(), start: at, end: end.max(at), mods: Vec::new(), crashed: false });
        } else if let (Some(path), Some(boot)) = (line.strip_prefix("[fs] mod: "), out.last_mut()) {
            // "<data>/load/<title id>/<name>/romfs", or with Atmosphere's folders between the name and romfs
            let path = path.trim_end().replace('\\', "/");
            let path = path.strip_suffix("/romfs").unwrap_or(&path);
            let path = path.strip_suffix("/atmosphere/contents/01002DA013484000").unwrap_or(path);
            boot.mods.push(path.rsplit('/').next().unwrap_or(path).to_owned());
        } else if line.starts_with("FATAL") || line.starts_with("[crash]") {
            if let Some(boot) = out.last_mut() {
                boot.crashed = true;
            }
        }
    }
    out
}

/// The boot that proves `name` works: loaded, long enough, no crash; the longest one.
fn evidence<'a>(all: &'a [Boot], name: &str, minutes: u64) -> Result<&'a Boot, String> {
    let with: Vec<&Boot> = all.iter().filter(|b| b.mods.iter().any(|m| m == name)).collect();
    if with.is_empty() {
        return Err(format!("no session log shows {name} loaded: switch it on, start the game and play it first"));
    }
    if let Some(last) = with.iter().max_by_key(|b| b.start) {
        if last.crashed {
            return Err(format!("the latest session with {name} crashed"));
        }
    }
    let best = with.iter().filter(|b| !b.crashed).max_by_key(|b| b.end - b.start).ok_or("every session crashed")?;
    let played = (best.end - best.start) / 60;
    if played < minutes {
        return Err(format!("{name} was played for {played} min at most: it takes {minutes} (--minutes N changes it)"));
    }
    Ok(best)
}

fn str_of(v: &JsonValue, key: &str) -> String {
    v.get(key).and_then(|x| x.as_str()).unwrap_or("").to_owned()
}

fn parse_list(text: &str) -> Result<Vec<Entry>, String> {
    let doc = json_parse(text).map_err(|e| e.to_string())?;
    let Some(JsonValue::Array(items)) = doc.get("mods") else { return Err("no \"mods\" list".into()) };
    let num = |v: &JsonValue, key: &str| v.get(key).and_then(JsonValue::as_u64).ok_or(format!("an entry has no {key}"));
    items
        .iter()
        .map(|v| {
            Ok(Entry {
                id: num(v, "id")?,
                file: num(v, "file")?,
                name: str_of(v, "name"),
                md5: str_of(v, "md5"),
                app: str_of(v, "app"),
                at: num(v, "at")?,
                note: str_of(v, "note"),
            })
        })
        .collect()
}

/// One line per mod, so a change to the list reads as one line in a diff.
fn list_text(entries: &[Entry], updated: u64) -> String {
    let q = |s: &str| skyward_extractor::json_dumps_compact(&JsonValue::Str(s.to_owned()));
    let rows: Vec<String> = entries
        .iter()
        .map(|e| {
            format!(
                "  {{\"id\": {}, \"file\": {}, \"name\": {}, \"md5\": {}, \"app\": {}, \"at\": {}, \"note\": {}}}",
                e.id,
                e.file,
                q(&e.name),
                q(&e.md5),
                q(&e.app),
                e.at,
                q(&e.note)
            )
        })
        .collect();
    let body = if rows.is_empty() { String::new() } else { format!("\n{}\n", rows.join(",\n")) };
    format!("{{\"format\": 1, \"updated\": {updated}, \"mods\": [{body}]}}\n")
}

/// The copy the app ships: the list as a C string.
fn header_text(list: &str) -> String {
    let mut out = String::from(
        "// Written by `skytools mods-verify` from mods-verified.json: the copy the app ships (mods_verified.c).\n\
         #pragma once\nstatic const char kModsVerified[] =",
    );
    for line in list.lines() {
        out.push_str(&format!("\n    \"{}\\n\"", line.replace('\\', "\\\\").replace('"', "\\\"")));
    }
    out + ";\n"
}

fn read(p: &Path) -> Result<String, String> {
    fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn save(repo: &Path, entries: &mut [Entry], updated: u64) -> Result<(), String> {
    entries.sort_by_key(|e| (e.id, e.file));
    let list = list_text(entries, updated);
    for (rel, text) in [(LIST, list.clone()), (HEADER, header_text(&list))] {
        let p = repo.join(rel);
        fs::write(&p, text).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    Ok(())
}

/// The record of an installed mod (mods/manifests/<name>.txt), found by its folder name, title or GameBanana id.
fn manifest(root: &Path, want: &str) -> Result<Vec<(String, String)>, String> {
    let dir = root.join("mods/manifests");
    let mut found = Vec::new();
    for e in fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))?.flatten() {
        if e.path().extension().is_none_or(|x| x != "txt") {
            continue;
        }
        let kv: Vec<(String, String)> =
            read(&e.path())?.lines().filter_map(|l| l.split_once('=')).map(|(k, v)| (k.into(), v.into())).collect();
        if kv.iter().any(|(k, v)| matches!(k.as_str(), "name" | "title" | "source" | "file") && v == want) {
            found.push(kv);
        }
    }
    match found.len() {
        1 => Ok(found.remove(0)),
        0 => Err(format!("no installed mod is called {want} (mods/manifests in {})", root.display())),
        _ => Err(format!("{want} is installed in several versions: give the folder name")),
    }
}

fn md5_of(path: &Path) -> Result<String, String> {
    let mut f = fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut h = Md5::new();
    std::io::copy(&mut f, &mut h).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

fn verify(root: &Path, want: &str, minutes: u64, note: &str) -> Result<Entry, String> {
    let kv = manifest(root, want)?;
    let get = |key: &str| kv.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone()).unwrap_or_default();
    let (name, id, file) = (get("name"), get("source").parse().unwrap_or(0), get("file").parse().unwrap_or(0));
    if id == 0 || file == 0 {
        return Err(format!("{name} didn't come from GameBanana: other players have no way to get this same file"));
    }
    if get("type") != "1" {
        return Err(format!("{name} is a texture pack: the log doesn't show those, so there is nothing to go by"));
    }
    let kept = root.join(format!("cache/downloads/mods/{id}-{file}/{id}-{file}.arc"));
    let md5 = md5_of(&kept).map_err(|e| format!("the kept download is needed for its checksum: {e}"))?;
    let mut all = Vec::new();
    for e in fs::read_dir(root).map_err(|e| e.to_string())?.flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.starts_with("skywardrecomp") && n.ends_with(".log") {
            let at = e.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok());
            let text = fs::read(e.path()).map_err(|e| e.to_string())?;
            all.extend(boots(&String::from_utf8_lossy(&text), at.map_or(0, |d| d.as_secs())));
        }
    }
    let b = evidence(&all, &name, minutes)?;
    let others: Vec<&str> = b.mods.iter().filter(|m| **m != name).map(String::as_str).collect();
    println!("{name}: played {} min on {}, no crash", (b.end - b.start) / 60, b.app);
    if !others.is_empty() {
        println!("  (together with {}: a file both change came from the one higher up)", others.join(", "));
    }
    Ok(Entry { id, file, name: get("title"), md5, app: b.app.clone(), at: b.end, note: note.to_owned() })
}

pub fn main(args: &[String]) -> Result<(), String> {
    const USAGE: &str =
        "mods-verify <installed name | GameBanana id> [--root DATA] [--minutes N] [--note TEXT] [--repo DIR]\n\
                         mods-verify --remove <file id> [--repo DIR] | --list [--repo DIR]";
    let (mut want, mut remove, mut list) = (None, None, false);
    let (mut minutes, mut note, mut repo) = (MINUTES, String::new(), PathBuf::from("."));
    let mut root = std::env::var_os("LARECOMP_DATA_ROOT").map(PathBuf::from);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = || it.next().cloned().ok_or(format!("{a} needs a value\n{USAGE}"));
        match a.as_str() {
            "--root" => root = Some(value()?.into()),
            "--repo" => repo = value()?.into(),
            "--note" => note = value()?,
            "--minutes" => minutes = value()?.parse().map_err(|_| "--minutes needs a number")?,
            "--remove" => remove = Some(value()?.parse::<u64>().map_err(|_| "--remove needs a file id")?),
            "--list" => list = true,
            s if !s.starts_with('-') && want.is_none() => want = Some(s.to_owned()),
            _ => return Err(format!("usage:\n{USAGE}")),
        }
    }
    let mut entries = parse_list(&read(&repo.join(LIST))?)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_err(|e| e.to_string())?.as_secs();
    if list {
        for e in &entries {
            println!("{} / {}  {}  (v{})", e.id, e.file, e.name, e.app);
        }
        return Ok(());
    }
    if let Some(file) = remove {
        let before = entries.len();
        entries.retain(|e| e.file != file);
        if entries.len() == before {
            return Err(format!("file {file} isn't on the list"));
        }
        return save(&repo, &mut entries, now);
    }
    let want = want.ok_or(format!("usage:\n{USAGE}"))?;
    let root = root
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share/skywardrecomp")))
        .ok_or("--root is needed")?;
    let entry = verify(&root, &want, minutes, &note)?;
    entries.retain(|e| e.file != entry.file);
    println!("verified: {} (file {}, md5 {})", entry.name, entry.file, entry.md5);
    entries.push(entry);
    save(&repo, &mut entries, now)?;
    println!("wrote {LIST} and {HEADER}: players see the badge once this is on the public main branch");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "[info] SkywardRecomp v0.9.1, CachyOS (x86_64)\n\
        [fs] mods: 2 on, read at 1000\n\
        [fs] mod: /d/load/01002DA013484000/7-good/romfs\n\
        [fs] mod: C:\\d\\mods\\8-other\\atmosphere/contents/01002DA013484000/romfs\n\
        [reboot] requested (boot)\n\
        [fs] mods: 1 on, read at 2000\n\
        [fs] mod: /d/load/01002DA013484000/9-bad/romfs\n\
        [crash] the game stopped\n\
        [fs] mods: 0 on, read at 5000\n";

    #[test]
    fn a_log_tells_which_mods_ran_and_for_how_long() {
        let b = boots(LOG, 5060);
        assert_eq!(b.len(), 3);
        assert_eq!((b[0].start, b[0].end, b[0].app.as_str(), b[0].crashed), (1000, 2000, "0.9.1", false));
        assert_eq!(b[0].mods, ["7-good", "8-other"]);
        assert_eq!((b[1].mods.as_slice(), b[1].crashed), (&["9-bad".to_owned()][..], true));
        assert_eq!((b[2].end, b[2].mods.len()), (5060, 0));
    }

    #[test]
    fn no_badge_without_proof() {
        let b = boots(LOG, 5060);
        assert_eq!(evidence(&b, "7-good", 10).unwrap().start, 1000);
        assert!(evidence(&b, "7-good", 20).unwrap_err().contains("16 min at most"));
        assert!(evidence(&b, "9-bad", 1).unwrap_err().contains("crashed"));
        assert!(evidence(&b, "7-goo", 1).unwrap_err().contains("no session log"));
    }

    #[test]
    fn a_crash_after_a_good_session_counts() {
        let log = "[fs] mods: 1 on, read at 1\n[fs] mod: /d/load/01002DA013484000/a/romfs\n\
                   [fs] mods: 1 on, read at 9000\n[fs] mod: /d/load/01002DA013484000/a/romfs\nFATAL: x\n";
        assert!(evidence(&boots(log, 9001), "a", 10).is_err());
    }

    #[test]
    fn the_list_survives_a_round_trip() {
        let e = Entry {
            id: 7,
            file: 71,
            name: "A \"mod\" \\ é".into(),
            md5: "0".repeat(32),
            app: "0.9.1".into(),
            at: 5,
            note: String::new(),
        };
        let text = list_text(&[e.clone(), e.clone()], 9);
        assert_eq!(parse_list(&text).unwrap(), [e.clone(), e]);
        assert_eq!(parse_list(&list_text(&[], 0)).unwrap(), []);
    }

    /// The shipped copy is the list in the repo (both are written by this command, never by hand).
    #[test]
    fn the_shipped_copy_is_the_list() {
        let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
        let list = read(&repo.join(LIST)).unwrap();
        parse_list(&list).unwrap();
        assert_eq!(read(&repo.join(HEADER)).unwrap(), header_text(&list));
    }
}
