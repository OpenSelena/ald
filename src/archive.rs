use anyhow::{Context, Result};
use rusqlite::{params, Connection};
use std::collections::HashSet;
use std::path::Path;
use std::sync::Mutex;

struct ArchiveInner {
    conn: Connection,
    tables: HashSet<String>,
}

pub struct Archive {
    inner: Mutex<ArchiveInner>,
}

pub fn sanitize_table_name(raw: Option<&str>) -> String {
    let cleaned: String = raw
        .unwrap_or("archive")
        .trim()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
        .collect();
    if cleaned.is_empty() || cleaned.chars().next().is_some_and(|c| c.is_ascii_digit()) {
        "archive".to_string()
    } else {
        cleaned
    }
}

fn validate_pragma(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '=' | ' ' | '.' | '\''))
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

impl Archive {
    pub fn open(path: &Path) -> Result<Self> {
        Self::open_with_options(path, None, &[])
    }

    pub fn open_with_options(
        path: &Path,
        default_table: Option<&str>,
        pragmas: &[String],
    ) -> Result<Self> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).with_context(|| {
                    format!("failed to create archive directory {}", parent.display())
                })?;
            }
        }
        let conn = Connection::open(path)
            .with_context(|| format!("failed to open archive {}", path.display()))?;
        for raw_pragma in pragmas {
            if let Some(stmt) = validate_pragma(raw_pragma) {
                let sql = if stmt.to_ascii_uppercase().starts_with("PRAGMA ") {
                    format!("{stmt};")
                } else {
                    format!("PRAGMA {stmt};")
                };
                conn.execute_batch(&sql)
                    .with_context(|| format!("failed to apply archive pragma '{raw_pragma}'"))?;
            }
        }
        let table = sanitize_table_name(default_table);
        conn.execute_batch(&format!(
            "CREATE TABLE IF NOT EXISTS \"{table}\" (key TEXT PRIMARY KEY);"
        ))
        .context("failed to initialize archive table")?;
        let mut tables = HashSet::new();
        tables.insert(table);
        Ok(Self {
            inner: Mutex::new(ArchiveInner { conn, tables }),
        })
    }

    fn ensure_table(inner: &mut ArchiveInner, raw_table: Option<&str>) -> Result<String> {
        let table = sanitize_table_name(raw_table);
        if !inner.tables.contains(&table) {
            inner.conn.execute_batch(&format!(
                "CREATE TABLE IF NOT EXISTS \"{table}\" (key TEXT PRIMARY KEY);"
            ))?;
            inner.tables.insert(table.clone());
        }
        Ok(table)
    }

    pub fn contains(&self, key: &str) -> Result<bool> {
        self.contains_in(None, key)
    }

    pub fn contains_in(&self, table: Option<&str>, key: &str) -> Result<bool> {
        let mut inner = self.inner.lock().unwrap();
        let table = Self::ensure_table(&mut inner, table)?;
        let sql = format!("SELECT 1 FROM \"{table}\" WHERE key = ?1");
        let mut stmt = inner.conn.prepare_cached(&sql)?;
        let mut rows = stmt.query(params![key])?;
        Ok(rows.next()?.is_some())
    }

    pub fn add(&self, key: &str) -> Result<()> {
        self.add_in(None, key)
    }

    pub fn add_in(&self, table: Option<&str>, key: &str) -> Result<()> {
        let mut inner = self.inner.lock().unwrap();
        let table = Self::ensure_table(&mut inner, table)?;
        let sql = format!("INSERT OR IGNORE INTO \"{table}\" (key) VALUES (?1)");
        inner.conn.execute(&sql, params![key])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_roundtrip() {
        let path =
            std::env::temp_dir().join(format!("ald-archive-test-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let archive = Archive::open_with_options(
            &path,
            Some("custom_items"),
            &["synchronous=NORMAL".into()],
        )
        .unwrap();
        assert!(!archive.contains_in(Some("custom_items"), "k1").unwrap());
        archive.add_in(Some("custom_items"), "k1").unwrap();
        assert!(archive.contains_in(Some("custom_items"), "k1").unwrap());
        assert!(!archive.contains_in(Some("other_tab"), "k1").unwrap());
        archive.add_in(Some("other_tab"), "k1").unwrap();
        assert!(archive.contains_in(Some("other_tab"), "k1").unwrap());
        drop(archive);
        let archive = Archive::open_with_options(&path, Some("custom_items"), &[]).unwrap();
        assert!(archive.contains_in(Some("custom_items"), "k1").unwrap());
        assert!(archive.contains_in(Some("other_tab"), "k1").unwrap());
        drop(archive);
        let _ = std::fs::remove_file(&path);
    }
}
