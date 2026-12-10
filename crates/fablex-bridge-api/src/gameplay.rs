//! Launch-scoped gameplay surface for cheat-style mods: player health, outgoing
//! damage, god mode, inventory items, and numeric stats, all addressed by
//! **namespaced string IDs**.
//!
//! This module is deliberately separate from the parked `0.x-experimental` RPG
//! domains: it is the narrow set of calls day-one cheat mods need, and nothing else.
//!
//! # Why string IDs, and what "placeholder" means
//!
//! Mods never see the engine's numeric item or stat identifiers. They name things
//! with stable strings such as `"fable:health_potion"` or `"fable:strength"`, and a
//! lookup table translates each string into the raw numeric ID the engine uses:
//!
//! ```text
//! Lua mod            ID table                    engine
//! "fable:gold"  -->  ("fable:gold", raw 0x..) --> add_item(raw, count)
//! ```
//!
//! Until the real game build has been mapped, that table is
//! [`PLACEHOLDER_ITEM_IDS`] / [`PLACEHOLDER_STAT_IDS`]: every raw number in it is
//! **invented** (a fake `0xF1xx_xxxx` / `0xF2xx_xxxx` range) and corresponds to
//! nothing in any game binary. Once the build is mapped, only the numbers (and the
//! table's storage, which moves to the address-library ID table) change. A mod that
//! spawns `"fable:health_potion"` today keeps working unchanged, because the string
//! is the contract and the number is an implementation detail.
//!
//! The placeholder *names* are generic RPG archetypes chosen so scripts and tests
//! have something to refer to. A name is only guaranteed to survive mapping if the
//! real game has a matching concept; names without one will be dropped from the
//! table and report [`BridgeError::UnknownGameplayId`]. Mods should therefore
//! discover IDs through [`GameplayBridge::known_item_ids`] /
//! [`GameplayBridge::known_stat_ids`] rather than assume a name exists.
//!
//! # Availability
//!
//! [`crate::EngineBridge::query_gameplay`] returns `None` until an implementation
//! backed by mapped engine functions exists. An implementation may also be partly
//! mapped, in which case individual methods return
//! [`BridgeError::GameplayUnavailable`].

use std::collections::BTreeMap;
use std::sync::Mutex;

use crate::error::{BridgeError, BridgeResult};

/// Namespace reserved for IDs that refer to base-game content.
pub const BASE_GAME_NAMESPACE: &str = "fable";

/// Maximum byte length of a full `<namespace>:<name>` gameplay ID.
pub const MAX_GAMEPLAY_ID_BYTES: usize = 128;

/// Largest accepted health or max-health value.
pub const MAX_HEALTH_VALUE: f64 = 1.0e9;

/// Largest accepted outgoing damage multiplier (`0.0` disables player damage).
pub const MAX_DAMAGE_MULTIPLIER: f64 = 1000.0;

/// Largest number of items a single add or remove call may move.
pub const MAX_ITEM_COUNT_PER_CALL: u32 = 9_999;

/// Largest quantity of one item the inventory holds; adds saturate at this value.
pub const MAX_ITEM_STACK: u32 = 999_999;

/// Largest accepted magnitude for a stat value (stats may be negative).
pub const MAX_STAT_MAGNITUDE: f64 = 1.0e9;

/// Which ID table a namespaced gameplay ID is looked up in.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum GameplayIdKind {
    /// Inventory item IDs.
    Item,
    /// Player stat IDs.
    Stat,
}

impl GameplayIdKind {
    /// Lowercase name used in error messages (`"item"` or `"stat"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Item => "item",
            Self::Stat => "stat",
        }
    }
}

/// One row of a gameplay ID table: a stable namespaced string and the raw numeric
/// identifier the engine uses for it on the active build.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GameplayIdEntry {
    /// Stable namespaced ID mods use, such as `"fable:health_potion"`.
    pub id: &'static str,
    /// Raw engine identifier for the active build. In the placeholder tables this
    /// number is invented and maps to nothing real.
    pub raw: u32,
}

/// **PLACEHOLDER** item ID table. Every `raw` value is invented; none comes from a
/// game build. Replaced by the mapped ID table once the real build is available.
pub const PLACEHOLDER_ITEM_IDS: &[GameplayIdEntry] = &[
    GameplayIdEntry {
        id: "fable:gold",
        raw: 0xF100_0001,
    },
    GameplayIdEntry {
        id: "fable:health_potion",
        raw: 0xF100_0002,
    },
    GameplayIdEntry {
        id: "fable:will_potion",
        raw: 0xF100_0003,
    },
    GameplayIdEntry {
        id: "fable:iron_sword",
        raw: 0xF100_0004,
    },
    GameplayIdEntry {
        id: "fable:wooden_bow",
        raw: 0xF100_0005,
    },
    GameplayIdEntry {
        id: "fable:leather_armor",
        raw: 0xF100_0006,
    },
    GameplayIdEntry {
        id: "fable:lockpick",
        raw: 0xF100_0007,
    },
];

