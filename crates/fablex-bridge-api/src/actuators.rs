//! Typed, validated, persistence-classified game-mutation actuators (`F-75`, §6.4).
//!
//! Every world-mutating request passes through one narrow door so it is validated,
//! capability-gated (`actuator.<name>`), attributed via a breadcrumb, and classified by its
//! save-state persistence class ([`PersistenceClass`]):
//!
//! - [`PersistenceClass::Ephemeral`]: changes nothing saved (`ShowToast`, `PlayStockEmote`,
//!   `RegisterInteractPrompt`).
//! - [`PersistenceClass::VanillaState`]: changes what the game itself saves using base-game IDs
//!   (`AdjustGold`, `SpawnItem` for `fable:*`, `ModifyStat`, `SetNpcAttitude`, `SetWorldFlag`
//!   for `fable:*`).
//! - [`PersistenceClass::ModState`]: involves mod content or mod-owned flags (`SpawnItem` for
//!   `<mod_id>:*`, `SetWorldFlag` for `<mod_id>:<flag>`); stored in the co-save under the
//!   isolation rule.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value as JsonValue};

use crate::error::BridgeResult;
use crate::gameplay::{
    validate_gameplay_id, validate_item_count, validate_stat_value, BASE_GAME_NAMESPACE,
};

/// Largest single gold delta accepted by `AdjustGold`.
pub const MAX_GOLD_DELTA: i64 = 1_000_000_000;
/// Largest message length accepted by `ShowToast` or `RegisterInteractPrompt`.
pub const MAX_TOAST_BYTES: usize = 512;

/// How an actuator's effect interacts with game saves (§6.4 rule 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersistenceClass {
    /// Changes nothing saved; vanishes when the session or mod ends.
    Ephemeral,
    /// Changes what the game itself saves using base-game IDs only.
    VanillaState,
    /// Mod content or mod-owned flags kept in the co-save under the isolation rule.
    ModState,
}

impl PersistenceClass {
    /// Lowercase snake_case name (`"ephemeral"`, `"vanilla_state"`, `"mod_state"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ephemeral => "ephemeral",
            Self::VanillaState => "vanilla_state",
            Self::ModState => "mod_state",
        }
    }
}

/// Outcome status of an actuator call (Appendix B.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActuatorStatus {
    /// Request validated and applied (or queued for commit).
    Accepted,
    /// Capability is off on this build; costs no strike.
    Unavailable,
    /// Request was rejected before reaching the bridge.
    Refused,
}

impl ActuatorStatus {
    /// Lowercase status string (`"accepted"`, `"unavailable"`, `"refused"`).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Unavailable => "unavailable",
            Self::Refused => "refused",
        }
    }
}

/// Why an actuator request was [`ActuatorStatus::Refused`] (Appendix B.9).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActuatorRefusalReason {
    /// Missing, out-of-range, non-finite, or malformed argument.
    InvalidArgument,
    /// Called inside a pure value pipeline phase or contract handler.
    PurePhase,
    /// Called from a function hook that the game runs on another thread than the frame thread.
    WrongThread,
    /// Calling mod is currently suspended by the supervisor.
    Suspended,
    /// Violates mod ownership or save-isolation rules.
    Isolation,
}

impl ActuatorRefusalReason {
    /// Lowercase reason identifier.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::InvalidArgument => "invalid_argument",
            Self::PurePhase => "pure_phase",
            Self::WrongThread => "wrong_thread",
            Self::Suspended => "suspended",
            Self::Isolation => "isolation",
        }
    }
}

