mod common;

use common::*;
use f3recomp::base::ccr::Ccr;
use f3recomp::base::image::Image;
use f3recomp::config::exclusion::{self, Exclusion};
use f3recomp::config::rom_manifest::{Region, RomManifest};
use f3recomp::config::{Config, EmitUnits, Register};

fn fixture_with(extra: &str) -> String {
    fixture(&[("extra", extra)])
}

fn units_of(extra: &str) -> EmitUnits {
    EmitUnits::of_config(&parse(&fixture_with(extra)).unwrap())
}

#[test]
fn all_shipped_configs() {
    let games = games_dir();
    let mut paths: Vec<String> = std::fs::read_dir(&games)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|dir| dir.is_dir())
        .map(|dir| dir.join("config.toml"))
        .filter(|path| path.exists())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    paths.sort();
    assert!(paths.len() >= 22, "found the shipped configs");
    for config in Config::load_all(&paths).unwrap() {
        let game = std::path::Path::new(&config.path)
            .parent()
            .unwrap()
            .file_name()
            .unwrap()
            .to_str()
            .unwrap();
        config.require_id(game).unwrap();
    }
}

#[test]
fn interrupt_observers() {
    let flags = |extra: &str| {
        parse(&fixture_with(extra))
            .unwrap()
            .cpu
            .interrupt_observes
            .to_string()
    };
    assert_eq!(flags(""), "", "empty default");
    assert_eq!(
        flags("[cpu]\ninterrupt_observes = [\"C\", \"X\", \"V\", \"N\", \"C\"]\n"),
        "XNVC",
        "selected flags"
    );
    assert_eq!(
        parse(&fixture_with("")).unwrap().cpu.interrupt_observes,
        Ccr::NONE
    );
}

#[test]
fn image_reads_and_crc32() {
    let image = Image::new(0x100, vec![0xff, 0x80, 0x00, 0x01]);
    assert_eq!(image.u8(0x100), 255);
    assert_eq!(image.s8(0x101), -128);
    assert_eq!(image.u16(0x100), 0xff80);
    assert_eq!(image.s16(0x100), -128);
    assert_eq!(image.u32(0x100), 0xff80_0001);
    assert_eq!(image.s32(0x100), -8_388_607);
    assert_eq!(&image.slice(0x102, 2).bytes[..], &[0x00, 0x01]);
    assert_eq!(Image::new(0, b"123456789".to_vec()).crc32(), 0xcbf4_3926);
}

#[test]
fn recursive_discovery_is_rejected() {
    assert_config_rejected(
        &fixture_with("[discovery]\ncoverage = \"recursive\"\n"),
        "recursive discovery is unsupported",
    );
}

const LANE: &str = "file = \"chip\"\nsize = 4\ncrc = \"12345678\"\nsha1 = \"0123456789abcdef0123456789abcdef01234567\"\n";

#[test]
fn rom_cases() {
    let cases = [
        (
            "chip in absent region",
            "exceeds region",
            fixture(&[(
                "regions",
                &format!("[sprites]\nsize = 0\n[[sprites.lanes]]\n{LANE}"),
            )]),
        ),
        (
            "group exceeds region",
            "exceeds region",
            fixture(&[(
                "regions",
                &format!(
                    "[sprites]\nsize = 10\n[[sprites.lanes]]\n{LANE}offset = 3\ngroup = 2\nstride = 6\n"
                ),
            )]),
        ),
        (
            "unknown rom key",
            "fixture/config.toml.rom: unknown keys: bogus",
            fixture(&[("rom_extra", "bogus = 1\n")]),
        ),
        (
            "unknown lane key",
            "fixture/config.toml.rom.lanes[0]: unknown keys: typo",
            fixture(&[("lane_extra", "typo = 1\n")]),
        ),
    ];
    for (name, expected, source) in cases {
        eprintln!("{name}");
        assert_config_rejected(&source, expected);
    }
}

