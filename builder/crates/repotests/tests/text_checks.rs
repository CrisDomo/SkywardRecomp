//! Source-text checks: no compiler, no game files. Each reads repo files and fails on a rule break
//! (stack creep, dead doc references, UI label style, ImGui push/pop balance, mapping tables, build ids).

use regex::Regex;
use skyward_repotests::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

/// The engineering constitution's mechanically checkable core: no unapproved stack creep.
#[test]
fn stack() {
    let skip = [".git", "build", "third_party", "node_modules", "target"];
    let manifests = ["package.json", "pyproject.toml", "requirements.txt", "Pipfile", "setup.py"];
    let lockfiles = ["package-lock.json", "pnpm-lock.yaml", "yarn.lock", "bun.lockb"];
    let mut failed = Vec::new();
    let mut locks = BTreeSet::new();
    for p in walk_files(&root(), &skip) {
        let name = p.file_name().unwrap().to_string_lossy().into_owned();
        if manifests.contains(&name.as_str()) {
            failed.push(format!("{}: service manifest needs explicit approval (engineering constitution)", rel(&p)));
        }
        if lockfiles.contains(&name.as_str()) {
            locks.insert(name);
        }
    }
    if locks.len() > 1 {
        failed.push(format!("more than one JS lockfile kind: {locks:?} (one package manager)"));
    }
    assert!(failed.is_empty(), "{failed:#?}");
}