/// All eight core actuator kinds specified in §6.4.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ActuatorKind {
    /// Add or subtract player gold (`amount`, optional `reason`).
    AdjustGold,
    /// Add an item to inventory (`item_id`, optional `count`).
    SpawnItem,
    /// Set a permanent player stat (`stat_id`, `value`).
    ModifyStat,
    /// Adjust an NPC's attitude (`npc_id`, `attitude`).
    SetNpcAttitude,
    /// Display a short player toast notification (`message`, optional `title`).
    ShowToast,
    /// Play a stock animation/emote by ID on an actor under a lease (`actor`, `emote_id`).
    PlayStockEmote,
    /// Set a world flag (`flag`, `value`: `<mod_id>:<flag>` in co-save or `fable:<flag>`).
    SetWorldFlag,
    /// Register a transient interaction prompt (`target_id`, `label`).
    RegisterInteractPrompt,
}

impl ActuatorKind {
    /// Every defined actuator kind in table order.
    pub const ALL: [Self; 8] = [
        Self::AdjustGold,
        Self::SpawnItem,
        Self::ModifyStat,
        Self::SetNpcAttitude,
        Self::ShowToast,
        Self::PlayStockEmote,
        Self::SetWorldFlag,
        Self::RegisterInteractPrompt,
    ];

    /// Canonical PascalCase actuator name used in JSON requests (Appendix B.9).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::AdjustGold => "AdjustGold",
            Self::SpawnItem => "SpawnItem",
            Self::ModifyStat => "ModifyStat",
            Self::SetNpcAttitude => "SetNpcAttitude",
            Self::ShowToast => "ShowToast",
            Self::PlayStockEmote => "PlayStockEmote",
            Self::SetWorldFlag => "SetWorldFlag",
            Self::RegisterInteractPrompt => "RegisterInteractPrompt",
        }
    }

    /// Capability name (`actuator.<snake_name>`) gating this actuator.
    #[must_use]
    pub const fn capability_name(self) -> &'static str {
        match self {
            Self::AdjustGold => "actuator.adjust_gold",
            Self::SpawnItem => "actuator.spawn_item",
            Self::ModifyStat => "actuator.modify_stat",
            Self::SetNpcAttitude => "actuator.set_npc_attitude",
            Self::ShowToast => "actuator.show_toast",
            Self::PlayStockEmote => "actuator.play_stock_emote",
            Self::SetWorldFlag => "actuator.set_world_flag",
            Self::RegisterInteractPrompt => "actuator.register_interact_prompt",
        }
    }

    /// Default persistence class (note `SpawnItem` and `SetWorldFlag` vary by namespace).
    #[must_use]
    pub const fn default_persistence(self) -> PersistenceClass {
        match self {
            Self::AdjustGold | Self::SpawnItem | Self::ModifyStat | Self::SetNpcAttitude => {
                PersistenceClass::VanillaState
            }
            Self::ShowToast | Self::PlayStockEmote | Self::RegisterInteractPrompt => {
                PersistenceClass::Ephemeral
            }
            Self::SetWorldFlag => PersistenceClass::ModState,
        }
    }

    /// Parses either PascalCase (`"AdjustGold"`) or snake_case (`"adjust_gold"`).
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim() {
            "AdjustGold" | "adjust_gold" => Some(Self::AdjustGold),
            "SpawnItem" | "spawn_item" => Some(Self::SpawnItem),
            "ModifyStat" | "modify_stat" => Some(Self::ModifyStat),
            "SetNpcAttitude" | "set_npc_attitude" => Some(Self::SetNpcAttitude),
            "ShowToast" | "show_toast" => Some(Self::ShowToast),
            "PlayStockEmote" | "play_stock_emote" => Some(Self::PlayStockEmote),
            "SetWorldFlag" | "set_world_flag" => Some(Self::SetWorldFlag),
            "RegisterInteractPrompt" | "register_interact_prompt" => {
                Some(Self::RegisterInteractPrompt)
            }
            _ => None,
        }
    }
}

/// Wire request shape for `actuate` (Appendix B.9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActuatorRequest {
    /// Actuator name (e.g. `"AdjustGold"`).
    pub name: String,
    /// JSON object of typed arguments.
    pub args: JsonValue,
}

