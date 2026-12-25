//! Value recipes: the ID table's `pipelines` block, and the [`ValueFeed`]s built from it.
//!
//! Mods change prices, damage, rent and wages through `fablex.pipeline("economy.price")`
//! and its kin. A recipe says which game function works such a value out, where the number
//! is (what the function returns, one of its arguments, or a field of an object it is
//! given), and what else about the call mods may know. With it, the seam works from a
//! table update alone.
//!
//! A hooked function can run on any thread of the game. So nothing here calls the game,
//! other than the hooked function itself.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use fablex_bridge_api::seams::{builtin_seam, SeamSpec, SEAM_COMBAT_DAMAGE};
use fablex_bridge_api::value_pipeline::resolve;
use fablex_bridge_api::{FieldValue, HookValue, RecordValue, ValueType};

use crate::gameplay::{
    check_object, field_type, follow_object, is_one, one, GameplayBindings, GameplayIdBinding, Ids,
};
use crate::host::{read_field, write_field, Addressing, HookArgValue, ScriptedHookFn};
use crate::records::{check_ptr, value_of, RecordField, RecordFieldAs};
use crate::table::{FunctionPrototype, IdKind, ParamType, ReturnType};

/// Name the hooks of value recipes are installed under. Only this owner may hook a function
/// that is reserved for a seam.
pub const VALUE_FEED_OWNER: &str = "fablex.pipelines";

/// The ID table's `pipelines` block: recipes by seam, such as `economy.price`. A seam can
/// have several, for example one function for buying and one for selling.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct ValueBindings(pub BTreeMap<String, Vec<ValueRecipe>>);

/// One game function that works out a value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ValueRecipe {
    /// The `function` ID to hook. It needs a `prototype`.
    pub function: String,
    /// Where the number is.
    pub value: ValuePlace,
    /// Integer type of the number when it is an `int` argument or return value. The rest of
    /// the 64-bit register can hold leftovers.
    #[serde(default = "i32_type", rename = "type", skip_serializing_if = "is_i32")]
    pub int_type: ValueType,
    /// Stored value per unit mods see: 100 when the game counts in hundredths.
    #[serde(default = "one", skip_serializing_if = "is_one")]
    pub divide: u32,
    /// Stored value that makes the game call the action off, given when a mod refuses it.
    /// Damage is 0 then unless this says otherwise. Any other seam keeps its value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub veto: Option<i64>,
    /// What mods can know about the call, by the seam's context keys.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub context: BTreeMap<String, ContextSource>,
}

/// Where the number of a [`ValueRecipe`] is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValuePlace {
    /// What the function returns.
    Return,
    /// An argument.
    #[serde(untagged)]
    Arg(ArgPlace),
}

/// An argument, or a field of the object it points to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ArgPlace {
    /// Which argument, counted from 0.
    pub arg: usize,
    /// `ptr` fields to follow from that object first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub path: Vec<String>,
    /// The field with the number. Without it, the argument is the number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub field: Option<String>,
    /// The function writes the field, so the number is there after the call and not before.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub after: bool,
}

/// What an argument means.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextAs {
    /// The number or flag itself. For a `ptr`, its address, which `fablex.addr.read_field`
    /// takes.
    #[default]
    Value,
    /// A whole number that means yes or no.
    Flag,
    /// The ID of a record, which mods see as text like every ID.
    Id,
    /// The game's number for an item. Mods see the ID that the `gameplay` block gives it
    /// (`fable:gold`), or the number as text when it has none.
    Item,
}

/// A value that is the same for every call of the function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ContextConst {
    /// Yes or no.
    Bool(bool),
    /// A whole number.
    Int(i64),
    /// Text.
    Text(String),
}

/// Where one context value comes from: `value`, or `arg` with at most one of `read` and `is`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextSource {
    /// Which argument, counted from 0.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub arg: Option<usize>,
    /// Integer type of an `int` argument.
    #[serde(default = "i32_type", rename = "type", skip_serializing_if = "is_i32")]
    pub int_type: ValueType,
    /// What the argument, or the field that `read` gives, means.
    #[serde(default, rename = "as", skip_serializing_if = "is_plain")]
    pub meaning: ContextAs,
    /// Names for the numbers of an `int` argument, such as kinds of damage.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub names: BTreeMap<i64, String>,
    /// Reads this from the object that the argument points to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read: Option<RecordField>,
    /// Whether the argument points to this object, such as the player: a `data` ID that
    /// holds a pointer, then `ptr` fields to follow.
    #[serde(default, rename = "is", skip_serializing_if = "Option::is_none")]
    pub same_as: Option<Vec<String>>,
    /// Always this value.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<ContextConst>,
}

