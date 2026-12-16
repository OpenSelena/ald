use std::collections::BTreeMap;

/// Render a Python-like format string.
///
/// Supported syntax:
/// - `{field}`, `{field:spec}` (alignment/fill/width: `>5`, `<5`, `^5`, `0N`, `>0N`)
/// - `{field[start:end]}` slicing, including negative indexes
/// - `{field!l|!u|!c|!t|!s|!r|!a}` conversions (lower/upper/capitalize/title/str/repr/ascii)
/// - `{field:%Y-%m-%d %H:%M:%S}` date formatting for ISO timestamps
/// - `{{` and `}}` escapes
///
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
    conversion: Option<char>,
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
    let mut conversion = None;
    if let Some(after_bang) = rest.strip_prefix('!') {
        let mut chars = after_bang.chars();
        if let Some(c) = chars.next() {
            conversion = Some(c);
            rest = &after_bang[c.len_utf8()..];
        }
    }
    let spec = rest.strip_prefix(':');
    FieldExpr {
        key,
        slice,
        conversion,
        spec,
    }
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
    if let Some(conv) = parsed.conversion {
        value = apply_conversion(&value, conv);
    }
    if let Some(spec) = parsed.spec {
        if spec.starts_with('%') {
            value = format_date(&value, spec);
        } else {
            value = apply_spec(&value, spec);
        }
    }
    value
}

fn apply_slice(value: &str, range: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let len = chars.len() as isize;
    let (start_s, end_s) = range.split_once(':').unwrap_or((range, ""));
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
    let start = resolve(start_s, 0);
    let end = resolve(end_s, len);
    if start >= end {
        return String::new();
    }
    chars[start..end].iter().collect()
}

fn apply_conversion(value: &str, conv: char) -> String {
    match conv {
        'l' => value.to_lowercase(),
        'u' => value.to_uppercase(),
        'c' => {
            let mut chars = value.chars();
            match chars.next() {
                Some(first) => {
                    first.to_uppercase().collect::<String>()
                        + &chars.as_str().to_lowercase()
                }
                None => String::new(),
            }
        }
        't' => value
            .split_whitespace()
            .map(|word| {
                let mut chars = word.chars();
                match chars.next() {
                    Some(first) => {
                        first.to_uppercase().collect::<String>()
                            + &chars.as_str().to_lowercase()
                    }
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
        'r' | 'a' => format!("'{value}'"),
        _ => value.to_string(),
    }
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

    if idx < chars.len() && chars[idx] == '0' && align == '>' && idx + 1 < chars.len() && chars[idx + 1].is_ascii_digit() {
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

/// Format an ISO-8601-like timestamp (`2026-12-16T10:11:12...+01:00`) with a
/// strftime-style pattern. Unknown or missing components render as `00`/empty.
pub fn format_date(value: &str, pattern: &str) -> String {
    let year = value.get(0..4).and_then(|s| s.parse::<i32>().ok()).unwrap_or(0);
    let month = value.get(5..7).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let day = value.get(8..10).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let hour = value.get(11..13).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let minute = value.get(14..16).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let second = value.get(17..19).and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);

    const MONTHS_FULL: [&str; 12] = [
        "January", "February", "March", "April", "May", "June", "July", "August", "September",
        "October", "November", "December",
    ];
    const MONTHS_ABBR: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    const WEEKDAYS: [&str; 7] = ["Sunday", "Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday"];

    let weekday = {
        let days = days_from_civil(year, month.max(1), day.max(1));
        // 1970-01-01 was a Thursday (index 4 with Sunday=0).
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
            Some('B') => out.push_str(if (1..=12).contains(&month) { MONTHS_FULL[(month - 1) as usize] } else { "" }),
            Some('b') => out.push_str(if (1..=12).contains(&month) { MONTHS_ABBR[(month - 1) as usize] } else { "" }),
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
    }

    #[test]
    fn renders_conversions() {
        assert_eq!(render("{name!l}", &fields()), "hello world");
        assert_eq!(render("{name!u}", &fields()), "HELLO WORLD");
        assert_eq!(render("{name!c}", &fields()), "Hello world");
        assert_eq!(render("{name!t}", &fields()), "Hello World");
        assert_eq!(render("{name!r}", &fields()), "'Hello WORLD'");
    }

    #[test]
    fn renders_date_formats() {
        assert_eq!(render("{created:%Y-%m-%d}", &fields()), "2026-12-16");
        assert_eq!(render("{created:%d %b %Y %H:%M}", &fields()), "16 Dec 2026 10:11");
        assert_eq!(render("{created:%A}", &fields()), "Wednesday");
        assert_eq!(render("{created:%p}", &fields()), "AM");
    }

    #[test]
    fn missing_fields_are_empty_and_braces_escape() {
        assert_eq!(render("{{x}}-{nope}-}}", &fields()), "{x}--}");
    }
}
