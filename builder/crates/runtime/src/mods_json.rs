//! runtime/mods/mods_json.c in Rust: the flattening JSON reader for GameBanana's responses (the C ABI is in
//! [`crate::mods_json_ffi`]).
//!
//! A port keeps the C reader's behaviour byte for byte, quirks included: a value or key is cut at its first NUL (the C
//! copies them with `%s`, so `\u0000` ends them), the number scan accepts NUL bytes (`strchr("-+.eE", 0)` finds the
//! terminator), a high surrogate followed by an escape that is not a low surrogate drops that escape, paths are cut at
//! 255 bytes (possibly inside a UTF-8 sequence), and `true`/`false`/`null` match as prefixes.

/// `MAX_DEPTH`, `MAX_ITEMS`, `MAX_INPUT` (mods_json.c:11).
const MAX_DEPTH: i32 = 16;
const MAX_ITEMS: usize = 20000;
pub const MAX_INPUT: usize = 4 << 20;
/// `MODS_JSON_PATH`, `MODS_JSON_VALUE` (mods_json.h): the C buffers, terminator included.
pub const PATH_CAP: usize = 256;
pub const VALUE_CAP: usize = 2048;

const NOT_UNDERSTOOD: &str = "the mod list wasn't understood";
const TOO_LONG: &str = "a value in the mod list is too long";

/// One flattened scalar, as the C `ModsJsonItem` holds it: `path` and `value` without their terminator (at most
/// `PATH_CAP - 1` and `VALUE_CAP - 1` bytes, never a NUL).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Item {
    pub path: Vec<u8>,
    pub value: Vec<u8>,
    pub is_string: bool,
}

/// `snprintf(dst, cap, "%s", src)`: the bytes before the first NUL, at most `cap - 1` of them.
fn c_copy(src: &[u8], cap: usize) -> Vec<u8> {
    let end = src.iter().position(|&b| b == 0).unwrap_or(src.len());
    src[..end.min(cap - 1)].to_vec()
}

struct Parser<'a> {
    s: &'a [u8],
    p: usize,
    items: Vec<Item>,
    err: Option<&'static str>,
    depth: i32,
}