/// **PLACEHOLDER** stat ID table. Every `raw` value is invented; none comes from a
/// game build. Replaced by the mapped ID table once the real build is available.
pub const PLACEHOLDER_STAT_IDS: &[GameplayIdEntry] = &[
    GameplayIdEntry {
        id: "fable:strength",
        raw: 0xF200_0001,
    },
    GameplayIdEntry {
        id: "fable:skill",
        raw: 0xF200_0002,
    },
    GameplayIdEntry {
        id: "fable:will",
        raw: 0xF200_0003,
    },
    GameplayIdEntry {
        id: "fable:experience",
        raw: 0xF200_0004,
    },
    GameplayIdEntry {
        id: "fable:renown",
        raw: 0xF200_0005,
    },
];

fn invalid(param: &'static str, reason: String) -> BridgeError {
    BridgeError::InvalidArgument { param, reason }
}

/// Validates the syntax of a `<namespace>:<name>` gameplay ID.
///
/// The namespace is `fable` for base-game content or a mod ID for mod-added
/// content: lowercase ASCII letters, digits, `_` and `-`, starting with a letter or
/// digit. The name additionally allows `.` and `/`. The whole ID is at most
/// [`MAX_GAMEPLAY_ID_BYTES`] bytes. This checks syntax only; whether the ID exists
/// is decided by the bridge's ID table.
pub fn validate_gameplay_id(param: &'static str, id: &str) -> BridgeResult<()> {
    let fail = |why: &str| {
        Err(invalid(
            param,
            format!("'{id}' is not a valid ID: {why} (expected '<namespace>:<name>', e.g. 'fable:health_potion')"),
        ))
    };
    if id.len() > MAX_GAMEPLAY_ID_BYTES {
        return Err(invalid(
            param,
            format!("ID is longer than {MAX_GAMEPLAY_ID_BYTES} bytes"),
        ));
    }
    let Some((namespace, name)) = id.split_once(':') else {
        return fail("missing ':' namespace separator");
    };
    let starts_ok = |s: &str| {
        s.bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
    };
    let base_char = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'-';
    if !starts_ok(namespace) || !namespace.bytes().all(base_char) {
        return fail("namespace must be lowercase letters, digits, '_' or '-', starting with a letter or digit");
    }
    if !starts_ok(name) || !name.bytes().all(|b| base_char(b) || b == b'.' || b == b'/') {
        return fail("name must be lowercase letters, digits, '_', '-', '.' or '/', starting with a letter or digit");
    }
    Ok(())
}

fn validate_range(param: &'static str, value: f64, min: f64, max: f64) -> BridgeResult<f64> {
    if !value.is_finite() {
        return Err(invalid(
            param,
            format!("must be a finite number (got {value})"),
        ));
    }
    if value < min || value > max {
        return Err(invalid(
            param,
            format!("must be between {min} and {max} (got {value})"),
        ));
    }
    Ok(value)
}

/// Validates a current-health value: finite and within `0.0..=`[`MAX_HEALTH_VALUE`].
pub fn validate_health(value: f64) -> BridgeResult<f64> {
    validate_range("health", value, 0.0, MAX_HEALTH_VALUE)
}

/// Validates a max-health value: finite, greater than zero, at most [`MAX_HEALTH_VALUE`].
pub fn validate_max_health(value: f64) -> BridgeResult<f64> {
    let value = validate_range("max_health", value, 0.0, MAX_HEALTH_VALUE)?;
    if value <= 0.0 {
        return Err(invalid(
            "max_health",
            "must be greater than 0 (got 0)".to_owned(),
        ));
    }
    Ok(value)
}

/// Validates an outgoing damage multiplier: finite and within
/// `0.0..=`[`MAX_DAMAGE_MULTIPLIER`].
pub fn validate_damage_multiplier(value: f64) -> BridgeResult<f64> {
    validate_range("multiplier", value, 0.0, MAX_DAMAGE_MULTIPLIER)
}

/// Validates a stat value: finite and within `±`[`MAX_STAT_MAGNITUDE`].
pub fn validate_stat_value(value: f64) -> BridgeResult<f64> {
    validate_range("value", value, -MAX_STAT_MAGNITUDE, MAX_STAT_MAGNITUDE)
}

