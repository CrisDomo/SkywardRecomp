//! What the app knows about its own end (runtime/crash_watch.h).
//!
//! A running app keeps a journal, `<data>/crash/run-<pid>.txt`, and a lock beside it that the system lets go of when the
//! process ends, however it ends. An ordinary exit removes both. So a journal whose lock is free belongs to a run that
//! crashed, was killed or lost power, and its last lines say where: the stage, the last step, the crash itself.
//!
//! The crash helper is a second process of the app, started early, that waits for the first one to end. It shows the
//! message and offers the restart, so the crashing process, whose memory may be broken, only writes a few lines and ends
//! (the way Crashpad and Breakpad split the work).

use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use crate::crash_plan::{repeats, start_loop, GAME, OK, START};

/// How the last runs ended (crash_plan.rs), so that a crash that keeps coming back is seen as one.
const HISTORY: &str = "history.txt";
const HISTORY_LINES: usize = 20;

/// Where the last crashed run's journal is kept, for a bug report.
pub const LAST: &str = "last-crash.txt";

/// A journal, read back.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Run {
    pub version: String,
    pub log: String,
    pub stage: String,
    pub cheats: String,
    /// The last thing the app said it was about to do.
    pub step: String,
    /// The crash line: signal or exception, address, registers.
    pub crash: String,
    /// The same crash as the game function it was in.
    pub at: String,
    /// What the crashing process wanted the player to read.
    pub say: Vec<String>,
}

/// One `key value` line each; the last one of a key counts, `say` lines add up. A line cut short by the crash (no line
/// end) is still read: half an address is better than none.
pub fn parse(text: &str) -> Run {
    let mut r = Run::default();
    for line in text.lines() {
        let (key, value) = line.split_once(' ').unwrap_or((line, ""));
        let slot = match key {
            "version" => &mut r.version,
            "log" => &mut r.log,
            "stage" => &mut r.stage,
            "cheats" => &mut r.cheats,
            "step" => &mut r.step,
            // (the first crash is the cause: another thread may stumble over the same damage a moment later)
            "crash" if r.crash.is_empty() => &mut r.crash,
            "at" if r.at.is_empty() => &mut r.at,
            "say" => {
                r.say.push(value.to_owned());
                continue;
            }
            _ => continue,
        };
        value.clone_into(slot);
    }
    r
}

impl Run {
    /// One line for the next run's log.
    pub fn line(&self) -> String {
        let mut s = String::new();
        let what =
            if self.crash.is_empty() { "no crash was caught (killed, power loss or a hard stop)" } else { &self.crash };
        let _ = write!(s, "{what}");
        for (name, v) in [
            ("at", &self.at),
            ("stage", &self.stage),
            ("step", &self.step),
            ("cheats", &self.cheats),
            ("version", &self.version),
        ] {
            if !v.is_empty() {
                let _ = write!(s, ", {name} {v}");
            }
        }
        s
    }

    /// The same for the same crash in another run: the function, or what kind of end it was, and what was going on.
    fn place(&self) -> String {
        let what = if self.at.is_empty() { self.crash.split(" fa=").next().unwrap_or_default() } else { &self.at };
        let sep = if self.step.is_empty() { "" } else { ", " };
        one_line(&format!("{what}{sep}{}", self.step))
    }
}

fn one_line(s: &str) -> String {
    s.replace(['\r', '\n', '\t'], " ")
}

/// What Windows says about a process that no handler saw crash. None: it ended by itself or was ended by someone.
fn windows_code(code: u32) -> Option<&'static str> {
    Some(match code {
        0xC000_0005 => "a part of the program (often the graphics driver or an overlay) used memory that isn't there",
        0xC000_0409 => "Windows stopped it for safety (fast fail)",
        0xC000_0374 => "its memory was damaged (heap corruption)",
        0xC000_00FD => "it ran out of stack",
        0xC000_0017 | 0xC000_012D => "Windows ran out of memory",
        0xC000_001D => "the processor doesn't know an instruction it uses",
        c if c >= 0xC000_0000 && c != 0xC000_013A => "Windows reported an error", // (013A: Ctrl+C)
        _ => return None,
    })
}