const fn i32_type() -> ValueType {
    ValueType::I32
}

#[allow(clippy::trivially_copy_pass_by_ref)] // signature serde asks for
fn is_i32(v: &ValueType) -> bool {
    *v == ValueType::I32
}

#[allow(clippy::trivially_copy_pass_by_ref)] // signature serde asks for
fn is_plain(v: &ContextAs) -> bool {
    *v == ContextAs::Value
}

/// Lowest and highest value of an integer type, as far as an `i64` can hold them.
const fn int_range(ty: ValueType) -> Option<(i64, i64)> {
    Some(match ty {
        ValueType::I8 => (i8::MIN as i64, i8::MAX as i64),
        ValueType::U8 => (0, u8::MAX as i64),
        ValueType::I16 => (i16::MIN as i64, i16::MAX as i64),
        ValueType::U16 => (0, u16::MAX as i64),
        ValueType::I32 => (i32::MIN as i64, i32::MAX as i64),
        ValueType::U32 => (0, u32::MAX as i64),
        ValueType::I64 => (i64::MIN, i64::MAX),
        ValueType::U64 => (0, i64::MAX),
        _ => return None,
    })
}

/// The number in the low bytes of a register.
const fn narrow(raw: i64, ty: ValueType) -> i64 {
    match ty {
        ValueType::I8 => raw as i8 as i64,
        ValueType::U8 => raw as u8 as i64,
        ValueType::I16 => raw as i16 as i64,
        ValueType::U16 => raw as u16 as i64,
        ValueType::I32 => raw as i32 as i64,
        ValueType::U32 => raw as u32 as i64,
        _ => raw,
    }
}

/// The nearest whole number that `ty` can hold.
fn to_int(value: f64, ty: ValueType) -> i64 {
    let (min, max) = int_range(ty).unwrap_or((i64::MIN, i64::MAX));
    (value.round() as i64).clamp(min, max)
}

/// The same number without its sign, as IDs are compared.
const fn unsigned(raw: i64, ty: ValueType) -> u64 {
    match ty.size() {
        8 => raw as u64,
        size => raw as u64 & ((1 << (size * 8)) - 1),
    }
}

/// The context key that always holds the value before any mod changed it.
fn base_key(spec: &SeamSpec) -> Option<&'static str> {
    spec.context
        .iter()
        .copied()
        .find(|key| key.starts_with("base_"))
}

fn arg_type(proto: &FunctionPrototype, arg: usize) -> Result<ParamType, String> {
    proto.args.get(arg).copied().ok_or_else(|| {
        format!(
            "there is no argument {arg}: the function takes {}, counted from 0",
            proto.args.len()
        )
    })
}

impl ContextSource {
    fn ids(&self) -> impl Iterator<Item = &String> {
        let read = self.read.iter().flat_map(RecordField::ids);
        read.chain(self.same_as.iter().flatten())
    }

