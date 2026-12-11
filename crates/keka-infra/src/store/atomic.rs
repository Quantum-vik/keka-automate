use std::fs;
use std::io::{self, Write as _};
use std::path::Path;

use tempfile::NamedTempFile;

// Temp file and rename, so a crash never leaves a half-written file; the temp file is 0600.
pub fn write_file_atomically(path: &Path, contents: &[u8]) -> io::Result<()> {
    let parent_dir = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent_dir)?;
    let mut temp_file = NamedTempFile::new_in(parent_dir)?;
    temp_file.write_all(contents)?;
    temp_file.as_file().sync_all()?;
    temp_file.persist(path)?;
    Ok(())
}