/// Wire outcome shape returned by the actuator door (Appendix B.9).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ActuatorOutcome {
    /// `accepted`, `unavailable`, or `refused`.
    pub status: ActuatorStatus,
    /// Save-state persistence classification for this call.
    pub persistence: PersistenceClass,
    /// Present when `status == ActuatorStatus::Refused`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ActuatorRefusalReason>,
    /// Human-readable explanation when refused or unavailable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Result payload when accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<JsonValue>,
}

impl ActuatorOutcome {
    /// Builds an `accepted` outcome.
    #[must_use]
    pub fn accepted(persistence: PersistenceClass, result: JsonValue) -> Self {
        Self {
            status: ActuatorStatus::Accepted,
            persistence,
            reason: None,
            detail: None,
            result: Some(result),
        }
    }

    /// Builds an `unavailable` outcome (capability off; costs no strike).
    #[must_use]
    pub fn unavailable(persistence: PersistenceClass, detail: impl Into<String>) -> Self {
        Self {
            status: ActuatorStatus::Unavailable,
            persistence,
            reason: None,
            detail: Some(detail.into()),
            result: None,
        }
    }

    /// Builds a `refused` outcome with a typed reason.
    #[must_use]
    pub fn refused(
        persistence: PersistenceClass,
        reason: ActuatorRefusalReason,
        detail: impl Into<String>,
    ) -> Self {
        Self {
            status: ActuatorStatus::Refused,
            persistence,
            reason: Some(reason),
            detail: Some(detail.into()),
            result: None,
        }
    }
}

fn require_object(
    args: &JsonValue,
) -> Result<&serde_json::Map<String, JsonValue>, (ActuatorRefusalReason, String)> {
    args.as_object().ok_or_else(|| {
        (
            ActuatorRefusalReason::InvalidArgument,
            "actuator args must be a JSON object".to_owned(),
        )
    })
}

fn require_non_empty_str<'a>(
    map: &'a serde_json::Map<String, JsonValue>,
    key: &str,
    max_len: usize,
) -> Result<&'a str, (ActuatorRefusalReason, String)> {
    let val = map.get(key).and_then(JsonValue::as_str).ok_or_else(|| {
        (
            ActuatorRefusalReason::InvalidArgument,
            format!("missing string argument '{key}'"),
        )
    })?;
    let trimmed = val.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err((
            ActuatorRefusalReason::InvalidArgument,
            format!("'{key}' must be 1..={max_len} bytes"),
        ));
    }
    Ok(trimmed)
}

