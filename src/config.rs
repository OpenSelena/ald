use anyhow::{anyhow, Context, Result};
use regex::Regex;
use serde_json::Value;
use std::collections::BTreeMap;
use std::io::IsTerminal;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::cli::Cli;
use crate::path_utils::{parse_bytes, parse_sleep_range, PathSanitizer, RetrySleepMode};

#[derive(Clone, Debug)]
pub struct RuntimeConfig {
    pub file: Value,
    pub base_dir: PathBuf,
    pub directory: Option<String>,
    pub filename: Option<String>,
    pub user_agent: Option<String>,
    pub browser: Option<String>,
    pub proxy: Option<String>,
    pub xff: Option<String>,
    pub timeout_secs: f64,
    pub verify_tls: bool,
    pub proxy_env: bool,
    pub tls12: bool,
    pub truststore: Option<PathBuf>,
    pub default_headers: Vec<(String, String)>,
    pub retry_codes: Vec<u16>,
    pub ip_family: Option<IpFamily>,
    pub cookie_file: Option<PathBuf>,
    pub cookies_export: Option<PathBuf>,
    pub cookies_select: Option<String>,
    pub browser_cookies: Option<String>,
    pub archive_path: Option<PathBuf>,
    pub archive_table: Option<String>,
    pub archive_prefix: Option<String>,
    pub archive_format: Option<String>,
    pub archive_pragma: Vec<String>,
    pub jobs: usize,
    pub retries: u32,
    pub rate_limit: Option<u64>,
    pub chunk_size: usize,
    pub filesize_min: Option<u64>,
    pub filesize_max: Option<u64>,
    pub sleep_ms: Option<(u64, u64)>,
    pub sleep_extractor_ms: Option<(u64, u64)>,
    pub sleep_skip_ms: Option<(u64, u64)>,
    pub sleep_request_ms: Option<(u64, u64)>,
    pub sleep_retries: Option<RetrySleepMode>,
    pub sleep_429: Option<RetrySleepMode>,
    pub range: Option<String>,
    pub post_range: Option<String>,
    pub chapter_range: Option<String>,
    pub filter: Option<String>,
    pub post_filter: Option<String>,
    pub chapter_filter: Option<String>,
    pub date_before: Option<String>,
    pub date_after: Option<String>,
    pub date_format: Option<String>,
    pub init_expr: Option<String>,
    pub keywords_eval: bool,
    pub keywords_default: Option<String>,
    pub parent_directory: bool,
    pub parent_metadata: Option<String>,
    pub parent_skip: bool,
    pub parent_session: Option<bool>,
    pub category_transfer: bool,
    pub follow: bool,
    pub fallback: bool,
    pub chapter_reverse: bool,
    pub page_reverse: bool,
    pub part_directory: Option<PathBuf>,
    pub metadata_extractor: Option<String>,
    pub metadata_http: Option<String>,
    pub metadata_path: Option<String>,
    pub metadata_url: Option<String>,
    pub metadata_version: Option<String>,
    pub adjust_extensions: bool,
    pub validate_html: bool,
    pub consume_content: bool,
    pub progress: Option<u64>,
    pub ytdl_module: Option<String>,
    pub ytdl_outtmpl: Option<String>,
    pub ytdl_forward_cookies: bool,
    pub ytdl_verify: bool,
    pub ytdl_progress: bool,
    pub ytdl_cmdline_args: Vec<String>,
    pub ytdl_config_file: Option<String>,
    pub ytdl_raw_options: BTreeMap<String, Value>,
    pub ytdl_deprecations: bool,
    pub ytdl_logging: bool,
    pub blacklist: Option<String>,
    pub whitelist: Option<String>,
    pub tags_blacklist: Option<String>,
    pub tags_whitelist: Option<String>,
    pub abort_after: Option<usize>,
    pub terminate_after: Option<usize>,
    pub sanitizer: PathSanitizer,
    pub simulate: bool,
    pub get_urls: bool,
    pub resolve_urls: bool,
    pub dump_json: bool,
    pub jsonl: bool,
    pub list_keywords: bool,
    pub extractor_info: bool,
    pub force: bool,
    pub no_part: bool,
    pub mtime: bool,
    pub no_colors: bool,
    pub output: OutputStyle,
    pub logfile_append: bool,
    pub log_actions: Vec<LogActionRule>,
    pub signals_ignore: Vec<String>,
    pub signals_actions: BTreeMap<String, Vec<String>>,
    pub no_input: bool,
    pub write_pages: bool,
    pub print_traffic: bool,
    pub quiet: bool,
    pub warning: bool,
    pub verbose: bool,
    pub logfile: Option<PathBuf>,
    pub errorfile: Option<PathBuf>,
    pub unsupportedfile: Option<PathBuf>,
    pub cache_file: Option<PathBuf>,
    pub netrc_entries: BTreeMap<String, (String, String)>,
    pub category_map: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpFamily {
    V4,
    V6,
    Custom(IpAddr),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputShorten {
    None,
    Chars,
    Eaw,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OutputMode {
    Auto,
    Pipe,
    Terminal,
    Color,
    Null,
    Custom {
        skip: Option<String>,
        start: Option<String>,
        success: Option<String>,
        progress: Option<String>,
        progress_total: Option<String>,
    },
}

#[derive(Clone, Debug)]
pub struct OutputStyle {
    pub mode: OutputMode,
    pub skip: bool,
    pub progress: bool,
    pub shorten: OutputShorten,
    pub colors: Option<BTreeMap<String, String>>,
    pub log_format: Option<String>,
    pub log_level: Option<String>,
}

impl Default for OutputStyle {
    fn default() -> Self {
        Self {
            mode: OutputMode::Auto,
            skip: true,
            progress: true,
            shorten: OutputShorten::Chars,
            colors: Some(default_colors_map()),
            log_format: None,
            log_level: None,
        }
    }
}

impl OutputStyle {
    pub fn effective_is_color(&self) -> bool {
        if self.colors.is_none() {
            return false;
        }
        match self.mode {
            OutputMode::Color => true,
            OutputMode::Auto => std::io::stdout().is_terminal(),
            _ => false,
        }
    }

    pub fn effective_is_term(&self) -> bool {
        match self.mode {
            OutputMode::Terminal | OutputMode::Color => true,
            OutputMode::Auto => std::io::stdout().is_terminal(),
            _ => false,
        }
    }

    pub fn color_wrap(&self, level: &str, text: &str) -> String {
        let Some(ref map) = self.colors else {
            return text.to_string();
        };
        let key = level.to_ascii_lowercase();
        let Some(code) = map.get(&key).filter(|c| !c.is_empty()) else {
            return text.to_string();
        };
        format!("\x1b[{code}m{text}\x1b[0m")
    }

    pub fn shorten_text(&self, text: &str, max_cols: usize) -> String {
        match self.shorten {
            OutputShorten::None => text.to_string(),
            OutputShorten::Chars => shorten_chars(text, max_cols),
            OutputShorten::Eaw => shorten_eaw(text, max_cols),
        }
    }

    pub fn format_saved(&self, dest: &str, bytes_str: Option<&str>) -> Option<String> {
        let line = match &self.mode {
            OutputMode::Null => return None,
            OutputMode::Custom { success, .. } => success
                .as_deref()
                .map(|fmt| fmt.replace("{}", dest).replace("{0}", dest))
                .unwrap_or_else(|| dest.to_string()),
            OutputMode::Color if self.colors.is_some() => {
                let s = self.shorten_text(dest, 110);
                self.color_wrap("success", &s)
            }
            OutputMode::Terminal | OutputMode::Color => {
                self.shorten_text(&format!("✔ {dest}"), 110)
            }
            OutputMode::Pipe => match bytes_str {
                Some(b) => format!("saved {dest} ({b})"),
                None => dest.to_string(),
            },
            OutputMode::Auto => {
                if self.effective_is_color() {
                    let s = self.shorten_text(dest, 110);
                    self.color_wrap("success", &s)
                } else {
                    match bytes_str {
                        Some(b) => format!("saved {dest} ({b})"),
                        None => dest.to_string(),
                    }
                }
            }
        };
        Some(line)
    }

    pub fn format_skipped(&self, dest: &str, reason: &str) -> Option<String> {
        if !self.skip {
            return None;
        }
        let line = match &self.mode {
            OutputMode::Null => return None,
            OutputMode::Custom { skip, .. } => skip
                .as_deref()
                .map(|fmt| fmt.replace("{}", dest).replace("{0}", dest))
                .unwrap_or_else(|| format!("skipped {dest} ({reason})")),
            OutputMode::Color if self.colors.is_some() => {
                let s = self.shorten_text(&format!("{dest} ({reason})"), 110);
                self.color_wrap("skip", &s)
            }
            OutputMode::Terminal | OutputMode::Color => {
                self.shorten_text(&format!("# {dest} ({reason})"), 110)
            }
            OutputMode::Pipe | OutputMode::Auto => {
                if self.effective_is_color() {
                    let s = self.shorten_text(&format!("{dest} ({reason})"), 110);
                    self.color_wrap("skip", &s)
                } else {
                    format!("skipped {dest} ({reason})")
                }
            }
        };
        Some(line)
    }

    pub fn progress_format(&self) -> Option<&str> {
        match &self.mode {
            OutputMode::Custom { progress, .. } => progress.as_deref(),
            _ => None,
        }
    }

    pub fn format_log(&self, level: &str, msg: &str) -> String {
        let formatted = match self.log_format.as_deref() {
            Some(fmt) => fmt
                .replace("{levelname}", level)
                .replace("{name}", "ald")
                .replace("{message}", msg),
            None => msg.to_string(),
        };
        if self.effective_is_color() {
            self.color_wrap(level, &formatted)
        } else {
            formatted
        }
    }
}

#[derive(Clone, Debug)]
pub struct LogActionRule {
    pub level: Option<String>,
    pub pattern: Option<Regex>,
    pub specs: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfigFormat {
    Auto,
    Json,
    Yaml,
    Toml,
}

impl ConfigFormat {
    pub fn from_type_str(raw: Option<&str>) -> Result<Self> {
        let fallback = std::env::var("ALD_CONFIG_TYPE")
            .ok()
            .or_else(|| std::env::var("GDL_CONFIG_TYPE").ok());
        let val = raw.or(fallback.as_deref()).unwrap_or("json").trim();
        match val.to_ascii_lowercase().as_str() {
            "" | "json" => Ok(Self::Json),
            "yaml" | "yml" => Ok(Self::Yaml),
            "toml" => Ok(Self::Toml),
            other => Err(anyhow!(
                "unsupported config file type '{other}' (expected json, yaml, or toml)"
            )),
        }
    }

    pub fn ext(self) -> &'static str {
        match self {
            Self::Auto | Self::Json => "json",
            Self::Yaml => "yaml",
            Self::Toml => "toml",
        }
    }
}

const LEGACY_CONFIG_REMAPS: &[(&str, &str)] = &[
    ("coomerparty", "coomer"),
    ("kemonoparty", "kemono"),
    ("giantessbooru", "sizebooru"),
    ("naver", "naverblog"),
    ("chzzk", "naverchzzk"),
    ("naverwebtoon", "naverwebtoon"),
    ("saint", "turbo"),
];

const COMPAT_CATEGORY_MAP: &[(&str, &str)] = &[
    ("coomer", "coomerparty"),
    ("kemono", "kemonoparty"),
    ("sizebooru", "giantessbooru"),
    ("turbo", "saint"),
    ("naverblog", "naver"),
    ("naverchzzk", "chzzk"),
    ("naverwebtoon", "naverwebtoon"),
];

impl RuntimeConfig {
    pub fn from_cli(args: &Cli) -> Result<Self> {
        let default_fmt = ConfigFormat::from_type_str(args.config_type.as_deref())?;
        let mut config_inputs: Vec<(PathBuf, ConfigFormat)> = Vec::new();
        for p in &args.config {
            config_inputs.push((p.clone(), ConfigFormat::Auto));
        }
        for p in &args.config_json {
            config_inputs.push((p.clone(), ConfigFormat::Json));
        }
        for p in &args.config_yaml {
            config_inputs.push((p.clone(), ConfigFormat::Yaml));
        }
        for p in &args.config_toml {
            config_inputs.push((p.clone(), ConfigFormat::Toml));
        }

        let mut file = load_config_files(&config_inputs, args.ignore_config, default_fmt)?;
        apply_cli_credentials(&mut file, args);

        let use_netrc = args.netrc
            || file
                .pointer("/extractor/base/netrc")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let netrc_entries = if use_netrc {
            load_netrc_default()
        } else {
            BTreeMap::new()
        };
        if !netrc_entries.is_empty() {
            apply_netrc_to_config(&mut file, &netrc_entries);
        }

        apply_options(&mut file, &args.options)?;
        remap_legacy_config_keys(&mut file);

        let jobs = args
            .jobs
            .or_else(|| {
                file.pointer("/downloader/http/concurrent")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
            })
            .unwrap_or(4)
            .max(1);
        let retries = args
            .retries
            .or_else(|| {
                file.pointer("/downloader/http/retries")
                    .or_else(|| file.pointer("/extractor/base/retries"))
                    .and_then(Value::as_u64)
                    .map(|n| n as u32)
            })
            .unwrap_or(4);
        let user_agent = args
            .user_agent
            .clone()
            .or_else(|| str_at(&file, &["extractor", "base", "user-agent"]).map(str::to_string));
        let browser = str_at(&file, &["extractor", "base", "browser"]).map(str::to_string);
        let proxy = args
            .proxy
            .clone()
            .or_else(|| str_at(&file, &["downloader", "http", "proxy"]).map(str::to_string))
            .or_else(|| str_at(&file, &["extractor", "base", "proxy"]).map(str::to_string))
            .or_else(|| str_at(&file, &["proxy"]).map(str::to_string));
        let xff = args
            .xff
            .clone()
            .or_else(|| str_at(&file, &["extractor", "base", "geo-bypass"]).map(str::to_string))
            .or_else(|| str_at(&file, &["downloader", "http", "geo-bypass"]).map(str::to_string));
        let timeout_secs = args
            .timeout
            .or_else(|| {
                file.pointer("/downloader/http/timeout")
                    .or_else(|| file.pointer("/extractor/base/timeout"))
                    .and_then(Value::as_f64)
            })
            .unwrap_or(30.0)
            .max(1.0);
        let verify_tls = if args.no_check_certificate {
            false
        } else {
            file.pointer("/downloader/http/verify")
                .or_else(|| file.pointer("/extractor/base/verify"))
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };
        let ip_family = if args.ipv4 {
            Some(IpFamily::V4)
        } else if args.ipv6 {
            Some(IpFamily::V6)
        } else {
            let src_addr = args
                .source_address
                .as_deref()
                .or_else(|| str_at(&file, &["extractor", "base", "source-address"]))
                .or_else(|| str_at(&file, &["downloader", "http", "source-address"]));
            parse_source_address(src_addr)?
        };

        let cookies_select = str_at(&file, &["extractor", "base", "cookies-select"])
            .or_else(|| str_at(&file, &["cookies-select"]))
            .map(str::to_string);
        let cookie_file = args
            .cookies
            .clone()
            .or_else(|| select_cookie_file(&file, cookies_select.as_deref()));
        let cookies_export = args
            .cookies_export
            .clone()
            .or_else(|| str_at(&file, &["cookies-update"]).map(PathBuf::from));
        let proxy_env = file
            .pointer("/downloader/http/proxy-env")
            .or_else(|| file.pointer("/extractor/base/proxy-env"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let tls12 = file
            .pointer("/downloader/http/tls12")
            .or_else(|| file.pointer("/extractor/base/tls12"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let truststore = str_at(&file, &["downloader", "http", "truststore"])
            .or_else(|| str_at(&file, &["extractor", "base", "truststore"]))
            .map(PathBuf::from);
        let default_headers = collect_header_pairs(file.pointer("/extractor/base/headers"))
            .into_iter()
            .chain(collect_header_pairs(file.pointer("/downloader/http/headers")))
            .collect();
        let retry_codes = parse_u16_list(
            file.pointer("/downloader/http/retry-codes")
                .or_else(|| file.pointer("/extractor/base/retry-codes")),
        );
        let date_format = str_at(&file, &["extractor", "base", "date-format"]).map(str::to_string);
        let init_expr = str_at(&file, &["extractor", "base", "init"]).map(str::to_string);
        let keywords_eval = file
            .pointer("/extractor/base/keywords-eval")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let keywords_default =
            str_at(&file, &["extractor", "base", "keywords-default"]).map(str::to_string);
        let parent_directory = file
            .pointer("/extractor/base/parent-directory")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let parent_metadata = match file.pointer("/extractor/base/parent-metadata") {
            Some(Value::Bool(true)) => Some(String::new()),
            Some(Value::String(s)) if !s.is_empty() => Some(s.clone()),
            _ => None,
        };
        let parent_skip = file
            .pointer("/extractor/base/parent-skip")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let parent_session = file
            .pointer("/extractor/base/parent-session")
            .and_then(Value::as_bool);
        let category_transfer = file
            .pointer("/extractor/base/category-transfer")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let follow = file
            .pointer("/extractor/base/follow")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let fallback = file
            .pointer("/extractor/base/fallback")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let chapter_reverse = file
            .pointer("/extractor/base/chapter-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let page_reverse = file
            .pointer("/extractor/base/page-reverse")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let part_directory = str_at(&file, &["downloader", "http", "part-directory"])
            .or_else(|| str_at(&file, &["downloader", "part-directory"]))
            .or_else(|| str_at(&file, &["extractor", "base", "part-directory"]))
            .filter(|s| !s.is_empty())
            .map(expand_tilde);
        let archive_table =
            str_at(&file, &["extractor", "base", "archive-table"]).map(str::to_string);
        let archive_prefix =
            str_at(&file, &["extractor", "base", "archive-prefix"]).map(str::to_string);
        let archive_format =
            str_at(&file, &["extractor", "base", "archive-format"]).map(str::to_string);
        let archive_pragma = parse_str_or_array(
            file.pointer("/extractor/base/archive-pragma")
                .or_else(|| file.pointer("/downloader/archive-pragma")),
        );
        let metadata_extractor =
            str_at(&file, &["extractor", "base", "metadata-extractor"]).map(str::to_string);
        let metadata_http = str_at(&file, &["downloader", "http", "http-metadata"])
            .or_else(|| str_at(&file, &["extractor", "base", "metadata-http"]))
            .map(str::to_string);
        let metadata_path =
            str_at(&file, &["extractor", "base", "metadata-path"]).map(str::to_string);
        let metadata_url =
            str_at(&file, &["extractor", "base", "metadata-url"]).map(str::to_string);
        let metadata_version =
            str_at(&file, &["extractor", "base", "metadata-version"]).map(str::to_string);
        let adjust_extensions = file
            .pointer("/downloader/http/adjust-extensions")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let validate_html = file
            .pointer("/downloader/http/validate-html")
            .or_else(|| file.pointer("/downloader/http/validate"))
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let consume_content = file
            .pointer("/downloader/http/consume-content")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let output = parse_output_style(&file, args.no_colors);
        let progress = if !output.progress {
            None
        } else {
            match file.pointer("/downloader/http/progress") {
                Some(Value::Bool(true)) => Some(0),
                Some(Value::Bool(false)) => None,
                Some(v) => v.as_u64(),
                None => None,
            }
        };
        let ytdl_module = str_at(&file, &["downloader", "ytdl", "module"])
            .or_else(|| str_at(&file, &["extractor", "ytdl", "module"]))
            .map(str::to_string);
        let ytdl_outtmpl =
            str_at(&file, &["downloader", "ytdl", "outtmpl"]).map(str::to_string);
        let browser_cookies = match &args.cookies_from_browser {
            Some(Some(value)) => Some(value.clone()),
            Some(None) => Some("auto".to_string()),
            None => str_at(&file, &["extractor", "base", "cookies-from-browser"])
                .map(str::to_string)
                .or_else(|| str_at(&file, &["cookies-from-browser"]).map(str::to_string)),
        };
        let explicit_ytdl_forward = file
            .pointer("/downloader/ytdl/forward-cookies")
            .and_then(Value::as_bool);
        let ytdl_forward_cookies = explicit_ytdl_forward.unwrap_or_else(|| {
            args.cookies.is_some()
                || args.cookies_from_browser.is_some()
                || browser_cookies.is_some()
        });
        let ytdl_verify = file
            .pointer("/downloader/ytdl/verify")
            .and_then(Value::as_bool)
            .unwrap_or(verify_tls);
        let ytdl_progress = file
            .pointer("/downloader/ytdl/progress")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let ytdl_cmdline_args = parse_cmdline_args(file.pointer("/downloader/ytdl/cmdline-args"));
        let ytdl_config_file = match file.pointer("/downloader/ytdl/config-file") {
            Some(Value::Bool(false)) => Some("__IGNORE__".to_string()),
            Some(Value::String(s)) if !s.trim().is_empty() => {
                Some(expand_tilde(s.trim()).display().to_string())
            }
            _ => None,
        };
        let ytdl_raw_options = file
            .pointer("/downloader/ytdl/raw-options")
            .and_then(Value::as_object)
            .map(|obj| obj.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let ytdl_deprecations = file
            .pointer("/downloader/ytdl/deprecations")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let ytdl_logging = file
            .pointer("/downloader/ytdl/logging")
            .and_then(Value::as_bool)
            .unwrap_or(true);

        let rate_limit = args
            .limit_rate
            .as_deref()
            .or_else(|| str_at(&file, &["downloader", "http", "rate"]))
            .map(parse_bytes)
            .transpose()?;
        let chunk_size = args
            .chunk_size
            .as_deref()
            .or_else(|| str_at(&file, &["downloader", "http", "chunk-size"]))
            .map(parse_bytes)
            .transpose()?
            .unwrap_or(32_768)
            .max(1024) as usize;
        let filesize_min = args
            .filesize_min
            .as_deref()
            .or_else(|| str_at(&file, &["downloader", "http", "filesize-min"]))
            .map(parse_bytes)
            .transpose()?;
        let filesize_max = args
            .filesize_max
            .as_deref()
            .or_else(|| str_at(&file, &["downloader", "http", "filesize-max"]))
            .map(parse_bytes)
            .transpose()?;

        let sleep_ms = sleep_opt_from_cfg(args.sleep.as_deref(), &file, &["extractor", "base", "sleep"])?;
        let sleep_extractor_ms = sleep_opt_from_cfg(
            args.sleep_extractor.as_deref(),
            &file,
            &["extractor", "base", "sleep-extractor"],
        )?;
        let sleep_skip_ms = sleep_opt_from_cfg(
            args.sleep_skip.as_deref(),
            &file,
            &["extractor", "base", "sleep-skip"],
        )?;
        let sleep_request_ms = sleep_opt_from_cfg(
            args.sleep_request.as_deref(),
            &file,
            &["extractor", "base", "sleep-request"],
        )?;
        let sleep_retries = retry_sleep_opt_from_cfg(
            args.sleep_retries.as_deref(),
            &file,
            &[
                &["downloader", "http", "sleep-retries"],
                &["extractor", "base", "sleep-retries"],
            ],
        )?;
        let sleep_429 = retry_sleep_opt_from_cfg(
            args.sleep_429.as_deref(),
            &file,
            &[
                &["downloader", "http", "sleep-429"],
                &["extractor", "base", "sleep-429"],
            ],
        )?;

        let mtime = if args.no_mtime {
            false
        } else {
            file.pointer("/downloader/http/mtime")
                .and_then(Value::as_bool)
                .unwrap_or(true)
        };

        let path_restrict = args
            .path_restrict
            .as_deref()
            .or(if args.windows_filenames {
                Some("windows")
            } else {
                None
            })
            .or_else(|| str_at(&file, &["extractor", "base", "path-restrict"]))
            .unwrap_or("auto");
        let path_replace = str_at(&file, &["extractor", "base", "path-replace"]).unwrap_or("_");
        let path_remove =
            str_at(&file, &["extractor", "base", "path-remove"]).unwrap_or("\x00-\x1f\x7f");
        let path_strip = str_at(&file, &["extractor", "base", "path-strip"]).unwrap_or("auto");
        let custom_ext_map = file
            .pointer("/extractor/base/extension-map")
            .and_then(Value::as_object)
            .map(|obj| {
                obj.iter()
                    .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
                    .collect()
            });
        let path_convert = str_at(&file, &["extractor", "base", "path-convert"]);
        let path_extended = file
            .pointer("/extractor/base/path-extended")
            .and_then(Value::as_bool)
            .unwrap_or(true);
        let mut sanitizer = PathSanitizer::new(
            path_restrict,
            path_replace,
            path_remove,
            path_strip,
            custom_ext_map,
        )
        .with_convert_and_extended(path_convert, path_extended);
        if let Some(obj) = file
            .pointer("/extractor/base/path-restrict")
            .and_then(Value::as_object)
        {
            sanitizer = sanitizer.with_restrict_map(parse_restrict_object(obj));
        }

        let (cfg_logfile, logfile_append) = parse_output_logfile(file.pointer("/output/logfile"));
        let logfile = args.logfile.clone().or(cfg_logfile);
        let errorfile = args
            .errorfile
            .clone()
            .or_else(|| parse_output_file_path(file.pointer("/output/errorfile")));
        let unsupportedfile = args
            .unsupportedfile
            .clone()
            .or_else(|| parse_output_file_path(file.pointer("/output/unsupportedfile")));
        let log_actions = parse_log_actions(file.pointer("/extractor/base/actions"));
        let signals_ignore = parse_str_or_array(file.get("signals-ignore"));
        let signals_actions = parse_signal_actions(file.get("signals-actions"));

        let cache_file = args
            .cache_file
            .clone()
            .or_else(|| str_at(&file, &["cache", "file"]).map(PathBuf::from));
        let jsonl = args.jsonl
            || file
                .pointer("/output/jsonl")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let write_pages = args.write_pages
            || file
                .pointer("/extractor/base/write-pages")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let no_input = args.no_input
            || !file
                .pointer("/extractor/base/input")
                .and_then(Value::as_bool)
                .unwrap_or(true);

        let category_map = build_category_map(&file, args.compat);

        Ok(Self {
            file: file.clone(),
            base_dir: args.destination.clone(),
            directory: args.directory.clone(),
            filename: args.filename.clone(),
            user_agent,
            browser,
            proxy,
            xff,
            timeout_secs,
            verify_tls,
            proxy_env,
            tls12,
            truststore,
            default_headers,
            retry_codes,
            ip_family,
            cookie_file,
            cookies_export,
            cookies_select,
            browser_cookies,
            archive_path: args
                .archive
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "archive"]).map(expand_tilde)),
            archive_table,
            archive_prefix,
            archive_format,
            archive_pragma,
            jobs,
            retries,
            rate_limit,
            chunk_size,
            filesize_min,
            filesize_max,
            sleep_ms,
            sleep_extractor_ms,
            sleep_skip_ms,
            sleep_request_ms,
            sleep_retries,
            sleep_429,
            range: args
                .range
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "file-range"]).map(str::to_string)),
            post_range: args
                .post_range
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "post-range"]).map(str::to_string)),
            chapter_range: args
                .chapter_range
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "child-range"]).map(str::to_string)),
            filter: args
                .filter
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "file-filter"]).map(str::to_string)),
            post_filter: args
                .post_filter
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "post-filter"]).map(str::to_string)),
            chapter_filter: args
                .chapter_filter
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "child-filter"]).map(str::to_string)),
            date_before: args
                .date_before
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "date-before"]).map(str::to_string)),
            date_after: args
                .date_after
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "date-after"]).map(str::to_string)),
            date_format,
            init_expr,
            keywords_eval,
            keywords_default,
            parent_directory,
            parent_metadata,
            parent_skip,
            parent_session,
            category_transfer,
            follow,
            fallback,
            chapter_reverse,
            page_reverse,
            part_directory,
            metadata_extractor,
            metadata_http,
            metadata_path,
            metadata_url,
            metadata_version,
            adjust_extensions,
            validate_html,
            consume_content,
            progress,
            ytdl_module,
            ytdl_outtmpl,
            ytdl_forward_cookies,
            ytdl_verify,
            ytdl_progress,
            ytdl_cmdline_args,
            ytdl_config_file,
            ytdl_raw_options,
            ytdl_deprecations,
            ytdl_logging,
            blacklist: args
                .blacklist
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "blacklist"]).map(str::to_string)),
            whitelist: args
                .whitelist
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "whitelist"]).map(str::to_string)),
            tags_blacklist: args
                .tags_blacklist
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "tags-blacklist"]).map(str::to_string))
                .or_else(|| str_at(&file, &["extractor", "base", "blacklist-tags"]).map(str::to_string)),
            tags_whitelist: args
                .tags_whitelist
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "tags-whitelist"]).map(str::to_string))
                .or_else(|| str_at(&file, &["extractor", "base", "whitelist-tags"]).map(str::to_string)),
            abort_after: args.abort,
            terminate_after: args.terminate,
            sanitizer,
            simulate: args.simulate || args.no_download,
            get_urls: args.get_urls || args.resolve_urls,
            resolve_urls: args.resolve_urls || args.resolve_json,
            dump_json: args.dump_json || args.resolve_json,
            jsonl,
            list_keywords: args.list_keywords,
            extractor_info: args.extractor_info,
            force: args.force,
            no_part: args.no_part,
            mtime,
            no_colors: args.no_colors,
            output,
            logfile_append,
            log_actions,
            signals_ignore,
            signals_actions,
            no_input,
            write_pages,
            print_traffic: args.print_traffic,
            quiet: args.quiet,
            warning: args.warning,
            verbose: args.verbose && !args.quiet && !args.warning,
            logfile,
            errorfile,
            unsupportedfile,
            cache_file,
            netrc_entries,
            category_map,
        })
    }

    /// Look up an extractor option: `extractor.<category>.<key>`, then `extractor.base.<key>`.
    pub fn extractor_value(&self, category: &str, key: &str) -> Option<&Value> {
        let extractor = self.file.get("extractor")?;
        let mapped = self.map_category(category);
        extractor
            .get(category)
            .and_then(|v| v.get(key))
            .or_else(|| {
                (mapped != category)
                    .then(|| extractor.get(mapped).and_then(|v| v.get(key)))
                    .flatten()
            })
            .or_else(|| extractor.get("base").and_then(|v| v.get(key)))
    }

    pub fn map_category<'a>(&'a self, category: &'a str) -> &'a str {
        self.category_map
            .get(category)
            .map(String::as_str)
            .unwrap_or(category)
    }

    pub fn directory_format(&self, category: &str, default: &str) -> String {
        self.directory
            .clone()
            .or_else(|| {
                self.extractor_value(category, "directory")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| default.to_string())
    }

    pub fn filename_format(&self, category: &str, default: &str) -> String {
        self.filename
            .clone()
            .or_else(|| {
                self.extractor_value(category, "filename")
                    .and_then(Value::as_str)
                    .map(str::to_string)
            })
            .unwrap_or_else(|| default.to_string())
    }

    pub fn netrc_credentials(&self, host: &str) -> Option<(&str, &str)> {
        self.netrc_entries
            .get(&host.to_ascii_lowercase())
            .or_else(|| self.netrc_entries.get("default"))
            .map(|(u, p)| (u.as_str(), p.as_str()))
    }

    pub fn extractor_bool(&self, category: &str, key: &str, default: bool) -> bool {
        self.extractor_value(category, key)
            .and_then(Value::as_bool)
            .unwrap_or(default)
    }

    pub fn extractor_bool_opt(&self, category: &str, key: &str) -> Option<bool> {
        self.extractor_value(category, key).and_then(Value::as_bool)
    }

    pub fn extractor_archive_format(&self, category: &str, default: &str) -> String {
        self.extractor_value(category, "archive-format")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.archive_format.clone())
            .unwrap_or_else(|| default.to_string())
    }

    pub fn extractor_archive_prefix(&self, category: &str) -> String {
        self.extractor_value(category, "archive-prefix")
            .and_then(Value::as_str)
            .map(str::to_string)
            .or_else(|| self.archive_prefix.clone())
            .unwrap_or_default()
    }

    pub fn extractor_archive_table(&self, category: &str) -> Option<String> {
        self.extractor_value(category, "archive-table")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| self.archive_table.clone())
    }

    pub fn extractor_verify_tls(&self, category: &str) -> Option<bool> {
        self.extractor_value(category, "verify").and_then(Value::as_bool)
    }

    pub fn extractor_referer(&self, category: &str) -> Option<String> {
        self.extractor_value(category, "referer")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn extractor_headers(&self, category: &str) -> Vec<(String, String)> {
        collect_header_pairs(self.extractor_value(category, "headers"))
    }

    pub fn extractor_retry_codes(&self, category: &str) -> Vec<u16> {
        parse_u16_list(self.extractor_value(category, "retry-codes"))
    }

    pub fn extractor_retries(&self, category: &str) -> u32 {
        self.extractor_value(category, "retries")
            .and_then(Value::as_u64)
            .map(|n| n as u32)
            .unwrap_or(self.retries)
    }

    pub fn extractor_sleep_retries(&self, category: &str) -> Option<RetrySleepMode> {
        retry_sleep_value(self.extractor_value(category, "sleep-retries"))
            .or_else(|| self.sleep_retries.clone())
    }

    pub fn extractor_sleep_429(&self, category: &str) -> Option<RetrySleepMode> {
        retry_sleep_value(self.extractor_value(category, "sleep-429"))
            .or_else(|| self.sleep_429.clone())
    }

    pub fn extractor_http_headers(&self, category: &str) -> Vec<(String, String)> {
        let mut headers = self.default_headers.clone();
        let mut apply = |name: String, value: String| {
            if let Some((_, existing)) = headers
                .iter_mut()
                .find(|(key, _)| key.eq_ignore_ascii_case(&name))
            {
                *existing = value;
            } else {
                headers.push((name, value));
            }
        };
        for (name, value) in self.extractor_headers(category) {
            apply(name, value);
        }
        if let Some(referer) = self.extractor_referer(category) {
            apply("Referer".to_string(), referer);
        }
        headers
    }

    pub fn extractor_keywords_default(&self, category: &str) -> Option<String> {
        self.extractor_value(category, "keywords-default")
            .and_then(|v| match v {
                Value::Null => None,
                Value::String(s) => Some(s.clone()),
                other => Some(json_scalar_string(other)),
            })
            .or_else(|| self.keywords_default.clone())
    }

    pub fn extractor_ciphers(&self, category: &str) -> Option<String> {
        self.extractor_value(category, "ciphers")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    }

    pub fn extractor_actions(&self, category: &str) -> Vec<LogActionRule> {
        let mut out = self.log_actions.clone();
        let specific = parse_log_actions(self.extractor_value(category, "actions"));
        out.extend(specific);
        out
    }

    pub fn extractor_keywords(&self, category: &str) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for key in ["keywords-global", "keywords"] {
            if let Some(map) = self.file.pointer("/extractor/base").and_then(|v| v.get(key)).and_then(Value::as_object) {
                for (k, v) in map {
                    out.insert(k.clone(), json_scalar_string(v));
                }
            }
            if let Some(map) = self.extractor_value(category, key).and_then(Value::as_object) {
                for (k, v) in map {
                    out.insert(k.clone(), json_scalar_string(v));
                }
            }
        }
        out
    }
}

