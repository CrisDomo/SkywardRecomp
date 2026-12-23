//! Patch resolution against golden verdicts (`tests/golden/patches_<version>.tsv`), captured once from the Python patch
//! oracle (`resolve()` of the patch-site list, through the former patch-parity test). Each file holds
//! the expected word at every patch site of one version and five cases: all sites intact (vanilla and modded main),
//! the volume-load site changed (its group is skipped, modded), the battle-BGM site changed (a single skip, modded),
//! and the same change on vanilla main (a hard error, never a skip). Unchanged words are NOPs.
use std::collections::BTreeMap;

use skyward_sem::patch_table::PATCH_VERSIONS;
use skyward_sem::patches::{resolve_patches, PatchError};

fn hex(s: &str) -> u64 {
    u64::from_str_radix(s.trim_start_matches("0x"), 16).unwrap_or_else(|e| panic!("bad hex {s:?}: {e}"))
}

#[derive(Default)]
struct Case {
    mode: String,
    mutate: Option<u64>,
    applied: Option<Vec<u64>>,
    skipped: Vec<(u64, String, String)>,
    error: bool,
}

fn check_version(key: &str) {
    let path = format!("{}/tests/golden/patches_{key}.tsv", env!("CARGO_MANIFEST_DIR"));
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
    let mut nop = 0u32;
    let mut words: BTreeMap<u64, u32> = BTreeMap::new();
    let mut cases: Vec<(String, Case)> = Vec::new();
    let case = |cases: &mut Vec<(String, Case)>, id: &str| -> usize {
        cases.iter().position(|(c, _)| c == id).unwrap_or_else(|| panic!("{key}: case {id} used before `case`"))
    };
    for line in text.lines().filter(|l| !l.is_empty() && !l.starts_with('#')) {
        let f: Vec<&str> = line.split('\t').collect();
        match f[0] {
            "nop" => nop = hex(f[1]) as u32,
            "load" | "bgm" => {}
            "word" => {
                words.insert(hex(f[1]), hex(f[2]) as u32);
            }
            "case" => cases.push((
                f[1].to_string(),
                Case { mode: f[2].to_string(), mutate: (f[3] != "-").then(|| hex(f[3])), ..Case::default() },
            )),
            "applied" => {
                let i = case(&mut cases, f[1]);
                cases[i].1.applied = Some(f[2].split(',').map(hex).collect());
            }
            "skipped" => {
                let i = case(&mut cases, f[1]);
                cases[i].1.skipped.push((hex(f[2]), f[3].to_string(), f[4].to_string()));
            }
            "error" => {
                let i = case(&mut cases, f[1]);
                cases[i].1.error = true;
            }
            other => panic!("{path}: unknown line kind {other:?}"),
        }
    }
    assert_eq!(cases.len(), 5, "{key}: five cases");
    let version = PATCH_VERSIONS.iter().find(|v| v.key == key).unwrap_or_else(|| panic!("no version {key}"));
    let base = *words.keys().next().expect("words");
    let last = *words.keys().next_back().expect("words");
    let mut image = vec![nop; ((last - base) / 4 + 1) as usize];
    for (addr, word) in &words {
        image[((addr - base) / 4) as usize] = *word;
    }
    for hook in version.hooks {
        if hook.addr >= base && (((hook.addr - base) / 4) as usize) < image.len() {
            image[((hook.addr - base) / 4) as usize] = hook.word;
        }
    }
    for (id, c) in &cases {
        let mut img = image.clone();
        if let Some(addr) = c.mutate {
            img[((addr - base) / 4) as usize] = nop;
        }
        let got = resolve_patches(&img, base, version, c.mode == "modded");
        if c.error {
            assert!(
                matches!(got, Err(PatchError::VanillaMismatch { .. })),
                "{key} {id}: want a vanilla mismatch error, got {:?}",
                got.map(|s| s.applied.keys().copied().collect::<Vec<_>>())
            );
            continue;
        }
        let set = got.unwrap_or_else(|e| panic!("{key} {id}: {e}"));
        let applied: Vec<u64> = set.applied.keys().copied().collect();
        let mut want = c.applied.clone().unwrap_or_default();
        want.extend(version.hooks.iter().map(|h| h.addr));
        want.sort_unstable();
        assert_eq!(&applied, &want, "{key} {id}: applied sites and hooks");
        let skipped: Vec<(u64, String, String)> =
            set.skipped.iter().map(|(a, n, w)| (*a, n.to_string(), w.clone())).collect();
        assert_eq!(skipped, c.skipped, "{key} {id}: skipped sites and reasons");
    }
    // The table itself: every site has a golden word, and the shape the runtime expects (25 sites, 7 groups).
    let sites: Vec<u64> = version.sites.iter().map(|s| s.addr).collect();
    assert_eq!(sites.len(), 25, "{key}: site count");
    assert_eq!(version.groups.len(), 7, "{key}: group count");
    assert_eq!(cases[0].1.applied.as_deref(), Some(&sites[..]), "{key}: table sites == golden sites");
}

#[test]
fn v1_0_0_patch_verdicts_match_golden() {
    check_version("v1_0_0");
}

#[test]
fn v1_0_1_patch_verdicts_match_golden() {
    check_version("v1_0_1");
}
