use anyhow::{anyhow, Result};
use regex::Regex;
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RangeSpec {
    pub start: usize, // 1-based inclusive
    pub stop: usize,  // 1-based exclusive (usize::MAX for open-ended)
    pub step: usize,
}

impl RangeSpec {
    pub fn contains(&self, idx: usize) -> bool {
        if idx < self.start || idx >= self.stop {
            return false;
        }
        (idx - self.start).is_multiple_of(self.step)
    }
}

/// Parse a `gallery-dl` integer range string such as `"1-5"`, `"-3,5,10-"`, or `"1:10:2"`.
pub fn parse_range(spec: &str) -> Result<Vec<RangeSpec>> {
    let mut out = Vec::new();
    for raw_group in spec.split(',') {
        let group = raw_group.trim();
        if group.is_empty() {
            continue;
        }
        if let Some((start_s, rest)) = group.split_once(':') {
            let (stop_s, step_s) = match rest.split_once(':') {
                Some((st, sp)) => (st, sp),
                None => (rest, ""),
            };
            let start = if start_s.trim().is_empty() {
                1
            } else {
                start_s
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| anyhow!("invalid range start: {group}"))?
                    .max(1)
            };
            let stop = if stop_s.trim().is_empty() {
                usize::MAX
            } else {
                stop_s
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| anyhow!("invalid range stop: {group}"))?
            };
            let step = if step_s.trim().is_empty() {
                1
            } else {
                step_s
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| anyhow!("invalid range step: {group}"))?
            };
            if step == 0 {
                return Err(anyhow!("range step cannot be zero: {group}"));
            }
            out.push(RangeSpec { start, stop, step });
        } else if let Some((start_s, stop_s)) = group.split_once('-') {
            let start = if start_s.trim().is_empty() {
                1
            } else {
                start_s
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| anyhow!("invalid range start: {group}"))?
                    .max(1)
            };
            let stop = if stop_s.trim().is_empty() {
                usize::MAX
            } else {
                stop_s
                    .trim()
                    .parse::<usize>()
                    .map_err(|_| anyhow!("invalid range stop: {group}"))?
                    .saturating_add(1)
            };
            out.push(RangeSpec {
                start,
                stop,
                step: 1,
            });
        } else {
            let val = group
                .parse::<usize>()
                .map_err(|_| anyhow!("invalid range item: {group}"))?;
            out.push(RangeSpec {
                start: val,
                stop: val.saturating_add(1),
                step: 1,
            });
        }
    }
    Ok(out)
}

/// Parse byte counts with SI / IEC suffixes (e.g. `"500"`, `"10k"`, `"2.5MiB"`, `"1G"`).
pub fn parse_bytes(spec: &str) -> Result<u64> {
    let trimmed = spec.trim();
    if trimmed.is_empty() {
        return Err(anyhow!("empty byte size"));
    }
    let split_idx = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .unwrap_or(trimmed.len());
    let (num_str, suffix_raw) = trimmed.split_at(split_idx);
    let num: f64 = num_str
        .parse()
        .map_err(|_| anyhow!("invalid size number: {spec}"))?;
    if !num.is_finite() || num < 0.0 {
        return Err(anyhow!("invalid size: {spec}"));
    }
    let suffix = suffix_raw.trim().to_ascii_lowercase();
    let mul: f64 = match suffix.as_str() {
        "" | "b" => 1.0,
        "k" | "kb" => 1_000.0,
        "ki" | "kib" => 1_024.0,
        "m" | "mb" => 1_000_000.0,
        "mi" | "mib" => 1_048_576.0,
        "g" | "gb" => 1_000_000_000.0,
        "gi" | "gib" => 1_073_741_824.0,
        "t" | "tb" => 1_000_000_000_000.0,
        "ti" | "tib" => 1_099_511_627_776.0,
        _ => return Err(anyhow!("unknown size suffix: {suffix_raw}")),
    };
    Ok((num * mul).round() as u64)
}

/// Parse duration string like `"1.5"`, `"500ms"`, `"2s"`, `"1-3"` (returns `(min_ms, max_ms)`).
pub fn parse_sleep_range(spec: &str) -> Result<(u64, u64)> {
    let trimmed = spec.trim();
    if let Some((a, b)) = trimmed.split_once('-') {
        let min_s = parse_single_secs(a)?;
        let max_s = parse_single_secs(b)?;
        let lo = (min_s * 1000.0).round() as u64;
        let hi = (max_s * 1000.0).round() as u64;
        Ok((lo.min(hi), lo.max(hi)))
    } else {
        let ms = (parse_single_secs(trimmed)? * 1000.0).round() as u64;
        Ok((ms, ms))
    }
}

