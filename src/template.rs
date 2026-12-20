use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::filter::eval_expr;

/// Render a gallery-dl-compatible format string (standard, `\fE` expression,
/// `\fF` f-string, `\fJ` Jinja-style, or `\fT`/`\fTF`/`\fTJ` template files).
///
/// Missing fields render as an empty string unless `default` is supplied.
pub fn render(template: &str, fields: &BTreeMap<String, String>) -> String {
    render_with_default(template, fields, None)
}

/// Render a format string with an optional fallback value (`keywords-default`)
/// for missing template keys.
pub fn render_with_default(
    template: &str,
    fields: &BTreeMap<String, String>,
    default: Option<&str>,
) -> String {
    if let Some(after_ff) = template.strip_prefix('\x0c') {
        return render_prefixed(after_ff, fields, default);
    }
    render_string(template, fields, default)
}

/// Apply one or more gallery-dl conversion characters sequentially (`path-convert`).
pub fn apply_conversions(conv_chars: &str, value: &str) -> String {
    let mut val = FmtVal::Str(value.to_string());
    for conv in conv_chars.chars() {
        val = apply_conversion(val, conv);
    }
    val.into_string()
}

fn render_prefixed(rest: &str, fields: &BTreeMap<String, String>, default: Option<&str>) -> String {
    let split_idx = rest
        .find(|c: char| c.is_whitespace())
        .unwrap_or(rest.len());
    let kind = &rest[..split_idx];
    let body = rest[split_idx..].trim_start_matches([' ', '\t']);
    match kind {
        "S" | "" => render_string(body, fields, default),
        "E" => eval_template_expr(body, fields).into_string(),
        "F" => render_fstring(body, fields),
        "J" => render_jinja(body, fields),
        "T" => read_template_file(body)
            .map(|src| render_string(&src, fields, default))
            .unwrap_or_default(),
        "TF" | "FT" => read_template_file(body)
            .map(|src| render_fstring(&src, fields))
            .unwrap_or_default(),
        "TJ" | "JT" => read_template_file(body)
            .map(|src| render_jinja(&src, fields))
            .unwrap_or_default(),
        _ => render_string(rest, fields, default),
    }
}

fn read_template_file(raw_path: &str) -> Option<String> {
    let path = raw_path.trim();
    let expanded = if let Some(rel) = path.strip_prefix("~/") {
        std::env::var_os("HOME")
            .map(|h| std::path::PathBuf::from(h).join(rel))
            .unwrap_or_else(|| std::path::PathBuf::from(path))
    } else {
        std::path::PathBuf::from(path)
    };
    std::fs::read_to_string(expanded).ok()
}

fn render_string(template: &str, fields: &BTreeMap<String, String>, default: Option<&str>) -> String {
    let mut out = String::with_capacity(template.len());
    let chars: Vec<char> = template.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '{' => {
                if chars.get(i + 1) == Some(&'{') {
                    out.push('{');
                    i += 2;
                    continue;
                }
                let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '}') else {
                    out.push('{');
                    i += 1;
                    continue;
                };
                let end = i + 1 + rel_end;
                let expr: String = chars[i + 1..end].iter().collect();
                out.push_str(&render_field(&expr, fields, default));
                i = end + 1;
            }
            '}' => {
                if chars.get(i + 1) == Some(&'}') {
                    i += 2;
                } else {
                    i += 1;
                }
                out.push('}');
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
enum FmtVal {
    Str(String),
    List(Vec<String>),
}

impl FmtVal {
    fn into_string(self) -> String {
        match self {
            FmtVal::Str(s) => s,
            FmtVal::List(items) => items.join(", "),
        }
    }

    fn as_str_cow(&self) -> std::borrow::Cow<'_, str> {
        match self {
            FmtVal::Str(s) => std::borrow::Cow::Borrowed(s),
            FmtVal::List(items) => std::borrow::Cow::Owned(items.join(", ")),
        }
    }

    fn is_truthy(&self) -> bool {
        match self {
            FmtVal::List(items) => !items.is_empty(),
            FmtVal::Str(s) => {
                let t = s.trim();
                !t.is_empty()
                    && !matches!(t, "0" | "0.0" | "false" | "False" | "null" | "None" | "[]" | "{}")
            }
        }
    }

    fn into_list(self) -> Vec<String> {
        match self {
            FmtVal::List(items) => items,
            FmtVal::Str(s) => parse_list_items(&s),
        }
    }
}

fn parse_list_items(raw: &str) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Some(arr) = trimmed
        .starts_with('[')
        .then(|| serde_json::from_str::<Vec<Value>>(trimmed).ok())
        .flatten()
    {
        return arr.iter().map(json_val_to_string).collect();
    }
    if raw.contains(", ") {
        return raw.split(", ").map(|s| s.to_string()).collect();
    }
    if raw.contains(char::is_whitespace) {
        return raw.split_whitespace().map(str::to_string).collect();
    }
    vec![raw.to_string()]
}

fn json_val_to_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(_) | Value::Object(_) => v.to_string(),
    }
}

struct FieldExpr<'a> {
    chain: &'a str,
    conversions: Vec<char>,
    spec: Option<&'a str>,
}

fn balanced_brackets(s: &str) -> bool {
    let mut depth = 0isize;
    let mut in_quote = false;
    for ch in s.chars() {
        if ch == '\'' {
            in_quote = !in_quote;
        } else if !in_quote {
            if ch == '[' {
                depth += 1;
            } else if ch == ']' {
                depth -= 1;
                if depth < 0 {
                    return false;
                }
            }
        }
    }
    depth == 0 && !in_quote
}

fn parse_expr(expr: &str) -> FieldExpr<'_> {
    let bytes = expr.as_bytes();
    let mut bracket_depth = 0usize;
    let mut in_quote = false;
    let mut colon_idx = None;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\'' {
            in_quote = !in_quote;
            continue;
        }
        if in_quote {
            continue;
        }
        match b {
            b'[' => bracket_depth += 1,
            b']' => bracket_depth = bracket_depth.saturating_sub(1),
            b':' if bracket_depth == 0 => {
                colon_idx = Some(idx);
                break;
            }
            _ => {}
        }
    }

    let (head, spec) = match colon_idx {
        Some(idx) => (&expr[..idx], Some(&expr[idx + 1..])),
        None => (expr, None),
    };

    let mut cur = head.trim_end();
    let mut conversions = Vec::new();
    while let Some((before_bang, conv_str)) = cur.rsplit_once('!') {
        let mut chars = conv_str.chars();
        let Some(c) = chars.next() else {
            break;
        };
        if chars.next().is_some() || before_bang.is_empty() || !balanced_brackets(before_bang) {
            break;
        }
        conversions.push(c);
        cur = before_bang.trim_end();
    }
    conversions.reverse();

    FieldExpr {
        chain: cur.trim(),
        conversions,
        spec,
    }
}

