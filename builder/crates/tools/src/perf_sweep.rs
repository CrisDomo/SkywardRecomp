//! `skytools perf-sweep run|report|ab <exeA> <exeB> [rooms=8] [rounds=2]`.
//! `run` warps through build/sweep_targets.json in batches (one game instance per batch, fresh scratch save), logs in
//! build/sweep/batch_NN.log; `report` writes the per-room table -> build/sweep/report.txt (rooms under 58 fps or with
//! long frames); `ab <exeA> <exeB> [rooms=8] [rounds=2]` runs A,B,A,B on the first rooms -> build/sweep/ab.txt.
//!
//! Each room gets STEP frames: the first SETTLE frames (load, fade) are ignored, the rest are averaged from the
//! LARECOMP_FPS_INTERVAL=0.5 "[vk]" (or "[metal]") lines (fps, max frame ms, passes, skipped draws) and the
//! "translation failure N/s" lines. LARECOMP_* variables already set reach the game. With LARECOMP_HOTLIST_OUT=<file>
//! every batch writes its own build/sweep/batch_NN.hot and `run` sums them into <file>.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use skyward_extractor::{json_parse, JsonValue};

use crate::json;
use crate::versions;

pub const FIRST: u64 = 2700;
pub const STEP: u64 = 360;
pub const SETTLE: u64 = 150;
pub const BATCH: usize = 40;
const TITLE_INPUT: &str = "400:A:6,520:A:6,900:ZL:8,900:ZR:8,1300:A:6,1600:A:6,1900:A:6,2200:A:6";

fn out_dir() -> PathBuf {
    versions::repo_root().join("build/sweep")
}

fn digits(s: &str) -> Option<(u64, usize)> {
    let n = s.bytes().take_while(u8::is_ascii_digit).count();
    if n == 0 {
        return None;
    }
    s[..n].parse().ok().map(|v| (v, n))
}

fn float_word(s: &str) -> Option<(f64, usize)> {
    let n = s.bytes().take_while(|b| b.is_ascii_digit() || *b == b'.').count();
    if n == 0 {
        return None;
    }
    s[..n].parse().ok().map(|v| (v, n))
}

#[derive(Debug, Clone, PartialEq)]
pub struct Stat {
    pub frame: u64,
    pub fps: f64,
    pub max_ms: u64,
    pub level: String,
    pub draws: u64,
    pub skipped: u64,
    pub passes: u64,
}

/// `[vk] t=... frame N F fps max Mms level L (D draws, S skipped, P passes` at `s`; returns the match length and stat.
fn stat_at(s: &str) -> Option<(usize, Stat)> {
    let tag = ["[vk] t=", "[metal] t="].iter().find_map(|t| s.strip_prefix(t).map(|_| t.len()))?;
    let (_, tn) = float_word(&s[tag..])?;
    let mut i = tag + tn;
    if !s[i..].starts_with(" frame ") {
        return None;
    }
    i += " frame ".len();
    let (frame, n) = digits(&s[i..])?;
    i += n;
    if !s[i..].starts_with(' ') {
        return None;
    }
    i += 1;
    let (fps, n) = float_word(&s[i..])?;
    i += n;
    let lit = " fps max ";
    if !s[i..].starts_with(lit) {
        return None;
    }
    i += lit.len();
    let (max_ms, n) = digits(&s[i..])?;
    i += n;
    let lit = "ms level ";
    if !s[i..].starts_with(lit) {
        return None;
    }
    i += lit.len();
    let lvl_n = s[i..].bytes().take_while(|b| !b.is_ascii_whitespace()).count();
    if lvl_n == 0 {
        return None;
    }
    let level = s[i..i + lvl_n].to_string();
    i += lvl_n;
    let lit = " (";
    if !s[i..].starts_with(lit) {
        return None;
    }
    i += lit.len();
    let (draws, n) = digits(&s[i..])?;
    i += n;
    let lit = " draws, ";
    if !s[i..].starts_with(lit) {
        return None;
    }
    i += lit.len();
    let (skipped, n) = digits(&s[i..])?;
    i += n;
    let lit = " skipped, ";
    if !s[i..].starts_with(lit) {
        return None;
    }
    i += lit.len();
    let (passes, n) = digits(&s[i..])?;
    i += n;
    if !s[i..].starts_with(" passes") {
        return None;
    }
    Some((i, Stat { frame, fps, max_ms, level, draws, skipped, passes }))
}

