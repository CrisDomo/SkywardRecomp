//! Thin `skywardextract` binary: argv parse -> `run()` -> exit codes.
//! Exit 0 ok, 1 `error: <msg>` (all `ExtractError`), 2 argv errors only.

use skyward_extractor::{parse_cli, run, CliParseError, USAGE};

fn main() {
    let argv: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    match parse_cli(&argv) {
        Err(CliParseError::Help) => {
            print!("{USAGE}");
        }
        Err(CliParseError::Usage(message)) => {
            eprintln!("{USAGE}skywardextract: error: {message}");
            std::process::exit(2);
        }
        Ok(cli) => {
            if let Err(error) = run(&cli) {
                eprintln!("error: {error}");
                std::process::exit(1);
            }
        }
    }
}
