//! Gameplay recipes: the ID table's `gameplay` block, and the [`GameplayBridge`] built
//! from it.
//!
//! Mapping an ID tells mods where something is. A recipe tells the runtime how to use it:
//! "the player's health is this field of that object", or "adding an item is this function
//! with these arguments". With recipes, `fablex.player`, `fablex.inventory`, `fablex.stats`
//! and the clock work from a table update alone, without a new FableExt build.
//!
//! Every function is on or off by itself. [`GameplayBindings::validate`] checks a recipe
//! against the table (kinds, prototypes, argument types). [`TableGameplay::new`] then drops
//! the ones whose IDs did not resolve on the running build.
//!
//! A recipe is trusted like a prototype is: nothing at run time can tell that a field or a
//! function is the *wrong* one, only that it is missing or that an address is unreadable.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use fablex_bridge_api::gameplay::{
    validate_damage_multiplier, validate_gameplay_id, validate_health, validate_item_count,
    validate_max_health, validate_stat_value, MAX_ITEM_STACK,
};
use fablex_bridge_api::{
    BridgeError, BridgeResult, FieldValue, GameplayBridge, GameplayIdKind, GameplayOp, TimeSkip,
    ValueType,
};

use crate::clock::SkipWatch;
use crate::host::{read_field, write_field, Addressing, HookArgValue};
use crate::table::{IdEntry, IdKind, ParamType, ReturnType};

/// Name recipes call game functions under, in logs and crash attribution.
pub const GAMEPLAY_CALLER: &str = "fablex.gameplay";

/// How often a value of several parts is read again until two looks agree.
const SAME_LOOKS: usize = 3;

/// The ID table's `gameplay` block.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GameplayBindings {
    /// Recipes by [`GameplayOp`] name, such as `player.set_health`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub functions: BTreeMap<String, GameplayRecipe>,
    /// Items by gameplay ID, such as `fable:gold`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub items: BTreeMap<String, GameplayIdBinding>,
    /// Stats by gameplay ID, such as `fable:strength`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub stats: BTreeMap<String, GameplayIdBinding>,
}

/// How one gameplay function works.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GameplayRecipe {
    /// Reads or writes a field.
    Field(FieldRecipe),
    /// Reads a value that stands in the program's own data, such as a clock.
    Global(GlobalRecipe),
    /// Calls a game function.
    Call(CallRecipe),
}

/// A value that stands in the program's own data and not in an object. It can only be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalRecipe {
    /// What to add up: one entry for most values, two for a clock that keeps the hour and the
    /// minute apart.
    pub parts: Vec<GlobalPart>,
}

/// One number of a [`GlobalRecipe`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlobalPart {
    /// The `data` ID where the number is.
    pub data: String,
    /// Its type.
    #[serde(rename = "type")]
    pub value_type: ValueType,
    /// Stored value per unit mods see, as in [`FieldRecipe::divide`]: 60 for the minutes of a
    /// clock.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub divide: u32,
}

/// What an item or stat ID stands for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum GameplayIdBinding {
    /// A number the game's own functions take. Used by the `inventory.*` or `stats.*`
    /// call recipes.
    Id(RawId),
    /// A field that holds the amount or value, such as the player's gold.
    Field(FieldRecipe),
}

/// The number the game uses for an item or a stat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RawId {
    /// The game's number.
    pub raw: u64,
}

pub(crate) const fn one() -> u32 {
    1
}

#[allow(clippy::trivially_copy_pass_by_ref)] // signature serde asks for
pub(crate) const fn is_one(v: &u32) -> bool {
    *v == 1
}

/// A field of an object found through a pointer path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FieldRecipe {
    /// How to reach the object. The first ID is a `data` ID holding a pointer to it, or a
    /// `function` ID that takes no arguments and returns one. Each further ID is a `ptr`
    /// field to follow.
    pub object: Vec<String>,
    /// The `field_offset` ID to read or write.
    pub field: String,
    /// Stored value per unit mods see: 3600 when the game stores seconds and mods see
    /// hours.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub divide: u32,
}

/// A call to a game function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CallRecipe {
    /// The `function` ID to call. It needs a `prototype`.
    pub function: String,
    /// One entry per prototype argument.
    #[serde(default)]
    pub args: Vec<CallArg>,
}

/// Where one argument of a [`CallRecipe`] comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallArg {
    /// The new value a setter was given.
    Value,
    /// The game's number for the item.
    Item,
    /// The game's number for the stat.
    Stat,
    /// How many items to add or remove.
    Count,
    /// An object, reached as in [`FieldRecipe::object`].
    Object(Vec<String>),
    /// A fixed whole number.
    Int(i64),
    /// A fixed boolean.
    Bool(bool),
}

impl FieldRecipe {
    fn ids(&self) -> impl Iterator<Item = &String> {
        self.object.iter().chain(std::iter::once(&self.field))
    }
}

