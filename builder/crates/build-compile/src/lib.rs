//! Unit-manifest producer for the Rust builder's dev/`make` workflow
//! (spec §5.1/§5.5, ownership rule C2).
//!
//! Scope, deliberately: this crate *produces* a manifest. It owns no
//! compile scheduling, caching, resume or link publication — the
//! player-path build stays with `runtime/gamebuild.c` (C2), which does
//! not consume this manifest. A future dev-side `make` flow may read
//! `units.json` to learn which units exist, their kinds, opt levels and
//! content keys; nothing in the shipped player path does.
//!
//! Status (Phase 1): NOT YET WIRED. [`UnitManifest::build`] /
//! [`UnitManifest::write_to`] have no caller outside this crate's
//! tests, and `skywardgen`'s `run_generation` never writes
//! `units.json`. The producer is retained, tested, for the planned
//! dev-workflow consumer; wiring it is explicitly deferred (final
//! fix wave F5), not shipped behavior.
//!
//! [`UnitManifest`] serializes to `<outdir>/units.json` with the exact
//! shape `{units: [{file, kind, opt, key}, ...]}` (`kind` is `"ll"` or
//! `"c"`, `opt` is `"O0"|"O1"|"O2"`). Units are sorted by file name, so
//! the JSON is deterministic for a given unit set regardless of input
//! order.
//!
//! Content key (§6, narrowed to the manifest's inputs): the SHA-256 hex
//! of the length-prefixed fields (domain, kind, opt, toolchain version,
//! shim marker/hash, unit bytes) — see [`content_key`]. The unit bytes
//! are the `.ll` unit text for lifted units and the source `.c` bytes
//! for fallback chunks. The toolchain version string is the ensure
//! cache directory name from `skywardgen toolchain ensure` (e.g.
//! `llvm-19.1.7-r1-x86_64-pc-linux-gnu`; see
//! [`toolchain_version_string`]). The `shim_hash` input is the §6 shim
//! hash (§6 item 4: `runtime/simd_ffi.c` + `runtime/simd.h` +
//! `runtime/simd_fp.h` + `runtime/excl_ffi.c/.h` …), supplied by the caller
//! as hex and mixed into every key only when the build is shim-linked
//! (`Some`) — i.e. when `.ll` units are present and the FP/SIMD and
//! exclusives shim support objects join the link, as in
//! `Makefile`/`gamebuild.c`. `None` means no shim is
//! linked. Fallback `.c` opt levels are likewise caller-supplied (the
//! level the dev workflow compiles them at; the current `make`
//! GENFLAGS level).

use std::fmt;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use skyward_lift::{LiftOutcome, LlUnit, OptLevel};

/// Whether a unit is a lifted `.ll` unit or a fallback `.c` chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum UnitKind {
    Ll,
    C,
}

impl UnitKind {
    pub fn as_str(self) -> &'static str {
        match self {
            UnitKind::Ll => "ll",
            UnitKind::C => "c",
        }
    }
}

fn opt_str(opt: OptLevel) -> &'static str {
    match opt {
        OptLevel::O0 => "O0",
        OptLevel::O1 => "O1",
        OptLevel::O2 => "O2",
    }
}

/// One fallback `.c` chunk: file name, source bytes, and the opt level
/// the dev workflow compiles it at (caller-supplied, see module docs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FallbackChunk {
    pub file: String,
    pub bytes: Vec<u8>,
    pub opt: OptLevel,
}

impl FallbackChunk {
    pub fn new(file: impl Into<String>, bytes: impl Into<Vec<u8>>, opt: OptLevel) -> Self {
        FallbackChunk { file: file.into(), bytes: bytes.into(), opt }
    }
}

/// One manifest row: a unit file, its kind and opt level, and its §6
/// content key (lowercase SHA-256 hex).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestUnit {
    pub file: String,
    pub kind: UnitKind,
    pub opt: OptLevel,
    pub key: String,
}

/// The unit manifest for one generation (`<outdir>/units.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UnitManifest {
    pub units: Vec<ManifestUnit>,
}

#[derive(Debug)]
pub enum ManifestError {
    EmptyFileName,
    DuplicateFile(String),
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ManifestError::EmptyFileName => write!(f, "unit with an empty file name"),
            ManifestError::DuplicateFile(file) => {
                write!(f, "duplicate unit file {file:?} in manifest")
            }
        }
    }
}