fn exclusion(overrides: &[(&str, &str)]) -> String {
    let get = |key: &str, default: &'static str| {
        overrides
            .iter()
            .find(|(name, _)| *name == key)
            .map_or(default.to_string(), |(_, value)| value.to_string())
    };
    format!(
        "[[exclude]]\nstart = {}\nend = {}\nreason = \"r\"\nevidence = {:?}\n{}",
        get("start", "0x800"),
        get("stop", "0x900"),
        get("evidence", "e"),
        get("fields", "")
    )
}

#[test]
fn exclusion_cases() {
    let config = |extra: &str| fixture_with(extra);
    let mut cases = vec![
        (
            "odd bounds",
            "invalid exclusion interval",
            config(&exclusion(&[("start", "0x801")])),
        ),
        (
            "interval outside ROM",
            "invalid exclusion interval",
            config(&exclusion(&[("stop", "0x1002")])),
        ),
        (
            "empty evidence",
            "requires nonempty evidence",
            config(&exclusion(&[("evidence", "")])),
        ),
        (
            "overlap",
            "overlapping exclusions",
            config(&(exclusion(&[]) + &exclusion(&[]))),
        ),
        (
            "explicit excluded target",
            "excluded PC 0x800",
            config(
                &(exclusion(&[])
                    + "[[discovery.jump_tables]]\naddress = 0x500\ntargets = [0x800]\n"),
            ),
        ),
    ];
    for fill in ["256", "-1", "true", "1.5"] {
        cases.push((
            "invalid fill",
            "fill must be a byte value",
            config(&exclusion(&[("fields", &format!("fill = {fill}\n"))])),
        ));
    }
    for (name, expected, source) in cases {
        eprintln!("{name}");
        assert_config_rejected(&source, expected);
    }
}

#[test]
fn in_rom_addresses_must_not_wrap_to_zero() {
    let wide_rom = |extra: &str| fixture(&[("rom_size", "0x1_0000_0004"), ("extra", extra)]);
    for extra in [
        "[discovery]\nentry_points = [0x1_0000_0000]",
        "[[discovery.jump_tables]]\naddress = 0\ntargets = ['4294967296']",
        "[[discovery.jump_tables]]\naddress = 0\ntable = 0x1_0000_0000\ncount = 1",
        "[[discovery.jump_tables]]\naddress = 0\ntable = 0xffff_fffc\ncount = 2",
        "[[ram_code]]\ndestination = 0x400000\nsource = 0x1_0000_0000\nlength = 4\n\
         transform = 'negate_be32'\nentry = 0x400000",
        "[[ram_code]]\ndestination = 0x400000\nsource = 0xffff_fffc\nlength = 8\n\
         transform = 'negate_be32'\nentry = 0x400000",
    ] {
        assert_config_rejected(&wide_rom(extra), "outside the 32-bit address space");
    }
    let interval = exclusion(&[("start", "0xffff_fffe"), ("stop", "0x1_0000_0000")]);
    assert_config_rejected(&wide_rom(&interval), "invalid exclusion interval");
}

#[test]
fn discovery_keeps_last_aligned_pc_and_ignores_out_of_rom_addresses() {
    let source = fixture(&[
        ("rom_size", "0x1_0000_0000"),
        (
            "extra",
            "[discovery]\nentry_points = [0xffff_fffe, 0x1_0000_0000]",
        ),
    ]);
    assert_eq!(
        parse(&source).unwrap().discovery.entry_points,
        [0xffff_fffe]
    );
}

fn spec(start: u32, stop: u32, fill: u8) -> Exclusion {
    Exclusion {
        start,
        stop,
        reason: "r".into(),
        evidence: "e".into(),
        fill: Some(fill),
    }
}

fn corrupt(image: &Image, offset: usize, byte: u8) -> Image {
    let mut bytes = image.bytes.to_vec();
    bytes[offset] = byte;
    Image::new(image.base, bytes)
}

