//! The game object explorer: one read-only view of the game's types, address library IDs
//! and live objects, shared by the console (`types`, `type`, `ids`, `inspect`), the overlay
//! explorer window and `fablex explore`.
//!
//! An [`Explorer`] is plain data in, plain data out. The mock game and the engine bridge
//! both implement it, so the UI never knows which one it is drawing. Nothing here writes
//! game memory: the explorer is for learning an engine, not for changing it.
//!
//! [`MemoryAccess`] is the narrow, checked view of process memory that the explorer and the
//! field accessors (`fablex.addr.read_field`) use. Implementations refuse unmapped pages,
//! and writes go to writable data pages only, never to code.

use serde::{Deserialize, Serialize};

/// Most bytes [`Explorer::inspect`] reads from one object.
pub const MAX_INSPECT_BYTES: usize = 0x400;

/// Scalar type of a field, as declared by a `field_offset` ID.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueType {
    /// Signed 8-bit integer.
    I8,
    /// Unsigned 8-bit integer.
    U8,
    /// Signed 16-bit integer.
    I16,
    /// Unsigned 16-bit integer.
    U16,
    /// Signed 32-bit integer.
    I32,
    /// Unsigned 32-bit integer.
    U32,
    /// Signed 64-bit integer.
    I64,
    /// Unsigned 64-bit integer.
    U64,
    /// 32-bit float.
    F32,
    /// 64-bit float.
    F64,
    /// One byte, zero is `false`.
    Bool,
    /// 64-bit pointer (read as an unsigned address).
    Ptr,
}

/// A value read from or written to a field.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FieldValue {
    /// Any integer type, pointers included (two's complement for unsigned 64-bit).
    Int(i64),
    /// `f32` or `f64`.
    Float(f64),
    /// `bool`.
    Bool(bool),
}

impl ValueType {
    /// Every value type, in declaration order.
    pub const ALL: [Self; 12] = [
        Self::I8,
        Self::U8,
        Self::I16,
        Self::U16,
        Self::I32,
        Self::U32,
        Self::I64,
        Self::U64,
        Self::F32,
        Self::F64,
        Self::Bool,
        Self::Ptr,
    ];

    /// Size in bytes.
    #[must_use]
    pub const fn size(self) -> usize {
        match self {
            Self::I8 | Self::U8 | Self::Bool => 1,
            Self::I16 | Self::U16 => 2,
            Self::I32 | Self::U32 | Self::F32 => 4,
            Self::I64 | Self::U64 | Self::F64 | Self::Ptr => 8,
        }
    }

    /// Name as written in the ID table (`f32`, `ptr`, ...).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::I8 => "i8",
            Self::U8 => "u8",
            Self::I16 => "i16",
            Self::U16 => "u16",
            Self::I32 => "i32",
            Self::U32 => "u32",
            Self::I64 => "i64",
            Self::U64 => "u64",
            Self::F32 => "f32",
            Self::F64 => "f64",
            Self::Bool => "bool",
            Self::Ptr => "ptr",
        }
    }

    /// Parses a name written as in the ID table.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.as_str() == name)
    }

    /// Decodes little-endian `bytes` (at least [`Self::size`] long).
    #[must_use]
    pub fn decode(self, bytes: &[u8]) -> Option<FieldValue> {
        let b = bytes.get(..self.size())?;
        let mut q = [0u8; 8];
        q[..b.len()].copy_from_slice(b);
        Some(match self {
            Self::I8 => FieldValue::Int(i64::from(b[0] as i8)),
            Self::U8 => FieldValue::Int(i64::from(b[0])),
            Self::I16 => FieldValue::Int(i64::from(i16::from_le_bytes([b[0], b[1]]))),
            Self::U16 => FieldValue::Int(i64::from(u16::from_le_bytes([b[0], b[1]]))),
            Self::I32 => FieldValue::Int(i64::from(i32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
            Self::U32 => FieldValue::Int(i64::from(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
            Self::I64 | Self::U64 | Self::Ptr => FieldValue::Int(i64::from_le_bytes(q)),
            Self::F32 => FieldValue::Float(f64::from(f32::from_le_bytes([b[0], b[1], b[2], b[3]]))),
            Self::F64 => FieldValue::Float(f64::from_le_bytes(q)),
            Self::Bool => FieldValue::Bool(b[0] != 0),
        })
    }

    /// Encodes `value` as little-endian bytes, refusing values the type cannot hold.
    pub fn encode(self, value: FieldValue) -> Result<Vec<u8>, String> {
        let out_of_range = |v: &dyn std::fmt::Display| {
            Err(format!("{v} does not fit in a {} field", self.as_str()))
        };
        match (self, value) {
            (Self::Bool, FieldValue::Bool(b)) => Ok(vec![u8::from(b)]),
            (Self::Bool, FieldValue::Int(i)) if i == 0 || i == 1 => Ok(vec![i as u8]),
            (Self::F32, FieldValue::Float(f)) => Ok((f as f32).to_le_bytes().to_vec()),
            (Self::F64, FieldValue::Float(f)) => Ok(f.to_le_bytes().to_vec()),
            (Self::F32, FieldValue::Int(i)) => Ok((i as f32).to_le_bytes().to_vec()),
            (Self::F64, FieldValue::Int(i)) => Ok((i as f64).to_le_bytes().to_vec()),
            (_, FieldValue::Int(i)) => {
                let fits = match self {
                    Self::I8 => i8::try_from(i).is_ok(),
                    Self::U8 => u8::try_from(i).is_ok(),
                    Self::I16 => i16::try_from(i).is_ok(),
                    Self::U16 => u16::try_from(i).is_ok(),
                    Self::I32 => i32::try_from(i).is_ok(),
                    Self::U32 => u32::try_from(i).is_ok(),
                    _ => true,
                };
                if fits {
                    Ok(i.to_le_bytes()[..self.size()].to_vec())
                } else {
                    out_of_range(&i)
                }
            }
            (_, FieldValue::Float(f)) => Err(format!(
                "{f} is a number with a fraction; a {} field needs an integer",
                self.as_str()
            )),
            (_, FieldValue::Bool(b)) => Err(format!(
                "{b} is a boolean; a {} field needs a number",
                self.as_str()
            )),
        }
    }
}

impl std::fmt::Display for FieldValue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Int(i) => write!(f, "{i}"),
            Self::Float(x) => write!(f, "{x}"),
            Self::Bool(b) => write!(f, "{b}"),
        }
    }
}

