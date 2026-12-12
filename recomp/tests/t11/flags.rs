use std::collections::HashSet;

use f3recomp::analyse::flags::{self, Pending};
use f3recomp::analyse::sem::{self, Arithmetic, BinOp, Expr, Producer, Width};
use f3recomp::base::ccr::{Ccr, Flag};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Logic,
    Add,
    Sub,
    Cmp,
}

#[derive(Clone, Copy)]
struct Operation {
    kind: Kind,
    src: i64,
    dst: i64,
    width: Width,
    result: i64,
}

fn bit(set: bool, mask: i64) -> i64 {
    if set { mask } else { 0 }
}

fn pending_flags(op: Operation, sr: i64) -> i64 {
    let Operation {
        kind,
        src,
        dst,
        width,
        result,
    } = op;
    let mask = sem::mask(width);
    let sign = sem::sign(width);
    let nz = bit(result & mask == 0, 4) | bit(result & sign != 0, 8);
    match kind {
        Kind::Logic => (sr & 16) | nz,
        Kind::Add => {
            let carry = (result & mask) < (src & mask);
            let overflow = (src ^ result) & (dst ^ result) & sign != 0;
            nz | bit(carry, 17) | bit(overflow, 2)
        }
        Kind::Sub | Kind::Cmp => {
            let carry = (dst & mask) < (src & mask);
            let overflow = (dst ^ src) & (dst ^ result) & sign != 0;
            let x = if kind == Kind::Sub {
                bit(carry, 16)
            } else {
                sr & 16
            };
            x | nz | bit(carry, 1) | bit(overflow, 2)
        }
    }
}

fn eager_flags(op: Operation, old: i64) -> i64 {
    let Operation {
        kind,
        src,
        dst,
        width,
        result,
    } = op;
    let modulus = sem::mask(width) + 1;
    let sign = sem::sign(width);
    let signed = |value: i64| {
        if value >= sign {
            value - modulus
        } else {
            value
        }
    };
    let (carry, overflow) = match kind {
        Kind::Logic => (false, false),
        Kind::Add => {
            let sum = signed(dst) + signed(src);
            (dst + src >= modulus, sum < -sign || sum >= sign)
        }
        Kind::Sub | Kind::Cmp => {
            let difference = signed(dst) - signed(src);
            (dst - src < 0, difference < -sign || difference >= sign)
        }
    };
    let x = if matches!(kind, Kind::Add | Kind::Sub) {
        carry
    } else {
        old & 16 != 0
    };
    [
        (carry, 1),
        (overflow, 2),
        (result == 0, 4),
        (result >= sign, 8),
        (x, 16),
    ]
    .into_iter()
    .fold(0, |flags, (set, bit)| if set { flags | bit } else { flags })
}

fn producer(op: Operation) -> Producer {
    let Operation {
        kind,
        src,
        dst,
        width,
        result,
    } = op;
    let arithmetic = Arithmetic {
        src: Expr::Const(src),
        dst: Expr::Const(dst),
        result: Expr::Const(result),
        width,
    };
    match kind {
        Kind::Logic => Producer::Logic {
            result: Expr::Const(result),
            width,
        },
        Kind::Add => Producer::Add(arithmetic),
        Kind::Sub => Producer::Sub(arithmetic),
        Kind::Cmp => Producer::Cmp(arithmetic),
    }
}

fn eval(expr: &Expr) -> i64 {
    match expr {
        Expr::Const(value) => *value,
        Expr::Bin(BinOp::And, a, b) => eval(a) & eval(b),
        Expr::Bin(BinOp::Lt, a, b) => i64::from(eval(a) < eval(b)),
        _ => panic!("unexpected specialised X expression"),
    }
}

const FLAG_BITS: [(Flag, i64); 5] = [
    (Flag::X, 16),
    (Flag::N, 8),
    (Flag::Z, 4),
    (Flag::V, 2),
    (Flag::C, 1),
];

fn live_set(bits: i64) -> Ccr {
    FLAG_BITS.iter().fold(Ccr::NONE, |live, (flag, bit)| {
        if bits & bit != 0 {
            live.union(Ccr::singleton(*flag))
        } else {
            live
        }
    })
}

