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
//! mapped, in which case [`GameplayBridge::supports`] is `false` for the missing
//! [`GameplayOp`]s and their methods return [`BridgeError::GameplayUnavailable`].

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

/// One gameplay function a build can have mapped on its own.
///
/// The names are the Lua names without the `fablex.` prefix, and the keys of the ID
/// table's `gameplay.functions` block.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum GameplayOp {
    /// `player.get_health`
    GetHealth,
    /// `player.set_health`
    SetHealth,
    /// `player.get_max_health`
    GetMaxHealth,
    /// `player.set_max_health`
    SetMaxHealth,
    /// `player.get_damage_multiplier`
    GetDamageMultiplier,
    /// `player.set_damage_multiplier`
    SetDamageMultiplier,
    /// `player.get_god_mode`
    GetGodMode,
    /// `player.set_god_mode`
    SetGodMode,
    /// `inventory.get_count`
    GetItemCount,
    /// `inventory.add_item`
    AddItem,
    /// `inventory.remove_item`
    RemoveItem,
    /// `stats.get`
    GetStat,
    /// `stats.set`
    SetStat,
    /// `world.game_time_hours`
    GameTimeHours,
}

impl GameplayOp {
    /// Every function, in declaration order.
    pub const ALL: [Self; 14] = [
        Self::GetHealth,
        Self::SetHealth,
        Self::GetMaxHealth,
        Self::SetMaxHealth,
        Self::GetDamageMultiplier,
        Self::SetDamageMultiplier,
        Self::GetGodMode,
        Self::SetGodMode,
        Self::GetItemCount,
        Self::AddItem,
        Self::RemoveItem,
        Self::GetStat,
        Self::SetStat,
        Self::GameTimeHours,
    ];

    /// The `<table>.<function>` name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::GetHealth => "player.get_health",
            Self::SetHealth => "player.set_health",
            Self::GetMaxHealth => "player.get_max_health",
            Self::SetMaxHealth => "player.set_max_health",
            Self::GetDamageMultiplier => "player.get_damage_multiplier",
            Self::SetDamageMultiplier => "player.set_damage_multiplier",
            Self::GetGodMode => "player.get_god_mode",
            Self::SetGodMode => "player.set_god_mode",
            Self::GetItemCount => "inventory.get_count",
            Self::AddItem => "inventory.add_item",
            Self::RemoveItem => "inventory.remove_item",
            Self::GetStat => "stats.get",
            Self::SetStat => "stats.set",
            Self::GameTimeHours => "world.game_time_hours",
        }
    }

    /// The function called `name` (see [`Self::as_str`]), if there is one.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|op| op.as_str() == name)
    }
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
    /// Whether `op` is mapped on the running build.
    ///
    /// The default says yes to everything, for bridges that implement every method.
    /// `true` does not promise that a call succeeds: the player may not be loaded yet.
    fn supports(&self, _op: GameplayOp) -> bool {
        true
    }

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

    /// Returns the in-game clock as hours elapsed since the start of day 1 (`0.0` is
    /// midnight on day 1, `32.5` is 08:30 on day 2). It only moves forward.
    ///
    /// The default returns [`BridgeError::GameplayUnavailable`] for builds whose clock is
    /// not mapped yet.
    fn game_time_hours(&self) -> BridgeResult<f64> {
        Err(BridgeError::GameplayUnavailable {
            feature: "world.time",
            reason: "the in-game clock is not mapped for this game build yet".to_owned(),
        })
    }

    /// Returns the clock jumps (sleep, waiting, fast travel) seen since the last call, oldest
    /// first, and forgets them. Normal passing of time is never reported here.
    ///
    /// The script host calls this once per frame while someone listens to the
    /// `world.time_skipped` event, and announces each jump there. The default reports none.
    fn take_time_skips(&self) -> Vec<TimeSkip> {
        Vec::new()
    }

    /// Forgets clock jumps not taken yet, and what the clock was. The script host calls this
    /// when another save is loaded, whose clock is another one, and while nobody listens.
    fn forget_time_skips(&self) {}
}

/// Why the in-game clock jumped (`0.x-experimental`; more reasons may be added).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum TimeSkipReason {
    /// The player slept.
    Sleep,
    /// The player waited (a "wait N hours" action).
    Wait,
    /// The player fast travelled.
    FastTravel,
    /// A script, cutscene or console command moved the clock, or the cause is unknown.
    Other,
}

