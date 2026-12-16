mod common;

use common::{fixture, parse};
use proptest::prelude::*;

const LIMIT: i64 = 1 << 32;
const HASHES: &str = "crc = '12345678'\nsha1 = '0123456789abcdef0123456789abcdef01234567'\n";

fn boundary() -> impl Strategy<Value = i64> {
    prop_oneof![
        5 => LIMIT - 8..=LIMIT + 8,
        3 => -4i64..=8,
        2 => 0xff_fffci64..=0x100_0004,
        2 => 4092i64..=4100,
        1 => prop::sample::select(vec![i64::MIN, i64::MIN + 1, i64::MAX - 1, i64::MAX]),
        1 => any::<i64>(),
    ]
}

fn literal(n: i64, spelling: u8) -> String {
    match spelling {
        0 => n.to_string(),
        1 => format!("' {n:+} '"),
        2 if n >= 0 => format!("'0X{:X}_{:02X}'", n >> 8, n & 255),
        3 if n >= 0 => format!("{n:#x}"),
        _ => {
            let digits = n.unsigned_abs();
            let sign = if n < 0 { "-" } else { "" };
            format!("'{sign}{}_{}'", digits / 10, digits % 10)
        }
    }
}

fn rom(size: i64, width: usize, lanes: &[(i64, i64)]) -> String {
    use std::fmt::Write;
    let mut source =
        format!("[game]\nid = 'fixture'\n[rom]\nsize = {size}\ninterleave = {width}\n");
    for (i, (offset, length)) in lanes.iter().enumerate() {
        writeln!(
            source,
            "[[rom.lanes]]\nfile = 'chip{i}'\nsize = {length}\noffset = {offset}\n{HASHES}"
        )
        .unwrap();
    }
    for name in [
        "sprites",
        "sprites_hi",
        "tiles",
        "tiles_hi",
        "sound",
        "samples",
    ] {
        writeln!(source, "[{name}]\nsize = 0").unwrap();
    }
    source
}

fn addresses() -> impl Strategy<Value = (i64, i64, u8)> {
    (
        prop_oneof![Just(4096), Just(LIMIT), Just(LIMIT + 16), Just(i64::MAX)],
        boundary(),
        0u8..5,
    )
}

#[derive(Debug, Clone, Copy)]
struct Placement {
    size: i64,
    chip: i64,
    source: i64,
    length: i64,
    offset: i64,
    stride: i64,
    group: i64,
    swap: bool,
}

impl Placement {
    fn fits(self) -> bool {
        let source_end = i128::from(self.source) + i128::from(self.length);
        if self.source < 0
            || source_end > i128::from(self.chip)
            || self.offset < 0
            || self.length <= 0
            || self.group <= 0
            || self.length % self.group != 0
            || self.stride < self.group
            || (self.swap && (self.stride != 1 || self.length % 2 != 0))
        {
            return false;
        }
        let gaps = self.length / self.group - 1;
        let end = i128::from(self.offset)
            + i128::from(self.length)
            + i128::from(gaps) * i128::from(self.stride - self.group);
        end <= i128::from(self.size)
    }

    fn source(self) -> String {
        let Self {
            size,
            chip,
            source,
            length,
            offset,
            stride,
            group,
            swap,
        } = self;
        let region = format!(
            "[sprites]\nsize = {size}\n[[sprites.lanes]]\nfile = 'chip'\n{HASHES}\
             size = {chip}\nsource_offset = {source}\nlength = {length}\noffset = {offset}\n\
             stride = {stride}\ngroup = {group}\nword_swap = {swap}\n"
        );
        fixture(&[("regions", &region)])
    }
}

fn placements() -> impl Strategy<Value = Placement> {
    (
        1i64..=4,
        0i64..=5,
        1i64..=8,
        0i64..=8,
        0i64..=8,
        any::<bool>(),
        0..12,
        boundary(),
    )
        .prop_map(|(width, gap, groups, offset, source, swap, edit, value)| {
            let (group, stride, groups) = if swap {
                (1, 1, groups * 2)
            } else {
                (width, width + gap, groups)
            };
            let length = groups * group;
            let mut lane = Placement {
                size: offset + (groups - 1) * stride + group,
                chip: source + length,
                source,
                length,
                offset,
                stride,
                group,
                swap,
            };
            match edit {
                0 => lane.size = value,
                1 => lane.chip = value,
                2 => lane.source = value,
                3 => lane.length = value,
                4 => lane.offset = value,
                5 => lane.stride = value,
                6 => lane.group = value,
                7 => lane.swap = !swap,
                8 => lane.size -= 1,
                9 => lane.chip -= 1,
                _ => {}
            }
            lane
        })
}