/// The dialog for a run that ended with its journal left behind. `exit`: the exit code, where the system tells it. None:
/// nothing to say - without a crash line or an error code someone ended the app on purpose (Task Manager, Steam's Stop).
///
/// `before`: how often it crashed the same way already.
pub fn message(run: &Run, exit: Option<u32>, before: usize) -> Option<String> {
    let mut m = words(run, exit)?;
    if before > 0 {
        let _ = write!(
            m,
            "\n\nIt has stopped in the same way {} times now. If you use mods or cheats, try it without them.",
            before + 1
        );
    }
    Some(m)
}

fn words(run: &Run, exit: Option<u32>) -> Option<String> {
    if !run.say.is_empty() {
        return Some(run.say.join("\n"));
    }
    let code = exit.and_then(|c| windows_code(c).map(|w| (c, w)));
    if run.crash.is_empty() && code.is_none() {
        return None;
    }
    let mut s = String::from("SkywardRecomp closed unexpectedly\n\n");
    if let (true, Some((c, why))) = (run.crash.is_empty(), code) {
        let _ = write!(s, "Reason: {why} (code {c:X}).");
        if !run.step.is_empty() {
            let _ = write!(s, " It happened while {}.", run.step);
        }
        s.push(' ');
    }
    s.push_str("Your progress up to your last save or autosave is safe. If it happens again, please report it as a GitHub issue and attach the log file.");
    if !run.log.is_empty() {
        let _ = write!(s, "\n\nLog file:\n{}", run.log);
    }
    Some(s)
}

fn dir(data: &Path) -> PathBuf {
    data.join("crash")
}

fn history(data: &Path) -> String {
    read_journal(&dir(data).join(HISTORY)).unwrap_or_default()
}

fn note_end(data: &Path, kind: &str, version: &str, place: &str) {
    let mut lines: Vec<String> = history(data).lines().map(str::to_owned).collect();
    lines.push(format!("{kind}\t{}\t{}", one_line(version), one_line(place)));
    let old = lines.len().saturating_sub(HISTORY_LINES);
    let _ = fs::write(dir(data).join(HISTORY), lines[old..].join("\n") + "\n");
}

/// An ordinary exit: whatever crashed before, the app can be used.
pub fn note_ok(data: &Path, version: &str) {
    if dir(data).join(HISTORY).exists() {
        note_end(data, OK, version, "");
    }
}

/// How many starts of this version in a row crashed before the game showed anything.
pub fn failed_starts(data: &Path, version: &str) -> usize {
    start_loop(&history(data), &one_line(version))
}

/// How often this run's crash was seen before (this run isn't in the history yet: its successor puts it there).
pub fn seen_before(data: &Path, run: &Run) -> usize {
    repeats(&history(data), &one_line(&run.version), &run.place())
}

/// An end that only the system noticed, for the journal: the crash line the process couldn't write itself.
pub fn exit_line(run: &Run, exit: Option<u32>) -> Option<String> {
    let code = exit.filter(|&c| run.crash.is_empty() && windows_code(c).is_some())?;
    Some(format!("crash exit code {code:X}\n"))
}

/// Reads and puts away the journals of runs that are over. The newest one is returned and kept as [`LAST`]; the crashes
/// go into the history.
pub fn collect(data: &Path) -> Option<Run> {
    let mut found: Vec<(std::time::SystemTime, PathBuf)> = Vec::new();
    for e in fs::read_dir(dir(data)).ok()?.flatten() {
        let path = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("run-") && name.ends_with(".txt")) || !over(&path) {
            continue;
        }
        let when = e.metadata().and_then(|m| m.modified()).unwrap_or(std::time::UNIX_EPOCH);
        found.push((when, path));
    }
    found.sort();
    for (_, path) in &found {
        let run = parse(&read_journal(path).unwrap_or_default());
        if !run.crash.is_empty() {
            note_end(data, if run.stage.is_empty() { START } else { GAME }, &run.version, &run.place());
        }
    }
    let newest = found.pop();
    for (_, old) in found {
        forget(&old);
    }
    let (_, path) = newest?;
    let run = parse(&read_journal(&path).unwrap_or_default());
    let _ = fs::rename(&path, dir(data).join(LAST));
    forget(&path);
    Some(run)
}

