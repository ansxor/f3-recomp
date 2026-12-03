//! `runtime/frontend/config_file.{hpp,cpp}`: small `key=value` config reader and atomic writer.

use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_CONFIG_BYTES: u64 = 32768;
const MAX_CONFIG_LINES: u32 = 512;
const MAX_CONFIG_LINE_BYTES: usize = 1024;

/// `read_config`: every non-comment line must contain `=`; `apply` may reject a pair with `error`.
pub fn read_config<F>(path: &Path, mut apply: F, error: &mut String) -> bool
where
    F: FnMut(&str, &str, &mut String) -> bool,
{
    error.clear();
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(io_error) if io_error.kind() == std::io::ErrorKind::NotFound => return true,
        Err(io_error) => {
            *error = io_error.to_string();
            return false;
        }
    };
    if metadata.len() > MAX_CONFIG_BYTES {
        *error = "Config exceeds 32 KiB or is unreadable".to_owned();
        return false;
    }
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(_) => {
            *error = "Cannot read config".to_owned();
            return false;
        }
    };
    let mut count = 0u32;
    for line in text.split_terminator('\n') {
        count += 1;
        if count > MAX_CONFIG_LINES || line.len() > MAX_CONFIG_LINE_BYTES {
            *error = "Config limits exceeded".to_owned();
            return false;
        }
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some(split) = line.find('=') else {
            *error = "Invalid config line".to_owned();
            return false;
        };
        if !apply(&line[..split], &line[split + 1..], error) {
            return false;
        }
    }
    true
}

/// `write_config_atomic`: same-directory temporary file keeps the replacement atomic.
pub fn write_config_atomic(path: &Path, text: &str, error: &mut String) -> bool {
    error.clear();
    if path.as_os_str().is_empty() {
        *error = "Invalid config path".to_owned();
        return false;
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(io_error) = std::fs::create_dir_all(parent)
    {
        *error = io_error.to_string();
        return false;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_nanos());
    let mut temporary = path.as_os_str().to_owned();
    temporary.push(format!(".tmp.{nanos}"));
    let temporary = std::path::PathBuf::from(temporary);
    let mut out = match OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&temporary)
    {
        Ok(out) => out,
        Err(_) => {
            *error = "Cannot create config temporary file".to_owned();
            return false;
        }
    };
    if out.write_all(text.as_bytes()).is_err() || out.flush().is_err() {
        *error = "Cannot write config".to_owned();
        let _ = std::fs::remove_file(&temporary);
        return false;
    }
    drop(out);
    if let Err(io_error) = std::fs::rename(&temporary, path) {
        *error = io_error.to_string();
        let _ = std::fs::remove_file(&temporary);
        return false;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    static COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempFile(PathBuf);

    impl TempFile {
        fn new() -> TempFile {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_nanos());
            let path = std::env::temp_dir().join(format!(
                "f3rt-config-{nanos}-{}.cfg",
                COUNTER.fetch_add(1, Ordering::Relaxed)
            ));
            TempFile(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }

        fn write(&self, text: &str) {
            std::fs::write(&self.0, text).expect("write config fixture");
        }
    }

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    #[test]
    fn missing_file_is_not_an_error() {
        let file = TempFile::new();
        let mut error = "stale".to_owned();
        let mut seen = 0;
        assert!(read_config(
            file.path(),
            |_, _, _| {
                seen += 1;
                true
            },
            &mut error
        ));
        assert!(error.is_empty());
        assert_eq!(seen, 0);
    }

    #[test]
    fn applies_pairs_and_skips_comments_and_blanks() {
        let file = TempFile::new();
        file.write("# comment\n\nalpha=1\nbeta=two=three\n");
        let mut pairs = Vec::new();
        let mut error = String::new();
        assert!(read_config(
            file.path(),
            |key, value, _| {
                pairs.push((key.to_owned(), value.to_owned()));
                true
            },
            &mut error
        ));
        assert_eq!(
            pairs,
            vec![
                ("alpha".to_owned(), "1".to_owned()),
                ("beta".to_owned(), "two=three".to_owned())
            ]
        );
    }

    #[test]
    fn invalid_line_rejects_with_error() {
        let file = TempFile::new();
        file.write("alpha 1\n");
        let mut error = String::new();
        assert!(!read_config(file.path(), |_, _, _| true, &mut error));
        assert_eq!(error, "Invalid config line");
    }

    #[test]
    fn apply_rejection_propagates_its_message() {
        let file = TempFile::new();
        file.write("alpha=1\n");
        let mut error = String::new();
        assert!(!read_config(
            file.path(),
            |key, _, reject| {
                *reject = format!("rejected {key}");
                false
            },
            &mut error
        ));
        assert_eq!(error, "rejected alpha");
    }

    #[test]
    fn oversized_file_is_rejected() {
        let file = TempFile::new();
        file.write(&"#".repeat(MAX_CONFIG_BYTES as usize + 1));
        let mut error = String::new();
        assert!(!read_config(file.path(), |_, _, _| true, &mut error));
        assert_eq!(error, "Config exceeds 32 KiB or is unreadable");
    }

    #[test]
    fn line_and_count_limits_are_enforced() {
        let file = TempFile::new();
        file.write(&format!("a={}\n", "x".repeat(MAX_CONFIG_LINE_BYTES)));
        let mut error = String::new();
        assert!(!read_config(file.path(), |_, _, _| true, &mut error));
        assert_eq!(error, "Config limits exceeded");

        let file = TempFile::new();
        let mut text = String::new();
        for line in 0..=MAX_CONFIG_LINES {
            text.push_str(&format!("k{line}=v\n"));
        }
        file.write(&text);
        let mut error = String::new();
        assert!(!read_config(file.path(), |_, _, _| true, &mut error));
        assert_eq!(error, "Config limits exceeded");
    }

    #[test]
    fn atomic_writer_replaces_contents_and_leaves_no_temporary() {
        let file = TempFile::new();
        let mut error = String::new();
        assert!(write_config_atomic(file.path(), "one=1\n", &mut error));
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "one=1\n");
        assert!(write_config_atomic(file.path(), "", &mut error));
        assert_eq!(std::fs::read_to_string(file.path()).unwrap(), "");
        let leftovers = std::fs::read_dir(file.path().parent().unwrap())
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                entry.file_name().to_string_lossy().starts_with(&format!(
                    "{}.tmp.",
                    file.path().file_name().unwrap().to_string_lossy()
                ))
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    #[test]
    fn empty_path_is_rejected() {
        let mut error = String::new();
        assert!(!write_config_atomic(Path::new(""), "x", &mut error));
        assert_eq!(error, "Invalid config path");
    }

    #[test]
    fn writer_creates_missing_parent_directories() {
        let file = TempFile::new();
        let nested = file.path().with_file_name(format!(
            "{}-dir/config.cfg",
            file.path().file_name().unwrap().to_string_lossy()
        ));
        let mut error = String::new();
        assert!(write_config_atomic(&nested, "a=b\n", &mut error));
        assert_eq!(std::fs::read_to_string(&nested).unwrap(), "a=b\n");
        let _ = std::fs::remove_dir_all(nested.parent().unwrap());
    }
}