#[derive(Debug, Clone)]
pub enum RetrySleepMode {
    Fixed((u64, u64)),
    Linear {
        base_ms: (u64, u64),
        start_ms: u64,
        max_ms: u64,
    },
    Exponential {
        base_factor: f64,
        value_ms: (u64, u64),
        start_ms: u64,
        max_ms: u64,
    },
}

impl RetrySleepMode {
    pub fn parse(spec: &str) -> Result<Self> {
        let trimmed = spec.trim();
        let Some((lhs, rhs)) = trimmed.split_once('=') else {
            return Ok(Self::Fixed(parse_sleep_range(trimmed)?));
        };
        let value_ms = parse_sleep_range(rhs)?;
        let (kind, args) = lhs.split_once(':').unwrap_or((lhs, ""));
        if "exponential".starts_with(kind.trim()) {
            let mut parts = args.split(':');
            let factor = parts
                .next()
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(2.0);
            let start_ms = parts
                .next()
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<f64>().ok())
                .map(|s| (s * 1000.0).round() as u64)
                .unwrap_or(0);
            let max_ms = parts
                .next()
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<f64>().ok())
                .map(|s| (s * 1000.0).round() as u64)
                .unwrap_or(3_600_000);
            return Ok(Self::Exponential {
                base_factor: factor,
                value_ms,
                start_ms,
                max_ms,
            });
        }
        if "linear".starts_with(kind.trim()) {
            let mut parts = args.split(':');
            let start_ms = parts
                .next()
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<f64>().ok())
                .map(|s| (s * 1000.0).round() as u64)
                .unwrap_or(0);
            let max_ms = parts
                .next()
                .filter(|s| !s.is_empty())
                .and_then(|s| s.parse::<f64>().ok())
                .map(|s| (s * 1000.0).round() as u64)
                .unwrap_or(3_600_000);
            return Ok(Self::Linear {
                base_ms: value_ms,
                start_ms,
                max_ms,
            });
        }
        Err(anyhow!("invalid duration type: {kind}"))
    }

    pub fn delay_ms(&self, attempt_one_based: u32) -> u64 {
        let pick = |(lo, hi): (u64, u64)| if lo >= hi { lo } else { lo + (hi - lo) / 2 };
        let n = attempt_one_based.max(1) as f64;
        match self {
            Self::Fixed(r) => pick(*r),
            Self::Linear {
                base_ms,
                start_ms,
                max_ms,
            } => {
                let raw = start_ms.saturating_add((pick(*base_ms) as f64 * n).round() as u64);
                raw.min(*max_ms)
            }
            Self::Exponential {
                base_factor,
                value_ms,
                start_ms,
                max_ms,
            } => {
                let mult = base_factor.powf(n - 1.0);
                let scaled = (pick(*value_ms) as f64 * mult).round() as u64;
                start_ms.saturating_add(scaled).min(*max_ms)
            }
        }
    }
}

fn parse_single_secs(s: &str) -> Result<f64> {
    let t = s.trim();
    if let Some(ms) = t.strip_suffix("ms") {
        let v: f64 = ms.trim().parse().map_err(|_| anyhow!("invalid duration: {s}"))?;
        return Ok(v.max(0.0) / 1000.0);
    }
    let clean = t.strip_suffix('s').unwrap_or(t).trim();
    let v: f64 = clean.parse().map_err(|_| anyhow!("invalid duration: {s}"))?;
    if !v.is_finite() || v < 0.0 {
        return Err(anyhow!("invalid duration: {s}"));
    }
    Ok(v)
}

#[derive(Debug, Clone)]
pub struct PathSanitizer {
    restrict: RestrictMode,
    replace: String,
    remove_controls: bool,
    strip_chars: String,
    extension_map: BTreeMap<String, String>,
    path_convert: Option<String>,
    pub path_extended: bool,
}

#[derive(Debug, Clone)]
pub enum RestrictMode {
    None,
    Chars(String),
    Map(BTreeMap<char, String>),
    Ascii,
    AsciiPlus,
    Regex(String),
}

impl Default for PathSanitizer {
    fn default() -> Self {
        Self::new("auto", "_", "\x00-\x1f\x7f", "auto", None)
    }
}

