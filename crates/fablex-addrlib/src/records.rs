//! World records: the ID table's `records` block, and the [`WorldRecords`] built from it.
//!
//! The block says where the game keeps its list of residents and its list of settlements,
//! and which mapped fields hold the name, the home, the opinion and so on. With it,
//! `fablex.residents` and `fablex.settlements` work from a table update alone.
//!
//! Everything here only reads. A list that cannot be right (far too long, or the same ID
//! twice) is an error and never half an answer, because a wrong field would otherwise look
//! like real data.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use fablex_bridge_api::records::validate_record_filter;
use fablex_bridge_api::{
    BridgeError, BridgeResult, FieldValue, MemoryAccess, RecordKind, RecordValue, ValueType,
    WorldRecord, WorldRecords,
};

use crate::gameplay::{check_object, field_type, follow_object, is_one, one, Ids};
use crate::host::{read_field, Addressing};

/// Most records one list may have. More than this means a wrong field, not a big world.
pub const MAX_RECORDS: usize = 20_000;
/// Longest text read from the game, in characters of its encoding. The rest is cut off.
pub const MAX_RECORD_TEXT: usize = 256;
/// Largest distance between two records kept side by side.
const MAX_STRIDE: u32 = 0x1_0000;

/// The ID table's `records` block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordBindings {
    /// Where residents are and what is known about each.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub residents: Option<RecordRecipe>,
    /// The same for settlements.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settlements: Option<RecordRecipe>,
}

/// One kind of record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordRecipe {
    /// How to reach every record.
    pub list: RecordList,
    /// The whole-number field with the game's ID of the record. It must stay the same for
    /// the whole playthrough.
    pub id: String,
    /// The ID an unused entry has. Such entries are left out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub empty_id: Option<u64>,
    /// The named values, such as `name` or `reputation.generous`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub fields: BTreeMap<String, RecordField>,
}

/// How the game keeps its list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RecordList {
    /// One block of memory with an entry per record.
    Array(ArrayList),
    /// Each record points to the next one.
    Linked(LinkedList),
}

/// An array of records, or of pointers to them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArrayList {
    /// How to reach the object that owns the list, as in a gameplay recipe.
    pub object: Vec<String>,
    /// The `ptr` field that points to the first entry.
    pub items: String,
    /// The whole-number field with the number of entries. Give this or `end`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<String>,
    /// The `ptr` field that points just past the last entry. Give this or `count`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end: Option<String>,
    /// Bytes from one record to the next, when the records themselves are in the array.
    /// Without it, the array holds a pointer to each record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stride: Option<u32>,
    /// For a pool, where `count` is the number of places and some are free: the `ptr` field
    /// that points to a row of bytes, one for each place.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags: Option<String>,
    /// The bit that the byte of a free place has, such as 128. Give it together with `flags`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free: Option<u8>,
}

/// A chain of records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LinkedList {
    /// How to reach the object that owns the list, as in a gameplay recipe.
    pub object: Vec<String>,
    /// The `ptr` field of that object that points to the first record.
    pub first: String,
    /// The `ptr` field of each record that points to the next one.
    pub next: String,
}

/// What a field's bytes mean.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordFieldAs {
    /// A number, or a flag when the field is a `bool`.
    #[default]
    Value,
    /// A whole number that means yes or no.
    Flag,
    /// The ID of another record, which mods see as text like every ID.
    Id,
    /// UTF-8 text that ends with a zero. In place for a `u8` field, elsewhere for a `ptr`.
    Utf8,
    /// UTF-16 text that ends with a zero. In place for a `u16` field, elsewhere for a `ptr`.
    Utf16,
    /// A `std::string` as Microsoft's compiler lays it out, starting at a `u8` field.
    StdString,
    /// A `std::wstring` as Microsoft's compiler lays it out, starting at a `u16` field.
    StdWstring,
}

#[allow(clippy::trivially_copy_pass_by_ref)] // signature serde asks for
fn is_value(v: &RecordFieldAs) -> bool {
    *v == RecordFieldAs::Value
}

/// One named value of a record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RecordField {
    /// `ptr` fields to follow from the record first, when another object holds the value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    /// The field to read.
    pub field: String,
    /// What it means.
    #[serde(default, rename = "as", skip_serializing_if = "is_value")]
    pub meaning: RecordFieldAs,
    /// Stored value per unit mods see, for numbers.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub divide: u32,
    /// Names for the numbers of a list the game knows by number, such as jobs. Mods see
    /// the name, or the number as text when it has none.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<i64, String>,
}

