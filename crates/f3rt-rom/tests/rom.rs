use std::fs;
use std::path::Path;

use f3rt_rom::manifest::{AudioDriverLayout, Chip, Game, InputConfig, Region};
use f3rt_rom::{RomSet, crc32, load_from, rom_region_crcs};
use f3rt_video::config::VideoConfig;

const FULL: &[u8] = &[1, 2, 3, 4];
const SHORT: &[u8] = &[1, 2];
const PADDED: &[u8] = &[1, 2, 0xff, 0xff];
const FULL_CRC: u32 = 0xb63c_fbcd;
const FULL_SHA1: &str = "12dada1fff4d4787ade3333147202c3b443e376f";
const PADDED_CRC: u32 = 0x245a_7ee8;
const PADDED_SHA1: &str = "157ce19d0d53ba1a269384f968794e7c273f5239";
const SHORT_CRC: u32 = 0xb6cc_4292;
const SHORT_SHA1: &str = "0ca623e2855f2c75c842ad302fe820e41b4d197d";
const PATCH_CRC: u32 = 0x538d_4d69;
const PATCH_SHA1: &str = "85d9651d9a399a67e015d047fd9e6a941e6b20bb";
const WRONG_SHA: &str = "0000000000000000000000000000000000000000";

const fn chip(
    file: &'static str,
    size: usize,
    crc: u32,
    sha1: &'static str,
    length: usize,
) -> Chip {
    Chip {
        file,
        size,
        crc,
        sha1,
        short_size: 0,
        short_crc: 0,
        short_sha1: "",
        offset: 0,
        stride: 1,
        group: 1,
        source_offset: 0,
        length,
        word_swap: false,
    }
}

const fn full_chip(file: &'static str) -> Chip {
    chip(file, FULL.len(), FULL_CRC, FULL_SHA1, FULL.len())
}

fn empty() -> Region {
    Region {
        size: 0,
        mapped_size: 0,
        fill: 0,
        chips: &[],
    }
}

fn region(size: usize, mapped_size: usize, fill: u8, chips: &'static [Chip]) -> Region {
    Region {
        size,
        mapped_size,
        fill,
        chips,
    }
}

fn game(id: &'static str, regions: [Region; 8]) -> Game {
    Game {
        id,
        pref_dir: "fixture-pref",
        video: VideoConfig {
            rotation: 1,
            sprite_lag: 2,
            visible_y: 8,
            visible_height: 240,
            extend: false,
            extended_alt_maps: true,
            full_resolution_alt_maps: true,
        },
        input: InputConfig {
            dial: true,
            six_button: true,
        },
        sound_bankswitch: true,
        sound_driver_layout: AudioDriverLayout::EarlyArabian,
        regions,
    }
}

fn with_chips<T>(files: &[(&str, &[u8])], test: impl FnOnce(&Path) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        fs::write(dir.path().join(name), bytes).unwrap();
    }
    test(dir.path())
}

fn load_sound(dir: &Path, sound: Region) -> Result<RomSet, String> {
    let manifest = [game(
        "fixture",
        [
            empty(),
            empty(),
            empty(),
            empty(),
            empty(),
            sound,
            empty(),
            empty(),
        ],
    )];
    load_from(&manifest, dir, "fixture")
}

fn assert_sound(files: &[(&str, &[u8])], expected: &[u8], sound: Region) {
    let bytes = with_chips(files, |dir| load_sound(dir, sound).unwrap().sound);
    assert_eq!(bytes, expected);
}

fn assert_sound_error(files: &[(&str, &[u8])], error: &str, sound: Region) {
    let result = with_chips(files, |dir| load_sound(dir, sound));
    let message = result.expect_err("expected chip verification to fail");
    assert!(
        message.starts_with(error),
        "expected prefix {error:?}, got {message:?}"
    );
}

