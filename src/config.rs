use anyhow::{anyhow, Context, Result};
use serde_json::Value;
use std::collections::BTreeMap;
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
    pub proxy: Option<String>,
    pub xff: Option<String>,
    pub timeout_secs: f64,
    pub verify_tls: bool,
    pub ip_family: Option<IpFamily>,
    pub cookie_file: Option<PathBuf>,
    pub cookies_export: Option<PathBuf>,
    pub browser_cookies: Option<String>,
    pub archive_path: Option<PathBuf>,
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
                    .and_then(Value::as_u64)
                    .map(|n| n as u32)
            })
            .unwrap_or(3);
        let user_agent = args
            .user_agent
            .clone()
            .or_else(|| str_at(&file, &["extractor", "base", "user-agent"]).map(str::to_string));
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

        let cookie_file = args
            .cookies
            .clone()
            .or_else(|| str_at(&file, &["cookies"]).map(PathBuf::from));
        let cookies_export = args
            .cookies_export
            .clone()
            .or_else(|| str_at(&file, &["cookies-update"]).map(PathBuf::from));
        let browser_cookies = match &args.cookies_from_browser {
            Some(Some(value)) => Some(value.clone()),
            Some(None) => Some("auto".to_string()),
            None => str_at(&file, &["extractor", "base", "cookies-from-browser"])
                .map(str::to_string)
                .or_else(|| str_at(&file, &["cookies-from-browser"]).map(str::to_string)),
        };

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
            &["downloader", "http", "sleep-retries"],
        )?;
        let sleep_429 = retry_sleep_opt_from_cfg(
            args.sleep_429.as_deref(),
            &file,
            &["downloader", "http", "sleep-429"],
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
        let sanitizer = PathSanitizer::new(
            path_restrict,
            path_replace,
            path_remove,
            path_strip,
            custom_ext_map,
        );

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
            proxy,
            xff,
            timeout_secs,
            verify_tls,
            ip_family,
            cookie_file,
            cookies_export,
            browser_cookies,
            archive_path: args.archive.clone(),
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
                .or_else(|| str_at(&file, &["extractor", "base", "tags-blacklist"]).map(str::to_string)),
            tags_whitelist: args
                .tags_whitelist
                .clone()
                .or_else(|| str_at(&file, &["extractor", "base", "tags-whitelist"]).map(str::to_string)),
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
            no_input,
            write_pages,
            print_traffic: args.print_traffic,
            quiet: args.quiet,
            warning: args.warning,
            verbose: args.verbose && !args.quiet && !args.warning,
            logfile: args.logfile.clone(),
            errorfile: args.errorfile.clone(),
            unsupportedfile: args.unsupportedfile.clone(),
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

fn retry_sleep_opt_from_cfg(
    cli_val: Option<&str>,
    file: &Value,
    path: &[&str],
) -> Result<Option<RetrySleepMode>> {
    if let Some(s) = cli_val {
        return Ok(Some(RetrySleepMode::parse(s)?));
    }
    if let Some(val) = val_at(file, path) {
        if let Some(s) = val.as_str() {
            return Ok(Some(RetrySleepMode::parse(s)?));
        }
        if let Some(n) = val.as_f64() {
            let ms = (n.max(0.0) * 1000.0).round() as u64;
            return Ok(Some(RetrySleepMode::Fixed((ms, ms))));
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
    }
}
