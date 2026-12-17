use std::fs;
use std::path::Path;

use f3recomp::config::Config;
use f3recomp::config::rom_manifest::{Region, RomManifest};

const FIXTURE: &str = "[game]\nid = \"fixture\"\n[rom]\nsize = 4\ninterleave = 1\n[[rom.lanes]]\nfile = \"unused\"\nsize = 4\n\
crc = \"b63cfbcd\"\nsha1 = \"12dada1fff4d4787ade3333147202c3b443e376f\"\n\
[sprites]\nsize = 0\n[sprites_hi]\nsize = 0\n[tiles]\nsize = 0\n[tiles_hi]\nsize = 0\n[samples]\nsize = 0\n";

const CHIPSPEC: &str = "file = \"chip\"\nsize = 4\ncrc = \"b63cfbcd\"\nsha1 = \"12dada1fff4d4787ade3333147202c3b443e376f\"\n";

const SHORT_FIELDS: &str = "file = \"chip\"\nsize = 4\ncrc = \"245a7ee8\"\nsha1 = \"157ce19d0d53ba1a269384f968794e7c273f5239\"\n\
short_size = 2\nshort_crc = \"b6cc4292\"\n";

const SHORT_SHA: &str = "0ca623e2855f2c75c842ad302fe820e41b4d197d";
const FULL: &[u8] = &[1, 2, 3, 4];
const SHORT: &[u8] = &[1, 2];
const WRONG_SHA: &str = "0000000000000000000000000000000000000000";

fn short_with_sha(sha1: &str) -> String {
    format!("{SHORT_FIELDS}short_sha1 = \"{sha1}\"\n")
}

fn sound(size: usize, settings: &str, lanes: &[String]) -> String {
    let tables: String = lanes
        .iter()
        .map(|lane| format!("[[sound.lanes]]\n{lane}"))
        .collect();
    format!("[sound]\nsize = {size}\n{settings}{tables}")
}

fn config(source: &str) -> Config {
    Config::of_string("fixture/config.toml", source).unwrap()
}

fn with_chips<T>(files: &[(&str, &[u8])], test: impl FnOnce(&Path) -> T) -> T {
    let dir = tempfile::tempdir().unwrap();
    for (name, bytes) in files {
        fs::write(dir.path().join(name), bytes).unwrap();
    }
    test(dir.path())
}

fn load(sound: &str, rom_dir: &Path) -> f3recomp::Result<Vec<u8>> {
    let configs = [config(&format!("{FIXTURE}{sound}"))];
    let manifest = RomManifest::of_configs(&configs)?;
    Ok(manifest
        .load_region("fixture", Region::Sound, rom_dir)?
        .bytes
        .to_vec())
}

fn assert_image(files: &[(&str, &[u8])], expected: &[u8], spec: &str) {
    assert_eq!(
        with_chips(files, |dir| load(spec, dir)).unwrap(),
        expected,
        "image bytes"
    );
}

fn assert_rejected(chip: &[u8], error: &str, spec: &str) {
    let result = with_chips(&[("chip", chip)], |dir| load(spec, dir));
    assert_eq!(
        result.expect_err("expected chip verification to fail").what,
        error
    );
}

#[test]
fn known_main_rom_keys_load() {
    with_chips(&[("unused", FULL)], |dir| {
        let configs = [config(&format!("{FIXTURE}[sound]\nsize = 0\n"))];
        let image = RomManifest::of_configs(&configs)
            .unwrap()
            .load_region("fixture", Region::Rom, dir)
            .unwrap();
        assert_eq!(&image.bytes[..], FULL);
    });
}