/// The journal's owner is gone: its lock can be taken (or never existed).
fn over(journal: &Path) -> bool {
    match OpenOptions::new().write(true).open(lock_path(journal)) {
        Ok(f) => !matches!(f.try_lock(), Err(TryLockError::WouldBlock)),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

fn lock_path(journal: &Path) -> PathBuf {
    journal.with_extension("lock")
}

/// A journal is a few hundred bytes; more is not one.
pub fn read_journal(path: &Path) -> io::Result<String> {
    let mut b = Vec::new();
    File::open(path)?.take(64 << 10).read_to_end(&mut b)?;
    Ok(String::from_utf8_lossy(&b).into_owned())
}

pub fn forget(journal: &Path) {
    let _ = fs::remove_file(journal);
    let _ = fs::remove_file(lock_path(journal));
}

/// This run's journal. The lock lives as long as the value.
pub struct Journal {
    pub path: PathBuf,
    pub file: File,
    _lock: File,
}

pub fn open(data: &Path, pid: u32, version: &str, log: &str) -> io::Result<Journal> {
    fs::create_dir_all(dir(data))?;
    let path = dir(data).join(format!("run-{pid}.txt"));
    let lock = File::create(lock_path(&path))?;
    // (a file system without locks: the run counts as over at once, which only matters while two copies run)
    let _ = lock.try_lock();
    let _ = fs::remove_file(&path); // (an older run with the same process number)
    let mut file = OpenOptions::new().append(true).create(true).open(&path)?;
    let one = |s: &str| s.replace(['\r', '\n'], " ");
    file.write_all(format!("version {}\nlog {}\n", one(version), one(log)).as_bytes())?;
    Ok(Journal { path, file, _lock: lock })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Tmp(PathBuf);
    impl Tmp {
        fn new(name: &str) -> Self {
            let d = std::env::temp_dir().join(format!("skyward-watch-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&d);
            fs::create_dir_all(&d).unwrap();
            Tmp(d)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_journal_reads_back_with_the_last_state_and_the_first_crash() {
        let r = parse("version v1\nlog /x/a b.log\nstage F000\nstage F020\ncheats L\ncheats \ncrash signal 11 fa=0x0\nat f_1+2\ncrash signal 6\nsay Head\nsay \nsay Text\nnonsense\nstep");
        assert_eq!((r.stage.as_str(), r.cheats.as_str(), r.log.as_str()), ("F020", "", "/x/a b.log"));
        assert_eq!((r.crash.as_str(), r.at.as_str()), ("signal 11 fa=0x0", "f_1+2"));
        assert_eq!(message(&r, None, 0).unwrap(), "Head\n\nText");
        assert_eq!(r.line(), "signal 11 fa=0x0, at f_1+2, stage F020, version v1");
    }

    #[test]
    fn an_end_nobody_caught_is_only_a_crash_with_an_error_code() {
        let r = parse("version v1\nstep starting NVIDIA DLSS\n");
        assert_eq!(message(&r, None, 0), None); // Linux: killed
        assert_eq!(message(&r, Some(0), 0), None);
        assert_eq!(message(&r, Some(1), 0), None); // Task Manager
        assert_eq!(message(&r, Some(0xC000_013A), 0), None);
        let m = message(&r, Some(0xC000_0409), 0).unwrap();
        assert!(m.contains("fast fail") && m.contains("C0000409") && m.contains("while starting NVIDIA DLSS"), "{m}");
        // a crash whose text was never written (it died again on the way)
        let m = message(&parse("crash signal 11"), None, 0).unwrap();
        assert!(m.starts_with("SkywardRecomp closed unexpectedly") && !m.contains("Reason"), "{m}");
    }

    #[test]
    fn only_a_run_that_is_over_is_collected_and_only_once() {
        let t = Tmp::new("collect");
        assert_eq!(collect(&t.0), None);
        let mut j = open(&t.0, 7, "v1\nx", "log").unwrap();
        j.file.write_all(b"stage F100\n").unwrap();
        assert_eq!(collect(&t.0), None, "it is still running");
        assert!(j.path.exists());
        drop(j);
        let r = collect(&t.0).unwrap();
        assert_eq!((r.version.as_str(), r.stage.as_str()), ("v1 x", "F100"));
        assert!(dir(&t.0).join(LAST).exists());
        assert_eq!(collect(&t.0), None, "told once");
        assert_eq!(fs::read_dir(dir(&t.0)).unwrap().count(), 1, "killed: nothing for the history");
    }

    #[test]
    fn a_clean_exit_leaves_nothing_and_an_unreadable_journal_is_no_error() {
        let t = Tmp::new("clean");
        let j = open(&t.0, 8, "v", "").unwrap();
        forget(&j.path);
        drop(j);
        assert_eq!(collect(&t.0), None);
        fs::write(dir(&t.0).join("run-9.txt"), [0xff, 0xfe, b'\n', 0]).unwrap();
        assert!(collect(&t.0).unwrap().crash.is_empty());
    }

    fn crashed(t: &Tmp, pid: u32, version: &str, lines: &str) -> Run {
        let mut j = open(&t.0, pid, version, "log").unwrap();
        j.file.write_all(lines.as_bytes()).unwrap();
        drop(j);
        collect(&t.0).unwrap()
    }

    #[test]
    fn three_starts_that_crash_are_a_loop_until_one_ends_well() {
        let t = Tmp::new("loop");
        note_ok(&t.0, "v1");
        assert!(!dir(&t.0).join(HISTORY).exists(), "no crash, no history");
        for n in 1..=3 {
            crashed(&t, n, "v1", "step starting NVIDIA DLSS\ncrash signal 11 fa=0x1 pc=0x2\n");
            assert_eq!(failed_starts(&t.0, "v1"), n as usize);
        }
        assert_eq!(failed_starts(&t.0, "v2"), 0);
        note_ok(&t.0, "v1");
        assert_eq!(failed_starts(&t.0, "v1"), 0);
        for n in 0..50 {
            crashed(&t, n, "v1", "crash signal 11\n");
        }
        assert_eq!(history(&t.0).lines().count(), HISTORY_LINES);
    }

    #[test]
    fn the_same_crash_is_known_again_whatever_its_addresses() {
        let t = Tmp::new("again");
        let one = "stage F020\ncrash signal 11 fa=0x1 pc=0x2\nat f_1+2\n";
        assert_eq!(seen_before(&t.0, &parse(one)), 0);
        let r = crashed(&t, 1, "v1", one);
        assert_eq!((seen_before(&t.0, &r), failed_starts(&t.0, "v1")), (1, 0));
        let other = parse("version v1\nstage F000\ncrash signal 11 fa=0x9 pc=0x8\nat f_1+2\nsay Head\n");
        assert_eq!(seen_before(&t.0, &other), 1);
        let m = message(&other, None, 1).unwrap();
        assert!(m.starts_with("Head\n\nIt has stopped in the same way 2 times now."), "{m}");
        assert_eq!(seen_before(&t.0, &parse("version v1\ncrash signal 11 fa=0x1 pc=0x2\nat f_1+3\n")), 0);
        // Windows ended it, no handler ran: the helper's line makes it a crash like the others
        let r = parse("version v1\nstep starting NVIDIA DLSS\n");
        assert_eq!((exit_line(&r, Some(1)), exit_line(&r, None)), (None, None));
        let line = exit_line(&r, Some(0xC000_0409)).unwrap();
        let r = crashed(&t, 2, "v1", &format!("step starting NVIDIA DLSS\n{line}"));
        assert_eq!(r.place(), "exit code C0000409, starting NVIDIA DLSS");
        assert_eq!(failed_starts(&t.0, "v1"), 1);
    }
}