fn split_outside_quotes_and_brackets(s: &str, delim: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0usize;
    let mut in_quote = false;
    let mut start = 0usize;
    for (idx, ch) in s.char_indices() {
        if ch == '\'' {
            in_quote = !in_quote;
        } else if !in_quote {
            if ch == '[' {
                depth += 1;
            } else if ch == ']' {
                depth = depth.saturating_sub(1);
            } else if ch == delim && depth == 0 {
                parts.push(&s[start..idx]);
                start = idx + ch.len_utf8();
            }
        }
    }
    parts.push(&s[start..]);
    parts
}

fn render_field(expr: &str, fields: &BTreeMap<String, String>, default: Option<&str>) -> String {
    let parsed = parse_expr(expr);
    let mut val = resolve_chain(parsed.chain, fields, default);
    for conv in parsed.conversions {
        val = apply_conversion(val, conv);
    }
    if let Some(spec) = parsed.spec {
        return apply_spec_chain(val, spec);
    }
    val.into_string()
}

fn resolve_chain(chain: &str, fields: &BTreeMap<String, String>, default: Option<&str>) -> FmtVal {
    let candidates = split_outside_quotes_and_brackets(chain, '|');
    let count = candidates.len();
    let mut last_empty: Option<FmtVal> = None;
    for (idx, raw) in candidates.into_iter().enumerate() {
        if let Some(val) = resolve_single_field(raw.trim(), fields) {
            if val.is_truthy() || idx + 1 == count {
                return val;
            }
            last_empty = Some(val);
        }
    }
    if let Some(val) = last_empty {
        return val;
    }
    FmtVal::Str(default.unwrap_or("").to_string())
}