fn json_scalar_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

fn collect_header_pairs(val: Option<&Value>) -> Vec<(String, String)> {
    let Some(val) = val else {
        return Vec::new();
    };
    if let Some(preset) = val.as_str() {
        return crate::http::preset_header_lines(preset).unwrap_or_default();
    }
    let Some(obj) = val.as_object() else {
        return Vec::new();
    };
    obj.iter()
        .map(|(k, v)| (k.clone(), json_scalar_string(v)))
        .collect()
}

fn default_colors_map() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("debug".into(), "0".into()),
        ("info".into(), "0".into()),
        ("warning".into(), "1;33".into()),
        ("error".into(), "1;31".into()),
        ("skip".into(), "2".into()),
        ("success".into(), "1;32".into()),
    ])
}

fn east_asian_width(ch: char) -> usize {
    let cp = ch as u32;
    if matches!(
        cp,
        0x1100..=0x115F
            | 0x2E80..=0x303E
            | 0x3041..=0x33FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xA000..=0xA4CF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFE10..=0xFE6F
            | 0xFF00..=0xFF60
            | 0xFFE0..=0xFFE6
            | 0x1F300..=0x1FAFF
            | 0x20000..=0x2FFFD
            | 0x30000..=0x3FFFD
    ) {
        2
    } else {
        1
    }
}