    fn check(&self, proto: &FunctionPrototype, ids: &Ids) -> Result<(), String> {
        let Some(arg) = self.arg else {
            let alone = self.value.is_some()
                && self.read.is_none()
                && self.same_as.is_none()
                && self.names.is_empty()
                && self.meaning == ContextAs::Value;
            return if alone {
                Ok(())
            } else {
                Err("give either \"value\" alone or \"arg\"".to_owned())
            };
        };
        let ty = arg_type(proto, arg)?;
        if int_range(self.int_type).is_none() {
            return Err("\"type\" must be an integer type".to_owned());
        }
        if self.value.is_some() || (self.read.is_some() && self.same_as.is_some()) {
            return Err("\"value\", \"read\" and \"is\" exclude each other".to_owned());
        }
        if (self.read.is_some() || self.same_as.is_some()) && ty != ParamType::Ptr {
            return Err(format!("argument {arg} is not a ptr"));
        }
        if !self.names.is_empty()
            && (ty != ParamType::Int || !matches!(self.meaning, ContextAs::Value))
        {
            return Err("\"names\" is for a plain int argument".to_owned());
        }
        if let Some(path) = &self.same_as {
            if self.meaning != ContextAs::Value {
                return Err("\"is\" has no \"as\"".to_owned());
            }
            check_object(path, ids)?;
            if ids[&path[0]].kind != IdKind::Data {
                return Err(format!(
                    "'{}' must be a data ID, because this can run on any thread and then must not call the game",
                    path[0]
                ));
            }
            return Ok(());
        }
        if let Some(read) = &self.read {
            // The name only matters for records, where it is the key.
            read.check("value", ids)?;
            let whole = matches!(read.meaning, RecordFieldAs::Id);
            return match self.meaning {
                ContextAs::Value => Ok(()),
                ContextAs::Item if whole => Ok(()),
                ContextAs::Item => {
                    Err("an item needs \"as\": \"id\" inside \"read\" as well".to_owned())
                }
                _ => Err("put \"as\" inside \"read\"".to_owned()),
            };
        }
        if self.meaning != ContextAs::Value && ty != ParamType::Int {
            return Err(format!(
                "argument {arg} is not an int, so it cannot be read as {:?}",
                self.meaning
            ));
        }
        Ok(())
    }

    /// The value for one call. `None` when it cannot be read: mods then see no value.
    fn get(
        &self,
        addr: &dyn Addressing,
        args: &[HookArgValue],
        items: &BTreeMap<u64, String>,
    ) -> Option<HookValue> {
        let item = |raw: u64| {
            let name = items.get(&raw).cloned();
            HookValue::String(name.unwrap_or_else(|| raw.to_string()))
        };
        let Some(arg) = self.arg else {
            return Some(match self.value.clone()? {
                ContextConst::Bool(b) => HookValue::Bool(b),
                ContextConst::Int(i) => HookValue::Int(i),
                ContextConst::Text(t) => HookValue::String(t),
            });
        };
        let arg = *args.get(arg)?;
        if let Some(path) = &self.same_as {
            let object = follow_object(addr, path).ok()?;
            return Some(HookValue::Bool(arg == HookArgValue::Ptr(object)));
        }
        if let Some(read) = &self.read {
            let HookArgValue::Ptr(object) = arg else {
                return None;
            };
            return Some(match value_of(addr, object, read).ok()? {
                RecordValue::Text(id) if self.meaning == ContextAs::Item => item(id.parse().ok()?),
                RecordValue::Text(t) => HookValue::String(t),
                RecordValue::Bool(b) => HookValue::Bool(b),
                RecordValue::Int(i) => HookValue::Int(i),
                RecordValue::Float(f) => HookValue::Float(f),
            });
        }
        Some(match arg {
            HookArgValue::Void => return None,
            HookArgValue::Bool(b) => HookValue::Bool(b),
            HookArgValue::Ptr(p) => HookValue::Int(p as i64),
            HookArgValue::F32(f) if f.is_finite() => HookValue::Float(f64::from(f)),
            HookArgValue::F64(f) if f.is_finite() => HookValue::Float(f),
            HookArgValue::F32(_) | HookArgValue::F64(_) => return None,
            HookArgValue::Int(raw) => {
                let n = narrow(raw, self.int_type);
                match self.meaning {
                    ContextAs::Value => match self.names.get(&n) {
                        Some(name) => HookValue::String(name.clone()),
                        None if self.names.is_empty() => HookValue::Int(n),
                        None => HookValue::String(n.to_string()),
                    },
                    ContextAs::Flag => HookValue::Bool(n != 0),
                    ContextAs::Id => HookValue::String(unsigned(raw, self.int_type).to_string()),
                    ContextAs::Item => item(unsigned(raw, self.int_type)),
                }
            }
        })
    }
}

impl ValueRecipe {
    /// Every ID the recipe uses.
    fn ids(&self) -> Vec<&String> {
        let context = self.context.values().flat_map(ContextSource::ids);
        std::iter::once(&self.function)
            .chain(self.written())
            .chain(context)
            .collect()
    }

    /// The fields that decide where a changed value is written.
    fn written(&self) -> impl Iterator<Item = &String> {
        let place = match &self.value {
            ValuePlace::Return => None,
            ValuePlace::Arg(place) => Some(place),
        };
        place
            .into_iter()
            .flat_map(|p| p.path.iter().chain(&p.field))
    }

