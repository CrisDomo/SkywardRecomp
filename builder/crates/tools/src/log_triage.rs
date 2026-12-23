//! Log triage for GitHub issues: a short summary of the skywardrecomp.log files attached to an issue.
//!
//! .github/workflows/log_triage.yml runs it when an issue is opened / edited or a comment is added. It reads the issue and
//! its comments through the GitHub API, downloads the attached logs (github.com/user-attachments/files/... links whose
//! file name starts with "skywardrecomp", at most MAX_BYTES each), and keeps ONE bot comment per issue up to date with a
//! summary of the newest logs, plus a "log: crash" / "log: device-lost" / "log: ok" label for the newest one.
//!
//! Everything in an issue and in a log is untrusted data: it is only ever parsed here, never run or handed to a shell.
//! Excerpts quoted in the comment are cut short, put in code spans, and have file paths reduced to their last part.
//! HTTP goes through `curl` (arguments only, never a shell); the token travels in a private header file, not in argv.
//!
//! usage:
//!   skytools log-triage parse <log>...   print the comment for local log files (no network)
//!   skytools log-triage issue            the workflow: env GITHUB_TOKEN, GITHUB_REPOSITORY, ISSUE_NUMBER,
//!                                        DRY_RUN=1 prints the comment instead of posting it and leaves labels alone

use regex::Regex;
use skyward_extractor::{json_dumps_compact, json_parse, JsonValue};
use std::collections::BTreeSet;
use std::io::Write;
use std::process::{Command, Stdio};
use std::sync::OnceLock;

const MARKER: &str = "<!-- skywardrecomp-log-triage -->";
const MAX_BYTES: usize = 20 * 1024 * 1024; // per log
const MAX_LOGS: usize = 3; // newest logs summarised per comment
const LABELS: [(&str, &str, &str, &str); 3] = [
    ("crash", "log: crash", "b60205", "Newest attached log ends in a crash or hang"),
    ("device-lost", "log: device-lost", "d93f0b", "Newest attached log ends with the GPU device lost"),
    ("ok", "log: ok", "0e8a16", "Newest attached log ends with a clean exit"),
];
const REDIRECT_HOSTS: [&str; 1] = ["objects.githubusercontent.com"]; // (where github.com/user-attachments/files/... redirects)

