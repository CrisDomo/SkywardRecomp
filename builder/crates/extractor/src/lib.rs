//! `skywardextract` library: the Rust port of `tools/extract.py`.
//! [`run`] routes NSP/XCI/NUP packages through the full extraction
//! pipeline (ExeFS/RomFS extraction, expected-hash checks, manifest
//! and report writing).

use aes::cipher::{BlockDecrypt, BlockEncrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

/// An error whose text is the Python `ValueError` message, verbatim.
/// The binary prints `error: {msg}` to stderr and exits 1.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractError(pub String);

impl fmt::Display for ExtractError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ExtractError {}

fn err(message: impl Into<String>) -> ExtractError {
    ExtractError(message.into())
}

/// Random-access source behind the Python `read_at` helper: a package
/// `File` in production, an in-memory `Cursor` for synthetic fixtures.
pub trait SeekRead {
    fn read_at(&mut self, off: u64, len: usize) -> Result<Vec<u8>, ExtractError>;
    fn len(&self) -> u64;
    fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The Python cap: `require(0 <= length <= 512 * 1024 * 1024, 'Invalid/big read')`.
const MAX_READ: usize = 512 * 1024 * 1024;

fn read_at_from<S: Read + Seek>(src: &mut S, off: u64, len: usize) -> Result<Vec<u8>, ExtractError> {
    if len > MAX_READ {
        return Err(err("Invalid/big read"));
    }
    src.seek(SeekFrom::Start(off)).map_err(|e| err(e.to_string()))?;
    let mut buf = vec![0u8; len];
    let mut filled = 0;
    while filled < len {
        match src.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) => return Err(err(e.to_string())),
        }
    }
    if filled != len {
        return Err(err("Truncated input"));
    }
    Ok(buf)
}

impl SeekRead for std::fs::File {
    fn read_at(&mut self, off: u64, len: usize) -> Result<Vec<u8>, ExtractError> {
        read_at_from(self, off, len)
    }

    fn len(&self) -> u64 {
        self.metadata().map(|m| m.len()).unwrap_or(0)
    }
}

impl<T: AsRef<[u8]>> SeekRead for std::io::Cursor<T> {
    fn read_at(&mut self, off: u64, len: usize) -> Result<Vec<u8>, ExtractError> {
        read_at_from(self, off, len)
    }

    fn len(&self) -> u64 {
        self.get_ref().as_ref().len() as u64
    }
}

/// The gamecard header's `HEAD` magic, after its 0x100-byte signature
/// (`tools/extract.py:100`).
pub const GAMECARD_HEAD: u64 = 0x100;
/// Some dumps put a 0x1000-byte key area in front of the header (`:101`).
pub const GAMECARD_PREFIX: u64 = 0x1000;
/// The header's root HFS0 offset field, from `HEAD`, relative to the
/// header start (`:102`).
pub const GAMECARD_ROOT_FIELD: u64 = 0x30;

/// One file of a PFS0/HFS0 partition: `(name, offset, size)` in Python,
/// with `offset` absolute in the source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContainerEntry {
    pub name: String,
    pub offset: u64,
    pub size: u64,
}

/// Decode a partition filename. Python's `bytes.decode('utf-8')` raises
/// `UnicodeDecodeError` (a `ValueError`, so `main` prints it verbatim);
/// reproduce its message format for invalid UTF-8.
fn partition_name(bytes: &[u8]) -> Result<String, ExtractError> {
    match std::str::from_utf8(bytes) {
        Ok(text) => Ok(text.to_string()),
        Err(error) => {
            let pos = error.valid_up_to();
            // CPython formats the error by span: a one-byte span names the
            // byte (`byte 0x.. in position N`), a longer span gives the
            // position range (`bytes in position N-M`) with no byte.
            match error.error_len() {
                None => {
                    // Incomplete sequence at the end: the span runs to the
                    // last byte.
                    let remaining = bytes.len() - pos;
                    if remaining == 1 {
                        let byte = bytes[pos];
                        Err(err(format!(
                            "'utf-8' codec can't decode byte {byte:#04x} in position {pos}: unexpected end of data"
                        )))
                    } else {
                        let last = pos + remaining - 1;
                        Err(err(format!(
                            "'utf-8' codec can't decode bytes in position {pos}-{last}: unexpected end of data"
                        )))
                    }
                }
                Some(span) => {
                    let byte = bytes[pos];
                    // A valid starter byte (0xC2..=0xF4) with a bad sequence
                    // is Python's "invalid continuation byte"; anything
                    // else is an "invalid start byte".
                    let reason =
                        if (0xC2..=0xF4).contains(&byte) { "invalid continuation byte" } else { "invalid start byte" };
                    if span == 1 {
                        Err(err(format!("'utf-8' codec can't decode byte {byte:#04x} in position {pos}: {reason}")))
                    } else {
                        let last = pos + span - 1;
                        Err(err(format!("'utf-8' codec can't decode bytes in position {pos}-{last}: {reason}")))
                    }
                }
            }
        }
    }
}

/// Read a bounded PFS0/HFS0 table without loading its file payloads
/// (port of `partition_entries`, `tools/extract.py:69-97`). `bound` is
/// the end of the partition in the source (the file size for a top-level
/// NSP/root, `offset + length` for a nested partition); the checks run
/// in Python's order, messages verbatim. File-derived arithmetic is
/// checked/`u128` where Python's unbounded integers would not overflow.
pub fn partition_entries(
    src: &mut dyn SeekRead,
    offset: u64,
    bound: u64,
    magic: &[u8; 4],
    stride: u64,
) -> Result<Vec<ContainerEntry>, ExtractError> {
    if bound < 16 {
        return Err(err("Truncated partition header"));
    }
    let hdr = src.read_at(offset, 16)?;
    if hdr[..4] != magic[..] {
        return Err(err(format!("Expected {}", String::from_utf8_lossy(magic))));
    }
    let count = u32::from_le_bytes(hdr[4..8].try_into().unwrap()) as u64;
    let strings_size = u32::from_le_bytes(hdr[8..12].try_into().unwrap()) as u64;
    if count > 4096 || strings_size > 1024 * 1024 {
        return Err(err("Invalid partition table"));
    }
    let Some(size) =
        count.checked_mul(stride).and_then(|v| v.checked_add(16)).and_then(|v| v.checked_add(strings_size))
    else {
        return Err(err("Partition table out of bounds"));
    };
    if size > bound {
        return Err(err("Partition table out of bounds"));
    }
    let raw_len = usize::try_from(size).map_err(|_| err("Invalid/big read"))?;
    let raw = src.read_at(offset, raw_len)?;
    // strings_size <= 1 MiB and <= raw_len (it is part of `size`).
    let strings = &raw[raw_len - strings_size as usize..];
    let mut entries: Vec<ContainerEntry> = Vec::with_capacity(count as usize);
    let mut names: HashSet<String> = HashSet::new();
    for i in 0..count {
        // `i * stride` cannot overflow: `count * stride` was checked above.
        let entry_at = 16 + (i * stride) as usize;
        let Some(entry) = raw.get(entry_at..entry_at + 20) else {
            return Err(err("Invalid partition table"));
        };
        let off = u64::from_le_bytes(entry[0..8].try_into().unwrap());
        let length = u64::from_le_bytes(entry[8..16].try_into().unwrap());
        let nameoff = u32::from_le_bytes(entry[16..20].try_into().unwrap()) as u64;
        if nameoff >= strings.len() as u64 {
            return Err(err("Invalid partition filename offset"));
        }
        let nameoff = nameoff as usize;
        let Some(end_rel) = strings[nameoff..].iter().position(|&b| b == 0) else {
            return Err(err("Unterminated partition filename"));
        };
        let name = partition_name(&strings[nameoff..nameoff + end_rel])?;
        if matches!(name.as_str(), "" | "." | "..") || name.contains('/') || name.contains('\\') {
            return Err(err("Unsafe partition filename"));
        }
        if !names.insert(name.clone()) {
            return Err(err("Duplicate partition filename"));
        }
        // Python: `size + off + length <= bound` (unbounded ints).
        if size as u128 + off as u128 + length as u128 > bound as u128 {
            return Err(err("Partition entry out of bounds"));
        }
        let Some(absolute) = offset.checked_add(size).and_then(|v| v.checked_add(off)) else {
            return Err(err("Partition entry out of bounds"));
        };
        entries.push(ContainerEntry { name, offset: absolute, size: length });
    }
    let mut end = offset as u128 + size as u128;
    let mut sorted = entries.clone();
    sorted.sort_by_key(|e| e.offset);
    for entry in &sorted {
        if (entry.offset as u128) < end {
            return Err(err("Overlapping partition entries"));
        }
        end = entry.offset as u128 + entry.size as u128;
    }
    Ok(entries)
}

/// (`kind`, entries) of a game package: a PFS0 `.nsp`, or the secure
/// partition of a gamecard (`.xci`) image (port of `container_entries`,
/// `tools/extract.py:105-122`). Both give the same absolute `.nca`
/// entries, so the whole extraction is shared.
pub fn container_entries(src: &mut dyn SeekRead) -> Result<(String, Vec<ContainerEntry>), ExtractError> {
    let size = src.len();
    if src.read_at(0, 4)?.as_slice() == b"PFS0" {
        return Ok(("nsp".to_string(), partition_entries(src, 0, size, b"PFS0", 24)?));
    }
    // The header sits at 0 (usual image) or behind the key area; its root
    // HFS0 offset is relative to the header start.
    let mut base: Option<u64> = None;
    for probe in [0, GAMECARD_PREFIX] {
        if size >= probe + GAMECARD_HEAD + 4 && src.read_at(probe + GAMECARD_HEAD, 4)?.as_slice() == b"HEAD" {
            base = Some(probe);
            break;
        }
    }
    if let Some(base) = base {
        if size < base + GAMECARD_HEAD + GAMECARD_ROOT_FIELD + 8 {
            return Err(err("Truncated cartridge image (.xci)"));
        }
        let root_field = src.read_at(base + GAMECARD_HEAD + GAMECARD_ROOT_FIELD, 8)?;
        let root_at = base
            .checked_add(u64::from_le_bytes(root_field[..8].try_into().unwrap()))
            .filter(|root_at| root_at.checked_add(0x10).is_some_and(|end| end <= size))
            .ok_or_else(|| err("Truncated cartridge image (.xci)"))?;
        let root = partition_entries(src, root_at, size, b"HFS0", 0x40)?;
        let secure: Vec<&ContainerEntry> = root.iter().filter(|e| e.name.to_lowercase() == "secure").collect();
        if secure.len() != 1 {
            return Err(err("The cartridge image (.xci) has no 'secure' partition (damaged, or a converted image)"));
        }
        let (offset, length) = (secure[0].offset, secure[0].size);
        let bound = offset.checked_add(length).ok_or_else(|| err("Truncated cartridge image (.xci)"))?;
        return Ok(("xci".to_string(), partition_entries(src, offset, bound, b"HFS0", 0x40)?));
    }
    Err(err("Expected a game package: an NSP (PFS0) or a cartridge image (.xci)"))
}

/// Usage text printed on stdout for `-h`/`--help` (exit 0) and on stderr
/// for argv errors (exit 2).
pub const USAGE: &str = "\
usage: skywardextract [--config F] [--base F] [--update F] [--keys F] [--work D] [--flat]

Extract The Legend of Zelda: Skyward Sword HD into build/ and verify it.

options:
  --config F  config file (default: config.local.toml next to the repo root)
  --base F    base game NSP, XCI or NUP (default: input.base of the config)
  --update F  update NSP (or NUP with the base in a NUP), 1.0.1 (default: input.update of the config)
  --keys F    prod.keys (default: input.keys of the config)
  --work D    output directory with extracted/ (default: work.dir of the config, else build)
  --flat      write exefs/, romfs.bin and extraction-manifest.json straight into extracted/
  -h, --help  show this help message and exit
";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CliArgs {
    pub config: Option<PathBuf>,
    pub base: Option<PathBuf>,
    pub update: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    pub work: Option<PathBuf>,
    pub flat: bool,
}

/// Argv failure shape: [`CliParseError::Help`] exits 0, `Usage` exits 2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliParseError {
    Help,
    Usage(String),
}

impl CliParseError {
    pub fn exit_code(&self) -> i32 {
        match self {
            CliParseError::Help => 0,
            CliParseError::Usage(_) => 2,
        }
    }
}

impl fmt::Display for CliParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CliParseError::Help => f.write_str(USAGE.trim_end()),
            CliParseError::Usage(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for CliParseError {}

const LONG_OPTIONS: [&str; 7] = ["config", "base", "update", "keys", "work", "flat", "help"];

fn resolve_long(name: &str) -> Result<&'static str, CliParseError> {
    if let Some(exact) = LONG_OPTIONS.iter().find(|opt| **opt == name) {
        return Ok(exact);
    }
    let mut candidates = LONG_OPTIONS.iter().filter(|opt| !name.is_empty() && opt.starts_with(name));
    match (candidates.next(), candidates.next()) {
        (Some(only), None) => Ok(only),
        _ => Err(CliParseError::Usage(format!("unrecognized arguments: --{name}"))),
    }
}

/// Whether `s` looks like an option (so it cannot be swallowed as the
/// value of a preceding `--opt`). Mirrors argparse: a lone `-` and
/// negative numbers are values, not options.
fn is_option_like(s: &str) -> bool {
    if !s.starts_with('-') || s.len() == 1 {
        return false;
    }
    let rest = &s[1..];
    let digits = rest.strip_prefix('.').unwrap_or(rest);
    let negative_number = !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit());
    !negative_number
}

/// Hand-rolled argv parser matching the Python argparse surface
/// (`tools/extract.py:685-697`): `--opt value`, `--opt=value`,
/// unique-prefix long forms, `-h`/`--help`.
pub fn parse_cli(argv: &[String]) -> Result<CliArgs, CliParseError> {
    let mut args = CliArgs::default();
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        if arg == "--" {
            return Err(CliParseError::Usage(format!("unrecognized arguments: {}", argv[i..].join(" "))));
        }
        if arg.starts_with("-h") {
            return Err(CliParseError::Help);
        }
        if let Some(body) = arg.strip_prefix("--") {
            let (name, inline_value) = match body.find('=') {
                Some(pos) => (&body[..pos], Some(body[pos + 1..].to_string())),
                None => (body, None),
            };
            let resolved = resolve_long(name)?;
            match resolved {
                "help" => {
                    if let Some(value) = inline_value {
                        return Err(CliParseError::Usage(format!(
                            "argument --help: ignored explicit argument '{value}'"
                        )));
                    }
                    return Err(CliParseError::Help);
                }
                "flat" => {
                    if let Some(value) = inline_value {
                        return Err(CliParseError::Usage(format!(
                            "argument --flat: ignored explicit argument '{value}'"
                        )));
                    }
                    args.flat = true;
                    i += 1;
                }
                opt => {
                    let value = if let Some(value) = inline_value {
                        value
                    } else {
                        let Some(next) = argv.get(i + 1) else {
                            return Err(CliParseError::Usage(format!("argument --{opt}: expected one argument")));
                        };
                        if is_option_like(next) {
                            return Err(CliParseError::Usage(format!("argument --{opt}: expected one argument")));
                        }
                        i += 1;
                        next.clone()
                    };
                    let path = Some(PathBuf::from(value));
                    match opt {
                        "config" => args.config = path,
                        "base" => args.base = path,
                        "update" => args.update = path,
                        "keys" => args.keys = path,
                        "work" => args.work = path,
                        _ => unreachable!("resolve_long only returns known options"),
                    }
                    i += 1;
                }
            }
        } else {
            return Err(CliParseError::Usage(format!("unrecognized arguments: {arg}")));
        }
    }
    Ok(args)
}

/// The subset of `config.local.toml` the extractor reads: the string
/// values `input.base/update/keys` and `work.dir`
/// (`tools/extract.py:699-706`). Everything else is ignored.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Config {
    pub base: Option<PathBuf>,
    pub update: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    pub work_dir: Option<PathBuf>,
}

/// Load the config subset; a missing (or non-file) config is an empty
/// config, silently (`tools/extract.py:700`). Invalid TOML for a
/// recognised key is an `error: ...` exit-1 deviation from Python's
/// traceback.
pub fn load_config(path: &Path) -> Result<Config, ExtractError> {
    if !path.is_file() {
        return Ok(Config::default());
    }
    let text = std::fs::read_to_string(path).map_err(|e| err(format!("{}: {e}", path.display())))?;
    parse_config(&text)
}

fn strip_toml_comment(line: &str) -> &str {
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    for (idx, ch) in line.char_indices() {
        if in_double {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_double = false;
            }
        } else if in_single {
            if ch == '\'' {
                in_single = false;
            }
        } else {
            match ch {
                '"' => in_double = true,
                '\'' => in_single = true,
                '#' => return &line[..idx],
                _ => {}
            }
        }
    }
    line
}

fn invalid_config(line_no: usize, what: &str) -> ExtractError {
    err(format!("Invalid config at line {line_no}: {what}"))
}

fn read_hex_codepoint(chars: &[char], pos: &mut usize, count: usize, line_no: usize) -> Result<char, ExtractError> {
    let mut code: u32 = 0;
    for _ in 0..count {
        let Some(ch) = chars.get(*pos) else {
            return Err(invalid_config(line_no, "unterminated unicode escape"));
        };
        let Some(digit) = ch.to_digit(16) else {
            return Err(invalid_config(line_no, "bad unicode escape"));
        };
        code = code * 16 + digit;
        *pos += 1;
    }
    char::from_u32(code).ok_or_else(|| invalid_config(line_no, "bad unicode escape"))
}

/// Parse a TOML basic (`"..."`, with escapes) or literal (`'...'`)
/// string occupying the whole (trimmed) value.
fn parse_toml_string(value: &str, line_no: usize) -> Result<String, ExtractError> {
    let trimmed = value.trim();
    if trimmed.starts_with("\"\"\"") || trimmed.starts_with("'''") {
        return Err(invalid_config(line_no, "multiline strings are not supported"));
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.first() == Some(&'"') {
        let mut out = String::new();
        let mut i = 1;
        while i < chars.len() {
            match chars[i] {
                '"' => {
                    if chars[i + 1..].iter().all(|c| c.is_whitespace()) {
                        return Ok(out);
                    }
                    return Err(invalid_config(line_no, "content after string value"));
                }
                '\\' => {
                    i += 1;
                    let Some(esc) = chars.get(i) else {
                        return Err(invalid_config(line_no, "unterminated string"));
                    };
                    match esc {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'u' => {
                            i += 1;
                            out.push(read_hex_codepoint(&chars, &mut i, 4, line_no)?);
                            continue;
                        }
                        'U' => {
                            i += 1;
                            out.push(read_hex_codepoint(&chars, &mut i, 8, line_no)?);
                            continue;
                        }
                        _ => return Err(invalid_config(line_no, "bad string escape")),
                    }
                    i += 1;
                }
                ch => {
                    out.push(ch);
                    i += 1;
                }
            }
        }
        return Err(invalid_config(line_no, "unterminated string"));
    }
    if chars.first() == Some(&'\'') {
        let mut i = 1;
        while i < chars.len() {
            if chars[i] == '\'' {
                if chars[i + 1..].iter().all(|c| c.is_whitespace()) {
                    return Ok(chars[1..i].iter().collect());
                }
                return Err(invalid_config(line_no, "content after string value"));
            }
            i += 1;
        }
        return Err(invalid_config(line_no, "unterminated string"));
    }
    Err(invalid_config(line_no, "expected a string value"))
}

fn unquote_key_segment(segment: &str, line_no: usize) -> Result<String, ExtractError> {
    let segment = segment.trim();
    if segment.starts_with('"') || segment.starts_with('\'') {
        parse_toml_string(segment, line_no)
    } else if segment.is_empty() {
        Err(invalid_config(line_no, "empty key"))
    } else {
        Ok(segment.to_string())
    }
}

/// Parse the config subset from already-read text.
pub fn parse_config(text: &str) -> Result<Config, ExtractError> {
    let mut config = Config::default();
    let mut section = String::new();
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = strip_toml_comment(raw_line).trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') {
            let inner = if let Some(stripped) = line.strip_prefix("[[") {
                stripped.strip_suffix("]]")
            } else {
                line.strip_prefix('[').and_then(|s| s.strip_suffix(']'))
            };
            let Some(inner) = inner else {
                return Err(invalid_config(line_no, "bad section header"));
            };
            section = inner.trim().to_string();
            if section.is_empty() {
                return Err(invalid_config(line_no, "empty section header"));
            }
            continue;
        }
        let Some(eq) = line.find('=') else {
            return Err(invalid_config(line_no, "expected key = value"));
        };
        let mut segments: Vec<String> = Vec::new();
        if !section.is_empty() {
            for part in section.split('.') {
                segments.push(unquote_key_segment(part, line_no)?);
            }
        }
        for part in line[..eq].split('.') {
            segments.push(unquote_key_segment(part, line_no)?);
        }
        let full = segments.join(".");
        let known = matches!(full.as_str(), "input.base" | "input.update" | "input.keys" | "work.dir");
        if !known {
            continue;
        }
        let value = parse_toml_string(&line[eq + 1..], line_no)?;
        let path = PathBuf::from(value);
        match full.as_str() {
            "input.base" => config.base = Some(path),
            "input.update" => config.update = Some(path),
            "input.keys" => config.keys = Some(path),
            "work.dir" => config.work_dir = Some(path),
            _ => unreachable!("known checked above"),
        }
    }
    Ok(config)
}

fn config_candidates(exe_dir: Option<&Path>, cwd: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("../../../config.local.toml"));
        candidates.push(dir.join("config.local.toml"));
    }
    candidates.push(cwd.join("config.local.toml"));
    candidates
}

/// Resolve the `--config` path: explicit flag > `SKYWARDEXTRACT_CONFIG`
/// env > exe-relative candidates > cwd candidate (mirroring
/// `skywardgen`'s `resolve_coverage`). When no candidate file exists the
/// first candidate is returned, so its parent is still the config root
/// Python would use (`ROOT` in `extract.py`).
pub fn resolve_config_path(explicit: Option<&Path>) -> PathBuf {
    if let Some(path) = explicit {
        return path.to_path_buf();
    }
    if let Ok(env) = std::env::var("SKYWARDEXTRACT_CONFIG") {
        if !env.is_empty() {
            return PathBuf::from(env);
        }
    }
    let exe_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let candidates = config_candidates(exe_dir.as_deref(), &cwd);
    for candidate in &candidates {
        if candidate.is_file() {
            return candidate.clone();
        }
    }
    candidates.into_iter().next().unwrap_or_else(|| PathBuf::from("config.local.toml"))
}

/// The root `--work` is resolved under: the resolved config file's
/// parent, else the cwd (`extract.py`'s `ROOT / work.dir`).
pub fn config_root(config_path: &Path) -> PathBuf {
    match config_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.to_path_buf(),
        _ => std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    }
}

/// CLI args after config fill-in (`tools/extract.py:703-706`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedArgs {
    pub base: PathBuf,
    pub update: Option<PathBuf>,
    pub keys: Option<PathBuf>,
    pub work: PathBuf,
    pub flat: bool,
    pub config: PathBuf,
}

/// A config-derived path, with the empty string treated as absent
/// (Python's falsy `given.get(...)` at `tools/extract.py:704-705`).
/// CLI-supplied values never pass through here, so an explicit empty
/// CLI value keeps its current behaviour.
fn config_path_if_non_empty(path: &Option<PathBuf>) -> Option<PathBuf> {
    path.clone().filter(|path| !path.as_os_str().is_empty())
}

/// Fill CLI gaps from the config. A missing base is the documented
/// exit-1 deviation from Python's `KeyError` traceback:
/// `error: --base is required (or set input.base in <config>)`.
pub fn resolve_args(cli: &CliArgs, config: &Config, config_path: &Path) -> Result<ResolvedArgs, ExtractError> {
    let base = cli
        .base
        .clone()
        .or_else(|| config_path_if_non_empty(&config.base))
        .ok_or_else(|| err(format!("--base is required (or set input.base in {})", config_path.display())))?;
    let update = cli.update.clone().or_else(|| config_path_if_non_empty(&config.update));
    let keys = cli.keys.clone().or_else(|| config_path_if_non_empty(&config.keys));
    let work = if let Some(work) = &cli.work {
        work.clone()
    } else {
        let dir = config.work_dir.clone().unwrap_or_else(|| PathBuf::from("build"));
        config_root(config_path).join(dir)
    };
    Ok(ResolvedArgs { base, update, keys, work, flat: cli.flat, config: config_path.to_path_buf() })
}

/// Binary entry point behind `main`: validate argv/config/keys/
/// existence in Python order (`tools/extract.py:699-709`), then route
/// exactly as Python `main` does (`:711-781`): NUP first (before any
/// key loading — a NUP never consults prod.keys), then the update
/// branch (manifest reuse, identify/cleanup, BKTR RomFS over the
/// base), then the base branch (stale-tree removal when the existing
/// ExeFS no longer matches, `check_expected('1.0.0')`, flat vs
/// non-flat). Keys are loaded inside `extract_exefs`/`extract_romfs`
/// as in Python, so a bad prod.keys surfaces after the `Base game:`
/// line, with the same stdout prefix.
pub fn run(cli: &CliArgs) -> Result<(), ExtractError> {
    let config_path = resolve_config_path(cli.config.as_deref());
    let config = load_config(&config_path)?;
    let resolved = resolve_args(cli, &config, &config_path)?;
    if !resolved.base.is_file() {
        return Err(err(format!("Base game not found: {}", resolved.base.display())));
    }
    if let Some(update) = &resolved.update {
        if !update.is_file() {
            return Err(err(format!("Update not found: {}", update.display())));
        }
    }
    if let Some(keys) = &resolved.keys {
        if !keys.is_file() {
            return Err(err(format!("Keys file not found: {}", keys.display())));
        }
    }
    // NUP routing first (`tools/extract.py:714-725`): sniffed from
    // the magic before prod.keys is ever loaded, mixes refused.
    let base_is_nup = Nup::is_nup(&resolved.base);
    let update_is_nup = resolved.update.as_deref().is_some_and(Nup::is_nup);
    if base_is_nup || update_is_nup {
        let versions = load_expected(&resolve_data_dir())?;
        if !base_is_nup {
            return Err(err("A .nup update can only be applied to a base game in a .nup: give the game \
                 itself as a .nup too (or use the update .nsp with a base .nsp / .xci)."));
        }
        if let Some(update) = &resolved.update {
            if !Nup::is_nup(update) {
                return Err(err("A base game in a .nup takes its update from the same .nup or from \
                     another .nup, not from an .nsp."));
            }
        }
        let base_name = resolved
            .base
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| resolved.base.display().to_string());
        println!("Base game: {base_name} (NUP)");
        if let Some(update) = &resolved.update {
            if !nup_same_resolved(update, &resolved.base) {
                let update_name = update
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| update.display().to_string());
                println!("Update: {update_name} (NUP)");
            }
        }
        let extracted = resolved.work.join("extracted");
        let out = if resolved.flat { extracted } else { extracted.join("nup") };
        let version = extract_nup(&resolved.base, resolved.update.as_deref(), &out, &versions)?;
        println!("OK: ExeFS and RomFS verified for Skyward Sword HD {version} ({GAME_TITLE_ID})");
        return Ok(());
    }
    // NSP/XCI routing (`tools/extract.py:727-781`). Expected hashes
    // load before any progress line, as in Python (`:711`).
    let data_dir = resolve_data_dir();
    let versions = load_expected(&data_dir)?;
    let extracted = resolved.work.join("extracted");
    let keys = resolved.keys.as_deref();

    if let Some(update) = &resolved.update {
        println!("Base game: {}", display_file_name(&resolved.base));
        println!("Update: {}", display_file_name(update));
        let out = if resolved.flat { extracted } else { extracted.join("v101") };
        let manifest_path = out.join("extraction-manifest.json");
        let mut manifest: Option<JsonValue> = None;
        if out.join("exefs").is_dir() && manifest_path.is_file() {
            let text = std::fs::read_to_string(&manifest_path).map_err(|e| err(e.to_string()))?;
            let parsed = json_parse(&text)?;
            if parsed.get("update") == Some(&JsonValue::Bool(true)) {
                manifest = Some(parsed);
            } // (an earlier base-only extraction in the same folder)
        }
        if manifest.is_none() {
            nup_remove_tree(&out);
            let extracted_manifest = extract_exefs(update, keys, &out.join("exefs"), true)?;
            println!("ExeFS extracted: {}", manifest_file_names(&extracted_manifest)?);
            manifest = Some(extracted_manifest);
        }
        let manifest = manifest.expect("manifest set above");
        let expected = match (|| -> Result<ExpectedVersion, ExtractError> {
            let expected = identify_update(&out.join("exefs"), &versions)?;
            let (ok, problems) = exefs_ok(&out.join("exefs"), &expected);
            if !ok {
                return Err(err(format!("Update {}: {} differ", expected.display_version, problems.join(", "))));
            }
            Ok(expected)
        })() {
            Ok(expected) => expected,
            Err(error) => {
                nup_remove_tree(&out); // (a stale or unsupported ExeFS must not look extracted)
                return Err(error);
            }
        };
        println!("  ExeFS {}: main, sdk, rtld match", expected.display_version);
        if npdm_differs(&out, &expected)? {
            println!("  main.npdm differs from the reference dump; only the code modules are used");
        }
        let report = romfs_step(update, keys, &manifest, &out, resolved.flat, Some(&resolved.base))?;
        check_expected(&expected.display_version, &manifest, &report, &data_dir)?;
        if resolved.flat {
            flatten_romfs(&out)?;
        }
        println!("OK: ExeFS and RomFS verified for Skyward Sword HD {} ({GAME_TITLE_ID})", expected.display_version);
        return Ok(());
    }

    println!("Base game: {}", display_file_name(&resolved.base));
    let base_expected = versions.get("1.0.0").cloned();
    let out = if resolved.flat { extracted } else { extracted.join("v0") };
    if let Some(expected) = &base_expected {
        if out.exists() && !exefs_ok(&out.join("exefs"), expected).0 {
            // Deliberate divergence from Python here (see
            // `nup_remove_tree`): a symlink-to-dir `out` is not purged
            // (`symlink_metadata` is not a dir), so extraction proceeds
            // through the symlink where `shutil.rmtree` would raise.
            nup_remove_tree(&out);
        }
    }
    let manifest = if !out.join("exefs").is_dir() {
        let extracted_manifest = extract_exefs(&resolved.base, keys, &out.join("exefs"), false)?;
        println!("ExeFS extracted: {}", manifest_file_names(&extracted_manifest)?);
        extracted_manifest
    } else {
        let text = std::fs::read_to_string(out.join("extraction-manifest.json")).map_err(|e| err(e.to_string()))?;
        json_parse(&text)?
    };
    if let Some(expected) = &base_expected {
        let (ok, problems) = exefs_ok(&out.join("exefs"), expected);
        if !ok {
            return Err(err(format!(
                "Base game is not Skyward Sword HD 1.0.0: {} differ. \
                 If this is an update, give it as the update and the 1.0.0 game as the base.",
                problems.join(", ")
            )));
        }
        if npdm_differs(&out, expected)? {
            println!("  main.npdm differs from the reference dump; only the code modules are used");
        }
    } else {
        println!("  no expected hashes for this base game yet; measuring this dump");
    }
    let report = romfs_step(&resolved.base, keys, &manifest, &out, resolved.flat, None)?;
    check_expected("1.0.0", &manifest, &report, &data_dir)?;
    if resolved.flat {
        flatten_romfs(&out)?;
    }
    println!("OK: ExeFS and RomFS verified for Skyward Sword HD 1.0.0 ({GAME_TITLE_ID})");
    Ok(())
}

/// `Path.name` as printed by Python's progress lines (`base.name`).
fn display_file_name(path: &Path) -> String {
    path.file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_else(|| path.display().to_string())
}

/// The `ExeFS extracted: ...` line's file list (`tools/extract.py:740`,
/// `:766`): the manifest's `files[].name` in order. Python would
/// `KeyError` on a malformed manifest; refuse with the Task-5-style
/// manifest message instead.
fn manifest_file_names(manifest: &JsonValue) -> Result<String, ExtractError> {
    let files = match manifest.get("files") {
        Some(JsonValue::Array(files)) => files,
        _ => return Err(err("Invalid extraction manifest: missing files")),
    };
    let mut names = Vec::with_capacity(files.len());
    for file in files {
        let name = file
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("Invalid extraction manifest: missing file name"))?;
        names.push(name.to_string());
    }
    Ok(names.join(", "))
}

/// Whether the extracted `main.npdm` hash differs from the expected
/// table's (`tools/extract.py:750-751`, `:773-774`). A table without a
/// `main.npdm` entry counts as differing (Python would `KeyError`
/// there; reporting the difference is the safe counterpart, and the
/// shipped and fixture tables always carry the entry).
fn npdm_differs(out: &Path, expected: &ExpectedVersion) -> Result<bool, ExtractError> {
    let Some(want) = expected.exefs_sha256.get("main.npdm") else {
        return Ok(true);
    };
    Ok(sha256_hex_of_file(&out.join("exefs/main.npdm"))? != *want)
}

/// Port of `load_keys` (`tools/extract.py:125-137`): strip the `#`
/// comment first, `name=value`, name lower-cased and trimmed,
/// `bytes.fromhex` value (interior whitespace ignored), bad hex →
/// `Invalid key encoding at line N` (1-based over all lines), lines
/// without `=` ignored, later duplicates win, no length validation.
/// `None` (a decrypted package) is the empty map.
pub fn load_keys(path: Option<&Path>) -> Result<HashMap<String, Vec<u8>>, ExtractError> {
    let mut keys = HashMap::new();
    let Some(path) = path else {
        return Ok(keys);
    };
    let text = std::fs::read_to_string(path).map_err(|e| err(e.to_string()))?;
    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.split('#').next().unwrap_or("").trim();
        if let Some(eq) = line.find('=') {
            let name = line[..eq].trim().to_lowercase();
            let value = line[eq + 1..].trim();
            let decoded = decode_hex(value).ok_or_else(|| err(format!("Invalid key encoding at line {line_no}")))?;
            keys.insert(name, decoded);
        }
    }
    Ok(keys)
}

fn decode_hex(value: &str) -> Option<Vec<u8>> {
    let compact: String = value.chars().filter(|c| !c.is_ascii_whitespace()).collect();
    if !compact.len().is_multiple_of(2) {
        return None;
    }
    let bytes = compact.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let pair = std::str::from_utf8(pair).ok()?;
        out.push(u8::from_str_radix(pair, 16).ok()?);
    }
    Some(out)
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        out.push_str(&format!("{b:02x}"));
    }
    out
}

pub fn sha256_hex_of_bytes(data: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hex_lower(&hasher.finalize())
}