/// Validates a per-call item count: within `1..=`[`MAX_ITEM_COUNT_PER_CALL`].
pub fn validate_item_count(count: u32) -> BridgeResult<u32> {
    if count == 0 || count > MAX_ITEM_COUNT_PER_CALL {
        return Err(invalid(
            "count",
            format!("must be between 1 and {MAX_ITEM_COUNT_PER_CALL} (got {count})"),
        ));
    }
    Ok(count)
}

/// Narrow gameplay contract behind the `fablex.player`, `fablex.inventory` and
/// `fablex.stats` Lua tables.
///
/// The live implementation will call engine functions located through the address
/// library; [`InMemoryGameplayBridge`] is the reference implementation used by
/// tests. Every method acts on the local player.
///
/// Implementations must reject arguments the `validate_*` functions in this module
/// reject, and must resolve `item_id` / `stat_id` through their ID table, returning
/// [`BridgeError::UnknownGameplayId`] for IDs the table does not contain. A method
/// whose engine function is not mapped on the active build returns
/// [`BridgeError::GameplayUnavailable`].
pub trait GameplayBridge: Send + Sync {
    /// Returns the player's current health.
    fn player_health(&self) -> BridgeResult<f64>;

    /// Sets the player's current health, clamped to max health, and returns the
    /// value actually applied.
    fn set_player_health(&self, health: f64) -> BridgeResult<f64>;

    /// Returns the player's maximum health.
    fn player_max_health(&self) -> BridgeResult<f64>;

    /// Sets the player's maximum health. Current health is lowered to the new
    /// maximum if it exceeds it, and is otherwise left unchanged.
    fn set_player_max_health(&self, max_health: f64) -> BridgeResult<()>;

    /// Returns the multiplier applied to damage the player deals (`1.0` = normal).
    fn damage_multiplier(&self) -> BridgeResult<f64>;

    /// Sets the multiplier applied to damage the player deals.
    fn set_damage_multiplier(&self, multiplier: f64) -> BridgeResult<()>;

    /// Returns whether the player currently ignores incoming damage.
    fn god_mode(&self) -> BridgeResult<bool>;

    /// Enables or disables ignoring of incoming damage for the player.
    fn set_god_mode(&self, enabled: bool) -> BridgeResult<()>;

    /// Adds `count` of `item_id` to the player's inventory and returns the new
    /// quantity held, which saturates at [`MAX_ITEM_STACK`].
    fn add_item(&self, item_id: &str, count: u32) -> BridgeResult<u32>;

    /// Removes up to `count` of `item_id` from the player's inventory and returns
    /// how many were actually removed (fewer than `count` if the player held fewer).
    fn remove_item(&self, item_id: &str, count: u32) -> BridgeResult<u32>;

    /// Returns how many of `item_id` the player holds.
    fn item_count(&self, item_id: &str) -> BridgeResult<u32>;

    /// Returns every item ID the active ID table knows, sorted ascending.
    fn known_item_ids(&self) -> Vec<String>;

    /// Returns the current value of `stat_id`.
    fn stat(&self, stat_id: &str) -> BridgeResult<f64>;

    /// Sets `stat_id` to `value`.
    fn set_stat(&self, stat_id: &str, value: f64) -> BridgeResult<()>;

    /// Returns every stat ID the active ID table knows, sorted ascending.
    fn known_stat_ids(&self) -> Vec<String>;
}

#[derive(Debug)]
struct GameplayState {
    health: f64,
    max_health: f64,
    damage_multiplier: f64,
    god_mode: bool,
    /// Keyed by raw engine ID, never by string, to exercise the ID indirection.
    items: BTreeMap<u32, u32>,
    stats: BTreeMap<u32, f64>,
}

/// Deterministic in-memory [`GameplayBridge`] for tests and headless development.
///
/// It simulates nothing beyond storing values: the player starts at `100 / 100`
/// health with a `1.0` damage multiplier, god mode off, an empty inventory and all
/// stats at `0`. State is stored against raw numeric IDs resolved through the ID
/// tables it was built with, exactly as a live implementation would.
#[derive(Debug)]
pub struct InMemoryGameplayBridge {
    item_ids: BTreeMap<String, u32>,
    stat_ids: BTreeMap<String, u32>,
    state: Mutex<GameplayState>,
}

impl Default for InMemoryGameplayBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl InMemoryGameplayBridge {
    /// Creates a bridge backed by [`PLACEHOLDER_ITEM_IDS`] and [`PLACEHOLDER_STAT_IDS`].
    #[must_use]
    pub fn new() -> Self {
        Self::with_id_tables(PLACEHOLDER_ITEM_IDS, PLACEHOLDER_STAT_IDS)
    }