const CHIP_FULL: [Chip; 1] = [full_chip("chip")];
const CHIP_MAIN: [Chip; 1] = [full_chip("main.bin")];
const CHIP_EEPROM: [Chip; 1] = [full_chip("eeprom.bin")];
const CHIP_MISSING: [Chip; 1] = [full_chip("missing.bin")];
const CHIP_WRONG_SHA: [Chip; 1] = [Chip {
    sha1: WRONG_SHA,
    ..full_chip("chip")
}];
const CHIP_UPPERCASE_SHA: [Chip; 1] = [Chip {
    sha1: "12DADA1FFF4D4787ADE3333147202C3B443E376F",
    ..full_chip("chip")
}];
const CHIP_SHORT: [Chip; 1] = [Chip {
    size: 4,
    crc: PADDED_CRC,
    sha1: PADDED_SHA1,
    short_size: 2,
    short_crc: SHORT_CRC,
    short_sha1: SHORT_SHA1,
    ..full_chip("chip")
}];
const CHIP_BAD_SHORT_SHA: [Chip; 1] = [Chip {
    short_sha1: WRONG_SHA,
    ..CHIP_SHORT[0]
}];
const CHIP_BAD_SHORT_CRC: [Chip; 1] = [Chip {
    short_crc: 0xffff_ffff,
    ..CHIP_SHORT[0]
}];
const CHIP_BAD_PADDED: [Chip; 1] = [Chip {
    crc: FULL_CRC,
    sha1: FULL_SHA1,
    ..CHIP_SHORT[0]
}];
const CHIP_GROUPED: [Chip; 1] = [Chip {
    group: 2,
    stride: 4,
    ..full_chip("chip")
}];
const CHIP_SWAPPED: [Chip; 1] = [Chip {
    source_offset: 1,
    length: 2,
    offset: 1,
    word_swap: true,
    ..full_chip("chip")
}];
const CHIP_ODD_SWAPPED: [Chip; 1] = [Chip {
    length: 3,
    word_swap: true,
    ..full_chip("chip")
}];
const CHIP_REPEATED: [Chip; 3] = [
    Chip {
        offset: 1,
        stride: 2,
        source_offset: 0,
        length: 2,
        ..full_chip("chip")
    },
    Chip {
        offset: 0,
        stride: 2,
        source_offset: 2,
        length: 2,
        ..full_chip("chip")
    },
    Chip {
        file: "patch",
        size: 4,
        crc: PATCH_CRC,
        sha1: PATCH_SHA1,
        short_size: 0,
        short_crc: 0,
        short_sha1: "",
        offset: 2,
        stride: 1,
        group: 1,
        source_offset: 0,
        length: 4,
        word_swap: false,
    },
];
const CHIP_CACHE_REUSE: [Chip; 2] = [
    full_chip("chip"),
    Chip {
        crc: 0xffff_ffff,
        sha1: WRONG_SHA,
        offset: 4,
        ..full_chip("chip")
    },
];

#[test]
fn unsupported_set_is_rejected() {
    let manifest = [game("fixture", [empty(); 8])];
    let error = load_from(&manifest, Path::new("."), "other").unwrap_err();
    assert_eq!(error, "Unsupported ROM set: other");
}

#[test]
fn metadata_and_all_regions_are_copied() {
    let manifest = [game(
        "fixture",
        [
            region(4, 4, 0, &CHIP_MAIN),
            empty(),
            empty(),
            empty(),
            empty(),
            empty(),
            empty(),
            region(4, 4, 0, &CHIP_EEPROM),
        ],
    )];
    let loaded = with_chips(&[("main.bin", FULL), ("eeprom.bin", FULL)], |dir| {
        load_from(&manifest, dir, "fixture").unwrap()
    });
    assert_eq!(loaded.name, "fixture");
    assert_eq!(loaded.pref_dir, "fixture-pref");
    assert_eq!(loaded.video.rotation, 1);
    assert_eq!(loaded.video.sprite_lag, 2);
    assert_eq!(loaded.video.visible_y, 8);
    assert_eq!(loaded.video.visible_height, 240);
    assert!(!loaded.video.extend);
    assert!(loaded.video.extended_alt_maps);
    assert!(loaded.video.full_resolution_alt_maps);
    assert!(loaded.input.dial && loaded.input.six_button);
    assert!(loaded.sound_bankswitch);
    assert_eq!(loaded.sound_driver_layout, 2);
    assert_eq!(loaded.main, FULL);
    assert_eq!(loaded.factory_eeprom, FULL);
    assert!(loaded.sprites.is_empty());
}