/// Streaming SHA-256 in 8 MiB chunks (the RomFS digest over ~7.5 GB
/// must not load the file).
pub fn sha256_hex_of_file(path: &Path) -> Result<String, ExtractError> {
    let mut file = std::fs::File::open(path).map_err(|e| err(e.to_string()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 8 * 1024 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| err(e.to_string()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

/// Minimal ordered JSON value. Object key order is insertion order —
/// the Python writer's output field order is contractual
/// (`extract_current.h` substring-parses `"key": value`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Int(i64),
    UInt(u64),
    Str(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

impl JsonValue {
    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        if let JsonValue::Object(pairs) = self {
            pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v)
        } else {
            None
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        if let JsonValue::Str(s) = self {
            Some(s)
        } else {
            None
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JsonValue::Int(v) => Some(*v),
            JsonValue::UInt(v) => i64::try_from(*v).ok(),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            JsonValue::Int(v) => u64::try_from(*v).ok(),
            JsonValue::UInt(v) => Some(*v),
            _ => None,
        }
    }
}

fn write_json_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7E => {
                let code = c as u32;
                if code < 0x10000 {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    let v = code - 0x10000;
                    let hi = 0xD800 + (v >> 10);
                    let lo = 0xDC00 + (v & 0x3FF);
                    out.push_str(&format!("\\u{hi:04x}\\u{lo:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_indent(out: &mut String, level: usize) {
    for _ in 0..level {
        out.push_str("  ");
    }
}

fn write_indent2(value: &JsonValue, level: usize, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonValue::Int(v) => out.push_str(&v.to_string()),
        JsonValue::UInt(v) => out.push_str(&v.to_string()),
        JsonValue::Str(s) => write_json_string(s, out),
        JsonValue::Array(items) => {
            if items.is_empty() {
                out.push_str("[]");
                return;
            }
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                push_indent(out, level + 1);
                write_indent2(item, level + 1, out);
            }
            out.push('\n');
            push_indent(out, level);
            out.push(']');
        }
        JsonValue::Object(pairs) => {
            if pairs.is_empty() {
                out.push_str("{}");
                return;
            }
            out.push('{');
            for (i, (key, val)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push('\n');
                push_indent(out, level + 1);
                write_json_string(key, out);
                out.push_str(": ");
                write_indent2(val, level + 1, out);
            }
            out.push('\n');
            push_indent(out, level);
            out.push('}');
        }
    }
}

/// Python `json.dumps(value, indent=2)` bytes (callers add the
/// trailing `"\n"`), `ensure_ascii` on.
pub fn json_dumps_indent2(value: &JsonValue) -> String {
    let mut out = String::new();
    write_indent2(value, 0, &mut out);
    out
}

fn write_compact(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        JsonValue::Int(v) => out.push_str(&v.to_string()),
        JsonValue::UInt(v) => out.push_str(&v.to_string()),
        JsonValue::Str(s) => write_json_string(s, out),
        JsonValue::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_compact(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(pairs) => {
            out.push('{');
            for (i, (key, val)) in pairs.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_json_string(key, out);
                out.push_str(": ");
                write_compact(val, out);
            }
            out.push('}');
        }
    }
}

/// Python `json.dumps(value)` bytes: default separators `", "` /
/// `": "`, `ensure_ascii` on.
pub fn json_dumps_compact(value: &JsonValue) -> String {
    let mut out = String::new();
    write_compact(value, &mut out);
    out
}

/// Maximum container nesting accepted by [`json_parse`]; crafted
/// deeply nested input is refused instead of recursing unbounded.
const MAX_JSON_DEPTH: usize = 256;

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
}

impl JsonParser {
    fn error(&self, what: &str) -> ExtractError {
        err(format!("Invalid JSON at position {}: {what}", self.pos))
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        Some(ch)
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\n' | '\r' | '\t')) {
            self.pos += 1;
        }
    }

    fn expect(&mut self, want: char) -> Result<(), ExtractError> {
        if self.bump() == Some(want) {
            Ok(())
        } else {
            Err(self.error(&format!("expected '{want}'")))
        }
    }

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, ExtractError> {
        if depth > MAX_JSON_DEPTH {
            return Err(self.error("JSON nesting too deep"));
        }
        self.skip_ws();
        match self.peek() {
            Some('{') => self.parse_object(depth),
            Some('[') => self.parse_array(depth),
            Some('"') => Ok(JsonValue::Str(self.parse_string()?)),
            Some('t') => self.parse_literal("true", JsonValue::Bool(true)),
            Some('f') => self.parse_literal("false", JsonValue::Bool(false)),
            Some('n') => self.parse_literal("null", JsonValue::Null),
            Some('-') | Some('0'..='9') => self.parse_number(),
            _ => Err(self.error("expected a JSON value")),
        }
    }

    fn parse_literal(&mut self, word: &str, value: JsonValue) -> Result<JsonValue, ExtractError> {
        let word_chars: Vec<char> = word.chars().collect();
        if self.chars.len() - self.pos >= word_chars.len()
            && self.chars[self.pos..self.pos + word_chars.len()] == word_chars[..]
        {
            self.pos += word_chars.len();
            Ok(value)
        } else {
            Err(self.error(&format!("expected '{word}'")))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, ExtractError> {
        self.expect('{')?;
        let mut pairs = Vec::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(JsonValue::Object(pairs));
        }
        loop {
            self.skip_ws();
            let key = self.parse_string()?;
            self.skip_ws();
            self.expect(':')?;
            let value = self.parse_value(depth + 1)?;
            pairs.push((key, value));
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some('}') => break,
                _ => return Err(self.error("expected ',' or '}' in object")),
            }
        }
        Ok(JsonValue::Object(pairs))
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, ExtractError> {
        self.expect('[')?;
        let mut items = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            items.push(self.parse_value(depth + 1)?);
            self.skip_ws();
            match self.bump() {
                Some(',') => continue,
                Some(']') => break,
                _ => return Err(self.error("expected ',' or ']' in array")),
            }
        }
        Ok(JsonValue::Array(items))
    }

    fn parse_hex4(&mut self) -> Result<u32, ExtractError> {
        let mut code: u32 = 0;
        for _ in 0..4 {
            let Some(ch) = self.bump() else {
                return Err(self.error("unterminated \\u escape"));
            };
            let Some(digit) = ch.to_digit(16) else {
                return Err(self.error("bad \\u escape"));
            };
            code = code * 16 + digit;
        }
        Ok(code)
    }

    fn parse_string(&mut self) -> Result<String, ExtractError> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            let Some(ch) = self.bump() else {
                return Err(self.error("unterminated string"));
            };
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let Some(esc) = self.bump() else {
                        return Err(self.error("unterminated escape"));
                    };
                    match esc {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000C}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let first = self.parse_hex4()?;
                            if (0xD800..0xDC00).contains(&first) {
                                if self.bump() != Some('\\') || self.bump() != Some('u') {
                                    return Err(self.error("lone high surrogate"));
                                }
                                let second = self.parse_hex4()?;
                                if !(0xDC00..0xE000).contains(&second) {
                                    return Err(self.error("lone high surrogate"));
                                }
                                let combined = 0x10000 + (((first - 0xD800) << 10) | (second - 0xDC00));
                                out.push(char::from_u32(combined).ok_or_else(|| self.error("bad \\u escape"))?);
                            } else if (0xDC00..0xE000).contains(&first) {
                                return Err(self.error("lone low surrogate"));
                            } else {
                                out.push(char::from_u32(first).ok_or_else(|| self.error("bad \\u escape"))?);
                            }
                        }
                        _ => return Err(self.error("bad escape")),
                    }
                }
                c if (c as u32) < 0x20 => return Err(self.error("control character in string")),
                c => out.push(c),
            }
        }
    }

    fn parse_number(&mut self) -> Result<JsonValue, ExtractError> {
        let start = self.pos;
        if self.peek() == Some('-') {
            self.pos += 1;
        }
        let Some(first) = self.peek() else {
            return Err(self.error("bad number"));
        };
        if first == '0' {
            self.pos += 1;
            if matches!(self.peek(), Some('0'..='9')) {
                return Err(self.error("leading zero in number"));
            }
        } else if first.is_ascii_digit() {
            while matches!(self.peek(), Some('0'..='9')) {
                self.pos += 1;
            }
        } else {
            return Err(self.error("bad number"));
        }
        if matches!(self.peek(), Some('.' | 'e' | 'E')) {
            return Err(self.error("non-integer numbers are not supported"));
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        if let Some(magnitude) = text.strip_prefix('-') {
            let magnitude: u64 = magnitude.parse().map_err(|_| self.error("integer out of range"))?;
            if magnitude == 0 {
                Ok(JsonValue::Int(0))
            } else if magnitude == 9_223_372_036_854_775_808 {
                Ok(JsonValue::Int(i64::MIN))
            } else if magnitude < 9_223_372_036_854_775_808 {
                Ok(JsonValue::Int(-(magnitude as i64)))
            } else {
                Err(self.error("integer out of range"))
            }
        } else if let Ok(v) = text.parse::<i64>() {
            Ok(JsonValue::Int(v))
        } else if let Ok(v) = text.parse::<u64>() {
            Ok(JsonValue::UInt(v))
        } else {
            Err(self.error("integer out of range"))
        }
    }
}

/// Minimal JSON reader for `expected-v*.json` files and manifests:
/// objects/arrays/strings (incl. `\uXXXX` surrogate pairs)/ints/
/// bools/null. Non-integer numbers are refused (no float variant).
pub fn json_parse(text: &str) -> Result<JsonValue, ExtractError> {
    let mut parser = JsonParser { chars: text.chars().collect(), pos: 0 };
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.chars.len() {
        return Err(parser.error("trailing characters after JSON value"));
    }
    Ok(value)
}

/// Directory holding the `expected-v*.json` hash tables. The empty
/// path is the embedded-files fallback (see [`resolve_data_dir`]):
/// [`load_expected`] then parses the shipped copies compiled in, and
/// write-back must be skipped in that mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataDir(pub PathBuf);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedVersion {
    pub display_version: String,
    pub version: u64,
    pub exefs_sha256: BTreeMap<String, String>,
    pub romfs_size: u64,
    pub romfs_sha256: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExpectedVersions(pub BTreeMap<String, ExpectedVersion>);

impl ExpectedVersions {
    pub fn get(&self, display_version: &str) -> Option<&ExpectedVersion> {
        self.0.get(display_version)
    }
}

const EMBEDDED_EXPECTED_1_0_0: &str = include_str!("../../../../tools/data/expected-v1.0.0.json");
const EMBEDDED_EXPECTED_1_0_1: &str = include_str!("../../../../tools/data/expected-v1.0.1.json");

fn data_dir_candidates(exe_dir: Option<&Path>, cwd: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    if let Some(dir) = exe_dir {
        candidates.push(dir.join("tools/data"));
        candidates.push(dir.join("_internal/tools/data"));
        candidates.push(dir.join("../../../tools/data"));
    }
    candidates.push(cwd.join("tools/data"));
    candidates
}

fn select_data_dir(candidates: &[PathBuf]) -> DataDir {
    for candidate in candidates {
        if candidate.is_dir() {
            return DataDir(candidate.clone());
        }
    }
    DataDir(PathBuf::new())
}

/// Resolve the expected-data directory: `SKYWARDEXTRACT_DATA` env >
/// `<exe_dir>/tools/data` > `<exe_dir>/_internal/tools/data`
/// (transition) > `<exe_dir>/../../../tools/data` (cargo/helper
/// layouts) > `./tools/data` > embedded (empty path). An explicit env
/// path is returned even when absent, so a fixture harness pointing it
/// at an empty temp dir sees an empty version map, not the embedded
/// tables.
pub fn resolve_data_dir() -> DataDir {
    if let Ok(env) = std::env::var("SKYWARDEXTRACT_DATA") {
        if !env.is_empty() {
            return DataDir(PathBuf::from(env));
        }
    }
    let exe_dir = std::env::current_exe().ok().and_then(|exe| exe.parent().map(Path::to_path_buf));
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    select_data_dir(&data_dir_candidates(exe_dir.as_deref(), &cwd))
}

fn expected_version_from_json(value: &JsonValue, source: &str) -> Result<ExpectedVersion, ExtractError> {
    let display_version = value
        .get("display_version")
        .and_then(|v| v.as_str())
        .ok_or_else(|| err(format!("Invalid expected data in {source}: missing display_version")))?
        .to_string();
    let version = value.get("version").and_then(|v| v.as_u64()).unwrap_or(0);
    let mut exefs_sha256 = BTreeMap::new();
    if let Some(JsonValue::Object(files)) = value.get("exefs_sha256") {
        for (name, hash) in files {
            let Some(hash) = hash.as_str() else {
                return Err(err(format!("Invalid expected data in {source}: exefs_sha256.{name} is not a string")));
            };
            exefs_sha256.insert(name.clone(), hash.to_string());
        }
    }
    let romfs_size = value.get("romfs").and_then(|r| r.get("size")).and_then(|v| v.as_u64()).unwrap_or(0);
    let romfs_sha256 =
        value.get("romfs").and_then(|r| r.get("sha256")).and_then(|v| v.as_str()).unwrap_or("").to_string();
    Ok(ExpectedVersion { display_version, version, exefs_sha256, romfs_size, romfs_sha256 })
}

/// `{display version: data}` from every `expected-v*.json` in the
/// data dir (`tools/extract.py:230-236`). Files absent — or the
/// directory itself absent — is an empty map, silently. The embedded
/// fallback (empty [`DataDir`] path) parses the two shipped tables.
pub fn load_expected(data: &DataDir) -> Result<ExpectedVersions, ExtractError> {
    let mut versions = ExpectedVersions(BTreeMap::new());
    if data.0.as_os_str().is_empty() {
        for text in [EMBEDDED_EXPECTED_1_0_0, EMBEDDED_EXPECTED_1_0_1] {
            let parsed = json_parse(text)?;
            let version = expected_version_from_json(&parsed, "embedded expected data")?;
            versions.0.insert(version.display_version.clone(), version);
        }
        return Ok(versions);
    }
    if !data.0.is_dir() {
        return Ok(versions);
    }
    let mut paths: Vec<PathBuf> = Vec::new();
    let entries = std::fs::read_dir(&data.0).map_err(|e| err(e.to_string()))?;
    for entry in entries {
        let entry = entry.map_err(|e| err(e.to_string()))?;
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if name.starts_with("expected-v") && name.ends_with(".json") && path.is_file() {
            paths.push(path);
        }
    }
    paths.sort();
    for path in paths {
        let text = std::fs::read_to_string(&path).map_err(|e| err(format!("{}: {e}", path.display())))?;
        let parsed = json_parse(&text).map_err(|e| err(format!("{}: {e}", path.display())))?;
        let version = expected_version_from_json(&parsed, &path.display().to_string())?;
        versions.0.insert(version.display_version.clone(), version);
    }
    Ok(versions)
}

/// The base game's title id (`tools/extract.py:47`).
pub const GAME_TITLE_ID: &str = "01002DA013484000";
/// The update NSP's title id: the base id with bit 0x800 set (`:48`).
pub const UPDATE_TITLE_ID: &str = "01002DA013484800";

/// One NCA from `nca_inventory` (port of the record dict at
/// `tools/extract.py:201-210`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NcaRecord {
    pub name: String,
    pub nca_offset: u64,
    pub size: u64,
    pub content_type: u8,
    pub plain: bool,
    pub title_id: String,
}

enum AesBlockCipher {
    Aes128(Aes128),
    Aes192(Aes192),
    Aes256(Aes256),
}

impl AesBlockCipher {
    fn new(key: &[u8]) -> Result<Self, ExtractError> {
        match key.len() {
            16 => Ok(Self::Aes128(Aes128::new(aes::cipher::generic_array::GenericArray::from_slice(key)))),
            24 => Ok(Self::Aes192(Aes192::new(aes::cipher::generic_array::GenericArray::from_slice(key)))),
            32 => Ok(Self::Aes256(Aes256::new(aes::cipher::generic_array::GenericArray::from_slice(key)))),
            _ => Err(err(format!("Invalid key size ({}) for AES.", key.len() * 8))),
        }
    }

    fn encrypt_block(&self, block: &mut [u8; 16]) {
        let mut block_generic = aes::Block::clone_from_slice(block);
        match self {
            Self::Aes128(cipher) => cipher.encrypt_block(&mut block_generic),
            Self::Aes192(cipher) => cipher.encrypt_block(&mut block_generic),
            Self::Aes256(cipher) => cipher.encrypt_block(&mut block_generic),
        }
        block.copy_from_slice(&block_generic);
    }

    fn decrypt_block(&self, block: &mut [u8; 16]) {
        let mut block_generic = aes::Block::clone_from_slice(block);
        match self {
            Self::Aes128(cipher) => cipher.decrypt_block(&mut block_generic),
            Self::Aes192(cipher) => cipher.decrypt_block(&mut block_generic),
            Self::Aes256(cipher) => cipher.decrypt_block(&mut block_generic),
        }
        block.copy_from_slice(&block_generic);
    }
}

/// AES-ECB decrypt of whole blocks (port of the Python
/// `decrypt(key, modes.ECB(), blocks)` call sites, `:56-58,194-198`).
/// Key lengths 16/24/32 only, with `cryptography`'s refusal texts.
pub fn aes_ecb_decrypt(key: &[u8], blocks: &[u8]) -> Result<Vec<u8>, ExtractError> {
    let cipher = AesBlockCipher::new(key)?;
    if !blocks.len().is_multiple_of(16) {
        return Err(err("The length of the provided data is not a multiple of the block length."));
    }
    let mut out = blocks.to_vec();
    for chunk in out.as_chunks_mut::<16>().0 {
        cipher.decrypt_block(chunk);
    }
    Ok(out)
}

/// AES-CTR over `data` in encrypt direction (CTR encryption and
/// decryption are the same keystream XOR; `tools/extract.py:181-183`
/// only ever decrypts). The counter is the full 128-bit big-endian
/// IV incremented per block. Callers handle the discard-prefix by
/// slicing exactly as Python does (`ctr_apply(...)[absolute-aligned:]`).
pub fn aes_ctr_crypt(key: &[u8], iv: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, ExtractError> {
    let cipher = AesBlockCipher::new(key)?;
    let mut out = Vec::with_capacity(data.len());
    let mut counter = u128::from_be_bytes(*iv);
    for chunk in data.chunks(16) {
        let mut block = counter.to_be_bytes();
        cipher.encrypt_block(&mut block);
        out.extend(chunk.iter().zip(block.iter()).map(|(byte, key_byte)| byte ^ key_byte));
        counter = counter.wrapping_add(1);
    }
    Ok(out)
}

/// AES-XTS decrypt of one sector (whole 16-byte blocks).
///
/// The plan's locked `xts = "0.2"` crate does not exist on crates.io
/// (the `xts` name has only a 0.0.0 placeholder, verified against the
/// registry), so the XTS glue is implemented here over the audited
/// `aes` block primitives and pinned by `cryptography` known-answer
/// vectors (tweaks 0 and 5 over a full 512-byte sector). Decrypt per
/// IEEE 1619 XEX: `P = Dec_K1(C ^ T) ^ T`, `T = Enc_K2(tweak)` then
/// multiplied by x in GF(2^128) per block (little-endian polynomial,
/// reduction 0x87). Only called with the 512-byte header sectors of
/// `read_nca_header`, so ciphertext stealing for a partial final
/// block is unreachable and refused.
fn xts_decrypt_sector(key: &[u8], tweak: &[u8; 16], data: &[u8]) -> Result<Vec<u8>, ExtractError> {
    // Key validation in Python's construction order (`Cipher(AES(key),
    // XTS(tweak))`): a non-AES key size fails as AES first, then a
    // valid AES size that XTS cannot use fails as XTS.
    let (data_cipher, tweak_cipher) = match key.len() {
        32 => (
            AesBlockCipher::Aes128(Aes128::new(aes::cipher::generic_array::GenericArray::from_slice(&key[..16]))),
            AesBlockCipher::Aes128(Aes128::new(aes::cipher::generic_array::GenericArray::from_slice(&key[16..]))),
        ),
        64 => (
            AesBlockCipher::Aes256(Aes256::new(aes::cipher::generic_array::GenericArray::from_slice(&key[..32]))),
            AesBlockCipher::Aes256(Aes256::new(aes::cipher::generic_array::GenericArray::from_slice(&key[32..]))),
        ),
        16 | 24 => {
            return Err(err(
                "The XTS specification requires a 256-bit key for AES-128-XTS and 512-bit key for AES-256-XTS",
            ))
        }
        _ => return Err(err(format!("Invalid key size ({}) for AES.", key.len() * 8))),
    };
    if data.is_empty() {
        return Ok(Vec::new());
    }
    if data.len() < 16 {
        return Err(err(
            "In XTS mode you must supply at least a full block in the first update call. For AES this is 16 bytes.",
        ));
    }
    if !data.len().is_multiple_of(16) {
        return Err(err("The length of the provided data is not a multiple of the block length."));
    }
    let mut tweak_block = *tweak;
    tweak_cipher.encrypt_block(&mut tweak_block);
    let mut out = Vec::with_capacity(data.len());
    for chunk in data.as_chunks::<16>().0 {
        let mut block: [u8; 16] = *chunk;
        for (byte, tweak_byte) in block.iter_mut().zip(tweak_block.iter()) {
            *byte ^= tweak_byte;
        }
        data_cipher.decrypt_block(&mut block);
        for (byte, tweak_byte) in block.iter_mut().zip(tweak_block.iter()) {
            *byte ^= tweak_byte;
        }
        out.extend_from_slice(&block);
        // Multiply the tweak by x: little-endian u128 shift left,
        // reducing by x^7 + x^2 + x + 1 (0x87) on carry out.
        let value = u128::from_le_bytes(tweak_block);
        let reduced = (value << 1) ^ if value >> 127 == 1 { 0x87 } else { 0 };
        tweak_block = reduced.to_le_bytes();
    }
    Ok(out)
}

/// Keep encrypted title keys in memory only; a personalized ticket
/// never provides a common key. Port of `common_tickets`
/// (`tools/extract.py:140-158`), checks in Python's order.
pub fn common_tickets(
    src: &mut dyn SeekRead,
    entries: &[ContainerEntry],
) -> Result<HashMap<[u8; 16], [u8; 16]>, ExtractError> {
    let mut tickets: HashMap<[u8; 16], [u8; 16]> = HashMap::new();
    for entry in entries {
        if !entry.name.to_lowercase().ends_with(".tik") {
            continue;
        }
        if entry.size < 4 {
            return Err(err("Truncated NSP ticket"));
        }
        let sig_bytes = src.read_at(entry.offset, 4)?;
        let sig = u32::from_le_bytes(sig_bytes[..4].try_into().unwrap());
        let body: u64 = match sig {
            0x10000 | 0x10003 => 0x240,
            0x10001 | 0x10004 => 0x140,
            0x10002 | 0x10005 => 0x80,
            _ => return Err(err("Unsupported NSP ticket signature type")),
        };
        if entry.size < body + 0x180 {
            return Err(err("Truncated NSP ticket body"));
        }
        let at = entry.offset.checked_add(body).ok_or_else(|| err("Truncated input"))?;
        let data = src.read_at(at, 0x180)?;
        if data[0x141] != 0 {
            return Err(err("Personalized NSP tickets are unsupported; a common ticket is required"));
        }
        let rights: [u8; 16] = data[0x160..0x170].try_into().unwrap();
        let key: [u8; 16] = data[0x40..0x50].try_into().unwrap();
        if let Some(existing) = tickets.get(&rights) {
            if existing != &key {
                return Err(err("Conflicting NSP tickets"));
            }
        }
        tickets.insert(rights, key);
    }
    Ok(tickets)
}

/// `(header, plain)`: plain is a decrypted dump's NCA (`.dnsp` /
/// `.dxci`), whose header and sections are in the clear. Port of
/// `read_nca_header` (`tools/extract.py:161-178`): encrypted headers
/// are AES-XTS over the six 512-byte sectors, tweak `i` big-endian.
pub fn read_nca_header(
    src: &mut dyn SeekRead,
    offset: u64,
    size: u64,
    keys: &HashMap<String, Vec<u8>>,
) -> Result<([u8; 0xC00], bool), ExtractError> {
    if size < 0xC00 {
        return Err(err("Truncated NCA header"));
    }
    let raw = src.read_at(offset, 0xC00)?;
    let plain = &raw[0x200..0x204] == b"NCA3";
    let hdr_vec: Vec<u8> = if plain {
        raw
    } else {
        let Some(header_key) = keys.get("header_key") else {
            return Err(err("This package is encrypted: prod.keys is needed (a decrypted .dnsp / .dxci needs none)"));
        };
        let mut joined = Vec::with_capacity(0xC00);
        for i in 0..6usize {
            let mut tweak = [0u8; 16];
            tweak[8..16].copy_from_slice(&(i as u64).to_be_bytes());
            joined.extend(xts_decrypt_sector(header_key, &tweak, &raw[i * 512..(i + 1) * 512])?);
        }
        if &joined[0x200..0x204] != b"NCA3" {
            return Err(err(
                "The package could not be decrypted: this prod.keys does not match it, or the .nsp is damaged",
            ));
        }
        joined
    };
    let size_field = u64::from_le_bytes(hdr_vec[0x208..0x210].try_into().unwrap());
    if size_field != size {
        return Err(err("NCA size does not match container entry"));
    }
    for i in 0..4 {
        let at = 0x240 + i * 16;
        let start = u64::from(u32::from_le_bytes(hdr_vec[at..at + 4].try_into().unwrap()));
        let end = u64::from(u32::from_le_bytes(hdr_vec[at + 4..at + 8].try_into().unwrap()));
        let in_bounds =
            (start == 0 && end == 0) || (0xC00 <= start * 512 && start * 512 < end * 512 && end * 512 <= size);
        if !in_bounds {
            return Err(err("NCA section out of bounds"));
        }
    }
    let mut hdr = [0u8; 0xC00];
    hdr.copy_from_slice(&hdr_vec);
    Ok((hdr, plain))
}

fn ctr_iv_inner(fs: &[u8], aligned_abs: u64, generation: Option<u32>) -> [u8; 16] {
    let mut iv = [0u8; 16];
    // `fs[0x140:0x148][::-1]` (`tools/extract.py:274,337`); `fs` is the
    // 0x200-byte FS header slice of the NCA header.
    for (i, byte) in iv[..8].iter_mut().enumerate() {
        *byte = fs[0x147 - i];
    }
    if let Some(generation) = generation {
        // CTR-EX (`:338-340`): keep the first 4 high bytes, replace
        // the next 4 with the subsection generation, big-endian.
        iv[4..8].copy_from_slice(&generation.to_be_bytes());
    }
    iv[8..16].copy_from_slice(&(aligned_abs / 16).to_be_bytes());
    iv
}

/// Plain CTR IV for a section read at block-aligned absolute offset
/// `aligned_abs` (`tools/extract.py:274`).
pub fn ctr_iv(fs: &[u8], aligned_abs: u64) -> [u8; 16] {
    ctr_iv_inner(fs, aligned_abs, None)
}

/// CTR-EX IV: like [`ctr_iv`], but the generation replaces IV bytes
/// 4..8, as for BKTR patched subsections (`tools/extract.py:338-340`).
pub fn ctr_iv_ex(fs: &[u8], aligned_abs: u64, generation: u32) -> [u8; 16] {
    ctr_iv_inner(fs, aligned_abs, Some(generation))
}

/// The section CTR key for an NCA: the ticket key ECB-decrypted under
/// `titlekek_<gen:02x>` for rights-managed NCAs, else the key-area
/// slice `[32:48]` ECB-decrypted under
/// `key_area_key_<application|ocean|system>_<gen:02x>`. Port of
/// `nca_ctr_key` (`tools/extract.py:186-198`); generation is
/// `max(hdr[0x206], hdr[0x220]) - 1`, clamped at 0.
pub fn nca_ctr_key(
    hdr: &[u8],
    keys: &HashMap<String, Vec<u8>>,
    tickets: &HashMap<[u8; 16], [u8; 16]>,
) -> Result<[u8; 16], ExtractError> {
    let generation = hdr[0x206].max(hdr[0x220]).saturating_sub(1);
    let rights: [u8; 16] = hdr[0x230..0x240].try_into().unwrap();
    if rights != [0u8; 16] {
        let Some(ticket_key) = tickets.get(&rights) else {
            return Err(err("Missing common ticket for rights-managed NCA in the NSP"));
        };
        let keyname = format!("titlekek_{generation:02x}");
        let Some(titlekek) = keys.get(&keyname) else {
            return Err(err(format!(
                "prod.keys has no {keyname}: it was dumped from a console with older firmware than this game needs; dump it again after updating the console"
            )));
        };
        let decrypted = aes_ecb_decrypt(titlekek, ticket_key)?;
        let mut key = [0u8; 16];
        key.copy_from_slice(&decrypted);
        return Ok(key);
    }
    if hdr[0x207] >= 3 {
        return Err(err("Unsupported NCA key area"));
    }
    let area = ["application", "ocean", "system"][hdr[0x207] as usize];
    let keyname = format!("key_area_key_{area}_{generation:02x}");
    let Some(key_area_key) = keys.get(&keyname) else {
        return Err(err(format!(
            "prod.keys has no {keyname}: it was dumped from a console with older firmware than this game needs; dump it again after updating the console"
        )));
    };
    let decrypted = aes_ecb_decrypt(key_area_key, &hdr[0x300..0x340])?;
    Ok(decrypted[32..48].try_into().unwrap())
}

/// Inventory of the `.nca` entries (port of `nca_inventory`,
/// `tools/extract.py:201-210`): `(record, header)` per NCA, in entry
/// order.
pub fn nca_inventory(
    src: &mut dyn SeekRead,
    entries: &[ContainerEntry],
    keys: &HashMap<String, Vec<u8>>,
) -> Result<Vec<(NcaRecord, [u8; 0xC00])>, ExtractError> {
    let mut records = Vec::new();
    for entry in entries {
        if !entry.name.to_lowercase().ends_with(".nca") {
            continue;
        }
        let (hdr, plain) = read_nca_header(src, entry.offset, entry.size, keys)?;
        let record = NcaRecord {
            name: entry.name.clone(),
            nca_offset: entry.offset,
            size: entry.size,
            content_type: hdr[0x205],
            plain,
            title_id: format!("{:016X}", u64::from_le_bytes(hdr[0x210..0x218].try_into().unwrap())),
        };
        records.push((record, hdr));
    }
    Ok(records)
}

/// The one Program NCA of Skyward Sword HD (port of `program_nca`,
/// `tools/extract.py:213-227`): both packages carry the base title id
/// on their Program NCA, so with `update` the Meta NCA (content type
/// 1) must carry the update title id.
pub fn program_nca(
    records: &[(NcaRecord, [u8; 0xC00])],
    update: bool,
) -> Result<(NcaRecord, [u8; 0xC00]), ExtractError> {
    let programs: Vec<&(NcaRecord, [u8; 0xC00])> =
        records.iter().filter(|(record, _hdr)| record.content_type == 0).collect();
    if programs.len() != 1 {
        return Err(err("Expected one Program NCA; updates, DLC and combined packages are unsupported"));
    }
    let (record, hdr) = programs[0];
    if record.title_id != GAME_TITLE_ID {
        return Err(err(format!(
            "This package is not the base game of Skyward Sword HD (expected title {GAME_TITLE_ID}, found {})",
            record.title_id
        )));
    }
    let is_update = records.iter().any(|(record, _hdr)| record.content_type == 1 && record.title_id == UPDATE_TITLE_ID);
    if update && !is_update {
        return Err(err("The file is not the Skyward Sword HD update"));
    }
    Ok((record.clone(), *hdr))
}

/// Random-access section reader (RomFS/BKTR compose these):
/// `read(rel, size, generation)` — `generation` selects the CTR-EX
/// IV when `Some`, as for BKTR patched subsections.
pub trait SectionRead {
    fn read(&mut self, rel: u64, size: usize, generation: Option<u32>) -> Result<Vec<u8>, ExtractError>;
}

/// Section reader over a package source: the `section_read`/`read`
/// closures of `tools/extract.py:270-276,332-341` as one type.
/// `secstart`/`secsize` are the header section's byte start/size and
/// `fs` its 0x200-byte FS header (`hdr[0x400+512*i .. 0x600+512*i]`);
/// `ctr_key: None` is a plain NCA's pass-through. Reads align down
/// to 16 bytes, decrypt from the aligned IV, and slice off the
/// prefix, exactly as Python. The two Python closures refuse
/// out-of-bounds reads with different texts (`Section read out of bounds`
/// for ExeFS, `Section bounds` for RomFS); the former is the default
/// and [`NcaSectionReader::with_bounds_message`] selects the latter.
pub struct NcaSectionReader<'a> {
    src: &'a mut dyn SeekRead,
    nca_offset: u64,
    ctr_key: Option<[u8; 16]>,
    secstart: u64,
    secsize: u64,
    fs: Vec<u8>,
    bounds_message: &'static str,
}

impl<'a> NcaSectionReader<'a> {
    pub fn new(
        src: &'a mut dyn SeekRead,
        nca_offset: u64,
        ctr_key: Option<[u8; 16]>,
        secstart: u64,
        secsize: u64,
        fs: &[u8],
    ) -> Self {
        Self {
            src,
            nca_offset,
            ctr_key,
            secstart,
            secsize,
            fs: fs.to_vec(),
            bounds_message: "Section read out of bounds",
        }
    }

    /// Select the out-of-bounds refusal text (see the type docs).
    pub fn with_bounds_message(mut self, message: &'static str) -> Self {
        self.bounds_message = message;
        self
    }
}

impl SectionRead for NcaSectionReader<'_> {
    fn read(&mut self, rel: u64, size: usize, generation: Option<u32>) -> Result<Vec<u8>, ExtractError> {
        if rel as u128 + size as u128 > self.secsize as u128 {
            return Err(err(self.bounds_message));
        }
        let absolute = self.secstart.checked_add(rel).ok_or_else(|| err(self.bounds_message))?;
        let aligned = absolute & !15;
        let skip = (absolute - aligned) as usize;
        let iv = match generation {
            None => ctr_iv(&self.fs, aligned),
            Some(generation) => ctr_iv_ex(&self.fs, aligned, generation),
        };
        let read_len = size.checked_add(skip).ok_or_else(|| err("Invalid/big read"))?;
        let at = self.nca_offset.checked_add(aligned).ok_or_else(|| err(self.bounds_message))?;
        let data = self.src.read_at(at, read_len)?;
        let plain = match &self.ctr_key {
            None => data,
            Some(key) => aes_ctr_crypt(key, &iv, &data)?,
        };
        Ok(plain[skip..].to_vec())
    }
}

fn sha256_of(data: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(data);
    hasher.finalize().into()
}

/// `st_mtime_ns` as a JSON value (`tools/extract.py:294`): unsigned
/// epoch nanoseconds for ordinary files.
fn mtime_ns_json(metadata: &std::fs::Metadata) -> Result<JsonValue, ExtractError> {
    let modified = metadata.modified().map_err(|e| err(e.to_string()))?;
    systemtime_mtime_ns_json(modified)
}

/// [`mtime_ns_json`] over an explicit `SystemTime` (the conversion
/// itself, testable without filesystem timestamps). Python emits a
/// big int for out-of-range mtimes; Rust refuses with its own message
/// — not the `Invalid/big read` size-cap text — when the epoch
/// nanoseconds fit neither `u64` (past ~2554) nor, negatively, `i64`.
fn systemtime_mtime_ns_json(modified: std::time::SystemTime) -> Result<JsonValue, ExtractError> {
    match modified.duration_since(std::time::UNIX_EPOCH) {
        Ok(duration) => u64::try_from(duration.as_nanos())
            .map(JsonValue::UInt)
            .map_err(|_| err("File modification time out of range")),
        Err(error) => {
            let negative = error.duration().as_nanos();
            if negative <= i64::MAX as u128 {
                Ok(JsonValue::Int(-(negative as i64)))
            } else {
                Err(err("File modification time out of range"))
            }
        }
    }
}

/// One `nca_inventory`/`program` record as JSON, in Python's dict order
/// (`tools/extract.py:207-208`).
fn nca_record_json(record: &NcaRecord) -> JsonValue {
    JsonValue::Object(vec![
        ("name".to_string(), JsonValue::Str(record.name.clone())),
        ("nca_offset".to_string(), JsonValue::UInt(record.nca_offset)),
        ("size".to_string(), JsonValue::UInt(record.size)),
        ("content_type".to_string(), JsonValue::UInt(u64::from(record.content_type))),
        ("plain".to_string(), JsonValue::Bool(record.plain)),
        ("title_id".to_string(), JsonValue::Str(record.title_id.clone())),
    ])
}