fn rx(cell: &'static OnceLock<Regex>, pat: &str) -> &'static Regex {
    cell.get_or_init(|| Regex::new(pat).unwrap())
}

// ------------------------------------------------------------------ parsing a log

fn is_printable(c: char) -> bool {
    c == ' ' || !(c.is_control() || c.is_whitespace())
}

/// A log excerpt made safe to quote: paths cut to their last part, no backticks / control characters, short.
fn clean(s: &str, n: usize) -> String {
    static WIN: OnceLock<Regex> = OnceLock::new();
    static NIX: OnceLock<Regex> = OnceLock::new();
    let s = rx(&WIN, r#"[A-Za-z]:[\\/][^\s:;,)"']*[\\/]([^\s\\/:;,)"']+)"#).replace_all(s, "$1").into_owned(); // C:\Users\x\...\file
                                                                                                               // /home/x/.../file (a path that does not start inside a word or after a dot)
    let nix = rx(&NIX, r#"/(?:[^\s/:;,)"']+/)+([^\s/:;,)"']+)"#);
    let mut out = String::new();
    let mut last = 0;
    for m in nix.captures_iter(&s) {
        let whole = m.get(0).unwrap();
        let prev = s[..whole.start()].chars().next_back();
        if prev.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '.') {
            continue;
        }
        out.push_str(&s[last..whole.start()]);
        out.push_str(&m[1]);
        last = whole.end();
    }
    out.push_str(&s[last..]);
    let out: String = out.chars().map(|c| if is_printable(c) { c } else { ' ' }).collect::<String>().replace('`', "'");
    let out = out.trim().to_string();
    if out.chars().count() <= n {
        out
    } else {
        format!("{}...", out.chars().take(n.saturating_sub(3)).collect::<String>())
    }
}

fn code(s: &str, n: usize) -> String {
    format!("`{}`", clean(s, n))
}

#[derive(Default, Clone)]
struct Report {
    backend: Option<String>,
    gpu: Option<String>,
    gpus: Vec<String>,
    api: Option<String>,
    driver: Option<String>,
    os: Option<String>,
    cpu: Option<String>,
    build: Option<String>,
    settings: Option<String>,
    swapchain: Option<String>,
    integrated: bool,
    fps: Vec<(f64, f64, i64, String)>,
    slow: Vec<String>,
    notable: Vec<(&'static str, (usize, String))>,
    seed: Option<String>,
    end: &'static str,
    end_line: Option<String>,
    crash_head: Option<String>,
}

fn notable_table() -> &'static Vec<(&'static str, Regex)> {
    static T: OnceLock<Vec<(&'static str, Regex)>> = OnceLock::new();
    T.get_or_init(|| {
        [
            (
                "heap as driver memory failed",
                r"heap as driver memory: .*(fail|not allowed|no way|can't|no cached|would be)",
            ),
            ("heap as driver memory fell back", r"heap as driver memory: .*shared as before"),
            (
                "guest heap imported in chunks (not enough GPU memory for one import)",
                r"\[vk\] guest heap: .*(ran out of memory|imported in chunks)",
            ),
            ("no BC texture formats", r"no BC texture formats"),
            ("GPU device fault", r"\[vk\] device fault"),
            (
                "shaders not found or failed in preparation",
                r"\[shader\] prepared \d+, not found [1-9]|\[shader\] prepared .*\(([1-9]\d*) failed",
            ),
            ("shader translation failed", r"translate failed|pipeline failed|\[shader\] stale program"),
            ("frame pacing switched to the game's 30 fps mode", r"\[pace\] frames don't fit"),
            ("slow shader builds (stutter)", r"\[shader\] slow build"),
            ("Metal command buffer error", r"\[metal\] command buffer error"),
            ("drawable waits (Metal)", r"\[metal\] nextDrawable blocked"),
            ("settings file could not be written", r"\[settings\] cannot write"),
            ("developer overrides (LARECOMP_*) in use", r"\(LARECOMP_[A-Z_]+\)"),
        ]
        .iter()
        .map(|(l, p)| (*l, Regex::new(p).unwrap()))
        .collect()
    })
}

fn parse(text: &str) -> Report {
    static BUILD: OnceLock<Regex> = OnceLock::new();
    let build_re = rx(
        &BUILD,
        r"(?i)LAS[ ._-]?Recomp[ ._-]((?:beta_\d+(?:[._-]\d+)?)|(?:v\d+\.\d+\.\d+)|(?:test-[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*?))(?:-(windows|macos|linux|android)\b|[\\/\s]|$)",
    );
    let re = |p: &str| Regex::new(p).unwrap();
    let (gpu_line, using, driver, metal, swap, pcore, cpu_hz, fps_re, rando_re, ver_re, win_path, fail_neg4) = (
        re(r"^\[vk\] gpu \d+: (.+) \(api ([\d.]+)\)"),
        re(r"^\[vk\] using (.+)"),
        re(r"^\[vk\] device: driver (\S+) \(([^)]*)\)"),
        re(r"^\[metal\] (.+), heap buffer \d+ MB"),
        re(r"^\[vk\] swapchain (\d+x\d+), (\d+) images, (\w+)"),
        re(r"^\[pcore\] CPU (.+?) \((\d+) logical processors"),
        re(r"^\[cpu\] fastest core \S+ \((\d+) MHz\)"),
        re(r"^\[(vk|metal)\] t=([\d.]+) frame (\d+) ([\d.]+) fps max (\d+)ms level (\S+)"),
        re(r#"^\[rando\] seed "([^"]+)" active(?:, seed ID (\S+))?"#),
        re(r"^\[(version|build)\] "),
        re(r"^[A-Za-z]:\\"),
        re(r"failed: -4 \("),
    );
    let lines: Vec<&str> = text.lines().collect();
    let mut r = Report::default();
    let (mut fatal, mut exc): (Option<String>, Option<String>) = (None, None);
    let (mut devlost, mut hang, mut closed) = (false, false, false);
    for (i, ln) in lines.iter().enumerate() {
        let ln = *ln;
        if let Some(p) = ln.strip_prefix("[paths] data: ") {
            r.os = if win_path.is_match(p) {
                Some("Windows")
            } else if p.starts_with("/storage/") {
                Some("Android")
            } else if p.starts_with("/Users/") || p.contains("Library/Application Support") {
                Some("macOS")
            } else if p.starts_with('/') {
                Some("Linux")
            } else {
                None
            }
            .map(String::from);
            if let Some(m) = build_re.captures(p) {
                r.build = Some(format!(
                    "{}{}",
                    &m[1],
                    m.get(2).map(|o| format!(" ({})", o.as_str().to_lowercase())).unwrap_or_default()
                ));
            }
        } else if ln.starts_with("ANDROID:") {
            r.os = Some("Android".into());
        } else if r.build.is_none() && ver_re.is_match(ln) {
            r.build = Some(ln.split_once("] ").unwrap().1.to_string());
        } else if let Some(m) = gpu_line.captures(ln) {
            r.gpus.push(m[1].to_string());
            r.backend = Some("Vulkan".into());
        } else if let Some(m) = using.captures(ln) {
            r.gpu = Some(m[1].to_string());
            r.backend = Some("Vulkan".into());
            for g in &lines[..i] {
                if let Some(mm) = gpu_line.captures(g) {
                    if mm[1] == m[1] {
                        r.api = Some(mm[2].to_string());
                    }
                }
            }
        } else if let Some(m) = driver.captures(ln) {
            r.driver = Some(format!("{} {}", &m[2], &m[1]));
        } else if let Some(m) = metal.captures(ln) {
            r.gpu = Some(m[1].to_string());
            r.backend = Some("Metal".into());
        } else if ln.starts_with("[settings] ") && ln.contains(" GPU: upscaler ") {
            r.settings = Some(ln.split_once(" GPU: ").unwrap().1.to_string());
            r.integrated = ln.starts_with("[settings] integrated");
        } else if let Some(m) = swap.captures(ln) {
            r.swapchain = Some(format!("{}, {}", &m[1], &m[3]));
        } else if let Some(m) = pcore.captures(ln) {
            r.cpu = Some(format!(
                "{} logical processors{}",
                &m[2],
                if m[1].starts_with("hybrid") { ", hybrid" } else { "" }
            ));
        } else if let Some(m) = cpu_hz.captures(ln) {
            r.cpu = Some(format!("fastest core {} MHz", &m[1]));
        } else if let Some(m) = fps_re.captures(ln) {
            r.fps.push((
                m[2].parse().unwrap_or(0.0),
                m[4].parse().unwrap_or(0.0),
                m[5].parse().unwrap_or(0),
                m[6].to_string(),
            ));
        } else if ln.starts_with("[slow]") {
            r.slow.push(ln.to_string());
        } else if ln.starts_with("FATAL: ") && fatal.is_none() {
            fatal = Some(ln[7..].to_string());
            if ln.contains("device lost") || fail_neg4.is_match(ln) {
                devlost = true;
            }
        } else if ln.starts_with("*** ") && exc.is_none() {
            exc = Some(ln[4..].to_string());
        } else if let Some(h) = ln.strip_prefix("[crash] ") {
            r.crash_head = Some(h.to_string());
        } else if ln.starts_with("[vk] last GPU operations before the device loss")
            || ln.contains("VK_ERROR_DEVICE_LOST")
        {
            devlost = true;
        } else if ln.starts_with("[hang] =====") {
            hang = true;
        } else if let Some(m) = rando_re.captures(ln) {
            r.seed = Some(format!(
                "{}{}",
                &m[1],
                m.get(2).map(|id| format!(" (seed ID {})", id.as_str())).unwrap_or_default()
            ));
        } else if ln.trim() == "window closed" {
            closed = true;
        }
        for (label, rx) in notable_table() {
            if rx.is_match(ln) {
                match r.notable.iter_mut().find(|(l, _)| l == label) {
                    Some((_, (n, _))) => *n += 1,
                    None => r.notable.push((label, (1, ln.to_string()))),
                }
            }
        }
    }
    if r.integrated
        || lines.iter().take(200).any(|x| x.contains("integrated GPU") && !x.contains("not an integrated GPU"))
    {
        r.integrated = true;
    }
    if devlost {
        r.end = "device-lost";
        r.end_line = Some(fatal.unwrap_or_else(|| "the GPU device was lost".into()));
    } else if fatal.is_some() || exc.is_some() || r.crash_head.is_some() {
        r.end = "crash";
        r.end_line = fatal.or(exc).or_else(|| r.crash_head.clone());
    } else if hang {
        r.end = "hang";
        r.end_line =
            lines.iter().find(|x| x.starts_with("[hang] =====") && x.trim() != "[hang] =====").map(|x| x.to_string());
    } else if closed {
        r.end = "ok";
    } else {
        r.end = "unknown";
    }
    r
}

fn median(v: &mut [f64]) -> f64 {
    v.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let n = v.len();
    if n % 2 == 1 {
        v[n / 2]
    } else {
        (v[n / 2 - 1] + v[n / 2]) / 2.0
    }
}

fn fps_summary(fps: &[(f64, f64, i64, String)]) -> Option<String> {
    if fps.is_empty() {
        return None;
    }
    let mut vals: Vec<f64> = fps.iter().map(|f| f.1).collect();
    let span = fps.last().unwrap().0 - fps[0].0;
    let worst_ms = fps.iter().map(|f| f.2).max().unwrap();
    let mut by_level: Vec<(String, Vec<f64>)> = Vec::new();
    for (_, f, _, lv) in fps {
        match by_level.iter_mut().find(|(l, _)| l == lv) {
            Some((_, v)) => v.push(*f),
            None => by_level.push((lv.clone(), vec![*f])),
        }
    }
    let mut lows: Vec<(f64, String)> = by_level
        .iter()
        .filter(|(lv, v)| v.len() >= 2 && lv != "-")
        .map(|(lv, v)| (median(&mut v.clone()), lv.clone()))
        .collect();
    lows.sort_by(|a, b| a.partial_cmp(b).unwrap());
    lows.truncate(2);
    let min = vals.iter().cloned().fold(f64::INFINITY, f64::min);
    let mut s = format!(
        "{} samples over {:.0} s: median {:.1} fps, lowest {:.1} fps, longest frame {} ms",
        fps.len(),
        span,
        median(&mut vals),
        min,
        worst_ms
    );
    if by_level.len() > 1 && !lows.is_empty() {
        s.push_str("; slowest areas: ");
        s.push_str(&lows.iter().map(|(f, lv)| format!("{} {:.1} fps", code(lv, 40), f)).collect::<Vec<_>>().join(", "));
    }
    Some(s)
}

fn summarise(r: &Report) -> String {
    static MS: OnceLock<Regex> = OnceLock::new();
    let mut out: Vec<String> = Vec::new();
    out.push(format!(
        "- **Build:** {}",
        r.build.as_deref().map(|b| code(b, 160)).unwrap_or_else(|| "not in the log".into())
    ));
    let mut sysl = vec![r.os.clone().unwrap_or_else(|| "OS not in the log".into())];
    if let Some(c) = &r.cpu {
        sysl.push(c.clone());
    }
    out.push(format!("- **System:** {}", sysl.join(", ")));
    match &r.gpu {
        Some(gpu) => {
            let mut g = code(gpu, 80) + if r.integrated { " (integrated)" } else { "" };
            if let Some(a) = &r.api {
                g += &format!(", Vulkan {a}");
            }
            if let Some(d) = &r.driver {
                g += &format!(", driver {}", code(d, 60));
            }
            if r.gpus.len() > 1 {
                g += &format!(" ({} GPUs found)", r.gpus.len());
            }
            out.push(format!("- **GPU:** {g}"));
        }
        None => out.push("- **GPU:** not in the log".into()),
    }
    out.push(format!("- **Backend:** {}", r.backend.as_deref().unwrap_or("not in the log")));
    if let Some(s) = &r.seed {
        out.push(format!("- **Randomizer seed:** {}", code(s, 120)));
    }
    let mut st = Vec::new();
    if let Some(s) = &r.settings {
        st.push(code(s, 120));
    }
    if let Some(s) = &r.swapchain {
        st.push(format!("window {s}"));
    }
    out.push(format!(
        "- **Graphics settings:** {}",
        if st.is_empty() { "not in the log".to_string() } else { st.join("; ") }
    ));
    let end_line = r.end_line.clone().unwrap_or_default();
    let end = match r.end {
        "ok" => "clean exit (window closed)".to_string(),
        "crash" => format!(
            "crash{}: {}",
            r.crash_head.as_deref().map(|h| format!(" ({})", clean(h, 80))).unwrap_or_default(),
            code(&end_line, 160)
        ),
        "device-lost" => format!("the GPU device was lost: {}", code(&end_line, 160)),
        "hang" => format!(
            "hang (the hang report is in the log){}",
            r.end_line.as_deref().map(|l| format!(": {}", code(l, 160))).unwrap_or_default()
        ),
        _ => {
            "the log stops without an exit line (closed from outside, frozen, or still running when copied)".to_string()
        }
    };
    out.push(format!("- **How the run ended:** {end}"));
    out.push(format!("- **Frame rate:** {}", fps_summary(&r.fps).unwrap_or_else(|| "no frame rate lines".into())));
    if !r.slow.is_empty() {
        let ms = |x: &str| rx(&MS, r"([\d.]+)\s*ms").captures(x).and_then(|m| m[1].parse::<f64>().ok()).unwrap_or(0.0);
        let mut worst = &r.slow[0];
        for s in &r.slow {
            if ms(s) > ms(worst) {
                worst = s;
            }
        }
        out.push(format!("- **Slow frames:** {} `[slow]` lines; worst: {}", r.slow.len(), code(worst, 140)));
    }
    if !r.notable.is_empty() {
        out.push("- **Notable lines:**".into());
        for (label, (n, first)) in &r.notable {
            out.push(format!(
                "  - {label}{}: {}",
                if *n > 1 { format!(" ({n}x)") } else { String::new() },
                code(first, 140)
            ));
        }
    }
    out.join("\n")
}

/// entries: newest first, (source description, parse result or error string)
fn render(entries: &[(String, Result<Report, String>)], total: usize) -> String {
    let mut out: Vec<String> = vec![MARKER.into(),
        "This is an automatic summary of the SkywardRecomp log files attached to this issue. It only reads the logs, so a person will still look at the details.".into(),
        String::new(),
        "For a new report, please attach `skywardrecomp.log` from SkywardRecomp's data folder (it always holds the latest run; `skywardrecomp-backup-*.log` there are the earlier runs).".into()];
    for (k, (src, r)) in entries.iter().enumerate() {
        out.push(String::new());
        out.push(format!("#### {}: {src}", if k == 0 { "Newest log" } else { "Earlier log" }));
        out.push(match r {
            Ok(r) => summarise(r),
            Err(e) => format!("- Could not read this log: {}", clean(e, 120)),
        });
    }
    if total > entries.len() {
        out.push(String::new());
        let n = total - entries.len();
        out.push(format!("({n} earlier log{} on this issue not summarised.)", if n > 1 { "s" } else { "" }));
    }
    out.join("\n") + "\n"
}

fn label_for(end: &str) -> Option<&'static str> {
    match end {
        "crash" | "hang" => Some(LABELS[0].1),
        "device-lost" => Some(LABELS[1].1),
        "ok" => Some(LABELS[2].1),
        _ => None,
    }
}

// ------------------------------------------------------------------ GitHub (through curl)

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn attach_re() -> &'static Regex {
    static R: OnceLock<Regex> = OnceLock::new();
    rx(&R, r"https://github\.com/user-attachments/files/\d+/[A-Za-z0-9._%+-]+")
}

/// skywardrecomp*.log / *.txt attachment links in a body, in order, without repeats
fn attachments(text: &str) -> Vec<String> {
    let (mut seen, mut out) = (BTreeSet::new(), Vec::new());
    for m in attach_re().find_iter(text) {
        let u = m.as_str();
        let name = percent_decode(u.rsplit('/').next().unwrap()).to_lowercase();
        if name.starts_with("skywardrecomp")
            && (name.ends_with(".log") || name.ends_with(".txt"))
            && seen.insert(u.to_string())
        {
            out.push(u.to_string());
        }
    }
    out
}

struct Resp {
    status: u16,
    headers: String,
    body: Vec<u8>,
}

fn curl(
    method: &str,
    url: &str,
    token: Option<&str>,
    body: Option<&str>,
    max_time: u32,
    max_filesize: Option<usize>,
) -> Result<Resp, String> {
    let dir = std::env::temp_dir().join(format!(
        "skytools-triage-{}-{}",
        std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let (hdr_out, body_out, hdr_in) = (dir.join("h.out"), dir.join("b.out"), dir.join("h.in"));
    let mut hin = String::from("User-Agent: skywardrecomp-log-triage\n");
    if let Some(t) = token {
        hin += &format!(
            "Authorization: Bearer {t}\nAccept: application/vnd.github+json\nX-GitHub-Api-Version: 2022-11-28\n"
        );
    }
    if body.is_some() {
        hin += "Content-Type: application/json\n";
    }
    std::fs::write(&hdr_in, hin).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&hdr_in, std::fs::Permissions::from_mode(0o600));
    }
    let mut cmd = Command::new("curl");
    cmd.args(["-sS", "--proto", "=https", "--max-time", &max_time.to_string(), "-X", method, "-D"])
        .arg(&hdr_out)
        .arg("-o")
        .arg(&body_out)
        .arg("-H")
        .arg(format!("@{}", hdr_in.display()));
    if let Some(n) = max_filesize {
        cmd.args(["--max-filesize", &n.to_string()]);
    }
    if body.is_some() {
        cmd.args(["--data-binary", "@-"]);
    }
    cmd.arg(url).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("curl: {e}"))?;
    if let Some(b) = body {
        child.stdin.take().unwrap().write_all(b.as_bytes()).map_err(|e| e.to_string())?;
    } else {
        drop(child.stdin.take());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    let result = (|| {
        if !out.status.success() {
            return Err(format!("curl failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
        }
        let headers = String::from_utf8_lossy(&std::fs::read(&hdr_out).map_err(|e| e.to_string())?).into_owned();
        let status = headers
            .lines()
            .rev()
            .find(|l| l.starts_with("HTTP/"))
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .ok_or("no HTTP status")?;
        Ok(Resp { status, headers, body: std::fs::read(&body_out).unwrap_or_default() })
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

struct Api {
    token: String,
    repo: String,
}
impl Api {
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<JsonValue>,
    ) -> Result<(Option<JsonValue>, String), (u16, String)> {
        let url = if path.starts_with("https://") {
            path.to_string()
        } else {
            format!("https://api.github.com/repos/{}/{path}", self.repo)
        };
        let b = body.map(|v| json_dumps_compact(&v));
        let r = curl(method, &url, Some(&self.token), b.as_deref(), 30, None).map_err(|e| (0, e))?;
        if r.status >= 400 {
            return Err((r.status, String::from_utf8_lossy(&r.body).into_owned()));
        }
        let text = String::from_utf8_lossy(&r.body);
        let json = if text.trim().is_empty() {
            None
        } else {
            Some(json_parse(&text).map_err(|e| (0, format!("bad JSON from the API: {e:?}")))?)
        };
        let link = r
            .headers
            .lines()
            .find(|l| l.to_lowercase().starts_with("link:"))
            .map(|l| l[5..].trim().to_string())
            .unwrap_or_default();
        Ok((json, link))
    }
    fn pages(&self, path: &str) -> Result<Vec<JsonValue>, (u16, String)> {
        static NEXT: OnceLock<Regex> = OnceLock::new();
        let (mut out, mut url) = (Vec::new(), format!("https://api.github.com/repos/{}/{path}", self.repo));
        for _ in 0..50 {
            let (data, link) = self.call("GET", &url, None)?;
            if let Some(JsonValue::Array(items)) = data {
                out.extend(items);
            }
            match rx(&NEXT, r#"<([^>]+)>;\s*rel="next""#).captures(&link) {
                Some(m) => url = m[1].to_string(),
                None => break,
            }
        }
        Ok(out)
    }
}

fn download(url: &str) -> Result<String, String> {
    if !attach_re().find(url).is_some_and(|m| m.start() == 0 && m.end() == url.len()) {
        return Err("not a GitHub attachment link".into());
    }
    // the attachment link redirects once, to a host we know; every other redirect is refused (no token is ever sent)
    let first = curl("GET", url, None, None, 60, Some(MAX_BYTES))?;
    let resp = if (300..400).contains(&first.status) {
        let loc = first
            .headers
            .lines()
            .find(|l| l.to_lowercase().starts_with("location:"))
            .map(|l| l[9..].trim().to_string())
            .ok_or("redirect without a location")?;
        let host = loc.strip_prefix("https://").map(|r| {
            r.split(['/', '?', '#'])
                .next()
                .unwrap_or("")
                .split('@')
                .next_back()
                .unwrap_or("")
                .split(':')
                .next()
                .unwrap_or("")
                .to_lowercase()
        });
        match host {
            Some(h) if REDIRECT_HOSTS.contains(&h.as_str()) => curl("GET", &loc, None, None, 60, Some(MAX_BYTES))?,
            other => return Err(format!("redirect to {} not allowed", other.unwrap_or_default())),
        }
    } else {
        first
    };
    if resp.status >= 400 {
        return Err(format!("HTTP {}", resp.status));
    }
    if resp.body.len() > MAX_BYTES {
        return Err("log larger than 20 MB".into());
    }
    Ok(String::from_utf8_lossy(&resp.body).into_owned())
}

fn s(v: &JsonValue, key: &str) -> String {
    match v.get(key) {
        Some(JsonValue::Str(x)) => x.clone(),
        _ => String::new(),
    }
}

fn run_issue() -> Result<(), String> {
    let token = std::env::var("GITHUB_TOKEN").map_err(|_| "GITHUB_TOKEN is not set")?;
    let repo = std::env::var("GITHUB_REPOSITORY").map_err(|_| "GITHUB_REPOSITORY is not set")?;
    let num = std::env::var("ISSUE_NUMBER").unwrap_or_default();
    if !Regex::new(r"^[1-9]\d{0,6}$").unwrap().is_match(&num) {
        return Err(format!("bad issue number {num:?}"));
    }
    let dry = matches!(std::env::var("DRY_RUN").as_deref(), Ok("1") | Ok("true"));
    let api = Api { token, repo };
    let e = |(c, m): (u16, String)| format!("GitHub API {c}: {m}");
    let (issue, _) = api.call("GET", &format!("issues/{num}"), None).map_err(e)?;
    let issue = issue.ok_or("empty issue response")?;
    if issue.get("pull_request").is_some_and(|v| !matches!(v, JsonValue::Null)) {
        println!("a pull request: skipped");
        return Ok(());
    }
    let comments = api.pages(&format!("issues/{num}/comments?per_page=100")).map_err(e)?;
    let mut found: Vec<(String, String, String)> = attachments(&s(&issue, "body"))
        .into_iter()
        .map(|u| (u, "the issue text".to_string(), s(&issue, "html_url")))
        .collect();
    let mut mine: Option<&JsonValue> = None;
    for c in &comments {
        let user = c.get("user");
        if user.map(|u| s(u, "type")) == Some("Bot".into()) {
            if s(c, "body").contains(MARKER) && user.map(|u| s(u, "login")) == Some("github-actions[bot]".into()) {
                mine = Some(c);
            }
            continue;
        }
        found.extend(attachments(&s(c, "body")).into_iter().map(|u| {
            (u, format!("comment from {}", s(c, "created_at").chars().take(10).collect::<String>()), s(c, "html_url"))
        }));
    }
    if found.is_empty() {
        println!("no skywardrecomp log attached: nothing to do");
        return Ok(());
    }
    let newest: Vec<&(String, String, String)> = found.iter().rev().take(MAX_LOGS).collect();
    let mut entries: Vec<(String, Result<Report, String>)> = Vec::new();
    for (u, where_, link) in newest {
        let name = percent_decode(u.rsplit('/').next().unwrap());
        let src = format!("[{}]({u}) in [{where_}]({link})", clean(&name, 60));
        entries.push((src, download(u).map(|t| parse(&t)))); // (a bad download is reported in the comment, never fatal)
    }
    let body = render(&entries, found.len());
    let label = entries[0].1.as_ref().ok().and_then(|r| label_for(r.end));
    println!("{body}");
    println!(
        "label: {}; existing bot comment: {}",
        label.unwrap_or("(none)"),
        mine.map(|m| s(m, "html_url")).unwrap_or_else(|| "(none)".into())
    );
    if dry {
        println!("dry run: nothing posted");
        if let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY") {
            if let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(path) {
                let _ = writeln!(f, "Dry run for issue #{num} (label: {}):\n\n{body}", label.unwrap_or("none"));
            }
        }
        return Ok(());
    }
    let obj = |k: &str, v: &str| JsonValue::Object(vec![(k.to_string(), JsonValue::Str(v.to_string()))]);
    match mine {
        Some(m) => {
            if s(m, "body") != body {
                api.call(
                    "PATCH",
                    &format!(
                        "issues/comments/{}",
                        match m.get("id") {
                            Some(JsonValue::Int(i)) => i.to_string(),
                            Some(JsonValue::UInt(i)) => i.to_string(),
                            _ => return Err("comment without an id".into()),
                        }
                    ),
                    Some(obj("body", &body)),
                )
                .map_err(e)?;
            }
        }
        None => {
            api.call("POST", &format!("issues/{num}/comments"), Some(obj("body", &body))).map_err(e)?;
        }
    }
    let have: BTreeSet<String> = match issue.get("labels") {
        Some(JsonValue::Array(ls)) => ls.iter().map(|l| s(l, "name")).collect(),
        _ => BTreeSet::new(),
    };
    for (_, name, _, _) in LABELS {
        if have.contains(name) && Some(name) != label {
            api.call("DELETE", &format!("issues/{num}/labels/{}", name.replace(' ', "%20").replace(':', "%3A")), None)
                .map_err(e)?;
        }
    }
    if let Some(l) = label {
        if !have.contains(l) {
            let (_, name, color, desc) = LABELS.iter().find(|v| v.1 == l).unwrap();
            let body = JsonValue::Object(vec![
                ("name".into(), JsonValue::Str(name.to_string())),
                ("color".into(), JsonValue::Str(color.to_string())),
                ("description".into(), JsonValue::Str(desc.to_string())),
            ]);
            match api.call("POST", "labels", Some(body)) {
                Ok(_) => {}
                Err((422, _)) => {}
                Err(x) => return Err(e(x)),
            } // (422: it exists already)
            api.call(
                "POST",
                &format!("issues/{num}/labels"),
                Some(JsonValue::Object(vec![("labels".into(), JsonValue::Array(vec![JsonValue::Str(l.to_string())]))])),
            )
            .map_err(e)?;
        }
    }
    Ok(())
}

pub fn main(args: &[String]) -> Result<(), String> {
    match args.first().map(String::as_str) {
        Some("parse") if args.len() >= 2 => {
            let mut entries = Vec::new();
            for p in args[1..].iter().rev() {
                let text = String::from_utf8_lossy(&std::fs::read(p).map_err(|e| format!("{p}: {e}"))?).into_owned();
                entries.push((
                    std::path::Path::new(p).file_name().unwrap().to_string_lossy().into_owned(),
                    Ok(parse(&text)),
                ));
            }
            let total = entries.len();
            let first_end = entries[0].1.as_ref().map(|r| r.end).unwrap_or("unknown");
            entries.truncate(MAX_LOGS);
            print!("{}", render(&entries, total));
            println!("label: {}", label_for(first_end).unwrap_or("(none)"));
            Ok(())
        }
        Some("issue") if args.len() == 1 => run_issue(),
        _ => Err("usage: skytools log-triage parse <log>... | issue".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "[paths] data: /home/player/.local/share/LAS Recomp v0.8.9 linux/data\n[vk] gpu 0: AMD Radeon RX 6800 (api 1.3.255)\n[vk] using AMD Radeon RX 6800\n\
[vk] device: driver 25.1 (radv)\n[pcore] CPU hybrid 12th (20 logical processors)\n[vk] t=10.5 frame 600 59.9 fps max 30ms level Dungeon\n[vk] t=20.5 frame 1200 61.0 fps max 40ms level Dungeon\n\
[slow] frame 900 74 ms in Dungeon\n[vk] last GPU operations before the device loss\nFATAL: queue submit failed in /home/player/src/x/vk.c\n";

    #[test]
    fn clean_cuts_paths_ticks_and_length() {
        assert_eq!(clean(r"error in C:\Users\x\game\vk.c now", 160), "error in vk.c now");
        assert_eq!(clean("open /home/player/.local/share/log.txt failed", 160), "open log.txt failed");
        assert_eq!(clean("a `tick` here", 160), "a 'tick' here");
        assert_eq!(clean(&"x".repeat(200), 10), format!("{}...", "x".repeat(7)));
        assert_eq!(clean("version 1.2/3 stays", 160), "version 1.2/3 stays"); // (not a path: a word, not a leading slash)
    }

    #[test]
    fn a_device_lost_log_is_summarised_and_labelled() {
        let r = parse(LOG);
        assert_eq!(r.end, "device-lost");
        assert_eq!(r.os.as_deref(), Some("Linux"));
        assert_eq!(r.gpu.as_deref(), Some("AMD Radeon RX 6800"));
        assert_eq!(r.api.as_deref(), Some("1.3.255"));
        assert_eq!(r.cpu.as_deref(), Some("20 logical processors, hybrid"));
        let text = render(&[("skywardrecomp.log".into(), Ok(r.clone()))], 1);
        assert!(
            text.starts_with(MARKER)
                && text.contains("- **GPU:** `AMD Radeon RX 6800`, Vulkan 1.3.255, driver `radv 25.1`"),
            "{text}"
        );
        assert!(text.contains("2 samples over 10 s: median 60.5 fps, lowest 59.9 fps, longest frame 40 ms"), "{text}");
        assert!(text.contains("vk.c") && !text.contains("/home/player/src"), "{text}");
        assert_eq!(label_for(r.end), Some("log: device-lost"));
    }

    #[test]
    fn only_skywardrecomp_log_attachments_are_taken_once() {
        let body = "see https://github.com/user-attachments/files/123/skywardrecomp.log and https://github.com/user-attachments/files/124/other.log \
and again https://github.com/user-attachments/files/123/skywardrecomp.log plus https://github.com/user-attachments/files/125/SkywardRecomp-backup%2D1.txt";
        assert_eq!(
            attachments(body),
            [
                "https://github.com/user-attachments/files/123/skywardrecomp.log",
                "https://github.com/user-attachments/files/125/SkywardRecomp-backup%2D1.txt"
            ]
        );
        assert!(download("https://example.com/evil.log").is_err());
    }
}