impl TimeSkipReason {
    /// Stable lowercase name used in events: `sleep`, `wait`, `fast_travel` or `other`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sleep => "sleep",
            Self::Wait => "wait",
            Self::FastTravel => "fast_travel",
            Self::Other => "other",
        }
    }
}

/// One jump of the in-game clock, reported by [`GameplayBridge::take_time_skips`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeSkip {
    /// Clock before the jump, in hours since the start of day 1.
    pub from_hours: f64,
    /// Clock after the jump.
    pub to_hours: f64,
    /// What caused it.
    pub reason: TimeSkipReason,
}

impl TimeSkip {
    /// Length of the jump in hours.
    #[must_use]
    pub fn hours(&self) -> f64 {
        self.to_hours - self.from_hours
    }
}

/// Longest single clock change the mock accepts, in hours (one in-game year).
pub const MAX_TIME_ADVANCE_HOURS: f64 = 24.0 * 365.0;

/// Checks a clock advance: finite, above zero and at most [`MAX_TIME_ADVANCE_HOURS`].
pub fn validate_time_advance(hours: f64) -> BridgeResult<f64> {
    if !hours.is_finite() || hours <= 0.0 || hours > MAX_TIME_ADVANCE_HOURS {
        return Err(BridgeError::InvalidArgument {
            param: "hours",
            reason: format!("must be above 0 and at most {MAX_TIME_ADVANCE_HOURS} (got {hours})"),
        });
    }
    Ok(hours)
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
    game_time_hours: f64,
    time_skips: Vec<TimeSkip>,
}

