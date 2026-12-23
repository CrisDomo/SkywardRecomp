//! Toolchain provisioning for the Rust builder (spec §7): a pinned
//! `tools.lock`-style manifest is the *only* source of expected hashes
//! (§7.1 — a server-provided hash is never trusted), and
//! [`ensure_toolchain`] downloads the selected archive to a temp area
//! inside the cache, verifies size + SHA-256 against the manifest,
//! unpacks it there, smokes it (`clang --version` + a trivial `.ll`
//! compile, §7.2), and only then atomically renames it into
//! `<cache>/<dest>`. Any failure deletes the temp artifacts; a
//! partially-present version directory is never used or left behind.
//!
//! Manifest format, one archive per line:
//!
//! ```text
//! tool <name> <version> <system> <sha256> <size> <dest> <prefix> <url...>
//! ```
//!
//! - `name`/`version`: tool family and pinned version (e.g. `llvm`,
//!   `19.1.7-r1`).
//! - `system`: the exact target triple the archive serves; selection is
//!   by exact triple only (C5, §7.3). Host = target for player installs;
//!   cross provisioning is only via the `LARECOMP_LL` dev override.
//! - `sha256`/`size`: expected digest and byte length of the archive.
//! - `dest`: destination directory name under the toolchain cache
//!   (single path component; `builder/tools.lock` uses
//!   `<name>-<version>-<system>`).
//! - `prefix`: top-level directory inside the archive to strip on
//!   unpack (`.` strips nothing).
//! - `url...`: one or more download URLs, tried in order. `http(s)://`
//!   is fetched over the network; `file://` URLs and plain local paths
//!   are read from disk (used by tests and offline mirrors).
//!
//! Archives are `.tar.gz` on every platform (the CI repack in
//! `.github/workflows/toolchain.yml` publishes that shape only, so the
//! unpack path is one mechanism everywhere).
//!
//! The cache is keyed by exact target triple (§7.3): ensure checks
//! `<cache>/<dest>/bin/clang[.exe]` before any network use, so a warm
//! cache needs no network at all.

use std::fmt;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::Command as ProcCommand;

use sha2::{Digest, Sha256};

/// One manifest line: a pinned tool archive for one target system.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolEntry {
    pub name: String,
    pub version: String,
    pub system: String,
    pub sha256: String,
    pub size: u64,
    pub dest: String,
    pub prefix: String,
    pub urls: Vec<String>,
}

/// Parsed `tools.lock`.
#[derive(Debug, Clone, Default)]
pub struct Manifest {
    entries: Vec<ToolEntry>,
}

fn valid_token(s: &str) -> bool {
    !s.is_empty()
        && s != "."
        && s != ".."
        && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-' | b'+'))
}

fn parse_line(line: &str, line_no: usize) -> Result<ToolEntry, ToolError> {
    let err = |message: String| ToolError::Parse { line: line_no, message };
    let t: Vec<&str> = line.split_whitespace().collect();
    if t.first() != Some(&"tool") {
        return Err(err(format!("expected `tool ...`, got {line:?}")));
    }
    if t.len() < 9 {
        return Err(err(format!(
            "expected `tool <name> <version> <system> <sha256> <size> <dest> <prefix> <url...>`, got {} field(s)",
            t.len() - 1
        )));
    }
    let (name, version, system) = (t[1], t[2], t[3]);
    for (what, v) in [("name", name), ("version", version), ("system", system)] {
        if !valid_token(v) {
            return Err(err(format!("bad {what} {v:?}")));
        }
    }
    let sha256 = t[4];
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(err(format!("bad sha256 {sha256:?} (want 64 hex chars)")));
    }
    let size: u64 = t[5].parse().map_err(|_| err(format!("bad size {:?} (want decimal bytes)", t[5])))?;
    let dest = t[6];
    if dest.contains(['/', '\\']) || !valid_token(dest) {
        return Err(err(format!("bad dest {dest:?} (want one directory name, no separators)")));
    }
    let prefix = t[7].trim_end_matches('/');
    let prefix_ok =
        prefix == "." || (!prefix.is_empty() && prefix.split('/').all(|c| valid_token(c) && !c.contains('\\')));
    if !prefix_ok {
        return Err(err(format!("bad prefix {:?} (want `.` or a relative directory path)", t[7])));
    }
    Ok(ToolEntry {
        name: name.to_string(),
        version: version.to_string(),
        system: system.to_string(),
        sha256: sha256.to_ascii_lowercase(),
        size,
        dest: dest.to_string(),
        prefix: prefix.to_string(),
        urls: t[8..].iter().map(|s| s.to_string()).collect(),
    })
}