/// Checked access to the game's memory.
///
/// Reads fail instead of faulting on an unmapped or guarded page. Writes are refused on
/// code and read-only pages.
pub trait MemoryAccess: Send + Sync {
    /// Fills `out` from `address`.
    fn read(&self, address: u64, out: &mut [u8]) -> Result<(), String>;
    /// Writes `bytes` at `address` (writable data pages only).
    fn write(&self, address: u64, bytes: &[u8]) -> Result<(), String>;
}

/// What an address library ID points at, as the explorer shows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ExplorerIdKind {
    /// Start of a function.
    Function,
    /// A global variable.
    Data,
    /// A vtable.
    Vtable,
    /// A field offset inside a type.
    FieldOffset,
}

/// One address library ID and its state on the running build.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExplorerId {
    /// Stable ID name, for example `player.apply_damage`.
    pub name: String,
    /// What it points at.
    pub kind: ExplorerIdKind,
    /// `true` when it resolved on this build.
    pub resolved: bool,
    /// Absolute address (functions, data, vtables) or byte offset (fields).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<u64>,
    /// `table`, `cache` or `scan` when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Why it did not resolve.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Type the ID belongs to (field owner, or the type of a `vtable_slot` signature).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_type: Option<String>,
    /// Field value type (`field_offset` IDs only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value_type: Option<ValueType>,
    /// Short description from the ID table.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// One row of the type list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeSummary {
    /// Readable name, for example `ns::Player`.
    pub name: String,
    /// Decorated RTTI name, for example `.?AVPlayer@ns@@`.
    pub decorated: String,
    /// Absolute address of the primary vtable, when one was found.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vtable: Option<u64>,
    /// Number of virtual functions in the primary vtable.
    pub slot_count: u32,
    /// Number of `field_offset` IDs declared for the type.
    pub field_count: u32,
}

/// One virtual function slot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VtableSlot {
    /// Zero-based slot index.
    pub index: u32,
    /// Absolute address of the function.
    pub target: u64,
    /// Address library IDs that resolve to this function.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ids: Vec<String>,
}

/// One field known through a `field_offset` ID.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownField {
    /// The field's ID.
    pub id: String,
    /// Byte offset on this build, when resolved.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u32>,
    /// Value type.
    pub value_type: ValueType,
    /// Type that declares it (this type or a base).
    pub owner: String,
}

/// Everything known about one type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TypeDetail {
    /// Name, vtable and counts.
    pub summary: TypeSummary,
    /// Base classes from RTTI, nearest first.
    pub bases: Vec<String>,
    /// Primary vtable slots.
    pub slots: Vec<VtableSlot>,
    /// Known fields, this type's and its bases', by offset.
    pub fields: Vec<KnownField>,
    /// Every address library ID that belongs to the type.
    pub ids: Vec<String>,
    /// Other vtables (secondary bases), as `(offset in object, address)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secondary_vtables: Vec<(u32, u64)>,
}

/// One live object of a type.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstanceRef {
    /// Object address.
    pub address: u64,
    /// Where it was found, for example `world.player_singleton` or `mock`.
    pub via: String,
}

