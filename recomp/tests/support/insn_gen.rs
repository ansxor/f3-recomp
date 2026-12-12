//! Random legal instructions for the 68020 decoder, one family of effective-address pools per
//! instruction form. The PC handed to a pool is the extension address, including any preceding
//! operand words.

use f3recomp::m68k::insn::*;

use super::asm;

/// SplitMix64: a deterministic generator that depends only on its seed.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed)
    }

    pub fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A value in `0..limit`.
    pub fn below(&mut self, limit: i64) -> i64 {
        (self.next_u64() % limit as u64) as i64
    }

    pub fn yes(&mut self) -> bool {
        self.below(2) == 0
    }

    pub fn pick<T: Copy>(&mut self, values: &[T]) -> T {
        values[self.below(values.len() as i64) as usize]
    }

    pub fn signed(&mut self, bits: u32) -> i64 {
        self.below(1 << bits) - (1 << (bits - 1))
    }

    pub fn reg(&mut self) -> u8 {
        self.below(8) as u8
    }
}

const CONDITIONS: [Cond; 16] = [
    Cond::T,
    Cond::F,
    Cond::Hi,
    Cond::Ls,
    Cond::Cc,
    Cond::Cs,
    Cond::Ne,
    Cond::Eq,
    Cond::Vc,
    Cond::Vs,
    Cond::Pl,
    Cond::Mi,
    Cond::Ge,
    Cond::Lt,
    Cond::Gt,
    Cond::Le,
];

const SHIFTS: [Shift; 8] = [
    Shift::Asr,
    Shift::Asl,
    Shift::Lsr,
    Shift::Lsl,
    Shift::Roxr,
    Shift::Roxl,
    Shift::Ror,
    Shift::Rol,
];

const CONTROLS: [Control; 8] = [
    Control::Sfc,
    Control::Dfc,
    Control::Cacr,
    Control::Usp,
    Control::Vbr,
    Control::Caar,
    Control::Msp,
    Control::Isp,
];

#[derive(Clone, Copy)]
enum Mode {
    DataReg,
    AddressReg,
    Postinc,
    Predec,
    Ind,
    Disp,
    AregIndex,
    Absolute,
    PcRel(u32),
    PcIndexed(u32),
    Immediate(Size),
}

const CONTROL_ALTERABLE: [Mode; 4] = [Mode::Ind, Mode::Disp, Mode::AregIndex, Mode::Absolute];

fn memory() -> Vec<Mode> {
    let mut modes = vec![Mode::Postinc, Mode::Predec];
    modes.extend(CONTROL_ALTERABLE);
    modes
}

fn alterable() -> Vec<Mode> {
    let mut modes = vec![Mode::DataReg];
    modes.extend(memory());
    modes
}

fn pc_modes(ext: u32) -> [Mode; 2] {
    [Mode::PcRel(ext), Mode::PcIndexed(ext)]
}

fn control(ext: u32) -> Vec<Mode> {
    let mut modes = CONTROL_ALTERABLE.to_vec();
    modes.extend(pc_modes(ext));
    modes
}

fn data(ext: u32, width: Size) -> Vec<Mode> {
    let mut modes = alterable();
    modes.extend(pc_modes(ext));
    modes.push(Mode::Immediate(width));
    modes
}

fn any(ext: u32, width: Size) -> Vec<Mode> {
    let mut modes = vec![Mode::AddressReg];
    modes.extend(data(ext, width));
    modes
}

impl Rng {
    fn unsigned_long(&mut self) -> i64 {
        (self.below(0x10000) << 16) | self.below(0x10000)
    }

    fn signed_long(&mut self) -> i64 {
        self.unsigned_long() - 0x8000_0000
    }

    fn variable_disp(&mut self) -> i64 {
        match self.below(4) {
            0 => 0,
            1 => self.signed(8),
            2 => self.signed(16),
            _ => self.signed_long(),
        }
    }

    fn general(&mut self) -> Reg {
        let reg = self.reg();
        if self.yes() { Reg::D(reg) } else { Reg::A(reg) }
    }

    fn size(&mut self) -> Size {
        self.size_any()
    }

    pub fn size_any(&mut self) -> Size {
        self.pick(&[Size::Byte, Size::Word, Size::Long])
    }