impl Manifest {
    pub fn parse(text: &str) -> Result<Manifest, ToolError> {
        let mut entries: Vec<ToolEntry> = Vec::new();
        for (i, raw) in text.lines().enumerate() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let entry = parse_line(line, i + 1)?;
            if entries
                .iter()
                .any(|e: &ToolEntry| e.name == entry.name && e.version == entry.version && e.system == entry.system)
            {
                return Err(ToolError::Parse {
                    line: i + 1,
                    message: format!("duplicate entry for {} {} {}", entry.name, entry.version, entry.system),
                });
            }
            entries.push(entry);
        }
        Ok(Manifest { entries })
    }

    pub fn load(path: &Path) -> Result<Manifest, ToolError> {
        let text =
            std::fs::read_to_string(path).map_err(|source| ToolError::Io { path: path.to_path_buf(), source })?;
        Manifest::parse(&text).map_err(|e| match e {
            ToolError::Parse { line, message } => {
                ToolError::Parse { line, message: format!("{}: {message}", path.display()) }
            }
            other => other,
        })
    }

    pub fn entries(&self) -> &[ToolEntry] {
        &self.entries
    }

    /// The entry serving `target`, by exact system match. Zero matches
    /// and matches disagreeing on (name, version) are errors — version
    /// selection is exact (§7.3), never a guess.
    pub fn select(&self, target: &str) -> Result<&ToolEntry, ToolError> {
        let mut found: Option<&ToolEntry> = None;
        for e in &self.entries {
            if e.system == target {
                match found {
                    None => found = Some(e),
                    Some(prev) if prev.name == e.name && prev.version == e.version => {}
                    Some(_) => return Err(ToolError::AmbiguousTool { target: target.to_string() }),
                }
            }
        }
        found.ok_or_else(|| ToolError::NoToolForTarget { target: target.to_string() })
    }
}

#[derive(Debug)]
pub enum ToolError {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    Parse {
        line: usize,
        message: String,
    },
    NoToolForTarget {
        target: String,
    },
    AmbiguousTool {
        target: String,
    },
    Download {
        url: String,
        message: String,
    },
    SizeMismatch {
        url: String,
        expected: u64,
        actual: u64,
    },
    /// The manifest is the only source of the expected hash (§7.1).
    ShaMismatch {
        url: String,
        expected: String,
        actual: String,
    },
    Unpack {
        message: String,
    },
    MissingClang {
        dir: PathBuf,
    },
    Smoke {
        message: String,
    },
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ToolError::Io { path, source } => write!(f, "{}: {source}", path.display()),
            ToolError::Parse { line, message } => write!(f, "manifest line {line}: {message}"),
            ToolError::NoToolForTarget { target } => {
                write!(f, "no toolchain in the manifest for target {target:?}")
            }
            ToolError::AmbiguousTool { target } => {
                write!(f, "manifest has conflicting toolchains for target {target:?}")
            }
            ToolError::Download { url, message } => write!(f, "downloading {url}: {message}"),
            ToolError::SizeMismatch { url, expected, actual } => {
                write!(f, "{url}: size {actual}, manifest expects {expected}")
            }
            ToolError::ShaMismatch { url, expected, actual } => {
                write!(f, "{url}: sha256 {actual}, manifest expects {expected}")
            }
            ToolError::Unpack { message } => write!(f, "unpacking toolchain archive: {message}"),
            ToolError::MissingClang { dir } => {
                write!(f, "{}: no bin/clang in unpacked toolchain", dir.display())
            }
            ToolError::Smoke { message } => write!(f, "toolchain smoke test failed: {message}"),
        }
    }
}

impl std::error::Error for ToolError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ToolError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// The clang binary a toolchain dir is expected to contain.
pub fn clang_rel() -> PathBuf {
    if cfg!(windows) {
        Path::new("bin").join("clang.exe")
    } else {
        Path::new("bin").join("clang")
    }
}