impl GameplayRecipe {
    /// Every address ID the recipe uses.
    fn ids(&self) -> Vec<&String> {
        match self {
            Self::Field(f) => f.ids().collect(),
            Self::Global(g) => g.parts.iter().map(|p| &p.data).collect(),
            Self::Call(c) => c
                .args
                .iter()
                .filter_map(|a| match a {
                    CallArg::Object(path) => Some(path),
                    _ => None,
                })
                .flatten()
                .chain(std::iter::once(&c.function))
                .collect(),
        }
    }
}

/// Functions `op` relies on to keep the promises of [`GameplayBridge`]: a health value is
/// clamped to the maximum, and an item change reports what the player really holds.
const fn companions(op: GameplayOp) -> &'static [GameplayOp] {
    match op {
        GameplayOp::SetHealth => &[GameplayOp::GetMaxHealth],
        GameplayOp::SetMaxHealth => &[GameplayOp::GetHealth, GameplayOp::SetHealth],
        GameplayOp::AddItem | GameplayOp::RemoveItem => &[GameplayOp::GetItemCount],
        _ => &[],
    }
}

/// Caller-supplied arguments a call recipe for `op` must use. Any other is refused.
const fn call_inputs(op: GameplayOp) -> &'static [CallArg] {
    match op {
        GameplayOp::SetHealth
        | GameplayOp::SetMaxHealth
        | GameplayOp::SetDamageMultiplier
        | GameplayOp::SetGodMode => &[CallArg::Value],
        GameplayOp::GetItemCount => &[CallArg::Item],
        GameplayOp::AddItem | GameplayOp::RemoveItem => &[CallArg::Item, CallArg::Count],
        GameplayOp::GetStat => &[CallArg::Stat],
        GameplayOp::SetStat => &[CallArg::Stat, CallArg::Value],
        _ => &[],
    }
}

/// `true` when `op` reads something, so its call recipe needs a return value.
const fn is_getter(op: GameplayOp) -> bool {
    matches!(
        op,
        GameplayOp::GetHealth
            | GameplayOp::GetMaxHealth
            | GameplayOp::GetDamageMultiplier
            | GameplayOp::GetGodMode
            | GameplayOp::GetItemCount
            | GameplayOp::GetStat
            | GameplayOp::GameTimeHours
    )
}

/// `true` when the value of `op` is a boolean instead of a number.
const fn is_flag(op: GameplayOp) -> bool {
    matches!(op, GameplayOp::GetGodMode | GameplayOp::SetGodMode)
}

/// `true` when `op` works on an item or a stat.
const fn needs_id(op: GameplayOp) -> bool {
    matches!(
        op,
        GameplayOp::GetItemCount
            | GameplayOp::AddItem
            | GameplayOp::RemoveItem
            | GameplayOp::GetStat
            | GameplayOp::SetStat
    )
}

pub(crate) type Ids = BTreeMap<String, IdEntry>;

pub(crate) fn check_object(path: &[String], ids: &Ids) -> Result<(), String> {
    let Some((first, rest)) = path.split_first() else {
        return Err("\"object\" is empty".to_owned());
    };
    let entry = ids
        .get(first)
        .ok_or_else(|| format!("unknown ID '{first}'"))?;
    match entry.kind {
        IdKind::Data => {}
        IdKind::Function => match &entry.prototype {
            Some(p) if p.args.is_empty() && p.ret == ReturnType::Ptr => {}
            _ => {
                return Err(format!(
                    "'{first}' starts an object path, so its prototype must take nothing and return a ptr"
                ))
            }
        },
        _ => {
            return Err(format!(
                "'{first}' starts an object path, so it must be a data or function ID"
            ))
        }
    }
    for id in rest {
        if field_type(id, ids)? != ValueType::Ptr {
            return Err(format!(
                "'{id}' is followed as a pointer but is not a ptr field"
            ));
        }
    }
    Ok(())
}

pub(crate) fn field_type(id: &str, ids: &Ids) -> Result<ValueType, String> {
    let entry = ids.get(id).ok_or_else(|| format!("unknown ID '{id}'"))?;
    entry
        .field
        .as_ref()
        .map(|f| f.value_type)
        .ok_or_else(|| format!("'{id}' is not a field_offset ID"))
}

fn check_field(recipe: &FieldRecipe, flag: bool, ids: &Ids) -> Result<(), String> {
    check_object(&recipe.object, ids)?;
    let ty = field_type(&recipe.field, ids)?;
    if recipe.divide == 0 {
        return Err("\"divide\" must be at least 1".to_owned());
    }
    let fits = match ty {
        ValueType::Ptr => false,
        ValueType::Bool => flag,
        ValueType::F32 | ValueType::F64 => !flag,
        _ => true,
    };
    if !fits {
        return Err(format!(
            "'{}' is a {} field, which cannot hold a {}",
            recipe.field,
            ty.as_str(),
            if flag { "flag" } else { "number" }
        ));
    }
    if flag && recipe.divide != 1 {
        return Err("a flag cannot have \"divide\"".to_owned());
    }
    Ok(())
}