#[test]
fn grouped_graphics_and_sparse_samples() {
    let source = format!(
        "[game]\nid = \"fixture\"\n[rom]\nsize = 4\ninterleave = 1\n[[rom.lanes]]\n{CHIPSPEC}[sprites]\nsize = 0\n[sprites_hi]\nsize = 0\n\
         [tiles]\nsize = 8\n[[tiles.lanes]]\n{CHIPSPEC}group = 2\nstride = 4\n[[tiles.lanes]]\nfile = \"patch\"\nsize = 4\n\
         crc = \"538d4d69\"\nsha1 = \"85d9651d9a399a67e015d047fd9e6a941e6b20bb\"\noffset = 2\ngroup = 2\nstride = 4\n\
         [tiles_hi]\nsize = 0\n[sound]\nsize = 0\n[samples]\nsize = 12\n[[samples.lanes]]\n{CHIPSPEC}offset = 4\nstride = 2\n"
    );
    let configs = [config(&source)];
    let manifest = RomManifest::of_configs(&configs).unwrap();
    with_chips(&[("chip", FULL), ("patch", &[5, 6, 7, 8])], |dir| {
        let image = |region| {
            manifest
                .load_region("fixture", region, dir)
                .unwrap()
                .bytes
                .to_vec()
        };
        assert_eq!(
            image(Region::Tiles),
            [1, 2, 5, 6, 3, 4, 7, 8],
            "grouped tiles"
        );
        assert_eq!(
            image(Region::Samples),
            [0, 0, 0, 0, 1, 0, 2, 0, 3, 0, 4, 0],
            "zero-filled sample gaps"
        );
        assert!(image(Region::TilesHi).is_empty(), "absent high tile plane");
    });
}

fn check_driver_layout(settings: &str, enumerator: &str) {
    let configs = [config(&format!("{FIXTURE}{}", sound(0, settings, &[])))];
    let rust = RomManifest::of_configs(&configs).unwrap().render();
    let wanted = format!("crate::manifest::AudioDriverLayout::{enumerator},");
    assert!(rust.contains(&wanted), "missing {wanted:?} in {rust}");
}

#[test]
fn sound_driver_layouts() {
    check_driver_layout("", "Standard");
    check_driver_layout("driver_layout = \"standard\"\n", "Standard");
    check_driver_layout("driver_layout = \"early\"\n", "Early");
    check_driver_layout("driver_layout = \"early_arabian\"\n", "EarlyArabian");
}

#[test]
fn rust_manifest_renders_games_and_layouts() {
    let configs = [config(&format!(
        "{FIXTURE}[sound]\nsize = 0\ndriver_layout = \"early_arabian\"\n"
    ))];
    let rust = RomManifest::of_configs(&configs).unwrap().render();
    assert!(
        rust.starts_with("// Generated by recomp/compile/roms.py. No ROM data.\n"),
        "{rust}"
    );
    for needle in [
        "pub static GAMES: &[crate::manifest::Game] = &[",
        "id: \"fixture\",",
        "pref_dir: \"fixture\",",
        "crate::manifest::AudioDriverLayout::EarlyArabian,",
        "crate::manifest::InputConfig { dial: false, six_button: false },",
        "sound_bankswitch: false,",
        "file: \"unused\",",
        "size: 4,",
        "crc: 0xb63cfbcd,",
        "sha1: \"12dada1fff4d4787ade3333147202c3b443e376f\",",
        "word_swap: false,",
    ] {
        assert!(rust.contains(needle), "missing {needle:?} in {rust}");
    }
    assert_eq!(
        rust.matches("crate::manifest::Region {").count(),
        8,
        "eight regions per game"
    );
}

#[test]
fn rust_manifest_escapes_strings() {
    let source = format!(
        "[game]\nid = \"quote\\\"\\\\\"\n[rom]\nsize = 4\ninterleave = 1\n[[rom.lanes]]\n{CHIPSPEC}\
         [sprites]\nsize = 0\n[sprites_hi]\nsize = 0\n[tiles]\nsize = 0\n[tiles_hi]\nsize = 0\n\
         [sound]\nsize = 0\ndriver_layout = \"early\"\n[samples]\nsize = 0\n"
    );
    let configs = [config(&source)];
    let rust = RomManifest::of_configs(&configs).unwrap().render();
    assert!(rust.contains("id: \"quote\\\"\\\\\","), "{rust}");
    assert!(rust.contains("pref_dir: \"quote\\\"\\\\\","), "{rust}");
    assert!(
        rust.contains("crate::manifest::AudioDriverLayout::Early,"),
        "{rust}"
    );
}