impl std::error::Error for ManifestError {}

/// Length-prefixed field framing for the content key: an 8-byte
/// little-endian length followed by the field bytes, so field
/// boundaries can never be spoofed by a neighbouring field's content.
fn push_field(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

/// §6 content key for one unit: SHA-256 hex over the length-prefixed
/// fields `skyward-unit-key-v1`, kind, opt, toolchain version string,
/// shim marker (`shim:<hex>` when shim-linked, `none` otherwise) and
/// the unit bytes (`.ll` text or source `.c` bytes).
pub fn content_key(
    bytes: &[u8],
    kind: UnitKind,
    opt: OptLevel,
    toolchain_version: &str,
    shim_hash: Option<&str>,
) -> String {
    let mut hasher = Sha256::new();
    push_field(&mut hasher, b"skyward-unit-key-v1");
    push_field(&mut hasher, kind.as_str().as_bytes());
    push_field(&mut hasher, opt_str(opt).as_bytes());
    push_field(&mut hasher, toolchain_version.as_bytes());
    match shim_hash {
        Some(hash) => {
            let marker = format!("shim:{hash}");
            push_field(&mut hasher, marker.as_bytes());
        }
        None => push_field(&mut hasher, b"none"),
    }
    push_field(&mut hasher, bytes);
    let mut hex = String::with_capacity(64);
    for b in hasher.finalize() {
        hex.push_str(&format!("{b:02x}"));
    }
    hex
}

/// The toolchain version string to mix into content keys: the file
/// name of the directory `skywardgen toolchain ensure` provisioned
/// (e.g. `llvm-19.1.7-r1-x86_64-pc-linux-gnu`). A path without a final
/// normal component falls back to its full display form.
pub fn toolchain_version_string(toolchain_dir: &Path) -> String {
    toolchain_dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| toolchain_dir.display().to_string())
}

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

impl UnitManifest {
    /// Build the manifest from the lifted `.ll` units and the fallback
    /// `.c` chunks. Units are sorted by file name (then kind/opt/key);
    /// an empty or duplicated file name is an error — a manifest that
    /// names two units by one file would mislead its dev-side reader.
    pub fn build(
        ll_units: &[LlUnit],
        fallback: &[FallbackChunk],
        toolchain_version: &str,
        shim_hash: Option<&str>,
    ) -> Result<UnitManifest, ManifestError> {
        let mut units: Vec<ManifestUnit> = Vec::with_capacity(ll_units.len() + fallback.len());
        for unit in ll_units {
            if unit.file_name.is_empty() {
                return Err(ManifestError::EmptyFileName);
            }
            units.push(ManifestUnit {
                file: unit.file_name.clone(),
                kind: UnitKind::Ll,
                opt: unit.opt,
                key: content_key(unit.text.as_bytes(), UnitKind::Ll, unit.opt, toolchain_version, shim_hash),
            });
        }
        for chunk in fallback {
            if chunk.file.is_empty() {
                return Err(ManifestError::EmptyFileName);
            }
            units.push(ManifestUnit {
                file: chunk.file.clone(),
                kind: UnitKind::C,
                opt: chunk.opt,
                key: content_key(&chunk.bytes, UnitKind::C, chunk.opt, toolchain_version, shim_hash),
            });
        }
        units.sort_by(|a, b| (&a.file, a.kind, opt_str(a.opt), &a.key).cmp(&(&b.file, b.kind, opt_str(b.opt), &b.key)));
        for pair in units.windows(2) {
            if pair[0].file == pair[1].file {
                return Err(ManifestError::DuplicateFile(pair[0].file.clone()));
            }
        }
        Ok(UnitManifest { units })
    }

    /// Build the manifest from a Task 7 [`LiftOutcome`]'s `.ll` units
    /// plus the fallback chunk list (file name, source bytes, opt) for
    /// the functions the lift did not cover.
    pub fn from_outcome(
        outcome: &LiftOutcome,
        fallback: &[FallbackChunk],
        toolchain_version: &str,
        shim_hash: Option<&str>,
    ) -> Result<UnitManifest, ManifestError> {
        Self::build(&outcome.units, fallback, toolchain_version, shim_hash)
    }