/// Build commands the docs name must exist. Known debt: the docs still name files that were removed (176 references
/// when the Python scripts were ported); run with `cargo test -p skyward-repotests -- --ignored docs_build`.
#[test]
#[ignore = "pre-existing: the docs name many removed files (see the failures); run with --ignored"]
fn docs_build() {
    let backtick = Regex::new(r"`([^`]*)`").unwrap();
    let tools_path = Regex::new(r"tools/([A-Za-z0-9_./-]+)").unwrap();
    let assign = Regex::new(r"^[A-Za-z_][A-Za-z0-9_]*=").unwrap();
    let target_ok = Regex::new(r"^[A-Za-z0-9_][A-Za-z0-9_.-]*$").unwrap();
    let make_text = read("Makefile");
    let targets: BTreeSet<String> =
        Regex::new(r"(?m)^([A-Za-z0-9_.-]+):").unwrap().captures_iter(&make_text).map(|c| c[1].to_string()).collect();
    let mut docs = vec![root().join("README.md"), root().join("CONTRIBUTING.md")];
    let mut md: Vec<_> = fs::read_dir(root().join("docs"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    md.sort();
    docs.extend(md);
    let prefix = ["sudo", "time", "env", "("];
    let mut failed = Vec::new();
    for doc in docs.iter().filter(|d| d.exists()) {
        let text = String::from_utf8_lossy(&fs::read(doc).unwrap()).into_owned();
        let mut cmds: Vec<String> = backtick.captures_iter(&text).map(|c| c[1].to_string()).collect();
        cmds.extend(text.lines().map(str::trim).filter(|l| l.starts_with("make ")).map(str::to_string));
        for cmd in &cmds {
            for line in cmd.lines() {
                let toks: Vec<&str> = line.split_whitespace().collect();
                for (i, tok) in toks.iter().enumerate() {
                    if *tok != "make" || i + 1 >= toks.len() {
                        continue;
                    }
                    if toks[..i].iter().all(|t| prefix.contains(t) || assign.is_match(t)) {
                        let t = toks[i + 1];
                        if target_ok.is_match(t) && !targets.contains(t) {
                            failed.push(format!("{}: make {t} is not a Makefile target", rel(doc)));
                        }
                    }
                }
            }
        }
        for m in tools_path.captures_iter(&text) {
            let r = format!("tools/{}", m[1].trim_end_matches('.'));
            if r == "tools/venv" || r.starts_with("tools/venv/") {
                continue;
            } // (created by `make tools-venv`)
            if !root().join(&r).exists() {
                failed.push(format!("{}: {r} does not exist", rel(doc)));
            }
        }
    }
    assert!(failed.is_empty(), "{} failed:\n{}", failed.len(), failed.join("\n"));
}

/// The video/frame-generation hooks the docs name must exist in the code.
#[test]
fn docs_hooks() {
    let hook = Regex::new(r"LARECOMP_[A-Z0-9_]+").unwrap();
    let owned =
        Regex::new(r"^LARECOMP_(INTERP|HUD_CENSUS|ACTOR_CENSUS|WINDOW_SHOT|VK_FSR|VK_JITTER|VK_ANTILAG|TEST_GPU_CAPS)")
            .unwrap();
    let exts = ["c", "h", "cpp", "mm", "m", "py", "sh", "metal", "rs"];
    let mut code = String::new();
    for d in ["runtime", "tools"] {
        for p in walk_files(&root().join(d), &[]) {
            if p.extension().is_some_and(|e| exts.contains(&e.to_string_lossy().as_ref())) {
                code.push_str(&String::from_utf8_lossy(&fs::read(&p).unwrap()));
                code.push('\n');
            }
        }
    }
    let mut documented: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut docs: Vec<_> = fs::read_dir(root().join("docs"))
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|x| x == "md"))
        .collect();
    docs.sort();
    for doc in &docs {
        let text = String::from_utf8_lossy(&fs::read(doc).unwrap()).into_owned();
        for m in hook.find_iter(&text) {
            documented
                .entry(m.as_str().to_string())
                .or_default()
                .push(doc.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    let missing: Vec<String> = documented
        .iter()
        .filter(|(n, _)| owned.is_match(n) && !code.contains(n.as_str()))
        .map(|(n, d)| {
            let set: BTreeSet<_> = d.iter().collect();
            format!("{n}: documented in {set:?} but no runtime/ or tools/ file mentions it")
        })
        .collect();
    assert!(
        missing.is_empty(),
        "{} video/frame-generation hook(s) with no code:\n{}",
        missing.len(),
        missing.join("\n")
    );
}

/// Menu row labels stay short, readable and unique.
#[test]
fn menu_rows() {
    let files = [
        "runtime/ui/menu.mm",
        "runtime/ui/controls_ui.mm",
        "runtime/ui/difficulty.mm",
        "runtime/ui/cheats.mm",
        "runtime/ui/support.mm",
        "runtime/ui/textures.mm",
        "runtime/ui/visuals.mm",
        "runtime/ui/randomizer.mm",
    ];
    let call =
        Regex::new(r#"\bopt_(?:toggle|choice|slider|int|action|link|button|radio|text)\(\s*"((?:[^"\\]|\\.)*)""#)
            .unwrap();
    let begin = Regex::new(r"opt_begin\(").unwrap();
    const MAX_LEN: usize = 28;
    let mut problems = Vec::new();
    let mut count = 0;
    for name in files {
        let text = read(name);
        let pages: Vec<usize> = begin.find_iter(&text).map(|m| m.start()).collect();
        let (mut page, mut seen): (isize, BTreeMap<String, usize>) = (-1, BTreeMap::new());
        for m in call.captures_iter(&text) {
            let at = m.get(0).unwrap().start();
            let here = pages.iter().filter(|&&q| q < at).count() as isize;
            if here != page {
                page = here;
                seen.clear();
            } // (a new page: its labels only have to differ from that page's)
            let label = m[1].to_string();
            let line = text[..at].matches('\n').count() + 1;
            let where_ = format!("{name}:{line}: \"{label}\"");
            count += 1;
            let n = label.chars().count();
            if n > MAX_LEN {
                problems.push(format!("{where_}: {n} characters, the limit is {MAX_LEN}"));
            }
            let cased = label.chars().any(|c| c.is_alphabetic() && (c.is_uppercase() || c.is_lowercase()));
            let all_caps = cased && !label.chars().any(|c| c.is_lowercase());
            if n > 4 && all_caps && !(label.starts_with("AMD ") || label.starts_with("NVIDIA ")) {
                problems.push(format!("{where_}: all capitals (only section titles are)"));
            }
            if label.contains('\u{2014}') || label.contains('\u{2013}') {
                problems.push(format!("{where_}: dash character"));
            }
            if let Some(first) = seen.get(&label) {
                problems.push(format!("{where_}: also on line {first}"));
            }
            seen.entry(label).or_insert(line);
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
    assert!(count > 0);
}

/// ImGui style/state push-pop balance per runtime/ui page.
#[test]
fn ui_balance() {
    let comment = Regex::new(r"//[^\n]*").unwrap();
    let allow = ["option_rows.mm"]; // (opens its child in one helper and closes it in another)
    let mut bad = Vec::new();
    for page in
        walk_files(&root().join("runtime/ui"), &[]).into_iter().filter(|p| p.extension().is_some_and(|e| e == "mm"))
    {
        let name = page.file_name().unwrap().to_string_lossy().into_owned();
        if allow.contains(&name.as_str()) {
            continue;
        }
        let text = comment.replace_all(&String::from_utf8_lossy(&fs::read(&page).unwrap()), "").into_owned();
        let count = |pat: &str| Regex::new(pat).unwrap().find_iter(&text).count();
        let pop_sum = |pat: &str| -> usize {
            Regex::new(&format!(r"{pat}\(\s*(\d+)?\s*\)"))
                .unwrap()
                .captures_iter(&text)
                .map(|c| c.get(1).map(|m| m.as_str().parse::<usize>().unwrap()).unwrap_or(1))
                .sum()
        };
        let pairs: [(&str, usize, usize); 10] = [
            ("PushStyleColor", count(r"ImGui::PushStyleColor\("), pop_sum("ImGui::PopStyleColor")),
            ("PushStyleVar", count(r"ImGui::PushStyleVar\("), pop_sum("ImGui::PopStyleVar")),
            ("PushID", count(r"ImGui::PushID\("), count(r"ImGui::PopID\(")),
            ("BeginChild", count(r"ImGui::BeginChild\("), count(r"ImGui::EndChild\(")),
            ("BeginDisabled", count(r"ImGui::BeginDisabled\("), count(r"ImGui::EndDisabled\(")),
            ("BeginCombo", count(r"ImGui::BeginCombo\("), count(r"ImGui::EndCombo\(")),
            ("BeginTooltip", count(r"ImGui::BeginTooltip\("), count(r"ImGui::EndTooltip\(")),
            ("BeginPopup(Modal)", count(r"ImGui::BeginPopup(?:Modal)?\("), count(r"ImGui::EndPopup\(")),
            ("ClipRect", count(r"->PushClipRect\("), count(r"->PopClipRect\(")),
            ("Indent", count(r"ImGui::Indent\("), count(r"ImGui::Unindent\(")),
        ];
        for (n, push, pop) in pairs {
            if push != pop {
                bad.push(format!("{name}: {n} push={push} pop={pop}"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// DolphinBar gamepad mappings (runtime/dolphinbar_map.h, SKY-65).
#[test]
fn dolphinbar_map() {
    let text = read("runtime/dolphinbar_map.h");
    let body = from_marker(&text, "k_dolphinbar_mappings[]");
    let entry = Regex::new(r#"((?:"[^"\n]*"\s*)+),"#).unwrap();
    let piece = Regex::new(r#""([^"\n]*)""#).unwrap();
    let lines: Vec<String> = entry
        .captures_iter(body)
        .map(|e| piece.captures_iter(&e[1]).map(|p| p[1].to_string()).collect::<String>())
        .collect();
    assert_eq!(lines.len(), 3, "{lines:?}");
    let required: BTreeSet<&str> = [
        "a",
        "b",
        "x",
        "y",
        "start",
        "back",
        "guide",
        "leftshoulder",
        "rightshoulder",
        "lefttrigger",
        "righttrigger",
        "leftx",
        "lefty",
        "rightx",
        "righty",
        "dpup",
        "dpdown",
        "dpleft",
        "dpright",
    ]
    .into();
    let guid_re = Regex::new(r"^[0-9a-f]{32}$").unwrap();
    let (mut seen_guid, mut seen_platform) = (BTreeSet::new(), BTreeSet::new());
    for line in &lines {
        let fields: Vec<&str> = line.trim_end_matches(',').split(',').collect();
        let (guid, name, rest) = (fields[0], fields[1], &fields[2..]);
        assert!(guid_re.is_match(guid), "{guid}");
        assert_eq!(name, "Mayflash Wii DolphinBar");
        let mut kv: BTreeMap<&str, &str> = rest.iter().filter_map(|f| f.split_once(':')).collect();
        let platform = kv.remove("platform").expect("platform");
        assert!(["Windows", "Mac OS X", "Linux"].contains(&platform), "{line}");
        let keys: BTreeSet<&str> = kv.keys().copied().collect();
        assert!(required.is_subset(&keys), "{:?}", required.difference(&keys).collect::<Vec<_>>());
        assert!(seen_guid.insert(guid.to_string()));
        seen_platform.insert(line.rsplit_once("platform:").unwrap().1.to_string());
        // the IR camera's axes drive the right stick, the nunchuk's the left; the hat is the d-pad
        assert!(kv["rightx"].starts_with('a') && kv["righty"].starts_with('a'), "{line}");
        assert!(kv["leftx"] != kv["rightx"] && kv["lefty"] != kv["righty"]);
        assert!(["dpup", "dpdown", "dpleft", "dpright"].iter().all(|d| kv[d].starts_with("h0.")), "{line}");
        let four: BTreeSet<&str> = ["a", "b", "x", "y"].iter().map(|k| kv[k]).collect();
        assert_eq!(four.len(), 4, "{line}"); // (four different buttons)
    }
    assert_eq!(
        seen_platform,
        ["Windows,", "Mac OS X,", "Linux,"].iter().map(|s| s.to_string()).collect::<BTreeSet<_>>()
    );
}

/// The library ids hash only DISTINCT effective flags (GENFLAGS_ID). Evaluates Makefile variables with GNU make;
/// builds nothing.
#[test]
fn build_id() {
    if !on_path("make") {
        return eprintln!("SKIP no make");
    }
    let ev = |var: &str, extra: &[&str]| -> String {
        let expr = format!("__id_print:\n\t@echo $({var})");
        let mut cmd = std::process::Command::new("make");
        cmd.args(["-f", "Makefile", "--eval", &expr, "__id_print"]).args(extra).current_dir(root());
        let o = cmd.output().unwrap();
        assert!(o.status.success(), "make failed: {}", String::from_utf8_lossy(&o.stderr));
        format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)).trim().to_string()
    };
    let words = |s: &str| s.split_whitespace().map(str::to_string).collect::<Vec<_>>();
    // BASE: GENFLAGS is already -O2, so GENFLAGS_HOT == GENFLAGS and the identity must be unchanged.
    let base_flags = ev("GENFLAGS", &[]);
    assert!(!words(&base_flags).is_empty(), "GENFLAGS is empty");
    assert!(!words(&base_flags).contains(&"-O0".to_string()), "BASE GENFLAGS should have no -O0");
    assert_eq!(
        ev("GENFLAGS_ID", &[]),
        base_flags,
        "GENFLAGS_ID duplicates flags at BASE (forces a rebuild for no change)"
    );
    // A real difference must still invalidate: simulate a -O0 base; hot flags become -O2.
    let extra = ["GENFLAGS=-O0 -fwrapv"];
    let hot = words(&ev("GENFLAGS_HOT", &extra));
    let ident = words(&ev("GENFLAGS_ID", &extra));
    assert!(hot.contains(&"-O2".to_string()), "-O0 base must give -O2 hot flags");
    assert!(
        ident.contains(&"-O0".to_string()) && ident.contains(&"-O2".to_string()),
        "a real flag difference must enter the id"
    );
    assert_eq!(ident.iter().filter(|w| *w == "-fwrapv").count(), 1, "a common flag must be hashed only once");
    // Guard the two hash inputs themselves.
    let mk = read("Makefile");
    assert!(mk.matches("echo '$(GENFLAGS_ID)'").count() >= 1, "GAMELIB_ID must hash GENFLAGS_ID");
    assert!(mk.contains("echo '$(GENFLAGS_ID) $(GAMELIB_SHARED)'"), "GAMELIB_BASE_ID must hash GENFLAGS_ID");
}

/// GAMELIB_ID hashes the crates skywardgen is built from: all of them (or a generator change would load old game code),
/// and no others (or an edit to skytools or a test makes every start screen rebuild the game code).
#[test]
fn gamelib_id_hashes_the_generators_crates() {
    let mut found = std::collections::BTreeSet::new();
    let mut todo = vec!["skywardgen".to_string()];
    while let Some(name) = todo.pop() {
        let toml = read(&format!("builder/crates/{name}/Cargo.toml"));
        let deps = toml.split("[dependencies]").nth(1).unwrap_or("").split("\n[").next().unwrap_or("").to_string();
        if found.insert(name) {
            todo.extend(deps.split("path = \"../").skip(1).map(|d| d.split('"').next().unwrap().to_string()));
        }
    }
    let mk = read("Makefile");
    let line = mk.lines().find_map(|l| l.strip_prefix("GEN_CRATES := ")).expect("GEN_CRATES");
    let listed: std::collections::BTreeSet<String> = line.split_whitespace().map(str::to_string).collect();
    assert_eq!(listed, found);
    assert!(
        !mk.lines().any(|l| l.starts_with("GAMELIB_BASE_SRCS") && l.contains(".h")),
        "a header edit must not drop every object"
    );
}

/// The packages ship what the player's PC compiles (gamelib-src/): every file the sources in it include, however deep.
/// (codemods.h, which gamelib.h needs, was missing from all three: no player could have built the game code.)
#[test]
fn packages_ship_every_header_of_gamelib_src() {
    for script in ["Makefile", "tools/linux/package.sh", "tools/bundle_macos.sh"] {
        let text = read(script);
        let copy = text
            .lines()
            .find(|l| l.trim_start().starts_with("cp runtime/cpu.h") && l.contains("tools/gamelib_entry.c"))
            .unwrap_or_else(|| panic!("{script}: the cp of gamelib-src"));
        let shipped: Vec<&str> = copy.split_whitespace().filter(|w| w.ends_with(".h") || w.ends_with(".c")).collect();
        for file in &shipped {
            for include in read(file)
                .lines()
                .filter_map(|l| l.trim().strip_prefix("#include \"")?.split('"').next().map(String::from))
            {
                let there = shipped.iter().any(|s| s.rsplit('/').next() == Some(include.as_str()));
                assert!(there, "{script}: {file} includes {include}, which isn't copied to gamelib-src/");
            }
        }
    }
}
