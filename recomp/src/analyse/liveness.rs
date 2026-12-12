use std::collections::{BTreeMap, VecDeque};

use super::cfg::{Cfg, Node};
use crate::base::ccr::Ccr;
use crate::base::pc::{Pc, PcMap, PcSet};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Liveness {
    pub live_in: PcMap<Ccr>,
    pub live_out: PcMap<Ccr>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlagMode {
    Eager,
    Lazy,
}

fn base(yields: &PcSet, interrupt_observes: Ccr, node: &Node) -> Ccr {
    if !node.boundaries.is_empty() {
        Ccr::ALL
    } else if yields.contains(&node.pc) {
        interrupt_observes
    } else {
        Ccr::NONE
    }
}

/// Every PC that has a CFG node.
pub fn node_pcs(cfg: &Cfg) -> PcSet {
    cfg.nodes.keys().copied().collect()
}

/// Each node's live-in under the given live-out sets; nodes without one are skipped.
pub fn project_live_in(cfg: &Cfg, live_out: &PcMap<Ccr>) -> PcMap<Ccr> {
    cfg.nodes
        .iter()
        .filter_map(|(&pc, node)| {
            live_out
                .get(&pc)
                .map(|&out| (pc, node.effects.live_in(out)))
        })
        .collect()
}

pub fn solve(yields: &PcSet, cfg: &Cfg) -> Liveness {
    solve_with_observers(yields, cfg, cfg.interrupt_observes)
}

/// `solve` with the flags observed at yield points replaced by `interrupt_observes`.
pub fn solve_with_observers(yields: &PcSet, cfg: &Cfg, interrupt_observes: Ccr) -> Liveness {
    let nodes: Vec<&Node> = cfg.nodes.values().rev().collect();
    let size = nodes.len();
    let states: BTreeMap<Pc, usize> = nodes
        .iter()
        .enumerate()
        .map(|(i, node)| (node.pc, i))
        .collect();
    let mut live_in: Vec<Ccr> = nodes.iter().map(|node| node.effects.reads).collect();
    let mut live_out = vec![Ccr::NONE; size];
    let mut predecessors: Vec<Vec<usize>> = vec![Vec::new(); size];
    let mut queued = vec![true; size];
    let mut work: VecDeque<usize> = (0..size).collect();
    let successors: Vec<Vec<usize>> = nodes
        .iter()
        .enumerate()
        .map(|(i, node)| {
            node.succ
                .iter()
                .map(|pc| {
                    let target = states[pc];
                    predecessors[target].push(i);
                    target
                })
                .collect()
        })
        .collect();
    while let Some(i) = work.pop_front() {
        queued[i] = false;
        let node = nodes[i];
        let out = successors[i]
            .iter()
            .fold(base(yields, interrupt_observes, node), |acc, &target| {
                acc.union(live_in[target])
            });
        live_out[i] = out;
        let incoming = node.effects.live_in(out);
        if incoming != live_in[i] {
            live_in[i] = incoming;
            for &pred in &predecessors[i] {
                if !queued[pred] {
                    queued[pred] = true;
                    work.push_back(pred);
                }
            }
        }
    }
    let mut incoming = PcMap::new();
    let mut outgoing = PcMap::new();
    for (i, node) in nodes.iter().enumerate() {
        incoming.insert(node.pc, live_in[i]);
        outgoing.insert(node.pc, live_out[i]);
    }
    Liveness {
        live_in: incoming,
        live_out: outgoing,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Violation {
    Missing(Pc),
    Unexpected(Pc),
    InvalidLiveIn(Pc),
    Boundary(Pc),
    Edge(Pc, Pc),
}

pub fn check(
    yields: &PcSet,
    cfg: &Cfg,
    cert: &Liveness,
) -> std::result::Result<(), Vec<Violation>> {
    let mut violations = Vec::new();
    for (&pc, node) in &cfg.nodes {
        let (Some(&incoming), Some(&out)) = (cert.live_in.get(&pc), cert.live_out.get(&pc)) else {
            violations.push(Violation::Missing(pc));
            continue;
        };
        if incoming != node.effects.live_in(out) {
            violations.push(Violation::InvalidLiveIn(pc));
        }
        if !base(yields, cfg.interrupt_observes, node).subset(out) {
            violations.push(Violation::Boundary(pc));
        }
        for &target in &node.succ {
            let satisfied = match (cfg.nodes.get(&target), cert.live_out.get(&target)) {
                (Some(successor), Some(&live_out)) => {
                    successor.effects.live_in(live_out).subset(out)
                }
                _ => false,
            };
            if !satisfied {
                violations.push(Violation::Edge(pc, target));
            }
        }
    }
    for map in [&cert.live_in, &cert.live_out] {
        for &pc in map.keys() {
            if !cfg.nodes.contains_key(&pc) {
                violations.push(Violation::Unexpected(pc));
            }
        }
    }
    if violations.is_empty() {
        Ok(())
    } else {
        Err(violations)
    }
}

impl Liveness {
    pub fn live_out(&self, pc: Pc, flags: FlagMode) -> Ccr {
        match flags {
            FlagMode::Eager => Ccr::ALL,
            FlagMode::Lazy => self.live_out.get(&pc).copied().unwrap_or(Ccr::ALL),
        }
    }
}