const fn is_whole(ty: ValueType) -> bool {
    !matches!(
        ty,
        ValueType::F32 | ValueType::F64 | ValueType::Bool | ValueType::Ptr
    )
}

pub(crate) fn check_ptr(id: &str, ids: &Ids) -> Result<(), String> {
    match field_type(id, ids)? {
        ValueType::Ptr => Ok(()),
        ty => Err(format!("'{id}' must be a ptr field, not {}", ty.as_str())),
    }
}

fn check_whole(id: &str, ids: &Ids) -> Result<(), String> {
    let ty = field_type(id, ids)?;
    if is_whole(ty) {
        Ok(())
    } else {
        Err(format!(
            "'{id}' must be a whole-number field, not {}",
            ty.as_str()
        ))
    }
}

/// One or two parts of `[a-z0-9_]`, and not `id`, which every record has.
fn is_valid_field_name(name: &str) -> bool {
    name != "id"
        && name.len() <= 64
        && name.split('.').count() <= 2
        && name.split('.').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        })
}

impl RecordList {
    fn ids(&self) -> Vec<&String> {
        match self {
            Self::Array(a) => a
                .object
                .iter()
                .chain(std::iter::once(&a.items))
                .chain(&a.count)
                .chain(&a.end)
                .chain(&a.flags)
                .collect(),
            Self::Linked(l) => l.object.iter().chain([&l.first, &l.next]).collect(),
        }
    }

    fn check(&self, ids: &Ids) -> Result<(), String> {
        match self {
            Self::Array(a) => {
                check_object(&a.object, ids)?;
                check_ptr(&a.items, ids)?;
                match (&a.count, &a.end) {
                    (Some(count), None) => check_whole(count, ids)?,
                    (None, Some(end)) => check_ptr(end, ids)?,
                    _ => return Err("the list needs either \"count\" or \"end\"".to_owned()),
                }
                match (&a.flags, a.free) {
                    (None, None) => {}
                    (Some(_), Some(0)) => return Err("\"free\" must be at least 1".to_owned()),
                    (Some(_), Some(_)) if a.stride.is_none() || a.count.is_none() => {
                        return Err("a pool needs \"stride\" and \"count\"".to_owned())
                    }
                    (Some(flags), Some(_)) => check_ptr(flags, ids)?,
                    _ => return Err("\"flags\" and \"free\" go together".to_owned()),
                }
                match a.stride {
                    Some(s) if s == 0 || s > MAX_STRIDE => {
                        Err(format!("\"stride\" must be 1 to {MAX_STRIDE}"))
                    }
                    _ => Ok(()),
                }
            }
            Self::Linked(l) => {
                check_object(&l.object, ids)?;
                check_ptr(&l.first, ids)?;
                check_ptr(&l.next, ids)
            }
        }
    }
}

impl RecordField {
    pub(crate) fn ids(&self) -> impl Iterator<Item = &String> {
        self.path.iter().chain(std::iter::once(&self.field))
    }

    pub(crate) fn check(&self, name: &str, ids: &Ids) -> Result<(), String> {
        if !is_valid_field_name(name) {
            return Err(
                "a name is lowercase letters, digits and '_', with at most one '.', and not 'id'"
                    .to_owned(),
            );
        }
        for id in &self.path {
            check_ptr(id, ids)?;
        }
        let ty = field_type(&self.field, ids)?;
        let fits = match self.meaning {
            RecordFieldAs::Value => ty != ValueType::Ptr,
            RecordFieldAs::Flag | RecordFieldAs::Id => is_whole(ty),
            RecordFieldAs::Utf8 => matches!(ty, ValueType::U8 | ValueType::Ptr),
            RecordFieldAs::Utf16 => matches!(ty, ValueType::U16 | ValueType::Ptr),
            RecordFieldAs::StdString => ty == ValueType::U8,
            RecordFieldAs::StdWstring => ty == ValueType::U16,
        };
        if !fits {
            return Err(format!(
                "'{}' is a {} field, which cannot be read as {:?}",
                self.field,
                ty.as_str(),
                self.meaning
            ));
        }
        let number = self.meaning == RecordFieldAs::Value && ty != ValueType::Bool;
        if self.divide == 0 || (self.divide != 1 && (!number || !self.names.is_empty())) {
            return Err("\"divide\" is for plain numbers and at least 1".to_owned());
        }
        if !self.names.is_empty() && !(number && is_whole(ty)) {
            return Err("\"names\" is for whole numbers".to_owned());
        }
        Ok(())
    }
}

