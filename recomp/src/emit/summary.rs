//! The human-readable account printed after `emit`.

use crate::analyse::idle_loop::Shape;
use crate::analyse::liveness::FlagMode;
use crate::base::ccr::Ccr;
use crate::discover::selection::{Disposition, Tier};
use crate::emit::analysis::Analysis;
use crate::emit::layout::Layout;
use crate::emit::lower::Counts;

pub fn of_layout(layout: &Layout, analysis: &Analysis) -> Vec<String> {
    let counts = layout.lowered.counts();
    let full = analysis.producer_counts(FlagMode::Eager, &analysis.liveness);
    let empty = analysis.observer_counts(Ccr::NONE);
    let observed = analysis.observer_counts(Ccr::ALL);
    let elided = |counts: Counts| full.lazy_producers as i64 - counts.lazy_producers as i64;
    let x_elided = |counts: Counts| full.eager_x_writes as i64 - counts.eager_x_writes as i64;
    let (mut rom, mut exceptional, mut ram, mut hot, mut cold) = (0, 0, 0, 0, 0);
    for (entry, tier) in layout.selection.entries.values() {
        match tier {
            Tier::Hot => hot += 1,
            Tier::Cold => cold += 1,
        }
        match entry {
            Disposition::Native(_) => rom += 1,
            Disposition::ExceptionEntry(_) => exceptional += 1,
            Disposition::Ram(_) | Disposition::RamException(_) => ram += 1,
        }
    }
    let (mut spin, mut poll, mut affine) = (0, 0, 0);
    for idle in layout.idle.values() {
        match idle.shape {
            Shape::Spin => spin += 1,
            Shape::PollBcc { .. } => poll += 1,
            Shape::Affine { .. } => affine += 1,
        }
    }
    let (mut direct, mut sites, mut cases) = (0, 0, 0);
    for transfer in layout.transfers.values() {
        direct += transfer.direct.len();
        sites += usize::from(!transfer.indirect.is_empty());
        cases += transfer.indirect.len();
    }
    vec![
        format!(
            "{} entries: {rom} ROM instructions, {exceptional} ROM exceptions, {ram} RAM, {} fallback",
            layout.selection.config().game.id,
            counts.fallbacks
        ),
        format!(
            "Tiers: {hot} hot, {cold} cold; {} functions in {} shards",
            layout.functions().len(),
            layout.shards.len()
        ),
        format!("Interrupt contract: {}", analysis.irq),
        format!("Interrupt yield points: {}", analysis.yields.len()),
        format!(
            "Flag producers elided: {} emitted, {} empty vs {} XNZVC at yields",
            elided(counts.flags),
            elided(empty),
            elided(observed)
        ),
        format!(
            "Standalone X writes elided: {} emitted, {} empty vs {} XNZVC at yields",
            x_elided(counts.flags),
            x_elided(empty),
            x_elided(observed)
        ),
        format!("Idle loops: {spin} spin, {poll} poll, {affine} affine"),
        format!("Chains: {direct} direct, {sites} indirect sites, {cases} indirect cases"),
        format!(
            "Sprite writers: {} resolved, {} unresolved, {} resets",
            analysis.groups.writers.len(),
            analysis.groups.unresolved.len(),
            analysis.groups.resets.len()
        ),
        "Certificates checked: Selection, CFG, Liveness, Idle_loop, Lowered, Layout".to_string(),
    ]
}

pub fn print(lines: &[String]) {
    for line in lines {
        println!("{line}");
    }
}
