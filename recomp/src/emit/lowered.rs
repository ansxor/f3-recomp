//! The lowered program: one native or fallback body per instruction, with the
//! flag-elision invariants checked across all of them.

use super::lower::{self, Entry};
use super::memory_path::MemoryPath;
use crate::analyse::liveness::FlagMode;
use crate::analyse::sem::{Sem, Stmt};
use crate::base::ccr::Ccr;
use crate::base::pc::{Pc, PcMap};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Input<'a> {
    pub sem: &'a Sem,
    pub live_out: Ccr,
    pub memory: MemoryPath,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    Native(Entry),
    Fallback,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Lowered {
    bodies: PcMap<Body>,
    live_out: PcMap<Ccr>,
    producer_writes: PcMap<Ccr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    LiveFlagsElided { pc: Pc, flags: Ccr },
    UnwrittenFlagsElided { pc: Pc, flags: Ccr },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Counts {
    pub flags: lower::Counts,
    pub fallbacks: usize,
}

fn producer_writes(acc: Ccr, stmt: &Stmt) -> Ccr {
    match stmt {
        Stmt::Flags(producer) => acc.union(crate::analyse::flags::writes(producer)),
        Stmt::If(_, yes, no) => no
            .iter()
            .fold(yes.iter().fold(acc, producer_writes), producer_writes),
        Stmt::Repeat(body) => body.iter().fold(acc, producer_writes),
        _ => acc,
    }
}

impl Lowered {
    pub fn make<'a>(flags: FlagMode, inputs: impl IntoIterator<Item = (Pc, Input<'a>)>) -> Lowered {
        let mut lowered = Lowered {
            bodies: PcMap::new(),
            live_out: PcMap::new(),
            producer_writes: PcMap::new(),
        };
        for (
            pc,
            Input {
                sem,
                live_out,
                memory,
            },
        ) in inputs
        {
            let body = match lower::entry(flags, sem, live_out, memory) {
                Ok(entry) => Body::Native(entry),
                Err(_) => Body::Fallback,
            };
            let writes = match sem {
                Sem::Body(stmts) => stmts.iter().fold(Ccr::NONE, producer_writes),
                Sem::Unsupported(_) => Ccr::NONE,
            };
            lowered.bodies.insert(pc, body);
            lowered.live_out.insert(pc, live_out);
            lowered.producer_writes.insert(pc, writes);
        }
        lowered
    }

    pub fn bodies(&self) -> &PcMap<Body> {
        &self.bodies
    }

    pub fn check(&self) -> Result<(), Error> {
        for (pc, body) in &self.bodies {
            if let Body::Native(Entry { elided, .. }) = body {
                let flags = elided.inter(self.live_out[pc]);
                let unwritten = elided.diff(self.producer_writes[pc]);
                if flags != Ccr::NONE {
                    return Err(Error::LiveFlagsElided { pc: *pc, flags });
                }
                if unwritten != Ccr::NONE {
                    return Err(Error::UnwrittenFlagsElided {
                        pc: *pc,
                        flags: unwritten,
                    });
                }
            }
        }
        Ok(())
    }

    pub fn counts(&self) -> Counts {
        self.bodies.values().fold(
            Counts {
                flags: lower::Counts::NONE,
                fallbacks: 0,
            },
            |total, body| match body {
                Body::Native(entry) => Counts {
                    flags: total.flags + entry.counts,
                    ..total
                },
                Body::Fallback => Counts {
                    fallbacks: total.fallbacks + 1,
                    ..total
                },
            },
        )
    }
}
