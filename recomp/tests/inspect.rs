mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::sync::Arc;

use f3recomp::analyse::inspect::Analysis;
use f3recomp::base::image::Image;
use f3recomp::config::{Game, JumpTableSpec, Profile};
use proptest::prelude::*;
use serde_json::{Value, json};

// Each block contains a data operation, a conditional transfer or call, then a terminator.
// No edge enters a block in the middle. This lets the oracle work entirely in block IDs.
#[derive(Clone, Copy, Debug)]
enum Data {
    Lea,
    Immediate,
    Pointer,
    Word,
    Long,
}

#[derive(Clone, Copy, Debug)]
enum Transfer {
    Call(usize),
    Branch(usize),
    Table(usize, usize),
    Computed,
}

#[derive(Clone, Copy, Debug)]
enum Exit {
    Jump(usize),
    Table(usize, usize),
    Computed,
    Return,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    root: bool,
    data: Data,
    address: u32,
    transfer: Transfer,
    exit: Exit,
}

fn pc(i: usize) -> u32 {
    0x400 + 16 * i as u32
}

fn address() -> impl Strategy<Value = u32> {
    prop_oneof![
        5 => (prop::sample::select(vec![0x400000u32, 0x420000, 0x440000]), -4..=4i32)
            .prop_map(|(base, delta)| base.wrapping_add_signed(delta)),
        2 => 0x3ffff0..=0x440010u32,
        2 => 0xa50000..=0xa5ffffu32,
    ]
}

fn graph() -> impl Strategy<Value = Vec<Block>> {
    (1usize..=10).prop_flat_map(|n| {
        let transfer = prop_oneof![
            3 => (0..n).prop_map(Transfer::Call),
            3 => (0..n).prop_map(Transfer::Branch),
            2 => (0..n, 0..n).prop_map(|(a,b)| Transfer::Table(a,b)),
            1 => Just(Transfer::Computed),
        ];
        let exit = prop_oneof![
            4 => (0..n).prop_map(Exit::Jump),
            2 => (0..n, 0..n).prop_map(|(a,b)| Exit::Table(a,b)),
            1 => Just(Exit::Computed),
            2 => Just(Exit::Return),
        ];
        let data = prop::sample::select(vec![
            Data::Lea,
            Data::Immediate,
            Data::Pointer,
            Data::Word,
            Data::Long,
        ]);
        let block = (prop::bool::weighted(0.2), data, address(), transfer, exit).prop_map(
            |(root, data, address, transfer, exit)| Block {
                root,
                data,
                address,
                transfer,
                exit,
            },
        );
        prop::collection::vec(block, n)
    })
}

fn analyse(blocks: &[Block], counts: Option<(u64, u64)>) -> Analysis {
    let mut config = common::parse(&common::fixture(&[])).unwrap();
    let mut bytes = vec![0u8; pc(blocks.len()) as usize];
    bytes[4..8].copy_from_slice(&pc(0).to_be_bytes());
    for (i, b) in blocks.iter().enumerate() {
        if b.root {
            config.discovery.entry_points.push(pc(i));
        }
        let mut table = |address, a, b| {
            config.discovery.jump_tables.push(JumpTableSpec {
                address,
                targets: vec![pc(a), pc(b)],
                pointers: None,
            });
        };
        let opcode: u16 = match b.data {
            Data::Lea => 0x4bf9,
            Data::Immediate => 0x2a7c,
            Data::Pointer => 0x2a79,
            Data::Word => 0x3039,
            Data::Long => 0x2039,
        };
        let mut out = &mut bytes[pc(i) as usize..pc(i + 1) as usize];
        out.write_all(&opcode.to_be_bytes()).unwrap();
        out.write_all(&b.address.to_be_bytes()).unwrap();
        let mut word = |value: u16| out.write_all(&value.to_be_bytes()).unwrap();
        let next = match b.transfer {
            Transfer::Call(j) | Transfer::Branch(j) => {
                word(if matches!(b.transfer, Transfer::Call(_)) {
                    0x6100
                } else {
                    0x6600
                });
                word(pc(j).wrapping_sub(pc(i) + 8) as u16);
                pc(i) + 10
            }
            Transfer::Computed | Transfer::Table(..) => {
                if let Transfer::Table(a, b) = b.transfer {
                    table(pc(i) + 6, a, b);
                }
                word(0x4e90);
                pc(i) + 8
            }
        };
        match b.exit {
            Exit::Jump(j) => {
                word(0x6000);
                word(pc(j).wrapping_sub(next + 2) as u16);
            }
            Exit::Table(a, b) => {
                table(next, a, b);
                word(0x4ed0);
            }
            Exit::Computed => word(0x4ed0),
            Exit::Return => word(0x4e75),
        }
    }
    let rom = Image::new(0, bytes);
    let profile = counts.map(|(first, second)| {
        let mut file = tempfile::NamedTempFile::new().unwrap();
        let crc = rom.crc32();
        writeln!(
            file,
            "F3-BLOCK-PROFILE 1\nrom main {crc:08x} 00000000 {:08x}",
            rom.len()
        )
        .unwrap();
        writeln!(
            file,
            "hit main {crc:08x} 00000400 {first}\nhit main {crc:08x} 00000406 {second}"
        )
        .unwrap();
        Arc::new(Profile::load(file.path()).unwrap())
    });
    Analysis::make(
        profile,
        None,
        Game {
            config,
            rom,
            exclusions: vec![],
        },
    )
    .unwrap()
}