#[test]
fn missing_chip_is_rejected() {
    assert_sound_error(&[], "Cannot open ROM: ", region(4, 4, 0, &CHIP_MISSING));
}

#[test]
fn chip_validation_matches_runtime() {
    let full = || region(4, 4, 0, &CHIP_FULL);
    assert_sound_error(&[("chip", &[1, 2, 3])], "Wrong ROM length: ", full());
    assert_sound_error(&[("chip", &[1, 2, 3, 5])], "ROM CRC mismatch: ", full());
    assert_sound_error(
        &[("chip", FULL)],
        "ROM SHA1 mismatch: ",
        region(4, 4, 0, &CHIP_WRONG_SHA),
    );
    assert_sound(
        &[("chip", FULL)],
        FULL,
        region(4, 4, 0, &CHIP_UPPERCASE_SHA),
    );
    assert_sound(&[("chip", SHORT)], PADDED, region(4, 4, 0, &CHIP_SHORT));
    assert_sound_error(
        &[("chip", SHORT)],
        "ROM SHA1 mismatch: ",
        region(4, 4, 0, &CHIP_BAD_SHORT_SHA),
    );
    assert_sound_error(
        &[("chip", SHORT)],
        "ROM CRC mismatch: ",
        region(4, 4, 0, &CHIP_BAD_SHORT_CRC),
    );
    assert_sound_error(
        &[("chip", SHORT)],
        "Padded ROM integrity mismatch: ",
        region(4, 4, 0, &CHIP_BAD_PADDED),
    );
    assert_sound_error(
        &[("chip", &[1])],
        "Wrong ROM length: ",
        region(4, 4, 0, &CHIP_SHORT),
    );
}

#[test]
fn lane_placement_and_mirroring() {
    assert_sound(
        &[("chip", FULL)],
        &[
            1, 2, 0xff, 0xff, 3, 4, 0xff, 0xff, 1, 2, 0xff, 0xff, 3, 4, 0xff, 0xff,
        ],
        region(8, 16, 0xff, &CHIP_GROUPED),
    );
    assert_sound(
        &[("chip", FULL)],
        &[0, 3, 2, 0],
        region(4, 4, 0, &CHIP_SWAPPED),
    );
    assert_sound(
        &[("chip", FULL)],
        &[2, 1, 0, 0],
        region(4, 4, 0, &CHIP_ODD_SWAPPED),
    );
    assert_sound(
        &[("chip", FULL), ("patch", &[5, 6, 7, 8])],
        &[3, 1, 5, 6, 7, 8],
        region(6, 6, 0, &CHIP_REPEATED),
    );
    assert_sound(&[], &[], empty());
}

#[test]
fn repeated_lanes_reuse_the_first_read() {
    // The cache stores bytes from the first lane for a file; later lanes do not re-read or
    // re-validate the physical chip.
    assert_sound(
        &[("chip", FULL)],
        &[1, 2, 3, 4, 1, 2, 3, 4],
        region(8, 8, 0, &CHIP_CACHE_REUSE),
    );
}

#[test]
fn region_crcs_cover_the_seven_images() {
    let roms = RomSet {
        name: String::new(),
        video: VideoConfig::default(),
        pref_dir: String::new(),
        input: InputConfig::default(),
        sound_bankswitch: false,
        sound_driver_layout: 0,
        main: vec![1, 2],
        sprites: vec![3],
        sprites_hi: vec![4, 5],
        tiles: vec![6, 7, 8],
        tiles_hi: vec![9],
        sound: vec![10, 11],
        samples: vec![12, 13, 14],
        factory_eeprom: vec![15],
    };
    let crcs = rom_region_crcs(&roms);
    assert_eq!(
        crcs,
        [
            crc32(&roms.main),
            crc32(&roms.sprites),
            crc32(&roms.sprites_hi),
            crc32(&roms.tiles),
            crc32(&roms.tiles_hi),
            crc32(&roms.sound),
            crc32(&roms.samples),
        ]
    );
    assert_eq!(crcs[6], crc32(&[12, 13, 14]));
}