fn shorten_chars(txt: &str, limit: usize) -> String {
    let chars: Vec<char> = txt.chars().collect();
    if chars.len() <= limit || limit < 3 {
        return txt.to_string();
    }
    let avail = limit - 1;
    let left = avail / 2;
    let right = avail.div_ceil(2);
    let prefix: String = chars[..left].iter().collect();
    let suffix: String = chars[chars.len() - right..].iter().collect();
    format!("{prefix}…{suffix}")
}

fn shorten_eaw(txt: &str, limit: usize) -> String {
    let chars: Vec<char> = txt.chars().collect();
    let widths: Vec<usize> = chars.iter().copied().map(east_asian_width).collect();
    let total: usize = widths.iter().sum();
    if total <= limit || limit < 3 {
        return txt.to_string();
    }
    if total == chars.len() {
        return shorten_chars(txt, limit);
    }
    let avail = limit - 1;
    let mut left = 0usize;
    let mut lw = (avail / 2) as isize;
    while left < chars.len() {
        lw -= widths[left] as isize;
        if lw < 0 {
            break;
        }
        left += 1;
    }
    let used_left = (avail / 2) as isize - (lw + widths.get(left).copied().unwrap_or(0) as isize);
    let mut rw = avail as isize - used_left.max(0);
    let mut right = chars.len();
    while right > left {
        rw -= widths[right - 1] as isize;
        if rw < 0 {
            break;
        }
        right -= 1;
    }
    let prefix: String = chars[..left].iter().collect();
    let suffix: String = chars[right..].iter().collect();
    format!("{prefix}…{suffix}")
}

