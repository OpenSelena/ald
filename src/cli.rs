use clap::{ArgAction, Parser};
use std::path::PathBuf;

#[derive(Parser, Debug, Clone)]
#[command(name = "ald", version, about = "Media gallery downloader")]
pub struct Cli {
    /// URLs to download
    pub urls: Vec<String>,

    /// Read URLs from FILE (one per line; repeatable)
    #[arg(short = 'i', long = "input-file", value_name = "FILE")]
    pub input_files: Vec<PathBuf>,

    /// Read URLs from FILE and comment out processed entries (repeatable)
    #[arg(short = 'I', long = "input-file-comment", value_name = "FILE")]
    pub input_files_comment: Vec<PathBuf>,

    /// Delete processed URLs from input files
    #[arg(short = 'x', long = "input-file-delete", value_name = "FILE")]
    pub input_files_delete: Vec<PathBuf>,

    /// Do not prompt for passwords/tokens interactively
    #[arg(long = "no-input")]
    pub no_input: bool,

    /// Write a JSON metadata sidecar next to each downloaded file
    #[arg(long = "write-metadata")]
    pub write_metadata: bool,

    /// Write gallery/post metadata to info.json once per directory
    #[arg(long = "write-info-json", alias = "write-infojson")]
    pub write_info_json: bool,

    /// Write tags to separate .txt files
    #[arg(long = "write-tags")]
    pub write_tags: bool,

    /// Pack each downloaded file into a ZIP archive
    #[arg(long = "zip")]
    pub zip: bool,

    /// Pack each downloaded file into a CBZ archive
    #[arg(long = "cbz")]
    pub cbz: bool,

    /// Activate postprocessor NAME (repeatable)
    #[arg(short = 'P', long = "postprocessor", value_name = "NAME")]
    pub postprocessors: Vec<String>,

    /// Disable all postprocessors
    #[arg(long = "no-postprocessors")]
    pub no_postprocessors: bool,

    /// Set extra postprocessor options KEY=VALUE (repeatable)
    #[arg(short = 'O', long = "postprocessor-option", value_name = "KEY=VALUE")]
    pub postprocessor_options: Vec<String>,

    /// Load JSON/TOML/YAML configuration from FILE (repeatable)
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Vec<PathBuf>,

    /// Load JSON configuration from FILE (repeatable)
    #[arg(long = "config-json", value_name = "FILE")]
    pub config_json: Vec<PathBuf>,

    /// Load YAML configuration from FILE (repeatable)
    #[arg(long = "config-yaml", value_name = "FILE")]
    pub config_yaml: Vec<PathBuf>,

    /// Load TOML configuration from FILE (repeatable)
    #[arg(long = "config-toml", value_name = "FILE")]
    pub config_toml: Vec<PathBuf>,

    /// Default configuration file type (`json`, `yaml`, `toml`)
    #[arg(long = "config-type", value_name = "TYPE")]
    pub config_type: Option<String>,

    /// Create a basic configuration file and exit
    #[arg(long = "config-create")]
    pub config_create: bool,

    /// Show configuration file status and exit
    #[arg(long = "config-status")]
    pub config_status: bool,

    /// Open configuration file in an external editor/viewer and exit
    #[arg(long = "config-open")]
    pub config_open: bool,

    /// Do not load default configuration files
    #[arg(long = "ignore-config", visible_alias = "config-ignore")]
    pub ignore_config: bool,

    /// Restore legacy category names (`category-map = "compat"`)
    #[arg(long = "compat")]
    pub compat: bool,

    /// Update ald to the latest GitHub release
    #[arg(short = 'U', long = "update")]
    pub update: bool,

    /// Check if a newer release of ald is available
    #[arg(long = "update-check")]
    pub update_check: bool,

    /// Switch to or install a specific release tag (e.g. `v0.1.0`)
    #[arg(long = "update-to", value_name = "TAG")]
    pub update_to: Option<String>,

    /// Set a config option KEY=VALUE (repeatable).
    /// A dotted KEY sets that config path; a bare KEY sets `extractor.base.KEY`.
    #[arg(short = 'o', long = "option", value_name = "KEY=VALUE")]
    pub options: Vec<String>,

