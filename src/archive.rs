use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::path::Path;
use std::sync::Mutex;

pub struct Archive {
    conn: Mutex<Connection>,
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create archive directory {}", parent.display()))?;
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open archive {}", path.display()))?;
        conn.execute_batch("CREATE TABLE IF NOT EXISTS archive (key TEXT PRIMARY KEY);")
            .context("failed to initialize archive table")?;
        Ok(Self { conn: Mutex::new(conn) })
    }

    pub fn contains(&self, key: &str) -> Result<bool> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare_cached("SELECT 1 FROM archive WHERE key = ?1")?;
        let mut rows = stmt.query(params![key])?;
        Ok(rows.next()?.is_some())
    }

    pub fn add(&self, key: &str) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute("INSERT OR IGNORE INTO archive (key) VALUES (?1)", params![key])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_roundtrip() {
        let path = std::env::temp_dir().join(format!("ald-archive-test-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let archive = Archive::open(&path).unwrap();
        assert!(!archive.contains("k1").unwrap());
        archive.add("k1").unwrap();
        assert!(archive.contains("k1").unwrap());
        archive.add("k1").unwrap();
        assert!(!archive.contains("k2").unwrap());
        drop(archive);
        let archive = Archive::open(&path).unwrap();
        assert!(archive.contains("k1").unwrap());
        drop(archive);
        let _ = std::fs::remove_file(&path);
    }
}
