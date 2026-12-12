//! The C statement and expression tree the lowering emits, with its printer.

use std::collections::HashSet;
use std::fmt::Write as _;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Typ {
    U8,
    U16,
    U32,
    I8,
    I16,
    I32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    And,
    Or,
    Xor,
    Shl,
    Shr,
    Eq,
    Ne,
    Lt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Expr {
    /// Printed as `0x<hex>u` of the low 32 bits.
    UInt(i64),
    AndThen(Vec<Expr>),
    Name(String),
    Field(Box<Expr>, String),
    Index(Box<Expr>, Box<Expr>),
    Call(String, Vec<Expr>),
    Cast(Typ, Box<Expr>),
    Not(Box<Expr>),
    BitNot(Box<Expr>),
    Bin(BinOp, Box<Expr>, Box<Expr>),
    Select(Box<Expr>, Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stmt {
    Decl(Typ, String, Expr),
    Assign(Expr, Expr),
    Expr(Expr),
    Block(Vec<Stmt>),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    Goto(String),
    Label(String),
    Switch(Expr, Vec<(i64, Vec<Stmt>)>, Vec<Stmt>),
    Return,
    /// A completed instruction whose next PC may be chained.
    Transfer,
    Break,
    Chain(String),
    DispatchPc,
    Repeat(Vec<Stmt>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Func {
    pub name: String,
    pub body: Vec<Stmt>,
}

impl Expr {
    pub fn name(name: impl Into<String>) -> Expr {
        Expr::Name(name.into())
    }
    pub fn field(base: Expr, field: impl Into<String>) -> Expr {
        Expr::Field(Box::new(base), field.into())
    }
    pub fn element(base: Expr, index: Expr) -> Expr {
        Expr::Index(Box::new(base), Box::new(index))
    }
    pub fn call(name: impl Into<String>, args: Vec<Expr>) -> Expr {
        Expr::Call(name.into(), args)
    }
    pub fn cast(typ: Typ, value: Expr) -> Expr {
        Expr::Cast(typ, Box::new(value))
    }
    pub fn bit_not(value: Expr) -> Expr {
        Expr::BitNot(Box::new(value))
    }
    pub fn bin(op: BinOp, left: Expr, right: Expr) -> Expr {
        Expr::Bin(op, Box::new(left), Box::new(right))
    }
    pub fn select(test: Expr, yes: Expr, no: Expr) -> Expr {
        Expr::Select(Box::new(test), Box::new(yes), Box::new(no))
    }
}

impl std::ops::Not for Expr {
    type Output = Expr;

    fn not(self) -> Expr {
        Expr::Not(Box::new(self))
    }
}

impl Typ {
    pub fn name(self) -> &'static str {
        match self {
            Typ::U8 => "uint8_t",
            Typ::U16 => "uint16_t",
            Typ::U32 => "uint32_t",
            Typ::I8 => "int8_t",
            Typ::I16 => "int16_t",
            Typ::I32 => "int32_t",
        }
    }
}

impl BinOp {
    fn operator(self) -> (&'static str, u8) {
        match self {
            BinOp::Or => ("|", 3),
            BinOp::Xor => ("^", 4),
            BinOp::And => ("&", 5),
            BinOp::Eq => ("==", 6),
            BinOp::Ne => ("!=", 6),
            BinOp::Lt => ("<", 7),
            BinOp::Shl => ("<<", 8),
            BinOp::Shr => (">>", 8),
            BinOp::Add => ("+", 9),
            BinOp::Sub => ("-", 9),
            BinOp::Mul => ("*", 10),
        }
    }

    /// Operators whose mixed-operator operands GCC's -Wparentheses flags.
    fn warns_unparenthesised(self) -> bool {
        !matches!(self, BinOp::Add | BinOp::Sub | BinOp::Mul)
    }
}

fn print_at(minimum: u8, expr: &Expr) -> String {
    let (precedence, text) = match expr {
        Expr::UInt(value) => (13, format!("0x{:x}u", *value as u64 & 0xffff_ffff)),
        Expr::AndThen(terms) => (
            2,
            terms
                .iter()
                .map(|term| print_at(3, term))
                .collect::<Vec<_>>()
                .join(" && "),
        ),
        Expr::Name(name) => (13, name.clone()),
        Expr::Field(base, field) => (12, format!("{}->{}", print_at(12, base), field)),
        Expr::Index(base, index) => (
            12,
            format!("{}[{}]", print_at(12, base), print_at(0, index)),
        ),
        Expr::Call(name, args) => (
            12,
            format!(
                "{}({})",
                name,
                args.iter()
                    .map(|arg| print_at(0, arg))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        Expr::Cast(typ, value) => (11, format!("({}){}", typ.name(), print_at(11, value))),
        Expr::Not(value) => (11, format!("!{}", print_at(11, value))),
        Expr::BitNot(value) => (11, format!("~{}", print_at(11, value))),
        Expr::Bin(op, left, right) => {
            let (symbol, level) = op.operator();
            let operand = |minimum: u8, operand: &Expr| match operand {
                Expr::Bin(inner, _, _) if inner != op && op.warns_unparenthesised() => {
                    format!("({})", print_at(0, operand))
                }
                _ => print_at(minimum, operand),
            };
            (
                level,
                format!(
                    "{} {} {}",
                    operand(level, left),
                    symbol,
                    operand(level + 1, right)
                ),
            )
        }
        Expr::Select(test, yes, no) => {
            // Clang's -Wbitwise-conditional-parentheses flags a bare bitwise test.
            let test = match &**test {
                Expr::Bin(BinOp::Or | BinOp::Xor | BinOp::And, _, _) => {
                    format!("({})", print_at(0, test))
                }
                _ => print_at(2, test),
            };
            (
                1,
                format!("{} ? {} : {}", test, print_at(0, yes), print_at(1, no)),
            )
        }
    };
    if precedence < minimum {
        format!("({text})")
    } else {
        text
    }
}

pub fn print_expr(expr: &Expr) -> String {
    print_at(0, expr)
}

fn write_stmt(out: &mut String, depth: usize, stmt: &Stmt) {
    fn line(out: &mut String, depth: usize, text: &str) {
        for _ in 0..depth * 4 {
            out.push(' ');
        }
        out.push_str(text);
        out.push('\n');
    }
    fn body(out: &mut String, depth: usize, stmts: &[Stmt]) {
        for stmt in stmts {
            write_stmt(out, depth + 1, stmt);
        }
    }
    match stmt {
        Stmt::Decl(typ, name, value) => line(
            out,
            depth,
            &format!("{} {} = {};", typ.name(), name, print_expr(value)),
        ),
        Stmt::Assign(target, value) => line(
            out,
            depth,
            &format!("{} = {};", print_expr(target), print_expr(value)),
        ),
        Stmt::Expr(value) => line(out, depth, &format!("{};", print_expr(value))),
        Stmt::Block(stmts) => {
            line(out, depth, "{");
            body(out, depth, stmts);
            line(out, depth, "}");
        }
        Stmt::If(test, yes, no) => {
            line(out, depth, &format!("if ({}) {{", print_expr(test)));
            body(out, depth, yes);
            if !no.is_empty() {
                line(out, depth, "} else {");
                body(out, depth, no);
            }
            line(out, depth, "}");
        }
        Stmt::Goto(label) => line(out, depth, &format!("goto {label};")),
        Stmt::Label(label) => line(out, depth, &format!("{label}:;")),
        Stmt::Switch(test, cases, otherwise) => {
            line(out, depth, &format!("switch ({}) {{", print_expr(test)));
            for (value, stmts) in cases {
                line(
                    out,
                    depth,
                    &format!("case {}:", print_expr(&Expr::UInt(*value))),
                );
                write_block(out, depth + 1, stmts);
            }
            line(out, depth, "default:");
            write_block(out, depth + 1, otherwise);
            line(out, depth, "}");
        }
        Stmt::Return | Stmt::Transfer => line(out, depth, "return;"),
        Stmt::Break => line(out, depth, "break;"),
        Stmt::Chain(name) => line(out, depth, &format!("F3_CHAIN({name}, cpu);")),
        Stmt::DispatchPc => line(out, depth, "F3_DISPATCH_PC(cpu);"),
        Stmt::Repeat(stmts) => {
            line(out, depth, "for (;;) {");
            body(out, depth, stmts);
            line(out, depth, "}");
        }
    }
}

/// A braced block of `stmts` at `depth`, as a `Block` statement would print.
fn write_block(out: &mut String, depth: usize, stmts: &[Stmt]) {
    let pad = " ".repeat(depth * 4);
    let _ = writeln!(out, "{pad}{{");
    for stmt in stmts {
        write_stmt(out, depth + 1, stmt);
    }
    let _ = writeln!(out, "{pad}}}");
}

pub fn print_stmts(stmts: &[Stmt]) -> String {
    let mut out = String::with_capacity(256);
    for stmt in stmts {
        write_stmt(&mut out, 0, stmt);
    }
    out
}

pub fn print_stmt(stmt: &Stmt) -> String {
    let mut out = String::with_capacity(256);
    write_stmt(&mut out, 0, stmt);
    out
}

pub fn write_func(out: &mut String, func: &Func) {
    out.push_str("void ");
    out.push_str(&func.name);
    out.push_str("(f3_cpu *cpu) {\n");
    for stmt in &func.body {
        write_stmt(out, 1, stmt);
    }
    out.push_str("}\n");
}

pub fn print_func(func: &Func) -> String {
    let mut out = String::with_capacity(1024);
    write_func(&mut out, func);
    out
}

/// Names an expression or statement list refers to.
fn expr_names<'a>(acc: &mut HashSet<&'a str>, expr: &'a Expr) {
    match expr {
        Expr::AndThen(terms) => terms.iter().for_each(|term| expr_names(acc, term)),
        Expr::UInt(_) => {}
        Expr::Name(name) => {
            acc.insert(name);
        }
        Expr::Field(e, _) | Expr::Cast(_, e) | Expr::Not(e) | Expr::BitNot(e) => expr_names(acc, e),
        Expr::Index(a, b) | Expr::Bin(_, a, b) => {
            expr_names(acc, a);
            expr_names(acc, b);
        }
        Expr::Call(_, args) => args.iter().for_each(|arg| expr_names(acc, arg)),
        Expr::Select(a, b, c) => {
            expr_names(acc, a);
            expr_names(acc, b);
            expr_names(acc, c);
        }
    }
}

fn stmt_names<'a>(acc: &mut HashSet<&'a str>, stmt: &'a Stmt) {
    match stmt {
        Stmt::Decl(_, _, value) | Stmt::Expr(value) => expr_names(acc, value),
        Stmt::Assign(target, value) => {
            expr_names(acc, target);
            expr_names(acc, value);
        }
        Stmt::Block(stmts) | Stmt::Repeat(stmts) => {
            stmts.iter().for_each(|stmt| stmt_names(acc, stmt))
        }
        Stmt::If(test, yes, no) => {
            expr_names(acc, test);
            yes.iter().chain(no).for_each(|stmt| stmt_names(acc, stmt));
        }
        Stmt::Switch(test, cases, otherwise) => {
            expr_names(acc, test);
            cases
                .iter()
                .flat_map(|(_, stmts)| stmts)
                .for_each(|stmt| stmt_names(acc, stmt));
            otherwise.iter().for_each(|stmt| stmt_names(acc, stmt));
        }
        Stmt::Goto(_)
        | Stmt::Label(_)
        | Stmt::Return
        | Stmt::Transfer
        | Stmt::Break
        | Stmt::Chain(_)
        | Stmt::DispatchPc => {}
    }
}

fn has_call(expr: &Expr) -> bool {
    match expr {
        Expr::AndThen(terms) => terms.iter().any(has_call),
        Expr::Call(..) => true,
        Expr::UInt(_) | Expr::Name(_) => false,
        Expr::Field(e, _) | Expr::Cast(_, e) | Expr::Not(e) | Expr::BitNot(e) => has_call(e),
        Expr::Index(a, b) | Expr::Bin(_, a, b) => has_call(a) || has_call(b),
        Expr::Select(a, b, c) => has_call(a) || has_call(b) || has_call(c),
    }
}

fn rewrite(stmts: Vec<Stmt>, used: &HashSet<&str>, changed: &mut bool) -> Vec<Stmt> {
    stmts
        .into_iter()
        .filter_map(|stmt| match stmt {
            Stmt::Decl(_, name, value) if !used.contains(name.as_str()) => {
                *changed = true;
                has_call(&value).then_some(Stmt::Expr(value))
            }
            Stmt::Block(body) => Some(Stmt::Block(rewrite(body, used, changed))),
            Stmt::If(test, yes, no) => {
                let yes = rewrite(yes, used, changed);
                let no = rewrite(no, used, changed);
                Some(Stmt::If(test, yes, no))
            }
            Stmt::Switch(test, cases, otherwise) => {
                let cases = cases
                    .into_iter()
                    .map(|(value, body)| (value, rewrite(body, used, changed)))
                    .collect();
                Some(Stmt::Switch(test, cases, rewrite(otherwise, used, changed)))
            }
            Stmt::Repeat(body) => Some(Stmt::Repeat(rewrite(body, used, changed))),
            stmt => Some(stmt),
        })
        .collect()
}

/// Remove declarations nothing reads. A declaration whose value calls into the
/// runtime (a bus read) keeps the call as a statement, so the access still
/// happens in order. Repeats until no declaration is dropped.
pub fn drop_unused_decls(mut stmts: Vec<Stmt>) -> Vec<Stmt> {
    loop {
        let used: HashSet<String> = {
            let mut names = HashSet::new();
            stmts.iter().for_each(|stmt| stmt_names(&mut names, stmt));
            names.into_iter().map(str::to_owned).collect()
        };
        let borrowed: HashSet<&str> = used.iter().map(String::as_str).collect();
        let mut changed = false;
        stmts = rewrite(stmts, &borrowed, &mut changed);
        if !changed {
            return stmts;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unused_decl_keeps_its_call() {
        let stmts = vec![
            Stmt::Decl(
                Typ::U32,
                "a".into(),
                Expr::call("f3_read8", vec![Expr::UInt(1)]),
            ),
            Stmt::Decl(Typ::U32, "b".into(), Expr::UInt(2)),
            Stmt::Decl(Typ::U32, "c".into(), Expr::name("b")),
            Stmt::Assign(Expr::name("x"), Expr::name("c")),
        ];
        assert_eq!(
            print_stmts(&drop_unused_decls(stmts)),
            "f3_read8(0x1u);\nuint32_t b = 0x2u;\nuint32_t c = b;\nx = c;\n"
        );
    }

    #[test]
    fn mixed_bitwise_operands_are_parenthesised() {
        let expr = Expr::bin(
            BinOp::And,
            Expr::bin(BinOp::Or, Expr::name("a"), Expr::name("b")),
            Expr::bin(BinOp::Add, Expr::name("c"), Expr::UInt(1)),
        );
        assert_eq!(print_expr(&expr), "(a | b) & (c + 0x1u)");
    }
}