impl RecordBindings {
    /// `true` when the table describes no records.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.residents.is_none() && self.settlements.is_none()
    }

    /// The recipe for `kind`.
    #[must_use]
    pub const fn get(&self, kind: RecordKind) -> Option<&RecordRecipe> {
        match kind {
            RecordKind::Residents => self.residents.as_ref(),
            RecordKind::Settlements => self.settlements.as_ref(),
        }
    }

    fn slot(&mut self, kind: RecordKind) -> &mut Option<RecordRecipe> {
        match kind {
            RecordKind::Residents => &mut self.residents,
            RecordKind::Settlements => &mut self.settlements,
        }
    }

    /// Checks everything against the table's IDs. The error names the first bad part.
    ///
    /// # Errors
    /// The key and the reason.
    pub fn validate(&self, ids: &Ids) -> Result<(), String> {
        match self.clone().prune(|r| r.check(ids), |f, n| f.check(n, ids)) {
            dropped if dropped.is_empty() => Ok(()),
            dropped => {
                let (key, why) = dropped.into_iter().next().expect("not empty");
                Err(format!("records.{key}: {why}"))
            }
        }
    }

    /// Removes what the two checks refuse and returns it with the reasons. A bad list or
    /// ID takes the whole kind with it, a bad field only itself.
    fn prune(
        &mut self,
        kind_ok: impl Fn(&RecordRecipe) -> Result<(), String>,
        field_ok: impl Fn(&RecordField, &str) -> Result<(), String>,
    ) -> BTreeMap<String, String> {
        let mut dropped = BTreeMap::new();
        for kind in RecordKind::ALL {
            let slot = self.slot(kind);
            let Some(recipe) = slot else { continue };
            if let Err(why) = kind_ok(recipe) {
                dropped.insert(kind.as_str().to_owned(), why);
                *slot = None;
                continue;
            }
            let groups: BTreeSet<String> = recipe
                .fields
                .keys()
                .filter_map(|n| n.split_once('.').map(|(group, _)| group.to_owned()))
                .collect();
            recipe.fields.retain(|name, field| {
                let check = if groups.contains(name) {
                    Err("is also the first part of another name".to_owned())
                } else {
                    field_ok(field, name)
                };
                match check {
                    Ok(()) => true,
                    Err(why) => {
                        dropped.insert(format!("{}.{name}", kind.as_str()), why);
                        false
                    }
                }
            });
        }
        dropped
    }

    /// Reads the block the way an installed runtime must: what this build cannot read or
    /// use is left out, with the reason under its key.
    pub(crate) fn from_value_tolerant(
        value: &Value,
        ids: &Ids,
    ) -> (Self, BTreeMap<String, String>) {
        let mut this = Self::default();
        let mut dropped = BTreeMap::new();
        if !value.is_object() {
            dropped.insert("records".to_owned(), "not a JSON object".to_owned());
        }
        for kind in RecordKind::ALL {
            let Some(raw) = value.get(kind.as_str()).filter(|v| !v.is_null()) else {
                continue;
            };
            let mut raw = raw.clone();
            // One field from a newer FableExt must not take the kind with it.
            if let Some(fields) = raw.get_mut("fields").and_then(Value::as_object_mut) {
                fields.retain(|name, field| {
                    match serde_json::from_value::<RecordField>(field.clone()) {
                        Ok(_) => true,
                        Err(e) => {
                            dropped.insert(format!("{}.{name}", kind.as_str()), e.to_string());
                            false
                        }
                    }
                });
            }
            match serde_json::from_value(raw) {
                Ok(recipe) => *this.slot(kind) = Some(recipe),
                Err(e) => {
                    dropped.insert(kind.as_str().to_owned(), e.to_string());
                }
            }
        }
        dropped.extend(this.prune(|r| r.check(ids), |f, n| f.check(n, ids)));
        (this, dropped)
    }
}

impl RecordRecipe {
    fn check(&self, ids: &Ids) -> Result<(), String> {
        self.list.check(ids)?;
        check_whole(&self.id, ids)
    }
}

/// [`WorldRecords`] made of the ID table's `records` block, for what resolved on the
/// running build.
pub struct TableRecords {
    /// Weak for the same reason as in [`crate::TableGameplay`].
    addressing: Weak<dyn Addressing>,
    bindings: RecordBindings,
    off: BTreeMap<String, String>,
}

