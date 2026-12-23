use std::path::Path;

use skyward_image::NsoImage;

fn json_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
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

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() != 2 {
        eprintln!("usage: dump <nso-file>");
        std::process::exit(2);
    }
    let path = Path::new(&args[1]);
    let name = path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let img = match NsoImage::load(path, &name, 0) {
        Ok(img) => img,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    };
    let syms: Vec<String> = img
        .syms
        .iter()
        .map(|s| format!("{{\"name\":\"{}\",\"value\":{},\"size\":{}}}", json_escape(&s.name), s.value, s.size))
        .collect();
    println!(
        "{{\"build_id\":\"{}\",\"text_off\":{},\"text_size\":{},\"syms\":[{}],\"relocs\":{}}}",
        json_escape(&img.build_id),
        img.text.0,
        img.text.1,
        syms.join(","),
        img.relocs.len()
    );
}