fn parse_output_style(file: &Value, cli_no_colors: bool) -> OutputStyle {
    let out = file.get("output");
    let mode = match out.and_then(|o| o.get("mode")) {
        Some(Value::Bool(false)) => OutputMode::Null,
        Some(Value::Object(obj)) => OutputMode::Custom {
            skip: obj.get("skip").and_then(Value::as_str).map(str::to_string),
            start: obj.get("start").and_then(Value::as_str).map(str::to_string),
            success: obj.get("success").and_then(Value::as_str).map(str::to_string),
            progress: obj.get("progress").and_then(Value::as_str).map(str::to_string),
            progress_total: obj.get("progress-total").and_then(Value::as_str).map(str::to_string),
        },
        Some(Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "pipe" | "default" => OutputMode::Pipe,
            "term" | "terminal" => OutputMode::Terminal,
            "color" => OutputMode::Color,
            "null" => OutputMode::Null,
            _ => OutputMode::Auto,
        },
        _ => OutputMode::Auto,
    };
    let skip = out
        .and_then(|o| o.get("skip"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let progress = out
        .and_then(|o| o.get("progress"))
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let shorten = match out.and_then(|o| o.get("shorten")) {
        Some(Value::Bool(false)) => OutputShorten::None,
        Some(Value::String(s)) if s.eq_ignore_ascii_case("eaw") => OutputShorten::Eaw,
        _ => OutputShorten::Chars,
    };
    let colors = if cli_no_colors || matches!(out.and_then(|o| o.get("colors")), Some(Value::Bool(false))) {
        None
    } else if let Some(obj) = out.and_then(|o| o.get("colors")).and_then(Value::as_object) {
        let mut map = default_colors_map();
        for (k, v) in obj {
            map.insert(k.to_ascii_lowercase(), json_scalar_string(v));
        }
        Some(map)
    } else {
        Some(default_colors_map())
    };
    let (log_format, log_level) = match out.and_then(|o| o.get("log")) {
        Some(Value::String(s)) => (Some(s.clone()), None),
        Some(Value::Object(obj)) => (
            obj.get("format").and_then(Value::as_str).map(str::to_string),
            obj.get("level").and_then(Value::as_str).map(str::to_string),
        ),
        _ => (None, None),
    };
    OutputStyle {
        mode,
        skip,
        progress,
        shorten,
        colors,
        log_format,
        log_level,
    }
}

fn parse_output_file_path(val: Option<&Value>) -> Option<PathBuf> {
    match val {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(expand_tilde(s.trim())),
        Some(Value::Object(obj)) => obj
            .get("path")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .map(|s| expand_tilde(s.trim())),
        _ => None,
    }
}

fn parse_output_logfile(val: Option<&Value>) -> (Option<PathBuf>, bool) {
    let path = parse_output_file_path(val);
    let append = match val {
        Some(Value::Object(obj)) => obj.get("mode").and_then(Value::as_str) != Some("w"),
        _ => false,
    };
    (path, append)
}

fn parse_restrict_object(obj: &serde_json::Map<String, Value>) -> BTreeMap<char, String> {
    let mut map = BTreeMap::new();
    for (k, v) in obj {
        let repl = json_scalar_string(v);
        let chars: Vec<char> = k.chars().collect();
        if chars.len() == 3 && chars[1] == '-' {
            let start = chars[0] as u32;
            let end = chars[2] as u32;
            if start <= end {
                for cp in start..=end {
                    if let Some(c) = char::from_u32(cp) {
                        map.insert(c, repl.clone());
                    }
                }
                continue;
            }
        }
        for c in chars {
            map.insert(c, repl.clone());
        }
    }
    map
}

fn parse_cmdline_args(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) => s.split_whitespace().map(str::to_string).collect(),
        _ => Vec::new(),
    }
}