/// Extract the ExeFS of the base or update Program NCA into `output/`
/// and write the extraction manifest next to it; returns the manifest
/// (port of `extract_exefs`, `tools/extract.py:247-302`). The check
/// order is Python's exactly — refusal precedence is observable — and
/// the output directory is only created once a section's hashes and
/// inner PFS0 have verified, so refusals leave no partial tree. A
/// plain NCA's section reads pass through; an encrypted NCA's go
/// through its CTR key via [`NcaSectionReader`].
pub fn extract_exefs(game: &Path, keys: Option<&Path>, output: &Path, update: bool) -> Result<JsonValue, ExtractError> {
    let parent = output.parent().map(Path::to_path_buf).unwrap_or_else(|| PathBuf::from("."));
    let manifest_path = parent.join("extraction-manifest.json");
    if manifest_path.exists() {
        return Err(err("ExeFS already extracted"));
    }
    let keys = load_keys(keys)?;
    let mut file = std::fs::File::open(game).map_err(|e| err(e.to_string()))?;
    let (kind, entries) = container_entries(&mut file)?;
    let tickets = common_tickets(&mut file, &entries)?;
    let records = nca_inventory(&mut file, &entries, &keys)?;
    let (record, hdr) = program_nca(&records, update)?;
    let ctr_key: Option<[u8; 16]> = if record.plain { None } else { Some(nca_ctr_key(&hdr, &keys, &tickets)?) };
    for i in 0..4usize {
        let at = 0x240 + 16 * i;
        let start = u64::from(u32::from_le_bytes(hdr[at..at + 4].try_into().unwrap()));
        let end = u64::from(u32::from_le_bytes(hdr[at + 4..at + 8].try_into().unwrap()));
        if start == 0 {
            continue;
        }
        let fs = &hdr[0x400 + 512 * i..0x600 + 512 * i];
        if sha256_of(fs)[..] != hdr[0x280 + 32 * i..0x2A0 + 32 * i] {
            return Err(err("FS header hash mismatch"));
        }
        if fs[2..4] != [1, 2] {
            continue;
        }
        if fs[4] != 3 {
            return Err(err("Only AES-CTR ExeFS is supported"));
        }
        let blocksize = u32::from_le_bytes(fs[0x28..0x2C].try_into().unwrap());
        let levels = u32::from_le_bytes(fs[0x2C..0x30].try_into().unwrap());
        let hashoff = u64::from_le_bytes(fs[0x30..0x38].try_into().unwrap());
        let hashsize = u64::from_le_bytes(fs[0x38..0x40].try_into().unwrap());
        let pfsoff = u64::from_le_bytes(fs[0x40..0x48].try_into().unwrap());
        let pfssize = u64::from_le_bytes(fs[0x48..0x50].try_into().unwrap());
        let secstart = start * 512;
        let secsize = end.checked_sub(start).map_or(0, |span| span * 512);
        if !(levels == 2 && blocksize > 0 && pfssize <= 512 * 1024 * 1024) {
            return Err(err("Unsupported ExeFS hash layout"));
        }

        let mut reader = NcaSectionReader::new(&mut file, record.nca_offset, ctr_key, secstart, secsize, fs);
        let hash_len = usize::try_from(hashsize).map_err(|_| err("Invalid/big read"))?;
        let hashes = reader.read(hashoff, hash_len, None)?;
        if sha256_of(&hashes)[..] != fs[8..40] {
            return Err(err("ExeFS hash-table mismatch"));
        }
        let pfs_len = usize::try_from(pfssize).map_err(|_| err("Invalid/big read"))?;
        let pfs = reader.read(pfsoff, pfs_len, None)?;
        for (index, pos) in (0..pfs_len).step_by(blocksize as usize).enumerate() {
            let block_end = (pos + blocksize as usize).min(pfs_len);
            let expected_at = index * 32;
            let expected: &[u8] = if expected_at >= hashes.len() {
                &[]
            } else {
                &hashes[expected_at..(expected_at + 32).min(hashes.len())]
            };
            if &sha256_of(&pfs[pos..block_end])[..] != expected {
                return Err(err(format!("ExeFS block hash mismatch: {index}")));
            }
        }
        let mut cursor = std::io::Cursor::new(&pfs);
        let inner = partition_entries(&mut cursor, 0, pfs.len() as u64, b"PFS0", 24)?;
        if !inner.iter().any(|entry| entry.name == "main.npdm") {
            return Err(err("PFS0 is not ExeFS"));
        }
        // Resolve the manifest's source fields (including the mtime
        // conversion) before writing any files, so an out-of-range
        // mtime refuses here instead of after a partial tree.
        let metadata = std::fs::metadata(game).map_err(|e| err(e.to_string()))?;
        let source = std::fs::canonicalize(game).map_err(|e| err(e.to_string()))?;
        let source_mtime_ns = mtime_ns_json(&metadata)?;
        std::fs::create_dir_all(output).map_err(|e| err(e.to_string()))?;
        let mut extracted = Vec::with_capacity(inner.len());
        for entry in &inner {
            let data_start = entry.offset as usize;
            let data_end = data_start.checked_add(entry.size as usize).ok_or_else(|| err("Invalid/big read"))?;
            let data = &pfs[data_start..data_end];
            std::fs::write(output.join(&entry.name), data).map_err(|e| err(e.to_string()))?;
            extracted.push(JsonValue::Object(vec![
                ("name".to_string(), JsonValue::Str(entry.name.clone())),
                ("size".to_string(), JsonValue::UInt(data.len() as u64)),
                ("sha256".to_string(), JsonValue::Str(sha256_hex_of_bytes(data))),
            ]));
        }
        // Python re-reads the inventory for the manifest (`:296`), after
        // the files are written; mirror that rather than reusing `records`.
        let manifest_records = nca_inventory(&mut file, &entries, &keys)?;
        let manifest = JsonValue::Object(vec![
            ("source".to_string(), JsonValue::Str(source.to_string_lossy().into_owned())),
            ("source_size".to_string(), JsonValue::UInt(metadata.len())),
            ("source_mtime_ns".to_string(), source_mtime_ns),
            ("container".to_string(), JsonValue::Str(kind)),
            ("update".to_string(), JsonValue::Bool(update)),
            (
                "nca_inventory".to_string(),
                JsonValue::Array(manifest_records.iter().map(|(r, _hdr)| nca_record_json(r)).collect()),
            ),
            ("program".to_string(), nca_record_json(&record)),
            ("section_index".to_string(), JsonValue::Int(i as i64)),
            (
                "integrity".to_string(),
                JsonValue::Str(
                    "FS header, ExeFS hash table, and every ExeFS data block verified; RSA signatures not checked"
                        .to_string(),
                ),
            ),
            ("files".to_string(), JsonValue::Array(extracted)),
        ]);
        std::fs::write(&manifest_path, json_dumps_indent2(&manifest) + "\n").map_err(|e| err(e.to_string()))?;
        return Ok(manifest);
    }
    Err(err("No ExeFS section found"))
}

/// One name from a RomFS table (`index_romfs`'s nested `name`,
/// `tools/extract.py:479-483`): bounds-checked, UTF-8 (Python's decode
/// refusal, via [`partition_name`]), and unsafe names refused. The
/// empty name is allowed here — the root directory has one; empty file
/// names are refused by the caller, as in Python.
fn romfs_table_name(table: &[u8], off: u64, n: u64) -> Result<String, ExtractError> {
    if off as u128 + n as u128 > table.len() as u128 {
        return Err(err("Name bounds"));
    }
    let name = partition_name(&table[off as usize..(off + n) as usize])?;
    if name == "." || name == ".." || name.contains('/') || name.contains('\\') || name.contains('\0') {
        return Err(err("Unsafe path"));
    }
    Ok(name)
}

/// Index a RomFS image's files, sorted by path (port of `index_romfs`,
/// `tools/extract.py:465-508`): the header's dir/file tables are walked
/// with a stack in Python's order (sibling pushed before child), seen
/// sets refuse cycles, and every file's `h9 + data + size` must fit the
/// image. Each entry is `{path, offset, size}` with `offset` absolute
/// in the image (`h9 + data`).
pub fn index_romfs(path: &Path) -> Result<Vec<JsonValue>, ExtractError> {
    let mut file = std::fs::File::open(path).map_err(|e| err(e.to_string()))?;
    let header = file.read_at(0, 80)?;
    let mut h = [0u64; 10];
    for (i, field) in h.iter_mut().enumerate() {
        *field = u64::from_le_bytes(header[i * 8..i * 8 + 8].try_into().unwrap());
    }
    if h[0] != 80 {
        return Err(err("RomFS header"));
    }
    let length = file.len();
    for (off, size) in [(h[1], h[2]), (h[3], h[4]), (h[5], h[6]), (h[7], h[8])] {
        if off as u128 + size as u128 > length as u128 {
            return Err(err("RomFS table bounds"));
        }
    }
    let dirs_len = usize::try_from(h[4]).map_err(|_| err("Invalid/big read"))?;
    let dirs = file.read_at(h[3], dirs_len)?;
    let entries_len = usize::try_from(h[8]).map_err(|_| err("Invalid/big read"))?;
    let entries = file.read_at(h[7], entries_len)?;
    let mut files: Vec<JsonValue> = Vec::new();
    let mut seen_dirs: HashSet<u64> = HashSet::new();
    let mut seen_files: HashSet<u64> = HashSet::new();
    let mut paths: HashSet<String> = HashSet::new();
    let mut todo: Vec<(u64, String)> = vec![(0, String::new())];
    while let Some((off, parent)) = todo.pop() {
        if seen_dirs.contains(&off) || off as u128 + 24 > dirs.len() as u128 {
            return Err(err("Invalid/cyclic directory"));
        }
        seen_dirs.insert(off);
        let at = off as usize;
        let sibling = u64::from(u32::from_le_bytes(dirs[at + 4..at + 8].try_into().unwrap()));
        let child = u64::from(u32::from_le_bytes(dirs[at + 8..at + 12].try_into().unwrap()));
        let mut file_off = u64::from(u32::from_le_bytes(dirs[at + 12..at + 16].try_into().unwrap()));
        let n = u64::from(u32::from_le_bytes(dirs[at + 20..at + 24].try_into().unwrap()));
        let part = romfs_table_name(&dirs, off + 24, n)?;
        let prefix = if part.is_empty() { parent.clone() } else { format!("{parent}{part}/") };
        if sibling != 0xFFFF_FFFF {
            todo.push((sibling, parent.clone()));
        }
        if child != 0xFFFF_FFFF {
            todo.push((child, prefix.clone()));
        }
        while file_off != 0xFFFF_FFFF {
            if seen_files.contains(&file_off) || file_off as u128 + 32 > entries.len() as u128 {
                return Err(err("Invalid/cyclic file"));
            }
            seen_files.insert(file_off);
            let at = file_off as usize;
            let next_file = u64::from(u32::from_le_bytes(entries[at + 4..at + 8].try_into().unwrap()));
            let data = u64::from_le_bytes(entries[at + 8..at + 16].try_into().unwrap());
            let size = u64::from_le_bytes(entries[at + 16..at + 24].try_into().unwrap());
            let n = u64::from(u32::from_le_bytes(entries[at + 28..at + 32].try_into().unwrap()));
            let part = romfs_table_name(&entries, file_off + 32, n)?;
            if part.is_empty() {
                return Err(err("Empty file name"));
            }
            let filename = format!("{prefix}{part}");
            if paths.contains(&filename) || h[9] as u128 + data as u128 + size as u128 > length as u128 {
                return Err(err("Duplicate/out-of-bounds file"));
            }
            paths.insert(filename.clone());
            files.push(JsonValue::Object(vec![
                ("path".to_string(), JsonValue::Str(filename)),
                ("offset".to_string(), JsonValue::UInt(h[9] + data)),
                ("size".to_string(), JsonValue::UInt(size)),
            ]));
            file_off = next_file;
        }
    }
    files.sort_by(|a, b| a.get("path").and_then(|v| v.as_str()).cmp(&b.get("path").and_then(|v| v.as_str())));
    Ok(files)
}

/// SHA-256 of a block zero-padded to `block` bytes (`tools/extract.py:362-363`).
fn sha256_padded(payload: &[u8], block: usize) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(payload);
    let mut remaining = block - payload.len();
    const ZEROS: [u8; 8192] = [0; 8192];
    while remaining > 0 {
        let take = remaining.min(ZEROS.len());
        hasher.update(&ZEROS[..take]);
        remaining -= take;
    }
    hasher.finalize().into()
}

fn le_u32_at(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|s| u32::from_le_bytes(s.try_into().unwrap()))
}

fn le_u64_at(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..at + 8).map(|s| u64::from_le_bytes(s.try_into().unwrap()))
}

/// One BKTR relocation entry (`<QQI` at `tools/extract.py:401`):
/// `(virtual offset, physical offset, from the patch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BktrEntry {
    pub virtual_offset: u64,
    pub physical_offset: u64,
    pub patched: u32,
}

/// One BKTR subsection (`<QII` at `tools/extract.py:412`):
/// `(offset, reserved, counter)` — the counter is the AES-CTR-EX
/// generation of a patched range read at that physical offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BktrSubsection {
    pub offset: u64,
    pub reserved: u32,
    pub counter: u32,
}

fn bktr_read_table<R: SectionRead>(read: &mut R, rel: u64, size: u64) -> Result<Vec<u8>, ExtractError> {
    let size = usize::try_from(size).map_err(|_| err("Invalid/big read"))?;
    read.read(rel, size, None)
}

/// The BKTR tables of an update RomFS section: `(entries, subsections,
/// virtual_size)` (port of `bktr_tables`, `tools/extract.py:386-415`).
/// `read` reads the section with plain AES-CTR (the tables are not
/// CTR-EX). Bucket caps (818/1023), table-size floors, first-offset-0,
/// strict monotonicity and `patched ∈ {0,1}` are Python's exactly, in
/// Python's check order.
pub fn bktr_tables<R: SectionRead>(
    read: &mut R,
    fs: &[u8],
) -> Result<(Vec<BktrEntry>, Vec<BktrSubsection>, u64), ExtractError> {
    // Python unpacks the offsets out of the 0x200-byte FS header first
    // (`struct.error` if it is shorter); refuse a short header here
    // with the no-BKTR message instead of panicking.
    if fs.len() < 0x134 {
        return Err(err("Unsupported update RomFS (no BKTR tables)"));
    }
    let reloc_offset = le_u64_at(fs, 0x100).unwrap();
    let reloc_size = le_u64_at(fs, 0x108).unwrap();
    let sub_offset = le_u64_at(fs, 0x120).unwrap();
    let sub_size = le_u64_at(fs, 0x128).unwrap();
    if &fs[0x110..0x114] != b"BKTR" || &fs[0x130..0x134] != b"BKTR" {
        return Err(err("Unsupported update RomFS (no BKTR tables)"));
    }

    let raw = bktr_read_table(read, reloc_offset, reloc_size)?;
    let (hdr_buckets, virtual_size) = match (le_u32_at(&raw, 4), le_u64_at(&raw, 8)) {
        (Some(buckets), Some(virtual_size)) => (buckets, virtual_size),
        _ => return Err(err("Truncated BKTR relocation table")),
    };
    if hdr_buckets == 0 || reloc_size < 0x4000 * (1 + u64::from(hdr_buckets)) {
        return Err(err("Truncated BKTR relocation table"));
    }
    let mut entries: Vec<BktrEntry> = Vec::new();
    for i in 0..hdr_buckets as usize {
        let bucket = 0x4000 * (1 + i);
        let count = le_u32_at(&raw, bucket + 4).ok_or_else(|| err("Truncated BKTR relocation table"))?;
        if count > 818 {
            return Err(err("Invalid BKTR relocation bucket"));
        }
        for j in 0..count as usize {
            let at = bucket + 0x10 + 0x14 * j;
            let (Some(virtual_offset), Some(physical_offset), Some(patched)) =
                (le_u64_at(&raw, at), le_u64_at(&raw, at + 8), le_u32_at(&raw, at + 16))
            else {
                return Err(err("Truncated BKTR relocation table"));
            };
            entries.push(BktrEntry { virtual_offset, physical_offset, patched });
        }
    }
    let reloc_valid = !entries.is_empty()
        && entries[0].virtual_offset == 0
        && entries.windows(2).all(|w| w[0].virtual_offset < w[1].virtual_offset)
        && entries[entries.len() - 1].virtual_offset < virtual_size
        && entries.iter().all(|e| e.patched == 0 || e.patched == 1);
    if !reloc_valid {
        return Err(err("Invalid BKTR relocation table"));
    }

    let raw = bktr_read_table(read, sub_offset, sub_size)?;
    let Some(buckets) = le_u32_at(&raw, 4) else {
        return Err(err("Truncated BKTR subsection table"));
    };
    if buckets == 0 || sub_size < 0x4000 * (1 + u64::from(buckets)) {
        return Err(err("Truncated BKTR subsection table"));
    }
    let mut subsections: Vec<BktrSubsection> = Vec::new();
    for i in 0..buckets as usize {
        let bucket = 0x4000 * (1 + i);
        let count = le_u32_at(&raw, bucket + 4).ok_or_else(|| err("Truncated BKTR subsection table"))?;
        if count > 1023 {
            return Err(err("Invalid BKTR subsection bucket"));
        }
        for j in 0..count as usize {
            let at = bucket + 0x10 + 0x10 * j;
            let (Some(offset), Some(reserved), Some(counter)) =
                (le_u64_at(&raw, at), le_u32_at(&raw, at + 8), le_u32_at(&raw, at + 12))
            else {
                return Err(err("Truncated BKTR subsection table"));
            };
            subsections.push(BktrSubsection { offset, reserved, counter });
        }
    }
    let sub_valid = !subsections.is_empty()
        && subsections[0].offset == 0
        && subsections.windows(2).all(|w| w[0].offset < w[1].offset);
    if !sub_valid {
        return Err(err("Invalid BKTR subsection table"));
    }
    Ok((entries, subsections, virtual_size))
}

/// `read(relative, size)` of the base game's RomFS section (plain
/// AES-CTR), from the open base package `src` (port of
/// `base_romfs_reader`, `tools/extract.py:418-436`): finds the
/// `[0, 3, 3]` section and checks its FS-header hash.
pub fn base_romfs_reader<'a>(
    src: &'a mut dyn SeekRead,
    keys: &HashMap<String, Vec<u8>>,
) -> Result<NcaSectionReader<'a>, ExtractError> {
    let (_kind, entries) = container_entries(src)?;
    let (record, hdr) = program_nca(&nca_inventory(src, &entries, keys)?, false)?;
    let ctr_key: Option<[u8; 16]> =
        if record.plain { None } else { Some(nca_ctr_key(&hdr, keys, &common_tickets(src, &entries)?)?) };
    for i in 0..4usize {
        let at = 0x240 + 16 * i;
        let start = u64::from(u32::from_le_bytes(hdr[at..at + 4].try_into().unwrap()));
        let end = u64::from(u32::from_le_bytes(hdr[at + 4..at + 8].try_into().unwrap()));
        let fs = &hdr[0x400 + 512 * i..0x600 + 512 * i];
        if start != 0 && fs[2..5] == [0, 3, 3] {
            if sha256_of(fs)[..] != hdr[0x280 + 32 * i..0x2A0 + 32 * i] {
                return Err(err("FS header hash"));
            }
            let secsize = end.checked_sub(start).map_or(0, |span| span * 512);
            return Ok(NcaSectionReader::new(src, record.nca_offset, ctr_key, start * 512, secsize, fs)
                .with_bounds_message("Base section bounds"));
        }
    }
    Err(err("The base game has no RomFS section"))
}

/// `read(relative, size)` of the update's RomFS as the game sees it:
/// each range comes from the base or the patch (port of
/// `bktr_merged_reader`, `tools/extract.py:439-462`). Boundaries use
/// `bisect_right` semantics (`partition_point(s <= value)`), and a
/// patched range is clamped at the next subsection boundary before it
/// is read with that subsection's counter.
pub struct BktrMergedReader<P, B> {
    patch: P,
    base: B,
    entries: Vec<BktrEntry>,
    subsections: Vec<BktrSubsection>,
    entry_starts: Vec<u64>,
    sub_starts: Vec<u64>,
    virtual_size: u64,
}

impl<P: SectionRead, B: SectionRead> BktrMergedReader<P, B> {
    pub fn new(patch: P, fs: &[u8], base: B) -> Result<Self, ExtractError> {
        let mut patch = patch;
        let (entries, subsections, virtual_size) = bktr_tables(&mut patch, fs)?;
        let entry_starts = entries.iter().map(|e| e.virtual_offset).collect();
        let sub_starts = subsections.iter().map(|s| s.offset).collect();
        Ok(Self { patch, base, entries, subsections, entry_starts, sub_starts, virtual_size })
    }
}

/// Build the BKTR merged reader over a patch section reader and a base
/// section reader (see [`BktrMergedReader`]).
pub fn bktr_merged_reader<P: SectionRead, B: SectionRead>(
    patch: P,
    fs: &[u8],
    base: B,
) -> Result<BktrMergedReader<P, B>, ExtractError> {
    BktrMergedReader::new(patch, fs, base)
}

impl<P: SectionRead, B: SectionRead> SectionRead for BktrMergedReader<P, B> {
    fn read(&mut self, relative_in: u64, size_in: usize, _generation: Option<u32>) -> Result<Vec<u8>, ExtractError> {
        if relative_in as u128 + size_in as u128 > self.virtual_size as u128 {
            return Err(err("BKTR read out of bounds"));
        }
        let mut out: Vec<u8> = Vec::new();
        let mut relative = relative_in;
        let mut remaining = size_in;
        while remaining > 0 {
            // `bisect_right(starts, relative) - 1`; starts[0] == 0 was
            // validated, so the index is always in range.
            let i = self.entry_starts.partition_point(|&s| s <= relative) - 1;
            let entry = self.entries[i];
            let entry_end = self.entries.get(i + 1).map_or(self.virtual_size, |e| e.virtual_offset);
            let span = entry_end.checked_sub(relative).ok_or_else(|| err("BKTR read out of bounds"))?;
            let mut n = (remaining as u64).min(span);
            if n == 0 {
                return Err(err("BKTR read out of bounds"));
            }
            let where_off = entry
                .physical_offset
                .checked_add(relative - entry.virtual_offset)
                .ok_or_else(|| err("BKTR read out of bounds"))?;
            if entry.patched != 0 {
                // Clamp at the next subsection boundary: a subsection
                // boundary starts another counter (`:453-456`).
                let j = self.sub_starts.partition_point(|&s| s <= where_off) - 1;
                let sub = self.subsections[j];
                let sub_end = match self.subsections.get(j + 1) {
                    Some(next) => next.offset,
                    None => where_off.checked_add(n).ok_or_else(|| err("BKTR read out of bounds"))?,
                };
                let sub_span = sub_end.checked_sub(where_off).ok_or_else(|| err("BKTR read out of bounds"))?;
                n = n.min(sub_span);
                if n == 0 {
                    return Err(err("BKTR read out of bounds"));
                }
                let n = usize::try_from(n).map_err(|_| err("Invalid/big read"))?;
                out.extend_from_slice(&self.patch.read(where_off, n, Some(sub.counter))?);
                relative += n as u64;
                remaining -= n;
            } else {
                let n = usize::try_from(n).map_err(|_| err("Invalid/big read"))?;
                out.extend_from_slice(&self.base.read(where_off, n, None)?);
                relative += n as u64;
                remaining -= n;
            }
        }
        Ok(out)
    }
}

/// Verify all six IVFC levels of the Program NCA's RomFS, stream the
/// image to `output/romfs.bin`, index it, and write `index.json`;
/// returns the report (port of `extract_romfs`, `tools/extract.py:305-383`).
/// Levels below 5 are captured in memory as the next level's parent
/// hashes; level 5 is written and digested in 8 MiB read chunks, each
/// chunk's blocks verified before it is written, exactly as Python.
/// With `base` (an update NSP) the section is a BKTR patch: reads go
/// through [`bktr_merged_reader`] over [`base_romfs_reader`], so every
/// IVFC level is verified over the merged virtual image, exactly as
/// Python (`tools/extract.py:343-344`).
pub fn extract_romfs(
    game: &Path,
    keys: Option<&Path>,
    manifest: &JsonValue,
    output: &Path,
    base: Option<&Path>,
) -> Result<JsonValue, ExtractError> {
    if output.exists() {
        return Err(err("RomFS output already exists"));
    }
    let keys = load_keys(keys)?;
    let record_name = manifest
        .get("program")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| err("Invalid extraction manifest: missing program name"))?
        .to_string();
    let record_size = manifest
        .get("program")
        .and_then(|p| p.get("size"))
        .and_then(|v| v.as_u64())
        .ok_or_else(|| err("Invalid extraction manifest: missing program size"))?;
    let record_offset = manifest
        .get("program")
        .and_then(|p| p.get("nca_offset"))
        .and_then(|v| v.as_u64())
        .ok_or_else(|| err("Invalid extraction manifest: missing program nca_offset"))?;
    let mut file = std::fs::File::open(game).map_err(|e| err(e.to_string()))?;
    // Python opens the base package beside the update (`:314`), before
    // either package is parsed; its handle backs `base_romfs_reader`.
    let mut base_file: Option<std::fs::File> = match base {
        Some(base_path) => Some(std::fs::File::open(base_path).map_err(|e| err(e.to_string()))?),
        None => None,
    };
    let (_kind, entries) = container_entries(&mut file)?;
    let records = nca_inventory(&mut file, &entries, &keys)?;
    let (actual, hdr) = program_nca(&records, base.is_some())?;
    if actual.name != record_name || actual.size != record_size || actual.nca_offset != record_offset {
        return Err(err("Source Program NCA changed; extract ExeFS again"));
    }
    let ctr_key: Option<[u8; 16]> =
        if actual.plain { None } else { Some(nca_ctr_key(&hdr, &keys, &common_tickets(&mut file, &entries)?)?) };
    for i in 0..4usize {
        let at = 0x240 + 16 * i;
        let start = u64::from(u32::from_le_bytes(hdr[at..at + 4].try_into().unwrap()));
        let end = u64::from(u32::from_le_bytes(hdr[at + 4..at + 8].try_into().unwrap()));
        if start == 0 {
            continue;
        }
        let fs = &hdr[0x400 + 512 * i..0x600 + 512 * i];
        if sha256_of(fs)[..] != hdr[0x280 + 32 * i..0x2A0 + 32 * i] {
            return Err(err("FS header hash"));
        }
        let want_type: [u8; 3] = [0, 3, if base.is_some() { 4 } else { 3 }];
        if fs[2..5] != want_type {
            continue;
        }
        let layout = (
            u32::from_le_bytes(fs[12..16].try_into().unwrap()),
            u32::from_le_bytes(fs[16..20].try_into().unwrap()),
            u32::from_le_bytes(fs[20..24].try_into().unwrap()),
        );
        if &fs[8..12] != b"IVFC" || layout != (0x20000, 32, 7) {
            return Err(err("Unsupported IVFC layout"));
        }
        let mut levels: Vec<(u64, u64, u32, u32)> = Vec::with_capacity(6);
        for j in 0..6usize {
            let at = 0x18 + j * 24;
            levels.push((
                u64::from_le_bytes(fs[at..at + 8].try_into().unwrap()),
                u64::from_le_bytes(fs[at + 8..at + 16].try_into().unwrap()),
                u32::from_le_bytes(fs[at + 16..at + 20].try_into().unwrap()),
                u32::from_le_bytes(fs[at + 20..at + 24].try_into().unwrap()),
            ));
        }
        let secstart = start * 512;
        let secsize = end.checked_sub(start).map_or(0, |span| span * 512);
        let patch_reader = NcaSectionReader::new(&mut file, actual.nca_offset, ctr_key, secstart, secsize, fs)
            .with_bounds_message("Section bounds");
        // With an update, Python replaces the plain section read with
        // the BKTR merged reader before creating the output
        // (`:343-346`): table/base refusals here leave no output tree.
        let mut reader: Box<dyn SectionRead + '_> = if base.is_some() {
            let base_reader = base_romfs_reader(base_file.as_mut().expect("base file opened above"), &keys)?;
            Box::new(bktr_merged_reader(patch_reader, fs, base_reader)?)
        } else {
            Box::new(patch_reader)
        };
        std::fs::create_dir_all(output).map_err(|e| err(e.to_string()))?;
        let image_path = output.join("romfs.bin");
        let mut counts: Vec<u64> = Vec::new();
        let mut parent: Vec<u8> = fs[0xC8..0xE8].to_vec();
        let digest_hex: String;
        {
            let mut image = std::fs::File::create(&image_path).map_err(|e| err(e.to_string()))?;
            let mut digest = Sha256::new();
            for (level, &(offset, size, power, reserved)) in levels.iter().enumerate() {
                if !(12..=24).contains(&power) || reserved != 0 {
                    return Err(err("IVFC block size"));
                }
                let block = 1usize << power;
                let blocks = (size as u128).div_ceil(block as u128);
                if (parent.len() as u128) < blocks * 32 {
                    return Err(err("IVFC parent size"));
                }
                let mut captured: Option<Vec<u8>> = if level < 5 { Some(Vec::new()) } else { None };
                let mut index: u64 = 0;
                let mut pos: u64 = 0;
                while pos < size {
                    let take = (8 * 1024 * 1024u64).min(size - pos);
                    let rel = offset.checked_add(pos).ok_or_else(|| err("Section bounds"))?;
                    let chunk = reader.read(rel, take as usize, None)?;
                    for payload in chunk.chunks(block) {
                        let expected_at = (index as usize).checked_mul(32).ok_or_else(|| err("Invalid/big read"))?;
                        let expected: &[u8] = parent.get(expected_at..expected_at + 32).unwrap_or(&[]);
                        if sha256_padded(payload, block).as_slice() != expected {
                            return Err(err(format!("IVFC level {level} block {index} failed")));
                        }
                        index += 1;
                    }
                    match &mut captured {
                        Some(cap) => cap.extend_from_slice(&chunk),
                        None => {
                            image.write_all(&chunk).map_err(|e| err(e.to_string()))?;
                            digest.update(&chunk);
                        }
                    }
                    pos += take;
                }
                counts.push(index);
                if let Some(cap) = captured {
                    parent = cap;
                }
                println!("IVFC level {level}: {index} blocks verified");
            }
            digest_hex = hex_lower(&digest.finalize());
        }
        let files = index_romfs(&image_path)?;
        let file_count = files.len() as u64;
        let romfs_size = levels[5].1;
        let source_size = std::fs::metadata(game).map_err(|e| err(e.to_string()))?.len();
        let report = JsonValue::Object(vec![
            ("status".to_string(), JsonValue::Str("pass".to_string())),
            ("source_size".to_string(), JsonValue::UInt(source_size)),
            ("program".to_string(), JsonValue::Str(record_name.clone())),
            ("section".to_string(), JsonValue::Int(i as i64)),
            ("ivfc_blocks".to_string(), JsonValue::Array(counts.iter().map(|c| JsonValue::UInt(*c)).collect())),
            ("romfs_size".to_string(), JsonValue::UInt(romfs_size)),
            ("romfs_sha256".to_string(), JsonValue::Str(digest_hex.clone())),
            ("files".to_string(), JsonValue::Array(files)),
            (
                "integrity".to_string(),
                JsonValue::Str("FS header and all six IVFC levels verified; RSA signature not checked".to_string()),
            ),
        ]);
        std::fs::write(output.join("index.json"), json_dumps_indent2(&report) + "\n")
            .map_err(|e| err(e.to_string()))?;
        println!(
            "{}",
            json_dumps_compact(&JsonValue::Object(vec![
                ("status".to_string(), JsonValue::Str("pass".to_string())),
                ("file_count".to_string(), JsonValue::UInt(file_count)),
                ("size".to_string(), JsonValue::UInt(romfs_size)),
                ("sha256".to_string(), JsonValue::Str(digest_hex)),
            ]))
        );
        return Ok(report);
    }
    Err(err("No supported RomFS found"))
}

/// The verified RomFS report of `out/romfs` (or of a finished flat run),
/// extracting the image when it is not there (port of `romfs_step`,
/// `tools/extract.py:584-593`): on a fresh extract the whole `romfs/`
/// dir is removed first (what a stopped run left).
pub fn romfs_step(
    game: &Path,
    keys: Option<&Path>,
    manifest: &JsonValue,
    out: &Path,
    flat: bool,
    base: Option<&Path>,
) -> Result<JsonValue, ExtractError> {
    let romfs = out.join("romfs");
    if romfs.join("romfs.bin").is_file() && romfs.join("index.json").is_file() {
        let text = std::fs::read_to_string(romfs.join("index.json")).map_err(|e| err(e.to_string()))?;
        return json_parse(&text);
    }
    if flat && out.join("romfs.bin").is_file() && out.join("index.json").is_file() {
        let text = std::fs::read_to_string(out.join("index.json")).map_err(|e| err(e.to_string()))?;
        return json_parse(&text);
    }
    println!("Extracting the RomFS (needs about the image size in free space)");
    // `shutil.rmtree(..., ignore_errors=True)`: a symlink is refused by
    // rmtree and left in place (then `extract_romfs` refuses it as
    // existing output); `symlink_metadata` keeps that distinction.
    if std::fs::symlink_metadata(&romfs).is_ok_and(|m| m.is_dir()) {
        let _ = std::fs::remove_dir_all(&romfs);
    }
    extract_romfs(game, keys, manifest, &romfs, base)
}

/// Move `romfs/{romfs.bin,index.json}` up beside it and remove the dir
/// (port of `flatten_romfs`, `tools/extract.py:596-602`); a missing
/// `romfs/` dir is a no-op.
pub fn flatten_romfs(out: &Path) -> Result<(), ExtractError> {
    let romfs = out.join("romfs");
    if romfs.is_dir() {
        std::fs::rename(romfs.join("romfs.bin"), out.join("romfs.bin")).map_err(|e| err(e.to_string()))?;
        std::fs::rename(romfs.join("index.json"), out.join("index.json")).map_err(|e| err(e.to_string()))?;
        std::fs::remove_dir(&romfs).map_err(|e| err(e.to_string()))?;
    }
    Ok(())
}

/// The ExeFS files that identify the game build (`tools/extract.py:514`):
/// `main.npdm` is metadata, not code, and is never compared.
pub const VERSION_FILES: [&str; 3] = ["main", "sdk", "rtld"];