#[test]
fn matching_fill_and_24_bit_alias() {
    let main = spec(0x800, 0x1000, 255);
    let image = Image::new(0, vec![0xff; 0x2000]);
    let sound = spec(0xc0_0800, 0xc0_1000, 0);
    let sound_image = Image::new(0xc0_0000, vec![0; 0x2000]);
    exclusion::of_config(&image, vec![main.clone()]).unwrap();
    exclusion::of_config(&sound_image, vec![sound.clone()]).unwrap();
    assert_eq!(
        exclusion::find(std::slice::from_ref(&main), 0xff00_0800),
        Some(&main),
        "aliased start is included"
    );
    assert_eq!(
        exclusion::find(&[main], 0xff00_1000),
        None,
        "stop is excluded from interval"
    );
}

#[test]
fn contradicted_fills() {
    let main = spec(0x800, 0x1000, 255);
    let image = Image::new(0, vec![0xff; 0x2000]);
    assert_rejected(
        exclusion::of_config(&corrupt(&image, 0xa02, 0), vec![main]),
        "fill 0xff contradicted by byte 0x00 at 0xa02",
    );
    let sound = spec(0xc0_0800, 0xc0_1000, 0);
    let sound_image = Image::new(0xc0_0000, vec![0; 0x2000]);
    assert_rejected(
        exclusion::of_config(&corrupt(&sound_image, 0x900, 1), vec![sound.clone()]),
        "contradicted by byte 0x01 at 0xc00900",
    );
    assert_rejected(exclusion::check(None, &sound), "no program image");
}

#[test]
fn shipped_main_and_sound_fills() {
    let root = repo_root();
    let rom_root = std::env::var_os("F3_RECOMP_ROM_ROOT")
        .map_or_else(|| root.join("roms"), std::path::PathBuf::from);
    let rom_dir = rom_root.join("landmakrj");
    if !rom_dir.exists() {
        eprintln!("skipped: {} is missing", rom_dir.display());
        return;
    }
    let config = Config::load(games_dir().join("landmakrj/config.toml").to_str().unwrap()).unwrap();
    let configs = [config];
    let manifest = RomManifest::of_configs(&configs).unwrap();
    let config = &configs[0];
    let load = |region, base: u32, specs: &[Exclusion]| {
        let image = manifest
            .load_region(&config.game.id, region, &rom_dir)
            .unwrap();
        exclusion::of_config(&Image { base, ..image }, specs.to_vec()).unwrap()
    };
    let main = load(Region::Rom, 0, &config.exclusions.main);
    let sound = load(Region::Sound, 0xc0_0000, &config.exclusions.sound);
    let filled = main
        .iter()
        .chain(&sound)
        .filter(|range| range.fill.is_some())
        .count();
    assert_eq!(filled, 4, "verified fills across both CPUs");
}

#[test]
fn sprite_unit_rejections() {
    let cases: Vec<(&str, &str, String)> = vec![
        (
            "odd start",
            "must be even",
            unit_record(&[("start", "0x401")]),
        ),
        ("odd end", "must be even", unit_record(&[("stop", "0x40b")])),
        (
            "unpaired hooks",
            "start has 2 entries, end has 1",
            unit_record(&[("start", "[0x400, 0x500]"), ("stop", "[0x40a]")]),
        ),
        (
            "duplicate unit name",
            "duplicate emit unit name",
            unit_record(&[]) + &unit_record(&[]),
        ),
        (
            "a7 register",
            "unit register",
            unit_record(&[("register", "unit = \"a7\"\n")]),
        ),
        (
            "sp register",
            "unit register",
            unit_record(&[("register", "unit = \"sp\"\n")]),
        ),
        (
            "invalid identifier",
            "invalid unit name",
            unit_record(&[("name", "\"1bad\"")]),
        ),
        (
            "reserved identifier",
            "invalid unit name",
            unit_record(&[("name", "\"all\"")]),
        ),
        (
            "reversed hooks",
            "must be below",
            unit_record(&[("start", "0x40a"), ("stop", "0x400")]),
        ),
        (
            "negative unit size",
            "size must be a non-negative integer",
            unit_record(&[("size", "-1")]),
        ),
        (
            "extra unit key",
            "unknown keys: extra",
            unit_record(&[("extra", "extra = 1\n")]),
        ),
        (
            "retired owner key",
            "unknown keys: owner",
            unit_record(&[("extra", "owner = \"unit\"\n")]),
        ),
        (
            "missing register",
            "missing 'unit'",
            unit_record(&[("register", "")]),
        ),
        (
            "duplicate hook PC",
            "duplicate start or end PC",
            unit_record(&[("start", "[2, 2]"), ("stop", "[4, 6]")]),
        ),
    ];
    for (name, expected, extra) in cases {
        eprintln!("{name}");
        assert_config_rejected(&fixture_with(&extra), expected);
    }
}