/// `<dir>/bin/clang[.exe]` for a toolchain directory.
pub fn installed_clang(dir: &Path) -> PathBuf {
    dir.join(clang_rel())
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut h = Sha256::new();
    h.update(bytes);
    hex(&h.finalize())
}

fn hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

/// Stream `reader` into `dest`, hashing and counting as we go.
fn stream_to_file(url: &str, mut reader: impl Read, dest: &Path) -> Result<(u64, String), ToolError> {
    let mut out = std::fs::File::create(dest).map_err(|source| ToolError::Io { path: dest.to_path_buf(), source })?;
    let mut hasher = Sha256::new();
    let mut total: u64 = 0;
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n =
            reader.read(&mut buf).map_err(|e| ToolError::Download { url: url.to_string(), message: e.to_string() })?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n]).map_err(|source| ToolError::Io { path: dest.to_path_buf(), source })?;
        hasher.update(&buf[..n]);
        total += n as u64;
    }
    out.flush().map_err(|source| ToolError::Io { path: dest.to_path_buf(), source })?;
    Ok((total, hex(&hasher.finalize())))
}

/// `file://` URL (or plain path) -> local path. Percent-encoding is not
/// decoded: manifest local URLs are plain paths (tests, mirrors).
fn local_path(url: &str) -> PathBuf {
    let rest = url
        .strip_prefix("file://localhost/")
        .map(|r| format!("/{r}"))
        .or_else(|| url.strip_prefix("file://").map(|s| s.to_string()))
        .unwrap_or_else(|| url.to_string());
    #[cfg(windows)]
    let rest = {
        // file:///C:/... -> C:/...
        let bytes = rest.as_bytes();
        if bytes.len() > 2 && bytes[0] == b'/' && bytes[2] == b':' {
            rest[1..].to_string()
        } else {
            rest
        }
    };
    PathBuf::from(rest)
}

/// Fetch `url` into `dest` (streaming), returning (size, sha256 hex).
fn fetch(url: &str, dest: &Path) -> Result<(u64, String), ToolError> {
    if let Some(scheme_end) = url.find("://") {
        let scheme = &url[..scheme_end];
        if scheme == "http" || scheme == "https" {
            let mut resp = ureq::get(url)
                .call()
                .map_err(|e| ToolError::Download { url: url.to_string(), message: e.to_string() })?;
            let reader = resp.body_mut().as_reader();
            return stream_to_file(url, reader, dest);
        }
        if scheme != "file" {
            return Err(ToolError::Download {
                url: url.to_string(),
                message: format!("unsupported URL scheme {scheme:?}"),
            });
        }
    }
    let src = local_path(url);
    let file =
        std::fs::File::open(&src).map_err(|e| ToolError::Download { url: url.to_string(), message: e.to_string() })?;
    stream_to_file(url, file, dest)
}

/// Normal components of an archive entry path, rejecting anything that
/// could escape the extraction root.
fn entry_components(path: &Path) -> Result<Vec<String>, ToolError> {
    let mut parts = Vec::new();
    for c in path.components() {
        match c {
            Component::Normal(s) => parts.push(s.to_string_lossy().into_owned()),
            Component::CurDir => {}
            other => {
                return Err(ToolError::Unpack {
                    message: format!("unsafe archive path {:?} ({other:?})", path.display()),
                })
            }
        }
    }
    Ok(parts)
}

/// Refuse to write through a symlinked ancestor inside the extraction
/// root (an archive must not redirect later entries outside itself).
fn check_ancestors(root: &Path, rel: &Path) -> Result<(), ToolError> {
    let mut cur = root.to_path_buf();
    let parent = rel.parent();
    if let Some(parent) = parent {
        for c in parent.components() {
            if let Component::Normal(s) = c {
                cur.push(s);
                if let Ok(md) = std::fs::symlink_metadata(&cur) {
                    if md.file_type().is_symlink() {
                        return Err(ToolError::Unpack {
                            message: format!("entry path traverses symlink {}", cur.display()),
                        });
                    }
                }
            }
        }
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) -> Result<(), ToolError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o7777))
            .map_err(|e| ToolError::Unpack { message: format!("chmod {}: {e}", path.display()) })?;
    }
    #[cfg(not(unix))]
    {
        let _ = (path, mode);
    }
    Ok(())
}