fn check_global(op: GameplayOp, recipe: &GlobalRecipe, ids: &Ids) -> Result<(), String> {
    if !is_getter(op) || is_flag(op) {
        return Err("a value in the program's own data can only be read as a number".to_owned());
    }
    if recipe.parts.is_empty() {
        return Err("\"parts\" is empty".to_owned());
    }
    for part in &recipe.parts {
        let id = &part.data;
        let entry = ids.get(id).ok_or_else(|| format!("unknown ID '{id}'"))?;
        if entry.kind != IdKind::Data {
            return Err(format!("'{id}' is not a data ID"));
        }
        if matches!(part.value_type, ValueType::Ptr | ValueType::Bool) {
            return Err(format!("'{id}' must have the type of a number"));
        }
        if part.divide == 0 {
            return Err("\"divide\" must be at least 1".to_owned());
        }
    }
    Ok(())
}

fn check_call(op: GameplayOp, recipe: &CallRecipe, ids: &Ids) -> Result<(), String> {
    let name = &recipe.function;
    let proto = ids
        .get(name)
        .ok_or_else(|| format!("unknown ID '{name}'"))?
        .prototype
        .as_ref()
        .ok_or_else(|| format!("'{name}' has no prototype, so it cannot be called"))?;
    proto.check_script_hook_support(name)?;
    if proto.args.len() != recipe.args.len() {
        return Err(format!(
            "'{name}' takes {} argument(s) but the recipe passes {}",
            proto.args.len(),
            recipe.args.len()
        ));
    }
    let inputs = call_inputs(op);
    for (i, (arg, ty)) in recipe.args.iter().zip(&proto.args).enumerate() {
        let fits = match arg {
            CallArg::Value if is_flag(op) => matches!(ty, ParamType::Bool | ParamType::Int),
            CallArg::Value => matches!(ty, ParamType::Int | ParamType::F32 | ParamType::F64),
            CallArg::Item | CallArg::Stat | CallArg::Count | CallArg::Int(_) => {
                *ty == ParamType::Int
            }
            CallArg::Bool(_) => *ty == ParamType::Bool,
            CallArg::Object(path) => {
                check_object(path, ids)?;
                *ty == ParamType::Ptr
            }
        };
        if !fits {
            return Err(format!(
                "argument {} of '{name}' cannot be passed as {ty:?}",
                i + 1
            ));
        }
        let from_caller = matches!(
            arg,
            CallArg::Value | CallArg::Item | CallArg::Stat | CallArg::Count
        );
        if from_caller && !inputs.contains(arg) {
            return Err(format!(
                "argument {} of '{name}' is something {} is not given",
                i + 1,
                op.as_str()
            ));
        }
    }
    if let Some(missing) = inputs.iter().find(|a| !recipe.args.contains(a)) {
        return Err(format!("the call never passes {missing:?} to '{name}'"));
    }
    if is_getter(op) {
        let ok = match proto.ret {
            ReturnType::Void | ReturnType::Ptr => false,
            ReturnType::Bool => is_flag(op),
            ReturnType::F32 | ReturnType::F64 => !is_flag(op),
            ReturnType::Int => true,
        };
        if !ok {
            return Err(format!(
                "'{name}' returns {:?}, which is not a value for {}",
                proto.ret,
                op.as_str()
            ));
        }
    }
    Ok(())
}