/// Deterministic in-memory [`GameplayBridge`] for tests and headless development.
///
/// It simulates nothing beyond storing values: the player starts at `100 / 100`
/// health with a `1.0` damage multiplier, god mode off, an empty inventory and all
/// stats at `0`. The clock starts at 08:00 on day 1 and moves only when
/// [`Self::advance_game_time`] or [`Self::skip_game_time`] is called. State is stored against raw numeric IDs resolved through the ID
/// tables it was built with, exactly as a live implementation would.
#[derive(Debug)]
pub struct InMemoryGameplayBridge {
    item_ids: BTreeMap<String, u32>,
    /// Items added by mods at boot (see [`crate::content`]).
    mod_item_ids: std::sync::RwLock<BTreeMap<String, u32>>,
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
            mod_item_ids: std::sync::RwLock::new(BTreeMap::new()),
            stat_ids: index(stats),
            state: Mutex::new(GameplayState {
                health: 100.0,
                max_health: 100.0,
                damage_multiplier: 1.0,
                god_mode: false,
                items: BTreeMap::new(),
                stats: BTreeMap::new(),
                game_time_hours: MOCK_START_HOURS,
                time_skips: Vec::new(),
            }),
        }
    }

    /// Returns the raw engine ID `id` resolves to in this bridge's ID table.
    #[must_use]
    pub fn resolve_raw_id(&self, kind: GameplayIdKind, id: &str) -> Option<u32> {
        match kind {
            GameplayIdKind::Item => self.item_ids.get(id).copied().or_else(|| {
                self.mod_item_ids
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .get(id)
                    .copied()
            }),
            GameplayIdKind::Stat => self.stat_ids.get(id).copied(),
        }
    }

    /// Makes a mod-added item ID known, as the engine does once a new item is registered.
    pub fn add_item_id(&self, id: &str, raw: u32) {
        self.mod_item_ids
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned(), raw);
    }

    /// Forgets a mod-added item ID (boot rollback).
    pub fn remove_item_id(&self, id: &str) {
        self.mod_item_ids
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    /// Moves the clock forward as normal play would (no `world.time_skipped` event).
    pub fn advance_game_time(&self, hours: f64) -> BridgeResult<f64> {
        let hours = validate_time_advance(hours)?;
        let mut state = self.lock();
        state.game_time_hours += hours;
        Ok(state.game_time_hours)
    }

    /// Jumps the clock forward as sleeping, waiting or fast travel would, and records the
    /// jump for [`GameplayBridge::take_time_skips`]. Returns the new clock.
    pub fn skip_game_time(&self, hours: f64, reason: TimeSkipReason) -> BridgeResult<f64> {
        let hours = validate_time_advance(hours)?;
        let mut state = self.lock();
        let from_hours = state.game_time_hours;
        state.game_time_hours += hours;
        let to_hours = state.game_time_hours;
        // Keep a bounded backlog if nobody drains it.
        if state.time_skips.len() >= 256 {
            state.time_skips.remove(0);
        }
        state.time_skips.push(TimeSkip {
            from_hours,
            to_hours,
            reason,
        });
        Ok(to_hours)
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
        let mods = self.mod_item_ids.read().unwrap_or_else(|e| e.into_inner());
        let mut all: Vec<String> = self.item_ids.keys().chain(mods.keys()).cloned().collect();
        all.sort();
        all.dedup();
        all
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

    fn game_time_hours(&self) -> BridgeResult<f64> {
        Ok(self.lock().game_time_hours)
    }

    fn take_time_skips(&self) -> Vec<TimeSkip> {
        std::mem::take(&mut self.lock().time_skips)
    }

    fn forget_time_skips(&self) {
        self.lock().time_skips.clear();
    }
}

impl crate::content::PersistenceBridge for InMemoryGameplayBridge {
    fn list_mod_content(&self) -> BridgeResult<Vec<crate::content::PersistedModItem>> {
        let mod_ids = self.mod_item_ids.read().unwrap_or_else(|e| e.into_inner());
        let state = self.lock();
        let mut out = Vec::new();
        for (id, &raw) in mod_ids.iter() {
            if let Some(&count) = state.items.get(&raw) {
                if count > 0 {
                    out.push(crate::content::PersistedModItem {
                        id: id.clone(),
                        count,
                    });
                }
            }
        }
        Ok(out)
    }

    fn strip_mod_content(&self) -> BridgeResult<Vec<crate::content::PersistedModItem>> {
        let mod_ids = self.mod_item_ids.read().unwrap_or_else(|e| e.into_inner());
        let mut state = self.lock();
        let mut stripped = Vec::new();
        for (id, &raw) in mod_ids.iter() {
            if let Some(count) = state.items.remove(&raw) {
                if count > 0 {
                    stripped.push(crate::content::PersistedModItem {
                        id: id.clone(),
                        count,
                    });
                }
            }
        }
        Ok(stripped)
    }

    fn restore_mod_content(
        &self,
        items: &[crate::content::PersistedModItem],
    ) -> BridgeResult<Vec<crate::content::PersistedModItem>> {
        let mod_ids = self.mod_item_ids.read().unwrap_or_else(|e| e.into_inner());
        let mut state = self.lock();
        let mut unrestored = Vec::new();
        for item in items {
            if item.count == 0 {
                continue;
            }
            if let Some(&raw) = mod_ids.get(&item.id) {
                let held = state.items.entry(raw).or_insert(0);
                *held = held.saturating_add(item.count).min(MAX_ITEM_STACK);
            } else {
                unrestored.push(item.clone());
            }
        }
        Ok(unrestored)
    }
}

/// Where the mock clock starts: 08:00 on day 1.
pub const MOCK_START_HOURS: f64 = 8.0;

#[cfg(test)]
mod time_tests {
    use super::*;

    #[test]
    fn clock_advances_and_reports_only_skips() {
        let g = InMemoryGameplayBridge::new();
        assert_eq!(g.game_time_hours().unwrap(), MOCK_START_HOURS);
        g.advance_game_time(1.5).unwrap();
        assert!(g.take_time_skips().is_empty());
        let to = g.skip_game_time(8.0, TimeSkipReason::Sleep).unwrap();
        assert_eq!(to, 17.5);
        let skips = g.take_time_skips();
        assert_eq!(skips.len(), 1);
        assert_eq!(skips[0].from_hours, 9.5);
        assert_eq!(skips[0].hours(), 8.0);
        assert_eq!(skips[0].reason.as_str(), "sleep");
        assert!(g.take_time_skips().is_empty());
        for bad in [
            0.0,
            -1.0,
            f64::NAN,
            f64::INFINITY,
            MAX_TIME_ADVANCE_HOURS + 1.0,
        ] {
            assert!(g.advance_game_time(bad).is_err());
            assert!(g.skip_game_time(bad, TimeSkipReason::Wait).is_err());
        }
    }
}
