//! Shared helpers for the repo tests (the former tools/test_*.py): find the repo root, compile a C/C++ check with the
//! machine's compiler, run it, read sources. std only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

/// The repo root (builder/crates/repotests -> three levels up).
pub fn root() -> PathBuf {
    real(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")).expect("repo root")
}

/// `canonicalize` as the C programs under test write a path: Windows' answer starts with `\\?\`, which most of its
/// own calls take only with backslashes, and which no player's path has.
pub fn real(path: &Path) -> std::io::Result<PathBuf> {
    let full = path.canonicalize()?;
    Ok(match full.to_str().and_then(|s| s.strip_prefix(r"\\?\")) {
        Some(plain) if plain.as_bytes().get(1) == Some(&b':') => PathBuf::from(plain),
        _ => full,
    })
}

/// Text of a repo file (lossy UTF-8, like Python's errors="replace").
pub fn read(rel: &str) -> String {
    let path = root().join(rel);
    String::from_utf8_lossy(&fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))).into_owned()
}

/// `$VAR` split on whitespace, or `default`.
fn env_words(var: &str, default: &str) -> Vec<String> {
    std::env::var(var)
        .ok()
        .filter(|v| !v.trim().is_empty())
        .unwrap_or_else(|| default.to_string())
        .split_whitespace()
        .map(str::to_string)
        .collect()
}

/// The C compiler command: `$CC` or clang.
pub fn cc() -> Vec<String> {
    env_words("CC", "clang")
}

/// The C++ compiler command: `$CXX`, else `$CC`, else clang++.
pub fn cxx() -> Vec<String> {
    match std::env::var("CXX").ok().filter(|v| !v.trim().is_empty()) {
        Some(v) => v.split_whitespace().map(str::to_string).collect(),
        None => env_words("CC", "clang++"),
    }
}

pub fn on_path(program: &str) -> bool {
    Command::new(program).arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok()
}

pub fn have_cc() -> bool {
    on_path(&cc()[0])
}

pub fn exe_suffix() -> &'static str {
    if cfg!(windows) {
        ".exe"
    } else {
        ""
    }
}

static COUNTER: AtomicUsize = AtomicUsize::new(0);

/// A fresh empty scratch directory (removed by [`Scratch`]'s drop).
pub struct Scratch(pub PathBuf);
impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("skyward-rt-{tag}-{}-{n}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    pub fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Stdout and stderr of a finished process.
pub struct Ran {
    pub code: Option<i32>,
    pub stdout: String,
    pub stderr: String,
}
impl Ran {
    pub fn both(&self) -> String {
        format!("{}{}", self.stderr, self.stdout)
    }
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}
/// A program's text output: on Windows a C program ends its lines with \r\n.
fn output_text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).replace("\r\n", "\n")
}

impl From<Output> for Ran {
    fn from(o: Output) -> Ran {
        Ran { code: o.status.code(), stdout: output_text(&o.stdout), stderr: output_text(&o.stderr) }
    }
}

/// Compile with `compiler` + `args` (cwd = repo root) into `dir/name`; `Err` carries the compiler's output.
pub fn compile_with(compiler: &[String], dir: &Scratch, name: &str, args: &[&str]) -> Result<PathBuf, String> {
    let exe = dir.path(&format!("{name}{}", exe_suffix()));
    let out = Command::new(&compiler[0])
        .args(&compiler[1..])
        .args(args)
        .arg("-o")
        .arg(&exe)
        .current_dir(root())
        .output()
        .map_err(|e| format!("{}: {e}", compiler[0]))?;
    if out.status.success() {
        Ok(exe)
    } else {
        Err(format!(
            "{} failed:\n{}{}",
            compiler[0],
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        ))
    }
}

/// Compile a C check with `$CC` (cwd = repo root); panics with the compiler output on failure.
pub fn compile(dir: &Scratch, name: &str, args: &[&str]) -> PathBuf {
    compile_with(&cc(), dir, name, args).unwrap_or_else(|e| panic!("{e}"))
}

/// Run `exe` with `args` from the repo root.
pub fn run(exe: &Path, args: &[&str]) -> Ran {
    Command::new(exe).args(args).current_dir(root()).output().expect("run test exe").into()
}