impl GameplayBindings {
    /// `true` when the table has no recipes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.functions.is_empty() && self.items.is_empty() && self.stats.is_empty()
    }

    /// Checks every recipe against the table's IDs. The error names the first bad one.
    pub fn validate(&self, ids: &Ids) -> Result<(), String> {
        match self.problems(ids).into_iter().next() {
            None => Ok(()),
            Some((key, why)) => Err(format!("gameplay.{key}: {why}")),
        }
    }

    /// Every `field_offset` ID that decides where a recipe changes the game: the field of
    /// each setter, item and stat, and the pointer fields on the way to an object that is
    /// written or handed to a game function that changes something.
    ///
    /// An item or stat field counts even though it can also be read, because mods can set it.
    #[must_use]
    pub fn written_fields<'a>(&'a self, ids: &Ids) -> BTreeSet<&'a str> {
        let setters = self
            .functions
            .iter()
            .filter(|(name, _)| GameplayOp::from_name(name).is_some_and(|op| !is_getter(op)))
            .flat_map(|(_, recipe)| recipe.ids());
        let bound = self
            .items
            .values()
            .chain(self.stats.values())
            .filter_map(|binding| match binding {
                GameplayIdBinding::Field(f) => Some(f.ids()),
                GameplayIdBinding::Id(_) => None,
            })
            .flatten();
        setters
            .chain(bound)
            .filter(|id| ids.get(*id).is_some_and(|e| e.kind == IdKind::FieldOffset))
            .map(String::as_str)
            .collect()
    }

    /// Every recipe that breaks a rule, by key (`functions.player.set_health`).
    fn problems(&self, ids: &Ids) -> BTreeMap<String, String> {
        let mut out = BTreeMap::new();
        for (name, recipe) in &self.functions {
            let check = match GameplayOp::from_name(name) {
                None => Err("this build does not know this gameplay function".to_owned()),
                Some(op) => match recipe {
                    GameplayRecipe::Field(_) | GameplayRecipe::Global(_) if needs_id(op) => Err(
                        "must be a call; put the field of one item or stat under \"items\" or \"stats\""
                            .to_owned(),
                    ),
                    GameplayRecipe::Field(f) => check_field(f, is_flag(op), ids),
                    GameplayRecipe::Global(g) => check_global(op, g, ids),
                    GameplayRecipe::Call(c) => check_call(op, c, ids),
                }
                .and_then(|()| self.check_companions(op)),
            };
            if let Err(why) = check {
                out.insert(format!("functions.{name}"), why);
            }
        }
        for (block, map) in [("items", &self.items), ("stats", &self.stats)] {
            for (id, binding) in map {
                let check = validate_gameplay_id("id", id)
                    .map_err(|e| e.to_string())
                    .and_then(|()| match binding {
                        GameplayIdBinding::Id(_) => Ok(()),
                        GameplayIdBinding::Field(f) => check_field(f, false, ids),
                    });
                if let Err(why) = check {
                    out.insert(format!("{block}.{id}"), why);
                }
            }
        }
        out
    }

    fn check_companions(&self, op: GameplayOp) -> Result<(), String> {
        match companions(op)
            .iter()
            .find(|c| !self.functions.contains_key(c.as_str()))
        {
            None => Ok(()),
            Some(c) => Err(format!("needs {} as well", c.as_str())),
        }
    }

    fn remove(&mut self, key: &str) {
        if let Some((block, name)) = key.split_once('.') {
            match block {
                "functions" => drop(self.functions.remove(name)),
                "items" => drop(self.items.remove(name)),
                _ => drop(self.stats.remove(name)),
            }
        }
    }

    /// Removes what `problems` finds until nothing is left to remove: a recipe can fall
    /// because one it needs did.
    fn prune(
        &mut self,
        problems: impl Fn(&Self) -> BTreeMap<String, String>,
    ) -> BTreeMap<String, String> {
        let mut dropped = BTreeMap::new();
        loop {
            let bad = problems(self);
            if bad.is_empty() {
                return dropped;
            }
            for key in bad.keys() {
                self.remove(key);
            }
            dropped.extend(bad);
        }
    }

    /// Reads the block the way an installed runtime must: each recipe this build cannot
    /// read or use is left out, with the reason under its key.
    pub(crate) fn from_value_tolerant(
        value: &Value,
        ids: &Ids,
    ) -> (Self, BTreeMap<String, String>) {
        fn block<T: serde::de::DeserializeOwned>(
            value: &Value,
            name: &str,
            dropped: &mut BTreeMap<String, String>,
        ) -> BTreeMap<String, T> {
            let mut out = BTreeMap::new();
            match value.get(name) {
                None | Some(Value::Null) => {}
                Some(Value::Object(map)) => {
                    for (key, raw) in map {
                        match serde_json::from_value(raw.clone()) {
                            Ok(v) => {
                                out.insert(key.clone(), v);
                            }
                            Err(e) => {
                                dropped.insert(format!("{name}.{key}"), e.to_string());
                            }
                        }
                    }
                }
                Some(_) => {
                    dropped.insert(name.to_owned(), "not a JSON object".to_owned());
                }
            }
            out
        }
        let mut dropped = BTreeMap::new();
        let mut this = Self {
            functions: block(value, "functions", &mut dropped),
            items: block(value, "items", &mut dropped),
            stats: block(value, "stats", &mut dropped),
        };
        dropped.extend(this.prune(|b| b.problems(ids)));
        (this, dropped)
    }
}

/// [`GameplayBridge`] made of the ID table's recipes, for the functions whose IDs resolved
/// on the running build.
pub struct TableGameplay {
    /// Weak: the engine bridge owns this and can outlive the addressing host, whose hooks
    /// must come off when it is dropped.
    addressing: Weak<dyn Addressing>,
    bindings: GameplayBindings,
    off: BTreeMap<String, String>,
    /// The clock at the last look, and what it says about time skips.
    skips: Mutex<(Option<Instant>, SkipWatch)>,
}

impl std::fmt::Debug for TableGameplay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TableGameplay")
            .field("bindings", &self.bindings)
            .field("off", &self.off)
            .finish_non_exhaustive()
    }
}