impl std::fmt::Debug for TableRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableRecords")
            .field("bindings", &self.bindings)
            .field("off", &self.off)
            .finish_non_exhaustive()
    }
}

fn unavailable(kind: RecordKind, reason: String) -> BridgeError {
    BridgeError::GameplayUnavailable {
        feature: kind.as_str(),
        reason,
    }
}

fn int(addr: &dyn Addressing, object: u64, id: &str) -> Result<i64, String> {
    match read_field(addr, object, id)? {
        FieldValue::Int(i) => Ok(i),
        other => Err(format!("'{id}' holds {other} instead of a whole number")),
    }
}

/// The ID in `field` of `object`. A 32-bit field is read without its sign, because IDs are
/// often hashes.
fn id_of(addr: &dyn Addressing, object: u64, field: &str) -> Result<u64, String> {
    let raw = int(addr, object, field)? as u64;
    Ok(match addr.field(field)?.value_type.size() {
        8 => raw,
        size => raw & ((1 << (size * 8)) - 1),
    })
}

fn pointer_at(memory: &dyn MemoryAccess, at: u64) -> Result<u64, String> {
    let mut raw = [0u8; 8];
    memory.read(at, &mut raw)?;
    Ok(u64::from_le_bytes(raw))
}

/// Reads up to `max` units of text at `at`, stopping at a zero.
fn text_at(
    memory: &dyn MemoryAccess,
    mut at: u64,
    wide: bool,
    max: usize,
) -> Result<String, String> {
    let unit = if wide { 2 } else { 1 };
    let mut bytes: Vec<u8> = Vec::new();
    let is_end = |unit: &[u8]| unit.iter().all(|b| *b == 0);
    while bytes.len() < max * unit && !bytes.chunks_exact(unit).any(is_end) {
        // Never crosses a 64-byte line, so text at the end of a page stays readable.
        let step = (64 - (at % 64) as usize).min(max * unit - bytes.len());
        let mut chunk = [0u8; 64];
        memory.read(at, &mut chunk[..step])?;
        bytes.extend_from_slice(&chunk[..step]);
        at = at
            .checked_add(step as u64)
            .ok_or("the text runs past the end of memory")?;
    }
    let len = bytes
        .chunks_exact(unit)
        .position(is_end)
        .map_or(bytes.len(), |units| units * unit);
    Ok(if wide {
        let (pairs, _) = bytes[..len].as_chunks::<2>();
        let units: Vec<u16> = pairs.iter().map(|b| u16::from_le_bytes(*b)).collect();
        String::from_utf16_lossy(&units)
    } else {
        String::from_utf8_lossy(&bytes[..len]).into_owned()
    })
}

/// Reads a `std::string` or `std::wstring`: 16 bytes that hold the text or a pointer to it,
/// then its length, then its capacity. The text is in place while the capacity fits there.
fn std_text(memory: &dyn MemoryAccess, at: u64, wide: bool) -> Result<String, String> {
    let past_end = || "the text runs past the end of memory".to_owned();
    let len = pointer_at(memory, at.checked_add(16).ok_or_else(past_end)?)?;
    let capacity = pointer_at(memory, at.checked_add(24).ok_or_else(past_end)?)?;
    if len > capacity {
        return Err(format!(
            "this is not a string: length {len} is above capacity {capacity}"
        ));
    }
    let in_place = if wide { 8 } else { 16 };
    let start = if capacity < in_place {
        at
    } else {
        pointer_at(memory, at)?
    };
    let max = usize::try_from(len).map_or(MAX_RECORD_TEXT, |l| l.min(MAX_RECORD_TEXT));
    text_at(memory, start, wide, max)
}

