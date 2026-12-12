//! The generated `blocks_*.c` shards: one C function per layout function.

use std::collections::BTreeSet;

use crate::analyse::idle_loop::{IdleLoop, Shape};
use crate::analyse::sem;
use crate::base::error::{Error, Result, hex_alt};
use crate::base::pc::{Pc, PcMap};
use crate::discover::selection::Disposition;
use crate::emit::c::{BinOp, Expr, Func, Stmt, write_func};
use crate::emit::layout::{self, Layout, Shard, Transfer};
use crate::emit::lower;
use crate::emit::lowered::Body;
use crate::m68k::flow::{Escape, Flow};
use crate::m68k::insn::{Ea, Insn, Op};

macro_rules! abi_guard {
    () => {
        "#if F3RT_ABI_VERSION != 7\n#error \"Generated program and f3rt ABI versions differ\"\n#endif\n"
    };
}

pub(crate) use abi_guard;

pub const ABI_GUARD: &str = abi_guard!();

pub const PREAMBLE: &str = concat!(
    "/* Generated from user-supplied ROM. Do not commit. */\n#include <f3rt/cpu_abi.h>\n",
    abi_guard!(),
    "#include <f3rt/block_profile.h>\n#include \"recomp/cpu_ops.h\"\n"
);

pub fn declaration(name: &str) -> String {
    format!("extern void {name}(f3_cpu *cpu);\n")
}

fn pc_field() -> Expr {
    lower::field("pc")
}

fn uint(value: impl Into<i64>) -> Expr {
    Expr::UInt(value.into())
}

fn idle(idle_loop: &IdleLoop) -> Stmt {
    match &idle_loop.shape {
        Shape::Spin | Shape::Affine { .. } => lower::cpu_call("F3_IDLE", vec![]),
        Shape::PollBcc {
            address,
            size,
            cond,
        } => lower::cpu_call(
            "F3_IDLE_POLL_BCC",
            vec![
                lower::expr(address),
                uint(sem::bytes(*size)),
                uint(lower::condition_code(*cond)),
            ],
        ),
    }
}

fn transfers(layout: &Layout, name: &str, transfer: &Transfer) -> Result<Vec<Stmt>> {
    let deadline = Expr::bin(
        BinOp::Lt,
        lower::field("steps"),
        lower::field("dispatch_deadline"),
    );
    let untraced = !Expr::bin(BinOp::And, lower::field("sr"), uint(0xc000));
    let jump = |target: Pc| -> Result<Stmt> {
        let owner = layout.owner.get(&target).ok_or_else(|| {
            Error::at(
                "blocks",
                format!(
                    "no owner for transfer target at {}",
                    hex_alt(i64::from(target))
                ),
            )
        })?;
        Ok(if owner == name {
            Stmt::Goto(layout::label(target))
        } else {
            Stmt::Chain(owner.clone())
        })
    };
    let mut chains = Vec::new();
    for &target in &transfer.direct {
        chains.push(Stmt::If(
            Expr::bin(BinOp::Eq, pc_field(), uint(target)),
            vec![jump(target)?],
            vec![],
        ));
    }
    if !transfer.indirect.is_empty() {
        let cases = transfer
            .indirect
            .iter()
            .map(|&target| Ok((i64::from(target), vec![jump(target)?])))
            .collect::<Result<Vec<_>>>()?;
        chains.push(Stmt::Switch(pc_field(), cases, vec![Stmt::Break]));
    }
    if transfer.dispatch {
        chains.push(Stmt::DispatchPc);
    }
    if chains.is_empty() {
        return Ok(vec![Stmt::Return]);
    }
    let guard = Expr::AndThen(vec![
        !lower::field("halted"),
        !lower::field("stopped"),
        untraced,
        deadline,
    ]);
    Ok(vec![Stmt::If(guard, chains, vec![]), Stmt::Return])
}

