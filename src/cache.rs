use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct Cache {
    conn: Mutex<Connection>,
    pub path: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheEntry {
    pub key: String,
    pub value: String,
    pub expires: i64,
}

pub fn default_cache_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CACHE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .filter(|v| !v.is_empty())
                .map(|home| PathBuf::from(home).join(".cache"))
        })?;
    Some(base.join("ald").join("cache.sqlite3"))
}

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

impl Cache {
    pub fn open(override_path: Option<&Path>) -> Result<Self> {
        let path = override_path
            .map(Path::to_path_buf)
            .or_else(default_cache_path)
            .unwrap_or_else(|| PathBuf::from(".ald-cache.sqlite3"));
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create cache directory {}", parent.display())
                })?;
            }
        }
        let conn = Connection::open(&path)
            .with_context(|| format!("failed to open cache {}", path.display()))?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS data (key TEXT PRIMARY KEY, value TEXT, expires INTEGER);",
        )
        .context("failed to initialize cache table")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
        Ok(Self {
            conn: Mutex::new(conn),
            path,
        })
    }

    pub fn get(&self, key: &str) -> Result<Option<String>> {
        let now = now_epoch();
        let conn = self.conn.lock().unwrap();
        let mut stmt =
            conn.prepare_cached("SELECT value, expires FROM data WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        if let Some(row) = rows.next()? {
            let value: String = row.get(0)?;
            let expires: i64 = row.get(1)?;
            if expires == 0 || expires > now {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    pub fn set(&self, key: &str, value: &str, ttl_secs: Option<i64>) -> Result<()> {
        let expires = match ttl_secs {
            Some(ttl) if ttl > 0 => now_epoch().saturating_add(ttl),
            _ => 0,
        };
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT OR REPLACE INTO data (key, value, expires) VALUES (?1, ?2, ?3)",
            params![key, value, expires],
        )?;
        Ok(())
    }

    pub fn stats(&self) -> Result<(usize, usize, usize)> {
        let now = now_epoch();
        let conn = self.conn.lock().unwrap();
        let total: i64 = conn.query_row("SELECT COUNT(*) FROM data", [], |r| r.get(0))?;
        let valid: i64 = conn.query_row(
            "SELECT COUNT(*) FROM data WHERE expires = 0 OR expires > ?1",
            params![now],
            |r| r.get(0),
        )?;
        let expired: i64 = conn.query_row(
            "SELECT COUNT(*) FROM data WHERE expires <> 0 AND expires <= ?1",
            params![now],
            |r| r.get(0),
        )?;
        Ok((total as usize, valid as usize, expired as usize))
    }

    pub fn list(&self, module: &str) -> Result<Vec<CacheEntry>> {
        let now = now_epoch();
        let conn = self.conn.lock().unwrap();
        let mut entries = Vec::new();
        let mut push_rows = |sql: &str, bind: Option<&str>, bind_ts: Option<i64>| -> Result<()> {
            let mut stmt = conn.prepare(sql)?;
            let mut rows = match (bind, bind_ts) {
                (Some(b), _) => stmt.query(params![b])?,
                (None, Some(ts)) => stmt.query(params![ts])?,
                (None, None) => stmt.query([])?,
            };
            while let Some(row) = rows.next()? {
                entries.push(CacheEntry {
                    key: row.get(0)?,
                    value: row.get(1)?,
                    expires: row.get(2)?,
                });
            }
            Ok(())
        };

        match module {
            "ALL" => push_rows("SELECT key, value, expires FROM data ORDER BY key", None, None)?,
            "VAL" => push_rows(
                "SELECT key, value, expires FROM data WHERE expires = 0 OR expires > ?1 ORDER BY key",
                None,
                Some(now),
            )?,
            "EXP" => push_rows(
                "SELECT key, value, expires FROM data WHERE expires <> 0 AND expires <= ?1 ORDER BY key",
                None,
                Some(now),
            )?,
            mod_name => {
                let pat = format!("%{}%", mod_name.to_ascii_lowercase());
                push_rows(
                    "SELECT key, value, expires FROM data WHERE lower(key) LIKE ?1 ORDER BY key",
                    Some(&pat),
                    None,
                )?;
            }
        }
        Ok(entries)
    }

    pub fn clear(&self, module: &str) -> Result<usize> {
        let now = now_epoch();
        let conn = self.conn.lock().unwrap();
        let changed = match module {
            "ALL" => conn.execute("DELETE FROM data", [])?,
            "EXP" => conn.execute(
                "DELETE FROM data WHERE expires <> 0 AND expires <= ?1",
                params![now],
            )?,
            mod_name => {
                let pat = format!("%{}%", mod_name.to_ascii_lowercase());
                conn.execute("DELETE FROM data WHERE lower(key) LIKE ?1", params![pat])?
            }
        };
        Ok(changed)
    }

    pub fn vacuum(&self) -> Result<(u64, u64)> {
        let before = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        let conn = self.conn.lock().unwrap();
        conn.execute_batch("VACUUM;")?;
        drop(conn);
        let after = std::fs::metadata(&self.path).map(|m| m.len()).unwrap_or(0);
        Ok((before, after))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_set_get_list_and_clear() {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("ald-kv-cache-{nanos}.sqlite3"));
        let cache = Cache::open(Some(&path)).unwrap();
        cache.set("pixiv:user:1", "val1", Some(3600)).unwrap();
        cache.set("reddit:sub:pics", "val2", None).unwrap();
        assert_eq!(cache.get("pixiv:user:1").unwrap().as_deref(), Some("val1"));
        assert_eq!(cache.stats().unwrap(), (2, 2, 0));
        assert_eq!(cache.list("pixiv").unwrap().len(), 1);
        assert_eq!(cache.clear("pixiv").unwrap(), 1);
        assert_eq!(cache.stats().unwrap(), (1, 1, 0));
        drop(cache);
        let _ = std::fs::remove_file(&path);
    }
}