/// A field value read from a live object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldReading {
    /// The field.
    pub field: KnownField,
    /// The value, or why it could not be read.
    pub value: Result<FieldValue, String>,
}

/// One 8-byte word of an object, with what it looks like.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WordReading {
    /// Byte offset in the object.
    pub offset: u32,
    /// The raw little-endian value.
    pub raw: u64,
    /// A hint: `vtable of X`, `code`, `-> X object`, or empty.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hint: String,
}

/// A read-only view of one live object.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ObjectView {
    /// Object address.
    pub address: u64,
    /// Type found through its vtable pointer, when it has one the explorer knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub type_name: Option<String>,
    /// Known fields with values.
    pub fields: Vec<FieldReading>,
    /// The first bytes of the object as 8-byte words.
    pub words: Vec<WordReading>,
}

/// The read-only explorer behind the console, the overlay window and `fablex explore`.
pub trait Explorer: Send + Sync {
    /// Short description of where the data comes from (`mock game`, `game build ...`).
    fn source_label(&self) -> String;

    /// `true` while the type index is still being built (the UI shows a wait message).
    fn indexing(&self) -> bool {
        false
    }

    /// Types whose readable or decorated name contains `filter` (case-insensitive; empty
    /// means all), sorted by name.
    fn types(&self, filter: &str) -> Vec<TypeSummary>;

    /// Details of one type by readable or decorated name.
    fn type_detail(&self, name: &str) -> Option<TypeDetail>;

    /// Address library IDs whose name contains `filter`, sorted by name.
    fn ids(&self, filter: &str) -> Vec<ExplorerId>;

    /// Live objects of `type_name` that the explorer can find without scanning memory.
    fn instances(&self, _type_name: &str) -> Vec<InstanceRef> {
        Vec::new()
    }

    /// Reads one object. `target` is an address (`0x...`), or a `data` ID that holds a
    /// pointer to the object (for example `world.player_singleton`).
    fn inspect(&self, target: &str) -> Result<ObjectView, String>;
}

/// Parses `0x1A2B`, `1A2Bh` or a decimal number.
#[must_use]
pub fn parse_address(text: &str) -> Option<u64> {
    let t = text.trim();
    if let Some(hex) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        return u64::from_str_radix(&hex.replace('`', ""), 16).ok();
    }
    if let Some(hex) = t.strip_suffix('h') {
        return u64::from_str_radix(hex, 16).ok();
    }
    t.parse().ok()
}

/// Turns a decorated MSVC RTTI name into a readable one: `.?AVPlayer@ns@@` becomes
/// `ns::Player`. Template and other complex names are returned with only the prefix and
/// suffix removed.
#[must_use]
pub fn undecorate_type_name(decorated: &str) -> String {
    let Some(body) = decorated
        .strip_prefix(".?AV")
        .or_else(|| decorated.strip_prefix(".?AU"))
        .and_then(|b| b.strip_suffix("@@"))
    else {
        return decorated.to_owned();
    };
    if body.contains('?') || body.contains('$') {
        return body.to_owned();
    }
    let mut parts: Vec<&str> = body.split('@').collect();
    parts.reverse();
    parts.join("::")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn value_types_round_trip() {
        for t in ValueType::ALL {
            assert_eq!(ValueType::parse(t.as_str()), Some(t));
            let v = match t {
                ValueType::F32 | ValueType::F64 => FieldValue::Float(1.5),
                ValueType::Bool => FieldValue::Bool(true),
                _ => FieldValue::Int(7),
            };
            let bytes = t.encode(v).unwrap();
            assert_eq!(bytes.len(), t.size());
            assert_eq!(t.decode(&bytes), Some(v));
        }
        assert_eq!(
            ValueType::I8.decode(&[0xFF]),
            Some(FieldValue::Int(-1)),
            "sign extends"
        );
        assert!(ValueType::U8.encode(FieldValue::Int(300)).is_err());
        assert!(ValueType::I32.encode(FieldValue::Float(0.5)).is_err());
        assert!(ValueType::F32.decode(&[0, 0]).is_none());
    }

    #[test]
    fn names_and_addresses() {
        assert_eq!(undecorate_type_name(".?AVPlayer@ns@@"), "ns::Player");
        assert_eq!(undecorate_type_name(".?AUPod@@"), "Pod");
        assert_eq!(undecorate_type_name(".?AV?$Vec@H@@"), "?$Vec@H");
        assert_eq!(undecorate_type_name("Plain"), "Plain");
        assert_eq!(parse_address("0x10"), Some(16));
        assert_eq!(parse_address("0x1`0000"), Some(0x10000));
        assert_eq!(parse_address("10h"), Some(16));
        assert_eq!(parse_address("42"), Some(42));
        assert_eq!(parse_address("player.x"), None);
    }
}