    /// Base download directory
    #[arg(short = 'd', long = "destination", value_name = "DIR", default_value = ".")]
    pub destination: PathBuf,

    /// Directory format string (overrides extractor/config)
    #[arg(short = 'D', long = "directory", value_name = "FORMAT")]
    pub directory: Option<String>,

    /// Filename format string (overrides extractor/config)
    #[arg(short = 'f', long = "filename", value_name = "FORMAT")]
    pub filename: Option<String>,

    /// SQLite download archive file
    #[arg(long = "download-archive", value_name = "FILE")]
    pub archive: Option<PathBuf>,

    /// Number of concurrent downloads
    #[arg(short = 'j', long = "jobs", value_name = "N")]
    pub jobs: Option<usize>,

    /// Print resolved download URLs without downloading
    #[arg(short = 'g', long = "get-urls")]
    pub get_urls: bool,

    /// Print URLs instead of downloading; resolve intermediary URLs
    #[arg(short = 'G', long = "resolve-urls")]
    pub resolve_urls: bool,

    /// Dump extracted metadata and URLs as JSON
    #[arg(long = "dump-json")]
    pub dump_json: bool,

    /// Dump JSON metadata; resolve intermediary URLs
    #[arg(short = 'J', long = "resolve-json")]
    pub resolve_json: bool,

    /// Output newline-delimited JSON objects in --dump-json mode
    #[arg(long = "jsonl")]
    pub jsonl: bool,

    /// Print formatted text during EVENT (default 'prepare') without downloading
    #[arg(short = 'N', long = "print", value_name = "[EVENT:]FORMAT", action = ArgAction::Append)]
    pub print_specs: Vec<String>,

    /// Print formatted text during EVENT and also download files
    #[arg(long = "Print", value_name = "[EVENT:]FORMAT", action = ArgAction::Append)]
    pub print_and_download: Vec<String>,

    /// Append formatted text during EVENT to FILE without downloading
    #[arg(long = "print-to-file", num_args = 2, value_names = ["FORMAT", "FILE"], action = ArgAction::Append)]
    pub print_to_file: Vec<String>,

    /// Append formatted text during EVENT to FILE and download files
    #[arg(long = "Print-to-file", num_args = 2, value_names = ["FORMAT", "FILE"], action = ArgAction::Append)]
    pub print_to_file_and_download: Vec<String>,

    /// Print available template keywords for each URL
    #[arg(short = 'K', long = "list-keywords")]
    pub list_keywords: bool,

    /// Print extractor defaults and settings for each URL
    #[arg(short = 'E', long = "extractor-info")]
    pub extractor_info: bool,

    /// List unique extractor category modules and exit
    #[arg(long = "list-modules")]
    pub list_modules: bool,

    /// Do not download anything, print destination paths instead
    #[arg(short = 's', long = "simulate")]
    pub simulate: bool,

    /// Do not download files (--simulate with extractor metadata only)
    #[arg(long = "no-download")]
    pub no_download: bool,

    /// Do not keep .part files while downloading
    #[arg(long = "no-part")]
    pub no_part: bool,

    /// Download files even if they already exist (overwrite)
    #[arg(long = "force", visible_alias = "no-skip")]
    pub force: bool,

    /// Do not preserve HTTP Last-Modified timestamp on downloaded files
    #[arg(long = "no-mtime")]
    pub no_mtime: bool,

    /// Disable ANSI color codes
    #[arg(long = "no-colors")]
    pub no_colors: bool,

    /// Write downloaded intermediary pages to files in the working directory
    #[arg(long = "write-pages")]
    pub write_pages: bool,

    /// Print HTTP request/response traffic summary to stderr
    #[arg(long = "print-traffic")]
    pub print_traffic: bool,

    /// Maximum download rate (e.g. 500k, 2MiB)
    #[arg(short = 'r', long = "limit-rate", value_name = "RATE")]
    pub limit_rate: Option<String>,