/// Print and check: the exit code is 0 and each `expect` substring is in stderr+stdout.
pub fn expect_ok(label: &str, r: &Ran, expect: &[&str]) {
    let text = r.both();
    print!("{text}");
    assert!(r.ok(), "{label}: exit {:?}\n{text}", r.code);
    for e in expect {
        assert!(text.contains(e), "{label}: output lacks {e:?}:\n{text}");
    }
}

/// The common shape of the former Python tests: compile `cflags` into a scratch exe, run it with `run_args`
/// (an `@SCRATCH` argument is replaced by a fresh scratch folder), exit 0 and the `expect` substrings in the output.
/// Skips (with a message) when there is no C compiler.
pub fn ctest(name: &str, cflags: &[&str], run_args: &[&str], expect: &[&str]) {
    if !have_cc() {
        eprintln!("{name}: SKIP no C compiler ({})", cc()[0]);
        return;
    }
    let dir = Scratch::new(name);
    let exe = compile(&dir, name, cflags);
    let data = dir.path("data");
    fs::create_dir_all(&data).unwrap();
    let data_s = data.to_string_lossy().into_owned();
    let args: Vec<&str> = run_args.iter().map(|a| if *a == "@SCRATCH" { data_s.as_str() } else { *a }).collect();
    expect_ok(name, &run(&exe, &args), expect);
}

// ---------------------------------------------------------------------------------------------------------------
// source slicing and byte fixtures

/// `src[src.index(start) ..]`, panicking with the marker when it is missing (Python's `str.index`).
pub fn from_marker<'a>(src: &'a str, start: &str) -> &'a str {
    &src[src.find(start).unwrap_or_else(|| panic!("marker not found: {start:?}"))..]
}

/// `src[src.index(start) : src.index(end, after start)]` (end excluded).
pub fn between<'a>(src: &'a str, start: &str, end: &str) -> &'a str {
    let i = src.find(start).unwrap_or_else(|| panic!("marker not found: {start:?}"));
    let j = src[i..].find(end).unwrap_or_else(|| panic!("marker not found after {start:?}: {end:?}")) + i;
    &src[i..j]
}

/// Like [`between`] but the end marker is included.
pub fn between_incl<'a>(src: &'a str, start: &str, end: &str) -> &'a str {
    let i = src.find(start).unwrap_or_else(|| panic!("marker not found: {start:?}"));
    let j = src[i..].find(end).unwrap_or_else(|| panic!("marker not found after {start:?}: {end:?}")) + i + end.len();
    &src[i..j]
}

/// A repo file, or its content at git revision `$SKYWARD_TEST_REF` (to reproduce a failure on an older revision).
pub fn read_at_ref(rel: &str) -> String {
    match std::env::var("SKYWARD_TEST_REF").ok().filter(|v| !v.is_empty()) {
        None => read(rel),
        Some(r) => {
            let out = Command::new("git")
                .arg("show")
                .arg(format!("{r}:{rel}"))
                .current_dir(root())
                .output()
                .expect("git show");
            assert!(out.status.success(), "git show {r}:{rel} failed");
            String::from_utf8_lossy(&out.stdout).into_owned()
        }
    }
}

/// Write `text` to `dir/file`, compile it with `$CC` as `cc <before> <file> <after> -o exe`, and return the exe.
pub fn compile_text(dir: &Scratch, file: &str, text: &str, before: &[&str], after: &[&str]) -> PathBuf {
    let src = dir.path(file);
    fs::write(&src, text).unwrap();
    let name = file.trim_end_matches(".cpp").trim_end_matches(".c");
    let src_s = src.to_string_lossy().into_owned();
    let mut args: Vec<&str> = before.to_vec();
    args.push(&src_s);
    args.extend_from_slice(after);
    compile(dir, name, &args)
}

