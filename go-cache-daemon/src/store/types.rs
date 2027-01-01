use std::collections::{HashMap, HashSet};
use std::fmt;
use std::hash::{BuildHasherDefault, Hasher};

/// The length of the go command's SHA-256 identifiers.
const ID_BYTES: usize = 32;

macro_rules! identifier {
    ($name:ident, $what:literal) => {
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
        pub struct $name(pub [u8; ID_BYTES]);

        impl $name {
            pub fn from_bytes(raw: &[u8]) -> Result<Self, String> {
                raw.try_into().map($name).map_err(|_| format!("{} ID of {} bytes", $what, raw.len()))
            }

            pub fn from_hex(text: &str) -> Result<Self, String> {
                Self::from_bytes(&decode_hex(text)?)
            }
        }

        /// Hexadecimal, as in file names.
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
            }
        }
    };
}

identifier!(ActionId, "action");
identifier!(OutputId, "output");

fn decode_hex(text: &str) -> Result<Vec<u8>, String> {
    let digit = |b: u8| (b as char).to_digit(16).ok_or_else(|| format!("{text:?} is not hexadecimal"));
    if !text.len().is_multiple_of(2) {
        return Err(format!("{text:?} is not hexadecimal"));
    }
    let (pairs, _) = text.as_bytes().as_chunks::<2>();
    pairs.iter().map(|pair| Ok((digit(pair[0])? << 4 | digit(pair[1])?) as u8)).collect()
}

/// An identifier is a SHA-256 already, so its first bytes are as good a hash as
/// any. The store walks every action of an output at each use, and the empty
/// output has very many.
#[derive(Default)]
pub(super) struct IdHasher(u64);

impl Hasher for IdHasher {
    /// The identifier's bytes arrive last, after their length.
    fn write(&mut self, bytes: &[u8]) {
        if let Some(head) = bytes.first_chunk() {
            self.0 = u64::from_le_bytes(*head);
        }
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

pub(super) type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;
pub(super) type IdSet<K> = HashSet<K, BuildHasherDefault<IdHasher>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HintMode {
    Drop,
    Demote,
}

impl HintMode {
    pub fn parse(name: &str) -> Result<HintMode, String> {
        match name {
            "drop" => Ok(HintMode::Drop),
            "demote" => Ok(HintMode::Demote),
            _ => Err(format!("hint mode {name:?}: want drop or demote")),
        }
    }
}