fn splice_transfer(tail: &[Stmt], stmts: &[Stmt]) -> Vec<Stmt> {
    let mut out = Vec::with_capacity(stmts.len());
    for stmt in stmts {
        match stmt {
            Stmt::Transfer => out.extend_from_slice(tail),
            Stmt::If(test, yes, no) => out.push(Stmt::If(
                test.clone(),
                splice_transfer(tail, yes),
                splice_transfer(tail, no),
            )),
            Stmt::Block(body) => out.push(Stmt::Block(splice_transfer(tail, body))),
            Stmt::Repeat(body) => out.push(Stmt::Repeat(splice_transfer(tail, body))),
            stmt => out.push(stmt.clone()),
        }
    }
    out
}

fn can_return(stmt: &Stmt) -> bool {
    match stmt {
        Stmt::Return | Stmt::Transfer | Stmt::Chain(_) | Stmt::DispatchPc => true,
        Stmt::If(_, yes, no) => yes.iter().any(can_return) || no.iter().any(can_return),
        Stmt::Block(body) | Stmt::Repeat(body) => body.iter().any(can_return),
        Stmt::Switch(_, cases, default) => {
            cases.iter().any(|(_, body)| body.iter().any(can_return))
                || default.iter().any(can_return)
        }
        _ => false,
    }
}

fn ridingf_trampoline(game_id: &str, insn: &Insn) -> Vec<Stmt> {
    match (game_id, insn.pc, &insn.op) {
        ("ridingf", 0x039578, Op::Jmp(Ea::Ind(2))) => {
            // The table at $039620 supplies GE, LT, GT and LE. The ROM bypasses
            // the trampoline for zero and negative entries. CMP.W at $039572
            // sets the CCR, and the intervening JMP leaves it intact.
            // The taken Bcc +2 skips JMP (A1) and lands on JMP (A0).
            let ram_pc = uint(0x40f000);
            let condition = lower::call(
                "f3_eval_cond",
                vec![lower::call("f3_read8", vec![ram_pc.clone()])],
            );
            let areg = |reg: i64| Expr::element(lower::field("a"), uint(reg));
            vec![Stmt::If(
                Expr::bin(BinOp::Eq, pc_field(), ram_pc),
                vec![
                    Stmt::Assign(pc_field(), Expr::select(condition, areg(0), areg(1))),
                    lower::assign(
                        "steps",
                        Expr::bin(BinOp::Add, lower::field("steps"), uint(2)),
                    ),
                ],
                vec![],
            )]
        }
        _ => Vec::new(),
    }
}

struct Hooks {
    starts: PcMap<Vec<i64>>,
    ends: PcMap<Vec<i64>>,
}

impl Hooks {
    fn calls(table: &PcMap<Vec<i64>>, key: &str, pc: Pc) -> impl Iterator<Item = Stmt> {
        table
            .get(&pc)
            .into_iter()
            .flatten()
            .map(move |&id| lower::cpu_call(key, vec![uint(id)]))
    }

    fn at(&self, pc: Pc) -> bool {
        self.starts.contains_key(&pc) || self.ends.contains_key(&pc)
    }
}