    fn check(&self, spec: &SeamSpec, ids: &Ids) -> Result<(), String> {
        let name = &self.function;
        let proto = ids
            .get(name)
            .ok_or_else(|| format!("unknown ID '{name}'"))?
            .prototype
            .as_ref()
            .ok_or_else(|| format!("'{name}' has no prototype, so it cannot be hooked"))?;
        proto.check_script_hook_support(name)?;
        let number = match &self.value {
            ValuePlace::Return => {
                matches!(
                    proto.ret,
                    ReturnType::Int | ReturnType::F32 | ReturnType::F64
                )
            }
            ValuePlace::Arg(place) => {
                let ty = arg_type(proto, place.arg)?;
                match &place.field {
                    Some(field) => {
                        if ty != ParamType::Ptr {
                            return Err(format!("argument {} is not a ptr", place.arg));
                        }
                        for id in &place.path {
                            check_ptr(id, ids)?;
                        }
                        !matches!(field_type(field, ids)?, ValueType::Ptr | ValueType::Bool)
                    }
                    None if place.after || !place.path.is_empty() => {
                        return Err("\"path\" and \"after\" need a \"field\"".to_owned())
                    }
                    None => matches!(ty, ParamType::Int | ParamType::F32 | ParamType::F64),
                }
            }
        };
        if !number {
            return Err("the value is not a number".to_owned());
        }
        if int_range(self.int_type).is_none() {
            return Err("\"type\" must be an integer type".to_owned());
        }
        if self.divide == 0 {
            return Err("\"divide\" must be at least 1".to_owned());
        }
        if self.veto.is_some() && !spec.vetoable {
            return Err(format!("mods cannot refuse {}", spec.id));
        }
        for (key, source) in &self.context {
            if Some(key.as_str()) == base_key(spec) {
                return Err(format!("\"{key}\" is filled in by itself"));
            }
            if !spec.context.contains(&key.as_str()) {
                return Err(format!(
                    "{} has no \"{key}\", only: {}",
                    spec.id,
                    spec.context.join(", ")
                ));
            }
            source
                .check(proto, ids)
                .map_err(|why| format!("context.{key}: {why}"))?;
        }
        Ok(())
    }

    /// The stored value to use when a mod refuses the action, if there is one.
    fn refused(&self, spec: &SeamSpec) -> Option<f64> {
        self.veto
            .or((spec.id == SEAM_COMBAT_DAMAGE.id).then_some(0))
            .map(|raw| raw as f64)
    }
}

impl ValueBindings {
    /// `true` when the table feeds no seam.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.values().all(Vec::is_empty)
    }

    /// Checks every recipe against the table's IDs. The error names the first bad one.
    ///
    /// # Errors
    /// The key and the reason.
    pub fn validate(&self, ids: &Ids) -> Result<(), String> {
        match self.clone().prune(ids).into_iter().next() {
            None => Ok(()),
            Some((key, why)) => Err(format!("pipelines.{key}: {why}")),
        }
    }

    /// Every `field_offset` ID that decides where a changed value is written.
    pub(crate) fn written_fields(&self) -> BTreeSet<&str> {
        let recipes = self.0.values().flatten();
        recipes
            .flat_map(ValueRecipe::written)
            .map(String::as_str)
            .collect()
    }

    /// Removes the recipes that break a rule and returns why, by key (`economy.price[0]`).
    fn prune(&mut self, ids: &Ids) -> BTreeMap<String, String> {
        let mut used = BTreeSet::new();
        self.retain(|seam, recipe| {
            let spec =
                builtin_seam(seam).ok_or("this build does not know this value".to_owned())?;
            recipe.check(spec, ids)?;
            if used.insert(recipe.function.clone()) {
                Ok(())
            } else {
                Err(format!(
                    "'{}' already has a recipe, and a function can have one",
                    recipe.function
                ))
            }
        })
    }

    fn retain(
        &mut self,
        mut keep: impl FnMut(&str, &ValueRecipe) -> Result<(), String>,
    ) -> BTreeMap<String, String> {
        let mut dropped = BTreeMap::new();
        for (seam, recipes) in &mut self.0 {
            let mut index = 0;
            recipes.retain(|recipe| {
                let kept = keep(seam, recipe);
                let key = format!("{seam}[{index}]");
                index += 1;
                kept.map_err(|why| dropped.insert(key, why)).is_ok()
            });
        }
        self.0.retain(|_, recipes| !recipes.is_empty());
        dropped
    }

    /// Reads the block the way an installed runtime must: each recipe this build cannot
    /// read or use is left out, with the reason under its key.
    pub(crate) fn from_value_tolerant(
        value: &Value,
        ids: &Ids,
    ) -> (Self, BTreeMap<String, String>) {
        let mut dropped = BTreeMap::new();
        let mut this = Self::default();
        match value {
            Value::Object(seams) => {
                for (seam, list) in seams {
                    let Value::Array(list) = list else {
                        dropped.insert(seam.clone(), "not a JSON list".to_owned());
                        continue;
                    };
                    for (index, raw) in list.iter().enumerate() {
                        match serde_json::from_value(raw.clone()) {
                            Ok(recipe) => this.0.entry(seam.clone()).or_default().push(recipe),
                            Err(e) => {
                                dropped.insert(format!("{seam}[{index}]"), e.to_string());
                            }
                        }
                    }
                }
            }
            _ => {
                dropped.insert("pipelines".to_owned(), "not a JSON object".to_owned());
            }
        }
        // A recipe that could not be read shifts the places of the later ones, so those
        // also say which function they are about.
        let functions = this.clone();
        for (key, why) in this.prune(ids) {
            let recipe = key
                .trim_end_matches(']')
                .split_once('[')
                .and_then(|(s, i)| {
                    let index: usize = i.parse().ok()?;
                    functions.0.get(s)?.get(index)
                });
            let function = recipe.map_or("?", |r| r.function.as_str());
            let seam = key.split('[').next().unwrap_or(&key);
            dropped.insert(format!("{seam} ({function})"), why);
        }
        (this, dropped)
    }
}