/// Non-overlapping matches from the left, like `re.findall`: retry one char later after a failed start.
fn scan<T>(text: &str, tags: &[&str], mut at: impl FnMut(&str) -> Option<(usize, T)>) -> Vec<T> {
    let mut out = Vec::new();
    let mut from = 0;
    while let Some((start, tag_len)) =
        tags.iter().filter_map(|t| text[from..].find(t).map(|p| (from + p, t.len()))).min_by_key(|(p, _)| *p)
    {
        let _ = tag_len;
        if let Some((len, value)) = at(&text[start..]) {
            out.push(value);
            from = start + len.max(1);
        } else {
            from = start + 1;
        }
    }
    out
}

/// The `[metal]` / `[vk]` stats lines, in text order.
pub fn parse_stats(text: &str) -> Vec<Stat> {
    scan(text, &["[vk] t=", "[metal] t="], stat_at)
}

fn xlate_at(s: &str) -> Option<(usize, f64)> {
    let rest = s.strip_prefix("translation failure ")?;
    let (v, n) = float_word(rest)?;
    let after = &rest[n..];
    let lit = "/s";
    if !after.starts_with(lit) {
        return None;
    }
    Some(("translation failure ".len() + n + 2, v))
}

/// The largest "draws skipped: translation failure N/s" rate in the log (0.0 without one).
#[cfg(test)]
#[allow(dead_code)] // (kept: parity helper the former test script pinned)
pub fn parse_xlate_skips(text: &str) -> f64 {
    scan(text, &["translation failure "], xlate_at).into_iter().fold(0.0, f64::max)
}

fn compile_at(s: &str) -> Option<(usize, (u64, u64))> {
    let rest = s.strip_prefix("[vk] t=")?;
    let (_, tn) = float_word(rest)?;
    let mut i = 7 + tn;
    let lit = " frame ";
    if !s[i..].starts_with(lit) {
        return None;
    }
    i += lit.len();
    let (frame, n) = digits(&s[i..])?;
    i += n;
    if !s[i..].starts_with(' ') {
        return None;
    }
    i += 1;
    // `.*?compile (\d+)` up to the end of the line (a dot does not cross a newline)
    let line_end = s[i..].find('\n').map_or(s.len(), |p| i + p);
    let mut j = i;
    while let Some(p) = s[j..line_end].find("compile ") {
        let c = j + p + "compile ".len();
        if let Some((count, n)) = digits(&s[c..]) {
            return Some((c + n, (frame, count)));
        }
        j = j + p + 1;
    }
    None
}

fn hot_line(line: &str) -> Option<(u128, u128)> {
    let rest = line.strip_prefix("0x")?;
    let n = rest.bytes().take_while(u8::is_ascii_hexdigit).count();
    if n == 0 {
        return None;
    }
    let addr = u128::from_str_radix(&rest[..n], 16).ok()?;
    let ws = rest[n..].bytes().take_while(u8::is_ascii_whitespace).count();
    if ws == 0 {
        return None;
    }
    let after = &rest[n + ws..];
    let dn = after.bytes().take_while(u8::is_ascii_digit).count();
    if dn == 0 {
        return None;
    }
    if !after[dn..].bytes().all(|b| b.is_ascii_whitespace()) {
        return None;
    }
    let samples: u128 = after[..dn].parse().ok()?;
    Some((addr, samples))
}

