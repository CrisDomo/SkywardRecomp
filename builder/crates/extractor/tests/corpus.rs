//! Frozen-oracle corpus: 20 synthetic packages (plain/encrypted NSP, XCI, NUP, BKTR update
//! pairs, and the refusal shapes) with the exact behaviour the former Python extractor
//! (`tools/extract.py`, deleted) had on them: exit code, stdout lines, output tree hashes
//! (success) or post-failure tree shape (refusal), the fixture DATA dir afterwards, over
//! one to three runs into the same work dir (reuse, stale-purge and tamper paths).
//! See tests/corpus/README.md for how the corpus was produced.

mod common;
use common::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;
use std::process::Command;

const EXEFS_TAMPER: &[u8] = b"corrupted by an interrupted extraction\n\
corrupted by an interrupted extraction\n\
corrupted by an interrupted extraction\n\
corrupted by an interrupted extraction\n\
corrupted by an interrupted extraction\n\
corrupted by an interrupted extraction\n\
corrupted by an interrupted extraction\n\
corrupted by an interrupted extraction\n";

struct Case {
    flat: bool,
    success: bool,
    reason: String,
    base: String,
    update: Option<String>,
    keys: Option<String>,
    mtime: u64,
    /// (run number, pass --update, tamper the extracted ExeFS main first)
    runs: Vec<(usize, bool, bool)>,
}

fn parse_case(text: &str) -> Case {
    let mut c = Case {
        flat: false,
        success: false,
        reason: String::new(),
        base: String::new(),
        update: None,
        keys: None,
        mtime: 0,
        runs: vec![],
    };
    for line in text.lines() {
        let (k, v) = line.split_once(' ').unwrap_or((line, ""));
        let opt = |v: &str| if v == "-" { None } else { Some(v.to_string()) };
        match k {
            "flat" => c.flat = v == "1",
            "success" => c.success = v == "1",
            "reason" => c.reason = v.to_string(),
            "base" => c.base = v.to_string(),
            "update" => c.update = opt(v),
            "keys" => c.keys = opt(v),
            "mtime" => c.mtime = v.parse().unwrap(),
            "run" => {
                let f: Vec<&str> = v.split(' ').collect(); // n update U tamper T
                c.runs.push((f[0].parse().unwrap(), f[2] == "1", f[4] == "1"));
            }
            _ => panic!("unknown case line {line:?}"),
        }
    }
    c
}

#[derive(Default)]
struct Golden {
    exit: i32,
    stdout: Vec<String>,
    files: BTreeMap<String, String>,
    shape: BTreeSet<(String, String)>,
    data: BTreeMap<String, String>,
}

fn parse_golden(text: &str) -> Golden {
    let mut g = Golden::default();
    for line in text.lines() {
        let (k, v) = line.split_once(' ').unwrap_or((line, ""));
        match k {
            "exit" => g.exit = v.parse().unwrap(),
            "stdout" => g.stdout.push(v.to_string()),
            "file" | "data" => {
                let (h, p) = v.split_once(' ').unwrap();
                let map = if k == "file" { &mut g.files } else { &mut g.data };
                map.insert(p.to_string(), h.to_string());
            }
            "shape" => {
                let (kind, p) = v.split_once(' ').unwrap();
                g.shape.insert((kind.to_string(), p.to_string()));
            }
            _ => panic!("unknown golden line {line:?}"),
        }
    }
    g
}

fn run_case(name: &str, dir: &Path) -> Vec<String> {
    let case = parse_case(&fs::read_to_string(dir.join("case.txt")).unwrap());
    let tmp = temp_dir(&format!("corpus-{}", name.split('-').next().unwrap()));
    let inputs = tmp.join("inputs");
    let data = tmp.join("data");
    let work = tmp.join("work");
    copy_dir(&dir.join("inputs"), &inputs);
    copy_dir(&dir.join("data"), &data);
    for e in fs::read_dir(&inputs).unwrap() {
        set_mtime(&e.unwrap().path(), case.mtime);
    }
    let token = inputs.to_string_lossy().into_owned();
    let mut problems = Vec::new();
    for &(n, with_update, tamper) in &case.runs {
        let p = |m: String| format!("{name} run {n}: {m}");
        if tamper {
            fs::write(work.join("extracted/exefs/main"), EXEFS_TAMPER).unwrap();
        }
        let mut cmd = Command::new(BIN);
        cmd.env_remove("SKYWARDEXTRACT_CONFIG")
            .env("SKYWARDEXTRACT_DATA", &data)
            .arg("--config")
            .arg(tmp.join("missing.toml"))
            .arg("--base")
            .arg(inputs.join(&case.base))
            .arg("--work")
            .arg(&work);
        if let (true, Some(u)) = (with_update, &case.update) {
            cmd.arg("--update").arg(inputs.join(u));
        }
        if let Some(k) = &case.keys {
            cmd.arg("--keys").arg(inputs.join(k));
        }
        if case.flat {
            cmd.arg("--flat");
        }
        let out = cmd.output().unwrap();
        let g = parse_golden(&fs::read_to_string(dir.join(format!("golden/run{n}.txt"))).unwrap());
        let stdout = String::from_utf8_lossy(&out.stdout).replace(&token, "@IN@");
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        if out.status.code() != Some(g.exit) {
            problems.push(p(format!("exit {:?}, golden {} (stderr {stderr:?})", out.status.code(), g.exit)));
        }
        let lines: Vec<String> = stdout.lines().map(str::to_string).collect();
        if lines != g.stdout {
            problems.push(p(format!("stdout differs:\n  got    {lines:?}\n  golden {:?}", g.stdout)));
        }
        if case.success {
            if !stderr.is_empty() {
                problems.push(p(format!("stderr not empty on success: {stderr:?}")));
            }
            let got = file_hashes(&work, token.as_bytes());
            if got != g.files {
                let keys: BTreeSet<_> = got.keys().chain(g.files.keys()).collect();
                let diff: Vec<_> = keys.into_iter().filter(|k| got.get(*k) != g.files.get(*k)).collect();
                problems.push(p(format!("output tree differs at {diff:?}")));
            }
        } else {
            if !stderr.contains(&case.reason) {
                problems.push(p(format!("stderr lacks reason {:?}: {stderr:?}", case.reason)));
            }
            let shape: BTreeSet<_> =
                walk(&work).into_iter().map(|(rel, d)| ((if d { "dir" } else { "file" }).to_string(), rel)).collect();
            if shape != g.shape {
                problems.push(p(format!(
                    "post-failure shape differs: got-only {:?}, golden-only {:?}",
                    shape.difference(&g.shape).collect::<Vec<_>>(),
                    g.shape.difference(&shape).collect::<Vec<_>>()
                )));
            }
        }
        let got_data = file_hashes(&data, token.as_bytes());
        if got_data != g.data {
            problems.push(p(format!("DATA dir differs afterwards: got {got_data:?}, golden {:?}", g.data)));
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    problems
}

#[test]
fn frozen_oracle_corpus() {
    let mut names: Vec<_> = fs::read_dir(corpus_dir())
        .unwrap()
        .map(|e| e.unwrap())
        .filter(|e| e.file_type().unwrap().is_dir())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(names.len(), 20, "the corpus holds 20 cases, found {names:?}");
    let mut problems = Vec::new();
    for name in &names {
        problems.extend(run_case(name, &corpus_dir().join(name)));
    }
    assert!(problems.is_empty(), "corpus mismatches:\n{}", problems.join("\n"));
}