fn header_mode<R: Read>(entry: &tar::Entry<'_, R>) -> Result<u32, ToolError> {
    entry.header().mode().map_err(|e| ToolError::Unpack { message: format!("reading entry mode: {e}") })
}

fn unpack_tar_gz(archive: &Path, root: &Path, prefix: &str) -> Result<(), ToolError> {
    let file = std::fs::File::open(archive)
        .map_err(|e| ToolError::Unpack { message: format!("opening {}: {e}", archive.display()) })?;
    let gz = flate2::read::GzDecoder::new(file);
    let mut tar = tar::Archive::new(gz);
    let prefix_parts: Vec<String> =
        if prefix == "." { Vec::new() } else { prefix.split('/').map(|s| s.to_string()).collect() };
    let entries = tar.entries().map_err(|e| ToolError::Unpack { message: e.to_string() })?;
    for entry in entries {
        let mut entry = entry.map_err(|e| ToolError::Unpack { message: e.to_string() })?;
        let path = entry.path().map_err(|e| ToolError::Unpack { message: e.to_string() })?;
        let parts = entry_components(&path)?;
        let rel_parts: &[String] =
            if parts.len() >= prefix_parts.len() && parts[..prefix_parts.len()] == prefix_parts[..] {
                &parts[prefix_parts.len()..]
            } else if parts == prefix_parts {
                &[]
            } else {
                return Err(ToolError::Unpack {
                    message: format!("archive entry {} is outside prefix {prefix:?}", path.display()),
                });
            };
        if rel_parts.is_empty() {
            continue; // the prefix directory itself
        }
        let rel: PathBuf = rel_parts.iter().collect();
        let dest = root.join(&rel);
        let kind = entry.header().entry_type();
        match kind {
            tar::EntryType::Directory => {
                check_ancestors(root, &rel)?;
                std::fs::create_dir_all(&dest)
                    .map_err(|e| ToolError::Unpack { message: format!("mkdir {}: {e}", dest.display()) })?;
            }
            tar::EntryType::Regular | tar::EntryType::Continuous => {
                check_ancestors(root, &rel)?;
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| ToolError::Unpack { message: format!("mkdir {}: {e}", parent.display()) })?;
                }
                let mut out = std::fs::File::create(&dest)
                    .map_err(|e| ToolError::Unpack { message: format!("create {}: {e}", dest.display()) })?;
                io::copy(&mut entry, &mut out)
                    .map_err(|e| ToolError::Unpack { message: format!("writing {}: {e}", dest.display()) })?;
                out.flush().map_err(|e| ToolError::Unpack { message: format!("writing {}: {e}", dest.display()) })?;
                set_mode(&dest, header_mode(&entry)?)?;
            }
            tar::EntryType::Symlink => {
                #[cfg(unix)]
                {
                    let target = entry
                        .header()
                        .link_name()
                        .map_err(|e| ToolError::Unpack {
                            message: format!("reading symlink target for {}: {e}", path.display()),
                        })?
                        .ok_or_else(|| ToolError::Unpack {
                            message: format!("symlink {} has no target", path.display()),
                        })?;
                    // Lexically resolve the target inside the root.
                    let joined = match rel.parent() {
                        Some(p) => p.join(&target),
                        None => target.to_path_buf(),
                    };
                    let mut norm = PathBuf::new();
                    for c in joined.components() {
                        match c {
                            Component::Normal(s) => norm.push(s),
                            Component::CurDir => {}
                            Component::ParentDir => {
                                if !norm.pop() {
                                    return Err(ToolError::Unpack {
                                        message: format!("symlink {} escapes the archive root", path.display()),
                                    });
                                }
                            }
                            other => {
                                return Err(ToolError::Unpack {
                                    message: format!("symlink {} target is not relative: {other:?}", path.display()),
                                })
                            }
                        }
                    }
                    check_ancestors(root, &rel)?;
                    if let Some(parent) = dest.parent() {
                        std::fs::create_dir_all(parent)
                            .map_err(|e| ToolError::Unpack { message: format!("mkdir {}: {e}", parent.display()) })?;
                    }
                    std::os::unix::fs::symlink(target, &dest)
                        .map_err(|e| ToolError::Unpack { message: format!("symlink {}: {e}", dest.display()) })?;
                }
                #[cfg(not(unix))]
                {
                    // Symlinks are not carried on Windows repacks (the
                    // slim archive contains plain files there).
                }
            }
            tar::EntryType::Link => {
                // Hardlink: materialise as a copy of its (in-archive)
                // target file.
                let target = entry
                    .header()
                    .link_name()
                    .map_err(|e| ToolError::Unpack {
                        message: format!("reading hardlink target for {}: {e}", path.display()),
                    })?
                    .ok_or_else(|| ToolError::Unpack {
                        message: format!("hardlink {} has no target", path.display()),
                    })?;
                let tparts = entry_components(&target)?;
                let trel: &[String] =
                    if tparts.len() >= prefix_parts.len() && tparts[..prefix_parts.len()] == prefix_parts[..] {
                        &tparts[prefix_parts.len()..]
                    } else {
                        &tparts[..]
                    };
                let src = root.join(PathBuf::from_iter(trel.iter()));
                check_ancestors(root, &rel)?;
                if let Some(parent) = dest.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|e| ToolError::Unpack { message: format!("mkdir {}: {e}", parent.display()) })?;
                }
                std::fs::copy(&src, &dest).map_err(|e| ToolError::Unpack {
                    message: format!("hardlink {} -> {}: {e}", dest.display(), src.display()),
                })?;
                set_mode(&dest, header_mode(&entry)?)?;
            }
            other => {
                return Err(ToolError::Unpack {
                    message: format!("unsupported archive entry type {other:?} for {}", path.display()),
                })
            }
        }
    }
    Ok(())
}

