use std::process::Command;

use crate::support::process;
use f3recomp::analyse::effects::Effects;
use f3recomp::analyse::helper::Helper;
use f3recomp::analyse::liveness::FlagMode;
use f3recomp::analyse::runtime_call::RuntimeCall;
use f3recomp::analyse::sem::{Expr, Producer, Sem, Stmt, Width};
use f3recomp::base::ccr::{Ccr, Flag};
use f3recomp::emit::c::{self, BinOp, Func, Typ};
use f3recomp::emit::lower;
use f3recomp::emit::memory_path::MemoryPath;
use f3recomp::m68k::insn::Cond;

fn check_c(expected: &str, expr: c::Expr) {
    assert_eq!(c::print_expr(&expr), expected, "C expression");
}

#[test]
fn expressions() {
    use c::Expr as E;
    check_c(
        "cpu->d[0x2u]",
        E::element(E::field(E::name("cpu"), "d"), E::UInt(2)),
    );
    check_c(
        "f(0xffffffffu, (uint32_t)x)",
        E::call("f", vec![E::UInt(-1), E::cast(Typ::U32, E::name("x"))]),
    );
    check_c(
        "!(a ? b : c)",
        !E::select(E::name("a"), E::name("b"), E::name("c")),
    );
}

#[test]
fn precedence() {
    use c::Expr as E;
    let a = || E::name("a");
    let b = || E::name("b");
    let c = || E::name("c");
    check_c(
        "a - (b - c)",
        E::bin(BinOp::Sub, a(), E::bin(BinOp::Sub, b(), c())),
    );
    check_c(
        "(a & b) == c",
        E::bin(BinOp::Eq, E::bin(BinOp::And, a(), b()), c()),
    );
    check_c(
        "a & (b == c)",
        E::bin(BinOp::And, a(), E::bin(BinOp::Eq, b(), c())),
    );
    check_c(
        "(a & b) | c",
        E::bin(BinOp::Or, E::bin(BinOp::And, a(), b()), c()),
    );
    check_c(
        "(uint32_t)(a + b)",
        E::cast(Typ::U32, E::bin(BinOp::Add, a(), b())),
    );
    check_c(
        "(a ? b : c) ? a : b ? c : a",
        E::select(E::select(a(), b(), c()), a(), E::select(b(), c(), a())),
    );
}

#[test]
fn statements_and_deterministic_output() {
    use c::Expr as E;
    use c::Stmt as S;
    let body = vec![
        S::Decl(Typ::U32, "n".to_string(), E::UInt(1)),
        S::Goto("test".to_string()),
        S::Label("test".to_string()),
        S::If(
            E::name("n"),
            vec![S::Assign(E::name("n"), E::UInt(2))],
            vec![S::Return],
        ),
        S::Switch(
            E::name("n"),
            vec![(2, vec![S::Chain("next".to_string())])],
            vec![S::DispatchPc, S::Return],
        ),
    ];
    let func = Func {
        name: "entry".to_string(),
        body,
    };
    let expected = "void entry(f3_cpu *cpu) {
    uint32_t n = 0x1u;
    goto test;
    test:;
    if (n) {
        n = 0x2u;
    } else {
        return;
    }
    switch (n) {
    case 0x2u:
        {
            F3_CHAIN(next, cpu);
        }
    default:
        {
            F3_DISPATCH_PC(cpu);
            return;
        }
    }
}
";
    assert_eq!(c::print_func(&func), expected, "function");
    assert_eq!(c::print_func(&func), c::print_func(&func), "determinism");
}

#[test]
fn reads_writes_terminal_edges_and_boundaries() {
    let check = |body: Vec<Stmt>, reads: Ccr, writes: Ccr, boundary: bool| {
        let actual = Effects::of_sem(&Sem::Body(body));
        assert_eq!(actual.reads, reads, "reads");
        assert_eq!(actual.writes, writes, "must-write");
        assert_eq!(actual.boundary, boundary, "boundary");
    };
    let z = Ccr::singleton(Flag::Z);
    let x = Ccr::singleton(Flag::X);
    let logic = || {
        Stmt::Flags(Producer::Logic {
            result: Expr::Const(1),
            width: Width::Byte,
        })
    };
    let exit = || Stmt::Goto(Expr::Const(0));
    check(
        vec![logic(), Stmt::Let(0, Expr::Flag(Flag::Z)), exit()],
        Ccr::NONE,
        Ccr::NZVC,
        false,
    );
    check(
        vec![
            Stmt::If(Expr::Cond(Cond::Eq), vec![logic(), exit()], vec![]),
            Stmt::SetCcr(Expr::Const(0)),
            exit(),
        ],
        z,
        Ccr::NZVC,
        false,
    );
    check(
        vec![
            Stmt::If(
                Expr::Flag(Flag::X),
                vec![Stmt::Raise {
                    vector: 7,
                    return_pc: 2,
                }],
                vec![],
            ),
            Stmt::SetCcr(Expr::Const(0)),
            exit(),
        ],
        Ccr::ALL,
        Ccr::NONE,
        true,
    );
    check(
        vec![
            Stmt::Helper(Helper::Btst {
                value: Expr::Flag(Flag::X),
                bit: Expr::Const(0),
                bytes: Expr::Const(4),
            }),
            exit(),
        ],
        x,
        z,
        false,
    );
    check(
        vec![
            Stmt::Runtime(RuntimeCall::SetSr(Expr::Const(0))),
            Stmt::Stop(2),
        ],
        Ccr::ALL,
        Ccr::ALL,
        true,
    );
    check(
        vec![Stmt::Let(0, Expr::Flag(Flag::X)), Stmt::Goto(Expr::Temp(0))],
        x,
        Ccr::NONE,
        true,
    );
    let nested = Sem::Body(vec![
        logic(),
        Stmt::If(Expr::Supervisor, vec![exit()], vec![exit()]),
    ]);
    let entry = lower::entry(FlagMode::Lazy, &nested, z, MemoryPath::Inline).unwrap();
    assert_eq!(entry.elided, Ccr::NONE, "terminal successors keep Z live");
}

