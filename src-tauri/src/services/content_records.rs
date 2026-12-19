//! Read-only projection of installed content records used by instance previews.
//! The content market owns the record schema and lifecycle.

use std::path::{Path, PathBuf};

use crate::error::KernelError;
use crate::services::database::DatabaseService;

pub(crate) fn installed_content_preview(
    db: &DatabaseService, instance: &Path,
) -> Result<Vec<(PathBuf, Option<String>)>, KernelError> {
    db.with_conn(|conn| {
        let prefix = format!("{}{}", instance.to_string_lossy(), std::path::MAIN_SEPARATOR);
        // Receipts use a canonical path; download records may use ordinary Windows paths.
        #[cfg(windows)]
        let ordinary = prefix.strip_prefix(r"\\?\UNC\").map(|rest| format!(r"\\{rest}"))
            .or_else(|| prefix.strip_prefix(r"\\?\").map(str::to_owned));
        #[cfg(not(windows))]
        let ordinary: Option<String> = None;
        let collation = if cfg!(windows) { "NOCASE" } else { "BINARY" };
        let sql = format!(
            "SELECT dest, name FROM module_content_download_record
             WHERE state = 'installed' AND (substr(dest, 1, length(?1)) = ?1 COLLATE {collation}
                OR substr(dest, 1, length(?2)) = ?2 COLLATE {collation})
             ORDER BY 1, 2 DESC"
        );
        let mut statement = conn.prepare(&sql)?;
        let rows = statement.query_map(rusqlite::params![prefix, ordinary], |row| {
            Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
        })?;
        rows.collect::<Result<_, _>>().map_err(KernelError::from)
    })
}