fn function_body(
    check_yield: &dyn Fn(Pc) -> Result<()>,
    layout: &Layout,
    hooks: &Hooks,
    func: &layout::Func,
) -> Result<Func> {
    let game_id = layout.selection.config().game.id.as_str();
    let last = *func
        .pcs
        .last()
        .expect("a layout function has at least one entry");
    let mut body_statements = Vec::new();
    for &address in &func.pcs {
        let rom = !layout.is_ram(address);
        let profile =
            rom.then(|| Stmt::Expr(Expr::call("F3_PROFILE_HIT_MAIN", vec![uint(address)])));
        let idle = layout.idle.get(&address).map(idle);
        let entry = layout.selection.entries.get(&address);
        let body = match layout.lowered.bodies().get(&address) {
            None => match entry {
                Some((Disposition::RamException(vector), _)) => {
                    vec![
                        lower::cpu_call("f3_exception", vec![uint(*vector), pc_field()]),
                        Stmt::Return,
                    ]
                }
                _ => {
                    return Err(Error::at(
                        "blocks",
                        format!("missing body at {}", hex_alt(i64::from(address))),
                    ));
                }
            },
            Some(Body::Fallback) => vec![
                Stmt::If(
                    !lower::call("f3_fallback", vec![]),
                    vec![lower::assign("halted", uint(1))],
                    vec![],
                ),
                Stmt::Return,
            ],
            Some(Body::Native(lowered)) => {
                let transfer = layout.transfers.get(&address).ok_or_else(|| {
                    Error::at(
                        "blocks",
                        format!("missing transfer at {}", hex_alt(i64::from(address))),
                    )
                })?;
                let before_transfer = match entry {
                    Some((Disposition::Native(insn), _)) => match Flow::of_insn(insn).escape {
                        Some(Escape::Computed(_)) => {
                            let mut stmts = ridingf_trampoline(game_id, insn);
                            stmts.push(Stmt::Expr(Expr::call(
                                "F3_PROFILE_INDIRECT_MAIN",
                                vec![uint(address), pc_field()],
                            )));
                            stmts
                        }
                        _ => Vec::new(),
                    },
                    Some(_) => Vec::new(),
                    None => {
                        return Err(Error::at(
                            "blocks",
                            format!("missing entry at {}", hex_alt(i64::from(address))),
                        ));
                    }
                };
                let mut tail = before_transfer;
                tail.extend(transfers(layout, &func.name, transfer)?);
                splice_transfer(&tail, &lowered.stmts)
            }
        };
        if address == last || body.iter().any(can_return) {
            check_yield(address)?;
        }
        let mut block = Vec::new();
        block.extend(Hooks::calls(&hooks.ends, "F3_UNIT_EXIT", address));
        block.extend(Hooks::calls(&hooks.starts, "F3_UNIT_ENTER", address));
        block.extend(profile);
        block.extend(idle);
        block.extend(body);
        body_statements.push(Stmt::Label(layout::label(address)));
        body_statements.push(Stmt::Block(block));
    }
    let cases = func
        .pcs
        .iter()
        .map(|&address| (i64::from(address), vec![Stmt::Goto(layout::label(address))]))
        .collect();
    let mut body = vec![Stmt::Switch(pc_field(), cases, vec![Stmt::Return])];
    body.extend(body_statements);
    Ok(Func {
        name: func.name.clone(),
        body,
    })
}

fn file(
    check_yield: &dyn Fn(Pc) -> Result<()>,
    layout: &Layout,
    hooks: &Hooks,
    shard: &Shard,
) -> Result<(String, String)> {
    let hooked = shard
        .functions
        .iter()
        .any(|func| func.pcs.iter().any(|&pc| hooks.at(pc)));
    let mut externs = BTreeSet::new();
    for func in &shard.functions {
        for pc in &func.pcs {
            let transfer = layout.transfers.get(pc).ok_or_else(|| {
                Error::at(
                    "blocks",
                    format!("missing transfer at {}", hex_alt(i64::from(*pc))),
                )
            })?;
            for target in transfer.direct.iter().chain(&transfer.indirect) {
                let owner = layout.owner.get(target).ok_or_else(|| {
                    Error::at(
                        "blocks",
                        format!(
                            "no owner for transfer target at {}",
                            hex_alt(i64::from(*target))
                        ),
                    )
                })?;
                externs.insert(owner.as_str());
            }
        }
    }
    let mut output = String::with_capacity(4096);
    output.push_str(PREAMBLE);
    if hooked {
        output.push_str(&layout.selection.units.guard_lines());
    }
    for name in externs {
        output.push_str(&declaration(name));
    }
    for func in &shard.functions {
        write_func(
            &mut output,
            &function_body(check_yield, layout, hooks, func)?,
        );
    }
    Ok((shard.filename.clone(), output))
}

pub fn files(
    check_yield: &dyn Fn(Pc) -> Result<()>,
    layout: &Layout,
) -> Result<Vec<(String, String)>> {
    let (starts, ends) = layout.selection.units.hooks();
    let hooks = Hooks { starts, ends };
    layout
        .shards
        .iter()
        .map(|shard| file(check_yield, layout, &hooks, shard))
        .collect()
}
