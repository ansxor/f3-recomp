use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    pub where_: String,
    pub what: String,
}

pub type Result<T> = std::result::Result<T, Error>;

impl Error {
    pub fn at(where_: impl Into<String>, what: impl Into<String>) -> Self {
        Error {
            where_: where_.into(),
            what: what.into(),
        }
    }

    pub fn msg(what: impl Into<String>) -> Self {
        Error::at("", what)
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.where_.is_empty() {
            f.write_str(&self.what)
        } else {
            write!(f, "{}: {}", self.where_, self.what)
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Error::msg(error.to_string())
    }
}

/// `return Err(Error)` with a formatted message: `fail!(where = w, "fmt", args..)` when the
/// failure has a location, `fail!("fmt", args..)` when it has none.
#[macro_export]
macro_rules! fail {
    (where = $where_:expr, $($arg:tt)+) => {
        return ::std::result::Result::Err($crate::base::error::Error::at($where_, format!($($arg)+)))
    };
    ($($arg:tt)+) => {
        return ::std::result::Result::Err($crate::base::error::Error::msg(format!($($arg)+)))
    };
}

/// OCaml `%#x`: `0` for zero, `0x...` otherwise, 63-bit two's complement for negatives.
pub fn hex_alt(value: i64) -> String {
    let value = (value as u64) & 0x7fff_ffff_ffff_ffff;
    if value == 0 {
        "0".to_string()
    } else {
        format!("{value:#x}")
    }
}
