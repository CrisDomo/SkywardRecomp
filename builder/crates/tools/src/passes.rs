//! `skytools passes [LOG]`: summarise a LARECOMP_DEBUG_FRAME log (default build/run_shot.log). Consecutive draws are
//! grouped by (fragment shader hash, render target), in order: first draw index, count, hash, rt, first draw's count.

/// The first `<prefix><digits>` in `line`: the digits (a regex search for `<prefix>(\d+)`).
fn digits_after<'a>(line: &'a str, prefix: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = line[from..].find(prefix) {
        let start = from + at + prefix.len();
        let len = line[start..].bytes().take_while(u8::is_ascii_digit).count();
        if len > 0 {
            return Some(&line[start..start + len]);
        }
        from = from + at + 1;
    }
    None
}

/// The render target of a `[draw]` line: `| rt <digits> <non-space>`, the second group.
fn render_target(line: &str) -> Option<&str> {
    let mut from = 0;
    while let Some(at) = line[from..].find("| rt ") {
        let start = from + at + "| rt ".len();
        let rest = &line[start..];
        let n = rest.bytes().take_while(u8::is_ascii_digit).count();
        if n > 0 && rest[n..].starts_with(' ') {
            let name = &rest[n + 1..];
            let end = name.find(char::is_whitespace).unwrap_or(name.len());
            if end > 0 {
                return Some(&name[..end]);
            }
        }
        from = from + at + 1;
    }
    None
}

pub fn summarise(log: &str) -> String {
    let mut hash: Option<&str> = None;
    let mut rows: Vec<(Option<&str>, &str, &str)> = Vec::new();
    for l in log.split('\n') {
        if l.starts_with("[fshash]") {
            hash = l.split_whitespace().last();
        } else if l.starts_with("[draw]") {
            // The count as Python prints int(digits): any length, leading zeros dropped.
            let count = digits_after(l, "count ").map_or("0", |d| match d.trim_start_matches('0') {
                "" => "0",
                t => t,
            });
            rows.push((hash, render_target(l).unwrap_or("?"), count));
        }
    }
    // [hash, rt, first index, draws, first draw's count]
    let mut groups: Vec<(Option<&str>, &str, usize, usize, &str)> = Vec::new();
    for (i, (h, rt, c)) in rows.iter().enumerate() {
        match groups.last_mut() {
            Some(g) if g.0 == *h && g.1 == *rt => g.3 += 1,
            _ => groups.push((*h, rt, i, 1, *c)),
        }
    }
    let mut out = String::new();
    for (h, rt, i, n, c) in groups {
        out.push_str(&format!("{i:5} x{n:<4} {} rt {rt:<22} count {c}\n", h.unwrap_or("None")));
    }
    out
}

pub fn main(args: &[String]) -> Result<(), String> {
    let path = args.first().map_or("build/run_shot.log", String::as_str);
    let log = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
    print!("{}", summarise(&log));
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn groups_consecutive_draws_by_shader_and_target() {
        let log = concat!(
            "[draw] x | rt 1 early count 3\n[fshash] a b 00ff\n[draw] i | rt 2 main count 7\n",
            "[draw] i | rt 2 main count 9\n[draw] count 5\n[fshash] 11aa\n[draw] | rt 2 main count 1\n",
        );
        assert_eq!(
            super::summarise(log),
            concat!(
                "    0 x1    None rt early                  count 3\n",
                "    1 x2    00ff rt main                   count 7\n",
                "    3 x1    00ff rt ?                      count 5\n",
                "    4 x1    11aa rt main                   count 1\n",
            )
        );
    }
}