fn unavailable(op: GameplayOp, reason: String) -> BridgeError {
    BridgeError::GameplayUnavailable {
        feature: op.as_str(),
        reason,
    }
}

/// What a caller handed to one gameplay function.
#[derive(Default, Clone, Copy)]
struct Inputs {
    value: f64,
    id: u64,
    count: u32,
}

/// Follows an object path ([`FieldRecipe::object`]) to a live object.
pub(crate) fn follow_object(addr: &dyn Addressing, path: &[String]) -> Result<u64, String> {
    let Some((first, rest)) = path.split_first() else {
        return Err("the recipe has no object".to_owned());
    };
    // Only function IDs have a prototype.
    let mut at = if addr.prototype(first).is_some() {
        match addr.call_function(GAMEPLAY_CALLER, first, &[])? {
            HookArgValue::Ptr(p) => p,
            other => return Err(format!("'{first}' returned {other:?} instead of a ptr")),
        }
    } else {
        let memory = addr
            .memory()
            .ok_or("game memory is not accessible in this runtime")?;
        let mut raw = [0u8; 8];
        memory.read(addr.resolve_id(first)?, &mut raw)?;
        u64::from_le_bytes(raw)
    };
    let mut from = first;
    for id in rest {
        if at == 0 {
            break;
        }
        at = match read_field(addr, at, id)? {
            FieldValue::Int(p) => p as u64,
            other => return Err(format!("'{id}' holds {other} instead of a pointer")),
        };
        from = id;
    }
    if at == 0 {
        return Err(format!(
            "'{from}' is empty right now (no save is loaded yet?)"
        ));
    }
    Ok(at)
}

impl TableGameplay {
    /// Keeps the recipes of `bindings` (already validated) that can work on the running
    /// build. Returns `None` when no gameplay function is left, and in either case the
    /// recipes that are off (`functions.player.set_health`), each with the reason.
    #[must_use]
    pub fn new(
        addressing: &Arc<dyn Addressing>,
        mut bindings: GameplayBindings,
    ) -> (Option<Self>, BTreeMap<String, String>) {
        let off = bindings.prune(|b| {
            let unresolved = |ids: Vec<&String>| {
                ids.into_iter()
                    .find_map(|id| addressing.is_resolved(id).err().map(|why| (id, why)))
                    .map(|(id, why)| format!("'{id}' is not available on this build: {why}"))
            };
            let mut bad = BTreeMap::new();
            for (name, recipe) in &b.functions {
                let why = unresolved(recipe.ids()).or_else(|| {
                    GameplayOp::from_name(name).and_then(|op| b.check_companions(op).err())
                });
                if let Some(why) = why {
                    bad.insert(format!("functions.{name}"), why);
                }
            }
            for (block, map) in [("items", &b.items), ("stats", &b.stats)] {
                for (id, binding) in map {
                    if let GameplayIdBinding::Field(f) = binding {
                        if let Some(why) = unresolved(f.ids().collect()) {
                            bad.insert(format!("{block}.{id}"), why);
                        }
                    }
                }
            }
            bad
        });
        let this = Self {
            addressing: Arc::downgrade(addressing),
            bindings,
            off: off.clone(),
            skips: Mutex::default(),
        };
        let any = GameplayOp::ALL.into_iter().any(|op| this.supports(op));
        (any.then_some(this), off)
    }

    fn addressing(&self, op: GameplayOp) -> BridgeResult<Arc<dyn Addressing>> {
        self.addressing
            .upgrade()
            .ok_or_else(|| unavailable(op, "FableExt is shutting down".to_owned()))
    }

    fn recipe(&self, op: GameplayOp) -> BridgeResult<&GameplayRecipe> {
        self.bindings.functions.get(op.as_str()).ok_or_else(|| {
            let why = self.off.get(&format!("functions.{}", op.as_str()));
            unavailable(
                op,
                why.cloned()
                    .unwrap_or_else(|| "not mapped for this game build yet".to_owned()),
            )
        })
    }

    fn read(&self, addr: &dyn Addressing, recipe: &FieldRecipe) -> Result<f64, String> {
        let object = follow_object(addr, &recipe.object)?;
        let raw = match read_field(addr, object, &recipe.field)? {
            FieldValue::Int(i) => i as f64,
            FieldValue::Float(f) => f,
            FieldValue::Bool(b) => f64::from(u8::from(b)),
        };
        finite(raw / f64::from(recipe.divide), &recipe.field)
    }