#[test]
fn sprite_defaults_scalar_and_list_pcs_hook_maps() {
    let config = parse(&fixture_with(&(unit_record(&[]) + SPRITE_QUEUE))).unwrap();
    let units = &config.video.emit_units;
    assert_eq!(
        units.iter().map(|unit| unit.id).collect::<Vec<_>>(),
        [0, 1],
        "IDs follow declaration order"
    );
    assert_eq!(
        units.iter().map(|unit| unit.size).collect::<Vec<_>>(),
        [128, 0],
        "sizes include the default"
    );
    assert_eq!(units[0].reg, Register::Address(6));
    assert_eq!(units[1].reg, Register::Data(0));
    let bindings = |map: &std::collections::BTreeMap<u32, Vec<i64>>| {
        map.clone().into_iter().collect::<Vec<_>>()
    };
    let (enter, leave) = EmitUnits::of_config(&config).hooks();
    assert_eq!(
        bindings(&enter),
        [(2, vec![1]), (4, vec![1]), (0x400, vec![0])],
        "enter map"
    );
    assert_eq!(
        bindings(&leave),
        [(6, vec![1]), (8, vec![1]), (0x40a, vec![0])],
        "exit map"
    );
    let (enter, leave) =
        units_of(&(unit_record(&[]) + &unit_record(&[("name", "\"second\"")]))).hooks();
    assert_eq!(
        bindings(&enter),
        [(0x400, vec![0, 1])],
        "shared starts retain declaration order"
    );
    assert_eq!(
        bindings(&leave),
        [(0x40a, vec![0, 1])],
        "shared ends retain declaration order"
    );
}

#[test]
fn sprite_digest_parity_and_sensitivity() {
    let digest = |rows: &str| units_of(rows).digest();
    let base = unit_record(&[]);
    let expected = digest(&base);
    assert_eq!(digest(""), 0xf276_8d41, "empty canonical CRC32");
    assert_eq!(expected, 0xf1a6_cfe9, "populated canonical CRC32");
    assert_eq!(expected, digest(&base), "stable");
    assert_eq!(
        expected,
        digest(&format!("{base}[discovery]\ncoverage = \"all_aligned\"\n")),
        "ignores discovery"
    );
    let retired = format!("[video]\nframe_writers = {{ ranges = [[0x10, 0x20]] }}\n{base}");
    assert_eq!(
        expected,
        digest(&retired),
        "ignores retired frame-writer table"
    );
    for (field, changed) in [
        ("size", unit_record(&[("size", "0x40")])),
        ("end", unit_record(&[("stop", "0x40c")])),
        ("register", unit_record(&[("register", "unit = \"a5\"\n")])),
        ("name", unit_record(&[("name", "\"renamed\"")])),
        ("added unit", format!("{base}{SPRITE_QUEUE}")),
        ("no units", String::new()),
    ] {
        assert_ne!(expected, digest(&changed), "{field}");
    }
}

#[test]
fn sprite_size_fits_generated_unit() {
    let rows = unit_record(&[("size", "0xffff_ffff")]);
    compile_header(
        &units_of(&rows).render(),
        "#include \"sprite_units.hpp\"\nstatic_assert(f3rt::sprite_units::objects.size == 0xffffffffu);\n",
        true,
    );
    let rows = unit_record(&[("size", "0x1_0000_0000")]);
    assert_config_rejected(&fixture_with(&rows), "fits in 32 bits");
}