fn parse_action_spec_list(val: &Value) -> Vec<String> {
    match val {
        Value::String(s) => vec![s.clone()],
        Value::Array(arr) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

fn parse_log_actions(val: Option<&Value>) -> Vec<LogActionRule> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut rules = Vec::new();
    for (event, spec) in obj {
        let (raw_lvl, raw_pat) = event.split_once(':').unwrap_or((event.as_str(), ""));
        let lvl = raw_lvl.trim();
        let level = if lvl.is_empty() || lvl == "*" {
            None
        } else {
            Some(lvl.to_ascii_lowercase())
        };
        let pattern = if raw_pat.is_empty() {
            None
        } else {
            Regex::new(raw_pat).ok()
        };
        let specs = parse_action_spec_list(spec);
        if !specs.is_empty() {
            rules.push(LogActionRule {
                level,
                pattern,
                specs,
            });
        }
    }
    rules
}

fn parse_signal_actions(val: Option<&Value>) -> BTreeMap<String, Vec<String>> {
    let Some(obj) = val.and_then(Value::as_object) else {
        return BTreeMap::new();
    };
    obj.iter()
        .filter_map(|(sig, spec)| {
            let specs = parse_action_spec_list(spec);
            (!specs.is_empty()).then(|| (sig.trim().to_ascii_uppercase(), specs))
        })
        .collect()
}

fn parse_u16_list(val: Option<&Value>) -> Vec<u16> {
    let Some(arr) = val.and_then(Value::as_array) else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|v| v.as_u64().and_then(|n| u16::try_from(n).ok()))
        .collect()
}