/// Hot lists ("0x<guest address> <samples>" lines, one text per game instance) summed per address: the `limit`
/// hottest as lines, highest first. shortcut: each list is already the top of its instance, so the sums are approximate.
pub fn merge_hot(texts: &[String], limit: usize) -> Vec<String> {
    let mut total: BTreeMap<u128, u128> = BTreeMap::new();
    for text in texts {
        for ln in split_lines(text) {
            if let Some((addr, n)) = hot_line(ln) {
                *total.entry(addr).or_insert(0) += n;
            }
        }
    }
    let mut items: Vec<(u128, u128)> = total.into_iter().collect();
    items.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    items.into_iter().take(limit).map(|(a, n)| format!("{a:#x} {n}")).collect()
}

/// Python `str.splitlines()` for the line ends logs use.
fn split_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        match rest.find(['\n', '\r']) {
            Some(p) if rest[p..].starts_with("\r\n") => {
                out.push(&rest[..p]);
                rest = &rest[p + 2..];
            }
            Some(p) => {
                out.push(&rest[..p]);
                rest = &rest[p + 1..];
            }
            None => {
                out.push(rest);
                break;
            }
        }
    }
    out
}

/// directory/batch_*.hot -> dest (one profile of the whole sweep). Returns the number of lines written.
pub fn write_merged_hot(directory: &Path, dest: &Path, limit: usize) -> Result<usize, String> {
    let mut names: Vec<String> = std::fs::read_dir(directory)
        .map_err(|e| format!("{}: {e}", directory.display()))?
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with("batch_") && n.ends_with(".hot"))
        .collect();
    names.sort();
    let mut texts = Vec::new();
    for n in names {
        let bytes = std::fs::read(directory.join(&n)).map_err(|e| format!("{n}: {e}"))?;
        texts.push(String::from_utf8_lossy(&bytes).into_owned());
    }
    let lines = merge_hot(&texts, limit);
    let body: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(dest, body).map_err(|e| format!("{}: {e}", dest.display()))?;
    Ok(lines.len())
}

fn exe_path() -> PathBuf {
    let exe = versions::repo_root().join("build/skywardrecomp");
    if cfg!(windows) {
        PathBuf::from(format!("{}.exe", exe.display()))
    } else {
        exe
    }
}

/// Path with its last extension removed, as os.path.splitext(path)[0].
fn without_extension(path: &str) -> String {
    let (dir, name) = match path.rfind('/') {
        Some(p) => (&path[..=p], &path[p + 1..]),
        None => ("", path),
    };
    match name.rfind('.') {
        Some(p) if p > 0 && name[..p].bytes().any(|b| b != b'.') => format!("{dir}{}", &name[..p]),
        _ => path.to_string(),
    }
}

fn read_lossy(path: &Path) -> String {
    std::fs::read(path).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default()
}