    /// Creates a bridge backed by caller-supplied ID tables, as a mapped build would
    /// supply. Later rows win when a string ID is repeated.
    #[must_use]
    pub fn with_id_tables(items: &[GameplayIdEntry], stats: &[GameplayIdEntry]) -> Self {
        let index = |rows: &[GameplayIdEntry]| {
            rows.iter()
                .map(|row| (row.id.to_owned(), row.raw))
                .collect::<BTreeMap<_, _>>()
        };
        Self {
            item_ids: index(items),
            stat_ids: index(stats),
            state: Mutex::new(GameplayState {
                health: 100.0,
                max_health: 100.0,
                damage_multiplier: 1.0,
                god_mode: false,
                items: BTreeMap::new(),
                stats: BTreeMap::new(),
            }),
        }
    }

    /// Returns the raw engine ID `id` resolves to in this bridge's ID table.
    #[must_use]
    pub fn resolve_raw_id(&self, kind: GameplayIdKind, id: &str) -> Option<u32> {
        match kind {
            GameplayIdKind::Item => self.item_ids.get(id).copied(),
            GameplayIdKind::Stat => self.stat_ids.get(id).copied(),
        }
    }

    /// Snapshot of held item quantities keyed by raw engine ID (zero rows omitted).
    #[must_use]
    pub fn items_by_raw_id(&self) -> BTreeMap<u32, u32> {
        self.lock().items.clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, GameplayState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn resolve(&self, kind: GameplayIdKind, param: &'static str, id: &str) -> BridgeResult<u32> {
        validate_gameplay_id(param, id)?;
        self.resolve_raw_id(kind, id)
            .ok_or_else(|| BridgeError::UnknownGameplayId {
                kind: kind.as_str(),
                id: id.to_owned(),
            })
    }
}

impl GameplayBridge for InMemoryGameplayBridge {
    fn player_health(&self) -> BridgeResult<f64> {
        Ok(self.lock().health)
    }

    fn set_player_health(&self, health: f64) -> BridgeResult<f64> {
        let health = validate_health(health)?;
        let mut state = self.lock();
        state.health = health.min(state.max_health);
        Ok(state.health)
    }

    fn player_max_health(&self) -> BridgeResult<f64> {
        Ok(self.lock().max_health)
    }

    fn set_player_max_health(&self, max_health: f64) -> BridgeResult<()> {
        let max_health = validate_max_health(max_health)?;
        let mut state = self.lock();
        state.max_health = max_health;
        state.health = state.health.min(max_health);
        Ok(())
    }

    fn damage_multiplier(&self) -> BridgeResult<f64> {
        Ok(self.lock().damage_multiplier)
    }

    fn set_damage_multiplier(&self, multiplier: f64) -> BridgeResult<()> {
        self.lock().damage_multiplier = validate_damage_multiplier(multiplier)?;
        Ok(())
    }

    fn god_mode(&self) -> BridgeResult<bool> {
        Ok(self.lock().god_mode)
    }

    fn set_god_mode(&self, enabled: bool) -> BridgeResult<()> {
        self.lock().god_mode = enabled;
        Ok(())
    }

    fn add_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        let raw = self.resolve(GameplayIdKind::Item, "item_id", item_id)?;
        let count = validate_item_count(count)?;
        let mut state = self.lock();
        let held = state.items.entry(raw).or_insert(0);
        *held = held.saturating_add(count).min(MAX_ITEM_STACK);
        Ok(*held)
    }

    fn remove_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        let raw = self.resolve(GameplayIdKind::Item, "item_id", item_id)?;
        let count = validate_item_count(count)?;
        let mut state = self.lock();
        let held = state.items.get(&raw).copied().unwrap_or(0);
        let removed = held.min(count);
        if held == removed {
            state.items.remove(&raw);
        } else {
            state.items.insert(raw, held - removed);
        }
        Ok(removed)
    }

    fn item_count(&self, item_id: &str) -> BridgeResult<u32> {
        let raw = self.resolve(GameplayIdKind::Item, "item_id", item_id)?;
        Ok(self.lock().items.get(&raw).copied().unwrap_or(0))
    }

    fn known_item_ids(&self) -> Vec<String> {
        self.item_ids.keys().cloned().collect()
    }

    fn stat(&self, stat_id: &str) -> BridgeResult<f64> {
        let raw = self.resolve(GameplayIdKind::Stat, "stat_id", stat_id)?;
        Ok(self.lock().stats.get(&raw).copied().unwrap_or(0.0))
    }

    fn set_stat(&self, stat_id: &str, value: f64) -> BridgeResult<()> {
        let raw = self.resolve(GameplayIdKind::Stat, "stat_id", stat_id)?;
        let value = validate_stat_value(value)?;
        self.lock().stats.insert(raw, value);
        Ok(())
    }

    fn known_stat_ids(&self) -> Vec<String> {
        self.stat_ids.keys().cloned().collect()
    }
}
