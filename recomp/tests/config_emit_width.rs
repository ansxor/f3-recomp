mod common;

use common::{compile_header, fixture, parse, unit_record};
use f3recomp::config::EmitUnits;
use proptest::prelude::*;

proptest! {
    #[test]
    fn emit_unit_size_roundtrips_through_uint32_t(n in prop_oneof![
        3 => -2i64..=2,
        5 => 0xffff_fffci64..=0x1_0000_0004,
        1 => any::<i64>(),
        1 => prop::sample::select(vec![i64::MIN, i64::MAX]),
    ]) {
        let extra = unit_record(&[("size", &n.to_string())]);
        let actual = parse(&fixture(&[("extra", &extra)])).ok().map(|c| c.video.emit_units[0].size);
        prop_assert_eq!(actual, (0..1 << 32).contains(&n).then_some(n));
    }
}

#[test]
fn accepted_sizes_compile_in_the_generated_header() {
    let mut units = EmitUnits::default();
    for n in [0, 1, 0xffff_ffffi64, 0x1_0000_0000, i64::MAX] {
        let extra = unit_record(&[("size", &n.to_string())]);
        if let Ok(config) = parse(&fixture(&[("extra", &extra)])) {
            let mut unit = config.video.emit_units.into_iter().next().unwrap();
            unit.name = format!("unit{n}");
            unit.id = units.len() as i64;
            units.0.push(unit);
        }
    }
    compile_header(&units.render(), "#include \"sprite_units.hpp\"\n", true);
}