/// One game instance warping through chunk; log gets its output. Returns the index of the crashing target in chunk,
/// or None. LARECOMP_* variables already in the environment pass through (LARECOMP_BINDLESS_LOG=1 ...).
fn run_batch(exe: &Path, chunk: &[Vec<JsonValue>], log: &Path) -> Option<i64> {
    let root = versions::repo_root();
    let warps: Vec<String> = chunk
        .iter()
        .enumerate()
        .map(|(i, t)| {
            format!(
                "{}:{}:{}",
                FIRST + i as u64 * STEP,
                t.first().map(json::py_str).unwrap_or_default(),
                t.get(1).map(json::py_str).unwrap_or_default()
            )
        })
        .collect();
    let _ = Command::new("bash")
        .arg(root.join("tools/fresh_save.sh"))
        .arg("testsave_sweep")
        .current_dir(&root)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    let mut cmd = Command::new(exe);
    cmd.arg("extracted")
        .current_dir(&root)
        .env("LARECOMP_SAVE_DIR", "build/testsave_sweep")
        .env("LARECOMP_INPUT", TITLE_INPUT)
        .env("LARECOMP_WARP_AT", warps.join(","))
        .env("LARECOMP_FPS_INTERVAL", "0.5")
        .env("LARECOMP_WINDOW", "1280x720")
        .env("LARECOMP_NO_LAUNCHER", "1");
    if std::env::var("LARECOMP_HOTLIST_OUT").is_ok_and(|v| !v.is_empty()) {
        cmd.env("LARECOMP_HOTLIST_OUT", format!("{}.hot", without_extension(&log.to_string_lossy())));
    }
    let file = std::fs::File::create(log).map_err(|e| format!("{}: {e}", log.display())).ok();
    let (Some(out), Some(err)) = (file.as_ref(), file.as_ref()) else {
        return None;
    };
    let (out, err) = (out.try_clone().ok(), err.try_clone().ok());
    if let (Some(o), Some(e)) = (out, err) {
        cmd.stdout(o).stderr(e);
    }
    let Ok(mut child) = cmd.spawn() else {
        return None;
    };
    let end = FIRST + chunk.len() as u64 * STEP + 60;
    let limit = Duration::from_secs_f64(end as f64 / 60.0 * 1.6 + 120.0);
    let t0 = Instant::now();
    let mut crashed_at = None;
    while child.try_wait().ok().flatten().is_none() && t0.elapsed() < limit {
        std::thread::sleep(Duration::from_secs(3));
        let text = read_lossy(log);
        if text.contains("FATAL") || text.contains("*** signal") {
            let jumps: Vec<()> = scan(&text, &["jumping to "], |s| {
                let rest = s.strip_prefix("jumping to ")?;
                let a = rest.bytes().take_while(|b| !b.is_ascii_whitespace()).count();
                if a == 0 || !rest[a..].starts_with(" / ") {
                    return None;
                }
                let b = rest[a + 3..].bytes().take_while(|b| !b.is_ascii_whitespace()).count();
                if b == 0 {
                    return None;
                }
                Some(("jumping to ".len() + a + 3 + b, ()))
            });
            crashed_at = Some(jumps.len() as i64 - 1);
            break;
        }
        let tail_start = text.char_indices().rev().nth(3999).map_or(0, |(i, _)| i);
        let fr = scan(&text[tail_start..], &["] t="], |s| {
            let rest = s.strip_prefix("] t=")?;
            let (_, tn) = float_word(rest)?;
            let frame = rest[tn..].strip_prefix(" frame ")?;
            let (v, n) = digits(frame)?;
            Some((3 + tn + 7 + n, v))
        });
        if fr.last().is_some_and(|f| *f >= end) {
            break;
        }
    }
    if child.try_wait().ok().flatten().is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    crashed_at
}

fn load_json(path: &Path) -> Result<JsonValue, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    json_parse(&text).map_err(|e| format!("{}: {e}", path.display()))
}

fn as_pairs(value: &JsonValue) -> Option<Vec<Vec<JsonValue>>> {
    let JsonValue::Array(items) = value else {
        return None;
    };
    let mut out = Vec::new();
    for item in items {
        let JsonValue::Array(pair) = item else {
            return None;
        };
        out.push(pair.clone());
    }
    Some(out)
}

fn key_of(t: &[JsonValue]) -> String {
    format!("{}|{}", json::dumps_default(&JsonValue::Array(t.to_vec())), t.len())
}

