use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Ccr(u8);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Flag {
    X,
    N,
    Z,
    V,
    C,
}

impl Ccr {
    pub const NONE: Ccr = Ccr(0);
    pub const ALL: Ccr = Ccr(31);
    pub const NZVC: Ccr = Ccr(15);

    pub fn singleton(flag: Flag) -> Ccr {
        Ccr(match flag {
            Flag::X => 16,
            Flag::N => 8,
            Flag::Z => 4,
            Flag::V => 2,
            Flag::C => 1,
        })
    }

    pub fn union(self, other: Ccr) -> Ccr {
        Ccr(self.0 | other.0)
    }

    pub fn inter(self, other: Ccr) -> Ccr {
        Ccr(self.0 & other.0)
    }

    pub fn diff(self, other: Ccr) -> Ccr {
        Ccr(self.0 & !other.0)
    }

    pub fn subset(self, other: Ccr) -> bool {
        self.diff(other) == Ccr::NONE
    }
}

impl fmt::Display for Ccr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (flag, name) in [
            (Flag::X, "X"),
            (Flag::N, "N"),
            (Flag::Z, "Z"),
            (Flag::V, "V"),
            (Flag::C, "C"),
        ] {
            if Ccr::singleton(flag).subset(*self) {
                f.write_str(name)?;
            }
        }
        Ok(())
    }
}