/// Run with extra environment, some variables removed, and a timeout; killed (and failed) past `secs`.
pub fn run_env(exe: &Path, args: &[&str], set: &[(&str, &str)], unset: &[&str], secs: u64) -> Ran {
    let mut cmd = Command::new(exe);
    cmd.args(args).current_dir(root()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for k in unset {
        cmd.env_remove(k);
    }
    for (k, v) in set {
        cmd.env(k, v);
    }
    let child = cmd.spawn().expect("spawn test exe");
    wait_with_timeout(child, secs)
}

pub fn wait_with_timeout(mut child: std::process::Child, secs: u64) -> Ran {
    use std::io::Read;
    let start = std::time::Instant::now();
    let mut out = child.stdout.take().unwrap();
    let mut err = child.stderr.take().unwrap();
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = out.read_to_end(&mut b);
        b
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = err.read_to_end(&mut b);
        b
    });
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break Some(s);
        }
        if start.elapsed().as_secs() >= secs {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    };
    let stdout = output_text(&t_out.join().unwrap());
    let stderr = output_text(&t_err.join().unwrap());
    match status {
        Some(s) => Ran { code: s.code(), stdout, stderr },
        None => panic!("timed out after {secs} s\n{stderr}{stdout}"),
    }
}

/// Little/big-endian writers into a byte buffer at an offset (the buffer must be long enough), like `struct.pack_into`.
pub fn put(buf: &mut [u8], at: usize, bytes: &[u8]) {
    buf[at..at + bytes.len()].copy_from_slice(bytes);
}
pub fn le32(buf: &mut [u8], at: usize, v: u32) {
    put(buf, at, &v.to_le_bytes());
}
pub fn le64(buf: &mut [u8], at: usize, v: u64) {
    put(buf, at, &v.to_le_bytes());
}
pub fn le16(buf: &mut [u8], at: usize, v: u16) {
    put(buf, at, &v.to_le_bytes());
}
pub fn be32(buf: &mut [u8], at: usize, v: u32) {
    put(buf, at, &v.to_be_bytes());
}
/// `bytes(-len(x) % unit)`: zero padding to a multiple of `unit`.
pub fn pad_to(len: usize, unit: usize) -> usize {
    (unit - len % unit) % unit
}

/// CRC-32 (IEEE), as gzip's trailer wants.
pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    !crc
}