impl PathSanitizer {
    pub fn new(
        restrict: &str,
        replace: &str,
        remove: &str,
        strip: &str,
        custom_ext_map: Option<BTreeMap<String, String>>,
    ) -> Self {
        let is_windows = cfg!(windows);
        let restrict_mode = match restrict {
            "auto" => {
                if is_windows {
                    RestrictMode::Chars("\\|/<>:\"?*".into())
                } else {
                    RestrictMode::Chars("/".into())
                }
            }
            "unix" => RestrictMode::Chars("/".into()),
            "windows" => RestrictMode::Chars("\\|/<>:\"?*".into()),
            "windows+" => RestrictMode::Map(BTreeMap::from([
                ('\\', "⧹".into()),
                ('|', "｜".into()),
                ('/', "⧸".into()),
                ('<', "＜".into()),
                ('>', "＞".into()),
                (':', "：".into()),
                ('"', "＂".into()),
                ('?', "？".into()),
                ('*', "＊".into()),
            ])),
            "ascii" => RestrictMode::Ascii,
            "ascii+" => RestrictMode::AsciiPlus,
            "" | "none" => RestrictMode::None,
            custom => {
                if let Some(pat) = custom.strip_prefix("re:") {
                    RestrictMode::Regex(pat.into())
                } else {
                    RestrictMode::Chars(custom.into())
                }
            }
        };

        let strip_chars = match strip {
            "auto" => if is_windows { ". ".into() } else { String::new() },
            "unix" => String::new(),
            "windows" => ". ".into(),
            other => other.into(),
        };

        let extension_map = custom_ext_map.unwrap_or_else(|| {
            BTreeMap::from([
                ("jpeg".into(), "jpg".into()),
                ("jpe".into(), "jpg".into()),
                ("jfif".into(), "jpg".into()),
                ("jif".into(), "jpg".into()),
                ("jfi".into(), "jpg".into()),
            ])
        });

        Self {
            restrict: restrict_mode,
            replace: replace.to_string(),
            remove_controls: !remove.is_empty(),
            strip_chars,
            extension_map,
            path_convert: None,
            path_extended: true,
        }
    }

    pub fn with_convert_and_extended(
        mut self,
        convert: Option<&str>,
        path_extended: bool,
    ) -> Self {
        self.path_convert = convert
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        self.path_extended = path_extended;
        self
    }

    pub fn with_restrict_map(mut self, map: BTreeMap<char, String>) -> Self {
        self.restrict = RestrictMode::Map(map);
        self
    }

    pub fn finalize_dir(&self, dir: &std::path::Path) -> std::path::PathBuf {
        if !cfg!(windows) || !self.path_extended {
            return dir.to_path_buf();
        }
        let abs = if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(dir))
                .unwrap_or_else(|_| dir.to_path_buf())
        };
        std::path::PathBuf::from(extend_windows_path(&abs.to_string_lossy()))
    }

    pub fn clean_segment(&self, raw: &str) -> String {
        let s = self.clean_chars(raw);
        if let Some(ref conv) = self.path_convert {
            crate::template::apply_conversions(conv, &s)
        } else {
            s
        }
    }

    pub fn clean_chars(&self, raw: &str) -> String {
        let mut s = raw.to_string();
        if self.remove_controls {
            s.retain(|c| !c.is_control() && c != '\x7f');
        }
        s = match &self.restrict {
            RestrictMode::None => s,
            RestrictMode::Chars(bad) => {
                let mut out = String::with_capacity(s.len());
                for ch in s.chars() {
                    if bad.contains(ch) {
                        out.push_str(&self.replace);
                    } else {
                        out.push(ch);
                    }
                }
                out
            }
            RestrictMode::Map(map) => {
                let mut out = String::with_capacity(s.len());
                for ch in s.chars() {
                    if let Some(repl) = map.get(&ch) {
                        out.push_str(repl);
                    } else {
                        out.push(ch);
                    }
                }
                out
            }
            RestrictMode::Ascii => {
                let mut out = String::with_capacity(s.len());
                for ch in s.chars() {
                    if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '.') {
                        out.push(ch);
                    } else {
                        out.push_str(&self.replace);
                    }
                }
                out
            }
            RestrictMode::AsciiPlus => {
                let mut out = String::with_capacity(s.len());
                for ch in s.chars() {
                    if matches!(
                        ch,
                        '0'..='9'
                            | '@'..='['
                            | ']'..='{'
                            | ' '
                            | '#'..=')'
                            | '+'..='.'
                            | ';'
                            | '='
                            | '!'
                            | '}'
                            | '~'
                    ) {
                        out.push(ch);
                    } else {
                        out.push_str(&self.replace);
                    }
                }
                out
            }
            RestrictMode::Regex(pat) => Regex::new(pat)
                .map(|re| re.replace_all(&s, self.replace.as_str()).into_owned())
                .unwrap_or(s),
        };
        if !self.strip_chars.is_empty() {
            s = s
                .trim_end_matches(|c| self.strip_chars.contains(c))
                .to_string();
        }
        if s == "." || s == ".." {
            s = format!("{s}{}", self.replace);
        }
        s
    }

    pub fn map_extension(&self, ext: &str) -> String {
        let lower = ext.to_ascii_lowercase();
        self.extension_map
            .get(&lower)
            .cloned()
            .unwrap_or(lower)
    }

    pub fn sanitize_fields(&self, fields: &BTreeMap<String, String>) -> BTreeMap<String, String> {
        let mut cleaned = BTreeMap::new();
        for (k, v) in fields {
            if k == "extension" {
                cleaned.insert(k.clone(), self.clean_chars(&self.map_extension(v)));
            } else if k.starts_with('_') {
                cleaned.insert(k.clone(), v.clone());
            } else {
                cleaned.insert(k.clone(), self.clean_chars(v));
            }
        }
        cleaned
    }
}

