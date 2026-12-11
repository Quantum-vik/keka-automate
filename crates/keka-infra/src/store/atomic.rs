//! The one writer every data file goes through: a unique temporary file beside the target,
//! synced, then renamed over it, so a crash mid-write never leaves a half-written file. The
//! temporary file is owner-only (0600) on unix and removed if anything fails.

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use tempfile::NamedTempFile;

/// Replaces `path` with `contents`, creating its folder if needed.
///
/// # Errors
/// Creating the folder, writing the temporary file or the rename failed.
pub fn write_file_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent_dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent_dir)?;
    let mut temp_file = NamedTempFile::new_in(parent_dir)?;
    temp_file.write_all(contents)?;
    temp_file.as_file().sync_all()?;
    temp_file.persist(path)?;
    Ok(())
}
