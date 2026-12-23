//! The supported game versions from runtime/game_addresses/versions.h, in file order (`GA_VERSION(key, "label",
//! "BUILDID")` lines, the same strict form the runtime's X-macro uses).

/// A version line; label and build ID are validated, only the key is used so far.
pub struct Version {
    pub key: String,
}

/// The repo root: SKYTOOLS_ROOT if set, else the nearest folder at or above the cwd (then the executable's
/// folder) that holds runtime/game_addresses/versions.h.
pub fn repo_root() -> std::path::PathBuf {
    if let Some(r) = std::env::var_os("SKYTOOLS_ROOT") {
        return std::path::PathBuf::from(r);
    }
    let found = |start: std::path::PathBuf| {
        start.ancestors().find(|d| d.join("runtime/game_addresses/versions.h").is_file()).map(|d| d.to_path_buf())
    };
    let from_cwd = std::env::current_dir().ok();
    let from_exe = std::env::current_exe().ok().and_then(|e| e.parent().map(|p| p.to_path_buf()));
    from_cwd
        .and_then(found)
        .or_else(|| from_exe.and_then(found))
        .unwrap_or_else(|| std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.."))
}

fn parse_line(line: &str) -> Option<Version> {
    // GA_VERSION(v<d>_<d>_<d>,<ws>"label",<ws>"40 upper hex")
    let body = line.strip_prefix("GA_VERSION(")?.strip_suffix(')')?;
    let (key, rest) = body.split_once(',')?;
    let rest = rest.trim_start();
    if rest.len() == body.len() - key.len() - 1 {
        return None; // at least one whitespace after the comma
    }
    let parts: Vec<&str> = key.strip_prefix('v')?.split('_').collect();
    if parts.len() != 3 || parts.iter().any(|p| p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    let rest = rest.strip_prefix('"')?;
    let (label, rest) = rest.split_once('"')?;
    if label.is_empty() {
        return None;
    }
    let rest = rest.strip_prefix(',')?;
    let id = rest.trim_start();
    if id.len() == rest.len() {
        return None;
    }
    let id = id.strip_prefix('"')?.strip_suffix('"')?;
    if id.len() != 40 || !id.bytes().all(|b| b.is_ascii_digit() || (b'A'..=b'F').contains(&b)) {
        return None;
    }
    Some(Version { key: key.to_string() })
}

pub fn load(path: &std::path::Path) -> Result<Vec<Version>, String> {
    let text = std::fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut out: Vec<Version> = Vec::new();
    for line in text.lines().filter(|l| l.starts_with("GA_VERSION")) {
        match parse_line(line) {
            Some(v) if !out.iter().any(|o| o.key == v.key) => out.push(v),
            _ => return Err(format!("Invalid or duplicate game version: {line}")),
        }
    }
    if out.is_empty() {
        return Err("No game versions".to_string());
    }
    Ok(out)
}