    fn read_global(&self, addr: &dyn Addressing, recipe: &GlobalRecipe) -> Result<f64, String> {
        let memory = addr
            .memory()
            .ok_or("game memory is not accessible in this runtime")?;
        let look = || -> Result<f64, String> {
            let mut sum = 0.0;
            for GlobalPart {
                data,
                value_type,
                divide,
            } in &recipe.parts
            {
                let mut raw = vec![0; value_type.size()];
                memory.read(addr.resolve_id(data)?, &mut raw)?;
                let number = match value_type.decode(&raw) {
                    Some(FieldValue::Int(i)) => i as f64,
                    Some(FieldValue::Float(f)) => f,
                    _ => return Err(format!("cannot decode '{data}'")),
                };
                sum += finite(number / f64::from(*divide), data)?;
            }
            Ok(sum)
        };
        let mut value = look()?;
        // The game can change one part between two reads, and 12:59 must not become 13:59.
        if recipe.parts.len() > 1 {
            for _ in 0..SAME_LOOKS {
                let again = look()?;
                if again == value {
                    return Ok(value);
                }
                value = again;
            }
            return Err("the value changes too fast to be read".to_owned());
        }
        Ok(value)
    }

    fn write(&self, addr: &dyn Addressing, recipe: &FieldRecipe, value: f64) -> Result<(), String> {
        let object = follow_object(addr, &recipe.object)?;
        let raw = value * f64::from(recipe.divide);
        let value = match addr.field(&recipe.field)?.value_type {
            ValueType::F32 | ValueType::F64 => FieldValue::Float(raw),
            ValueType::Bool => FieldValue::Bool(raw != 0.0),
            _ => FieldValue::Int(raw.round() as i64),
        };
        write_field(addr, object, &recipe.field, value)
    }

    fn call(
        &self,
        addr: &dyn Addressing,
        recipe: &CallRecipe,
        inputs: Inputs,
    ) -> Result<HookArgValue, String> {
        let name = &recipe.function;
        let proto = addr
            .prototype(name)
            .ok_or_else(|| format!("'{name}' has no prototype"))?;
        let mut args = Vec::with_capacity(recipe.args.len());
        for (arg, ty) in recipe.args.iter().zip(&proto.args) {
            args.push(match arg {
                CallArg::Value => match ty {
                    ParamType::F32 => HookArgValue::F32(inputs.value as f32),
                    ParamType::F64 => HookArgValue::F64(inputs.value),
                    ParamType::Bool => HookArgValue::Bool(inputs.value != 0.0),
                    _ => HookArgValue::Int(inputs.value.round() as i64),
                },
                CallArg::Item | CallArg::Stat => HookArgValue::Int(inputs.id as i64),
                CallArg::Count => HookArgValue::Int(i64::from(inputs.count)),
                CallArg::Object(path) => HookArgValue::Ptr(follow_object(addr, path)?),
                CallArg::Int(i) => HookArgValue::Int(*i),
                CallArg::Bool(b) => HookArgValue::Bool(*b),
            });
        }
        addr.call_function(GAMEPLAY_CALLER, name, &args)
    }

    /// Runs the getter `op`.
    fn get(&self, op: GameplayOp, inputs: Inputs) -> BridgeResult<f64> {
        let recipe = self.recipe(op)?;
        let addr = self.addressing(op)?;
        match recipe {
            GameplayRecipe::Field(f) => self.read(addr.as_ref(), f),
            GameplayRecipe::Global(g) => self.read_global(addr.as_ref(), g),
            GameplayRecipe::Call(c) => {
                self.call(addr.as_ref(), c, inputs)
                    .and_then(|ret| match ret {
                        HookArgValue::Int(i) => Ok(i as f64),
                        HookArgValue::F32(f) => finite(f64::from(f), &c.function),
                        HookArgValue::F64(f) => finite(f, &c.function),
                        HookArgValue::Bool(b) => Ok(f64::from(u8::from(b))),
                        other => Err(format!("'{}' returned {other:?}", c.function)),
                    })
            }
        }
        .map_err(|why| unavailable(op, why))
    }

    /// Runs the setter `op`.
    fn set(&self, op: GameplayOp, inputs: Inputs) -> BridgeResult<()> {
        let recipe = self.recipe(op)?;
        let addr = self.addressing(op)?;
        match recipe {
            GameplayRecipe::Field(f) => self.write(addr.as_ref(), f, inputs.value),
            GameplayRecipe::Global(_) => Err("this value can only be read".to_owned()),
            GameplayRecipe::Call(c) => self.call(addr.as_ref(), c, inputs).map(|_| ()),
        }
        .map_err(|why| unavailable(op, why))
    }

    fn set_value(&self, op: GameplayOp, value: f64) -> BridgeResult<()> {
        self.set(
            op,
            Inputs {
                value,
                ..Inputs::default()
            },
        )
    }