/// What mods decided about one value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ValueDecision {
    /// Nothing was asked, so the game goes on with its own value.
    Skip,
    /// The value after every mod's change.
    Use(f64),
    /// A mod refused the action.
    Refuse,
}

/// Asks the mods. The runtime implements it with the pipeline registry.
pub trait ValueLaw: Send + Sync {
    /// `true` when somebody wants to know about values of `seam`. Asked for every call.
    fn listens(&self, seam: &str) -> bool;

    /// Runs the mods' handlers of `seam` for the value `base`.
    fn decide(&self, seam: &str, base: f64, context: BTreeMap<String, HookValue>) -> ValueDecision;
}

thread_local! {
    /// The feeds whose game function is running on this thread: seam, function.
    static RUNNING: RefCell<Vec<(&'static str, u64)>> = const { RefCell::new(Vec::new()) };
}

/// Marks a feed's game function as running until it is dropped.
struct Running;

impl Running {
    fn enter(seam: &'static str, target: u64) -> Self {
        RUNNING.with_borrow_mut(|r| r.push((seam, target)));
        Self
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        RUNNING.with_borrow_mut(|r| {
            r.pop();
        });
    }
}

/// One recipe that works on the running build, ready to be hooked.
pub struct ValueFeed {
    spec: &'static SeamSpec,
    recipe: ValueRecipe,
    prototype: FunctionPrototype,
    target: u64,
    /// Weak: the hook that holds this feed belongs to the addressing host.
    addressing: Weak<dyn Addressing>,
    items: Arc<BTreeMap<u64, String>>,
}

impl std::fmt::Debug for ValueFeed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValueFeed")
            .field("seam", &self.spec.id)
            .field("recipe", &self.recipe)
            .field("target", &format_args!("{:#X}", self.target))
            .finish_non_exhaustive()
    }
}

/// Where the number of one call was found.
struct Found {
    /// The number as the game stores it.
    raw: f64,
    /// The object that has the field, when it is one.
    object: u64,
}

