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

    /// Load configuration from FILE
    #[arg(short = 'c', long = "config", value_name = "FILE")]
    pub config: Option<PathBuf>,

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

    /// Do not download anything, print paths instead
    #[arg(short = 's', long = "simulate")]
    pub simulate: bool,

    /// Do not keep .part files while downloading
    #[arg(long = "no-part")]
    pub no_part: bool,

    /// Download files even if they already exist
    #[arg(long = "force")]
    pub force: bool,

    /// Netscape cookies.txt file
    #[arg(short = 'C', long = "cookies", value_name = "FILE")]
    pub cookies: Option<PathBuf>,

    /// Load cookies from a browser profile (chrome, chromium, brave, edge,
    /// firefox, zen, ...; `auto` detects an installed browser).
    /// Also accepts `chrome:<profile-dir>` / `firefox:<profile-dir>`.
    #[arg(long = "cookies-from-browser", value_name = "BROWSER", num_args = 0..=1, default_missing_value = "auto")]
    pub cookies_from_browser: Option<Option<String>>,

    /// User-Agent header
    #[arg(long = "user-agent", value_name = "STRING")]
    pub user_agent: Option<String>,

    /// HTTP retry count
    #[arg(long = "retries", value_name = "N")]
    pub retries: Option<u32>,

    /// Verbose output
    #[arg(short = 'v', long = "verbose")]
    pub verbose: bool,

    /// List supported extractors and exit
    #[arg(long = "list-extractors")]
    pub list_extractors: bool,
}