enum Step<'a> {
    Attr(&'a str),
    Slice(&'a str),
    BytesSlice(&'a str),
    Index(&'a str),
}

fn parse_field_steps(field: &str) -> (&str, Vec<Step<'_>>) {
    let bytes = field.as_bytes();
    let mut base_end = bytes.len();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'.' || b == b'[' {
            base_end = idx;
            break;
        }
    }
    let base = field[..base_end].trim();
    let mut steps = Vec::new();
    let mut rest = &field[base_end..];
    while !rest.is_empty() {
        if let Some(after_dot) = rest.strip_prefix('.') {
            let next_stop = after_dot.find(['.', '[']).unwrap_or(after_dot.len());
            steps.push(Step::Attr(&after_dot[..next_stop]));
            rest = &after_dot[next_stop..];
        } else if let Some(after_open) = rest.strip_prefix('[') {
            let Some(close) = after_open.find(']') else {
                break;
            };
            let inner = &after_open[..close];
            if let Some(bs) = inner.strip_prefix('b') {
                if bs.contains(':') {
                    steps.push(Step::BytesSlice(bs));
                } else {
                    steps.push(Step::Index(inner));
                }
            } else if inner.contains(':') {
                steps.push(Step::Slice(inner));
            } else {
                steps.push(Step::Index(inner));
            }
            rest = &after_open[close + 1..];
        } else {
            break;
        }
    }
    (base, steps)
}

fn resolve_single_field(raw: &str, fields: &BTreeMap<String, String>) -> Option<FmtVal> {
    if raw.is_empty() {
        return None;
    }
    if raw.starts_with('\'') && raw.ends_with('\'') && raw.len() >= 2 {
        return Some(FmtVal::Str(raw[1..raw.len() - 1].to_string()));
    }
    if let Some(direct) = fields.get(raw) {
        return Some(FmtVal::Str(direct.clone()));
    }

    let (base, steps) = parse_field_steps(raw);
    let mut current: FmtVal = match base {
        "_now" => {
            let secs = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            FmtVal::Str(epoch_to_iso_string(secs))
        }
        "_nul" => FmtVal::Str(String::new()),
        "_lit" => {
            if let Some(Step::Index(k) | Step::Attr(k)) = steps.first() {
                return Some(FmtVal::Str(k.trim_matches(&['\'', '"'][..]).to_string()));
            }
            FmtVal::Str(String::new())
        }
        "_env" => {
            if let Some(Step::Index(k) | Step::Attr(k)) = steps.first() {
                let name = k.trim_matches(&['\'', '"'][..]);
                return Some(FmtVal::Str(std::env::var(name).unwrap_or_default()));
            }
            FmtVal::Str(String::new())
        }
        _ => FmtVal::Str(fields.get(base)?.clone()),
    };

    for step in steps {
        current = match step {
            Step::Slice(range) => apply_value_slice(current, range),
            Step::BytesSlice(range) => {
                let s = current.into_string();
                FmtVal::Str(apply_bytes_slice(&s, range))
            }
            Step::Index(idx_str) => apply_index(current, idx_str)?,
            Step::Attr(attr) => apply_attr(current, attr, fields, base)?,
        };
    }
    Some(current)
}

fn apply_index(val: FmtVal, raw_idx: &str) -> Option<FmtVal> {
    let key = raw_idx.trim().trim_matches(&['\'', '"'][..]);
    match val {
        FmtVal::List(items) => {
            let idx = key.parse::<isize>().ok()?;
            let len = items.len() as isize;
            let pos = if idx < 0 { len + idx } else { idx };
            items.get(usize::try_from(pos).ok()?).cloned().map(FmtVal::Str)
        }
        FmtVal::Str(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('[') || trimmed.starts_with('{') {
                match serde_json::from_str::<Value>(trimmed) {
                    Ok(Value::Array(arr)) => {
                        let idx = key.parse::<isize>().ok()?;
                        let len = arr.len() as isize;
                        let pos = if idx < 0 { len + idx } else { idx };
                        return arr
                            .get(usize::try_from(pos).ok()?)
                            .map(json_val_to_string)
                            .map(FmtVal::Str);
                    }
                    Ok(Value::Object(obj)) => {
                        return obj.get(key).map(json_val_to_string).map(FmtVal::Str);
                    }
                    _ => {}
                }
            }
            if let Ok(idx) = key.parse::<isize>() {
                let chars: Vec<char> = s.chars().collect();
                let len = chars.len() as isize;
                let pos = if idx < 0 { len + idx } else { idx };
                return chars.get(usize::try_from(pos).ok()?).map(|c| FmtVal::Str(c.to_string()));
            }
            None
        }
    }
}

fn apply_attr(
    val: FmtVal,
    attr: &str,
    fields: &BTreeMap<String, String>,
    base: &str,
) -> Option<FmtVal> {
    if let Some(flat) = fields.get(&format!("{base}_{attr}")) {
        return Some(FmtVal::Str(flat.clone()));
    }
    apply_index(val, attr)
}

fn parse_slice_bounds(range: &str, len: isize) -> (usize, usize, isize) {
    let mut parts = range.splitn(3, ':');
    let start_s = parts.next().unwrap_or("").trim();
    let stop_s = parts.next().unwrap_or("").trim();
    let step_s = parts.next().unwrap_or("").trim();
    let step = if step_s.is_empty() {
        1
    } else {
        step_s.parse::<isize>().unwrap_or(1).max(1)
    };
    let resolve = |s: &str, default: isize| -> usize {
        if s.is_empty() {
            return default.clamp(0, len) as usize;
        }
        match s.parse::<isize>() {
            Ok(v) if v < 0 => (len + v).clamp(0, len) as usize,
            Ok(v) => v.min(len) as usize,
            Err(_) => default.clamp(0, len) as usize,
        }
    };
    (resolve(start_s, 0), resolve(stop_s, len), step)
}

fn apply_value_slice(val: FmtVal, range: &str) -> FmtVal {
    match val {
        FmtVal::List(items) => {
            let (start, end, step) = parse_slice_bounds(range, items.len() as isize);
            if start >= end {
                return FmtVal::List(Vec::new());
            }
            FmtVal::List(
                items[start..end]
                    .iter()
                    .step_by(step as usize)
                    .cloned()
                    .collect(),
            )
        }
        FmtVal::Str(s) => {
            let trimmed = s.trim();
            if trimmed.starts_with('[') {
                if let Ok(Value::Array(arr)) = serde_json::from_str::<Value>(trimmed) {
                    let items: Vec<String> = arr.iter().map(json_val_to_string).collect();
                    let (start, end, step) = parse_slice_bounds(range, items.len() as isize);
                    if start >= end {
                        return FmtVal::List(Vec::new());
                    }
                    return FmtVal::List(
                        items[start..end]
                            .iter()
                            .step_by(step as usize)
                            .cloned()
                            .collect(),
                    );
                }
            }
            FmtVal::Str(apply_slice(&s, range))
        }
    }
}

fn apply_slice(value: &str, range: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let (start, end, step) = parse_slice_bounds(range, chars.len() as isize);
    if start >= end {
        return String::new();
    }
    chars[start..end].iter().step_by(step as usize).collect()
}

fn apply_bytes_slice(value: &str, range: &str) -> String {
    let bytes = value.as_bytes();
    let (start, end, step) = parse_slice_bounds(range, bytes.len() as isize);
    if start >= end {
        return String::new();
    }
    let slice: Vec<u8> = bytes[start..end]
        .iter()
        .step_by(step as usize)
        .copied()
        .collect();
    String::from_utf8_lossy(&slice).into_owned()
}

fn decode_html_entities(input: &str) -> String {
    let out = input
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#039;", "'")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");
    static HEX_RE: OnceLock<Regex> = OnceLock::new();
    let hex_re = HEX_RE.get_or_init(|| Regex::new(r"&#x([0-9a-fA-F]+);").unwrap());
    let out = hex_re.replace_all(&out, |caps: &regex::Captures<'_>| {
        u32::from_str_radix(&caps[1], 16)
            .ok()
            .and_then(char::from_u32)
            .map(|c| c.to_string())
            .unwrap_or_else(|| caps[0].to_string())
    });
    static DEC_RE: OnceLock<Regex> = OnceLock::new();
    let dec_re = DEC_RE.get_or_init(|| Regex::new(r"&#([0-9]+);").unwrap());
    dec_re
        .replace_all(&out, |caps: &regex::Captures<'_>| {
            caps[1]
                .parse::<u32>()
                .ok()
                .and_then(char::from_u32)
                .map(|c| c.to_string())
                .unwrap_or_else(|| caps[0].to_string())
        })
        .into_owned()
}

fn remove_html_tags(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_tag = false;
    for c in input.chars() {
        if c == '<' {
            in_tag = true;
        } else if c == '>' && in_tag {
            in_tag = false;
        } else if !in_tag {
            out.push(c);
        }
    }
    decode_html_entities(&out)
}

fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_dash = true;
    for ch in input.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                out.push(lc);
            }
            last_dash = false;
        } else if !last_dash && matches!(ch, ' ' | '-' | '_' | '.' | '/' | ':') {
            out.push('-');
            last_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}

pub(crate) fn code_to_language(code: &str) -> &'static str {
    match code.trim().to_ascii_lowercase().as_str() {
        "en" | "eng" => "English",
        "ja" | "jpn" | "jp" => "Japanese",
        "zh" | "zho" | "chi" | "cn" => "Chinese",
        "ko" | "kor" | "kr" => "Korean",
        "es" | "spa" => "Spanish",
        "fr" | "fra" | "fre" => "French",
        "de" | "deu" | "ger" => "German",
        "it" | "ita" => "Italian",
        "pt" | "por" => "Portuguese",
        "ru" | "rus" => "Russian",
        "nl" | "nld" | "dut" => "Dutch",
        "pl" | "pol" => "Polish",
        "ar" | "ara" => "Arabic",
        "vi" | "vie" => "Vietnamese",
        "th" | "tha" => "Thai",
        "id" | "ind" => "Indonesian",
        "uk" | "ukr" => "Ukrainian",
        "sv" | "swe" => "Swedish",
        "tr" | "tur" => "Turkish",
        "hu" | "hun" => "Hungarian",
        "cs" | "ces" | "cze" => "Czech",
        "fi" | "fin" => "Finnish",
        "no" | "nor" => "Norwegian",
        "da" | "dan" => "Danish",
        "el" | "ell" | "gre" => "Greek",
        "he" | "heb" => "Hebrew",
        "hi" | "hin" => "Hindi",
        _ => "",
    }
}