/// The expected data of the update whose `main` hash this ExeFS has
/// (port of `identify_update`, `tools/extract.py:517-526`). Only
/// entries with a nonzero `version` are candidates or listed as
/// supported — Python's `expected.get('version')` truthiness, where a
/// missing version (zero-defaulted at load) and 1.0.0's version 0 are
/// both falsy. An entry with no `exefs_sha256` table simply never
/// matches here (Python would `KeyError` on `expected['exefs_sha256']`
/// when its version is truthy; refusing the update is the safe Rust
/// counterpart, see the Task 6 report).
pub fn identify_update(exefs: &Path, versions: &ExpectedVersions) -> Result<ExpectedVersion, ExtractError> {
    let digest = sha256_hex_of_file(&exefs.join("main"))?;
    for expected in versions.0.values() {
        if expected.version != 0 && expected.exefs_sha256.get("main").map(|s| s.as_str()) == Some(digest.as_str()) {
            return Ok(expected.clone());
        }
    }
    let supported = versions
        .0
        .iter()
        .filter(|(_version, e)| e.version != 0)
        .map(|(version, _e)| version.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let short: String = digest.chars().take(12).collect();
    Err(err(format!(
        "This update is not a version SkywardRecomp supports (its game code, main {short}..., is \
         unknown; supported updates: {supported}). Use the 1.0.1 update (title 01002DA013484800, \
         v65536), or play without an update to use 1.0.0."
    )))
}

/// Whether the extracted ExeFS matches the expected hashes of the code
/// modules; `(ok, problems)` where problems is the list of differing
/// names (port of `exefs_ok`, `tools/extract.py:529-541`). A missing
/// `exefs_sha256` table in the expected data compares as empty, as
/// Python's `expected.get('exefs_sha256', {})`.
pub fn exefs_ok(exefs_dir: &Path, expected: &ExpectedVersion) -> (bool, Vec<String>) {
    if !exefs_dir.join("main.npdm").exists() {
        return (false, vec!["missing ExeFS".to_string()]);
    }
    let mut problems = Vec::new();
    for (name, want) in &expected.exefs_sha256 {
        if !VERSION_FILES.contains(&name.as_str()) {
            continue;
        }
        let path = exefs_dir.join(name);
        let matches = path.exists() && matches!(sha256_hex_of_file(&path), Ok(digest) if digest == *want);
        if !matches {
            problems.push(name.clone());
        }
    }
    let ok = problems.is_empty();
    (ok, problems)
}

/// Write the measured hashes into `expected-v<display_version>.json`
/// in `data` (first run on a new dump; port of `update_expected`,
/// `tools/extract.py:544-558`). In embedded mode (an empty [`DataDir`]
/// path, `as_os_str().is_empty()`) the write-back is skipped entirely.
/// The JSON is built (and the manifest/report fields Python would
/// `KeyError` on are checked) before anything is written, so a refusal
/// writes no file — as in Python, where the dict is built first.
pub fn update_expected(
    display_version: &str,
    version: u64,
    manifest: &JsonValue,
    romfs_report: &JsonValue,
    data: &DataDir,
) -> Result<(), ExtractError> {
    if data.0.as_os_str().is_empty() {
        return Ok(());
    }
    let files = match manifest.get("files") {
        Some(JsonValue::Array(files)) => files,
        _ => return Err(err("Invalid extraction manifest: missing files")),
    };
    let mut exefs_pairs: Vec<(String, JsonValue)> = Vec::new();
    for file in files {
        let name = file
            .get("name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("Invalid extraction manifest: missing file name"))?;
        let sha256 = file
            .get("sha256")
            .and_then(|v| v.as_str())
            .ok_or_else(|| err("Invalid extraction manifest: missing file sha256"))?;
        // Python's dict comprehension: a duplicate name keeps its first
        // position and takes the later value.
        if let Some(existing) = exefs_pairs.iter_mut().find(|(k, _)| k == name) {
            existing.1 = JsonValue::Str(sha256.to_string());
        } else {
            exefs_pairs.push((name.to_string(), JsonValue::Str(sha256.to_string())));
        }
    }
    let program_name = manifest
        .get("program")
        .and_then(|p| p.get("name"))
        .and_then(|v| v.as_str())
        .ok_or_else(|| err("Invalid extraction manifest: missing program name"))?
        .to_string();
    let romfs_size = romfs_report
        .get("romfs_size")
        .and_then(|v| v.as_u64())
        .ok_or_else(|| err("Invalid romfs report: missing romfs_size"))?;
    let romfs_sha256 = romfs_report
        .get("romfs_sha256")
        .and_then(|v| v.as_str())
        .ok_or_else(|| err("Invalid romfs report: missing romfs_sha256"))?
        .to_string();
    let expected = JsonValue::Object(vec![
        (
            "_comment".to_string(),
            JsonValue::Str(format!(
                "Hashes of what the build produces from a genuine Skyward Sword HD {display_version} (no game data). \
                 tools/extract.py checks every step against them; a mismatch stops the build."
            )),
        ),
        ("title_id".to_string(), JsonValue::Str(GAME_TITLE_ID.to_string())),
        ("version".to_string(), JsonValue::UInt(version)),
        ("display_version".to_string(), JsonValue::Str(display_version.to_string())),
        ("program_nca".to_string(), JsonValue::Str(program_name)),
        ("exefs_sha256".to_string(), JsonValue::Object(exefs_pairs)),
        (
            "romfs".to_string(),
            JsonValue::Object(vec![
                ("size".to_string(), JsonValue::UInt(romfs_size)),
                ("sha256".to_string(), JsonValue::Str(romfs_sha256)),
            ]),
        ),
    ]);
    let path = data.0.join(format!("expected-v{display_version}.json"));
    std::fs::write(&path, json_dumps_indent2(&expected) + "\n").map_err(|e| err(e.to_string()))
}

/// The stdout line of a write-back (`tools/extract.py:566-567`).
fn expected_writeback_line(display_version: &str, file_count: usize, romfs_size: u64) -> String {
    format!(
        "expected-v{display_version}.json: written from this dump (ExeFS: {file_count} files, \
         RomFS {romfs_size} bytes)"
    )
}

/// Check the extracted files against `expected-v<display_version>.json`
/// in `data`; when the entry is absent, write it from this dump
/// instead (port of `check_expected`, `tools/extract.py:561-581`).
/// Zero-default handling (Task 1's loader defaults a missing
/// `version`/`romfs` in the file): a missing `exefs_sha256` table
/// compares as empty, as Python's `.get(..., {})`; a missing `romfs`
/// object (zero size *and* empty digest) is never trusted — it is a
/// `romfs` mismatch, never a pass. Missing report fields likewise
/// count as a `romfs` mismatch rather than passing; missing manifest
/// `files` entries refuse with the Task-5-style manifest messages
/// (Python would `KeyError`).
pub fn check_expected(
    display_version: &str,
    manifest: &JsonValue,
    romfs_report: &JsonValue,
    data: &DataDir,
) -> Result<(), ExtractError> {
    let versions = load_expected(data)?;
    let Some(expected) = versions.get(display_version) else {
        // Python looks the version up in a two-entry dict (`KeyError`
        // for anything else, before writing); refuse unknown display
        // versions the same way, without writing.
        let version = match display_version {
            "1.0.0" => 0,
            "1.0.1" => 65536,
            _ => return Err(err(format!("Unknown display version: {display_version}"))),
        };
        update_expected(display_version, version, manifest, romfs_report, data)?;
        let file_count = match manifest.get("files") {
            Some(JsonValue::Array(files)) => files.len(),
            _ => 0,
        };
        let romfs_size = romfs_report.get("romfs_size").and_then(|v| v.as_u64()).unwrap_or(0);
        println!("{}", expected_writeback_line(display_version, file_count, romfs_size));
        return Ok(());
    };

    let mut problems: Vec<String> = Vec::new();
    for (name, want) in &expected.exefs_sha256 {
        if !VERSION_FILES.contains(&name.as_str()) {
            continue;
        }
        let files = match manifest.get("files") {
            Some(JsonValue::Array(files)) => files,
            _ => return Err(err("Invalid extraction manifest: missing files")),
        };
        let mut got: Option<&str> = None;
        for file in files {
            let file_name = file
                .get("name")
                .and_then(|v| v.as_str())
                .ok_or_else(|| err("Invalid extraction manifest: missing file name"))?;
            if file_name == name {
                got = Some(
                    file.get("sha256")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| err("Invalid extraction manifest: missing file sha256"))?,
                );
                break;
            }
        }
        if got != Some(want.as_str()) {
            problems.push(name.clone());
        }
    }
    let report_size = romfs_report.get("romfs_size").and_then(|v| v.as_u64());
    let report_sha = romfs_report.get("romfs_sha256").and_then(|v| v.as_str());
    let expected_romfs_absent = expected.romfs_size == 0 && expected.romfs_sha256.is_empty();
    if expected_romfs_absent
        || report_size != Some(expected.romfs_size)
        || report_sha != Some(expected.romfs_sha256.as_str())
    {
        problems.push("romfs".to_string());
    }
    if !problems.is_empty() {
        return Err(err(format!(
            "Extracted files differ from expected-v{display_version}.json: {}. \
             Copy the game files again from their source and retry.",
            problems.join(", ")
        )));
    }
    Ok(())
}

/// Package kinds (`tools/nup_reader.py:17`).
pub const KIND_BASE: u8 = 0;
/// See [`KIND_BASE`].
pub const KIND_UPDATE: u8 = 1;
/// See [`KIND_BASE`].
pub const KIND_ADDON: u8 = 2;
/// File codecs (`tools/nup_reader.py:19`).
pub const CODEC_RAW: u8 = 0;
/// See [`CODEC_RAW`].
pub const CODEC_ZSTD: u8 = 1;

const NUP_MAGIC: &[u8; 4] = b"NUP\x01";
const NUP_HEADER_SIZE: u64 = 0x80;
const NUP_TOC_MAGIC: &[u8; 4] = b"TOC\x01";
const NUP_NO_DIR: u32 = 0xFFFF_FFFF;
const KIND_NAMES: [&str; 5] = ["base", "update", "add-on", "add-on update", "system"];
const NUP_MAX_TOC: u64 = 256 << 20;
const NUP_CHUNK: usize = 1 << 20;

/// One package of a NUP (port of `nup_reader.Package`,
/// `tools/nup_reader.py:33-50`): the plan's `index`/`title_id`/
/// `version`/`kind` plus the directory records and flags the reader
/// validates and `extract_nup` walks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NupPackage {
    pub index: usize,
    pub title_id: u64,
    pub root_dir: u32,
    pub exefs_dir: u32,
    pub romfs_dir: u32,
    pub version: u32,
    pub kind: u8,
    pub flags: u8,
}

impl NupPackage {
    /// `kind_name` in Python: a known name, or `kind <n>`.
    pub fn kind_name(&self) -> String {
        match KIND_NAMES.get(self.kind as usize) {
            Some(name) => (*name).to_string(),
            None => format!("kind {}", self.kind),
        }
    }

    /// `standalone_update` in Python: package flag bit 0.
    pub fn standalone_update(&self) -> bool {
        self.flags & 1 != 0
    }
}

/// One file seen by walking a package tree (port of
/// `nup_reader.FileNode` plus the walk's path `parts`): `parts` are
/// the name components under the walked root and can never contain
/// a separator or `..` (names are refused otherwise at open).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NupFileNode {
    pub parts: Vec<String>,
    pub name: String,
    pub size: u64,
    pub extent_offset: u64,
    pub extent_size: u64,
    pub sha256: [u8; 32],
    pub codec: u8,
}

#[derive(Debug, Clone, Copy)]
struct NupDirRecord {
    name_off: u32,
    name_len: u32,
    first_child: u32,
    child_count: u32,
}

#[derive(Debug, Clone)]
struct NupStoredFile {
    name: String,
    size: u64,
    extent_offset: u64,
    extent_size: u64,
    sha256: [u8; 32],
    codec: u8,
}

/// Python `repr` of a string, as used in the unsafe-name refusal:
/// single quotes (double when the text has a single quote but no
/// double quote), backslash/control escapes.
fn python_str_repr(text: &str) -> String {
    let quote = if text.contains('\'') && !text.contains('"') { '"' } else { '\'' };
    let mut out = String::new();
    out.push(quote);
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            c if c == quote => {
                out.push('\\');
                out.push(c);
            }
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() || c == '\u{007f}' => {
                let code = c as u32;
                if code < 0x100 {
                    out.push_str(&format!("\\x{code:02x}"));
                } else if code < 0x10000 {
                    out.push_str(&format!("\\u{code:04x}"));
                } else {
                    out.push_str(&format!("\\U{code:08x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push(quote);
    out
}

/// A name from the NUP pool (`_name`, `tools/nup_reader.py:77-84`):
/// valid UTF-8 and a label, never a path.
fn nup_name(blob: &[u8]) -> Result<String, ExtractError> {
    let text = std::str::from_utf8(blob).map_err(|_| err("A name in the file is not valid UTF-8"))?;
    if matches!(text, "" | "." | "..") || text.contains('/') || text.contains('\\') || text.contains('\0') {
        return Err(err(format!("Unsafe name in the file: {}", python_str_repr(text))));
    }
    Ok(text.to_string())
}

/// Python bytes slicing clamps to the pool (`pool[off:off+len]` in the
/// directory-name pass has no bounds check before it).
fn nup_pool_slice(pool: &[u8], off: u64, len: u64) -> &[u8] {
    let start = usize::try_from(off).unwrap_or(usize::MAX).min(pool.len());
    let end = usize::try_from(off as u128 + len as u128).unwrap_or(usize::MAX).min(pool.len());
    if end < start {
        &[]
    } else {
        &pool[start..end]
    }
}

/// The NUP reader's own `_read` (`tools/nup_reader.py:109-113`): a
/// short read is the cut-short refusal, not `Truncated input`.
fn nup_read_at(file: &mut std::fs::File, offset: u64, size: usize) -> Result<Vec<u8>, ExtractError> {
    file.seek(SeekFrom::Start(offset)).map_err(|e| err(e.to_string()))?;
    let mut buf = vec![0u8; size];
    match file.read_exact(&mut buf) {
        Ok(()) => Ok(buf),
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
            Err(err("The file is cut short (an incomplete download or copy?)"))
        }
        Err(e) => Err(err(e.to_string())),
    }
}

/// An open NUP (port of `nup_reader.Nup`): superblock, TOC and the
/// package/dir/file tables are validated at open in Python's order;
/// file bytes are read from the path again per copy, so no handle is
/// held (and no whole file is buffered).
#[derive(Debug)]
pub struct Nup {
    path: PathBuf,
    pub blob_offset: u64,
    pub file_size: u64,
    pub packages: Vec<NupPackage>,
    dirs: Vec<NupDirRecord>,
    files: Vec<NupStoredFile>,
    children: Vec<u32>,
    dir_names: Vec<String>,
}

struct NupRawPieces {
    file: std::fs::File,
    left: u64,
}

impl Iterator for NupRawPieces {
    type Item = Result<Vec<u8>, ExtractError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.left == 0 {
            return None;
        }
        let want = (NUP_CHUNK as u64).min(self.left) as usize;
        let mut buf = vec![0u8; want];
        match self.file.read_exact(&mut buf) {
            Ok(()) => {
                self.left -= want as u64;
                Some(Ok(buf))
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => {
                Some(Err(err("The file is cut short (an incomplete download or copy?)")))
            }
            Err(e) => Some(Err(err(e.to_string()))),
        }
    }
}

struct NupZstdPieces {
    decoder: zstd::stream::Decoder<'static, std::io::BufReader<std::io::Take<std::fs::File>>>,
    name: String,
}

impl Iterator for NupZstdPieces {
    type Item = Result<Vec<u8>, ExtractError>;

    fn next(&mut self) -> Option<Self::Item> {
        let mut buf = vec![0u8; NUP_CHUNK];
        match self.decoder.read(&mut buf) {
            Ok(0) => None,
            Ok(n) => {
                buf.truncate(n);
                Some(Ok(buf))
            }
            Err(e) => Some(Err(err(format!("{}: damaged compressed data ({e})", self.name)))),
        }
    }
}

impl Nup {
    /// Parse and validate a NUP (port of `Nup._load`,
    /// `tools/nup_reader.py:115-171`); every refusal carries
    /// Python's message and fires in Python's order.
    pub fn open(path: &Path) -> Result<Nup, ExtractError> {
        let mut file = std::fs::File::open(path).map_err(|e| err(e.to_string()))?;
        let actual = file.metadata().map_err(|e| err(e.to_string()))?.len();
        if actual < NUP_HEADER_SIZE {
            return Err(err("Too small to be a NUP"));
        }
        let sb = nup_read_at(&mut file, 0, NUP_HEADER_SIZE as usize)?;
        if &sb[..4] != NUP_MAGIC {
            return Err(err("Not a NUP file (wrong magic), or a NUP of a newer major version"));
        }
        let header_size = u64::from(u16::from_le_bytes(sb[4..6].try_into().unwrap()));
        let toc_offset = u64::from_le_bytes(sb[8..16].try_into().unwrap());
        let toc_size = u64::from_le_bytes(sb[16..24].try_into().unwrap());
        let toc_sha = &sb[0x18..0x38];
        let blob_offset = u64::from_le_bytes(sb[0x38..0x40].try_into().unwrap());
        let file_size = u64::from_le_bytes(sb[0x40..0x48].try_into().unwrap());
        let package_count = u32::from_le_bytes(sb[0x48..0x4C].try_into().unwrap());
        let flags = u32::from_le_bytes(sb[0x4C..0x50].try_into().unwrap());
        if !(header_size >= NUP_HEADER_SIZE && toc_offset == header_size) {
            return Err(err("Damaged NUP header"));
        }
        if !(blob_offset % 16 == 0 && blob_offset as u128 >= toc_offset as u128 + toc_size as u128) {
            return Err(err("Damaged NUP layout"));
        }
        if file_size != actual {
            return Err(err(format!(
                "The file is {actual} bytes but says it is {file_size}: an incomplete download or copy?"
            )));
        }
        if !(toc_offset as u128 + toc_size as u128 <= file_size as u128 && (0x30..=NUP_MAX_TOC).contains(&toc_size)) {
            return Err(err("Damaged NUP table of contents"));
        }
        if package_count < 1 {
            return Err(err("The NUP has no packages"));
        }
        if flags != 0 {
            return Err(err("The NUP uses features this reader does not know"));
        }
        let toc = nup_read_at(&mut file, toc_offset, usize::try_from(toc_size).map_err(|_| err("Invalid/big read"))?)?;
        if sha256_of(&toc)[..] != toc_sha[..] {
            return Err(err("The NUP's table of contents is damaged (checksum mismatch)"));
        }
        if &toc[..4] != NUP_TOC_MAGIC {
            return Err(err("Damaged NUP table of contents"));
        }
        let n_pkg = u32::from_le_bytes(toc[4..8].try_into().unwrap());
        let dir_count = u64::from_le_bytes(toc[8..16].try_into().unwrap());
        let file_count = u64::from_le_bytes(toc[16..24].try_into().unwrap());
        let pool_off = u64::from_le_bytes(toc[24..32].try_into().unwrap());
        let pool_size = u64::from_le_bytes(toc[32..40].try_into().unwrap());
        if n_pkg != package_count {
            return Err(err("Damaged NUP table of contents"));
        }
        let pkg_at = 0x30u128;
        let dir_at = pkg_at + 0x40 * u128::from(n_pkg);
        let file_at = dir_at + 0x18 * dir_count as u128;
        let child_at = file_at + 0x50 * file_count as u128;
        if !(dir_count < 1 << 24
            && file_count < 1 << 24
            && child_at <= toc_size as u128
            && pool_off as u128 + pool_size as u128 <= toc_size as u128)
        {
            return Err(err("Damaged NUP table of contents"));
        }
        let (pkg_at, dir_at, file_at, child_at) =
            (pkg_at as usize, dir_at as usize, file_at as usize, child_at as usize);
        let pool = &toc[pool_off as usize..(pool_off + pool_size) as usize];
        let mut packages: Vec<NupPackage> = Vec::with_capacity(n_pkg as usize);
        for i in 0..n_pkg as usize {
            let at = pkg_at + 0x40 * i;
            let title_id = u64::from_le_bytes(toc[at..at + 8].try_into().unwrap());
            let root_dir = u32::from_le_bytes(toc[at + 8..at + 12].try_into().unwrap());
            let exefs_dir = u32::from_le_bytes(toc[at + 12..at + 16].try_into().unwrap());
            let romfs_dir = u32::from_le_bytes(toc[at + 16..at + 20].try_into().unwrap());
            let version = u32::from_le_bytes(toc[at + 20..at + 24].try_into().unwrap());
            let kind = toc[at + 24];
            let pflags = toc[at + 25];
            if kind >= 5 {
                return Err(err(format!("Package {i} is of a kind this reader does not know ({kind})")));
            }
            for d in [root_dir, exefs_dir, romfs_dir] {
                if !(d == NUP_NO_DIR || u64::from(d) < dir_count) {
                    return Err(err("Damaged NUP package record"));
                }
            }
            if u64::from(root_dir) >= dir_count {
                return Err(err("Damaged NUP package record"));
            }
            packages.push(NupPackage {
                index: i,
                title_id,
                root_dir,
                exefs_dir,
                romfs_dir,
                version,
                kind,
                flags: pflags,
            });
        }
        let mut dirs: Vec<NupDirRecord> = Vec::with_capacity(dir_count as usize);
        for i in 0..dir_count as usize {
            let at = dir_at + 0x18 * i;
            dirs.push(NupDirRecord {
                name_off: u32::from_le_bytes(toc[at..at + 4].try_into().unwrap()),
                name_len: u32::from_le_bytes(toc[at + 4..at + 8].try_into().unwrap()),
                first_child: u32::from_le_bytes(toc[at + 8..at + 12].try_into().unwrap()),
                child_count: u32::from_le_bytes(toc[at + 12..at + 16].try_into().unwrap()),
            });
        }
        let mut files: Vec<NupStoredFile> = Vec::with_capacity(file_count as usize);
        for i in 0..file_count as usize {
            let at = file_at + 0x50 * i;
            let name_off = u32::from_le_bytes(toc[at..at + 4].try_into().unwrap());
            let name_len = u32::from_le_bytes(toc[at + 4..at + 8].try_into().unwrap());
            let size = u64::from_le_bytes(toc[at + 8..at + 16].try_into().unwrap());
            let ext_off = u64::from_le_bytes(toc[at + 16..at + 24].try_into().unwrap());
            let ext_size = u64::from_le_bytes(toc[at + 24..at + 32].try_into().unwrap());
            let sha: [u8; 32] = toc[at + 0x20..at + 0x40].try_into().unwrap();
            let codec = toc[at + 0x40];
            if codec != CODEC_RAW && codec != CODEC_ZSTD {
                return Err(err(format!("A file uses a compression this reader does not know ({codec})")));
            }
            if size == 0 {
                if !(ext_size == 0 && codec == CODEC_RAW) {
                    return Err(err("Damaged NUP file record"));
                }
            } else {
                if !(ext_off % 16 == 0
                    && ext_off >= blob_offset
                    && ext_off as u128 + ext_size as u128 <= file_size as u128)
                {
                    return Err(err("A file of the NUP lies outside it (damaged)"));
                }
                if codec == CODEC_RAW && ext_size != size {
                    return Err(err("Damaged NUP file record"));
                }
            }
            if name_off as u128 + name_len as u128 > pool.len() as u128 {
                return Err(err("Damaged NUP name table"));
            }
            let name = nup_name(&pool[name_off as usize..(name_off + name_len) as usize])?;
            files.push(NupStoredFile { name, size, extent_offset: ext_off, extent_size: ext_size, sha256: sha, codec });
        }
        let slots: u64 = dirs.iter().map(|d| u64::from(d.child_count)).sum();
        if child_at as u128 + 4 * slots as u128 > toc_size as u128 {
            return Err(err("Damaged NUP table of contents"));
        }
        let mut children: Vec<u32> = Vec::with_capacity(slots as usize);
        for j in 0..slots as usize {
            let at = child_at + 4 * j;
            children.push(u32::from_le_bytes(toc[at..at + 4].try_into().unwrap()));
        }
        for d in &dirs {
            if u64::from(d.first_child) + u64::from(d.child_count) > slots {
                return Err(err("Damaged NUP directory record"));
            }
        }
        let mut dir_names: Vec<String> = Vec::with_capacity(dirs.len());
        for d in &dirs {
            if d.name_len == 0 {
                dir_names.push(String::new());
            } else {
                dir_names.push(nup_name(nup_pool_slice(pool, u64::from(d.name_off), u64::from(d.name_len)))?);
            }
        }
        Ok(Nup { path: path.to_path_buf(), blob_offset, file_size, packages, dirs, files, children, dir_names })
    }

    /// `is_nup` (`tools/nup_reader.py:236-241`): the first four bytes
    /// are the magic; any I/O failure is simply "no".
    pub fn is_nup(path: &Path) -> bool {
        let mut file = match std::fs::File::open(path) {
            Ok(file) => file,
            Err(_) => return false,
        };
        let mut magic = [0u8; 4];
        file.read_exact(&mut magic).is_ok() && &magic == NUP_MAGIC
    }

    /// Every file under `dirs[directory]`, sorted by path parts
    /// (port of `walk`, `tools/nup_reader.py:174-191`).
    pub fn walk(&self, directory: u32) -> Result<Vec<NupFileNode>, ExtractError> {
        let mut out: Vec<NupFileNode> = Vec::new();
        let mut seen: HashSet<u32> = HashSet::new();
        let mut todo: Vec<(u32, Vec<String>)> = vec![(directory, Vec::new())];
        while let Some((index, prefix)) = todo.pop() {
            if seen.contains(&index) {
                return Err(err("Damaged NUP: a directory appears twice"));
            }
            seen.insert(index);
            let Some(dir) = self.dirs.get(index as usize) else {
                return Err(err("Damaged NUP directory record"));
            };
            let first = dir.first_child as usize;
            let count = dir.child_count as usize;
            let Some(children) = self.children.get(first..first + count) else {
                return Err(err("Damaged NUP directory record"));
            };
            for node in children {
                let node = *node;
                if (node as usize) < self.dirs.len() {
                    let mut child_prefix = prefix.clone();
                    child_prefix.push(self.dir_names[node as usize].clone());
                    todo.push((node, child_prefix));
                } else {
                    let Some(file) = self.files.get(node as usize - self.dirs.len()) else {
                        return Err(err("Damaged NUP directory record"));
                    };
                    let mut parts = prefix.clone();
                    parts.push(file.name.clone());
                    out.push(NupFileNode {
                        parts,
                        name: file.name.clone(),
                        size: file.size,
                        extent_offset: file.extent_offset,
                        extent_size: file.extent_size,
                        sha256: file.sha256,
                        codec: file.codec,
                    });
                }
            }
        }
        let mut paths: HashSet<Vec<String>> = HashSet::new();
        for node in &out {
            if !paths.insert(node.parts.clone()) {
                return Err(err("Damaged NUP: two files with one name"));
            }
        }
        out.sort_by(|a, b| a.parts.cmp(&b.parts));
        Ok(out)
    }

    /// The ExeFS tree of a package (`tools/nup_reader.py:193-194`).
    pub fn exefs(&self, pkg: &NupPackage) -> Result<Vec<NupFileNode>, ExtractError> {
        if pkg.exefs_dir == NUP_NO_DIR {
            Ok(Vec::new())
        } else {
            self.walk(pkg.exefs_dir)
        }
    }

    /// The RomFS tree of a package (`tools/nup_reader.py:196-197`).
    pub fn romfs(&self, pkg: &NupPackage) -> Result<Vec<NupFileNode>, ExtractError> {
        if pkg.romfs_dir == NUP_NO_DIR {
            Ok(Vec::new())
        } else {
            self.walk(pkg.romfs_dir)
        }
    }

    fn open_extent(&self, node: &NupFileNode) -> Result<std::fs::File, ExtractError> {
        let mut file = std::fs::File::open(&self.path).map_err(|e| err(e.to_string()))?;
        file.seek(SeekFrom::Start(node.extent_offset)).map_err(|e| err(e.to_string()))?;
        Ok(file)
    }

    /// Stream the file's decompressed pieces to `emit`, with the
    /// pending-chunk semantics of `chunks`
    /// (`tools/nup_reader.py:200-222`): the SHA-256 over the
    /// decompressed bytes and the size are verified before the
    /// final piece is handed over, so a damaged file's destination
    /// is missing exactly its last piece. Raw extents are read in
    /// 1 MiB pieces; zstd extents stream through
    /// `zstd::stream::Decoder` in 1 MiB output pieces.
    fn verified_chunks<F>(&self, node: &NupFileNode, mut emit: F) -> Result<(), ExtractError>
    where
        F: FnMut(&[u8]) -> Result<(), ExtractError>,
    {
        let mut digest = Sha256::new();
        let mut written: u64 = 0;
        let mut pending: Option<Vec<u8>> = None;
        if node.extent_size > 0 {
            let mut pieces: Box<dyn Iterator<Item = Result<Vec<u8>, ExtractError>>> =
                if node.codec == CODEC_ZSTD && node.size > 0 {
                    let taken = self.open_extent(node)?.take(node.extent_size);
                    match zstd::stream::Decoder::new(taken) {
                        Ok(decoder) => Box::new(NupZstdPieces { decoder, name: node.name.clone() }),
                        Err(e) => {
                            return Err(err(format!("{}: damaged compressed data ({e})", node.name)));
                        }
                    }
                } else {
                    Box::new(NupRawPieces { file: self.open_extent(node)?, left: node.extent_size })
                };
            for piece in &mut pieces {
                let chunk = piece?;
                digest.update(&chunk);
                written += chunk.len() as u64;
                if let Some(previous) = pending.take() {
                    if !previous.is_empty() {
                        emit(&previous)?;
                    }
                }
                pending = Some(chunk);
            }
        }
        let digest_bytes = digest.finalize();
        if !(written == node.size && digest_bytes[..] == node.sha256[..]) {
            return Err(err(format!(
                "{} does not match its checksum: the NUP is damaged (an incomplete download or copy?)",
                node.name
            )));
        }
        if let Some(last) = pending {
            if !last.is_empty() {
                emit(&last)?;
            }
        }
        Ok(())
    }

    /// Write the file to `destination`, decompressed and checked,
    /// streaming (port of `copy_file`, `tools/nup_reader.py:224-229`).
    pub fn copy_file(&self, node: &NupFileNode, destination: &Path) -> Result<(), ExtractError> {
        if let Some(parent) = destination.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|e| err(e.to_string()))?;
            }
        }
        let mut out = std::fs::File::create(destination).map_err(|e| err(e.to_string()))?;
        self.verified_chunks(node, |chunk| out.write_all(chunk).map_err(|e| err(e.to_string())))
    }

    /// The whole file's bytes in memory (port of `read_file`,
    /// `tools/nup_reader.py:231-233`): for ExeFS-sized files; the
    /// RomFS extraction streams through [`Nup::copy_file`] instead.
    pub fn read_file(&self, node: &NupFileNode) -> Result<Vec<u8>, ExtractError> {
        let mut data = Vec::new();
        self.verified_chunks(node, |chunk| {
            data.extend_from_slice(chunk);
            Ok(())
        })?;
        Ok(data)
    }
}

/// Remove a whole output tree the way `shutil.rmtree(...,
/// ignore_errors=True)` does for the dirs this extractor creates.
///
/// Deliberate divergence from Python: a symlink-to-dir output tree is
/// NOT purged here (`symlink_metadata` reports the link, not a dir),
/// where `shutil.rmtree` raises on a symlink. Callers then proceed
/// through the symlink instead of refusing — arguably the better
/// behaviour, and kept intentionally.
fn nup_remove_tree(path: &Path) {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        let _ = std::fs::remove_dir_all(path);
    }
}

/// `Path.resolve()` equality for two existing-or-not paths: the
/// canonical form when both resolve, the path itself otherwise.
fn nup_same_resolved(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(left), Ok(right)) => left == right,
        _ => a == b,
    }
}