fn parse_str_or_array(val: Option<&Value>) -> Vec<String> {
    match val {
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(|v| v.as_str().map(str::to_string))
            .collect(),
        Some(Value::String(s)) if !s.trim().is_empty() => s
            .split([',', ';'])
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .collect(),
        _ => Vec::new(),
    }
}

fn expand_tilde(raw: &str) -> PathBuf {
    if let Some(rest) = raw.strip_prefix("~/") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    PathBuf::from(raw)
}

fn select_cookie_file(file: &Value, select_mode: Option<&str>) -> Option<PathBuf> {
    let val = file
        .pointer("/extractor/base/cookies")
        .or_else(|| file.get("cookies"))?;
    match val {
        Value::String(s) if !s.is_empty() => Some(PathBuf::from(s)),
        Value::Array(arr) if !arr.is_empty() => {
            let candidates: Vec<&str> = arr
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .collect();
            if candidates.is_empty() {
                return None;
            }
            let idx = match select_mode {
                Some("random") | Some("rotate") => {
                    let nanos = std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|d| d.subsec_nanos() as usize)
                        .unwrap_or(0);
                    nanos % candidates.len()
                }
                _ => 0,
            };
            Some(PathBuf::from(candidates[idx]))
        }
        _ => None,
    }
}

pub fn default_config_candidates(fmt: ConfigFormat) -> Vec<PathBuf> {
    let ext = fmt.ext();
    let mut paths = Vec::new();
    #[cfg(windows)]
    {
        if let Some(appdata) = std::env::var_os("APPDATA").filter(|v| !v.is_empty()) {
            paths.push(PathBuf::from(appdata).join("ald").join(format!("config.{ext}")));
        }
        if let Some(profile) = std::env::var_os("USERPROFILE").filter(|v| !v.is_empty()) {
            let p = PathBuf::from(profile);
            paths.push(p.join("ald").join(format!("config.{ext}")));
            paths.push(p.join("ald.conf"));
        }
    }
    #[cfg(not(windows))]
    {
        paths.push(PathBuf::from("/etc/ald.conf"));
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|v| !v.is_empty()) {
            paths.push(PathBuf::from(xdg).join("ald").join(format!("config.{ext}")));
        } else if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            paths.push(
                PathBuf::from(home)
                    .join(".config")
                    .join("ald")
                    .join(format!("config.{ext}")),
            );
        }
        if let Some(home) = std::env::var_os("HOME").filter(|v| !v.is_empty()) {
            paths.push(PathBuf::from(home).join(".ald.conf"));
        }
    }
    paths
}

fn starter_config_content(fmt: ConfigFormat) -> &'static str {
    match fmt {
        ConfigFormat::Auto | ConfigFormat::Json => {
            "{\n    \"extractor\": {\n\n    },\n    \"downloader\": {\n\n    },\n    \"output\": {\n\n    },\n    \"postprocessor\": {\n\n    }\n}\n"
        }
        ConfigFormat::Yaml => "extractor: {}\ndownloader: {}\noutput: {}\npostprocessor: {}\n",
        ConfigFormat::Toml => "[extractor]\n\n[downloader]\n\n[output]\n\n[postprocessor]\n",
    }
}

pub fn config_create(config_type: Option<&str>) -> Result<()> {
    let fmt = ConfigFormat::from_type_str(config_type)?;
    let candidates = default_config_candidates(fmt);
    for path in &candidates {
        if path.exists() {
            return Err(anyhow!(
                "There is already a configuration file at '{}'",
                path.display()
            ));
        }
    }
    // Prefer user config path over system-wide /etc/ald.conf.
    let target = candidates
        .iter()
        .find(|p| p != &Path::new("/etc/ald.conf"))
        .or_else(|| candidates.first())
        .ok_or_else(|| anyhow!("unable to determine default configuration file path"))?;
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create config directory {}", parent.display())
            })?;
        }
    }
    std::fs::write(target, starter_config_content(fmt))
        .with_context(|| format!("failed to write configuration file {}", target.display()))?;
    println!("Created a basic configuration file at '{}'", target.display());
    Ok(())
}