fn capwords(value: &str) -> String {
    value
        .split_whitespace()
        .map(|word| {
            let mut chars = word.chars();
            match chars.next() {
                Some(first) => {
                    first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn apply_conversion(val: FmtVal, conv: char) -> FmtVal {
    if conv == 'n' {
        let len = match &val {
            FmtVal::List(items) => items.len(),
            FmtVal::Str(s) => {
                let t = s.trim();
                if let Some(arr) = t
                    .starts_with('[')
                    .then(|| serde_json::from_str::<Vec<Value>>(t).ok())
                    .flatten()
                {
                    return FmtVal::Str(arr.len().to_string());
                }
                s.chars().count()
            }
        };
        return FmtVal::Str(len.to_string());
    }
    if conv == 'S' {
        return FmtVal::Str(val.into_string());
    }
    if conv == 'I' || conv == 's' {
        return val;
    }
    if conv == 'R' {
        let text = val.as_str_cow();
        static URL_RE: OnceLock<Regex> = OnceLock::new();
        let re = URL_RE.get_or_init(|| Regex::new(r#"https?://[^\s<>"'()\[\]{}]+"#).unwrap());
        let urls: Vec<String> = re.find_iter(&text).map(|m| m.as_str().to_string()).collect();
        return FmtVal::List(urls);
    }

    let value = val.into_string();
    let converted = match conv {
        'l' => value.to_lowercase(),
        'u' => value.to_uppercase(),
        'c' => {
            let mut chars = value.chars();
            match chars.next() {
                Some(first) => {
                    first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase()
                }
                None => String::new(),
            }
        }
        't' | 'C' => capwords(&value),
        'r' => format!("'{value}'"),
        'a' => {
            let escaped: String = value
                .chars()
                .map(|c| {
                    if c.is_ascii() {
                        c.to_string()
                    } else {
                        format!("\\u{:04x}", c as u32)
                    }
                })
                .collect();
            format!("'{escaped}'")
        }
        'j' | 'J' => serde_json::to_string(&value).unwrap_or_else(|_| format!("\"{value}\"")),
        'L' => {
            let lang = code_to_language(&value);
            if lang.is_empty() {
                value
            } else {
                lang.to_string()
            }
        }
        'T' => iso_to_epoch(&value).map(|e| e.to_string()).unwrap_or(value),
        'd' => value
            .trim()
            .parse::<f64>()
            .ok()
            .map(|n| epoch_to_iso_string(n as i64))
            .unwrap_or(value),
        'D' => parse_datetime_to_iso(&value, None),
        'q' => utf8_percent_encode(&value, NON_ALPHANUMERIC).to_string(),
        'Q' => percent_decode_str(&value).decode_utf8_lossy().into_owned(),
        'U' => decode_html_entities(&value),
        'H' => remove_html_tags(&value),
        'g' => slugify(&value),
        'W' => value.split_whitespace().collect::<Vec<_>>().join(" "),
        'O' => value,
        'i' => value
            .trim()
            .parse::<f64>()
            .map(|n| (n.trunc() as i64).to_string())
            .unwrap_or_else(|_| "0".into()),
        'f' => value
            .trim()
            .parse::<f64>()
            .map(|n| format!("{n}"))
            .unwrap_or_else(|_| "0.0".into()),
        _ => value,
    };
    FmtVal::Str(converted)
}

fn apply_spec_chain(val: FmtVal, raw_spec: &str) -> String {
    let spec = raw_spec.strip_prefix(':').unwrap_or(raw_spec);
    if spec.is_empty() {
        return val.into_string();
    }
    if spec.starts_with('%') {
        return format_date(&val.into_string(), spec);
    }
    let first = spec.chars().next().unwrap_or_default();
    match first {
        '?' => {
            if !val.is_truthy() {
                return String::new();
            }
            let body = &spec[1..];
            let mut parts = body.splitn(3, '/');
            let before = parts.next().unwrap_or("");
            let after = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            format!("{before}{}{after}", apply_spec_chain(val, rest))
        }
        '[' => {
            if let Some(close) = spec[1..].find(']') {
                let indices = &spec[1..1 + close];
                let rest = &spec[1 + close + 1..];
                let sliced = if let Some(bs) = indices.strip_prefix('b') {
                    FmtVal::Str(apply_bytes_slice(&val.into_string(), bs))
                } else {
                    apply_value_slice(val, indices)
                };
                return apply_spec_chain(sliced, rest);
            }
            val.into_string()
        }
        'A' => {
            let body = &spec[1..];
            let (op_arg, rest) = body.split_once('/').unwrap_or((body, ""));
            let mut chars = op_arg.chars();
            let op = chars.next().unwrap_or('+');
            let rhs: i64 = chars.as_str().trim().parse().unwrap_or(0);
            let lhs: i64 = val.as_str_cow().trim().parse().unwrap_or(0);
            let result = match op {
                '+' => lhs.saturating_add(rhs),
                '-' => lhs.saturating_sub(rhs),
                '*' => lhs.saturating_mul(rhs),
                '/' => if rhs != 0 { lhs / rhs } else { lhs },
                _ => lhs,
            };
            apply_spec_chain(FmtVal::Str(result.to_string()), rest)
        }
        'C' => {
            let body = &spec[1..];
            let (convs, rest) = body.split_once('/').unwrap_or((body, ""));
            let mut cur = val;
            for c in convs.chars() {
                cur = apply_conversion(cur, c);
            }
            apply_spec_chain(cur, rest)
        }
        'D' => {
            let body = &spec[1..];
            let (dt_fmt, rest) = body.split_once('/').unwrap_or((body, ""));
            let iso = parse_datetime_to_iso(
                &val.into_string(),
                if dt_fmt.is_empty() { None } else { Some(dt_fmt) },
            );
            apply_spec_chain(FmtVal::Str(iso), rest)
        }
        'I' => {
            let rest = &spec[1..];
            match val {
                FmtVal::List(items) => {
                    apply_spec_chain(FmtVal::Str(items.join("/")), rest)
                }
                FmtVal::Str(text) => {
                    let trimmed = text.trim();
                    if trimmed.starts_with('[') {
                        if let Ok(Value::Array(arr)) =
                            serde_json::from_str::<Value>(trimmed)
                        {
                            let joined = arr
                                .iter()
                                .map(json_val_to_string)
                                .collect::<Vec<_>>()
                                .join("/");
                            return apply_spec_chain(FmtVal::Str(joined), rest);
                        }
                    }
                    apply_spec_chain(FmtVal::Str(text), rest)
                }
            }
        }
        'J' => {
            let body = &spec[1..];
            let (sep, rest) = body.split_once('/').unwrap_or((body, ""));
            let joined = val.into_list().join(sep);
            apply_spec_chain(FmtVal::Str(joined), rest)
        }
        'L' => {
            let body = &spec[1..];
            let mut parts = body.splitn(3, '/');
            let max_spec = parts.next().unwrap_or("0");
            let repl = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            let (is_bytes, num_s) = match max_spec.strip_prefix('b') {
                Some(n) => (true, n),
                None => (false, max_spec),
            };
            let maxlen: usize = num_s.trim().parse().unwrap_or(usize::MAX);
            let formatted = apply_spec_chain(val, rest);
            let measured = if is_bytes {
                formatted.len()
            } else {
                formatted.chars().count()
            };
            if measured <= maxlen {
                formatted
            } else {
                repl.to_string()
            }
        }
        'M' => {
            let body = &spec[1..];
            let (key, rest) = body.split_once('/').unwrap_or((body, ""));
            let mapped = map_lookup(val, key);
            apply_spec_chain(mapped, rest)
        }
        'O' => {
            let body = &spec[1..];
            let (offset, rest) = body.split_once('/').unwrap_or((body, ""));
            let shifted = shift_iso_offset(&val.into_string(), offset);
            apply_spec_chain(FmtVal::Str(shifted), rest)
        }
        'R' => {
            let body = &spec[1..];
            let mut parts = body.splitn(3, '/');
            let old = parts.next().unwrap_or("");
            let new = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            let replaced = val.into_string().replace(old, new);
            apply_spec_chain(FmtVal::Str(replaced), rest)
        }
        'S' => {
            let body = &spec[1..];
            let (args, rest) = body.split_once('/').unwrap_or((body, ""));
            let mut list = val.into_list();
            list.sort();
            if args.contains('d') || args.contains('r') {
                list.reverse();
            }
            apply_spec_chain(FmtVal::List(list), rest)
        }
        'X' => {
            let body = &spec[1..];
            let mut parts = body.splitn(3, '/');
            let lim_spec = parts.next().unwrap_or("0");
            let hint = parts.next().unwrap_or("");
            let rest = parts.next().unwrap_or("");
            let (is_bytes, num_s) = match lim_spec.strip_prefix('b') {
                Some(n) => (true, n),
                None => (false, lim_spec),
            };
            let limit: usize = num_s.trim().parse().unwrap_or(usize::MAX);
            let s = val.into_string();
            let limited = if is_bytes {
                limit_bytes(&s, limit, hint)
            } else {
                limit_chars(&s, limit, hint)
            };
            apply_spec_chain(FmtVal::Str(limited), rest)
        }
        _ => apply_spec(&val.into_string(), spec),
    }
}

fn limit_chars(s: &str, limit: usize, hint: &str) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= limit {
        return s.to_string();
    }
    let hint_len = hint.chars().count();
    let keep = limit.saturating_sub(hint_len);
    format!("{}{hint}", chars[..keep].iter().collect::<String>())
}

fn limit_bytes(s: &str, limit: usize, hint: &str) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    let mut keep = limit.saturating_sub(hint.len());
    while keep > 0 && !s.is_char_boundary(keep) {
        keep -= 1;
    }
    format!("{}{hint}", &s[..keep])
}

fn map_lookup(val: FmtVal, key: &str) -> FmtVal {
    let raw = val.as_str_cow();
    let trimmed = raw.trim();
    if trimmed.starts_with('[') || trimmed.starts_with('{') {
        match serde_json::from_str::<Value>(trimmed) {
            Ok(Value::Array(arr)) => {
                let out = arr
                    .iter()
                    .map(|el| {
                        el.get(key)
                            .map(json_val_to_string)
                            .unwrap_or_else(|| json_val_to_string(el))
                    })
                    .collect();
                return FmtVal::List(out);
            }
            Ok(Value::Object(obj)) => {
                if let Some(v) = obj.get(key) {
                    return FmtVal::Str(json_val_to_string(v));
                }
            }
            _ => {}
        }
    }
    FmtVal::Str(val.into_string())
}

fn apply_spec(value: &str, spec: &str) -> String {
    let chars: Vec<char> = spec.chars().collect();
    let mut fill = ' ';
    let mut align = '<';
    let mut idx = 0;

    if chars.len() >= 2 && matches!(chars[1], '<' | '>' | '^' | '=') && !chars[0].is_ascii_digit() {
        fill = chars[0];
        align = chars[1];
        idx = 2;
    } else if let Some(&c) = chars.first() {
        if matches!(c, '<' | '>' | '^' | '=') {
            align = c;
            idx = 1;
        } else if c == '0' && chars.len() >= 2 && chars[1].is_ascii_digit() {
            fill = '0';
            align = '>';
            idx = 1;
        }
    }

    if idx < chars.len()
        && chars[idx] == '0'
        && align == '>'
        && idx + 1 < chars.len()
        && chars[idx + 1].is_ascii_digit()
    {
        fill = '0';
        idx += 1;
    }

    // Skip any trailing type characters (d, s, f, ...) after the width.
    let width: usize = chars[idx..]
        .iter()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .parse()
        .unwrap_or(0);
    let len = value.chars().count();
    if width <= len {
        return value.to_string();
    }
    let pad = width - len;
    match align {
        '>' | '=' => format!("{}{}", fill.to_string().repeat(pad), value),
        '^' => {
            let left = pad / 2;
            let right = pad - left;
            format!(
                "{}{}{}",
                fill.to_string().repeat(left),
                value,
                fill.to_string().repeat(right)
            )
        }
        _ => format!("{}{}", value, fill.to_string().repeat(pad)),
    }
}

fn month_abbr_to_num(s: &str) -> Option<u32> {
    match s.to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn parse_with_strptime(raw: &str, fmt: &str) -> Option<String> {
    let mut year: i32 = 1970;
    let mut month: u32 = 1;
    let mut day: u32 = 1;
    let mut hour: u32 = 0;
    let mut minute: u32 = 0;
    let mut second: u32 = 0;

    let mut r = raw.trim();
    let fchars: Vec<char> = fmt.chars().collect();
    let mut fi = 0usize;
    while fi < fchars.len() {
        if fchars[fi] != '%' {
            let c = fchars[fi];
            if c.is_whitespace() {
                r = r.trim_start();
            } else {
                r = r.strip_prefix(c)?;
            }
            fi += 1;
            continue;
        }
        fi += 1;
        let code = *fchars.get(fi)?;
        fi += 1;
        match code {
            'Y' => {
                let d = take_digits(r, 4)?;
                year = d.0.parse().ok()?;
                r = d.1;
            }
            'y' => {
                let d = take_digits(r, 2)?;
                let y2: i32 = d.0.parse().ok()?;
                year = if y2 >= 69 { 1900 + y2 } else { 2000 + y2 };
                r = d.1;
            }
            'm' => {
                let d = take_digits(r, 2)?;
                month = d.0.parse().ok()?;
                r = d.1;
            }
            'd' => {
                let d = take_digits(r, 2)?;
                day = d.0.parse().ok()?;
                r = d.1;
            }
            'H' => {
                let d = take_digits(r, 2)?;
                hour = d.0.parse().ok()?;
                r = d.1;
            }
            'M' => {
                let d = take_digits(r, 2)?;
                minute = d.0.parse().ok()?;
                r = d.1;
            }
            'S' => {
                let d = take_digits(r, 2)?;
                second = d.0.parse().ok()?;
                r = d.1;
            }
            'b' | 'B' => {
                let end = r.find(|c: char| !c.is_ascii_alphabetic()).unwrap_or(r.len());
                month = month_abbr_to_num(&r[..end])?;
                r = &r[end..];
            }
            '%' => r = r.strip_prefix('%')?,
            _ => return None,
        }
    }
    Some(format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}"))
}

fn take_digits(s: &str, max_len: usize) -> Option<(&str, &str)> {
    let mut count = 0usize;
    for (idx, c) in s.char_indices() {
        if c.is_ascii_digit() && count < max_len {
            count += 1;
        } else {
            return (count > 0).then_some((&s[..idx], &s[idx..]));
        }
    }
    (count > 0).then_some((s, ""))
}

pub fn parse_datetime_to_iso(raw: &str, fmt: Option<&str>) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return String::new();
    }
    if let Some(parsed) = fmt.and_then(|f| parse_with_strptime(t, f)) {
        return parsed;
    }
    if let Some(ep) = t
        .chars()
        .all(|c| c.is_ascii_digit())
        .then(|| t.parse::<i64>().ok())
        .flatten()
    {
        return epoch_to_iso_string(ep);
    }
    for preset in [
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%Y-%m-%d",
        "%Y/%m/%d",
    ] {
        if let Some(parsed) = t
            .get(..preset.len().min(t.len()))
            .and_then(|prefix| parse_with_strptime(prefix, preset))
        {
            return parsed;
        }
    }
    if let Some(ep) = crate::http::http_date_to_epoch(t) {
        return epoch_to_iso_string(ep);
    }
    t.to_string()
}

fn iso_to_epoch(value: &str) -> Option<i64> {
    let iso = parse_datetime_to_iso(value, None);
    let year: i32 = iso.get(0..4)?.parse().ok()?;
    let month: u32 = iso.get(5..7)?.parse().ok()?;
    let day: u32 = iso.get(8..10)?.parse().ok()?;
    let hour: i64 = iso.get(11..13).and_then(|s| s.parse().ok()).unwrap_or(0);
    let min: i64 = iso.get(14..16).and_then(|s| s.parse().ok()).unwrap_or(0);
    let sec: i64 = iso.get(17..19).and_then(|s| s.parse().ok()).unwrap_or(0);
    Some(days_from_civil(year, month, day) * 86400 + hour * 3600 + min * 60 + sec)
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if m <= 2 { y + 1 } else { y };
    (yr as i32, m as u32, d as u32)
}

fn epoch_to_iso_string(epoch: i64) -> String {
    let days = epoch.div_euclid(86400);
    let rem = epoch.rem_euclid(86400);
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (y, m, d) = civil_from_days(days);
    format!("{y:04}-{m:02}-{d:02}T{hour:02}:{min:02}:{sec:02}")
}

fn shift_iso_offset(raw: &str, offset_spec: &str) -> String {
    let Some(base_epoch) = iso_to_epoch(raw) else {
        return raw.to_string();
    };
    let spec = offset_spec.trim();
    if spec.is_empty() || spec == "local" {
        return epoch_to_iso_string(base_epoch);
    }
    let (hours_s, mins_s) = spec.split_once(':').unwrap_or((spec, "0"));
    let hours: i64 = hours_s.parse().unwrap_or(0);
    let mins: i64 = mins_s.parse().unwrap_or(0);
    let delta = hours * 3600 + if hours >= 0 { mins * 60 } else { -mins * 60 };
    epoch_to_iso_string(base_epoch + delta)
}

fn eval_template_expr(expr: &str, fields: &BTreeMap<String, String>) -> FmtVal {
    let t = expr.trim();
    if t.is_empty() {
        return FmtVal::Str(String::new());
    }
    if let Some((lhs, rest)) = t.split_once(" if ") {
        if let Some((cond, rhs)) = rest.split_once(" else ") {
            let cond_ok = eval_expr(cond.trim(), fields)
                .unwrap_or_else(|_| eval_template_expr(cond.trim(), fields).is_truthy());
            return if cond_ok {
                eval_template_expr(lhs.trim(), fields)
            } else {
                eval_template_expr(rhs.trim(), fields)
            };
        }
    }
    let parts: Vec<&str> = t.split(" or ").collect();
    if parts.len() > 1 {
        for part in parts {
            let v = eval_template_expr(part, fields);
            if v.is_truthy() {
                return v;
            }
        }
        return FmtVal::Str(String::new());
    }
    if t.starts_with('\'') && t.ends_with('\'') && t.len() >= 2 {
        return FmtVal::Str(t[1..t.len() - 1].to_string());
    }
    if t.starts_with('"') && t.ends_with('"') && t.len() >= 2 {
        return FmtVal::Str(t[1..t.len() - 1].to_string());
    }
    if let Some(val) = resolve_single_field(t, fields) {
        return val;
    }
    if let Ok(b) = eval_expr(t, fields) {
        return FmtVal::Str(b.to_string());
    }
    FmtVal::Str(String::new())
}

fn render_fstring(tmpl: &str, fields: &BTreeMap<String, String>) -> String {
    let mut out = String::with_capacity(tmpl.len());
    let chars: Vec<char> = tmpl.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '{' => {
                if chars.get(i + 1) == Some(&'{') {
                    out.push('{');
                    i += 2;
                    continue;
                }
                let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == '}') else {
                    out.push('{');
                    i += 1;
                    continue;
                };
                let end = i + 1 + rel_end;
                let inner: String = chars[i + 1..end].iter().collect();
                let parsed = parse_expr(&inner);
                let mut val = eval_template_expr(parsed.chain, fields);
                for conv in parsed.conversions {
                    val = apply_conversion(val, conv);
                }
                let piece = match parsed.spec {
                    Some(s) => apply_spec_chain(val, s),
                    None => val.into_string(),
                };
                out.push_str(&piece);
                i = end + 1;
            }
            '}' => {
                if chars.get(i + 1) == Some(&'}') {
                    i += 2;
                } else {
                    i += 1;
                }
                out.push('}');
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out
}

fn eval_jinja_expr(expr: &str, fields: &BTreeMap<String, String>) -> String {
    let segments = split_outside_quotes_and_brackets(expr.trim(), '|');
    let mut val = eval_template_expr(segments.first().copied().unwrap_or(""), fields);
    for raw_filter in segments.into_iter().skip(1) {
        let flt = raw_filter.trim();
        let (fname, farg) = match flt.split_once('(') {
            Some((name, rest)) => (name.trim(), rest.trim_end_matches(')').trim()),
            None => (flt, ""),
        };
        let unquoted = farg.trim_matches(&['\'', '"'][..]);
        val = match fname {
            "lower" => apply_conversion(val, 'l'),
            "upper" => apply_conversion(val, 'u'),
            "capitalize" => apply_conversion(val, 'c'),
            "title" => apply_conversion(val, 't'),
            "trim" | "strip" => FmtVal::Str(val.into_string().trim().to_string()),
            "length" => apply_conversion(val, 'n'),
            "slugify" => apply_conversion(val, 'g'),
            "tojson" | "json" => apply_conversion(val, 'j'),
            "default" => {
                if val.is_truthy() {
                    val
                } else {
                    FmtVal::Str(unquoted.to_string())
                }
            }
            "join" => FmtVal::Str(val.into_list().join(unquoted)),
            "replace" => {
                let mut parts = farg.splitn(2, ',');
                let old = parts.next().unwrap_or("").trim().trim_matches(&['\'', '"'][..]);
                let new = parts.next().unwrap_or("").trim().trim_matches(&['\'', '"'][..]);
                FmtVal::Str(val.into_string().replace(old, new))
            }
            _ => val,
        };
    }
    val.into_string()
}

fn render_jinja(tmpl: &str, fields: &BTreeMap<String, String>) -> String {
    let mut out = String::new();
    let mut rest = tmpl;
    while !rest.is_empty() {
        let next_expr = rest.find("{{");
        let next_stmt = rest.find("{%");
        let is_expr_next = match (next_expr, next_stmt) {
            (None, None) => {
                out.push_str(rest);
                break;
            }
            (Some(_), None) => true,
            (Some(ep), Some(sp)) => ep < sp,
            (None, Some(_)) => false,
        };
        if is_expr_next {
            let ep = next_expr.unwrap_or(0);
            out.push_str(&rest[..ep]);
            let after = &rest[ep + 2..];
            let Some(end) = after.find("}}") else {
                out.push_str(&rest[ep..]);
                break;
            };
            out.push_str(&eval_jinja_expr(&after[..end], fields));
            rest = &after[end + 2..];
        } else {
            let sp = next_stmt.unwrap_or(0);
            out.push_str(&rest[..sp]);
            let after = &rest[sp + 2..];
            let Some(end) = after.find("%}") else {
                out.push_str(&rest[sp..]);
                break;
            };
            let tag = after[..end].trim();
            let mut body = &after[end + 2..];
            if let Some(cond_str) = tag.strip_prefix("if ") {
                let Some((block_true, block_false, remaining)) = split_jinja_if_block(body) else {
                    rest = body;
                    continue;
                };
                let cond_ok = eval_expr(cond_str.trim(), fields)
                    .unwrap_or_else(|_| eval_template_expr(cond_str.trim(), fields).is_truthy());
                if cond_ok {
                    out.push_str(&render_jinja(block_true, fields));
                } else if let Some(fb) = block_false {
                    out.push_str(&render_jinja(fb, fields));
                }
                body = remaining;
            } else if let Some((var, list_expr)) =
                tag.strip_prefix("for ").and_then(|s| s.split_once(" in "))
            {
                if let Some((loop_body, remaining)) = split_jinja_end(body, "endfor") {
                    let var = var.trim();
                    let items = eval_template_expr(list_expr.trim(), fields).into_list();
                    for item in items {
                        let mut sub_fields = fields.clone();
                        sub_fields.insert(var.to_string(), item);
                        out.push_str(&render_jinja(loop_body, &sub_fields));
                    }
                    body = remaining;
                }
            }
            rest = body;
        }
    }
    out
}

fn split_jinja_if_block(body: &str) -> Option<(&str, Option<&str>, &str)> {
    let end_pos = body.find("{% endif %}")?;
    let inner = &body[..end_pos];
    let after = &body[end_pos + "{% endif %}".len()..];
    if let Some(else_pos) = inner.find("{% else %}") {
        Some((
            &inner[..else_pos],
            Some(&inner[else_pos + "{% else %}".len()..]),
            after,
        ))
    } else {
        Some((inner, None, after))
    }
}

fn split_jinja_end<'a>(body: &'a str, end_kw: &str) -> Option<(&'a str, &'a str)> {
    let marker = format!("{{% {end_kw} %}}");
    let pos = body.find(&marker)?;
    Some((&body[..pos], &body[pos + marker.len()..]))
}

/// Format an ISO-8601-like timestamp (`2026-12-16T10:11:12...+01:00`) with a
/// strftime-style pattern. Unknown or missing components render as `00`/empty.
pub fn format_date(value: &str, pattern: &str) -> String {
    let normalized = parse_datetime_to_iso(value, None);
    let src = if normalized.is_empty() { value } else { &normalized };
    let year = src.get(0..4).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    let month = src.get(5..7).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let day = src.get(8..10).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let hour = src.get(11..13).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let minute = src.get(14..16).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let second = src.get(17..19).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);

    const MONTHS_FULL: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    const MONTHS_ABBR: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const WEEKDAYS: [&str; 7] = [
        "Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday",
    ];

    let weekday = {
        let days = days_from_civil(year, month.max(1), day.max(1));
        let idx = (days + 4).rem_euclid(7);
        WEEKDAYS[idx as usize]
    };

    let mut out = String::new();
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('Y') => out.push_str(&format!("{year:04}")),
            Some('y') => out.push_str(&format!("{:02}", year.rem_euclid(100))),
            Some('m') => out.push_str(&format!("{month:02}")),
            Some('d') => out.push_str(&format!("{day:02}")),
            Some('H') => out.push_str(&format!("{hour:02}")),
            Some('M') => out.push_str(&format!("{minute:02}")),
            Some('S') => out.push_str(&format!("{second:02}")),
            Some('B') => out.push_str(if (1..=12).contains(&month) {
                MONTHS_FULL[(month - 1) as usize]
            } else {
                ""
            }),
            Some('b') => out.push_str(if (1..=12).contains(&month) {
                MONTHS_ABBR[(month - 1) as usize]
            } else {
                ""
            }),
            Some('A') => out.push_str(weekday),
            Some('a') => out.push_str(&weekday[..3.min(weekday.len())]),
            Some('p') => out.push_str(if hour < 12 { "AM" } else { "PM" }),
            Some('%') => out.push('%'),
            Some(other) => {
                out.push('%');
                out.push(other);
            }
            None => out.push('%'),
        }
    }
    out
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Hinnant's algorithm).
pub fn days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y_adj = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as u64;
    let mp = ((m + 9) % 12) as u64;
    let doy = (153 * mp + 2) / 5 + d as u64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe as i64 - 719468
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        m.insert("category".into(), "test".into());
        m.insert("filename".into(), "abc".into());
        m.insert("extension".into(), "jpg".into());
        m.insert("num".into(), "7".into());
        m.insert("name".into(), "Hello WORLD".into());
        m.insert("created".into(), "2026-12-16T10:11:12+01:00".into());
        m.insert("tags".into(), r#"["zeta","alpha","beta"]"#.into());
        m.insert("html".into(), "<p>Hello &amp; <b>World</b></p>".into());
        m.insert("lang".into(), "ja".into());
        m
    }

    #[test]
    fn renders_basic_fields() {
        assert_eq!(render("{category}/{filename}.{extension}", &fields()), "test/abc.jpg");
    }

    #[test]
    fn renders_padding_and_slicing() {
        assert_eq!(render("{num:>03}", &fields()), "007");
        assert_eq!(render("{num:03}", &fields()), "007");
        assert_eq!(render("{num:>4}", &fields()), "   7");
        assert_eq!(render("{num:<4}", &fields()), "7   ");
        assert_eq!(render("{created[:10]}", &fields()), "2026-12-16");
        assert_eq!(render("{created[0:4]}", &fields()), "2026");
        assert_eq!(render("{filename[-2:]}", &fields()), "bc");
        assert_eq!(render("{tags[1]}", &fields()), "alpha");
        assert_eq!(render("{missing|num}", &fields()), "7");
        assert_eq!(render("{missing|'fallback'}", &fields()), "fallback");
    }

    #[test]
    fn renders_conversions() {
        assert_eq!(render("{name!l}", &fields()), "hello world");
        assert_eq!(render("{name!u}", &fields()), "HELLO WORLD");
        assert_eq!(render("{name!c}", &fields()), "Hello world");
        assert_eq!(render("{name!t}", &fields()), "Hello World");
        assert_eq!(render("{name!C}", &fields()), "Hello World");
        assert_eq!(render("{name!r}", &fields()), "'Hello WORLD'");
        assert_eq!(render("{html!H}", &fields()), "Hello & World");
        assert_eq!(render("{lang!L}", &fields()), "Japanese");
        assert_eq!(render("{name!g}", &fields()), "hello-world");
        assert_eq!(render("{tags!n}", &fields()), "3");
        assert_eq!(render("{name!q}", &fields()), "Hello%20WORLD");
        assert_eq!(render("{name!q!Q}", &fields()), "Hello WORLD");
    }

    #[test]
    fn renders_extended_specifiers() {
        assert_eq!(render("{num:?[/]/}", &fields()), "[7]");
        assert_eq!(render("{missing:?[/]/}", &fields()), "");
        assert_eq!(render("{name:L5/long/}", &fields()), "long");
        assert_eq!(render("{filename:L5/long/}", &fields()), "abc");
        assert_eq!(render("{tags:S/:J - /}", &fields()), "alpha - beta - zeta");
        assert_eq!(render("{name:R /_/}", &fields()), "Hello_WORLD");
        assert_eq!(render("{num:A+3/>03}", &fields()), "010");
        assert_eq!(render("{name:X6/.../}", &fields()), "Hel...");
        assert_eq!(render("{created:O+02:00/%H:%M}", &fields()), "12:11");
    }

    #[test]
    fn renders_special_formatters() {
        assert_eq!(
            render("\x0cE 'ok' if num == 7 else 'no'", &fields()),
            "ok"
        );
        assert_eq!(
            render("\x0cF {category}_{num:>03}", &fields()),
            "test_007"
        );
        assert_eq!(
            render("\x0cJ {{ name | lower }}{% if num == 7 %}_{{ num }}{% endif %}", &fields()),
            "hello world_7"
        );
    }

    #[test]
    fn renders_date_formats() {
        assert_eq!(render("{created:%Y-%m-%d}", &fields()), "2026-12-16");
        assert_eq!(render("{created:%d %b %Y %H:%M}", &fields()), "16 Dec 2026 10:11");
        assert_eq!(render("{created:%A}", &fields()), "Wednesday");
        assert_eq!(render("{created:%p}", &fields()), "AM");
        assert_eq!(render("{created!T!d:[:10]}", &fields()), "2026-12-16");
    }

    #[test]
    fn missing_fields_are_empty_and_braces_escape() {
        assert_eq!(render("{{x}}-{nope}-}}", &fields()), "{x}--}");
        assert_eq!(
            render_with_default("{missing}-{name}", &fields(), Some("None")),
            "None-Hello WORLD"
        );
        assert_eq!(apply_conversions("lg", "Hello World!"), "hello-world");
    }
}
