mod support;

use f3recomp::base::image::Image;
use f3recomp::m68k::decode::{self, Decoded};
use f3recomp::m68k::insn::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestError, TestRng, TestRunner};
use std::cell::RefCell;
use std::collections::HashSet;
use support::asm::{self, *};
use support::insn_gen::{self, Rng};

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn describe(insn: &Insn) -> String {
    format!(
        "{} at {:#010x} ({} bytes)",
        op_name(&insn.op),
        insn.pc,
        insn.length
    )
}

#[test]
fn decoder_round_trips_100000_instructions_and_covers_every_constructor() {
    let seen = RefCell::new(HashSet::new());
    let mut seed = [0u8; 32];
    seed[..8].copy_from_slice(&0x68020u64.to_be_bytes());
    let mut runner = TestRunner::new_with_rng(
        Config {
            cases: 100_000,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &seed),
    );
    let strategy = any::<u64>().prop_map(|seed| insn_gen::generate(&mut Rng::new(seed)));
    let outcome = runner.run(&strategy, |insn| {
        let bytes = asm::encode(&insn).map_err(TestCaseError::fail)?;
        let image = Image::new(insn.pc, bytes.clone());
        let decoded = decode::at(&image, insn.pc);
        if decoded != Decoded::Insn(insn.clone()) {
            let actual = match &decoded {
                Decoded::Insn(actual) => describe(actual),
                Decoded::Illegal(illegal) => {
                    format!(
                        "illegal vector {} after {} bytes",
                        illegal.vector, illegal.length
                    )
                }
            };
            return Err(TestCaseError::fail(format!(
                "{}: bytes {}; decoded {actual}",
                describe(&insn),
                hex(&bytes)
            )));
        }
        seen.borrow_mut().insert(op_name(&insn.op));
        Ok(())
    });
    if let Err(TestError::Fail(reason, insn)) = &outcome {
        panic!("{reason}\n{insn:?}");
    }
    outcome.unwrap();
    assert_eq!(seen.borrow().len(), 59, "Insn.op constructors covered");
}

#[test]
fn decoded_instructions_retain_their_width() {
    let pc = 0x1000;
    let mut bytes = [0u8; 24];
    for extension in [0u16, 0xffff, 0x0104, 0x0137] {
        for index in 1..=11 {
            bytes[2 * index..2 * index + 2].copy_from_slice(&extension.to_be_bytes());
        }
        for opcode in 0..=65535u16 {
            bytes[..2].copy_from_slice(&opcode.to_be_bytes());
            let image = Image::new(pc, bytes.to_vec());
            let Decoded::Insn(insn) = decode::at(&image, pc) else {
                continue;
            };
            let input = &bytes[..insn.length as usize];
            let canonical = asm::encode(&insn).unwrap_or_else(|reason| {
                panic!("{} ({}): {reason}", op_name(&insn.op), hex(input))
            });
            let reencoded = Image::new(pc, canonical.clone());
            assert!(
                decode::at(&reencoded, pc) == Decoded::Insn(insn.clone()),
                "{} ({}) re-encoded as {}",
                op_name(&insn.op),
                hex(input),
                hex(&canonical)
            );
        }
    }
}

#[test]
fn forward_and_backward_labels() {
    let base = 0x2000;
    let image = assemble(
        base,
        &[
            label("loop"),
            moveq(1, d(0)),
            add(Size::Long, d(0), d(1)),
            bcc(Cond::Eq, "done"),
            dbcc(Cond::F, 2, "loop"),
            label("done"),
            insn(Op::Rts),
        ],
    );
    let check = |offset: u32, length: u32, op: Op| {
        let pc = base + offset;
        assert!(
            decode::at(&image, pc) == Decoded::Insn(Insn { pc, length, op }),
            "instruction at {pc:#x}"
        );
    };
    check(0, 2, Op::Moveq(1, 0));
    check(2, 2, Op::Alu(Alu::Add, Size::Long, d(0), d(1)));
    check(4, 6, Op::Bcc(Cond::Eq, base + 14));
    check(10, 4, Op::Dbcc(Cond::F, 2, base));
    check(14, 2, Op::Rts);
}
