//! Abstract values for the sprite provenance trace: which record fields feed
//! each half of a register, plus the cursor offsets of sprite-RAM pointers.

use std::rc::Rc;

use crate::m68k::insn::{self, Reg};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Field {
    pub base: u8,
    pub offset: i64,
}

pub fn register_name(index: u8) -> String {
    if index < 8 {
        format!("d{index}")
    } else if index < 15 {
        format!("a{}", index - 8)
    } else {
        "sp".to_string()
    }
}

/// `%x` of an OCaml native int: negative values print as unsigned 63-bit.
pub fn hex(value: i64) -> String {
    format!("{:x}", (value as u64) & 0x7fff_ffff_ffff_ffff)
}

impl Field {
    pub fn describe(&self) -> String {
        let offset = hex(self.offset);
        let pad = if offset.len() < 2 { "0" } else { "" };
        format!("{}+0x{pad}{offset}", register_name(self.base))
    }
}

/// An immutable sorted set of fields, shared between values.
#[derive(Clone, Default)]
pub struct Fields(Option<Rc<Vec<Field>>>);

impl PartialEq for Fields {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (Some(a), Some(b)) if Rc::ptr_eq(a, b) => true,
            _ => self.as_slice() == other.as_slice(),
        }
    }
}
impl Eq for Fields {}

impl Fields {
    pub fn new() -> Self {
        Fields(None)
    }

    pub fn singleton(field: Field) -> Self {
        Fields(Some(Rc::new(vec![field])))
    }

    pub fn as_slice(&self) -> &[Field] {
        self.0.as_deref().map_or(&[], |items| items.as_slice())
    }

    pub fn is_empty(&self) -> bool {
        self.as_slice().is_empty()
    }

    pub fn len(&self) -> usize {
        self.as_slice().len()
    }

    pub fn iter(&self) -> std::slice::Iter<'_, Field> {
        self.as_slice().iter()
    }

    pub fn contains(&self, field: &Field) -> bool {
        self.as_slice().binary_search(field).is_ok()
    }

    pub fn min(&self) -> Option<Field> {
        self.as_slice().first().copied()
    }

    pub fn is_subset(&self, other: &Fields) -> bool {
        let big = other.as_slice();
        self.iter().all(|field| big.binary_search(field).is_ok())
    }

    pub fn insert(&self, field: Field) -> Fields {
        if self.contains(&field) {
            return self.clone();
        }
        let mut items = self.as_slice().to_vec();
        let at = items.binary_search(&field).unwrap_err();
        items.insert(at, field);
        Fields(Some(Rc::new(items)))
    }

    pub fn union(&self, other: &Fields) -> Fields {
        if other.is_empty() {
            return self.clone();
        }
        if self.is_empty() {
            return other.clone();
        }
        if self == other {
            return self.clone();
        }
        let (a, b) = (self.as_slice(), other.as_slice());
        let mut merged = Vec::with_capacity(a.len() + b.len());
        let (mut i, mut j) = (0, 0);
        while i < a.len() && j < b.len() {
            match a[i].cmp(&b[j]) {
                std::cmp::Ordering::Less => {
                    merged.push(a[i]);
                    i += 1;
                }
                std::cmp::Ordering::Greater => {
                    merged.push(b[j]);
                    j += 1;
                }
                std::cmp::Ordering::Equal => {
                    merged.push(a[i]);
                    i += 1;
                    j += 1;
                }
            }
        }
        merged.extend_from_slice(&a[i..]);
        merged.extend_from_slice(&b[j..]);
        if merged.len() == a.len() {
            self.clone()
        } else if merged.len() == b.len() {
            other.clone()
        } else {
            Fields(Some(Rc::new(merged)))
        }
    }
}

