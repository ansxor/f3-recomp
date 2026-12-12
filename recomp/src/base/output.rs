use std::fs;
use std::path::Path;

use super::error::Result;

pub type Output = Vec<(String, String)>;

fn write_if_changed(path: &Path, contents: &[u8]) -> Result<()> {
    let unchanged = fs::read(path).is_ok_and(|existing| existing == contents);
    if !unchanged {
        fs::write(path, contents)?;
    }
    Ok(())
}

pub fn write<S: AsRef<[u8]>>(dir: impl AsRef<Path>, files: &[(String, S)]) -> Result<()> {
    let dir = dir.as_ref();
    fs::create_dir_all(dir)?;
    for (name, contents) in files {
        write_if_changed(&dir.join(name), contents.as_ref())?;
    }
    Ok(())
}

pub fn write_file(path: impl AsRef<Path>, contents: impl AsRef<[u8]>) -> Result<()> {
    let path = path.as_ref();
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    write_if_changed(path, contents.as_ref())
}
