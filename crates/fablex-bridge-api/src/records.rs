//! Read-only records of the game world: its residents and its settlements.
//!
//! A record is one resident or one settlement, with the game's own ID and whichever named
//! values are mapped on the running build (a name, a home, an opinion of the player, ...).
//! Which values exist depends on the build, so mods ask with [`WorldRecords::fields`].

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::error::{BridgeError, BridgeResult};

/// A kind of record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RecordKind {
    /// The people who live in the world.
    Residents,
    /// Towns and villages.
    Settlements,
}

impl RecordKind {
    /// Every kind.
    pub const ALL: [Self; 2] = [Self::Residents, Self::Settlements];

    /// The name in Lua (`fablex.<name>`) and in the ID table (`records.<name>`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Residents => "residents",
            Self::Settlements => "settlements",
        }
    }
}

/// One value of a record.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RecordValue {
    /// Yes or no.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// Any other number.
    Float(f64),
    /// Text, or the ID of another record.
    Text(String),
}

impl RecordValue {
    /// `true` when both are the same value. A whole number equals the same number as a float.
    #[must_use]
    pub fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Int(i), Self::Float(f)) | (Self::Float(f), Self::Int(i)) => *i as f64 == *f,
            _ => self == other,
        }
    }
}

/// One resident or settlement, as it was when it was read.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WorldRecord {
    /// The game's own ID, in decimal.
    pub id: String,
    /// The mapped values that could be read. A name with a dot, such as
    /// `reputation.generous`, belongs to a group.
    pub fields: BTreeMap<String, RecordValue>,
}

/// Reads residents and settlements from the running game.
pub trait WorldRecords: Send + Sync {
    /// `true` when records of `kind` can be read on this build. A save may still not be loaded.
    fn supports(&self, kind: RecordKind) -> bool;

    /// Names of the values `kind` can have on this build, sorted.
    fn fields(&self, kind: RecordKind) -> Vec<String>;

    /// Every record of `kind` whose values equal all of `filter`. An empty filter matches all.
    ///
    /// # Errors
    /// [`BridgeError::GameplayUnavailable`] when the kind is not mapped or no save is loaded;
    /// [`BridgeError::InvalidArgument`] when `filter` names a value this build does not have.
    fn records(
        &self,
        kind: RecordKind,
        filter: &BTreeMap<String, RecordValue>,
    ) -> BridgeResult<Vec<WorldRecord>>;

    /// The record with this ID, or `None` when there is none.
    ///
    /// # Errors
    /// As for [`Self::records`].
    fn record(&self, kind: RecordKind, id: &str) -> BridgeResult<Option<WorldRecord>>;
}

/// Refuses a filter that names a value `known` does not have.
///
/// # Errors
/// [`BridgeError::InvalidArgument`] naming the first unknown value.
pub fn validate_record_filter<'a>(
    kind: RecordKind,
    known: impl Fn(&str) -> bool,
    mut names: impl Iterator<Item = &'a String>,
) -> BridgeResult<()> {
    match names.find(|name| !known(name)) {
        None => Ok(()),
        Some(name) => Err(BridgeError::InvalidArgument {
            param: "filter",
            reason: format!("{} have no '{name}' on this game build", kind.as_str()),
        }),
    }
}

/// [`WorldRecords`] kept in memory, for tests and the mock game.
#[derive(Debug, Clone, Default)]
pub struct InMemoryWorldRecords {
    records: BTreeMap<RecordKind, Vec<WorldRecord>>,
}

impl InMemoryWorldRecords {
    /// Starts with no kind at all.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Two made-up settlements with three made-up residents.
    #[must_use]
    pub fn example() -> Self {
        fn text(s: &str) -> RecordValue {
            RecordValue::Text(s.to_owned())
        }
        fn record(id: &str, fields: Vec<(&str, RecordValue)>) -> WorldRecord {
            WorldRecord {
                id: id.to_owned(),
                fields: fields
                    .into_iter()
                    .map(|(name, value)| (name.to_owned(), value))
                    .collect(),
            }
        }
        let resident = |id, name, job, settlement, opinion| {
            record(
                id,
                vec![
                    ("name", text(name)),
                    ("job", text(job)),
                    ("settlement", text(settlement)),
                    ("opinion", RecordValue::Float(opinion)),
                    ("alive", RecordValue::Bool(true)),
                ],
            )
        };
        let settlement = |id, name, generous, feared| {
            record(
                id,
                vec![
                    ("name", text(name)),
                    ("reputation.generous", RecordValue::Float(generous)),
                    ("reputation.feared", RecordValue::Float(feared)),
                ],
            )
        };
        Self::new()
            .with(
                RecordKind::Residents,
                vec![
                    resident("101", "Mock Baker", "baker", "1", 10.0),
                    resident("102", "Mock Smith", "blacksmith", "1", -5.0),
                    resident("103", "Mock Farmer", "farmer", "2", 0.0),
                ],
            )
            .with(
                RecordKind::Settlements,
                vec![
                    settlement("1", "Mock Town", 25.0, 0.0),
                    settlement("2", "Mock Village", 0.0, 40.0),
                ],
            )
    }

    /// Replaces the records of `kind`, which switches the kind on.
    #[must_use]
    pub fn with(mut self, kind: RecordKind, records: Vec<WorldRecord>) -> Self {
        self.records.insert(kind, records);
        self
    }

    fn of(&self, kind: RecordKind) -> BridgeResult<&Vec<WorldRecord>> {
        self.records
            .get(&kind)
            .ok_or_else(|| BridgeError::GameplayUnavailable {
                feature: kind.as_str(),
                reason: "not mapped for this game build yet".to_owned(),
            })
    }
}

impl WorldRecords for InMemoryWorldRecords {
    fn supports(&self, kind: RecordKind) -> bool {
        self.records.contains_key(&kind)
    }

    fn fields(&self, kind: RecordKind) -> Vec<String> {
        let names: std::collections::BTreeSet<&String> = self
            .records
            .get(&kind)
            .into_iter()
            .flatten()
            .flat_map(|r| r.fields.keys())
            .collect();
        names.into_iter().cloned().collect()
    }

    fn records(
        &self,
        kind: RecordKind,
        filter: &BTreeMap<String, RecordValue>,
    ) -> BridgeResult<Vec<WorldRecord>> {
        let records = self.of(kind)?;
        let known = self.fields(kind);
        validate_record_filter(kind, |n| known.iter().any(|k| k == n), filter.keys())?;
        Ok(records
            .iter()
            .filter(|r| {
                filter
                    .iter()
                    .all(|(name, want)| r.fields.get(name).is_some_and(|v| v.matches(want)))
            })
            .cloned()
            .collect())
    }

    fn record(&self, kind: RecordKind, id: &str) -> BridgeResult<Option<WorldRecord>> {
        Ok(self.of(kind)?.iter().find(|r| r.id == id).cloned())
    }
}