/// Validates typed actuator arguments and determines the call's [`PersistenceClass`] before
/// the engine bridge sees the request (§6.4 rule 3).
pub fn validate_actuator_request(
    mod_id: &str,
    kind: ActuatorKind,
    args: &JsonValue,
) -> Result<PersistenceClass, (ActuatorRefusalReason, String)> {
    let obj = require_object(args)?;
    match kind {
        ActuatorKind::AdjustGold => {
            let amount = obj
                .get("amount")
                .and_then(JsonValue::as_i64)
                .ok_or_else(|| {
                    (
                        ActuatorRefusalReason::InvalidArgument,
                        "AdjustGold requires integer 'amount'".to_owned(),
                    )
                })?;
            if amount == 0 || amount.abs() > MAX_GOLD_DELTA {
                return Err((
                    ActuatorRefusalReason::InvalidArgument,
                    format!("AdjustGold 'amount' must be non-zero within ±{MAX_GOLD_DELTA}"),
                ));
            }
            if let Some(r) = obj.get("reason") {
                if !r.is_null() && !r.is_string() {
                    return Err((
                        ActuatorRefusalReason::InvalidArgument,
                        "AdjustGold 'reason' must be a string when provided".to_owned(),
                    ));
                }
            }
            Ok(PersistenceClass::VanillaState)
        }
        ActuatorKind::SpawnItem => {
            let item_id = require_non_empty_str(obj, "item_id", 128)?;
            validate_gameplay_id("item_id", item_id)
                .map_err(|e| (ActuatorRefusalReason::InvalidArgument, e.to_string()))?;
            let count = match obj.get("count") {
                None | Some(JsonValue::Null) => 1u32,
                Some(v) => v
                    .as_u64()
                    .and_then(|n| u32::try_from(n).ok())
                    .ok_or_else(|| {
                        (
                            ActuatorRefusalReason::InvalidArgument,
                            "SpawnItem 'count' must be a positive integer".to_owned(),
                        )
                    })?,
            };
            validate_item_count(count)
                .map_err(|e| (ActuatorRefusalReason::InvalidArgument, e.to_string()))?;
            let is_vanilla = item_id
                .split_once(':')
                .is_some_and(|(ns, _)| ns == BASE_GAME_NAMESPACE);
            Ok(if is_vanilla {
                PersistenceClass::VanillaState
            } else {
                PersistenceClass::ModState
            })
        }
        ActuatorKind::ModifyStat => {
            let stat_id = require_non_empty_str(obj, "stat_id", 128)?;
            validate_gameplay_id("stat_id", stat_id)
                .map_err(|e| (ActuatorRefusalReason::InvalidArgument, e.to_string()))?;
            let value = obj
                .get("value")
                .and_then(JsonValue::as_f64)
                .ok_or_else(|| {
                    (
                        ActuatorRefusalReason::InvalidArgument,
                        "ModifyStat requires finite number 'value'".to_owned(),
                    )
                })?;
            validate_stat_value(value)
                .map_err(|e| (ActuatorRefusalReason::InvalidArgument, e.to_string()))?;
            Ok(PersistenceClass::VanillaState)
        }
        ActuatorKind::SetNpcAttitude => {
            let _npc = require_non_empty_str(obj, "npc_id", 128)?;
            let attitude = obj
                .get("attitude")
                .and_then(JsonValue::as_f64)
                .ok_or_else(|| {
                    (
                        ActuatorRefusalReason::InvalidArgument,
                        "SetNpcAttitude requires finite number 'attitude'".to_owned(),
                    )
                })?;
            if !attitude.is_finite() || !(-100.0..=100.0).contains(&attitude) {
                return Err((
                    ActuatorRefusalReason::InvalidArgument,
                    "SetNpcAttitude 'attitude' must be finite in -100..=100".to_owned(),
                ));
            }
            Ok(PersistenceClass::VanillaState)
        }
        ActuatorKind::ShowToast => {
            let _msg = require_non_empty_str(obj, "message", MAX_TOAST_BYTES)?;
            if let Some(title) = obj.get("title") {
                if !title.is_null() && !title.is_string() {
                    return Err((
                        ActuatorRefusalReason::InvalidArgument,
                        "ShowToast 'title' must be a string when provided".to_owned(),
                    ));
                }
            }
            Ok(PersistenceClass::Ephemeral)
        }
        ActuatorKind::PlayStockEmote => {
            let _actor = obj.get("actor").filter(|v| !v.is_null()).ok_or_else(|| {
                (
                    ActuatorRefusalReason::InvalidArgument,
                    "PlayStockEmote requires 'actor'".to_owned(),
                )
            })?;
            let _emote = require_non_empty_str(obj, "emote_id", 128)?;
            Ok(PersistenceClass::Ephemeral)
        }
        ActuatorKind::SetWorldFlag => {
            let flag = require_non_empty_str(obj, "flag", 128)?;
            validate_gameplay_id("flag", flag)
                .map_err(|e| (ActuatorRefusalReason::InvalidArgument, e.to_string()))?;
            let Some(val) = obj.get("value") else {
                return Err((
                    ActuatorRefusalReason::InvalidArgument,
                    "SetWorldFlag requires 'value' (boolean, integer, or string)".to_owned(),
                ));
            };
            if !(val.is_boolean() || val.is_i64() || val.is_u64() || val.is_string()) {
                return Err((
                    ActuatorRefusalReason::InvalidArgument,
                    "SetWorldFlag 'value' must be boolean, integer, or string".to_owned(),
                ));
            }
            let (ns, _) = flag.split_once(':').expect("validated namespace");
            if ns == BASE_GAME_NAMESPACE {
                Ok(PersistenceClass::VanillaState)
            } else if ns == mod_id {
                Ok(PersistenceClass::ModState)
            } else {
                Err((
                    ActuatorRefusalReason::Isolation,
                    format!(
                        "mod '{mod_id}' cannot write world flag '{flag}' belonging to another namespace (use '{mod_id}:<flag>' or 'fable:<flag>')"
                    ),
                ))
            }
        }
        ActuatorKind::RegisterInteractPrompt => {
            let _target = require_non_empty_str(obj, "target_id", 128)?;
            let _label = require_non_empty_str(obj, "label", MAX_TOAST_BYTES)?;
            Ok(PersistenceClass::Ephemeral)
        }
    }
}