#[test]
fn sprite_empty_headers() {
    let units = units_of("");
    assert!(units.is_empty(), "no configured units");
    compile_header(
        &units.render(),
        "#include \"sprite_units.hpp\"\nusing namespace f3rt::sprite_units;\n\
         static_assert(all.empty() && F3_SPRITE_UNIT_COUNT == 0);\nstatic_assert(digest == 0xf2768d41u);\n",
        true,
    );
}

#[test]
fn sprite_populated_headers() {
    let rows = unit_record(&[]) + SPRITE_QUEUE + "size = 18\n";
    compile_header(
        &units_of(&rows).render(),
        "#include \"sprite_units.hpp\"\n#include <string_view>\nusing namespace f3rt::sprite_units;\nusing f3rt::UnitRegister;\n\
         static_assert(F3_SPRITE_UNIT_COUNT == 2);\n\
         static_assert(all[0] == &objects && all[1] == &queue && valid_units());\n\
         static_assert(objects.id == 0 && std::string_view(objects.name) == \"objects\");\n\
         static_assert(objects.reg == UnitRegister::A6 && objects.size == 128);\n\
         static_assert(queue.id == 1 && std::string_view(queue.name) == \"queue\");\n\
         static_assert(queue.reg == UnitRegister::D0 && queue.size == 18);\n\
         static_assert(queue.starts[0] == 2 && queue.starts[1] == 4);\n\
         static_assert(queue.ends[0] == 6 && queue.ends[1] == 8);\n",
        true,
    );
}

#[test]
fn sprite_retired_frame_writers_ignored() {
    let config = parse(&fixture_with(&format!(
        "[video]\nframe_writers = \"retired\"\n{}",
        unit_record(&[])
    )))
    .unwrap();
    let names: Vec<&str> = config
        .video
        .emit_units
        .iter()
        .map(|unit| unit.name.as_str())
        .collect();
    assert_eq!(names, ["objects"]);
}

#[test]
fn sprite_digest_guard() {
    let units = units_of(&unit_record(&[]));
    let guard = units.guard_lines();
    compile_header(&units.render(), &guard, true);
    compile_header(&units_of("").render(), &guard, false);
}

#[test]
fn sprite_shipped_unit_names() {
    for (game, expected) in [
        ("commandw", vec!["objects"]),
        ("landmakrj", vec![]),
        ("landmakr", vec![]),
    ] {
        let path = games_dir().join(game).join("config.toml");
        let config = Config::load(path.to_str().unwrap()).unwrap();
        let names: Vec<&str> = config
            .video
            .emit_units
            .iter()
            .map(|unit| unit.name.as_str())
            .collect();
        assert_eq!(names, expected, "{game}");
    }
}

#[test]
fn enhancement_rejections() {
    let mut cases: Vec<(String, &str, String)> = ["true", "0x3ffffe", "0x420000", "0x408329"]
        .iter()
        .map(|counter| {
            (
                format!("invalid counter {counter}"),
                "aligned game_frame_counter",
                enhancements_fixture(counter, &hold(&[])),
            )
        })
        .collect();
    let rows: Vec<(&str, &str, String)> = vec![
        (
            "duplicate hold name",
            "invalid or repeated flicker hold name",
            hold(&[]) + &hold(&[]),
        ),
        (
            "equals in name",
            "invalid or repeated flicker hold name",
            hold(&[("name", "object=shadow")]),
        ),
        (
            "period below range",
            "period must be in",
            hold(&[("period", "1")]),
        ),
        (
            "period above range",
            "period must be in",
            hold(&[("period", "256")]),
        ),
        (
            "unknown follow mode",
            "follow must be self or anchor",
            hold(&[("follow", "other")]),
        ),
    ];
    cases.extend(rows.into_iter().map(|(name, expected, rows)| {
        (
            name.to_string(),
            expected,
            enhancements_fixture("0x408328", &rows),
        )
    }));
    for (name, expected, source) in cases {
        eprintln!("{name}");
        assert_config_rejected(&source, expected);
    }
}
