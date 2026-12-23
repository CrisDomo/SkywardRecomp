//! Deterministic mutation robustness: every corpus input is truncated, bit-flipped (header
//! area and body) and extended with junk, and the extractor must refuse or succeed but never
//! panic (exit 101), die on a signal (abort/OOM) or hang. Stable-Rust stand-in for cargo-fuzz.

mod common;
use common::*;
use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

static HIST: [AtomicUsize; 4] = [AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0), AtomicUsize::new(0)];

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

fn mutations(data: &[u8], rng: &mut Rng) -> Vec<(String, Vec<u8>)> {
    let n = data.len();
    let mut out = Vec::new();
    for frac in [0usize, 1, 2, 4, 8, 16, 32, 48, 56, 60, 63] {
        out.push((format!("truncate@{}", n * frac / 64), data[..n * frac / 64].to_vec()));
    }
    out.push(("truncate@n-1".into(), data[..n.saturating_sub(1)].to_vec()));
    let head = n.min(0x600);
    for i in 0..48 {
        let pos = (rng.next() as usize) % head;
        let mut m = data.to_vec();
        m[pos] ^= 1 << (rng.next() % 8);
        out.push((format!("flip-head@{pos}#{i}"), m));
    }
    for i in 0..32 {
        let pos = (rng.next() as usize) % n;
        let mut m = data.to_vec();
        m[pos] = (rng.next() & 0xff) as u8;
        out.push((format!("set-body@{pos}#{i}"), m));
    }
    for i in 0..8 {
        // 0xFF / 0x00 saturation of an 8-byte word: provokes huge sizes / offsets / counts
        let pos = (rng.next() as usize) % n.saturating_sub(8).max(1);
        let mut m = data.to_vec();
        let fill = if i % 2 == 0 { 0xff } else { 0x00 };
        for b in m.iter_mut().skip(pos).take(8) {
            *b = fill;
        }
        out.push((format!("word{fill:02x}@{pos}"), m));
    }
    let mut ext = data.to_vec();
    ext.extend_from_slice(&[0xA5; 4096]);
    out.push(("append-junk".into(), ext));
    out
}

fn run_one(tmp: &Path, case_dir: &Path, base_name: &str, mutated: &[u8], label: &str) -> Option<String> {
    let inputs = tmp.join("inputs");
    let _ = fs::remove_dir_all(tmp);
    copy_dir(&case_dir.join("inputs"), &inputs);
    copy_dir(&case_dir.join("data"), &tmp.join("data"));
    fs::write(inputs.join(base_name), mutated).unwrap();
    let case = fs::read_to_string(case_dir.join("case.txt")).unwrap();
    let get = |k: &str| case.lines().find_map(|l| l.strip_prefix(&format!("{k} "))).filter(|v| *v != "-");
    let mut cmd = Command::new(BIN);
    cmd.env_remove("SKYWARDEXTRACT_CONFIG")
        .env("SKYWARDEXTRACT_DATA", tmp.join("data"))
        .arg("--config")
        .arg(tmp.join("none.toml"))
        .arg("--base")
        .arg(inputs.join(base_name))
        .arg("--work")
        .arg(tmp.join("work"))
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    if let Some(u) = get("update").filter(|u| *u != base_name) {
        cmd.arg("--update").arg(inputs.join(u));
    }
    if let Some(k) = get("keys") {
        cmd.arg("--keys").arg(inputs.join(k));
    }
    if get("flat") == Some("1") {
        cmd.arg("--flat");
    }
    let mut child = cmd.spawn().unwrap();
    let start = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        if start.elapsed() > Duration::from_secs(60) {
            let _ = child.kill();
            return Some(format!("{label}: hang (>60s)"));
        }
        std::thread::sleep(Duration::from_millis(2));
    };
    let mut stderr = String::new();
    if let Some(mut e) = child.stderr.take() {
        use std::io::Read;
        let _ = e.read_to_string(&mut stderr);
    }
    match status.code() {
        Some(c)
            if {
                HIST[(c as usize).min(3)].fetch_add(1, Ordering::Relaxed);
                false
            } =>
        {
            None
        }
        Some(0) | Some(1) | Some(2) if !stderr.contains("panicked") => None,
        other => Some(format!("{label}: exit {other:?}: {}", stderr.lines().next().unwrap_or(""))),
    }
}

#[test]
fn mutated_inputs_never_panic_or_hang() {
    let mut problems = Vec::new();
    let mut runs = 0usize;
    let mut seen = std::collections::BTreeSet::new();
    let mut names: Vec<_> = fs::read_dir(corpus_dir()).unwrap().map(|e| e.unwrap().path()).collect();
    names.sort();
    for case_dir in names.iter().filter(|p| p.is_dir()) {
        let case = fs::read_to_string(case_dir.join("case.txt")).unwrap();
        let base = case.lines().find_map(|l| l.strip_prefix("base ")).unwrap().to_string();
        let bytes = fs::read(case_dir.join("inputs").join(&base)).unwrap();
        // identical fixtures recur across cases: mutate each distinct byte string once
        if !seen.insert(hex_sha256(&bytes)) {
            continue;
        }
        let mut rng = Rng(0x9E37_79B9_7F4A_7C15 ^ bytes.len() as u64);
        let tmp = temp_dir("mut");
        for (label, m) in mutations(&bytes, &mut rng) {
            runs += 1;
            let tag = format!("{}/{base}/{label}", case_dir.file_name().unwrap().to_string_lossy());
            if let Some(p) = run_one(&tmp, case_dir, &base, &m, &tag) {
                problems.push(p);
            }
        }
        let _ = fs::remove_dir_all(&tmp);
    }
    eprintln!(
        "mutation runs: {runs}; exit 0: {}, exit 1: {}, exit 2: {}, other: {}",
        HIST[0].load(Ordering::Relaxed),
        HIST[1].load(Ordering::Relaxed),
        HIST[2].load(Ordering::Relaxed),
        HIST[3].load(Ordering::Relaxed)
    );
    assert!(problems.is_empty(), "{} of {runs} mutations misbehaved:\n{}", problems.len(), problems.join("\n"));
}
