use std::collections::BTreeMap;

/// Render a simplified Python-like format string.
///
/// Supported syntax:
/// - `{field}`, `{field:spec}` (alignment/fill/width: `>5`, `<5`, `^5`, `0N`, `>0N`)
/// - `{field[start:end]}` character slicing
/// - `{{` and `}}` escapes
/// Missing fields render as an empty string.
pub fn render(template: &str, fields: &BTreeMap<String, String>) -> String {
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
                out.push_str(&render_field(&expr, fields));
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

struct FieldExpr<'a> {
    key: &'a str,
    slice: Option<&'a str>,
    spec: Option<&'a str>,
}

fn parse_expr(expr: &str) -> FieldExpr<'_> {
    let bytes = expr.as_bytes();
    let mut key_end = bytes.len();
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(b, b'[' | b':' | b'!') {
            key_end = idx;
            break;
        }
    }
    let key = expr[..key_end].trim();
    let mut rest = &expr[key_end..];
    let mut slice = None;
    if let Some(after_open) = rest.strip_prefix('[') {
        if let Some(close) = after_open.find(']') {
            slice = Some(&after_open[..close]);
            rest = &after_open[close + 1..];
        } else {
            rest = "";
        }
    }
    if let Some(after_bang) = rest.strip_prefix('!') {
        // Skip conversion character (`!r`, `!s`, `!a`).
        rest = if after_bang.is_empty() { "" } else { &after_bang[1..] };
    }
    let spec = rest.strip_prefix(':');
    FieldExpr { key, slice, spec }
}

fn render_field(expr: &str, fields: &BTreeMap<String, String>) -> String {
    let parsed = parse_expr(expr);
    let Some(value) = fields.get(parsed.key) else {
        return String::new();
    };
    let mut value = match parsed.slice {
        Some(range) => apply_slice(value, range),
        None => value.clone(),
    };
    if let Some(spec) = parsed.spec {
        value = apply_spec(&value, spec);
    }
    value
}

fn apply_slice(value: &str, range: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let (start_s, end_s) = range.split_once(':').unwrap_or((range, ""));
    let start = start_s.parse::<usize>().unwrap_or(0).min(chars.len());
    let end = if end_s.is_empty() {
        chars.len()
    } else {
        end_s.parse::<usize>().unwrap_or(chars.len()).min(chars.len())
    };
    if start >= end {
        return String::new();
    }
    chars[start..end].iter().collect()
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

    if idx < chars.len() && chars[idx] == '0' && align == '>' && idx + 1 < chars.len() && chars[idx + 1].is_ascii_digit()
    {
        fill = '0';
        idx += 1;
    }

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

#[cfg(test)]
mod tests {
    use super::*;

    fn fields() -> BTreeMap<String, String> {
        let mut m = BTreeMap::new();
        m.insert("category".into(), "test".into());
        m.insert("filename".into(), "abc".into());
        m.insert("extension".into(), "jpg".into());
        m.insert("num".into(), "7".into());
        m.insert("created".into(), "2026-12-16T10:11:12Z".into());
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
    }

    #[test]
    fn missing_fields_are_empty_and_braces_escape() {
        assert_eq!(render("{{x}}-{nope}-}}", &fields()), "{x}--}");
    }
}