type Ids = BTreeSet<usize>;

impl Block {
    fn calls(self) -> Vec<usize> {
        match self.transfer {
            Transfer::Call(j) => vec![j],
            Transfer::Table(a, b) => vec![a, b],
            _ => vec![],
        }
    }

    fn branches(self) -> Vec<usize> {
        let mut dst = match self.exit {
            Exit::Jump(j) => vec![j],
            Exit::Table(a, b) => vec![a, b],
            _ => vec![],
        };
        if let Transfer::Branch(j) = self.transfer {
            dst.push(j);
        }
        dst
    }

    fn len(self) -> u32 {
        let transfer = match self.transfer {
            Transfer::Call(_) | Transfer::Branch(_) => 4,
            _ => 2,
        };
        6 + transfer
            + if matches!(self.exit, Exit::Jump(_)) {
                4
            } else {
                2
            }
    }
}

fn closure(mut ids: Ids, successors: impl Fn(usize) -> Vec<usize>) -> Ids {
    loop {
        let more: Ids = ids.iter().copied().flat_map(&successors).collect();
        if more.is_subset(&ids) {
            return ids;
        }
        ids.extend(more);
    }
}

fn roots(blocks: &[Block]) -> Ids {
    (0..blocks.len())
        .filter(|&i| i == 0 || blocks[i].root)
        .collect()
}

fn live(blocks: &[Block]) -> Ids {
    closure(roots(blocks), |i| {
        let mut dst = blocks[i].branches();
        dst.extend(blocks[i].calls());
        dst
    })
}

fn pcs(ids: &Ids) -> Value {
    json!(ids.iter().copied().map(pc).collect::<Vec<_>>())
}

fn check_tree(edges: &Value, depth: usize, seen: &mut BTreeSet<u32>) {
    for edge in edges.as_array().unwrap() {
        assert!(depth > 0);
        let first = seen.insert(edge["routine"].as_u64().unwrap() as u32);
        assert_eq!(edge["repeated"], !first, "{edge}");
        check_tree(&edge["children"], if first { depth - 1 } else { 0 }, seen);
    }
}

