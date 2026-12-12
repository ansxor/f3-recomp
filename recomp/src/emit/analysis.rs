//! The whole-program analysis behind emission: semantics, CFG, interrupt
//! contract, liveness and idle loops, each checked by its certificate.

use std::path::Path;

use crate::analyse::cfg::{self, Cfg};
use crate::analyse::idle_loop::{self, IdleLoop};
use crate::analyse::irq_contract;
use crate::analyse::liveness::{self, FlagMode, Liveness};
use crate::analyse::pins;
use crate::analyse::sem::Sem;
use crate::analyse::sprite::groups::Groups;
use crate::analyse::sprite::trace::{self, Seed};
use crate::base::ccr::Ccr;
use crate::base::error::{Error, Result, hex_alt};
use crate::base::pc::{Pc, PcMap, PcSet};
use crate::discover::selection::{self, Disposition, Selection};
use crate::emit::blocks_c;
use crate::emit::decisions;
use crate::emit::layout::Layout;
use crate::emit::lower::{self, Counts};
use crate::emit::lowered::{self, Input, Lowered};
use crate::emit::memory_path;
use crate::emit::program_c;

pub struct Analysis<'a> {
    pub selection: &'a Selection<'a>,
    pub groups: Groups,
    pub semantics: PcMap<Sem>,
    pub cfg: Cfg,
    pub yields: PcSet,
    pub liveness: Liveness,
    pub idle: PcMap<IdleLoop>,
    pub irq: String,
}

fn at(pc: Pc) -> String {
    hex_alt(i64::from(pc))
}

fn require<V>(
    certificate: &str,
    describe: impl Fn(&V) -> String,
    result: std::result::Result<(), Vec<V>>,
) -> Result<()> {
    result.map_err(|violations| {
        Error::at(
            certificate,
            violations
                .iter()
                .map(describe)
                .collect::<Vec<_>>()
                .join("\n"),
        )
    })
}

fn cfg_violation(violation: &cfg::Violation) -> String {
    match violation {
        cfg::Violation::InterruptObservers => {
            "interrupt observer set differs from config".to_string()
        }
        cfg::Violation::InvalidNode(pc) => format!("invalid node at {}", at(*pc)),
        cfg::Violation::MissingRamNode(pc) => format!("missing RAM node at {}", at(*pc)),
        cfg::Violation::MissingHook(pc) => format!("missing hook at {}", at(*pc)),
    }
}

fn liveness_violation(violation: &liveness::Violation) -> String {
    match violation {
        liveness::Violation::Missing(pc) => format!("missing entry at {}", at(*pc)),
        liveness::Violation::Unexpected(pc) => format!("unexpected entry at {}", at(*pc)),
        liveness::Violation::InvalidLiveIn(pc) => format!("invalid live-in at {}", at(*pc)),
        liveness::Violation::Boundary(pc) => format!("missing boundary flags at {}", at(*pc)),
        liveness::Violation::Edge(pc, target) => {
            format!("missing edge flags on {} -> {}", at(*pc), at(*target))
        }
    }
}