/// §7.2 smoke: `clang --version` plus a trivial `.ll` compile.
fn smoke(dir: &Path, work: &Path) -> Result<(), ToolError> {
    let clang = installed_clang(dir);
    if !clang.is_file() {
        return Err(ToolError::MissingClang { dir: dir.to_path_buf() });
    }
    let run = |args: &[std::ffi::OsString]| -> Result<std::process::Output, ToolError> {
        ProcCommand::new(&clang)
            .args(args)
            .output()
            .map_err(|e| ToolError::Smoke { message: format!("running {}: {e}", clang.display()) })
    };
    let out = run(&[std::ffi::OsString::from("--version")])?;
    if !out.status.success() {
        return Err(ToolError::Smoke {
            message: format!(
                "`clang --version` exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    let ll = work.join("smoke.ll");
    let obj = work.join("smoke.o");
    std::fs::write(&ll, "define i32 @skyward_probe() {\nentry:\n  ret i32 0\n}\n")
        .map_err(|source| ToolError::Io { path: ll.clone(), source })?;
    let out = run(&[
        std::ffi::OsString::from("-c"),
        ll.clone().into_os_string(),
        std::ffi::OsString::from("-o"),
        obj.clone().into_os_string(),
    ])?;
    if !out.status.success() || !obj.exists() {
        return Err(ToolError::Smoke {
            message: format!(
                "trivial .ll compile exited with {}: {}",
                out.status,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        });
    }
    Ok(())
}

static TEMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Ensure the toolchain for `target` (exact triple) is installed under
/// `cache`, returning `<cache>/<dest>` (the directory containing
/// `bin/clang`). A warm cache is returned without any network use.
/// On failure nothing is left in the cache besides possibly the
/// pre-existing (incomplete) version directory this call did not
/// publish — see module docs.
/// Temp-area name pattern: `.<dest>-tmp-<pid>-<seq>` (see
/// [`ensure_toolchain`]).
fn is_temp_dir_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix('.') else {
        return false;
    };
    let Some((dest, tail)) = rest.split_once("-tmp-") else {
        return false;
    };
    if dest.is_empty() {
        return false;
    }
    let mut it = tail.split('-');
    let numeric = |s: Option<&str>| s.is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()));
    numeric(it.next()) && numeric(it.next()) && it.next().is_none()
}

/// Best-effort garbage collection of temp dirs left by killed
/// ensures: pattern-matching dirs in `cache` whose mtime is older
/// than 24 hours are removed. The age guard protects concurrent
/// live ensures; this invocation's own temp area is excluded
/// explicitly. All failures are ignored (a sweep must never fail
/// an ensure).
fn sweep_stale_temp_dirs(cache: &Path, own_tmp: &Path) {
    let Ok(entries) = std::fs::read_dir(cache) else {
        return;
    };
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if path == own_tmp {
            continue;
        }
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_temp_dir_name(name) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_dir() {
            continue;
        }
        let Ok(modified) = meta.modified() else {
            continue;
        };
        let stale = now.duration_since(modified).is_ok_and(|age| age.as_secs() >= 24 * 3600);
        if stale {
            let _ = std::fs::remove_dir_all(&path);
        }
    }
}

pub fn ensure_toolchain(target: &str, cache: &Path, manifest: &Manifest) -> Result<PathBuf, ToolError> {
    let entry = manifest.select(target)?.clone();
    let dest_dir = cache.join(&entry.dest);
    let seq = TEMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let tmp_root = cache.join(format!(".{}-tmp-{}-{seq}", entry.dest, std::process::id()));
    sweep_stale_temp_dirs(cache, &tmp_root);
    if installed_clang(&dest_dir).is_file() {
        return Ok(dest_dir);
    }

    std::fs::create_dir_all(cache).map_err(|source| ToolError::Io { path: cache.to_path_buf(), source })?;
    let _ = std::fs::remove_dir_all(&tmp_root);
    std::fs::create_dir_all(&tmp_root).map_err(|source| ToolError::Io { path: tmp_root.clone(), source })?;

    let result = ensure_install(&entry, &dest_dir, &tmp_root);
    let _ = std::fs::remove_dir_all(&tmp_root);
    result
}

fn ensure_install(entry: &ToolEntry, dest_dir: &Path, tmp_root: &Path) -> Result<PathBuf, ToolError> {
    let archive = tmp_root.join("archive.tar.gz");
    let mut last_err: Option<ToolError> = None;
    for url in &entry.urls {
        match fetch(url, &archive) {
            Ok((size, sha)) => {
                if size != entry.size {
                    last_err = Some(ToolError::SizeMismatch { url: url.clone(), expected: entry.size, actual: size });
                    continue;
                }
                if sha != entry.sha256 {
                    last_err =
                        Some(ToolError::ShaMismatch { url: url.clone(), expected: entry.sha256.clone(), actual: sha });
                    continue;
                }
                last_err = None;
                break;
            }
            Err(e) => last_err = Some(e),
        }
    }
    if let Some(e) = last_err {
        return Err(e);
    }

    let extract = tmp_root.join("extract");
    std::fs::create_dir_all(&extract)
        .map_err(|e| ToolError::Unpack { message: format!("mkdir {}: {e}", extract.display()) })?;
    unpack_tar_gz(&archive, &extract, &entry.prefix)?;
    smoke(&extract, tmp_root)?;

    // Re-check immediately before touching dest: a concurrent ensure
    // may have published a finished install while we downloaded and
    // smoked. Never delete a verified toolchain another process may
    // be executing from — treat it as a cache hit (the caller's
    // temp-area cleanup runs on this return as on every path).
    if installed_clang(dest_dir).is_file() {
        return Ok(dest_dir.to_path_buf());
    }

    // A pre-existing dest without clang is incomplete state from
    // outside this call (our own installs publish by rename only);
    // clear it so the atomic rename can land. The verified copy is
    // already complete in the temp area at this point.
    if dest_dir.exists() {
        std::fs::remove_dir_all(dest_dir).map_err(|source| ToolError::Io { path: dest_dir.to_path_buf(), source })?;
    }
    match std::fs::rename(&extract, dest_dir) {
        Ok(()) => Ok(dest_dir.to_path_buf()),
        Err(_e) if installed_clang(dest_dir).is_file() => {
            // A concurrent ensure published first; its copy is complete
            // (publish is rename-only, so a visible clang means a
            // finished install) — treat as a cache hit.
            Ok(dest_dir.to_path_buf())
        }
        Err(e) => Err(ToolError::Unpack { message: format!("publishing toolchain into {}: {e}", dest_dir.display()) }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    fn temp_dir(tag: &str) -> PathBuf {
        static SEQ: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!("skyward-build-tools-test-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Fake `clang`: answers `--version`, otherwise creates the `-o`
    /// output file. Lets `ensure_toolchain`'s smoke run without a real
    /// compiler (fixture archives stay tiny and network-free).
    const FAKE_CLANG: &str = "#!/bin/sh\n\
        out=\"\"; prev=\"\"\n\
        for a in \"$@\"; do [ \"$prev\" = \"-o\" ] && out=\"$a\"; prev=\"$a\"; done\n\
        for a in \"$@\"; do [ \"$a\" = \"--version\" ] && { echo \"fake-clang 1.0\"; exit 0; }; done\n\
        [ -n \"$out\" ] && printf 'fake object\\n' > \"$out\"\n\
        exit 0\n";

    /// Build a `.tar.gz` fixture holding `<prefix>/bin/clang` (+ a dummy
    /// lib file). Returns (archive path, sha256 hex, size).
    #[cfg(unix)]
    fn fixture_archive(dir: &Path, prefix: &str) -> (PathBuf, String, u64) {
        let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        {
            let mut tb = tar::Builder::new(&mut gz);
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(FAKE_CLANG.len() as u64);
            hdr.set_mode(0o755);
            hdr.set_cksum();
            tb.append_data(&mut hdr, format!("{prefix}/bin/clang"), FAKE_CLANG.as_bytes()).unwrap();
            let lib = b"dummy-lib\n";
            let mut hdr = tar::Header::new_gnu();
            hdr.set_size(lib.len() as u64);
            hdr.set_mode(0o644);
            hdr.set_cksum();
            tb.append_data(&mut hdr, format!("{prefix}/lib/libprobe.a"), &lib[..]).unwrap();
            tb.finish().unwrap();
        }
        let bytes = gz.finish().unwrap();
        let path = dir.join("fixture.tar.gz");
        std::fs::write(&path, &bytes).unwrap();
        (path, sha256_hex(&bytes), bytes.len() as u64)
    }

    fn manifest_line(system: &str, archive: &Path, sha: &str, size: u64, dest: &str, prefix: &str) -> String {
        format!("tool llvm 1.0 {system} {sha} {size} {dest} {prefix} file://{}\n", archive.display())
    }

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    #[test]
    fn manifest_parses_and_selects_target() {
        let text = format!(
            "# fixture manifest\n\
\n\
tool llvm 19.1.7-r1 x86_64-pc-linux-gnu {} 111 llvm-19.1.7-r1-x86_64-pc-linux-gnu . https://example.invalid/llvm-linux.tar.gz\n\
tool llvm 19.1.7-r1 aarch64-pc-windows-msvc {} 222 llvm-19.1.7-r1-aarch64-pc-windows-msvc . https://example.invalid/llvm-win.tar.gz https://mirror.invalid/llvm-win.tar.gz\n",
            "a".repeat(64),
            "b".repeat(64)
        );
        let m = Manifest::parse(&text).unwrap();
        assert_eq!(m.entries().len(), 2);

        let win = m.select("aarch64-pc-windows-msvc").unwrap();
        assert_eq!(win.version, "19.1.7-r1");
        assert_eq!(win.urls.len(), 2);
        assert_eq!(win.dest, "llvm-19.1.7-r1-aarch64-pc-windows-msvc");

        let linux = m.select("x86_64-pc-linux-gnu").unwrap();
        assert_eq!(linux.size, 111);

        // Unknown target and garbage lines are errors, never guesses.
        assert!(matches!(m.select("riscv64-unknown-none"), Err(ToolError::NoToolForTarget { .. })));
        assert!(Manifest::parse("tool llvm 1.0\n").is_err());
        assert!(Manifest::parse("bogus line\n").is_err());
        assert!(Manifest::parse("tool llvm 1.0 x86_64-pc-linux-gnu zz 1 d . https://x.invalid/a\n").is_err());
    }

    #[cfg(unix)]
    #[test]
    fn ensure_rejects_bad_sha() {
        let dir = temp_dir("badsha");
        let (archive, sha, size) = fixture_archive(&dir, "llvm-1.0");
        let wrong = "0".repeat(64);
        assert_ne!(wrong, sha);
        let text =
            manifest_line("x86_64-pc-linux-gnu", &archive, &wrong, size, "llvm-1.0-x86_64-pc-linux-gnu", "llvm-1.0");
        let manifest = Manifest::parse(&text).unwrap();
        let cache = dir.join("cache");
        let err = ensure_toolchain("x86_64-pc-linux-gnu", &cache, &manifest).unwrap_err();
        assert!(matches!(err, ToolError::ShaMismatch { .. }), "expected ShaMismatch, got {err:?}");
        // No version dir and no temp leftovers behind.
        assert!(!cache.join("llvm-1.0-x86_64-pc-linux-gnu").exists());
        if cache.exists() {
            let leftovers: Vec<_> = std::fs::read_dir(&cache).unwrap().filter_map(|e| e.ok()).collect();
            assert!(leftovers.is_empty(), "temp leftovers: {leftovers:?}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_is_idempotent() {
        let dir = temp_dir("idem");
        let (archive, sha, size) = fixture_archive(&dir, "llvm-1.0");
        let text =
            manifest_line("x86_64-pc-linux-gnu", &archive, &sha, size, "llvm-1.0-x86_64-pc-linux-gnu", "llvm-1.0");
        let manifest = Manifest::parse(&text).unwrap();
        let cache = dir.join("cache");

        let first = ensure_toolchain("x86_64-pc-linux-gnu", &cache, &manifest).unwrap();
        assert_eq!(first, cache.join("llvm-1.0-x86_64-pc-linux-gnu"));
        assert!(first.join("bin/clang").exists());
        let mut f = std::fs::File::create(dir.join("marker")).unwrap();
        f.write_all(b"x").unwrap();
        drop(f);

        // Archive gone: a second ensure must be a pure cache hit.
        std::fs::remove_file(&archive).unwrap();
        let second = ensure_toolchain("x86_64-pc-linux-gnu", &cache, &manifest).unwrap();
        assert_eq!(first, second);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn ensure_sweeps_stale_temp_dirs() {
        use std::fs::FileTimes;
        use std::time::{Duration, SystemTime};

        let dir = temp_dir("sweep");
        let cache = dir.join("cache");
        let dest = "llvm-1.0-x86_64-pc-linux-gnu";
        // Seed a complete install so ensure takes the cache-hit path
        // (no archive is read).
        std::fs::create_dir_all(cache.join(dest).join("bin")).unwrap();
        std::fs::write(cache.join(dest).join("bin").join("clang"), b"fake\n").unwrap();
        let text =
            manifest_line("x86_64-pc-linux-gnu", &dir.join("unused.tar.gz"), &"a".repeat(64), 1, dest, "llvm-1.0");
        let manifest = Manifest::parse(&text).unwrap();

        let set_mtime = |path: &Path, t: SystemTime| {
            std::fs::File::open(path).unwrap().set_times(FileTimes::new().set_modified(t)).unwrap();
        };
        let now = SystemTime::now();
        let old = now - Duration::from_secs(25 * 3600);

        // Stale temp dir from a killed ensure (pattern-matching, >24h):
        let stale = cache.join(format!(".{dest}-tmp-999999-3"));
        std::fs::create_dir_all(&stale).unwrap();
        set_mtime(&stale, old);
        // Fresh temp dir (a concurrent live ensure): kept.
        let fresh = cache.join(format!(".{dest}-tmp-999999-4"));
        std::fs::create_dir_all(&fresh).unwrap();
        // Old but non-matching name: kept.
        let other = cache.join(".llvm-1.0-notes");
        std::fs::create_dir_all(&other).unwrap();
        set_mtime(&other, old);
        // Old pattern-matching regular file (not a dir): kept.
        let stale_file = cache.join(format!(".{dest}-tmp-999999-5"));
        std::fs::write(&stale_file, b"x").unwrap();
        set_mtime(&stale_file, old);

        let got = ensure_toolchain("x86_64-pc-linux-gnu", &cache, &manifest).unwrap();
        assert_eq!(got, cache.join(dest));

        assert!(!stale.exists(), "stale temp dir must be swept");
        assert!(fresh.exists(), "fresh temp dir must be kept");
        assert!(other.exists(), "non-matching dir must be kept");
        assert!(stale_file.exists(), "pattern-matching file must be kept");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
