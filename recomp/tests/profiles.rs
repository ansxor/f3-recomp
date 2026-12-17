use std::fmt::Write;
use std::fs;
use std::path::Path;

use f3recomp::config::profile::RecordKind::{Hit, Miss};
use f3recomp::config::profile::{Profile, RecordKind, Region, Stats};
use proptest::prelude::*;

const HEADER: &str = "F3-BLOCK-PROFILE 1\n";

#[cfg(unix)]
mod native_paths {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::fs::symlink;
    use std::path::PathBuf;

    use f3recomp::emit::api::profile_merge;

    use super::*;

    fn names() -> impl Strategy<Value = (PathBuf, PathBuf)> {
        let invalid = prop_oneof![0x80u8..=0xbf, 0xc0u8..=0xc1, 0xf5u8..=0xff];
        let tail = prop::collection::vec(0x80u8..=0xff, 0..6);
        (invalid, tail, any::<bool>()).prop_map(|(first, mut bytes, nested)| {
            bytes.insert(0, first);
            let mut native = PathBuf::from(OsString::from_vec(bytes));
            if nested {
                native.push("run.profile");
            }
            let decoy = PathBuf::from(native.to_string_lossy().as_ref());
            (native, decoy)
        })
    }

    fn run(count: u64) -> String {
        format!("{HEADER}rom main 00000000 00000000 00000002\nhit main 00000000 00000000 {count}\n")
    }

