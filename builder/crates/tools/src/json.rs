//! Python `json.dump` text: default (compact with `", "` / `": "`, via skyward-extractor) and `indent=N`
//! (newline per item, `": "` after keys, `", "` separators as Python writes them).
use skyward_extractor::{json_dumps_compact, JsonValue};

pub fn dumps_default(value: &JsonValue) -> String {
    json_dumps_compact(value)
}

fn write_indented(value: &JsonValue, width: usize, depth: usize, out: &mut String) {
    let pad = |d: usize, out: &mut String| out.extend(std::iter::repeat_n(' ', width * d));
    match value {
        JsonValue::Array(items) if !items.is_empty() => {
            out.push_str("[\n");
            for (i, item) in items.iter().enumerate() {
                pad(depth + 1, out);
                write_indented(item, width, depth + 1, out);
                if i + 1 < items.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(depth, out);
            out.push(']');
        }
        JsonValue::Object(pairs) if !pairs.is_empty() => {
            out.push_str("{\n");
            for (i, (k, v)) in pairs.iter().enumerate() {
                pad(depth + 1, out);
                out.push_str(&json_dumps_compact(&JsonValue::Str(k.clone())));
                out.push_str(": ");
                write_indented(v, width, depth + 1, out);
                if i + 1 < pairs.len() {
                    out.push(',');
                }
                out.push('\n');
            }
            pad(depth, out);
            out.push('}');
        }
        other => out.push_str(&json_dumps_compact(other)),
    }
}

/// Python `json.dumps(value, indent=width)` text (ASCII-escaped strings, as Python's ensure_ascii default).
pub fn dumps_indent(value: &JsonValue, width: usize) -> String {
    let mut out = String::new();
    write_indented(value, width, 0, &mut out);
    out
}

/// Python `repr` of a JSON value as far as the sweep prints it (`['F000', 12]`): single-quoted strings.
pub fn py_repr(value: &JsonValue) -> String {
    match value {
        JsonValue::Null => "None".to_string(),
        JsonValue::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        JsonValue::Int(v) => v.to_string(),
        JsonValue::UInt(v) => v.to_string(),
        JsonValue::Str(s) => {
            let mut out = String::from("'");
            for c in s.chars() {
                match c {
                    '\\' => out.push_str("\\\\"),
                    '\'' => out.push_str("\\'"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 || (0x7f..=0xa0).contains(&(c as u32)) => {
                        out.push_str(&format!("\\x{:02x}", c as u32))
                    }
                    c => out.push(c),
                }
            }
            out.push('\'');
            out
        }
        JsonValue::Array(items) => {
            format!("[{}]", items.iter().map(py_repr).collect::<Vec<_>>().join(", "))
        }
        JsonValue::Object(pairs) => format!(
            "{{{}}}",
            pairs
                .iter()
                .map(|(k, v)| format!("{}: {}", py_repr(&JsonValue::Str(k.clone())), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
    }
}

/// Python `str()` of an element inside an f-string: strings bare, numbers as written.
pub fn py_str(value: &JsonValue) -> String {
    match value {
        JsonValue::Str(s) => s.clone(),
        JsonValue::Null => "None".to_string(),
        JsonValue::Bool(b) => if *b { "True" } else { "False" }.to_string(),
        JsonValue::Int(v) => v.to_string(),
        JsonValue::UInt(v) => v.to_string(),
        other => py_repr(other),
    }
}