fn cli(args: &[&str]) -> (std::process::ExitStatus, String) {
    let mut arguments = vec![
        "lower".to_string(),
        "--pc".to_string(),
        "0x1000".to_string(),
    ];
    arguments.extend(args.iter().map(|arg| (*arg).to_string()));
    process::output(env!("CARGO_BIN_EXE_f3recomp"), &arguments)
}

fn lower_hex(hex: &str, args: &[&str]) -> String {
    let mut arguments = vec!["--hex", hex];
    arguments.extend(args);
    match cli(&arguments) {
        (status, output) if status.success() => output,
        _ => panic!("lower failed for {hex}"),
    }
}

#[test]
fn compile_emitted_c_against_the_runtime_abi() {
    let encodings = [
        ("move", "2200"),
        ("moveq", "70ff"),
        ("move_low_first", "2300"),
        ("movea", "3040"),
        ("load_postinc", "101f"),
        ("add", "d280"),
        ("sub", "9280"),
        ("cmp", "b280"),
        ("addx", "d380"),
        ("addx_memory", "d388"),
        ("and", "c280"),
        ("or", "8280"),
        ("eor", "b181"),
        ("bra", "6002"),
        ("bcc", "6602"),
        ("dbcc", "56c8fffe"),
        ("jsr", "4e97"),
        ("rts", "4e75"),
        ("trap", "4e42"),
        ("trapv", "4e76"),
        ("trapcc", "57fc"),
        ("illegal", "4afc"),
        ("btst", "08000007"),
        ("read_ccr", "42c0"),
        ("read_sr", "40c0"),
        ("set_ccr", "44fc001f"),
        ("set_sr", "46fc2000"),
        ("read_usp", "4e68"),
        ("set_usp", "4e60"),
        ("reset", "4e70"),
        ("stop", "4e722000"),
        ("nop", "4e71"),
    ];
    let mut source = String::from("#include <f3rt/cpu_abi.h>\n#include \"cpu_ops.h\"\n");
    for (name, hex) in encodings {
        source.push_str(&format!(
            "void test_{name}(f3_cpu *cpu) {{\n{}}}\n",
            lower_hex(hex, &[])
        ));
    }
    for live in ["NZVC", "X", "none"] {
        source.push_str(&format!(
            "void test_add_{live}(f3_cpu *cpu) {{\n{}}}\n",
            lower_hex("d280", &["--live-out", live])
        ));
    }
    let dir = tempfile::tempdir().expect("temporary directory");
    let file = dir.path().join("lower.c");
    std::fs::write(&file, source).expect("write lowered source");
    let root = process::repo_root();
    let status = Command::new(process::cc())
        .args([
            "-std=gnu11",
            "-Wall",
            "-Wextra",
            "-Werror",
            "-fsyntax-only",
            "-I",
        ])
        .arg(root.join("include"))
        .arg("-I")
        .arg(process::recomp_dir())
        .arg(&file)
        .status()
        .expect("run the C compiler");
    assert!(status.success(), "generated C failed syntax checking");
}

#[test]
fn listing_live_out_and_diagnostics() {
    let output = lower_hex("70ff 4e71", &["--count", "2", "--live-out", "none"]);
    assert!(output.contains("/* 0x1002 */"), "second PC");
    assert!(!output.contains("cc_op"), "dead producer omitted");
    assert!(
        lower_hex("d280", &["--live-out", "X"]).contains("cpu->cc_op = F3_CC_OP_NONE;"),
        "X only clears pending flags"
    );
    let (status, output) = cli(&["--hex", "06d00000"]);
    assert!(
        status.code() == Some(1) && output.is_empty(),
        "CALLM remains unsupported"
    );
    let (status, output) = cli(&["--hex", "4e72"]);
    assert!(
        status.code() == Some(1) && output.is_empty(),
        "truncated instruction rejected"
    );
}