impl FromIterator<Field> for Fields {
    fn from_iter<I: IntoIterator<Item = Field>>(iter: I) -> Self {
        let mut items: Vec<Field> = iter.into_iter().collect();
        items.sort();
        items.dedup();
        if items.is_empty() {
            Fields(None)
        } else {
            Fields(Some(Rc::new(items)))
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Kind {
    Unknown,
    Param,
    Stack,
    Rom,
    Sprite,
    Ram,
    Io,
    Other,
    Mem,
    Derived,
    Stream,
    Index,
    Addr,
    Const,
    Data,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tags(u16);

impl Tags {
    pub const EMPTY: Tags = Tags(0);

    pub fn single(kind: Kind) -> Tags {
        Tags(1 << kind as u16)
    }

    pub fn contains(self, kind: Kind) -> bool {
        self.0 & (1 << kind as u16) != 0
    }

    pub fn with(self, kind: Kind) -> Tags {
        Tags(self.0 | (1 << kind as u16))
    }

    pub fn union(self, other: Tags) -> Tags {
        Tags(self.0 | other.0)
    }
}

pub fn word_mask(n: i64) -> i64 {
    n & 0xffff
}

pub fn signed_word(n: i64) -> i64 {
    let n = word_mask(n);
    if n & 0x8000 == 0 { n } else { n - 0x10000 }
}

pub fn sprite_address(n: u32) -> bool {
    (0x600000..0x610000).contains(&n)
}

pub fn ram_address(n: u32) -> bool {
    (0x400000..0x600000).contains(&n)
}

pub fn address_kind(rom_size: usize, n: u32) -> Kind {
    if (n as usize) < rom_size {
        Kind::Rom
    } else if sprite_address(n) {
        Kind::Sprite
    } else if ram_address(n) {
        Kind::Ram
    } else {
        Kind::Io
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Word {
    pub direct: Fields,
    pub exact: bool,
    pub roots: Fields,
    pub constant: Option<i64>,
    pub tags: Tags,
    pub transformed: bool,
}

impl Default for Word {
    fn default() -> Self {
        Word::empty()
    }
}

impl Word {
    pub fn empty() -> Word {
        Word {
            direct: Fields::new(),
            exact: true,
            roots: Fields::new(),
            constant: None,
            tags: Tags::EMPTY,
            transformed: false,
        }
    }

    pub fn field(base: u8, offset: i64) -> Word {
        let fields = Fields::singleton(Field { base, offset });
        Word {
            direct: fields.clone(),
            roots: fields,
            ..Word::empty()
        }
    }

    pub fn merge(&self, other: &Word) -> Word {
        if self == other {
            return self.clone();
        }
        Word {
            direct: self.direct.union(&other.direct),
            exact: self.exact && other.exact && self.direct == other.direct,
            roots: self.roots.union(&other.roots),
            constant: if self.constant == other.constant {
                self.constant
            } else {
                None
            },
            tags: self.tags.union(other.tags),
            transformed: self.transformed || other.transformed,
        }
    }

    pub fn add(subtract: bool, a: &Word, b: &Word) -> Word {
        let combine = |x: i64, y: i64| word_mask(if subtract { x - y } else { x + y });
        Word {
            direct: a.direct.union(&b.direct),
            exact: a.exact
                && b.exact
                && (a.direct.is_empty() || b.direct.is_empty() || a.direct == b.direct),
            roots: a.roots.union(&b.roots),
            constant: match (a.constant, b.constant) {
                (Some(x), Some(y)) => Some(combine(x, y)),
                _ => None,
            },
            tags: a.tags.union(b.tags),
            transformed: true,
        }
    }

    pub fn provenance(&self) -> Fields {
        self.roots.union(&self.direct)
    }

    pub fn derive(&self, other: Option<&Word>) -> Word {
        let empty = Word::empty();
        let other = other.unwrap_or(&empty);
        Word {
            exact: self.exact && other.exact,
            roots: self.provenance().union(&other.provenance()),
            tags: self.tags.union(other.tags).with(Kind::Derived),
            transformed: true,
            ..Word::empty()
        }
    }

    pub fn sign_extension(&self) -> Word {
        match self.constant {
            None => Word {
                exact: self.exact,
                tags: self.tags.with(Kind::Derived),
                transformed: true,
                ..Word::empty()
            },
            // The reference retains the low word's bits in its extension word.
            Some(_) => Word {
                constant: self.constant,
                tags: self.tags,
                transformed: true,
                ..Word::empty()
            },
        }
    }

    pub fn anchor(&self) -> Option<Field> {
        if self.exact && self.direct.len() == 1 {
            self.direct.min()
        } else {
            None
        }
    }

    pub fn rigid(&self) -> bool {
        self.exact && self.roots.is_subset(&self.direct)
    }

    pub fn describe_fields(fields: &Fields) -> String {
        if fields.is_empty() {
            "none".to_string()
        } else {
            fields
                .iter()
                .map(Field::describe)
                .collect::<Vec<_>>()
                .join(", ")
        }
    }

    pub fn unresolved_reason(&self) -> String {
        if self.direct.len() > 1 {
            format!(
                "ambiguous root fields {}",
                Word::describe_fields(&self.direct)
            )
        } else if !self.exact {
            "unproven value (merged or unknown provenance)".to_string()
        } else if self.tags.contains(Kind::Stream) {
            "value read from a stream cursor (no record field)".to_string()
        } else if self.constant.is_some() {
            "constant value".to_string()
        } else if !self.roots.is_empty() {
            format!(
                "no direct root among {}",
                Word::describe_fields(&self.roots)
            )
        } else {
            "value has no record field".to_string()
        }
    }
}

/// The set of sprite-cursor byte offsets (modulo 16) a register may hold.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Offsets(u16);

impl Offsets {
    pub const EMPTY: Offsets = Offsets(0);

    pub fn single(offset: u32) -> Offsets {
        Offsets(1 << (offset & 15))
    }

    pub fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub fn len(self) -> u32 {
        self.0.count_ones()
    }

    pub fn min(self) -> Option<u32> {
        (self.0 != 0).then(|| self.0.trailing_zeros())
    }

    pub fn union(self, other: Offsets) -> Offsets {
        Offsets(self.0 | other.0)
    }

    pub fn rotate(self, delta: i64) -> Offsets {
        Offsets(self.0.rotate_left(delta.rem_euclid(16) as u32))
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct Value {
    pub hi: Word,
    pub lo: Word,
    pub offsets: Offsets,
    pub kind: Kind,
}

impl Value {
    pub fn words(hi: Word, lo: Word, kind: Kind) -> Value {
        Value {
            hi,
            lo,
            offsets: Offsets::EMPTY,
            kind,
        }
    }

    pub fn uniform(kind: Kind, word: Word) -> Value {
        Value::words(word.clone(), word, kind)
    }

    pub fn unknown(kind: Kind) -> Value {
        Value::uniform(
            kind,
            Word {
                exact: false,
                tags: Tags::single(kind),
                ..Word::empty()
            },
        )
    }

    pub fn constant(rom_size: usize, value: i64) -> Value {
        let value = insn::address(value);
        let kind = address_kind(rom_size, value);
        let word = |n: u32| Word {
            constant: Some(word_mask(i64::from(n))),
            tags: Tags::single(kind),
            ..Word::empty()
        };
        Value::words(word(value >> 16), word(value), kind)
    }

    pub fn const32(&self) -> Option<i64> {
        match (self.hi.constant, self.lo.constant) {
            (Some(hi), Some(lo)) => Some((hi << 16) | lo),
            _ => None,
        }
    }

    pub fn join_kind(a: Kind, b: Kind) -> Kind {
        if a == b || b == Kind::Unknown {
            a
        } else if a == Kind::Unknown {
            b
        } else {
            Kind::Other
        }
    }

    pub fn is_cursor(&self) -> bool {
        !self.offsets.is_empty()
    }

    pub fn merge(&self, other: &Value) -> Value {
        if self == other {
            return self.clone();
        }
        Value {
            hi: self.hi.merge(&other.hi),
            lo: self.lo.merge(&other.lo),
            offsets: self.offsets.union(other.offsets),
            kind: Value::join_kind(self.kind, other.kind),
        }
    }

    pub fn provenance(&self) -> Fields {
        self.hi.provenance().union(&self.lo.provenance())
    }

    pub fn tags(&self) -> Tags {
        self.hi.tags.union(self.lo.tags)
    }

    pub fn without_cursor(&self) -> Value {
        Value {
            offsets: Offsets::EMPTY,
            ..self.clone()
        }
    }

    pub fn cursor_offsets(&self, offsets: Offsets) -> Value {
        Value {
            offsets,
            ..self.clone()
        }
    }

    pub fn at_address(&self, address: u32) -> Value {
        if sprite_address(address) {
            self.cursor_offsets(Offsets::single(address & 15))
        } else {
            self.without_cursor()
        }
    }

    pub fn bump(&self, delta: i64) -> Value {
        if self.is_cursor() {
            Value {
                offsets: self.offsets.rotate(delta),
                ..self.clone()
            }
        } else {
            self.clone()
        }
    }
}

/// Sixteen registers: d0-d7, a0-a6, then the user stack pointer. Copies are
/// shared between work-list entries and copied before writing.
#[derive(Clone, PartialEq, Eq)]
pub struct State(Rc<[Value; 16]>);

impl State {
    pub const SP: u8 = 15;
    pub const WORK: u8 = 13;

    pub fn register(reg: Reg) -> u8 {
        match reg {
            Reg::D(n) => n,
            Reg::A(n) => n + 8,
        }
    }

    pub fn get(&self, index: u8) -> &Value {
        &self.0[usize::from(index)]
    }

    pub fn default_state(work_base: Option<&Value>) -> State {
        let param = Value::unknown(Kind::Param);
        let mut state: [Value; 16] = std::array::from_fn(|_| param.clone());
        state[usize::from(Self::SP)] = Value::unknown(Kind::Stack);
        if let Some(value) = work_base {
            state[usize::from(Self::WORK)] = value.clone();
        }
        State(Rc::new(state))
    }

    pub fn update(&self, index: u8, value: Value) -> State {
        let slot = usize::from(index);
        if self.0[slot] == value {
            return self.clone();
        }
        let mut updated = (*self.0).clone();
        updated[slot] = value;
        State(Rc::new(updated))
    }

    /// The merged state, or `None` when `incoming` adds nothing to `self`.
    pub fn merge(&self, incoming: &State) -> Option<State> {
        if Rc::ptr_eq(&self.0, &incoming.0) {
            return None;
        }
        let merged: [Value; 16] =
            std::array::from_fn(|index| self.0[index].merge(&incoming.0[index]));
        if merged == *self.0 {
            None
        } else {
            Some(State(Rc::new(merged)))
        }
    }
}