pub fn config_status(config_type: Option<&str>) -> Result<()> {
    let fmt = ConfigFormat::from_type_str(config_type)?;
    let candidates = default_config_candidates(fmt);
    let width = candidates
        .iter()
        .map(|p| p.display().to_string().len())
        .max()
        .unwrap_or(20);
    for path in candidates {
        let status = match std::fs::read_to_string(&path) {
            Ok(text) => match parse_config_text(&path, &text, fmt) {
                Ok(_) => "OK".to_string(),
                Err(_) => format!("Invalid {}", fmt.ext().to_ascii_uppercase()),
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(_) => "Inaccessible".to_string(),
        };
        println!("{:<width$} : {status}", path.display());
    }
    Ok(())
}

pub fn config_open(config_type: Option<&str>) -> Result<()> {
    let fmt = ConfigFormat::from_type_str(config_type)?;
    let candidates = default_config_candidates(fmt);
    let path = candidates
        .into_iter()
        .find(|p| p.is_file())
        .ok_or_else(|| anyhow!("unable to find any existing configuration file"))?;

    let mut openers: Vec<String> = Vec::new();
    if let Ok(editor) = std::env::var("EDITOR") {
        if !editor.trim().is_empty() {
            openers.push(editor);
        }
    }
    #[cfg(windows)]
    {
        openers.push("notepad".into());
        openers.push("explorer".into());
    }
    #[cfg(target_os = "macos")]
    {
        openers.push("open".into());
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        openers.push("xdg-open".into());
        openers.push("vi".into());
    }

    let mut launched = None;
    for opener in openers {
        if let Ok(status) = Command::new(&opener).arg(&path).status() {
            launched = Some((opener, status));
            break;
        }
    }
    let Some((opener, status)) = launched else {
        return Err(anyhow!(
            "unable to find a program to open '{}'",
            path.display()
        ));
    };
    if !status.success() {
        return Err(anyhow!("{opener} exited with status {status}"));
    }
    let text = std::fs::read_to_string(&path)?;
    parse_config_text(&path, &text, fmt)
        .with_context(|| format!("configuration file '{}' has invalid syntax", path.display()))?;
    Ok(())
}

fn parse_source_address(raw: Option<&str>) -> Result<Option<IpFamily>> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if s == "0.0.0.0" {
        return Ok(Some(IpFamily::V4));
    }
    if s == "::" {
        return Ok(Some(IpFamily::V6));
    }
    let addr: IpAddr = s
        .parse()
        .with_context(|| format!("invalid --source-address IP: {s}"))?;
    Ok(Some(IpFamily::Custom(addr)))
}

fn build_category_map(file: &Value, cli_compat: bool) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let cfg_val = val_at(file, &["extractor", "base", "category-map"])
        .or_else(|| val_at(file, &["extractor", "category-map"]));
    let is_compat = cli_compat || cfg_val.and_then(Value::as_str) == Some("compat");
    if is_compat {
        for (old, new) in COMPAT_CATEGORY_MAP {
            map.insert((*old).to_string(), (*new).to_string());
        }
    } else if let Some(Value::Object(obj)) = cfg_val {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                map.insert(k.clone(), s.to_string());
            }
        }
    }
    map
}

fn remap_legacy_config_keys(file: &mut Value) {
    let Some(extractor) = file.get_mut("extractor").and_then(Value::as_object_mut) else {
        return;
    };
    for (old, new) in LEGACY_CONFIG_REMAPS {
        if !extractor.contains_key(*new) {
            if let Some(val) = extractor.get(*old).cloned() {
                extractor.insert((*new).to_string(), val);
            }
        }
    }
}

fn sleep_opt_from_cfg(
    cli_val: Option<&str>,
    file: &Value,
    path: &[&str],
) -> Result<Option<(u64, u64)>> {
    if let Some(s) = cli_val {
        return Ok(Some(parse_sleep_range(s)?));
    }
    if let Some(val) = val_at(file, path) {
        if let Some(s) = val.as_str() {
            return Ok(Some(parse_sleep_range(s)?));
        }
        if let Some(n) = val.as_f64() {
            let ms = (n.max(0.0) * 1000.0).round() as u64;
            return Ok(Some((ms, ms)));
        }
    }
    Ok(None)
}

fn retry_sleep_value(val: Option<&Value>) -> Option<RetrySleepMode> {
    let val = val?;
    if let Some(text) = val.as_str() {
        return RetrySleepMode::parse(text).ok();
    }
    val.as_f64().map(|n| {
        let ms = (n.max(0.0) * 1000.0).round() as u64;
        RetrySleepMode::Fixed((ms, ms))
    })
}

fn retry_sleep_opt_from_cfg(
    cli_val: Option<&str>,
    file: &Value,
    paths: &[&[&str]],
) -> Result<Option<RetrySleepMode>> {
    if let Some(s) = cli_val {
        return Ok(Some(RetrySleepMode::parse(s)?));
    }
    for path in paths {
        if let Some(val) = val_at(file, path) {
            if let Some(s) = val.as_str() {
                return Ok(Some(RetrySleepMode::parse(s)?));
            }
            if let Some(n) = val.as_f64() {
                let ms = (n.max(0.0) * 1000.0).round() as u64;
                return Ok(Some(RetrySleepMode::Fixed((ms, ms))));
            }
        }
    }
    Ok(None)
}

fn apply_netrc_to_config(file: &mut Value, entries: &BTreeMap<String, (String, String)>) {
    for (machine, (user, pass)) in entries {
        if machine == "default" {
            set_if_absent(file, &["extractor", "base", "username"], user);
            set_if_absent(file, &["extractor", "base", "password"], pass);
            continue;
        }
        let stem = machine
            .strip_prefix("www.")
            .unwrap_or(machine)
            .split('.')
            .next()
            .unwrap_or(machine);
        let mapped = match stem {
            "archiveofourown" => "ao3",
            "nicovideo" => "seiga",
            other => other,
        };
        for target in [machine.as_str(), stem, mapped] {
            set_if_absent(file, &["extractor", target, "username"], user);
            set_if_absent(file, &["extractor", target, "password"], pass);
        }
    }
}

fn set_if_absent(file: &mut Value, path: &[&str], val: &str) {
    if val_at(file, path).is_none() {
        set_path(file, path, Value::String(val.to_string()));
    }
}

fn apply_cli_credentials(file: &mut Value, args: &Cli) {
    if let Some(ref user) = args.username {
        set_path(
            file,
            &["extractor", "base", "username"],
            Value::String(user.clone()),
        );
    }
    if let Some(ref pass) = args.password {
        set_path(
            file,
            &["extractor", "base", "password"],
            Value::String(pass.clone()),
        );
    }
}

fn apply_options(file: &mut Value, options: &[String]) -> Result<()> {
    for option in options {
        let Some((key, raw_value)) = option.split_once('=') else {
            anyhow::bail!("invalid option (expected KEY=VALUE): {option}");
        };
        let value: Value = serde_json::from_str(raw_value)
            .unwrap_or_else(|_| Value::String(raw_value.to_string()));
        if key.contains('.') {
            let parts: Vec<&str> = key.split('.').collect();
            set_path(file, &parts, value);
        } else {
            set_path(file, &["extractor", "base", key], value);
        }
    }
    Ok(())
}

fn set_path(root: &mut Value, parts: &[&str], value: Value) {
    if parts.is_empty() {
        *root = value;
        return;
    }
    if !root.is_object() {
        *root = Value::Object(Default::default());
    }
    let map = root.as_object_mut().unwrap();
    if parts.len() == 1 {
        map.insert(parts[0].to_string(), value);
        return;
    }
    let entry = map
        .entry(parts[0].to_string())
        .or_insert_with(|| Value::Object(Default::default()));
    set_path(entry, &parts[1..], value);
}

fn deep_merge(dst: &mut Value, src: Value) {
    match (dst, src) {
        (Value::Object(dst_map), Value::Object(src_map)) => {
            for (k, v) in src_map {
                deep_merge(dst_map.entry(k).or_insert(Value::Null), v);
            }
        }
        (dst_slot, src_val) => *dst_slot = src_val,
    }
}

fn val_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    let mut current = value;
    for key in path {
        current = current.get(key)?;
    }
    Some(current)
}

fn str_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    val_at(value, path)?.as_str()
}

fn parse_config_text(path: &Path, text: &str, format: ConfigFormat) -> Result<Value> {
    if text.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    let effective = match format {
        ConfigFormat::Auto => {
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            match ext.as_str() {
                "toml" => ConfigFormat::Toml,
                "yaml" | "yml" => ConfigFormat::Yaml,
                _ => ConfigFormat::Json,
            }
        }
        explicit => explicit,
    };
    match effective {
        ConfigFormat::Toml => {
            let parsed: toml::Value = toml::from_str(text)
                .with_context(|| format!("failed to parse TOML config {}", path.display()))?;
            serde_json::to_value(parsed)
                .with_context(|| format!("failed to convert TOML config {}", path.display()))
        }
        ConfigFormat::Yaml => serde_yaml_ng::from_str(text)
            .with_context(|| format!("failed to parse YAML config {}", path.display())),
        ConfigFormat::Json | ConfigFormat::Auto => serde_json::from_str(text)
            .with_context(|| format!("failed to parse config file {}", path.display())),
    }
}

