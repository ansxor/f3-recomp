use f3recomp::analyse::liveness::FlagMode;
use f3recomp::analyse::sem::{Arithmetic, Expr, Producer, Sem, Stmt, Width};
use f3recomp::analyse::semantics;
use f3recomp::analyse::sprite::groups::{Classification, ClassificationKind, Groups};
use f3recomp::base::ccr::{Ccr, Flag};
use f3recomp::base::image::Image;
use f3recomp::emit::c;
use f3recomp::emit::lower;
use f3recomp::emit::lowered::{Body, Error, Input, Lowered};
use f3recomp::emit::memory_path::{self, MemoryPath};
use f3recomp::m68k::decode;

fn lower(sem: &Sem, memory: MemoryPath) -> Vec<c::Stmt> {
    lower::entry(FlagMode::Lazy, sem, Ccr::ALL, memory)
        .unwrap()
        .stmts
}

#[test]
fn memory_paths() {
    let addr = || Expr::Const(0x400000);
    let sem = Sem::Body(vec![
        Stmt::Load(0, Width::Byte, addr()),
        Stmt::Load(1, Width::Word, addr()),
        Stmt::Load(2, Width::Long, addr()),
        Stmt::Store(Width::Byte, addr(), Expr::Temp(0)),
        Stmt::Store(Width::Word, addr(), Expr::Temp(1)),
        Stmt::Store(Width::Long, addr(), Expr::Temp(2)),
        Stmt::StoreLongLowFirst(addr(), Expr::Temp(2)),
    ]);
    let reset = Classification {
        pc: 0x1000,
        base: 0,
        offset: 0,
        kind: ClassificationKind::Reset,
        instruction: String::new(),
        evidence: String::new(),
    };
    let groups = Groups::make("", 0, 0, 0, vec![], vec![], vec![reset]);
    let calls = |pc| -> Vec<String> {
        lower(&sem, memory_path::at(&groups, pc))
            .into_iter()
            .map(|stmt| match stmt {
                c::Stmt::Decl(_, _, c::Expr::Call(name, _))
                | c::Stmt::Expr(c::Expr::Call(name, _)) => name,
                other => panic!("expected a memory access, found {other:?}"),
            })
            .collect()
    };
    let reads = ["f3_ld8", "f3_ld16", "f3_ld32"];
    let expected = |writes: [&str; 5]| -> Vec<String> {
        reads
            .iter()
            .chain(&writes)
            .map(|name| (*name).to_string())
            .collect()
    };
    assert_eq!(
        calls(0x1002),
        expected(["f3_st8", "f3_st16", "f3_st32", "f3_st16", "f3_st16"]),
        "inline"
    );
    assert_eq!(
        calls(0x1000),
        expected([
            "f3_write8",
            "f3_write16",
            "f3_write32",
            "f3_write16",
            "f3_write16"
        ]),
        "sprite reset"
    );
}

fn input(sem: &Sem, live_out: Ccr) -> Input<'_> {
    Input {
        sem,
        live_out,
        memory: MemoryPath::Inline,
    }
}

fn logic() -> Stmt {
    Stmt::Flags(Producer::Logic {
        result: Expr::Const(1),
        width: Width::Byte,
    })
}

#[test]
fn live_elision_diagnostic() {
    let pc = 0x1234;
    let live_out = Ccr::singleton(Flag::Z);
    // The later CCR write leaves the producer dead locally, but the checker rejects any
    // recorded elision that intersects the supplied live-out.
    let sem = Sem::Body(vec![logic(), Stmt::SetCcr(Expr::Const(0))]);
    let lowered = Lowered::make(FlagMode::Lazy, [(pc, input(&sem, live_out))]);
    match lowered.check() {
        Err(Error::LiveFlagsElided {
            pc: actual_pc,
            flags,
        }) => {
            assert_eq!(actual_pc, pc, "PC");
            assert_eq!(flags.to_string(), "Z", "overlap");
        }
        _ => panic!("expected a live flag elision"),
    }
}

#[test]
fn summary_counts() {
    let producer = Producer::Add(Arithmetic {
        src: Expr::Const(1),
        dst: Expr::Const(2),
        result: Expr::Const(3),
        width: Width::Byte,
    });
    let native = Sem::Body(vec![Stmt::If(
        Expr::Supervisor,
        vec![Stmt::Flags(producer)],
        vec![],
    )]);
    let unsupported = Sem::Unsupported("test".to_string());
    let lowered = Lowered::make(
        FlagMode::Lazy,
        [
            (0, input(&native, Ccr::ALL)),
            (2, input(&unsupported, Ccr::ALL)),
        ],
    );
    let counts = lowered.counts();
    assert!(lowered.check().is_ok(), "valid elisions");
    assert_eq!(counts.flags.lazy_producers, 1, "lazy producers");
    assert_eq!(counts.flags.eager_x_writes, 1, "eager X writes");
    assert_eq!(counts.fallbacks, 1, "fallbacks");
}

#[test]
fn native_exception_body() {
    let pc = 0x1000;
    let sem = Sem::Body(vec![Stmt::Raise {
        vector: 32,
        return_pc: 0x1002,
    }]);
    let lowered = Lowered::make(FlagMode::Lazy, [(pc, input(&sem, Ccr::ALL))]);
    let Some(Body::Native(entry)) = lowered.bodies().get(&pc) else {
        panic!("expected a native body");
    };
    let exception_args = vec![
        c::Expr::name("cpu"),
        c::Expr::UInt(32),
        c::Expr::UInt(0x1002),
    ];
    match entry.stmts.as_slice() {
        [
            c::Stmt::Expr(c::Expr::Call(flush, _)),
            c::Stmt::Expr(c::Expr::Call(exception, args)),
            c::Stmt::Return,
        ] if flush == "f3_cc_flush" && exception == "f3_exception" && *args == exception_args => {}
        other => panic!("expected the exception call with its return PC, found {other:?}"),
    }
}

#[test]
fn extend_arithmetic_flushes_once() {
    for (name, opcode) in [
        ("ADDX register", [0xd3u8, 0x80]),
        ("ADDX memory", [0xd3, 0x88]),
        ("SUBX", [0x93, 0x80]),
        ("NEGX", [0x40, 0x80]),
    ] {
        let pc = 0x1000;
        let image = Image::new(pc, opcode.to_vec());
        let sem = semantics::of_decoded(pc, &decode::at(&image, pc));
        let flushes = lower(&sem, MemoryPath::Inline)
            .iter()
            .filter(|stmt| matches!(stmt, c::Stmt::Expr(c::Expr::Call(name, _)) if name == "f3_cc_flush"))
            .count();
        assert_eq!(flushes, 1, "{name}");
    }
}