/// One gzip member holding `data`, really compressed.
pub fn gzip(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// A zlib stream holding `data`, really compressed.
pub fn zlib(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Raw deflate of `data` (a zip entry's body).
pub fn deflate_raw(data: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// FNV-1a 64 (the shader code hash the runtime uses).
pub fn fnv64(data: &[u8]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for &x in data {
        h = (h ^ x as u64).wrapping_mul(0x100000001B3);
    }
    h
}

/// One entry of a synthetic zip (what Python's `zipfile.writestr` wrote: sizes in the local header, no descriptor).
pub struct ZipEntry<'a> {
    pub name: &'a str,
    pub data: &'a [u8],
    pub deflate: bool,
    /// the unix mode in the high half of the external attributes (0 for none)
    pub unix_mode: u32,
    /// "version made by" system byte: 0 = DOS, 3 = Unix
    pub create_system: u8,
}
impl<'a> ZipEntry<'a> {
    pub fn stored(name: &'a str, data: &'a [u8]) -> Self {
        ZipEntry { name, data, deflate: false, unix_mode: 0o600, create_system: 3 }
    }
    pub fn deflated(name: &'a str, data: &'a [u8]) -> Self {
        ZipEntry { deflate: true, ..Self::stored(name, data) }
    }
}

/// Build a zip archive (standard layout: local header at 30 bytes + name, central directory, end record).
pub fn zip_bytes(entries: &[ZipEntry]) -> Vec<u8> {
    let (mut out, mut central) = (Vec::new(), Vec::new());
    for e in entries {
        let body = if e.deflate { deflate_raw(e.data) } else { e.data.to_vec() };
        let method: u16 = if e.deflate { 8 } else { 0 };
        let crc = crc32(e.data);
        let offset = out.len() as u32;
        let (time, date) = (0u16, 0x21u16); // 1980-01-01 00:00
        out.extend(b"PK\x03\x04");
        out.extend(20u16.to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(method.to_le_bytes());
        out.extend(time.to_le_bytes());
        out.extend(date.to_le_bytes());
        out.extend(crc.to_le_bytes());
        out.extend((body.len() as u32).to_le_bytes());
        out.extend((e.data.len() as u32).to_le_bytes());
        out.extend((e.name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(e.name.as_bytes());
        out.extend(&body);
        central.extend(b"PK\x01\x02");
        central.extend((((e.create_system as u16) << 8) | 20).to_le_bytes());
        central.extend(20u16.to_le_bytes());
        central.extend(0u16.to_le_bytes());
        central.extend(method.to_le_bytes());
        central.extend(time.to_le_bytes());
        central.extend(date.to_le_bytes());
        central.extend(crc.to_le_bytes());
        central.extend((body.len() as u32).to_le_bytes());
        central.extend((e.data.len() as u32).to_le_bytes());
        central.extend((e.name.len() as u16).to_le_bytes());
        central.extend(0u16.to_le_bytes()); // extra
        central.extend(0u16.to_le_bytes()); // comment
        central.extend(0u16.to_le_bytes()); // disk
        central.extend(0u16.to_le_bytes()); // internal attrs
        central.extend((e.unix_mode << 16).to_le_bytes());
        central.extend(offset.to_le_bytes());
        central.extend(e.name.as_bytes());
    }
    let cd_at = out.len() as u32;
    out.extend(&central);
    out.extend(b"PK\x05\x06");
    out.extend(0u16.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(cd_at.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

/// A console-layout RomFS image (header, data from 0x200, dir hash, dirs, file hash, files) of `files`
/// (path -> bytes), as the games' fs service reads it. Few hash buckets, so chains form.
pub fn build_romfs_image(files: &[(&str, &[u8])]) -> Vec<u8> {
    use std::collections::BTreeMap;
    let files: BTreeMap<String, Vec<u8>> = files.iter().map(|(p, d)| (p.to_string(), d.to_vec())).collect();
    let parent_of = |p: &str| p.rsplit_once('/').map(|(a, _)| a.to_string()).unwrap_or_default();
    let last = |p: &str| p.rsplit('/').next().unwrap_or("").to_string();
    let name_hash = |parent: u32, name: &str| {
        let mut h = parent ^ 123456789;
        for c in name.bytes() {
            h = h.rotate_right(5);
            h ^= c as u32;
        }
        h
    };
    let mut dirs: std::collections::BTreeSet<String> = std::iter::once(String::new()).collect();
    for p in files.keys() {
        let parts: Vec<&str> = p.split('/').collect();
        for i in 0..parts.len() - 1 {
            dirs.insert(parts[..=i].join("/"));
        }
    }
    let depth = |d: &String| if d.is_empty() { -1 } else { d.matches('/').count() as i32 };
    let mut order: Vec<String> = dirs.into_iter().collect();
    order.sort_by(|a, b| (depth(a), a).cmp(&(depth(b), b)));
    let (mut dsize, mut doff) = (0usize, BTreeMap::new());
    for d in &order {
        doff.insert(d.clone(), dsize as u32);
        dsize += 0x18 + if d.is_empty() { 0 } else { (last(d).len() + 3) & !3 };
    }
    let (mut data, mut in_data) = (Vec::<u8>::new(), BTreeMap::new());
    for (p, body) in &files {
        while data.len() % 16 != 0 {
            data.push(0);
        }
        in_data.insert(p.clone(), data.len() as u64);
        data.extend_from_slice(body);
    }
    let (mut fsize, mut fo) = (0usize, BTreeMap::new());
    for p in files.keys() {
        fo.insert(p.clone(), fsize as u32);
        fsize += 0x20 + ((last(p).len() + 3) & !3);
    }
    let (nbd, nbf) = (3usize, 3usize);
    let (mut dhash, mut fhash) = (vec![0xFFFF_FFFFu32; nbd], vec![0xFFFF_FFFFu32; nbf]);
    let (mut dmeta, mut fmeta) = (vec![0u8; dsize], vec![0u8; fsize]);
    for d in &order {
        let name = if d.is_empty() { String::new() } else { last(d) };
        let sub: Vec<&String> = order.iter().filter(|x| !x.is_empty() && parent_of(x) == *d).collect();
        let fl: Vec<&String> = files.keys().filter(|p| parent_of(p) == *d).collect();
        let sibs: Vec<&String> = if d.is_empty() {
            vec![]
        } else {
            order.iter().filter(|x| !x.is_empty() && parent_of(x) == parent_of(d)).collect()
        };
        let sib = if !d.is_empty() {
            let i = sibs.iter().position(|x| *x == d).unwrap();
            if i + 1 < sibs.len() {
                doff[sibs[i + 1]]
            } else {
                0xFFFF_FFFF
            }
        } else {
            0xFFFF_FFFF
        };
        let b = if d.is_empty() { 0 } else { name_hash(doff[&parent_of(d)], &name) as usize % nbd };
        let hs = if d.is_empty() { 0xFFFF_FFFF } else { dhash[b] };
        if !d.is_empty() {
            dhash[b] = doff[d];
        }
        let at = doff[d] as usize;
        le32(&mut dmeta, at, if d.is_empty() { 0 } else { doff[&parent_of(d)] });
        le32(&mut dmeta, at + 4, sib);
        le32(&mut dmeta, at + 8, sub.first().map(|s| doff[*s]).unwrap_or(0xFFFF_FFFF));
        le32(&mut dmeta, at + 12, fl.first().map(|p| fo[*p]).unwrap_or(0xFFFF_FFFF));
        le32(&mut dmeta, at + 16, hs);
        le32(&mut dmeta, at + 20, name.len() as u32);
        put(&mut dmeta, at + 0x18, name.as_bytes());
    }
    for p in files.keys() {
        let d = parent_of(p);
        let name = last(p);
        let fl: Vec<&String> = files.keys().filter(|x| parent_of(x) == d).collect();
        let i = fl.iter().position(|x| *x == p).unwrap();
        let sib = if i + 1 < fl.len() { fo[fl[i + 1]] } else { 0xFFFF_FFFF };
        let b = name_hash(doff[&d], &name) as usize % nbf;
        let hs = fhash[b];
        fhash[b] = fo[p];
        let at = fo[p] as usize;
        le32(&mut fmeta, at, doff[&d]);
        le32(&mut fmeta, at + 4, sib);
        le64(&mut fmeta, at + 8, in_data[p]);
        le64(&mut fmeta, at + 16, files[p].len() as u64);
        le32(&mut fmeta, at + 24, hs);
        le32(&mut fmeta, at + 28, name.len() as u32);
        put(&mut fmeta, at + 0x20, name.as_bytes());
    }
    let base = (0x200 + data.len() + 3) & !3;
    let t_dhash = base;
    let t_dmeta = t_dhash + 4 * nbd;
    let t_fhash = t_dmeta + dsize;
    let t_fmeta = t_fhash + 4 * nbf;
    let mut img: Vec<u8> = [
        0x50u64,
        t_dhash as u64,
        4 * nbd as u64,
        t_dmeta as u64,
        dsize as u64,
        t_fhash as u64,
        4 * nbf as u64,
        t_fmeta as u64,
        fsize as u64,
        0x200,
    ]
    .iter()
    .flat_map(|v| v.to_le_bytes())
    .collect();
    img.extend(vec![0u8; 0x200 - 0x50]);
    img.extend(data);
    img.extend(vec![0u8; t_dhash - img.len()]);
    img.extend(dhash.iter().flat_map(|v| v.to_le_bytes()));
    img.extend(dmeta);
    img.extend(fhash.iter().flat_map(|v| v.to_le_bytes()));
    img.extend(fmeta);
    img
}

/// `pkg-config --cflags --libs <pkgs>` split into arguments; `None` when pkg-config or a package is missing.
pub fn pkg_config(pkgs: &[&str]) -> Option<Vec<String>> {
    let out = Command::new("pkg-config").args(["--cflags", "--libs"]).args(pkgs).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).split_whitespace().map(str::to_string).collect())
}

/// `$CC` split, or `default` when unset (the movie tests default to clang++ to compile C with `-x c`).
pub fn cc_or(default: &str) -> Vec<String> {
    env_words("CC", default)
}

/// The hex literal of `#define <name>  0x...ull`-style macros found in `text` (first match whose name is `name`
/// exactly or ends with it, like the former regexes `NAME\s+(0x[0-9a-fA-F]+)ull`).
pub fn define_hex(text: &str, name: &str) -> Option<String> {
    let mut from = 0;
    while let Some(i) = text[from..].find(name) {
        let after = from + i + name.len();
        let rest = &text[after..];
        let trimmed = rest.trim_start();
        if trimmed.len() < rest.len() && trimmed.starts_with("0x") {
            let hex: String = trimmed[2..].chars().take_while(|c| c.is_ascii_hexdigit()).collect();
            if !hex.is_empty() && trimmed[2 + hex.len()..].starts_with("ull") {
                return Some(format!("0x{hex}"));
            }
        }
        from = after;
    }
    None
}

/// Every file under `dir` (relative to the repo root), recursively, not following symlinked folders; `skip` names
/// are not entered (at any depth). Sorted for stable output.
pub fn walk_files(dir: &Path, skip: &[&str]) -> Vec<PathBuf> {
    fn rec(dir: &Path, skip: &[&str], out: &mut Vec<PathBuf>) {
        let Ok(rd) = fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            if skip.contains(&name.as_str()) {
                continue;
            }
            let Ok(t) = e.file_type() else { continue };
            if t.is_dir() {
                rec(&e.path(), skip, out);
            } else {
                out.push(e.path());
            }
        }
    }
    let mut out = Vec::new();
    rec(dir, skip, &mut out);
    out.sort();
    out
}

/// Path relative to the repo root with '/' separators.
pub fn rel(path: &Path) -> String {
    path.strip_prefix(root()).unwrap_or(path).to_string_lossy().replace('\\', "/")
}

/// "windows", "macos" or "linux": the runtime/platform/<name>.c this machine builds against.
pub fn plat() -> &'static str {
    if cfg!(windows) {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

/// The SDL3 compile/link flags (`$DEPS` prefix, else pkg-config, else Homebrew on macOS) plus the platform's own
/// libraries, as the runtime tools that link paths.c need them.
pub fn sdl_and_platform_flags() -> Vec<String> {
    let mut flags: Vec<String> = Vec::new();
    if let Ok(deps) = std::env::var("DEPS") {
        flags = vec![
            format!("-I{deps}/include"),
            format!("-L{deps}/lib"),
            format!("-Wl,-rpath,{deps}/lib"),
            "-lSDL3".into(),
        ];
    } else if let Some(f) = pkg_config(&["sdl3"]) {
        flags = f;
    } else if cfg!(target_os = "macos") {
        let brew = Command::new("brew")
            .arg("--prefix")
            .output()
            .ok()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/opt/homebrew".into());
        flags = vec![format!("-I{brew}/include"), format!("-L{brew}/lib"), "-lSDL3".into()];
    }
    let extra: &[&str] = match plat() {
        "macos" => &["-framework", "CoreFoundation"],
        "linux" => &["-pthread", "-ldl"],
        _ => &[
            "-D_FILE_OFFSET_BITS=64",
            "-D_POSIX_THREAD_SAFE_FUNCTIONS",
            "-D_CRT_RAND_S",
            "-DWIN32_LEAN_AND_MEAN",
            "-DNOMINMAX",
            "-lwinmm",
            "-lole32",
            "-lshell32",
            "-lcomdlg32",
            "-luuid",
            "-ladvapi32",
        ],
    };
    flags.extend(extra.iter().map(|s| s.to_string()));
    flags
}

/// A small deterministic-or-time-seeded generator for fixture bytes (xorshift64*).
pub struct Rng(pub u64);
impl Rng {
    pub fn seeded(seed: u64) -> Rng {
        Rng(seed.max(1))
    }
    pub fn from_time() -> Rng {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        Rng((n ^ ((std::process::id() as u64) << 32)).max(1))
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545F4914F6CDD1D)
    }
    pub fn bytes(&mut self, n: usize) -> Vec<u8> {
        let mut v = Vec::with_capacity(n + 8);
        while v.len() < n {
            v.extend_from_slice(&self.next_u64().to_le_bytes());
        }
        v.truncate(n);
        v
    }
}

/// Lowercase hex sha-256.
pub fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// All regular files under `top` (recursively, not following links) as relative-path -> bytes.
pub fn files_map(top: &Path) -> std::collections::BTreeMap<String, Vec<u8>> {
    walk_files(top, &[])
        .into_iter()
        .map(|p| (p.strip_prefix(top).unwrap().to_string_lossy().replace('\\', "/"), fs::read(&p).unwrap()))
        .collect()
}

/// A valid RGBA8 PNG of `w` x `h` transparent pixels (IHDR, one IDAT, IEND).
pub fn png_bytes(w: u32, h: u32) -> Vec<u8> {
    fn chunk(kind: &[u8], data: &[u8]) -> Vec<u8> {
        let mut c = (data.len() as u32).to_be_bytes().to_vec();
        c.extend_from_slice(kind);
        c.extend_from_slice(data);
        let mut kd = kind.to_vec();
        kd.extend_from_slice(data);
        c.extend(crc32(&kd).to_be_bytes());
        c
    }
    let pixels: Vec<u8> =
        (0..h).flat_map(|_| std::iter::once(0u8).chain(std::iter::repeat_n(0u8, w as usize * 4))).collect();
    let mut ihdr = w.to_be_bytes().to_vec();
    ihdr.extend(h.to_be_bytes());
    ihdr.extend([8, 6, 0, 0, 0]);
    let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
    png.extend(chunk(b"IHDR", &ihdr));
    png.extend(chunk(b"IDAT", &zlib(&pixels)));
    png.extend(chunk(b"IEND", b""));
    png
}

/// Recursively copy a folder (files and folders; symlinks are followed as files).
pub fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(e.file_name());
        if e.path().is_dir() {
            copy_tree(&e.path(), &target);
        } else {
            fs::copy(e.path(), target).unwrap();
        }
    }
}

/// The Rust runtime library (builder/crates/runtime) for this machine, and what a C program links after it (rustc's
/// `--print native-static-libs`). Built in a target dir of its own: no lock shared with the running test.
pub fn rust_runtime_library(scratch: &Scratch) -> (String, &'static [&'static str]) {
    let target = scratch.path("runtime-target");
    let built = Command::new(std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()))
        .args(["build", "-q", "--locked", "-p", "skyward-runtime", "--manifest-path"])
        .arg(root().join("builder/Cargo.toml"))
        .arg("--target-dir")
        .arg(&target)
        .status()
        .expect("run cargo");
    assert!(built.success(), "cargo build -p skyward-runtime");
    let after: &[&str] = if cfg!(windows) {
        &["-lkernel32", "-lntdll", "-luserenv", "-lws2_32", "-ldbghelp", "-lsynchronization"]
    } else if cfg!(target_os = "linux") {
        &["-lgcc_s", "-lutil", "-lrt", "-lpthread", "-lm", "-ldl"]
    } else {
        &["-framework", "Security", "-framework", "CoreFoundation", "-liconv", "-lm"]
    };
    (target.join("debug/libskyward_runtime.a").to_string_lossy().into_owned(), after)
}

/// The game code build's scheduler (runtime/compile_pool.h) to link a test with: runtime/compile_pool.c, or with
/// `LARECOMP_TEST_POOL=rust` the Rust one, which the app has (Makefile RUST_RT).
pub fn compile_pool_object(scratch: &Scratch) -> String {
    if std::env::var_os("LARECOMP_TEST_POOL").is_some_and(|v| v == "rust") {
        return rust_runtime_library(scratch).0;
    }
    let o = scratch.path("compile_pool.o");
    let st = Command::new(&cc()[0])
        .args(&cc()[1..])
        .args(["-std=gnu11", "-fPIC", "-Iruntime", "-c", "runtime/compile_pool.c", "-o"])
        .arg(&o)
        .current_dir(root())
        .status()
        .unwrap();
    assert!(st.success(), "compile runtime/compile_pool.c");
    o.to_string_lossy().into_owned()
}

/// Runs the test `name` of this test program again with the Rust scheduler ([`compile_pool_object`]).
pub fn again_with_the_rust_pool(name: &str) {
    let st = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture"])
        .env("LARECOMP_TEST_POOL", "rust")
        .status()
        .unwrap();
    assert!(st.success(), "{name} with the Rust scheduler: {st}");
}