impl ValueFeed {
    /// Makes the feeds of `bindings` (already validated) whose IDs resolved on the running
    /// build, and says why the others are off.
    #[must_use]
    pub fn all(
        addressing: &Arc<dyn Addressing>,
        mut bindings: ValueBindings,
        gameplay: &GameplayBindings,
    ) -> (Vec<Arc<Self>>, BTreeMap<String, String>) {
        let items: Arc<BTreeMap<u64, String>> = Arc::new(
            gameplay
                .items
                .iter()
                .filter_map(|(name, binding)| match binding {
                    GameplayIdBinding::Id(id) => Some((id.raw, name.clone())),
                    GameplayIdBinding::Field(_) => None,
                })
                .collect(),
        );
        let mut feeds = Vec::new();
        let mut targets = BTreeMap::new();
        let off = bindings.retain(|seam, recipe| {
            for id in recipe.ids() {
                addressing
                    .is_resolved(id)
                    .map_err(|why| format!("'{id}' is not available on this build: {why}"))?;
            }
            let name = &recipe.function;
            let target = addressing.resolve_id(name)?;
            // Two names for one function would change its value twice.
            if let Some(other) = targets.insert(target, name.clone()) {
                return Err(format!("'{name}' is the same function as '{other}'"));
            }
            feeds.push(Arc::new(Self {
                spec: builtin_seam(seam).ok_or("this build does not know this value")?,
                recipe: recipe.clone(),
                prototype: addressing
                    .prototype(name)
                    .ok_or_else(|| format!("'{name}' has no prototype"))?,
                target,
                addressing: Arc::downgrade(addressing),
                items: Arc::clone(&items),
            }));
            Ok(())
        });
        (feeds, off)
    }