    /// Download chunk size in bytes (e.g. 32k, 1MiB)
    #[arg(long = "chunk-size", value_name = "SIZE")]
    pub chunk_size: Option<String>,

    /// Minimum file size to download (e.g. 10k, 1MiB)
    #[arg(long = "filesize-min", value_name = "SIZE")]
    pub filesize_min: Option<String>,

    /// Maximum file size to download (e.g. 50MiB, 1G)
    #[arg(long = "filesize-max", value_name = "SIZE")]
    pub filesize_max: Option<String>,

    /// Index range of files to download (e.g. 1-10, -5, 1:20:2)
    #[arg(long = "range", visible_alias = "file-range", alias = "image-range", value_name = "RANGE")]
    pub range: Option<String>,

    /// Index range of posts to download
    #[arg(long = "post-range", value_name = "RANGE")]
    pub post_range: Option<String>,

    /// Index range of queued child galleries / chapters to download
    #[arg(long = "chapter-range", visible_alias = "child-range", value_name = "RANGE")]
    pub chapter_range: Option<String>,

    /// Python-style metadata filter expression for files (e.g. "width >= 1000 and extension == 'png'")
    #[arg(long = "filter", visible_alias = "file-filter", alias = "image-filter", value_name = "EXPR")]
    pub filter: Option<String>,

    /// Metadata filter expression for posts
    #[arg(long = "post-filter", value_name = "EXPR")]
    pub post_filter: Option<String>,

    /// Metadata filter expression for queued child URLs / chapters
    #[arg(long = "chapter-filter", visible_alias = "child-filter", value_name = "EXPR")]
    pub chapter_filter: Option<String>,

    /// Keep only items with date strictly before DATE (ISO-8601)
    #[arg(long = "date-before", value_name = "DATE")]
    pub date_before: Option<String>,

    /// Keep only items with date strictly after DATE (ISO-8601)
    #[arg(long = "date-after", value_name = "DATE")]
    pub date_after: Option<String>,

    /// Comma-separated extractor categories to exclude
    #[arg(long = "blacklist", value_name = "CATEGORIES")]
    pub blacklist: Option<String>,

    /// Comma-separated extractor categories to allow exclusively
    #[arg(long = "whitelist", value_name = "CATEGORIES")]
    pub whitelist: Option<String>,

    /// Comma-separated tags (or file path) to exclude
    #[arg(long = "tags-blacklist", value_name = "TAGS")]
    pub tags_blacklist: Option<String>,

    /// Comma-separated tags (or file path) to require
    #[arg(long = "tags-whitelist", value_name = "TAGS")]
    pub tags_whitelist: Option<String>,

    /// Abort current extractor after N consecutive skipped downloads
    #[arg(short = 'A', long = "abort", value_name = "N")]
    pub abort: Option<usize>,

    /// Terminate run after N consecutive skipped downloads
    #[arg(short = 'T', long = "terminate", value_name = "N")]
    pub terminate: Option<usize>,

    /// Path sanitization preset (`auto`, `unix`, `windows`, `windows+`, `ascii`, `ascii+`)
    #[arg(long = "path-restrict", visible_alias = "restrict-filenames", value_name = "MODE")]
    pub path_restrict: Option<String>,

    /// Force filenames to be Windows-compatible
    #[arg(long = "windows-filenames")]
    pub windows_filenames: bool,

    /// Sleep duration between downloads (seconds or `min-max`)
    #[arg(long = "sleep", value_name = "SECONDS")]
    pub sleep: Option<String>,

    /// Sleep duration before starting each extractor (seconds or `min-max`)
    #[arg(long = "sleep-extractor", value_name = "SECONDS")]
    pub sleep_extractor: Option<String>,

    /// Sleep duration after skipped downloads (seconds or `min-max`)
    #[arg(long = "sleep-skip", value_name = "SECONDS")]
    pub sleep_skip: Option<String>,

    /// Sleep duration between HTTP requests (seconds or `min-max`)
    #[arg(long = "sleep-request", value_name = "SECONDS")]
    pub sleep_request: Option<String>,

