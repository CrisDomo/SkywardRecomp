use std::path::Path;

use skyward_cfg::discover;
use skyward_image::NsoImage;

fn parse_u64(s: &str) -> Option<u64> {
    if let Some(hex) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(hex, 16).ok()
    } else {
        s.parse::<u64>().ok()
    }
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 4 {
        eprintln!("usage: dump <words.bin> <base> <eh_starts-csv|->");
        std::process::exit(2);
    }
    let bytes = match std::fs::read(Path::new(&args[1])) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    if bytes.len() % 4 != 0 {
        eprintln!("words file length {} is not a multiple of 4", bytes.len());
        std::process::exit(2);
    }
    let base = match parse_u64(&args[2]) {
        Some(v) => v,
        None => {
            eprintln!("bad base {:?}", args[2]);
            std::process::exit(2);
        }
    };
    let mut eh_starts: Vec<u64> = Vec::new();
    if args[3] != "-" {
        for part in args[3].split(',').filter(|p| !p.is_empty()) {
            match parse_u64(part) {
                Some(v) => eh_starts.push(v),
                None => {
                    eprintln!("bad eh_start {part:?}");
                    std::process::exit(2);
                }
            }
        }
    }
    let img = NsoImage {
        name: "synthetic".to_string(),
        base,
        build_id: String::new(),
        text: (0, bytes.len() as u32),
        image: bytes,
        syms: Vec::new(),
        relocs: Vec::new(),
    };
    let cfg = discover(&img, &eh_starts);
    let fns: Vec<String> = cfg
        .functions
        .values()
        .map(|f| {
            let blocks: Vec<String> = f
                .blocks
                .iter()
                .map(|(baddr, insns)| {
                    let list: Vec<String> = insns.iter().map(|a| a.to_string()).collect();
                    format!("\"{}\":[{}]", baddr, list.join(","))
                })
                .collect();
            format!(
                "\"{}\":{{\"blocks\":{{{}}},\"calls\":[{}],\"branches\":[{}]}}",
                f.entry,
                blocks.join(","),
                f.call_targets.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(","),
                f.branch_targets.iter().map(|a| a.to_string()).collect::<Vec<_>>().join(",")
            )
        })
        .collect();
    println!("{{{}}}", fns.join(","));
}
