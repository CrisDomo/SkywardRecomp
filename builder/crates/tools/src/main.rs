//! skytools: the repo's developer, build and CI tools, one binary with one subcommand each.
use std::process::ExitCode;

mod arm64_pe_audit;
mod dev_scripts;
mod json;
mod linkle_mod_fix;
mod linkle_mod_restore;
mod log_triage;
mod mods_audit;
mod mods_verify;
mod passes;
mod perf_sweep;
mod romfs_files;
mod version_map;
mod versions;

const USAGE: &str = "usage: skytools <command> [args]
commands:
  arm64-pe-audit <dir> [--report F] [--allow LIST.json] | --file F
                 every .exe/.dll of a package (or one file) must be ARM64, by PE header
  perf-sweep run|report|ab <exeA> <exeB> [rooms] [rounds]
                 warp sweep and report frame stats, A/B two builds
  explore-input | explore-far   print a LARECOMP_INPUT random walk (env SEED, STEPS); same sequences as the former shell/Python scripts
  menu-focus-events N STEPS     print the END and SPEC values for tools/menu_focus_sweep.sh (the settings menu cursor sweep)
  linkle-v2-fix inspect|fix|fix-face|fix-neck|repair-all|restore-xtx ...
                 repair Linkle V2 MDL0 layouts (incl. the al skin/neck object) or restore its missing vanilla Alink texture blob
  mods-audit <archive.arc[.LZ]> [--vanilla <archive>] [--curator-out <file>]
  mods-audit --root <data-root> --mod <installed-name> --vanilla-root <romfs> [--curator-out <file>]
                 deep entry/TEX0 + manifest/hash audit; writes a label-only launcher curator verdict
  mods-verify <installed-name|id> [--root <data-root>] [--minutes N] [--note TEXT] | --list | --remove <file id>
                 the launcher's Verified badge: adds a mod you played (a session log must show it) to mods-verified.json
  log-triage parse <log>... | issue
                 summarise the skywardrecomp.log files attached to a GitHub issue (the log_triage workflow)
  passes [LOG]   summarise a LARECOMP_DEBUG_FRAME log (draws grouped by shader and render target)
  version-map OLD_GAME NEW_GAME [--from v1_0_0] [--to v1_0_1] [--check]
                 map the game-address tables of one game build onto another (writes patches_<to>.h / runtime_<to>.h)
  romfs-files [--index [KEY=]PATH]... [--out F]
                 write runtime/game_addresses/romfs_files.h from verified extraction indexes";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first() else {
        eprintln!("{USAGE}");
        return ExitCode::from(2);
    };
    let rest = &args[1..];
    let done = |r: Result<(), String>| r.map(|()| 0);
    let result: Result<i32, String> = match cmd.as_str() {
        "arm64-pe-audit" => arm64_pe_audit::main(rest),
        "explore-input" => done(dev_scripts::explore(false)),
        "explore-far" => done(dev_scripts::explore(true)),
        "menu-focus-events" => done(dev_scripts::menu_focus(rest)),
        "log-triage" => done(log_triage::main(rest)),
        "linkle-v2-fix" => done(linkle_mod_fix::main(rest)),
        "mods-audit" => done(mods_audit::main(rest)),
        "mods-verify" => done(mods_verify::main(rest)),
        "passes" => done(passes::main(rest)),
        "perf-sweep" => done(perf_sweep::main(rest)),
        "romfs-files" => done(romfs_files::main(rest)),
        "version-map" => done(version_map::main(rest)),
        "-h" | "--help" | "help" => {
            println!("{USAGE}");
            Ok(0)
        }
        other => {
            eprintln!("skytools: unknown command {other:?}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => ExitCode::from(code as u8),
        Err(e) => {
            eprintln!("skytools {cmd}: {e}");
            ExitCode::FAILURE
        }
    }
}
