use super::cfg::{Boundary, Cfg};
use super::sem::{BinOp, Expr};
use crate::base::error::hex_alt;
use crate::base::pc::{Pc, PcMap, physical};
use crate::discover::program::Program;
use crate::m68k::decode::Decoded;
use crate::m68k::flow::{Escape, Flow};
use crate::m68k::insn::{Alu, Cond, Ea, Insn, Op, Reg, Size, Unary};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Shape {
    Spin,
    PollBcc {
        address: Expr,
        size: Size,
        cond: Cond,
    },
    Affine {
        word: Expr,
    },
}

/// The path starts at the head and ends at the instruction that branches back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdleLoop {
    pub head: Pc,
    pub path: Vec<Pc>,
    pub shape: Shape,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Rule {
    Head,
    NativeNodes,
    Cycle,
    BodyEffects,
    ShapeParameters,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Violation {
    pub head: Pc,
    pub rule: Rule,
}

pub fn describe_violation(violation: &Violation) -> String {
    let reason = match violation.rule {
        Rule::Head => "head agrees with map key and first path PC",
        Rule::NativeNodes => "every path PC is decoded and native",
        Rule::Cycle => "path follows native edges and balanced calls back to the head",
        Rule::BodyEffects => "instructions and effects fit an idle shape",
        Rule::ShapeParameters => "shape and parameters agree with the instructions",
    };
    format!(
        "{} fails idle rule: {reason}",
        hex_alt(i64::from(violation.head))
    )
}

pub fn to_tsv(shape: &Shape) -> &'static str {
    match shape {
        Shape::Spin => "spin",
        Shape::PollBcc { .. } => "poll",
        Shape::Affine { .. } => "affine",
    }
}

fn next(insn: &Insn) -> Pc {
    physical(insn.next_address())
}

const MAX_PATH: usize = 32;

fn invariant_address(allow_stack: bool, ea: &Ea) -> Option<Expr> {
    match ea {
        Ea::Absolute(address) => Some(Expr::Const(i64::from(*address))),
        Ea::Ind(reg) if allow_stack || *reg != 7 => Some(Expr::Reg(super::sem::Register::A(*reg))),
        Ea::Disp { reg, disp } if allow_stack || *reg != 7 => Some(Expr::bin(
            BinOp::Add,
            Expr::Reg(super::sem::Register::A(*reg)),
            Expr::Const(*disp),
        )),
        _ => None,
    }
}

/// Keep only operations on the loaded data register. A single-register
/// long multiply preserves the affine form modulo 2^32.
fn affine_arithmetic(register: u8, insn: &Insn) -> bool {
    match &insn.op {
        Op::Alu(Alu::Add | Alu::Sub, Size::Long, Ea::Immediate(_), Ea::Register(Reg::D(dest))) => {
            *dest == register
        }
        Op::MulLong {
            operand: Ea::Immediate(_),
            low,
            high: None,
            ..
        } => *low == register,
        _ => false,
    }
}

fn affine_body(path: &[Insn]) -> Option<Shape> {
    let [first, rest @ ..] = path else {
        return None;
    };
    let Op::Move(Size::Long, source, Ea::Register(Reg::D(register))) = &first.op else {
        return None;
    };
    let register = *register;
    let word = invariant_address(false, source)?;
    let [arithmetic, tail @ ..] = rest else {
        return None;
    };
    if !affine_arithmetic(register, arithmetic) {
        return None;
    }
    let skipped = tail
        .iter()
        .take_while(|insn| affine_arithmetic(register, insn))
        .count();
    let [store, swaps @ ..] = &tail[skipped..] else {
        return None;
    };
    match &store.op {
        Op::Move(Size::Long, Ea::Register(Reg::D(src)), dest)
            if *src == register
                && invariant_address(false, dest).as_ref() == Some(&word)
                && swaps.iter().all(|insn| insn.op == Op::Swap(register)) =>
        {
            Some(Shape::Affine { word })
        }
        _ => None,
    }
}

fn classify(path: &[Insn]) -> Option<Shape> {
    match path {
        [
            Insn {
                op: Op::Bra(target),
                pc,
                ..
            },
        ] if physical(*target) == *pc => Some(Shape::Spin),
        [
            Insn {
                op: Op::Unary(Unary::Tst, size, ea),
                ..
            },
            Insn {
                op: Op::Bcc(cond, _),
                ..
            },
        ] => invariant_address(true, ea).map(|address| Shape::PollBcc {
            address,
            size: *size,
            cond: *cond,
        }),
        [Insn { op: Op::Jsr(_), .. }, ..] => {
            let body: Vec<Insn> = path
                .iter()
                .filter(|insn| !matches!(insn.op, Op::Jsr(_) | Op::Rts | Op::Bra(_)))
                .cloned()
                .collect();
            affine_body(&body)
        }
        _ => None,
    }
}

enum Step {
    Continue(Pc, Vec<Pc>),
    Close,
}