    /// Sleep duration / schedule on retryable errors
    #[arg(long = "sleep-retries", value_name = "SPEC")]
    pub sleep_retries: Option<String>,

    /// Sleep duration / schedule on HTTP 429 rate limits
    #[arg(long = "sleep-429", value_name = "SPEC")]
    pub sleep_429: Option<String>,

    /// Execute shell command after each downloaded file (`{}` = quoted path)
    #[arg(long = "exec", value_name = "CMD")]
    pub exec: Option<String>,

    /// Execute shell command once after all downloads finish
    #[arg(long = "exec-after", value_name = "CMD")]
    pub exec_after: Option<String>,

    /// Rename previously downloaded files formatted as FORMAT to current filename
    #[arg(long = "rename", value_name = "FORMAT")]
    pub rename_from: Option<String>,

    /// Rename downloaded files to FORMAT
    #[arg(long = "rename-to", value_name = "FORMAT")]
    pub rename_to: Option<String>,

    /// Set file modification time from metadata field (default: date)
    #[arg(long = "mtime", value_name = "FIELD")]
    pub mtime_field: Option<String>,

    /// Set file modification time from post/upload date metadata
    #[arg(long = "mtime-from-date")]
    pub mtime_from_date: bool,

    /// Convert Pixiv ugoira archives to FMT via ffmpeg (`webm`, `mp4`, `gif`, `vp8`, `vp9`, `vp9-lossless`, `copy`, `zip`)
    #[arg(long = "ugoira", value_name = "FMT")]
    pub ugoira: Option<String>,

    /// Convert Pixiv ugoira archives via ffmpeg (defaults to `vp8` if FMT is omitted)
    #[arg(long = "ugoira-conv", num_args = 0..=1, default_missing_value = "vp8", value_name = "FMT")]
    pub ugoira_conv: Option<String>,

    /// Convert Pixiv ugoira archives using lossless VP9
    #[arg(long = "ugoira-conv-lossless")]
    pub ugoira_conv_lossless: bool,

    /// Remux Pixiv ugoira frames losslessly via `-c:v copy` (MKV)
    #[arg(long = "ugoira-conv-copy")]
    pub ugoira_conv_copy: bool,

    /// Username for extractor login
    #[arg(short = 'u', long = "username", value_name = "USER")]
    pub username: Option<String>,

    /// Password for extractor login
    #[arg(short = 'p', long = "password", value_name = "PASS")]
    pub password: Option<String>,

    /// Enable .netrc credential lookup
    #[arg(long = "netrc")]
    pub netrc: bool,

    /// Netscape cookies.txt file
    #[arg(short = 'C', long = "cookies", value_name = "FILE")]
    pub cookies: Option<PathBuf>,

    /// Export cookies (or update FILE in Netscape format)
    #[arg(long = "cookies-export", value_name = "FILE")]
    pub cookies_export: Option<PathBuf>,

    /// Load cookies from a browser profile (chrome, chromium, brave, edge,
    /// firefox, zen, ...; `auto` detects an installed browser).
    /// Also accepts `chrome:<profile-dir>` / `firefox:<profile-dir>`.
    #[arg(long = "cookies-from-browser", value_name = "BROWSER", num_args = 0..=1, default_missing_value = "auto")]
    pub cookies_from_browser: Option<Option<String>>,

    /// User-Agent header
    #[arg(short = 'a', long = "user-agent", value_name = "STRING")]
    pub user_agent: Option<String>,

    /// HTTP/HTTPS/SOCKS proxy URL
    #[arg(long = "proxy", value_name = "URL")]
    pub proxy: Option<String>,

    /// Fake 'X-Forwarded-For' IP block or ISO 3166-1 alpha-2 country code (e.g. `JP`, `US`, `12.0.0.0/8`)
    #[arg(long = "xff", value_name = "VALUE")]
    pub xff: Option<String>,

    /// Client-side IP address to bind to (e.g. `0.0.0.0`, `::`, or local IP)
    #[arg(long = "source-address", value_name = "IP")]
    pub source_address: Option<String>,