#[test]
fn unknown_driver_layout() {
    let source = format!(
        "{FIXTURE}{}",
        sound(0, "driver_layout = \"unknown\"\n", &[])
    );
    let error = Config::of_string("fixture/config.toml", &source).unwrap_err();
    assert_eq!(error.where_, "fixture/config.toml.sound.driver_layout");
    assert_eq!(error.what, "unknown sound driver_layout \"unknown\"");
}

#[test]
fn chip_validation() {
    let chip = |text: &str| text.to_string();
    assert_rejected(
        &[1, 2, 3],
        "size mismatch: expected 4 bytes, got 3",
        &sound(4, "", &[chip(CHIPSPEC)]),
    );
    assert_rejected(
        &[1, 2, 3, 5],
        "CRC32 mismatch",
        &sound(4, "mirror_size = 8\n", &[chip(CHIPSPEC)]),
    );
    assert_rejected(
        FULL,
        "SHA1 mismatch",
        &sound(
            4,
            "",
            &[format!(
                "file = \"chip\"\nsize = 4\ncrc = \"b63cfbcd\"\nsha1 = \"{WRONG_SHA}\"\n"
            )],
        ),
    );
    assert_rejected(
        &[1, 2, 3, 5],
        "CRC32 mismatch",
        &sound(4, "", &[format!("{CHIPSPEC}length = 2\n")]),
    );
    let short_spec = short_with_sha(SHORT_SHA);
    assert_rejected(
        &[1, 3],
        "CRC32 mismatch",
        &sound(4, "", std::slice::from_ref(&short_spec)),
    );
    assert_rejected(
        SHORT,
        "SHA1 mismatch",
        &sound(4, "", &[short_with_sha(WRONG_SHA)]),
    );
    assert_rejected(
        &[1],
        "size mismatch: expected 4 bytes, got 1",
        &sound(4, "", std::slice::from_ref(&short_spec)),
    );
    assert_rejected(
        SHORT,
        "CRC32 mismatch",
        &sound(
            4,
            "",
            &[format!(
                "{CHIPSPEC}short_size = 2\nshort_crc = \"b6cc4292\"\nshort_sha1 = \"{SHORT_SHA}\"\n"
            )],
        ),
    );
    assert_image(
        &[("chip", SHORT)],
        &[1, 2, 0xff, 0xff],
        &sound(4, "", &[short_spec]),
    );
}

#[test]
fn lane_placement() {
    assert_image(&[], &[], &sound(0, "", &[]));
    assert_image(
        &[("chip", FULL)],
        &[
            1, 2, 0xff, 0xff, 3, 4, 0xff, 0xff, 1, 2, 0xff, 0xff, 3, 4, 0xff, 0xff,
        ],
        &sound(
            8,
            "fill = 255\nmirror_size = 16\n",
            &[format!("{CHIPSPEC}group = 2\nstride = 4\n")],
        ),
    );
    assert_image(
        &[("chip", FULL)],
        &[0, 3, 2, 0],
        &sound(
            4,
            "",
            &[format!(
                "{CHIPSPEC}source_offset = 1\nlength = 2\noffset = 1\nword_swap = true\n"
            )],
        ),
    );
    assert_image(
        &[("chip", FULL), ("patch", &[5, 6, 7, 8])],
        &[3, 1, 5, 6, 7, 8],
        &sound(
            6,
            "",
            &[
                format!("{CHIPSPEC}length = 2\noffset = 1\nstride = 2\n"),
                format!("{CHIPSPEC}source_offset = 2\nstride = 2\n"),
                "file = \"patch\"\nsize = 4\ncrc = \"538d4d69\"\nsha1 = \"85d9651d9a399a67e015d047fd9e6a941e6b20bb\"\noffset = 2\n"
                    .to_string(),
            ],
        ),
    );
}