/// Engine-side bridge surface implementing live actuators (`EngineBridge::query_actuators`).
pub trait ActuatorBridge: Send + Sync {
    /// Lists which actuators this bridge implementation currently supports.
    fn supported_actuators(&self) -> Vec<ActuatorKind>;

    /// Executes a pre-validated actuator request on the engine or mock world.
    fn execute_actuator(
        &self,
        mod_id: &str,
        kind: ActuatorKind,
        args: &JsonValue,
    ) -> BridgeResult<JsonValue>;
}

/// Helper formatting a standard `AdjustGold` result payload (`{ "applied": delta, "balance": total }`).
#[must_use]
pub fn adjust_gold_result(applied: i64, balance: u32) -> JsonValue {
    json!({ "applied": applied, "balance": balance })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_all_eight_actuators_and_persistence_classes() {
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::AdjustGold,
                &json!({"amount": -25, "reason": "shop_mod:repair"})
            ),
            Ok(PersistenceClass::VanillaState)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::SpawnItem,
                &json!({"item_id": "fable:health_potion", "count": 2})
            ),
            Ok(PersistenceClass::VanillaState)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::SpawnItem,
                &json!({"item_id": "shop_mod:custom_blade", "count": 1})
            ),
            Ok(PersistenceClass::ModState)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::ModifyStat,
                &json!({"stat_id": "fable:strength", "value": 42.0})
            ),
            Ok(PersistenceClass::VanillaState)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::SetNpcAttitude,
                &json!({"npc_id": "guard_01", "attitude": 25.0})
            ),
            Ok(PersistenceClass::VanillaState)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::ShowToast,
                &json!({"message": "Hello Albion"})
            ),
            Ok(PersistenceClass::Ephemeral)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::PlayStockEmote,
                &json!({"actor": 1, "emote_id": "wave"})
            ),
            Ok(PersistenceClass::Ephemeral)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::SetWorldFlag,
                &json!({"flag": "shop_mod:opened_vault", "value": true})
            ),
            Ok(PersistenceClass::ModState)
        );
        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::SetWorldFlag,
                &json!({"flag": "fable:bowerstone_liberated", "value": true})
            ),
            Ok(PersistenceClass::VanillaState)
        );
        // Cross-mod flag write is refused with Isolation.
        let err = validate_actuator_request(
            "shop_mod",
            ActuatorKind::SetWorldFlag,
            &json!({"flag": "other_mod:secret", "value": true}),
        )
        .unwrap_err();
        assert_eq!(err.0, ActuatorRefusalReason::Isolation);

        assert_eq!(
            validate_actuator_request(
                "shop_mod",
                ActuatorKind::RegisterInteractPrompt,
                &json!({"target_id": "anvil_01", "label": "Forge Sword"})
            ),
            Ok(PersistenceClass::Ephemeral)
        );
    }
}