/// Warp through all targets; one game instance per batch. A crash (FATAL / signal) ends that instance at once: the
/// crashing target is recorded in crashes.json and the batch resumes from the next target.
pub fn run() -> Result<(), String> {
    let root = versions::repo_root();
    let out = out_dir();
    let targets = as_pairs(&load_json(&root.join("build/sweep_targets.json"))?)
        .ok_or("sweep_targets.json: expected a list of targets")?;
    std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
    let crash_file = out.join("crashes.json");
    let mut crashes = if crash_file.exists() {
        as_pairs(&load_json(&crash_file)?).ok_or("crashes.json: expected a list")?
    } else {
        Vec::new()
    };
    let mut done: BTreeSet<String> = BTreeSet::new();
    for f in std::fs::read_dir(&out).map_err(|e| e.to_string())?.flatten() {
        let name = f.file_name().to_string_lossy().into_owned();
        if name.ends_with(".json") && name.starts_with("batch_") {
            let log = out.join(format!("{}.log", &name[..name.len() - 5]));
            if log.exists() {
                for t in as_pairs(&load_json(&f.path())?).unwrap_or_default() {
                    done.insert(key_of(&t));
                }
            }
        }
    }
    let crash_keys: BTreeSet<String> = crashes.iter().filter(|c| c.len() >= 2).map(|c| key_of(&c[..2])).collect();
    let mut todo: Vec<Vec<JsonValue>> =
        targets.into_iter().filter(|t| !done.contains(&key_of(t)) && !crash_keys.contains(&key_of(t))).collect();
    let mut n = std::fs::read_dir(&out)
        .map_err(|e| e.to_string())?
        .flatten()
        .filter(|e| {
            let s = e.file_name().to_string_lossy().into_owned();
            s.starts_with("batch_") && s.ends_with(".json")
        })
        .count();
    while !todo.is_empty() {
        let len = todo.len().min(BATCH);
        let mut chunk: Vec<Vec<JsonValue>> = todo[..len].to_vec();
        let log = out.join(format!("batch_{n:02}.log"));
        let crashed_at = run_batch(&exe_path(), &chunk, &log);
        match crashed_at {
            Some(ca) if ca >= 0 && (ca as usize) < chunk.len() => {
                let ca = ca as usize;
                let mut entry = chunk[ca].clone();
                entry.push(JsonValue::Str(log.file_name().unwrap_or_default().to_string_lossy().into_owned()));
                crashes.push(entry);
                let body = json::dumps_indent(
                    &JsonValue::Array(crashes.iter().map(|c| JsonValue::Array(c.clone())).collect()),
                    1,
                );
                std::fs::write(&crash_file, body).map_err(|e| e.to_string())?;
                let shown: Vec<JsonValue> = crashes.last().unwrap().iter().take(2).cloned().collect();
                println!("batch {n}: crash at {}", json::py_repr(&JsonValue::Array(shown)));
                chunk.truncate(ca);
                todo = todo[ca + 1..].to_vec();
            }
            _ => todo = todo[len..].to_vec(),
        }
        let body = JsonValue::Array(chunk.iter().map(|c| JsonValue::Array(c.clone())).collect());
        std::fs::write(out.join(format!("batch_{n:02}.json")), json::dumps_default(&body))
            .map_err(|e| e.to_string())?;
        println!("batch {n}: {} rooms measured", chunk.len());
        n += 1;
    }
    if let Some(dest) = std::env::var("LARECOMP_HOTLIST_OUT").ok().filter(|v| !v.is_empty()) {
        let limit = std::env::var("LARECOMP_HOTLIST_N")
            .ok()
            .filter(|v| !v.is_empty())
            .map_or(400, |v| v.parse().unwrap_or(400));
        let count = write_merged_hot(&out, Path::new(&dest), limit)?;
        println!("{count} hot functions -> {dest}");
    }
    Ok(())
}

/// The first stats match anywhere in one line (Python `STATS.search`).
fn first_stat_in(line: &str) -> Option<Stat> {
    parse_stats(line).into_iter().next()
}

/// (frame, rate) for each "translation failure N/s" line, the frame being the last stats line above it.
pub fn xlate_by_frame(text: &str) -> Vec<(u64, f64)> {
    let mut out = Vec::new();
    let mut frame = 0u64;
    for ln in split_lines(text) {
        if let Some(st) = first_stat_in(ln) {
            frame = st.frame;
        }
        if let Some(rate) = scan(ln, &["translation failure "], xlate_at).into_iter().next() {
            out.push((frame, rate));
        }
    }
    out
}