/// Write a `.nup`'s game as `out/exefs/` and `out/romfs/` and its
/// manifest, returning the display version (port of `extract_nup`,
/// `tools/extract.py:605-682`). No keys are involved. The newest
/// update package across both files replaces the ExeFS and overlays
/// the RomFS tree; a refused ExeFS phase removes the whole output
/// tree, a damaged RomFS file leaves the partial tree (exactly as
/// Python).
pub fn extract_nup(
    base_path: &Path,
    update_path: Option<&Path>,
    out: &Path,
    versions: &ExpectedVersions,
) -> Result<String, ExtractError> {
    let base_id = u64::from_str_radix(GAME_TITLE_ID, 16).map_err(|e| err(e.to_string()))?;
    let update_id = u64::from_str_radix(UPDATE_TITLE_ID, 16).map_err(|e| err(e.to_string()))?;
    let mut paths: Vec<PathBuf> = vec![base_path.to_path_buf()];
    if let Some(update) = update_path {
        if !nup_same_resolved(update, base_path) {
            paths.push(update.to_path_buf());
        }
    }
    let files: Vec<Nup> = paths.iter().map(|path| Nup::open(path)).collect::<Result<_, _>>()?;
    let mut base: Option<(usize, usize)> = None;
    let mut updates: Vec<(u32, usize, usize)> = Vec::new();
    for (index, nup) in files.iter().enumerate() {
        for (pkg_index, package) in nup.packages.iter().enumerate() {
            if package.title_id != base_id && package.title_id != update_id {
                continue;
            }
            if package.kind == KIND_BASE && index == 0 && base.is_none() {
                base = Some((index, pkg_index));
            } else if package.kind == KIND_UPDATE {
                updates.push((package.version, index, pkg_index));
            }
        }
    }
    let Some((base_file_idx, base_pkg_idx)) = base else {
        let titles = files[0]
            .packages
            .iter()
            .map(|p| format!("{:016X} ({})", p.title_id, p.kind_name()))
            .collect::<Vec<_>>()
            .join(", ");
        let mut message = format!("This NUP has no Skyward Sword HD base game ({GAME_TITLE_ID}); it holds: {titles}. ");
        if !updates.is_empty() {
            message.push_str("Give the .nup with the game itself as the base.");
        }
        return Err(err(message));
    };
    let base_package = files[base_file_idx].packages[base_pkg_idx].clone();
    // Python's `max` keeps the first maximal update on ties.
    let mut newest: Option<(u32, usize, usize)> = None;
    for candidate in &updates {
        if newest.is_none_or(|current| candidate.0 > current.0) {
            newest = Some(*candidate);
        }
    }
    let base_exefs = files[base_file_idx].exefs(&base_package)?;
    let newest_exefs: Option<Vec<NupFileNode>> = match newest {
        Some((_, file_idx, pkg_idx)) => {
            let package = files[file_idx].packages[pkg_idx].clone();
            Some(files[file_idx].exefs(&package)?)
        }
        None => None,
    };
    if base_exefs.is_empty() && newest_exefs.as_ref().is_none_or(|list| list.is_empty()) {
        return Err(err("The NUP has no ExeFS"));
    }
    let (exefs_files, exefs_from_idx) = match &newest_exefs {
        Some(list) if !list.is_empty() => (list.clone(), newest.expect("newest checked above").1),
        _ => (base_exefs, base_file_idx),
    };
    nup_remove_tree(out);
    let mut written: Vec<JsonValue> = Vec::new();
    for node in &exefs_files {
        if node.parts.len() != 1 {
            return Err(err("The NUP's ExeFS has a folder inside it"));
        }
        files[exefs_from_idx].copy_file(node, &out.join("exefs").join(&node.parts[0]))?;
        written.push(JsonValue::Object(vec![
            ("name".to_string(), JsonValue::Str(node.parts[0].clone())),
            ("size".to_string(), JsonValue::UInt(node.size)),
            ("sha256".to_string(), JsonValue::Str(hex_lower(&node.sha256))),
        ]));
    }
    if !(out.join("exefs/main").is_file() && out.join("exefs/main.npdm").is_file()) {
        return Err(err("The NUP's ExeFS has no main / main.npdm: it is not a game's ExeFS"));
    }
    let version = match (|| -> Result<String, ExtractError> {
        if newest.is_some() {
            let expected = identify_update(&out.join("exefs"), versions)?;
            let (ok, problems) = exefs_ok(&out.join("exefs"), &expected);
            if !ok {
                return Err(err(format!("Update {}: {} differ", expected.display_version, problems.join(", "))));
            }
            Ok(expected.display_version.clone())
        } else {
            if let Some(expected) = versions.get("1.0.0") {
                let (ok, problems) = exefs_ok(&out.join("exefs"), expected);
                if !ok {
                    return Err(err(format!(
                        "This NUP is not Skyward Sword HD 1.0.0: {} differ. If it holds a \
                         different version, its update package must be in it too.",
                        problems.join(", ")
                    )));
                }
            }
            Ok("1.0.0".to_string())
        }
    })() {
        Ok(version) => version,
        Err(error) => {
            nup_remove_tree(out);
            return Err(error);
        }
    };
    println!("  ExeFS {version}: main, sdk, rtld match");
    let mut tree: BTreeMap<Vec<String>, (usize, NupFileNode)> = BTreeMap::new();
    for node in files[base_file_idx].romfs(&base_package)? {
        tree.insert(node.parts.clone(), (base_file_idx, node));
    }
    if let Some((_, newest_idx, newest_pkg_idx)) = newest {
        let newest_package = files[newest_idx].packages[newest_pkg_idx].clone();
        let newest_romfs = files[newest_idx].romfs(&newest_package)?;
        if newest_romfs.is_empty() {
            println!("  the update package has no RomFS: the base game's is used");
        }
        for node in newest_romfs {
            tree.insert(node.parts.clone(), (newest_idx, node));
        }
    }
    if tree.is_empty() {
        return Err(err("The NUP has no RomFS"));
    }
    let total: u128 = tree.values().map(|(_, node)| u128::from(node.size)).sum();
    let romfs_files = tree.len();
    println!("Writing the RomFS: {romfs_files} files, {total} bytes");
    for (parts, (file_idx, node)) in &tree {
        let mut dest = out.join("romfs");
        for part in parts {
            dest = dest.join(part);
        }
        files[*file_idx].copy_file(node, &dest)?;
    }
    let source = std::fs::canonicalize(base_path).map_err(|e| err(e.to_string()))?;
    let manifest = JsonValue::Object(vec![
        ("source".to_string(), JsonValue::Str(source.to_string_lossy().into_owned())),
        ("container".to_string(), JsonValue::Str("nup".to_string())),
        ("update".to_string(), JsonValue::Bool(newest.is_some())),
        ("version".to_string(), JsonValue::Str(version.clone())),
        (
            "integrity".to_string(),
            JsonValue::Str(
                "every file checked against the SHA-256 stored in the NUP (and the ExeFS \
                 code modules against the expected hashes); no RomFS image is built"
                    .to_string(),
            ),
        ),
        ("files".to_string(), JsonValue::Array(written)),
        ("romfs_files".to_string(), JsonValue::UInt(romfs_files as u64)),
        ("romfs_bytes".to_string(), JsonValue::UInt(u64::try_from(total).map_err(|_| err("Invalid/big read"))?)),
    ]);
    std::fs::write(out.join("extraction-manifest.json"), json_dumps_indent2(&manifest) + "\n")
        .map_err(|e| err(e.to_string()))?;
    Ok(version)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::path::{Path, PathBuf};

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("skyward-extractor-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn cli_parses_all_forms() {
        let space = parse_cli(&strings(&[
            "--config",
            "cfg.toml",
            "--base",
            "game.nsp",
            "--update",
            "upd.nsp",
            "--keys",
            "prod.keys",
            "--work",
            "out",
            "--flat",
        ]))
        .unwrap();
        assert_eq!(space.config, Some(PathBuf::from("cfg.toml")));
        assert_eq!(space.base, Some(PathBuf::from("game.nsp")));
        assert_eq!(space.update, Some(PathBuf::from("upd.nsp")));
        assert_eq!(space.keys, Some(PathBuf::from("prod.keys")));
        assert_eq!(space.work, Some(PathBuf::from("out")));
        assert!(space.flat);

        let equals = parse_cli(&strings(&[
            "--config=cfg.toml",
            "--base=game.nsp",
            "--update=upd.nsp",
            "--keys=prod.keys",
            "--work=out",
            "--flat",
        ]))
        .unwrap();
        assert_eq!(equals, space);

        let prefix = parse_cli(&strings(&[
            "--con",
            "cfg.toml",
            "--bas",
            "game.nsp",
            "--upd=upd.nsp",
            "--key",
            "prod.keys",
            "--wo",
            "out",
            "--fla",
        ]))
        .unwrap();
        assert_eq!(prefix, space);

        // Values that look like options need `=`; `-` and negative
        // numbers are values (argparse behaviour).
        let dashed = parse_cli(&strings(&["--base=-game.nsp"])).unwrap();
        assert_eq!(dashed.base, Some(PathBuf::from("-game.nsp")));
        let dashed = parse_cli(&strings(&["--base", "-1"])).unwrap();
        assert_eq!(dashed.base, Some(PathBuf::from("-1")));
        let err = parse_cli(&strings(&["--base", "--flat"])).unwrap_err();
        assert_eq!(err.exit_code(), 2);

        for help in [&strings(&["-h"])[..], &strings(&["--help"])[..], &strings(&["--hel"])[..]] {
            let err = parse_cli(help).unwrap_err();
            assert!(matches!(err, CliParseError::Help), "{err:?}");
            assert_eq!(err.exit_code(), 0);
        }

        for bad in [
            strings(&["--bogus"]),
            strings(&["game.nsp"]),
            strings(&["--base"]),
            strings(&["--flat=true"]),
            strings(&["-x"]),
        ] {
            let err = parse_cli(&bad).unwrap_err();
            assert!(matches!(err, CliParseError::Usage(_)), "{bad:?} -> {err:?}");
            assert_eq!(err.exit_code(), 2, "{bad:?}");
        }
    }

    #[test]
    fn cli_missing_base_is_error1() {
        let cli = CliArgs::default();
        let config = Config::default();
        let err = resolve_args(&cli, &config, Path::new("missing.toml")).unwrap_err();
        assert_eq!(err.0, "--base is required (or set input.base in missing.toml)");

        // The binary path surfaces the same ExtractError (main prints
        // `error: ...` and exits 1 for every ExtractError).
        let dir = temp_dir("missing-base");
        let cli = CliArgs { config: Some(dir.join("no-such.toml")), ..CliArgs::default() };
        let err = run(&cli).unwrap_err();
        assert!(err.0.contains("--base is required"), "{err}");
        assert!(err.0.contains("input.base"), "{err}");
    }

    #[test]
    fn config_fills_defaults_and_flat_work_root() {
        let dir = temp_dir("config");
        let path = dir.join("config.local.toml");
        std::fs::write(
            &path,
            "# leading comment\n\
             [input] # section comment\n\
             base = \"base game.nsp\" # trailing comment\n\
             update = 'update.nsp'\n\
             keys = \"keys/prod.keys\"\n\
             [work]\n\
             dir = \"custom-work\" # trailing comment\n\
             [other]\n\
             thing = 42\n",
        )
        .unwrap();
        let config = load_config(&path).unwrap();
        assert_eq!(config.base, Some(PathBuf::from("base game.nsp")));
        assert_eq!(config.update, Some(PathBuf::from("update.nsp")));
        assert_eq!(config.keys, Some(PathBuf::from("keys/prod.keys")));
        assert_eq!(config.work_dir, Some(PathBuf::from("custom-work")));

        let cli = CliArgs { flat: true, ..CliArgs::default() };
        let resolved = resolve_args(&cli, &config, &path).unwrap();
        assert_eq!(resolved.base, PathBuf::from("base game.nsp"));
        assert_eq!(resolved.update, Some(PathBuf::from("update.nsp")));
        assert_eq!(resolved.keys, Some(PathBuf::from("keys/prod.keys")));
        // --work falls back to <config root>/<work.dir>; flat is preserved.
        assert_eq!(resolved.work, dir.join("custom-work"));
        assert!(resolved.flat);

        // CLI values win over config; absent work.dir defaults to `build`
        // under the config root.
        let bare = dir.join("bare.toml");
        std::fs::write(&bare, "[input]\nbase = 'from-config.nsp'\n").unwrap();
        let config = load_config(&bare).unwrap();
        let cli = CliArgs {
            base: Some(PathBuf::from("from-cli.nsp")),
            work: Some(PathBuf::from("cli-work")),
            ..CliArgs::default()
        };
        let resolved = resolve_args(&cli, &config, &bare).unwrap();
        assert_eq!(resolved.base, PathBuf::from("from-cli.nsp"));
        assert_eq!(resolved.work, PathBuf::from("cli-work"));

        let cli = CliArgs::default();
        let resolved = resolve_args(&cli, &config, &bare).unwrap();
        assert_eq!(resolved.base, PathBuf::from("from-config.nsp"));
        assert_eq!(resolved.work, dir.join("build"));

        // Dotted top-level keys, literal single-quoted backslashes and
        // basic-string escapes parse as TOML strings.
        let dotted = parse_config("input.base = 'a\\b.nsp'\nwork.dir = \"x\\ty\"\n").unwrap();
        assert_eq!(dotted.base, Some(PathBuf::from("a\\b.nsp")));
        assert_eq!(dotted.work_dir, Some(PathBuf::from("x\ty")));
        // A known key with a non-string value is an error, not a path.
        assert!(parse_config("[input]\nbase = 42\n").is_err());
    }

    #[test]
    fn config_empty_strings_treated_as_absent() {
        // Python's falsy `given.get(...)` (`tools/extract.py:704-705`):
        // `update = ""` / `keys = ""` mean no update / no keys file,
        // not `Some("")` failing the existence checks in `run`.
        let config = parse_config("[input]\nbase = 'game.nsp'\nupdate = \"\"\nkeys = \"\"\n").unwrap();
        let resolved = resolve_args(&CliArgs::default(), &config, Path::new("config.toml")).unwrap();
        assert_eq!(resolved.base, PathBuf::from("game.nsp"));
        assert_eq!(resolved.update, None);
        assert_eq!(resolved.keys, None);

        // An empty config base likewise counts as absent.
        let config = parse_config("[input]\nbase = \"\"\n").unwrap();
        let err = resolve_args(&CliArgs::default(), &config, Path::new("config.toml")).unwrap_err();
        assert!(err.0.contains("--base is required"), "{err}");

        // CLI-supplied empty values keep the current behaviour: they
        // are preserved (and fail existence checks downstream).
        let config = parse_config("[input]\nbase = 'game.nsp'\nupdate = 'upd.nsp'\n").unwrap();
        let cli = CliArgs { update: Some(PathBuf::from("")), keys: Some(PathBuf::from("")), ..CliArgs::default() };
        let resolved = resolve_args(&cli, &config, Path::new("config.toml")).unwrap();
        assert_eq!(resolved.update, Some(PathBuf::from("")));
        assert_eq!(resolved.keys, Some(PathBuf::from("")));
    }

    #[test]
    fn config_missing_file_is_empty() {
        let dir = temp_dir("config-missing");
        let missing = dir.join("nope.toml");
        assert_eq!(load_config(&missing).unwrap(), Config::default());
        // A directory is not a file: Python's `is_file()` guard => empty too.
        assert_eq!(load_config(&dir).unwrap(), Config::default());
        assert_eq!(resolve_config_path(Some(&missing)), missing);
    }

    #[test]
    fn load_keys_comments_whitespace_case() {
        let dir = temp_dir("keys");
        let path = dir.join("prod.keys");
        std::fs::write(
            &path,
            "# full-line comment\n\
             \x20 HEADER_KEY = ABcd # trailing comment\n\
             a line without equals\n\
             titlekek_00=00ff\n\
             HEADER_KEY = 0011\n\
             empty_key=\n\
             spaced = aa BB cc\n",
        )
        .unwrap();
        let keys = load_keys(Some(&path)).unwrap();
        // Duplicate last-wins, name lower-cased.
        assert_eq!(keys["header_key"], vec![0x00, 0x11]);
        assert_eq!(keys["titlekek_00"], vec![0x00, 0xff]);
        assert_eq!(keys["empty_key"], Vec::<u8>::new());
        // bytes.fromhex ignores interior whitespace.
        assert_eq!(keys["spaced"], vec![0xaa, 0xbb, 0xcc]);
        assert_eq!(keys.len(), 4);
    }

    #[test]
    fn load_keys_bad_hex_reports_line() {
        let dir = temp_dir("keys-bad");
        let path = dir.join("prod.keys");
        std::fs::write(&path, "header_key=abcd\njust a line without equals\nbad_key=zz\n").unwrap();
        let err = load_keys(Some(&path)).unwrap_err();
        assert_eq!(err.to_string(), "Invalid key encoding at line 3");
    }

    #[test]
    fn load_keys_none_is_empty() {
        assert!(load_keys(None).unwrap().is_empty());
    }

    #[test]
    fn json_writer_matches_python() {
        // Fixture value; expected strings generated with:
        //   python3 -c 'import json; print(json.dumps(obj, indent=2))'
        //   python3 -c 'import json; print(repr(json.dumps(obj)))'
        // for obj = {"status":"pass","count":3,"size":7552117724,"ok":True,
        //   "nested":{"name":"café 😀 \"quoted\" \\ tab\t",
        //             "values":[-7,None,False],"empty_obj":{},"empty_arr":[]}}
        let value = JsonValue::Object(vec![
            ("status".to_string(), JsonValue::Str("pass".to_string())),
            ("count".to_string(), JsonValue::Int(3)),
            ("size".to_string(), JsonValue::UInt(7552117724)),
            ("ok".to_string(), JsonValue::Bool(true)),
            (
                "nested".to_string(),
                JsonValue::Object(vec![
                    ("name".to_string(), JsonValue::Str("café 😀 \"quoted\" \\ tab\t".to_string())),
                    (
                        "values".to_string(),
                        JsonValue::Array(vec![JsonValue::Int(-7), JsonValue::Null, JsonValue::Bool(false)]),
                    ),
                    ("empty_obj".to_string(), JsonValue::Object(vec![])),
                    ("empty_arr".to_string(), JsonValue::Array(vec![])),
                ]),
            ),
        ]);
        let expected_indent = r##"{
  "status": "pass",
  "count": 3,
  "size": 7552117724,
  "ok": true,
  "nested": {
    "name": "caf\u00e9 \ud83d\ude00 \"quoted\" \\ tab\t",
    "values": [
      -7,
      null,
      false
    ],
    "empty_obj": {},
    "empty_arr": []
  }
}"##;
        let expected_compact = r##"{"status": "pass", "count": 3, "size": 7552117724, "ok": true, "nested": {"name": "caf\u00e9 \ud83d\ude00 \"quoted\" \\ tab\t", "values": [-7, null, false], "empty_obj": {}, "empty_arr": []}}"##;
        assert_eq!(json_dumps_indent2(&value), expected_indent);
        assert_eq!(json_dumps_compact(&value), expected_compact);

        // Every short escape, other controls as \uXXXX, DEL escaped,
        // `/` and `~` raw (also from python3 json.dumps output).
        let tricky = JsonValue::Str("\u{0008}\u{000C}\r\u{0000}\u{001F}\u{007F}~é/".to_string());
        assert_eq!(json_dumps_compact(&tricky), r##""\b\f\r\u0000\u001f\u007f~\u00e9/""##);
        assert_eq!(json_dumps_indent2(&JsonValue::Array(vec![])), "[]");
        assert_eq!(json_dumps_indent2(&JsonValue::Object(vec![])), "{}");
        assert_eq!(json_dumps_compact(&JsonValue::Str(String::new())), "\"\"");
    }

    #[test]
    fn json_reader_roundtrips_expected_shape() {
        let text = r##"{
  "_comment": "fixture",
  "title_id": "01002DA013484000",
  "version": 65536,
  "display_version": "1.0.1",
  "big": 7552117724,
  "exefs_sha256": {
    "main": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
  },
  "romfs": {
    "size": 12345,
    "sha256": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210"
  },
  "flag": true,
  "nothing": null,
  "unicode": "caf\u00e9 \ud83d\ude00"
}"##;
        let value = json_parse(text).unwrap();
        assert_eq!(value.get("display_version"), Some(&JsonValue::Str("1.0.1".to_string())));
        assert_eq!(value.get("version"), Some(&JsonValue::Int(65536)));
        assert_eq!(value.get("big"), Some(&JsonValue::Int(7552117724)));
        assert_eq!(value.get("unicode"), Some(&JsonValue::Str("café 😀".to_string())));
        assert_eq!(value.get("flag"), Some(&JsonValue::Bool(true)));
        assert_eq!(value.get("nothing"), Some(&JsonValue::Null));
        assert_eq!(
            value.get("romfs").and_then(|r| r.get("sha256")).and_then(|s| s.as_str()),
            Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
        );
        // Rewriting a parsed canonical document is byte-identical.
        assert_eq!(json_dumps_indent2(&value), text);
        // Trailing garbage and malformed input are errors.
        assert!(json_parse("{}{}").is_err());
        assert!(json_parse("[1,]").is_err());
        assert!(json_parse("\"unterminated").is_err());
        // Integers past i64::MAX parse as UInt; fractions are refused
        // (JsonValue has no float variant).
        assert_eq!(json_parse("18446744073709551615").unwrap(), JsonValue::UInt(u64::MAX));
        assert!(json_parse("1.5").is_err());
        assert!(json_parse("\"lone \\ud800 surrogate\"").is_err());
        // Excessive nesting is refused, not a stack overflow.
        let deep = format!("{}1{}", "[".repeat(10_000), "]".repeat(10_000));
        assert!(json_parse(&deep).is_err());
        let deep_object = format!("{}1{}", "{\"a\":".repeat(1_000), "}".repeat(1_000));
        assert!(json_parse(&deep_object).is_err());
        // Nesting within the cap still parses.
        let within_cap = format!("{}1{}", "[".repeat(256), "]".repeat(256));
        assert!(json_parse(&within_cap).is_ok());
    }

    #[test]
    fn data_dir_resolution_order() {
        let base = temp_dir("data-resolution");
        let exe_dir = base.join("x/y/exe");
        // <exe>/tools/data wins over the transition and ../../../ layouts.
        std::fs::create_dir_all(exe_dir.join("tools/data")).unwrap();
        std::fs::create_dir_all(exe_dir.join("_internal/tools/data")).unwrap();
        std::fs::create_dir_all(base.join("tools/data")).unwrap();
        let cwd = base.join("cwd");
        std::fs::create_dir_all(cwd.join("tools/data")).unwrap();
        assert_eq!(select_data_dir(&data_dir_candidates(Some(&exe_dir), &cwd)), DataDir(exe_dir.join("tools/data")));
        // Then the _internal transition layout.
        std::fs::remove_dir_all(exe_dir.join("tools/data")).unwrap();
        assert_eq!(
            select_data_dir(&data_dir_candidates(Some(&exe_dir), &cwd)),
            DataDir(exe_dir.join("_internal/tools/data"))
        );
        // Then <exe>/../../../tools/data (base/tools/data here).
        std::fs::remove_dir_all(exe_dir.join("_internal/tools/data")).unwrap();
        assert_eq!(
            select_data_dir(&data_dir_candidates(Some(&exe_dir), &cwd)),
            DataDir(exe_dir.join("../../../tools/data"))
        );
        // Then ./tools/data, then the embedded fallback (empty path).
        std::fs::remove_dir_all(base.join("tools/data")).unwrap();
        assert_eq!(select_data_dir(&data_dir_candidates(Some(&exe_dir), &cwd)), DataDir(cwd.join("tools/data")));
        std::fs::remove_dir_all(cwd.join("tools/data")).unwrap();
        assert_eq!(select_data_dir(&data_dir_candidates(Some(&exe_dir), &cwd)), DataDir(PathBuf::new()));
    }

    #[test]
    fn read_at_bounds() {
        let mut cursor = std::io::Cursor::new(vec![1u8, 2, 3, 4, 5, 6, 7, 8, 9, 10]);
        let err = cursor.read_at(0, 512 * 1024 * 1024 + 1).unwrap_err();
        assert_eq!(err.to_string(), "Invalid/big read");

        let err = cursor.read_at(8, 4).unwrap_err();
        assert_eq!(err.to_string(), "Truncated input");

        let err = cursor.read_at(100, 1).unwrap_err();
        assert_eq!(err.to_string(), "Truncated input");

        // Zero-length reads at/beyond EOF are fine (Python read(0) == b"").
        assert_eq!(cursor.read_at(100, 0).unwrap(), Vec::<u8>::new());
        assert_eq!(cursor.read_at(10, 0).unwrap(), Vec::<u8>::new());
        assert_eq!(cursor.read_at(2, 3).unwrap(), vec![3, 4, 5]);
    }

    #[test]
    fn mtime_ns_out_of_range_has_own_error() {
        use std::time::{Duration, UNIX_EPOCH};
        // Ordinary stamps convert as before (unsigned past the epoch,
        // signed before it).
        assert_eq!(
            systemtime_mtime_ns_json(UNIX_EPOCH + Duration::from_secs(1)).unwrap(),
            JsonValue::UInt(1_000_000_000)
        );
        assert_eq!(
            systemtime_mtime_ns_json(UNIX_EPOCH - Duration::from_secs(1)).unwrap(),
            JsonValue::Int(-1_000_000_000)
        );
        // Past ~2554 the nanoseconds exceed u64; far enough before the
        // epoch they exceed i64. Both refuse with the mtime text, not
        // the `Invalid/big read` size-cap text.
        let far_future = UNIX_EPOCH + Duration::from_secs(20_000_000_000);
        let err = systemtime_mtime_ns_json(far_future).unwrap_err();
        assert_eq!(err.to_string(), "File modification time out of range");
        let far_past = UNIX_EPOCH - Duration::from_secs(10_000_000_000);
        let err = systemtime_mtime_ns_json(far_past).unwrap_err();
        assert_eq!(err.to_string(), "File modification time out of range");
    }

    #[test]
    fn seekread_file_and_cursor_agree() {
        let dir = temp_dir("seekread");
        let path = dir.join("data.bin");
        let data: Vec<u8> = (0u32..256).map(|i| i as u8).collect();
        let mut f = std::fs::File::create(&path).unwrap();
        f.write_all(&data).unwrap();
        drop(f);

        let mut file = std::fs::File::open(&path).unwrap();
        let mut cursor = std::io::Cursor::new(data.clone());
        assert_eq!(file.len(), 256);
        assert_eq!(cursor.len(), 256);
        for (off, len) in [(0u64, 16usize), (17, 100), (255, 1), (256, 0), (64, 64)] {
            assert_eq!(file.read_at(off, len).unwrap(), cursor.read_at(off, len).unwrap(), "off={off} len={len}");
        }
        // Truncation agrees too.
        assert_eq!(file.read_at(250, 16).unwrap_err().to_string(), cursor.read_at(250, 16).unwrap_err().to_string());
    }

    #[test]
    fn sha256_hex_known_vectors() {
        let expected = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(sha256_hex_of_bytes(b"abc"), expected);
        let dir = temp_dir("sha256");
        let path = dir.join("abc.bin");
        std::fs::write(&path, b"abc").unwrap();
        assert_eq!(sha256_hex_of_file(&path).unwrap(), expected);
    }

    #[test]
    fn load_expected_absent_dir_is_empty_and_embedded_fallback() {
        let dir = temp_dir("expected-empty");
        let versions = load_expected(&DataDir(dir.clone())).unwrap();
        assert!(versions.0.is_empty());

        // The empty-path DataDir is the embedded fallback (no tools/data
        // directory found during resolution).
        let embedded = load_expected(&DataDir(PathBuf::new())).unwrap();
        assert!(embedded.0.contains_key("1.0.0"), "{:?}", embedded.0.keys().collect::<Vec<_>>());
        assert!(embedded.0.contains_key("1.0.1"));
        assert_eq!(embedded.0["1.0.0"].version, 0);
        assert_eq!(embedded.0["1.0.1"].version, 65536);
        assert!(!embedded.0["1.0.0"].exefs_sha256["main"].is_empty());
        assert!(!embedded.0["1.0.0"].romfs_sha256.is_empty());
    }

    #[test]
    fn load_expected_parses_files() {
        let dir = temp_dir("expected-files");
        std::fs::write(
            dir.join("expected-v9.9.9.json"),
            "{\n  \"display_version\": \"9.9.9\",\n  \"version\": 42,\n  \"exefs_sha256\": {\"main\": \"aa\"},\n  \"romfs\": {\"size\": 7, \"sha256\": \"bb\"}\n}\n",
        )
        .unwrap();
        // Files not matching expected-v*.json are ignored.
        std::fs::write(dir.join("other.json"), "{}").unwrap();
        let versions = load_expected(&DataDir(dir)).unwrap();
        assert_eq!(versions.0.len(), 1);
        let v = &versions.0["9.9.9"];
        assert_eq!(v.display_version, "9.9.9");
        assert_eq!(v.version, 42);
        assert_eq!(v.exefs_sha256["main"], "aa");
        assert_eq!(v.romfs_size, 7);
        assert_eq!(v.romfs_sha256, "bb");
    }

    #[test]
    fn run_validates_existence_then_dispatches_extraction() {
        let dir = temp_dir("run");
        let base = dir.join("game.nsp");
        std::fs::write(&base, b"not a real package (synthetic fixture)").unwrap();
        let missing_config = dir.join("nope.toml");

        // Existing but non-package base: container detection refuses it
        // with the Python message (Task 2 advanced `run` to detection).
        let cli = CliArgs { config: Some(missing_config.clone()), base: Some(base.clone()), ..CliArgs::default() };
        let err = run(&cli).unwrap_err();
        assert!(err.to_string().contains("Expected a game package"), "{err}");

        // A container-valid package now dispatches into extraction
        // (Task 8): its 4-byte NCA is refused by the header check, as
        // Python's extract_exefs would refuse it — never a stub line.
        let valid = dir.join("valid.nsp");
        std::fs::write(&valid, pfs0(&[("aaaa.nca", b"AAAA")])).unwrap();
        let cli = CliArgs { config: Some(missing_config.clone()), base: Some(valid), ..CliArgs::default() };
        let err = run(&cli).unwrap_err();
        assert_eq!(err.to_string(), "Truncated NCA header");

        // Python order: base, then update, then keys existence.
        let cli = CliArgs {
            config: Some(missing_config.clone()),
            base: Some(base.clone()),
            update: Some(dir.join("missing-update.nsp")),
            keys: Some(dir.join("missing-keys")),
            ..CliArgs::default()
        };
        let err = run(&cli).unwrap_err();
        assert!(
            err.to_string().starts_with(&format!("Update not found: {}", dir.join("missing-update.nsp").display())),
            "{err}"
        );

        let cli = CliArgs {
            config: Some(missing_config.clone()),
            base: Some(base.clone()),
            keys: Some(dir.join("missing-keys")),
            ..CliArgs::default()
        };
        let err = run(&cli).unwrap_err();
        assert!(
            err.to_string().starts_with(&format!("Keys file not found: {}", dir.join("missing-keys").display())),
            "{err}"
        );

        // Bad keys encoding is reported (extract_exefs loads keys before
        // container detection in Python too).
        let keys_path = dir.join("prod.keys");
        std::fs::write(&keys_path, "good=aa\nbad=zz\n").unwrap();
        let cli =
            CliArgs { config: Some(missing_config), base: Some(base), keys: Some(keys_path), ..CliArgs::default() };
        let err = run(&cli).unwrap_err();
        assert_eq!(err.to_string(), "Invalid key encoding at line 2");
    }

    // --- Container builders, byte-for-byte mirrors of the Python test
    // builders (`builder/crates/extractor/tests/:13-34`, `pfs0` from
    // `builder/crates/extractor/tests/:17-24`). Synthetic bytes only.

    fn pfs0(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut entries: Vec<u8> = Vec::new();
        let mut names: Vec<u8> = Vec::new();
        let mut data: Vec<u8> = Vec::new();
        for (name, blob) in files {
            entries.extend_from_slice(&(data.len() as u64).to_le_bytes());
            entries.extend_from_slice(&(blob.len() as u64).to_le_bytes());
            entries.extend_from_slice(&(names.len() as u32).to_le_bytes());
            entries.extend_from_slice(&0u32.to_le_bytes());
            names.extend_from_slice(name.as_bytes());
            names.push(0);
            data.extend_from_slice(blob);
        }
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"PFS0");
        out.extend_from_slice(&(files.len() as u32).to_le_bytes());
        out.extend_from_slice(&(names.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&entries);
        out.extend_from_slice(&names);
        out.extend_from_slice(&data);
        out
    }

    fn hfs0(files: &[(&str, &[u8])]) -> Vec<u8> {
        // Entry: offset, size, name offset, hashed size, padded to 0x20,
        // plus 32 bytes of (zero) sha-256: stride 0x40.
        let mut entries: Vec<u8> = Vec::new();
        let mut names: Vec<u8> = Vec::new();
        let mut data: Vec<u8> = Vec::new();
        for (name, blob) in files {
            let mut entry: Vec<u8> = Vec::new();
            entry.extend_from_slice(&(data.len() as u64).to_le_bytes());
            entry.extend_from_slice(&(blob.len() as u64).to_le_bytes());
            entry.extend_from_slice(&(names.len() as u32).to_le_bytes());
            entry.extend_from_slice(&0u32.to_le_bytes());
            entry.resize(0x20, 0);
            entry.resize(0x40, 0);
            entries.extend_from_slice(&entry);
            names.extend_from_slice(name.as_bytes());
            names.push(0);
            data.extend_from_slice(blob);
        }
        let mut out: Vec<u8> = Vec::new();
        out.extend_from_slice(b"HFS0");
        out.extend_from_slice(&(files.len() as u32).to_le_bytes());
        out.extend_from_slice(&(names.len() as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&entries);
        out.extend_from_slice(&names);
        out.extend_from_slice(&data);
        out
    }

    fn xci(secure_files: &[(&str, &[u8])], partitions: &[&str], prefix: u64) -> Vec<u8> {
        let root: u64 = 0xf000; // the header's root HFS0 offset, from the header start
        let mut image = vec![0u8; (prefix + GAMECARD_HEAD) as usize];
        image.extend_from_slice(b"HEAD");
        image.resize(image.len() + (GAMECARD_ROOT_FIELD - 4) as usize, 0);
        image.extend_from_slice(&root.to_le_bytes());
        image.resize((prefix + root) as usize, 0);
        let mut parts: Vec<(&str, Vec<u8>)> = Vec::new();
        for name in partitions {
            let owned_name = format!("{name}.bin");
            let blob = vec![b'p'; 16];
            parts.push((name, hfs0(&[(&owned_name, &blob)])));
        }
        if let Some(secure) = parts.iter_mut().find(|(name, _)| *name == "secure") {
            secure.1 = hfs0(secure_files);
        }
        let root_files: Vec<(&str, &[u8])> = parts.iter().map(|(n, b)| (*n, b.as_slice())).collect();
        image.extend_from_slice(&hfs0(&root_files));
        image
    }

    #[test]
    fn secure_partition_entries_both_prefixes() {
        let nca_a = vec![b'A'; 0xc00];
        let nca_b = vec![b'B'; 0x20];
        let secure_files: [(&str, &[u8]); 2] = [("aaaa.nca", &nca_a), ("bbbb.cnmt.nca", &nca_b)];
        for prefix in [GAMECARD_PREFIX, 0] {
            let bytes = xci(&secure_files, &["update", "normal", "logo", "secure"], prefix);
            let mut cursor = std::io::Cursor::new(bytes);
            let (kind, entries) = container_entries(&mut cursor).unwrap();
            assert_eq!(kind, "xci", "prefix={prefix}");
            assert_eq!(
                entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(),
                vec!["aaaa.nca", "bbbb.cnmt.nca"],
                "prefix={prefix}"
            );
            for (entry, want) in entries.iter().zip([&nca_a, &nca_b]) {
                assert_eq!(
                    cursor.read_at(entry.offset, entry.size as usize).unwrap().as_slice(),
                    want.as_slice(),
                    "the entry points at its data (prefix={prefix})"
                );
            }
        }
    }

    #[test]
    fn xci_without_secure_refused() {
        let bytes = xci(&[], &["update", "normal"], GAMECARD_PREFIX);
        let mut cursor = std::io::Cursor::new(bytes);
        let err = container_entries(&mut cursor).unwrap_err();
        assert!(err.to_string().contains("secure"), "{err}");
        assert_eq!(
            err.to_string(),
            "The cartridge image (.xci) has no 'secure' partition (damaged, or a converted image)"
        );
    }

    #[test]
    fn non_package_refused() {
        let mut cursor = std::io::Cursor::new(b"this is not a switch package at all".to_vec());
        let err = container_entries(&mut cursor).unwrap_err();
        assert!(err.to_string().contains("Expected a game package"), "{err}");
        assert_eq!(err.to_string(), "Expected a game package: an NSP (PFS0) or a cartridge image (.xci)");
    }

    #[test]
    fn pfs0_duplicate_name_refused() {
        let bytes = pfs0(&[("a.nca", b"AAAA"), ("a.nca", b"BBBB")]);
        let mut cursor = std::io::Cursor::new(bytes.clone());
        let err = partition_entries(&mut cursor, 0, bytes.len() as u64, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "Duplicate partition filename");
    }

    #[test]
    fn pfs0_unsafe_name_refused() {
        for name in ["", ".", "..", "a/b", "a\\b"] {
            let bytes = pfs0(&[(name, b"DATA")]);
            let mut cursor = std::io::Cursor::new(bytes.clone());
            let err = partition_entries(&mut cursor, 0, bytes.len() as u64, b"PFS0", 24).unwrap_err();
            assert_eq!(err.to_string(), "Unsafe partition filename", "{name:?}");
        }
    }

    #[test]
    fn pfs0_overlap_refused() {
        let data_a = vec![b'A'; 16];
        let data_b = vec![b'B'; 16];
        let mut bytes = pfs0(&[("a.nca", &data_a), ("b.nca", &data_b)]);
        let bound = bytes.len() as u64;
        // Second entry (at 16 + 24) repointed at offset 0: inside the first.
        bytes[40..48].copy_from_slice(&0u64.to_le_bytes());
        let mut cursor = std::io::Cursor::new(bytes);
        let err = partition_entries(&mut cursor, 0, bound, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "Overlapping partition entries");
    }

    #[test]
    fn pfs0_entry_out_of_bounds_refused() {
        let mut bytes = pfs0(&[("a.nca", b"AAAA")]);
        let bound = bytes.len() as u64;
        // First entry's length field (16 + 8) inflated past the bound.
        bytes[24..32].copy_from_slice(&1000u64.to_le_bytes());
        let mut cursor = std::io::Cursor::new(bytes);
        let err = partition_entries(&mut cursor, 0, bound, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "Partition entry out of bounds");
    }

    #[test]
    fn truncated_header_refused() {
        // Via container_entries: a bare PFS0 magic reaches partition_entries
        // with bound == file size (4) < 16.
        let mut cursor = std::io::Cursor::new(b"PFS0".to_vec());
        let err = container_entries(&mut cursor).unwrap_err();
        assert_eq!(err.to_string(), "Truncated partition header");

        // bound < 16 is refused before the magic is even read.
        let bytes = pfs0(&[("a.nca", b"AAAA")]);
        let mut cursor = std::io::Cursor::new(bytes);
        let err = partition_entries(&mut cursor, 0, 8, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "Truncated partition header");

        let mut cursor = std::io::Cursor::new(b"XXXXXXXXYYYY".to_vec());
        let err = partition_entries(&mut cursor, 0, 8, b"HFS0", 0x40).unwrap_err();
        assert_eq!(err.to_string(), "Truncated partition header");
    }

    #[test]
    fn pfs0_invalid_utf8_name_refused() {
        // Python's decode error stays observable through `main` (a
        // ValueError subclass), so its text is reproduced. Name bytes
        // start at 16 + 24 in a one-entry PFS0.
        let mut bytes = pfs0(&[("ab.nca", b"AAAA")]);
        let bound = bytes.len() as u64;
        bytes[40] = 0xff;
        bytes[41] = 0x00; // the name is now the single byte 0xFF
        let mut cursor = std::io::Cursor::new(bytes.clone());
        let err = partition_entries(&mut cursor, 0, bound, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "'utf-8' codec can't decode byte 0xff in position 0: invalid start byte");

        let mut bytes = pfs0(&[("ab.nca", b"AAAA")]);
        bytes[40] = 0xe2;
        bytes[41] = 0x82;
        bytes[42] = 0x00; // truncated 3-byte sequence, then the NUL terminator
        let mut cursor = std::io::Cursor::new(bytes);
        let err = partition_entries(&mut cursor, 0, bound, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "'utf-8' codec can't decode bytes in position 0-1: unexpected end of data");

        // One-byte incomplete span: singular form, with the byte.
        let mut bytes = pfs0(&[("ab.nca", b"AAAA")]);
        bytes[40] = 0xe2;
        bytes[41] = 0x00; // the name is now the single byte 0xE2
        let mut cursor = std::io::Cursor::new(bytes);
        let err = partition_entries(&mut cursor, 0, bound, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "'utf-8' codec can't decode byte 0xe2 in position 0: unexpected end of data");

        // Two-byte bad span (3-byte starter + continuations, then 'A'):
        // plural range form, no byte.
        let mut bytes = pfs0(&[("ab.nca", b"AAAA")]);
        bytes[40] = 0xe2;
        bytes[41] = 0x82;
        bytes[42] = b'A';
        bytes[43] = 0x00;
        let mut cursor = std::io::Cursor::new(bytes);
        let err = partition_entries(&mut cursor, 0, bound, b"PFS0", 24).unwrap_err();
        assert_eq!(err.to_string(), "'utf-8' codec can't decode bytes in position 0-1: invalid continuation byte");
    }

    // --- NCA crypto: KATs generated with Python `cryptography` 51.0.1
    // (system python3 at authoring time) from the synthetic patterns
    // reproduced in each test. Keys/plaintargets are test-only bytes
    // (`bytes(range(...))` patterns), never real package key material.

    fn kat_bytes(hex: &str) -> Vec<u8> {
        decode_hex(hex).expect("KAT hex must decode")
    }

    fn kat16(hex: &str) -> [u8; 16] {
        kat_bytes(hex).try_into().unwrap()
    }

    fn fs_pattern() -> Vec<u8> {
        (0..512).map(|i| ((i * 3 + 7) % 256) as u8).collect()
    }

    fn plain_nca_header(size: u64) -> Vec<u8> {
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x200..0x204].copy_from_slice(b"NCA3");
        hdr[0x208..0x210].copy_from_slice(&size.to_le_bytes());
        hdr
    }

    fn ticket_bytes(sig: u32, rights: &[u8; 16], key: &[u8; 16], personalized: bool) -> Vec<u8> {
        let body: usize = match sig {
            0x10000 | 0x10003 => 0x240,
            0x10001 | 0x10004 => 0x140,
            _ => 0x80,
        };
        let mut out = vec![0u8; body + 0x180];
        out[0..4].copy_from_slice(&sig.to_le_bytes());
        out[body + 0x40..body + 0x50].copy_from_slice(key);
        if personalized {
            out[body + 0x141] = 1;
        }
        out[body + 0x160..body + 0x170].copy_from_slice(rights);
        out
    }

    fn ticket_entry(name: &str, offset: u64, size: u64) -> ContainerEntry {
        ContainerEntry { name: name.to_string(), offset, size }
    }

    #[test]
    fn xts_header_sector_kat() {
        // `cryptography` AES-XTS encrypt of the pattern sector under
        // key bytes(range(32)), tweaks 0 and 5 (big-endian u128).
        let key = kat_bytes("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        let sector: Vec<u8> = (0..512).map(|i| ((i * 7 + 3) % 256) as u8).collect();
        let ct_tweak0 = kat_bytes(concat!(
            "e9e4c0294045c8e699038ed38c1492e8816242a7bbee575625e05b31cff60941",
            "df04be102fb03464907ac2688094baa86937b0d63d31df36a474c5f2820d2ecd",
            "b0662bb7cf5cdf379ab352ab3a8f3c35dce0afd2cfde9ba1e2a818660a3e5fe6",
            "bd6e7f1c26252ded96eaf98d1d821d16ff1a83cced5f8b16aa4684fde4e48ac0",
            "35aaa94d79ffb8aaef9973ef02f837fccdfee435e3a0b796256b1de19b71e9f3",
            "c7048165782da1c47742f3361310898b1affbe719f5695c051ecea6d42a233a8",
            "81343007117c655d9cc5b3f5f96780c2a66a26619c817530a7b2e56337428443",
            "ae0ce06c13f9a3edbb2a1c9600da1a4c38bf2575988cd7df5cd1ffff836a9f28",
            "f76c898f018e8b7530d3edf67a5329234b1345c16e0f9243f3a1c4b9959527c0",
            "9d2589b2fc49c69b3ee88e2def0838b42e20c1b32d6e145edb31dda52216d2ce",
            "4c821eb3f3eed9c32b34cdac9b7d6475f0351c016f659396c4396f51b9a123f9",
            "0e81b283c75c8390e36147dd378f29e8de3b60d9a525053cf2e1702ca972eaaf",
            "4d1e1d95ceba3793dc7ce9f3cf3aa581cd56346cfa9930edb2b262302826cdaa",
            "64177f7b9d77993097cf1146fb43e815611ec56d6a08f6e2afd120764170babf",
            "bb3a1f4412ad2f7c3c0693602c85462a506113e74b21b3cb3a79b33bba5e33bc",
            "b2f6624aa3c8ab0b1378ab3a1c2fa9e3bed7452526e79aa38a2fc5da77034082",
        ));
        let ct_tweak5 = kat_bytes(concat!(
            "c25ab09cbee1d8c56df6577b2559ab16d8a8848f6b5eac0162f7fd5c0d53ffa7",
            "4000b534acf2cc5a43a044cdacd124bf2b086640a9c548b75fdcaebe54ce0c3d",
            "122556a13855e8d1e268b11f9132a1c25697c114c44e0695d403da9c1d9220cb",
            "73e72ff996b6e49b0f4e59c2ada889e2a24367a03b566dff92f3628ac0f7cefe",
            "a2f64428524729a6e460c4c424b908fdca3216e025a877e8e93776d7b89c53d4",
            "13816ad61e67f1319b50179f4a3e7a6c45d6a3ae03ee7876c3db6d2392164e37",
            "9b20896ee4d3bb88009244fc595082bc35c2606a09edb52f925e87380309b353",
            "8e506e0889ed0762054ef7ff4ba1b28581c7bc27cd987eecb5da8ac7d78f8a79",
            "80a6e0a1368f9083dd399b19868dddef5f94298e3a0d973a934ead8cf5d56267",
            "2341e412cc68a688d4a4080b29a798f9a0b92b3ad908f26a62ea943d437d94db",
            "f08c9075c862598dfbf90b2796e9b968d87871781ea694a1e38bc3c078665c0d",
            "4db956af6a5dc9ea257373dbbb181813e40b738815331677d6fbe7efe0f28f65",
            "a287ee7bc63141ad2d49652799a12bbbaeb28757b998de09066f8fc26fed5c02",
            "87170edbfdfe64e2c7b8a4dba1e60887fb7bf6e67843ea4ac8c27d0560db428e",
            "b3680114e5d26706c5ed8189484b33383a888917dc11486c5867810fee3dd016",
            "22f1f46f11801bc4084120c02d2616fea94aa362775bee433a7879d457818134",
        ));
        assert_eq!(ct_tweak0.len(), 512);
        assert_eq!(ct_tweak5.len(), 512);
        assert_eq!(xts_decrypt_sector(&key, &[0u8; 16], &ct_tweak0).unwrap(), sector);
        let mut tweak5 = [0u8; 16];
        tweak5[15] = 5; // 5u128.to_bytes(16, 'big')
        assert_eq!(xts_decrypt_sector(&key, &tweak5, &ct_tweak5).unwrap(), sector);
        // Empty input is a no-op in Python's XTS decryptor too.
        assert_eq!(xts_decrypt_sector(&key, &[0u8; 16], &[]).unwrap(), Vec::<u8>::new());
        // XTS-256 arm (64-byte key): `cryptography` encrypt of the
        // 32-byte pattern (i*9+2)%256 under bytes(range(64)), tweak 0.
        let key64 = kat_bytes(concat!(
            "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
            "202122232425262728292a2b2c2d2e2f303132333435363738393a3b3c3d3e3f",
        ));
        let data32: Vec<u8> = (0..32).map(|i| ((i * 9 + 2) % 256) as u8).collect();
        assert_eq!(
            xts_decrypt_sector(
                &key64,
                &[0u8; 16],
                &kat_bytes("6c9dc666c2f37ad1d9f53ff953f67653017c1fa3ff4738149d28cc4c8b386563"),
            )
            .unwrap(),
            data32
        );
    }

    #[test]
    fn ecb_derive_kat() {
        // Key-area blob: ECB encrypt (under bytes(range(32,48))) of the
        // 64-byte pattern (i*3+1)%256; Python derivation takes [32:48].
        let key = kat16("202122232425262728292a2b2c2d2e2f");
        let blob_ct = kat_bytes(concat!(
            "680f6b9cffe0ad5d37c0f1c041c1025774e7bac8b38ce0df66a78f2b8e5b2f3d",
            "bb1aa0a0900b3b7be38194e5a00bc7e431c915b5d911093a3e666469925038dc",
        ));
        let derived = kat16("6164676a6d707376797c7f8285888b8e");
        let decrypted = aes_ecb_decrypt(&key, &blob_ct).unwrap();
        assert_eq!(decrypted.len(), 64);
        for (i, byte) in decrypted.iter().enumerate() {
            assert_eq!(*byte, ((i * 3 + 1) % 256) as u8, "blob byte {i}");
        }
        assert_eq!(&decrypted[32..48], &derived[..]);
        // Integrated key-area path (`nca_ctr_key`, generation 0).
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x206] = 1; // generation = max(1, 0) - 1 = 0
        hdr[0x300..0x340].copy_from_slice(&blob_ct);
        let keys = HashMap::from([("key_area_key_application_00".to_string(), key.to_vec())]);
        assert_eq!(nca_ctr_key(&hdr, &keys, &HashMap::new()).unwrap(), derived);
    }

    #[test]
    fn ecb_ticket_kat() {
        // Ticket-key ECB: `cryptography` encrypt of the 16-byte pattern
        // (i*5+9)%256 under titlekek bytes(range(48,64)).
        let titlekek = kat16("303132333435363738393a3b3c3d3e3f");
        let plain = kat16("090e13181d22272c31363b40454a4f54");
        let ct = kat_bytes("e81ac3ed60d1ba9fdbf904714d6ed8a9");
        assert_eq!(aes_ecb_decrypt(&titlekek, &ct).unwrap(), plain.to_vec());
        // AES-192 arm: `cryptography` ECB of (i*7+5)%256 under
        // bytes(range(112,136)).
        let key192 = kat_bytes("707172737475767778797a7b7c7d7e7f8081828384858687");
        assert_eq!(
            aes_ecb_decrypt(&key192, &kat_bytes("60461abbd83b7e011f57547fc8d15fa5")).unwrap(),
            kat_bytes("050c131a21282f363d444b525960676e")
        );
        // Integrated rights-managed path: generation 1, ticket in map.
        let rights = [0xABu8; 16];
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x206] = 2; // generation = 1
        hdr[0x230..0x240].copy_from_slice(&rights);
        let tickets = HashMap::from([(rights, kat16("e81ac3ed60d1ba9fdbf904714d6ed8a9"))]);
        let keys = HashMap::from([("titlekek_01".to_string(), titlekek.to_vec())]);
        assert_eq!(nca_ctr_key(&hdr, &keys, &tickets).unwrap(), plain);
    }

    #[test]
    fn ctr_kat() {
        // Fixed key bytes(range(64,80)) / IV bytes(range(80,96)); stream
        // is a 16-byte discarded prefix + 40-byte pattern plaintext,
        // `cryptography` AES-CTR ciphertext embedded. Caller slicing
        // exactly as Python (`ctr_apply(...)[16:]`) recovers the 40 bytes.
        let key = kat16("404142434445464748494a4b4c4d4e4f");
        let iv = kat16("505152535455565758595a5b5c5d5e5f");
        let mut stream: Vec<u8> = (0..16).map(|i| ((i * 13 + 200) % 256) as u8).collect();
        let plain40: Vec<u8> = (0..40).map(|i| ((i * 11 + 4) % 256) as u8).collect();
        stream.extend_from_slice(&plain40);
        let ct = kat_bytes(concat!(
            "0efbb0fda492888c2993de5a67b2c949d92c90705478ea5df9b682313152e7ed",
            "853630fb8bd0191659b9ad58da6e5947fcbb2a5efd4fae8b",
        ));
        assert_eq!(ct.len(), 56);
        assert_eq!(aes_ctr_crypt(&key, &iv, &stream).unwrap(), ct);
        let back = aes_ctr_crypt(&key, &iv, &ct).unwrap();
        assert_eq!(&back[16..], &plain40[..]);
        // AES-192 arm: `cryptography` CTR of the same 40-byte pattern
        // under bytes(range(112,136)) with the same IV.
        let key192 = kat_bytes("707172737475767778797a7b7c7d7e7f8081828384858687");
        assert_eq!(
            aes_ctr_crypt(&key192, &iv, &plain40).unwrap(),
            kat_bytes(concat!("7398b9280829a66d373c92fa0073b8670a1c6cb7e1871924bf8c829fb4127bbfd701", "3027330058a6",))
        );
    }

    #[test]
    fn ctr_ex_iv_kat() {
        // Python (`extract.py:337-340`): high = fs[0x140:0x148][::-1];
        // CTR-EX replaces bytes 4..8 of `high` with generation BE
        // (`high[:4] + generation.to_bytes(4, 'big')`), then appends
        // (aligned // 16) as 8-byte BE. Generation 7 here.
        let fs = fs_pattern();
        assert_eq!(ctr_iv(&fs, 0x12340), kat16("dcd9d6d3d0cdcac70000000000001234"));
        assert_eq!(ctr_iv_ex(&fs, 0x12340, 7), kat16("dcd9d6d3000000070000000000001234"));
    }

    #[test]
    fn plain_header_detected() {
        // NCA3 in clear at 0x200: no keys consulted (empty map).
        let hdr_bytes = plain_nca_header(0xC00);
        let mut padded = vec![0xEEu8; 16];
        padded.extend_from_slice(&hdr_bytes);
        let mut cursor = std::io::Cursor::new(padded);
        let (hdr, plain) = read_nca_header(&mut cursor, 16, 0xC00, &HashMap::new()).unwrap();
        assert!(plain);
        assert_eq!(&hdr[..], &hdr_bytes[..]);
    }

    #[test]
    fn encrypted_without_header_key_refused() {
        let mut cursor = std::io::Cursor::new(vec![0u8; 0xC00]);
        let err = read_nca_header(&mut cursor, 0, 0xC00, &HashMap::new()).unwrap_err();
        assert!(err.to_string().contains("prod.keys is needed"), "{err}");
        assert_eq!(
            err.to_string(),
            "This package is encrypted: prod.keys is needed (a decrypted .dnsp / .dxci needs none)"
        );
    }

    #[test]
    fn wrong_key_refused_at_nca3() {
        // Verified with Python `cryptography`: XTS-decrypting a zero
        // header under 0xFF*32 does not yield NCA3 at 0x200.
        let mut cursor = std::io::Cursor::new(vec![0u8; 0xC00]);
        let keys = HashMap::from([("header_key".to_string(), vec![0xFFu8; 32])]);
        let err = read_nca_header(&mut cursor, 0, 0xC00, &keys).unwrap_err();
        assert_eq!(
            err.to_string(),
            "The package could not be decrypted: this prod.keys does not match it, or the .nsp is damaged"
        );
    }

    #[test]
    fn nca_size_mismatch_refused() {
        let mut cursor = std::io::Cursor::new(plain_nca_header(0x1000));
        let err = read_nca_header(&mut cursor, 0, 0xC00, &HashMap::new()).unwrap_err();
        assert_eq!(err.to_string(), "NCA size does not match container entry");
    }

    #[test]
    fn section_oob_refused() {
        // Header section table (0x240): end*512 beyond the NCA size.
        let mut hdr_bytes = plain_nca_header(0x2000);
        hdr_bytes[0x240..0x244].copy_from_slice(&6u32.to_le_bytes());
        hdr_bytes[0x244..0x248].copy_from_slice(&0x21u32.to_le_bytes());
        let mut cursor = std::io::Cursor::new(hdr_bytes);
        let err = read_nca_header(&mut cursor, 0, 0x2000, &HashMap::new()).unwrap_err();
        assert_eq!(err.to_string(), "NCA section out of bounds");
        // Size below one header is refused first (`size >= 0xc00`).
        let mut cursor = std::io::Cursor::new(plain_nca_header(0xC00));
        let err = read_nca_header(&mut cursor, 0, 0xBFF, &HashMap::new()).unwrap_err();
        assert_eq!(err.to_string(), "Truncated NCA header");
    }

    #[test]
    fn missing_titlekek_refused() {
        let rights = [0x11u8; 16];
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x206] = 5; // generation = 4
        hdr[0x230..0x240].copy_from_slice(&rights);
        let tickets = HashMap::from([(rights, [0x22u8; 16])]);
        let err = nca_ctr_key(&hdr, &HashMap::new(), &tickets).unwrap_err();
        assert!(err.to_string().contains("titlekek_04"), "{err}");
        assert!(err.to_string().contains("older firmware"), "{err}");
        assert_eq!(
            err.to_string(),
            "prod.keys has no titlekek_04: it was dumped from a console with older firmware than this game needs; dump it again after updating the console"
        );
    }

    #[test]
    fn missing_key_area_refused() {
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x206] = 3;
        hdr[0x220] = 1; // generation = max(3, 1) - 1 = 2
        hdr[0x207] = 1; // ocean
        let err = nca_ctr_key(&hdr, &HashMap::new(), &HashMap::new()).unwrap_err();
        assert_eq!(
            err.to_string(),
            "prod.keys has no key_area_key_ocean_02: it was dumped from a console with older firmware than this game needs; dump it again after updating the console"
        );
    }

    #[test]
    fn unsupported_key_area_refused() {
        for area in [3u8, 0xFF] {
            let mut hdr = vec![0u8; 0xC00];
            hdr[0x207] = area;
            let err = nca_ctr_key(&hdr, &HashMap::new(), &HashMap::new()).unwrap_err();
            assert_eq!(err.to_string(), "Unsupported NCA key area", "area={area}");
        }
    }

    #[test]
    fn generation_clamped() {
        // Generation bytes 0,0: max(0,0)-1 clamps to 0, `_00` name.
        let hdr = vec![0u8; 0xC00];
        let err = nca_ctr_key(&hdr, &HashMap::new(), &HashMap::new()).unwrap_err();
        assert!(err.to_string().contains("_00"), "{err}");
        assert_eq!(
            err.to_string(),
            "prod.keys has no key_area_key_application_00: it was dumped from a console with older firmware than this game needs; dump it again after updating the console"
        );
    }

    #[test]
    fn personalized_ticket_refused() {
        let bytes = ticket_bytes(0x10002, &[0x11u8; 16], &[0x22u8; 16], true);
        let entries = vec![ticket_entry("ticket.tik", 0, bytes.len() as u64)];
        let mut cursor = std::io::Cursor::new(bytes);
        let err = common_tickets(&mut cursor, &entries).unwrap_err();
        assert_eq!(err.to_string(), "Personalized NSP tickets are unsupported; a common ticket is required");
    }

    #[test]
    fn conflicting_tickets_refused() {
        let rights = [0x11u8; 16];
        let first = ticket_bytes(0x10002, &rights, &[0x22u8; 16], false);
        let second = ticket_bytes(0x10002, &rights, &[0x33u8; 16], false);
        let second_at = first.len() as u64;
        let mut bytes = first.clone();
        bytes.extend_from_slice(&second);
        let entries =
            vec![ticket_entry("a.tik", 0, first.len() as u64), ticket_entry("b.tik", second_at, second.len() as u64)];
        let mut cursor = std::io::Cursor::new(bytes);
        let err = common_tickets(&mut cursor, &entries).unwrap_err();
        assert_eq!(err.to_string(), "Conflicting NSP tickets");
    }

    #[test]
    fn bad_ticket_sig_refused() {
        let bytes = ticket_bytes(0x1234, &[0x11u8; 16], &[0x22u8; 16], false);
        let entries = vec![ticket_entry("ticket.tik", 0, bytes.len() as u64)];
        let mut cursor = std::io::Cursor::new(bytes);
        let err = common_tickets(&mut cursor, &entries).unwrap_err();
        assert_eq!(err.to_string(), "Unsupported NSP ticket signature type");
    }

    #[test]
    fn common_tickets_collects_common_ticket() {
        // Same rights+key twice is not a conflict; non-tickets skipped.
        let rights = [0x11u8; 16];
        let key = [0x22u8; 16];
        let first = ticket_bytes(0x10002, &rights, &key, false);
        let second = ticket_bytes(0x10000, &rights, &key, false);
        let second_at = first.len() as u64;
        let mut bytes = first.clone();
        bytes.extend_from_slice(&second);
        let entries = vec![
            ticket_entry("a.tik", 0, first.len() as u64),
            ticket_entry("b.tik", second_at, second.len() as u64),
            ticket_entry("readme.bin", 0, 0),
        ];
        let mut cursor = std::io::Cursor::new(bytes);
        let tickets = common_tickets(&mut cursor, &entries).unwrap();
        assert_eq!(tickets.len(), 1);
        assert_eq!(tickets.get(&rights), Some(&key));
    }

    #[test]
    fn nca_inventory_and_program_nca_selection() {
        let game_id: u64 = 0x0100_2da0_1348_4000;
        let update_id: u64 = 0x0100_2da0_1348_4800;
        let mut program = plain_nca_header(0xC00);
        program[0x205] = 0; // Program
        program[0x210..0x218].copy_from_slice(&game_id.to_le_bytes());
        let mut meta = plain_nca_header(0xC00);
        meta[0x205] = 1; // Meta
        meta[0x210..0x218].copy_from_slice(&update_id.to_le_bytes());
        let mut bytes = program.clone();
        bytes.extend_from_slice(&meta);
        let entries = vec![
            ticket_entry("prog.nca", 0, 0xC00),
            ticket_entry("prog.cnmt.nca", 0xC00, 0xC00),
            ticket_entry("ticket.tik", 0, 0),
        ];
        let mut cursor = std::io::Cursor::new(bytes);
        let records = nca_inventory(&mut cursor, &entries, &HashMap::new()).unwrap();
        assert_eq!(records.len(), 2);
        assert_eq!(records[0].0.name, "prog.nca");
        assert_eq!(records[0].0.nca_offset, 0);
        assert_eq!(records[0].0.size, 0xC00);
        assert_eq!(records[0].0.content_type, 0);
        assert!(records[0].0.plain);
        assert_eq!(records[0].0.title_id, "01002DA013484000");
        assert_eq!(records[1].0.title_id, "01002DA013484800");
        assert_eq!(GAME_TITLE_ID, "01002DA013484000");
        assert_eq!(UPDATE_TITLE_ID, "01002DA013484800");

        let (record, _hdr) = program_nca(&records, false).unwrap();
        assert_eq!(record.name, "prog.nca");
        let (record, _hdr) = program_nca(&records, true).unwrap();
        assert_eq!(record.name, "prog.nca");

        // Wrong title id on the Program NCA.
        let mut wrong = records.clone();
        wrong[0].0.title_id = "0000000000000000".to_string();
        let err = program_nca(&wrong, false).unwrap_err();
        assert_eq!(
            err.to_string(),
            "This package is not the base game of Skyward Sword HD (expected title 01002DA013484000, found 0000000000000000)"
        );

        // Update flag but no update-title metadata.
        let mut not_update = records.clone();
        not_update[1].0.title_id = GAME_TITLE_ID.to_string();
        let err = program_nca(&not_update, true).unwrap_err();
        assert_eq!(err.to_string(), "The file is not the Skyward Sword HD update");

        // No Program NCA at all.
        let mut none = records.clone();
        none[0].0.content_type = 1;
        let err = program_nca(&none, false).unwrap_err();
        assert_eq!(err.to_string(), "Expected one Program NCA; updates, DLC and combined packages are unsupported");
    }

    #[test]
    fn section_read_oob_refused() {
        // Plain (keyless) section reader: pass-through + aligned-read
        // slicing, ExeFS bounds message by default, RomFS message via
        // `with_bounds_message` (Python has two section closures).
        let section: Vec<u8> = (0..0x40).map(|i| ((i * 5 + 1) % 256) as u8).collect();
        let mut source = vec![0u8; 0x100 + 0xC00 + 0x40];
        source[0x100 + 0xC00..0x100 + 0xC00 + 0x40].copy_from_slice(&section);
        let fs = vec![0u8; 0x200];
        let mut cursor = std::io::Cursor::new(source);
        {
            let mut reader = NcaSectionReader::new(&mut cursor, 0x100, None, 0xC00, 0x40, &fs);
            assert_eq!(reader.read(5, 10, None).unwrap(), section[5..15].to_vec());
            // Plain NCAs pass through regardless of generation.
            assert_eq!(reader.read(5, 10, Some(7)).unwrap(), section[5..15].to_vec());
            // rel == secsize with size 0 is in bounds.
            assert_eq!(reader.read(0x40, 0, None).unwrap(), Vec::<u8>::new());
            let err = reader.read(0x40, 1, None).unwrap_err();
            assert_eq!(err.to_string(), "Section read out of bounds");
        }
        {
            let mut reader =
                NcaSectionReader::new(&mut cursor, 0x100, None, 0xC00, 0x40, &fs).with_bounds_message("Section bounds");
            let err = reader.read(0x41, 0, None).unwrap_err();
            assert_eq!(err.to_string(), "Section bounds");
        }
    }

    #[test]
    fn section_reader_ctr_matches_python() {
        // Python `cryptography` AES-CTR over (4-byte prefix + 40-byte
        // pattern) at aligned 0xC10 under key bytes(range(96,112)) and
        // the `ctr_iv`/`ctr_iv_ex` IVs of `fs_pattern` (gen 7 for EX).
        // Reader: secstart 0xC00 + rel 20 => absolute 0xC14, aligned
        // 0xC10, skip 4 — the Python cookie-cutter slice.
        let fs = fs_pattern();
        let sec_key = kat16("606162636465666768696a6b6c6d6e6f");
        let plain40: Vec<u8> = (0..40).map(|i| ((i * 17 + 30) % 256) as u8).collect();
        assert_eq!(ctr_iv(&fs, 0xC10), kat16("dcd9d6d3d0cdcac700000000000000c1"));
        assert_eq!(ctr_iv_ex(&fs, 0xC10, 7), kat16("dcd9d6d30000000700000000000000c1"));
        for (ct_hex, generation) in [
            ("f2355ea99b38176fafe1e5ec852bafff692eb5bc2c060fd45198a413559b768201c8f661ec94b17075719f98", None),
            ("22bd51eb73c32a52cb6e80aa33b69cdcdb3e6219b05d3b97f9ab56114f5fab32d30c0c5292e56f852bf8e718", Some(7)),
        ] {
            let ct = kat_bytes(ct_hex);
            assert_eq!(ct.len(), 44);
            let mut source = vec![0u8; 0x200 + 0xC10 + 44];
            source[0x200 + 0xC10..0x200 + 0xC10 + 44].copy_from_slice(&ct);
            let mut cursor = std::io::Cursor::new(source);
            let mut reader = NcaSectionReader::new(&mut cursor, 0x200, Some(sec_key), 0xC00, 0x100, &fs);
            assert_eq!(reader.read(20, 40, generation).unwrap(), plain40);
        }
    }

    // --- ExeFS extraction: `plain_nca` mirrors `builder/crates/extractor/tests/`
    // byte-for-byte (offsets included), with tamper/corruption knobs for the
    // refusal cases. Synthetic bytes only.
    const EXEFS_BLOCK: usize = 0x200;

    #[derive(Clone, Copy, Default)]
    struct PlainNcaOpts {
        tamper_fs_header: bool,
        corrupt_hash_table: bool,
        corrupt_pfs_at: Option<usize>,
        fs_type: Option<[u8; 2]>,
    }

    fn sha256_digest(data: &[u8]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(data);
        hasher.finalize().into()
    }

    fn plain_nca_with(files: &[(&str, &[u8])], opts: PlainNcaOpts) -> Vec<u8> {
        let pfs_data = pfs0(files);
        let mut hashes: Vec<u8> = Vec::new();
        for pos in (0..pfs_data.len()).step_by(EXEFS_BLOCK) {
            let end = (pos + EXEFS_BLOCK).min(pfs_data.len());
            hashes.extend_from_slice(&sha256_digest(&pfs_data[pos..end]));
        }
        let mut body: Vec<u8> = hashes.clone();
        body.extend_from_slice(&pfs_data);
        body.resize(body.len() + (512 - body.len() % 512) % 512, 0);
        let mut fs = vec![0u8; 0x200];
        let fs_type = opts.fs_type.unwrap_or([1, 2]);
        fs[2] = fs_type[0];
        fs[3] = fs_type[1];
        fs[4] = 3; // AES-CTR
        fs[0x28..0x2C].copy_from_slice(&(EXEFS_BLOCK as u32).to_le_bytes());
        fs[0x2C..0x30].copy_from_slice(&2u32.to_le_bytes()); // hash levels
        fs[0x30..0x38].copy_from_slice(&0u64.to_le_bytes()); // hash offset
        fs[0x38..0x40].copy_from_slice(&(hashes.len() as u64).to_le_bytes());
        fs[0x40..0x48].copy_from_slice(&(hashes.len() as u64).to_le_bytes()); // pfs offset
        fs[0x48..0x50].copy_from_slice(&(pfs_data.len() as u64).to_le_bytes());
        fs[8..40].copy_from_slice(&sha256_digest(&hashes));
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x200..0x204].copy_from_slice(b"NCA3");
        hdr[0x208..0x210].copy_from_slice(&((0xC00 + body.len()) as u64).to_le_bytes());
        hdr[0x205] = 0; // Program content
        let game_id = u64::from_str_radix(GAME_TITLE_ID, 16).unwrap();
        hdr[0x210..0x218].copy_from_slice(&game_id.to_le_bytes());
        hdr[0x240..0x244].copy_from_slice(&((0xC00 / 512) as u32).to_le_bytes());
        hdr[0x244..0x248].copy_from_slice(&(((0xC00 + body.len()) / 512) as u32).to_le_bytes());
        hdr[0x400..0x600].copy_from_slice(&fs);
        hdr[0x280..0x2A0].copy_from_slice(&sha256_digest(&fs));
        // Corruptions land after the hashes above were stored, exactly like
        // a damaged package on disk.
        if opts.corrupt_hash_table {
            body[0] ^= 1;
        }
        if let Some(at) = opts.corrupt_pfs_at {
            body[hashes.len() + at] ^= 1;
        }
        if opts.tamper_fs_header {
            hdr[0x400] ^= 1;
        }
        let mut out = hdr;
        out.extend_from_slice(&body);
        out
    }

    fn plain_nca(files: &[(&str, &[u8])]) -> Vec<u8> {
        plain_nca_with(files, PlainNcaOpts::default())
    }

    fn plain_meta_nca(title_id: u64, content_type: u8) -> Vec<u8> {
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x200..0x204].copy_from_slice(b"NCA3");
        hdr[0x208..0x210].copy_from_slice(&0xC00u64.to_le_bytes());
        hdr[0x205] = content_type;
        hdr[0x210..0x218].copy_from_slice(&title_id.to_le_bytes());
        hdr
    }

    fn write_dnsp(dir: &Path, file_name: &str, nca_blobs: &[(&str, &[u8])]) -> PathBuf {
        let game = dir.join(file_name);
        std::fs::write(&game, pfs0(nca_blobs)).unwrap();
        game
    }

    const NCA_NAME: &str = "0123456789abcdef0123456789abcdef.nca";

    #[test]
    fn plain_exefs_no_keys_byte_identical() {
        let dir = temp_dir("exefs-plain");
        let npdm: &[u8] = b"npdm-bytes";
        let main: &[u8] = b"main-code";
        let exefs: [(&str, &[u8]); 2] = [("main.npdm", npdm), ("main", main)];
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &plain_nca(&exefs))]);
        let out = dir.join("a/exefs");
        let manifest = extract_exefs(&game, None, &out, false).unwrap();
        assert_eq!(std::fs::read(out.join("main.npdm")).unwrap(), npdm);
        assert_eq!(std::fs::read(out.join("main")).unwrap(), main);

        // Contractual manifest field order (plan Interfaces).
        let JsonValue::Object(pairs) = &manifest else {
            panic!("manifest must be an object: {manifest:?}");
        };
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "source",
                "source_size",
                "source_mtime_ns",
                "container",
                "update",
                "nca_inventory",
                "program",
                "section_index",
                "integrity",
                "files",
            ]
        );
        let metadata = std::fs::metadata(&game).unwrap();
        let canonical = std::fs::canonicalize(&game).unwrap();
        assert_eq!(manifest.get("source"), Some(&JsonValue::Str(canonical.to_string_lossy().into_owned())));
        assert_eq!(manifest.get("source_size").and_then(|v| v.as_u64()), Some(metadata.len()));
        let mtime_ns = metadata.modified().unwrap().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        assert_eq!(manifest.get("source_mtime_ns").and_then(|v| v.as_u64()), Some(mtime_ns as u64));
        assert_eq!(manifest.get("container"), Some(&JsonValue::Str("nsp".to_string())));
        assert_eq!(manifest.get("update"), Some(&JsonValue::Bool(false)));
        assert_eq!(manifest.get("section_index").and_then(|v| v.as_u64()), Some(0));
        assert_eq!(
            manifest.get("integrity"),
            Some(&JsonValue::Str(
                "FS header, ExeFS hash table, and every ExeFS data block verified; RSA signatures not checked"
                    .to_string()
            ))
        );

        let program = manifest.get("program").unwrap();
        assert_eq!(program.get("plain"), Some(&JsonValue::Bool(true)));
        assert_eq!(program.get("name"), Some(&JsonValue::Str(NCA_NAME.to_string())));
        assert_eq!(program.get("content_type").and_then(|v| v.as_u64()), Some(0));
        assert_eq!(program.get("title_id"), Some(&JsonValue::Str(GAME_TITLE_ID.to_string())));
        let inventory = manifest.get("nca_inventory").unwrap();
        let JsonValue::Array(records) = inventory else {
            panic!("nca_inventory must be an array: {inventory:?}");
        };
        assert_eq!(records.len(), 1);
        let JsonValue::Object(record_pairs) = &records[0] else {
            panic!("inventory record must be an object: {:?}", records[0]);
        };
        let record_keys: Vec<&str> = record_pairs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(record_keys, vec!["name", "nca_offset", "size", "content_type", "plain", "title_id"]);

        let files = manifest.get("files").unwrap();
        let JsonValue::Array(entries) = files else {
            panic!("files must be an array: {files:?}");
        };
        assert_eq!(entries.len(), 2);
        for (entry, (name, data)) in entries.iter().zip(exefs.iter()) {
            let JsonValue::Object(file_pairs) = entry else {
                panic!("file entry must be an object: {entry:?}");
            };
            let file_keys: Vec<&str> = file_pairs.iter().map(|(k, _)| k.as_str()).collect();
            assert_eq!(file_keys, vec!["name", "size", "sha256"]);
            assert_eq!(entry.get("name"), Some(&JsonValue::Str(name.to_string())));
            assert_eq!(entry.get("size").and_then(|v| v.as_u64()), Some(data.len() as u64));
            assert_eq!(entry.get("sha256"), Some(&JsonValue::Str(sha256_hex_of_bytes(data))));
        }

        // The manifest on disk is indent-2 JSON + newline and parses back
        // to the same values.
        let text = std::fs::read_to_string(dir.join("a/extraction-manifest.json")).unwrap();
        assert_eq!(text, json_dumps_indent2(&manifest) + "\n");
        let parsed = json_parse(&text).unwrap();
        assert_eq!(parsed.get("container"), Some(&JsonValue::Str("nsp".to_string())));
        assert_eq!(parsed.get("program").and_then(|p| p.get("plain")), Some(&JsonValue::Bool(true)));
        assert_eq!(parsed.get("files").and_then(|f| f.get("0")).map(|_| ()), None, "JSON arrays have no string keys");
    }

    #[test]
    fn tampered_fs_header_refused() {
        let dir = temp_dir("exefs-tamper-fs");
        let exefs: [(&str, &[u8]); 2] = [("main.npdm", b"npdm-bytes"), ("main", b"main-code")];
        let nca = plain_nca_with(&exefs, PlainNcaOpts { tamper_fs_header: true, ..PlainNcaOpts::default() });
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &nca)]);
        let out = dir.join("b/exefs");
        let err = extract_exefs(&game, None, &out, false).unwrap_err();
        assert!(err.to_string().contains("FS header hash"), "{err}");
        assert_eq!(err.to_string(), "FS header hash mismatch");
        assert!(!out.exists(), "refusal must leave no output tree");
    }

    #[test]
    fn encrypted_no_keys_refused() {
        let dir = temp_dir("exefs-encrypted");
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &vec![0u8; 0xC00 + 0x200])]);
        let out = dir.join("c/exefs");
        let err = extract_exefs(&game, None, &out, false).unwrap_err();
        assert!(err.to_string().contains("prod.keys is needed"), "{err}");
        assert_eq!(
            err.to_string(),
            "This package is encrypted: prod.keys is needed (a decrypted .dnsp / .dxci needs none)"
        );
        assert!(!out.exists(), "refusal must leave no output tree");
    }

    #[test]
    fn hash_table_mismatch_refused() {
        let dir = temp_dir("exefs-hash-table");
        let exefs: [(&str, &[u8]); 2] = [("main.npdm", b"npdm-bytes"), ("main", b"main-code")];
        let nca = plain_nca_with(&exefs, PlainNcaOpts { corrupt_hash_table: true, ..PlainNcaOpts::default() });
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &nca)]);
        let out = dir.join("a/exefs");
        let err = extract_exefs(&game, None, &out, false).unwrap_err();
        assert_eq!(err.to_string(), "ExeFS hash-table mismatch");
        assert!(!out.exists(), "refusal must leave no output tree");
    }

    #[test]
    fn block_hash_mismatch_refused() {
        let dir = temp_dir("exefs-block-hash");
        // A >512-byte ExeFS spans two hash blocks; corrupting pfs offset 600
        // lands in block 1, and the refusal names that index.
        let big_main = vec![b'M'; 600];
        let exefs: [(&str, &[u8]); 2] = [("main.npdm", b"npdm-bytes"), ("main", &big_main)];
        let nca = plain_nca_with(&exefs, PlainNcaOpts { corrupt_pfs_at: Some(600), ..PlainNcaOpts::default() });
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &nca)]);
        let out = dir.join("a/exefs");
        let err = extract_exefs(&game, None, &out, false).unwrap_err();
        assert_eq!(err.to_string(), "ExeFS block hash mismatch: 1");
        assert!(!out.exists(), "refusal must leave no output tree");
    }

    #[test]
    fn second_extract_refused() {
        let dir = temp_dir("exefs-second");
        let exefs: [(&str, &[u8]); 2] = [("main.npdm", b"npdm-bytes"), ("main", b"main-code")];
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &plain_nca(&exefs))]);
        let out = dir.join("a/exefs");
        extract_exefs(&game, None, &out, false).unwrap();
        let err = extract_exefs(&game, None, &out, false).unwrap_err();
        assert_eq!(err.to_string(), "ExeFS already extracted");
        // The first extraction is untouched by the refused rerun.
        assert_eq!(std::fs::read(out.join("main")).unwrap(), b"main-code");
    }

    #[test]
    fn no_exefs_section_refused() {
        let dir = temp_dir("exefs-no-section");
        let exefs: [(&str, &[u8]); 2] = [("main.npdm", b"npdm-bytes"), ("main", b"main-code")];
        // A section with a valid FS hash but a non-ExeFS type is skipped, so
        // no ExeFS section remains.
        let nca = plain_nca_with(&exefs, PlainNcaOpts { fs_type: Some([0, 3]), ..PlainNcaOpts::default() });
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &nca)]);
        let out = dir.join("a/exefs");
        let err = extract_exefs(&game, None, &out, false).unwrap_err();
        assert_eq!(err.to_string(), "No ExeFS section found");
        assert!(!out.exists(), "refusal must leave no output tree");
    }

    #[test]
    fn not_exefs_pfs0_refused() {
        let dir = temp_dir("exefs-not-exefs");
        // Hashes and layout are valid, but the inner PFS0 has no main.npdm.
        let files: [(&str, &[u8]); 2] = [("main", b"main-code"), ("sdk", b"sdk-code")];
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &plain_nca(&files))]);
        let out = dir.join("a/exefs");
        let err = extract_exefs(&game, None, &out, false).unwrap_err();
        assert_eq!(err.to_string(), "PFS0 is not ExeFS");
        assert!(!out.exists(), "refusal must leave no output tree");
    }

    #[test]
    fn update_program_selection() {
        let dir = temp_dir("exefs-update");
        let exefs: [(&str, &[u8]); 2] = [("main.npdm", b"npdm-bytes"), ("main", b"main-code")];
        // Base file (Program NCA only, no update-title Meta NCA): as an
        // update it is refused; as a base it extracts.
        let game = write_dnsp(&dir, "base.dnsp", &[(NCA_NAME, &plain_nca(&exefs))]);
        let err = extract_exefs(&game, None, &dir.join("base-as-update/exefs"), true).unwrap_err();
        assert_eq!(err.to_string(), "The file is not the Skyward Sword HD update");
        assert!(!dir.join("base-as-update/exefs").exists());
        extract_exefs(&game, None, &dir.join("base/exefs"), false).unwrap();

        // With a Meta NCA carrying the update title id, the same Program
        // NCA is accepted as the update's ExeFS.
        let update_id = u64::from_str_radix(UPDATE_TITLE_ID, 16).unwrap();
        let meta = plain_meta_nca(update_id, 1);
        let update_game = write_dnsp(&dir, "update.dnsp", &[(NCA_NAME, &plain_nca(&exefs)), ("meta.cnmt.nca", &meta)]);
        let manifest = extract_exefs(&update_game, None, &dir.join("upd/exefs"), true).unwrap();
        assert_eq!(manifest.get("update"), Some(&JsonValue::Bool(true)));
        let JsonValue::Array(records) = manifest.get("nca_inventory").unwrap() else {
            panic!("nca_inventory must be an array");
        };
        assert_eq!(records.len(), 2);
        assert_eq!(records[1].get("content_type").and_then(|v| v.as_u64()), Some(1));
        assert_eq!(records[1].get("title_id"), Some(&JsonValue::Str(UPDATE_TITLE_ID.to_string())));
        assert_eq!(std::fs::read(dir.join("upd/exefs/main")).unwrap(), b"main-code");
    }

    // --- RomFS/IVFC synthetic fixtures (Task 5): the first IVFC fixture in
    // the repo, built by inverting `tools/extract.py:305-383,465-508`.
    // Synthetic bytes only; Python cross-parse of the same bytes is Task 8.

    // `romfs_image(files)`: header `<10Q` (80 bytes), dir table `<6I`+name
    // (root at 0, empty name), file table `<IIQQII`+name, then file data
    // (16-byte aligned). Layout mirrors `builder/crates/repotests/tests/shader_fixtures.rs:73-86`,
    // generalised to nested paths: h1/h3 = dirs offset, h5/h7 = entries
    // offset, h9 = data base; h2/h6 = 0.
    fn romfs_image(files: &[(&str, &[u8])]) -> Vec<u8> {
        fn align4(n: usize) -> usize {
            (n + 3) & !3
        }
        fn align16(n: usize) -> usize {
            (n + 15) & !15
        }
        // dirs: (name, parent, child dir indices, file indices)
        type Dir = (String, Option<usize>, Vec<usize>, Vec<usize>);
        let mut dirs: Vec<Dir> = vec![(String::new(), None, Vec::new(), Vec::new())];
        // files: (name, data, parent dir)
        let mut file_recs: Vec<(String, Vec<u8>, usize)> = Vec::new();
        for (path, data) in files {
            let parts: Vec<&str> = path.split('/').collect();
            let mut parent = 0usize;
            for part in &parts[..parts.len() - 1] {
                if let Some(&idx) = dirs[parent].2.iter().find(|&&idx| dirs[idx].0 == *part) {
                    parent = idx;
                } else {
                    let idx = dirs.len();
                    dirs.push((part.to_string(), Some(parent), Vec::new(), Vec::new()));
                    dirs[parent].2.push(idx);
                    parent = idx;
                }
            }
            let file_idx = file_recs.len();
            file_recs.push((parts[parts.len() - 1].to_string(), data.to_vec(), parent));
            dirs[parent].3.push(file_idx);
        }
        let mut dir_offsets = Vec::with_capacity(dirs.len());
        let mut off = 0u64;
        for dir in &dirs {
            dir_offsets.push(off);
            off += (24 + align4(dir.0.len())) as u64;
        }
        let dirs_len = off;
        let mut data_rel = Vec::with_capacity(file_recs.len());
        let mut cur = 0usize;
        for (_, data, _) in &file_recs {
            cur = align16(cur);
            data_rel.push(cur);
            cur += data.len();
        }
        let mut entry_offsets = Vec::with_capacity(file_recs.len());
        let mut eoff = 0u64;
        for file in &file_recs {
            entry_offsets.push(eoff);
            eoff += (32 + align4(file.0.len())) as u64;
        }
        let entries_len = eoff;
        const NONE: u32 = 0xFFFF_FFFF;
        let mut dirs_bytes: Vec<u8> = Vec::new();
        for (i, dir) in dirs.iter().enumerate() {
            let parent_off = dir.1.map_or(0, |p| dir_offsets[p]) as u32;
            let sibling_off = match dir.1 {
                None => NONE,
                Some(p) => {
                    let siblings = &dirs[p].2;
                    let pos = siblings.iter().position(|&c| c == i).unwrap();
                    siblings.get(pos + 1).map_or(NONE, |&n| dir_offsets[n] as u32)
                }
            };
            let child_off = dir.2.first().map_or(NONE, |&c| dir_offsets[c] as u32);
            let file_off = dir.3.first().map_or(NONE, |&f| entry_offsets[f] as u32);
            for field in [parent_off, sibling_off, child_off, file_off, NONE, dir.0.len() as u32] {
                dirs_bytes.extend_from_slice(&field.to_le_bytes());
            }
            dirs_bytes.extend_from_slice(dir.0.as_bytes());
            dirs_bytes.resize(dirs_bytes.len() + (align4(dir.0.len()) - dir.0.len()), 0);
        }
        let mut entries_bytes: Vec<u8> = Vec::new();
        for (i, file) in file_recs.iter().enumerate() {
            let parent_files = &dirs[file.2].3;
            let pos = parent_files.iter().position(|&f| f == i).unwrap();
            let next_off = parent_files.get(pos + 1).map_or(NONE, |&n| entry_offsets[n] as u32);
            entries_bytes.extend_from_slice(&(dir_offsets[file.2] as u32).to_le_bytes());
            entries_bytes.extend_from_slice(&next_off.to_le_bytes());
            entries_bytes.extend_from_slice(&(data_rel[i] as u64).to_le_bytes());
            entries_bytes.extend_from_slice(&(file.1.len() as u64).to_le_bytes());
            entries_bytes.extend_from_slice(&NONE.to_le_bytes());
            entries_bytes.extend_from_slice(&(file.0.len() as u32).to_le_bytes());
            entries_bytes.extend_from_slice(file.0.as_bytes());
            entries_bytes.resize(entries_bytes.len() + (align4(file.0.len()) - file.0.len()), 0);
        }
        let dirs_off = 0x50u64;
        let entries_off = dirs_off + dirs_len;
        let data_off = align16((entries_off + entries_len) as usize) as u64;
        let mut image: Vec<u8> = Vec::new();
        for field in [0x50u64, dirs_off, 0, dirs_off, dirs_len, entries_off, 0, entries_off, entries_len, data_off] {
            image.extend_from_slice(&field.to_le_bytes());
        }
        image.extend_from_slice(&dirs_bytes);
        image.extend_from_slice(&entries_bytes);
        image.resize(data_off as usize, 0);
        for (_, data, _) in &file_recs {
            image.resize(align16(image.len() - data_off as usize) + data_off as usize, 0);
            image.extend_from_slice(data);
        }
        image
    }

    struct IvfcSection {
        fs: Vec<u8>,
        body: Vec<u8>,
        levels: Vec<(u64, u64, u32)>, // (offset, size, power)
    }

    // `ivfc_section(image)`: FS header + six level payloads laid out
    // sequentially, inverting the reader at `tools/extract.py:328-373`:
    // level 5 = the RomFS image; level k = concat of
    // sha256(block_j(level k+1) zero-padded to blocksize); blocksize
    // 1<<power with power 12 for every level; level 0 fits one block and
    // its single hash lives at fs[0xc8:0xe8]; fs[2:5]==[0,3,3],
    // fs[8:12]==IVFC, <III at 12 == (0x20000, 32, 7), six <QQII rows.
    fn ivfc_section(image: &[u8]) -> IvfcSection {
        const POWER: u32 = 12;
        let block = 1usize << POWER;
        let mut payloads: Vec<Vec<u8>> = vec![Vec::new(); 6];
        payloads[5] = image.to_vec();
        for level in (0..5).rev() {
            let mut out: Vec<u8> = Vec::new();
            for chunk in payloads[level + 1].chunks(block) {
                let mut padded = chunk.to_vec();
                padded.resize(block, 0);
                out.extend_from_slice(&sha256_digest(&padded));
            }
            payloads[level] = out;
        }
        assert!(payloads[0].len() <= block, "level 0 must fit one block");
        let mut fs = vec![0u8; 0x200];
        fs[2] = 0;
        fs[3] = 3;
        fs[4] = 3;
        fs[8..12].copy_from_slice(b"IVFC");
        fs[12..16].copy_from_slice(&0x20000u32.to_le_bytes());
        fs[16..20].copy_from_slice(&32u32.to_le_bytes());
        fs[20..24].copy_from_slice(&7u32.to_le_bytes());
        let mut body: Vec<u8> = Vec::new();
        let mut levels: Vec<(u64, u64, u32)> = Vec::new();
        for payload in &payloads[..6] {
            levels.push((body.len() as u64, payload.len() as u64, POWER));
            body.extend_from_slice(payload);
        }
        for (j, (offset, size, power)) in levels.iter().enumerate() {
            let at = 0x18 + j * 24;
            fs[at..at + 8].copy_from_slice(&offset.to_le_bytes());
            fs[at + 8..at + 16].copy_from_slice(&size.to_le_bytes());
            fs[at + 16..at + 20].copy_from_slice(&power.to_le_bytes());
            fs[at + 20..at + 24].copy_from_slice(&0u32.to_le_bytes());
        }
        let mut padded0 = payloads[0].clone();
        padded0.resize(block, 0);
        fs[0xC8..0xE8].copy_from_slice(&sha256_digest(&padded0));
        IvfcSection { fs, body, levels }
    }

    #[derive(Clone, Copy, Default)]
    struct RomfsNcaOpts {
        corrupt_level5: bool,
        bad_layout: bool,
    }

    fn plain_nca_romfs_with(image: &[u8], opts: RomfsNcaOpts) -> Vec<u8> {
        let mut section = ivfc_section(image);
        if opts.bad_layout {
            // Before the FS hash is stored in the header, so the layout
            // check (not the FS-hash check) is what refuses it.
            section.fs[16..20].copy_from_slice(&31u32.to_le_bytes());
        }
        let mut body = section.body.clone();
        if opts.corrupt_level5 {
            body[section.levels[5].0 as usize] ^= 1;
        }
        body.resize(body.len().div_ceil(512) * 512, 0);
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x200..0x204].copy_from_slice(b"NCA3");
        hdr[0x208..0x210].copy_from_slice(&((0xC00 + body.len()) as u64).to_le_bytes());
        hdr[0x205] = 0; // Program content
        let game_id = u64::from_str_radix(GAME_TITLE_ID, 16).unwrap();
        hdr[0x210..0x218].copy_from_slice(&game_id.to_le_bytes());
        hdr[0x240..0x244].copy_from_slice(&((0xC00 / 512) as u32).to_le_bytes());
        hdr[0x244..0x248].copy_from_slice(&(((0xC00 + body.len()) / 512) as u32).to_le_bytes());
        hdr[0x400..0x600].copy_from_slice(&section.fs);
        hdr[0x280..0x2A0].copy_from_slice(&sha256_digest(&section.fs));
        let mut out = hdr;
        out.extend_from_slice(&body);
        out
    }

    fn romfs_game(dir: &Path, file_name: &str, image: &[u8], opts: RomfsNcaOpts) -> PathBuf {
        let nca = plain_nca_romfs_with(image, opts);
        write_dnsp(dir, file_name, &[(NCA_NAME, &nca)])
    }

    fn romfs_manifest_for(game: &Path) -> JsonValue {
        let mut file = std::fs::File::open(game).unwrap();
        let (_kind, entries) = container_entries(&mut file).unwrap();
        let records = nca_inventory(&mut file, &entries, &HashMap::new()).unwrap();
        let (record, _hdr) = program_nca(&records, false).unwrap();
        JsonValue::Object(vec![("program".to_string(), nca_record_json(&record))])
    }

    fn romfs_fixture() -> (Vec<u8>, Vec<Vec<u8>>) {
        let a_data: Vec<u8> = (0..5000u32).map(|i| (i % 256) as u8).collect();
        let b_data: Vec<u8> = b"second file\n".to_vec();
        let image = romfs_image(&[
            ("sub/a.txt", a_data.as_slice()),
            ("sub/b.bin", b_data.as_slice()),
            ("empty.txt", b"".as_slice()),
        ]);
        (image, vec![a_data, b_data])
    }

    #[test]
    fn synthetic_romfs_roundtrip() {
        let dir = temp_dir("romfs-roundtrip");
        let (image, _datas) = romfs_fixture();
        // Layout (see romfs_image): dirs 52 bytes at 0x50, entries 124 at
        // 132, data at align16(256)=256; a.txt (5000) at rel 0, b.bin at
        // rel align16(5000)=5008, empty.txt at rel align16(5020)=5024.
        assert_eq!(image.len(), 256 + 5024);
        let game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts::default());
        let manifest = romfs_manifest_for(&game);
        let out = dir.join("v0/romfs");
        let report = extract_romfs(&game, None, &manifest, &out, None).unwrap();

        assert_eq!(std::fs::read(out.join("romfs.bin")).unwrap(), image);
        let JsonValue::Object(pairs) = &report else {
            panic!("report must be an object: {report:?}");
        };
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(
            keys,
            vec![
                "status",
                "source_size",
                "program",
                "section",
                "ivfc_blocks",
                "romfs_size",
                "romfs_sha256",
                "files",
                "integrity",
            ]
        );
        assert_eq!(report.get("status"), Some(&JsonValue::Str("pass".to_string())));
        assert_eq!(report.get("source_size").and_then(|v| v.as_u64()), Some(std::fs::metadata(&game).unwrap().len()));
        assert_eq!(report.get("program"), Some(&JsonValue::Str(NCA_NAME.to_string())));
        assert_eq!(report.get("section").and_then(|v| v.as_u64()), Some(0));
        // 5000+ bytes of data make the image span 2 level-5 blocks; each
        // upper level is one block here.
        assert_eq!(
            report.get("ivfc_blocks"),
            Some(&JsonValue::Array(vec![
                JsonValue::UInt(1),
                JsonValue::UInt(1),
                JsonValue::UInt(1),
                JsonValue::UInt(1),
                JsonValue::UInt(1),
                JsonValue::UInt(2),
            ]))
        );
        assert_eq!(report.get("romfs_size").and_then(|v| v.as_u64()), Some(image.len() as u64));
        assert_eq!(report.get("romfs_sha256"), Some(&JsonValue::Str(sha256_hex_of_bytes(&image))));
        assert_eq!(
            report.get("integrity"),
            Some(&JsonValue::Str("FS header and all six IVFC levels verified; RSA signature not checked".to_string()))
        );
        let expected_files: [(&str, u64, u64); 3] =
            [("empty.txt", 256 + 5024, 0), ("sub/a.txt", 256, 5000), ("sub/b.bin", 256 + 5008, 12)];
        let JsonValue::Array(entries) = report.get("files").unwrap() else {
            panic!("files must be an array");
        };
        assert_eq!(entries.len(), 3);
        for (entry, (path, offset, size)) in entries.iter().zip(expected_files.iter()) {
            let JsonValue::Object(file_pairs) = entry else {
                panic!("file entry must be an object: {entry:?}");
            };
            let file_keys: Vec<&str> = file_pairs.iter().map(|(k, _)| k.as_str()).collect();
            assert_eq!(file_keys, vec!["path", "offset", "size"]);
            assert_eq!(entry.get("path"), Some(&JsonValue::Str(path.to_string())));
            assert_eq!(entry.get("offset").and_then(|v| v.as_u64()), Some(*offset));
            assert_eq!(entry.get("size").and_then(|v| v.as_u64()), Some(*size));
        }

        let text = std::fs::read_to_string(out.join("index.json")).unwrap();
        assert_eq!(text, json_dumps_indent2(&report) + "\n");
    }

    #[test]
    fn ivfc_block_hash_refused() {
        let dir = temp_dir("romfs-block-hash");
        let (image, _datas) = romfs_fixture();
        let game =
            romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts { corrupt_level5: true, ..RomfsNcaOpts::default() });
        let manifest = romfs_manifest_for(&game);
        let out = dir.join("v0/romfs");
        let err = extract_romfs(&game, None, &manifest, &out, None).unwrap_err();
        assert_eq!(err.to_string(), "IVFC level 5 block 0 failed");
        assert!(!out.join("index.json").exists());
        // The 8 MiB chunk's blocks verify before the chunk is written
        // (Python order), so the partial image is still empty.
        assert_eq!(std::fs::read(out.join("romfs.bin")).unwrap(), b"");
    }

    #[test]
    fn bad_ivfc_layout_refused() {
        let dir = temp_dir("romfs-bad-layout");
        let (image, _datas) = romfs_fixture();
        let game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts { bad_layout: true, ..RomfsNcaOpts::default() });
        let manifest = romfs_manifest_for(&game);
        let out = dir.join("v0/romfs");
        let err = extract_romfs(&game, None, &manifest, &out, None).unwrap_err();
        assert_eq!(err.to_string(), "Unsupported IVFC layout");
        assert!(!out.exists(), "refusal before output creation leaves no tree");
    }

    #[test]
    fn existing_output_refused() {
        let dir = temp_dir("romfs-existing");
        let (image, _datas) = romfs_fixture();
        let game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts::default());
        let manifest = romfs_manifest_for(&game);
        let out = dir.join("v0/romfs");
        extract_romfs(&game, None, &manifest, &out, None).unwrap();
        let err = extract_romfs(&game, None, &manifest, &out, None).unwrap_err();
        assert_eq!(err.to_string(), "RomFS output already exists");
        assert_eq!(std::fs::read(out.join("romfs.bin")).unwrap(), image);
    }

    #[test]
    fn romfs_step_reuses_finished() {
        let dir = temp_dir("romfs-step-reuse");
        let (image, _datas) = romfs_fixture();
        let game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts::default());
        let manifest = romfs_manifest_for(&game);

        let out = dir.join("v0");
        let first = romfs_step(&game, None, &manifest, &out, false, None).unwrap();
        let image_path = out.join("romfs/romfs.bin");
        assert_eq!(std::fs::read(&image_path).unwrap(), image);
        let mtime = std::fs::metadata(&image_path).unwrap().modified().unwrap();
        let index_text = std::fs::read_to_string(out.join("romfs/index.json")).unwrap();

        let second = romfs_step(&game, None, &manifest, &out, false, None).unwrap();
        assert_eq!(second, json_parse(&index_text).unwrap());
        assert_eq!(json_dumps_compact(&first), json_dumps_compact(&second));
        assert_eq!(
            std::fs::metadata(&image_path).unwrap().modified().unwrap(),
            mtime,
            "reuse must not rewrite the finished image"
        );

        // Flat finished run: romfs.bin + index.json at the root of `out`.
        let flat_out = dir.join("flat");
        extract_romfs(&game, None, &manifest, &flat_out, None).unwrap();
        let flat_image = flat_out.join("romfs.bin");
        let flat_mtime = std::fs::metadata(&flat_image).unwrap().modified().unwrap();
        let flat_second = romfs_step(&game, None, &manifest, &flat_out, true, None).unwrap();
        assert_eq!(json_dumps_compact(&first), json_dumps_compact(&flat_second));
        assert_eq!(std::fs::metadata(&flat_image).unwrap().modified().unwrap(), flat_mtime);
    }

    #[test]
    fn romfs_step_removes_partial_dir() {
        let dir = temp_dir("romfs-step-partial");
        let (image, _datas) = romfs_fixture();
        let game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts::default());
        let manifest = romfs_manifest_for(&game);
        let out = dir.join("v0");
        // A stopped run's leftover: a stale file and a romfs.bin with no
        // index.json (not finished, so the whole dir is removed).
        std::fs::create_dir_all(out.join("romfs")).unwrap();
        std::fs::write(out.join("romfs/stale.txt"), b"stale").unwrap();
        std::fs::write(out.join("romfs/romfs.bin"), b"partial").unwrap();
        let report = romfs_step(&game, None, &manifest, &out, false, None).unwrap();
        assert_eq!(report.get("status"), Some(&JsonValue::Str("pass".to_string())));
        assert!(!out.join("romfs/stale.txt").exists());
        assert_eq!(std::fs::read(out.join("romfs/romfs.bin")).unwrap(), image);
        assert!(out.join("romfs/index.json").is_file());
    }

    #[test]
    fn flatten_moves_and_removes_dir() {
        let dir = temp_dir("romfs-flatten");
        let (image, _datas) = romfs_fixture();
        let game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts::default());
        let manifest = romfs_manifest_for(&game);
        let out = dir.join("v0");
        let report = romfs_step(&game, None, &manifest, &out, false, None).unwrap();
        flatten_romfs(&out).unwrap();
        assert!(!out.join("romfs").exists());
        assert_eq!(std::fs::read(out.join("romfs.bin")).unwrap(), image);
        let flattened = json_parse(&std::fs::read_to_string(out.join("index.json")).unwrap()).unwrap();
        assert_eq!(json_dumps_compact(&report), json_dumps_compact(&flattened));
        // No romfs/ dir left: a second flatten is a no-op.
        flatten_romfs(&out).unwrap();
        assert_eq!(std::fs::read(out.join("romfs.bin")).unwrap(), image);
    }

    #[test]
    fn index_cycle_refused() {
        let dir = temp_dir("romfs-index-cycle");
        let (mut image, _datas) = romfs_fixture();
        // Root dir child pointer (third <6I field at dirs+8) back to 0.
        image[0x50 + 8..0x50 + 12].copy_from_slice(&0u32.to_le_bytes());
        let path = dir.join("cyclic.bin");
        std::fs::write(&path, &image).unwrap();
        let err = index_romfs(&path).unwrap_err();
        assert_eq!(err.to_string(), "Invalid/cyclic directory");
    }

    #[test]
    fn index_unsafe_name_refused() {
        let dir = temp_dir("romfs-index-unsafe");
        let (mut image, _datas) = romfs_fixture();
        // Subdir name ("sub" at dirs+24+24: entry 24, name at +24) gains a '/'.
        image[0x50 + 48] = b'/';
        let path = dir.join("unsafe.bin");
        std::fs::write(&path, &image).unwrap();
        let err = index_romfs(&path).unwrap_err();
        assert_eq!(err.to_string(), "Unsafe path");
    }

    #[test]
    fn index_duplicate_name_refused() {
        let dir = temp_dir("romfs-index-duplicate");
        let (mut image, _datas) = romfs_fixture();
        // First file entry's name (entries at 132, name at +32) a.txt ->
        // b.bin, colliding with the second file's path sub/b.bin.
        image[132 + 32..132 + 32 + 5].copy_from_slice(b"b.bin");
        let path = dir.join("duplicate.bin");
        std::fs::write(&path, &image).unwrap();
        let err = index_romfs(&path).unwrap_err();
        assert_eq!(err.to_string(), "Duplicate/out-of-bounds file");
    }

    // --- BKTR update merge + expected hashes (Task 6): ports of
    // `builder/crates/extractor/tests/` (`test_merge`, `test_bad_tables`,
    // `test_identify`) plus `exefs_ok`/`check_expected` cases. Synthetic
    // bytes only; the one "real" input is the shipped `tools/data` tables.

    const BKTR_BUCKET: usize = 0x4000;

    struct BktrFixture {
        fs: Vec<u8>,
        tables: Vec<u8>,
    }

    // `section(entries, subsections, virtual_size)` from
    // `builder/crates/extractor/tests/:14-28`: relocation table at 0x1000,
    // subsection table right after it, fs header pointing at both.
    fn bktr_section(entries: &[(u64, u64, u32)], subsections: &[(u64, u32)], virtual_size: u64) -> BktrFixture {
        let mut reloc = Vec::new();
        reloc.extend_from_slice(&0u32.to_le_bytes());
        reloc.extend_from_slice(&1u32.to_le_bytes());
        reloc.extend_from_slice(&virtual_size.to_le_bytes());
        reloc.resize(BKTR_BUCKET, 0);
        reloc.extend_from_slice(&0u32.to_le_bytes());
        reloc.extend_from_slice(&(entries.len() as u32).to_le_bytes());
        reloc.extend_from_slice(&virtual_size.to_le_bytes());
        for &(virtual_offset, physical_offset, patched) in entries {
            reloc.extend_from_slice(&virtual_offset.to_le_bytes());
            reloc.extend_from_slice(&physical_offset.to_le_bytes());
            reloc.extend_from_slice(&patched.to_le_bytes());
        }
        reloc.resize(2 * BKTR_BUCKET, 0);
        let mut sub = Vec::new();
        sub.extend_from_slice(&0u32.to_le_bytes());
        sub.extend_from_slice(&1u32.to_le_bytes());
        sub.extend_from_slice(&0u64.to_le_bytes());
        sub.resize(BKTR_BUCKET, 0);
        sub.extend_from_slice(&0u32.to_le_bytes());
        sub.extend_from_slice(&(subsections.len() as u32).to_le_bytes());
        sub.extend_from_slice(&0u64.to_le_bytes());
        for &(offset, counter) in subsections {
            sub.extend_from_slice(&offset.to_le_bytes());
            sub.extend_from_slice(&0u32.to_le_bytes());
            sub.extend_from_slice(&counter.to_le_bytes());
        }
        sub.resize(2 * BKTR_BUCKET, 0);
        let mut fs = vec![0u8; 0x200];
        fs[0x100..0x108].copy_from_slice(&0x1000u64.to_le_bytes());
        fs[0x108..0x110].copy_from_slice(&(reloc.len() as u64).to_le_bytes());
        fs[0x110..0x114].copy_from_slice(b"BKTR");
        fs[0x120..0x128].copy_from_slice(&(0x1000 + reloc.len() as u64).to_le_bytes());
        fs[0x128..0x130].copy_from_slice(&(sub.len() as u64).to_le_bytes());
        fs[0x130..0x134].copy_from_slice(b"BKTR");
        let mut tables = reloc;
        tables.extend_from_slice(&sub);
        BktrFixture { fs, tables }
    }

    struct FakePatchReader {
        tables: Vec<u8>,
    }

    impl SectionRead for FakePatchReader {
        fn read(&mut self, rel: u64, size: usize, generation: Option<u32>) -> Result<Vec<u8>, ExtractError> {
            match generation {
                None => {
                    // The tables: plain AES-CTR reads at section offset 0x1000.
                    let start = (rel - 0x1000) as usize;
                    Ok(self.tables[start..start + size].to_vec())
                }
                Some(counter) => Ok(vec![counter as u8; size]),
            }
        }
    }

    struct FakeBaseReader;

    impl SectionRead for FakeBaseReader {
        fn read(&mut self, rel: u64, size: usize, _generation: Option<u32>) -> Result<Vec<u8>, ExtractError> {
            Ok(vec![0xB0 + (rel >> 8) as u8; size])
        }
    }

    #[test]
    fn bktr_merge_matrix() {
        // Virtual 0x000-0x100 base, 0x100-0x300 patch (two subsections:
        // counters 7 and 9), 0x300-0x400 base again.
        let entries = [(0, 0, 0), (0x100, 0x2000, 1), (0x300, 0x300, 0)];
        let subsections = [(0, 0), (0x2000, 7), (0x2080, 9)];
        let fixture = bktr_section(&entries, &subsections, 0x400);

        let mut tables_reader = FakePatchReader { tables: fixture.tables.clone() };
        let (parsed_entries, parsed_subs, virtual_size) = bktr_tables(&mut tables_reader, &fixture.fs).unwrap();
        assert_eq!(virtual_size, 0x400);
        assert_eq!(parsed_entries.len(), 3);
        assert_eq!(parsed_entries[1].virtual_offset, 0x100);
        assert_eq!(parsed_entries[1].physical_offset, 0x2000);
        assert_eq!(parsed_entries[1].patched, 1);
        assert_eq!(parsed_subs.len(), 3);
        assert_eq!(parsed_subs[2].offset, 0x2080);
        assert_eq!(parsed_subs[2].reserved, 0);
        assert_eq!(parsed_subs[2].counter, 9);

        let patch = FakePatchReader { tables: fixture.tables.clone() };
        let mut read = bktr_merged_reader(patch, &fixture.fs, FakeBaseReader).unwrap();
        let whole = read.read(0, 0x400, None).unwrap();
        assert_eq!(whole[..0x100].to_vec(), vec![0xB0u8; 0x100], "base range");
        assert_eq!(whole[0x100..0x180].to_vec(), vec![7u8; 0x80], "patch range, first subsection counter");
        assert_eq!(whole[0x180..0x300].to_vec(), vec![9u8; 0x180], "patch range, second subsection counter");
        assert_eq!(whole[0x300..].to_vec(), vec![0xB3u8; 0x100]);
        assert_eq!(
            read.read(0xF0, 0x20, None).unwrap(),
            [vec![0xB0u8; 0x10], vec![7u8; 0x10]].concat(),
            "a read across a base/patch boundary"
        );
        // A zero-size read exactly at the end is in bounds (Python).
        assert_eq!(read.read(0x400, 0, None).unwrap(), Vec::<u8>::new());
        let err = read.read(0x3F0, 0x20, None).unwrap_err();
        assert_eq!(err.to_string(), "BKTR read out of bounds");
    }

    #[test]
    fn bktr_bad_tables_refused() {
        let fixture = bktr_section(&[(0, 0, 0), (0x100, 0x2000, 1)], &[(0, 0)], 0x200);
        let mut broken_fs = fixture.fs.clone();
        broken_fs[0x110..0x114].copy_from_slice(b"XXXX");
        let mut reader = FakePatchReader { tables: fixture.tables.clone() };
        let err = bktr_tables(&mut reader, &broken_fs).unwrap_err();
        assert_eq!(err.to_string(), "Unsupported update RomFS (no BKTR tables)");

        // The first entry must start at 0.
        let fixture = bktr_section(&[(0x10, 0, 0)], &[(0, 0)], 0x200);
        let mut reader = FakePatchReader { tables: fixture.tables.clone() };
        let err = bktr_tables(&mut reader, &fixture.fs).unwrap_err();
        assert_eq!(err.to_string(), "Invalid BKTR relocation table");

        // `patched` must be 0 or 1.
        let fixture = bktr_section(&[(0, 0, 2)], &[(0, 0)], 0x200);
        let mut reader = FakePatchReader { tables: fixture.tables.clone() };
        let err = bktr_tables(&mut reader, &fixture.fs).unwrap_err();
        assert_eq!(err.to_string(), "Invalid BKTR relocation table");

        // The first subsection must start at 0.
        let fixture = bktr_section(&[(0, 0, 0)], &[(0x10, 0)], 0x200);
        let mut reader = FakePatchReader { tables: fixture.tables.clone() };
        let err = bktr_tables(&mut reader, &fixture.fs).unwrap_err();
        assert_eq!(err.to_string(), "Invalid BKTR subsection table");

        // A relocation bucket holds at most 818 entries.
        let many: Vec<(u64, u64, u32)> = (0..819u64).map(|i| (i * 0x10, 0, 0)).collect();
        let fixture = bktr_section(&many, &[(0, 0)], 0x4000);
        let mut reader = FakePatchReader { tables: fixture.tables.clone() };
        let err = bktr_tables(&mut reader, &fixture.fs).unwrap_err();
        assert_eq!(err.to_string(), "Invalid BKTR relocation bucket");
    }

    #[test]
    fn base_romfs_reader_reads_base_section() {
        let dir = temp_dir("base-romfs-reader");
        let (image, _datas) = romfs_fixture();
        let game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts::default());
        let section = ivfc_section(&image);
        let mut file = std::fs::File::open(&game).unwrap();
        let mut reader = base_romfs_reader(&mut file, &HashMap::new()).unwrap();
        assert_eq!(reader.read(section.levels[5].0, image.len(), None).unwrap(), image);
        // The NCA section is the IVFC body padded to a 512 multiple
        // (see `plain_nca_romfs_with`); past that is out of bounds.
        let secsize = (section.body.len().div_ceil(512) * 512) as u64;
        let err = reader.read(secsize, 1, None).unwrap_err();
        assert_eq!(err.to_string(), "Base section bounds");
    }

    #[test]
    fn extract_romfs_bktr_path_reads_through_merged_reader() {
        // Integration for the Task-5 insertion point, now real: an update
        // (plain) Program NCA whose [0,3,4] section carries BKTR tables
        // mapping virtual [0, 0x400) onto the base section. The first
        // IVFC level is read through the merged reader (a base range),
        // so it verifies against the base bytes and fails on the
        // deliberately wrong parent hash in the update's FS header —
        // proving `extract_romfs(base: Some(_))` no longer refuses with
        // the interim Task-6 message and does not read the patch plain.
        let dir = temp_dir("bktr-extract-romfs");
        let (image, _datas) = romfs_fixture();
        let base_game = romfs_game(&dir, "base.dnsp", &image, RomfsNcaOpts::default());

        let fixture = bktr_section(&[(0, 0, 0)], &[(0, 0)], 0x400);
        let mut fs = ivfc_section(&image).fs;
        fs[4] = 4; // BKTR update RomFS type
        fs[0x100..0x134].copy_from_slice(&fixture.fs[0x100..0x134]);
        fs[0xC8..0xE8].copy_from_slice(&[0xAAu8; 32]); // wrong level-0 parent hash

        let mut body = vec![0u8; 0x1000]; // tables at section offset 0x1000
        body.extend_from_slice(&fixture.tables);
        body.resize(body.len().div_ceil(512) * 512, 0);
        let mut hdr = vec![0u8; 0xC00];
        hdr[0x200..0x204].copy_from_slice(b"NCA3");
        hdr[0x208..0x210].copy_from_slice(&((0xC00 + body.len()) as u64).to_le_bytes());
        hdr[0x205] = 0; // Program content
        let game_id = u64::from_str_radix(GAME_TITLE_ID, 16).unwrap();
        hdr[0x210..0x218].copy_from_slice(&game_id.to_le_bytes());
        hdr[0x240..0x244].copy_from_slice(&((0xC00 / 512) as u32).to_le_bytes());
        hdr[0x244..0x248].copy_from_slice(&(((0xC00 + body.len()) / 512) as u32).to_le_bytes());
        hdr[0x400..0x600].copy_from_slice(&fs);
        hdr[0x280..0x2A0].copy_from_slice(&sha256_digest(&fs));
        let mut nca = hdr;
        nca.extend_from_slice(&body);
        let meta = plain_meta_nca(
            u64::from_str_radix(UPDATE_TITLE_ID, 16).unwrap(),
            1, // Meta content type: marks the package as the update
        );
        let update_game = write_dnsp(&dir, "update.dnsp", &[(NCA_NAME, &nca), ("meta.nca", &meta)]);
        let manifest = romfs_manifest_for(&update_game);
        let out = dir.join("v101/romfs");
        let err = extract_romfs(&update_game, None, &manifest, &out, Some(&base_game)).unwrap_err();
        assert_eq!(err.to_string(), "IVFC level 0 block 0 failed");
        // Output was created (merged reader built before it, as Python),
        // the image is still empty (chunk verified before write), no index.
        assert_eq!(std::fs::read(out.join("romfs.bin")).unwrap(), Vec::<u8>::new());
        assert!(!out.join("index.json").exists());
    }

    #[test]
    fn identify_update_real_versions_and_unknown_refused() {
        let data_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../tools/data");
        assert!(data_dir.is_dir(), "{data_dir:?}");
        let versions = load_expected(&DataDir(data_dir)).unwrap();
        assert_eq!(versions.0["1.0.1"].version, 65536);
        assert_eq!(versions.0["1.0.1"].display_version, "1.0.1");

        let dir = temp_dir("identify-unknown");
        let exefs = dir.join("exefs");
        std::fs::create_dir_all(&exefs).unwrap();
        std::fs::write(exefs.join("main"), b"not the game code of any supported update").unwrap();
        let err = identify_update(&exefs, &versions).unwrap_err().to_string();
        assert!(err.contains("not a version SkywardRecomp supports"), "{err}");
        assert!(err.contains("1.0.1"), "{err}");
        assert!(err.contains("1.0.0"), "{err}");
        // The supported list holds only version != 0 entries (Python's
        // `e.get('version')` truthiness): 1.0.1, not 1.0.0.
        assert!(err.contains("supported updates: 1.0.1)"), "{err}");

        // Positive path with injected versions: a version-0 entry with a
        // matching `main` hash is skipped, exactly as Python skips it.
        let main_sha = sha256_hex_of_bytes(b"fake main code");
        let mut injected = ExpectedVersions(BTreeMap::new());
        injected.0.insert(
            "1.0.0".to_string(),
            ExpectedVersion {
                display_version: "1.0.0".to_string(),
                version: 0,
                exefs_sha256: BTreeMap::from([("main".to_string(), main_sha.clone())]),
                romfs_size: 1,
                romfs_sha256: "x".to_string(),
            },
        );
        injected.0.insert(
            "9.9.9".to_string(),
            ExpectedVersion {
                display_version: "9.9.9".to_string(),
                version: 42,
                exefs_sha256: BTreeMap::from([("main".to_string(), main_sha)]),
                romfs_size: 2,
                romfs_sha256: "y".to_string(),
            },
        );
        std::fs::write(exefs.join("main"), b"fake main code").unwrap();
        let found = identify_update(&exefs, &injected).unwrap();
        assert_eq!(found.display_version, "9.9.9");
    }

    fn manifest_file_json(name: &str, data: &[u8]) -> JsonValue {
        JsonValue::Object(vec![
            ("name".to_string(), JsonValue::Str(name.to_string())),
            ("size".to_string(), JsonValue::UInt(data.len() as u64)),
            ("sha256".to_string(), JsonValue::Str(sha256_hex_of_bytes(data))),
        ])
    }

    fn check_manifest(main: &[u8], sdk: &[u8], rtld: &[u8]) -> JsonValue {
        JsonValue::Object(vec![
            (
                "program".to_string(),
                JsonValue::Object(vec![("name".to_string(), JsonValue::Str(NCA_NAME.to_string()))]),
            ),
            (
                "files".to_string(),
                JsonValue::Array(vec![
                    manifest_file_json("main", main),
                    manifest_file_json("sdk", sdk),
                    manifest_file_json("rtld", rtld),
                ]),
            ),
        ])
    }

    #[test]
    fn exefs_ok_missing_npdm() {
        let dir = temp_dir("exefs-ok");
        let exefs = dir.join("exefs");
        std::fs::create_dir_all(&exefs).unwrap();
        std::fs::write(exefs.join("main"), b"main-code").unwrap();
        let expected = ExpectedVersion {
            display_version: "1.0.1".to_string(),
            version: 65536,
            exefs_sha256: BTreeMap::from([
                ("main".to_string(), sha256_hex_of_bytes(b"main-code")),
                ("sdk".to_string(), sha256_hex_of_bytes(b"sdk-code")),
                ("rtld".to_string(), sha256_hex_of_bytes(b"rtld-code")),
                // Not a version file: never compared (VERSION_FILES filter).
                ("subsdk0".to_string(), "bogus".to_string()),
            ]),
            romfs_size: 1,
            romfs_sha256: "x".to_string(),
        };
        assert_eq!(exefs_ok(&exefs, &expected), (false, vec!["missing ExeFS".to_string()]));

        std::fs::write(exefs.join("main.npdm"), b"npdm-bytes").unwrap();
        std::fs::write(exefs.join("sdk"), b"sdk-code").unwrap();
        std::fs::write(exefs.join("rtld"), b"rtld-code").unwrap();
        assert_eq!(exefs_ok(&exefs, &expected), (true, Vec::<String>::new()));

        std::fs::write(exefs.join("sdk"), b"tampered sdk").unwrap();
        assert_eq!(exefs_ok(&exefs, &expected), (false, vec!["sdk".to_string()]));
    }

    #[test]
    fn check_expected_writeback_when_absent() {
        let dir = temp_dir("check-expected-writeback");
        let data = DataDir(dir.clone());
        let manifest = check_manifest(b"main-code", b"sdk-code", b"rtld-code");
        let romfs_sha = sha256_hex_of_bytes(b"romfs image");
        let romfs_report = JsonValue::Object(vec![
            ("romfs_size".to_string(), JsonValue::UInt(12345)),
            ("romfs_sha256".to_string(), JsonValue::Str(romfs_sha.clone())),
        ]);
        check_expected("1.0.0", &manifest, &romfs_report, &data).unwrap();

        let text = std::fs::read_to_string(dir.join("expected-v1.0.0.json")).unwrap();
        let mut expected_text = String::new();
        expected_text.push_str("{\n");
        expected_text.push_str("  \"_comment\": \"Hashes of what the build produces from a genuine Skyward Sword HD 1.0.0 (no game data). tools/extract.py checks every step against them; a mismatch stops the build.\",\n");
        expected_text.push_str("  \"title_id\": \"01002DA013484000\",\n");
        expected_text.push_str("  \"version\": 0,\n");
        expected_text.push_str("  \"display_version\": \"1.0.0\",\n");
        expected_text.push_str(&format!("  \"program_nca\": \"{NCA_NAME}\",\n"));
        expected_text.push_str("  \"exefs_sha256\": {\n");
        expected_text.push_str(&format!("    \"main\": \"{}\",\n", sha256_hex_of_bytes(b"main-code")));
        expected_text.push_str(&format!("    \"sdk\": \"{}\",\n", sha256_hex_of_bytes(b"sdk-code")));
        expected_text.push_str(&format!("    \"rtld\": \"{}\"\n", sha256_hex_of_bytes(b"rtld-code")));
        expected_text.push_str("  },\n");
        expected_text.push_str("  \"romfs\": {\n");
        expected_text.push_str("    \"size\": 12345,\n");
        expected_text.push_str(&format!("    \"sha256\": \"{romfs_sha}\"\n"));
        expected_text.push_str("  }\n");
        expected_text.push_str("}\n");
        assert_eq!(text, expected_text);

        // The stdout line shape (pinned via the helper `check_expected` prints).
        assert_eq!(
            expected_writeback_line("1.0.0", 3, 12345),
            "expected-v1.0.0.json: written from this dump (ExeFS: 3 files, RomFS 12345 bytes)"
        );

        // The written file loads back as the 1.0.0 entry.
        let versions = load_expected(&data).unwrap();
        assert_eq!(versions.0["1.0.0"].romfs_size, 12345);
        assert_eq!(versions.0["1.0.0"].romfs_sha256, romfs_sha);
        assert_eq!(versions.0["1.0.0"].exefs_sha256["sdk"], sha256_hex_of_bytes(b"sdk-code"));
    }

    #[test]
    fn check_expected_mismatch_refused() {
        let romfs_sha = sha256_hex_of_bytes(b"romfs image");
        let make_data = |tag: &str| -> DataDir {
            let dir = temp_dir(tag);
            let expected = JsonValue::Object(vec![
                ("display_version".to_string(), JsonValue::Str("1.0.0".to_string())),
                ("version".to_string(), JsonValue::UInt(0)),
                (
                    "exefs_sha256".to_string(),
                    JsonValue::Object(vec![
                        ("main".to_string(), JsonValue::Str(sha256_hex_of_bytes(b"main-code"))),
                        ("sdk".to_string(), JsonValue::Str(sha256_hex_of_bytes(b"sdk-code"))),
                        ("rtld".to_string(), JsonValue::Str(sha256_hex_of_bytes(b"rtld-code"))),
                        ("subsdk0".to_string(), JsonValue::Str("bogus".to_string())),
                    ]),
                ),
                (
                    "romfs".to_string(),
                    JsonValue::Object(vec![
                        ("size".to_string(), JsonValue::UInt(999)),
                        ("sha256".to_string(), JsonValue::Str(romfs_sha.clone())),
                    ]),
                ),
            ]);
            std::fs::write(dir.join("expected-v1.0.0.json"), json_dumps_indent2(&expected) + "\n").unwrap();
            DataDir(dir)
        };
        let good_report = |sha: &str| {
            JsonValue::Object(vec![
                ("romfs_size".to_string(), JsonValue::UInt(999)),
                ("romfs_sha256".to_string(), JsonValue::Str(sha.to_string())),
            ])
        };

        // A differing code module is named.
        let data = make_data("check-expected-bad-sdk");
        let manifest = check_manifest(b"main-code", b"tampered sdk", b"rtld-code");
        let err = check_expected("1.0.0", &manifest, &good_report(&romfs_sha), &data).unwrap_err().to_string();
        assert_eq!(
            err,
            "Extracted files differ from expected-v1.0.0.json: sdk. \
             Copy the game files again from their source and retry."
        );

        // A differing RomFS digest is named `romfs`.
        let data = make_data("check-expected-bad-romfs");
        let manifest = check_manifest(b"main-code", b"sdk-code", b"rtld-code");
        let err = check_expected("1.0.0", &manifest, &good_report(&sha256_hex_of_bytes(b"other image")), &data)
            .unwrap_err()
            .to_string();
        assert_eq!(
            err,
            "Extracted files differ from expected-v1.0.0.json: romfs. \
             Copy the game files again from their source and retry."
        );

        // Matching hashes pass.
        let data = make_data("check-expected-good");
        check_expected("1.0.0", &manifest, &good_report(&romfs_sha), &data).unwrap();
    }

    // ---- NUP fixture + tests (port of builder/crates/extractor/tests/ + tools/nup_fixture.py) ----

    #[derive(Clone)]
    enum NupFixtureValue {
        Dir(BTreeMap<String, NupFixtureValue>),
        File(Vec<u8>),
    }

    fn nup_fixture_nest(flat: &[(String, Vec<u8>)]) -> BTreeMap<String, NupFixtureValue> {
        let mut root: BTreeMap<String, NupFixtureValue> = BTreeMap::new();
        for (path, data) in flat {
            let parts: Vec<&str> = path.split('/').collect();
            let mut node = &mut root;
            for part in &parts[..parts.len() - 1] {
                node = match node.entry((*part).to_string()).or_insert_with(|| NupFixtureValue::Dir(BTreeMap::new())) {
                    NupFixtureValue::Dir(sub) => sub,
                    NupFixtureValue::File(_) => panic!("NUP fixture: {part} is both file and dir"),
                };
            }
            node.insert(parts[parts.len() - 1].to_string(), NupFixtureValue::File(data.clone()));
        }
        root
    }

    #[derive(Clone)]
    enum NupFixtureEntry {
        Dir(usize),
        File(usize),
    }

    struct NupFixtureTree {
        dirs: Vec<(String, Vec<NupFixtureEntry>)>,
        files: Vec<(String, Vec<u8>)>,
    }

    fn nup_fixture_build_dir(
        tree: &mut NupFixtureTree,
        name: &str,
        entries: &BTreeMap<String, NupFixtureValue>,
    ) -> usize {
        let index = tree.dirs.len();
        tree.dirs.push((name.to_string(), Vec::new()));
        let mut local_entries = Vec::new();
        // BTreeMap iterates in key order, as Python's `sorted(tree, key=encode)`.
        for (key, value) in entries {
            match value {
                NupFixtureValue::Dir(sub) => {
                    let child = nup_fixture_build_dir(tree, key, sub);
                    local_entries.push(NupFixtureEntry::Dir(child));
                }
                NupFixtureValue::File(data) => {
                    tree.files.push((key.clone(), data.clone()));
                    local_entries.push(NupFixtureEntry::File(tree.files.len() - 1));
                }
            }
        }
        tree.dirs[index].1 = local_entries;
        index
    }

    #[derive(Clone)]
    struct NupFixturePackage {
        title: u64,
        kind: u8,
        version: u32,
        standalone: bool,
        exefs: Option<Vec<(String, Vec<u8>)>>,
        romfs: Option<Vec<(String, Vec<u8>)>>,
    }

    struct NupFixturePool {
        bytes: Vec<u8>,
        at: HashMap<Vec<u8>, (u64, u64)>,
    }

    impl NupFixturePool {
        fn intern(&mut self, text: &str) -> (u64, u64) {
            let raw = text.as_bytes().to_vec();
            if let Some(found) = self.at.get(&raw) {
                return *found;
            }
            let entry = (self.bytes.len() as u64, raw.len() as u64);
            self.at.insert(raw.clone(), entry);
            self.bytes.extend_from_slice(&raw);
            entry
        }
    }

    fn nup_fixture_zstd_compress(data: &[u8]) -> Option<Vec<u8>> {
        zstd::stream::encode_all(std::io::Cursor::new(data), 3).ok()
    }

    /// Mirror of `build_nup` in `tools/nup_fixture.py`.
    fn build_nup(packages: &[NupFixturePackage], compress: bool, corrupt_file: Option<&str>) -> Vec<u8> {
        const HEADER: u64 = 0x80;
        let mut pool = NupFixturePool { bytes: Vec::new(), at: HashMap::new() };
        // dirs: (name, [(is_dir, global_index)]); files: (name, size, blob_at, stored_len, sha, codec)
        let mut dirs: Vec<(String, Vec<(bool, usize)>)> = Vec::new();
        let mut files: Vec<(String, u64, u64, u64, [u8; 32], u8)> = Vec::new();
        let mut records: Vec<(NupFixturePackage, u64, Option<u64>, Option<u64>)> = Vec::new();
        let mut blob: Vec<u8> = Vec::new();
        for package in packages {
            let mut top: BTreeMap<String, NupFixtureValue> = BTreeMap::new();
            if let Some(exefs) = &package.exefs {
                top.insert("exefs".to_string(), NupFixtureValue::Dir(nup_fixture_nest(exefs)));
            }
            if let Some(romfs) = &package.romfs {
                top.insert("romfs".to_string(), NupFixtureValue::Dir(nup_fixture_nest(romfs)));
            }
            let mut local = NupFixtureTree { dirs: Vec::new(), files: Vec::new() };
            let root_local = nup_fixture_build_dir(&mut local, "", &top);
            let dir_base = dirs.len();
            let file_base = files.len();
            for (name, entries) in &local.dirs {
                dirs.push((
                    name.clone(),
                    entries
                        .iter()
                        .map(|entry| match entry {
                            NupFixtureEntry::Dir(i) => (true, dir_base + i),
                            NupFixtureEntry::File(i) => (false, file_base + i),
                        })
                        .collect(),
                ));
            }
            for (name, data) in &local.files {
                let mut stored = data.clone();
                let mut codec = 0u8;
                if compress && !data.is_empty() {
                    if let Some(packed) = nup_fixture_zstd_compress(data) {
                        if packed.len() < data.len() {
                            stored = packed;
                            codec = 1;
                        }
                    }
                }
                if corrupt_file == Some(name.as_str()) && !stored.is_empty() {
                    stored[0] ^= 1;
                }
                let mut at = 0u64;
                if !stored.is_empty() {
                    blob.resize(blob.len() + (-(blob.len() as i64)).rem_euclid(16) as usize, 0);
                    at = blob.len() as u64;
                    blob.extend_from_slice(&stored);
                }
                files.push((name.clone(), data.len() as u64, at, stored.len() as u64, sha256_of(data), codec));
            }
            let mut top_dirs: HashMap<String, u64> = HashMap::new();
            for entry in &local.dirs[root_local].1 {
                if let NupFixtureEntry::Dir(i) = entry {
                    top_dirs.insert(local.dirs[*i].0.clone(), (dir_base + i) as u64);
                }
            }
            records.push((
                package.clone(),
                (dir_base + root_local) as u64,
                if package.exefs.is_some() { top_dirs.get("exefs").copied() } else { None },
                if package.romfs.is_some() { top_dirs.get("romfs").copied() } else { None },
            ));
        }
        let dir_count = dirs.len() as u64;
        let mut slots: Vec<u32> = Vec::new();
        let mut dir_bytes: Vec<u8> = Vec::new();
        for (name, entries) in &dirs {
            let (off, length) = pool.intern(name);
            dir_bytes.extend_from_slice(&(off as u32).to_le_bytes());
            dir_bytes.extend_from_slice(&(length as u32).to_le_bytes());
            dir_bytes.extend_from_slice(&(slots.len() as u32).to_le_bytes());
            dir_bytes.extend_from_slice(&(entries.len() as u32).to_le_bytes());
            dir_bytes.extend_from_slice(&0u64.to_le_bytes());
            slots.extend(entries.iter().map(
                |(is_dir, i)| {
                    if *is_dir {
                        *i as u32
                    } else {
                        (dir_count + *i as u64) as u32
                    }
                },
            ));
        }
        let mut pkg_bytes: Vec<u8> = Vec::new();
        for (package, root, exefs, romfs) in &records {
            pkg_bytes.extend_from_slice(&package.title.to_le_bytes());
            for value in [
                *root as u32,
                exefs.unwrap_or(0xFFFF_FFFF) as u32,
                romfs.unwrap_or(0xFFFF_FFFF) as u32,
                package.version,
            ] {
                pkg_bytes.extend_from_slice(&value.to_le_bytes());
            }
            pkg_bytes.push(package.kind);
            pkg_bytes.push(if package.standalone { 1 } else { 0 });
            pkg_bytes.extend_from_slice(&0u16.to_le_bytes());
            pkg_bytes.extend_from_slice(&0u32.to_le_bytes());
            pkg_bytes.extend_from_slice(&0u64.to_le_bytes());
            pkg_bytes.extend_from_slice(&0u32.to_le_bytes());
            pkg_bytes.extend_from_slice(&[0u8; 20]);
        }
        let mut names: Vec<(u64, u64)> = Vec::new();
        for (name, ..) in &files {
            names.push(pool.intern(name));
        }
        let toc_size = 0x30
            + pkg_bytes.len() as u64
            + dir_bytes.len() as u64
            + 0x50 * files.len() as u64
            + 4 * slots.len() as u64
            + pool.bytes.len() as u64;
        let blob_offset = (HEADER + toc_size).div_ceil(16) * 16;
        let mut file_bytes: Vec<u8> = Vec::new();
        for ((_, size, at, stored_len, sha, codec), (off, length)) in files.iter().zip(names.iter()) {
            file_bytes.extend_from_slice(&(*off as u32).to_le_bytes());
            file_bytes.extend_from_slice(&(*length as u32).to_le_bytes());
            file_bytes.extend_from_slice(&size.to_le_bytes());
            file_bytes.extend_from_slice(&(if *stored_len > 0 { blob_offset + at } else { 0 }).to_le_bytes());
            file_bytes.extend_from_slice(&stored_len.to_le_bytes());
            file_bytes.extend_from_slice(sha);
            file_bytes.push(*codec);
            file_bytes.push(0);
            file_bytes.extend_from_slice(&0u16.to_le_bytes());
            file_bytes.extend_from_slice(&[0u8; 12]);
        }
        let pool_off =
            0x30 + pkg_bytes.len() as u64 + dir_bytes.len() as u64 + file_bytes.len() as u64 + 4 * slots.len() as u64;
        let mut toc: Vec<u8> = Vec::new();
        toc.extend_from_slice(b"TOC\x01");
        toc.extend_from_slice(&(packages.len() as u32).to_le_bytes());
        for value in [dir_count, files.len() as u64, pool_off, pool.bytes.len() as u64, 0] {
            toc.extend_from_slice(&value.to_le_bytes());
        }
        toc.extend_from_slice(&pkg_bytes);
        toc.extend_from_slice(&dir_bytes);
        toc.extend_from_slice(&file_bytes);
        for slot in &slots {
            toc.extend_from_slice(&slot.to_le_bytes());
        }
        toc.extend_from_slice(&pool.bytes);
        assert_eq!(toc.len() as u64, toc_size);
        let mut uuid_input: Vec<u8> = Vec::new();
        for package in packages {
            uuid_input.extend_from_slice(&package.title.to_le_bytes());
            uuid_input.extend_from_slice(&package.version.to_le_bytes());
            uuid_input.push(package.kind);
        }
        let uuid = sha256_of(&uuid_input);
        let file_size = blob_offset + blob.len() as u64;
        let mut sb: Vec<u8> = Vec::new();
        sb.extend_from_slice(b"NUP\x01");
        sb.extend_from_slice(&(HEADER as u16).to_le_bytes());
        sb.extend_from_slice(&1u16.to_le_bytes());
        sb.extend_from_slice(&HEADER.to_le_bytes());
        sb.extend_from_slice(&(toc.len() as u64).to_le_bytes());
        sb.extend_from_slice(&sha256_of(&toc));
        sb.extend_from_slice(&blob_offset.to_le_bytes());
        sb.extend_from_slice(&file_size.to_le_bytes());
        sb.extend_from_slice(&(packages.len() as u32).to_le_bytes());
        sb.extend_from_slice(&0u32.to_le_bytes());
        sb.extend_from_slice(&uuid[..16]);
        sb.extend_from_slice(&[0u8; 32]);
        assert_eq!(sb.len() as u64, HEADER);
        let mut out = sb;
        out.extend_from_slice(&toc);
        out.resize(blob_offset as usize, 0);
        out.extend_from_slice(&blob);
        out
    }

    fn nup_exefs_fixture(tag: &str) -> Vec<(String, Vec<u8>)> {
        vec![
            ("main".to_string(), format!("main-{tag}").repeat(50).into_bytes()),
            ("sdk".to_string(), format!("sdk-{tag}").repeat(50).into_bytes()),
            ("rtld".to_string(), format!("rtld-{tag}").repeat(50).into_bytes()),
            ("main.npdm".to_string(), b"npdm".to_vec()),
        ]
    }

    fn nup_romfs_base() -> Vec<(String, Vec<u8>)> {
        vec![
            ("region_common/a.bin".to_string(), vec![b'a'; 5000]),
            ("region_common/sub/b.bin".to_string(), (0..256).map(|b| b as u8).collect::<Vec<u8>>().repeat(20)),
            ("region_common/empty.bin".to_string(), Vec::new()),
            ("top.txt".to_string(), b"hello".to_vec()),
        ]
    }

    fn nup_romfs_upd() -> Vec<(String, Vec<u8>)> {
        vec![
            ("region_common/a.bin".to_string(), vec![b'A'; 6000]),
            ("region_common/new.bin".to_string(), b"new".to_vec()),
        ]
    }

    fn nup_base_package() -> NupFixturePackage {
        NupFixturePackage {
            title: u64::from_str_radix(GAME_TITLE_ID, 16).unwrap(),
            kind: 0,
            version: 0,
            standalone: false,
            exefs: Some(nup_exefs_fixture("1.0.0")),
            romfs: Some(nup_romfs_base()),
        }
    }

    fn nup_update_package() -> NupFixturePackage {
        NupFixturePackage {
            title: u64::from_str_radix(GAME_TITLE_ID, 16).unwrap(),
            kind: 1,
            version: 65536,
            standalone: false,
            exefs: Some(nup_exefs_fixture("1.0.1")),
            romfs: Some(nup_romfs_upd()),
        }
    }

    fn nup_expected_versions() -> ExpectedVersions {
        let make = |display: &str, version: u64, exefs: &[(String, Vec<u8>)]| ExpectedVersion {
            display_version: display.to_string(),
            version,
            exefs_sha256: exefs.iter().map(|(name, data)| (name.clone(), sha256_hex_of_bytes(data))).collect(),
            romfs_size: 0,
            romfs_sha256: String::new(),
        };
        ExpectedVersions(BTreeMap::from([
            ("1.0.0".to_string(), make("1.0.0", 0, &nup_exefs_fixture("1.0.0"))),
            ("1.0.1".to_string(), make("1.0.1", 65536, &nup_exefs_fixture("1.0.1"))),
        ]))
    }

    fn nup_expect_refusal<R>(result: Result<R, ExtractError>, words: &[&str]) -> String {
        match result {
            Ok(_) => panic!("not refused (wanted {words:?})"),
            Err(error) => {
                for word in words {
                    assert!(error.0.contains(word), "{word} in {:?}", error.0);
                }
                error.0
            }
        }
    }

    fn nup_put(directory: &Path, name: &str, data: &[u8]) -> PathBuf {
        let path = directory.join(name);
        std::fs::write(&path, data).unwrap();
        path
    }

    fn nup_tree_map(root: &Path) -> BTreeMap<String, Vec<u8>> {
        fn walk(dir: &Path, prefix: &str, out: &mut BTreeMap<String, Vec<u8>>) {
            let Ok(read_dir) = std::fs::read_dir(dir) else {
                return;
            };
            for entry in read_dir.flatten() {
                let path = entry.path();
                let name = entry.file_name().to_string_lossy().into_owned();
                let rel = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
                if path.is_dir() {
                    walk(&path, &rel, out);
                } else {
                    out.insert(rel, std::fs::read(&path).unwrap());
                }
            }
        }
        let mut out = BTreeMap::new();
        walk(root, "", &mut out);
        out
    }

    fn nup_flat_map(files: &[(String, Vec<u8>)]) -> BTreeMap<String, Vec<u8>> {
        files.iter().cloned().collect()
    }

    fn nup_check_reader(work: &Path, compress: bool) {
        let nup_path =
            nup_put(work, "game.nup", &build_nup(&[nup_base_package(), nup_update_package()], compress, None));
        {
            let n = Nup::open(&nup_path).unwrap();
            let got_pkgs: Vec<(String, u64, u32)> =
                n.packages.iter().map(|p| (p.kind_name(), p.title_id, p.version)).collect();
            assert_eq!(
                got_pkgs,
                vec![
                    ("base".to_string(), u64::from_str_radix(GAME_TITLE_ID, 16).unwrap(), 0),
                    ("update".to_string(), u64::from_str_radix(GAME_TITLE_ID, 16).unwrap(), 65536),
                ]
            );
            let got: BTreeMap<String, Vec<u8>> = n
                .romfs(&n.packages[0])
                .unwrap()
                .iter()
                .map(|node| (node.parts.join("/"), n.read_file(node).unwrap()))
                .collect();
            assert_eq!(got, nup_flat_map(&nup_romfs_base()));
            let exefs_got: BTreeMap<String, Vec<u8>> = n
                .exefs(&n.packages[1])
                .unwrap()
                .iter()
                .map(|node| (node.parts[0].clone(), n.read_file(node).unwrap()))
                .collect();
            assert_eq!(exefs_got, nup_flat_map(&nup_exefs_fixture("1.0.1")));
            if compress {
                assert!(
                    n.romfs(&n.packages[0]).unwrap().iter().any(|f| f.codec == CODEC_ZSTD),
                    "nothing was compressed"
                );
            }
        }
        assert!(Nup::is_nup(&nup_path));
        assert!(!Nup::is_nup(&work.join("missing.nup")));

        let data = build_nup(&[nup_base_package()], compress, None);
        nup_expect_refusal(Nup::open(&nup_put(work, "cut.nup", &data[..data.len() - 7])), &["incomplete"]);
        let mut bad_magic = data.clone();
        bad_magic[..4].copy_from_slice(b"PFS0");
        nup_expect_refusal(Nup::open(&nup_put(work, "magic.nup", &bad_magic)), &["magic"]);
        nup_expect_refusal(Nup::open(&nup_put(work, "tiny.nup", &data[..20])), &["small"]);
        let mut toc = data.clone();
        toc[0x80 + 0x30 + 3] ^= 1;
        nup_expect_refusal(Nup::open(&nup_put(work, "toc.nup", &toc)), &["checksum"]);
        let mut flags = data.clone();
        flags[0x4C] = 1;
        nup_expect_refusal(Nup::open(&nup_put(work, "flags.nup", &flags)), &["features"]);
        let bad = nup_put(work, "bad.nup", &build_nup(&[nup_base_package()], compress, Some("top.txt")));
        {
            let n = Nup::open(&bad).unwrap();
            let node = n.romfs(&n.packages[0]).unwrap().into_iter().find(|node| node.parts == ["top.txt"]).unwrap();
            nup_expect_refusal(n.read_file(&node), &["top.txt", "damaged"]);
        }
        let mut evil_pkg = nup_base_package();
        evil_pkg.romfs = Some(vec![("region_common/../../x".to_string(), b"x".to_vec())]);
        let evil = nup_put(work, "evil.nup", &build_nup(&[evil_pkg], false, None));
        nup_expect_refusal(Nup::open(&evil), &["Unsafe name"]);
    }

    fn nup_check_extract(work: &Path, compress: bool) {
        let versions = nup_expected_versions();
        let only = nup_put(work, "only.nup", &build_nup(&[nup_base_package()], compress, None));
        let both = nup_put(work, "both.nup", &build_nup(&[nup_base_package(), nup_update_package()], compress, None));
        let mut upd_pkg = nup_update_package();
        upd_pkg.standalone = true;
        let upd_only = nup_put(work, "upd.nup", &build_nup(&[upd_pkg], compress, None));

        let out = work.join("o1");
        assert_eq!(extract_nup(&only, None, &out, &versions).unwrap(), "1.0.0");
        assert_eq!(nup_tree_map(&out.join("exefs")), nup_flat_map(&nup_exefs_fixture("1.0.0")));
        assert_eq!(nup_tree_map(&out.join("romfs")), nup_flat_map(&nup_romfs_base()));
        let manifest_text = std::fs::read_to_string(out.join("extraction-manifest.json")).unwrap();
        let manifest = json_parse(&manifest_text).unwrap();
        assert_eq!(manifest.get("container").and_then(|v| v.as_str()), Some("nup"));
        assert_eq!(manifest.get("update"), Some(&JsonValue::Bool(false)));
        assert_eq!(manifest.get("romfs_files").and_then(|v| v.as_u64()), Some(nup_romfs_base().len() as u64));

        let out = work.join("o2");
        assert_eq!(extract_nup(&both, Some(&both), &out, &versions).unwrap(), "1.0.1");
        assert_eq!(extract_nup(&both, None, &work.join("o2b"), &versions).unwrap(), "1.0.1");
        assert_eq!(nup_tree_map(&out.join("exefs")), nup_flat_map(&nup_exefs_fixture("1.0.1")));
        let merged: BTreeMap<String, Vec<u8>> = nup_romfs_base().into_iter().chain(nup_romfs_upd()).collect();
        assert_eq!(nup_tree_map(&out.join("romfs")), merged);
        assert_eq!(nup_tree_map(&out.join("exefs")), nup_tree_map(&work.join("o2b/exefs")));
        assert_eq!(nup_tree_map(&out.join("romfs")), nup_tree_map(&work.join("o2b/romfs")));

        let out = work.join("o3");
        assert_eq!(extract_nup(&only, Some(&upd_only), &out, &versions).unwrap(), "1.0.1");
        assert_eq!(nup_tree_map(&out.join("exefs")), nup_flat_map(&nup_exefs_fixture("1.0.1")));
        assert_eq!(nup_tree_map(&out.join("romfs")), merged);

        let out = work.join("o4");
        let mut no_romfs_pkg = nup_update_package();
        no_romfs_pkg.romfs = None;
        let no_romfs = nup_put(work, "noromfs.nup", &build_nup(&[nup_base_package(), no_romfs_pkg], compress, None));
        assert_eq!(extract_nup(&no_romfs, None, &out, &versions).unwrap(), "1.0.1");
        assert_eq!(nup_tree_map(&out.join("romfs")), nup_flat_map(&nup_romfs_base()));

        std::fs::write(out.join("romfs/stale.bin"), b"old").unwrap();
        extract_nup(&only, None, &out, &versions).unwrap();
        assert!(!nup_tree_map(&out.join("romfs")).contains_key("stale.bin"));
        assert_eq!(nup_tree_map(&out.join("exefs")), nup_flat_map(&nup_exefs_fixture("1.0.0")));

        let mut wrong_pkg = nup_base_package();
        wrong_pkg.exefs = Some(nup_exefs_fixture("other"));
        let wrong = nup_put(work, "wrong.nup", &build_nup(&[wrong_pkg], compress, None));
        let out = work.join("o5");
        nup_expect_refusal(extract_nup(&wrong, None, &out, &versions), &["not Skyward Sword HD 1.0.0"]);
        assert!(!out.join("exefs").exists());

        let mut unk_base = nup_base_package();
        unk_base.exefs = Some(nup_exefs_fixture("a"));
        let mut unk_upd = nup_update_package();
        unk_upd.exefs = Some(nup_exefs_fixture("b"));
        let unk = nup_put(work, "unk.nup", &build_nup(&[unk_base, unk_upd], false, None));
        let out = work.join("o6");
        nup_expect_refusal(extract_nup(&unk, None, &out, &versions), &["not a version SkywardRecomp supports"]);
        assert!(!out.join("exefs").exists());

        let out = work.join("o7");
        nup_expect_refusal(
            extract_nup(&upd_only, None, &out, &versions),
            &["no Skyward Sword HD base game", "as the base"],
        );

        let mut other_pkg = nup_base_package();
        other_pkg.title = 0x0100_F430_08C4_4000;
        let other = nup_put(work, "other.nup", &build_nup(&[other_pkg], false, None));
        nup_expect_refusal(extract_nup(&other, None, &work.join("o8"), &versions), &["no Skyward Sword HD base game"]);

        let dlc = NupFixturePackage {
            title: u64::from_str_radix(GAME_TITLE_ID, 16).unwrap() + 0x1001,
            kind: 2,
            version: 0,
            standalone: false,
            exefs: None,
            romfs: Some(vec![("a".to_string(), b"a".to_vec())]),
        };
        let dlc_path = nup_put(work, "dlc.nup", &build_nup(&[dlc], false, None));
        nup_expect_refusal(
            extract_nup(&dlc_path, None, &work.join("o9"), &versions),
            &["no Skyward Sword HD base game"],
        );

        let mut noexefs_pkg = nup_base_package();
        noexefs_pkg.exefs = None;
        let noexefs = nup_put(work, "noexefs.nup", &build_nup(&[noexefs_pkg], false, None));
        nup_expect_refusal(extract_nup(&noexefs, None, &work.join("o10"), &versions), &["no ExeFS"]);

        let mut noromfs2_pkg = nup_base_package();
        noromfs2_pkg.romfs = None;
        let noromfs2 = nup_put(work, "noromfs2.nup", &build_nup(&[noromfs2_pkg], false, None));
        nup_expect_refusal(extract_nup(&noromfs2, None, &work.join("o11"), &versions), &["no RomFS"]);

        let mut nomain_pkg = nup_base_package();
        nomain_pkg.exefs = Some(vec![("x".to_string(), b"y".to_vec())]);
        let nomain = nup_put(work, "nomain.nup", &build_nup(&[nomain_pkg], false, None));
        nup_expect_refusal(extract_nup(&nomain, None, &work.join("o12"), &versions), &["main"]);

        let damaged = nup_put(work, "damaged.nup", &build_nup(&[nup_base_package()], compress, Some("top.txt")));
        nup_expect_refusal(extract_nup(&damaged, None, &work.join("o13"), &versions), &["top.txt"]);
    }

    #[test]
    fn nup_reader_and_extract_raw_and_zstd() {
        let work = temp_dir("nup-matrix");
        for compress in [false, true] {
            let dir = work.join(if compress { "zstd" } else { "raw" });
            std::fs::create_dir_all(&dir).unwrap();
            nup_check_reader(&dir, compress);
            nup_check_extract(&dir, compress);
        }
    }

    #[test]
    fn nup_pending_chunk_semantics() {
        let versions = nup_expected_versions();
        let work = temp_dir("nup-pending");

        // A corrupt small file: the destination is created, but its only
        // (hence final) piece is withheld until the digest checks out.
        for compress in [false, true] {
            let dir = work.join(if compress { "zstd-small" } else { "raw-small" });
            std::fs::create_dir_all(&dir).unwrap();
            let mut pkg = nup_base_package();
            pkg.romfs = Some(vec![("top.txt".to_string(), b"hello".to_vec())]);
            let path = nup_put(&dir, "small.nup", &build_nup(&[pkg], compress, Some("top.txt")));
            let n = Nup::open(&path).unwrap();
            let node = n.romfs(&n.packages[0]).unwrap().into_iter().find(|node| node.parts == ["top.txt"]).unwrap();
            let dest = dir.join("dest.txt");
            nup_expect_refusal(n.copy_file(&node, &dest), &["top.txt", "damaged"]);
            assert!(dest.is_file());
            assert_eq!(std::fs::read(&dest).unwrap(), Vec::<u8>::new());
        }

        // A corrupt multi-chunk raw file: every piece but the withheld
        // final 1 MiB piece reaches the destination.
        let dir = work.join("raw-big");
        std::fs::create_dir_all(&dir).unwrap();
        let big: Vec<u8> = (0..2_500_000u32).map(|i| (i % 251) as u8).collect();
        let mut pkg = nup_base_package();
        pkg.romfs = Some(vec![("big.bin".to_string(), big.clone())]);
        let path = nup_put(&dir, "big.nup", &build_nup(&[pkg], false, Some("big.bin")));
        let n = Nup::open(&path).unwrap();
        let node = n.romfs(&n.packages[0]).unwrap().into_iter().find(|node| node.parts == ["big.bin"]).unwrap();
        let dest = dir.join("big.bin");
        nup_expect_refusal(n.copy_file(&node, &dest), &["big.bin", "damaged"]);
        let written = std::fs::read(&dest).unwrap();
        assert_eq!(written.len(), 2 * (1 << 20));
        // The emitted pieces are the stored (corrupted) bytes: the
        // flipped first byte is already out, the final piece is not.
        let mut expected = big[..2 * (1 << 20)].to_vec();
        expected[0] ^= 1;
        assert!(written == expected, "written pieces differ from stored prefix");

        // A damaged RomFS file: ExeFS and the RomFS files written before
        // it stay (the partial-tree asymmetry), the damaged file itself
        // gets no final piece, and no manifest is written.
        for compress in [false, true] {
            let dir = work.join(if compress { "zstd-tree" } else { "raw-tree" });
            std::fs::create_dir_all(&dir).unwrap();
            let damaged = nup_put(&dir, "damaged.nup", &build_nup(&[nup_base_package()], compress, Some("top.txt")));
            let out = dir.join("o13");
            nup_expect_refusal(extract_nup(&damaged, None, &out, &versions), &["top.txt", "damaged"]);
            assert_eq!(nup_tree_map(&out.join("exefs")), nup_flat_map(&nup_exefs_fixture("1.0.0")));
            let mut expected = nup_flat_map(&nup_romfs_base());
            expected.insert("top.txt".to_string(), Vec::new());
            assert_eq!(nup_tree_map(&out.join("romfs")), expected);
            assert!(!out.join("extraction-manifest.json").exists());
        }
    }

    #[test]
    fn nup_run_mixes_and_keys_not_loaded() {
        let work = temp_dir("nup-run");
        let only = nup_put(&work, "only.nup", &build_nup(&[nup_base_package()], false, None));
        let mut nsp_bytes = b"PFS0".to_vec();
        nsp_bytes.extend_from_slice(&[0u8; 12]);
        let nsp = nup_put(&work, "game.nsp", &nsp_bytes);
        let missing_config = work.join("no-such.toml");
        let base_cli = |base: &Path, update: Option<&Path>, keys: Option<&Path>| CliArgs {
            config: Some(missing_config.clone()),
            base: Some(base.to_path_buf()),
            update: update.map(Path::to_path_buf),
            keys: keys.map(Path::to_path_buf),
            work: Some(work.join("cli-work")),
            flat: true,
        };

        // The synthetic base does not match the real 1.0.0 hashes, and
        // the refusal leaves no exefs/ behind.
        let err = run(&base_cli(&only, None, None)).unwrap_err();
        assert!(err.0.contains("not Skyward Sword HD 1.0.0"), "{err}");
        assert!(!work.join("cli-work/extracted/exefs").exists());

        // A bad prod.keys is never loaded on the NUP path: the same
        // refusal comes back, not a key-encoding error.
        let keys = nup_put(&work, "prod.keys", b"header_key = xyz\n");
        let err = run(&base_cli(&only, None, Some(&keys))).unwrap_err();
        assert!(err.0.contains("not Skyward Sword HD 1.0.0"), "{err}");
        assert!(!err.0.contains("Invalid key encoding"), "{err}");

        let err = run(&base_cli(&nsp, Some(&only), None)).unwrap_err();
        assert!(err.0.contains("update can only be applied to a base game in a .nup"), "{err}");
        let err = run(&base_cli(&only, Some(&nsp), None)).unwrap_err();
        assert!(err.0.contains("not from an .nsp"), "{err}");
    }
}