    fn binding<'a>(
        map: &'a BTreeMap<String, GameplayIdBinding>,
        kind: GameplayIdKind,
        param: &'static str,
        id: &str,
    ) -> BridgeResult<&'a GameplayIdBinding> {
        validate_gameplay_id(param, id)?;
        map.get(id).ok_or_else(|| BridgeError::UnknownGameplayId {
            kind: kind.as_str(),
            id: id.to_owned(),
        })
    }

    fn item(&self, id: &str) -> BridgeResult<&GameplayIdBinding> {
        Self::binding(&self.bindings.items, GameplayIdKind::Item, "item_id", id)
    }

    fn count_of(&self, op: GameplayOp, binding: &GameplayIdBinding) -> BridgeResult<u32> {
        let held = match binding {
            GameplayIdBinding::Field(f) => {
                let addr = self.addressing(op)?;
                self.read(addr.as_ref(), f)
                    .map_err(|why| unavailable(op, why))?
            }
            GameplayIdBinding::Id(RawId { raw }) => self.get(
                GameplayOp::GetItemCount,
                Inputs {
                    id: *raw,
                    ..Inputs::default()
                },
            )?,
        };
        // A 32-bit -1 ("no such item") comes back from a call as 0xFFFF_FFFF.
        if (0.0..=f64::from(i32::MAX)).contains(&held) {
            Ok(held as u32)
        } else {
            Err(unavailable(
                op,
                format!("the game reports {held} of this item, which cannot be right"),
            ))
        }
    }

    /// Moves an item count from `held` to `target` and returns what the game then holds.
    fn change_count(
        &self,
        op: GameplayOp,
        binding: &GameplayIdBinding,
        held: u32,
        target: u32,
    ) -> BridgeResult<u32> {
        match binding {
            GameplayIdBinding::Field(f) => {
                let addr = self.addressing(op)?;
                self.write(addr.as_ref(), f, f64::from(target))
                    .map_err(|why| unavailable(op, why))?;
            }
            GameplayIdBinding::Id(RawId { raw }) => self.set(
                op,
                Inputs {
                    id: *raw,
                    count: held.abs_diff(target),
                    ..Inputs::default()
                },
            )?,
        }
        self.count_of(op, binding)
    }

    /// The smallest amount the mapped clock can move by, in hours. Zero for a float.
    fn clock_step(&self) -> f64 {
        let Ok(addr) = self.addressing(GameplayOp::GameTimeHours) else {
            return 0.0;
        };
        match self.recipe(GameplayOp::GameTimeHours) {
            Ok(GameplayRecipe::Field(f)) => match addr.field(&f.field).map(|r| r.value_type) {
                Ok(ValueType::F32 | ValueType::F64) | Err(_) => 0.0,
                Ok(_) => 1.0 / f64::from(f.divide),
            },
            // The finest part decides. A decimal moves freely.
            Ok(GameplayRecipe::Global(g)) => (g.parts.iter())
                .map(|p| match p.value_type {
                    ValueType::F32 | ValueType::F64 => 0.0,
                    _ => 1.0 / f64::from(p.divide),
                })
                .fold(f64::INFINITY, f64::min),
            Ok(GameplayRecipe::Call(c)) => match addr.prototype(&c.function).map(|p| p.ret) {
                Some(ReturnType::Int) => 1.0,
                _ => 0.0,
            },
            Err(_) => 0.0,
        }
    }

    fn known(&self, map: &BTreeMap<String, GameplayIdBinding>, read: GameplayOp) -> Vec<String> {
        let calls = self.bindings.functions.contains_key(read.as_str());
        map.iter()
            .filter(|(_, b)| calls || matches!(b, GameplayIdBinding::Field(_)))
            .map(|(id, _)| id.clone())
            .collect()
    }
}

fn finite(value: f64, id: &str) -> Result<f64, String> {
    if value.is_finite() {
        Ok(value)
    } else {
        Err(format!(
            "'{id}' holds {value}, which is not a usable number"
        ))
    }
}

impl GameplayBridge for TableGameplay {
    fn supports(&self, op: GameplayOp) -> bool {
        let has_field = |map: &BTreeMap<String, GameplayIdBinding>| {
            map.values()
                .any(|b| matches!(b, GameplayIdBinding::Field(_)))
        };
        self.bindings.functions.contains_key(op.as_str())
            || match op {
                GameplayOp::GetItemCount | GameplayOp::AddItem | GameplayOp::RemoveItem => {
                    has_field(&self.bindings.items)
                }
                GameplayOp::GetStat | GameplayOp::SetStat => has_field(&self.bindings.stats),
                _ => false,
            }
    }

    fn player_health(&self) -> BridgeResult<f64> {
        self.get(GameplayOp::GetHealth, Inputs::default())
    }

    fn set_player_health(&self, health: f64) -> BridgeResult<f64> {
        let health = validate_health(health)?;
        self.recipe(GameplayOp::SetHealth)?;
        let applied = health.min(self.player_max_health()?);
        self.set_value(GameplayOp::SetHealth, applied)?;
        Ok(applied)
    }

    fn player_max_health(&self) -> BridgeResult<f64> {
        self.get(GameplayOp::GetMaxHealth, Inputs::default())
    }