impl Parser<'_> {
    fn peek(&self) -> Option<u8> {
        self.s.get(self.p).copied()
    }

    /// `fail`: the first reason wins.
    fn fail(&mut self, why: &'static str) -> bool {
        if self.err.is_none() {
            self.err = Some(why);
        }
        false
    }

    fn skip(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
            self.p += 1;
        }
    }

    fn add(&mut self, path: &[u8], value: &[u8], is_string: bool) -> bool {
        if self.items.len() >= MAX_ITEMS {
            return self.fail("the mod list has too many entries");
        }
        self.items.push(Item { path: c_copy(path, PATH_CAP), value: c_copy(value, VALUE_CAP), is_string });
        true
    }

    /// `hex4`: four hex digits, or -1 (having consumed the digits read so far and the bad one).
    fn hex4(&mut self) -> i32 {
        let mut v: i32 = 0;
        for _ in 0..4 {
            let Some(c) = self.peek() else { return -1 };
            self.p += 1;
            v <<= 4;
            match c {
                b'0'..=b'9' => v |= i32::from(c - b'0'),
                b'a'..=b'f' => v |= i32::from(c - b'a' + 10),
                b'A'..=b'F' => v |= i32::from(c - b'A' + 10),
                _ => return -1,
            }
        }
        v
    }

    /// `string`: a quoted string into `value` (cleared first), within a C buffer of `cap` bytes.
    fn string(&mut self, value: &mut Vec<u8>, cap: usize) -> bool {
        value.clear();
        if self.peek() != Some(b'"') {
            return self.fail(NOT_UNDERSTOOD);
        }
        self.p += 1;
        while let Some(mut c) = self.peek() {
            self.p += 1;
            if c == b'"' {
                return true;
            }
            if c == b'\\' {
                let Some(e) = self.peek() else { break };
                self.p += 1;
                if e == b'u' {
                    let cp = self.hex4();
                    if cp < 0 {
                        break;
                    }
                    let mut code = cp as u32;
                    if (0xd800..=0xdbff).contains(&code)
                        && self.s.len() - self.p >= 6
                        && self.s[self.p] == b'\\'
                        && self.s[self.p + 1] == b'u'
                    {
                        self.p += 2;
                        let lo = self.hex4();
                        if (0xdc00..=0xdfff).contains(&lo) {
                            code = 0x10000 + ((code - 0xd800) << 10) + (lo as u32 - 0xdc00);
                        }
                    }
                    let tmp = utf8(code);
                    if value.len() + tmp.len() + 1 >= cap {
                        return self.fail(TOO_LONG);
                    }
                    value.extend_from_slice(&tmp);
                    continue;
                }
                c = match e {
                    b'n' => b'\n',
                    b'r' => b'\r',
                    b't' => b'\t',
                    b'b' => 0x08,
                    b'f' => 0x0c,
                    other => other,
                };
            } else if c < 0x20 {
                return self.fail(NOT_UNDERSTOOD);
            }
            if value.len() + 2 >= cap {
                return self.fail(TOO_LONG);
            }
            value.push(c);
        }
        self.fail(NOT_UNDERSTOOD)
    }

    fn object(&mut self, path: &[u8]) -> bool {
        self.p += 1; // {
        self.skip();
        if self.peek() == Some(b'}') {
            self.p += 1;
            return true;
        }
        let mut key = Vec::new();
        loop {
            if !self.string(&mut key, VALUE_CAP) {
                return false;
            }
            self.skip();
            if self.peek() != Some(b':') {
                return self.fail(NOT_UNDERSTOOD);
            }
            self.p += 1;
            self.skip();
            // snprintf(child, MODS_JSON_PATH, "%s%s%s", path, *path ? "/" : "", key)
            let mut child = path.to_vec();
            if !path.is_empty() {
                child.push(b'/');
            }
            child.extend_from_slice(&c_copy(&key, usize::MAX));
            child.truncate(PATH_CAP - 1);
            if !self.value(&child) {
                return false;
            }
            self.skip();
            match self.peek() {
                Some(b',') => {
                    self.p += 1;
                    self.skip();
                }
                Some(b'}') => {
                    self.p += 1;
                    return true;
                }
                _ => return self.fail(NOT_UNDERSTOOD),
            }
        }
    }

    fn array(&mut self, path: &[u8]) -> bool {
        self.p += 1; // [
        self.skip();
        if self.peek() == Some(b']') {
            self.p += 1;
            return true;
        }
        let mut i: i32 = 0;
        loop {
            // snprintf(child, MODS_JSON_PATH, "%s[%d]", path, i++)
            let mut child = path.to_vec();
            child.extend_from_slice(format!("[{i}]").as_bytes());
            child.truncate(PATH_CAP - 1);
            i += 1;
            if !self.value(&child) {
                return false;
            }
            self.skip();
            match self.peek() {
                Some(b',') => {
                    self.p += 1;
                    self.skip();
                }
                Some(b']') => {
                    self.p += 1;
                    return true;
                }
                _ => return self.fail(NOT_UNDERSTOOD),
            }
        }
    }

    fn value(&mut self, path: &[u8]) -> bool {
        self.skip();
        let Some(c) = self.peek() else {
            return self.fail(NOT_UNDERSTOOD);
        };
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.fail("the mod list is too deeply nested");
        }
        let ok = match c {
            b'{' => self.object(path),
            b'[' => self.array(path),
            b'"' => {
                let mut s = Vec::new();
                self.string(&mut s, VALUE_CAP) && self.add(path, &s, true)
            }
            b'-' | b'0'..=b'9' => {
                let start = self.p;
                // isdigit or strchr("-+.eE", c), which also finds the terminator for a NUL byte
                while matches!(self.peek(), Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E' | 0)) {
                    self.p += 1;
                }
                let num = &self.s[start..self.p];
                let num = &num[..num.len().min(127)];
                self.add(path, num, false)
            }
            _ => {
                let rest = &self.s[self.p..];
                match [&b"true"[..], b"false", b"null"].into_iter().find(|lit| rest.starts_with(lit)) {
                    Some(lit) => {
                        self.p += lit.len();
                        self.add(path, lit, false)
                    }
                    None => self.fail(NOT_UNDERSTOOD),
                }
            }
        };
        self.depth -= 1;
        ok
    }
}

