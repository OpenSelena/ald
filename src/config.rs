use anyhow::{Context, Result};
use serde_json::Value;
use std::path::PathBuf;

use crate::cli::Cli;

pub struct RuntimeConfig {
    pub file: Value,
    pub base_dir: PathBuf,
    pub directory: Option<String>,
    pub filename: Option<String>,
    pub user_agent: Option<String>,
    pub cookie_file: Option<PathBuf>,
    pub browser_cookies: Option<String>,
    pub archive_path: Option<PathBuf>,
    pub jobs: usize,
    pub retries: u32,
    pub simulate: bool,
    pub force: bool,
    pub no_part: bool,
    pub verbose: bool,
}

impl RuntimeConfig {
    pub fn from_cli(args: &Cli) -> Result<Self> {
        let mut file = load_config_file(args.config.as_deref())?;
        apply_options(&mut file, &args.options)?;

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
        let cookie_file = args
            .cookies
            .clone()
            .or_else(|| str_at(&file, &["cookies"]).map(PathBuf::from));
        let browser_cookies = match &args.cookies_from_browser {
            Some(Some(value)) => Some(value.clone()),
            Some(None) => Some("auto".to_string()),
            None => str_at(&file, &["extractor", "base", "cookies-from-browser"])
                .map(str::to_string)
                .or_else(|| str_at(&file, &["cookies-from-browser"]).map(str::to_string)),
        };

        Ok(Self {
            file,
            base_dir: args.destination.clone(),
            directory: args.directory.clone(),
            filename: args.filename.clone(),
            user_agent,
            cookie_file,
            browser_cookies,
            archive_path: args.archive.clone(),
            jobs,
            retries,
            simulate: args.simulate,
            force: args.force,
            no_part: args.no_part,
            verbose: args.verbose,
        })
    }

    /// Look up an extractor option: `extractor.<category>.<key>`, then `extractor.base.<key>`.
    pub fn extractor_value(&self, category: &str, key: &str) -> Option<&Value> {
        let extractor = self.file.get("extractor")?;
        extractor
            .get(category)
            .and_then(|v| v.get(key))
            .or_else(|| extractor.get("base").and_then(|v| v.get(key)))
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

fn str_at<'a>(value: &'a Value, path: &[&str]) -> Option<&'a str> {
    let mut current = value;
    for key in path {
        current = current.get(key)?;
    }
    current.as_str()
}

fn load_config_file(explicit: Option<&std::path::Path>) -> Result<Value> {
    let path = match explicit {
        Some(path) => Some(path.to_path_buf()),
        None => default_config_path().filter(|p| p.exists()),
    };
    let Some(path) = path else {
        return Ok(Value::Object(Default::default()));
    };
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("failed to read config file {}", path.display()))?;
    if text.trim().is_empty() {
        return Ok(Value::Object(Default::default()));
    }
    serde_json::from_str(&text).with_context(|| format!("failed to parse config file {}", path.display()))
}

fn default_config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".config")))?;
    Some(base.join("ald").join("config.json"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn config_with(file: Value) -> RuntimeConfig {
        RuntimeConfig {
            file,
            base_dir: PathBuf::from("."),
            directory: None,
            filename: None,
            user_agent: None,
            cookie_file: None,
            browser_cookies: None,
            archive_path: None,
            jobs: 4,
            retries: 3,
            simulate: false,
            force: false,
            no_part: false,
            verbose: false,
        }
    }

    #[test]
    fn extractor_lookup_prefers_category_then_base() {
        let cfg = config_with(json!({
            "extractor": {
                "base": {"filename": "{id}.{extension}", "directory": "{category}"},
                "e621": {"filename": "e621_{id}.{extension}"}
            }
        }));
        assert_eq!(
            cfg.extractor_value("e621", "filename").and_then(Value::as_str),
            Some("e621_{id}.{extension}")
        );
        assert_eq!(cfg.filename_format("e621", "default"), "e621_{id}.{extension}");
        assert_eq!(cfg.filename_format("bluesky", "default"), "{id}.{extension}");
        assert_eq!(cfg.directory_format("bluesky", "fallback"), "{category}");
    }

    #[test]
    fn cli_formats_override_config() {
        let mut cfg = config_with(json!({
            "extractor": {"base": {"directory": "from-config"}}
        }));
        cfg.directory = Some("from-cli".into());
        assert_eq!(cfg.directory_format("anything", "default"), "from-cli");
        cfg.directory = None;
        assert_eq!(cfg.directory_format("anything", "default"), "from-config");
        // a category without its own value still inherits extractor.base
        assert_eq!(cfg.directory_format("other", "from-default"), "from-config");
        let bare = config_with(json!({"extractor": {}}));
        assert_eq!(bare.directory_format("other", "from-default"), "from-default");
    }

    #[test]
    fn applies_dash_o_options() {
        let mut file = json!({});
        apply_options(
            &mut file,
            &[
                "filename={id}.{extension}".into(),
                "downloader.http.retries=7".into(),
                "extractor.bluesky.reposts=true".into(),
                "extractor.base.directory=\"{category}\"".into(),
            ],
        )
        .unwrap();
        assert_eq!(
            file.pointer("/extractor/base/filename").and_then(Value::as_str),
            Some("{id}.{extension}")
        );
        assert_eq!(file.pointer("/downloader/http/retries").and_then(Value::as_u64), Some(7));
        assert_eq!(file.pointer("/extractor/bluesky/reposts").and_then(Value::as_bool), Some(true));
        assert_eq!(
            file.pointer("/extractor/base/directory").and_then(Value::as_str),
            Some("{category}")
        );
        assert!(apply_options(&mut file, &["no-equals".into()]).is_err());
    }
}