/// Addresses of every record in `list`.
fn walk(addr: &dyn Addressing, list: &RecordList) -> Result<Vec<u64>, String> {
    let memory = addr
        .memory()
        .ok_or("game memory is not accessible in this runtime")?;
    let too_many = |id: &str, n: &dyn std::fmt::Display| {
        format!("'{id}' gives a list of {n} entries, which cannot be right")
    };
    match list {
        RecordList::Array(a) => {
            let owner = follow_object(addr, &a.object)?;
            let items = int(addr, owner, &a.items)? as u64;
            let stride = u64::from(a.stride.unwrap_or(8));
            let (from, count) = match (&a.count, &a.end) {
                (Some(id), _) => (id, int(addr, owner, id)?),
                (None, Some(id)) => {
                    let end = int(addr, owner, id)? as u64;
                    let bytes = end
                        .checked_sub(items)
                        .filter(|b| b % stride == 0)
                        .ok_or_else(|| {
                            format!("'{id}' does not lie a whole number of entries after the start")
                        })?;
                    (id, i64::try_from(bytes / stride).unwrap_or(i64::MAX))
                }
                (None, None) => return Err("the list has no \"count\" and no \"end\"".to_owned()),
            };
            let count = usize::try_from(count)
                .ok()
                .filter(|n| *n <= MAX_RECORDS)
                .ok_or_else(|| too_many(from, &count))?;
            if count == 0 {
                return Ok(Vec::new());
            }
            if items == 0 {
                return Err(format!("'{}' is empty although the list is not", a.items));
            }
            let at = |i: usize| {
                items
                    .checked_add(i as u64 * stride)
                    .ok_or_else(|| "the list runs past the end of memory".to_owned())
            };
            // Which places of a pool are free.
            let mut flags = vec![0u8; if a.flags.is_some() { count } else { 0 }];
            if let Some(id) = &a.flags {
                let row = int(addr, owner, id)? as u64;
                memory
                    .read(row, &mut flags)
                    .map_err(|e| format!("'{id}' does not lead to {count} bytes: {e}"))?;
            }
            let free = a.free.unwrap_or_default();
            let mut out = Vec::with_capacity(count);
            for i in 0..count {
                if flags.get(i).is_some_and(|flag| flag & free != 0) {
                    continue;
                }
                let entry = at(i)?;
                out.push(if a.stride.is_some() {
                    entry
                } else {
                    pointer_at(memory.as_ref(), entry)?
                });
            }
            // A slot without a record.
            out.retain(|record| *record != 0);
            Ok(out)
        }
        RecordList::Linked(l) => {
            let owner = follow_object(addr, &l.object)?;
            let first = int(addr, owner, &l.first)? as u64;
            let mut out = Vec::new();
            let mut at = first;
            while at != 0 {
                if out.len() == MAX_RECORDS {
                    return Err(too_many(&l.next, &format!("more than {MAX_RECORDS}")));
                }
                out.push(at);
                at = int(addr, at, &l.next)? as u64;
                // A ring ends where it began.
                if at == first {
                    break;
                }
            }
            Ok(out)
        }
    }
}

/// Reads one value of the record at `record`.
pub(crate) fn value_of(
    addr: &dyn Addressing,
    record: u64,
    recipe: &RecordField,
) -> Result<RecordValue, String> {
    let mut object = record;
    for id in &recipe.path {
        object = int(addr, object, id)? as u64;
        if object == 0 {
            return Err(format!("'{id}' is empty"));
        }
    }
    let id = &recipe.field;
    let text = |wide: bool, std: bool| -> Result<RecordValue, String> {
        let memory = addr
            .memory()
            .ok_or("game memory is not accessible in this runtime")?;
        let field = addr.field(id)?;
        let mut at = object
            .checked_add(u64::from(field.offset))
            .ok_or("the field lies past the end of memory")?;
        if std {
            return std_text(memory.as_ref(), at, wide).map(RecordValue::Text);
        }
        if field.value_type == ValueType::Ptr {
            at = pointer_at(memory.as_ref(), at)?;
            if at == 0 {
                return Err(format!("'{id}' is empty"));
            }
        }
        text_at(memory.as_ref(), at, wide, MAX_RECORD_TEXT).map(RecordValue::Text)
    };
    match recipe.meaning {
        RecordFieldAs::Utf8 => text(false, false),
        RecordFieldAs::Utf16 => text(true, false),
        RecordFieldAs::StdString => text(false, true),
        RecordFieldAs::StdWstring => text(true, true),
        RecordFieldAs::Id => id_of(addr, object, id).map(|n| RecordValue::Text(n.to_string())),
        RecordFieldAs::Flag => int(addr, object, id).map(|n| RecordValue::Bool(n != 0)),
        RecordFieldAs::Value => match read_field(addr, object, id)? {
            FieldValue::Bool(b) => Ok(RecordValue::Bool(b)),
            FieldValue::Int(n) if !recipe.names.is_empty() => Ok(RecordValue::Text(
                recipe
                    .names
                    .get(&n)
                    .cloned()
                    .unwrap_or_else(|| n.to_string()),
            )),
            FieldValue::Int(n) if recipe.divide == 1 => Ok(RecordValue::Int(n)),
            FieldValue::Int(n) => Ok(RecordValue::Float(n as f64 / f64::from(recipe.divide))),
            FieldValue::Float(f) if f.is_finite() => {
                Ok(RecordValue::Float(f / f64::from(recipe.divide)))
            }
            FieldValue::Float(f) => Err(format!("'{id}' holds {f}")),
        },
    }
}