/// One row per room of a batch log: (level, locator, min fps, max frame ms, passes/frame, skipped/frame,
/// translation failures/s, note); the stats are None for a room with no data.
#[derive(Debug, Clone, PartialEq)]
pub struct Row {
    pub lv: String,
    pub loc: String,
    /// (a JSON string formats left-aligned, any other JSON value right-aligned, as Python format does)
    pub lv_str: bool,
    pub loc_str: bool,
    pub fps: Option<f64>,
    pub max_ms: Option<u64>,
    pub passes: Option<f64>,
    pub skipped: Option<f64>,
    pub xlate: Option<f64>,
    pub note: String,
}

fn fmt_field(s: &str, is_str: bool, width: usize) -> String {
    if is_str || s.chars().count() >= width {
        lalign(s, width)
    } else {
        ralign(s, width)
    }
}

fn ralign(s: &str, width: usize) -> String {
    if s.chars().count() >= width {
        s.to_string()
    } else {
        format!("{}{s}", " ".repeat(width - s.chars().count()))
    }
}

fn lalign(s: &str, width: usize) -> String {
    if s.chars().count() >= width {
        s.to_string()
    } else {
        format!("{s}{}", " ".repeat(width - s.chars().count()))
    }
}

pub fn room_rows(text: &str, chunk: &[Vec<JsonValue>]) -> Vec<Row> {
    let stats = parse_stats(text);
    let xl = xlate_by_frame(text);
    let crashed = text.contains("signal ");
    let mut rows = Vec::new();
    for (i, t) in chunk.iter().enumerate() {
        let lv_v = t.first();
        let loc_v = t.get(1);
        let lv = lv_v.map(json::py_str).unwrap_or_default();
        let loc = loc_v.map(json::py_str).unwrap_or_default();
        let (lv_str, loc_str) = (matches!(lv_v, Some(JsonValue::Str(_))), matches!(loc_v, Some(JsonValue::Str(_))));
        let a = FIRST + i as u64 * STEP + SETTLE;
        let b = FIRST + (i as u64 + 1) * STEP - 30;
        let s: Vec<&Stat> = stats.iter().filter(|l| l.frame >= a && l.frame < b).collect();
        if s.is_empty() {
            rows.push(Row {
                lv,
                loc,
                lv_str,
                loc_str,
                fps: None,
                max_ms: None,
                passes: None,
                skipped: None,
                xlate: None,
                note: format!("no data{}", if crashed { " (crash)" } else { "" }),
            });
            continue;
        }
        let frames: f64 = s.iter().map(|l| (l.fps * 0.5).max(1.0)).sum();
        let per = |k: &dyn Fn(&Stat) -> u64| k_sum(&s, k) / frames;
        let level = &s.last().unwrap().level;
        let note = if level == &lv { String::new() } else { format!("(level {level})") };
        rows.push(Row {
            lv,
            loc,
            lv_str,
            loc_str,
            fps: Some(s.iter().map(|l| l.fps).fold(f64::INFINITY, f64::min)),
            max_ms: Some(s.iter().map(|l| l.max_ms).max().unwrap()),
            passes: Some(per(&|l| l.passes)),
            skipped: Some(per(&|l| l.skipped)),
            xlate: Some(xl.iter().filter(|(fr, _)| *fr >= a && *fr < b).map(|(_, r)| *r).fold(0.0, f64::max)),
            note,
        });
    }
    rows
}

fn k_sum(s: &[&Stat], k: &dyn Fn(&Stat) -> u64) -> f64 {
    s.iter().map(|l| k(l) as f64).sum()
}

fn batch_files(out: &Path) -> Vec<usize> {
    let mut n = 0;
    while out.join(format!("batch_{n:02}.json")).exists() {
        n += 1;
    }
    (0..n).collect()
}