    /// HTTP connection/request timeout in seconds
    #[arg(long = "timeout", visible_alias = "http-timeout", value_name = "SECONDS")]
    pub timeout: Option<f64>,

    /// Force IPv4 socket binding
    #[arg(short = '4', long = "ipv4", alias = "force-ipv4")]
    pub ipv4: bool,

    /// Force IPv6 socket binding
    #[arg(short = '6', long = "ipv6", alias = "force-ipv6")]
    pub ipv6: bool,

    /// Skip TLS certificate verification
    #[arg(long = "no-check-certificate")]
    pub no_check_certificate: bool,

    /// HTTP retry count
    #[arg(short = 'R', long = "retries", value_name = "N")]
    pub retries: Option<u32>,

    /// Quiet mode (suppress non-essential output)
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,

    /// Print only warnings and errors
    #[arg(short = 'w', long = "warning")]
    pub warning: bool,

    /// Write status/log messages to FILE
    #[arg(long = "write-log", visible_alias = "logfile", value_name = "FILE")]
    pub logfile: Option<PathBuf>,

    /// Write failed URLs to FILE
    #[arg(short = 'e', long = "error-file", visible_alias = "errorfile", value_name = "FILE")]
    pub errorfile: Option<PathBuf>,

    /// Write URLs with no matching extractor to FILE
    #[arg(long = "write-unsupported", visible_alias = "unsupportedfile", value_name = "FILE")]
    pub unsupportedfile: Option<PathBuf>,

    /// SQLite response/session cache path override
    #[arg(long = "cache-file", value_name = "PATH")]
    pub cache_file: Option<PathBuf>,

    /// Show SQLite cache statistics and exit
    #[arg(long = "cache-status")]
    pub cache_status: bool,

    /// Show SQLite cache entries for MODULE (or ALL, VAL, EXP) and exit
    #[arg(long = "cache-show", value_name = "MODULE")]
    pub cache_show: Option<String>,

    /// Clear SQLite cache entries for MODULE (or ALL, EXP) and exit
    #[arg(long = "clear-cache", visible_alias = "cache-clear", value_name = "MODULE")]
    pub clear_cache: Option<String>,

    /// Compact SQLite cache database via VACUUM and exit
    #[arg(long = "cache-vacuum")]
    pub cache_vacuum: bool,

    /// Verbose output
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,

    /// List supported extractors and exit
    #[arg(long = "list-extractors", alias = "extractors")]
    pub list_extractors: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use clap::CommandFactory;

    #[test]
    fn clap_definition_has_no_conflicts_and_parses_aliases() {
        Cli::command().debug_assert();
        let parsed = Cli::parse_from([
            "ald",
            "--config-ignore",
            "--force-ipv4",
            "--http-timeout",
            "12",
            "--no-skip",
            "--windows-filenames",
            "--ugoira-conv-lossless",
            "--mtime-from-date",
            "--xff",
            "JP",
            "--source-address",
            "0.0.0.0",
            "--compat",
            "--no-input",
            "-w",
            "-J",
            "--post-filter",
            "id > 0",
            "--post-range",
            "1-3",
            "--child-filter",
            "url =~ 'foo'",
            "--child-range",
            "1-2",
            "--file-filter",
            "width >= 100",
            "--file-range",
            "1-5",
            "https://example.com/1",
        ]);
        assert!(parsed.ignore_config);
        assert!(parsed.ipv4);
        assert_eq!(parsed.timeout, Some(12.0));
        assert!(parsed.force);
        assert!(parsed.windows_filenames);
        assert!(parsed.ugoira_conv_lossless);
        assert!(parsed.mtime_from_date);
        assert_eq!(parsed.xff.as_deref(), Some("JP"));
        assert_eq!(parsed.source_address.as_deref(), Some("0.0.0.0"));
        assert!(parsed.compat);
        assert!(parsed.no_input);
        assert!(parsed.warning);
        assert!(parsed.resolve_json);
        assert_eq!(parsed.post_filter.as_deref(), Some("id > 0"));
        assert_eq!(parsed.post_range.as_deref(), Some("1-3"));
    }
}