impl<'a> Analysis<'a> {
    pub fn run(
        selection: &'a Selection<'a>,
        parity: Option<&Path>,
        allow_unproven: bool,
        writers: &[Seed],
    ) -> Result<Analysis<'a>> {
        let program = selection.program;
        let config = selection.config();
        require(
            "selection",
            selection::describe_violation,
            selection.check(),
        )?;
        let semantics = cfg::semantics(selection);
        let groups = trace::run(program, config, writers)?;
        let pin_table = pins::collect(selection, &semantics, &groups);
        let cfg = cfg::build(selection, &semantics, &pin_table)?;
        require("CFG", cfg_violation, cfg::check(program, &cfg))?;
        let irq = irq_contract::require(
            &config.cpu,
            allow_unproven,
            &irq_contract::handlers(&program.game.rom),
            &irq_contract::observed(program, &cfg),
        )?;
        // Every selected entry can return: native transfers have a guarded return,
        // and exceptional and fallback entries return directly. This bound can be
        // computed before liveness and is checked against the generated bodies.
        let yields: PcSet = selection.entries.keys().copied().collect();
        let discovered_idle = idle_loop::find(program, &|pc| cfg.native(pc));
        let (liveness, idle) = match parity {
            None => (liveness::solve(&yields, &cfg), discovered_idle),
            Some(path) => {
                let (live_out, imported_idle) = decisions::read(path)?;
                let mut idle = PcMap::new();
                for (pc, shape) in imported_idle {
                    match discovered_idle.get(&pc) {
                        Some(found) if idle_loop::to_tsv(&found.shape) == shape => {
                            idle.insert(pc, found.clone());
                        }
                        Some(found) => {
                            return Err(Error::at(
                                "idle loops",
                                format!(
                                    "at {}: imported {}, expected {}",
                                    at(pc),
                                    shape,
                                    idle_loop::to_tsv(&found.shape)
                                ),
                            ));
                        }
                        None => {
                            return Err(Error::at(
                                "idle loops",
                                format!("no verified {} loop at {}", shape, at(pc)),
                            ));
                        }
                    }
                }
                let live_in = liveness::project_live_in(&cfg, &live_out);
                (Liveness { live_in, live_out }, idle)
            }
        };
        require(
            "liveness",
            liveness_violation,
            liveness::check(&yields, &cfg, &liveness),
        )?;
        require(
            "idle loops",
            idle_loop::describe_violation,
            idle_loop::check_all(program, &cfg, &idle),
        )?;
        Ok(Analysis {
            selection,
            groups,
            semantics,
            cfg,
            yields,
            liveness,
            idle,
            irq,
        })
    }

    pub fn lower(&self, flags: FlagMode) -> Result<Lowered> {
        let inputs = self.semantics.iter().map(|(&pc, sem)| {
            let input = Input {
                sem,
                live_out: self.liveness.live_out(pc, flags),
                memory: memory_path::at(&self.groups, pc),
            };
            (pc, input)
        });
        let lowered = Lowered::make(flags, inputs);
        match lowered.check() {
            Ok(()) => Ok(lowered),
            Err(lowered::Error::LiveFlagsElided { pc, flags }) => Err(Error::at(
                "lowering",
                format!("live flags {flags} elided at {}", at(pc)),
            )),
            Err(lowered::Error::UnwrittenFlagsElided { pc, flags }) => Err(Error::at(
                "lowering",
                format!("elision of unwritten flags {flags} at {}", at(pc)),
            )),
        }
    }

    fn check_yield_coverage(&self, pc: Pc) -> Result<()> {
        if self.yields.contains(&pc) {
            Ok(())
        } else {
            Err(Error::at(
                "layout",
                format!(
                    "return at {} is missing from interrupt yield points",
                    at(pc)
                ),
            ))
        }
    }

    pub fn sources(&self, layout: &Layout) -> Result<program_c::Files> {
        layout
            .check_layout()
            .map_err(|message| Error::at("layout", message))?;
        for (&pc, (entry, _)) in &layout.selection.entries {
            if matches!(entry, Disposition::ExceptionEntry(_)) {
                self.check_yield_coverage(pc)?;
            }
        }
        let blocks = blocks_c::files(&|pc| self.check_yield_coverage(pc), layout)?;
        Ok(program_c::files(layout, blocks))
    }

    pub fn producer_counts(&self, flags: FlagMode, liveness: &Liveness) -> Counts {
        self.semantics
            .iter()
            .fold(Counts::NONE, |counts, (&pc, sem)| {
                let live_out = liveness.live_out(pc, flags);
                match lower::entry(flags, sem, live_out, memory_path::at(&self.groups, pc)) {
                    Ok(entry) => counts + entry.counts,
                    Err(_) => counts,
                }
            })
    }

    pub fn observer_counts(&self, interrupt_observes: Ccr) -> Counts {
        let liveness = liveness::solve_with_observers(&self.yields, &self.cfg, interrupt_observes);
        self.producer_counts(FlagMode::Lazy, &liveness)
    }
}