    fn wide(&mut self) -> Size {
        self.pick(&[Size::Word, Size::Long])
    }

    fn cond(&mut self) -> Cond {
        self.pick(&CONDITIONS)
    }

    fn sign(&mut self) -> Signedness {
        self.pick(&[Signedness::Signed, Signedness::Unsigned])
    }

    fn control_move(&mut self) -> ControlMove {
        self.pick(&[ControlMove::ToControl, ControlMove::FromControl])
    }

    fn status(&mut self) -> Status {
        self.pick(&[Status::Sr, Status::Ccr])
    }

    fn literal(&mut self, size: Size) -> i64 {
        match size {
            Size::Byte => self.below(256),
            Size::Word => self.below(65536),
            Size::Long => self.unsigned_long(),
        }
    }

    fn indexed(&mut self, base: Base) -> Ea {
        let index = if self.yes() {
            let reg = self.general();
            let long = self.yes();
            Some(Index {
                reg,
                long,
                scale: 1 << self.below(4),
            })
        } else {
            None
        };
        let outer = self.variable_disp();
        let indirect = match self.below(if index.is_some() { 3 } else { 2 }) {
            0 => Indirect::Direct,
            1 => Indirect::Pre(outer),
            _ => Indirect::Post(outer),
        };
        let disp = self.variable_disp();
        Ea::Indexed {
            base,
            disp,
            index,
            indirect,
        }
    }

    fn operand(&mut self, modes: &[Mode]) -> Ea {
        let mode = self.pick(modes);
        match mode {
            Mode::DataReg => Ea::Register(Reg::D(self.reg())),
            Mode::AddressReg => Ea::Register(Reg::A(self.reg())),
            Mode::Postinc => Ea::Postinc(self.reg()),
            Mode::Predec => Ea::Predec(self.reg()),
            Mode::Ind => Ea::Ind(self.reg()),
            Mode::Disp => Ea::Disp {
                reg: self.reg(),
                disp: self.signed(16),
            },
            Mode::AregIndex => {
                let base = if self.yes() {
                    Base::Areg(self.reg())
                } else {
                    Base::Suppressed
                };
                self.indexed(base)
            }
            Mode::Absolute => Ea::Absolute(if self.yes() {
                address(self.signed(16))
            } else {
                address(self.unsigned_long())
            }),
            Mode::PcRel(ext) => Ea::PcRel(address(i64::from(ext) + self.signed(16))),
            Mode::PcIndexed(ext) => self.indexed(Base::PcAt(ext)),
            Mode::Immediate(width) => Ea::Immediate(self.literal(width)),
        }
    }

    fn pair(&mut self) -> (Ea, Ea) {
        let predec = self.yes();
        let make = |reg: u8| {
            if predec {
                Ea::Predec(reg)
            } else {
                Ea::Register(Reg::D(reg))
            }
        };
        (make(self.reg()), make(self.reg()))
    }

    fn cas_registers(&mut self) -> CasRegisters {
        CasRegisters {
            compare: self.reg(),
            update: self.reg(),
        }
    }

    fn cas_operand(&mut self) -> CasOperand {
        CasOperand {
            address: self.general(),
            registers: self.cas_registers(),
        }
    }

    fn count(&mut self, constant: impl FnOnce(&mut Rng) -> i64) -> Count {
        if self.yes() {
            Count::Constant(constant(self))
        } else {
            Count::DataRegister(self.reg())
        }
    }
}

const CASES: i64 = 59;

/// One random instruction at a random PC with its canonical length.
pub fn generate(rng: &mut Rng) -> Insn {
    let pc = if rng.yes() {
        (2 * rng.below(0x100000)) as u32
    } else {
        address(-2 * (1 + rng.below(32)))
    };
    let ext = pc.wrapping_add(2);
    let prefixed = pc.wrapping_add(4);
    let op = generate_op(rng, ext, prefixed);
    let length = asm::length(pc, &op);
    Insn { pc, length, op }
}