pub fn report() -> Result<(), String> {
    let out = out_dir();
    let mut rows: Vec<Row> = Vec::new();
    for n in batch_files(&out) {
        let chunk = as_pairs(&load_json(&out.join(format!("batch_{n:02}.json")))?)
            .ok_or_else(|| format!("batch_{n:02}.json: expected a list"))?;
        let text = read_lossy(&out.join(format!("batch_{n:02}.log")));
        rows.extend(room_rows(&text, &chunk));
    }
    rows.sort_by(|x, y| {
        let kx = (x.fps.is_none(), x.fps.unwrap_or(0.0));
        let ky = (y.fps.is_none(), y.fps.unwrap_or(0.0));
        kx.partial_cmp(&ky).unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut body = format!(
        "{} {} {} {} {} {} {}\n",
        lalign("level", 22),
        lalign("locator", 34),
        ralign("minfps", 6),
        ralign("maxms", 5),
        ralign("passes/f", 8),
        ralign("skip/f", 6),
        ralign("xlate/s", 7)
    );
    for r in &rows {
        match (r.fps, r.max_ms, r.passes, r.skipped, r.xlate) {
            (Some(fps), Some(mx), Some(pa), Some(sk), Some(xs)) => body.push_str(&format!(
                "{} {} {:6.1} {:5} {:8.1} {:6.1} {:7.1} {}\n",
                fmt_field(&r.lv, r.lv_str, 22),
                fmt_field(&r.loc, r.loc_str, 34),
                fps,
                mx,
                pa,
                sk,
                xs,
                r.note
            )),
            _ => body.push_str(&format!(
                "{} {} {}\n",
                fmt_field(&r.lv, r.lv_str, 22),
                fmt_field(&r.loc, r.loc_str, 34),
                r.note
            )),
        }
    }
    std::fs::write(out.join("report.txt"), body).map_err(|e| e.to_string())?;
    let slow = rows.iter().filter(|r| r.fps.is_some_and(|f| f < 58.0 || r.max_ms.unwrap_or(0) > 25)).count();
    let none = rows.iter().filter(|r| r.fps.is_none()).count();
    println!("{} rooms, {slow} slow or hitchy, {none} without data", rows.len());
    Ok(())
}

/// {'level:locator': min fps} per room of one batch log; a room that was still compiling shaders (a "compile N" above
/// 0 in its window) or has no data is left out: its fps measures the cache, not the code.
pub fn room_fps(text: &str, chunk: &[Vec<JsonValue>]) -> BTreeMap<String, f64> {
    let busy: Vec<u64> =
        scan(text, &["[vk] t="], compile_at).into_iter().filter(|(_, c)| *c > 0).map(|(f, _)| f).collect();
    let mut out = BTreeMap::new();
    for (i, r) in room_rows(text, chunk).iter().enumerate() {
        let a = FIRST + i as u64 * STEP + SETTLE;
        let b = FIRST + (i as u64 + 1) * STEP - 30;
        if let Some(fps) = r.fps {
            if !busy.iter().any(|f| *f >= a && *f < b) {
                out.insert(format!("{}:{}", r.lv, r.loc), fps);
            }
        }
    }
    out
}

fn median(vals: &mut [f64]) -> f64 {
    vals.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let n = vals.len();
    if n % 2 == 1 {
        vals[n / 2]
    } else {
        (vals[n / 2 - 1] + vals[n / 2]) / 2.0
    }
}

/// Python `round(x, 1)`: the exact double rounded to one decimal, ties to even.
fn round1(x: f64) -> f64 {
    format!("{x:.1}").parse::<f64>().unwrap()
}

/// runs {'A': [per-run {room: fps}], 'B': [...]} -> [(room, median A, median B, B vs A in %)] by room name; a side
/// with no run of a room gives None.
pub type AbRow = (String, Option<f64>, Option<f64>, Option<f64>);

pub fn ab_summary(runs: &BTreeMap<String, Vec<BTreeMap<String, f64>>>) -> Vec<AbRow> {
    let mut rooms: BTreeSet<String> = BTreeSet::new();
    for side in runs.values() {
        for v in side {
            rooms.extend(v.keys().cloned());
        }
    }
    let med = |side: &str, room: &str| -> Option<f64> {
        let mut vals: Vec<f64> = runs
            .get(side)
            .map(|side_runs| side_runs.iter().filter_map(|v| v.get(room).copied()).collect())
            .unwrap_or_default();
        if vals.is_empty() {
            None
        } else {
            Some(median(&mut vals))
        }
    };
    rooms
        .into_iter()
        .map(|room| {
            let a = med("A", &room);
            let b = med("B", &room);
            let pct = match (a, b) {
                (Some(a), Some(b)) => Some(round1((b - a) / a * 100.0)),
                _ => None,
            };
            (room, a, b, pct)
        })
        .collect()
}

fn fmt_plus7_1(v: f64) -> String {
    format!("{v:+7.1}")
}

/// A/B two builds (copies of build/ with their own exe and game library) on the first rooms of the sweep targets:
/// one warm-up run of each (caches fill, result thrown away), then A,B,A,B... for `rounds` rounds, a fresh save each
/// run. build/sweep/ab.txt gets the median min fps per room (noise floor: run A against a copy of A first).
pub fn ab(exe_a: &str, exe_b: &str, rooms: usize, rounds: usize) -> Result<(), String> {
    let root = versions::repo_root();
    let out = out_dir();
    let mut targets = as_pairs(&load_json(&root.join("build/sweep_targets.json"))?)
        .ok_or("sweep_targets.json: expected a list of targets")?;
    targets.truncate(rooms);
    let chunk = targets;
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let mut runs: BTreeMap<String, Vec<BTreeMap<String, f64>>> = BTreeMap::new();
    runs.insert("A".to_string(), Vec::new());
    runs.insert("B".to_string(), Vec::new());
    for n in 0..2 * (rounds + 1) {
        let side = if n % 2 == 0 { "A" } else { "B" };
        let exe = if side == "A" { exe_a } else { exe_b };
        let log = out.join(format!("ab_{side}_{}.log", n / 2));
        run_batch(Path::new(exe), &chunk, &log);
        if n >= 2 {
            let fps = room_fps(&read_lossy(&log), &chunk);
            runs.get_mut(side).unwrap().push(fps);
        }
    }
    let mut body =
        format!("{} {} {} {}\n", lalign("room", 58), ralign("A fps", 7), ralign("B fps", 7), ralign("B vs A", 8));
    for (room, a, b, pct) in ab_summary(&runs) {
        let (sa, sb) = (
            a.map_or("None".to_string(), |v| format!("{v:7.1}")),
            b.map_or("None".to_string(), |v| format!("{v:7.1}")),
        );
        let sp = pct.map_or(String::new(), |p| format!("{}%", fmt_plus7_1(p)));
        body.push_str(&format!("{} {} {} {}\n", lalign(&room, 58), ralign(&sa, 7), ralign(&sb, 7), ralign(&sp, 8)));
    }
    std::fs::write(out.join("ab.txt"), &body).map_err(|e| e.to_string())?;
    println!("{body}");
    Ok(())
}

pub fn main(args: &[String]) -> Result<(), String> {
    let cmd = args.first().map_or("run", String::as_str);
    match cmd {
        "ab" => {
            let (Some(a), Some(b)) = (args.get(1), args.get(2)) else {
                return Err("ab needs <exeA> <exeB>".to_string());
            };
            let rooms = args.get(3).map_or(Ok(8), |v| v.parse::<usize>().map_err(|e| format!("rooms: {e}")))?;
            let rounds = args.get(4).map_or(Ok(2), |v| v.parse::<usize>().map_err(|e| format!("rounds: {e}")))?;
            ab(a, b, rooms, rounds)
        }
        "run" => run(),
        "report" => report(),
        other => Err(format!("unknown command {other:?} (want run|report|ab)")),
    }
}
