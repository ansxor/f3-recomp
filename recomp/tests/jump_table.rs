use f3recomp::base::image::Image;
use f3recomp::discover::code_space::CodeSpace;
use f3recomp::discover::jump_table::{self, Evidence, JumpTable};
use f3recomp::m68k::decode::{self, Decoded};

#[test]
fn compare_and_branch() {
    let mut bytes = vec![0u8; 0x500];
    let word = |bytes: &mut Vec<u8>, pc: usize, value: u16| {
        bytes[pc..pc + 2].copy_from_slice(&value.to_be_bytes())
    };
    let pointer = |bytes: &mut Vec<u8>, pc: usize, value: u32| {
        bytes[pc..pc + 4].copy_from_slice(&value.to_be_bytes())
    };
    for (offset, value) in [0x0c80u16, 0x0000, 0x0001, 0x6208, 0x4efb, 0x0d21, 0x0020]
        .into_iter()
        .enumerate()
    {
        word(&mut bytes, 0x400 + offset * 2, value);
    }
    pointer(&mut bytes, 0x42a, 0x460);
    pointer(&mut bytes, 0x42e, 0x464);
    pointer(&mut bytes, 0x432, 0x468);
    for pc in [0x460, 0x464, 0x468] {
        word(&mut bytes, pc, 0x4e75);
    }
    let rom = Image::new(0, bytes);
    let space = CodeSpace::make(rom.clone(), Vec::new(), Vec::new()).unwrap();
    let Decoded::Insn(insn) = decode::at(&rom, 0x408) else {
        panic!("expected indexed JMP")
    };
    let table = jump_table::scan(&space, &insn).expect("expected a bounded table");
    assert_eq!(table.candidates, [0x460, 0x464], "only guarded slots");
    assert_eq!(
        table.evidence,
        Evidence::Bounded {
            compare_pc: 0x400,
            limit: 2
        },
        "compare and inclusive bound"
    );
    jump_table::check(&table, &space).unwrap();
    let invalid = JumpTable {
        evidence: Evidence::Bounded {
            compare_pc: 0x400,
            limit: 3,
        },
        ..table
    };
    let error = jump_table::check(&invalid, &space).unwrap_err();
    assert_eq!(error.where_, "jump table");
    assert_eq!(error.what, "invalid candidates or evidence at 0x408");
}