fn load_config_files(
    explicit: &[(PathBuf, ConfigFormat)],
    ignore_default: bool,
    default_fmt: ConfigFormat,
) -> Result<Value> {
    let mut merged = Value::Object(Default::default());
    if !ignore_default {
        for def in default_config_candidates(default_fmt) {
            if def.is_file() {
                let text = std::fs::read_to_string(&def)
                    .with_context(|| format!("failed to read config file {}", def.display()))?;
                deep_merge(&mut merged, parse_config_text(&def, &text, default_fmt)?);
            }
        }
    }
    for (path, fmt) in explicit {
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read config file {}", path.display()))?;
        deep_merge(&mut merged, parse_config_text(path, &text, *fmt)?);
    }
    Ok(merged)
}

pub fn load_netrc_from(text: &str) -> BTreeMap<String, (String, String)> {
    let mut map = BTreeMap::new();
    let tokens: Vec<&str> = text.split_whitespace().collect();
    let mut i = 0;
    let mut cur_machine: Option<String> = None;
    let mut cur_login: Option<String> = None;
    let mut cur_pass: Option<String> = None;
    while i < tokens.len() {
        match tokens[i] {
            "machine" => {
                if let (Some(m), Some(u), Some(p)) =
                    (cur_machine.take(), cur_login.take(), cur_pass.take())
                {
                    map.insert(m.to_ascii_lowercase(), (u, p));
                }
                cur_login = None;
                cur_pass = None;
                if let Some(next) = tokens.get(i + 1) {
                    cur_machine = Some((*next).to_string());
                    i += 1;
                }
            }
            "default" => {
                if let (Some(m), Some(u), Some(p)) =
                    (cur_machine.take(), cur_login.take(), cur_pass.take())
                {
                    map.insert(m.to_ascii_lowercase(), (u, p));
                }
                cur_machine = Some("default".into());
                cur_login = None;
                cur_pass = None;
            }
            "login" | "account" => {
                if let Some(next) = tokens.get(i + 1) {
                    cur_login = Some((*next).to_string());
                    i += 1;
                }
            }
            "password" => {
                if let Some(next) = tokens.get(i + 1) {
                    cur_pass = Some((*next).to_string());
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    if let (Some(m), Some(u), Some(p)) = (cur_machine, cur_login, cur_pass) {
        map.insert(m.to_ascii_lowercase(), (u, p));
    }
    map
}

fn load_netrc_default() -> BTreeMap<String, (String, String)> {
    let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) else {
        return BTreeMap::new();
    };
    for name in [".netrc", "_netrc"] {
        let path = PathBuf::from(&home).join(name);
        if let Ok(text) = std::fs::read_to_string(&path) {
            return load_netrc_from(&text);
        }
    }
    BTreeMap::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::Parser;
    use serde_json::json;

    #[test]
    fn merges_options_and_netrc_mapping() {
        let mut root = json!({
            "extractor": {
                "base": { "directory": "base_dir", "user-agent": "ua" },
                "bluesky": { "directory": "bsky_dir" }
            }
        });
        apply_options(
            &mut root,
            &["retries=5".into(), "extractor.danbooru.directory=booru".into()],
        )
        .unwrap();
        let netrc = load_netrc_from(
            "machine pixiv.net login alice password secret machine archiveofourown.org login bob password pw2",
        );
        apply_netrc_to_config(&mut root, &netrc);
        let cli = Cli::parse_from([
            "ald",
            "--ignore-config",
            "--proxy",
            "http://127.0.0.1:8080",
            "--limit-rate",
            "500k",
            "--range",
            "1-5",
            "-4",
        ]);
        let mut cfg = RuntimeConfig::from_cli(&cli).unwrap();
        assert_eq!(cfg.proxy.as_deref(), Some("http://127.0.0.1:8080"));
        assert_eq!(cfg.rate_limit, Some(500_000));
        assert_eq!(cfg.range.as_deref(), Some("1-5"));
        assert_eq!(cfg.ip_family, Some(IpFamily::V4));
        cfg.file = root;
        assert_eq!(
            cfg.extractor_value("pixiv", "username").and_then(Value::as_str),
            Some("alice")
        );
        assert_eq!(
            cfg.extractor_value("ao3", "password").and_then(Value::as_str),
            Some("pw2")
        );
        assert_eq!(
            cfg.extractor_value("danbooru", "directory").and_then(Value::as_str),
            Some("booru")
        );
    }

    #[test]
    fn parses_toml_yaml_and_compat_mapping() {
        let parsed = parse_config_text(
            Path::new("test.toml"),
            "[extractor.base]\nuser-agent = \"custom\"\n[downloader.http]\nretries = 5\n",
            ConfigFormat::Auto,
        )
        .unwrap();
        assert_eq!(
            str_at(&parsed, &["extractor", "base", "user-agent"]),
            Some("custom")
        );

        let yaml = parse_config_text(
            Path::new("test.yaml"),
            "extractor:\n  base:\n    user-agent: yaml-ua\ndownloader:\n  http:\n    retries: 7\n",
            ConfigFormat::Auto,
        )
        .unwrap();
        assert_eq!(
            str_at(&yaml, &["extractor", "base", "user-agent"]),
            Some("yaml-ua")
        );

        let cli = Cli::parse_from(["ald", "--ignore-config", "--compat", "--source-address", "127.0.0.1"]);
        let cfg = RuntimeConfig::from_cli(&cli).unwrap();
        assert_eq!(cfg.map_category("kemono"), "kemonoparty");
        assert_eq!(cfg.map_category("turbo"), "saint");
        assert_eq!(
            cfg.ip_family,
            Some(IpFamily::Custom("127.0.0.1".parse().unwrap()))
        );

        let advanced = parse_config_text(
            Path::new("adv.json"),
            r#"{
                "extractor": {
                    "base": {
                        "blacklist-tags": "gore",
                        "parent-directory": true,
                        "parent-metadata": "parent",
                        "keywords-eval": true,
                        "headers": {"X-Global": "1"},
                        "cookies": ["a.txt", "b.txt"],
                        "cookies-select": "first"
                    }
                },
                "downloader": {
                    "http": {
                        "retry-codes": [429, 503],
                        "proxy-env": false,
                        "adjust-extensions": true,
                        "validate-html": true
                    },
                    "ytdl": {
                        "forward-cookies": true,
                        "module": "yt-dlp",
                        "verify": false
                    }
                }
            }"#,
            ConfigFormat::Auto,
        )
        .unwrap();
        assert_eq!(
            select_cookie_file(&advanced, Some("first")),
            Some(PathBuf::from("a.txt"))
        );
        assert_eq!(
            parse_u16_list(advanced.pointer("/downloader/http/retry-codes")),
            vec![429, 503]
        );

        let extra_cli = Cli::parse_from(["ald", "--ignore-config", "--no-colors"]);
        let mut extra_cfg = RuntimeConfig::from_cli(&extra_cli).unwrap();
        extra_cfg.file = serde_json::json!({
            "extractor": {
                "base": {
                    "keywords-default": "Unknown",
                    "path-convert": "l",
                    "path-extended": false,
                    "actions": { "warning:rate": ["status |= 4", "print limited"] }
                }
            },
            "output": {
                "mode": "color",
                "shorten": "eaw",
                "skip": false,
                "log": { "format": "[{levelname}] {message}" }
            },
            "downloader": {
                "ytdl": {
                    "cmdline-args": ["--no-mtime", "--retries", "2"],
                    "raw-options": { "format": "best" }
                }
            }
        });
        assert_eq!(
            extra_cfg.extractor_keywords_default("pixiv").as_deref(),
            Some("Unknown")
        );
        let style = parse_output_style(&extra_cfg.file, false);
        assert_eq!(style.mode, OutputMode::Color);
        assert!(!style.skip);
        assert_eq!(style.shorten, OutputShorten::Eaw);
        assert_eq!(style.color_wrap("skip", "abc"), "\x1b[2mabc\x1b[0m");
        assert_eq!(shorten_eaw("日本語テストABC", 7), "日…ABC");
        assert_eq!(extra_cfg.extractor_actions("pixiv").len(), 1);
    }
}