fn generate_op(r: &mut Rng, ext: u32, prefixed: u32) -> Op {
    let target = |r: &mut Rng| {
        let delta = match r.below(3) {
            0 => r.signed(8),
            1 => r.signed(16),
            _ => r.signed_long(),
        };
        address(i64::from(ext) + delta)
    };
    match r.below(CASES) {
        0 => {
            let width = r.size();
            let src = r.operand(&if width == Size::Byte {
                data(ext, width)
            } else {
                any(ext, width)
            });
            Op::Move(width, src, r.operand(&alterable()))
        }
        1 => {
            let width = r.wide();
            let src = r.operand(&any(ext, width));
            Op::Movea(width, src, r.reg())
        }
        2 => Op::Moveq(r.signed(8), r.reg()),
        3 => alu(r, ext),
        4 => {
            let width = r.wide();
            let src = quick_or(r, &any(ext, width));
            Op::Adda(width, src, r.reg())
        }
        5 => {
            let width = r.wide();
            let src = quick_or(r, &any(ext, width));
            Op::Suba(width, src, r.reg())
        }
        6 => {
            let width = r.wide();
            let src = r.operand(&any(ext, width));
            Op::Cmpa(width, src, r.reg())
        }
        7 => {
            let (src, dst) = r.pair();
            Op::Addx(r.size(), src, dst)
        }
        8 => {
            let (src, dst) = r.pair();
            Op::Subx(r.size(), src, dst)
        }
        9 => {
            let operation = r.pick(&[
                Unary::Negx,
                Unary::Neg,
                Unary::Not,
                Unary::Clr,
                Unary::Tst,
                Unary::Nbcd,
                Unary::Tas,
            ]);
            let width = if matches!(operation, Unary::Nbcd | Unary::Tas) {
                Size::Byte
            } else {
                r.size()
            };
            let modes = match operation {
                Unary::Tst if width == Size::Byte => data(ext, width),
                Unary::Tst => any(ext, width),
                _ => alterable(),
            };
            Op::Unary(operation, width, r.operand(&modes))
        }
        10 => Op::Ext(
            r.pick(&[Extend::ByteToWord, Extend::WordToLong, Extend::ByteToLong]),
            r.reg(),
        ),
        11 => Op::Swap(r.reg()),
        12 => {
            let operation = r.pick(&SHIFTS);
            if r.yes() {
                let width = r.size();
                let count = r.count(|r| 1 + r.below(8));
                Op::Shift(operation, width, count, Ea::Register(Reg::D(r.reg())))
            } else {
                Op::Shift(
                    operation,
                    Size::Word,
                    Count::Constant(1),
                    r.operand(&memory()),
                )
            }
        }
        13 => {
            let operation = r.pick(&[BitOp::Btst, BitOp::Bchg, BitOp::Bclr, BitOp::Bset]);
            let number = r.count(|r| r.below(256));
            let modes = match (operation, number) {
                (BitOp::Btst, Count::DataRegister(_)) => data(ext, Size::Byte),
                (BitOp::Btst, Count::Constant(_)) => {
                    let mut modes = alterable();
                    modes.extend(pc_modes(prefixed));
                    modes
                }
                _ => alterable(),
            };
            Op::Bit(operation, number, r.operand(&modes))
        }
        14 => {
            let operation = match r.below(8) {
                0 => BitfieldOp::Bftst,
                1 => BitfieldOp::Bfextu(r.reg()),
                2 => BitfieldOp::Bfchg,
                3 => BitfieldOp::Bfexts(r.reg()),
                4 => BitfieldOp::Bfclr,
                5 => BitfieldOp::Bfffo(r.reg()),
                6 => BitfieldOp::Bfset,
                _ => BitfieldOp::Bfins(r.reg()),
            };
            let modes = match operation {
                BitfieldOp::Bftst
                | BitfieldOp::Bfextu(_)
                | BitfieldOp::Bfexts(_)
                | BitfieldOp::Bfffo(_) => control(prefixed),
                _ => CONTROL_ALTERABLE.to_vec(),
            };
            let offset = r.count(|r| r.below(32));
            let width = r.count(|r| 1 + r.below(32));
            let mut pool = vec![Mode::DataReg];
            pool.extend(modes);
            Op::Bitfield {
                operation,
                offset,
                width,
                operand: r.operand(&pool),
            }
        }
        15 => {
            let sign = r.sign();
            let operand = r.operand(&data(ext, Size::Word));
            Op::MulWord(sign, operand, r.reg())
        }
        16 => {
            let sign = r.sign();
            let operand = r.operand(&data(prefixed, Size::Long));
            let low = r.reg();
            let high = if r.yes() { Some(r.reg()) } else { None };
            Op::MulLong {
                sign,
                operand,
                low,
                high,
            }
        }
        17 => {
            let sign = r.sign();
            let operand = r.operand(&data(ext, Size::Word));
            Op::DivWord(sign, operand, r.reg())
        }
        18 => {
            let quotient = r.reg();
            let remainder = r.reg();
            let dividend = if r.yes() {
                Dividend::Single(quotient)
            } else {
                Dividend::Double {
                    high: remainder,
                    low: quotient,
                }
            };
            let sign = r.sign();
            let operand = r.operand(&data(prefixed, Size::Long));
            Op::DivLong {
                sign,
                operand,
                dividend,
                quotient,
                remainder,
            }
        }
        19 => {
            let (src, dst) = r.pair();
            Op::Abcd(src, dst)
        }
        20 => {
            let (src, dst) = r.pair();
            Op::Sbcd(src, dst)
        }
        21 => {
            let (src, dst) = r.pair();
            Op::Pack(src, dst, r.signed(16))
        }
        22 => {
            let (src, dst) = r.pair();
            Op::Unpk(src, dst, r.signed(16))
        }
        23 => {
            let size = r.size();
            let registers = r.cas_registers();
            Op::Cas(size, registers, r.operand(&memory()))
        }
        24 => {
            let size = r.wide();
            let first = r.cas_operand();
            Op::Cas2(size, first, r.cas_operand())
        }
        25 => {
            let width = r.wide();
            let operand = r.operand(&data(ext, width));
            Op::Chk(width, operand, r.reg())
        }
        26 => {
            let kind = r.pick(&[Bounds::Check, Bounds::Compare]);
            let size = r.size();
            let operand = r.operand(&control(prefixed));
            Op::Bounds(kind, size, operand, r.general())
        }
        27 => Op::Bra(target(r)),
        28 => Op::Bsr(target(r)),
        29 => {
            let cond = r.pick(&CONDITIONS[2..]);
            Op::Bcc(cond, target(r))
        }
        30 => {
            let cond = r.cond();
            let reg = r.reg();
            Op::Dbcc(cond, reg, address(i64::from(ext) + r.signed(16)))
        }
        31 => {
            let cond = r.cond();
            Op::Scc(cond, r.operand(&alterable()))
        }
        32 => Op::Jmp(r.operand(&control(ext))),
        33 => Op::Jsr(r.operand(&control(ext))),
        34 => Op::Rts,
        35 => Op::Rtd(r.signed(16)),
        36 => Op::Rtr,
        37 => Op::Rte,
        38 => Op::Trap(r.below(16) as u8),
        39 => {
            let cond = r.cond();
            let value = match r.below(3) {
                0 => None,
                1 => Some((Size::Word, r.literal(Size::Word))),
                _ => Some((Size::Long, r.literal(Size::Long))),
            };
            Op::Trapcc(cond, value)
        }
        40 => Op::Trapv,
        41 => {
            let count = r.literal(Size::Byte);
            Op::Callm(count, r.operand(&control(prefixed)))
        }
        42 => Op::Rtm(r.general()),
        43 => {
            let operand = r.operand(&control(ext));
            Op::Lea(operand, r.reg())
        }
        44 => Op::Pea(r.operand(&control(ext))),
        45 => {
            let reg = r.reg();
            Op::Link(
                reg,
                if r.yes() {
                    r.signed(16)
                } else {
                    r.signed_long()
                },
            )
        }
        46 => Op::Unlk(r.reg()),
        47 => {
            let (left, right) = match r.below(3) {
                0 => (Reg::D(r.reg()), Reg::D(r.reg())),
                1 => (Reg::A(r.reg()), Reg::A(r.reg())),
                _ => (Reg::D(r.reg()), Reg::A(r.reg())),
            };
            Op::Exg(left, right)
        }
        48 => {
            let direction = r.pick(&[Direction::ToMemory, Direction::FromMemory]);
            let mut modes = match direction {
                Direction::ToMemory => vec![Mode::Predec],
                Direction::FromMemory => {
                    let mut modes = vec![Mode::Postinc];
                    modes.extend(control(prefixed));
                    modes
                }
            };
            if direction == Direction::ToMemory {
                modes.extend(CONTROL_ALTERABLE);
            }
            let operand = r.operand(&modes);
            let mut registers: Vec<Reg> = (0..16)
                .map(|i| if i < 8 { Reg::D(i) } else { Reg::A(i - 8) })
                .collect();
            if matches!(operand, Ea::Predec(_)) {
                registers.reverse();
            }
            let size = r.wide();
            let registers = registers.into_iter().filter(|_| r.yes()).collect();
            Op::Movem(direction, size, registers, operand)
        }
        49 => {
            let mem = Ea::Disp {
                reg: r.reg(),
                disp: r.signed(16),
            };
            let data = Ea::Register(Reg::D(r.reg()));
            let size = r.wide();
            if r.yes() {
                Op::Movep(size, mem, data)
            } else {
                Op::Movep(size, data, mem)
            }
        }
        50 => {
            let direction = r.pick(&[Direction::ToMemory, Direction::FromMemory]);
            let size = r.size();
            let reg = r.general();
            Op::Moves(direction, size, reg, r.operand(&memory()))
        }
        51 => {
            let direction = r.control_move();
            let reg = r.general();
            Op::Movec(direction, reg, r.pick(&CONTROLS))
        }
        52 => {
            let status = r.status();
            Op::FromStatus(status, r.operand(&alterable()))
        }
        53 => {
            let status = r.status();
            Op::ToStatus(status, r.operand(&data(ext, Size::Word)))
        }
        54 => {
            let direction = r.control_move();
            Op::MoveUsp(direction, r.reg())
        }
        55 => {
            let status = r.status();
            let operation = r.pick(&[Alu::Or, Alu::And, Alu::Eor]);
            let width = if status == Status::Sr {
                Size::Word
            } else {
                Size::Byte
            };
            Op::LogicStatus(operation, status, r.literal(width))
        }
        56 => Op::Stop(r.literal(Size::Word)),
        57 => Op::Reset,
        _ => Op::Nop,
    }
}