    fn put(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    proptest! {
        #[test]
        fn write_then_load_uses_the_native_name(
            (native, decoy) in names(), count in 1u64..u64::MAX,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let native = dir.path().join(native);
            let decoy = dir.path().join(decoy);
            let source = dir.path().join("source");
            let expected = run(count);
            let other = run(count + 1);
            put(&source, &expected);
            let profile = Profile::load(source).unwrap();
            put(&decoy, &other);
            profile.write(&native).unwrap();
            prop_assert_eq!(fs::read_to_string(&native).unwrap(), expected);
            prop_assert_eq!(fs::read_to_string(&decoy).unwrap(), other);
            prop_assert_eq!(Profile::load(&native).unwrap(), profile);
            fs::remove_file(&decoy).unwrap();
            let loaded = Profile::load(&native).unwrap();
            prop_assert_eq!(loaded.count(Hit, Region::Main, 0, 0), Some(count));
        }

        #[test]
        fn missing_native_file_does_not_read_a_decoy((native, decoy) in names()) {
            let dir = tempfile::tempdir().unwrap();
            let native = dir.path().join(native);
            fs::create_dir_all(native.parent().unwrap()).unwrap();
            put(&dir.path().join(decoy), &run(1));
            prop_assert!(Profile::load(native).is_err());
        }

        #[test]
        fn merge_distinguishes_link_targets_with_the_same_display_name(
            (native, decoy) in names(), count in 2u64..u64::MAX,
        ) {
            let dir = tempfile::tempdir().unwrap();
            let native = dir.path().join(native);
            let decoy = dir.path().join(decoy);
            put(&native, &run(count));
            put(&decoy, &run(1));
            let link = |name: &str, target: &Path| {
                let path = dir.path().join(name);
                symlink(target, &path).unwrap();
                path.into_os_string().into_string().unwrap()
            };
            let first = link("first", &native);
            let alias = link("alias", &native);
            let second = link("second", &decoy);
            let out = dir.path().join("merged");
            let output = out.to_str().unwrap();
            let error = profile_merge(output, &[first.clone(), alias]).unwrap_err();
            prop_assert!(error.what.contains("duplicate input"));
            prop_assert!(!out.exists());
            let result = profile_merge(output, &[first, second]);
            prop_assert!(result.is_ok(), "{result:?}");
            prop_assert_eq!(fs::read_to_string(out).unwrap(), run(count + 1));
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Key {
    kind: RecordKind,
    rom: usize,
    offset: u32,
}

fn key() -> impl Strategy<Value = Key> {
    (prop_oneof![Just(Hit), Just(Miss)], 0usize..4, 0u32..4).prop_map(|(kind, rom, slot)| Key {
        kind,
        rom,
        offset: slot * 2,
    })
}

fn count() -> impl Strategy<Value = u64> {
    prop_oneof![4 => 1u64..=9, 3 => u64::MAX - 8..=u64::MAX, 1 => 1u64..=u64::MAX]
}

struct Rom {
    region: Region,
    crc: u32,
    base: u32,
}

impl Rom {
    fn name(&self) -> &'static str {
        match self.region {
            Region::Main => "main",
            Region::Sound => "sound",
        }
    }
}

type Row = (Key, u64);

fn load(path: &Path, roms: &[Rom], rows: &[Row], empty: u8, order: [u8; 4]) -> Profile {
    let mut lines = Vec::new();
    for &(key, count) in rows {
        let rom = &roms[key.rom];
        let pc = rom.base + key.offset;
        let kind = if key.kind == Hit { "hit" } else { "miss" };
        lines.push(format!(
            "{kind}\t{} {:08X} {pc:08X} {count}",
            rom.name(),
            rom.crc
        ));
    }
    for (index, rom) in roms.iter().enumerate() {
        if empty & (1 << index) != 0 || rows.iter().any(|(key, _)| key.rom == index) {
            let at = usize::from(order[index]) % (lines.len() + 1);
            let line = format!(
                "rom {} {:08X} {:08X} 00000008",
                rom.name(),
                rom.crc,
                rom.base
            );
            lines.insert(at, line);
        }
    }
    fs::write(path, format!("{HEADER}{}", lines.join("\r\n"))).unwrap();
    Profile::load(path).unwrap()
}

fn check(profile: &Profile, roms: &[Rom], rows: &[Row], empty: u8) {
    let mut canonical = HEADER.to_owned();
    let mut stats = Stats {
        identities: 0,
        executed: 0,
        cold_misses: 0,
    };
    let declared = rows.iter().fold(empty, |mask, (k, _)| mask | (1 << k.rom));
    for (index, rom) in roms.iter().enumerate() {
        if declared & (1 << index) != 0 {
            stats.identities += 1;
            writeln!(
                canonical,
                "rom {} {:08x} {:08x} 00000008",
                rom.name(),
                rom.crc,
                rom.base
            )
            .unwrap();
        }
    }
    for (kind, name) in [(Hit, "hit"), (Miss, "miss")] {
        for (index, rom) in roms.iter().enumerate() {
            for offset in [0, 2, 4, 6] {
                let key = Key {
                    kind,
                    rom: index,
                    offset,
                };
                let sum: u128 = rows
                    .iter()
                    .filter(|(k, _)| *k == key)
                    .map(|&(_, n)| u128::from(n))
                    .sum();
                let pc = rom.base + offset;
                let expected = (sum != 0).then_some(u64::try_from(sum).unwrap_or(u64::MAX));
                let actual = profile.count(kind, rom.region, rom.crc, pc);
                assert_eq!(actual, expected, "{key:?}");
                if let Some(n) = expected {
                    match kind {
                        Hit => stats.executed += 1,
                        Miss => stats.cold_misses += 1,
                    }
                    writeln!(
                        canonical,
                        "{name} {} {:08x} {pc:08x} {n}",
                        rom.name(),
                        rom.crc
                    )
                    .unwrap();
                }
            }
        }
    }
    assert_eq!(profile.stats(), stats);
    assert_eq!(profile.render(), canonical);
}

proptest! {
    #[test]
    fn shuffled_profiles_sum_per_identity_kind_and_pc(
        crc in prop_oneof![Just(0u32), Just(0x7fff_ffff), 0u32..=0x7fff_ffff],
        focus in key(), repeated in (count(), count(), count()),
        mut a in prop::collection::vec((key(), count()), 0..24),
        mut b in prop::collection::vec((key(), count()), 0..24),
        extra in any::<[u8; 2]>(), order in any::<[[u8; 4]; 2]>(),
    ) {
        let roms = [Region::Main, Region::Sound].map(|region| [
            Rom { region, crc, base: 0 },
            Rom { region, crc: crc | 0x8000_0000, base: u32::MAX - 7 },
        ]);
        let roms = roms.as_flattened();
        a.insert(0, (focus, repeated.0));
        a.push((focus, repeated.1));
        b.push((focus, repeated.2));
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.profile");
        let left = load(&path, roms, &a, extra[0], order[0]);
        let right = load(&path, roms, &b, extra[1], order[1]);
        check(&left, roms, &a, extra[0]);
        check(&right, roms, &b, extra[1]);
        let merged = left.merge(&right).unwrap();
        prop_assert_eq!(&merged, &right.merge(&left).unwrap());
        a.extend(b);
        check(&merged, roms, &a, extra[0] | extra[1]);
        merged.write(&path).unwrap();
        prop_assert_eq!(Profile::load(path).unwrap(), merged);
    }
}