    /// The seam this feeds, such as `economy.price`.
    #[must_use]
    pub const fn seam(&self) -> &'static str {
        self.spec.id
    }

    /// The ID of the game function.
    #[must_use]
    pub fn function(&self) -> &str {
        &self.recipe.function
    }

    /// Address of the game function.
    #[must_use]
    pub const fn target(&self) -> u64 {
        self.target
    }

    /// How the game function is called.
    #[must_use]
    pub const fn prototype(&self) -> &FunctionPrototype {
        &self.prototype
    }

    /// The context mods get with every value, without the base value.
    pub fn context_keys(&self) -> impl Iterator<Item = &str> {
        self.recipe.context.keys().map(String::as_str)
    }

    /// `true` when mods may refuse this action but the table does not say how, so that a
    /// refusal only keeps the game's own value.
    #[must_use]
    pub fn ignores_refusals(&self) -> bool {
        self.spec.vetoable && self.recipe.refused(self.spec).is_none()
    }

    /// The hook to put on [`Self::target`].
    #[must_use]
    pub fn hook(self: &Arc<Self>, law: Arc<dyn ValueLaw>) -> ScriptedHookFn {
        let feed = Arc::clone(self);
        Arc::new(move |args, original| feed.run(law.as_ref(), args, original))
    }

    /// `true` when the number is there before the game function runs.
    const fn is_input(&self) -> bool {
        matches!(&self.recipe.value, ValuePlace::Arg(p) if !p.after)
    }

    /// `true` when this call is a step of working out a value that an outer call hands to
    /// the mods. Damage that hits somebody else from inside the first hit is a new value.
    fn is_part_of_another(&self) -> bool {
        RUNNING.with_borrow(|running| {
            running
                .iter()
                .rev()
                .find(|(seam, _)| *seam == self.spec.id)
                .is_some_and(|(_, target)| !(self.is_input() && *target == self.target))
        })
    }

    fn run(
        &self,
        law: &dyn ValueLaw,
        args: &[HookArgValue],
        original: &dyn Fn(&[HookArgValue]) -> HookArgValue,
    ) -> HookArgValue {
        if !law.listens(self.spec.id) || self.is_part_of_another() {
            return original(args);
        }
        let Some(addr) = self.addressing.upgrade() else {
            return original(args);
        };
        let call = |args: &[HookArgValue]| {
            let _running = Running::enter(self.spec.id, self.target);
            original(args)
        };
        let addr = addr.as_ref();
        if !self.is_input() {
            let returned = call(args);
            let changed = self.find(addr, args, returned).and_then(|found| {
                let new = self.decide(addr, law, args, found.raw)?;
                Some((found, new))
            });
            return match (changed, &self.recipe.value) {
                (None, _) => returned,
                (Some((_, new)), ValuePlace::Return) => self.as_arg(new, returned),
                (Some((found, new)), ValuePlace::Arg(place)) => {
                    self.store(addr, place, found.object, new);
                    returned
                }
            };
        }
        let changed = self
            .find(addr, args, HookArgValue::Void)
            .and_then(|found| Some((self.decide(addr, law, args, found.raw)?, found)));
        let (Some((new, found)), ValuePlace::Arg(place)) = (changed, &self.recipe.value) else {
            return call(args);
        };
        if place.field.is_none() {
            let mut args = args.to_vec();
            args[place.arg] = self.as_arg(new, args[place.arg]);
            return call(&args);
        }
        // The game may use the same object for its next call, and a change that stays there
        // would then be made twice. So the old number goes back, unless the game has put
        // another one in the meantime.
        if !self.store(addr, place, found.object, new) {
            return call(args);
        }
        let written = self.load(addr, place, found.object);
        let returned = call(args);
        if written.is_some() && self.load(addr, place, found.object) == written {
            self.store(addr, place, found.object, found.raw);
        }
        returned
    }

    /// Asks the mods about the stored value `raw`. `None` when the game keeps its own.
    fn decide(
        &self,
        addr: &dyn Addressing,
        law: &dyn ValueLaw,
        args: &[HookArgValue],
        raw: f64,
    ) -> Option<f64> {
        let divide = f64::from(self.recipe.divide);
        let base = raw / divide;
        let domain = self.spec.domain;
        // Not a value but a sign, such as -1 for "not for sale".
        if !base.is_finite() || base < domain.min || base > domain.max {
            return None;
        }
        let plain = resolve(base, domain, &mut [], None).value;
        let mut context: BTreeMap<String, HookValue> = self
            .recipe
            .context
            .iter()
            .filter_map(|(key, source)| Some((key.clone(), source.get(addr, args, &self.items)?)))
            .collect();
        if let Some(key) = base_key(self.spec) {
            let value = if domain.integer {
                HookValue::Int(plain as i64)
            } else {
                HookValue::Float(plain)
            };
            context.insert(key.to_owned(), value);
        }
        match law.decide(self.spec.id, base, context) {
            ValueDecision::Refuse => self.recipe.refused(self.spec),
            // Also keeps the hundredths of a price that no mod changed.
            ValueDecision::Use(new) if new.is_finite() && new != plain => Some(new * divide),
            ValueDecision::Use(_) | ValueDecision::Skip => None,
        }
    }

    fn find(
        &self,
        addr: &dyn Addressing,
        args: &[HookArgValue],
        returned: HookArgValue,
    ) -> Option<Found> {
        let direct = |value| {
            let raw = match value {
                HookArgValue::Int(raw) => narrow(raw, self.recipe.int_type) as f64,
                HookArgValue::F32(f) => f64::from(f),
                HookArgValue::F64(f) => f,
                _ => return None,
            };
            Some(Found { raw, object: 0 })
        };
        let place = match &self.recipe.value {
            ValuePlace::Return => return direct(returned),
            ValuePlace::Arg(place) => place,
        };
        let arg = *args.get(place.arg)?;
        if place.field.is_none() {
            return direct(arg);
        }
        let HookArgValue::Ptr(mut object) = arg else {
            return None;
        };
        for id in &place.path {
            object = match read_field(addr, object, id).ok()? {
                FieldValue::Int(p) => p as u64,
                _ => return None,
            };
        }
        let raw = self.load(addr, place, object)?;
        Some(Found { raw, object })
    }

    fn load(&self, addr: &dyn Addressing, place: &ArgPlace, object: u64) -> Option<f64> {
        match read_field(addr, object, place.field.as_ref()?).ok()? {
            FieldValue::Int(i) => Some(i as f64),
            FieldValue::Float(f) => Some(f),
            FieldValue::Bool(_) => None,
        }
    }

    fn store(&self, addr: &dyn Addressing, place: &ArgPlace, object: u64, raw: f64) -> bool {
        let Some(id) = &place.field else {
            return false;
        };
        let Ok(field) = addr.field(id) else {
            return false;
        };
        let value = match field.value_type {
            ValueType::F32 | ValueType::F64 => FieldValue::Float(raw),
            ty => FieldValue::Int(to_int(raw, ty)),
        };
        write_field(addr, object, id, value).is_ok()
    }

    /// `raw` in the type of `like`.
    fn as_arg(&self, raw: f64, like: HookArgValue) -> HookArgValue {
        match like {
            HookArgValue::Int(_) => HookArgValue::Int(to_int(raw, self.recipe.int_type)),
            HookArgValue::F32(_) => HookArgValue::F32(raw as f32),
            HookArgValue::F64(_) => HookArgValue::F64(raw),
            other => other,
        }
    }
}
