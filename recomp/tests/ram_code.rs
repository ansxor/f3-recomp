use f3recomp::base::error::hex_alt;
use f3recomp::base::image::Image;
use f3recomp::base::pc::PcSet;
use f3recomp::config::exclusion::Exclusion;
use f3recomp::config::{RamCodeSpec, RamTransform};
use f3recomp::discover::code_space::{CodeSpace, Region};
use f3recomp::discover::ram_code;
use f3recomp::m68k::decode::{Decoded, Reason};
use f3recomp::m68k::flow::{Escape, Flow};
use f3recomp::m68k::insn::{Insn, Op};

const DESTINATION: u32 = 0x400002;

fn spec() -> RamCodeSpec {
    RamCodeSpec {
        destination: DESTINATION,
        source: 2,
        length: 8,
        transform: RamTransform::NegateBe32,
        entry: DESTINATION,
    }
}

/// JMP (A0), BRA.S to destination+8, RTS, and a truncated BRA.W.
fn rom() -> Image {
    Image::new(0, b"\x00\x00\xb1\x2f\x9f\xfc\xb1\x8a\xa0\x00".to_vec())
}

#[test]
fn computed_entry_and_exits() {
    let rom = rom();
    let routines = ram_code::decode(&[spec()], &rom).unwrap();
    ram_code::check(&[spec()], &rom, &routines).unwrap();
    let routine = &routines[0];
    assert_eq!(
        &routine.payload.bytes[..],
        b"\x4e\xd0\x60\x04\x4e\x75\x60\x00",
        "negated words"
    );
    let pcs: Vec<u32> = routine.decoded.keys().copied().collect();
    assert_eq!(
        pcs,
        [
            DESTINATION,
            DESTINATION + 2,
            DESTINATION + 4,
            DESTINATION + 6
        ],
        "all aligned PCs"
    );
    let Decoded::Insn(jump) = &routine.decoded[&DESTINATION] else {
        panic!("expected a decoded jump")
    };
    assert!(
        matches!(Flow::of_insn(jump).escape, Some(Escape::Computed(_))),
        "expected a computed jump"
    );
    assert!(
        matches!(
            &routine.decoded[&(DESTINATION + 4)],
            Decoded::Insn(Insn { op: Op::Rts, .. })
        ),
        "expected RTS at the computed entry"
    );
    assert!(
        matches!(&routine.decoded[&(DESTINATION + 6)], Decoded::Illegal(illegal) if illegal.reason == Reason::Truncated),
        "expected a truncated branch at the payload boundary"
    );
    assert_eq!(
        ram_code::exits(&routines),
        PcSet::from([DESTINATION + 8]),
        "outside direct target"
    );
}

#[test]
fn invalid_specs() {
    let rom = rom();
    let rejects = |specs: &[RamCodeSpec], message: String| {
        let error = ram_code::decode(specs, &rom).unwrap_err();
        assert_eq!(
            (error.where_.as_str(), error.what.as_str()),
            ("RAM code", message.as_str())
        );
    };
    let rejects_range = |spec: RamCodeSpec| {
        rejects(
            std::slice::from_ref(&spec),
            format!(
                "invalid RAM code range at {} or ROM source at {}",
                hex_alt(i64::from(spec.destination)),
                hex_alt(i64::from(spec.source))
            ),
        )
    };
    let shifted = RamCodeSpec {
        destination: DESTINATION + 2,
        entry: DESTINATION + 2,
        ..spec()
    };
    rejects(
        &[spec(), shifted],
        format!(
            "overlapping RAM code at {}",
            hex_alt(i64::from(DESTINATION + 2))
        ),
    );
    for bad in [
        RamCodeSpec {
            source: 4,
            ..spec()
        },
        RamCodeSpec {
            source: 0xffff_fffe,
            ..spec()
        },
        RamCodeSpec {
            source: 1,
            ..spec()
        },
        RamCodeSpec {
            length: 0,
            ..spec()
        },
        RamCodeSpec {
            length: 6,
            ..spec()
        },
        RamCodeSpec {
            destination: 0x43fffc,
            entry: 0x43fffc,
            ..spec()
        },
        RamCodeSpec {
            destination: 0x500000,
            entry: 0x500000,
            ..spec()
        },
        RamCodeSpec {
            destination: DESTINATION - 1,
            ..spec()
        },
        RamCodeSpec {
            entry: DESTINATION + 1,
            ..spec()
        },
        RamCodeSpec {
            entry: DESTINATION + 8,
            ..spec()
        },
    ] {
        rejects_range(bad);
    }
}

#[test]
fn source_words_must_have_representable_addresses() {
    let source = 0xffff_fffc;
    let rom = Image::new(source, vec![0; 8]);
    let spec = RamCodeSpec { source, ..spec() };
    let error = ram_code::decode(&[spec], &rom).unwrap_err();
    assert!(error.what.contains("ROM source at 0xfffffffc"));
}

#[test]
fn regions_and_images() {
    let rom = rom();
    let ram = ram_code::decode(&[spec()], &rom).unwrap();
    let exclusion = Exclusion {
        start: 0,
        stop: 2,
        reason: "test header".to_string(),
        evidence: "fixture".to_string(),
        fill: Some(0),
    };
    let space = CodeSpace::make(rom.clone(), vec![exclusion.clone()], ram.clone()).unwrap();
    assert_eq!(
        space.region(0),
        Region::Excluded(&exclusion),
        "excluded ROM"
    );
    assert_eq!(space.region(2), Region::Rom, "ROM after exclusion");
    assert_eq!(
        space.region(DESTINATION + 6),
        Region::Ram(&ram[0]),
        "RAM payload"
    );
    assert_eq!(
        space.region(DESTINATION + 8),
        Region::Outside,
        "end of payload"
    );
    assert_eq!(
        space.image_at(2).map(|image| &image.bytes),
        Some(&rom.bytes),
        "ROM image"
    );
    assert_eq!(
        space.image_at(DESTINATION).map(|image| image.base),
        Some(DESTINATION),
        "RAM image base"
    );
    assert!(
        space.image_at(0).is_none() && space.image_at(rom.len() as u32).is_none(),
        "excluded and outside have no image"
    );
}