proptest! {
    #[test]
    fn discovery_addresses_keep_their_value((size, n, spelling) in addresses()) {
        let value = literal(n, spelling);
        let in_rom = (0..size).contains(&n);
        let accepted = n % 2 == 0 && (!in_rom || n < LIMIT);
        for (section, key) in [("[discovery]", "entry_points"), ("[[discovery.jump_tables]]\naddress = 0", "targets")] {
            let mut source = rom(size, 1, &[(0, size)]);
            source.push_str(&format!("{section}\n{key} = [{value}]\n"));
            let result = parse(&source).map(|config| config.discovery);
            prop_assert_eq!(result.is_ok(), accepted, "{}: {:?}", key, result);
            if let Ok(discovery) = result {
                let pcs = if key == "entry_points" {
                    &discovery.entry_points
                } else {
                    &discovery.jump_tables[0].targets
                };
                prop_assert!(pcs.iter().copied().map(i64::from).eq(in_rom.then_some(n)), "{pcs:?} for {key} = {n}");
            }
        }
    }

    #[test]
    fn malformed_entries_are_not_silently_dropped(n in any::<u32>()) {
        for text in [
            format!("0x_{n:x}"), format!("_{n}"), format!("{n}u"),
            format!("0x{n:x}g"), format!("++{n}"), format!("0x8000000000000000{n:x}"),
        ] {
            let extra = format!("[discovery]\nentry_points = ['{text}']\n");
            prop_assert!(parse(&fixture(&[("extra", &extra)])).is_err(), "accepted {text}");
        }
    }

    #[test]
    fn jump_sites_fit_a_pc(n in boundary(), spelling in 0u8..5) {
        let extra = format!("[[discovery.jump_tables]]\naddress = {}\n", literal(n, spelling));
        let actual = parse(&fixture(&[("extra", &extra)])).ok().map(|c| i64::from(c.discovery.jump_tables[0].address));
        prop_assert_eq!(actual, (n % 2 == 0 && (0..LIMIT).contains(&n)).then_some(n));
    }

    #[test]
    fn pointer_addresses_fit_their_field((size, n, spelling) in addresses(), count in prop_oneof![5 => 0i64..=2, 1 => boundary()]) {
        let mut source = rom(size, 1, &[(0, size)]);
        source.push_str(&format!("[[discovery.jump_tables]]\naddress = 0\ntable = {}\ncount = {}\n", literal(n, spelling), literal(count, spelling)));
        let end = i128::from(n) + 4 * i128::from(count);
        let valid = (0..LIMIT).contains(&n) && count >= 0 && end <= i128::from(size)
            && end - 4 < i128::from(LIMIT);
        let actual = parse(&source).ok().map(|c| {
            let pointers = c.discovery.jump_tables[0].pointers.as_ref().unwrap();
            (i64::from(pointers.address), pointers.count)
        });
        prop_assert_eq!(actual, valid.then_some((n, count)));
    }

    #[test]
    fn exclusion_bounds_keep_their_value((size, stop, spelling) in addresses()) {
        let start = stop.saturating_sub(2);
        let mut source = rom(size, 1, &[(0, size)]);
        source.push_str(&format!("[[exclude]]\nstart = {}\nend = {}\nreason = 'r'\nevidence = 'e'\n", literal(start, spelling), literal(stop, spelling)));
        let valid = start >= 0 && stop % 2 == 0 && stop <= size && stop < LIMIT;
        let actual = parse(&source).ok().map(|c| {
            let interval = &c.exclusions.main[0];
            (i64::from(interval.start), i64::from(interval.stop))
        });
        prop_assert_eq!(actual, valid.then_some((start, stop)));
    }

    #[test]
    fn ram_source_keeps_its_value((size, n, _) in addresses(), words in 1i64..=3) {
        let mut source = rom(size, 1, &[(0, size)]);
        let length = 4 * words;
        source.push_str(&format!("[[ram_code]]\ndestination = 0x400000\nsource = {n}\nlength = {length}\ntransform = 'negate_be32'\nentry = 0x400000\n"));
        let end = i128::from(n) + i128::from(length);
        let valid = n >= 0 && n % 2 == 0 && end <= i128::from(size) && end - 4 < i128::from(LIMIT);
        let actual = parse(&source).ok().map(|c| i64::from(c.ram_code[0].source));
        prop_assert_eq!(actual, valid.then_some(n));
    }

    #[test]
    fn grouped_bytes_fit_source_and_destination(lane in placements()) {
        let parsed = parse(&lane.source()).map(|c| c.regions.sprites);
        prop_assert_eq!(parsed.is_ok(), lane.fits(), "{:?}", parsed);
        if let Ok(region) = parsed {
            let actual = &region.lanes[0];
            prop_assert_eq!(region.size as i64, lane.size);
            prop_assert_eq!(actual.chip.size as i64, lane.chip);
            prop_assert_eq!(actual.length as i64, lane.length);
            prop_assert_eq!(actual.source_offset as i64, lane.source);
            prop_assert_eq!(actual.offset as i64, lane.offset);
            prop_assert_eq!(actual.stride as i64, lane.stride);
            prop_assert_eq!(actual.group as i64, lane.group);
            prop_assert_eq!(actual.word_swap, lane.swap);
        }
    }

    #[test]
    fn main_lanes_cover_each_byte_once(
        width in 1usize..=5, length in 1i64..=8, index in 0usize..5,
        edit in 0..10, reverse in any::<bool>(),
    ) {
        let mut lanes: Vec<_> = (0..width).map(|i| (i as i64, length)).collect();
        let mut size = width as i64 * length;
        let index = index % width;
        match edit {
            0 => { lanes.remove(index); }
            1 => lanes.push(lanes[index]),
            2 => lanes[index].0 = width as i64,
            3 => lanes[index].0 = -1,
            4 => lanes[index].1 += 1,
            5 => lanes[index].1 -= 1,
            6 => size -= 1,
            _ => {}
        }
        if reverse {
            lanes.reverse();
        }
        let mut written = Vec::new();
        for &(offset, len) in &lanes {
            written.extend((0..len).map(|i| offset + i * width as i64));
        }
        written.sort_unstable();
        let covers = written.into_iter().eq(0..size);
        let actual = parse(&rom(size, width, &lanes));
        prop_assert_eq!(actual.is_ok(), covers, "{:?}", actual);
    }
}