/// `UTF-8` of `cp` as mods_json.c's `utf8` writes it (surrogates included, as three bytes).
fn utf8(cp: u32) -> Vec<u8> {
    if cp < 0x80 {
        vec![cp as u8]
    } else if cp < 0x800 {
        vec![(0xc0 | (cp >> 6)) as u8, (0x80 | (cp & 63)) as u8]
    } else if cp < 0x10000 {
        vec![(0xe0 | (cp >> 12)) as u8, (0x80 | ((cp >> 6) & 63)) as u8, (0x80 | (cp & 63)) as u8]
    } else {
        vec![
            (0xf0 | (cp >> 18)) as u8,
            (0x80 | ((cp >> 12) & 63)) as u8,
            (0x80 | ((cp >> 6) & 63)) as u8,
            (0x80 | (cp & 63)) as u8,
        ]
    }
}

/// `mods_json_parse`: the flattened items, or the plain reason the C writes to `err`.
pub fn parse(text: &[u8]) -> Result<Vec<Item>, &'static str> {
    if text.len() > MAX_INPUT {
        return Err("the mod list is too large");
    }
    let mut ps = Parser { s: text, p: 0, items: Vec::new(), err: None, depth: 0 };
    let mut ok = ps.value(b"");
    ps.skip();
    if ok && ps.p != text.len() {
        ok = ps.fail(NOT_UNDERSTOOD);
    }
    if ok {
        Ok(ps.items)
    } else {
        Err(ps.err.unwrap_or(NOT_UNDERSTOOD))
    }
}

/// The port's recording form (rust-anything's one-shot wrapper of the C): every item as `path NUL kind value NUL`
/// (kind `s` or `n`), or `!` and the reason; copies at most `out.len()` bytes and returns the full length.
pub fn mods_json_flatten(text: &[u8], out: &mut [u8]) -> usize {
    let mut bytes = Vec::new();
    match parse(text) {
        Err(why) => {
            bytes.push(b'!');
            bytes.extend_from_slice(why.as_bytes());
        }
        Ok(items) => {
            for it in &items {
                bytes.extend_from_slice(&it.path);
                bytes.push(0);
                bytes.push(if it.is_string { b's' } else { b'n' });
                bytes.extend_from_slice(&it.value);
                bytes.push(0);
            }
        }
    }
    let n = bytes.len().min(out.len());
    out[..n].copy_from_slice(&bytes[..n]);
    bytes.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// MAX_INPUT (4 MiB) is inclusive: a document of exactly that many bytes parses, one byte more is refused before
    /// reading (the recording leaves these out: two 8 MB lines).
    #[test]
    fn max_input_boundary() {
        let mut doc = vec![b' '; MAX_INPUT];
        doc[0] = b'[';
        doc[MAX_INPUT - 1] = b']';
        assert_eq!(parse(&doc), Ok(vec![]));
        doc.push(b' ');
        assert_eq!(parse(&doc), Err("the mod list is too large"));
    }

    #[test]
    fn flattens_paths() {
        let items = parse(br#"{"a":{"b":[1,"x",true]},"":null}"#).unwrap_or_default();
        let got: Vec<(String, String, bool)> = items
            .iter()
            .map(|i| (String::from_utf8_lossy(&i.path).into(), String::from_utf8_lossy(&i.value).into(), i.is_string))
            .collect();
        let want = [("a/b[0]", "1", false), ("a/b[1]", "x", true), ("a/b[2]", "true", false), ("", "null", false)];
        assert_eq!(got, want.map(|(p, v, s)| (p.to_string(), v.to_string(), s)));
    }

    #[test]
    fn quirks_kept() {
        // \u0000 ends a value; a NUL after a number is scanned as part of it, then cut; a lone high surrogate is
        // three bytes and swallows a following non-low escape.
        let v = |doc: &[u8]| parse(doc).map(|i| i.into_iter().map(|i| i.value).collect::<Vec<_>>());
        assert_eq!(v(br#""a\u0000b""#), Ok(vec![b"a".to_vec()]));
        assert_eq!(v(b"[1\x00]"), Ok(vec![b"1".to_vec()]));
        assert_eq!(v(br#""\ud83d\u0041""#), Ok(vec![vec![0xed, 0xa0, 0xbd]]));
        assert_eq!(v(b"nullx"), Err(NOT_UNDERSTOOD));
    }
}