fn operations() -> Vec<Operation> {
    let mut operations = Vec::new();
    for width in [Width::Byte, Width::Word, Width::Long] {
        let sign = sem::sign(width);
        let mask = sem::mask(width);
        for kind in [Kind::Logic, Kind::Add, Kind::Sub, Kind::Cmp] {
            let inputs: Vec<(i64, i64)> = match kind {
                Kind::Logic => vec![(0, 0), (0, 1), (0, sign), (0, mask)],
                Kind::Add => vec![(0, 0), (1, mask), (1, sign - 1), (sign, sign), (1, 0)],
                Kind::Sub | Kind::Cmp => vec![(0, 0), (1, 0), (1, sign), (mask, sign - 1), (0, 1)],
            };
            for (src, dst) in inputs {
                let result = match kind {
                    Kind::Logic => dst,
                    Kind::Add => dst + src,
                    Kind::Sub | Kind::Cmp => dst - src,
                } & mask;
                operations.push(Operation {
                    kind,
                    src,
                    dst,
                    width,
                    result,
                });
            }
        }
    }
    operations
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct State {
    sr: i64,
    pending: i64,
    eager: i64,
    claim: i64,
}

/// Pending payloads are interchangeable when their flush agrees for both SR.X values. Intern
/// that observable state to keep the length-four search small.
fn pending_key(op: Operation) -> i64 {
    pending_flags(op, 0) | (pending_flags(op, 16) << 5)
}

fn flush(sr: i64, pending: i64) -> i64 {
    if pending == -1 {
        sr
    } else if sr & 16 == 0 {
        pending & 31
    } else {
        pending >> 5
    }
}

type Transition = (i64, Box<dyn Fn(State) -> State>);

fn transitions(operations: &[Operation]) -> Vec<Vec<Transition>> {
    operations
        .iter()
        .map(|&op| {
            let ir = producer(op);
            let key = pending_key(op);
            let eager: Vec<i64> = (0..32).map(|old| eager_flags(op, old)).collect();
            let written = if matches!(op.kind, Kind::Add | Kind::Sub) {
                31
            } else {
                15
            };
            (0..32)
                .map(|live| {
                    let specialised = flags::specialise(&ir, live_set(live));
                    let update_pending: Box<dyn Fn(i64) -> i64> = match specialised.pending {
                        Pending::Keep => Box::new(|pending| pending),
                        Pending::Clear => Box::new(|_| -1),
                        Pending::Install(value) => {
                            assert!(ir == value, "installed producer payload changed");
                            Box::new(move |_| key)
                        }
                    };
                    let update_sr: Box<dyn Fn(i64) -> i64> = match specialised.x {
                        None => Box::new(|sr| sr),
                        Some(value) => {
                            let x = eval(&value) << 4;
                            Box::new(move |sr| (sr & 15) | x)
                        }
                    };
                    let eager = eager.clone();
                    let apply: Box<dyn Fn(State) -> State> = Box::new(move |state| State {
                        sr: update_sr(state.sr),
                        pending: update_pending(state.pending),
                        eager: eager[state.eager as usize],
                        claim: live,
                    });
                    (live & !written, apply)
                })
                .collect()
        })
        .collect()
}

#[test]
fn certified_sequences_through_length_four() {
    let operations = operations();
    let transitions = transitions(&operations);
    let mut seen: HashSet<State> = HashSet::new();
    let mut frontier: Vec<State> = Vec::new();
    let mut add = |queue: &mut Vec<State>, state: State| {
        if seen.insert(state) {
            queue.push(state);
        }
    };
    let entry_keys: Vec<i64> = std::iter::once(-1)
        .chain(operations.iter().map(|&op| pending_key(op)))
        .collect();
    for sr in 0..32 {
        for &pending in &entry_keys {
            let eager = flush(sr, pending);
            if (eager ^ sr) & 16 == 0 {
                add(
                    &mut frontier,
                    State {
                        sr,
                        pending,
                        eager,
                        claim: 31,
                    },
                );
            }
        }
    }
    let entry_count = frontier.len();
    let mut checks = 0u64;
    let mut check = |depth: usize, next: &mut Vec<State>, state: State| {
        checks += 1;
        let actual = flush(state.sr, state.pending);
        assert!(
            (actual ^ state.eager) & state.claim == 0,
            "depth {depth} live={:02x} eager={:02x} materialised={actual:02x} pending={}",
            state.claim,
            state.eager,
            state.pending
        );
        assert!(
            !(state.claim & 16 != 0 && (actual ^ state.sr) & 16 != 0),
            "depth {depth} violated the live-X representation invariant"
        );
        add(next, state);
    };
    for depth in 1..=4 {
        let mut next = Vec::new();
        for &state in &frontier {
            for transition in transitions.iter().flatten() {
                let (needed, apply) = transition;
                if needed & state.claim == *needed {
                    check(depth, &mut next, apply(state));
                }
            }
            // Materialised partial and full writes, plus a no-op or a flag read. The
            // comparison on each transition observes every flag in the claim.
            for claim in 0..32 {
                if claim & state.claim == claim {
                    check(depth, &mut next, State { claim, ..state });
                }
                let retained = claim & !4;
                if retained & state.claim == retained {
                    for z in [0, 4] {
                        let set_z = |ccr: i64| (ccr & !4) | z;
                        check(
                            depth,
                            &mut next,
                            State {
                                sr: set_z(flush(state.sr, state.pending)),
                                pending: -1,
                                eager: set_z(state.eager),
                                claim,
                            },
                        );
                    }
                }
                for ccr in 0..32 {
                    check(
                        depth,
                        &mut next,
                        State {
                            sr: ccr,
                            pending: -1,
                            eager: ccr,
                            claim,
                        },
                    );
                }
            }
        }
        frontier = next;
    }
    println!(
        "{} concrete producers, {entry_count} entry states, {} reachable states, {checks} checked transitions",
        operations.len(),
        seen.len()
    );
}