/// Prefix a Windows path with `\\?\` or `\\?\UNC\` (`path-extended`).
pub fn extend_windows_path(raw: &str) -> String {
    if raw.starts_with(r"\\?\") {
        raw.to_string()
    } else if let Some(unc) = raw.strip_prefix(r"\\") {
        format!(r"\\?\UNC\{unc}")
    } else {
        format!(r"\\?\{raw}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ranges_upstream_style() {
        let r = parse_range("-2,4,6-8,10-").unwrap();
        let matched: Vec<usize> = (1..=12)
            .filter(|&i| r.iter().any(|spec| spec.contains(i)))
            .collect();
        assert_eq!(matched, vec![1, 2, 4, 6, 7, 8, 10, 11, 12]);

        let stepped = parse_range("1:8:2").unwrap();
        let s_matched: Vec<usize> = (1..=10)
            .filter(|&i| stepped.iter().any(|spec| spec.contains(i)))
            .collect();
        assert_eq!(s_matched, vec![1, 3, 5, 7]);
    }

    #[test]
    fn parses_byte_sizes_and_sleeps() {
        assert_eq!(parse_bytes("512").unwrap(), 512);
        assert_eq!(parse_bytes("10k").unwrap(), 10_000);
        assert_eq!(parse_bytes("2KiB").unwrap(), 2_048);
        assert_eq!(parse_bytes("1.5MiB").unwrap(), 1_572_864);
        assert_eq!(parse_sleep_range("500ms").unwrap(), (500, 500));
        assert_eq!(parse_sleep_range("1-2.5").unwrap(), (1000, 2500));

        let exp = RetrySleepMode::parse("exponential:2:1:30=1").unwrap();
        assert_eq!(exp.delay_ms(1), 2000);
        assert_eq!(exp.delay_ms(2), 3000);
        let lin = RetrySleepMode::parse("linear:1:10=2").unwrap();
        assert_eq!(lin.delay_ms(1), 3000);
        assert_eq!(lin.delay_ms(10), 10_000);
    }

    #[test]
    fn sanitizes_path_segments_and_extensions() {
        let win = PathSanitizer::new("windows", "_", "\x00-\x1f", "windows", None);
        assert_eq!(win.clean_segment("a/b:c*d? . "), "a_b_c_d_");

        let plus = PathSanitizer::new("windows+", "_", "", "unix", None);
        assert_eq!(plus.clean_segment("1/2:3"), "1⧸2：3");
        assert_eq!(plus.map_extension("JPEG"), "jpg");

        let ascii = PathSanitizer::new("ascii", "-", "", "unix", None);
        assert_eq!(ascii.clean_segment("日本語 test_1.png"), "----test_1.png");

        let ascii_plus = PathSanitizer::new("ascii+", "_", "", "unix", None);
        assert_eq!(ascii_plus.clean_segment("a/b:c [1]!"), "a_b_c [1]!");

        let conv = ascii_plus.with_convert_and_extended(Some("lg"), false);
        assert_eq!(conv.clean_segment("Hello World!"), "hello-world");
        assert!(!conv.path_extended);
        assert_eq!(extend_windows_path(r"C:\art\file.jpg"), r"\\?\C:\art\file.jpg");
        assert_eq!(
            extend_windows_path(r"\\nas\share\file.jpg"),
            r"\\?\UNC\nas\share\file.jpg"
        );
        assert_eq!(
            extend_windows_path(r"\\?\C:\already"),
            r"\\?\C:\already"
        );
    }
}