fn check_graph(blocks: &[Block], depth: usize) {
    let analysis = analyse(blocks, None);
    let report = analysis.inspect_json(true);
    let live = live(blocks);
    assert_eq!(report["summary"]["live_instructions"], 3 * live.len());
    let mut entries = roots(blocks);
    entries.extend(live.iter().flat_map(|&i| blocks[i].calls()));
    let routines = report["routines"].as_array().unwrap();
    assert_eq!(routines.len(), entries.len());
    let mut unresolved = BTreeSet::new();
    for &i in &live {
        if matches!(blocks[i].transfer, Transfer::Computed) {
            unresolved.insert(pc(i) + 6);
        }
        if matches!(blocks[i].exit, Exit::Computed) {
            unresolved.insert(pc(i) + blocks[i].len() - 2);
        }
    }
    let sites = |rows: &Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .map(|s| s["pc"].as_u64().unwrap() as u32)
            .collect::<Vec<_>>()
    };
    assert_eq!(
        sites(&report["unresolved_indirect_sites"]),
        unresolved.into_iter().collect::<Vec<_>>()
    );
    let mut incoming: BTreeMap<usize, Ids> = BTreeMap::new();
    for (&entry, routine) in entries.iter().zip(routines) {
        let body = closure(Ids::from([entry]), |i| {
            blocks[i]
                .branches()
                .into_iter()
                .filter(|j| !entries.contains(j))
                .collect()
        });
        let ranges: Vec<_> = body
            .iter()
            .map(|&i| [pc(i), pc(i) + blocks[i].len()])
            .collect();
        assert_eq!(routine["entry"], pc(entry));
        assert_eq!(routine["ranges"], json!(ranges));
        assert_eq!(routine["instructions"], 3 * body.len());
        let mut callees: Ids = body.iter().flat_map(|&i| blocks[i].calls()).collect();
        callees.extend(
            body.iter()
                .flat_map(|&i| blocks[i].branches())
                .filter(|j| entries.contains(j) && *j != entry),
        );
        assert_eq!(routine["callees"], pcs(&callees));
        for target in callees {
            incoming.entry(target).or_default().insert(entry);
        }
    }
    for (&entry, routine) in entries.iter().zip(routines) {
        assert_eq!(routine["callers"], pcs(incoming.entry(entry).or_default()));
    }
    let flow = analysis.flow_json(Some(depth as i64), "reset").unwrap();
    check_tree(&flow["callees"], depth, &mut BTreeSet::from([pc(0)]));
}

fn count() -> impl Strategy<Value = u64> {
    prop_oneof![
        1..=100u64,
        Just(u64::MAX),
        Just(i64::MAX as u64),
        1..=u64::MAX
    ]
}

proptest! {
    #[test]
    fn inspect_and_flow_agree_with_block_reachability(blocks in graph(), depth in 0usize..=5) {
        check_graph(&blocks,depth);
    }

    #[test]
    fn a5_candidates_are_known_values_in_live_blocks(blocks in graph()) {
        let mut counts = BTreeMap::new();
        for i in live(&blocks) {
            let b = blocks[i];
            if matches!(b.data,Data::Lea | Data::Immediate) {
                *counts.entry(b.address).or_insert(0usize) += 1;
            }
        }
        let report = analyse(&blocks,None).inspect_json(false);
        let actual = report["a5_info"]["candidates"].as_array().unwrap();
        let mut expected: Vec<_> = counts.into_iter().collect();
        expected.sort_by_key(|&(addr,count)| (std::cmp::Reverse(count),addr));
        prop_assert_eq!(&report["a5"], &json!(expected.first().map(|e| e.0)));
        let candidates: Vec<_> = expected.into_iter().map(|(value,count)| json!({"value":value,"count":count})).collect();
        prop_assert_eq!(actual,&candidates);
    }

    #[test]
    fn xref_intersects_live_access_bytes(blocks in graph(), a in address(), b in address(), single in any::<bool>()) {
        let lo = a.min(b);
        let hi = if single {lo} else {a.max(b)};
        let target = format!("{lo:x}-{hi:x}");
        let analysis = analyse(&blocks,None);
        let report = analysis.xref_json(Some("read"),None,&target).unwrap();
        let prefixed = format!("{lo:#x}-{hi:#x}");
        let other = analysis.xref_json(Some("read"),None,&prefixed).unwrap();
        prop_assert_eq!(&report["match"], &other["match"]);
        prop_assert_eq!(&report["refs"], &other["refs"]);
        let mut expected = vec![];
        for i in live(&blocks) {
            let b = blocks[i];
            let width = match b.data {
                Data::Word => 2,
                Data::Long | Data::Pointer => 4,
                _ => continue,
            };
            let range = lo..=hi;
            if (b.address..b.address+width).any(|byte| range.contains(&byte) ||
                ((0x400000..0x440000).contains(&byte) && range.contains(&(byte ^ 0x20000)))) {
                expected.push(pc(i));
            }
        }
        let actual: Vec<_> = report["refs"].as_array().unwrap().iter().map(|row| row["pc"].as_u64().unwrap() as u32).collect();
        prop_assert_eq!(actual,expected,"{}",target);
    }

    #[test]
    fn profile_counts_sum_before_json_clamping(blocks in graph(), first in count(), second in count()) {
        let report = analyse(&blocks,Some((first,second))).inspect_json(true);
        let expected = (u128::from(first)+u128::from(second)).min(i64::MAX as u128) as u64;
        prop_assert_eq!(&report["routines"][0]["hits"],&json!(expected));
    }
}