    fn set_player_max_health(&self, max_health: f64) -> BridgeResult<()> {
        let max_health = validate_max_health(max_health)?;
        self.set_value(GameplayOp::SetMaxHealth, max_health)?;
        if self.player_health()? > max_health {
            self.set_value(GameplayOp::SetHealth, max_health)?;
        }
        Ok(())
    }

    fn damage_multiplier(&self) -> BridgeResult<f64> {
        self.get(GameplayOp::GetDamageMultiplier, Inputs::default())
    }

    fn set_damage_multiplier(&self, multiplier: f64) -> BridgeResult<()> {
        let multiplier = validate_damage_multiplier(multiplier)?;
        self.set_value(GameplayOp::SetDamageMultiplier, multiplier)
    }

    fn god_mode(&self) -> BridgeResult<bool> {
        Ok(self.get(GameplayOp::GetGodMode, Inputs::default())? != 0.0)
    }

    fn set_god_mode(&self, enabled: bool) -> BridgeResult<()> {
        self.set_value(GameplayOp::SetGodMode, f64::from(u8::from(enabled)))
    }

    fn add_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        let item = self.item(item_id)?;
        let count = validate_item_count(count)?;
        let held = self.count_of(GameplayOp::AddItem, item)?;
        // Never lowers a stack that the game itself let grow past our limit.
        let target = held.saturating_add(count).min(MAX_ITEM_STACK).max(held);
        if target == held {
            return Ok(held);
        }
        self.change_count(GameplayOp::AddItem, item, held, target)
    }

    fn remove_item(&self, item_id: &str, count: u32) -> BridgeResult<u32> {
        let item = self.item(item_id)?;
        let count = validate_item_count(count)?;
        let held = self.count_of(GameplayOp::RemoveItem, item)?;
        let target = held.saturating_sub(count);
        if target == held {
            return Ok(0);
        }
        let left = self.change_count(GameplayOp::RemoveItem, item, held, target)?;
        Ok(held.saturating_sub(left))
    }

    fn item_count(&self, item_id: &str) -> BridgeResult<u32> {
        self.count_of(GameplayOp::GetItemCount, self.item(item_id)?)
    }

    fn known_item_ids(&self) -> Vec<String> {
        self.known(&self.bindings.items, GameplayOp::GetItemCount)
    }

    fn stat(&self, stat_id: &str) -> BridgeResult<f64> {
        const OP: GameplayOp = GameplayOp::GetStat;
        match Self::binding(
            &self.bindings.stats,
            GameplayIdKind::Stat,
            "stat_id",
            stat_id,
        )? {
            GameplayIdBinding::Field(f) => {
                let addr = self.addressing(OP)?;
                self.read(addr.as_ref(), f)
                    .map_err(|why| unavailable(OP, why))
            }
            GameplayIdBinding::Id(RawId { raw }) => self.get(
                OP,
                Inputs {
                    id: *raw,
                    ..Inputs::default()
                },
            ),
        }
    }

    fn set_stat(&self, stat_id: &str, value: f64) -> BridgeResult<()> {
        const OP: GameplayOp = GameplayOp::SetStat;
        let stat = Self::binding(
            &self.bindings.stats,
            GameplayIdKind::Stat,
            "stat_id",
            stat_id,
        )?;
        let value = validate_stat_value(value)?;
        match stat {
            GameplayIdBinding::Field(f) => {
                let addr = self.addressing(OP)?;
                self.write(addr.as_ref(), f, value)
                    .map_err(|why| unavailable(OP, why))
            }
            GameplayIdBinding::Id(RawId { raw }) => self.set(
                OP,
                Inputs {
                    value,
                    id: *raw,
                    ..Inputs::default()
                },
            ),
        }
    }

    fn known_stat_ids(&self) -> Vec<String> {
        self.known(&self.bindings.stats, GameplayOp::GetStat)
    }

    fn game_time_hours(&self) -> BridgeResult<f64> {
        self.get(GameplayOp::GameTimeHours, Inputs::default())
    }

    fn take_time_skips(&self) -> Vec<TimeSkip> {
        if !self.supports(GameplayOp::GameTimeHours) {
            return Vec::new();
        }
        // Before the lock: the clock may be a game function that a mod has hooked.
        let clock = self.game_time_hours();
        let mut skips = self.skips.lock().unwrap_or_else(|e| e.into_inner());
        let (last, watch) = &mut *skips;
        let now = Instant::now();
        let dt = last.replace(now).map_or(0.0, |t| (now - t).as_secs_f64());
        match clock {
            Ok(clock) => watch
                .look(clock, dt, self.clock_step())
                .into_iter()
                .collect(),
            // No clock, no world: what comes next is a loaded save.
            Err(_) => {
                watch.forget();
                Vec::new()
            }
        }
    }

    fn forget_time_skips(&self) {
        let mut skips = self.skips.lock().unwrap_or_else(|e| e.into_inner());
        skips.1.forget();
    }
}
