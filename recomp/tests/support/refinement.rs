//! Eager-versus-lazy refinement: lower the same instructions with every flag live and with the
//! given liveness, compile both against a recording test bus in C, and compare machine states
//! over seeded samples at every instruction entry.

use std::collections::BTreeMap;
use std::fmt::Write as _;

use f3recomp::analyse::effects::{self, Effects};
use f3recomp::analyse::liveness::FlagMode;
use f3recomp::analyse::sem::{Expr, Sem, Stmt};
use f3recomp::analyse::semantics;
use f3recomp::base::ccr::Ccr;
use f3recomp::base::image::Image;
use f3recomp::emit::c::{self, Func};
use f3recomp::emit::lower;
use f3recomp::emit::memory_path::MemoryPath;
use f3recomp::m68k::decode::{self, Decoded};

use super::asm::{self, Statement};
use super::process;

const FIXTURE: &str = include_str!("runner.c");

pub struct Entry {
    pub pc: u32,
    pub sem: Sem,
}

/// Live-out flags for each entry PC.
pub type Liveness = BTreeMap<u32, Ccr>;

pub enum Outcome {
    Passed(usize),
    Mismatch(String),
}

fn successors(stmt: &Stmt) -> Vec<Option<u32>> {
    match stmt {
        Stmt::Goto(Expr::Const(pc)) => vec![Some(*pc as u32)],
        Stmt::Goto(_) | Stmt::Raise { .. } | Stmt::Stop(_) => vec![None],
        Stmt::If(_, yes, no) => yes.iter().chain(no).flat_map(successors).collect(),
        _ => vec![],
    }
}

/// Backward liveness for forward edges. All flags are observable on exit.
pub fn local_liveness(entries: &[Entry]) -> Liveness {
    let mut inputs: BTreeMap<u32, Ccr> = BTreeMap::new();
    let mut outputs: Liveness = BTreeMap::new();
    for Entry { pc, sem } in entries.iter().rev() {
        let successor_live = |edge: Option<u32>| match edge {
            None => Ccr::ALL,
            Some(target) => {
                assert!(
                    !(target <= *pc && entries.iter().any(|entry| entry.pc == target)),
                    "local liveness requires forward branches"
                );
                inputs.get(&target).copied().unwrap_or(Ccr::ALL)
            }
        };
        let stmts = match sem {
            Sem::Body(stmts) => stmts,
            Sem::Unsupported(reason) => panic!("{reason}"),
        };
        let outgoing: Vec<Option<u32>> = stmts.iter().flat_map(successors).collect();
        let live_out = if outgoing.is_empty() {
            Ccr::ALL
        } else {
            outgoing
                .into_iter()
                .fold(Ccr::NONE, |live, edge| live.union(successor_live(edge)))
        };
        let exit = Effects {
            reads: live_out,
            writes: Ccr::NONE,
            boundary: false,
        };
        let live_in = stmts
            .iter()
            .rfold(exit, |next, stmt| effects::before(exit, stmt, next))
            .reads;
        inputs.insert(*pc, live_in);
        outputs.insert(*pc, live_out);
    }
    outputs
}

fn decode_entries(image: &Image) -> Vec<Entry> {
    let limit = image.base + image.len() as u32;
    let mut entries = Vec::new();
    let mut pc = image.base;
    while pc != limit {
        let decoded = decode::at(image, pc);
        let length = match &decoded {
            Decoded::Insn(insn) => insn.length,
            Decoded::Illegal(illegal) => illegal.length,
        };
        assert!(
            length > 0 && pc + length <= limit,
            "incomplete refinement snippet"
        );
        entries.push(Entry {
            pc,
            sem: semantics::of_decoded(pc, &decoded),
        });
        pc += length;
    }
    entries
}

fn emit(out: &mut String, name: &str, live: &dyn Fn(u32) -> Ccr, entries: &[Entry]) {
    for (index, Entry { pc, sem }) in entries.iter().enumerate() {
        let entry = lower::entry(FlagMode::Lazy, sem, live(*pc), MemoryPath::Inline)
            .unwrap_or_else(|reason| panic!("cannot lower {pc:#x}: {reason}"));
        out.push_str(&c::print_func(&Func {
            name: format!("{name}_{index}"),
            body: entry.stmts,
        }));
    }
    writeln!(out, "static void {name}(f3_cpu *cpu) {{").unwrap();
    out.push_str("    for (;;) {\n        uint32_t pc = cpu->pc;\n        switch (pc) {\n");
    for (index, Entry { pc, .. }) in entries.iter().enumerate() {
        writeln!(out, "        case {pc:#x}u: {name}_{index}(cpu); break;").unwrap();
    }
    out.push_str(
        "        default: return;\n        }\n        if (cpu->pc <= pc || cpu->stopped || ((Test_bus *)cpu->runtime)->raised) return;\n    }\n}\n",
    );
}

/// Compare every instruction entry over `samples` states. `liveness` replaces the local
/// analysis, including for mutation tests.
pub fn run_with(
    liveness: &dyn Fn(&[Entry]) -> Liveness,
    seed: u32,
    samples: usize,
    base: u32,
    program: &[Statement],
) -> Outcome {
    let entries = decode_entries(&asm::assemble(base, program));
    assert!(
        !entries.is_empty() && samples >= 1,
        "refinement needs instructions and samples"
    );
    let live = liveness(&entries);
    let live_of = |pc: u32| live[&pc];
    let mut source = String::from(FIXTURE);
    emit(&mut source, "eager", &|_| Ccr::ALL, &entries);
    emit(&mut source, "lazy", &live_of, &entries);
    write!(
        source,
        "int main(void) {{\n    uint32_t rng = {seed:#x}u;\n"
    )
    .unwrap();
    source.push_str("    const uint32_t entries[] = {");
    for Entry { pc, .. } in &entries {
        write!(source, " {pc:#x}u,").unwrap();
    }
    write!(
        source,
        " }};\n    return compare(eager, lazy, &rng, entries, {}, {samples});\n}}\n",
        entries.len()
    )
    .unwrap();

    let dir = tempfile::tempdir().expect("temporary directory");
    let file = dir.path().join("refinement.c");
    let binary = dir.path().join("refinement.exe");
    std::fs::write(&file, source).expect("write refinement source");
    let root = process::repo_root();
    let compiled = std::process::Command::new(process::cc())
        .args(["-std=gnu11", "-Wall", "-Wextra", "-Werror", "-O1", "-I"])
        .arg(root.join("include"))
        .arg("-I")
        .arg(process::recomp_dir())
        .arg(&file)
        .arg("-o")
        .arg(&binary)
        .status()
        .expect("run the C compiler");
    assert!(compiled.success(), "refinement runner failed to compile");
    let (status, output) = process::output(binary.to_str().expect("UTF-8 path"), &[]);
    match status.code() {
        Some(0) => Outcome::Passed(entries.len() * samples),
        Some(1) if !output.is_empty() => Outcome::Mismatch(output.trim().to_string()),
        _ => panic!("refinement runner failed to execute"),
    }
}

pub fn run(seed: u32, samples: usize, base: u32, program: &[Statement]) -> Outcome {
    run_with(&local_liveness, seed, samples, base, program)
}
