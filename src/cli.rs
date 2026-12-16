use clap::Parser;
use std::path::PathBuf;

#[derive(Parser, Debug, Clone)]
#[command(name = "ald", version, about = "Media gallery downloader")]
pub struct Cli {
    /// URLs to download
    pub urls: Vec<String>,

    /// Read URLs from FILE (one per line; repeatable)
    #[arg(short = 'i', long = "input-file", value_name = "FILE")]
    pub input_files: Vec<PathBuf>,

    /// Write a JSON metadata sidecar next to each downloaded file
    #[arg(long = "write-metadata")]
    pub write_metadata: bool,

    /// Pack each downloaded file into a ZIP archive
    #[arg(long = "zip")]
    pub zip: bool,

    /// Pack each downloaded file into a CBZ archive
    #[arg(long = "cbz")]
    pub cbz: bool,

    /// Load configuration from FILE (repeatable)
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Vec<PathBuf>,

    /// Do not load default configuration files
    #[arg(long = "ignore-config")]
    pub ignore_config: bool,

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

    /// Dump extracted metadata and URLs as JSON
    #[arg(long = "dump-json")]
    pub dump_json: bool,

    /// Print available template keywords for each URL
    #[arg(short = 'K', long = "list-keywords")]
    pub list_keywords: bool,

    /// Do not download anything, print destination paths instead
    #[arg(short = 's', long = "simulate")]
    pub simulate: bool,

    /// Do not download files (--simulate with extractor metadata only)
    #[arg(long = "no-download")]
    pub no_download: bool,

    /// Do not keep .part files while downloading
    #[arg(long = "no-part")]
    pub no_part: bool,

    /// Download files even if they already exist
    #[arg(long = "force")]
    pub force: bool,

    /// Do not preserve HTTP Last-Modified timestamp on downloaded files
    #[arg(long = "no-mtime")]
    pub no_mtime: bool,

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
    #[arg(long = "range", value_name = "RANGE")]
    pub range: Option<String>,

    /// Index range of posts / queued child galleries to download
    #[arg(long = "chapter-range", value_name = "RANGE")]
    pub chapter_range: Option<String>,

    /// Python-style metadata filter expression for files (e.g. "width >= 1000 and extension == 'png'")
    #[arg(long = "filter", value_name = "EXPR")]
    pub filter: Option<String>,

    /// Metadata filter expression for posts / queued child URLs
    #[arg(long = "chapter-filter", value_name = "EXPR")]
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
    #[arg(long = "abort", value_name = "N")]
    pub abort: Option<usize>,

    /// Terminate run after N consecutive skipped downloads
    #[arg(long = "terminate", value_name = "N")]
    pub terminate: Option<usize>,

    /// Path sanitization preset (`auto`, `unix`, `windows`, `windows+`, `ascii`, `ascii+`)
    #[arg(long = "path-restrict", value_name = "MODE")]
    pub path_restrict: Option<String>,

    /// Sleep duration between HTTP requests (seconds or `min-max`)
    #[arg(long = "sleep-request", value_name = "SECONDS")]
    pub sleep_request: Option<String>,

    /// Execute shell command after each downloaded file (`{}` = quoted path)
    #[arg(long = "exec", value_name = "CMD")]
    pub exec: Option<String>,

    /// Set file modification time from metadata field (default: date)
    #[arg(long = "mtime", value_name = "FIELD")]
    pub mtime_field: Option<String>,

    /// Convert Pixiv ugoira archives to FMT via ffmpeg (e.g. webm, mp4, gif)
    #[arg(long = "ugoira-conv", value_name = "FMT")]
    pub ugoira_conv: Option<String>,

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
    #[arg(long = "user-agent", value_name = "STRING")]
    pub user_agent: Option<String>,

    /// HTTP/HTTPS/SOCKS proxy URL
    #[arg(long = "proxy", value_name = "URL")]
    pub proxy: Option<String>,

    /// HTTP connection/request timeout in seconds
    #[arg(long = "timeout", value_name = "SECONDS")]
    pub timeout: Option<f64>,

    /// Force IPv4 socket binding
    #[arg(short = '4', long = "ipv4")]
    pub ipv4: bool,

    /// Force IPv6 socket binding
    #[arg(short = '6', long = "ipv6")]
    pub ipv6: bool,

    /// Skip TLS certificate verification
    #[arg(long = "no-check-certificate")]
    pub no_check_certificate: bool,

    /// HTTP retry count
    #[arg(long = "retries", value_name = "N")]
    pub retries: Option<u32>,

    /// Quiet mode (suppress non-essential output)
    #[arg(short = 'q', long = "quiet")]
    pub quiet: bool,

    /// Write status/log messages to FILE
    #[arg(long = "logfile", value_name = "FILE")]
    pub logfile: Option<PathBuf>,

    /// Write failed URLs to FILE
    #[arg(long = "errorfile", value_name = "FILE")]
    pub errorfile: Option<PathBuf>,

    /// Write URLs with no matching extractor to FILE
    #[arg(long = "unsupportedfile", value_name = "FILE")]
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
    #[arg(long = "clear-cache", value_name = "MODULE")]
    pub clear_cache: Option<String>,

    /// Verbose output
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,

    /// List supported extractors and exit
    #[arg(long = "list-extractors")]
    pub list_extractors: bool,
}