/// A return edge is recovered from the matched call's return PC. All other
/// transfers use decoded static flow. Only the final BRA can close an affine path.
fn affine_step(head: Pc, stack: &[Pc], insn: &Insn) -> Option<Step> {
    let flow = Flow::of_insn(insn);
    match (&insn.op, flow.targets.as_slice(), &flow.escape, stack) {
        (Op::Jsr(_), [target], None, _) => {
            let mut stack = stack.to_vec();
            stack.push(next(insn));
            Some(Step::Continue(*target, stack))
        }
        (Op::Rts, [], Some(Escape::Return), [rest @ .., return_pc]) => {
            Some(Step::Continue(*return_pc, rest.to_vec()))
        }
        (Op::Bra(_), [target], None, []) if *target == head => Some(Step::Close),
        (Op::Jsr(_) | Op::Rts | Op::Bra(_), ..) => None,
        (_, [], None, _) if flow.falls_through => Some(Step::Continue(next(insn), stack.to_vec())),
        _ => None,
    }
}

fn affine_path(program: &Program, native: &dyn Fn(Pc) -> bool, head: Pc) -> Option<Vec<Insn>> {
    let mut path: Vec<Insn> = Vec::new();
    let mut stack: Vec<Pc> = Vec::new();
    let mut pc = head;
    for _ in 0..MAX_PATH {
        if !native(pc) {
            return None;
        }
        let insn = program.insn(pc)?;
        path.push(insn.clone());
        match affine_step(head, &stack, insn)? {
            Step::Close => return Some(path),
            Step::Continue(target, rest) => {
                pc = target;
                stack = rest;
            }
        }
    }
    None
}

pub fn find(program: &Program, native: &dyn Fn(Pc) -> bool) -> PcMap<IdleLoop> {
    let mut loops = PcMap::new();
    for (&head, decoded) in &program.decoded {
        let Decoded::Insn(insn) = decoded else {
            continue;
        };
        let path: Option<Vec<Insn>> = match &insn.op {
            Op::Bra(target) if physical(*target) == head && native(head) => {
                Some(vec![insn.clone()])
            }
            Op::Unary(Unary::Tst, ..) if native(head) && native(next(insn)) => {
                match program.insn(next(insn)) {
                    Some(
                        branch @ Insn {
                            op: Op::Bcc(_, target),
                            ..
                        },
                    ) if physical(*target) == head => Some(vec![insn.clone(), branch.clone()]),
                    _ => None,
                }
            }
            Op::Jsr(_) => affine_path(program, native, head),
            _ => None,
        };
        let Some(path) = path else { continue };
        if let Some(shape) = classify(&path) {
            loops.insert(
                head,
                IdleLoop {
                    head,
                    path: path.iter().map(|insn| insn.pc).collect(),
                    shape,
                },
            );
        }
    }
    loops
}

fn cfg_edge(cfg: &Cfg, insn: &Insn, target: Pc) -> bool {
    cfg.nodes
        .get(&insn.pc)
        .is_some_and(|node| node.succ.contains(&target))
}

fn replay(cfg: &Cfg, head: Pc, stack: &[Pc], path: &[Insn]) -> bool {
    match path {
        [insn] => {
            matches!(affine_step(head, stack, insn), Some(Step::Close)) && cfg_edge(cfg, insn, head)
        }
        [insn, following, ..] => match affine_step(head, stack, insn) {
            Some(Step::Continue(target, stack)) if target == following.pc => {
                let edge = match insn.op {
                    Op::Rts => cfg
                        .nodes
                        .get(&insn.pc)
                        .is_some_and(|node| node.boundaries.contains(&Boundary::Return)),
                    _ => cfg_edge(cfg, insn, target),
                };
                edge && replay(cfg, head, &stack, &path[1..])
            }
            _ => false,
        },
        [] => false,
    }
}

fn check_cycle(cfg: &Cfg, head: Pc, path: &[Insn]) -> bool {
    match path {
        [
            branch @ Insn {
                op: Op::Bra(target),
                ..
            },
        ] => physical(*target) == head && cfg_edge(cfg, branch, head),
        [
            test,
            branch @ Insn {
                op: Op::Bcc(_, target),
                ..
            },
        ] => {
            let fallthrough = Flow {
                targets: Vec::new(),
                falls_through: true,
                escape: None,
            };
            Flow::of_insn(test) == fallthrough
                && next(test) == branch.pc
                && physical(*target) == head
                && cfg_edge(cfg, test, branch.pc)
                && cfg_edge(cfg, branch, head)
        }
        _ => path.len() <= MAX_PATH && replay(cfg, head, &[], path),
    }
}

pub fn check_all(
    program: &Program,
    cfg: &Cfg,
    loops: &PcMap<IdleLoop>,
) -> std::result::Result<(), Vec<Violation>> {
    let mut violations = Vec::new();
    for (&head, idle) in loops {
        let failure = if idle.head != head || idle.path.first() != Some(&head) {
            Some(Rule::Head)
        } else {
            let instructions: Vec<Insn> = idle
                .path
                .iter()
                .filter(|&&pc| cfg.native(pc))
                .filter_map(|&pc| program.insn(pc).cloned())
                .collect();
            if idle.path.len() != instructions.len() {
                Some(Rule::NativeNodes)
            } else if !check_cycle(cfg, head, &instructions) {
                Some(Rule::Cycle)
            } else {
                match classify(&instructions) {
                    None => Some(Rule::BodyEffects),
                    Some(shape) if shape != idle.shape => Some(Rule::ShapeParameters),
                    Some(_) => None,
                }
            }
        };
        if let Some(rule) = failure {
            violations.push(Violation { head, rule });
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}