fn quick_or(r: &mut Rng, modes: &[Mode]) -> Ea {
    if r.yes() {
        Ea::Immediate(1 + r.below(8))
    } else {
        r.operand(modes)
    }
}

fn alu(r: &mut Rng, ext: u32) -> Op {
    let width = r.size();
    let operation = r.pick(&[Alu::Add, Alu::Sub, Alu::And, Alu::Or, Alu::Eor, Alu::Cmp]);
    let forms: &[u8] = match operation {
        Alu::Eor => &[0, 2],
        Alu::Cmp => &[0, 1, 3],
        _ => &[0, 1, 2],
    };
    match r.pick(forms) {
        0 => {
            let value = if matches!(operation, Alu::Add | Alu::Sub) && r.yes() {
                1 + r.below(8)
            } else {
                r.literal(width)
            };
            let dst_modes = if operation == Alu::Cmp {
                let mut modes = alterable();
                modes.extend(pc_modes(ext.wrapping_add(if width == Size::Long {
                    4
                } else {
                    2
                })));
                modes
            } else {
                alterable()
            };
            Op::Alu(
                operation,
                width,
                Ea::Immediate(value),
                r.operand(&dst_modes),
            )
        }
        1 => {
            let src_modes =
                if width != Size::Byte && matches!(operation, Alu::Add | Alu::Sub | Alu::Cmp) {
                    any(ext, width)
                } else {
                    data(ext, width)
                };
            let src = r.operand(&src_modes);
            Op::Alu(operation, width, src, Ea::Register(Reg::D(r.reg())))
        }
        2 => {
            let dst_modes = if operation == Alu::Eor {
                alterable()
            } else {
                memory()
            };
            let src = Ea::Register(Reg::D(r.reg()));
            Op::Alu(operation, width, src, r.operand(&dst_modes))
        }
        _ => Op::Alu(operation, width, Ea::Postinc(r.reg()), Ea::Postinc(r.reg())),
    }
}