    /// Deterministic JSON shape `{units: [{file, kind, opt, key}, ...]}`
    /// (2-space indent, trailing newline).
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\n  \"units\": [");
        for (i, unit) in self.units.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&format!(
                "\n    {{\n      \"file\": \"{}\",\n      \"kind\": \"{}\",\n      \"opt\": \"{}\",\n      \"key\": \"{}\"\n    }}",
                json_escape(&unit.file),
                unit.kind.as_str(),
                opt_str(unit.opt),
                json_escape(&unit.key),
            ));
        }
        if self.units.is_empty() {
            out.push_str("]\n}\n");
        } else {
            out.push_str("\n  ]\n}\n");
        }
        out
    }

    /// Write the manifest to `<outdir>/units.json` (creating `outdir`
    /// if needed) and return the written path.
    pub fn write_to(&self, outdir: &Path) -> std::io::Result<PathBuf> {
        std::fs::create_dir_all(outdir)?;
        let path = outdir.join("units.json");
        std::fs::write(&path, self.to_json())?;
        Ok(path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const TOOLCHAIN: &str = "llvm-19.1.7-r1-x86_64-pc-linux-gnu";

    fn ll_unit(file: &str, opt: OptLevel, text: &str) -> LlUnit {
        LlUnit {
            module: "sdk".to_string(),
            file_name: file.to_string(),
            text: text.to_string(),
            functions: BTreeSet::new(),
            opt,
        }
    }

    fn fixture() -> (Vec<LlUnit>, Vec<FallbackChunk>) {
        // Deliberately unsorted: the manifest must sort by file name.
        let ll = vec![
            ll_unit("lifted_sdk_001.ll", OptLevel::O2, "; hot unit\n"),
            ll_unit("lifted_sdk_000.ll", OptLevel::O1, "; cold unit\n"),
        ];
        let fallback = vec![FallbackChunk::new("sdk_000.c", b"void f_1(Cpu *c) {}\n".to_vec(), OptLevel::O2)];
        (ll, fallback)
    }

    #[test]
    fn manifest_sorted_with_exact_json_shape() {
        let (ll, fallback) = fixture();
        let manifest = UnitManifest::build(&ll, &fallback, TOOLCHAIN, Some("shimhash")).unwrap();
        let files: Vec<&str> = manifest.units.iter().map(|u| u.file.as_str()).collect();
        assert_eq!(
            files,
            vec!["lifted_sdk_000.ll", "lifted_sdk_001.ll", "sdk_000.c"],
            "units sorted by file name regardless of input order"
        );
        assert_eq!(manifest.units[0].kind, UnitKind::Ll);
        assert_eq!(manifest.units[0].opt, OptLevel::O1);
        assert_eq!(manifest.units[2].kind, UnitKind::C);
        assert_eq!(manifest.units[2].opt, OptLevel::O2);
        for unit in &manifest.units {
            assert_eq!(unit.key.len(), 64, "key must be SHA-256 hex: {}", unit.key);
            assert!(
                unit.key.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()),
                "key must be lowercase hex: {}",
                unit.key
            );
        }

        let json = manifest.to_json();
        assert!(json.starts_with("{\n  \"units\": [\n"), "{json}");
        assert!(json.ends_with("\n  ]\n}\n"), "{json}");
        // Field order within a unit object: file, kind, opt, key.
        let first = &json[..json.find('}').unwrap()];
        let mut pos = 0;
        for field in ["\"file\":", "\"kind\":", "\"opt\":", "\"key\":"] {
            let at = first[pos..].find(field).expect("field present in order");
            pos += at + field.len();
        }
        assert!(json.contains("\"file\": \"lifted_sdk_000.ll\""), "{json}");
        assert!(json.contains("\"kind\": \"ll\""), "{json}");
        assert!(json.contains("\"kind\": \"c\""), "{json}");
        assert!(json.contains("\"opt\": \"O1\""), "{json}");
        assert!(json.contains("\"opt\": \"O2\""), "{json}");
    }

    #[test]
    fn content_key_depends_on_every_input() {
        let base = content_key(b"abc", UnitKind::Ll, OptLevel::O1, TOOLCHAIN, None);
        let same = content_key(b"abc", UnitKind::Ll, OptLevel::O1, TOOLCHAIN, None);
        assert_eq!(base, same, "content key must be deterministic");
        for (name, key) in [
            ("bytes", content_key(b"abd", UnitKind::Ll, OptLevel::O1, TOOLCHAIN, None)),
            ("kind", content_key(b"abc", UnitKind::C, OptLevel::O1, TOOLCHAIN, None)),
            ("opt", content_key(b"abc", UnitKind::Ll, OptLevel::O2, TOOLCHAIN, None)),
            ("toolchain", content_key(b"abc", UnitKind::Ll, OptLevel::O1, "llvm-20.1.0-r1-x86_64-pc-linux-gnu", None)),
            ("shim-linked", content_key(b"abc", UnitKind::Ll, OptLevel::O1, TOOLCHAIN, Some("deadbeef"))),
        ] {
            assert_ne!(base, key, "key must change with {name}");
        }
        // Golden vector pinning the v1 framing (length-prefixed fields).
        assert_eq!(base, "423a3acfca1511ad0bfb890e9736839358bd86725a12762c16c013feb7b76971");
    }

    #[test]
    fn shim_hash_changes_manifest_keys_only_when_supplied() {
        let (ll, fallback) = fixture();
        let plain = UnitManifest::build(&ll, &fallback, TOOLCHAIN, None).unwrap();
        let shimmed = UnitManifest::build(&ll, &fallback, TOOLCHAIN, Some("cafef00d")).unwrap();
        for (a, b) in plain.units.iter().zip(&shimmed.units) {
            assert_eq!(a.file, b.file);
            assert_ne!(a.key, b.key, "shim-linked build must rekey every unit");
        }
    }

    #[test]
    fn from_outcome_matches_build() {
        let (ll, fallback) = fixture();
        let outcome = LiftOutcome {
            units: ll.clone(),
            fallback_addrs: BTreeSet::from([0x1000]),
            tables: vec!["table".to_string()],
            demotions: Default::default(),
        };
        let via_outcome = UnitManifest::from_outcome(&outcome, &fallback, TOOLCHAIN, None).unwrap();
        let direct = UnitManifest::build(&ll, &fallback, TOOLCHAIN, None).unwrap();
        assert_eq!(via_outcome, direct);
    }

    #[test]
    fn duplicate_and_empty_file_names_are_rejected() {
        let dup =
            vec![ll_unit("lifted_sdk_000.ll", OptLevel::O1, "a"), ll_unit("lifted_sdk_000.ll", OptLevel::O2, "b")];
        assert!(matches!(UnitManifest::build(&dup, &[], TOOLCHAIN, None), Err(ManifestError::DuplicateFile(_))));
        // An .ll unit and a .c chunk sharing one file name collide too.
        let clash = vec![FallbackChunk::new("lifted_sdk_000.ll", b"x".to_vec(), OptLevel::O2)];
        assert!(matches!(
            UnitManifest::build(&dup[..1], &clash, TOOLCHAIN, None),
            Err(ManifestError::DuplicateFile(_))
        ));
        let empty = vec![ll_unit("", OptLevel::O1, "a")];
        assert!(matches!(UnitManifest::build(&empty, &[], TOOLCHAIN, None), Err(ManifestError::EmptyFileName)));
    }

    #[test]
    fn write_to_writes_units_json() {
        let (ll, fallback) = fixture();
        let manifest = UnitManifest::build(&ll, &fallback, TOOLCHAIN, None).unwrap();
        let dir = std::env::temp_dir().join(format!("skyward-build-compile-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let path = manifest.write_to(&dir).unwrap();
        assert_eq!(path, dir.join("units.json"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), manifest.to_json());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn toolchain_version_comes_from_cache_dir_name() {
        assert_eq!(
            toolchain_version_string(Path::new("/data/toolchains/llvm-19.1.7-r1-aarch64-apple-darwin")),
            "llvm-19.1.7-r1-aarch64-apple-darwin"
        );
        assert_eq!(toolchain_version_string(Path::new("toolchains/llvm-1")), "llvm-1");
    }

    #[test]
    fn json_escapes_file_names() {
        let manifest = UnitManifest {
            units: vec![ManifestUnit {
                file: "a\"b\\c.ll".to_string(),
                kind: UnitKind::Ll,
                opt: OptLevel::O0,
                key: "k".to_string(),
            }],
        };
        assert!(manifest.to_json().contains("\"file\": \"a\\\"b\\\\c.ll\""));
        assert!(manifest.to_json().contains("\"opt\": \"O0\""));
        assert_eq!(
            UnitManifest::default().to_json(),
            "{\n  \"units\": []\n}\n",
            "empty manifest renders an empty units array"
        );
    }
}