impl TableRecords {
    /// Keeps the parts of `bindings` (already validated) that can work on the running
    /// build. Returns `None` when no kind is left, and in either case the parts that are
    /// off (`residents`, `residents.name`), each with the reason.
    #[must_use]
    pub fn new(
        addressing: &Arc<dyn Addressing>,
        mut bindings: RecordBindings,
    ) -> (Option<Self>, BTreeMap<String, String>) {
        let resolved = |ids: Vec<&String>| {
            ids.into_iter().try_for_each(|id| {
                addressing
                    .is_resolved(id)
                    .map_err(|why| format!("'{id}' is not available on this build: {why}"))
            })
        };
        let off = bindings.prune(
            |r| resolved(r.list.ids().into_iter().chain([&r.id]).collect()),
            |f, _| resolved(f.ids().collect()),
        );
        let this = Self {
            addressing: Arc::downgrade(addressing),
            bindings,
            off: off.clone(),
        };
        ((!this.bindings.is_empty()).then_some(this), off)
    }

    fn recipe(&self, kind: RecordKind) -> BridgeResult<&RecordRecipe> {
        self.bindings.get(kind).ok_or_else(|| {
            let why = self.off.get(kind.as_str()).cloned();
            unavailable(
                kind,
                why.unwrap_or_else(|| "not mapped for this game build yet".to_owned()),
            )
        })
    }

    /// Every record of `kind` that matches `filter`, or just the one with the ID `only`.
    fn read(
        &self,
        kind: RecordKind,
        only: Option<u64>,
        filter: &BTreeMap<String, RecordValue>,
    ) -> BridgeResult<Vec<WorldRecord>> {
        let recipe = self.recipe(kind)?;
        validate_record_filter(kind, |n| recipe.fields.contains_key(n), filter.keys())?;
        let addr = self
            .addressing
            .upgrade()
            .ok_or_else(|| unavailable(kind, "FableExt is shutting down".to_owned()))?;
        let addr = addr.as_ref();
        let fail = |why| unavailable(kind, why);

        let mut seen = BTreeSet::new();
        let mut out = Vec::new();
        for at in walk(addr, &recipe.list).map_err(fail)? {
            let id = id_of(addr, at, &recipe.id).map_err(fail)?;
            if recipe.empty_id == Some(id) {
                continue;
            }
            if !seen.insert(id) {
                return Err(fail(format!(
                    "two {} have the ID {id}, so '{}' or the list is mapped wrong",
                    kind.as_str(),
                    recipe.id
                )));
            }
            if only.is_some_and(|only| only != id) {
                continue;
            }
            // The filter first: most records then cost one read.
            let wanted = filter.iter().all(|(name, want)| {
                value_of(addr, at, &recipe.fields[name]).is_ok_and(|v| v.matches(want))
            });
            if !wanted {
                continue;
            }
            // A value that cannot be read is left out: a resident without a home has none.
            let fields = recipe
                .fields
                .iter()
                .filter_map(|(name, f)| Some((name.clone(), value_of(addr, at, f).ok()?)))
                .collect();
            out.push(WorldRecord {
                id: id.to_string(),
                fields,
            });
        }
        Ok(out)
    }
}

impl WorldRecords for TableRecords {
    fn supports(&self, kind: RecordKind) -> bool {
        self.bindings.get(kind).is_some()
    }

    fn fields(&self, kind: RecordKind) -> Vec<String> {
        self.bindings
            .get(kind)
            .map(|r| r.fields.keys().cloned().collect())
            .unwrap_or_default()
    }

    fn records(
        &self,
        kind: RecordKind,
        filter: &BTreeMap<String, RecordValue>,
    ) -> BridgeResult<Vec<WorldRecord>> {
        self.read(kind, None, filter)
    }

    fn record(&self, kind: RecordKind, id: &str) -> BridgeResult<Option<WorldRecord>> {
        // Only the way IDs are written counts, so "007" is not "7".
        let Some(only) = id.parse::<u64>().ok().filter(|n| n.to_string() == id) else {
            self.recipe(kind)?;
            return Ok(None);
        };
        Ok(self.read(kind, Some(only), &BTreeMap::new())?.pop())
    }
}
