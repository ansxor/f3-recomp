use std::fs;
use std::path::Path;

use f3recomp::config::exclusion::Cpu::{Main, Sound};
use f3recomp::config::profile::RecordKind::{Hit, Miss};
use f3recomp::config::profile::{Profile, Stats};

fn load(text: &str) -> Profile {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("in.profile");
    fs::write(&path, format!("F3-BLOCK-PROFILE 1\n{text}")).unwrap();
    Profile::load(&path).unwrap()
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

const CANONICAL: &str = "F3-BLOCK-PROFILE 1\n\
rom main 00000001 00000000 00000008\n\
rom main deadbeef 00000000 00000010\n\
rom sound 00000002 00c00000 00000004\n\
hit main 00000001 00000002 3\n\
hit main 00000001 00000004 18446744073709551615\n\
hit main deadbeef 00000008 7\n\
hit sound 00000002 00c00002 1\n\
miss main 00000001 00000006 2\n";

#[test]
fn canonical_file() {
    // Rows arrive shuffled, and the high CRC sorts after the low one.
    let profile = load(
        "rom sound 00000002 00c00000 00000004\n\
         rom main deadbeef 00000000 00000010\n\
         hit sound 00000002 00c00002 1\n\
         hit main deadbeef 00000008 7\n\
         rom main 00000001 00000000 00000008\n\
         miss main 00000001 00000006 2\n\
         hit main 00000001 00000004 18446744073709551615\n\
         hit main 00000001 00000002 1\n\
         hit main 00000001 00000002 2\n",
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.profile");
    profile.write(&path).unwrap();
    assert_eq!(read(&path), CANONICAL);
}

#[test]
fn write_and_load() {
    let profile = load(&CANONICAL["F3-BLOCK-PROFILE 1\n".len()..]);
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.profile");
    profile.write(&path).unwrap();
    let again = Profile::load(&path).unwrap();
    assert_eq!(again.count(Hit, Main, 1, 2), Some(3));
    assert_eq!(
        again.count(Hit, Main, 1, 4),
        Some(u64::MAX),
        "saturated count survives"
    );
    assert_eq!(again.count(Hit, Main, 0xdeadbeef, 8), Some(7));
    assert_eq!(again.count(Hit, Sound, 2, 0xc00002), Some(1));
    assert_eq!(again.count(Miss, Main, 1, 6), Some(2));
    assert_eq!(again.count(Hit, Main, 1, 8), None);
    assert_eq!(
        again.stats(),
        Stats {
            identities: 3,
            executed: 4,
            cold_misses: 1
        }
    );
    let second = dir.path().join("again.profile");
    again.write(&second).unwrap();
    assert_eq!(read(&path), read(&second), "writing is stable");
}

#[cfg(unix)]
#[test]
fn load_distinguishes_native_path_from_its_lossy_display() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(OsStr::from_bytes(b"\xff.profile"));
    fs::write(dir.path().join("\u{fffd}.profile"), "F3-BLOCK-PROFILE 1\n").unwrap();
    fs::write(&path, CANONICAL).unwrap();

    let profile = Profile::load(&path).unwrap();
    assert_eq!(profile.count(Hit, Main, 1, 2), Some(3));
}

#[test]
fn merge_write_and_load() {
    let left = load(
        "rom main 00000001 00000000 00000008\nhit main 00000001 00000002 18446744073709551615\nhit main 00000001 00000004 5\n",
    );
    let right = load(
        "rom main 00000001 00000000 00000008\nrom main 00000002 00000000 00000008\nhit main 00000001 00000002 3\n\
         hit main 00000002 00000006 4\nmiss main 00000001 00000004 1\n",
    );
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("merged.profile");
    left.merge(&right).unwrap().write(&path).unwrap();
    let merged = Profile::load(&path).unwrap();
    assert_eq!(merged.count(Hit, Main, 1, 2), Some(u64::MAX), "saturates");
    assert_eq!(merged.count(Hit, Main, 1, 4), Some(5), "left only");
    assert_eq!(
        merged.count(Hit, Main, 2, 6),
        Some(4),
        "right only identity"
    );
    assert_eq!(merged.count(Miss, Main, 1, 4), Some(1));
    assert_eq!(
        merged.stats(),
        Stats {
            identities: 2,
            executed: 3,
            cold_misses: 1
        }
    );
}

#[cfg(unix)]
#[test]
fn merge_compares_symlink_targets_by_path_not_display_name() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::symlink;

    use f3recomp::emit::api::profile_merge;

    let dir = tempfile::tempdir().unwrap();
    let native = dir.path().join(OsStr::from_bytes(b"\x80"));
    let replacement = dir.path().join("\u{fffd}");
    for (path, count) in [(&native, 1), (&replacement, 2)] {
        let text = format!(
            "F3-BLOCK-PROFILE 1\nrom main 00000001 00000000 00000002\nhit main 00000001 00000000 {count}\n"
        );
        fs::write(path, text).unwrap();
    }
    let link = |name: &str, target: &Path| {
        let path = dir.path().join(name);
        symlink(target, &path).unwrap();
        path.into_os_string().into_string().unwrap()
    };
    let output = dir.path().join("merged.profile");
    let output = output.to_str().unwrap();
    let mut inputs = [link("first", &native), link("alias", &native)];
    assert!(profile_merge(output, &inputs).is_err());
    inputs[1] = link("second", &replacement);
    profile_merge(output, &inputs).unwrap();
    let merged = Profile::load(output).unwrap();
    assert_eq!(merged.count(Hit, Main, 1, 0), Some(3));
}
